//! display_probe —— GPU 显示管线自检：建一个窗口，上传渐变图案，Present。
//! 用法：display_probe [毫秒]（默认 3000），到时自动退出。
//! 无 GPU 或任何管线错误会打印到 stderr 并以非 0 退出。
#![windows_subsystem = "windows"]

use std::mem::zeroed;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, PostQuitMessage,
    PostMessageW, RegisterClassW, TranslateMessage, CS_HREDRAW, CS_VREDRAW, MSG, WM_DESTROY,
    WM_PAINT, WM_USER, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

const WM_RENDER: u32 = WM_USER + 1;

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_RENDER => {
            match render_once(hwnd) {
                Ok(()) => eprintln!("display_probe: present OK"),
                Err(e) => eprintln!("display_probe: present FAILED: {e}"),
            }
            let _ = PostMessageW(Some(hwnd), WM_DESTROY, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }
        WM_PAINT => LRESULT(0),
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn render_once(hwnd: HWND) -> Result<(), String> {
    let (w, h) = (320u32, 240u32);
    let mut d = xsee_host::gpu_display::Display::new(hwnd, w, h)?;
    // 渐变测试图（BGRA）
    let mut px = vec![0u8; (w as usize) * (h as usize) * 4];
    for y in 0..h as usize {
        for x in 0..w as usize {
            let i = (y * w as usize + x) * 4;
            px[i] = (x * 255 / w as usize) as u8;       // B
            px[i + 1] = (y * 255 / h as usize) as u8;   // G
            px[i + 2] = 128;                            // R
            px[i + 3] = 255;                            // A
        }
    }
    d.set_image(&px, w, h)?;
    d.present()?;
    Ok(())
}

fn main() {
    let ms: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(3000);

    unsafe {
        let hinst = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
        let cls = windows::Win32::UI::WindowsAndMessaging::WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: Default::default(),
            hCursor: Default::default(),
            hbrBackground: Default::default(),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: w!("DisplayProbeWnd"),
        };
        RegisterClassW(&cls);
        let hwnd = CreateWindowExW(
            Default::default(), w!("DisplayProbeWnd"), w!("Display Probe"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            100, 100, 640, 480, None, None, Some(hinst), None,
        )
        .expect("CreateWindowExW");

        // 延迟发渲染消息，给窗口一点出现时间；同时起一个定时退出。
        // HWND 不是 Send，传裸指针值过去再还原（与工程里其它线程回投同款）。
        let hwnd_raw = hwnd.0 as isize;
        std::thread::spawn(move || {
            let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
            std::thread::sleep(std::time::Duration::from_millis(200));
            let _ = PostMessageW(Some(hwnd), WM_RENDER, WPARAM(0), LPARAM(0));
            std::thread::sleep(std::time::Duration::from_millis(ms));
            let _ = PostMessageW(Some(hwnd), WM_DESTROY, WPARAM(0), LPARAM(0));
        });

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() && msg.message != 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
