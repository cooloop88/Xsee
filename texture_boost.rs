//! ART iptextureboost.cc + guidedfilter.cc 的标量路径移植。
//!
//! 只搬 high_detail=false、无 rescale 的常见口径（detailThreshold 小、strength
//! 常规）：guidedFilter(mid,mid,radius,eps) 两遍 + 结果融合。作用于亮度 L 平面
//! （0..1），与 art_stages 的 with_lab_planes 对接。SIMD/OpenMP 分支去掉，
//! 用 rayon 按行并行。

use rayon::prelude::*;

/// 可分离 box filter 均值（半径 rad，边界钳制），对应 guidedfilter.cc::box_mean。
/// 中间结果用 f64 累加，每趟只舍入一次（与 ART 的注释口径一致）。
fn box_mean(src: &[f32], w: usize, h: usize, rad: i32) -> Vec<f32> {
    let n = w * h;
    if rad <= 0 { return src.to_vec(); }
    let r = rad as usize;
    let mut tmp = vec![0f32; n];
    // 横趟（按源行并行）
    tmp.par_chunks_mut(w).zip(src.par_chunks(w)).for_each(|(dst, row)| {
        let mut acc = 0.0f64;
        for x in 0..=r.min(w - 1) { acc += row[x] as f64; }
        for x in 0..w {
            let lo = x.saturating_sub(r);
            let hi = (x + r).min(w - 1);
            dst[x] = (acc / (hi - lo + 1) as f64) as f32;
            if x + r + 1 < w { acc += row[x + r + 1] as f64; }
            if x >= r { acc -= row[x - r] as f64; }
        }
    });
    // 纵趟（按目标列滚动，单线程按列，避免转置开销）
    let mut out = vec![0f32; n];
    for x in 0..w {
        let mut acc = 0.0f64;
        for y in 0..=r.min(h - 1) { acc += tmp[y * w + x] as f64; }
        for y in 0..h {
            let lo = y.saturating_sub(r);
            let hi = (y + r).min(h - 1);
            out[y * w + x] = (acc / (hi - lo + 1) as f64) as f32;
            if y + r + 1 < h { acc += tmp[(y + r + 1) * w + x] as f64; }
            if y >= r { acc -= tmp[(y - r) * w + x] as f64; }
        }
    }
    out
}

/// 引导滤波：I=guide, p=src（此处 I==p），返回 dst。对应 ART guidedFilter Algorithm 2。
fn guided_filter(ip: &[f32], w: usize, h: usize, r: i32, eps: f32) -> Vec<f32> {
    let n = w * h;
    if n == 0 { return Vec::new(); }
    let mean_i = box_mean(ip, w, h, r);
    let mean_p = mean_i.clone(); // I==p
    let mut ii = vec![0f32; n];
    let mut ip2 = vec![0f32; n];
    for k in 0..n { ii[k] = ip[k] * ip[k]; ip2[k] = ip[k] * ip[k]; }
    let mean_ii = box_mean(&ii, w, h, r);
    let mean_ip = box_mean(&ip2, w, h, r);
    let var_i: Vec<f32> = (0..n).map(|k| (mean_ii[k] - mean_i[k] * mean_i[k]).max(0.0)).collect();
    let cov_ip: Vec<f32> = (0..n).map(|k| mean_ip[k] - mean_i[k] * mean_p[k]).collect();
    let a: Vec<f32> = (0..n).map(|k| cov_ip[k] / (var_i[k] + eps)).collect();
    let b: Vec<f32> = (0..n).map(|k| mean_p[k] - a[k] * mean_i[k]).collect();
    let mean_a = box_mean(&a, w, h, r);
    let mean_b = box_mean(&b, w, h, r);
    (0..n).map(|k| mean_a[k] * ip[k] + mean_b[k]).collect()
}

/// ART iptextureboost.cc::texture_boost 的标量路径（high_detail=false）。
/// `y` 是 0..1 的亮度平面（L/65535），就地更新。
pub fn texture_boost(y: &mut [f32], w: usize, h: usize,
                     strength: f32, detail_threshold: f32, iterations: i32) {
    let n = w * h;
    if n == 0 || detail_threshold <= 0.0 || strength == 0.0 { return; }
    let full_radius = detail_threshold * 3.5f32;
    let radius = (full_radius + 0.5f32).max(1.0) as i32;
    let eps = 0.001f32;
    let s = if strength >= 0.0 {
        (strength / 2.0f32).powf(0.3f32) * 2.0f32
    } else { strength };
    let strength1 = if s >= 0.0 { 1.0f32 + s } else { 1.0f32 / (1.0f32 - s) };
    let strength2 = if s >= 0.0 { 1.0f32 + s / 4.0f32 } else { 1.0f32 / (1.0f32 - s / 2.0f32) };
    // LIM 到 [1e-5, 32]，同时记最小值（对应 ART 的 minval）。
    let lo = 1e-5f32;
    let hi = 32.0f32;
    let mut minval = f32::INFINITY;
    let mut mid = vec![0f32; n];
    for k in 0..n {
        let v = y[k].clamp(lo, hi);
        mid[k] = v;
        minval = minval.min(y[k]);
    }
    let iters = iterations.clamp(1, 10).max(1);
    for i in 0..iters {
        let blend = 1.0f32 / 2.0f32.powi(i);
        let m = guided_filter(&mid, w, h, radius, eps);
        mid = m;
        let base = guided_filter(&mid, w, h, radius * 4, eps / 10.0f32);
        for k in 0..n {
            let d = (y[k] - mid[k]) * strength1;
            let d2 = (mid[k] - base[k]) * strength2;
            let newv = (base[k] + d + d2).max(minval);
            y[k] = newv * blend + y[k] * (1.0f32 - blend);
        }
    }
}
