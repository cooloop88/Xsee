//! EXIF 拍摄参数：相机、镜头、拍摄时间、快门、光圈、ISO、焦距、GPS。
//! 只服务右栏信息页那几行，不求全：JPEG 走 APP1，TIFF 系（含各家 RAW）就是文件本身，
//! 两边共用 [`crate::preview`] 那套 TIFF 遍历。值在头（256KB）里直接抄，
//! 出了头按偏移补读一次，再出界就当没有——信息页少几行，不影响看图。
//! HEIC 的 EXIF 藏在 ISO-BMFF 框里，这条不认。

use crate::preview::{at_or_read, ifd_at, ifd_val, tiff_at, Be};

/// 按右栏信息页的行序给出非空的 EXIF 行。没有 EXIF（截图、PNG 这类）返回空表，
/// 调用方一行都不加，版式和今天一样。
pub fn rows(path: &str) -> Vec<(&'static str, String)> {
    let Some(i) = read(path) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(8);
    for (lab, v) in [
        ("相机", i.cam),
        ("镜头", i.lens),
        ("拍摄时间", i.dt),
        ("快门", i.shutter),
        ("光圈", i.fnum),
        ("ISO", i.iso),
        ("焦距", i.focal),
        ("定位", i.gps),
    ] {
        if let Some(v) = v {
            out.push((lab, v));
        }
    }
    out
}

struct Info {
    cam: Option<String>,
    lens: Option<String>,
    dt: Option<String>,
    shutter: Option<String>,
    fnum: Option<String>,
    iso: Option<String>,
    focal: Option<String>,
    gps: Option<String>,
}

/// 一个条目的完整值字节：值内联在条目里（≤4 字节）就直接抄，
/// 在头里但在条目外的按偏移抄，头装不下的按偏移补读一次盘。
fn value(path: &str, head: &[u8], e: Be, base: usize, ifd: usize, tag: u16) -> Option<Vec<u8>> {
    let n = e.u16(head, ifd)?;
    for k in 0..n {
        let en = ifd + 2 + k * 12;
        if e.u16(head, en)? != tag as usize {
            continue;
        }
        let unit: usize = match e.u16(head, en + 2)? {
            1 | 2 | 7 => 1, // BYTE / ASCII / UNDEF
            3 => 2,         // SHORT
            4 | 9 => 4,     // LONG / SLONG
            5 | 10 => 8,    // RATIONAL / SRATIONAL
            _ => return None,
        };
        let total = unit.checked_mul(e.u32(head, en + 4)?)?;
        if total == 0 || total > (1 << 20) {
            return None;
        }
        if total <= 4 {
            // 值内联在条目第 9 字节起：先验整段都在头里，别让切片越界
            return (en + 8 + total <= head.len())
                .then(|| head[en + 8..en + 8 + total].to_vec());
        }
        let off = base.checked_add(e.u32(head, en + 8)?)?;
        return at_or_read(path, head, off, total);
    }
    None
}

fn ascii(v: &[u8]) -> Option<String> {
    let s = String::from_utf8_lossy(v);
    let s = s.trim_end_matches('\0').trim();
    (!s.is_empty()).then(|| s.to_string())
}

/// 第 idx 个 RATIONAL（按无符号读，曝光参数不会是负的）。
fn rat(v: &[u8], e: Be, idx: usize) -> Option<f64> {
    let o = idx * 8;
    let num = e.u32(v, o)? as f64;
    let den = e.u32(v, o + 4)? as f64;
    (den != 0.0).then(|| num / den)
}

/// 第 idx 个整数，SHORT/LONG 都认（ISO 两种写法都有厂商在用）。
fn uint(v: &[u8], e: Be, idx: usize) -> Option<u32> {
    if v.len() >= idx * 4 + 4 {
        return Some(e.u32(v, idx * 4)? as u32);
    }
    if v.len() >= idx * 2 + 2 {
        return Some(e.u16(v, idx * 2)? as u32);
    }
    None
}

fn read(path: &str) -> Option<Info> {
    let head = crate::preview::read_head(path, crate::preview::HEAD)?;
    let (e, base) = tiff_at(&head)?;
    let ifd0 = ifd_at(&head, e, base)?;
    let make = value(path, &head, e, base, ifd0, 0x010F).and_then(|v| ascii(&v));
    let model = value(path, &head, e, base, ifd0, 0x0110).and_then(|v| ascii(&v));
    let cam = match (make, model) {
        // 厂牌全名常带后缀（"NIKON CORPORATION"、"OLYMPUS IMAGING CORP."），而 Model
        // 里只写前半截（"NIKON Z 6"）。拿整串去比永远不命中，于是念成
        // "NIKON CORPORATION NIKON Z 6"；按**首词**比，命中就只留 Model。
        (Some(mk), Some(mo)) => {
            let head = mk.split_whitespace().next().unwrap_or(mk.as_str());
            let dup = !head.is_empty()
                && mo.to_ascii_lowercase()
                    .starts_with(&head.to_ascii_lowercase());
            Some(if dup { mo } else { format!("{mk} {mo}") })
        }
        (Some(mk), None) => Some(mk),
        (None, mo) => mo,
    };
    // 子 IFD 的偏移一律相对 TIFF 块起点；子 IFD 本体出了头就当没有
    let exif_ifd = ifd_val(&head, e, ifd0, 0x8769)
        .and_then(|o| base.checked_add(o))
        .filter(|p| p + 2 <= head.len());
    let gps_ifd = ifd_val(&head, e, ifd0, 0x8825)
        .and_then(|o| base.checked_add(o))
        .filter(|p| p + 2 <= head.len());

    let mut i = Info {
        cam,
        lens: None,
        dt: None,
        shutter: None,
        fnum: None,
        iso: None,
        focal: None,
        gps: None,
    };
    if let Some(x) = exif_ifd {
        i.lens = value(path, &head, e, base, x, 0xA434).and_then(|v| ascii(&v));
        // "2024:01:02 03:04:05" → "2024-01-02 03:04:05"，只换日期那两个冒号
        i.dt = value(path, &head, e, base, x, 0x9003)
            .and_then(|v| ascii(&v))
            .map(|s| s.replacen(':', "-", 2));
        i.shutter = value(path, &head, e, base, x, 0x829A)
            .and_then(|v| rat(&v, e, 0))
            .map(fmt_shutter);
        i.fnum = value(path, &head, e, base, x, 0x829D)
            .and_then(|v| rat(&v, e, 0))
            .map(|f| format!("f/{}", num(f)));
        i.iso = value(path, &head, e, base, x, 0x8827)
            .and_then(|v| uint(&v, e, 0))
            .map(|v| format!("ISO {v}"));
        i.focal = value(path, &head, e, base, x, 0x920A)
            .and_then(|v| rat(&v, e, 0))
            .map(|f| format!("{} mm", num(f)));
    }
    if let Some(g) = gps_ifd {
        let (Some(la), Some(lo)) = (
            value(path, &head, e, base, g, 0x0002),
            value(path, &head, e, base, g, 0x0004),
        ) else {
            return Some(i);
        };
        // 度分秒三段 RATIONAL → 十进制度
        let deg = |v: &[u8]| -> Option<f64> {
            Some(rat(v, e, 0)? + rat(v, e, 1)? / 60.0 + rat(v, e, 2)? / 3600.0)
        };
        if let (Some(la), Some(lo)) = (deg(&la), deg(&lo)) {
            let latref = value(path, &head, e, base, g, 0x0001)
                .and_then(|v| ascii(&v))
                .unwrap_or_default();
            let lonref = value(path, &head, e, base, g, 0x0003)
                .and_then(|v| ascii(&v))
                .unwrap_or_default();
            i.gps = Some(format!("{la:.5}°{latref} {lo:.5}°{lonref}"));
        }
    }
    Some(i)
}

/// 快门的照相机写法：短于 1 秒的折成 1/x，长的直接报秒。
fn fmt_shutter(t: f64) -> String {
    if t >= 1.0 {
        format!("{} s", num(t))
    } else {
        format!("1/{} s", num((1.0 / t).round()))
    }
}

/// 数值的人话写法：一位小数封顶、去掉尾零（2.8 → "2.8"，11.0 → "11"）。
fn num(f: f64) -> String {
    let s = format!("{f:.1}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    s.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_parse_a_handmade_exif_jpeg() {
        // 手摆一份最小 EXIF：IFD0 带 Make/Model/ExifIFD 指针，Exif IFD 带
        // 快门 1/250、光圈 f/2.8、ISO 200、焦距 24 mm、拍摄时间，全按小端摆。
        let mut s: Vec<u8> = Vec::new();
        let ifd0_at: u32 = 8;
        let ifd0_len: u32 = 2 + 12 * 3 + 4;
        let make_at = ifd0_at + ifd0_len; // "Xsee\0"
        let model_at = make_at + 5; // "Cam 1\0"
        let exif_at = model_at + 6;
        let exif_len: u32 = 2 + 12 * 5 + 4;
        let rats_at = exif_at + exif_len; // 三个 RATIONAL
        let dt_at = rats_at + 24; // 20 字节时间串

        s.extend_from_slice(b"II");
        s.extend_from_slice(&42u16.to_le_bytes());
        s.extend_from_slice(&ifd0_at.to_le_bytes());
        s.extend_from_slice(&3u16.to_le_bytes());
        for (tag, typ, cnt, val) in
            [(0x010Fu16, 2u16, 5u32, make_at), (0x0110, 2, 6, model_at), (0x8769, 4, 1, exif_at)]
        {
            s.extend_from_slice(&tag.to_le_bytes());
            s.extend_from_slice(&typ.to_le_bytes());
            s.extend_from_slice(&cnt.to_le_bytes());
            s.extend_from_slice(&val.to_le_bytes());
        }
        s.extend_from_slice(&0u32.to_le_bytes());
        s.extend_from_slice(b"Xsee\0Cam 1\0");
        assert_eq!(s.len() as u32, exif_at);
        s.extend_from_slice(&5u16.to_le_bytes());
        for (tag, typ, cnt, val) in [
            (0x829Au16, 5u16, 1u32, rats_at),
            (0x829D, 5, 1, rats_at + 8),
            (0x8827, 3, 1, 200), // SHORT 内联在条目里
            (0x920A, 5, 1, rats_at + 16),
            (0x9003, 2, 20, dt_at),
        ] {
            s.extend_from_slice(&tag.to_le_bytes());
            s.extend_from_slice(&typ.to_le_bytes());
            s.extend_from_slice(&cnt.to_le_bytes());
            s.extend_from_slice(&val.to_le_bytes());
        }
        s.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(s.len() as u32, rats_at);
        s.extend_from_slice(&1u32.to_le_bytes());
        s.extend_from_slice(&250u32.to_le_bytes());
        s.extend_from_slice(&28u32.to_le_bytes());
        s.extend_from_slice(&10u32.to_le_bytes());
        s.extend_from_slice(&24u32.to_le_bytes());
        s.extend_from_slice(&1u32.to_le_bytes());
        assert_eq!(s.len() as u32, dt_at);
        s.extend_from_slice(b"2024:01:02 03:04:05\0");

        // 包一层 JPEG：SOI + APP1(Exif\0\0 + tiff) + 一截 SOS 就收
        let mut jpg = vec![0xFF, 0xD8];
        let seg_len = (2 + 6 + s.len()) as u16;
        jpg.extend_from_slice(&[0xFF, 0xE1]);
        jpg.extend_from_slice(&seg_len.to_be_bytes());
        jpg.extend_from_slice(b"Exif\0\0");
        jpg.extend_from_slice(&s);
        jpg.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x02]);

        // 落盘：value() 头装不下时的补读要真开文件
        let dir = std::env::temp_dir().join("xsee_exif_test");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("sample.jpg");
        std::fs::write(&p, &jpg).unwrap();

        let got = rows(p.to_str().unwrap());
        assert_eq!(got[0], ("相机", "Xsee Cam 1".to_string()));
        assert_eq!(got[1], ("拍摄时间", "2024-01-02 03:04:05".to_string()));
        assert_eq!(got[2], ("快门", "1/250 s".to_string()));
        assert_eq!(got[3], ("光圈", "f/2.8".to_string()));
        assert_eq!(got[4], ("ISO", "ISO 200".to_string()));
        assert_eq!(got[5], ("焦距", "24 mm".to_string()));
        std::fs::remove_file(&p).ok();
    }

    #[test]
    fn no_exif_yields_no_rows() {
        let dir = std::env::temp_dir().join("xsee_exif_test");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("plain.jpg");
        std::fs::write(&p, [0xFF, 0xD8, 0xFF, 0xD9]).unwrap();
        assert!(rows(p.to_str().unwrap()).is_empty());
        std::fs::remove_file(&p).ok();
    }
}
