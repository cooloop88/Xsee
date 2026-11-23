//! ART perspectivecorrection.cc / ashift_dt.c 的 homography 单应移植。
//!
//! 按 angle/vertical/horizontal/shear/focalLength 构造正/逆 3x3 单应矩阵，
//! 对 0..1 交错 RGB 做逆映射双线性重采样。用于右栏编辑链的透视校正预览。
//! 齐次坐标约定与 ashift_dt.c 一致（先交换 x/y，末尾换回）。

use std::f64::consts::PI;

#[inline]
fn clamp(v: f64, lo: f64, hi: f64) -> f64 { v.max(lo).min(hi) }

/// 3x3 行主序乘：c = a*b。
fn mul3(a: &[f64; 9], b: &[f64; 9]) -> [f64; 9] {
    let mut c = [0.0f64; 9];
    for i in 0..3 {
        for j in 0..3 {
            let mut s = 0.0;
            for k in 0..3 { s += a[i * 3 + k] * b[k * 3 + j]; }
            c[i * 3 + j] = s;
        }
    }
    c
}

/// 3x3 求逆，失败返回 None。
fn inv3(m: &[f64; 9]) -> Option<[f64; 9]> {
    let det = m[0] * (m[4] * m[8] - m[5] * m[7])
            - m[1] * (m[3] * m[8] - m[5] * m[6])
            + m[2] * (m[3] * m[7] - m[4] * m[6]);
    if det.abs() < 1e-10 { return None; }
    let d = 1.0 / det;
    Some([
        (m[4] * m[8] - m[5] * m[7]) * d,
        (m[2] * m[7] - m[1] * m[8]) * d,
        (m[1] * m[5] - m[2] * m[4]) * d,
        (m[5] * m[6] - m[3] * m[8]) * d,
        (m[0] * m[8] - m[2] * m[6]) * d,
        (m[2] * m[3] - m[0] * m[5]) * d,
        (m[3] * m[7] - m[4] * m[6]) * d,
        (m[1] * m[6] - m[0] * m[7]) * d,
        (m[0] * m[4] - m[1] * m[3]) * d,
    ])
}

/// 对应 ashift_dt.c:664 homography，dir=前向（应用到图像）。
/// angle 度、vertical/horizontal/shear 均为百分比、focal 焦距(mm)、aspect 裁切系数。
fn homography(w: usize, h: usize, angle: f64, shift_v: f64, shift_h: f64,
              shear: f64, focal: f64, aspect: f64) -> Option<[f64; 9]> {
    let u = w as f64;
    let v = h as f64;
    let phi = PI * angle / 180.0;
    let (cosi, sini) = (phi.cos(), phi.sin());
    let ascale = aspect.max(0.01).sqrt();
    let f_global = focal.max(1.0);
    let exppa_v = shift_v.exp();
    let fdb_v = f_global / (14.4 + (v / u - 1.0) * 7.2);
    let rad_v = fdb_v * (exppa_v - 1.0) / (exppa_v + 1.0);
    let alpha_v = clamp(rad_v.atan(), -1.5, 1.5);
    let rt_v = (0.5 * alpha_v).sin();
    let r_v = (1.0f64).max(2.0 * (1.0 - 1.0) * rt_v * rt_v + 1.0); // orthocorr=0
    let exppa_h = shift_h.exp();
    let fdb_h = f_global / (14.4 + (u / v - 1.0) * 7.2);
    let rad_h = fdb_h * (exppa_h - 1.0) / (exppa_h + 1.0);
    let alpha_h = clamp(rad_h.atan(), -1.5, 1.5);
    let rt_h = (0.5 * alpha_h).sin();
    let r_h = (1.0f64).max(2.0 * (1.0 - 1.0) * rt_h * rt_h + 1.0);
    let _ = (r_v, r_h); // orthocorr=0 时这两个矩阵为近单位，保留以对应原算法结构

    // Step1: 交换 x/y
    let flip = [0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];
    // Step2: 绕中心旋转
    let rot = [
        cosi, -sini, -0.5 * v * cosi + 0.5 * u * sini + 0.5 * v,
        sini,  cosi, -0.5 * v * sini - 0.5 * u * cosi + 0.5 * u,
        0.0,   0.0,   1.0,
    ];
    let mut m = mul3(&rot, &flip);
    // Step3: 剪切
    let shear_m = [1.0, shear, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
    m = mul3(&shear_m, &m);
    // Step4: 垂直方向梯形（透视）
    let vert = [
        1.0, 0.0, 0.0,
        0.0, 1.0, 0.0,
        0.0, rad_v / fdb_v.max(1.0), 1.0,
    ];
    m = mul3(&vert, &m);
    // Step5: 水平方向梯形
    let hori = [
        1.0, 0.0, 0.0,
        0.0, 1.0, 0.0,
        rad_h / fdb_h.max(1.0), 0.0, 1.0,
    ];
    m = mul3(&hori, &m);
    // Step6: 长宽比缩放
    let ar = [ascale, 0.0, 0.0, 0.0, 1.0 / ascale, 0.0, 0.0, 0.0, 1.0];
    m = mul3(&ar, &m);
    // Step7: 居中
    let center = [
        1.0, 0.0, -0.5 * u,
        0.0, 1.0, -0.5 * v,
        0.0, 0.0, 1.0,
    ];
    m = mul3(&center, &m);
    // Step8: 换回 x/y
    m = mul3(&flip, &m);
    Some(m)
}

/// 双线性采样交错 RGB。
fn sample_bilinear(src: &[f32], w: usize, h: usize, x: f64, y: f64) -> [f32; 3] {
    let x0 = x.floor() as i64;
    let y0 = y.floor() as i64;
    let fx = x - x0 as f64;
    let fy = y - y0 as f64;
    let mut acc = [0.0f32; 3];
    for dy in 0..=1i64 {
        for dx in 0..=1i64 {
            let sx = x0 + dx;
            let sy = y0 + dy;
            if sx < 0 || sy < 0 || sx >= w as i64 || sy >= h as i64 { continue; }
            let wt = (if dx == 0 { 1.0 - fx } else { fx })
                   * (if dy == 0 { 1.0 - fy } else { fy });
            let k = ((sy as usize) * w + sx as usize) * 3;
            for c in 0..3 { acc[c] += src[k + c] * wt as f32; }
        }
    }
    acc
}

/// 对 0..1 交错 RGB 施加透视校正（逆映射）。
pub fn apply_perspective(ws: &mut [f32], w: usize, h: usize,
                         angle: f64, vertical: f64, horizontal: f64,
                         shear: f64, focal: f64, aspect: f64) {
    let n = w.saturating_mul(h);
    if w == 0 || h == 0 || ws.len() < n * 3 { return; }
    // 全默认（无透视）跳过。
    if angle.abs() < 1e-6 && vertical.abs() < 1e-6
        && horizontal.abs() < 1e-6 && shear.abs() < 1e-6 { return; }
    let Some(m) = homography(w, h, angle, vertical / 100.0, -horizontal / 100.0,
                             shear / 100.0, focal, aspect) else { return };
    let Some(inv) = inv3(&m) else { return; };
    let out = ws.to_vec();
    use rayon::prelude::*;
    // 逆映射行间独立，rayon 按行并行
    ws.par_chunks_mut(w * 3).enumerate().for_each(|(y, row)| {
        for x in 0..w {
            // 逆映射：目标 (x,y) → 源坐标
            let sx = inv[0] * x as f64 + inv[1] * y as f64 + inv[2];
            let sy = inv[3] * x as f64 + inv[4] * y as f64 + inv[5];
            let sw = inv[6] * x as f64 + inv[7] * y as f64 + inv[8];
            if sw.abs() < 1e-9 { continue; }
            let (ux, uy) = (sx / sw, sy / sw);
            if ux < 0.0 || uy < 0.0 || ux >= w as f64 || uy >= h as f64 { continue; }
            let px = sample_bilinear(&out, w, h, ux, uy);
            let k = x * 3;
            row[k] = px[0]; row[k + 1] = px[1]; row[k + 2] = px[2];
        }
    });
}
