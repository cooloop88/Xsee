//! Sigma Foveon X3F（SD9/SD10 这一代，`IMAG` + `SECc` 容器）。
//!
//! 为什么自己写：rawler 0.8.0 的 `decoders/x3f.rs` 只认 v2.x 的 `IMA2` 段
//! （Merrill/Quattro 的容器），`decode_compressed()` 里还写着
//! `return Err("X3F decoding not implemented yet")`；SD9 是 v1.x：图像在
//! `SECi` 里、相机参数在 `SECc` 里（CAMF type 2 还是流密钥混淆的），连门都进不去。
//!
//! 这里只做两件事：
//! - [`preview_bgra`]：档里自带的**未压缩 RGB 预览**（SD9 是 567×378，
//!   行按 4 字节对齐）。缩略图和双击大图只吃它——按用户定的口径，不显影冒充。
//! - [`intermediate`]：真解码。format 6 = 哈夫曼 + 行内一阶预测（每行起点重置，
//!   所以行与行可以并行），解出 3 通道线性传感器值，再走白点对齐 → `CamToXYZ`
//!   矩阵 → XYZ→sRGB，交给 `rawdev::intermediate_to_bgra` 收尾。
//!
//! **白点对齐这一环不能省**：档里那 3×3 是相机自己在「中性面 = `AutoRGBNeutral`」
//! 前提下标出来的，直接拿原始值去乘会把蓝压死（SD9 实测 B/R 只剩 0.36，整张发黄，
//! 与档内预览的 PSNR 只有 20.7dB）。先按 `M⁻¹·W ./ AutoRGBNeutral` 求增益把中性
//! 推到 D65 白，同一个矩阵就正常了（PSNR 28.4dB），而且这是各家显影器
//! 「相机白 → D65 白」的标准做法，不是为这一档凑的。**增益不许再归一化到 R=1**：
//! 绝对值参与曝光（归一化后 PSNR 掉到 26.7dB）。
//!
//! 格式参考：Foveon 的 `x3f_io` 容器布局；解码口径与 `x3fuse-core`
//! （Apache-2.0）的经典机型分支一致，算法按本文件注释独立实现。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

/// 显影中间结果：三通道 f32 交错像素（[R,G,B] 逐点排布）。
///
/// 这里原先用 rawler 的 `Intermediate::ThreeColor(Color2D<f32,3>)`——那只是
/// `{ width, height, data }` 三层壳子，rawler 显影兜底链删除后只剩 X3F 一支
/// 产出它，故就地收成最小等价结构，避免为一个容器继续链接整个 rawler。
pub struct Intermediate {
    pub width: usize,
    pub height: usize,
    pub data: Vec<[f32; 3]>,
}

/// `SECd` 目录里的一项。
#[derive(Clone, Copy)]
struct Sec {
    off: u64,
    len: u64,
    id: [u8; 4],
}

/// `SECi` 段的头（28 字节，后面跟数据）。
#[derive(Clone, Copy)]
struct ImgHdr {
    typ: u32,
    fmt: u32,
    w: usize,
    h: usize,
    stride: usize,
    data: u64,
    sec_len: u64,
}

/// 档里记录的相机参数。缺项一律给中性值，缺了也能出图。
struct Cam {
    /// 3×3，`CamToXYZ`（行 = X/Y/Z，列 = R/G/B）。
    mat: Option<[[f32; 3]; 3]>,
    /// `AutoRGBNeutral`：中性面读到的三通道值，只用来求白点增益（见 [`white_gain`]）。
    neutral: [f32; 3],
    /// 每通道饱和值（13 位机上 SD9 报 7937/7885/7667）。
    sat: [f32; 3],
    /// 有效区 `[x0, y0, x1, y1]`，**含端点**。
    crop: Option<(usize, usize, usize, usize)>,
}

impl Default for Cam {
    fn default() -> Self {
        Cam {
            mat: None,
            neutral: [1.0, 1.0, 1.0],
            sat: [8191.0, 8191.0, 8191.0],
            crop: None,
        }
    }
}

pub fn is_x3f(path: &str) -> bool {
    path.rsplit('.').next().is_some_and(|e| e.eq_ignore_ascii_case("x3f"))
}

fn u32le(b: &[u8], o: usize) -> Option<u32> {
    let s = b.get(o..o + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn f32le(b: &[u8], o: usize) -> Option<f32> {
    u32le(b, o).map(f32::from_bits)
}

fn read_at(f: &mut File, off: u64, len: usize) -> Option<Vec<u8>> {
    if len == 0 || len > 512 * 1024 * 1024 {
        return None;
    }
    f.seek(SeekFrom::Start(off)).ok()?;
    let mut v = vec![0u8; len];
    f.read_exact(&mut v).ok()?;
    Some(v)
}

/// 读文件尾的 `SECd` 目录。X3F 把目录放在最后，末尾 4 字节是它的偏移。
fn sections(f: &mut File) -> Option<Vec<Sec>> {
    let total = f.metadata().ok()?.len();
    if total < 32 {
        return None;
    }
    let head = read_at(f, 0, 4)?;
    if &head[..] != b"FOVb" {
        return None;
    }
    let tail = read_at(f, total - 4, 4)?;
    let doff = u32le(&tail, 0)? as u64;
    if doff + 12 > total {
        return None;
    }
    let hdr = read_at(f, doff, 12)?;
    if &hdr[0..4] != b"SECd" {
        return None;
    }
    let n = u32le(&hdr, 8)? as usize;
    if n == 0 || n > 512 {
        return None;
    }
    let raw = read_at(f, doff + 12, n * 12)?;
    let mut v = Vec::with_capacity(n);
    for i in 0..n {
        let e = &raw[i * 12..i * 12 + 12];
        v.push(Sec {
            off: u32le(e, 0)? as u64,
            len: u32le(e, 4)? as u64,
            id: [e[8], e[9], e[10], e[11]],
        });
    }
    Some(v)
}

fn img_hdr(f: &mut File, s: &Sec) -> Option<ImgHdr> {
    if s.len < 28 {
        return None;
    }
    let h = read_at(f, s.off, 28)?;
    if &h[0..4] != b"SECi" {
        return None;
    }
    Some(ImgHdr {
        typ: u32le(&h, 8)?,
        fmt: u32le(&h, 12)?,
        w: u32le(&h, 16)? as usize,
        h: u32le(&h, 20)? as usize,
        stride: u32le(&h, 24)? as usize,
        data: s.off + 28,
        sec_len: s.len,
    })
}

/// 档内自带的预览，转成 BGRA。没有就返回 None（由调用方摆占位图）。
///
/// SD9 的两档预览都是 `THUMB_PLAIN`（type 2 / format 3）：裸 RGB24、行按 4 字节
/// 对齐、顶行在下标 0。后来的机型（SD14/DP1…）改成 `THUMB_JPEG`（format 18），
/// 那段是标准 JPEG，这里顺手也认。
pub fn preview_bgra(path: &str) -> Option<(u32, u32, Vec<u8>)> {
    let mut f = crate::fsx::open_read(path).ok()?;
    let secs = sections(&mut f)?;
    let mut plain: Option<ImgHdr> = None;
    let mut jpeg: Option<ImgHdr> = None;
    for s in &secs {
        if &s.id != b"IMAG" {
            continue;
        }
        let Some(h) = img_hdr(&mut f, s) else { continue };
        if h.w == 0 || h.h == 0 || h.w > 20_000 || h.h > 20_000 {
            continue;
        }
        match (h.typ, h.fmt) {
            (2, 3) => {
                if plain.is_none_or(|p| h.w * h.h > p.w * p.h) {
                    plain = Some(h);
                }
            }
            (2, 18) => {
                if jpeg.is_none_or(|p| h.w * h.h > p.w * p.h) {
                    jpeg = Some(h);
                }
            }
            _ => {}
        }
    }
    if let Some(h) = plain {
        let stride = if h.stride >= h.w * 3 { h.stride } else { (h.w * 3 + 3) & !3 };
        let need = stride.checked_mul(h.h)?;
        if 28 + need as u64 > h.sec_len {
            return None;
        }
        let raw = read_at(&mut f, h.data, need)?;
        let mut bgra = vec![0u8; h.w * h.h * 4];
        let (mut s, mut d) = (0usize, 0usize);
        for _ in 0..h.h {
            for _ in 0..h.w {
                bgra[d] = raw[s + 2];
                bgra[d + 1] = raw[s + 1];
                bgra[d + 2] = raw[s];
                bgra[d + 3] = 0xFF;
                s += 3;
                d += 4;
            }
            s += stride - h.w * 3;
        }
        return Some((h.w as u32, h.h as u32, bgra));
    }
    if let Some(h) = jpeg {
        let need = (h.sec_len as usize).saturating_sub(28);
        let bytes = read_at(&mut f, h.data, need)?;
        let img = image::load_from_memory(&bytes).ok()?.into_rgba8();
        let (w, h) = (img.width(), img.height());
        if w == 0 || h == 0 {
            return None;
        }
        let mut bgra = Vec::with_capacity(img.len());
        for p in img.pixels() {
            bgra.extend_from_slice(&[p[2], p[1], p[0], 0xFF]);
        }
        return Some((w, h, bgra));
    }
    None
}

/// 相机参数所在的 CAMF 段。
///
/// 段头 28 字节：`SECc` + 版本 + 类型 + 4 个字；类型 2 的初始密钥在第 24 字节，
/// 数据从第 28 字节起。密钥每一步先按 32 位回绕再取模（参考实现里专门有一条
/// 测试盯着这个，SD9 的初始密钥 642884653 正好溢出）。
fn camf_of(f: &mut File, secs: &[Sec]) -> Option<Cam> {
    let s = secs.iter().find(|s| &s.id == b"CAMF")?;
    if s.len < 28 || s.len > 8 * 1024 * 1024 {
        return None;
    }
    let sec = read_at(f, s.off, s.len as usize)?;
    if &sec[0..4] != b"SECc" {
        return None;
    }
    let mut cam = Cam::default();
    let typ = u32le(&sec, 8)?;
    if typ != 2 {
        // type 4/5（Merrill/Quattro 的哈夫曼 CAMF）这里不做，缺参数也能出图。
        return Some(cam);
    }
    let mut key = u32le(&sec, 24)?;
    let mut buf = sec[28..].to_vec();
    for b in buf.iter_mut() {
        key = key.wrapping_mul(1597).wrapping_add(51749) % 244_944;
        // 参考实现用定点乘算 key*256/244944（等价于把密钥压到 0..255）。
        let tmp = ((key as u64 * 301_593_171) >> 24) as u32;
        let a = (key << 8).wrapping_sub(tmp);
        let mix = (((a >> 1).wrapping_add(tmp)) >> 17) as u8;
        *b ^= mix;
    }
    // 条目：id(4) + 版本(4) + 条目长(4) + 名字偏移(4) + 值偏移(4)，名字和值都在条目内。
    let mut off = 0usize;
    while off + 20 <= buf.len() {
        let id = &buf[off..off + 4];
        if id != b"CMbM" && id != b"CMbT" && id != b"CMbP" {
            break;
        }
        let size = u32le(&buf, off + 8)? as usize;
        if size < 20 || off + size > buf.len() {
            break;
        }
        let name_off = u32le(&buf, off + 12)? as usize;
        let val_off = u32le(&buf, off + 16)? as usize;
        if name_off < 20 || val_off < name_off || val_off >= size {
            break;
        }
        let e = &buf[off..off + size];
        let name_end = e[name_off..].iter().position(|c| *c == 0).map(|p| name_off + p).unwrap_or(size);
        let name = String::from_utf8_lossy(&e[name_off..name_end]).to_string();
        if id == b"CMbM" {
            camf_matrix(&mut cam, &name, e, val_off);
        }
        off += size;
    }
    Some(cam)
}

/// 取一条 `CMbM` 矩阵/向量。元素类型：0=i16 1=u32 2=i32 3=f32 5=u8 6=u16；
/// 维度表每项 12 字节（元素个数、名字偏移、轴序号），数据在条目内的
/// `matrix_data_off` 处。
fn camf_matrix(cam: &mut Cam, name: &str, e: &[u8], vo: usize) {
    let (Some(mtype), Some(mdim), Some(mdoff)) =
        (u32le(e, vo), u32le(e, vo + 4), u32le(e, vo + 8))
    else {
        return;
    };
    let mut n = 1usize;
    for i in 0..mdim as usize {
        match u32le(e, vo + 12 + 12 * i) {
            Some(v) if v > 0 && v < 4096 => n *= v as usize,
            _ => return,
        }
    }
    if n == 0 || n > 65536 {
        return;
    }
    let at = mdoff as usize;
    let f = |i: usize| -> Option<f32> {
        match mtype {
            0 => e.get(at + 2 * i..at + 2 * i + 2).map(|s| i16::from_le_bytes([s[0], s[1]]) as f32),
            1 => u32le(e, at + 4 * i).map(|v| v as f32),
            2 => u32le(e, at + 4 * i).map(|v| v as i32 as f32),
            3 => f32le(e, at + 4 * i),
            5 => e.get(at + i).map(|v| *v as f32),
            6 => e.get(at + 2 * i..at + 2 * i + 2).map(|s| u16::from_le_bytes([s[0], s[1]]) as f32),
            _ => None,
        }
    };
    match (name, n) {
        ("CamToXYZ_Flash", 9) | ("CamToXYZ", 9) => {
            if cam.mat.is_none() {
                let mut m = [[0f32; 3]; 3];
                for (k, row) in m.iter_mut().enumerate() {
                    for (j, v) in row.iter_mut().enumerate() {
                        match f(k * 3 + j) {
                            Some(x) if x.is_finite() => *v = x,
                            _ => return,
                        }
                    }
                }
                cam.mat = Some(m);
            }
        }
        ("AutoRGBNeutral", 3) => {
            let mut w = [1f32; 3];
            for (k, v) in w.iter_mut().enumerate() {
                match f(k) {
                    Some(x) if x.is_finite() && x > 0.05 && x < 20.0 => *v = x,
                    _ => return,
                }
            }
            cam.neutral = w;
        }
        ("SaturationLevel", 3) => {
            let mut s = [8191f32; 3];
            for (k, v) in s.iter_mut().enumerate() {
                match f(k) {
                    Some(x) if x > 256.0 && x < 65535.0 => *v = x,
                    _ => return,
                }
            }
            cam.sat = s;
        }
        ("ActiveImageArea", 4) => {
            let g = |i: usize| f(i).filter(|v| *v >= 0.0 && *v < 20000.0).map(|v| v as usize);
            if let (Some(x0), Some(y0), Some(x1), Some(y1)) = (g(0), g(1), g(2), g(3)) {
                if x1 > x0 && y1 > y0 {
                    cam.crop = Some((x0, y0, x1, y1));
                }
            }
        }
        _ => {}
    }
}

/// 显影口径的成图尺寸（`ActiveImageArea` 含端点，SD9 是 2268×1512）。
pub fn size(path: &str) -> Option<(u32, u32)> {
    let mut f = crate::fsx::open_read(path).ok()?;
    let secs = sections(&mut f)?;
    let cam = camf_of(&mut f, &secs)?;
    let mut raw = None;
    for s in &secs {
        if &s.id == b"IMAG" {
            if let Some(h) = img_hdr(&mut f, s) {
                if h.typ == 3 && (h.fmt == 5 || h.fmt == 6) {
                    raw = Some(h);
                }
            }
        }
    }
    let h = raw?;
    if let Some((x0, y0, x1, y1)) = cam.crop {
        let w = (x1 - x0 + 1).min(h.w.saturating_sub(x0));
        let hh = (y1 - y0 + 1).min(h.h.saturating_sub(y0));
        if w > 0 && hh > 0 {
            return Some((w as u32, hh as u32));
        }
    }
    Some((h.w as u32, h.h as u32))
}

/// 哈夫曼树节点：`c[2]` 是子节点下标（0 = 空），`s` ≥ 0 表示这是叶子及其符号。
#[derive(Clone, Copy)]
struct Node {
    c: [u32; 2],
    s: i32,
}

struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
    bit: u8,
}

impl<'a> Bits<'a> {
    #[inline]
    fn bit(&mut self) -> usize {
        let b = if self.pos < self.d.len() { (self.d[self.pos] >> (7 - self.bit)) & 1 } else { 0 };
        self.bit += 1;
        if self.bit == 8 {
            self.bit = 0;
            self.pos += 1;
        }
        b as usize
    }
}

/// 读一个符号。码字是 MSB 在前；表里 0 长度/0 码的条目表示空槽，建树时已跳过。
#[inline]
fn read_sym(nodes: &[Node], br: &mut Bits) -> i16 {
    let mut cur = 0usize;
    for _ in 0..32 {
        let b = br.bit();
        let n = nodes[cur].c[b];
        if n == 0 {
            return 0;
        }
        cur = n as usize;
        if nodes[cur].s >= 0 {
            return nodes[cur].s as i16;
        }
    }
    0
}

/// 真解码：format 5/6 = 哈夫曼 + 一行内的一阶差分预测。
///
/// 段内布局（28 字节头之后）：1024×u16 映射表 → 1024×u32 码表
/// （高 5 位是码长，低 27 位是码字）→ 位流 → 每行 u32 行偏移表。
/// 每行从 `[offset; 3]` 起累加，所以**行与行完全独立**，可以并行。
pub fn intermediate(path: &str) -> Option<Intermediate> {
    let mut f = crate::fsx::open_read(path).ok()?;
    let secs = sections(&mut f)?;
    let mut raw: Option<ImgHdr> = None;
    for s in &secs {
        if &s.id == b"IMAG" {
            if let Some(h) = img_hdr(&mut f, s) {
                if h.typ == 3 && (h.fmt == 5 || h.fmt == 6) {
                    raw = Some(h);
                }
            }
        }
    }
    let h = raw?;
    if h.w < 16 || h.h < 16 || h.stride != 0 {
        // stride != 0 是后来机型的打包格式（simple_decode），这里不认。
        return None;
    }
    let cam = camf_of(&mut f, &secs).unwrap_or_default();
    let body_len = (h.sec_len as usize).checked_sub(28)?;
    let body = read_at(&mut f, h.data, body_len)?;

    const N: usize = 1024;
    if body.len() < N * 6 + h.h * 4 {
        return None;
    }
    let mut mapv = [0u16; N];
    for (i, m) in mapv.iter_mut().enumerate() {
        let s = &body[i * 2..i * 2 + 2];
        *m = u16::from_le_bytes([s[0], s[1]]);
    }
    let mut nodes = vec![Node { c: [0, 0], s: -1 }];
    for i in 0..N {
        let Some(packed) = u32le(&body, N * 2 + i * 4) else { continue };
        if packed == 0 {
            continue;
        }
        let len = (packed >> 27) as usize;
        let code = packed & 0x07ff_ffff;
        if len == 0 || len > 31 {
            continue;
        }
        let mut cur = 0usize;
        for k in (0..len).rev() {
            let b = ((code >> k) & 1) as usize;
            let next = nodes[cur].c[b] as usize;
            if k == 0 {
                if next == 0 {
                    nodes.push(Node { c: [0, 0], s: mapv[i] as i32 });
                    nodes[cur].c[b] = (nodes.len() - 1) as u32;
                } else {
                    nodes[next].s = mapv[i] as i32;
                }
            } else if next == 0 {
                nodes.push(Node { c: [0, 0], s: -1 });
                nodes[cur].c[b] = (nodes.len() - 1) as u32;
                cur = nodes.len() - 1;
            } else {
                cur = next;
            }
        }
    }

    let data_end = body.len() - h.h * 4;
    let data = &body[N * 6..data_end];
    let mut rowoff = Vec::with_capacity(h.h);
    for y in 0..h.h {
        rowoff.push(u32le(&body, data_end + y * 4)? as usize);
    }
    if rowoff[0] != 0 || rowoff.windows(2).any(|w| w[1] < w[0]) || *rowoff.last()? > data.len() {
        return None;
    }

    // 解码：每行写自己那一段，顺带取最小值（就是整幅的黑电平偏移）。
    use rayon::prelude::*;
    let (w, hh) = (h.w, h.h);
    let mut px = vec![0i16; w * hh * 3];
    let mins: Vec<i32> = px
        .par_chunks_mut(w * 3)
        .enumerate()
        .map(|(y, line)| {
            let start = rowoff[y];
            let end = if y + 1 < hh { rowoff[y + 1] } else { data.len() };
            let mut br = Bits { d: &data[start..end], pos: 0, bit: 0 };
            let mut acc = [0i16; 3];
            let mut mn = 0i32;
            for p in line.chunks_exact_mut(3) {
                for c in 0..3 {
                    acc[c] = acc[c].wrapping_add(read_sym(&nodes, &mut br));
                    if (acc[c] as i32) < mn {
                        mn = acc[c] as i32;
                    }
                    p[c] = acc[c];
                }
            }
            mn
        })
        .collect();
    let mn = mins.into_iter().min().unwrap_or(0) as f32;

    // 裁到有效区（含端点）。缺省就是整幅。
    let (x0, y0, cw, ch) = match cam.crop {
        Some((x0, y0, x1, y1)) => {
            let cw = (x1 - x0 + 1).min(w.saturating_sub(x0));
            let ch = (y1 - y0 + 1).min(hh.saturating_sub(y0));
            if cw == 0 || ch == 0 {
                (0, 0, w, hh)
            } else {
                (x0, y0, cw, ch)
            }
        }
        None => (0, 0, w, hh),
    };

    // 线性化 + 白点对齐 + 相机矩阵 + XYZ→sRGB。饱和值逐通道（SD9 三个通道不一样）。
    let inv = [
        1.0 / (cam.sat[0] - mn).max(1.0),
        1.0 / (cam.sat[1] - mn).max(1.0),
        1.0 / (cam.sat[2] - mn).max(1.0),
    ];
    let mat = cam.mat;
    let wb = white_gain(&cam);
    let n = cw * ch;
    let mut out: Vec<[f32; 3]> = Vec::with_capacity(n);
    out.spare_capacity_mut()[..n]
        .par_chunks_exact_mut(cw)
        .enumerate()
        .for_each(|(y, line)| {
            let sy = y0 + y;
            for (x, o) in line.iter_mut().enumerate() {
                let i = (sy * w + x0 + x) * 3;
                let c = [
                    ((px[i] as f32 - mn) * inv[0]).max(0.0) * wb[0],
                    ((px[i + 1] as f32 - mn) * inv[1]).max(0.0) * wb[1],
                    ((px[i + 2] as f32 - mn) * inv[2]).max(0.0) * wb[2],
                ];
                o.write(match mat {
                    Some(m) => {
                        let xyz = [
                            m[0][0] * c[0] + m[0][1] * c[1] + m[0][2] * c[2],
                            m[1][0] * c[0] + m[1][1] * c[1] + m[1][2] * c[2],
                            m[2][0] * c[0] + m[2][1] * c[1] + m[2][2] * c[2],
                        ];
                        xyz_to_srgb(xyz)
                    }
                    None => c,
                });
            }
        });
    // SAFETY: n = cw * ch，上面的精确分块已把 n 个元素全部 write；
    // 若闭包 panic 则不会走到这里，Vec 长度仍为 0，不会析构未初始化元素。
    unsafe { out.set_len(n) };

    Some(Intermediate { width: cw, height: ch, data: out })
}

/// XYZ(D65) → 线性 sRGB。
#[inline]
fn xyz_to_srgb(p: [f32; 3]) -> [f32; 3] {
    [
        3.2406 * p[0] - 1.5372 * p[1] - 0.4986 * p[2],
        -0.9689 * p[0] + 1.8758 * p[1] + 0.0415 * p[2],
        0.0557 * p[0] - 0.2040 * p[1] + 1.0570 * p[2],
    ]
}

/// D65 白点（X/Y/Z，Y=1）。
const WHITE_D65: [f32; 3] = [0.9505, 1.0, 1.089];

/// 3×3 求逆（伴随矩阵 / 行列式）。奇异就返回 None。
fn inv3(m: &[[f32; 3]; 3]) -> Option<[[f32; 3]; 3]> {
    let (a, b, c) = (m[0][0], m[0][1], m[0][2]);
    let (d, e, f) = (m[1][0], m[1][1], m[1][2]);
    let (g, h, i) = (m[2][0], m[2][1], m[2][2]);
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    if !det.is_finite() || det.abs() < 1e-9 {
        return None;
    }
    let r = 1.0 / det;
    Some([
        [(e * i - f * h) * r, (c * h - b * i) * r, (b * f - c * e) * r],
        [(f * g - d * i) * r, (a * i - c * g) * r, (c * d - a * f) * r],
        [(d * h - e * g) * r, (b * g - a * h) * r, (a * e - b * d) * r],
    ])
}

/// 白点增益：让「中性面」经 `CamToXYZ` 正好落到 D65 白。
///
/// 中性面读数是 `cam.neutral`（档里的 `AutoRGBNeutral`），所以增益 = `M⁻¹·W ./ neutral`：
/// 乘完的相机值再经 M 一定得 W。**不做 R=1 归一化**——绝对幅度就是曝光，归一化会把
/// 整幅压暗（SD9 实测 PSNR 28.4 → 26.7dB）。
fn white_gain(cam: &Cam) -> [f32; 3] {
    let Some(m) = cam.mat else {
        return [1.0, 1.0, 1.0];
    };
    let Some(mi) = inv3(&m) else {
        return [1.0, 1.0, 1.0];
    };
    let mut g = [1f32; 3];
    for (k, v) in g.iter_mut().enumerate() {
        let u = mi[k][0] * WHITE_D65[0] + mi[k][1] * WHITE_D65[1] + mi[k][2] * WHITE_D65[2];
        let n = cam.neutral[k];
        // 增益钳在 1/8..8：坏档（矩阵离谱）也不至于把图烧了。
        *v = (u / n).clamp(0.125, 8.0);
    }
    g
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_probe() {
        assert!(is_x3f(r"C:\a\b.X3F"));
        assert!(is_x3f("x.x3f"));
        assert!(!is_x3f("x.cr2"));
    }

    #[test]
    fn srgb_matrix_maps_white_to_white() {
        let v = xyz_to_srgb([0.9505, 1.0, 1.089]);
        assert!((v[0] - 1.0).abs() < 0.01, "{v:?}");
        assert!((v[1] - 1.0).abs() < 0.01, "{v:?}");
        assert!((v[2] - 1.0).abs() < 0.01, "{v:?}");
    }

    /// SD9 的实测参数：白点增益乘完中性面、再过矩阵，必须落回 D65 白。
    #[test]
    fn white_gain_lands_on_d65() {
        let m = [
            [-0.00181, 0.83279, -0.19566],
            [-0.94158, 2.48384, -0.97283],
            [0.62729, -2.5701, 2.90475],
        ];
        let cam = Cam {
            mat: Some(m),
            neutral: [1.0, 0.979767, 0.852501],
            ..Cam::default()
        };
        let g = white_gain(&cam);
        let c: Vec<f32> = (0..3).map(|k| g[k] * cam.neutral[k]).collect();
        for (i, want) in WHITE_D65.iter().enumerate() {
            let got = m[i][0] * c[0] + m[i][1] * c[1] + m[i][2] * c[2];
            assert!((got - want).abs() < 1e-4, "row {i}: {got} vs {want}");
        }
        // 这一档算出来约 1.39/1.50/1.61，全在钳位区间内，不能被夹。
        assert!(g.iter().all(|v| *v > 1.0 && *v < 2.0), "{g:?}");
    }
}
