//! tbcheck —— 单独验证 TextureBoost（纹理强化）是否真的产生效果，以及是否还在
//! 制造「漩涡式」全局纹样（2026-11-26 连续两次回归都出在这里）。
//!
//! 做法：同一条 GPU 链跑两遍，唯一差别是有没有 TextureBoost：
//!   before = [ToLinear, ToDisplay]
//!   after  = [ToLinear, TextureBoost, ToDisplay]
//! 然后给出三个量：
//!   mean|Δ|   —— 平均每通道变化量（8bit 级）。接近 0 就是「调了没变化」。
//!   p99|Δ|    —— 尾部变化量，漩涡会把它顶到几十。
//!   HF 比     —— 高频能量 after/before。合理的纹理增强是 1.5~5；
//!                几十上百说明细噪点被当信号放大（典型漩涡前兆）。
//! 同时把两张图存成 PNG，供肉眼比对。
//!
//! 用法:
//!   tbcheck --synth 1600 1000 [strength]     合成图（渐变 + 细噪 + 硬边）
//!   tbcheck <图片路径> [strength]            真实图（超过 4000 宽会裁中心块）
#![allow(unsafe_op_in_unsafe_fn)]

use xsee_host::gpu_session::Op;

fn hash_u32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(2146121005);
    x ^= x >> 15;
    x = x.wrapping_mul(2221713035);
    x ^= x >> 16;
    x
}

fn synth(w: u32, h: u32) -> image::RgbaImage {
    image::RgbaImage::from_fn(w, h, |x, y| {
        let fx = x as f32 / w as f32;
        let fy = y as f32 / h as f32;
        // 平滑渐变当「天空」：漩涡在这上面最显眼
        let mut v = 40.0 + 150.0 * fy + 35.0 * (fx * 6.0).sin();
        // 几道硬边，代表真实场景的结构
        if (fx * 9.0).fract() < 0.02 || (fy * 7.0).fract() < 0.02 {
            v -= 45.0;
        }
        // 细噪点：纹理增强应该提起它，而不是把它连成花纹
        let n = (hash_u32(x.wrapping_mul(1973) ^ y.wrapping_mul(9277)) & 255) as f32;
        v += (n - 128.0) * 0.09;
        let c = v.clamp(0.0, 255.0) as u8;
        image::Rgba([c, c, c, 255])
    })
}

fn rgba_to_bgra(p: &[u8]) -> Vec<u8> {
    let mut v = p.to_vec();
    for px in v.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    v
}

fn bgra_to_rgba(p: &[u8]) -> Vec<u8> {
    rgba_to_bgra(p)
}

/// 高频能量：每个像素与 3×3 均值的差的绝对值均值（只看 luma）。
fn hf_energy(px: &[u8], w: u32, h: u32) -> f64 {
    let w = w as usize;
    let h = h as usize;
    let mut sum = 0.0f64;
    let mut n = 0usize;
    for y in 1..h.saturating_sub(1) {
        for x in 1..w.saturating_sub(1) {
            let mut acc = 0.0f64;
            for dy in 0..3 {
                for dx in 0..3 {
                    let i = ((y + dy - 1) * w + (x + dx - 1)) * 4;
                    let l = 0.114 * px[i] as f64 + 0.587 * px[i + 1] as f64 + 0.299 * px[i + 2] as f64;
                    acc += l;
                }
            }
            let i = (y * w + x) * 4;
            let l = 0.114 * px[i] as f64 + 0.587 * px[i + 1] as f64 + 0.299 * px[i + 2] as f64;
            sum += (l - acc / 9.0).abs();
            n += 1;
        }
    }
    if n == 0 { 0.0 } else { sum / n as f64 }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let Some(first) = a.first() else {
        eprintln!("用法: tbcheck --synth <宽> <高> [strength]   或   tbcheck <图片> [strength]");
        return;
    };
    unsafe { std::env::set_var("XSEE_GPU_DISP", "1") };

    let (img, strength) = if first == "--synth" {
        let w: u32 = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(1600);
        let h: u32 = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(1000);
        let s: f32 = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(50.0);
        (synth(w, h), s)
    } else {
        let s: f32 = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(50.0);
        let src = image::open(first).expect("decode failed").to_rgba8();
        // 太大就裁中心一块：纹理是否生效与整图尺寸无关，快一点更省事。
        let (sw, sh) = (src.width(), src.height());
        let cw = sw.min(2400);
        let ch = sh.min(1600);
        let img = image::imageops::crop_imm(&src, (sw - cw) / 2, (sh - ch) / 2, cw, ch).to_image();
        (img, s)
    };
    let (w, h) = (img.width(), img.height());
    println!("img {w}x{h} strength={strength} detail=0.2 iterations=1");

    let bgra = rgba_to_bgra(img.as_raw());

    let t0 = std::time::Instant::now();
    let before = match xsee_host::gpu_session::run(&bgra, w, h, &[Op::ToLinear, Op::ToDisplay]) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("before FAIL: {e}");
            return;
        }
    };
    let t_before = t0.elapsed().as_millis();

    let ops = [
        Op::ToLinear,
        Op::TextureBoost { strength, detail: 0.2, iterations: 1 },
        Op::ToDisplay,
    ];
    let t1 = std::time::Instant::now();
    let after = match xsee_host::gpu_session::run(&bgra, w, h, &ops) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("after FAIL: {e}");
            return;
        }
    };
    let t_after = t1.elapsed().as_millis();
    // 第二遍是稳态：第一遍含 PSO 编译，别拿它当拖动时的帧耗时。
    let tw = std::time::Instant::now();
    let warm = xsee_host::gpu_session::run(&bgra, w, h, &ops);
    let t_warm = tw.elapsed().as_millis();
    println!(
        "run before={t_before}ms after={t_after}ms warm={t_warm}ms ok={}",
        warm.is_ok()
    );

    let before_rgba = bgra_to_rgba(&before);
    let after_rgba = bgra_to_rgba(&after);

    // ── 差值统计 ──
    let mut sum = 0.0f64;
    let mut hist = [0u32; 256];
    let mut maxd = 0i32;
    let n = (w as usize) * (h as usize);
    for i in 0..n {
        let o = i * 4;
        for c in 0..3 {
            let d = (after_rgba[o + c] as i32 - before_rgba[o + c] as i32).abs();
            sum += d as f64;
            hist[d.min(255) as usize] += 1;
            if d > maxd {
                maxd = d;
            }
        }
    }
    let total = (n * 3) as f64;
    let mean = sum / total;
    let mut acc = 0u32;
    let mut p99 = 0usize;
    let target = (total * 0.01) as u32;
    // 从高位往下累计到 1%，才是 p99（从低位累计是 p1，之前写反了）。
    for d in (0..256).rev() {
        acc += hist[d];
        if acc >= target {
            p99 = d;
            break;
        }
    }

    let hf0 = hf_energy(&before_rgba, w, h);
    let hf1 = hf_energy(&after_rgba, w, h);

    println!("mean|d|={mean:.2} (8bit 级)  p99|d|={p99}  max|d|={maxd}");
    println!("HF before={hf0:.2} after={hf1:.2} ratio={:.2}", if hf0 > 0.0 { hf1 / hf0 } else { 0.0 });

    let verdict = if mean < 0.2 {
        "无效：几乎没有任何变化（mid≡L 那类 bug）"
    } else if hf0 > 0.0 && hf1 / hf0 > 12.0 {
        "异常：高频暴涨，疑似漩涡"
    } else {
        "有效：纹理已起作用，增强倍数在合理区间"
    };
    println!("判定: {verdict}");

    let dir = std::env::temp_dir().join("tbcheck");
    let _ = std::fs::create_dir_all(&dir);
    let p0 = dir.join("before.png");
    let p1 = dir.join("after.png");
    if let Some(b) = image::RgbaImage::from_raw(w, h, before_rgba) {
        let _ = b.save(&p0);
    }
    if let Some(b) = image::RgbaImage::from_raw(w, h, after_rgba) {
        let _ = b.save(&p1);
    }
    println!("before -> {}", p0.display());
    println!("after  -> {}", p1.display());
}
