//! 颜色角色的唯一入口。绘制与测试只问角色，不读皮肤槽名。
//!
//! 分成两层的原因很实际：老皮肤槽位（`hov` / `prs` / `sel` / `sel_ink` / `focus` /
//! `acc_ink` / `mark` / `bar_ink[7]` / `theme::UI_INK`）要按定案退场。如果调用点直接写
//! `skin.hov`，退一支槽就得连窗口带测试全改一遍——这一步最容易漏。有了这一层，
//! 换色源只改下面这些 `match` 的右侧，方法名、调用点、测试断言都不动。
//!
//! 现状实现是**等价搬迁**（界面一像素不变）；每一处标了 `换源` 的，等颜色模型
//! 收成"基准 + 阶梯"那一步（计划 Task 7）再改右侧。

use crate::theme::{Skin, lum, mix};
use crate::ui::control::Fill;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    /// 窗口与画布底
    Base,
    /// 画布空白（缩略图区地面、大图查看的四周留白）。皮肤键 `canvas`：
    /// 浅色档 `#f4f5f7`、深色档 `#0a0c0f`，换皮肤两处一起变。
    Canvas,
    /// 列表/网格地面（主窗缩略图区那块空白）。皮肤键 `grid`，和 `paint_grid`
    /// 铺地用的同一把键；查看窗四周留白也取它，两处像素天然一致。
    Grid,
    /// 工具栏、底坞、面板
    Pane,
    /// 次级按钮、输入框底
    Raised,
    /// 菜单、弹层
    Popup,
    /// 输入框内底
    Field,
    /// 空白区（第 6 色）：主窗列表空白、查看窗图片四周、批量转换页地面、
    /// 对话框正文、编辑窗空白全读它。皮肤键 `sf.blank`，0 = 未设（调用点回落
    /// 到本窗口原来的角色，见 `glass::blank` 的 `fallback`）。
    Blank,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextRole {
    Primary,
    Secondary,
    /// 淡印字（面包屑分隔符、极弱的辅助符号）
    Faint,
    Disabled,
    /// 压在主题色块上的字（原 `acc_ink` / `sel_ink`）
    OnAccent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconRole {
    /// 图标常态。原来七块地方各配一支笔，收成一支。
    Default,
    /// 当前项 / 激活态
    Active,
    Disabled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BorderRole {
    Hair,
    Soft,
    /// 控件描边（按钮 / 输入 / 分段）。0 = 回落 `line`
    Control,
    /// 勾选 / 单选方块的描边。0 = 回落 `Control`
    Check,
    /// 控件悬停描边。0 = 回落 `Control`
    ControlHot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateRole {
    Hover,
    Pressed,
    Selected,
    Focus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccentRole {
    /// 主题色本身
    Base,
    /// 加深那一档——全软件与主题色有关的第二支，也是唯一一支派生
    Deep,
    /// 压在主题色上的字与图标
    OnAccent,
}
/// 挂在 `Skin` 上的角色取色接口。新增取色需求必须先在这里加一个角色，
/// 不许在窗口里就地 `mix` 出一个新颜色。
pub trait SkinRoles {
    fn surface(&self, s: Surface) -> u32;
    fn text(&self, r: TextRole) -> u32;
    fn icon(&self, r: IconRole) -> u32;
    fn border(&self, r: BorderRole) -> u32;
    fn state(&self, r: StateRole) -> u32;
    /// 状态底要落在哪块底上：悬停与按下是往那一块底掺一档主题色。
    /// 全界面只有这一档算法——窗口里不再各自 `mix(base, 白, 0.14)`、`mix(base, 主色, 0.22)`。
    fn state_bg(&self, r: StateRole, base: u32) -> u32;
    /// 勾选/单选方块的面底（随皮肤，不让控件写死白或灰）
    fn check_fill(&self) -> u32;
    /// 滑条走过的那一截；0 = 回落主题色本体。
    fn slider_fill(&self) -> u32;
    fn accent(&self, r: AccentRole) -> u32;
    /// 唯一一支掺色基准，深浅层次全部往它掺。
    fn mix_with(&self) -> u32;
    /// 往 `base` 掺一档中性色，用于描边、分隔线这类"比底亮一点"的地方。
    fn tint(&self, step: f64) -> u32;
    /// 往**任意一块底**掺本皮肤那一支基准色。深浅只由 `step` 决定，掺哪一支由皮肤定
    /// ——一个皮肤不许有第二支掺色。`glass::Pal::tint` 是它的 convenience 壳，算式只有一份。
    fn tint_on(&self, base: u32, step: f64) -> u32;
    /// 压在某块底上的字 / 图标该用哪一支：按底的亮度挑**对比度大的**那一支。
    ///
    /// 这是"文字颜色跟着底色走"的唯一落点。悬停变深色主题色、按下变主题色之后，
    /// 同一颗按钮上的字要在这三块底上都看得清，靠的就是这一支——控件自己不许判亮度，
    /// 也不许写死"悬停就变白"（那一族正是这次要收掉的东西）。
    fn ink_on(&self, bg: u32) -> u32;
}

/// 这一块底是不是主题色实底（本体或加深那一档）。图标取「主题色上的那一档」只在它上面成立。
fn accent_face(s: &Skin, bg: u32) -> bool {
    bg == s.accent(AccentRole::Base) || bg == s.accent(AccentRole::Deep)
}

/// **全软件图标着色的唯一入口。**
///
/// 三档只由控件状态决定，控件里不许再自己 `if hot { 0x... }`：
/// - 常态：皮肤主墨里的黑档（`ink` 键；浅色皮肤是黑、深色皮肤是它的主墨亮色，
///   `ink_four` 主墨那一支，不写死 COLORREF）；
/// - 悬停：主题色本体 `accent(Base)`（`accent` / `b.accent` 键）；
/// - 选中 / 按下：图标跟着**实际压着的那块底**走——底是主题色实底时取
///   `accent(OnAccent)`（`sel_ink` / `b.inv` 那档），别的底（淡色底、无底）
///   按 `ink_on(bg)` 取对比度大的那一支，不硬把白字压在浅底上；
/// - 禁用：灰档（`text(Disabled)`）。
///
/// 文件夹图标不接这一支：它由始至终只有主题色本体一种颜色，任何状态下都不变
/// （他 2026-11-06），调用点直接取 `accent(Base)`。
pub fn icon_ink(s: &Skin, fill: Fill, bg: u32) -> u32 {
    let on_acc = accent_face(s, bg);
    match fill {
        Fill::Normal => s.text(TextRole::Primary),
        Fill::Hover => {
            if on_acc {
                s.accent(AccentRole::OnAccent)
            } else {
                s.accent(AccentRole::Base)
            }
        }
        Fill::Pressed | Fill::Selected => {
            if on_acc {
                s.accent(AccentRole::OnAccent)
            } else {
                s.ink_on(bg)
            }
        }
        Fill::Disabled => s.text(TextRole::Disabled),
    }
}

/// 选中行的面底（目录树行、文件列表行、分类行、左栏项都走它）。
///
/// 皮肤显式写了 `sel_bg` 就用它；没写（=0）时压一层 **10% 主题色纱**在 `base` 上。
/// 不能拿 `state_bg(Selected)` 的默认档当行底：五色皮肤没配 `sel_bg` 时那一档落在
/// `self.sel`，也就是主题色**实底**；而文件夹图标由始至终只有 `accent(Base)` 一种颜色
/// （他 2026-11-06 定的），同色压同色就整枚吞进底里——他报的「左栏目录图标颜色不对」
/// 就是这一条：图标没错，是行底变成了主题色实底。
pub fn sel_face(s: &Skin, base: u32) -> u32 {
    if s.sel_bg != 0 {
        s.sel_bg
    } else {
        mix(base, s.accent(AccentRole::Base), 0.10)
    }
}

/// 图标钮「选中态」那层底的画法（皮肤键 `sf.sel_bg_mode`）：
/// `0` = 不画（返回 `None`），`1` = 主题色实底，`2` = 与所在栏同色（传进来的 `bar_bg`）。
/// 全软件图标钮的选中底只从这里取，不许各宿主自己判；它和行选中纱 [`sel_face`]
/// 是两回事——那一支是列表行/分类行的淡纱，这一支是按钮被选中时那块实底。
pub fn sel_btn_bg(s: &Skin, bar_bg: u32) -> Option<u32> {
    match crate::theme::visual().sel_bg_mode() {
        0 => None,
        1 => Some(s.accent(AccentRole::Base)),
        _ => Some(bar_bg),
    }
}

/// 唯一一次"往一块底掺基准色"的算式。`SkinRoles::tint_on` 与 `glass::Pal::tint` 都走它，
/// 免得同一件事在两个文件里各写一遍。
pub fn mix_onto(mix_with: u32, base: u32, step: f64) -> u32 {
    mix(base, mix_with, step)
}

impl Skin {
    /// 悬停态的字 / 图标用哪一支：**一律主题色本体**。
    ///
    /// 列表式三态是常态深墨 → 悬停主题色 → 选中实底白；按钮、分段、页签、列表行
    /// 都用同一条。原来这里算的是"站在 `accent(Deep)` 那块底上看得清的墨"，
    /// 实际落回来是黑/白，指针压上去字色不动，看着就是"悬停没反应"。
    /// 底色已经统一成中性雾（`state_bg(Hover)`），主题色本体压在上面看得清。
    pub fn ink_hot(&self) -> u32 {
        self.accent(AccentRole::Base)
    }
}

impl SkinRoles for Skin {
    fn surface(&self, s: Surface) -> u32 {
        match s {
            Surface::Base => self.win,
            Surface::Canvas => self.canvas,
            Surface::Grid => self.grid,
            Surface::Pane => self.pane,
            Surface::Raised => self.chrome_hi,
            Surface::Popup => self.popup,
            Surface::Field => {
                if self.field != 0 {
                    self.field
                } else {
                    self.canvas
                }
            }
            // 第 6 色：显式设了才是它，0 = 让调用点按老角色回落（`glass::blank`）。
            Surface::Blank => crate::theme::visual().blank(),
        }
    }

    fn text(&self, r: TextRole) -> u32 {
        // 全软件的字只有四支笔：黑、白、灰、主题色。正文取本皮肤"主墨"那一支
        // （深色皮肤的主墨是近白、浅色皮肤是近黑），次级/弱化/占位/禁用一律并回同一支灰，
        // 主题色块上的字按对比度在黑白里挑。四支一律由 `ink_four` 从皮肤键现算，
        // 不再各自读 `ink_faint` / `ink_off` / `acc_ink` 这些第二来源。
        let four = crate::theme::ink_four(self);
        let main = if lum(self.ink) <= lum(self.ink_inv) {
            four[0]
        } else {
            four[1]
        };
        match r {
            TextRole::Primary => main,
            TextRole::Secondary | TextRole::Faint | TextRole::Disabled => four[2],
            TextRole::OnAccent => {
                let la = lum(four[3]);
                if (lum(four[0]) - la).abs() >= (lum(four[1]) - la).abs() {
                    four[0]
                } else {
                    four[1]
                }
            }
        }
    }

    fn icon(&self, r: IconRole) -> u32 {
        match r {
            // 图标三态统一到 [`icon_ink`]：常态是主墨黑档、激活是主题色本体、禁用归灰。
            // 这里只留「拿不到控件状态与底」时的兜底，宿主能拿到 State/bg 就必须走 icon_ink。
            IconRole::Default => self.text(TextRole::Primary),
            IconRole::Active => self.accent(AccentRole::Base),
            IconRole::Disabled => self.text(TextRole::Disabled),
        }
    }

    fn border(&self, r: BorderRole) -> u32 {
        if self.five && r == BorderRole::ControlHot {
            // 五色皮肤只有一支静止边框色（`line`）。指上去时不另配第二支边色，
            // 而是让这一支跟着全场那一档悬停雾走——深浅仍是 `st.hover_mix` 那一个数，
            // 与按钮底、菜单行的悬停同一个算法（输入框的悬停反馈就落在描边上）。
            return self.state_bg(StateRole::Hover, self.line);
        }
        match r {
            BorderRole::Hair => self.line,
            BorderRole::Soft => self.line_soft,
            BorderRole::Control => {
                if self.line_ctl != 0 {
                    self.line_ctl
                } else {
                    // 老皮肤没写 `line_ctl`：按钮/输入的描边原来是 `line_soft`，照旧。
                    self.line_soft
                }
            }
            BorderRole::Check => {
                if self.check_edge != 0 {
                    self.check_edge
                } else if self.line_ctl != 0 {
                    self.line_ctl
                } else {
                    // 老皮肤：勾选方块原先用 `Hair`（= line）。
                    self.line
                }
            }
            BorderRole::ControlHot => {
                if self.line_ctl_hi != 0 {
                    self.line_ctl_hi
                } else if self.line_ctl != 0 {
                    self.line_ctl
                } else {
                    // 老皮肤：输入框悬停描边原先是 `hov`，照旧。
                    self.hov
                }
            }
        }
    }

    /// 勾选/单选方块的面底。0 = 回落输入底（设计稿里 .B 是白、.A 是 --ctl）。
    fn check_fill(&self) -> u32 {
        if self.check_bg != 0 {
            self.check_bg
        } else {
            self.surface(Surface::Field)
        }
    }

    /// 滑条走过的那一截。0 = 回落主题色本体（老皮肤照旧）。
    fn slider_fill(&self) -> u32 {
        if self.slider_fill != 0 {
            self.slider_fill
        } else {
            self.accent(AccentRole::Base)
        }
    }

    fn state(&self, r: StateRole) -> u32 {
        match r {
            // 悬停/按下只有一处算式（[`SkinRoles::state_bg`]），这里问它要落在窗底上的那一档。
            // `hov` / `prs` 两支老槽位不再是颜色来源——它们掺的是主题色，就是那层粉。
            StateRole::Hover => self.state_bg(StateRole::Hover, self.win),
            StateRole::Pressed => self.state_bg(StateRole::Pressed, self.win),
            // 换源：Task 7 起 = `accent(Base)`，`sel` 槽退场（出厂默认两支实测同值）。
            StateRole::Selected => self.sel,
            // 换源：Task 7 起 = `accent(Base)` 描边，不做 lighten（"比主题色更亮"那一档不许存在）。
            StateRole::Focus => self.focus,
        }
    }

    fn state_bg(&self, r: StateRole, base: u32) -> u32 {
        // 皮肤给了这三档的**面底色**就直接用（老皮肤的设计稿多是中性面，例如 `--segOn:#e9edf1`）；
        // 没给（=0）就掺中性那一支：浅底往墨、深底往白，深浅只由 `st.hover_mix` / `st.press_mix` 定。
        // 原来是往主题色掺——掺出来的那层粉他 2026-11-05 点名不要，全场悬停一律中性。
        match r {
            StateRole::Hover if self.hov_bg != 0 => self.hov_bg,
            StateRole::Pressed if self.prs_bg != 0 => self.prs_bg,
            StateRole::Selected if self.sel_bg != 0 => self.sel_bg,
            StateRole::Hover => mix(base, self.mix_with(), crate::theme::visual().hover_mix()),
            StateRole::Pressed => mix(base, self.mix_with(), crate::theme::visual().press_mix()),
            StateRole::Selected => self.sel,
            StateRole::Focus => self.focus,
        }
    }

    fn accent(&self, r: AccentRole) -> u32 {
        match r {
            AccentRole::Base => self.acc,
            // 加深那一档就是五色里的第五支 `b.accent_deep`，不再现算"白底掺 22% 主题色"
            // ——那一档落在浅底上正是淡粉，是主题色的第三个出处。
            AccentRole::Deep => self.mark,
            AccentRole::OnAccent => self.text(TextRole::OnAccent),
        }
    }

    /// 唯一一支掺色基准（定案：一个皮肤只允许掺一种颜色）。
    ///
    /// 由界面底的亮度挑一头：深底掺白、浅底掺黑，一支皮肤里不许两头都用。
    /// 方向与既存的 `ink_inv` **相反**（那一支是"压在亮主色上的字"，深底要挑黑），
    /// 所以不复用它。皮肤重定键表（Task 16）后由 `mix_with=` 这一键覆盖。
    fn mix_with(&self) -> u32 {
        if lum(self.win) > 0.5 {
            0x0a0a0a
        } else {
            0xff_ff_ff
        }
    }

    fn tint(&self, step: f64) -> u32 {
        mix(self.win, self.mix_with(), step)
    }

    fn tint_on(&self, base: u32, step: f64) -> u32 {
        mix_onto(self.mix_with(), base, step)
    }

    fn ink_on(&self, bg: u32) -> u32 {
        let lb = lum(bg);
        // 两支字色都比一遍：谁离底更远用谁。深色主题色上取亮字、主题色上取暗字，
        // 不用再让调用方自己判断"这块底深不深"。
        if (lum(self.ink) - lb).abs() >= (lum(self.ink_inv) - lb).abs() {
            self.ink
        } else {
            self.ink_inv
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::glass_skin;

    #[test]
    fn roles_are_one_entry_per_semantic() {
        let sk = glass_skin();
        // 图标常态与正文共用「主墨黑档」，悬停才是主题色；灰色只留给次级文字。
        assert_eq!(sk.icon(IconRole::Default), sk.text(TextRole::Primary));
        assert_eq!(sk.icon(IconRole::Active), sk.accent(AccentRole::Base));
        // 文字只剩四支笔：图标三态也必须落在这四支里，不许出现第五种字色。
        let four = crate::theme::ink_four(&sk);
        for r in [IconRole::Default, IconRole::Active, IconRole::Disabled] {
            assert!(four.contains(&sk.icon(r)), "图标色跑出四支笔");
        }
        for r in [
            TextRole::Primary,
            TextRole::Secondary,
            TextRole::Faint,
            TextRole::Disabled,
            TextRole::OnAccent,
        ] {
            assert!(four.contains(&sk.text(r)), "文字色跑出四支笔");
        }
    }

    #[test]
    fn selected_is_accent_itself_and_hot_ink_follows_deep() {
        // 2026-11-04 他看着转换页拍板：选中的分段/行/页签底就是主题色本体，
        // 不许再有"深底掺 42%"那一档暗橄榄；悬停字色问 ink_hot（随 Deep 底翻深浅）。
        let sk = glass_skin();
        assert_eq!(sk.state(StateRole::Selected), sk.accent(AccentRole::Base));
        // ink_hot 必须在 Deep 底上看得清：它就是 ink_on(Deep)，不会等于 Deep 自己
        assert_ne!(sk.ink_hot(), sk.accent(AccentRole::Deep));
    }

    #[test]
    fn one_mix_base_per_skin() {
        let dark = glass_skin();
        assert_eq!(dark.mix_with(), 0xffffff, "深底皮肤掺白");
        let mut light = glass_skin();
        light.win = 0xf2f3f5;
        assert_eq!(
            light.mix_with(),
            0x0a0a0a,
            "浅底皮肤掺黑——只能有一支，由底决定"
        );
        // 阶梯必须朝同一边单调，不许有的档掺白有的档掺黑
        let steps: Vec<u32> = [0.06, 0.12, 0.2, 0.35, 0.55]
            .iter()
            .map(|s| dark.tint(*s))
            .collect();
        for w in steps.windows(2) {
            assert!(lum(w[1]) > lum(w[0]), "两档算出同一个色或方向反了");
        }
    }

    #[test]
    fn accent_deep_is_the_only_derived_shade() {
        let sk = glass_skin();
        let base = sk.accent(AccentRole::Base);
        assert_ne!(sk.accent(AccentRole::Deep), base);
        assert!(
            lum(sk.accent(AccentRole::Deep)) < lum(base),
            "只许更深：没有比主题色更亮那一档"
        );
        assert!(lum(sk.accent(AccentRole::OnAccent)) < lum(base));
    }

    #[test]
    fn state_roles_are_opaque_colors() {
        let sk = glass_skin();
        // 按下是换底不是叠层：PaintSpec 里没有 alpha，这一档必须是实色
        for r in [
            StateRole::Hover,
            StateRole::Pressed,
            StateRole::Selected,
            StateRole::Focus,
        ] {
            assert_ne!(sk.state(r), 0);
        }
    }
}
