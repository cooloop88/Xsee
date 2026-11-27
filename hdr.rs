//! Radiance HDR（.hdr / .pic）的抽样解码。
//!
//! 这类文件是环境贴图，缩略图只需要"看出这是什么"，不需要原始分辨率：
//! 解全图要展开上亿个像素成浮点（1.2 GB 内存、一秒多），缩略图这一档只解目标高度
//! 那几十上百条扫描线就够。**目标尺寸接近原图时（全屏 / 1:1 / 大查看档）不再抽样**，
//! 覆盖到的源行全部解出并按面积平均——抽样会把垂直方向的细节丢掉，屏幕上就是糊的。
//!
//! 格式：文字头 + 空行 + 分辨率行 + 像素流。像素流有四种写法，这里都认：
//! 新式 RLE（每行 4 字节头 2,2,hi,lo）、旧式 RLE（1,1,hi,lo）、平面 RGBE、以及
//! 逐行压缩但头不规范的宽容写法。跳过的行也必须把 RLE 流走一遍才能找到下一行，
//! 但只做字节跳读，不做像素转换。
//!
//! 整个文件一次读进内存再扫：RLE 跳读走的是字节而不是像素，30 MB 的文件要跨过
//! 一亿多个 count 字节，逐字节 read 会让 0.1 秒的活变成 0.6 秒。

use std::fs::File;
use std::io::{BufReader, ErrorKind, Read};

use crate::Rgba;

/// 只读头拿原始尺寸，不解像素（也不读整文件）。
pub fn size(path: &str) -> Option<(u32, u32)> {
    let f = File::open(path).ok()?;
    let mut r = BufReader::with_capacity(4096, f);
    let head = read_header(&mut r)?;
    Some((head.w, head.h))
}

/// 解码结果：目标尺寸的紧凑 RGBA（已经过色调映射）。
pub fn decode(path: &str, bw: u32, bh: u32) -> Option<Rgba> {
    decode_inner(path, bw, bh, None)
}

/// 同 [`decode`]，但边解边交"上面已解完一段"的预览帧（下面留黑）。
/// 只给**没有缓存档**的大图首屏用；最后返回的正片和 [`decode`] 完全一致。
pub fn decode_emit(path: &str, bw: u32, bh: u32, emit: &mut dyn FnMut(&Rgba)) -> Option<Rgba> {
    decode_inner(path, bw, bh, Some(emit))
}

fn decode_inner(
    path: &str,
    bw: u32,
    bh: u32,
    mut emit: Option<&mut dyn FnMut(&Rgba)>,
) -> Option<Rgba> {
    let data = std::fs::read(path).ok()?;
    let (head, mut p) = read_header_slice(&data)?;
    let (tw, th) = crate::dec::fit(head.w, head.h, bw, bh);
    let (tw, th) = (tw.max(1), th.max(1));
    let (wu, hu) = (head.w as usize, head.h as usize);
    let (tuw, tuh) = (tw as usize, th as usize);

    // 每个目标行只解代表扫描线，按列分桶累加。
    // 档高越大抽得越多：太阳那几十行必须至少被抓到一次，否则判不出
    // 这是"带太阳的天空"，曝光会按普通场景给，天空整片白掉。
    // 表里直接记目标行号，不能用源行号反算归属：档高只有一两行时，
    // 代表行反算会落进相邻桶，被抢走的桶一个像素都没有，输出成整行 0。
    // 每个目标行要解哪些源扫描线。
    // 目标尺寸接近原图（全屏 / 1:1 / 大查看档）时把覆盖到的源行**全部**解出：
    // 只抽一条等于把 band-1 条源行丢掉，垂直方向少掉八九成细节——19696×9848
    // 的档缩到 4K 全屏 band≈5，屏幕上就是糊的（2026-11-27 用户报）。
    // 大缩比（缩略图那种，band>16）仍按原公式抽，最多 8 条，不拖慢格子。
    let mut special = vec![-1i32; hu];
    for ty in 0..tuh {
        let y0 = ty * hu / tuh;
        let y1 = ((ty + 1) * hu / tuh).max(y0 + 1).min(hu);
        let band = y1 - y0;
        let n = if band <= 16 {
            band
        } else {
            (band / 16).clamp(1, 8)
        };
        for j in 0..n {
            let rep = (y0 + ((j * 2 + 1) * band) / (2 * n)).min(y1 - 1);
            // 扫描线 k 对应源行 y：-Y 自上而下，+Y 自下而上。
            let k = if head.flip_y { hu - 1 - rep } else { rep };
            special[k] = ty as i32;
        }
    }

    // RLE 流只能顺着走，先串行过一遍记下每条扫描线的起点，第二遍才能分线程解。
    let mut starts = vec![usize::MAX; hu];
    {
        let mut row = vec![0u8; wu * 4];
        for k in 0..hu {
            starts[k] = p;
            if read_scanline(&data, &mut p, wu, &mut row, false).is_none() {
                break;
            }
        }
    }
    // 目标行 → 属于它的代表行。同一条目标行可能有多条代表行，必须落在同一个线程里。
    let mut groups: Vec<(usize, Vec<usize>)> = Vec::new();
    for k in 0..hu {
        let ty = special[k];
        if ty < 0 || starts[k] == usize::MAX {
            continue;
        }
        let ty = ty as usize;
        match groups.last_mut() {
            Some(g) if g.0 == ty => g.1.push(k),
            _ => groups.push((ty, vec![k])),
        }
    }
    groups.sort_unstable_by_key(|g| g.0);
    // 一条扫描线都没解出来：文件是坏的，交给上层当"解不开"，别给一张全黑。
    if groups.is_empty() {
        return None;
    }

    let mut acc = vec![0f32; tuw * tuh * 3];
    let mut cnt = vec![0u32; tuw * tuh];
    let mut samp: Vec<f32> = Vec::with_capacity(wu / 64 + 1);

    // 不看图线：一次并行走完再统一色调映射（原有口径，最快）。
    if emit.is_none() {
        // 十几万像素以下分线程的开销比算的还贵，格子里那种小图就一条线做完。
        let nthreads = pick_threads(&groups, wu, 2_000_000);
        let hi = groups.last().map(|g| g.0).unwrap_or(0);
        run_groups(
            &data,
            &starts,
            wu,
            tuw,
            head.flip_x,
            head.exposure,
            &mut acc,
            &mut cnt,
            &groups,
            0,
            nthreads,
            &mut samp,
        );
        divide_rows(&mut acc, &cnt, 0, hi, tuw);
        let guide = guide_of(&mut samp);
        let px = crate::job::tone_map(&acc, tuw * tuh, false, Some(guide));
        return Some(Rgba { w: tw, h: th, px });
    }

    // 看图线：按目标行分段，段内并行。预览帧按 1600 长边出，和 1:1 的目标盒
    // 大小无关（一帧只要几毫秒），全屏模式也能一边解一边长。
    // 段数只是候选点，交不交看时间预算：交帧累计耗时不超过解码已用时的 20%。
    let (pw0, ph0) = crate::dec::fit(head.w, head.h, 1600, 1600);
    let (pw, ph) = if pw0 >= tw && ph0 >= th {
        (tuw, tuh)
    } else {
        (pw0.max(1) as usize, ph0.max(1) as usize)
    };
    let steps = PROGRESS_STEPS.min(groups.len()).max(1);
    let per = groups.len().div_ceil(steps).max(1);
    let total_chunks = groups.len().div_ceil(per).max(1);
    let t0 = std::time::Instant::now();
    let mut spent = 0f64;
    let mut prev = 0usize;
    let mut last: Option<Rgba> = None;
    for (ci, chunk) in groups.chunks(per).enumerate() {
        let lo = chunk[0].0;
        let hi = chunk[chunk.len() - 1].0;
        let nthreads = pick_threads(chunk, wu, 1_000_000);
        run_groups(
            &data,
            &starts,
            wu,
            tuw,
            head.flip_x,
            head.exposure,
            &mut acc[lo * tuw * 3..(hi + 1) * tuw * 3],
            &mut cnt[lo * tuw..(hi + 1) * tuw],
            chunk,
            lo,
            nthreads,
            &mut samp,
        );
        divide_rows(&mut acc, &cnt, prev, hi, tuw);
        prev = hi + 1;
        let is_last = ci + 1 == total_chunks;
        // 最后一段一定得算（那是返回值）；中间的段按预算决定交不交
        if !is_last && spent * 5.0 > t0.elapsed().as_secs_f64() {
            continue;
        }
        let t = std::time::Instant::now();
        if !is_last {
            // 已解完的行在预览里占几行（向上取整）
            let guide = guide_of(&mut samp);
            let used = ((prev * ph).div_ceil(tuh)).min(ph).max(1);
            let mut small = Vec::with_capacity(used * pw * 3);
            for py in 0..used {
                let ty = (py * tuh / ph).min(prev - 1);
                for txi in 0..pw {
                    let tx = txi * tuw / pw;
                    let d = (ty * tuw + tx) * 3;
                    small.push(acc[d]);
                    small.push(acc[d + 1]);
                    small.push(acc[d + 2]);
                }
            }
            let part = crate::job::tone_map(&small, used * pw, false, Some(guide));
            let mut canvas = vec![0u8; pw * ph * 4];
            canvas[..used * pw * 4].copy_from_slice(&part);
            if let Some(cb) = emit.as_deref_mut() {
                cb(&Rgba {
                    w: pw as u32,
                    h: ph as u32,
                    px: canvas,
                });
            }
        }
        spent += t.elapsed().as_secs_f64();
        if is_last {
            let guide = guide_of(&mut samp);
            let n = prev * tuw;
            let px = crate::job::tone_map(&acc[..n * 3], n, false, Some(guide));
            let mut canvas = vec![0u8; tuw * tuh * 4];
            canvas[..n * 4].copy_from_slice(&px);
            last = Some(Rgba {
                w: tw,
                h: th,
                px: canvas,
            });
        }
    }
    last
}

/// 渐进交帧的候选段数（真正段数由时间预算决定）。
const PROGRESS_STEPS: usize = 24;

/// 分段细了以后每段变小，门槛可以跟着降一点，保证每段仍然能并行；
/// 一趟式路径仍用原来的 200 万门槛，避免小图多付线程开销。
fn pick_threads(groups: &[(usize, Vec<usize>)], wu: usize, min_px: usize) -> usize {
    let total_px: usize = groups.iter().map(|g| g.1.len() * wu).sum();
    if total_px < min_px {
        return 1;
    }
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(32)
        .min(groups.len().max(1))
}

/// 把 `groups` 里这些目标行解进 `acc/cnt`。`acc/cnt` 从第 `lo` 个目标行起切好传进来，
/// 所以线程内写的行号要减 `lo`。
#[allow(clippy::too_many_arguments)]
fn run_groups(
    data: &[u8],
    starts: &[usize],
    wu: usize,
    tuw: usize,
    flip_x: bool,
    exposure: f32,
    acc: &mut [f32],
    cnt: &mut [u32],
    groups: &[(usize, Vec<usize>)],
    lo: usize,
    nthreads: usize,
    samp: &mut Vec<f32>,
) {
    if nthreads <= 1 {
        let mut row = vec![0u8; wu * 4];
        for (ty, ks) in groups {
            for &k in ks {
                add_row(
                    data,
                    starts[k],
                    wu,
                    tuw,
                    *ty - lo,
                    flip_x,
                    exposure,
                    acc,
                    cnt,
                    &mut row,
                    samp,
                );
            }
        }
        return;
    }
    // 按目标行切块：各块写的 acc/cnt 行互不重叠，切片借出去就没有共享写。
    let per = groups.len().div_ceil(nthreads).max(1);
    let mut acc_rest: &mut [f32] = acc;
    let mut cnt_rest: &mut [u32] = cnt;
    let mut cur = lo;
    let mut parts = Vec::new();
    for ch in groups.chunks(per) {
        let l = ch[0].0;
        let h = ch[ch.len() - 1].0;
        let (_, r) = acc_rest.split_at_mut((l - cur) * tuw * 3);
        let (ap, r2) = r.split_at_mut((h - l + 1) * tuw * 3);
        acc_rest = r2;
        let (_, c) = cnt_rest.split_at_mut((l - cur) * tuw);
        let (cp, c2) = c.split_at_mut((h - l + 1) * tuw);
        cnt_rest = c2;
        parts.push((l, ap, cp, ch));
        cur = h + 1;
    }
    let local: Vec<Vec<f32>> = std::thread::scope(|s| {
        let hs: Vec<_> = parts
            .into_iter()
            .map(|(l, ap, cp, ch)| {
                s.spawn(move || {
                    let mut row = vec![0u8; wu * 4];
                    let mut sp: Vec<f32> = Vec::with_capacity(wu / 64 + 1);
                    for &(ty, ref ks) in ch {
                        for &k in ks {
                            add_row(
                                data,
                                starts[k],
                                wu,
                                tuw,
                                ty - l,
                                flip_x,
                                exposure,
                                ap,
                                cp,
                                &mut row,
                                &mut sp,
                            );
                        }
                    }
                    sp
                })
            })
            .collect();
        hs.into_iter().filter_map(|h| h.join().ok()).collect()
    });
    for mut v in local {
        samp.append(&mut v);
    }
}

/// 把第 `from..=to` 个目标行的累加值除以样本数（每行只除一次）。
fn divide_rows(acc: &mut [f32], cnt: &[u32], from: usize, to: usize, tuw: usize) {
    for y in from..=to {
        for x in 0..tuw {
            let i = (y * tuw + x) * 3;
            let c = cnt[y * tuw + x].max(1) as f32;
            acc[i] /= c;
            acc[i + 1] /= c;
            acc[i + 2] /= c;
        }
    }
}

fn guide_of(samp: &mut Vec<f32>) -> crate::job::ToneGuide {
    samp.sort_unstable_by(|a, b| a.partial_cmp(b).unwrap());
    let p50 = samp
        .get(samp.len() / 2)
        .or(samp.last())
        .copied()
        .unwrap_or(f32::INFINITY);
    crate::job::ToneGuide {
        p50,
        over1: if samp.is_empty() {
            0.0
        } else {
            samp.iter().filter(|&&v| v > 1.0).count() as f32 / samp.len() as f32
        },
    }
}

/// 把一条扫描线解进第 ty 个目标行：整行按列分桶累加，顺带收曝光统计样本。
#[allow(clippy::too_many_arguments)]
fn add_row(
    data: &[u8],
    start: usize,
    wu: usize,
    tuw: usize,
    ty: usize,
    flip_x: bool,
    exposure: f32,
    acc: &mut [f32],
    cnt: &mut [u32],
    row: &mut [u8],
    samp: &mut Vec<f32>,
) {
    let mut q = start;
    let got = read_scanline(data, &mut q, wu, row, true);
    if !matches!(got, Some(true)) {
        return;
    }
    let base = ty * tuw;
    let et = exp_table();
    for i in 0..wu {
        let x = if flip_x { wu - 1 - i } else { i };
        let tx = (x * tuw / wu).min(tuw - 1);
        let o = i * 4;
        let e = row[o + 3] as usize;
        // RGBE → 线性 RGB。指数 0 表示黑色；倍数查表，别在像素循环里调 powi。
        let (cr, cg, cb) = if e == 0 {
            (0.0f32, 0.0f32, 0.0f32)
        } else {
            let f = et[e];
            (
                row[o] as f32 * f,
                row[o + 1] as f32 * f,
                row[o + 2] as f32 * f,
            )
        };
        let d = (base + tx) * 3;
        let (vr, vg, vb) = (cr * exposure, cg * exposure, cb * exposure);
        acc[d] += vr;
        acc[d + 1] += vg;
        acc[d + 2] += vb;
        cnt[base + tx] += 1;
        let l = 0.2126 * vr + 0.7152 * vg + 0.0722 * vb;
        if i & 63 == 0 {
            samp.push(l.max(0.0));
        }
    }
}

struct Head {
    w: u32,
    h: u32,
    flip_y: bool,
    flip_x: bool,
    exposure: f32,
}

fn read_line(r: &mut impl Read) -> Option<String> {
    let mut v = Vec::new();
    let mut b = [0u8; 1];
    loop {
        match r.read(&mut b) {
            Ok(0) => break,
            Ok(_) => {
                if b[0] == b'\n' {
                    break;
                }
                if v.len() > 4096 {
                    return None;
                }
                v.push(b[0]);
            }
            Err(ref e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    if v.is_empty() && b[0] != b'\n' {
        return None;
    }
    Some(
        String::from_utf8_lossy(&v)
            .trim_end_matches('\r')
            .to_string(),
    )
}

fn read_header(r: &mut impl Read) -> Option<Head> {
    let first = read_line(r)?;
    if !(first.starts_with("#?RADIANCE") || first.starts_with("#?RGBE")) {
        return None;
    }
    let mut exposure = 1.0f32;
    loop {
        let line = read_line(r)?;
        if line.is_empty() {
            break;
        }
        if let Some(v) = line.strip_prefix("EXPOSURE=") {
            // 多个 EXPOSURE 行按格式说明相乘。
            let x: f32 = v.trim().parse().ok()?;
            if x.is_finite() && x > 0.0 {
                exposure *= x;
            }
        }
    }
    let res = read_line(r)?;
    parse_res(&res, exposure)
}

fn read_line_slice(data: &[u8], p: &mut usize) -> Option<String> {
    let start = *p;
    let mut i = start;
    while i < data.len() && data[i] != b'\n' {
        i += 1;
        if i - start > 4096 {
            return None;
        }
    }
    if i >= data.len() {
        return None;
    }
    *p = i + 1;
    Some(
        String::from_utf8_lossy(&data[start..i])
            .trim_end_matches('\r')
            .to_string(),
    )
}

fn read_header_slice(data: &[u8]) -> Option<(Head, usize)> {
    let mut p = 0usize;
    let first = read_line_slice(data, &mut p)?;
    if !(first.starts_with("#?RADIANCE") || first.starts_with("#?RGBE")) {
        return None;
    }
    let mut exposure = 1.0f32;
    loop {
        let line = read_line_slice(data, &mut p)?;
        if line.is_empty() {
            break;
        }
        if let Some(v) = line.strip_prefix("EXPOSURE=") {
            let x: f32 = v.trim().parse().ok()?;
            if x.is_finite() && x > 0.0 {
                exposure *= x;
            }
        }
    }
    let res = read_line_slice(data, &mut p)?;
    Some((parse_res(&res, exposure)?, p))
}

fn parse_res(res: &str, exposure: f32) -> Option<Head> {
    let mut parts = res.split_whitespace();
    let a = parts.next()?;
    let av: u32 = parts.next()?.parse().ok()?;
    let b = parts.next()?;
    let bv: u32 = parts.next()?.parse().ok()?;
    // 标准写法是 "-Y h +X w"：-Y 自上而下、+X 自左向右。
    let (w, h, flip_y, flip_x) = match (a.get(0..2)?, b.get(0..2)?) {
        ("-Y", "+X") => (bv, av, false, false),
        ("-Y", "-X") => (bv, av, false, true),
        ("+Y", "+X") => (bv, av, true, false),
        ("+Y", "-X") => (bv, av, true, true),
        ("+X", "-Y") => (av, bv, false, false),
        ("+X", "+Y") => (av, bv, true, false),
        ("-X", "-Y") => (av, bv, false, true),
        ("-X", "+Y") => (av, bv, true, true),
        _ => return None,
    };
    if w == 0 || h == 0 {
        return None;
    }
    Some(Head {
        w,
        h,
        flip_y,
        flip_x,
        exposure,
    })
}

/// 读一条扫描线。want=false 时只把 RLE 流走一遍、不写像素（跳过不用的行）。
/// 返回 true 表示这一行的像素被解出来了。
fn read_scanline(data: &[u8], p: &mut usize, w: usize, row: &mut [u8], want: bool) -> Option<bool> {
    let head = data.get(*p..*p + 4)?;
    *p += 4;
    let new_rle =
        head[0] == 2 && head[1] == 2 && (((head[2] as usize) << 8) | head[3] as usize) == w;
    if new_rle || (head[0] == 1 && head[1] == 1) {
        for c in 0..4 {
            let mut x = 0usize;
            while x < w {
                let count = *data.get(*p)? as usize;
                *p += 1;
                if count == 0 {
                    return None;
                }
                if count > 128 {
                    let n = (count - 128).min(w - x);
                    let v = *data.get(*p)?;
                    *p += 1;
                    if want {
                        for _ in 0..n {
                            row[x * 4 + c] = v;
                            x += 1;
                        }
                    } else {
                        x += n;
                    }
                } else {
                    let n = count.min(w - x);
                    if want {
                        let s = data.get(*p..*p + n)?;
                        for j in 0..n {
                            row[(x + j) * 4 + c] = s[j];
                        }
                    }
                    *p += n;
                    x += n;
                }
            }
        }
        return Some(want);
    }
    // 平面 RGBE：头 4 字节其实就是第一个像素。
    let rest = w * 4 - 4;
    if *p + rest > data.len() {
        return None;
    }
    if want {
        row[0..4].copy_from_slice(head);
        row[4..4 + rest].copy_from_slice(&data[*p..*p + rest]);
    }
    *p += rest;
    Some(want)
}

/// RGBE 的指数 → 线性倍数（2^(e-136)）。全解大幅面图时每像素调一次 powi 太贵，
/// 预先摊成 256 项的表；值与 `2.0f32.powi(e - 136)` 逐位一致。
fn exp_table() -> &'static [f32; 256] {
    static T: std::sync::OnceLock<[f32; 256]> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let mut a = [0f32; 256];
        for (i, v) in a.iter_mut().enumerate() {
            *v = (2.0f32).powi(i as i32 - 136);
        }
        a
    })
}
