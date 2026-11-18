use std::{
  io::{self, Seek, Write},
  path::Path,
};

use image::{DynamicImage, ImageBuffer};

use crate::{
  RawImage,
  decoders::{RawDecodeParams, RawMetadata},
  dng::CropMode,
  formats::tiff::{DirectoryWriter, TiffWriter},
  imgop::{
    chromatic_adaption::adapt_bradford,
    fuji_rotate::fuji_normalize_rotation,
    matrix::{IDENTITY_MATRIX_3, transform_1d},
    sensor::{Demosaic, SensorType, xtrans::bilinear::XTransBilinearDemosaic},
  },
  pixarray::{Color2D, PixF32},
  rawimage::RawPhotometricInterpretation,
  rawsource::RawSource,
  tags::{ExifTag, TiffCommonTag},
};

use super::{
  Dim2, Rect, convert_from_f32_scaled_u16,
  raw::{map_3ch_to_rgb, map_4ch_to_rgb},
  sensor::bayer::{bilinear::Bilinear4Channel, ppg::PPGDemosaic, superpixel::Superpixel3Channel},
  xyz::Illuminant,
};

/// Parameters for raw image processing
#[derive(Clone, Debug)]
pub struct RawProcessingParams {
  pub crop: CropMode,
  pub thumbnail: bool,
  pub artist: Option<String>,
  pub software: String,
  pub index: usize,
  pub keep_mtime: bool,
}

impl Default for RawProcessingParams {
  fn default() -> Self {
    Self {
      crop: CropMode::Best,
      thumbnail: true,
      artist: None,
      software: "DNGLab".into(),
      index: 0,
      keep_mtime: false,
    }
  }
}

pub fn process_raw_image<W: Write + Seek + Send>(raw: &Path, image_file: &mut W, params: &RawProcessingParams) -> crate::Result<()> {
  let rawfile = RawSource::new(raw)?;
  let decoder = crate::get_decoder(&rawfile)?;
  let raw_params = RawDecodeParams { image_index: params.index };
  let rawimage = decoder.raw_image(&rawfile, &raw_params, false)?;
  let metadata = decoder.raw_metadata(&rawfile, &raw_params)?;
  let develop = RawDevelop::default();
  develop.develop(&rawimage, &metadata, image_file)?;
  Ok(())
}

#[derive(PartialEq, Eq, Debug, Clone, Copy)]
pub enum ProcessingStep {
  Rescale,
  Demosaic,
  /// 半尺寸去马赛克（2×2 合桶，`Superpixel3Channel`）：出一半宽高的 RGB，
  /// 不做插值。只在"反正要缩到屏幕上"的场合用——比 PPG 快 3~4 倍，
  /// 而且因为最终要缩图，丢掉的那点超奈奎斯特细节本来就留不住。
  /// 与 `Demosaic` 二选一，要排在 `Calibrate`/`CropDefault` 之前。
  DemosaicHalf,
  FujiRotate,
  CropActiveArea,
  WhiteBalance,
  Calibrate,
  CropDefault,
  SRgb,
}

pub struct RawDevelopBuilder {}

#[derive(Clone)]
pub enum Intermediate {
  Monochrome(PixF32),
  ThreeColor(Color2D<f32, 3>),
  FourColor(Color2D<f32, 4>),
}

impl Intermediate {
  pub fn dim(&self) -> Dim2 {
    match self {
      Intermediate::Monochrome(pixels) => pixels.dim(),
      Intermediate::ThreeColor(pixels) => pixels.dim(),
      Intermediate::FourColor(pixels) => pixels.dim(),
    }
  }

  pub fn rect(&self) -> Rect {
    match self {
      Intermediate::Monochrome(pixels) => pixels.rect(),
      Intermediate::ThreeColor(pixels) => pixels.rect(),
      Intermediate::FourColor(pixels) => pixels.rect(),
    }
  }

  pub fn to_dynamic_image(self) -> Option<DynamicImage> {
    Some(match self {
      Intermediate::Monochrome(pixels) => {
        let data = convert_from_f32_scaled_u16(&pixels.data, 0, u16::MAX);
        DynamicImage::ImageLuma16(ImageBuffer::from_raw(pixels.dim().w as u32, pixels.dim().h as u32, data)?)
      }
      Intermediate::ThreeColor(pixels) => {
        let data = convert_from_f32_scaled_u16(&pixels.flatten(), 0, u16::MAX);
        DynamicImage::ImageRgb16(ImageBuffer::from_raw(pixels.dim().w as u32, pixels.dim().h as u32, data)?)
      }
      Intermediate::FourColor(pixels) => {
        let data = convert_from_f32_scaled_u16(&pixels.flatten(), 0, u16::MAX);
        DynamicImage::ImageRgba16(ImageBuffer::from_raw(pixels.dim().w as u32, pixels.dim().h as u32, data)?)
      }
    })
  }
}

#[derive(Clone)]
pub struct RawDevelop {
  pub steps: Vec<ProcessingStep>,
}

impl Default for RawDevelop {
  fn default() -> Self {
    Self {
      steps: vec![
        ProcessingStep::Rescale,
        ProcessingStep::Demosaic,
        ProcessingStep::FujiRotate,
        ProcessingStep::CropActiveArea,
        ProcessingStep::WhiteBalance,
        ProcessingStep::Calibrate,
        ProcessingStep::CropDefault,
        ProcessingStep::SRgb,
      ],
    }
  }
}

impl RawDevelop {
  pub fn new_with(steps: &[ProcessingStep]) -> Self {
    Self { steps: Vec::from(steps) }
  }

  /*
  pub fn linearize(rawimage: &RawImage) -> crate::Result<RgbF32> {
    todo!()
  }

  pub fn develop_monochrome_image(&self, rawimage: &RawImage) -> crate::Result<PixF32> {
    todo!()
  }

  pub fn develop_rgb_image(&self, rawimage: &RawImage) -> crate::Result<RgbF32> {
    todo!()
  }
   */

  /// Develop raw image and write result into TIFF.
  /// If demosaic is disabled or camera raw is monochrome, the TIFF
  /// has only one color channel.
  pub fn develop_intermediate(&self, rawimage: &RawImage) -> crate::Result<Intermediate> {
    self.develop_intermediate_owned(rawimage.clone())
  }

  /// 同 [`RawDevelop::develop_intermediate`]，但**接手所有权**：调用方已经不需要
  /// 这份 `RawImage` 时省掉一次整幅克隆（22MP 的 u16 数据就是 44MB 的拷贝）。
  pub fn develop_intermediate_owned(&self, mut rawimage: RawImage) -> crate::Result<Intermediate> {
    if self.steps.contains(&ProcessingStep::Rescale) {
      rawimage.apply_scaling()?;
    }

    let mut intermediate = match rawimage.cpp {
      1 => Intermediate::Monochrome(PixF32::new_with(rawimage.data.as_f32().into_owned(), rawimage.width, rawimage.height)),
      3 => Intermediate::ThreeColor(Color2D::<f32, 3>::new_with(
        rawimage.data.as_f32().chunks_exact(3).map(|x| [x[0], x[1], x[2]]).collect(),
        rawimage.width,
        rawimage.height,
      )),
      4 => Intermediate::FourColor(Color2D::<f32, 4>::new_with(
        rawimage.data.as_f32().chunks_exact(4).map(|x| [x[0], x[1], x[2], x[3]]).collect(),
        rawimage.width,
        rawimage.height,
      )),
      _ => todo!(),
    };

    // 半尺寸去马赛克（`DemosaicHalf`）：输出只有一半宽高，后面的裁切框要跟着减半。
    // 只在**真的用上了**才减半——X-Trans、四色传感器、Fuji 斜排这些没有 2×2 合桶
    // 可用（或者合桶后方向归一化对不上），仍然出全幅，裁切框不能跟着缩。
    let half_req = self.steps.contains(&ProcessingStep::DemosaicHalf);
    let mut used_half = false;
    if self.steps.contains(&ProcessingStep::Demosaic) || half_req {
      intermediate = match &rawimage.photometric {
        RawPhotometricInterpretation::Cfa(config) => {
          if let Intermediate::Monochrome(pixels) = intermediate {
            let roi = if self.steps.contains(&ProcessingStep::CropActiveArea) {
              if rawimage.active_area.is_some() && rawimage.fuji_rotation_width.is_some() {
                panic!("ActiveArea is not possible when rotation is not normalized");
              }
              rawimage.active_area.unwrap_or(pixels.rect())
            } else {
              pixels.rect()
            };
            if config.cfa.is_rgb() && config.sensor == SensorType::Bayer {
              let half = half_req && rawimage.fuji_rotation_width.is_none() && config.colors.plane_count() == 3;
              let mut rgb = if half {
                let sp = Superpixel3Channel::new();
                let out = sp.demosaic(&pixels, &config.cfa, &config.colors, roi);
                used_half = true;
                out
              } else {
                let ppg = PPGDemosaic::new();
                ppg.demosaic(&pixels, &config.cfa, &config.colors, roi)
              };

              // Fuji Rotate
              if self.steps.contains(&ProcessingStep::FujiRotate)
                && let Some(fuji_rotation_width) = rawimage.fuji_rotation_width
              {
                let extra_rotate = rawimage.camera.find_hint("fuji_rotate_90cw");
                rgb = fuji_normalize_rotation(&rgb, fuji_rotation_width, extra_rotate);
                log::debug!("dimension after rotate {:?}", rgb.dim());
              }
              Intermediate::ThreeColor(rgb)
            } else if config.cfa.unique_colors() == 4 && config.sensor == SensorType::Bayer {
              let linear = Bilinear4Channel::new();
              Intermediate::FourColor(linear.demosaic(&pixels, &config.cfa, &config.colors, roi))
            } else if config.cfa.is_rgb() && config.sensor == SensorType::Xtrans {
              // **X-Trans 不能 2×2 合桶**。它的 6×6 里并不是每个对齐的 2×2 块都
              // 含 2 绿 1 红 1 蓝：按标准排布，`G B / G G`（3 绿 1 蓝，缺红）、
              // `G G / R G`（3 绿 1 红，缺蓝）这类块占了一大半。按固定槽位合桶
              // 等于把绿当红、把蓝当绿——实测 X-T10 的档标定前均值 115/54/146
              // （严重偏品红），全幅去马赛克是 117/95/91。这种偏色靠后面的
              // CDF 标定补不回来（标完还剩 9 级红），只能老老实实全幅。
              let xtrans_demosaic = XTransBilinearDemosaic::new();
              Intermediate::ThreeColor(xtrans_demosaic.demosaic(&pixels, &config.cfa, &config.colors, roi))
            } else {
              todo!()
            }
          } else {
            intermediate
          }
        }
        _ => intermediate,
      };
    }

    if self.steps.contains(&ProcessingStep::Calibrate) {
      let mut xyz2cam: [[f32; 3]; 4] = [[0.0; 3]; 4];
      let d65_matrix: Vec<f32>;
      let (illu, matrix) = rawimage
        .color_matrix_find_first([
          Illuminant::D65, // Best option
          Illuminant::A,
          Illuminant::B,
          Illuminant::C,
          Illuminant::D50,
          Illuminant::D55,
          Illuminant::D75,
          Illuminant::Daylight,
          Illuminant::Flash,
        ])
        .unwrap_or_else(|| {
          log::warn!("No alternative matrix found, using identity matrix");
          (Illuminant::D65, IDENTITY_MATRIX_3.as_flattened().to_vec())
        });
      if illu == Illuminant::D65 {
        d65_matrix = matrix;
      } else {
        log::warn!("Image has no D65 illuminant matrix, alternative for Bradford adaption: {:?}", illu);
        d65_matrix = match matrix.len() {
          9 => adapt_bradford(&illu, &Illuminant::D65, &transform_1d::<3, 3>(&matrix).expect("Transformation failed"))
            .as_flattened()
            .to_vec(),
          _ => unimplemented!(),
        }
      }

      assert_eq!(d65_matrix.len() % 3, 0); // this is not so nice...
      let components = d65_matrix.len() / 3;
      for i in 0..components {
        for j in 0..3 {
          xyz2cam[i][j] = d65_matrix[i * 3 + j];
        }
      }

      // Some old images may not provide WB coeffs. Assume neutral WB in this case.
      // Must NOT go through `neutralwb()`: it derives multipliers from the deprecated
      // `xyz_to_cam`, which old camera profiles (e.g. Canon PowerShot A620) leave at
      // zero — that divides by zero, yields NaN and develops to a fully black frame.
      // Derive from the D65 colour matrix we just built instead.
      let mut wb = if rawimage.wb_coeffs[0].is_nan() {
        neutral_wb(&xyz2cam, components)
      } else {
        rawimage.wb_coeffs
      };
      if !self.steps.contains(&ProcessingStep::WhiteBalance) {
        wb = [1.0, 1.0, 1.0, 1.0];
      }

      log::debug!("wb: {:?}, coeff: {:?}", wb, xyz2cam);

      intermediate = match intermediate {
        Intermediate::Monochrome(_) => intermediate,
        Intermediate::ThreeColor(pixels) => Intermediate::ThreeColor(map_3ch_to_rgb(&pixels, &wb, xyz2cam)),
        Intermediate::FourColor(pixels) => Intermediate::ThreeColor(map_4ch_to_rgb(&pixels, &wb, xyz2cam)),
      };
    }

    if self.steps.contains(&ProcessingStep::CropDefault) {
      log::debug!("ProcessingStep: CropDefault");
      log::debug!("Crop: {:?}", rawimage.crop_area);
      log::debug!("active_area: {:?}", rawimage.active_area);
      if let Some(mut crop) = rawimage.crop_area.or(rawimage.active_area) {
        if (self.steps.contains(&ProcessingStep::Demosaic) || half_req) && self.steps.contains(&ProcessingStep::CropActiveArea) {
          // If active area crop was already applied during demosaic, we need to
          // adapt default crop to active area crop.
          if let Some(active_area) = &rawimage.active_area {
            crop = crop.adapt(active_area);
            log::debug!("Adapt crop to active_area: {:?}", crop);
          }
        }
        if used_half {
          // Superpixel debayer：中间结果只有一半宽高，裁切框同比例缩。
          // 合桶时 ROI 会被截成偶数宽高（active_area 是奇数就少一列），
          // 裁切框按比例缩之后可能刚好超出去一格——夹回来，别让 assert 炸掉
          // 整条显影（炸了就只能回落系统解码器，那张图的颜色也就换了脸）。
          crop.scale(0.5);
          let dim = intermediate.dim();
          if crop.p.x + crop.d.w > dim.w {
            crop.d.w = dim.w.saturating_sub(crop.p.x);
          }
          if crop.p.y + crop.d.h > dim.h {
            crop.d.h = dim.h.saturating_sub(crop.p.y);
          }
          log::debug!("Scale crop to 0.5: {:?}", crop);
        }
        // Only apply crop if dimensions differ.
        if crop.d != intermediate.dim() {
          log::debug!("crop: {:?}, intermediate dim: {:?}, rawimage: {:?}", crop, intermediate.dim(), rawimage.dim());
          intermediate = match intermediate {
            Intermediate::Monochrome(pixels) => Intermediate::Monochrome(pixels.crop(crop)),
            Intermediate::ThreeColor(pixels) => Intermediate::ThreeColor(pixels.crop(crop)),
            Intermediate::FourColor(pixels) => Intermediate::FourColor(pixels.crop(crop)),
          };
        }
      }
    }

    if self.steps.contains(&ProcessingStep::SRgb) {
      match &mut intermediate {
        Intermediate::Monochrome(pixels) => pixels.for_each(super::srgb::srgb_apply_gamma),
        Intermediate::ThreeColor(pixels) => pixels.for_each(super::srgb::srgb_apply_gamma_n),
        Intermediate::FourColor(pixels) => pixels.for_each(super::srgb::srgb_apply_gamma_n),
      };
    }

    Ok(intermediate)
  }

  /// Develop raw image and write result into TIFF.
  /// If demosaic is disabled or camera raw is monochrome, the TIFF
  /// has only one color channel.
  pub fn develop<W>(&self, rawimage: &RawImage, md: &RawMetadata, writer: W) -> crate::Result<()>
  where
    W: io::Write + io::Seek,
  {
    let intermediate = self.develop_intermediate(rawimage)?;

    let mut tiff = TiffWriter::new(writer)?;
    let mut root_ifd = DirectoryWriter::new();
    let mut exif_ifd = DirectoryWriter::new();

    // Add EXIF version 0220
    exif_ifd.add_tag_undefined(ExifTag::ExifVersion, vec![48, 50, 50, 48]);

    md.write_exif_tags(&mut tiff, &mut root_ifd, &mut exif_ifd)?;
    root_ifd.add_tag(TiffCommonTag::Make, rawimage.clean_make.as_str());
    root_ifd.add_tag(TiffCommonTag::Model, rawimage.clean_model.as_str());

    let exif_offset = exif_ifd.build(&mut tiff)?;

    root_ifd.add_tag(TiffCommonTag::ExifIFDPointer, exif_offset);
    root_ifd.add_tag(TiffCommonTag::Orientation, rawimage.orientation.to_u16());

    match intermediate {
      Intermediate::Monochrome(pixels) => {
        let data = convert_from_f32_scaled_u16(&pixels.data, 0, u16::MAX);
        let (strip_rows, strips) = tiff.write_strips_lzw(&data, 1, pixels.dim(), 0)?;
        let strip_offsets: Vec<u32> = strips.iter().map(|(offset, _)| *offset).collect();
        let strip_bytes: Vec<u32> = strips.iter().map(|(_, bytes)| *bytes).collect();
        root_ifd.add_tag(TiffCommonTag::Compression, 5);
        root_ifd.add_tag(TiffCommonTag::Predictor, 1);
        root_ifd.add_tag(TiffCommonTag::StripOffsets, &strip_offsets);
        root_ifd.add_tag(TiffCommonTag::StripByteCounts, &strip_bytes);
        root_ifd.add_tag(TiffCommonTag::BitsPerSample, [16_u16]);
        root_ifd.add_tag(TiffCommonTag::SamplesPerPixel, [1_u16]);
        root_ifd.add_tag(TiffCommonTag::PhotometricInt, [1_u16]);
        root_ifd.add_tag(TiffCommonTag::RowsPerStrip, strip_rows);
        root_ifd.add_tag(TiffCommonTag::ImageWidth, pixels.width as u16);
        root_ifd.add_tag(TiffCommonTag::ImageLength, pixels.height as u16);
      }
      Intermediate::ThreeColor(pixels) => {
        let data = convert_from_f32_scaled_u16(&pixels.flatten(), 0, u16::MAX);
        let (strip_rows, strips) = tiff.write_strips_lzw(&data, 3, pixels.dim(), 0)?;
        let strip_offsets: Vec<u32> = strips.iter().map(|(offset, _)| *offset).collect();
        let strip_bytes: Vec<u32> = strips.iter().map(|(_, bytes)| *bytes).collect();
        root_ifd.add_tag(TiffCommonTag::Compression, 5);
        root_ifd.add_tag(TiffCommonTag::Predictor, 1);
        root_ifd.add_tag(TiffCommonTag::StripOffsets, &strip_offsets);
        root_ifd.add_tag(TiffCommonTag::StripByteCounts, &strip_bytes);
        root_ifd.add_tag(TiffCommonTag::BitsPerSample, [16_u16, 16, 16]);
        root_ifd.add_tag(TiffCommonTag::SamplesPerPixel, [3_u16]);
        root_ifd.add_tag(TiffCommonTag::PhotometricInt, [2_u16]);
        root_ifd.add_tag(TiffCommonTag::RowsPerStrip, strip_rows);
        root_ifd.add_tag(TiffCommonTag::ImageWidth, pixels.width as u16);
        root_ifd.add_tag(TiffCommonTag::ImageLength, pixels.height as u16);
      }
      Intermediate::FourColor(pixels) => {
        let data = convert_from_f32_scaled_u16(&pixels.flatten(), 0, u16::MAX);
        let (strip_rows, strips) = tiff.write_strips_lzw(&data, 4, pixels.dim(), 0)?;
        let strip_offsets: Vec<u32> = strips.iter().map(|(offset, _)| *offset).collect();
        let strip_bytes: Vec<u32> = strips.iter().map(|(_, bytes)| *bytes).collect();
        root_ifd.add_tag(TiffCommonTag::Compression, 5);
        root_ifd.add_tag(TiffCommonTag::Predictor, 1);
        root_ifd.add_tag(TiffCommonTag::StripOffsets, &strip_offsets);
        root_ifd.add_tag(TiffCommonTag::StripByteCounts, &strip_bytes);
        root_ifd.add_tag(TiffCommonTag::BitsPerSample, [16_u16, 16, 16, 16]); // Extra-channel, even if PhotometricInt is RGB!
        root_ifd.add_tag(TiffCommonTag::SamplesPerPixel, [4_u16]);
        root_ifd.add_tag(TiffCommonTag::PhotometricInt, [2_u16]);
        root_ifd.add_tag(TiffCommonTag::RowsPerStrip, strip_rows);
        root_ifd.add_tag(TiffCommonTag::ImageWidth, pixels.width as u16);
        root_ifd.add_tag(TiffCommonTag::ImageLength, pixels.height as u16);
      }
    }

    tiff.build(root_ifd)?;

    Ok(())
  }
}

/// 档里没写白平衡系数时用的中性白：把 D65 白点（即 sRGB 的 1,1,1）映到相机
/// RGB，取倒数再对绿归一，就是"让中性灰在相机里三通道对齐"的那组倍数。
///
/// 老机器（CRW/A620 这类）的档里既没有 WB，相机配置也没有 `xyz_to_cam`，
/// 矩阵全零 → 任何除法都会出 NaN → 整帧显影成黑。这里每一步都验有限性和
/// 合理范围，兜底宁可回到 unity（轻微偏色）也绝不放 NaN 进显影。
///
/// `components` 是相机矩阵的行数：3 是普通 RGB，4 是 RGBE 这类四色传感器
/// （Sony F828），第 4 通道也要单独归一，否则翡翠通道会把画面拖绿。
fn neutral_wb(xyz2cam: &[[f32; 3]; 4], components: usize) -> [f32; 4] {
  const UNITY: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
  const D65: [f32; 3] = [0.95047, 1.0, 1.08883];

  let n = components.clamp(1, 4);
  let mut cam = [1.0_f32; 4];
  for i in 0..n {
    cam[i] = xyz2cam[i][0] * D65[0] + xyz2cam[i][1] * D65[1] + xyz2cam[i][2] * D65[2];
    // 用到的通道都得是正的有限值，否则这条白平衡没有意义。
    if !cam[i].is_finite() || cam[i] <= 0.0 {
      return UNITY;
    }
  }
  let green = cam[1];
  let wb = [green / cam[0], 1.0, green / cam[2], if n >= 4 { green / cam[3] } else { 1.0 }];
  // 倍数超过 4 倍基本就是矩阵坏了（正常日光倍率在 0.5~3 之间）。
  if wb.iter().any(|w| !w.is_finite() || *w < 0.25 || *w > 4.0) {
    return UNITY;
  }
  wb
}
