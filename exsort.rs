//! 跟随资源管理器的排列方式。
//!
//! 资源管理器的每个文件夹都记着自己的排序列和方向（名称/修改日期/类型/大小，
//! 升序或降序）。这里把当前打开着的那个窗口问出来：走 Shell 自己的接口
//! （IShellWindows → IShellBrowser → IShellView → IFolderView2::GetSortColumns），
//! 不碰注册表里那套二进制视图记录——那套格式没有文档，还分好几个键位。
//!
//! 问不到就返回 None，调用方保持原样：没开资源管理器时本来就无从跟随。

use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    IServiceProvider,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{
    IFolderView2, IShellBrowser, IShellWindows, IWebBrowser2, SID_STopLevelBrowser, SORTCOLUMN,
    ShellWindows,
};
use windows::core::{GUID, Interface};

/// 资源管理器排序列用到的属性集（PKEY_* 都在这一族里）。
const PKEY_SET: GUID = GUID::from_u128(0xb725_f130_47ef_101a_a5f1_02608c9eebac);

/// 只认 Xsee 列表里有的那几列；其余（拍摄日期、标签这类）不猜，按没问到处理。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Name,
    Type,
    Size,
    Date,
    Created,
}

/// 目录 `dir` 在资源管理器里是什么顺序。第二个值 = 是否降序。
pub fn sort_of(dir: &str) -> Option<(Key, bool)> {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let got = query(dir);
        if hr.is_ok() {
            CoUninitialize();
        }
        got
    }
}

unsafe fn query(dir: &str) -> Option<(Key, bool)> {
    let sw: IShellWindows = unsafe { CoCreateInstance(&ShellWindows, None, CLSCTX_ALL) }.ok()?;
    let n = unsafe { sw.Count() }.ok()?;
    for i in 0..n {
        let v = VARIANT::from(i);
        let Ok(d) = (unsafe { sw.Item(&v) }) else {
            continue;
        };
        let Ok(wb) = d.cast::<IWebBrowser2>() else {
            continue;
        };
        let Ok(url) = (unsafe { wb.LocationURL() }) else {
            continue;
        };
        let Some(p) = url_path(&url.to_string()) else {
            continue;
        };
        if !same_path(&p, dir) {
            continue;
        }
        let Ok(sp) = d.cast::<IServiceProvider>() else {
            continue;
        };
        let Ok(sb) = (unsafe { sp.QueryService::<IShellBrowser>(&SID_STopLevelBrowser) }) else {
            continue;
        };
        let Ok(sv) = (unsafe { sb.QueryActiveShellView() }) else {
            continue;
        };
        let Ok(fv) = sv.cast::<IFolderView2>() else {
            continue;
        };
        // 这一版的接口要求"给多少格就取多少列"：给多了直接 E_INVALIDARG，
        // 所以必须先问列数，再按列数递缓冲。
        let cnt = unsafe { fv.GetSortColumnCount() }.unwrap_or(0);
        if cnt <= 0 {
            return None;
        }
        let mut cols = vec![SORTCOLUMN::default(); cnt as usize];
        if unsafe { fv.GetSortColumns(&mut cols) }.is_err() {
            return None;
        }
        let c = cols[0];
        if c.propkey.fmtid != PKEY_SET {
            return None;
        }
        let key = match c.propkey.pid {
            10 => Key::Name,
            4 => Key::Type,
            12 => Key::Size,
            14 => Key::Date,
            15 => Key::Created,
            _ => return None,
        };
        return Some((key, c.direction.0 < 0));
    }
    None
}

/// `file:///G:/a%20b` -> `G:\a b`。中文会按 UTF-8 百分号编码，逐个字节收再整体解。
fn url_path(url: &str) -> Option<String> {
    let rest = url.strip_prefix("file:///")?;
    let raw = rest.as_bytes();
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let c = raw[i];
        if c == b'%' && i + 2 < raw.len() {
            if let (Some(h), Some(l)) = (hex(raw[i + 1]), hex(raw[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(if c == b'/' { b'\\' } else { c });
        i += 1;
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

fn hex(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// 两个目录是不是同一个：斜杠归一、不分大小写、末尾的斜杠不算（盘根除外）。
fn same_path(a: &str, b: &str) -> bool {
    fn norm(s: &str) -> String {
        let mut t = s.replace('/', "\\").to_lowercase();
        while t.len() > 3 && t.ends_with('\\') {
            t.pop();
        }
        t
    }
    norm(a) == norm(b)
}
