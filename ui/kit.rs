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

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{HDC, HFONT};

use crate::glass;
use crate::theme::Skin;
use crate::ui::control::{Role, State, Ui, Variant};
use crate::ui::list::Check3;
use crate::ui::paint_gdi::{self, PaintSpec};
use crate::ui::palette::{AccentRole, BorderRole, SkinRoles, Surface, TextRole, icon_ink};
use crate::ui::tokens::{Space, Tokens};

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
pub unsafe fn slider(hdc: HDC, tk: &Tokens, skin: &Skin, r: RECT, v: f64, lo: f64, hi: f64) {
    let track = slider_track(tk, r);
    if track.right <= track.left || track.bottom <= track.top {
        return;
    }
    let rad = tk.radius(track.bottom - track.top);
    // 稿子 .B `.sl` 的底轨是 `--line`（不是控件底 `--ctl`），A 版同理取 `--hair`。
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
    let fw = ((tw - 2).max(0) as f64 * frac) as i32;
    if fw > 0 {
        let fr = RECT {
            left: track.left + 1,
            top: track.top + 1,
            right: track.left + 1 + fw,
            bottom: track.bottom - 1,
        };
        glass::fill_round(
            hdc,
            &fr,
            tk.radius(fr.bottom - fr.top),
            tk.radius(fr.bottom - fr.top),
            skin.slider_fill(),
            255,
        );
    }
    let head = slider_thumb(tk, track, frac);
    // 稿子 B 的滑头是白面 + `#c9d0d8` 圈（= 控件悬停描边那一档），A 版只有白面。
    glass::card(
        hdc,
        &head,
        tk.radius(head.bottom - head.top),
        skin.surface(Surface::Raised),
        skin.border(BorderRole::ControlHot),
        0,
    );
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
            // 轨道高只由 tokens 给，三档等比
            assert_eq!(track.bottom - track.top, tk.px(6.0), "k={k}");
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
                assert_eq!(h.right - h.left, 2 * tk.px(3.0).max(2));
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
