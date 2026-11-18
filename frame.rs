//! 边框方案 C / D：把稿子里 `::after` 那一层的写法一条一条搬过来。
//!
//! 稿子（frame_styles_mock.html）的 ::after 只做四件事：
//!   C: box-shadow: 0 0 0 1px #0E1114 / inset 0 1px 0 #7C838B / inset 0 0 0 1px #3A3E44
//!   D: background: linear-gradient(白 .055 → 0 @18%) + box-shadow: inset 0 1px 0 rgba(255,255,255,.10)
//!
//! **三条阴影的 blur 全是 0** —— 这条决定了一切：没有模糊，box-shadow 就不是"软影"，
//! 而是"形状差集填一层纯色"。所以这里不缩图、不取样、不做高斯，只把每种阴影的**区域**
//! 用有符号距离写出来、逐像素算覆盖度，再按 CSS 的层序叠进一张预乘位图。
//!
//! 层序：CSS 里 box-shadow 列表的**第一个在最上层**，所以落笔顺序是把列表倒过来；
//! background 在所有 shadow 之下。于是：
//!   C 落笔序 = 内圈(#3A3E44) → 上缘(#7C838B) → 外描(#0E1114)
//!   D 落笔序 = 渐变 → 上缘(白 10%)
//! 这个顺序不能反：C 的顶边那 1px 是上缘线把内圈**完全盖掉**；反了就会亮线下面多一条暗边。
//!
//! 几何上四处和直觉不一样，都是量了浏览器真值才确认的（见 .workbuddy/memory 同日记录）：
//! 1. 外描 `spread 1px` 是把形状**长胖** 1px，圆角半径跟着 +1（20 → 21），
//!    不是"沿原弧往外平移"（那样四角对不上）。
//! 2. `inset 0 1px 0` 的区域是"形状 减 形状下移 1px"，在弧上是一片**月牙**：
//!    宽度从顶边 1px 沿弧衰减，颜色和压在下面的内圈按覆盖率混合，弧上不是纯 #7C838B。
//! 3. `inset 0 0 0 1px` 才是恒定 1px 的环，内圆角半径 = 半径 − 1。
//! 4. D 的渐变 18% 是**相对面板高度**：56px 高的条 → 10.08px，210px 高的右栏 → 37.8px。
//!
//! 缩放：CSS 里的长度都是**逻辑像素**，落到 GDI 上是物理像素。2x 屏上 `1px` 的带
//! 就是 2 物理像素整，`border-radius:20px` 就是 40，`18%` 的渐变是 20.16 物理像素。
//! 所以几何全部按 `k` 放大，但"像素中心 +0.5"和覆盖率阈值（±0.75、0.5−d）留在
//! **物理像素**口径 —— 它们描述的是光栅化网格，和缩放无关。这两件事混在一起写，
//! 1x 下看着全对，2x 下整圈带子就会细一半。
//!
//! 覆盖度的算法是这份实现唯一需要讲究的地方：
//! 直边上"0.5 − 有符号距离"就是精确面积（半平面被像素切出来的那块，宽度恰好是 0.5−d），
//! 但弧上不是 —— 弧在像素里是弯的，线性斜坡会系统性高估（顶到真值差 0.12，
//! 也就是 30/255，一眼能看出来的整片偏差）。所以弧上改成按面积点数；
//! 只有落在四个角方窗里、且离边界不足 1px 的像素才走这条路，直边仍然走解析式，
//! 一张边框烘一次（结果和内容无关，按宽高/圆角/方案缓存），代价可以忽略。

#![allow(unsafe_op_in_unsafe_fn)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, AlphaBlend, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP, HDC,
    HGDIOBJ, SelectObject,
};

/// 两套方案。C = 上亮下暗，D = 只留顶部柔光。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Style {
    C,
    D,
}

impl Style {
    /// 界面上的名字，也是注册表里存的那串。
    pub fn key(self) -> &'static str {
        match self {
            Style::C => "C",
            Style::D => "D",
        }
    }

    /// 认名字。空的、认不出来的都算没选（None）。
    pub fn from_key(s: &str) -> Option<Style> {
        match s.trim() {
            v if v.eq_ignore_ascii_case("c") => Some(Style::C),
            v if v.eq_ignore_ascii_case("d") => Some(Style::D),
            _ => None,
        }
    }
}

/// 现在穿哪套边框。**由皮肤键 `sf.frame` 定**：0 = 不画（板块只走自己的单边/发丝线），
/// 1 = C 上亮下暗，2 = D 顶部柔光。老皮肤不带这个键，缺省是 1，观感与原来那套 C 一致。
///
/// 以前这里是「外观 → 边框」一个独立菜单项，存在注册表 `frame` 里；那套已经删掉，
/// 边框不再有第二处来源。`glass.rs` 每画一块面板都问一次，读皮肤快照即可。
/// 皮肤的边框值 → 方案。0 = 不画，2 = D，其余（含老皮肤缺键的缺省 1）= C。
/// 抽成纯函数，单测不用碰全局的 `Visual`。
pub fn style_of(frame: i32) -> Option<Style> {
    match frame {
        0 => None,
        2 => Some(Style::D),
        _ => Some(Style::C),
    }
}

pub fn style() -> Option<Style> {
    style_of(crate::theme::visual().frame())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_is_none_and_missing_key_is_c() {
        assert_eq!(style_of(0), None, "sf.frame=0 时不该画装饰边框");
        assert_eq!(style_of(2), Some(Style::D));
        assert_eq!(style_of(1), Some(Style::C));
        // 老皮肤不带 `sf.frame`：缺省 1，观感仍是 C。
        assert_eq!(crate::theme::Visual::default().frame(), 1);
        assert_eq!(
            style_of(crate::theme::Visual::default().frame()),
            Some(Style::C)
        );
    }
}

/// 丢掉烘好的边框位图。方案、缩放变了都要走这趟：键里虽然带着方案和倍率，
/// 但那些旧图留着也只是占显存和 GDI 句柄。
pub fn clear() {
    FRAMES.with(|m| {
        let mut t = m.borrow_mut();
        for (_, v) in t.drain() {
            let _ = unsafe { DeleteObject(HGDIOBJ(v.bmp.0)) };
        }
    });
    TPLS.with(|m| {
        let mut t = m.borrow_mut();
        for (_, v) in t.drain() {
            let _ = unsafe { DeleteObject(HGDIOBJ(v.bmp.0)) };
        }
    });
}

// ── DPI 缩放 ──────────────────────────────────────────────────────────
//
// 一个值决定两件事：**这个 1px 有多粗**、**半径要不要再乘一次**。
// `radius` 进 `pane()` 时已经乘过 k 了（`glass::of(..., k)` 里 `rad(k)`），
// 只有 CSS 长度（1px 的带、spread、18%）要在这里补乘。所以别把 k 也乘给 `rad`。
//
// 存的是 f64 的位，线程间读写不需要锁：它一个窗口一个值，`relayout` 里随 DPI 改一次。
static SCALE: AtomicU64 = AtomicU64::new(0x3ff0_0000_0000_0000); // 1.0f64

/// 设当前 DPI 缩放（96dpi = 1.0）。窗口换到别的屏、`relayout` 时调。
pub fn set_scale(k: f64) {
    let k = if k.is_finite() && k > 0.0 { k } else { 1.0 };
    SCALE.store(k.to_bits(), Ordering::Relaxed);
}

/// 当前 DPI 缩放。
pub fn scale() -> f64 {
    let k = f64::from_bits(SCALE.load(Ordering::Relaxed));
    if k.is_finite() && k > 0.0 { k } else { 1.0 }
}

// ── 边线粗细 ──────────────────────────────────────────────────────────
//
// 稿子里 C 的三层和 D 的上缘线都是 `1px`，这里按 **2 倍** 画：外描 `0 0 0 2px`、
// 上缘 `inset 0 2px 0`、内圈 `inset 0 0 0 2px`。这一条只改粗细，
// **不动圆角** —— spread 长胖 2px 时半径自动跟着 +2，和 CSS 的语义一致，
// 所以别在外面再补一次半径，否则四个角会鼓出去。
//
// D 的渐变**不跟着变粗**：它是 background，没有宽度这个参数，18% 是相对高度的。
//
// 想回退成原样：`XSEE_FRAME_W=1`（只读一次，进程内等同常量）。
pub fn line_mul() -> f64 {
    static M: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *M.get_or_init(|| {
        let m = std::env::var("XSEE_FRAME_W")
            .ok()
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(2.0);
        if m.is_finite() && m > 0.0 { m } else { 1.0 }
    })
}

// ── C 的三层色（稿子里的字面值，不掺墙色）────────────────────────────
const C_OUT: u32 = 0x0e1114; // 外描 1px，落在面板外面
const C_TOP: u32 = 0x7c838b; // 上缘 1px
const C_RING: u32 = 0x3a3e44; // 内圈 1px

// ── D 的两层 ─────────────────────────────────────────────────────────
const D_TOP: f64 = 0.10; // inset 0 1px 0 rgba(255,255,255,.10)
const D_GRAD: f64 = 0.055; // 渐变首端 rgba(255,255,255,.055)
const D_STOP: f64 = 0.18; // 渐变的终点：18% 高度处

/// 圆角矩形。
#[derive(Clone, Copy)]
struct RR {
    l: f64,
    t: f64,
    r: f64,
    b: f64,
    rad: f64,
}

impl RR {
    fn new(r: &RECT, rad: f64) -> RR {
        RR {
            l: r.left as f64,
            t: r.top as f64,
            r: r.right as f64,
            b: r.bottom as f64,
            rad,
        }
    }

    /// 长胖 d：四边外扩，圆角半径同步 +d —— CSS 的 box-shadow spread 就是这个语义。
    fn grow(&self, d: f64) -> RR {
        RR {
            l: self.l - d,
            t: self.t - d,
            r: self.r + d,
            b: self.b + d,
            rad: self.rad + d,
        }
    }

    /// 内缩 d：inset 的 spread 走这条。
    fn shrink(&self, d: f64) -> RR {
        self.grow(-d)
    }

    /// 整体下移 dy：`inset 0 1px 0` 里那个"洞"就是它。
    fn down(&self, dy: f64) -> RR {
        RR {
            t: self.t + dy,
            b: self.b + dy,
            ..*self
        }
    }

    /// 有符号距离，负在里面、0 在边上。
    fn sd(&self, x: f64, y: f64) -> f64 {
        let hw = (self.r - self.l) * 0.5;
        let hh = (self.b - self.t) * 0.5;
        let rad = self.rad.min(hw).min(hh).max(0.0);
        let qx = (x - (self.l + hw)).abs() - (hw - rad);
        let qy = (y - (self.t + hh)).abs() - (hh - rad);
        let ox = qx.max(0.0);
        let oy = qy.max(0.0);
        (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - rad
    }

    /// 点是否落在四个角的方窗里 —— 只有这里边界是弧，才需要按面积点数。
    fn in_corner(&self, x: f64, y: f64) -> bool {
        let dx = (x - self.l).min(self.r - x);
        let dy = (y - self.t).min(self.b - y);
        dx < self.rad && dy < self.rad
    }
}

/// 一层要刷的区域：`A` 是整块形状，`Diff` 是 A 里减掉 B。
#[derive(Clone, Copy)]
enum Shape {
    Whole(RR),
    Diff(RR, RR),
}

impl Shape {
    fn sd(&self, x: f64, y: f64) -> f64 {
        match *self {
            Shape::Whole(a) => a.sd(x, y),
            Shape::Diff(a, b) => a.sd(x, y).max(-b.sd(x, y)),
        }
    }

    fn inside(&self, x: f64, y: f64) -> bool {
        self.sd(x, y) < 0.0
    }

    fn in_corner(&self, x: f64, y: f64) -> bool {
        match *self {
            Shape::Whole(a) => a.in_corner(x, y),
            Shape::Diff(a, b) => a.in_corner(x, y) || b.in_corner(x, y),
        }
    }

    /// 一个 1×1 像素（左上角 x0,y0）落在区域里的面积。
    fn cov(&self, x0: f64, y0: f64) -> f64 {
        let (cx, cy) = (x0 + 0.5, y0 + 0.5);
        let d = self.sd(cx, cy);
        // 离边界远过半个像素的对角余量：直接判满/判空（`0.5-|d|` 在 45° 只覆盖到 0.707）
        if d <= -0.75 {
            return 1.0;
        }
        if d >= 0.75 {
            return 0.0;
        }
        // 直边：像素被半平面切出来的那块面积，正好是 0.5 − d，精度是"数学上精确"
        if !self.in_corner(cx, cy) {
            return (0.5 - d).clamp(0.0, 1.0);
        }
        // 弧上：按面积点数。32×32 = 1024 格，量化误差 1/1024，
        // 折到 8bit 上是 0.25/255，取整后与解析面积同值。
        const N: i32 = 32;
        let step = 1.0 / N as f64;
        let mut hit = 0u32;
        for j in 0..N {
            let y = y0 + (j as f64 + 0.5) * step;
            for i in 0..N {
                let x = x0 + (i as f64 + 0.5) * step;
                if self.inside(x, y) {
                    hit += 1;
                }
            }
        }
        hit as f64 / (N * N) as f64
    }
}

/// 一层的浓度：常量，或者竖直渐变（D 的 background）。
#[derive(Clone, Copy)]
enum Tone {
    /// 0–1 的 rgba alpha，取整时**截断**。
    Solid(f64),
    /// 渐变。`a0` 是首端 alpha 的 **8bit 量化值**（0–255），不是 0–1 的浮点。
    ///
    /// 这一条是 2x 下才暴露出来的：浏览器先把 `0.055` 这个 alpha 量化成 8bit 的 14
    /// （`round(.055×255)`），再拿 14 去插值；本文件原来拿 14.025 去插值，1x 时
    /// 两者取整后处处同值，2x 时第 7 行落在 9.508 和 9.486 的边界两侧，
    /// 于是整条渐变在那一行错 1/255。所以插值必须从量化后的整数起算。
    Grad { top: f64, len: f64, a0: f64 },
}

impl Tone {
    /// 这一行那层自己的 alpha（0–255）。两条取整口径不一样，是量出来的：
    /// 阴影色（inset 那层）按 rgba() 直接截断 —— 0.10×255 = 25.5 存成 25；
    /// 渐变的每一档按四舍五入 —— 14×(1−t) 存成 13/12/11…。
    /// 弄反了 D 的顶行就会是 38 而不是 37。
    fn alpha8(&self, y: f64) -> u32 {
        match *self {
            Tone::Solid(a) => (a * 255.0) as u32,
            Tone::Grad { top, len, a0 } => {
                if len <= 0.0 {
                    return 0;
                }
                let t = ((y - top) / len).clamp(0.0, 1.0);
                (a0 * (1.0 - t)).round() as u32
            }
        }
    }
}

/// Skia 的 SkMulDiv255Round：`(a*b + 128) * 257 >> 16` 的整数等价式。
/// 预乘和 source-over 的舍入都得跟它对齐，差一点就是 ±1/255。
fn mul255(a: u32, b: u32) -> u32 {
    let t = a * b + 128;
    (t + (t >> 8)) >> 8
}

/// 预乘 source-over：`src over dst`，两边都是 0xAARRGGBB 的预乘值。
fn over(dst: u32, sr: u32, sg: u32, sb: u32, sa: u32) -> u32 {
    if sa == 0 {
        return dst;
    }
    let ia = 255 - sa;
    let ch = |s: u32, d: u32| (s + mul255(d & 0xff, ia)).min(255);
    let a = (sa + mul255(dst >> 24, ia)).min(255);
    (a << 24) | (ch(sr, (dst >> 16) & 0xff) << 16) | (ch(sg, (dst >> 8) & 0xff) << 8) | ch(sb, dst)
}

/// 把一层填进预乘缓冲。`ox/oy` 是缓冲左上角在坐标里的原点，
/// 像素中心 = ox + i + 0.5（和 Skia 取样口径一致，差半个像素就是整条线错位）。
fn fill(buf: &mut [u32], w: i32, h: i32, ox: f64, oy: f64, shape: &Shape, color: u32, tone: Tone) {
    let (cr, cg, cb) = ((color >> 16) & 0xff, (color >> 8) & 0xff, color & 0xff);
    for j in 0..h {
        let y0 = oy + j as f64;
        let la = tone.alpha8(y0 + 0.5);
        if la == 0 {
            continue;
        }
        for i in 0..w {
            let cov = shape.cov(ox + i as f64, y0);
            if cov <= 0.0 {
                continue;
            }
            let sa = (la as f64 * cov).round() as u32;
            if sa == 0 {
                continue;
            }
            let p = (j * w + i) as usize;
            buf[p] = over(buf[p], mul255(cr, sa), mul255(cg, sa), mul255(cb, sa), sa);
        }
    }
}

/// 一片画好的边框。只由宽高、圆角、方案决定，和面板内容无关，所以按这三样缓存。
struct Frame {
    bmp: HBITMAP,
    w: i32,
    h: i32,
    /// 面板左上角在这张位图里的位置：往外让出的那一圈外描有多宽。
    m: i32,
    /// DIB 的像素起始地址。九宫格重建时按行从模板里抄，不重新算 SDF。
    bits: *mut u32,
}

thread_local! {
    /// 键末尾那个 bool 是"要不要 D 顶上那道渐变"：列表那种整块滚动的大面子不要它，
    /// 其余面板要，两张位图不一样，不能共用一条缓存。
    static FRAMES: RefCell<HashMap<(i32, i32, i32, Style, i32, bool, u32), Frame>> = RefCell::new(HashMap::new());
    /// 九宫格模板：只存"两角 + 中间 1 列"，宽度变化时不必重算 SDF。
    /// 键是 (圆角, 方案, 倍率, 高度, 渐变) —— 面板宽度不在里面。
    static TPLS: RefCell<HashMap<(i32, Style, i32, i32, bool, u32), Tpl>> = RefCell::new(HashMap::new());
}

#[derive(Clone, Copy)]
struct Tpl {
    bmp: HBITMAP,
    bits: *mut u32,
    w: i32,
    h: i32,
    m: i32,
    /// 左侧（含外扩、圆角、边线）的宽度：从位图 x=0 到直边起点。
    cap: i32,
}

/// 取（或烘）一张九宫格模板。宽度固定成 `2cap+1`：左边 cap 是左侧角，
/// 中间 1 列是直边样本，右边 cap 是右侧角。边框沿长边方向是常数
/// （C 是纯色，D 的渐变只随 y 变），所以任意宽度都能从这里拼出来。
unsafe fn tpl(h: i32, rad: i32, st: Style, k: f64, grad: bool, edge: u32) -> Option<Tpl> {
    let line = k * line_mul();
    let m = line.ceil().max(1.0) as i32;
    let cap = m + rad + line.ceil() as i32 + 2;
    let key = (rad, st, (k * 1000.0).round() as i32, h, grad, edge);
    if let Some(t) = TPLS.with(|t| t.borrow().get(&key).copied()) {
        return Some(t);
    }
    let f = bake(cap * 2 + 1, h, rad, st, k, grad, edge)?;
    let t = Tpl {
        bmp: f.bmp,
        bits: f.bits,
        w: f.w,
        h: f.h,
        m: f.m,
        cap,
    };
    TPLS.with(|m| {
        let mut t2 = m.borrow_mut();
        if t2.len() > 24 {
            for (_, v) in t2.drain() {
                let _ = DeleteObject(HGDIOBJ(v.bmp.0));
            }
        }
        t2.insert(key, t);
    });
    Some(t)
}

/// 按目标宽度用模板拼一张完整的边框位图：左 cap 列原样抄、中间用那 1 列横铺、
/// 右 cap 列抄模板右侧。展开动画里宽度每帧都变，这一步只是行复制，不再跑 SDF。
unsafe fn stamp(
    w: i32,
    h: i32,
    rad: i32,
    st: Style,
    k: f64,
    grad: bool,
    edge: u32,
) -> Option<Frame> {
    let t = tpl(h, rad, st, k, grad, edge)?;
    let cap = t.cap;
    // 窄到两角都放不下就退回整块烘，免得拼出来两角重叠。
    if w < cap * 2 + 1 || t.h != h + t.m * 2 {
        return bake(w, h, rad, st, k, grad, edge);
    }
    let (ew, eh) = (w + t.m * 2, h + t.m * 2);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: ew,
            biHeight: -eh,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let mem = CreateCompatibleDC(None);
    let dib = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
    let _ = DeleteDC(mem);
    if bits.is_null() {
        let _ = DeleteObject(HGDIOBJ(dib.0));
        return None;
    }
    let dst = bits as *mut u32;
    let (tw, cap_u, ew_u) = (t.w, cap as usize, ew as usize);
    for y in 0..eh as usize {
        let s = y * tw as usize;
        let d = y * ew_u;
        // 左侧角
        std::ptr::copy_nonoverlapping(t.bits.add(s), dst.add(d), cap_u);
        // 中间直边：模板中间那一列横铺
        let mid = *t.bits.add(s + cap_u);
        for x in cap_u..(ew_u - cap_u) {
            *dst.add(d + x) = mid;
        }
        // 右侧角
        std::ptr::copy_nonoverlapping(
            t.bits.add(s + (tw as usize - cap_u)),
            dst.add(d + (ew_u - cap_u)),
            cap_u,
        );
    }
    Some(Frame {
        bmp: dib,
        w: ew,
        h: eh,
        m: t.m,
        bits: dst,
    })
}

/// 画边框。坐标口径和 `glass::pane()` 一样（面板矩形 + 圆角半径，都是物理像素），
/// 外描那 1 CSS px 由本函数自己往框外让，调用方不用管。
pub unsafe fn paint(hdc: HDC, r: &RECT, rad: i32, st: Style) {
    paint_ex(hdc, r, rad, st, true, C_OUT)
}

/// 同一条边，外圈那 1px 用调用方给的颜色（皮肤 `sf.hair` / `Pal::edge`）。
/// 内圈与上缘两层的几何、色阶不变。
pub unsafe fn paint_edge(hdc: HDC, r: &RECT, rad: i32, st: Style, edge: u32) {
    paint_ex(hdc, r, rad, st, true, edge)
}

/// 同一条边，但**不要 D 顶上那道渐变**。
///
/// 列表是"整块都在滚动"的大面子：D 的渐变按面板高 18% 往下铺，九百像素高的列表就是
/// 一百六十像素的一层浅色薄纱，盖在最上面一行卡片上；卡片从它底下滚过去，看着就是
/// 一层浅色蒙版压在列表顶上（他 2026-11-02 连报四次，最后说"这个渐变直接删掉"）。
/// 其余面板照旧走 `paint`，只把这一块换成不带渐变的版本。
pub unsafe fn paint_flat(hdc: HDC, r: &RECT, rad: i32, st: Style) {
    paint_ex(hdc, r, rad, st, false, C_OUT)
}

/// [`paint_flat`] 的取色版：外圈 1px 用调用方给的那一支。
pub unsafe fn paint_flat_edge(hdc: HDC, r: &RECT, rad: i32, st: Style, edge: u32) {
    paint_ex(hdc, r, rad, st, false, edge)
}

unsafe fn paint_ex(hdc: HDC, r: &RECT, rad: i32, st: Style, grad_on: bool, edge: u32) {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w < 4 || h < 4 {
        return;
    }
    let rad = rad.clamp(1, w.min(h) / 2);
    let k = scale();
    let key = (w, h, rad, st, (k * 1000.0).round() as i32, grad_on, edge);
    let hit = FRAMES.with(|m| m.borrow().get(&key).map(|f| (f.bmp, f.w, f.h, f.m)));
    let (bmp, bw, bh, m) = match hit {
        Some(t) => t,
        None => match stamp(w, h, rad, st, k, grad_on, edge) {
            Some(f) => {
                let t = (f.bmp, f.w, f.h, f.m);
                FRAMES.with(|m| {
                    let mut t = m.borrow_mut();
                    if t.len() > 24 {
                        for (_, v) in t.drain() {
                            let _ = DeleteObject(HGDIOBJ(v.bmp.0));
                        }
                    }
                    t.insert(key, f);
                });
                t
            }
            None => return,
        },
    };
    // 位图比面板大一圈（外描落在框外），贴回去时左上各让 m。
    let src = CreateCompatibleDC(Some(hdc));
    let old = SelectObject(src, HGDIOBJ(bmp.0));
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    // 只贴四条边带，不整块 AlphaBlend：位图中间那一片是全透明的，整块贴等于把
    // 面板面积（列表那块一次两百万像素，约 10 MB 读写）白白搬一遍。
    // 分成上/下、左/右四条带之后，搬的量降到框周长 × 带宽，像素结果完全一样
    // （AlphaBlend 每个像素独立，切成互不重叠的矩形再拼起来和一次贴等价）。
    let line = (k * line_mul()).ceil() as i32;
    // D 的渐变按面板高度的 18% 往下铺，比圆角深得多（400px 高的面板就是 72px）。
    // 顶带必须整段盖住它：原来上下都按圆角深度切，渐变在带底以下就被丢了，
    // 会在带底留下一道 alpha 10 → 0 的横向硬边。
    let grad = if st == Style::D && grad_on {
        (h as f64 * D_STOP).ceil() as i32
    } else {
        0
    };
    let cap_bot = (m + rad + line + 2).min(bh);
    let cap_top = (m + grad + line + 2).max(cap_bot).min(bh);
    let side = (m + line + 2).min(bw / 2);
    let x0 = r.left - m;
    let y0 = r.top - m;
    // 上、下两条整宽（要罩住两个圆角）
    let _ = AlphaBlend(hdc, x0, y0, bw, cap_top, src, 0, 0, bw, cap_top, bf);
    let _ = AlphaBlend(
        hdc,
        x0,
        y0 + bh - cap_bot,
        bw,
        cap_bot,
        src,
        0,
        bh - cap_bot,
        bw,
        cap_bot,
        bf,
    );
    // 左、右两条只补中间那段，别和上下两条重叠（重叠会叠两次，弧上就发黑）
    let mid = bh - cap_top - cap_bot;
    if mid > 0 {
        let _ = AlphaBlend(
            hdc,
            x0,
            y0 + cap_top,
            side,
            mid,
            src,
            0,
            cap_top,
            side,
            mid,
            bf,
        );
        let _ = AlphaBlend(
            hdc,
            x0 + bw - side,
            y0 + cap_top,
            side,
            mid,
            src,
            bw - side,
            cap_top,
            side,
            mid,
            bf,
        );
    }
    SelectObject(src, old);
    let _ = DeleteDC(src);
}

/// 烘一张 (w+2m)×(h+2m) 的预乘位图：面板矩形外扩外描的宽度，正好装下那一圈。
unsafe fn bake(
    w: i32,
    h: i32,
    rad: i32,
    st: Style,
    k: f64,
    grad: bool,
    edge: u32,
) -> Option<Frame> {
    // 外描占 `1px × 倍率` 那么多物理像素，缓冲往外让 ceil 个整像素（1.25x + ×2 = 2.5 → 让 3）。
    let line = k * line_mul();
    let m = line.ceil().max(1.0) as i32;
    let (ew, eh) = (w + m * 2, h + m * 2);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: ew,
            biHeight: -eh,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let mem = CreateCompatibleDC(None);
    let Ok(dib) = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
        let _ = DeleteDC(mem);
        return None;
    };
    let _ = DeleteDC(mem);
    if bits.is_null() {
        let _ = DeleteObject(HGDIOBJ(dib.0));
        return None;
    }
    std::ptr::write_bytes(bits as *mut u8, 0, (ew * eh * 4) as usize);
    let buf = std::slice::from_raw_parts_mut(bits as *mut u32, (ew * eh) as usize);

    // 缓冲左上角对应"面板左上角再往外 m"，所以面板矩形整体 +m 后再画。
    let body = RECT {
        left: m,
        top: m,
        right: w + m,
        bottom: h + m,
    };
    let shape = RR::new(&body, rad as f64);

    match st {
        Style::C => {
            // 三层都按倍率加粗：2px 时就是 0 0 0 2px / inset 0 2px 0 / inset 0 0 0 2px
            // inset 0 0 0 2px #3A3E44 —— 恒定环，内圆角 = rad−2k
            let ring = Shape::Diff(shape, shape.shrink(line));
            fill(buf, ew, eh, 0.0, 0.0, &ring, C_RING, Tone::Solid(1.0));
            // inset 0 2px 0 #7C838B —— 形状 减 下移 2px，弧上是月牙
            let top = Shape::Diff(shape, shape.down(line));
            fill(buf, ew, eh, 0.0, 0.0, &top, C_TOP, Tone::Solid(1.0));
            // 0 0 0 2px —— 长胖 2px 的那圈减掉本体。颜色取调用方给的那一支（皮肤
            // `sf.hair` / `Pal::edge`），不再钉死近黑。
            let out = Shape::Diff(shape.grow(line), shape);
            fill(buf, ew, eh, 0.0, 0.0, &out, edge, Tone::Solid(1.0));
        }
        Style::D => {
            // background: linear-gradient(白 .055 → 0 @18%)，铺满整个 border-box。
            // 18% 是相对**高度**的，物理高度已经是逻辑高度的 k 倍，所以这里不再乘 k。
            //
            // `grad == false` 是给列表那种整块滚动的面板用的：渐变按面板高的 18% 铺，
            // 九百像素高的列表就是一百六十像素的一层浅色薄纱，压在最上面几行卡片上，
            // 滚动时看着就是"一层浅色渐变蒙版盖着"（他 2026-11-02 连报四次）。
            if grad {
                let len = h as f64 * D_STOP;
                fill(
                    buf,
                    ew,
                    eh,
                    0.0,
                    0.0,
                    &Shape::Whole(shape),
                    0xffffff,
                    Tone::Grad {
                        top: body.top as f64,
                        len,
                        a0: (D_GRAD * 255.0).round(),
                    },
                );
            }
            // inset 0 1px 0 rgba(255,255,255,.10) —— 也按倍率加粗，和 C 一样是 2px。
            let top = Shape::Diff(shape, shape.down(line));
            fill(buf, ew, eh, 0.0, 0.0, &top, 0xffffff, Tone::Solid(D_TOP));
        }
    }
    Some(Frame {
        bmp: dib,
        w: ew,
        h: eh,
        m,
        bits: bits as *mut u32,
    })
}
