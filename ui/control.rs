//! 控件状态机与命中表。全软件唯一的一份 `Role`，窗口不许自造角色。
//!
//! 命中与绘制同源：控件画出来时登记自己的矩形，点击只查这张表。
//! 这里**不存动画进度**——淡入淡出的账归 `anim` 的过渡表（按"控件 × 属性"记），
//! 两处各存一份就是同一语义两个出处。

use windows::Win32::Foundation::RECT;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Button,
    IconButton,
    ToolbarItem,
    DockItem,
    MenuRow,
    Tab,
    Checkbox,
    Radio,
    Combo,
    Slider,
    Numeric,
    Input,
    ListRow,
    GridCell,
    ScrollBar,
    Badge,
    Status,
    /// 详细资料视图的列头条：可点排序、可拖列宽
    ListHeader,
    /// 栏宽分隔条
    Splitter,
    /// 树与类别的展开三角
    Expander,
    /// 图块 / 悬浮图的八向缩放手
    Grip,
    /// 只读进度条（停止钮是普通 Button，不在这里）
    Progress,
    /// 框选橡皮筋、拖放落点高亮、整窗提示纱：画，但不登记命中
    Overlay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    Primary,
    Secondary,
    Ghost,
    Plain,
}

/// 一块底用哪一档。`State::fill()` 按优先级给出一档，绘制层不再各自判。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fill {
    Normal,
    Hover,
    Pressed,
    Selected,
    Disabled,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct State {
    pub hover: bool,
    pub pressed: bool,
    pub selected: bool,
    pub disabled: bool,
    pub focus: bool,
}

impl State {
    /// 优先级：禁用 > 按下 > 悬停 > 选中 > 常态。
    pub fn fill(&self) -> Fill {
        if self.disabled {
            Fill::Disabled
        } else if self.pressed {
            Fill::Pressed
        } else if self.hover {
            Fill::Hover
        } else if self.selected {
            Fill::Selected
        } else {
            Fill::Normal
        }
    }

    /// 焦点环只在能用、且拿到焦点时画。
    pub fn ring(&self) -> bool {
        self.focus && !self.disabled
    }
}

/// 文字、图标、快捷键不进这里：由调用方在 `ui.button(...)` 时传参，
/// 好让 `Control` 保持 `Copy`，控件表能整表复用不重复分配。
#[derive(Clone, Copy, Debug)]
pub struct Control {
    /// 窗口内稳定标识
    pub id: usize,
    pub role: Role,
    pub variant: Variant,
    /// 绘制矩形
    pub rect: RECT,
    /// 命中矩形；`None` = 用 `rect`（图标放大、外扩命中时用 `Some`）
    pub hit: Option<RECT>,
    pub state: State,
}

impl Control {
    pub fn hit_rect(&self) -> RECT {
        self.hit.unwrap_or(self.rect)
    }
}

pub type Id = usize;

/// 每帧重填。窗口各持一份，`clear()` 复用同一块 `Vec`，滚动路径上不新增分配。
pub struct Ui {
    pub controls: Vec<Control>,
    pub hot: Id,
    pub active: Id,
    pub focus: Id,
}

/// 越界即无效：空矩形（`right <= left`）不算命中，那两条恒赋零面积的死分隔条就是这么漏的。
fn inside(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom && r.right > r.left && r.bottom > r.top
}

impl Ui {
    pub fn new() -> Self {
        Self {
            controls: Vec::new(),
            hot: 0,
            active: 0,
            focus: 0,
        }
    }

    /// 一帧开头清空，保留容量。
    pub fn clear(&mut self) {
        self.controls.clear();
    }

    pub fn add(&mut self, id: Id, role: Role, variant: Variant, rect: RECT, state: State) -> usize {
        self.controls.push(Control {
            id,
            role,
            variant,
            rect,
            hit: None,
            state,
        });
        self.controls.len() - 1
    }

    /// 登记到表头。`hit()` 反序扫描，插到表头就等于「后画的先命中」里的最后一名——
    /// 也就是旧窗口 `iter().find(over(..))` 的「先登记者优先」。迁移期的兼容层：
    /// 标题条先于 ✕ 登记、行先于行尾小按钮登记时，落在重叠区的那一点必须还给先登记者。
    /// 同一 id 再次登记时不再留第二条，而是提到命中优先级的最高处（表尾）。
    pub fn add_front(&mut self, id: Id, role: Role, variant: Variant, rect: RECT, state: State) {
        // 同 id 已经在表里：提到命中优先级的最高处（表尾，反序扫描先碰到它）。
        // 新 id 仍按旧窗口的登记顺序插表头，先登记的那条因此留在更高的位置。
        let c = Control {
            id,
            role,
            variant,
            rect,
            hit: None,
            state,
        };
        if let Some(i) = self.controls.iter().position(|c| c.id == id) {
            self.controls.remove(i);
            self.controls.push(c);
        } else {
            self.controls.insert(0, c);
        }
    }

    /// 同上，但命中区与绘制区不同（图标放大、外扩一圈好点）。
    pub fn add_hit(
        &mut self,
        id: Id,
        role: Role,
        variant: Variant,
        rect: RECT,
        hit: RECT,
        state: State,
    ) -> usize {
        self.controls.push(Control {
            id,
            role,
            variant,
            rect,
            hit: Some(hit),
            state,
        });
        self.controls.len() - 1
    }

    /// 迁移期入口：旧命中表只有 `(id, rect)` 两项，没有角色和状态。
    /// 角色/状态都不参与命中，这里按 `add_front` 登记一笔，绘制仍由各窗自己现画。
    pub fn push_hit(&mut self, pair: (Id, RECT)) {
        self.add_front(
            pair.0,
            Role::Button,
            Variant::Plain,
            pair.1,
            State::default(),
        );
    }

    /// 迁移期：把一整张旧 `(id, rect)` 表灌进来，登记顺序与旧表一致。
    pub fn fill_hit(&mut self, rows: &[(Id, RECT)]) {
        self.clear();
        for (id, r) in rows {
            self.push_hit((*id, *r));
        }
    }

    /// 迁移期：按旧表登记顺序（先登记者在前）导出快照。表内是 `add_front` 的倒序，
    /// 这里翻回去，原来 `iter().find(over)` 的「先登记者优先」逐点不变。
    pub fn rects_first_wins(&self) -> Vec<(Id, RECT)> {
        self.controls
            .iter()
            .rev()
            .filter(|c| !c.state.disabled)
            .map(|c| (c.id, c.hit_rect()))
            .collect()
    }

    /// 反向遍历：最后画的在最上层，先命中它；禁用的不算命中。
    pub fn hit(&self, x: i32, y: i32) -> Option<usize> {
        self.controls
            .iter()
            .rev()
            .position(|c| !c.state.disabled && inside(&c.hit_rect(), x, y))
            .map(|i| self.controls.len() - 1 - i)
    }

    /// 悬停只置到光标底下那一个，其余一律清掉——各处自己判 `over()` 就是"同一状态多种实现"的病根。
    // 审计留档（2026-11-04）：暂无宿主。主窗/对话框/编辑窗仍各自算 hover，
    // 等 P1 命中表迁移完成后由各窗统一调用。
    pub fn sync_hover(&mut self, pt: (i32, i32)) {
        let hit = self.hit(pt.0, pt.1);
        self.hot = hit.map(|i| self.controls[i].id).unwrap_or(0);
        for (i, c) in self.controls.iter_mut().enumerate() {
            c.state.hover = Some(i) == hit && !c.state.disabled;
        }
    }

    /// 一帧结束：把这一帧真正被指着 / 按着的控件 id 记下来，给下一帧比对状态变化。
    // 审计留档（2026-11-04）：暂无宿主。各窗帧末自行清 hover/pressed，
    // 等 P1 迁移后改调这一处。
    pub fn end(&mut self) {
        self.active = self
            .controls
            .iter()
            .find(|c| c.state.pressed)
            .map(|c| c.id)
            .unwrap_or(0);
    }

    /// 按 id 找表内下标。窗口里那些"我记得第 3 个是刷新钮"的硬编号就是这么失效的。
    pub fn find(&self, id: Id) -> Option<usize> {
        self.controls.iter().position(|c| c.id == id)
    }

    /// 整表的 `(id, 命中矩形)` 快照。只有"拿着这一帧的表去比对别的东西"
    /// （点选分发、标题条白名单、探针）才用它；判某一点压着谁请走 `hit()`。
    /// 禁用的件不进这张快照：它画得出来，但点不着，和 `hit()` 的口径一致。
    pub fn rects(&self) -> Vec<(Id, RECT)> {
        self.controls
            .iter()
            .filter(|c| !c.state.disabled)
            .map(|c| (c.id, c.hit_rect()))
            .collect()
    }

    /// 指针底下那一个的 id。窗口里原来散着的 `iter().find(over(..))` 都改问这里。
    pub fn id_at(&self, x: i32, y: i32) -> Option<Id> {
        self.hit(x, y).map(|i| self.controls[i].id)
    }

    /// 焦点只在键盘导航时出现，鼠标点不亮它。
    // 审计留档（2026-11-04）：暂无宿主。焦点仍由各窗的 GetFocus 判定，
    // 等 P1 迁移后由统一表接管。
    pub fn set_focus(&mut self, id: Id) {
        for c in self.controls.iter_mut() {
            c.state.focus = c.id == id && !c.state.disabled;
        }
        self.focus = id;
    }
}

impl Default for Ui {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
        RECT {
            left: l,
            top: t,
            right: rr,
            bottom: b,
        }
    }

    #[test]
    fn disabled_wins_over_everything() {
        let s = State {
            hover: true,
            pressed: true,
            selected: true,
            disabled: true,
            focus: true,
        };
        assert_eq!(s.fill(), Fill::Disabled);
        assert!(!s.ring());
    }

    #[test]
    fn pressed_beats_hover_selected() {
        let s = State {
            hover: true,
            pressed: true,
            selected: true,
            disabled: false,
            focus: false,
        };
        assert_eq!(s.fill(), Fill::Pressed);
    }

    #[test]
    fn hit_returns_topmost_and_skips_disabled() {
        let mut ui = Ui::new();
        ui.add(
            1,
            Role::Button,
            Variant::Secondary,
            r(0, 0, 100, 40),
            State::default(),
        );
        ui.add(
            2,
            Role::Button,
            Variant::Secondary,
            r(20, 10, 60, 30),
            State {
                disabled: true,
                ..State::default()
            },
        );
        // 压在上面的那颗是禁用的：不算命中，让给底下那颗
        assert_eq!(ui.hit(25, 15), Some(0));
        assert_eq!(ui.hit(200, 200), None);
    }

    #[test]
    fn rects_snapshot_skips_disabled_and_id_at_follows_hit() {
        let mut ui = Ui::new();
        ui.add(
            1,
            Role::Button,
            Variant::Secondary,
            r(0, 0, 100, 40),
            State::default(),
        );
        ui.add(
            2,
            Role::DockItem,
            Variant::Plain,
            r(10, 0, 30, 40),
            State {
                disabled: true,
                ..State::default()
            },
        );
        // 禁用件画得出来但点不着，快照里也不该有它
        assert_eq!(ui.rects().len(), 1);
        assert_eq!(ui.rects()[0].0, 1);
        assert_eq!(
            ui.id_at(15, 20),
            Some(1),
            "压在禁用件上的那一点落到底下那颗"
        );
        assert_eq!(ui.id_at(200, 200), None);
    }

    #[test]
    fn sync_hover_sets_only_under_cursor() {
        let mut ui = Ui::new();
        ui.add(
            1,
            Role::IconButton,
            Variant::Ghost,
            r(0, 0, 20, 20),
            State::default(),
        );
        ui.add(
            2,
            Role::IconButton,
            Variant::Ghost,
            r(20, 0, 40, 20),
            State::default(),
        );
        ui.sync_hover((25, 5));
        assert!(!ui.controls[0].state.hover);
        assert!(ui.controls[1].state.hover);
        assert_eq!(ui.hot, 2);
    }

    #[test]
    fn zero_area_controls_never_hit() {
        let mut ui = Ui::new();
        ui.add(
            7,
            Role::Splitter,
            Variant::Plain,
            r(100, 0, 100, 300),
            State::default(),
        );
        assert_eq!(ui.hit(100, 150), None);
    }

    #[test]
    fn outer_hit_rect_wins_over_painted_rect() {
        let mut ui = Ui::new();
        ui.add_hit(
            9,
            Role::IconButton,
            Variant::Ghost,
            r(10, 10, 26, 26),
            r(6, 6, 30, 30),
            State::default(),
        );
        assert_eq!(ui.hit(7, 7), Some(0));
        assert_eq!(ui.hit(3, 3), None);
    }

    #[test]
    fn clear_reuses_the_table() {
        let mut ui = Ui::new();
        ui.add(
            1,
            Role::Badge,
            Variant::Plain,
            r(0, 0, 40, 16),
            State::default(),
        );
        ui.clear();
        assert!(ui.controls.is_empty());
        assert!(
            ui.controls.capacity() > 0,
            "整表复用，不在滚动路径上重新分配"
        );
    }

    /// 迁移期兼容层：一张表里所有登记都走 `add_front`，先登记的落到表尾，
    /// 反序扫描就先碰到它——和旧 `iter().find(over(..))` 逐点等价。
    /// 标题条与 ✕、整行与行尾小按钮都压在重叠区，落点必须一致。
    #[test]
    fn add_front_keeps_first_registered_winning_on_overlap() {
        let mut ui = Ui::new();
        // 标题条先登记（覆盖整条），✕ 后登记、压在上面
        ui.add_front(
            1,
            Role::Button,
            Variant::Plain,
            r(0, 0, 300, 30),
            State::default(),
        );
        ui.add_front(
            2,
            Role::IconButton,
            Variant::Ghost,
            r(270, 0, 300, 30),
            State::default(),
        );
        assert_eq!(ui.id_at(280, 15), Some(1), "重叠区还给先登记的标题条");
        assert_eq!(ui.id_at(100, 15), Some(1));

        // 整行先登记，行尾小按钮后登记
        let mut ui = Ui::new();
        ui.add_front(
            10,
            Role::ListRow,
            Variant::Plain,
            r(0, 40, 300, 70),
            State::default(),
        );
        ui.add_front(
            11,
            Role::IconButton,
            Variant::Ghost,
            r(272, 42, 296, 66),
            State::default(),
        );
        assert_eq!(ui.id_at(284, 54), Some(10), "行尾按钮压着行时仍归行");
        assert_eq!(ui.id_at(50, 54), Some(10));
    }

    /// 先登记的先命中：B 后登记、压在 A 里面，未提表头时 B 赢；
    /// `add_front(A)` 把 A 提到最前（同 id 只留一条），重叠区就还给先登记者 A。
    #[test]
    fn add_front_brings_first_registered_back_to_the_top() {
        let mut ui = Ui::new();
        ui.add(
            1,
            Role::Button,
            Variant::Plain,
            r(0, 0, 100, 100),
            State::default(),
        );
        ui.add(
            2,
            Role::IconButton,
            Variant::Ghost,
            r(10, 10, 90, 90),
            State::default(),
        );
        assert_eq!(ui.id_at(50, 50), Some(2), "后登记的 B 压在上面");

        ui.add_front(
            1,
            Role::Button,
            Variant::Plain,
            r(0, 0, 100, 100),
            State::default(),
        );
        assert_eq!(ui.id_at(50, 50), Some(1), "add_front(A) 后重叠区归先登记者");
    }
}
