//! ART iptransform.cc 变换类纯几何算子：失真校正 / CA 校正 / 暗角校正。
//!
//! 口径与 perspective.rs 一致：对 0..1 交错 RGB 做逆映射双线性重采样；
//! 暗角校正（Vignetting）是纯逐像素系数乘，不需要重采样。坐标约定取
//! transformGeneral：中心 (w/2−0.5, h/2−0.5)，maxRadius = sqrt(w²+h²)/2。

#[inline]
fn sample1(src: &[f32], w: usize, h: usize, ch: usize, x: f64, y: f64) -> f32 {
    let x0 = x.floor() as i64;
    let y0 = y.floor() as i64;
    let fx = x - x0 as f64;
    let fy = y - y0 as f64;
    let mut acc = 0.0f32;
    for dy in 0..=1i64 {
        for dx in 0..=1i64 {
            let sx = x0 + dx;
            let sy = y0 + dy;
            if sx < 0 || sy < 0 || sx >= w as i64 || sy >= h as i64 {
                continue;
            }
            let wt = (if dx == 0 { 1.0 - fx } else { fx })
                * (if dy == 0 { 1.0 - fy } else { fy });
            acc += src[((sy as usize) * w + sx as usize) * 3 + ch] * wt as f32;
        }
    }
    acc
}

/// 失真 + CA 校正，单趟逆映射（iptransform.cc transformGeneral:1236-1255）：
/// `r = |(x−cx, y−cy)| / maxRadius`，`s = 1 − amount + amount·r`；
/// CA 每通道在 `s + chDist[c]` 处采样（chDist[0]=red、chDist[2]=blue、绿不动）。
/// amount=0 且红蓝都为 0 时是恒等，直接返回。
pub fn apply_distortion_ca(ws: &mut [f32], w: usize, h: usize,
                           amount: f64, ca_red: f64, ca_blue: f64) {
    let n = w.saturating_mul(h);
    if w == 0 || h == 0 || ws.len() < n * 3 {
        return;
    }
    if amount.abs() < 1e-15 && ca_red.abs() < 1e-15 && ca_blue.abs() < 1e-15 {
        return;
    }
    let (w2, h2) = (w as f64 / 2.0 - 0.5, h as f64 / 2.0 - 0.5);
    let max_radius = ((w * w + h * h) as f64).sqrt() / 2.0;
    let ch_dist = [ca_red, 0.0, ca_blue];
    let out = ws.to_vec();
    use rayon::prelude::*;
    // 逆映射行间独立，rayon 按行并行
    ws.par_chunks_mut(w * 3).enumerate().for_each(|(y, row)| {
        let yc = y as f64 - h2;
        for x in 0..w {
            let xc = x as f64 - w2;
            let r = (xc * xc + yc * yc).sqrt() / max_radius;
            let s = 1.0 - amount + amount * r;
            let k = x * 3;
            for c in 0..3usize {
                let sc = s + ch_dist[c];
                let (sx, sy) = (sc * xc + w2, sc * yc + h2);
                if sx < 0.0 || sy < 0.0 || sx >= w as f64 || sy >= h as f64 {
                    continue; // 出界保持原值（ART 里无效像素填 0，预览链保持原值更稳）
                }
                row[k + c] = sample1(&out, w, h, c, sx, sy);
            }
        }
    });
}

/// 暗角校正：calcVignettingParams（iptransform.cc:707-721）+ transformPreview
/// （:1099-1129）的逐像素系数。amount>0 = 校正（边角按 v 提亮），
/// amount<0 = 反向加暗（factor 取倒数）。radius 0..100、strength 1..100、
/// centerX/Y −100..100（百分比，中心偏移 = px·w/100）。
pub fn apply_vignetting_correction(ws: &mut [f32], w: usize, h: usize,
                                   amount: f64, radius: f64, strength: f64,
                                   center_x: f64, center_y: f64) {
    let n = w.saturating_mul(h);
    if w == 0 || h == 0 || ws.len() < n * 3 || amount == 0.0 {
        return;
    }
    let max_radius = ((w * w + h * h) as f64).sqrt() / 2.0;
    let vig_w2 = w as f64 / 2.0 - 0.5 + (center_x / 100.0) * w as f64;
    let vig_h2 = h as f64 / 2.0 - 0.5 + (center_y / 100.0) * h as f64;
    let v = 1.0 + strength * amount.abs() * 3.0 / 400.0;
    let b = 1.0 + radius * 7.0 / 100.0;
    let mul = (1.0 - v) / b.tanh();
    let darkening = amount <= 0.0;
    use rayon::prelude::*;
    // 纯逐像素系数乘，行间独立
    ws.par_chunks_mut(w * 3).enumerate().for_each(|(y, row)| {
        let vig_y = y as f64 - vig_h2;
        for x in 0..w {
            let vig_x = x as f64 - vig_w2;
            let r = (vig_x * vig_x + vig_y * vig_y).sqrt();
            let t = mul * (b * (max_radius - r) / max_radius).tanh();
            let factor = if darkening {
                1.0 / (v + t).max(0.001)
            } else {
                v + t
            };
            let k = x * 3;
            row[k] *= factor as f32;
            row[k + 1] *= factor as f32;
            row[k + 2] *= factor as f32;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 失真 amount=0、CA=0：恒等。
    #[test]
    fn 失真零值恒等() {
        let mut ws = vec![0.5f32; 9];
        apply_distortion_ca(&mut ws, 3, 1, 0.0, 0.0, 0.0);
        assert!(ws.iter().all(|&v| v == 0.5));
    }

    /// 暗角校正 amount>0：边角应比中心亮（v>1 在角上）。中心点系数 ≈1。
    #[test]
    fn 暗角校正边角提亮() {
        let (w, h) = (31usize, 31usize);
        let mut ws = vec![0.5f32; w * h * 3];
        apply_vignetting_correction(&mut ws, w, h, 50.0, 50.0, 1.0, 0.0, 0.0);
        let mid = ((15 * w + 15) * 3) as usize;
        let corner = ((0 * w + 0) * 3) as usize;
        assert!(ws[corner] > ws[mid], "角 {} 应亮于中心 {}", ws[corner], ws[mid]);
    }

    /// amount<0：反向加暗，边角系数 <1。
    #[test]
    fn 暗角负值边角加暗() {
        let (w, h) = (31usize, 31usize);
        let mut ws = vec![0.5f32; w * h * 3];
        apply_vignetting_correction(&mut ws, w, h, -50.0, 50.0, 1.0, 0.0, 0.0);
        let mid = ((15 * w + 15) * 3) as usize;
        let corner = ((0 * w + 0) * 3) as usize;
        assert!(ws[corner] < ws[mid], "角 {} 应暗于中心 {}", ws[corner], ws[mid]);
    }
}
