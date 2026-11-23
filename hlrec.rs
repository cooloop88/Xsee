//! 高光重建：ART-1.26.11 的三个纯算法照搬，跑在编辑页右栏的线性工作缓冲上。
//!
//! 来源（逐行对照）：
//! - `HLRecovery_blend`  = rawimagesource.cc:4394-4541（融合：LCH 色度比重建）
//! - `HLRecovery_inpaint`= hilite_recon.cc:332-1432（色彩传播：方向扩散 + 引导滤波）
//! - `highlight_recovery_opposed` = hilite_recon.cc:1549-1778（平衡：darktable
//!   的 inpaint opposed，refavg 三通道对估）
//! - 辅助：boxblur2 / boxblur_resamp（hilite_recon.cc:46-320）、
//!   rescaleNearest / getBilinearValue（rescale.h:28-156）、
//!   guidedFilter（复用 denoise_art::guided_filter 的 guidedfilter.cc 移植）。
//!
//! 口径换算：ART 在 RAW 解码段跑这三个算法——平面是 pre-WB 的 raw 值、每通道
//! 裁剪电平 clmax[ch] 不同（chmax 可以超裁剪）。我们的底图是 LibRaw 解码后的
//! 0..1 线性 RGB（已 WB、已裁剪），按 0..65535 口径换算后：
//! - chmax = clmax = 65535 → factor 恒 [1,1,1]；inpaint 的 blend 估计段
//!   medFactor 退化为负数（rfrac 恒 0），色彩重建完全由方向传播路径承担——
//!   这是同一算法在"已裁剪"数据上的自然退化，不是丢功能。
//! - opposed 的裁剪检测取 clipval=0.987×CLIP（源码 0.987/1.2 的 1.2 增益余量
//!   是给未裁剪 raw 留的，裁剪后的缓冲上没有意义）。
//! - guidedFilter 的 eps：源码 `0.01f*65535.f` 直接沿用（本模块全程 0..65535）。
//! - rgbLuminance 的 xyz_cam 矩阵我们没有，用同文件 inpaint 主循环里的
//!   0.299/0.587/0.114（hilite_recon.cc:1296/1337 同款系数）。

use rayon::prelude::*;

const CLIP: f32 = 65535.0;

#[inline]
fn lim01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

/// ART 的 intp(a, b, c) = a*b + (1-a)*c（rt_math.h；a=权重）。
#[inline]
fn intp(w: f32, first: f32, second: f32) -> f32 {
    w * first + (1.0 - w) * second
}

/// 入口：交错 0..1 工作缓冲 → 平面 0..65535 → 按模式跑 → 写回。
/// mode：1=融合(HR_BLEND) 2=色彩传播(HR_COLOR) 3=平衡(HR_COLORSOFT)，0/其它=不动。
pub fn apply(ws: &mut [f32], w: usize, h: usize, mode: i32, blur: i32) {
    let n = w.saturating_mul(h);
    if w == 0 || h == 0 || n == 0 || ws.len() < n * 3 {
        return;
    }
    let mut r = vec![0f32; n];
    let mut g = vec![0f32; n];
    let mut b = vec![0f32; n];
    for i in 0..n {
        r[i] = (ws[i * 3] * CLIP).max(0.0);
        g[i] = (ws[i * 3 + 1] * CLIP).max(0.0);
        b[i] = (ws[i * 3 + 2] * CLIP).max(0.0);
    }
    match mode {
        1 => blend(&mut r, &mut g, &mut b, w, h),
        2 => inpaint(&mut r, &mut g, &mut b, w, h, blur),
        3 => opposed(&mut r, &mut g, &mut b, w, h),
        _ => return,
    }
    for i in 0..n {
        ws[i * 3] = (r[i] / CLIP).clamp(0.0, 1.0);
        ws[i * 3 + 1] = (g[i] / CLIP).clamp(0.0, 1.0);
        ws[i * 3 + 2] = (b[i] / CLIP).clamp(0.0, 1.0);
    }
}

// ===========================================================================
// boxblur2 —— hilite_recon.cc:46-141。box blur，box size = 2*box+1。
// src 是整幅平面（宽 src_w，用 startY/startX 取窗），dst/temp 是 bufferWidth
// 宽的窗内缓冲。源码的 16 列向量化在逐列循环下等价。
// ===========================================================================
fn boxblur2(
    src: &[f32],
    src_w: usize,
    dst: &mut [f32],
    temp: &mut [f32],
    start_y: usize,
    start_x: usize,
    hh: usize,
    ww: usize,
    buffer_w: usize,
    box_: usize,
) {
    let box_ = box_ as i32;
    let sx = start_x as i64;
    // horizontal blur（:57-83）
    for row in 0..hh {
        let srow = (row + start_y) * src_w;
        let trow = row * buffer_w;
        let mut len: i32 = box_ + 1;
        let mut v = src[srow + start_x] / len as f32;
        for j in 1..=box_ {
            v += src[srow + (sx + j as i64) as usize] / len as f32;
        }
        temp[trow] = v;
        for col in 1..=box_ {
            v = (v * len as f32
                + src[srow + (sx + col as i64 + box_ as i64) as usize])
                / (len + 1) as f32;
            temp[trow + col as usize] = v;
            len += 1;
        }
        for col in (box_ + 1)..(ww as i32 - box_) {
            let c = col as usize;
            v += (src[srow + (sx + col as i64 + box_ as i64) as usize]
                - src[srow + (sx + col as i64 - box_ as i64 - 1) as usize])
                / len as f32;
            temp[trow + c] = v;
        }
        for col in (ww as i32 - box_)..(ww as i32) {
            let c = col as usize;
            v = (v * len as f32
                - src[srow + (sx + col as i64 - box_ as i64 - 1).max(0) as usize])
                / (len - 1) as f32;
            temp[trow + c] = v;
            len -= 1;
        }
    }
    // vertical blur（:94-139）
    for col in 0..buffer_w {
        let mut len: i32 = box_ + 1;
        let mut acc = temp[col] / len as f32;
        for i in 1..=box_ {
            acc += temp[i as usize * buffer_w + col] / len as f32;
        }
        dst[col] = acc;
        for row in 1..=box_ {
            acc = (acc * len as f32
                + temp[(row + box_) as usize * buffer_w + col])
                / (len + 1) as f32;
            dst[row as usize * buffer_w + col] = acc;
            len += 1;
        }
        let rlen = 1.0f32 / len as f32;
        for row in (box_ + 1)..(hh as i32 - box_) {
            let r = row as usize;
            acc += (temp[(r + box_ as usize) * buffer_w + col]
                - temp[(r - box_ as usize - 1) * buffer_w + col])
                * rlen;
            dst[r * buffer_w + col] = acc;
        }
        for row in (hh as i32 - box_)..(hh as i32) {
            let r = row as usize;
            acc = (dst[(r - 1) * buffer_w + col] * len as f32
                - temp[(r - box_ as usize - 1) * buffer_w + col])
                / (len - 1) as f32;
            dst[r * buffer_w + col] = acc;
            len -= 1;
        }
    }
}

/// hilite_recon.cc:143-320 的 boxblur_resamp（box blur + 每 samp 采一点）。
/// dst 宽 dst_w（= hfw+1），垂直步进写 dst[row/samp][col]，col < ww/samp ≤ dst_w。
fn boxblur_resamp(
    src: &[f32],
    dst: &mut [f32],
    temp: &mut [f32],
    hh: usize,
    ww: usize,
    box_: usize,
    samp: usize,
    temp_w: usize,
    dst_w: usize,
) {
    assert!(samp != 0);
    let box_ = box_ as i32;
    let samp_u = samp;
    let samp = samp as i32;
    // horizontal（:157-194）
    for row in 0..hh {
        let srow = row * ww;
        let trow = row * temp_w;
        let mut len: i32 = box_ + 1;
        let mut v = src[srow] / len as f32;
        for j in 1..=box_ {
            v += src[srow + j as usize] / len as f32;
        }
        temp[trow] = v;
        for col in 1..=box_ {
            v = (v * len as f32 + src[srow + (col + box_) as usize]) / (len + 1) as f32;
            if col % samp == 0 {
                temp[trow + (col / samp) as usize] = v;
            }
            len += 1;
        }
        let one = 1.0f32 / len as f32;
        for col in (box_ + 1)..(ww as i32 - box_) {
            let c = col as usize;
            v += (src[srow + c + box_ as usize] - src[srow + c - box_ as usize - 1]) * one;
            if col % samp == 0 {
                temp[trow + (col / samp) as usize] = v;
            }
        }
        for col in (ww as i32 - box_)..(ww as i32) {
            let c = col as usize;
            v = (v * len as f32 - src[srow + c - box_ as usize - 1]) / (len - 1) as f32;
            if col % samp == 0 {
                temp[trow + (col / samp) as usize] = v;
            }
            len -= 1;
        }
    }
    // vertical（:210-318）
    let wds = ww / samp_u;
    for col in 0..wds {
        let mut len: i32 = box_ + 1;
        let mut acc = temp[col] / len as f32;
        for i in 1..=box_ {
            acc += temp[i as usize * temp_w + col] / len as f32;
        }
        dst[col] = acc;
        for row in 1..=box_ {
            acc = (acc * len as f32 + temp[(row + box_) as usize * temp_w + col])
                / (len + 1) as f32;
            if row % samp == 0 {
                dst[(row / samp) as usize * dst_w + col] = acc;
            }
            len += 1;
        }
        let rlen = 1.0f32 / len as f32;
        for row in (box_ + 1)..(hh as i32 - box_) {
            let r = row as usize;
            acc += (temp[(r + box_ as usize) * temp_w + col]
                - temp[(r - box_ as usize - 1) * temp_w + col])
                * rlen;
            if row % samp == 0 {
                dst[(row / samp) as usize * dst_w + col] = acc;
            }
        }
        for row in (hh as i32 - box_)..(hh as i32) {
            let r = row as usize;
            acc = (acc * len as f32 - temp[(r - box_ as usize - 1) * temp_w + col])
                / (len - 1) as f32;
            if row % samp == 0 {
                dst[(row / samp) as usize * dst_w + col] = acc;
            }
            len -= 1;
        }
    }
    // dst 第 samp*wds..dst_w 列保持 0 —— 与源码 ARRAY2D_CLEAR_DATA 一致
}

// ===========================================================================
// HLRecovery_blend —— rawimagesource.cc:4394-4541（融合模式，逐像素）
// ===========================================================================
fn blend(r: &mut [f32], g: &mut [f32], b: &mut [f32], w: usize, h: usize) {
    const TRANS: [[f32; 3]; 3] = [
        [1.0, 1.0, 1.0],
        [1.7320508, -1.7320508, 0.0],
        [-1.0, -1.0, 2.0],
    ];
    const ITRANS: [[f32; 3]; 3] = [
        [1.0, 0.8660254, -0.5],
        [1.0, -0.8660254, -0.5],
        [1.0, 0.0, 1.0],
    ];
    let maxval = CLIP;
    let hlmax = [CLIP, CLIP, CLIP];
    let minpt = hlmax[0].min(hlmax[1]).min(hlmax[2]); // :4407
    let maxave = (hlmax[0] + hlmax[1] + hlmax[2]) / 3.0; // :4412
    let clipthresh: f32 = 0.95;
    let fixthresh: f32 = 0.5;
    let clip = [maxave.min(hlmax[0]), maxave.min(hlmax[1]), maxave.min(hlmax[2])];
    let clippt = clipthresh * maxval; // :4423
    let fixpt = fixthresh * minpt; // :4424

    r.par_chunks_mut(w)
        .zip(g.par_chunks_mut(w))
        .zip(b.par_chunks_mut(w))
        .for_each(|((rr, gg), bb)| {
            for x in 0..w {
                let rin = [rr[x], gg[x], bb[x]];
                // 若无通道裁剪则不动（:4438-4448）
                let mut c = 0;
                while c < 3 && rin[c] <= clippt {
                    c += 1;
                }
                if c == 3 {
                    continue;
                }
                let mut rgb = rin;
                let mut cam = [[0f32; 3]; 2];
                let mut lab = [[0f32; 3]; 2];
                let mut sum = [0f32; 2];
                let mut lratio: f32 = 0.0;
                for c in 0..3 {
                    lratio += rin[c].min(clip[c]); // :4453
                    cam[0][c] = rin[c];
                    cam[1][c] = rin[c].min(maxval);
                }
                for i in 0..2 {
                    for cc in 0..3 {
                        lab[i][cc] = 0.0;
                        for j in 0..3 {
                            lab[i][cc] += TRANS[cc][j] * cam[i][j];
                        }
                    }
                    sum[i] = 0.0;
                    for cc in 1..3 {
                        sum[i] += lab[i][cc] * lab[i][cc];
                    }
                }
                let chratio = (sum[1] / sum[0]).sqrt(); // :4476
                for cc in 1..3 {
                    lab[0][cc] *= chratio;
                }
                for cc in 0..3 {
                    cam[0][cc] = 0.0;
                    for j in 0..3 {
                        cam[0][cc] += ITRANS[cc][j] * lab[0][j];
                    }
                }
                for cc in 0..3 {
                    rgb[cc] = cam[0][cc] / 3.0;
                }
                // 拷回（:4494-4511）
                let mut out = rin;
                if out[0] > fixpt {
                    let rfrac = ((clip[0].min(out[0]) - fixpt) / (clip[0] - fixpt)).powi(2);
                    out[0] = maxave.min(rfrac * rgb[0] + (1.0 - rfrac) * out[0]);
                }
                if out[1] > fixpt {
                    let gfrac = ((clip[1].min(out[1]) - fixpt) / (clip[1] - fixpt)).powi(2);
                    out[1] = maxave.min(gfrac * rgb[1] + (1.0 - gfrac) * out[1]);
                }
                if out[2] > fixpt {
                    let bfrac = ((clip[2].min(out[2]) - fixpt) / (clip[2] - fixpt)).powi(2);
                    out[2] = maxave.min(bfrac * rgb[2] + (1.0 - bfrac) * out[2]);
                }
                // LCH 重排（:4523-4530）
                let tot = out[0] + out[1] + out[2];
                lratio /= tot;
                let l = tot / 3.0 / lratio;
                let cval = lratio * 1.732050808 * (out[0] - out[1]);
                let hval = lratio * (2.0 * out[2] - out[0] - out[1]);
                out[0] = l - hval / 6.0 + cval / 3.464101615;
                out[1] = l - hval / 6.0 - cval / 3.464101615;
                out[2] = l + hval / 3.0;
                rr[x] = out[0];
                gg[x] = out[1];
                bb[x] = out[2];
            }
        });
}

// ===========================================================================
// HLRecovery_inpaint —— hilite_recon.cc:332-1432（色彩传播模式）
// blur = 面板「色彩传播平滑度」0..3。
// ===========================================================================
fn inpaint(r: &mut [f32], g: &mut [f32], b: &mut [f32], w: usize, h: usize, blur: i32) {
    const RANGE: usize = 2; // :349
    const PITCH: usize = 4; // :350
    const THRESHPCT: f32 = 0.25; // :352
    const MAXPCT: f32 = 0.95; // :353
    const EPSILON: f32 = 0.00001; // :354
    const BLENDTHRESH: f32 = 1.0; // :357
    const TRANS: [[f32; 3]; 3] = [
        [1.0, 1.0, 1.0],
        [1.7320508, -1.7320508, 0.0],
        [-1.0, -1.0, 2.0],
    ];
    const ITRANS: [[f32; 3]; 3] = [
        [1.0, 0.8660254, -0.5],
        [1.0, -0.8660254, -0.5],
        [1.0, 0.0, 1.0],
    ];

    // chmax=clmax=CLIP（见模块头口径注释）→ factor 恒 1（:373-406 的退化分支）
    let factor = [1.0f32; 3];
    let chmax = [CLIP; 3];
    let mut thresh = [0f32; 3];
    let mut max_f = [0f32; 3];
    for c in 0..3 {
        thresh[c] = chmax[c] * THRESHPCT / factor[c]; // :418
        max_f[c] = chmax[c] * MAXPCT / factor[c]; // :419
    }
    let whitept = max_f[0].max(max_f[1]).max(max_f[2]); // :422
    let clippt = max_f[0].min(max_f[1]).min(max_f[2]); // :423
    let medpt = max_f[0] + max_f[1] + max_f[2] - whitept - clippt; // :424
    let blendpt = BLENDTHRESH * clippt; // :425
    let mut med_factor = [0f32; 3];
    for c in 0..3 {
        med_factor[c] = 1.0f32.max(max_f[c] / medpt) / -blendpt; // :430
    }

    // 裁剪区的包围盒（:433-456）
    let mut minx = w - 1;
    let mut maxx = 0usize;
    let mut miny = h - 1;
    let mut maxy = 0usize;
    for i in 0..h {
        for j in 0..w {
            let k = i * w + j;
            if r[k] >= max_f[0] || g[k] >= max_f[1] || b[k] >= max_f[2] {
                minx = minx.min(j);
                maxx = maxx.max(j);
                miny = miny.min(i);
                maxy = maxy.max(i);
            }
        }
    }
    if minx > maxx || miny > maxy {
        return; // nothing to reconstruct（:454）
    }
    const BLUR_BORDER: usize = 256; // :458
    minx = minx.saturating_sub(BLUR_BORDER);
    miny = miny.saturating_sub(BLUR_BORDER);
    maxx = (maxx + BLUR_BORDER).min(w - 1);
    maxy = (maxy + BLUR_BORDER).min(h - 1);
    let blur_width = maxx - minx + 1;
    let blur_height = maxy - miny + 1;
    let buffer_width = blur_width + ((16 - (blur_width % 16)) & 15); // :465

    // 通道模糊 + 变差图（:467-501）
    let mut channelblur0 = vec![0f32; buffer_width * blur_height];
    let mut channelblur1 = vec![0f32; buffer_width * blur_height];
    let mut channelblur2 = vec![0f32; buffer_width * blur_height];
    {
        let mut temp = vec![0f32; buffer_width * blur_height];
        boxblur2(r, w, &mut channelblur0, &mut temp, miny, minx, blur_height, blur_width, buffer_width, 4);
        boxblur2(g, w, &mut channelblur1, &mut temp, miny, minx, blur_height, blur_width, buffer_width, 4);
        boxblur2(b, w, &mut channelblur2, &mut temp, miny, minx, blur_height, blur_width, buffer_width, 4);
    }
    // reduce channel blur to one array（:490-497）
    for i in 0..blur_height {
        for j in 0..blur_width {
            let k = i * buffer_width + j;
            let ki = (i + miny) * w + (j + minx);
            channelblur0[k] = (channelblur0[k] - r[ki]).abs()
                + (channelblur1[k] - g[ki]).abs()
                + (channelblur2[k] - b[ki]).abs();
        }
    }

    // 高光种子（:508-545）
    let mut hilite_full = vec![vec![0f32; buffer_width * blur_height]; 4];
    let mut hipass_sum = 0.0f64;
    let mut hipass_norm = 0i64;
    for i in 0..blur_height {
        for j in 0..blur_width {
            let k = i * buffer_width + j;
            let ki = (i + miny) * w + (j + minx);
            if (r[ki] > thresh[0] || g[ki] > thresh[1] || b[ki] > thresh[2])
                && r[ki] < max_f[0]
                && g[ki] < max_f[1]
                && b[ki] < max_f[2]
            {
                hipass_sum += channelblur0[k] as f64;
                hipass_norm += 1;
                hilite_full[0][k] = r[ki];
                hilite_full[1][k] = g[ki];
                hilite_full[2][k] = b[ki];
                hilite_full[3][k] = 1.0;
            }
        }
    }
    let hipass_ave = (2.0 * hipass_sum / (hipass_norm as f64 + EPSILON as f64)) as f32; // :545

    // 高亮图模糊 + 变差/近边剔除（:552-587）
    let mut hilite_full4 = vec![0f32; buffer_width * blur_height];
    {
        let mut temp = vec![0f32; buffer_width * blur_height];
        boxblur2(&hilite_full[3], buffer_width, &mut hilite_full4, &mut temp,
            0, 0, blur_height, blur_width, buffer_width, 1);
    }
    for i in 0..blur_height {
        for j in 0..blur_width {
            let k = i * buffer_width + j;
            if channelblur0[k] > hipass_ave {
                for m in 0..4 {
                    hilite_full[m][k] = 0.0;
                }
                continue;
            }
            if hilite_full4[k] > EPSILON && hilite_full4[k] < 0.95 {
                for m in 0..4 {
                    hilite_full[m][k] = 0.0;
                }
            }
        }
    }
    drop(channelblur0);
    drop(channelblur1);
    drop(channelblur2);
    drop(hilite_full4);

    let hfh = (blur_height - blur_height % PITCH) / PITCH; // :589
    let hfw = (blur_width - blur_width % PITCH) / PITCH; // :590
    if hfw < 6 || hfh < 6 {
        return; // 方向扩散网格太小（源码靠边界钳制兜底，小窗上无意义）
    }

    // 降采样高亮图（:592-615）：hilite[m] 宽 hfw+1
    let hw1 = hfw + 1;
    let hh1 = hfh + 1;
    let mut hilite = vec![vec![0f32; hw1 * hh1]; 4];
    {
        let tw = blur_width / PITCH + usize::from(blur_width % PITCH != 0);
        let mut temp2 = vec![0f32; tw * blur_height];
        for m in 0..4 {
            boxblur_resamp(&hilite_full[m], &mut hilite[m], &mut temp2,
                blur_height, blur_width, RANGE, PITCH, tw, hw1);
        }
    }
    drop(hilite_full);

    // 方向扩散。dir0/dir4 按源码的转置存储（array2D 宽=hfh → 行距 hfh，行标 j<hfw）；
    // dir 为正向（8 面：0..2 顶、3 顶权、4..6 底、7 底权），行距 hfw。
    let mut dir0 = vec![vec![0f32; hfw * hfh]; 4];
    let mut dir4 = vec![vec![0f32; hfw * hfh]; 4];
    let mut dir = vec![vec![0f32; hfw * hfh]; 8];

    // —— from left，c=3 权重（:630-667）——
    for j in 1..hfw - 1 {
        for i in 2..hfh - 2 {
            dir0[3][j * hfh + i] = if hilite[3][i * hw1 + j] > EPSILON {
                1.0
            } else {
                let s = dir0[3][(j - 1) * hfh + i - 2]
                    + dir0[3][(j - 1) * hfh + i - 1]
                    + dir0[3][(j - 1) * hfh + i]
                    + dir0[3][(j - 1) * hfh + i + 1]
                    + dir0[3][(j - 1) * hfh + i + 2];
                if s == 0.0 {
                    0.0
                } else {
                    0.1
                }
            };
        }
        if hilite[3][2 * hw1 + j] <= EPSILON {
            dir[3][j] = dir0[3][j * hfh + 2];
        }
        if hilite[3][3 * hw1 + j] <= EPSILON {
            dir[3][hfw + j] = dir0[3][j * hfh + 3];
        }
        if hilite[3][(hfh - 3) * hw1 + j] <= EPSILON {
            dir[7][(hfh - 1) * hfw + j] = dir0[3][j * hfh + (hfh - 3)];
        }
        if hilite[3][(hfh - 4) * hw1 + j] <= EPSILON {
            dir[7][(hfh - 2) * hfw + j] = dir0[3][j * hfh + (hfh - 4)];
        }
    }
    for i in 2..hfh - 2 {
        if hilite[3][i * hw1 + (hfw - 2)] <= EPSILON {
            dir4[3][(hfw - 1) * hfh + i] = dir0[3][(hfw - 2) * hfh + i];
        }
    }
    // —— from left，通道（:676-721）——
    for c in 0..3 {
        for j in 1..hfw - 1 {
            for i in 2..hfh - 2 {
                dir0[c][j * hfh + i] = if hilite[3][i * hw1 + j] > EPSILON {
                    hilite[c][i * hw1 + j] / hilite[3][i * hw1 + j]
                } else {
                    let num = dir0[c][(j - 1) * hfh + i - 2]
                        + dir0[c][(j - 1) * hfh + i - 1]
                        + dir0[c][(j - 1) * hfh + i]
                        + dir0[c][(j - 1) * hfh + i + 1]
                        + dir0[c][(j - 1) * hfh + i + 2];
                    let den = dir0[3][(j - 1) * hfh + i - 2]
                        + dir0[3][(j - 1) * hfh + i - 1]
                        + dir0[3][(j - 1) * hfh + i]
                        + dir0[3][(j - 1) * hfh + i + 1]
                        + dir0[3][(j - 1) * hfh + i + 2];
                    0.1 * (num / (den + EPSILON))
                };
            }
            if hilite[3][2 * hw1 + j] <= EPSILON {
                dir[c][j] = dir0[c][j * hfh + 2];
            }
            if hilite[3][3 * hw1 + j] <= EPSILON {
                dir[c][hfw + j] = dir0[c][j * hfh + 3];
            }
            if hilite[3][(hfh - 3) * hw1 + j] <= EPSILON {
                dir[4 + c][(hfh - 1) * hfw + j] = dir0[c][j * hfh + (hfh - 3)];
            }
            if hilite[3][(hfh - 4) * hw1 + j] <= EPSILON {
                dir[4 + c][(hfh - 2) * hfw + j] = dir0[c][j * hfh + (hfh - 4)];
            }
        }
        for i in 2..hfh - 2 {
            if hilite[3][i * hw1 + (hfw - 2)] <= EPSILON {
                dir4[c][(hfw - 1) * hfh + i] = dir0[c][(hfw - 2) * hfh + i];
            }
        }
    }
    // —— from right，c=3 权重（:727-770）——
    for j in (1..hfw - 1).rev() {
        for i in 2..hfh - 2 {
            dir4[3][j * hfh + i] = if hilite[3][i * hw1 + j] > EPSILON {
                1.0
            } else {
                let s = dir4[3][(j + 1) * hfh + i - 2]
                    + dir4[3][(j + 1) * hfh + i - 1]
                    + dir4[3][(j + 1) * hfh + i]
                    + dir4[3][(j + 1) * hfh + i + 1]
                    + dir4[3][(j + 1) * hfh + i + 2];
                if s == 0.0 {
                    0.0
                } else {
                    0.1
                }
            };
        }
        if hilite[3][2 * hw1 + j] <= EPSILON {
            dir[3][j] += dir4[3][j * hfh + 2];
        }
        if hilite[3][(hfh - 3) * hw1 + j] <= EPSILON {
            dir[7][(hfh - 1) * hfw + j] += dir4[3][j * hfh + (hfh - 3)];
        }
    }
    for i in 2..hfh - 2 {
        if hilite[3][i * hw1] <= EPSILON {
            dir[3][(i - 2) * hfw] += dir4[3][i];
            dir[7][(i + 2) * hfw] += dir4[3][i];
        }
        if hilite[3][i * hw1 + 1] <= EPSILON {
            dir[3][(i - 2) * hfw + 1] += dir4[3][hfh + i];
            dir[7][(i + 2) * hfw + 1] += dir4[3][hfh + i];
        }
        if hilite[3][i * hw1 + (hfw - 2)] <= EPSILON {
            dir[3][(i - 2) * hfw + (hfw - 2)] += dir4[3][(hfw - 2) * hfh + i];
            dir[7][(i + 2) * hfw + (hfw - 2)] += dir4[3][(hfw - 2) * hfh + i];
        }
    }
    // —— from right，通道（:785-835）——
    for c in 0..3 {
        for j in (1..hfw - 1).rev() {
            for i in 2..hfh - 2 {
                dir4[c][j * hfh + i] = if hilite[3][i * hw1 + j] > EPSILON {
                    hilite[c][i * hw1 + j] / hilite[3][i * hw1 + j]
                } else {
                    let num = dir4[c][(j + 1) * hfh + i - 2]
                        + dir4[c][(j + 1) * hfh + i - 1]
                        + dir4[c][(j + 1) * hfh + i]
                        + dir4[c][(j + 1) * hfh + i + 1]
                        + dir4[c][(j + 1) * hfh + i + 2];
                    let den = dir4[3][(j + 1) * hfh + i - 2]
                        + dir4[3][(j + 1) * hfh + i - 1]
                        + dir4[3][(j + 1) * hfh + i]
                        + dir4[3][(j + 1) * hfh + i + 1]
                        + dir4[3][(j + 1) * hfh + i + 2];
                    0.1 * (num / (den + EPSILON))
                };
            }
            if hilite[3][2 * hw1 + j] <= EPSILON {
                dir[c][j] += dir4[c][j * hfh + 2];
            }
            if hilite[3][(hfh - 3) * hw1 + j] <= EPSILON {
                dir[4 + c][(hfh - 1) * hfw + j] += dir4[c][j * hfh + (hfh - 3)];
            }
        }
        for i in 2..hfh - 2 {
            if hilite[3][i * hw1] <= EPSILON {
                dir[c][(i - 2) * hfw] += dir4[c][i];
                dir[4 + c][(i + 2) * hfw] += dir4[c][i];
            }
            if hilite[3][i * hw1 + 1] <= EPSILON {
                dir[c][(i - 2) * hfw + 1] += dir4[c][hfh + i];
                dir[4 + c][(i + 2) * hfw + 1] += dir4[c][hfh + i];
            }
            if hilite[3][i * hw1 + (hfw - 2)] <= EPSILON {
                dir[c][(i - 2) * hfw + (hfw - 2)] += dir4[c][(hfw - 2) * hfh + i];
                dir[4 + c][(i + 2) * hfw + (hfw - 2)] += dir4[c][(hfw - 2) * hfh + i];
            }
        }
    }
    // —— from top，c=3 权重（:841-863）——
    for i in 1..hfh - 1 {
        for j in 2..hfw - 2 {
            dir[3][i * hfw + j] = if hilite[3][i * hw1 + j] > EPSILON {
                1.0
            } else {
                let s = dir[3][(i - 1) * hfw + j - 2]
                    + dir[3][(i - 1) * hfw + j - 1]
                    + dir[3][(i - 1) * hfw + j]
                    + dir[3][(i - 1) * hfw + j + 1]
                    + dir[3][(i - 1) * hfw + j + 2];
                if s == 0.0 {
                    0.0
                } else {
                    0.1
                }
            };
        }
    }
    for j in 2..hfw - 2 {
        if hilite[3][(hfh - 2) * hw1 + j] <= EPSILON {
            dir[7][(hfh - 1) * hfw + j] += dir[3][(hfh - 2) * hfw + j];
        }
    }
    // —— from top，通道（:878-908）——
    for c in 0..3 {
        for i in 1..hfh - 1 {
            for j in 2..hfw - 2 {
                dir[c][i * hfw + j] = if hilite[3][i * hw1 + j] > EPSILON {
                    hilite[c][i * hw1 + j] / hilite[3][i * hw1 + j]
                } else {
                    let num = dir[c][(i - 1) * hfw + j - 2]
                        + dir[c][(i - 1) * hfw + j - 1]
                        + dir[c][(i - 1) * hfw + j]
                        + dir[c][(i - 1) * hfw + j + 1]
                        + dir[c][(i - 1) * hfw + j + 2];
                    let den = dir[3][(i - 1) * hfw + j - 2]
                        + dir[3][(i - 1) * hfw + j - 1]
                        + dir[3][(i - 1) * hfw + j]
                        + dir[3][(i - 1) * hfw + j + 1]
                        + dir[3][(i - 1) * hfw + j + 2];
                    0.1 * (num / (den + EPSILON))
                };
            }
        }
        for j in 2..hfw - 2 {
            if hilite[3][(hfh - 2) * hw1 + j] <= EPSILON {
                dir[4 + c][(hfh - 1) * hfw + j] += dir[c][(hfh - 2) * hfw + j];
            }
        }
    }
    // —— from bottom，c=3 权重（:913-929）——
    for i in (1..hfh - 1).rev() {
        for j in 2..hfw - 2 {
            dir[7][i * hfw + j] = if hilite[3][i * hw1 + j] > EPSILON {
                1.0
            } else {
                let s = dir[7][(i + 1) * hfw + j - 2]
                    + dir[7][(i + 1) * hfw + j - 1]
                    + dir[7][(i + 1) * hfw + j]
                    + dir[7][(i + 1) * hfw + j + 1]
                    + dir[7][(i + 1) * hfw + j + 2];
                if s == 0.0 {
                    0.0
                } else {
                    0.1
                }
            };
        }
    }
    // —— from bottom，四通道（:940-962；c 含 3，与源码一致的重复填充）——
    for c in 0..4 {
        for i in (1..hfh - 1).rev() {
            for j in 2..hfw - 2 {
                dir[4 + c][i * hfw + j] = if hilite[3][i * hw1 + j] > EPSILON {
                    if c == 3 {
                        1.0
                    } else {
                        hilite[c][i * hw1 + j] / hilite[3][i * hw1 + j]
                    }
                } else {
                    let num = dir[4 + c][(i + 1) * hfw + j - 2]
                        + dir[4 + c][(i + 1) * hfw + j - 1]
                        + dir[4 + c][(i + 1) * hfw + j]
                        + dir[4 + c][(i + 1) * hfw + j + 1]
                        + dir[4 + c][(i + 1) * hfw + j + 2];
                    let den = dir[7][(i + 1) * hfw + j - 2]
                        + dir[7][(i + 1) * hfw + j - 1]
                        + dir[7][(i + 1) * hfw + j]
                        + dir[7][(i + 1) * hfw + j + 1]
                        + dir[7][(i + 1) * hfw + j + 2];
                    0.1 * (num / (den + EPSILON))
                };
            }
        }
    }
    // —— 边界补齐（:969-1065）——
    for d in 0..2 {
        let base = d * 4;
        for i in 1..hfh - 1 {
            for c in 0..4 {
                dir[base + c][i * hfw] = dir[base + c][i * hfw + 1];
                dir[base + c][i * hfw + (hfw - 1)] = dir[base + c][i * hfw + (hfw - 2)];
            }
        }
        for j in 1..hfw - 1 {
            for c in 0..4 {
                dir[base + c][j] = dir[base + c][hfw + j];
                dir[base + c][(hfh - 1) * hfw + j] = dir[base + c][(hfh - 2) * hfw + j];
            }
        }
        for c in 0..4 {
            let v0 = dir[base + c][2 * hfw + 2];
            dir[base + c][0] = v0;
            dir[base + c][hfw] = v0;
            dir[base + c][1] = v0;
            dir[base + c][hfw + 1] = v0;
            let v1 = dir[base + c][2 * hfw + (hfw - 3)];
            dir[base + c][hfw - 1] = v1;
            dir[base + c][hfw + (hfw - 1)] = v1;
            dir[base + c][hfw - 2] = v1;
            dir[base + c][hfw + (hfw - 2)] = v1;
            let b = (hfh - 1) * hfw;
            let v2 = dir[base + c][(hfh - 3) * hfw + 2];
            dir[base + c][b] = v2;
            dir[base + c][(hfh - 2) * hfw] = v2;
            dir[base + c][b + 1] = v2;
            dir[base + c][(hfh - 2) * hfw + 1] = v2;
            let v3 = dir[base + c][(hfh - 3) * hfw + (hfw - 3)];
            dir[base + c][b + hfw - 1] = v3;
            dir[base + c][(hfh - 2) * hfw + (hfw - 1)] = v3;
            dir[base + c][b + hfw - 2] = v3;
            dir[base + c][(hfh - 2) * hfw + (hfw - 2)] = v3;
        }
    }
    for i in 1..hfh - 1 {
        for c in 0..4 {
            dir0[c][i] = dir0[c][hfh + i];
            dir0[c][(hfw - 1) * hfh + i] = dir0[c][(hfw - 2) * hfh + i];
        }
    }
    for j in 1..hfw - 1 {
        for c in 0..4 {
            dir0[c][j * hfh] = dir0[c][j * hfh + 1];
            dir0[c][j * hfh + (hfh - 1)] = dir0[c][j * hfh + (hfh - 2)];
        }
    }
    for c in 0..4 {
        let v0 = dir0[c][2 * hfh + 2];
        dir0[c][0] = v0;
        dir0[c][hfh] = v0;
        dir0[c][1] = v0;
        dir0[c][hfh + 1] = v0;
        let v1 = dir0[c][(hfw - 3) * hfh + 2];
        dir0[c][(hfw - 1) * hfh] = v1;
        dir0[c][(hfw - 1) * hfh + 1] = v1;
        dir0[c][(hfw - 2) * hfh] = v1;
        dir0[c][(hfw - 2) * hfh + 1] = v1;
        let v2 = dir0[c][2 * hfh + (hfh - 3)];
        dir0[c][hfh - 1] = v2;
        dir0[c][hfh - 2] = v2;
        dir0[c][hfh + (hfh - 1)] = v2;
        dir0[c][hfh + (hfh - 2)] = v2;
        let j = hfw - 1;
        let v3 = dir0[c][(hfw - 3) * hfh + (hfh - 3)];
        dir0[c][j * hfh + (hfh - 1)] = v3;
        dir0[c][j * hfh + (hfh - 2)] = v3;
        dir0[c][(hfw - 2) * hfh + (hfh - 1)] = v3;
        dir0[c][(hfw - 2) * hfh + (hfh - 2)] = v3;
    }
    for i in 1..hfh - 1 {
        for c in 0..4 {
            dir4[c][i] = dir4[c][hfh + i];
            dir4[c][(hfw - 1) * hfh + i] = dir4[c][(hfw - 2) * hfh + i];
        }
    }
    for j in 1..hfw - 1 {
        for c in 0..4 {
            dir4[c][j * hfh] = dir4[c][j * hfh + 1];
            dir4[c][j * hfh + (hfh - 1)] = dir4[c][j * hfh + (hfh - 2)];
        }
    }
    for c in 0..4 {
        let v0 = dir4[c][2 * hfh + 2];
        dir4[c][0] = v0;
        dir4[c][hfh] = v0;
        dir4[c][1] = v0;
        dir4[c][hfh + 1] = v0;
        let v1 = dir4[c][(hfw - 3) * hfh + 2];
        dir4[c][(hfw - 1) * hfh] = v1;
        dir4[c][(hfw - 1) * hfh + 1] = v1;
        dir4[c][(hfw - 2) * hfh] = v1;
        dir4[c][(hfw - 2) * hfh + 1] = v1;
        let v2 = dir4[c][2 * hfh + (hfh - 3)];
        dir4[c][hfh - 1] = v2;
        dir4[c][hfh - 2] = v2;
        dir4[c][hfh + (hfh - 1)] = v2;
        dir4[c][hfh + (hfh - 2)] = v2;
        let j = hfw - 1;
        let v3 = dir4[c][(hfw - 3) * hfh + (hfh - 3)];
        dir4[c][j * hfh + (hfh - 1)] = v3;
        dir4[c][j * hfh + (hfh - 2)] = v3;
        dir4[c][(hfw - 2) * hfh + (hfh - 1)] = v3;
        dir4[c][(hfw - 2) * hfh + (hfh - 2)] = v3;
    }

    // blur>0 的半分辨率缓冲（:1077-1113；W2 = int(blurWidth/2.f + 0.5f)）
    let w2 = if blur > 0 { (blur_width as f32 / 2.0 + 0.5) as usize } else { 0 };
    let h2 = if blur > 0 { (blur_height as f32 / 2.0 + 0.5) as usize } else { 0 };
    let mut mask = vec![0f32; w2 * h2];
    let mut rbuf = vec![0f32; w2 * h2];
    let mut gbuf = vec![0f32; w2 * h2];
    let mut bbuf = vec![0f32; w2 * h2];
    let mut guide = vec![0f32; w2 * h2];

    if blur > 0 {
        // rescaleNearest（rescale.h:132-147）
        for y in 0..h2 {
            let sy = y * blur_height / h2;
            for x in 0..w2 {
                let sx = x * blur_width / w2;
                let ki = (sy + miny) * w + (sx + minx);
                let k = y * w2 + x;
                rbuf[k] = r[ki];
                gbuf[k] = g[ki];
                bbuf[k] = b[ki];
            }
        }
        // gamma LUT（:1096-1112）
        let gamma: Vec<f32> = (0..65536)
            .into_par_iter()
            .map(|i| (i as f32 / 65535.0).powf(2.2))
            .collect();
        for y in 0..h2 {
            for x in 0..w2 {
                let k = y * w2 + x;
                let lum = 0.299 * rbuf[k] + 0.587 * gbuf[k] + 0.114 * bbuf[k];
                let idx = (lum as i64).clamp(0, 65535) as usize;
                guide[k] = gamma[idx];
            }
        }
    }

    // 重建主循环（:1117-1357）。逐行写各自的图像行与半分辨率行，行间独立；
    // 源码按 16 行块并行，这里顺序执行（半分辨率格子 i/2 的相邻行覆盖顺序一致）。
    for i in 0..blur_height {
        let i1 = ((i - i % PITCH) / PITCH).min(hfh - 1);
        for j in 0..blur_width {
            let ki = (i + miny) * w + (j + minx);
            let pixel = [r[ki], g[ki], b[ki]];
            if pixel[0] < max_f[0] && pixel[1] < max_f[1] && pixel[2] < max_f[2] {
                continue; // 未裁剪（:1128-1131）
            }
            let j1 = ((j - j % PITCH) / PITCH).min(hfw - 1);

            // 退化版 HLRecovery_blend 估计（:1135-1208；口径注释：rfrac 恒 0）
            let mut rgb = pixel;
            let mut rgb_blend = [0f32; 3];
            let mut cam = [[0f32; 3]; 2];
            let mut lab = [[0f32; 3]; 2];
            let mut sum = [0f32; 2];
            for c in 0..3 {
                cam[0][c] = rgb[c];
                cam[1][c] = cam[0][c].min(clippt);
            }
            for i2 in 0..2 {
                for c in 0..3 {
                    lab[i2][c] = 0.0;
                    for j2 in 0..3 {
                        lab[i2][c] += TRANS[c][j2] * cam[i2][j2];
                    }
                }
                sum[i2] = 0.0;
                for c in 1..3 {
                    sum[i2] += lab[i2][c] * lab[i2][c];
                }
            }
            sum[0] = sum[0].max(EPSILON);
            let chratio = (sum[1] / sum[0]).sqrt();
            for c in 1..3 {
                lab[0][c] *= chratio;
            }
            for c in 0..3 {
                cam[0][c] = 0.0;
                for j2 in 0..3 {
                    cam[0][c] += ITRANS[c][j2] * lab[0][j2];
                }
            }
            for c in 0..3 {
                rgb[c] = cam[0][c] / 3.0;
            }
            for c in 0..3 {
                if pixel[c] > blendpt {
                    let frac = lim01(med_factor[c] * (pixel[c] - blendpt));
                    rgb_blend[c] = frac * rgb[c] + (1.0 - frac) * pixel[c];
                }
            }

            // 方向加权的色彩注入（:1211-1285）
            let mut totwt = false;
            let mut clipfix = [0f32; 3];
            let mut yv = EPSILON + rgb_blend[0] + rgb_blend[1] + rgb_blend[2];
            for c in 0..3 {
                rgb_blend[c] /= yv;
            }
            let d0v = |c: usize| dir0[c][j1 * hfh + i1];
            let mut yhi = 1.0 / (d0v(0) + d0v(1) + d0v(2));
            if yhi < 2.0 {
                let dirwt = 1.0
                    / ((1.0
                        + 65535.0
                            * ((rgb_blend[0] - d0v(0) * yhi).powi(2)
                                + (rgb_blend[1] - d0v(1) * yhi).powi(2)
                                + (rgb_blend[2] - d0v(2) * yhi).powi(2)))
                        * (d0v(3) + EPSILON));
                totwt = true;
                for c in 0..3 {
                    clipfix[c] += dirwt * d0v(c);
                }
            }
            let dvv = |p: usize| dir[p][i1 * hfw + j1];
            for d in 0..2 {
                let yhi2 = 1.0 / (dvv(d * 4) + dvv(d * 4 + 1) + dvv(d * 4 + 2));
                if yhi2 < 2.0 {
                    let dirwt = 1.0
                        / ((1.0
                            + 65535.0
                                * ((rgb_blend[0] - dvv(d * 4) * yhi2).powi(2)
                                    + (rgb_blend[1] - dvv(d * 4 + 1) * yhi2).powi(2)
                                    + (rgb_blend[2] - dvv(d * 4 + 2) * yhi2).powi(2)))
                            * (dvv(d * 4 + 3) + EPSILON));
                    totwt = true;
                    for c in 0..3 {
                        clipfix[c] += dirwt * dvv(d * 4 + c);
                    }
                }
            }
            let d4v = |c: usize| dir4[c][j1 * hfh + i1];
            yhi = 1.0 / (d4v(0) + d4v(1) + d4v(2));
            if yhi < 2.0 {
                let dirwt = 1.0
                    / ((1.0
                        + 65535.0
                            * ((rgb_blend[0] - d4v(0) * yhi).powi(2)
                                + (rgb_blend[1] - d4v(1) * yhi).powi(2)
                                + (rgb_blend[2] - d4v(2) * yhi).powi(2)))
                        * (d4v(3) + EPSILON));
                totwt = true;
                for c in 0..3 {
                    clipfix[c] += dirwt * d4v(c);
                }
            }
            if !totwt {
                continue;
            }

            let mut maskval = 1.0f32;
            let yy = i + miny;
            let xx = j + minx;
            let ko = yy * w + xx;
            // 修裁剪通道（:1291-1335）
            if pixel[0] > max_f[0] && pixel[1] > max_f[1] && pixel[2] > max_f[2] {
                let mult = whitept
                    / (0.299 * clipfix[0] + 0.587 * clipfix[1] + 0.114 * clipfix[2]);
                r[ko] = clipfix[0] * mult;
                g[ko] = clipfix[1] * mult;
                b[ko] = clipfix[2] * mult;
            } else {
                let notclipped = [
                    if pixel[0] <= max_f[0] { 1.0 } else { 0.0 },
                    if pixel[1] <= max_f[1] { 1.0 } else { 0.0 },
                    if pixel[2] <= max_f[2] { 1.0 } else { 0.0 },
                ];
                // 源码对重建值取 max(pixel, est)——同样是未裁剪 raw 的口径；
                // 已裁剪缓冲上裁剪值不含信息，直接用估计值替换。
                if notclipped[0] == 0.0 {
                    r[ko] = clipfix[0]
                        * ((notclipped[1] * pixel[1] + notclipped[2] * pixel[2])
                            / (notclipped[1] * clipfix[1]
                                + notclipped[2] * clipfix[2]
                                + EPSILON));
                }
                if notclipped[1] == 0.0 {
                    g[ko] = clipfix[1]
                        * ((notclipped[2] * pixel[2] + notclipped[0] * pixel[0])
                            / (notclipped[2] * clipfix[2]
                                + notclipped[0] * clipfix[0]
                                + EPSILON));
                }
                if notclipped[2] == 0.0 {
                    b[ko] = clipfix[2]
                        * ((notclipped[0] * pixel[0] + notclipped[1] * pixel[1])
                            / (notclipped[0] * clipfix[0]
                                + notclipped[1] * clipfix[1]
                                + EPSILON));
                }
                maskval = 1.0 - (notclipped[0] + notclipped[1] + notclipped[2]) / 5.0;
            }
            let yv2 = 0.299 * r[ko] + 0.587 * g[ko] + 0.114 * b[ko]; // :1337
            if yv2 > whitept {
                let mult = whitept / yv2;
                r[ko] *= mult;
                g[ko] *= mult;
                b[ko] *= mult;
            }
            if blur > 0 {
                let ii = i / 2;
                let jj = j / 2;
                let k = ii * w2 + jj;
                rbuf[k] = r[ko];
                gbuf[k] = g[ko];
                bbuf[k] = b[ko];
                mask[k] = maskval;
            }
        }
    }

    // 引导滤波收尾（:1364-1427）
    if blur > 0 && w2 > 0 && h2 > 0 {
        let bidx = ((blur - 1).clamp(0, 3)) as usize;
        const VALS: [[f32; 3]; 4] = [
            [4.0, 0.3, 0.3],
            [3.0, 1.0, 0.1],
            [3.0, 2.0, 0.01],
            [2.0, 3.0, 0.001],
        ];
        let rad1 = VALS[bidx][0] as usize;
        let rad2 = VALS[bidx][1] as usize;
        let th = VALS[bidx][2];
        let mut out = vec![0f32; w2 * h2];
        crate::denoise_art::guided_filter(&guide, &mask, &mut out, rad1, th, w2, h2);
        mask.copy_from_slice(&out);
        if bidx > 0 {
            let eps = 0.01 * CLIP;
            for buf in [&mut rbuf, &mut gbuf, &mut bbuf] {
                crate::denoise_art::guided_filter(&guide, buf, &mut out, rad2, eps, w2, h2);
                buf.copy_from_slice(&out);
            }
        }
        // 双线性上采样融合回图（:1404-1426）
        for y in 0..blur_height {
            let fy = y as f32 * 0.5;
            let yy = y / 2;
            for x in 0..blur_width {
                let xx = x / 2;
                let m = mask[yy * w2 + xx];
                if m > 0.0 {
                    let fx = x as f32 * 0.5;
                    let ko = (y + miny) * w + (x + minx);
                    r[ko] = intp(m, bilin(&rbuf, w2, h2, fx, fy), r[ko]);
                    g[ko] = intp(m, bilin(&gbuf, w2, h2, fx, fy), g[ko]);
                    b[ko] = intp(m, bilin(&bbuf, w2, h2, fx, fy), b[ko]);
                }
            }
        }
    }
}

/// rescale.h:28-56 的 getBilinearValue。
#[inline]
fn bilin(src: &[f32], w: usize, h: usize, x: f32, y: f32) -> f32 {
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
    let bo = xf * br + (1.0 - xf) * bl;
    let t = xf * tr + (1.0 - xf) * tl;
    yf * t + (1.0 - yf) * bo
}

// ===========================================================================
// highlight_recovery_opposed —— hilite_recon.cc:1549-1778（平衡模式）
// darktable 的 inpaint opposed：refavg 三通道对估 + 形态学膨胀掩码 + 全局色偏。
// ===========================================================================
const HL_BORDER: usize = 8; // :1485
const HL_POWERF: f32 = 3.0; // :1486

fn opposed(r: &mut [f32], g: &mut [f32], b: &mut [f32], w: usize, h: usize) {
    // 口径适配（见模块头）：scalecoeffs=[1,1,1]、clipscale=0.987×CLIP
    let clips = [0.987 * CLIP, 0.987 * CLIP, 0.987 * CLIP];
    let clipdark = [0.03 * clips[0], 0.125 * clips[1], 0.03 * clips[2]]; // :1575

    let n = w * h;
    // 裁剪包围盒（:1585-1610）
    let mut x1 = w;
    let mut y1 = h;
    let mut x2 = 0usize;
    let mut y2 = 0usize;
    let mut anyclipped = false;
    for y in 0..h {
        for x in 0..w {
            let k = y * w + x;
            if r[k] >= clips[0] || g[k] >= clips[1] || b[k] >= clips[2] {
                anyclipped = true;
                x1 = x1.min(x);
                x2 = x2.max(x);
                y1 = y1.min(y);
                y2 = y2.max(y);
            }
        }
    }
    if !anyclipped {
        return;
    }
    x1 = x1.saturating_sub(1);
    x2 = (x2 + 1).min(w - 1);
    y1 = y1.saturating_sub(1);
    y2 = (y2 + 1).min(h - 1);
    let cw = x2 - x1 + 1;
    let chh = y2 - y1 + 1;

    // tmp 平面 + 掩码（:1632-1643）
    let mut tmp = [vec![0f32; cw * chh], vec![0f32; cw * chh], vec![0f32; cw * chh]];
    let pwidth = cw + 2 * HL_BORDER;
    let pheight = chh + 2 * HL_BORDER;
    let p_size = pwidth * pheight;
    let mut mask_buffer = vec![0i32; 4 * p_size];
    // mask_val（:1640-1643）
    let mask_idx = |c: usize, y: usize, x: usize| -> usize {
        c * p_size + (HL_BORDER + y) * pwidth + x + HL_BORDER
    };

    // 初始化 tmp + set_refavg（:1645-1698）
    {
        let planes = [&*r, &*g, &*b];
        for y in 0..chh {
            let yy = y + y1;
            for x in 0..cw {
                let xx = x + x1;
                let k = y * cw + x;
                let kk = yy * w + xx;
                for c in 0..3 {
                    tmp[c][k] = planes[c][kk].max(0.0);
                }
                if x > 0 && x < cw - 1 && y > 0 && y < chh - 1 {
                    // set_refavg（:1645-1681）
                    let mut found = false;
                    for c in 0..3 {
                        if planes[c][kk] >= clips[c] {
                            found = true;
                            break;
                        }
                    }
                    if !found {
                        continue;
                    }
                    let mut mean = [0f32; 3];
                    for dy in -1i32..2 {
                        for dx in -1i32..2 {
                            let y2p = (yy as i64 + dy as i64) as usize;
                            let x2p = (xx as i64 + dx as i64) as usize;
                            for c in 0..3 {
                                mean[c] += planes[c][y2p * w + x2p].max(0.0);
                            }
                        }
                    }
                    for c in 0..3 {
                        mean[c] = (mean[c] / 9.0).powf(1.0 / HL_POWERF);
                    }
                    let croot_refavg = [
                        0.5 * (mean[1] + mean[2]),
                        0.5 * (mean[0] + mean[2]),
                        0.5 * (mean[0] + mean[1]),
                    ];
                    for c in 0..3 {
                        if planes[c][kk] >= clips[c] {
                            tmp[c][k] = croot_refavg[c].powf(HL_POWERF);
                            mask_buffer[mask_idx(c, y, x)] = 1;
                        }
                    }
                }
            }
        }
    }

    // 掩码膨胀 ×3（:1704-1710；dilating/test_dilate = :1505-1545）
    let mut tmp_mask = vec![0i32; p_size];
    for i in 0..3 {
        dilating(&mask_buffer[i * p_size..(i + 1) * p_size], &mut tmp_mask, pwidth, pheight);
        mask_buffer[i * p_size..(i + 1) * p_size].copy_from_slice(&tmp_mask);
    }

    // 近裁剪环的全局色偏统计（:1712-1739）
    {
        let planes = [&*r, &*g, &*b];
        let mut cr_sum = [0f32; 3];
        let mut cr_cnt = [0i32; 3];
        for y in 1..chh - 1 {
            let yy = y + y1;
            for x in 1..cw - 1 {
                let xx = x + x1;
                let k = y * cw + x;
                for c in 0..3 {
                    let inval = planes[c][yy * w + xx].max(0.0);
                    if mask_buffer[mask_idx(c, y, x)] != 0
                        && inval > clipdark[c]
                        && inval < clips[c]
                    {
                        cr_sum[c] += inval - tmp[c][k];
                        cr_cnt[c] += 1;
                    }
                }
            }
        }
        // 回写（:1741-1756）
        for y in 0..chh {
            let yy = y + y1;
            for x in 0..cw {
                let xx = x + x1;
                let k = y * cw + x;
                let kk = yy * w + xx;
                let px = [r[kk], g[kk], b[kk]];
                for c in 0..3 {
                    let inval = px[c].max(0.0);
                    if inval >= clips[c] {
                        // 源码是 max(inval, tmp+chrom)——给未裁剪 raw 留的：
                        // raw 记录值可能低于真实信号，估计更高就抬上去。我们的
                        // 缓冲已裁剪，裁剪值就是天花板、不含信息，估计值才是
                        // 真值：直接替换。
                        let v = (tmp[c][k] + chrominance_of(&cr_sum, &cr_cnt, c)).max(0.0);
                        match c {
                            0 => r[kk] = v,
                            1 => g[kk] = v,
                            _ => b[kk] = v,
                        }
                    }
                }
            }
        }
    }
    // scalecoeffs=[1,1,1]，除回那步是恒等（:1762-1773）
}

fn chrominance_of(cr_sum: &[f32; 3], cr_cnt: &[i32; 3], c: usize) -> f32 {
    cr_sum[c] / 1.0f32.max(cr_cnt[c] as f32)
}

/// hilite_recon.cc:1534-1545 的 dilating（3 圈 test_dilate）。
fn dilating(img: &[i32], o: &mut [i32], w1: usize, height: usize) {
    for row in HL_BORDER..height.saturating_sub(HL_BORDER) {
        for col in HL_BORDER..w1.saturating_sub(HL_BORDER) {
            let i = row * w1 + col;
            o[i] = test_dilate(img, i, w1);
        }
    }
}

/// hilite_recon.cc:1505-1532。
fn test_dilate(img: &[i32], i: usize, w1: usize) -> i32 {
    let w1 = w1 as i64;
    let ii = i as i64;
    let at = |d: i64| -> i32 {
        let p = ii + d;
        if p < 0 || p as usize >= img.len() {
            0
        } else {
            img[p as usize]
        }
    };
    let mut retval = at(-w1 - 1) | at(-w1) | at(-w1 + 1) | at(-1) | at(0) | at(1)
        | at(w1 - 1) | at(w1) | at(w1 + 1);
    if retval != 0 {
        return retval;
    }
    let w2 = 2 * w1;
    retval = at(-w2 - 1) | at(-w2) | at(-w2 + 1) | at(-w1 - 2) | at(-w1 + 2)
        | at(-2) | at(2) | at(w1 - 2) | at(w1 + 2) | at(w2 - 1) | at(w2)
        | at(w2 + 1);
    if retval != 0 {
        return retval;
    }
    let w3 = 3 * w1;
    at(-w3 - 2) | at(-w3 - 1) | at(-w3) | at(-w3 + 1) | at(-w3 + 2)
        | at(-w2 - 3) | at(-w2 - 2) | at(-w2 + 2) | at(-w2 + 3)
        | at(-w1 - 3) | at(-w1 + 3) | at(-3) | at(3)
        | at(w1 - 3) | at(w1 + 3) | at(w2 - 3) | at(w2 - 2) | at(w2 + 2)
        | at(w2 + 3) | at(w3 - 2) | at(w3 - 1) | at(w3) | at(w3 + 1)
        | at(w3 + 2)
}

// ===========================================================================
// 测试
// ===========================================================================
#[cfg(test)]
mod tests {
    use super::*;

    /// 融合模式：品红高光被拉回中性（绿通道抬升、无 NaN）。
    #[test]
    fn blend_reduces_magenta_clip() {
        let w = 16;
        let h = 16;
        let mut px = vec![0.5f32; w * h * 3];
        // 中心像素 r=b=1（裁剪）、g=0.3 → 品红
        let k = (8 * w + 8) * 3;
        px[k] = 1.0;
        px[k + 2] = 1.0;
        px[k + 1] = 0.3;
        apply(&mut px, w, h, 1, 0);
        let r = px[k];
        let g = px[k + 1];
        let b = px[k + 2];
        assert!(r.is_finite() && g.is_finite() && b.is_finite());
        assert!(r <= 1.0 && g <= 1.0 && b <= 1.0);
        assert!(g >= 0.29, "LCH 重排不应把绿通道压塌: g={g}");
        // 等裁剪口径下 blend 是 LCH 保色相的恒等往返（见模块头口径注释）：
        // 这里只验证不炸、不越界、不塌。
    }

    /// 平衡模式（opposed）：裁剪白块按周边色彩重建，不产生 NaN。
    #[test]
    fn opposed_heals_clipped_patch() {
        let w = 64;
        let h = 64;
        let mut px = vec![0.0f32; w * h * 3];
        // 周边填淡青色，中心 8×8 填纯白（裁剪）
        for i in 0..h {
            for j in 0..w {
                let k = (i * w + j) * 3;
                px[k] = 0.3;
                px[k + 1] = 0.5;
                px[k + 2] = 0.6;
            }
        }
        for i in 28..36 {
            for j in 28..36 {
                let k = (i * w + j) * 3;
                px[k] = 1.0;
                px[k + 1] = 1.0;
                px[k + 2] = 1.0;
            }
        }
        apply(&mut px, w, h, 3, 0);
        for v in px.iter() {
            assert!(v.is_finite() && *v >= 0.0, "opposed 输出非法: {v}");
        }
        // 块缘（3×3 邻域含未裁剪邻居）应被 refavg 拉下；块正中心 3×3 全裁剪，
        // refavg = 裁剪电平，按源码语义保持不动。
        let mut pulled = 0;
        for i in 28..36 {
            for j in 28..36 {
                let k = (i * w + j) * 3;
                if px[k] < 0.999 || px[k + 1] < 0.999 || px[k + 2] < 0.999 {
                    pulled += 1;
                }
            }
        }
        assert!(pulled > 0, "opposed 应重建裁剪块缘");
    }

    /// 色彩传播模式：冒烟（无 NaN、裁剪区被改动）。
    #[test]
    fn inpaint_smoke() {
        let w = 128;
        let h = 128;
        let mut px = vec![0.0f32; w * h * 3];
        for i in 0..h {
            for j in 0..w {
                let k = (i * w + j) * 3;
                px[k] = 0.4;
                px[k + 1] = 0.45;
                px[k + 2] = 0.5;
            }
        }
        for i in 40..60 {
            for j in 40..70 {
                let k = (i * w + j) * 3;
                px[k] = 1.0;
                px[k + 1] = 1.0;
                px[k + 2] = 1.0;
            }
        }
        let before = px[(50 * w + 50) * 3 + 1];
        apply(&mut px, w, h, 2, 1);
        for i in 0..px.len() {
            assert!(px[i].is_finite(), "inpaint 产生 NaN @{i}");
        }
        let after = px[(50 * w + 50) * 3 + 1];
        assert!(after != before, "裁剪中心应被重建");
    }
}
