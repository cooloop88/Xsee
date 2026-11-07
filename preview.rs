//! 档内预览与文件头信息：巨型文件不解全图，直接用它自带的缩略图；
//! 尺寸和方向只读文件头，不为拿两个数字去开一次解码器。

use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::Path;

pub const HEAD: usize = 256 * 1024;

/// 嗅宽高要开头 64KB：SOF 排在所有 APP 段之后，而档内那张 EXIF 缩略图能有几十 KB，
/// 窗口给小了就只能把这类文件的尺寸白送给解码器去报。
const SNIFF: usize = 64 * 1024;
/// 方向标签在 IFD0 里，紧跟 TIFF 头，条目再多也就几百字节——4KB 是几十倍余量。
/// 摆正这条每次出图都要走一遍，所以它单独用这个小窗口，不跟着尺寸读 64KB。
const SNIFF_IFD: usize = 4 * 1024;
/// 补读预览段的长度上限，比这还长的预览不如老实解码。
const MAX_PREVIEW: usize = 64 << 20;
/// RAW 里预览 JPEG 的位置各家差得远：尼康佳能在前部，索尼那条全尺寸的占大半档。
/// 先按 8MB 扫一遍，找不到完整的才放开窗口重扫。
const RAW_WIN: usize = 8 << 20;
const RAW_MAX: usize = 256 << 20;

fn ext(path: &str) -> Option<String> {
    Some(Path::new(path).extension()?.to_str()?.to_ascii_lowercase())
}

/// 相机 RAW 后缀。WIC 一个都不认，档里那条内嵌 JPEG 是唯一能看的东西。
/// 这个判断只这一处，扫描器列不列它们也走它。
/// 2026-10-26 对照 ACDSee 的 RAW 清单补齐 12 个：crw/nrw/rwl/mrw/kdc/k25/dcr/erf/mos/srf/sr2/raw。
pub fn is_raw(path: &str) -> bool {
    matches!(
        ext(path).as_deref(),
        Some("nef")
            | Some("cr2")
            | Some("cr3")
            | Some("arw")
            | Some("rw2")
            | Some("dng")
            | Some("orf")
            | Some("raf")
            | Some("pef")
            | Some("srw")
            | Some("x3f")
            | Some("3fr")
            | Some("fff")
            | Some("iiq")
            | Some("crw")
            | Some("nrw")
            | Some("rwl")
            | Some("mrw")
            | Some("kdc")
            | Some("k25")
            | Some("dcr")
            | Some("erf")
            | Some("mos")
            | Some("srf")
            | Some("sr2")
            | Some("raw")
    )
}

/// Photoshop 档。WIC 不认，全尺寸只能自己解合成图（psd.rs）。
pub fn is_psd(path: &str) -> bool {
    matches!(ext(path).as_deref(), Some("psd") | Some("psb"))
}

/// JPEG 系 + PSD + HEIC：都带可靠的自带预览段。
pub fn has_preview(path: &str) -> bool {
    matches!(
        ext(path).as_deref(),
        Some("jpg") | Some("jpeg") | Some("jpe") | Some("jfif")
    ) || is_psd(path)
        || is_heic(path)
}

/// HEIC / HEIF 一族。WIC 认它，但整张解要几百毫秒；`meta` 里的 Exif 条目自带一张 JPEG。
pub fn is_heic(path: &str) -> bool {
    matches!(
        ext(path).as_deref(),
        Some("heic") | Some("heif") | Some("hif") | Some("heics") | Some("heifs")
    )
}

pub fn read_head(path: &str, n: usize) -> Option<Vec<u8>> {
    let mut f = File::open(path).ok()?;
    let mut v = vec![0u8; n];
    let mut got = 0usize;
    while got < n {
        match f.read(&mut v[got..]) {
            Ok(0) => break,
            Ok(k) => got += k,
            Err(ref e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    v.truncate(got);
    if v.len() >= 16 { Some(v) } else { None }
}

/// 从 off 起读 len 字节。预览被窗口截断时按头里报出的长度补齐。
fn read_at(path: &str, off: usize, len: usize) -> Option<Vec<u8>> {
    if len == 0 || len > MAX_PREVIEW {
        return None;
    }
    let mut f = File::open(path).ok()?;
    f.seek(SeekFrom::Start(off as u64)).ok()?;
    let mut v = vec![0u8; len];
    f.read_exact(&mut v).ok()?;
    Some(v)
}

fn be16(b: &[u8], i: usize) -> Option<usize> {
    Some(u16::from_be_bytes([*b.get(i)?, *b.get(i + 1)?]) as usize)
}

fn be32(b: &[u8], i: usize) -> Option<usize> {
    Some(u32::from_be_bytes([*b.get(i)?, *b.get(i + 1)?, *b.get(i + 2)?, *b.get(i + 3)?]) as usize)
}

fn le16(b: &[u8], i: usize) -> Option<usize> {
    Some(u16::from_le_bytes([*b.get(i)?, *b.get(i + 1)?]) as usize)
}

fn le32(b: &[u8], i: usize) -> Option<usize> {
    Some(u32::from_le_bytes([*b.get(i)?, *b.get(i + 1)?, *b.get(i + 2)?, *b.get(i + 3)?]) as usize)
}

/// TIFF 块的端序，true = 'II' 小端。
#[derive(Clone, Copy)]
struct Be(bool);

impl Be {
    fn u16(self, b: &[u8], i: usize) -> Option<usize> {
        if self.0 { le16(b, i) } else { be16(b, i) }
    }

    fn u32(self, b: &[u8], i: usize) -> Option<usize> {
        if self.0 { le32(b, i) } else { be32(b, i) }
    }
}

/// 找到 TIFF 块起点：整个文件就是 TIFF/RAW 时在 0，JPEG 时在 APP1 的 Exif 载荷。
fn tiff_at(buf: &[u8]) -> Option<(Be, usize)> {
    if buf.starts_with(b"II") || buf.starts_with(b"MM") {
        let e = Be(buf[0] == b'I');
        // 版本 43 是 BigTIFF，条目宽度不一样，这里不当它 TIFF 使。
        if e.u16(buf, 2)? != 42 {
            return None;
        }
        return Some((e, 0));
    }
    if !buf.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut p = 2usize;
    while p + 4 <= buf.len() {
        if buf[p] != 0xFF {
            return None;
        }
        let m = buf[p + 1];
        if m == 0xDA || m == 0xD9 {
            return None;
        }
        if m == 0x01 || (0xD0..=0xD7).contains(&m) {
            p += 2;
            continue;
        }
        let seg = be16(buf, p + 2)?;
        let body = p + 4;
        if m == 0xE1 && buf.get(body..body + 6) == Some(&[b'E', b'x', b'i', b'f', 0, 0]) {
            let tiff = body + 6;
            let e = Be(buf.get(tiff)? == &b'I');
            if e.u16(buf, tiff + 2)? != 42 {
                return None;
            }
            return Some((e, tiff));
        }
        p = body + seg.saturating_sub(2);
    }
    None
}

/// IFD0 起点（TIFF 里所有偏移都相对块起点）。
fn ifd_at(buf: &[u8], e: Be, base: usize) -> Option<usize> {
    let ifd = base + e.u32(buf, base + 4)?;
    if ifd + 2 > buf.len() {
        return None;
    }
    Some(ifd)
}

/// IFD 里查一个 tag 的数值。SHORT 和 LONG 都内联在条目第 9 字节起。
fn ifd_val(buf: &[u8], e: Be, ifd: usize, tag: u16) -> Option<usize> {
    let n = e.u16(buf, ifd)?;
    for k in 0..n {
        let en = ifd + 2 + k as usize * 12;
        if e.u16(buf, en)? != tag as usize {
            continue;
        }
        return match e.u16(buf, en + 2)? {
            3 => e.u16(buf, en + 8),
            4 => e.u32(buf, en + 8),
            _ => None,
        };
    }
    None
}

/// 方向档在文件里的落点：(值的字节下标, 是不是小端)。只读文件头那一截，
/// 给「只改标记不重编码」那条用——像素一个字节不动，改的只是这两个字节。
pub fn orient_slot(buf: &[u8]) -> Option<(usize, bool)> {
    let (e, base) = tiff_at(buf)?;
    let ifd = ifd_at(buf, e, base)?;
    let n = e.u16(buf, ifd)?;
    for k in 0..n {
        let en = ifd + 2 + k as usize * 12;
        if e.u16(buf, en)? != 0x0112 {
            continue;
        }
        // 方向那一格恒为 SHORT×1，值就内联在条目第 9 字节起；不是这个写法的不碰
        if e.u16(buf, en + 2)? != 3 {
            return None;
        }
        return Some((en + 8, e.0));
    }
    None
}

/// EXIF 方向档 1..=8，读不到当 1（不转）。JPEG 的 APP1、TIFF/RAW 的 IFD0 都走这里。
pub fn orientation(path: &str) -> u16 {
    orient_of(&read_head(path, SNIFF_IFD).unwrap_or_default())
}

/// 方向已经从档头问出来了就别再开一次文件：出图线一趟只开一次档，
/// 头交给预览、方向、宽高三件事共用。
pub fn orient_head(head: &[u8]) -> u16 {
    orient_of(head)
}

fn orient_of(d: &[u8]) -> u16 {
    let Some((e, base)) = tiff_at(d) else {
        return 1;
    };
    let Some(ifd) = ifd_at(d, e, base) else {
        return 1;
    };
    match ifd_val(d, e, ifd, 0x0112) {
        Some(v @ 1..=8) => v as u16,
        _ => 1,
    }
}

/// 一次开文件把宽高和方向都拿走。先按 4KB 读：绝大多数格式的尺寸就在最前面几百字节
/// 里。嗅不到再放开到 64KB 重读一次，只有 EXIF 缩略图很大那批 JPEG 走这一趟。
pub fn sniff_orient(path: &str) -> (Option<(u32, u32)>, u16) {
    let small = read_head(path, SNIFF_IFD).unwrap_or_default();
    if let Some(d) = dims_of(&small) {
        return (Some(d), orient_of(&small));
    }
    let Some(d) = read_head(path, SNIFF) else {
        return (None, orient_of(&small));
    };
    (dims_of(&d), orient_of(&d))
}

/// 只认文件头拿宽高：jpg 的 SOF、png 的 IHDR、gif 的 LSD、bmp 的 DIB、
/// tiff/RAW 的 IFD0、psd 的 26 字节头。认不出返回 None 让调用方回落解码器。
/// webp/heic/ico 不在列：它们的尺寸要么埋在压缩块里，要么和 WIC 挑的那张图不一致，
/// 读错一个数字比多开一次解码器贵。
fn dims_of(d: &[u8]) -> Option<(u32, u32)> {
    // 三个读头函数拿到的都是 32 位以内的数，as u32 不会截掉真值，只挡荒谬数。
    let ok = |w: u32, h: u32| -> Option<(u32, u32)> {
        if w > 0 && h > 0 && w < 1_000_000 && h < 1_000_000 {
            Some((w, h))
        } else {
            None
        }
    };
    if d.starts_with(&[0xFF, 0xD8]) {
        let mut p = 2usize;
        while p + 9 < d.len() {
            if d[p] != 0xFF {
                p += 1;
                continue;
            }
            let m = d[p + 1];
            if m == 0xD8 || (0xD0..=0xD9).contains(&m) {
                p += 2;
                continue;
            }
            let Some(len) = be16(d, p + 2) else { break };
            // SOF0..SOF15 才带帧尺寸，但 DHT(C4)、内码(C8)、DAC(CC) 也在这个号段里。
            if (0xC0..=0xCF).contains(&m) && !matches!(m, 0xC4 | 0xC8 | 0xCC) {
                return ok(be16(d, p + 7)? as u32, be16(d, p + 5)? as u32);
            }
            if len < 2 {
                break;
            }
            p += 2 + len;
        }
        return None;
    }
    if d.starts_with(b"\x89PNG") {
        return ok(be32(d, 16)? as u32, be32(d, 20)? as u32);
    }
    if d.starts_with(b"GIF8") {
        return ok(le16(d, 6)? as u32, le16(d, 8)? as u32);
    }
    if d.starts_with(b"BM") {
        // 高度为负是 top-down 位图，取绝对值。
        return ok(
            (le32(d, 18)? as i32).unsigned_abs(),
            (le32(d, 22)? as i32).unsigned_abs(),
        );
    }
    if d.starts_with(b"8BPS") {
        return ok(be32(d, 18)? as u32, be32(d, 14)? as u32);
    }
    if let Some((e, base)) = tiff_at(d) {
        let ifd = ifd_at(d, e, base)?;
        return ok(
            ifd_val(d, e, ifd, 0x0100)? as u32,
            ifd_val(d, e, ifd, 0x0101)? as u32,
        );
    }
    None
}

/// 返回内嵌 JPEG 在 buf 里的 (起点, 长度)。
pub fn embedded(buf: &[u8]) -> Option<(usize, usize)> {
    if buf.starts_with(b"8BPS") {
        return psd(buf);
    }
    if buf.starts_with(&[0xFF, 0xD8]) {
        return jpeg(buf);
    }
    None
}

/// 把档内预览 JPEG 整段 own 一份出来。窗口截断的按头里报出的长度补读——
/// 半条 JPEG 只会让 WIC 报错或解出坏图，不如多读一次盘。
pub fn embedded_bytes(path: &str) -> Option<Vec<u8>> {
    let head = read_head(path, HEAD)?;
    embedded_bytes_at(path, &head)
}

/// 同上，但头由调用方给：出图线一次开档拿回来的头，预览和方向都从它读。
pub fn embedded_bytes_at(path: &str, head: &[u8]) -> Option<Vec<u8>> {
    if is_heic(path) {
        return heic_bytes(path, head);
    }
    let (start, len) = embedded(head)?;
    if start + len <= head.len() {
        return Some(head[start..start + len].to_vec());
    }
    read_at(path, start, len)
}

/// RAW 档里最大的那段连续 JPEG。各家预览存放位置不一样，按 SOI…EOI 扫
/// 比按各家 IFD 猜结构稳；小段（图标级预览）当噪音跳过。
pub fn raw_preview(path: &str) -> Option<Vec<u8>> {
    let len = std::fs::metadata(path).ok()?.len() as usize;
    if len < 1024 || len > RAW_MAX {
        return None;
    }
    if let Some(v) = blob_of(&read_head(path, RAW_WIN.min(len))?) {
        return Some(v);
    }
    if len <= RAW_WIN {
        return None;
    }
    blob_of(&read_head(path, len.min(MAX_PREVIEW))?)
}

fn blob_of(d: &[u8]) -> Option<Vec<u8>> {
    let (s, l) = largest_jpeg(d)?;
    Some(d[s..s + l].to_vec())
}

fn largest_jpeg(d: &[u8]) -> Option<(usize, usize)> {
    let n = d.len();
    let (mut best_s, mut best_e) = (0usize, 0usize);
    let mut i = 0usize;
    while i + 4 <= n {
        if d[i] == 0xFF && d[i + 1] == 0xD8 && d[i + 2] == 0xFF {
            let Some(j) = d[i + 3..].windows(2).position(|w| w == [0xFF, 0xD9]) else {
                break;
            };
            let e = i + 3 + j + 2;
            if e - i > best_e - best_s {
                best_s = i;
                best_e = e;
            }
            i = e;
            continue;
        }
        i += 1;
    }
    if best_e - best_s >= 1024 {
        Some((best_s, best_e - best_s))
    } else {
        None
    }
}

fn psd(buf: &[u8]) -> Option<(usize, usize)> {
    let cmdlen = be32(buf, 26)?;
    let reslen = be32(buf, 30)?;
    let mut p = 34 + cmdlen;
    let end = (p + reslen).min(buf.len());
    while p + 10 <= end {
        if buf[p..p + 4] != *b"8BIM" {
            break;
        }
        let id = be16(buf, p + 4)?;
        let nm = *buf.get(p + 6)? as usize;
        let mut q = p + 7 + nm;
        if q % 2 == 1 {
            q += 1;
        }
        let size = be32(buf, q)?;
        let data = q + 4;
        // 预览块比 256KB 窗口长是常事（全尺寸预览好几 MB），这里只要报出起点和长度，
        // 补齐那段由 embedded_bytes 去做，别因为窗口短就当没有。
        if (id == 0x040C || id == 0x040D) && size > 32 && data < buf.len() {
            let blk = &buf[data..(data + size).min(buf.len())];
            if let Some(o) = blk.windows(3).position(|w| w == [0xFF, 0xD8, 0xFF]) {
                return Some((data + o, size - o));
            }
        }
        p = data + size;
        if p % 2 == 1 {
            p += 1;
        }
    }
    None
}

fn jpeg(buf: &[u8]) -> Option<(usize, usize)> {
    let (e, tiff) = tiff_at(buf)?;
    exif(buf, e, tiff)
}

/// IFD0 的下一个 IFD 就是缩略图 IFD，0x0201/0x0202 给它的相对位置和长度。
fn exif(buf: &[u8], e: Be, tiff: usize) -> Option<(usize, usize)> {
    let ifd0 = ifd_at(buf, e, tiff)?;
    let n = e.u16(buf, ifd0)?;
    let next = ifd0 + 2 + n * 12;
    let ifd1 = tiff + e.u32(buf, next)?;
    if ifd1 <= tiff || ifd1 >= buf.len() {
        return None;
    }
    let n1 = e.u16(buf, ifd1)?;
    let mut off = None;
    let mut len = None;
    for k in 0..n1 {
        let en = ifd1 + 2 + k * 12;
        match e.u16(buf, en) {
            Some(0x0201) => off = e.u32(buf, en + 8),
            Some(0x0202) => len = e.u32(buf, en + 8),
            _ => {}
        }
    }
    let (o, l) = (off?, len?);
    let s = tiff + o;
    // 只要求起点落在窗口里；长度超出窗口的由 embedded_bytes 补读。
    if l > 0 && s >= tiff && s < buf.len() {
        Some((s, l))
    } else {
        None
    }
}

// ---------------------------------------------------------------- HEIC 档内预览

/// Exif 条目读回来的长度上限。HEIC 的 Exif 段一般几十 KB，超过这个不如老实解码。
const EXIF_MAX: usize = 4 << 20;

fn be64(b: &[u8], i: usize) -> Option<usize> {
    Some(u64::from_be_bytes(b.get(i..i + 8)?.try_into().ok()?) as usize)
}

/// 按字段宽度取一个大端整数：iloc 的偏移与长度宽度是写在框头里的位数字段。
fn uint_at(b: &[u8], i: usize, w: usize) -> Option<usize> {
    match w {
        0 => Some(0),
        1 => Some(*b.get(i)? as usize),
        2 => be16(b, i),
        4 => be32(b, i),
        8 => be64(b, i),
        _ => None,
    }
}

/// 一层 ISO-BMFF 框：交出 (标签, 载荷区间)。长度写 1 的走后面 8 字节 largesize，
/// 写 0 的表示一直到本层末尾为止。
fn bmff(buf: &[u8], from: usize, to: usize) -> Vec<([u8; 4], usize, usize)> {
    let mut out = Vec::new();
    let mut p = from;
    while p + 8 <= to {
        let Some(s) = be32(buf, p) else { break };
        let mut tag = [0u8; 4];
        tag.copy_from_slice(&buf[p + 4..p + 8]);
        let (hdr, size) = match s {
            1 => match be64(buf, p + 8) {
                Some(v) => (16usize, v),
                None => break,
            },
            0 => (8usize, to - p),
            n => (8usize, n),
        };
        if size < hdr {
            break;
        }
        let end = (p + size).min(to);
        if end > p + hdr {
            out.push((tag, p + hdr, end));
        }
        if s == 0 {
            break;
        }
        p += size;
    }
    out
}

/// `iinf` 里 Exif 条目的编号。条目本身是 `infe`：版本 2 是「编号 2 字节 + 类型 4 字节」，
/// 版本 3 的编号占 4 字节；版本 0/1 不带类型标签，认不出就跳过。
fn exif_id(buf: &[u8], meta: usize, meta_end: usize) -> Option<usize> {
    for (tag, s, e) in bmff(buf, meta + 4, meta_end) {
        if tag != *b"iinf" {
            continue;
        }
        let ver = *buf.get(s)?;
        // 条目数：版本 0 占 2 字节，版本 1 起占 4 字节。下面按 infe 框逐个走，不用这个数。
        let body = s + 4 + if ver == 0 { 2 } else { 4 };
        for (t2, s2, _) in bmff(buf, body, e) {
            if t2 != *b"infe" {
                continue;
            }
            let v2 = *buf.get(s2)?;
            if v2 < 2 {
                continue;
            }
            // 版本 2：编号 2 字节 + 保护索引 2 字节，类型标签在第 8 个字节上；
            // 版本 3 的编号占 4 字节，类型标签再往后挪到第 10 个。少算这 2 字节
            // 就永远认不出 Exif 条目，整条 HEIC 内嵌预览直接失效。
            let (id, ty) = if v2 == 2 {
                (be16(buf, s2 + 4)?, s2 + 8)
            } else {
                (be32(buf, s2 + 4)?, s2 + 10)
            };
            if buf.get(ty..ty + 4) == Some(&[b'E', b'x', b'i', b'f']) {
                return Some(id);
            }
        }
    }
    None
}

/// `iloc` 里按编号取这一段：(文件里的位置, 长度)。写法 1 的条目藏在 mdat 里，
/// 那个位置是相对 mdat 数据段的，要再叠一次；分成多段的这一版先不吃。
fn iloc_of(
    buf: &[u8],
    meta: usize,
    meta_end: usize,
    want: usize,
    mdat: Option<usize>,
) -> Option<(usize, usize)> {
    for (tag, s, e) in bmff(buf, meta + 4, meta_end) {
        if tag != *b"iloc" {
            continue;
        }
        let ver = *buf.get(s)?;
        let f0 = *buf.get(s + 4)?;
        let f1 = *buf.get(s + 5)?;
        let (lsz, isz) = ((f0 & 15) as usize, (f1 & 15) as usize);
        let bsz = (f1 >> 4) as usize;
        let idw = if ver >= 2 { 4 } else { 2 };
        let mut p = s + 6;
        let count = if ver == 2 { be32(buf, p)? } else { be16(buf, p)? };
        p += if ver == 2 { 4 } else { 2 };
        for _ in 0..count.min(8192) {
            if p + idw + 4 > e {
                break;
            }
            let id = uint_at(buf, p, idw)?;
            p += idw;
            let mut method = 0usize;
            if ver > 0 {
                method = be16(buf, p)? & 3;
                p += 2;
            }
            p += 2; // data_reference_index
            // 每条条目在 extent_count 之前还有一个 base_offset，宽度写在框头里。
            // 常见手机件是 0 字节所以看不出来，一旦非 0，不跳它就会整条读歪。
            let base = uint_at(buf, p, bsz)?;
            p += bsz;
            let ec = be16(buf, p)?;
            p += 2;
            let mut off = None;
            let mut len = None;
            for k in 0..ec.min(16) {
                if ver > 0 && isz > 0 {
                    p += isz;
                }
                let o = uint_at(buf, p, bsz)?;
                p += bsz;
                let l = uint_at(buf, p, lsz)?;
                p += lsz;
                if k == 0 {
                    off = Some(o);
                    len = Some(l);
                } else {
                    off = None;
                    break;
                }
            }
            if id == want {
                let (o, l) = (off?, len?);
                let o = o + base;
                return Some((if method == 1 { o + mdat? } else { o }, l));
            }
        }
    }
    None
}

/// Exif 条目载荷里 TIFF 块的起点。规范写法是「4 字节大端偏移 + TIFF」，
/// 也见过先带 `Exif\0\0` 的；两种都对不上就整段找一次带 42 版本号的那对字节。
fn exif_tiff(p: &[u8]) -> Option<(Be, usize)> {
    let s = if p.get(0..6) == Some(&[b'E', b'x', b'i', b'f', 0, 0]) {
        6
    } else {
        0
    };
    let cand = |base: usize| -> Option<(Be, usize)> {
        if base + 8 > p.len() {
            return None;
        }
        let e = Be(*p.get(base)? == b'I');
        if e.u16(p, base + 2)? != 42 {
            return None;
        }
        Some((e, base))
    };
    if let Some(t) = cand(s) {
        return Some(t);
    }
    if let Some(t) = cand(s + 4 + be32(p, s)?) {
        return Some(t);
    }
    let mut i = 0usize;
    while i + 8 < p.len() {
        if p[i] == b'I' || p[i] == b'M' {
            if let Some(t) = cand(i) {
                return Some(t);
            }
        }
        i += 1;
    }
    None
}

/// HEIC/HEIF 的档内预览：meta 里按 iinf/iloc 定位 Exif 条目 → 把条目读回来
/// （位置在 256 KB 头之外也不要紧，报的是文件绝对位置）→ TIFF 块 → IFD1 那张 JPEG。
fn heic_bytes(path: &str, head: &[u8]) -> Option<Vec<u8>> {
    if head.get(4..8) != Some(&[b'f', b't', b'y', b'p']) {
        return None;
    }
    let root = bmff(head, 0, head.len());
    let meta = root.iter().find(|b| b.0 == *b"meta")?;
    let mdat = root.iter().find(|b| b.0 == *b"mdat").map(|b| b.1);
    let id = exif_id(head, meta.1, meta.2)?;
    let (off, len) = iloc_of(head, meta.1, meta.2, id, mdat)?;
    let payload = read_at(path, off, len.min(EXIF_MAX))?;
    let (e, tiff) = exif_tiff(&payload)?;
    let (start, count) = exif(&payload, e, tiff)?;
    if start + count <= payload.len() {
        return Some(payload[start..start + count].to_vec());
    }
    read_at(path, off + start, count)
}

// ---------------------------------------------------------------- 测试

#[cfg(test)]
mod heic_tests {
    use super::*;

    fn bx(tag: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend_from_slice(tag);
        v.extend_from_slice(body);
        v
    }

    /// 带 version+flags 的 fullbox
    fn fbx(tag: &[u8; 4], ver: u8, body: &[u8]) -> Vec<u8> {
        let mut b = vec![ver, 0, 0, 0];
        b.extend_from_slice(body);
        bx(tag, &b)
    }

    /// TIFF 目录项：类型 4 = LONG，计数 1，值直接放在 4 字节里
    fn ent(tag: u16, val: u32) -> Vec<u8> {
        let mut v = tag.to_le_bytes().to_vec();
        v.extend_from_slice(&4u16.to_le_bytes());
        v.extend_from_slice(&1u32.to_le_bytes());
        v.extend_from_slice(&val.to_le_bytes());
        v
    }

    /// 造一份 TIFF：IFD0 一项 → 下一个目录 IFD1 带缩略图位置与长度 → 尾巴接 JPEG
    fn tiff_with(jpeg: &[u8]) -> Vec<u8> {
        let mut t = b"II".to_vec();
        t.extend_from_slice(&42u16.to_le_bytes());
        t.extend_from_slice(&8u32.to_le_bytes());
        t.extend_from_slice(&1u16.to_le_bytes());
        t.extend_from_slice(&ent(0x011A, 1));
        t.extend_from_slice(&26u32.to_le_bytes());
        t.extend_from_slice(&2u16.to_le_bytes());
        t.extend_from_slice(&ent(0x0201, 56));
        t.extend_from_slice(&ent(0x0202, jpeg.len() as u32));
        t.extend_from_slice(&0u32.to_le_bytes());
        t.extend_from_slice(jpeg);
        t
    }

    /// 一个真按 ISO-BMFF 写法摆出来的 HEIC：ftyp + mdat + meta(iinf/iloc)
    /// base 是 mdat 数据段前面垫的无用字节数，走 iloc 的 base_offset 那一条。
    fn heic(jpeg: &[u8], base: u32) -> Vec<u8> {
        let mut item = (6u32).to_be_bytes().to_vec();
        item.extend_from_slice(b"Exif\0\0");
        item.extend_from_slice(&tiff_with(jpeg));
        let mut payload = vec![0u8; base as usize];
        payload.extend_from_slice(&item);

        let ftyp = bx(b"ftyp", b"heic\0\0\0\0mif1heic");
        let mdat = bx(b"mdat", &payload);
        let mdat_data = ftyp.len() + 8;

        let mut infe_main = vec![2u8, 0, 0, 0];
        infe_main.extend_from_slice(&1u16.to_be_bytes());
        infe_main.extend_from_slice(&0u16.to_be_bytes());
        infe_main.extend_from_slice(b"hvc1");
        let infe_main = bx(b"infe", &infe_main);
        let mut infe_exif = vec![2u8, 0, 0, 0];
        infe_exif.extend_from_slice(&2u16.to_be_bytes());
        infe_exif.extend_from_slice(&0u16.to_be_bytes());
        infe_exif.extend_from_slice(b"Exif");
        infe_exif.push(0);
        let infe_exif = bx(b"infe", &infe_exif);
        let mut ii = (2u16).to_be_bytes().to_vec();
        ii.extend_from_slice(&infe_main);
        ii.extend_from_slice(&infe_exif);
        let iinf = fbx(b"iinf", 0, &ii);

        // offset_size=4 length_size=4 base_offset_size=4 index_size=0
        let mut il = vec![0x44, 0x40];
        il.extend_from_slice(&2u16.to_be_bytes());
        il.extend_from_slice(&1u16.to_be_bytes()); // item 1
        il.extend_from_slice(&0u16.to_be_bytes()); // construction_method = 0
        il.extend_from_slice(&1u16.to_be_bytes()); // data_reference_index
        il.extend_from_slice(&0u32.to_be_bytes()); // base_offset
        il.extend_from_slice(&1u16.to_be_bytes()); // extent_count
        il.extend_from_slice(&(mdat_data as u32).to_be_bytes());
        il.extend_from_slice(&(item.len() as u32).to_be_bytes());
        il.extend_from_slice(&2u16.to_be_bytes()); // item 2 = Exif，藏在 mdat 里
        il.extend_from_slice(&1u16.to_be_bytes()); // construction_method = 1
        il.extend_from_slice(&1u16.to_be_bytes());
        il.extend_from_slice(&base.to_be_bytes()); // base_offset 非零
        il.extend_from_slice(&1u16.to_be_bytes());
        il.extend_from_slice(&0u32.to_be_bytes()); // extent_offset
        il.extend_from_slice(&(item.len() as u32).to_be_bytes());
        let iloc = fbx(b"iloc", 1, &il);

        let meta_body = {
            let mut m = vec![0u8, 0, 0, 0];
            m.extend_from_slice(&iinf);
            m.extend_from_slice(&iloc);
            m
        };
        let mut file = ftyp;
        file.extend_from_slice(&mdat);
        file.extend_from_slice(&bx(b"meta", &meta_body));
        file
    }

    fn grab(tag: &str, file: &[u8]) -> Option<Vec<u8>> {
        // 名字必须每个用例各一份：并行的两个用例写同一个临时文件会互相盖掉
        let p = std::env::temp_dir().join(format!("xsee-heic-{}-{}.heic", std::process::id(), tag));
        std::fs::write(&p, file).expect("写样本");
        let out = heic_bytes(&p.to_string_lossy(), file);
        let _ = std::fs::remove_file(&p);
        out
    }

    #[test]
    fn 从合成容器里取出内嵌那张jpeg() {
        let jpeg = vec![0xFFu8, 0xD8, 0x41, 0x42, 0x43, 0xD9];
        let got = grab("plain", &heic(&jpeg, 0));
        assert_eq!(got.as_deref(), Some(jpeg.as_slice()));
    }

    #[test]
    fn base_offset非零也要落准() {
        let jpeg = b"\xFF\xD8thumbnail\xD9".to_vec();
        let got = grab("base", &heic(&jpeg, 7));
        assert_eq!(got.as_deref(), Some(jpeg.as_slice()));
    }

    #[test]
    fn 残容器只返回空不许panic() {
        let file = heic(b"\xFF\xD8x\xD9", 3);
        for cut in (0..file.len()).step_by(7) {
            let head = &file[..cut];
            let p = std::env::temp_dir().join("xsee-heic-cut.heic");
            std::fs::write(&p, head).expect("写残样本");
            let r = std::panic::catch_unwind(|| heic_bytes(&p.to_string_lossy(), head));
            let _ = std::fs::remove_file(&p);
            assert!(r.is_ok(), "截到 {} 字节时崩了", cut);
        }
    }
}
