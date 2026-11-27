//! 文件格式图标：折角文件页 + 格式缩写（2026-11-12 定案 D 版，19 种格式全量）。
//!
//! 浏览窗口的列表/详细两档、以及资源管理器里的文件图标都从这一套绘制里出图，
//! 图形只有一份：Lucide `file` 的折角页轮廓（和工具栏、菜单同一支描边器），
//! 页身下半压一行该格式的缩写。旧牌那三样（10% 彩色底、1.5u 粗描边、双笔叠色
//! 的大 X）全部撤掉，界面里不再有四层叠加。
//! 列表档只有二十来像素，折角页会糊成团，这一档只留缩写居中。
//! 2026-11-27 用户定案：20 类全部回到本色——细轮廓折角页 + 页内清晰的后缀字
//! （以旧 `jpg.ico` 为准）。页框固定用内置 Lucide 路径描边，不走主题图标库：
//! 主题那枚 `file` 有实心面，会把同色的缩写盖住。
//! 颜色仍由调用方按 `pick()` 给，20 种格式各一支色，未收敛到主题色。

use std::cell::RefCell;
use std::collections::HashMap;

use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, DEFAULT_CHARSET, DeleteObject, FIXED,
    GGO_METRICS, GLYPHMETRICS, GetGlyphOutlineW, GetTextExtentPoint32W, HDC, HFONT, HGDIOBJ, MAT2,
    OUT_DEFAULT_PRECIS, SelectObject, SetBkMode, SetTextAlign, SetTextColor, TA_BASELINE, TA_LEFT,
    TEXT_ALIGN_OPTIONS, TRANSPARENT, TextOutW,
};
use windows::core::PCWSTR;

use crate::theme::{cref, lum};

pub struct Fmt {
    pub label: &'static str,
    /// 浅底上的标准色。
    pub ink: u32,
    /// 深底（选中行、深色皮肤）上用同一色相亮一档，不然整块糊在背景里。
    pub lit: u32,
}

/// 顺序就是资源号 101.. 的顺序，改顺序会让已经设好的系统图标认错格式。
pub const FMTS: [Fmt; 20] = [
    Fmt {
        label: "JPG",
        ink: 0xc2762c,
        lit: 0xd9924d,
    },
    Fmt {
        label: "PNG",
        ink: 0x2e8b74,
        lit: 0x3fae99,
    },
    Fmt {
        label: "PSD",
        ink: 0x5566b8,
        lit: 0x7a8bda,
    },
    Fmt {
        label: "GIF",
        ink: 0xa5568f,
        lit: 0xc77fb3,
    },
    Fmt {
        label: "BMP",
        ink: 0x3f7fa8,
        lit: 0x6aa3c8,
    },
    Fmt {
        label: "TIF",
        ink: 0x6f7d86,
        lit: 0x9aa8b1,
    },
    Fmt {
        label: "WEBP",
        ink: 0x1f8a99,
        lit: 0x49b0bf,
    },
    Fmt {
        label: "HEIC",
        ink: 0x7a68a8,
        lit: 0xa494d0,
    },
    Fmt {
        label: "ICO",
        ink: 0xb35c4e,
        lit: 0xd88a7d,
    },
    Fmt {
        label: "RAW",
        ink: 0x6b7355,
        lit: 0x98a07c,
    },
    // 10.. 起是 image 库默认解码器段的格式。只准往后追加——顺序就是资源号 101..，
    // 动了前面的号，已经注册过的系统图标会认错格式。
    Fmt {
        label: "AVIF",
        ink: 0xa85a7a,
        lit: 0xc9809e,
    },
    Fmt {
        label: "TGA",
        ink: 0x7a8a4e,
        lit: 0x9db070,
    },
    Fmt {
        label: "DDS",
        ink: 0x5088a8,
        lit: 0x74aad0,
    },
    Fmt {
        label: "QOI",
        ink: 0x9a6a2e,
        lit: 0xbd8d55,
    },
    Fmt {
        label: "EXR",
        ink: 0x4e8ac0,
        lit: 0x74a9d8,
    },
    Fmt {
        label: "HDR",
        ink: 0x8a5a30,
        lit: 0xad7f55,
    },
    Fmt {
        label: "FF",
        ink: 0x666f80,
        lit: 0x8a94aa,
    },
    Fmt {
        label: "PNM",
        ink: 0x7d5f96,
        lit: 0x9f83b8,
    },
    Fmt {
        label: "JXR",
        ink: 0x8a6a9a,
        lit: 0xad8ec0,
    },
    // 19：SVG 矢量图。只准往后追加，见上面资源号那条纪律。
    Fmt {
        label: "SVG",
        ink: 0xb07a24,
        lit: 0xd6a14f,
    },
];

/// 扩展名 → 格式牌。RAW 家族共用一个牌，具体后缀不另起颜色。
pub fn index(ext: &str) -> Option<usize> {
    Some(match ext.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" | "jpe" | "jfif" => 0,
        "png" => 1,
        "psd" | "psb" => 2,
        "gif" => 3,
        "bmp" => 4,
        "tif" | "tiff" => 5,
        "webp" => 6,
        "heic" => 7,
        "ico" => 8,
        "nef" | "cr2" | "cr3" | "arw" | "rw2" | "dng" | "orf" | "raf" | "pef" | "srw" | "x3f"
        | "3fr" | "fff" | "iiq" | "crw" | "nrw" | "rwl" | "mrw" | "kdc" | "k25" | "dcr" | "erf"
        | "mos" | "srf" | "sr2" | "raw" | "gpr" => 9,
        "avif" => 10,
        "tga" => 11,
        "dds" => 12,
        "qoi" => 13,
        "exr" => 14,
        "hdr" => 15,
        "ff" => 16,
        "pbm" | "pgm" | "ppm" | "pnm" | "pam" => 17,
        "wdp" | "hdp" | "jxr" => 18,
        "svg" => 19,
        _ => return None,
    })
}

/// 按底色挑标准色还是亮一档。
pub fn pick(idx: usize, bg: u32) -> u32 {
    if lum(bg) < 0.18 {
        FMTS[idx].lit
    } else {
        FMTS[idx].ink
    }
}

/// Lucide `file` 的路径，原样取自 `resources/skins/图标/02-lucide.icons`
/// 的 `[n=file]`（ISC + MIT，已登记在 THIRD-PARTY.md）。软件默认图标档
/// 就是这一套，格式图标借它的骨架，笔画端点、圆角、视觉重量才和工具栏、菜单同源。
/// 坐标在 24 网格里：页身 x=4..20、y=2..22，右上角折角占 14..20 / 2..8。
const LUCIDE_FILE: &str = "M 6 22 A 2 2 0 0 1 4 20 V 4 A 2 2 0 0 1 6 2 H 14 A 2.4 2.4 0 0 1 15.7 2.71 L 19.29 6.29 A 2.4 2.4 0 0 1 20 8 V 20 A 2 2 0 0 1 18 22 z M 14 2 V 7 A 1 1 0 0 0 15 8 H 20";

/// 画一枚格式图标。`bg` 沿用旧签名由调用方传入，但 D 版式不铺底、不预混，
/// 图形之外一个像素都不碰（缓存层用哨兵色抠底）。
pub unsafe fn draw(hdc: HDC, x: i32, y: i32, sz: i32, idx: usize, ink: u32, _bg: u32) {
    paint(hdc, x, y, sz, idx, ink, false);
}

/// 资源管理器里的格式图标：9 档尺寸同一构图，只按尺寸缩放笔宽与字号。
pub unsafe fn draw_icon(hdc: HDC, x: i32, y: i32, sz: i32, idx: usize, ink: u32, _bg: u32) {
    paint(hdc, x, y, sz, idx, ink, false);
}

/// 列表档的行内图标只有二十来像素：折角页会糊，这一档只留缩写。
pub unsafe fn draw_list(hdc: HDC, x: i32, y: i32, sz: i32, idx: usize, ink: u32, _bg: u32) {
    paint(hdc, x, y, sz, idx, ink, true);
}

/// 三个入口共用的一支笔：24 网格里画折角页，页身下半写缩写。
/// 全部只用一支颜色，字色不取 `bg`——图标缓存拿 `bg` 当透明键，
/// 同色的字会被整块抠掉。
unsafe fn paint(hdc: HDC, x: i32, y: i32, sz: i32, idx: usize, ink: u32, small: bool) {
    let u = sz as f64 / 24.0;
    let label = FMTS[idx].label;
    if !small {
        // 1.6 是 24 网格里的笔宽，stroke_svg 会按 u 一起缩放。
        // 固定走内置 Lucide 折角页：主题图标库那枚 `file` 带实心面，
        // 面积一铺就把同色的格式缩写吃掉了（2026-11-27 定案）。
        crate::glyphs::stroke_svg(hdc, x, y, u, ink, 1.6, LUCIDE_FILE);
    }
    // em24 = 字号（24 网格），pad = 左右留白，cy = 缩写墨迹中心高度。
    // 有页的档把字压到 15.4，正好落在折角下方；纯字标档回到整格中心。
    let (em24, pad, cy) = if small {
        (9.0, 0.0, 12.0)
    } else {
        (6.2, 2.0, 15.4)
    };
    let maxw = ((17.2 - 2.0 * pad) * u).round().max(1.0) as i32;
    let fnm = fit_font(hdc, cell(em24 / 24.0 * sz as f64), label, maxw);
    if fnm.is_invalid() {
        return;
    }
    let center = y + (cy * u).round() as i32;
    let base = match ink_box(hdc, fnm, label) {
        Some((t, b)) => center + (t + b) / 2,
        None => center,
    };
    put(hdc, fnm, label, x, sz, base, ink);
}

/// 缩写按页内可用宽度缩字号；字重 600 比旧牌的 800 轻一档，WEBP / AVIF
/// 这类四个字母也碰不到页边，小尺寸不糊。
unsafe fn fit_font(hdc: HDC, em: i32, s: &str, maxw: i32) -> HFONT {
    const WEIGHT: i32 = 600;
    let f = font(em, WEIGHT);
    if maxw <= 0 || f.is_invalid() {
        return f;
    }
    let w = text_w(hdc, f, s);
    if w <= maxw {
        return f;
    }
    let n = (em as f64 * maxw as f64 / w as f64).floor() as i32;
    font(n.max(4), WEIGHT)
}

/// 字号直接就是 lfHeight：GDI 这个值量出来就是字形的 em 大小，
/// 早先按 ascent+descent 乘 1.33 会把整块放大三成。
fn cell(em: f64) -> i32 {
    (em.round() as i32).max(5)
}

thread_local! {
    static FONTS: RefCell<HashMap<(i32, i32), HFONT>> = RefCell::new(HashMap::new());
}

static SEGOE: [u16; 9] = [0x53, 0x65, 0x67, 0x6f, 0x65, 0x20, 0x55, 0x49, 0];

unsafe fn font(cell: i32, weight: i32) -> HFONT {
    if let Some(f) = FONTS.with(|c| c.borrow().get(&(cell, weight)).copied()) {
        return f;
    }
    // 换缩放会攒出新字号，表大了就清一遍旧的；字体很便宜，进程里也不会同时用很多档。
    if FONTS.with(|c| c.borrow().len()) >= 64 {
        FONTS.with(|c| {
            for (_, f) in c.borrow_mut().drain() {
                let _ = DeleteObject(HGDIOBJ(f.0));
            }
        });
    }
    let f = CreateFontW(
        -cell,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS,
        // 图标缓存要整块抠底贴到各种底色上，ClearType 的彩边会留在像素里。
        ANTIALIASED_QUALITY,
        0,
        PCWSTR(SEGOE.as_ptr()),
    );
    FONTS.with(|c| c.borrow_mut().insert((cell, weight), f));
    f
}

/// 一个字的墨迹：相对基线的上沿距离（正数往上）、墨迹高。
unsafe fn glyph(hdc: HDC, f: HFONT, ch: char) -> (i32, u32) {
    let old = SelectObject(hdc, HGDIOBJ(f.0));
    let mut gm = GLYPHMETRICS::default();
    let mat = MAT2 {
        eM11: FIXED { fract: 0, value: 1 },
        eM12: FIXED { fract: 0, value: 0 },
        eM21: FIXED { fract: 0, value: 0 },
        eM22: FIXED { fract: 0, value: 1 },
    };
    let r = GetGlyphOutlineW(hdc, ch as u32, GGO_METRICS, &mut gm, 0, None, &mat);
    SelectObject(hdc, old);
    if r == u32::MAX || gm.gmBlackBoxY == 0 {
        (0, 0)
    } else {
        (gm.gmptGlyphOrigin.y, gm.gmBlackBoxY)
    }
}

/// 一整串字的墨迹上下沿（相对基线，向上为正；下沿一般是负数）。
unsafe fn ink_box(hdc: HDC, f: HFONT, s: &str) -> Option<(i32, i32)> {
    let mut top = 0i32;
    let mut bot = i32::MAX;
    let mut any = false;
    for ch in s.chars() {
        let (oy, bh) = glyph(hdc, f, ch);
        if bh == 0 {
            continue;
        }
        any = true;
        top = top.max(oy);
        bot = bot.min(oy - bh as i32);
    }
    any.then_some((top, bot))
}

unsafe fn text_w(hdc: HDC, f: HFONT, s: &str) -> i32 {
    let old = SelectObject(hdc, HGDIOBJ(f.0));
    let w: Vec<u16> = s.encode_utf16().collect();
    let mut size = SIZE::default();
    let _ = GetTextExtentPoint32W(hdc, &w, &mut size);
    SelectObject(hdc, old);
    size.cx
}

/// 按基线居中写一行字。字号小到只有几个像素，位置只能用基线锁，不能用格顶。
unsafe fn put(hdc: HDC, f: HFONT, s: &str, x: i32, sz: i32, base: i32, ink: u32) {
    let old = SelectObject(hdc, HGDIOBJ(f.0));
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, cref(ink));
    let olda = SetTextAlign(hdc, TA_BASELINE | TA_LEFT);
    let w: Vec<u16> = s.encode_utf16().collect();
    let mut size = SIZE::default();
    let _ = GetTextExtentPoint32W(hdc, &w, &mut size);
    let _ = TextOutW(hdc, x + (sz - size.cx) / 2, base, &w);
    let _ = SetTextAlign(hdc, TEXT_ALIGN_OPTIONS(olda));
    SelectObject(hdc, old);
}
