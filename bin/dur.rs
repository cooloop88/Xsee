//! 打开大图这一趟到底花在哪儿：同一张图按几个目标盒子各解一遍，再量存档那步。
//! 用法: dur <图片> [画布宽 画布高]
//! 存档那步会写缩略图库，跑之前把 XSEE_CACHE_DIR 指到临时目录。
use std::time::Instant;

use windows::Win32::Graphics::Imaging::*;
use xsee_host::job;

fn mode_name(m: WICBitmapInterpolationMode) -> &'static str {
    if m == WICBitmapInterpolationModeNearestNeighbor {
        "Nearest"
    } else if m == WICBitmapInterpolationModeLinear {
        "Linear"
    } else if m == WICBitmapInterpolationModeCubic {
        "Cubic"
    } else if m == WICBitmapInterpolationModeFant {
        "Fant"
    } else if m == WICBitmapInterpolationModeHighQualityCubic {
        "HighQualityCubic"
    } else {
        "其他"
    }
}

fn once(label: &str, mut f: impl FnMut() -> bool) -> f64 {
    let t = Instant::now();
    let ok = f();
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    println!(
        "{:<30} {:>8.1} ms  {}",
        label,
        ms,
        if ok { "ok" } else { "fail" }
    );
    ms
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let Some(path) = a.first().cloned() else {
        eprintln!("用法: dur <图片> [画布宽 画布高]");
        return;
    };
    let bw: u32 = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(2048);
    let bh: u32 = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(1108);
    job::init_com();
    let (nw, nh) = job::open_size(&path).unwrap_or((0, 0));
    let (tw, th) = xsee_host::screen::box_of(nw, nh);
    println!("{}  {}x{}  屏幕档盒子 {}x{}", path, nw, nh, tw, th);
    once("open_size(只读头)", || job::open_size(&path).is_ok());
    once("解到画布盒子", || {
        job::decode_view(&path, bw, bh).is_ok()
    });
    once("解到屏幕档盒子（程序实际用）", || {
        job::decode_view(&path, tw, th).is_ok()
    });
    // 首帧如果只解到更小的盒子能省多少：位流解压那一段是固定的
    for side in [512u32, 800, 1024, 1600] {
        let l = format!("解到 {}x{}", side, side);
        once(&l, || job::decode_view(&path, side, side).is_ok());
    }
    for m in [
        WICBitmapInterpolationModeNearestNeighbor,
        WICBitmapInterpolationModeLinear,
        WICBitmapInterpolationModeCubic,
        WICBitmapInterpolationModeFant,
        WICBitmapInterpolationModeHighQualityCubic,
    ] {
        let l = format!("档盒子·插值 {}", mode_name(m));
        once(&l, || job::decode_view_mode(&path, tw, th, Some(m)).is_ok());
    }
    once("解到 64x64", || job::decode_view(&path, 64, 64).is_ok());
    once("全尺寸", || job::decode_view(&path, 0, 0).is_ok());
    once("只解一块 1024x1024", || {
        job::decode_region(&path, 0, 0, 1024, 1024).is_some()
    });
    once("image 库全解", || image::open(&path).is_ok());
    if let Ok(v) = job::decode_view(&path, tw, th) {
        println!("出图 {}x{}，原图 {}x{}", v.w, v.h, v.nw, v.nh);
        once("屏幕档落盘(JPEG 编码+写)", || {
            xsee_host::screen::save(&path, &v);
            xsee_host::cache::batch_shutdown();
            true
        });
    }
}
