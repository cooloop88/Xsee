//! 只比"图片"那一枚：47 套各画一行，48/32/16 三个实尺寸，深底浅底各一组。
//!   cargo run --release --bin piccmp -- work/qc/pic
//! 分片存盘（每片 12 套），太高会被压缩看不出笔画。

use image::RgbaImage;
use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::core::PCWSTR;

use xsee_host::glyphs;
use xsee_host::menuicons;

const GUT: i32 = 176;
const CELL: i32 = 56;
const ROW: i32 = 64;
const PAD: i32 = 10;
const DARK: u32 = 0x001e_1814;
const LIGHT: u32 = 0x00f9_f7f4;
const INK_D: u32 = 0x00f2_f5f8;
const INK_L: u32 = 0x002a_2622;
const DIM: u32 = 0x00a8_b4c0;

struct Surf {
    hdc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    w: i32,
    h: i32,
}

unsafe fn surf(w: i32, h: i32) -> Surf {
    let screen = GetDC(None);
    let hdc = CreateCompatibleDC(Some(screen));
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let bmp = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
    let old = SelectObject(hdc, HGDIOBJ(bmp.0));
    let name: Vec<u16> = "Consolas".encode_utf16().chain([0]).collect();
    let f = CreateFontW(
        14,
        0,
        0,
        0,
        FW_NORMAL.0 as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS,
        CLEARTYPE_QUALITY,
        0,
        PCWSTR(name.as_ptr()),
    );
    let br = CreateSolidBrush(COLORREF(0x0010_0c0a));
    let _ = FillRect(
        hdc,
        &RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        },
        br,
    );
    let _ = DeleteObject(HGDIOBJ(br.0));
    let _ = SelectObject(hdc, HGDIOBJ(f.0));
    let _ = SetBkMode(hdc, TRANSPARENT);
    let _ = ReleaseDC(None, screen);
    Surf {
        hdc,
        bmp,
        old,
        bits: bits as *mut u8,
        w,
        h,
    }
}

unsafe fn box_bg(s: &Surf, x: i32, y: i32, w: i32, h: i32, c: u32) {
    let br = CreateSolidBrush(COLORREF(c));
    let _ = FillRect(
        s.hdc,
        &RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        },
        br,
    );
    let _ = DeleteObject(HGDIOBJ(br.0));
}

unsafe fn say(s: &Surf, x: i32, y: i32, w: i32, text: &str, col: u32) {
    SetTextColor(s.hdc, COLORREF(col));
    let mut u: Vec<u16> = text.encode_utf16().collect();
    let mut r = RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + 20,
    };
    let _ = DrawTextW(
        s.hdc,
        &mut u,
        &mut r,
        DT_LEFT | DT_SINGLELINE | DT_NOPREFIX | DT_VCENTER,
    );
}

unsafe fn kill(s: &Surf) {
    SelectObject(s.hdc, s.old);
    let _ = DeleteObject(HGDIOBJ(s.bmp.0));
    let _ = DeleteDC(s.hdc);
}

fn save(s: &Surf, path: &str) {
    let n = (s.w * s.h) as usize;
    let src = unsafe { std::slice::from_raw_parts(s.bits, n * 4) };
    let mut px = vec![0u8; n * 4];
    for i in 0..n {
        px[i * 4] = src[i * 4 + 2];
        px[i * 4 + 1] = src[i * 4 + 1];
        px[i * 4 + 2] = src[i * 4];
        px[i * 4 + 3] = 255;
    }
    if let Some(img) = RgbaImage::from_raw(s.w as u32, s.h as u32, px) {
        let p = std::path::Path::new(path);
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        match img.save_with_format(p, image::ImageFormat::Png) {
            Ok(_) => println!("写了 {path}  {}×{}", s.w, s.h),
            Err(e) => eprintln!("存盘失败 {path}: {e}"),
        }
    }
}

fn main() {
    let out = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "work/qc/pic".to_string());
    let all = glyphs::all();
    let chunk = 12usize;
    let w = GUT + 6 * CELL + 3 * PAD;
    unsafe {
        for (n, part) in all.chunks(chunk).enumerate() {
            let h = part.len() as i32 * ROW + 2 * PAD + 24;
            let s = surf(w, h);
            say(
                &s,
                PAD,
                PAD / 2,
                w - 2 * PAD,
                "图片那一枚 · 左深底 右浅底 · 每底 48 / 32 / 16 实像素",
                DIM,
            );
            for (r, set) in part.iter().enumerate() {
                let cy = PAD + 24 + r as i32 * ROW;
                let (g, fb) = match set.glyph_named("pic") {
                    Some(g) => (Some(g), false),
                    None => (menuicons::named("pic"), true),
                };
                say(
                    &s,
                    PAD,
                    cy,
                    GUT - 12,
                    &format!("{}{}", set.key, if fb { " !" } else { "" }),
                    if fb { 0x0060_7080 } else { DIM },
                );
                for (gi, (bg, ink)) in [(DARK, INK_D), (LIGHT, INK_L)].iter().enumerate() {
                    let gx = GUT + PAD + gi as i32 * (3 * CELL + PAD);
                    box_bg(&s, gx, cy, 3 * CELL, ROW - 6, *bg);
                    for (i, sz) in [48i32, 32, 16].iter().enumerate() {
                        let cx = gx + i as i32 * CELL + (CELL - sz) / 2;
                        let cyy = cy + (ROW - 6 - sz) / 2;
                        if let Some(g) = g {
                            glyphs::paint(s.hdc, g, cx, cyy, *sz, *ink, *bg);
                        }
                    }
                }
            }
            let p = if n == 0 {
                format!("{out}.png")
            } else {
                format!("{out}-{n}.png")
            };
            save(&s, &p);
            kill(&s);
        }
    }
    println!("{} 套", all.len());
}