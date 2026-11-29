//! GoPro GPR（Compression = 9，VC-5 小波）的**全屏真解码**。
//!
//! rawler / WIC 都不认 VC-5（WIC 报 0x88982F50），而 GPR 档里没有可退的 JPEG
//! 预览，所以普通查看/缩略图按既定规矩摆占位灰块；只在中键全屏走这里。
//!
//! 解码器来自 GoPro 官方 GPR-SDK 的 `vc5_decoder` / `vc5_common`（Apache-2.0 / MIT
//! 双许可，源码 vendored 在 `third_party/gpr_vc5`）。这里只做三件事：
//! 1. 从 TIFF/EP 头里取出压缩块（TileOffsets / TileByteCounts）；
//! 2. 调 C 入口拿半分辨率 8 位 RGB（官方 API 的 RGB 输出只到 HALF）；
//! 3. 转成 BGRA 交回 `rawdev::develop_bgra_core`。
//!
//! 不做机内标定：GPR 没有机内预览可对齐，`calibrate_to_preview` 会自然跳过。

use rayon::prelude::*;
use std::ffi::{c_int, c_uint, c_void};
use std::fs;
use std::path::Path;

/// 官方 `gpr_buffer`。
#[repr(C)]
struct GprBuffer {
    buffer: *mut c_void,
    size: usize,
}

/// 官方 `gpr_rgb_buffer`：8 位输出是连续的 RGB24。
#[repr(C)]
struct GprRgbBuffer {
    buffer: *mut c_void,
    size: usize,
    width: usize,
    height: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct GprRgbGain {
    r_num: c_int,
    r_pow2_den: c_int,
    g_num: c_int,
    g_pow2_den: c_int,
    b_num: c_int,
    b_pow2_den: c_int,
}

/// 官方 `vc5_decoder_parameters`（字段顺序必须与 vc5_decoder.h 一致）。
#[repr(C)]
struct Vc5Params {
    enabled_parts: c_uint,
    pixel_format: c_int,
    rgb_resolution: c_int,
    rgb_bits: c_int,
    rgb_gain: GprRgbGain,
    mem_alloc: unsafe extern "C" fn(usize) -> *mut c_void,
    mem_free: unsafe extern "C" fn(*mut c_void),
}

// malloc/free 与 C 静态库分两个 extern 块：给整块加 #[link(name="msvcrt")]
// 会把 vc5_* 也标成 dllimport，链接时报 __imp_vc5_decoder_process 未解析。
#[link(name = "msvcrt")]
unsafe extern "C" {
    fn malloc(size: usize) -> *mut c_void;
    fn free(p: *mut c_void);
}

unsafe extern "C" {
    fn vc5_decoder_parameters_set_default(p: *mut Vc5Params);
    fn vc5_decoder_process(
        params: *const Vc5Params,
        input: *const GprBuffer,
        raw: *mut GprBuffer,
        rgb: *mut GprRgbBuffer,
    ) -> c_int;
}

/// 官方 API 的 RGB 输出最大档（FULL 在 DecodeImage 里没有分支，直接报不支持）。
/// 枚举值：SIXTEENTH=1 / EIGHTH=2 / QUARTER=3 / HALF=4 / FULL=5。
const RGB_RESOLUTION_HALF: c_int = 4;

/// 官方 `VC5_DECODER_PIXEL_FORMAT`：RGGB_12=0 / RGGB_14=1 / GBRG_12=2 / GBRG_14=3。
fn pixel_format(bits12: bool, gbrg: bool) -> c_int {
    match (gbrg, bits12) {
        (false, false) => 1,
        (false, true) => 0,
        (true, false) => 3,
        (true, true) => 2,
    }
}

pub fn is_gpr(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("gpr"))
}

/// TIFF/EP 头里我们要的几样东西。
struct Head {
    w: u32,
    h: u32,
    /// TileOffsets / StripOffsets 与对应字节数，按文件偏移排序。
    tiles: Vec<(u32, u32)>,
    /// `AsShotNeutral`（DNG 50728）的倒数，即白平衡增益；缺项给 1。
    gains: [f32; 3],
    /// `CFAPattern`（TIFF 33422）的 2×2 排列，缺项按 RGGB。
    cfa: [u8; 4],
    /// 白电平（DNG 50717），用来判 12 / 14 位。
    white: u32,
}

/// 只解析头，不校验压缩块是否落在 `d` 里（尺寸那一路只读前 64KB）。
fn head(d: &[u8]) -> Option<Head> {
    if d.len() < 8 {
        return None;
    }
    let le = match &d[..4] {
        b"II*\x00" => true,
        b"MM\x00*" => false,
        _ => return None,
    };
    let u16at = |o: usize| -> Option<u16> {
        let b = d.get(o..o + 2)?;
        Some(if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) })
    };
    let u32at = |o: usize| -> Option<u32> {
        let b = d.get(o..o + 4)?;
        Some(if le {
            u32::from_le_bytes([b[0], b[1], b[2], b[3]])
        } else {
            u32::from_be_bytes([b[0], b[1], b[2], b[3]])
        })
    };
    let ifd = u32at(4)? as usize;
    let n = u16at(ifd)? as usize;
    let (mut w, mut h) = (0u32, 0u32);
    let (mut offs, mut counts) = (Vec::new(), Vec::new());
    let mut gains = [1f32; 3];
    let mut cfa = [0u8, 1, 1, 2];
    let mut white = 0u32;
    for i in 0..n {
        let e = ifd + 2 + i * 12;
        if e + 12 > d.len() {
            break;
        }
        let (tag, ty, cnt) = (u16at(e)?, u16at(e + 2)?, u32at(e + 4)? as usize);
        let unit = match ty {
            1 | 2 | 6 | 7 => 1,
            3 | 8 => 2,
            4 | 9 | 11 => 4,
            5 | 10 | 12 => 8,
            _ => 1,
        };
        let bytes = cnt.checked_mul(unit)?;
        // 值区 >4 字节时字段里放的是偏移，否则内联在字段里。
        let p = if bytes > 4 { u32at(e + 8)? as usize } else { e + 8 };
        if p + bytes > d.len() || bytes == 0 {
            continue;
        }
        match tag {
            256 => w = u32at(p)?,
            257 => h = u32at(p)?,
            324 | 273 => {
                for k in 0..cnt {
                    if let Some(v) = if ty == 3 { u16at(p + k * unit).map(|v| v as u32) } else { u32at(p + k * unit) } {
                        offs.push(v);
                    }
                }
            }
            325 | 279 => {
                for k in 0..cnt {
                    if let Some(v) = if ty == 3 { u16at(p + k * unit).map(|v| v as u32) } else { u32at(p + k * unit) } {
                        counts.push(v);
                    }
                }
            }
            // AsShotNeutral：3 个有理数，倒数就是增益（DNG 的标准口径）。
            50728 if cnt >= 3 && (ty == 5 || ty == 10) => {
                for (k, g) in gains.iter_mut().enumerate() {
                    let (num, den) = (u32at(p + 8 * k)?, u32at(p + 8 * k + 4)?);
                    if num > 0 && den > 0 {
                        *g = den as f32 / num as f32;
                    }
                }
            }
            50717 => white = if ty == 3 { u16at(p)? as u32 } else { u32at(p)? },
            33422 if cnt >= 4 && ty == 1 => {
                for (k, c) in cfa.iter_mut().enumerate() {
                    *c = *d.get(p + k)?;
                }
            }
            _ => {}
        }
    }
    if w < 16 || h < 16 {
        return None;
    }
    let mut tiles: Vec<(u32, u32)> = offs.into_iter().zip(counts).collect();
    tiles.sort_unstable();
    Some(Head { w, h, tiles, gains, cfa, white })
}

/// 档里记的传感器尺寸（给 `rawdev::measure` 用）。IFD 在文件最前面，
/// 只读 64KB 就够，不把 3.6MB 的压缩块也拖进内存。
pub fn size(path: &str) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut f = crate::fsx::open_read(path).ok()?;
    let mut buf = vec![0u8; 64 * 1024];
    let n = f.read(&mut buf).ok()?;
    buf.truncate(n);
    let h = head(&buf)?;
    Some((h.w, h.h))
}

/// 压缩块拷成独立副本（C 解码器只借用，不接管）。
fn payload_owned(d: &[u8]) -> Option<(Head, Vec<u8>)> {
    let hd = head(d)?;
    if hd.tiles.is_empty() {
        return None;
    }
    let mut joined = Vec::new();
    for &(o, c) in &hd.tiles {
        let (o, c) = (o as usize, c as usize);
        joined.extend_from_slice(d.get(o..o.checked_add(c)?)?);
    }
    if joined.first_chunk::<4>()? != b"VC-5" {
        return None;
    }
    Some((hd, joined))
}

/// 白平衡增益量化成分母固定的有理数。`WaveletToRGB` 里是
/// `int32 * num >> pow2_den`，14 位像素 × 7455 仍在 int32 范围内，
/// 所以 2^12 这个分母既够精度（0.02%）又不会溢出。
const GAIN_DEN: c_int = 12;

fn quant(g: f32) -> c_int {
    let g = if g.is_finite() { g.clamp(0.125, 8.0) } else { 1.0 };
    (g * (1 << GAIN_DEN) as f32) as c_int
}

/// 中键全屏的 BGRA。失败返回 None，交回上层走占位/兜底。
pub fn decode_bgra(path: &str) -> Option<(u32, u32, Vec<u8>)> {
    let d = fs::read(path).ok()?;
    let (hd, vc5) = payload_owned(&d)?;
    // 12 / 14 位 + RGGB / GBRG（官方枚举只有这四种组合）。
    let bits12 = hd.white > 0 && hd.white <= 4095;
    let gbrg = hd.cfa[0] == 1 && hd.cfa[1] == 2;
    let pixfmt = pixel_format(bits12, gbrg);
    let gains = hd.gains;
    let mut params = Vc5Params {
        enabled_parts: 0,
        pixel_format: pixfmt,
        rgb_resolution: RGB_RESOLUTION_HALF,
        rgb_bits: 8,
        rgb_gain: GprRgbGain {
            r_num: 0,
            r_pow2_den: 0,
            g_num: 0,
            g_pow2_den: 0,
            b_num: 0,
            b_pow2_den: 0,
        },
        mem_alloc: malloc,
        mem_free: free,
    };
    let input = GprBuffer {
        buffer: vc5.as_ptr() as *mut c_void,
        size: vc5.len(),
    };
    let mut rgb = GprRgbBuffer {
        buffer: std::ptr::null_mut(),
        size: 0,
        width: 0,
        height: 0,
    };
    let ok = unsafe {
        // 先取官方默认值（RGB 输出的基线，包括固定的 GoPro 增益），再按档里的
        // `AsShotNeutral` 覆盖白平衡——和 SDK 的 `gpr_convert_gpr_to_rgb` 同口径。
        vc5_decoder_parameters_set_default(&mut params);
        params.pixel_format = pixfmt;
        params.rgb_resolution = RGB_RESOLUTION_HALF;
        params.rgb_bits = 8;
        params.rgb_gain = GprRgbGain {
            r_num: quant(gains[0]),
            r_pow2_den: GAIN_DEN,
            g_num: quant(gains[1]),
            g_pow2_den: GAIN_DEN,
            b_num: quant(gains[2]),
            b_pow2_den: GAIN_DEN,
        };
        params.mem_alloc = malloc;
        params.mem_free = free;
        vc5_decoder_process(&params, &input, std::ptr::null_mut(), &mut rgb) == 0
    };
    if !ok || rgb.buffer.is_null() || rgb.width == 0 || rgb.height == 0 {
        if !rgb.buffer.is_null() {
            unsafe { free(rgb.buffer) };
        }
        return None;
    }
    let (w, h) = (rgb.width, rgb.height);
    let need = w.checked_mul(h)?.checked_mul(3)?;
    if rgb.size < need || need > 400_000_000 {
        unsafe { free(rgb.buffer) };
        return None;
    }
    let src = unsafe { std::slice::from_raw_parts(rgb.buffer as *const u8, need) };
    // RGB24 → BGRA：按行并行，每行只读自己那 3w 字节（不跨行取模）。
    let mut out = vec![0u8; w * h * 4];
    out.par_chunks_mut(w * 4)
        .enumerate()
        .for_each(|(y, row)| {
            let base = y * w * 3;
            for x in 0..w {
                let s = base + x * 3;
                let d = &mut row[x * 4..x * 4 + 4];
                d[0] = src[s + 2];
                d[1] = src[s + 1];
                d[2] = src[s];
                d[3] = 0xFF;
            }
        });
    unsafe { free(rgb.buffer) };
    if std::env::var_os("XSEE_GPR_STAT").is_some() {
        stat(&out, w, h);
    }
    Some((w as u32, h as u32, out))
}

/// 自检（`XSEE_GPR_STAT` 置上才跑）：三通道均值与 1/50/99 分位。
/// VC-5 输出的是「已摆正 + 已套 GoPro 固定增益」的 8 位 RGB，
/// 均值比例错乱就说明 Bayer 排列或增益位置不对。
fn stat(bgra: &[u8], w: usize, h: usize) {
    let mut sum = [0u64; 3];
    let mut hist = [[0u32; 256]; 3];
    for p in bgra.chunks_exact(4) {
        for (k, &v) in [p[2], p[1], p[0]].iter().enumerate() {
            sum[k] += v as u64;
            hist[k][v as usize] += 1;
        }
    }
    let n = (w * h) as u64;
    let mut line = format!("[gpr] {w}x{h} 均值");
    for k in 0..3 {
        line.push_str(&format!(" {:.1}", sum[k] as f64 / n as f64));
    }
    line.push_str("  分位");
    for k in 0..3 {
        let mut acc = 0u32;
        let mut q = [0usize; 3];
        let targets = [n as u32 / 100, n as u32 / 2, n as u32 * 99 / 100];
        let mut t = 0;
        for v in 0..256 {
            acc += hist[k][v];
            while t < 3 && acc >= targets[t] {
                q[t] = v;
                t += 1;
            }
        }
        line.push_str(&format!(" {}/{}/{}", q[0], q[1], q[2]));
    }
    eprintln!("{line}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_probe() {
        assert!(is_gpr("A.GPR"));
        assert!(!is_gpr("a.dng"));
    }
}