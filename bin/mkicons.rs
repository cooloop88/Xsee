//! 生成 `resources/fmt/*.ico`：文件关联之后资源管理器里显示的格式图标。
//!
//! 图形和浏览窗口里那套格式图标同源，分档口径也照搬：
//! 16/20/24 走 `draw_list`（列表档只留缩写），32 及以上走 `draw_icon`
//! （细轮廓折角页 + 页内格式缩写）。页面不铺底，牌外全透明。
//! 用法：`cargo run --release --bin mkicons`，产物随 xsee.rc 编进 exe。

use std::fs;
use std::path::Path;

use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::*;
use xsee_host::fmticon;
use xsee_host::theme::cref;

/// 资源管理器会在这些档里挑：16/20/24 是列表和小图标，48 是"中图标"，
/// 96 往上是"大图标"和超大图标。256 那帧 Win 要求是 PNG，这里全是 PNG。
const SIZES: [u32; 9] = [16, 20, 24, 32, 40, 48, 64, 128, 256];

/// 24 以下按浏览窗口的列表档走：折角页在 16px 上糊成一团，只留缩写。
const LIST_MAX: u32 = 24;

/// 建图时的底：画完按覆盖率反解成 alpha 抠掉，牌外面的圆角才透得过桌面。
/// 整张图只用一支 ink 色，所以每个像素都是「哨兵底 + ink 笔画」的混合，
/// 反解出笔画覆盖率即可，不必做判等抠色——判等会把抗锯齿的彩边全留下。
const SENTINEL: u32 = 0x00ff00ff;

fn main() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("resources")
        .join("fmt");
    fs::create_dir_all(&dir).unwrap();
    for (idx, f) in fmticon::FMTS.iter().enumerate() {
        let mut frames = Vec::new();
        for s in SIZES {
            frames.push((s, unsafe { render(idx, s, s <= LIST_MAX) }));
        }
        let name = f.label.to_ascii_lowercase();
        write_ico(&dir.join(format!("{name}.ico")), &frames);
        println!("fmt/{name}.ico");
    }
}

unsafe fn render(idx: usize, s: u32, small: bool) -> Vec<u8> {
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: s as i32,
            biHeight: -(s as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let bmp = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
    let mem = CreateCompatibleDC(None);
    let old = SelectObject(mem, HGDIOBJ(bmp.0));

    let all = RECT {
        left: 0,
        top: 0,
        right: s as i32,
        bottom: s as i32,
    };
    let br = CreateSolidBrush(cref(SENTINEL));
    FillRect(mem, &all, br);
    let _ = DeleteObject(HGDIOBJ(br.0));

    // 折角页不铺底，颜色按浅底那档给；牌外整片透明。
    let ink = fmticon::FMTS[idx].ink;
    if small {
        fmticon::draw_list(mem, 0, 0, s as i32, idx, ink, 0xffffff);
    } else {
        fmticon::draw_icon(mem, 0, 0, s as i32, idx, ink, 0xffffff);
    }

    // 任何像素都满足 c = a*ink + (1-a)*SENTINEL，a 就是笔画覆盖率。
    // 反解时按 ink-SENTINEL 方向做最小二乘投影：ClearType / gamma 混合会让
    // 三个通道的 a 略有出入，投影给出加权平均值；颜色一律写回 ink，
    // 判等抠色留下的洋红彩边（16px 上整块缩写都是）就此消失。
    let (sr, sg, sb) = (
        ((SENTINEL >> 16) & 0xff) as f64,
        ((SENTINEL >> 8) & 0xff) as f64,
        (SENTINEL & 0xff) as f64,
    );
    let (ir, ig, ib) = (
        ((ink >> 16) & 0xff) as f64,
        ((ink >> 8) & 0xff) as f64,
        (ink & 0xff) as f64,
    );
    let (dr, dg, db) = (ir - sr, ig - sg, ib - sb);
    let den = (dr * dr + dg * dg + db * db).max(1.0);
    let solid = [ir as u8, ig as u8, ib as u8];

    let px = std::slice::from_raw_parts(bits as *const u8, (s * s * 4) as usize);
    let mut rgba = Vec::with_capacity((s * s * 4) as usize);
    for i in 0..(s * s) as usize {
        let (b, g, r) = (px[i * 4] as f64, px[i * 4 + 1] as f64, px[i * 4 + 2] as f64);
        let a = (((r - sr) * dr + (g - sg) * dg + (b - sb) * db) / den).clamp(0.0, 1.0);
        // 列表档的字只有几个像素高，几乎每个像素都是抗锯齿边缘，反解出来的
        // 覆盖率整体偏低；做一次 gamma 提亮让笔画立得住。大档那条实色轮廓
        // 不走这里，免得把细线撑粗。
        let a = if small { a.powf(0.65) } else { a };
        let alpha = (a * 255.0).round() as u8;
        if alpha == 0 {
            rgba.extend_from_slice(&[0, 0, 0, 0]);
        } else {
            rgba.extend_from_slice(&[solid[0], solid[1], solid[2], alpha]);
        }
    }

    SelectObject(mem, old);
    let _ = DeleteObject(HGDIOBJ(bmp.0));
    let _ = DeleteDC(mem);

    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(&rgba, s, s, ExtendedColorType::Rgba8)
        .unwrap();
    png
}

/// ICO 头 + 目录 + 每帧 PNG。所有帧都是 32 位 PNG 帧，Vista 以后都认。
fn write_ico(path: &Path, frames: &[(u32, Vec<u8>)]) {
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(frames.len() as u16).to_le_bytes());
    let mut off = 6 + 16 * frames.len() as u32;
    for (s, png) in frames {
        let side = if *s >= 256 { 0 } else { *s as u8 };
        out.push(side);
        out.push(side);
        out.push(0);
        out.push(0);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(png.len() as u32).to_le_bytes());
        out.extend_from_slice(&off.to_le_bytes());
        off += png.len() as u32;
    }
    for (_, png) in frames {
        out.extend_from_slice(png);
    }
    fs::write(path, out).unwrap();
}
