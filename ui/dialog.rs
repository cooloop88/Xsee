//! 对话框与浮层外壳：一条标题条、一枚 ✕、一排按钮。
//!
//! 主窗十几种对话框、编辑窗十层浮层、画布说明卡，原先各写一份 ✕ 和一条标题条，
//! 于是同一个软件的关闭钮有三个大小、标题条有两个高度。这里立成一处：
//! 标题条高度、✕ 的摆位、按钮排的间距**只在 `ui/dialog` 里有数**。
//!
//! 关闭**不铺红**：三支红已按定案全撤，关闭与别处悬停走同一档，只靠图标和位置区分。

#![allow(unsafe_op_in_unsafe_fn)]

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{DT_SINGLELINE, DT_VCENTER, HDC, HFONT};

use crate::glass;
use crate::glyphs;
use crate::theme::Skin;
use crate::ui::control::{Role, State, Ui, Variant};
use crate::ui::paint_gdi;
use crate::ui::palette::{BorderRole, IconRole, SkinRoles, Surface, TextRole};
use crate::ui::tokens::{Space, Tokens};

/// 标题条本体（可拖）的稳定 id。宿主自己的按钮 id 从别的段取，不与之相撞。
pub const ID_TITLEBAR: usize = usize::MAX - 1;
/// 右上角那枚 ✕ 的稳定 id。
pub const ID_CLOSE: usize = usize::MAX;

/// 标题条高度（设计 34）。主窗、编辑窗、说明卡同高。
pub fn titlebar_h(tk: &Tokens) -> i32 {
    tk.px(34.0)
}

/// ✕ 的方框：贴右上角，与标题条垂直居中。
pub fn close_rect(bar: RECT, tk: &Tokens) -> RECT {
    let d = tk.px(24.0).max(14);
    let right = bar.right - tk.space(Space::Sm);
    let top = (bar.top + bar.bottom - d) / 2;
    RECT {
        left: right - d,
        top,
        right,
        bottom: top + d,
    }
}

/// 只登记、不动笔：标题条与 ✕ 的命中先定下来，后面 `draw_titlebar` 再画。
///
/// 顺序是**先整条、后 ✕**：`Ui::hit()` 反序取最上层，所以 ✕ 压在标题条上面，
/// 点右上角不会变成拖窗。返回 `(标题条下标, ✕ 下标)`。
// 审计留档（2026-11-04）：暂无宿主。对话框仍自己登记标题条/✕ 的命中，
// 等对话框绘制迁移到本模块后接上。
pub fn draw_titlebar_reg(ui: &mut Ui, bar: RECT, tk: &Tokens, st: State) -> (usize, usize) {
    let close = close_rect(bar, tk);
    let a = ui.add(
        ID_TITLEBAR,
        Role::ToolbarItem,
        Variant::Plain,
        bar,
        State { hover: false, ..st },
    );
    let b = ui.add_hit(
        ID_CLOSE,
        Role::IconButton,
        Variant::Ghost,
        close,
        close,
        State { hover: false, ..st },
    );
    (a, b)
}

/// 按钮排。统一控件高度（`Tokens::ctrl_h`，默认 28）、等宽、右对齐、从右往左排——主行动钮在**最右**，
/// 这是对话框里唯一一条摆位规则。
pub fn btn_rects(right: i32, bottom: i32, count: usize, tk: &Tokens) -> Vec<RECT> {
    let w = tk.px(88.0).max(56);
    let gap = tk.space(Space::Sm);
    let h = tk.dlg_btn_h();
    let mut out: Vec<RECT> = Vec::with_capacity(count);
    let mut r = right;
    for _ in 0..count {
        out.push(RECT {
            left: r - w,
            top: bottom - h,
            right: r,
            bottom,
        });
        r -= w + gap;
    }
    out.reverse();
    out
}

/// 一排按钮里的一颗。
pub struct Btn<'a> {
    pub id: usize,
    pub label: &'a str,
}

/// 壳用哪一支玻璃：**就是栏那一支**（[`glass::of`]：`tint = sf.tint`、
/// `alpha = sf.opacity × 255` 的真透明度）。皮肤把主页的栏调成半透，顶条、左栏、
/// 右栏、底坞、右键菜单、各窗口的浮层一起真透出后面的内容。
pub fn shell_pane(skin: &Skin, k: f64) -> glass::Pane {
    glass::of(skin, k)
}

/// 壳的圆角：默认与栏同一个数（`Pane::radius`，来自 `g.radius`）；
/// 皮肤写了 `menu.radius` 才单独覆盖这一族浮层。
pub fn shell_radius(tk: &Tokens, skin: &Skin, p: &glass::Pane) -> i32 {
    if skin.menu_radius > 0 {
        tk.px(skin.menu_radius as f64)
    } else {
        p.radius.max(1)
    }
}

/// 壳的边色：默认与栏同一支（`Pane::edge`，`sf.edge` 没写就是派生的那档）；
/// 皮肤写了 `menu.edge` 才单独覆盖。
pub fn shell_edge(skin: &Skin, p: &glass::Pane) -> u32 {
    if skin.menu_edge != 0 {
        skin.menu_edge
    } else {
        p.edge
    }
}

/// 壳的**面**那一步：与栏同一支的面 + 只铺在本体外的落地影，返回用的圆角
/// （留给 [`shell_ring`] 描边）。
///
/// 对话框走 `shell_back` + `shell_ring` 这一对，因为它要在面和边**中间**插标题条；
/// 菜单和编辑窗浮层用 [`shell`] 那一锅端。两条路的圆角、边色、浓淡、磨砂度
/// 全部出自 [`shell_pane`] 那一支，不再各抄一份。
///
/// **面先铺、影后投**，和四栏的 `pane_clear_bg` 同一个顺序：`panel_face` 是从目标面
/// 上抄一块底再糊的，影要是先投，那一块底里就带着刚投下去的黑影，糊完再掺纱
/// 仍然是"背景 × 0.28"——弹层会比栏暗一大截（他 2026-11-10 报的"菜单和窗口的
/// 透明效果不一样"）。影改用 `drop_shadow_ring`（本体挖空），投在本体外面，
/// 可见的那圈与整块投完全一样，只是不再往自己脸上压。
pub unsafe fn shell_back(hdc: HDC, tk: &Tokens, skin: &Skin, rect: RECT) -> i32 {
    let p = shell_pane(skin, tk.k);
    let rad = shell_radius(tk, skin, &p);
    if rect.right <= rect.left || rect.bottom <= rect.top {
        return rad;
    }
    let mut face = p;
    face.radius = rad;
    // 对话框是画在主窗缓冲里的浮层，壳底下就是主窗那一层（空白层/四栏），
    // 所以壳面和菜单、四栏走**同一支真 alpha**：`sf.tint` + `sf.opacity×255`。
    // 不再用 `solid_face` 预合成一块固定实色——那样拖动「表面不透明度」时
    // 设置窗、转换窗这些对话框纹丝不动，还平白多出一块板底。
    glass::panel_face(hdc, &rect, &face);
    glass::drop_shadow_ring(hdc, &rect, rad, tk.k);
    rad
}

/// [`shell_back`] 的糊影版：影照投，面从一张**已经糊好的整屏糊影**里取。
///
/// 拖动浮层时用它。位置每帧都在变，磨砂必须跟着位置变（把上一帧的像素整块搬过去
/// 就是"玻璃不重绘"，看得见）；但背景在拖动期间一动不动，糊一次整屏就够所有帧用。
pub unsafe fn shell_back_frost(
    hdc: HDC,
    tk: &Tokens,
    skin: &Skin,
    rect: RECT,
    f: &glass::Frost,
) -> i32 {
    let p = shell_pane(skin, tk.k);
    let rad = shell_radius(tk, skin, &p);
    if rect.right <= rect.left || rect.bottom <= rect.top {
        return rad;
    }
    let mut face = p;
    face.radius = rad;
    glass::panel_face_frost(hdc, &rect, &face, f);
    glass::drop_shadow_ring(hdc, &rect, rad, tk.k);
    rad
}

/// 壳的**边**那一步：一圈细边。`rad` 用 [`shell_back`] 返回的那个，两半才是同一档。
pub unsafe fn shell_ring(hdc: HDC, tk: &Tokens, skin: &Skin, rect: RECT, rad: i32) {
    if rect.right <= rect.left || rect.bottom <= rect.top {
        return;
    }
    let p = shell_pane(skin, tk.k);
    glass::border(hdc, &rect, rad, shell_edge(skin, &p));
}

/// 浮层外壳的**唯一落笔**：影子 + 面 + 内容 + 边，四步一锅端，认栏那一支玻璃。
///
/// 下拉菜单、右键菜单、编辑窗浮层**都必须走这一处**：以前对话框自己抄一遍
/// `drop_shadow`+`frosted`+`border`、菜单另走一份无条件磨砂，于是主页的栏换成
/// 实底之后菜单照旧糊——同一个皮肤两个读数。
/// 内容在 `draw` 里画，坐标仍是窗口坐标（面先铺好，内容压在面上）。
pub unsafe fn shell<F: FnOnce(HDC)>(hdc: HDC, tk: &Tokens, skin: &Skin, rect: RECT, draw: F) {
    shell_ex(hdc, tk, skin, rect, None, draw);
}

/// [`shell`] 的拖动版：`frost` 在场时面从这张**拖动前烘好的整屏糊影**按当前位置取，
/// 不再从目标 DC 现抓底。编辑窗拖动时离屏缓冲只画脏区，现抓底会抓到没画过的空像素，
/// 看着就是一块跟着浮层走的纯色板（主窗口早先也踩过，靠这一支修的）。
/// 其余三步（影、内容、边）和 [`shell`] 逐字共用，静止/拖动同一张脸。
pub unsafe fn shell_ex<F: FnOnce(HDC)>(
    hdc: HDC,
    tk: &Tokens,
    skin: &Skin,
    rect: RECT,
    frost: Option<&glass::Frost>,
    draw: F,
) {
    let p = shell_pane(skin, tk.k);
    let rad = shell_radius(tk, skin, &p);
    let edge = shell_edge(skin, &p);
    if rect.right <= rect.left || rect.bottom <= rect.top {
        draw(hdc);
        return;
    }
    let mut face = p;
    face.radius = rad;
    match frost {
        Some(f) => glass::panel_face_frost(hdc, &rect, &face, f),
        None => glass::panel_face(hdc, &rect, &face),
    }
    // 影在本体外面（`drop_shadow_ring` 挖空本体），投在面之后、内容之前：
    // 顺序见 `shell_back` 那段注释——影先进糊影源，面就被自己的影压暗一档。
    glass::drop_shadow_ring(hdc, &rect, rad, tk.k);
    draw(hdc);
    glass::ring(hdc, &rect, rad, edge);
}

/// [`shell`] 的**无影版**：面 + 内容 + 边三步，不投落地影。
///
/// 主层右键/下拉菜单的独立浮层窗缩到面板本体大小（2026-11-11 他拍板"只绘制
/// 菜单框内的"）：影没有地方画，改由主窗在自己的缓冲里按面板矩形投
/// （`render_into` 浮层段），影随主窗当下状态走，不再有"打开那一刻的桌面
/// 快照"这层冻结物。菜单窗自己的壳照旧要面和边，只是影这一步不在了。
pub unsafe fn shell_face<F: FnOnce(HDC)>(hdc: HDC, tk: &Tokens, skin: &Skin, rect: RECT, draw: F) {
    shell_face_ex(hdc, tk, skin, rect, false, None, draw);
}

/// [`shell_face`] 的**带影版**：面 → 影 → 内容 → 边，和 [`shell`] 同序。
/// 子层菜单窗比面板大一圈影余量，影就画在这扇窗自己的首帧里，和面板一起
/// 合成完再露窗——打开时不会先看到影、后看到菜单。
pub unsafe fn shell_face_shadow<F: FnOnce(HDC)>(
    hdc: HDC,
    tk: &Tokens,
    skin: &Skin,
    rect: RECT,
    draw: F,
) {
    shell_face_ex(hdc, tk, skin, rect, true, None, draw);
}

/// [`shell_face`] 的**预烘糊影版**：面从打开那一刻按主窗表面烘好的那张糊影里取。
/// 独立浮层窗（右键/▾/下拉菜单）自己的缓冲只有面板那么大，按目标面现抓底
/// 抓不到面板外面那圈邻居；烘的时候在主窗表面连同邻居一起糊，取的地方就
/// 与左栏展开、对话框浮层完全同一支，浓淡一像素不差。
pub unsafe fn shell_face_frost<F: FnOnce(HDC)>(
    hdc: HDC,
    tk: &Tokens,
    skin: &Skin,
    rect: RECT,
    frost: &glass::Frost,
    draw: F,
) {
    shell_face_ex(hdc, tk, skin, rect, false, Some(frost), draw);
}

/// [`shell_face_shadow`] 的**预烘糊影版**（子层菜单：影与面同一扇窗首帧）。
pub unsafe fn shell_face_frost_shadow<F: FnOnce(HDC)>(
    hdc: HDC,
    tk: &Tokens,
    skin: &Skin,
    rect: RECT,
    frost: &glass::Frost,
    draw: F,
) {
    shell_face_ex(hdc, tk, skin, rect, true, Some(frost), draw);
}

unsafe fn shell_face_ex<F: FnOnce(HDC)>(
    hdc: HDC,
    tk: &Tokens,
    skin: &Skin,
    rect: RECT,
    shadow: bool,
    frost: Option<&glass::Frost>,
    draw: F,
) {
    let p = shell_pane(skin, tk.k);
    let rad = shell_radius(tk, skin, &p);
    let edge = shell_edge(skin, &p);
    if rect.right <= rect.left || rect.bottom <= rect.top {
        draw(hdc);
        return;
    }
    let mut face = p;
    face.radius = rad;
    match frost {
        Some(f) => glass::panel_face_frost(hdc, &rect, &face, f),
        None => glass::panel_face(hdc, &rect, &face),
    }
    // 面先铺、影后投：`panel_face` 从目标面抄底再糊，影先投会把面压暗一档
    // （见 `glass::pane` 的注释）。子层窗带影时就走这一档。
    if shadow {
        glass::drop_shadow_ring(hdc, &rect, rad, tk.k);
    }
    draw(hdc);
    glass::ring(hdc, &rect, rad, edge);
}

/// 对话框壳：圆角 `Frame`、弹层底、一圈细边。
// 审计留档（2026-11-04）：暂无宿主。对话框边框仍自己画，等对话框绘制迁移后接上。
pub unsafe fn draw_frame(hdc: HDC, tk: &Tokens, skin: &Skin, rect: RECT) {
    if rect.right <= rect.left || rect.bottom <= rect.top {
        return;
    }
    let rad = tk.radius(rect.bottom - rect.top);
    glass::card(
        hdc,
        &rect,
        rad,
        skin.surface(Surface::Popup),
        skin.border(BorderRole::Soft),
        0,
    );
}

/// 标题条：一条发丝 + 一行字。那条底归磨砂（三个数），这里只画线与字。
// 审计留档（2026-11-04）：暂无宿主。标题条仍由各对话框自己画，
// 等对话框绘制迁移到本模块后接上。
pub unsafe fn draw_titlebar(
    hdc: HDC,
    tk: &Tokens,
    skin: &Skin,
    bar: RECT,
    title: &str,
    font: HFONT,
) {
    if bar.right <= bar.left || bar.bottom <= bar.top {
        return;
    }
    let w = tk.px(1.0).max(1);
    let line = RECT {
        left: bar.left,
        top: bar.bottom - w,
        right: bar.right,
        bottom: bar.bottom,
    };
    let br = windows::Win32::Graphics::Gdi::CreateSolidBrush(crate::theme::cref(
        skin.border(BorderRole::Hair),
    ));
    let _ = windows::Win32::Graphics::Gdi::FillRect(hdc, &line, br);
    let _ =
        windows::Win32::Graphics::Gdi::DeleteObject(windows::Win32::Graphics::Gdi::HGDIOBJ(br.0));
    let tr = RECT {
        left: bar.left + tk.space(Space::Md),
        top: bar.top,
        right: close_rect(bar, tk).left - tk.space(Space::Xs),
        bottom: bar.bottom,
    };
    paint_gdi::text(
        hdc,
        &tr,
        title,
        skin.text(TextRole::Primary),
        font,
        DT_SINGLELINE | DT_VCENTER,
    );
}

/// 右上角那枚 ✕。悬停走同一档，**不是红色**。
pub unsafe fn draw_close(hdc: HDC, tk: &Tokens, skin: &Skin, rect: RECT, st: State, on: u32) {
    let spec = paint_gdi::resolve(
        Role::IconButton,
        Variant::Ghost,
        &st,
        skin,
        tk,
        rect.bottom - rect.top,
        on,
    );
    paint_gdi::paint(hdc, &rect, &spec, None, HFONT::default());
    // ✕ 大小唯一来源 `g.icon`，方框只作上限（默认 18 → 与原 0.42×框逐像素一致）。
    let gsz = tk.icon_fit((rect.right - rect.left).min(rect.bottom - rect.top));
    let u = (gsz as f64 * 0.68 / 6.0).max(0.5);
    let x = (rect.left + rect.right) / 2 - (u * 3.5) as i32;
    let y = (rect.top + rect.bottom) / 2 - (u * 3.5) as i32;
    let ink = if st.disabled {
        skin.icon(IconRole::Disabled)
    } else {
        spec.icon.unwrap_or(spec.text)
    };
    glyphs::stroke_svg(hdc, x, y, u, ink, 1.4, "M0.5 0.5 6.5 6.5 M6.5 0.5 0.5 6.5");
}

/// 按钮排的落笔与登记。返回排好的矩形，宿主按同一个顺序取 `Btn` 的 id 就能对上。
///
/// 这里只剩「等宽 / 右对齐 / 间距」的排列；每一颗的高度、底、边、字都调
/// [`crate::ui::kit::action_button`] 那一处——与转换页、主窗对话框、编辑窗同源。
pub unsafe fn draw_btn_row(
    hdc: HDC,
    ui: &mut Ui,
    tk: &Tokens,
    skin: &Skin,
    on: u32,
    right: i32,
    bottom: i32,
    btns: &[Btn],
    pt: (i32, i32),
    font: HFONT,
) -> Vec<RECT> {
    let rects = btn_rects(right, bottom, btns.len(), tk);
    for (b, slot) in btns.iter().zip(rects.iter()) {
        let (r, st, variant) =
            crate::ui::kit::action_button(hdc, tk, skin, *slot, b.label, true, font, on, pt);
        ui.add(b.id, Role::Button, variant, r, st);
    }
    rects
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::glass_skin;

    fn bar() -> RECT {
        RECT {
            left: 0,
            top: 0,
            right: 400,
            bottom: 34,
        }
    }

    fn id_at(ui: &Ui, x: i32, y: i32) -> Option<usize> {
        ui.hit(x, y).map(|i| ui.controls[i].id)
    }

    #[test]
    fn titlebar_is_dragable_and_close_is_its_own_hit() {
        let tk = Tokens::new(1.0);
        let mut ui = Ui::new();
        draw_titlebar_reg(&mut ui, bar(), &tk, State::default());
        assert_eq!(id_at(&ui, 10, 10), Some(ID_TITLEBAR), "标题条本体 = 可拖");
        assert_ne!(
            id_at(&ui, 380, 10),
            Some(ID_TITLEBAR),
            "右上角那枚 ✕ 不吞进整条"
        );
        assert_eq!(id_at(&ui, 380, 10), Some(ID_CLOSE));
    }

    #[test]
    fn close_box_sits_inside_the_bar() {
        let tk = Tokens::new(1.25);
        let b = bar();
        let c = close_rect(b, &tk);
        assert!(c.right <= b.right && c.left >= b.left);
        assert!(c.top >= b.top && c.bottom <= b.bottom);
    }

    #[test]
    fn btn_row_matches_unified_ctrl_height_and_primary_is_last() {
        let tk = Tokens::new(1.0);
        let row = btn_rects(400, 300, 2, &tk);
        assert_eq!(row[0].bottom - row[0].top, tk.ctrl_h());
        assert_eq!(row.len(), 2);
        assert!(row[1].left > row[0].left, "从左到右排；主行动钮取最后一颗");
        assert_eq!(row[1].right, 400, "最右那一颗贴着右边距");
    }

    #[test]
    fn btn_row_height_follows_dpi() {
        let tk = Tokens::new(1.5);
        let row = btn_rects(400, 300, 1, &tk);
        assert_eq!(row[0].bottom - row[0].top, tk.dlg_btn_h());
        assert!(row[0].bottom - row[0].top > crate::ui::tokens::DLG_BTN_H);
    }

    /// 壳的圆角与边色必须**与栏同一支**：皮肤没单独给浮层键时，读数就是栏那一支的数。
    #[test]
    fn shell_takes_radius_and_edge_from_the_same_pane_as_the_bars() {
        let tk = Tokens::new(1.0);
        let mut sk = glass_skin();
        let p = shell_pane(&sk, tk.k);
        sk.menu_radius = 0;
        assert_eq!(
            shell_radius(&tk, &sk, &p),
            p.radius.max(1),
            "没单给圆角 → 与栏同一个数"
        );
        sk.menu_radius = 18;
        assert_eq!(shell_radius(&tk, &sk, &p), 18, "皮肤单给浮层圆角才覆盖");
        sk.menu_edge = 0;
        assert_eq!(shell_edge(&sk, &p), p.edge, "没单给边色 → 与栏同一支");
        sk.menu_edge = 0x11_2233;
        assert_eq!(shell_edge(&sk, &p), 0x11_2233);
    }

    /// 一支玻璃同时管住栏和弹层：壳不许自己另挑面色或另定磨砂度。
    #[test]
    fn one_glass_setting_drives_both_the_bars_and_the_shell() {
        let tk = Tokens::new(1.0);
        let sk = glass_skin();
        let p = shell_pane(&sk, tk.k);
        let want = glass::of(&sk, tk.k);
        assert_eq!(p.tint, want.tint, "壳的面色 = 栏的面色（`sf.tint`）");
        assert_eq!(
            p.alpha, want.alpha,
            "壳的 alpha = 栏的 alpha（`sf.opacity` × 255，真透明）"
        );
        assert_eq!(p.blur, want.blur, "壳的磨砂度 = 栏那一档");
    }

    #[test]
    fn close_is_not_red() {
        // 关闭钮的颜色只能来自角色；这条防的是有人回头给它写一支红
        let sk = glass_skin();
        let tk = Tokens::new(1.0);
        let st = State {
            hover: true,
            ..State::default()
        };
        let spec = paint_gdi::resolve(
            Role::IconButton,
            Variant::Ghost,
            &st,
            &sk,
            &tk,
            24,
            sk.surface(Surface::Pane),
        );
        let (r, g, b) = (
            (spec.icon.unwrap() >> 16) & 0xff,
            (spec.icon.unwrap() >> 8) & 0xff,
            spec.icon.unwrap() & 0xff,
        );
        assert!(!(r > g + 40 && r > b + 40), "关闭钮不许出现红色倾向");
    }
}
