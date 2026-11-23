#![windows_subsystem = "console"]

//! 全量 RAW 冒烟测试：遍历 raw 目录所有 RAW，走完整显影管线（与查看器 1:1），
//! 报告每个文件解码成功/失败、尺寸、耗时。用于验证"所有机型所有图都能解"。

use std::time::Instant;

const ROOT: &str = r"C:\Users\lz\Desktop\raw";
const EXT: &[&str] = &[
    "arw", "cr2", "cr3", "crw", "nef", "nrw", "raf", "orf", "rw2", "pef", "dng",
    "3fr", "iiq", "erf", "mef", "mos", "mrw", "dcr", "dcs", "kdc", "sr2", "srf",
    "srw", "x3f", "rwl", "gpr",
];

fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                if EXT.iter().any(|x| x.eq_ignore_ascii_case(ext)) {
                    out.push(p);
                }
            }
        }
    }
}

fn main() {
    let mut files = Vec::new();
    // 单文件模式：rawsmoke <path> —— 用于定位崩溃文件
    if let Some(arg) = std::env::args().nth(1) {
        files.push(std::path::PathBuf::from(arg));
    } else {
        walk(std::path::Path::new(ROOT), &mut files);
    }
    files.sort();
    println!("共发现 {} 个 RAW 文件", files.len());

    let mut ok = 0usize;
    let mut fail = 0usize;
    for p in &files {
        let s = p.to_string_lossy();
        let t = Instant::now();
        // 设 XSEE_PREVIEW_ONLY=1：只测机内预览能否拿到（坏图回退验证）。
        if std::env::var_os("XSEE_PREVIEW_ONLY").is_some() {
            match xsee_host::rawdev::preview(&s) {
                Some((w, h, px)) => {
                    let mean = px.iter().take(px.len().min(w as usize * h as usize * 4))
                        .filter(|i| *i % 4 != 3).map(|&v| v as u64).sum::<u64>()
                        / (px.len().min(w as usize * h as usize * 4) / 4).max(1) as u64;
                    println!("PREVIEW OK {}x{} mean={}  {}", w, h, mean, s);
                }
                None => println!("PREVIEW NONE  {}", s),
            }
            continue;
        }
        // 默认走 develop_bgra（全幅显影）；设 XSEE_VIEW_PATH=1 复现查看器路径：
        // develop_bgra_core 带目标尺寸 + display_finish（显示收尾）。
        let r = if std::env::var_os("XSEE_VIEW_PATH").is_some() {
            xsee_host::rawdev::develop_bgra_core(&s, (1200, 800)).map(|(w, h, mut px)| {
                xsee_host::rawdev::display_finish(&mut px, w, h, &s);
                (w, h, px)
            })
        } else {
            xsee_host::rawdev::develop_bgra(&s)
        };
        let ms = t.elapsed().as_millis();
        match r {
            Some((w, h, px)) => {
                // 真实亮度检查：只看 RGB，不看 alpha（alpha 恒 255 会骗过非零计数）。
                // 每 16 像素抽样一次，算 RGB 均值与最大值。
                let step = (px.len() / 4 / 4096).max(1);
                let mut sum = 0u64;
                let mut cnt = 0u64;
                let mut mx = 0u8;
                for i in (0..w as usize * h as usize).step_by(step) {
                    let o = i * 4;
                    let lum = (px[o + 2] as u32 + px[o + 1] as u32 + px[o] as u32) / 3;
                    sum += lum as u64;
                    mx = mx.max(lum as u8);
                    cnt += 1;
                }
                let mean = sum as f64 / cnt as f64;
                let bad = mean < 0.5;
                println!("{} {:>5}x{:<5} {:>6}ms mean={:>6.2} max={:>3}  {}",
                    if bad { "BLACK" } else { "OK   " }, w, h, ms, mean, mx, s);
                if let Some(dir) = std::env::var_os("XSEE_SAVE_PNG") {
                    // BGRA → RGBA → PNG，缩到长边 1200 便于查看
                    let mut v = Vec::with_capacity(w as usize * h as usize * 4);
                    for p in px.chunks_exact(4) {
                        v.extend_from_slice(&[p[2], p[1], p[0], 255]);
                    }
                    let img = image::RgbaImage::from_raw(w, h, v).unwrap();
                    let sc = 1200f32 / (w.max(h) as f32);
                    if sc < 1.0 {
                        let img = image::imageops::resize(&img, (w as f32 * sc) as u32,
                            (h as f32 * sc) as u32, image::imageops::FilterType::Triangle);
                        let name = p.file_name().unwrap().to_string_lossy();
                        let out = std::path::Path::new(&dir).join(format!("{}.png", name));
                        let _ = img.save(&out);
                    }
                }
                if bad { fail += 1; } else { ok += 1; }
            }
            None => {
                println!("FAIL {:>6}ms  {}", ms, s);
                fail += 1;
            }
        }
    }
    println!("\n=== 结果：{} 成功 / {} 失败 / {} 总 ===", ok, fail, files.len());
}
