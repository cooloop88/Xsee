//! 界面统一层：令牌、颜色角色、状态机、绘制后端、组合控件。
//!
//! 规矩只有三条（设计稿 §2 / §4.9）：
//! 1. 几何只来自 [`tokens`]，窗口里不再出现 `8.0 * k` 这类自己算的数；
//! 2. 颜色只来自 [`palette`] 的角色方法，绘制与测试都不读皮肤槽名；
//! 3. 状态与命中只来自 [`control::Ui`] 这一张表，画出来就登记，点击只查表。
//! 透明度不在这里——那一个效果只走 `crate::glass`。

pub mod bar;
pub mod control;
pub mod dialog;
pub mod field;
pub mod fonts;
pub mod kit;
pub mod layout;
pub mod list;
pub mod menu;
pub mod paint_gdi;
pub mod paint_px;
pub mod palette;
pub mod resize;
pub mod tokens;
