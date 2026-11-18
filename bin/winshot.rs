//! 把某个进程的主窗口从屏幕上整块抄下来存成 PNG，用来看界面改动的实际效果
//! （GDI 画的窗口没法用无头浏览器截，只能这么拿）。
//!
//!   winshot <PID> <out.png>
//!
//! 前提：窗口得在屏幕上、没被别的窗口盖住。它自己会把目标窗口提到前台。
//! 抢不动前台（屏幕上开着别的全屏程序）时挂 `WINSHOT_PW=1`：改走 PrintWindow，
//! 从窗口自己的重定向表面抄，压着也抄得到，也不碰鼠标和前台。
//! 一个进程同时开着主窗和大图窗时挂 `WINSHOT_TITLE=Xsee - [`，只挑标题对得上的那一扇。

use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HDC, HGDIOBJ, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, HWND_NOTOPMOST,
    HWND_TOPMOST, IsIconic, IsWindowVisible, PostMessageW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_SHOWWINDOW, SetForegroundWindow, SetWindowPos, WM_COMMAND, WM_MOUSEMOVE,
};

struct Found {
    pid: u32,
    hwnd: HWND,
}

// PrintWindow 在 windows crate 里挂在 `Win32_Storage_Xps` 那个 feature 下，为它开
// 整个 XPS 模块不值当，这一枚直接按 C 原型声明（HWND / HDC 都是 `*mut c_void` 的壳）。
#[allow(non_snake_case)]
#[link(name = "user32")]
unsafe extern "system" {
    fn PrintWindow(hwnd: HWND, hdcblt: HDC, nflags: u32) -> i32;
}

unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> windows::core::BOOL {
    let f = unsafe { &mut *(lp.0 as *mut Found) };
    let mut pid = 0u32;
    let _ = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    let mut r = RECT::default();
    let _ = unsafe { GetWindowRect(hwnd, &mut r) };
    if std::env::var("WINSHOT_DEBUG").is_ok() {
        eprintln!(
            "hwnd={:?} pid={pid} vis={} min={} rect={}x{}",
            hwnd,
            unsafe { IsWindowVisible(hwnd).as_bool() },
            unsafe { IsIconic(hwnd).as_bool() },
            r.right - r.left,
            r.bottom - r.top
        );
    }
    if pid != f.pid
        || !unsafe { IsWindowVisible(hwnd).as_bool() }
        || unsafe { IsIconic(hwnd).as_bool() }
    {
        return true.into();
    }
    // 一个进程可以同时开着主窗和大图窗，"挑面积最大的"就选不到大图那扇。
    // 挂 WINSHOT_TITLE=前缀 时只认标题对得上的那一扇。
    if let Ok(t) = std::env::var("WINSHOT_TITLE") {
        let mut buf = [0u16; 128];
        let n = unsafe {
            windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(hwnd, &mut buf).max(0) as usize
        };
        if !String::from_utf16_lossy(&buf[..n]).starts_with(&t) {
            return true.into();
        }
    }
    // 挑面积最大的那个：主窗之外还有几个不可见的辅助窗
    if (r.right - r.left) * (r.bottom - r.top) > 40_000 {
        f.hwnd = hwnd;
    }
    true.into()
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.len() < 2 {
        eprintln!("用法: winshot <PID> <out.png> [菜单命令号]");
        eprintln!("  给了第三个参数就先往窗口发一下 WM_COMMAND（等于点了那一项菜单），再截。");
        eprintln!(
            "  winshot mouse <PID> <x> <y>  只把指针位置告诉窗口（贴一条 WM_MOUSEMOVE），不截图。"
        );
        std::process::exit(2);
    }
    // 没法用 SetCursorPos 挪真指针（会抢用户的鼠标），就往窗口贴一条 WM_MOUSEMOVE：
    // 坐标是客户区像素，和真指针走的同一条路，悬停/动画都能触发。
    // 真指针：有些悬停只有真的 WM_MOUSEMOVE 才算数（贴消息那套系统会过滤掉），
    // 只能在测试机上把光标挪过去，拍完再挪回来。
    if a[0] == "cursor" {
        let (cx, cy): (i32, i32) = (a[1].parse().expect("x"), a[2].parse().expect("y"));
        let mut was = windows::Win32::Foundation::POINT::default();
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut was);
            let _ = windows::Win32::UI::WindowsAndMessaging::SetCursorPos(cx, cy);
            eprintln!("cursor {}({},{}) -> ({cx},{cy})", "", was.x, was.y);
        }
        return;
    }
    if a[0] == "mouse" {
        let pid: u32 = a[1].parse().expect("PID");
        let (mx, my): (i32, i32) = (a[2].parse().expect("x"), a[3].parse().expect("y"));
        unsafe {
            let mut f = Found {
                pid,
                hwnd: HWND::default(),
            };
            let _ = EnumWindows(Some(each), LPARAM(&mut f as *mut _ as isize));
            if f.hwnd.is_invalid() || f.hwnd.0.is_null() {
                eprintln!("没找到 pid {pid} 的可见主窗");
                std::process::exit(1);
            }
            let lp = LPARAM((((my as u32) << 16) | (mx as u32 & 0xffff)) as isize);
            let mut title = [0u16; 128];
            let n = windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(f.hwnd, &mut title);
            eprintln!(
                "hwnd={:?} title={}",
                f.hwnd,
                String::from_utf16_lossy(&title[..n.max(0) as usize])
            );
            for _ in 0..3 {
                let _ = windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                    f.hwnd,
                    WM_MOUSEMOVE,
                    Some(WPARAM(0)),
                    Some(lp),
                );
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
        }
        return;
    }
    let pid: u32 = a[0].parse().expect("PID");
    let out = a[1].clone();
    let cmd: Option<usize> = a.get(2).and_then(|s| s.parse().ok());
    unsafe {
        // 本程序必须是 DPI 感知的：不声明的话，GetWindowRect 和 PrintWindow 都按
        // "系统缩放后的逻辑像素" 走（1.25x 屏上 2560 宽的窗口只给 2048），
        // 抄下来的图等于被缩过一次，1px 的描边会糊掉、看不出改没改。
        use windows::Win32::UI::HiDpi::{
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
        };
        if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_err() {
            // 老系统没有 V2，退回系统级感知也够用（单屏 1.25x）
            let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwareness(
                windows::Win32::UI::HiDpi::PROCESS_SYSTEM_DPI_AWARE,
            );
        }
        let mut f = Found {
            pid,
            hwnd: HWND::default(),
        };
        let _ = EnumWindows(Some(each), LPARAM(&mut f as *mut _ as isize));
        if f.hwnd.is_invalid() || f.hwnd.0.is_null() {
            eprintln!("没找到 pid {pid} 的可见主窗");
            std::process::exit(1);
        }
        // 先按命令号"点一下菜单"，等界面重画完再抄
        if let Some(id) = cmd {
            let _ = PostMessageW(Some(f.hwnd), WM_COMMAND, WPARAM(id), LPARAM(0));
            std::thread::sleep(std::time::Duration::from_millis(600));
        }
        // 先把窗口顶到最前：SetForegroundWindow 在前台锁下会静默失败，
        // 而 SetWindowPos 挂成 topmost 再摘掉，是不需要前台权限的那条路。
        // 否则从屏幕 DC 抄到的就是压在它上面的别的程序。
        // WINSHOT_PW=1 走 PrintWindow：屏幕上有别的程序压着（前台锁又抢不动）时，
        // 从那块窗口自己的重定向表面抄，抄到的才是它，不是别人的像素。
        let pw = std::env::var("WINSHOT_PW")
            .map(|v| v == "1")
            .unwrap_or(false);
        if !pw {
            let _ = SetWindowPos(
                f.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = SetForegroundWindow(f.hwnd);
            std::thread::sleep(std::time::Duration::from_millis(400));
            if GetForegroundWindow() != f.hwnd {
                eprintln!("注意：没能把它提到前台，抄到的可能是压在它上面的窗口");
            }
            let _ = SetWindowPos(
                f.hwnd,
                Some(HWND_NOTOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
        let mut r = RECT::default();
        GetWindowRect(f.hwnd, &mut r).expect("GetWindowRect");
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        if w <= 0 || h <= 0 {
            eprintln!("窗口尺寸不对 {w}x{h}");
            std::process::exit(1);
        }
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            .expect("CreateDIBSection");
        let old = SelectObject(mem, HGDIOBJ(dib.0));
        if pw {
            // PW_RENDERFULLCONTENT(2)：GDI 自绘窗口也能从重定向表面抄到，压着照样抄。
            let ok = PrintWindow(f.hwnd, mem, 2) != 0;
            eprintln!("PrintWindow -> {ok}");
        } else {
            let _ = BitBlt(mem, 0, 0, w, h, Some(screen), r.left, r.top, SRCCOPY);
        }
        SelectObject(mem, old);
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);

        let src = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for i in 0..(w * h) as usize {
            rgba[i * 4] = src[i * 4 + 2];
            rgba[i * 4 + 1] = src[i * 4 + 1];
            rgba[i * 4 + 2] = src[i * 4];
            rgba[i * 4 + 3] = 255;
        }
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let img =
            image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_raw(w as u32, h as u32, rgba)
                .expect("buffer");
        img.save(&out).expect("save png");
        println!("wrote {out}  {w}x{h}  hwnd={:?}", f.hwnd);
    }
}
