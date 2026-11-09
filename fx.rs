//! 栏上图标的光晕层：只管稿子里那三层光，别的都不碰。
//!
//! 移动与按下的**运动**（放大、磁吸、压扁、倾角、连锁弹跳、橡皮筋）早就在
//! `iconzoom.rs` 里做完了，还带着自己的 `icon_fx` 键和外观菜单那一排；这一层不重做
//! 那些，只补稿子里画在图标底下的光。
//!
//! 数字与"哪一套有什么"全部照 `测试4.html`：
//!
//! - **点击**那一圈主题色光晕是六套共有的（`.btn:active::before`）：圆心钉在钮的
//!   50% / 60%，半径从 0.45 倍涨到满（`circle` 不写尺寸 = 到最远角），中心 `.42`
//!   一路线性到 70% 处透明；`.06s` 涨开、`.2s` 淡出。
//! - **移动**时那束跟着指针走的追光只有"立体倾斜"有（`#tilt .btn::after`）：
//!   26 设计像素、中心 `.30`、72% 处透明、框内缩 1 像素。
//!   橡皮筋那一套移动时只换个色，稿子里它没有这一层。
//! - **底部压痕影**只有"弹簧按压"那一套有（`#press .btn.down::after`）：左右各让 8、
//!   贴底 3、高 6、黑 `.55` 糊开。
//!
//! 他 2026-11-09 两次点过：移动和点击各有什么，稿子里写得清清楚楚，统一加就全废了。

use crate::iconzoom;

/// 按下那一圈光晕：圆心的不透明度、衰减到全透明处占满半径的比例、涨开的起始倍率。
pub const PRESS_PEAK: f64 = 0.42;
pub const PRESS_ZERO: f64 = 0.70;
pub const PRESS_FROM: f64 = 0.45;
/// 圆心在钮里的位置：横向正中、纵向 60%。
pub const PRESS_CX: f64 = 0.50;
pub const PRESS_CY: f64 = 0.60;

/// 移动时的追光（只有立体倾斜）：半径（设计像素）、中心不透明度、衰减位置、框内缩。
pub const TRACK_REACH: f64 = 26.0;
pub const TRACK_PEAK: f64 = 0.30;
pub const TRACK_ZERO: f64 = 0.72;
pub const TRACK_INSET: i32 = 1;

/// 底部压痕影（只有弹簧按压）：左右各让、贴底、高、黑的浓度（设计像素）。
pub const DENT_SIDE: f64 = 8.0;
pub const DENT_LIFT: f64 = 3.0;
pub const DENT_H: f64 = 6.0;
pub const DENT_PEAK: f64 = 0.55;

/// 这一套移动时要不要那束跟着指针的追光。稿子里只有方案四点头，
/// 橡皮筋、连锁、按压、磁吸、放大那几套移动时都没有。
pub fn tracks(mode: u32) -> bool {
    mode == iconzoom::FX_TILT
}

/// 这一套按下时要不要底部压痕影。稿子里只有方案八有。
pub fn dents(mode: u32) -> bool {
    mode == iconzoom::FX_JELLY
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_tilt_gets_the_tracking_glow() {
        let modes = [
            iconzoom::FX_ZOOM,
            iconzoom::FX_MAGNET,
            iconzoom::FX_JELLY,
            iconzoom::FX_TILT,
            iconzoom::FX_CHAIN,
            iconzoom::FX_RUBBER,
        ];
        let got: Vec<_> = modes.iter().filter(|m| tracks(**m)).collect();
        assert_eq!(got.len(), 1, "移动时的追光只能有一套有：{got:?}");
        assert!(tracks(iconzoom::FX_TILT));
        assert!(!tracks(iconzoom::FX_RUBBER), "橡皮筋移动时稿子里没有光晕");
    }

    #[test]
    fn dent_belongs_to_the_squash_scheme_only() {
        assert!(dents(iconzoom::FX_JELLY));
        assert!(!dents(iconzoom::FX_TILT));
        assert!(!dents(iconzoom::FX_CHAIN));
        assert!(!dents(iconzoom::FX_RUBBER));
    }

    #[test]
    fn press_glow_numbers_come_from_the_draft() {
        // 涨开倍率必须小于 1（稿子从 scale(.45) 起），衰减位置在 70% 那一圈
        assert!((PRESS_FROM - 0.45).abs() < 1e-9);
        assert!((PRESS_ZERO - 0.70).abs() < 1e-9);
        assert!(PRESS_PEAK > TRACK_PEAK, "按下的那圈要比追光浓");
    }
}
