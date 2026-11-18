//! 边缘缩放与八向抓手：全软件"抓住一条边改大小"只这一处判据。
//!
//! 以前有五份：主窗自己报边、编辑窗自己报八向、画布自报边还另挂 `WS_THICKFRAME`、
//! 悬浮图自算边缘、查看窗用系统原生框（这一处按定案留作例外）。抓手那两份
//! （画布图块、悬浮图）连"哪个角配哪种双向箭头"都各写一遍，改一处不会同步另一处。
//!
//! 这里只管**判据**：压在哪儿、配什么光标、拖到新倍率是多少、钉住的是哪一点。
//! 消息分支本身（`HTCAPTION` / `HTCLIENT` 这些）还是各窗口的事。

#![allow(unsafe_op_in_unsafe_fn)]

use windows::Win32::Foundation::RECT;
use windows::Win32::UI::WindowsAndMessaging::{
    HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT,
    IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE,
};
use windows::core::PCWSTR;

use crate::ui::tokens::Tokens;

/// 能抓住的八条：四边 + 四角。画布图块、悬浮图、窗口边框共用一套名字。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    N,
    E,
    S,
    W,
    Nw,
    Ne,
    Sw,
    Se,
}

/// 那条"再往里就抓不着"的带有多宽。画布和悬浮图原来各写一份 `6 × k`（下限 4），
/// 数值搬到这里只留一处；缩放跟着走，150% 下不会缩成拖不动。
pub fn band(tk: &Tokens) -> i32 {
    tk.px(6.0).max(4)
}

/// 指针压在矩形的哪条边/哪个角。中间不许报边；太窄的一块不给边，
/// 免得小图上四条边一起亮、拖哪都像要动整张。
///
/// 边角重叠时**角优先**：右下角先给 `Se`，这条规则只在这里定一次。
pub fn edge_hit(r: &RECT, pt: (i32, i32), tk: &Tokens) -> Option<Edge> {
    let (x, y) = pt;
    if x < r.left || y < r.top || x >= r.right || y >= r.bottom {
        return None;
    }
    let g = band(tk);
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let l = x - r.left < g && w > g * 2 + 12;
    let rr = r.right - x <= g && w > g * 2 + 12;
    let t = y - r.top < g && h > g * 2 + 12;
    let b = r.bottom - y <= g && h > g * 2 + 12;
    match (l, rr, t, b) {
        (true, _, true, _) => Some(Edge::Nw),
        (_, true, true, _) => Some(Edge::Ne),
        (true, _, _, true) => Some(Edge::Sw),
        (_, true, _, true) => Some(Edge::Se),
        (true, _, _, _) => Some(Edge::W),
        (_, true, _, _) => Some(Edge::E),
        (_, _, true, _) => Some(Edge::N),
        (_, _, _, true) => Some(Edge::S),
        _ => None,
    }
}

/// 那条边配哪种双向箭头。
pub fn grip_cursor(e: Edge) -> PCWSTR {
    match e {
        Edge::Nw | Edge::Se => IDC_SIZENWSE,
        Edge::Ne | Edge::Sw => IDC_SIZENESW,
        Edge::W | Edge::E => IDC_SIZEWE,
        Edge::N | Edge::S => IDC_SIZENS,
    }
}

/// 窗口边框那八条 → `WM_NCHITTEST` 该回的那个数。主窗、编辑窗原来各写一张
/// `match (l, r, t, b)`，边角谁优先各定各的；表只留这一份，窗口自己只管
/// `HTCAPTION` / `HTCLIENT` 这些归属。
// 审计留档（2026-11-04）：暂无宿主。窗口边缘缩放仍用自己的判定，
// 等主窗非客户区改造时接上。
pub fn hit_result(e: Edge) -> u32 {
    match e {
        Edge::Nw => HTTOPLEFT,
        Edge::Ne => HTTOPRIGHT,
        Edge::Sw => HTBOTTOMLEFT,
        Edge::Se => HTBOTTOMRIGHT,
        Edge::W => HTLEFT,
        Edge::E => HTRIGHT,
        Edge::N => HTTOP,
        Edge::S => HTBOTTOM,
    }
}

/// 按**窗口矩形**（屏幕坐标）判这一指压在哪条边框上。
pub fn window_edge(wr: &RECT, pt: (i32, i32), tk: &Tokens) -> Option<u32> {
    edge_hit(wr, pt, tk).map(hit_result)
}

/// 拖到 `(ux, uy)` 时新尺寸相对按下那一刻的倍数。`ux/uy` 是指针在**按下那一刻那份框**
/// 坐标里的位置（左上角为原点）。角上取两个方向里幅度大的那个，指针往哪个方向拉都跟手。
pub fn scale_from(e: Edge, ux: f64, uy: f64, w0: f64, h0: f64) -> f64 {
    match e {
        Edge::E => ux / w0,
        Edge::W => (w0 - ux) / w0,
        Edge::S => uy / h0,
        Edge::N => (h0 - uy) / h0,
        Edge::Se => (ux / w0).max(uy / h0),
        Edge::Sw => ((w0 - ux) / w0).max(uy / h0),
        Edge::Ne => (ux / w0).max((h0 - uy) / h0),
        Edge::Nw => ((w0 - ux) / w0).max((h0 - uy) / h0),
    }
}

/// 拖边时要钉住不动的那一点，在新尺寸自己的坐标里的哪儿（对边中点或对角）。
/// 调用方把它按到按下那一刻记下的屏幕位置上，新框的原点就由此反解。
pub fn anchor(e: Edge, w: f64, h: f64) -> (f64, f64) {
    match e {
        Edge::E => (0.0, h / 2.0),
        Edge::W => (w, h / 2.0),
        Edge::S => (w / 2.0, 0.0),
        Edge::N => (w / 2.0, h),
        Edge::Se => (0.0, 0.0),
        Edge::Sw => (w, 0.0),
        Edge::Ne => (0.0, h),
        Edge::Nw => (w, h),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::RECT;

    fn r() -> RECT {
        RECT {
            left: 0,
            top: 0,
            right: 800,
            bottom: 600,
        }
    }

    #[test]
    fn corners_win_over_edges() {
        let tk = Tokens::new(1.0);
        assert_eq!(edge_hit(&r(), (797, 597), &tk), Some(Edge::Se));
        assert_eq!(edge_hit(&r(), (3, 3), &tk), Some(Edge::Nw));
        assert_eq!(edge_hit(&r(), (799, 300), &tk), Some(Edge::E));
        assert_eq!(edge_hit(&r(), (400, 300), &tk), None, "客户区中间不许报边");
    }

    #[test]
    fn edge_band_scales_with_dpi() {
        let far = edge_hit(&r(), (792, 300), &Tokens::new(1.0));
        let near = edge_hit(&r(), (792, 300), &Tokens::new(1.5));
        assert_eq!(far, None, "100% 下 8 像素这条带之外不算抓手");
        assert_eq!(near, Some(Edge::E), "150% 下同一处必须还抓得住");
    }

    #[test]
    fn narrow_block_gets_no_edges() {
        // 四条边一起亮就等于没有边：窄到让不出拖整张的空当就不报。
        let small = RECT {
            left: 0,
            top: 0,
            right: 20,
            bottom: 20,
        };
        assert_eq!(edge_hit(&small, (1, 1), &Tokens::new(1.0)), None);
    }

    #[test]
    fn anchor_matches_the_pinned_side() {
        // 拖右缘：钉左边、竖直居中；拖左上角：钉右下角。
        assert_eq!(anchor(Edge::E, 100.0, 60.0), (0.0, 30.0));
        assert_eq!(anchor(Edge::W, 100.0, 60.0), (100.0, 30.0));
        assert_eq!(anchor(Edge::Nw, 100.0, 60.0), (100.0, 60.0));
        assert_eq!(anchor(Edge::Se, 100.0, 60.0), (0.0, 0.0));
    }

    #[test]
    fn corner_takes_the_larger_of_two_axes() {
        let k = scale_from(Edge::Se, 200.0, 50.0, 100.0, 100.0);
        assert_eq!(k, 2.0, "横向拉得远就按横向算");
        assert_eq!(scale_from(Edge::E, 25.0, 999.0, 100.0, 100.0), 0.25);
    }
}
