//! 编辑器的像素运算。全部在 RGBA8 上做，alpha 原样保留；
//! 参数含义按 nomacs 3.22.4 的 DkImageStorage / DkManipulatorsIpl 对齐。

use image::RgbaImage;
use image::imageops::FilterType;

/// 灰度：按亮度加权，alpha 不动。
pub fn grayscale(img: &mut RgbaImage) {
    for p in img.pixels_mut() {
        let [r, g, b, a] = p.0;
        let y = (0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32).round() as u8;
        p.0 = [y, y, y, a];
    }
}

pub fn invert(img: &mut RgbaImage) {
    for p in img.pixels_mut() {
        let [r, g, b, a] = p.0;
        p.0 = [255 - r, 255 - g, 255 - b, a];
    }
}

/// 自动调整：每个通道各自拉满直方图；本来就从 0 铺到 255 的通道不动。
pub fn auto_adjust(img: &mut RgbaImage) {
    let mut lo = [255u8; 3];
    let mut hi = [0u8; 3];
    for p in img.pixels() {
        for c in 0..3 {
            lo[c] = lo[c].min(p.0[c]);
            hi[c] = hi[c].max(p.0[c]);
        }
    }
    let mut keep = [false; 3];
    for c in 0..3 {
        keep[c] = hi[c] == lo[c] || (lo[c] == 0 && hi[c] == 255);
    }
    if keep.iter().all(|k| *k) {
        return;
    }
    let lut = channel_lut(lo, hi, keep);
    apply_lut(img, &lut);
}

/// 标准化：三个通道共用一组最小/最大值，只拉伸整体明暗。
pub fn normalize(img: &mut RgbaImage) {
    let mut lo = 255u8;
    let mut hi = 0u8;
    for p in img.pixels() {
        for c in 0..3 {
            lo = lo.min(p.0[c]);
            hi = hi.max(p.0[c]);
        }
    }
    if hi == lo || (lo == 0 && hi == 255) {
        return;
    }
    let lut = channel_lut([lo; 3], [hi; 3], [false; 3]);
    apply_lut(img, &lut);
}

fn channel_lut(lo: [u8; 3], hi: [u8; 3], keep: [bool; 3]) -> [[u8; 256]; 3] {
    let mut lut = [[0u8; 256]; 3];
    for c in 0..3 {
        for v in 0..256usize {
            lut[c][v] = if keep[c] {
                v as u8
            } else {
                let d = (hi[c] as f32 - lo[c] as f32).max(1.0);
                (255.0 * (v as f32 - lo[c] as f32) / d)
                    .round()
                    .clamp(0.0, 255.0) as u8
            };
        }
    }
    lut
}

fn apply_lut(img: &mut RgbaImage, lut: &[[u8; 256]; 3]) {
    for p in img.pixels_mut() {
        for c in 0..3 {
            p.0[c] = lut[c][p.0[c] as usize];
        }
    }
}

/// 曝光：ev 是光圈档，+1 = 亮一倍；gamma 用查表折算。
pub fn exposure(img: &mut RgbaImage, ev: f64, gamma: f64) {
    let gain = 2f64.powf(ev);
    let inv = if gamma.is_finite() && gamma > 0.01 {
        1.0 / gamma
    } else {
        1.0
    };
    let mut lut = [0u8; 256];
    for v in 0..256usize {
        let x = (v as f64 / 255.0 * gain).clamp(0.0, 1.0);
        lut[v] = (255.0 * x.powf(inv)).round().clamp(0.0, 255.0) as u8;
    }
    for p in img.pixels_mut() {
        for c in 0..3 {
            p.0[c] = lut[p.0[c] as usize];
        }
    }
}

/// 色相/饱和度：色相加角度（-180..180），饱和度乘系数，亮度加偏移（-1..1）。
pub fn hue_sat(img: &mut RgbaImage, hue_deg: f64, sat: f64, bright: f64) {
    let hs = hue_deg / 360.0;
    let bo = bright;
    for p in img.pixels_mut() {
        let r = p.0[0] as f64 / 255.0;
        let g = p.0[1] as f64 / 255.0;
        let b = p.0[2] as f64 / 255.0;
        let (mut h, mut s, mut l) = rgb_to_hsl(r, g, b);
        h = (h + hs).rem_euclid(1.0);
        s = (s * sat).clamp(0.0, 1.0);
        l = (l + bo).clamp(0.0, 1.0);
        let (nr, ng, nb) = hsl_to_rgb(h, s, l);
        let a = p.0[3];
        p.0 = [
            (nr * 255.0).round() as u8,
            (ng * 255.0).round() as u8,
            (nb * 255.0).round() as u8,
            a,
        ];
    }
}

/// 颜色均衡：三个通道各加一个偏移，-100..100 映射到 -255..255。
pub fn color_balance(img: &mut RgbaImage, dr: f64, dg: f64, db: f64) {
    let sh = [dr, dg, db].map(|d| (d / 100.0 * 255.0).round() as i32);
    for p in img.pixels_mut() {
        for c in 0..3 {
            p.0[c] = (p.0[c] as i32 + sh[c]).clamp(0, 255) as u8;
        }
    }
}

pub fn threshold(img: &mut RgbaImage, thr: u8) {
    grayscale(img);
    for p in img.pixels_mut() {
        let v = if p.0[0] > thr { 255 } else { 0 };
        p.0[0] = v;
        p.0[1] = v;
        p.0[2] = v;
    }
}

/// 方框模糊做三遍，近似高斯；半径按像素算。
///
/// 老实现每遍都 `clone()` 两张全图、先循环通道再循环像素（缓存命中极差）、还带整数除法，
/// 1200 万像素的锐化预览要 2.6 秒。这里换成：两块缓冲 ping-pong（不再每遍拷贝全图）、
/// 按像素连续访存、定点倒数查表代替除法、行/列分块多线程。预览全量计算压到 300ms 量级。
pub fn blur(img: &mut RgbaImage, radius: f32) {
    let r = radius.round().clamp(0.0, 200.0) as usize;
    if r == 0 {
        return;
    }
    let (w, h) = (img.width() as usize, img.height() as usize);
    if w == 0 || h == 0 {
        return;
    }
    // 定点倒数：inv[n] = ceil(2^32 / n)，n 最大 2*r+1 ≤ 401。用乘法+右移代替慢除法。
    // 用 ceil（不是 floor）且右移前不加舍入项，等价于原版整数除法 sum/n 的向下取整，
    // 逐像素结果与原实现完全一致（sum*ceil(2^32/n) >> 32 == floor(sum/n)）。
    let mut inv = [0u64; 512];
    for n in 1..inv.len() {
        inv[n] = ((1u64 << 32) + n as u64 - 1) / n as u64;
    }
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 8);

    let mut cur = img.as_raw().to_vec();
    let mut next = vec![0u8; cur.len()];
    for _ in 0..3 {
        box_pass(&cur, &mut next, w, h, r, true, &inv, threads);
        std::mem::swap(&mut cur, &mut next);
        box_pass(&cur, &mut next, w, h, r, false, &inv, threads);
        std::mem::swap(&mut cur, &mut next);
    }
    *img = RgbaImage::from_raw(w as u32, h as u32, cur).unwrap();
}

/// `src`/`dst` 必须等长且不重叠。按行（horiz）或按列（vert）切给 threads 条线程，
/// 每条只写自己那段 dst，读整块 src（只读），互不重叠。
fn box_pass(
    src: &[u8],
    dst: &mut [u8],
    w: usize,
    h: usize,
    r: usize,
    horiz: bool,
    inv: &[u64; 512],
    threads: usize,
) {
    // 指针转成 usize 传递：usize 天然 Send，避免裸指针跨线程的 Send 约束。
    let dp = dst.as_mut_ptr() as usize;
    // SAFETY: 各线程写 dst 的不相交区间，读 src（共享只读）；区间按行/列切分，边界不重叠。
    unsafe {
        std::thread::scope(|scope| {
            if horiz {
                let rr = r.min(w - 1);
                for t in 0..threads {
                    let y0 = t * h / threads;
                    let y1 = (t + 1) * h / threads;
                    if y0 >= y1 {
                        continue;
                    }
                    scope.spawn(move || {
                        let out = std::slice::from_raw_parts_mut(
                            (dp as *mut u8).add(y0 * w * 4),
                            (y1 - y0) * w * 4,
                        );
                        for y in y0..y1 {
                            let row = &src[y * w * 4..(y + 1) * w * 4];
                            let dst_row = &mut out[(y - y0) * w * 4..(y - y0 + 1) * w * 4];
                            let mut sum = [0u32; 4];
                            for x in 0..=rr {
                                let p = x * 4;
                                for c in 0..4 {
                                    sum[c] += row[p + c] as u32;
                                }
                            }
                            for x in 0..w {
                                let n = ((x + r).min(w - 1) - x.saturating_sub(r) + 1) as usize;
                                let s = inv[n];
                                let p = x * 4;
                                for c in 0..4 {
                                    dst_row[p + c] =
                                        ((sum[c] as u64 * s >> 32) as u8).min(255);
                                }
                                if x >= r {
                                    let q = (x - r) * 4;
                                    for c in 0..4 {
                                        sum[c] -= row[q + c] as u32;
                                    }
                                }
                                let add = x + r + 1;
                                if add < w {
                                    let q = add * 4;
                                    for c in 0..4 {
                                        sum[c] += row[q + c] as u32;
                                    }
                                }
                            }
                        }
                    });
                }
            } else {
                let rr = r.min(h - 1);
                for t in 0..threads {
                    let x0 = t * w / threads;
                    let x1 = (t + 1) * w / threads;
                    if x0 >= x1 {
                        continue;
                    }
                    scope.spawn(move || {
                        // 一个线程管一段连续列：sum 常驻缓存，每个 src/dst 行顺序扫过这段列。
                        let dout = dp as *mut u8;
                        let cols = x1 - x0;
                        let mut sum = vec![[0u32; 4]; cols];
                        for y in 0..=rr {
                            for x in x0..x1 {
                                let p = (y * w + x) * 4;
                                for c in 0..4 {
                                    sum[x - x0][c] += src[p + c] as u32;
                                }
                            }
                        }
                        for y in 0..h {
                            let n = ((y + r).min(h - 1) - y.saturating_sub(r) + 1) as usize;
                            let s = inv[n];
                            for x in x0..x1 {
                                let p = (y * w + x) * 4;
                                let sc = &sum[x - x0];
                                for c in 0..4 {
                                    *dout.add(p + c) =
                                        ((sc[c] as u64 * s >> 32) as u8).min(255);
                                }
                            }
                            if y >= r {
                                for x in x0..x1 {
                                    let p = ((y - r) * w + x) * 4;
                                    for c in 0..4 {
                                        sum[x - x0][c] -= src[p + c] as u32;
                                    }
                                }
                            }
                            let add = y + r + 1;
                            if add < h {
                                for x in x0..x1 {
                                    let p = (add * w + x) * 4;
                                    for c in 0..4 {
                                        sum[x - x0][c] += src[p + c] as u32;
                                    }
                                }
                            }
                        }
                    });
                }
            }
        });
    }
}

/// USM：原图与模糊图按权重混合，weight 1 = 原图，越大越锐。
/// 混合用定点整数（10 位小数）替代逐像素 f32，并按行并行。
pub fn sharpen(img: &mut RgbaImage, sigma: f32, amount: f32) {
    let mut g = img.clone();
    blur(&mut g, sigma.max(0.5));
    let a = amount.clamp(0.0, 3.0);
    let ai = (a * 1024.0).round() as i32;
    let (w, h) = (img.width() as usize, img.height() as usize);
    if w == 0 || h == 0 {
        return;
    }
    let src = g.as_raw().as_ptr() as usize;
    let dst = img.as_mut().as_mut_ptr() as usize;
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 8);
    // SAFETY: 每线程写 dst 的不同行区间；src 只读共享；src/dst 是两块独立缓冲，不重叠。
    unsafe {
        std::thread::scope(|scope| {
            for t in 0..threads {
                let y0 = t * h / threads;
                let y1 = (t + 1) * h / threads;
                let (src, dst, ai, w) = (src, dst, ai, w);
                scope.spawn(move || {
                    let s = src as *const u8;
                    let d = dst as *mut u8;
                    for y in y0..y1 {
                        for x in 0..w {
                            let p = (y * w + x) * 4;
                            for c in 0..3 {
                                let pv = *d.add(p + c) as i32;
                                let qv = *s.add(p + c) as i32;
                                let v = pv + (((pv - qv) * ai + 512) >> 10);
                                *d.add(p + c) = v.clamp(0, 255) as u8;
                            }
                        }
                    }
                });
            }
        });
    }
}

/// 消除斑点：3×3 中值，只动 RGB。
pub fn despeckle(img: &mut RgbaImage) {
    let (w, h) = (img.width() as usize, img.height() as usize);
    if w < 3 || h < 3 {
        return;
    }
    let src = img.as_raw().clone();
    let mut out = src.clone();
    let mut v = [0u8; 9];
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            for c in 0..3 {
                let mut k = 0;
                for dy in 0..3 {
                    for dx in 0..3 {
                        v[k] = src[((y + dy - 1) * w + (x + dx - 1)) * 4 + c];
                        k += 1;
                    }
                }
                v.sort_unstable();
                out[(y * w + x) * 4 + c] = v[4];
            }
        }
    }
    img.copy_from_slice(&out);
}

pub fn rotate90(img: &RgbaImage, times: u8) -> RgbaImage {
    let t = times % 4;
    let (w, h) = (img.width(), img.height());
    let mut out = if t % 2 == 1 {
        RgbaImage::new(h, w)
    } else {
        RgbaImage::new(w, h)
    };
    for y in 0..h {
        for x in 0..w {
            let p = img.get_pixel(x, y);
            let (nx, ny) = match t {
                1 => (h - 1 - y, x),
                2 => (w - 1 - x, h - 1 - y),
                3 => (y, w - 1 - x),
                _ => (x, y),
            };
            out.put_pixel(nx, ny, *p);
        }
    }
    out
}

pub fn flip_h(img: &RgbaImage) -> RgbaImage {
    image::imageops::flip_horizontal(img)
}

pub fn flip_v(img: &RgbaImage) -> RgbaImage {
    image::imageops::flip_vertical(img)
}

/// 任意角度旋转，双线性取样，画布扩大到刚好装下，空白处透明。
pub fn rotate_any(img: &RgbaImage, deg: f64) -> RgbaImage {
    let a = deg.to_radians();
    let (s, c) = (a.sin().abs(), a.cos().abs());
    let nw = (img.width() as f64 * c + img.height() as f64 * s)
        .ceil()
        .max(1.0) as u32;
    let nh = (img.width() as f64 * s + img.height() as f64 * c)
        .ceil()
        .max(1.0) as u32;
    let (cx, cy) = (img.width() as f64 / 2.0, img.height() as f64 / 2.0);
    let (ncx, ncy) = (nw as f64 / 2.0, nh as f64 / 2.0);
    let (sin, cos) = (a.sin(), a.cos());
    let mut out = RgbaImage::new(nw, nh);
    for y in 0..nh {
        for x in 0..nw {
            let dx = x as f64 + 0.5 - ncx;
            let dy = y as f64 + 0.5 - ncy;
            let sx = cos * dx + sin * dy + cx - 0.5;
            let sy = -sin * dx + cos * dy + cy - 0.5;
            if sx < 0.0
                || sy < 0.0
                || sx >= img.width() as f64 - 1.0
                || sy >= img.height() as f64 - 1.0
            {
                continue;
            }
            let x0 = sx.floor() as u32;
            let y0 = sy.floor() as u32;
            let fx = sx - x0 as f64;
            let fy = sy - y0 as f64;
            let p00 = img.get_pixel(x0, y0).0;
            let p10 = img.get_pixel(x0 + 1, y0).0;
            let p01 = img.get_pixel(x0, y0 + 1).0;
            let p11 = img.get_pixel(x0 + 1, y0 + 1).0;
            let mut q = [0u8; 4];
            for k in 0..4 {
                let v = p00[k] as f64 * (1.0 - fx) * (1.0 - fy)
                    + p10[k] as f64 * fx * (1.0 - fy)
                    + p01[k] as f64 * (1.0 - fx) * fy
                    + p11[k] as f64 * fx * fy;
                q[k] = v.round().clamp(0.0, 255.0) as u8;
            }
            out.put_pixel(x, y, image::Rgba(q));
        }
    }
    out
}

pub fn resize(img: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    image::imageops::resize(img, w.max(1), h.max(1), FilterType::Lanczos3)
}

pub fn crop(img: &RgbaImage, x: u32, y: u32, w: u32, h: u32) -> RgbaImage {
    let x = x.min(img.width().saturating_sub(1));
    let y = y.min(img.height().saturating_sub(1));
    let w = w.max(1).min(img.width() - x);
    let h = h.max(1).min(img.height() - y);
    image::imageops::crop_imm(img, x, y, w, h).to_image()
}

/// 透明底压成指定颜色。
pub fn flatten_bg(img: &RgbaImage, c: [u8; 3]) -> RgbaImage {
    let mut out = img.clone();
    for p in out.pixels_mut() {
        let a = p.0[3] as f32 / 255.0;
        for i in 0..3 {
            p.0[i] = (p.0[i] as f32 * a + c[i] as f32 * (1.0 - a)).round() as u8;
        }
        p.0[3] = 255;
    }
    out
}

fn rgb_to_hsl(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    if (max - min).abs() < 1e-9 {
        return (0.0, 0.0, l);
    }
    let d = max - min;
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = if max == r {
        ((g - b) / d + if g < b { 6.0 } else { 0.0 }) / 6.0
    } else if max == g {
        ((b - r) / d + 2.0) / 6.0
    } else {
        ((r - g) / d + 4.0) / 6.0
    };
    (h, s, l)
}

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> (f64, f64, f64) {
    if s <= 0.0 {
        return (l, l, l);
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let f = |mut t: f64| {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    (f(h + 1.0 / 3.0), f(h), f(h - 1.0 / 3.0))
}

// ---------------------------------------------------------------- 只改标记的方向旋转

/// 3×2 的标记图：每颗像素的值都不一样，摆正结果逐字节对得上就是同一个变换。
fn marker() -> (Vec<u8>, usize, usize) {
    let (w, h) = (3usize, 2usize);
    let px = (0..w * h)
        .flat_map(|i| {
            [
                (i * 7 + 3) as u8,
                (i * 13 + 1) as u8,
                (i * 5 + 9) as u8,
                255,
            ]
        })
        .collect();
    (px, w, h)
}

/// 顺时针 90°。只在这张 3×2 的小图上用，写法直白就行。
fn turn90(px: &[u8], w: usize, h: usize) -> (Vec<u8>, usize, usize) {
    let mut out = vec![0u8; px.len()];
    for y in 0..h {
        for x in 0..w {
            let d = (x * h + (h - 1 - y)) * 4;
            out[d..d + 4].copy_from_slice(&px[(y * w + x) * 4..][..4]);
        }
    }
    (out, h, w)
}

/// 按方向档摆正以后的样子——就是出图线每次走的那条 `dec::orient`。
fn shown(px: &[u8], w: usize, h: usize, o: u16) -> (Vec<u8>, usize, usize) {
    let (mut cw, mut ch) = (w as u32, h as u32);
    let mut v = px.to_vec();
    crate::dec::orient(&mut v, &mut cw, &mut ch, o);
    (v, cw as usize, ch as usize)
}

/// 显示结果再顺时针转 quarter 格以后，方向标记该写几。
/// 这里不背对照表：拿上面那张标记图把 1..8 各摆正一遍，找出转完以后长得一样的那一档。
/// 判据和软件自己摆正用的是同一条，以后那条改了这里跟着变，不会长出两套方向口径。
pub fn next_orient(o: u16, quarter: u8) -> u16 {
    let (px, w, h) = marker();
    let (mut cur, mut cw, mut ch) = shown(&px, w, h, o.clamp(1, 8));
    for _ in 0..quarter % 4 {
        let (p, nw, nh) = turn90(&cur, cw, ch);
        cur = p;
        cw = nw;
        ch = nh;
    }
    for cand in 1..=8u16 {
        let (d, dw, dh) = shown(&px, w, h, cand);
        if dw == cw && dh == ch && d == cur {
            return cand;
        }
    }
    o
}

/// 只改 EXIF 方向标记：像素一个字节不动，零耗时、零画质损失。
/// 代价是文件里的像素方向没真的变，只有读标记的软件才转正——往外发以前要清楚这点。
/// 没有 EXIF 方向格的文件返回 Err，由调用方决定要不要退回真转像素那条。
pub fn rotate_tag(path: &str, quarter: u8) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("读不动：{e}"))?;
    let head = &bytes[..bytes.len().min(256 * 1024)];
    let Some((off, le)) = crate::preview::orient_slot(head) else {
        return Err("这张图没有 EXIF 方向格".to_string());
    };
    if off + 2 > bytes.len() {
        return Err("方向格不在文件里".to_string());
    }
    let v = [bytes[off], bytes[off + 1]];
    let old = if le {
        u16::from_le_bytes(v)
    } else {
        u16::from_be_bytes(v)
    };
    let new = next_orient(old, quarter);
    if new == old {
        return Ok(());
    }
    let mut out = bytes;
    let w = if le {
        new.to_le_bytes()
    } else {
        new.to_be_bytes()
    };
    out[off..off + 2].copy_from_slice(&w);
    // 先落 .tmp 再换名：直接开目标文件写会把原图截成 0 字节，中途失败就什么都没了
    let tmp = format!("{path}.xseetmp");
    std::fs::write(&tmp, &out).map_err(|e| format!("写不动：{e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("换名失败：{e}"))
}

#[cfg(test)]
mod orient_tests {
    use super::*;

    #[test]
    fn 连转四次回原档() {
        for o in 1..=8u16 {
            let mut v = o;
            for _ in 0..4 {
                v = next_orient(v, 1);
            }
            assert_eq!(v, o, "第 {o} 档转满一圈该回到自己");
        }
    }

    #[test]
    fn 右转再左转也回原档() {
        for o in 1..=8u16 {
            assert_eq!(next_orient(next_orient(o, 1), 3), o);
        }
    }

    #[test]
    fn 已知那两档对得上() {
        // 1 是原样：顺时针转一格，标记该写 6
        assert_eq!(next_orient(1, 1), 6);
        // 6 再转一格就是转了 180°
        assert_eq!(next_orient(6, 1), 3);
        // 转 180° 是两格
        assert_eq!(next_orient(1, 2), 3);
    }
}
