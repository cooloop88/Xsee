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
    // ART X-Trans 去马赛克（artalgo_xtrans_demosaic in xtrans_demosaic.cc）
    fn artalgo_xtrans_demosaic(w: i32, h: i32, raw: *mut f32,
                               xtrans: *const i32, rgb_cam: *const f32,
                               out_r: *mut f32, out_g: *mut f32, out_b: *mut f32);
}

/// 对 X-Trans CFA 做 ART xtrans 去马赛克（4-pass, CIE Lab），返回 0..65535 三通道。
pub fn xtrans_demosaic(c: &RawCfa) -> Result<(Vec<f32>, Vec<f32>, Vec<f32>), String> {
    let (w, h) = (c.raw_width, c.raw_height);
    let n = w * h;
    // X-Trans 黑电平：LibRaw cblack 对 Fuji 报逐位置值（含 1027），取显著最大值；
    // 微小值（<16，如 Canon 的 [0,1,0,1]）是噪声，回退到 black。
    // rawler/ART 的 X-Trans rawData 是减黑后的，喂给 xtrans 前必须先减。
    let cb = c.cblack.iter().copied().max().unwrap_or(0) as f32;
    let xblack = if cb > 16.0 { cb } else { c.black as f32 };
    let mut raw: Vec<f32> = match &c.data_u16 {
        Some(d) => d.iter().map(|&v| (v as f32 - xblack).max(0.0)).collect(),
        None => return Err("float CFA 暂不支持 xtrans".into()),
    };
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
    Ok((r, g, b))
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

/// 对 LibRaw 解出的 CFA 做 ART rcd 去马赛克，返回三通道（0..65535 域）。
/// 只支持三色 Bayer（filters 有值）；X-Trans / 四色返回 Err。
pub fn rcd_demosaic(c: &RawCfa) -> Result<(Vec<f32>, Vec<f32>, Vec<f32>), String> {
    if c.filters == 0 {
        return Err("无 CFA filters（非 Bayer）".into());
    }
    let (w, h) = (c.raw_width, c.raw_height);
    let n = w * h;
    // 把 u16 CFA 转成 0..65535 域的 float（ART rawData 就是这个域）。
    let mut raw: Vec<f32> = match &c.data_u16 {
        Some(d) => d.iter().map(|&v| v as f32).collect(),
        None => return Err("float CFA 暂不支持 rcd".into()),
    };
    let mut r = vec![0f32; n];
    let mut g = vec![0f32; n];
    let mut b = vec![0f32; n];
    unsafe {
        artalgo_rcd_demosaic(w as i32, h as i32, raw.as_mut_ptr(), c.filters,
                             r.as_mut_ptr(), g.as_mut_ptr(), b.as_mut_ptr());
    }
    Ok((r, g, b))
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

pub fn decode_buffer(buf: &[u8]) -> Result<RawCfa, String> {
    let mut img = LRImage::default();
    let r = unsafe { lr_decode_buffer(buf.as_ptr() as *const c_void, buf.len(), &mut img) };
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
pub fn develop_planes(
    path: &str,
) -> Result<
    (
        Vec<[f32; 3]>,
        usize,
        usize,
        [f32; 3],
        [[f32; 4]; 3],
        [[f32; 4]; 3],
    ),
    String,
> {
    let c = decode_file(path)?;
    // X-Trans（Fuji）filters < 1000：走 ART xtrans 去马赛克；Bayer 走 rcd。
    let is_xtrans = c.filters < 1000;
    let xblack = c.cblack.iter().copied().max().unwrap_or(0) as f32;
    let (r, g, b) = if is_xtrans {
        xtrans_demosaic(&c)? // 输出已减黑
    } else {
        rcd_demosaic(&c)?
    };
    let rw = c.raw_width;
    // 黑电平来源：LibRaw 某些格式（尤其 DNG）把黑电平存在 cblack[] 而 black=0，
    // 例如 Canon 5D3 lossless DNG 的 cblack=[0,0,0,0,2,2,2047,2047]。取非零最大值。
    // X-Trans 的 xtrans 输出已减黑，这里只除 span；Bayer 的 rcd 输出含黑电平，先减。
    // cblack 里的微小值（如 Canon CR2 的 [0,1,0,1]）是舍入噪声，要用 black；
    // 只有显著大的 cblack（DNG 的 2047 / OM-5 的 1027）才是真黑电平。
    let black_final = if xblack > 16.0 {
        xblack
    } else {
        c.black as f32
    };
    let black = if is_xtrans { 0.0 } else { black_final };
    let span = (c.maximum as f32 - black_final).max(1.0);
    let x0 = c.left_margin;
    let y0 = c.top_margin;
    let w = c.width.min(rw.saturating_sub(x0));
    let h = c.height.min(c.raw_height.saturating_sub(y0));
    let mut planes = vec![[0f32; 3]; w * h];
    for y in 0..h {
        for x in 0..w {
            let i = (y + y0) * rw + (x + x0);
            planes[y * w + x] = [
                ((r[i] - black) / span).max(0.0),
                ((g[i] - black) / span).max(0.0),
                ((b[i] - black) / span).max(0.0),
            ];
        }
    }
    // as-shot WB：cam_mul 归一绿（LibRaw cam_mul 通常已是 green≈1，这里强制归一）
    let gm = c.cam_mul[1].max(1e-6);
    let wb = [c.cam_mul[0] / gm, 1.0, c.cam_mul[2] / gm];
    Ok((planes, w, h, wb, c.rgb_cam, c.cmatrix))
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
