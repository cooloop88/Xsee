//! 控件族的唯一实现：滑条 / 勾选框 / 单选圈 / 按钮 / 页签 / 滚动条 / 数值框。
//!
//! 定案（2026-11-04）：以转换窗 / 对话框那一套为准——凡已走 [`paint_gdi::resolve`]
//! 角色取色的，就是基准；面板侧、editor 侧自挑色的旧实现全部收敛到这里。
//!
//! 规矩：
//! 1. 几何只在 `*_rect` 这一组纯函数里算，三档 DPI 都由 [`Tokens`] 等比放大；
//! 2. 颜色只问 [`crate::ui::palette`] 的角色方法，宿主不再传色；
//! 3. 圆角一律 `Tokens::radius`，落笔一律走抗锯齿的 `glass::card` / `fill_round`；
//! 4. 宿主只传矩形、状态与值；命中表的登记仍由宿主按自己的表做（P1 未完）。

#![allow(unsafe_op_in_unsafe_fn)]

use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DeleteDC,
    DeleteObject, DIB_RGB_COLORS, DrawTextW, DT_CENTER, DT_END_ELLIPSIS, DT_NOPREFIX,
    DT_SINGLELINE, DT_TOP, DT_VCENTER, GdiFlush, HDC, HFONT, HGDIOBJ, SelectObject, SetBkMode,
    SetTextColor, TRANSPARENT,
};

use crate::glass;
use crate::theme::Skin;
use crate::ui::control::{Role, State, Ui, Variant};
use crate::ui::list::Check3;
use crate::ui::paint_gdi::{self, PaintSpec};
use crate::ui::palette::{
    AccentRole, BorderRole, SkinRoles, StateRole, Surface, TextRole, icon_ink,
};
use crate::ui::tokens::{Space, Tokens};

/// kit 内部的小实心条（徽章下划线、Info 左缘竖条这类 1-2px 的落笔）。
unsafe fn bar_fill(hdc: HDC, r: RECT, c: u32) {
    crate::glass::fill_round(hdc, &r, 0, 0, c, 255);
}

// ───────────────────────────── 滑条 ─────────────────────────────

/// 轨道厚度：6 设计像素。对话框与面板同一档，不再各写 3 / 6。
pub fn slider_track(tk: &Tokens, r: RECT) -> RECT {
    let h = tk.px(crate::theme::visual().slider_track() as f64);
    let mid = (r.top + r.bottom) / 2;
    RECT {
        left: r.left,
        top: mid - h / 2,
        right: r.right,
        bottom: mid - h / 2 + h,
    }
}

/// 滑块头：轨道上下各让 5 设计像素，左右各 3——所有宿主同一枚胶囊头。
pub fn slider_thumb(tk: &Tokens, track: RECT, frac: f64) -> RECT {
    let f = frac.clamp(0.0, 1.0);
    let x = track.left + 1 + (((track.right - track.left - 2).max(0)) as f64 * f) as i32;
    let hw = tk.px(crate::theme::visual().slider_thumb() as f64).max(2);
    let pad = tk.px(5.0);
    RECT {
        left: x - hw,
        top: track.top - pad,
        right: x + hw,
        bottom: track.bottom + pad,
    }
}

pub fn slider_frac(v: f64, lo: f64, hi: f64) -> f64 {
    ((v - lo) / (hi - lo).max(1e-6)).clamp(0.0, 1.0)
}

/// 一枚滑条：底轨 + 走过的那一截 + 头。宿主自己画数值文字、自己登记命中。
/// 悬停态交给 [`slider_st`]；这里保留无悬停信息的旧入口（对话框等宿主）。
pub unsafe fn slider(hdc: HDC, tk: &Tokens, skin: &Skin, r: RECT, v: f64, lo: f64, hi: f64) {
    slider_st(hdc, tk, skin, r, v, lo, hi, None, false)
}

/// 一枚滑条（2026-11-23 提亮稿）：3px 细轨、走过段取主题色压淡档、
/// 双极量（lo<0<hi）从中点向两边铺、实心圆头取主墨；指针压在行上时整条
/// 换主题色。`hot` 由宿主传——滑条本体不知道指针，悬停反馈只能宿主给。
/// `def` = 默认值刻度（ART Adjuster 滑轨上的那道竖刻线，图5 的两种形式之一）；
/// None = 不画。
pub unsafe fn slider_st(
    hdc: HDC,
    tk: &Tokens,
    skin: &Skin,
    r: RECT,
    v: f64,
    lo: f64,
    hi: f64,
    def: Option<f64>,
    hot: bool,
) {
    let track = slider_track(tk, r);
    if track.right <= track.left || track.bottom <= track.top {
        return;
    }
    let rad = tk.radius(track.bottom - track.top);
    // 底轨：发丝边那一档（与分隔线同族），不铺底色。
    glass::card(
        hdc,
        &track,
        rad,
        skin.border(BorderRole::Hair),
        skin.border(BorderRole::Hair),
        0,
    );
    let frac = slider_frac(v, lo, hi);
    let tw = track.right - track.left;
    // 默认位刻度：高出轨道上下各 2 设计像素的 1px 竖线（ART 的 Adjuster 滑轨
    // 在默认值处有一道刻线，一眼能看出"拧回默认"的位置）。
    if let Some(d) = def {
        let df = slider_frac(d, lo, hi);
        let x = track.left + 1 + (((tw - 2).max(0)) as f64 * df) as i32;
        let tick = RECT {
            left: x,
            top: track.top - tk.px(2.0),
            right: x + 1,
            bottom: track.bottom + tk.px(2.0),
        };
        glass::fill_round(hdc, &tick, 0, 0, skin.text(TextRole::Secondary), 255);
    }
    // 走过段：常态主题色压淡一档（比次级字灰亮得多，深皮下一眼看出填充），
    // 悬停跳主题色本体。双极量以中点为原点向两边铺。
    let acc = skin.accent(AccentRole::Base);
    let fill = if hot {
        acc
    } else {
        crate::theme::mix(acc, skin.surface(Surface::Field), 0.20)
    };
    let bipolar = lo < 0.0 && hi > 0.0;
    let (fl, fr) = if bipolar {
        let c = (track.left + track.right) / 2;
        let x = track.left + 1 + (((tw - 2).max(0)) as f64 * frac) as i32;
        (c.min(x), c.max(x))
    } else {
        (track.left + 1, track.left + 1 + ((tw - 2).max(0) as f64 * frac) as i32)
    };
    if fr > fl {
        let frct = RECT {
            left: fl,
            top: track.top + 1,
            right: fr,
            bottom: track.bottom - 1,
        };
        glass::fill_round(
            hdc,
            &frct,
            tk.radius(frct.bottom - frct.top),
            tk.radius(frct.bottom - frct.top),
            fill,
            255,
        );
    }
    let head = slider_thumb(tk, track, frac);
    // 头：实心圆头，主墨那一档；悬停整条换主题色时头跟着换。
    let head_ink = if hot {
        skin.accent(AccentRole::Base)
    } else {
        skin.text(TextRole::Primary)
    };
    let hrad = tk.radius(head.bottom - head.top);
    glass::card(hdc, &head, hrad, head_ink, head_ink, 0);
}

// ───────────────────────────── 勾选 / 单选 ─────────────────────────────

/// 勾选行：方框贴行首，文字跟在后面。整行命中，方框只决定落笔位置。
pub unsafe fn checkbox(
    hdc: HDC,
    ui: &mut Ui,
    id: usize,
    tk: &Tokens,
    skin: &Skin,
    r: RECT,
    st: State,
    mark: Check3,
    label: &str,
    font: HFONT,
) {
    let d = crate::ui::list::check_size(tk);
    let top = (r.top + r.bottom - d) / 2;
    let b = RECT {
        left: r.left,
        top,
        right: r.left + d,
        bottom: top + d,
    };
    crate::ui::list::draw_checkbox_at(hdc, ui, id, tk, skin, b, r, st, mark);
    if !label.is_empty() && b.right < r.right {
        let tr = RECT {
            left: b.right + tk.space(Space::Sm),
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        };
        paint_gdi::text(
            hdc,
            &tr,
            label,
            skin.text(TextRole::Primary),
            font,
            windows::Win32::Graphics::Gdi::DT_LEFT
                | windows::Win32::Graphics::Gdi::DT_SINGLELINE
                | windows::Win32::Graphics::Gdi::DT_VCENTER,
        );
    }
}

/// 单选圈外框：13 设计像素的正圆，垂直居中。
pub fn radio_box(tk: &Tokens, r: RECT) -> RECT {
    let d = crate::ui::list::check_size(tk);
    let top = (r.top + r.bottom - d) / 2;
    RECT {
        left: r.left,
        top,
        right: r.left + d,
        bottom: top + d,
    }
}

pub unsafe fn radio(
    hdc: HDC,
    tk: &Tokens,
    skin: &Skin,
    r: RECT,
    st: State,
    on: bool,
    label: &str,
    font: HFONT,
) {
    let b = radio_box(tk, r);
    let rad = (b.bottom - b.top) / 2;
    let edge = if on || st.hover {
        skin.accent(AccentRole::Base)
    } else {
        skin.border(BorderRole::Hair)
    };
    glass::card(hdc, &b, rad, skin.surface(Surface::Field), edge, 0);
    if on {
        let p = tk.px(3.0);
        let dot = RECT {
            left: b.left + p,
            top: b.top + p,
            right: b.right - p,
            bottom: b.bottom - p,
        };
        glass::card(
            hdc,
            &dot,
            (dot.bottom - dot.top) / 2,
            skin.accent(AccentRole::Base),
            skin.accent(AccentRole::Base),
            0,
        );
    }
    if !label.is_empty() && b.right < r.right {
        let tr = RECT {
            left: b.right + tk.space(Space::Sm),
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        };
        paint_gdi::text(
            hdc,
            &tr,
            label,
            skin.text(TextRole::Primary),
            font,
            windows::Win32::Graphics::Gdi::DT_LEFT
                | windows::Win32::Graphics::Gdi::DT_SINGLELINE
                | windows::Win32::Graphics::Gdi::DT_VCENTER,
        );
    }
}

// ───────────────────────────── 按钮 ─────────────────────────────

/// 动作按钮的画区：槽内垂直居中，高度恒为 [`Tokens::ctrl_h`]。
///
/// 宿主只给"这一颗该占的横向位置和行高"，高度不再由调用点自己写：
/// 与输入框、下拉框同一档，改皮肤里的控件高度时整排一起长。
pub fn button_rect(tk: &Tokens, slot: RECT) -> RECT {
    let h = tk.ctrl_h();
    let cy = (slot.top + slot.bottom) / 2;
    RECT {
        left: slot.left,
        top: cy - h / 2,
        right: slot.right,
        bottom: cy - h / 2 + h,
    }
}

/// 全软件动作按钮的**唯一入口**：画区、三态、落笔一次给全。
///
/// 高度、两侧内衬、圆角、描边、底/悬停/按下/禁用取色、字号与字色全部在这里决定：
/// 几何走 [`button_rect`] + `resolve`，颜色只问 `Role::Button`，宿主不再传高度、变体或色值。
/// 返回画区与状态，宿主的命中表照旧自己登记（各窗表的登记顺序不一样）。
///
/// 只有一种外观（2026-11-07 定：没有主/次两档）：主题色底 + 该底上的反色字，
/// 悬停提亮一档、按下加深一档、禁用回中性灰，全部由 `resolve` 派生。
pub unsafe fn action_button(
    hdc: HDC,
    tk: &Tokens,
    skin: &Skin,
    slot: RECT,
    label: &str,
    enabled: bool,
    font: HFONT,
    on: u32,
    pt: (i32, i32),
) -> (RECT, State, Variant) {
    let r = button_rect(tk, slot);
    let variant = Variant::Plain;
    let st = State {
        hover: enabled && pt.0 >= r.left && pt.0 < r.right && pt.1 >= r.top && pt.1 < r.bottom,
        disabled: !enabled,
        ..State::default()
    };
    let spec = paint_gdi::resolve(Role::Button, variant, &st, skin, tk, r.bottom - r.top, on);
    paint_gdi::paint(hdc, &r, &spec, Some(label), font);
    (r, st, variant)
}

// ───────────────────────────── 页签 ─────────────────────────────

/// 页签底：常态透明、悬停深主题色、选中主题色本体——与 `resolve` 的 `Role::Tab` 同一份。
/// 返回的 `spec.text` 供宿主画标签字用。
pub unsafe fn tab(hdc: HDC, tk: &Tokens, skin: &Skin, r: RECT, st: State, on: u32) -> PaintSpec {
    let spec = paint_gdi::resolve(
        Role::Tab,
        Variant::Plain,
        &st,
        skin,
        tk,
        r.bottom - r.top,
        on,
    );
    paint_gdi::paint(hdc, &r, &spec, None, HFONT::default());
    spec
}

/// 页签条下缘那条通长横线的取色（与主页右栏 `rule_ink` 同一支算式）：
/// 底是"面按当前浓淡压到地面"的那支（`glass::surf_flat`），线取比底对比够的
/// 那一档，不够就往主墨掺到够为止。
pub fn tabs_rule_ink(skin: &Skin) -> u32 {
    let p = crate::glass::pal(skin);
    let base = if crate::frame::style().is_none() {
        skin.line
    } else {
        p.ink2
    };
    let bg = crate::glass::surf_flat(skin, true);
    const MIN: f64 = 1.5;
    if crate::theme::contrast(base, bg) >= MIN {
        return base;
    }
    let ink = skin.ink;
    (1..=12)
        .map(|n| crate::theme::mix(base, ink, n as f64 / 12.0))
        .find(|c| crate::theme::contrast(*c, bg) >= MIN)
        .unwrap_or(ink)
}

/// 0..3 档的格子几何（browse 同式等分）：宿主登记命中与 [`tabs_style`] 内部
/// 共用这一套算式。4 档的格子走 [`tab_strip_cells`]。`tab_tm` = 块底到条底
/// 线的上边距（browse 同名语义，宿主传）。
pub fn tabs_style_cells(
    tk: &Tokens,
    r: RECT,
    n: usize,
    style: i32,
    pad: i32,
    gap: i32,
    min_w: i32,
    tab_tm: i32,
) -> Vec<RECT> {
    let mut cells = Vec::new();
    if r.right <= r.left || r.bottom <= r.top || n == 0 {
        return cells;
    }
    let inner_l = r.left + pad;
    let inner_r = r.right - pad;
    if inner_r <= inner_l {
        return cells;
    }
    // 1/2 档留缝比皮肤给的略宽（块与块之间至少 4/5 设计像素），3 档无缝。
    let style_gap = match style {
        1 => gap.max(tk.px(4.0)),
        2 => gap.max(tk.px(5.0)),
        _ => gap,
    };
    let inset = if style == 3 { 0 } else { tk.px(1.0) };
    let lh = tk.px(1.0).max(1); // 条底横线厚度
    let avail = (inner_r - inner_l - style_gap * (n as i32 - 1)).max(min_w);
    let base = (avail / n as i32).max(min_w);
    let rem = (avail - base * n as i32).max(0);
    let mut l = inner_l;
    for i in 0..n {
        let tw = (base + i32::from(i < rem as usize))
            .max(min_w)
            .min((inner_r - l).max(0));
        if tw <= 0 {
            break;
        }
        cells.push(RECT {
            left: l,
            top: (r.top + inset).min(r.bottom - 1),
            right: l + tw,
            bottom: if style == 3 {
                (r.bottom - inset).max(r.top + 1)
            } else {
                (r.bottom - lh - tab_tm.max(inset)).max(r.top + 1)
            },
        });
        l += tw + style_gap;
    }
    cells
}

/// 量一支字在 `DT_TOP` 格顶下真正落墨的上下行（和主页 `probe_tab_ink` 同一套）。
/// GDI 的墨迹不从格顶起算、也不等于 `tmAscent`：同一支字换个字号比例还变，
/// 只能离屏白底画一遍逐行扫。建不出离屏面/扫不到墨迹返回 `(0, 0)`，
/// 绘制侧退回 `DT_VCENTER` 的老办法。
unsafe fn probe_ink_band(font: HFONT) -> (i32, i32) {
    const W: i32 = 64;
    const H: i32 = 48;
    if font.is_invalid() {
        return (0, 0);
    }
    let mem = CreateCompatibleDC(None);
    if mem.is_invalid() {
        return (0, 0);
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: W,
            biHeight: -H, // 顶向下，扫行时 y 和屏幕同向
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let Ok(dib) = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
        let _ = DeleteDC(mem);
        return (0, 0);
    };
    if bits.is_null() {
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteDC(mem);
        return (0, 0);
    }
    // 白底（BGRA 顶向下），字画黑，逐行找有墨的像素。
    let px = bits as *mut u32;
    for i in 0..(W * H) {
        *px.add(i as usize) = 0xffff_ffff;
    }
    let old = SelectObject(mem, HGDIOBJ(dib.0));
    SelectObject(mem, HGDIOBJ(font.0));
    let _ = SetTextColor(mem, COLORREF(0));
    let _ = SetBkMode(mem, TRANSPARENT);
    let mut u: Vec<u16> = "预览".encode_utf16().collect();
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: W,
        bottom: H,
    };
    let _ = DrawTextW(
        mem,
        &mut u,
        &mut rc,
        DT_TOP | DT_SINGLELINE | DT_CENTER | DT_NOPREFIX,
    );
    let _ = GdiFlush();
    let (mut top, mut bot) = (i32::MAX, i32::MIN);
    for y in 0..H {
        let row = (bits as *const u8).add((y * W * 4) as usize);
        for x in 0..W {
            let p = row.add((x * 4) as usize);
            let lum = *p as u16 + *p.add(1) as u16 + *p.add(2) as u16;
            if lum < 720 {
                top = top.min(y);
                bot = bot.max(y);
            }
        }
    }
    let _ = SelectObject(mem, old);
    let _ = DeleteObject(HGDIOBJ(dib.0));
    let _ = DeleteDC(mem);
    if bot < top {
        (0, 0)
    } else {
        (top, bot)
    }
}

/// 墨迹带相对 `DT_TOP` 格顶为 `(ia, ib)`，把它在 `cell` 里上下居中。
/// `DT_VCENTER` 按 em box 居中，CJK 字看着偏上——这里直接按实测墨迹摆。
/// 量不到墨迹时原样退回 `cell`，让绘制侧走 `DT_VCENTER`。
fn ink_center_rect(cell: &RECT, ink: (i32, i32)) -> RECT {
    let (ia, ib) = ink;
    if ib <= ia {
        return *cell;
    }
    let band = ib - ia + 1;
    let h = (cell.bottom - cell.top).max(band);
    let top = cell.top + (h - band) / 2 - ia;
    RECT {
        left: cell.left,
        top,
        right: cell.right,
        bottom: top + ib + 1, // 底多留一行，免得最下一行墨迹被裁
    }
}

/// 右栏页签条的唯一实现：按皮肤 `sf.tab_style` 的五档画。主页右栏与编辑窗
/// 共用这一份——**尺寸可以不一样（宿主给矩形、字号随宿主），形式必须一样**。
///
/// * `r` 条矩形；`labels` 打开的页（顺序即格子序）；`active` 选中格下标；
///   `hot` 悬停格下标（`usize::MAX` = 无）；`down` 左键是否按下（按压字下沉）。
/// * 槽位参数取 `L.slots.right.item.tabs.*`（物理像素）：`pad`/`gap`/`min_w`/
///   `in_r`（下划线左右内距）/`barh`（下划线厚度），`tab_tm` 为块底到条底线的
///   上边距（browse 同名语义：上下等距）。
/// * 样式：0 = 干净版式（透明字 + 选中主墨 + 底缘 2px 主题色线）；1 = 主题色
///   实底块；2 = 与栏同色浮卡 + 1px 细边；3 = 无底、竖细线分隔 + 主题色字；
///   4 = field 内衬容器 + 中性 seg 选中块（2026-11-21 版式稿）。
/// 0..3 档条底画通长横线（压在页签底色之上），4 档容器自带边框不另画线。
/// 返回每枚格子的矩形，宿主按格登记命中。
#[allow(clippy::too_many_arguments)]
pub unsafe fn tabs_style(
    hdc: HDC,
    tk: &Tokens,
    skin: &Skin,
    r: RECT,
    labels: &[&str],
    active: usize,
    hot: usize,
    down: bool,
    font: HFONT,
    font_b: HFONT,
    style: i32,
    pad: i32,
    gap: i32,
    min_w: i32,
    in_r: i32,
    barh: i32,
    tab_tm: i32,
) -> Vec<RECT> {
    let style = style.clamp(0, 4);
    if style == 4 {
        return tab_strip(hdc, tk, skin, r, labels, active, hot, font, 0);
    }
    let mut cells = tabs_style_cells(tk, r, labels.len(), style, pad, gap, min_w, tab_tm);
    if cells.len() != labels.len() {
        cells.clear();
        return cells;
    }
    // 墨迹带一帧量一次：常态/粗体各一支字，不必每枚页签重扫离屏面。
    let band_normal = probe_ink_band(font);
    let band_bold = probe_ink_band(font_b);
    let lh = tk.px(1.0).max(1); // 条底横线厚度
    for (i, label) in labels.iter().enumerate() {
        let cell = cells[i];
        let on = i == active;
        let is_hot = i == hot;
        let press = is_hot && down;
        let rad = tk.radius((cell.bottom - cell.top).max(1));
        // 0..3 档的块/线/分隔：
        match style {
            0 => {
                // 干净版式：选中底缘压一条主题色线（左右各让 in_r），不铺底。
                if on {
                    let uh = barh.max(1);
                    let ul = RECT {
                        left: cell.left + in_r,
                        top: cell.bottom - uh,
                        right: (cell.right - in_r).max(cell.left + in_r + 1),
                        bottom: cell.bottom,
                    };
                    bar_fill(hdc, ul, skin.accent(AccentRole::Base));
                }
            }
            1 => {
                if on || press {
                    let bg = if on {
                        if press {
                            skin.accent(AccentRole::Deep)
                        } else {
                            skin.state_bg(StateRole::Selected, skin.pane_head)
                        }
                    } else {
                        skin.state_bg(StateRole::Pressed, skin.pane_head)
                    };
                    glass::fill_round(hdc, &cell, rad, rad, bg, 255);
                }
            }
            2 => {
                if on || press {
                    let bg = if on {
                        skin.pane_head
                    } else {
                        skin.state_bg(StateRole::Pressed, skin.pane_head)
                    };
                    glass::fill_round(hdc, &cell, rad, rad, bg, 255);
                    glass::ring(
                        hdc,
                        &cell,
                        rad,
                        if press {
                            skin.border(BorderRole::ControlHot)
                        } else {
                            skin.border(BorderRole::Control)
                        },
                    );
                }
            }
            3 => {}
            _ => {}
        }
        // 字色（与 browse 的四档一一对应）：
        let ink = match style {
            0 => {
                if on {
                    skin.ink
                } else if is_hot {
                    skin.accent(AccentRole::Base)
                } else {
                    skin.text(TextRole::Faint)
                }
            }
            1 => {
                if on {
                    let bg = skin.state_bg(StateRole::Selected, skin.pane_head);
                    skin.ink_on(bg)
                } else if is_hot || press {
                    skin.accent(AccentRole::Base)
                } else {
                    skin.text(TextRole::Secondary)
                }
            }
            2 => {
                if on {
                    skin.text(TextRole::Primary)
                } else if is_hot || press {
                    skin.accent(AccentRole::Base)
                } else {
                    skin.text(TextRole::Secondary)
                }
            }
            _ => {
                if on || is_hot || press {
                    skin.accent(AccentRole::Base)
                } else {
                    skin.text(TextRole::Faint)
                }
            }
        };
        // 按压字下沉 1px（browse 同款）；选中用粗档字（四档一律，不加粗换强调的
        // 只有底/线本身）。
        let f = if on { font_b } else { font };
        // 按实测墨迹带居中，别用 DT_VCENTER 按 em box 居中（CJK 字会偏上）。
        // 量不到墨迹时 ink_center_rect 原样退回 cell，flags 也退回 DT_VCENTER。
        let band = if on { band_bold } else { band_normal };
        let centered = band.1 > band.0;
        let mut td = ink_center_rect(&cell, band);
        if press {
            td.top += tk.px(1.0);
            td.bottom += tk.px(1.0);
        }
        let flags = DT_CENTER
            | DT_SINGLELINE
            | DT_END_ELLIPSIS
            | if centered { DT_TOP } else { DT_VCENTER };
        paint_gdi::text(hdc, &td, label, ink, f, flags);
        // 3 档的竖分隔线压在字后画：本格与下一格之间一条 1px。
        if style == 3 && i + 1 < labels.len() {
            bar_fill(
                hdc,
                RECT {
                    left: cell.right,
                    top: cell.top + tk.px(4.0),
                    right: cell.right + 1,
                    bottom: cell.bottom - tk.px(4.0),
                },
                skin.border(BorderRole::Hair),
            );
        }
    }
    // 条底通长横线最后画：0..3 档都画，压在页签底色与下划线之上，无断口。
    bar_fill(
        hdc,
        RECT {
            left: r.left,
            top: r.bottom - lh,
            right: r.right,
            bottom: r.bottom,
        },
        tabs_rule_ink(skin),
    );
    cells
}

/// 页签条（4 档容器版式）的格子几何：宿主登记命中与 [`tab_strip`] 内部共用
/// 这一套算式，两边永远不会漂开。
pub fn tab_strip_cells(tk: &Tokens, r: RECT, n: usize) -> Vec<RECT> {
    let mut cells = Vec::new();
    if r.right <= r.left || r.bottom <= r.top || n == 0 {
        return cells;
    }
    let ir = RECT {
        left: r.left + 1,
        top: r.top + 1,
        right: r.right - 1,
        bottom: r.bottom - 1,
    };
    let pad = tk.px(3.0);
    let cw = ((ir.right - ir.left - pad * 2) as i32).max(1) / n as i32;
    for i in 0..n {
        cells.push(RECT {
            left: ir.left + pad + cw * i as i32,
            top: ir.top + pad,
            right: if i + 1 == n {
                ir.right - pad
            } else {
                ir.left + pad + cw * (i as i32 + 1)
            },
            bottom: ir.bottom - pad,
        });
    }
    cells
}

/// 页签条（2026-11-21 右栏版式稿的 4 档）：一块 field 内衬容器（控件边描边、
/// 圆角随高度）+ 等分文字页签。选中 = 中性 seg 底（往 field 掺一档，不是主题色
/// 实底——主题色实底留给按钮/分段那一族）+ 主墨字；悬停 = 悬停雾 + 主墨字；
/// 常态 = 次级字。`tabs_style` 的 4 档委托到这里。
pub unsafe fn tab_strip(
    hdc: HDC,
    tk: &Tokens,
    skin: &Skin,
    r: RECT,
    labels: &[&str],
    active: usize,
    hot: usize,
    font: HFONT,
    on: u32,
) -> Vec<RECT> {
    let _ = on;
    let mut cells = Vec::new();
    if r.right <= r.left || r.bottom <= r.top || labels.is_empty() {
        return cells;
    }
    // 容器：field 面 + 控件边，圆角随条高推（面板圆角的 5 折那一档观感）。
    let rad = tk.radius(r.bottom - r.top).max(tk.px(4.0));
    glass::card(
        hdc,
        &r,
        rad,
        skin.border(BorderRole::Control),
        skin.border(BorderRole::Control),
        0,
    );
    let field = skin.surface(Surface::Field);
    let ir = RECT {
        left: r.left + 1,
        top: r.top + 1,
        right: r.right - 1,
        bottom: r.bottom - 1,
    };
    glass::fill_round(hdc, &ir, rad, rad, field, 255);
    cells = tab_strip_cells(tk, r, labels.len());
    let band = probe_ink_band(font);
    let centered = band.1 > band.0;
    for (i, label) in labels.iter().enumerate() {
        let cl = cells[i];
        let on_tab = i == active;
        let hot_tab = i == hot && !on_tab;
        if on_tab {
            let seg = skin.tint_on(field, 0.32);
            let cr = tk.radius(cl.bottom - cl.top);
            glass::fill_round(hdc, &cl, cr, cr, seg, 255);
        } else if hot_tab {
            let fog = skin.state_bg(StateRole::Hover, field);
            let cr = tk.radius(cl.bottom - cl.top);
            glass::fill_round(hdc, &cl, cr, cr, fog, 255);
        }
        let ink = if on_tab || hot_tab {
            skin.text(TextRole::Primary)
        } else {
            skin.text(TextRole::Secondary)
        };
        let td = ink_center_rect(&cl, band);
        let flags = DT_CENTER
            | DT_SINGLELINE
            | DT_END_ELLIPSIS
            | if centered { DT_TOP } else { DT_VCENTER };
        paint_gdi::text(hdc, &td, label, ink, font, flags);
    }
    cells
}

/// 手风琴卡头（2026-11-21 右栏版式稿）：图标尺寸走 `Tokens::icon()`（皮肤 g.icon，
/// 与底坞/菜单/树同一档）+ 标题 + 右端箭头。
/// 展开态 = 皮肤系统的**选中面**（底走 `state_bg(Selected)`，字/图标取该底上的
/// 反差墨，2026-11-21 他拍板「底变主题色、文字也要变色」）；悬停 = 悬停雾。
/// 改动徽章 = 选中纱底 + 主题色字。全部取色问角色；返回内容区顶 y。
pub unsafe fn accordion_header(
    hdc: HDC,
    tk: &Tokens,
    skin: &Skin,
    r: RECT,
    icon: &str,
    // 当前图标主题里按语义名取到的那一枚；有就画它（跟主题换），没有才退回手画的 `icon`。
    icon_glyph: Option<&crate::glyphs::Glyph>,
    // 图标落点（x, y, 边长）：悬停放大由宿主的 iconzoom::hook 算好传入，
    // 与底坞图标同一套互动（放大 + 头顶名字）。
    icon_at: (i32, i32, i32),
    title: &str,
    badge: Option<i32>,
    open: bool,
    hot: bool,
    font: HFONT,
    font_b: HFONT,
    on: u32,
    // 卡头电源开关（ART 卡头形式 ⏻，编辑窗工具卡）：Some((x, y, 边长, 开着))。
    // 占最左一格，开着=主题色、关着=暗墨；工具图标跟在它后面，标题再右挪一格。
    power: Option<(i32, i32, i32, bool)>,
) -> i32 {
    if r.right <= r.left || r.bottom <= r.top {
        return r.top;
    }
    // 卡头的面：透明，悬停铺悬停雾（落在卡底上）。展开态不再另铺底——区分靠
    // 标题染色 + 下划线 + 箭头转向 + 下方凹陷的控件区，不靠色块（稿子定案）。
    // 展开态 = 皮肤系统的**选中面**（他 2026-11-21 拍板：底变主题色、字也变色，
    // 全走角色——`state_bg(Selected)` 在皮肤写了 `sel_bg` 时用皮肤那支，没写就是
    // 主题色本体；字/图标取该底上对比大的那一支）。悬停仍是悬停雾。
    let sel_bg = skin.state_bg(StateRole::Selected, on);
    if open {
        let rr = tk.radius(r.bottom - r.top);
        glass::fill_round(hdc, &r, rr, rr, sel_bg, 255);
    } else if hot {
        let fog = skin.state_bg(StateRole::Hover, skin.surface(Surface::Field));
        let cr = tk.radius(r.bottom - r.top);
        glass::fill_round(hdc, &r, cr, cr, fog, 255);
    } else {
        // 收起态也铺一档很轻的掺色：整页没有卡框之后（他 2026-11-27 撤掉描边），
        // 卡头不铺底就和页面底同色，四个标题浮在空里、看不出是一张卡
        // （他 2026-11-27 报「卡头收起来的时候颜色和背景同色了，要掺点颜色」）。
        // 走皮肤唯一那一支掺色基准的 6%（深底掺白、浅底掺黑），换皮肤自动跟；
        // 悬停雾是 `hover_mix`（22%），比这一档重得多，悬停反馈不会被吃掉。
        let rr = tk.radius(r.bottom - r.top);
        glass::fill_round(hdc, &r, rr, rr, skin.tint_on(on, 0.06), 255);
    }
    let pad = tk.px(10.0);
    // 图标尺寸统一走皮肤图标档（g.icon），不再写死 15；标题起点按**静态**这一档排，
    // 不跟悬停放大走（icon_at 只对图标本身生效，标题不能跟着抖）。
    let isz = tk.icon();
    // 图标/标题/箭头同一支三态入口（`icon_ink`，全软件唯一着色口径）：
    // 常态主墨、悬停一律转主题色、展开态=选中实底上的反差墨——底坞和左栏
    // 就是这一套（他 2026-11-21：卡头图标和文字的互动跟下栏/左栏统一）。
    // 垫的底按实际压着的那块走：展开态压选中面，其余压卡面。
    let face = if open { sel_bg } else { on };
    let fill = if open {
        crate::ui::control::Fill::Selected
    } else if hot {
        crate::ui::control::Fill::Hover
    } else {
        crate::ui::control::Fill::Normal
    };
    let ink3 = icon_ink(skin, fill, face);
    // 图标可整体缺席（编辑窗卡头 2026-11-22 起只留 ⏻ 和标题）：icon 空串且
    // 没有主题字形就不画，标题起点也跟着改（见下面 tx 的分档）。
    let has_icon = !icon.is_empty() || icon_glyph.is_some();
    if has_icon {
        if let Some(g) = icon_glyph {
            crate::glyphs::paint(hdc, g, icon_at.0, icon_at.1, icon_at.2, ink3, sel_bg);
        } else {
            crate::glyphs::stroke_svg(
                hdc,
                icon_at.0,
                icon_at.1,
                icon_at.2 as f64 / 24.0,
                ink3,
                1.8,
                icon,
            );
        }
    }
    // 电源开关画在最左一格；有它时工具图标由调用方右挪，标题也右挪一格。
    if let Some((px_, py_, psz, pon)) = power {
        // 开着：收起卡头（暗底）走主题色，展开卡头（主题色底）走反差墨——
        // 色融色会隐形；关着一律压到半隐，和工具图标拉开一档。
        let tink = if pon {
            if open { ink3 } else { skin.accent(crate::ui::palette::AccentRole::Base) }
        } else {
            crate::theme::mix(face, ink3, 0.35)
        };
        // ⏻：主题写了 `ui-power` 就用主题那枚（paint 走 AA 瓷砖），没有才手画
        // 竖线 + 缺口圆环。手画那支原来 stroke_svg 直画屏幕 DC——GDI 折线无
        // 抗锯齿、斜弧一步一台阶，就是他报的锯齿。改走 aa_draw 4× 超采样瓷砖，
        // 和底坞/工具条其他图标同一支工艺。key 用固定常数免得和底坞的 code 撞。
        if let Some(g) = crate::glyphs::icon_named("ui-power") {
            crate::glyphs::paint(hdc, g, px_, py_, psz, tink, 0);
        } else if !crate::glyphs::aa_draw(hdc, 0xA11CE, px_, py_, psz, tink, |dc, u, gray| {
            crate::glyphs::stroke_svg(dc, 0, 0, u, gray, 1.9, "M12 2v10");
            crate::glyphs::stroke_svg(dc, 0, 0, u, gray, 1.9, "M18.4 6.6a9 9 0 1 1-12.77.04");
        }) {
            // 烘不出来才退回直画，宁可锯齿也不画空。
            crate::glyphs::stroke_svg(hdc, px_, py_, psz as f64 / 24.0, tink, 1.9, "M12 2v10");
            crate::glyphs::stroke_svg(
                hdc, px_, py_, psz as f64 / 24.0, tink, 1.9, "M18.4 6.6a9 9 0 1 1-12.77.04",
            );
        }
    }
    // 标题：与图标同一支三态（悬停跟随变主题色，和左栏「标签与图标同色」同口径）。
    // 起点：⏻+工具图标双格 → ⏻ 单格 → 只有工具图标 → 都没有，四档。
    let tx = if power.is_some() && !has_icon {
        r.left + pad + isz + tk.space(Space::Sm)
    } else if power.is_some() {
        r.left + pad + isz + tk.space(Space::Sm) + isz + tk.space(Space::Sm)
    } else if has_icon {
        r.left + pad + isz + tk.space(Space::Sm)
    } else {
        r.left + pad
    };
    let ttl_ink = ink3;
    let tw = paint_gdi::measure(hdc, title, font_b).0.max(tk.px(8.0));
    let tr = RECT {
        left: tx,
        top: r.top,
        right: tx + tw + tk.px(2.0),
        bottom: r.bottom,
    };
    paint_gdi::text(
        hdc,
        &tr,
        title,
        ttl_ink,
        font_b,
        windows::Win32::Graphics::Gdi::DT_LEFT
            | windows::Win32::Graphics::Gdi::DT_SINGLELINE
            | windows::Win32::Graphics::Gdi::DT_VCENTER,
    );
    // 徽章：改动中的控件数。选中纱底 + 主题色字，压在标题右侧。
    if let Some(cnt) = badge {
        if cnt > 0 {
            let bw = tk.px(16.0) + paint_gdi::measure(hdc, &cnt.to_string(), font).0.max(1);
            let bh = tk.px(15.0);
            let bx = tr.right + tk.space(Space::Sm);
            let by = r.top + (r.bottom - r.top - bh) / 2;
            let br = RECT {
                left: bx,
                top: by,
                right: bx + bw,
                bottom: by + bh,
            };
            let bbg = crate::ui::palette::sel_face(skin, skin.surface(Surface::Field));
            let bcr = tk.radius(bh);
            glass::fill_round(hdc, &br, bcr, bcr, bbg, 255);
            paint_gdi::text(
                hdc,
                &br,
                &cnt.to_string(),
                skin.accent(AccentRole::Base),
                font,
                windows::Win32::Graphics::Gdi::DT_CENTER
                    | windows::Win32::Graphics::Gdi::DT_SINGLELINE
                    | windows::Win32::Graphics::Gdi::DT_VCENTER,
            );
        }
    }
    // 箭头：右端 › / ⌄。展开态取选中底上的那支墨。
    let aw = tk.px(13.0);
    let ar = RECT {
        left: r.right - pad - aw,
        top: r.top,
        right: r.right - pad,
        bottom: r.bottom,
    };
    let chev = if open { "⌄" } else { "›" };
    paint_gdi::text(hdc, &ar, chev, ink3, font,
        windows::Win32::Graphics::Gdi::DT_CENTER
            | windows::Win32::Graphics::Gdi::DT_SINGLELINE
            | windows::Win32::Graphics::Gdi::DT_VCENTER,
    );
    r.bottom
}

/// Info 说明条（2026-11-21 右栏版式稿）：field 凹陷面 + 左缘 2px 深主题色
/// 竖条 + 次级字。不放假控件的外来底色，全部问角色。
pub unsafe fn info_note(hdc: HDC, tk: &Tokens, skin: &Skin, r: RECT, text: &str, font: HFONT) {
    if r.right <= r.left || r.bottom <= r.top {
        return;
    }
    let rad = tk.radius(r.bottom - r.top);
    let field = skin.surface(Surface::Field);
    glass::fill_round(hdc, &r, rad, rad, field, 255);
    // 左缘竖条：深主题色那一档。
    bar_fill(
        hdc,
        RECT {
            left: r.left,
            top: r.top + 1,
            right: r.left + tk.px(2.0).max(1),
            bottom: r.bottom - 1,
        },
        skin.accent(AccentRole::Deep),
    );
    let tr = RECT {
        left: r.left + tk.px(9.0),
        top: r.top,
        right: r.right - tk.px(6.0),
        bottom: r.bottom,
    };
    paint_gdi::text(
        hdc,
        &tr,
        text,
        skin.text(TextRole::Secondary),
        font,
        windows::Win32::Graphics::Gdi::DT_LEFT
            | windows::Win32::Graphics::Gdi::DT_SINGLELINE
            | windows::Win32::Graphics::Gdi::DT_VCENTER
            | windows::Win32::Graphics::Gdi::DT_END_ELLIPSIS,
    );
}

// ───────────────────────────── 滚动条 ─────────────────────────────

/// 滑块条的唯一落笔：常态用图标那一档，指着 / 拖着用主题色。
pub unsafe fn scrollbar(hdc: HDC, tk: &Tokens, skin: &Skin, thumb: RECT, st: State) {
    if thumb.right <= thumb.left || thumb.bottom <= thumb.top {
        return;
    }
    // 常态是控件描边那一档（稿子里的浅灰 `#c9d0d8` / 深灰 `#2b333d`），不是正文那一档：
    // 用 `IconRole::Default` 会画成一条近黑的实心竖条，紧贴右栏时被读成"右栏黑块"。
    let c = if st.hover || st.pressed {
        skin.accent(AccentRole::Base)
    } else {
        skin.border(BorderRole::ControlHot)
    };
    let rad = tk.radius(thumb.bottom - thumb.top);
    glass::fill_round(hdc, &thumb, rad, rad, c, 255);
}

// ───────────────────────────── 数值框 ─────────────────────────────

/// 数值 / 微调框的底与边：与输入框同一档（`Surface::Field` + 细边），宿主画数字。
pub unsafe fn numeric(
    hdc: HDC,
    tk: &Tokens,
    skin: &Skin,
    r: RECT,
    st: State,
    on: u32,
) -> PaintSpec {
    let spec = paint_gdi::resolve(
        Role::Numeric,
        Variant::Plain,
        &st,
        skin,
        tk,
        r.bottom - r.top,
        on,
    );
    paint_gdi::paint(hdc, &r, &spec, None, HFONT::default());
    spec
}

// ───────────────────────────── 下拉条 ─────────────────────────────

/// 箭头那一格：贴右边、与整条垂直居中。文字让开它，宿主的展开行也从这里取左界。
pub fn combo_arrow(tk: &Tokens, r: RECT) -> RECT {
    let d = tk.space(Space::Lg);
    let right = r.right - tk.space(Space::Sm);
    let top = (r.top + r.bottom - d) / 2;
    RECT {
        left: right - d,
        top,
        right,
        bottom: top + d,
    }
}

/// 下拉条的唯一落笔：底与边走 `Role::Combo`（与输入框同一档），文字让开箭头一格，
/// 箭头是描边 V。展开的那些行不在这里——那是宿主的弹层，用 `ui::menu` 画。
pub unsafe fn combo(
    hdc: HDC,
    tk: &Tokens,
    skin: &Skin,
    r: RECT,
    st: State,
    text: &str,
    font: HFONT,
    on: u32,
) -> PaintSpec {
    let spec = paint_gdi::resolve(
        Role::Combo,
        Variant::Plain,
        &st,
        skin,
        tk,
        r.bottom - r.top,
        on,
    );
    paint_gdi::paint(hdc, &r, &spec, None, HFONT::default());
    let a = combo_arrow(tk, r);
    let tr = RECT {
        left: r.left + tk.space(Space::Sm),
        top: r.top,
        right: a.left,
        bottom: r.bottom,
    };
    paint_gdi::text(
        hdc,
        &tr,
        text,
        if st.disabled {
            skin.text(TextRole::Disabled)
        } else {
            spec.text
        },
        font,
        windows::Win32::Graphics::Gdi::DT_LEFT
            | windows::Win32::Graphics::Gdi::DT_SINGLELINE
            | windows::Win32::Graphics::Gdi::DT_VCENTER,
    );
    // 下拉箭头也是一枚图标钮：常态黑档、悬停主题色、压在实底上取白档。
    let ink = icon_ink(
        skin,
        st.fill(),
        spec.bg.unwrap_or_else(|| skin.surface(Surface::Field)),
    );
    // 8 格视框里画 V：`1..7` 居中在 4，笔画实宽正好是格宽的一半。
    let u = ((a.right - a.left) as f64 / 8.0).max(0.5);
    crate::glyphs::stroke_svg(hdc, a.left, a.top, u, ink, 1.5, "M1 3 4 6 7 3");
    spec
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::glass_skin;
    use crate::ui::control::Fill;

    const SCALES: [f64; 3] = [1.0, 1.25, 1.5];

    fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
        RECT {
            left: l,
            top: t,
            right: rr,
            bottom: b,
        }
    }

    #[test]
    fn slider_geometry_is_the_same_at_three_scales() {
        for k in SCALES {
            let tk = Tokens::new(k);
            let host = r(0, 40, 300, 64);
            let track = slider_track(&tk, host);
            // 轨道高只由皮肤 visual 档给（2026-11-21 版式稿改 3 设计像素），三档等比
            assert_eq!(
                track.bottom - track.top,
                tk.px(crate::theme::visual().slider_track() as f64),
                "k={k}"
            );
            assert_eq!(track.left, host.left);
            assert_eq!(track.right, host.right);
            assert_eq!((track.top + track.bottom) / 2, (host.top + host.bottom) / 2);
            for f in [0.0, 0.35, 1.0] {
                let h = slider_thumb(&tk, track, f);
                assert_eq!(
                    (h.top + h.bottom) / 2,
                    (track.top + track.bottom) / 2,
                    "k={k}"
                );
                assert_eq!(h.bottom - h.top, track.bottom - track.top + 2 * tk.px(5.0));
                assert_eq!(
                    h.right - h.left,
                    2 * tk
                        .px(crate::theme::visual().slider_thumb() as f64)
                        .max(2)
                );
                assert_eq!(
                    tk.radius(h.bottom - h.top),
                    tk.radius(track.bottom - track.top + 2 * tk.px(5.0))
                );
            }
        }
    }

    #[test]
    fn checkbox_and_radio_boxes_follow_tokens_at_three_scales() {
        for k in SCALES {
            let tk = Tokens::new(k);
            let row = r(10, 100, 260, 122);
            let cb = r(10, 100, 260, 122);
            // 勾选方框与单选圈都从 `list::check_size` 这一支取边长（他 2026-11-09 收的统一档）
            let d = crate::ui::list::check_size(&tk);
            let top = (cb.top + cb.bottom - d) / 2;
            let b = RECT {
                left: cb.left,
                top,
                right: cb.left + d,
                bottom: top + d,
            };
            assert_eq!(b.bottom - b.top, d, "k={k}");
            // 边长奇偶会让竖直居中差半个像素，允许 1px 的整数取整差
            assert!(
                ((b.top + b.bottom) / 2 - (row.top + row.bottom) / 2).abs() <= 1,
                "k={k}"
            );
            let rb = radio_box(&tk, row);
            assert_eq!(rb.bottom - rb.top, d, "k={k}");
            assert!(
                ((rb.top + rb.bottom) / 2 - (row.top + row.bottom) / 2).abs() <= 1,
                "k={k}"
            );
            assert_eq!(tk.radius(b.bottom - b.top), tk.radius(d));
        }
    }

    #[test]
    fn combo_arrow_is_a_token_square_inside_the_field() {
        for k in SCALES {
            let tk = Tokens::new(k);
            let row = r(100, 200, 400, 228);
            let a = combo_arrow(&tk, row);
            let d = tk.space(Space::Lg);
            assert_eq!(a.right - a.left, d, "k={k}");
            assert_eq!(a.bottom - a.top, d, "k={k}");
            assert_eq!(a.right, row.right - tk.space(Space::Sm), "k={k}");
            assert_eq!((a.top + a.bottom) / 2, (row.top + row.bottom) / 2, "k={k}");
            assert!(a.left > row.left, "k={k}");
        }
    }

    #[test]
    fn button_states_derive_on_the_accent_face_everywhere() {
        let sk = glass_skin();
        for k in SCALES {
            let tk = Tokens::new(k);
            let rr = r(0, 0, 120, 30);
            let normal = paint_gdi::resolve(
                Role::Button,
                Variant::Secondary,
                &State::default(),
                &sk,
                &tk,
                30,
                sk.win,
            );
            let hover = paint_gdi::resolve(
                Role::Button,
                Variant::Secondary,
                &State {
                    hover: true,
                    ..State::default()
                },
                &sk,
                &tk,
                30,
                sk.win,
            );
            let pressed = paint_gdi::resolve(
                Role::Button,
                Variant::Secondary,
                &State {
                    pressed: true,
                    ..State::default()
                },
                &sk,
                &tk,
                30,
                sk.win,
            );
            let base = sk.accent(AccentRole::Base);
            // 唯一一种外观：常态主题色底；悬停在同一块底上提亮一档，按下加深一档。
            assert_eq!(normal.bg, Some(base), "常态 = 主题色底，k={k}");
            assert_eq!(
                normal.text,
                sk.accent(AccentRole::OnAccent),
                "常态字取反色，k={k}"
            );
            assert_eq!(
                hover.bg,
                Some(sk.tint_on(base, 0.08)),
                "悬停提亮一档，k={k}"
            );
            assert_eq!(
                hover.text,
                sk.ink_on(sk.tint_on(base, 0.08)),
                "悬停字跟着底挑墨，k={k}"
            );
            assert_eq!(
                pressed.bg,
                Some(sk.accent(AccentRole::Deep)),
                "按下加深一档，k={k}"
            );
            assert_eq!(
                pressed.text,
                sk.ink_on(sk.accent(AccentRole::Deep)),
                "k={k}"
            );
            assert!(normal.border.is_some(), "k={k}");
            let _ = rr;
        }
        // 同一矩形 / 同一状态，从任意"宿主"算出来都应一样（resolve 不看宿主参数）
        let tk = Tokens::new(1.25);
        let st = State {
            hover: true,
            ..State::default()
        };
        let a = paint_gdi::resolve(Role::Button, Variant::Secondary, &st, &sk, &tk, 30, sk.win);
        let b = paint_gdi::resolve(Role::Button, Variant::Secondary, &st, &sk, &tk, 30, sk.win);
        assert_eq!(a.bg, b.bg);
        assert_eq!(a.text, b.text);
        assert_eq!(a.radius, b.radius);
    }

    #[test]
    fn numeric_matches_the_input_field_role_at_three_scales() {
        let sk = glass_skin();
        for k in SCALES {
            let tk = Tokens::new(k);
            let spec = paint_gdi::resolve(
                Role::Numeric,
                Variant::Plain,
                &State::default(),
                &sk,
                &tk,
                tk.px(28.0),
                sk.win,
            );
            assert_eq!(spec.bg, Some(sk.surface(Surface::Field)), "k={k}");
            assert_eq!(
                spec.border.map(|b| b.0),
                Some(sk.border(BorderRole::Control)),
                "k={k}"
            );
            assert_eq!(spec.radius, tk.radius(tk.px(28.0)), "k={k}");
        }
    }

    #[test]
    fn disabled_and_pressed_never_lose_the_face() {
        let sk = glass_skin();
        let tk = Tokens::new(1.0);
        let dis = paint_gdi::resolve(
            Role::Numeric,
            Variant::Plain,
            &State {
                disabled: true,
                ..State::default()
            },
            &sk,
            &tk,
            28,
            sk.win,
        );
        assert_eq!(dis.text, sk.text(TextRole::Disabled));
        assert_eq!(dis.bg, Some(sk.surface(Surface::Pane)));
        let st = State {
            hover: true,
            pressed: true,
            ..State::default()
        };
        assert_eq!(st.fill(), Fill::Pressed);
    }

    /// 按钮高度只认统一控件高度，且在宿主给的槽里垂直居中——26/24 的老槽也不会把字切掉。
    #[test]
    fn action_button_height_is_ctrl_h_and_centered_in_slot() {
        for k in SCALES {
            let tk = Tokens::new(k);
            let slot = r(10, 100, 110, 126);
            let b = button_rect(&tk, slot);
            assert_eq!(b.bottom - b.top, tk.ctrl_h(), "k={k}");
            assert_eq!(
                (b.top + b.bottom) / 2,
                (slot.top + slot.bottom) / 2,
                "k={k}"
            );
            assert_eq!(
                (b.left, b.right),
                (slot.left, slot.right),
                "横向宽度由宿主槽定"
            );
        }
    }
}
