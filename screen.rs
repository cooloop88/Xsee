//! 屏幕档：解码一次要几百毫秒到几秒的那几种大图，第一遍看完就把色调映射完、
//! 缩到屏幕长边的 JPEG 写进自己那本缓存（`bigview.idx` / `bigview.dat`，和缩略图分开放）；
//! 下次翻到直接贴，不再付第二次解码钱。
//! 普通 JPEG 不走这一套：它自己有 DCT 降档，翻页本来就快，再存一份屏幕档
//! 反而要先把 44 MP 全解一遍。

use crate::cache;
use crate::{Rgba, View};

/// 存档长边。跟本机画布同档（2560 宽），存下来既不用放大也谈不上糊。
/// 改这个数就是换代：旧键自然不再命中，下次看时按新口径重存。
///
/// 2026-11-27 换代 2560 → 2561：上一版的 hdr/exr 屏幕档是"抽样解码"生成的
/// （目标行只解 1 条源扫描线，垂直方向丢八九成行），看着糊；解码已改成全解，
/// 但盘上那些旧档不会自己失效。加 1 像素即让整本旧档作废、按新口径重存。
pub const LONG: u32 = 2561;
/// 少于这么多像素不值得存：一次全解也就百来毫秒。
const MIN_PIX: u64 = 8_000_000;
/// 慢格式之外，像素夸张到这个程度的也存一份（大 PNG 解一次要一秒）。
const BIG_PIX: u64 = 40_000_000;
/// 屏幕档质量。缩略图那档是 75，这张是要当原图看的。
const QUALITY: u8 = 85;

fn ext_lower(path: &str) -> String {
    path.rsplit('.').next().unwrap_or("").to_ascii_lowercase()
}

/// 有 DCT 降档的格式不走这一套。
pub fn has_tier(path: &str) -> bool {
    matches!(ext_lower(path).as_str(), "jpg" | "jpeg" | "jpe" | "jfif")
}

/// 解码一遍要几百毫秒到几秒的格式：psd/psb 是整幅合成图，tif 常有几百 MB，
/// dds 是大贴图，avif/jxr 解码器本来就慢。浮点那几种由 [`floats`] 先走。
fn slow_ext(path: &str) -> bool {
    matches!(
        ext_lower(path).as_str(),
        "psd" | "psb" | "tif" | "tiff" | "dds" | "avif" | "jxr" | "wdp" | "hdp"
    )
}

/// 浮点环境图。这两种不管多大都要把整份文件读进来做色调映射，
/// 所以浏览格子解缩略图那一趟就顺手把屏幕档一起做出来（见 job::tier_thumb）。
pub fn floats(path: &str) -> bool {
    matches!(ext_lower(path).as_str(), "hdr" | "pic" | "exr")
}

/// 屏幕档只对这两种浮点图开放。
fn float_cache(path: &str) -> bool {
    matches!(ext_lower(path).as_str(), "hdr" | "exr")
}

/// 屏幕档缓存总开关。**暂时关着**：双击查看一律真解码原图（RAW 就是重新显影），
/// 不读也不写盘上那份已经把影调烘死的成品 JPEG。代码全部保留，改回 true 即恢复。
///
/// 关掉的原因：成品 JPEG 的影调/颜色是出图当时的，出图口径一改（比如 RAW 补了
/// 自动色阶）旧档就和真解码对不上——「适应窗口」与「实际大小」同一张图两个样。
const TIER_CACHE: bool = false;

/// 这张要不要走屏幕档。相机 RAW 平时不在此列：只有机内预览，翻页本来就快；
/// 真解码开着时显影要几百毫秒起，和 PSD/TIFF 同样值得存一份。
/// RAW 以前从没存过屏幕档，开关换挡不存在新旧口径混缓存。
pub fn wants(path: &str, nw: u32, nh: u32) -> bool {
    // .hdr / .exr 不受下面总开关约束：解码要把整份文件读进来做色调映射，
    // 存一份屏幕档后第二次起直接贴，也不用再渐进。其余浮点格式仍按总开关。
    if float_cache(path) {
        return true;
    }
    if !TIER_CACHE {
        return false;
    }
    if has_tier(path) {
        return false;
    }
    if crate::preview::is_raw(path) {
        return crate::job::raw_dev_on();
    }
    let pix = nw as u64 * nh as u64;
    (slow_ext(path) && pix >= MIN_PIX) || pix >= BIG_PIX
}

/// 屏幕档的解码盒子：长边缩到 LONG，小图不放大。
pub fn box_of(nw: u32, nh: u32) -> (u32, u32) {
    let (w, h) = (nw.max(1), nh.max(1));
    let long = w.max(h);
    if long <= LONG {
        return (w, h);
    }
    let s = LONG as f64 / long as f64;
    (
        ((w as f64 * s).round() as u32).max(1),
        ((h as f64 * s).round() as u32).max(1),
    )
}

/// 这张的屏幕档在不在盘上。只查索引，不碰数据段、不解 JPEG，几微秒的事。
pub fn on_disk(path: &str, nw: u32, nh: u32) -> bool {
    let (bw, bh) = box_of(nw, nh);
    cache::tier_has(path, bw, bh)
}

/// 读回屏幕档。缓存关着、原图改过、条目不完整都算没有。
pub fn load(path: &str, nw: u32, nh: u32) -> Option<View> {
    let (bw, bh) = box_of(nw, nh);
    let img = cache::tier_peek(path, bw, bh)?;
    let mut px = img.px;
    for p in px.chunks_exact_mut(4) {
        p.swap(0, 2);
        p[3] = 255;
    }
    Some(View {
        w: img.w,
        h: img.h,
        nw,
        nh,
        px,
    })
}

/// 把已经按 box_of 解好的这一帧存成屏幕档。解的不是这一档就别存。
pub fn save(path: &str, v: &View) {
    // .hdr / .exr 始终存：查看器靠它第二次起直接贴、不再渐进。
    if !TIER_CACHE && !float_cache(path) {
        return;
    }
    let (bw, bh) = box_of(v.nw, v.nh);
    if (v.w as u64) * (v.h as u64) * 2 < (bw as u64) * (bh as u64) {
        return;
    }
    let mut px = Vec::with_capacity(v.px.len());
    for p in v.px.chunks_exact(4) {
        px.extend_from_slice(&[p[2], p[1], p[0], 0xFF]);
    }
    let img = Rgba { w: v.w, h: v.h, px };
    let Some(jpg) = cache::encode_quality(&img, QUALITY) else {
        return;
    };
    cache::tier_store_jpg(path, bw, bh, &img, jpg);
}
