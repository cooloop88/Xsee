// 只起画布模式那根线，用来量画面和"按住拖"那一下的开销，不碰主程序。
// 用法：line_probe [图片路径...]            —— 挂上线，进消息循环（截图用）
//       line_probe --float [图片路径]        —— 只起一扇摘下来的悬浮图，把关闭/缩放/旋转各打一遍
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

fn main() {
    std::panic::set_hook(Box::new(|info| {
        eprintln!("PANIC: {}", info);
    }));
    // 与主程序同为 per-monitor aware：不然这扇的窗口被 DPI 虚拟化，
    // 冒烟脚本（aware）投进来的鼠标消息坐标会被系统按 125% 再缩一遍（2026-11-08 实锤）。
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--float") {
        float_only(&args);
        return;
    }
    if args.iter().any(|a| a == "--menu") {
        menu_hold(&args);
        return;
    }
    let imgs: Vec<String> = if args.is_empty() {
        vec![format!("{}\\wall_test.jpg", env!("CARGO_MANIFEST_DIR"))]
    } else {
        args
    };
    xsee_host::line::toggle(HWND::default());
    for img in &imgs {
        xsee_host::line::hang(img);
    }
    eprintln!("{} hung, entering loop", imgs.len());
    let mut msg = MSG::default();
    loop {
        let r = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if r.0 <= 0 {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// 滚轮消息的按键状态位（winuser.h 的 MK_SHIFT）
const MK_SHIFT: u16 = 0x0004;

/// 一扇悬浮图的一生：起来 → 拖右下角改尺寸 → Shift+滚轮转角度 → 滚轮放大 → 滚轮缩小
/// → 点右上角那颗关掉。全程发消息，不动指针，免得抢他在用的鼠标。
fn float_only(args: &[String]) {
    let img = args
        .iter()
        .find(|a| !a.starts_with("--"))
        .cloned()
        .unwrap_or_else(|| {
            format!(
                "{}{}wall_test.jpg",
                env!("CARGO_MANIFEST_DIR"),
                std::path::MAIN_SEPARATOR_STR
            )
        });
    let k = unsafe { GetDpiForSystem() } as f64 / 96.0;
    xsee_host::job::init_com();
    let Ok(t) = xsee_host::job::make(&img, xsee_host::THUMB_TIER.0, xsee_host::THUMB_TIER.1) else {
        eprintln!("decode failed: {img}");
        return;
    };
    let nat = xsee_host::job::open_size(&img).unwrap_or((t.img.w, t.img.h));
    // 卡片那一格：150×104 的框里只缩不放（和线上一样的算法，探针这边自己算一遍）
    let s0 = ((150.0 * k / t.img.w as f64).min(104.0 * k / t.img.h as f64)).min(1.0);
    let bx = (
        ((t.img.w as f64 * s0).round() as i32).max(1),
        ((t.img.h as f64 * s0).round() as i32).max(1),
    );
    let tl = POINT { x: 900, y: 520 };
    xsee_host::floatwin::spawn(&img, t.img, k, tl, bx);
    let Some(hwnd) = find(img.as_str()) else {
        eprintln!("no float window");
        return;
    };
    let r0 = rect(hwnd);
    let (sw0, sh0) = (r0.right - r0.left, r0.bottom - r0.top);
    eprintln!(
        "nat={:?} 起来={}x{} at ({},{})",
        nat, sw0, sh0, r0.left, r0.top
    );

    // —— 1. 拖右下角改尺寸：这会儿还没转，卡片坐标就是窗口坐标 ——
    send(
        hwnd,
        WM_LBUTTONDOWN,
        WPARAM(0),
        LPARAM(pack(sw0 - 3, sh0 - 3)),
    );
    send(
        hwnd,
        WM_MOUSEMOVE,
        WPARAM(0),
        LPARAM(pack(sw0 + 77, sh0 + 53)),
    );
    send(
        hwnd,
        WM_LBUTTONUP,
        WPARAM(0),
        LPARAM(pack(sw0 + 77, sh0 + 53)),
    );
    let r1 = rect(hwnd);
    let (sw1, sh1) = (r1.right - r1.left, r1.bottom - r1.top);
    eprintln!("拖右下角往外 80px -> {}x{}  {}", sw1, sh1, yes(sw1 > sw0));

    // —— 2. Shift+滚轮三格 = 转 9°：外框该按斜着的那圈尺寸变大 ——
    for _ in 0..3 {
        send(hwnd, WM_MOUSEWHEEL, wheel(120, MK_SHIFT), LPARAM(0));
    }
    let r2 = rect(hwnd);
    eprintln!("转 9° -> {}x{}", r2.right - r2.left, r2.bottom - r2.top);

    // —— 3. 滚轮往上四格 = 放大 ——
    for _ in 0..4 {
        send(hwnd, WM_MOUSEWHEEL, wheel(120, 0), LPARAM(pack(1000, 600)));
    }
    let r3 = rect(hwnd);
    eprintln!("放大四格 -> {}x{}", r3.right - r3.left, r3.bottom - r3.top);

    // —— 4. 滚轮往下六格 = 缩小（他报的就是这一条不通）——
    for _ in 0..6 {
        send(hwnd, WM_MOUSEWHEEL, wheel(-120, 0), LPARAM(pack(1000, 600)));
    }
    let r4 = rect(hwnd);
    eprintln!(
        "缩小六格 -> {}x{}  {}",
        r4.right - r4.left,
        r4.bottom - r4.top,
        yes(r4.right - r4.left < r3.right - r3.left)
    );

    // 留一会儿：让截屏那边把这扇拍下来
    eprintln!("hold 3s for shot");
    std::thread::sleep(std::time::Duration::from_millis(3000));

    // —— 5. 右上角那颗：从窗口外框反解出卡片边长，再转回窗口坐标 ——
    let (sw, sh) = ((r4.right - r4.left) as f64, (r4.bottom - r4.top) as f64);
    let (s, c) = 9f64.to_radians().sin_cos();
    let det = c * c - s * s;
    let cw = ((sw * c - sh * s) / det).round() as i32;
    let ch = ((sh * c - sw * s) / det).round() as i32;
    let inset = (7.0 * k).round() as i32;
    let rad = (9.0 * k).max(5.0).round() as i32;
    let (bx, by) = ((cw - inset - rad) as f64, (inset + rad) as f64);
    let (dx, dy) = (bx - cw as f64 / 2.0, by - ch as f64 / 2.0);
    let (wx, wy) = (
        (sw / 2.0 + c * dx - s * dy).round() as i32,
        (sh / 2.0 + s * dx + c * dy).round() as i32,
    );
    eprintln!(
        "卡片={}x{} 那颗在卡片里=({},{}) 换算到窗口=({},{})",
        cw, ch, bx, by, wx, wy
    );
    send(hwnd, WM_LBUTTONDOWN, WPARAM(0), LPARAM(pack(wx, wy)));
    eprintln!("点那颗之后窗口还在吗={}", unsafe {
        IsWindow(Some(hwnd)).as_bool()
    });
}

/// `--menu`：起一扇悬浮图就守着，不跑关闭/缩放那套探针——给右键菜单的冒烟用，
/// 卡片什么时候关由脚本说了算。
fn menu_hold(args: &[String]) {
    let img = args
        .iter()
        .find(|a| !a.starts_with("--"))
        .cloned()
        .unwrap_or_else(|| {
            format!(
                "{}{}wall_test.jpg",
                env!("CARGO_MANIFEST_DIR"),
                std::path::MAIN_SEPARATOR_STR
            )
        });
    let k = unsafe { GetDpiForSystem() } as f64 / 96.0;
    xsee_host::job::init_com();
    let Ok(t) = xsee_host::job::make(&img, xsee_host::THUMB_TIER.0, xsee_host::THUMB_TIER.1) else {
        eprintln!("decode failed: {img}");
        return;
    };
    // 卡片那一格：150×104 的框里只缩不放（和线上一样的算法）
    let s0 = ((150.0 * k / t.img.w as f64).min(104.0 * k / t.img.h as f64)).min(1.0);
    let bx = (
        ((t.img.w as f64 * s0).round() as i32).max(1),
        ((t.img.h as f64 * s0).round() as i32).max(1),
    );
    xsee_host::floatwin::spawn(&img, t.img, k, POINT { x: 900, y: 520 }, bx);
    eprintln!("float up, holding");
    let mut msg = MSG::default();
    loop {
        let r = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if r.0 <= 0 {
            break;
        }
        unsafe {
            let _ = DispatchMessageW(&msg);
        }
    }
}

fn yes(on: bool) -> &'static str {
    if on { "对" } else { "不对" }
}

fn find(title: &str) -> Option<HWND> {
    let t: Vec<u16> = title.encode_utf16().chain([0]).collect();
    let c: Vec<u16> = "XseeRefFloat".encode_utf16().chain([0]).collect();
    unsafe {
        let Ok(h) = FindWindowW(PCWSTR(c.as_ptr()), PCWSTR(t.as_ptr())) else {
            return None;
        };
        (!h.is_invalid()).then_some(h)
    }
}

fn rect(hwnd: HWND) -> RECT {
    let mut r = RECT::default();
    unsafe {
        let _ = GetWindowRect(hwnd, &mut r);
    }
    r
}

fn send(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) {
    unsafe {
        let _ = SendMessageW(hwnd, msg, Some(wp), Some(lp));
    }
}

/// 滚轮消息：按键状态在低字，格数（带符号）在高字
fn wheel(delta: i32, keys: u16) -> WPARAM {
    WPARAM(((((delta as u16) as u32) << 16) | keys as u32) as usize)
}

fn pack(x: i32, y: i32) -> isize {
    (((y as u32 & 0xffff) << 16) | (x as u32 & 0xffff)) as isize
}
