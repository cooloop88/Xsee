#![windows_subsystem = "console"]

//! ART 逐环节对拍探针。
//!   linprobe dump <raw> <out.f32>  导出与查看器同链的 demosaic 后线性 planes
//!                                  （header: w,h u32 LE；body: f32 RGB 交错）
//!   linprobe cmp  <raw> <art.tif> <out.png>
//!                                  查看器链整图 vs ART 8bit TIFF：搜平移、
//!                                  分通道/分亮度/分块统计、放大热图

use rawler::imgop::develop::{Intermediate, ProcessingStep, RawDevelop};
use xsee_host::rawdev;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    match a.get(1).map(|s| s.as_str()) {
        Some("dump") if a.len() >= 4 => dump(&a[2], &a[3]),
        Some("cmp") if a.len() >= 5 => cmp(&a[2], &a[3], &a[4]),
        Some("cmpdng") if a.len() >= 4 => cmpdng(&a[2], &a[3]),
        Some("side") if a.len() >= 5 => side(&a[2], &a[3], &a[4]),
        _ => eprintln!(
            "usage: linprobe dump <raw> <out.f32> | cmp <raw> <art.tif> <out.png> | cmpdng <planes.f32> <art.dng>"
        ),
    }
}

/// 并排图：上=第一张，下=第二张（等比缩到同宽），4px 分隔。
fn side(a_path: &str, b_path: &str, out: &str) {
    let a = image::open(a_path).expect("a").to_rgb8();
    let b = image::open(b_path).expect("b").to_rgb8();
    let tw = 1200u32;
    let th = |im: &image::RgbImage| ((im.height() as f64 * tw as f64 / im.width() as f64).round() as u32).max(1);
    let a = image::imageops::resize(&a, tw, th(&a), image::imageops::FilterType::Triangle);
    let b = image::imageops::resize(&b, tw, th(&b), image::imageops::FilterType::Triangle);
    let gap = 4u32;
    let h = a.height() + gap + b.height();
    let mut canvas = image::RgbImage::from_pixel(tw, h, image::Rgb([40, 40, 40]));
    image::imageops::replace(&mut canvas, &a, 0, 0);
    image::imageops::replace(&mut canvas, &b, 0, (a.height() + gap) as i64);
    canvas.save(out).unwrap();
    println!("side -> {out} ({tw}x{h})  top={a_path} bottom={b_path}");
}

fn rd_u16(d: &[u8], o: usize, le: bool) -> u16 {
    let b = [d[o], d[o + 1]];
    if le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) }
}

fn rd_u32(d: &[u8], o: usize, le: bool) -> u32 {
    let b = [d[o], d[o + 1], d[o + 2], d[o + 3]];
    if le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) }
}

/// 读 ART 导出的 float32 RGB DNG（无压缩、按行 strip）。
fn read_dng_float(path: &str) -> (usize, usize, Vec<f32>) {
    let d = std::fs::read(path).expect("dng read");
    let le = &d[0..2] == b"II";
    let ifd = rd_u32(&d, 4, le) as usize;
    let n = rd_u16(&d, ifd, le) as usize;
    let (mut w, mut h) = (0usize, 0usize);
    let (mut offs, mut cnts): (Vec<usize>, Vec<usize>) = (vec![], vec![]);
    for i in 0..n {
        let e = ifd + 2 + i * 12;
        let tag = rd_u16(&d, e, le);
        let ty = rd_u16(&d, e + 2, le);
        let c = rd_u32(&d, e + 4, le) as usize;
        let sz = if ty == 3 { 2 } else { 4 };
        let mut vals = Vec::with_capacity(c);
        for j in 0..c {
            let (base, idx) = if c * sz <= 4 { (e + 8, j * sz) } else { (rd_u32(&d, e + 8, le) as usize, j * sz) };
            vals.push(if ty == 3 { rd_u16(&d, base + idx, le) as usize } else { rd_u32(&d, base + idx, le) as usize });
        }
        match tag {
            256 => w = vals[0],
            257 => h = vals[0],
            273 => offs = vals,
            279 => cnts = vals,
            _ => {}
        }
    }
    let mut v = Vec::with_capacity(w * h * 3);
    for (o, c) in offs.iter().zip(cnts.iter()) {
        for ch in d[*o..*o + *c].chunks_exact(4) {
            let b = [ch[0], ch[1], ch[2], ch[3]];
            v.push(if le { f32::from_le_bytes(b) } else { f32::from_be_bytes(b) });
        }
    }
    (w, h, v)
}

fn read_planes(p: &str) -> (usize, usize, Vec<f32>) {
    let d = std::fs::read(p).expect("planes read");
    let w = u32::from_le_bytes([d[0], d[1], d[2], d[3]]) as usize;
    let h = u32::from_le_bytes([d[4], d[5], d[6], d[7]]) as usize;
    let v = d[8..8 + w * h * 3 * 4]
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    (w, h, v)
}

/// 我们的 planes（demosaic 后、未 WB）vs ART --raw-preprocess=demosaic 导出的
/// float32 DNG（demosaic 后、已 WB）：搜平移 → 逐通道拟合 d = a*o + b →
/// 残差分亮度档看结构差（demosaic/高光 vs 纯乘数差）。
fn cmpdng(planes_path: &str, dng_path: &str) {
    let (pw, ph, pl) = read_planes(planes_path);
    let (dw, dh, dv) = read_dng_float(dng_path);
    println!("planes {pw}x{ph}  dng {dw}x{dh}");
    let (rx, ry) = ((dw - pw) as i32, (dh - ph) as i32);
    if rx < 0 || ry < 0 {
        println!("dng smaller than planes, abort");
        return;
    }
    let mut best = (0i32, 0i32, f64::MAX);
    for oy in 0..=ry {
        for ox in 0..=rx {
            let mut sum = 0f64;
            let mut n = 0u64;
            let mut y = 3;
            while y < ph - 3 {
                let drow = (y + oy as usize) * dw;
                let prow = y * pw;
                let mut x = 3;
                while x < pw - 3 {
                    let o = (prow + x) * 3;
                    let q = (drow + x + ox as usize) * 3;
                    for c in 0..3 {
                        sum += (pl[o + c] as f64 - dv[q + c] as f64).abs();
                    }
                    n += 3;
                    x += 6;
                }
                y += 6;
            }
            let m = sum / n as f64;
            if m < best.2 {
                best = (ox, oy, m);
            }
        }
    }
    let (ox, oy, m0) = best;
    println!("best offset ox={ox} oy={oy}  mean|d|={m0:.6}");

    // 全量统计（最优偏移处）
    let mut sa = [0f64; 3]; // Σ d*o
    let mut so = [0f64; 3]; // Σ o*o
    let mut sb = [0f64; 3];
    let mut nb = [0u64; 3];
    let mut so1 = [0f64; 3];
    let mut ratio_hist = vec![[0u64; 1024]; 3]; // d/o ∈ [0.5,4.5]
    // 残差按 o 分档
    let bands: [(f32, f32); 8] = [
        (0.0005, 0.002),
        (0.002, 0.008),
        (0.008, 0.03),
        (0.03, 0.1),
        (0.1, 0.3),
        (0.3, 0.6),
        (0.6, 0.85),
        (0.85, 1.01),
    ];
    let mut band_res = [[0f64; 8]; 3];
    let mut band_n = [0u64; 8];
    let mut sat_ours = [0f64; 3];
    let mut sat_n = 0u64;
    for y in 0..ph {
        let drow = (y + oy as usize) * dw + ox as usize;
        let prow = y * pw;
        for x in 0..pw {
            let o = (prow + x) * 3;
            let q = (drow + x) * 3;
            for c in 0..3 {
                let ov = pl[o + c] as f64;
                let dvv = dv[q + c] as f64;
                if ov > 0.004 && ov < 0.4 && dvv < 0.85 && dvv > 0.0 {
                    sa[c] += dvv * ov;
                    so[c] += ov * ov;
                    sb[c] += dvv;
                    so1[c] += ov;
                    nb[c] += 1;
                }
                if ov > 0.01 && dvv > 0.01 && dvv < 0.9 {
                    let r = dvv / ov;
                    let i = ((r - 0.5) * 256.0) as i64;
                    if (0..1024).contains(&i) {
                        ratio_hist[c][i as usize] += 1;
                    }
                }
                if dvv > 0.98 {
                    sat_ours[c] += ov;
                    if c == 2 {
                        sat_n += 1;
                    }
                }
            }
        }
    }
    let names = ["R", "G", "B"];
    for c in 0..3 {
        let a = sa[c] / so[c];
        let b = (sb[c] - a * so1[c]) / nb[c] as f64;
        let total: u64 = ratio_hist[c].iter().sum();
        let q = |frac: f64| -> f64 {
            let t = (total as f64 * frac) as u64;
            let mut acc = 0;
            for (i, cnt) in ratio_hist[c].iter().enumerate() {
                acc += cnt;
                if acc >= t {
                    return i as f64 / 256.0 + 0.5;
                }
            }
            4.5
        };
        println!(
            "{name}: a={a:.5} b={b:+.6}   d/o p5={:.4} p50={:.4} p95={:.4}  n={total}",
            q(0.05),
            q(0.50),
            q(0.95),
            name = names[c]
        );
    }
    // 用 a（第二遍，按已算的 a 重扫残差）
    let mut av = [0f64; 3];
    for c in 0..3 {
        av[c] = sa[c] / so[c];
    }
    for y in 0..ph {
        let drow = (y + oy as usize) * dw + ox as usize;
        let prow = y * pw;
        for x in 0..pw {
            let o = (prow + x) * 3;
            let q = (drow + x) * 3;
            for c in 0..3 {
                let ov = pl[o + c] as f64;
                let dvv = dv[q + c] as f64;
                let bi = bands.iter().position(|(lo, hi)| ov >= *lo as f64 && ov < *hi as f64);
                if let Some(bi) = bi {
                    band_res[c][bi] += (dvv - av[c] * ov).abs();
                    if c == 0 {
                        band_n[bi] += 1;
                    }
                }
            }
        }
    }
    println!("resid |d - a*o| by ours value:");
    for (i, (lo, hi)) in bands.iter().enumerate() {
        if band_n[i] == 0 {
            continue;
        }
        println!(
            "  [{lo:<6}-{hi:<6}) n={:<9}  R={:.6} G={:.6} B={:.6}",
            band_n[i],
            band_res[0][i] / band_n[i] as f64,
            band_res[1][i] / band_n[i] as f64,
            band_res[2][i] / band_n[i] as f64
        );
    }
    println!(
        "art saturated (d>0.98) n={sat_n}: mean ours R={:.4} G={:.4} B={:.4}",
        sat_ours[0] / sat_n.max(1) as f64,
        sat_ours[1] / sat_n.max(1) as f64,
        sat_ours[2] / sat_n.max(1) as f64
    );
}

fn dump(path: &str, out: &str) {
    let raw = rawler::decode_file(path).expect("decode");
    let steps = vec![
        ProcessingStep::Rescale,
        ProcessingStep::Demosaic,
        ProcessingStep::FujiRotate,
        ProcessingStep::CropActiveArea,
        ProcessingStep::CropDefault,
    ];
    let inter = RawDevelop::new_with(&steps)
        .develop_intermediate_owned(raw)
        .expect("develop");
    let Intermediate::ThreeColor(px) = inter else {
        panic!("expect ThreeColor");
    };
    let (w, h) = (px.width as u32, px.height as u32);
    let mut buf = Vec::with_capacity(8 + px.data.len() * 12);
    buf.extend_from_slice(&w.to_le_bytes());
    buf.extend_from_slice(&h.to_le_bytes());
    for p in &px.data {
        for c in p {
            buf.extend_from_slice(&c.to_le_bytes());
        }
    }
    std::fs::write(out, &buf).unwrap();
    println!("planes {w}x{h} -> {out} ({} bytes)", buf.len());
}

fn mean_abs(
    bgra: &[u8],
    w: usize,
    h: usize,
    art: &image::RgbImage,
    ox: i32,
    oy: i32,
) -> f64 {
    let (aw, ah) = (art.width() as i64, art.height() as i64);
    let x0 = ox.max(0) as i64;
    let y0 = oy.max(0) as i64;
    let x1 = (w as i64 + ox as i64).min(aw);
    let y1 = (h as i64 + oy as i64).min(ah);
    if x1 - x0 < 100 || y1 - y0 < 100 {
        return f64::INFINITY;
    }
    let mut sum = 0f64;
    let mut n = 0u64;
    let mut y = y0 + 3;
    while y < y1 {
        let ay = (y - oy as i64) as usize;
        let mut x = x0 + 3;
        while x < x1 {
            let ax = (x - ox as i64) as usize;
            let o = (ay * w + ax) * 4;
            let p = art.get_pixel(x as u32, y as u32);
            sum += (bgra[o] as f64 - p[2] as f64).abs()
                + (bgra[o + 1] as f64 - p[1] as f64).abs()
                + (bgra[o + 2] as f64 - p[0] as f64).abs();
            n += 3;
            x += 4;
        }
        y += 4;
    }
    sum / n as f64
}

fn cmp(path: &str, tif: &str, out: &str) {
    let (w, h, bgra) = rawdev::develop_bgra(path).expect("develop");
    let (w, h) = (w as usize, h as usize);
    let art = image::open(tif).expect("tif open").to_rgb8();
    let (aw, ah) = (art.width() as i64, art.height() as i64);
    println!("ours {w}x{h}  art {aw}x{ah}");

    let mut best = (0i32, 0i32, f64::INFINITY);
    for oy in -12i32..=12 {
        for ox in -12i32..=12 {
            let m = mean_abs(&bgra, w, h, &art, ox, oy);
            if m < best.2 {
                best = (ox, oy, m);
            }
        }
    }
    let (ox, oy, _) = best;
    println!("best shift: ours({w}x{h}) += ({ox},{oy}) -> art");

    // 重叠区
    let x0 = ox.max(0) as i64;
    let y0 = oy.max(0) as i64;
    let x1 = (w as i64 + ox as i64).min(aw);
    let y1 = (h as i64 + oy as i64).min(ah);
    let (ow, oh) = ((x1 - x0) as usize, (y1 - y0) as usize);
    println!("overlap {ow}x{oh}");

    // 分通道直方图 |Δ| + 带符号均值
    let mut hist = [[0u64; 256]; 3];
    let mut sum = [0f64; 3];
    let mut n = 0u64;
    // 亮度分档（按 ART 亮度）：<32,32-64,64-128,128-192,>=192
    let mut band_sum = [[0f64; 3]; 5];
    let mut band_n = [0u64; 5];
    // 16×16 块平均 |Δ|（RGB 平均）
    let mut blk = vec![0f64; 16 * 16];
    let mut blk_n = vec![0u64; 16 * 16];
    // 热图：|Δ|*8 灰度
    let mut heat = vec![0u8; ow * oh];
    for yy in 0..oh {
        let ay = (y0 + yy as i64 - oy as i64) as usize;
        let gy = yy * 16 / oh;
        for xx in 0..ow {
            let ax = (x0 + xx as i64 - ox as i64) as usize;
            let o = (ay * w + ax) * 4;
            let p = art.get_pixel(ax as u32, ay as u32);
            let d = [
                bgra[o + 2] as f64 - p[0] as f64,
                bgra[o + 1] as f64 - p[1] as f64,
                bgra[o] as f64 - p[2] as f64,
            ];
            let gx = xx * 16 / ow;
            let bi = gy * 16 + gx;
            for c in 0..3 {
                hist[c][d[c].abs().min(255.0) as usize] += 1;
                sum[c] += d[c];
                band_sum[band(art_luma(p))][c] += d[c].abs();
                blk[bi] += d[c].abs();
            }
            blk_n[bi] += 3;
            band_n[band(art_luma(p))] += 1;
            let a = (d[0].abs() + d[1].abs() + d[2].abs()) / 3.0;
            heat[yy * ow + xx] = (a * 8.0).min(255.0) as u8;
            n += 1;
        }
    }
    let names = ["R", "G", "B"];
    for c in 0..3 {
        let total: u64 = hist[c].iter().sum();
        let q = |frac: f64| -> usize {
            let t = (total as f64 * frac) as u64;
            let mut acc = 0;
            for (v, cnt) in hist[c].iter().enumerate() {
                acc += cnt;
                if acc >= t {
                    return v;
                }
            }
            255
        };
        let m = sum[c] / total as f64;
        println!(
            "{name}: signed_mean={m:+.2}  |d| p50={} p95={} p99={} max={}",
            q(0.50),
            q(0.95),
            q(0.99),
            hist[c].iter().rposition(|v| *v > 0).unwrap_or(0),
            name = names[c]
        );
    }
    let bands = ["<32", "32-64", "64-128", "128-192", ">=192"];
    for i in 0..5 {
        if band_n[i] == 0 {
            continue;
        }
        println!(
            "luma {:<8} n={:<9} mean|d| R={:.2} G={:.2} B={:.2}",
            bands[i],
            band_n[i],
            band_sum[i][0] / band_n[i] as f64,
            band_sum[i][1] / band_n[i] as f64,
            band_sum[i][2] / band_n[i] as f64
        );
    }
    println!("block mean|d| grid (16x16):");
    for gy in 0..16 {
        let mut line = String::new();
        for gx in 0..16 {
            let v = blk[gy * 16 + gx] / blk_n[gy * 16 + gx].max(1) as f64;
            line.push_str(&format!("{v:5.1}"));
        }
        println!("{line}");
    }
    image::GrayImage::from_raw(ow as u32, oh as u32, heat)
        .unwrap()
        .save(out)
        .unwrap();
    println!("heatmap (|d|*8) -> {out}");

    // 顺带存两侧重叠区 PNG（供离线块级分析）
    let mut ours_rgba = Vec::with_capacity(ow * oh * 3);
    let mut art_rgb = Vec::with_capacity(ow * oh * 3);
    for yy in 0..oh {
        let ay = (y0 + yy as i64 - oy as i64) as usize;
        for xx in 0..ow {
            let ax = (x0 + xx as i64 - ox as i64) as usize;
            let si = (ay * w + ax) * 4;
            ours_rgba.extend_from_slice(&[bgra[si + 2], bgra[si + 1], bgra[si]]);
            let p = art.get_pixel(ax as u32, ay as u32);
            art_rgb.extend_from_slice(&[p[0], p[1], p[2]]);
        }
    }
    let base = out.trim_end_matches(".png");
    image::RgbImage::from_raw(ow as u32, oh as u32, ours_rgba)
        .unwrap()
        .save(format!("{base}.ours.png"))
        .unwrap();
    image::RgbImage::from_raw(ow as u32, oh as u32, art_rgb)
        .unwrap()
        .save(format!("{base}.art.png"))
        .unwrap();
    println!("sides -> {base}.{{ours,art}}.png");

    // 16x16 块有符号差图：d*4+128，放大 4 倍；并打印差最大的块
    let (x0i, y0i) = (x0 as usize, y0 as usize);
    let bw = ow / 16;
    let bh = oh / 16;
    let mut sig = vec![0u8; bw * bh * 3];
    let mut worst: Vec<(f64, usize, usize, [f64; 3])> = Vec::new();
    for by in 0..bh {
        for bx in 0..bw {
            let mut a = [0f64; 3];
            let mut o = [0f64; 3];
            for yy in 0..16 {
                let ay = by * 16 + yy;
                for xx in 0..16 {
                    let ax = bx * 16 + xx;
                    let si = ((y0i + ay - oy as usize) * w + (x0i + ax - ox as usize)) * 4;
                    let p = art.get_pixel(ax as u32, ay as u32);
                    o[0] += bgra[si + 2] as f64;
                    o[1] += bgra[si + 1] as f64;
                    o[2] += bgra[si] as f64;
                    a[0] += p[0] as f64;
                    a[1] += p[1] as f64;
                    a[2] += p[2] as f64;
                }
            }
            let mut d3 = [0f64; 3];
            for c in 0..3 {
                d3[c] = (o[c] - a[c]) / 256.0;
                sig[(by * bw + bx) * 3 + c] = (d3[c] * 4.0 + 128.0).clamp(0.0, 255.0) as u8;
            }
            let mag = (d3[0].abs() + d3[1].abs() + d3[2].abs()) / 3.0;
            worst.push((mag, bx * 16, by * 16, d3));
        }
    }
    worst.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
    for w_ in worst.iter().take(5) {
        println!(
            "worst block @({},{}) |d|={:.1}  dR={:+.1} dG={:+.1} dB={:+.1}",
            w_.1, w_.2, w_.0, w_.3[0], w_.3[1], w_.3[2]
        );
    }
    let (sw, sh) = (bw * 4, bh * 4);
    let mut big = vec![0u8; sw * sh * 3];
    for y in 0..sh {
        for x in 0..sw {
            let si = ((y / 4) * bw + x / 4) * 3;
            let di = (y * sw + x) * 3;
            big[di..di + 3].copy_from_slice(&sig[si..si + 3]);
        }
    }
    image::RgbImage::from_raw(sw as u32, sh as u32, big)
        .unwrap()
        .save(format!("{base}.sig16.png"))
        .unwrap();
    println!("signed 16x16 -> {base}.sig16.png");

    // 块平均后比：抹掉高频（纹理/噪声/亚像素错位），只看色调亮度差
    for &bs in &[4usize, 16] {
        let bw = ow / bs;
        let bh = oh / bs;
        let mut hist = vec![[0u64; 512]; 3];
        let mut ssum = [0f64; 3];
        for by in 0..bh {
            for bx in 0..bw {
                let mut a = [0f64; 3];
                let mut o = [0f64; 3];
                for yy in 0..bs {
                    let ay = by * bs + yy;
                    for xx in 0..bs {
                        let ax = bx * bs + xx;
                        let si = ((y0i + ay - oy as usize) * w + (x0i + ax - ox as usize)) * 4;
                        let p = art.get_pixel(ax as u32, ay as u32);
                        o[0] += bgra[si + 2] as f64;
                        o[1] += bgra[si + 1] as f64;
                        o[2] += bgra[si] as f64;
                        a[0] += p[0] as f64;
                        a[1] += p[1] as f64;
                        a[2] += p[2] as f64;
                    }
                }
                let n_inv = 1.0 / (bs * bs) as f64;
                for c in 0..3 {
                    let d = (o[c] - a[c]) * n_inv;
                    ssum[c] += d;
                    hist[c][(d + 256.0).clamp(0.0, 511.0) as usize] += 1;
                }
            }
        }
        let n = (bw * bh).max(1);
        let names = ["R", "G", "B"];
        for c in 0..3 {
            let mut acc = 0u64;
            let mut p50 = 0f64;
            let mut p95 = 0f64;
            let half = (n / 2) as u64;
            let hi = (n * 95 / 100) as u64;
            for (i, cnt) in hist[c].iter().enumerate() {
                acc += cnt;
                if acc >= half && p50 == 0.0 {
                    p50 = i as f64 - 256.0;
                }
                if acc >= hi {
                    p95 = i as f64 - 256.0;
                    break;
                }
            }
            // 用绝对值重扫 p95|d|
            let mut acc = 0u64;
            let mut ap50 = 0f64;
            let mut ap95 = 0f64;
            for i in 0..256usize {
                acc += hist[c][256 + i] + hist[c][256 - i];
                if acc >= half && ap50 == 0.0 {
                    ap50 = i as f64;
                }
                if acc >= hi {
                    ap95 = i as f64;
                    break;
                }
            }
            println!(
                "avg{bs}x{bs} {name}: signed={:+.2} |d| p50={ap50:.2} p95={ap95:.2}",
                ssum[c] / n as f64,
                name = names[c]
            );
            let _ = (p50, p95);
        }
    }
}

fn art_luma(p: &image::Rgb<u8>) -> f64 {
    0.2126 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[2] as f64
}

fn band(l: f64) -> usize {
    if l < 32.0 {
        0
    } else if l < 64.0 {
        1
    } else if l < 128.0 {
        2
    } else if l < 192.0 {
        3
    } else {
        4
    }
}
