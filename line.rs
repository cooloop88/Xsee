#![allow(unsafe_op_in_unsafe_fn)]
//! 画布模式的那根线。画面照 macOS 的开源项目 tendedero（MIT，仅代码）搬，
//! 下面那些数字取自它的源码，不是估的：绳从左缘到右缘垂成一条抛物线，每张图是一枚
//! 小卡片用夹子夹在绳上，天生歪 -2.5°~+2.5°；挂上去先摆 16° 再晃回来；每 7~16 秒来
//! 一次风，每张再随机延后 0~0.35 秒、荡 1.6~3.4°。
//!
//! 出现和收回按光标位置自己判（它自己也是 1/30 秒问一次光标，不是等消息）：光标停在
//! 绑那块屏的顶边 10 像素里满 0.25 秒，整条滑下来；离开满 2 秒自己收回去。收回去的
//! 只有绳上这一排；卡片按住房外拖出这根线，就变成一扇只装它自己的悬浮图（`floatwin`），
//! 圆角、随意缩放旋转，那些不跟着线一起收。绳上被摘空了，这根线自己关掉。
//!
//! 这扇是横贯屏顶的一条分层窗口：绳和卡片之外的像素 alpha 全是 0，系统就判那一片点不着，
//! 所以它压不住底下的软件，鼠标照样碰得到屏幕最上沿那排东西。
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::ui::tokens::Tokens;
use crate::{Rgba, THUMB_TIER, appicon, glass, job, scan};
use windows::Win32::Foundation::{
    COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::Shell::{
    DragAcceptFiles, DragFinish, DragQueryFileW, DragQueryPoint, HDROP,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

const CLASS: &str = "XseeRefLine";
/// 某张的缩略图回来了（wparam = 编号）
const WM_READY: u32 = WM_APP + 33;
/// 计时器 id：问一次光标在哪儿，顺带推进摆动
const TMR: usize = 1;
const TICK_MS: u32 = 33;
/// 绳子上下各让出这么一条能接住拖放的范围（设计像素）：线显示的时候一直画着
const DOCK_HALF: f64 = 10.0;
/// 顶边停够这么久才把线放下来（防止路过屏幕顶就弹）
const REVEAL_DWELL: f64 = 0.25;
/// 指上去那张长到 1.035 倍、0.18 秒长到位（它 PeggedView 里就是这两个数）
const HOVER_SCALE: f64 = 1.035;
const HOVER_T: f64 = 0.18;
/// 离开这么久自己收回去（他 2026-11-03 定，比它自己的 0.5 秒宽）
const RETRACT_AWAY: f64 = 2.0;
/// 热区：那块屏顶边往下这 10 个物理像素、整条宽
const HOT_H: i32 = 10;

// —— 卡片尺寸，全是设计像素（96dpi），画的时候按这块屏的缩放折算 ——
const PHOTO_W: f64 = 150.0;
const PHOTO_H: f64 = 104.0;
const SPACING: f64 = PHOTO_W + 24.0;
const PANEL_EXTRA: f64 = 106.0;
const ROPE_TOP: f64 = 10.0;
/// 夹顶到卡片顶：夹子 26 高、和卡片重叠 12
const CARD_BELOW: f64 = 14.0;
const PIN_W: f64 = 9.0;
const PIN_H: f64 = 26.0;
const PIN_R: f64 = 3.5;
const SLOT_W: f64 = 5.0;
const SLOT_H: f64 = 1.4;
const SLOT_TOP: f64 = 8.5;
const MARGIN: f64 = 30.0;

const TILT_MAX: f64 = 2.5;
const LAND_SWING: f64 = 16.0;
const LAND_DROP: f64 = 46.0;
/// 落地那一摆：刚度 46、阻尼 2.6
const K_LAND: f64 = 46.0;
/// 落地那摆的阻尼。他 2026-11-03 定：从挂上到几乎不动 ≈ 3 秒（它自己是 2.6，要 5 秒）
const C_LAND: f64 = 4.5;
/// 微风那一下：刚度 38、阻尼 2.4
const K_SWAY: f64 = 38.0;
const C_SWAY: f64 = 2.4;
const GUST_MIN: f64 = 7.0;
const GUST_SPAN: f64 = 9.0;
const BREEZE_MIN: f64 = 1.6;
const BREEZE_SPAN: f64 = 1.8;
const BREEZE_LAG: f64 = 0.35;
/// 滑下来用的一段时间
const SLIDE: f64 = 0.22;
/// 落下那一截用的弹簧（SwiftUI 那档 response 0.42 / damping 0.72 的等价数字）
const K_DROP: f64 = 60.0;
const C_DROP: f64 = 12.0;
/// 按住房外拖出这么多像素才算把它摘下线
const PULL: i32 = 6;
/// 拖起来时那张压到多淡（它自己是 0.45）
const DRAG_FADE: f64 = 0.45;

/// 烘好的一张卡片：预乘 BGRA，以及它在绳上那一点在自己坐标里的位置。
/// 摘下来的悬浮图（`floatwin`）共用这一型和下面那套光栅原语，两边才不会长得不一样。
#[derive(Clone)]
pub(crate) struct Sprite {
    pub(crate) w: i32,
    pub(crate) h: i32,
    pub(crate) ax: f64,
    pub(crate) ay: f64,
    pub(crate) px: Vec<u32>,
}

struct Hang {
    id: usize,
    path: String,
    /// 缩略图（RGBA，走主界面那一档缓存）。没回来之前是空
    rgba: Option<Rgba>,
    /// 烘好的那张（连天生歪的那一点一起烘进去了，所以静止时每帧不用真旋转）
    spr: Option<Sprite>,
    tilt: f64,
    /// 摆动：角度、角速度、以及这一轮用哪一档弹簧
    swing: f64,
    v: f64,
    dv: f64,
    drop: f64,
    k: f64,
    c: f64,
    /// 排到的那阵风格还没落下来：还要等多久、荡多大
    lag: f64,
    amp: f64,
    waiting: bool,
    /// 指针压在这张上有多久了：0 = 没指着，1 = 指到底，中间是那 0.18 秒的过程
    hov: f64,
}

#[derive(Clone, Copy)]
struct Pal {
    rope: u32,
    rope_lo: u32,
}

struct Line {
    /// 尾巴是最新那张（挂在最右）
    items: Vec<Hang>,
    mon: RECT,
    rc: RECT,
    dpi: i32,
    /// 0 = 还收着，1 = 全下来
    reveal: f64,
    shown: bool,
    dwell: f64,
    away: f64,
    gust: f64,
    /// 外面正拖着文件过来这段时间：手离了顶边也别把线收回去，不然拖到一半线没了
    dock: bool,
    /// 正往屏顶以上滑回去：滑到头才真把窗子藏起来，不是当场消失
    going_up: bool,
    /// 按住某张卡片在拖：编号、按下点、当下点
    drag: Option<(usize, POINT, POINT)>,
    /// 手上那张的锚点（拖哪张就把它的 sprite 交给那一扇小窗，绳上只留空夹子）
    drag_ax: f64,
    drag_ay: f64,
    pal: Pal,
    buf_mem: isize,
    buf_bmp: isize,
    bits: isize,
    buf_w: i32,
    buf_h: i32,
}

fn st() -> &'static Mutex<Option<Line>> {
    static S: OnceLock<Mutex<Option<Line>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(None))
}

static WIN: AtomicIsize = AtomicIsize::new(0);
static REGISTERED: AtomicBool = AtomicBool::new(false);
static NEXT_ID: AtomicUsize = AtomicUsize::new(1);
/// 摆动的随机量自己摇一颗，不为这个再引一支库
static SEED: AtomicU64 = AtomicU64::new(0x243f_6a88_85a3_08d3);

fn rnd() -> f64 {
    let mut s = SEED.load(Ordering::Relaxed);
    s ^= s << 13;
    s ^= s >> 7;
    s ^= s << 17;
    SEED.store(s, Ordering::Relaxed);
    (s >> 11) as f64 / (1u64 << 53) as f64
}

fn hwnd_of() -> Option<HWND> {
    let h = WIN.load(Ordering::SeqCst);
    if h == 0 {
        return None;
    }
    let h = HWND(h as *mut core::ffi::c_void);
    unsafe { IsWindow(Some(h)).as_bool().then_some(h) }
}

/// 左栏那枚「画布」的点亮判据
pub fn is_on() -> bool {
    hwnd_of().is_some()
}

/// 开或关这根线。`pick` 只用来挑屏：在哪块屏上点的就挂在哪块屏的顶边。
pub fn toggle(pick: HWND) {
    if let Some(h) = hwnd_of() {
        unsafe {
            let _ = KillTimer(Some(h), TMR);
            let _ = DestroyWindow(h);
        }
        return;
    }
    let mon = unsafe { MonitorFromWindow(pick, MONITOR_DEFAULTTONEAREST) };
    open(mon);
}

/// 把这张挂上线。线还没开就先开一根 —— 和画布那扇同一口径。
/// 已经收回去的那根也在这里放出来：收回只是把窗口藏起来（窗口还在），
/// 光靠计时器问光标，得等他再把指针挪回屏幕顶边停 0.25 秒才看得见，那不算挂上。
pub fn hang(path: &str) -> bool {
    let p = path.to_string();
    let Some(h) = hwnd_of() else {
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        let mon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
        open(mon);
        return add(&p);
    };
    // 正亮着就别再 show 一次：那会把整条线弹回顶边重滑一遍
    let hidden = st()
        .lock()
        .map(|g| g.as_ref().is_some_and(|l| !l.shown))
        .unwrap_or(false);
    let added = add(&p);
    if hidden {
        show(h);
    }
    added
}

/// 主界面把文件拖出去的那段时间里调这一条：让收起的线先放下来，并且在这期间
/// 别因为它自己收回去。绳子那条能接拖放的范围平时就画着，不用为这次拖动重画一遍。
/// 拖的这批里没有图就什么都不做，返回假。
pub fn dock_on(paths: &[String]) -> bool {
    let Some(h) = hwnd_of() else { return false };
    if !paths.iter().any(|p| scan::is_image(p)) {
        return false;
    }
    let hidden = if let Ok(mut g) = st().lock() {
        match g.as_mut() {
            Some(l) => {
                l.dock = true;
                !l.shown
            }
            None => false,
        }
    } else {
        false
    };
    if hidden {
        show(h);
    }
    true
}

/// 拖完了（或取消了）：解除"别收回去"，从这一刻起离开顶边 2 秒就正常收回。
pub fn dock_off() {
    if let Ok(mut g) = st().lock() {
        if let Some(l) = g.as_mut() {
            l.dock = false;
        }
    }
}

fn pw(s: &str) -> &'static [u16] {
    Box::leak(
        s.encode_utf16()
            .chain([0])
            .collect::<Vec<u16>>()
            .into_boxed_slice(),
    )
}

fn pal_of(_dpi: i32) -> Pal {
    // 绳子那两道照它原值：主体白 0.55，下面一道黑 22% 投影。这两笔按覆盖率合成着画，
    // 所以 alpha 那一字节就是这道自己的不透明度，颜色不再预先乘过。
    // 不跟皮肤走，也就不必先造一份 `Theme` 出来。
    Pal {
        rope: gray8(0.55),
        rope_lo: 56 << 24,
    }
}

unsafe fn register() {
    if REGISTERED.load(Ordering::SeqCst) {
        return;
    }
    REGISTERED.store(true, Ordering::SeqCst);
    let hinst = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
    let (hicon, hicon_sm) = appicon::load();
    let cls = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(wndproc),
        hInstance: hinst,
        hIcon: hicon,
        hIconSm: hicon_sm,
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
        lpszClassName: PCWSTR(pw(CLASS).as_ptr()),
        ..Default::default()
    };
    if RegisterClassExW(&cls) == 0 {
        REGISTERED.store(false, Ordering::SeqCst);
    }
}

/// 面板多高（物理像素）：照片上限 + 106，和它同一式子
fn panel_h(dpi: i32) -> i32 {
    let k = dpi as f64 / 96.0;
    ((PHOTO_H + PANEL_EXTRA) * k).round() as i32
}

fn open(mon: HMONITOR) {
    let mut mi = MONITORINFO::default();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    unsafe {
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            mi.rcMonitor = RECT {
                left: 0,
                top: 0,
                right: 1280,
                bottom: 1024,
            };
        }
        register();
        let m = mi.rcMonitor;
        let w = m.right - m.left;
        let t: Vec<u16> = "画布模式".encode_utf16().chain([0]).collect();
        let hinst = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TOOLWINDOW,
            PCWSTR(pw(CLASS).as_ptr()),
            PCWSTR(t.as_ptr()),
            WS_POPUP,
            m.left,
            m.top,
            w,
            panel_h(96),
            None,
            None,
            Some(hinst),
            None,
        ) else {
            return;
        };
        let _ = DragAcceptFiles(hwnd, true);
        WIN.store(hwnd.0 as isize, Ordering::SeqCst);
        let dpi = GetDpiForWindow(hwnd).max(96) as i32;
        let h = panel_h(dpi);
        let _ = SetWindowPos(
            hwnd,
            None,
            m.left,
            m.top,
            w,
            h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        *st().lock().unwrap() = Some(Line {
            items: Vec::new(),
            mon: m,
            rc: RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            },
            dpi,
            reveal: 0.0,
            shown: false,
            dwell: 0.0,
            away: 0.0,
            gust: GUST_MIN + rnd() * GUST_SPAN,
            dock: false,
            going_up: false,
            drag: None,
            drag_ax: 0.0,
            drag_ay: 0.0,
            pal: pal_of(dpi),
            buf_mem: 0,
            buf_bmp: 0,
            bits: 0,
            buf_w: 0,
            buf_h: 0,
        });
        let _ = SetTimer(Some(hwnd), TMR, TICK_MS, None);
        // 刚点开当然要让线出来，不用他再去顶边停一下
        show(hwnd);
    }
}

/// 挂一张：挤不下的从最老那头掉下去，一次掉一张（和它一样）。
/// 回这一张是不是真挂上了 —— 绳上已经有它就不算，多选那一下要知道净加了几张。
fn add(path: &str) -> bool {
    let p = path.to_string();
    let id = {
        let mut g = st().lock().unwrap();
        let Some(l) = g.as_mut() else { return false };
        if l.items.iter().any(|i| i.path == p) {
            return false;
        }
        let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
        l.items.push(Hang {
            id,
            path: p.clone(),
            rgba: None,
            spr: None,
            tilt: (rnd() * 2.0 - 1.0) * TILT_MAX,
            swing: LAND_SWING,
            v: 0.0,
            dv: 0.0,
            drop: LAND_DROP,
            k: K_LAND,
            c: C_LAND,
            lag: 0.0,
            amp: 0.0,
            waiting: false,
            hov: 0.0,
        });
        let cap = capacity(l);
        while l.items.len() > cap {
            l.items.remove(0);
        }
        id
    };
    if let Some(h) = hwnd_of() {
        unsafe {
            let _ = PostMessageW(Some(h), WM_READY, WPARAM(id), LPARAM(0));
        }
    }
    job::spawn_decode(move || fetch(id, &p));
    true
}

/// 后台把这张的缩略图拿回来：先读主界面那一档缓存，命中就一次原图都不开
fn fetch(id: usize, path: &str) {
    job::init_com();
    let Ok(t) = job::make(path, THUMB_TIER.0, THUMB_TIER.1) else {
        return;
    };
    {
        let mut g = st().lock().unwrap();
        let Some(l) = g.as_mut() else { return };
        if let Some(it) = l.items.iter_mut().find(|i| i.id == id) {
            it.rgba = Some(t.img);
            it.spr = None;
        }
    }
    if let Some(h) = hwnd_of() {
        unsafe {
            let _ = PostMessageW(Some(h), WM_READY, WPARAM(id), LPARAM(0));
        }
    }
}

/// 能挂几张：整条屏宽摊得下几个夹位
fn capacity(l: &Line) -> usize {
    let k = l.dpi as f64 / 96.0;
    let w = (l.rc.right - l.rc.left) as f64 - 2.0 * MARGIN * k;
    ((w / (SPACING * k)).floor() as usize).saturating_add(1)
}

/// 第 rank 张（从最新那头数起）的夹子横坐标
fn anchor_at(k: f64, ww: f64, rank: usize) -> f64 {
    ww - MARGIN * k - (rank as f64) * SPACING * k - (PHOTO_W * k) / 2.0
}

/// 绳在横坐标 x 那一点垂到多高
fn rope_at(k: f64, ww: f64, x: f64) -> f64 {
    let sag = (30.0 * k).min(ww * 0.018);
    let t = if ww <= 0.0 {
        0.0
    } else {
        (x / ww).clamp(0.0, 1.0)
    };
    ROPE_TOP * k + 4.0 * sag * t * (1.0 - t)
}

fn show(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    if let Ok(mut g) = st().lock() {
        if let Some(l) = g.as_mut() {
            l.shown = true;
            l.reveal = 0.0;
            l.dwell = 0.0;
            l.away = 0.0;
            l.going_up = false;
        }
    }
    unsafe {
        push(hwnd);
    }
}

fn hide(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
        drag_end();
    }
    if let Ok(mut g) = st().lock() {
        if let Some(l) = g.as_mut() {
            l.shown = false;
            l.reveal = 0.0;
            l.away = 0.0;
            l.going_up = false;
            l.drag = None;
            for it in l.items.iter_mut() {
                it.hov = 0.0;
            }
        }
    }
}

/// 还在滑、还在摆、还在落、指上去那张还在长 —— 只要有一个没停，下一帧还得来
fn busy(l: &Line) -> bool {
    // 拖着那张在小窗里，这一条不用为它再来帧
    l.shown
        && (l.reveal < 1.0
            || l.items
                .iter()
                .any(|i| i.moving() || (i.hov > 0.0 && i.hov < 1.0)))
}

impl Hang {
    fn moving(&self) -> bool {
        self.waiting
            || self.swing.abs() > 0.02
            || self.v.abs() > 0.02
            || self.drop.abs() > 0.3
            || self.dv.abs() > 0.3
    }
}

/// 一轮计时：问一次光标，管出现和收回，再推进摆动
unsafe fn tick(hwnd: HWND) {
    let dt = (TICK_MS as f64) / 1000.0;
    enum Act {
        Show,
        Hide,
        Stay,
    }
    let (act, redraw) = {
        let mut g = match st().lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let Some(l) = g.as_mut() else {
            return;
        };
        let mut pt = POINT::default();
        let got = GetCursorPos(&mut pt).is_ok();
        let in_mon = got
            && pt.x >= l.mon.left
            && pt.x < l.mon.right
            && pt.y >= l.mon.top
            && pt.y < l.mon.bottom;
        let bottom = l.mon.top + (l.rc.bottom - l.rc.top);
        let mut act = Act::Stay;
        let mut redraw = false;
        if !l.shown {
            if !l.items.is_empty() && in_mon && pt.y < l.mon.top + HOT_H {
                l.dwell += dt;
                if l.dwell >= REVEAL_DWELL {
                    l.dwell = 0.0;
                    act = Act::Show;
                }
            } else {
                l.dwell = 0.0;
            }
        } else {
            let in_zone = in_mon && pt.y <= bottom;
            // 手上拖着卡片、或者外面正拖着文件往这儿来：都别收回去
            let dragging = l.drag.is_some() || l.dock;
            if in_zone || dragging {
                l.away = 0.0;
                // 已经在往上滑、手又回来了：接着往下放，别在半道把窗子藏了
                l.going_up = false;
            } else {
                l.away += dt;
                if l.away >= RETRACT_AWAY {
                    l.going_up = true;
                }
            }
            if l.going_up {
                // 收回也走放下来那条路滑上去，滑到顶才真把窗子藏起来。它用 easeIn
                // 0.22 秒（slide 里那道三次曲线），不是当场消失（他 2026-11-03 报的）。
                l.reveal = (l.reveal - dt / SLIDE).max(0.0);
                if l.reveal <= 0.0 {
                    act = Act::Hide;
                } else {
                    redraw = true;
                }
            } else {
                // 风：到点给每张排一个随机延后和幅度；正拖着东西时不来风（和它一样）
                l.gust -= dt;
                if l.gust <= 0.0 && !l.items.is_empty() && !dragging {
                    l.gust = GUST_MIN + rnd() * GUST_SPAN;
                    for it in l.items.iter_mut() {
                        it.waiting = true;
                        it.lag = rnd() * BREEZE_LAG;
                        it.amp = BREEZE_MIN + rnd() * BREEZE_SPAN;
                    }
                }
                // 弹簧积分 a = -k·x - c·v。风那一下按给初速的方式踢进去，
                // 踢到峰值正好是它写的那个幅度（v0 = amp·√k）。
                for it in l.items.iter_mut() {
                    if it.waiting {
                        it.lag -= dt;
                        if it.lag <= 0.0 {
                            it.waiting = false;
                            it.k = K_SWAY;
                            it.c = C_SWAY;
                            it.v += it.amp * it.k.sqrt();
                        }
                    }
                    if it.swing.abs() > 0.004 || it.v.abs() > 0.004 {
                        it.v += (-it.k * it.swing - it.c * it.v) * dt;
                        it.swing += it.v * dt;
                    } else {
                        it.swing = 0.0;
                        it.v = 0.0;
                    }
                    if it.drop.abs() > 0.2 || it.dv.abs() > 0.2 {
                        it.dv += (-K_DROP * it.drop - C_DROP * it.dv) * dt;
                        it.drop += it.dv * dt;
                    } else {
                        it.drop = 0.0;
                        it.dv = 0.0;
                    }
                }
                if l.reveal < 1.0 {
                    l.reveal = (l.reveal + dt / SLIDE).min(1.0);
                }
                // 指上去那张长到 1.035 倍、0.18 秒长到位，移开就缩回去。压在谁身上
                // 按烘好的包围盒算，和按住拖走用的是同一块范围。
                let hit = card_at(l, pt.x - l.mon.left, pt.y - l.mon.top)
                    .filter(|_| got)
                    .and_then(|i| l.items.get(i))
                    .map(|h| h.id);
                let step = dt / HOVER_T;
                for it in l.items.iter_mut() {
                    if hit == Some(it.id) {
                        it.hov = (it.hov + step).min(1.0);
                    } else {
                        it.hov = (it.hov - step).max(0.0);
                    }
                }
                redraw = busy(l);
            }
        }
        (act, redraw)
    };
    match act {
        Act::Show => show(hwnd),
        Act::Hide => hide(hwnd),
        Act::Stay => {
            if redraw {
                push(hwnd);
            }
        }
    }
}

/// 卡片本体多大：按 150×104 那一档量，只缩不放（缩略图本来就比格子小，放大它是把缓存糊开）。
/// 绳上烘一张和摘下来那一刻的摆位共用这一条，两边尺寸才对得上。
fn photo_box(k: f64, rgba: &Rgba) -> (i32, i32) {
    let (tw, th) = (rgba.w as i32, rgba.h as i32);
    if tw < 1 || th < 1 {
        return (0, 0);
    }
    let max_w = (PHOTO_W * k).round() as i32;
    let max_h = (PHOTO_H * k).round() as i32;
    let s = ((max_w as f64 / tw as f64).min(max_h as f64 / th as f64)).min(1.0);
    (
        ((tw as f64 * s).round() as i32).max(1),
        ((th as f64 * s).round() as i32).max(1),
    )
}

/// 烘一张：缩略图缩到档内 → 圆角 → 灰边 → 夹子 → 连歪挂一起烘进去
unsafe fn bake(k: f64, _pal: &Pal, rgba: &Rgba, tilt: f64) -> Option<Sprite> {
    let (pw, ph) = photo_box(k, rgba);
    if pw < 2 || ph < 2 {
        return None;
    }
    let flat = card_flat(rgba, pw, ph, k)?;

    let pad = (2.0 * k).round() as i32;
    let pinw = (PIN_W * k).round().max(3.0) as i32;
    let pinh = (PIN_H * k).round().max(6.0) as i32;
    let below = (CARD_BELOW * k).round() as i32;
    let sw = pw.max(pinw) + pad * 2;
    let sh = below + ph + pad * 2;
    let mut px = vec![0u32; (sw as usize) * (sh as usize)];
    let p = px.as_mut_ptr();
    let card = RECT {
        left: (sw - pw) / 2,
        top: below + pad,
        right: (sw + pw) / 2,
        bottom: below + pad + ph,
    };
    for y in 0..ph {
        let row = (card.top + y) as usize * sw as usize + card.left as usize;
        let s = &flat[(y as usize * pw as usize)..(y as usize * pw as usize + pw as usize)];
        std::ptr::copy_nonoverlapping(s.as_ptr(), p.add(row), pw as usize);
    }
    // 夹子：9×26 的圆角药丸，横向四段金属渐变，中间一道穿绳的槽
    let pin = RECT {
        left: (sw - pinw) / 2,
        top: pad,
        right: (sw + pinw) / 2,
        bottom: pad + pinh,
    };
    let ramp = [0.70f64, 0.93, 0.82, 0.62];
    for x in pin.left..pin.right {
        let t = (x - pin.left) as f64 / ((pin.right - pin.left).max(1)) as f64;
        let col = gray8(ramp_at(&ramp, t));
        for y in pin.top..pin.bottom {
            let cov = rr_cov(
                (x - pin.left) as f64,
                (y - pin.top) as f64,
                pinw as f64,
                pinh as f64,
                (PIN_R * k).max(1.0),
            );
            put_cov(p, sw, sh, x, y, col, cov);
        }
    }
    let slotw = ((SLOT_W * k).round() as i32).min(pinw - 1).max(1);
    let sloth = ((SLOT_H * k).round().max(1.0) as i32).max(1);
    let sloty = pad + (SLOT_TOP * k).round() as i32;
    for y in sloty..(sloty + sloth).min(pin.bottom) {
        for x in (pin.left + (pinw - slotw) / 2)..(pin.left + (pinw + slotw) / 2) {
            put_cov(p, sw, sh, x, y, gray8(0.0), 0.32);
        }
    }
    Some(rotate(
        Sprite {
            w: sw,
            h: sh,
            ax: (sw as f64) / 2.0,
            ay: pad as f64 + (PIN_R * k).max(1.0),
            px,
        },
        tilt,
    ))
}

/// 卡片本体：把这张缩到 `pw`×`ph`，倒圆角、上亮下暗一圈灰边，回来的是一块紧包卡片的
/// 预乘 BGRA。绳上那张和摘下来的悬浮图（`floatwin`）共用这一条，圆角和边才不会长成两种。
pub(crate) unsafe fn card_flat(rgba: &Rgba, pw: i32, ph: i32, k: f64) -> Option<Vec<u32>> {
    let (tw, th) = (rgba.w as i32, rgba.h as i32);
    if tw < 1 || th < 1 || pw < 2 || ph < 2 {
        return None;
    }
    // RGBA 换成 GDI 直接能贴的 BGRA
    let mut src = vec![0u8; (tw as usize) * (th as usize) * 4];
    for (d, sp) in src.chunks_exact_mut(4).zip(rgba.px.chunks_exact(4)) {
        d[0] = sp[2];
        d[1] = sp[1];
        d[2] = sp[0];
        d[3] = 255;
    }
    let screen = GetDC(None);
    let Some((sbmp, sbits)) = dib(screen, tw, th) else {
        let _ = ReleaseDC(None, screen);
        return None;
    };
    std::ptr::copy_nonoverlapping(src.as_ptr(), sbits as *mut u8, src.len());
    let Some((dbmp, dbits)) = dib(screen, pw, ph) else {
        let _ = DeleteObject(HGDIOBJ(sbmp.0));
        let _ = ReleaseDC(None, screen);
        return None;
    };
    let sm = CreateCompatibleDC(Some(screen));
    let dm = CreateCompatibleDC(Some(screen));
    let keep_s = SelectObject(sm, HGDIOBJ(sbmp.0));
    let keep_d = SelectObject(dm, HGDIOBJ(dbmp.0));
    let _ = SetStretchBltMode(dm, HALFTONE);
    let _ = StretchBlt(dm, 0, 0, pw, ph, Some(sm), 0, 0, tw, th, SRCCOPY);
    let _ = GdiFlush();
    // 先把像素读走再删位图：节 DIB 的那块内存是跟着位图对象一起还的，
    // 删完再读就是踩已释放的地盘（这里原先直接段错误）。
    let mut out =
        std::slice::from_raw_parts(dbits as *const u32, (pw as usize) * (ph as usize)).to_vec();
    let _ = SelectObject(sm, keep_s);
    let _ = SelectObject(dm, keep_d);
    let _ = DeleteDC(sm);
    let _ = DeleteDC(dm);
    let _ = DeleteObject(HGDIOBJ(sbmp.0));
    let _ = DeleteObject(HGDIOBJ(dbmp.0));
    let _ = ReleaseDC(None, screen);
    // GDI 那一路写出来的 alpha 是 0，先钉回不透，再按圆角把边上的衰减乘下去
    let p = out.as_mut_ptr();
    let card = RECT {
        left: 0,
        top: 0,
        right: pw,
        bottom: ph,
    };
    opaque(p, pw, ph, &card);
    let rad = Tokens::new(k).radius(ph);
    cut(p, pw, ph, &card, rad);
    // 边框那一圈照它的玻璃边：上面亮、下面暗，不再是同一支灰抹一圈
    ring(p, pw, ph, &card, rad, gray8(0.66), gray8(0.30));
    Some(out)
}

fn ramp_at(r: &[f64; 4], t: f64) -> f64 {
    let pts = [0.0f64, 0.35, 0.65, 1.0];
    let t = t.clamp(0.0, 1.0);
    for i in 0..3 {
        if t <= pts[i + 1] {
            let f = (t - pts[i]) / (pts[i + 1] - pts[i]);
            return r[i] * (1.0 - f) + r[i + 1] * f;
        }
    }
    r[3]
}

pub(crate) fn gray8(g: f64) -> u32 {
    let v = ((g * 255.0).round() as u32).clamp(0, 255);
    (0xff << 24) | (v << 16) | (v << 8) | v
}

/// 一块 32 位节 DIB：位图对象一起还回来，调用方负责删
pub(crate) unsafe fn dib(screen: HDC, w: i32, h: i32) -> Option<(HBITMAP, *mut core::ffi::c_void)> {
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            // 负数 = 顶朝下，行序和我们的坐标一行对一行
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let Ok(bmp) = CreateDIBSection(Some(screen), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
        return None;
    };
    if bits.is_null() {
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        return None;
    }
    Some((bmp, bits))
}

/// 绕锚点把整张烘一遍：歪挂是固定的，烘进去之后静止时每帧只是正着叠一次
pub(crate) fn rotate(src: Sprite, deg: f64) -> Sprite {
    if deg.abs() < 0.001 {
        return src;
    }
    let (minx, miny, maxx, maxy) = bounds(&src, 0.0, 0.0, deg, 1.0);
    let w = (maxx - minx).ceil().max(1.0) as i32;
    let h = (maxy - miny).ceil().max(1.0) as i32;
    let mut px = vec![0u32; (w as usize) * (h as usize)];
    unsafe {
        blit(px.as_mut_ptr(), w, h, &src, -minx, -miny, deg, 1.0, 1.0);
    }
    Sprite {
        w,
        h,
        // 锚点转完之后落在 dest 的原点，换成新图自己的坐标就是 -minx/-miny。
        // 之前写成 src.ax - minx，等于把锚点推到图的右边缘：绳上每张都往左偏半个卡宽，
        // 夹子看着就压在卡片右边上了。
        ax: -minx,
        ay: -miny,
        px,
    }
}

/// 一张 sprite 绕它的锚点转 `deg`、按 `sc` 放大之后、锚点摆在 (px,py) 时占的那块范围
pub(crate) fn bounds(sp: &Sprite, px: f64, py: f64, deg: f64, sc: f64) -> (f64, f64, f64, f64) {
    let (s, c) = deg.to_radians().sin_cos();
    let corners = [
        (0.0f64, 0.0f64),
        (sp.w as f64, 0.0),
        (0.0, sp.h as f64),
        (sp.w as f64, sp.h as f64),
    ];
    let (mut minx, mut miny, mut maxx, mut maxy) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for (x, y) in corners {
        let (dx, dy) = ((x - sp.ax) * sc, (y - sp.ay) * sc);
        let nx = c * dx - s * dy + px;
        let ny = s * dx + c * dy + py;
        minx = minx.min(nx);
        miny = miny.min(ny);
        maxx = maxx.max(nx);
        maxy = maxy.max(ny);
    }
    (minx, miny, maxx, maxy)
}

/// 把一张 sprite 绕锚点转 `deg`、按 `sc` 放大叠到目标面上：预乘 + 双线性。
/// 放大是绕锚点放大的，夹子那一点不动，卡片往下长——和它 anchor: .top 一个效果
unsafe fn blit(
    dst: *mut u32,
    dw: i32,
    dh: i32,
    sp: &Sprite,
    px: f64,
    py: f64,
    deg: f64,
    fade: f64,
    sc: f64,
) {
    if dst.is_null() || sp.px.is_empty() {
        return;
    }
    let (minx, miny, maxx, maxy) = bounds(sp, px, py, deg, sc);
    let (s, c) = deg.to_radians().sin_cos();
    let (x0, y0) = (minx.floor().max(0.0) as i32, miny.floor().max(0.0) as i32);
    let (x1, y1) = (
        maxx.ceil().min(dw as f64) as i32,
        maxy.ceil().min(dh as f64) as i32,
    );
    let fa = (fade * 255.0).round() as u32;
    for y in y0..y1 {
        for x in x0..x1 {
            let dx = x as f64 + 0.5 - px;
            let dy = y as f64 + 0.5 - py;
            // 逆旋转回到 sprite 自己那一边
            let ux = (c * dx + s * dy) / sc + sp.ax;
            let uy = (-s * dx + c * dy) / sc + sp.ay;
            if ux < 0.0 || uy < 0.0 || ux > sp.w as f64 || uy > sp.h as f64 {
                continue;
            }
            let fx = (ux - 0.5).max(0.0).floor() as i32;
            let fy = (uy - 0.5).max(0.0).floor() as i32;
            let x2 = (fx + 1).min(sp.w - 1);
            let y2 = (fy + 1).min(sp.h - 1);
            let (tx, ty) = (
                (ux - 0.5 - fx as f64).clamp(0.0, 1.0),
                (uy - 0.5 - fy as f64).clamp(0.0, 1.0),
            );
            let at = |cx: i32, cy: i32| sp.px[(cy as usize * sp.w as usize + cx as usize) as usize];
            let (a, b, d, e) = (at(fx, fy), at(x2, fy), at(fx, y2), at(x2, y2));
            let mut src = 0u32;
            for m in [0u32, 8, 16, 24] {
                let q = |v: u32| ((v >> m) & 0xff) as f64;
                let v = (1.0 - tx) * (1.0 - ty) * q(a)
                    + tx * (1.0 - ty) * q(b)
                    + (1.0 - tx) * ty * q(d)
                    + tx * ty * q(e);
                src |= ((v.round() as u32) & 0xff) << m;
            }
            let sa = ((src >> 24) & 0xff) * fa / 255;
            if sa == 0 {
                continue;
            }
            let i = (y as usize) * (dw as usize) + x as usize;
            let d = *dst.add(i);
            let da = (d >> 24) & 0xff;
            let n = 255 - sa;
            let oa = (sa + da * n / 255).min(255);
            // 源本来就是预乘的：按 fade 压一遍，再加上 dst·(1-源alpha)。
            // 之前把整个和又除了 255，等于把源像素除了 255 —— 卡片和夹子全被
            // 压成不透明的黑，只有直接写像素的绳子还留着颜色。
            let r = (((src >> 16) & 0xff) * fa / 255 + ((d >> 16) & 0xff) * n / 255).min(255);
            let g = (((src >> 8) & 0xff) * fa / 255 + ((d >> 8) & 0xff) * n / 255).min(255);
            let bb = ((src & 0xff) * fa / 255 + (d & 0xff) * n / 255).min(255);
            *dst.add(i) = (oa << 24) | (r << 16) | (g << 8) | bb;
        }
    }
}

// —— 手上那一张：只装它自己的一扇小窗。挪动只是挪窗，一面都不重画。——
const DCLASS: &str = "XseeRefDrag";
static DWIN: AtomicIsize = AtomicIsize::new(0);
static DREGISTERED: AtomicBool = AtomicBool::new(false);

fn dwin() -> Option<HWND> {
    let h = DWIN.load(Ordering::SeqCst);
    if h == 0 {
        return None;
    }
    let h = HWND(h as *mut core::ffi::c_void);
    unsafe { IsWindow(Some(h)).as_bool().then_some(h) }
}

unsafe fn drag_register() {
    if DREGISTERED.load(Ordering::SeqCst) {
        return;
    }
    DREGISTERED.store(true, Ordering::SeqCst);
    let hinst = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
    let (hicon, hicon_sm) = appicon::load();
    let cls = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(drag_proc),
        hInstance: hinst,
        hIcon: hicon,
        hIconSm: hicon_sm,
        hCursor: LoadCursorW(None, IDC_SIZEALL).unwrap_or_default(),
        lpszClassName: PCWSTR(pw(DCLASS).as_ptr()),
        ..Default::default()
    };
    if RegisterClassExW(&cls) == 0 {
        DREGISTERED.store(false, Ordering::SeqCst);
    }
}

/// 每次按下重开一扇（各张大小不一，省掉一块跟着尺寸换来换去的面）
unsafe fn drag_present(sp: &Sprite, fade: f64, x: i32, y: i32) {
    drag_register();
    if let Some(h) = dwin() {
        let _ = DestroyWindow(h);
    }
    DWIN.store(0, Ordering::SeqCst);
    let hinst = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
    let Ok(hwnd) = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TOOLWINDOW,
        PCWSTR(pw(DCLASS).as_ptr()),
        PCWSTR(pw("").as_ptr()),
        WS_POPUP,
        x,
        y,
        sp.w,
        sp.h,
        None,
        None,
        Some(hinst),
        None,
    ) else {
        return;
    };
    let screen = GetDC(None);
    let Some((bmp, bits)) = dib(screen, sp.w, sp.h) else {
        let _ = ReleaseDC(None, screen);
        let _ = DestroyWindow(hwnd);
        return;
    };
    let d = bits as *mut u32;
    for (i, &s) in sp
        .px
        .iter()
        .enumerate()
        .take((sp.w as usize) * (sp.h as usize))
    {
        *d.add(i) = scale_px(s, fade);
    }
    let mem = CreateCompatibleDC(Some(screen));
    let _ = SelectObject(mem, HGDIOBJ(bmp.0));
    let size = SIZE { cx: sp.w, cy: sp.h };
    let pos = POINT { x, y };
    let src = POINT { x: 0, y: 0 };
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let ok = UpdateLayeredWindow(
        hwnd,
        Some(screen),
        Some(&pos),
        Some(&size),
        Some(mem),
        Some(&src),
        COLORREF(0),
        Some(&bf),
        ULW_ALPHA,
    );
    let _ = DeleteDC(mem);
    let _ = DeleteObject(HGDIOBJ(bmp.0));
    let _ = ReleaseDC(None, screen);
    if ok.is_ok() {
        DWIN.store(hwnd.0 as isize, Ordering::SeqCst);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    } else {
        let _ = DestroyWindow(hwnd);
    }
}

/// 预乘像素整体压淡一档
fn scale_px(p: u32, fade: f64) -> u32 {
    if fade >= 0.999 {
        return p;
    }
    let m = |v: u32| ((v as f64 * fade).round() as u32).min(255);
    (m((p >> 24) & 0xff) << 24)
        | (m((p >> 16) & 0xff) << 16)
        | (m((p >> 8) & 0xff) << 8)
        | m(p & 0xff)
}

unsafe fn drag_move(x: i32, y: i32) {
    if let Some(h) = dwin() {
        let _ = SetWindowPos(
            h,
            None,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

unsafe fn drag_end() {
    if let Some(h) = dwin() {
        let _ = DestroyWindow(h);
    }
    DWIN.store(0, Ordering::SeqCst);
}

unsafe extern "system" fn drag_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_DESTROY => {
            if DWIN.load(Ordering::SeqCst) == hwnd.0 as isize {
                DWIN.store(0, Ordering::SeqCst);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// 整面重来：绳、夹子、卡片。别处一律 alpha 0，所以顶边这一条压不住底下的软件。
unsafe fn push(hwnd: HWND) {
    let mut g = match st().lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    let Some(l) = g.as_mut() else { return };
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let (w, h) = (rc.right, rc.bottom);
    if w <= 0 || h <= 0 {
        return;
    }
    l.rc = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    };
    if !ensure_surf(l, w, h) {
        return;
    }
    let px = l.bits as *mut u32;
    if px.is_null() {
        return;
    }
    let n = (w as usize) * (h as usize);
    let surf = std::slice::from_raw_parts_mut(px, n);
    for v in surf.iter_mut() {
        *v = 0;
    }

    let k = l.dpi as f64 / 96.0;
    let pal = l.pal;
    let ww = (l.rc.right - l.rc.left) as f64;
    // 还没滑到位：绳和卡片一起还在屏顶以上藏着
    let off = slide(l);
    // 绳子上下各让出一条能接住拖放的范围（alpha 26/255，几乎看不出来）。线在显示
    // 的时候一直留着这条：从资源管理器往外拖也得有个落点，不能只赌那 3 像素的绳体。
    // 以前是整块面板一起点亮，把主界面最上面那几行格子也盖住了——想往文件夹里拖文件，
    // 反被这根线接走（他 2026-11-03 报的）。
    // 卡片本身是不透明的，本来就点得着，不用在这条里再算一遍。
    {
        let tint = (26u32 << 24) | (26 << 16) | (26 << 8) | 26;
        let half = (DOCK_HALF * k).round() as i32;
        for x in 0..w {
            let yi = (rope_at(k, ww, x as f64) + off).round() as i32;
            for y in (yi - half)..(yi + half + 1) {
                if y < 0 || y >= h {
                    continue;
                }
                surf[y as usize * w as usize + x as usize] = tint;
            }
        }
    }
    // 绳：两道按覆盖率叠着画。整条是个缓弯，硬写两排像素就是一道道台阶（他
    // 2026-11-03 报的锯齿）。粗细和偏移照它源码那三笔里的两笔：投影黑 0.22 宽 1.4
    // 往下 1.2 再 blur 1.2，主体白 0.55 宽 1.2。它还有第三笔白 0.45 宽 0.4 的高光，
    // 贴在绳体上沿，在他这块深背景上看着就是白线外面一圈浅色虚影，他 2026-11-03
    // 让去掉，所以只画两道。
    {
        let blur = 1.2 * k;
        // 那道 blur 用五个采样近似：把窄条分别挪 -2σ…2σ 各盖一次，按高斯权重合起来
        const TAPS: [(f64, f64); 5] = [
            (0.06, -2.0),
            (0.24, -1.0),
            (0.4, 0.0),
            (0.24, 1.0),
            (0.06, 2.0),
        ];
        for x in 0..w {
            let yc = rope_at(k, ww, x as f64) + off;
            let y0 = (yc - 4.0 * k).floor() as i32;
            let y1 = (yc + 5.0 * k).ceil() as i32;
            for y in y0..y1 {
                if y < 0 || y >= h {
                    continue;
                }
                let fy = y as f64;
                // 顺序照它：先投影、再绳体
                let mut sh = 0.0;
                for (wt, o) in TAPS {
                    sh += wt * band_cov(fy, yc + 1.2 * k + o * blur, (1.4 * k) / 2.0);
                }
                stroke(px, w, h, x, y, pal.rope_lo, sh);
                stroke(px, w, h, x, y, pal.rope, band_cov(fy, yc, (1.2 * k) / 2.0));
            }
        }
    }
    let drag = l.drag;
    let n = l.items.len();
    for (i, it) in l.items.iter_mut().enumerate() {
        if it.spr.is_none() {
            let fresh = it.rgba.as_ref().and_then(|rg| bake(k, &pal, rg, it.tilt));
            match fresh {
                Some(sp) => it.spr = Some(sp),
                None => continue,
            }
        }
        let Some(sp) = it.spr.as_ref() else { continue };
        if drag.map(|d| d.0) == Some(it.id) {
            // 手上那张画在那一扇小窗里，绳上留一枚空夹子等它回来
            continue;
        }
        let ax = anchor_at(k, ww, n - 1 - i);
        let ay = rope_at(k, ww, ax) + off + it.drop;
        // 指针压在上的那张长到 1.035 倍，绕夹子那一点长，所以卡片是往下鼓出来的
        let sc = 1.0 + (HOVER_SCALE - 1.0) * it.hov;
        blit(px, w, h, sp, ax, ay, it.swing, 1.0, sc);
    }
    let _ = GdiFlush();
    let mut org = POINT { x: 0, y: 0 };
    let _ = ClientToScreen(hwnd, &mut org);
    let screen = GetDC(Some(hwnd));
    let size = SIZE { cx: w, cy: h };
    let pos = POINT { x: org.x, y: org.y };
    let srcp = POINT { x: 0, y: 0 };
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let _ = UpdateLayeredWindow(
        hwnd,
        Some(screen),
        Some(&pos),
        Some(&size),
        Some(HDC(l.buf_mem as *mut core::ffi::c_void)),
        Some(&srcp),
        COLORREF(0),
        Some(&bf),
        ULW_ALPHA,
    );
    let _ = ReleaseDC(Some(hwnd), screen);
}

unsafe fn ensure_surf(l: &mut Line, w: i32, h: i32) -> bool {
    if l.buf_mem != 0 && l.buf_bmp != 0 && l.bits != 0 && l.buf_w == w && l.buf_h == h {
        return true;
    }
    free_surf(l);
    let screen = GetDC(None);
    let Some((bmp, bits)) = dib(screen, w, h) else {
        let _ = ReleaseDC(None, screen);
        return false;
    };
    let mem = CreateCompatibleDC(Some(screen));
    let _ = ReleaseDC(None, screen);
    if mem.0.is_null() {
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        return false;
    }
    let _ = SelectObject(mem, HGDIOBJ(bmp.0));
    l.buf_mem = mem.0 as isize;
    l.buf_bmp = bmp.0 as isize;
    l.bits = bits as isize;
    l.buf_w = w;
    l.buf_h = h;
    true
}

unsafe fn free_surf(l: &mut Line) {
    if l.buf_mem != 0 {
        let _ = DeleteDC(HDC(l.buf_mem as *mut core::ffi::c_void));
        l.buf_mem = 0;
    }
    if l.buf_bmp != 0 {
        let _ = DeleteObject(HGDIOBJ(l.buf_bmp as *mut core::ffi::c_void));
        l.buf_bmp = 0;
    }
    l.bits = 0;
    l.buf_w = 0;
    l.buf_h = 0;
}

// —— 逐像素那几件，画法与 `refwin` 同一口径（预乘 BGRA）——
unsafe fn opaque(px: *mut u32, w: i32, h: i32, r: &RECT) {
    for y in r.top.max(0)..r.bottom.min(h) {
        let p = px.add(y as usize * w as usize + r.left.max(0) as usize);
        let row = (r.right.min(w) - r.left.max(0)) as usize;
        for i in 0..row {
            *p.add(i) |= 0xFF00_0000;
        }
    }
}

fn rr_cov(x: f64, y: f64, w: f64, h: f64, rad: f64) -> f64 {
    glass::rr_cov(x, y, w, h, rad)
}

/// 四角按覆盖度把 alpha 乘下去
unsafe fn cut(px: *mut u32, w: i32, h: i32, r: &RECT, rad: i32) {
    let (rw, rh) = (r.right - r.left, r.bottom - r.top);
    if rad <= 0 || rw <= rad * 2 || rh <= rad * 2 {
        return;
    }
    for y in 0..rad {
        for x in 0..rad {
            let cov = rr_cov(x as f64, y as f64, rw as f64, rh as f64, rad as f64);
            if cov >= 0.999 {
                continue;
            }
            for (dx, dy) in [
                (x, y),
                (rw - 1 - x, y),
                (x, rh - 1 - y),
                (rw - 1 - x, rh - 1 - y),
            ] {
                fade(px, w, h, r.left + dx, r.top + dy, cov);
            }
        }
    }
}

/// 跟着同一档圆角的一圈 1px 边：外圈减内圈就是那条带的覆盖率
unsafe fn ring(px: *mut u32, w: i32, h: i32, r: &RECT, rad: i32, top: u32, bot: u32) {
    let (rw, rh) = (r.right - r.left, r.bottom - r.top);
    if rw <= 0 || rh <= 0 || rad < 1 {
        return;
    }
    for y in 0..rh {
        for x in 0..rw {
            let out = rr_cov(x as f64, y as f64, rw as f64, rh as f64, rad as f64);
            let inn = rr_cov(
                (x - 1) as f64,
                (y - 1) as f64,
                (rw - 2) as f64,
                (rh - 2) as f64,
                (rad - 1).max(0) as f64,
            );
            let cov = (out - inn).clamp(0.0, 1.0);
            if cov > 0.0 {
                let t = (y as f64 / (rh - 1).max(1) as f64).clamp(0.0, 1.0);
                let ch = |sh: u32| {
                    let a = (top >> sh) & 0xff;
                    let b = (bot >> sh) & 0xff;
                    (a as f64 * (1.0 - t) + b as f64 * t).round() as u32
                };
                put_cov(
                    px,
                    w,
                    h,
                    r.left + x,
                    r.top + y,
                    (ch(16) << 16) | (ch(8) << 8) | ch(0),
                    cov,
                );
            }
        }
    }
}

unsafe fn fade(px: *mut u32, w: i32, h: i32, x: i32, y: i32, cov: f64) {
    if x < 0 || y < 0 || x >= w || y >= h || cov >= 0.999 {
        return;
    }
    let i = y as usize * w as usize + x as usize;
    if cov <= 0.0 {
        *px.add(i) = 0;
        return;
    }
    let p = *px.add(i);
    let m = |v: u32| (v as f64 * cov).round() as u32;
    *px.add(i) = (m((p >> 24) & 0xff) << 24)
        | (m((p >> 16) & 0xff) << 16)
        | (m((p >> 8) & 0xff) << 8)
        | m(p & 0xff);
}

pub(crate) unsafe fn put_cov(px: *mut u32, w: i32, h: i32, x: i32, y: i32, col: u32, cov: f64) {
    if x < 0 || y < 0 || x >= w || y >= h || cov <= 0.0 {
        return;
    }
    let i = y as usize * w as usize + x as usize;
    if cov >= 0.999 {
        *px.add(i) = col | 0xff00_0000;
        return;
    }
    let d = *px.add(i);
    let a = (cov * 255.0).round() as u32;
    let n = 255 - a;
    let da = (d >> 24) & 0xff;
    let oa = (a + da * n / 255).min(255);
    let r = (((col >> 16) & 0xff) * a + ((d >> 16) & 0xff) * n) / 255;
    let g = (((col >> 8) & 0xff) * a + ((d >> 8) & 0xff) * n) / 255;
    let b = ((col & 0xff) * a + (d & 0xff) * n) / 255;
    *px.add(i) = (oa << 24) | (r << 16) | (g << 8) | b;
}

/// 一道描边按覆盖率叠上去：col 是"直"的 ARGB，alpha 那一字节就是这道本身有多实，
/// cov 是这个像素被这条带盖住几成
unsafe fn stroke(px: *mut u32, w: i32, h: i32, x: i32, y: i32, col: u32, cov: f64) {
    let a = ((col >> 24) & 0xff) as f64 / 255.0;
    put_cov(px, w, h, x, y, col & 0x00ff_ffff, cov * a);
}

/// 一行像素 [y, y+1) 被中心在 c、半宽 half 的那条横带盖住多少——接近水平的线
/// 这么算就是准确的抗锯齿覆盖度，斜得再厉害也只是每列各算各的
fn band_cov(y: f64, c: f64, half: f64) -> f64 {
    ((y + 1.0).min(c + half) - y.max(c - half)).clamp(0.0, 1.0)
}

/// 整条还没滑到位时往上让多少：0 = 全下来，负的就还在屏顶以上藏着。
/// 滑回去那一段照它的 easeIn：起步慢、越往上越快，看着才是"缩回去了"而不是"溜走了"
fn slide(l: &Line) -> f64 {
    let mut f = 1.0 - l.reveal;
    if l.going_up {
        f = f * f * f;
    }
    -f * (l.rc.bottom - l.rc.top) as f64
}

/// 指针压在绳上哪张卡片：按烘好的那张包围盒算
fn card_at(l: &Line, x: i32, y: i32) -> Option<usize> {
    let k = l.dpi as f64 / 96.0;
    let ww = (l.rc.right - l.rc.left) as f64;
    let off = slide(l);
    let n = l.items.len();
    for (i, it) in l.items.iter().enumerate().rev() {
        let Some(sp) = it.spr.as_ref() else { continue };
        let ax = anchor_at(k, ww, n - 1 - i);
        let ay = rope_at(k, ww, ax) + off + it.drop;
        let (l0, t0) = (ax - sp.ax, ay - sp.ay);
        if (x as f64) >= l0
            && (x as f64) < l0 + sp.w as f64
            && (y as f64) >= t0
            && (y as f64) < t0 + sp.h as f64
        {
            return Some(it.id);
        }
    }
    None
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let x = (lp.0 & 0xffff) as u16 as i16 as i32;
    let y = ((lp.0 >> 16) & 0xffff) as u16 as i16 as i32;
    match msg {
        WM_TIMER => {
            if wp.0 == TMR {
                tick(hwnd);
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            push(hwnd);
            let _ = ValidateRect(Some(hwnd), None);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            // 换缩放：位置照系统给的那块，高按新缩放重算，卡片全部重烘
            let want = unsafe { &*(lp.0 as *const RECT) };
            let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96) as i32;
            if let Some(l) = st().lock().unwrap().as_mut() {
                l.dpi = dpi;
                l.pal = pal_of(dpi);
                l.mon = unsafe {
                    let m = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                    let mut mi = MONITORINFO::default();
                    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                    if GetMonitorInfoW(m, &mut mi).as_bool() {
                        mi.rcMonitor
                    } else {
                        l.mon
                    }
                };
                for it in l.items.iter_mut() {
                    it.spr = None;
                }
            }
            let _ = unsafe {
                SetWindowPos(
                    hwnd,
                    None,
                    want.left,
                    want.top,
                    want.right - want.left,
                    panel_h(dpi),
                    SWP_NOZORDER | SWP_NOACTIVATE,
                )
            };
            push(hwnd);
            LRESULT(0)
        }
        WM_SIZE => {
            // 最小化时 lParam 是 0×0，按 0 宽算容量会把挂图删到只剩一张。
            if wp.0 as u32 == SIZE_MINIMIZED {
                return LRESULT(0);
            }
            let (w, h) = (
                ((lp.0 & 0xffff) as u16) as i32,
                ((lp.0 >> 16) as u16) as i32,
            );
            if w <= 0 || h <= 0 {
                return LRESULT(0);
            }
            // 拖动时会把窗口撑到整屏高（那一下只有高度动）：这里只跟着记，不重烘卡片
            if let Some(l) = st().lock().unwrap().as_mut() {
                l.rc = RECT {
                    left: 0,
                    top: 0,
                    right: w,
                    bottom: h,
                };
                let cap = capacity(l);
                while l.items.len() > cap {
                    l.items.remove(0);
                }
            }
            push(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let id = st().lock().unwrap().as_ref().and_then(|l| card_at(l, x, y));
            let sp = id.and_then(|id| {
                st().lock().unwrap().as_ref().and_then(|l| {
                    l.items
                        .iter()
                        .find(|i| i.id == id)
                        .and_then(|i| i.spr.clone())
                })
            });
            if let (Some(id), Some(sp)) = (id, sp) {
                // 按住的那一张交给一扇只装它自己的小窗：以前这里是把整条撑满整屏，
                // 好把拖出条外的卡片也画得出来 —— 那样每推一面要重画 2560×1440 那一整张
                // （14.7MB），按住不动时 30Hz 连着推，界面线程被自己吃满，看着就是死。
                let mut cur = POINT::default();
                let _ = GetCursorPos(&mut cur);
                unsafe {
                    drag_present(&sp, DRAG_FADE, cur.x - sp.ax as i32, cur.y - sp.ay as i32);
                    let _ = SetCapture(hwnd);
                }
                if let Some(l) = st().lock().unwrap().as_mut() {
                    l.drag = Some((id, POINT { x, y }, POINT { x, y }));
                    l.drag_ax = sp.ax;
                    l.drag_ay = sp.ay;
                }
                push(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            // 只挪那一扇小窗，这一条自己一帧都不重画
            let mut to = None;
            if let Some(l) = st().lock().unwrap().as_mut() {
                if let Some((id, down, _)) = l.drag {
                    if (x - down.x).abs() + (y - down.y).abs() >= PULL {
                        l.drag = Some((id, down, POINT { x, y }));
                        let mut cur = POINT::default();
                        let _ = GetCursorPos(&mut cur);
                        to = Some((cur.x - l.drag_ax as i32, cur.y - l.drag_ay as i32));
                    }
                }
            }
            if let Some((dx, dy)) = to {
                unsafe { drag_move(dx, dy) };
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let _ = unsafe { ReleaseCapture() };
            unsafe { drag_end() };
            // 摘下来那张：路径、缩略图本体、卡片该落在屏幕哪一点、多大、这块屏的缩放
            let mut hand: Option<(String, Rgba, POINT, (i32, i32), f64)> = None;
            let mut empty = false;
            if let Some(l) = st().lock().unwrap().as_mut() {
                if let Some((id, down, cur)) = l.drag.take() {
                    // 松手在这根线底下才算摘下来，交给悬浮图那一扇；按回线上还是挂在原处
                    let pulled = (cur.x - down.x).abs() + (cur.y - down.y).abs() >= PULL;
                    if pulled && cur.y > l.rc.bottom - 1 {
                        let k = l.dpi as f64 / 96.0;
                        if let Some(i) = l.items.iter().position(|x| x.id == id) {
                            let mut it = l.items.remove(i);
                            if let Some(rg) = it.rgba.take() {
                                let (pw, ph) = photo_box(k, &rg);
                                let pad = (2.0 * k).round() as i32;
                                let below = (CARD_BELOW * k).round() as i32;
                                // 小窗左上是"指针减锚点"，卡片在锚点右下 pad+below 那一格
                                let tl = POINT {
                                    x: cur.x - l.drag_ax as i32 + pad,
                                    y: cur.y - l.drag_ay as i32 + pad + below,
                                };
                                hand = Some((it.path, rg, tl, (pw, ph), k));
                            }
                        }
                        // 绳上被摘空了，这根线自己收掉（他 2026-11-03 定的口径）
                        empty = l.items.is_empty();
                    }
                }
            }
            if let Some((p, rg, tl, bx, k)) = hand {
                crate::floatwin::spawn(&p, rg, k, tl, bx);
            }
            if empty {
                unsafe {
                    let _ = KillTimer(Some(hwnd), TMR);
                    let _ = DestroyWindow(hwnd);
                }
                return LRESULT(0);
            }
            push(hwnd);
            LRESULT(0)
        }
        WM_DROPFILES => {
            let hd = HDROP(wp.0 as *mut core::ffi::c_void);
            let mut pt = POINT::default();
            let _ = DragQueryPoint(hd, &mut pt);
            let n = DragQueryFileW(hd, u32::MAX, None);
            for i in 0..n {
                let len = DragQueryFileW(hd, i, None) as usize;
                if len == 0 {
                    continue;
                }
                let mut buf = vec![0u16; len + 1];
                if DragQueryFileW(hd, i, Some(&mut buf)) > 0 {
                    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                    let p = String::from_utf16_lossy(&buf[..end]);
                    // 只接图：文件夹和别的文件挂上线也是开一次档拿不到东西
                    if scan::is_image(&p) {
                        add(&p);
                    }
                }
            }
            let _ = DragFinish(hd);
            LRESULT(0)
        }
        WM_READY => {
            let id = wp.0;
            if let Some(l) = st().lock().unwrap().as_mut() {
                if let Some(it) = l.items.iter_mut().find(|i| i.id == id) {
                    it.spr = None;
                }
            }
            if st().lock().unwrap().as_ref().is_some_and(|l| l.shown) {
                push(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(Some(hwnd), TMR);
            WIN.store(0, Ordering::SeqCst);
            drag_end();
            if let Some(l) = st().lock().unwrap().as_mut() {
                free_surf(l);
            }
            *st().lock().unwrap() = None;
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
