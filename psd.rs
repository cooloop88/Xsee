//! PSD/PSB 的合成图（拼合之后那张）自己解。WIC 压根没有 PSD 解码器，
//! 这是这套软件唯一的整格式空洞。
//!
//! 只读图像数据段：头部之后那三节（颜色模式 / 图像资源 / 图层与蒙版）按长度跳过，
//! 不整档进内存——一张 1.1 GB 的档先要 1.1 GB 的堆是白给的，实际要的像素只有 84 MB。

use std::fs::{File, metadata};
use std::io::{BufReader, Read, Seek, SeekFrom};

use rayon::prelude::*;

/// 按绝对偏移读满一段。Windows 的 `seek_read` 不动文件指针，句柄复制一份
/// 就能各读各的——这是按行分块能并行读的前提。
fn read_at(f: &File, buf: &mut [u8], off: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    let mut done = 0usize;
    while done < buf.len() {
        let n = f.seek_read(&mut buf[done..], off + done as u64)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "psd short read",
            ));
        }
        done += n;
    }
    Ok(())
}

/// 合成图像素上限。再往下就是几百 MB 的 BGRA，不如退回档内预览那条 1ms 的路。
const MAX_PIXELS: u64 = 120_000_000;

/// 分块解码的最大线程数。开满 32 路在一张图上抢核没有意义，
/// 而且格子墙那边本来就是多路并发，这里收着点。
const MAX_DECODE_THREADS: usize = 8;

/// 要不要按行分块解。小档分块的开销比干的活还多，走原路。
fn band_count(rows: usize, bytes: usize) -> usize {
    if rows < 64 || bytes < 1 << 20 {
        return 1;
    }
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(MAX_DECODE_THREADS)
        .min(rows)
}

type R = BufReader<File>;

fn u16b(b: &[u8], i: usize) -> usize {
    ((b[i] as usize) << 8) | b[i + 1] as usize
}

fn u32b(b: &[u8], i: usize) -> usize {
    (b[i] as usize) << 24 | (b[i + 1] as usize) << 16 | (b[i + 2] as usize) << 8 | b[i + 3] as usize
}

fn u16(f: &mut R) -> Option<usize> {
    let mut b = [0u8; 2];
    f.read_exact(&mut b).ok()?;
    Some(u16b(&b, 0))
}

fn u32(f: &mut R) -> Option<usize> {
    let mut b = [0u8; 4];
    f.read_exact(&mut b).ok()?;
    Some(u32b(&b, 0))
}

/// 一张解好的合成图。
pub struct Psd {
    pub w: u32,
    pub h: u32,
    /// 色彩模式：1 灰度 / 3 RGB / 4 CMYK。
    pub mode: u16,
    /// 图像资源里那份 ICC（id 1039）。没有就是 None。
    pub icc: Option<Vec<u8>>,
    /// 模式 1/3：BGRA。模式 4：**墨量**，四字节一组，顺序 K,Y,M,C，0 = 无墨
    /// （PSD 里是反相存的，这里已经翻正）。CMYK 不在这里编颜色 ——
    /// 那要按内嵌档算，交给 `dec::cmyk_to_bgra`。
    pub px: Vec<u8>,
}

/// 合成一个像素的 BGRA。chans 是各通道本行的取样缓冲，o 是本像素在行内的字节偏移。
fn emit(
    mode: usize,
    channels: usize,
    depth: usize,
    _sample: usize,
    chans: &[Vec<u8>],
    o: usize,
    dst: &mut [u8],
) {
    let v = |c: usize| -> u8 {
        if depth == 32 {
            let p = &chans[c];
            let f = f32::from_be_bytes([p[o], p[o + 1], p[o + 2], p[o + 3]]);
            (f.clamp(0.0, 1.0) * 255.0).round() as u8
        } else {
            chans[c][o]
        }
    };
    if mode == 1 {
        let g = v(0);
        dst[0] = g;
        dst[1] = g;
        dst[2] = g;
        dst[3] = if channels >= 2 { v(1) } else { 255 };
    } else if mode == 3 {
        dst[2] = v(0);
        dst[1] = v(1);
        dst[0] = v(2);
        dst[3] = if channels >= 4 { v(3) } else { 255 };
    } else {
        // 只交墨量，不在这里编颜色。PSD 的 CMYK 通道是反相存的
        // （255 = 无墨，白纸四个通道都是 255），先取反；
        // 字节序按 mscms 的 BM_CMYKQUADS 实测口径排：K,Y,M,C。
        dst[0] = 255 - v(3); // K
        dst[1] = 255 - v(2); // Y
        dst[2] = 255 - v(1); // M
        dst[3] = 255 - v(0); // C
    }
}

/// 一段连续输出行：每行把所有通道解完就直接拼进最终 BGRA。
/// 没有中间平面，也没有最后那趟拼合拷贝；各段写自己的行，天然无冲突。
#[allow(clippy::too_many_arguments)]
fn emit_band(
    rows: &mut [&mut [u8]],
    width: usize,
    row: usize,
    height: usize,
    channels: usize,
    depth: usize,
    sample: usize,
    mode: usize,
    offs: &[u64],
    rd: &File,
    start: usize,
) -> bool {
    // 一个通道在文件里是连续的一整段，本线程负责的那几行也是其中连续的一截。
    // 一次读进来再在内存里切行，别每解一行就在四个通道区间之间跳着发 ReadFile。
    let mut raws: Vec<Vec<u8>> = Vec::with_capacity(channels);
    for c in 0..channels {
        let i0 = c * height + start;
        let i1 = i0 + rows.len();
        let sz = (offs[i1] - offs[i0]) as usize;
        let mut buf = vec![0u8; sz];
        if read_at(rd, &mut buf, offs[i0]).is_err() {
            return false;
        }
        raws.push(buf);
    }
    let mut chans: Vec<Vec<u8>> = vec![vec![0u8; row]; channels];
    for (j, dst_row) in rows.iter_mut().enumerate() {
        for c in 0..channels {
            let base = c * height + start;
            let i = base + j;
            let a = (offs[i] - offs[base]) as usize;
            let b = (offs[i + 1] - offs[base]) as usize;
            if !unpack_bits(&raws[c][a..b], &mut chans[c]) {
                return false;
            }
        }
        for x in 0..width {
            emit(
                mode,
                channels,
                depth,
                sample,
                &chans,
                x * sample,
                &mut dst_row[x * 4..][..4],
            );
        }
    }
    true
}

/// 解出一张合成图。格式不对、位深/色彩模式不在支持表里、或档撒谎说不下
/// 这么多像素，一律 None，让调用方回落到档内预览。
pub fn decode(path: &str) -> Option<Psd> {
    let len = metadata(path).ok()?.len() as usize;
    let mut f = BufReader::with_capacity(1 << 20, crate::fsx::open_read(path).ok()?);
    let mut head = [0u8; 26];
    f.read_exact(&mut head).ok()?;
    if head[..4] != *b"8BPS" {
        return None;
    }
    let ver = u16b(&head, 4);
    // 1 = PSD，2 = PSB（大文档）。行字节表的宽度不一样，下面按这个分。
    if ver != 1 && ver != 2 {
        return None;
    }
    let channels = u16b(&head, 12);
    let height = u32b(&head, 14);
    let width = u32b(&head, 18);
    let depth = u16b(&head, 22);
    let mode = u16b(&head, 24);
    // 吃 RGB(3)、CMYK(4)、灰度(1)，8 / 16 / 32 位。灰度是最大的一块（Alpha、黑白稿），
    // 漏了它整类 PSD 只能落占位图；索引模式的调色板在颜色模式段里，还没接，仍旧 None。
    if !((1..=5).contains(&channels) && matches!(depth, 8 | 16 | 32) && matches!(mode, 1 | 3 | 4)) {
        return None;
    }
    if mode == 4 && channels < 4 {
        return None;
    }
    if width == 0 || height == 0 || width > 30000 || height > 30000 {
        return None;
    }
    if width as u64 * height as u64 > MAX_PIXELS {
        return None;
    }

    // 第一节＝颜色模式数据（索引模式的调色板），按长度跳过。
    let mut pos = 26usize;
    let n = u32(&mut f)?;
    f.seek(SeekFrom::Current(n as i64)).ok()?;
    pos += 4 + n;
    // 第二节＝图像资源，ICC 就在这一段里（块 id 1039）。整段读进来扫：
    // 实际只有几十 KB 到几 MB，比逐块 seek 省事，也不会被坏长度带偏。
    let res_len = u32(&mut f)?;
    if res_len > 32 << 20 {
        return None;
    }
    let mut res = vec![0u8; res_len];
    f.read_exact(&mut res).ok()?;
    let icc = icc_of_resources(&res);
    pos += 4 + res_len;
    // 第三节＝图层与蒙版，跳过。
    let n = u32(&mut f)?;
    f.seek(SeekFrom::Current(n as i64)).ok()?;
    pos += 4 + n;
    let comp = u16(&mut f)?;
    if comp > 1 {
        return None;
    }
    // 压缩字段是 2 字节，不是 3：多算的那 1 字节会让"恰好压满 EOF 的
    // 未压缩档"被这个越界检查拒掉。
    pos += 2;

    let sample = if depth == 32 { 4 } else { depth / 8 };
    let row = width * sample;
    let plane = row * height;
    let need = plane.checked_mul(channels)?;
    // 压缩档不落中间平面，解一行就拼一行到 px；只有未压缩档还走平面那条路。
    let mut planes: Vec<Vec<u8>> = Vec::new();
    let mut px = vec![0u8; width * height * 4];

    // 数据段起点。后面的分块读全用 read_exact_at 按绝对偏移取，不再共用
    // BufReader 的游标——那样每个线程才有自己的位置，互不串。
    let data_off = pos as u64;
    let rd = f.get_ref().try_clone().ok()?;
    if comp == 0 {
        if pos + need > len {
            return None;
        }
        planes = vec![vec![0u8; plane]; channels];
        // 未压缩：一份一整块，按通道切开并行读。这里没有解压，纯粹是多路 I/O。
        let mut parts: Vec<&mut [u8]> = planes.iter_mut().map(|p| p.as_mut_slice()).collect();
        let n = if need >= 4 << 20 {
            parts.len().min(MAX_DECODE_THREADS)
        } else {
            1
        };
        let ok = if n <= 1 {
            parts.into_iter().enumerate().all(|(c, p)| {
                read_at(&rd, p, data_off + (c * plane) as u64).is_ok()
            })
        } else {
            let per = parts.len().div_ceil(n).max(1);
            std::thread::scope(|s| {
                let hs: Vec<_> = parts
                    .chunks_mut(per)
                    .enumerate()
                    .map(|(b, part)| {
                        let lo = b * per;
                        let rd = &rd;
                        s.spawn(move || {
                            part.iter_mut().enumerate().all(|(j, p)| {
                                read_at(&rd, p, data_off + ((lo + j) * plane) as u64).is_ok()
                            })
                        })
                    })
                    .collect();
                hs.into_iter().all(|h| h.join().unwrap_or(false))
            })
        };
        if !ok {
            return None;
        }
    } else {
        let tw = channels * height * if ver == 2 { 4 } else { 2 };
        let mut table = vec![0u8; tw];
        f.read_exact(&mut table).ok()?;
        // 行长度表已经把每一段的字节数给全了，先前缀和算出各段的绝对偏移。
        // 坏档可能让和溢出/越界，这里一次性拦掉，线程里就不必再防。
        let base = data_off + tw as u64;
        let total = channels * height;
        let mut offs = Vec::with_capacity(total + 1);
        offs.push(base);
        for i in 0..total {
            let n = if ver == 2 {
                u32b(&table, i * 4)
            } else {
                u16b(&table, i * 2)
            };
            // 行字节上限 = 一行原样 + 每段最多 1 字节记号（PackBits 的理论最坏值）。
            // 坏档/构造档声称一行几 GB 时不能照单 resize，分配失败整个进程直接 abort。
            let cap = row + row / 128 + 2;
            if n > cap {
                return None;
            }
            offs.push(offs[i] + n as u64);
        }
        if offs[total] > len as u64 {
            return None;
        }

        // 按输出行切成连续块，一块一个线程。块内解完每个通道立刻拼进 px，
        // 省掉四份平面和最后那趟全图交织。
        let mut bands: Vec<&mut [u8]> = Vec::with_capacity(height);
        bands.extend(px.chunks_mut(width * 4));
        let n = band_count(height, (offs[total] - base) as usize);
        let ok = if n <= 1 {
            emit_band(
                &mut bands, width, row, height, channels, depth, sample, mode, &offs, &rd, 0,
            )
        } else {
            let per = height.div_ceil(n).max(1);
            std::thread::scope(|s| {
                let mut lo = 0usize;
                let hs: Vec<_> = bands
                    .chunks_mut(per)
                    .map(|part| {
                        let start = lo;
                        lo += part.len();
                        let offs = &offs;
                        let rd = &rd;
                        s.spawn(move || {
                            emit_band(
                                part, width, row, height, channels, depth, sample, mode, offs, rd,
                                start,
                            )
                        })
                    })
                    .collect();
                hs.into_iter().all(|h| h.join().unwrap_or(false))
            })
        };
        if !ok {
            return None;
        }
    }

    if comp == 0 {
        // 未压缩档没有行段表，按平面读进来后仍按输出行并行交织。
        px.par_chunks_mut(width * 4).enumerate().for_each(|(y, dst)| {
            for x in 0..width {
                emit(
                    mode,
                    channels,
                    depth,
                    sample,
                    &planes,
                    y * row + x * sample,
                    &mut dst[x * 4..][..4],
                );
            }
        });
    }
    Some(Psd {
        w: width as u32,
        h: height as u32,
        mode: mode as u16,
        icc,
        px,
    })
}

/// 从图像资源段里挑出 ICC（块 id 1039）。块结构：
/// `8BIM` + id(2) + Pascal 串名（含长度字节补到偶数）+ 长度(4) + 数据（补到偶数）。
fn icc_of_resources(buf: &[u8]) -> Option<Vec<u8>> {
    let mut i = 0usize;
    while i + 12 <= buf.len() {
        // 规范里签名还有 8B64（PSB 大块），实际见不到；不认就直接收工。
        if &buf[i..i + 4] != b"8BIM" {
            return None;
        }
        let id = u16b(buf, i + 4);
        let mut p = i + 6;
        let n = *buf.get(p)? as usize;
        p += 1 + n;
        // Pascal 串（含那一个长度字节）补齐到偶数
        if (1 + n) % 2 == 1 {
            p += 1;
        }
        if p + 4 > buf.len() {
            return None;
        }
        let size = u32b(buf, p);
        p += 4;
        if p + size > buf.len() {
            return None;
        }
        if id == 1039 {
            return Some(buf[p..p + size].to_vec());
        }
        p += size;
        if size % 2 == 1 {
            p += 1;
        }
        i = p;
    }
    None
}

/// PackBits 逐行解压：>=0 是照抄 n+1 个字节，-127..-1 是把下一个字节重复 1-n 次，
/// -128 是空操作。凑不满一行就是坏档。
fn unpack_bits(src: &[u8], dst: &mut [u8]) -> bool {
    let (mut si, mut di) = (0usize, 0usize);
    while si < src.len() && di < dst.len() {
        let n = src[si] as i8;
        si += 1;
        if n >= 0 {
            let cnt = n as usize + 1;
            if si + cnt > src.len() || di + cnt > dst.len() {
                return false;
            }
            dst[di..di + cnt].copy_from_slice(&src[si..si + cnt]);
            si += cnt;
            di += cnt;
        } else if n != -128 {
            let cnt = 1 - n as usize;
            if si >= src.len() || di + cnt > dst.len() {
                return false;
            }
            for b in &mut dst[di..di + cnt] {
                *b = src[si];
            }
            si += 1;
            di += cnt;
        }
    }
    di == dst.len()
}
