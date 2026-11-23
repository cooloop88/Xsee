//! refcpu —— Rust 参考实现：逐位复刻 sharpen.cpp（f64 扫描 / f32 平面），
//! 供 gpu_oracle 逐阶段对差。独立模块，不碰主库。

#[derive(Clone, Copy)]
pub struct Yvv {
    pub b1: f64, pub b2: f64, pub b3: f64, pub big_b: f64,
    pub m: [[f64; 3]; 3],
}

pub fn yvv(sigma: f64) -> Yvv {
    let q = if sigma < 2.5 {
        3.97156 - 4.14554 * (1.0 - 0.26891 * sigma).sqrt()
    } else {
        0.98711 * sigma - 0.96330
    };
    let b0 = 1.57825 + 2.44413 * q + 1.4281 * q * q + 0.422205 * q * q * q;
    let mut b1 = 2.44413 * q + 2.85619 * q * q + 1.26661 * q * q * q;
    let mut b2 = -1.4281 * q * q - 1.26661 * q * q * q;
    let mut b3 = 0.422205 * q * q * q;
    let big_b = 1.0 - (b1 + b2 + b3) / b0;
    b1 /= b0; b2 /= b0; b3 /= b0;
    let mut m = [[0.0f64; 3]; 3];
    m[0][0] = -b3 * b1 + 1.0 - b3 * b3 - b2;
    m[0][1] = (b3 + b1) * (b2 + b3 * b1);
    m[0][2] = b3 * (b1 + b3 * b2);
    m[1][0] = b1 + b3 * b2;
    m[1][1] = -(b2 - 1.0) * (b2 + b3 * b1);
    m[1][2] = -(b3 * b1 + b3 * b3 + b2 - 1.0) * b3;
    m[2][0] = b3 * b1 + b2 + b1 * b1 - b2 * b2;
    m[2][1] = b1 * b2 + b3 * b2 * b2 - b1 * b3 * b3 - b3 * b3 * b3 - b3 * b2 + b3;
    m[2][2] = b3 * (b1 + b3 * b2);
    let norm = (1.0 + b1 - b2 + b3) * (1.0 + b2 + (b1 - b3) * b3);
    for row in &mut m { for v in row { *v /= norm; } }
    Yvv { b1, b2, b3, big_b, m }
}

/// gaussHorizontal<float>：f64 temp，钳边初始化 + Triggs–Sdika 端点
pub fn gauss_h(src: &[f32], dst: &mut [f32], w: usize, h: usize, g: &Yvv) {
    for y in 0..h {
        let row = &src[y * w..y * w + w];
        let mut t = vec![0f64; w];
        let (b1, b2, b3, b) = (g.b1, g.b2, g.b3, g.big_b);
        t[0] = b * row[0] as f64 + b1 * row[0] as f64 + b2 * row[0] as f64 + b3 * row[0] as f64;
        t[1] = b * row[1] as f64 + b1 * t[0] + b2 * row[0] as f64 + b3 * row[0] as f64;
        t[2] = b * row[2] as f64 + b1 * t[1] + b2 * t[0] + b3 * row[0] as f64;
        for j in 3..w {
            t[j] = b * row[j] as f64 + b1 * t[j - 1] + b2 * t[j - 2] + b3 * t[j - 3];
        }
        let xw = row[w - 1] as f64;
        let wm1 = xw + g.m[0][0] * (t[w - 1] - xw) + g.m[0][1] * (t[w - 2] - xw) + g.m[0][2] * (t[w - 3] - xw);
        let wv = xw + g.m[1][0] * (t[w - 1] - xw) + g.m[1][1] * (t[w - 2] - xw) + g.m[1][2] * (t[w - 3] - xw);
        let wp1 = xw + g.m[2][0] * (t[w - 1] - xw) + g.m[2][1] * (t[w - 2] - xw) + g.m[2][2] * (t[w - 3] - xw);
        t[w - 1] = wm1;
        t[w - 2] = b * t[w - 2] + b1 * t[w - 1] + b2 * wv + b3 * wp1;
        t[w - 3] = b * t[w - 3] + b1 * t[w - 2] + b2 * t[w - 1] + b3 * wv;
        for j in (0..w - 3).rev() {
            t[j] = b * t[j] + b1 * t[j + 1] + b2 * t[j + 2] + b3 * t[j + 3];
        }
        for j in 0..w { dst[y * w + j] = t[j] as f32; }
    }
}

pub fn gauss_v(buf: &mut [f32], w: usize, h: usize, g: &Yvv) {
    for x in 0..w {
        let mut t = vec![0f64; h];
        let (b1, b2, b3, b) = (g.b1, g.b2, g.b3, g.big_b);
        let at = |yy: usize| buf[yy * w + x] as f64;
        t[0] = b * at(0) + b1 * at(0) + b2 * at(0) + b3 * at(0);
        t[1] = b * at(1) + b1 * t[0] + b2 * at(0) + b3 * at(0);
        t[2] = b * at(2) + b1 * t[1] + b2 * t[0] + b3 * at(0);
        for j in 3..h {
            t[j] = b * at(j) + b1 * t[j - 1] + b2 * t[j - 2] + b3 * t[j - 3];
        }
        let xh = at(h - 1);
        let hm1 = xh + g.m[0][0] * (t[h - 1] - xh) + g.m[0][1] * (t[h - 2] - xh) + g.m[0][2] * (t[h - 3] - xh);
        let hv = xh + g.m[1][0] * (t[h - 1] - xh) + g.m[1][1] * (t[h - 2] - xh) + g.m[1][2] * (t[h - 3] - xh);
        let hp1 = xh + g.m[2][0] * (t[h - 1] - xh) + g.m[2][1] * (t[h - 2] - xh) + g.m[2][2] * (t[h - 3] - xh);
        t[h - 1] = hm1;
        t[h - 2] = b * t[h - 2] + b1 * t[h - 1] + b2 * hv + b3 * hp1;
        t[h - 3] = b * t[h - 3] + b1 * t[h - 2] + b2 * t[h - 1] + b3 * hv;
        for j in (0..h - 3).rev() {
            t[j] = b * t[j] + b1 * t[j + 1] + b2 * t[j + 2] + b3 * t[j + 3];
        }
        for j in 0..h { buf[j * w + x] = t[j] as f32; }
    }
}

/// gaussianBlur dispatcher：sigma<0.25 拷贝；<0.6 3×3；否则 IIR STANDARD（src≠dst）
pub fn blur(src: &[f32], dst: &mut [f32], w: usize, h: usize, sigma: f64) {
    if sigma < 0.25 {
        dst.copy_from_slice(src);
        return;
    }
    if sigma < 0.6 {
        let s = sigma as f64;
        let mut c0 = 1.0f64;
        let c1 = (-0.5 / (s * s)).exp();
        let c2 = (-1.0 / (s * s)).exp();
        let sum = c0 + 4.0 * (c1 + c2);
        c0 /= sum;
        let c1 = c1 / sum;
        let c2 = c2 / sum;
        let mut kb1 = (-1.0 / (2.0 * s * s)).exp();
        let bsum = 2.0 * kb1 + 1.0;
        kb1 /= bsum;
        let kb0 = 1.0 / bsum;
        let (c0, c1, c2, b0, b1) = (c0 as f32, c1 as f32, c2 as f32, kb0 as f32, kb1 as f32);
        for j in 1..w - 1 { dst[j] = b1 * (src[j - 1] + src[j + 1]) + b0 * src[j]; }
        dst[0] = src[0];
        dst[w - 1] = src[w - 1];
        for i in 1..h - 1 {
            let r0 = i * w;
            let rm = (i - 1) * w;
            let rp = (i + 1) * w;
            dst[r0] = b1 * (src[rm] + src[rp]) + b0 * src[r0];
            for j in 1..w - 1 {
                dst[r0 + j] = c2 * (src[rm + j - 1] + src[rm + j + 1] + src[rp + j - 1] + src[rp + j + 1])
                    + c1 * (src[rm + j] + src[r0 + j - 1] + src[r0 + j + 1] + src[rp + j])
                    + c0 * src[r0 + j];
            }
            dst[r0 + w - 1] = b1 * (src[rm + w - 1] + src[rp + w - 1]) + b0 * src[r0 + w - 1];
        }
        let last = (h - 1) * w;
        for j in 1..w - 1 { dst[last + j] = b1 * (src[last + j - 1] + src[last + j + 1]) + b0 * src[last + j]; }
        dst[last] = src[last];
        dst[last + w - 1] = src[last + w - 1];
        return;
    }
    let g = yvv(sigma);
    let tmp = src.to_vec();
    gauss_h(&tmp, dst, w, h, &g);
    gauss_v(dst, w, h, &g);
}

pub fn calc_blend(val: f32, thr: f32) -> f32 {
    1.0 / (1.0 + (16.0 - 16.0 * val / thr).exp())
}

/// 全链参考：返回 (rgb 结果, blend, impulse, y_final)
pub fn rld_full(
    base: &[f32], w: usize, h: usize,
    radius: f32, amount: f32, contrast: f32,
) -> (Vec<f32>, Vec<f32>, Vec<f32>, Vec<f32>, Vec<f32>) {
    let lum_c: [f32; 3] = [0.636958, 0.144617, 0.168881];
    let n = w * h;
    let mut y = vec![0f32; n];
    let mut orig = vec![0f32; n];
    for i in 0..n {
        let v = base[i * 3] * lum_c[0] + base[i * 3 + 1] * lum_c[1] + base[i * 3 + 2] * lum_c[2];
        y[i] = v;
        orig[i] = v;
    }
    // buildBlendMask
    let thr = (contrast / 100.0f32).powf(1.2);
    let mut blend = vec![0f32; n];
    let scale = 0.0625f32 / 327.68;
    for j in 2..h - 2 {
        for i in 2..w - 2 {
            let t = j * w + i;
            let dx1 = y[t + 1] - y[t - 1];
            let dx2 = y[t + 2] - y[t - 2];
            let dy1 = y[t + w] - y[t - w];
            let dy2 = y[t + 2 * w] - y[t - 2 * w];
            let contrast = (dx1 * dx1 + dy1 * dy1 + dx2 * dx2 + dy2 * dy2).sqrt() * scale;
            blend[t] = calc_blend(contrast, thr);
        }
    }
    for j in 0..2 { for i in 2..w - 2 { blend[j * w + i] = blend[2 * w + i]; } }
    for j in h - 2..h { for i in 2..w - 2 { blend[j * w + i] = blend[(h - 3) * w + i]; } }
    for j in 0..h {
        blend[j * w] = blend[j * w + 2];
        blend[j * w + 1] = blend[j * w + 2];
        blend[j * w + w - 2] = blend[j * w + w - 3];
        blend[j * w + w - 1] = blend[j * w + w - 3];
    }
    {
        let tmp = blend.clone();
        blur(&tmp, &mut blend, w, h, 2.0);
    }
    // markImpulse
    let blend0 = blend.clone();
    let mut lpf = vec![0f32; n];
    blur(&y, &mut lpf, w, h, 2.0);
    let mut impulse = vec![0f32; n];
    let imp_thr = 3.5f32 / 24.0;
    for i in 0..h {
        for j in 0..w {
            let t = i * w + j;
            let hpf = (y[t] - lpf[t]).abs();
            let mut acc = 0f32;
            for di in -2i32..=2i32 {
                let iy = (i as i32 + di).clamp(0, h as i32 - 1) as usize;
                for dj in -2i32..=2i32 {
                    let jx = (j as i32 + dj).clamp(0, w as i32 - 1) as usize;
                    let b = iy * w + jx;
                    acc += (y[b] - lpf[b]).abs();
                }
            }
            impulse[t] = if hpf > (acc - hpf) * imp_thr { 1.0 } else { 0.0 };
        }
    }
    // deconvsharpening（radius<0.6 → 3×3 路径）
    let amount_f = amount / 100.0;
    for v in y.iter_mut() { *v += 1000.0; }
    let mut tmpi = vec![0f32; n];
    let mut tmp = vec![0f32; n];
    let mut outp = vec![f32::NAN; n];
    for i in 0..n { tmpi[i] = y[i].max(0.0); }
    fn get_output(t: usize, tmpi: &[f32], y: &[f32], blend: &[f32], impulse: &[f32], amount_f: f32) -> f32 {
        if tmpi[t] != tmpi[t] { return y[t]; }
        let b = if impulse[t] > 0.0 { 0.0 } else { blend[t] * amount_f };
        b * tmpi[t].max(0.0) + (1.0 - b) * y[t]
    }
    let s = radius as f64;
    let mut cc0 = 1.0f64;
    let cc1 = (-0.5 / (s * s)).exp();
    let cc2 = (-1.0 / (s * s)).exp();
    let ssum = cc0 + 4.0 * (cc1 + cc2);
    cc0 /= ssum;
    let cc1 = cc1 / ssum;
    let cc2 = cc2 / ssum;
    let mut kb1 = (-1.0 / (2.0 * s * s)).exp();
    let bsum = 2.0 * kb1 + 1.0;
    kb1 /= bsum;
    let kb0 = 1.0 / bsum;
    let (c0, c1, c2, b0, b1) = (cc0 as f32, cc1 as f32, cc2 as f32, kb0 as f32, kb1 as f32);
    for _k in 0..20 {
        // gauss3x3div: tmp = max(lum / guard(conv3(tmpI)), 0)
        for j in 1..w - 1 {
            let v = b1 * (tmpi[j - 1] + tmpi[j + 1]) + b0 * tmpi[j];
            tmp[j] = (y[j] / if v > 0.0 { v } else { 1.0 }).max(0.0);
        }
        tmp[0] = (y[0] / if tmpi[0] > 0.0 { tmpi[0] } else { 1.0 }).max(0.0);
        tmp[w - 1] = (y[w - 1] / if tmpi[w - 1] > 0.0 { tmpi[w - 1] } else { 1.0 }).max(0.0);
        for i in 1..h - 1 {
            let r0 = i * w;
            let rm = (i - 1) * w;
            let rp = (i + 1) * w;
            let v = b1 * (tmpi[rm] + tmpi[rp]) + b0 * tmpi[r0];
            tmp[r0] = (y[r0] / if v > 0.0 { v } else { 1.0 }).max(0.0);
            for j in 1..w - 1 {
                let v = c2 * (tmpi[rm + j - 1] + tmpi[rm + j + 1] + tmpi[rp + j - 1] + tmpi[rp + j + 1])
                    + c1 * (tmpi[rm + j] + tmpi[r0 + j - 1] + tmpi[r0 + j + 1] + tmpi[rp + j])
                    + c0 * tmpi[r0 + j];
                tmp[r0 + j] = (y[r0 + j] / if v > 0.0 { v } else { 1.0 }).max(0.0);
            }
            let v = b1 * (tmpi[rm + w - 1] + tmpi[rp + w - 1]) + b0 * tmpi[r0 + w - 1];
            tmp[r0 + w - 1] = (y[r0 + w - 1] / if v > 0.0 { v } else { 1.0 }).max(0.0);
        }
        let last = (h - 1) * w;
        for j in 1..w - 1 {
            let v = b1 * (tmpi[last + j - 1] + tmpi[last + j + 1]) + b0 * tmpi[last + j];
            tmp[last + j] = (y[last + j] / if v > 0.0 { v } else { 1.0 }).max(0.0);
        }
        tmp[last] = (y[last] / if tmpi[last] > 0.0 { tmpi[last] } else { 1.0 }).max(0.0);
        tmp[last + w - 1] = (y[last + w - 1] / if tmpi[last + w - 1] > 0.0 { tmpi[last + w - 1] } else { 1.0 }).max(0.0);
        // gauss3x3mult: tmpI *= conv3(tmp)
        for j in 1..w - 1 { tmpi[j] *= b1 * (tmp[j - 1] + tmp[j + 1]) + b0 * tmp[j]; }
        tmpi[0] *= tmp[0];
        tmpi[w - 1] *= tmp[w - 1];
        for i in 1..h - 1 {
            let r0 = i * w;
            let rm = (i - 1) * w;
            let rp = (i + 1) * w;
            tmpi[r0] *= b1 * (tmp[rm] + tmp[rp]) + b0 * tmp[r0];
            for j in 1..w - 1 {
                tmpi[r0 + j] *= c2 * (tmp[rm + j - 1] + tmp[rm + j + 1] + tmp[rp + j - 1] + tmp[rp + j + 1])
                    + c1 * (tmp[rm + j] + tmp[r0 + j - 1] + tmp[r0 + j + 1] + tmp[rp + j])
                    + c0 * tmp[r0 + j];
            }
            tmpi[r0 + w - 1] *= b1 * (tmp[rm + w - 1] + tmp[rp + w - 1]) + b0 * tmp[r0 + w - 1];
        }
        for j in 1..w - 1 { tmpi[last + j] *= b1 * (tmp[last + j - 1] + tmp[last + j + 1]) + b0 * tmp[last + j]; }
        tmpi[last] *= tmp[last];
        tmpi[last + w - 1] *= tmp[last + w - 1];
        // check_stop
        for t in 0..n {
            if outp[t] == outp[t] { continue; }
            let l = y[t];
            let delta = l * 0.2;
            if (tmpi[t] - l).abs() > delta {
                outp[t] = get_output(t, &tmpi, &y, &blend, &impulse, amount_f);
            }
        }
    }
    for t in 0..n {
        let mut l = outp[t];
        if l != l { l = get_output(t, &tmpi, &y, &blend, &impulse, amount_f); }
        y[t] = (l - 1000.0).max(0.0);
    }
    let mut rgb = base.to_vec();
    for t in 0..n {
        let denom = if orig[t] > 0.0 { orig[t] } else { 1.0 };
        let f = y[t] / denom;
        rgb[t * 3] *= f;
        rgb[t * 3 + 1] *= f;
        rgb[t * 3 + 2] *= f;
    }
    (rgb, blend0, blend, impulse, y)
}
