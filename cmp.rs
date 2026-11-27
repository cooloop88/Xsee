#![allow(unsafe_op_in_unsafe_fn)]
//! 图片对比：一扇独占整块屏幕的无边框窗，中间一条能左右拉的分界线，
//! 线左是 A、线右是 B。两张图都按「适应窗口」内接到同一块画布、按同一个
//! 中心对齐；滚轮同步缩放、中键按住同步平移、双击退回 B 那张图所在的文件夹。
//!
//! A 是「先暂存、后使用」：点「添加图片 A」只记路径（顺手在后台解好像素存着），
//! 中间随便切目录、翻图、开别的窗口都不影响；点「添加图片 B」才当场全屏开比。
//! 另有一条直达的「对比图片AB」：选区里正好两张图时 [`open_ab`] 一并报上
//! A、B，跳过暂存当场开比。
//! 整个状态在进程内，查看态和浏览态是同一扇主窗、同一个进程，所以两边都认得 A。
//!
//! 缩放口径：两张图**各自**按窗口内接算出 fit 倍率（小图也放大到窗口，大图缩进来），
//! 再共用一个 zoom 倍率和一个 pan 偏移。这样两张不管原始像素差多少，落在屏幕上是
//! 一般大、中心对齐的，拉线才能逐处对细节；滚轮给 zoom 乘一个共同系数，两张同步。

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

use crate::ui::fonts;
use crate::{View, job};

/// 双击退出时发给宿主：lParam 借一个 `*const String`（B 的完整路径），
/// 宿主只借读、不接管，发完这边自己回收。没人处理也不会漏内存。
pub const WM_CMP_GOTO: u32 = WM_APP + 40;
/// 后台两张都解好了，送来这一帧。lParam 是 `Box<Payload>` 的裸指针。
const WM_CMP_READY: u32 = WM_APP + 41;

const CLASS: &str = "XseePicCmpWnd";
/// 解码上限：长边超过这一档就先缩到这一档，免得两张巨图把内存吃穿。
/// 6000 覆盖 4K 屏适应窗口后还有约 1.5 倍细节余量，放大到 2.5 倍才开始软。
const CAP: u32 = 6000;

/// 这扇窗用到的全部颜色，由宿主开窗时按当前皮肤取好递进来（颜色一律问皮肤，
/// 窗里不存第二份）。深色皮肤是深底浅字、浅色皮肤是浅底深字——
/// 所以字不能写死白，底也不能写死黑。
#[derive(Clone, Copy)]
pub struct Tone {
    /// 分界线本体
    pub base: u32,
    /// 分界线加深那一档（把手盘面）
    pub deep: u32,
    /// 压在主题色上的字
    pub on: u32,
    /// 整窗底（Surface::Canvas）：看图时四边的留白
    pub bg: u32,
    /// 底部信息条的面（Surface::Pane）
    pub bar: u32,
    /// 正文与中线两侧的 A / B（text Primary）
    pub ink: u32,
    /// 次级字（text Secondary）
    pub dim: u32,
}

impl Default for Tone {
    /// 宿主没递时的兜底也走皮肤（内置玻璃那一套），窗里不写死任何颜色。
    fn default() -> Self {
        use crate::ui::palette::{AccentRole, SkinRoles, Surface, TextRole};
        let sk = crate::theme::glass_skin();
        Self {
            base: sk.accent(AccentRole::Base),
            deep: sk.accent(AccentRole::Deep),
            on: sk.accent(AccentRole::OnAccent),
            bg: sk.surface(Surface::Canvas),
            bar: sk.surface(Surface::Pane),
            ink: sk.text(TextRole::Primary),
            dim: sk.text(TextRole::Secondary),
        }
    }
}

type One = Result<Arc<View>, String>;
type Payload = (One, One);

static HOST: AtomicIsize = AtomicIsize::new(0);
static REG: AtomicBool = AtomicBool::new(false);
/// 每开一扇对比窗换一个号：上一扇的后台解码要是晚到了，不许把旧帧盖到新窗上。
static GEN: AtomicU64 = AtomicU64::new(0);
/// 「添加图片 A」暂存的那一路径。一直留着，换一张 A 才覆盖；比完不清除，
/// 可以拿同一张 A 接连比好几张 B。
static A_PATH: Mutex<Option<String>> = Mutex::new(None);
/// A 的后台预解码结果，key 是路径，路径对不上就是旧的，别拿来用。
static A_IMG: Mutex<Option<(String, Arc<View>)>> = Mutex::new(None);
/// 同一时刻只有一扇对比窗。
static ST: Mutex<Option<State>> = Mutex::new(None);

fn host() -> HWND {
    HWND(HOST.load(Ordering::SeqCst) as *mut c_void)
}

/// 主窗起来时挂一次。查看态和浏览态是同一扇窗，独立 view.exe 也挂自己的壳。
pub fn set_host(hwnd: HWND) {
    HOST.store(hwnd.0 as isize, Ordering::SeqCst);
}

pub fn has_a() -> bool {
    A_PATH.lock().unwrap().is_some()
}

pub fn a_path() -> Option<String> {
    A_PATH.lock().unwrap().clone()
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn class_name() -> PCWSTR {
    static N: OnceLock<Vec<u16>> = OnceLock::new();
    PCWSTR(N.get_or_init(|| wide(CLASS)).as_ptr())
}

/// 暂存 A：路径立刻可用，像素在后台先解好，等 B 一落地就能马上出图。
pub fn set_a(path: &str) {
    *A_PATH.lock().unwrap() = Some(path.to_string());
    A_IMG.lock().unwrap().take();
    let p = path.to_string();
    std::thread::spawn(move || {
        job::init_com();
        let Ok(v) = job::decode_view(&p, CAP, CAP) else {
            return;
        };
        // 解这半天里用户可能已经换了 A：只有还是当前这张才收进缓存。
        let still = A_PATH.lock().unwrap().as_deref() == Some(p.as_str());
        if still {
            *A_IMG.lock().unwrap() = Some((p, Arc::new(v)));
        }
    });
}

#[derive(Clone, Copy)]
enum Drag {
    Split,
    Pan { x: i32, y: i32, px: f64, py: f64 },
}

struct State {
    hwnd: isize,
    token: u64,
    a: Option<Arc<View>>,
    b: Option<Arc<View>>,
    a_path: String,
    b_path: String,
    /// 分界线在窗口宽里的比例，缩放窗口时不跑位。
    split: f64,
    zoom: f64,
    pan: (f64, f64),
    drag: Option<Drag>,
    err: Option<String>,
    tone: Tone,
    /// 指针压在中线附近：把手涨一档、多一圈描边，让人知道这儿能抓。
    hot: bool,
}

struct Snap {
    a: Option<Arc<View>>,
    b: Option<Arc<View>>,
    a_path: String,
    b_path: String,
    split: f64,
    zoom: f64,
    pan: (f64, f64),
    err: Option<String>,
    tone: Tone,
    /// 抓着手的时候盘面涨一档
    grab: bool,
    hot: bool,
}

impl State {
    fn snap(&self) -> Snap {
        Snap {
            a: self.a.clone(),
            b: self.b.clone(),
            a_path: self.a_path.clone(),
            b_path: self.b_path.clone(),
            split: self.split,
            zoom: self.zoom,
            pan: self.pan,
            err: self.err.clone(),
            tone: self.tone,
            grab: matches!(self.drag, Some(Drag::Split)),
            hot: self.hot,
        }
    }
}

unsafe fn register() {
    if REG.load(Ordering::SeqCst) {
        return;
    }
    let hinst = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
    let cls = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
        lpfnWndProc: Some(wndproc),
        hInstance: hinst,
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        lpszClassName: class_name(),
        ..Default::default()
    };
    if RegisterClassExW(&cls) != 0 {
        REG.store(true, Ordering::SeqCst);
    }
}

unsafe fn full_rect(host: HWND) -> RECT {
    if !host.0.is_null() {
        let mon = MonitorFromWindow(host, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            return mi.rcMonitor;
        }
    }
    RECT {
        left: 0,
        top: 0,
        right: GetSystemMetrics(SM_CXSCREEN),
        bottom: GetSystemMetrics(SM_CYSCREEN),
    }
}

unsafe fn close_window() {
    let h = ST.lock().unwrap().as_ref().map(|s| s.hwnd);
    if let Some(h) = h {
        let w = HWND(h as *mut c_void);
        if IsWindow(Some(w)).as_bool() {
            let _ = DestroyWindow(w);
        }
    }
    *ST.lock().unwrap() = None;
}

/// B 落地：拿暂存的 A 开一扇全屏窗，两张图在后台解码，好了发 WM_CMP_READY。
/// 没有 A 时返回 false，由宿主给一句提示。`tone` 是当前皮肤的主题色三支。
pub fn open(b: &str, tone: Tone) -> bool {
    let Some(a) = a_path() else {
        return false;
    };
    open_ab(&a, b, tone)
}

/// 直接报上 A、B 两张当场开一扇全屏对比窗（「对比图片AB」那条：选好两张
/// 一步到位）。开窗、解码、回帧与 [`open`] 同一套，只是 A 不经过暂存，
/// 暂存槽里的 A 也不动；暂存 A 的预解码碰巧同路就顺手接着用。
pub fn open_ab(a: &str, b: &str, tone: Tone) -> bool {
    unsafe {
        close_window();
        register();
        let r = full_rect(host());
        let hinst = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
        let title = wide("Xsee 图片对比");
        let owner = if host().0.is_null() { None } else { Some(host()) };
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name(),
            PCWSTR(title.as_ptr()),
            WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            owner,
            None,
            Some(hinst),
            None,
        ) else {
            return false;
        };
        let token = GEN.fetch_add(1, Ordering::SeqCst) + 1;
        *ST.lock().unwrap() = Some(State {
            hwnd: hwnd.0 as isize,
            token,
            a: None,
            b: None,
            a_path: a.to_string(),
            b_path: b.to_string(),
            split: 0.5,
            zoom: 1.0,
            pan: (0.0, 0.0),
            drag: None,
            err: None,
            tone,
            hot: false,
        });
        let cached = A_IMG
            .lock()
            .unwrap()
            .as_ref()
            .filter(|(p, _)| p == a)
            .map(|(_, v)| v.clone());
        let h = hwnd.0 as isize;
        let aa = a.to_string();
        let bb = b.to_string();
        std::thread::spawn(move || {
            job::init_com();
            let va = match cached {
                Some(v) => Ok(v),
                None => job::decode_view(&aa, CAP, CAP)
                    .map(Arc::new)
                    .map_err(|e| e.to_string()),
            };
            let vb = job::decode_view(&bb, CAP, CAP)
                .map(Arc::new)
                .map_err(|e| e.to_string());
            let raw = Box::into_raw(Box::new((va, vb)));
            let w = HWND(h as *mut c_void);
            if !IsWindow(Some(w)).as_bool()
                || PostMessageW(
                    Some(w),
                    WM_CMP_READY,
                    WPARAM(token as usize),
                    LPARAM(raw as isize),
                )
                .is_err()
            {
                drop(Box::from_raw(raw));
            }
        });
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
    true
}

/// 滚轮按焦点投递：万一焦点落回主窗，宿主把这一下原样转过来，别去滚自己的格子。
pub fn wheel_here(wp: WPARAM, lp: LPARAM) -> bool {
    let h = ST.lock().unwrap().as_ref().map(|s| s.hwnd);
    let Some(h) = h else {
        return false;
    };
    let w = HWND(h as *mut c_void);
    unsafe {
        if !IsWindow(Some(w)).as_bool() {
            return false;
        }
        let _ = PostMessageW(Some(w), WM_MOUSEWHEEL, wp, lp);
    }
    true
}

fn xy(lp: LPARAM) -> (i32, i32) {
    let v = lp.0 as u32;
    ((v & 0xffff) as u16 as i16 as i32, (v >> 16) as u16 as i16 as i32)
}

unsafe fn client(hwnd: HWND) -> (i32, i32) {
    let mut r = RECT::default();
    let _ = GetClientRect(hwnd, &mut r);
    ((r.right - r.left).max(1), (r.bottom - r.top).max(1))
}

unsafe fn px_of(hwnd: HWND) -> i32 {
    ((16i32 * GetDpiForWindow(hwnd).max(96) as i32) / 96).max(12)
}

fn name_of(p: &str) -> String {
    p.rsplit(['\\', '/'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(p)
        .to_string()
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        WM_SIZE => {
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_CMP_READY => {
            let raw = lp.0 as *mut Payload;
            if !raw.is_null() {
                let (ra, rb) = *Box::from_raw(raw);
                // 上一扇的解码晚到了（HWND 可能被系统复用给新窗）：认号不认句柄。
                let live = ST.lock().unwrap().as_ref().map(|s| s.token) == Some(wp.0 as u64);
                if live {
                    let mut a = None;
                    let mut b = None;
                    let mut err = None;
                    match ra {
                        Ok(v) => a = Some(v),
                        Err(e) => err = Some(format!("图片 A 解不开：{e}")),
                    }
                    match rb {
                        Ok(v) => b = Some(v),
                        Err(e) => err = Some(format!("图片 B 解不开：{e}")),
                    }
                    if let Some(s) = ST.lock().unwrap().as_mut() {
                        s.a = a;
                        s.b = b;
                        s.err = err;
                    }
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            wheel(hwnd, wp, lp);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, _) = xy(lp);
            let (cw, _) = client(hwnd);
            let tol = px_of(hwnd) as f64;
            let mut grabbed = false;
            {
                let mut g = ST.lock().unwrap();
                if let Some(s) = g.as_mut() {
                    let sx = cw as f64 * s.split;
                    if (x as f64 - sx).abs() <= tol {
                        s.drag = Some(Drag::Split);
                        s.split = (x as f64 / cw as f64).clamp(0.02, 0.98);
                        grabbed = true;
                    }
                }
            }
            if grabbed {
                let _ = SetCapture(hwnd);
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_MBUTTONDOWN => {
            let (x, y) = xy(lp);
            let mut g = ST.lock().unwrap();
            if let Some(s) = g.as_mut() {
                s.drag = Some(Drag::Pan {
                    x,
                    y,
                    px: s.pan.0,
                    py: s.pan.1,
                });
            }
            drop(g);
            let _ = SetCapture(hwnd);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = xy(lp);
            let (cw, _) = client(hwnd);
            let mut changed = false;
            let mut track = false;
            let mut g = ST.lock().unwrap();
            if let Some(s) = g.as_mut() {
                match s.drag {
                    Some(Drag::Split) => {
                        s.split = (x as f64 / cw as f64).clamp(0.02, 0.98);
                        changed = true;
                    }
                    Some(Drag::Pan { x: x0, y: y0, px, py }) => {
                        s.pan = (px + (x - x0) as f64, py + (y - y0) as f64);
                        changed = true;
                    }
                    None => {
                        // 没在拖的时候只看指针离中线多远：够得着就把把手点亮
                        let hot =
                            (x as f64 - cw as f64 * s.split).abs() <= px_of(hwnd) as f64 * 1.5;
                        if hot != s.hot {
                            s.hot = hot;
                            changed = true;
                        }
                        track = hot;
                    }
                }
            }
            drop(g);
            if track {
                let mut t = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut t);
            }
            if changed {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let mut changed = false;
            if let Some(s) = ST.lock().unwrap().as_mut() {
                if s.hot {
                    s.hot = false;
                    changed = true;
                }
            }
            if changed {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_MBUTTONUP => {
            if let Some(s) = ST.lock().unwrap().as_mut() {
                s.drag = None;
            }
            let _ = ReleaseCapture();
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            if let Some(s) = ST.lock().unwrap().as_mut() {
                s.drag = None;
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            exit_to_b(hwnd);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wp.0 as u16 == VK_ESCAPE.0 {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if (lp.0 as u32) & 0xffff == HTCLIENT as u32 {
                let mut p = POINT::default();
                let _ = GetCursorPos(&mut p);
                let _ = ScreenToClient(hwnd, &mut p);
                let (cw, _) = client(hwnd);
                let split = (cw as f64 * ST.lock().unwrap().as_ref().map(|s| s.split).unwrap_or(0.5))
                    as i32;
                let id = if (p.x - split).abs() <= px_of(hwnd) {
                    IDC_SIZEWE
                } else {
                    IDC_ARROW
                };
                let _ = SetCursor(Some(LoadCursorW(None, id).unwrap_or_default()));
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_DESTROY => {
            *ST.lock().unwrap() = None;
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// 滚轮：两张共用一个 zoom，指针压着的那一点缩完还压着。
unsafe fn wheel(hwnd: HWND, wp: WPARAM, lp: LPARAM) {
    let d = ((wp.0 >> 16) as u16) as i16 as f64 / 120.0;
    let k = 1.15f64.powf(d.clamp(-6.0, 6.0));
    let mut p = POINT {
        x: (lp.0 as u32 & 0xffff) as u16 as i16 as i32,
        y: (lp.0 as u32 >> 16) as u16 as i16 as i32,
    };
    let _ = ScreenToClient(hwnd, &mut p);
    let (cw, ch) = client(hwnd);
    let mx = p.x as f64 - cw as f64 / 2.0;
    let my = p.y as f64 - ch as f64 / 2.0;
    let mut g = ST.lock().unwrap();
    if let Some(s) = g.as_mut() {
        let nz = (s.zoom * k).clamp(0.05, 40.0);
        let kk = nz / s.zoom;
        // screen = C + pan + p*scale；scale 乘 kk 时，pan' = pan*kk + (m-C)*(1-kk)
        s.pan = (
            s.pan.0 * kk + mx * (1.0 - kk),
            s.pan.1 * kk + my * (1.0 - kk),
        );
        s.zoom = nz;
    }
    drop(g);
    let _ = InvalidateRect(Some(hwnd), None, false);
}

/// 双击（或 Esc 之后由宿主处理）退出：先把 B 的路径借给宿主，让它退回 B 的文件夹。
unsafe fn exit_to_b(hwnd: HWND) {
    let b = ST.lock().unwrap().as_ref().map(|s| s.b_path.clone());
    // 先拆自己再叫宿主：这扇是宿主拥有的浮窗，活着的时候宿主抢不到前台。
    let _ = DestroyWindow(hwnd);
    if let Some(p) = b {
        let h = host();
        if !h.0.is_null() && IsWindow(Some(h)).as_bool() {
            let raw = Box::into_raw(Box::new(p));
            let _ = SendMessageW(
                h,
                WM_CMP_GOTO,
                Some(WPARAM(0)),
                Some(LPARAM(raw as isize)),
            );
            drop(Box::from_raw(raw));
        }
    }
}

unsafe fn fill(hdc: HDC, r: &RECT, c: COLORREF) {
    let br = CreateSolidBrush(c);
    let _ = FillRect(hdc, r, br);
    let _ = DeleteObject(HGDIOBJ(br.0));
}

fn dib_info(w: i32, h: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// 一张图铺进 [x0,x1) 那条竖带里：靠裁剪分左右，不裁源图、不改图的落点。
unsafe fn draw_one(
    hdc: HDC,
    v: &View,
    scale: f64,
    cx: f64,
    cy: f64,
    x0: i32,
    x1: i32,
    cw: i32,
    ch: i32,
) {
    if x1 <= x0 || v.w == 0 || v.h == 0 {
        return;
    }
    let nw = v.nw.max(1) as f64;
    let nh = v.nh.max(1) as f64;
    let dw = (nw * scale).round() as i32;
    let dh = (nh * scale).round() as i32;
    if dw <= 0 || dh <= 0 {
        return;
    }
    let dx = (cx - dw as f64 / 2.0).round() as i32;
    let dy = (cy - dh as f64 / 2.0).round() as i32;
    if dx >= cw || dy >= ch || dx + dw <= 0 || dy + dh <= 0 {
        return;
    }
    let keep = SaveDC(hdc);
    let _ = IntersectClipRect(hdc, x0, 0, x1, ch);
    let bmi = dib_info(v.w as i32, -(v.h as i32));
    let _ = SetStretchBltMode(hdc, HALFTONE);
    let mut org = POINT::default();
    let _ = SetBrushOrgEx(hdc, 0, 0, Some(&mut org));
    let _ = StretchDIBits(
        hdc,
        dx,
        dy,
        dw,
        dh,
        0,
        0,
        v.w as i32,
        v.h as i32,
        Some(v.px.as_ptr() as *const c_void),
        &bmi,
        DIB_RGB_COLORS,
        SRCCOPY,
    );
    let _ = RestoreDC(hdc, keep);
}

/// 把一块 premultiplied BGRA 贴到 `hdc` 的 (x, y)。
/// GDI 没有 alpha 笔刷，圆角、斜线要平滑只能走这一条：算好覆盖率→AlphaBlend。
unsafe fn blend(hdc: HDC, x: i32, y: i32, w: i32, h: i32, buf: &[u8]) {
    if w <= 0 || h <= 0 || buf.len() < (w * h * 4) as usize {
        return;
    }
    let bmi = dib_info(w, -h);
    let mut bits: *mut c_void = std::ptr::null_mut();
    let Ok(dib) = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
        return;
    };
    if bits.is_null() {
        let _ = DeleteObject(HGDIOBJ(dib.0));
        return;
    }
    std::ptr::copy_nonoverlapping(buf.as_ptr(), bits as *mut u8, (w * h * 4) as usize);
    let mem = CreateCompatibleDC(Some(hdc));
    let old = SelectObject(mem, HGDIOBJ(dib.0));
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let _ = AlphaBlend(hdc, x, y, w, h, mem, 0, 0, w, h, bf);
    let _ = SelectObject(mem, old);
    let _ = DeleteDC(mem);
    let _ = DeleteObject(HGDIOBJ(dib.0));
}

/// 药丸把手的 4× 覆盖率光栅化：胶囊形 + 1px 加深描边 + 两道压色握纹。
///
/// 每颗像素撒 16 个子样本，分别记「描边 / 握纹 / 填充」各占几份，最后按份数把
/// 三支颜色平均成一块 premultiplied BGRA —— 圆角那圈因此是半透明的，缩放看也顺。
fn grip_bgra(w: i32, h: i32, base: u32, deep: u32, on: u32, tick_w: i32, tick_gap: i32) -> Vec<u8> {
    const SS: i32 = 4;
    let mut buf = vec![0u8; (w * h * 4) as usize];
    if w <= 0 || h <= 0 {
        return buf;
    }
    let chan = |c: u32, s: u32| ((c >> (s * 8)) & 0xff) as f64;
    let (fb, fg, fr) = (chan(base, 0), chan(base, 1), chan(base, 2));
    let (eb, eg, er) = (chan(deep, 0), chan(deep, 1), chan(deep, 2));
    let (tb, tg, tr) = (chan(on, 0), chan(on, 1), chan(on, 2));
    let cx = w as f64 / 2.0;
    // 端半径取短边的一半：竖药丸两端就是两个半圆
    let r = (w as f64 / 2.0).min(h as f64 / 2.0);
    let c0 = r;
    let c1 = h as f64 - r;
    let tick_y0 = h as f64 / 2.0 - tick_gap as f64;
    let tick_y1 = h as f64 / 2.0 + tick_gap as f64;
    let half_tick = (tick_w as f64 / 2.0).max(0.5);
    let total = (SS * SS) as f64;
    for y in 0..h {
        for x in 0..w {
            let (mut nf, mut ne, mut nt) = (0u32, 0u32, 0u32);
            for sy in 0..SS {
                for sx in 0..SS {
                    let sx_f = x as f64 + (sx as f64 + 0.5) / SS as f64;
                    let sy_f = y as f64 + (sy as f64 + 0.5) / SS as f64;
                    let dx = (sx_f - cx).abs();
                    let d = if sy_f < c0 {
                        (dx * dx + (sy_f - c0).powi(2)).sqrt()
                    } else if sy_f > c1 {
                        (dx * dx + (sy_f - c1).powi(2)).sqrt()
                    } else {
                        dx
                    };
                    if d > r {
                        continue;
                    }
                    if d > r - 1.0 {
                        ne += 1;
                    } else if dx <= half_tick
                        && ((sy_f - tick_y0).abs() <= 0.5 || (sy_f - tick_y1).abs() <= 0.5)
                    {
                        nt += 1;
                    } else {
                        nf += 1;
                    }
                }
            }
            let n = (nf + ne + nt) as f64;
            if n <= 0.0 {
                continue;
            }
            let cover = n / total;
            let i = ((y * w + x) * 4) as usize;
            // premultiplied：三支按份数加权平均，再乘覆盖率
            buf[i] = (((nf as f64 * fb + ne as f64 * eb + nt as f64 * tb) / n) * cover) as u8;
            buf[i + 1] = (((nf as f64 * fg + ne as f64 * eg + nt as f64 * tg) / n) * cover) as u8;
            buf[i + 2] = (((nf as f64 * fr + ne as f64 * er + nt as f64 * tr) / n) * cover) as u8;
            buf[i + 3] = (cover * 255.0 + 0.5) as u8;
        }
    }
    buf
}

/// 中线 + 药丸把手（C 式）。
///
/// 线是 1px 主题色，底下垫 3px 暗槽——浅色照片上才立得住，暗的也不显脏。
/// 把手是一枚竖胶囊：实心主题色、1px 加深描边、两道压色握纹，主题色在整条线上
/// 就这一块，认得出来又不抢画面。胶囊的圆角与握纹全走 4× 覆盖率光栅化再贴回，
/// GDI 的硬边锯齿从根上没有；悬停涨一档、抓住再涨一档。
unsafe fn draw_split(
    hdc: HDC,
    x: i32,
    ch: i32,
    px: i32,
    a: &str,
    b: &str,
    t: Tone,
    hot: bool,
    grab: bool,
) {
    let u = (px / 16).max(1);
    let c0 = x - u / 2;
    let c1 = c0 + u;
    // 中线不再自带一条写死的暗影带：整窗底已经跟着皮肤走，深色皮肤上是深底、
    // 浅色皮肤上是浅底，再压一条固定暗带在浅底上会糊成一坨黑。
    fill(hdc, &RECT { left: c0, top: 0, right: c1, bottom: ch }, COLORREF(t.base));

    let cx = c0 + u / 2;
    let cy = ch / 2;
    // 9×38 打底；悬停高 14%、抓住高 28% 且宽一点，手里有反馈
    let grow = if grab { 1.28 } else if hot { 1.14 } else { 1.0 };
    let pw = ((px as f64 * 0.5625) * if grab { 1.2 } else { 1.0 }).round().max(3.0) as i32;
    let ph = ((px as f64 * 2.375) * grow).round().max(9.0) as i32;
    let tick_w = (px as f64 * 0.25).round().max(3.0) as i32;
    let tick_gap = (px as f64 * 0.3).round().max(3.0) as i32;
    let buf = grip_bgra(pw, ph, t.base, t.deep, t.on, tick_w, tick_gap);
    blend(hdc, cx - pw / 2, cy - ph / 2, pw, ph, &buf);

    // A / B 压到最小：11px 细体，字取皮肤主墨、1px 反底描影兜底，只在线的两侧露一下。
    // 描影用同一套皮肤的底（深色皮肤=近黑、浅色皮肤=近白），所以黑白皮肤上
    // 都是一圈"底色的外描边"，压在图片上也立得住。
    let font = fonts::ui((px * 11 / 16).max(11), false);
    let oldf = SelectObject(hdc, HGDIOBJ(font.0));
    SetBkMode(hdc, TRANSPARENT);
    let gapx = (px * 12 / 16).max(10);
    let half = (px * 2).max(16);
    for (s, left) in [(a, true), (b, false)] {
        let mut text: Vec<u16> = s.encode_utf16().collect();
        for pass in 0..2 {
            let (col, dx, dy) = if pass == 0 {
                (COLORREF(t.bg), 1, 1)
            } else {
                (COLORREF(t.dim), 0, 0)
            };
            SetTextColor(hdc, col);
            let (l, r) = if left {
                (cx - gapx - half, cx - gapx)
            } else {
                (cx + gapx, cx + gapx + half)
            };
            let mut box_ = RECT {
                left: l + dx,
                top: cy - px / 2 + dy,
                right: r + dx,
                bottom: cy + px / 2 + dy,
            };
            let flags = DT_SINGLELINE
                | DT_VCENTER
                | DT_NOPREFIX
                | if left { DT_RIGHT } else { DT_LEFT };
            let _ = DrawTextW(hdc, &mut text, &mut box_, flags);
        }
    }
    let _ = SelectObject(hdc, oldf);
    let _ = DeleteObject(HGDIOBJ(font.0));
}


/// 底部那一窄条：两张文件名 + 操作说明 + 当前倍率。
unsafe fn hint(hdc: HDC, cw: i32, ch: i32, px: i32, s: &Snap) {
    let h = (px * 2).max(24);
    let bar = RECT { left: 0, top: ch - h, right: cw, bottom: ch };
    // 底条跟皮肤走：深色皮肤是深面、浅色皮肤是浅面，字取主墨，两端自动有对比。
    fill(hdc, &bar, COLORREF(s.tone.bar));
    // 栏顶压一条主题色细线，跟中间那道分界线呼应
    let u = (px / 16).max(1);
    fill(
        hdc,
        &RECT { left: 0, top: bar.top, right: cw, bottom: bar.top + u },
        COLORREF(s.tone.base),
    );
    let line = if let Some(e) = s.err.as_deref() {
        e.to_string()
    } else if s.a.is_none() || s.b.is_none() {
        "正在解码两张图片…".to_string()
    } else {
        format!(
            "A  {}     ◀ 拖动中线 ▶     B  {}     滚轮 同步缩放 · 中键 同步平移 · 双击 退回 B 所在文件夹 · Esc 退出     {}%",
            name_of(&s.a_path),
            name_of(&s.b_path),
            (s.zoom * 100.0).round() as i32
        )
    };
    let mut r = RECT { left: px, top: bar.top, right: cw - px, bottom: ch };
    let font = fonts::ui(px, false);
    let oldf = SelectObject(hdc, HGDIOBJ(font.0));
    // 正常字 = 主墨，出错 = 主题色（皮肤里唯一一支"重音"，不再另配一支蓝）。
    SetTextColor(
        hdc,
        COLORREF(if s.err.is_some() { s.tone.base } else { s.tone.ink }),
    );
    SetBkMode(hdc, TRANSPARENT);
    let mut u: Vec<u16> = line.encode_utf16().collect();
    let _ = DrawTextW(hdc, &mut u, &mut r, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
    let _ = SelectObject(hdc, oldf);
    let _ = DeleteObject(HGDIOBJ(font.0));
}

unsafe fn frame(hdc: HDC, cw: i32, ch: i32, px: i32, s: &Snap) {
    fill(
        hdc,
        &RECT { left: 0, top: 0, right: cw, bottom: ch },
        COLORREF(s.tone.bg),
    );
    if let (Some(a), Some(b)) = (s.a.as_deref(), s.b.as_deref()) {
        let cx = cw as f64 / 2.0 + s.pan.0;
        let cy = ch as f64 / 2.0 + s.pan.1;
        let fa = (cw as f64 / a.nw.max(1) as f64).min(ch as f64 / a.nh.max(1) as f64);
        let fb = (cw as f64 / b.nw.max(1) as f64).min(ch as f64 / b.nh.max(1) as f64);
        let split = (cw as f64 * s.split).round() as i32;
        draw_one(hdc, a, fa * s.zoom, cx, cy, 0, split, cw, ch);
        draw_one(hdc, b, fb * s.zoom, cx, cy, split, cw, cw, ch);
        draw_split(hdc, split, ch, px, "A", "B", s.tone, s.hot, s.grab);
    }
    hint(hdc, cw, ch, px, s);
}

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let (cw, ch) = client(hwnd);
    let mem = CreateCompatibleDC(Some(hdc));
    let bmp = CreateCompatibleBitmap(hdc, cw, ch);
    let old = SelectObject(mem, HGDIOBJ(bmp.0));
    // 还没解码的那一瞬也要铺底色：状态在就按它那套皮肤，不在才用皮肤兜底。
    let (snap, bg) = {
        let st = ST.lock().unwrap();
        match st.as_ref() {
            Some(s) => (Some(s.snap()), s.tone.bg),
            None => (None, Tone::default().bg),
        }
    };
    let px = px_of(hwnd).max(12);
    if let Some(s) = snap {
        frame(mem, cw, ch, px, &s);
    } else {
        fill(
            mem,
            &RECT { left: 0, top: 0, right: cw, bottom: ch },
            COLORREF(bg),
        );
    }
    let _ = BitBlt(hdc, 0, 0, cw, ch, Some(mem), 0, 0, SRCCOPY);
    let _ = SelectObject(mem, old);
    let _ = DeleteObject(HGDIOBJ(bmp.0));
    let _ = DeleteDC(mem);
    let _ = EndPaint(hwnd, &ps);
}
