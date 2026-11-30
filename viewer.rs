#![allow(unsafe_op_in_unsafe_fn)]
/// 大图查看态。它不是另一个窗口，而是浏览窗口换了一张脸：
/// 两行工具条 + 画布 + 底部状态栏这一套结构。
/// 界面怎么画、鼠标点了哪，全在这里；换目录、删文件、开设置这些动作交回宿主去做。
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::ui::palette::{SkinRoles, Surface, TextRole, icon_ink};
use crate::ui::tokens::{Space, Tokens};
use crate::{
    View,
    anim::{MOTION, ease_css, ease_rail, inflate_rect, step_t},
    iconzoom, job, scan,
    theme::{Look, Theme, cref},
};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemServices::MK_LBUTTON;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, ReleaseCapture, SetCapture, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR};

/// 后台解码好了往宿主窗口发这两条。
pub const WM_VCLEAR: u32 = WM_APP + 21;
pub const WM_VQUICK: u32 = WM_APP + 22;
/// 全屏幻灯播放的 UI 线程定时器。
pub const TMR_SLIDE: usize = 4;

/// 查看器做不了、要宿主去做的事。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cmd {
    Open,
    Explore,
    // [EDIT-OFF] 编辑模式移除（2026-11-26）：Edit 变体删除，宿主 cmd_of 映射同步删除。
    Delete,
    DeletePerm,
    Prop,
    Up,
    Look,
    List,
    Detail,
    Slide,
    Browse,
}

/// 工具条按钮的图标。画法在宿主那边（渲染器只在 bin 里），这里只点名要哪一枚。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Browse,
    Open,
    Prev,
    Next,
    Slide,
    ZoomOut,
    ZoomIn,
    Big,
    Refresh,
    // [EDIT-OFF] 编辑模式移除（2026-11-26）：Edit 变体删除。
    Move,
    Copy,
    Del,
    Prop,
    /// 宿主按菜单命令号取的那一枚字形（右键菜单搬上来的按钮用这一支）。
    Ctx(usize),
}

pub type IconFn = unsafe fn(HDC, Icon, i32, i32, i32, i32, u32, u32);

static ICON_FN: AtomicUsize = AtomicUsize::new(0);

/// 宿主启动时把画图标的那份实现挂进来。没挂就只剩文字，不画空框。
pub fn set_icon_painter(f: IconFn) {
    ICON_FN.store(f as usize, Ordering::SeqCst);
}

/// 一次交互的结论：没变化 / 回浏览态 / 切全屏 / 让宿主办事。
#[derive(PartialEq, Eq, Debug)]
pub enum Act {
    Nothing,
    Leave,
    Full,
    Do(Cmd),
    /// 直接派一条宿主菜单命令号（大图底坞把右键菜单搬上来的那几枚用这一支）。
    DoCtx(usize),
    /// 键盘调起当前大图的右键菜单。
    CtxMenu,
}

/// 工具条按钮的动作种类。能自己办的自己办，办不了的变成 Cmd。
#[derive(Clone, Copy, PartialEq, Eq)]
enum K {
    Prev,
    Next,
    ZoomOut,
    ZoomIn,
    Fit,
    Actual,
    Refresh,
    /// 宿主菜单命令号：查看器自己办不了，原样交给宿主（右键菜单搬上来的那几枚）。
    Ctx(usize),
    C(Cmd),
}

struct Btn {
    label: &'static str,
    row: u32,
    k: K,
    sep: bool,
    icon: Icon,
}

use Cmd as C;
use K::C as KC;

/// 第一行是查看器主工具条，第二行是"上一级 + 视图方式 + 工具"。
/// 大图底坞只留文件操作与缩放这类单张能干的事（他 2026-11-09 定）：
/// 浏览/打开/大图/属性撤掉，右键菜单里的功能搬上来，已有的项不重复。
const BTNS: &[Btn] = &[
    Btn {
        label: "上一个",
        row: 0,
        k: K::Prev,
        sep: false,
        icon: Icon::Prev,
    },
    Btn {
        label: "下一个",
        row: 0,
        k: K::Next,
        sep: false,
        icon: Icon::Next,
    },
    // 幻灯显示搬去主窗底坞了，这一枚不再留在大图工具条。
    Btn {
        label: "缩小",
        row: 0,
        k: K::ZoomOut,
        sep: true,
        icon: Icon::ZoomOut,
    },
    Btn {
        label: "放大",
        row: 0,
        k: K::ZoomIn,
        sep: false,
        icon: Icon::ZoomIn,
    },
    Btn {
        label: "实际大小",
        row: 0,
        k: K::Actual,
        sep: false,
        icon: Icon::Ctx(295),
    },
    Btn {
        label: "适应窗口",
        row: 0,
        k: K::Fit,
        sep: false,
        icon: Icon::Ctx(296),
    },
    Btn {
        label: "锁定缩放",
        row: 0,
        k: K::Ctx(297),
        sep: false,
        icon: Icon::Ctx(297),
    },
    Btn {
        label: "刷新",
        row: 0,
        k: K::Refresh,
        sep: true,
        icon: Icon::Refresh,
    },
    // [EDIT-OFF] 编辑模式移除（2026-11-26）：编辑按钮整枚删除，见 git 快照 30369ddb。
    // 「删除」钮的 sep 置 true 顶替原编辑钮的分隔线。
    Btn {
        label: "删除",
        row: 0,
        k: KC(C::Delete),
        sep: true,
        icon: Icon::Del,
    },
    Btn {
        label: "剪切",
        row: 0,
        k: K::Ctx(271),
        sep: true,
        icon: Icon::Ctx(271),
    },
    Btn {
        label: "复制",
        row: 0,
        k: K::Ctx(272),
        sep: false,
        icon: Icon::Ctx(272),
    },
    Btn {
        label: "粘贴",
        row: 0,
        k: K::Ctx(270),
        sep: false,
        icon: Icon::Ctx(270),
    },
    Btn {
        label: "参考图",
        row: 0,
        k: K::Ctx(347),
        sep: true,
        icon: Icon::Ctx(347),
    },
    Btn {
        label: "以图搜图",
        row: 0,
        k: K::Ctx(317),
        sep: false,
        icon: Icon::Ctx(317),
    },
    Btn {
        label: "格式转换",
        row: 0,
        k: K::Ctx(275),
        sep: false,
        icon: Icon::Ctx(275),
    },
    Btn {
        label: "复制路径",
        row: 0,
        k: K::Ctx(333),
        sep: false,
        icon: Icon::Ctx(333),
    },
];

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Fit,
    Actual,
}

struct Cur {
    idx: usize,
    view: Arc<View>,
    files: Vec<String>,
    mode: Mode,
    /// 整图倍率：相对原图宽高的倍数。刻意不跟"这次解码解出多大"挂钩，
    /// 否则换一次画布就换一次解码尺寸，图会凭空变大变小。
    scale: f64,
    panx: i32,
    pany: i32,
    /// 左键拖出来的选框，客户区坐标：起点 + 当前终点。
    sel: Option<(i32, i32, i32, i32)>,
    /// 左键是不是还按着。松手之后鼠标移动不能再拖着选框跑。
    drag: bool,
    /// 放大态按住左键平移：起点、按下时的 panx/pany。
    pan: Option<(i32, i32, i32, i32)>,
    rc: RECT,
    /// 进全屏前那一屏的倍率：模式 + 缩放。位置不用记——查看一律居中，
    /// 退出全屏按这档倍率重新摆回正中。
    saved: Option<(Mode, f64)>,
    /// 本窗唯一的一张控件表：每帧开头清空，画的时候登记，鼠标命中只查它。
    ui: crate::ui::control::Ui,
    hot: usize,
    /// 工具栏单枚悬停高亮的补间进度（0..1，悬停档 0.14）。
    bar_t: f64,
    /// 底坞每一枚的悬停放大状态（全软件图标共用 xsee_host::iconzoom）。
    /// 压着哪一枚就是上面那个 `hot`，不再另记一份。
    zoom: crate::iconzoom::Sheet,
    /// 探针钉死的那一枚（`XSEE_HV_ICON=<组>:<命令号>`，见 xsee_host::iconzoom）。
    hover_pin: u64,
    /// 全屏箭头滑入/滑出的补间进度（0..1，出现档 0.18）。
    nav_t: f64,
    ms: f64,
    /// 文件字节数，状态栏用。换图时取一次，不在绘制里反复 stat。
    bytes: u64,
    /// 全屏时鼠标指着哪边的翻页箭头：-1 左、1 右、0 没指着。大图模式恒为 0。
    nav: i8,
    /// 全屏箭头这一会儿是不是画出来。离开箭头一秒后转假。
    nav_show: bool,
    /// 手上这张 view 是不是全尺寸解出来的。快速帧不能把清晰图盖回去。
    src_full: bool,
    /// 手上这张全尺寸 view 当初是按哪个盒子解的。同图同盒再次 show() 时
    /// 解码线程直接跳过，缩放键/F↔1/改窗口尺寸不再每次都重解一张大图。
    full_box: (u32, u32),
    /// 全屏幻灯播放状态与是否循环。
    slide: bool,
    slide_loop: bool,
    /// 缩放锁定：翻到下一张时保持现在这档倍率，不退回"整张铺满"。
    zoom_lock: bool,
    /// 锁定着翻页时挂的待办：新图尺寸到了再把平移摆回画布正中。
    /// 各张图的宽高不同，照抄上一张的平移量会偏出去。
    recenter: bool,
    /// 刚打开大图、首帧还没到就点了缩放：这时手上只有 1x1 的占位图，
    /// 按它算出来的倍率和居中全是错的，先记下来等这张的帧到了再算。
    pending_zoom: Option<ZoomOp>,
    /// 进大图的飞图：起点（客户区）与进度 0..1。没有起点（命令行/拖进来）就是 1。
    enter_t: f64,
    enter_from: RECT,
    /// 浮条落位的补间进度（0..1，出现档 0.18）：进的时候滑进来，退的时候收回去。
    chrome_t: f64,
    /// 进场前那一屏的快照（HBITMAP 转成 isize 存）。进的时候淡出、退的时候淡入。
    backdrop: Option<isize>,
    /// 快照的像素尺寸：窗口中途改过大小就按这个等比铺回去。
    backdrop_sz: (i32, i32),
    /// 退出动效：目标矩形、进度、正在退。
    leave_t: f64,
    leave_to: RECT,
    leaving: bool,
    /// 全屏切换：图的起点（屏幕坐标）与补间进度。
    full_from: Option<RECT>,
    full_t: f64,
    /// 上一帧那张图在屏幕上的位置，全屏切换拿它当补间起点。
    last_img: RECT,
}

/// 首帧未到时排队的一下缩放。
#[derive(Clone, Copy)]
enum ZoomOp {
    By(f64),
    Actual,
}

struct Zones {
    bar0: RECT,
    bar1: RECT,
    status: RECT,
    area: RECT,
}

/// 宿主窗口。查看器不再自己 CreateWindow，只往这个句柄发重绘。
static HOST: AtomicIsize = AtomicIsize::new(0);
static ON: AtomicBool = AtomicBool::new(false);
/// 全屏时宿主把自绘标题栏收掉了，查看器得跟着把工具栏顶到窗口边。
static TITLED: AtomicBool = AtomicBool::new(true);
/// 宿主是不是已经把"主页面那张贴图墙"铺满了整窗。
/// 铺好了这里就不再刷底色——大图态的底和主页面是同一张（他 2026-11-02 拍的板：
/// 不要另做一套玻璃，直接沿用主页面的贴图），再刷一层纯色就把墙盖掉了。
/// 独立跑的 `view_glass` 窗没有人铺墙，这个记号一直是假，照老路刷 canvas 色。
static WALL_BG: AtomicBool = AtomicBool::new(false);
static QUICK: Mutex<Option<(usize, Arc<View>, bool, (u32, u32), f64)>> = Mutex::new(None);
static APP: OnceLock<Mutex<Option<Cur>>> = OnceLock::new();
static THEME: OnceLock<Mutex<Option<Theme>>> = OnceLock::new();
/// 皮肤文件里那几行分块设置（`zc.` 字色）。宿主换皮肤时一起换进来，
/// 这一扇窗画工具栏才和主窗口读同一份，不会一边认一边不认。
static LOOK: OnceLock<Mutex<Look>> = OnceLock::new();
static FONTS: OnceLock<Mutex<HashMap<i32, isize>>> = OnceLock::new();
/// 后台线程只追这一张：翻页翻过去的直接弃算，同一时刻最多一张在全尺寸解码。
static WANT: AtomicUsize = AtomicUsize::new(usize::MAX);
static BUSY: AtomicBool = AtomicBool::new(false);
/// 每一次 show() 加一。翻页会改 WANT，缩放和框选放大不改——只靠 WANT 判断
/// "有没有新活"会把这类请求吞掉，解码线程收尾时得比这个数才知道要再来一趟。
static REQ: AtomicUsize = AtomicUsize::new(0);
static QWANT: AtomicUsize = AtomicUsize::new(usize::MAX);
static QBUSY: AtomicBool = AtomicBool::new(false);
/// 铺档线程的占位。只开一条：实测两条同时读两个大文件，磁头来回跳，
/// 25 秒只铺出 10 张，而单条能铺 43 张——机械盘上并行读不同文件是负收益。
static TBUSY: AtomicBool = AtomicBool::new(false);
/// 当前这张正在解：铺档线程看见就等一等，别在机械盘上跟它抢磁头。
static DECODING: AtomicBool = AtomicBool::new(false);
/// 最近一次翻页的方向：1 往后、-1 往前。铺档照着它先铺身前那几张。
static TIER_DIR: AtomicIsize = AtomicIsize::new(1);
/// 全屏箭头最近一次被碰到的时刻。指针停住 1.4 秒就自己收。
static NAV_AT: AtomicU64 = AtomicU64::new(0);
/// 收箭头那条看门狗只养一只。
static NAV_WATCH: AtomicBool = AtomicBool::new(false);

/// 悬停补间的代数：悬停/箭头状态每变一次拨一档，旧节拍自己发现过期就退场。
static VAN_GEN: AtomicUsize = AtomicUsize::new(0);

/// 进出场/全屏补间的代数：重开一只节拍就让上一只退场。
static FLY_GEN: AtomicUsize = AtomicUsize::new(0);
/// 第几趟退场补间（给宿主对账用：同一趟底下那屏不会变，浏览页只画第一帧）。
static LEAVE_TAG: AtomicUsize = AtomicUsize::new(0);

/// 悬停高亮与箭头滑入共用的节拍：16ms 一格，两路都到位（或归零）就收摊。
fn start_vanim() {
    let tag = VAN_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_millis(16));
            if VAN_GEN.load(Ordering::SeqCst) != tag {
                return;
            }
            let mut alive = false;
            {
                let mut g = app_lock();
                if let Some(c) = g.as_mut() {
                    if c.bar_t > 0.0 || c.hot != usize::MAX {
                        let nt = step_t(c.bar_t, c.hot != usize::MAX, 0.016, MOTION);
                        if nt != c.bar_t {
                            c.bar_t = nt;
                            alive = true;
                        }
                    }
                    if c.nav_show || c.nav_t > 0.0 {
                        let nt = step_t(c.nav_t, c.nav_show, 0.016, MOTION);
                        if nt != c.nav_t {
                            c.nav_t = nt;
                            alive = true;
                        }
                    }
                    // 底坞图标放大：进度由画的时候替我们推进（iconzoom::hook 里 step），
                    // 这一拍只问"还有没有在走的"，要不要继续刷浮片听它的。
                    if c.zoom.busy() {
                        alive = true;
                    }
                }
            }
            if !alive {
                return;
            }
            // 这一帧动的只有底坞、箭头那几块浮片：图区一动不动。
            kick_chrome();
            // 带子刚被 kick_chrome 读走，这一拍才许清它、开下一帧。
            if let Some(c) = app_lock().as_mut() {
                c.zoom.begin(0.016);
            }
        }
    });
}

/// 内存里最近看过的帧。翻页先在这儿找，命中就直接贴，一拍都不等解码。
struct Frame {
    idx: usize,
    /// 清晰帧（档内预览够大也算清晰帧）；粗帧是 JPEG 降档或屏幕档来的
    full: bool,
    /// 这一帧是不是走完整解码路径解出来的（不是 quick/预览中间帧）。
    /// 只用于选帧优先级：full 相同时真解码帧优先，且不会被预览帧覆盖回去——
    /// 预览帧也会被标成 full，光看 full 分不出，缩放时会随机贴出没显影完的帧。
    forced: bool,
    /// 解的时候用的盒子：画布尺寸，屏幕档是存档尺寸
    box_: (u32, u32),
    ms: f64,
    /// 最后一次用到的时刻，淘汰先扔最久没用的
    at: u64,
    view: Arc<View>,
}

/// 内存里留多少张、最多吃多少内存。一张 2560×1250 的清晰帧 12.8 MB，
/// 粗帧通常一两 MB；这个额度够前后各十几张，滚回头也还是现成的。
const FRAME_N: usize = 24;
const FRAME_MAX: usize = 1600 * 1024 * 1024;
/// 单帧超过这个就不进缓存。hdr 放大是照原尺寸解的：10000×3182 那张位图
/// 就有 127 MB，压到 96 MB 的话解完根本存不进帧缓存，画面永远不换。
const FRAME_KEEP_MAX: usize = 1024 * 1024 * 1024;
/// 内存里前后各铺这么多张：滚回来零毫秒，滚过去也早有准备。
const NEAR: usize = 10;
/// 预取只替这么大的图现场全解：再大的等铺档那条把档建好再说，
/// 不为一张没人在看的图烧几百毫秒。
const PREFETCH_PIX: u64 = 4_000_000;
/// 翻到就直接全解的尺寸上限：WIC 解 8 MP 只要 40 毫秒，20 MP 一百毫秒上下，
/// 滚轮拨过去还跟得上，解出来就是清晰帧，不用再等第二遍。实测 JPEG 的 DCT
/// 降档省不掉熵解码，7~8 MP 上反而比全解慢一倍多，所以第一眼不再分两趟。
const FULL_PIX: u64 = 20_000_000;
/// 清晰帧等够这么久才动手：滚轮一路拨过去的时候一张都不解。
const FULL_WAIT_MS: u64 = 150;

static FRAMES: OnceLock<Mutex<Vec<Frame>>> = OnceLock::new();
/// 预取时发现"没有便宜帧可拿"的那些格子，记下来别反复试。
static SKIP: OnceLock<Mutex<std::collections::HashSet<usize>>> = OnceLock::new();
static START: OnceLock<Instant> = OnceLock::new();
/// 最近一次换图（滚轮/按键/进全屏）的时刻，毫秒。
static MOVED_AT: AtomicU64 = AtomicU64::new(0);

fn app() -> &'static Mutex<Option<Cur>> {
    APP.get_or_init(|| Mutex::new(None))
}
/// 取查看器状态锁：锁中毒时取回内层数据，不让一次 panic 变成「永远打不开」。
fn app_lock() -> std::sync::MutexGuard<'static, Option<Cur>> {
    app().lock().unwrap_or_else(|e| e.into_inner())
}
fn theme() -> &'static Mutex<Option<Theme>> {
    THEME.get_or_init(|| Mutex::new(None))
}
fn look() -> &'static Mutex<Look> {
    LOOK.get_or_init(|| Mutex::new(Look::default()))
}
fn fonts() -> &'static Mutex<HashMap<i32, isize>> {
    FONTS.get_or_init(|| Mutex::new(HashMap::new()))
}
fn frames() -> &'static Mutex<Vec<Frame>> {
    FRAMES.get_or_init(|| Mutex::new(Vec::new()))
}
fn skip() -> &'static Mutex<std::collections::HashSet<usize>> {
    SKIP.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

fn now_ms() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// 从最近一次换图到现在过了多久（毫秒）。
/// `u64::MAX` 是"这是一次明确的动作"的哨兵：刚进大图那种，不用等停留。
fn idle_ms() -> u64 {
    let at = MOVED_AT.load(Ordering::SeqCst);
    if at == u64::MAX {
        return u64::MAX;
    }
    now_ms().saturating_sub(at)
}

/// 取这张图最清楚的一帧：真解码清晰帧 > 预览清晰帧 > 粗帧；
/// 同为清晰帧取像素最多的那张——全尺寸帧一旦解出来，适应窗口/全屏/1:1
/// 任何模式都贴它，不会退回按小盒子解的那一版。
fn frame_get(idx: usize) -> Option<(Arc<View>, bool, (u32, u32), f64)> {
    let mut g = frames().lock().unwrap();
    let at = now_ms();
    let f = g
        .iter_mut()
        .filter(|f| f.idx == idx)
        .max_by_key(|f| (f.full, f.forced, f.view.w as u64 * f.view.h as u64))?;
    f.at = at;
    Some((f.view.clone(), f.full, f.box_, f.ms))
}

/// 这张图有没有一帧已经把 (bw,bh) 这个盒子盖住（像素不小于要的盒子）。
/// 全尺寸那一帧在适应窗口、全屏、1:1 下都够用：只要解过一次全幅，切模式、
/// 切全屏、改窗口尺寸都不许再算一遍（2026-11-26 用户定）。
fn frame_covers(idx: usize, b: (u32, u32)) -> bool {
    frames()
        .lock()
        .unwrap()
        .iter()
        .any(|f| f.idx == idx && f.full && f.view.w >= b.0 && f.view.h >= b.1)
}

/// 这张有没有任意一帧（粗的也算）。内存预取靠它跳过已经有东西的格子。
fn frame_has(idx: usize) -> bool {
    frames().lock().unwrap().iter().any(|f| f.idx == idx)
}

fn frame_put(idx: usize, full: bool, box_: (u32, u32), ms: f64, view: Arc<View>, forced: bool) {
    if view.px.len() > FRAME_KEEP_MAX {
        return;
    }
    let mut g = frames().lock().unwrap();
    // 覆盖也认 forced：预览帧（forced=false）不许把同盒子的真解码帧顶掉。
    if let Some(o) = g.iter_mut().find(|o| {
        o.idx == idx && o.full == full && o.box_ == box_ && o.forced == forced
    }) {
        o.view = view;
        o.ms = ms;
        o.at = now_ms();
        return;
    }
    // 粗帧不盖同盒子的清晰帧
    if !full && g.iter().any(|o| o.idx == idx && o.full && o.box_ == box_) {
        return;
    }
    g.push(Frame {
        idx,
        full,
        forced,
        box_,
        ms,
        at: now_ms(),
        view,
    });
    let keep = g.len() - 1;
    let mut total: usize = g.iter().map(|f| f.view.px.len()).sum();
    while g.len() > FRAME_N || total > FRAME_MAX {
        let Some((i, _)) = g
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != keep)
            .min_by_key(|(_, f)| f.at)
        else {
            break;
        };
        total -= g[i].view.px.len();
        g.remove(i);
    }
}

/// 换夹子、关查看器时一并清掉：帧和跳过名单都是这一夹子的。
fn frame_clear() {
    frames().lock().unwrap().clear();
    skip().lock().unwrap().clear();
    // 槽里那个下标是夹子内的，不清会在换夹子后拿上一夹子的大图顶上来
    big_clear();
    reg_clear();
    // 显示副本（全尺寸帧缩到屏幕大小那一份）攥着源帧的 Arc：不清的话
    // 关掉查看器后最后那张全幅图还挂在静态里，内存看着就是不降。
    *disp().lock().unwrap() = None;
}

/// 只容一张的封顶帧。它不进 `frames()`：`frame_get` 只按 idx 取最清楚的一条，
/// 封顶帧混进去会把 Fit 帧顶掉、还可能把帧缓存挤空让翻页全重解。
struct BigSlot {
    /// 按路径记，不按 idx——idx 是夹子内下标，换夹子就串图。
    path: String,
    box_: (u32, u32),
    ms: f64,
    view: Arc<View>,
}

static BIG: OnceLock<Mutex<Option<BigSlot>>> = OnceLock::new();

fn big() -> &'static Mutex<Option<BigSlot>> {
    BIG.get_or_init(|| Mutex::new(None))
}

/// 槽里是不是这张。封顶盒由原图尺寸唯一算出，所以只比路径就够。
fn big_has(path: &str) -> bool {
    big()
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|s| s.path == path)
}

fn big_get(path: &str) -> Option<(Arc<View>, (u32, u32), f64)> {
    let g = big().lock().unwrap();
    let s = g.as_ref().filter(|s| s.path == path)?;
    Some((s.view.clone(), s.box_, s.ms))
}

fn big_put(path: &str, box_: (u32, u32), ms: f64, view: Arc<View>) {
    *big().lock().unwrap() = Some(BigSlot {
        path: path.to_string(),
        box_,
        ms,
        view,
    });
}

fn big_clear() {
    *big().lock().unwrap() = None;
}

/// 封顶帧上面再贴的那块真 1:1 清晰区。只留一块，位置不够就重解。
struct RegSlot {
    path: String,
    /// 这块对应原图的哪个矩形：左上角 + 宽高，都是原图像素坐标
    src: (i32, i32, i32, i32),
    view: Arc<View>,
}

static REG: OnceLock<Mutex<Option<RegSlot>>> = OnceLock::new();

fn reg() -> &'static Mutex<Option<RegSlot>> {
    REG.get_or_init(|| Mutex::new(None))
}

fn reg_clear() {
    *reg().lock().unwrap() = None;
}

/// 手上这块还够用吗：同一张图，而且要看的那块还落在清晰区的中心一半里。
/// 留这一圈余量是为了小幅平移不必重解——一次局部解码实测 0.6 秒，不能每拖一下就来一趟。
fn reg_ok(path: &str, vis: (i32, i32, i32, i32)) -> bool {
    let g = reg().lock().unwrap();
    let Some(r) = g.as_ref().filter(|r| r.path == path) else {
        return false;
    };
    let (rx, ry, rw, rh) = r.src;
    let (vx, vy, vw, vh) = vis;
    let (ix, iy) = (rx + rw / 4, ry + rh / 4);
    vx >= ix && vy >= iy && vx + vw <= ix + rw / 2 && vy + vh <= iy + rh / 2
}

fn reg_put(path: &str, src: (i32, i32, i32, i32), view: View) {
    *reg().lock().unwrap() = Some(RegSlot {
        path: path.to_string(),
        src,
        view: Arc::new(view),
    });
}

/// 该补哪一块清晰区。不到 1:1、或者这张本来就没被上限砍过，就不补——
/// 那时封顶帧比屏幕要的像素还密，糊不糊轮不到它。
fn region_ask(hwnd: HWND, path: &str) -> Option<(i32, i32, i32, i32)> {
    if !region_on() {
        return None;
    }
    let g = app_lock();
    let c = g.as_ref()?;
    if c.mode != Mode::Actual || c.files.get(c.idx).map(|p| p.as_str()) != Some(path) {
        return None;
    }
    let a = zones(client_of(hwnd)).area;
    let aw = (a.right - a.left) as f64;
    let ah = (a.bottom - a.top) as f64;
    let (nw, nh) = base_size(&c.view);
    let zoom = cur_zoom(&c, aw, ah);
    if zoom < 1.0 || capped_box(nw as u32, nh as u32).is_none() {
        return None;
    }
    let (dx, dy) = (a.left as f64 + c.panx as f64, a.top as f64 + c.pany as f64);
    let x0 = ((0.0 - dx) / zoom).floor().clamp(0.0, nw) as i32;
    let y0 = ((0.0 - dy) / zoom).floor().clamp(0.0, nh) as i32;
    let x1 = ((aw - dx) / zoom).ceil().clamp(0.0, nw) as i32;
    let y1 = ((ah - dy) / zoom).ceil().clamp(0.0, nh) as i32;
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    // 四周留四分之一的余量，最多 1024 像素
    let mx = ((x1 - x0) / 4).min(1024);
    let my = ((y1 - y0) / 4).min(1024);
    let (rx, ry) = ((x0 - mx).max(0), (y0 - my).max(0));
    Some((
        rx,
        ry,
        (x1 + mx).min(nw as i32) - rx,
        (y1 + my).min(nh as i32) - ry,
    ))
}

fn skip_has(idx: usize) -> bool {
    skip().lock().unwrap().contains(&idx)
}

fn skip_note(idx: usize) {
    skip().lock().unwrap().insert(idx);
}

fn host() -> Option<HWND> {
    let h = HOST.load(Ordering::SeqCst);
    if h == 0 {
        None
    } else {
        Some(HWND(h as *mut core::ffi::c_void))
    }
}

/// 大图正在等图。只有「屏幕上还没有任何画面」才算等：屏幕档一贴上去，
/// 即使后台还在解全幅，指针也该回到箭头（用户 2026-11-26 定）。
pub fn waiting() -> bool {
    if !ON.load(Ordering::SeqCst) {
        return false;
    }
    if !(BUSY.load(Ordering::SeqCst) || QBUSY.load(Ordering::SeqCst)) {
        return false;
    }
    // view 还是 1×1 占位：画布空着，这时候才转圈。
    app_lock()
        .as_ref()
        .map(|c| c.view.w <= 1 || c.view.h <= 1)
        .unwrap_or(false)
}

/// 上一次给窗口设的是不是「箭头 + 忙碌圈」。
static WAIT_CUR: AtomicBool = AtomicBool::new(false);

/// 等待状态一变就自己拨一次指针：鼠标不动时系统不会再来 WM_SETCURSOR，
/// 光靠消息处理会让忙碌圈一直留着或一直不出现。
fn sync_wait_cursor() {
    let w = waiting();
    if WAIT_CUR.swap(w, Ordering::SeqCst) == w {
        return;
    }
    unsafe {
        let id = if w { IDC_APPSTARTING } else { IDC_ARROW };
        let _ = SetCursor(Some(LoadCursorW(None, id).unwrap_or_default()));
        // 让系统按新状态重发一次，把类光标顶回去（或顶成忙碌圈）。
        if let Some(h) = host() {
            let _ = PostMessageW(Some(h), WM_SETCURSOR, WPARAM(h.0 as usize), LPARAM(HTCLIENT as isize));
        }
    }
}

fn kick() {
    if let Some(h) = host() {
        unsafe {
            let _ = InvalidateRect(Some(h), None, false);
        }
    }
}

/// 只刷一块：小补间（左栏展宽、工具条悬停、全屏箭头）走这条，
/// 图区那一整张不跟着重贴——大图每帧整张贴一遍是最贵的一笔。
fn kick_area(r: &RECT) {
    if let Some(h) = host() {
        unsafe {
            let _ = InvalidateRect(Some(h), Some(r), false);
        }
    }
}

/// 小补间这一帧要刷的脏区：工具条和左栏各自的影子余量，全屏时是两枚箭头。
fn kick_chrome() {
    let Some(h) = host() else { return };
    let rc = client_of(h);
    let z = zones(rc);
    let k = th().map(|t| t.scale).unwrap_or(1.0);
    let m = (28.0 * k).round() as i32;
    let mut d: Option<RECT> = None;
    let mut add = |r: RECT| {
        d = Some(match d {
            Some(q) => RECT {
                left: q.left.min(r.left),
                top: q.top.min(r.top),
                right: q.right.max(r.right),
                bottom: q.bottom.max(r.bottom),
            },
            None => r,
        });
    };
    if fullscreen() {
        for dir in [-1i8, 1] {
            let r = nav_rect(&z, dir);
            add(RECT {
                left: r.left - m,
                top: r.top - m,
                right: r.right + m,
                bottom: r.bottom + m,
            });
        }
    } else {
        // 底坞整条刷：坞不再随悬停变宽，这一圈只是给放大那枚当落底。
        add(RECT {
            left: z.bar1.left - m,
            top: z.bar1.top - m,
            right: z.bar1.right + m,
            bottom: z.bar1.bottom + m,
        });
    }
    // 图标放大扫到的那一块（放大到顶的图标块 ∪ 头顶气泡）。气泡浮在坞**外面**，
    // 只按 bar1 那一圈刷会把它的上半截留在带子外——看着就是名字只露出一半。
    let zb = app_lock().as_ref().and_then(|c| c.zoom.band());
    if let Some(b) = zb {
        add(inflate_rect(b, m));
    }
    if let Some(d) = d {
        kick_area(&d);
    }
}

/// 矩形线性插值，两头各给一个缓动后的比例。
fn lerp_rect(a: RECT, b: RECT, t: f64) -> RECT {
    let f = |x: i32, y: i32| (x as f64 + (y - x) as f64 * t).round() as i32;
    RECT {
        left: f(a.left, b.left),
        top: f(a.top, b.top),
        right: f(a.right, b.right),
        bottom: f(a.bottom, b.bottom),
    }
}

/// 把窗口客户区现在这一屏抓成一张位图，给进出场当"旧画面"。
/// 宿主自己那一帧后备位图的拷贝入口。进场快照本来是从窗口 DC 上 `BitBlt` 下来的，
/// 大窗上这一步会被 DWM 的合成读回卡住（表现就是"一进大图整窗钉死"）；
/// 宿主把它画好的后备位图内存对拷一份，一个窗口 DC 都不用碰。
static SNAP_FN: AtomicUsize = AtomicUsize::new(0);

/// 宿主启动时挂一份"取上一帧"的实现，没挂就退回窗口 DC 那条老路。
pub fn set_snapshot_fn(f: unsafe fn() -> Option<isize>) {
    SNAP_FN.store(f as usize, Ordering::SeqCst);
}

unsafe fn snapshot_client(h: HWND) -> Option<isize> {
    let f = SNAP_FN.load(Ordering::SeqCst);
    if f != 0 {
        let get: unsafe fn() -> Option<isize> = std::mem::transmute(f);
        if let Some(b) = get() {
            return Some(b);
        }
    }
    let rc = client_of(h);
    let (w, hh) = (rc.right - rc.left, rc.bottom - rc.top);
    if w <= 0 || hh <= 0 {
        return None;
    }
    let sdc = GetDC(Some(h));
    let bmp = CreateCompatibleBitmap(sdc, w, hh);
    if bmp.0.is_null() {
        let _ = ReleaseDC(Some(h), sdc);
        return None;
    }
    let mdc = CreateCompatibleDC(Some(sdc));
    let old = SelectObject(mdc, HGDIOBJ(bmp.0));
    let _ = BitBlt(mdc, 0, 0, w, hh, Some(sdc), 0, 0, SRCCOPY);
    let _ = SelectObject(mdc, old);
    let _ = DeleteDC(mdc);
    let _ = ReleaseDC(Some(h), sdc);
    Some(bmp.0 as isize)
}

/// 客户区左上角在屏幕上的位置。图矩形记的是屏幕坐标，全屏进出拿它换算。
unsafe fn client_origin(h: HWND) -> POINT {
    let mut p = POINT { x: 0, y: 0 };
    let _ = ClientToScreen(h, &mut p);
    p
}

/// 屏幕坐标矩形换到客户区。
unsafe fn to_client(h: HWND, r: RECT) -> RECT {
    let mut a = POINT {
        x: r.left,
        y: r.top,
    };
    let mut b = POINT {
        x: r.right,
        y: r.bottom,
    };
    let _ = ScreenToClient(h, &mut a);
    let _ = ScreenToClient(h, &mut b);
    RECT {
        left: a.x,
        top: a.y,
        right: b.x,
        bottom: b.y,
    }
}

/// 快照里对应的那一块按 alpha 压到 dst 上。`snap` 是快照的像素尺寸，
/// 窗口中途改过大小就按比例取源块，不会把旧画面拉歪。
unsafe fn blend_snapshot(hdc: HDC, dst: RECT, cur: RECT, snap: (i32, i32), bmp: isize, t: f64) {
    let a = (t.clamp(0.0, 1.0) * 255.0).round() as u8;
    let (dw, dh) = (dst.right - dst.left, dst.bottom - dst.top);
    let (cw, ch) = (cur.right - cur.left, cur.bottom - cur.top);
    if a == 0 || dw <= 0 || dh <= 0 || cw <= 0 || ch <= 0 || snap.0 <= 0 || snap.1 <= 0 {
        return;
    }
    let fx = |v: i32| (v as f64 * snap.0 as f64 / cw as f64).round() as i32;
    let fy = |v: i32| (v as f64 * snap.1 as f64 / ch as f64).round() as i32;
    let mdc = CreateCompatibleDC(Some(hdc));
    let old = SelectObject(mdc, HGDIOBJ(bmp as *mut core::ffi::c_void));
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: a,
        AlphaFormat: 0,
    };
    let _ = AlphaBlend(
        // 门禁放行：位图缩放着色（把已解码的图铺到目标矩形），不是叠色；叠色口径仍只有 glass 一处
        hdc,
        dst.left,
        dst.top,
        dw,
        dh,
        mdc,
        fx(dst.left),
        fy(dst.top),
        (fx(dst.right) - fx(dst.left)).max(1),
        (fy(dst.bottom) - fy(dst.top)).max(1),
        bf,
    );
    let _ = SelectObject(mdc, old);
    let _ = DeleteDC(mdc);
}

/// 进场/退场/全屏三路共用的节拍：16ms 一格，走完就收摊，退场走完真正关掉。
fn start_fly_anim() {
    let tag = FLY_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_millis(16));
            if FLY_GEN.load(Ordering::SeqCst) != tag {
                return;
            }
            let mut alive = false;
            let mut closing = false;
            {
                let mut g = app_lock();
                if let Some(c) = g.as_mut() {
                    if c.enter_t < 1.0 {
                        c.enter_t = (c.enter_t + 0.016 / MOTION).min(1.0);
                        alive = true;
                    }
                    if c.chrome_t < 1.0 {
                        c.chrome_t = (c.chrome_t + 0.016 / MOTION).min(1.0);
                        alive = true;
                    }
                    if c.leaving && c.leave_t < 1.0 {
                        c.leave_t = (c.leave_t + 0.016 / MOTION).min(1.0);
                        alive = true;
                        if c.leave_t >= 1.0 {
                            closing = true;
                        }
                    }
                    if c.full_t < 1.0 {
                        c.full_t = (c.full_t + 0.016 / MOTION).min(1.0);
                        alive = true;
                        if c.full_t >= 1.0 {
                            c.full_from = None;
                        }
                    }
                }
            }
            if alive {
                kick();
            }
            if closing {
                finish_close();
                return;
            }
            if !alive {
                return;
            }
        }
    });
}

fn th() -> Option<Theme> {
    theme().lock().unwrap().clone()
}

/// 同一号字体只建一次；粗体用负数那一格记。
unsafe fn fnt(px: i32, bold: bool) -> HFONT {
    let key = px * 2 + bold as i32;
    if let Some(h) = fonts().lock().unwrap().get(&key).copied() {
        return HFONT(h as *mut core::ffi::c_void);
    }
    let f = crate::ui::fonts::ui(px, bold);
    fonts().lock().unwrap().insert(key, f.0 as isize);
    f
}

/// 1:1 一次最多解这么多像素。335 MP 那张整张解要 1.3 GB，顶到这里只留 244 MiB。
/// `XSEE_ACTUAL_MAX_MP=0` 等于不设限——拿同一张图量两种封顶前后的峰值差多少用这条路。
fn actual_max_pix() -> u64 {
    static N: OnceLock<u64> = OnceLock::new();
    *N.get_or_init(|| {
        std::env::var("XSEE_ACTUAL_MAX_MP")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map(|m| m.saturating_mul(1_000_000))
            .unwrap_or(64_000_000)
    })
}

/// 1:1 清晰区这一条要不要走。`XSEE_ACTUAL_REGION=0` 关掉，留给对照测量。
fn region_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("XSEE_ACTUAL_REGION")
            .map(|v| v != "0")
            .unwrap_or(true)
    })
}

/// 原图超过上限时，按总像素等比算出封顶盒子；没超就返回 None（1:1 照旧整张解）。
/// 按边长封顶会算错：`dec::fit` 是内切保比例，竖图会被高度顶住，
/// "8000×8000" 那种写法只解到 5333×8000 ≈ 42.7 MP。
fn capped_box(nw: u32, nh: u32) -> Option<(u32, u32)> {
    let max = actual_max_pix();
    let pix = nw as u64 * nh as u64;
    if max == 0 || pix <= max {
        return None;
    }
    let s = (max as f64 / pix as f64).sqrt();
    Some((
        ((nw as f64 * s).round() as u32).max(1),
        ((nh as f64 * s).round() as u32).max(1),
    ))
}

fn box_for(mode: Mode, cw: u32, ch: u32, nw: u32, nh: u32) -> (u32, u32) {
    match mode {
        Mode::Fit => (cw.max(1), ch.max(1)),
        Mode::Actual => capped_box(nw, nh).unwrap_or((nw, nh)),
    }
}

/// 这次出图对应的整图像素尺寸。解码还没回来时退到位图自身尺寸，别拿 0 去除。
fn base_size(v: &View) -> (f64, f64) {
    if v.nw > 0 && v.nh > 0 {
        (v.nw as f64, v.nh as f64)
    } else {
        (v.w.max(1) as f64, v.h.max(1) as f64)
    }
}

/// 整张图铺进画布的倍率：等比内接、小图不放大，和解码那一档同口径。
fn fit_zoom(aw: f64, ah: f64, nw: f64, nh: f64) -> f64 {
    (aw / nw).min(ah / nh).min(1.0)
}

/// 当前这一帧真正生效的倍率。整张态是算出来的，放大态才是手上那个数。
fn cur_zoom(c: &Cur, aw: f64, ah: f64) -> f64 {
    let (nw, nh) = base_size(&c.view);
    match c.mode {
        Mode::Fit => fit_zoom(aw, ah, nw, nh),
        Mode::Actual => c.scale,
    }
}

/// 键盘调起右键菜单时的锚点：取当前大图所在的画布中心，不沿用网格旧坐标。
pub fn ctx_anchor() -> (i32, i32) {
    let g = app_lock();
    let Some(c) = g.as_ref() else {
        return (0, 0);
    };
    let z = zones(c.rc);
    ((z.area.left + z.area.right) / 2, (z.area.top + z.area.bottom) / 2)
}

fn zones(rc: RECT) -> Zones {
    // 全屏只留图：工具条的矩形收成零宽，所有命中测试自然落空。
    if fullscreen() {
        let z = RECT {
            left: rc.left,
            top: rc.top,
            right: rc.left,
            bottom: rc.top,
        };
        return Zones {
            bar0: z,
            bar1: z,
            status: z,
            area: rc,
        };
    }
    let t = th().unwrap_or_else(|| Theme::new(&crate::theme::default_name(), "", 1.0));
    let k = t.scale;
    let b = crate::glass::body(&rc, k);
    let m = Tokens::new(k).space(Space::Md);
    let h = Tokens::new(k).bar_h();
    let none = RECT {
        left: b.left,
        top: b.top,
        right: b.left,
        bottom: b.top,
    };
    // 底坞不再自己算一枚居中胶囊：几何与主窗同源，全部问 `L.bottom.*`。
    // 通栏底条（`L.bottom.w`）左右贴到窗边、底边贴到窗底；老皮肤没写这些槽时，
    // 下面这组式子退化成原来的居中坞，一个像素都不动。
    let l = &t.layout;
    let g_b = l.bottom.gap_px(k, m);
    let e_b = l.bottom.edge_px(k, g_b);
    let dock_h = l.bottom.h_px(k, h);
    let dock_bottom = rc.bottom - e_b;
    let room = (rc.right - rc.left - e_b * 2).max((240.0 * k).round() as i32);
    let dock_w = match l.bottom.w {
        Some(_) => l.bottom.w_px(k, 650.0),
        None => b.right - b.left,
    }
    .clamp((240.0 * k).round() as i32, room);
    let dock_left = rc.left + ((rc.right - rc.left) - dock_w) / 2;
    let bar1 = RECT {
        left: dock_left,
        top: dock_bottom - dock_h,
        right: dock_left + dock_w,
        bottom: dock_bottom,
    };
    // 画布中间那一块：左右各让一条缝；上下用**同一个**缝值 `g_b`——上边贴着
    // 顶栏的下缘（`e_t + bar_h + g_t`，和编辑窗画布 `wall_t` 同一条式子），
    // 下边贴着底坞上缘。以前上边只让了一条缝 `g_b`，图会从顶栏底下穿出去顶到
    // 客户区/屏幕顶；现在和编辑窗的画布起点逐像素对齐。
    let e_t = l.top.edge_px(k, m);
    let g_t = l.top.gap_px(k, m);
    let wall_t = rc.top + e_t + l.top.h_px(k, h) + g_t;
    let wall_b = bar1.top - g_b;
    let area = RECT {
        left: rc.left + m,
        top: wall_t,
        right: (rc.right - m).max(rc.left + m + 1),
        bottom: wall_b.max(wall_t + 1),
    };
    Zones {
        bar0: none,
        bar1,
        status: none,
        area,
    }
}

pub fn is_open() -> bool {
    ON.load(Ordering::SeqCst)
}

/// 浮片压着画布的那一片（工具坞）：落在这里面的鼠标动作不吃给画布，
/// 不然点条子的空白会开始拖图、双击会被当成"看完退出"。按钮自己那份命中在前头。
fn on_strip(z: &Zones, x: i32, y: i32) -> bool {
    over(&z.bar0, x, y) || over(&z.bar1, x, y) || over(&z.status, x, y)
}

fn fullscreen() -> bool {
    !TITLED.load(Ordering::SeqCst)
}

/// 顶部自绘标题栏占多高。全屏时为 0。
/// 玻璃版里这条就是顶上那块浮片的底缘：宿主按它决定哪一段能拖着走窗口。
pub fn title_h() -> i32 {
    if !TITLED.load(Ordering::SeqCst) {
        return 0;
    }
    let k = th().map(|t| t.scale).unwrap_or(1.0);
    Tokens::new(k).space(Space::Md) + Tokens::new(k).bar_h()
}

pub fn set_titled(on: bool) {
    TITLED.store(on, Ordering::SeqCst);
}

/// 宿主铺不铺贴图墙。主程序（browse）每帧进大图分支前设真：
/// 它的 `ground_paste` 已经把主页面那张地面（含测试贴图）铺满了整窗，
/// 查看器这边就别再刷一层底色。独立窗口 `view_glass` 不设，保持有底。
pub fn set_wall_bg(on: bool) {
    WALL_BG.store(on, Ordering::SeqCst);
}

fn wall_bg() -> bool {
    WALL_BG.load(Ordering::SeqCst)
}

/// 指针出了宿主窗：大图态亮着的那颗按钮、指着的那枚箭头都收回去，
/// 收走走各自已有的补间（悬停淡出、箭头滑出）。宿主的 WM_MOUSELEAVE 转进来。
pub fn leave() {
    let mut need = false;
    {
        let mut g = app_lock();
        if let Some(c) = g.as_mut() {
            if c.hot != usize::MAX {
                c.hot = usize::MAX;
                need = true;
            }
            // 指针出了窗，果冻那枚不能一直扁着。
            if c.zoom.release() {
                need = true;
            }
            if c.nav != 0 {
                c.nav = 0;
                nav_touch();
            }
        }
    }
    if need {
        kick_chrome();
        start_vanim();
    }
}

/// 进全屏：先记下当前这一屏的视图，再改成整张图按新画布铺满。
/// 调用方要先把窗口摆成全屏、set_titled(false) 之后再叫这一个，倍率是按新画布算的。
pub fn enter_full() {
    {
        let mut g = app_lock();
        let Some(c) = g.as_mut() else { return };
        c.saved = Some((c.mode, c.scale));
        c.mode = Mode::Fit;
        c.panx = 0;
        c.pany = 0;
        c.nav = 0;
        c.nav_show = false;
        // 飞图还没落地就切全屏：交给全屏那条补间接管，别两条混着算。
        c.enter_t = 1.0;
        // 图从原来那一屏飞进全屏画布：窗口矩形是一帧换的，图补 0.22 秒。
        if c.last_img.right > c.last_img.left {
            c.full_from = Some(c.last_img);
            c.full_t = 0.0;
        } else {
            c.full_from = None;
            c.full_t = 1.0;
        }
        if let Some(h) = host() {
            c.rc = client_of(h);
        }
    }
    show(current());
    start_fly_anim();
    // 全屏里鼠标不动也把箭头亮一下：进全屏 340ms 后滑入，停 1.4 秒再收。
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(340));
        if !fullscreen() {
            return;
        }
        let show = {
            let mut g = app_lock();
            match g.as_mut() {
                Some(c) if !c.nav_show => {
                    c.nav_show = true;
                    true
                }
                _ => false,
            }
        };
        if show {
            kick();
            start_vanim();
            nav_touch();
        }
    });
}

/// 退全屏：还回进全屏前那一档倍率。位置不还——查看永远居中，
/// 按回来的画布重新摆正中（全屏里翻过图的话，旧偏移本来也不属于这张）。
pub fn exit_full() {
    slide_stop();
    {
        let mut g = app_lock();
        let Some(c) = g.as_mut() else { return };
        c.nav = 0;
        c.nav_show = false;
        c.enter_t = 1.0;
        // 图从全屏那一块飞回新窗口里：窗口框已经一帧换好了，图补 0.22 秒。
        if c.last_img.right > c.last_img.left {
            c.full_from = Some(c.last_img);
            c.full_t = 0.0;
        } else {
            c.full_from = None;
            c.full_t = 1.0;
        }
        if let Some((m, s)) = c.saved.take() {
            c.mode = m;
            c.scale = s;
        }
        // 全尺寸那一帧留在帧缓存里（2026-11-26 用户定）：全幅解出来以后切回查看模式
        // 仍按它显示，不再重新显影、画面也不会从显影版变回预览版。
        *QUICK.lock().unwrap() = None;
        if let Some(h) = host() {
            c.rc = client_of(h);
        }
        if c.mode == Mode::Actual {
            let a = zones(c.rc).area;
            if c.view.nw == 0 || c.view.nh == 0 {
                c.recenter = true;
            } else {
                center_on(c, (a.right - a.left) as f64, (a.bottom - a.top) as f64);
            }
        }
    }
    show(current());
    start_fly_anim();
}

pub fn set_host(hwnd: HWND) {
    HOST.store(hwnd.0 as isize, Ordering::SeqCst);
}

pub fn set_theme(t: &Theme) {
    // 分块字色不在 Theme 里，是皮肤文件自己那几行 `zc.`：换皮肤时一并读回来，
    // 这一扇窗才不会再画回皮肤的原色。读不到文件就当没设过。
    // 用无副作用的 `Look::of`：`Look::load` 会顺手 set_visual，皮肤设置窗里改草稿
    // 时宿主刚把草稿装进全局，这里再 load 一次就把草稿洗回盘上那套了
    // （他 2026-11-08：设置窗点页签样式，下划线动了、样张和右栏不动）。
    *look().lock().unwrap() = Look::of(&t.name);
    *theme().lock().unwrap() = Some(t.clone());
}

pub fn current() -> usize {
    app_lock().as_ref().map(|c| c.idx).unwrap_or(0)
}

pub fn total() -> usize {
    app_lock()
        .as_ref()
        .map(|c| c.files.len())
        .unwrap_or(0)
}

pub fn shown() -> Option<String> {
    app_lock()
        .as_ref()
        .and_then(|c| c.files.get(c.idx).cloned())
}

pub fn title() -> String {
    let g = app_lock();
    let Some(c) = g.as_ref() else {
        return String::new();
    };
    let name = c
        .files
        .get(c.idx)
        .and_then(|p| p.rsplit('\\').next())
        .unwrap_or("")
        .to_string();
    // 尺寸跟着文件名一起上标题：看大图的人要的就是"这张多大"，还得回列表里翻属性。
    let dim = if c.view.nw > 0 && c.view.nh > 0 {
        format!(" {}×{}", c.view.nw, c.view.nh)
    } else {
        String::new()
    };
    format!("Xsee - [{}]{} ({}/{})", name, dim, c.idx + 1, c.files.len())
}

fn set_title() {
    let t = title();
    if let Some(h) = host() {
        unsafe {
            let _ = SetWindowTextW(h, &HSTRING::from(t));
        }
    }
}

/// 界面线程只切状态、贴手上已有的画面；查尺寸、取预览、全尺寸解码全在后台。
fn show(idx: usize) {
    let ok = app_lock()
        .as_ref()
        .map(|c| idx < c.files.len())
        .unwrap_or(false);
    if !ok {
        return;
    }
    // 先查内存里有没有这张的现成帧：滚轮翻页时这一条最要紧，
    // 命中就完全不用等后台，画面立刻换。
    let hit = frame_get(idx);
    // 换了图，等待状态跟着变：命中缓存就是箭头，没命中就先把沙漏亮起来。
    sync_wait_cursor();
    let mut moved = false;
    {
        let mut g = app_lock();
        if let Some(c) = g.as_mut() {
            // 换图就回到"整张铺进窗口"，不然上一张的放大倍率会让新图只剩一角
            moved = c.idx != idx;
            if moved {
                // 记一下他这次往哪边翻：铺档那条照着这个方向先铺身前
                TIER_DIR.store(if idx > c.idx { 1 } else { -1 }, Ordering::SeqCst);
                // 锁着缩放就不回整张：下一张按当前这档倍率摆。
                // 位置不能沿用上一张的平移量——宽高不同的图用同一份偏移就不居中了，
                // 等新图尺寸到了再按这档倍率摆回正中。
                if !c.zoom_lock {
                    c.mode = Mode::Fit;
                    c.scale = 1.0;
                    c.panx = 0;
                    c.pany = 0;
                    c.recenter = false;
                } else {
                    c.recenter = c.mode == Mode::Actual;
                }
                // 排队的那一下缩放大图还没开出来就翻了页：那是给上一张点的，别算到这张头上
                c.pending_zoom = None;
                c.ms = 0.0;
                c.src_full = false;
                c.full_box = (0, 0);
                // 文件大小交给后台那条顺手问，界面线程不碰盘
                c.bytes = 0;
            }
            c.idx = idx;
            c.sel = None;
            c.drag = false;
            c.pan = None;
            // 手上这张 view 有没有真的换成新图。帧还没到的时候 c.view 还是上一张，
            // 宽高原样也是上一张的——拿它算"摆回正中"会按错的宽高落位置，而
            // recenter 只消费一次，等新帧到了也没人再摆，那张就永远偏着。
            let mut fresh = false;
            if let Some((v, full, b, ms)) = hit {
                c.view = v;
                c.src_full = full;
                c.full_box = b;
                c.ms = ms;
                fresh = true;
            }
            // 封顶那张不在 frames() 里，frame_get 永远问不到它：1:1 就再问一次槽。
            // 不问的话按下 1:1 画面停在 Fit 帧，表现成"按了没反应"。
            if c.mode == Mode::Actual {
                let path = c.files.get(idx).cloned();
                if let Some(p) = path {
                    if let Some((v, b, ms)) = big_get(&p) {
                        c.view = v;
                        c.src_full = true;
                        c.full_box = b;
                        c.ms = ms;
                        fresh = true;
                    }
                }
            }
            // 新图的帧还没到就先把待办留着，等它到了（clear_msg/quick_msg）再摆。
            if fresh {
                settle_zoom(c);
                recenter_settle(c);
            }
        }
    }
    // 停留时间只从"换了一张"那一刻开始算；缩放、改窗口尺寸不算停在新图上，
    // 该立刻按新盒子重解就重解。
    if moved {
        MOVED_AT.store(now_ms(), Ordering::SeqCst);
    }
    WANT.store(idx, Ordering::SeqCst);
    QWANT.store(idx, Ordering::SeqCst);
    REQ.fetch_add(1, Ordering::SeqCst);
    set_title();
    kick();
    quick_follow();
    follow();
    tier_follow();
}

/// 开始全屏幻灯播放。解码仍走 show() 现有的后台缓存与预取链路。
/// 竖屏显示器上横向图的旋转是自动的，见 `paint_image` 里那条 `vert`。
pub fn slide_start(secs: u32, cycle: bool) {
    slide_stop();
    let Some(h) = host() else { return };
    let start = {
        let mut g = app_lock();
        let Some(c) = g.as_mut() else { return };
        c.slide = c.files.len() > 1;
        c.slide_loop = cycle;
        c.slide
    };
    if start {
        unsafe {
            let _ = SetTimer(Some(h), TMR_SLIDE, secs.clamp(1, 3600) * 1000, None);
        }
    }
}

/// S 键：幻灯片开关。正在播就停，没播就按默认档起。
fn slide_toggle(secs: u32, cycle: bool) {
    // 先把状态读出来、放掉锁再调 start/stop：它们自己还要拿同一把锁，
    // 不能在同一表达式里让 guard 活到分支里。
    let playing = app_lock().as_ref().map(|c| c.slide).unwrap_or(false);
    if playing {
        slide_stop();
    } else {
        slide_start(secs, cycle);
    }
}

fn slide_stop() {
    if let Some(c) = app_lock().as_mut() {
        c.slide = false;
    }
    if let Some(h) = host() {
        unsafe {
            let _ = KillTimer(Some(h), TMR_SLIDE);
        }
    }
}

/// 定时器只负责切索引；非循环播到最后一张就停在当前画面。
pub fn slide_tick() {
    let next = {
        let mut g = app_lock();
        let Some(c) = g.as_mut() else { return };
        if !c.slide {
            return;
        }
        let n = c.files.len();
        if c.idx + 1 < n {
            Some(c.idx + 1)
        } else if c.slide_loop && n > 1 {
            Some(0)
        } else {
            c.slide = false;
            None
        }
    };
    if let Some(i) = next {
        show(i);
    } else {
        slide_stop();
    }
}

fn client_of(h: HWND) -> RECT {
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(h, &mut rc);
    }
    rc
}

/// 便宜帧：滚轮翻页第一眼就贴的那种。
/// 屏幕档命中直接贴；`full_max` 以内全解一次到位；再大先吃 JPEG 降档，最后才是档内预览。
/// 返回的 full 指"这张图的清晰度已经到位"，拿到 true 的那一帧就不用再等精确解码。
/// want/hwnd（emit_to）是给 RAW 真解码的低清进度帧用的：读不到预览、只能解码时
/// 半路先交一帧同脸低清上屏。预取线程传 None——图还没上屏，不 emit。
fn cheap_frame(
    path: &str,
    nw: u32,
    nh: u32,
    bw: u32,
    bh: u32,
    full_max: u64,
    emit_to: Option<(usize, HWND)>,
) -> Option<(View, bool, f64)> {
    if nw == 0 || nh == 0 {
        return None;
    }
    let t = Instant::now();
    // 查看档与全屏档同一口径：预览优先，读不到预览（没有 / 过小 / 不代表原图）
    // 才按屏幕盒子解码，不解全幅。真显影只在编辑窗口（decode_view_raw）。
    if crate::screen::wants(path, nw, nh) {
        // 档建过就是几十毫秒的事
        if let Some(v) = crate::screen::load(path, nw, nh) {
            // 要的比档还大（放大到 1:1 看细节）就不算到位，留给精确解码去解原图
            let enough = (bw.max(bh) as u64) <= (v.w.max(v.h) as u64) * 11 / 10;
            return Some((v, enough, 0.0));
        }
        // 还没建：接着往下找便宜帧，别让他对着黑屏等第一遍解码
    } else if nw as u64 * nh as u64 <= full_max {
        // 小图：decode_view 内部就是预览优先、读不到才解码；半路有低清帧顶着
        // （emit_to=Some）；预取那条不 emit，图还没上屏。
        let got = match emit_to {
            Some((want, hwnd)) => {
                let mut emit = |v: View| {
                    if QWANT.load(Ordering::SeqCst) == want {
                        let v = Arc::new(v);
                        frame_put(want, false, (bw, bh), 0.0, v.clone(), false);
                        *QUICK.lock().unwrap() = Some((want, v, false, (bw, bh), 0.0));
                        unsafe {
                            let _ = PostMessageW(Some(hwnd), WM_VQUICK, WPARAM(want), LPARAM(0));
                        }
                    }
                };
                // 看图线专用口径：没有可用预览的 RAW 半尺寸解码求快（2026-11-22 用户定）
                job::decode_view_fast(path, bw, bh, &mut emit)
            }
            None => job::decode_view_fast(path, bw, bh, &mut |_| {}),
        };
        if let Ok(v) = got {
            // RAW 真解码开着时：全屏这一帧只是机内预览/半尺寸脸，不算到位
            // （全屏要全幅）；查看模式则算到位——查看求快，半尺寸/预览已是
            // 这条线要的清晰度，follow 不必再解一遍（2026-11-26 用户定）。
            let exact = if crate::preview::is_raw(path) && crate::job::raw_dev_on() {
                !fullscreen()
            } else {
                true
            };
            return Some((v, exact, t.elapsed().as_secs_f64() * 1000.0));
        }
    }
    // 全解太慢的大图：JPEG 还有一档 DCT 降档可吃，滚过去至少看得见中间那张
    if let Some(v) = job::decode_tier(path, bw, bh) {
        return Some((v, false, t.elapsed().as_secs_f64() * 1000.0));
    }
    // 连降档也没有：只剩档内预览。预览至少要有画布三分之二大，
    // 一两百像素那种放大就是一坨糊，宁可等清晰帧。**比的是预览源自己的分辨率**，
    // 不是缩放后的尺寸——`fit` 只缩不放，拿成品去比永远过不了这一关。
    let (v, src_max) = job::embedded_view_sized(path, bw, bh)?;
    if (src_max as u64) * 3 < (bw.max(bh) as u64) * 2 {
        return None;
    }
    Some((v, false, t.elapsed().as_secs_f64() * 1000.0))
}

/// 状态栏的文件大小。后台问到了才往界面上送，界面线程不为此碰一次盘。
fn bytes_note(idx: usize, n: u64) {
    let mut need = false;
    {
        let mut g = app_lock();
        if let Some(c) = g.as_mut() {
            if c.idx == idx && c.bytes != n {
                c.bytes = n;
                need = true;
            }
        }
    }
    if need {
        kick();
    }
}

/// 粗帧那条快路。和精确解码分开，不让全尺寸解码把第一帧堵在后面。
fn quick_follow() {
    if QBUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    let Some(h) = host() else {
        QBUSY.store(false, Ordering::SeqCst);
        return;
    };
    let hp = h.0 as isize;
    std::thread::spawn(move || {
        let hwnd = HWND(hp as *mut core::ffi::c_void);
        job::init_com();
        let mut done = usize::MAX;
        loop {
            let want = QWANT.load(Ordering::SeqCst);
            if want == usize::MAX {
                break;
            }
            let snap = app_lock()
                .as_ref()
                .map(|c| (c.files.clone(), c.idx));
            let Some((files, cur)) = snap else { break };
            let Some(path) = files.get(want).cloned() else {
                break;
            };
            let (nw, nh) = job::open_size(&path).unwrap_or((1, 1));
            if cur == want {
                bytes_note(want, std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0));
            }
            let a = zones(client_of(hwnd)).area;
            // 占位粗帧只要够铺屏。跟着放大态走会按 1:1 的盒子要：实测 276 MP 的
            // JPEG 落到 DCT 半档 9034x7655，一张 278 MB，比正式那张封顶帧还贵，
            // 而它存在的意义只是"精确帧没到之前别是黑的"。
            let (bw, bh) = box_for(
                Mode::Fit,
                (a.right - a.left).max(1) as u32,
                (a.bottom - a.top).max(1) as u32,
                nw,
                nh,
            );
            done = want;
            // 已经是这张的清晰帧、盒子也盖得住：粗帧不用再出
            if frame_covers(want, (bw, bh)) {
                break;
            }
            let Some((v, full, ms)) =
                cheap_frame(&path, nw, nh, bw, bh, FULL_PIX, Some((want, hwnd)))
            else {
                // 没便宜帧可拿，交给 follow 那条再试
                break;
            };
            let v = Arc::new(v);
            // 这一路是 cheap_frame 出的预览/快速帧，不是完整解码，forced=false
            frame_put(want, full, (bw, bh), ms, v.clone(), false);
            if QWANT.load(Ordering::SeqCst) == want {
                *QUICK.lock().unwrap() = Some((want, v, full, (bw, bh), ms));
                unsafe {
                    let _ = PostMessageW(Some(hwnd), WM_VQUICK, WPARAM(want), LPARAM(0));
                }
                break;
            }
            // 解完发现已经翻过去了：这张只进缓存，接着追最新那张
        }
        QBUSY.store(false, Ordering::SeqCst);
        let w = QWANT.load(Ordering::SeqCst);
        if w != done && w != usize::MAX {
            quick_follow();
        }
    });
}

/// 离当前这张最近的、还没铺过的一格。先铺他正往前去的那一侧，再补身后的。
/// 不设半径：整条夹子都要铺，铺到尽头为止。
fn near_missing(center: usize, n: usize, dir: isize) -> Option<usize> {
    for d in 1..n {
        let (ahead, behind) = if dir >= 0 {
            (center.checked_add(d), center.checked_sub(d))
        } else {
            (center.checked_sub(d), center.checked_add(d))
        };
        for i in [ahead, behind] {
            if let Some(i) = i {
                if i < n && !skip_has(i) {
                    return Some(i);
                }
            }
        }
    }
    None
}

/// 内存预取：当前这张一解完，就把前后各 `NEAR` 张能便宜拿到的帧先解出来放着。
/// 只做现场快的那批——普通 jpg / png 全解、已经在盘上的屏幕档；
/// 要读几十 MB 原图才能建出来的档交给铺档那条线，这里一张都不碰。
fn prefetch_frames(files: &[String], center: usize, aw: u32, ah: u32, req: usize) {
    // 全屏看 RAW 时预取也得真显影，一张几百毫秒；±10 张就是几秒白烧。
    // 只把紧邻的一张先解出来，够翻过去第一眼就是真图。
    let near = if fullscreen()
        && files.get(center).is_some_and(|p| crate::preview::is_raw(p))
    {
        1
    } else {
        NEAR
    };
    for d in 1..=near {
        for i in [center.wrapping_sub(d), center + d] {
            if WANT.load(Ordering::SeqCst) != center || REQ.load(Ordering::SeqCst) != req {
                return;
            }
            if i >= files.len() || frame_has(i) {
                continue;
            }
            let Some(p) = files.get(i).cloned() else {
                return;
            };
            let (nw, nh) = job::open_size(&p).unwrap_or((1, 1));
            // 预取只负责"翻过去先看得见"，要的尺寸永远是画布那一档。
            // 跟着放大态走会按 1:1 的盒子要邻居帧：实测 276 MP 的 JPEG 在
            // DCT 降档上落到 9034x7655，一张 278 MB，±10 张还没翻就把缓存挤空。
            let (bw, bh) = box_for(Mode::Fit, aw, ah, nw, nh);
            if let Some((v, full, ms)) = cheap_frame(&p, nw, nh, bw, bh, PREFETCH_PIX, None) {
                frame_put(i, full, (bw, bh), ms, Arc::new(v), false);
            }
        }
    }
}

/// 铺档线程：不追当前这张，只把整条夹子里 hdr / exr / 大 tif / 大 psd 的屏幕档
/// 一张接一张建完——建好之后翻到就是几十毫秒，滚多快都看得见画面。
/// 让路只认一条：当前这张还没上屏就不动。铺档是锦上添花，不该跟它抢磁头。
fn tier_follow() {
    if TBUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        job::init_com();
        tier_work();
        TBUSY.store(false, Ordering::SeqCst);
    });
}

/// 铺档线程干的活：一张接一张把整条夹子的屏幕档建完。
fn tier_work() {
    loop {
        if !is_open() {
            return;
        }
        let shown = app_lock()
            .as_ref()
            .map(|c| frame_has(c.idx))
            .unwrap_or(false);
        if !shown || DECODING.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(60));
            continue;
        }
        let Some((files, cur)) = app_lock()
            .as_ref()
            .map(|c| (c.files.clone(), c.idx))
        else {
            return;
        };
        let Some(i) = near_missing(cur, files.len(), TIER_DIR.load(Ordering::SeqCst)) else {
            // 整条夹子都铺过了：守着，等他换夹子
            std::thread::sleep(Duration::from_millis(400));
            continue;
        };
        let Some(p) = files.get(i).cloned() else {
            return;
        };
        let (nw, nh) = job::open_size(&p).unwrap_or((1, 1));
        // 不值得提前读盘的、档已经在盘上的，都算处理过了
        if !crate::screen::wants(&p, nw, nh) || crate::screen::on_disk(&p, nw, nh) {
            skip_note(i);
            continue;
        }
        let (bw, bh) = crate::screen::box_of(nw, nh);
        if let Ok(v) = job::decode_view(&p, bw, bh) {
            crate::screen::save(&p, &v);
        }
        skip_note(i);
    }
}

/// 解码慢的几种格式：全幅解一次就到处复用（2026-11-26 用户定）。
/// PSD/TIFF/HDR/EXR/RAW 与**所有尺寸**的 PNG 都算（PNG 按用户要求不分大小，
/// 2026-11-26）；JPG/WebP/BMP 这类百毫秒级的按盒子解更省内存，
/// 重解也不值一提，不进这一档。
fn slow_decode(path: &str) -> bool {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "png" | "psd" | "psb" | "tif" | "tiff" | "exr" | "hdr" => true,
        _ => crate::preview::is_raw(path),
    }
}

/// 精确解码线程。先等停留，再做当前这张；停够了再补邻居。
/// 抢不到 BUSY 就说明有人还在跑，他收尾时会重看 WANT，不用再起一个。
fn follow() {
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    let Some(h) = host() else {
        BUSY.store(false, Ordering::SeqCst);
        return;
    };
    let hp = h.0 as isize;
    std::thread::spawn(move || {
        let hwnd = HWND(hp as *mut core::ffi::c_void);
        job::init_com();
        let mut done = usize::MAX;
        // 这一趟是按哪次请求算的盒子。缩放、框选放大不改 WANT，只改倍率和盒子，
        // 收尾只比 WANT 会把它们当成"没新活"，所以连请求代数一起比。
        let mut req = REQ.load(Ordering::SeqCst);
        'outer: loop {
            let want = WANT.load(Ordering::SeqCst);
            if want == usize::MAX {
                break;
            }
            req = REQ.load(Ordering::SeqCst);
            let snap = app_lock()
                .as_ref()
                .map(|c| (c.files.clone(), c.mode));
            let Some((files, mode)) = snap else { break };
            let Some(path) = files.get(want).cloned() else {
                break;
            };
            let (nw, nh) = job::open_size(&path).unwrap_or((1, 1));
            let a = zones(client_of(hwnd)).area;
            let aw = (a.right - a.left).max(1) as u32;
            let ah = (a.bottom - a.top).max(1) as u32;
            let (mut bw, mut bh) = box_for(mode, aw, ah, nw, nh);
            // 适应窗口这一档的显示尺寸：慢格式下面会被换成原尺寸解码，
            // 先留一手给「解完顺手预缩显示副本」用（省掉界面线程第一次现算）。
            let (fit_bw, fit_bh) = (bw, bh);
            // 1:1 被上限砍过的这一张，不能被屏幕档顶替：档比封顶盒还小，
            // 顶上来等于按下 1:1 只拿到一张屏幕档。
            let capped = mode == Mode::Actual && capped_box(nw, nh).is_some();
            // 屏幕档那几种：要的像素不超过档能给的，就一律用档——翻页、适应窗口
            // 都不该为这种图去读整份原图。一旦放大到 1:1（要的比档大），才按盒子解码。
            // 查看档与全屏档同一口径：屏幕档/档内预览优先，读不到才解码。
            let screen = crate::screen::wants(&path, nw, nh);
            let tier = crate::screen::box_of(nw, nh);
            if !capped && screen && bw.max(bh) <= tier.0.max(tier.1) {
                (bw, bh) = tier;
            }
            // 解码慢的格式在**全屏**下按原尺寸解一次（渐进帧照交），不按画布盒
            // 解半尺寸。查看模式仍按画布盒解（半尺寸，快）；一旦全屏解出过全幅
            // 帧，之后查看模式与全屏都由 frame_covers 复用那张，不再重解。
            // JPG/WebP/BMP 这类百毫秒级的全屏也仍按盒子解。
            // 超过 1:1 上限（64MP）的同样按盒子解，不为此分配几百 MB。
            if fullscreen() && slow_decode(&path) && capped_box(nw, nh).is_none() {
                (bw, bh) = (nw, nh);
            }
            done = want;
            // 盘上已经有这一档的屏幕档：那张本来就是同一档的成品，再解一遍原图
            // 只是白烧几百毫秒，还顺手跟铺档、缩略图那几条抢内存带宽。
            if !capped && screen && (bw, bh) == tier && !frame_covers(want, (bw, bh)) {
                if let Some(v) = crate::screen::load(&path, nw, nh) {
                    frame_put(want, true, (bw, bh), 0.0, Arc::new(v), false);
                    if WANT.load(Ordering::SeqCst) == want && REQ.load(Ordering::SeqCst) == req {
                        unsafe {
                            let _ = PostMessageW(Some(hwnd), WM_VCLEAR, WPARAM(want), LPARAM(0));
                        }
                    }
                }
            }
            // 没有这一盒子的清晰帧就走一遍 decode_view：内部预览优先，
            // 读不到预览才按屏幕盒子解码。封顶 1:1 已有大帧则不重复解。
            // 没有盖得住这一盒子的清晰帧才解：全尺寸那一帧在适应窗口、全屏、1:1
            // 三处共用，来回切模式不重算、画面不跳。
            if !frame_covers(want, (bw, bh)) && !(capped && big_has(&path)) {
                // 先等停留够 150 毫秒：滚轮一路拨过去的时候一张精解都不做
                loop {
                    // 等停留的时候被要求换盒子（缩放/框选）：重算盒子，别按旧的解
                    if WANT.load(Ordering::SeqCst) != want || REQ.load(Ordering::SeqCst) != req {
                        continue 'outer;
                    }
                    let idle = idle_ms();
                    if idle >= FULL_WAIT_MS {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis((FULL_WAIT_MS - idle).min(30)));
                }
                let t = Instant::now();
                // 挂个牌子让铺档那条别在这 1~2 秒里跟它抢磁头
                DECODING.store(true, Ordering::SeqCst);
                // 看图一律预览优先（秒回），读不到预览才按屏幕盒子解码。
                // 解码中途先交低清帧顶着；封顶 1:1 也边解边上屏：pngfast 会交
                // 低清预览帧（每解出约 1/12 高一张），解完再用 1:1 原图盖掉，
                // 不用对着转圈干等一秒。
                // 粗帧必须走 QUICK + WM_VQUICK：WM_VCLEAR 那条只收 full=true 的
                // 精确帧，从这里塞 full=false 会被 clear_msg 直接丢掉，屏上什么都不会长。
                let mut emit = |v: View| {
                    let v = Arc::new(v);
                    frame_put(want, false, (bw, bh), 0.0, v.clone(), false);
                    if WANT.load(Ordering::SeqCst) == want && REQ.load(Ordering::SeqCst) == req {
                        *QUICK.lock().unwrap() = Some((want, v, false, (bw, bh), 0.0));
                        unsafe {
                            let _ = PostMessageW(Some(hwnd), WM_VQUICK, WPARAM(want), LPARAM(0));
                        }
                    }
                };
                // 全屏 / 实际尺寸：RAW 按原尺寸全解码（不拿机内预览顶、不钳半尺寸），
                // 与 hdr/exr 的口径一致；封顶过（>actual_max）的仍按封顶盒子解。
                // 查看模式（窗口内适应窗口）仍按画布盒解，半尺寸求快（用户 2026-11-26 定）。
                let raw_full = crate::preview::is_raw(&path)
                    && job::raw_dev_on()
                    && !capped
                    && (fullscreen() || mode == Mode::Actual);
                let (rbw, rbh) = if raw_full { (0, 0) } else { (bw, bh) };
                // 查看模式（窗口内适应窗口）按半尺寸求快：走 decode_view_fast，
                // RAW 会先吃机内预览、读不到才钳半尺寸显影；其它格式两条口径一致。
                // 全屏与实际尺寸仍走 decode_view_actual（RAW 全幅）。
                let got = if !fullscreen() && mode == Mode::Fit {
                    job::decode_view_fast(&path, bw, bh, &mut emit)
                } else {
                    job::decode_view_actual(&path, rbw, rbh, &mut emit)
                };
                DECODING.store(false, Ordering::SeqCst);
                let Ok(v) = got else {
                    // 这张解不开就收手，别让收尾把它当成没处理而一直重试
                    break;
                };
                let ms = t.elapsed().as_secs_f64() * 1000.0;
                let v = Arc::new(v);
                // 封顶帧进单槽，不进 frames()：244 MiB 一张，混进共享缓存会
                // 把同图的 Fit 帧按"最清楚"取走，还会按最老淘汰挤空普通翻页的帧。
                if capped {
                    big_put(&path, (bw, bh), ms, v.clone());
                } else {
                    // 这一帧是 follow 走完整解码路径等停留解出来的，标 forced=true：
                    // 选帧时优先于预览帧，也不会被 quick 那路的预览帧覆盖回去。
                    frame_put(want, true, (bw, bh), ms, v.clone(), true);
                }
                let still =
                    WANT.load(Ordering::SeqCst) == want && REQ.load(Ordering::SeqCst) == req;
                // 全幅帧要在屏幕里缩到一半以下时，顺手在这条后台线程里预缩一份
                // 显示副本：界面线程第一次画就不用现做那几十毫秒的面积平均。
                if mode == Mode::Fit
                    && !capped
                    && v.w as i64 >= fit_bw as i64 * 2
                    && v.h as i64 >= fit_bh as i64 * 2
                {
                    let _ = disp_view(&v, fit_bw as i32, fit_bh as i32);
                }
                if still {
                    unsafe {
                        let _ = PostMessageW(Some(hwnd), WM_VCLEAR, WPARAM(want), LPARAM(0));
                    }
                }
                // 存档那步（JPEG 编码 + 写盘，实测 8K 那张要 0.19 秒）放到第一帧
                // 上屏之后：别让"下次再来能秒开"的准备堵住"这一次先看见"。
                // 只有按档那一档解出来的才存：放大态解的是 4096 的原图，
                // 键却还挂着档的尺寸，存进去就是一张体积翻倍、名字对不上的档。
                if screen && (bw, bh) == tier {
                    crate::screen::save(&path, &v);
                }
                if !still {
                    continue 'outer;
                }
            }
            // 清晰区：封顶帧已经贴上去了，再按当前看到的那块补一层真 1:1。
            // 放在这一张的活干完之后，不跟封顶帧抢同一次解码窗口。
            if capped {
                if let Some(rc) = region_ask(hwnd, &path) {
                    if !reg_ok(&path, rc) {
                        DECODING.store(true, Ordering::SeqCst);
                        let got = job::decode_region(
                            &path,
                            rc.0.max(0) as u32,
                            rc.1.max(0) as u32,
                            rc.2.max(1) as u32,
                            rc.3.max(1) as u32,
                        );
                        DECODING.store(false, Ordering::SeqCst);
                        if let Some(v) = got {
                            reg_put(&path, rc, v);
                            if WANT.load(Ordering::SeqCst) == want {
                                unsafe {
                                    let _ = PostMessageW(
                                        Some(hwnd),
                                        WM_VCLEAR,
                                        WPARAM(want),
                                        LPARAM(0),
                                    );
                                }
                            }
                        }
                    }
                } else {
                    reg_clear();
                }
            }
            // 这张到位了、邻居也铺过一轮，就没有还能干的事：退出等下一次翻页。
            // 不退的话这里会拿同一张已到位的帧空转，把一颗核烧满。
            prefetch_frames(&files, want, aw, ah, req);
            break;
        }
        BUSY.store(false, Ordering::SeqCst);
        if WANT.load(Ordering::SeqCst) != done || REQ.load(Ordering::SeqCst) != req {
            follow();
        }
    });
}

/// 帧到了才换画面；已经翻到别张就丢弃（帧留在缓存里，翻回去不用重解）。
pub fn clear_msg(idx: usize) -> bool {
    let hit = frame_get(idx);
    let mut g = app_lock();
    let Some(c) = g.as_mut() else { return false };
    if c.idx != idx {
        return false;
    }
    // 封顶那张只待在单槽里，frames() 问不到它：这时候 frame_get 拿回来的还是
    // Fit 帧，直接贴上去就是"按了 1:1 画面不动"。1:1 态先问槽。
    if c.mode == Mode::Actual {
        if let Some(p) = c.files.get(idx).cloned() {
            if let Some((v, b, ms)) = big_get(&p) {
                c.view = v;
                c.ms = ms;
                c.src_full = true;
                c.full_box = b;
                settle_zoom(c);
                recenter_settle(c);
                drop(g);
                set_title();
                return true;
            }
        }
    }
    // 粗帧走 WM_VQUICK 那条，这条只接精确帧
    let Some((view, full, b, ms)) = hit else {
        return false;
    };
    if !full {
        return false;
    }
    c.view = view;
    c.ms = ms;
    c.src_full = true;
    c.full_box = b;
    settle_zoom(c);
    recenter_settle(c);
    drop(g);
    set_title();
    true
}

pub fn quick_msg(idx: usize) -> bool {
    if current() != idx {
        return false;
    }
    let Some((v, full, b, ms)) = QUICK
        .lock()
        .unwrap()
        .take_if(|q| q.0 == idx)
        .map(|q| (q.1, q.2, q.3, q.4))
    else {
        return false;
    };
    let mut g = app_lock();
    let Some(c) = g.as_mut() else { return false };
    // 清晰帧已经贴上去了，晚到的粗帧不能再把画面盖回糊的
    if c.src_full && !full {
        return false;
    }
    c.view = v;
    c.ms = ms;
    c.src_full = full;
    c.full_box = b;
    settle_zoom(c);
    recenter_settle(c);
    true
}

fn fmt_size(n: u64) -> String {
    const U: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < 3 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

// ---------------------------------------------------------------- 绘制

unsafe fn fill(hdc: HDC, r: &RECT, c: u32) {
    let b = CreateSolidBrush(cref(c));
    let _ = FillRect(hdc, r, b);
    let _ = DeleteObject(HGDIOBJ(b.0));
}

unsafe fn vline(hdc: HDC, x: i32, y0: i32, y1: i32, c: u32) {
    fill(
        hdc,
        &RECT {
            left: x,
            top: y0,
            right: x + 1,
            bottom: y1.max(y0 + 1),
        },
        c,
    );
}



/// 圆角框。w 是笔宽：GDI 的笔压在路径正中，要让它整条落在 r 里面，
/// 传进来的 r 得先往里缩 w / 2。

/// 画字与量字转给统一层，编辑窗与主窗同一份口径。
/// 这一窗给字宽留了 8 的下限（空字串也要占一格），留在调用侧。
unsafe fn txt(hdc: HDC, r: &RECT, s: &str, c: u32, font: HFONT, extra: DRAW_TEXT_FORMAT) {
    crate::ui::paint_gdi::text(hdc, r, s, c, font, extra);
}

unsafe fn text_w(hdc: HDC, s: &str, font: HFONT) -> i32 {
    crate::ui::paint_gdi::measure(hdc, s, font).0.max(8)
}

/// 全尺寸帧缩到屏幕大小用的显示副本，只留一张。
/// GDI 的 HALFTONE 大倍率缩小会把高频噪点/摩尔纹留在画面上（他 2026-11-26 报
/// "缩到屏幕那么大或更小时有噪点"），这里先按帐篷核做一遍面积平均，再 1:1 贴上。
/// 按源帧 Arc 与目标尺寸对账：换图、改窗口大小才重做，平移/重绘都吃缓存。
struct DispView {
    src: Arc<View>,
    w: i32,
    h: i32,
    view: Arc<View>,
}

static DISP: OnceLock<Mutex<Option<DispView>>> = OnceLock::new();

fn disp() -> &'static Mutex<Option<DispView>> {
    DISP.get_or_init(|| Mutex::new(None))
}

/// 取（或现做）这张全尺寸帧按 (dw,dh) 缩好的显示副本。
/// 目标尺寸按 128 像素一档取整：拖窗口 / 连续滚轮缩放时不会每改几像素就重做一遍。
fn disp_view(src: &Arc<View>, dw: i32, dh: i32) -> Option<Arc<View>> {
    if dw <= 0 || dh <= 0 {
        return None;
    }
    let qw = (((dw as u32).saturating_add(127)) / 128) * 128;
    let qh = (((dh as u32).saturating_add(127)) / 128) * 128;
    let (qw, qh) = (qw.min(src.w).max(1), qh.min(src.h).max(1));
    {
        let g = disp().lock().unwrap();
        if let Some(d) = g.as_ref() {
            if d.w as u32 == qw && d.h as u32 == qh && Arc::ptr_eq(&d.src, src) {
                return Some(d.view.clone());
            }
        }
    }
    let v = Arc::new(job::resize_view(src, qw, qh)?);
    *disp().lock().unwrap() = Some(DispView {
        src: src.clone(),
        w: qw as i32,
        h: qh as i32,
        view: v.clone(),
    });
    Some(v)
}

/// 竖屏幻灯的旋转副本缓存。key 与 `disp_view` 同一档：源指针 + 量化后的目标尺寸。
static ROT: OnceLock<Mutex<Option<DispView>>> = OnceLock::new();

fn rot() -> &'static Mutex<Option<DispView>> {
    ROT.get_or_init(|| Mutex::new(None))
}

/// 顺时针转 90°。像素是 BGRA 四字节一组，整组搬，不拆通道。
/// 转后宽高互换；`nw`/`nh` 是整图像素尺寸，也一并换，状态栏的「原图 4000×3000」才跟着转过来。
fn rot90(v: &View) -> View {
    let (w, h) = (v.w as usize, v.h as usize);
    let mut px = vec![0u8; w * h * 4];
    // 顺时针：源 (sx,sy) → 目标 (h-1-sy, sx)。目标宽 = 源高、目标高 = 源宽。
    for y in 0..w {
        // y 是目标行（= 源列 sx），目标每行 h 个像素。
        let row = y * h * 4;
        for x in 0..h {
            let s = ((h - 1 - x) * w + y) * 4;
            let d = row + x * 4;
            px[d..d + 4].copy_from_slice(&v.px[s..s + 4]);
        }
    }
    View {
        w: v.h,
        h: v.w,
        nw: v.nh,
        nh: v.nw,
        px,
    }
}

/// 竖屏幻灯：把这张图转 90° 摆成竖向，并缩到 (dw,dh) 那块屏幕。
/// 先缩后转——转的是屏幕那么大的一块（约两百万像素），不是原图 6000×4000；
/// 目标尺寸同样按 128 一档取整，尺寸没跨档就直接吃缓存。
fn rot_view(src: &Arc<View>, dw: i32, dh: i32) -> Option<Arc<View>> {
    if dw <= 0 || dh <= 0 {
        return None;
    }
    let qw = (((dw as u32).saturating_add(127)) / 128) * 128;
    let qh = (((dh as u32).saturating_add(127)) / 128) * 128;
    {
        let g = rot().lock().unwrap();
        if let Some(d) = g.as_ref() {
            if d.w as u32 == qw && d.h as u32 == qh && Arc::ptr_eq(&d.src, src) {
                return Some(d.view.clone());
            }
        }
    }
    // 缩图的中间尺寸是"转后尺寸的高宽互换"，且不放大小源（放大的那一步交给 dib）。
    let (mw, mh) = (qh.min(src.h).max(1), qw.min(src.w).max(1));
    let mid = if (src.w, src.h) == (mw, mh) {
        src.clone()
    } else {
        Arc::new(job::resize_view(src, mw, mh)?)
    };
    let rv = Arc::new(rot90(&mid));
    *rot().lock().unwrap() = Some(DispView {
        src: src.clone(),
        w: qw as i32,
        h: qh as i32,
        view: rv.clone(),
    });
    Some(rv)
}

unsafe fn dib(hdc: HDC, dst: &RECT, src: &View) {
    dib_crop(hdc, dst, src, (0, 0, src.w as i32, src.h as i32));
}

/// 只铺源图里的一块（cover 裁剪用）。`crop` 是源像素坐标。
unsafe fn dib_crop(hdc: HDC, dst: &RECT, src: &View, crop: (i32, i32, i32, i32)) {
    if src.w == 0 || src.h == 0 || dst.right <= dst.left || dst.bottom <= dst.top {
        return;
    }
    let (sx, sy, sw, sh) = crop;
    if sw <= 0 || sh <= 0 {
        return;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: src.w as i32,
            biHeight: -(src.h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let _ = SetStretchBltMode(hdc, HALFTONE);
    let mut org = POINT::default();
    let _ = SetBrushOrgEx(hdc, 0, 0, Some(&mut org));
    let _ = StretchDIBits(
        hdc,
        dst.left,
        dst.top,
        dst.right - dst.left,
        dst.bottom - dst.top,
        sx,
        sy,
        sw,
        sh,
        Some(src.px.as_ptr() as *const core::ffi::c_void),
        &bmi,
        DIB_RGB_COLORS,
        SRCCOPY,
    );
}

/// 把整张图"盖"进 dst：短的那一边先贴满，长出来的两头裁掉。
unsafe fn dib_cover(hdc: HDC, dst: &RECT, src: &View) {
    let (dw, dh) = (dst.right - dst.left, dst.bottom - dst.top);
    if dw <= 0 || dh <= 0 || src.w == 0 || src.h == 0 {
        return;
    }
    // 源图哪一边多出来就裁哪一边：目标更宽 → 裁源图高度，反之裁宽度。
    let (sw, sh) = (src.w as f64, src.h as f64);
    let (cw, ch) = if dw as f64 * sh >= dh as f64 * sw {
        (sw, (sw * dh as f64 / dw as f64).min(sh))
    } else {
        ((sh * dw as f64 / dh as f64).min(sw), sh)
    };
    let sx = ((sw - cw) / 2.0).round() as i32;
    let sy = ((sh - ch) / 2.0).round() as i32;
    dib_crop(
        hdc,
        dst,
        src,
        (sx, sy, cw.round() as i32, ch.round() as i32),
    );
}

/// 底坞：矩形、圆角、描边、落地影全部取主窗底栏同一套布局槽（`L.bottom.*` /
/// `L.slots.bottom`），通栏皮肤就是贴边通栏的一条，不再自己算居中胶囊。
/// 指针压到哪一枚，那一枚的图标原地放大、头顶浮出名字气泡——和主窗那一条走的是同一个接口
/// （xsee_host::iconzoom，2026-11-03 他照 macOS 坞改的口）。
/// `room` 是客户区：气泡不许越到窗口外面去。
unsafe fn paint_bar(hdc: HDC, row: u32, r: RECT, room: &RECT) {
    let t0 = th().unwrap();
    // 工具栏这一块的小字比正文小一号，和主窗口 zone(Z_BAR) 取的是同一档。
    let lk = look().lock().unwrap().clone();
    let t = crate::theme::zone_theme(&t0, &lk, crate::theme::Z_BAR);
    let s = &t.skin;
    let k = t.scale;
    let p = crate::glass::pal(s);
    let (bar_px, _bar_bold) = t.zf[crate::theme::Z_BAR];
    let font = fnt(bar_px, false);
    // 内衬、钮高、钮圆角全部问主窗底坞那几个槽；老皮肤没写就退回原来那组数。
    let pxk = |v: f64| (v * k).round() as i32;
    let bslot = &t.layout.slots.bottom;
    let pad = bslot.pad_l.map(pxk).unwrap_or((8.0 * k).round() as i32);
    let bh = bslot
        .item("icon")
        .and_then(|i| i.h)
        .map(pxk)
        .unwrap_or(Tokens::new(k).item_side());
    let bp = (11.0 * k).round() as i32;
    let isz = Tokens::new(k).icon_fit(bh);
    // 底坞按钮图标之间的缝：基准 4 设计像素，再叠 `g.icon` 超过 18 的那一截。
    let gp = Tokens::new(k).icon_gap(4.0).max(1);
    // 分隔线的高与左右留白全软件只有一份：`glass::vsep_metrics`（稿子档 .dsep，
    // 18 高、左右各 8；2026-11-29 撤掉按 `sf.frame` 分的第二档 24/各 5，六张
    // frame=1 皮肤在这里一起归队）。占宽 `sepw` 必须跟实排用同一组数，
    // 否则算总宽与实际排出来的位置对不上，整条坞会左右偏。
    // 线宽仍是这支线自己的 1 物理像素——那不是两档口径，别并进 `rule_lw`。
    let clean = crate::frame::style().is_none();
    let (vsep_cell, vsep_lw, seph) = crate::glass::vsep_metrics(&t, false);
    let sepm = (vsep_cell - vsep_lw) / 2;
    let sepw = (1.0 * k).round().max(1.0) as i32 + sepm * 2;
    let painter = ICON_FN.load(Ordering::SeqCst);
    let (hot_i, _bar_t, pin) = {
        let g = app_lock();
        g.as_ref()
            .map(|c| (c.hot, c.bar_t, c.hover_pin))
            .unwrap_or((usize::MAX, 0.0, iconzoom::NONE))
    };
    let w_icon = |_: &Btn| (bp * 2 + isz).max(bh);
    // 底坞本体：和主窗 `paint_bar` 同一套配方——面走 `of`（与右键菜单同一支
    // `sf.tint` + `sf.opacity` 真 alpha），实底/平底通栏走 `pane_slab(.., TOP)`，
    // 浮起皮肤走 `pane_clear`；圆角、描边、落地影都取 `L.bottom.*`。
    let dp = {
        let mut p = crate::glass::of(s, k);
        p.radius = t
            .layout
            .bottom
            .radius_px(k, r.bottom - r.top, Tokens::new(k).radius_of());
        if !t.layout.bottom.float() {
            p.lift = 0;
        }
        if t.layout.bottom.stroke() == 0 {
            p.edge = 0;
        } else {
            p.edge = crate::glass::edge_color(s);
        }
        p
    };
    if !t.layout.bottom.float() {
        crate::glass::pane_slab(hdc, &r, &dp, crate::glass::Sides::TOP);
    } else {
        crate::glass::pane_clear(hdc, &r, &dp);
    }
    let pane = p.pane;
    let nby = r.top + (r.bottom - r.top - bh) / 2;
    // 悬停底块已撤：图标悬停只换颜色，不再另铺一层面。
    // 图标组在栏内水平居中：先量这一行可见项的总宽（项宽 + 项间距 + 分隔占宽），
    // 再令起点 = 栏左缘 + (栏宽 - 总宽)/2。`pad` 只作窄栏兜底，不再是起排位。
    let items: Vec<&Btn> = BTNS.iter().filter(|b| b.row == row).collect();
    let nsep = items.iter().filter(|b| b.sep).count() as i32;
    let items_w = items.iter().map(|b| w_icon(b)).sum::<i32>()
        + (items.len() as i32 - 1).max(0) * gp
        + nsep * sepw;
    let mut x = r.left + ((r.right - r.left - items_w) / 2).max(pad);
    let mut btns: Vec<(usize, RECT, bool)> = Vec::new();
    for (i, b) in BTNS.iter().enumerate() {
        if b.row != row {
            continue;
        }
        if b.sep {
            // 线色与主窗底坞同一判据：稿子档取结构线 `line`，老皮肤仍是本色掺 0.14。
            let sy0 = r.top + (r.bottom - r.top - seph) / 2;
            let lc = if clean { s.line } else { p.tint(pane, 0.14) };
            vline(hdc, x + sepm, sy0, sy0 + seph, lc);
            x += sepw;
        }
        let w = w_icon(b);
        let br = RECT {
            left: x,
            top: nby,
            right: x + w,
            bottom: nby + bh,
        };
        let kk = iconzoom::key(iconzoom::GRP_VDOCK, i as u64);
        let ishot = hot_i == i || pin == kk;
        // 图标悬停只换图标与文字颜色，不垫底块。
        let bg = pane;
        // 图标与文字同色，悬停一律转皮肤主色（和主窗口左栏/底坞同一套色阶）。
        let fg = if ishot {
            s.acc
        } else {
            s.bar(crate::theme::B_VIEWER)
        };
        // 图标走三态入口：常态黑档、悬停主题色（文字仍按原档，不跟着变）。
        let iic = icon_ink(
            &s,
            if ishot {
                crate::ui::control::Fill::Hover
            } else {
                crate::ui::control::Fill::Normal
            },
            bg,
        );
        if painter != 0 {
            // 放大 + 头顶那枚名字气泡全部交给 iconzoom：这里只报静止方块在哪、这一枚叫
            // 什么、压没压着，接口回这一帧该用的方块。进度记在 Ctl 的那枚 Sheet 里，
            // 所以每一枚单独取一次短锁——画的时候不长期握着它。
            let (gx, gy, gw, gh) = {
                let mut g = app_lock();
                match g.as_mut() {
                    Some(c) => {
                        // 探针钉住的那一枚：进度直接顶到放大到底那一档，不等动画帧。
                        if pin == kk {
                            c.zoom.pin(kk);
                        }
                        iconzoom::hook(
                            &mut c.zoom,
                            hdc,
                            s,
                            iconzoom::GRP_VDOCK,
                            i as u64,
                            (
                                (br.left + br.right - isz) / 2,
                                (br.top + br.bottom - isz) / 2,
                                isz,
                            ),
                            b.label,
                            font,
                            k,
                            iconzoom::Side::Above,
                            room,
                            ishot,
                        )
                    }
                    None => (
                        (br.left + br.right - isz) / 2,
                        (br.top + br.bottom - isz) / 2,
                        isz,
                        isz,
                    ),
                }
            };
            let f: IconFn = std::mem::transmute::<usize, IconFn>(painter);
            f(hdc, b.icon, gx, gy, gw, gh, iic, bg);
        } else {
            txt(
                hdc,
                &br,
                b.label,
                fg,
                font,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }
        btns.push((i, br, ishot));
        x = br.right + gp;
    }
    if let Some(c) = app_lock().as_mut() {
        for (i, br, hot) in btns {
            c.ui.add(
                i,
                crate::ui::control::Role::DockItem,
                crate::ui::control::Variant::Plain,
                br,
                crate::ui::control::State {
                    hover: hot,
                    ..crate::ui::control::State::default()
                },
            );
        }
    }
    // 底坞右端的目录计数：第几张 / 本目录总张数。位置、字体、字号、颜色严格照目录模式
    // 下栏那句「N 项 · 已选 M」（browse.rs paint_bar）：贴 r.right - pad 右对齐、垂直居中，
    // 字体取 Z_BAR 那一档（字面走皮肤 face、字号 zf[Z_BAR].0、字重 std_bold），
    // 颜色走 TextRole::Faint（已由 zone_theme(Z_BAR) 套过皮肤分块色），全部受皮肤控制。
    if row == 0 {
        let info = format!("{}/{}", current() + 1, total());
        let (px, bold) = t.zf[crate::theme::Z_BAR];
        let face = lk.face();
        let info_font = crate::ui::fonts::make(&face, px, bold);
        let iw = text_w(hdc, &info, info_font);
        let ir = RECT {
            left: (r.right - pad - iw).max(r.left + pad),
            top: r.top,
            right: r.right - pad,
            bottom: r.bottom,
        };
        txt(
            hdc,
            &ir,
            &info,
            s.text(TextRole::Faint),
            info_font,
            DT_RIGHT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
        );
        let _ = windows::Win32::Graphics::Gdi::DeleteObject(HGDIOBJ(info_font.0));
    }
}

/// 状态条按新布局撤掉了（他要求只留标题栏和工具栏）；函数先留着，
/// 里面那几条 1:1 上限的口径将来要搬到标题栏解释，别顺手删了口径。
#[allow(dead_code)]
unsafe fn paint_status(hdc: HDC, sr: RECT) {
    let t = th().unwrap();
    let s = &t.skin;
    // 状态这一条也是浮片：底、边、影走主窗口同一套玻璃。
    crate::glass::pane(hdc, &sr, &crate::glass::of(s, t.scale));
    let (idx, n, ms, name, bytes, nw, nh, cap, sharp) = {
        let g = app_lock();
        match g.as_ref() {
            Some(c) => {
                // 手上这张清晰帧的盒子比原图小，就是被 1:1 上限砍过：这一条必须
                // 写在界面上，不然"按了 100% 却没到 100%"就成了悄悄降质。
                let cap = if c.mode == Mode::Actual && c.src_full && c.full_box != (0, 0) {
                    let (bw, bh) = c.full_box;
                    if (bw as u64) * (bh as u64) < (c.view.nw as u64) * (c.view.nh as u64) {
                        Some((bw, bh))
                    } else {
                        None
                    }
                } else {
                    None
                };
                let sharp = cap.is_some()
                    && reg().lock().unwrap().as_ref().is_some_and(|r| {
                        c.files.get(c.idx).map(|p| p.as_str()) == Some(r.path.as_str())
                    });
                (
                    c.idx,
                    c.files.len(),
                    c.ms,
                    c.files
                        .get(c.idx)
                        .and_then(|p| p.rsplit('\\').next())
                        .unwrap_or("")
                        .to_string(),
                    c.bytes,
                    c.view.nw,
                    c.view.nh,
                    cap,
                    sharp,
                )
            }
            None => (0, 0, 0.0, String::new(), 0, 0, 0, None, false),
        }
    };
    let f = fnt(t.font_sm, false);
    let pad = (6.0 * t.scale) as i32;
    let left = format!("{}/{}", idx + 1, n);
    let r = RECT {
        left: sr.left + pad,
        top: sr.top,
        right: sr.left + pad + 90,
        bottom: sr.bottom,
    };
    txt(hdc, &r, &left, s.ink, f, DT_VCENTER | DT_SINGLELINE);
    // 像素尺寸、文件大小、解码耗时挪到状态栏右边：右侧那一栏已经按他要求撤掉了
    let mut meta: Vec<String> = Vec::new();
    // 解码还在跑（精帧或便宜帧）就在状态栏亮一句，别让人以为界面没反应。
    // RAW 全幅显影要几秒，低清帧到了这张"显影中…"还留着，直到正片换上。
    if BUSY.load(Ordering::SeqCst) {
        meta.push("显影中…".to_string());
    } else if QBUSY.load(Ordering::SeqCst) {
        meta.push("载入中…".to_string());
    }
    if nw > 0 && nh > 0 {
        meta.push(format!("{nw} x {nh}"));
    }
    if let Some((bw, bh)) = cap {
        // 帧比原图小，屏上这一档相当于把整张缩小了 1/bw 倍，不是放大
        let f = bw as f64 / nw.max(1) as f64;
        let mp = actual_max_pix() / 1_000_000;
        if sharp {
            meta.push(format!(
                "{bw} x {bh} 屏上这块已补 1:1（整张 {f:.2} 倍，上限 {mp} MP）"
            ));
        } else {
            meta.push(format!("{bw} x {bh} 非 1:1（{f:.2} 倍，1:1 上限 {mp} MP）"));
        }
    }
    if bytes > 0 {
        meta.push(fmt_size(bytes));
    }
    if ms > 0.0 {
        meta.push(format!("{ms:.0} ms"));
    }
    let right = meta.join("   ");
    let track = RECT {
        left: r.right + 6,
        top: sr.top,
        right: sr.right - pad,
        bottom: sr.bottom,
    };
    let rw = if right.is_empty() {
        0
    } else {
        text_w(hdc, &right, f) + 2
    };
    let rr = RECT {
        left: track.right - rw,
        top: track.top,
        right: track.right,
        bottom: track.bottom,
    };
    txt(hdc, &rr, &right, s.ink, f, DT_VCENTER | DT_SINGLELINE);
    let nm = RECT {
        left: track.left,
        top: track.top,
        right: (rr.left - 8).max(track.left),
        bottom: track.bottom,
    };
    txt(
        hdc,
        &nm,
        &name,
        s.bar(crate::theme::B_VIEWER),
        f,
        DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
    );
}

/// 全屏两侧的翻页箭头：位置钉在画布左右边缘的垂直中线上，不跟图片走。
const NAV_W: i32 = 54;
const NAV_H: i32 = 88;
const NAV_MARGIN: i32 = 26;

fn can_step(dir: i8) -> bool {
    let i = current();
    if dir < 0 { i > 0 } else { i + 1 < total() }
}

fn nav_rect(z: &Zones, dir: i8) -> RECT {
    let cy = (z.area.top + z.area.bottom) / 2;
    let left = if dir < 0 {
        z.area.left + NAV_MARGIN
    } else {
        z.area.right - NAV_MARGIN - NAV_W
    };
    RECT {
        left,
        top: cy - NAV_H / 2,
        right: left + NAV_W,
        bottom: cy - NAV_H / 2 + NAV_H,
    }
}

fn nav_hit(z: &Zones, x: i32, y: i32) -> i8 {
    if !fullscreen() {
        return 0;
    }
    for d in [-1i8, 1] {
        if can_step(d) && over(&nav_rect(z, d), x, y) {
            return d;
        }
    }
    0
}

/// 记一下"箭头刚被碰过"，并保证看门狗在跑：指针停住 1.4 秒后把箭头收回去。
/// 以前每碰一次就新挂一条 sleep 线程，鼠标一抖会挂出一串；现在只有一只表。
fn nav_touch() {
    NAV_AT.store(now_ms(), Ordering::SeqCst);
    if NAV_WATCH.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        loop {
            std::thread::sleep(Duration::from_millis(70));
            let show = app_lock()
                .as_ref()
                .map(|c| c.nav_show)
                .unwrap_or(false);
            if !show || !fullscreen() {
                NAV_WATCH.store(false, Ordering::SeqCst);
                return;
            }
            if now_ms().saturating_sub(NAV_AT.load(Ordering::SeqCst)) < 1400 {
                continue;
            }
            let hide = {
                let mut g = app_lock();
                match g.as_mut() {
                    Some(c) if c.nav_show => {
                        c.nav_show = false;
                        true
                    }
                    _ => false,
                }
            };
            NAV_WATCH.store(false, Ordering::SeqCst);
            if hide {
                kick();
                start_vanim();
            }
            return;
        }
    });
}

unsafe fn paint_nav(hdc: HDC, z: &Zones) {
    let (show, hot, nav_t) = {
        let g = app_lock();
        g.as_ref()
            .map(|c| (c.nav_show, c.nav, c.nav_t))
            .unwrap_or((false, 0, 0.0))
    };
    if !show && nav_t <= 0.0 {
        return;
    }
    let t = th().unwrap();
    let s = &t.skin;
    let k = t.scale;
    let p = crate::glass::pal(s);
    // 滑入位移：从贴边往里 10 设计像素推进到位（摊开档曲线）。滑出往回退。
    let slide = ((1.0 - ease_rail(nav_t)) * 10.0 * k).round() as i32;
    for d in [-1i8, 1] {
        if !can_step(d) {
            continue;
        }
        let mut r = nav_rect(z, d);
        if d < 0 {
            r.left -= slide;
            r.right -= slide;
        } else {
            r.left += slide;
            r.right += slide;
        }
        let on = show && hot == d;
        // 两枚箭头各是一块浮在图上的小玻璃：底、边、影一次给好。
        crate::glass::pane(hdc, &r, &crate::glass::of(s, k));
        // 悬停只换箭头颜色，玻璃底盘本来就是它那一层，不再叠第二层。
        let (cx, cy) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
        // 箭头的字形大小只认 `g.icon`（玻璃底盘只是上限，位置/底盘不随图标变）。
        let nav_sz = Tokens::new(k).icon_fit((r.right - r.left).min(r.bottom - r.top));
        let kk = ((nav_sz as f64 * 11.0 / 18.0).round() as i32).max(7);
        let tip = if d < 0 { cx - kk / 2 } else { cx + kk / 2 };
        let back = if d < 0 { cx + kk / 2 } else { cx - kk / 2 };
        let pts = [
            POINT {
                x: back,
                y: cy - kk,
            },
            POINT { x: tip, y: cy },
            POINT {
                x: back,
                y: cy + kk,
            },
        ];
        let pen = CreatePen(PS_SOLID, 3, cref(if on { p.ink } else { p.ink2 }));
        let op = SelectObject(hdc, HGDIOBJ(pen.0));
        let _ = Polyline(hdc, &pts);
        let _ = SelectObject(hdc, op);
        let _ = DeleteObject(HGDIOBJ(pen.0));
    }
}

unsafe fn paint_image(hdc: HDC, rc: RECT, z: &Zones, live: bool) {
    let s = th().unwrap().skin;
    // `live` 那一路底下铺的是宿主刚画好的真浏览页，再铺一次底色就把人家盖掉了。
    // 其余情况整块客户区都跟主窗那块空白取**同一把皮肤键**：主窗缩略图区的地面是
    // `paint_grid` 里 `fill(.., s.skin.grid)` 画的，这里走 `Surface::Grid` 取同一个值，
    // 换皮肤两处一起变。注意铺的是 `rc` 而不是图片那一块 `z.area`：`area` 四周还让着
    // 缝，只铺 `area` 会在窗边留一圈壁纸色（左右约 14px、底下整条），那圈异色带看着
    // 就是多出来的一圈框；底坞又正好浮在这条带子上，读成"四周留白、浮起"
    // （他 2026-11-06 报的回退）。铺满客户区，边到边一个色，底坞和主页面一样贴底。
    if !live && !wall_bg() {
        // 第 6 色：查看窗图片四周统一读 `sf.blank`；没设就还是 `grid`。
        // 宿主已经把整窗地面铺好（`WALL_BG`）时不再重刷——否则会把先画好的
        // 顶栏 / 底坞整片擦掉。全屏也走这一条：那一屏的底是宿主铺的纯黑
        // （`FULL` 那一路），以前这里以 `fullscreen()` 为由再刷一层空白区色，
        // 结果 `grid` / `sf.blank` 把纯黑盖掉，全屏反而比主页亮一档
        // （他 2026-11-09 定：全屏保持纯黑）。
        crate::glass::blank(hdc, &rc, &s, s.surface(Surface::Grid));
    }
    let (
        view,
        mode,
        scale,
        panx,
        pany,
        enter_t,
        enter_from,
        backdrop,
        backdrop_sz,
        leave_t,
        leave_to,
        leaving,
        full_t,
        full_from,
        sel,
        path,
        slide,
    ) = {
        let g = app_lock();
        let Some(c) = g.as_ref() else { return };
        (
            c.view.clone(),
            c.mode,
            c.scale,
            c.panx,
            c.pany,
            c.enter_t,
            c.enter_from,
            c.backdrop,
            c.backdrop_sz,
            c.leave_t,
            c.leave_to,
            c.leaving,
            c.full_t,
            c.full_from,
            c.sel,
            c.files.get(c.idx).cloned(),
            c.slide,
        )
    };
    let a = z.area;
    // 图（含放大后超出画布的那部分、1:1 锐块、框选线）一律裁在画布净区里，
    // 和编辑窗画布同一道边界：上/下栏和左右栏都不许被图顶穿。
    let saved = SaveDC(hdc);
    let _ = IntersectClipRect(hdc, a.left, a.top, a.right, a.bottom);
    let aw = (a.right - a.left) as f64;
    let ah = (a.bottom - a.top) as f64;
    let (mut nw, mut nh) = base_size(&view);
    // 竖屏幻灯：自动看屏幕方向——全屏画布是竖的（高 > 宽，就是显示器竖着放）才把横向图
    // 顺时针转 90° 竖着摆，竖向图原样；屏幕是横的就不转，转了只会让图更小。
    // 他 2026-11-30 定：不设开关，竖向屏幕上自动生效，竖屏机器不该再让人勾一次。
    // 只有全屏播放、整张内接那一路才转——放大态是他自己滚出来的倍率，转了就跟他
    // 手上的平移对不上；播放一停（slide=false）立刻回正常摆法。
    let vert = slide && fullscreen() && mode == Mode::Fit && nw > nh && ah > aw;
    if vert {
        std::mem::swap(&mut nw, &mut nh);
    }
    let zoom = match mode {
        Mode::Fit => fit_zoom(aw, ah, nw, nh),
        Mode::Actual => scale,
    };
    let dw = (nw * zoom) as i32;
    let dh = (nh * zoom) as i32;
    let dx = (if mode == Mode::Fit {
        a.left as f64 + (aw - dw as f64) / 2.0
    } else {
        a.left as f64 + panx as f64
    }) as i32;
    let dy = (if mode == Mode::Fit {
        a.top as f64 + (ah - dh as f64) / 2.0
    } else {
        a.top as f64 + pany as f64
    }) as i32;
    let base = RECT {
        left: dx,
        top: dy,
        right: dx + dw,
        bottom: dy + dh,
    };
    // 进大图、退大图、全屏来回：图不走 base，而是从起点补到终点，0.22 秒一条曲线。
    let anim = enter_t < 1.0 || leaving || (full_t < 1.0 && full_from.is_some());
    let mut dst = base;
    if enter_t < 1.0 {
        dst = lerp_rect(enter_from, base, ease_rail(enter_t));
    } else if leaving {
        dst = lerp_rect(base, leave_to, ease_rail(leave_t));
    } else if full_t < 1.0 {
        if let Some(fr) = full_from {
            if let Some(h) = host() {
                dst = lerp_rect(to_client(h, fr), base, ease_rail(full_t));
            }
        }
    }
    // 旧界面那层：进的时候 0.14 淡出（图从卡片上长出来）。
    // 退的那一路不贴它——底下铺的是宿主现画的浏览页，快照停在开大图那一刻，
    // 中途陆续长出来的缩略图它没有，补间走完换脸就变成"整屏闪一下"。
    if let Some(bk) = backdrop.filter(|_| !live) {
        let alpha = if leaving {
            ease_css((leave_t * MOTION / MOTION).min(1.0))
        } else if enter_t < 1.0 {
            1.0 - ease_css((enter_t * MOTION / MOTION).min(1.0))
        } else {
            0.0
        };
        if alpha > 0.0 {
            let cur = match host() {
                Some(h) => client_of(h),
                None => z.area,
            };
            blend_snapshot(hdc, a, cur, backdrop_sz, bk, alpha);
        }
    }
    // 飞的时候目标比例和源图不一定一样，按 cover 裁着飞；到位后整张铺。
    if anim {
        if vert {
            match rot_view(&view, dst.right - dst.left, dst.bottom - dst.top) {
                Some(rv) => dib_cover(hdc, &dst, &rv),
                None => dib_cover(hdc, &dst, &view),
            }
        } else {
            dib_cover(hdc, &dst, &view);
        }
    } else if vert {
        // 竖屏这一路不套 disp_view：rot_view 自己先缩后转，转的就是屏幕那么大一块。
        if let Some(rv) = rot_view(&view, dst.right - dst.left, dst.bottom - dst.top) {
            dib(hdc, &dst, &rv);
        }
    } else {
        // 全尺寸帧在屏幕上缩到一半以下时，先缩一份面积平均的显示副本再贴：
        // 直接把 8000×6000 丢给 GDI 做 4 倍缩小，噪点会被采样成一片花斑。
        let (dw, dh) = (dst.right - dst.left, dst.bottom - dst.top);
        let copy = if dw > 0
            && dh > 0
            && view.w as i64 >= dw as i64 * 2
            && view.h as i64 >= dh as i64 * 2
        {
            disp_view(&view, dw, dh)
        } else {
            None
        };
        match &copy {
            Some(v) => dib(hdc, &dst, v),
            None => dib(hdc, &dst, &view),
        }
    }
    // 封顶帧上面那块真 1:1：按它在原图里的位置钉住画，平移时跟着图走，
    // 所以覆盖不到的边缘是糊的、中间是锐的，不会出现整屏跳一下。
    if mode == Mode::Actual && !anim {
        if let Some(p) = &path {
            let g = reg().lock().unwrap();
            if let Some(r) = g.as_ref().filter(|r| &r.path == p) {
                let (sx, sy, sw, sh) = r.src;
                let l = dx as f64 + sx as f64 * zoom;
                let t = dy as f64 + sy as f64 * zoom;
                let rr = RECT {
                    left: l as i32,
                    top: t as i32,
                    right: (l + sw as f64 * zoom) as i32,
                    bottom: (t + sh as f64 * zoom) as i32,
                };
                dib(hdc, &rr, &r.view);
            }
        }
    }
    if let Some((x0, y0, x1, y1)) = sel.filter(|_| !anim) {
        // 框选线与主窗同一条入口：单圈 1px、颜色取正文笔，深浅主题一致。
        let rr = RECT {
            left: x0.min(x1),
            top: y0.min(y1),
            right: x0.max(x1),
            bottom: y0.max(y1),
        };
        crate::ui::list::overlay_rect(hdc, rr, 0, s.text(TextRole::Primary));
    }
    // 记下这张图现在在屏幕上的位置：全屏进出拿它当补间起点。
    if let Some(h) = host() {
        let o = client_origin(h);
        let img = RECT {
            left: dst.left + o.x,
            top: dst.top + o.y,
            right: dst.right + o.x,
            bottom: dst.bottom + o.y,
        };
        if let Some(c) = app_lock().as_mut() {
            c.last_img = img;
        }
    }
    let _ = RestoreDC(hdc, saved);
}

/// 浮条落位还差多少：进的时候从外面滑进来，退的时候往外收。
/// 0.18 秒进来、0.14 秒收走，位移 8 设计像素——和稿子那张表同一档。
fn chrome_off() -> i32 {
    let (chrome_t, leave_t, leaving) = {
        let g = app_lock();
        match g.as_ref() {
            Some(c) => (c.chrome_t, c.leave_t, c.leaving),
            None => return 0,
        }
    };
    let p = if leaving {
        1.0 - (leave_t * MOTION / MOTION).min(1.0)
    } else {
        chrome_t
    };
    let k = th().map(|t| t.scale).unwrap_or(1.0);
    ((1.0 - ease_css(p)) * 8.0 * k).round() as i32
}

/// 宿主在自己的双缓冲上直接画这一整张脸。
pub unsafe fn paint(hdc: HDC, rc: RECT) {
    sync_wait_cursor();
    paint_face(hdc, rc, false)
}

/// 退场补间那 0.22 秒：宿主每帧先把真浏览页铺好，再叫我叠上这一张。
pub unsafe fn paint_leave(hdc: HDC, rc: RECT) {
    paint_face(hdc, rc, true)
}

/// 退场补间正在走：宿主这一帧该走"现画浏览页 + 图上叠一张"的路子。
pub fn is_leaving() -> bool {
    app_lock()
        .as_ref()
        .map(|c| c.leaving)
        .unwrap_or(false)
}

/// 第几趟退场：每次 begin_leave 换一个号。宿主拿它对账——同一趟里底下那屏不会变
/// （光标和滚动在起飞前就落好了），只第一帧需要从头画浏览页。
pub fn leave_tag() -> usize {
    LEAVE_TAG.load(Ordering::SeqCst)
}

unsafe fn paint_face(hdc: HDC, rc: RECT, live: bool) {
    if !is_open() {
        return;
    }
    let z = zones(rc);
    if let Some(c) = app_lock().as_mut() {
        // 只换掉查看器自己登的那几格：宿主标题条那几枚由宿主每帧 retain/clear，
        // 局部帧没重画标题，把它们的命中一起清掉就点不动了。
        c.zoom.clear_tip();
        let nb = BTNS.len();
        c.ui.controls.retain(|ctl| ctl.id >= nb);
    }
    // 底坞先画、图后画：图和编辑窗一样压在最上层（仍裁在净区里），
    // 底坞那道落影不会再把图片下沿蒙暗。
    if fullscreen() {
        paint_image(hdc, rc, &z, live);
        paint_nav(hdc, &z);
    } else {
        // 底坞从下面升上来——和主页面进场同一档。
        let off = chrome_off();
        let shift = |r: RECT, dx: i32, dy: i32| RECT {
            left: r.left + dx,
            top: r.top + dy,
            right: r.right + dx,
            bottom: r.bottom + dy,
        };
        paint_bar(hdc, 0, shift(z.bar1, 0, off), &rc);
        paint_image(hdc, rc, &z, live);
    }
    // 名字气泡最后画：底坞、导航钮的气泡要压在整张图、栏之上。
    if let Some(c) = app_lock().as_ref() {
        c.zoom.draw_tip(hdc);
    }
}

pub fn resize(rc: RECT) {
    let again = {
        let mut g = app_lock();
        match g.as_mut() {
            Some(c) => {
                let old = c.rc;
                c.rc = rc;
                // 摆位全变了：图标放大的命中区和进度一起作废。
                c.zoom.drop_boxes();
                // 只比宽不够：最大化↔全屏两次的客户区一样宽，变的全在高度上
                // （还有工具条、状态栏让出来的那一截），一比宽就判定"没变"，图一直按旧画布显示。
                let (o, n) = (zones(old).area, zones(rc).area);
                let changed =
                    n.right - n.left != o.right - o.left || n.bottom - n.top != o.bottom - o.top;
                // 画布一换，按倍率看的绝对偏移就失去参照：不管之前拖到哪，
                // 查看一律居中，所以尺寸变了就按当前倍率重新摆正中。
                if changed && c.mode == Mode::Actual {
                    // 这张的宽高还没到位就先别硬摆：挂上居中待办，帧一到按真实尺寸摆正中
                    if c.view.nw == 0 || c.view.nh == 0 {
                        c.recenter = true;
                    } else {
                        center_on(c, (n.right - n.left) as f64, (n.bottom - n.top) as f64);
                    }
                }
                changed
            }
            None => false,
        }
    };
    if again {
        show(current());
    }
}

// ---------------------------------------------------------------- 交互

fn over(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn run(k: K) -> Act {
    match k {
        K::Prev => {
            let i = current();
            if i > 0 {
                show(i - 1);
            }
            Act::Nothing
        }
        K::Next => {
            let i = current();
            if i + 1 < total() {
                show(i + 1);
            }
            Act::Nothing
        }
        K::ZoomIn => {
            zoom_by(1.25);
            Act::Nothing
        }
        K::ZoomOut => {
            zoom_by(0.8);
            Act::Nothing
        }
        K::Fit => {
            if let Some(c) = app_lock().as_mut() {
                c.mode = Mode::Fit;
                // 人显式要整张，排队的那一下缩放就不要了
                c.pending_zoom = None;
            }
            show(current());
            Act::Nothing
        }
        K::Actual => {
            if let Some(r) = host().map(|h| zones(client_of(h)).area) {
                if let Some(c) = app_lock().as_mut() {
                    if c.view.nw == 0 || c.view.nh == 0 {
                        // 首帧未到：1:1 的居中同样要等真实宽高，先排队
                        queue_zoom(c, ZoomOp::Actual);
                    } else {
                        c.mode = Mode::Actual;
                        c.scale = 1.0;
                        center_on(c, (r.right - r.left) as f64, (r.bottom - r.top) as f64);
                    }
                }
            }
            show(current());
            Act::Nothing
        }
        K::Refresh => {
            // 刷新要真重解：内存里那几帧和手上这个记录一起抹掉。
            frame_clear();
            *QUICK.lock().unwrap() = None;
            if let Some(c) = app_lock().as_mut() {
                c.full_box = (0, 0);
                c.src_full = false;
            }
            show(current());
            Act::Nothing
        }
        // 右键菜单搬上来的那几枚：查看器管不了，命令号原样交回宿主。
        K::Ctx(id) => Act::DoCtx(id),
        K::C(c) => Act::Do(c),
    }
}


/// 按当前倍率把图摆成画布正中。整张态本来就是居中的，切到按倍率看时必须接着居中，
/// 不然平移量还是 0，图会一下跳到画布左上角。
fn center_on(c: &mut Cur, aw: f64, ah: f64) {
    let (nw, nh) = base_size(&c.view);
    c.panx = ((aw - nw * c.scale) / 2.0).round() as i32;
    c.pany = ((ah - nh * c.scale) / 2.0).round() as i32;
}

/// 锁定翻页挂下的待办：新图的宽高要等它的帧到了才知道，到这时才按当前倍率
/// 把平移摆回画布正中。只消费一次——之后再到的帧不能把用户自己拖的位置拽回去。
fn recenter_settle(c: &mut Cur) {
    if !c.recenter {
        return;
    }
    c.recenter = false;
    if c.mode != Mode::Actual {
        return;
    }
    let Some(h) = host() else { return };
    let a = zones(client_of(h)).area;
    center_on(c, (a.right - a.left) as f64, (a.bottom - a.top) as f64);
}

/// 用工具条/菜单那几下改倍率：钉住"视口正中那一点"。整张态切过来就是居中放大，
/// 已经在放大态则围绕画面中心放缩，两种都不让图往左上角跑。
fn zoom_keep_center(c: &mut Cur, aw: f64, ah: f64, f: f64) {
    let (nw, nh) = base_size(&c.view);
    let z0 = cur_zoom(c, aw, ah);
    if z0 <= 0.0 {
        return;
    }
    if c.mode == Mode::Fit {
        c.scale = (z0 * f).clamp(0.02, 40.0);
        c.mode = Mode::Actual;
        center_on(c, aw, ah);
        return;
    }
    let u = (aw / 2.0 - c.panx as f64) / (nw * z0);
    let v = (ah / 2.0 - c.pany as f64) / (nh * z0);
    c.scale = (z0 * f).clamp(0.02, 40.0);
    c.panx = (aw / 2.0 - u * nw * c.scale).round() as i32;
    c.pany = (ah / 2.0 - v * nh * c.scale).round() as i32;
}

pub fn zoom_by(f: f64) {
    let area = host().map(|h| zones(client_of(h)).area);
    {
        let mut g = app_lock();
        let Some(c) = g.as_mut() else { return };
        // 整张态下手上那个数还没落地（是每帧按画布算出来的），cur_zoom 会把它取出来，
        // 不然从整张态按一次放大会直接跳到 1.25 倍原图。
        let Some(r) = area else { return };
        // 首帧还没到：手上是 1x1 的占位图，按它算出来的倍率没有意义，排队等帧。
        if c.view.nw == 0 || c.view.nh == 0 {
            queue_zoom(c, ZoomOp::By(f));
            return;
        }
        zoom_keep_center(c, (r.right - r.left) as f64, (r.bottom - r.top) as f64, f);
    }
    show(current());
}

/// 首帧未到位时把缩放排上队。连点两下缩小要连乘，不是只算最后一下。
fn queue_zoom(c: &mut Cur, op: ZoomOp) {
    c.pending_zoom = Some(match (c.pending_zoom, op) {
        (Some(ZoomOp::By(a)), ZoomOp::By(b)) => ZoomOp::By(a * b),
        (_, op) => op,
    });
}

/// 帧到了以后把排队的那一下缩放补上——那时才知道这张的真实宽高。
fn settle_zoom(c: &mut Cur) {
    let Some(op) = c.pending_zoom.take() else {
        return;
    };
    let Some(h) = host() else { return };
    let a = zones(client_of(h)).area;
    let (aw, ah) = ((a.right - a.left) as f64, (a.bottom - a.top) as f64);
    match op {
        ZoomOp::By(f) => {
            // 进大图那一刻位置还没摆过，先摆正中再围绕中心缩放，免得锚点落在左上角
            if c.mode == Mode::Actual {
                center_on(c, aw, ah);
            }
            zoom_keep_center(c, aw, ah, f);
        }
        ZoomOp::Actual => {
            c.mode = Mode::Actual;
            c.scale = 1.0;
            center_on(c, aw, ah);
        }
    }
    // 这一下已经按新倍率摆好了，锁定翻页挂的那笔居中就不用再来一次
    c.recenter = false;
}

/// 右键菜单里的缩放项：跟工具条、键盘那几下走同一条路，口径只有这一份。
pub fn zoom_fit() {
    run(K::Fit);
}

pub fn zoom_actual() {
    run(K::Actual);
}

/// 「缩放 锁定」的开关：宿主存注册表，启动时推进来；这里是大图态之外唯一记着它的地方。
static LOCK_PREF: AtomicBool = AtomicBool::new(false);
/// 关掉大图时手上那档倍率。锁定开着再进大图就接着按这一档摆，不退回整张。
/// 只在这次运行里记：重启后从整张开始，免得哪次放得很大、以后每张图一开就是那一档。
static LOCK_KEEP: Mutex<(bool, f64)> = Mutex::new((false, 1.0));

/// 宿主启动时把注册表里存的开关推进来。开关只由菜单那一下取消。
pub fn set_lock_pref(on: bool) {
    LOCK_PREF.store(on, Ordering::SeqCst);
}

/// 缩放锁定开着没有。菜单的勾和翻页时的行为读的是同一个值。
pub fn zoom_locked() -> bool {
    app_lock()
        .as_ref()
        .map(|c| c.zoom_lock)
        .unwrap_or(false)
}

pub fn zoom_lock_toggle() {
    let mut g = app_lock();
    if let Some(c) = g.as_mut() {
        c.zoom_lock = !c.zoom_lock;
        LOCK_PREF.store(c.zoom_lock, Ordering::SeqCst);
    }
}

/// 全屏滚轮缩放：以鼠标指着的那个点为锚改倍率和平移，再走一次 show()。
/// 屏上这张位图是按画布解出来的档，放大后要的是原图细节，得按新盒子重解。
fn zoom_at(f: f64, x: i32, y: i32) {
    let Some(h) = host() else { return };
    let a = zones(client_of(h)).area;
    let mut g = app_lock();
    let Some(c) = g.as_mut() else { return };
    let aw = (a.right - a.left) as f64;
    let ah = (a.bottom - a.top) as f64;
    // 首帧还没到：手上是 1x1 的占位图，鼠标指着的那个点根本对不到图上去，
    // 这一下先排队，等这张的真实宽高到了再按画布正中放缩。
    if c.view.nw == 0 || c.view.nh == 0 {
        queue_zoom(c, ZoomOp::By(f));
        return;
    }
    let (nw, nh) = base_size(&c.view);
    let z = cur_zoom(c, aw, ah);
    if z <= 0.0 {
        return;
    }
    let dx = if c.mode == Mode::Fit {
        a.left as f64 + (aw - nw * z) / 2.0
    } else {
        a.left as f64 + c.panx as f64
    };
    let dy = if c.mode == Mode::Fit {
        a.top as f64 + (ah - nh * z) / 2.0
    } else {
        a.top as f64 + c.pany as f64
    };
    let z2 = (z * f).clamp(0.02, 40.0);
    if (z2 - z).abs() < 1e-9 {
        return;
    }
    // 鼠标底下那个图像坐标点，缩放后还让它待在原处
    let ux = (x as f64 - dx) / z;
    let uy = (y as f64 - dy) / z;
    c.mode = Mode::Actual;
    c.scale = z2;
    c.panx = (x as f64 - ux * z2 - a.left as f64).round() as i32;
    c.pany = (y as f64 - uy * z2 - a.top as f64).round() as i32;
    // 缩放是围绕鼠标指的点做的，人自己定了位置：晚到的帧别再拽回正中
    c.recenter = false;
    // 一放大就按实际大小重解：屏上这张位图多半只是屏幕档，拉伸着看是糊的。
    // 连滚的时候精确解码那 150 毫秒的停留门槛自己会收住，不会一路重解。
    drop(g);
    show(current());
}

pub fn step(dir: i32) {
    let i = current() as i64 + dir as i64;
    if i >= 0 && (i as usize) < total() {
        show(i as usize);
    }
}

/// 把左键拖出来的选框放大到铺满画布。没有有效选框就什么也不做。
fn zoom_to_sel() -> bool {
    let Some(h) = host() else { return false };
    let a = zones(client_of(h)).area;
    let cw = (a.right - a.left).max(1) as f64;
    let ch = (a.bottom - a.top).max(1) as f64;
    let mut g = app_lock();
    let Some(c) = g.as_mut() else { return false };
    let Some((sx, sy, ex, ey)) = c.sel.take() else {
        return false;
    };
    let (l, r) = (sx.min(ex) as f64, sx.max(ex) as f64);
    let (t, b) = (sy.min(ey) as f64, sy.max(ey) as f64);
    if r - l < 8.0 || b - t < 8.0 {
        drop(g);
        kick();
        return false;
    }
    let (nw, nh) = base_size(&c.view);
    let zoom = cur_zoom(c, cw, ch);
    let dw = nw * zoom;
    let dh = nh * zoom;
    let dx = if c.mode == Mode::Fit {
        ((a.right - a.left) as f64 - dw) / 2.0 + a.left as f64
    } else {
        a.left as f64 + c.panx as f64
    };
    let dy = if c.mode == Mode::Fit {
        ((a.bottom - a.top) as f64 - dh) / 2.0 + a.top as f64
    } else {
        a.top as f64 + c.pany as f64
    };
    // 选框四角落在图上的位置（0..1）。框到图外的部分得剪掉，不剪就会把
    // 中心算到图外面去，一放大整张图直接推出屏幕，看着像图丢了。
    let u0 = ((l - dx) / dw).clamp(0.0, 1.0);
    let u1 = ((r - dx) / dw).clamp(0.0, 1.0);
    let v0 = ((t - dy) / dh).clamp(0.0, 1.0);
    let v1 = ((b - dy) / dh).clamp(0.0, 1.0);
    if u1 - u0 < 0.002 || v1 - v0 < 0.002 {
        drop(g);
        kick();
        return false;
    }
    // 选框的长宽比和图不一定一致，按"整框都装得下"取较小的放大倍数
    let fit = (cw / ((u1 - u0) * nw))
        .min(ch / ((v1 - v0) * nh))
        .clamp(0.05, 16.0);
    c.scale = fit;
    c.mode = Mode::Actual;
    let ndw = nw * fit;
    let ndh = nh * fit;
    c.panx = (cw / 2.0 - ((u0 + u1) / 2.0) * ndw) as i32;
    c.pany = (ch / 2.0 - ((v0 + v1) / 2.0) * ndh) as i32;
    c.recenter = false;
    drop(g);
    // 和滚轮缩放一样：放大后屏上那张档已经不够看，按实际大小走一趟 show()。
    show(current());
    true
}

/// 鼠标离开窗口：箭头不再算指着，停住一会儿后照常收起来。
pub fn mouse_leave() {
    if !is_open() {
        return;
    }
    {
        let mut g = app_lock();
        let Some(c) = g.as_mut() else { return };
        c.nav = 0;
        // 指针出窗：工具栏那点悬停和那一枚的放大都收回去，别停在展开态。
        c.hot = usize::MAX;
        if c.leaving {
            return;
        }
    }
    nav_touch();
    kick_chrome();
    start_vanim();
}

pub fn mouse(msg: u32, wparam: WPARAM, x: i32, y: i32) -> Act {
    if !is_open() {
        return Act::Nothing;
    }
    // 正在退场的这 0.22 秒里不再接手势：拖动、翻页、再双击都会打断飞回去的那张图。
    if app_lock()
        .as_ref()
        .map(|c| c.leaving)
        .unwrap_or(false)
    {
        return Act::Nothing;
    }
    let Some(h) = host() else { return Act::Nothing };
    // 滚轮消息带的是屏幕坐标，后面一律按客户区算
    let (x, y) = if msg == WM_MOUSEWHEEL {
        let mut p = POINT { x, y };
        unsafe {
            let _ = ScreenToClient(h, &mut p);
        }
        (p.x, p.y)
    } else {
        (x, y)
    };
    let z = zones(client_of(h));
    match msg {
        WM_MOUSEMOVE => {
            let nb = BTNS.len();
            let hot = {
                let g = app_lock();
                match g.as_ref() {
                    Some(c) => {
                        c.ui.id_at(x, y)
                            .map(|i| if i < nb { i } else { usize::MAX })
                            .unwrap_or(usize::MAX)
                    }
                    None => usize::MAX,
                }
            };
            // 底坞不再整条摊标签：压着哪一枚由上面那个 `hot` 说，放大和名字都跟着它走。
            let nav = nav_hit(&z, x, y);
            let mut need = false;
            let mut van = false;
            // 这一帧变的是图还是界面：拖图/框选要刷图区，悬停高亮只刷浮片。
            let mut img = false;
            // 全屏里指针一动，两侧箭头就亮出来；停住 1.4 秒由看门狗收回去。
            if fullscreen() {
                nav_touch();
            }
            {
                let mut g = app_lock();
                if let Some(c) = g.as_mut() {
                    // 磁吸那档按指针到图标中心的偏移跟手，坐标每一下都报给同一枚接口。
                    c.zoom.set_pt(x, y);
                    // 左键已经松了（在别处松的手）：果冻那枚不能一直扁着。
                    if wparam.0 & MK_LBUTTON.0 as usize == 0 && c.zoom.release() {
                        need = true;
                        van = true;
                    }
                    if c.hot != hot {
                        c.hot = hot;
                        // 先把这一枚挂上"要放大"那一档，节拍第一次问 busy 才看得见有人在走。
                        if hot != usize::MAX {
                            c.zoom.arm(iconzoom::key(iconzoom::GRP_VDOCK, hot as u64));
                        }
                        need = true;
                        van = true;
                    }
                    // 磁吸/倾斜/橡皮筋跟手：指针在同一枚上挪动也要重画，图标才跟得住；
                    // 橡皮筋按住拖动时悬停目标可能已经滑出命中区，手里揪着的那枚也算。
                    if iconzoom::tracks_pt() && (hot != usize::MAX || c.zoom.dragging()) {
                        need = true;
                        van = true;
                    }
                    if fullscreen() && !c.nav_show {
                        c.nav_show = true;
                        van = true;
                        need = true;
                    }
                    if c.nav != nav {
                        c.nav = nav;
                        if nav != 0 {
                            c.nav_show = true;
                            van = true;
                        }
                        need = true;
                    }
                    if let Some((sx, sy, px, py)) = c.pan {
                        let (nx, ny) = (px + x - sx, py + y - sy);
                        if nx != c.panx || ny != c.pany {
                            c.panx = nx;
                            c.pany = ny;
                            need = true;
                            img = true;
                        }
                    } else if c.drag {
                        if let Some((x0, y0, x1, y1)) = c.sel {
                            if x != x1 || y != y1 {
                                c.sel = Some((x0, y0, x, y));
                                need = true;
                                img = true;
                            }
                        }
                    }
                }
            }
            if need {
                if img {
                    kick_area(&z.area);
                } else {
                    kick_chrome();
                }
            }
            if van {
                start_vanim();
            }
            Act::Nothing
        }
        WM_LBUTTONDOWN => {
            let hit = {
                let g = app_lock();
                match g.as_ref() {
                    Some(c) => c.ui.id_at(x, y),
                    None => None,
                }
            };
            if let Some(i) = hit {
                if let Some(b) = BTNS.get(i) {
                    // 按下就把这一枚按住再办事：按压回馈所有档共用（果冻那档自己压得更重）。
                    if let Some(c) = app_lock().as_mut() {
                        c.zoom
                            .press(iconzoom::key(iconzoom::GRP_VDOCK, i as u64), x, y);
                    }
                    start_vanim();
                    return run(b.k);
                }
                return Act::Nothing;
            }
            // 全屏两侧的箭头：左上一张、右下一张
            if fullscreen() {
                let d = nav_hit(&z, x, y);
                if d != 0 {
                    return run(if d < 0 { K::Prev } else { K::Next });
                }
            }
            if over(&z.area, x, y) && !on_strip(&z, x, y) {
                {
                    let mut g = app_lock();
                    if let Some(c) = g.as_mut() {
                        // 放大态：左键按住拖图；整张态：左键拖出选框，松手放大。
                        if c.mode == Mode::Actual {
                            c.pan = Some((x, y, c.panx, c.pany));
                            // 人自己拖了图，晚到的帧就不能再把位置拽回正中
                            c.recenter = false;
                        } else {
                            c.sel = Some((x, y, x, y));
                            c.drag = true;
                        }
                    }
                }
                // SetCapture 挪在放锁之后：捕获转移会同步发 WM_CAPTURECHANGED，
                // 哪天有人让它重入拿这把锁就是当场自锁（refwin 那边是拿锁前调的）。
                unsafe {
                    let _ = SetCapture(h);
                }
            }
            Act::Nothing
        }
        WM_LBUTTONUP => {
            let mut zoom = false;
            let mut panned = false;
            {
                let mut g = app_lock();
                if let Some(c) = g.as_mut() {
                    if c.pan.take().is_some() {
                        panned = true;
                    } else {
                        c.drag = false;
                        // 只是单击没拖出框：别把一个小点留成选框
                        if let Some((x0, y0, x1, y1)) = c.sel {
                            if (x1 - x0).abs() < 4 && (y1 - y0).abs() < 4 {
                                c.sel = None;
                            } else {
                                zoom = true;
                            }
                        }
                    }
                }
            }
            unsafe {
                let _ = ReleaseCapture();
            }
            // 果冻按压 / 橡皮筋：松手让被按的那一枚晃回去（别的档恒 false）。
            // 橡皮筋按"松手这一刻"的指针算揪出去多远，先把最后位置报进去。
            let squashed = app_lock()
                .as_mut()
                .map(|c| {
                    c.zoom.set_pt(x, y);
                    c.zoom.release()
                })
                .unwrap_or(false);
            if squashed {
                start_vanim();
            }
            if zoom {
                zoom_to_sel();
            } else if panned {
                // 拖完这一把，露出来的那一条还压在封顶帧上：重新问一次清晰区
                show(current());
            } else {
                kick();
            }
            Act::Nothing
        }
        // 双击画布就是看完退回缩略图那一屏；翻页交给滚轮和方向键
        WM_LBUTTONDBLCLK => {
            // 双击落在翻页箭头上不能当成"看完退出"
            if nav_hit(&z, x, y) != 0 {
                return Act::Nothing;
            }
            if over(&z.area, x, y) && !on_strip(&z, x, y) {
                Act::Leave
            } else {
                Act::Nothing
            }
        }
        // 中键只管全屏
        WM_MBUTTONDOWN => Act::Full,
        WM_MOUSEWHEEL => {
            if !over(&z.area, x, y) || on_strip(&z, x, y) {
                return Act::Nothing;
            }
            let d = ((wparam.0 >> 16) & 0xffff) as u16 as i16;
            if fullscreen() {
                // 全屏滚轮是缩放；大图模式还是翻页
                zoom_at(if d > 0 { 1.25 } else { 0.8 }, x, y);
            } else {
                step(if d > 0 { -1 } else { 1 });
            }
            Act::Nothing
        }
        _ => Act::Nothing,
    }
}

pub fn key(vk: u32) -> Act {
    if !is_open() {
        return Act::Nothing;
    }
    // 退场补间没走完之前不吃按键：再按一下 Esc 会把窗口直接收掉。
    if app_lock()
        .as_ref()
        .map(|c| c.leaving)
        .unwrap_or(false)
    {
        return Act::Nothing;
    }
    let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 };
    match vk {
        0x1B | 0x51 | 0x0D => Act::Leave,
        // 上下方向键和左右一样翻页：很多人习惯上/下（他 2026-11-27 提的同一类缺失）。
        0x25 | 0x26 | 0x21 => {
            step(-1);
            Act::Nothing
        }
        0x27 | 0x28 | 0x22 | 0x20 => {
            step(1);
            Act::Nothing
        }
        0x24 => {
            show(0);
            Act::Nothing
        }
        0x23 => {
            let n = total();
            show(n.saturating_sub(1));
            Act::Nothing
        }
        0x46 => run(K::Fit),
        0x31 => run(K::Actual),
        // F11：全屏/退出全屏，和鼠标中键同一个动作。主窗的 F11 是详细资料，
        // 但大图态下按键先归查看器，主窗那条走不到，两个 F11 不打架。
        0x7A => Act::Full,
        // S：幻灯片开关，默认 3 秒、循环。要不要全屏由 F11 决定，这里不替用户切。
        0x53 => {
            slide_toggle(3, true);
            Act::Nothing
        }
        // F5：和工具条那枚「刷新」同一把——重解眼前这张。
        0x74 => run(K::Refresh),
        0x79 if shift => Act::CtxMenu,
        0x5D => Act::CtxMenu,
        0xBB => run(K::ZoomIn),
        0x6B | 0x4C => run(K::ZoomIn),
        0xBD | 0x6D | 0x4D => run(K::ZoomOut),
        // Del：和工具条那枚「删除」同一个动作 —— 先把选区钉到眼前这张，退回浏览态，
        // 再走宿主原有的确认框（回收站删除）。查看器自己不动文件。
        0x2E => {
            // Shift+Del 与主窗口同义：走永久删除确认；普通 Del 仍进回收站。
            Act::Do(if shift { Cmd::DeletePerm } else { Cmd::Delete })
        }
        _ => Act::Nothing,
    }
}

// ---------------------------------------------------------------- 进出

fn list_files(dir: &str) -> Vec<String> {
    scan::list(dir, false)
        .iter()
        .filter(|e| !e.is_dir && scan::is_image(&e.path))
        .map(|e| e.path.clone())
        .collect()
}

/// 挑出这一张该用的文件表：宿主递来的能用就用，否则只扫它所在的那个目录。
fn pick_files(path: &str, given: Option<Vec<String>>) -> (Vec<String>, usize) {
    let p = std::path::Path::new(path);
    let dir = if p.is_dir() {
        path.trim_end_matches('\\').to_string()
    } else {
        p.parent()
            .map(|d| d.display().to_string())
            .unwrap_or_default()
    };
    let files = match given {
        Some(fs) if fs.iter().any(|f| std::path::Path::new(f) == p) => fs,
        _ => list_files(&dir),
    };
    let idx = files
        .iter()
        .position(|f| std::path::Path::new(f) == p)
        .unwrap_or(0)
        .min(files.len().saturating_sub(1));
    (files, idx)
}

/// 进入大图态。宿主已经把文件表、皮肤和窗口句柄备好了。
/// 首帧不拿列表里那张缩略图凑数：它只有一两百像素，铺满画布就是一团糊，
/// 宁可先留一块底色，等接近实尺寸的图到了再画。
pub fn open(path: &str, files: Option<Vec<String>>) -> bool {
    open_with(path, files, None)
}

/// 带入口动效的打开：`from` 是双击那张卡片在客户区里的矩形。
/// 图从卡片飞到画布（0.22），旧界面快照同时淡出（0.14）；浮条 0.18 滑入。
/// 没有 `from`（命令行、拖进来）就按老样子直接出图，只留浮条落位。
pub fn open_with(path: &str, files: Option<Vec<String>>, from: Option<RECT>) -> bool {
    let (files, idx) = pick_files(path, files);
    if files.is_empty() {
        return false;
    }
    let Some(h) = host() else { return false };
    let rc = client_of(h);
    // 快照要在换脸之前抓：这时窗口上还是那张网格。
    let backdrop = if from.is_some() {
        unsafe { snapshot_client(h) }
    } else {
        None
    };
    let fly = from.is_some();
    // 锁定开着就接着上次那档倍率进来（位置等新帧到了再摆正中）。
    let lock = LOCK_PREF.load(Ordering::SeqCst);
    let (keep_actual, keep_scale) = *LOCK_KEEP.lock().unwrap();
    // 重开一扇大图时停掉上一轮播放，快照也先还掉，别把 GDI 位图漏在那儿。
    slide_stop();
    if let Some(mut old) = app_lock().take() {
        drop_snapshot(&mut old);
    }
    *app_lock() = Some(Cur {
        idx,
        view: Arc::new(View {
            w: 0,
            h: 0,
            nw: 0,
            nh: 0,
            px: vec![0; 4],
        }),
        files,
        mode: if lock && keep_actual {
            Mode::Actual
        } else {
            Mode::Fit
        },
        scale: if lock && keep_actual { keep_scale } else { 1.0 },
        panx: 0,
        pany: 0,
        sel: None,
        drag: false,
        pan: None,
        rc,
        saved: None,
        ui: crate::ui::control::Ui::new(),
        hot: usize::MAX,
        bar_t: 0.0,
        zoom: crate::iconzoom::Sheet::default(),
        hover_pin: crate::iconzoom::pin_from_env(),
        nav_t: 0.0,
        ms: 0.0,
        bytes: 0,
        nav: 0,
        nav_show: false,
        src_full: false,
        full_box: (0, 0),
        slide: false,
        slide_loop: true,
        zoom_lock: lock,
        // 按上次那档倍率进来时，画布位置等这张的帧到了再摆正中
        recenter: lock && keep_actual,
        pending_zoom: None,
        enter_t: if fly { 0.0 } else { 1.0 },
        enter_from: from.unwrap_or_default(),
        chrome_t: 0.0,
        backdrop,
        backdrop_sz: (rc.right - rc.left, rc.bottom - rc.top),
        leave_t: 1.0,
        leave_to: RECT::default(),
        leaving: false,
        full_from: None,
        full_t: 1.0,
        last_img: RECT::default(),
    });
    frame_clear();
    *QUICK.lock().unwrap() = None;
    ON.store(true, Ordering::SeqCst);
    WANT.store(idx, Ordering::SeqCst);
    QWANT.store(idx, Ordering::SeqCst);
    // 刚进大图是一次明确的动作，不用再等停留：挂上哨兵，精确解码立刻动手。
    // 之后再滚轮翻页照旧按 150 毫秒等。（这里不能用"当前时刻减 150"：
    // 进程刚起来那几百毫秒里 now_ms 比 150 还小，减完等于没减，白等一轮。）
    MOVED_AT.store(u64::MAX, Ordering::SeqCst);
    show(idx);
    // 有没有飞图都起这只节拍：浮条那 0.18 秒落位也得有人推。
    start_fly_anim();
    true
}

/// 退出大图态：把后台两条线叫停，状态清空。
pub fn close() {
    slide_stop();
    // 记下这一档：锁定开着的话，下次进大图接着按它摆。
    if let Some(c) = app_lock().as_ref() {
        *LOCK_KEEP.lock().unwrap() = (c.mode == Mode::Actual, c.scale);
    }
    if let Some(mut c) = app_lock().take() {
        drop_snapshot(&mut c);
    }
    ON.store(false, Ordering::SeqCst);
    WANT.store(usize::MAX, Ordering::SeqCst);
    QWANT.store(usize::MAX, Ordering::SeqCst);
    frame_clear();
    *QUICK.lock().unwrap() = None;
    // 退出大图时可能正卡在解一半：把沙漏收回箭头，浏览页不该留着。
    sync_wait_cursor();
}

fn drop_snapshot(c: &mut Cur) {
    if let Some(b) = c.backdrop.take() {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(b as *mut core::ffi::c_void));
        }
    }
}

fn finish_close() {
    slide_stop();
    if let Some(c) = app_lock().as_ref() {
        *LOCK_KEEP.lock().unwrap() = (c.mode == Mode::Actual, c.scale);
    }
    if let Some(mut c) = app_lock().take() {
        drop_snapshot(&mut c);
    }
    ON.store(false, Ordering::SeqCst);
    WANT.store(usize::MAX, Ordering::SeqCst);
    QWANT.store(usize::MAX, Ordering::SeqCst);
    frame_clear();
    *QUICK.lock().unwrap() = None;
    sync_wait_cursor();
    kick();
}

/// 带退场动效的关闭：图先飞回 `to`（卡片矩形），旧界面同时淡回来；
/// 0.22 秒后由节拍线程真正收尾。返回 false = 根本不在大图态。
pub fn begin_leave(to: RECT) -> bool {
    slide_stop();
    let mut ok = false;
    {
        let mut g = app_lock();
        if let Some(c) = g.as_mut() {
            if !c.leaving {
                c.leaving = true;
                c.leave_t = 0.0;
                c.leave_to = to;
                ok = true;
            }
        }
    }
    if ok {
        LEAVE_TAG.fetch_add(1, Ordering::SeqCst);
        start_fly_anim();
    }
    ok
}

/// 已经在大图态里换一张（拖进来、外部再次双击同一程序时用）。
pub fn switch_to(path: &str, files: Option<Vec<String>>) {
    slide_stop();
    if !is_open() {
        let _ = open(path, files);
        return;
    }
    let (fs, idx) = pick_files(path, files);
    if fs.is_empty() {
        return;
    }
    {
        let mut g = app_lock();
        if let Some(c) = g.as_mut() {
            c.files = fs;
            // 手上那张是上一张的，先清掉，别让它在新图到位前挂在画布上
            c.view = Arc::new(View {
                w: 0,
                h: 0,
                nw: 0,
                nh: 0,
                px: vec![0; 4],
            });
            c.src_full = false;
            c.full_box = (0, 0);
            // 排队给上一张的缩放作废；按倍率看的那档，位置要等新图的帧到了再摆正中
            c.pending_zoom = None;
            if c.mode == Mode::Actual {
                c.recenter = true;
            }
        }
    }
    frame_clear();
    *QUICK.lock().unwrap() = None;
    show(idx);
}

// ---------------------------------------------------------------- 命令行壳

/// view.exe 还留着：没有宿主窗口时自己开一个窗口把上面这套画出来。
mod shell {
    use super::*;

    const CLASS: &str = "XseeViewWnd";

    unsafe fn paint_here(hwnd: HWND) {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        // 空白区贴图按整屏铺，窗口只取景。
        crate::glass::set_origin(hwnd);
        let rc = client_of(hwnd);
        let w = (rc.right - rc.left).max(1);
        let h = (rc.bottom - rc.top).max(1);
        let mem = CreateCompatibleDC(Some(hdc));
        let bmp = CreateCompatibleBitmap(hdc, w, h);
        let old = SelectObject(mem, HGDIOBJ(bmp.0));
        super::paint(mem, rc);
        let _ = BitBlt(hdc, 0, 0, w, h, Some(mem), 0, 0, SRCCOPY);
        SelectObject(mem, old);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(mem);
        let _ = EndPaint(hwnd, &ps);
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let x = (lp.0 & 0xffff) as u16 as i16 as i32;
        let y = ((lp.0 >> 16) & 0xffff) as u16 as i16 as i32;
        match msg {
            WM_PAINT => {
                paint_here(hwnd);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_SIZE => {
                resize(client_of(hwnd));
                LRESULT(0)
            }
            WM_VCLEAR => {
                if clear_msg(wp.0 as usize) {
                    kick();
                }
                LRESULT(0)
            }
            WM_VQUICK => {
                if quick_msg(wp.0 as usize) {
                    kick();
                }
                LRESULT(0)
            }
            WM_TIMER if wp.0 == TMR_SLIDE => {
                slide_tick();
                LRESULT(0)
            }
            WM_KEYDOWN => match key(wp.0 as u32) {
                Act::Leave => {
                    let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                    LRESULT(0)
                }
                Act::Full => LRESULT(0),
                _ => LRESULT(0),
            },
            WM_SETCURSOR => {
                SetCursor(Some(LoadCursorW(None, IDC_ARROW).unwrap_or_default()));
                LRESULT(1)
            }
            WM_DESTROY => {
                close();
                let _ = PostQuitMessage(0);
                LRESULT(0)
            }
            WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK | WM_MOUSEMOVE | WM_MBUTTONDOWN
            | WM_RBUTTONUP | WM_MOUSEWHEEL => match mouse(msg, wp, x, y) {
                Act::Leave => {
                    let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                    LRESULT(0)
                }
                _ => LRESULT(0),
            },
            _ => DefWindowProcW(hwnd, msg, wp, lp),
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

    pub fn run(path: &str) {
        unsafe {
            use windows::Win32::UI::HiDpi::{
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
            };
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let hinst = GetModuleHandleW(None).unwrap();
            let hinst = HINSTANCE(hinst.0);
            let (hicon, hicon_sm) = crate::appicon::load();
            let cls = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
                lpfnWndProc: Some(wndproc),
                hInstance: hinst,
                hIcon: hicon,
                hIconSm: hicon_sm,
                hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: PCWSTR(pw(CLASS).as_ptr()),
                ..Default::default()
            };
            let _ = RegisterClassExW(&cls);
            let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let _ = GetMonitorInfoW(mon, &mut mi);
            let ww = ((mi.rcWork.right - mi.rcWork.left) as f64 * 0.85) as i32;
            let wh = ((mi.rcWork.bottom - mi.rcWork.top) as f64 * 0.85) as i32;
            let wx = mi.rcWork.left + ((mi.rcWork.right - mi.rcWork.left) - ww) / 2;
            let wy = mi.rcWork.top + ((mi.rcWork.bottom - mi.rcWork.top) - wh) / 2;
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(pw(CLASS).as_ptr()),
                PCWSTR(pw("Xsee 看图").as_ptr()),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                wx,
                wy,
                ww,
                wh,
                None,
                None,
                Some(hinst),
                None,
            );
            let Ok(hwnd) = hwnd else { return };
            set_host(hwnd);
            // 独立看图窗也能开全屏对比：退出时至少要有个能收消息的宿主句柄。
            crate::cmp::set_host(hwnd);
            set_theme(&Theme::new(&crate::theme::default_name(), "", 1.25));
            if !open(path, None) {
                return;
            }
            let mut m = MSG::default();
            while GetMessageW(&mut m, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
            set_host(HWND::default());
        }
    }
}

pub fn run_cli(path: &str) {
    shell::run(path);
}
