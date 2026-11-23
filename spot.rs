//! 局部修复（Spot removal）：ART-1.26.11 src/engine/ipspot.cc 的纯算法照搬，
//! 跑在编辑页右栏的线性工作缓冲上。
//!
//! 来源（逐行对照）：
//! - `heal` / `heal_laplace_loop` / `find_sigma` / `feather_factor`
//!   = ipspot.cc:38-218（GIMP heal 算法：目标与源差异图做 Laplace 扩散，
//!   贴回时按羽化高斯衰减）
//! - 入口流程 = `ImProcFunctions::removeSpots`（ipspot.cc:686-846）的 skip=1
//!   简化：源补丁从**当前工作缓冲**取（等价于 ART 的 patch 依赖传播链——
//!   逐个 spot 顺序处理、后一个读到的就是前一个修完的结果），不再搭
//!   SpotBox/Rectangle 那套裁剪机器。
//! - `SpotEntry` = procparams.h:1104（radius 2..200，featherRadius =
//!   radius*(1+feather)，默认 radius=25 feather=1 opacity=1 detail=2）。
//! - detail 语义照 processIntersectionWith（ipspot.cc:519-640）：detail>=2 走
//!   heal（Laplace 修复）；detail<2 走直接克隆混合，detail>0 再叠 guided 细节
//!   迁移（把源块的纹理细节转到目标块，引导半径 = radius*0.2）。
//!
//! 口径：工作缓冲 0..65535 平面（与 hlrec 同一换算）；ART 里 spot 在色彩转换
//! 之后、降噪之前跑（improcfun 阶段序），我们同样放在 pane 链最前。
//! 坐标口径：条目存**原始整图**像素，`store_wh` 是那份坐标系的尺寸；当前缓冲
//! 与它不同（预览降采样）时条目按比例缩放。补丁用绝对坐标表达，源像素 =
//! 目标像素 + (sx-tx, sy-ty) 平移量，交集裁剪保证两者都在图内。

use crate::denoise_art::guided_filter;
use rayon::prelude::*;

/// 一个修复点：源位置（采样干净区域）+ 目标位置（要修掉的区域），
/// 坐标为**原始整图**像素。procparams.h:1104。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpotEntry {
    pub sx: f32,
    pub sy: f32,
    pub tx: f32,
    pub ty: f32,
    pub radius: f32,
    pub feather: f32,
    pub opacity: f32,
    pub detail: i32,
}

impl Default for SpotEntry {
    fn default() -> Self {
        // procparams.cc:1777 SpotEntry::SpotEntry()
        SpotEntry { sx: 0.0, sy: 0.0, tx: 0.0, ty: 0.0, radius: 25.0, feather: 1.0, opacity: 1.0, detail: 2 }
    }
}

impl SpotEntry {
    /// procparams.cc:1778 getFeatherRadius()
    pub fn feather_radius(&self) -> f32 {
        self.radius * (1.0 + self.feather)
    }
}

pub const SPOT_MIN_RADIUS: f32 = 2.0; // procparams.cc:114
pub const SPOT_MAX_RADIUS: f32 = 200.0; // procparams.cc:115

const CLIP: f32 = 65535.0;

/// 入口：交错 0..1 工作缓冲上按顺序修掉所有 spot。
/// `store_wh` = 条目坐标所用的（原始整图）尺寸，`w`/`h` = 当前缓冲尺寸——
/// 两者不同（预览降采样）时条目按比例缩放。
pub fn remove_spots(ws: &mut [f32], w: usize, h: usize, store_wh: (u32, u32), entries: &[SpotEntry]) {
    let n = w.saturating_mul(h);
    if w == 0 || h == 0 || n == 0 || ws.len() < n * 3 || entries.is_empty() {
        return;
    }
    // 交错 → 平面 0..65535
    let mut r = vec![0f32; n];
    let mut g = vec![0f32; n];
    let mut b = vec![0f32; n];
    for i in 0..n {
        r[i] = (ws[i * 3] * CLIP).max(0.0);
        g[i] = (ws[i * 3 + 1] * CLIP).max(0.0);
        b[i] = (ws[i * 3 + 2] * CLIP).max(0.0);
    }
    let (sw, sh) = (store_wh.0.max(1) as f64, store_wh.1.max(1) as f64);
    let fx = w as f64 / sw;
    let fy = h as f64 / sh;
    for e in entries {
        // 缩放到当前缓冲
        let e = SpotEntry {
            sx: (e.sx as f64 * fx) as f32,
            sy: (e.sy as f64 * fy) as f32,
            tx: (e.tx as f64 * fx) as f32,
            ty: (e.ty as f64 * fy) as f32,
            radius: (e.radius as f64 * fx.min(fy)) as f32,
            ..*e
        };
        heal_one(&mut r, &mut g, &mut b, w, h, &e);
    }
    // 写回
    for i in 0..n {
        ws[i * 3] = (r[i] / CLIP).clamp(0.0, 1.0);
        ws[i * 3 + 1] = (g[i] / CLIP).clamp(0.0, 1.0);
        ws[i * 3 + 2] = (b[i] / CLIP).clamp(0.0, 1.0);
    }
}

/// 单个 spot：源块采样 + 修复 + 贴回（ipspot.cc 的 heal/processIntersectionWith
/// 在 skip=1、源块即取自工作缓冲时的合体）。
fn heal_one(r: &mut [f32], g: &mut [f32], b: &mut [f32], w: usize, h: usize, e: &SpotEntry) {
    let fr = e.feather_radius().ceil().max(1.0) as i64; // 块半径（源码 featherRadius 取整）
    let radius = e.radius.max(1.0);
    // 目标块 ∩ 图（:352-363 的 spotArea，再 setIntersectionWith fullImageBox）
    let dxc = e.tx as i64;
    let dyc = e.ty as i64;
    let (dx1, dx2) = (dxc - fr, dxc + fr);
    let (dy1, dy2) = (dyc - fr, dyc + fr);
    let (ux1, ux2) = (dx1.max(0), dx2.min(w as i64 - 1));
    let (uy1, uy2) = (dy1.max(0), dy2.min(h as i64 - 1));
    if ux1 > ux2 || uy1 > uy2 {
        return;
    }
    // 源块：目标块按 (sx-tx, sy-ty) 平移（imageIntersects atDestLocation 的语义）
    let offx = (e.sx - e.tx) as i64;
    let offy = (e.sy - e.ty) as i64;
    let (sx1, sx2) = (dx1 + offx, dx2 + offx);
    let (sy1, sy2) = (dy1 + offy, dy2 + offy);
    // mutuallyClipImageArea：源块与目标块（各自已裁到图内）的交集才修
    let (uxs1, uxs2) = (sx1.max(0), sx2.min(w as i64 - 1));
    let (uys1, uys2) = (sy1.max(0), sy2.min(h as i64 - 1));
    let x1 = ux1.max(uxs1 - offx);
    let x2 = ux2.min(uxs2 - offx);
    let y1 = uy1.max(uys1 - offy);
    let y2 = uy2.min(uys2 - offy);
    if x1 > x2 || y1 > y2 {
        return;
    }
    let pw = (x2 - x1 + 1) as usize;
    let ph = (y2 - y1 + 1) as usize;

    // detail >= 2：Laplace heal（:519-525）；center = 源中心
    //（源码传 spotArea 角 + featherRadius 折算，等价）。
    if e.detail >= 2 {
        // 源码 heal() 的 mask/衰减距离在**源系坐标**里对源中心算
        // （ipspot.cc:169-172 的 center=源块角+featherRadius），换算到目标系
        // 就是目标中心：x_src - src_cx ≡ x_dst - dst_cx。
        heal_patch(r, g, b, w, offx, offy, x1, x2, y1, y2,
            e.tx, e.ty, radius, e.feather_radius(), e.opacity, e.detail - 2);
        return;
    }

    // detail < 2：直接克隆混合（:527-638）。源像素 = 目标像素 + 平移量
    // （交集已保证两者都在图内）。
    let sigma = find_sigma(radius, e.feather_radius());
    let use_detail = e.detail > 0 && pw.min(ph) >= 5;
    let gr = (radius * 0.2).max(1.0) as usize;
    let eps = 0.0005f32;
    // guided 细节迁移的引导图（绿通道，0..1 口径；源码 /65535）
    let mut src_y = vec![0f32; pw * ph];
    let mut dst_y = vec![0f32; pw * ph];
    if use_detail {
        for y in 0..ph {
            let iy = y1 + y as i64;
            for x in 0..pw {
                let ix = x1 + x as i64;
                let sk = ((iy + offy) as usize) * w + ((ix + offx) as usize);
                let dk = (iy as usize) * w + (ix as usize);
                src_y[y * pw + x] = g[sk] / CLIP;
                dst_y[y * pw + x] = g[dk] / CLIP;
            }
        }
        let mut out = vec![0f32; pw * ph];
        guided_filter(&src_y, &src_y, &mut out, gr, eps, pw, ph);
        src_y.copy_from_slice(&out);
        guided_filter(&dst_y, &dst_y, &mut out, gr, eps, pw, ph);
        dst_y.copy_from_slice(&out);
    }
    const DETAIL_BLEND: f32 = 0.6;
    for y in 0..ph {
        let iy = y1 + y as i64;
        for x in 0..pw {
            let ix = x1 + x as i64;
            let ddx = (ix - dxc) as f32;
            let ddy = (iy - dyc) as f32;
            let dist = (ddx * ddx + ddy * ddy).sqrt();
            if dist >= e.feather_radius() {
                continue; // :572
            }
            let mut blend = e.opacity;
            if dist > radius {
                blend = lim01(blend * feather_factor(dist, radius, sigma)); // :580
            }
            if blend < 1e-3 {
                continue; // :583
            }
            let sk = ((iy + offy) as usize) * w + ((ix + offx) as usize);
            let dk = (iy as usize) * w + (ix as usize);
            if !use_detail {
                r[dk] = intp(blend, r[sk], r[dk]);
                g[dk] = intp(blend, g[sk], g[dk]);
                b[dk] = intp(blend, b[sk], b[dk]);
            } else {
                let (sr, sg, sb) = (r[sk], g[sk], b[sk]);
                let (dr, dg, db) = (r[dk], g[dk], b[dk]);
                let (s_y, d_y) = (sg, dg);
                let (su, sv) = (s_y - sb, sr - s_y);
                let (mut du, mut dv) = (d_y - db, dr - d_y);
                let s_y_base = src_y[y * pw + x] * CLIP;
                let s_y_detail = s_y - s_y_base;
                let d_y_base = dst_y[y * pw + x] * CLIP;
                let d_y_detail = d_y - d_y_base;
                let res_y = s_y_base + intp(DETAIL_BLEND, d_y_detail, s_y_detail);
                let d_y = intp(blend, res_y, d_y);
                du = intp(blend, su, du);
                dv = intp(blend, sv, dv);
                r[dk] = dv + d_y;
                b[dk] = d_y - du;
                g[dk] = d_y;
            }
        }
    }
}

/// ipspot.cc:150-218 的 heal：diff = w*(dst-src) 做 Laplace 扩散后贴回。
/// 全部用绝对图像坐标；源像素 = 目标像素 + 平移量。center_x/y = 目标块中心
/// （源码传块角、内部 +featherRadius 折回中心，这里直接传中心）。
#[allow(clippy::too_many_arguments)]
fn heal_patch(
    r: &mut [f32], g: &mut [f32], b: &mut [f32], w: usize,
    offx: i64, offy: i64,
    x1: i64, x2: i64, y1: i64, y2: i64,
    center_x: f32, center_y: f32,
    radius: f32, feather_radius: f32, opacity: f32, detail: i32,
) {
    let pw = (x2 - x1 + 1) as usize;
    let ph = (y2 - y1 + 1) as usize;
    let n = pw * ph;
    let detail_exp = 0.125 * (detail + 1) as f32; // :161
    // diff 补丁 + mask（:159-183）
    let mut diff_r = vec![0f32; n];
    let mut diff_g = vec![0f32; n];
    let mut diff_b = vec![0f32; n];
    let mut mask = vec![0i32; n];
    for y in y1..=y2 {
        let ry = y as f32 - center_y; // :169（center 已折成真中心）
        for x in x1..=x2 {
            let rx = x as f32 - center_x; // :172
            let dist = (rx * rx + ry * ry).sqrt();
            let k = ((y - y1) as usize) * pw + ((x - x1) as usize);
            mask[k] = (dist <= feather_radius) as i32;
            let wt = 1.0 - ((radius - dist).clamp(0.0, radius) / radius.max(1e-3)).powf(detail_exp); // :176
            let sk = ((y + offy) as usize) * w + ((x + offx) as usize);
            let dk = (y as usize) * w + (x as usize);
            diff_r[k] = wt * (r[dk] - r[sk]);
            diff_g[k] = wt * (g[dk] - g[sk]);
            diff_b[k] = wt * (b[dk] - b[sk]);
        }
    }
    heal_laplace_loop(&mut diff_r, &mut diff_g, &mut diff_b, &mask, pw, ph);
    // 贴回（:186-217）
    let sigma = find_sigma(radius, feather_radius);
    for y in y1..=y2 {
        let ry = y as f32 - center_y;
        for x in x1..=x2 {
            let rx = x as f32 - center_x;
            let dist = (rx * rx + ry * ry).sqrt();
            let blend = opacity
                * (if dist <= radius { 1.0 } else { feather_factor(dist, radius, sigma) });
            let k = ((y - y1) as usize) * pw + ((x - x1) as usize);
            let sk = ((y + offy) as usize) * w + ((x + offx) as usize);
            let dk = (y as usize) * w + (x as usize);
            let (res_r, res_g, res_b) = (r[sk] + diff_r[k], g[sk] + diff_g[k], b[sk] + diff_b[k]);
            r[dk] = intp(blend, res_r, r[dk]);
            g[dk] = intp(blend, res_g, g[dk]);
            b[dk] = intp(blend, res_b, b[dk]);
        }
    }
}

/// ipspot.cc:122-148 的 heal_laplace_loop：diff 图在 mask 内做 Laplace 松弛，
/// SOR 系数 w=1.4，迭代 MAX_ITER = min(max(w,h)*2, 1000)。
fn heal_laplace_loop(dr: &mut [f32], dg: &mut [f32], db: &mut [f32], mask: &[i32], pw: usize, ph: usize) {
    let max_iter = (pw.max(ph) * 2).min(1000);
    const W: f32 = 1.4;
    const W1: f32 = 1.0 - W;
    const W2: f32 = W / 4.0;
    if pw < 3 || ph < 3 {
        return;
    }
    let mut cur = (dr.to_vec(), dg.to_vec(), db.to_vec());
    // 原位 Gauss-Seidel：源码是 OpenMP 行并行的原位 SOR（w=1.4，行间带竞态但
    // 收敛），快照式 Jacobi 对高频模式会发散（|−0.4−1.4μ|>1）。这里按源码的
    // 更新式做顺序原位版本（行为一致、可复现；补丁尺寸 ≤ 2×羽化半径，耗时
    // 与源码同量级）。
    for it in 0..max_iter {
        for y in 1..ph - 1 {
            for x in 1..pw - 1 {
                let k = y * pw + x;
                if mask[k] == 0 {
                    continue;
                }

                // 上下左右邻（ipspot.cc:96-104 的 next()，原位读）
                let upd = |s: &mut [f32]| -> f32 {
                    s[k] * W1 + (s[k - 1] + s[k - pw] + s[k + 1] + s[k + pw]) * W2
                };
                let v0 = upd(&mut cur.0);
                cur.0[k] = v0;
                let v1 = upd(&mut cur.1);
                cur.1[k] = v1;
                let v2 = upd(&mut cur.2);
                cur.2[k] = v2;
            }
        }
    }
    dr.copy_from_slice(&cur.0);
    dg.copy_from_slice(&cur.1);
    db.copy_from_slice(&cur.2);
}

/// ipspot.cc:38-55 的 find_sigma。
fn find_sigma(rr: f32, f: f32) -> f32 {
    if f < 1e-2 {
        return 1e-2;
    }
    let mut m = 0.1f32;
    let mut iter = 0;
    const MAXITER: i32 = 100;
    loop {
        let sigma = 5.0 * (f * m) * (f * m);
        let val = (-(((f - rr).max(0.0)).powi(2) / sigma)).exp();
        iter += 1;
        if val < 5e-3 || iter >= MAXITER {
            return sigma;
        }
        m *= 0.9;
    }
}

/// ipspot.cc:57-60 的 feather_factor。
fn feather_factor(x: f32, radius: f32, sigma: f32) -> f32 {
    lim01((-(((x - radius).max(0.0)).powi(2) / sigma)).exp())
}

#[inline]
fn lim01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

/// ART 的 intp(a, b, c) = a*b + (1-a)*c。
#[inline]
fn intp(w: f32, first: f32, second: f32) -> f32 {
    w * first + (1.0 - w) * second
}

// ===========================================================================
// 测试
// ===========================================================================
#[cfg(test)]
mod tests {
    use super::*;

    /// 白底上一个红斑，从远处取干净源修掉：目标块的红应明显消退。
    /// 源补丁（±羽化半径）不能扫到红斑本身——源采样的是原图，沾到病灶
    /// 会把病灶糊进结果（ART 同一行为，选源要避开别的瑕疵）。
    #[test]
    fn heal_removes_blemish() {
        let w = 64;
        let h = 64;
        let mut px = vec![0.0f32; w * h * 3];
        // 白底
        for i in 0..w * h {
            px[i * 3] = 0.9;
            px[i * 3 + 1] = 0.9;
            px[i * 3 + 2] = 0.9;
        }
        // 红斑（目标）中心 (32,48)，干净源在 (32,8)：源补丁行 -16..32，
        // 红斑在 44..53，互不相交
        for i in 44..53 {
            for j in 28..37 {
                let k = (i * w + j) * 3;
                px[k] = 0.9;
                px[k + 1] = 0.15;
                px[k + 2] = 0.12;
            }
        }
        let e = SpotEntry {
            sx: 32.0, sy: 8.0, tx: 32.0, ty: 48.0,
            radius: 12.0, feather: 1.0, opacity: 1.0, detail: 2,
        };
        remove_spots(&mut px, w, h, (w as u32, h as u32), &[e]);
        let k = (48 * w + 32) * 3;
        assert!(px[k].is_finite() && px[k + 1].is_finite() && px[k + 2].is_finite());
        // 目标中心的绿通道应从 0.15 抬到接近源的白（≥0.7）
        assert!(px[k + 1] > 0.7, "红斑应被修掉: g={}", px[k + 1]);
        // 块外的白底不动
        let out = (2 * w + 2) * 3;
        assert!((px[out] - 0.9).abs() < 1e-4, "块外像素不应被改动");
    }

    /// detail<2 的克隆路径也通（带 guided 细节迁移）。
    #[test]
    fn clone_path_works() {
        let w = 48;
        let h = 48;
        let mut px = vec![0.0f32; w * h * 3];
        for i in 0..w * h {
            px[i * 3] = 0.5;
            px[i * 3 + 1] = 0.5;
            px[i * 3 + 2] = 0.5;
        }
        for i in 20..27 {
            for j in 20..27 {
                let k = (i * w + j) * 3;
                px[k] = 0.9;
            }
        }
        let e = SpotEntry {
            sx: 8.0, sy: 8.0, tx: 24.0, ty: 24.0,
            radius: 8.0, feather: 1.0, opacity: 1.0, detail: 1,
        };
        remove_spots(&mut px, w, h, (w as u32, h as u32), &[e]);
        let k = (24 * w + 24) * 3;
        assert!(px[k].is_finite());
        assert!(px[k] < 0.8, "克隆混合应把红块压下去: r={}", px[k]);
    }

    /// 源块出图的 spot 被安全跳过（不 panic、不出 NaN）。
    #[test]
    fn out_of_bounds_source_is_skipped() {
        let w = 32;
        let h = 32;
        let mut px = vec![0.5f32; w * h * 3];
        let e = SpotEntry {
            sx: -100.0, sy: -100.0, tx: 16.0, ty: 16.0,
            radius: 6.0, feather: 1.0, opacity: 1.0, detail: 2,
        };
        remove_spots(&mut px, w, h, (w as u32, h as u32), &[e]);
        for v in px.iter() {
            assert!(v.is_finite());
        }
    }
}
