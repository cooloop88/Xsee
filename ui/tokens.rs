//! 全软件几何唯一出处：两档圆角、七档间距、五档控件高、一枚图标、一支栏高。
//!
//! 这里的数字是代码默认值。定案后每一档都要有同名皮肤键（设计稿 §3.9），
//! 但键表在皮肤文件重定那一步（Task 16）才开放，先立"只有一个出处"。
//! 只管几何，**不管颜色**——颜色一律经 [`crate::ui::palette`] 的角色方法问。

/// 全软件唯一圆角值。面板、弹层、按钮、输入框、行底色、卡片、角标一律取它，
/// 不再分大小两档；极小尺寸的钳制在 [`Tokens::radius`] 内统一处理。
/// 默认值来自 `theme::Visual::DEFAULTS`，运行时的值由 [`Tokens::new`] 从皮肤快照读取。
pub const RADIUS: i32 = crate::theme::Visual::DEFAULTS.radius();
/// 对话框按钮高。这一档不进键表，固定 30。
pub const DLG_BTN_H: i32 = 30;
pub const FIELD_H: i32 = crate::theme::Visual::DEFAULTS.field_h();
/// 顶条 / 底坞同高。接管原 `glass::BAR_H`——它是栏高，不进 `Size` 档。
pub const BAR_H: i32 = crate::theme::Visual::DEFAULTS.bar_h();
/// 路径条高度（100%）。松版式那一档另给一个键，宿主不再自己写 25 / 30。
pub const PATH_H: i32 = crate::theme::Visual::DEFAULTS.path_h();
pub const PATH_H_LOOSE: i32 = crate::theme::Visual::DEFAULTS.path_h_loose();
/// 右栏页签条左右内衬（设计 5）。原来 `paint_dock_tabs` 里写 `5.0 * k`。
pub const TAB_PAD: i32 = crate::theme::Visual::DEFAULTS.tab_pad();
/// 相邻页签之间的缝（设计 3）。原来 `paint_dock_tabs` 里写 `3.0 * k`。
pub const TAB_GAP: i32 = crate::theme::Visual::DEFAULTS.tab_gap();

/// 逻辑像素值（乘缩放前）。`glass` 那类"先给配方、落笔才知道矩形"的场合读这三张表，
/// 表里的每一格都由对应档位算出来，档位本身才是那一份数。
pub const SPACE_LOGIC: [f64; 7] = [
    Space::Xs.logic(),
    Space::Sm.logic(),
    Space::Md.logic(),
    Space::Lg.logic(),
    Space::Xl.logic(),
    Space::Xxl.logic(),
    Space::Xxxl.logic(),
];
/// 条目方块/行高固定逻辑值（原 `Size::Lg` 下沉）：左栏方块/展开宽、底坞项高、
/// 编辑窗窗钮与菜单行、参考窗菜单行、查看窗底栏按钮缺省、主窗窗钮胶囊缺省格。
pub const ITEM_SIDE: f64 = 38.0;
/// 全软件一枚图标档（chrome 图标统一从这里取）。
pub const ICON_LOGIC: f64 = crate::theme::Visual::DEFAULTS.icon();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Space {
    Xs,
    Sm,
    Md,
    Lg,
    Xl,
    Xxl,
    Xxxl,
}

impl Space {
    pub const fn idx(self) -> usize {
        match self {
            Space::Xs => 0,
            Space::Sm => 1,
            Space::Md => 2,
            Space::Lg => 3,
            Space::Xl => 4,
            Space::Xxl => 5,
            Space::Xxxl => 6,
        }
    }

    /// 这一档在某一套视觉设定下的逻辑像素（乘缩放前）。
    pub const fn logic_of(self, v: &crate::theme::Visual) -> f64 {
        match self {
            Space::Xs => v.space_xs(),
            Space::Sm => v.space_sm(),
            Space::Md => v.space_md(),
            Space::Lg => v.space_lg(),
            Space::Xl => v.space_xl(),
            Space::Xxl => v.space_xxl(),
            Space::Xxxl => v.space_xxxl(),
        }
    }

    /// 默认视觉设定下的逻辑像素（乘缩放前）。
    pub const fn logic(self) -> f64 {
        self.logic_of(&crate::theme::Visual::DEFAULTS)
    }
}

/// 一帧里构建一次，构建后不再查注册表，免得每帧去取锁。
/// 几何来自皮肤那一份视觉快照：[`Tokens::new`] 只在这里取一次，
/// 几百个调用点因此不用改就都跟着皮肤走。
#[derive(Clone, Copy, Debug)]
pub struct Tokens {
    pub k: f64,
    pub v: crate::theme::Visual,
}

impl Tokens {
    pub fn new(k: f64) -> Self {
        Self {
            k,
            v: crate::theme::visual(),
        }
    }

    pub fn px(&self, v: f64) -> i32 {
        (v * self.k).round() as i32
    }

    /// 全软件只有一个圆角值（[`RADIUS`]）。落笔处知道控件多高就传 `h`：
    /// 角半径不超过半高（3px 高的进度槽不会吃到 10px 圆角），
    /// 极小尺寸保底 2px 且仍不超过半高。所有钳制都在这里，调用处不要再算。
    pub fn radius(&self, h: i32) -> i32 {
        let cap = (h / 2).max(0);
        let r = self.radius_of();
        // 皮肤把圆角设成 0 就是直角，不再保底 2px（案纸·赭橙这一档全靠它）。
        if r == 0 {
            return 0;
        }
        r.min(cap).max(2.min(cap))
    }

    /// 只有缩放、还没有矩形时的圆角值（玻璃配方、弹层阴影那一类）。
    pub fn radius_of(&self) -> i32 {
        self.px(self.v.radius() as f64)
    }

    pub fn space(&self, s: Space) -> i32 {
        self.px(s.logic_of(&self.v))
    }

    /// 条目方块/行高（原 `Size::Lg` 的值，固定 38 逻辑像素）。
    pub fn item_side(&self) -> i32 {
        self.px(ITEM_SIDE)
    }

    /// 全软件一枚图标档：chrome 图标（底坞/菜单/树/左栏/分段钮/窗钮…）都从这取，
    /// 皮肤设置「排版 · 图标」一键调（`g.icon`）。内容区随格子走的图标不走这档。
    pub fn icon(&self) -> i32 {
        self.px(self.v.icon())
    }

    /// 图标在盒子内的实际边长：`g.icon` 是唯一来源，盒子是上限。
    /// 盒子写死过大不会溢出、写死过小也不会把图标缩没（`g.icon` 下限 12 已由设置页兜住）。
    pub fn icon_fit(&self, box_min: i32) -> i32 {
        self.icon().min(box_min.max(1))
    }

    /// `g.icon` 超过基准 18 的那一截（物理像素）。图标间距按它同步放大，
    /// 免得调大图标之后相邻两枚贴在一起。
    pub fn icon_delta(&self) -> i32 {
        (self.icon() - self.px(ICON_LOGIC)).max(0)
    }

    /// 图标间距：`base_logic` 是已加过「整体 +2」的基准逻辑值（乘缩放）+
    /// 图标增量。盒子/行高/栏高都不参与，只影响图标之间的缝。
    pub fn icon_gap(&self, base_logic: f64) -> i32 {
        self.px(base_logic) + self.icon_delta()
    }

    /// 菜单图标列到文字起点：基准档整体 +2 设计像素，并与图标增量联动。
    /// 弹层面板量与判齐都走这一处，`theme::menu_text_x` 也转调它。
    pub fn menu_text_x(&self) -> i32 {
        self.px(crate::theme::MENU_IC_X + crate::theme::MENU_IC_W + crate::theme::MENU_IC_GAP + 2.0)
            + self.icon_delta()
    }

    /// 全软件统一控件高度：按钮、路径/目录框、输入框、数值框都从这一处取。
    pub fn ctrl_h(&self) -> i32 {
        self.px(self.v.ctrl_h() as f64)
    }

    /// 对话框底部那一排按钮：与统一控件高度同源。
    pub fn dlg_btn_h(&self) -> i32 {
        self.ctrl_h()
    }

    /// 输入框 / 目录框 / 数字框同高（与统一控件高度同源）。
    pub fn field_h(&self) -> i32 {
        self.ctrl_h()
    }

    /// 顶条与底坞同高。
    pub fn bar_h(&self) -> i32 {
        self.px(self.v.bar_h() as f64)
    }

    /// 右栏页签条的内衬（左、右同宽）。
    pub fn tab_pad(&self) -> i32 {
        self.px(self.v.tab_pad() as f64)
    }

    /// 相邻页签之间的缝。
    pub fn tab_gap(&self) -> i32 {
        self.px(self.v.tab_gap() as f64)
    }

    /// 分段钮外形由「图标 + 两侧内边距」推出，取代原来钉死的 22×20。
    pub fn seg_slot(&self) -> i32 {
        self.icon() + 2 * self.space(Space::Xs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radius_has_only_one_value() {
        let t = Tokens::new(1.0);
        assert_eq!(t.radius(40), 10);
        assert_eq!(t.radius_of(), 10);
    }

    #[test]
    fn radius_clamps_to_half_height() {
        let t = Tokens::new(1.0);
        assert_eq!(t.radius(13), 6);
        assert_eq!(t.radius(30), 10);
    }

    #[test]
    fn radius_keeps_the_floor_inside_the_tokens() {
        let t = Tokens::new(1.0);
        assert_eq!(t.radius(4), 2);
        assert_eq!(t.radius(6), 3);
        assert_eq!(t.radius(3), 1);
        assert_eq!(t.radius(0), 0);
    }

    #[test]
    fn zero_radius_means_square_not_floor_two() {
        let v = crate::theme::Visual {
            radius: Some(0),
            ..crate::theme::Visual::DEFAULTS
        };
        let t = Tokens { k: 1.0, v };
        assert_eq!(t.radius_of(), 0);
        assert_eq!(t.radius(30), 0, "皮肤把圆角设成 0 时不许再保底 2px");
        assert_eq!(t.radius(4), 0);
    }

    #[test]
    fn spacing_and_sizes_match_spec() {
        let t = Tokens::new(1.0);
        assert_eq!(t.space(Space::Sm), 8);
        assert_eq!(t.space(Space::Xxxl), 32);
        assert_eq!(t.item_side(), 38); // 原 Size::Lg 下沉的固定值
        assert_eq!(t.dlg_btn_h(), 28); // 按钮与输入框同高（统一控件高度默认 28）
        assert_eq!(t.field_h(), 28);
        assert_eq!(t.ctrl_h(), 28);
    }

    #[test]
    fn inherits_existing_single_sources() {
        let t = Tokens::new(1.0);
        assert_eq!(t.bar_h(), 56); // 原 glass::BAR_H
        assert_eq!(t.space(Space::Md), 12); // 原 glass::INSET
        assert_eq!(t.item_side(), 38); // 原 theme::REF_ITEM_H
        assert_eq!(t.icon_fit(30), 18); // 图标取 g.icon，盒子只作上限
        assert_eq!(t.icon_fit(12), 12); // 盒子小于图标时跟随盒子，避免溢出
        assert_eq!(t.radius(38), 10); // 全软件唯一圆角值
        assert_eq!(t.icon(), 18); // 全软件一枚图标档（g.icon）
        assert_eq!(t.icon_delta(), 0); // 默认档不额外拉间距
        assert_eq!(t.icon_gap(4.0), 4); // 基准间距原样
        assert_eq!(t.seg_slot(), 26); // 图标 + 两侧 XS 间距，档位推出
    }

    #[test]
    fn px_scales_by_dpi() {
        assert_eq!(Tokens::new(1.25).px(8.0), 10);
        assert_eq!(Tokens::new(1.25).radius(40), 13);
    }

    /// Task 15 的"能代码验就不看图"这一条：125% / 150% 下，圆角仍是同一个值，
    /// 只是按 DPI 放大；按钮排与栏高一起按比例长，不会在某一档上被写死。
    #[test]
    fn one_radius_and_heights_follow_dpi() {
        for k in [1.0f64, 1.25, 1.5] {
            let t = Tokens::new(k);
            assert_eq!(
                t.radius_of(),
                (RADIUS as f64 * k).round() as i32,
                "{k}: 圆角只有一个值"
            );
            assert_eq!(t.radius(100), t.radius_of(), "{k}: 高度够时就是同一值");
            assert!(t.radius(4) <= 2, "{k}: 极矮件在接口内钳到 2，不留到调用处");
        }
        assert_eq!(Tokens::new(1.0).ctrl_h(), 28);
        assert_eq!(Tokens::new(1.5).ctrl_h(), 42);
        assert_eq!(Tokens::new(1.0).dlg_btn_h(), Tokens::new(1.0).ctrl_h());
    }
}
