//! edtest —— 无人值守跑一遍「主程序 → 选中一张图 → 进编辑窗」，逐秒采样进程内存。
//!
//! 用法：edtest <图片路径> [观察秒数]
//!
//! 做的事只有两件：给主窗发 M_EDITOR 命令（等同于用户点「编辑」），然后按秒记录
//! 工作集 / 私有提交。用来回答「进编辑后内存涨了多少、之后还会不会继续涨」。
//! 不截图、不点鼠标、不改产品代码的任何分支。
#![allow(unsafe_op_in_unsafe_fn)]

use std::os::windows::process::CommandExt;
use std::process::Command;
use std::time::{Duration, Instant};

use windows::core::BOOL;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE,
    WM_COMMAND,
};

const M_EDITOR: usize = 279;
const EDIT_CLASS: &str = "XseeEditWnd";

struct Found {
    pid: u32,
    main: Option<HWND>,
    edit: Option<HWND>,
}

unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> BOOL {
    let f = &mut *(lp.0 as *mut Found);
    let mut pid = 0u32;
    let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid != f.pid || !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }
    let mut buf = [0u16; 128];
    let n = GetClassNameW(hwnd, &mut buf);
    let cls = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
    if cls == EDIT_CLASS {
        f.edit = Some(hwnd);
    } else if f.main.is_none() {
        f.main = Some(hwnd);
    }
    BOOL(1)
}

fn scan(pid: u32) -> Found {
    let mut f = Found { pid, main: None, edit: None };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut f as *mut _ as isize));
    }
    f
}

/// (工作集, 私有提交)
fn mem(pid: u32) -> Option<(u64, u64)> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, false, pid).ok()?;
        let mut c = PROCESS_MEMORY_COUNTERS::default();
        c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let r = GetProcessMemoryInfo(h, &mut c, c.cb);
        let _ = CloseHandle(h);
        r.ok()?;
        Some((c.WorkingSetSize as u64, c.PagefileUsage as u64))
    }
}

fn line(tag: &str, pid: u32) {
    match mem(pid) {
        Some((ws, pv)) => println!(
            "{tag:<16} ws={:>5}MB priv={:>5}MB",
            ws / 1048576,
            pv / 1048576
        ),
        None => println!("{tag:<16} (读不到内存)"),
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let Some(img) = a.first() else {
        eprintln!("用法: edtest <图片路径> [观察秒数]");
        return;
    };
    let secs: u64 = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(10);

    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("xsee_glass.exe")))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| std::path::PathBuf::from("target/release/xsee_glass.exe"));

    let mut child = match Command::new(&exe).arg(img).creation_flags(0).spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("启动失败 {}: {e}", exe.display());
            return;
        }
    };
    let pid = child.id();
    println!("spawn pid={pid} img={img}");

    // 主窗出现
    let t0 = Instant::now();
    let mut main_hwnd = None;
    while t0.elapsed() < Duration::from_secs(25) {
        let f = scan(pid);
        if let Some(h) = f.main {
            main_hwnd = Some(h);
            break;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    let Some(main_hwnd) = main_hwnd else {
        println!("主窗没起来，退出");
        let _ = child.kill();
        return;
    };
    // 让首屏画完、目录扫完再取基线
    std::thread::sleep(Duration::from_secs(3));
    println!("--- 主窗稳定（进编辑之前）---");
    line("baseline", pid);

    println!("--- 发 M_EDITOR ---");
    unsafe {
        let _ = PostMessageW(Some(main_hwnd), WM_COMMAND, WPARAM(M_EDITOR), LPARAM(0));
    }

    let t1 = Instant::now();
    let mut edit_hwnd = None;
    while t1.elapsed() < Duration::from_secs(40) {
        let f = scan(pid);
        if let Some(h) = f.edit {
            edit_hwnd = Some(h);
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    if edit_hwnd.is_none() {
        println!("编辑窗没出现，退出");
        line("end", pid);
        let _ = child.kill();
        return;
    }
    println!("--- 编辑窗已出现，按秒采样 ---");
    for i in 0..=secs {
        line(&format!("+{i}s"), pid);
        std::thread::sleep(Duration::from_secs(1));
    }

    // 第三个参数 closeedit：给编辑窗发 WM_CLOSE（等于点右上角 × 或 Esc 那一支），
    // 再按秒采样，看关窗后内存退到哪一档。这是「关编辑窗内存不退」的直接复现口。
    if a.get(2).map(|s| s == "closeedit" || s == "reopen").unwrap_or(false) {
        let eh = edit_hwnd.unwrap();
        println!("--- 关编辑窗（WM_CLOSE）---");
        line("before-close", pid);
        unsafe {
            let _ = PostMessageW(Some(eh), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        for i in 0..=5 {
            std::thread::sleep(Duration::from_secs(1));
            line(&format!("close+{i}s"), pid);
        }
        // reopen 模式：关窗后再发一次 M_EDITOR，复现「重进编辑闪退」。
        if a.get(2).map(|s| s == "reopen").unwrap_or(false) {
            println!("--- 重新进编辑窗（同一条 M_EDITOR）---");
            let t2 = Instant::now();
            unsafe {
                let _ = PostMessageW(Some(main_hwnd), WM_COMMAND, WPARAM(M_EDITOR), LPARAM(0));
            }
            let mut again = None;
            while t2.elapsed() < Duration::from_secs(25) {
                if let Some(code) = child.try_wait().ok().flatten() {
                    println!("!!! 进程退出 code=0x{:08X}", code.code().unwrap_or(0) as u32);
                    return;
                }
                if let Some(h) = scan(pid).edit {
                    again = Some(h);
                    break;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            if again.is_some() {
                println!("--- 第二扇编辑窗已出现 ---");
                for i in 0..=4 {
                    if let Some(code) = child.try_wait().ok().flatten() {
                        println!("!!! 采样中进程退出 code=0x{:08X}", code.code().unwrap_or(0) as u32);
                        return;
                    }
                    line(&format!("reopen+{i}s"), pid);
                    std::thread::sleep(Duration::from_secs(1));
                }
            } else {
                println!("!!! 第二扇编辑窗没起来（进程也没退）");
            }
            unsafe {
                let _ = PostMessageW(Some(main_hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            std::thread::sleep(Duration::from_secs(2));
            match child.try_wait().ok().flatten() {
                Some(code) => println!("final exit code=0x{:08X}", code.code().unwrap_or(0) as u32),
                None => {
                    let _ = child.kill();
                }
            }
            println!("done");
            return;
        }
        unsafe {
            let _ = PostMessageW(Some(main_hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        std::thread::sleep(Duration::from_secs(2));
        println!("done");
        return;
    }

    // 收尾：先礼后兵（测试实例，不强留）。第三个参数带 keep 就不关，留着截图看画面。
    let keep = a.get(2).map(|s| s == "keep").unwrap_or(false);
    if keep {
        println!("keep alive (pid={pid})");
        return;
    }
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{PostMessageW as PM, WM_CLOSE};
        let _ = PM(Some(main_hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    std::thread::sleep(Duration::from_secs(2));
    if child.try_wait().ok().flatten().is_none() {
        let _ = child.kill();
    }
    println!("done");
}
