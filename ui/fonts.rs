//! 窗口字体的唯一工厂。
//!
//! 五个窗口（主窗、编辑窗、查看窗、参考窗、截图框）原来各自抄了一份
//! `CreateFontW`，参数必须逐字相同才不至于让同一号字在不同窗口里差半像素。
//! 现在字面、字重、号高、GDI 质量参数只在这里定义，宿主只报「多大、粗不粗」。

#![allow(unsafe_op_in_unsafe_fn)]

use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, DEFAULT_CHARSET, FW_NORMAL, FW_SEMIBOLD,
    HFONT, OUT_DEFAULT_PRECIS,
};
use windows::core::PCWSTR;

/// 默认界面字面。
pub const UI_FACE: &str = "Microsoft YaHei UI";

/// 字号换算：设计像素 → 负字号（GDI 的字符高惯例），最小 9。
/// 单独抽出来是为了能离线钉住三档 DPI 的取值，不依赖 GDI。
pub fn height(px: i32) -> i32 {
    -px.abs().max(9)
}

/// 建字唯一入口。`px` 是设备像素，DPI 由调用方用 `Tokens::px` 先算好。
pub unsafe fn make(face: &str, px: i32, bold: bool) -> HFONT {
    let name: Vec<u16> = face.encode_utf16().chain([0]).collect();
    CreateFontW(
        height(px),
        0,
        0,
        0,
        if bold {
            FW_SEMIBOLD.0 as i32
        } else {
            FW_NORMAL.0 as i32
        },
        0,
        0,
        0,
        DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS,
        CLEARTYPE_QUALITY,
        0x0200,
        PCWSTR(name.as_ptr()),
    )
}

/// 默认字面的那一档。
pub unsafe fn ui(px: i32, bold: bool) -> HFONT {
    make(UI_FACE, px, bold)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tokens::Tokens;

    #[test]
    fn height_is_the_same_rule_at_three_scales() {
        for k in [1.0f64, 1.25, 1.5] {
            let tk = Tokens::new(k);
            assert_eq!(height(tk.px(12.0)), -tk.px(12.0), "k={k}");
            assert_eq!(height(tk.px(13.0)), -tk.px(13.0), "k={k}");
        }
    }

    #[test]
    fn tiny_sizes_clamp_to_nine() {
        assert_eq!(height(4), -9);
        assert_eq!(height(-4), -9);
    }
}
