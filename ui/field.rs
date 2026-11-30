//! 输入框的唯一入口：创建、摆位、外框落笔。
//!
//! 全软件只有这一处创建原生 `EDIT`（设计稿 §4.8）。原生框保留系统的输入法、光标、
//! 选区手感，但**不挂 `WS_BORDER`**：那圈边由父窗按同一套圆角/描边自己画，原生框
//! 往里缩到圆弧以内，四角才不会被它的直角压出来。
//!
//! 底色只有一个来源：`WM_CTLCOLOREDIT` 问 [`ctlcolor`] 要一支按皮肤算出的**实色刷**。
//! 原生子窗口不能真透明，所以这一层不做半透明——视觉上的层次靠外框和底色差一档。
//!
//! 字和光标必须落在框的正中间：原生单行框把整行钉在客户区顶上，框比字行高就整体
//! 偏上，所以这里统一用「多行框 + 排版矩形」把行高那一档摆回中线（见 [`set_line_band`]）。

#![allow(unsafe_op_in_unsafe_fn)]

use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};

use windows::Win32::Foundation::{HGLOBAL, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, GetDC, GetTextMetricsW, HDC, HFONT, HGDIOBJ, ReleaseDC,
    SelectObject, SetBkColor, SetTextColor, TEXTMETRICW,
};
use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::UI::Controls::{EM_SETLIMITTEXT, EM_SETMARGINS, EM_SETRECTNP};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, EC_LEFTMARGIN, EC_RIGHTMARGIN, ES_AUTOHSCROLL, ES_CENTER, ES_MULTILINE,
    ES_NUMBER, ES_RIGHT, GetClientRect, GetParent, HMENU, PostMessageW, SWP_NOACTIVATE,
    SWP_NOZORDER, SendMessageW, SetWindowPos, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CHAR, WM_GETFONT,
    WM_KEYDOWN, WM_PASTE, WM_SETFONT, WM_SIZE, WS_CHILD, WS_TABSTOP, WS_VISIBLE,
};
use windows::core::HSTRING;

use crate::theme::{self, Skin};
use crate::ui::control::{Role, State, Variant};
use crate::ui::paint_gdi;
use crate::ui::palette::{BorderRole, SkinRoles, Surface};
use crate::ui::tokens::{FIELD_H, Space, Tokens};

/// 输入框 / 目录框 / 数字框同高（设计像素，落笔前乘缩放）。
pub const H: i32 = FIELD_H;

/// 输入框底色：深色字段底掺一点灰（`ink_dim`），从卡片底里浮出一点（他 2026-11-27：
/// 目录框的颜色和背景融一起了）。原生 EDIT 的 `WM_CTLCOLOREDIT` 与自绘外框共用这一支，
/// 内外才不会有色差。灰取皮肤的次文档，随皮肤走；0.12 是「一点点」的量，要更明显调这里。
fn field_face(skin: &Skin) -> u32 {
    theme::mix(skin.surface(Surface::Field), skin.ink_dim, 0.12)
}

/// 一格子窗要的输入参数。`text` 只在创建时用一次，之后内容归原生框自己。
#[derive(Clone, Copy, Debug)]
pub struct FieldSpec<'a> {
    /// 控件 id，进 `WM_COMMAND` 的低位
    pub id: usize,
    pub text: &'a str,
    /// 数字框：只收数字、右对齐
    pub numeric: bool,
    /// 最多几个字；0 = 系统默认
    pub max_len: usize,
    /// 原地改名在格子档里居中排，其余一律左对齐
    pub center: bool,
}

/// 外框内缩：`EDIT` 就嵌这一层。
pub fn inner_rect(r: RECT, px: i32) -> RECT {
    RECT {
        left: r.left + px,
        top: r.top + px,
        right: r.right - px,
        bottom: r.bottom - px,
    }
}

/// 原生直角框要往里缩多少才不压到外框的圆弧：角点 (d,d) 落在半径 r 的弧里，
/// 得 `d ≥ r·(1 − 1/√2) ≈ 0.293r`，再加 1 像素边线。
///
/// 公开是为了让宿主与离屏探针按同一份数画"原生 EDIT 盖上去之后"的样子，
/// 不许另抄一份算式——抄出来的那份一旦和圆角令牌脱钩，四角就又冒直角。
pub fn inset_for(k: f64, h: i32) -> i32 {
    let rad = Tokens::new(k).radius(h);
    ((rad as f64 * 0.293).ceil() as i32).max(1) + 1
}

/// 字与框左边那一档内距。全软件只此一处；`place` 把它交给原生框，
/// 自绘外壳量字时读同一个值。
pub fn text_margin(k: f64) -> i32 {
    Tokens::new(k).space(Space::Sm)
}

/// 建一格外框并**立刻摆进去**。宿主只给外框矩形和缩放：创建、内缩、左内距
/// 都在这一个函数里完成，不会出现"建出来忘了摆、直角压掉圆角"的那条路。
pub unsafe fn open(
    parent: HWND,
    rect: RECT,
    k: f64,
    spec: &FieldSpec,
    font: windows::Win32::Graphics::Gdi::HFONT,
) -> Option<HWND> {
    let ed = make(parent, rect, spec, font, true)?;
    place(ed, rect, k);
    Some(ed)
}

/// 同 [`open`]，但建出来**先不露面**（不带 `WS_VISIBLE`）。给"壳还没画上屏"
/// 的场合用：原生子窗一出生就可见的话，系统会先把它画出来，而父窗那一帧
/// 还在 WM_PAINT 队列里排队——对话框打开瞬间就先冒出一条框（2026-11-10
/// 报的"移动到/复制到先画路径栏那条黑色"）。调用方在父窗画完壳之后
/// `ShowWindow` 露面，`place_pick_edits` / `place_edit` 的"没可见就 Show"分支就是那个出口。
pub unsafe fn open_hidden(
    parent: HWND,
    rect: RECT,
    k: f64,
    spec: &FieldSpec,
    font: windows::Win32::Graphics::Gdi::HFONT,
) -> Option<HWND> {
    let ed = make(parent, rect, spec, font, false)?;
    place(ed, rect, k);
    Some(ed)
}

/// 已经是内框的场合（搜索胶囊自己让开了放大镜）：只摆位、给内距，不再缩圆弧。
pub unsafe fn open_inner(
    parent: HWND,
    inner: RECT,
    k: f64,
    spec: &FieldSpec,
    font: windows::Win32::Graphics::Gdi::HFONT,
) -> Option<HWND> {
    let ed = make(parent, inner, spec, font, true)?;
    set_pos(ed, inner);
    set_text_margin(ed, k);
    set_line_band(ed, k);
    Some(ed)
}

/// 全仓库唯一创建 `EDIT` 的地方。失败返回 `None`，调用方按原来的"这一格没建成"处理。
unsafe fn make(
    parent: HWND,
    rect: RECT,
    spec: &FieldSpec,
    font: windows::Win32::Graphics::Gdi::HFONT,
    visible: bool,
) -> Option<HWND> {
    // ES_MULTILINE 只为让排版矩形管用（单行框不理 EM_SETRECT）；换行进不了这一格——
    // 回车在 edit_proc 里一律交给父窗，粘贴也先抹掉换行。横向跟随照旧靠 ES_AUTOHSCROLL。
    let mut style = WS_CHILD | WS_TABSTOP;
    if visible {
        style |= WS_VISIBLE;
    }
    style |= WINDOW_STYLE((ES_MULTILINE | ES_AUTOHSCROLL) as u32);
    if spec.center {
        style |= WINDOW_STYLE(ES_CENTER as u32);
    }
    if spec.numeric {
        style |= WINDOW_STYLE((ES_NUMBER | ES_RIGHT) as u32);
    }
    let menu = if spec.id == 0 {
        None
    } else {
        Some(HMENU(spec.id as isize as *mut core::ffi::c_void))
    };
    let htxt = HSTRING::from(spec.text);
    let cls = wide("EDIT");
    let ed = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        windows::core::PCWSTR(cls.as_ptr()),
        &htxt,
        style,
        rect.left,
        rect.top,
        (rect.right - rect.left).max(1),
        (rect.bottom - rect.top).max(1),
        Some(parent),
        menu,
        None,
        None,
    )
    .ok()?;
    let _ = windows::Win32::UI::WindowsAndMessaging::SendMessageW(
        ed,
        WM_SETFONT,
        Some(WPARAM(font.0 as usize)),
        Some(LPARAM(1)),
    );
    if spec.max_len > 0 {
        let _ = windows::Win32::UI::WindowsAndMessaging::SendMessageW(
            ed,
            EM_SETLIMITTEXT,
            Some(WPARAM(spec.max_len)),
            Some(LPARAM(0)),
        );
    }
    let _ = SetWindowSubclass(ed, Some(edit_proc), 1, 0);
    Some(ed)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// 原生框摆位：外框矩形 `rect` 往里缩到圆弧以内。
pub unsafe fn place(ed: HWND, rect: RECT, k: f64) {
    let d = inset_for(k, rect.bottom - rect.top);
    set_pos(ed, inner_rect(rect, d));
    set_text_margin(ed, k);
    set_line_band(ed, k);
}

/// 摆在卡片名字带上的那一档：带子本身只有一行字高，上下各缩一整份圆弧内距
/// 会把字行压扁。名字带的顶边是直的（圆的只有卡片下缘两个角），所以只缩左右
/// 和底边——底角缩进圆弧以内，顶边贴着带走，行高也留得住。
pub unsafe fn place_band(ed: HWND, rect: RECT, k: f64) {
    let d = inset_for(k, rect.bottom - rect.top);
    set_pos(
        ed,
        RECT {
            left: rect.left + d,
            top: rect.top,
            right: rect.right - d,
            bottom: rect.bottom - d,
        },
    );
    set_text_margin(ed, k);
    set_line_band(ed, k);
}

/// 摆到已经算好的内框上。
unsafe fn set_pos(ed: HWND, r: RECT) {
    let _ = SetWindowPos(
        ed,
        None,
        r.left,
        r.top,
        (r.right - r.left).max(1),
        (r.bottom - r.top).max(1),
        SWP_NOZORDER | SWP_NOACTIVATE,
    );
}

/// 左右内边距：字不贴边，也和自绘件同一档。
unsafe fn set_text_margin(ed: HWND, k: f64) {
    let m = text_margin(k);
    let _ = windows::Win32::UI::WindowsAndMessaging::SendMessageW(
        ed,
        EM_SETMARGINS,
        Some(WPARAM((EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize)),
        Some(LPARAM(((m & 0xffff) | ((m & 0xffff) << 16)) as isize)),
    );
}

/// 排版矩形的左内距。换字体那一下宿主只发 `WM_SETFONT`、不重摆位（换肤、改字号都走
/// 那条路），行高跟着变了就得按同一档内距重铺一次，全软件一个缩放，一个数够用。
static BAND_MARGIN: AtomicIsize = AtomicIsize::new(0);
/// 最近一帧画到的输入框底色 / 字色（见 `remember`）。初值取浅底黑字，
/// 任何一次真实绘制都会立刻覆盖它。
static FIELD_BG: AtomicU32 = AtomicU32::new(0xFFFFFF);
static FIELD_FG: AtomicU32 = AtomicU32::new(0x000000);

/// 这一格字体整行有多高——原生光标就是这个高度，量它得用框自己那支字。
unsafe fn line_height(ed: HWND) -> i32 {
    let font = HFONT(SendMessageW(ed, WM_GETFONT, None, None).0 as *mut core::ffi::c_void);
    if font.0.is_null() {
        return 0;
    }
    let hdc = GetDC(Some(ed));
    let old = SelectObject(hdc, HGDIOBJ(font.0));
    let mut tm = TEXTMETRICW::default();
    let ok = GetTextMetricsW(hdc, &mut tm).as_bool();
    SelectObject(hdc, old);
    let _ = ReleaseDC(Some(ed), hdc);
    if ok { tm.tmHeight as i32 } else { 0 }
}

/// 按当前字体把「行高那一档」铺回客户区的正中间。
///
/// 原生单行框把整行钉在客户区顶上，框比字行高时字和光标一起偏上；`EM_SETRECT` 只在
/// 多行框上管用（这就是 [`make`] 挂 `ES_MULTILINE` 的唯一理由），于是行高上下各留一半，
/// 光标正好落在框的中线上。窗口尺寸一点没动：底色仍铺满整格，整格都点得着。
unsafe fn apply_band(ed: HWND, m: i32) {
    let mut rc = RECT::default();
    if GetClientRect(ed, &mut rc).is_err() {
        return;
    }
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w <= 0 || h <= 0 {
        return;
    }
    let line = line_height(ed).clamp(1, h);
    let pad = (h - line) / 2;
    let left = m.clamp(0, w / 2);
    let band = RECT {
        left,
        top: pad,
        right: (w - left).max(left + 1),
        bottom: pad + line,
    };
    let _ = SendMessageW(
        ed,
        EM_SETRECTNP,
        Some(WPARAM(0)),
        Some(LPARAM(&band as *const RECT as isize)),
    );
}

/// 摆位那一轮用的排版矩形：内距取全场同一档，并记给换字体那一轮。
unsafe fn set_line_band(ed: HWND, k: f64) {
    let m = text_margin(k);
    BAND_MARGIN.store(m as isize, Ordering::Relaxed);
    apply_band(ed, m);
}

/// 只画外框：底、1px 边、圆角、焦点环。原生框坐在里面。
pub unsafe fn paint(hdc: HDC, tk: &Tokens, skin: &Skin, rect: &RECT, st: &State) {
    let h = rect.bottom - rect.top;
    let mut spec = paint_gdi::resolve(
        Role::Input,
        Variant::Plain,
        st,
        skin,
        tk,
        h,
        skin.surface(Surface::Pane),
    );
    // 悬停换的是描边那一档（设计稿 .in:hover 是 `--ctlEdge` 的加深档），
    // 底仍旧是字段底——输入框不该像按钮那样整块泛光。
    if st.hover && !st.pressed && !st.disabled {
        spec.border = Some((skin.border(BorderRole::ControlHot), 1));
    }
    if !st.hover && !st.pressed && !st.disabled && !st.focus {
        spec.border = Some((skin.border(BorderRole::Control), 1));
    }
    // 底用掺了一点灰的字段底，和原生 EDIT 的 `WM_CTLCOLOREDIT` 同一支（见 field_face）。
    spec.bg = Some(field_face(skin));
    paint_gdi::paint(
        hdc,
        rect,
        &spec,
        None,
        windows::Win32::Graphics::Gdi::HFONT::default(),
    );
}

/// `WM_CTLCOLOREDIT` 的唯一实现：返回按皮肤算出的实色刷。
///
/// 刷子是 GDI 对象，每次消息新建一个会漏；这里按颜色缓存一支，换皮肤时颜色变了再换。
pub unsafe fn ctlcolor(hdc: HDC, skin: &Skin) -> isize {
    remember(skin);
    ctlcolor_cached(hdc)
}

/// 宿主指定底色/字色的那一支：改名框直接坐在卡片名字带上时，底色必须等于那条
/// 带的主题色实底、字走「主题色上的字」，不能退回输入框那一档。
pub unsafe fn ctlcolor_with(hdc: HDC, bg: u32, fg: u32) -> isize {
    paint_ctlcolor(hdc, bg, fg)
}

/// 把这一帧的输入框配色记下来。
///
/// 原生框在 `ShowWindow` 里会**同步**回发 `WM_CTLCOLOREDIT`，而那一刻宿主正攥着
/// `app()` 锁在绘制（见 host 的 `render_into`）；如果在消息处理里再去 lock 一把
/// 非可重入的 Mutex，就是同一线程自己等自己，界面线程永久钉死。
/// 绘制路径先 `remember`，重入那一记只读这份原子缓存，不回宿主取皮肤。
pub fn remember(skin: &Skin) {
    FIELD_BG.store(field_face(skin), Ordering::Relaxed);
    FIELD_FG.store(
        skin.text(crate::ui::palette::TextRole::Primary),
        Ordering::Relaxed,
    );
}

/// 绘制中途重入的那一记：不碰宿主状态，用最近一帧记下的皮肤色。
pub unsafe fn ctlcolor_cached(hdc: HDC) -> isize {
    paint_ctlcolor(
        hdc,
        FIELD_BG.load(Ordering::Relaxed),
        FIELD_FG.load(Ordering::Relaxed),
    )
}

unsafe fn paint_ctlcolor(hdc: HDC, c: u32, fg: u32) -> isize {
    static COLOR: AtomicU32 = AtomicU32::new(u32::MAX);
    static BRUSH: AtomicIsize = AtomicIsize::new(0);
    let mut h = BRUSH.load(Ordering::Relaxed);
    if COLOR.load(Ordering::Relaxed) != c || h == 0 {
        let old = h;
        let b = CreateSolidBrush(theme::cref(c));
        h = b.0 as isize;
        BRUSH.store(h, Ordering::Relaxed);
        COLOR.store(c, Ordering::Relaxed);
        if old != 0 {
            let _ = DeleteObject(HGDIOBJ(old as *mut core::ffi::c_void));
        }
    }
    SetTextColor(hdc, theme::cref(fg));
    SetBkColor(hdc, theme::cref(c));
    h
}

/// 剪贴板上那串文本；没有文本（比如刚复制的是文件）回 `None`。
unsafe fn clipboard_text() -> Option<String> {
    if OpenClipboard(None).is_err() {
        return None;
    }
    let mut out = None;
    if let Ok(h) = GetClipboardData(CF_UNICODETEXT.0 as u32) {
        let mem = HGLOBAL(h.0);
        let p = GlobalLock(mem) as *const u16;
        if !p.is_null() {
            let mut v: Vec<u16> = Vec::new();
            for i in 0..32768 {
                let c = *p.add(i);
                if c == 0 {
                    break;
                }
                v.push(c);
            }
            out = Some(String::from_utf16_lossy(&v));
            let _ = GlobalUnlock(mem);
        }
    }
    let _ = CloseClipboard();
    out
}

/// 回车 / ESC 转给父窗口。原生框只负责把这两个键交给上层的"提交 / 取消"。
unsafe extern "system" fn edit_proc(
    h: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    if msg == WM_SETFONT {
        let r = DefSubclassProc(h, msg, wp, lp);
        // 换字体后行高变了，光标那一条得重新铺回中线。
        apply_band(h, BAND_MARGIN.load(Ordering::Relaxed) as i32);
        return r;
    }
    if msg == WM_SIZE {
        let r = DefSubclassProc(h, msg, wp, lp);
        // 多行框一改尺寸就把排版矩形重铺回客户区顶上（EM_SETRECT 的既定行为），
        // 字和光标跟着一起偏上——搜索胶囊摊开那 0.16s 每一帧都在 SetWindowPos。
        // 尺寸落定后按同一档内距把行高那一条再铺回中线，EM_SETRECTNP 不重画不闪。
        apply_band(h, BAND_MARGIN.load(Ordering::Relaxed) as i32);
        return r;
    }
    if msg == WM_PASTE {
        // 这一格永远只该有一行：多行框会把剪贴板里的换行真当第二行吃进去，
        // 那样光标会跑到看不见的那一行上。只有带换行的那份走逐字输入（数字过滤、
        // 限长仍由控件自己管），其余一律交给默认粘贴。
        if let Some(t) = clipboard_text() {
            if t.contains(['\r', '\n']) {
                for c in t.chars().filter(|c| *c != '\r' && *c != '\n') {
                    let _ = SendMessageW(h, WM_CHAR, Some(WPARAM(c as usize)), Some(LPARAM(0)));
                }
                return LRESULT(0);
            }
        }
    }
    if msg == WM_KEYDOWN {
        let vk = wp.0 as u32;
        if vk == 0x0D || vk == 0x1B {
            if let Ok(p) = GetParent(h) {
                let _ = PostMessageW(Some(p), WM_KEYDOWN, wp, lp);
            }
            return LRESULT(0);
        }
    } else if msg == WM_CHAR && matches!(wp.0, 0x0D | 0x1B) {
        // TranslateMessage 会为同一次按键补一条 WM_CHAR。这里必须吞掉、绝不能再转：
        // 上一轮 WM_KEYDOWN 已经让父窗把框收掉并开始查找，再来一条就会落到网格的
        // Enter 分支——旧选中的图片被打开、或者对话框被确定两次（顶条搜索就是这么
        // 变成"有结果却打开 G 盘根目录的图"的）。
        return LRESULT(0);
    }
    DefSubclassProc(h, msg, wp, lp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_is_one_px_inside_field_height() {
        let r = RECT {
            left: 0,
            top: 0,
            right: 140,
            bottom: H,
        };
        let inner = inner_rect(r, 1);
        assert_eq!(inner.left, 1);
        assert_eq!(inner.top, 1);
        assert_eq!(inner.right, 139);
        assert_eq!(inner.bottom, H - 1);
    }

    #[test]
    fn height_constant_is_28() {
        assert_eq!(H, 28);
    }

    #[test]
    fn inset_keeps_the_edit_inside_the_arc() {
        // 三档 DPI 都要落进圆弧：原生直角框的四角不压出父窗画的圆角。
        for k in [1.0, 1.25, 1.5] {
            let h = Tokens::new(k).field_h();
            let rad = Tokens::new(k).radius(h);
            let d = inset_for(k, h);
            assert!(d >= 1, "内缩至少 1 像素");
            // 角点 (d, d) 必须在半径 rad 的圆内：d ≥ rad·(1 − 1/√2)。
            let need = rad as f64 * (1.0 - 1.0 / std::f64::consts::SQRT_2);
            assert!(
                d as f64 >= need,
                "k={k} h={h} rad={rad}：内缩 {d} 小于圆弧需要的 {need:.2}"
            );
        }
    }

    #[test]
    fn text_margin_is_the_same_for_every_host_and_scale() {
        for k in [1.0, 1.25, 1.5] {
            let h = Tokens::new(k).field_h();
            let d = inset_for(k, h);
            let m = text_margin(k);
            assert_eq!(m, Tokens::new(k).space(Space::Sm), "k={k}");
            assert!(m >= d, "k={k}：左内距 {m} 比圆弧内缩 {d} 还小");
            // 同一个外框矩形，宿主无论是转换弹窗、批量页还是改名框，内框都只由
            // (矩形, 缩放) 决定，结果必须一模一样。
            let outer = RECT {
                left: 10,
                top: 10,
                right: 430,
                bottom: 10 + h,
            };
            let inner = inner_rect(outer, d);
            assert_eq!(inner.left - outer.left, d);
            assert_eq!(outer.right - inner.right, d);
            assert_eq!(inner.top - outer.top, d);
            assert_eq!(outer.bottom - inner.bottom, d);
            assert_eq!(inner.bottom - inner.top, h - 2 * d);
        }
        // 转换窗「目标文件夹」那一格：1.25 下 28 设计像素 → 35 物理，内缩 5
        // （圆弧需要 3.81，四角落在圆内还留 1.7 像素余量）。
        let h = Tokens::new(1.25).field_h();
        assert_eq!(h, 35);
        assert_eq!(inset_for(1.25, h), 5);
    }
}
