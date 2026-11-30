use std::cell::RefCell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateDCW, DeleteDC, EnumDisplayMonitors, GetDC, GetMonitorInfoW, MonitorFromPoint,
    MonitorFromWindow, ReleaseDC, HDC, HMONITOR, MONITOR_DEFAULTTOPRIMARY, MONITOR_DEFAULTTONEAREST,
    MONITORINFOEXW,
};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::UI::ColorSystem::{
    BM_BGRTRIPLETS, BM_CMYKQUADS, BM_xRGBQUADS, CloseColorProfile, CreateMultiProfileTransform,
    DeleteColorTransform, GetICMProfileW, INTENT_PERCEPTUAL, OpenColorProfileW, PROFILE,
    PROFILE_MEMBUFFER, PROFILE_READ, TranslateBitmapBits,
};
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, Result};

use crate::Rgba;

/// 色彩管理的口径，存在 HKCU 的界面偏好里。改完一秒内生效，不用重启。
/// 0 = 整条关掉；1 = 按图里带的档（默认）；2 = 不看图里的档，一律当 sRGB。
/// 第二档是给「档本身带错」的图用的：不少导出工具会把 P3 档塞给 sRGB 像素，
/// 照档念反而偏得更多，这时按 sRGB 念才是它本来该有的样子。
pub const ICC_MODE_PREF: &str = "IccMode";

/// 环境变量正在盖着界面设置吗（`XSEE_ICC=0|1|srgb`）。盖着时界面上的单选点了也白点。
pub fn env_forcing() -> bool {
    std::env::var("XSEE_ICC").is_ok()
}

/// 现读一遍策略，不吃缓存。
fn read_mode() -> u8 {
    match std::env::var("XSEE_ICC").ok().as_deref() {
        Some("0") => return 0,
        Some("1") => return 1,
        Some("srgb") => return 2,
        _ => {}
    }
    crate::theme::ui_num(ICC_MODE_PREF, 1).min(2) as u8
}

/// 策略的人类可读形式。
pub fn mode_name(v: u8) -> &'static str {
    match v {
        0 => "关",
        1 => "按图里的档",
        _ => "一律当 sRGB",
    }
}

static MODE: Mutex<Option<(u8, u64)>> = Mutex::new(None);

/// 解码线程每张图都要问一次，但不许每张都开注册表：和屏档同一个一秒节流。
fn mode() -> u8 {
    let mut g = MODE.lock().unwrap();
    let now = now_ms();
    if let Some((v, at)) = g.as_ref() {
        if now.saturating_sub(*at) < RECHECK_MS {
            return *v;
        }
    }
    let v = read_mode();
    *g = Some((v, now));
    v
}

/// 现读策略，给界面显示用（不吃缓存，改完立刻看得到）。
pub fn mode_now() -> u8 {
    read_mode()
}

/// 写策略并让解码线程立刻跟上。环境变量在场时它仍然优先，界面会照实说。
pub fn mode_set(v: u8) {
    crate::theme::ui_put_num(ICC_MODE_PREF, v.min(2) as u32);
    *MODE.lock().unwrap() = Some((v.min(2), now_ms()));
}

/// 手指定一份屏档（REG_SZ，或环境变量 `XSEE_DISPLAY_ICC`）。两种场合用得上：
/// 厂商给的档躺在硬盘上、Windows 却没把它绑到显示器上（很常见）；
/// 或者手上有两份档（出厂档 / 校色仪档）想直接对拍。
/// 值两种写法：只写路径 = 所有屏都用它；`\\.\DISPLAY5|路径` = 只在那块屏上用。
/// 留空或写 `auto` 就回系统口径。一秒重读一次，改完不用重启程序。
pub const ICC_DISPLAY_PREF: &str = "IccDisplayProfile";

struct Manual {
    raw: String,
    at: u64,
}

static MANUAL: Mutex<Option<Manual>> = Mutex::new(None);

pub fn manual_raw() -> String {
    let mut g = MANUAL.lock().unwrap();
    let now = now_ms();
    if let Some(m) = g.as_ref() {
        if now.saturating_sub(m.at) < RECHECK_MS {
            return m.raw.clone();
        }
    }
    let raw = std::env::var("XSEE_DISPLAY_ICC")
        .ok()
        .or_else(|| crate::theme::ui_get(ICC_DISPLAY_PREF))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
        .unwrap_or_default();
    *g = Some(Manual {
        raw: raw.clone(),
        at: now,
    });
    raw
}

/// 解析并核对：设备名对不上、文件已经不在了，一律当没设，回系统口径。
/// 绑了屏名的意思就是「这份档只属于那块屏」，免得 Acer 的校色档套到 SKG 上。
fn manual_profile(dev: &str) -> Option<String> {
    let raw = manual_raw();
    if raw.is_empty() {
        return None;
    }
    let (want_dev, path) = match raw.split_once('|') {
        Some((d, p)) => (d.trim(), p.trim()),
        None => ("", raw.as_str()),
    };
    if !want_dev.is_empty() && !want_dev.eq_ignore_ascii_case(dev) {
        return None;
    }
    if path.is_empty() || !std::path::Path::new(path).is_file() {
        return None;
    }
    Some(path.to_string())
}

/// 主窗口。缩略图与预览的解码都在后台线程，那里没有窗口，
/// 「现在这块屏是哪块」只能靠主窗口落在哪块显示器上来问。
static HOST: AtomicIsize = AtomicIsize::new(0);

pub fn set_host(hwnd: isize) {
    HOST.store(hwnd, Ordering::Relaxed);
}

/// 屏那一头的现状：设备名、档路径、档文件的 mtime。
struct Screen {
    dev: String,
    path: String,
    mtime: u64,
    at: u64,
}

/// 一秒问一次就够：人把窗口从这块屏拖到那块屏、或者在系统里换档，一秒内跟上。
const RECHECK_MS: u64 = 1000;
static SCREEN: Mutex<Option<Screen>> = Mutex::new(None);

fn now_ms() -> u64 {
    unsafe { windows::Win32::System::SystemInformation::GetTickCount64() }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 主窗口落在哪块显示器上，取它的设备名（`\\.\DISPLAY2` 这种）。
/// 空句柄时 `MonitorFromWindow` 给 NULL，退主屏那个点。
fn device_of_host() -> Option<String> {
    unsafe {
        let h = HOST.load(Ordering::Relaxed);
        let hwnd = HWND(h as *mut core::ffi::c_void);
        let mon = if hwnd.0.is_null() {
            MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)
        } else {
            MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
        };
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(mon, &mut mi.monitorInfo).as_bool() {
            return None;
        }
        let n = mi.szDevice.iter().position(|&c| c == 0).unwrap_or(0);
        if n == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&mi.szDevice[..n]))
    }
}

/// 某块显示器当前的色彩档。CreateDC 到设备名上问，问到的才是这块屏的；
/// `GetDC(None)` 给的是主屏，两块屏时永远是错的那块。
fn profile_for_device(dev: &str) -> Option<String> {
    unsafe {
        let w = wide(dev);
        let dc = CreateDCW(PCWSTR(w.as_ptr()), PCWSTR::null(), PCWSTR::null(), None);
        if dc.is_invalid() {
            return None;
        }
        let mut buf = [0u16; 260];
        let mut len = buf.len() as u32;
        let ok = GetICMProfileW(dc, &mut len, Some(windows_core::PWSTR(buf.as_mut_ptr())));
        let _ = DeleteDC(dc);
        if !ok.as_bool() || len < 2 || len as usize > buf.len() {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..len as usize - 1]))
    }
}

/// 老路子：主屏的 DC。设备名问不到时兜底。
fn profile_of_primary() -> Option<String> {
    let hdc = unsafe { GetDC(None) };
    let mut buf = [0u16; 260];
    let mut len = buf.len() as u32;
    let ok = unsafe { GetICMProfileW(hdc, &mut len, Some(windows_core::PWSTR(buf.as_mut_ptr()))) };
    unsafe {
        let _ = ReleaseDC(None, hdc);
    }
    if !ok.as_bool() || len < 2 || len as usize > buf.len() {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize - 1]))
}

/// 这块机器上有哪几块屏：设备名、分辨率、是不是主屏。
/// 手指定档要写设备名（`\\.\DISPLAY5|D:\Acer.icm`）时，先用它把名字对上。
pub struct Mon {
    pub dev: String,
    pub primary: bool,
    pub w: i32,
    pub h: i32,
    pub x: i32,
    pub y: i32,
}

pub fn monitors() -> Vec<Mon> {
    unsafe extern "system" fn cb(hmon: HMONITOR, _dc: HDC, _rc: *mut RECT, lp: LPARAM) -> BOOL {
        unsafe {
            let v = &mut *(lp.0 as *mut Vec<Mon>);
            let mut mi = MONITORINFOEXW::default();
            mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            if GetMonitorInfoW(hmon, &mut mi.monitorInfo).as_bool() {
                let n = mi.szDevice.iter().position(|&c| c == 0).unwrap_or(0);
                let r = mi.monitorInfo.rcMonitor;
                v.push(Mon {
                    dev: String::from_utf16_lossy(&mi.szDevice[..n]),
                    primary: mi.monitorInfo.dwFlags & 1 != 0,
                    w: r.right - r.left,
                    h: r.bottom - r.top,
                    x: r.left,
                    y: r.top,
                });
            }
        }
        BOOL(1)
    }
    let mut v: Vec<Mon> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

fn mtime_of(path: &str) -> u64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 当前屏的（设备名，档路径，档 mtime）。带一秒节流：后台几十路解码，
/// 不至于每张图都 CreateDC 一次，但跨屏、换档一秒内一定跟上。
fn screen() -> (String, String, u64) {
    let mut g = SCREEN.lock().unwrap();
    let now = now_ms();
    if let Some(s) = g.as_ref() {
        if now.saturating_sub(s.at) < RECHECK_MS {
            return (s.dev.clone(), s.path.clone(), s.mtime);
        }
    }
    let dev = device_of_host().unwrap_or_default();
    let sys = if dev.is_empty() {
        profile_of_primary()
    } else {
        profile_for_device(&dev).or_else(profile_of_primary)
    }
    .unwrap_or_default();
    // 手动指定的那份排在系统前面：设备名不对、文件没了，就当没设
    let path = manual_profile(&dev).unwrap_or(sys);
    let mtime = mtime_of(&path);
    *g = Some(Screen {
        dev: dev.clone(),
        path: path.clone(),
        mtime,
        at: now,
    });
    (dev, path, mtime)
}

fn srgb(factory: &IWICImagingFactory) -> Option<(IWICColorContext, bool)> {
    let dbg = std::env::var_os("XSEE_ICC_DEBUG").is_some();
    let c = match unsafe { factory.CreateColorContext() } {
        Ok(c) => c,
        Err(e) => {
            if dbg {
                eprintln!("[icc] srgb：CreateColorContext 失败 {e}");
            }
            return None;
        }
    };
    // EXIF 色域 1 就是 sRGB，用它建一个不依赖任何磁盘文件的上下文
    match unsafe { c.InitializeFromExifColorSpace(1) } {
        Ok(()) => {
            if dbg {
                eprintln!("[icc] sRGB 上下文：EXIF 色域");
            }
            return Some((c, true));
        }
        Err(e) => {
            if dbg {
                eprintln!("[icc] sRGB 上下文：EXIF 建不出来（{e}），改用系统档");
            }
        }
    }
    // 有的机器上 EXIF 那条建出来的上下文不给拿去做转换，退到 Windows 自带的那份档
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
    let p = format!("{root}\\System32\\spool\\drivers\\color\\sRGB Color Space Profile.icm");
    let c2 = unsafe { factory.CreateColorContext() }.ok()?;
    match unsafe { c2.InitializeFromFilename(&HSTRING::from(p.as_str())) } {
        Ok(()) => Some((c2, true)),
        Err(e) => {
            if dbg {
                eprintln!("[icc] sRGB 上下文：系统档也建不出来（{e}）");
            }
            None
        }
    }
}

// 显示器那一头的上下文。WIC 对象不跨线程共用，所以每个解码线程各留一份。
// 键里带设备名与档的 mtime：跨屏或换档时这一条自己重建，不再一记记到线程死。
// 第二个值 = 屏就是 sRGB（或问不到）。
thread_local! {
    static DST: RefCell<Option<(String, Option<(IWICColorContext, bool)>)>> = const { RefCell::new(None) };
}

fn display_ctx(factory: &IWICImagingFactory) -> Option<(IWICColorContext, bool)> {
    let (dev, path, mt) = screen();
    let key = format!("{dev}|{path}|{mt}");
    let dbg = std::env::var_os("XSEE_ICC_DEBUG").is_some();
    DST.with(|d| {
        let mut g = d.borrow_mut();
        if let Some((k, v)) = g.as_ref() {
            if *k == key {
                return v.clone();
            }
        }
        let v = build_display(factory, &path);
        if dbg {
            eprintln!("[icc] 屏上下文 key={key} → {}", if v.is_some() { "有" } else { "空" });
        }
        *g = Some((key, v.clone()));
        v
    })
}

/// 系统那两个出厂档的**文件名本身**就叫 sRGB，等于不用转。
/// 只认全名，不认「名字里带 srgb」：厂商给的档常常叫「VG271U M sRGB.icm」，
/// 校色仪出的档也可能带 sRGB 字样，那种是要照档转的，按名字一刀切会把它跳过。
fn is_default_srgb(path: &str) -> bool {
    let base = std::path::Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        base.as_str(),
        "srgb color space profile.icm" | "srgb color space profile.icc" | "rswop.icm" | "srgb.icc" | "srgb.icm"
    )
}

fn build_display(factory: &IWICImagingFactory, path: &str) -> Option<(IWICColorContext, bool)> {
    if std::env::var_os("XSEE_ICC_DEBUG").is_some() {
        eprintln!(
            "[icc] build_display path={path} 出厂档={}",
            is_default_srgb(path)
        );
    }
    if path.is_empty() || is_default_srgb(path) {
        return srgb(factory);
    }
    let c = unsafe { factory.CreateColorContext() }.ok()?;
    match unsafe { c.InitializeFromFilename(&HSTRING::from(path)) } {
        Ok(()) => Some((c, false)),
        // 档文件坏了/读不了：按 sRGB 处理，总比整张图不出强
        Err(e) => {
            if std::env::var_os("XSEE_ICC_DEBUG").is_some() {
                eprintln!("[icc] 屏档加载失败 {path}：{e}");
            }
            srgb(factory)
        }
    }
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn GetDeviceGammaRamp(hdc: HDC, ramp: *mut core::ffi::c_void) -> i32;
}

/// 档里有没有内嵌的校准曲线（vcgt 标签）。校色仪出的档几乎都带；
/// 厂商发的「这块屏是什么色域」的描述档通常不带。
fn profile_has_vcgt(path: &str) -> Option<bool> {
    let b = std::fs::read(path).ok()?;
    if b.len() < 132 || &b[36..40] != b"acsp" {
        return None;
    }
    let n = u32::from_be_bytes([b[128], b[129], b[130], b[131]]) as usize;
    if n == 0 || 132 + n * 12 > b.len() {
        return None;
    }
    Some((0..n).any(|i| {
        let o = 132 + i * 12;
        &b[o..o + 4] == b"vcgt"
    }))
}

/// 显卡那三张 256 项曲线离「原样直通」有多远，0 = 没加载校准。
/// 「档被系统关联」和「曲线被推给显卡」是两件独立的事：前者只是登记这台设备用哪份档，
/// 后者要 Calibration Loader 那条计划任务（或校色软件自己的常驻）把 vcgt 写进显卡。
fn ramp_deviation(dev: &str) -> Option<u32> {
    if dev.is_empty() {
        return None;
    }
    let w = wide(dev);
    unsafe {
        let dc = CreateDCW(PCWSTR(w.as_ptr()), PCWSTR::null(), PCWSTR::null(), None);
        if dc.is_invalid() {
            return None;
        }
        let mut r = [0u16; 768];
        let ok = GetDeviceGammaRamp(dc, r.as_mut_ptr() as *mut core::ffi::c_void);
        let _ = DeleteDC(dc);
        if ok == 0 {
            return None;
        }
        let mut worst = 0u32;
        for c in 0..3 {
            for i in 0..256usize {
                let ideal = (i * 257) as i32;
                worst = worst.max((r[c * 256 + i] as i32 - ideal).unsigned_abs());
            }
        }
        Some(worst)
    }
}

/// 「校色到底生效没生效」的三行凭据：档是哪份、档里有没有曲线、显卡里曲线加载没有。
pub fn calibration_report() -> String {
    let (dev, path, _) = screen();
    let who = if dev.is_empty() {
        "主屏".to_string()
    } else {
        dev.clone()
    };
    let mut out = String::new();
    let tag = if !path.is_empty() && manual_profile(&dev).as_deref() == Some(path.as_str()) {
        "（手动指定）"
    } else {
        ""
    };
    out.push_str(&format!(
        "屏的档：{who}{tag} → {}\n",
        if path.is_empty() {
            "问不到（按 sRGB 处理）".to_string()
        } else {
            path.clone()
        }
    ));
    out.push_str(match profile_has_vcgt(&path) {
        Some(true) => "档内校准曲线：有（校色仪出的档，曲线由系统加载）\n",
        Some(false) => "档内校准曲线：无（厂家的描述档，调屏不靠它）\n",
        None => "档内校准曲线：读不出（文件不在或不是 ICC）\n",
    });
    out.push_str(&match ramp_deviation(&dev) {
        // 千分之四以内是驱动自己的取整，不算校准
        Some(d) if d <= 256 => {
            format!("显卡当前曲线：原样直通（最大偏差 {d}/65535，属驱动默认，校准未加载）\n")
        }
        Some(d) => format!(
            "显卡当前曲线：已被改写，最大偏差 {d}/65535（约 {:.1}%，校准已加载）\n",
            d as f64 / 65535.0 * 100.0
        ),
        None => "显卡当前曲线：问不到（HDR 开着时通常问不到）\n".to_string(),
    });
    out
}

/// 写手动指定的档（`None` = 交回系统）。两种写法：`路径` 或 `设备名|路径`。
/// 写完把两级缓存都作废，下一张图就按新档解，不用重启。
pub fn manual_set(raw: Option<&str>) {
    let v = raw.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    crate::theme::ui_put(ICC_DISPLAY_PREF, v.as_deref());
    *MANUAL.lock().unwrap() = None;
    *SCREEN.lock().unwrap() = None;
    *SNAP.lock().unwrap() = None;
}

/// 把屏档与手动档的缓存一起作废：界面上点「重新检测」时用。
pub fn refresh() {
    *MANUAL.lock().unwrap() = None;
    *SCREEN.lock().unwrap() = None;
    *MODE.lock().unwrap() = None;
    *SNAP.lock().unwrap() = None;
}

/// 某块显示器由系统关联的那份档（不含手动指定）。列屏时用。
pub fn system_profile_of(dev: &str) -> String {
    if dev.is_empty() {
        profile_of_primary()
    } else {
        profile_for_device(dev).or_else(profile_of_primary)
    }
    .unwrap_or_default()
}

/// 这一页要显示的一整份现状，一次取齐，省得界面里逐个函数去问。
#[derive(Clone)]
pub struct ScreenInfo {
    pub dev: String,
    pub primary: bool,
    pub w: i32,
    pub h: i32,
    /// 现在真正生效的档（手动优先）。
    pub path: String,
    /// 系统关联的那份（手动指定之前的样子）。
    pub sys_path: String,
    pub manual: bool,
    /// 档里有没有校准曲线（vcgt）。
    pub vcgt: Option<bool>,
    /// 显卡那三张曲线离线性多远，0 = 没加载校准。
    pub ramp: Option<u32>,
}

/// 现状快照缓存。量显卡曲线要 CreateDC、读档要开一次文件，帧帧做太浪费；
/// 和屏档同一个一秒节流，点「重新检测」时 `refresh()` 会把它一并作废。
static SNAP: Mutex<Option<(ScreenInfo, u64)>> = Mutex::new(None);

pub fn screen_info() -> ScreenInfo {
    {
        let g = SNAP.lock().unwrap();
        if let Some((v, at)) = g.as_ref() {
            if now_ms().saturating_sub(*at) < RECHECK_MS {
                return v.clone();
            }
        }
    }
    let v = screen_info_raw();
    *SNAP.lock().unwrap() = Some((v.clone(), now_ms()));
    v
}

fn screen_info_raw() -> ScreenInfo {
    let (dev, path, _) = screen();
    let sys_path = system_profile_of(&dev);
    let manual = !path.is_empty() && manual_profile(&dev).as_deref() == Some(path.as_str());
    let m = monitors().into_iter().find(|m| m.dev == dev);
    ScreenInfo {
        primary: m.as_ref().is_some_and(|m| m.primary),
        w: m.as_ref().map(|m| m.w).unwrap_or(0),
        h: m.as_ref().map(|m| m.h).unwrap_or(0),
        vcgt: if path.is_empty() {
            None
        } else {
            profile_has_vcgt(&path)
        },
        ramp: ramp_deviation(&dev),
        dev,
        path,
        sys_path,
        manual,
    }
}

/// 策略的人类可读形式，诊断与状态栏用。
pub fn icc_mode_name() -> &'static str {
    match mode() {
        0 => "关",
        1 => "按图里的档",
        _ => "一律当 sRGB",
    }
}

/// 这一张会不会真走色彩管理：屏那一头、图带的档、以及两者凑一起 managed() 的判定。
pub fn icc_diag(factory: &IWICImagingFactory, path: &str) -> (bool, bool) {
    let dbg = std::env::var_os("XSEE_ICC_DEBUG").is_some();
    let dec = match unsafe {
        factory.CreateDecoderFromFilename(
            &HSTRING::from(path),
            None,
            windows::Win32::Foundation::GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )
    } {
        Ok(d) => d,
        Err(e) => {
            if dbg {
                eprintln!("[icc] 解码器建不出来：{e}");
            }
            return (false, false);
        }
    };
    let frame = match unsafe { dec.GetFrame(0) } {
        Ok(f) => f,
        Err(e) => {
            if dbg {
                eprintln!("[icc] 取帧失败：{e}");
            }
            return (false, false);
        }
    };
    let has = src_ctx(factory, &frame).is_some();
    if dbg {
        eprintln!("[icc] 图带档={has}");
    }
    let scaled: IWICBitmapSource = match unsafe { factory.CreateBitmapScaler() } {
        Ok(sc) => {
            let _ = unsafe { sc.Initialize(&frame, 64, 64, WICBitmapInterpolationModeFant) };
            match sc.cast() {
                Ok(v) => v,
                Err(e) => {
                    if dbg {
                        eprintln!("[icc] 缩放器转换失败：{e}");
                    }
                    return (has, false);
                }
            }
        }
        Err(e) => {
            if dbg {
                eprintln!("[icc] 缩放器建不出来：{e}");
            }
            return (has, false);
        }
    };
    let r = managed(factory, &frame, &scaled).is_some();
    if dbg {
        eprintln!("[icc] managed 结果={r}");
    }
    (has, r)
}

/// 帧自带的 ICC 上下文。只认 ICC 档那种（EXIF 那一位色域写着 sRGB 也不值得绕一圈）。
fn src_ctx(factory: &IWICImagingFactory, src: &IWICBitmapSource) -> Option<IWICColorContext> {
    let frame = src.cast::<IWICBitmapFrameDecode>().ok()?;
    // 这条 API 要调用方先按数量把上下文对象建好再传进去，它只负责往里灌数据。
    // 直接递两个空槽问不出来：Windows 不报错，实际计数给 0，于是内嵌 ICC 永远"没有"。
    let mut want = 0u32;
    unsafe { frame.GetColorContexts(&mut [], &mut want).ok()? };
    if want == 0 {
        return None;
    }
    let mut ctxs: Vec<Option<IWICColorContext>> = Vec::new();
    for _ in 0..want.min(4) {
        ctxs.push(unsafe { factory.CreateColorContext() }.ok());
    }
    let mut real = 0u32;
    unsafe {
        frame
            .GetColorContexts(ctxs.as_mut_slice(), &mut real)
            .ok()?;
    }
    let c = ctxs.into_iter().flatten().next()?;
    if unsafe { c.GetType() }.ok() == Some(WICColorContextProfile) {
        Some(c)
    } else {
        None
    }
}

/// 系统那份 sRGB 档，给 mscms 当目标用（WIC 那条链不吃 CMYK 源，得走它）。
const SRGB_FILE: &str = r"C://Windows//System32//spool//drivers//color//sRGB Color Space Profile.icm";
/// 档里没带 CMYK 档时拿它兜底。Windows 自带，是 SWOP 印刷条件。
const CMYK_FALLBACK: &str = r"C://Windows//System32//spool//drivers//color//RSWOP.icm";

fn hash64(b: &[u8]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for &x in b {
        h ^= x as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// mscms 的档句柄。**档数据要一直活着**：它可能直接引用那块内存，
/// 所以句柄和数据放在同一条记录里，换档时一起丢。
struct CmykX {
    key: (u64, usize),
    t: isize,
    hs: isize,
    hd: isize,
    _src: Vec<u8>,
    _dst: Vec<u8>,
}

thread_local! {
    static CMYK_X: RefCell<Option<CmykX>> = const { RefCell::new(None) };
}

fn open_prof(data: &[u8]) -> isize {
    let p = PROFILE {
        dwType: PROFILE_MEMBUFFER,
        pProfileData: data.as_ptr() as *mut core::ffi::c_void,
        cbDataSize: data.len() as u32,
    };
    unsafe { OpenColorProfileW(&p, PROFILE_READ, 1, 3) }
}

/// CMYK→sRGB 的变换句柄。同一份档在一条线程里只建一次：SWOP 那种 LUT 档
/// 建一次要几毫秒，一屏 PSD 缩略图全付一遍就成瓶颈了。
fn xform_for(icc: Option<&[u8]>) -> Option<isize> {
    let src = match icc {
        Some(b) if b.len() > 128 => b.to_vec(),
        _ => std::fs::read(CMYK_FALLBACK).ok()?,
    };
    let dst = std::fs::read(SRGB_FILE).ok()?;
    let key = (hash64(&src), src.len());
    CMYK_X.with(|c| {
        let mut g = c.borrow_mut();
        if let Some(x) = g.as_ref() {
            if x.key == key {
                return Some(x.t);
            }
            unsafe {
                let _ = DeleteColorTransform(x.t);
                let _ = CloseColorProfile(Some(x.hs));
                let _ = CloseColorProfile(Some(x.hd));
            }
        }
        let (hs, hd) = (open_prof(&src), open_prof(&dst));
        if hs == 0 || hd == 0 {
            unsafe {
                if hs != 0 {
                    let _ = CloseColorProfile(Some(hs));
                }
                if hd != 0 {
                    let _ = CloseColorProfile(Some(hd));
                }
            }
            return None;
        }
        let t = unsafe { CreateMultiProfileTransform(&[hs, hd], &[INTENT_PERCEPTUAL], 0, 0) };
        if t == 0 {
            unsafe {
                let _ = CloseColorProfile(Some(hs));
                let _ = CloseColorProfile(Some(hd));
            }
            return None;
        }
        *g = Some(CmykX {
            key,
            t,
            hs,
            hd,
            _src: src,
            _dst: dst,
        });
        Some(t)
    })
}

/// CMYK 墨量 → sRGB 的 BGRA。走 mscms 的 `TranslateBitmapBits`：
/// WIC 自己那条 `IWICColorTransform` 吃不了 CMYK 源（实测 Initialize 直接
/// 报 0x800707DB「档无效」），Windows 上只有 mscms 这条路能做真正的分色换算。
///
/// `kycm` 四字节一组，顺序 **K,Y,M,C**、0 = 无墨（`psd::Psd.px` 就是这个口径），
/// 这是 `BM_CMYKQUADS` 的实测字节序。`icc` 是档里那份 CMYK 档；没有就 SWOP 兜底。
/// 转换建不起来（缺档、被策略关掉）时退回"墨量相减"的朴素换算，宁可偏也别不出图。
pub fn cmyk_to_bgra(w: u32, h: u32, kycm: &[u8], icc: Option<&[u8]>) -> Option<Vec<u8>> {
    let need = (w as usize) * (h as usize) * 4;
    if w == 0 || h == 0 || kycm.len() < need {
        return None;
    }
    let t = if mode() == 0 { None } else { xform_for(icc) };
    let mut out = vec![0u8; need];
    let Some(t) = t else {
        // 朴素换算：四种墨量相加压到 255。没有分色条件时只能这样。
        for i in 0..need / 4 {
            let o = i * 4;
            let k = kycm[o] as u16;
            out[o] = 255u16.saturating_sub(kycm[o + 1] as u16 + k) as u8; // B ← Y
            out[o + 1] = 255u16.saturating_sub(kycm[o + 2] as u16 + k) as u8; // G ← M
            out[o + 2] = 255u16.saturating_sub(kycm[o + 3] as u16 + k) as u8; // R ← C
            out[o + 3] = 255;
        }
        return Some(out);
    };
    // 分条转：一行 4 字节进、3 字节出，整张一起转要多占一份 3/4 屏的临时缓冲。
    const ROWS: u32 = 256;
    let row_in = (w as usize) * 4;
    let row_out = (w as usize) * 3;
    let mut tmp = vec![0u8; row_out * (ROWS as usize).min(h as usize)];
    let mut y = 0u32;
    while y < h {
        let rows = ROWS.min(h - y);
        let off = (y as usize) * row_in;
        let len = (rows as usize) * row_in;
        let ok = unsafe {
            TranslateBitmapBits(
                t,
                kycm[off..off + len].as_ptr() as *const core::ffi::c_void,
                BM_CMYKQUADS,
                w,
                rows,
                w * 4,
                tmp.as_mut_ptr() as *mut core::ffi::c_void,
                BM_BGRTRIPLETS,
                w * 3,
                None,
                None,
            )
        };
        if !ok.as_bool() {
            return None;
        }
        // 实测这个 BM_BGRTRIPLETS 回来的三字节是 R,G,B（不是名字暗示的 B,G,R）
        for i in 0..(rows as usize) * (w as usize) {
            let s = i * 3;
            let d = off + i * 4;
            out[d] = tmp[s + 2];
            out[d + 1] = tmp[s + 1];
            out[d + 2] = tmp[s];
            out[d + 3] = 255;
        }
        y += rows;
    }
    Some(out)
}

/// RGB 图按源档 → sRGB，四字节一组原地翻（PSD 走这条）。
///
/// 为什么不用 WIC 那条链：`IWICColorTransform` 对"像素不是解码器给的"这种源
/// （`CreateBitmapFromMemory` 建出来的位图）实测**原样返回**，转换器建得起来、
/// 一个像素都不变；同一条链对 JPEG/TIFF 的解码帧却是好的。所以 PSD 统一交给
/// mscms，WIC 只负责缩放。
///
/// `bgra` 是四字节 BGRA；`icc` 是档里那份 RGB 档。策略关掉（0）或"一律当 sRGB"（2）
/// 时原样返回。
pub fn rgb_to_srgb(w: u32, h: u32, bgra: &[u8], icc: &[u8]) -> Option<Vec<u8>> {
    let need = (w as usize) * (h as usize) * 4;
    if w == 0 || h == 0 || bgra.len() < need || icc.len() <= 128 {
        return None;
    }
    let mut out = bgra[..need].to_vec();
    if mode() != 1 {
        return Some(out);
    }
    let Some(t) = xform_for(Some(icc)) else {
        return Some(out);
    };
    const ROWS: u32 = 256;
    let row = (w as usize) * 4;
    let mut tmp = vec![0u8; row * (ROWS as usize).min(h as usize)];
    let mut y = 0u32;
    while y < h {
        let rows = ROWS.min(h - y);
        let off = (y as usize) * row;
        let len = (rows as usize) * row;
        let ok = unsafe {
            TranslateBitmapBits(
                t,
                out[off..off + len].as_ptr() as *const core::ffi::c_void,
                BM_xRGBQUADS,
                w,
                rows,
                w * 4,
                tmp.as_mut_ptr() as *mut core::ffi::c_void,
                BM_xRGBQUADS,
                w * 4,
                None,
                None,
            )
        };
        if !ok.as_bool() {
            return None;
        }
        out[off..off + len].copy_from_slice(&tmp[..len]);
        y += rows;
    }
    for p in out.chunks_exact_mut(4) {
        p[3] = 255;
    }
    Some(out)
}

/// 内存里的 ICC 字节 → WIC 色彩上下文。档坏了就当没有。
fn ctx_of_bytes(factory: &IWICImagingFactory, icc: &[u8]) -> Option<IWICColorContext> {
    let c = unsafe { factory.CreateColorContext() }.ok()?;
    unsafe { c.InitializeFromMemory(icc).ok()? };
    Some(c)
}

/// 同一份像素只搬一次：先按目标框缩，再在小图上做色域转换。
/// 转换放在缩放之后是为了省 CPU（大图整张转一遍要几百毫秒），
/// 代价是缩放发生在编码值上——缩略图与屏幕档这一档看不出差别，测过再调顺序。
/// 内嵌 ICC 只能从解码帧上问，所以原始帧与缩放结果两个都要传进来。
fn managed(
    factory: &IWICImagingFactory,
    frame: &IWICBitmapSource,
    scaled: &IWICBitmapSource,
) -> Option<IWICColorTransform> {
    managed_prof(factory, frame, scaled, None)
}

/// `prof` 给了就直接当源档用（PSD 那条路：像素是自己解的，问不出内置档），
/// 给 None 才回头去问解码帧。
fn managed_prof(
    factory: &IWICImagingFactory,
    frame: &IWICBitmapSource,
    scaled: &IWICBitmapSource,
    prof: Option<&[u8]>,
) -> Option<IWICColorTransform> {
    let m = mode();
    let dbg = std::env::var_os("XSEE_ICC_DEBUG").is_some();
    if dbg {
        eprintln!("[icc] managed 进入 mode={m}");
    }
    if m == 0 {
        return None;
    }
    let (dctx, d_srgb) = display_ctx(factory)?;
    if dbg {
        eprintln!("[icc] 屏是 sRGB={d_srgb}");
    }
    // 策略 2 不信图里的档，按 sRGB 念；策略 1 照档走，没带档的当 sRGB。
    let (sc, s_srgb) = if m == 2 {
        srgb(factory)?
    } else {
        match prof.and_then(|b| ctx_of_bytes(factory, b)).or_else(|| src_ctx(factory, frame)) {
            Some(c) => (c, false),
            // 屏是 sRGB、图又没带 ICC：转了也是恒等，不走这条路
            None if d_srgb => return None,
            None => srgb(factory)?,
        }
    };
    // 两头都是 sRGB 就是恒等，连转换器都不建
    if s_srgb && d_srgb {
        return None;
    }
    let ct = unsafe { factory.CreateColorTransformer() }.ok()?;
    let r = unsafe { ct.Initialize(scaled, &sc, &dctx, &GUID_WICPixelFormat32bppBGRA) };
    if std::env::var_os("XSEE_ICC_DEBUG").is_some() {
        match &r {
            Ok(()) => eprintln!("[icc] 转换器已建（源={s_srgb} 目标={d_srgb}）"),
            Err(e) => eprintln!("[icc] 转换器建不起来：{e}"),
        }
    }
    r.ok()?;
    Some(ct)
}

/// 实测四种格式两个目标尺寸得出来的两档，不是按画质常识挑的：
/// 缩到 512 以内时三次和线性同速（tif 20 vs 10ms、jpeg 418 vs 417ms），那就留画质；
/// 预览尺寸三次和 Fant 都要贵一倍（jpeg 1029 / 530 vs 线性 515ms），改线性。
/// Fant 在 TIF 上是陷阱：同一张 1.9GB TIF 出 173px 缩略图 1197ms，线性只要 10ms。
fn pick_mode(tw: u32, th: u32) -> WICBitmapInterpolationMode {
    if tw.max(th) <= 512 {
        WICBitmapInterpolationModeCubic
    } else {
        WICBitmapInterpolationModeLinear
    }
}

/// 目标框内接尺寸。小图不放大。
pub fn fit(iw: u32, ih: u32, bw: u32, bh: u32) -> (u32, u32) {
    let s = (bw as f64 / iw as f64).min(bh as f64 / ih as f64);
    if s >= 1.0 {
        return (iw.max(1), ih.max(1));
    }
    (
        ((iw as f64 * s).round() as u32).max(1),
        ((ih as f64 * s).round() as u32).max(1),
    )
}

/// 缩略图档的缩放口径（他 2026-11-12 定案）：**短边贴齐固定尺寸，长边完整保留**。
/// 和 `fit` 正好反过来 —— `fit` 是内接（长边贴框、短边缩水），缩略图要的是短边
/// 撑到框的对应边、长边多出来那一截留着，交给显示层按卡片比例裁掉。
/// 这条规则的用意是**保住成品短边不小于以图搜图要求的像素数**（`sim::MIN_SIDE`）：
/// 内接口径会把 116×200 的竖图压成 73×125，显示层再裁出 73×55 那块，短边只剩 55，
/// 指纹不可靠；短边贴齐后成品短边恒等于框短边 125，长边只多不少。
/// 所以缓存文件永远是完整的等比图，**不在这里裁**；s 钳在 1 以内只是不凭空把比框
/// 还小的原图放大造像素，显示层「卡片变大时缩略图等比放大适配新框」另说。
/// 下游每条解码线拿这对尺寸当目标框时，因为和原图同比例，内部的 `fit` 不会再收一次。
pub fn fit_cover(iw: u32, ih: u32, bw: u32, bh: u32) -> (u32, u32) {
    if iw == 0 || ih == 0 {
        return (bw.max(1), bh.max(1));
    }
    let s = (bw as f64 / iw as f64)
        .max(bh as f64 / ih as f64)
        .min(1.0);
    (
        ((iw as f64 * s).round() as u32).max(1),
        ((ih as f64 * s).round() as u32).max(1),
    )
}

/// 解到目标框：WIC 缩放 -> 统一 32bppBGRA -> 紧凑 RGBA。
/// 挂 scaler 而不是自己按 DCT 档分两步，是要验 WIC 会不会把 JPEG 的 DCT 缩放
/// 并进这条管线里；并进来了才不会落地全尺寸位图。
pub fn source_to_box(
    factory: &IWICImagingFactory,
    src: &IWICBitmapSource,
    bw: u32,
    bh: u32,
) -> Result<Rgba> {
    let (tw, th, buf) = source_to_box_bgra(factory, src, bw, bh)?;
    Ok(Rgba {
        w: tw,
        h: th,
        px: bgra_to_rgba(&buf, tw * 4, tw, th),
    })
}

/// 缩略图专用：同上，但缩放完把 alpha 合成到给定底色再丢弃 alpha。
///
/// 不是界面配色，是图像归一化：透明 PNG 经 WIC 缩放后透明区 RGB 会被预乘成近黑，
/// 随后 `bgra_to_rgba` 又把 alpha 写成 255，于是“透明底”和“白底另存”的同一张图
/// 在缓存 JPEG 里一个黑底一个白底，指纹差到搜不到。这里在丢 alpha 之前按 alpha
/// 混回固定底色，让两条路落到同一份像素。查看/预览仍走 `source_to_box`，不动透明度。
pub fn source_to_box_flat(
    factory: &IWICImagingFactory,
    src: &IWICBitmapSource,
    bw: u32,
    bh: u32,
    bg: [u8; 3],
) -> Result<Rgba> {
    let (tw, th, buf) = source_to_box_bgra(factory, src, bw, bh)?;
    Ok(Rgba {
        w: tw,
        h: th,
        px: bgra_to_rgba_on(&buf, tw * 4, tw, th, bg),
    })
}

/// 同上，但保留 GDI 直接能用的 BGRA 行对齐缓冲，不做通道翻转。插值档自动挑。
pub fn source_to_box_bgra(
    factory: &IWICImagingFactory,
    src: &IWICBitmapSource,
    bw: u32,
    bh: u32,
) -> Result<(u32, u32, Vec<u8>)> {
    source_to_box_bgra_mode(factory, src, bw, bh, None)
}

/// 同上，可以钉死插值档做对比测量；传 None 走自动档。
pub fn source_to_box_bgra_mode(
    factory: &IWICImagingFactory,
    src: &IWICBitmapSource,
    bw: u32,
    bh: u32,
    mode: Option<WICBitmapInterpolationMode>,
) -> Result<(u32, u32, Vec<u8>)> {
    let (mut nw, mut nh) = (0u32, 0u32);
    unsafe {
        src.GetSize(&mut nw, &mut nh)?;
    }
    let (tw, th) = fit(nw, nh, bw, bh);
    scale_bgra(
        factory,
        src,
        tw,
        th,
        mode.unwrap_or_else(|| pick_mode(tw, th)),
    )
}

/// 档内预览专用：按调用方给死的 (tw, th) 缩放，**不再走 `fit`**。
/// `decode_to` 传进来的这对尺寸已经是按原图 `fit_cover` 算好的合规成品
/// （必有一边等于 226/156，另一边只多不少），预览只是这张图的**像素来源**，
/// 不是另一张要单独适配的原图：Photoshop 塞进 PSD 的那张长边 ≤160，原样用
/// 会短边不足 `sim::MIN_SIDE`、两边都不贴框。这里把它等比处理到合规尺寸
/// （必要时放大），代价只是 160 级小图的一次 WIC 插值，仍比解整幅合成图快
/// 两个数量级。生成端「不凭空放大造像素」钳的是**原图**；预览这条是已有
/// 像素的重采样，另说。看图第一帧 `embedded_view` 走 contain，仍用 `fit`。
pub fn source_to_exact(
    factory: &IWICImagingFactory,
    src: &IWICBitmapSource,
    tw: u32,
    th: u32,
) -> Result<Rgba> {
    let (_, _, buf) = source_to_exact_bgra(factory, src, tw, th)?;
    Ok(Rgba {
        w: tw,
        h: th,
        px: bgra_to_rgba(&buf, tw * 4, tw, th),
    })
}

/// `source_to_exact` 的 BGRA 版：尺寸给死，插值档照 `pick_mode` 自动挑。
pub fn source_to_exact_bgra(
    factory: &IWICImagingFactory,
    src: &IWICBitmapSource,
    tw: u32,
    th: u32,
) -> Result<(u32, u32, Vec<u8>)> {
    scale_bgra(factory, src, tw, th, pick_mode(tw, th))
}

/// 缩放主体：WIC 缩放 -> 统一 32bppBGRA -> 行对齐缓冲。目标尺寸由调用方算好，
/// 内接 (`fit`) 和给死 (`source_to_exact`) 两条路共用这一份，落笔口径不分叉。
fn scale_bgra(
    factory: &IWICImagingFactory,
    src: &IWICBitmapSource,
    tw: u32,
    th: u32,
    mode: WICBitmapInterpolationMode,
) -> Result<(u32, u32, Vec<u8>)> {
    scale_bgra_prof(factory, src, tw, th, mode, None)
}

fn scale_bgra_prof(
    factory: &IWICImagingFactory,
    src: &IWICBitmapSource,
    tw: u32,
    th: u32,
    mode: WICBitmapInterpolationMode,
    prof: Option<&[u8]>,
) -> Result<(u32, u32, Vec<u8>)> {
    let buf = scale_copy_bgra(factory, src, tw, th, mode, prof, true)?;
    Ok((tw, th, buf))
}

/// 单级缩放：WIC 缩放 -> 32bppBGRA。`color` 为真时顺带做一次色域转换（要在全链
/// 只做一次，多级时只在首级开）。
fn scale_copy_bgra(
    factory: &IWICImagingFactory,
    src: &IWICBitmapSource,
    tw: u32,
    th: u32,
    mode: WICBitmapInterpolationMode,
    prof: Option<&[u8]>,
    color: bool,
) -> Result<Vec<u8>> {
    let stride = tw * 4;
    let mut buf = vec![0u8; stride as usize * th as usize];
    unsafe {
        // **尺寸没变就别过缩放器**：1:1 时 `IWICBitmapScaler` 仍会整幅走一遍
        // 重采样（24MP 就是一次 96MB 的读写）。RAW 整幅解码（`wic_full_stored`）
        // 正是 1:1，这条快路省的就是它。缩放器只用来做"真的换尺寸"。
        let (mut nw, mut nh) = (0u32, 0u32);
        src.GetSize(&mut nw, &mut nh)?;
        let same = nw == tw && nh == th;
        let scaler = factory.CreateBitmapScaler()?;
        if !same {
            scaler.Initialize(src, tw, th, mode)?;
        }
        let conv = factory.CreateFormatConverter()?;
        // 有色要转就先转：转换器接的是那条色彩变换链，本身只当一次通道拷贝
        let base: &IWICBitmapSource = if same { src } else { &scaler };
        let m = if color {
            managed_prof(factory, src, base, prof)
        } else {
            None
        };
        let srcfmt: &IWICBitmapSource = match &m {
            Some(ct) => ct,
            None => base,
        };
        conv.Initialize(
            srcfmt,
            &GUID_WICPixelFormat32bppBGRA,
            WICBitmapDitherTypeNone,
            None::<&IWICPalette>,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        let s: &IWICBitmapSource = &conv;
        s.CopyPixels(std::ptr::null(), stride, &mut buf)?;
    }
    Ok(buf)
}

/// 多级缩小的中间位图上限。第一级中间图就要几百 MB 的档不为这一帧硬扛，
/// 退回 Fant 一次性面积平均（慢一点，但不走样）。
const HQ_STAGE_MAX_BYTES: u64 = 192 << 20;

/// 查看档的高质量缩放：内接目标框；缩小倍率大时逐级减半再落到目标。
///
/// WIC 的线性档一次只采 2×2，把几千像素直接缩到屏幕档会丢高频——纹理被采成
/// 噪点、边缘发硬，观感就是"锐化过头"。每级恰好 2:1 时双线性正好是 2×2 面积
/// 平均，级联起来与帐篷核同量级；中间位图只有上一级的一半，内存可控。
/// 超大档退回 Fant（面积平均，内存低），宁可慢也不留下走样。
pub fn source_to_box_bgra_hq(
    factory: &IWICImagingFactory,
    src: &IWICBitmapSource,
    bw: u32,
    bh: u32,
) -> Result<(u32, u32, Vec<u8>)> {
    unsafe {
        let (mut nw, mut nh) = (0u32, 0u32);
        src.GetSize(&mut nw, &mut nh)?;
        let (tw, th) = fit(nw, nh, bw, bh);
        let down = (nw as f64 / tw as f64).max(nh as f64 / th as f64);
        // 缩小不到 2 倍：单级的 2×2 采样窗已覆盖面积，常规口径即可。
        if down <= 2.0 {
            return scale_bgra(factory, src, tw, th, pick_mode(tw, th));
        }
        // 级尺寸：每次减半，直到两轴都落进目标的 2 倍以内，最后一级到目标。
        let mut stages: Vec<(u32, u32)> = Vec::new();
        let (mut cw, mut ch) = (nw.max(1), nh.max(1));
        loop {
            let nw2 = ((cw as u64 + 1) / 2).max(1) as u32;
            let nh2 = ((ch as u64 + 1) / 2).max(1) as u32;
            if nw2 <= tw.saturating_mul(2) && nh2 <= th.saturating_mul(2) {
                stages.push((tw, th));
                break;
            }
            stages.push((nw2, nh2));
            cw = nw2;
            ch = nh2;
            // 防御坏尺寸：级数正常不会超过 24 级。
            if stages.len() > 24 {
                stages.clear();
                stages.push((tw, th));
                break;
            }
        }
        if (stages[0].0 as u64) * (stages[0].1 as u64) * 4 > HQ_STAGE_MAX_BYTES {
            return scale_bgra(factory, src, tw, th, WICBitmapInterpolationModeFant);
        }
        let mut cur: Option<IWICBitmapSource> = None;
        for (i, &(sw2, sh2)) in stages.iter().enumerate() {
            let from: &IWICBitmapSource = match &cur {
                Some(b) => b,
                None => src,
            };
            // 色域转换只在首级做一次；后面都是 sRGB 数值，重复转会偏色。
            let buf = scale_copy_bgra(
                factory,
                from,
                sw2,
                sh2,
                WICBitmapInterpolationModeLinear,
                None,
                i == 0,
            )?;
            if i + 1 == stages.len() {
                return Ok((sw2, sh2, buf));
            }
            let bmp = factory.CreateBitmapFromMemory(
                sw2,
                sh2,
                &GUID_WICPixelFormat32bppBGRA,
                sw2 * 4,
                &buf,
            )?;
            cur = Some(bmp.cast::<IWICBitmapSource>()?);
        }
        // 走不到这里（stages 至少一级）；留个稳妥的收尾。
        scale_bgra(factory, src, tw, th, pick_mode(tw, th))
    }
}


/// 只解一块区域，1:1 不缩放。超大图放大时补清晰层用的。
/// 实测 276 MP 的 JPEG：整张原尺寸 1.06 GB / 1.6 秒，裁 3072x1728 一块
/// 只要 27 MB / 0.6 秒，而且裁出来的字节和"整张解完再抠同一块"逐字节相同。
pub fn source_to_region_bgra(
    factory: &IWICImagingFactory,
    src: &IWICBitmapSource,
    rc: &WICRect,
) -> Result<(u32, u32, Vec<u8>)> {
    let w = rc.Width.max(1) as u32;
    let h = rc.Height.max(1) as u32;
    let stride = w * 4;
    let mut buf = vec![0u8; stride as usize * h as usize];
    unsafe {
        let cp = factory.CreateBitmapClipper()?;
        cp.Initialize(src, rc)?;
        let conv = factory.CreateFormatConverter()?;
        let m = managed(factory, src, &cp);
        let srcfmt: &IWICBitmapSource = match &m {
            Some(ct) => ct,
            None => &cp,
        };
        conv.Initialize(
            srcfmt,
            &GUID_WICPixelFormat32bppBGRA,
            WICBitmapDitherTypeNone,
            None::<&IWICPalette>,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        let s: &IWICBitmapSource = &conv;
        s.CopyPixels(std::ptr::null(), stride, &mut buf)?;
    }
    Ok((w, h, buf))
}

/// 按 EXIF 方向档把出图摆正：4 字节一像素的紧凑缓冲，整颗像素搬，
/// 所以 RGBA（缩略图）和 BGRA（看图）两条线共用这一个实现。宽高就地改。
/// 档 5/7 按 PIL/ExifTool 的口径：5 是主对角线镜像，7 是副对角线镜像。
pub fn orient(px: &mut Vec<u8>, w: &mut u32, h: &mut u32, o: u16) {
    if o <= 1 || o > 8 || px.is_empty() {
        return;
    }
    let (sw, sh) = (*w as usize, *h as usize);
    let (dw, dh) = if o >= 5 { (sh, sw) } else { (sw, sh) };
    if sw * sh * 4 != px.len() {
        return;
    }
    let mut out = vec![0u8; px.len()];
    for y in 0..sh {
        for x in 0..sw {
            let d = match o {
                2 => y * dw + (sw - 1 - x),
                3 => (sh - 1 - y) * dw + (sw - 1 - x),
                4 => (sh - 1 - y) * dw + x,
                5 => x * dw + y,
                6 => x * dw + (sh - 1 - y),
                7 => (dh - 1 - x) * dw + (sh - 1 - y),
                8 => (dh - 1 - x) * dw + y,
                _ => return,
            } * 4;
            let s = (y * sw + x) * 4;
            out[d..d + 4].copy_from_slice(&px[s..s + 4]);
        }
    }
    *px = out;
    *w = dw as u32;
    *h = dh as u32;
}

/// BGRA 行对齐缓冲 -> 紧凑 RGBA。尺寸已经很小，逐像素换即可。
pub(crate) fn bgra_to_rgba(buf: &[u8], stride: u32, w: u32, h: u32) -> Vec<u8> {
    let mut out = vec![0u8; w as usize * h as usize * 4];
    for y in 0..h as usize {
        let row = &buf[y * stride as usize..][..w as usize * 4];
        let dst = &mut out[y * w as usize * 4..][..w as usize * 4];
        for (d, s) in dst.chunks_exact_mut(4).zip(row.chunks_exact(4)) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = 0xFF;
        }
    }
    out
}

/// 同上，但按 alpha 把像素合成到 `bg` 再写死不透明。只给缩略图用。
pub(crate) fn bgra_to_rgba_on(buf: &[u8], stride: u32, w: u32, h: u32, bg: [u8; 3]) -> Vec<u8> {
    let mut out = vec![0u8; w as usize * h as usize * 4];
    for y in 0..h as usize {
        let row = &buf[y * stride as usize..][..w as usize * 4];
        let dst = &mut out[y * w as usize * 4..][..w as usize * 4];
        for (d, s) in dst.chunks_exact_mut(4).zip(row.chunks_exact(4)) {
            let a = s[3] as u32;
            // 源是 BGRA：输出 RGB 对应 s[2], s[1], s[0]。
            for c in 0..3 {
                let src = s[2 - c] as u32;
                let base = bg[c] as u32;
                d[c] = ((src * a + base * (255 - a) + 127) / 255) as u8;
            }
            d[3] = 0xFF;
        }
    }
    out
}
