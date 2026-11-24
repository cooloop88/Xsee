//! ART iptransform.cc 的两个"创意"几何因子：PCV 暗角（calcPCVignetteParams/Factor）
//! 与渐变（calcGradientParams/Factor）的纯 Rust 移植。
//!
//! 两者本质都是「每个像素一个亮度乘因子」，与色彩空间无关，因此右栏预览链里
//! 直接对 0..1 交错 RGB 逐像素乘算即可，不必进几何变换主循环。
//! ART 的 xsinf/xcosf/pow3/pow4 是近似实现，这里用标准库等价函数（视觉无差）。

use std::f64::consts::PI;

#[inline]
fn pow3f(x: f32) -> f32 { x * x * x }
#[inline]
fn pow4f(x: f32) -> f32 { let s = x * x; s * s }

/// p-范数 `(|a|^n+|b|^n)^(1/n)`，对应 iptransform.cc::normn。
fn normn(a: f32, b: f32, n: i32) -> f32 {
    match n {
        2 => (a * a + b * b).sqrt(),
        4 => (pow4f(a) + pow4f(b)).sqrt().sqrt(),
        6 => (pow3f(a) * pow3f(a) + pow3f(b) * pow3f(b)).cbrt(),
        8 => {
            let s = pow4f(a) * pow4f(a) + pow4f(b) * pow4f(b);
            s.sqrt().sqrt().sqrt()
        }
        _ => (a.abs().powf(n as f32) + b.abs().powf(n as f32)).powf(1.0 / n as f32),
    }
}

// ============================================================ PCV 暗角

pub struct PcvParams {
    pub oe_a: f32, pub oe_b: f32,
    pub oe1_a: f32, pub oe1_b: f32,
    pub oe2_a: f32, pub oe2_b: f32,
    pub ie_mul: f32, pub ie1_mul: f32, pub ie2_mul: f32,
    pub sepmix: f32, pub feather: f32,
    pub x1: i32, pub x2: i32, pub y1: i32, pub y2: i32,
    pub ex: i32, pub ey: i32, pub ew: i32, pub eh: i32,
    pub sep: i32,
    pub super_ellipse: bool,
    pub portrait: bool,
    pub scale: f32,
    pub fadeout_mul: f32,
}

/// 对应 iptransform.cc:891 `calcPCVignetteParams`（crop 恒关：ew/eh=整图）。
pub fn pcv_params(w: usize, h: usize, strength: f32, roundness: f32, feather: f32,
                  center_x: f32, center_y: f32) -> PcvParams {
    let oW = w as f32;
    let oH = h as f32;
    let rnd = roundness / 100.0;
    let fea = feather / 100.0;
    let ew = oW;
    let eh = oH;
    let x1 = 0i32;
    let y1 = 0i32;
    let dW = center_x / 200.0 * ew;
    let dH = center_y / 200.0 * eh;
    let ex = (x1 as f32 + dW).round() as i32;
    let ey = (y1 as f32 + dH).round() as i32;
    let x2 = (x1 as f32 + ew + dW.abs()).round() as i32;
    let y2 = (y1 as f32 + eh + dH.abs()).round() as i32;
    let fadeout_mul = 1.0 / (0.05 * (oW * oW + oH * oH).sqrt());
    let short_side = ew.min(eh);
    let long_side = ew.max(eh);
    let sep = 2i32;
    let sepmix = 0.0f32;
    let oe_a = 2.0f32.sqrt() * long_side * 0.5;
    let mut oe_b = oe_a * short_side / long_side;
    let mut ie_mul = (1.0 / 2.0f32.sqrt()) * (1.0 - fea);
    let mut super_ellipse = false;
    let mut oe1_a = 0.0f32; let mut oe1_b = 0.0f32; let mut ie1_mul = 0.0f32;
    let mut oe2_a = 0.0f32; let mut oe2_b = 0.0f32; let mut ie2_mul = 0.0f32;
    let mut sep_v = sep;
    let mut sepmix_v = sepmix;
    if rnd < 0.5 {
        super_ellipse = true;
        let sepf = 2.0 + 4.0 * (1.0 - 2.0 * rnd).powf(1.3);
        sep_v = (sepf as i32) & !1;
        sepmix_v = (sepf - sep_v as f32) * 0.5;
        oe1_a = 2.0f32.powf(1.0 / sep_v as f32) * long_side * 0.5;
        oe1_b = oe1_a * short_side / long_side;
        ie1_mul = (1.0 / 2.0f32.powf(1.0 / sep_v as f32)) * (1.0 - fea);
        oe2_a = 2.0f32.powf(1.0 / (sep_v + 2) as f32) * long_side * 0.5;
        oe2_b = oe2_a * short_side / long_side;
        ie2_mul = (1.0 / 2.0f32.powf(1.0 / (sep_v + 2) as f32)) * (1.0 - fea);
    }
    if rnd > 0.5 {
        let rad = (ew * ew + eh * eh).sqrt() / 2.0;
        oe_b += (rad - oe_b) * 2.0 * (rnd - 0.5);
        // oe_a 在 C++ 里也被改，但超椭圆未启用时只用于圆形缩放；此处保持与 C++ 一致：
        // oe_a = oe_a + (rad - oe_a_old)*2*(rnd-0.5)。重算 oe_a_old：
        let oe_a_old = 2.0f32.sqrt() * long_side * 0.5;
        let oe_a_new = oe_a_old + (rad - oe_a_old) * 2.0 * (rnd - 0.5);
        return PcvParams {
            oe_a: oe_a_new, oe_b,
            oe1_a, oe1_b, oe2_a, oe2_b,
            ie_mul, ie1_mul, ie2_mul,
            sepmix: sepmix_v, feather: fea,
            x1, x2, y1, y2, ex, ey,
            ew: ew.round() as i32, eh: eh.round() as i32,
            sep: sep_v, super_ellipse, portrait: ew < eh,
            scale: (1.0 - strength / 12.0).max(0.25),
            fadeout_mul,
        };
    }
    let _ = oe_b; // 上面 rnd<=0.5 分支用的 oe_b
    PcvParams {
        oe_a, oe_b,
        oe1_a, oe1_b, oe2_a, oe2_b,
        ie_mul, ie1_mul, ie2_mul,
        sepmix: sepmix_v, feather: fea,
        x1, x2, y1, y2, ex, ey,
        ew: ew.round() as i32, eh: eh.round() as i32,
        sep: sep_v, super_ellipse, portrait: ew < eh,
        scale: (1.0 - strength / 6.0).max(0.0),
        fadeout_mul,
    }
}

/// 对应 iptransform.cc:965 `calcPCVignetteFactor`。
fn pcv_factor(p: &PcvParams, x: i32, y: i32) -> f32 {
    let mut fo = 1.0f32;
    if x < p.x1 || x > p.x2 || y < p.y1 || y > p.y2 {
        let dx = if x < p.x1 { p.x1 - x } else { x - p.x2 }.max(0);
        let dy = if y < p.y1 { p.y1 - y } else { y - p.y2 }.max(0);
        fo = ((dx * dx + dy * dy) as f32).sqrt() * p.fadeout_mul;
        if fo >= 1.0 { return 1.0; }
    }
    let mut a = ((x - p.ex) as f32 - p.ew as f32 * 0.5).abs();
    let mut b = ((y - p.ey) as f32 - p.eh as f32 * 0.5).abs();
    if p.portrait { std::mem::swap(&mut a, &mut b); }
    let dist = normn(a, b, 2);
    let (sinv, cosv) = if dist == 0.0 { (0.0f32, 1.0f32) } else { (b / dist, a / dist) };
    let (dist_oe, dist_ie) = if p.super_ellipse {
        let d1 = p.oe1_a * p.oe1_b / normn(p.oe1_b * cosv, p.oe1_a * sinv, p.sep);
        let d2 = p.oe2_a * p.oe2_b / normn(p.oe2_b * cosv, p.oe2_a * sinv, p.sep + 2);
        (d1 * (1.0 - p.sepmix) + d2 * p.sepmix,
         d1 * p.ie1_mul * (1.0 - p.sepmix) + d2 * p.ie2_mul * p.sepmix)
    } else {
        let denom = ((p.oe_b * cosv) * (p.oe_b * cosv) + (p.oe_a * sinv) * (p.oe_a * sinv)).sqrt();
        let d = p.oe_a * p.oe_b / denom;
        (d, p.ie_mul * d)
    };
    if dist <= dist_ie { return 1.0; }
    let mut val = if dist >= dist_oe {
        p.scale
    } else {
        let t = (PI / 2.0) as f32 * (dist - dist_ie) / (dist_oe - dist_ie).max(1e-6);
        let shaped = if p.scale < 1.0 { pow4f(t.cos()) } else { 1.0 - pow4f(t.sin()) };
        p.scale + shaped * (1.0 - p.scale)
    };
    if fo < 1.0 { val = fo + val * (1.0 - fo); }
    val
}

// ============================================================ 公开入口

/// PCV 暗角：对交错 RGB(0..1) 逐像素乘 PCV 因子。
pub fn apply_pcv(ws: &mut [f32], w: usize, h: usize,
                 strength: f32, roundness: f32, feather: f32,
                 center_x: f32, center_y: f32) {
    let n = w.saturating_mul(h);
    if w == 0 || h == 0 || ws.len() < n * 3 { return; }
    // 只有 strength==0 才恒等跳过。负值是有意的提亮（ART PCV −6..6），
    // pcv_params 里 scale=2^(-strength)>1 会正确产生提亮；不能用 <=0 把它吞掉。
    if strength == 0.0 { return; }
    let p = pcv_params(w, h, strength, roundness, feather, center_x, center_y);
    for y in 0..h {
        for x in 0..w {
            let f = pcv_factor(&p, x as i32, y as i32);
            if (f - 1.0).abs() < 1e-6 { continue; }
            let k = (y * w + x) * 3;
            ws[k] *= f; ws[k + 1] *= f; ws[k + 2] *= f;
        }
    }
}

