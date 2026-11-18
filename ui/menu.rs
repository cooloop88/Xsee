//! 菜单：一块面板 + 一串行。主窗、编辑窗、画布三处的弹层都走这一份。
//!
//! 行的状态只有四档：常态透明、悬停深色主题色、按下主题色本体、展开的父行用选中档。
//! 以前三处各写一遍，主窗铺标题栏主色、编辑窗铺标题栏主色、画布铺另一档灰，同一屏
//! 并排就露馅。几何也收在这里：行高 26（`theme::MENU_ROW_H`），分隔高 6，图标列与快捷键列的摆位
//! 全部按 `theme::MENU_*` 这一组既有令牌。

#![allow(unsafe_op_in_unsafe_fn)]

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    CreatePen, CreateSolidBrush, DT_CENTER, DT_LEFT, DT_RIGHT, DT_SINGLELINE, DT_VCENTER,
    DeleteObject, FillRect, HDC, HFONT, HGDIOBJ, LineTo, MoveToEx, PS_SOLID, Polygon, SelectObject,
};

use crate::glyphs::{self, Glyph};
use crate::theme::{self, Skin};
use crate::ui::control::{Role, State, Ui, Variant};
use crate::ui::paint_gdi;
use crate::ui::palette::{BorderRole, SkinRoles, Surface, icon_ink};
use crate::ui::tokens::Tokens;

/// 一行菜单。`sep` 为真时是分隔线，`id` / `label` / `key` 都不参与绘制。
pub struct Row<'a> {
    pub id: usize,
    pub label: &'a str,
    pub key: &'a str,
    pub icon: Option<&'static Glyph>,
    pub sep: bool,
    pub submenu: bool,
    pub checked: bool,
    /// 勾画在行末而不是左侧图标列：图标与勾要同时出现时用这一档。
    pub check_end: bool,
    pub disabled: bool,
}

impl Row<'_> {
    /// 分隔行的唯一构造：只有这一个字段有意义，别的都置空，免得调用方各自填。
    pub fn separator() -> Row<'static> {
        Row {
            id: 0,
            label: "",
            key: "",
            icon: None,
            sep: true,
            submenu: false,
            checked: false,
            check_end: false,
            disabled: false,
        }
    }
}

/// 面板底由谁画：磨砂浮层（主窗 / 编辑窗）或调用方自己铺实色（画布的分层窗）。
pub enum Chrome {
    Frost,
    /// 调用方已经铺好底、存好四角；这里只落行，收尾由 `ui::paint_px` 做。
    None,
}

/// 皮肤那几档只影响记号：细线皮肤画顶缘高光，色带皮肤画实心勾 / 三角。
/// 行本身的底色与字色不按皮肤分叉，否则同一份菜单换皮肤就换一套语义。
#[derive(Clone, Copy)]
pub struct Style {
    pub fine: bool,
    pub bands: bool,
}

impl Style {
    pub fn new(fine: bool, bands: bool) -> Style {
        Style { fine, bands }
    }
}

fn inside(r: &RECT, x: i32, y: i32) -> bool {
    r.right > r.left && r.bottom > r.top && x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

/// 菜单面板的 y 坐标 → 行下标。分隔线与禁用行不给命中，面板外也是。
/// 行的摆位与 [`draw_panel`] 同源：顶部先让 `MENU_INSET`，行高 26，分隔高 6。
/// 并入统一命中表后，各窗的点击都走 `Ui::id_at`，这把 y→下标是给「只知道纵坐标、
/// 手里没有逐行矩形」的弹层调用方留的（如按行的快捷跳转）；当前无此类宿主，
/// 保留为公开反查，不再有窗口自建行几何。
pub fn row_at(rect: &RECT, rows: &[Row], tk: &Tokens, y: i32) -> Option<usize> {
    let mut cy = rect.top + tk.px(theme::MENU_INSET);
    for (i, row) in rows.iter().enumerate() {
        let h = if row.sep {
            tk.px(theme::MENU_SEP_H)
        } else {
            tk.px(theme::MENU_ROW_H)
        };
        if y >= cy && y < cy + h {
            return (!row.sep && !row.disabled).then_some(i);
        }
        cy += h;
    }
    None
}

unsafe fn fill(hdc: HDC, r: &RECT, c: u32) {
    if r.right <= r.left || r.bottom <= r.top {
        return;
    }
    let b = CreateSolidBrush(theme::cref(c));
    let _ = FillRect(hdc, r, b);
    let _ = DeleteObject(HGDIOBJ(b.0));
}

/// 画一块菜单。`layout` 是与 `rows` 等长的行矩形（下标同 `rows`），调用方按需要量的
/// 字体与宽度排好；这里只负责状态、颜色和落笔。
///
/// `pt` 是指针，`keep` 是展开子菜单时父行的下标。行 id 用菜单命令号登记到 `ui`，
/// 分隔行与禁用行不登记。
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_panel(
    hdc: HDC,
    ui: &mut Ui,
    tk: &Tokens,
    skin: &Skin,
    chrome: Chrome,
    rect: &RECT,
    rows: &[Row],
    layout: &[(usize, RECT)],
    pt: (i32, i32),
    keep: Option<usize>,
    held: Option<usize>,
    font: HFONT,
    font_sm: HFONT,
    style: Style,
) {
    let on = skin.surface(Surface::Popup);
    match chrome {
        Chrome::Frost => {
            // 壳只有一处落笔：与对话框、编辑窗浮层、右键菜单同一支玻璃
            // （[`crate::ui::dialog::shell`] 认栏那一支 `Pane`）。菜单不再自己无条件磨砂。
            // 原先细线皮肤在这里补的顶缘高光（top+1 一条 Soft 边色）一并撤了：
            // shell 的 ring 四边已有发丝线，顶缘再画一道就是两像素黑边，
            // 浮在浅色底上尤其显眼（他 2026-11-10 报的黑线就是这一族）。
            crate::ui::dialog::shell(hdc, tk, skin, *rect, |hdc| {
                draw_rows(
                    hdc, ui, tk, skin, on, rows, layout, pt, keep, held, font, font_sm, style,
                );
            });
        }
        Chrome::None => {
            draw_rows(
                hdc, ui, tk, skin, on, rows, layout, pt, keep, held, font, font_sm, style,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_rows(
    hdc: HDC,
    ui: &mut Ui,
    tk: &Tokens,
    skin: &Skin,
    on: u32,
    rows: &[Row],
    layout: &[(usize, RECT)],
    pt: (i32, i32),
    keep: Option<usize>,
    held: Option<usize>,
    font: HFONT,
    font_sm: HFONT,
    style: Style,
) {
    let k = tk.k;
    let pad = tk.px(theme::MENU_SEP_PAD);
    let text_x = tk.menu_text_x();
    let key_right = tk.px(theme::MENU_RIGHT);
    let key_w = tk.px(theme::MENU_KEY_MAX);
    let icon_x = tk.px(theme::MENU_IC_X);

    for (idx, r) in layout {
        let Some(row) = rows.get(*idx) else { continue };
        if row.sep {
            fill(
                hdc,
                &RECT {
                    left: r.left + pad,
                    top: (r.top + r.bottom) / 2,
                    right: r.right - pad,
                    bottom: (r.top + r.bottom) / 2 + 1,
                },
                skin.border(BorderRole::Soft),
            );
            continue;
        }

        // 每行按自己的行高当图标上限：菜单行高 26/38，图标超行高时钳进盒里。
        let isz = tk.icon_fit(r.bottom - r.top);
        let hover = inside(r, pt.0, pt.1);
        let st = State {
            hover: hover && !row.disabled,
            pressed: hover && !row.disabled && held == Some(*idx),
            selected: keep == Some(*idx) && !row.disabled,
            disabled: row.disabled,
            focus: false,
        };
        if !row.disabled {
            ui.add(row.id, Role::MenuRow, Variant::Plain, *r, st);
        }

        let mut spec = paint_gdi::resolve(
            Role::MenuRow,
            Variant::Plain,
            &st,
            skin,
            tk,
            r.bottom - r.top,
            on,
        );
        if !st.hover && !st.pressed && !st.selected {
            // 菜单行常态（含禁用）没有自己的底：面板就是底，铺一块就等于每行坐在牌子上。
            spec.bg = None;
            spec.border = None;
        }
        paint_gdi::paint(hdc, r, &spec, None, font);

        let ink = if row.disabled {
            skin.text(crate::ui::palette::TextRole::Disabled)
        } else {
            spec.text
        };

        // 勾与图标共用左边那一列：勾上的行画勾，图标让位。
        let icon_bg = if spec.bg.is_some() {
            spec.bg.unwrap_or(on)
        } else {
            on
        };
        let ck = RECT {
            left: r.left + icon_x,
            top: r.top,
            right: r.left + icon_x + tk.px(theme::MENU_IC_W),
            bottom: r.bottom,
        };
        let cc = icon_ink(skin, st.fill(), icon_bg);
        // 左边那一格：没有行末勾的才把勾画在这里，否则留给图标。
        if row.checked && !row.check_end {
            draw_check(hdc, &ck, style, cc, font_sm, k);
        }
        if let Some(g) = row.icon {
            // 图标与勾共用同一支三态墨：常态黑档、悬停主题色、选中压在实底上取白档。
            let gink = icon_ink(skin, st.fill(), icon_bg);
            glyphs::paint(
                hdc,
                g,
                r.left + icon_x,
                (r.top + r.bottom - isz) / 2,
                isz,
                gink,
                icon_bg,
            );
        }
        // 图标与勾并存时，勾让到行末，避免压在图形上两样都看不清。
        if row.checked && row.check_end {
            let qr = RECT {
                left: r.right - tk.px(20.0),
                top: r.top,
                right: r.right - tk.px(4.0),
                bottom: r.bottom,
            };
            draw_check(hdc, &qr, style, cc, font_sm, k);
        }

        let lr = RECT {
            left: r.left + text_x,
            top: r.top + spec.dy,
            right: r.right - key_right,
            bottom: r.bottom + spec.dy,
        };
        paint_gdi::text(
            hdc,
            &lr,
            row.label,
            ink,
            font,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER,
        );

        if !row.key.is_empty() {
            let kr = RECT {
                left: r.right - key_right - key_w,
                top: r.top + spec.dy,
                right: r.right - key_right,
                bottom: r.bottom + spec.dy,
            };
            // 稿子 `.mi s` 的快捷键是 `--ink3`（我们的禁用档 `off`），不是次文；
            // 指上去才跟着换 OnAccent。
            let kc = if st.hover || st.pressed || st.selected {
                spec.text
            } else {
                skin.text(crate::ui::palette::TextRole::Disabled)
            };
            paint_gdi::text(
                hdc,
                &kr,
                row.key,
                kc,
                font_sm,
                DT_RIGHT | DT_SINGLELINE | DT_VCENTER,
            );
        }

        if row.submenu {
            let ar = RECT {
                left: r.right - tk.px(14.0),
                top: r.top,
                right: r.right - tk.px(2.0),
                bottom: r.bottom,
            };
            if style.fine || style.bands {
                tri(
                    hdc,
                    (ar.left + ar.right) / 2,
                    (ar.top + ar.bottom) / 2,
                    (3.2 * k) as i32,
                    if st.hover || st.selected {
                        spec.text
                    } else {
                        skin.text(crate::ui::palette::TextRole::Disabled)
                    },
                );
            } else {
                paint_gdi::text(
                    hdc,
                    &ar,
                    "▸",
                    spec.text,
                    font_sm,
                    DT_CENTER | DT_SINGLELINE | DT_VCENTER,
                );
            }
        }
    }
}

/// 勾选记号：色带皮肤用两段折线，其余皮肤用 ✓ 字。位置由调用方给（图标列或行末）。
unsafe fn draw_check(hdc: HDC, r: &RECT, style: Style, c: u32, font_sm: HFONT, k: f64) {
    if style.bands {
        tick(hdc, (r.left + r.right) / 2, (r.top + r.bottom) / 2, c, k);
    } else {
        paint_gdi::text(
            hdc,
            r,
            "✓",
            c,
            font_sm,
            DT_CENTER | DT_SINGLELINE | DT_VCENTER,
        );
    }
}

/// 细线皮肤那枚勾：两段 1px 折线，和主窗原来 `tick` 同一套比例。
unsafe fn tick(hdc: HDC, cx: i32, cy: i32, c: u32, k: f64) {
    let u = k.max(1.0);
    let pen = CreatePen(PS_SOLID, (1.5 * u).round() as i32, theme::cref(c));
    let old = SelectObject(hdc, HGDIOBJ(pen.0));
    let (x1, y1) = (cx - (3.2 * u) as i32, cy);
    let (x2, y2) = (cx - (1.0 * u) as i32, cy + (2.6 * u) as i32);
    let (x3, y3) = (cx + (3.4 * u) as i32, cy - (2.8 * u) as i32);
    let _ = MoveToEx(hdc, x1, y1, None);
    let _ = LineTo(hdc, x2, y2);
    let _ = LineTo(hdc, x3, y3);
    SelectObject(hdc, old);
    let _ = DeleteObject(HGDIOBJ(pen.0));
}

/// 细线 / 色带皮肤那枚子菜单三角：实心，朝右。
unsafe fn tri(hdc: HDC, cx: i32, cy: i32, r: i32, c: u32) {
    let pts = [
        POINT { x: cx + r, y: cy },
        POINT {
            x: cx - r,
            y: cy - (r * 4) / 5,
        },
        POINT {
            x: cx - r,
            y: cy + (r * 4) / 5,
        },
    ];
    let brush = CreateSolidBrush(theme::cref(c));
    let pen = CreatePen(PS_SOLID, 1, theme::cref(c));
    let ob = SelectObject(hdc, HGDIOBJ(brush.0));
    let op = SelectObject(hdc, HGDIOBJ(pen.0));
    let _ = Polygon(hdc, &pts);
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    let _ = DeleteObject(HGDIOBJ(brush.0));
    let _ = DeleteObject(HGDIOBJ(pen.0));
}

/// 面板总高：上内衬 + 每行（分隔行按 `MENU_SEP_H`）。
/// 宿主：`bin/browse.rs` 的两个组合框弹层（算法、覆盖方式）与工具栏 ▾ 的主/子弹层，
/// 都拿它定面板下沿。
pub fn panel_height(rows: &[Row], tk: &Tokens) -> i32 {
    let mut h = tk.px(theme::MENU_INSET_Y);
    for row in rows {
        h += if row.sep {
            tk.px(theme::MENU_SEP_H)
        } else {
            tk.px(theme::MENU_ROW_H)
        };
    }
    h
}

/// 菜单一行的实际高度：皮肤给了 `menu.row_h` 就用它（稿子 26），没给也落 26 这一档。
pub fn menu_row_h(tk: &Tokens, skin: &Skin) -> i32 {
    if skin.menu_row_h > 0 {
        tk.px(skin.menu_row_h as f64)
    } else {
        tk.px(theme::MENU_ROW_H)
    }
}

/// 菜单行左右（以及面板顶部）的内衬：皮肤给了 `menu.inset` 就是稿子的 6，
/// 没给时行横贯整条（0）；上内衬另走老口径 `MENU_INSET`。
pub fn menu_pad(tk: &Tokens, skin: &Skin) -> i32 {
    if skin.menu_inset > 0 {
        tk.px(skin.menu_inset as f64)
    } else {
        0
    }
}

/// 面板顶部到第一行的距离：稿子口径上下同宽，老口径只让 `MENU_INSET`。
pub fn menu_top_pad(tk: &Tokens, skin: &Skin) -> i32 {
    if skin.menu_inset > 0 {
        menu_pad(tk, skin)
    } else {
        tk.px(theme::MENU_INSET)
    }
}

/// 按皮肤量面板总高：皮肤没配形状档就原样走 [`panel_height`]。
pub fn panel_height_skin(rows: &[Row], tk: &Tokens, skin: &Skin) -> i32 {
    if skin.menu_row_h == 0 && skin.menu_inset == 0 {
        return panel_height(rows, tk);
    }
    let rh = menu_row_h(tk, skin);
    let mut h = if skin.menu_inset > 0 {
        menu_pad(tk, skin) * 2
    } else {
        tk.px(theme::MENU_INSET_Y)
    };
    for row in rows {
        h += if row.sep {
            tk.px(theme::MENU_SEP_H)
        } else {
            rh
        };
    }
    h
}

/// 全软件唯一圆角在菜单里的落点（供调用方算面板半径，不再各自写数值）。
/// 宿主：`refwin.rs` 的右键弹层面板。
pub fn panel_radius(tk: &Tokens) -> i32 {
    tk.radius_of()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows() -> [Row<'static>; 3] {
        [
            Row {
                id: 1,
                label: "打开",
                key: "",
                icon: None,
                sep: false,
                submenu: false,
                checked: false,
                check_end: false,
                disabled: false,
            },
            Row::separator(),
            Row {
                id: 2,
                label: "删除",
                key: "",
                icon: None,
                sep: false,
                submenu: false,
                checked: false,
                check_end: false,
                disabled: true,
            },
        ]
    }

    #[test]
    fn row_at_skips_separators_and_disabled_rows() {
        let tk = Tokens::new(1.0);
        let rc = RECT {
            left: 0,
            top: 0,
            right: 200,
            bottom: 200,
        };
        let rows = rows();
        assert_eq!(row_at(&rc, &rows, &tk, 10), Some(0));
        assert_eq!(row_at(&rc, &rows, &tk, 26 + 3), None); // 分隔线
        assert_eq!(row_at(&rc, &rows, &tk, 26 + 6 + 10), None); // 禁用行
        assert_eq!(row_at(&rc, &rows, &tk, 500), None); // 面板外
    }

    #[test]
    fn panel_height_counts_separators_and_inset() {
        let tk = Tokens::new(1.0);
        let rows = rows();
        assert_eq!(panel_height(&rows, &tk), 4 + 26 + 6 + 26);
    }
}
