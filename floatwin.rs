#![allow(unsafe_op_in_unsafe_fn)]
//! 从画布模式那根线上摘下来的图：一扇只装它自己的悬浮窗。
//!
//! 脸和绳上那张是同一套（`line::card_flat`：倒圆角 + 上亮下暗一圈灰边），只是没有夹子、
//! 没有标题条。摘下来之后怎么动它，一律照旧画布（`refwin`）里那一张图的做法搬，不另发明：
//! - 滚轮缩放：一格 1.1 倍，指针压着那一点缩完还压着，倍率 0.02~40（`refwin::zoom_all`）；
//!   倍率按这张图自己的原图尺寸算，刚摘下来那一刻就是"卡片那一格对应的倍率"。
//! - 按住图的边或角拖：改这一张的尺寸，对边（或对角）钉住不动，宽高按原图比例一起走，
//!   感应宽 6 设计像素、压在边上换双向箭头 —— 全是 `refwin::apply_resize` 那一段。
//! - Shift+滚轮转角度：画布那扇没有旋转，这一条是新加的，一格 3°。
//! - 右键菜单：复制图像 / 粘贴剪贴板图片 / 删除这张（关掉这一扇），和画布那三项同名同序。
//!   自绘玻璃浮层（2026-11-09），行字跟全软件同一支笔，不再用系统原生的 TrackPopupMenu。
//! - 右上角一颗 ✕：关掉这一张。
//!
//! 刚摘下来那一刻先用绳上那一档缩略图顶住（手一松就看见，不等解码），后台直接把
//! **原图那一档**解出来换上 —— 2026-11-14 他拍板：摘下来就是要原图，不要中间档。
//! 走 `job::open_long` 只读原图解码，**不往缩略图库写任何数据**（缩略图只有
//! (226,156) 一档）；唯一让步是超 16MP 的巨档压到画布 `refwin::MAX_PIX` 那条
//! 预算为止，不然几扇悬浮图就能把内存吃穿。
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::ui::tokens::Tokens;
use crate::{Rgba, appicon, clip, dec, job, line, refwin, scan};
use windows::Win32::Foundation::{
    COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

const CLASS: &str = "XseeRefFloat";
/// 原图那一档回来了（lparam 是 `Box<Rgba>` 的指针，收到就收回所有权）
const WM_BIG: u32 = WM_APP + 35;
// 下面这四个数不是我自己挑的，是旧画布 `refwin.rs` 里那一套
/// 滚轮一格 1.1 倍
const STEP: f64 = 1.1;
/// 一张图的倍率区间（相对它自己的原图尺寸）
const SCALE_MIN: f64 = 0.02;
const SCALE_MAX: f64 = 40.0;
/// Shift+滚轮一格转多少度（画布没有旋转，这条是新加的）
const TURN_STEP: f64 = 3.0;
/// 右上角关闭钮：半径、离卡片边的距离（设计像素）
const X_R: f64 = 9.0;
const X_PAD: f64 = 7.0;
/// 滚轮消息的按键状态位（winuser.h 的 MK_SHIFT）
const MK_SHIFT: u16 = 0x0004;
/// 单边最长这么多像素：倍率上限按原图算，一张 8000 宽的图乘到 40 就是几十万像素宽，
/// 那一面 DIB 根本节不出来，所以先把可见尺寸钉在这里，滚过头就当到顶了。
const SIDE_MAX: f64 = 8192.0;

/// 按住的是哪条边/哪个角（和画布 `refwin` 同一套八条，判据在 `ui::resize`）
type Grip = crate::ui::resize::Edge;

fn grip_cursor(g: Grip) -> PCWSTR {
    crate::ui::resize::grip_cursor(g)
}

/// 正在拖边改尺寸。起始的框、倍率、中心和对边那个钉住的点全按按下那一刻记：
/// 拖的过程中每一下都从这一份重算，不累加，所以再快的移动也不会漂。
#[derive(Clone, Copy)]
struct Rz {
    grip: Grip,
    w0: i32,
    h0: i32,
    scale0: f64,
    /// 按下那一刻这扇窗的中心（屏幕坐标）：算指针在卡片里的位置要用它，
    /// 用正在变的那个中心会一边拖一边漂。
    c0: (i32, i32),
    /// 拖的过程中钉住不动的那一点（屏幕坐标）
    anchor: (f64, f64),
}

struct Float {
    path: String,
    /// 这块屏的缩放系数（96dpi = 1）
    k: f64,
    /// 原图尺寸：倍率就是按它算的，和画布那张图同一口径
    nat: (i32, i32),
    scale: f64,
    angle: f64,
    /// 绳上那一档，先顶着
    thumb: Option<Rgba>,
    /// 原图那一份，回来了就换它
    big: Option<Rgba>,
    /// 上一次烘出来的整张（连旋转一起）：命中测试按它
    spr: Option<line::Sprite>,
    /// 现在这一张的卡片边长（未旋转），关闭钮和四条边的命中都按它算
    card: (i32, i32),
    /// 关闭钮在卡片自己坐标里的圆心和半径
    xbtn: (f64, f64),
    xr: f64,
    /// 按住挪动时：指针相对窗口左上角那一点
    grab: Option<(i32, i32)>,
    rz: Option<Rz>,
    /// 窗口中心（屏幕坐标）：缩放、旋转、拖边都绕它算
    center: (i32, i32),
}

fn map() -> &'static Mutex<HashMap<isize, Float>> {
    static M: OnceLock<Mutex<HashMap<isize, Float>>> = OnceLock::new();
    M.get_or_init(Default::default)
}

fn pw(s: &str) -> &'static [u16] {
    Box::leak(
        s.encode_utf16()
            .chain([0])
            .collect::<Vec<u16>>()
            .into_boxed_slice(),
    )
}

static REGISTERED: AtomicBool = AtomicBool::new(false);

unsafe fn register() {
    if REGISTERED.load(Ordering::SeqCst) {
        return;
    }
    REGISTERED.store(true, Ordering::SeqCst);
    let hinst = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
    let (hicon, hicon_sm) = appicon::load();
    let cls = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(wndproc),
        hInstance: hinst,
        hIcon: hicon,
        hIconSm: hicon_sm,
        hCursor: LoadCursorW(None, IDC_SIZEALL).unwrap_or_default(),
        lpszClassName: PCWSTR(pw(CLASS).as_ptr()),
        ..Default::default()
    };
    if RegisterClassExW(&cls) == 0 {
        REGISTERED.store(false, Ordering::SeqCst);
    }
}

/// 摘下来一张。`tl` = 卡片左上角落在屏幕上的哪一点，`bx` = 它此刻多大（照绳上那一格）：
/// 松手在哪儿就在哪儿接着，不重排也不弹到别处。
pub fn spawn(path: &str, thumb: Rgba, k: f64, tl: POINT, bx: (i32, i32)) {
    let nat = job::open_size(path)
        .map(|(w, h)| (w as i32, h as i32))
        .unwrap_or((thumb.w as i32, thumb.h as i32));
    spawn_at(path.to_string(), Some(thumb), nat, k, tl, bx, true);
}

/// 起一扇。`fetch` = 要不要后台再取 1400 那一档（剪贴板里那张位图没有文件，取不了）。
fn spawn_at(
    path: String,
    thumb: Option<Rgba>,
    nat: (i32, i32),
    k: f64,
    tl: POINT,
    bx: (i32, i32),
    fetch: bool,
) {
    let (nw, nh) = (nat.0.max(1), nat.1.max(1));
    // 刚摘下来那一刻的倍率：卡片那一格宽 ÷ 原图宽（画布落一张图进去也是这个算法）
    let scale = (bx.0.max(8) as f64 / nw as f64).clamp(SCALE_MIN, cap_scale(nw, nh));
    let (dw, dh) = fit(nw, nh, scale);
    unsafe {
        register();
        let hinst = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TOOLWINDOW,
            PCWSTR(pw(CLASS).as_ptr()),
            // 没有标题条，但任务管理器、放大镜、辅助功能按标题认这张
            PCWSTR(pw(&path).as_ptr()),
            WS_POPUP,
            tl.x,
            tl.y,
            dw,
            dh,
            None,
            None,
            Some(hinst),
            None,
        ) else {
            return;
        };
        map().lock().unwrap().insert(
            hwnd.0 as isize,
            Float {
                path: path.clone(),
                k,
                nat: (nw, nh),
                scale,
                angle: 0.0,
                thumb,
                big: None,
                spr: None,
                card: (dw, dh),
                xbtn: (0.0, 0.0),
                xr: (X_R * k).max(5.0),
                grab: None,
                rz: None,
                center: (tl.x + dw / 2, tl.y + dh / 2),
            },
        );
        present(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        if !fetch || path.is_empty() {
            return;
        }
        // HWND 不是 Send：把句柄数字递过去，线程里再认一次窗口还在不在
        let key = hwnd.0 as isize;
        std::thread::spawn(move || {
            job::init_com();
            // 摘下来就是要原图（2026-11-14 他拍板）：长边照原图给，超 16MP 预算的
            // 巨档压到画布同一条为止。open_long 只读不写，thumbs.idx 里不会多出档。
            let long = tier_cap(nw, nh).round().max(1.0) as u32;
            let Ok(t) = job::open_long(&path, long) else {
                return;
            };
            let raw = Box::into_raw(Box::new(t.img));
            let h = HWND(key as *mut core::ffi::c_void);
            if IsWindow(Some(h)).as_bool() {
                let _ = PostMessageW(Some(h), WM_BIG, WPARAM(0), LPARAM(raw as isize));
            } else {
                drop(Box::from_raw(raw));
            }
        });
    }
}

/// 原图档的天花板：画布 `refwin::MAX_PIX` 的 16MP 预算折成这张图的长边。
/// 不超预算的图给足 1:1 原图；超了的等比压到预算为止 —— 巨档整张 1:1
/// 一位图就是几百 MB，几扇悬浮图就能把内存吃穿，画布那边也是同一条。
fn tier_cap(nw: i32, nh: i32) -> f64 {
    let (nw, nh) = (nw.max(1) as f64, nh.max(1) as f64);
    let s = (refwin::MAX_PIX as f64 / (nw * nh)).sqrt().min(1.0);
    nw.max(nh) * s
}

/// 倍率上限：画布那档 40 倍是按原图算的，可一张大图的 40 倍是几十万像素宽，那一面 DIB
/// 节不出来。所以取两者里小的那个 —— 小图仍然能到 40 倍，大图到 8192 宽为止。
fn cap_scale(nw: i32, nh: i32) -> f64 {
    SCALE_MAX
        .min((SIDE_MAX / nw.max(1) as f64).min(SIDE_MAX / nh.max(1) as f64))
        .max(SCALE_MIN)
}

/// 这个倍率下这张多大（宽高始终按原图比例一起走，和画布同一句）
fn fit(nw: i32, nh: i32, scale: f64) -> (i32, i32) {
    let cap = SIDE_MAX as i32;
    (
        ((nw as f64 * scale).round() as i32).clamp(8, cap),
        ((nh as f64 * scale).round() as i32).clamp(8, cap),
    )
}

/// 重烘一扇：按现在的 scale/angle 烘一张，连同摆位一起推上去
unsafe fn present(hwnd: HWND) {
    let Ok(mut g) = map().lock() else { return };
    let Some(f) = g.get_mut(&(hwnd.0 as isize)) else {
        return;
    };
    let Some(src) = f.big.as_ref().or(f.thumb.as_ref()) else {
        return;
    };
    let (dw, dh) = fit(f.nat.0, f.nat.1, f.scale);
    let Some(mut flat) = line::card_flat(src, dw, dh, f.k) else {
        return;
    };
    // 右上角那颗关闭钮：圆心离两条边都是 inset + r
    let inset = (X_PAD * f.k).round() as i32;
    let r = f.xr;
    let (cx, cy) = ((dw - inset) as f64 - r, inset as f64 + r);
    f.xbtn = (cx, cy);
    draw_close(flat.as_mut_ptr(), dw, dh, cx, cy, r, f.k);
    let sp = line::rotate(
        line::Sprite {
            w: dw,
            h: dh,
            ax: (dw as f64) / 2.0,
            ay: (dh as f64) / 2.0,
            px: flat,
        },
        f.angle,
    );
    f.card = (dw, dh);
    let (x, y) = (
        f.center.0 - sp.ax.round() as i32,
        f.center.1 - sp.ay.round() as i32,
    );
    f.spr = Some(sp);
    upload(hwnd, f.spr.as_ref().unwrap(), x, y);
}

/// 右上角那颗：深色圆 + 亮边 + 一道 ✕。暗图亮图上都得认得出这是个钮，
/// 所以底盘压深、字描亮，不跟照片抢颜色。
unsafe fn draw_close(px: *mut u32, w: i32, h: i32, cx: f64, cy: f64, r: f64, k: f64) {
    let d = (r * 2.0).round() as i32;
    let (left, top) = ((cx - r).round() as i32, (cy - r).round() as i32);
    // 统一像素版：圆角取 `Tokens`（10 的 DPI 等比），盘 + 亮边 + 两笔 ✕ 都由 `ui::paint_px` 落。
    // 压在照片上，常态也要一块深盘才看得清，所以走 `close_plate` 那一支。
    let tk = Tokens::new(k);
    let rect = RECT {
        left,
        top,
        right: left + d,
        bottom: top + d,
    };
    crate::ui::paint_px::close_plate(
        px,
        w,
        h,
        &rect,
        &tk,
        crate::ui::control::State::default(),
        crate::ui::paint_px::CloseColors {
            hover: line::gray8(0.16),
            press: line::gray8(0.16),
            ink: line::gray8(0.94),
            dim: line::gray8(0.94),
        },
        line::gray8(0.16),
        line::gray8(0.78),
    );
}

/// 把烘好的那张推给这一扇：分层窗口，圆角外一律 alpha 0，那一片系统判点不着
unsafe fn upload(hwnd: HWND, sp: &line::Sprite, x: i32, y: i32) {
    let screen = GetDC(None);
    let Some((bmp, bits)) = line::dib(screen, sp.w, sp.h) else {
        let _ = ReleaseDC(None, screen);
        return;
    };
    std::ptr::copy_nonoverlapping(
        sp.px.as_ptr(),
        bits as *mut u32,
        (sp.w as usize) * (sp.h as usize),
    );
    let mem = CreateCompatibleDC(Some(screen));
    let _ = SelectObject(mem, HGDIOBJ(bmp.0));
    let size = SIZE { cx: sp.w, cy: sp.h };
    let pos = POINT { x, y };
    let srcp = POINT { x: 0, y: 0 };
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let _ = UpdateLayeredWindow(
        hwnd,
        Some(screen),
        Some(&pos),
        Some(&size),
        Some(mem),
        Some(&srcp),
        COLORREF(0),
        Some(&bf),
        ULW_ALPHA,
    );
    let _ = DeleteDC(mem);
    let _ = DeleteObject(HGDIOBJ(bmp.0));
    let _ = ReleaseDC(None, screen);
}

/// 窗口客户区里那一点回到卡片自己坐标里（先把歪掉的角度转回来）。
/// 关闭钮和四条边的命中判定都走这一条，所以图转到任何角度都还按得准。
fn card_pt(f: &Float, x: i32, y: i32) -> Option<(f64, f64)> {
    let sp = f.spr.as_ref()?;
    let (s, c) = f.angle.to_radians().sin_cos();
    let dx = x as f64 + 0.5 - sp.ax;
    let dy = y as f64 + 0.5 - sp.ay;
    Some((
        c * dx + s * dy + (f.card.0 as f64) / 2.0,
        -s * dx + c * dy + (f.card.1 as f64) / 2.0,
    ))
}

fn hit_x(f: &Float, x: i32, y: i32) -> bool {
    match card_pt(f, x, y) {
        Some((ux, uy)) => (ux - f.xbtn.0).hypot(uy - f.xbtn.1) <= f.xr + 2.0,
        None => false,
    }
}

/// 指针压在图的哪条边/哪个角上（判据在 `ui::resize::edge_hit`，和画布同一份：靠边不到感应宽，
/// 而且那个方向还得够宽，不然小图上四条边一起亮）。
fn card_grip(f: &Float, x: i32, y: i32) -> Option<Grip> {
    let (ux, uy) = card_pt(f, x, y)?;
    let r = RECT {
        left: 0,
        top: 0,
        right: f.card.0,
        bottom: f.card.1,
    };
    crate::ui::resize::edge_hit(
        &r,
        (ux.round() as i32, uy.round() as i32),
        &Tokens::new(f.k),
    )
}

/// 这个抓法里钉住不动的那一点，在卡片坐标里的哪儿（对边中点或对角）
fn anchor_of(g: Grip, w: f64, h: f64) -> (f64, f64) {
    crate::ui::resize::anchor(g, w, h)
}

/// 卡片坐标里那一点在屏幕上落在哪儿（绕这扇窗的中心转过去）
fn to_screen(f: &Float, ux: f64, uy: f64) -> (f64, f64) {
    let (s, c) = f.angle.to_radians().sin_cos();
    let (dx, dy) = (ux - (f.card.0 as f64) / 2.0, uy - (f.card.1 as f64) / 2.0);
    (
        f.center.0 as f64 + c * dx - s * dy,
        f.center.1 as f64 + s * dx + c * dy,
    )
}

/// 指针在按下那一刻那份框里的坐标：用记下来的那个中心算，别用正在变的那个
fn rz_card_pt(rz: &Rz, angle: f64, sx: i32, sy: i32) -> (f64, f64) {
    let (s, c) = angle.to_radians().sin_cos();
    let dx = sx as f64 - rz.c0.0 as f64;
    let dy = sy as f64 - rz.c0.1 as f64;
    (
        c * dx + s * dy + (rz.w0 as f64) / 2.0,
        -s * dx + c * dy + (rz.h0 as f64) / 2.0,
    )
}

/// 拖边那一趟：按抓住的那条边算新倍率，对边（或对角）钉住不动，宽高按原图比例一起走。
/// 每一步都从按下那一刻那份框重算，不累加。
fn apply_resize(f: &mut Float, rz: Rz, ux: f64, uy: f64) -> bool {
    let (w0, h0) = (rz.w0.max(1) as f64, rz.h0.max(1) as f64);
    // 角上取两个方向里幅度大的那个，指针往哪个方向拉都跟手。
    // 卡片坐标里按下那一刻那份框就是 l=0,t=0,r=w0,b=h0。
    let k = crate::ui::resize::scale_from(rz.grip, ux, uy, w0, h0);
    let ns = (rz.scale0 * k).clamp(SCALE_MIN, cap_scale(f.nat.0, f.nat.1));
    let (dw, dh) = fit(f.nat.0, f.nat.1, ns);
    if (dw, dh) == (f.card.0, f.card.1) {
        return false;
    }
    // 让对边/对角那一点还压在按下那一刻的位置上：从锚点反解出新中心
    let (s, c) = f.angle.to_radians().sin_cos();
    let (ax, ay) = anchor_of(rz.grip, dw as f64, dh as f64);
    let (dx, dy) = (ax - (dw as f64) / 2.0, ay - (dh as f64) / 2.0);
    f.center = (
        (rz.anchor.0 - (c * dx - s * dy)).round() as i32,
        (rz.anchor.1 - (s * dx + c * dy)).round() as i32,
    );
    f.scale = ns;
    true
}

/// 剪贴板此刻有没有能贴进来的东西：位图先算，文件列表也算（和画布 clip_ready 同一口径）
fn clip_ready() -> bool {
    refwin::clipboard_has_image() || clip::clipboard_paths().0.iter().any(|p| scan::is_image(p))
}

/// 把剪贴板里那张贴成新的一扇，落在这扇右边错开一格，别完全压住原来那张：
/// 位图先试（截图工具给的走这条），再试文件列表 —— 从资源管理器复制一张图片文件，
/// 系统剪贴板里给的是路径，那也是他要的"贴进来"（和画布那扇同一个顺序）。
unsafe fn paste_clip(hwnd: HWND) {
    let (k, tl, bx, nat) = {
        let g = map().lock().unwrap();
        let Some(f) = g.get(&(hwnd.0 as isize)) else {
            return;
        };
        let mut rc = RECT::default();
        let _ = GetWindowRect(hwnd, &mut rc);
        (
            f.k,
            POINT {
                x: rc.right + (24.0 * f.k).round() as i32,
                y: rc.top,
            },
            f.card,
            f.nat,
        )
    };
    if let Some(v) = refwin::clipboard_image() {
        // View 里那一份是 GDI 直接能用的 BGRA，换成这套光栅要的 RGBA
        let px = dec::bgra_to_rgba(&v.px, v.w * 4, v.w, v.h);
        let img = Rgba { w: v.w, h: v.h, px };
        spawn_at(
            String::new(),
            Some(img),
            (v.w as i32, v.h as i32),
            k,
            tl,
            bx,
            false,
        );
        return;
    }
    if let Some(p) = clip::clipboard_paths().0.iter().find(|p| scan::is_image(p)) {
        let n = job::open_size(p)
            .map(|(w, h)| (w as i32, h as i32))
            .unwrap_or(nat);
        // 这一条手边没有现成的缩略图，先空着开一扇，后台那一档回来就亮
        spawn_at(p.clone(), None, n, k, tl, bx, true);
    }
}

// ── 右键菜单：自绘玻璃浮层（和主窗右键菜单同一支笔） ──────────────────
//
// 原生 TrackPopupMenu 的字是系统画的，全软件那四支笔（黑/白/灰/主题色）够不着，
// 是唯一一处和别家菜单读成两套的右键菜单（他 2026-11-09 定：统一）。
// 做法照主窗那套浮层：独立 WS_POPUP 小窗 + 开窗那一刻抓的屏幕快照垫底 +
// `ui::menu::draw_panel`（落地影 / 磨砂壳 / 逐行）一锅端。卡片本身只有图那么大，
// 菜单塞不进去，独立小窗是唯一出路（主窗右键菜单也是这么开的）。
//
// 三个坑（2026-11-08 首版真机看不见菜单的根因，改的时候别踩回去）：
// 1. 建 GDI 资源时用的屏幕 DC **必须先 ReleaseDC 之后就不再碰**——所有
//    CreateCompatibleDC/Bitmap/BitBlt 都做完，最后一步才 ReleaseDC，否则建出来的
//    位图是坏的，整块画不出来。
// 2. 快照位图选中进 DC 之后**留在里面**，不许 SelectObject 还原——menu_frame 每帧
//    都从它搬底图，选出去就只剩 1×1 默认黑位图，整块底全黑。
// 3. 收尾时内存缓冲的位图要先选出来再 DeleteDC，否则每次开菜单漏一个 DC + 位图。

// 宿主（主窗口）递过来的当下主题：菜单的脸跟主窗同一支笔。
// 还没喂过（独立探针直起画布那类）才按系统 DPI 现算出厂默认。
thread_local! {
    static TH: RefCell<Option<crate::theme::Theme>> = const { RefCell::new(None) };
}

/// 主窗每画一帧就递一份当下主题。原样收下（一份 Theme 就百来字节，一帧一次不心疼）：
/// 皮肤设置窗的草稿（字号/透明度）不动皮肤名也要能跟上来。
pub fn set_theme(th: &crate::theme::Theme) {
    TH.with(|c| *c.borrow_mut() = Some(th.clone()));
}

fn menu_theme() -> crate::theme::Theme {
    TH.with(|c| c.borrow().clone()).unwrap_or_else(|| unsafe {
        let dc = GetDC(None);
        let dpi = GetDeviceCaps(Some(dc), LOGPIXELSX);
        let _ = ReleaseDC(None, dc);
        crate::theme::Theme::new(&crate::theme::default_name(), "", dpi as f64 / 96.0)
    })
}

const MI_COPY: usize = 1;
const MI_PASTE: usize = 2;
const MI_DEL: usize = 3;

struct FloatMenu {
    hwnd: HWND,
    owner: HWND,
    /// 菜单窗在屏幕上的位置（含落地影余量）。
    win: RECT,
    /// 面板与行矩形都是**菜单窗客户区坐标**；`rows` 下标对齐 `mrows`。
    panel: RECT,
    rows: Vec<(usize, RECT)>,
    mrows: Vec<crate::ui::menu::Row<'static>>,
    th: crate::theme::Theme,
    font: HFONT,
    font_sm: HFONT,
    /// 开窗那一刻的整屏快照：磨砂壳要从它采样，四角才透得出真实桌面。
    snap: HDC,
    snap_bmp: HBITMAP,
    snap_org: POINT,
    /// 整帧缓冲：快照、影、面、字先合成完，最后一笔上屏，不露中间态。
    mem: HDC,
    mem_old: HGDIOBJ,
    /// 上一帧指针位置（屏幕坐标）：动过才重画。
    cur: POINT,
}

thread_local! {
    static MENU: RefCell<Option<Box<FloatMenu>>> = const { RefCell::new(None) };
}

unsafe fn menu_close() {
    let p = MENU.with(|c| c.borrow_mut().take());
    let Some(p) = p else { return };
    // 捕获随窗销毁自动交还，这里不用 ReleaseCapture（它会回一条 CAPTURECHANGED）。
    let _ = DestroyWindow(p.hwnd);
    let _ = DeleteObject(HGDIOBJ(p.snap_bmp.0));
    let _ = DeleteDC(p.snap);
    // 内存缓冲：位图先选出来再删，DC 才删得干净（不然每开一次菜单漏一份）
    let bmp = SelectObject(p.mem, p.mem_old);
    if !bmp.is_invalid() {
        let _ = DeleteObject(bmp);
    }
    let _ = DeleteDC(p.mem);
    for h in [p.font, p.font_sm] {
        if !h.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(h.0));
        }
    }
}

unsafe fn menu_show(owner: HWND, cx: i32, cy: i32) {
    menu_close();
    let Some(path) = map()
        .lock()
        .unwrap()
        .get(&(owner.0 as isize))
        .map(|f| f.path.clone())
    else {
        return;
    };
    let th = menu_theme();
    let tk = Tokens::new(th.scale);
    // 三项、灰显条件、分隔线位置都照原生版一字不差
    let defs: [(usize, &str, bool); 3] = [
        (MI_COPY, "复制图像", !path.is_empty()),
        (MI_PASTE, "粘贴剪贴板图片", clip_ready()),
        (MI_DEL, "删除这张", true),
    ];
    let mut mrows: Vec<crate::ui::menu::Row<'static>> = Vec::with_capacity(defs.len() + 1);
    for (i, &(id, label, on)) in defs.iter().enumerate() {
        // 「删除这张」上面那道分隔线，照画布那一份
        if i == 2 {
            mrows.push(crate::ui::menu::Row::separator());
        }
        mrows.push(crate::ui::menu::Row {
            id,
            label,
            key: "",
            icon: crate::menuicons::find_label(label),
            sep: false,
            submenu: false,
            checked: false,
            check_end: false,
            disabled: !on,
        });
    }
    // 字号认主窗弹层那一块（`th.zf[Z_POPUP]`），和主窗右键菜单同源
    let (px, bold) = th.zf[crate::theme::Z_POPUP];
    let font = crate::ui::fonts::make(&th.face, px, bold);
    let font_sm = crate::ui::fonts::make(&th.face, px, bold);
    let sdc = GetDC(None);
    let mut lw = 0;
    for r in &mrows {
        if !r.sep {
            lw = lw.max(crate::ui::paint_gdi::measure(sdc, r.label, font).0);
        }
    }
    let _ = ReleaseDC(None, sdc);
    let pw = crate::theme::menu_width(th.scale, lw, 0);
    let ph = crate::ui::menu::panel_height_skin(&mrows, &tk, &th.skin);
    // 面板贴着右键那一点开，整扇夹进工作区；四周给落地影留余量。
    // 锚点认消息自带的坐标（客户区 → 屏幕），不问 GetCursorPos：处理消息的间隙
    // 真光标可能已经挪走，自动化投递时更不能落到别处去。
    let margin = crate::glass::shadow_reach(th.scale).max((10.0 * th.scale) as i32) + 2;
    let mut cur = POINT { x: cx, y: cy };
    let _ = ClientToScreen(owner, &mut cur);
    let mon = MonitorFromPoint(cur, MONITOR_DEFAULTTONEAREST);
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let _ = GetMonitorInfoW(mon, &mut mi);
    let lo = |v: i32, a: i32, b: i32| v.clamp(a, b.max(a));
    let pl = lo(
        cur.x,
        mi.rcWork.left + margin,
        mi.rcWork.right - margin - pw,
    );
    let pt_ = lo(
        cur.y,
        mi.rcWork.top + margin,
        mi.rcWork.bottom - margin - ph,
    );
    let win = RECT {
        left: pl - margin,
        top: pt_ - margin,
        right: pl + pw + margin,
        bottom: pt_ + ph + margin,
    };
    let panel = RECT {
        left: margin,
        top: margin,
        right: margin + pw,
        bottom: margin + ph,
    };
    let mut rows: Vec<(usize, RECT)> = Vec::with_capacity(mrows.len());
    let mx = crate::ui::menu::menu_pad(&tk, &th.skin);
    let rh = crate::ui::menu::menu_row_h(&tk, &th.skin);
    let mut cy = panel.top + crate::ui::menu::menu_top_pad(&tk, &th.skin);
    for (i, r) in mrows.iter().enumerate() {
        let h = if r.sep {
            tk.px(crate::theme::MENU_SEP_H)
        } else {
            rh
        };
        rows.push((
            i,
            RECT {
                left: panel.left + mx,
                top: cy,
                right: panel.right - mx,
                bottom: cy + h,
            },
        ));
        cy += h;
    }
    // 快照 + 内存缓冲：**所有用屏幕 DC 的 GDI 资源先建完，最后才 ReleaseDC**（坑 1）。
    let (mw_, mh_) = (
        mi.rcMonitor.right - mi.rcMonitor.left,
        mi.rcMonitor.bottom - mi.rcMonitor.top,
    );
    let screen = GetDC(None);
    let snap_bmp = CreateCompatibleBitmap(screen, mw_, mh_);
    let snap = CreateCompatibleDC(Some(screen));
    // 快照位图选中后留在 DC 里（坑 2：选出去以后每帧搬的是 1×1 黑位图）
    let _ = SelectObject(snap, HGDIOBJ(snap_bmp.0));
    let _ = BitBlt(
        snap,
        0,
        0,
        mw_,
        mh_,
        Some(screen),
        mi.rcMonitor.left,
        mi.rcMonitor.top,
        SRCCOPY,
    );
    let mem = CreateCompatibleDC(Some(screen));
    let mem_bmp = CreateCompatibleBitmap(screen, win.right - win.left, win.bottom - win.top);
    let mem_old = SelectObject(mem, HGDIOBJ(mem_bmp.0));
    let _ = ReleaseDC(None, screen);
    let mwnd = menu_make_window(win, owner);
    if mwnd.is_invalid() {
        let bmp = SelectObject(mem, mem_old);
        if !bmp.is_invalid() {
            let _ = DeleteObject(bmp);
        }
        let _ = DeleteDC(mem);
        let _ = DeleteObject(HGDIOBJ(snap_bmp.0));
        let _ = DeleteDC(snap);
        for h in [font, font_sm] {
            if !h.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(h.0));
            }
        }
        return;
    }
    MENU.with(|c| {
        *c.borrow_mut() = Some(Box::new(FloatMenu {
            hwnd: mwnd,
            owner,
            win,
            panel,
            rows,
            mrows,
            th,
            font,
            font_sm,
            snap,
            snap_bmp,
            snap_org: POINT {
                x: mi.rcMonitor.left,
                y: mi.rcMonitor.top,
            },
            mem,
            mem_old,
            cur,
        }));
    });
    // 先露窗、**同步**把首帧整块合成并贴到窗口表面，再校验区域：这条消息返回时
    // 表面已经是一帧成品，系统等不到"开窗了但还没画"的那一帧空白。最后才挂捕获。
    let _ = SetWindowPos(
        mwnd,
        None,
        win.left,
        win.top,
        win.right - win.left,
        win.bottom - win.top,
        SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );
    MENU.with(|c| {
        if let Ok(mut b) = c.try_borrow_mut() {
            if let Some(p) = b.as_mut() {
                if p.hwnd == mwnd {
                    let hdc = GetDC(Some(mwnd));
                    menu_frame(p);
                    let _ = BitBlt(
                        hdc,
                        0,
                        0,
                        win.right - win.left,
                        win.bottom - win.top,
                        Some(p.mem),
                        0,
                        0,
                        SRCCOPY,
                    );
                    let _ = ReleaseDC(Some(mwnd), hdc);
                    let _ = ValidateRect(Some(mwnd), None);
                }
            }
        }
    });
    let _ = SetCapture(mwnd);
}

/// 一整帧先在内存位图里合成完（快照 → 影 → 磨砂面 → 逐行），调用方一次 BitBlt 上屏。
unsafe fn menu_frame(p: &mut FloatMenu) {
    let (w, h) = (p.win.right - p.win.left, p.win.bottom - p.win.top);
    let _ = BitBlt(
        p.mem,
        0,
        0,
        w,
        h,
        Some(p.snap),
        p.win.left - p.snap_org.x,
        p.win.top - p.snap_org.y,
        SRCCOPY,
    );
    let mut ui = crate::ui::control::Ui::new();
    let tk = Tokens::new(p.th.scale);
    let pt = (p.cur.x - p.win.left, p.cur.y - p.win.top);
    crate::ui::menu::draw_panel(
        p.mem,
        &mut ui,
        &tk,
        &p.th.skin,
        crate::ui::menu::Chrome::Frost,
        &p.panel,
        &p.mrows,
        &p.rows,
        pt,
        None,
        None,
        p.font,
        p.font_sm,
        crate::ui::menu::Style::new(
            p.th.style.is_fine(),
            p.th.style != crate::theme::Style::Plain,
        ),
    );
}

unsafe fn menu_paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    MENU.with(|c| {
        if let Ok(mut b) = c.try_borrow_mut() {
            if let Some(p) = b.as_mut() {
                if p.hwnd == hwnd {
                    let (w, h) = (p.win.right - p.win.left, p.win.bottom - p.win.top);
                    menu_frame(p);
                    let _ = BitBlt(hdc, 0, 0, w, h, Some(p.mem), 0, 0, SRCCOPY);
                }
            }
        }
    });
    let _ = EndPaint(hwnd, &ps);
}

unsafe fn menu_move(hwnd: HWND, cx: i32, cy: i32) {
    let mut cur = POINT { x: cx, y: cy };
    let _ = ClientToScreen(hwnd, &mut cur);
    MENU.with(|c| {
        if let Ok(mut b) = c.try_borrow_mut() {
            if let Some(p) = b.as_mut() {
                if cur != p.cur {
                    p.cur = cur;
                    let h = p.hwnd;
                    let _ = InvalidateRect(Some(h), None, false);
                }
            }
        }
    });
}

unsafe fn menu_click(hwnd: HWND, cx: i32, cy: i32) {
    let mut cur = POINT { x: cx, y: cy };
    let _ = ClientToScreen(hwnd, &mut cur);
    let mut owner = HWND::default();
    let mut pick: Option<usize> = None;
    let mut outside = false;
    MENU.with(|c| {
        if let Ok(b) = c.try_borrow() {
            if let Some(p) = b.as_ref() {
                owner = p.owner;
                let (x, y) = (cur.x - p.win.left, cur.y - p.win.top);
                if x < p.panel.left || x >= p.panel.right || y < p.panel.top || y >= p.panel.bottom
                {
                    outside = true;
                } else if let Some(&(i, _)) = p
                    .rows
                    .iter()
                    .find(|(_, r)| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
                {
                    if let Some(r) = p.mrows.get(i) {
                        if !r.sep && !r.disabled {
                            pick = Some(r.id);
                        }
                    }
                }
            }
        }
    });
    if let Some(id) = pick {
        menu_close();
        // 命令跟原生版一字不差：复制图像 / 贴成新的一扇 / 关掉这一张
        let path = map()
            .lock()
            .unwrap()
            .get(&(owner.0 as isize))
            .map(|f| f.path.clone());
        match id {
            MI_COPY => {
                if let Some(p) = path {
                    let _ = clip::copy_image(&p);
                }
            }
            MI_PASTE => {
                if IsWindow(Some(owner)).as_bool() {
                    paste_clip(owner);
                }
            }
            _ => {
                if IsWindow(Some(owner)).as_bool() {
                    let _ = DestroyWindow(owner);
                }
            }
        }
        return;
    }
    if outside {
        menu_close();
    }
}

unsafe extern "system" fn menu_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = (
        (lp.0 & 0xffff) as u16 as i16 as i32,
        ((lp.0 >> 16) & 0xffff) as u16 as i16 as i32,
    );
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            menu_paint(hwnd);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            menu_move(hwnd, x, y);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => LRESULT(0),
        WM_LBUTTONUP => {
            menu_click(hwnd, x, y);
            LRESULT(0)
        }
        WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MBUTTONDOWN => {
            menu_close();
            LRESULT(0)
        }
        // 捕获被别人拿走（点进了别的窗）：菜单跟着收，别留一层浮着的
        WM_CAPTURECHANGED => {
            if lp.0 != hwnd.0 as isize {
                menu_close();
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

const MENU_CLASS: &str = "XseeRefFloatMenu";
static MENU_REG: AtomicBool = AtomicBool::new(false);

unsafe fn menu_make_window(win: RECT, owner: HWND) -> HWND {
    if !MENU_REG.load(Ordering::SeqCst) {
        let hinst = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
        let cls = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(menu_wndproc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(pw(MENU_CLASS).as_ptr()),
            ..Default::default()
        };
        MENU_REG.store(RegisterClassExW(&cls) != 0, Ordering::SeqCst);
    }
    CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
        PCWSTR(pw(MENU_CLASS).as_ptr()),
        PCWSTR::null(),
        WS_POPUP,
        win.left,
        win.top,
        (win.right - win.left).max(1),
        (win.bottom - win.top).max(1),
        Some(owner),
        None,
        Some(HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0)),
        None,
    )
    .unwrap_or_default()
}

/// 按下那一下要开始干什么
enum Act {
    None,
    Move((i32, i32)),
    Size(Rz),
    Close,
}

unsafe fn center_of(hwnd: HWND) -> (i32, i32) {
    let mut rc = RECT::default();
    let _ = GetWindowRect(hwnd, &mut rc);
    ((rc.left + rc.right) / 2, (rc.top + rc.bottom) / 2)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let key = hwnd.0 as isize;
    let (x, y) = ((lp.0 & 0xffff) as u16 as i32, ((lp.0 >> 16) as u16) as i32);
    match msg {
        WM_LBUTTONDOWN => {
            let mut act = Act::None;
            if let Some(f) = map().lock().unwrap().get_mut(&key) {
                if hit_x(f, x, y) {
                    act = Act::Close;
                } else if let Some(g) = card_grip(f, x, y) {
                    let (ax, ay) = anchor_of(g, f.card.0 as f64, f.card.1 as f64);
                    act = Act::Size(Rz {
                        grip: g,
                        w0: f.card.0,
                        h0: f.card.1,
                        scale0: f.scale,
                        c0: f.center,
                        anchor: to_screen(f, ax, ay),
                    });
                } else {
                    // 记下指针在卡片里的哪一点，拖的时候让那一点一直压在指针底下
                    act = Act::Move((x, y));
                }
            }
            match act {
                Act::Close => {
                    let _ = DestroyWindow(hwnd);
                }
                Act::Size(rz) => {
                    if let Some(f) = map().lock().unwrap().get_mut(&key) {
                        f.rz = Some(rz);
                    }
                    let _ = SetCapture(hwnd);
                }
                Act::Move(g) => {
                    if let Some(f) = map().lock().unwrap().get_mut(&key) {
                        f.grab = Some(g);
                    }
                    let _ = SetCapture(hwnd);
                }
                Act::None => {}
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let mut sized = false;
            let mut to = None;
            // 指针位置按消息里那两点算（客户区 → 屏幕），不去问系统：
            // 这样探针发一条移动消息就能验拖边，也免得消息排队时按到别处的光标。
            let mut pt = POINT { x, y };
            let _ = ClientToScreen(hwnd, &mut pt);
            if let Some(f) = map().lock().unwrap().get_mut(&key) {
                if let Some(r) = f.rz {
                    let (ux, uy) = rz_card_pt(&r, f.angle, pt.x, pt.y);
                    sized = apply_resize(f, r, ux, uy);
                } else if let Some((gx, gy)) = f.grab {
                    // 按下那一点还在指针底下：按客户区算位移，再叠到窗口现在的位置上
                    to = Some((x - gx, y - gy));
                }
            }
            if sized {
                present(hwnd);
                return LRESULT(0);
            }
            if let Some((dx, dy)) = to {
                let mut rc = RECT::default();
                let _ = GetWindowRect(hwnd, &mut rc);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    rc.left + dx,
                    rc.top + dy,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
                let c = center_of(hwnd);
                if let Some(f) = map().lock().unwrap().get_mut(&key) {
                    f.center = c;
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            if let Some(f) = map().lock().unwrap().get_mut(&key) {
                f.grab = None;
                f.rz = None;
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            // 指针压在图的边或角上换双向箭头（画布那扇同一句）；正在拖边时按抓住的那条算，
            // 图变大后指针已经在图里头了，箭头也不该跳回默认。
            if (lp.0 & 0xffff) as u32 == HTCLIENT {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let _ = ScreenToClient(hwnd, &mut pt);
                let g = {
                    let g = map().lock().unwrap();
                    match g.get(&key) {
                        Some(f) => f.rz.map(|r| r.grip).or_else(|| card_grip(f, pt.x, pt.y)),
                        None => None,
                    }
                };
                if let Some(g) = g {
                    if let Ok(c) = LoadCursorW(None, grip_cursor(g)) {
                        SetCursor(Some(c));
                    }
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_RBUTTONUP => {
            menu_show(hwnd, x, y);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let keys = (wp.0 & 0xffff) as u16;
            // 格数在 wParam 高字（GET_WHEEL_DELTA_WPARAM），lparam 里那两点是光标位置
            let up = ((wp.0 >> 16) as u16) as i16 > 0;
            let mut redraw = false;
            if let Some(f) = map().lock().unwrap().get_mut(&key) {
                if keys & MK_SHIFT != 0 {
                    f.angle += if up { TURN_STEP } else { -TURN_STEP };
                    redraw = true;
                } else {
                    let g = if up { STEP } else { 1.0 / STEP };
                    let ns = (f.scale * g).clamp(SCALE_MIN, cap_scale(f.nat.0, f.nat.1));
                    let k = ns / f.scale;
                    if (k - 1.0).abs() > 1e-9 {
                        // 指针压着那一点缩完还压着（和画布 zoom_all 同式）
                        let px = ((lp.0 & 0xffff) as u16) as i16 as f64;
                        let py = ((lp.0 >> 16) as u16) as i16 as f64;
                        f.center = (
                            (px + (f.center.0 as f64 - px) * k).round() as i32,
                            (py + (f.center.1 as f64 - py) * k).round() as i32,
                        );
                        f.scale = ns;
                        redraw = true;
                    }
                }
            }
            if redraw {
                present(hwnd);
            }
            LRESULT(0)
        }
        WM_BIG => {
            let big = Box::from_raw(lp.0 as *mut Rgba);
            if let Some(f) = map().lock().unwrap().get_mut(&key) {
                f.big = Some(*big);
            }
            present(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            map().lock().unwrap().remove(&key);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
