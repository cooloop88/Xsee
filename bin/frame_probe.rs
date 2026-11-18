//! 把 C / D 两套边框单独烘成一张透明底的 PNG，用来和浏览器真值逐像素对拍。
//!
//!   cargo run --release --bin frame_probe -- out.png [scale]
//!
//! 版式和 `.workbuddy/probe/frame_probe.html` 完全一致：两块 210×56（CSS px）、
//! 圆角 20 的面板，上下排开（C 在 y=24，D 在 y=104），页面 300×200，背景透明。
//! 第三个参数是 DPI 缩放：给 2 就出一张 600×400 的物理像素图，对应浏览器
//! `--force-device-scale-factor=2` 那一张，两张可以直接 diff。

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, HGDIOBJ, SelectObject,
};
use xsee_host::frame::{self, Style};

/// 页面和面板的尺寸全是 CSS px，乘完 scale 才是物理像素。
const W: f64 = 300.0;
const PW: f64 = 210.0;
const PH: f64 = 56.0;
const RAD: f64 = 20.0;
const LEFT: f64 = 24.0;

fn main() {
    let mut args = std::env::args().skip(1);
    let out = args.next().unwrap_or_else(|| "frame_probe.png".into());
    let k: f64 = args
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1.0f64)
        .max(0.25);
    // 布局尺寸乘完要取整：210×2=420 是整数，非整数缩放（1.25/1.5）走 round，
    // 和 `ui::tokens` 那套"逻辑尺寸 × k 再取整"的口径一致。
    // 第四个参数可以改面板高度（CSS px），用来验高面板上 D 的渐变铺多深。
    let ph_css = args
        .next()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| *v >= 8.0)
        .unwrap_or(PH);
    let px = |v: f64| (v * k).round() as i32;
    let (w, h) = (px(W), px(88.0 + 2.0 * ph_css));
    let (pw, ph) = (px(PW), px(ph_css));
    let (left, rad) = (px(LEFT), px(RAD));

    frame::set_scale(k);
    unsafe {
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
        let mem = CreateCompatibleDC(None);
        let dib = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            .expect("CreateDIBSection");
        let old = SelectObject(mem, HGDIOBJ(dib.0));
        std::ptr::write_bytes(bits as *mut u8, 0, (w * h * 4) as usize);

        for (st, y) in [(Style::C, 24.0), (Style::D, 24.0 + ph_css + 24.0)] {
            let top = px(y);
            let r = RECT {
                left,
                top,
                right: left + pw,
                bottom: top + ph,
            };
            frame::paint(mem, &r, rad, st);
        }

        // 预乘 → 直通 alpha，和浏览器截出来的 PNG 口径一致
        let src = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for i in 0..(w * h) as usize {
            let (b, g, r, a) = (src[i * 4], src[i * 4 + 1], src[i * 4 + 2], src[i * 4 + 3]);
            if a == 0 {
                continue;
            }
            let un = |c: u8| ((c as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8;
            rgba[i * 4] = un(r);
            rgba[i * 4 + 1] = un(g);
            rgba[i * 4 + 2] = un(b);
            rgba[i * 4 + 3] = a;
        }

        SelectObject(mem, old);
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteDC(mem);

        let img =
            image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_raw(w as u32, h as u32, rgba)
                .expect("buffer");
        img.save(&out).expect("save png");
        println!("wrote {out}  {w}x{h}  scale={k}");
    }
}
