//! EXR 按块直接累加到目标盒：不落整幅 f32，省掉两遍全图遍历。
//!
//! image 库那条路解 EXR 会先摊一整幅 Rgb32F/Rgba32F（4096×2048 就是 100 MB），
//! 再跑 `guide_from`（逐像素算亮度只留 1/64）和 `box_f32`（逐格 f64 累加），
//! 两遍全图。实测查看 140ms、缩略图 134ms，且和盒子大小无关——成本全在这三处。
//!
//! exr crate 的 `decompress_parallel` 用线程池并行解压，但解压好的块通过
//! channel 收回调用线程，`set_pixel` 是**串行**回调的（见 `ChunksReader::decompress_parallel`）。
//! 于是可以在回调里把每个源像素按 box 分区直接累加到目标行：
//!   - 没有整幅 f32：只有目标盒的累加器（1920×1080 约 66 MB f64）；
//!   - `guide_from` 的抽样在同一趟里做，口径逐点照搬；
//!   - `box_f32` 的分区/计数用同一套公式预生成反查表，不受块到达顺序影响。
//!
//! 出图交给 `job::tone_map`，和旧路共用同一条色调映射，保证观感一致。

use std::fs::File;
use std::io::BufReader;

use exr::prelude::*;

use crate::job::{ToneGuide, tone_map};
use crate::{Rgba, View};

/// 目标盒的累加器。`set_pixel` 串行调用，写这里没有数据竞争。
struct Acc {
    /// 显示窗宽/高（源尺寸）
    wu: usize,
    hu: usize,
    /// 目标盒宽/高
    tw: usize,
    th: usize,
    /// 每像素通道数：3（无 A）/ 4（有 A）
    stride: usize,
    /// tw*th*stride 个 f64 累加和
    sum: Vec<f64>,
    /// 每目标格覆盖的源像素数（box_f32 的 n）
    bin_n: Vec<u32>,
    /// ceil(wu*hu/64) 个曝光样本（未覆盖的显示窗像素保持 0，和 image 库一致）
    samp: Vec<f32>,
    /// 源行 → 目标行（按 box_f32 的分区公式预生成）
    row_ty: Vec<usize>,
    /// 源列 → 目标列
    col_tx: Vec<usize>,
    /// 数据窗原点在显示窗坐标里的偏移
    off_x: i32,
    off_y: i32,
}

impl Acc {
    fn new(wu: usize, hu: usize, tw: usize, th: usize, stride: usize, off_x: i32, off_y: i32) -> Self {
        let npx = tw * th;
        let mut row_ty = vec![0usize; hu];
        for ty in 0..th {
            let y0 = ty * hu / th;
            let y1 = (((ty + 1) * hu / th).max(y0 + 1)).min(hu);
            for y in y0..y1 {
                row_ty[y] = ty;
            }
        }
        let mut col_tx = vec![0usize; wu];
        for tx in 0..tw {
            let x0 = tx * wu / tw;
            let x1 = (((tx + 1) * wu / tw).max(x0 + 1)).min(wu);
            for x in x0..x1 {
                col_tx[x] = tx;
            }
        }
        let mut bin_n = vec![0u32; npx];
        for ty in 0..th {
            let y0 = ty * hu / th;
            let y1 = (((ty + 1) * hu / th).max(y0 + 1)).min(hu);
            for tx in 0..tw {
                let x0 = tx * wu / tw;
                let x1 = (((tx + 1) * wu / tw).max(x0 + 1)).min(wu);
                bin_n[ty * tw + tx] = ((y1 - y0) * (x1 - x0)) as u32;
            }
        }
        Self {
            wu,
            hu,
            tw,
            th,
            stride,
            sum: vec![0.0; npx * stride],
            bin_n,
            samp: vec![0.0; (wu * hu).div_ceil(64).max(1)],
            row_ty,
            col_tx,
            off_x,
            off_y,
        }
    }

    #[inline]
    fn put(&mut self, dx: usize, dy: usize, r: f32, g: f32, b: f32, a: f32) {
        // image 库把数据窗坐标加上偏移写进显示窗缓冲，窗外像素留 0。
        if dx >= self.wu || dy >= self.hu {
            return;
        }
        // guide_from 的抽样：按显示窗行序的像素索引，每 64 个取一个。
        let i = dy * self.wu + dx;
        if i & 63 == 0 {
            self.samp[i >> 6] = (0.2126 * r + 0.7152 * g + 0.0722 * b).max(0.0);
        }
        // box_f32 的分区：反查表给出这个源像素落在哪个目标格。
        let t = self.row_ty[dy] * self.tw + self.col_tx[dx];
        let d = t * self.stride;
        self.sum[d] += r as f64;
        self.sum[d + 1] += g as f64;
        self.sum[d + 2] += b as f64;
        if self.stride == 4 {
            self.sum[d + 3] += a as f64;
        }
    }

    /// 归一成目标盒的 f32 行，并复刻 guide_from 的中位数/过曝比例。
    fn finish(self) -> (Vec<f32>, ToneGuide) {
        let npx = self.tw * self.th;
        let mut avg = vec![0f32; npx * self.stride];
        for t in 0..npx {
            let n = self.bin_n[t].max(1) as f64;
            let d = t * self.stride;
            for c in 0..self.stride {
                avg[d + c] = (self.sum[d + c] / n) as f32;
            }
        }
        let mut samp = self.samp;
        samp.sort_unstable_by(|a, b| a.partial_cmp(b).unwrap());
        let p50 = samp.get(samp.len() / 2).copied().unwrap_or(f32::INFINITY);
        let over1 = if samp.is_empty() {
            0.0
        } else {
            samp.iter().filter(|&&v| v > 1.0).count() as f32 / samp.len() as f32
        };
        (avg, ToneGuide { p50, over1 })
    }
}

fn text(s: &str) -> exr::meta::attribute::Text {
    exr::meta::attribute::Text::from(s)
}

/// 新旧两条 EXR 路都能用同一份 exe 跑：`XSEE_EXR_OLD=1` 走旧 image 库那条，用于逐点对拍。
pub fn enabled() -> bool {
    std::env::var("XSEE_EXR_OLD").is_err()
}

/// 照查看器精确帧那条路解一张 EXR，返回紧凑 BGRA（和 `image_lib_view` 同口径）。
/// 任何一步不支持就返回 None，让调用方回落到 image 库那条旧路。
pub fn decode_view(path: &str, bw: u32, bh: u32) -> Option<View> {
    let file = File::open(path).ok()?;
    let reader = exr::block::read(BufReader::with_capacity(1 << 20, file), false).ok()?;
    // 和 image 库的 OpenExrDecoder 同一个选层口径：第一个非 deep、含 R/G/B 的层。
    let hi = reader.headers().iter().position(|h| {
        !h.deep && ["R", "G", "B"].iter().all(|&c| h.channels.find_index_of_channel(&text(c)).is_some())
    })?;
    let header = &reader.headers()[hi];
    let dw = header.shared_attributes.display_window;
    let nw: u32 = dw.size.x().try_into().ok()?;
    let nh: u32 = dw.size.y().try_into().ok()?;
    if nw == 0 || nh == 0 {
        return None;
    }
    let layer_pos = header.own_attributes.layer_position;
    let off = layer_pos - dw.position;
    let has_alpha = header.channels.find_index_of_channel(&text("A")).is_some();
    let stride = if has_alpha { 4 } else { 3 };
    let (tw, th) = if bw == 0 || bh == 0 {
        (nw, nh)
    } else {
        crate::dec::fit(nw, nh, bw, bh)
    };
    if tw == 0 || th == 0 {
        return None;
    }
    let (wu, hu) = (nw as usize, nh as usize);
    let (off_x, off_y) = (off.x(), off.y());

    let image = read()
        .no_deep_data()
        .largest_resolution_level()
        .rgba_channels(
            move |_size: exr::math::Vec2<usize>, _channels| {
                Acc::new(wu, hu, tw as usize, th as usize, stride, off_x, off_y)
            },
            |acc: &mut Acc, pos: exr::math::Vec2<usize>, (r, g, b, a): (f32, f32, f32, f32)| {
                let dx = pos.x() as i32 + acc.off_x;
                let dy = pos.y() as i32 + acc.off_y;
                if dx >= 0 && dy >= 0 {
                    acc.put(dx as usize, dy as usize, r, g, b, a);
                }
            },
        )
        .first_valid_layer()
        .all_attributes()
        .from_chunks(reader)
        .ok()?;

    let acc = image.layer_data.channel_data.pixels;
    let (avg, guide) = acc.finish();
    let mut px = tone_map(&avg, tw as usize * th as usize, has_alpha, Some(guide));
    // tone_map 给 RGBA，View 要 BGRA。
    for p in px.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
    Some(View {
        w: tw,
        h: th,
        nw,
        nh,
        px,
    })
}

/// 给缩略图那条线用的一趟式出图：返回已 tone_map 的紧凑 RGBA（不是 BGRA）。
/// tier_thumb 先按屏幕档解一张存盘，缩略图从它 resize，所以这里和查看共用同一份。
pub fn decode_rgba(path: &str, bw: u32, bh: u32) -> Option<(u32, u32, Rgba)> {
    let v = decode_view(path, bw, bh)?;
    // View 是 BGRA，换回 RGBA。
    let mut px = v.px;
    for p in px.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
    Some((v.w, v.h, Rgba { w: v.w, h: v.h, px }))
}
