//! 像素缓冲后端：参考画布走 `UpdateLayeredWindow`，拿不到 `BeginPaint` 那张 HDC 的
//! 磨砂，只能逐像素写预乘 BGRA。这里收的是那块缓冲的公共落笔：实色块、纱、圆角
//! 覆盖度、发丝边、四角备份与混回。
//!
//! 与 `paint_gdi` 的分工：GDI 那条给出"角色 + 状态 → 颜色"，这块给出"颜色 → 像素"。
//! 两边的几何口径都来自 `tokens` 与 `glass::rr_cov`，不另立一套。

#![allow(unsafe_op_in_unsafe_fn)]

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{DT_SINGLELINE, DT_VCENTER, HDC, HFONT};

use super::control::State;
use super::dialog;
use super::tokens::{Space, Tokens};

/// 关闭钮三态用到的四支色：底在悬停/按下时才铺，字分常态与悬停两档。
/// 颜色由宿主按自己那条标题条的配色喂进来（画布条走 `theme::Strip`，
/// 对话框走角色），这里只负责落笔，不再另推一套皮肤。
#[derive(Clone, Copy, Default)]
pub struct CloseColors {
    pub hover: u32,
    pub press: u32,
    pub ink: u32,
    pub dim: u32,
}

/// 标题条几何：条高与关闭钮方框，**和 GDI 侧 `ui::dialog` 同一份**。
/// 返回 `(条高, 关闭钮方框)`；方框贴右上、与条垂直居中。
pub fn titlebar_metrics(w: i32, tk: &Tokens) -> (i32, RECT) {
    let h = dialog::titlebar_h(tk);
    let bar = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    };
    (h, dialog::close_rect(bar, tk))
}

/// 标题条底（像素后端）：整条实色 + 底缘一道发丝。返回条高。
/// 整条 alpha 钉成不透 —— 它是操作件，跟着背景一起透就按不住了。
pub unsafe fn titlebar(px: *mut u32, w: i32, h: i32, tk: &Tokens, fill: u32, edge: u32) -> i32 {
    let (sh, _) = titlebar_metrics(w, tk);
    put(
        px,
        w,
        h,
        &RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: sh,
        },
        fill,
    );
    let ew = tk.px(1.0).max(1);
    put(
        px,
        w,
        h,
        &RECT {
            left: 0,
            top: (sh - ew).max(0),
            right: w,
            bottom: sh,
        },
        edge,
    );
    sh
}

/// 标题文字：左内缩取 `Space::Md`、竖直居中；右界由宿主给
/// （画布条右边还压着透明度滑块，不能按关闭钮的位置截）。
pub unsafe fn titlebar_text(
    hdc: HDC,
    tk: &Tokens,
    bar: RECT,
    right: i32,
    title: &str,
    ink: u32,
    font: HFONT,
) {
    let r = RECT {
        left: bar.left + tk.space(Space::Md),
        top: bar.top,
        right: right.max(bar.left),
        bottom: bar.bottom,
    };
    super::paint_gdi::text(hdc, &r, title, ink, font, DT_SINGLELINE | DT_VCENTER);
}

/// 关闭钮（像素后端）：悬停/按下底 + 两笔对角 ✕，圆角取 `Tokens::radius`。
/// 常态不铺底（对话框那套），只有指上去才亮。
pub unsafe fn close(
    px: *mut u32,
    w: i32,
    h: i32,
    r: &RECT,
    tk: &Tokens,
    st: State,
    c: CloseColors,
) {
    close_core(px, w, h, r, tk, st, c, None);
}

/// 压在照片上的那一颗：常态也要一块深盘 + 一圈亮边才看得清（悬浮图用）。
/// 盘与边由宿主给色，✕ 仍走同一支笔画。
pub unsafe fn close_plate(
    px: *mut u32,
    w: i32,
    h: i32,
    r: &RECT,
    tk: &Tokens,
    st: State,
    c: CloseColors,
    plate: u32,
    plate_ring: u32,
) {
    close_core(px, w, h, r, tk, st, c, Some((plate, plate_ring)));
}

unsafe fn close_core(
    px: *mut u32,
    w: i32,
    h: i32,
    r: &RECT,
    tk: &Tokens,
    st: State,
    c: CloseColors,
    plate: Option<(u32, u32)>,
) {
    let d = (r.right - r.left).min(r.bottom - r.top);
    if px.is_null() || d <= 0 {
        return;
    }
    let rad = tk.radius(d);
    if let Some((pc, rc)) = plate {
        block(px, w, h, r, rad, pc);
        ring(px, w, h, r, rad, rc);
    }
    // 悬停不铺底（2026-11-07 全场统一）：只把 ✕ 提亮，并按下的那一档才压深。
    if st.pressed {
        block(px, w, h, r, rad, c.press);
    }
    let ink = if st.disabled {
        c.dim
    } else if st.hover || st.pressed || plate.is_some() {
        c.ink
    } else {
        c.dim
    };
    // ✕ 的笔画大小唯一来源是 `g.icon`，方框只是上限（写死过大不溢出、过小不缩没）。
    // 默认 icon=18 → 笔画与原 0.42×34 方框逐像素一致。
    let gsz = tk.icon_fit(d) as f64;
    x_stroke(px, w, h, r, gsz, ink);
}

/// 两笔对角。笔画宽度、端点半径都按 GDI 侧 `glyphs::stroke_svg` 那套比例：
/// 臂长 3u、笔画 1.4u，u = 0.68·glyph/6（glyph 即 `g.icon`，默认 18 时与旧式一致）。逐像素按到线的距离给覆盖率，弧上不台阶。
unsafe fn x_stroke(px: *mut u32, w: i32, h: i32, r: &RECT, d: f64, col: u32) {
    let cx = (r.left + r.right) as f64 / 2.0;
    let cy = (r.top + r.bottom) as f64 / 2.0;
    let u = (d * 0.68 / 6.0).max(0.5);
    let arm = 3.0 * u;
    let half = (1.4 * u / 2.0).max(0.5);
    let x0 = (cx - arm).floor() as i32;
    let x1 = (cx + arm).ceil() as i32;
    let y0 = (cy - arm).floor() as i32;
    let y1 = (cy + arm).ceil() as i32;
    for y in y0..=y1 {
        for x in x0..=x1 {
            let dx = x as f64 + 0.5 - cx;
            let dy = y as f64 + 0.5 - cy;
            if dx.abs() > arm || dy.abs() > arm {
                continue;
            }
            let dist = (dx - dy).abs().min((dx + dy).abs()) / std::f64::consts::SQRT_2;
            let cov = (half + 0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                put_cov(px, w, h, x, y, col, cov);
            }
        }
    }
}

/// 往后备面上直接写一块实色：连 alpha 一起写。GDI 的 FillRect 只给 RGB，
/// alpha 那四个字节它抹成 0，那一块就跟着背景一起透出去。
/// 传进来的颜色是主题那套 COLORREF（alpha 字节天生是 0），这一句负责补成不透。
pub unsafe fn put(px: *mut u32, w: i32, h: i32, r: &RECT, argb: u32) {
    if px.is_null() {
        return;
    }
    let argb = argb | 0xFF00_0000;
    let (x0, y0) = (r.left.max(0), r.top.max(0));
    let (x1, y1) = (r.right.min(w), r.bottom.min(h));
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let row = (x1 - x0) as usize;
    for y in y0..y1 {
        let p = px.add(y as usize * w as usize + x0 as usize);
        std::slice::from_raw_parts_mut(p, row).fill(argb);
    }
}

/// 在分层窗口的后备面上盖一层半透明色（预乘合成，跟 `UpdateLayeredWindow` 那套一致）。
/// 图片那种 alpha=255 的地方就是普通插值；背景那条 RGB 是 0，按预乘补上。
// 审计留档（2026-11-04）：暂无宿主。像素后端专用的整块色纱；当前浮层用的是
// `glass` 的 `blend`，等分层窗需要"像素内压纱"时接上（不可混用 GDI 填充）。
pub unsafe fn veil(px: *mut u32, w: i32, h: i32, r: &RECT, col: u32, alpha: u8) {
    if px.is_null() || alpha == 0 {
        return;
    }
    let (x0, y0) = (r.left.max(0), r.top.max(0));
    let (x1, y1) = (r.right.min(w), r.bottom.min(h));
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let a = alpha as u32;
    let ia = 255 - a;
    let sr = ((col >> 16) & 0xff) * a / 255;
    let sg = ((col >> 8) & 0xff) * a / 255;
    let sb = (col & 0xff) * a / 255;
    for y in y0..y1 {
        let p = px.add(y as usize * w as usize + x0 as usize);
        for i in 0..(x1 - x0) as usize {
            let d = *p.add(i);
            let da = d >> 24;
            let dr = ((d >> 16) & 0xff) * ia / 255;
            let dg = ((d >> 8) & 0xff) * ia / 255;
            let db = (d & 0xff) * ia / 255;
            let na = (a + da * ia / 255).min(255);
            *p.add(i) = (na << 24) | ((sr + dr) << 16) | ((sg + dg) << 8) | (sb + db);
        }
    }
}

/// 那一块钉成不透。写在 GDI 贴完之后：不管那一路把 alpha 落成了什么，
/// 该实的地方不该跟着背景透出去。
pub unsafe fn opaque(px: *mut u32, w: i32, h: i32, r: &RECT) {
    if px.is_null() {
        return;
    }
    let (x0, y0) = (r.left.max(0), r.top.max(0));
    let (x1, y1) = (r.right.min(w), r.bottom.min(h));
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let row = (x1 - x0) as usize;
    for y in y0..y1 {
        let p = px.add(y as usize * w as usize + x0 as usize);
        let s = std::slice::from_raw_parts_mut(p, row);
        for v in s.iter_mut() {
            *v |= 0xFF00_0000;
        }
    }
}

/// 预乘 BGRA 目标上叠一层"覆盖度 cov"的不透明色：cov 就是抗锯齿后的边。
pub unsafe fn put_cov(px: *mut u32, w: i32, h: i32, x: i32, y: i32, col: u32, cov: f64) {
    if x < 0 || y < 0 || x >= w || y >= h || cov <= 0.0 {
        return;
    }
    let i = (y as usize) * (w as usize) + (x as usize);
    if cov >= 0.999 {
        *px.add(i) = 0xff00_0000 | col;
        return;
    }
    let d = *px.add(i);
    let a = (cov * 255.0).round() as u32;
    let n = 255 - a;
    let ds = ((d >> 8) & 0xff, d & 0xff);
    let ss = ((col >> 8) & 0xff, col & 0xff);
    let da = (d >> 24) & 0xff;
    let oa = (a + da * n / 255).min(255);
    let r = (((col >> 16) & 0xff) * a + ((d >> 16) & 0xff) * n) / 255;
    let g = (ss.0 * a + ds.0 * n) / 255;
    let b = (ss.1 * a + ds.1 * n) / 255;
    *px.add(i) = (oa << 24) | (r << 16) | (g << 8) | b;
}

/// 一块实色，四角按 `cut` 那一档圆角铺。覆盖度走 `glass::rr_cov`（和主窗口
/// 面板同一个口径），弧上按面积衰减，不再用线性切角（线性切出来的角是菱形的）。
pub unsafe fn block(px: *mut u32, w: i32, h: i32, r: &RECT, cut: i32, col: u32) {
    let rw = (r.right - r.left) as f64;
    let rh = (r.bottom - r.top) as f64;
    if rw <= 0.0 || rh <= 0.0 {
        return;
    }
    let rf = (cut as f64).min(rw * 0.5).min(rh * 0.5).max(0.0);
    for y in r.top.max(0)..r.bottom.min(h) {
        for x in r.left.max(0)..r.right.min(w) {
            let cov = crate::glass::rr_cov((x - r.left) as f64, (y - r.top) as f64, rw, rh, rf);
            put_cov(px, w, h, x, y, col, cov);
        }
    }
}

/// 上面那块的一圈 1px 边，跟着同一档圆角。外圈减内圈就是那条带的覆盖率，
/// 四个角不再是台阶；直边仍是一整行/一整列，代价和以前一样。
pub unsafe fn ring(px: *mut u32, w: i32, h: i32, r: &RECT, cut: i32, col: u32) {
    let rw = (r.right - r.left) as f64;
    let rh = (r.bottom - r.top) as f64;
    if rw <= 0.0 || rh <= 0.0 {
        return;
    }
    let rf = (cut as f64).min(rw * 0.5).min(rh * 0.5).max(0.0);
    if rf < 1.0 {
        put(
            px,
            w,
            h,
            &RECT {
                left: r.left,
                top: r.top,
                right: r.right,
                bottom: r.top + 1,
            },
            col,
        );
        put(
            px,
            w,
            h,
            &RECT {
                left: r.left,
                top: r.bottom - 1,
                right: r.right,
                bottom: r.bottom,
            },
            col,
        );
        put(
            px,
            w,
            h,
            &RECT {
                left: r.left,
                top: r.top,
                right: r.left + 1,
                bottom: r.bottom,
            },
            col,
        );
        put(
            px,
            w,
            h,
            &RECT {
                left: r.right - 1,
                top: r.top,
                right: r.right,
                bottom: r.bottom,
            },
            col,
        );
        return;
    }
    let rad = rf as i32;
    if r.right - r.left > rad * 2 {
        put(
            px,
            w,
            h,
            &RECT {
                left: r.left + rad,
                top: r.top,
                right: r.right - rad,
                bottom: r.top + 1,
            },
            col,
        );
        put(
            px,
            w,
            h,
            &RECT {
                left: r.left + rad,
                top: r.bottom - 1,
                right: r.right - rad,
                bottom: r.bottom,
            },
            col,
        );
        if r.bottom - r.top > rad * 2 {
            put(
                px,
                w,
                h,
                &RECT {
                    left: r.left,
                    top: r.top + rad,
                    right: r.left + 1,
                    bottom: r.bottom - rad,
                },
                col,
            );
            put(
                px,
                w,
                h,
                &RECT {
                    left: r.right - 1,
                    top: r.top + rad,
                    right: r.right,
                    bottom: r.bottom - rad,
                },
                col,
            );
        }
    }
    for (cx, cy) in [
        (r.left, r.top),
        (r.right - rad, r.top),
        (r.left, r.bottom - rad),
        (r.right - rad, r.bottom - rad),
    ] {
        for j in 0..rad {
            for i in 0..rad {
                let lx = (cx + i - r.left) as f64;
                let ly = (cy + j - r.top) as f64;
                let co = crate::glass::rr_cov(lx, ly, rw, rh, rf);
                let ci = crate::glass::rr_cov(
                    lx - 1.0,
                    ly - 1.0,
                    rw - 2.0,
                    rh - 2.0,
                    (rf - 1.0).max(0.0),
                );
                put_cov(px, w, h, cx + i, cy + j, col, (co - ci).clamp(0.0, 1.0));
            }
        }
    }
}

/// 整窗四角：按真实圆角的覆盖度把 alpha 乘下去，边缘像素按面积衰减。
/// 以前是线性切角（每行内缩 `rad−y`），弧上就是一圈台阶；分层窗口的角
/// 既不显示也不收鼠标，这里切成什么样，屏幕上就是什么样。
pub unsafe fn cut_corners(px: *mut u32, w: i32, h: i32, rad: i32) {
    if px.is_null() || rad <= 0 || w <= rad * 2 || h <= rad * 2 {
        return;
    }
    let (wf, hf, rf) = (w as f64, h as f64, rad as f64);
    for y in 0..rad {
        for x in 0..rad {
            let cov = crate::glass::rr_cov(x as f64, y as f64, wf, hf, rf);
            if cov >= 0.999 {
                continue;
            }
            for (xx, yy) in [
                (x, y),
                (w - 1 - x, y),
                (x, h - 1 - y),
                (w - 1 - x, h - 1 - y),
            ] {
                fade(px, w, h, xx, yy, cov);
            }
        }
    }
}

/// 预乘像素的四个字节一起乘覆盖度。全透明那一档是直接清 0，不是留残影。
unsafe fn fade(px: *mut u32, w: i32, h: i32, x: i32, y: i32, cov: f64) {
    if x < 0 || y < 0 || x >= w || y >= h || cov >= 0.999 {
        return;
    }
    let i = (y as usize) * (w as usize) + (x as usize);
    if cov <= 0.0 {
        *px.add(i) = 0;
        return;
    }
    let p = *px.add(i);
    let m = |v: u32| ((v as f64) * cov).round() as u32;
    *px.add(i) = (m((p >> 24) & 0xff) << 24)
        | (m((p >> 16) & 0xff) << 16)
        | (m((p >> 8) & 0xff) << 8)
        | m(p & 0xff);
}

/// 浮层四角的底图备份。浮层是压在画布上的一块，不是窗口边：圆角外面
/// 要露出底下的图/黑底，不能像窗口四角那样直接抹成透明。
pub unsafe fn save_corners(
    px: *mut u32,
    w: i32,
    h: i32,
    r: &RECT,
    rad: i32,
) -> Vec<(i32, i32, u32)> {
    let mut v = Vec::with_capacity((rad.max(0) as usize * rad.max(0) as usize) * 4);
    for j in 0..rad.max(0) {
        for i in 0..rad.max(0) {
            for (x, y) in [
                (r.left + i, r.top + j),
                (r.right - 1 - i, r.top + j),
                (r.left + i, r.bottom - 1 - j),
                (r.right - 1 - i, r.bottom - 1 - j),
            ] {
                if x >= 0 && y >= 0 && x < w && y < h {
                    v.push((x, y, *px.add((y as usize) * (w as usize) + (x as usize))));
                }
            }
        }
    }
    v
}

/// 画完再按覆盖度把四角混回备份：`cov` 处是浮层，`1−cov` 处是底图。
pub unsafe fn restore_corners(
    px: *mut u32,
    w: i32,
    _h: i32,
    r: &RECT,
    rad: i32,
    saved: &[(i32, i32, u32)],
) {
    let rw = (r.right - r.left) as f64;
    let rh = (r.bottom - r.top) as f64;
    let rf = (rad as f64).min(rw * 0.5).min(rh * 0.5).max(0.0);
    for &(x, y, under) in saved {
        let cov = crate::glass::rr_cov((x - r.left) as f64, (y - r.top) as f64, rw, rh, rf);
        let i = (y as usize) * (w as usize) + (x as usize);
        let over = *px.add(i);
        *px.add(i) = if cov >= 0.999 {
            over
        } else if cov <= 0.0 {
            under
        } else {
            let ch = |sh: u32| {
                let a = ((over >> sh) & 0xff) as f64;
                let b = ((under >> sh) & 0xff) as f64;
                (((a * cov + b * (1.0 - cov)).round()) as u32) << sh
            };
            ch(24) | ch(16) | ch(8) | ch(0)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn put_writes_opaque_pixels_and_clips() {
        let mut buf = vec![0u32; 4 * 4];
        let px = buf.as_mut_ptr();
        unsafe {
            put(
                px,
                4,
                4,
                &RECT {
                    left: 0,
                    top: 0,
                    right: 2,
                    bottom: 2,
                },
                0x0012_3456,
            );
            assert_eq!(buf[0], 0xFF12_3456);
            assert_eq!(buf[5], 0xFF12_3456);
            // 越界的部分不写，缓冲保持 0。
            assert_eq!(buf[3], 0);
        }
    }

    #[test]
    fn ring_and_opaque_keep_the_center_intact() {
        let mut buf = vec![0u32; 20 * 20];
        let px = buf.as_mut_ptr();
        unsafe {
            let r = RECT {
                left: 2,
                top: 2,
                right: 18,
                bottom: 18,
            };
            put(px, 20, 20, &r, 0x0088_8888);
            opaque(px, 20, 20, &r);
            ring(px, 20, 20, &r, 4, 0x00ff_ffff);
            assert_eq!(buf[10 * 20 + 10], 0xFF88_8888, "中心沿底色");
            assert_eq!(buf[2 * 20 + 2] >> 24, 0xFF, "边不透");
        }
    }

    #[test]
    fn titlebar_metrics_follow_dialog_and_dpi() {
        for k in [1.0, 1.25, 1.5] {
            let tk = Tokens::new(k);
            let (h, c) = titlebar_metrics(400, &tk);
            assert_eq!(h, dialog::titlebar_h(&tk), "条高取对话框那一份");
            assert!(
                (c.top + c.bottom - h).abs() <= 1,
                "✕ 在条里竖直居中（奇高时差 1 像素）"
            );
            assert_eq!(c.right, 400 - tk.space(Space::Sm), "✕ 贴右上，内缩同一档");
            assert!(c.left > 0 && c.right > c.left, "方框落在条内");
        }
    }

    #[test]
    fn titlebar_paints_only_the_strip_and_stays_opaque() {
        let mut buf = vec![0u32; 100 * 60];
        let tk = Tokens::new(1.25);
        unsafe {
            let sh = titlebar(buf.as_mut_ptr(), 100, 60, &tk, 0x0011_2233, 0x0044_5566);
            assert_eq!(sh, dialog::titlebar_h(&tk));
            for y in 0..sh {
                for x in 0..100 {
                    assert_eq!(buf[(y * 100 + x) as usize] >> 24, 0xFF, "条内不透");
                }
            }
            assert_eq!(buf[((sh - 1) * 100 + 50) as usize], 0xFF44_5566, "底缘发丝");
            for p in buf.iter().skip((sh * 100) as usize) {
                assert_eq!(*p, 0, "条外一个字节都不碰");
            }
        }
    }

    #[test]
    fn close_tiny_and_zero_radius_are_safe() {
        let mut buf = vec![0u32; 8 * 8];
        let tk = Tokens::new(1.0);
        let c = CloseColors {
            hover: 0x0022_3344,
            press: 0x0033_4455,
            ink: 0x00ff_ffff,
            dim: 0x0088_8888,
        };
        let st = State {
            hover: true,
            ..Default::default()
        };
        unsafe {
            let empty = RECT {
                left: 2,
                top: 2,
                right: 2,
                bottom: 6,
            };
            close(buf.as_mut_ptr(), 8, 8, &empty, &tk, st, c);
            assert!(buf.iter().all(|&p| p == 0), "空矩形不动笔");
            // 1×1：半径被钳到 0，仍要落一格。
            let dot = RECT {
                left: 3,
                top: 3,
                right: 4,
                bottom: 4,
            };
            close(buf.as_mut_ptr(), 8, 8, &dot, &tk, st, c);
            assert_eq!(buf[3 * 8 + 3] >> 24, 0xFF);
            assert_eq!(buf[0], 0, "框外不写");
        }
    }

    #[test]
    fn close_keeps_every_channel_premultiplied() {
        // 半透底 + 亮色悬停：抗锯齿那几档最容易把通道写成大于 alpha。
        let mut buf = vec![0x80_40_40_40u32; 40 * 40];
        let tk = Tokens::new(1.5);
        let r = RECT {
            left: 4,
            top: 4,
            right: 32,
            bottom: 32,
        };
        let c = CloseColors {
            hover: 0x00ff_ffff,
            press: 0x00ff_ffff,
            ink: 0x00ff_ffff,
            dim: 0x00ff_ffff,
        };
        unsafe {
            close(
                buf.as_mut_ptr(),
                40,
                40,
                &r,
                &tk,
                State {
                    hover: true,
                    ..Default::default()
                },
                c,
            );
            for &p in buf.iter() {
                let a = (p >> 24) & 0xff;
                for sh in [16, 8, 0] {
                    assert!(((p >> sh) & 0xff) <= a, "通道不得大于 alpha");
                }
            }
        }
    }
}
