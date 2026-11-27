//! uiact —— 对**已经在跑**的 xsee_glass 发窗口消息，用来做无人值守的界面验证。
//!
//! 存在理由：edtest 自己 spawn 进程，脚本一退进程就被回收；抓图必须让窗口活着，
//! 所以拆成「后台起 app」+ 这个工具发消息两步。
//!
//! 用法：
//!   uiact list <pid>                       列出该进程的可见窗口（类名/标题/客户区）
//!   uiact edit <pid>                       给主窗发 M_EDITOR（= 点「编辑」）
//!   uiact cmd  <pid> <id> [cls]            发 WM_COMMAND id；cls 缺省取第一个可见窗口
//!   uiact click <pid> <cls> <x> <y>        往指定类名的窗口客户区点一下
//!   uiact drag  <pid> <cls> <x1> <y1> <x2> <y2> [steps]
//!                                          按下 → 分步移动 → 抬起（拖滑杆）
#![allow(unsafe_op_in_unsafe_fn)]

use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetClientRect, GetWindowRect,
    GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_COMMAND, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE,
};

const M_EDITOR: usize = 279;

struct Found {
    pid: u32,
    want: String,
    list: Vec<(HWND, String, String)>,
}

unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> BOOL {
    let f = &mut *(lp.0 as *mut Found);
    let mut pid = 0u32;
    let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid != f.pid || !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }
    let mut buf = [0u16; 256];
    let n = GetClassNameW(hwnd, &mut buf);
    let cls = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
    let mut tb = [0u16; 512];
    let tn = windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(hwnd, &mut tb);
    let title = String::from_utf16_lossy(&tb[..tn.max(0) as usize]);
    f.list.push((hwnd, cls, title));
    BOOL(1)
}

fn scan(pid: u32, want: &str) -> Vec<(HWND, String, String)> {
    let mut f = Found { pid, want: want.to_string(), list: Vec::new() };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut f as *mut _ as isize));
    }
    f.list
}

fn pick(pid: u32, cls: &str) -> Option<HWND> {
    let l = scan(pid, cls);
    l.iter().find(|(_, c, _)| c == cls).map(|(h, _, _)| *h)
}

fn lparam(x: i32, y: i32) -> LPARAM {
    LPARAM((((y as u16 as u32) << 16) | (x as u16 as u32)) as isize)
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let Some(act) = a.first().map(|s| s.as_str()) else {
        eprintln!("用法: uiact list|edit|cmd|click|drag <pid> ...");
        return;
    };
    let pid: u32 = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    if pid == 0 {
        eprintln!("缺少 pid");
        return;
    }

    match act {
        "list" => {
            for (h, cls, title) in scan(pid, "") {
                let mut r = RECT::default();
                let mut rc = RECT::default();
                let mut p = POINT { x: 0, y: 0 };
                unsafe {
                    let _ = GetWindowRect(h, &mut r);
                    let _ = GetClientRect(h, &mut rc);
                    let _ = ClientToScreen(h, &mut p);
                }
                println!(
                    "hwnd={:?} class={cls:<20} client={}x{} at ({},{}) title={title}",
                    h.0,
                    rc.right,
                    rc.bottom,
                    p.x,
                    p.y
                );
            }
        }
        "edit" => {
            // 主窗 = 非编辑窗的第一个可见窗口
            let l = scan(pid, "");
            let main = l
                .iter()
                .find(|(_, c, _)| c != "XseeEditWnd" && !c.starts_with("Edit"))
                .map(|(h, _, _)| *h);
            match main {
                Some(h) => {
                    unsafe {
                        let _ = PostMessageW(Some(h), WM_COMMAND, WPARAM(M_EDITOR), LPARAM(0));
                    }
                    println!("sent M_EDITOR to {:?}", h.0);
                }
                None => eprintln!("没找到主窗"),
            }
        }
        "cmd" => {
            let id: usize = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);
            let cls = a.get(3).map(|s| s.as_str()).unwrap_or("");
            let l = scan(pid, "");
            // 不给类名还按老口径取第一个可见窗口；给了就只认这一类。对比窗、参考窗、
            // 浮窗排在前面时，"第一个可见窗口"往往不是主窗，命令会发错对象。
            let hit = if cls.is_empty() {
                l.first()
            } else {
                l.iter().find(|(_, c, _)| c == cls)
            };
            match hit {
                Some((h, c, t)) => {
                    unsafe {
                        let _ = PostMessageW(Some(*h), WM_COMMAND, WPARAM(id), LPARAM(0));
                    }
                    println!("sent WM_COMMAND {id} to hwnd={:?} class={c} title={t}", h.0);
                }
                None if cls.is_empty() => eprintln!("没找到可见窗口"),
                None => eprintln!("没找到窗口类 {cls}"),
            }
        }
        "click" => {
            let cls = a.get(2).cloned().unwrap_or_default();
            let x: i32 = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(0);
            let y: i32 = a.get(4).and_then(|s| s.parse().ok()).unwrap_or(0);
            let Some(h) = pick(pid, &cls) else {
                eprintln!("没找到窗口类 {cls}");
                return;
            };
            unsafe {
                let _ = PostMessageW(Some(h), WM_MOUSEMOVE, WPARAM(0), lparam(x, y));
                let _ = PostMessageW(Some(h), WM_LBUTTONDOWN, WPARAM(1), lparam(x, y));
                let _ = PostMessageW(Some(h), WM_LBUTTONUP, WPARAM(0), lparam(x, y));
            }
            println!("click {cls} ({x},{y})");
        }
        "drag" => {
            let cls = a.get(2).cloned().unwrap_or_default();
            let x1: i32 = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(0);
            let y1: i32 = a.get(4).and_then(|s| s.parse().ok()).unwrap_or(0);
            let x2: i32 = a.get(5).and_then(|s| s.parse().ok()).unwrap_or(0);
            let y2: i32 = a.get(6).and_then(|s| s.parse().ok()).unwrap_or(0);
            let steps: i32 = a.get(7).and_then(|s| s.parse().ok()).unwrap_or(8);
            let Some(h) = pick(pid, &cls) else {
                eprintln!("没找到窗口类 {cls}");
                return;
            };
            unsafe {
                let _ = PostMessageW(Some(h), WM_MOUSEMOVE, WPARAM(0), lparam(x1, y1));
                let _ = PostMessageW(Some(h), WM_LBUTTONDOWN, WPARAM(1), lparam(x1, y1));
                for i in 1..=steps {
                    let t = i as f64 / steps as f64;
                    let x = (x1 as f64 + (x2 - x1) as f64 * t) as i32;
                    let y = (y1 as f64 + (y2 - y1) as f64 * t) as i32;
                    let _ = PostMessageW(Some(h), WM_MOUSEMOVE, WPARAM(1), lparam(x, y));
                    std::thread::sleep(std::time::Duration::from_millis(60));
                }
                let _ = PostMessageW(Some(h), WM_LBUTTONUP, WPARAM(0), lparam(x2, y2));
            }
            println!("drag {cls} ({x1},{y1})->({x2},{y2}) steps={steps}");
        }
        _ => eprintln!("未知动作 {act}"),
    }
}
