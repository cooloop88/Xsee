//! 编辑器的像素运算。全部在 RGBA8 上做，alpha 原样保留；
//! 参数含义按 nomacs 3.22.4 的 DkImageStorage / DkManipulatorsIpl 对齐。

use image::RgbaImage;
use image::imageops::FilterType;

fn apply_lut(img: &mut RgbaImage, lut: &[[u8; 256]; 3]) {
    for p in img.pixels_mut() {
        for c in 0..3 {
            p.0[c] = lut[c][p.0[c] as usize];
        }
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
