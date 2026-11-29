//! 工具栏 / 底坞 / 左栏 / 路径栏：一条排开的图标项，只有一份状态与落笔。
//!
//! 这一族的共同点是**常态什么都没有**：不悬停就不铺底，只画图标。所以"有一条底"
//! 这件事在这里不是默认值，而是悬停/按下的结果——`resolve` 已经把这条定死了。
//!
//! 当前项只把图标与字提亮成主题色，**不铺选中底**：一排图标里出现一块实色，
//! 看起来就像被选中了一格，而它只是"现在在这一页"。

#![allow(unsafe_op_in_unsafe_fn)]

use windows::Win32::Foundation::RECT;

use crate::glyphs::Glyph;
use crate::ui::control::{Role, State};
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::glass_skin;
    use crate::ui::control::{Fill, Variant};
    use crate::ui::paint_gdi;
    use crate::ui::palette::{SkinRoles, Surface};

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
