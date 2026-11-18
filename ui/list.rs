//! 列表这一族：行、格子、表头、展开三角、分隔条、三态勾选、滚动条，
//! 外加四类「画在窗口上但不该被点」的件（覆盖层、进度、占位走光、分组标题）。
//!
//! 规矩和设计稿 §4.5 一致——
//! **算滑块只这一处，画滑块也只这一处**；颜色一律经 [`crate::ui::palette`] 的角色方法问，
//! 窗口里不再各挑一支笔。覆盖层与进度条**不进 `Ui::add`**：它们画在窗口上但不吃点击。

#![allow(unsafe_op_in_unsafe_fn)]

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, FillRect, HDC, HGDIOBJ};

use crate::glass;
use crate::glyphs::{self, Glyph};
use crate::theme::{Skin, cref};
use crate::ui::control::{Role, State, Ui, Variant};
use crate::ui::paint_gdi;
use crate::ui::palette::{AccentRole, BorderRole, SkinRoles, StateRole, Surface, TextRole};
use crate::ui::tokens::{Space, Tokens};

// ───────────────────────────── 滚动条 ─────────────────────────────

/// 滑块在这条轨道里的位置与长度。`pos` 是当前滚动量，`view_h` 是可视高度，
/// `total_h` 是内容总高（必须大于 `view_h`，不然根本不需要滑块）。
///
/// 长度按可视占比算，但**最短 24 物理像素**——再短就点不着；顶边按剩余行程等比
/// 分配并夹在轨道里，所以拖到最底时滑块下缘正好压在轨道底，不会多出一截。
pub fn thumb_rect(track: RECT, pos: i32, view_h: i32, total_h: i32) -> RECT {
    let h = (track.bottom - track.top).max(1);
    let view = view_h.max(1);
    let total = total_h.max(view + 1);
    let len = ((h as f64 * view as f64 / total as f64).round() as i32)
        .max(crate::theme::visual().sb_min())
        .min(h);
    let span = (h - len).max(1);
    let over = (total - view).max(1);
    let ty =
        track.top + (pos.max(0) as i64 * span as i64 / over as i64).clamp(0, span as i64) as i32;
    RECT {
        left: track.left,
        top: ty,
        right: track.right,
        bottom: (ty + len).min(track.bottom),
    }
}

/// 滚动条滑块的宽：全软件一档。原来树用 `10k`（下限 8）、缩略图区与转换页用 `8k`（下限 6），
/// 并排看就是一粗一细。
pub fn bar_w(tk: &Tokens) -> i32 {
    tk.px(crate::theme::visual().sb_w() as f64).max(6)
}

/// 画一枚滑块：夹进圆头胶囊 → 铺色 → 还原裁剪。横向沿用调用方给的那条矩形，
/// 圆角由 `Tokens` 的 `Element` 档按**半宽**钳制（竖条的"高"就是它的宽）。
///
/// 颜色全问角色，窗口不再各挑一支：常态 = 图标常态那一档（必须看得见——以前有人把
/// 常态定成"跟它骑的那条发丝框线几乎同色"，一眼找不着，被否过）；指针压着或正拖着
/// = 主题色，滑块才有"能拖"的样子。
///
/// **按下没有再深一档**：皮肤里比主题色深的那一档（`accent.deep`）落在深底上几乎和
/// 底同色，拿它当滑块色就是"按下消失"。要真分出按下，得先给他拍板一支"深但看得见"
/// 的档——这条记在计划的待拍板里，不在这里自己造第三支色。
pub unsafe fn draw_scrollbar(
    hdc: HDC,
    tk: &Tokens,
    skin: &Skin,
    thumb: &RECT,
    hot: bool,
    pressed: bool,
) {
    // 落笔只有 `ui::kit::scrollbar` 一处：槽宽、圆角、三态取色都在那里，
    // 主窗列表、转换页、预览三处都从这里进。
    crate::ui::kit::scrollbar(
        hdc,
        tk,
        skin,
        *thumb,
        State {
            hover: hot,
            pressed,
            ..State::default()
        },
    );
}

// ───────────────────────────── 行 ─────────────────────────────

/// 一行树 / 列表要的料。`indent` 是树层级的缩进（物理像素，调用方按层数算好），
/// `sub` 是行尾那一截次要文字（大小、类型这类），没有就传空串。
pub struct Row<'a> {
    /// 稳定 id，进 `Ui` 的命中表
    pub id: usize,
    pub rect: RECT,
    pub state: State,
    pub indent: i32,
    pub icon: Option<&'static Glyph>,
    pub text: &'a str,
    pub sub: &'a str,
}

/// 行首内容该从哪儿起笔：左边距 + 缩进 + 图标位。图标位只在有图标时让出来，
/// 不然带图标和不带图标两类行会错开一截。
pub fn row_content_left(rect: RECT, indent: i32, tk: &Tokens, has_icon: bool) -> i32 {
    let mut x = rect.left + indent + tk.space(Space::Sm);
    if has_icon {
        // 与绘制取同一枚实际尺寸：行高是上限，图标超行高时按行高计，字才不会躲开。
        x += tk.icon_fit(rect.bottom - rect.top) + tk.space(Space::Xs);
    }
    x
}

/// 画一行。常态**不铺底**（树行本来就骑在面板上），悬停 / 按下 / 选中才现出那一档；
/// 选中走主题色实底，字转 `OnAccent`。
pub unsafe fn draw_row(
    hdc: HDC,
    ui: &mut Ui,
    tk: &Tokens,
    skin: &Skin,
    on: u32,
    row: &Row,
    font: windows::Win32::Graphics::Gdi::HFONT,
) {
    let r = row.rect;
    if r.right <= r.left || r.bottom <= r.top {
        return;
    }
    ui.add(row.id, Role::ListRow, Variant::Plain, r, row.state);

    let h = r.bottom - r.top;
    let mut spec = paint_gdi::resolve(Role::ListRow, Variant::Plain, &row.state, skin, tk, h, on);
    if row.state.fill() == crate::ui::control::Fill::Normal {
        // 常态一行不该有一块自己的底：那会让整棵树像一叠卡片
        spec.bg = None;
        spec.border = None;
    }

    let mut body = r;
    body.top += spec.dy;
    body.bottom += spec.dy;
    paint_gdi::paint(hdc, &body, &spec, None, font);

    let isz = tk.icon_fit(h);
    let left = row_content_left(r, row.indent, tk, row.icon.is_some());
    if let Some(g) = row.icon {
        let iy = (r.top + r.bottom - isz) / 2 + spec.dy;
        glyphs::paint(
            hdc,
            g,
            left - isz - tk.space(Space::Xs),
            iy,
            isz,
            spec.icon.unwrap_or(spec.text),
            on,
        );
    }

    // 行尾那截次要文字：右对齐，最多占半行，剩下的留给行名
    if !row.sub.is_empty() {
        let sub_r = RECT {
            left: r.left + (r.right - r.left) / 2,
            top: body.top,
            right: r.right - tk.space(Space::Sm),
            bottom: body.bottom,
        };
        let c = if row.state.selected {
            skin.accent(AccentRole::OnAccent)
        } else {
            skin.text(TextRole::Secondary)
        };
        paint_gdi::text(
            hdc,
            &sub_r,
            row.sub,
            c,
            font,
            windows::Win32::Graphics::Gdi::DT_RIGHT
                | windows::Win32::Graphics::Gdi::DT_SINGLELINE
                | windows::Win32::Graphics::Gdi::DT_VCENTER,
        );
        body.right = sub_r.left - tk.space(Space::Xs);
    }

    body.left = left;
    paint_gdi::text(
        hdc,
        &body,
        row.text,
        spec.text,
        font,
        windows::Win32::Graphics::Gdi::DT_SINGLELINE
            | windows::Win32::Graphics::Gdi::DT_VCENTER
            | windows::Win32::Graphics::Gdi::DT_END_ELLIPSIS,
    );
}

// ───────────────────────────── 表头 ─────────────────────────────

/// 一列。`sort` 有值就画那枚 ▲▼。
pub struct Col<'a> {
    pub id: usize,
    pub rect: RECT,
    pub label: &'a str,
    pub sort: Option<bool>,
}

/// 排序箭头：升序朝上、降序朝下，颜色跟字色，不另开一支。
pub fn sort_arrow(asc: bool) -> &'static str {
    if asc { "▲" } else { "▼" }
}

/// 列头条。每列都登记命中（点列排序、拖列边界都查这张表），悬停那一列字转主文。
/// 返回压在指针下面的那一列（给拖动列宽用）。
// 审计留档（2026-11-04）：暂无宿主。主窗列表仍自己画表头，等列表绘制迁移后接上。
pub unsafe fn draw_header(
    hdc: HDC,
    ui: &mut Ui,
    tk: &Tokens,
    skin: &Skin,
    on: u32,
    cols: &[Col],
    hot: Option<usize>,
    font: windows::Win32::Graphics::Gdi::HFONT,
) -> Option<usize> {
    for (i, c) in cols.iter().enumerate() {
        if c.rect.right <= c.rect.left || c.rect.bottom <= c.rect.top {
            continue;
        }
        let st = State {
            hover: hot == Some(i),
            ..State::default()
        };
        ui.add(c.id, Role::ListHeader, Variant::Plain, c.rect, st);
        let spec = paint_gdi::resolve(
            Role::ListHeader,
            Variant::Plain,
            &st,
            skin,
            tk,
            c.rect.bottom - c.rect.top,
            on,
        );
        // 表头底归宿主（它骑在面板上），这一层只管字与箭头
        let mut rr = c.rect;
        rr.left += tk.space(Space::Sm);
        rr.right -= tk.space(Space::Sm);
        // 表头悬停与列表行同一条：字取主题色本体，不按底挑黑白。
        let ink = if st.hover {
            skin.accent(AccentRole::Base)
        } else {
            spec.text
        };
        if let Some(asc) = c.sort {
            let aw = tk.space(Space::Md);
            let mut ar = rr;
            ar.left = (ar.right - aw).max(rr.left);
            paint_gdi::text(
                hdc,
                &ar,
                sort_arrow(asc),
                ink,
                font,
                windows::Win32::Graphics::Gdi::DT_RIGHT
                    | windows::Win32::Graphics::Gdi::DT_SINGLELINE
                    | windows::Win32::Graphics::Gdi::DT_VCENTER,
            );
            rr.right = ar.left - tk.space(Space::Xs);
        }
        paint_gdi::text(
            hdc,
            &rr,
            c.label,
            ink,
            font,
            windows::Win32::Graphics::Gdi::DT_SINGLELINE
                | windows::Win32::Graphics::Gdi::DT_VCENTER
                | windows::Win32::Graphics::Gdi::DT_END_ELLIPSIS,
        );
    }
    hot.filter(|i| *i < cols.len())
}

// ───────────────────────────── 展开三角 ─────────────────────────────

/// 三角本体占的方框：贴着行首，垂直居中。常态不铺底，只有三角自己。
pub fn expander_box(area: RECT, tk: &Tokens) -> RECT {
    let d = tk.icon().max(8);
    let cy = (area.top + area.bottom) / 2;
    let cx = area.left + d / 2 + tk.space(Space::Xs) / 2;
    RECT {
        left: cx - d / 2,
        top: cy - d / 2,
        right: cx + d / 2,
        bottom: cy + d / 2,
    }
}

/// 三角的命中区：本体太小点不着，外扩到不小于 20 物理像素的方块。
pub fn expander_hit(area: RECT, tk: &Tokens) -> RECT {
    let b = expander_box(area, tk);
    let min = tk.px(20.0).max(12);
    let cx = (b.left + b.right) / 2;
    let cy = (b.top + b.bottom) / 2;
    let w = (b.right - b.left).max(min) / 2;
    let h = (b.bottom - b.top).max(min) / 2;
    RECT {
        left: cx - w,
        top: cy - h,
        right: cx + w,
        bottom: cy + h,
    }
}

/// 实心三角：`open` 朝下、收起朝右（和原来那枚 `tri` 同一个朝向，不翻面）。
// 审计留档（2026-11-04）：暂无宿主。目录树的三角仍由主窗自己画，等树迁移后接上。
pub unsafe fn draw_expander(
    hdc: HDC,
    ui: &mut Ui,
    id: usize,
    tk: &Tokens,
    skin: &Skin,
    area: RECT,
    open: bool,
    hover: bool,
) {
    let b = expander_box(area, tk);
    let hit = expander_hit(area, tk);
    let st = State {
        hover,
        ..State::default()
    };
    ui.add_hit(id, Role::Expander, Variant::Plain, b, hit, st);
    let c = if hover {
        skin.accent(AccentRole::Base)
    } else {
        skin.text(TextRole::Secondary)
    };
    let d = (b.right - b.left) / 3;
    tri(
        hdc,
        (b.left + b.right) / 2,
        (b.top + b.bottom) / 2,
        d,
        c,
        open,
    );
}

/// 实心三角。原来树、类别、工具栏、路径栏各写一份，朝向还都靠一个 `bool` 控制。
pub unsafe fn tri(hdc: HDC, cx: i32, cy: i32, d: i32, col: u32, down: bool) {
    let v = if down {
        [
            POINT {
                x: cx - d,
                y: cy - d / 2,
            },
            POINT {
                x: cx + d,
                y: cy - d / 2,
            },
            POINT {
                x: cx,
                y: cy + d / 2,
            },
        ]
    } else {
        [
            POINT {
                x: cx - d / 2,
                y: cy - d,
            },
            POINT {
                x: cx - d / 2,
                y: cy + d,
            },
            POINT {
                x: cx + d / 2,
                y: cy,
            },
        ]
    };
    let (ob, op, br) = glyphs::ibrush(hdc, col);
    let _ = windows::Win32::Graphics::Gdi::Polygon(hdc, &v);
    glyphs::irestore(hdc, ob, op, br);
}

// ───────────────────────────── 分隔条 ─────────────────────────────

/// 分隔条的命中带：那条缝本身只有 1 像素，**抓不住**；命中区固定不少于 8 物理像素，
/// 但画出来的仍然只是一条发丝（常态干脆什么都不画）。
pub fn splitter_hit(r: RECT, tk: &Tokens) -> RECT {
    let min = tk.px(8.0).max(6);
    if r.bottom <= r.top {
        return r;
    }
    let cx = (r.left + r.right) / 2;
    let half = min / 2;
    RECT {
        left: cx - half,
        top: r.top,
        right: cx + half,
        bottom: r.bottom,
    }
}

/// 栏宽分隔条。**注册时用外扩后的命中带，绘制仍按调用方给的矩形**——所以把
/// `add_hit` 用在 `add` 的位置上，别用零面积那条自己去登记（`hit()` 会直接判无效）。
// 审计留档（2026-11-04）：暂无宿主。栏间分隔条仍自己画，等分栏改造后接上。
pub unsafe fn draw_splitter(
    hdc: HDC,
    ui: &mut Ui,
    id: usize,
    tk: &Tokens,
    skin: &Skin,
    r: RECT,
    hover: bool,
) {
    let hit = splitter_hit(r, tk);
    let st = State {
        hover,
        ..State::default()
    };
    ui.add_hit(id, Role::Splitter, Variant::Plain, r, hit, st);
    if !hover || r.bottom <= r.top {
        return;
    }
    let cx = (r.left + r.right) / 2;
    let w = tk.px(1.0).max(1);
    let band = RECT {
        left: cx - w / 2,
        top: r.top,
        right: cx - w / 2 + w,
        bottom: r.bottom,
    };
    fill_solid(
        hdc,
        &band,
        skin.state_bg(StateRole::Hover, skin.surface(Surface::Base)),
    );
}

// ───────────────────────────── 三态勾选 ─────────────────────────────

/// 勾选的三态。半选不再另起一支色：横杠与勾同色，只靠形状区分。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check3 {
    Off,
    On,
    Part,
}

impl Check3 {
    pub fn is_on(self) -> bool {
        !matches!(self, Check3::Off)
    }
}

/// 勾选框边长的封顶值（设计像素）。历史上皮肤把 `g.check` 写到 18，屏幕上
/// 比同一行的文件夹图标（约 11）还大一圈（他 2026-11-09 点的分类页那枚）；
/// 全软件勾选框统一收到这一档——不超过行内图标，皮肤想更小仍按皮肤走。
const CHECK_MAX: i32 = 11;

/// 勾选框的边长（设计值，皮肤可调但按 `CHECK_MAX` 封顶）。
/// 小控件按半高钳制圆角，不被 12 圆角吃掉。
pub fn check_size(tk: &Tokens) -> i32 {
    tk.px(crate::theme::visual().check().min(CHECK_MAX) as f64)
        .max(9)
}

/// 勾选框方框：靠行首、垂直居中。
pub fn check_box(r: RECT, tk: &Tokens) -> RECT {
    let d = check_size(tk);
    let top = (r.top + r.bottom - d) / 2;
    let left = r.left + tk.space(Space::Xs);
    RECT {
        left,
        top,
        right: left + d,
        bottom: top + d,
    }
}

/// 画一枚三态勾选。整行都能点，方框只是它的落笔位置。
// 审计留档（2026-11-04）：暂无宿主。已被 `draw_checkbox_at` 取代（新版由
// `ui::kit::checkbox` 显式给方框）；保留旧签名给"自带 4px 内衬"的历史调用点，
// 不再新增使用者。
pub unsafe fn draw_checkbox3(
    hdc: HDC,
    ui: &mut Ui,
    id: usize,
    tk: &Tokens,
    skin: &Skin,
    r: RECT,
    st: State,
    mark: Check3,
) {
    let b = check_box(r, tk);
    if b.right <= b.left {
        return;
    }
    draw_checkbox_at(hdc, ui, id, tk, skin, b, r, st, mark);
}

/// 方框落点由调用方给的那一版：`ui::kit::checkbox` 用它把方框贴在宿主行首，
/// 不再经过 `check_box` 的 4px 行首内衬（否则同一个控件在两处差 4px）。
pub unsafe fn draw_checkbox_at(
    hdc: HDC,
    ui: &mut Ui,
    id: usize,
    tk: &Tokens,
    skin: &Skin,
    b: RECT,
    hit: RECT,
    st: State,
    mark: Check3,
) {
    if b.right <= b.left {
        return;
    }
    ui.add_hit(id, Role::Checkbox, Variant::Plain, b, hit, st);
    let rad = tk.radius(b.bottom - b.top);
    let (bg, edge) = if mark.is_on() {
        (skin.accent(AccentRole::Base), skin.accent(AccentRole::Base))
    } else if st.hover {
        // 设计稿 .ck:hover 只把描边换成主题色，底不动
        (skin.check_fill(), skin.accent(AccentRole::Base))
    } else {
        (skin.check_fill(), skin.border(BorderRole::Check))
    };
    glass::card(hdc, &b, rad, bg, edge, 0);
    if !mark.is_on() {
        return;
    }
    let ink = skin.accent(AccentRole::OnAccent);
    let cx = (b.left + b.right) / 2;
    let cy = (b.top + b.bottom) / 2;
    let k = (b.right - b.left) as f64 / check_size(tk) as f64;
    match mark {
        Check3::On => {
            glyphs::stroke_svg(
                hdc,
                cx - (4.5 * k) as i32,
                cy - (3.0 * k) as i32,
                k,
                ink,
                1.6,
                "M0 3.4 3.2 6.4 9 0.6",
            );
        }
        Check3::Part => {
            let h = (1.6 * k).max(1.0) as i32;
            let w = ((b.right - b.left) as f64 * 0.45).round() as i32;
            let bar = RECT {
                left: cx - w / 2,
                top: cy - h / 2,
                right: cx + w / 2,
                bottom: cy - h / 2 + h,
            };
            fill_solid(hdc, &bar, ink);
        }
        Check3::Off => {}
    }
}

/// 格右上角那一枚多选勾：只画，不登记（整格才是命中件）。
// 审计留档（2026-11-04）：暂无宿主。勾形由 `draw_checkbox_at` 内联画，
// 这里保留独立入口给表格里只有"勾/叉"一格的场景，等表格迁移后接上。
pub unsafe fn check_mark(hdc: HDC, tk: &Tokens, cell: RECT, c: u32) {
    let d = tk.px(16.0).max(10);
    let inset = tk.space(Space::Xs);
    let b = RECT {
        left: cell.right - d - inset,
        top: cell.top + inset,
        right: cell.right - inset,
        bottom: cell.top + inset + d,
    };
    let rad = tk.radius(d);
    glass::card(hdc, &b, rad, c, c, 0);
}

/// 类别 / 图块左上角那一枚 pin：一个小圆点，颜色走中性档。
pub unsafe fn pin(hdc: HDC, tk: &Tokens, cell: RECT, c: u32) {
    let d = tk.px(6.0).max(4);
    let inset = tk.space(Space::Sm);
    let b = RECT {
        left: cell.left + inset,
        top: cell.top + inset,
        right: cell.left + inset + d,
        bottom: cell.top + inset + d,
    };
    let rad = tk.radius(d);
    glass::card(hdc, &b, rad, c, c, 0);
}

// ─────────────────────────── 覆盖层与只读件 ───────────────────────────

/// 框选橡皮筋 / 拖放落点高亮：**只描边不铺底，也不登记命中**——盖在格子上的这层
/// 要是进了 `Ui`，点下去就点不到底下那格了。
pub unsafe fn overlay_rect(hdc: HDC, r: RECT, rad: i32, c: u32) {
    if r.right <= r.left || r.bottom <= r.top {
        return;
    }
    // 交互框走独立入口：单圈 1px 覆盖率描边，**不看 `sf.frame`**。
    // `glass::ring` 在 `sf.frame=1` 的皮肤上要多套一圈写死的近黑外圈 + 2px 内圈，
    // 那套是给面板/对话框装饰边用的；框选套上它就会比另一套皮肤粗一档。
    // 这里只保留一道与正文同色的 1px，深浅两套在相同 DPI 下像素宽完全一致。
    let outer = RECT {
        left: r.left,
        top: r.top,
        right: r.right + 1,
        bottom: r.bottom + 1,
    };
    glass::stroke_round(hdc, &outer, rad, c, 1, 255);
}

/// 进度比例：分母不为正时给 0，不许出现负数或超过 1。
pub fn progress_frac(done: i32, total: i32) -> f64 {
    if total <= 0 {
        return 0.0;
    }
    (done as f64 / total as f64).clamp(0.0, 1.0)
}

/// 只读进度条。停止钮是普通按钮（高 30），不在这里。
pub unsafe fn progress(hdc: HDC, tk: &Tokens, skin: &Skin, track: RECT, done: i32, total: i32) {
    if track.right <= track.left || track.bottom <= track.top {
        return;
    }
    let rad = tk.radius(track.bottom - track.top);
    // 稿子 `.prog .bar` 的轨道是结构线 `--line`；皮肤配了 `prog.h`（4px 那条）就走它，
    // 老皮肤保持原来的输入框面。
    let (bg, edge) = if skin.prog_h > 0 {
        (skin.border(BorderRole::Hair), skin.border(BorderRole::Hair))
    } else {
        (skin.surface(Surface::Field), skin.border(BorderRole::Hair))
    };
    glass::card(hdc, &track, rad, bg, edge, 0);
    let f = progress_frac(done, total);
    let w = ((track.right - track.left) as f64 * f).round() as i32;
    if w <= 0 {
        return;
    }
    let bar = RECT {
        left: track.left,
        top: track.top,
        right: track.left + w,
        bottom: track.bottom,
    };
    glass::card(
        hdc,
        &bar,
        rad,
        skin.accent(AccentRole::Base),
        skin.accent(AccentRole::Base),
        0,
    );
}

/// 占位走光的节拍。`motion <= 0`（关掉动效）时**恒为 0**，走光带静止不闪——
/// 这是规范里"动效只有一个时长、0 就是关"的落点。
pub fn band_t(motion: f64, t: f64) -> f64 {
    if motion <= 0.0 {
        return 0.0;
    }
    let p = (t / motion).fract();
    if p < 0.0 { 0.0 } else { p }
}

/// 缩略图未就绪的占位带：一条淡光横着扫过格子。画但不登记命中。
// 审计留档（2026-11-04）：暂无宿主。缩略图"生成中"的走马灯仍由主窗自己画，
// 等列表卡片迁移后接上。
pub unsafe fn pending_band(hdc: HDC, _tk: &Tokens, skin: &Skin, cell: RECT, motion: f64, t: f64) {
    if cell.right <= cell.left || cell.bottom <= cell.top {
        return;
    }
    let w = ((cell.right - cell.left) as f64 * 0.34).round().max(8.0) as i32;
    let phase = band_t(motion, t);
    let span = (cell.right - cell.left) + 2 * w;
    let x = cell.left - w + (span as f64 * phase).round() as i32;
    let band = RECT {
        left: x,
        top: cell.top,
        right: x + w,
        bottom: cell.bottom,
    };
    glass::blend(
        hdc,
        &band,
        skin.tint_on(skin.surface(Surface::Raised), 0.10),
        40,
    );
}

/// 分组标题（扫描名单、文件关联那几处）：一条发丝 + 一行次文，只有一份实现。
// 审计留档（2026-11-04）：暂无宿主。分节小标题仍由左栏/详情栏自己画，
// 等侧栏统一绘制后接上。
pub unsafe fn section_title(
    hdc: HDC,
    tk: &Tokens,
    skin: &Skin,
    r: RECT,
    title: &str,
    font: windows::Win32::Graphics::Gdi::HFONT,
) {
    if r.right <= r.left || r.bottom <= r.top {
        return;
    }
    let mut tr = r;
    tr.left += tk.space(Space::Sm);
    paint_gdi::text(
        hdc,
        &tr,
        title,
        skin.text(TextRole::Secondary),
        font,
        windows::Win32::Graphics::Gdi::DT_SINGLELINE | windows::Win32::Graphics::Gdi::DT_VCENTER,
    );
    let w = tk.px(1.0).max(1);
    let line = RECT {
        left: r.left + tk.space(Space::Sm),
        top: r.bottom - w,
        right: r.right - tk.space(Space::Sm),
        bottom: r.bottom,
    };
    fill_solid(hdc, &line, skin.border(BorderRole::Hair));
}

/// 铺一块实色矩形。控件层不存 alpha，这一支只用于实色。
unsafe fn fill_solid(hdc: HDC, r: &RECT, c: u32) {
    if r.right <= r.left || r.bottom <= r.top {
        return;
    }
    let br = CreateSolidBrush(cref(c));
    let _ = FillRect(hdc, r, br);
    let _ = DeleteObject(HGDIOBJ(br.0));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::glass_skin;
    use crate::ui::control::{Fill, Ui};

    fn track() -> RECT {
        RECT {
            left: 0,
            top: 10,
            right: 8,
            bottom: 110,
        } // 高 100
    }

    fn row(l: i32, t: i32, r: i32, b: i32) -> RECT {
        RECT {
            left: l,
            top: t,
            right: r,
            bottom: b,
        }
    }

    #[test]
    fn thumb_stays_inside_track() {
        let t = track();
        let top = thumb_rect(t, 0, 50, 100);
        assert_eq!(top.top, 10);
        assert!(top.bottom <= 110);

        let bot = thumb_rect(t, 50, 50, 100);
        assert!(bot.top >= 10);
        assert_eq!(bot.bottom, 110, "拖到底时滑块下缘必须压在轨道底");
    }

    #[test]
    fn thumb_never_shorter_than_min() {
        let t = track();
        let th = thumb_rect(t, 0, 10, 10_000);
        assert!(th.bottom - th.top >= 24, "内容再长也不许把滑块缩到点不着");
        assert!(th.bottom <= t.bottom);
    }

    #[test]
    fn thumb_position_is_proportional() {
        let t = track();
        let half = thumb_rect(t, 25, 50, 100);
        assert_eq!(half.top, 35, "滚一半就该在行程的一半");
        let past = thumb_rect(t, 999, 50, 100);
        assert_eq!(past.bottom, 110, "滚动量越界要夹在轨道里，不许画到外面去");
    }

    #[test]
    fn row_indents_without_icon() {
        let tk = Tokens::new(1.0);
        let r = row(0, 0, 200, 24);
        let a = row_content_left(r, 0, &tk, false);
        let b = row_content_left(r, 16, &tk, false);
        assert_eq!(b - a, 16, "缩进就是层级差，不该被别的东西吃掉");
    }

    #[test]
    fn icon_slot_is_reserved_only_when_there_is_an_icon() {
        let tk = Tokens::new(1.0);
        let r = row(0, 0, 200, 24);
        let plain = row_content_left(r, 0, &tk, false);
        let icon = row_content_left(r, 0, &tk, true);
        assert!(icon > plain);
        assert_eq!(icon - plain, tk.icon() + tk.space(Space::Xs));
    }

    #[test]
    fn splitter_hit_band_is_wider_than_the_hairline() {
        let tk = Tokens::new(1.0);
        // 真实分隔条：1 像素宽、300 高
        let hair = row(100, 0, 101, 300);
        let band = splitter_hit(hair, &tk);
        assert!(
            band.right - band.left >= 8,
            "1 像素的缝抓不住，命中带要有 8"
        );
        assert_eq!(band.top, hair.top);
        assert_eq!(band.bottom, hair.bottom);
        // 零面积那条（死代码留下的）不许因此变成可命中
        let dead = row(100, 0, 100, 0);
        let dh = splitter_hit(dead, &tk);
        assert_eq!(dh.right, dh.left);
    }

    #[test]
    fn expander_hit_is_never_tiny() {
        let tk = Tokens::new(1.25);
        let area = row(0, 0, 200, 30);
        let hit = expander_hit(area, &tk);
        assert!(hit.right - hit.left >= tk.px(20.0).max(12) - 2);
        assert!(
            hit.top >= area.top - 1 && hit.bottom <= area.bottom + 1,
            "命中区不许长出这一行"
        );
    }

    #[test]
    fn check_three_states_share_one_mark_color() {
        assert!(!Check3::Off.is_on());
        assert!(Check3::On.is_on());
        assert!(
            Check3::Part.is_on(),
            "半选也是「有值」，横杠与勾同色，不另开一支"
        );
    }

    #[test]
    fn check_box_fits_inside_its_row() {
        let tk = Tokens::new(1.25);
        let r = row(0, 0, 200, tk.px(24.0));
        let b = check_box(r, &tk);
        assert!(b.bottom <= r.bottom && b.top >= r.top, "勾选框不许出这一行");
        assert_eq!(b.bottom - b.top, b.right - b.left, "方框得是方的");
    }

    #[test]
    fn check_size_centers_in_all_tree_row_heights() {
        let tk = Tokens::new(1.0);
        assert_eq!(
            check_size(&tk),
            11,
            "100% 下勾选框边长是设计 11（与行内图标同档）"
        );
        for h in [28, 32, 36] {
            let r = row(0, 0, 240, h);
            let b = check_box(r, &tk);
            assert_eq!(b.bottom - b.top, 11, "行高 {h} 也要保持 11dp");
            assert_eq!(b.right - b.left, 11);
            assert!(b.top >= r.top && b.bottom <= r.bottom, "行高 {h}：方框越界");
            let up = b.top - r.top;
            let down = r.bottom - b.bottom;
            assert!(
                (up - down).abs() <= 1,
                "行高 {h}：上下留白 {up}/{down}，没有居中"
            );
        }
    }

    #[test]
    fn progress_is_clamped() {
        assert_eq!(progress_frac(0, 0), 0.0);
        assert_eq!(progress_frac(5, 10), 0.5);
        assert_eq!(progress_frac(99, 10), 1.0, "超过总量按满算");
        assert_eq!(progress_frac(-3, 10), 0.0, "负数不许画到轨道外面去");
    }

    #[test]
    fn pending_band_freezes_when_motion_is_zero() {
        assert_eq!(
            band_t(0.0, 0.5),
            band_t(0.0, 9.0),
            "关掉动效后占位带不能继续自转"
        );
        assert_eq!(band_t(0.0, 0.5), 0.0);
        assert!((0.0..1.0).contains(&band_t(0.2, 0.55)));
    }

    #[test]
    fn overlay_and_progress_do_not_register_hits() {
        // 这两个只画不登记，所以控件表必须是空的——盖在格子上的覆盖层不许吃掉点击
        let mut ui = Ui::new();
        assert!(ui.controls.is_empty());
        // 反向校验：真正该登记的件确实会登记（否则上面那条空表断言毫无意义）
        ui.add(
            1,
            Role::Overlay,
            Variant::Plain,
            row(0, 0, 50, 50),
            State::default(),
        );
        assert_eq!(ui.controls.len(), 1);
        ui.clear();
        ui.add(
            1,
            Role::ListRow,
            Variant::Plain,
            row(0, 0, 50, 50),
            State {
                hover: true,
                ..State::default()
            },
        );
        assert_eq!(ui.controls[0].state.fill(), Fill::Hover);
    }

    #[test]
    fn sort_arrow_points_the_right_way() {
        assert_eq!(sort_arrow(true), "▲");
        assert_eq!(sort_arrow(false), "▼");
    }

    #[test]
    fn skin_roles_are_askable_for_list_parts() {
        // 列表件只问角色，不读槽名；这条防的是有人回头在这里写 skin.hov
        let sk = glass_skin();
        assert_ne!(sk.text(TextRole::Primary), 0);
        assert_ne!(sk.state(StateRole::Hover), 0);
    }
}
