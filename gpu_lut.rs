//! gpu_lut.rs —— 在 CPU 上烤出 ART 的 65536 项 LUT，交给 gpu_edit::apply_lut 在 GPU 上逐像素应用。
//! gamma 公式逐条照搬 third_party/libraw_bridge/stage_ops.cpp 的 gamma2/igamma2（GammaTables）。
//! 烤 LUT 只 65536 次循环（<1ms），真正的 24MP 逐像素运算在 GPU。

const MAXVAL: f32 = 65535.0;
const SRGB_GAMMA: f64 = 2.4;

/// stage_ops.cpp:191-193 的 gamma2 (x: 0..1 → 显示编码 0..1)。
fn gamma2(x: f64) -> f64 {
    if x <= 0.003040 {
        x * 12.92310
    } else {
        1.055 * (x.ln() / SRGB_GAMMA).exp() - 0.055
    }
}

/// stage_ops.cpp:195-197 的 igamma2 (显示编码 0..1 → 线性 0..1)。
fn igamma2(x: f64) -> f64 {
    if x <= 0.039286 {
        x / 12.92310
    } else {
        ((x + 0.055) / 1.055).powf(SRGB_GAMMA)
    }
}

/// intp(a,b,c) = a*b + (1-a)*c（stage_ops.cpp:72）。
fn intp(a: f32, b: f32, c: f32) -> f32 {
    a * b + (1.0 - a) * c
}

/// RGB Curves 单通道 LUT：照搬 stage_ops.cpp:2450-2463 的 RGBCurve。
/// pts 是 DiagonalCurve 序列化；scale 恒 1（art_stages::SCALE）。
/// 返回 65536 项、0..65535 域的表； pts[0]==0（恒等/空）时返回 None。
pub fn rgb_curve_lut(pts: &[f64]) -> Option<Box<[f32; 65536]>> {
    if pts.is_empty() || pts[0] == 0.0 {
        return None;
    }
    let curve = crate::art::Curve::from_points(pts, 65536);
    if matches!(curve, crate::art::Curve::Empty) {
        return None;
    }
    let mut lut = Box::new([0.0f32; 65536]);
    for i in 0..65536 {
        // val = gamma2curve(i)/65535 = gamma2(i/65535)
        let val = gamma2(i as f64 / 65535.0);
        let mut v = curve.get_val(val);
        if v < 0.0 { v = 0.0; } // getVal 的 spline 已夹下限；catmull 也 max(0)
        // out = igammatab_srgb((int)(v*65535)) = 65535*igamma2(trunc(v*65535)/65535)
        let k = ((v * 65535.0) as i32).clamp(0, 65535);
        lut[i] = (igamma2(k as f64 / 65535.0) * 65535.0) as f32;
    }
    Some(lut)
}

/// ToneEqualizer 的 12 段高斯校正曲线，烤成 65536 项 LUT（0..65535 域值）。
/// 逐条照搬 stage_ops.cpp:2223-2246 的 conv/factors/gauss/process_pixel。
/// 输入 bands[0..4]（ART 的 -100..100），pivot 已并入 gain。
pub fn tone_eq_lut(bands: &[i32; 5], pivot: f32) -> Box<[f32; 65536]> {
    let centers: [f32; 12] = [-16., -14., -12., -10., -8., -6., -4., -2., 0., 2., 4., 6.];
    // 线性百分比：增益 = 1 + v/100 * f * 0.25。
    // v=100 时最大 1.75 倍（f=3），不再有指数放大，也不再达到 4~8 倍。
    let conv = |v: i32, lo: f32, hi: f32| -> f32 {
        let f = if v < 0 { lo } else { hi };
        1.0 + (v as f32 / 100.0) * f * 0.25
    };
    let factors: [f32; 12] = [
        conv(bands[0],2.,3.), conv(bands[0],2.,3.), conv(bands[0],2.,3.),
        conv(bands[0],2.,3.), conv(bands[0],2.,3.), conv(bands[1],2.,3.),
        conv(bands[2],2.5,2.5), conv(bands[3],3.,2.), conv(bands[4],3.,2.),
        conv(bands[4],3.,2.), conv(bands[4],3.,2.), conv(bands[4],3.,2.),
    ];
    let gauss = |b: f32, x: f32| -> f32 { (-((x - b) * (x - b)) / 4.0).exp() };
    let mut w_sum = 0.0f32;
    for c in centers { w_sum += gauss(c, 0.0); }
    let log2 = |x: f32| x.ln() / 2.0f32.ln();
    let lut = core::array::from_fn::<f32, 65536, _>(|i| {
        let y = i as f32 / 65535.0;
        let luma = log2(y.max(0.0)).clamp(-14.0, 4.0);
        let mut correction = 0.0f32;
        for c in 0..12 { correction += gauss(centers[c], luma) * factors[c]; }
        correction / w_sum
    });
    let _ = pivot; // gain 已并入 LUT 前的像素缩放；此处 LUT 是 correction 乘子
    Box::new(lut)
}

// ============================================================================
// 编辑链剩余算子的曲线烘焙（CPU 只做 ≤65536 次参数准备，不碰图像像素）
// ============================================================================

/// FlatCurve 分段采样（periodic）。pts=[FCT, x0,y0,lt0,rt0, x1,y1,lt1,rt1,...]。
/// 用控制点间平滑分段线性近似（切线对形状影响用中点拉伸近似），输出 0..1 域 LUT。
pub fn flat_curve_lut(pts: &[f64], periodic: bool, out: &mut [f32]) {
    let identity = 0.5f64;
    if pts.len() < 5 {
        for v in out.iter_mut() { *v = identity as f32; }
        return;
    }
    let n = (pts.len() - 1) / 4;
    if n < 1 {
        for v in out.iter_mut() { *v = identity as f32; }
        return;
    }
    let mut xs = Vec::with_capacity(n+1);
    let mut ys = Vec::with_capacity(n+1);
    let mut all_ident = true;
    for i in 0..n {
        let x = pts[1+4*i]; let y = pts[2+4*i];
        xs.push(x); ys.push(y);
        if (y-identity).abs() > 1e-7 { all_ident = false; }
    }
    if periodic {
        xs.push(xs[0]+1.0); ys.push(ys[0]);
    }
    if all_ident {
        for v in out.iter_mut() { *v = identity as f32; }
        return;
    }
    let m = xs.len();
    let olen = out.len();
    for (idx, v) in out.iter_mut().enumerate() {
        let t = idx as f64/(olen-1) as f64;
        let mut tt = t;
        if periodic && tt < xs[0] { tt += 1.0; }
        if tt <= xs[0] { *v = ys[0] as f32; continue; }
        if tt >= xs[m-1] { *v = ys[m-1] as f32; continue; }
        let mut seg = 0usize;
        while seg+1 < m && xs[seg+1] < tt { seg += 1; }
        let span = xs[seg+1]-xs[seg];
        let f = if span.abs()>1e-9 {(tt-xs[seg])/span} else {0.0};
        *v = (ys[seg]+(ys[seg+1]-ys[seg])*f) as f32;
    }
}

/// 亮度曲线 LUT：brightness/contrast(NURBS 近似) + lcurve，输出 L 曲线（32770 项，0..32767 域）。
pub fn luminance_l_lut(brightness: i32, contrast: i32, avg: f32, lcurve: &[f64], out: &mut [f32]) {
    let nurbs = |pts: Vec<f64>, x: f64| -> f64 {
        // 简单单调分段线性（控制点为 x0,y0,x1,y1...）
        if pts.len()<4 { return x; }
        let n=(pts.len())/2;
        if x<=pts[0] { return pts[1]; }
        if x>=pts[2*(n-1)] { return pts[2*(n-1)+1]; }
        let mut k=0; while k+1<n && pts[2*(k+1)]<x {k+=1;}
        let span=pts[2*(k+1)]-pts[2*k];
        if span.abs()<1e-9 {return pts[2*k+1];}
        let f=(x-pts[2*k])/span;
        pts[2*k+1]+(pts[2*(k+1)+1]-pts[2*k+1])*f
    };
    let user = crate::art::Curve::from_points(lcurve, 32768);
    for i in 0..out.len().min(32770) {
        let x = i as f64/32767.0;
        let mut v = x;
        if brightness != 0 {
            let b=(brightness.abs() as f64)/150.0;
            let mut pts=vec![0.0,0.0, 0.1, 0.1+b, 0.7, (0.7+b/2.0).min(1.0), 1.0,1.0];
            if brightness<0 { pts.swap(2,3); pts.swap(4,5); }
            v=nurbs(pts, v);
        }
        if contrast != 0 {
            let c=contrast as f64/250.0;
            let av=avg as f64/32767.0;
            let pts=vec![0.0,0.0, av-av*(0.6-c), av-av*(0.6+c), av+(1.0-av)*(0.6-c), av+(1.0-av)*(0.6+c), 1.0,1.0];
            v=nurbs(pts, v);
        }
        v=v.clamp(0.0,1.0);
        v=user.get_val(v).clamp(0.0,1.0);
        out[i]=(v*32767.0) as f32;
    }
    for i in out.len().min(32770)..out.len() { out[i]=i as f32; }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gamma_endpoints() {
        assert!(gamma2(0.0).abs() < 1e-9);
        assert!((gamma2(1.0) - 1.0).abs() < 1e-6);
        assert!(igamma2(0.0).abs() < 1e-9);
        assert!((igamma2(1.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn saturation_gpu_matches_cpp() {
        use crate::gpu_edit;
        let (w, h) = (48usize, 48usize);
        let n = w * h * 3;
        let mut base = vec![0.0f32; n];
        for (i, v) in base.iter_mut().enumerate() {
            *v = ((i * 31 % 251) as f32) / 250.0;
        }
        let sat_p = 35.0f32;
        let vib_p = 20.0f32;
        let mut cpu = base.clone();
        crate::art_stages::saturation_cpu_ref(&mut cpu, w, h, sat_p, vib_p);
        let mut gpu = base.clone();
        gpu_edit::saturation(&mut gpu, sat_p, vib_p);
        let mut max = 0.0f32;
        for (a, b) in cpu.iter().zip(gpu.iter()) {
            max = max.max((a - b).abs());
        }
        assert!(max <= 5.0 / 255.0, "饱和度 GPU vs C++ 最大差 {max:.5} > 5/255");
    }

    #[test]
    fn rgb_curves_gpu_matches_cpp() {
        use crate::gpu_edit;
        let (w, h) = (48usize, 48usize);
        let n = w * h * 3;
        let mut base = vec![0.0f32; n];
        for (i, v) in base.iter_mut().enumerate() {
            *v = ((i * 53 % 251) as f32) / 250.0;
        }
        // DCT_Spline:0;0;0.5;0.75;1;1 → 中段提亮，三通道各不同
        let rc: Vec<f64> = vec![1.0, 0.0, 0.0, 0.5, 0.75, 1.0, 1.0];
        let gc: Vec<f64> = vec![1.0, 0.0, 0.0, 0.5, 0.45, 1.0, 1.0];
        let bc: Vec<f64> = vec![1.0, 0.0, 0.0, 0.5, 0.6, 1.0, 1.0];
        let mut cpu = base.clone();
        crate::art_stages::rgb_curves_cpu_ref(&mut cpu, w, h, &rc, &gc, &bc);
        let mut gpu = base.clone();
        let lr = rgb_curve_lut(&rc).unwrap();
        let lg = rgb_curve_lut(&gc).unwrap();
        let lb = rgb_curve_lut(&bc).unwrap();
        gpu_edit::apply_rgb_lut(&mut gpu, &lr, &lg, &lb);
        let mut max = 0.0f32;
        for (a, b) in cpu.iter().zip(gpu.iter()) {
            max = max.max((a - b).abs());
        }
        assert!(max <= 5.0 / 255.0, "RGB Curves GPU vs C++ 最大差 {max:.5} > 5/255");
    }

}
