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
        lr_image_free(&mut img);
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
        filters: img.filters,
        xtrans: img.xtrans,
        data_u16,
        data_f32,
    };
    lr_image_free(&mut img);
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
    ((filters >> ((((row << 1) & 14) + (col & 3)) << 1)) & 3) as usize
}
