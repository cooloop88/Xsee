//! GDI 绘制后端：把「角色 + 状态」算成一份与后端无关的 `PaintSpec`，再落笔。
//!
//! `PaintSpec` 里没有 alpha、没有 layer——叠色与磨砂只归 `glass`，控件层不存在
//! 半透明这个概念；按下是换底，不是在悬停上再叠一层。
//! 取色只走 [`crate::ui::palette`] 的角色方法，这里不许出现 `skin.槽名`。

#![allow(unsafe_op_in_unsafe_fn)]

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    DRAW_TEXT_FORMAT, DT_CALCRECT, DT_CENTER, DT_EDITCONTROL, DT_NOPREFIX, DT_SINGLELINE,
    DT_VCENTER, DT_WORDBREAK, DrawTextW, HDC, HFONT, HGDIOBJ, SelectObject, SetBkMode,
    SetTextColor, TRANSPARENT,
};

use crate::glass;
use crate::theme::{self, Skin};
use crate::ui::control::{Fill, Role, State, Variant};
use crate::ui::palette::{
    AccentRole, BorderRole, SkinRoles, StateRole, Surface, TextRole, icon_ink, sel_btn_bg,
};
use crate::ui::tokens::Tokens;

/// 悬停时字与图标取「主题色本体」的那一族：按钮、工具栏项、底坞项、页签、
/// 列表行/表头、图块、展开三角。输入类控件不在此列——里面的文字是用户内容，
/// 不该因为指针路过就换色。
fn hover_accent_ink(role: Role) -> bool {
    matches!(
        role,
        Role::Button
            | Role::IconButton
            | Role::ToolbarItem
            | Role::DockItem
            | Role::MenuRow
            | Role::Tab
            | Role::ListRow
            | Role::ListHeader
            | Role::GridCell
            | Role::Expander
    )
}

/// 一帧里一枚控件该长成什么样。纯数据：可单测、可放栈上、两个后端共用。
#[derive(Clone, Copy, Debug)]
pub struct PaintSpec {
    /// 底色；`None` = 不铺底（透明那一族控件常态什么都不画）
    pub bg: Option<u32>,
    /// 边框：颜色与粗细
    pub border: Option<(u32, i32)>,
    /// 圆角半径（物理像素），已由 `Tokens::radius` 按半高钳制过
    pub radius: i32,
    pub text: u32,
    /// 图标色；`None` = 沿用调用方那一支
    pub icon: Option<u32>,
    /// 按下整体下沉
    pub dy: i32,
    /// 焦点环的颜色；`None` = 不画环。环色由角色给出，绘制层不自己挑亮色。
    pub ring: Option<u32>,
    /// 只作用图标本体：1.0 常态 / 0.97 按下。悬停放大归 `iconzoom`，这里不第二次放大。
    pub icon_scale: f64,
}

/// 会现出状态底的族。覆盖层、进度条、分隔条、抓手、滑条、滚动条、角标、状态栏
/// 这几类要么只读、要么只换光标，**不该有悬停底**（以前给只读件也铺悬停底，看着就像能点）。
fn takes_state_bg(role: Role) -> bool {
    !matches!(
        role,
        Role::Overlay
            | Role::Progress
            | Role::Splitter
            | Role::Grip
            | Role::Slider
            | Role::ScrollBar
            | Role::Badge
            | Role::Status
    )
}

/// 有"一整块可点面"的那几族：文字按钮、菜单行、工具栏 / 底坞项、页签、纯图标钮。
///
/// 这几族的悬停与按下按 2026-11-04 的定案走**三段**：常态是深色底 → 指上去是
/// 深色主题色（`accent.deep`）→ 按下是主题色（`accent`），字与图标一律由
/// [`SkinRoles::ink_on`] 跟着底色选深浅，所以三块底上都看得清。
/// 其余族（输入框、勾选、列表行、表头）不铺整块主题色——一行一行泛成主题色就不像列表了。
fn accent_face(role: Role) -> bool {
    matches!(
        role,
        Role::Button
            | Role::MenuRow
            | Role::ToolbarItem
            | Role::DockItem
            | Role::Tab
            | Role::IconButton
    )
}

/// 这一族控件常态就有自己的一块底。没有底的族（纯图标钮、菜单行、列表行）悬停时才现出那一档。
fn has_face(role: Role) -> bool {
    matches!(
        role,
        Role::Button
            | Role::Tab
            | Role::MenuRow
            | Role::ListRow
            | Role::ListHeader
            | Role::Input
            | Role::Numeric
            | Role::Combo
            | Role::Checkbox
            | Role::Radio
    )
}

/// 角色 → 颜色与摆位的唯一映射表。
///
/// `variant` 只作占位：动作按钮已收成唯一一种外观（2026-11-07 定，没有主/次两档），
/// 其余族也不按它分档，取色只由 `role` 与 `st` 决定。
/// `on` 是这一枚控件**坐在哪块底上**（面板色 / 顶条色 / 弹层色）：悬停与按下都要往
/// 那块底上掺一档主题色，不给底就没法算——这正是以前各处自己 `mix(pane, 白, 0.14)` 的根源。
pub fn resolve(
    role: Role,
    _variant: Variant,
    st: &State,
    skin: &Skin,
    tk: &Tokens,
    h: i32,
    on: u32,
) -> PaintSpec {
    let face = has_face(role);
    let mut spec = PaintSpec {
        bg: if face {
            Some(skin.surface(Surface::Raised))
        } else {
            None
        },
        border: None,
        radius: tk.radius(h),
        text: skin.text(TextRole::Primary),
        icon: Some(icon_ink(skin, Fill::Normal, on)),
        dy: 0,
        ring: if st.ring() {
            Some(skin.state(StateRole::Focus))
        } else {
            None
        },
        icon_scale: 1.0,
    };

    match role {
        Role::Button => {
            // 文字按钮只有一种外观（2026-11-07 定：没有主/次两档）：主题色底 + 该底上的反色字。
            // 底取皮肤 `accent` 那一支，字取 `OnAccent`；描边仍是控件那一支，与批量转换页原有主按钮同一口径。
            spec.bg = Some(skin.accent(AccentRole::Base));
            spec.border = Some((skin.border(BorderRole::Control), 1));
            spec.text = skin.accent(AccentRole::OnAccent);
            spec.icon = Some(skin.accent(AccentRole::OnAccent));
        }
        Role::Tab => {
            spec.bg = None;
            spec.text = skin.text(TextRole::Secondary);
        }
        Role::Input | Role::Numeric | Role::Combo => {
            spec.bg = Some(skin.surface(Surface::Field));
            spec.border = Some((skin.border(BorderRole::Control), 1));
        }
        Role::ListHeader => {
            spec.bg = None;
            spec.text = skin.text(TextRole::Secondary);
        }
        Role::Checkbox | Role::Radio => {
            spec.bg = Some(skin.check_fill());
            spec.border = Some((skin.border(BorderRole::Check), 1));
        }
        Role::Badge | Role::Status => {
            spec.bg = None;
            spec.text = skin.text(TextRole::Secondary);
            spec.icon = None;
        }
        Role::Slider | Role::ScrollBar | Role::Splitter | Role::Expander | Role::Grip => {
            spec.bg = None;
            spec.icon = None;
        }
        Role::Progress | Role::Overlay => {
            // 只读件与覆盖层：颜色由调用方给，这一层不给它们铺状态底
            spec.bg = None;
            spec.icon = None;
            spec.ring = None;
        }
        _ => {}
    }

    match st.fill() {
        Fill::Disabled => {
            spec.bg = if face {
                Some(skin.surface(Surface::Pane))
            } else {
                None
            };
            spec.text = skin.text(TextRole::Disabled);
            spec.icon = Some(icon_ink(skin, Fill::Disabled, on));
            spec.ring = None;
        }
        Fill::Pressed => {
            if role == Role::Button {
                // 唯一那种按钮的按下：主题色加深一档（`accent(Deep)`），字与图标取那块底上的反色。
                let bg = skin.accent(AccentRole::Deep);
                spec.bg = Some(bg);
                spec.text = skin.ink_on(bg);
                spec.icon = Some(icon_ink(skin, Fill::Pressed, bg));
            } else if accent_face(role) {
                // 皮肤给了按下底就用它（设计稿这一档也是中性面或压深一档）。
                if skin.prs_bg != 0 {
                    let bg = skin.prs_bg;
                    spec.bg = Some(bg);
                    spec.text = skin.ink_on(bg);
                    spec.icon = Some(icon_ink(skin, Fill::Pressed, bg));
                } else {
                    let bg = skin.accent(AccentRole::Base);
                    spec.bg = Some(bg);
                    spec.text = skin.ink_on(bg);
                    spec.icon = Some(icon_ink(skin, Fill::Pressed, bg));
                }
            } else if takes_state_bg(role) {
                let bg = skin.state_bg(StateRole::Pressed, on);
                spec.bg = Some(bg);
                // 按下只换底，字色跟着底走——设计稿没有"按下就变主题色字"这一档。
                spec.text = skin.ink_on(bg);
                spec.icon = Some(icon_ink(skin, Fill::Pressed, bg));
            } else {
                spec.text = skin.accent(AccentRole::Base);
                spec.icon = Some(skin.accent(AccentRole::Base));
            }
            spec.dy = 1;
            spec.icon_scale = 0.97;
        }
        Fill::Hover => {
            // 悬停一律不另铺底：只换图标/文字颜色（2026-11-07 定）。
            // 有整块常态面的族（按钮、输入类、勾选类）保住它自己那一档面，颜色不变；
            // 常态透明的族（菜单行、列表行、页签、工具栏项、纯图标钮）悬停也保持透明。
            // 状态底只留给选中 / 激活 / 按压 / 展开那几档。
            let bg = match role {
                Role::Button => {
                    // 唯一那种按钮的悬停：就在同一块主题色底上派生——往本皮肤的掺色基准提亮一档。
                    let c = skin.tint_on(skin.accent(AccentRole::Base), 0.08);
                    spec.bg = Some(c);
                    c
                }
                Role::Input | Role::Numeric | Role::Combo => {
                    let c = skin.surface(Surface::Field);
                    spec.bg = Some(c);
                    c
                }
                Role::Checkbox | Role::Radio => {
                    let c = skin.check_fill();
                    spec.bg = Some(c);
                    c
                }
                _ => {
                    spec.bg = None;
                    on
                }
            };
            // 悬停的字与图标一律取主题色本体（列表式三态：常态深墨 → 悬停主题色 → 选中实底白）。
            // 主行动按钮压在自己那块主题色面上，字仍按那块底挑墨，不能换成主题色。
            // 输入类控件的文字是用户内容，不跟着指针换色，仍按底挑墨。
            spec.text = if hover_accent_ink(role) && role != Role::Button {
                skin.accent(AccentRole::Base)
            } else {
                skin.ink_on(bg)
            };
            spec.icon = Some(icon_ink(skin, Fill::Hover, bg));
        }
        Fill::Selected => {
            // 图标钮的选中底由皮肤键 `sf.sel_bg_mode` 定：0 不画 / 1 主题色实底 /
            // 2 与栏同色。别的控件（行、勾选、下拉）保留各自原来的选中面。
            let bg = if role == Role::IconButton {
                match sel_btn_bg(skin, on) {
                    Some(c) => {
                        spec.bg = Some(c);
                        c
                    }
                    None => {
                        spec.bg = None;
                        on
                    }
                }
            } else {
                let c = skin.state_bg(StateRole::Selected, on);
                spec.bg = Some(c);
                c
            };
            spec.text = skin.ink_on(bg);
            spec.icon = Some(icon_ink(skin, Fill::Selected, bg));
        }
        Fill::Normal => {}
    }

    spec
}

/// 落笔顺序固定：底 → 1px 边 → 焦点环 → 字（带 `dy`）。
///
/// 图标本体由各处用 `crate::glyphs` 画，颜色取 `spec.icon`、摆位取 `spec.dy` 与
/// `spec.icon_scale`——这一层只决定"该用什么色"，不重画一遍图标。
pub unsafe fn paint(hdc: HDC, r: &RECT, spec: &PaintSpec, label: Option<&str>, font: HFONT) {
    let rad = spec.radius.max(0);
    match (spec.bg, spec.border) {
        (Some(c), b) => glass::card(hdc, r, rad, c, b.map(|b| b.0).unwrap_or(c), 0),
        (None, Some((c, _))) => glass::ring(hdc, r, rad, c),
        (None, None) => {}
    }
    if let Some(c) = spec.ring {
        let inner = RECT {
            left: r.left + 1,
            top: r.top + 1,
            right: r.right - 1,
            bottom: r.bottom - 1,
        };
        glass::ring(hdc, &inner, (rad - 1).max(0), c);
    }
    if let Some(s) = label {
        let mut rr = *r;
        rr.top += spec.dy;
        rr.bottom += spec.dy;
        text(
            hdc,
            &rr,
            s,
            spec.text,
            font,
            DT_CENTER | DT_SINGLELINE | DT_VCENTER,
        );
    }
}

/// 画字的唯一底层实现。各窗口原来各写一份 `txt`，字色、混色、裁字规则就会各处漂。
/// 字距（`SetTextCharacterExtra`）是设备上下文的状态，由调用方在前后自己还原。
pub unsafe fn text(hdc: HDC, r: &RECT, s: &str, c: u32, font: HFONT, extra: DRAW_TEXT_FORMAT) {
    if s.is_empty() {
        return;
    }
    SelectObject(hdc, HGDIOBJ(font.0));
    // 全软件的字只有黑/白/灰/主题色四支笔；谁递进来的色都先就近归回这四支。
    SetTextColor(hdc, theme::cref(crate::theme::ink_snap(c)));
    SetBkMode(hdc, TRANSPARENT);
    let mut u: Vec<u16> = s.encode_utf16().collect();
    let mut rc = *r;
    let _ = DrawTextW(hdc, &mut u, &mut rc, DT_NOPREFIX | extra);
}

/// 单行字占多大一块（宽与高，含字身）。空串给 `(0, 0)`：空串的 `as_mut_ptr` 是悬空指针，
/// `DrawTextW` 照样会去读第一个字。要给字留最小宽度由调用方自己 `.max(n)`，
/// 那不是"这段字多宽"这件事的一部分。
pub unsafe fn measure(hdc: HDC, s: &str, font: HFONT) -> (i32, i32) {
    if s.is_empty() {
        return (0, 0);
    }
    SelectObject(hdc, HGDIOBJ(font.0));
    let mut u: Vec<u16> = s.encode_utf16().collect();
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let _ = DrawTextW(
        hdc,
        &mut u,
        &mut r,
        DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
    );
    (r.right - r.left, r.bottom - r.top)
}

/// 定宽折行后占多大一块（对话框正文、说明面板用它定窗高）。
/// `box_w` 是可写的正文宽，不含内边距；量之前必须把画正文那支笔选上，
/// 否则量窄一行、画的时候就被裁掉一行。
pub unsafe fn measure_wrap(hdc: HDC, s: &str, font: HFONT, box_w: i32) -> (i32, i32) {
    if s.is_empty() {
        return (0, 0);
    }
    SelectObject(hdc, HGDIOBJ(font.0));
    let mut u: Vec<u16> = s.encode_utf16().collect();
    let mut r = RECT {
        left: 0,
        top: 0,
        right: box_w,
        bottom: 4000,
    };
    let _ = DrawTextW(
        hdc,
        &mut u,
        &mut r,
        DT_CALCRECT | DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX,
    );
    (r.right - r.left, r.bottom - r.top)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::glass_skin;

    fn st(f: impl Fn(&mut State)) -> State {
        let mut v = State::default();
        f(&mut v);
        v
    }

    #[test]
    fn disabled_asks_the_disabled_text_role() {
        let skin = glass_skin();
        let tk = Tokens::new(1.0);
        let on = skin.surface(Surface::Pane);
        let s = resolve(
            Role::Button,
            Variant::Secondary,
            &st(|v| v.disabled = true),
            &skin,
            &tk,
            28,
            on,
        );
        assert_eq!(s.text, skin.text(TextRole::Disabled));
        assert_eq!(s.bg, Some(skin.surface(Surface::Pane)));
        assert_eq!(s.ring, None, "禁用不画焦点环");
    }

    #[test]
    fn press_moves_content_one_px() {
        let skin = glass_skin();
        let tk = Tokens::new(1.0);
        let on = skin.surface(Surface::Pane);
        let s = resolve(
            Role::Button,
            Variant::Secondary,
            &st(|v| {
                v.pressed = true;
                v.hover = true;
            }),
            &skin,
            &tk,
            28,
            on,
        );
        assert_eq!(s.dy, 1);
        assert_eq!(
            s.bg,
            Some(skin.accent(AccentRole::Deep)),
            "按下 = 主题色加深一档"
        );
        assert_eq!(s.icon_scale, 0.97);
    }

    #[test]
    fn hover_lifts_the_accent_face_and_press_deepens_it() {
        let skin = glass_skin();
        let tk = Tokens::new(1.0);
        let on = skin.surface(Surface::Pane);
        let normal = resolve(
            Role::Button,
            Variant::Secondary,
            &State::default(),
            &skin,
            &tk,
            28,
            on,
        );
        let hot = resolve(
            Role::Button,
            Variant::Secondary,
            &st(|v| v.hover = true),
            &skin,
            &tk,
            28,
            on,
        );
        // 常态就是主题色底；悬停在同一块底上提亮一档，按下加深一档。
        assert_eq!(normal.bg, Some(skin.accent(AccentRole::Base)));
        assert_eq!(
            hot.bg,
            Some(skin.tint_on(skin.accent(AccentRole::Base), 0.08)),
            "悬停提亮一档"
        );
        assert_eq!(
            hot.text,
            skin.ink_on(skin.tint_on(skin.accent(AccentRole::Base), 0.08)),
            "字跟着底挑墨"
        );
        let down = resolve(
            Role::Button,
            Variant::Secondary,
            &st(|v| {
                v.hover = true;
                v.pressed = true;
            }),
            &skin,
            &tk,
            28,
            on,
        );
        assert_eq!(down.bg, Some(skin.accent(AccentRole::Deep)), "按下加深一档");
        assert_ne!(hot.bg, down.bg, "两档必须看得出区别");
    }

    #[test]
    fn ink_flips_with_the_face_so_text_stays_legible() {
        let skin = glass_skin();
        let dark = skin.accent(AccentRole::Deep);
        let bright = skin.accent(AccentRole::Base);
        // 深色主题色底 → 亮字；主题色底 → 暗字。两支都不许和底同色。
        assert_ne!(skin.ink_on(dark), dark);
        assert_ne!(skin.ink_on(bright), bright);
        assert!(
            (crate::theme::lum(skin.ink_on(dark)) - crate::theme::lum(dark)).abs() > 0.25,
            "深色主题色上的字必须拉开对比"
        );
    }

    #[test]
    fn menu_and_list_rows_stay_transparent_on_hover() {
        let skin = glass_skin();
        let tk = Tokens::new(1.0);
        let on = skin.surface(Surface::Pane);
        for role in [Role::MenuRow, Role::ListRow, Role::Tab] {
            let s = resolve(
                role,
                Variant::Plain,
                &st(|v| v.hover = true),
                &skin,
                &tk,
                30,
                on,
            );
            // 悬停一律不铺底：行的反馈只剩字/图标换主题色。
            assert_eq!(s.bg, None, "{role:?} 悬停不许铺底");
            assert_eq!(
                s.text,
                skin.accent(AccentRole::Base),
                "{role:?} 悬停字换主题色"
            );
        }
    }

    #[test]
    fn button_variant_does_not_change_the_look() {
        let skin = glass_skin();
        let tk = Tokens::new(1.0);
        let on = skin.surface(Surface::Pane);
        let want = Some(skin.accent(AccentRole::Base));
        // 没有主/次两档：variant 传什么都不影响这一族（2026-11-07 定）。
        for v in [Variant::Plain, Variant::Secondary, Variant::Primary] {
            let s = resolve(Role::Button, v, &State::default(), &skin, &tk, 30, on);
            assert_eq!(s.bg, want, "{v:?} 按钮只有主题色底");
            assert_eq!(
                s.text,
                skin.accent(AccentRole::OnAccent),
                "{v:?} 字取该底上的反色"
            );
        }
    }

    #[test]
    fn icon_button_is_not_filled_when_idle() {
        let skin = glass_skin();
        let tk = Tokens::new(1.0);
        let on = skin.surface(Surface::Pane);
        let s = resolve(
            Role::IconButton,
            Variant::Ghost,
            &State::default(),
            &skin,
            &tk,
            28,
            on,
        );
        assert_eq!(s.bg, None, "纯图标钮常态什么都不画");
        assert_eq!(s.icon, Some(icon_ink(&skin, Fill::Normal, on)));
    }

    #[test]
    fn overlay_and_progress_take_no_state() {
        let skin = glass_skin();
        let tk = Tokens::new(1.0);
        let on = skin.surface(Surface::Pane);
        for role in [Role::Overlay, Role::Progress, Role::Splitter] {
            let s = resolve(
                role,
                Variant::Plain,
                &st(|v| v.hover = true),
                &skin,
                &tk,
                8,
                on,
            );
            assert_eq!(s.bg, None, "{role:?} 不该有状态底");
        }
    }

    #[test]
    fn focus_ring_asks_the_focus_role() {
        let skin = glass_skin();
        let tk = Tokens::new(1.0);
        let on = skin.surface(Surface::Pane);
        let s = resolve(
            Role::Button,
            Variant::Secondary,
            &st(|v| v.focus = true),
            &skin,
            &tk,
            28,
            on,
        );
        assert_eq!(
            s.ring,
            Some(skin.state(StateRole::Focus)),
            "环色来自角色，不是写死的一支亮色"
        );
    }

    #[test]
    fn radius_is_one_value_and_clamps() {
        let skin = glass_skin();
        let tk = Tokens::new(1.0);
        let on = skin.surface(Surface::Pane);
        let s = resolve(
            Role::Button,
            Variant::Secondary,
            &State::default(),
            &skin,
            &tk,
            30,
            on,
        );
        assert_eq!(s.radius, 10);
        let tiny = resolve(
            Role::Checkbox,
            Variant::Plain,
            &State::default(),
            &skin,
            &tk,
            13,
            on,
        );
        assert_eq!(tiny.radius, 6, "小控件按半高钳制");
    }

    #[test]
    fn row_selection_has_a_bg_and_hover_does_not() {
        let skin = glass_skin();
        let tk = Tokens::new(1.0);
        let on = skin.surface(Surface::Pane);
        // 旧窗口里手写的那一档：`mix(pane, acc, 0.42)`。
        let handwritten = theme::mix(on, skin.accent(AccentRole::Base), 0.42);
        let hov = resolve(
            Role::ListRow,
            Variant::Plain,
            &st(|v| v.hover = true),
            &skin,
            &tk,
            30,
            on,
        );
        assert!(hov.bg.is_none(), "悬停不铺底");
        let sel = resolve(
            Role::ListRow,
            Variant::Plain,
            &st(|v| v.selected = true),
            &skin,
            &tk,
            30,
            on,
        );
        assert!(sel.bg.is_some(), "选中底要由 resolve 给出");
        assert_ne!(sel.bg, Some(handwritten), "选中底不许再回到手写的 42% 主色");
        assert_eq!(sel.text, skin.ink_on(skin.state(StateRole::Selected)));
    }

    #[test]
    fn popup_capsule_ink_keeps_three_to_one_on_dark_and_light() {
        let dark = glass_skin();
        let mut light = glass_skin();
        // 浅色一套：底翻亮、正文翻暗，角色方法自会把这支字色压上去。
        light.win = 0xf4f5f7;
        light.canvas = 0xffffff;
        light.popup = 0xffffff;
        light.ink = 0x14181e;
        light.ink_dim = 0x5b636d;
        light.ink_off = 0x8b939d;
        light.ink_inv = 0xffffff;
        for (name, skin) in [("深色", dark), ("浅色", light)] {
            let bg = skin.surface(Surface::Popup);
            let ink = skin.text(TextRole::Primary);
            let c = theme::contrast(ink, bg);
            assert!(c >= 3.0, "{name}皮肤：胶囊字与底只有 {c:.2}:1，读不出来");
        }
    }
}
