//! ART Denoise 默认档（engine/ipdenoise.cc 的 wavelet 路径）逐段移植。
//!
//! 口径：工作空间 Rec2020 线性 RGB，0..65535（Imagefloat 量程）。入口收
//! 0..1 浮点，内部乘 65535，出口除回。
//!
//! 5D3 tulip 侧车实际生效的参数：Luminance=15、Chrominance=13.33596
//! （AUTOMATIC 模式算出的值）、RedGreen=-2.58342、BlueYellow=6.38342、
//! Aggressive=true、Gamma=1.7、ColorSpace=RGB、SmoothingEnabled=true、
//! GuidedChromaRadius=3、LuminanceDetail=0（detail recovery 净效果为零，
//! phase 7 块 DCT 整体跳过）、NLStrength=0（NL-means 关闭）。
//!
//! 与 ART 的差异（记录在案）：
//! - xexpf/xlogf 用标准 exp/ln（sleef 近似误差 ~1e-7，远小于 8bit 量化）
//! - 噪声自动计算（denoiseComputeParams）不移植，Chrominance 直接取侧车值

use rayon::prelude::*;

const MAXVALF: f32 = 65535.0;
const GAMMA: f32 = 1.7;
const GAMMA_THRESH: f32 = 0.001;

#[inline]
fn sqr(x: f32) -> f32 {
    x * x
}

// ---------------------------------------------------------------- LUTf

/// LUTf::operator[]（lut.h:473）：截断 + 线性插值；负/NaN 取首项；
/// 越上界未设 CLIP_ABOVE 时按 maxs 外插（图像值不会超过 65535，实际不触发）。
struct Lut(Vec<f32>);

impl Lut {
    fn get(&self, index: f32) -> f32 {
        let n = self.0.len();
        let maxsf = (n - 2) as f32;
        if index < 0.0 || index.is_nan() {
            return self.0[0];
        }
        let mut idx = index as i32;
        if index > maxsf {
            idx = (n - 2) as i32;
        }
        let d = index - idx as f32;
        self.0[idx as usize] + (self.0[idx as usize + 1] - self.0[idx as usize]) * d
    }
}

/// Color::gammaf2lut（divisor=65535, factor=65535）
fn gamma_lut(gamma: f32, start: f32, slope: f32) -> Lut {
    let mut v = Vec::with_capacity(65536);
    for i in 0..65536 {
        let x = i as f32 / 65535.0;
        let g = if x <= start {
            x * slope
        } else {
            (x.ln() / gamma).exp()
        };
        v.push(g * 65535.0);
    }
    Lut(v)
}

/// Color::gammaf（color.h:775）
fn gammaf(x: f32, gamma: f32, start: f32, slope: f32) -> f32 {
    if x <= start {
        x * slope
    } else {
        (x.ln() / gamma).exp()
    }
}

/// DenoiseContext::applyGamma（ipdenoise.h:161）：v<=0 原样、v>=65535 闭式
fn apply_gamma(curve: &Lut, v: f32, gamma: f32, thresh: f32, slope: f32) -> f32 {
    if gamma > 1.0 && v > 0.0 {
        if v < 65535.0 {
            curve.get(v)
        } else {
            gammaf(v / 65535.0, gamma, thresh, slope) * 65535.0
        }
    } else {
        v
    }
}

/// DenoiseContext::applyIGamma（ipdenoise.h:178）：上界 65536 与正向不对称
fn apply_igamma(curve: &Lut, v: f32, gamma: f32, thresh: f32, slope: f32) -> f32 {
    if gamma > 1.0 && v > 0.0 {
        if v < 65536.0 {
            curve.get(v)
        } else {
            gammaf(v / 65535.0, 1.0 / gamma, thresh, slope) * 65535.0
        }
    } else {
        v
    }
}

// ---------------------------------------------------------------- 工作空间

type M3 = [[f32; 3]; 3];

fn rgbxyz(m: &M3, r: f32, g: f32, b: f32) -> [f32; 3] {
    [
        m[0][0] * r + m[0][1] * g + m[0][2] * b,
        m[1][0] * r + m[1][1] * g + m[1][2] * b,
        m[2][0] * r + m[2][1] * g + m[2][2] * b,
    ]
}

#[inline]
fn rgb_luminance(m: &M3, r: f32, g: f32, b: f32) -> f32 {
    m[1][0] * r + m[1][1] * g + m[1][2] * b
}

fn rgb2yuv(m: &M3, r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let y = rgb_luminance(m, r, g, b);
    (y, y - b, r - y)
}

fn yuv2rgb(m: &M3, y: f32, u: f32, v: f32) -> (f32, f32, f32) {
    let b = y - u;
    let r = v + y;
    let g = (y - r * m[1][0] - b * m[1][2]) / m[1][1];
    (r, g, b)
}

// Color::computeXYZ2Lab（color.cc:892）：0..65535 口径，D50 白点。
const D50X: f32 = 0.9642;
const D50Z: f32 = 0.8249;
const EPS_LAB: f32 = 216.0 / 24389.0;

fn comp_lab(f: f32) -> f32 {
    if f < 0.0 {
        327.68 * ((24389.0 / 27.0 * f as f64 / MAXVALF as f64 + 16.0) / 116.0) as f32
    } else if f <= MAXVALF * EPS_LAB {
        327.68 * ((24389.0 / 27.0 * f as f64 / MAXVALF as f64 + 16.0) / 116.0) as f32
    } else {
        327.68 * (f / MAXVALF).cbrt()
    }
}

fn xyz2lab_ab(x: f32, y: f32, z: f32) -> (f32, f32) {
    let fx = comp_lab(x / D50X);
    let fy = comp_lab(y);
    let fz = comp_lab(z / D50Z);
    (500.0 * (fx - fy), 200.0 * (fy - fz))
}

// ---------------------------------------------------------------- wavelet

struct Level {
    w: usize,
    h: usize,
    w2: usize,
    h2: usize,
    skip: usize,
    subsamp: bool,
    lo: Vec<f32>,
    h1: Vec<f32>,
    h2v: Vec<f32>,
    h3: Vec<f32>,
}

const DAUB_ANAL: [[f32; 6]; 2] = [
    [0.0, 0.0, 0.34150635, 0.59150635, 0.15849365, -0.091506351],
    [-0.091506351, -0.15849365, 0.59150635, -0.34150635, 0.0, 0.0],
];
// wavfilt_synth[n][i] = Daub4_anal[n][5-i]（wavelet.h:114）
const DAUB_SYNTH: [[f32; 6]; 2] = [
    [-0.091506351, 0.15849365, 0.59150635, 0.34150635, 0.0, 0.0],
    [0.0, 0.0, -0.34150635, 0.59150635, -0.15849365, -0.091506351],
];
const DAUB_OFFSET: usize = 2;
const DAUB_TAPS: usize = 6;

struct Decomp {
    levels: Vec<Level>,
    coeff0: Vec<f32>,
}

fn decomposition(src: &[f32], w: usize, h: usize, maxlvl: usize) -> Decomp {
    let mut levels: Vec<Level> = Vec::with_capacity(maxlvl);
    let mut cur: Option<Vec<f32>> = None;
    let mut cur_w = w;
    let mut cur_h = h;
    for lvl in 0..maxlvl {
        // subsampling=1：subsamp_out = (1>>lvl)&1，即只有 level0 子采样
        let subsamp = lvl == 0;
        // skip = 1 * prod_{n<lvl}(2 - ((1>>n)&1)) → level0=1, level1=1, level2=2, ...
        let skip = if lvl == 0 { 1 } else { 1usize << (lvl - 1) };
        let (w2, h2) = if subsamp {
            ((cur_w + 1) / 2, (cur_h + 1) / 2)
        } else {
            (cur_w, cur_h)
        };
        let n = w2 * h2;
        let mut b = Level {
            w: cur_w,
            h: cur_h,
            w2,
            h2,
            skip,
            subsamp,
            lo: vec![0.0; n],
            h1: vec![0.0; n],
            h2v: vec![0.0; n],
            h3: vec![0.0; n],
        };
        let input: &[f32] = match &cur {
            Some(v) => v,
            None => src,
        };
        decompose_level(&mut b, input);
        cur_w = w2;
        cur_h = h2;
        cur = Some(std::mem::take(&mut b.lo));
        levels.push(b);
    }
    let coeff0 = cur.unwrap_or_else(|| Vec::new());
    Decomp { levels, coeff0 }
}

fn decompose_level(b: &mut Level, src: &[f32]) {
    let (mw, mh, w2) = (b.w, b.h, b.w2);
    if b.subsamp {
        let fl = &DAUB_ANAL[0];
        let fh = &DAUB_ANAL[1];
        let (taps, off, skip) = (DAUB_TAPS, DAUB_OFFSET, b.skip);
        b.lo.par_chunks_mut(w2)
            .zip(b.h1.par_chunks_mut(w2))
            .zip(b.h2v.par_chunks_mut(w2))
            .zip(b.h3.par_chunks_mut(w2))
            .enumerate()
            .for_each(|(dstrow, (((lo_row, h1_row), h2_row), h3_row))| {
                let row = dstrow * 2;
                let mut tmp_lo = vec![0.0f32; mw];
                let mut tmp_hi = vec![0.0f32; mw];
                // 垂直分析（Daub4，源行 = row + skip*offset - j*skip）
                if row > skip * taps && row < mh.saturating_sub(skip * taps) {
                    for k in 0..mw {
                        let (mut l, mut hi) = (0.0f32, 0.0f32);
                        for j in 0..taps {
                            let p = src[(row + skip * off - j * skip) * mw + k];
                            l += fl[j] * p;
                            hi += fh[j] * p;
                        }
                        tmp_lo[k] = l;
                        tmp_hi[k] = hi;
                    }
                } else {
                    for k in 0..mw {
                        let (mut l, mut hi) = (0.0f32, 0.0f32);
                        for j in 0..taps {
                            let arg = (row as isize + skip as isize * (off as isize - j as isize))
                                .clamp(0, mh as isize - 1) as usize;
                            let p = src[arg * mw + k];
                            l += fl[j] * p;
                            hi += fh[j] * p;
                        }
                        tmp_lo[k] = l;
                        tmp_hi[k] = hi;
                    }
                }
                // 水平分析，源步进 2，输出 i/2
                for i in (0..mw).step_by(2) {
                    let di = i / 2;
                    let (mut l1, mut h1v, mut l2, mut h2vs) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
                    if i > skip * taps && i < mw.saturating_sub(skip * taps) {
                        for j in 0..taps {
                            let col = i + skip * off - j * skip;
                            let p1 = tmp_lo[col];
                            let p2 = tmp_hi[col];
                            l1 += fl[j] * p1;
                            h1v += fh[j] * p1;
                            l2 += fl[j] * p2;
                            h2vs += fh[j] * p2;
                        }
                    } else {
                        for j in 0..taps {
                            let arg = (i as isize + skip as isize * (off as isize - j as isize))
                                .clamp(0, mw as isize - 1) as usize;
                            let p1 = tmp_lo[arg];
                            let p2 = tmp_hi[arg];
                            l1 += fl[j] * p1;
                            h1v += fh[j] * p1;
                            l2 += fl[j] * p2;
                            h2vs += fh[j] * p2;
                        }
                    }
                    lo_row[di] = l1;
                    h1_row[di] = h1v;
                    h2_row[di] = l2;
                    h3_row[di] = h2vs;
                }
            });
    } else {
        let skip = b.skip;
        b.lo.par_chunks_mut(w2)
            .zip(b.h1.par_chunks_mut(w2))
            .zip(b.h2v.par_chunks_mut(w2))
            .zip(b.h3.par_chunks_mut(w2))
            .enumerate()
            .for_each(|(row, (((lo_row, h1_row), h2_row), h3_row))| {
                let mut tmp_lo = vec![0.0f32; mw];
                let mut tmp_hi = vec![0.0f32; mw];
                // 垂直 Haar（0.25 加权）；skip>h/2 的中段 ART 不写，此处保持 0
                if row < mh.saturating_sub(skip) {
                    for j in 0..mw {
                        let a = src[row * mw + j];
                        let c = src[(row + skip) * mw + j];
                        tmp_lo[j] = 0.25 * (a + c);
                        tmp_hi[j] = 0.25 * (a - c);
                    }
                } else if row >= mh.saturating_sub(skip).max(skip) {
                    for j in 0..mw {
                        let a = src[row * mw + j];
                        let c = src[(row - skip) * mw + j];
                        tmp_lo[j] = 0.25 * (a + c);
                        tmp_hi[j] = 0.25 * (a - c);
                    }
                } else {
                    return;
                }
                // 水平 Haar（不加权）；中段 ART 不写（尺寸不会发生）
                for i in 0..mw {
                    let (a, c, b2, d);
                    if i < mw.saturating_sub(skip) {
                        a = tmp_lo[i];
                        c = tmp_lo[i + skip];
                        b2 = tmp_hi[i];
                        d = tmp_hi[i + skip];
                    } else if i >= mw.saturating_sub(skip).max(skip) {
                        a = tmp_lo[i];
                        c = tmp_lo[i - skip];
                        b2 = tmp_hi[i];
                        d = tmp_hi[i - skip];
                    } else {
                        continue;
                    }
                    lo_row[i] = a + c;
                    h1_row[i] = a - c;
                    h2_row[i] = b2 + d;
                    h3_row[i] = b2 - d;
                }
            });
    }
}

/// 重建为全尺寸平面（cplx_wavelet_dec.h reconstruct + level::reconstruct_level）
fn reconstruct(d: &mut Decomp) -> Vec<f32> {
    let nl = d.levels.len();
    let mut cur = std::mem::take(&mut d.coeff0);
    for lvl in (1..nl).rev() {
        let b = &mut d.levels[lvl];
        let (mw, mh, mh2) = (b.w, b.h, b.h2);
        let skip = b.skip;
        let srcw = b.w2;
        let mut tmp_lo = vec![0.0f32; mw * mh2];
        let mut tmp_hi = vec![0.0f32; mw * mh2];
        for ch in 0..2 {
            let (slo, shi, dst): (&[f32], &[f32], &mut [f32]) = if ch == 0 {
                (&b.h2v, &b.h3, &mut tmp_hi)
            } else {
                (&cur, &b.h1, &mut tmp_lo)
            };
            dst.par_chunks_mut(srcw).enumerate().for_each(|(k, drow)| {
                for i in 0..skip.min(srcw) {
                    drow[i] = slo[k * srcw + i] + shi[k * srcw + i];
                }
                for i in skip..srcw {
                    drow[i] = 0.5
                        * (slo[k * srcw + i] + shi[k * srcw + i] + slo[k * srcw + i - skip]
                            - shi[k * srcw + i - skip]);
                }
            });
        }
        let mut out = vec![0.0f32; mw * mh];
        out.par_chunks_mut(mw).enumerate().for_each(|(i, orow)| {
            if i < skip {
                for j in 0..mw {
                    orow[j] = tmp_lo[i * mw + j] + tmp_hi[i * mw + j];
                }
            } else {
                for j in 0..mw {
                    orow[j] = 0.5
                        * (tmp_lo[i * mw + j] + tmp_hi[i * mw + j]
                            + tmp_lo[(i - skip) * mw + j]
                            - tmp_hi[(i - skip) * mw + j]);
                }
            }
        });
        cur = out;
    }
    {
        let b = &d.levels[0];
        let (mw, mh, mw2, mh2) = (b.w, b.h, b.w2, b.h2);
        let skip = b.skip;
        let (taps, off) = (DAUB_TAPS, DAUB_OFFSET);
        let fl = &DAUB_SYNTH[0];
        let fh = &DAUB_SYNTH[1];
        let shift = skip * (taps - off - 1);
        let mut tmp_lo = vec![0.0f32; mw * mh2];
        let mut tmp_hi = vec![0.0f32; mw * mh2];
        for ch in 0..2 {
            let (slo, shi, dst): (&[f32], &[f32], &mut [f32]) = if ch == 0 {
                (&b.h2v, &b.h3, &mut tmp_hi)
            } else {
                (&cur, &b.h1, &mut tmp_lo)
            };
            dst.par_chunks_mut(mw).enumerate().for_each(|(k, drow)| {
                for i in 0..mw {
                    let i_src = (i + shift) / 2;
                    let begin = (i + shift) % 2;
                    let bulk = i > skip * taps && i < mw.saturating_sub(skip * taps);
                    let mut tot = 0.0f32;
                    let mut j = begin;
                    let mut l = 0usize;
                    while j < taps {
                        let (p1, p2) = if bulk {
                            (slo[k * mw2 + i_src - l], shi[k * mw2 + i_src - l])
                        } else {
                            let arg =
                                (i_src as isize - l as isize).clamp(0, mw2 as isize - 1) as usize;
                            (slo[k * mw2 + arg], shi[k * mw2 + arg])
                        };
                        tot += fl[j] * p1 + fh[j] * p2;
                        j += 2;
                        l += skip;
                    }
                    drow[i] = tot;
                }
            });
        }
        let mut out = vec![0.0f32; mw * mh];
        out.par_chunks_mut(mw).enumerate().for_each(|(i, orow)| {
            let i_src = (i + shift) / 2;
            let begin = (i + shift) % 2;
            let bulk = i > skip * taps && i < mh.saturating_sub(skip * taps);
            for k in 0..mw {
                let mut tot = 0.0f32;
                let mut j = begin;
                let mut l = 0usize;
                while j < taps {
                    let (p1, p2) = if bulk {
                        (
                            tmp_lo[(i_src - l) * mw + k],
                            tmp_hi[(i_src - l) * mw + k],
                        )
                    } else {
                        let arg =
                            (i_src as isize - l as isize).clamp(0, mh2 as isize - 1) as usize;
                        (tmp_lo[arg * mw + k], tmp_hi[arg * mw + k])
                    };
                    tot += fl[j] * p1 + fh[j] * p2;
                    j += 2;
                    l += skip;
                }
                orow[k] = 4.0 * tot;
            }
        });
        out
    }
}

// ---------------------------------------------------------------- shrink 工具

fn mad_rgb(data: &[f32]) -> f32 {
    let n = data.len();
    if n <= 1 {
        return 0.0;
    }
    // 直方图分块并行建，最后合并（整数计数，合并顺序无影响）
    const CHUNK: usize = 1 << 16;
    let histo: Vec<u32> = data
        .par_chunks(CHUNK)
        .fold(
            || vec![0u32; 65536],
            |mut h, chunk| {
                for &v in chunk {
                    h[(v.abs() as usize).min(65535)] += 1;
                }
                h
            },
        )
        .reduce(
            || vec![0u32; 65536],
            |mut a, b| {
                for (x, y) in a.iter_mut().zip(b) {
                    *x += y;
                }
                a
            },
        );
    let half = (n / 2) as u32;
    let mut count = 0u32;
    let mut median = 0usize;
    while count < half {
        count += histo[median];
        median += 1;
    }
    let count_ = count - histo[median - 1];
    ((median - 1) as f32 + (half as f32 - count_ as f32) / ((count - count_) as f32))
        / 0.6745
}

/// boxblur.h 的盒平均（src 只读、dst 写；d 可与 s 同址，内部先落 temp）
fn boxblur(src: &[f32], dst: &mut [f32], radx: usize, rady: usize, w: usize, h: usize) {
    let (w, h) = (w.max(1), h.max(1));
    let radx = radx.min((w - 1) / 2);
    let rady = rady.min((h - 1) / 2);
    let mut temp = vec![0.0f32; w * h];
    if radx == 0 {
        temp[..w * h].copy_from_slice(&src[..w * h]);
    } else {
        temp.par_chunks_mut(w).enumerate().for_each(|(row, trow)| {
            let base = row * w;
            let mut len = radx + 1;
            trow[0] = src[base] / len as f32;
            for j in 1..=radx {
                trow[0] += src[base + j] / len as f32;
            }
            for col in 1..=radx {
                trow[col] =
                    (trow[col - 1] * len as f32 + src[base + col + radx]) / (len + 1) as f32;
                len += 1;
            }
            for col in radx + 1..w - radx {
                trow[col] = trow[col - 1]
                    + (src[base + col + radx] - src[base + col - radx - 1]) / len as f32;
            }
            for col in w - radx..w {
                trow[col] = (trow[col - 1] * len as f32 - src[base + col - radx - 1])
                    / (len - 1) as f32;
                len -= 1;
            }
        });
    }
    if rady == 0 {
        dst[..w * h].copy_from_slice(&temp[..w * h]);
    } else {
        // 垂直递推按列独立：分列带并行，带内用连续缓冲
        const BAND: usize = 64;
        let nbands = (w + BAND - 1) / BAND;
        let bands: Vec<Vec<f32>> = (0..nbands)
            .into_par_iter()
            .map(|blk| {
                let x0 = blk * BAND;
                let n = (w - x0).min(BAND);
                let mut b = vec![0.0f32; h * n];
                for k in 0..n {
                    let col = x0 + k;
                    let mut len = rady + 1;
                    b[k] = temp[col] / len as f32;
                    for i in 1..=rady {
                        b[k] += temp[i * w + col] / len as f32;
                    }
                    for row in 1..=rady {
                        b[row * n + k] = (b[(row - 1) * n + k] * len as f32
                            + temp[(row + rady) * w + col])
                            / (len + 1) as f32;
                        len += 1;
                    }
                    for row in rady + 1..h - rady {
                        b[row * n + k] = b[(row - 1) * n + k]
                            + (temp[(row + rady) * w + col] - temp[(row - rady - 1) * w + col])
                                / len as f32;
                    }
                    for row in h - rady..h {
                        b[row * n + k] = (b[(row - 1) * n + k] * len as f32
                            - temp[(row - rady - 1) * w + col])
                            / (len - 1) as f32;
                        len -= 1;
                    }
                }
                b
            })
            .collect();
        for (blk, b) in bands.iter().enumerate() {
            let x0 = blk * BAND;
            let n = (w - x0).min(BAND);
            for row in 0..h {
                dst[row * w + x0..row * w + x0 + n]
                    .copy_from_slice(&b[row * n..row * n + n]);
            }
        }
    }
}

/// ShrinkAllL（ipdenoise.cc:131）
fn shrink_all_l(
    coeff: &mut [f32],
    w: usize,
    h: usize,
    level: usize,
    mad_l: f32,
    noisevarlum: &[f32],
    eps: f32,
    scale: f64,
) {
    let n = w * h;
    let level_factor = mad_l * 5.0 / (level + 1) as f32;
    let mut sfave = vec![0.0f32; n];
    let mut sfaved = vec![0.0f32; n];
    sfave.par_iter_mut().enumerate().for_each(|(i, s)| {
        let mag = sqr(coeff[i]);
        let nv = level_factor * noisevarlum[i];
        *s = mag / (mag + nv * (-mag / (9.0 * nv)).exp() + eps);
    });
    let blur_rad = (((level + 2) as f64 / scale) as usize).max(1);
    boxblur(&sfave, &mut sfaved, blur_rad, blur_rad, w, h);
    coeff.par_iter_mut().enumerate().for_each(|(i, c)| {
        let sf = sfave[i];
        *c *= (sqr(sfaved[i]) + sqr(sf)) / (sfaved[i] + sf + eps);
    });
}

/// ShrinkAllAB（ipdenoise.cc:239），L 系数作引导
#[allow(clippy::too_many_arguments)]
fn shrink_all_ab(
    lcoeff: &[f32],
    abcoeff: &mut [f32],
    w: usize,
    h: usize,
    level: usize,
    mad_l: f32,
    noisevarchrom: &[f32],
    noisevar_ab_in: f32,
    use_noise_c_curve: bool,
    autoch: bool,
    madab_in: Option<f32>,
    eps: f32,
    scale: f64,
) {
    let n = w * h;
    let mut noisevar_ab = noisevar_ab_in;
    if autoch && noisevar_ab <= 0.001 {
        noisevar_ab = 0.02;
    }
    let mut madab = match madab_in {
        Some(v) => v,
        None => sqr(mad_rgb(&abcoeff[..n])),
    };
    if noisevar_ab > 0.001 {
        // ipdenoise.cc:273 —— useNoiseCCurve 时不再乘 noisevar_ab
        if !use_noise_c_curve {
            madab *= noisevar_ab;
        }
        let mut sfave = vec![0.0f32; n];
        let mut sfaved = vec![0.0f32; n];
        sfave.par_iter_mut().enumerate().for_each(|(i, s)| {
            let mag_l = sqr(lcoeff[i]);
            let mag_ab = sqr(abcoeff[i]);
            *s = 1.0 - (-(mag_ab / (noisevarchrom[i] * madab)) - (mag_l / (9.0 * mad_l))).exp();
        });
        let blur_rad = (((level + 2) as f64 / scale) as usize).max(1);
        boxblur(&sfave, &mut sfaved, blur_rad, blur_rad, w, h);
        abcoeff.par_iter_mut().enumerate().for_each(|(i, c)| {
            let sfab = sfave[i];
            *c *= (sqr(sfaved[i]) + sqr(sfab)) / (sfaved[i] + sfab + eps);
        });
    }
}

fn d_l_coeff(levels: &[Level], lvl: usize, dir: usize) -> &[f32] {
    let b = &levels[lvl];
    match dir {
        0 => &b.h1,
        1 => &b.h2v,
        _ => &b.h3,
    }
}

/// WaveletDenoiseAll_BiShrinkL（ipdenoise.cc:366）：逆序 0..min(5)；
/// maxlvl-1 级走 ShrinkAllL，其余级是同一公式的内联版
fn bi_shrink_l(d: &mut Decomp, noisevarlum: &[f32], mad_l: &[[f32; 3]], scale: f64, eps: f32) {
    let maxlvl = d.levels.len().min(5);
    for lvl in (0..maxlvl).rev() {
        let b = &mut d.levels[lvl];
        let (w, h) = (b.w2, b.h2);
        for dir in 0..3 {
            let coeff: &mut [f32] = match dir {
                0 => &mut b.h1,
                1 => &mut b.h2v,
                _ => &mut b.h3,
            };
            shrink_all_l(coeff, w, h, lvl, mad_l[lvl][dir], noisevarlum, eps, scale);
        }
    }
}

/// WaveletDenoiseAll_BiShrinkAB（ipdenoise.cc:534）：madab 全级预算，
/// 最后一级用 ShrinkAllAB(预算值)，其余级 sqr(1-exp(...)) 直乘
#[allow(clippy::too_many_arguments)]
fn bi_shrink_ab(
    ab: &mut Decomp,
    llevels: &[Level],
    mad_l: &[[f32; 3]],
    noisevarchrom: &[f32],
    noisevar_ab_in: f32,
    use_noise_c_curve: bool,
    autoch: bool,
    eps: f32,
    scale: f64,
) {
    let maxlvl = ab.levels.len();
    let mut noisevar_ab = noisevar_ab_in;
    if autoch && noisevar_ab <= 0.001 {
        noisevar_ab = 0.02;
    }
    let mut madab = vec![[0f32; 3]; maxlvl];
    for lvl in 0..maxlvl {
        let b = &ab.levels[lvl];
        let n = b.w2 * b.h2;
        madab[lvl][0] = sqr(mad_rgb(&b.h1[..n]));
        madab[lvl][1] = sqr(mad_rgb(&b.h2v[..n]));
        madab[lvl][2] = sqr(mad_rgb(&b.h3[..n]));
    }
    for lvl in (0..maxlvl).rev() {
        let (w, h) = (ab.levels[lvl].w2, ab.levels[lvl].h2);
        let n = w * h;
        for dir in 0..3 {
            let lcoeff = d_l_coeff(llevels, lvl, dir);
            if lvl == maxlvl - 1 {
                let b = &mut ab.levels[lvl];
                let coeff: &mut [f32] = match dir {
                    0 => &mut b.h1,
                    1 => &mut b.h2v,
                    _ => &mut b.h3,
                };
                shrink_all_ab(
                    &lcoeff[..n],
                    coeff,
                    w,
                    h,
                    lvl,
                    mad_l[lvl][dir],
                    noisevarchrom,
                    noisevar_ab,
                    use_noise_c_curve,
                    autoch,
                    Some(madab[lvl][dir]),
                    eps,
                    scale,
                );
            } else {
                let mad_lr = mad_l[lvl][dir];
                let mad_abr = if use_noise_c_curve {
                    noisevar_ab * madab[lvl][dir]
                } else {
                    sqr(noisevar_ab) * madab[lvl][dir]
                };
                if noisevar_ab > 0.001 {
                    let b = &mut ab.levels[lvl];
                    let coeff: &mut [f32] = match dir {
                        0 => &mut b.h1,
                        1 => &mut b.h2v,
                        _ => &mut b.h3,
                    };
                    for i in 0..n {
                        let mag_l = sqr(lcoeff[i]);
                        let mag_ab = sqr(coeff[i]);
                        coeff[i] *= sqr(
                            1.0 - (-(mag_ab / (noisevarchrom[i] * mad_abr)) - (mag_l / (9.0 * mad_lr)))
                                .exp(),
                        );
                    }
                }
            }
        }
    }
}

/// WaveletDenoiseAllL（ipdenoise.cc:699）：正序 0..min(5)
fn denoise_all_l(d: &mut Decomp, noisevarlum: &[f32], mad_l: &[[f32; 3]], scale: f64, eps: f32) {
    let maxlvl = d.levels.len().min(5);
    for lvl in 0..maxlvl {
        let b = &mut d.levels[lvl];
        let (w, h) = (b.w2, b.h2);
        for dir in 0..3 {
            let coeff: &mut [f32] = match dir {
                0 => &mut b.h1,
                1 => &mut b.h2v,
                _ => &mut b.h3,
            };
            shrink_all_l(coeff, w, h, lvl, mad_l[lvl][dir], noisevarlum, eps, scale);
        }
    }
}

/// WaveletDenoiseAllAB（ipdenoise.cc:757）：正序全级，madab 每级重算
#[allow(clippy::too_many_arguments)]
fn denoise_all_ab(
    ab: &mut Decomp,
    llevels: &[Level],
    mad_l: &[[f32; 3]],
    noisevarchrom: &[f32],
    noisevar_ab: f32,
    use_noise_c_curve: bool,
    autoch: bool,
    eps: f32,
    scale: f64,
) {
    let maxlvl = ab.levels.len();
    for lvl in 0..maxlvl {
        let (w, h) = (ab.levels[lvl].w2, ab.levels[lvl].h2);
        let n = w * h;
        for dir in 0..3 {
            let lcoeff = d_l_coeff(llevels, lvl, dir);
            let b = &mut ab.levels[lvl];
            let coeff: &mut [f32] = match dir {
                0 => &mut b.h1,
                1 => &mut b.h2v,
                _ => &mut b.h3,
            };
            shrink_all_ab(
                &lcoeff[..n],
                coeff,
                w,
                h,
                lvl,
                mad_l[lvl][dir],
                noisevarchrom,
                noisevar_ab,
                use_noise_c_curve,
                autoch,
                None,
                eps,
                scale,
            );
        }
    }
}

// ---------------------------------------------------------------- guided smoothing

/// getBilinearValue（rescale.h:28）：左上对齐（x_src = x_dst * scale）
fn bilinear_at(src: &[f32], w: usize, h: usize, x: f32, y: f32) -> f32 {
    let xi = (x as usize).min(w - 1);
    let yi = (y as usize).min(h - 1);
    let xf = x - xi as f32;
    let yf = y - yi as f32;
    let xi1 = (xi + 1).min(w - 1);
    let yi1 = (yi + 1).min(h - 1);
    let bl = src[yi * w + xi];
    let br = src[yi * w + xi1];
    let tl = src[yi1 * w + xi];
    let tr = src[yi1 * w + xi1];
    let b = xf * br + (1.0 - xf) * bl;
    let t = xf * tr + (1.0 - xf) * tl;
    yf * t + (1.0 - yf) * b
}

fn rescale_bilinear(src: &[f32], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<f32> {
    let mut dst = vec![0.0f32; dw * dh];
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return dst;
    }
    let col_scale = sw as f32 / dw as f32;
    let row_scale = sh as f32 / dh as f32;
    dst.par_chunks_mut(dw).enumerate().for_each(|(y, drow)| {
        let ymrs = y as f32 * row_scale;
        for x in 0..dw {
            drow[x] = bilinear_at(src, sw, sh, x as f32 * col_scale, ymrs);
        }
    });
    dst
}

/// box_mean（guidedfilter.cc:88）：窗口在边界收缩，双精度累加
fn box_mean(src: &[f32], dst: &mut [f32], rad: usize, w: usize, h: usize) {
    if rad == 0 {
        dst[..w * h].copy_from_slice(&src[..w * h]);
        return;
    }
    let mut tmp = vec![0.0f32; w * h];
    tmp.par_chunks_mut(w).enumerate().for_each(|(y, trow)| {
        let row = &src[y * w..(y + 1) * w];
        let mut acc = 0.0f64;
        for x in 0..=rad.min(w - 1) {
            acc += row[x] as f64;
        }
        for x in 0..w {
            let lo = x.saturating_sub(rad);
            let hi = (x + rad).min(w - 1);
            trow[x] = (acc / (hi - lo + 1) as f64) as f32;
            if x + rad + 1 < w {
                acc += row[x + rad + 1] as f64;
            }
            if x >= rad {
                acc -= row[x - rad] as f64;
            }
        }
    });
    const BAND: usize = 64;
    let nbands = (w + BAND - 1) / BAND;
    let bands: Vec<Vec<f32>> = (0..nbands)
        .into_par_iter()
        .map(|blk| {
            let x0 = blk * BAND;
            let n = (w - x0).min(BAND);
            let mut b = vec![0.0f32; h * n];
            for k in 0..n {
                let col = x0 + k;
                let mut acc = 0.0f64;
                for y in 0..=rad.min(h - 1) {
                    acc += tmp[y * w + col] as f64;
                }
                for y in 0..h {
                    let lo = y.saturating_sub(rad);
                    let hi = (y + rad).min(h - 1);
                    b[y * n + k] = (acc / (hi - lo + 1) as f64) as f32;
                    if y + rad + 1 < h {
                        acc += tmp[(y + rad + 1) * w + col] as f64;
                    }
                    if y >= rad {
                        acc -= tmp[(y - rad) * w + col] as f64;
                    }
                }
            }
            b
        })
        .collect();
    for (blk, b) in bands.iter().enumerate() {
        let x0 = blk * BAND;
        let n = (w - x0).min(BAND);
        for y in 0..h {
            dst[y * w + x0..y * w + x0 + n].copy_from_slice(&b[y * n..y * n + n]);
        }
    }
}

/// calculate_subsampling（guidedfilter.cc:57）
fn calculate_subsampling(w: usize, h: usize, r: usize) -> usize {
    if r == 1 {
        return 1;
    }
    if w.max(h) <= 600 {
        return 1;
    }
    for s in (1..=5).rev() {
        if r % s == 0 {
            return s;
        }
    }
    (r / 2).clamp(2, 4)
}

/// guidedFilter（guidedfilter.cc:175，Fast Guided Filter）
pub(crate) fn guided_filter(
    guide: &[f32],
    src: &[f32],
    dst: &mut [f32],
    r: usize,
    epsilon: f32,
    w: usize,
    h: usize,
) {
    let sub = calculate_subsampling(w, h, r);
    let ws = (w / sub).max(1);
    let hs = (h / sub).max(1);
    let mut i1 = if ws == w && hs == h {
        guide.to_vec()
    } else {
        rescale_bilinear(guide, w, h, ws, hs)
    };
    let mut p1 = if ws == w && hs == h {
        src.to_vec()
    } else {
        rescale_bilinear(src, w, h, ws, hs)
    };
    let n = ws * hs;
    let mut sum_i = 0.0f64;
    let mut sum_p = 0.0f64;
    for k in 0..n {
        sum_i += i1[k] as f64;
        sum_p += p1[k] as f64;
    }
    let off_i = (sum_i / n as f64) as f32;
    let off_p = (sum_p / n as f64) as f32;
    i1.par_iter_mut().zip(p1.par_iter_mut()).for_each(|(a, b)| {
        *a -= off_i;
        *b -= off_p;
    });
    // f_mean：rad = LIM(rad, 0, (min(w,h)-1)/2 - 1)
    let r1 = r / sub;
    let lim = ((ws.min(hs) as isize - 1) / 2 - 1).max(0) as usize;
    let r1 = r1.min(lim);

    let mut mean_i = vec![0.0f32; n];
    box_mean(&i1, &mut mean_i, r1, ws, hs);
    let mut mean_p = vec![0.0f32; n];
    box_mean(&p1, &mut mean_p, r1, ws, hs);

    let mut tmp = vec![0.0f32; n];
    let mut corr_ip: Vec<f32> = i1
        .par_iter()
        .zip(p1.par_iter())
        .map(|(a, b)| a * b)
        .collect();
    box_mean(&corr_ip, &mut tmp, r1, ws, hs);
    corr_ip.copy_from_slice(&tmp);
    let mut corr_i: Vec<f32> = i1.par_iter().map(|a| a * a).collect();
    box_mean(&corr_i, &mut tmp, r1, ws, hs);
    corr_i.copy_from_slice(&tmp);

    let mut a = vec![0.0f32; n];
    let mut bcoef = vec![0.0f32; n];
    a.par_iter_mut()
        .zip(bcoef.par_iter_mut())
        .enumerate()
        .for_each(|(k, (av, bv))| {
            let var_i = corr_i[k] - mean_i[k] * mean_i[k];
            let cov_ip = corr_ip[k] - mean_i[k] * mean_p[k];
            *av = cov_ip / (var_i + epsilon);
            *bv = mean_p[k] - *av * mean_i[k];
        });
    let mut mean_a = vec![0.0f32; n];
    box_mean(&a, &mut mean_a, r1, ws, hs);
    let mut mean_b = vec![0.0f32; n];
    box_mean(&bcoef, &mut mean_b, r1, ws, hs);

    let wa = ws as f32 / w as f32;
    let ha = hs as f32 / h as f32;
    dst.par_chunks_mut(w).enumerate().for_each(|(y, drow)| {
        let ymrs = y as f32 * ha;
        for x in 0..w {
            let ga = bilinear_at(&mean_a, ws, hs, x as f32 * wa, ymrs);
            let gb = bilinear_at(&mean_b, ws, hs, x as f32 * wa, ymrs);
            drow[x] = ga * (guide[y * w + x] - off_i) + gb + off_p;
        }
    });
}

/// sleef.h xlin2log / xlog2lin（标准 exp/ln 近似）
fn xlin2log(x: f32, base: f32) -> f32 {
    (x * (base - 1.0) + 1.0).ln() / base.ln()
}

fn xlog2lin(x: f32, base: f32) -> f32 {
    ((base).powf(x) - 1.0) / (base - 1.0)
}

fn guided_filter_log(guide: &[f32], chan: &mut [f32], r: usize, eps: f32, w: usize, h: usize) {
    chan.par_iter_mut().for_each(|v| {
        *v = xlin2log(v.max(0.0), 10.0);
    });
    let mut out = vec![0.0f32; w * h];
    guided_filter(guide, chan, &mut out, r, eps, w, h);
    chan.par_iter_mut().enumerate().for_each(|(i, v)| {
        *v = xlog2lin(out[i].max(0.0), 10.0);
    });
}

/// ipsmoothing.cc guided_smoothing 的 Channel::C 分支：亮度保原图、色度滤波
fn guided_chroma_smoothing(
    r: &mut [f32],
    g: &mut [f32],
    b: &mut [f32],
    m: &M3,
    radius: usize,
    w: usize,
    h: usize,
) {
    // denoiseGuidedSmoothing 先 normalizeFloatTo1，所以这里已是 0..1 量纲
    let n = w * h;
    let mut guide = vec![0.0f32; n];
    guide.par_iter_mut().enumerate().for_each(|(i, gd)| {
        *gd = xlin2log(rgb_luminance(m, r[i], g[i], b[i]).max(0.0), 10.0);
    });
    let ir = r.to_vec();
    let ig = g.to_vec();
    let ib = b.to_vec();
    guided_filter_log(&guide, r, radius, 0.001, w, h);
    guided_filter_log(&guide, g, radius, 0.001, w, h);
    guided_filter_log(&guide, b, radius, 0.001, w, h);
    r.par_iter_mut()
        .zip(g.par_iter_mut())
        .zip(b.par_iter_mut())
        .enumerate()
        .for_each(|(i, ((rp, gp), bp))| {
            let (iy, _iu, _iv) = rgb2yuv(m, ir[i], ig[i], ib[i]);
            let (oy, ou, ov) = rgb2yuv(m, *rp, *gp, *bp);
            let bump = if oy > 1e-5 { iy / oy } else { 1.0 };
            let (rr, gg, bb) = yuv2rgb(m, iy, ou * bump, ov * bump);
            *rp = rr;
            *gp = gg;
            *bp = bb;
        });
}

// ---------------------------------------------------------------- 主体

pub struct Params {
    pub luminance: f32,
    pub chrominance: f32,
    pub chrominance_rg: f32,
    pub chrominance_by: f32,
    pub aggressive: bool,
    pub smoothing: bool,
    pub guided_radius: usize,
    /// ART [Denoise] Gamma（1..3，默认 1.7）：去噪前进 gamma 编码、出去逆 gamma。
    pub gamma: f32,
    /// false = RGB 工作矩阵（Rec2020），true = Lab（D50 XYZ）。两者共用同一套
    /// rgb2yuv/yuv2rgb 往返，只是工作矩阵不同 → 色度分离口径不同。
    pub lab_mode: bool,
    /// Detail recovery（0..100，默认 50）：把小波缩限抹掉的细节按强度加回。
    pub luminance_detail: f32,
    /// Detail threshold（0..100，默认 0）：残差结构低于此阈值不加回，防把噪声加回。
    pub detail_threshold: f32,
    /// false = Manual（用 chrominance* 三参），true = Automatic（MAD 从图像估色度噪声）。
    pub chroma_auto: bool,
    /// Automatic reduction strength（0..1，默认 1）：自动估计值的整体缩放。
    pub auto_strength: f32,
}

impl Default for Params {
    fn default() -> Self {
        Params {
            luminance: 15.0,
            chrominance: 13.335963249206543,
            chrominance_rg: -2.5834212303161621,
            chrominance_by: 6.3834185600280762,
            aggressive: true,
            smoothing: true,
            guided_radius: 3,
            gamma: GAMMA,
            lab_mode: false,
            luminance_detail: 50.0,
            detail_threshold: 0.0,
            chroma_auto: false,
            auto_strength: 1.0,
        }
    }
}

/// Chrominance=Automatic 的等效简化：从半分辨率采样的 a/b 通道算 MAD，
/// 换算成与 Manual 口径一致的 noisevar 根值（realred/realblue），再乘
/// reduction strength。ART 的 denoiseComputeParams 是带 crop 分析的完整实现，
/// 这里取其核心（色度噪声的鲁棒估计）而不搬 GUI 的裁剪交互。
fn auto_chroma(img: &[[f32; 3]], w: usize, h: usize, m: &M3, strength: f32) -> (f32, f32) {
    let mut a_vals = Vec::with_capacity((w / 2) * (h / 2));
    let mut b_vals = Vec::with_capacity((w / 2) * (h / 2));
    for y in (0..h).step_by(2) {
        for x in (0..w).step_by(2) {
            let px = img[y * w + x];
            let xyz = rgbxyz(m, px[0] * MAXVALF, px[1] * MAXVALF, px[2] * MAXVALF);
            let (aa, bb) = xyz2lab_ab(xyz[0], xyz[1], xyz[2]);
            a_vals.push(aa);
            b_vals.push(bb);
        }
    }
    // MAD（已 /0.6745 归一化成标准差量纲）→ 与 manual 的 /10 口径对齐。
    // Lab a/b 量程约 ±12800，中等纹理 MAD 常在几十~几百，映射到 0..100 的
    // chrominance 尺度时按 /64 缩放，再 /10 得 noisevar 根值。
    let mad_a = mad_rgb(&a_vals) / 64.0;
    let mad_b = mad_rgb(&b_vals) / 64.0;
    let s = strength.clamp(0.0, 1.0);
    ((mad_a / 10.0 * s).max(0.001), (mad_b / 10.0 * s).max(0.001))
}

/// noiseCCurve（ipdenoise.cc:1886 Set）：FlatCurve 两点
/// (0.05,0.50,l=0.35,r=0.35)-(0.35,0.05,l=0.35,r=0.35)，ppn=500，
/// 501 项查表，低于 0.01 夹 0.01。
fn noise_c_curve() -> Vec<f32> {
    // CtrlPoints_set：两点曲线拆成两段二次 Bezier（startLinear/endLinear 均否）
    let p0 = (0.05f64, 0.50f64);
    let p3 = (0.35f64, 0.05f64);
    let (l0, r0, l1, r1) = (0.35f64, 0.35f64, 0.35f64, 0.35f64);
    let xp1 = (p3.0 - p0.0) * r0 + p0.0;
    let xp3 = (p0.0 - p3.0) * l1 + p3.0;
    let xp2 = (xp1 + xp3) / 2.0;
    let yp2 = (p0.1 + p3.1) / 2.0;
    let p1 = (xp1, p0.1);
    let p2 = (xp2, yp2);
    let p4 = (xp3, p3.1);
    // rightTangent+leftTangent = 0.7 <= 1 → 不合并端点

    let dist = |a: (f64, f64), b: (f64, f64)| ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt();
    let len1 = dist(p0, p1) + dist(p1, p2);
    let len2 = dist(p2, p4) + dist(p4, p3);
    let total = len1 + len2;
    let ppn = 500.0f64;

    let mut px: Vec<f64> = Vec::new();
    let mut py: Vec<f64> = Vec::new();
    px.push(0.0);
    py.push(p0.1);
    px.push(p0.0);
    py.push(p0.1);
    for (a, b, c, l) in [(p0, p1, p2, len1), (p2, p4, p3, len2)] {
        let npts = ((ppn * l / total) as i32).max(1);
        let inc = 1.0 / (npts - 1) as f64;
        for k in 1..npts - 1 {
            let t = k as f64 * inc;
            let tr = 1.0 - t;
            px.push(tr * tr * a.0 + 2.0 * tr * t * b.0 + t * t * c.0);
            py.push(tr * tr * a.1 + 2.0 * tr * t * b.1 + t * t * c.1);
        }
        px.push(c.0);
        py.push(c.1);
    }
    px.push(3.0);
    py.push(p3.1);

    let mut v = Vec::with_capacity(501);
    for i in 0..501 {
        let mut t = i as f64 / 500.0;
        // FlatCurve::getVal：低于第一个控制点(0.05)时回落到末段，即末值 0.05
        if t < 0.05 {
            t += 1.0;
        }
        let (mut lo, mut hi) = (0usize, px.len() - 1);
        while hi > 1 + lo {
            let k = (hi + lo) / 2;
            if px[k] > t {
                hi = k;
            } else {
                lo = k;
            }
        }
        let y = py[lo] + (t - px[lo]) * (py[lo + 1] - py[lo]) / (px[lo + 1] - px[lo]);
        v.push((y as f32).max(0.01));
    }
    v
}

fn noise_c_lookup(curve: &[f32], index: f32) -> f32 {
    let n = curve.len();
    let maxsf = (n - 2) as f32;
    if index < 0.0 || index.is_nan() {
        return curve[0];
    }
    let mut idx = index as i32;
    if index > maxsf {
        idx = (n - 2) as i32;
    }
    let d = index - idx as f32;
    curve[idx as usize] + (curve[idx as usize + 1] - curve[idx as usize]) * d
}

/// 整链：工作空间 RGB（0..1，Rec2020 线性）就地降噪。
pub fn run(img: &mut [[f32; 3]], w: usize, h: usize, m: &M3, p: &Params) {
    if w < 128 || h < 128 || std::env::var_os("XSEE_ART_NO_DENOISE").is_some() {
        return;
    }
    let timing = std::env::var_os("XSEE_ART_TIME").is_some();
    let t_all = std::time::Instant::now();
    let mut t_stage = std::time::Instant::now();
    macro_rules! mark {
        ($name:expr) => {
            if timing {
                eprintln!("denoise {:>10}: {:7.3}s", $name, t_stage.elapsed().as_secs_f64());
                t_stage = std::time::Instant::now();
            }
        };
    }
    let scale = 1.0f64;
    let eps = 0.01f32;
    let nr_high = p.aggressive;
    let qhigh_factor = if nr_high { 1.0f32 / 0.9 } else { 1.0 };

    let noisevar_l = sqr((p.luminance / 125.0) * (1.0 + p.luminance / 25.0));
    let denoise_luminance = noisevar_l > 0.00001;

    // Chrominance Method：Manual 用三参；Automatic 用半分辨率 a/b 的 MAD 估计
    // 色度噪声（ART denoiseComputeParams 的等效简化口径），再乘 reduction strength。
    let (mut realred, mut realblue) = if p.chroma_auto {
        auto_chroma(img, w, h, m, p.auto_strength)
    } else {
        let interm_med = p.chrominance / 10.0;
        let interm_red = if p.chrominance_rg > 0.0 {
            p.chrominance_rg / 10.0
        } else {
            p.chrominance_rg / 7.0
        };
        let interm_blue = if p.chrominance_by > 0.0 {
            p.chrominance_by / 10.0
        } else {
            p.chrominance_by / 7.0
        };
        (interm_med + interm_red, interm_med + interm_blue)
    };
    if realred <= 0.0 {
        realred = 0.001;
    }
    if realblue <= 0.0 {
        realblue = 0.001;
    }
    let noisevar_ab_r = sqr(realred);
    let noisevar_ab_b = sqr(realblue);
    let levwav = wavelet_levels(realred, realblue, nr_high, scale, w, h);

    let gam = p.gamma.clamp(1.0, 3.0);
    let gamthresh = GAMMA_THRESH;
    let gamslope = ((gamthresh.ln() as f64 / gam as f64).exp() as f32) / gamthresh;
    let gamcurve = gamma_lut(gam, gamthresh, gamslope);
    let igam = 1.0 / gam;
    let igamthresh = gamthresh * gamslope;
    let igamslope = 1.0 / gamslope;
    let igamcurve = gamma_lut(igam, igamthresh, igamslope);

    // phase 1a：半分辨率噪声图
    let w2 = (w + 1) / 2;
    let h2 = (h + 1) / 2;
    let nccurve = noise_c_curve();
    let max_nvab = noisevar_ab_b.max(noisevar_ab_r);
    let cn100 = sqr(1.0 + 4.0 * noise_c_lookup(&nccurve, 100.0 / 60.0));
    let mut noisevarlum = vec![0.0f32; w2 * h2];
    let mut noisevarchrom = vec![0.0f32; w2 * h2];
    noisevarlum
        .par_chunks_mut(w2)
        .zip(noisevarchrom.par_chunks_mut(w2))
        .enumerate()
        .for_each(|(ii, (lv, cv))| {
            let si = ii * 2;
            for jj in 0..w2 {
                let sj = jj * 2;
                let px = img[si * w + sj];
                let xyz = rgbxyz(m, px[0] * MAXVALF, px[1] * MAXVALF, px[2] * MAXVALF);
                let (aa, bb) = xyz2lab_ab(xyz[0], xyz[1], xyz[2]);
                let cn = (aa * aa + bb * bb).sqrt();
                let ccalc = if cn > 100.0 {
                    sqr(1.0 + 4.0 * noise_c_lookup(&nccurve, cn / 60.0))
                } else {
                    cn100
                };
                lv[jj] = noisevar_l;
                cv[jj] = max_nvab * ccalc;
            }
        });
    mark!("noise map");

    // phase 1b：gamma LUT + RGB→YUV（a 存 r-Y，b 存 Y-b）
    let n = w * h;
    let mut pl = vec![0.0f32; n];
    let mut pa = vec![0.0f32; n];
    let mut pb = vec![0.0f32; n];
    {
        let src_img: &[[f32; 3]] = img;
        pl.par_chunks_mut(w)
            .zip(pa.par_chunks_mut(w))
            .zip(pb.par_chunks_mut(w))
            .enumerate()
            .for_each(|(i, ((lr, ar), br))| {
                let row = &src_img[i * w..(i + 1) * w];
                for j in 0..w {
                    let px = row[j];
                    let x = apply_gamma(&gamcurve, px[0] * MAXVALF, gam, gamthresh, gamslope);
                    let y = apply_gamma(&gamcurve, px[1] * MAXVALF, gam, gamthresh, gamslope);
                    let z = apply_gamma(&gamcurve, px[2] * MAXVALF, gam, gamthresh, gamslope);
                    let (yy, u, v) = rgb2yuv(m, x, y, z);
                    lr[j] = yy;
                    ar[j] = v;
                    br[j] = u;
                }
            });
    }

    // detail recovery 需要未去噪的 L 平面：在重建覆盖 pl 前留一份快照。
    let detail_recover = p.luminance_detail > 0.0 && denoise_luminance;
    let l_orig = if detail_recover { Some(pl.clone()) } else { None };

    // phases 2-6：L 分解 → madL → a/b 分解缩限重建 → L 缩限重建
    let mut ldec = decomposition(&pl, w, h, levwav);
    mark!("fill yuv+L dec");
    let mut mad_l = [[0.0f32; 3]; 8];
    for lvl in 0..ldec.levels.len().min(8) {
        let bb = &ldec.levels[lvl];
        let nn = bb.w2 * bb.h2;
        mad_l[lvl][0] = sqr(mad_rgb(&bb.h1[..nn]));
        mad_l[lvl][1] = sqr(mad_rgb(&bb.h2v[..nn]));
        mad_l[lvl][2] = sqr(mad_rgb(&bb.h3[..nn]));
    }
    mark!("madL");

    for ch in 0..2 {
        let noisevar_ab = if ch == 0 { noisevar_ab_r } else { noisevar_ab_b };
        let mut abdec = if ch == 0 {
            decomposition(&pa, w, h, levwav)
        } else {
            decomposition(&pb, w, h, levwav)
        };
        if nr_high {
            bi_shrink_ab(
                &mut abdec,
                &ldec.levels,
                &mad_l,
                &noisevarchrom,
                noisevar_ab,
                true,
                true,
                eps,
                scale,
            );
        }
        denoise_all_ab(
            &mut abdec,
            &ldec.levels,
            &mad_l,
            &noisevarchrom,
            noisevar_ab,
            true,
            true,
            eps,
            scale,
        );
        let out = reconstruct(&mut abdec);
        if ch == 0 {
            pa.copy_from_slice(&out);
        } else {
            pb.copy_from_slice(&out);
        }
        mark!(if ch == 0 { "ab ch0" } else { "ab ch1" });
    }

    if denoise_luminance {
        if nr_high {
            bi_shrink_l(&mut ldec, &noisevarlum, &mad_l, scale, eps);
        }
        denoise_all_l(&mut ldec, &noisevarlum, &mad_l, scale, eps);
        let out = reconstruct(&mut ldec);
        pl.copy_from_slice(&out);
    }

    // Detail recovery（ipsharpen 无关，属 ipdenoise phase 7）：小波缩限把高频
    // 细节连同噪声一起抹掉，这里把"原始 L - 去噪 L"的残差按结构门控加回。
    // ART 用 sliding-window 64×64 DCT + 邻域平均权重做鲁棒结构估计；等效写法
    // 在空间域做：box blur 残差得结构邻域 nbr，再用 1-exp(-nbr²/nv) 门控，
    // 只有成片的结构才加回、孤立噪声被压住。detail=强度，threshold=门控阈值。
    if let Some(ref orig) = l_orig {
        let gain = (p.luminance_detail / 100.0).clamp(0.0, 1.0);
        let mut resid = vec![0.0f32; n];
        resid.par_iter_mut().zip(orig.par_iter()).zip(pl.par_iter())
            .for_each(|((r, o), d)| { *r = o - d; });
        let mut nbr = vec![0.0f32; n];
        boxblur(&resid, &mut nbr, 2, 2, w, h);
        // 阈值 0..100 → 噪声方差 (thr*20)^2；thr=0 时取很小值近似全通。
        let tv = p.detail_threshold.clamp(0.0, 100.0) * 20.0;
        let nv = (tv * tv).max(16.0);
        pl.par_iter_mut().zip(resid.par_iter()).zip(nbr.par_iter())
            .for_each(|((d, r), nb)| {
                let factor = 1.0f32 - (-nb * nb / nv).exp();
                *d += r * factor * gain;
            });
    }
    mark!("L shrink+recon");

    // phase 8：色度回补 + 逆 YUV + 逆 gamma
    img.par_iter_mut().enumerate().for_each(|(i, o)| {
        let (mut a, mut b) = (pa[i], pb[i]);
        let c_h = (a * a + b * b).sqrt();
        if c_h > 3000.0 {
            a *= 1.0 + qhigh_factor * realred / 100.0;
            b *= 1.0 + qhigh_factor * realblue / 100.0;
        }
        let (x, y, z) = yuv2rgb(m, pl[i], b, a);
        *o = [
            apply_igamma(&igamcurve, x, gam, igamthresh, igamslope) / MAXVALF,
            apply_igamma(&igamcurve, y, gam, igamthresh, igamslope) / MAXVALF,
            apply_igamma(&igamcurve, z, gam, igamthresh, igamslope) / MAXVALF,
        ];
    });

    // finalSmoothing：denoiseGuidedSmoothing（0..1 量纲）
    if p.smoothing && p.guided_radius > 0 {
        let mut r: Vec<f32> = img.iter().map(|q| q[0]).collect();
        let mut g: Vec<f32> = img.iter().map(|q| q[1]).collect();
        let mut b: Vec<f32> = img.iter().map(|q| q[2]).collect();
        guided_chroma_smoothing(&mut r, &mut g, &mut b, m, p.guided_radius, w, h);
        for i in 0..n {
            img[i] = [r[i], g[i], b[i]];
        }
    }
    mark!("phase8+guided");
    if timing {
        eprintln!("denoise total      : {:7.3}s", t_all.elapsed().as_secs_f64());
    }
}

fn wavelet_levels(realred: f32, realblue: f32, high: bool, scale: f64, w: usize, h: usize) -> usize {
    let maxreal = realred.max(realblue);
    let mut levwav = if maxreal < 8.0 {
        5
    } else if maxreal < 10.0 {
        6
    } else if maxreal < 15.0 {
        7
    } else {
        8
    };
    if high {
        levwav += 2;
    }
    levwav = levwav.min(8);
    levwav = ((levwav as i32) - (scale.ln().ceil() as i32)).max(5) as usize;
    let minsize = w.min(h);
    let maxlev2 = if minsize < 16 {
        3
    } else if minsize < 32 {
        4
    } else if minsize < 64 {
        5
    } else if minsize < 128 {
        6
    } else if minsize < 256 {
        7
    } else {
        8
    };
    levwav.min(maxlev2)
}
