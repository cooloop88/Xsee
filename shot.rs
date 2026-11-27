#![allow(unsafe_op_in_unsafe_fn)]
//! 截屏。右键菜单里的「截屏」进来：主窗先最小化，抓一张整块桌面立刻塞进剪贴板；
//! 随后盖一层冻住的画面。鼠标指到哪块屏、哪个窗口，框就贴上去；按住拖动可以自己
//! 画框，松手不截；框里双击才算落定，裁好的那一块再替换一次剪贴板。右键或 Esc
//! 退出，主窗保持最小化。
//!
//! 只做到窗口这一档：屏幕 → 窗口 → 自定义框。控件级（按钮、列表项）要 UIA，
//! 另外再做。窗口矩形在进模式时一次缓存，鼠标移动只在本地的矩形数组里比，
//! 不跨进程、不碰别的窗口。

use std::ffi::c_void;
use std::sync::Mutex;

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmFlush, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId, Sleep};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCWSTR};

use crate::theme::Skin;
use crate::ui::palette::{AccentRole, BorderRole, SkinRoles, Surface};
use crate::View;

const CLASS: &str = "XseeShot";
/// 压暗后剩多少：115/256 ≈ 45%
const DIM: u32 = 115;
/// 按下之后手要动过这么多物理像素，才算开始画框，免得双击时把框改小
const DRAG_MIN: i32 = 4;
/// 这几类窗口不算"要截的东西"：桌面、任务栏、自己这层盖板
const SKIP: &[&str] = &[
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "XseeShot",
    "Windows.UI.Core.CoreWindow",
];

/// 最近落定的那张。粘贴时先取它，省得再去解系统剪贴板；取完就空，
/// 再粘一次会走剪贴板那条路，同一张能存成第二个文件。
static SLOT: Mutex<Option<View>> = Mutex::new(None);

pub fn take_slot() -> Option<View> {
    SLOT.lock().ok()?.take()
}

fn put_slot(v: View) {
    if let Ok(mut s) = SLOT.lock() {
        *s = Some(v);
    }
}

struct Shot {
    /// 整块虚拟桌面，BGRA 顶朝下
    full: View,
    /// 同一张压暗后的底
    dim: Vec<u8>,
    vx: i32,
    vy: i32,
    vw: i32,
    vh: i32,
    screens: Vec<RECT>,
    /// 顶层窗口的矩形，按 Z 序从前往后
    wins: Vec<RECT>,
    frame: RECT,
    /// 这一轮按下那一刻的框。双击时按它截 —— 双击第一下、第二下的手抖都在这里被挡掉
    press_frame: RECT,
    /// 用户自己拖过框：之后悬停不再改它
    custom: bool,
    armed: bool,
    dragging: bool,
    /// 鼠标中键拖着整块框走
    panning: bool,
    press: POINT,
    result: Option<View>,
    cancel: bool,
    done: bool,
    font: HFONT,
    dpi: i32,
    mem: HDC,
    bmp: HBITMAP,
    /// 选框笔：皮肤的主题色。深色/浅色皮肤各是各的，窗里不写死橙。
    acc: u32,
    /// 提示条的面与字：面取弹层底，字按这块底现挑（`ink_on`，深底出浅字、
    /// 浅底出深字），所以在浅色皮肤上也不会是黑底白字那种硬块。
    tip_bg: u32,
    tip_ink: u32,
    /// 提示条那圈 1px 边：压在同色的桌面截图上时，靠它把块拉出轮廓。
    tip_edge: u32,
}

/// 进来截一张。主窗在这之前已经被最小化，这里不负责还原。
/// `sk` 是当前皮肤：覆盖层的选框笔与提示条颜色都从它取，窗里不留写死色。
/// 返回 true = 落定了一张（剪贴板和槽都换成了裁好的那块），false = 取消。
pub fn run(hwnd_main: HWND, sk: &Skin) -> Result<bool, String> {
    unsafe {
        let _ = ShowWindow(hwnd_main, SW_MINIMIZE);
        let _ = DwmFlush();
        // 最小化动画没播完就抓，图里会带着半缩的窗口
        Sleep(250);

        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if vw <= 0 || vh <= 0 {
            return Err("量不到桌面大小".into());
        }
        let px = grab(vx, vy, vw, vh).ok_or("抓屏失败")?;
        let full = View {
            w: vw as u32,
            h: vh as u32,
            nw: vw as u32,
            nh: vh as u32,
            px,
        };
        // 整块桌面先进剪贴板，这是"点截屏就有图"的那一步
        let _ = crate::clip::copy_view(&full);

        let screens = screens();
        let wins = windows(vx, vy, vw, vh);
        let cur = cursor_pos();
        let frame = auto_frame(&wins, &screens, cur).unwrap_or(RECT {
            left: vx,
            top: vy,
            right: vx + vw,
            bottom: vy + vh,
        });

        let dim = dimmed(&full.px);
        let hinst = HINSTANCE(GetModuleHandleW(None).map_err(|e| e.to_string())?.0);
        let cls = w(CLASS);
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        // 第二次进来会注册失败，同一套窗口过程不算错
        let _ = RegisterClassW(&wc);

        let title = w("截屏");
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            PCWSTR(cls.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            vx,
            vy,
            vw,
            vh,
            None,
            None,
            Some(hinst),
            None,
        )
        .map_err(|e| e.to_string())?;

        let dpi = GetDpiForWindow(hwnd).max(96) as i32;
        let font = crate::ui::fonts::make(
            crate::ui::fonts::UI_FACE,
            crate::ui::tokens::Tokens::new(dpi as f64 / 96.0).px(12.0),
            false,
        );

        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, vw, vh);
        let _ = ReleaseDC(None, screen);
        if !mem.0.is_null() && !bmp.0.is_null() {
            SelectObject(mem, HGDIOBJ(bmp.0));
        }

        // 覆盖层要用的三支色，按当前皮肤一次取好：选框笔 = 主题色，
        // 提示条面 = 弹层底，字按这块底挑（深底浅字 / 浅底深字）。
        let acc = sk.accent(AccentRole::Base);
        let tip_bg = sk.surface(Surface::Popup);
        let tip_ink = sk.ink_on(tip_bg);
        let tip_edge = sk.border(BorderRole::Control);

        let shot = Box::new(Shot {
            full,
            dim,
            vx,
            vy,
            vw,
            vh,
            screens,
            wins,
            frame,
            press_frame: frame,
            custom: false,
            armed: false,
            dragging: false,
            panning: false,
            press: POINT::default(),
            result: None,
            cancel: false,
            done: false,
            font,
            dpi,
            mem,
            bmp,
            acc,
            tip_bg,
            tip_ink,
            tip_edge,
        });
        let ptr = Box::into_raw(shot);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);

        let _ = ShowWindow(hwnd, SW_SHOW);
        if !SetForegroundWindow(hwnd).as_bool() {
            // 把自己最小化之后，前台可能已经交到别人手上；挂到前台线程上抢一次，
            // 抢不到至少鼠标双击还能用，只是 Esc 不灵
            let fg = GetForegroundWindow();
            let tid_fg = GetWindowThreadProcessId(fg, None);
            let tid_me = GetCurrentThreadId();
            if tid_fg != 0 && tid_fg != tid_me {
                if AttachThreadInput(tid_fg, tid_me, true).as_bool() {
                    let _ = SetForegroundWindow(hwnd);
                    let _ = AttachThreadInput(tid_fg, tid_me, false);
                }
            }
        }
        let _ = SetFocus(Some(hwnd));

        let mut msg = MSG::default();
        loop {
            let r = GetMessageW(&mut msg, None, 0, 0);
            if r.0 <= 0 {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
            if (*ptr).done {
                break;
            }
        }

        let mut shot = Box::from_raw(ptr);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(hwnd);

        if !shot.mem.0.is_null() {
            let _ = DeleteDC(shot.mem);
            shot.mem = HDC::default();
        }
        if !shot.bmp.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(shot.bmp.0));
            shot.bmp = HBITMAP::default();
        }
        if !shot.font.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(shot.font.0));
            shot.font = HFONT::default();
        }

        if shot.cancel || shot.result.is_none() {
            return Ok(false);
        }
        let v = shot.result.take().unwrap();
        let _ = crate::clip::copy_view(&v);
        put_slot(v);
        Ok(true)
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Shot;
    if p.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let s = &mut *p;
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            paint(hdc, s);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let sp = screen_pt(s, lp);
            if s.panning {
                s.frame = shift(s.press_frame, sp.x - s.press.x, sp.y - s.press.y, s);
                let _ = InvalidateRect(Some(hwnd), None, false);
            } else if s.dragging {
                s.frame = norm(s.press, sp);
                let _ = InvalidateRect(Some(hwnd), None, false);
            } else if s.armed {
                if (sp.x - s.press.x).abs() + (sp.y - s.press.y).abs() >= DRAG_MIN {
                    s.dragging = true;
                    s.custom = true;
                    s.frame = norm(s.press, sp);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            } else if !s.custom {
                if let Some(f) = auto_frame(&s.wins, &s.screens, sp) {
                    if !same(f, s.frame) {
                        s.frame = f;
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            s.armed = true;
            s.dragging = false;
            s.press = screen_pt(s, lp);
            s.press_frame = s.frame;
            let _ = SetCapture(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            let was = s.dragging;
            s.armed = false;
            s.dragging = false;
            let sp = screen_pt(s, lp);
            if !was {
                if !inside(s.frame, sp) {
                    // 框外单击：回到自动贴框
                    s.custom = false;
                    if let Some(f) = auto_frame(&s.wins, &s.screens, sp) {
                        s.frame = f;
                    }
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_MBUTTONDOWN => {
            // 中键在哪儿按都能拖整块框走，不要求先在框里
            s.panning = true;
            s.armed = false;
            s.dragging = false;
            s.press = screen_pt(s, lp);
            s.press_frame = s.frame;
            let _ = SetCapture(hwnd);
            LRESULT(0)
        }
        WM_MBUTTONUP => {
            let _ = ReleaseCapture();
            s.panning = false;
            if !same(s.frame, s.press_frame) {
                s.custom = true;
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let sp = screen_pt(s, lp);
            // 双击难免带一点移动，这时框可能已经被平移过；按下那一刻的框才是要截的那块
            let target = if s.dragging { s.press_frame } else { s.frame };
            if inside(target, sp) {
                s.result = Some(crop(&s.full, target, s.vx, s.vy));
                s.done = true;
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            s.cancel = true;
            s.done = true;
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wp.0 as usize == VK_ESCAPE.0 as usize {
                s.cancel = true;
                s.done = true;
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            // Alt+F4 也走这条：只收摊，窗口由外头统一销毁
            s.done = true;
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// 整块桌面抓成 BGRA 顶朝下。
unsafe fn grab(x: i32, y: i32, w: i32, h: i32) -> Option<Vec<u8>> {
    let screen = GetDC(None);
    if screen.0.is_null() {
        return None;
    }
    let mem = CreateCompatibleDC(Some(screen));
    let bmp = CreateCompatibleBitmap(screen, w, h);
    let mut px = vec![0u8; (w as usize) * (h as usize) * 4];
    let mut ok = false;
    if !mem.0.is_null() && !bmp.0.is_null() {
        let old = SelectObject(mem, HGDIOBJ(bmp.0));
        let drawn = BitBlt(
            mem,
            0,
            0,
            w,
            h,
            Some(screen),
            x,
            y,
            ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0),
        )
        .is_ok();
        // GetDIBits 要求位图没被选进 DC
        SelectObject(mem, old);
        if drawn {
            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    biSizeImage: (w as u32) * (h as u32) * 4,
                    ..Default::default()
                },
                ..Default::default()
            };
            let n = GetDIBits(
                screen,
                bmp,
                0,
                h as u32,
                Some(px.as_mut_ptr() as *mut c_void),
                &mut bmi,
                DIB_RGB_COLORS,
            );
            ok = n == h;
            if ok {
                // 屏幕抓下来的 alpha 全是空的，填满才不会在别的程序里贴出一张透明图
                for p in px.chunks_exact_mut(4) {
                    p[3] = 255;
                }
            }
        }
    }
    if !mem.0.is_null() {
        let _ = DeleteDC(mem);
    }
    if !bmp.0.is_null() {
        let _ = DeleteObject(HGDIOBJ(bmp.0));
    }
    let _ = ReleaseDC(None, screen);
    if ok { Some(px) } else { None }
}

unsafe fn screens() -> Vec<RECT> {
    let mut v: Vec<RECT> = Vec::new();
    let _ = EnumDisplayMonitors(
        None,
        None,
        Some(mon_cb),
        LPARAM(&mut v as *mut Vec<RECT> as isize),
    );
    v
}

unsafe extern "system" fn mon_cb(mon: HMONITOR, _dc: HDC, _rc: *mut RECT, lp: LPARAM) -> BOOL {
    let v = &mut *(lp.0 as *mut Vec<RECT>);
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if GetMonitorInfoW(mon, &mut mi).as_bool() {
        v.push(mi.rcMonitor);
    }
    BOOL(1)
}

struct WinCtx {
    v: Vec<RECT>,
    vx: i32,
    vy: i32,
    vw: i32,
    vh: i32,
}

unsafe fn windows(vx: i32, vy: i32, vw: i32, vh: i32) -> Vec<RECT> {
    let mut c = WinCtx {
        v: Vec::new(),
        vx,
        vy,
        vw,
        vh,
    };
    let _ = EnumWindows(Some(win_cb), LPARAM(&mut c as *mut WinCtx as isize));
    c.v
}

unsafe extern "system" fn win_cb(hwnd: HWND, lp: LPARAM) -> BOOL {
    let c = &mut *(lp.0 as *mut WinCtx);
    if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
        return BOOL(1);
    }
    if GetWindowTextLengthW(hwnd) < 1 {
        return BOOL(1);
    }
    let mut name = [0u16; 128];
    let n = GetClassNameW(hwnd, &mut name);
    let cls = String::from_utf16_lossy(&name[..n.max(0) as usize]);
    if SKIP.iter().any(|k| k.eq_ignore_ascii_case(&cls)) {
        return BOOL(1);
    }
    // 后台挂着、看不见的 UWP 窗口也会出现在枚举里，按 cloaked 剔掉
    let mut cloaked = 0u32;
    let _ = DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        &mut cloaked as *mut u32 as *mut c_void,
        std::mem::size_of::<u32>() as u32,
    );
    if cloaked != 0 {
        return BOOL(1);
    }
    let mut r = RECT::default();
    // 扩展边框才是屏幕上真实看得见的那圈边，不含不可见的阴影
    if DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        &mut r as *mut RECT as *mut c_void,
        std::mem::size_of::<RECT>() as u32,
    )
    .is_err()
    {
        if GetWindowRect(hwnd, &mut r).is_err() {
            return BOOL(1);
        }
    }
    if r.right - r.left <= 6 || r.bottom - r.top <= 6 {
        return BOOL(1);
    }
    r.left = r.left.max(c.vx);
    r.top = r.top.max(c.vy);
    r.right = r.right.min(c.vx + c.vw);
    r.bottom = r.bottom.min(c.vy + c.vh);
    if r.right - r.left <= 6 || r.bottom - r.top <= 6 {
        return BOOL(1);
    }
    c.v.push(r);
    BOOL(1)
}

unsafe fn cursor_pos() -> POINT {
    let mut p = POINT::default();
    let _ = GetCursorPos(&mut p);
    p
}

/// 光标底下压着的窗口，没有就是那块屏。
fn auto_frame(wins: &[RECT], screens: &[RECT], p: POINT) -> Option<RECT> {
    // EnumWindows 是从顶层往底层走的，第一个命中的就是最上面那扇
    for r in wins {
        if inside(*r, p) {
            return Some(*r);
        }
    }
    screens.iter().copied().find(|r| inside(*r, p))
}

fn inside(r: RECT, p: POINT) -> bool {
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

fn same(a: RECT, b: RECT) -> bool {
    a.left == b.left && a.top == b.top && a.right == b.right && a.bottom == b.bottom
}

fn norm(a: POINT, b: POINT) -> RECT {
    RECT {
        left: a.x.min(b.x),
        top: a.y.min(b.y),
        right: a.x.max(b.x),
        bottom: a.y.max(b.y),
    }
}

/// 整块平移，尺寸不变，夹在虚拟桌面里 —— 框里拖着走的时候用。
fn shift(r: RECT, dx: i32, dy: i32, s: &Shot) -> RECT {
    let w = r.right - r.left;
    let h = r.bottom - r.top;
    let l = (r.left + dx).clamp(s.vx, s.vx + s.vw - w);
    let t = (r.top + dy).clamp(s.vy, s.vy + s.vh - h);
    RECT {
        left: l,
        top: t,
        right: l + w,
        bottom: t + h,
    }
}

fn screen_pt(s: &Shot, lp: LPARAM) -> POINT {
    POINT {
        x: (lp.0 & 0xffff) as u16 as i16 as i32 + s.vx,
        y: ((lp.0 >> 16) & 0xffff) as u16 as i16 as i32 + s.vy,
    }
}

/// 从整张桌面里裁一块。坐标是屏幕坐标，减掉虚拟桌面原点落到图上。
fn crop(full: &View, r: RECT, vx: i32, vy: i32) -> View {
    let x = (r.left - vx).clamp(0, full.w as i32 - 1) as u32;
    let y = (r.top - vy).clamp(0, full.h as i32 - 1) as u32;
    let w = ((r.right - r.left).max(1) as u32).min(full.w - x);
    let h = ((r.bottom - r.top).max(1) as u32).min(full.h - y);
    let row = (w * 4) as usize;
    let mut px = Vec::with_capacity(row * h as usize);
    for i in 0..h {
        let s = (((y + i) as usize) * (full.w as usize) + x as usize) * 4;
        px.extend_from_slice(&full.px[s..s + row]);
    }
    View {
        w,
        h,
        nw: w,
        nh: h,
        px,
    }
}

fn dimmed(px: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(px.len());
    for c in px.chunks_exact(4) {
        v.push(((c[0] as u32 * DIM) >> 8) as u8);
        v.push(((c[1] as u32 * DIM) >> 8) as u8);
        v.push(((c[2] as u32 * DIM) >> 8) as u8);
        v.push(255);
    }
    v
}

unsafe fn paint(hdc: HDC, s: &Shot) {
    let target = if s.mem.0.is_null() { hdc } else { s.mem };

    // 整张压暗，再把框里那块的原图盖回去
    dib_bit(
        target,
        RECT {
            left: 0,
            top: 0,
            right: s.vw,
            bottom: s.vh,
        },
        &s.dim,
        s.vw,
        s.vh,
        0,
        0,
    );
    let fl = (s.frame.left - s.vx).clamp(0, s.vw);
    let ft = (s.frame.top - s.vy).clamp(0, s.vh);
    let fr = (s.frame.right - s.vx).clamp(0, s.vw);
    let fb = (s.frame.bottom - s.vy).clamp(0, s.vh);
    if fr > fl && fb > ft {
        dib_bit(
            target,
            RECT {
                left: fl,
                top: ft,
                right: fr,
                bottom: fb,
            },
            &s.full.px,
            s.vw,
            s.vh,
            fl,
            ft,
        );
        let lw = (2 * s.dpi / 96).max(2);
        let pen = CreatePen(PS_SOLID, lw, COLORREF(s.acc));
        let op = SelectObject(target, HGDIOBJ(pen.0));
        let ob = SelectObject(target, GetStockObject(NULL_BRUSH));
        let _ = Rectangle(target, fl, ft, fr, fb);
        SelectObject(target, ob);
        SelectObject(target, op);
        let _ = DeleteObject(HGDIOBJ(pen.0));

        label(
            target,
            s,
            RECT {
                left: fl,
                top: ft,
                right: fr,
                bottom: fb,
            },
            &format!("{} × {}", fr - fl, fb - ft),
        );
    }

    hint(target, s);

    if !s.mem.0.is_null() {
        let _ = BitBlt(hdc, 0, 0, s.vw, s.vh, Some(s.mem), 0, 0, SRCCOPY);
    }
}

/// 源那块和目标一样大，一对一贴。iw/ih 是整张图的大小。
unsafe fn dib_bit(hdc: HDC, dst: RECT, px: &[u8], iw: i32, ih: i32, sx: i32, sy: i32) {
    if dst.right <= dst.left || dst.bottom <= dst.top {
        return;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: iw,
            biHeight: -ih,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let (w, h) = (dst.right - dst.left, dst.bottom - dst.top);
    // StretchDIBits 认的是底朝上的行号：顶朝下的 DIB 上它也从底边往上数。整张盖
    // （sy=0、h=ih）时换算不出差别，只画中间一条就会贴成上下镜像的另一块，所以要自己翻。
    let sy = ih - sy - h;
    let _ = StretchDIBits(
        hdc,
        dst.left,
        dst.top,
        w,
        h,
        sx,
        sy,
        w,
        h,
        Some(px.as_ptr() as *const c_void),
        &bmi,
        DIB_RGB_COLORS,
        SRCCOPY,
    );
}

/// 框左上角上方那条尺寸牌，顶出屏幕就折回框里。
///
/// 底黑字白是写死的：这块浮在别人桌面上任意一张画面上，皮肤给的那几支色
/// 保证不了对比度。颜色是它的例外，落笔不是——字仍然只经统一层那支笔。
unsafe fn label(hdc: HDC, s: &Shot, r: RECT, text: &str) {
    let (tw, th) = crate::ui::paint_gdi::measure(hdc, text, s.font);
    let pad = (6 * s.dpi / 96).max(4);
    let mut top = r.top - th - pad * 3;
    if top < pad {
        top = r.top + pad;
    }
    let bg = RECT {
        left: r.left,
        top,
        right: r.left + tw + pad * 2,
        bottom: top + th + pad * 2,
    };
    let br = CreateSolidBrush(COLORREF(s.tip_bg));
    FillRect(hdc, &bg, br);
    let _ = DeleteObject(HGDIOBJ(br.0));
    let bd = CreateSolidBrush(COLORREF(s.tip_edge));
    let _ = FrameRect(hdc, &bg, bd);
    let _ = DeleteObject(HGDIOBJ(bd.0));
    let t = RECT {
        left: bg.left + pad,
        top: bg.top + pad,
        right: bg.right - pad,
        bottom: bg.bottom - pad,
    };
    crate::ui::paint_gdi::text(
        hdc,
        &t,
        text,
        s.tip_ink,
        s.font,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );
}

/// 顶部那条操作提示
unsafe fn hint(hdc: HDC, s: &Shot) {
    let msg = "左键拖动框选 · 中键平移 · 框内双击截图 · 右键退出";
    let (tw, th) = crate::ui::paint_gdi::measure(hdc, msg, s.font);
    let pad = (10 * s.dpi / 96).max(6);
    let bw = tw + pad * 2;
    let bh = th + pad * 2;
    let x = (s.vw - bw) / 2;
    let y = (14 * s.dpi / 96).max(6);
    let bg = RECT {
        left: x,
        top: y,
        right: x + bw,
        bottom: y + bh,
    };
    let br = CreateSolidBrush(COLORREF(s.tip_bg));
    FillRect(hdc, &bg, br);
    let _ = DeleteObject(HGDIOBJ(br.0));
    let bd = CreateSolidBrush(COLORREF(s.tip_edge));
    let _ = FrameRect(hdc, &bg, bd);
    let _ = DeleteObject(HGDIOBJ(bd.0));
    let t = RECT {
        left: bg.left + pad,
        top: bg.top + pad,
        right: bg.right - pad,
        bottom: bg.bottom - pad,
    };
    crate::ui::paint_gdi::text(
        hdc,
        &t,
        msg,
        s.tip_ink,
        s.font,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
}

fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
