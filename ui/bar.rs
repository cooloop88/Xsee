//! 工具栏 / 底坞 / 左栏 / 路径栏：一条排开的图标项，只有一份状态与落笔。
//!
//! 这一族的共同点是**常态什么都没有**：不悬停就不铺底，只画图标。所以"有一条底"
//! 这件事在这里不是默认值，而是悬停/按下的结果——`resolve` 已经把这条定死了。
//!
//! 当前项只把图标与字提亮成主题色，**不铺选中底**：一排图标里出现一块实色，
//! 看起来就像被选中了一格，而它只是"现在在这一页"。

#![allow(unsafe_op_in_unsafe_fn)]

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{DT_SINGLELINE, DT_VCENTER, HDC, HFONT};

use crate::glass;
use crate::glyphs::{self, Glyph};
use crate::theme::Skin;
use crate::ui::control::{Fill, Role, State, Ui, Variant};
use crate::ui::paint_gdi;
use crate::ui::palette::{AccentRole, BorderRole, SkinRoles, Surface, TextRole, icon_ink};
use crate::ui::tokens::{Space, Tokens};

/// 一排里的一项。`label` 在 `show_label = true` 时是画在旁边的字，否则只当悬停气泡的名字。
pub struct Item<'a> {
    pub id: usize,
    pub rect: RECT,
    pub role: Role,
    pub icon: Option<&'static Glyph>,
    pub label: &'a str,
    /// 这一项自己带文字（路径栏那种）；`false` 时 `label` 只进气泡。
    pub show_label: bool,
    pub disabled: bool,
    /// 当前项：只提亮，不铺底。
    pub current: bool,
}

/// 悬停态只由调用方给的一个坐标决定，不在这里自己判 `over()`——
/// "同一状态多种实现"就是这么来的。当前项**不是**选中态，`fill()` 必须是常态。
pub fn state_for(it: &Item, hover: bool) -> State {
    State {
        hover: hover && !it.disabled,
        disabled: it.disabled,
        ..State::default()
    }
}

fn inside(r: &RECT, x: i32, y: i32) -> bool {
    r.right > r.left && r.bottom > r.top && x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

/// 悬停气泡的矩形：压在项的上方居中，越左越右都夹回可用范围。
pub fn bubble_rect(item: RECT, text_w: i32, text_h: i32, tk: &Tokens) -> RECT {
    let pad_x = tk.space(Space::Sm);
    let pad_y = tk.space(Space::Xs);
    let w = text_w + pad_x * 2;
    let h = text_h + pad_y * 2;
    let cx = (item.left + item.right) / 2;
    let left = (cx - w / 2).max(tk.space(Space::Xs));
    let top = item.top - h - tk.space(Space::Xs);
    RECT {
        left,
        top,
        right: left + w,
        bottom: top + h,
    }
}

/// 画一排。`pt` 是指针位置（窗口坐标），`held` 是正被按住的那一项的 id。
// 审计留档（2026-11-04）：暂无宿主。工具条/底坞仍自己画项与悬停，
// 等工具条迁移到 `ui::bar` 后接上。
pub unsafe fn draw_items(
    hdc: HDC,
    ui: &mut Ui,
    tk: &Tokens,
    skin: &Skin,
    on: u32,
    items: &[Item],
    pt: (i32, i32),
    held: Option<usize>,
    font: HFONT,
) {
    for it in items {
        let r = it.rect;
        if r.right <= r.left || r.bottom <= r.top {
            continue;
        }
        let hover = inside(&r, pt.0, pt.1);
        let mut st = state_for(it, hover);
        st.pressed = hover && held == Some(it.id);
        ui.add(it.id, it.role, Variant::Plain, r, st);

        let h = r.bottom - r.top;
        let mut spec = paint_gdi::resolve(it.role, Variant::Plain, &st, skin, tk, h, on);
        if st.fill() == crate::ui::control::Fill::Normal {
            // 一排图标常态不许有底：那会变成"每个图标都坐在一块牌子上"
            spec.bg = None;
            spec.border = None;
        }
        paint_gdi::paint(hdc, &r, &spec, None, font);

        let isz0 = tk.icon_fit(h);
        let isz = if st.pressed {
            (isz0 as f64 * spec.icon_scale).round() as i32
        } else if st.hover && !it.disabled {
            // 悬停放大只作用于图标本体；底和命中区不动
            (isz0 as f64 * 1.18).round() as i32
        } else {
            isz0
        }
        .min(h);
        let ink = if it.disabled {
            icon_ink(skin, Fill::Disabled, on)
        } else if it.current && !st.hover && !st.pressed {
            // 当前项不铺底，只把图标提亮成主题色本体（这不是"选中"，没有实底可压）
            skin.accent(AccentRole::Base)
        } else {
            // 常态 = 主墨黑档，悬停 = 主题色本体，选中/按下跟着实际那块底走
            icon_ink(skin, st.fill(), spec.bg.unwrap_or(on))
        };

        let mut text_left = r.left;
        if let Some(g) = it.icon {
            let cx = (r.left + r.right) / 2;
            let cy = (r.top + r.bottom) / 2 + spec.dy;
            glyphs::paint(hdc, g, cx - isz / 2, cy - isz / 2, isz, ink, on);
            if it.show_label {
                text_left = cx + isz0 / 2 + tk.space(Space::Xs);
            }
        }

        if it.show_label && !it.label.is_empty() {
            let tr = RECT {
                left: text_left,
                top: r.top + spec.dy,
                right: r.right - tk.space(Space::Xs),
                bottom: r.bottom + spec.dy,
            };
            paint_gdi::text(
                hdc,
                &tr,
                it.label,
                spec.text,
                font,
                DT_SINGLELINE | DT_VCENTER,
            );
        } else if st.hover && !it.label.is_empty() {
            bubble(hdc, tk, skin, r, it.label, font);
        }
    }
}

/// 只有图标的项，悬停时给个名字。气泡画在项外面，**不登记命中**。
unsafe fn bubble(hdc: HDC, tk: &Tokens, skin: &Skin, item: RECT, label: &str, font: HFONT) {
    let (tw, th) = paint_gdi::measure(hdc, label, font);
    if tw <= 0 {
        return;
    }
    let b = bubble_rect(item, tw, th, tk);
    let rad = tk.radius(b.bottom - b.top);
    glass::card(
        hdc,
        &b,
        rad,
        skin.surface(Surface::Popup),
        skin.border(BorderRole::Soft),
        0,
    );
    let tr = RECT {
        left: b.left + tk.space(Space::Sm),
        top: b.top,
        right: b.right - tk.space(Space::Sm),
        bottom: b.bottom,
    };
    paint_gdi::text(
        hdc,
        &tr,
        label,
        skin.text(TextRole::Primary),
        font,
        DT_SINGLELINE | DT_VCENTER,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::glass_skin;
    use crate::ui::control::Fill;

    fn item(current: bool, disabled: bool) -> Item<'static> {
        Item {
            id: 7,
            rect: RECT {
                left: 0,
                top: 0,
                right: 20,
                bottom: 20,
            },
            role: Role::ToolbarItem,
            icon: None,
            label: "预览",
            show_label: false,
            disabled,
            current,
        }
    }

    #[test]
    fn current_item_is_not_filled_like_selected() {
        let it = item(true, false);
        let st = state_for(&it, false);
        assert_eq!(st.fill(), Fill::Normal, "当前项只提亮图标，不许铺选中底");
    }

    #[test]
    fn hover_wins_over_current_but_not_over_disabled() {
        let it = item(true, false);
        assert_eq!(state_for(&it, true).fill(), Fill::Hover);
        let off = item(false, true);
        let st = state_for(&off, true);
        assert!(st.disabled);
        assert!(!st.hover, "禁用项不许响应悬停");
        assert_eq!(st.fill(), Fill::Disabled);
    }

    #[test]
    fn bubble_sits_above_and_stays_on_screen() {
        let tk = Tokens::new(1.0);
        let r = RECT {
            left: 0,
            top: 100,
            right: 24,
            bottom: 124,
        };
        let b = bubble_rect(r, 40, 14, &tk);
        assert!(b.bottom <= r.top, "气泡要在项上方，不挡图标");
        assert!(
            b.left >= tk.space(Space::Xs),
            "贴左边的那一项，气泡不许画出窗口"
        );
    }

    #[test]
    fn resolve_gives_no_face_for_toolbar_items() {
        let skin = glass_skin();
        let tk = Tokens::new(1.0);
        let on = skin.surface(Surface::Pane);
        let spec = paint_gdi::resolve(
            Role::ToolbarItem,
            Variant::Plain,
            &State::default(),
            &skin,
            &tk,
            24,
            on,
        );
        assert_eq!(spec.bg, None);
    }
}
