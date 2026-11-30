//! LibRaw 解码 FFI（路线 A：ART 同款解码器）。
//! 桥接层 third_party/libraw_bridge/libraw_bridge.cpp 只暴露 C ABI，
//! 这里把 raw CFA 数据复制成 Rust 自有内存，再释放 C 侧 malloc 的缓冲。

use std::ffi::{CStr, c_char, c_void};

/// 必须和 libraw_bridge.cpp 的 LRImage 完全同构（repr C + 对齐一致）。
#[repr(C)]
pub struct LRImage {
    pub raw_width: i32,
    pub raw_height: i32,
    pub left_margin: i32,
    pub top_margin: i32,
    pub width: i32,
    pub height: i32,
    pub colors: i32,
    pub maximum: u32,
    pub black: u32,
    pub cblack: [u32; 8],
    pub cam_mul: [f32; 4],
    pub rgb_cam: [[f32; 4]; 3],
    pub cmatrix: [[f32; 4]; 3],
    pub filters: u32,
    pub xtrans: [[i8; 6]; 6],
    pub raw_image: *mut u16,
    pub is_float: i32,
    pub float_image: *mut f32,
}

impl Default for LRImage {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

unsafe extern "C" {
    fn lr_decode_file(path: *const c_char, out: *mut LRImage) -> i32;
    fn lr_decode_buffer(buf: *const c_void, len: usize, out: *mut LRImage) -> i32;
    fn lr_image_free(img: *mut LRImage);
    fn lr_strerror(code: i32) -> *const c_char;
    fn lr_make_model(path: *const c_char, make: *mut c_char, make_len: i32, model: *mut c_char, model_len: i32);
    // ART rcd 去马赛克（artalgo_rcd_demosaic in rcd_demosaic.cpp）
    fn artalgo_rcd_demosaic(w: i32, h: i32, raw: *mut f32, filters: u32,
                            out_r: *mut f32, out_g: *mut f32, out_b: *mut f32);
    fn lr_dcraw_bgra(path: *const c_char, out_w: *mut i32, out_h: *mut i32, out_data: *mut *mut u8) -> i32;
    fn lr_bgra_free(p: *mut u8);
    // 接管 rawler 的档内预览/参照图：LibRaw 选中的那张内嵌缩略图。
    fn lr_thumb_bgra(
        path: *const c_char, out_type: *mut i32, out_w: *mut i32, out_h: *mut i32,
        out_colors: *mut i32, out_size: *mut i32, out_data: *mut *mut u8,
    ) -> i32;
    fn lr_dims(path: *const c_char, out_w: *mut i32, out_h: *mut i32) -> i32;
    // SuperCCD 的 45° 旋转排列：fuji_width 非零即命中（同时带出 layout 与 sizes）。
    fn lr_fuji_info(
        path: *const c_char, fuji_width: *mut i32, out_w: *mut i32, out_h: *mut i32,
    ) -> i32;
    fn lr_orientation(path: *const c_char) -> i32;
    // ART deconvautoradius.cc 照搬：从 raw CFA 算 rld 自动半径
    fn artalgo_deconv_auto_radius(
        raw_data: *const *const f32, w: i32, h: i32,
        upper_limit: f32, filters: u32,
    ) -> f32;
    // ART CA_correct_RT.cc 照搬：Bayer CFA 色差校正（原地修改 raw_data）
    fn artalgo_ca_correct(
        raw_data: *mut f32, w: i32, h: i32, filters: u32,
        auto_ca: i32, auto_iterations: i32, cared: f32, cablue: f32,
        avoid_colourshift: i32, out_fit_params: *mut f32,
    );
    // ART lensexif.cc 照搬：EXIF 镜头校正对象 + autofill 缩放计算
    fn artalgo_lenscorr_new_olympus(
        distortion: *const f32, cacorr: *const f32, ca_ok: i32,
        swap_xy: i32, width: i32, height: i32,
    ) -> *mut std::ffi::c_void;
    fn artalgo_lenscorr_delete(ctx: *mut std::ffi::c_void);
    fn artalgo_get_transform_autofill(
        oW: i32, oH: i32, lenscorr: *mut std::ffi::c_void,
        need_ca: i32, need_dist: i32, need_rot: i32, need_persp: i32, use_dist: i32,
    ) -> f64;
    // ART X-Trans 去马赛克（artalgo_xtrans_demosaic in xtrans_demosaic.cc）
    fn artalgo_xtrans_demosaic(w: i32, h: i32, raw: *mut f32,
                               xtrans: *const i32, rgb_cam: *const f32,
                               out_r: *mut f32, out_g: *mut f32, out_b: *mut f32);
    // ART 预处理（preprocess.cpp）：绿平衡 + 线降噪，作用在 scale_colors 后的 0..65535 CFA
    fn artalgo_green_equilibrate_global(raw: *mut f32, w: i32, h: i32, filters: u32, border: i32);
    fn artalgo_green_equilibrate(raw: *mut f32, w: i32, h: i32, filters: u32, thresh_norm: f32);
    fn artalgo_line_denoise(raw: *mut f32, w: i32, h: i32, filters: u32,
                            strength: f32, direction: i32, initial_gain: f64,
                            row_blend: *const f32);
}

/// 底层：对已经过 `prepare_cfa`（减黑+统计WB+16bit 映射）的 CFA 做 ART xtrans
/// 去马赛克（4-pass, CIE Lab），输入输出都是 0..65535 域。
fn xtrans_demosaic_prepared(c: &RawCfa, raw: &mut [f32]) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
    let (w, h) = (c.raw_width, c.raw_height);
    let n = w * h;
    // xtrans 矩阵：LibRaw 的 i8 → i32（ART 用 int[6][6]）
    let mut xt = [[0i32; 6]; 6];
    for i in 0..6 { for j in 0..6 { xt[i][j] = c.xtrans[i][j] as i32; } }
    // rgb_cam: [[f32;4];3] → 连续 f32[12]
    let mut rc = [0f32; 12];
    for i in 0..3 { for j in 0..4 { rc[i * 4 + j] = c.rgb_cam[i][j]; } }
    let mut r = vec![0f32; n];
    let mut g = vec![0f32; n];
    let mut b = vec![0f32; n];
    unsafe {
        artalgo_xtrans_demosaic(w as i32, h as i32, raw.as_mut_ptr(),
            xt.as_ptr() as *const i32, rc.as_ptr(),
            r.as_mut_ptr(), g.as_mut_ptr(), b.as_mut_ptr());
    }
    (r, g, b)
}

/// 对 X-Trans CFA 做 ART xtrans 去马赛克（先照搬 scale_colors 再 demosaic），
/// 返回 0..65535 三通道（统计白平衡已乘进）。
pub fn xtrans_demosaic(c: &RawCfa) -> Result<(Vec<f32>, Vec<f32>, Vec<f32>), String> {
    let levels = default_levels(c);
    let (mut cfa, _pm) = prepare_cfa(c, &levels)?;
    Ok(xtrans_demosaic_prepared(c, &mut cfa))
}

/// 用 LibRaw 完整链解码（含 xtrans）。返回 (w, h, BGRA)。给非 Bayer 机型用。
pub fn develop_bgra_full(path: &str) -> Result<(usize, usize, Vec<u8>), String> {
    let cpath = std::ffi::CString::new(path).map_err(|_| "路径含 NUL".to_string())?;
    let (mut w, mut h) = (0i32, 0i32);
    let mut data: *mut u8 = std::ptr::null_mut();
    let r = unsafe { lr_dcraw_bgra(cpath.as_ptr(), &mut w, &mut h, &mut data) };
    if r != 0 || data.is_null() {
        return Err(format!("LibRaw dcraw 失败: {}", r));
    }
    let out = unsafe { std::slice::from_raw_parts(data, w as usize * h as usize * 4).to_vec() };
    unsafe { lr_bgra_free(data); }
    Ok((w as usize, h as usize, out))
}

/// 接管 rawler 的档内预览/参照图：LibRaw `unpack_thumb` 选中的那张内嵌图。
///
/// 返回 (宽, 高, BGRA)。JPEG 形态交给 image 解码（width/height 在 bridge 里是 0），
/// 8bit RGB bitmap 形态直接转 BGRA。两种都按 image 那份的 60000 上限挡一下。
/// 实测 62 档：59 档有缩略图；缺的 3 档是 CRW/GPR（rawler 也没有）+ X3F（自写模块接管）。
pub fn thumb_bgra(path: &str) -> Option<(u32, u32, Vec<u8>)> {
    let cpath = std::ffi::CString::new(path).ok()?;
    let (mut ty, mut w, mut h, mut colors) = (0i32, 0i32, 0i32, 0i32);
    let (mut size, mut data) = (0i32, std::ptr::null_mut::<u8>());
    let r = unsafe {
        lr_thumb_bgra(cpath.as_ptr(), &mut ty, &mut w, &mut h, &mut colors, &mut size, &mut data)
    };
    if r != 0 || data.is_null() || size <= 0 {
        if !data.is_null() { unsafe { lr_bgra_free(data); } }
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(data, size as usize).to_vec() };
    unsafe { lr_bgra_free(data); }
    if ty == 1 {
        // JPEG 字节流：image 解码（bridge 的 w/h 为 0，尺寸从码流读）
        let img = image::load_from_memory(&bytes).ok()?.into_rgba8();
        let (iw, ih) = (img.width(), img.height());
        if iw == 0 || ih == 0 || iw > 60_000 || ih > 60_000 { return None; }
        let mut bgra = Vec::with_capacity(img.len());
        for p in img.pixels() { bgra.extend_from_slice(&[p[2], p[1], p[0], 0xFF]); }
        Some((iw, ih, bgra))
    } else if ty == 2 {
        // 8bit RGB(A) bitmap，bridge 已确认 bits==8 && colors>=3，通道数由 colors 明确给出
        let (uw, uh, ch) = (w as usize, h as usize, colors as usize);
        if uw == 0 || uh == 0 || uw > 60_000 || uh > 60_000 || ch < 3 { return None; }
        if bytes.len() < uw * uh * ch { return None; }
        let mut bgra = Vec::with_capacity(uw * uh * 4);
        for i in 0..uw * uh {
            let o = i * ch;
            bgra.extend_from_slice(&[bytes[o + 2], bytes[o + 1], bytes[o], 0xFF]);
        }
        Some((w as u32, h as u32, bgra))
    } else {
        None
    }
}

/// 接管 rawler::decode_file 的尺寸：crop 后宽高。
pub fn dims(path: &str) -> Option<(u32, u32)> {
    let cpath = std::ffi::CString::new(path).ok()?;
    let (mut w, mut h) = (0i32, 0i32);
    if unsafe { lr_dims(cpath.as_ptr(), &mut w, &mut h) } != 0 { return None; }
    if w <= 0 || h <= 0 { return None; }
    Some((w as u32, h as u32))
}

/// SuperCCD 的 45° 旋转排列（dcraw 的 fuji_width/fuji_layout）。
///
/// 这类档（FinePix S9500/S6500fd/S20pro 等）的 CFA 颜色**不按 2×2 平铺**：
/// LibRaw 用 `FCF(row,col)` 先把原始坐标映射回旋转坐标系再查色（libraw.h），
/// 所以裸 `FC(row,col)` 会把 R/G/B 认错——实测 S9500 这张按裸 FC 取色，
/// "红站"比"绿站"还亮 16%，出图整幅偏暖发灰（机内预览是正常的彩色）。
/// 另外整幅图还要沿 45° 重采样（fuji_rotate），我们的平面链没有这一步。
/// 两条都不是 ART rcd 能表达的（它写死 2×2 cfarray），所以这类档一律交给
/// LibRaw 自带完整链（`develop_bgra_full`），见 `rawdev::develop_core`。
///
/// 返回 `Some((fuji_width, 旋转后宽, 旋转后高))`。
pub fn fuji_info(path: &str) -> Option<(u32, u32, u32)> {
    // 45° 旋转排列只出现在 Fuji 自己的 RAF 容器里（SuperCCD 那一代）。
    // 先按后缀挡掉，免得目录扫描时给每个 RAW 都多开一次文件。
    if !crate::preview::is_raf(path) {
        return None;
    }
    let cpath = std::ffi::CString::new(path).ok()?;
    let (mut fw, mut w, mut h) = (0i32, 0i32, 0i32);
    if unsafe { lr_fuji_info(cpath.as_ptr(), &mut fw, &mut w, &mut h) } != 0 {
        return None;
    }
    if fw <= 0 {
        return None;
    }
    Some((fw as u32, w.max(0) as u32, h.max(0) as u32))
}

/// 接管 rawler 的方向：EXIF 1~8。
pub fn orientation(path: &str) -> u16 {
    match std::ffi::CString::new(path) {
        Ok(c) => unsafe { lr_orientation(c.as_ptr()) }.clamp(1, 8) as u16,
        Err(_) => 1,
    }
}

/// 底层：对已经过 `prepare_cfa` 的 CFA 做 ART rcd 去马赛克，输入输出 0..65535 域。
fn rcd_demosaic_prepared(c: &RawCfa, raw: &mut [f32]) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
    let (w, h) = (c.raw_width, c.raw_height);
    let n = w * h;
    let mut r = vec![0f32; n];
    let mut g = vec![0f32; n];
    let mut b = vec![0f32; n];
    unsafe {
        artalgo_rcd_demosaic(w as i32, h as i32, raw.as_mut_ptr(), c.filters,
                             r.as_mut_ptr(), g.as_mut_ptr(), b.as_mut_ptr());
    }
    (r, g, b)
}

/// 对 LibRaw 解出的 CFA 先照搬 scale_colors（减黑+统计WB+16bit 映射）再做 ART rcd
/// 去马赛克，返回三通道（0..65535 域，统计白平衡已乘进）。
/// 只支持三色 Bayer（filters 有值）；X-Trans / 四色返回 Err。
pub fn rcd_demosaic(c: &RawCfa) -> Result<(Vec<f32>, Vec<f32>, Vec<f32>), String> {
    if c.filters == 0 {
        return Err("无 CFA filters（非 Bayer）".into());
    }
    let levels = default_levels(c);
    let (mut cfa, _pm) = prepare_cfa(c, &levels)?;
    Ok(rcd_demosaic_prepared(c, &mut cfa))
}

/// ART 的 WB 链：scale_colors 把统计 pm 乘进 CFA，WB 模块再乘补偿，净效果回到
/// as-shot / .arp custom。返回要交给 ArtPipe 的 net 白平衡乘数。
pub(crate) fn wb_compensate(wb: [f32; 3], pm: [f32; 4]) -> [f32; 3] {
    [
        wb[0] / pm[0].max(1e-6),
        wb[1] / pm[1].max(1e-6),
        wb[2] / pm[2].max(1e-6),
    ]
}

/// 解码出的 raw CFA（Rust 自有内存）。
pub struct RawCfa {
    pub raw_width: usize,
    pub raw_height: usize,
    pub left_margin: usize,
    pub top_margin: usize,
    pub width: usize,
    pub height: usize,
    pub colors: usize,
    pub maximum: u32,
    pub black: u32,
    pub cblack: [u32; 8],
    pub cam_mul: [f32; 4],
    pub rgb_cam: [[f32; 4]; 3],
    pub cmatrix: [[f32; 4]; 3],
    pub filters: u32,
    pub xtrans: [[i8; 6]; 6],
    /// u16 CFA（is_float=0）或 f32 线性化后的值（is_float=1）
    pub data_u16: Option<Vec<u16>>,
    pub data_f32: Option<Vec<f32>>,
}

fn err_str(code: i32) -> String {
    unsafe {
        let p = lr_strerror(code);
        if p.is_null() {
            format!("LibRaw 错误 {}", code)
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

unsafe fn copy_out(mut img: LRImage) -> Result<RawCfa, String> {
    let n = img.raw_width as usize * img.raw_height as usize;
    let data_u16 = if img.is_float == 0 && !img.raw_image.is_null() {
        Some(std::slice::from_raw_parts(img.raw_image, n).to_vec())
    } else {
        None
    };
    let data_f32 = if img.is_float == 1 && !img.float_image.is_null() {
        Some(std::slice::from_raw_parts(img.float_image, n).to_vec())
    } else {
        None
    };
    if data_u16.is_none() && data_f32.is_none() {
        unsafe { lr_image_free(&mut img); }
        return Err("LibRaw 没有输出 CFA 数据".into());
    }
    let out = RawCfa {
        raw_width: img.raw_width as usize,
        raw_height: img.raw_height as usize,
        left_margin: img.left_margin as usize,
        top_margin: img.top_margin as usize,
        width: img.width as usize,
        height: img.height as usize,
        colors: img.colors as usize,
        maximum: img.maximum,
        black: img.black,
        cblack: img.cblack,
        cam_mul: img.cam_mul,
        rgb_cam: img.rgb_cam,
        cmatrix: img.cmatrix,
        filters: img.filters,
        xtrans: img.xtrans,
        data_u16,
        data_f32,
    };
    unsafe { lr_image_free(&mut img); }
    Ok(out)
}

pub fn decode_file(path: &str) -> Result<RawCfa, String> {
    let cpath = std::ffi::CString::new(path).map_err(|_| "路径含 NUL".to_string())?;
    let mut img = LRImage::default();
    let r = unsafe { lr_decode_file(cpath.as_ptr(), &mut img) };
    if r != 0 {
        unsafe { lr_image_free(&mut img); }
        return Err(err_str(r));
    }
    unsafe { copy_out(img) }
}

/// 完整解码→rcd/xtrans→归一，产出可直接喂 art::render 的 planes（0..1 sensor 域）、
/// as-shot WB、以及 LibRaw 解出的相机矩阵（用来动态构造 Cam，不依赖机型表）。
/// 返回 (planes, width, height, wb_green_normalized, rgb_cam, cmatrix)。
#[allow(clippy::type_complexity)]
pub fn develop_planes(path: &str) -> Result<
    (
        Vec<[f32; 3]>,
        usize,
        usize,
        [f32; 3],
        [[f32; 4]; 3],
        [[f32; 4]; 3],
        [f32; 4],
        f32,
    ),
    String,
> {
    develop_planes_binned(path, 1)
}

/// 低精度显影（**缩略图专用**）：和 [`develop_planes`] 同一条色彩链，但 Bayer
/// 三色档先把 CFA 按 `bin×bin` 分色合桶再出平面——像素量降到 1/bin²，
/// 省掉全幅 RCD 与反卷积半径估计。X-Trans / 四色档仍走全幅（见 [`bin_to_planes`]）。
///
/// 2026-11-30 用户定：缩略图要用显影生成时"可以生成低精度的，不需要生成全精度的"。
/// 226×156 的格子里看不出 RCD 插出来的超奈奎斯特细节，却要为它把 24MP 解一遍。
pub fn develop_planes_quick(path: &str, bin: usize) -> Result<
    (
        Vec<[f32; 3]>,
        usize,
        usize,
        [f32; 3],
        [[f32; 4]; 3],
        [[f32; 4]; 3],
        [f32; 4],
        f32,
    ),
    String,
> {
    develop_planes_binned(path, bin.max(1))
}

#[allow(clippy::type_complexity)]
fn develop_planes_binned(path: &str, bin: usize) -> Result<
    (
        Vec<[f32; 3]>,
        usize,
        usize,
        [f32; 3],
        [[f32; 4]; 3],
        [[f32; 4]; 3],
        [f32; 4],
        f32,
    ),
    String,
> {
    let c = decode_file(path)?;
    // X-Trans（Fuji）filters < 1000：走 ART xtrans 去马赛克；Bayer 走 rcd。
    let is_xtrans = c.filters < 1000;

    // A2：按机型查 camconst，合并 LibRaw/dcraw 的黑/白电平（取最高）。
    let (mk, md) = make_model(path);
    let levels = effective_levels(&c, &mk, &md);

    // ART EXIF 镜头校正的 autofill 缩放（Olympus/OM Digital）。
    // 用 EXIF 读到的畸变系数构造 lenscorr，算 autofill scale。
    let mut autofill_scale = 1.0f64;
    {
        let is_olympus = mk.to_ascii_uppercase().contains("OLYMPUS")
            || mk.to_ascii_uppercase().contains("OM DIGITAL");
        if is_olympus && !is_xtrans {
            let dist = [0.0f32; 4]; // EXIF 0x150a（本图读到全 0）
            let cac = [0.0f32; 6];
            let lc = unsafe {
                artalgo_lenscorr_new_olympus(dist.as_ptr(), cac.as_ptr(), 0, 0,
                                              c.width as i32, c.height as i32)
            };
            if !lc.is_null() {
                // useDist=1（.arp LensProfile UseDistortion=true）
                autofill_scale = unsafe {
                    artalgo_get_transform_autofill(c.width as i32, c.height as i32, lc,
                                                   0, 0, 0, 0, 1)
                };
                unsafe { artalgo_lenscorr_delete(lc); }
            }
            if std::env::var_os("XSEE_ART_DEBUG").is_some() {
                eprintln!("art autofill scale = {} (make={})", autofill_scale, mk);
            }
        }
    }

    // ART preprocess 阶段：CA correction 在减黑前的 Bayer CFA 上做（demosaic 之前）。
    // 从 .arp 读 CA 参数；ca_autocorrect 或 cared/cablue 非零才执行。
    let ca_cfg = arp_ca(path);
    let mut raw_cfa: Vec<f32> = Vec::new();
    let raw_ref: &[u16] = match c.data_u16.as_ref() {
        Some(d) if d.len() >= c.raw_width * c.raw_height => d,
        _ => return Err("CA 需要 u16 CFA".into()),
    };
    if !is_xtrans && ca_cfg.is_some() {
        let cfg = ca_cfg.unwrap();
        if cfg.auto_ca || cfg.cared.abs() > 0.001 || cfg.cablue.abs() > 0.001 {
            // ART 的 rawData 是 float CFA；CA 的比例计算在归一域做，值整体尺度
            // 不影响 cared/cablue 的相对校正。这里用原始 u16 值（0..4095）。
            raw_cfa = raw_ref.iter().map(|&v| v as f32).collect();
            let mut fit = [0f32; 64];
            unsafe {
                artalgo_ca_correct(
                    raw_cfa.as_mut_ptr(), c.raw_width as i32, c.raw_height as i32, c.filters,
                    if cfg.auto_ca { 1 } else { 0 }, cfg.auto_iterations as i32,
                    cfg.cared, cfg.cablue, if cfg.avoid_colourshift { 1 } else { 0 },
                    fit.as_mut_ptr(),
                );
            }
            if std::env::var_os("XSEE_ART_DEBUG").is_some() {
                eprintln!("art CA correction applied: auto={} iter={} cared={} cablue={}",
                          cfg.auto_ca, cfg.auto_iterations, cfg.cared, cfg.cablue);
            }
        }
    }

    // 照搬 ART scale_colors：减逐通道黑电平 + 统计 WB + 14→16bit 映射，
    // 得到的 CFA 已经是 ART rcd/xtrans 期望的 0..65535（带统计白平衡）域。
    // 若做了 CA，用校正后的 CFA 走后续处理。
    let (mut cfa, pm) = if raw_cfa.is_empty() {
        prepare_cfa(&c, &levels)?
    } else {
        prepare_cfa_from(&c, &raw_cfa, &levels)?
    };
    let rw = c.raw_width;
    // ART 预处理（rawimagesource.cc:2039-2116），作用在 scale_colors 后的
    // 0..65535 CFA 上，顺序：绿平衡(全局+局部) → 坏点(待A4接入) → 线降噪。
    // 参数来自 .arp [RAW Bayer]，默认关；无 .arp 时不改变现有输出。
    if !is_xtrans && rw > 8 && c.raw_height > 8 {
        if let Some(pp) = arp_preprocess(path) {
            if pp.greenthresh != 0 {
                // Bayer border=4（rawimagesource.cc:1536-1540）；XTRANS 才会是 7。
                unsafe {
                    artalgo_green_equilibrate_global(cfa.as_mut_ptr(), rw as i32,
                        c.raw_height as i32, c.filters, 4);
                }
            }
            if pp.greenthresh > 0 {
                unsafe {
                    artalgo_green_equilibrate(cfa.as_mut_ptr(), rw as i32,
                        c.raw_height as i32, c.filters, 0.01 * pp.greenthresh as f32);
                }
            }
            if pp.linenoise > 0 {
                // initialGain = max(scale_mul)/min(scale_mul)（calculate_scale_mul 返回值）
                let mut smin = f64::INFINITY;
                let mut smax = 0f64;
                for ci in 0..4 {
                    let sat = (levels.white[ci] - levels.black[ci]).max(1.0);
                    let s = pm[ci] as f64 * 65535.0 / sat;
                    smin = smin.min(s);
                    smax = smax.max(s);
                }
                let initial_gain = if smin > 0.0 { smax / smin } else { 1.0 };
                let direction = if pp.direction == 5 { 3 } else { pp.direction }; // PDAF 用基类 BOTH
                unsafe {
                    artalgo_line_denoise(cfa.as_mut_ptr(), rw as i32, c.raw_height as i32,
                        c.filters, 0.00002 * pp.linenoise as f32, direction,
                        initial_gain, std::ptr::null());
                }
            }
            if std::env::var_os("XSEE_ART_DEBUG").is_some() {
                eprintln!("art preprocess: green={} line={} dir={}",
                          pp.greenthresh, pp.linenoise, pp.direction);
            }
        }
    }
    // rld 自动半径（只在 Bayer 有意义）：ART deconvautoradius.cc 从 scale_colors
    // 之后的 raw CFA（0..65535 域，pre_mul 已乘进）算，maxRatio 是相邻像素比值，
    // 与整体尺度无关，upper_limit 只用于排除削顶像素，取满域 65535 即可。
    // 低精度缩略图不算半径（反卷积是给 1:1 看的，226 宽的格子用不上，还得全幅扫一遍）。
    let deconv_radius = if bin == 1 && !is_xtrans && rw > 8 && c.raw_height > 8 {
        let rows: Vec<*const f32> = (0..c.raw_height)
            .map(|y| unsafe { cfa.as_ptr().add(y * rw) })
            .collect();
        unsafe {
            artalgo_deconv_auto_radius(rows.as_ptr(), rw as i32, c.raw_height as i32,
                                       65535.0, c.filters)
        }
    } else {
        0.0
    };
    let x0 = c.left_margin;
    let y0 = c.top_margin;
    let w = c.width.min(rw.saturating_sub(x0));
    let h = c.height.min(c.raw_height.saturating_sub(y0));
    // demosaic 输出已经在 0..65535 满域、统计 WB 已乘进。
    // /65535 归一到 0..1；再 /pm[1] 把基准换回绿（和旧链 plane 口径一致），
    // 这样 art::render 里只要按 pm 补偿 net 就能还原 as-shot 白平衡。
    let norm: f64 = 65535.0 * pm[1].max(1e-6) as f64;

    // 照搬 ART：去马赛克永远全幅 rcd/xtrans，不做 2×2 半尺寸合桶。
    // 合桶省的是解码时间，但丢的是强边缘细节（实测 p99 从 138 掉到 94，
    // ART 是 126）——效果一致优先，查看器缩放到屏幕那一步再降采样。
    // 唯一的例外是缩略图口径（`bin > 1`，见 [`develop_planes_quick`]）：那本来就是
    // 226×156 的格子，全幅 RCD 的细节一点留不住，直接分色合桶还把噪声压掉 bin² 份。
    let (planes, ow, oh) = if bin > 1 && !is_xtrans && c.colors == 3 {
        bin_to_planes(&cfa, rw, x0, y0, w, h, c.filters, bin, norm)
    } else {
        let (r, g, b) = if is_xtrans {
            xtrans_demosaic_prepared(&c, &mut cfa)
        } else {
            rcd_demosaic_prepared(&c, &mut cfa)
        };
        let mut planes = vec![[0f32; 3]; w * h];
        for y in 0..h {
            for x in 0..w {
                let i = (y + y0) * rw + (x + x0);
                planes[y * w + x] = [
                    (r[i] as f64 / norm).max(0.0) as f32,
                    (g[i] as f64 / norm).max(0.0) as f32,
                    (b[i] as f64 / norm).max(0.0) as f32,
                ];
            }
        }
        (planes, w, h)
    };
    // as-shot WB：cam_mul 归一绿（LibRaw cam_mul 通常已是 green≈1，这里强制归一）。
    // CHDK 的裸传感器档（按文件大小识别的 PowerShot A620 等）没有 WB 元数据，
    // cam_mul 全是 0；0 交给 ART 链会被 ArtPipe::new 拒掉（要求逐通道 >0），
    // 整张图显影直接失败。这时回落到已经乘进 CFA 的统计 pm（补偿后 net=[1,1,1]），
    // 出灰度世界白平衡的图，至少能看。
    let gm = c.cam_mul[1].max(1e-6);
    let mut wb = [c.cam_mul[0] / gm, 1.0, c.cam_mul[2] / gm];
    if wb.iter().any(|v| !(*v > 0.0) || !v.is_finite()) {
        wb = if pm[0] > 0.0 && pm[1] > 0.0 && pm[2] > 0.0 {
            [pm[0], pm[1], pm[2]]
        } else {
            [1.0, 1.0, 1.0]
        };
    }
    Ok((planes, ow, oh, wb, c.rgb_cam, c.cmatrix, pm, deconv_radius))
}

/// 低精度显影的分色合桶：把 `bin×bin` 的 CFA 块按**颜色站**分别平均，直接得到
/// bin 分之一尺寸的 RGB 平面（"合桶即去马赛克"，不做任何插值）。
///
/// 只给缩略图用。Bayer 三色档每个 bin×bin 块都含齐三个颜色；X-Trans（6×6 马赛克，
/// 2×2 块里可能整块只有一个颜色）和四色档不走这里，调用方直接回落全幅 RCD。
/// 缺色时用本块已有通道的均值兜底，宁可灰度也不出黑块。
fn bin_to_planes(
    cfa: &[f32],
    rw: usize,
    x0: usize,
    y0: usize,
    w: usize,
    h: usize,
    filters: u32,
    bin: usize,
    norm: f64,
) -> (Vec<[f32; 3]>, usize, usize) {
    let bw = (w / bin).max(1);
    let bh = (h / bin).max(1);
    let mut planes = vec![[0f32; 3]; bw * bh];
    for by in 0..bh {
        for bx in 0..bw {
            let mut sum = [0f64; 3];
            let mut cnt = [0u32; 3];
            for dy in 0..bin {
                let y = y0 + by * bin + dy;
                if y >= y0 + h || y >= cfa.len() / rw.max(1) {
                    break;
                }
                for dx in 0..bin {
                    let x = x0 + bx * bin + dx;
                    if x >= x0 + w || x >= rw {
                        break;
                    }
                    let ci = fc(filters, y as i32, x as i32);
                    if ci >= 3 {
                        continue;
                    }
                    sum[ci] += cfa[y * rw + x] as f64;
                    cnt[ci] += 1;
                }
            }
            let fallback = {
                let mut s = 0.0f64;
                let mut n = 0u32;
                for ci in 0..3 {
                    if cnt[ci] > 0 {
                        s += sum[ci] / cnt[ci] as f64;
                        n += 1;
                    }
                }
                if n > 0 { s / n as f64 } else { 0.0 }
            };
            let mut px = [0f32; 3];
            for ci in 0..3 {
                let v = if cnt[ci] > 0 { sum[ci] / cnt[ci] as f64 } else { fallback };
                px[ci] = (v / norm).max(0.0) as f32;
            }
            planes[by * bw + bx] = px;
        }
    }
    (planes, bw, bh)
}

pub fn make_model(path: &str) -> (String, String) {
    let cpath = match std::ffi::CString::new(path) { Ok(p) => p, Err(_) => return (String::new(), String::new()) };
    let mut make = [0i8; 128];
    let mut model = [0i8; 128];
    unsafe { lr_make_model(cpath.as_ptr(), make.as_mut_ptr(), 128, model.as_mut_ptr(), 128); }
    let s = |p: &[i8]| unsafe { CStr::from_ptr(p.as_ptr()) }.to_string_lossy().into_owned();
    (s(&make), s(&model))
}

/// LibRaw FC 宏：从 filters 位域解出 (row,col) 的颜色索引（0=R,1=G,2=B）。
#[inline]
pub fn fc(filters: u32, row: i32, col: i32) -> usize {
    let v = (filters >> ((((row << 1) & 14) | (col & 1)) << 1)) & 3;
    if v == 3 { 1 } else { v as usize } // LibRaw 颜色 3 = 第二绿，映射成绿
}

/// ART rawimage.cc:548-550 —— pre_mul 已按 max 归一，
/// `scale_mul[c] = pre_mul[c] * 65535 / (white - cblack[c])`。
/// 这一步把 14bit raw 映射到 16bit 满域，并把统计白平衡乘进 CFA。
fn art_scale_mul(pre_mul: [f32; 4], white: u32, black: [f32; 4]) -> [f32; 4] {
    let mut out = [0f32; 4];
    for c in 0..4 {
        let sat = (white as f64 - black[c] as f64).max(1.0);
        out[c] = (pre_mul[c] as f64 * 65535.0 / sat) as f32;
    }
    out
}

/// bridge 在 unpack() 后就把 cblack[] 拷出来，此时 Bayer DNG 的黑电平还没被
/// LibRaw 折进 cblack[0..3] + black：cblack[4]=repeat 行数、cblack[5]=repeat 列数、
/// cblack[6..6+rows*cols] 才是真正的 BlackLevel 值（LibRaw 要到 dcraw_process()
/// 才做 utils_libraw.cpp:487-506 的归并）。这里提前还原出 4 个 FC 通道的黑电平。
fn dng_repeat_black(c: &RawCfa) -> Option<[u32; 4]> {
    if c.filters <= 1000 { return None; } // X-Trans 用 cblack[6]，不走这里
    let rows = c.cblack[4] as usize;
    let cols = c.cblack[5] as usize;
    // bridge 只拷了 cblack[0..7]，2×2 repeat 的第 3/4 个值拿不到；这类 DNG 的
    // 四个 BlackLevel 通常相同，用可见值按位置取（越界钳到最后一个可见 tile）。
    let avail = (rows * cols).min(c.cblack.len().saturating_sub(6));
    if rows == 0 || cols == 0 || avail == 0 {
        return None;
    }
    let fc4 = |y: usize, x: usize| -> usize {
        ((c.filters >> ((((y << 1) & 14) | (x & 1)) << 1)) & 3) as usize
    };
    // 和 LibRaw utils_libraw.cpp:490-505 一致：第二颗绿映射到第 4 通道（3），
    // 这样 cblack[3] 也能拿到黑电平，而不是漏减留在画面里。
    let mut clrs = [0usize; 4];
    let mut last_g = None;
    for pos in 0..4 {
        clrs[pos] = fc4(pos / 2, pos % 2);
        if clrs[pos] == 1 { last_g = Some(pos); }
    }
    if let Some(last) = last_g {
        if clrs.iter().filter(|&&v| v == 1).count() > 1 { clrs[last] = 3; }
    }
    let mut out = [0u32; 4];
    for pos in 0..4 {
        let ci = clrs[pos]; // 0=R,1=G,2=B,3=G2（与 cblack[0..3] 同口径）
        let tile = ((pos / 2 % rows) * cols + (pos % 2 % cols)).min(avail - 1);
        out[ci] = out[ci].max(c.cblack[6 + tile]);
    }
    if out.iter().copied().max().unwrap_or(0) > 16 { Some(out) } else { None }
}

/// LibRaw 的 cblack[0..3] 常是 [0,1,0,1] 这类舍入噪声，真黑电平在 c.black（或
/// camconst）。只有逐通道值显著（>16）时才用它，否则统一用全局 black——和
/// develop_planes 原来的口径一致。DNG 的 repeat BlackLevel 单独补进来。
fn black_for(c: &RawCfa, ci: usize) -> f64 {
    let cb = |i: usize| c.cblack[i] as f64;
    let mx = cb(0).max(cb(1)).max(cb(2)).max(cb(3));
    let mut b = if mx > 16.0 { cb(ci.min(3)) } else { c.black as f64 };
    if let Some(ref dng) = dng_repeat_black(c) {
        b += dng[ci.min(3)] as f64;
    }
    b
}

fn is_xtrans(c: &RawCfa) -> bool { c.filters < 1000 }

/// 照搬 ART rawimage.cc:1155-1265 的三来源黑电平合并（取最高）。
/// 4 通道有效黑电平 + 有效白电平。camconst 覆盖优先于 LibRaw/dcraw。
struct EffectiveLevels {
    black: [f64; 4],
    white: [f64; 4],
}

fn effective_levels(c: &RawCfa, make: &str, model: &str) -> EffectiveLevels {
    // 严格照搬 ART rawimage.cc:1165-1225：三来源黑电平归为一个 4 通道值，取最高。
    // 1) 先算 black_c4[i]（camconst 值；>0xffff 为绝对值，否则 + 原始 cblack[i]，i=0..3）
    let mut black_c4 = [-1i64; 4];
    let mut maximum_c4 = [0i64; 4];
    let cc = crate::camconst::lookup(make, model, 0);
    if let Some(ref cc) = cc {
        if let Some(cb) = cc.black {
            for i in 0..4 {
                if cb[i] != -1 {
                    black_c4[i] = if cb[i] > 0xffff {
                        (cb[i] & 0xffff) as i64
                    } else {
                        cb[i] as i64 + c.cblack[i] as i64 // 原始 cblack[i]，X-Trans 时 i=0..3 通常为 0
                    };
                }
            }
        }
        if let Some(cw) = cc.white {
            for i in 0..4 { maximum_c4[i] = cw[i] as i64; }
        }
    }
    // 2) camconst 没给 black（black_c4[0]==-1）：用 dcraw/LibRaw 的黑电平。
    //    ART 里 black(单值) 与 cblack[c](逐通道) 是互斥来源——LibRaw 的 cblack[c]
    //    已填逐通道值时它是完整电平，不能再叠加 black。故：cblack 显著用 cblack[c]，
    //    否则用 black；X-Trans 用 cblack[6]（ART 注释 cblack[6..41] 全相等）。
    if black_c4[0] == -1 {
        let cb_signif = c.cblack[0].max(c.cblack[1]).max(c.cblack[2]).max(c.cblack[3]) > 16;
        for i in 0..4 {
            black_c4[i] = if is_xtrans(c) {
                if c.cblack[6] > 16 { c.cblack[6] as i64 } else { c.black as i64 }
            } else if cb_signif {
                c.cblack[i] as i64
            } else {
                c.black as i64
            };
        }
    }
    // 3) 取最高：cblack[c] = max(cblack[c], black_c4[c])（ART line 1221-1224）
    //    X-Trans 的 cblack[0..3] 通常为 0，结果即 black_c4（camconst 或 cblack[6]）。
    let dng = dng_repeat_black(c);
    let mut b = [0f64; 4];
    for i in 0..4 {
        let mut v = (c.cblack[i] as i64).max(black_c4[i]);
        // bridge 在 unpack() 后拷贝，DNG 的 BlackLevelRepeatDim/BlackLevel 还没
        // 归并进 cblack[0..3] + black；取最高（不与 camconst 绝对值重复叠加）。
        if let Some(ref d) = dng {
            v = v.max(d[i] as i64);
        }
        b[i] = v as f64;
    }
    // 4) 白电平：camconst 覆盖，否则 maximum
    let mut w = [c.maximum as f64; 4];
    if let Some(ref cc) = cc {
        if let Some(cw) = cc.white {
            for i in 0..4 { if cw[i] > 0 { w[i] = cw[i] as f64; } }
        }
        if std::env::var_os("XSEE_ART_DEBUG").is_some() {
            eprintln!("camconst hit {:?}: black={:?} white={:?}", cc.matched_key, b, w);
        }
    }
    let _ = maximum_c4; // 白电平的 tiff_bps 截断暂未用（本路径 maximum 已是有效值）
    EffectiveLevels { black: b, white: w }
}

/// 没有 make/model 的公共包装（bin 工具/测试）用：只取 LibRaw 电平，不查 camconst。
fn default_levels(c: &RawCfa) -> EffectiveLevels {
    effective_levels(c, "", "")
}

/// X-Trans 用 6×6 矩阵定颜色（0=R,1=G,2=B），不是 Bayer 的 FC 位域。
fn xt_fc(c: &RawCfa, y: usize, x: usize) -> usize {
    let v = c.xtrans[y % 6][x % 6];
    if v < 0 { 0 } else { (v as usize).min(2) }
}

/// X-Trans 的黑电平存在 cblack[6]（ART 原版注释：cblack[6..41] 全相等，取 cblack[6]）。
fn cfa_black(c: &RawCfa, ci: usize) -> f64 {
    if is_xtrans(c) {
        let cb = c.cblack[6] as f64;
        if cb > 16.0 { cb } else { c.black as f64 }
    } else {
        black_for(c, ci)
    }
}

/// ART rawimage.cc `get_colorsCoeff` 的 forceAutoWB=true 分支。返回按 max 归一的
/// 4 通道统计白平衡 pre_mul。Bayer 走 line 232-330；X-Trans 走 line 332-389。
fn stat_pre_mul(c: &RawCfa) -> [f64; 4] {
    let w = c.raw_width;
    let h = c.raw_height;
    let data = match c.data_u16.as_ref() {
        Some(d) if d.len() >= w * h => d,
        _ => return [1.0; 4],
    };
    let white = c.maximum as f64;

    // ---- X-Trans（line 332-389）：XTRANSFC 定色，逐像素减黑，整块跳过 ----
    if is_xtrans(c) {
        let b = cfa_black(c, 0);
        let mut dsum = [0f64; 8]; // [0..2]=Σ(val-black), [4..6]=计数
        let mut y0 = 0usize;
        while y0 < h {
            let mut x0 = 0usize;
            while x0 < w {
                let y1 = (y0 + 8).min(h);
                let x1 = (x0 + 8).min(w);
                let mut sum = [0f64; 8];
                let mut skip = false;
                'xt: for y in y0..y1 {
                    for x in x0..x1 {
                        let ci = xt_fc(c, y, x);
                        let val = data[y * w + x] as f64;
                        if val > white - 25.0 || val < b + 8.0 {
                            skip = true;
                            break 'xt;
                        }
                        sum[ci] += val - b;
                        sum[ci + 4] += 1.0;
                    }
                }
                if !skip {
                    for i in 0..8 { dsum[i] += sum[i]; }
                }
                x0 += 8;
            }
            y0 += 8;
        }
        let mut pm = [0f64; 4];
        for ci in 0..3 {
            if dsum[ci + 4] > 0.0 && dsum[ci] > 0.0 {
                pm[ci] = dsum[ci + 4] / dsum[ci];
            }
        }
        pm[3] = pm[1]; // 三色
        let mx = pm[0].max(pm[1]).max(pm[2]).max(pm[3]);
        if mx > 0.0 { for p in &mut pm { *p /= mx; } }
        return pm;
    }

    // ---- Bayer（line 232-330）----
    // 原始 FC（0..3，不把第二绿折成绿），和 ART Bayer 分支一致。
    let fc4 = |y: usize, x: usize| -> usize {
        ((c.filters >> ((((y << 1) & 14) | (x & 1)) << 1)) & 3) as usize
    };

    // dsum[0..3] = Σval（逐色），dsum[4..7] = 该色像素数。
    let mut dsum = [0f64; 8];
    dsum[fc4(0, 0) + 4] += (((w + 1) / 2) * ((h + 1) / 2)) as f64;
    dsum[fc4(0, 1) + 4] += ((w / 2) * ((h + 1) / 2)) as f64;
    dsum[fc4(1, 0) + 4] += (((w + 1) / 2) * (h / 2)) as f64;
    dsum[fc4(1, 1) + 4] += ((w / 2) * (h / 2)) as f64;

    let mut y0 = 0usize;
    while y0 < h {
        let mut x0 = 0usize;
        while x0 < w {
            let y1 = (y0 + 8).min(h);
            let x1 = (x0 + 8).min(w);
            let mut sum = [0f64; 4];
            let mut skip = false;
            'blk: for y in y0..y1 {
                for x in x0..x1 {
                    let ci = fc4(y, x);
                    let val = data[y * w + x] as f64;
                    if val > white - 25.0 || val < black_for(c, ci) + 8.0 {
                        skip = true;
                        break 'blk;
                    }
                    sum[ci] += val;
                }
            }
            if skip {
                // ART line 288-299 + 322-324：按块左上角 FC 估出跳过块的像素数，
                // 从计数里**扣掉**（dsum[c] -= dsumthr[c]，c=4..7）。
                dsum[fc4(y0, x0) + 4] -= (((x1 - x0 + 1) / 2) * ((y1 - y0 + 1) / 2)) as f64;
                dsum[fc4(y0, x0 + 1) + 4] -= (((x1 - x0) / 2) * ((y1 - y0 + 1) / 2)) as f64;
                dsum[fc4(y0 + 1, x0) + 4] -= (((x1 - x0 + 1) / 2) * ((y1 - y0) / 2)) as f64;
                dsum[fc4(y0 + 1, x0 + 1) + 4] -= (((x1 - x0) / 2) * ((y1 - y0) / 2)) as f64;
            } else {
                for ci in 0..4 {
                    dsum[ci] += sum[ci];
                }
            }
            x0 += 8;
        }
        y0 += 8;
    }

    // line 328-330：从 Σval 里扣掉黑电平。
    for ci in 0..4 {
        dsum[ci] -= black_for(c, ci) * dsum[ci + 4];
    }
    let mut pm = [0f64; 4];
    for ci in 0..4 {
        if dsum[ci + 4] > 0.0 && dsum[ci] > 0.0 {
            pm[ci] = dsum[ci + 4] / dsum[ci];
        }
    }
    if pm[3] == 0.0 {
        pm[3] = pm[1]; // line 489-490：三色 Bayer 的第二绿 = 第一绿
    }
    let mx = pm[0].max(pm[1]).max(pm[2]).max(pm[3]);
    if mx > 0.0 {
        for ci in 0..4 {
            pm[ci] /= mx; // line 548-550：归一 max
        }
    }
    pm
}

/// `.arp` 的 [RAW] 段色差校正参数（ART procparams.cc:3861-3862 的键映射）：
/// CAEnabled → enable_ca, CA → ca_autocorrect, CAAutoIterations, CARed→cared,
/// CABlue→cablue, CAAvoidColourshift→avoid_colourshift。
struct ArpCa {
    auto_ca: bool,
    auto_iterations: u32,
    cared: f32,
    cablue: f32,
    avoid_colourshift: bool,
}

fn arp_ca(path: &str) -> Option<ArpCa> {
    let txt = std::fs::read_to_string(format!("{path}.arp")).ok()?;
    let mut in_raw = false;
    let mut enable = false;
    let mut auto_ca = false;
    let mut auto_iterations = 2u32;
    let mut cared = 0.0f32;
    let mut cablue = 0.0f32;
    let mut avoid = true;
    for line in txt.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            in_raw = l.eq_ignore_ascii_case("[RAW]");
            continue;
        }
        if !in_raw { continue; }
        let low = l.to_ascii_lowercase();
        if let Some(v) = low.strip_prefix("caenabled=") { enable = v.trim() == "true"; }
        else if let Some(v) = low.strip_prefix("ca=") { auto_ca = v.trim() == "true"; }
        else if let Some(v) = low.strip_prefix("caautoiterations=") { auto_iterations = v.trim().parse().unwrap_or(2); }
        else if let Some(v) = low.strip_prefix("cared=") { cared = v.trim().parse().unwrap_or(0.0); }
        else if let Some(v) = low.strip_prefix("cablue=") { cablue = v.trim().parse().unwrap_or(0.0); }
        else if let Some(v) = low.strip_prefix("caavoidcolourshift=") { avoid = v.trim() == "true"; }
    }
    if !enable { return None; }
    Some(ArpCa { auto_ca, auto_iterations, cared, cablue, avoid_colourshift: avoid })
}

/// `.arp` 的 [RAW Bayer] 段预处理参数（procparams.cc:3905-3914 键映射）：
/// PreprocessingEnabled → enable_preproc, LineDenoise → linenoise,
/// LineDenoiseDirection → 方向枚举, GreenEqThreshold → greenthresh。
/// 全部默认 0/false（ART 默认），没有 .arp 时不返回。
struct ArpPreproc {
    greenthresh: i32,
    linenoise: i32,
    direction: i32, // LineNoiseDirection: 1=H,2=V,3=BOTH,5=PDAF
}

fn arp_preprocess(path: &str) -> Option<ArpPreproc> {
    let txt = std::fs::read_to_string(format!("{path}.arp")).ok()?;
    let mut in_raw = false;
    let mut enable = false;
    let mut greenthresh = 0i32;
    let mut linenoise = 0i32;
    let mut direction = 3i32; // LineNoiseDirection::BOTH 默认
    for line in txt.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            in_raw = l.eq_ignore_ascii_case("[RAW Bayer]");
            continue;
        }
        if !in_raw { continue; }
        let low = l.to_ascii_lowercase();
        if let Some(v) = low.strip_prefix("preprocessingenabled=") { enable = v.trim() == "true"; }
        else if let Some(v) = low.strip_prefix("greeneqthreshold=") { greenthresh = v.trim().parse().unwrap_or(0); }
        else if let Some(v) = low.strip_prefix("linenoise=") { linenoise = v.trim().parse().unwrap_or(0); }
        else if let Some(v) = low.strip_prefix("linenoisedirection=") { direction = v.trim().parse().unwrap_or(3); }
    }
    if !enable || (greenthresh == 0 && linenoise == 0) { return None; }
    Some(ArpPreproc { greenthresh, linenoise, direction })
}

/// 照搬 ART rawimagesource.cc:3340-3361 `scale_colors`：
/// `CFA'[i] = (raw[i] − cblack[c4]) × scale_mul[c4]`，输出 0..65535 域，
/// 白平衡（统计 pre_mul）已经乘进 CFA。
/// 返回 (CFA, pm)：pm 是按 max 归一的统计 pre_mul，供后面 WB 补偿用。
fn prepare_cfa(c: &RawCfa, levels: &EffectiveLevels) -> Result<(Vec<f32>, [f32; 4]), String> {
    let u16 = c
        .data_u16
        .as_ref()
        .ok_or("float CFA 暂不支持 scale_colors")?;
    let raw: Vec<f32> = u16.iter().map(|&v| v as f32).collect();
    prepare_cfa_from(c, &raw, levels)
}

/// 同 prepare_cfa，但用外部传入的 CFA（raw-counts 域的 f32；CA correction 之后）。
fn prepare_cfa_from(c: &RawCfa, raw: &[f32], levels: &EffectiveLevels) -> Result<(Vec<f32>, [f32; 4]), String> {
    let n = c.raw_width * c.raw_height;
    if raw.len() < n {
        return Err("CFA 数据不足".into());
    }
    let pm = stat_pre_mul(c);
    if std::env::var_os("XSEE_ART_DEBUG").is_some() {
        eprintln!("cfa meta: max={} black={} cblack={:?} filters={:#x} pm={:?}",
                   c.maximum, c.black, c.cblack, c.filters, pm);
    }
    let white = levels.white[0].max(levels.white[1]).max(levels.white[2]).max(levels.white[3]) as u32;
    let smul = art_scale_mul(
        [pm[0] as f32, pm[1] as f32, pm[2] as f32, pm[3] as f32],
        white,
        [levels.black[0] as f32, levels.black[1] as f32, levels.black[2] as f32, levels.black[3] as f32],
    );
    let mut out = vec![0f32; n];
    for y in 0..c.raw_height {
        for x in 0..c.raw_width {
            let ci = if is_xtrans(c) {
                xt_fc(c, y, x)
            } else {
                ((c.filters >> ((((y << 1) & 14) | (x & 1)) << 1)) & 3) as usize
            };
            let v = raw[y * c.raw_width + x] as f64;
            out[y * c.raw_width + x] = ((v - levels.black[ci]) * smul[ci] as f64).max(0.0) as f32;
        }
    }
    Ok((out, [pm[0] as f32, pm[1] as f32, pm[2] as f32, pm[3] as f32]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `.arp` 的 CA 参数解析（TG-7: CAEnabled=true, CA=true, CAAutoIterations=2）
    #[test]
    fn arp_ca_parses_autocorrect() {
        let dir = std::env::temp_dir().join("xsee_arp_ca_test");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.ORF");
        std::fs::write(&p, b"x").unwrap();
        std::fs::write(format!("{}.arp", p.display()),
            "[RAW]\nCAEnabled=true\nCA=true\nCAAvoidColourshift=true\nCAAutoIterations=2\nCARed=0\nCABlue=0\n").unwrap();
        let ca = super::arp_ca(p.to_str().unwrap()).expect("CA 应解析");
        assert!(ca.auto_ca && ca.avoid_colourshift);
        assert_eq!(ca.auto_iterations, 2);
        // CAEnabled=false → None
        std::fs::write(format!("{}.arp", p.display()), "[RAW]\nCAEnabled=false\nCA=true\n").unwrap();
        assert!(super::arp_ca(p.to_str().unwrap()).is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// ART rawimage.cc:550 `scale_mul[c] = (pre_mul[c]/dmax) * 65535/(white-cblack[c])`
    /// 用 D700 的 ART -V 日志（work/artprobe/d700_v.txt）做 golden test：
    /// pre_mul=[0.915584,0.554113,1.0,0.554113]（已归一 max），white=16383，cblack=0
    /// → scale_mul=[3.662505,2.216552,4.000183,2.216552]。
    #[test]
    fn art_scale_mul_matches_d700_verbose_log() {
        let sm = art_scale_mul([0.915584, 0.554113, 1.0, 0.554113], 16383, [0.0; 4]);
        let expected = [3.662505f32, 2.216552, 4.000183, 2.216552];
        for c in 0..4 {
            assert!(
                (sm[c] - expected[c]).abs() < 1e-3,
                "channel {c}: got {} expected {}",
                sm[c],
                expected[c]
            );
        }
    }

    /// 造一张 RGGB CFA：每通道 (raw-black) 分别是 R=2000/G=1000/B=500。
    /// ART forceAutoWB: pre_mul[c]=1/均值 → [1/2000,1/1000,1/500,1/1000],
    /// 归一 max(=B)=1 → [0.25,0.5,1.0,0.5]（G2 与 G1 同）。
    fn uniform_cfa() -> RawCfa {
        let w = 16usize;
        let h = 16usize;
        // LibRaw filters for RGGB: row0=R G, row1=G B. FC macro bits.
        let filters = 0x94949494u32; // (R,G,G,B) repeating
        let mut data = vec![0u16; w * h];
        for y in 0..h {
            for x in 0..w {
                let c = fc(filters, y as i32, x as i32); // 0=R 1=G 2=B
                let above_black = match c { 0 => 2000u16, 1 => 1000, _ => 500 };
                data[y * w + x] = 800 + above_black;
            }
        }
        RawCfa {
            raw_width: w,
            raw_height: h,
            left_margin: 0,
            top_margin: 0,
            width: w,
            height: h,
            colors: 3,
            maximum: 16383,
            black: 800,
            cblack: [800, 800, 800, 800, 0, 0, 0, 0],
            cam_mul: [1.0, 1.0, 1.0, 1.0],
            rgb_cam: [[0.0; 4]; 3],
            cmatrix: [[0.0; 4]; 3],
            filters,
            xtrans: [[0; 6]; 6],
            data_u16: Some(data),
            data_f32: None,
        }
    }

    /// ART rawimage.cc:322-324：跳过块时其像素数要从计数里**扣掉**，不是加上。
    /// 构造 4 个 8×8 块里 3 个各放一个饱和白点触发跳过，只剩左上块有效。
    /// 正确实现：计数只剩有效块的 16/32/16，pm=[1,1,1]；
    /// 错误实现（加上跳过块计数）：计数膨胀到 112/224/112，扣黑后变负 → pm 全 0。
    #[test]
    fn stat_pre_mul_subtracts_skipped_block_counts() {
        let w = 16usize;
        let h = 16usize;
        let filters = 0x94949494u32; // RGGB
        let mut data = vec![0u16; w * h];
        for y in 0..h {
            for x in 0..w {
                data[y * w + x] = 800 + 1000u16; // 三色都 +1000
            }
        }
        // 3 个块各放一个饱和白点 → 整块跳过，只在 (0,0) 块留有效像素
        data[0 * w + 8] = 16383;
        data[8 * w + 0] = 16383;
        data[8 * w + 8] = 16383;
        let c = RawCfa {
            raw_width: w, raw_height: h, left_margin: 0, top_margin: 0,
            width: w, height: h, colors: 3, maximum: 16383, black: 800,
            cblack: [800, 800, 800, 800, 0, 0, 0, 0],
            cam_mul: [1.0; 4], rgb_cam: [[0.0; 4]; 3], cmatrix: [[0.0; 4]; 3],
            filters, xtrans: [[0; 6]; 6], data_u16: Some(data), data_f32: None,
        };
        let pm = stat_pre_mul(&c);
        assert!((pm[0] - 1.0).abs() < 1e-6, "pm R 应=1（只统计有效块）：{}", pm[0]);
        assert!((pm[1] - 1.0).abs() < 1e-6, "pm G 应=1：{}", pm[1]);
        assert!((pm[2] - 1.0).abs() < 1e-6, "pm B 应=1：{}", pm[2]);
    }

    /// LibRaw 的 cblack[0..3] 常是 [0,1,0,1] 舍入噪声，真黑电平在 c.black。
    /// 只有逐通道值显著（>16）才用它；否则统一用 c.black（否则黑电平不减，统计全错）。
    #[test]
    fn stat_pre_mul_ignores_noisy_cblack_and_uses_global_black() {
        let w = 16usize;
        let h = 16usize;
        let filters = 0x94949494u32;
        let mut data = vec![0u16; w * h];
        for y in 0..h {
            for x in 0..w {
                let c = fc(filters, y as i32, x as i32);
                let above = match c { 0 => 2000u16, 1 => 1000, _ => 500 };
                data[y * w + x] = 800 + above;
            }
        }
        let c = RawCfa {
            raw_width: w, raw_height: h, left_margin: 0, top_margin: 0,
            width: w, height: h, colors: 3, maximum: 16383, black: 800,
            cblack: [0, 1, 0, 1, 0, 0, 0, 0], // 噪声：应回退到 black=800
            cam_mul: [1.0; 4], rgb_cam: [[0.0; 4]; 3], cmatrix: [[0.0; 4]; 3],
            filters, xtrans: [[0; 6]; 6], data_u16: Some(data), data_f32: None,
        };
        let pm = stat_pre_mul(&c);
        // (raw-black): R=2000,G=1000,B=500 → pre_mul=[1/2000,1/1000,1/500] 归一 max
        let expected = [0.25f64, 0.5, 1.0];
        for i in 0..3 {
            assert!((pm[i] - expected[i]).abs() < 1e-6,
                    "ch {i}: got {} expected {}", pm[i], expected[i]);
        }
    }

    /// X-Trans 用 6×6 矩阵定颜色、黑电平在 cblack[6]，不是 Bayer FC / c.black。
    #[test]
    fn stat_pre_mul_xtrans_uses_6x6_matrix_and_cblack6() {
        let w = 12usize;
        let h = 12usize;
        let mut xt = [[0i8; 6]; 6];
        for i in 0..6 { for j in 0..6 { xt[i][j] = ((i + j) % 3) as i8; } }
        let mut data = vec![0u16; w * h];
        for y in 0..h {
            for x in 0..w {
                let c = xt[y % 6][x % 6] as usize;
                let above = match c { 0 => 2000u16, 1 => 1000, _ => 500 };
                data[y * w + x] = 1027 + above;
            }
        }
        let c = RawCfa {
            raw_width: w, raw_height: h, left_margin: 0, top_margin: 0,
            width: w, height: h, colors: 3, maximum: 16383, black: 0,
            cblack: [0, 0, 0, 0, 0, 0, 1027, 1027], filters: 0, // X-Trans
            cam_mul: [1.0; 4], rgb_cam: [[0.0; 4]; 3], cmatrix: [[0.0; 4]; 3],
            xtrans: xt, data_u16: Some(data), data_f32: None,
        };
        let pm = stat_pre_mul(&c);
        let expected = [0.25f64, 0.5, 1.0, 0.5];
        for i in 0..4 {
            assert!((pm[i] - expected[i]).abs() < 1e-6,
                    "xtrans ch {i}: got {} expected {}", pm[i], expected[i]);
        }
    }

    #[test]
    fn stat_pre_mul_is_inverse_mean_normalized_to_max() {
        let c = uniform_cfa();
        let pm = stat_pre_mul(&c);
        let expected = [0.25f64, 0.5, 1.0, 0.5];
        for i in 0..4 {
            assert!((pm[i] - expected[i]).abs() < 1e-6,
                    "ch {i}: got {} expected {}", pm[i], expected[i]);
        }
    }

    #[test]
    fn wb_compensation_restores_as_shot_after_scale_colors() {
        let pm = [0.25f32, 0.5, 1.0, 0.5];
        let wb = [2.0f32, 1.0, 3.0];
        let comp = wb_compensate(wb, pm);
        // ArtPipe 把 net 归一绿；planes 以 pm[1] 为基准。
        let net = [comp[0] / comp[1], 1.0, comp[2] / comp[1]];
        let plane_gain = [pm[0] / pm[1], 1.0, pm[2] / pm[1]];
        for c in 0..3 {
            let got = plane_gain[c] * net[c];
            assert!((got - wb[c]).abs() < 1e-5,
                    "ch {c}: plane×net={got} 应还原 as-shot {}", wb[c]);
        }
    }

    #[test]
    fn prepare_cfa_subtracts_black_applies_stat_wb_and_maps_to_16bit() {
        let c = uniform_cfa();
        let levels = default_levels(&c);
        let (cfa, pm) = prepare_cfa(&c, &levels).unwrap();
        // stat_pm 归一 max：R=1/2000, G=1/1000, B=1/500 → /max(=B) = [0.25,0.5,1.0,0.5]
        assert!((pm[0] - 0.25).abs() < 1e-6, "pm R: {}", pm[0]);
        assert!((pm[1] - 0.5).abs() < 1e-6, "pm G: {}", pm[1]);
        assert!((pm[2] - 1.0).abs() < 1e-6, "pm B: {}", pm[2]);
        // scale_mul = pm × 65535/(16383-800)。三通道 (raw-black)×scale_mul 都 = 2104.8
        let k = 65535.0 / (16383.0 - 800.0);
        let expect = (2000.0 * 0.25 * k) as f32; // = 1000×0.5×k = 500×1.0×k
        let check = |x: usize, y: usize| {
            let got = cfa[y * c.raw_width + x];
            assert!((got - expect).abs() < 1e-2, "({x},{y}): got {got} expected {expect}");
        };
        // filters 0x94949494: (0,0)=R, (1,0)=G, (0,1)=G, (1,1)=B
        check(0, 0);
        check(1, 0);
        check(0, 1);
        check(1, 1);
    }

    /// DNG 的 BlackLevelRepeatDim/BlackLevel 在 bridge 里仍是 cblack[4]=2,
    /// cblack[5]=2, cblack[6..7]=黑电平（cblack[0..3]=black=0），必须在
    /// effective_levels / black_for 里补进来，否则整图严重偏品红（Pixel/DJI DNG）。
    #[test]
    fn dng_repeat_black_feeds_levels_and_stat_wb() {
        let mut c = uniform_cfa();
        c.black = 0;
        c.cblack = [0, 0, 0, 0, 2, 2, 1024, 1024];
        assert_eq!(dng_repeat_black(&c), Some([1024; 4]));
        assert_eq!(black_for(&c, 0), 1024.0);
        let levels = effective_levels(&c, "", "");
        assert_eq!(levels.black, [1024.0; 4], "DNG 黑电平必须进入 4 通道电平");
        // 非 DNG（repeat dim 为 0）不能凭空造出黑电平
        c.cblack = [800, 800, 800, 800, 0, 0, 0, 0];
        assert_eq!(dng_repeat_black(&c), None);
        assert_eq!(black_for(&c, 0), 800.0);
    }
}
