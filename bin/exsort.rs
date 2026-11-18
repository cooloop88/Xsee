//! 临时探针：枚举资源管理器窗口，打印它当前的分栏排序（属性键 + 方向）。
//! `--selftest <目录>`：后台开一个该目录的资源管理器窗口，设成"修改时间降序"，
//! 用库函数读回来对账，再改回名称升序并关窗。

use windows::Win32::Foundation::{HWND, PROPERTYKEY};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IServiceProvider,
};
use windows::Win32::System::Ole::IOleWindow;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{
    IFolderView2, IShellBrowser, IShellWindows, IWebBrowser2, SEE_MASK_FLAG_NO_UI,
    SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, SID_STopLevelBrowser, SORT_ASCENDING, SORT_DESCENDING,
    SORTCOLUMN, ShellExecuteExW, ShellWindows,
};
use windows::Win32::UI::WindowsAndMessaging::{SW_SHOWMINNOACTIVE, WM_CLOSE};
use windows::core::{GUID, Interface, PCWSTR};

const PKEY_SET: GUID = GUID::from_u128(0xb725_f130_47ef_101a_a5f1_02608c9eebac);

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--hold") {
        if let Some(d) = args.get(i + 1) {
            hold(d, i + 2 < args.len() && args[i + 2] == "desc");
        }
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--selftest") {
        if let Some(d) = args.get(i + 1) {
            selftest(d);
        }
        return;
    }
    let rest: Vec<&String> = args.iter().skip(1).collect();
    if !rest.is_empty() {
        for dir in rest {
            println!("sort_of({dir}) = {:?}", xsee_host::exsort::sort_of(dir));
        }
        return;
    }
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        println!("CoInitializeEx: {hr:?}");
        let sw: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).unwrap();
        let n = sw.Count().unwrap();
        println!("windows count = {n}");
        for i in 0..n {
            let v = VARIANT::from(i);
            let Ok(d) = sw.Item(&v) else {
                println!("[{i}] item 失败");
                continue;
            };
            let url = d
                .cast::<IWebBrowser2>()
                .ok()
                .and_then(|w| w.LocationURL().ok())
                .map(|s| s.to_string())
                .unwrap_or_else(|| "<无 URL>".into());
            println!("[{i}] {url}");
            let Ok(sp) = d.cast::<IServiceProvider>() else {
                println!("    QI IServiceProvider 失败");
                continue;
            };
            let Ok(sb) = sp.QueryService::<IShellBrowser>(&SID_STopLevelBrowser) else {
                println!("    QueryService(IShellBrowser) 失败");
                continue;
            };
            let Ok(sv) = sb.QueryActiveShellView() else {
                println!("    QueryActiveShellView 失败");
                continue;
            };
            let Ok(fv) = sv.cast::<IFolderView2>() else {
                println!("    QI IFolderView2 失败");
                continue;
            };
            println!(
                "    viewmode={:?} count={:?}",
                fv.GetCurrentViewMode(),
                fv.GetSortColumnCount()
            );
            let need = fv.GetSortColumnCount().unwrap_or(8).max(1) as usize;
            let mut cols = vec![SORTCOLUMN::default(); need];
            match fv.GetSortColumns(&mut cols) {
                Ok(()) => {
                    for (k, c) in cols.iter().enumerate() {
                        println!(
                            "    col[{k}] pid={} fmtid={:?} dir={}",
                            c.propkey.pid, c.propkey.fmtid, c.direction.0
                        );
                    }
                }
                Err(e) => println!("    GetSortColumns 失败: {e:?}"),
            }
        }
    }
}

/// 打开一个窗口、把排序钉成"修改时间升序/降序"然后留着不关，给界面验证用。
fn hold(dir: &str, desc: bool) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dirw: Vec<u16> = dir.encode_utf16().chain([0]).collect();
        let verb: Vec<u16> = "open".encode_utf16().chain([0]).collect();
        let mut info = SHELLEXECUTEINFOW::default();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC;
        info.lpVerb = PCWSTR(verb.as_ptr());
        info.lpFile = PCWSTR(dirw.as_ptr());
        info.nShow = SW_SHOWMINNOACTIVE.0;
        println!("开窗口: {:?}", ShellExecuteExW(&mut info));
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let sw: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).unwrap();
        for i in 0..sw.Count().unwrap() {
            let v = VARIANT::from(i);
            let Ok(d) = sw.Item(&v) else { continue };
            let Ok(wb) = d.cast::<IWebBrowser2>() else {
                continue;
            };
            let Ok(url) = wb.LocationURL() else { continue };
            if !url
                .to_string()
                .to_lowercase()
                .contains(&dir.replace('\\', "/").to_lowercase())
            {
                continue;
            }
            let Ok(sp) = d.cast::<IServiceProvider>() else {
                continue;
            };
            let Ok(sb) = sp.QueryService::<IShellBrowser>(&SID_STopLevelBrowser) else {
                continue;
            };
            let Ok(sv) = sb.QueryActiveShellView() else {
                continue;
            };
            let Ok(fv) = sv.cast::<IFolderView2>() else {
                continue;
            };
            let want = [SORTCOLUMN {
                propkey: PROPERTYKEY {
                    fmtid: PKEY_SET,
                    pid: 14,
                },
                direction: if desc {
                    SORT_DESCENDING
                } else {
                    SORT_ASCENDING
                },
            }];
            println!("设排序: {:?}", fv.SetSortColumns(&want));
            std::thread::sleep(std::time::Duration::from_millis(500));
            println!("现在读到: {:?}", xsee_host::exsort::sort_of(dir));
            println!("窗口留着（用 Shell.Application 的 Quit 收）");
            break;
        }
    }
}

fn selftest(dir: &str) {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        println!("CoInitializeEx: {hr:?}");
        let dirw: Vec<u16> = dir.encode_utf16().chain([0]).collect();
        let verb: Vec<u16> = "open".encode_utf16().chain([0]).collect();
        let mut info = SHELLEXECUTEINFOW::default();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC;
        info.lpVerb = PCWSTR(verb.as_ptr());
        info.lpFile = PCWSTR(dirw.as_ptr());
        // 显示但不激活：不抢前台的键盘和鼠标
        info.nShow = SW_SHOWMINNOACTIVE.0;
        let ok = ShellExecuteExW(&mut info);
        println!("开窗口: {ok:?}");
        std::thread::sleep(std::time::Duration::from_millis(1500));
        println!("打开前读到: {:?}", xsee_host::exsort::sort_of(dir));

        let swift: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).unwrap();
        for i in 0..swift.Count().unwrap() {
            let v = VARIANT::from(i);
            let Ok(d) = swift.Item(&v) else { continue };
            let Ok(wb) = d.cast::<IWebBrowser2>() else {
                continue;
            };
            let Ok(url) = wb.LocationURL() else { continue };
            let u = url.to_string();
            let target = dir.replace('\\', "/").to_lowercase();
            if !u.to_lowercase().contains(&target) {
                continue;
            }
            println!("命中窗口 {u}");
            let Ok(sp) = d.cast::<IServiceProvider>() else {
                continue;
            };
            let Ok(sb) = sp.QueryService::<IShellBrowser>(&SID_STopLevelBrowser) else {
                continue;
            };
            let Ok(sv) = sb.QueryActiveShellView() else {
                continue;
            };
            let Ok(fv) = sv.cast::<IFolderView2>() else {
                continue;
            };

            let date_desc = [SORTCOLUMN {
                propkey: PROPERTYKEY {
                    fmtid: PKEY_SET,
                    pid: 14,
                },
                direction: SORT_DESCENDING,
            }];
            println!("设成修改时间降序: {:?}", fv.SetSortColumns(&date_desc));
            std::thread::sleep(std::time::Duration::from_millis(500));
            println!("读回: {:?}", xsee_host::exsort::sort_of(dir));

            let name_up = [SORTCOLUMN {
                propkey: PROPERTYKEY {
                    fmtid: PKEY_SET,
                    pid: 10,
                },
                direction: SORT_ASCENDING,
            }];
            let _ = fv.SetSortColumns(&name_up);
            std::thread::sleep(std::time::Duration::from_millis(300));
            println!("改回名称升序后: {:?}", xsee_host::exsort::sort_of(dir));

            if let Ok(ow) = d.cast::<IOleWindow>() {
                if let Ok(h) = ow.GetWindow() {
                    let h = HWND(h.0 as _);
                    use windows::Win32::Foundation::{LPARAM, WPARAM};
                    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
                    let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
                    println!("已发关窗");
                }
            }
            break;
        }
    }
}
