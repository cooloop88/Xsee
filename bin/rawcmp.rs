#![windows_subsystem = "console"]

//! RAW 对比图：左 = 机内预览 JPEG，右 = 全幅显影 + 显示收尾（与查看器 1:1 同一条链）。
//! 每张 RAW 出一张 PNG：上排整图并排，下排「中心 / 暗部」两组同尺度裁片。
//! 同时打印亮度噪声 σ（0-255 口径）与 16×16 网格平均色差，定位差距在颜色还是噪点。

use image::{RgbaImage, imageops::FilterType};
use std::path::Path;

const OUT_DIR: &str = r"C:\Users\lz\Desktop\raw\compare";
const FILES: &[&str] = &[
    r"C:\Users\lz\Desktop\raw\Canon\RAW_CANON_EOS_5DMARK3.CR2",
    r"C:\Users\lz\Desktop\raw\Canon\RAW_CANON_40D_SRAW_V103.CR2",
    r"C:\Users\lz\Desktop\raw\Canon\canon-cr3-sample.CR3",
];

/// BGRA → image 库的 RGBA 图。
fn to_rgba(px: &[u8], w: usize, h: usize) -> RgbaImage {
    let mut v = Vec::with_capacity(w * h * 4);
    for p in px.chunks_exact(4) {
        v.extend_from_slice(&[p[2], p[1], p[0], 255]);
    }
    RgbaImage::from_raw(w as u32, h as u32, v).unwrap()
}

fn resize(px: &[u8], w: usize, h: usize, nw: usize, nh: usize) -> Vec<u8> {
    let img = to_rgba(px, w, h);
    let out = image::imageops::resize(&img, nw as u32, nh as u32, FilterType::Triangle);
    let mut v = Vec::with_capacity(nw * nh * 4);
    for p in out.pixels() {
        v.extend_from_slice(&[p[2], p[1], p[0], 255]);
    }
    v
}

/// 90° 整数倍旋转（t = 0/1/2/3，顺时针），BGRA。
fn rotate(px: &[u8], w: usize, h: usize, t: usize) -> (usize, usize, Vec<u8>) {
    let t = t % 4;
    if t == 0 {
        return (w, h, px.to_vec());
    }
    let (nw, nh) = if t == 2 { (w, h) } else { (h, w) };
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = match t {
                1 => (h - 1 - y, x),
                2 => (w - 1 - x, h - 1 - y),
                _ => (y, w - 1 - x),
            };
            let s = (y * w + x) * 4;
            let d = (dy * nw + dx) * 4;
            out[d..d + 4].copy_from_slice(&px[s..s + 4]);
        }
    }
    (nw, nh, out)
}

/// 裁一片并缩到 (nw, nh)；框越界时收进图内。
fn crop_resize(
    px: &[u8],
    w: usize,
    h: usize,
    cx: f32,
    cy: f32,
    cw: f32,
    ch: f32,
    nw: usize,
    nh: usize,
) -> Vec<u8> {
    let mut x0 = ((cx - cw / 2.0) * w as f32) as i64;
    let mut y0 = ((cy - ch / 2.0) * h as f32) as i64;
    let bw = ((cw * w as f32) as i64).max(1);
    let bh = ((ch * h as f32) as i64).max(1);
    x0 = x0.clamp(0, (w as i64 - bw).max(0));
    y0 = y0.clamp(0, (h as i64 - bh).max(0));
    let bw = (bw as usize).min(w);
    let bh = (bh as usize).min(h);
    let (x0, y0) = (x0 as usize, y0 as usize);
    let img = to_rgba(px, w, h);
    let sub = image::imageops::crop_imm(&img, x0 as u32, y0 as u32, bw as u32, bh as u32).to_image();
    let out = image::imageops::resize(&sub, nw as u32, nh as u32, FilterType::Triangle);
    let mut v = Vec::with_capacity(nw * nh * 4);
    for p in out.pixels() {
        v.extend_from_slice(&[p[2], p[1], p[0], 255]);
    }
    v
}

/// 16×16 网格平均 RGB（BGRA 输入，返回 [R,G,B]）。
fn grid_mean(px: &[u8], w: usize, h: usize) -> Vec<[f32; 3]> {
    let mut out = vec![[0f32; 3]; 256];
    for gy in 0..16 {
        for gx in 0..16 {
            let (mut acc, mut n) = ([0f32; 3], 0f32);
            for sy in 0..4 {
                for sx in 0..4 {
                    let x = ((gx * 4 + sx) * w / 64).min(w - 1);
                    let y = ((gy * 4 + sy) * h / 64).min(h - 1);
                    let o = (y * w + x) * 4;
                    acc[0] += px[o + 2] as f32;
                    acc[1] += px[o + 1] as f32;
                    acc[2] += px[o] as f32;
                    n += 1.0;
                }
            }
            for c in 0..3 {
                out[gy * 16 + gx][c] = acc[c] / n;
            }
        }
    }
    out
}

fn blit(dst: &mut [u8], dw: usize, dh: usize, src: &[u8], sw: usize, sh: usize, ox: usize, oy: usize) {
    let _ = dh;
    for y in 0..sh {
        let d = ((oy + y) * dw + ox) * 4;
        let s = y * sw * 4;
        dst[d..d + sw * 4].copy_from_slice(&src[s..s + sw * 4]);
    }
}

fn one(path: &str) {
    let name = Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "raw".into());
    println!("\n=== {name} ===");
    let Some((pw, ph, prev)) = xsee_host::rawdev::preview(path) else {
        println!("机内预览取不到，只出显影图");
        let Some((w, h, mut dev)) = xsee_host::rawdev::develop_bgra_core(path, (0, 0)) else {
            println!("显影失败");
            return;
        };
        xsee_host::rawdev::display_finish(&mut dev, w, h, path);
        let out = format!(r"{OUT_DIR}\{name}_dev.png");
        to_rgba(&dev, w as usize, h as usize).save(&out).expect("写 PNG");
        println!("图：{out}");
        return;
    };
    let Some((w, h, mut dev)) = xsee_host::rawdev::develop_bgra_core(path, (0, 0)) else {
        println!("显影失败");
        return;
    };
    let (w, h, pw, ph) = (w as usize, h as usize, pw as usize, ph as usize);
    let sigma_raw = xsee_host::rawdev::luma_noise_sigma(&dev, w, h);
    xsee_host::rawdev::display_finish(&mut dev, w as u32, h as u32, path);
    let sigma_dev = xsee_host::rawdev::luma_noise_sigma(&dev, w, h);
    let sigma_prev = xsee_host::rawdev::luma_noise_sigma(&prev, pw, ph);
    println!("显影 {w}×{h}   预览 {pw}×{ph}");
    println!("噪声 σ：显影收尾前 {sigma_raw:.2} → 收尾后 {sigma_dev:.2}   机内预览 {sigma_prev:.2}");

    // 预览可能已摆正、显影是存储方向：四种 90° 摆法挑网格差最小的。
    let gd = grid_mean(&dev, w, h);
    let mut best = (0usize, f32::MAX);
    let mut prev_rot = Vec::new();
    let (mut rw, mut rh) = (pw, ph);
    for t in 0..4 {
        let (tw, th, tp) = rotate(&prev, pw, ph, t);
        let gp = grid_mean(&tp, tw, th);
        let e: f32 = gd
            .iter()
            .zip(gp.iter())
            .map(|(a, b)| (a[0] - b[0]).abs() + (a[1] - b[1]).abs() + (a[2] - b[2]).abs())
            .sum::<f32>()
            / 256.0;
        if e < best.1 {
            best = (t, e);
            prev_rot = tp;
            rw = tw;
            rh = th;
        }
    }
    if best.0 != 0 {
        println!("预览按顺时针 {}° 对齐显影方向", best.0 * 90);
    }
    let gp = grid_mean(&prev_rot, rw, rh);
    let (mut dr, mut dg, mut db, mut dy) = (0f32, 0f32, 0f32, 0f32);
    for (a, b) in gd.iter().zip(gp.iter()) {
        dr += (a[0] - b[0]).abs();
        dg += (a[1] - b[1]).abs();
        db += (a[2] - b[2]).abs();
        let la = 0.2126 * a[0] + 0.7152 * a[1] + 0.0722 * a[2];
        let lb = 0.2126 * b[0] + 0.7152 * b[1] + 0.0722 * b[2];
        dy += la - lb;
    }
    println!(
        "网格平均色差 |ΔR| {:.1} |ΔG| {:.1} |ΔB| {:.1}（0-255 级）  平均亮度差 {:+.1}（正=显影亮）",
        dr / 256.0,
        dg / 256.0,
        db / 256.0,
        dy / 256.0
    );

    // 暗部裁片位置：8×8 格里平均亮度在 15~110 之间最暗的一格中心。
    let mut dark = (0.5f32, 0.5f32);
    let mut dark_l = f32::MAX;
    for gy in 0..8 {
        for gx in 0..8 {
            let m = gd[(gy * 2) * 16 + gx * 2];
            let l = 0.2126 * m[0] + 0.7152 * m[1] + 0.0722 * m[2];
            if (15.0..=110.0).contains(&l) && l < dark_l {
                dark_l = l;
                dark = ((gx as f32 + 0.5) / 8.0, (gy as f32 + 0.5) / 8.0);
            }
        }
    }

    // 整图：两边统一缩到高 900、宽按显影比例。
    let th = 900usize;
    let tw = (th * w / h).min(1600);
    let full_p = resize(&prev_rot, rw, rh, tw, th);
    let full_d = resize(&dev, w, h, tw, th);
    // 裁片：中心 + 暗部，各 480×480，相对框按显影短边的 1/4。
    let cs = 480usize;
    let frac = 0.25f32 * (w.min(h) as f32 / w.max(h) as f32);
    let (cw_f, ch_f) = if w >= h { (frac, 0.25) } else { (0.25, frac) };
    let mut crops = Vec::new();
    for (cx, cy) in [(0.5f32, 0.5f32), dark] {
        let cp = crop_resize(&prev_rot, rw, rh, cx, cy, cw_f, ch_f, cs, cs);
        let cd = crop_resize(&dev, w, h, cx, cy, cw_f, ch_f, cs, cs);
        crops.push((cp, cd));
    }

    let gap = 12usize;
    let row2_w = crops.len() * (cs * 2 + gap) + gap;
    let dw = (tw * 2 + gap).max(row2_w);
    let dh = th + gap + cs;
    let mut canvas = vec![40u8; dw * dh * 4];
    for p in canvas.chunks_exact_mut(4) {
        p[3] = 255;
    }
    blit(&mut canvas, dw, dh, &full_p, tw, th, 0, 0);
    blit(&mut canvas, dw, dh, &full_d, tw, th, tw + gap, 0);
    for (i, (cp, cd)) in crops.iter().enumerate() {
        let x = i * (cs * 2 + gap) + gap;
        blit(&mut canvas, dw, dh, cp, cs, cs, x, th + gap);
        blit(&mut canvas, dw, dh, cd, cs, cs, x + cs, th + gap);
    }
    let _ = std::fs::create_dir_all(OUT_DIR);
    let out = format!(r"{OUT_DIR}\{name}_compare.png");
    let rgba = to_rgba(&canvas, dw, dh);
    rgba.save(&out).expect("写 PNG");
    println!("对比图：{out}（上排 左预览/右显影；下排 中心、暗部裁片，同样左预览/右显影）");
}

/// Adobe Color.xmp 自带的 ToneCurvePV2012 默认点曲线（gamma 编码域，0..1）。
/// 单调三次（Fritsch-Carlson）插值。
fn pv2012(v: f32) -> f32 {
    const PTS: [(f32, f32); 7] = [
        (0.0, 0.0),
        (22.0 / 255.0, 16.0 / 255.0),
        (40.0 / 255.0, 35.0 / 255.0),
        (127.0 / 255.0, 127.0 / 255.0),
        (224.0 / 255.0, 230.0 / 255.0),
        (240.0 / 255.0, 246.0 / 255.0),
        (1.0, 1.0),
    ];
    if v <= 0.0 {
        return 0.0;
    }
    if v >= 1.0 {
        return 1.0;
    }
    let mut i = 0;
    while i + 2 < PTS.len() && PTS[i + 1].0 < v {
        i += 1;
    }
    let (x0, y0) = PTS[i];
    let (x1, y1) = PTS[i + 1];
    let h = x1 - x0;
    let t = ((v - x0) / h).clamp(0.0, 1.0);
    let slope = |k: usize| -> f32 {
        if k == 0 {
            (PTS[1].1 - PTS[0].1) / (PTS[1].0 - PTS[0].0)
        } else if k + 1 >= PTS.len() {
            let n = PTS.len();
            (PTS[n - 1].1 - PTS[n - 2].1) / (PTS[n - 1].0 - PTS[n - 2].0)
        } else {
            let d0 = (PTS[k].1 - PTS[k - 1].1) / (PTS[k].0 - PTS[k - 1].0);
            let d1 = (PTS[k + 1].1 - PTS[k].1) / (PTS[k + 1].0 - PTS[k].0);
            if d0 * d1 <= 0.0 {
                0.0
            } else {
                2.0 * d0 * d1 / (d0 + d1)
            }
        }
    };
    let (m0, m1) = (slope(i) * h, slope(i + 1) * h);
    let (t2, t3) = (t * t, t * t * t);
    (2.0 * t3 - 3.0 * t2 + 1.0) * y0
        + (t3 - 2.0 * t2 + t) * m0
        + (-2.0 * t3 + 3.0 * t2) * y1
        + (t3 - t2) * m1
}

/// 分步对照：只矩阵 / +LookTable / +曲线，各与机内预览并排，定位偏色来自哪一步。
fn variants(path: &str, style: &str) {
    use rawler::imgop::develop::{Intermediate, ProcessingStep, RawDevelop};
    let name = Path::new(path).file_stem().unwrap().to_string_lossy().to_string();
    let raw = rawler::decode_file(path).expect("解码");
    let Some(ready) = xsee_host::dcp::Dcp::for_model_style(&raw.clean_make, &raw.clean_model, style).and_then(|d| d.prepare(raw.wb_coeffs)) else {
        println!("{name} 没有 DCP");
        return;
    };
    let steps = [
        ProcessingStep::Rescale,
        ProcessingStep::Demosaic,
        ProcessingStep::FujiRotate,
        ProcessingStep::CropActiveArea,
        ProcessingStep::CropDefault,
    ];
    let inter = RawDevelop::new_with(&steps).develop_intermediate_owned(raw).expect("显影");
    let Intermediate::ThreeColor(px) = inter else { return };
    let (w, h) = (px.width, px.height);
    {
        let mut mx = [0f32; 3];
        let mut sum = [0f64; 3];
        for p in &px.data {
            for c in 0..3 {
                mx[c] = mx[c].max(p[c]);
                sum[c] += p[c] as f64;
            }
        }
        let n = px.data.len() as f64;
        println!(
            "raw域 max [{:.3} {:.3} {:.3}]  mean [{:.3} {:.3} {:.3}]",
            mx[0], mx[1], mx[2], sum[0] / n, sum[1] / n, sum[2] / n
        );
        if name.contains("40D") {
            // PS block0（近中性灰蓝背景）换算到显影图坐标，看 raw 域 R/G：
            // ≈0.42 = 未 WB（域对）；≈0.96 = sRAW 已 WB（再除 camera_white 就双重）。
            let x0 = (((0.28 - 0.080) / 0.661) * w as f32) as usize;
            let x1 = (((0.34 - 0.080) / 0.661) * w as f32) as usize;
            let y0 = (((0.25 - 0.045) / 0.717) * h as f32) as usize;
            let y1 = (((0.35 - 0.045) / 0.717) * h as f32) as usize;
            let mut s = [0f64; 3];
            let mut n = 0u64;
            for y in y0..y1 {
                for x in x0..x1 {
                    let p = px.data[y * w + x];
                    for c in 0..3 {
                        s[c] += p[c] as f64;
                    }
                    n += 1;
                }
            }
            println!(
                "40D 中性块 raw mean [{:.4} {:.4} {:.4}]  R/G {:.3}",
                s[0] / n as f64, s[1] / n as f64, s[2] / n as f64, s[0] / s[1]
            );
        }
    }
    let Some((pw, ph, prev)) = xsee_host::rawdev::preview(path) else { return };
    println!("\n=== {name} 分步（左预览 / 右显影）===");
    for (label, look, tone, pv) in [
        ("matrix", false, false, false),
        ("look", true, false, false),
        ("full", true, true, false),
        ("fullpv", true, true, true),
    ] {
        use rayon::prelude::*;
        let mut planes = px.data.clone();
        planes.par_iter_mut().for_each(|p| *p = ready.pixel(*p, look, tone));
        let mut bgra = vec![0u8; w * h * 4];
        for (o, p) in bgra.chunks_exact_mut(4).zip(planes.iter()) {
            for c in 0..3 {
                let mut v = rawler::imgop::srgb::srgb_apply_gamma(p[c].clamp(0.0, 1.0));
                if pv {
                    v = pv2012(v);
                }
                o[2 - c] = (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            }
            o[3] = 255;
        }
        let gd = grid_mean(&bgra, w, h);
        let gp = grid_mean(&prev, pw as usize, ph as usize);
        let (mut dr, mut dg, mut db, mut dy) = (0f32, 0f32, 0f32, 0f32);
        for (a, b) in gd.iter().zip(gp.iter()) {
            dr += (a[0] - b[0]).abs();
            dg += (a[1] - b[1]).abs();
            db += (a[2] - b[2]).abs();
            let la = 0.2126 * a[0] + 0.7152 * a[1] + 0.0722 * a[2];
            let lb = 0.2126 * b[0] + 0.7152 * b[1] + 0.0722 * b[2];
            dy += la - lb;
        }
        println!(
            "{label:7} |ΔR| {:.1} |ΔG| {:.1} |ΔB| {:.1}  亮度差 {:+.1}",
            dr / 256.0,
            dg / 256.0,
            db / 256.0,
            dy / 256.0
        );
        if label == "full" {
            let three = &px;
            let mut bi = 0usize;
            let mut bs = f32::MIN;
            for (i, p) in gp.iter().enumerate() {
                let s = p[2] - p[0];
                if s > bs {
                    bs = s;
                    bi = i;
                }
            }
            let (px, dx) = (gp[bi], gd[bi]);
            println!(
                "  最蓝格(行{}列{}) 预览 R{:.0} G{:.0} B{:.0} | 显影 R{:.0} G{:.0} B{:.0}",
                bi / 16,
                bi % 16,
                px[0],
                px[1],
                px[2],
                dx[0],
                dx[1],
                dx[2]
            );
            let hs = |c: [f32; 3]| {
                let (r, g, b) = (c[0] / 255.0, c[1] / 255.0, c[2] / 255.0);
                let max = r.max(g).max(b);
                let min = r.min(g).min(b);
                let s = if max > 0.0 { (max - min) / max } else { 0.0 };
                format!("V{:.2} S{:.2}", max, s)
            };
            println!("  预览 {} | 显影 {}", hs(px), hs(dx));
            let gx = bi % 16;
            let gy = bi / 16;
            let x = ((gx * 4 + 2) * w / 64).min(w - 1);
            let y = ((gy * 4 + 2) * h / 64).min(h - 1);
            let src = three.data[y * w + x];
            println!("  该格中心相机 RGB {src:.4?}，逐级：");
            for (name, v) in ready.stages(src) {
                let (h, s, vv) = {
                    let mx = v[0].max(v[1]).max(v[2]);
                    let mn = v[0].min(v[1]).min(v[2]);
                    let d = mx - mn;
                    let mut hh = 0.0;
                    if d > 1e-9 {
                        hh = if (mx - v[0]).abs() < 1e-9 {
                            (v[1] - v[2]) / d
                        } else if (mx - v[1]).abs() < 1e-9 {
                            2.0 + (v[2] - v[0]) / d
                        } else {
                            4.0 + (v[0] - v[1]) / d
                        };
                        if hh < 0.0 {
                            hh += 6.0;
                        }
                    }
                    (hh * 60.0, if mx > 0.0 { d / mx } else { 0.0 }, mx)
                };
                println!("    {name:10} {v:.4?}  H{h:6.1} S{s:.3} V{vv:.3}");
            }
        }
        let th = 900usize;
        let tw = (th * w / h).min(1600);
        let full_p = resize(&prev, pw as usize, ph as usize, tw, th);
        let full_d = resize(&bgra, w, h, tw, th);
        let gap = 12usize;
        let dw = tw * 2 + gap;
        let mut canvas = vec![40u8; dw * th * 4];
        for p in canvas.chunks_exact_mut(4) {
            p[3] = 255;
        }
        blit(&mut canvas, dw, th, &full_p, tw, th, 0, 0);
        blit(&mut canvas, dw, th, &full_d, tw, th, tw + gap, 0);
        let out = format!(r"{OUT_DIR}\{name}_{style}_{label}.png");
        to_rgba(&canvas, dw, th).save(&out).expect("写 PNG");
        println!("  图：{out}");
    }
}

/// 打印 PNG 的亮度分位数（0-255 编码域加权，与 ART 的 get_luminance 同口径）。
fn stat_png(path: &str) {
    let img = image::open(path).expect("读图");
    let rgb = img.to_rgb8();
    let (w, h) = rgb.dimensions();
    let mut lum = Vec::with_capacity((w * h) as usize);
    for p in rgb.pixels() {
        lum.push(0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32);
    }
    lum.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = lum.len();
    let ps = [1usize, 5, 10, 25, 50, 75, 90, 95, 99];
    let s: Vec<String> = ps
        .iter()
        .map(|&p| format!("p{}={:.0}", p, lum[(n * p / 100).min(n - 1)]))
        .collect();
    println!("{path} {w}x{h}: {}", s.join(" "));
}

/// 主链显影一张 raw，存 PNG 并打亮度分位（与 ART 导出同口径）。
fn dev(path: &str) {
    let name = Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "raw".into());
    let Some((w, h, mut dev)) = xsee_host::rawdev::develop_bgra_core(path, (0, 0)) else {
        println!("显影失败");
        return;
    };
    xsee_host::rawdev::display_finish(&mut dev, w, h, path);
    let _ = std::fs::create_dir_all(OUT_DIR);
    let out = format!(r"{OUT_DIR}\{name}_ours.png");
    to_rgba(&dev, w as usize, h as usize).save(&out).expect("写 PNG");
    println!("{out}");
    stat_png(&out);
    pts_img(&out);
}

/// 按比例坐标在 PNG/JPG 上采样（r=6 中值），打印各点 RGB。
fn pts_img(path: &str) {
    const PTS: &[(&str, f32, f32)] = &[
        ("sky_tl", 0.3325, 0.1246),
        ("sky_mid", 0.20, 0.20),
        ("sky_r", 0.665, 0.075),
        ("cloud_mid", 0.499, 0.374),
        ("center", 0.5, 0.5),
        ("lowleft", 0.12, 0.85),
    ];
    let img = image::open(path).expect("读图").to_rgb8();
    let (w, h) = (img.width(), img.height());
    let mut line = format!("{:<24}", Path::new(path).file_name().unwrap().to_string_lossy());
    for &(name, fx, fy) in PTS {
        let cx = ((fx * w as f32) as i32).clamp(6, w as i32 - 7);
        let cy = ((fy * h as f32) as i32).clamp(6, h as i32 - 7);
        let mut ch = [Vec::new(), Vec::new(), Vec::new()];
        for dy in -6..=6 {
            for dx in -6..=6 {
                let p = img.get_pixel((cx + dx) as u32, (cy + dy) as u32);
                for c in 0..3 {
                    ch[c].push(p[c]);
                }
            }
        }
        let med: Vec<u8> = ch.iter_mut().map(|v| {
            v.sort_unstable();
            v[v.len() / 2]
        }).collect();
        line += &format!(" {}={:?}", name, med);
    }
    println!("{line}");
}

/// 按比例坐标采样 32f 线性 TIFF（13x13 中值），打印 0..1 与 x65535。
fn tiff_pts(path: &str) {
    const PTS: &[(&str, f32, f32)] = &[
        ("sky_tl", 0.3325, 0.1246),
        ("sky_mid", 0.20, 0.20),
        ("cloud_mid", 0.499, 0.374),
        ("center", 0.5, 0.5),
        ("ground", 0.30, 0.80),
    ];
    let img = image::open(path).expect("读 TIFF（268MB 需放宽 image 内存限额，调试用）");
    let rgb = img.to_rgb32f();
    let (w, h) = (rgb.width(), rgb.height());
    println!("{} {}x{} {:?}", Path::new(path).file_name().unwrap().to_string_lossy(), w, h, img.color());
    for &(name, fx, fy) in PTS {
        let cx = ((fx * w as f32) as i32).clamp(6, w as i32 - 7);
        let cy = ((fy * h as f32) as i32).clamp(6, h as i32 - 7);
        let mut ch = [Vec::new(), Vec::new(), Vec::new()];
        for dy in -6..=6 {
            for dx in -6..=6 {
                let p = rgb.get_pixel((cx + dx) as u32, (cy + dy) as u32);
                for c in 0..3 {
                    ch[c].push(p[c]);
                }
            }
        }
        let med: Vec<f32> = ch.iter_mut().map(|v| {
            v.sort_by(|a, b| a.partial_cmp(b).unwrap());
            v[v.len() / 2]
        }).collect();
        println!("  {}={:?} x65535={:?}", name, med.iter().map(|v| format!("{:.5}", v)).collect::<Vec<_>>(),
                 med.iter().map(|v| format!("{:.1}", v * 65535.0)).collect::<Vec<_>>());
    }
}

fn main() {
    if let Some(pos) = std::env::args().position(|a| a == "tiff") {
        if let Some(f) = std::env::args().nth(pos + 1) {
            tiff_pts(&f);
        }
        return;
    }
    if let Some(pos) = std::env::args().position(|a| a == "pts") {
        if let Some(f) = std::env::args().nth(pos + 1) {
            pts_img(&f);
        }
        return;
    }
    if let Some(pos) = std::env::args().position(|a| a == "dev") {
        if let Some(f) = std::env::args().nth(pos + 1) {
            dev(&f);
        }
        return;
    }
    if let Some(pos) = std::env::args().position(|a| a == "stat") {
        if let Some(f) = std::env::args().nth(pos + 1) {
            stat_png(&f);
        }
        return;
    }
    if let Some(pos) = std::env::args().position(|a| a == "one") {
        if let Some(f) = std::env::args().nth(pos + 1) {
            one(&f);
        }
        return;
    }
    if std::env::args().any(|a| a == "chain") {
        // 主程序显影链原样（develop_bgra_core = for_model + intermediate_to_bgra），
        // 与 var 的分步简化链对照，判主程序实际走哪套风格。
        for f in FILES {
            let name = Path::new(f).file_stem().unwrap().to_string_lossy().to_string();
            let Some((w, h, bgra)) = xsee_host::rawdev::develop_bgra_core(f, (1600, 1067)) else {
                println!("{name} 显影失败");
                continue;
            };
            let (fx0, fy0, fx1, fy1) = if name.contains("5DMARK3") {
                (0.30, 0.10, 0.42, 0.20)
            } else if name.contains("40D") {
                (0.28, 0.25, 0.34, 0.35)
            } else {
                (0.15, 0.10, 0.35, 0.25)
            };
            let x0 = (((fx0 - 0.080) / 0.661) * w as f32) as usize;
            let x1 = (((fx1 - 0.080) / 0.661) * w as f32) as usize;
            let y0 = (((fy0 - 0.045) / 0.717) * h as f32) as usize;
            let y1 = (((fy1 - 0.045) / 0.717) * h as f32) as usize;
            let mut s = [0u64; 3];
            let mut n = 0u64;
            for y in y0..y1 {
                for x in x0..x1 {
                    let o = (y * w as usize + x) * 4;
                    s[0] += bgra[o + 2] as u64;
                    s[1] += bgra[o + 1] as u64;
                    s[2] += bgra[o] as u64;
                    n += 1;
                }
            }
            println!(
                "{name} 主链 block0 [{:.0} {:.0} {:.0}]",
                s[0] as f64 / n as f64, s[1] as f64 / n as f64, s[2] as f64 / n as f64
            );
            let out = format!(r"{OUT_DIR}\{name}_chain.png");
            to_rgba(&bgra, w as usize, h as usize).save(&out).expect("写 PNG");
            println!("  图：{out}");
        }
        return;
    }
    if std::env::args().any(|a| a == "var") {
        let style = if std::env::args().any(|a| a == "adobe") {
            "adobe"
        } else if std::env::args().any(|a| a == "color") {
            "color"
        } else {
            "camera"
        };
        for f in FILES {
            variants(f, style);
        }
        return;
    }
    if std::env::args().any(|a| a == "dcp") {
        dump_dcp();
        return;
    }
    if std::env::args().any(|a| a == "hi") {
        highlights(r"C:\Users\lz\Desktop\raw\Canon\canon-cr3-sample.CR3");
        return;
    }
    for f in FILES {
        if !Path::new(f).exists() {
            println!("缺文件：{f}");
            continue;
        }
        one(f);
    }
}

/// DCP 解析/准备自检：机型名、找到的配置文件内容、白平衡能否算出矩阵。
fn dump_dcp() {
    for f in FILES {
        if !Path::new(f).exists() {
            continue;
        }
        let raw = rawler::decode_file(f).expect("解码");
        println!("\n=== {} ===", Path::new(f).file_name().unwrap().to_string_lossy());
        println!("rawler 机型名：「{} {}」  白平衡 {:?}", raw.clean_make, raw.clean_model, raw.wb_coeffs);
        println!("   白电平 {:?}  黑电平 {:?}", raw.whitelevel, raw.blacklevel);
        for tag in [50730u16, 51109, 50717, 50728] {
            if let Some(v) = raw.dng_tags.get(&tag) {
                println!("   RAW 自带 tag {tag} = {v:?}");
            }
        }
        match xsee_host::dcp::Dcp::for_model(&raw.clean_make, &raw.clean_model) {
            None => {
                let full = format!("{} {}", raw.clean_make, raw.clean_model);
                let p = format!(r"C:\ProgramData\Adobe\CameraRaw\CameraProfiles\Camera\{full}\{full} Camera Standard.dcp");
                match std::fs::read(&p) {
                    Err(e) => println!("→ 读文件失败：{p}  {e}"),
                    Ok(b) => println!("→ 文件 {} 字节，parse = {}", b.len(), xsee_host::dcp::Dcp::parse(&b).is_some()),
                }
                println!("→ 没找到这台相机的 DCP");
            }
            Some(d) => {
                println!("→ DCP：{}", d.summary());
                for style in ["adobe", "color"] {
                    if let Some(d2) = xsee_host::dcp::Dcp::for_model_style(&raw.clean_make, &raw.clean_model, style) {
                        println!("→ [{style}] {}", d2.summary());
                        if let Some(r) = d2.prepare(raw.wb_coeffs) {
                            let n = r.neutral();
                            for (label, p) in [("白", n), ("18%灰", n.map(|v| v * 0.18))] {
                                let [m, l, t] = r.debug_pixel(p);
                                println!("   [{style}] {label} 矩阵 {m:.3?}  +Look {l:.3?}  +曲线 {t:.3?}（线性 sRGB）");
                            }
                        }
                    } else {
                        println!("→ [{style}] 无");
                    }
                }
                println!("→ prepare：{}", if d.prepare(raw.wb_coeffs).is_some() { "成功" } else { "失败" });
                if let Some(r) = d.prepare(raw.wb_coeffs) {
                    let n = r.neutral();
                    let cw = r.dbg_cam_white;
                    println!(
                        "   白点 xy {:?}  mix {:.3}  相机白 {cw:.4?}  neutral/相机白 [{:.4} {:.4} {:.4}]（应相等）",
                        r.dbg_white_xy,
                        r.dbg_mix,
                        n[0] / cw[0],
                        n[1] / cw[1],
                        n[2] / cw[2]
                    );
                    for (label, p) in [("拍摄白", n), ("18%灰", n.map(|v| v * 0.18))] {
                        let [m, l, t] = r.debug_pixel(p);
                        println!("   {label} 相机值 {p:?}");
                        println!("     只矩阵 {m:.3?}  +LookTable {l:.3?}  +曲线 {t:.3?}（线性 sRGB，中性应三通道相等）");
                    }
                }
            }
        }
    }
}

/// 高光裁切定量：显影的白点（亮度 98.5 分位）定在哪、多少像素被钳到纯白、
/// 这些位置在机内预览里本来还有没有层次。
fn highlights(path: &str) {
    use rawler::imgop::develop::{Intermediate, ProcessingStep, RawDevelop};
    let raw = rawler::decode_file(path).expect("解码");
    let steps = [
        ProcessingStep::Rescale,
        ProcessingStep::Demosaic,
        ProcessingStep::FujiRotate,
        ProcessingStep::CropActiveArea,
        ProcessingStep::WhiteBalance,
        ProcessingStep::Calibrate,
        ProcessingStep::CropDefault,
    ];
    let inter = RawDevelop::new_with(&steps)
        .develop_intermediate_owned(raw)
        .expect("显影");
    let Intermediate::ThreeColor(px) = inter else {
        println!("不是三通道中间结果");
        return;
    };
    let (w, h) = (px.width, px.height);
    let lum: Vec<f32> = px
        .data
        .iter()
        .map(|p| 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2])
        .collect();
    let mut samp: Vec<f32> = lum.iter().copied().step_by(7).filter(|v| v.is_finite()).collect();
    samp.sort_unstable_by(|a, b| a.partial_cmp(b).unwrap());
    let q = |f: f32| samp[((samp.len() - 1) as f32 * f) as usize];
    let (white, q999, max) = (q(0.985), q(0.999), *samp.last().unwrap());
    let top1 = q(0.99);
    let mean_top: f32 = samp.iter().copied().filter(|&v| v >= top1).sum::<f32>()
        / samp.iter().filter(|&&v| v >= top1).count().max(1) as f32;
    println!("线性亮度：黑/白点用的 98.5 分位 = {white:.4}，99.9 分位 = {q999:.4}，最大 = {max:.4}");
    println!("最亮 1% 像素的平均线性亮度 = {mean_top:.4}（是白点的 {:.2} 倍，超过白点的部分在转 8 位时被直接钳掉）", mean_top / white);

    let Some((pw, ph, prev)) = xsee_host::rawdev::preview(path) else {
        println!("没预览");
        return;
    };
    let Some((dw, dh, mut dev)) = xsee_host::rawdev::develop_bgra_core(path, (0, 0)) else {
        println!("显影失败");
        return;
    };
    xsee_host::rawdev::display_finish(&mut dev, dw, dh, path);
    assert_eq!((w as u32, h as u32), (dw, dh));
    assert_eq!((pw, ph), (dw, dh));
    let l8 = |px: &[u8], i: usize| -> f32 {
        0.2126 * px[i * 4 + 2] as f32 + 0.7152 * px[i * 4 + 1] as f32 + 0.0722 * px[i * 4] as f32
    };
    let n = (w * h) as usize;
    let (mut d250, mut d255, mut p250, mut p255, mut blown, mut blown_soft) = (0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
    let mut over_white = 0usize;
    for i in 0..n {
        let dl = l8(&dev, i);
        let pl = l8(&prev, i);
        if dl >= 250.0 {
            d250 += 1;
            if pl < 240.0 {
                blown += 1; // 显影已近纯白，预览同位置还有层次
            }
        }
        if dl >= 254.5 {
            d255 += 1;
        }
        if pl >= 250.0 {
            p250 += 1;
        }
        if pl >= 254.5 {
            p255 += 1;
        }
        if lum[i] > white {
            over_white += 1;
            if pl < 240.0 {
                blown_soft += 1; // 线性值超白点、但预览有层次：被白点硬钳的
            }
        }
    }
    let pct = |v: usize| v as f64 * 100.0 / n as f64;
    println!("亮度≥250 占比：显影 {:.2}%  预览 {:.2}%", pct(d250), pct(p250));
    println!("亮度≈255 占比：显影 {:.2}%  预览 {:.2}%", pct(d255), pct(p255));
    println!("显影≥250 但预览同位置<240（还有层次）的像素：{:.2}%", pct(blown));
    println!("线性值超白点的像素 {:.2}%，其中预览同位置还有层次的 {:.2}%", pct(over_white), pct(blown_soft));

    // 云爆的真凶核查：线性值超白点的那 1.5% 像素，在显影输出里是不是被压成同一个亮度
    // （白点硬钳 → 一片无层次的色块），而预览同位置本来有多大亮度跨度。
    let mut dv: Vec<f32> = Vec::new();
    let mut pv: Vec<f32> = Vec::new();
    for i in 0..n {
        if lum[i] > white {
            dv.push(l8(&dev, i));
            pv.push(l8(&prev, i));
        }
    }
    let stat = |v: &[f32]| -> (f32, f32, f32) {
        let mut s = v.to_vec();
        s.sort_unstable_by(|a, b| a.partial_cmp(b).unwrap());
        let mean = s.iter().sum::<f32>() / s.len().max(1) as f32;
        let var = s.iter().map(|x| (x - mean) * (x - mean)).sum::<f32>() / s.len().max(1) as f32;
        (s[0], s[s.len() - 1], var.sqrt())
    };
    let (dmin, dmax, dstd) = stat(&dv);
    let (pmin, pmax, pstd) = stat(&pv);
    println!("这些高光像素在显影里的亮度：{dmin:.0}~{dmax:.0}，离散度 {dstd:.2}");
    println!("同位置在预览里的亮度：      {pmin:.0}~{pmax:.0}，离散度 {pstd:.2}");
    let mut hist = [0usize; 256];
    for &v in &dv {
        hist[v.round().clamp(0.0, 255.0) as usize] += 1;
    }
    let (top_v, top_n) = hist
        .iter()
        .enumerate()
        .max_by_key(|(_, c)| *c)
        .map(|(v, c)| (v, *c))
        .unwrap();
    println!(
        "显影高光像素里最挤的一档：亮度 {top_v}，占这些像素的 {:.1}%（若高度集中=云的层次被钳成一片）",
        top_n as f64 * 100.0 / dv.len().max(1) as f64
    );
}
