#![windows_subsystem = "console"]

//! pathcmp <raw> [w h] —— 三条显影路径的通道均值对比：
//!   full = 全幅 develop_bgra（对拍工具链）
//!   box  = develop_bgra_core(w,h)（查看器大图链，可能触发 half demosaic）
//!   box+finish = 再加 display_finish（含降噪）；输出 PNG 到 work/oss_raw/probe/

use image::RgbaImage;
use std::process::exit;

fn mean(px: &[u8], w: u32, h: u32) -> (f64, f64, f64) {
    let x0 = w / 4;
    let x1 = w - x0;
    let y0 = h / 4;
    let y1 = h - y0;
    let (mut r, mut g, mut b) = (0f64, 0f64, 0f64);
    let mut n = 0f64;
    for y in y0..y1 {
        for x in x0..x1 {
            let i = ((y * w + x) * 4) as usize;
            b += px[i] as f64;
            g += px[i + 1] as f64;
            r += px[i + 2] as f64;
            n += 1.0;
        }
    }
    (r / n, g / n, b / n)
}

fn show(name: &str, t: Option<(u32, u32, Vec<u8>)>) {
    match t {
        Some((w, h, px)) => {
            let (r, g, b) = mean(&px, w, h);
            println!(
                "{name}: {w}x{h} R={r:.1} G={g:.1} B={b:.1} G/((R+B)/2)={:.3}",
                g / ((r + b) / 2.0)
            );
        }
        None => println!("{name}: FAIL"),
    }
}

fn save_png(tag: &str, w: u32, h: u32, px: &[u8]) {
    let mut v = Vec::with_capacity((w * h * 4) as usize);
    for p in px.chunks_exact(4) {
        v.extend_from_slice(&[p[2], p[1], p[0], 255]);
    }
    let img = RgbaImage::from_raw(w, h, v).unwrap();
    let out = format!("work/oss_raw/probe/path_{tag}.png");
    img.save(&out).unwrap();
    println!("  saved {out}");
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let p = a.get(1).cloned().unwrap_or_else(|| exit(2));
    let w: u32 = a.get(2).map(|s| s.parse().unwrap()).unwrap_or(1600);
    let h: u32 = a.get(3).map(|s| s.parse().unwrap()).unwrap_or(1067);

    show("full", xsee_host::rawdev::develop_bgra(&p));

    if let Some((ww, hh, px)) = xsee_host::rawdev::develop_bgra_core(&p, (w, h)) {
        show("box", Some((ww, hh, px.clone())));
        save_png("box_plain", ww, hh, &px);
    } else {
        println!("box: FAIL");
    }

    if let Some((ww, hh, mut px)) = xsee_host::rawdev::develop_bgra_core(&p, (w, h)) {
        xsee_host::rawdev::chroma_denoise_bgra(&mut px, ww as usize, hh as usize);
        show("box+chroma", Some((ww, hh, px.clone())));
        xsee_host::rawdev::luma_denoise(&mut px, ww as usize, hh as usize, 3.0);
        show("box+chroma+luma", Some((ww, hh, px.clone())));
        save_png("box_chroma_luma", ww, hh, &px);
    } else {
        println!("box+chroma: FAIL");
    }

    if let Some((ww, hh, mut px)) = xsee_host::rawdev::develop_bgra_core(&p, (w, h)) {
        xsee_host::rawdev::display_finish(&mut px, ww, hh, &p);
        show("box+finish", Some((ww, hh, px.clone())));
        save_png("box_finish", ww, hh, &px);
    } else {
        println!("box+finish: FAIL");
    }
}
