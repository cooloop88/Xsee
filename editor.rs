#![allow(unsafe_op_in_unsafe_fn)]
//! Xsee 图像编辑窗口。菜单/工具条/对话框全部按 skin 自绘，
//! 像素运算在 crate::edit 里（移植自 nomacs 3.22.4 的同名功能）。
//!
//! 两种打开方式：
//! - `open_with`：整合进主程序时调用，在主进程内、由主消息循环驱动地建窗，不跑自己的循环。
//! - `run_standalone`：独立 exe（xedit_glass）入口，建窗后自己跑 GetMessage 循环直到退出。
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::anim::{ease_css, step_t};
use crate::theme::{self, Look, Theme, cref};
use crate::ui::menu;
use crate::ui::palette::{AccentRole, SkinRoles, StateRole, icon_ink};
use crate::ui::tokens::{Space, Tokens};
use crate::{edit, encode, glass};
use image::RgbaImage;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMNCRENDERINGPOLICY, DWMNCRP_DISABLED, DWMWA_NCRENDERING_POLICY,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::EM_SETSEL;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_CONTROL, VK_LBUTTON, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR};

const CLASS: &str = "XseeEditWnd";
const TITLE: &str = "Xsee 图像编辑";
const WM_NOTIFY_EDIT: u32 = WM_APP + 9;
/// 后台预览线算完一帧的回执：UI 线程收走结果贴屏。WM_APP 段自留，别和宿主撞号。
const WM_EDPREVIEW: u32 = WM_APP + 10;
/// 后台解码完首图的回执：UI 线程收走结果换上画布、撤掉"加载中"。
const WM_EDLOAD: u32 = WM_APP + 11;
/// 后台 commit 线算完全尺寸结果的回执：UI 线程记撤销点、换上画布。
const WM_EDCOMMIT: u32 = WM_APP + 12;
/// 选择器刚打开时原生输入框先**藏建**，等壳画上屏（WM_PAINT 尾）才露面。
/// 子窗一出生就可见的话，系统先把它画出来，主窗那一帧还在 WM_PAINT 队列里
/// 排队——打开瞬间屏幕上先冒出一条黑框（2026-11-10 主窗那边报的同一件事）。
/// open_pick 置位，WM_PAINT 消费。
static EDITS_ARMED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// 调整大小两个输入框的编辑光标（软件模拟的闪烁竖条）。这两个框是手绘控件、不是原生
/// EDIT 子窗，所以没有系统光标；这里自己用定时器驱动一个闪烁竖条当「输入标识」。
const TID_CARET: usize = 1;
const CARET_MS: u32 = 530;

const M_OPEN: usize = 500;
const M_SAVE: usize = 501;
const M_SAVEAS: usize = 502;
const M_UNDO: usize = 510;
const M_REDO: usize = 511;
const M_FIT: usize = 520;
const M_ACTUAL: usize = 521;
const M_ZOOMIN: usize = 522;
const M_ZOOMOUT: usize = 523;
const M_PAN: usize = 524;
const M_AUTOLEVEL: usize = 533;
const M_HUE: usize = 534;
const M_BALANCE: usize = 535;
const M_RESIZE: usize = 543;
const M_ROT90: usize = 544;
const M_ROT180: usize = 545;
const M_ROT270: usize = 546;
const M_FLIPH: usize = 547;
const M_FLIPV: usize = 548;
const M_CROP: usize = 549;
const M_ROTATE: usize = 553;
const M_SHARPEN: usize = 551;
/// 下栏「更多设置」：开/合右栏。
const M_MORE: usize = 554;
const M_ABOUT: usize = 570;

// 右上角三枚窗钮。命中 id 与主窗同一套语义（最小化/最大化/关闭），
// 字形、格子、悬停放大与气泡全部照主窗那张脸。
const T_MIN: usize = 600;
const T_MAX: usize = 601;
const T_CLOSE: usize = 602;

const D_OK: usize = 700;
const D_CANCEL: usize = 701;
const D_CLOSE: usize = 702;
const D_SLIDER: usize = 750;
const D_TITLEBAR: usize = 759;
const D_SAVE: usize = 730;
const D_DISCARD: usize = 731;
const D_STAY: usize = 732;
const D_KEEP: usize = 740;
const D_FW: usize = 742;
const D_FH: usize = 743;
/// 底坞参数条左侧的「← 返回」：等同取消，丢弃预览、退回工具键那一态。
const D_BACK: usize = 744;

#[derive(Clone, Copy)]
struct Mi {
    label: &'static str,
    key: &'static str,
    id: usize,
}

const fn mi(label: &'static str, key: &'static str, id: usize) -> Mi {
    Mi { label, key, id }
}

const TB_ROT_MENU: &[Mi] = &[
    mi("向左旋转 90°", "", M_ROT270),
    mi("向右旋转 90°", "", M_ROT90),
];
const TB_FLIP_MENU: &[Mi] = &[
    mi("水平翻转（左右）", "", M_FLIPH),
    mi("垂直翻转（上下）", "", M_FLIPV),
];

fn tb_items(id: usize) -> &'static [Mi] {
    match id {
        M_ROT90 => TB_ROT_MENU,
        M_FLIPH => TB_FLIP_MENU,
        _ => &[],
    }
}
/// 画布区右键菜单：只挂当前这张图真做得动的动作。撤销/重做没有历史时不出现，
/// 还原只在图被改过之后出现——和主窗口右键菜单同一个口径。
fn ctx_items(g: &Ed) -> Vec<Mi> {
    let mut v = Vec::new();
    if !g.redo.is_empty() {
        v.push(mi("重做(R)", "Ctrl+Y", M_REDO));
    }
    v.extend_from_slice(&[
        mi("向左旋转 90°", "", M_ROT270),
        mi("向右旋转 90°", "", M_ROT90),
        mi("旋转 180°", "", M_ROT180),
        mi("水平翻转（左右）", "", M_FLIPH),
        mi("垂直翻转（上下）", "", M_FLIPV),
        // 原左栏里只有这儿有入口的旋转角度，保留。
        mi("旋转角度(A)...", "", M_ROTATE),
        mi("适应窗口(F)", "Ctrl+0", M_FIT),
        mi("实际大小(100%)", "Ctrl+1", M_ACTUAL),
    ]);
    v
}

struct Tb {
    id: usize,
    label: &'static str,
    icon: u8,
}

const TOOLS: &[Tb] = &[
    Tb {
        id: M_SAVE,
        label: "保存",
        icon: 0,
    },
    Tb {
        id: M_UNDO,
        label: "撤销",
        icon: 1,
    },
    Tb {
        id: M_REDO,
        label: "重做",
        icon: 2,
    },
    Tb {
        id: 0,
        label: "",
        icon: 99,
    },
    Tb {
        id: M_PAN,
        label: "滚动",
        icon: 15,
    },
    Tb {
        id: M_CROP,
        label: "裁剪",
        icon: 3,
    },
    Tb {
        id: M_ZOOMOUT,
        label: "缩小",
        icon: 4,
    },
    Tb {
        id: M_ZOOMIN,
        label: "放大",
        icon: 5,
    },
    Tb {
        id: M_RESIZE,
        label: "调整大小",
        icon: 6,
    },
    Tb {
        id: M_ROT90,
        label: "旋转",
        icon: 7,
    },
    Tb {
        id: M_FLIPH,
        label: "翻转",
        icon: 8,
    },
    Tb {
        id: M_BALANCE,
        label: "颜色均衡",
        icon: 9,
    },
    Tb {
        id: M_HUE,
        label: "色调调整",
        icon: 10,
    },
    Tb {
        id: M_AUTOLEVEL,
        label: "自动色阶",
        icon: 11,
    },
    Tb {
        id: M_SHARPEN,
        label: "锐化",
        icon: 13,
    },
    Tb {
        id: M_MORE,
        label: "更多设置",
        icon: 14,
    },
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum PK {
    Resize,
    Rotate,
    Hue,
    Sharpen,
    Balance,
    Exit,
    /// 文件选择器（打开图像 / 另存为）：内容和输入归 `crate::pick`，壳仍走这一套对话框。
    Pick,
    /// 关于：一段说明 + 确定，替代原来的原生消息框。
    About,
}

impl PK {
    fn title(self) -> &'static str {
        match self {
            PK::Resize => "调整大小",
            PK::Rotate => "旋转",
            PK::Hue => "色调/饱和度",
            PK::Sharpen => "锐化",
            PK::Balance => "颜色均衡",
            PK::Exit => "保存更改",
            PK::Pick => "选择文件",
            PK::About => "关于 Xsee",
        }
    }
    fn labels(self) -> &'static [&'static str] {
        match self {
            PK::Resize => &["宽度", "高度"],
            PK::Rotate => &["角度"],
            PK::Hue => &["色相", "饱和度", "亮度"],
            PK::Sharpen => &["半径", "强度"],
            PK::Balance => &["红", "绿", "蓝"],
            PK::Exit | PK::Pick | PK::About => &[],
        }
    }
    fn steps(self) -> &'static [f64] {
        match self {
            PK::Resize => &[1.0, 1.0],
            PK::Rotate => &[15.0],
            // 小数步长一律 0.01：色相饱和/亮度、锐化都按这个最小单位吸附。
            // 角度（色相 5°、旋转 15°）和整数类（均衡/尺寸）单位不同，不变。
            PK::Hue => &[5.0, 0.01, 0.01],
            PK::Sharpen => &[0.01, 0.01],
            PK::Balance => &[5.0, 5.0, 5.0],
            PK::Exit | PK::Pick | PK::About => &[],
        }
    }
    /// 每一行拖得到的上下限。滑块的头出不了这一档，值也一律夹在它里面。
    fn ranges(self) -> &'static [(f64, f64)] {
        match self {
            PK::Resize => &[(1.0, 20000.0), (1.0, 20000.0)],
            PK::Rotate => &[(0.0, 360.0)],
            PK::Hue => &[(-180.0, 180.0), (0.0, 3.0), (-1.0, 1.0)],
            PK::Sharpen => &[(0.0, 10.0), (0.0, 3.0)],
            PK::Balance => &[(-100.0, 100.0), (-100.0, 100.0), (-100.0, 100.0)],
            PK::Exit | PK::Pick | PK::About => &[],
        }
    }
    /// 这一页拖滑块时要不要当场把效果算到图上给他看。
    /// 如今实时预览一律在降采样底图上算（见 `open_param`），模糊/锐化也快得跟得上，
    /// 九种参数全部实时；只有改尺寸的 Resize、改方向的 Rotate 例外——它们动了画布几何，
    /// 松手算一次即可，避免拖一路反复重排视图。
    fn live(self) -> bool {
        !matches!(self, PK::Resize | PK::Rotate)
    }
    /// 是不是「调参数」那一类：有滑块/输入框、需要实时预览、原地占住底坞那一条。
    /// 区别于 Exit/Pick/About——那三扇是真·模态对话框，仍走浮层壳。
    fn docked(self) -> bool {
        !matches!(self, PK::Exit | PK::Pick | PK::About)
    }
}

#[derive(Clone)]
struct Dlg {
    kind: PK,
    rect: RECT,
    vals: [f64; 3],
    focus: usize,
    buf: String,
    keep: bool,
    aspect: f64,
}

// 编辑器只在一个 UI 线程里碰 GDI 句柄；这里让全局状态能放进 OnceLock<Mutex<_>>。
// STANDALONE: 是否为独立 exe 模式。窗关时若为真才 PostQuitMessage 退出进程；
// 整合进主程序（open_with）时主循环是主窗口的，关了编辑窗不能把整个程序带走。
static STANDALONE: AtomicBool = AtomicBool::new(false);
unsafe impl Send for Ed {}

struct Ed {
    th: Theme,
    scale: f64,
    skin: String,
    density: String,
    look: Look,
    hwnd: HWND,
    path: PathBuf,
    /// 当前显示图 = `render_all_panes(基准, 四页参数)`。只**整体换掉**、从不就地改像素，
    /// 所以能和 `orig` / 基准共引用同一块内存（state 为空时三者就是同一块）。
    img: Arc<RgbaImage>,
    /// 原始图（重放基准链的源）。与 `img` 同源时是同一块内存，`Arc::ptr_eq` 能判。
    orig: Arc<RgbaImage>,
    /// 首图还在后台解码（RAW 全分辨率显影要 1 秒级）：窗口已弹出，画布显示"加载中"。
    loading: bool,
    /// 解码失败的提示（画布上替代"加载中"显示）。
    load_err: Option<String>,
    /// 最近一次存盘的结果（一句话），挂在标题栏上。
    /// 存盘失败必须让用户看见：否则「点了保存什么也没发生」和「已经存好」
    /// 在界面上完全无法区分——这正是 2026-11-26 那次「保存不了」的实际成因。
    save_msg: Option<String>,
    /// 当前加载代号：后台解完回传时比一下，过期的结果丢掉（换图快时不会把旧图贴上来）。
    load_gen: u64,
    iw: u32,
    ih: u32,
    zoom: f64,
    fit: bool,
    pan: (i32, i32),
    // 编辑状态：所有改动都落成参数，显示图由 render_base + 四页参数现算。
    /// 算子链，按用户实际操作顺序排列（裁剪/旋转/缩放/调色都在这一条里）。
    ops: Vec<EditOp>,
    // 历史：一步一份全量参数快照（几 KB，零像素）。撤销 = 换快照重算。
    undo: Vec<EditState>,
    redo: Vec<EditState>,
    /// 打开这张图时的初始状态（全默认）。撤销回它就等于没改，用来判脏——
    /// 比全图像素比较便宜得多，也不受「参数换了但图恰好一样」干扰。
    base_state: EditState,
    /// 正在进行的操作（同控件反复调合并成一步，换控件/离开功能才定案）。
    active_op: Option<ActiveOp>,
    crop_mode: bool,
    crop: Option<(i32, i32, i32, i32)>,
    crop_seed: Option<(i32, i32)>,
    drag_pan: Option<(i32, i32, i32, i32)>,
    font: HFONT,
    font_sm: HFONT,
    font_b: HFONT,
    font_num: HFONT,
    /// 工具栏那排字：按主窗口 Z_BAR 那一档的单字号和加粗建，三处工具栏才同一号字。
    bar_font: HFONT,
    /// 工具栏悬停高亮的补间进度（0..1，悬停档 0.14）：进条淡入、离条淡出。
    bar_t: f64,
    /// 左上角 Xsee 字标这一帧的实际矩形（含右侧分隔线）：鼠标进没进去按它判。
    brand_rect: RECT,
    /// 指针正压着字标：进/出各触发一次。
    brand_hot: bool,
    /// 字标波浪走了多少秒（0 = 从头开始）；`brand_live` 为假时画静止态。
    brand_t: f64,
    brand_live: bool,
    /// 每一枚图标的悬停放大状态（全软件图标共用 xsee_host::iconzoom）。
    /// 名字不叫 `zoom`：那一枚已经是"图片倍率"了，两个都叫 zoom 就读不出谁是谁。
    /// 右栏（编辑工具）当前展开补间：0 收起、1 全开。几何走 `zone_rects` 的
    /// `any_page`/`insp_t`，和主页右栏同一个出口，边距/条高/宽窄全随皮肤，不自定。
    insp_t: f64,
    /// 右栏本帧的栏矩形（paint_right_pane 写回），鼠标移动时判断指针是否在栏上。
    insp_rect: RECT,
    /// 曲线卡背景的亮度直方图（256 桶，隔 8 像素采样）：键 = 当前图缓冲指针，
    /// 换图或超 300ms 才重算（拖动预览每帧都是新图，不节流会拖慢节拍）。
    curve_hist_key: u64,
    curve_hist_at: Option<std::time::Instant>,
    curve_hist: [u32; 256],
    /// 右栏的目标态（「更多设置」那枚切换）：true = 摊开、false = 收拢。
    /// `insp_t` 由补间节拍往这个目标推，时长与主窗右栏同档 0.22s。
    insp_open: bool,
    /// 右栏当前页签：0 曝光 / 1 细节 / 2 颜色 / 3 特效。
    /// 每组的滑杆值按页签存，切页不丢。
    pane: usize,
    /// 右栏八组各自的参数值（每组可变长，按 pane_ctls 的扁平序号对齐）。拖动改这里，走后台线预览。
    pane_vals: Vec<Vec<f64>>,
    /// 右栏曲线控件的控制点序列 `[pane][ci]`：曲线类控件存 `Some(vec)`，其余 None。
    /// 与 pane_vals 平行，拖动/序列化/预览快照都按同一扁平 ci 索引。
    pane_curves: Vec<Vec<Option<Vec<f64>>>>,
    /// 基准 = `orig` 经 geoms/docks 算出来的那张（**不含**右栏参数）。
    /// 它是**可丢弃缓存**，不是历史：state 一变就置 None，下次要用时由 `ensure_base`
    /// 按 state 现算。所以它永远等于原图经参数链的结果，不会把右栏参数烘第二遍。
    pane_prev: Option<Arc<RgbaImage>>,
    /// 超限图（>26.8MP）的视口块。None = 显存里放的是整幅（正常路径，行为不变）。
    /// 基准一变就清空，由 `ensure_view_tile` 按当前可见区域重裁。
    view: Option<ViewBlock>,
    /// 右栏预览底图缓存（全分辨率，按基准 Arc 身份判命中）。
    pane_small: SmallPair,
    /// 右栏正拖着第几条滑杆（和底坞的 `row_drag` 分开）。
    pane_drag: Option<usize>,
    /// 右栏正在键盘输入的数值框：`(扁平控件序号, 输入缓冲, 是否已敲过键)`。
    /// 第三项支撑「第一次按键替换整串」：没有它，点进框再打 5 会得到
    /// 「12.505」而不是「5」（2026-11-26 核对发现）。
    /// 数值框是自绘的，不走原生 EDIT 子窗（那种要建/毁子窗，锁内 DestroyWindow
    /// 会同步回调把 UI 线程钉死）；这里沿用底坞 Resize 框那套软件输入：
    /// 点进框 → 收数字/退格 → Enter 提交、Esc 取消，光标复用 caret 定时器。
    pane_num: Option<(usize, String, bool)>,
    /// 合框曲线编辑器（RGB 曲线 / HSL 均衡 / 亮度曲线）的当前通道：
    /// 组首扁平序号 → 组内通道下标（0..组员数）。ART 的形式：一框多通道 + 切换钮。
    pane_curve_chn: std::collections::HashMap<usize, usize>,
    /// 曲线拖动抓着的点：激活控件扁平序号 + 点序号 + 是否已拖出框（松手删除）。
    pane_curve_grab: Option<(usize, usize, bool)>,
    /// 合框通道切换钮的矩形（组首扁平序号 → 各钮），paint 每帧刷新，mouse down 查。
    pane_chn_btns: std::collections::HashMap<usize, [RECT; 3]>,
    /// 右栏滑杆的预览结果（BGRA + 尺寸），拖时由后台线算出来贴屏，和底坞那张分开。
    pane_out_bgra: Vec<u8>,
    pane_out_wh: (u32, u32),
    /// 右栏控件命中表：页签 + 滑杆全登这里，和底坞那张 `dlg_ui` 分开。
    pane_ui: crate::ui::control::Ui,
    /// 右栏内容滚动偏移（像素，页内）。参数多时滚轮翻页，切页归零。
    pane_scroll: i32,
    /// 每张工具卡是否折叠：`[pane][card_ix]`，false=展开。默认全展开，切页/换图保留。
    /// 折叠的卡只画标题栏，不画卡内控件、不登记命中、不计入内容高度。
    pane_fold: Vec<Vec<bool>>,
    /// 工具卡电源开关（ART 卡头的 ⏻）：卡关 = 该卡整段不进 arp，算子跳过，可对比。
    pane_card_on: Vec<Vec<bool>>,
    /// 色轮底图缓存：(边长, BGRA 像素)。按边长生成一次，拖动时只重画指针。
    wheel_cache: Option<(i32, Vec<u8>)>,
    hover_zoom: crate::iconzoom::Sheet,
    /// 指针现在压着哪一枚图标（`hover_zoom.hit` 在鼠标消息里问出来的）。
    zoom_hot: u64,
    /// 探针钉死的那一枚（`XSEE_HV_ICON=<组>:<命令号>`，见 xsee_host::iconzoom）。
    zoom_pin: u64,
    /// 底坞这一帧量到的整宽（物理像素）：下一帧摆位照它，不再现算，第一帧用估值。
    dock_w: i32,
    /// 顶条这枚胶囊这一帧量到的内容宽：图标 + 文件名的实际宽，再加读数那一段的固定档
    /// ——尺寸和百分比每缩放一次都在变字数，让它牵着胶囊宽的会造成整条左右跳。
    pill_w: i32,
    tb_open: Option<usize>,
    /// 画布区右键菜单：开没开、这一页挂哪几条、锚在鼠标那一点。
    ctx_open: bool,
    ctx_items: Vec<Mi>,
    ctx_at: (i32, i32),
    /// 右栏下拉的选项弹层：开没开、挂在哪条控件（扁平序号）、锚在 combo 左下、
    /// 行列表（label = 选项文本，id = EP_PICKROW + 选项下标）。
    pick_open: bool,
    pick_ctl: usize,
    pick_at: (i32, i32),
    pick_items: Vec<Mi>,
    /// 这一下左键刚把右键菜单收掉：紧跟着的那下双击不算"画布双击关窗"。
    pop_dismissed: bool,
    /// 本窗唯一的一张控件表：每帧开头清空，画的时候登记，鼠标命中只查它。
    /// 弹层行（`menu::draw_panel`）也登在这张表里，不再单存一份 `pop_rows`。
    ui: crate::ui::control::Ui,
    /// 工具条那一行。
    tb_ui: crate::ui::control::Ui,
    /// 标题栏右上角那三枚窗钮（最小化/最大化/关闭）的命中表。
    title_ui: crate::ui::control::Ui,
    dlg: Option<Dlg>,
    /// 参数框那张表：按钮、标题条、数值框、勾选、滑块全在这。登记走 `add_front`，
    /// 先登记的排在表尾，反序命中就是"先登记者优先"，和旧 `dlg_rows` 逐点一致。
    dlg_ui: crate::ui::control::Ui,
    /// 打开参数框时那张图。拖滑块时的预览一律从它身上算，取消就整张还回它
    /// 打开参数框时那张图（取消就整张还回它）。用 `Arc` 与 `dlg_prev` 共引用：
    /// 以前这两份是各自深拷的同一张图，50MP 就是白占 200MB；预览每次拖动还会再
    /// 深拷一份（`Arc::new(g.dlg_base.clone())`）——三份拷贝全没了。
    dlg_base: Option<Arc<RgbaImage>>,
    /// 预览底图：与 `dlg_base` **同一个 Arc**（不再深拷第二份）。实际出图尺寸由
    /// `preview_async` 按当前 zoom 经 `preview_target_wh` 决定，不再固定 1100px。
    /// 几何类（Resize/Rotate）始终整张原图、不降采样。
    /// Arc 是给后台预览线用的——每次拖动快照只加引用计数，不整张深拷贝。
    dlg_prev: Option<Arc<RgbaImage>>,
    /// 降采样预览贴屏用的 BGRA 缓冲与尺寸。paint 里若有它就用它替主图 g.img/g.iw/g.ih，
    /// 这样预览不碰原图数据、尺寸也不变，取消时直接丢弃即可整张还原。
    prev_bgra: Vec<u8>,
    prev_wh: (u32, u32),
    /// 按住框的标题条在拖这扇框：按下点相对框左上的偏移
    dlg_drag: Option<(i32, i32)>,
    /// 拖动浮层时磨砂面的源：拖动首帧从**还没盖对话框的完整背景**烘一张整屏糊影，
    /// 之后每帧按框当前位置取一块。和主窗口 `App.dlg_frost` 同一套修法——
    /// 拖动帧离屏缓冲只画脏区，现抓底会抓到没画过的空像素，露出一块跟手的色板。
    dlg_frost: Option<crate::glass::Frost>,
    /// 底坞「功能键 ↔ 参数条」的切换补间（0=功能键，1=参数条）：0.12s，内容 12px 滑入。
    /// 参数功能不再弹浮层，而是就地占住底坞那一条，图不被盖、布局不动。
    bar_swap: f64,
    /// 按住第几行滑块在拖
    row_drag: Option<usize>,
    pt: (i32, i32),
    notify: Option<isize>,
    dirty: bool,
    /// 调整大小输入框的软件光标可见性（闪烁用）：true 时画竖条、false 时藏起。
    caret_on: bool,
    /// 文件选择器跟参数框同住一层：内容、输入、命中全在 `crate::pick`，壳仍走 `dlg`。
    pick: Option<crate::pick::Pick>,
    /// 选择器的三个回执：窗关掉之后才跑（`finalize_pick` 里，锁外）。
    pick_hooks: Option<crate::pick::Hooks>,
    /// 这一下关窗是"确定了"还是"取消了"，决定了 `pick_hooks` 里跑哪一个。
    pick_close: Option<PickClose>,
}

/// 选择器关窗时带着的结果。
enum PickClose {
    Done(crate::pick::Outcome),
    Cancel,
}

fn ed() -> &'static Mutex<Ed> {
    static E: OnceLock<Mutex<Ed>> = OnceLock::new();
    E.get_or_init(|| {
        Mutex::new(Ed {
            th: Theme::new(&theme::default_name(), "normal", 1.0),
            scale: 1.0,
            skin: theme::default_name(),
            density: "normal".into(),
            look: Look::default(),
            hwnd: HWND::default(),
            path: PathBuf::new(),
            img: Arc::new(RgbaImage::new(1, 1)),
            orig: Arc::new(RgbaImage::new(1, 1)),
            loading: false,
            load_err: None,
            save_msg: None,
            load_gen: 0,
            iw: 1,
            ih: 1,
            zoom: 1.0,
            fit: true,
            pan: (0, 0),
            ops: Vec::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            base_state: EditState::default(),
            active_op: None,
            crop_mode: false,
            crop: None,
            crop_seed: None,
            drag_pan: None,
            font: HFONT::default(),
            font_sm: HFONT::default(),
            font_b: HFONT::default(),
            font_num: HFONT::default(),
            bar_font: HFONT::default(),
            bar_t: 0.0,
            brand_rect: RECT::default(),
            brand_hot: false,
            brand_t: 0.0,
            brand_live: false,
            insp_t: 1.0,
            insp_rect: RECT::default(),
            curve_hist_key: 0,
            curve_hist_at: None,
            curve_hist: [0; 256],
            insp_open: true,
            pane: 0,
            pane_vals: (0..EP_TAB_NAMES.len())
                .map(|p| pane_ctls(p).iter().map(|c| c.init).collect())
                .collect(),
            pane_curves: (0..EP_TAB_NAMES.len()).map(pane_curve_init).collect(),
            pane_fold: (0..EP_TAB_NAMES.len())
                .map(default_folded)
                .collect(),
            pane_card_on: (0..EP_TAB_NAMES.len())
                .map(|p| vec![true; pane_cards(p).len()])
                .collect(),
            wheel_cache: None,
            pane_prev: None,
            view: None,
            pane_small: SmallPair::default(),
            pane_drag: None,
            pane_num: None,
            pane_curve_chn: std::collections::HashMap::new(),
            pane_curve_grab: None,
            pane_chn_btns: std::collections::HashMap::new(),
            pane_out_bgra: Vec::new(),
            pane_out_wh: (0, 0),
            pane_ui: crate::ui::control::Ui::new(),
            pane_scroll: 0,
            hover_zoom: crate::iconzoom::Sheet::default(),
            zoom_hot: crate::iconzoom::NONE,
            zoom_pin: crate::iconzoom::pin_from_env(),
            dock_w: 0,
            pill_w: 0,
            tb_open: None,
            ctx_open: false,
            ctx_items: Vec::new(),
            ctx_at: (0, 0),
            pick_open: false,
            pick_ctl: 0,
            pick_at: (0, 0),
            pick_items: Vec::new(),
            pop_dismissed: false,
            ui: crate::ui::control::Ui::new(),
            tb_ui: crate::ui::control::Ui::new(),
            title_ui: crate::ui::control::Ui::new(),
            dlg: None,
            dlg_ui: crate::ui::control::Ui::new(),
            dlg_base: None,
            dlg_prev: None,
            prev_bgra: Vec::new(),
            prev_wh: (0, 0),
            dlg_drag: None,
            dlg_frost: None,
            bar_swap: 0.0,
            row_drag: None,
            pt: (-1, -1),
            notify: None,
            dirty: false,
            caret_on: false,
            pick: None,
            pick_hooks: None,
            pick_close: None,
        })
    })
}

fn pw(s: &str) -> &'static [u16] {
    // 字体名就那几样：按值缓存住。原来每次 Box::leak 一份，跨 DPI 显示器
    // 拖几个来回就攒几份永远不还的内存。
    static SEEN: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, &'static [u16]>>,
    > = std::sync::OnceLock::new();
    let mut m = SEEN
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
        .lock()
        .unwrap();
    if let Some(v) = m.get(s) {
        return *v;
    }
    let leaked: &'static [u16] = Box::leak(
        s.encode_utf16()
            .chain([0])
            .collect::<Vec<u16>>()
            .into_boxed_slice(),
    );
    m.insert(s.to_string(), leaked);
    leaked
}

fn stem(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string()
}

fn over(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

/// 悬停只在统一命中表里问：控件刚才已按绘制矩形登记，这里把指针底下那一枚的 id
/// 对回来，并把这枚的 `State::hover` 落到表里。绘制与命中因此永远同一份矩形。
fn hot_at(ui: &mut crate::ui::control::Ui, id: usize, pt: (i32, i32)) -> bool {
    let hot = ui.id_at(pt.0, pt.1) == Some(id);
    if let Some(i) = ui.find(id) {
        ui.controls[i].state.hover = hot;
    }
    hot
}

unsafe fn fill(hdc: HDC, r: &RECT, c: u32) {
    let b = CreateSolidBrush(cref(c));
    let _ = FillRect(hdc, r, b);
    let _ = DeleteObject(HGDIOBJ(b.0));
}

unsafe fn frame(hdc: HDC, r: &RECT, c: u32) {
    let b = CreateSolidBrush(cref(c));
    let _ = FrameRect(hdc, r, b);
    let _ = DeleteObject(HGDIOBJ(b.0));
}

// ── 下面这组条带工艺与主窗口同一套：尺寸令牌、底色、蚀刻边、悬停态全部照搬，
//    编辑器不再自成一套比例。

fn bands(th: &Theme) -> bool {
    th.style != theme::Style::Plain
}

/// 三套完整版式的判据全部走 theme::Style，和主窗口问的是同一句：
/// 同一套皮肤在两扇窗里不会走出两个答案。
fn fine(th: &Theme) -> bool {
    th.style.is_fine()
}

/// 圆角裁剪。GDI 的裁剪区没有栈：先把当前那份取出来存着，画完再放回去。
unsafe fn round_clip(hdc: HDC, r: &RECT, rad: i32) -> glass::RoundScope {
    glass::round_begin(hdc, r, rad)
}

unsafe fn unround(hdc: HDC, keep: glass::RoundScope) {
    glass::round_end(hdc, keep);
}



unsafe fn hline(hdc: HDC, x0: i32, x1: i32, y: i32, c: u32) {
    fill(
        hdc,
        &RECT {
            left: x0,
            top: y,
            right: x1.max(x0 + 1),
            bottom: y + 1,
        },
        c,
    );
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

unsafe fn xmark(hdc: HDC, cx: i32, cy: i32, d: i32, col: u32) {
    let a = [
        POINT {
            x: cx - d,
            y: cy - d,
        },
        POINT {
            x: cx + d,
            y: cy + d,
        },
    ];
    let b = [
        POINT {
            x: cx + d,
            y: cy - d,
        },
        POINT {
            x: cx - d,
            y: cy + d,
        },
    ];
    line(hdc, col, 1, a[0].x, a[0].y, a[1].x, a[1].y);
    line(hdc, col, 1, b[0].x, b[0].y, b[1].x, b[1].y);
}

/// 窗钮字形：最小化一道横、最大化一个框、关闭一个叉。笔画尺寸按主窗 `wbtn_glyph`
/// 的同一组比例从图标实际边长推，换 DPI 与主窗同形。
unsafe fn wbtn_glyph(hdc: HDC, id: usize, cx: i32, cy: i32, sz: i32, col: u32) {
    let arm = ((sz as f64 * 5.0 / 18.0).round() as i32).max(2);
    let fs = ((sz as f64 * 4.0 / 18.0).round() as i32).max(1);
    let fb = ((sz as f64 * 3.0 / 18.0).round() as i32).max(1);
    match id {
        T_MIN => hline(hdc, cx - arm, cx + arm, cy, col),
        T_MAX => frame(
            hdc,
            &RECT {
                left: cx - fs,
                top: cy - fs,
                right: cx + fs,
                bottom: cy + fb,
            },
            col,
        ),
        _ => xmark(hdc, cx, cy, arm, col),
    }
}

/// 画字与量字都转给统一层：编辑窗原来自己抄了一份，字色与量宽口径容易跟主窗漂开。
unsafe fn txt(hdc: HDC, r: &RECT, s: &str, c: u32, font: HFONT, extra: DRAW_TEXT_FORMAT) {
    crate::ui::paint_gdi::text(hdc, r, s, c, font, extra);
}

unsafe fn text_w(hdc: HDC, s: &str, font: HFONT) -> i32 {
    crate::ui::paint_gdi::measure(hdc, s, font).0
}

unsafe fn mk_font(px: i32, bold: bool, face: &str) -> HFONT {
    crate::ui::fonts::make(face, px, bold)
}

unsafe fn line(hdc: HDC, c: u32, w: i32, x0: i32, y0: i32, x1: i32, y1: i32) {
    let p = CreatePen(PS_SOLID, w, cref(c));
    let old = SelectObject(hdc, HGDIOBJ(p.0));
    let _ = MoveToEx(hdc, x0, y0, None);
    let _ = LineTo(hdc, x1, y1);
    SelectObject(hdc, old);
    let _ = DeleteObject(HGDIOBJ(p.0));
}

unsafe fn glyph(hdc: HDC, f: HFONT, r: &RECT, s: &str, c: u32) {
    txt(hdc, r, s, c, f, DT_CENTER | DT_SINGLELINE | DT_VCENTER);
}

/// 图标画法一律转给 `crate::glyphs`。
///
/// 这里原来自己抄了一套，有两处比主窗那套差：
/// 填充用逐条 `Polygon`，带洞的字形（"i"、齿轮孔）会被填成一块饼；描边用
/// `CreatePen(PS_GEOMETRIC)`，折角是方的。统一层用 `PolyPolygon` + 圆头笔，
/// 所以换过去之后图标会更顺眼，但这是观感变化，不是等价搬迁。
unsafe fn fill_svg(hdc: HDC, x: i32, y: i32, u: f64, col: u32, bg: u32, alpha: f64, d: &str) {
    crate::glyphs::fill_svg(hdc, x, y, u, col, bg, alpha, d)
}

unsafe fn stroke_svg(hdc: HDC, x: i32, y: i32, u: f64, col: u32, w: f64, d: &str) {
    crate::glyphs::stroke_svg(hdc, x, y, u, col, w, d)
}

unsafe fn ell_svg(
    hdc: HDC,
    x: i32,
    y: i32,
    u: f64,
    col: u32,
    bg: u32,
    alpha: f64,
    cx: f64,
    cy: f64,
    r: f64,
) {
    crate::glyphs::ell_svg(hdc, x, y, u, col, bg, alpha, cx, cy, r)
}

unsafe fn ell_stroke_svg(
    hdc: HDC,
    x: i32,
    y: i32,
    u: f64,
    col: u32,
    w: f64,
    cx: f64,
    cy: f64,
    r: f64,
) {
    crate::glyphs::ell_stroke_svg(hdc, x, y, u, col, w, cx, cy, r)
}

/// 编辑窗那套数字码对应的具名槽：主题里写了 `ed-*` 就换主题那枚，没写才走下面的手绘。
/// 和菜单命令号一样，名字按码写死，脚本据此给 47 套图标库补图。
fn ed_glyph(code: u8) -> Option<&'static crate::glyphs::Glyph> {
    const NAMES: [&str; 22] = [
        "ed-save", "ed-undo", "ed-redo", "ed-crop", "ed-zoomout", "ed-zoomin", "ed-resize",
        "ed-rotate", "ed-flip", "ed-balance", "ed-hue", "ed-autolevel", "ed-blur", "ed-sharpen",
        "ed-healing", "ed-pan", "ed-file", "ed-edit", "ed-filter", "ed-fx", "ed-help", "ed-back",
    ];
    NAMES
        .get(code as usize)
        .and_then(|name| crate::glyphs::icon_named(name))
}

/// 工具条图标：24 格网 + SVG 折线，工艺照主窗口 browse.rs 的 icon()。
/// 线宽以格为单位，随按钮尺寸缩放；实心块用 alpha 叠到底色上，和设计稿的 opacity 对齐。
unsafe fn icon(hdc: HDC, code: u8, r: &RECT, bg: u32, c: u32) {
    let sz = (r.right - r.left).min(r.bottom - r.top);
    if sz <= 0 {
        return;
    }
    if let Some(g) = ed_glyph(code) {
        crate::glyphs::paint(hdc, g, r.left, r.top, sz, c, bg);
        return;
    }
    // 底坞图标也走 AA 瓷砖：和别的窗口同一支 4× 超采样笔，不再被 GDI 直画成锯齿。
    // 灰度墨交给 aa_draw：icon_sq 以 gray 作墨、黑作底，填充的 opacity 自然折进覆盖率。
    if crate::glyphs::aa_draw(hdc, code as usize, r.left, r.top, sz, c, |dc, u, gray| {
        let s = (24.0 * u).round().max(1.0) as i32;
        icon_sq(dc, code, 0, 0, s, 0x00000000, gray);
    }) {
        return;
    }
    // 烘不出来退回直画，宁可锯齿也不画空。
    icon_sq(hdc, code, r.left, r.top, sz, bg, c);
}

/// [`icon`] 的不等边版本：果冻按压把图标压扁时，先烘正方形 AA 瓷砖再拉伸贴过去，
/// 一样保住抗锯齿；烘不出来退回世界变换直画。
unsafe fn icon_box(hdc: HDC, code: u8, x: i32, y: i32, w: i32, h: i32, bg: u32, c: u32) {
    if w <= 0 || h <= 0 {
        return;
    }
    if let Some(g) = ed_glyph(code) {
        crate::glyphs::paint_box(hdc, g, x, y, w, h, c, bg);
        return;
    }
    if w == h {
        icon(
            hdc,
            code,
            &RECT {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            },
            bg,
            c,
        );
        return;
    }
    let sz = w.max(h);
    if let Some(bmp) = crate::glyphs::aa_bake_draw(hdc, code as usize, sz, c, |dc, u, gray| {
        let s = (24.0 * u).round().max(1.0) as i32;
        icon_sq(dc, code, 0, 0, s, 0x00000000, gray);
    }) {
        if crate::glass::scratch_blit_box(hdc, x, y, w, h, bmp, sz) {
            return;
        }
    }
    crate::glyphs::vector_box(hdc, x, y, w, h, |dc, gx, gy, s| {
        icon_sq(dc, code, gx, gy, s, bg, c)
    });
}

/// 方形格子里的原画法（边长 `sz`，左上角 `(x, y)`）。
unsafe fn icon_sq(hdc: HDC, code: u8, x: i32, y: i32, sz: i32, bg: u32, c: u32) {
    let u = sz as f64 / 24.0;
    match code {
        0 => {
            // 保存：软盘
            fill_svg(hdc, x, y, u, c, bg, 0.34, "M5 4h10.5L19 7.5V20H5z");
            stroke_svg(hdc, x, y, u, c, 2.0, "M5 4h10.5L19 7.5V20H5z");
            stroke_svg(hdc, x, y, u, c, 2.0, "M8 4v5h6.5V4");
            fill_svg(hdc, x, y, u, c, bg, 0.55, "M8 13h8v7H8z");
        }
        1 => {
            // 撤销：回旋箭头
            stroke_svg(hdc, x, y, u, c, 2.4, "M4.5 10h9.5a5 5 0 0 1 0 10H10");
            stroke_svg(hdc, x, y, u, c, 2.4, "M4.5 10l4-4M4.5 10l4 4");
        }
        2 => {
            stroke_svg(hdc, x, y, u, c, 2.4, "M19.5 10H10a5 5 0 0 0 0 10h4");
            stroke_svg(hdc, x, y, u, c, 2.4, "M19.5 10l-4-4M19.5 10l-4 4");
        }
        3 => {
            // 裁剪：两条拐角线
            stroke_svg(hdc, x, y, u, c, 2.2, "M7 3v14h14");
            stroke_svg(hdc, x, y, u, c, 2.2, "M3 7h14v14");
        }
        4 | 5 => {
            // 缩小 / 放大：放大镜 + 中间符号，和主窗口"查找"同一画法
            ell_stroke_svg(hdc, x, y, u, c, 2.4, 10.5, 10.5, 6.4);
            stroke_svg(hdc, x, y, u, c, 2.4, "M15.2 15.2 20 20");
            stroke_svg(hdc, x, y, u, c, 2.0, "M7.4 10.5h6.2");
            if code == 5 {
                stroke_svg(hdc, x, y, u, c, 2.0, "M10.5 7.4v6.2");
            }
        }
        6 => {
            // 调整大小：对角双箭头
            stroke_svg(
                hdc,
                x,
                y,
                u,
                c,
                2.2,
                "M14.5 4H20v5.5M9.5 20H4v-5.5M20 4l-6 6M4 20l6-6",
            );
        }
        7 => {
            // 旋转：右上开口的弧形箭头
            stroke_svg(hdc, x, y, u, c, 2.4, "M21 4.5V10h-5.5");
            stroke_svg(hdc, x, y, u, c, 2.4, "M19 15a8 8 0 1 1-2-8.5L21 10");
        }
        8 => {
            // 翻转：左右镜像，带中轴
            fill_svg(hdc, x, y, u, c, bg, 1.0, "M10 5v14l-7-7z");
            fill_svg(hdc, x, y, u, c, bg, 0.55, "M14 5v14l7-7z");
            stroke_svg(hdc, x, y, u, c, 1.8, "M12 3v18");
        }
        9 => {
            // 颜色均衡：三条滑轨 + 滑块
            stroke_svg(hdc, x, y, u, c, 2.2, "M4 7h16M4 12h16M4 17h16");
            ell_svg(hdc, x, y, u, c, bg, 1.0, 8.0, 7.0, 2.3);
            ell_svg(hdc, x, y, u, c, bg, 1.0, 15.5, 12.0, 2.3);
            ell_svg(hdc, x, y, u, c, bg, 1.0, 11.0, 17.0, 2.3);
        }
        10 => {
            // 色调调整：色相环，右半格填色
            ell_stroke_svg(hdc, x, y, u, c, 2.2, 12.0, 12.0, 8.0);
            fill_svg(hdc, x, y, u, c, bg, 0.3, "M12 4a8 8 0 0 1 0 16z");
            stroke_svg(hdc, x, y, u, c, 2.0, "M12 4v16");
        }
        11 => {
            // 自动色阶：直方图
            fill_svg(
                hdc,
                x,
                y,
                u,
                c,
                bg,
                1.0,
                "M4 20v-7h2.6v7zM9 20V8h2.6v12zM14 20v-9h2.6v9zM19 20V5h2.6v15z",
            );
            stroke_svg(hdc, x, y, u, c, 2.0, "M3 21h18");
        }
        13 => {
            // 锐化：四角星
            fill_svg(
                hdc,
                x,
                y,
                u,
                c,
                bg,
                1.0,
                "M12 3l2.2 6.8L21 12l-6.8 2.2L12 21l-2.2-6.8L3 12l6.8-2.2z",
            );
        }
        14 => {
            // 消除斑点：圈住散点
            ell_stroke_svg(hdc, x, y, u, c, 2.2, 12.0, 12.0, 8.0);
            ell_svg(hdc, x, y, u, c, bg, 1.0, 9.0, 9.0, 1.5);
            ell_svg(hdc, x, y, u, c, bg, 1.0, 15.0, 10.0, 1.2);
            ell_svg(hdc, x, y, u, c, bg, 1.0, 10.5, 15.0, 1.6);
            ell_svg(hdc, x, y, u, c, bg, 1.0, 14.5, 15.0, 1.0);
        }
        15 => {
            // 滚动：四向平移箭头
            stroke_svg(hdc, x, y, u, c, 2.2, "M12 4v16M4 12h16");
            fill_svg(
                hdc,
                x,
                y,
                u,
                c,
                bg,
                1.0,
                "M12 2.5l3.2 4.5H8.8zM12 21.5l3.2-4.5H8.8zM2.5 12l4.5-3.2v6.4zM21.5 12l-4.5-3.2v6.4z",
            );
        }
        // 以下五枚是左栏（菜单入口）的图标，图形直接取主窗口 icon_line 同一批 SVG 路径。
        16 => {
            // 文件：折角的一张纸
            fill_svg(hdc, x, y, u, c, bg, 0.35, "M6 3h8l4 4v14H6z");
            stroke_svg(hdc, x, y, u, c, 1.8, "M6 3h8l4 4v14H6z");
            stroke_svg(hdc, x, y, u, c, 1.8, "M14 3v4h4");
        }
        17 => {
            // 编辑：一支笔
            stroke_svg(hdc, x, y, u, c, 1.8, "M4.6 19.4h3.3l10-10-3.3-3.3-10 10z");
            fill_svg(
                hdc,
                x,
                y,
                u,
                c,
                bg,
                0.85,
                "m15.6 4.1 4.3 4.3 1.3-1.3c.45-.45.45-1.18 0-1.63l-2.67-2.67c-.45-.45-1.18-.45-1.63 0z",
            );
        }
        18 => {
            // 过滤：漏斗
            fill_svg(
                hdc,
                x,
                y,
                u,
                c,
                bg,
                0.3,
                "M4 4.5h16l-6 7.2v6.3l-4 2.1v-8.4z",
            );
            stroke_svg(hdc, x, y, u, c, 1.8, "M4 4.5h16l-6 7.2v6.3l-4 2.1v-8.4z");
        }
        19 => {
            // 效果：一枚星标
            fill_svg(
                hdc,
                x,
                y,
                u,
                c,
                bg,
                1.0,
                "m12 3 2.7 5.7 6.3.8-4.6 4.3 1.2 6.2L12 17l-5.6 3 1.2-6.2L3 9.5l6.3-.8z",
            );
        }
        20 => {
            // 帮助：圈里一个 i
            ell_stroke_svg(hdc, x, y, u, c, 1.8, 12.0, 12.0, 8.7);
            stroke_svg(hdc, x, y, u, c, 2.0, "M12 11.2v5.2");
            ell_svg(hdc, x, y, u, c, bg, 1.0, 12.0, 7.8, 1.2);
        }
        21 => {
            // 返回：一横一折的左箭头（底坞参数条左上那枚）。和工具键走同一支笔，
            // 悬停放大才不会因为"字模放大"发虚。
            stroke_svg(hdc, x, y, u, c, 2.2, "M19.5 12H6");
            stroke_svg(hdc, x, y, u, c, 2.2, "M6 12l5.2-5.2M6 12l5.2 5.2");
        }
        _ => {}
    }
}

#[derive(Clone, Copy)]
struct Lay {
    client: RECT,
    /// 顶上那枚标题胶囊
    title: RECT,
    /// 右上角三枚窗钮占的那一格（坐在顶条本体上，不再单独铺胶囊）
    cap: RECT,
    /// 右栏本体（编辑工具）：和主页右栏同一套 `zone_rects` 出口
    insp: RECT,
    /// 右栏页内容区（页签条以下）：滑杆按这个区排
    page: RECT,
    /// 底部浮坞：所有工具都在这一条上
    bar: RECT,
    /// 中间那块画布：图铺在这里，四边到浮片都是同一条缝
    canvas: RECT,
}

/// 悬浮玻璃版的摆法，和主窗口一模一样：墙吃满整窗，顶条、左栏、底坞是三块压在墙上的
/// 浮片，画布是中间那块净区。缝和条高都从 crate::glass 那一套取，四扇窗对得上；
/// 栏的形式是一套系统：这四条矩形和主界面走**同一个出口** `Layout::zone_rects`，
/// 缝、到窗边的距离、条高、宽窄、浮起还是通栏全部看皮肤里那一块板的 `L.*`。
/// 以前这里自己按"浮胶囊"写死了一套数（`m` 缝 + 按内容量居中），所以主界面换成
/// 通栏那一档它不动——他 2026-11-06 定：改主画面，其他窗要自动跟着变，不是照着抄一遍。
fn lay(rc: RECT, g: &Ed) -> Lay {
    let th = &g.th;
    let k = th.scale;
    let px = |v: f64| (v * k).round() as i32;
    let tk = Tokens::new(k);
    let m = tk.space(Space::Md);
    let h = tk.bar_h();
    // 编辑窗没有左栏，画布左缘只取窗口到板的那道边（`L.left` 的 edge），
    // 不再让一条 56px 的假栏把图顶到中间去。
    let e_l = th.layout.left.edge_px(k, th.layout.left.gap_px(k, m));
    let zi = crate::ui::layout::ZoneIn {
        m,
        bar_h: h,
        // 编辑窗没有左栏：rail_t 固定 0，rail 收成零宽，画布从窗口内缘起。
        rail_open: 0,
        rail_t: 0.0,
        // 右栏（编辑工具）和主页右栏走同一个 `zone_rects` 出口：宽窄取皮肤
        // `L.right`，边距/页签高/页缝也全从那里出，`org_w=0` 表示用缺省宽。
        insp_t: g.insp_t,
        // 编辑窗右栏开合走匀速：insp_t 线性推进，宽度也线性，不再套 cubic-bezier。
        insp_linear: true,
        org_w: 0,
        dock_w: g.dock_w,
        pill_need: g.pill_w,
        any_page: true,
        detail: false,
        pane_head_h: 0,
        page_dy: 0,
        tree_rows: 0,
        tree_on: false,
        row: 0,
    };
    let z = th.layout.zone_rects(rc, k, &zi);
    // 右栏开合的 0.22 秒里，画布右缘锁定到**终态**：图只在第一帧按终态算一次尺寸，
    // 动画全程不重缩。否则 wall_r 每帧变 → zoom_at 每帧变 → 图整块重缩，
    // 采样点逐帧挪，看着就是"中间图像像素在跳"（用户 2026-11-24 确认的抖）。
    // 右栏本体仍用 z.insp（真实 insp_t）照常滑动——它本来就是浮在画布上的一层。
    // 拨到终态会在动画起步时让图尺寸跳一次，但那时注意力在刚点的按钮上；
    // 到动画终点 z.wall_r 正好等于这个值，收尾不会再跳。
    let animating = g.insp_t > 0.001 && g.insp_t < 0.999;
    let wall_r = if animating {
        let mut zf = zi;
        zf.insp_t = if g.insp_open { 1.0 } else { 0.0 };
        th.layout.zone_rects(rc, k, &zf).wall_r
    } else {
        z.wall_r
    };
    let mut title = z.pill;
    // 关闭栏并进上栏本体，和主窗同一条规则：顶条的面一直铺到窗钮右缘（同一个圆角、
    // 同一条边）。右缘位置与三枚钮的格子/内衬/缝全部取同一批皮肤槽
    // `L.slots.top.item.cap.*`，缺省值与主窗那张表逐项一致，任何皮肤都跟着主窗走。
    let cap_slot = th.layout.slots.top.item("cap");
    let side = cap_slot
        .and_then(|i| i.cell)
        .map(|v| px(v))
        .unwrap_or_else(|| tk.item_side());
    let cpad = cap_slot
        .and_then(|i| i.pad)
        .map(|v| px(v))
        .unwrap_or(px(6.0));
    let cgap = cap_slot.and_then(|i| i.gap).map(|v| px(v)).unwrap_or(0);
    let gaps = if cap_slot.and_then(|i| i.gap).is_some() {
        cgap * 2
    } else {
        0
    };
    let cap_w = cpad * 2 + side * 3 + gaps;
    let right = (rc.right - th.layout.slots.top.pad(crate::ui::layout::Pad::R, k, m))
        .max(title.left + cap_w);
    let cap = RECT {
        left: right - cap_w,
        top: title.top,
        right,
        bottom: title.bottom,
    };
    if cap.right > title.right {
        title.right = cap.right;
    }
    let bar = z.dock;
    Lay {
        client: rc,
        title,
        cap,
        insp: z.insp,
        page: z.page,
        bar,
        canvas: RECT {
            // 编辑窗没有左栏：画布左边直接贴窗口内缘，只留一道边距。
            left: rc.left + e_l + th.layout.left.gap_px(k, m),
            top: z.wall_t,
            // 右栏动画期间锁终态（见上），图不跟着每帧重缩。
            right: wall_r,
            bottom: z.wall_b,
        },
    }
}

/// 当前实际贴屏的图尺寸：与 paint 里贴屏三分支同优先级（右栏预览 > 底坞预览 > 主图）。
/// 显示映射（fit/zoom/pan）统一用它，保证预览帧与完整帧尺寸不跳、位置不偏。
/// 图片在屏幕上的逻辑尺寸：**永远等于原图/基准图的尺寸**，与"这一帧贴的是哪张缓冲"无关。
///
/// 这里原先会在有预览缓冲时返回缓冲尺寸，前提是"预览与主图同尺寸"。预览改成
/// 降采样出图（`preview_target_wh` 封顶 4MP）之后这个前提就不成立了：
/// 186MP 的图（19308×9654）拖滑杆时 `shown_wh` 变成 2828×1414，`img_rect` 按它乘
/// zoom，画面立刻缩成一小块；松手预览缓冲被清空后又"还原"——就是 2026-11-26 用户
/// 实测的「改一下变成很小的图，改完又恢复」。
///
/// 贴图那条路用的是 `cover_crop(src_w, src_h, ir)`，本来就把任意尺寸的源盖进 ir，
/// 所以矩形按原图算不会让降采样预览画偏。
fn shown_wh(g: &Ed) -> (u32, u32) {
    // 加载中能上屏的只有快速帧（半尺寸真解码，几秒的大图靠它先占位）：
    // 显示映射必须按快速帧自己的尺寸算。
    //
    // 恒返回 `(g.iw, g.ih)` 之后这里出过两个问题：首次打开时 `iw/ih` 还是 0，
    // `img_rect` 宽高为 0、整帧不贴，用户对着空白等好几秒才见图；换图时又按
    // **上一张**的尺寸铺，新旧宽高比不同就被 `cover_crop` 裁掉一边。
    if g.loading && g.prev_wh.0 > 0 && g.prev_wh.1 > 0 {
        return g.prev_wh;
    }
    (g.iw, g.ih)
}

/// 缩放手感：滚一格标准滚轮（delta=120）/ 点一次菜单 = 1.25 倍，总量和改造前一致。
/// 滚轮按 delta 大小取幂：高精度滚轮/触控板给小 delta 时按比例小幅缩放（如 delta=30
/// 仅 ×1.057），把一个物理滚轮格拆成多"小格"平滑放大，滚一格总量仍是 1.25。
const ZOOM_PER_NOTCH: f64 = 1.25;
const WHEEL_DELTA: f64 = 120.0;

fn zoom_at(g: &Ed, cv: RECT) -> f64 {
    if g.fit {
        let (dw, dh) = shown_wh(g);
        let z = (cv.right - cv.left) as f64 / dw.max(1) as f64;
        let z2 = (cv.bottom - cv.top) as f64 / dh.max(1) as f64;
        z.min(z2).max(0.01)
    } else {
        g.zoom.clamp(0.02, 32.0)
    }
}

fn img_rect(g: &Ed, cv: RECT, client: RECT) -> RECT {
    let z = zoom_at(g, cv);
    let (dw, dh) = shown_wh(g);
    let w = (dw as f64 * z).round() as i32;
    let h = (dh as f64 * z).round() as i32;
    // 水平按**整窗客户区**居中（client），不按被左栏推后的画布（cv）。这样图片中线和
    // 查看窗一致，从查看窗切过来不会因编辑窗多一条左栏就往右跳。纵向仍按画布居中。
    let cx = client.left + (client.right - client.left) / 2;
    let x = cx - w / 2 + g.pan.0;
    let y = cv.top + (cv.bottom - cv.top - h) / 2 + g.pan.1;
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

/// 整张图"盖"进 dst：多出来的那一头居中裁掉，不会被拉扁。
fn cover_crop(iw: u32, ih: u32, dst: &RECT) -> (i32, i32, i32, i32) {
    let (dw, dh) = (dst.right - dst.left, dst.bottom - dst.top);
    if dw <= 0 || dh <= 0 || iw == 0 || ih == 0 {
        return (0, 0, iw as i32, ih as i32);
    }
    let (w, h) = (iw as f64, ih as f64);
    let (cw, ch) = if dw as f64 * h >= dh as f64 * w {
        (w, (w * dh as f64 / dw as f64).min(h))
    } else {
        ((h * dw as f64 / dh as f64).min(w), h)
    };
    let sx = ((w - cw) / 2.0).round() as i32;
    let sy = ((h - ch) / 2.0).round() as i32;
    (sx, sy, cw.round() as i32, ch.round() as i32)
}

/// 一页浮层菜单的行列：宽度按这一页的字和键名量，越出客户区就往回收。左栏那八页和
/// 画布上的右键菜单共用这一份量法，和主窗口的弹层同一套尺寸。
fn pop_geom_at(g: &Ed, items: &[Mi], x: i32, y: i32, cl: RECT) -> Vec<(usize, RECT)> {
    let k = g.scale;
    let th = &g.th;
    let mut lw = 0;
    let mut kw = 0;
    for it in items {
        lw = lw.max(it.label.chars().count() as i32 * (th.font / 2 + 2));
        if !it.key.is_empty() {
            kw = kw.max(it.key.chars().count() as i32 * (th.font_sm / 2 + 1));
        }
    }
    let w =
        ((18.0 * k) as i32 + lw + (14.0 * k) as i32 + kw + (16.0 * k) as i32 + (16.0 * k) as i32)
            .max((150.0 * k) as i32);
    let h = items.len() as i32 * th.row + (4.0 * k) as i32;
    let mut x = x;
    let mut y = y;
    if x + w > cl.right - 2 {
        x = (cl.right - w - 2).max(cl.left);
    }
    if y + h > cl.bottom - 2 {
        // 底下放不下就整条往上挪，不翻到上面去开（和主窗口的弹层同一口径）
        y = (cl.bottom - h - 2).max(cl.top);
    }
    let mut out = Vec::new();
    let mut cy = y + (2.0 * k) as i32;
    for it in items {
        out.push((
            it.id,
            RECT {
                left: x,
                top: cy,
                right: x + w,
                bottom: cy + th.row,
            },
        ));
        cy += th.row;
    }
    out
}

/// 画布区右键菜单：钉在鼠标按下的那一点上。
fn ctx_pop_geom(g: &Ed, l: &Lay) -> Vec<(usize, RECT)> {
    pop_geom_at(g, &g.ctx_items, g.ctx_at.0, g.ctx_at.1, l.client)
}

/// 右栏下拉弹层的行几何：锚在 combo 左下，和右键菜单同一套放行/收口规则。
fn pick_pop_geom(g: &Ed, l: &Lay) -> Vec<(usize, RECT)> {
    pop_geom_at(g, &g.pick_items, g.pick_at.0, g.pick_at.1, l.client)
}

fn tb_pop_geom(g: &Ed, l: &Lay, id: usize) -> Vec<(usize, RECT)> {
    let k = g.scale;
    let th = &g.th;
    let items = tb_items(id);
    if items.is_empty() {
        return Vec::new();
    }
    let mut lw = 0;
    for it in items {
        lw = lw.max(it.label.chars().count() as i32 * (th.font / 2 + 2));
    }
    let w = ((18.0 * k) as i32 + lw + (32.0 * k) as i32).max((130.0 * k) as i32);
    let h = items.len() as i32 * th.row + (4.0 * k) as i32;
    let Some(br) = g.tb_ui.find(id).map(|k| g.tb_ui.controls[k].rect) else {
        return Vec::new();
    };
    let mut x = br.left;
    let mut y = br.bottom + (2.0 * k) as i32;
    if x + w > l.client.right - 2 {
        x = (l.client.right - w - 2).max(l.client.left);
    }
    if y + h > l.client.bottom - 2 {
        y = (br.top - h - (2.0 * k) as i32).max(l.client.top);
    }
    let mut out = Vec::new();
    let mut cy = y + (2.0 * k) as i32;
    for it in items {
        out.push((
            it.id,
            RECT {
                left: x,
                top: cy,
                right: x + w,
                bottom: cy + th.row,
            },
        ));
        cy += th.row;
    }
    out
}

fn fmt_val(kind: PK, i: usize, v: f64) -> String {
    match kind {
        PK::Resize => format!("{v:.0}"),
        PK::Rotate => format!("{v:.0}°"),
        PK::Hue => {
            if i == 0 {
                format!("{v:+.0}°")
            } else if i == 1 {
                format!("{v:.2}×")
            } else {
                format!("{v:+.2}")
            }
        }
        PK::Sharpen => {
            if i == 0 {
                format!("{v:.2}")
            } else {
                format!("{v:.2}")
            }
        }
        PK::Balance => format!("{v:+.0}"),
        PK::Exit | PK::Pick | PK::About => String::new(),
    }
}

unsafe fn dlg_rect_for(g: &Ed, l: &Lay, kind: PK) -> RECT {
    let k = g.scale;
    let n = kind.labels().len();
    let w = (390.0 * k) as i32;
    let h = if kind == PK::Exit {
        (168.0 * k) as i32
    } else if kind == PK::About {
        (232.0 * k) as i32
    } else if kind == PK::Resize {
        (218.0 * k) as i32
    } else {
        (118.0 * k + n as f64 * 38.0 * k) as i32
    };
    let cx = (l.client.left + l.client.right) / 2;
    let cy = (l.client.top + l.client.bottom) / 2;
    RECT {
        left: cx - w / 2,
        top: cy - h / 2,
        right: cx + w / 2,
        bottom: cy + h / 2,
    }
}

unsafe fn open_param(hwnd: HWND, g: &mut Ed, kind: PK) {
    let rc = client(hwnd);
    let l = lay(rc, g);
    let vals = match kind {
        PK::Resize => [g.iw as f64, g.ih as f64, 0.0],
        PK::Rotate => [90.0, 0.0, 0.0],
        PK::Hue => [0.0, 1.0, 0.0],
        PK::Sharpen => [1.5, 0.6, 0.0],
        PK::Balance => [0.0, 0.0, 0.0],
        PK::Exit | PK::Pick | PK::About => [0.0; 3],
    };
    let rect = dlg_rect_for(&g, &l, kind);
    g.tb_open = None;
    g.ctx_open = false;
    let aspect = g.iw as f64 / g.ih.max(1) as f64;
    g.dlg = Some(Dlg {
        kind,
        rect,
        vals,
        focus: usize::MAX,
        buf: String::new(),
        keep: true,
        aspect,
    });
    // 记下这一张：拖滑块时的预览都从它身上算，取消就还回它。
    // 关闭询问那一页没有参数也不预览，没必要为此复制一整张图。
    // **只取一个 Arc**：`dlg_base` 与 `dlg_prev` 以前各深拷一份同一张图，
    // 50MP 白占 400MB；现在两份共引用，拖动预览也只加引用计数。
    let base = if kind == PK::Exit || kind == PK::About {
        None
    } else {
        Some(g.img.clone())
    };
    g.dlg_base = base.clone();
    // 参数功能占住底坞那一条：预览基准就是整张原图（和 dlg_base 同一张）。
    // 出图尺寸不在这里定死——由 preview_async 按当前 zoom 经 preview_target_wh 决定：
    // fit 时≈画布尺寸、1:1 时=原图分辨率，缩放变了自动重出，不再固定 1100px 发虚。
    // Resize/Rotate 是几何类、松手才算，preview_async 里保留整张原图不降采样。
    DLG_SMALL.lock().unwrap().clear();
    g.dlg_prev = if kind.docked() { base } else { None };
    release_vec(&mut g.prev_bgra);
    g.prev_wh = (0, 0);
    // 打开下栏参数框时也要清右栏预览缓冲：paint 优先贴 pane_out_bgra，
    // 不清就一直显示上次右栏调参那帧，下栏拖滑块看不到效果（表现为"下栏失效"）。
    release_vec(&mut g.pane_out_bgra);
    g.pane_out_wh = (0, 0);
    // 上一代的预览结果全作废：旧后台线就算算完也贴不上来。
    PREV_GEN.fetch_add(1, Ordering::SeqCst);
    *PREV_OUT.lock().unwrap() = None;
    *LAST_PANE_PREVIEW.lock().unwrap() = None;
    // 底坞从功能键态起，交给补间推进到参数态（0→1）。
    g.bar_swap = 0.0;
    g.dlg_drag = None;
    dlg_frost_drop(g);
    g.row_drag = None;
    // 开新对话框前撤掉上一轮可能还亮着的输入框光标（含残留定时器）
    caret_stop(g);
    start_vanim(hwnd);
    // 打开时先把默认值的效果算一帧贴出来：以前靠"视口变化"顺带触发首帧，
    // 改成全图预览后没了那个触发点，这里主动补一次。Resize/Rotate 本就是松手才算，
    // 不动它们。
    if kind.live() {
        preview_async(hwnd, g);
    }
    let _ = InvalidateRect(Some(hwnd), None, false);
}

/// 主图尺寸变了就同步 iw/ih。贴屏缓冲不再常驻：paint 里对脏区做增量 RGBA→BGRA。
unsafe fn refresh_dib(g: &mut Ed) {
    g.iw = g.img.width();
    g.ih = g.img.height();
    // 基准换了，视口块跟着作废：下一帧按新几何重裁重传。
    g.view = None;
    // 任何改基准图的路径（加载/旋转/翻转/裁剪/撤销重放/换图）都经这里。
    // GPU 权威模式下同步把新基准上传显存，显示链才不会采到旧尺寸/旧像素。
    gpu_upload_base(g);
    // 诊断落点：设了 XSEE_MEM_DUMP 才会写（没设时只多一次 env::var）。
    mem_dump(g, "refresh");
    // 尺寸可能刚变（裁剪/旋转/改尺寸/撤销重放）：旧平移量按新边界重夹，
    // 否则放大状态裁一刀，图就整个飞出画布（见 reclamp_view）。
    reclamp_view(g);
}

/// 丢掉一份全幅 Vec 的**容量**。`Vec::clear()` 只把长度清零、容量照留：一帧 50MP
/// 的 BGRA 是 200MB，预览/快速帧用过一次之后这块堆会一直挂在 `Ed` 上，直到下次
/// 同尺寸写入才复用、否则永远不还——这是「拖过一次滑块，内存就再也下不来」的真凶之一。
/// 大缓冲一律换成新的空 Vec（8MB 以下留给小图，反复分配不划算）。
fn release_vec(v: &mut Vec<u8>) {
    if v.capacity() >= (8 << 20) {
        *v = Vec::new();
    } else {
        v.clear();
    }
}

// ---------------------------------------------------------------- 编辑状态（ART 式全参数）
//
// 编辑窗的每一处改动都落成「参数」，不再有「把算子写进基准」这种破坏性动作。
// 任意时刻的显示图 = render_all_panes(render_base(orig, ops), 四页参数)。
// 历史存的是 EditState 全量快照，一步一份、零像素——这就是 ART 的 ProcParams 做法，
// 也是「历史绝不存图」铁律的最终形态：不再需要逆操作，撤销 = 换一份快照重算。

/// 一条编辑算子。**顺序有意义**：先缩放再裁剪和先裁剪再缩放不是同一件事，
/// 所以几何与底坞必须装在同一个列表里，按用户实际操作的先后重放。
#[derive(Clone, Copy, PartialEq)]
enum EditOp {
    /// 裁掉一块。坐标相对「当前图」（不是原图），因为前序算子可能已经改过尺寸。
    Crop { x: u32, y: u32, w: u32, h: u32 },
    /// 顺转 90° 的倍数（1..=3）。
    Rotate90 { times: u8 },
    /// 水平/垂直翻转。
    Flip { horizontal: bool },
    /// 底坞：改尺寸。
    Resize { w: f64, h: f64 },
    /// 底坞：任意角旋转（双线性，画布扩大到刚好装下）。
    RotateAny { deg: f64 },
    Hue { vals: [f64; 3] },
    Sharpen { vals: [f64; 3] },
    Balance { vals: [f64; 3] },
    /// 自动色阶：只存统计结果（6 字节），重放时原样重建 LUT，不重新统计。
    AutoLevel { lo: [u8; 3], hi: [u8; 3] },
}

/// 底坞参数框的确定动作 → 一条算子。不进历史的页种（退出/选文件/关于）返回 None。
impl EditOp {
    fn from_dlg(d: &Dlg) -> Option<EditOp> {
        let v = d.vals;
        Some(match d.kind {
            PK::Resize => EditOp::Resize { w: v[0], h: v[1] },
            PK::Rotate => EditOp::RotateAny { deg: v[0] },
            PK::Hue => EditOp::Hue { vals: v },
            PK::Sharpen => EditOp::Sharpen { vals: v },
            PK::Balance => EditOp::Balance { vals: v },
            PK::Exit | PK::Pick | PK::About => return None,
        })
    }
}

/// 一步编辑的完整参数快照。**零像素**——这是历史栈里唯一被反复克隆的东西。
/// 一份大约几 KB（四页参数 + 曲线点 + 算子表），对齐 ART 的 2~8KB/步。
#[derive(Clone)]
struct EditState {
    /// 算子链，按发生顺序排列：裁剪/旋转/缩放/调色全在这一条里。
    ops: Vec<EditOp>,
    vals: Vec<Vec<f64>>,
    curves: Vec<Vec<Option<Vec<f64>>>>,
    card_on: Vec<Vec<bool>>,
}

impl Default for EditState {
    fn default() -> Self {
        Self {
            ops: Vec::new(),
            vals: Vec::new(),
            curves: Vec::new(),
            card_on: Vec::new(),
        }
    }
}

/// 正在进行的操作：一份「改之前」的全量快照 + 控件身份。
/// 同一控件反复调只保留最早那份快照；换控件 / 离开功能时定案进 undo 栈。
struct ActiveOp {
    /// 控件身份：区分「同一控件」用。pane + 扁平序号；卡片也是 pane + 卡序号。
    key: (usize, i32),
    /// 该控件第一次被改之前的状态（全量，零像素）。
    before: EditState,
}

/// 抓一份当前状态的快照。几 KB，零像素。
fn snapshot(g: &Ed) -> EditState {
    EditState {
        ops: g.ops.clone(),
        vals: g.pane_vals.clone(),
        curves: g.pane_curves.clone(),
        card_on: g.pane_card_on.clone(),
    }
}

/// 把一份快照写回工作状态。基准是 state 的派生物，state 一变就整块作废，
/// 下次需要时由 `ensure_base` 按新 state 现算。
fn restore(g: &mut Ed, s: EditState) {
    g.ops = s.ops;
    g.pane_vals = s.vals;
    g.pane_curves = s.curves;
    g.pane_card_on = s.card_on;
    g.pane_prev = None;
    g.pane_small = SmallPair::default();
    g.pane_num = None;
}

/// 两份快照是不是同一状态。浮点按 1e-9 判等——滑杆吸附后是稳定值，
/// 但也别用 `==` 去赌两次 clone 出来的位模式。
fn same_state(a: &EditState, b: &EditState) -> bool {
    if a.ops != b.ops || a.card_on != b.card_on {
        return false;
    }
    if a.vals.len() != b.vals.len() || a.curves.len() != b.curves.len() {
        return false;
    }
    for (x, y) in a.vals.iter().zip(&b.vals) {
        if x.len() != y.len() {
            return false;
        }
        for (p, q) in x.iter().zip(y) {
            if (p - q).abs() > 1e-9 {
                return false;
            }
        }
    }
    a.curves == b.curves
}

/// 一条算子作用到 base 上。失败返回 Err——宁可报错，也不静默跳过让状态停在半路。
fn apply_op(base: &RgbaImage, op: &EditOp) -> Result<RgbaImage, String> {
    match op {
        EditOp::Crop { x, y, w, h } => Ok(edit::crop(base, *x, *y, *w, *h)),
        EditOp::Rotate90 { times } => Ok(edit::rotate90(base, *times % 4)),
        EditOp::Flip { horizontal } => Ok(if *horizontal {
            edit::flip_h(base)
        } else {
            edit::flip_v(base)
        }),
        EditOp::Resize { w, h } => dock_render(base, PK::Resize, [*w, *h, 0.0]),
        EditOp::RotateAny { deg } => dock_render(base, PK::Rotate, [*deg, 0.0, 0.0]),
        EditOp::Hue { vals } => dock_render(base, PK::Hue, *vals),
        EditOp::Sharpen { vals } => dock_render(base, PK::Sharpen, *vals),
        EditOp::Balance { vals } => dock_render(base, PK::Balance, *vals),
        EditOp::AutoLevel { lo, hi } => dlg_run_gpu(base, &auto_levels_lut(*lo, *hi))
            .ok_or_else(|| "自动色阶重放失败（GPU 链无输出）".to_string()),
    }
}

/// 底坞那几种页 → 复用既有 `render_param` 分支。只为传 kind+vals 造一个占位 Dlg。
fn dock_render(base: &RgbaImage, kind: PK, vals: [f64; 3]) -> Result<RgbaImage, String> {
    let d = Dlg {
        kind,
        rect: RECT::default(),
        vals,
        focus: usize::MAX,
        buf: String::new(),
        keep: true,
        aspect: 1.0,
    };
    render_param(base, &d).ok_or_else(|| format!("「{}」重放失败（GPU 链无输出）", kind.title()))
}

/// 按 state 算出基准：原图 → 算子链。
/// 空 state 直接还回 `orig` 的 Arc（零拷贝）——打开图那一刻基准就是原图。
fn render_base_arc(orig: &Arc<RgbaImage>, ops: &[EditOp]) -> Result<Arc<RgbaImage>, String> {
    if ops.is_empty() {
        return Ok(orig.clone());
    }
    let mut base = (**orig).clone();
    for op in ops {
        base = apply_op(&base, op)?;
    }
    Ok(Arc::new(base))
}

/// 保证 `pane_prev` 可用：没有就按当前 state 现算一次。
/// 这是**唯一**的基准确立入口——不再有「拿当前显示图当基准」的兜底，
/// 所以基准永远等于 `orig` 经参数链的结果，不会把右栏参数烘第二遍。
fn ensure_base(g: &mut Ed) -> bool {
    if g.pane_prev.is_some() {
        return true;
    }
    match render_base_arc(&g.orig, &g.ops) {
        Ok(b) => {
            g.pane_prev = Some(b);
            true
        }
        Err(e) => {
            gpu_log(&format!("ensure_base FAIL（{e}）"));
            false
        }
    }
}

/// 定案：把这轮拖动的起点快照压进 undo 栈，前提是状态真的变了。
/// 值没实际变（拖回原值 / 点了一下没动）就不记一步。
fn commit_active(g: &mut Ed) {
    let Some(a) = g.active_op.take() else { return };
    if same_state(&a.before, &snapshot(g)) {
        return;
    }
    g.undo.push(a.before);
    g.redo.clear();
    g.dirty = true;
}

/// 改值前调用：第一次碰这个控件时抓一份全量快照，之后同控件的连续改动都算同一步。
/// 换控件先把上一步定案，再开新的。
fn begin_edit(g: &mut Ed, key: (usize, i32)) {
    let same = g.active_op.as_ref().map(|a| a.key == key).unwrap_or(false);
    if same {
        return; // 同一控件：起点快照已抓，不再重复
    }
    commit_active(g); // 换控件：定案上一步
    // 改值即置脏：右栏参数 commit 是异步的，若等 WM_EDCOMMIT 落地才置脏，
    // 那「改值后、落地前」这窗口关窗/切图会误判不脏而丢改动。
    g.dirty = true;
    g.active_op = Some(ActiveOp { key, before: snapshot(g) });
}

/// GPU 权威模式：基准刚换过，显存里的那一帧已作废。按最终参数补跑一次，
/// 让 `current_image` 立刻是撤销/重放后的画面。和 `pane_commit` 同一个出口。
fn gpu_rerun_panes(g: &Ed) {
    let (txt, any) = render_all_arp_text(&g.pane_vals, &g.pane_curves, &g.pane_card_on);
    if !any {
        return;
    }
    let arp = crate::art_stages::Arp::parse(&txt);
    let ops = crate::art_stages::try_gpu_ops(&arp);
    if let Err(e) = crate::gpu_session::run_gpu(&ops) {
        gpu_log(&format!("history rerun FAIL {e}"));
    }
}

/// 换图后的公共收尾：作废预览缓冲、降采样缓存、在飞回执与裁剪框。
unsafe fn after_image_change(g: &mut Ed) {
    release_vec(&mut g.pane_out_bgra);
    g.pane_out_wh = (0, 0);
    g.pane_small = SmallPair::default();
    release_vec(&mut g.prev_bgra);
    g.prev_wh = (0, 0);
    PREV_GEN.fetch_add(1, Ordering::SeqCst);
    *PREV_OUT.lock().unwrap() = None;
    *LAST_PANE_PREVIEW.lock().unwrap() = None;
    *COMMIT_OUT.lock().unwrap() = None;
    caret_stop(g);
    g.crop = None;
    g.crop_mode = false;
}

/// 追加一条算子并出图。**基于当前基准增量应用，不从头重放**——
/// 正常编辑的代价是一条算子，只有撤销/重做才需要按快照重放整条链。
///
/// 失败时不推进 state：历史与画面都停在上一步，宁可这一下没生效，
/// 也不留「历史里有、画面上没有」的半截状态。
unsafe fn push_op(g: &mut Ed, op: EditOp) {
    commit_active(g);
    if !ensure_base(g) {
        gpu_log("push_op: 基准不可用，放弃这一步");
        return;
    }
    let Some(cur) = g.pane_prev.clone() else { return };
    let next = match apply_op(cur.as_ref(), &op) {
        Ok(v) => Arc::new(v),
        Err(e) => {
            gpu_log(&format!("push_op FAIL（{e}），这一步没记"));
            return;
        }
    };
    g.ops.push(op);
    g.pane_prev = Some(next.clone());
    if gpu_authoritative() {
        // GPU 权威：CPU 侧 img 只当基准，结果留在显存；补跑一次让画面立刻跟上。
        g.img = next;
        refresh_dib(g);
        gpu_rerun_panes(g);
    } else {
        g.img = render_all_panes_arc(&next, &g.pane_vals, &g.pane_curves, &g.pane_card_on);
        refresh_dib(g);
    }
    after_image_change(g);
    g.dirty = true;
}

/// 撤销/重做后统一重渲：按当前 state 重算基准，再叠四页参数出图。
/// 基准永远是 `orig` 经参数链算出来的唯一结果，不接受调用方塞进来的旧基准，
/// 也不缓存任何中间图——这是「历史绝不存像素」的落点。
unsafe fn re_render_after_history(g: &mut Ed) {
    let base = match render_base_arc(&g.orig, &g.ops) {
        Ok(b) => b,
        Err(e) => {
            // 重放失败：留着上一份基准继续画（宁可画面不更新，也不拿带参数的显示图当基准）。
            eprintln!("重渲：基准重算失败（{e}）");
            g.pane_prev.clone().unwrap_or_else(|| g.orig.clone())
        }
    };
    if gpu_authoritative() {
        // GPU 权威：CPU 侧 img 只当基准，结果留在显存。若在这里把结果图写回 img，
        // 下一轮右栏参数就会叠在结果图上（双重烘焙）——`pane_commit` 特意不写回，
        // 这里同理；补跑一次让画面立刻跟上。
        g.pane_prev = Some(base.clone());
        g.img = base;
        refresh_dib(g);
        gpu_rerun_panes(g);
    } else {
        g.pane_prev = Some(base.clone());
        g.img = render_all_panes_arc(&base, &g.pane_vals, &g.pane_curves, &g.pane_card_on);
        refresh_dib(g);
    }
    // 预览缓冲与降采样缓存作废，避免贴旧帧。
    after_image_change(g);
}


/// 诊断：设置 XSEE_MEM_DUMP=<路径> 后，每次换图把各常驻整图缓冲的字节数追加到文件。
/// 只在设置了环境变量时工作，不开时零开销、不碰渲染。
///
/// 末两列是重点：`uniq=` 是按像素指针去重后的常驻总量（img/orig/pane_prev/dlg_base
/// 现在经常共引用同一块），`sess/gpipe` 是 GPU 常驻与会话缓冲。
fn proc_mem() -> (u64, u64) {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::GetCurrentProcess;
    unsafe {
        let mut c = PROCESS_MEMORY_COUNTERS::default();
        c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb);
        (c.WorkingSetSize as u64, c.PagefileUsage as u64)
    }
}

fn mem_dump(g: &Ed, tag: &str) {
    let Ok(path) = std::env::var("XSEE_MEM_DUMP") else { return };
    let mb = |b: usize| (b / 1048576) as u64;
    let (rn, rb) = crate::gpu_session::mem_stats();
    let (bn, bb) = crate::gpu_pipe::mem_stats();
    let px = |w: u32, h: u32| (w as usize) * (h as usize) * 4;
    // 去重统计：同一块像素（Arc 共引用）只算一次。
    let mut seen: Vec<usize> = Vec::new();
    let mut add = |p: *const u8, bytes: usize, seen: &mut Vec<usize>, uniq: &mut usize| {
        if !seen.contains(&(p as usize)) {
            seen.push(p as usize);
            *uniq += bytes;
        }
    };
    let mut uniq = 0usize;
    add(g.img.as_raw().as_ptr(), px(g.img.width(), g.img.height()), &mut seen, &mut uniq);
    add(g.orig.as_raw().as_ptr(), px(g.orig.width(), g.orig.height()), &mut seen, &mut uniq);
    if let Some(a) = g.pane_prev.as_ref() {
        add(a.as_raw().as_ptr(), px(a.width(), a.height()), &mut seen, &mut uniq);
    }
    if let Some(a) = g.dlg_base.as_ref() {
        add(a.as_raw().as_ptr(), px(a.width(), a.height()), &mut seen, &mut uniq);
    }
    if let Some((_, _, a)) = g.pane_small.full.as_ref() {
        add(a.as_raw().as_ptr(), px(a.width(), a.height()), &mut seen, &mut uniq);
    }
    if let Some(o) = LAST_PANE_PREVIEW.lock().unwrap().as_ref() {
        if !o.px.is_empty() {
            add(o.px.as_ptr(), o.px.len(), &mut seen, &mut uniq);
        }
    }
    if let Some(o) = PREV_OUT.lock().unwrap().as_ref() {
        if !o.px.is_empty() {
            add(o.px.as_ptr(), o.px.len(), &mut seen, &mut uniq);
        }
    }
    add(g.pane_out_bgra.as_ptr(), g.pane_out_bgra.len(), &mut seen, &mut uniq);
    add(g.prev_bgra.as_ptr(), g.prev_bgra.len(), &mut seen, &mut uniq);
    let (ws, pv) = proc_mem();
    let line = format!(
        "[{tag}] ws={}MB priv={}MB uniq={}MB img={}MB orig={}MB prev={}MB pane_small={}MB dlg_base={}MB dlg_prev={}MB pane_out={}MB/{}MB prev_bgra={}MB/{}MB last_pane={}MB prev_out={}MB base_bgra={}MB gpu_res={}x{}MB gpu_buf={}x{}MB\n",
        ws / 1048576,
        pv / 1048576,
        mb(uniq),
        mb(px(g.img.width(), g.img.height())),
        mb(px(g.orig.width(), g.orig.height())),
        g.pane_prev.as_ref().map(|a| mb(px(a.width(), a.height()))).unwrap_or(0),
        g.pane_small.full.as_ref().map(|(_, _, a)| mb(px(a.width(), a.height()))).unwrap_or(0),
        g.dlg_base.as_ref().map(|a| mb(px(a.width(), a.height()))).unwrap_or(0),
        g.dlg_prev.as_ref().map(|a| mb(px(a.width(), a.height()))).unwrap_or(0),
        mb(g.pane_out_bgra.len()),
        mb(g.pane_out_bgra.capacity()),
        mb(g.prev_bgra.len()),
        mb(g.prev_bgra.capacity()),
        LAST_PANE_PREVIEW.lock().unwrap().as_ref().map(|o| mb(o.px.len())).unwrap_or(0),
        PREV_OUT.lock().unwrap().as_ref().map(|o| mb(o.px.len())).unwrap_or(0),
        crate::gpu_session::base_bgra_bytes() / 1048576,
        rn, mb(rb as usize), bn, mb(bb as usize),
    );
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(line.as_bytes());
    }
}

unsafe fn set_img(g: &mut Ed, img: RgbaImage) {
    g.img = Arc::new(img);
    // 换图 = 基准换掉，gpu_session 里那份「base 的 BGRA」已经过期，立刻放掉：
    // 它是一整幅常驻（50MP = 200MB），留着等于白白多一张图。下一次拖动会重转一次。
    crate::gpu_session::drop_base_cache();
    mem_dump(g, "set_img");
    // 换图/提交结果后基准缓存作废：下次要用时 ensure_base 按 state 现算。
    // 右栏自己的 commit 走同一条路，但会在 pane_commit 里把同一个 Arc 还回去，
    // 免得整场拖动反复重算基准。
    g.pane_prev = None;
    // 降采样缓存跟着基准一起作废：它攥着旧基准的 Arc，不清会多留一整张原图。
    g.pane_small = SmallPair::default();
    g.pane_num = None;
    // 同 apply_undo_entry：主图被外部改过，旧预览缓冲不能再贴（否则还原/旋转后
    // 画布还挂着旧调色那帧低清图）。换代作废在飞回执。
    release_vec(&mut g.pane_out_bgra);
    g.pane_out_wh = (0, 0);
    release_vec(&mut g.prev_bgra);
    g.prev_wh = (0, 0);
    PREV_GEN.fetch_add(1, Ordering::SeqCst);
    *PREV_OUT.lock().unwrap() = None;
    *LAST_PANE_PREVIEW.lock().unwrap() = None;
    *COMMIT_OUT.lock().unwrap() = None;
    caret_stop(g);
    refresh_dib(g);
    g.dirty = true;
    g.crop = None;
    g.crop_mode = false;
}

/// 地坞参数框的 GPU 出口：base → 常驻显存会话一次跑完 → 还回 RGBA。
/// 和右栏同一条链（共用 `base_bgra` 缓存与 `resident(w,h)` 显存缓冲），
/// 全程没有 CPU 逐像素回退；出错就是 `None`，不偷着走 CPU 版。
fn dlg_run_gpu(base: &RgbaImage, ops: &[crate::gpu_session::Op]) -> Option<RgbaImage> {
    let (w, h) = (base.width(), base.height());
    let bgra = crate::gpu_session::base_bgra(base.as_raw(), w, h);
    let out = match crate::gpu_session::run(bgra.as_slice(), w, h, ops) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("底坞参数 GPU 失败（无 CPU 回退）: {e}");
            return None;
        }
    };
    // 读回的 BGRA 就地换序成 RGBA：以前这里另开一整幅 rgba 再逐像素搬，
    // 50MP 就是白搭一趟 200MB 分配 + 拷贝。
    let mut out = out;
    for q in out.chunks_exact_mut(4) {
        q.swap(0, 2);
    }
    image::RgbaImage::from_raw(w, h, out)
}

/// 拼一段内存 arp：`section_defaults` 的缺省键在前、调用方的键在后（覆盖）。
/// 与 `pane_arp_text` 同口径——底坞简化键映射到 ART 段后，跑的是右栏那一套算子。
fn arp_section(name: &str, extra: &[(&str, String)]) -> String {
    let mut out = format!("[{name}]\nEnabled=true\n");
    for kv in section_defaults(name).split(',') {
        if !kv.is_empty() {
            out.push_str(kv);
            out.push('\n');
        }
    }
    for (k, v) in extra {
        out.push_str(k);
        out.push('=');
        out.push_str(v);
        out.push('\n');
    }
    out
}

/// 一份 arp 文本 → 显存算子链 → 出图。
fn dlg_run_arp(base: &RgbaImage, txt: &str) -> Option<RgbaImage> {
    let arp = crate::art_stages::Arp::parse(txt);
    let ops = crate::art_stages::try_gpu_ops(&arp);
    if ops.is_empty() {
        return None;
    }
    dlg_run_gpu(base, &ops)
}

/// 三通道各一条 0..65535 的恒等表（`Op::RgbLut` 缺项时用）。
fn rgb_ident() -> Box<[f32; 65536]> {
    let mut t = Box::new([0f32; 65536]);
    for (i, v) in t.iter_mut().enumerate() {
        *v = i as f32;
    }
    t
}

/// 从存下的三通道 min/max 重建自动色阶 LUT（不重新统计像素）。
/// 历史重放专用：拉伸量用当时存下的 lo/hi 原样重建，不依赖当前图/参数状态。
fn auto_levels_lut(lo: [u8; 3], hi: [u8; 3]) -> Vec<crate::gpu_session::Op> {
    let mut tables: [Option<Box<[f32; 65536]>>; 3] = [None, None, None];
    for c in 0..3 {
        if hi[c] == lo[c] || (lo[c] == 0 && hi[c] == 255) {
            continue;
        }
        let d = (hi[c] as f32 - lo[c] as f32).max(1.0);
        let mut t = Box::new([0f32; 65536]);
        for (i, v) in t.iter_mut().enumerate() {
            // i/65535*255 = 该表的 8-bit 输入值；拉伸后回 0..65535 域。
            let x = 255.0 * (i as f32 / 257.0 - lo[c] as f32) / d;
            *v = x.clamp(0.0, 255.0) * 257.0;
        }
        tables[c] = Some(t);
    }
    vec![crate::gpu_session::Op::RgbLut {
        r: tables[0].take().unwrap_or_else(rgb_ident),
        g: tables[1].take().unwrap_or_else(rgb_ident),
        b: tables[2].take().unwrap_or_else(rgb_ident),
    }]
}

/// 自动色阶：CPU 只数一遍 min/max（只读不写像素），把拉满的 lo/hi 一起还回——
/// lo/hi 要作为紧凑历史项存下来（6 字节），重放时不重算。拉伸本身交给 GPU 三通道 LUT。
fn auto_levels_ops(img: &RgbaImage) -> Option<([u8; 3], [u8; 3], Vec<crate::gpu_session::Op>)> {
    let (mut lo, mut hi) = ([255u8; 3], [0u8; 3]);
    for p in img.pixels() {
        for c in 0..3 {
            lo[c] = lo[c].min(p.0[c]);
            hi[c] = hi[c].max(p.0[c]);
        }
    }
    if (0..3).all(|c| hi[c] == lo[c] || (lo[c] == 0 && hi[c] == 255)) {
        return None;
    }
    Some((lo, hi, auto_levels_lut(lo, hi)))
}

/// 把这一页的参数算到 base 那张上：还回新图。
/// 图为 None 表示这一下不该动图（角度归 0、尺寸没变、目标过大那一类）。
/// 确定时算一次、拖滑块预览时也走这一趟，两边看到的效果必然同一份。
/// 下栏的状态文字整段撤了，这里不再顺手回一句提示（他 2026-11-09 定）。
fn render_param(base: &RgbaImage, d: &Dlg) -> Option<RgbaImage> {
    let v = d.vals;
    match d.kind {
        PK::Resize => {
            let w = v[0].round().clamp(1.0, 20000.0) as u32;
            let h = v[1].round().clamp(1.0, 20000.0) as u32;
            if w == base.width() && h == base.height() {
                return None;
            }
            if w as u64 * h as u64 > 200_000_000 {
                return None;
            }
            Some(edit::resize(base, w, h))
        }
        PK::Rotate => {
            let a = v[0].rem_euclid(360.0);
            if (a - 90.0).abs() < 0.01 || (a - 180.0).abs() < 0.01 || (a - 270.0).abs() < 0.01 {
                Some(edit::rotate90(base, (a / 90.0).round() as u8))
            } else if a.abs() > 0.01 {
                Some(edit::rotate_any(base, a))
            } else {
                None
            }
        }
        PK::Hue => {
            // 色调调整 → ART 三段：曝光（亮度）→ 饱和度 → 颜色分级（色相偏移）。
            // 滑杆到 ART 键：饱和度 0..3 的乘数写成 ±100% 百分比；亮度 ±1 当 ±2EV；
            // 色相角度本来就是 `hueshift_1` 的单位（度），直接落。
            let txt = format!(
                "{}{}{}",
                arp_section("Exposure", &[("compensation", format!("{:.4}", v[2] * 2.0))]),
                arp_section("Saturation", &[("saturation", format!("{:.4}", (v[1] - 1.0) * 100.0))]),
                arp_section("ColorCorrection", &[("hueshift_1", format!("{:.4}", v[0]))]),
            );
            dlg_run_arp(base, &txt)
        }
        PK::Sharpen => {
            // 锐化 → ART Sharpening（GPU 走 record_usm）。半径即 sigma；
            // 强度 0..3 写成 ART 的 0..100 百分比，GPU 侧再折回 0..3。
            // contrast 显式写 0：ART 默认 20 会把 USM 强度再乘 1.2，这里不要那一层。
            let txt = arp_section("Sharpening", &[
                ("contrast", "0".to_string()),
                ("deconvradius", format!("{:.4}", v[0])),
                ("deconvamount", format!("{:.4}", v[1] / 3.0 * 100.0)),
            ]);
            dlg_run_arp(base, &txt)
        }
        PK::Balance => {
            // 颜色均衡 → ART 颜色分级（RGB 模式）三通道 offset。
            // kernel 里 offset 按 `off*0.5` 作用，故 ±100 写成 ±2.0 正好是 ±1 全域满偏移。
            let txt = arp_section("ColorCorrection", &[
                ("mode_1", "RGB".to_string()),
                ("offsetr_1", format!("{:.4}", v[0] / 100.0 * 2.0)),
                ("offsetg_1", format!("{:.4}", v[1] / 100.0 * 2.0)),
                ("offsetb_1", format!("{:.4}", v[2] / 100.0 * 2.0)),
            ]);
            dlg_run_arp(base, &txt)
        }
        PK::Exit | PK::Pick | PK::About => None,
    }
}

/// 这一页确定时会不会真的改动图。只看参数、不跑 GPU，用来挡掉
/// 「尺寸没变的重设尺寸」「角度归零的旋转」这类空转步——它们不该占一格历史。
fn dlg_changes(d: &Dlg, base: &RgbaImage) -> bool {
    let v = d.vals;
    match d.kind {
        PK::Resize => {
            let w = v[0].round().clamp(1.0, 20000.0) as u32;
            let h = v[1].round().clamp(1.0, 20000.0) as u32;
            (w != base.width() || h != base.height()) && (w as u64 * h as u64) <= 200_000_000
        }
        PK::Rotate => v[0].rem_euclid(360.0).abs() > 0.01,
        PK::Hue | PK::Sharpen | PK::Balance => true,
        PK::Exit | PK::Pick | PK::About => false,
    }
}

/// 确定：把这一页的参数追加成一条底坞算子，再按状态整幅重算。
/// 预览画到屏上的那一层在这里整个作废重算，所以拖的过程中怎么中断都不会留下半成品。
unsafe fn commit_dlg(g: &mut Ed, d: &Dlg) {
    release_vec(&mut g.prev_bgra);
    g.prev_wh = (0, 0);
    g.dlg_prev = None;
    DLG_SMALL.lock().unwrap().clear();
    // 换代 + 清回执：确定这一刻起旧预览全作废，后台线就算正在算也贴不上来。
    PREV_GEN.fetch_add(1, Ordering::SeqCst);
    *PREV_OUT.lock().unwrap() = None;
    let base = g.dlg_base.take().unwrap_or_else(|| g.img.clone());
    if dlg_changes(d, &base) {
        if let Some(op) = EditOp::from_dlg(d) {
            // 一条算子进链，基于当前基准增量应用；右栏参数继续相对新基准叠加。
            push_op(g, op);
        }
    }
    update_title(g);
    // 参数条退场：目标由 vanim 现读 dlg（此刻已 None）得出，bar_swap 从 1 退回 0。
    if g.bar_swap > 0.0 {
        start_vanim(g.hwnd);
    }
}

/// 拖动时烘的那张整屏糊影只在"同一扇浮层、同一块背景"期间有效。
/// 关框、换框、换图、松手都得作废，GDI 位图当场还给系统。
unsafe fn dlg_frost_drop(g: &mut Ed) {
    if let Some(f) = g.dlg_frost.take() {
        let _ = DeleteObject(HGDIOBJ(f.bmp.0));
    }
}

/// 取消 / ✕ / Esc：预览那一层抹掉，图回到打开框时那张
unsafe fn close_dlg(g: &mut Ed) {
    caret_stop(g);
    dlg_frost_drop(g);
    g.dlg = None;
    g.dlg_drag = None;
    g.row_drag = None;
    g.dlg_prev = None;
    DLG_SMALL.lock().unwrap().clear();
    release_vec(&mut g.prev_bgra);
    g.prev_wh = (0, 0);
    // 换代 + 清回执：取消这一刻起后台预览线正在算的活也作废。
    PREV_GEN.fetch_add(1, Ordering::SeqCst);
    *PREV_OUT.lock().unwrap() = None;
    if let Some(base) = g.dlg_base.take() {
        g.img = base;
        refresh_dib(g);
    }
    if g.bar_swap > 0.0 {
        start_vanim(g.hwnd);
    }
}

/// 打开文件选择器（打开图像 / 另存为）。壳、标题条、✕ 仍走本窗这套对话框，
/// 内容和输入归 `crate::pick`；回执在这扇窗关掉之后才跑。
unsafe fn open_pick(hwnd: HWND, p: crate::pick::Pick, hooks: crate::pick::Hooks) {
    {
        let mut g = ed().lock().unwrap();
        // 一层只放一枚浮层：参数框或另一枚选择器正开着，就不叠第二层。
        // 但静默返回的代价是「点了保存毫无反应」——留一条痕，能判断是不是被挡住了。
        if g.dlg.is_some() {
            gpu_log("open_pick 被已开的浮层挡住，选择器没有弹出");
            return;
        }
        let rc = client(hwnd);
        let (w, h) = p.size(g.scale);
        let cx = (rc.left + rc.right) / 2;
        let cy = (rc.top + rc.bottom) / 2;
        g.tb_open = None;
        g.ctx_open = false;
        g.pick = Some(p);
        g.pick_hooks = Some(hooks);
        g.pick_close = None;
        let rect = RECT {
            left: cx - w / 2,
            top: cy - h / 2,
            right: cx + w / 2,
            bottom: cy + h / 2,
        };
        g.dlg = Some(Dlg {
            kind: PK::Pick,
            rect,
            vals: [0.0; 3],
            focus: usize::MAX,
            buf: String::new(),
            keep: false,
            aspect: 1.0,
        });
        g.dlg_base = None;
        g.dlg_drag = None;
        g.row_drag = None;
        caret_stop(&mut g);
    }
    // 只藏建、不露面：壳这一帧画完（WM_PAINT 尾的 EDITS_ARMED 消费点）框才出现，
    // 不然打开瞬间先冒出一条黑框（同主窗 2026-11-10 报的）。
    place_pick_edits_opts(hwnd, false);
    EDITS_ARMED.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = InvalidateRect(Some(hwnd), None, false);
}

/// 选择器的原生输入框：该有几只、摆哪儿、框里是什么字，每次输入后对齐一遍。
/// 建/毁/摆全在锁外做：销毁带焦点的 EDIT 会同步发 EN_KILLFOCUS 回 WM_COMMAND，
/// 那条路还要再拿这把锁。
unsafe fn place_pick_edits(hwnd: HWND) {
    place_pick_edits_opts(hwnd, true);
}

/// `show=false` 只建/摆不露面：选择器刚打开那一趟用，壳还没画上屏。
unsafe fn place_pick_edits_opts(hwnd: HWND, show: bool) {
    let (want, font, k) = {
        let g = ed().lock().unwrap();
        let Some(d) = g.dlg.as_ref().filter(|d| d.kind == PK::Pick) else {
            return;
        };
        let Some(p) = g.pick.as_ref() else { return };
        let top = d.rect.top + crate::refwin::glass_strip(&g.th).h;
        let want: Vec<(usize, RECT, String)> = p
            .edit_rects(d.rect, top, g.scale)
            .into_iter()
            .map(|(id, r)| (id, r, p.edit_text(id)))
            .collect();
        (want, g.font, g.scale)
    };
    // 这一场不再需要的框先摘柄、锁外销毁。
    let stale: Vec<HWND> = {
        let mut g = ed().lock().unwrap();
        let Some(p) = g.pick.as_mut() else { return };
        let ids: Vec<usize> = want.iter().map(|(id, _, _)| *id).collect();
        let stale: Vec<usize> = p
            .edits
            .keys()
            .copied()
            .filter(|id| !ids.contains(id))
            .collect();
        stale
            .into_iter()
            .filter_map(|id| p.edits.remove(&id))
            .collect()
    };
    for h in stale {
        let _ = DestroyWindow(h);
    }
    for (id, r, text) in &want {
        let have = ed()
            .lock()
            .unwrap()
            .pick
            .as_ref()
            .and_then(|p| p.edits.get(id).copied());
        let h = match have {
            Some(h) => h,
            None => {
                let spec = crate::ui::field::FieldSpec {
                    id: *id,
                    text: text.as_str(),
                    numeric: false,
                    max_len: 0,
                    center: false,
                };
                let Some(h) = crate::ui::field::open_hidden(hwnd, *r, k, &spec, font) else {
                    continue;
                };
                let kept = {
                    let mut g = ed().lock().unwrap();
                    match g.pick.as_mut() {
                        Some(p) => {
                            p.edits.insert(*id, h);
                            true
                        }
                        None => false,
                    }
                };
                if !kept {
                    let _ = DestroyWindow(h);
                    return;
                }
                h
            }
        };
        crate::ui::field::place(h, *r, k);
        if show && !IsWindowVisible(h).as_bool() {
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        }
    }
}

/// 处理一次选择器输入：先把框里的字收进来，再交给 pick，最后把结果写回框。
/// 所有鼠标/键盘入口都走这一条，输入框和状态不会各说各话。
unsafe fn pick_do(
    hwnd: HWND,
    f: impl FnOnce(&mut crate::pick::Pick, RECT, i32, f64) -> crate::pick::Act,
) {
    let (act, texts) = {
        let mut g = ed().lock().unwrap();
        let Some((rect, top, k)) = g.dlg.as_ref().filter(|d| d.kind == PK::Pick).map(|d| {
            (
                d.rect,
                d.rect.top + crate::refwin::glass_strip(&g.th).h,
                g.scale,
            )
        }) else {
            return;
        };
        let Some(p) = g.pick.as_mut() else { return };
        // 顺序不能反：先收用户的字，动作改完状态后再写回框。反了会把刚打的字盖掉。
        let _ = p.sync_from_edits();
        let act = f(p, rect, top, k);
        let texts: Vec<(usize, String)> = p
            .edit_rects(rect, top, k)
            .into_iter()
            .map(|(id, _)| (id, p.edit_text(id)))
            .collect();
        (act, texts)
    };
    for (id, text) in texts {
        let h = ed()
            .lock()
            .unwrap()
            .pick
            .as_ref()
            .and_then(|p| p.edits.get(&id).copied());
        if let Some(h) = h {
            // 正在打字的那一格不回写：SetWindowText 会把光标顶到末尾、抹掉选区，
            // 而状态里的 f.name 一旦慢半拍，用户每打一个字就被旧名字盖回去——
            // 这就是「输入文件名时不断冒出原文件名」。
            if windows::Win32::UI::Input::KeyboardAndMouse::GetFocus() == h {
                continue;
            }
            let mut buf = [0u16; 512];
            let n = GetWindowTextW(h, &mut buf).max(0) as usize;
            if String::from_utf16_lossy(&buf[..n.min(buf.len())]) != text {
                let _ = SetWindowTextW(h, &HSTRING::from(text));
            }
        }
    }
    pick_after(hwnd, act);
}

/// 选择器一次动作之后的收尾：确定/取消关窗，实时值交给宿主，焦点/捕获照办。
unsafe fn pick_after(hwnd: HWND, act: crate::pick::Act) {
    use crate::pick::Act;
    match act {
        Act::None => {}
        Act::Accept => {
            close_pick(hwnd, true);
            return;
        }
        Act::Cancel => {
            close_pick(hwnd, false);
            return;
        }
        Act::Live(live) => {
            let cb = ed()
                .lock()
                .unwrap()
                .pick_hooks
                .as_ref()
                .and_then(|h| h.live.clone());
            if let Some(cb) = cb {
                cb(hwnd, live);
            }
        }
        Act::FocusList => {
            let _ = SetFocus(Some(hwnd));
        }
        Act::Capture => {
            let _ = SetCapture(hwnd);
        }
    }
    place_pick_edits(hwnd);
    // 选择器内部的每一次动作都要重画：切过滤（「图片 / 所有文件」）、进目录、
    // 翻滚动条都只改状态不碰 EDIT，不刷这一帧就等于「点了没反应」。
    let _ = InvalidateRect(Some(hwnd), None, false);
    // 新建文件夹那一档要直接进改名：框建好之后把焦点交过去。
    let focus = ed()
        .lock()
        .unwrap()
        .pick
        .as_mut()
        .and_then(|p| p.take_focus());
    if let Some(id) = focus {
        let h = ed()
            .lock()
            .unwrap()
            .pick
            .as_ref()
            .and_then(|p| p.edits.get(&id).copied());
        if let Some(h) = h {
            let _ = SetFocus(Some(h));
            let _ = SendMessageW(h, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
        }
    }
    let _ = InvalidateRect(Some(hwnd), None, false);
}

/// 关选择器。`accept` 为真时把当前选中的结果交给宿主；没有可交的结果（文件名还是空的）
/// 就不关窗。真正的拆除和回执在 `finalize_pick` 里，所有出口（✕、Esc、确定）走同一条路。
unsafe fn close_pick(hwnd: HWND, accept: bool) {
    let out = {
        let mut g = ed().lock().unwrap();
        let Some(p) = g.pick.as_mut() else { return };
        // 点确定时框里最后那几个字也算数。
        let _ = p.sync_from_edits();
        if accept { p.outcome() } else { None }
    };
    if accept && out.is_none() {
        // 静默返回等于「点了保存没反应」。这里必须留一句在面板上，
        // 否则用户只会一次次点、永远不知道差在哪一步。
        {
            let mut g = ed().lock().unwrap();
            if let Some(p) = g.pick.as_mut() {
                p.set_msg("先填文件名，再选一个能写的目录");
            }
        }
        let _ = InvalidateRect(Some(hwnd), None, false);
        return;
    }
    {
        let mut g = ed().lock().unwrap();
        g.pick_close = Some(match out {
            Some(o) if accept => PickClose::Done(o),
            _ => PickClose::Cancel,
        });
        close_dlg(&mut g);
    }
    finalize_pick(hwnd);
    let _ = InvalidateRect(Some(hwnd), None, false);
}

/// 选择器窗已经关掉之后：拆输入框、跑回执。必须在锁外调（销毁 EDIT 会回头要这把锁）。
/// 还开着就什么都不收拾，所以每个出口顺手调一次也不会误伤。
unsafe fn finalize_pick(hwnd: HWND) {
    let (edits, hooks, close) = {
        let mut g = ed().lock().unwrap();
        if g.pick.is_some() {
            return;
        }
        let edits: Vec<HWND> = g
            .pick
            .take()
            .map(|p| p.edits.into_values().collect())
            .unwrap_or_default();
        (edits, g.pick_hooks.take(), g.pick_close.take())
    };
    for h in edits {
        let _ = DestroyWindow(h);
    }
    if let Some(mut h) = hooks {
        match close {
            Some(PickClose::Done(o)) => {
                if let Some(f) = h.done.take() {
                    f(hwnd, o);
                }
            }
            _ => {
                if let Some(f) = h.cancel.take() {
                    f(hwnd);
                }
            }
        }
    }
}

/// 拖滑块途中把效果叠到显示上：不进撤销栈、不置脏标记，确定那一刻才算真改过。
/// 实时预览在整张原图上按原分辨率算（预览底图见 open_param），效果与确定后一致；
/// 算法优化见 edit::sharpen。

// ── 后台预览线 ──────────────────────────────────────────────
// 拖滑块的实时预览曾是 UI 线程同步全量算（整张深拷贝 + 逐像素滤镜 + 逐像素
// BGRA + 整窗重画），一帧几十上百毫秒，鼠标事件全堵在后面——拖一下等一下。
// 现在拆成两段：UI 线程只落一张**覆盖式快照**立刻返回；worker 每轮 take 最新的
// 快照去算，算完 PostMessage 回来贴帧。拖得再快也不排队，永远只算最新值。

struct PrevSnap {
    /// 快照所属代数：开新框/关框/确定都换代，旧代的活算完也贴不上来。
    epoch: u64,
    base: Arc<RgbaImage>,
    kind: PK,
    /// 参数原值（底坞参数框那支用；底图降采样不缩参数，算子口径和确定时同一套）
    vals: [f64; 3],
    /// 右栏那支的全部四页参数值（真 ART 算子），pane=true 时用。预览也做四页叠加，
    /// 保证拖动时看到的和松手 commit 落地的结果一致。
    all_vals: Vec<Vec<f64>>,
    /// 右栏那支的全部四页曲线控制点，随快照送入后台线。
    all_curves: Vec<Vec<Option<Vec<f64>>>>,
    /// true = 右栏滑杆那一支（算完贴右栏预览缓冲），false = 底坞参数框那一支。
    pane: bool,
    /// 右栏那支的全部四页工具卡电源快照，随快照送后台线。
    all_card_on: Vec<Vec<bool>>,
    /// 参数指纹（pane 预览用）；底坞那支填 0。
    sig: u64,
    /// 显存里已经是**正确的基准**，别再上传 `base`。
    ///
    /// 超限图（>26.8MP）走视口块：显存里那份是"看得见的那一块原像素"，而 `base`
    /// 是整幅压到 4MP 的缩略。若照旧 `ensure_gpu_base(base)`，块会被缩略图顶掉，
    /// 画面立刻从"原像素可见段"变成"整图缩略铺满"——正是用户报的「一改就变成
    /// 很小的图」。这条路径下块由 paint 维护，这里只负责在它上面跑参数链。
    tile: bool,
    /// 空间算子的半径缩放比：**渲染像素 ÷ 源像素**。
    ///
    /// 纹理/锐化的半径是固定像素数。预览跑在降采样图或缩略视口块上时，同一个半径的
    /// 相对尺度会被放大十几倍（186MP→4MP 是 14 倍），噪点拉成满屏漩涡。
    /// 1.0 = 原像素（1:1），不缩；0.07 = 缩到 1/14，纹理那段会整段跳过。
    spatial_scale: f32,
}

struct PrevOut {
    epoch: u64,
    w: u32,
    h: u32,
    /// BGRA
    px: Vec<u8>,
    pane: bool,
}

/// 右栏参数指纹（pane + 各控件值 + 曲线 + 卡电源）。commit 比对它判断预览是否新鲜。
fn pane_sig(pane: usize, vals: &[f64], curves: &[Option<Vec<f64>>], card_on: &[bool]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    pane.hash(&mut h);
    for v in vals { v.to_bits().hash(&mut h); }
    for c in curves {
        match c {
            Some(pts) => { 1u8.hash(&mut h); for p in pts { p.to_bits().hash(&mut h); } }
            None => 0u8.hash(&mut h),
        }
    }
    for b in card_on { b.hash(&mut h); }
    h.finish()
}

/// 该页「全默认参数 + 全卡片开」的签名：判断某页是否被改过（没改就跳过渲染）。
fn pane_sig_default(pane: usize) -> u64 {
    let vals: Vec<f64> = pane_ctls(pane).iter().map(|c| c.init).collect();
    let curves = pane_curve_init(pane);
    let card_on: Vec<bool> = vec![true; pane_cards(pane).len()];
    pane_sig(pane, &vals, &curves, &card_on)
}

static PREV_SNAP: Mutex<Option<PrevSnap>> = Mutex::new(None);
/// 底框实时页的按缩放出图缓存：(全尺寸基准, 目标尺寸, 结果)。键含 Arc 指针身份与
/// 目标尺寸，换图/缩放都不会误命中；同时只开一个参数框，故用全局槽即可。
static DLG_SMALL: Mutex<SmallPair> = Mutex::new(SmallPair { full: None });
static PREV_OUT: Mutex<Option<PrevOut>> = Mutex::new(None);
static PREV_RUNNING: AtomicBool = AtomicBool::new(false);
static PREV_GEN: AtomicU64 = AtomicU64::new(0);

/// 最后一次右栏预览结果，专门留给 commit 复用。
/// PREV_OUT 会被 WM_EDPREVIEW 取走贴屏，取走后 commit 就拿不到了——
/// 这份独立缓存不受贴屏消费影响，松手时用它直接落地，不再全尺寸重算。
struct LastPanePreview {
    sig: u64,
    w: u32,
    h: u32,
    px: Vec<u8>, // 打包 BGRA
}
static LAST_PANE_PREVIEW: Mutex<Option<LastPanePreview>> = Mutex::new(None);

/// 右栏 commit 后台线（与预览线分开，语义不同）：松手后全尺寸渲染在后台跑，
/// 完成后 PostMessage 回 UI 线程换图。单飞+快照槽与预览线同款——
/// 在飞的渲染期间又松手，新快照排队，worker 循环逐个吃；结果槽只留最新，
/// 回执比应用快时旧结果自然被合并掉（最终图一致）。
/// 携带全部四页参数：渲染出口是 render_all_panes（base + 四页叠加），
/// 这样任意时刻 g.img = 所有页参数叠加的结果，切页不覆盖、状态唯一。
struct CommitSnap {
    base: Arc<RgbaImage>,
    vals: Vec<Vec<f64>>,
    curves: Vec<Vec<Option<Vec<f64>>>>,
    card_on: Vec<Vec<bool>>,
}
struct CommitOut {
    base: Arc<RgbaImage>,
    img: RgbaImage,
}
static COMMIT_SNAP: Mutex<Option<CommitSnap>> = Mutex::new(None);
static COMMIT_OUT: Mutex<Option<CommitOut>> = Mutex::new(None);
static COMMIT_RUNNING: AtomicBool = AtomicBool::new(false);

/// 后台解码回执：代号 + 结果 + 阶段。
/// fast=false 是快速帧（半尺寸、无锐化，贴 prev_bgra 占位），
/// fast=true 是完整帧（全幅、GPU 锐化，写 g.img/g.orig）。
struct LoadOut {
    seq: u64,
    fast: bool,
    result: Result<RgbaImage, String>,
}
// 两帧（快速/完整）先后入队，WM_EDLOAD 每次取一帧；队列避免主线程忙时快速帧被完整帧覆盖。
static LOAD_OUT: Mutex<std::collections::VecDeque<LoadOut>> = Mutex::new(std::collections::VecDeque::new());

/// 预览 worker：消化快照槽直到空。一次只可能有一条在跑（PREV_RUNNING 把门），
/// 新请求写快照就行，不用再起线程。
fn prev_worker(hwnd_raw: isize) {
    loop {
        let Some(s) = PREV_SNAP.lock().unwrap().take() else {
            PREV_RUNNING.store(false, Ordering::SeqCst);
            // 兜底竞态：置空闲与写快照之间又来了活，重新接管（抢赢才继续）。
            if PREV_SNAP.lock().unwrap().is_some() && !PREV_RUNNING.swap(true, Ordering::SeqCst) {
                continue;
            }
            return;
        };
        // 换了代的活直接丢：参数框已经关了/换了，算出来也没处贴。
        if s.epoch != PREV_GEN.load(Ordering::SeqCst) {
            continue;
        }
        // 右栏预览快速路：GPU 会话直接产出 BGRA（四页叠加），省两次全尺寸 CPU 转换。
        if s.pane {
            if let Some((w, h, px)) = render_all_panes_bgra(
                &s.base, &s.all_vals, &s.all_curves, &s.all_card_on, s.tile, s.spatial_scale,
            ) {
                if px.is_empty() {
                    // GPU 权威：结果已在显存 current_image，没有任何 CPU 整图要落地。
                    // 清掉上一轮可能残留的 CPU 预览副本，只发消息让画布重绘（从显存采）。
                    *LAST_PANE_PREVIEW.lock().unwrap() = None;
                    *PREV_OUT.lock().unwrap() = None;
                    unsafe {
                        let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
                        let _ = PostMessageW(Some(hwnd), WM_EDPREVIEW, WPARAM(0), LPARAM(0));
                    }
                    continue;
                }
                // 留一份给 commit 复用（px 交给贴屏，这里 clone 一份常驻）
                *LAST_PANE_PREVIEW.lock().unwrap() = Some(LastPanePreview {
                    sig: s.sig, w, h, px: px.clone(),
                });
                *PREV_OUT.lock().unwrap() = Some(PrevOut {
                    epoch: s.epoch, w, h, px, pane: true,
                });
                unsafe {
                    let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
                    let _ = PostMessageW(Some(hwnd), WM_EDPREVIEW, WPARAM(0), LPARAM(0));
                }
                continue;
            }
        }
        let Some(img) = (if s.pane {
            // 右栏：真 ART 算子链（四页叠加），不走 edit::* 近似。
            Some(render_all_panes(&s.base, &s.all_vals, &s.all_curves, &s.all_card_on))
        } else {
            let d = Dlg {
                kind: s.kind,
                rect: RECT::default(),
                vals: s.vals,
                focus: usize::MAX,
                buf: String::new(),
                keep: false,
                aspect: 1.0,
            };
            render_param(&s.base, &d)
        }) else {
            continue;
        };
        let (w, h) = (img.width(), img.height());
        let mut raw = img.into_raw();
        for px in raw.chunks_exact_mut(4) {
            px.swap(0, 2); // RGBA → BGRA
        }
        if s.pane {
            *LAST_PANE_PREVIEW.lock().unwrap() = Some(LastPanePreview {
                sig: s.sig, w, h, px: raw.clone(),
            });
        }
        *PREV_OUT.lock().unwrap() = Some(PrevOut { epoch: s.epoch, w, h, px: raw, pane: s.pane });
        unsafe {
            let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
            let _ = PostMessageW(Some(hwnd), WM_EDPREVIEW, WPARAM(0), LPARAM(0));
        }
    }
}

/// 右栏 commit 后台线：吃快照槽里的全尺寸渲染任务，结果放进结果槽并回投 UI。
/// 过期判定在 UI 回执侧做（基准 Arc 指针身份），这里只管渲染。
fn commit_worker(hwnd_raw: isize) {
    loop {
        let Some(s) = COMMIT_SNAP.lock().unwrap().take() else {
            COMMIT_RUNNING.store(false, Ordering::SeqCst);
            // 兜底竞态与预览线同款：置空闲与写快照之间又来了活，抢赢才继续。
            if COMMIT_SNAP.lock().unwrap().is_some() && !COMMIT_RUNNING.swap(true, Ordering::SeqCst) {
                continue;
            }
            return;
        };
        let img = render_all_panes(&s.base, &s.vals, &s.curves, &s.card_on);
        *COMMIT_OUT.lock().unwrap() = Some(CommitOut { base: s.base, img });
        unsafe {
            let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
            let _ = PostMessageW(Some(hwnd), WM_EDCOMMIT, WPARAM(0), LPARAM(0));
        }
    }
}

/// 把当前参数落一张快照交给后台线。UI 线程在这里只做拷贝引用和几个浮点数，
/// 立刻返回——鼠标事件不再被算图堵住。
///
/// **`g` 必须由调用方传进来**：所有调用点（`slide_to`、`on_mouse_up`）都已经
/// 持有 `ed()` 那把锁，这里再 `ed().lock()` 就是同线程二次加锁——`std::sync::Mutex`
/// 不可重入，一锁就永久卡死（曾表现为"拖一下滑块整个窗口死掉"）。
unsafe fn preview_async(hwnd: HWND, g: &Ed) {
    let Some(d) = g.dlg.clone() else { return };
    // 几何类（Resize/Rotate）松手才算，预览保持整张原图；实时类按当前 zoom 出图，
    // 同一基准+同一目标尺寸只降采样一次（24MP 盒滤 ~21ms），缩放变了才重出。
    let base = if d.kind.live() {
        // 直接借 dlg_base 的 Arc：以前这里是 `Arc::new(g.dlg_base.clone())`，
        // 每拖一下滑块就把整幅深拷一遍（50MP = 200MB/帧），而且新 Arc 每次都是
        // 新身份，DLG_SMALL 的缓存永远命不中，等于每帧都白拷 + 重传显存。
        let big = g.dlg_base.clone().unwrap_or_else(|| g.img.clone());
        let rc = client(hwnd);
        let l = lay(rc, g);
        let full_wh = preview_targets(g, l.canvas);
        DLG_SMALL.lock().unwrap().get(&big, full_wh)
    } else {
        match g.dlg_prev.clone() {
            Some(b) => b,
            None => return,
        }
    };
    // 参数原值直接送去算；底图已按当前 zoom 备好。
    let spatial_scale = base.width() as f32 / g.iw.max(1) as f32;
    *PREV_SNAP.lock().unwrap() = Some(PrevSnap {
        epoch: PREV_GEN.load(Ordering::SeqCst),
        base,
        kind: d.kind,
        vals: d.vals,
        all_vals: Vec::new(),
        all_curves: Vec::new(),
        pane: false,
        all_card_on: Vec::new(),
        sig: 0,
        tile: false,
        spatial_scale,
    });
    if !PREV_RUNNING.swap(true, Ordering::SeqCst) {
        let h = hwnd.0 as isize;
        std::thread::spawn(move || prev_worker(h));
    }
}
/// 颜色类和阈值是逐像素的，与分辨率无关，照原值算。
unsafe fn update_title(g: &Ed) {
    let name = if g.path.as_os_str().is_empty() {
        "未命名".to_string()
    } else {
        stem(&g.path)
    };
    // 只在「本该走显卡、却退回了 CPU」时把状态挂到标题上：正常时不打扰界面，
    // 一旦回退立刻肉眼可见（不用截图、不用探针）。判据是显存里有没有权威帧——
    // 有就是 GPU 在算，没有就说明上传失败、调参又回到 CPU 老路径。
    let mode = if gpu_disp_enabled() && crate::gpu_session::current_image().is_none() {
        " [CPU 回退]"
    } else {
        ""
    };
    // 存盘结果也挂标题上：失败时用户必然看得到原因，
    // 不会再出现「点了保存、界面毫无反应」这种无从判断的状态。
    let msg = match g.save_msg.as_deref() {
        Some(m) => format!("  ·  {m}"),
        None => String::new(),
    };
    let s = format!("{TITLE} — {name}{}{mode}{msg}", if g.dirty { " *" } else { "" });
    let _ = SetWindowTextW(g.hwnd, &HSTRING::from(s));
}

/// 起一次后台加载：先在 UI 线程把旧状态清干净、置"加载中"并更新标题，
/// 再起 worker 解码（RAW 全分辨率显影要 1 秒级），解完 PostMessage 回 UI 线程贴屏。
/// 窗口不在这里等——调用方先建好窗再调它，所以窗口立刻出现、前台也先提好。
/// 关闭编辑窗后放掉进程里留着的全幅像素。Ed 是 OnceLock 单例，关窗不会重建，
/// 那几张全尺寸 img/orig/预览缓冲和撤销栈会一直挂在上面——这也是编辑大 PSD
/// 退出后内存不下来的原因。下次打开走 start_load 重新解码，丢掉它们没有副作用。
unsafe fn release_buffers(g: &mut Ed) {
    g.img = Arc::new(RgbaImage::new(1, 1));
    g.orig = Arc::new(RgbaImage::new(1, 1));
    // **iw/ih 必须跟着归零**。它们是 paint 取像素的唯一尺寸依据：img 换成 1×1
    // 而 iw/ih 还留着上一张图（如 4000×3000）时，`create_ed_window` 末尾那次
    // **同步**的 `UpdateWindow` 会立刻进 paint，按旧尺寸去读这 4 字节 → panic
    // （越过 WndProc 的 FFI 边界 → non-unwinding abort，退出码 0xC0000409）。
    // 用户 2026-11-25 报的「关编辑窗后内存 20 多兆，再进编辑就闪退」就是这条；
    // 首次开窗不炸，是因为那时 iw/ih 本来就是 0。
    g.iw = 0;
    g.ih = 0;
    g.loading = true;
    g.load_err = None;
    g.zoom = 1.0;
    g.fit = true;
    g.pan = (0, 0);
    g.crop_mode = false;
    g.crop = None;
    g.crop_seed = None;
    g.drag_pan = None;
    g.curve_hist_key = 0;
    g.pane_prev = None;
    g.dlg_base = None;
    g.dlg_prev = None;
    release_vec(&mut g.prev_bgra);
    g.prev_wh = (0, 0);
    release_vec(&mut g.pane_out_bgra);
    g.pane_out_wh = (0, 0);
    g.pane_small = SmallPair::default();
    g.wheel_cache = None;
    g.ops.clear();
    g.undo.clear();
    g.redo.clear();
    g.active_op = None;
    g.base_state = EditState::default();
    g.pick = None;
    g.pick_hooks = None;
    g.pick_close = None;
    g.dlg = None;
    dlg_frost_drop(g);
    // 作废在飞/已落地的后台结果，免得关窗后 worker 又把一张全幅图塞回全局槽。
    PREV_GEN.fetch_add(1, Ordering::SeqCst);
    *PREV_SNAP.lock().unwrap() = None;
    *PREV_OUT.lock().unwrap() = None;
    *LAST_PANE_PREVIEW.lock().unwrap() = None;
    *COMMIT_SNAP.lock().unwrap() = None;
    *COMMIT_OUT.lock().unwrap() = None;
    LOAD_OUT.lock().unwrap().clear();
    DLG_SMALL.lock().unwrap().clear();
    crate::gpu_session::release();
    crate::gpu_pipe::release();
    // 设备与已编译管线**故意留着**。实测（2026-11-25，memprobe 无界面量）：
    // 连设备一起摘只多省约 20MB 私有提交，代价是下次进编辑窗第一个算子 1.8 秒
    // （FXC 运行时重编 shader；之后 9ms）。大头是上面 release() 放掉的全幅显存
    // 与整窗位图，那部分一放，私有提交约 3 秒后自己回到 150MB 上下。
    // 真要彻底摘（进程退出或诊断），走 gpu_session::release_pipelines() →
    // gpu_pipe::release_pipelines() → dx12::release_shared() 这个顺序。
}

unsafe fn start_load(hwnd: HWND, path: &Path) {
    let mut g = ed().lock().unwrap();
    // 换文件前把开着的参数框整个丢掉（不还原）：dlg_base 还指着上一张图，
    // 留着的话 Esc 一还原就把旧图挂在新路径上，再一保存就是张冠李戴。
    g.dlg = None;
    g.dlg_base = None;
    g.dlg_drag = None;
    dlg_frost_drop(&mut g);
    g.row_drag = None;
    g.dlg_prev = None;
    DLG_SMALL.lock().unwrap().clear();
    release_vec(&mut g.prev_bgra);
    g.prev_wh = (0, 0);
    LOAD_OUT.lock().unwrap().clear(); // 丢掉上一张图还没取走的快速/完整帧
    // 右栏那一支的预览同样作废：换图后旧参数帧不能贴到新文件。
    g.pane_drag = None;
    g.pane_curve_grab = None;
    g.pane_prev = None;
    g.pane_small = SmallPair::default();
    g.pane_num = None;
    caret_stop(&mut g);
    release_vec(&mut g.pane_out_bgra);
    g.pane_out_wh = (0, 0);
    // 换图参数复位到各控件初值（ART 打开新图即新编辑状态）。
    g.pane_vals = (0..EP_TAB_NAMES.len())
        .map(|p| pane_ctls(p).iter().map(|c| c.init).collect())
        .collect();
    g.pane_curves = (0..EP_TAB_NAMES.len()).map(pane_curve_init).collect();
    // 卡片电源也复位到全开：否则切图后新图保留上一张图关掉的卡，越看越怪。
    g.pane_card_on = (0..EP_TAB_NAMES.len())
        .map(|p| vec![true; pane_cards(p).len()])
        .collect();
    g.pane_scroll = 0;
    // 后台预览线的旧活全作废（旧图算出来的帧不能贴到新文件上）。
    PREV_GEN.fetch_add(1, Ordering::SeqCst);
    *PREV_OUT.lock().unwrap() = None;
    g.path = path.to_path_buf();
    g.ops.clear();
    g.undo.clear();
    g.redo.clear();
    g.active_op = None; // 未定案的调整随换图一起丢弃
    // 复位后的状态就是这张图的"未编辑"基线，脏判定照它比。
    let st = snapshot(&g);
    g.base_state = st;
    g.fit = true;
    g.pan = (0, 0);
    g.dirty = false;
    g.crop = None;
    g.crop_mode = false;
    g.loading = true;
    g.load_err = None;
    g.load_gen = g.load_gen.wrapping_add(1);
    let mygen = g.load_gen;
    update_title(&g);
    drop(g);
    let _ = InvalidateRect(Some(hwnd), None, false);

    let p = path.to_string_lossy().to_string();
    let hwnd_raw = hwnd.0 as isize;
    std::thread::spawn(move || {
        let post = |fast: bool, result: Result<RgbaImage, String>| {
            // 换代了就丢（用户已经切到别的图/关窗），别把旧图贴上来。
            let fresh = {
                let g = ed().lock().unwrap();
                !g.hwnd.0.is_null() && g.load_gen == mygen
            };
            LOAD_OUT.lock().unwrap().push_back(LoadOut { seq: mygen, fast, result });
            if fresh {
                unsafe {
                    let _ = PostMessageW(Some(HWND(hwnd_raw as *mut core::ffi::c_void)), WM_EDLOAD, WPARAM(0), LPARAM(0));
                }
            }
        };
        // 一次解码，分两个时刻输出：解码链在「 planes 算出、锐化前」回调吐出快速帧
        // （约 0.9s，无锐化），再继续跑 GPU 锐化吐出完整帧（约 1.3s）。
        // 回调里 post(true,...) 出快速帧，函数返回后再 post(false,...) 出完整帧。
        let result = crate::rawdev::develop_bgra_core_emit(&p, (0, 0), &mut |w, h, bgra| {
            let mut px = bgra;
            for q in px.chunks_exact_mut(4) { q.swap(0, 2); q[3] = 0xFF; }
            let img = image::RgbaImage::from_raw(w, h, px).unwrap_or_else(|| image::RgbaImage::new(w.max(1), h.max(1)));
            post(true, Ok(img));
        });
        // develop_bgra_core_emit 返回最终结果（含锐化）；若回调没成功吐出快速帧（非 RAW 路径），
        // 这里把最终结果当快速帧也贴一次，避免画面空白。
        match result {
            Some((w, h, bgra)) => {
                let mut px = bgra;
                for q in px.chunks_exact_mut(4) { q.swap(0, 2); q[3] = 0xFF; }
                let img = image::RgbaImage::from_raw(w, h, px).unwrap_or_else(|| image::RgbaImage::new(w.max(1), h.max(1)));
                post(false, Ok(img));
            }
            None => {
                // develop_bgra_core_emit 是 RAW 专用链；非 RAW 返回 None 不代表文件坏了，
                // 回退到通用解码器（JPG/PNG/BMP/PSD/HEIC/WebP ...）。
                match encode::decode(&p, false) {
                    Ok(img) => post(false, Ok(img)),
                    Err(e) => post(false, Err(e)),
                }
            }
        }
    });
}

/// WM_EDLOAD：收走后台解码结果贴屏。
unsafe fn finish_load(hwnd: HWND) {
    let out = LOAD_OUT.lock().unwrap().pop_front();
    let Some(out) = out else { return };
    {
        let mut g = ed().lock().unwrap();
        if g.load_gen != out.seq {
            return; // 过期回执
        }
        match out.result {
            Ok(img) => {
                if out.fast {
                    // 快速帧：只贴屏占位，不进 g.img/g.orig，loading 保持 true（不可编辑）。
                    let (fw, fh) = (img.width(), img.height());
                    g.prev_wh = (fw, fh);
                    release_vec(&mut g.prev_bgra);
                    g.prev_bgra.reserve(fw as usize * fh as usize * 4);
                    for p in img.pixels() {
                        g.prev_bgra.extend_from_slice(&[p.0[2], p.0[1], p.0[0], p.0[3]]);
                    }
                    // 保持 fit=true：paint 里 prev_bgra 按自身尺寸画，fit 会等比缩放到窗口，
                    // 完整帧到达后 g.img 全幅同样 fit，两帧显示大小一致、无跳变。
                } else {
                    // 完整帧：写正式图，清掉快速帧占位，恢复可编辑。
                    // `orig` / `img` / `pane_prev` **共引用同一块像素**：新图的 state 是空的，
                    // 基准就等于原图本身，三者内容必然相同——50MP 光这一下就省两张 200MB
                    // 的拷贝。编辑期 `img` 只整体换、从不就地改，所以共引用不会串。
                    let a = Arc::new(img);
                    g.orig = a.clone();
                    g.img = a.clone();
                    g.pane_prev = Some(a);
                    g.pane_small = SmallPair::default();
                    release_vec(&mut g.prev_bgra);
                    g.prev_wh = (0, 0);
                    g.loading = false;
                    // 诊断：解码落地、还没上传显存时的进程内存。
                    mem_dump(&g, "decoded");
                    // refresh_dib 内会在 GPU 权威模式下把这张原图即时上传显存作基准。
                    // 之后调参/显示都在显存接力；上传失败则 current_image 仍为 None，
                    // 显示链自动回退 GDI，画面不受影响。
                    refresh_dib(&mut g);
                    update_title(&g);
                }
                g.load_err = None;
            }
            Err(e) => {
                g.load_err = Some(e);
            }
        }
    }
    let _ = InvalidateRect(Some(hwnd), None, false);
}

/// 能不能直接写回这个路径。口径必须和 `encode::save_rgba` 支持的格式**完全一致**：
/// 这里放行而那边不认，症状就是「点保存毫无反应」——`save_to` 返回 false，
/// 界面一个像素都不变，也没有任何提示。tif/tiff 原先在这里放行、
/// 在 `save_rgba` 里被拒（编码器只做 jpg/png/bmp/gif），所以去掉了。
/// 存不了的格式一律走「另存为」，默认 jpg，用户能选到真能写的格式。
fn save_ext_ok(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some("jpg" | "jpeg" | "jpe" | "jfif" | "png" | "bmp" | "gif")
    )
}

// 文件对话框是模态的，会泵本窗口消息；持锁弹框必然和 paint 抢同一把锁，
// 所以先在锁外选路径，再进来保存。
/// 存盘。`pick` 为真、或当前文件没名字 / 扩展名存不了时，先开自绘选择器问路径；
/// 拿到路径后在锁外落盘。`close_after` 表示这一趟是关闭询问里的「保存」，
/// 存成功就接着关窗。
unsafe fn save_entry(hwnd: HWND, pick: bool, close_after: bool) {
    {
        // 退出询问面板是我们自己弹的，不能反过来把「保存」这条意图挡回去：
        // 它开着的时候 open_pick 会直接 return，另存为永远弹不出来。
        let mut g = ed().lock().unwrap();
        if g.dlg.as_ref().is_some_and(|d| d.kind == PK::Exit) {
            close_dlg(&mut g);
            gpu_log("save_entry 先收起退出询问面板");
        }
    }
    let cur = ed().lock().unwrap().path.clone();
    // 存盘这条路以前全程静默：进来、走哪一支、成没成都不留痕。
    // 一旦某支提前返回（比如被浮层挡掉），用户看到的就是「点保存没反应」。
    gpu_log(&format!(
        "save_entry pick={pick} close_after={close_after} path={} 可直接写={}",
        cur.display(),
        !cur.as_os_str().is_empty() && save_ext_ok(&cur)
    ));
    if !pick && !cur.as_os_str().is_empty() && save_ext_ok(&cur) {
        let ok = {
            let mut g = ed().lock().unwrap();
            save_to(hwnd, &mut g, cur)
        };
        gpu_log(&format!("save_entry 直接写回 -> {ok}"));
        let _ = InvalidateRect(Some(hwnd), None, false);
        if ok && close_after {
            begin_close(hwnd);
        }
        return;
    }
    let init_dir = cur
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let def_name = if cur.as_os_str().is_empty() {
        String::new()
    } else {
        stem(&cur)
    };
    let filters = crate::pick::image_filters(&["jpg", "jpeg", "png", "bmp", "tif", "tiff", "gif"]);
    let spec = crate::pick::FileSpec::save("另存为", &init_dir, filters, "jpg", &def_name);
    open_pick(
        hwnd,
        crate::pick::Pick::file(spec),
        crate::pick::Hooks::done(move |hwnd, out| {
            let crate::pick::Outcome::Paths(v) = out else {
                return;
            };
            let Some(p) = v.first() else { return };
            let ok = unsafe {
                let mut g = ed().lock().unwrap();
                save_to(hwnd, &mut g, PathBuf::from(p))
            };
            let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
            if ok && close_after {
                unsafe { begin_close(hwnd) };
            }
        }),
    );
}

/// 分块渲染的单块核心边长（像素）。核心 3072² ≈ 9.4MP，
/// 加上四周 halo 后约 3584² ≈ 12.8MP，稳稳落在 GPU 单次提交上限
/// （npix×5 ≤ 2²⁷ ≈ 26.8MP）以内，同时块数不至于太多。
const TILE_CORE: u32 = 3072;
/// 分块渲染的 halo（像素）。空间相关算子（引导滤波 / 降噪 / 锐化 / 去边）
/// 会读邻域，块边界若不多算一圈，拼接处会出现网格状接缝。
/// 256 是保守值：界面上这些算子的实际窗口半径都远小于它。
const TILE_HALO: u32 = 256;

/// 从全幅 RGBA 裁一块并转成 BGRA。分块渲染的输入格式，`gpu_session::run` 吃这个。
fn crop_to_bgra(base: &image::RgbaImage, x: u32, y: u32, w: u32, h: u32) -> Vec<u8> {
    let bw = base.width() as usize;
    let raw = base.as_raw();
    let rw = w as usize;
    let mut out = vec![0u8; rw * h as usize * 4];
    for row in 0..h as usize {
        let s = ((y as usize + row) * bw + x as usize) * 4;
        let d = row * rw * 4;
        let src = &raw[s..s + rw * 4];
        let dst = &mut out[d..d + rw * 4];
        for i in (0..src.len()).step_by(4) {
            dst[i] = src[i + 2];
            dst[i + 1] = src[i + 1];
            dst[i + 2] = src[i];
            dst[i + 3] = src[i + 3];
        }
    }
    out
}

/// 全幅分块渲染：把图切成若干块，逐块跑 GPU 链，裁掉 halo 后拼回一张完整图。
///
/// 存在的理由：GPU 单次提交的 texel 总量上限是 2²⁷，而这套常驻布局要
/// `npix×5`，所以一次最多 26.8MP。超过的图不能一次吃下，只能分块。
/// 单块之间必须重叠 `TILE_HALO` 像素——模糊 / 降噪 / 锐化会读邻域，
/// 不重叠就会在块的边界留下可见的网格。
///
/// 保存/导出走这条路；编辑时的视口渲染复用同一套 crop→run→拼 的思路。
fn render_full_by_tiles(
    base: &image::RgbaImage,
    ops: &[crate::gpu_session::Op],
) -> Result<image::RgbaImage, String> {
    let (bw, bh) = (base.width(), base.height());
    let mut out = image::RgbaImage::new(bw, bh);
    let halo = TILE_HALO;
    let total_tiles = (bw.div_ceil(TILE_CORE) as u64) * (bh.div_ceil(TILE_CORE) as u64);
    let mut done = 0u64;
    let mut y = 0u32;
    while y < bh {
        let ch = TILE_CORE.min(bh - y);
        let mut x = 0u32;
        while x < bw {
            let cw = TILE_CORE.min(bw - x);
            // 带 halo 的源区域，夹到图内（边缘块自然变小）
            let sx = x.saturating_sub(halo);
            let sy = y.saturating_sub(halo);
            let ex = (x + cw + halo).min(bw);
            let ey = (y + ch + halo).min(bh);
            let (tw, th) = (ex - sx, ey - sy);
            let src = crop_to_bgra(base, sx, sy, tw, th);
            let mut res = crate::gpu_session::run(&src, tw, th, ops)
                .map_err(|e| format!("分块 ({x},{y}) {tw}x{th} 失败：{e}"))?;
            // 只取核心区（halo 是给算子看的邻居，不进成品）
            let ox = x - sx;
            let oy = y - sy;
            let out_raw = out.as_mut();
            for row in 0..ch as usize {
                let s = ((oy as usize + row) * tw as usize + ox as usize) * 4;
                let d = ((y as usize + row) * bw as usize + x as usize) * 4;
                let sw = cw as usize * 4;
                let src_row = &res[s..s + sw];
                let dst_row = &mut out_raw[d..d + sw];
                for i in (0..sw).step_by(4) {
                    dst_row[i] = src_row[i + 2];
                    dst_row[i + 1] = src_row[i + 1];
                    dst_row[i + 2] = src_row[i];
                    dst_row[i + 3] = src_row[i + 3];
                }
            }
            done += 1;
            if done == 1 || done % 8 == 0 || done == total_tiles {
                gpu_log(&format!("分块渲染 {done}/{total_tiles}（{tw}x{th}）"));
            }
            x += TILE_CORE;
        }
        y += TILE_CORE;
    }
    Ok(out)
}

/// 保存前把右栏参数同步落地到 g.img：按「基准 + 四页参数」重算一帧写进 g.img，
/// 保证「按当时显示的效果保存」。
/// 否则异步 commit 还挂在后台线，Ctrl+S 会存到旧图、丢掉刚调的效果（问题 4）。
/// 同步渲染在保存这一低频动作上可接受（正确性优先）。
unsafe fn flush_edit_state(g: &mut Ed) {
    // 先把拖动中未定案的操作定案（若有）。
    commit_active(g);
    if !ensure_base(g) {
        return;
    }
    let base = g.pane_prev.clone().unwrap();
    g.img = render_all_panes_arc(&base, &g.pane_vals, &g.pane_curves, &g.pane_card_on);
    refresh_dib(g);
    release_vec(&mut g.pane_out_bgra);
    g.pane_out_wh = (0, 0);
    g.pane_small = SmallPair::default();
    release_vec(&mut g.prev_bgra);
    g.prev_wh = (0, 0);
    PREV_GEN.fetch_add(1, Ordering::SeqCst);
    *PREV_OUT.lock().unwrap() = None;
    *LAST_PANE_PREVIEW.lock().unwrap() = None;
    *COMMIT_OUT.lock().unwrap() = None;
}

unsafe fn save_to(_hwnd: HWND, g: &mut Ed, path: PathBuf) -> bool {
    // GPU 权威模式：整图只在显存，CPU 侧 g.img 是原图基准。保存是唯一一次
    // 显存→CPU 回读：用最终参数重放到显存，再回读一帧交给编码器。
    // 这样"编辑途中零整图回读、保存才回读一次"的设计才闭合。
    if gpu_authoritative() {
        let (txt, any) = render_all_arp_text(&g.pane_vals, &g.pane_curves, &g.pane_card_on);
        let ops = if any {
            let arp = crate::art_stages::Arp::parse(&txt);
            crate::art_stages::try_gpu_ops(&arp)
        } else {
            Vec::new()
        };
        // 超出 GPU 单次提交上限的图：分块跑完拼回全幅，再交给编码器。
        // 走 run_gpu 的话会直接失败，readback 拿到的是没有参数效果的旧帧——
        // 保存出来的东西是错的，而且用户看不出来。
        if ensure_base(g) {
            if let Some(base) = g.pane_prev.clone() {
                let npix = base.width() as u64 * base.height() as u64;
                if npix * 5 > (1u64 << 27) - 1 {
                    gpu_log(&format!(
                        "save 分块：{}x{}（{} MP）超出单次提交上限，逐块渲染",
                        base.width(),
                        base.height(),
                        npix / 1_000_000
                    ));
                    let full = if any {
                        render_full_by_tiles(base.as_ref(), &ops)
                    } else {
                        Ok((*base).clone())
                    };
                    return match full {
                        Ok(im) => {
                            let ok = match encode::save_rgba(&im, &path.to_string_lossy()) {
                                Ok(()) => true,
                                Err(e) => {
                                    gpu_log(&format!("save_rgba FAIL {e}"));
                                    g.save_msg = Some(format!("保存失败：{e}"));
                                    false
                                }
                            };
                            if ok {
                                g.path = path.clone();
                                g.dirty = false;
                                g.save_msg = None;
                            }
                            update_title(g);
                            ok
                        }
                        Err(e) => {
                            gpu_log(&format!("save 分块失败 {e}"));
                            g.save_msg = Some(format!("保存失败：{e}"));
                            update_title(g);
                            false
                        }
                    };
                }
            }
        }
        if any {
            if let Err(e) = crate::gpu_session::run_gpu(&ops) {
                gpu_log(&format!("save run_gpu FAIL {e}"));
            }
        }
        match crate::gpu_session::readback_current() {
            Ok((w, h, mut bgra)) => {
                for px in bgra.chunks_exact_mut(4) { px.swap(0, 2); }
                let img = image::RgbaImage::from_raw(w, h, bgra);
                let ok = match img {
                    Some(ref im) => match encode::save_rgba(im, &path.to_string_lossy()) {
                        Ok(()) => true,
                        Err(e) => {
                            // 编码器写不出去（格式不认 / 目录只读 / 文件被占）：
                            // 必须说出来，否则用户只看到「点了保存、没反应」。
                            gpu_log(&format!("save_rgba FAIL {e}"));
                            g.save_msg = Some(format!("保存失败：{e}"));
                            false
                        }
                    },
                    None => {
                        gpu_log(&format!("save 回读尺寸不合法 {w}x{h}"));
                        g.save_msg = Some("保存失败：回读尺寸不合法".into());
                        false
                    }
                };
                if ok {
                    g.path = path.clone();
                    g.dirty = false;
                    g.save_msg = None;
                }
                update_title(g);
                return ok;
            }
            Err(e) => {
                gpu_log(&format!("save readback FAIL {e}"));
                g.save_msg = Some(format!("保存失败：{e}"));
                update_title(g);
                return false;
            }
        }
    }
    // 保存前把右栏在飞/未落地的调整同步进 g.img，按当前画面保存。
    flush_edit_state(g);
    match encode::save_rgba(&g.img, &path.to_string_lossy()) {
        Ok(()) => {
            g.path = path.clone();
            g.dirty = false;
            g.save_msg = None;
            update_title(g);
            if let Some(h) = g.notify {
                let s = path.to_string_lossy().to_string();
                let cds = COPYDATASTRUCT {
                    dwData: WM_NOTIFY_EDIT as usize,
                    cbData: s.len() as u32,
                    lpData: s.as_ptr() as *mut core::ffi::c_void,
                };
                let _ = SendMessageW(
                    HWND(h as *mut core::ffi::c_void),
                    WM_COPYDATA,
                    Some(WPARAM(g.hwnd.0 as usize)),
                    Some(LPARAM(&cds as *const _ as isize)),
                );
            }
            true
        }
        Err(e) => {
            // 这一支原来只写 `Err(_) => false`：编码器给的原因被整个丢掉，
            // 界面上什么都不显示。保存失败必须留痕（日志 + 标题）。
            gpu_log(&format!("save_rgba CPU FAIL {e}"));
            g.save_msg = Some(format!("保存失败：{e}"));
            update_title(g);
            false
        }
    }
}

unsafe fn open_path(hwnd: HWND, p: &Path) {
    start_load(hwnd, p);
}

unsafe fn request_exit(hwnd: HWND) {
    let (dirty, already_asking) = {
        let mut g = ed().lock().unwrap();
        // 「要保存吗」面板已经开着、用户又按了一次退出：这是第二次明确表达
        // 「我要关窗」。以前这里先 close_dlg、接着看到 dirty 又把同一面板弹回来，
        // 于是点 X 永远停在原地——观感正是「按退出没反应」。第二次直接关（按不保存算）。
        let already_asking = g.dlg.as_ref().is_some_and(|d| d.kind == PK::Exit);
        // 参数框还开着就先收掉（预览作废、回到打开框前那张），再问要不要保存。
        // 不然关闭询问这一页会把没提交的预览定格成工作图，取消后撤销链直接跳档。
        if g.dlg.is_some() {
            close_dlg(&mut g);
        }
        (g.dirty, already_asking)
    };
    // 选择器若刚被收掉：拆框和回执都在锁外跑。
    finalize_pick(hwnd);
    let _ = InvalidateRect(Some(hwnd), None, false);
    gpu_log(&format!("request_exit dirty={dirty} already_asking={already_asking}"));
    if dirty && !already_asking {
        let mut g = ed().lock().unwrap();
        open_param(hwnd, &mut g, PK::Exit);
        gpu_log("request_exit -> 弹「图像已修改，要保存吗」面板");
        return;
    }
    // 有没保存的改动那一路已经弹了参数框；走到这里当场收。
    gpu_log("request_exit -> 直接关窗");
    begin_close(hwnd);
}

unsafe fn do_command(hwnd: HWND, id: usize) {
    match id {
        M_OPEN => {
            let init = ed()
                .lock()
                .unwrap()
                .path
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            let filters = crate::pick::image_filters(&[
                "jpg", "jpeg", "png", "bmp", "gif", "tif", "tiff", "webp", "psd", "heic",
            ]);
            let spec = crate::pick::FileSpec::open("打开图像", &init, filters, false);
            open_pick(
                hwnd,
                crate::pick::Pick::file(spec),
                crate::pick::Hooks::done(|hwnd, out| {
                    let crate::pick::Outcome::Paths(v) = out else {
                        return;
                    };
                    let Some(p) = v.first() else { return };
                    unsafe { open_path(hwnd, Path::new(p)) };
                }),
            );
            return;
        }
        M_SAVE | M_SAVEAS => {
            save_entry(hwnd, id == M_SAVEAS, false);
            return;
        }
        _ => {}
    }
    let mut g = ed().lock().unwrap();
    match id {
        M_UNDO => {
            // 先把未定案的调整（若在拖动中）定案，再撤销。
            commit_active(&mut g);
            if let Some(prev) = g.undo.pop() {
                // ART 式：当前状态进 redo，换回上一步的快照，整幅重算。
                // 不搬图、不重放差量——历史里本来就只有参数。
                let now = snapshot(&g);
                g.redo.push(now);
                restore(&mut g, prev);
                re_render_after_history(&mut g);
                // 回到初始基线就不算脏了，关闭时不再问"保存更改"。
                g.dirty = !same_state(&snapshot(&g), &g.base_state);
                update_title(&g);
            }
        }
        M_REDO => {
            commit_active(&mut g);
            if let Some(next) = g.redo.pop() {
                let now = snapshot(&g);
                g.undo.push(now);
                restore(&mut g, next);
                re_render_after_history(&mut g);
                g.dirty = !same_state(&snapshot(&g), &g.base_state);
                update_title(&g);
            }
        }
        M_FIT => {
            g.fit = true;
            g.pan = (0, 0);
        }
        M_ACTUAL => {
            g.fit = false;
            g.zoom = 1.0;
            g.pan = (0, 0);
        }
        M_ZOOMIN | M_ZOOMOUT => {
            let rc = client(hwnd);
            let l = lay(rc, &g);
            let z = zoom_at(&g, l.canvas);
            let nz = if id == M_ZOOMIN { z * ZOOM_PER_NOTCH } else { z / ZOOM_PER_NOTCH };
            g.fit = false;
            g.zoom = nz.clamp(0.02, 32.0);
            // 这里只有 zoom 变、图片尺寸没变，不走 refresh_dib，得自己夹一次：
            // 从 8× 连点几次缩小，旧 pan 会远超新边界，图直接飞出画布。
            reclamp_view(&mut g);
        }
        M_AUTOLEVEL => {
            // 自动色阶：CPU 只数一遍 min/max，拉伸本身走 GPU 三通道 LUT。
            // 只把 6 字节统计量记进状态，显示图由状态重算——重放时原样重建 LUT，
            // 不重新统计（当时那组量是从带参数的显示图数出来的，重算对不上）。
            if let Some((lo, hi, _)) = auto_levels_ops(&g.img) {
                push_op(&mut g, EditOp::AutoLevel { lo, hi });
            }
        }
        M_FLIPH | M_FLIPV => {
            let horizontal = id == M_FLIPH;
            // 翻转只是算子链上的一条，撤销 = 换回上一步快照。
            push_op(&mut g, EditOp::Flip { horizontal });
        }
        M_ROT90 | M_ROT180 | M_ROT270 => {
            let t = if id == M_ROT90 {
                1
            } else if id == M_ROT180 {
                2
            } else {
                3
            };
            // 旋转同样只是一条算子：右栏参数继续相对基准叠加，不会跟着转两次。
            push_op(&mut g, EditOp::Rotate90 { times: t });
        }
        M_MORE => {
            // 「更多设置」：开/合右栏，与主页右栏同一档摊开时长（0.22s）。
            g.insp_open = !g.insp_open;
            g.pick_open = false; // 栏一收，锚在 combo 上的弹层跟着作废
            drop(g);
            start_vanim(hwnd);
            let _ = InvalidateRect(Some(hwnd), None, false);
            return;
        }
        // 「滚动」以前只在下栏写一句操作提示，文字说明整段撤掉后这一枚就是无副作用的开关。
        M_PAN => {}
        M_CROP => {
            if g.crop.is_some() {
                apply_crop(&mut g);
            } else {
                g.crop_mode = !g.crop_mode;
                g.crop = None;
            }
        }
        M_SHARPEN => open_param(hwnd, &mut g, PK::Sharpen),
        M_RESIZE => open_param(hwnd, &mut g, PK::Resize),
        M_ROTATE => open_param(hwnd, &mut g, PK::Rotate),
        M_HUE => open_param(hwnd, &mut g, PK::Hue),
        M_BALANCE => open_param(hwnd, &mut g, PK::Balance),
        M_ABOUT => open_param(hwnd, &mut g, PK::About),
        _ => {}
    }
    let _ = InvalidateRect(Some(hwnd), None, false);
}

unsafe fn apply_crop(g: &mut Ed) {
    let Some((x0, y0, x1, y1)) = g.crop else {
        return;
    };
    let rc = client(g.hwnd);
    let l = lay(rc, g);
    let ir = img_rect(g, l.canvas, l.client);
    let z = zoom_at(g, l.canvas);
    let cx0 = ((x0.min(x1) - ir.left) as f64 / z).round().max(0.0) as u32;
    let cy0 = ((y0.min(y1) - ir.top) as f64 / z).round().max(0.0) as u32;
    let cx1 = ((x0.max(x1) - ir.left) as f64 / z)
        .round()
        .clamp(0.0, g.iw as f64) as u32;
    let cy1 = ((y0.max(y1) - ir.top) as f64 / z)
        .round()
        .clamp(0.0, g.ih as f64) as u32;
    if cx1.saturating_sub(cx0) < 2 || cy1.saturating_sub(cy0) < 2 {
        return;
    }
    // 记一步：裁剪只是算子链上的一条，基于当前基准增量应用，不从头重放。
    // 坐标相对当前图——右栏参数不改尺寸，所以显示图坐标与基准坐标通用。
    push_op(
        g,
        EditOp::Crop {
            x: cx0,
            y: cy0,
            w: cx1 - cx0,
            h: cy1 - cy0,
        },
    );
}

unsafe fn client(hwnd: HWND) -> RECT {
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    rc
}

/// 一页浮层菜单的那圈：落地影、磨玻璃、逐行、发丝边、字和右边的键名。左栏那八页、
/// 工具条的两枚下拉、画布上的右键菜单三条共用这一份画法。
/// 表面完全照主窗口的 `paint_popup`（他 2026-11-03 定）：圆角里现算高斯、不铺色纱，
/// 菜单长什么样就是底下那层糊影；悬停那一行铺标题栏同一档主色，字跟着换标题栏字色。
unsafe fn paint_pop(hdc: HDC, g: &mut Ed, th: &Theme, rows: &[(usize, RECT)], items: &[Mi]) {
    if rows.is_empty() {
        return;
    }
    let k = g.scale;
    let pad2 = (2.0 * k) as i32;
    let pr = RECT {
        left: rows[0].1.left,
        top: rows[0].1.top - pad2,
        right: rows[0].1.right,
        bottom: rows[rows.len() - 1].1.bottom + pad2,
    };
    // 行与矩形一一对应：`rows` 里存的是命令号，这里换成菜单行。
    let rws: Vec<menu::Row> = rows
        .iter()
        .map(|(id, _)| {
            let m = items.iter().find(|m| m.id == *id);
            menu::Row {
                id: *id,
                label: m.map(|m| m.label).unwrap_or(""),
                key: m.map(|m| m.key).unwrap_or(""),
                icon: None,
                sep: false,
                submenu: false,
                checked: false,
                check_end: false,
                disabled: false,
            }
        })
        .collect();
    let layout: Vec<(usize, RECT)> = rows.iter().enumerate().map(|(i, (_, r))| (i, *r)).collect();
    let tk = Tokens::new(k);
    menu::draw_panel(
        hdc,
        &mut g.ui,
        &tk,
        &th.skin,
        menu::Chrome::Frost,
        &pr,
        &rws,
        &layout,
        g.pt,
        None,
        None,
        g.font,
        g.font_sm,
        menu::Style::new(fine(th), bands(th)),
    );
    // `menu::draw_panel` 已经把这几行登进 `g.ui` 了，不再另存一份。
}

/// 两矩形是否有交集（命中表按脏区 retain 用；与主窗 browse.rs::cross 同口径）。
fn rect_cross(a: &RECT, b: &RECT) -> bool {
    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
}

/// 整窗后备位图：尺寸不变就复用，避免拖图/拖浮层每帧新建销毁一张 4MB 位图。
/// 与主窗 browse.rs 的 Back 同款；编辑器窗口只有一个，用 thread_local 即可。
struct EdBack {
    bmp: HBITMAP,
    bits: *mut u8, // 仅 GPU 上屏验证路径（DIB Section）非空；默认 DDB 路径恒 null
    w: i32,
    h: i32,
}
thread_local! {
    static ED_BACK: std::cell::RefCell<Option<EdBack>> = const { std::cell::RefCell::new(None) };
}
/// 读整窗后备位图的像素指针（仅 GPU 上屏路径用；DDB 路径返回 null）。
fn ed_back_bits() -> (*mut u8, u32, u32) {
    ED_BACK.with(|c| {
        c.borrow().as_ref().map(|x| (x.bits, x.w.max(0) as u32, x.h.max(0) as u32))
            .unwrap_or((std::ptr::null_mut(), 0, 0))
    })
}

// ── GPU 上屏验证路径（默认关，XSEE_GPU_DISP=1 才启用；失败永久回退 GDI）──────────
// Display 持有 COM 接口、非 Send/Sync；编辑窗是单线程消息循环，用 thread_local。
thread_local! {
    static ED_DISP: std::cell::RefCell<Option<crate::gpu_display::Display>> =
        const { std::cell::RefCell::new(None) };
}
/// 初判失败后拉黑，不再每帧重来（否则每帧枚举显卡+编译着色器=卡死）。WM_DESTROY 清掉。
static ED_GPU_DEAD: AtomicBool = AtomicBool::new(false);
static ED_GPU_OK: AtomicBool = AtomicBool::new(false);

/// paint() 每帧算好的主图几何，交给 ed_gpu_present 传给 shader。
/// imgr = 主图显示矩形(l,t,r,b) 窗口像素；crop = 覆盖裁剪源 uv(l,t,w,h)。
#[derive(Clone, Copy)]
struct EdGpuFrame {
    imgr: [f32; 4],
    crop: [f32; 4],
    valid: bool,
}
impl EdGpuFrame {
    const fn empty() -> Self {
        Self { imgr: [0.0; 4], crop: [0.0, 0.0, 1.0, 1.0], valid: false }
    }
}
thread_local! {
    static ED_GPU_FRAME: std::cell::RefCell<EdGpuFrame> = const { std::cell::RefCell::new(EdGpuFrame::empty()) };
}

/// GPU 单次提交能吃的 texel 总量（D3D12 结构化缓冲的 UAV 上限 2²⁷−1）。
/// 这套常驻布局每像素占 5 份（工作 3 + 基准 1 + 结果 1），所以整幅上限约 26.8MP。
const VIEW_TEXEL_LIMIT: u64 = (1u64 << 27) - 1;

/// 视口块：显存里那份基准只覆盖原图的一块。
///
/// 为什么要有它：超过 26.8MP 的图整幅上传会被 `resident()` 拒绝，画面再也不会动
/// （32MP、200MP 都属于这一类）。而屏幕只有两三百万像素——真正需要的永远只是
/// "看得见的那一块"。只传这一块，显存占用就和图片总尺寸脱钩：
/// 200MP 的图和 26MP 的图占的是同一块 4MP 的量。
///
/// 传进显存之后，`paint` 把 `src_w/src_h` 换成块的尺寸，`cover_crop` 自然按块算，
/// 于是 `crop` 归一化到块内——**shader 一行都不用改**。
#[derive(Clone, Copy, PartialEq, Eq)]
struct ViewBlock {
    /// 源区域（当前基准图的像素坐标）。
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    /// 上传到显存的尺寸。块本身不超过 4MP 时等于 w×h（原像素，1:1 不糊）；
    /// 只在"整幅都看得见"（fit / 缩小）时才等比压到这里。
    dw: u32,
    dh: u32,
}

/// 这一帧有没有模态浮层（退出询问 / 文件选择器 / 关于）。
///
/// 浮层是 GDI 画在**整窗位图**上的，坐标正好落在画布中央；而 `ed_gpu_present`
/// 会把 GPU 主图整块贴进 `imgr`，imgr 又是画布上的主图矩形——两者重叠，
/// 浮层就被主图整块盖住。后果不是"没弹"，而是「面板弹了、控件在吃点击、
/// 屏幕上却只有图」：用户点哪儿都没反应，只觉得程序死了（2026-11-26 实锤：
/// 选择器命中表=15、框 (880,393)-(1680,993)，屏幕上什么都没有）。
///
/// 有浮层时这一帧让位给 GDI：画布改由 `paint` 画进位图，present 把 imgr 置负
/// （shader 里 `px < imgr.z` 永不成立，整窗采样位图，浮层自然露出来）。
thread_local! {
    static ED_MODAL_ON: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// XSEE_GPU_DISP 严格判定 1/true/on；=0 不算开。
/// 主图已交给显存、GDI 画布不再画整图。只在 GPU 上屏成功且已有 GPU 帧时成立。
fn gpu_main_active() -> bool {
    gpu_disp_enabled()
        && ED_GPU_OK.load(Ordering::Relaxed)
        && !ED_GPU_DEAD.load(Ordering::Relaxed)
        // 设备被系统回收（TDR）之后，任何一次调用都要等 DXGI 超时；
        // 立刻当它不存在，整条编辑链回退 CPU，至少还能改图。
        && !crate::gpu_session::device_lost()
        // 模态浮层打开时画布必须由 GDI 画进位图（见 ED_MODAL_ON）：
        // 否则 present 贴的主图会把浮层整个盖掉。
        && !ED_MODAL_ON.get()
        && crate::gpu_session::current_image().is_some()
}

/// GPU 权威模式：显卡既在算、也在上屏。**必须同时要求显示层已就绪**。
///
/// 以前这里只判「base 在显存」，理由是「显示失败仍可单独回退 GDI」。那是错的：
/// GPU 权威模式下预览链不再产出 CPU 像素（返回空），显示一旦回退 GDI，主图只能
/// 取上一次的 CPU 缓冲，表现就是「拖滑杆没反应、画面停住」。所以两颗开关必须同生同死。
fn gpu_authoritative() -> bool {
    gpu_main_active()
}

/// 把当前 `g.img` 作为基准上传显存一次。解码完成、以及任何"基准图本身被改"
/// （裁剪/旋转/翻转/撤销重放）之后都要调，保证显示链采到的 base 与 g.img 一致。
fn gpu_upload_base(g: &Ed) {
    // 设备已废就不再传：一次失败的上传要等 DXGI 超时，比不走 GPU 还慢得多。
    if !gpu_disp_enabled()
        || ED_GPU_DEAD.load(Ordering::Relaxed)
        || crate::gpu_session::device_lost()
    {
        return;
    }
    // 超限图整幅传不进去（resident 会拒绝），改由 `paint` 里的
    // `ensure_view_tile` 按"看得见的那一块"上传。这里直接跳过。
    if g.iw as u64 * g.ih as u64 * 5 > VIEW_TEXEL_LIMIT {
        return;
    }
    match crate::gpu_session::set_base_from_rgba(g.img.as_raw(), g.iw, g.ih) {
        Ok(_) => gpu_log(&format!("base up {}x{}", g.iw, g.ih)),
        Err(e) => gpu_log(&format!("base up FAIL {e}")),
    }
}

/// 给超限图备一块"看得见的部分"（**四周带余量**），上传显存当基准。
/// 返回**这一帧是否换了块**——换了就说明 `current_image` 被重置成"未跑参数的原像素"，
/// 调用方得补跑一次链。
///
/// **余量是关键**：块只等于可见区时，平移一个像素就出界、必须重裁重传（实测 400~500ms
/// 一次，186MP 拖图 2fps，用户 2026-11-26 报"缩放移动都卡"）。这里让块覆盖可见区的
/// 1.6 倍，平移和几格滚轮都还在块内，一帧只做一次包含判断。
fn ensure_view_tile(g: &mut Ed, ir: &RECT, canvas: &RECT) -> bool {
    if ir.right <= ir.left || ir.bottom <= ir.top {
        return false;
    }
    let (iw, ih) = (ir.right - ir.left, ir.bottom - ir.top);
    if iw <= 0 || ih <= 0 {
        return false;
    }
    // 只按**露在画布里**的那一段算可见区。
    //
    // `ir` 是整幅图在屏幕上的矩形：放大到 1:1 时它比画布大十几倍，直接拿它当目标
    // 去 `cover_crop`，算出来永远是"整幅图 → 4MP"，等于每帧重缩一遍 186MP（几百毫秒），
    // 画面还是糊的——用户报的「放大后移动比较卡」就是这个。
    let vis = RECT {
        left: ir.left.max(canvas.left),
        top: ir.top.max(canvas.top),
        right: ir.right.min(canvas.right),
        bottom: ir.bottom.min(canvas.bottom),
    };
    if vis.right <= vis.left || vis.bottom <= vis.top {
        return false;
    }
    // **不能直接 `cover_crop(g.iw, g.ih, &vis)`**：那个函数的 dw/dh 被当成"源像素数"，
    // 而 vis 是屏幕像素——放大 2 倍时会算出两倍大的源区域。必须先按 `ir` 求出整幅的
    // cover 映射，再把可见段按比例折进源坐标（与 paint 里贴图那一段完全同口径）。
    let (sx_all, sy_all, sw_all, sh_all) = cover_crop(g.iw, g.ih, ir);
    if sw_all <= 0 || sh_all <= 0 {
        return false;
    }
    let fxs = sw_all as f64 / iw as f64;
    let fys = sh_all as f64 / ih as f64;
    // 可见段在**原图坐标**里的矩形（未钳）。
    let vx = sx_all as f64 + (vis.left - ir.left) as f64 * fxs;
    let vy = sy_all as f64 + (vis.top - ir.top) as f64 * fys;
    let vw = (vis.right - vis.left) as f64 * fxs;
    let vh = (vis.bottom - vis.top) as f64 * fys;
    // 现有块若已经把可见段整个包住，就什么都不做——这是平移/缩放能跟手的前提。
    //
    // **但降采样过的块不能直接算命中**：fit 视图的块是「整幅 → 8MP 缩略」，
    // 从 fit 一路滚轮放大到 1:1 时，可见段越来越小、反而被这块缩略图完全包住，
    // 只判包含会让块永远停在缩略级——屏幕上一直糊，参数链也按缩略半径算
    // （纹理/锐化被 scale_spatial_ops 削掉）。所以：可见段按原像素装得进预算时，
    // 缩略块必须重裁成原像素块（2026-11-26 审计）。
    const VIEW_MAX_PIX: u64 = 8_000_000;
    let want_full = vw * vh <= VIEW_MAX_PIX as f64;
    if let Some(b) = g.view {
        let (bx, by, bw, bh) = (b.x as f64, b.y as f64, b.w as f64, b.h as f64);
        const MARGIN: f64 = 2.0; // 舍入容差
        let covered = vx >= bx - MARGIN
            && vy >= by - MARGIN
            && vx + vw <= bx + bw + MARGIN
            && vy + vh <= by + bh + MARGIN;
        if covered && !(want_full && b.dw < b.w) {
            return false;
        }
    }
    // 目标块：可见段的 1.6 倍，以可见段中心为中心，再钳回图内。
    //
    // 余量只在**不超预算**时才给：1:1 时可见段 1.9MP，1.6 倍 = 4.8MP，装得下，
    // 平移几十像素都不用重裁；缩小视图下可见段本身就有 20MP+，再乘 2.56 会把
    // 裁切源撑到 60MP（248MB 拷贝），反而更慢 —— 那种情况老老实实 1.0。
    const GROW: f64 = 1.6;
    let grow = if (vw * vh).max(1.0) * GROW * GROW <= VIEW_MAX_PIX as f64 {
        GROW
    } else {
        1.0
    };
    let cx = vx + vw / 2.0;
    let cy = vy + vh / 2.0;
    let bw = (vw * grow).min(g.iw as f64);
    let bh = (vh * grow).min(g.ih as f64);
    let bx = (cx - bw / 2.0).round().max(0.0).min(g.iw as f64 - bw);
    let by = (cy - bh / 2.0).round().max(0.0).min(g.ih as f64 - bh);
    let (sw, sh) = (bw.round().max(1.0) as u32, bh.round().max(1.0) as u32);
    let (bx, by) = (bx.round() as u32, by.round() as u32);
    // 预算 8MP：够 1:1 带着余量仍不缩（此时块像素=原图像素，半径语义正确）；
    // 缩小视图才被迫缩，缩了比例交给 `spatial_scale` 处理。
    let cap = VIEW_MAX_PIX;
    let (dw, dh) = {
        let n = sw as u64 * sh as u64;
        if n <= cap {
            (sw, sh)
        } else {
            let s = (cap as f64 / n as f64).sqrt();
            (
                ((sw as f64 * s).round() as u32).max(1),
                ((sh as f64 * s).round() as u32).max(1),
            )
        }
    };
    let vb = ViewBlock { x: bx, y: by, w: sw, h: sh, dw, dh };
    if g.view == Some(vb) {
        return false;
    }
    upload_view_tile(g, vb)
}

/// 视口块换过之后补跑一次参数链。
///
/// `set_base_from_rgba` 把 current_image 重置成"新块的原像素"，四页参数的烘焙全丢。
/// 不补跑，平移时画面会掉回原图（用户会看到"参数突然没了"），松手才回来。
/// 块本身 ≤4MP，一次链十几毫秒，只在平移/缩放真正换块的那几帧付。
fn rerun_tile_chain(g: &Ed) {
    let (txt, any) = render_all_arp_text(&g.pane_vals, &g.pane_curves, &g.pane_card_on);
    if !any {
        // 没有参数：基准就是结果，`set_base_from_rgba` 已经把 current_image 设成它。
        return;
    }
    let arp = crate::art_stages::Arp::parse(&txt);
    let mut ops = crate::art_stages::try_gpu_ops(&arp);
    // 块可能是降采样缩略（fit 视图），按「上传尺寸/源块尺寸」缩空间算子半径。
    let s = g
        .view
        .map(|vb| vb.dw as f32 / vb.w.max(1) as f32)
        .unwrap_or(1.0);
    scale_spatial_ops(&mut ops, s);
    let t = std::time::Instant::now();
    match crate::gpu_session::run_gpu(&ops) {
        Ok(_) => {
            let ms = t.elapsed().as_millis();
            if ms >= 60 {
                gpu_log(&format!("tile rerun ops={} {ms}ms", ops.len()));
            }
        }
        Err(e) => gpu_log(&format!("tile rerun FAIL {e}")),
    }
}

/// 把 `vb` 那一块从当前基准裁出来、按目标尺寸上传显存，成功才记进 `g.view`。
///
/// 松手提交也会调它：超限图的基准在提交那一刻可能刚变（改过参数/撤销），
/// 沿用旧块就会把旧内容当成新结果。
fn upload_view_tile(g: &mut Ed, vb: ViewBlock) -> bool {
    let src = g.img.as_ref();
    if vb.x + vb.w > src.width() || vb.y + vb.h > src.height() {
        return false; // 几何还没稳定，这一帧先不换块
    }
    let whole = vb.x == 0 && vb.y == 0 && vb.w == src.width() && vb.h == src.height();
    let same = (vb.dw, vb.dh) == (vb.w, vb.h);
    // 块不超过 4MP 时只裁不缩：1:1 及放大时逐像素就是原像素，画质不打折。
    // 整幅都要（fit / 缩小到全览）时**直接对整幅采样**，绝不先 `crop_imm().to_image()`
    // ——那是先拷一份 186MP（745MB、几百毫秒）再缩到 4MP，纯浪费。
    let r = if same && whole {
        crate::gpu_session::set_base_from_rgba(src.as_raw(), vb.dw, vb.dh).map(|_| ())
    } else if whole {
        let t = image::imageops::resize(src, vb.dw, vb.dh, image::imageops::FilterType::Triangle);
        crate::gpu_session::set_base_from_rgba(t.as_raw(), vb.dw, vb.dh).map(|_| ())
    } else {
        let sub = image::imageops::crop_imm(src, vb.x, vb.y, vb.w, vb.h).to_image();
        let t = if same {
            sub
        } else {
            image::imageops::resize(&sub, vb.dw, vb.dh, image::imageops::FilterType::Triangle)
        };
        crate::gpu_session::set_base_from_rgba(t.as_raw(), vb.dw, vb.dh).map(|_| ())
    };
    match r {
        Ok(_) => {
            gpu_log(&format!(
                "view tile {}x{}@({},{}) -> {}x{}",
                vb.w, vb.h, vb.x, vb.y, vb.dw, vb.dh
            ));
            g.view = Some(vb);
            true
        }
        Err(e) => {
            gpu_log(&format!("view tile FAIL {e}"));
            false
        }
    }
}

/// 保证显存里的基准就是 `base` 这一张（尺寸不符就先上传）。
///
/// GPU 权威模式下 `run_gpu` 吃的是显存里那份 `current_image`，不是调用方传入的
/// 图。拖动预览走降采样底图、松手提交走全幅，两条路会在两个尺寸之间来回切：
/// 不切换基准的话，预览会拿全幅基准跑（降采样等于没做，一次 867ms），提交又会
/// 拿预览的 4MP 基准出图（成片画质塌掉）。同尺寸同指针时 `set_base_from_rgba`
/// 自身会去重，这里多判一次只是省掉一次加锁。
fn ensure_gpu_base(base: &RgbaImage) -> bool {
    let (w, h) = (base.width(), base.height());
    if crate::gpu_session::current_image()
        .map(|i| i.w == w && i.h == h)
        .unwrap_or(false)
    {
        return true;
    }
    match crate::gpu_session::set_base_from_rgba(base.as_raw(), w, h) {
        Ok(_) => {
            gpu_log(&format!("base up {w}x{h}"));
            true
        }
        Err(e) => {
            gpu_log(&format!("base up {w}x{h} FAIL {e}"));
            false
        }
    }
}

/// GPU 权威编辑+显示：**默认开启**。设 `XSEE_GPU_DISP=0/false/off` 才退回旧的
/// CPU 路径（诊断/排障用）。
///
/// 以前这里是「必须设 =1 才开」，结果是：不设环境变量就整条链走 CPU 老路径，
/// 拖动调参时 CPU 满载转整幅 BGRA + readback，而 GPU 完全空闲——正是
/// 「编辑时 CPU 涨、GPU 不动」的直接原因。产品路径不该靠环境变量才生效。
fn gpu_disp_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("XSEE_GPU_DISP")
            .map(|v| {
                let v = v.trim().to_ascii_lowercase();
                !(v == "0" || v == "false" || v == "off" || v == "no")
            })
            .unwrap_or(true)
    })
}

/// GUI 无控制台：唯一能确认"GPU 是否真上屏"的手段（不截图）。
fn gpu_log(msg: &str) {
    use std::io::Write;
    use std::sync::OnceLock;
    // 时间戳：日志原本没有时刻，几十条 `base up` 连在一起，根本分不清是
    // 「一次拖动刷了十行」还是「十分钟里调了十次」。TDR 排查全靠这个间隔。
    static T0: OnceLock<std::time::Instant> = OnceLock::new();
    let ms = T0.get_or_init(std::time::Instant::now).elapsed().as_millis();
    let line = format!("[{ms:>8}ms] {msg}\n");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true)
        .open("dbg_gpu_disp.log")
    {
        let _ = f.write_all(line.as_bytes());
    }
}

/// 懒建/尺寸变化就 resize。返回当前 Display 是否已就绪。
unsafe fn ed_gpu_ensure(hwnd: HWND, w: u32, h: u32) -> bool {
    if !gpu_disp_enabled() || ED_GPU_DEAD.load(Ordering::Relaxed) || w == 0 || h == 0 {
        return false;
    }
    // 基准还没上传显存（加载中/加载失败）时不建 DComp 层，否则空白 swap chain
    // 会盖住 GDI 那张加载提示，看着像黑屏。等 base 到位下一帧再切 GPU 显示。
    //
    // 这里**必须直接判 current_image**，不能走 `gpu_authoritative()`：后者要求
    // `ED_GPU_OK`，而 `ED_GPU_OK` 恰恰是本函数成功后才置位的——用它会形成
    // 自我循环，显示层永远建不起来（日志里只有 base up、没有 init ok）。
    if crate::gpu_session::current_image().is_none() {
        return false;
    }
    let ok = ED_DISP.with(|c| {
        let mut d = c.borrow_mut();
        if d.is_none() {
            match crate::gpu_display::Display::new(hwnd, w, h) {
                Ok(x) => {
                    gpu_log(&format!("init ok {w}x{h}"));
                    *d = Some(x);
                }
                Err(e) => {
                    gpu_log(&format!("init FAIL {e}"));
                    ED_GPU_DEAD.store(true, Ordering::Relaxed);
                    return false;
                }
            }
        }
        if let Some(x) = d.as_mut() {
            if x.size() != (w, h) {
                if let Err(e) = x.resize(w, h) {
                    gpu_log(&format!("resize FAIL {e}"));
                    ED_GPU_DEAD.store(true, Ordering::Relaxed);
                    return false;
                }
            }
        }
        true
    });
    if ok {
        ED_GPU_OK.store(true, Ordering::Relaxed);
    }
    ok
}

/// 把整窗离屏位图的像素上传显存并 Present。失败拉黑、撤层、回退 GDI。
unsafe fn ed_gpu_present() -> bool {
    if !ED_GPU_OK.load(Ordering::Relaxed)
        || ED_GPU_DEAD.load(Ordering::Relaxed)
        || crate::gpu_session::device_lost()
    {
        return false;
    }
    // 模态浮层要用原生 EDIT 打字（另存为面板的路径栏 / 文件名框），
    // 而 DComp 合成层正好压在子窗口上面：面板本体看得见（它画在整窗位图里），
    // 输入框却看不见、也打不进字。这一帧把合成层收起、退回纯 GDI BitBlt，
    // 输入框才露得出来（症状原文：「无法输入文件名，上面也没显示完整路径」）。
    if ED_MODAL_ON.get() {
        ED_DISP.with(|c| {
            if let Some(x) = c.borrow_mut().as_mut() {
                x.set_visible(false);
            }
        });
        return false;
    }
    // 浮层收掉之后把合成层放回去（内部比对状态，幂等）。
    ED_DISP.with(|c| {
        if let Some(x) = c.borrow_mut().as_mut() {
            x.set_visible(true);
        }
    });
    let (bits, w, h) = ed_back_bits();
    if bits.is_null() || w == 0 || h == 0 {
        return false;
    }
    let bytes = w as usize * h as usize * 4;
    let px = std::slice::from_raw_parts(bits, bytes);
    // 主图几何：paint 没算出有效矩形（无图/加载中/错误）就不走 GPU 合成，回退 GDI。
    // 模态浮层：imgr 置负，shader 里 `px < imgr.z` 永不成立，整窗采样 GDI 位图。
    // 这一帧 paint 已经因为 ED_MODAL_ON 把画布画进了位图，所以图还在，
    // 只是浮层终于能露在它上面——而不是被主图整块盖掉。
    let modal = ED_MODAL_ON.get();
    let (imgr, crop) = if modal {
        ([-1.0, -1.0, -1.0, -1.0], [0.0, 0.0, 1.0, 1.0])
    } else {
        ED_GPU_FRAME.with(|f| {
            let f = f.borrow();
            if f.valid { (f.imgr, f.crop) } else { ([0.0, 0.0, 0.0, 0.0], [0.0, 0.0, 1.0, 1.0]) }
        })
    };
    let frame_valid = modal || ED_GPU_FRAME.with(|f| f.borrow().valid);
    if !frame_valid {
        return false;
    }
    // 主图直接取编辑链常驻的显存结果；编辑/保存途中只在 GPU 上接力，CPU 不碰整图。
    let Some(main) = crate::gpu_session::current_image() else {
        return false;
    };
    // 一次性自检：第一次 present 把几何与主图尺寸打进日志。黑屏时靠这几个数就能
    // 分清是没进 present、还是 imgr 无效、还是主图尺寸对不上。
    {
        static LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !LOGGED.swap(true, Ordering::Relaxed) {
            gpu_log(&format!(
                "present imgr={:?} crop={:?} main={}x{} ready={} win={}x{}",
                imgr, crop, main.w, main.h, main.ready, w, h
            ));
        }
    }
    let r = ED_DISP.with(|c| {
        let mut d = c.borrow_mut();
        match d.as_mut() {
            Some(x) => x
                .set_image(px, w, h)
                .and_then(|_| x.set_main_gpu(main))
                .and_then(|_| x.present(imgr, crop)),
            None => Err("no display".into()),
        }
    });
    match r {
        Ok(()) => true,
        Err(e) => {
            gpu_log(&format!("present FAIL {e}"));
            ED_GPU_DEAD.store(true, Ordering::Relaxed);
            ED_GPU_OK.store(false, Ordering::Relaxed);
            ed_gpu_release();
            false
        }
    }
}

/// 撤掉 DComp visual + 放掉 Display。必须在 present 失败与 WM_DESTROY 都调用，
/// 否则最后一帧合成层会盖住 GDI。
unsafe fn ed_gpu_release() {
    ED_DISP.with(|c| *c.borrow_mut() = None);
    ED_GPU_OK.store(false, Ordering::Relaxed);
}

/// 放掉整窗离屏位图（DDB 或 DIB Section）。关窗时必须调：它挂在主线程的
/// thread_local 上，主线程随主窗口一直活着，不清就一直占着一张整窗位图。
unsafe fn ed_back_release() {
    ED_BACK.with(|c| {
        if let Some(old) = c.borrow_mut().take() {
            let _ = DeleteObject(HGDIOBJ(old.bmp.0));
        }
    });
}

/// 返回 (位图, 是否新面)。新面内容为空，调用方必须整窗重画。
unsafe fn ed_back_bmp(hdc: HDC, w: i32, h: i32) -> (HBITMAP, bool) {
    let w = w.max(1);
    let h = h.max(1);
    let same = ED_BACK.with(|c| {
        c.borrow()
            .as_ref()
            .filter(|x| x.w == w && x.h == h && x.bits.is_null() == !gpu_disp_enabled())
            .map(|x| x.bmp)
    });
    if let Some(b) = same {
        return (b, false);
    }
    ED_BACK.with(|c| {
        if let Some(old) = c.borrow_mut().take() {
            let _ = DeleteObject(HGDIOBJ(old.bmp.0));
        }
    });
    // 默认仍用 DDB（与改造前逐像素一致）；只有开了 GPU 上屏验证才用 DIB Section，
    // 让像素落在 bits 上可直接上传显存。GDI 往视频内存 DDB 与系统内存 DIB 做
    // HALFTONE 缩放结果有细微差别，所以两条路严格分开。
    let (bmp, bits) = if gpu_disp_enabled() {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down，行 0 在上
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        let b = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut ptr, None, 0)
            .unwrap_or_else(|_| CreateCompatibleBitmap(hdc, w, h));
        let bits = if ptr.is_null() { std::ptr::null_mut() } else { ptr as *mut u8 };
        (b, bits)
    } else {
        (CreateCompatibleBitmap(hdc, w, h), std::ptr::null_mut())
    };
    ED_BACK.with(|c| *c.borrow_mut() = Some(EdBack { bmp, bits, w, h }));
    (bmp, true)
}

unsafe fn paint(hdc: HDC, hwnd: HWND, dirty: RECT) {
    // 空白区贴图按整屏铺，窗口只取景。
    crate::glass::set_origin(hwnd);
    let mut g = ed().lock().unwrap();
    // 命中表按帧重收。整窗帧全清；局部帧（拖图只刷画布）只清与脏区相交的控件，
    // 其余面板这一帧没重画、矩形也没变，命中必须留着——全清会让顶栏/底坞/右栏点不动。
    let rc0 = client(hwnd);
    // 与 WM_PAINT 的 full 判定同口径：脏区覆盖整窗就是整窗帧。
    let is_full = dirty.left <= rc0.left
        && dirty.top <= rc0.top
        && dirty.right >= rc0.right
        && dirty.bottom >= rc0.bottom;
    if is_full {
        g.ui.clear();
        g.dlg_ui.clear();
        g.pane_ui.clear();
        g.hover_zoom.clear_tip();
    } else {
        g.ui.controls.retain(|c| !rect_cross(&c.rect, &dirty));
        g.dlg_ui.controls.retain(|c| !rect_cross(&c.rect, &dirty));
        g.pane_ui.controls.retain(|c| !rect_cross(&c.rect, &dirty));
    }
    let rc = rc0;
    let th = g.th.clone();
    let l = lay(rc, &g);
    // 气泡不许越出去的那一块：整扇客户区。图标放大那一接口要用（见 xsee_host::iconzoom）。
    let room = l.client;
    // 探针钉住的那一枚：进度直接顶到放大到底那一档，不等动画帧（没钉就一次都不做）。
    if g.zoom_pin != crate::iconzoom::NONE {
        let kk = g.zoom_pin;
        g.hover_zoom.pin(kk);
    }
    // 字体先取一份：`hook` 要 `&mut g.hover_zoom`，同一句里再读 `g.font` 就成了
    // "同一对象又借读又借写"。
    let gfont = g.font;
    let s = th.skin;
    let k = g.scale;
    // 原生输入框那一记 `WM_CTLCOLOREDIT` 会同步回调，不能回这里抢锁：
    // 每帧先把这一档配色记进原子缓存，重入时只读那份。
    crate::ui::field::remember(&s);
    // 玻璃版配色按稿子钉死（glass::pal），不从皮肤推——和主窗四块浮片同一张脸。
    let gp = crate::glass::pal(&s);
    // 地面和主窗同一个口径（`glass::bg_ground`：按皮肤 `sf.bg` 走图片 / 纯色 / 渐变）；
    // 铺不出来（图片缺文件）时退回墙色，两扇窗不会一个有底纹一个纯色。
    if crate::glass::blank_on() {
        // 第 6 色：编辑窗空白统一读 `sf.blank`（配了才铺，没配保持原来的地面）。
        crate::glass::blank(hdc, &rc, &s, gp.wall);
    } else if !crate::glass::bg_ground(hdc, &rc, &s) {
        fill(hdc, &rc, gp.wall);
    }

    // 画布挪到栏子画完之后（见下面「菜单弹层」之前那一段）：图必须压在顶条/左栏/底坞
    // 的落影之上，否则上栏那道影子会把图片上沿蒙暗一截。图仍裁在画布净区里，栏子本体
    // 不会被盖住。

    // 标题栏：取色和主窗口 `paint_title` 同一处——常态字色读顶条那支笔 `bar(B_TOP)`、
    // 悬停底色问全局那一档 `state_bg(Hover)`（皮肤给了 `hov_bg` 就用它，没给才掺
    // `hover_mix`），不在这里把比例写死成 0.22。
    let mut st = theme::Strip::top(&th);
    st.bar = gp.pane;
    st.edge = gp.edge;
    st.fg = s.acc;
    st.dim = s.bar(theme::B_TOP);
    st.ink = gp.ink;
    st.hot = s.state_bg(StateRole::Hover, gp.pane);
    st.hov = st.hot;
    st.ring = gp.edge;
    st.tag = theme::TAG_PLAIN;
    st.ruler = false;
    let g0 = &l.title;
    // 这一栏是浮胶囊还是通栏一条，不由这扇窗说了算：`glass::bar_body` 读皮肤里
    // `L.top.float` 定档，和主界面同一个出口（他 2026-11-06 定：栏的形式是一套系统）。
    crate::glass::bar_body(hdc, g0, &s, &th.layout.top, k, crate::glass::Sides::BOTTOM);
    if st.ruler {
        // 制图台：左下压一道短尺，和主窗口标题栏同一个记号
        fill(
            hdc,
            &RECT {
                left: g0.left + (8.0 * k) as i32,
                top: g0.bottom - 3,
                right: g0.left + (72.0 * k) as i32,
                bottom: g0.bottom - 1,
            },
            st.dim,
        );
    }
    // 左上角字标（Xsee）：和主窗、查看窗同一支 `glass::brand`，起笔内衬与字号同源，
    // 一整段（含右侧组间分隔线）让给它，标题与读数从它右边起排。
    let u = (((g0.bottom - g0.top) as f64) / (44.0 * k)).clamp(0.75, 1.8);
    let pad_l =
        th.layout
            .slots
            .top
            .pad(crate::ui::layout::Pad::L, k, (12.0 * u * k).round() as i32);
    let brand_all = crate::glass::brand_wave(hdc, &th, *g0, pad_l, g.brand_t, g.brand_live);
    g.brand_rect = brand_all.1;
    let brand_all = brand_all.0;
    // 右上角三枚窗钮：和主窗一样直接坐在顶条本体上（关闭栏已并进上栏，不再另铺胶囊）。
    // 格子/内衬/缝取 `L.slots.top.item.cap.*`，字形、悬停配色、放大与气泡照主窗那一套。
    g.title_ui.clear();
    let cap_slot = th.layout.slots.top.item("cap");
    let side = cap_slot
        .and_then(|i| i.cell)
        .map(|v| (v * k).round() as i32)
        .unwrap_or_else(|| Tokens::new(k).item_side());
    let cpad = cap_slot
        .and_then(|i| i.pad)
        .map(|v| (v * k).round() as i32)
        .unwrap_or((6.0 * k).round() as i32);
    let cgap = cap_slot
        .and_then(|i| i.gap)
        .map(|v| (v * k).round() as i32)
        .unwrap_or(0);
    let cap_h = cap_slot
        .and_then(|i| i.h)
        .map(|v| (v * k).round() as i32)
        .unwrap_or(side);
    let cby = l.cap.top + (l.cap.bottom - l.cap.top - cap_h) / 2;
    let gsz = Tokens::new(k).icon_fit(side.min(cap_h));
    let mut bx = l.cap.left + cpad;
    for (id, wlab) in [(T_MIN, "最小化"), (T_MAX, "最大化"), (T_CLOSE, "关闭")] {
        let r = RECT {
            left: bx,
            top: cby,
            right: bx + side,
            bottom: cby + cap_h,
        };
        g.title_ui.add_front(
            id,
            crate::ui::control::Role::IconButton,
            crate::ui::control::Variant::Ghost,
            r,
            crate::ui::control::State::default(),
        );
        let pt = g.pt;
        let hot = hot_at(&mut g.title_ui, id, pt)
            || g.zoom_pin == crate::iconzoom::key(crate::iconzoom::GRP_TITLE, id as u64);
        // 常态取主墨黑档、悬停取主题色本体，和主窗窗钮同一支 `icon_ink`；不垫底块。
        let ink = icon_ink(
            &s,
            crate::ui::control::State {
                hover: hot,
                ..Default::default()
            }
            .fill(),
            gp.pane,
        );
        let (gx, gy, gw, gh) = crate::iconzoom::hook(
            &mut g.hover_zoom,
            hdc,
            &s,
            crate::iconzoom::GRP_TITLE,
            id as u64,
            (
                (r.left + r.right - gsz) / 2,
                (r.top + r.bottom - gsz) / 2,
                gsz,
            ),
            wlab,
            gfont,
            k,
            crate::iconzoom::Side::Below,
            &room,
            hot,
        );
        g.hover_zoom.hit_box(
            crate::iconzoom::key(crate::iconzoom::GRP_TITLE, id as u64),
            r,
        );
        wbtn_glyph(hdc, id, gx + gw / 2, gy + gh / 2, gw.min(gh), ink);
        bx = r.right
            + if cap_slot.and_then(|i| i.gap).is_some() {
                cgap
            } else {
                (2.0 * k).round() as i32
            };
    }
    let name = if g.path.as_os_str().is_empty() {
        String::new()
    } else {
        format!(" — {}", stem(&g.path))
    };
    let shown = format!("{TITLE}{name}{}", if g.dirty { " *" } else { "" });
    // 尺寸与缩放从底坞搬到这一条的右端（他 2026-11-03 点的）。胶囊宽按内容量：字 +
    // 读数那一段的固定档——数字位数每缩放一次都在变，那一档不给固定值整条会左右跳。
    let zm = zoom_at(&g, l.canvas) * 100.0;
    let dim = format!("{} × {}  ·  {zm:.0}%", g.iw, g.ih);
    let tx0 = g0.left + pad_l + brand_all + (6.0 * k).round() as i32;
    let padx_r = (10.0 * k).round() as i32;
    let gap = (18.0 * k).round() as i32;
    let dim_allow = (180.0 * k).round() as i32;
    g.pill_w = pad_l
        + brand_all
        + (6.0 * k).round() as i32
        + text_w(hdc, &shown, g.font)
        + gap
        + dim_allow
        + padx_r;
    // 右端读数让开右上角那三枚窗钮：顶条的面铺到窗钮右缘，读数若还按条右缘排就会被压住。
    let dr_right = ((g0.right - padx_r).min(l.cap.left - (6.0 * k).round() as i32)).max(tx0);
    // 文件信息与缩放读数作为一组摆在上栏正中（图标之后、窗钮之前的净区里取中）。
    // 先按实际字宽量这一组，再整体居中；放不下时退回左起排，名称照旧省略号裁。
    let name_w = text_w(hdc, &shown, g.font);
    let dim_w = text_w(hdc, &dim, g.font_num);
    let span = name_w + dim_w + gap;
    let room_l = tx0;
    let room_r = dr_right;
    let room_w = (room_r - room_l).max(1);
    let (nr, dr) = if span <= room_w {
        let left = room_l + (room_w - span) / 2;
        (
            RECT {
                left,
                top: g0.top,
                right: left + name_w,
                bottom: g0.bottom,
            },
            RECT {
                left: left + name_w + gap,
                top: g0.top,
                right: left + name_w + gap + dim_w,
                bottom: g0.bottom,
            },
        )
    } else {
        let dr = RECT {
            left: (room_r - dim_w).max(room_l),
            top: g0.top,
            right: room_r,
            bottom: g0.bottom,
        };
        (
            RECT {
                left: room_l,
                top: g0.top,
                right: (dr.left - gap).max(room_l),
                bottom: g0.bottom,
            },
            dr,
        )
    };
    txt(
        hdc,
        &nr,
        &shown,
        st.ink,
        g.font,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
    );
    txt(
        hdc,
        &dr,
        &dim,
        st.dim,
        g.font_num,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER,
    );

    // 编辑窗的左栏已取消（2026-11-23）：八枚菜单里重复的在下栏/右键已有，
    // 帮助/效果两枚按用户要求不要；画布左边直接铺到窗口内缘。

    // 底部浮坞：所有工具都在这一条上。逐项照主窗口 paint_bar 的口径——一枚按内容宽
    // 居中的胶囊、图标常显、组界一道发丝线、右端带读数。标签不再整条摊开：指哪枚
    // 那枚放大、名字浮在头顶（全软件图标共用 xsee_host::iconzoom 那一接口）。
    let font = g.bar_font;
    // 底坞内衬走主窗同一枚槽（`L.slots.bottom.pad_l`），没写槽的老皮肤退回原来那组数。
    let dpad = th
        .layout
        .slots
        .bottom
        .pad_l
        .map(|v| (v * k).round() as i32)
        .unwrap_or((8.0 * k).round() as i32);
    // 钮高、圆角与主窗左栏/底坞同一个数（固定 38 / `Tokens::radius`）。
    let bh = Tokens::new(k).item_side();
    let bp = (11.0 * k).round() as i32;
    let disz = Tokens::new(k).icon_fit(bh);
    // 底坞按钮图标之间的缝：基准 4 设计像素，再叠 `g.icon` 超过 18 的那一截。
    let dgp = Tokens::new(k).icon_gap(4.0).max(1);
    let sepm = (5.0 * k).round() as i32;
    let sepw = (1.0 * k).round().max(1.0) as i32 + sepm * 2;
    let car = (12.0 * k).round() as i32;
    let caret_id = |t: &Tb| t.id == M_ROT90 || t.id == M_FLIPH;
    let wicon = |t: &Tb| (bp * 2 + disz + if caret_id(t) { car } else { 0 }).max(bh);
    let items_w = {
        let mut acc = 0i32;
        let mut nbtn = 0i32;
        for t in TOOLS.iter() {
            if t.icon == 99 {
                acc += sepw;
                continue;
            }
            acc += wicon(t);
            nbtn += 1;
        }
        acc + (nbtn - 1).max(0) * dgp
    };
    // 下栏不再带状态文字：以前右端那一句提示要参与胶囊宽的量算，一有字整条就变长
    // （裁剪、保存、撤销、滚动都会冒一句）。宽度只由工具按钮决定，下栏长短恒定。
    let room_w = (l.client.right - l.client.left - Tokens::new(k).space(Space::Md) * 2)
        .max((240.0 * k) as i32);
    let total = (dpad * 2 + items_w).min(room_w);
    // 底坞长度与主窗同一条来源：直接用 `zone_rects` 算出来的 `dock`（皮肤给了
    // `L.bottom.w` 就通栏，没给才按内容宽居中，`slots.bottom` 覆盖也一并在里面）。
    // 不能在绘制阶段另按 `float()` 再收一次宽度，否则玻璃档下编辑窗会比主窗短一截。
    let bar_r = l.bar;
    crate::glass::bar_body(
        hdc,
        &bar_r,
        &s,
        &th.layout.bottom,
        k,
        crate::glass::Sides::TOP,
    );
    g.dock_w = total;
    g.tb_ui.clear();
    let tk = Tokens::new(k);
    let dpal = crate::glass::pal(&s);
    let dpane = dpal.pane;
    let sep_line = dpal.tint(dpane, 0.14);
    // 悬停/激活的底色：图标悬停不再垫底块，只保留激活那一档实底。
    let on_spec = crate::ui::paint_gdi::resolve(
        crate::ui::control::Role::DockItem,
        crate::ui::control::Variant::Plain,
        &crate::ui::control::State {
            selected: true,
            ..crate::ui::control::State::default()
        },
        &s,
        &tk,
        bh,
        dpane,
    );
    let on_bg = on_spec.bg.unwrap_or(dpane);
    let rad = Tokens::new(k).radius(bh);
    let nby = bar_r.top + (bar_r.bottom - bar_r.top - bh) / 2;
    // 参数功能（非模态那九种）开着时，底坞这一条就地换成参数控件；否则照常画功能键。
    // 两条共用上面 `bar_body` 铺好的同一片玻璃——图在它上面那块净区，一点不盖。
    let dock_param = g.dlg.as_ref().is_some_and(|d| d.kind.docked());
    if dock_param {
        // 切换动画：内容随 bar_swap 从条下缘 12px 处滑入（同 HTML 的 translateY(12px)），
        // 条本体不动、只内容动。位移小 + 曲线前快后稳，切换干脆不拖。
        let dy = ((1.0 - ease_css(g.bar_swap)) * (12.0 * k)).round() as i32;
        let anim_r = RECT {
            left: bar_r.left,
            top: bar_r.top + dy,
            right: bar_r.right,
            bottom: bar_r.bottom + dy,
        };
        let dc = SaveDC(hdc);
        let _ = IntersectClipRect(hdc, bar_r.left, bar_r.top, bar_r.right, bar_r.bottom);
        paint_dock_param(hdc, &mut g, &l, s, &th, k, anim_r);
        let _ = RestoreDC(hdc, dc);
    } else {
    // 图标组在栏内水平居中：起点 = 栏左缘 + (栏宽 - 内容总宽)/2。
    // 内容宽胶囊（浮起档）本身就是量出来的，取中会退回到它的左内衬。
    let start_max = (bar_r.right - dpad - items_w).max(bar_r.left + dpad);
    let mut tx = (bar_r.left + ((bar_r.right - bar_r.left - items_w) / 2))
        .min(start_max)
        .max(bar_r.left + dpad);
    for t in TOOLS.iter() {
        if t.icon == 99 {
            let y0 = bar_r.top + (4.0 * k) as i32;
            let y1 = bar_r.bottom - (4.0 * k) as i32;
            vline(hdc, tx + sepm, y0, y1, sep_line);
            tx += sepw;
            continue;
        }
        let w = wicon(t);
        let r = RECT {
            left: tx,
            top: nby,
            right: tx + w,
            bottom: nby + bh,
        };
        g.tb_ui.add_front(
            t.id,
            crate::ui::control::Role::Button,
            crate::ui::control::Variant::Plain,
            r,
            crate::ui::control::State::default(),
        );
        let pt = g.pt;
        let hot = hot_at(&mut g.tb_ui, t.id, pt)
            || g.zoom_pin == crate::iconzoom::key(crate::iconzoom::GRP_ETOOL, t.id as u64);
        let on = t.id == M_CROP && g.crop_mode;
        if on {
            let keep = round_clip(hdc, &r, rad);
            fill(hdc, &r, on_bg);
            unround(hdc, keep);
        }
        // 文字仍按原档；图标走三态入口：常态黑档、悬停主题色、激活按那块实底取白档。
        let ink = if hot {
            s.acc
        } else if on {
            on_spec.text
        } else {
            s.bar(theme::B_BOTTOM)
        };
        let bgc = if on { on_bg } else { dpane };
        let iic = icon_ink(
            &s,
            crate::ui::control::State {
                hover: hot,
                selected: on,
                ..Default::default()
            }
            .fill(),
            bgc,
        );
        // 放大 + 头顶那枚名字气泡全部交给 iconzoom：这里只报静止方块在哪、这一枚叫
        // 什么、压没压着，接口回这一帧该用的方块。
        let (gx, gy, gw, gh) = crate::iconzoom::hook(
            &mut g.hover_zoom,
            hdc,
            &s,
            crate::iconzoom::GRP_ETOOL,
            t.id as u64,
            (r.left + bp, (r.top + r.bottom - disz) / 2, disz),
            t.label,
            font,
            k,
            crate::iconzoom::Side::Above,
            &room,
            hot,
        );
        // 命中按整枚钮：图标只占当中那一格，压在字标签那侧的空白也算指着它。
        g.hover_zoom.hit_box(
            crate::iconzoom::key(crate::iconzoom::GRP_ETOOL, t.id as u64),
            r,
        );
        icon_box(hdc, t.icon, gx, gy, gw, gh, bgc, iic);
        if caret_id(t) {
            let cr = RECT {
                left: r.left + bp + disz,
                top: r.top,
                right: r.right - (2.0 * k) as i32,
                bottom: r.bottom,
            };
            txt(
                hdc,
                &cr,
                "▾",
                theme::mix(bgc, ink, 0.5),
                g.font_sm,
                DT_CENTER | DT_SINGLELINE | DT_VCENTER,
            );
        }
        tx = r.right + dgp;
    }
    } // end else: 功能键那一态
    // 画布最后画（弹层之前）：图压在顶条/左栏/底坞的落影之上，上栏那道影子不会再把
    // 图片上沿蒙暗。图与裁切框仍裁在画布净区里，三块栏子的本体一点都不会被盖住；
    // 菜单弹层、对话框、气泡在它之后，仍压在最上面。
    let dc = SaveDC(hdc);
    let _ = IntersectClipRect(
        hdc,
        l.canvas.left,
        l.canvas.top,
        l.canvas.right,
        l.canvas.bottom,
    );
    // 首图还在后台解码：若有快速帧（半尺寸真解码）就让它贴屏占位，画布不留空；
    // 只有连快速帧都没有时才留空等完整帧。快速帧阶段 loading 仍为 true（不可编辑）。
    if g.loading && g.prev_bgra.is_empty() {
        let _ = RestoreDC(hdc, dc);
        return;
    }
    // 解码失败才显示错误，避免纯空白让人困惑。
    if let Some(e) = g.load_err.as_deref() {
        let tr = RECT {
            left: l.canvas.left,
            top: l.canvas.top,
            right: l.canvas.right,
            bottom: l.canvas.bottom,
        };
        txt(
            hdc,
            &tr,
            e,
            s.ink_dim,
            g.font,
            DT_CENTER | DT_SINGLELINE | DT_VCENTER,
        );
        let _ = RestoreDC(hdc, dc);
        return;
    }
    let ir = img_rect(&g, l.canvas, l.client);
    // 预览底图是打开框时定下的那张（open_param 里定的），滚轮缩放/拖图平移只改显示映射，
    // 不需要重裁重算——所以这里不再按视口触发预览。预览只在拖滑块（slide_to）时重算。
    // 实时预览时贴的是预览缓冲（同宽高比，显示矩形照原尺寸算正好），否则贴原图。
    // 模态浮层这一帧让位给 GDI（原因见 ED_MODAL_ON 的注释）：
    // 先记下状态，下面 gpu_main_active 与 present 都按它让路。
    ED_MODAL_ON.set(g.dlg.as_ref().is_some_and(|d| !d.kind.docked()));
    // 超限图（>26.8MP）：显存里只放"看得见的那一块"。
    //
    // **必须在 gpu_main_active() 之前备块**。那个判定要求 `current_image()` 有值，
    // 而超限图的全幅上传必然被 `resident()` 拒绝——先判 gpu_main 就永远进不来：
    // 显存里没有帧 → gpu_main 假 → 不备块 → 显存里还是没帧。186MP 的 HDR 打开后
    // 一条 `view tile` 都不打、只有反复的 `base up FAIL`，就是这个死循环（2026-11-26）。
    // 块一上传，`current_image()` 就有了，下面的 gpu_main 自然成立。
    let oversized = g.iw as u64 * g.ih as u64 * 5 > VIEW_TEXEL_LIMIT;
    let retiled = oversized
        && !ED_MODAL_ON.get()
        && gpu_disp_enabled()
        && !ED_GPU_DEAD.load(Ordering::Relaxed)
        && !crate::gpu_session::device_lost()
        && ensure_view_tile(&mut g, &ir, &l.canvas);
    let gpu_main = gpu_main_active();
    // 刚换了视口块：`set_base_from_rgba` 会把 current_image 重置成"新块的原像素"，
    // 参数效果全部丢掉。不补跑的话，平移时画面会"掉色"（只剩原图），松手才回来。
    if retiled && gpu_main {
        rerun_tile_chain(&g);
    }
    let (src_w, src_h, src_ptr, src_is_bgra, src_is_tile) = if gpu_main {
        // 主图已由显存直接上屏；GDI 层不再取 g.img，只保留几何供 shader 用。
        // 超限图显存里是视口块：块只覆盖 ir 的一段（不是可见区的四角对齐），
        // 所以下面贴图时要先算出"这一块在 ir 里的屏幕矩形"再按它 cover。
        match g.view {
            Some(vb) => (vb.dw, vb.dh, std::ptr::null(), true, true),
            None => (g.iw, g.ih, std::ptr::null(), true, false),
        }
    } else if g.pane_out_wh.0 > 0 && !g.pane_out_bgra.is_empty() {
        // 右栏滑杆那一支的预览：和底坞那张分开存，互不覆盖。
        (
            g.pane_out_wh.0,
            g.pane_out_wh.1,
            g.pane_out_bgra.as_ptr() as *const core::ffi::c_void,
            true,
            false,
        )
    } else if g.prev_wh.0 > 0 && !g.prev_bgra.is_empty() {
        (
            g.prev_wh.0,
            g.prev_wh.1,
            g.prev_bgra.as_ptr() as *const core::ffi::c_void,
            true,
            false,
        )
    } else {
        // 主图：直接指 g.img 的 RGBA 像素，贴屏前对脏区那一小块做增量 BGRA 转换。
        // 尺寸必须与这张图同源（`refresh_dib` 是唯一同步点）；对不上就这一帧不画，
        // 绝不按 iw/ih 去读一张尺寸不符的图（那条路会 panic 在 WndProc 里 → 直接闪退）。
        if g.img.dimensions() == (g.iw, g.ih) {
            (
                g.iw,
                g.ih,
                g.img.as_raw().as_ptr() as *const core::ffi::c_void,
                false,
                false,
            )
        } else {
            (0, 0, std::ptr::null(), false, false)
        }
    };
    // 贴图的**目标矩形**：普通情况就是 ir（整幅图在屏幕上的矩形）。
    //
    // 视口块例外——块只覆盖原图的一段（还带余量），要先把它折算回 ir 里的屏幕矩形，
    // 否则整块会被拉到整幅尺寸，画面立刻错位。折算用的是与 `ensure_view_tile`
    // 完全同一套 cover 映射，两边口径必须一致。
    let ir_draw = if src_is_tile {
        match g.view {
            Some(vb) => {
                let (sx_all, sy_all, sw_all, sh_all) = cover_crop(g.iw, g.ih, &ir);
                let iw = (ir.right - ir.left).max(1) as f64;
                let ih = (ir.bottom - ir.top).max(1) as f64;
                let fx = sw_all as f64 / iw;
                let fy = sh_all as f64 / ih;
                let l = ir.left + ((vb.x as f64 - sx_all as f64) / fx).round() as i32;
                let t = ir.top + ((vb.y as f64 - sy_all as f64) / fy).round() as i32;
                RECT {
                    left: l,
                    top: t,
                    right: l + (vb.w as f64 / fx).round().max(1.0) as i32,
                    bottom: t + (vb.h as f64 / fy).round().max(1.0) as i32,
                }
            }
            None => ir,
        }
    } else {
        ir
    };
    if src_w > 1 || src_h > 1 {
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: src_w as i32,
                biHeight: -(src_h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // 源原样铺到 `ir_draw` 那一块，超出画布的部分交给上面设好的裁剪区切。
        // 别先裁源行号再按裁过的源高铺进画布：那样纵向等于"贴下边对齐"，
        // 图往下挪、画出来的内容反而往上走。目标与源必须**同比例各裁一块**。
        if ir_draw.right > l.canvas.left
            && ir_draw.left < l.canvas.right
            && ir_draw.bottom > l.canvas.top
            && ir_draw.top < l.canvas.bottom
        {
            let (sx, sy, sw, sh) = cover_crop(src_w, src_h, &ir_draw);
            // GPU 显示：把主图矩形与源裁剪换算成 uv 交给 shader。GDI 这条照旧画（回退兜底）。
            //
            // **必须自己把主图裁进画布净区**：`img_rect` 的水平居中是按整窗客户区算的
            // （为了让图片中线和查看窗一致），右栏又浮在画布上，所以 `ir` 天生会越过
            // `canvas.right` 压到右栏底下。GDI 靠 `IntersectClipRect(l.canvas)` 挡住了，
            // 而 shader 只在 `imgr` 矩形内采样、没有裁剪区概念——直接拿未裁的 `ir` 会把
            // 照片画到右栏上面，面板被整块盖掉（用户 2026-11-25 报的「右栏显示有问题」）。
            // 这里取 `ir_draw ∩ canvas` 当目标矩形，再把这段位移按 cover 比例折进源 uv，
            // 于是 shader 采到的仍是同一张图的同一块，只是不再溢出画布。
            let vis = RECT {
                left: ir_draw.left.max(l.canvas.left),
                top: ir_draw.top.max(l.canvas.top),
                right: ir_draw.right.min(l.canvas.right),
                bottom: ir_draw.bottom.min(l.canvas.bottom),
            };
            let (dw_all, dh_all) = (
                (ir_draw.right - ir_draw.left).max(1) as f64,
                (ir_draw.bottom - ir_draw.top).max(1) as f64,
            );
            let (fxs, fys) = (sw as f64 / dw_all, sh as f64 / dh_all);
            // 源整块都在画布内（竖图按高贴合、或缩放后完全可见）是最常见的情形：
            // 直接用 cover_crop 原值，一点舍入都不引入，和修复前的采样逐像素一致。
            let inside = vis.left == ir_draw.left
                && vis.top == ir_draw.top
                && vis.right == ir_draw.right
                && vis.bottom == ir_draw.bottom;
            let (gx, gy, gw, gh) = if inside {
                (sx, sy, sw, sh)
            } else if vis.right > vis.left && vis.bottom > vis.top {
                let x0 = (sx as f64 + (vis.left - ir_draw.left) as f64 * fxs).round() as i32;
                let y0 = (sy as f64 + (vis.top - ir_draw.top) as f64 * fys).round() as i32;
                let w0 = ((vis.right - vis.left) as f64 * fxs).round().max(1.0) as i32;
                let h0 = ((vis.bottom - vis.top) as f64 * fys).round().max(1.0) as i32;
                // 舍入可能贴边越界：钳回源图内（与 GDI 那条同口径）。
                let x0c = x0.max(0).min(src_w as i32 - 1);
                let y0c = y0.max(0).min(src_h as i32 - 1);
                let w0c = w0.min(src_w as i32 - x0c);
                let h0c = h0.min(src_h as i32 - y0c);
                (x0c, y0c, w0c, h0c)
            } else {
                (0, 0, 0, 0)
            };
            ED_GPU_FRAME.with(|f| {
                *f.borrow_mut() = EdGpuFrame {
                    imgr: [
                        vis.left as f32, vis.top as f32, vis.right as f32, vis.bottom as f32,
                    ],
                    // 归一化到 [0,1]：位置除以源尺寸，宽高同理；y 用 DIB 顶行为 0 的方向，与采样一致。
                    crop: [
                        gx as f32 / src_w.max(1) as f32,
                        gy as f32 / src_h.max(1) as f32,
                        gw as f32 / src_w.max(1) as f32,
                        gh as f32 / src_h.max(1) as f32,
                    ],
                    valid: gw > 0 && gh > 0,
                };
            });
            // 只贴和脏区相交的那一块：拖动浮层时每帧只脏标题条附近几十像素，
            // 整张图重缩一遍就是"按住标题栏拖动发涩"的来源；裁过之后一帧只缩一个角。
            let clip = if gpu_main {
                // 显存主图由 shader 在 imgr 矩形内采样；GDI 画布这一块留空，
                // 否则既白转一次 BGRA，又会让 CPU 继续攥着整图。
                RECT { left: 0, top: 0, right: 0, bottom: 0 }
            } else {
                RECT {
                    left: ir_draw.left.max(l.canvas.left).max(dirty.left),
                    top: ir_draw.top.max(l.canvas.top).max(dirty.top),
                    right: ir_draw.right.min(l.canvas.right).min(dirty.right),
                    bottom: ir_draw.bottom.min(l.canvas.bottom).min(dirty.bottom),
                }
            };
            if clip.right > clip.left && clip.bottom > clip.top {
                let (dw, dh) = (
                    (ir.right - ir.left).max(1) as f64,
                    (ir.bottom - ir.top).max(1) as f64,
                );
                let (fx, fy) = (sw as f64 / dw, sh as f64 / dh);
                let qx = sx + ((clip.left - ir.left) as f64 * fx).round() as i32;
                let qy = sy + ((clip.top - ir.top) as f64 * fy).round() as i32;
                let qw = ((clip.right - clip.left) as f64 * fx).round().max(1.0) as i32;
                let qh = ((clip.bottom - clip.top) as f64 * fy).round().max(1.0) as i32;
                // 拖动平移 / 右栏开合都用 COLORONCOLOR：跟手优先，且几何已在 lay() 里
                // 冻结到右栏终态，动画期间每帧源矩形和目标矩形完全相同，快速采样不会
                // 逐帧挪采样点；HALFTONE 在这里只会白烧 CPU（用户 2026-11-24 实测掉帧）。
                // 动画到头条件自然失效，自动恢复 HALFTONE 高画质。
                let pane_animating = g.insp_t > 0.001 && g.insp_t < 0.999;
                let stretch_mode = if g.drag_pan.is_some() || pane_animating {
                    COLORONCOLOR
                } else {
                    HALFTONE
                };
                let _ = SetStretchBltMode(hdc, stretch_mode);
                // 源子矩形越界钳回图内：cover_crop 不会越界，但脏区舍入可能贴到边。
                let (x0, y0) = (qx.max(0), qy.max(0));
                let x1 = (qx + qw).min(src_w as i32).max(x0);
                let y1 = (qy + qh).min(src_h as i32).max(y0);
                let (cw, ch) = ((x1 - x0) as usize, (y1 - y0) as usize);
                if cw > 0 && ch > 0 {
                    // 所有来源（主图 RGBA / 预览 BGRA）统一裁成同一块紧凑子矩形再贴：
                    // 贴屏调用只有一条（源矩形恒为 (0,0,cw,ch)），首帧与预览帧几何口径
                    // 完全一致，不会因为来源切换而在按下/松手那一下跳位。
                    // 主图是 RGBA 序、贴屏要 BGRA：只对这一小块做转换，不常驻整张副本；
                    // 预览缓冲本身就是 BGRA，按字节拷进同一块子矩形即可。
                    let stride = src_w as usize * 4;
                    let mut conv: Vec<u8> = Vec::with_capacity(cw * ch * 4);
                    if src_is_bgra {
                        let raw = std::slice::from_raw_parts(
                            src_ptr as *const u8,
                            src_w as usize * src_h as usize * 4,
                        );
                        for ry in 0..ch {
                            let src_row = (y0 as usize + ry) * stride + x0 as usize * 4;
                            conv.extend_from_slice(&raw[src_row..src_row + cw * 4]);
                        }
                    } else {
                        let img_raw = g.img.as_raw();
                        for ry in 0..ch {
                            let src_row = (y0 as usize + ry) * stride + x0 as usize * 4;
                            for rx in 0..cw {
                                let o = src_row + rx * 4;
                                conv.extend_from_slice(&[img_raw[o + 2], img_raw[o + 1], img_raw[o], img_raw[o + 3]]);
                            }
                        }
                    }
                    let mut cbi = bi;
                    cbi.bmiHeader.biWidth = cw as i32;
                    cbi.bmiHeader.biHeight = -(ch as i32);
                    let _ = StretchDIBits(
                        hdc,
                        clip.left,
                        clip.top,
                        clip.right - clip.left,
                        clip.bottom - clip.top,
                        0,
                        0,
                        cw as i32,
                        ch as i32,
                        Some(conv.as_ptr() as *const core::ffi::c_void),
                        &cbi,
                        DIB_RGB_COLORS,
                        SRCCOPY,
                    );
                }
            }
        }
    }
    frame(hdc, &ir, s.line);

    // 裁切框
    if let Some((cx0, cy0, cx1, cy1)) = g.crop {
        let r = RECT {
            left: cx0.min(cx1),
            top: cy0.min(cy1),
            right: cx0.max(cx1),
            bottom: cy0.max(cy1),
        };
        // 框外压暗：原图还在，只是蒙暗一层，跟框内一比就分得出来
        let sh = theme::mix(s.canvas, 0x000000, 0.80); // 门禁放行：裁剪时压暗的是那张照片本身，不是界面底，按定案归磨玻璃那一档
        // 裁切框跟正文同一支笔；压暗之后对比不足时按现有对比度逻辑归位（`ink_on`）。
        let crop_ink = s.ink_on(sh);
        let parts = [
            RECT {
                left: l.canvas.left,
                top: l.canvas.top,
                right: l.canvas.right,
                bottom: r.top,
            },
            RECT {
                left: l.canvas.left,
                top: r.bottom,
                right: l.canvas.right,
                bottom: l.canvas.bottom,
            },
            RECT {
                left: l.canvas.left,
                top: r.top,
                right: r.left,
                bottom: r.bottom,
            },
            RECT {
                left: r.right,
                top: r.top,
                right: l.canvas.right,
                bottom: r.bottom,
            },
        ];
        for q in parts {
            if q.right > q.left && q.bottom > q.top {
                // 压暗层：叠色只走 glass 这一支（原来本地又写了一份 1×1 DIB 合成）
                crate::glass::blend(hdc, &q, sh, 105);
            }
        }
        let pen = CreatePen(PS_SOLID, 2, cref(crop_ink));
        let ob = SelectObject(hdc, HGDIOBJ(pen.0));
        let _ = SelectObject(hdc, GetStockObject(NULL_BRUSH));
        let _ = Rectangle(hdc, r.left, r.top, r.right, r.bottom);
        SelectObject(hdc, ob);
        let _ = DeleteObject(HGDIOBJ(pen.0));
        for i in 1..3 {
            let gx = r.left + (r.right - r.left) * i / 3;
            let gy = r.top + (r.bottom - r.top) * i / 3;
            line(hdc, crop_ink, 1, gx, r.top, gx, r.bottom);
            line(hdc, crop_ink, 1, r.left, gy, r.right, gy);
        }
    }
    let _ = RestoreDC(hdc, dc);

    // 工具条下拉：点「旋转」「翻转」在这里选方向
    if let Some(id) = g.tb_open {
        let rows = tb_pop_geom(&g, &l, id);
        paint_pop(hdc, &mut g, &th, &rows, tb_items(id));
    }

    // 画布上的右键菜单：钉在按下那一点，只挂这一张图此刻做得动的动作。
    if g.ctx_open {
        let rows = ctx_pop_geom(&g, &l);
        let items = g.ctx_items.clone();
        paint_pop(hdc, &mut g, &th, &rows, &items);
    }
    // 右栏下拉的选项弹层**不在这里画**：它锚在 combo 下方、落在右栏面板内部，
    // 若跟着菜单/工具条/右键弹层一起画在这一段，紧随其后的 paint_right_pane
    // 会把不透明的栏面和卡片盖在它上面——弹层登了命中却看不见，点着像"点不出来"。
    // 挪到 paint_right_pane 之后、所有层之上再画（见本函数末尾）。

    // 参数对话框
    // 和主窗口那套一样：拖动浮层时磨砂从**拖动前烘好的整屏糊影**取。首帧整窗
    // 重画，离屏缓冲上正是还没盖对话框的完整背景，趁这一刻烘一张；之后的脏区
    // 帧只按浮层当前位置取块，不再从只画了一条的缓冲里现抓底——那正是"色块
    // 跟着窗口走"的根因（主窗口早先踩过同一坑，方法搬过来）。
    // 模态框底下把画布压暗一层。玻璃壳本体不铺色纱，浮在亮图上很容易被忽略，
    // 而它偏偏会吞掉所有点击——看不见又点不动，就成了「程序死了」。
    // 只压画布不压栏子：参数框（docked）是底坞的一部分，不铺。
    if g.dlg.as_ref().is_some_and(|d| !d.kind.docked()) {
        crate::glass::blend(hdc, &l.canvas, 0x00_00_00, 96);
    }
    if g.dlg_drag.is_some() && g.dlg.is_some() && g.dlg_frost.is_none() {
        let blur = crate::ui::dialog::shell_pane(&s, k).blur;
        g.dlg_frost = crate::glass::frost_bake(hdc, &rc, blur);
    }
    // 只有模态框（退出询问/文件选择器/关于）还画浮层；调参数那九种已就地落在底坞，
    // 这里跳过，免得同一份 dlg 在图和底坞之上又浮出一扇窗。
    if let Some((kind, dr, vals, focus, buf, keep)) = g
        .dlg
        .as_ref()
        .filter(|d| !d.kind.docked())
        .map(|d| (d.kind, d.rect, d.vals, d.focus, d.buf.clone(), d.keep))
    {
        // 浮层：照主窗口的对话框（他 2026-11-03 定）——圆角里现算高斯磨玻璃，本体不铺
        // 色纱（加深变浅都不做，深浅就是底下那层糊影），边框走 `glass::border` 那一档。
        // 整枚浮层（落影 + 圆角裁 + 磨砂或实底 + 内容 + 描边）走 `ui::dialog::shell`，
        // 和主窗口对话框、下拉/右键菜单同一个入口、同一档圆角与边色，
        // 磨砂开关（皮肤 `menu.frost`）也一起认——以前这里硬走玻璃，关不掉。
        // 拖动帧把烘好的糊影交给壳；`shell_ex` 只换"面"的来源，影/内容/边同一支。
        // 从 g 里 take 出来再借，免得和下面那片 `&mut g` 的绘制代码抢借用。
        let dlg_frost = g.dlg_frost.take();
        crate::ui::dialog::shell_ex(hdc, &Tokens::new(k), &s, dr, dlg_frost.as_ref(), |hdc| {
            // 标题条、✕ 那颗的尺寸与悬停：直接取主窗口对话框那一份（`refwin::glass_strip`）。
            let st = crate::refwin::glass_strip(&th);
            let tb = RECT {
                left: dr.left,
                top: dr.top,
                right: dr.right,
                bottom: dr.top + st.h,
            };
            crate::glass::blend(hdc, &tb, st.bar, 210);
            hline(hdc, tb.left, tb.right, tb.bottom - 1, st.edge);
            let txr = RECT {
                left: dr.left + (12.0 * k) as i32,
                top: tb.top,
                right: tb.right - (st.bw + st.pad + (6.0 * k) as i32),
                bottom: tb.bottom,
            };
            let title = if kind == PK::Pick {
                g.pick.as_ref().map(|p| p.title()).unwrap_or_default()
            } else {
                kind.title().to_string()
            };
            txt(
                hdc,
                &txr,
                &title,
                st.ink,
                g.font_b,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER,
            );
            let ty = tb.top + (tb.bottom - tb.top - st.bh) / 2;
            let xr = RECT {
                left: tb.right - st.pad - st.bw,
                top: ty,
                right: tb.right - st.pad,
                bottom: ty + st.bh,
            };
            // 小窗标题栏中间那枚 Xsee 字标：纯静态、不登记命中（他 2026-11-10 定：只有主窗、
            // 查看窗、编辑窗顶条的 logo 有互动，其余窗一律不响应）。夹在标题字和 ✕ 之间的
            // 空白里居中；两边让不出 12 设计像素就不画，绝不压字。
            {
                let tw = text_w(hdc, &title, g.font_b);
                let bw = crate::glass::brand_small_w(hdc, &th, tb.bottom - tb.top);
                let left = tb.left + (tb.right - tb.left - bw) / 2;
                let gap = (12.0 * k) as i32;
                if left >= txr.left + tw + gap && left + bw <= xr.left - gap {
                    let bar = RECT {
                        left,
                        top: tb.top,
                        right: left + bw,
                        bottom: tb.bottom,
                    };
                    crate::glass::brand_small(hdc, &th, bar, 0);
                }
            }
            g.dlg_ui.add_front(
                D_CLOSE,
                crate::ui::control::Role::IconButton,
                crate::ui::control::Variant::Ghost,
                xr,
                crate::ui::control::State::default(),
            );
            let pt = g.pt;
            let xhot = hot_at(&mut g.dlg_ui, D_CLOSE, pt);
            // 图标悬停只换 ✕ 的颜色，不垫底块、不加环。
            if bands(&th) {
                xmark(
                    hdc,
                    (xr.left + xr.right) / 2,
                    (xr.top + xr.bottom) / 2,
                    (5.0 * k) as i32,
                    if xhot { st.fg } else { st.dim },
                );
            } else {
                glyph(hdc, g.font_sm, &xr, "✕", if xhot { st.fg } else { st.dim });
            }
            // 整条标题都登记成可拖（✕ 先登记的，命中轮得到它）
            g.dlg_ui.add_front(
                D_TITLEBAR,
                crate::ui::control::Role::Button,
                crate::ui::control::Variant::Plain,
                tb,
                crate::ui::control::State::default(),
            );

            if kind == PK::Pick {
                // 内容、按钮、行、滑块全归选择器自己画；壳、标题条、✕ 还是上面这一套。
                let mut pk = g.pick.take();
                if let Some(p) = pk.as_mut() {
                    let (f1, f2, pt) = (g.font, g.font_b, g.pt);
                    p.paint(hdc, dr, tb.bottom, &s, k, f1, f2, pt, &mut g.dlg_ui);
                }
                g.pick = pk;
            } else if kind == PK::About {
                // 一段说明 + 一个确定：原来走原生消息框，现在和别的页同一套皮肤壳。
                let ver = env!("CARGO_PKG_VERSION");
                let body = format!(
                    "Xsee 图片编辑器 · 版本 {ver}\n\
                 窗口全部自绘，配色跟着皮肤走。\n\
                 \n\
                 调整大小、旋转、翻转、裁剪；曝光、色调/饱和度、颜色均衡、阈值；\n\
                 模糊、锐化、消除斑点。\n\
                 \n\
                 Ctrl+S 保存，Ctrl+Shift+S 另存为，Ctrl+O 打开另一张图。"
                );
                let bh = Tokens::new(k).ctrl_h();
                txt(
                    hdc,
                    &RECT {
                        left: dr.left + (18.0 * k) as i32,
                        top: tb.bottom + (14.0 * k) as i32,
                        right: dr.right - (18.0 * k) as i32,
                        bottom: dr.bottom - (14.0 * k) as i32 - bh - (10.0 * k) as i32,
                    },
                    &body,
                    s.ink,
                    g.font,
                    DT_LEFT | DT_WORDBREAK,
                );
                let by = dr.bottom - (14.0 * k) as i32 - bh;
                let bw = (74.0 * k) as i32;
                dlg_btn(
                    hdc,
                    &mut g,
                    s,
                    RECT {
                        left: dr.right - (16.0 * k) as i32 - bw,
                        top: by,
                        right: dr.right - (16.0 * k) as i32,
                        bottom: by + bh,
                    },
                    D_OK,
                    "确定",
                );
            } else if kind == PK::Exit {
                txt(
                    hdc,
                    &RECT {
                        left: dr.left + (18.0 * k) as i32,
                        top: tb.bottom + (14.0 * k) as i32,
                        right: dr.right - (18.0 * k) as i32,
                        bottom: tb.bottom + (60.0 * k) as i32,
                    },
                    "图像已经修改，关闭前要保存吗？",
                    s.ink,
                    g.font,
                    DT_LEFT | DT_WORDBREAK,
                );
                let bw = (86.0 * k) as i32;
                let bh = Tokens::new(k).ctrl_h();
                let by = dr.bottom - (16.0 * k) as i32 - bh;
                // 两枚按钮等宽、间距统一：左「不保存」、右「保存」，右对齐到边距。
                let bgap = (8.0 * k) as i32;
                let br = dr.right - (16.0 * k) as i32; // 最右按钮的右缘
                dlg_btn(
                    hdc,
                    &mut g,
                    s,
                    RECT {
                        left: br - bw * 2 - bgap,
                        top: by,
                        right: br - bw - bgap,
                        bottom: by + bh,
                    },
                    D_DISCARD,
                    "不保存",
                );
                dlg_btn(
                    hdc,
                    &mut g,
                    s,
                    RECT {
                        left: br - bw,
                        top: by,
                        right: br,
                        bottom: by + bh,
                    },
                    D_SAVE,
                    "保存",
                );
            } else if kind == PK::Resize {
                let mut y = tb.bottom + (12.0 * k) as i32;
                let field_w = (140.0 * k) as i32;
                let fh = Tokens::new(k).field_h();
                for (i, label) in ["宽度(W)", "高度(H)"].iter().enumerate() {
                    let lr = RECT {
                        left: dr.left + (18.0 * k) as i32,
                        top: y,
                        right: dr.left + (128.0 * k) as i32,
                        bottom: y + fh,
                    };
                    txt(
                        hdc,
                        &lr,
                        label,
                        s.ink,
                        g.font,
                        DT_LEFT | DT_SINGLELINE | DT_VCENTER,
                    );
                    let fr = RECT {
                        left: dr.left + (134.0 * k) as i32,
                        top: y,
                        right: dr.left + (134.0 * k) as i32 + field_w,
                        bottom: y + fh,
                    };
                    let st = crate::ui::control::State {
                        focus: focus == i,
                        ..Default::default()
                    };
                    crate::ui::field::paint(hdc, &Tokens::new(k), &s, &fr, &st);
                    let shown = if focus == i {
                        buf.clone()
                    } else {
                        format!("{:.0}", vals[i])
                    };
                    txt(
                        hdc,
                        &fr,
                        &shown,
                        s.ink,
                        g.font_sm,
                        DT_CENTER | DT_SINGLELINE | DT_VCENTER,
                    );
                    // 焦点落在这一框时画一个闪烁竖条当输入光标（软件模拟，因为框是手绘的、不是原生 EDIT）
                    if focus == i && g.caret_on {
                        let tw = text_w(hdc, &shown, g.font_sm);
                        let cx = fr.left + (fr.right - fr.left + tw) / 2;
                        let cw = (2.0 * k).max(1.0) as i32;
                        let cr = RECT {
                            left: cx,
                            top: fr.top + (5.0 * k) as i32,
                            right: cx + cw,
                            bottom: fr.bottom - (5.0 * k) as i32,
                        };
                        fill(hdc, &cr, s.ink);
                    }
                    g.dlg_ui.add_front(
                        if i == 0 { D_FW } else { D_FH },
                        crate::ui::control::Role::Input,
                        crate::ui::control::Variant::Plain,
                        fr,
                        crate::ui::control::State::default(),
                    );
                    txt(
                        hdc,
                        &RECT {
                            left: fr.right + (8.0 * k) as i32,
                            top: y,
                            right: fr.right + (50.0 * k) as i32,
                            bottom: fr.bottom,
                        },
                        "像素",
                        s.bar(theme::B_EDITOR),
                        g.font_sm,
                        DT_LEFT | DT_SINGLELINE | DT_VCENTER,
                    );
                    y += (34.0 * k) as i32;
                }
                let cb = RECT {
                    left: dr.left + (18.0 * k) as i32,
                    top: y + (4.0 * k) as i32,
                    right: dr.left + (36.0 * k) as i32,
                    bottom: y + (22.0 * k) as i32,
                };
                fill(hdc, &cb, s.canvas);
                frame(hdc, &cb, s.line);
                if keep {
                    fill(hdc, &cb, s.acc);
                    glyph(hdc, g.font_sm, &cb, "✓", s.accent(AccentRole::OnAccent));
                }
                txt(
                    hdc,
                    &RECT {
                        left: cb.right + (8.0 * k) as i32,
                        top: y,
                        right: dr.right - (18.0 * k) as i32,
                        bottom: y + (26.0 * k) as i32,
                    },
                    "保持纵横比(M)",
                    s.ink,
                    g.font_sm,
                    DT_LEFT | DT_SINGLELINE | DT_VCENTER,
                );
                g.dlg_ui.add_front(
                    D_KEEP,
                    crate::ui::control::Role::Checkbox,
                    crate::ui::control::Variant::Plain,
                    RECT {
                        left: cb.left - (4.0 * k) as i32,
                        top: y,
                        right: dr.left + (140.0 * k) as i32,
                        bottom: y + (26.0 * k) as i32,
                    },
                    crate::ui::control::State::default(),
                );
                let bh = Tokens::new(k).ctrl_h();
                let by = dr.bottom - (14.0 * k) as i32 - bh;
                let bw = (74.0 * k) as i32;
                dlg_btn(
                    hdc,
                    &mut g,
                    s,
                    RECT {
                        left: dr.right - (16.0 * k) as i32 - bw * 2 - (8.0 * k) as i32,
                        top: by,
                        right: dr.right - (16.0 * k) as i32 - bw - (8.0 * k) as i32,
                        bottom: by + bh,
                    },
                    D_OK,
                    "确定",
                );
                dlg_btn(
                    hdc,
                    &mut g,
                    s,
                    RECT {
                        left: dr.right - (16.0 * k) as i32 - bw,
                        top: by,
                        right: dr.right - (16.0 * k) as i32,
                        bottom: by + bh,
                    },
                    D_CANCEL,
                    "取消",
                );
            } else {
                let labels = kind.labels();
                let ranges = kind.ranges();
                let mut y = tb.bottom + (12.0 * k) as i32;
                for (i, label) in labels.iter().enumerate() {
                    let (lo, hi) = ranges.get(i).copied().unwrap_or((0.0, 100.0));
                    let row = RECT {
                        left: dr.left + (18.0 * k) as i32,
                        top: y,
                        right: dr.right - (18.0 * k) as i32,
                        bottom: y + (26.0 * k) as i32,
                    };
                    let lr = RECT {
                        left: row.left,
                        top: row.top,
                        right: row.left + (86.0 * k) as i32,
                        bottom: row.bottom,
                    };
                    txt(
                        hdc,
                        &lr,
                        label,
                        s.ink,
                        g.font,
                        DT_LEFT | DT_SINGLELINE | DT_VCENTER,
                    );
                    let vr = RECT {
                        left: row.right - (60.0 * k) as i32,
                        top: row.top,
                        right: row.right,
                        bottom: row.bottom,
                    };
                    let tr = RECT {
                        left: lr.right + (10.0 * k) as i32,
                        top: row.top,
                        right: vr.left - (10.0 * k) as i32,
                        bottom: row.bottom,
                    };
                    dlg_slider(hdc, s, k, &tr, vals[i], lo, hi);
                    // 命中登记轨道那一段的横向范围、整行高（不是 6 像素的细轨道）：
                    // 横向必须和画出来的轨道一模一样，不然头的位置和他拖出来的值对不上。
                    g.dlg_ui.add_front(
                        D_SLIDER + i,
                        crate::ui::control::Role::Slider,
                        crate::ui::control::Variant::Plain,
                        RECT {
                            left: tr.left,
                            top: row.top,
                            right: tr.right,
                            bottom: row.bottom,
                        },
                        crate::ui::control::State::default(),
                    );
                    txt(
                        hdc,
                        &vr,
                        &fmt_val(kind, i, vals[i]),
                        s.ink,
                        g.font_sm,
                        DT_RIGHT | DT_SINGLELINE | DT_VCENTER,
                    );
                    y += (34.0 * k) as i32;
                }
                let bh = Tokens::new(k).ctrl_h();
                let by = dr.bottom - (14.0 * k) as i32 - bh;
                let bw = (74.0 * k) as i32;
                dlg_btn(
                    hdc,
                    &mut g,
                    s,
                    RECT {
                        left: dr.right - (16.0 * k) as i32 - bw * 2 - (8.0 * k) as i32,
                        top: by,
                        right: dr.right - (16.0 * k) as i32 - bw - (8.0 * k) as i32,
                        bottom: by + bh,
                    },
                    D_OK,
                    "确定",
                );
                dlg_btn(
                    hdc,
                    &mut g,
                    s,
                    RECT {
                        left: dr.right - (16.0 * k) as i32 - bw,
                        top: by,
                        right: dr.right - (16.0 * k) as i32,
                        bottom: by + bh,
                    },
                    D_CANCEL,
                    "取消",
                );
            }
        });
        g.dlg_frost = dlg_frost;
    }
    // 右栏：画在画布/左栏/底坞之后，压在画布右侧，不裁画布。
    paint_right_pane(hdc, &mut g, &l, &th);
    // 右栏下拉的选项弹层：锚在 combo 下方、就在右栏面板内部，必须等栏面/卡片
    // 画完再画，否则被不透明栏面盖住——看着就是"下拉点不出来"。同一支 paint_pop，
    // 行登进 g.ui，浮在所有层之上（他反馈「下拉还是点不出来」就是这个顺序错）。
    if g.pick_open {
        let rows = pick_pop_geom(&g, &l);
        let items = g.pick_items.clone();
        paint_pop(hdc, &mut g, &th, &rows, &items);
    }
    // 名字气泡最后画：工具条的气泡要压在栏、画布、对话框之上（那几处都已画完）。
    g.hover_zoom.draw_tip(hdc);
    let _ = hwnd;
}

// ───────────────────────────── 编辑页右栏（工具分组） ─────────────────────────────
// 四组按 ART 的分类排：曝光 / 细节 / 颜色 / 特效（原「精修」页功能并入颜色/细节后撤掉）。
// 这里的每一样东西都不自定：
//  · 几何走 `zone_rects` 的 insp/page（和主页右栏同一个出口，边距/条高/宽窄全随皮肤）；
//  · 图标形状按名取当前皮肤图标集，取不到退回固定集（后期往 .icons 加同名槽即替换）；
//  · 图标尺寸走 Tokens::icon/icon_fit，hover 走 iconzoom（档位由皮肤/注册表定）；
//  · 页签底走 ui::kit::tab，文字走 palette 的 TextRole，分色走 icon_ink。
const EP_TAB: usize = 1200;

/// 右栏四组：曝光/细节/颜色/特效（原「精修」页并入颜色/细节后撤掉）。
const EP_TAB_NAMES: [&str; 4] = ["曝光", "细节", "颜色", "特效"];
/// 右栏控件 id 段：和页签 id 分开。一次只显示一页，id = 基址 + 页内控件序号。
/// 控件命中段：段内 id = `EP_CTL + 扁平控件序号`。
const EP_CTL: usize = 1300;
/// 工具卡标题的折叠命中段：`EP_FOLD + card_ix`，和控件/页签 id 分开。
const EP_FOLD: usize = 1400;
/// 右栏每条滑杆的重置按钮命中段：`EP_RESET + 控件序号`，与滑杆拖动段分开，
/// 放在 EP_FOLD+64 之后避免撞折叠段。
const EP_RESET: usize = 1500;
/// 滑杆数值框两侧的 −/+ 按钮命中段：`EP_STEP + ci*2`（减）/ `+1`（加）。
const EP_STEP: usize = 1600;
/// 滑杆数值框本体的命中段：`EP_NUM + 扁平控件序号`，点进去键盘输入数值。
/// 与 EP_PICKROW（1700）/ EP_POWER（1900）错开。
const EP_NUM: usize = 1800;
/// 右栏下拉弹层的行命中段：`EP_PICKROW + 选项下标`，与控件/页签 id 分开。
const EP_PICKROW: usize = 1700;
/// 工具卡电源开关命中段：`EP_POWER + 卡序号`（ART 卡头 ⏻，点它开/关整卡）。
const EP_POWER: usize = 1900;

/// 右栏控件的形态：全部复用皮肤控件库，不自定几何/配色。
/// - `Slide`：ui::kit::slider + 数值框，拖动实时预览；
/// - `Pick`：ui::kit::combo，点开走菜单弹层，选中一项 = 索引值；
/// - `Check`：ui::kit::checkbox，0/1；
/// - `Button`：ui::kit::action_button，一次性动作（自动匹配等）；
/// - `Info`：只读说明（外部依赖、未移植算子的卡），不放假控件。
#[derive(Clone, Copy)]
enum PaneKind {
    Slide {
        lo: f64,
        hi: f64,
        step: f64,
        digits: usize,
    },
    Pick {
        options: &'static [&'static str],
    },
    Check,
    Button,
    /// 多点曲线编辑器。`diag=true` = DiagonalCurve（2 数/点，key=1;x;y;...），
    /// `diag=false` = FlatCurve（4 数/点，key=1;x;y;左切线;右切线;...）。
    Curve { diag: bool },
    /// 色轮：画一枚 HSL 色环，拖动同时写 a（本控件）与紧随其后的 b（WheelB）。
    Wheel,
    /// 色轮的 b 分量伴生控件：不单独占行，只持有 b 值并写 b_1 键。
    WheelB,
    /// 色相偏移下方的彩虹色条（ART HueShiftBar）：跟随 hueshift_1 的值高亮当前色相。
    HueBar,
    /// 分组标题 + 上分隔线（照 ART 通道混合器的 Red/Green/Blue channel 分组）。
    /// 只读，不写键、不登记命中。
    Group,
    Info,
}

impl PaneKind {
    fn is_curve(&self) -> bool {
        matches!(self, PaneKind::Curve { .. })
    }
}

/// 色轮坐标映射：命中矩形 → a/b（−1..1，圆内，y 轴向上为正，与 ART 一致）。
/// rect 应为色轮的方形命中区；超出圆的指针截到边界。
fn wheel_ab_at(pt: (i32, i32), rect: RECT) -> (f64, f64) {
    let cx = (rect.left + rect.right) as f64 / 2.0;
    let cy = (rect.top + rect.bottom) as f64 / 2.0;
    let rad = (rect.right - rect.left).min(rect.bottom - rect.top) as f64 / 2.0;
    if rad <= 0.0 {
        return (0.0, 0.0);
    }
    let mut nx = (pt.0 as f64 - cx) / rad;
    let mut ny = (cy - pt.1 as f64) / rad;
    let d = (nx * nx + ny * ny).sqrt();
    if d > 1.0 {
        nx /= d;
        ny /= d;
    }
    (nx, ny)
}

/// a/b（−1..1）→ 色轮命中矩形内的屏幕坐标，是 wheel_ab_at 的逆。
fn wheel_point_for(a: f64, b: f64, rect: RECT) -> (i32, i32) {
    let cx = (rect.left + rect.right) as f64 / 2.0;
    let cy = (rect.top + rect.bottom) as f64 / 2.0;
    let rad = (rect.right - rect.left).min(rect.bottom - rect.top) as f64 / 2.0;
    ((cx + a * rad).round() as i32, (cy - b * rad).round() as i32)
}

/// 一条曲线的默认控制点序列（含首 type=1.0，后接每条 x,y[,tanL,tanR]）。
/// Diagonal 默认恒等三点；Flat 照 ART myflatcurve.cc::defaultCurve——
/// 6 点铺在色相六分位（i/6），切线全 0.35（插点同值）。全 y=0.5 时引擎
/// 判恒等（FCT_Empty），算子照旧跳过，观感与语义都不变。
fn curve_default(diag: bool) -> Vec<f64> {
    if diag {
        vec![1.0, 0.0, 0.0, 0.5, 0.5, 1.0, 1.0]
    } else {
        let mut v = vec![1.0];
        for i in 0..6 {
            v.extend_from_slice(&[i as f64 / 6.0, 0.5, 0.35, 0.35]);
        }
        v
    }
}

/// 一条参数控件：段名 + 键名 + 形态 + 初值。
/// 拖动/勾选/下拉时用这里的 section/key 拼一段内存 `.arp`，交给 `art_stages`
/// 里从 ART 逐行移植的 C++ 算子算。段内其它必填键由 `section_defaults` 补。
struct PaneCtl {
    label: &'static str,
    section: &'static str,
    key: &'static str,
    kind: PaneKind,
    init: f64,
    /// -1 = 普通标量键（`key=v`）；>=0 = 向量键的第 N 个分量，拼串时同段同键
    /// 按槽位聚合成 `key=v0;v1;...;`（ART 的三元矩阵 / tweak 就是这种口径）。
    slot: i16,
    /// 曲线控件的默认点序列（含首 type token）。空 = 用 `curve_default` 的
    /// 恒等三点/两点；去雾强度、去紫边色相曲线的 ART 默认不是恒等，用这个带。
    curve_def: &'static [f64],
    /// 行首的通道识别圆点（照 ART chmixer.cc:45-55 的 circle-*-small.svg）：
    /// (输入通道, 输出通道)，0=红 1=绿 2=蓝，255=无。两点同色画纯色圆，异色
    /// 画左右拼色圆（左=输入、右=输出）。这是语义色（通道身份），同色相彩虹条
    /// 一样不走皮肤角色。
    dot: (u8, u8),
    /// 一条滑杆同时写第二个键（ACR 式「颜色细节」一路驱动红绿/蓝黄两通道）。
    /// None = 只写 key。两个键同段、同值、同口径；省掉一个等价滑杆。
    twin: Option<&'static str>,
}

/// 无圆点的缺省值。
const NO_DOT: (u8, u8) = (255, 255);

/// 一张工具卡：标题 + 一组参数控件。卡与卡之间画分隔线（复用主页右栏取色）。
struct PaneCard {
    title: &'static str,
    ctls: &'static [PaneCtl],
    /// ACR 把高级组收在里层：默认折叠，点卡头才展开。曲线卡沿用这条。
    folded: bool,
}

// ── 值域常量：避免每条滑杆重复 ──────────────────────────────────────
const S_PCT: PaneKind = PaneKind::Slide { lo: -100.0, hi: 100.0, step: 1.0, digits: 0 };
const S_PCTP: PaneKind = PaneKind::Slide { lo: 0.0, hi: 100.0, step: 1.0, digits: 0 };
const S_ONE: PaneKind = PaneKind::Slide { lo: 0.0, hi: 1.0, step: 0.01, digits: 2 };
const S_RAD: PaneKind = PaneKind::Slide { lo: 0.0, hi: 20.0, step: 0.1, digits: 1 };
const S_BAND: PaneKind = PaneKind::Slide { lo: -100.0, hi: 100.0, step: 1.0, digits: 0 };
/// 通道混合系数：ART 侧按 /1000 口径存（`red=1000;0;0;` → 单位阵首行），
/// UI 直接显示千分比整数，对角默认 1000。
const S_MIX: PaneKind = PaneKind::Slide { lo: -2000.0, hi: 2000.0, step: 10.0, digits: 0 };
/// 目标灰点：ART 是 5..80 的百分数，默认 18（logencoding.cc:63）。C++ 要求 >1。
const S_TARGETGRAY: PaneKind = PaneKind::Slide { lo: 5.0, hi: 80.0, step: 0.1, digits: 1 };
/// 色彩校正偏移（Shadows/Lift）：ART -0.15..0.15 默认 0（colorcorrection.cc:688）。
const S_OFFSET: PaneKind = PaneKind::Slide { lo: -0.15, hi: 0.15, step: 0.0001, digits: 4 };
/// 对数编码的相对曝光：ART gain −10..10（logencoding.cc）。
const S_GAIN: PaneKind = PaneKind::Slide { lo: -10.0, hi: 10.0, step: 0.05, digits: 2 };
/// 对数编码白相对曝光：ART 1..32 步长 0.01（logencoding.cc:66）。
const S_EVWHITE: PaneKind = PaneKind::Slide { lo: 1.0, hi: 32.0, step: 0.01, digits: 2 };
/// 对数编码黑相对曝光：ART −16..0 步长 0.01（logencoding.cc:68）。
const S_EVBLACK: PaneKind = PaneKind::Slide { lo: -16.0, hi: 0.0, step: 0.01, digits: 2 };
/// DRC 强度：ART 1..100 默认 20（drcompression.cc）。
const S_DRCAMT: PaneKind = PaneKind::Slide { lo: 1.0, hi: 100.0, step: 1.0, digits: 0 };
/// 锐化对比度：ART 0..200 默认 20（sharpening.cc）。
const S_SHARPCON: PaneKind = PaneKind::Slide { lo: 0.0, hi: 200.0, step: 1.0, digits: 0 };
/// 暗角强度：ART PCV −6..6（负值提亮）。
const S_VIGSTR: PaneKind = PaneKind::Slide { lo: -6.0, hi: 6.0, step: 0.01, digits: 2 };
// ── 锐化（gui/sharpening.cc）─────────────────────────────────────────
/// RLD 半径：ART 0.4..2.5 默认 0.75（sharpening.cc:74）。
const S_DECONVRAD: PaneKind = PaneKind::Slide { lo: 0.4, hi: 2.5, step: 0.01, digits: 2 };
// ── 平滑（gui/smoothing.cc:296-391）──────────────────────────────────
/// 去紫边色相曲线的 ART 默认点列（DefringeParams ctor：FCT_MinMaxCPoints 六点，
/// 只在 0.83..0.99 一段（蓝紫边缘的 Lab 色相）抬升）。
const DEFRINGE_HUECURVE: &[f64] = &[
    1.0,
    0.166666667, 0.0, 0.35, 0.35,
    0.347, 0.0, 0.35, 0.35,
    0.513667426, 0.0, 0.35, 0.35,
    0.668944571, 0.0, 0.35, 0.35,
    0.8287775246, 0.97835991, 0.35, 0.35,
    0.9908883827, 0.0, 0.35, 0.35,
];

macro_rules! sl {
    ($label:expr, $sec:expr, $key:expr, $kind:expr) => {
        PaneCtl { label: $label, section: $sec, key: $key, kind: $kind, init: 0.0, slot: -1, curve_def: &[], dot: NO_DOT, twin: None }
    };
    ($label:expr, $sec:expr, $key:expr, $kind:expr, $init:expr) => {
        PaneCtl { label: $label, section: $sec, key: $key, kind: $kind, init: $init, slot: -1, curve_def: &[], dot: NO_DOT, twin: None }
    };
}
/// 一条滑杆同写两个键（ACR 式「颜色细节」一路驱动红绿 + 蓝黄色度）。
macro_rules! sl2 {
    ($label:expr, $sec:expr, $key:expr, $twin:expr, $kind:expr) => {
        PaneCtl { label: $label, section: $sec, key: $key, kind: $kind, init: 0.0, slot: -1, curve_def: &[], dot: NO_DOT, twin: Some($twin) }
    };
}
/// 带通道识别圆点的向量滑杆（ART chmixer.cc:45-55 的 circle-*-small.svg：
/// 滑杆行首一枚左右拼色小圆，标签文字留空）。
macro_rules! vslc {
    ($sec:expr, $key:expr, $slot:expr, $kind:expr, $init:expr, $dot:expr) => {
        PaneCtl { label: "", section: $sec, key: $key, kind: $kind, init: $init, slot: $slot, curve_def: &[], dot: $dot, twin: None }
    };
}
macro_rules! pick {
    ($label:expr, $sec:expr, $key:expr, $opts:expr) => {
        PaneCtl { label: $label, section: $sec, key: $key, kind: PaneKind::Pick { options: $opts }, init: 0.0, slot: -1, curve_def: &[], dot: NO_DOT, twin: None }
    };
    ($label:expr, $sec:expr, $key:expr, $opts:expr, $init:expr) => {
        PaneCtl { label: $label, section: $sec, key: $key, kind: PaneKind::Pick { options: $opts }, init: $init, slot: -1, curve_def: &[], dot: NO_DOT, twin: None }
    };
}
macro_rules! chk {
    ($label:expr, $sec:expr, $key:expr) => {
        PaneCtl { label: $label, section: $sec, key: $key, kind: PaneKind::Check, init: 0.0, slot: -1, curve_def: &[], dot: NO_DOT, twin: None }
    };
    ($label:expr, $sec:expr, $key:expr, $init:expr) => {
        PaneCtl { label: $label, section: $sec, key: $key, kind: PaneKind::Check, init: $init, slot: -1, curve_def: &[], dot: NO_DOT, twin: None }
    };
}
macro_rules! curve {
    ($label:expr, $sec:expr, $key:expr, $diag:expr) => {
        PaneCtl { label: $label, section: $sec, key: $key, kind: PaneKind::Curve { diag: $diag }, init: 0.0, slot: -1, curve_def: &[], dot: NO_DOT, twin: None }
    };
}
/// 默认点序列非恒等的曲线控件（如去雾强度、去紫边色相曲线——ART 的
/// DefringeParams/DehazeParams ctor 里存的默认 FCT_MinMaxCPoints）。
macro_rules! curved {
    ($label:expr, $sec:expr, $key:expr, $def:expr) => {
        PaneCtl { label: $label, section: $sec, key: $key, kind: PaneKind::Curve { diag: false }, init: 0.0, slot: -1, curve_def: $def, dot: NO_DOT, twin: None }
    };
}
/// 色轮主控件：写 a 键；紧随的 wheelb 写 b 键。
macro_rules! wheel {
    ($label:expr, $sec:expr, $key:expr) => {
        PaneCtl { label: $label, section: $sec, key: $key, kind: PaneKind::Wheel, init: 0.0, slot: -1, curve_def: &[], dot: NO_DOT, twin: None }
    };
}
macro_rules! wheelb {
    ($label:expr, $sec:expr, $key:expr) => {
        PaneCtl { label: $label, section: $sec, key: $key, kind: PaneKind::WheelB, init: 0.0, slot: -1, curve_def: &[], dot: NO_DOT, twin: None }
    };
}
/// 分组标题：只读，画一条分隔线 + 标题文字。section/key 留空，不写 ARP。
macro_rules! group {
    ($label:expr) => {
        PaneCtl { label: $label, section: "", key: "", kind: PaneKind::Group, init: 0.0, slot: -1, curve_def: &[], dot: NO_DOT, twin: None }
    };
}

/// 各段在 ART 默认档下的完整键：只列算子真正读的，值取侧车实测默认。
/// 拼进内存 arp 后由 `Arp::parse` 直接吃。
fn section_defaults(section: &str) -> &'static str {
    // 卡上没铺的键在这里补 ART 默认，保证「只精简界面」不改任何一张图的脸。
    // 控件写值总在默认值之后，覆盖这里。
    match section {
        "ColorCorrection" => "mode_1=Combined,abscale_1=1,a_1=0,b_1=0,sloper_1=1,slopeg_1=1,slopeb_1=1,offsetr_1=0,offsetg_1=0,offsetb_1=0,powerr_1=1,powerg_1=1,powerb_1=1,pivotr_1=1,pivotg_1=1,pivotb_1=1,compressionr_1=0,compressiong_1=0,compressionb_1=0,insaturation_1=0,outsaturation_1=0,hueshift_1=0,hslgamma_1=1",
        // 锐化固定 RLD：USM 那套键全部留在默认，方法写死 RLD 走 GPU 路径。
        // contrast/角落纬度是 ACR 没露出来的档，用 ART 缺省。
        "Sharpening" => "method=RLD,contrast=20,deconvcornerlatitude=25,radius=0.5,amount=200,threshold=20,edgesonly=false,edges_radius=1.9,edges_tolerance=1800,halocontrol=false,halocontrol_amount=75",
        // 降噪按 ACR 五项收口：色彩空间/方法固定，NLMeans 收尾关闭（这也是
        // 大图预览慢的大头）。gamma 用 denoise_art 在 gamma≈0 时自取的 1.7。
        "Denoise" => "aggressive=false,colorspace=RGB,gamma=1.7,chrominancemethod=Manual,automaticstrength=1,smoothingenabled=false,nldetail=80,nlstrength=0,guidedchromaradius=3,luminance=0,luminancedetail=0,luminancedetailthreshold=0,chrominance=0,chrominanceredgreen=0,chrominanceblueyellow=0",
        // 纹理从「细节」挪到「效果」，只留强度；阈值/迭代固定 ART 缺省。
        "TextureBoost" => "detailthreshold=0.2,iterations=1",
        // 去雾只留「数量」（深度）+ 黑点，模式与强度曲线固定 ART 缺省。
        "Dehaze" => "luminance=false,strength=1;0;0.75;0;0;1;0.75;0;0;",
        // 暗角只留数量；圆度/羽化/中心固定 ART 缺省。
        "PCV Vignette" => "roundness=50,feather=50,centerx=0,centery=0",
        // 颗粒只留数量/大小，彩色固定关。
        // 曝光只留补偿；高光重建那套（ART 独有，ACR 没有）固定关。
        "Exposure" => "hrmode=off,hrblur=0,black=0",
        // 色调均衡器只留黑/阴影/高光/白四档 + 曝光一组；中音/支点/正则化固定缺省。
        "ToneEqualizer" => "band2=0,pivot=0,regularization=4",
        _ => "",
    }
}

// ── 四页工具卡：按 ACR 的「亮 / 细节 / 颜色 / 效果」重组 ──────────────
// 只精简界面口径，不动 ART 引擎。被收掉的高级键由 section_defaults 补缺省值。

const TAB_EXP: &[PaneCard] = &[
    // ACR「亮」六档：曝光 / 对比度 / 高光 / 阴影 / 白色 / 黑色。
    // 底下走 Exposure 补偿 + ToneEqualizer 五档；中音/支点/正则化收进默认。
    PaneCard { title: "亮", ctls: &[
        sl!("曝光", "Exposure", "compensation", S_PCT),
        sl!("高光", "ToneEqualizer", "band3", S_BAND),
        sl!("阴影", "ToneEqualizer", "band1", S_BAND),
        sl!("白色", "ToneEqualizer", "band4", S_BAND),
        sl!("黑色", "ToneEqualizer", "band0", S_BAND),
    ], folded: false },
    PaneCard { title: "色调曲线", ctls: &[
        curve!("", "ToneCurve", "curve", true),
    ], folded: true },
    // ART 独有、ACR 没有的档位收进默认折叠；要用点卡头展开。
    PaneCard { title: "高级 · 对数编码", ctls: &[
        sl!("目标灰点", "LogEncoding", "targetgray", S_TARGETGRAY, 18.0),
        sl!("增益 (Ev)", "LogEncoding", "gain", S_GAIN),
        sl!("白相对曝光 (Ev)", "LogEncoding", "whiteev", S_EVWHITE, 2.5),
        sl!("黑相对曝光 (Ev)", "LogEncoding", "blackev", S_EVBLACK, -13.5),
        sl!("高光预压缩", "LogEncoding", "highlightcompression", S_PCTP),
        sl!("正则化", "LogEncoding", "regularization", S_PCTP, 65.0),
        chk!("饱和度控制", "LogEncoding", "saturationcontrol"),
        chk!("自动", "LogEncoding", "auto"),
        chk!("自动增益", "LogEncoding", "autogain"),
    ], folded: true },
];

const TAB_DET: &[PaneCard] = &[
    // ACR「锐化」四项。固定 RLD（唯一走 GPU 的分支，速度最好），
    // 「细节」= ART 的 contrast，「蒙版/角落补偿」= 角落半径增量。
    PaneCard { title: "锐化", ctls: &[
        sl!("数量", "Sharpening", "deconvamount", S_PCTP, 0.0),
        sl!("半径", "Sharpening", "deconvradius", S_DECONVRAD, 0.75),
        sl!("细节", "Sharpening", "contrast", S_SHARPCON, 20.0),
        sl!("角落补偿", "Sharpening", "deconvcornerboost", S_ONE, 0.0),
    ], folded: false },
    // ACR「减少杂色」五项。「颜色细节」一条同时驱动红绿 + 蓝黄色度两个通道。
    PaneCard { title: "减少杂色", ctls: &[
        sl!("明亮度", "Denoise", "luminance", S_PCTP),
        sl!("明亮度细节", "Denoise", "luminancedetail", S_PCTP),
        sl!("明亮度对比", "Denoise", "luminancedetailthreshold", S_PCTP),
        sl!("颜色", "Denoise", "chrominance", S_PCTP, 0.0),
        sl2!("颜色细节", "Denoise", "chrominanceredgreen", "chrominanceblueyellow", S_PCT),
    ], folded: false },
    PaneCard { title: "杂色深度减低", ctls: &[
        sl!("阈值", "Impulse Denoising", "threshold", S_PCTP, 50.0),
    ], folded: false },
    PaneCard { title: "去边", ctls: &[
        sl!("半径", "Defringing", "radius", S_RAD, 2.0),
        sl!("阈值", "Defringing", "threshold", S_PCTP, 13.0),
        curved!("色相曲线", "Defringing", "huecurve", DEFRINGE_HUECURVE),
    ], folded: true },
];

/// 颜色页：照 ACR 的「颜色 / 混色器 / 颜色分级」组织。白平衡和饱和度常驻，
/// 复杂工具默认折叠，点卡头才展开。
const TAB_COL: &[PaneCard] = &[
    PaneCard { title: "白平衡", ctls: &[
        sl!("色温", "WhiteBalance", "temperature", S_PCT, 0.0),
        sl!("色调", "WhiteBalance", "tint", S_PCT, 0.0),
    ], folded: false },
    PaneCard { title: "颜色", ctls: &[
        sl!("自然饱和度", "Saturation", "vibrance", S_PCT),
        sl!("饱和度", "Saturation", "saturation", S_PCT),
    ], folded: false },
    // ACR「颜色分级」：色轮 + 混合 + 平衡。ART 只有一个色轮，三段 slope/
    // offset/power 里只把 offset（平衡）露出来；其它键走 section_defaults。
    PaneCard { title: "颜色分级", ctls: &[
        wheel!("色轮", "ColorCorrection", "a_1"),
        wheelb!("", "ColorCorrection", "b_1"),
        sl!("混合", "ColorCorrection", "insaturation_1", S_PCT),
        sl!("平衡", "ColorCorrection", "offsetr_1", S_OFFSET, 0.0),
    ], folded: false },
    PaneCard { title: "混色器", ctls: &[
        pick!("模式", "Channel Mixer", "mode", &["RGB 矩阵", "HSL 微调"]),
        group!("红通道 · Red channel"),
        vslc!("Channel Mixer", "red", 0, S_MIX, 1000.0, (0, 0)),
        vslc!("Channel Mixer", "red", 1, S_MIX, 0.0, (1, 0)),
        vslc!("Channel Mixer", "red", 2, S_MIX, 0.0, (2, 0)),
        group!("绿通道 · Green channel"),
        vslc!("Channel Mixer", "green", 0, S_MIX, 0.0, (0, 1)),
        vslc!("Channel Mixer", "green", 1, S_MIX, 1000.0, (1, 1)),
        vslc!("Channel Mixer", "green", 2, S_MIX, 0.0, (2, 1)),
        group!("蓝通道 · Blue channel"),
        vslc!("Channel Mixer", "blue", 0, S_MIX, 0.0, (0, 2)),
        vslc!("Channel Mixer", "blue", 1, S_MIX, 0.0, (1, 2)),
        vslc!("Channel Mixer", "blue", 2, S_MIX, 1000.0, (2, 2)),
    ], folded: true },
    PaneCard { title: "HSL 均衡", ctls: &[
        curve!("色相曲线", "HSL Equalizer", "hcurve", false),
        curve!("饱和曲线", "HSL Equalizer", "scurve", false),
        curve!("明度曲线", "HSL Equalizer", "lcurve", false),
        sl!("平滑", "HSL Equalizer", "smoothing", S_PCTP),
    ], folded: true },
    PaneCard { title: "RGB 曲线", ctls: &[
        curve!("红曲线", "RGB Curves", "rcurve", true),
        curve!("绿曲线", "RGB Curves", "gcurve", true),
        curve!("蓝曲线", "RGB Curves", "bcurve", true),
    ], folded: true },
    PaneCard { title: "亮度曲线", ctls: &[
        sl!("亮度", "Luminance Curve", "brightness", S_PCT),
        sl!("对比度", "Luminance Curve", "contrast", S_PCT),
        sl!("色度", "Luminance Curve", "chromaticity", S_PCT),
        curve!("L 曲线", "Luminance Curve", "lcurve", true),
        curve!("a 曲线", "Luminance Curve", "acurve", true),
        curve!("b 曲线", "Luminance Curve", "bcurve", true),
    ], folded: true },
];

// TAB_LOC（原「精修」页）已整个撤掉：局部修复/平滑/局部对比功能删除，
// 色彩校正并入颜色页、纹理增强并入细节页。页签由 5 个减为 4 个。

const TAB_FX: &[PaneCard] = &[
    // ACR「效果」五档。
    PaneCard { title: "纹理", ctls: &[
        sl!("强度", "TextureBoost", "strength", S_PCT),
    ], folded: false },
    PaneCard { title: "清晰度", ctls: &[
        sl!("强度", "DynamicRangeCompression", "amount", S_DRCAMT, 20.0),
    ], folded: false },
    PaneCard { title: "去雾", ctls: &[
        sl!("数量", "Dehaze", "depth", S_PCTP, 25.0),
        sl!("黑点", "Dehaze", "blackpoint", S_PCTP),
    ], folded: false },
    PaneCard { title: "晕影", ctls: &[
        sl!("数量", "PCV Vignette", "strength", S_VIGSTR),
    ], folded: false },
];

/// 一条控件占几行：曲线编辑器占 3 行，色轮占 4 行，滑杆占 2 行，其余 1 行。
/// 滑杆两行 = 上行（文字 + 数值框/−/+）、下行（滑杆铺满 + 重置），与 ART
/// 右栏一致；滑杆因此拿到整格宽度，拖动分辨率高、不再"动一点跳一大截"。
fn pane_ctl_rows(t: &PaneCtl) -> i32 {
    match t.kind {
        PaneKind::Curve { .. } => 3,
        PaneKind::Wheel => 4,   // 方形色轮占 4 行高
        PaneKind::WheelB => 0,  // 伴生控件不占行（值由 Wheel 一起写）
        PaneKind::Slide { .. } => 2, // 上行文字/数值，下行滑杆
        PaneKind::HueBar => 1,  // 彩虹色条占 1 行（只读）
        PaneKind::Group => 1,   // 分组标题占 1 行（只读）
        _ => 1,
    }
}

/// 曲线坐标 → 屏幕矩形：x∈0..1 从左到右，y∈0..1 从下到上。

/// 曲线 x 轴的表意档：Lum = 灰阶条 + 直方图；Hue = 竖向色相带 + 彩虹底条
/// （HSL 三条 / 去紫边色相曲线的 x 轴都是色相 0..1，hsl_core 里逐像素按
/// hue01(h) 取值，连续曲线——色带只是把「x=什么色」画出来）。
#[derive(PartialEq, Eq, Clone, Copy)]
enum CurveX { Lum, Hue }

/// ART 曲线框的固定配色（与皮肤无关，和 `curve_chn_color` 同一条规矩）。
/// 皮肤里的 accent 在部分灰皮肤上就是灰色，画出来只剩一根灰线；ART 那套
/// 蓝灰底 + 亮白直方图轮廓 + 青色曲线对比强，峰谷一眼可见，这里照搬。
const CURVE_FIELD: u32 = 0x37_43_4E;      // 蓝灰底
const CURVE_GRID: u32 = 0x2B_36_40;       // 网格 / 对角参考线（退到背景层）
const CURVE_HIST_FILL: u32 = 0x44_51_5C;  // 直方图剪影
const CURVE_HIST_EDGE: u32 = 0xD8_DE_E4;  // 直方图亮白上沿（ART 同款）
const CURVE_INK: u32 = 0x2E_D4_C0;        // 曲线青（ART 明显的那根线）

/// 曲线编辑框的公共底子：Field 面 + Hair 边 +（色相带 / 直方图）+ 细网格
/// + 虚线对角参考线。单条与合框共用，画完再叠曲线和控制点。
unsafe fn paint_curve_box(
    hdc: HDC, tk: &Tokens, s: &crate::theme::Skin, plot: &RECT, x: CurveX,
    hist: Option<&[u32; 256]>, bars: &[f64],
) {
    use crate::ui::palette::BorderRole;
    let pw = plot.right - plot.left;
    let ph = plot.bottom - plot.top;
    if pw <= 0 || ph <= 0 { return; }
    let field = CURVE_FIELD;
    glass::fill_round(hdc, plot, tk.radius(ph), tk.radius(ph), field, 255);
    // Hue 档：每个控制点位置一根全高色相竖柱（柱色 = 该 x 的色相，与底条同
    // 一条 7 点里程碑渐变——ART hslequalizer.cc 的竖柱同款表意，一眼看出哪个
    // 控制点管哪段色）。柱间留 Field 底；控制点缺失退七点里程碑（i/6）。
    if x == CurveX::Hue {
        let bw = tk.px(3.0).max(2);
        for &bx in bars {
            let (r, g, b) = art_hsl_bar_color(bx);
            let c255 = |v: f64| (v * 255.0).round() as u32;
            let x0 = plot.left + (bx.clamp(0.0, 1.0) * pw as f64).round() as i32 - bw / 2;
            glass::fill_solid(hdc,
                &RECT { left: x0, top: plot.top, right: x0 + bw, bottom: plot.bottom },
                c255(r) | c255(g) << 8 | c255(b) << 16);
        }
    }
    glass::stroke_round(hdc, plot, tk.radius(ph), s.border(BorderRole::Hair), 1, 255);
    // 直方图背景：当前图的亮度分布，256 桶铺成剪影（ART 同款；仅 Lum 档）。
    // 256 桶挤在窄编辑框里、每桶不到一像素，纯填充同色时相邻柱连成一片、看不出
    // 起伏——所以填剪影之外再勾一条上沿折线，把峰谷轮廓显式画出来。
    if let Some(bins) = hist {
        let mx = (*bins.iter().max().unwrap_or(&1)).max(1);
        let fill_c = CURVE_HIST_FILL;
        let edge_c = CURVE_HIST_EDGE;
        let mut top = [0i32; 256];
        for b in 0..256usize {
            let cnt = bins[b];
            let bh = if cnt == 0 { 0 } else {
                ((cnt as f64 / mx as f64) * (ph as f64 - 4.0)).round().max(1.0) as i32
            };
            top[b] = plot.bottom - bh;
        }
        for b in 0..256usize {
            if top[b] >= plot.bottom { continue; }
            let x0 = plot.left + (b as i32) * pw / 256;
            let x1 = plot.left + (((b + 1) as i32) * pw / 256).max(x0 + 1);
            glass::fill_solid(hdc,
                &RECT { left: x0, top: top[b], right: x1.max(x0 + 1), bottom: plot.bottom },
                fill_c);
        }
        // 上沿折线：只用一条亮一档的轮廓把峰谷勾出来，深/浅皮肤都看得清。
        let mut px = plot.left;
        let mut py = top[0];
        for b in 1..256usize {
            let x = plot.left + (b as i32) * pw / 256;
            let y = top[b];
            line(hdc, edge_c, 1, px, py, x, y);
            px = x;
            py = y;
        }
    }
    // 细网格：横竖各 8 分（ART 同款密度），退到背景层让亮白直方图/青曲线跳出来。
    let grid_c = CURVE_GRID;
    for i in 1..8 {
        let gx = plot.left + pw * i / 8;
        line(hdc, grid_c, 1, gx, plot.top + 1, gx, plot.bottom - 1);
        let gy = plot.top + ph * i / 8;
        line(hdc, grid_c, 1, plot.left + 1, gy, plot.right - 1, gy);
    }
    // 虚线对角参考线 (0,0)-(1,1)。
    let dash = CreatePen(PS_DASH, 1, cref(CURVE_GRID));
    let oldp = SelectObject(hdc, HGDIOBJ(dash.0));
    let _ = MoveToEx(hdc, plot.left, plot.bottom, None);
    let _ = LineTo(hdc, plot.right, plot.top);
    SelectObject(hdc, oldp);
    let _ = DeleteObject(HGDIOBJ(dash.0));
}

/// 一条曲线本体：Diagonal 走 art::Curve 求值（与 bridge 的 DiagonalCurve 同口径），
/// Flat 按控制点折线（插点切线恒 0 = 直线段，和 C++ FlatCurve 的线性段同形）。
unsafe fn paint_curve_line(
    hdc: HDC, plot: &RECT,
    diag: bool, pts: Option<&Vec<f64>>, col: u32, width: i32,
) {
    let pw = plot.right - plot.left;
    let ph = plot.bottom - plot.top;
    if pw <= 0 || ph <= 0 { return; }
    let mapx = |x: f64| plot.left + (x.clamp(0.0, 1.0) * pw as f64).round() as i32;
    let mapy = |y: f64| plot.bottom - (y.clamp(0.0, 1.0) * ph as f64).round() as i32;
    let n = (pw as usize).max(2);
    if diag {
        let cv = crate::art::Curve::from_points(&seq_from(pts, diag), 1000);
        let mut prev: Option<(i32, i32)> = None;
        for i in 0..=n {
            let t = i as f64 / n as f64;
            let cur = (mapx(t), mapy(cv.get_val(t)));
            if let Some((x0, y0)) = prev { line(hdc, col, width, x0, y0, cur.0, cur.1); }
            prev = Some(cur);
        }
    } else {
        // FlatCurve：画笔走引擎同源求值（stage_ops.cpp FlatCurve 的逐行移植）——
        // 插点带 0.35 切线时算子出的是平滑贝塞尔段，画笔必须同一条脸，
        // 否则「画的是折线、确定是曲线」两张皮。
        let poly = flat_curve_samples(&seq_from(pts, diag));
        let mut prev: Option<(i32, i32)> = None;
        for i in 0..=n {
            let t = i as f64 / n as f64;
            let cur = (mapx(t), mapy(interp_polyline(&poly, t)));
            if let Some((x0, y0)) = prev { line(hdc, col, width, x0, y0, cur.0, cur.1); }
            prev = Some(cur);
        }
    }
}

/// C++ FlatCurve 求值的画笔同源移植（stage_ops.cpp `FlatCurve`：
/// ctrlpoints_set + PolyCurveData::AddPolygons + getVal 逐行对应，periodic=true，
/// 与 hsl_core / defringe 的构造口径一致）。
/// 输入为序列化点列（首 type=1.0，后接每点 x,y,tanL,tanR，x 升序），
/// 输出为按引擎口径细分好的多段线（x 升序、末尾延伸到 x=3 的钳制尾巴），
/// 画笔用 interp_polyline 查值即可与算子逐像素同形。
fn flat_curve_samples(seq: &[f64]) -> Vec<(f64, f64)> {
    const PP_N: f64 = 1000.0;
    const IDENTITY: f64 = 0.5;
    let step = 4usize;
    let n = seq.len().saturating_sub(1) / step;
    if n == 0 {
        return vec![(0.0, IDENTITY), (1.0, IDENTITY)];
    }
    let mut xa: Vec<f64> = (0..n).map(|k| seq[1 + k * step]).collect();
    let mut ya: Vec<f64> = (0..n).map(|k| seq[2 + k * step]).collect();
    let mut lta: Vec<f64> = (0..n).map(|k| seq[3 + k * step]).collect();
    let mut rta: Vec<f64> = (0..n).map(|k| seq[4 + k * step]).collect();
    // 恒等（全部 y==identityValue）：引擎 FCT_Empty，getVal 恒返 identityValue。
    if ya.iter().all(|v| (v - IDENTITY).abs() <= 1e-7) {
        return vec![(0.0, IDENTITY), (1.0, IDENTITY)];
    }
    // periodic：首点回绕出第 N+1 个采样点（引擎 ctor 的 x[N]=p[1]+1 那一段）。
    xa.push(xa[0] + 1.0);
    ya.push(ya[0]);
    lta.push(lta[0]);
    rta.push(rta[0]);
    let segs = xa.len() - 1;
    // 每段拆成线性/贝塞尔小段（sx/sy 顶点序 + slin 线性标记 + sl 弦长）。
    let mut sx: Vec<f64> = Vec::new();
    let mut sy: Vec<f64> = Vec::new();
    let mut slin: Vec<bool> = Vec::new();
    let mut sl: Vec<f64> = Vec::new();
    let mut total = 0.0f64;
    let chord = |ax: f64, ay: f64, bx: f64, by: f64| ((bx - ax) * (bx - ax) + (by - ay) * (by - ay)).sqrt();
    for i in 0..segs {
        let (x0, y0, x1, y1) = (xa[i], ya[i], xa[i + 1], ya[i + 1]);
        let start_lin = rta[i] == 0.0 || y0 == y1;
        let end_lin = lta[i + 1] == 0.0 || y0 == y1;
        if start_lin && end_lin {
            sx.push(x0); sy.push(y0);
            sx.push(x1); sy.push(y1);
            slin.push(true);
            let l = chord(sx[sx.len() - 2], sy[sy.len() - 2], x1, y1);
            sl.push(l); total += l;
        } else {
            let mut xp1 = x0;
            if !start_lin { xp1 = (x1 - x0) * rta[i] + x0; }
            let mut xp3 = x1;
            if !end_lin { xp3 = (x0 - x1) * lta[i + 1] + x1; }
            let xp2 = (xp1 + xp3) / 2.0;
            let yp2 = (y0 + y1) / 2.0;
            if rta[i] + lta[i + 1] > 1.0 { xp1 = xp2; xp3 = xp2; }
            if start_lin {
                sx.push(x0); sy.push(y0);
                sx.push(xp2); sy.push(yp2);
                slin.push(true);
                let l = chord(x0, y0, xp2, yp2);
                sl.push(l); total += l;
            } else {
                sx.push(x0); sy.push(y0);
                sx.push(xp1); sy.push(y0);
                let l0 = chord(x0, y0, xp1, y0);
                sx.push(xp2); sy.push(yp2);
                slin.push(false);
                let l1 = chord(xp1, y0, xp2, yp2);
                sl.push(l0 + l1); total += l0 + l1;
            }
            if end_lin {
                sx.push(xp2); sy.push(yp2);
                sx.push(x1); sy.push(y1);
                slin.push(true);
                let l = chord(xp2, yp2, x1, y1);
                sl.push(l); total += l;
            } else {
                sx.push(xp2); sy.push(yp2);
                sx.push(xp3); sy.push(y1);
                let l0 = chord(xp2, yp2, xp3, y1);
                sx.push(x1); sy.push(y1);
                slin.push(false);
                let l1 = chord(xp3, y1, x1, y1);
                sl.push(l0 + l1); total += l0 + l1;
            }
        }
    }
    // 顶点序 → 多段线：线性小段直落端点；贝塞尔小段按弧长占比细分（二次贝塞尔）。
    let mut poly: Vec<(f64, f64)> = Vec::new();
    let mut j = 0usize;
    poly.push((sx[0], sy[0]));
    for i in 0..sl.len() {
        if slin[i] {
            j += 1;
            poly.push((sx[j], sy[j]));
            j += 1;
        } else {
            let mut nbr = ((PP_N * sl[i]) / total.max(1e-9)).round() as usize;
            if nbr < 2 { nbr = 2; }
            let inc = 1.0 / (nbr - 1) as f64;
            let (x1, y1) = (sx[j], sy[j]); j += 1;
            let (x2, y2) = (sx[j], sy[j]); j += 1;
            let (x3, y3) = (sx[j], sy[j]); j += 1;
            for k in 1..nbr {
                let t = k as f64 * inc;
                let tr = 1.0 - t;
                let tr2t = tr * 2.0 * t;
                poly.push((tr * tr * x1 + tr2t * x2 + t * t * x3,
                           tr * tr * y1 + tr2t * y2 + t * t * y3));
            }
        }
    }
    poly.push((3.0, sy[j.saturating_sub(1)]));
    poly
}

/// 控制点：端点绿（x 锁死、不可删——ART 同款），抓着待删的画红，悬停/抓着加亮。
unsafe fn paint_curve_points(
    hdc: HDC, tk: &Tokens, s: &crate::theme::Skin, plot: &RECT,
    diag: bool, pts: Option<&Vec<f64>>,
    grab: Option<usize>, deleting: bool, pt: (i32, i32),
) {
    use crate::ui::palette::{BorderRole, Surface};
    let pw = plot.right - plot.left;
    let ph = plot.bottom - plot.top;
    if pw <= 0 || ph <= 0 { return; }
    let r = (3.5 * tk.k).round() as i32;
    let mapx = |x: f64| plot.left + (x.clamp(0.0, 1.0) * pw as f64).round() as i32;
    let mapy = |y: f64| plot.bottom - (y.clamp(0.0, 1.0) * ph as f64).round() as i32;
    let seq = seq_from(pts, diag);
    let step = if diag { 2usize } else { 4usize };
    let cnt = seq.len().saturating_sub(1) / step;
    for k in 0..cnt {
        let b = 1 + k * step;
        let x = mapx(seq[b]);
        let y = mapy(seq.get(b + 1).copied().unwrap_or(0.5));
        let cr = RECT { left: x - r, top: y - r, right: x + r, bottom: y + r };
        let hot = pt.0 >= cr.left && pt.0 <= cr.right && pt.1 >= cr.top && pt.1 <= cr.bottom;
        let endpoint = k == 0 || k + 1 == cnt;
        let col = if endpoint {
            cref(0x4C << 16 | 0xB0 << 8 | 0x58).0   // 端点：绿
        } else if Some(k) == grab && deleting {
            cref(0xE0 << 16 | 0x48 << 8 | 0x40).0   // 待删：红
        } else if hot || Some(k) == grab {
            s.accent(crate::ui::palette::AccentRole::Base)
        } else {
            s.surface(Surface::Raised)
        };
        glass::fill_round(hdc, &cr, r, r, col, 255);
        glass::stroke_round(hdc, &cr, r, s.border(BorderRole::Control), 1, 255);
    }
}

/// 曲线盒的坐标渐变条：左缘纵条 + 底部横条。mode 决定条的颜色口径：
/// 灰阶（Lum 档）/ 彩虹（Hue 档）/ 通道色（合框 RGB/Lab 的激活通道，
/// 黑→通道色，ART RGB Curves 同款）。
unsafe fn paint_curve_strips(
    hdc: HDC, tk: &Tokens, plot: &RECT, full: &RECT, strip: i32, x: CurveX, chn: Option<(u8, u8, u8)>,
) {
    let pw = plot.right - plot.left;
    let ph = plot.bottom - plot.top;
    let col_at = |t: f64, up: bool| -> u32 {
        if let Some((r, g, b)) = chn {
            let t = if up { 1.0 - t } else { t };
            let f = |c: u8| (c as f64 * t).round() as u32;
            (f(r) | f(g) << 8 | f(b) << 16) as u32
        } else {
            match x {
                CurveX::Lum => {
                    let v = (255.0 * (if up { 1.0 - t } else { t })).round() as u32;
                    (v << 16 | v << 8 | v) as u32
                }
                CurveX::Hue => {
                    // ART hslequalizer.cc 底条：7 点里程碑（i/6, hsv(0.5,0.6)）线性插值
                    let (r, g, b) = art_hsl_bar_color(t);
                    let c255 = |v: f64| (v * 255.0).round() as u32;
                    c255(r) | c255(g) << 8 | c255(b) << 16
                }
            }
        }
    };
    let _ = tk;
    // ART 口径：左条（输出轴）只在设了渐变的工具画——HSL/色相轴的左条
    // hslequalizer.cc 压根没设（空底），这里同样跳过，露出 Field 底。
    if x != CurveX::Hue {
        for i in 0..ph {
            let c = cref(col_at(i as f64 / ph as f64, true)).0;
            glass::fill_solid(hdc,
                &RECT { left: plot.left - strip, top: plot.top + i, right: plot.left, bottom: plot.top + i + 1 }, c);
        }
    }
    for i in 0..pw {
        let c = cref(col_at(i as f64 / pw as f64, false)).0;
        glass::fill_solid(hdc,
            &RECT { left: plot.left + i, top: plot.bottom + 1, right: plot.left + i + 1, bottom: full.bottom - 1 }, c);
    }
}

/// 控制点 x 序列（画色相竖柱用）：Flat 每点 4 数（x,y,tanL,tanR），首 token 是
/// 类型。周期曲线末尾补一根 x=1.0 的回绕柱（ART 编辑框两缘都有柱）；给不出
/// 点就退七点里程碑（i/6）。Diagonal 不画柱（那个画直方图）。
fn curve_point_xs(pts: Option<&Vec<f64>>) -> Vec<f64> {
    let mut xs = match pts {
        Some(seq) if seq.len() >= 5 => {
            let n = (seq.len() - 1) / 4;
            (0..n).map(|k| seq[1 + k * 4]).collect::<Vec<f64>>()
        }
        _ => (0..6).map(|i| i as f64 / 6.0).collect(),
    };
    if xs.last().copied().unwrap_or(1.0) < 1.0 {
        xs.push(1.0);
    }
    xs
}

/// 画一条多点曲线编辑器：左侧标签 + 编辑框 + 采样曲线 + 控制点。
/// 命中登记整块编辑框；拖动/加点/删点手势在 on_mouse_down/move/up（抓点制）。
#[allow(clippy::too_many_arguments)]
unsafe fn paint_curve_ctl(
    hdc: HDC, tk: &Tokens, s: &crate::theme::Skin, full: &RECT,
    label: &str, font: &HFONT, diag: bool, pts: Option<&Vec<f64>>,
    x: CurveX, hist: Option<&[u32; 256]>,
    grab: Option<usize>, deleting: bool,
    ui: &mut crate::ui::control::Ui, id: usize, pt: (i32, i32),
) {
    use crate::ui::palette::{TextRole};
    // 标签：空标签（如色调曲线卡）不预留宽度，否则左边空一大块。
    let lab_w = if label.is_empty() { 0 } else { (56.0 * tk.k).round() as i32 };
    if lab_w > 0 {
        let lr = RECT { left: full.left, top: full.top, right: full.left + lab_w, bottom: full.top + tk.ctrl_h() };
        crate::ui::paint_gdi::text(hdc, &lr, label, s.text(TextRole::Primary),
            *font, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS);
    }
    let strip = tk.px(10.0).max(6);
    let plot = RECT {
        left: full.left + lab_w + strip + tk.px(2.0),
        top: full.top + 2,
        right: full.right - 1,
        bottom: full.bottom - 1 - strip - tk.px(2.0),
    };
    let bars = if x == CurveX::Hue { curve_point_xs(pts) } else { Vec::new() };
    paint_curve_box(hdc, tk, s, &plot, x, hist, &bars);
    // 灰阶轴的单条曲线走 ART 青（皮肤 accent 在灰皮肤上就是灰线，看不清）；
    // 色相轴仍用主题 accent，和彩虹条同一支笔。灰阶/彩虹条最后画。
    let ink = if x == CurveX::Lum {
        CURVE_INK
    } else {
        s.accent(crate::ui::palette::AccentRole::Base)
    };
    paint_curve_line(hdc, &plot, diag, pts, ink, 2);
    paint_curve_points(hdc, tk, s, &plot, diag, pts, grab, deleting, pt);
    // 命中：整块编辑框登记为 Slider 角色（不铺底）。
    ui.add_front(id, crate::ui::control::Role::Slider,
        crate::ui::control::Variant::Plain, plot, crate::ui::control::State::default());
    paint_curve_strips(hdc, tk, &plot, full, strip, x, None);
}

/// 合框多通道曲线编辑器（ART 形式）：RGB 曲线 / HSL 均衡 / 亮度曲线的三条
/// 连续 curve 控件画进一个框——顶部一排通道切换圆片，框内叠画各通道曲线
/// （RGB/Lab 三条都画、各自通道色，激活通道全亮；HSL 只画激活通道），
/// 控制点只画激活通道的。HSL 框底铺竖向色相带 + 彩虹条。
/// 命中：编辑框登记到激活通道的 id（EP_CTL+base+chn），切换钮矩形存
/// `pane_chn_btns` 供 mouse down 查。
unsafe fn paint_curve_merged(
    hdc: HDC, tk: &Tokens, s: &crate::theme::Skin, full: &RECT,
    ctls: &[&'static PaneCtl], base: usize, n: usize, pane: usize, g: &mut Ed,
) {
    use crate::ui::palette::{AccentRole, BorderRole, Surface, TextRole};
    let sec = ctls[base].section;
    let chip_h = tk.ctrl_h();
    // 通道切换圆片：激活 = 主题色实底 + 反差字，未激活 = 透明 + Hair 边 + 次文色。
    let cw = (30.0 * tk.k).round() as i32;
    let mut btns = [RECT::default(); 3];
    let mut cx = full.left;
    let chn = *g.pane_curve_chn.get(&base).unwrap_or(&0) % n;
    for k in 0..n {
        let r = RECT { left: cx, top: full.top, right: cx + cw, bottom: full.top + chip_h };
        btns[k] = r;
        let active = k == chn;
        let st = crate::ui::control::State { hover: over(&r, g.pt.0, g.pt.1), ..Default::default() };
        if active {
            let rr = tk.radius(r.bottom - r.top);
            glass::fill_round(hdc, &r, rr, rr, s.accent(AccentRole::Base), 255);
            crate::ui::paint_gdi::text(hdc, &r, curve_chn_label(sec, k),
                s.text(TextRole::Primary), g.font_b,
                DT_CENTER | DT_SINGLELINE | DT_VCENTER);
        } else {
            let rr = tk.radius(r.bottom - r.top);
            if st.hover {
                glass::fill_round(hdc, &r, rr, rr, s.tint_on(s.surface(Surface::Field), 0.35), 255);
            }
            glass::stroke_round(hdc, &r, rr, s.border(BorderRole::Hair), 1, 255);
            crate::ui::paint_gdi::text(hdc, &r, curve_chn_label(sec, k),
                s.text(TextRole::Secondary), g.font,
                DT_CENTER | DT_SINGLELINE | DT_VCENTER);
        }
        cx += cw + tk.px(6.0);
    }
    g.pane_chn_btns.insert(base, btns);
    // 编辑框：圆片行下方一直铺到卡底。
    let strip = tk.px(10.0).max(6);
    let plot = RECT {
        left: full.left + strip + tk.px(2.0),
        top: full.top + chip_h + tk.px(6.0),
        right: full.right - 1,
        bottom: full.bottom - 1 - strip - tk.px(2.0),
    };
    let x = if sec == "HSL Equalizer" { CurveX::Hue } else { CurveX::Lum };
    // 色相柱只归 HSL（柱位跟激活通道的控制点走，图 4 的 ART 形式）；直方图
    // 剪影只归灰阶轴（RGB 曲线/亮度曲线——ART 同款）。
    let bars = if x == CurveX::Hue {
        curve_point_xs(g.pane_curves[pane].get(base + chn).and_then(|c| c.as_ref()))
    } else {
        Vec::new()
    };
    let hist = if x == CurveX::Lum { Some(&g.curve_hist) } else { None };
    paint_curve_box(hdc, tk, s, &plot, x, hist, &bars);
    // 各通道曲线：RGB/Lab 叠画三条（激活全亮、未激活压暗），HSL 只画激活。
    let overlay_all = sec != "HSL Equalizer";
    // 叠画顺序：未激活先画、激活的最后画——三条恒等曲线重合时，激活那条不被盖住。
    let order: Vec<usize> = if overlay_all {
        (0..n).filter(|k| *k != chn).chain(std::iter::once(chn)).collect()
    } else {
        vec![chn]
    };
    for k in order {
        let active = k == chn;
        if !overlay_all && !active {
            continue;
        }
        let diag = matches!(ctls[base + k].kind, PaneKind::Curve { diag: true });
        let pts = g.pane_curves[pane].get(base + k).and_then(|c| c.as_ref());
        let (r, gg, b) = curve_chn_color(sec, k);
        let base_col = (r as u32) | (gg as u32) << 8 | (b as u32) << 16;
        let col = if overlay_all {
            if active { base_col } else { theme::mix(s.surface(Surface::Field), base_col, 0.45) }
        } else {
            s.accent(AccentRole::Base)
        };
        if sec == "HSL Equalizer" && !diag && active {
            // HSL：曲线本体照 ART colorForValue 动态上色（hslequalizer.cc
            // callerId 1/2/3）——H=色相偏移预览、S=饱和度预览、L=明度预览，
            // 颜色跟着曲线值走，恒等时就是那条 ART 彩虹线。
            let poly = flat_curve_samples(&seq_from(pts, diag));
            let pw = plot.right - plot.left;
            let ph = plot.bottom - plot.top;
            let n = (pw as usize).max(2);
            let mut prev: Option<(i32, i32)> = None;
            for i in 0..=n {
                let t = i as f64 / n as f64;
                let yv = interp_polyline(&poly, t).clamp(0.0, 1.0);
                let (fr, fg, fb) = match k {
                    0 => {
                        let mut h = (yv - 0.5) * 0.3 + t;
                        if h > 1.0 { h -= 1.0; } else if h < 0.0 { h += 1.0; }
                        art_hsv2rgb01(h, 0.5, 0.6)
                    }
                    1 => art_hsv2rgb01(t, yv, 0.6),
                    _ => art_hsv2rgb01(t, 0.5, 0.6 + (yv - 0.5) * 0.2),
                };
                let cur = (plot.left + (t * pw as f64).round() as i32,
                    plot.bottom - (yv * ph as f64).round() as i32);
                if let Some((x0, y0)) = prev {
                    let c255 = |v: f64| (v * 255.0).round() as u32;
                    let c = c255(fr) | c255(fg) << 8 | c255(fb) << 16;
                    line(hdc, cref(c).0, 2, x0, y0, cur.0, cur.1);
                }
                prev = Some(cur);
            }
            continue;
        }
        paint_curve_line(hdc, &plot, diag, pts, col, if active { 2 } else { 1 });
    }
    // 控制点：只画激活通道的（ART 同款）。
    let diag = matches!(ctls[base + chn].kind, PaneKind::Curve { diag: true });
    let pts = g.pane_curves[pane].get(base + chn).and_then(|c| c.as_ref());
    let grab = g.pane_curve_grab
        .filter(|(ci, _, _)| *ci == base + chn)
        .map(|(_, idx, _)| idx);
    let deleting = g.pane_curve_grab
        .filter(|(ci, _, _)| *ci == base + chn)
        .map(|(_, _, d)| d)
        .unwrap_or(false);
    paint_curve_points(hdc, tk, s, &plot, diag, pts, grab, deleting, g.pt);
    // 命中：编辑框登到激活通道的 id，拖动直接落在那路的曲线槽上。
    g.pane_ui.add_front(EP_CTL + base + chn, crate::ui::control::Role::Slider,
        crate::ui::control::Variant::Plain, plot, crate::ui::control::State::default());
    // 条：HSL = 彩虹（x 轴是色相）；RGB/Lab = 黑→激活通道色（ART 同款）。
    let chn_col = if sec == "HSL Equalizer" { None } else { Some(curve_chn_color(sec, chn)) };
    let cx = if sec == "HSL Equalizer" { CurveX::Hue } else { CurveX::Lum };
    paint_curve_strips(hdc, tk, &plot, full, strip, cx, chn_col);
}

/// 曲线控制点序列：调用方给了就用，没给用默认（含首 type token）。
fn seq_from(pts: Option<&Vec<f64>>, diag: bool) -> Vec<f64> {
    let mut seq = pts.cloned().unwrap_or_else(|| curve_default(diag));
    if seq.len() < 3 { seq = curve_default(diag); }
    seq
}

/// 折线插值：给一组按 x 排序的 (x,y)，返回 t 处的 y。
fn interp_polyline(pts: &[(f64, f64)], x: f64) -> f64 {
    if pts.is_empty() { return x; }
    if pts.len() == 1 { return pts[0].1; }
    for w in pts.windows(2) {
        if x >= w[0].0 && x <= w[1].0 {
            let h = (w[1].0 - w[0].0).max(1e-9);
            let f = (x - w[0].0) / h;
            return w[0].1 + f * (w[1].1 - w[0].1);
        }
    }
    if x < pts[0].0 { pts[0].1 } else { pts[pts.len() - 1].1 }
}

/// 曲线控件的默认点序列：优先控件自带 `curve_def`（去雾强度/去紫边色相这类
/// ART 默认非恒等的曲线），否则 FCT_Linear 标记（init>=0.5 且 Flat）给 `[0.0]`，
/// 再否则恒等默认点列。
fn ctl_curve_default(t: &PaneCtl) -> Vec<f64> {
    let diag = matches!(t.kind, PaneKind::Curve { diag: true });
    if !t.curve_def.is_empty() {
        t.curve_def.to_vec()
    } else if t.init >= 0.5 && !diag {
        vec![0.0] // FCT_Linear 恒等
    } else {
        curve_default(diag)
    }
}

/// 按控件表初始化一条页的曲线点：曲线控件给默认序列，其余 None。
fn pane_curve_init(pane: usize) -> Vec<Option<Vec<f64>>> {
    pane_ctls(pane).iter().map(|t| match t.kind {
        PaneKind::Curve { .. } => Some(ctl_curve_default(t)),
        _ => None,
    }).collect()
}

fn pane_cards(pane: usize) -> &'static [PaneCard] {
    match pane {
        0 => TAB_EXP,
        1 => TAB_DET,
        2 => TAB_COL,
        3 => TAB_FX,
        _ => &[],
    }
}

/// 默认折叠的卡：卡片自带标记（ACR 把高级工具收在里层），曲线卡同样默认收起。
fn default_folded(pane: usize) -> Vec<bool> {
    pane_cards(pane).iter().map(|card| {
        card.folded || card.ctls.iter().any(|t| t.kind.is_curve())
    }).collect()
}

/// 展开成扁平控件表（绘制与事件都按这个序号）。
fn pane_ctls(pane: usize) -> Vec<&'static PaneCtl> {
    pane_cards(pane).iter().flat_map(|c| c.ctls.iter()).collect()
}

/// 卡上有没有控件出了效果（滑杆/勾选/下拉偏离初值，或曲线偏离默认点列）。
/// 卡电源开关用它决定要不要重算一帧：空卡开关不动图。
fn card_diverges(g: &Ed, pane: usize, card_ix: usize) -> bool {
    let cards = pane_cards(pane);
    let Some(card) = cards.get(card_ix) else { return false };
    let base = cards[..card_ix].iter().map(|c| c.ctls.len()).sum::<usize>();
    let ctls = pane_ctls(pane);
    let _ = &ctls;
    card.ctls.iter().enumerate().any(|(j, t)| {
        if t.kind.is_curve() {
            let default = ctl_curve_default(t);
            g.pane_curves[pane].get(base + j).and_then(|c| c.as_ref())
                .map(|c| c.as_slice() != default.as_slice())
                .unwrap_or(false)
        } else {
            (g.pane_vals[pane].get(base + j).copied().unwrap_or(t.init) - t.init).abs() > 1e-9
        }
    })
}

/// 把某一页当前的所有控件值拼成一段内存 `.arp` 文本。
/// 同一个段的多条控件落进同一段（后写覆盖先写），其余键由 `section_defaults` 补齐；
/// 段首统一 `Enabled=true`。Pick/Check 的值按选项序号 / 0-1 写回真实键。
/// `card_off` 是卡电源表（ART 卡头 ⏻，下标=卡序号）：关掉的卡整段不进 arp。
fn pane_arp_text(pane: usize, vals: &[f64], curves: &[Option<Vec<f64>>], card_off: &[bool]) -> String {
    let ctls = pane_ctls(pane);
    if ctls.is_empty() {
        return String::new();
    }
    // 卡电源：关掉的卡里任何段都不落（Enabled 都不写，算子整体跳过）。
    let sec_off = |sec: &str| -> bool {
        pane_cards(pane).iter().enumerate()
            .find(|(_, c)| c.ctls.iter().any(|t| t.section == sec))
            .map(|(ix, _)| !card_off.get(ix).copied().unwrap_or(true))
            .unwrap_or(false)
    };
    // 段的稳定顺序：按首次出现，避免 HashMap 乱序。Info 控件 section 为空，跳过。
    let mut sections: Vec<&str> = Vec::new();
    for t in &ctls {
        if t.section.is_empty() {
            continue;
        }
        if !sections.contains(&t.section) {
            sections.push(t.section);
        }
    }
    // 一张卡只要所有控件都在初值，就整段不写（等价于 Enabled=false）。
    // 否则像「黑白」这种默认就把 mixer 铺成 43/33/30 的卡，用户只是路过特效页
    // 碰了别的一下，整图就被强行转灰度；「暗角」等默认幅度不为 0 的卡同理。
    let ctl_diverges = |i: usize, t: &PaneCtl| -> bool {
        if t.kind.is_curve() {
            let default = ctl_curve_default(t);
            curves.get(i).and_then(|c| c.as_ref())
                .map(|c| c.as_slice() != default.as_slice())
                .unwrap_or(false)
        } else {
            vals.get(i).copied().unwrap_or(t.init) != t.init
        }
    };
    let mut out = String::new();
    for sec in sections {
        // 卡电源关着：整段不进（在 diverge 闸之前，关卡连 Enabled 都不该出现）。
        if sec_off(sec) {
            continue;
        }
        // 段内任一控件偏离初值，整段才生效；否则跳过（黑白/暗角等卡默认非恒等，
        // 不能无条件 Enabled=true）。
        if !ctls.iter().enumerate().any(|(i, t)| t.section == sec && ctl_diverges(i, t)) {
            continue;
        }
        out.push('[');
        out.push_str(sec);
        out.push_str("]\nEnabled=true\n");
        let defs = section_defaults(sec);
        if !defs.is_empty() {
            for kv in defs.split(',') {
                out.push_str(kv);
                out.push('\n');
            }
        }
        // 标量键：槽位 -1 且未被向量键占用。
        let vec_keys: Vec<&str> = {
            let mut vk: Vec<&str> = ctls.iter()
                .filter(|t| t.section == sec && t.slot >= 0)
                .map(|t| t.key).collect();
            vk.dedup();
            vk
        };
        for (i, t) in ctls.iter().enumerate() {
            if t.section == sec && t.slot < 0 && !t.key.is_empty() && !vec_keys.contains(&t.key) {
                out.push_str(t.key);
                out.push('=');
                if t.kind.is_curve() {
                    // 曲线键：把控制点序列拼成 `1;x;y;...;`（Flat 为 4 数/点）。
                    let pts = curves.get(i).and_then(|c| c.as_ref())
                        .cloned().unwrap_or_else(|| ctl_curve_default(t));
                    for p in &pts {
                        out.push_str(&format!("{};", p));
                    }
                } else {
                    let v = vals.get(i).copied().unwrap_or(t.init);
                    out.push_str(&format_arp_val(t, v));
                }
                out.push('\n');
                // 双写键（ACR「颜色细节」一路驱动红绿/蓝黄色度）：同段同值。
                if let Some(twin) = t.twin {
                    out.push_str(twin);
                    out.push('=');
                    out.push_str(&format_arp_val(t, vals.get(i).copied().unwrap_or(t.init)));
                    out.push('\n');
                }
            }
        }
        // 向量键：同段同 key 的分量按 slot 升序拼成 `key=v0;v1;v2;`。
        for vk in vec_keys {
            let mut parts: Vec<(i16, String)> = ctls.iter().enumerate()
                .filter(|(_, t)| t.section == sec && t.key == vk && t.slot >= 0)
                .map(|(i, t)| {
                    let v = vals.get(i).copied().unwrap_or(t.init);
                    (t.slot, format_arp_val(t, v))
                })
                .collect();
            parts.sort_by_key(|p| p.0);
            out.push_str(vk);
            out.push('=');
            for (_, s) in parts {
                out.push_str(&s);
                out.push(';');
            }
            out.push('\n');
        }
    }
    out
}

/// 把四页参数拼成**一份** arp 文本：各页 `pane_arp_text` 的段名天然不冲突，
/// 直接顺序拼接即可。`Arp::parse` 用 HashMap 存段（同名后者覆盖），
/// `try_gpu_ops` 按硬编码的 ART 物理顺序取段、根本不管段在文本里的先后，
/// 所以「四页叠加」在底层从来不需要——拼一份 arp、一次 try_gpu_ops、一次 run。
/// 返回 (文本, 是否任一段被启用)。
fn render_all_arp_text(
    vals: &[Vec<f64>],
    curves: &[Vec<Option<Vec<f64>>>],
    card_on: &[Vec<bool>],
) -> (String, bool) {
    let n = EP_TAB_NAMES.len().min(vals.len()).min(curves.len()).min(card_on.len());
    let mut out = String::new();
    let mut any = false;
    for p in 0..n {
        if pane_ctls(p).is_empty() {
            continue;
        }
        let txt = pane_arp_text(p, &vals[p], &curves[p], &card_on[p]);
        if !txt.is_empty() {
            any = true;
            out.push_str(&txt);
        }
    }
    (out, any)
}

/// 下拉索引 → ART 认的枚举文本。只有算子按字符串判分支的键才映射；
/// 其余（数值型下拉）写索引，art_stages 侧 sec_i32 直接读。
fn pick_arp_text(section: &str, key: &str, idx: usize) -> Option<&'static str> {
    match (section, key) {
        // 方法下拉照 ART gui/sharpening.cc:64-66 的顺序（USM/RLD；PSF 要外部
        // 内核文件不铺）。值写 procparams 的字符串，art_stages 按 contains 判分支。
        ("Sharpening", "method") => Some(match idx { 0 => "USM", _ => "RLD" }),
        // 降噪：模式走 sec_bool（映射成 true/false），色彩空间/色彩方法走 sec_str。
        ("Denoise", "aggressive") => Some(if idx >= 1 { "true" } else { "false" }),
        ("Denoise", "colorspace") => Some(if idx >= 1 { "Lab" } else { "RGB" }),
        ("Denoise", "chrominancemethod") => Some(if idx >= 1 { "Automatic" } else { "Manual" }),
        // 顺序与 ART colorcorrection.cc 一致：Combined/Jzazbz/RGB/HSL。
        // LUT 档撤掉（引擎 mode==5 直接 return，没有 CLUT 解释器，摆了也不生效）。
        ("ColorCorrection", "mode_1") => Some(match idx {
            1 => "Jzazbz", 2 => "RGB", 3 => "HSL", _ => "Combined",
        }),
        // 预设名与滤镜名必须与 bridge 的 computeBWMixerConstants 表逐字一致（大小写敏感）。
        ("Black & White", "setting") => Some(match idx {
            1 => "Panchromatic", 2 => "HyperPanchromatic", 3 => "LowSensitivity",
            4 => "HighSensitivity", 5 => "Orthochromatic", 6 => "HighContrast",
            7 => "Luminance", 8 => "Landscape", 9 => "Portrait", 10 => "InfraRed",
            11 => "RGB-Abs", _ => "Custom", // 0=自定义：不命中预设表，mixer 滑杆生效
        }),
        ("Black & White", "filter") => Some(match idx {
            1 => "Red", 2 => "Orange", 3 => "Yellow", 4 => "YellowGreen",
            5 => "Green", 6 => "Cyan", 7 => "Blue", 8 => "Purple", _ => "None",
        }),
        // 平滑模式：下拉显示序照 gui/smoothing.cc:259-269（引导/高斯/辉光/NL/
        // 小波/运动/镜头/噪声/光晕），写值按 smoothing.cc:197 的 idx2mode 映射回
        // procparams 枚举（GUIDED,GAUSSIAN,GLOW,NLMEANS,MOTION,LENS,NOISE,
        // HALATION,WAVELETS）。此前下标直写导致选中项与实际算子错位。
        ("Smoothing", "mode_1") => Some(match idx {
            0 => "0", 1 => "1", 2 => "2", 3 => "3", 4 => "8",
            5 => "4", 6 => "5", 7 => "6", _ => "7",
        }),
        // 去雾模式：RGB / 亮度（gui/dehaze.cc:74-79 的下拉），键是布尔。
        ("Dehaze", "luminance") => Some(if idx >= 1 { "true" } else { "false" }),
        _ => None,
    }
}

/// 控件值 → arp 文本值：Pick / Check 转成 ART 认的字符串，Slide 直接写数。
fn format_arp_val(t: &PaneCtl, v: f64) -> String {
    match t.kind {
        PaneKind::Check => {
            if v >= 0.5 { "true".to_string() } else { "false".to_string() }
        }
        PaneKind::Pick { .. } => {
            let idx = v.round().max(0.0) as usize;
            match pick_arp_text(t.section, t.key, idx) {
                Some(s) => s.to_string(),
                None => format!("{}", idx),
            }
        }
        _ => format!("{}", v),
    }
}


/// 预览出图尺寸：照 ART 的 setPreviewScale 思路，出图分辨率跟随当前显示缩放，
/// 而不是固定 1100px 长边。fit 时 ≈ 画布像素尺寸（清晰、算子开销可控），
/// 1:1 / 放大时封顶到原图分辨率（真全尺寸，不再拉伸 1100px 发虚）。
/// 下限 640px 长边（ART improccoordinator.cc:782 同款思路：过小放大回去也糊）。
fn preview_target_wh(g: &Ed, _cv: RECT) -> (u32, u32) {
    // **不要改回恒等全分辨率。** 拖动滑杆时每一帧预览都要跑整条 GPU 链；
    // 全幅在 32MP（8000×4000）下单帧实测 867ms，鼠标一动就是几十次提交，
    // 几帧就填满 TdrDelay（本机 8 秒）→ device removed（0x887A0006）→
    // 画面变黑、此后再也编辑不了。这就是「任何滑杆一拖就崩」的直接原因。
    //
    // 预览只需要"屏幕显示得下的像素"：封顶 4MP（约 2828×1414，比 2560 宽
    // 的画布还多一点），单帧降到 ~100ms，队列不再积压。
    // 松手 commit 仍走 `render_all_panes_bgra` 的全分辨率，最终画质不受影响；
    // 只是拖动过程中的临时画面按显示尺寸算，本来也看不出差别。
    const PREVIEW_MAX_PIX: u64 = 4_000_000;
    let (w, h) = (g.iw.max(1) as u64, g.ih.max(1) as u64);
    if w * h <= PREVIEW_MAX_PIX {
        return (w as u32, h as u32);
    }
    let s = (PREVIEW_MAX_PIX as f64 / (w as f64 * h as f64)).sqrt();
    (
        ((w as f64 * s).round() as u32).max(1),
        ((h as f64 * s).round() as u32).max(1),
    )
}

/// 这一次预览要的尺寸档。恒等于全尺寸——编辑调整一律用全分辨率，
/// 重算子（曝光/白平衡/曲线…）都在 GPU 上跑，不再为拖动单独降采样。
fn preview_targets(g: &Ed, cv: RECT) -> (u32, u32) {
    preview_target_wh(g, cv)
}

/// 预览底图缓存：全分辨率，按基准 Arc 身份判命中。
/// 基准用 Arc 身份判：commit 把同一个 Arc 还回来，缓存继续有效；
/// 换图/撤销/旋转走 set_img 会清缓存。
#[derive(Default)]
struct SmallPair {
    full: Option<(Arc<RgbaImage>, (u32, u32), Arc<RgbaImage>)>,
}

impl SmallPair {
    /// 取当前要用的底图。`full` 是目标尺寸（可能小于基准，见 `preview_target_wh`）。
    fn get(&mut self, base: &Arc<RgbaImage>, full: (u32, u32)) -> Arc<RgbaImage> {
        let hit = self.full.as_ref().is_some_and(|(c, wh, _)| Arc::ptr_eq(c, base) && *wh == full);
        if !hit {
            let s = if (full.0, full.1) == (base.width(), base.height()) {
                // 尺寸相同（小图，或 1:1 时刚好够）：零拷贝共引用，不深拷一张。
                base.clone()
            } else {
                // 拖动预览用的降采样底图。基准不变时按 Arc 身份命中，
                // 整段拖动只付一次缩放钱（32MP→4MP 约几十毫秒）。
                Arc::new(image::imageops::resize(
                    base.as_ref(),
                    full.0,
                    full.1,
                    image::imageops::FilterType::Triangle,
                ))
            };
            self.full = Some((base.clone(), full, s));
        }
        self.full.as_ref().unwrap().2.clone()
    }

    /// 全清（换图 / 撤销 / 旋转这类"基准换了"的时刻）。
    fn clear(&mut self) {
        self.full = None;
    }
}


/// 按「实际渲染尺寸 / 原图尺寸」缩空间算子的半径。
///
/// 纹理强化的 `detailthreshold`、锐化的 `sigma` 都是**固定像素数**，与图像尺寸无关。
/// 预览跑在降采样图上时，同一个半径的相对尺度会放大十几倍——186MP 的图降到 4MP
/// 是 14 倍——噪点被拉成满屏漩涡（2026-11-26 用户实测截图）。这里按比例缩回去；
/// 缩到半径不足 1 像素时纹理那段整段跳过（见 `record_texture_boost`），
/// 于是 fit 视图下看不到纹理预览，放大到 100% 时块是原像素、语义正确。
fn scale_spatial_ops(ops: &mut [crate::gpu_session::Op], scale: f32) {
    if scale >= 0.999 {
        return;
    }
    let s = scale.max(0.01);
    for op in ops.iter_mut() {
        match op {
            crate::gpu_session::Op::TextureBoost { detail, .. } => *detail *= s,
            crate::gpu_session::Op::Sharpen { sigma, .. } => *sigma *= s,
            _ => {}
        }
    }
}

/// 四页参数的 BGRA 快速路：把 base + 全部四页参数**合并成一份 arp、一次 GPU 链**跑完。
/// 供预览线用——拖动当前页时仍带上其它已调页的效果，保证「拖动所见 = 松手所得」。
/// 底层 `try_gpu_ops` 本身就是跨页的 ART 物理顺序，四页不再逐页叠加（那会多趟
/// run + 页间线性域往返 + 顺序与 ART 不符），而是拼一份 arp 一次跑。
fn render_all_panes_bgra(
    base: &RgbaImage,
    vals: &[Vec<f64>],
    curves: &[Vec<Option<Vec<f64>>>],
    card_on: &[Vec<bool>],
    tile: bool,
    spatial_scale: f32,
) -> Option<(u32, u32, Vec<u8>)> {
    let (txt, any) = render_all_arp_text(vals, curves, card_on);
    if !any {
        return None;
    }
    let (w, h) = (base.width(), base.height());
    let arp = crate::art_stages::Arp::parse(&txt);
    let mut ops = crate::art_stages::try_gpu_ops(&arp);
    let (rw, rh) = if tile {
        crate::gpu_session::current_image()
            .map(|i| (i.w, i.h))
            .unwrap_or((w, h))
    } else {
        (w, h)
    };
    scale_spatial_ops(&mut ops, spatial_scale);
    // GPU 权威模式：结果直接留在显存（run_gpu 内部 set_current），显示链下一帧
    // 从 current_image 采样。返回空像素表示"没有 CPU 整图要贴"——这样拖动预览
    // 不再每帧 readback 一整幅、也不再攒 pane_out/LAST_PANE_PREVIEW/PREV_OUT 副本。
    if gpu_authoritative() {
        // 预览可能跑在降采样底图上（见 preview_target_wh）：显存基准必须跟着
        // 这一份走，否则 run_gpu 仍按显存里的全幅基准算，降采样等于没做。
        //
        // 视口块例外（超限图）：显存里那份"可见段原像素"才是基准，`base` 是整幅
        // 缩略，传上去会把块顶掉、画面塌成缩略图。块由 paint 维护，这里只跑链。
        if !tile && !ensure_gpu_base(base) {
            return None;
        }
        let t = std::time::Instant::now();
        let r = crate::gpu_session::run_gpu(&ops);
        let ms = t.elapsed().as_millis();
        return match r {
            Ok(_) => {
                // 只在慢到可疑时记一行：拖动预览每帧都写盘会把磁盘打成瓶颈。
                if ms >= 150 {
                    gpu_log(&format!("pane run_gpu {rw}x{rh} ops={} {ms}ms", ops.len()));
                }
                Some((rw, rh, Vec::new()))
            }
            Err(e) => {
                gpu_log(&format!("pane run_gpu {rw}x{rh} ops={} {ms}ms FAIL {e}", ops.len()));
                None
            }
        };
    }
    // 基准的 BGRA 由 gpu_session 按数据指针缓存：拖动时基准不变，只转一次。
    let cur = crate::gpu_session::base_bgra(base.as_raw(), w, h);
    match crate::gpu_session::run(cur.as_slice(), w, h, &ops) {
        Ok(v) => Some((w, h, v)),
        Err(e) => { eprintln!("编辑链 GPU 预览失败（无 CPU 兜底）: {e}"); None }
    }
}

/// 统一渲染出口：把「基准 + 全部四页参数」合并成一份 arp、一次 GPU 链，
/// 产出最终 img。这是「参数权威」模型的核心——任意时刻的图都等于这个函数的结果，
/// 撤销/重做/正常 commit 最终都落到它。纯函数，可在后台线程调用。
/// 四页只是 UI 分组，底层 `try_gpu_ops` 本就按 ART 物理顺序一次跑完，无需逐页叠加。
/// 四页全默认时 `render_all_panes` 只是把基准原样拷贝一份；这条出口直接把基准的
/// Arc 还回去（零拷贝）。撤销回默认参数、进右栏后点「重置」都会走到。
fn render_all_panes_arc(
    base: &Arc<RgbaImage>,
    vals: &[Vec<f64>],
    curves: &[Vec<Option<Vec<f64>>>],
    card_on: &[Vec<bool>],
) -> Arc<RgbaImage> {
    let (txt, any) = render_all_arp_text(vals, curves, card_on);
    if !any {
        return base.clone();
    }
    Arc::new(render_all_txt(base, &txt))
}

fn render_all_panes(
    base: &RgbaImage,
    vals: &[Vec<f64>],
    curves: &[Vec<Option<Vec<f64>>>],
    card_on: &[Vec<bool>],
) -> RgbaImage {
    let (txt, any) = render_all_arp_text(vals, curves, card_on);
    if !any {
        return base.clone();
    }
    render_all_txt(base, &txt)
}

/// 一份已经拼好的 arp 文本 → 出图。`render_all_panes` / `_arc` 的共用下半段。
fn render_all_txt(base: &RgbaImage, txt: &str) -> RgbaImage {
    let (w, h) = (base.width(), base.height());
    let npix = (w as usize) * (h as usize);
    let bgra = crate::gpu_session::base_bgra(base.as_raw(), w, h);
    let arp = crate::art_stages::Arp::parse(txt);
    let ops = crate::art_stages::try_gpu_ops(&arp);
    let out = match crate::gpu_session::run(bgra.as_slice(), w, h, &ops) {
        Ok(v) => v,
        Err(e) => { eprintln!("编辑链 GPU 执行失败（无 CPU 兜底）: {e}"); return base.clone(); }
    };
    // 读回的 BGRA 就地换序成 RGBA，不再另开一整幅（省一趟 200MB 分配 + 拷贝）。
    let mut out = out;
    for q in out.chunks_exact_mut(4) {
        q.swap(0, 2);
    }
    image::RgbaImage::from_raw(w, h, out).unwrap_or_else(|| base.clone())
}

/// 右栏滑杆取值：和底坞 `slider_at` 同一算法（命中矩形按 pane_ui 查）。
/// 值域从控件自身的 PaneKind::Slide 取，不再写死。
fn pane_slider_at(g: &Ed, i: usize) -> Option<f64> {
    let t = pane_ctls(g.pane).get(i).copied()?;
    let (lo, hi, step) = match t.kind {
        PaneKind::Slide { lo, hi, step, .. } => (lo, hi, step),
        _ => return None,
    };
    let r = g
        .pane_ui
        .find(EP_CTL + i)
        .map(|k| g.pane_ui.controls[k].rect)?;
    let f = ((g.pt.0 - r.left) as f64 / (r.right - r.left).max(1) as f64).clamp(0.0, 1.0);
    let raw = lo + f * (hi - lo);
    Some(((raw / step).round() * step).clamp(lo, hi))
}

/// 合框曲线编辑器：这些段的三条连续 curve 控件合成一个编辑框（ART 的形式——
/// RGB 曲线 / HSL 均衡 / 亮度曲线都是一框多通道 + 通道切换钮，不是三条框）。
fn curve_merged_section(sec: &str) -> bool {
    matches!(sec, "RGB Curves" | "HSL Equalizer" | "Luminance Curve")
}

/// 曲线控件的方形绘布高度（ART 同款比例：绘布近正方形，边长随可用宽走，
/// 不再是扁长方形）。chips=true（合框）头顶还有一排通道切换圆片。
/// 口径与 paint_curve_ctl / paint_curve_merged 的绘布算式严格互补：
/// 高度 = 绘布宽 + 渐变条 + 焊缝（+圆片行），保证画出来的 plot 恰好方形。
/// ART hslequalizer.cc::hsv2rgb01 逐行移植：经验色相偏移 1/19（ART 原注释
/// "better visual match -- empirical"）+ Color::hsv2rgb01 标准 HSV→RGB。
/// 所有 HSL 编辑器的彩虹颜色（底条/曲线本体）一律走这里，不再自造 hsl 值。
fn art_hsv2rgb01(h: f64, s: f64, v: f64) -> (f64, f64, f64) {
    let t = h - 1.0 / 19.0;
    let h = if t < 0.0 { t + 1.0 } else if t > 1.0 { t - 1.0 } else { t };
    let f = h * 6.0;
    let i = f.floor();
    let frac = f - i;
    let p = v * (1.0 - s);
    let q = v * (1.0 - s * frac);
    let tt = v * (1.0 - s * (1.0 - frac));
    match (i as i64).rem_euclid(6) {
        0 => (v, tt, p),
        1 => (q, v, p),
        2 => (p, v, tt),
        3 => (p, q, v),
        4 => (tt, p, v),
        _ => (v, p, q),
    }
}

/// ART hslequalizer.cc 的 HSL 底条色：7 个里程碑（i/6，hsv(0.5,0.6)）之间
/// 线性 RGB 插值（Cairo 线性渐变同口径）。
fn art_hsl_bar_color(t: f64) -> (f64, f64, f64) {
    let seg = t * 6.0;
    let i = seg.floor().clamp(0.0, 5.0) as usize;
    let f = (seg - i as f64).clamp(0.0, 1.0);
    let (r0, g0, b0) = art_hsv2rgb01(i as f64 / 6.0, 0.5, 0.6);
    let (r1, g1, b1) = art_hsv2rgb01((i + 1) as f64 / 6.0, 0.5, 0.6);
    (r0 + (r1 - r0) * f, g0 + (g1 - g0) * f, b0 + (b1 - b0) * f)
}

fn curve_ctl_h(full_w: i32, chips: bool, k: f64) -> i32 {
    let tk = Tokens::new(k);
    let strip = tk.px(10.0).max(6);
    let inset = tk.px(2.0);
    let lab_w = (56.0 * k).round() as i32;
    let plot_w = if chips {
        full_w - strip - inset - 1
    } else {
        full_w - lab_w - strip - inset
    };
    let plot_w = plot_w.max(tk.px(140.0));
    let chip = if chips { tk.ctrl_h() } else { 0 };
    let frame = if chips { tk.px(6.0) + 1 } else { 2 + 1 };
    plot_w + strip + inset + frame + chip
}
/// 合框组首扁平序号：向前扫过同段连续 curve 控件。
fn curve_group_base(ctls: &[&'static PaneCtl], mut i: usize) -> usize {
    while i > 0 && ctls[i - 1].kind.is_curve() && ctls[i - 1].section == ctls[i].section {
        i -= 1;
    }
    i
}
/// 合框组员数：从组首向后数同段连续 curve 控件。
fn curve_group_len(ctls: &[&'static PaneCtl], base: usize) -> usize {
    let mut n = 1;
    while base + n < ctls.len()
        && ctls[base + n].kind.is_curve()
        && ctls[base + n].section == ctls[base].section
    {
        n += 1;
    }
    n
}
/// 通道切换钮上的短标签（组内下标序）。
fn curve_chn_label(sec: &str, idx: usize) -> &'static str {
    match (sec, idx) {
        ("RGB Curves", 0) => "R",
        ("RGB Curves", 1) => "G",
        ("RGB Curves", 2) => "B",
        ("HSL Equalizer", 0) => "H",
        ("HSL Equalizer", 1) => "S",
        ("HSL Equalizer", 2) => "L",
        ("Luminance Curve", 0) => "L",
        ("Luminance Curve", 1) => "a",
        ("Luminance Curve", 2) => "b",
        _ => "?",
    }
}
/// 合框通道的语义色（固定色相、与主题无关——和曲线盒的灰阶条同一条规矩）。
/// 返回 (r, g, b)。L/HSL 走中性亮灰，框内另有色相条/彩虹条表意。
fn curve_chn_color(sec: &str, idx: usize) -> (u8, u8, u8) {
    match (sec, idx) {
        ("RGB Curves", 0) => (0xE0, 0x50, 0x45),  // R
        ("RGB Curves", 1) => (0x58, 0xB4, 0x58),  // G
        ("RGB Curves", 2) => (0x50, 0x7E, 0xE0),  // B
        ("Luminance Curve", 1) => (0x48, 0xB4, 0x7A), // a：绿↔品红的中和档
        ("Luminance Curve", 2) => (0xE0, 0xB0, 0x44), // b：蓝↔黄的中和档
        _ => (0xC4, 0xCB, 0xD2),
    }
}
/// 曲线控制点的抓取半径（屏幕物理像素）。
const CURVE_GRAB_PX: f64 = 9.0;

/// 按指针找/插控制点，返回 (点序号, 是否新插的)。
/// ART mycurve 的手势口径：离已有点一抓取半径内 → 抓那枚；落在空白处 →
/// 在该 x 插一枚新点（Flat 插 (x,y,0,0)——切线 0 = 直线段，和算子/画笔同形），
/// 抓着立刻可拖。Diagonal 每组 2 数，Flat 每组 4 数，序列按 x 升序维护。
fn curve_pick_or_insert(
    pts: &mut Vec<f64>, diag: bool, nx: f64, ny: f64, pw: f64, ph: f64, scale: f64,
) -> (usize, bool) {
    let step = if diag { 2usize } else { 4usize };
    let mut cnt = pts.len().saturating_sub(1) / step;
    if cnt == 0 {
        // 恒等 `[0.0]`：升级成完整默认序列再编辑。
        *pts = curve_default(diag);
        cnt = pts.len().saturating_sub(1) / step;
    }
    // 抓取半径（像素域：下面的 dx/dy 都乘过 pw/ph，直接同口径比）。
    let rg = (CURVE_GRAB_PX * scale).max(2.0);
    let mut best = usize::MAX;
    let mut best_d = f64::INFINITY;
    for k in 0..cnt {
        let dx = (pts[1 + k * step] - nx).abs() * pw;
        let dy = (pts[2 + k * step] - ny).abs() * ph;
        let d = (dx * dx + dy * dy).sqrt();
        if d < best_d { best_d = d; best = k; }
    }
    if best < cnt && best_d <= rg {
        return (best, false);
    }
    // 空处插入：按 x 找位次，与邻点至少留 0.002 间隙防重合。
    let mut pos = cnt;
    while pos > 0 && pts[1 + (pos - 1) * step] > nx {
        pos -= 1;
    }
    let mut x = nx.clamp(0.0, 1.0);
    let y = ny.clamp(0.0, 1.0);
    if pos > 0 {
        let lo = pts[1 + (pos - 1) * step] + 0.002;
        if x < lo { x = lo.min(1.0); }
    }
    if pos < cnt {
        let hi = pts[1 + pos * step] - 0.002;
        if x > hi { x = hi.max(0.0); }
    }
    let at = 1 + pos * step;
    if diag {
        pts.splice(at..at, [x, y]);
    } else {
        // ART myflatcurve.cc 插点同款：左右切线 0.35——引擎据此出平滑贝塞尔段。
        pts.splice(at..at, [x, y, 0.35, 0.35]);
    }
    (pos, true)
}

/// 删一枚控制点：端点（首尾）锁死不删，至少留两点。返回是否真删了。
fn curve_delete_point(pts: &mut Vec<f64>, diag: bool, idx: usize) -> bool {
    let step = if diag { 2usize } else { 4usize };
    let cnt = pts.len().saturating_sub(1) / step;
    if cnt <= 2 || idx == 0 || idx + 1 >= cnt {
        return false;
    }
    let b = 1 + idx * step;
    pts.drain(b..b + step);
    true
}

/// 右栏曲线拖动（抓点制）：`pane_curve_grab` 记着抓的是哪枚，这里按指针更新它。
/// Diagonal 每组 2 数（x,y），Flat 每组 4 数（x,y,tanL,tanR，只改 x/y）。
/// 首点锁 x=0、末点锁 x=1；中间点 x 夹在相邻点之间避免顺序错乱。
/// 指针拖出编辑框 = ART 的删除手势：标记待删（画红），松手时真删。
fn pane_curve_drag_update(g: &mut Ed, pane: usize, ci: usize) -> bool {
    let Some((grab_ci, grab_idx, _)) = g.pane_curve_grab else { return false };
    if grab_ci != ci {
        return false;
    }
    let Some(t) = pane_ctls(pane).get(ci).copied() else { return false };
    let PaneKind::Curve { diag } = t.kind else { return false };
    let r = match g.pane_ui.find(EP_CTL + ci) {
        Some(k) => g.pane_ui.controls[k].rect,
        None => return false,
    };
    let pw = (r.right - r.left).max(1) as f64;
    let ph = (r.bottom - r.top).max(1) as f64;
    // 删除手势要看「是否出了框」：坐标不预夹；框内才把 y 夹回 0..1。
    let nx = ((g.pt.0 - r.left) as f64 / pw).clamp(0.0, 1.0);
    let ny_raw = 1.0 - (g.pt.1 - r.top) as f64 / ph;
    let inside = g.pt.0 >= r.left && g.pt.0 <= r.right && g.pt.1 >= r.top && g.pt.1 <= r.bottom;
    let ny = if inside { ny_raw.clamp(0.0, 1.0) } else { ny_raw };
    let deleting = !inside;
    g.pane_curve_grab = Some((ci, grab_idx, deleting));
    let Some(pts) = g.pane_curves[pane].get_mut(ci).and_then(|c| c.as_mut()) else { return false };
    let step = if diag { 2usize } else { 4usize };
    let mut cnt = pts.len().saturating_sub(1) / step;
    if cnt == 0 {
        // 恒等 `[0.0]`：升级成完整默认序列再拖。
        *pts = curve_default(diag);
        cnt = pts.len().saturating_sub(1) / step;
    }
    if grab_idx >= cnt {
        return false;
    }
    let base = 1 + grab_idx * step;
    let mut changed = false;
    // y 总是跟随（框外时也跟随——删除中的点贴着指针走）。
    let new_y = ny.clamp(0.0, 1.0);
    if (pts[base + 1] - new_y).abs() > 1e-9 {
        pts[base + 1] = new_y;
        changed = true;
    }
    if grab_idx > 0 && grab_idx + 1 < cnt {
        let lo = pts[base - step] + 0.001;
        let hi = pts[base + step] - 0.001;
        let clamped = nx.clamp(lo.min(hi), lo.max(hi));
        if (pts[base] - clamped).abs() > 1e-9 {
            pts[base] = clamped;
            changed = true;
        }
    }
    changed
}

/// 松手收尾：抓着的点若拖出了编辑框就删掉（端点/最少两点保护在
/// `curve_delete_point` 里）。返回是否删了（删了要重提交）。
fn pane_curve_drop(g: &mut Ed, pane: usize) -> bool {
    let Some((ci, idx, deleting)) = g.pane_curve_grab.take() else { return false };
    if !deleting {
        return false;
    }
    let Some(t) = pane_ctls(pane).get(ci).copied() else { return false };
    let PaneKind::Curve { diag } = t.kind else { return false };
    let Some(pts) = g.pane_curves[pane].get_mut(ci).and_then(|c| c.as_mut()) else { return false };
    curve_delete_point(pts, diag, idx)
}

/// 右栏预览底图：同一张全尺寸基准只降采样一次，之后整场拖动（以及松手提交后
/// 基准原样还回去的下一场）都复用这份小图。
/// 用 Arc 身份判"还是不是同一张"——commit 把同一个 Arc 还回来，所以缓存继续有效；
/// 换图/撤销等走 set_img 会清缓存，下一次拖动重新降采样一次。
fn pane_preview_base(g: &mut Ed, full: (u32, u32)) -> Option<Arc<RgbaImage>> {
    // 基准是 state 的派生物：没有就现算一次（空 state 直接就是原图，零拷贝）。
    if !ensure_base(g) {
        return None;
    }
    let base = g.pane_prev.clone()?;
    // 超限图走视口块：显存里那份才是基准，这份 `base` 只在 CPU 回退路径用到。
    // 别为它做一次 186MP→4MP 的重采样——几百毫秒，而且每次基准变化都要重付。
    if g.iw as u64 * g.ih as u64 * 5 > VIEW_TEXEL_LIMIT {
        return Some(base);
    }
    Some(g.pane_small.get(&base, full))
}

/// 右栏参数提交到后台预览线：复用底坞那套 PrevSnap/prev_worker，只是 pane=true。
unsafe fn pane_preview_async(hwnd: HWND, g: &mut Ed) {
    let rc = client(hwnd);
    let l = lay(rc, g);
    let full_wh = preview_targets(g, l.canvas);
    // 超限图走视口块：显存里那份才是基准，`base` 只在 CPU 回退时用到。
    let tile = g.view.is_some() && g.iw as u64 * g.ih as u64 * 5 > VIEW_TEXEL_LIMIT;
    let Some(base) = pane_preview_base(g, full_wh) else { return };
    // 半径缩放比：视口块按「上传尺寸/源块尺寸」，普通降采样预览按「预览宽/原图宽」。
    // 1:1 时块是原像素裁剪，两者相等 → 1.0，纹理不被削弱。
    let spatial_scale = if tile {
        g.view
            .map(|vb| vb.dw as f32 / vb.w.max(1) as f32)
            .unwrap_or(1.0)
    } else {
        base.width() as f32 / g.iw.max(1) as f32
    };
    let p = g.pane.min(EP_TAB_NAMES.len() - 1);
    if pane_ctls(p).is_empty() {
        return;
    }
    // 预览底图按当前 zoom 出图（见 preview_target_wh）：fit 时≈画布尺寸、
    // 1:1 时=原图尺寸，都不再拉伸低清小图。降采样按 (基准,目标尺寸) 缓存。
    *PREV_SNAP.lock().unwrap() = Some(PrevSnap {
        epoch: PREV_GEN.load(Ordering::SeqCst),
        base,
        kind: PK::Exit, // pane 分支不用 kind，填占位
        vals: [0.0; 3],
        all_vals: g.pane_vals.clone(),
        all_curves: g.pane_curves.clone(),
        pane: true,
        all_card_on: g.pane_card_on.clone(),
        sig: pane_sig(p, &g.pane_vals[p], &g.pane_curves[p], &g.pane_card_on[p]),
        tile,
        spatial_scale,
    });
    if !PREV_RUNNING.swap(true, Ordering::SeqCst) {
        let h = hwnd.0 as isize;
        std::thread::spawn(move || prev_worker(h));
    }
}

/// 右栏松手：把全部四页参数在全尺寸基准上叠加渲染并提交。渲染丢给后台 commit 线
/// （多算子叠加时全尺寸要秒级，同步跑会把 UI 冻在松手那一下）；撤销点由改值处的
/// active_op→commit_active 负责（记参数增量，不在这里存整图）。走 render_all_panes，
/// 保证任意时刻 g.img = base + 四页参数叠加。
unsafe fn pane_commit(hwnd: HWND, g: &mut Ed) {
    let p = g.pane.min(EP_TAB_NAMES.len() - 1);
    if pane_ctls(p).is_empty() {
        return;
    }
    // 基准必须稳定——它是「当前 state 的几何+底坞结果」，所有右栏参数都是相对它的
    // 绝对值（曝光 v×2^comp）。若每次 commit 都拿结果图当新基准，同一参数会被反复
    // 施加，comp=+1 点两次就变 ×4，即"越调越乱"。
    if !ensure_base(g) {
        return;
    }
    let Some(base_arc) = g.pane_prev.clone() else {
        return;
    };
    // 松手提交必须落回全分辨率基准：拖动期间显存里可能还停在 4MP 预览基准上
    // （见 preview_target_wh）。不切回来就会拿预览图当成品，画质直接塌掉。
    //
    // 超限图（>26.8MP）是例外：整幅根本进不了显存，切全幅必然失败、提交整场跳过。
    // 它显存里本来就是视口块，提交只需拿**新基准**把同一块重裁一次，再照常跑链。
    let oversized = g.iw as u64 * g.ih as u64 * 5 > VIEW_TEXEL_LIMIT;
    if gpu_authoritative() {
        if oversized {
            if g.view.is_none() {
                // 还没块：作废并重画，下一帧 paint 按当前几何裁一块出来。
                let _ = InvalidateRect(Some(hwnd), None, false);
                return;
            }
            // 块已在显存里就是最新基准：paint 每帧保证它对应当前 `g.img`，
            // 而基准一变 `refresh_dib` 就把 `view` 清掉。这里**不重传**——
            // 松手只补跑一次带最终参数的链，省掉 8MB 上传和一次全幅裁切。
        } else if !ensure_gpu_base(base_arc.as_ref()) {
            gpu_log("pane commit：全幅基准上传失败，本次提交跳过");
            return;
        }
    }

    // GPU 权威模式：最终结果已在显存 current_image（预览线每帧 run_gpu 产出，
    // 松手时再用最终参数补跑一次确保一致）。这里不写回 g.img——它必须始终是
    // 原图基准，供撤销/旋转/裁剪重放；结果图只在显存，保存时回读一次即可。
    // 更不启 commit_worker（那会回读整图写 g.img，重新攒一份 CPU 副本）。
    if gpu_authoritative() {
        let (txt, any) = render_all_arp_text(&g.pane_vals, &g.pane_curves, &g.pane_card_on);
        if any {
            let arp = crate::art_stages::Arp::parse(&txt);
            let mut ops = crate::art_stages::try_gpu_ops(&arp);
            // 提交也在"块"上跑（fit 时是缩略、1:1 时是原像素），
            // 空间算子半径按「上传尺寸/源块尺寸」缩，和预览同一套口径。
            let ss = g
                .view
                .map(|vb| vb.dw as f32 / vb.w.max(1) as f32)
                .unwrap_or(1.0);
            scale_spatial_ops(&mut ops, ss);
            // 松手提交是全幅一条链，TDR 的现场几乎都在这里。无条件记一行，
            // 让日志能回答「哪一次提交、多大、多少算子、跑了多久」。
            let t = std::time::Instant::now();
            let r = crate::gpu_session::run_gpu(&ops);
            let ms = t.elapsed().as_millis();
            match r {
                Ok(_) => gpu_log(&format!("pane commit {}x{} ops={} {ms}ms", g.iw, g.ih, ops.len())),
                Err(e) => gpu_log(&format!(
                    "pane commit {}x{} ops={} {ms}ms FAIL {e}",
                    g.iw, g.ih, ops.len()
                )),
            }
        }
        PREV_GEN.fetch_add(1, Ordering::SeqCst);
        *PREV_OUT.lock().unwrap() = None;
        *LAST_PANE_PREVIEW.lock().unwrap() = None;
        *COMMIT_OUT.lock().unwrap() = None;
        release_vec(&mut g.pane_out_bgra);
        g.pane_out_wh = (0, 0);
        drop(g);
        let _ = InvalidateRect(Some(hwnd), None, false);
        return;
    }

    // 快速路：若其它页签全默认，则当前页预览就等于四页叠加的最终结果，
    // 从 LAST_PANE_PREVIEW 直接落地，不起 commit_worker 全尺寸重算（"松手等几秒"的真凶）。
    let others_default = (0..EP_TAB_NAMES.len()).all(|q| {
        q == p || pane_sig(q, &g.pane_vals[q], &g.pane_curves[q], &g.pane_card_on[q])
            == pane_sig_default(q)
    });
    if others_default {
        let cur_sig = pane_sig(p, &g.pane_vals[p], &g.pane_curves[p], &g.pane_card_on[p]);
        let preview = LAST_PANE_PREVIEW.lock().unwrap().take();
        if let Some(o) = preview {
            if o.sig == cur_sig && o.w == g.iw && o.h == g.ih {
                let img = image::RgbaImage::from_raw(o.w, o.h, {
                    let mut raw = o.px; // BGRA → RGBA
                    for px in raw.chunks_exact_mut(4) { px.swap(0, 2); }
                    raw
                });
                if let Some(img) = img {
                    let small = std::mem::take(&mut g.pane_small);
                    set_img(g, img);
                    g.pane_prev = Some(base_arc);
                    g.pane_small = small;
                    PREV_GEN.fetch_add(1, Ordering::SeqCst); // 作废在飞旧预览
                    *PREV_OUT.lock().unwrap() = None;
                    drop(g);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    return;
                }
            }
        }
    }

    // 其余情况（多页有参数 / 预览未命中）：回退到后台全尺寸四页叠加渲染。
    // 上一帧预览在这里已经没人要了（sig 对不上），立刻释放那一整幅 BGRA；
    // 以前它会一直挂到下一次预览，50MP 就是 200MB 白占。
    *LAST_PANE_PREVIEW.lock().unwrap() = None;
    PREV_GEN.fetch_add(1, Ordering::SeqCst);
    *PREV_OUT.lock().unwrap() = None;
    *COMMIT_SNAP.lock().unwrap() = Some(CommitSnap {
        base: base_arc,
        vals: g.pane_vals.clone(),
        curves: g.pane_curves.clone(),
        card_on: g.pane_card_on.clone(),
    });
    if !COMMIT_RUNNING.swap(true, Ordering::SeqCst) {
        let h = hwnd.0 as isize;
        std::thread::spawn(move || commit_worker(h));
    }
}

/// 右栏单条滑杆重置：把该控件恢复为声明的初值（曲线恢复默认点序列），
/// 然后在稳定基准上重算一帧并提交。基准会话语义与拖动/commit 一致。
unsafe fn pane_ctl_reset(hwnd: HWND, g: &mut Ed, i: usize) {
    let p = g.pane.min(EP_TAB_NAMES.len() - 1);
    let Some(t) = pane_ctls(p).get(i).copied() else { return };
    if !matches!(t.kind, PaneKind::Slide { .. }) {
        return;
    }
    if g.pane_vals[p].get(i).copied() == Some(t.init) {
        return; // 已经是初值，无需重算
    }
    if g.pane_prev.is_none() {
        ensure_base(g);
    }
    begin_edit(g, (p, i as i32));
    g.pane_vals[p][i] = t.init;
    pane_commit(hwnd, g);
    *PREV_OUT.lock().unwrap() = None;
    release_vec(&mut g.pane_out_bgra);
    g.pane_out_wh = (0, 0);
}

/// 切到右栏某一页：作废上一页未定的预览与拖动，把未定案的调整定案进历史。
/// 返回 true 表示真的换了页（调用方负责重画）。
///
/// 抽成函数是因为入口有两处：页签命中表，以及「指针落在页签条里、但命中被
/// 滚出页顶的控件矩形抢走」的那一下（见 on_mouse_down 里的 tab_hit）。
unsafe fn pane_switch_to(g: &mut Ed, page: usize) -> bool {
    if page >= EP_TAB_NAMES.len() || page == g.pane {
        return false;
    }
    g.pick_open = false;
    release_vec(&mut g.pane_out_bgra);
    g.pane_out_wh = (0, 0);
    g.pane_scroll = 0;
    // 拖动中的控件属于旧页：页内序号在新页指向另一个参数，必须连捕获一起收掉。
    drop_pane_drag(g);
    g.pane_curve_grab = None;
    g.pane_num = None; // 输入态的 ci 是页内序号，切页即失效
    // 切页 = 离开当前功能：把未定案的调整（若拖着滑杆）定案进历史。
    commit_active(g);
    caret_stop(g);
    g.pane = page;
    true
}

/// 生成边长为 side 的 HSL 色轮 BGRA 像素（圆内饱和 HSL、圆外透明）。
/// 算法照 ART colorwheel.cc::on_draw：色相 = atan2/(2π)，饱和度 = d/radius。
fn wheel_pixels(side: i32) -> Vec<u8> {
    let side = side.max(8);
    let mut px = vec![0u8; (side * side * 4) as usize];
    let rad = side as f64 / 2.0;
    let inner = rad * 0.92;
    for y in 0..side {
        for x in 0..side {
            let dx = x as f64 + 0.5 - rad;
            let dy = rad - (y as f64 + 0.5); // y 向上为正
            let d = (dx * dx + dy * dy).sqrt();
            let i = (y * side + x) as usize * 4;
            if d > rad {
                continue; // 圆外透明
            }
            let mut h = dy.atan2(dx) / (2.0 * std::f64::consts::PI);
            if h < 0.0 { h += 1.0; }
            let s = (d / rad).clamp(0.0, 1.0) * 0.82;
            // HSL(h, s, 0.5) → RGB 0..255
            let (r, g, b) = hsl_rgb(h, s, 0.5);
            let alpha = if d <= inner { 255 } else { 255 - ((d - inner) / (rad - inner) * 255.0).min(255.0) as u8 };
            // AlphaBlend + AC_SRC_ALPHA 要求 RGB 已预乘 alpha，否则边缘会混入错误颜色。
            let a = alpha as u32;
            px[i]     = ((b as u32 * a + 127) / 255) as u8;
            px[i + 1] = ((g as u32 * a + 127) / 255) as u8;
            px[i + 2] = ((r as u32 * a + 127) / 255) as u8;
            px[i + 3] = alpha;
        }
    }
    px
}

/// HSL → RGB（h,s,l ∈ 0..1），返回 0..255。
fn hsl_rgb(h: f64, s: f64, l: f64) -> (u8, u8, u8) {
    if s <= 0.0 {
        let v = (l * 255.0).round() as u8;
        return (v, v, v);
    }
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let f = |mut t: f64| {
        if t < 0.0 { t += 1.0; }
        if t > 1.0 { t -= 1.0; }
        if t < 1.0 / 6.0 { p + (q - p) * 6.0 * t }
        else if t < 0.5 { q }
        else if t < 2.0 / 3.0 { p + (q - p) * (2.0 / 3.0 - t) * 6.0 }
        else { p }
    };
    let cv = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    (cv(f(h + 1.0 / 3.0)), cv(f(h)), cv(f(h - 1.0 / 3.0)))
}

/// 把 BGRA 像素（顶行在前）经 AlphaBlend 贴到 hdc 的 rect。
unsafe fn blit_bgra(hdc: HDC, rect: &RECT, px: &[u8], side: i32) {
    use windows::Win32::Graphics::Gdi::{AC_SRC_ALPHA, AC_SRC_OVER};
    let w = rect.right - rect.left;
    let hgt = rect.bottom - rect.top;
    if w <= 0 || hgt <= 0 || px.len() < (side * side * 4) as usize { return; }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: side,
            biHeight: -side, // 顶行在前
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let Ok(dib) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else { return };
    std::ptr::copy_nonoverlapping(px.as_ptr(), bits as *mut u8, (side * side * 4) as usize);
    let src = CreateCompatibleDC(None);
    let old = SelectObject(src, HGDIOBJ(dib.0));
    let bf = windows::Win32::Graphics::Gdi::BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let _ = AlphaBlend(hdc, rect.left, rect.top, w, hgt, src, 0, 0, side, side, bf);
    SelectObject(src, old);
    let _ = DeleteObject(HGDIOBJ(dib.0));
    let _ = DeleteDC(src);
}

/// 色相彩虹条（ART HueShiftBar）：一条 HSL 色相渐变，中心指针标出当前色相偏移。
/// hue_deg ∈ -180..180；0 对应条中央（红），两端绕回红。
unsafe fn paint_huebar(
    hdc: HDC, s: &crate::theme::Skin, r: &RECT, hue_deg: f64, font: HFONT,
) {
    use crate::ui::palette::TextRole;
    let h = r.bottom - r.top;
    if h <= 0 || r.right <= r.left { return; }
    let bar_h = ((h as f64 * 0.45).round() as i32).max(4);
    let mid = (r.top + r.bottom) / 2;
    let bar = RECT { left: r.left, top: mid - bar_h / 2, right: r.right, bottom: mid - bar_h / 2 + bar_h };
    // 逐列画 HSL 色相：x → hue 0..1（红→黄→绿→青→蓝→品红→红）
    let w = bar.right - bar.left;
    for x in 0..w {
        let hh = x as f64 / w.max(1) as f64;
        let (rr, gg, bb) = hsl_rgb(hh, 0.85, 0.5);
        let col = ((rr as u32) << 16) | ((gg as u32) << 8) | (bb as u32); // 内部色 0xRRGGBB
        let rc = RECT { left: bar.left + x, top: bar.top, right: bar.left + x + 1, bottom: bar.bottom };
        glass::fill_round(hdc, &rc, 0, 0, col, 255);
    }
    glass::stroke_round(hdc, &bar, 0, s.border(crate::ui::palette::BorderRole::Hair), 1, 255);
    // 指针：hue_deg 0 → 中央；±180 → 两端
    let t = ((hue_deg + 180.0) / 360.0).clamp(0.0, 1.0);
    let px = bar.left + (t * w as f64).round() as i32;
    let ink = s.text(TextRole::Primary);
    crate::ui::paint_gdi::text(hdc,
        &RECT { left: px - 6, top: r.top, right: px + 6, bottom: r.top + 12 },
        "▼", ink, font, DT_CENTER | DT_SINGLELINE | DT_VCENTER);
}

/// 滑杆数值框两侧的 −/+ 小按钮。
/// 通道识别圆点（ART chmixer.cc:45-55 的 circle-*-small.svg）：
/// (输入, 输出) 同色画纯色圆，异色画左右拼色圆（左半=输入、右半=输出）。
/// 通道身份是语义色，不走皮肤角色（与色相彩虹条同理）。
/// GDI 的 Ellipse/Pie 没有抗锯齿（他 2026-11-21：圆点要抗锯齿）——按
/// glyphs::aa_tile 同一套路烘 4× 超采样瓷砖再 AlphaBlend 贴回，结果按
/// (边长, 双色) 缓存，九种拼色 + 三档尺寸一共几十枚，量级无所谓。
unsafe fn paint_channel_dot(hdc: HDC, cx: i32, cy: i32, rad: i32, dot: (u8, u8)) {
    use std::collections::HashMap;
    use std::cell::RefCell;
    // 8×8 采样：4×4 只有 16 级覆盖，小圆边缘放大后一圈阶梯 + 左右半色在
    // 交界像素混出彩边，看着像两半"错开"。64 级 coverage 把边缘压顺，
    // 结果按 (边长, 双色) 缓存，多出来的采样只在首次烘一张时付。
    const SS: usize = 8;
    const CH: [(f64, f64, f64); 3] = [
        (229.0 / 255.0, 72.0 / 255.0, 61.0 / 255.0),
        (72.0 / 255.0, 196.0 / 255.0, 106.0 / 255.0),
        (61.0 / 255.0, 124.0 / 255.0, 229.0 / 255.0),
    ];
    if rad <= 0 || rad > 64 {
        return;
    }
    let sz = rad * 2;
    let key = (sz, dot.0, dot.1);
    thread_local! {
        static TILES: RefCell<HashMap<(i32, u8, u8), HBITMAP>> = RefCell::new(HashMap::new());
    }
    let tile = TILES.with(|m| {
        if let Some(b) = m.borrow().get(&key).copied() {
            return Some(b);
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: sz,
                biHeight: -sz,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let bmp = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        if bits.is_null() {
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            return None;
        }
        let c0 = CH[(dot.0 as usize).min(2)];
        let c1 = CH[(dot.1 as usize).min(2)];
        let dst = bits as *mut u32;
        // 逐像素 4×4 采样圆内覆盖率；拼色按采样点 x 在左/右半取色。
        // RGB 直接累加得到的就是预乘 alpha 的颜色（glass::scratch_blit 要 AC_SRC_ALPHA）。
        let inv = 1.0 / sz as f64;
        for ty in 0..sz {
            for tx in 0..sz {
                let (mut sr, mut sg, mut sb, mut sa) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
                for sy in 0..SS {
                    for sx in 0..SS {
                        let px =
                            ((tx as f64 + (sx as f64 + 0.5) / SS as f64) * inv - 0.5) * 2.0;
                        let py =
                            ((ty as f64 + (sy as f64 + 0.5) / SS as f64) * inv - 0.5) * 2.0;
                        if px * px + py * py <= 1.0 {
                            let c = if px <= 0.0 { c0 } else { c1 };
                            sr += c.0;
                            sg += c.1;
                            sb += c.2;
                            sa += 1.0;
                        }
                    }
                }
                let n = (SS * SS) as f64;
                let a = (sa / n * 255.0).round() as u32;
                let r = (sr / n * 255.0).round() as u32;
                let g = (sg / n * 255.0).round() as u32;
                let b = (sb / n * 255.0).round() as u32;
                // DIB 小端 u32 = A<<24 | R<<16 | G<<8 | B（内存字节序 B,G,R,A）
                *dst.add((ty * sz + tx) as usize) = (a << 24) | (r << 16) | (g << 8) | b;
            }
        }
        m.borrow_mut().insert(key, bmp);
        Some(bmp)
    });
    if let Some(bmp) = tile {
        crate::glass::scratch_blit(hdc, cx - rad, cy - rad, sz, sz, bmp);
    }
}

/// 画一枚色轮控件：底图（缓存）+ 当前 (a,b) 指针，登记命中 id。
unsafe fn paint_wheel_ctl(
    hdc: HDC, g: &mut Ed, full: &RECT, label: &str, a: f64, b: f64, id: usize,
) {
    use crate::ui::palette::TextRole;
    let tk = Tokens::new(g.scale);
    // 左侧标签
    let lab_w = (56.0 * tk.k).round() as i32;
    let lr = RECT { left: full.left, top: full.top, right: full.left + lab_w, bottom: full.top + tk.ctrl_h() };
    crate::ui::paint_gdi::text(hdc, &lr, label, g.th.skin.text(TextRole::Primary),
        g.font, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS);
    // 色轮方形区：边长取可用宽与 4 行高中的较小者
    let side = ((full.right - full.left).min(full.bottom - full.top)).max(24);
    let sq = RECT {
        left: full.left + lab_w,
        top: full.top,
        right: full.left + lab_w + side,
        bottom: full.top + side,
    };
    // 底图缓存
    let regen = match g.wheel_cache.as_ref() {
        Some((s, _)) => *s != side,
        None => true,
    };
    if regen {
        let px = wheel_pixels(side);
        g.wheel_cache = Some((side, px));
    }
    if let Some((_, px)) = g.wheel_cache.as_ref() {
        blit_bgra(hdc, &sq, px, side);
    }
    // 指针：a,b ∈ -1..1 → 屏幕点
    let (px, py) = wheel_point_for(a.clamp(-1.0, 1.0), b.clamp(-1.0, 1.0), sq);
    let ink = g.th.skin.accent(crate::ui::palette::AccentRole::Base);
    let pr = ((4.0 * tk.k).round() as i32).max(2);
    // 用两条发丝线 + 中心点表示指针位置
    line(hdc, ink, 2, px - pr, py, px + pr, py);
    line(hdc, ink, 2, px, py - pr, px, py + pr);
    // 数值回显（a, b）
    let txt = format!("{a:.2}, {b:.2}");
    let nr = RECT { left: sq.right + (6.0 * tk.k).round() as i32, top: full.top,
        right: full.right, bottom: full.top + tk.ctrl_h() };
    crate::ui::paint_gdi::text(hdc, &nr, &txt, g.th.skin.text(TextRole::Secondary),
        g.font_num, DT_LEFT | DT_SINGLELINE | DT_VCENTER);
    g.pane_ui.add_front(id, crate::ui::control::Role::Slider,
        crate::ui::control::Variant::Plain, sq, crate::ui::control::State::default());
}

/// 编辑页右栏（2026-11-21 版式稿）：面板底 + field 内衬页签条（文字页签，
/// 与主页右栏同一段 kit::tab_strip）+ 页头 + A 手风琴（图标卡头 / 改动徽章 /
/// 展开态主题色下划线 / field 凹陷卡体）。壳与主页右栏同一套 zone_rects 出口，
/// 配色全部走皮肤角色，不自定。
unsafe fn paint_right_pane(hdc: HDC, g: &mut Ed, l: &Lay, th: &Theme) {
    if g.insp_t <= 0.001 || l.insp.right <= l.insp.left {
        return;
    }
    let s = th.skin;
    let k = g.scale;
    let tk = Tokens::new(k);
    let gp = crate::glass::pal(&s);
    // 右栏层次色：卡头 / 卡面 / 内衬三级从皮肤卡面沿 mix_with 方向抬起来，
    // 深皮下不再黑成一片（他 2026-11-23：太黑、没有层次）。
    let face_head = gp.tint(gp.card, 0.35);
    let face_card = gp.tint(gp.card, 0.25);
    let face_inner = gp.tint(gp.card, 0.16);
    let cap_face = gp.tint(gp.card, 0.12);
    let m = tk.space(Space::Md);
    let in_r = th.layout.right.inner_px(k, th.layout.right.gap_px(k, m));
    g.insp_rect = l.insp; // 鼠标移动时判断指针是否在右栏上用
    // 曲线卡的亮度直方图：换图或超 300ms 才重算（拖动预览每帧都是新缓冲）。
    let img_key = g.img.as_ptr() as u64;
    let stale = g.curve_hist_key != img_key
        || g.curve_hist_at.map(|t| t.elapsed().as_millis() > 300).unwrap_or(true);
    if stale {
        let mut bins = [0u32; 256];
        for (i, px) in g.img.pixels().enumerate() {
            if i % 8 != 0 {
                continue;
            }
            let d = px.0;
            // 显示图是 sRGB，亮度用 Rec.709（对应 ART 工作空间亮度行）。
            let l = (0.2126 * d[0] as f64 + 0.7152 * d[1] as f64 + 0.0722 * d[2] as f64) as usize;
            bins[l.min(255)] += 1;
        }
        // 先按峰值归一化到 0..1，再走 ART 的对数压缩：v=1 → 256，v=1/16 → ~128。
        // 关键：不能直接对「原始计数」做 log2(cnt/256+1)——真实照片里中低谷的
        // 计数普遍远小于 256，会被压成接近 0，画出来只剩一根针、看不到峰谷。
        // 归一化之后再取对数，低谷才抬得起来、峰谷形状才看得见。
        let peak = bins.iter().copied().max().unwrap_or(1).max(1);
        for b in bins.iter_mut() {
            if *b > 0 {
                let v = *b as f64 / peak as f64;
                *b = ((1.0 + v * 255.0).log2() / 8.0 * 256.0).round() as u32;
            }
        }
        g.curve_hist_key = img_key;
        g.curve_hist = bins;
        g.curve_hist_at = Some(std::time::Instant::now());
    }
    let tabs_h = th.layout.tabs_h_px(k);
    // 页签条：insp 内衬到 page 顶之间那一条，等分文字页签。几何全从皮肤值推。
    let tabs = RECT {
        left: l.insp.left + in_r,
        top: l.insp.top + in_r,
        right: l.insp.right - in_r,
        bottom: l.insp.top + in_r + tabs_h,
    };

    // 面板本体：和主页右栏、左栏同一支统一外壳 `glass::bar_body`——面走
    // `glass::of`（`sf.tint` × `sf.opacity` 的真玻璃或实底），浮起/贴墙、圆角、
    // 落地影、边线全部由皮肤的 `L.right.*` 决定。sides=LEFT：贴墙皮肤只描朝内
    // 的左缘 1px（与主页右栏同口径）。以前这里手写 card + pal.pane，配色是
    // pal 的派生档，跟四栏的皮肤合成不是同一支——他 2026-11-21 报
    // 「连最基本的颜色都不一样」就是这一段。
    glass::bar_body(hdc, &l.insp, &s, &th.layout.right, k, crate::glass::Sides::LEFT);

    // 页签条：形式与主页右栏同一支（sf.tab_style 五档全认，见 kit::tabs_style），
    // 尺寸随编辑窗走。槽位参数读同一份皮肤表 L.slots.right.item.tabs（物理像素），
    // 悬停/按压当帧生效；命中格与绘制格出自同一套算式（kit::tabs_style_cells）。
    let style = crate::theme::visual().tab_style().clamp(0, 4);
    let tsl = th.layout.slots.right.item("tabs");
    let pxs = |v: f64| (v * k).round() as i32;
    let pad = tsl.and_then(|i| i.pad).map(pxs).unwrap_or_else(|| tk.tab_pad());
    let gap = tsl.and_then(|i| i.gap).map(pxs).unwrap_or_else(|| tk.tab_gap());
    let min_w = tsl.and_then(|i| i.min_w).map(pxs).unwrap_or(10);
    let in_r = tsl.and_then(|i| i.in_r).map(pxs).unwrap_or((2.0 * k) as i32);
    let barh = tsl.and_then(|i| i.bar).map(pxs).unwrap_or((2.0 * k) as i32).max(1);
    // 块底到条底线的上边距：编辑页的条只有 26px 高，browse 那套「条顶离栏顶 + 1px」
    // 的 tab_tm 在这里会把 1/2 档的块压成 3px 高的横杠（字也跟着裁没）——直接给
    // 最小边距 1px，块占满条减去底线的全部高度。
    let tab_tm = tk.px(1.0);
    let down = GetKeyState(VK_LBUTTON.0 as i32) < 0;
    let cells = if style == 4 {
        crate::ui::kit::tab_strip_cells(&tk, tabs, EP_TAB_NAMES.len())
    } else {
        crate::ui::kit::tabs_style_cells(
            &tk, tabs, EP_TAB_NAMES.len(), style, pad, gap, min_w, tab_tm,
        )
    };
    for (i, cl) in cells.iter().enumerate() {
        g.pane_ui.add_front(
            EP_TAB + i,
            crate::ui::control::Role::Button,
            crate::ui::control::Variant::Ghost,
            *cl,
            crate::ui::control::State::default(),
        );
    }
    let hot_ix = (0..cells.len())
        .find(|&i| hot_at(&mut g.pane_ui, EP_TAB + i, g.pt))
        .unwrap_or(usize::MAX);
    crate::ui::kit::tabs_style(
        hdc,
        &tk,
        &s,
        tabs,
        &EP_TAB_NAMES,
        g.pane.min(cells.len().saturating_sub(1)),
        hot_ix,
        down,
        g.font,
        g.font_b,
        style,
        pad,
        gap,
        min_w,
        in_r,
        barh,
        tab_tm,
    );

    // 页内容：页头（页名 + N 组工具）+ 一张张手风琴卡。卡头整条可点折叠：
    // 折叠后只留卡头、不画卡体、不登记命中、不计内容高度。
    let pane = g.pane.min(EP_TAB_NAMES.len() - 1);
    let cards = pane_cards(pane);
    let ctls = pane_ctls(pane);
    let title_h = tk.ctrl_h();
    let row_h = tk.ctrl_h() + tk.space(Space::Xs);
    let pad = tk.space(Space::Md);
    let gap = tk.px(7.0); // 稿子 .acc 的卡间距
    let head_h = tk.px(38.0).max(title_h); // 稿子 .ah 38
    let clip_top = l.page.top;
    let clip_bot = l.page.bottom;
    let mut y = clip_top - g.pane_scroll;

    // 页头（页名 + N 组工具）按用户拍板撤掉：卡片自带的图标+标题已经说明是谁，
    // 一行页头白占一截。内容从页顶直接起排。

    // 扁平控件序号：绘制与事件共用；只登记落在可视区内的控件。
    // 卡片内容裁进页矩形：滚出页底的卡体到页底为止，不再压到下栏、
    // 也不会盖掉面板圆角（他 2026-11-21 报「右栏下面内容盖过下栏」）。
    // 页签条在裁剪外（它固定在栏顶）。
    let dc_page = SaveDC(hdc);
    let _ = IntersectClipRect(hdc, l.page.left, l.page.top, l.page.right, l.page.bottom);
    // 底部两角按面板壳的圆角再收一道：矩形裁剪的下角是直角，滚到页底的卡
    // 会把面板圆角盖成方角（他 2026-11-21「下角的弧度还是没改圆」）。
    // 以前这里用 CreateRoundRectRgn 做 1-bit 区域裁剪：弧上只有开关两档，
    // 而且它的宽/高参数是椭圆**直径**，传 rad 实际只圆了 rad/2——比卡片自己的
    // 圆角还小，下角反而看着更方（他 2026-11-21「还是没修好」就是这个）。
    // 改走全工程统一的覆盖率作用域：先抄一份壳面，内容照旧直画，收尾时把
    // 下角圆外按 255-cov 还原成壳面；上角不收（它在页签正下方，收了会啃卡角）。
    let rad = th.layout.right.radius_px(k, l.insp.bottom - l.insp.top, tk.radius_of());
    let rs = glass::round_begin2(hdc, &l.page, 0, rad);
    let mut ci = 0usize;
    // 合框通道钮矩形每帧重算：先清上帧的（切页/折叠后残留会错点）。
    g.pane_chn_btns.clear();
    for (card_ix, card) in cards.iter().enumerate() {
        let folded = g.pane_fold[pane].get(card_ix).copied().unwrap_or(false);
        let body_h = if folded {
            0
        } else {
            // 曲线控件按方形绘布高度算（宽随卡体宽），合框组整组记在组首、
            // 组员 0；其余控件照旧 pane_ctl_rows。少算一截卡片边框就会压上来。
            let body_w = l.page.right - l.page.left;
            let full_w = body_w - 2 * tk.px(10.0);
            let mut hh = 0i32;
            let mut prev_sec: Option<&str> = None;
            for t in card.ctls {
                let this = if t.kind.is_curve() {
                    if curve_merged_section(t.section) {
                        if prev_sec == Some(t.section) { 0 } else { curve_ctl_h(full_w, true, k) }
                    } else {
                        curve_ctl_h(full_w, false, k)
                    }
                } else {
                    pane_ctl_rows(t) * row_h
                };
                hh += this;
                prev_sec = if t.kind.is_curve() { Some(t.section) } else { None };
            }
            hh
        };
        let card_rect = RECT {
            left: l.page.left,
            top: y,
            right: l.page.right,
            // 折叠卡 = 卡头高本身（文字在卡内垂直居中，下面不再多出一段衬垫）；
            // 展开卡 = 卡头 + 内容 + 底衬。
            bottom: y + head_h + body_h + if folded { 0 } else { pad },
        };
        // 卡体：卡底（card 面）+ edge 描边，圆角随卡头高推。
        if card_rect.bottom >= clip_top && card_rect.top <= clip_bot {
            let rad = tk.radius(head_h);
            glass::card(hdc, &card_rect, rad, gp.edge, gp.edge, 0);
            glass::fill_round(hdc, &card_rect, rad, rad, face_card, 255);
        }

        // 卡头：图标 + 标题 + 改动徽章 + 箭头；展开态底变主题色、字随反色。
        let ch = RECT {
            left: card_rect.left,
            top: card_rect.top,
            right: card_rect.right,
            bottom: card_rect.top + head_h,
        };
        if ch.bottom >= clip_top && ch.top <= clip_bot {
            let fid = EP_FOLD + card_ix;
            g.pane_ui.add_front(
                fid, crate::ui::control::Role::Button,
                crate::ui::control::Variant::Ghost, ch, crate::ui::control::State::default(),
            );
            let hot = hot_at(&mut g.pane_ui, fid, g.pt);
            // 徽章：改动中的 sl / ck 控件数（折叠时算不到值，按 0 处理）。
            let nchg = if folded {
                0
            } else {
                let base = ci;
                card.ctls.iter().enumerate().filter(|(j, t)| {
                    if !matches!(t.kind, PaneKind::Slide { .. } | PaneKind::Check) {
                        return false;
                    }
                    (g.pane_vals[pane].get(base + j).copied().unwrap_or(t.init) - t.init).abs() > 1e-9
                }).count() as i32
            };
            // 卡头图标撤了（他 2026-11-22：卡头只留 ⏻ 开关和标题）——iconzoom
            // 的悬停放大/头顶名字那套随图标一起撤，标题直接跟在开关后面。
            let isz = tk.icon();
            // 电源开关（ART 卡头形式 ⏻）占最左一格：开着=主题色、关着=暗墨。
            // 按他要求缩 30%：在原先 isz 的格子里居中，标题起点与命中区都不动。
            let pon = g.pane_card_on[pane].get(card_ix).copied().unwrap_or(true);
            let psz = ((isz as f64) * 0.7).round().max(6.0) as i32;
            let px_ = ch.left + tk.px(10.0) + (isz - psz) / 2;
            let py_ = ch.top + (ch.bottom - ch.top - psz) / 2;
            crate::ui::kit::accordion_header(
                hdc, &tk, &s, ch, "", None, (0, 0, 0), card.title,
                if nchg > 0 { Some(nchg) } else { None },
                !folded, hot, g.font, g.font_b, face_head,
                Some((px_, py_, psz, pon)),
            );
            // 电源命中：表尾登记（hit() 反序扫描，最后一名=最高优先），压着
            // 折叠命中同一格的左端。此前用 add_front 插表头——反序扫描先碰到
            // 后登记的折叠，点 ⏻ 全被折叠吃掉，就是「开关点不动」。点开关不折叠。
            // 命中格仍按整格 isz 排（图标缩了但点击区不缩，更好点）。
            let pr = RECT {
                left: ch.left + tk.px(6.0),
                top: ch.top,
                right: ch.left + tk.px(10.0) + isz + tk.px(4.0),
                bottom: ch.bottom,
            };
            g.pane_ui.add(EP_POWER + card_ix, crate::ui::control::Role::Button,
                crate::ui::control::Variant::Ghost, pr, crate::ui::control::State::default());
        }
        y += head_h;

        // 卡体：field 凹陷面 + 上缘一条 edge 分隔；控件内衬左右 10、上 8、下 10。
        // 凹陷面离卡底边留 2px：field 填充正好铺到卡框底边时会把卡片描边整条
        // 盖掉，看起来就是「框没画完整」（他 2026-11-21 报的）。
        if !folded {
            let body = RECT {
                left: card_rect.left,
                top: y,
                right: card_rect.right,
                bottom: card_rect.bottom - tk.px(2.0),
            };
            if body.bottom >= clip_top && body.top <= clip_bot {
                let field = face_inner;
                // 卡体圆角：顶角 6 设计像素（顶上还有卡头，那一点圆几乎看不见）；
                // **底角跟卡框同一个半径**——以前底角也用 6px，几乎方角，把外框
                // 的圆角从内侧顶掉了（他 2026-11-21「下角的弧度还是没改过来」）。
                let brad = tk.px(6.0).min(((body.bottom - body.top) / 2).max(1));
                let frad = tk.radius(head_h).min(((body.bottom - body.top) / 2).max(1));
                glass::fill_round(hdc, &body, brad, frad, field, 255);
                line(hdc, s.border(crate::ui::palette::BorderRole::Hair), 1,
                    body.left, body.top, body.right, body.top);
            }
            let in_x = tk.px(10.0);
            let in_top = tk.px(8.0);
            let mut ry = y + in_top;
            for _ in card.ctls {
                let t = ctls[ci];
                let full_w = body.right - body.left - 2 * in_x;
                let this_h = if t.kind.is_curve() {
                    if curve_merged_section(t.section) {
                        if ci > 0
                            && ctls[ci - 1].kind.is_curve()
                            && ctls[ci - 1].section == t.section
                        {
                            0 // 合框组员：高度已记在组首
                        } else {
                            curve_ctl_h(full_w, true, k)
                        }
                    } else {
                        curve_ctl_h(full_w, false, k)
                    }
                } else {
                    pane_ctl_rows(t) * row_h
                };
                // 合框组（RGB 曲线 / HSL 均衡 / 亮度曲线）：组首画整个多通道编辑框
                //（跨组员各行高），组员只走几何不画不登记。组高按组员行高求和。
                if t.kind.is_curve() && curve_merged_section(t.section) {
                    let base = curve_group_base(&ctls, ci);
                    if base == ci {
                        let n = curve_group_len(&ctls, base);
                        let gh: i32 = curve_ctl_h(full_w, true, k);
                        let grow = RECT {
                            left: body.left,
                            top: ry,
                            right: body.right,
                            bottom: ry + gh,
                        };
                        if grow.bottom >= clip_top && grow.top <= clip_bot {
                            let gfull = RECT {
                                left: grow.left + in_x,
                                top: grow.top,
                                right: grow.right - in_x,
                                bottom: grow.bottom,
                            };
                            paint_curve_merged(hdc, &tk, &s, &gfull, &ctls, base, n, pane, g);
                        }
                    }
                    ci += 1;
                    ry += this_h;
                    continue;
                }
                let row = RECT {
                    left: body.left,
                    top: ry,
                    right: body.right,
                    bottom: ry + this_h,
                };
                if row.bottom >= clip_top && row.top <= clip_bot {
                    let val = g.pane_vals[pane].get(ci).copied().unwrap_or(t.init);
                    let id = EP_CTL + ci;
                    let full = RECT {
                        left: row.left + in_x,
                        top: row.top,
                        right: row.right - in_x,
                        bottom: row.bottom,
                    };
                    match t.kind {
                        PaneKind::Info => {
                            crate::ui::kit::info_note(hdc, &tk, &s, full, t.label, g.font);
                        }
                        PaneKind::Slide { lo, hi, step, digits } => {
                            // 两行布局（截图口径）：上行文字（左）+ 数值框/−/+（右），
                            // 下行滑杆整格铺满 + 末端重置图标。滑杆命中矩形 sr 现在
                            // 横跨整格，不再被标签和数值区挤成一小截——拖动分辨率
                            // 因此提高约三倍，不再"动一点跳一大截"。
                            let half = (row.bottom - row.top) / 2;
                            let up = RECT { left: row.left, top: row.top, right: row.right, bottom: row.top + half };
                            let dn = RECT { left: row.left, top: row.top + half, right: row.right, bottom: row.bottom };
                            let lab_w = (96.0 * k).round() as i32; // 两行后上行更宽，容得下"色相微调 1"等
                            let num_w = (48.0 * k).round() as i32;
                            let btn_w = (17.0 * k).round() as i32; // −/+ 按钮宽（稿子 .num button 17）
                            let rst_w = (18.0 * k).round() as i32; // 重置按钮宽
                            let lr = RECT { left: full.left, top: up.top, right: full.left + lab_w, bottom: up.bottom };
                            if t.dot.0 != 255 {
                                // 通道识别圆点占标签位（ART chmixer 的拼色圆）
                                let rad = (up.bottom - up.top) / 2 - tk.px(7.0).max(3);
                                let cy = (up.top + up.bottom) / 2;
                                paint_channel_dot(hdc, full.left + rad + tk.px(4.0), cy, rad.max(3), t.dot);
                            } else {
                                crate::ui::paint_gdi::text(
                                    hdc, &lr, t.label,
                                    s.text(crate::ui::palette::TextRole::Primary),
                                    g.font, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
                                );
                            }
                            let changed = (val - t.init).abs() > 1e-9;
                            // 上行：从右往左 +、−、数值框。
                            let mut cursor = full.right;
                            let plus_r = RECT { left: cursor - btn_w, top: up.top, right: cursor, bottom: up.bottom };
                            cursor -= btn_w;
                            let minus_r = RECT { left: cursor - btn_w, top: up.top, right: cursor, bottom: up.bottom };
                            cursor -= btn_w;
                            let nr = RECT { left: cursor - num_w, top: up.top, right: cursor, bottom: up.bottom };
                            // 下行：滑杆铺满整格，右端固定留给重置图标（ART 每行
                            // 都有 ↶，含数值仍在默认的行；位置恒定不随 changed 跳）。
                            let rr = RECT { left: full.right - rst_w, top: dn.top, right: full.right, bottom: dn.bottom };
                            let sr = RECT {
                                left: full.left, top: dn.top,
                                right: rr.left - tk.space(Space::Xs), bottom: dn.bottom,
                            };
                            // 滑杆：悬停反馈当帧生效（先登记再带 hot 画）。
                            g.pane_ui.add_front(id, crate::ui::control::Role::Slider,
                                crate::ui::control::Variant::Plain, sr, crate::ui::control::State::default());
                            let sh = hot_at(&mut g.pane_ui, id, g.pt);
                            crate::ui::kit::slider_st(hdc, &tk, &s, sr, val, lo, hi, Some(t.init), sh);
                            // 数值胶囊：数值 / − / + 合成一个圆角胶囊，中间两条细线分区
                            //（ART Adjuster 的样式；三个命中格仍是独立的，交互不变）。
                            let cap = RECT {
                                left: nr.left, top: up.top + tk.px(3.0),
                                right: plus_r.right, bottom: up.bottom - tk.px(3.0),
                            };
                            // 点进数值格 = 键盘输入态：亮焦点边、画输入缓冲。
                            let editing = g.pane_num.as_ref().is_some_and(|(e, _, _)| *e == ci);
                            let nst = crate::ui::control::State {
                                focus: editing, ..crate::ui::control::State::default()
                            };
                            let _ = crate::ui::kit::numeric(hdc, &tk, &s, cap, nst, cap_face);
                            // 两条分区细线：数值 | − | +，上下各留 3 设计像素。
                            let sep_top = cap.top + tk.px(3.0);
                            let sep_bot = cap.bottom - tk.px(3.0);
                            let hair = s.border(crate::ui::palette::BorderRole::Hair);
                            line(hdc, hair, 1, nr.right, sep_top, nr.right, sep_bot);
                            line(hdc, hair, 1, plus_r.left, sep_top, plus_r.left, sep_bot);
                            // 命中：三格照旧登记，数值框输入态 / ± 两颗按钮。
                            g.pane_ui.add_front(EP_NUM + ci, crate::ui::control::Role::Input,
                                crate::ui::control::Variant::Plain, nr, nst);
                            g.pane_ui.add_front(EP_STEP + ci * 2, crate::ui::control::Role::Button,
                                crate::ui::control::Variant::Plain, minus_r, crate::ui::control::State::default());
                            g.pane_ui.add_front(EP_STEP + ci * 2 + 1, crate::ui::control::Role::Button,
                                crate::ui::control::Variant::Plain, plus_r, crate::ui::control::State::default());
                            let num_ink = if changed || editing {
                                s.text(crate::ui::palette::TextRole::Primary)
                            } else {
                                s.text(crate::ui::palette::TextRole::Secondary)
                            };
                            let (shown, align) = if let Some((_, buf, _)) = g.pane_num.as_ref().filter(|(e, _, _)| *e == ci) {
                                // 输入态：字符串末尾一把竖光标，靠右排（数字右对齐手感）。
                                let caret = if g.caret_on { "│" } else { "" };
                                (format!("{buf}{caret}"), DT_RIGHT)
                            } else {
                                (format!("{:.*}", digits, val), DT_CENTER)
                            };
                            crate::ui::paint_gdi::text(
                                hdc, &nr, &shown, num_ink,
                                g.font_num, align | DT_SINGLELINE | DT_VCENTER,
                            );
                            // −/+ 的字直接落在各自格里，胶囊底与边已经整块画过。
                            let step_ink = s.text(crate::ui::palette::TextRole::Secondary);
                            crate::ui::paint_gdi::text(
                                hdc, &minus_r, "−", step_ink, g.font,
                                DT_CENTER | DT_SINGLELINE | DT_VCENTER,
                            );
                            crate::ui::paint_gdi::text(
                                hdc, &plus_r, "+", step_ink, g.font,
                                DT_CENTER | DT_SINGLELINE | DT_VCENTER,
                            );
                            // 重置图标：每行都有（截图口径），偏离初值时亮、否则暗。
                            // ART 那种开口 undo 箭头（左箭头尖 + 下方绕弧），不是闭合圈；
                            // 缩到约 72%，并走 aa_draw 4× 超采样瓷砖——stroke_svg 直画
                            // 屏幕 DC 没有抗锯齿，是他报的锯齿来源。
                            {
                                let side = rr.bottom - rr.top;
                                let box_side = side.min(rr.right - rr.left);
                                let ic = ((box_side as f64) * 0.72).round().max(6.0) as i32;
                                let ix = rr.left + (rr.right - rr.left - ic) / 2;
                                let iy = rr.top + (side - ic) / 2;
                                let ink = if changed {
                                    s.text(crate::ui::palette::TextRole::Primary)
                                } else {
                                    s.text(crate::ui::palette::TextRole::Secondary)
                                };
                                const RESET_D: &str =
                                    "M12 5 L7 10 L12 15 M7 10 A 8 8 0 1 1 15 18";
                                if !crate::glyphs::aa_draw(hdc, 0xA11CF, ix, iy, ic, ink,
                                    |dc, u, gray| {
                                        crate::glyphs::stroke_svg(dc, 0, 0, u, gray, 2.0, RESET_D);
                                    })
                                {
                                    crate::glyphs::stroke_svg(
                                        hdc, ix, iy, ic as f64 / 24.0, ink, 2.0, RESET_D,
                                    );
                                }
                                g.pane_ui.add_front(EP_RESET + ci, crate::ui::control::Role::Button,
                                    crate::ui::control::Variant::Plain, rr, crate::ui::control::State::default());
                            }
                            // 用 step 决定 ± 的步进（已在 step 变量里，命中处理时读）。
                            let _ = step;
                        }
                        PaneKind::Check => {
                            let on = val >= 0.5;
                            let st = crate::ui::control::State { selected: on, ..Default::default() };
                            let mark = if on { crate::ui::list::Check3::On } else { crate::ui::list::Check3::Off };
                            crate::ui::kit::checkbox(
                                hdc, &mut g.pane_ui, id, &tk, &s, full, st, mark, t.label, g.font,
                            );
                        }
                        PaneKind::Pick { options } => {
                            let lab_w = (78.0 * k).round() as i32;
                            let lr = RECT { left: full.left, top: row.top, right: full.left + lab_w, bottom: row.bottom };
                            crate::ui::paint_gdi::text(
                                hdc, &lr, t.label,
                                s.text(crate::ui::palette::TextRole::Secondary),
                                g.font, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
                            );
                            let cr = RECT {
                                left: lr.right + tk.space(Space::Xs), top: row.top,
                                right: full.right, bottom: row.bottom,
                            };
                            let cur = options.get(val.round() as usize).copied().unwrap_or("");
                            // 悬停当帧生效；展开中的下拉让箭头/字亮一档（combo 的
                            // resolve 会按 hover 画雾）。
                            g.pane_ui.add_front(id, crate::ui::control::Role::Combo,
                                crate::ui::control::Variant::Plain, cr, crate::ui::control::State::default());
                            let hot = hot_at(&mut g.pane_ui, id, g.pt)
                                || (g.pick_open && g.pick_ctl == ci);
                            let st = crate::ui::control::State { hover: hot, ..Default::default() };
                            crate::ui::kit::combo(hdc, &tk, &s, cr, st, cur, g.font, 0);
                        }
                        PaneKind::Button => {
                            let (br, _st, _v) = crate::ui::kit::action_button(
                                hdc, &tk, &s, full, t.label, true, g.font, 0, g.pt,
                            );
                            g.pane_ui.add_front(id, crate::ui::control::Role::Button,
                                crate::ui::control::Variant::Plain, br, crate::ui::control::State::default());
                        }
                        PaneKind::Curve { diag } => {
                            // x 轴口径：去紫边色相曲线的 x 是色相 → 色相带 + 彩虹条；
                            // 其余单条（色调曲线）灰阶条 + 亮度直方图。合框三条不走这里。
                            let x = if t.key == "huecurve" { CurveX::Hue } else { CurveX::Lum };
                            let hist = if x == CurveX::Hue { None } else { Some(&g.curve_hist) };
                            paint_curve_ctl(hdc, &tk, &s, &full, t.label, &g.font,
                                diag, g.pane_curves[pane].get(ci).and_then(|c| c.as_ref()),
                                x, hist,
                                g.pane_curve_grab.filter(|(gc, _, _)| *gc == ci).map(|(_, i, _)| i),
                                g.pane_curve_grab.map(|(gc, _, d)| gc == ci && d).unwrap_or(false),
                                &mut g.pane_ui, id, g.pt);
                        }
                        PaneKind::Wheel => {
                            let a = g.pane_vals[pane].get(ci).copied().unwrap_or(t.init);
                            let b = g.pane_vals[pane].get(ci + 1).copied().unwrap_or(0.0);
                            paint_wheel_ctl(hdc, g, &full, t.label, a, b, id);
                        }
                        PaneKind::WheelB => {
                            // b 分量由紧邻的 Wheel 一起画，这里不单独绘制。
                        }
                        PaneKind::HueBar => {
                            // 跟随同段 hueshift_1 的值（在当前页找它的扁平索引）。
                            let hue = ctls.iter().position(|c| c.key == "hueshift_1")
                                .and_then(|k| g.pane_vals[pane].get(k).copied())
                                .unwrap_or(0.0);
                            paint_huebar(hdc, &s, &full, hue, g.font);
                        }
                        PaneKind::Group => {
                            // 分组小标题：次级字 + 上方一条发丝线（稿子的分组语言）。
                            let sep_y = full.top + (2.0 * tk.k).round() as i32;
                            line(hdc, s.border(crate::ui::palette::BorderRole::Hair), 1,
                                full.left, sep_y, full.right, sep_y);
                            let tr = RECT {
                                left: full.left + tk.space(Space::Xs), top: sep_y,
                                right: full.right, bottom: full.bottom,
                            };
                            crate::ui::paint_gdi::text(hdc, &tr, t.label,
                                s.text(crate::ui::palette::TextRole::Secondary),
                                g.font, DT_LEFT | DT_SINGLELINE | DT_VCENTER);
                        }
                    }
                }
                ci += 1;
                ry += this_h;
            }
            y = body.bottom;
        } else {
            ci += card.ctls.len();
            y = card_rect.bottom; // 折叠卡 = 卡头高，文字已在卡内居中
        }
        y += gap;
    }
    glass::round_end(hdc, rs);
    let _ = RestoreDC(hdc, dc_page);
}

/// 底坞的「参数条」那一态：就画在 `bar` 这同一条矩形里，替代功能键。
/// 布局从左到右：功能名 | ← 返回 | 参数单元×N | 取消 确定。四块之间各一道竖分割线，
/// 线落在块间距正中、两侧各留「底坞图标间距」，到线等距。全部控件登记到
/// `g.dlg_ui`，命中/拖动沿用对话框那一套 id（D_BACK / D_SLIDER+i / D_OK / D_CANCEL …）。
/// 这一条压在墙上、不采样图，所以实时预览刷图时它不必跟着重算磨砂。
unsafe fn paint_dock_param(
    hdc: HDC,
    g: &mut Ed,
    l: &Lay,
    s: theme::Skin,
    th: &Theme,
    k: f64,
    bar_r: RECT,
) {
    let tk = Tokens::new(k);
    let Some(d) = g.dlg.as_ref() else { return };
    let (kind, vals, focus, buf, keep) = (d.kind, d.vals, d.focus, d.buf.clone(), d.keep);
    let dim = theme::mix(s.ink, s.canvas, 0.45);
    let bh = tk.ctrl_h().min(bar_r.bottom - bar_r.top - (6.0 * k).round() as i32);
    let by = bar_r.top + (bar_r.bottom - bar_r.top - bh) / 2;
    let pad = (10.0 * k).round() as i32;
    // 全条只有一种空隙 U：两物件之间就是 U；若中间夹一条分隔线，线也算一个物件，
    // 于是「物件 A — U — 线(1px) — U — 物件 B」。按钮之间、滑块之间没有线，直接 U。
    // U 取底坞图标到分隔条的目测距离量级（盒子内衬≈11 + 线旁空≈5）。
    let u = (16.0 * k).round().max(1.0) as i32;
    let sepw = 1i32; // 分隔线自身占的宽度
    // 返回按钮盒子与底坞工具键同一档：item_side 方形，图标边长只由 g.icon 决定，
    // 和外面那排工具图标一样大、同样受皮肤「图标尺寸」设置控制。
    let back_side = tk.item_side();
    let back_y = bar_r.top + (bar_r.bottom - bar_r.top - back_side) / 2;
    let disz = tk.icon_fit(back_side);
    // 图标在盒子四周留白，可见图标边缘比盒边缩进 back_inner。要让可见边缘到分隔线
    // 仍是 h，盒子就得多吃进 back_inner——这就是"把图标空量算进去"。
    let back_inner = (back_side - disz) / 2;

    // 整条内容（功能名 | ← 返回 | 参数 | 取消/确定）当成**一组居中**摆放。
    // 功能名按文字实际宽度取，右边不再留空。
    let name_w = text_w(hdc, kind.title(), g.font_b).max((20.0 * k).round() as i32);
    let btn_w = (62.0 * k).round() as i32;

    // 参数段宽度：滑块类按 HTML 的固定单元（150 宽 + 20 间距）；
    // 「调整大小」是两个「标签 + 输入框」再加一枚保持比例勾选，宽度同样写死。
    let labels = kind.labels();
    let ranges = kind.ranges();
    let n = labels.len().max(1);
    let unit_w = (150.0 * k).round() as i32;
    let ugap = u; // 滑块到滑块的间距 = 统一间距 u
    let field_w = (90.0 * k).round() as i32;
    let lab_w = (16.0 * k).round() as i32;
    let keep_txt_w = (72.0 * k).round() as i32;
    let want_w = if kind == PK::Resize {
        2 * (lab_w + (4.0 * k) as i32 + field_w) + u + lab_w + keep_txt_w
    } else {
        unit_w * n as i32 + ugap * (n as i32 - 1)
    };
    let bar_w = bar_r.right - bar_r.left;
    // 从左到右的空隙：名→线 u、线→图标 u、图标→线 u、线→参数 u、参数→线 u、
    // 线→按钮 u、两按钮之间 u（无线）：共 7 段 u + 3 条线。每处目测都是同一个 u。
    let fixed_w = name_w + disz + btn_w * 2 + u * 7 + sepw * 3;
    // 窗口窄到放不下才收参数段，保底每个单元 40 设计像素还点得着。
    let params_w = want_w.min((bar_w - pad * 2 - fixed_w).max((40.0 * k) as i32));
    let total = fixed_w + params_w;
    let mut x = bar_r.left + ((bar_w - total) / 2).max(pad);

    // 功能名：放在最左（返回图标的左边），按文字实际宽度，右边紧贴空当。
    let nr = RECT { left: x, top: by, right: x + name_w, bottom: by + bh };
    txt(
        hdc, &nr, kind.title(), s.ink, g.font_b, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
    );
    // 名 → u → 线 → u → 返回图标可见边；盒子再往外扩 back_inner（把图标空量算进去）。
    let sep1_x = nr.right + u;
    let back_vis_l = sep1_x + sepw + u;
    let bx = back_vis_l - back_inner;

    // ← 返回：和取消同义（丢弃预览、退回工具键）。画法与底坞工具键**完全同一套**：
    // 盒子取 item_side 方形、图标边长只由 g.icon 决定，和外面那排工具图标一样大。
    // 指示状态走 `iconzoom`（悬停放大 + 头顶名字），图标走同一支矢量笔。
    let back = RECT { left: bx, top: back_y, right: bx + back_side, bottom: back_y + back_side };
    // **先登记、再问悬停**，顺序和底坞工具键完全一致（`add_front` → `hot_at`）。
    // 反过来的话 `hot_at` 在这一帧的空表里找不到它，hover 永远落不上，
    // 图标颜色就永远停在常态——这就是"返回按钮不变色"的根子。
    g.dlg_ui.add_front(
        D_BACK,
        crate::ui::control::Role::IconButton,
        crate::ui::control::Variant::Ghost,
        back,
        crate::ui::control::State::default(),
    );
    {
        let bhot = hot_at(&mut g.dlg_ui, D_BACK, g.pt)
            || g.zoom_pin == crate::iconzoom::key(crate::iconzoom::GRP_ETOOL, D_BACK as u64);
        let dpane = crate::glass::pal(&s).pane;
        let iic = icon_ink(
            &s,
            crate::ui::control::State {
                hover: bhot,
                ..Default::default()
            }
            .fill(),
            dpane,
        );
        let (gx, gy, gw, gh) = crate::iconzoom::hook(
            &mut g.hover_zoom,
            hdc,
            &s,
            crate::iconzoom::GRP_ETOOL,
            D_BACK as u64,
            (
                back.left + (back_side - disz) / 2,
                back_y + (back_side - disz) / 2,
                disz,
            ),
            "返回",
            g.bar_font,
            k,
            crate::iconzoom::Side::Above,
            &l.client,
            bhot,
        );
        g.hover_zoom
            .hit_box(crate::iconzoom::key(crate::iconzoom::GRP_ETOOL, D_BACK as u64), back);
        icon_box(hdc, 21, gx, gy, gw, gh, dpane, iic);
    }
    // 图标可见右边 → u → 线 → u → 参数段左缘。
    let sep2_x = back_vis_l + disz + u;
    x = sep2_x + sepw + u;

    // 参数段就占 `params_w` 这一截，右边紧接「取消 / 确定」——中间不再拉长。
    let params_x = x;
    let params_right = params_x + params_w;

    if kind == PK::Resize {
        // 调整大小：两个输入框 + 保持纵横比，横排在这一条里（宽度固定，见上面 want_w）。
        for (i, label) in ["宽", "高"].iter().enumerate() {
            let lr = RECT { left: x, top: by, right: x + lab_w, bottom: by + bh };
            txt(hdc, &lr, label, dim, g.font_sm, DT_LEFT | DT_SINGLELINE | DT_VCENTER);
            let fr = RECT {
                left: lr.right + (4.0 * k).round() as i32,
                top: by,
                right: lr.right + (4.0 * k).round() as i32 + field_w,
                bottom: by + bh,
            };
            let st = crate::ui::control::State { focus: focus == i, ..Default::default() };
            crate::ui::field::paint(hdc, &tk, &s, &fr, &st);
            let shown = if focus == i { buf.clone() } else { format!("{:.0}", vals[i]) };
            txt(hdc, &fr, &shown, s.ink, g.font_sm, DT_CENTER | DT_SINGLELINE | DT_VCENTER);
            if focus == i && g.caret_on {
                let tw = text_w(hdc, &shown, g.font_sm);
                let cx = fr.left + (fr.right - fr.left + tw) / 2;
                let cr = RECT {
                    left: cx,
                    top: fr.top + (5.0 * k) as i32,
                    right: cx + (2.0 * k).max(1.0) as i32,
                    bottom: fr.bottom - (5.0 * k) as i32,
                };
                fill(hdc, &cr, s.ink);
            }
            g.dlg_ui.add_front(
                if i == 0 { D_FW } else { D_FH },
                crate::ui::control::Role::Input,
                crate::ui::control::Variant::Plain,
                fr,
                crate::ui::control::State::default(),
            );
            x = fr.right + u;
        }
        // 保持纵横比勾选。
        let cb = RECT {
            left: x,
            top: by + (bh - (16.0 * k) as i32) / 2,
            right: x + (16.0 * k) as i32,
            bottom: by + (bh + (16.0 * k) as i32) / 2,
        };
        fill(hdc, &cb, s.canvas);
        frame(hdc, &cb, s.line);
        if keep {
            fill(hdc, &cb, s.acc);
            glyph(
                hdc,
                g.font_sm,
                &cb,
                "✓",
                s.accent(crate::ui::palette::AccentRole::OnAccent),
            );
        }
        let kl = RECT {
            left: cb.left,
            top: by,
            right: (cb.left + lab_w + keep_txt_w).min(params_right),
            bottom: by + bh,
        };
        txt(hdc, &kl, " 保持比例", s.ink, g.font_sm, DT_LEFT | DT_SINGLELINE | DT_VCENTER);
        g.dlg_ui.add_front(
            D_KEEP,
            crate::ui::control::Role::Checkbox,
            crate::ui::control::Variant::Plain,
            kl,
            crate::ui::control::State::default(),
        );
    } else {
        // 滑块参数：每个单元固定 150 设计像素、间距 20（宽度见上面 want_w）。
        // 只有窗口窄到放不下才会小于这个值，那时按剩余宽度等比缩单元、间距减半。
        let (uw, ug) = if params_w >= want_w {
            (unit_w, ugap)
        } else {
            let half = (ugap / 2).max((4.0 * k) as i32);
            let w = ((params_w - half * (n as i32 - 1)) / n as i32).max((40.0 * k) as i32);
            (w, half)
        };
        let used = uw * n as i32 + ug * (n as i32 - 1);
        let group_x = params_x + (params_w - used).max(0) / 2;
        let lab_h = (14.0 * k).round() as i32;
        let row_gap = (7.0 * k).round() as i32;
        let track_h = (5.0 * k).round().max(3.0) as i32;
        let val_w = (44.0 * k).round() as i32;
        for (i, label) in labels.iter().enumerate() {
            let cx0 = group_x + (uw + ug) * i as i32;
            let cx1 = cx0 + uw;
            let (lo, hi) = ranges.get(i).copied().unwrap_or((0.0, 100.0));
            // 上排：标签（左，次文色）+ 数值（右，正文色），HTML .urow
            txt(
                hdc,
                &RECT { left: cx0, top: by, right: cx1 - val_w, bottom: by + lab_h },
                label, s.ink_dim, g.font_sm, DT_LEFT | DT_SINGLELINE | DT_VCENTER,
            );
            txt(
                hdc,
                &RECT { left: cx1 - val_w, top: by, right: cx1, bottom: by + lab_h },
                &fmt_val(kind, i, vals[i]), s.ink, g.font_sm, DT_RIGHT | DT_SINGLELINE | DT_VCENTER,
            );
            // 下排：5px 轨道（HTML .utrack），上排下缘再让 7px。
            let ty = by + lab_h + row_gap;
            let tr = RECT { left: cx0, top: ty, right: cx1, bottom: ty + track_h };
            dock_slider(hdc, s, k, &tr, vals[i], lo, hi);
            // 命中矩形左右和轨道一致（slider_at 按它算取值），整行高都好按。
            g.dlg_ui.add_front(
                D_SLIDER + i,
                crate::ui::control::Role::Slider,
                crate::ui::control::Variant::Plain,
                RECT { left: cx0, top: by, right: cx1, bottom: by + bh },
                crate::ui::control::State::default(),
            );
        }
    }

    // 三道竖分割线：**直接复用底坞工具键那一套**——同一个 `vline`、
    // 同一支取色 `pal.tint(pane, 0.14)`、同一段高度（上下各缩 4 设计像素）。
    // 线也是个物件：两侧各留一个完整的 u（线本身 1px），所以可见边到线 = u。
    let dpal = crate::glass::pal(&s);
    let sep_line = dpal.tint(dpal.pane, 0.14);
    let sy0 = bar_r.top + (4.0 * k) as i32;
    let sy1 = bar_r.bottom - (4.0 * k) as i32;
    vline(hdc, sep1_x, sy0, sy1, sep_line);   // 功能名 ↔ 返回
    vline(hdc, sep2_x, sy0, sy1, sep_line);   // 返回 ↔ 参数
    let sep3_x = params_right + u;
    vline(hdc, sep3_x, sy0, sy1, sep_line);   // 参数 ↔ 按钮

    // 取消 / 确定：参数 → u → 线 → u → 按钮，两按钮之间直接空 u。
    let ax = sep3_x + sepw + u;
    let cancel = RECT { left: ax, top: by, right: ax + btn_w, bottom: by + bh };
    let ok = RECT {
        left: cancel.right + u,
        top: by,
        right: cancel.right + u + btn_w,
        bottom: by + bh,
    };
    dlg_btn(hdc, g, s, cancel, D_CANCEL, "取消");
    dlg_btn(hdc, g, s, ok, D_OK, "确定");
    let _ = (l, th);
}

/// 底坞参数条上的滑块——照 `design/edit_bottom_panel_options.html` 的 .utrack 画：
/// 轨道 = field 实底 + line 描边 + 4px 圆角；走过段 = 主题色；圆头 = 正文色面 +
/// 主题色 2px 描边。和软件通用滑条（`dlg_slider`）是两套，别互相替换：
/// 通用那支走的是 hair 边 / 胶囊头，和设计稿的细轨圆头不是一个样子。
/// 配色全走皮肤槽，换肤跟随。
unsafe fn dock_slider(hdc: HDC, s: theme::Skin, k: f64, r: &RECT, v: f64, lo: f64, hi: f64) {
    let field = if s.field != 0 { s.field } else { s.canvas };
    let edge = if s.line_ctl != 0 { s.line_ctl } else { s.line };
    let rad = (4.0 * k).round().max(1.0) as i32;
    let frac = crate::ui::kit::slider_frac(v, lo, hi);
    let tw = r.right - r.left;
    let head_x = r.left + ((tw.saturating_sub(1)) as f64 * frac).round() as i32;

    // 轨道 = field 实底 + 1px 边，**两样都走覆盖率光栅器**（`fill_round` /
    // `stroke_round`，和玻璃、按钮同一支）。以前这里用 `ring` + GDI `Ellipse`：
    // 细轨上套两圈边太厚，圆头是硬边圆弧，一圈阶梯——"锯齿"就是这么来的。
    glass::fill_round(hdc, r, rad, rad, field, 255);
    glass::stroke_round(hdc, r, rad, edge, 1, 255);
    // 走过段：裁在描边内圈里（内缩 1px、圆角同步减 1），端头才不会戳出轨道边。
    if head_x > r.left + 1 {
        let fr = RECT {
            left: r.left + 1,
            top: r.top + 1,
            right: head_x.min(r.right - 1),
            bottom: r.bottom - 1,
        };
        if fr.right > fr.left && fr.bottom > fr.top {
            let ir = (rad - 1).max(0);
            glass::fill_round(hdc, &fr, ir, ir, s.acc, 255);
        }
    }
    // 圆头：直径 13 设计像素，正文色面 + 主题色 2px 描边（HTML .utrack b）。
    // 画法也走覆盖率：先铺主题色整圆，再嵌一枚内缩的正文色圆当"面"，
    // 两枚圆一起反走样，缩放看也顺——不再用 GDI 的 `Ellipse` 画硬边圈。
    let d = (13.0 * k).round().max(5.0) as i32;
    let pen_w = ((2.0 * k).round() as i32).max(1);
    let cx = head_x;
    let cy = (r.top + r.bottom) / 2;
    let er = RECT {
        left: cx - d / 2,
        top: cy - d / 2,
        right: cx - d / 2 + d,
        bottom: cy - d / 2 + d,
    };
    let orr = d / 2;
    glass::fill_round(hdc, &er, orr, orr, s.acc, 255);
    let ir = RECT {
        left: er.left + pen_w,
        top: er.top + pen_w,
        right: er.right - pen_w,
        bottom: er.bottom - pen_w,
    };
    if ir.right > ir.left && ir.bottom > ir.top {
        let irc = ((ir.right - ir.left) / 2).max(0);
        glass::fill_round(hdc, &ir, irc, irc, s.ink, 255);
    }
}

/// 框里的一根滑块（浮层对话框用）：一条细轨道 + 从左边铺到头的那一截 + 一枚胶囊头。
/// 值按 lo..hi 归一化，头压在轨道两端就是那两个极值。
unsafe fn dlg_slider(hdc: HDC, s: theme::Skin, k: f64, r: &RECT, v: f64, lo: f64, hi: f64) {
    // 滑条唯一实现：与主窗对话框、转换页同一套轨道/胶囊头/走过段。
    crate::ui::kit::slider(hdc, &Tokens::new(k), &s, *r, v, lo, hi);
}

unsafe fn dlg_btn(hdc: HDC, g: &mut Ed, s: theme::Skin, r: RECT, id: usize, label: &str) {
    // 全软件动作按钮只有一个入口：与主窗对话框、转换页同一套高度/底/边/字。
    let tk = Tokens::new(g.scale);
    let (r, st, variant) =
        crate::ui::kit::action_button(hdc, &tk, &s, r, label, true, g.font_b, s.popup, g.pt);
    g.dlg_ui
        .add_front(id, crate::ui::control::Role::Button, variant, r, st);
}

unsafe fn on_mouse_down(hwnd: HWND, x: i32, y: i32) {
    let mut g = ed().lock().unwrap();
    // 数值框输入中点到别处：先把已敲的数提交（和 Enter 同口径），再走这次点击。
    // 用 try_lock 已经拿到锁了，这里直接提交；提交会清 pane_num。
    //
    // 例外只有**同一个框**：点回自己身上既不该提交（下面会重新初始化缓冲，
    // 已敲的字就没了），也不该丢弃。以前是按 id 区间判的——点另一个数值框
    // 也算"在数值框上"，旧输入被静默丢弃，用户以为是自己打错了。
    if let Some((cur, _, _)) = g.pane_num.as_ref() {
        let cur = *cur;
        let hit_num = g
            .pane_ui
            .id_at(x, y)
            .filter(|id| (EP_NUM..EP_NUM + 200).contains(id))
            .map(|id| id - EP_NUM);
        if hit_num != Some(cur) {
            pane_num_apply(hwnd, &mut g);
        }
    }
    g.pt = (x, y);
    g.pop_dismissed = false;
    // 按下就把指针下那一枚按住：按压回馈所有档共用（果冻那档自己压得更重）。
    if !g.ctx_open && g.dlg.is_none() {
        let zk = g.hover_zoom.hit(x, y);
        if zk != crate::iconzoom::NONE {
            g.hover_zoom.press(zk, x, y);
            start_vanim(hwnd);
        }
    }
    // 右栏页签：命中表由上一帧 paint_right_pane 登记，点哪枚切哪组。
    // 右栏压在画布右侧，先于画布逻辑接，别让切页变成画布点击。
    // 下拉弹层开着时这一下只归弹层（见下面 pick 分支），不许穿透到控件上。
    if g.dlg.is_none() && !g.ctx_open && !g.pick_open {
        // 上一下是右栏的拖动且没松手（窗口还攥着 capture）：这一下点击先把它收掉。
        // 不清的话 `pane_drag` 的页内序号会被后续 move 用到别的页/别的控件上。
        drop_pane_drag(&mut g);
        // 合框曲线的通道切换圆片（HSL 的 H/S/L、RGB 曲线的 R/G/B）：圆片行
        // 不进 pane_ui 命中表（那里只登记绘布），必须在派发前先查——点圆片
        // 只切当前编辑通道，不进抓点手势。
        let chip = g.pane_chn_btns.iter().find_map(|(&base, btns)| {
            btns.iter()
                .enumerate()
                .find_map(|(k, r)| over(r, x, y).then_some((base, k)))
        });
        if let Some((base, k)) = chip {
            g.pane_curve_chn.insert(base, k);
            drop(g);
            let _ = InvalidateRect(Some(hwnd), None, false);
            return;
        }
        // 页签条压在页内容之上：内容滚过页顶之后，那些控件的矩形（登记得晚，
        // add_front 后登记者优先命中）会盖到页签条上，把「切页」这一下抢走——
        // 表现成点页签没反应、却偷偷改了一个看不见的参数。先按几何认页签。
        let tab_hit = (0..EP_TAB_NAMES.len()).find(|&i| {
            g.pane_ui
                .find(EP_TAB + i)
                .map(|k| over(&g.pane_ui.controls[k].rect, x, y))
                .unwrap_or(false)
        });
        if let Some(page) = tab_hit {
            let changed = pane_switch_to(&mut g, page);
            drop(g);
            if changed {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            return;
        }
        if let Some(id) = g.pane_ui.id_at(x, y) {
            if (EP_POWER..EP_POWER + 64).contains(&id) {
                // 工具卡电源：开关整卡（arp 出口按卡过滤）。卡上确有内容时才
                // 重算一帧并提交——空卡开关不动图，也不进撤销栈。
                let card_ix = id - EP_POWER;
                let pane = g.pane.min(EP_TAB_NAMES.len() - 1);
                // 先记录旧开关态（借用结束后再记录，避免与 get_mut 冲突）。
                let old_on = g.pane_card_on[pane].get(card_ix).copied().unwrap_or(true);
                begin_edit(&mut g, (pane, -(card_ix as i32) - 1));
                if let Some(on) = g.pane_card_on[pane].get_mut(card_ix) {
                    *on = !old_on;
                    if card_diverges(&g, pane, card_ix) {
                        if g.pane_prev.is_none() {
                            ensure_base(&mut g);
                        }
                        // 和滑杆/± 同一条后台线：卡头电源开关以前同步 pane_render
                        // 跑全尺寸算子链，点一下就把消息循环钉死。
                        pane_preview_async(hwnd, &mut g);
                        pane_commit(hwnd, &mut g);
                    }
                }
                drop(g);
                let _ = InvalidateRect(Some(hwnd), None, false);
                return;
            }
            if (EP_FOLD..EP_FOLD + 64).contains(&id) {
                // 工具卡标题：折叠/展开，作废在飞的预览与拖动。
                let card_ix = id - EP_FOLD;
                let pane = g.pane.min(EP_TAB_NAMES.len() - 1);
                if let Some(f) = g.pane_fold[pane].get_mut(card_ix) {
                    *f = !*f;
                }
                // 折叠让内容变矮：滚动量必须跟着收，否则页底空出一大块、
                // 控件全被滚到页顶之上，看起来像右栏坏了（展开同理，只是不会再超）。
                let l = lay(client(hwnd), &g);
                let max = pane_content_h(&g, pane)
                    .saturating_sub(l.page.bottom - l.page.top)
                    .max(0);
                g.pane_scroll = g.pane_scroll.min(max);
                g.pick_open = false; // 卡布局要变，弹层锚点作废
                drop_pane_drag(&mut g);
                g.pane_curve_grab = None;
                // 折叠只改布局，不动图：基准必须留住，否则展开后再点控件会从
                // 已调过的结果图重取基准，参数被重复烘焙。只清在飞的预览。
                release_vec(&mut g.pane_out_bgra);
                g.pane_out_wh = (0, 0);
                drop(g);
                let _ = InvalidateRect(Some(hwnd), None, false);
                return;
            }
            if (EP_NUM..EP_NUM + 200).contains(&id) {
                // 点进滑杆数值框：起软件输入态，缓冲填当前值，亮光标等键盘。
                let ci = id - EP_NUM;
                // 已经在这个框里打字：保持原样（重新填一遍会把用户敲的字清掉）。
                if g.pane_num.as_ref().is_some_and(|(e, _, _)| *e == ci) {
                    caret_start(&mut g);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    return;
                }
                let p = g.pane.min(EP_TAB_NAMES.len() - 1);
                let init = pane_ctls(p).get(ci).map(|t| t.init).unwrap_or(0.0);
                let cur = g.pane_vals[p].get(ci).copied().unwrap_or(init);
                let digits = match pane_ctls(p).get(ci).map(|t| t.kind) {
                    Some(PaneKind::Slide { digits, .. }) => digits,
                    _ => 2,
                };
                g.pane_num = Some((ci, format!("{:.*}", digits, cur), false));
                caret_start(&mut g);
                let _ = InvalidateRect(Some(hwnd), None, false);
                return;
            }
            if (EP_RESET..EP_RESET + 100).contains(&id) {
                // 滑杆重置按钮：恢复该控件声明的初值，用稳定基准重算并提交。
                let i = id - EP_RESET;
                pane_ctl_reset(hwnd, &mut g, i);
                let _ = InvalidateRect(Some(hwnd), None, false);
                return;
            }
            if (EP_STEP..EP_STEP + 200).contains(&id) {
                // 数值框 −/+：按控件 step 增减一格，夹在值域内，走稳定基准提交。
                let sid = id - EP_STEP;
                let i = sid / 2;
                let is_plus = sid % 2 == 1;
                let p = g.pane.min(EP_TAB_NAMES.len() - 1);
                let ctls = pane_ctls(p);
                if let Some(t) = ctls.get(i).copied() {
                    if let PaneKind::Slide { lo, hi, step, .. } = t.kind {
                        let cur = g.pane_vals[p].get(i).copied().unwrap_or(t.init);
                        let nv = (cur + if is_plus { step } else { -step }).clamp(lo, hi);
                        // 浮点步进可能因 0.1 累积偏差，按 step 量化回网格。
                        let nv = (nv / step).round() * step;
                        let nv = nv.clamp(lo, hi);
                        if (nv - cur).abs() > 1e-9 {
                            if g.pane_prev.is_none() {
                                ensure_base(&mut g);
                            }
                            begin_edit(&mut g, (p, i as i32));
                            g.pane_vals[p][i] = nv;
                            // 和滑杆拖动/松手同一条路：先出一帧小图预览，再走后台
                            // 全尺寸 commit。以前这里在 UI 线程同步 pane_render 跑
                            // 全尺寸 ART 算子链（颜色页秒级），点一下就把消息循环
                            // 钉死——这才是 ± "点击卡死"的根因。
                            pane_preview_async(hwnd, &mut g);
                            pane_commit(hwnd, &mut g);
                        }
                    }
                }
                let _ = InvalidateRect(Some(hwnd), None, false);
                return;
            }
            if (EP_CTL..EP_FOLD).contains(&id) {
                let i = id - EP_CTL;
                let pane = g.pane.min(EP_TAB_NAMES.len() - 1);
                let ctls = pane_ctls(pane);
                if let Some(t) = ctls.get(i).copied() {
                    match t.kind {
                        PaneKind::Slide { .. } => {
                            // 基准在一次编辑会话内固定：只在尚未确立时取当前图。
                            // 绝不能每次点击都重取 g.img——那张已含上一次 commit 的结果，
                            // 绝对参数(如 comp=+1 的 ×2)会被反复叠加，越调越乱。
                            if g.pane_prev.is_none() {
                                ensure_base(&mut g);
                            }
                            // 按下只登记拖动、不按落点改值：落点与圆头中心有偏差，
                            // 点一下就把值重算成另一档（双极量偏左即跳成负值）。
                            // 值只在真正的 WM_MOUSEMOVE 里按指针更新，点一下不动。
                            g.pane_drag = Some(i);
                            let _ = SetCapture(hwnd);
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        PaneKind::Check => {
                            // 勾选翻转，落稳定基准算一帧并直接提交。基准在同页多次操作间固定。
                            if g.pane_prev.is_none() {
                                ensure_base(&mut g);
                            }
                            let v = g.pane_vals[pane].get(i).copied().unwrap_or(t.init);
                            if i < g.pane_vals[pane].len() {
                                begin_edit(&mut g, (pane, i as i32));
                                g.pane_vals[pane][i] = if v >= 0.5 { 0.0 } else { 1.0 };
                            }
                            // 勾选切换走后台线，不在 UI 线程同步跑全尺寸算子。
                            pane_preview_async(hwnd, &mut g);
                            pane_commit(hwnd, &mut g);
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        PaneKind::Pick { options } => {
                            // 下拉：展开/收起选项弹层（稿子 .cbo 的 ▾），行点击选中。
                            // 弹层行登进 g.ui（id = EP_PICKROW + 选项下标），见 mouse_down
                            // 后段的 pick 分支；锚点 = combo 左下角，绘制时再算行几何。
                            if !options.is_empty() && i < g.pane_vals[pane].len() {
                                if g.pick_open && g.pick_ctl == i {
                                    g.pick_open = false; // 再点同一枚：收起
                                } else {
                                    g.pick_ctl = i;
                                    g.pick_items = options
                                        .iter()
                                        .enumerate()
                                        .map(|(n, label)| Mi { label, key: "", id: EP_PICKROW + n })
                                        .collect();
                                    let at = g
                                        .pane_ui
                                        .find(id)
                                        .map(|k| {
                                            let r = g.pane_ui.controls[k].rect;
                                            (r.left, r.bottom + 2)
                                        });
                                    if let Some(at) = at {
                                        g.pick_at = at;
                                        g.pick_open = true;
                                    }
                                }
                                let _ = InvalidateRect(Some(hwnd), None, false);
                            }
                            return;
                        }
                        PaneKind::Button => {
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        PaneKind::Curve { .. } => {
                            // 曲线编辑（抓点制，ART mycurve 手势）：
                            // 合框组先看这一下是不是点在通道切换圆片上——是就切通道，
                            // 不进拖动；否则按指针找已有点抓取，落在空白处就插一枚
                            // 新点抓着走。拖动中更新在 pane_curve_drag_update，
                            // 拖出框松手删除在 on_mouse_up。
                            let base = curve_group_base(&ctls, i);
                            let merged = curve_merged_section(ctls[base].section);
                            let act = if merged {
                                let mut switched = false;
                                if let Some(btns) = g.pane_chn_btns.get(&base) {
                                    for (k, r) in btns.iter().enumerate() {
                                        if over(r, x, y) {
                                            g.pane_curve_chn.insert(base, k);
                                            switched = true;
                                            break;
                                        }
                                    }
                                }
                                if switched {
                                    let _ = InvalidateRect(Some(hwnd), None, false);
                                    return;
                                }
                                base + *g.pane_curve_chn.get(&base).unwrap_or(&0)
                                    % curve_group_len(&ctls, base)
                            } else {
                                i
                            };
                            if let Some(r) = g.pane_ui.find(EP_CTL + act)
                                .map(|kk| g.pane_ui.controls[kk].rect)
                            {
                                let pw = (r.right - r.left).max(1) as f64;
                                let ph = (r.bottom - r.top).max(1) as f64;
                                let nx = ((x - r.left) as f64 / pw).clamp(0.0, 1.0);
                                let ny = (1.0 - (y - r.top) as f64 / ph).clamp(0.0, 1.0);
                                let diag = matches!(ctls[act].kind, PaneKind::Curve { diag: true });
                                let scale = g.scale;
                                // 曲线旧值必须在 curve_pick_or_insert 之前记：后者可能
                                // 就地插点 / 把恒等 [0.0] 升级成默认序列，之后记录拿到的
                                // 就是改过的点列，撤销会少退这一步。这里借用前先记。
                                begin_edit(&mut g, (pane, act as i32));
                                if let Some(pts) =
                                    g.pane_curves[pane].get_mut(act).and_then(|c| c.as_mut())
                                {
                                    let (idx, _) =
                                        curve_pick_or_insert(pts, diag, nx, ny, pw, ph, scale);
                                    g.pane_curve_grab = Some((act, idx, false));
                                }
                            }
                            // 记下基准图与拖动控件，移动时按抓着的点改点序列。
                            ensure_base(&mut g);
                            g.pane_drag = Some(act);
                            let _ = SetCapture(hwnd);
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        PaneKind::Wheel => {
                            // 色轮：基准图固定 + 记下拖动控件；移动时按命中点直接改 a/b。
                            if g.pane_prev.is_none() {
                                ensure_base(&mut g);
                            }
                            g.pane_drag = Some(i);
                            let _ = SetCapture(hwnd);
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        PaneKind::WheelB => {}
                        PaneKind::HueBar => {
                            // 色相条只读：点它等价于切换色相偏移滑杆焦点，仅重画。
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        PaneKind::Group => {} // 分组标题只读
                        PaneKind::Info => {}
                    }
                }
                return;
            }
            if (EP_TAB..EP_TAB + EP_TAB_NAMES.len()).contains(&id) {
                // 正常情况下上面已按几何判过页签（滚出页顶的控件矩形会抢命中），
                // 这里留一条命中表兜底，两条入口共用同一个切换函数。
                // 切页只作废上一页没确定的预览缓冲，不动基准 pane_prev：
                // 基准是所有页签共享的同一张稳定原图（Ed.pane_prev 是单个 Option），
                // 若连基准一起清，切回来时会拿「已经烘焙过本页参数的 g.img」当新基准，
                // 绝对参数被反复施加 → 越调越乱。
                if pane_switch_to(&mut g, id - EP_TAB) {
                    drop(g);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return;
            }
        }
    }
    // 右栏下拉的选项弹层浮在所有层上面：行命中就选中并提交一帧，行外只收弹层。
    if g.pick_open {
        let hit = g.ui.id_at(x, y);
        g.pick_open = false;
        g.pop_dismissed = true; // 这一下是冲着弹层去的：紧跟的双击不算画布手势
        if let Some(id) = hit {
            if (EP_PICKROW..EP_PICKROW + 64).contains(&id) {
                let idx = id - EP_PICKROW;
                let pane = g.pane.min(EP_TAB_NAMES.len() - 1);
                let i = g.pick_ctl;
                let opts = pane_ctls(pane).get(i).and_then(|t| match t.kind {
                    PaneKind::Pick { options } => Some(options),
                    _ => None,
                });
                if let Some(opts) = opts {
                    if idx < opts.len() && i < g.pane_vals[pane].len() {
                        begin_edit(&mut g, (pane, i as i32));
                        g.pane_vals[pane][i] = idx as f64;
                        if g.pane_prev.is_none() {
                            ensure_base(&mut g);
                        }
                        // 下拉选中同样走后台线，避免 UI 线程同步全尺寸渲染卡死。
                        pane_preview_async(hwnd, &mut g);
                        pane_commit(hwnd, &mut g);
                    }
                }
                drop(g);
                let _ = InvalidateRect(Some(hwnd), None, false);
                return;
            }
        }
        drop(g);
        let _ = InvalidateRect(Some(hwnd), None, false);
        return;
    }
    // 画布上的右键菜单浮在所有层上面：这一层先接。点在行上就办事，点在行外只收掉它，
    // 底下那一下照常走（不然收菜单要白按一次）。
    if g.ctx_open {
        let hit = g.ui.id_at(x, y);
        g.ctx_open = false;
        // 这一下是冲着那圈菜单去的：紧跟着的那下双击不再算"画布双击关窗"的手势。
        g.pop_dismissed = true;
        if let Some(id) = hit {
            drop(g);
            do_command(hwnd, id);
            let _ = InvalidateRect(Some(hwnd), None, false);
            return;
        }
    }
    // 左上角字标：点一下也起一轮波浪（同悬停），并弹出关于对话框。
    if over(&g.brand_rect, x, y) && g.dlg.is_none() {
        g.brand_t = 0.0;
        g.brand_live = true;
        drop(g);
        start_vanim(hwnd);
        do_command(hwnd, M_ABOUT);
        return;
    }
    // 对话框优先。参数框（docked）的控件只在底坞那一条，点在画布上不该被它吞掉：
    // 这里命中控件照旧处理，没命中就放到下面的画布分支，调参数时也能按住图拖着看。
    if g.dlg.is_some() {
        // 选择器的输入框是真子窗口（EDIT）。主窗如果还攥着鼠标捕获
        // （上一次拖滚动条 / 拖面板留下的），点击就永远进不到 EDIT 里：
        // 点不进去、打不了字，而 pick_do 又会拿状态里的旧名字把框写回去——
        // 这就是「输入文件名时不断冒出原文件名」。这里先把捕获放掉。
        if g.dlg.as_ref().is_some_and(|d| d.kind == PK::Pick) {
            let _ = ReleaseCapture();
        }
        let hit = g.dlg_ui.id_at(x, y);
        if let Some(id) = hit {
            // 选择器自己的按钮/行：命中 id 原样交回 pick；双击在它里面有含义
            //（文件夹进去、文件接受），所以这里不看别的闸。
            if id >= crate::pick::ID_BASE {
                let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
                let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
                drop(g);
                pick_do(hwnd, move |p, rect, top, k| {
                    p.click(rect, top, k, id, x, y, false, ctrl, shift)
                });
                return;
            }
            // 保存/放弃要先放锁：保存要开选择器问路径
            if id == D_SAVE {
                close_dlg(&mut g);
                drop(g);
                finalize_pick(hwnd);
                save_entry(hwnd, false, true);
                return;
            }
            if id == D_DISCARD {
                close_dlg(&mut g);
                drop(g);
                finalize_pick(hwnd);
                begin_close(hwnd);
                return;
            }
            if id == D_TITLEBAR {
                // 按住标题条：整扇框跟着手走
                if let Some(d) = g.dlg.as_ref() {
                    g.dlg_drag = Some((x - d.rect.left, y - d.rect.top));
                }
                let _ = SetCapture(hwnd);
                let _ = InvalidateRect(Some(hwnd), None, false);
                return;
            }
            if (D_SLIDER..=D_SLIDER + 2).contains(&id) {
                g.row_drag = Some(id - D_SLIDER);
                let _ = SetCapture(hwnd);
            }
            handle_dlg(hwnd, &mut g, id);
            drop(g);
            // 这一下要是把选择器关了（✕）：拆框和回执都在锁外跑。
            finalize_pick(hwnd);
            let _ = InvalidateRect(Some(hwnd), None, false);
            return;
        }
        // 只有真·模态框（退出询问/选择器/关于）才吞掉框外的按下；
        // 参数框是 docked 的，落空就让画布接着收，拖图平移照常走。
        // 吞掉这一下必须留痕：命中表为空说明这一帧没把面板画出来、控件没登记，
        // 面板看着在屏上却点不动——症状正是「保存/退出/双击全都没反应」。
        let swallow = g
            .dlg
            .as_ref()
            .filter(|d| !d.kind.docked())
            .map(|d| (d.kind, d.rect));
        if let Some((kind, r)) = swallow {
            let n = g.dlg_ui.controls.len();
            gpu_log(&format!(
                "模态框吞掉点击 kind={} 命中表={n} 框=({},{},{},{}) 点=({x},{y})",
                kind.title(),
                r.left,
                r.top,
                r.right,
                r.bottom
            ));
            // 点框外 = 取消，这是 Windows 对话框的标准行为。
            // 以前这里只是静默吞掉：面板又只占窗口中央一小块，用户在框外怎么点都没反应，
            // 观感就是「整个程序死了」。询问类生效；文件选择器点外面不关
            // （避免把已经选到一半的路径丢掉）。
            if matches!(kind, PK::Exit | PK::About) {
                close_dlg(&mut g);
                gpu_log("框外点击 -> 按取消处理，收起面板");
            }
            drop(g);
            finalize_pick(hwnd);
            let _ = InvalidateRect(Some(hwnd), None, false);
            return;
        }
    }
    // 工具条下拉（旋转/翻转选方向）
    if g.tb_open.is_some() {
        let hit = g.ui.id_at(x, y);
        if let Some(id) = hit {
            g.tb_open = None;
            drop(g);
            do_command(hwnd, id);
            let _ = InvalidateRect(Some(hwnd), None, false);
            return;
        }
        g.tb_open = None;
        // 点在旋转/翻转按钮上就是收起，别再走下面的打开分支
        if let Some(id) = g.tb_ui.id_at(x, y) {
            if id == M_ROT90 || id == M_FLIPH {
                let _ = InvalidateRect(Some(hwnd), None, false);
                return;
            }
        }
    }
    // 右上角三枚窗钮：命中按各自的方块走，和主窗同一套语义。
    if let Some(id) = g.title_ui.id_at(x, y) {
        match id {
            T_MIN => {
                // ShowWindow 同步回调 WM_GETMINMAXINFO / WM_NCHITTEST，它们也要这把锁，持锁调用必卡死
                drop(g);
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
            }
            T_MAX => {
                drop(g);
                let _ = ShowWindow(
                    hwnd,
                    if IsZoomed(hwnd).as_bool() {
                        SW_RESTORE
                    } else {
                        SW_MAXIMIZE
                    },
                );
            }
            T_CLOSE => {
                drop(g);
                request_exit(hwnd);
                return;
            }
            _ => {}
        }
        return;
    }
    // 工具条
    if let Some(id) = g.tb_ui.id_at(x, y) {
        if id != 0 {
            if id == M_ROT90 || id == M_FLIPH {
                g.tb_open = Some(id);
                let _ = InvalidateRect(Some(hwnd), None, false);
            } else {
                g.tb_open = None;
                drop(g);
                do_command(hwnd, id);
            }
        }
        return;
    }
    // 画布
    let l = lay(client(hwnd), &g);
    if over(&l.canvas, x, y) {
        if g.crop_mode {
            // 只记起点，先不动已有的框：双击确认的前一下也走这里，
            // 当场抹成零点的话后面那下双击就再也找不到框了。
            g.crop_seed = Some((x, y));
        } else {
            g.drag_pan = Some((x, y, g.pan.0, g.pan.1));
            SetCapture(hwnd);
        }
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

/// 平移能挪到哪儿：图比画布大，挪到"图边贴住画布边"为止；图比画布小就锁在正中。
/// 拖动、滚轮、方向键三条路都走这一句，不然它们各自停在不同的边界上，
/// 下一次动鼠标会被硬拉回去，看着就是图自己反向弹一下。
fn clamp_pan(g: &mut Ed, canvas: RECT) {
    let z = zoom_at(g, canvas);
    let iw = (g.iw as f64 * z) as i32;
    let ih = (g.ih as f64 * z) as i32;
    let cw = canvas.right - canvas.left;
    let ch = canvas.bottom - canvas.top;
    g.pan.0 = g
        .pan
        .0
        .clamp(-((iw - cw) / 2).max(0), ((iw - cw) / 2).max(0));
    g.pan.1 = g
        .pan
        .1
        .clamp(-((ih - ch) / 2).max(0), ((ih - ch) / 2).max(0));
}

/// 图片尺寸或缩放变了以后，把平移量重新夹回**新**边界。
///
/// 以前只有拖动、滚轮、方向键三条路夹边界。裁剪 / 旋转 / 改尺寸 / 撤销重做
/// 都是直接换掉 `g.img` 再 `refresh_dib`，`pan` 还停在旧尺寸允许的范围里：
/// 放大到 8× 再把图裁掉一半，新图只有原来的 1/4 宽，旧 `pan` 远超新边界，
/// 图整个飞出画布，用户看到的是空白，必须再拖一下才弹回来（2026-11-26 审计）。
///
/// 放在 `refresh_dib` 末尾是唯一的收口点：所有改基准尺寸的路径都经过那里。
unsafe fn reclamp_view(g: &mut Ed) {
    if g.hwnd.is_invalid() || g.iw == 0 || g.ih == 0 {
        return;
    }
    let l = lay(client(g.hwnd), g);
    clamp_pan(g, l.canvas);
}

/// 拖拽被别的点击打断（切页 / 折叠卡 / 卡电源 / 换控件）时统一收口：
/// 清掉拖动记号并放掉鼠标捕获。
///
/// 拖动时窗口攥着 capture，这一下点击照样会进来。只清 `pane_drag` 而不释放捕获，
/// 松手时 `on_mouse_up` 找不到记号、不收尾，捕获就留在窗口上，之后鼠标在别处
/// 点击仍被送进来。更糟的是 `pane_drag` 存的是**页内序号**：切页后它指向新页
/// 另一个控件，继续拖会悄悄改掉那个参数（2026-11-26 审计）。
unsafe fn drop_pane_drag(g: &mut Ed) {
    if g.pane_drag.take().is_some() {
        let _ = ReleaseCapture();
    }
}

/// 显示映射变了（平移 / 滚轮缩放）：屏幕上那圈裁切框跟着图一起走。
///
/// 框是**屏幕坐标**存的，`apply_crop` 拿「当前 `ir` + 当前 zoom」反算回图像坐标。
/// 拖图或滚轮缩放之后不重映射，框还钉在原地，用户看着框住的那块按确定，
/// 实际裁的是另一块——静默裁错，比不裁更糟。
///
/// 换算走图像坐标中转：旧屏幕 → 旧图坐标 → 新屏幕，两端口径与 `apply_crop` 一致。
fn remap_crop(g: &mut Ed, old_ir: &RECT, old_z: f64, new_ir: &RECT, new_z: f64) {
    if g.crop.is_none() && g.crop_seed.is_none() {
        return;
    }
    if old_z <= 1e-9 || new_z <= 1e-9 {
        return;
    }
    let f = |x: i32, y: i32| -> (i32, i32) {
        let ix = (x - old_ir.left) as f64 / old_z;
        let iy = (y - old_ir.top) as f64 / old_z;
        (
            new_ir.left + (ix * new_z).round() as i32,
            new_ir.top + (iy * new_z).round() as i32,
        )
    };
    if let Some((x0, y0, x1, y1)) = g.crop {
        let (a, b) = f(x0, y0);
        let (c, d) = f(x1, y1);
        g.crop = Some((a, b, c, d));
    }
    if let Some((sx, sy)) = g.crop_seed {
        let (a, b) = f(sx, sy);
        g.crop_seed = Some((a, b));
    }
}

fn sync_resize(d: &mut Dlg, edited: usize) {
    if d.kind != PK::Resize || !d.keep {
        return;
    }
    if edited == 0 {
        d.vals[1] = (d.vals[0] / d.aspect).round().clamp(1.0, 20000.0);
    } else {
        d.vals[0] = (d.vals[1] * d.aspect).round().clamp(1.0, 20000.0);
    }
}

/// 第 i 根滑块此刻鼠标压在轨道的哪一档上，折成值（吸附到这一行的步长，两头夹进值域）。
fn slider_at(g: &Ed, i: usize) -> Option<f64> {
    let d = g.dlg.as_ref()?;
    let (lo, hi) = d.kind.ranges().get(i).copied()?;
    let st = d.kind.steps().get(i).copied().unwrap_or(1.0);
    let r = g
        .dlg_ui
        .find(D_SLIDER + i)
        .map(|k| g.dlg_ui.controls[k].rect)?;
    let t = ((g.pt.0 - r.left) as f64 / (r.right - r.left).max(1) as f64).clamp(0.0, 1.0);
    let raw = lo + t * (hi - lo);
    Some(((raw / st).round() * st).clamp(lo.min(hi), lo.max(hi)))
}

/// 把第 i 行按鼠标位置落值。预览走后台线：这里只落值和快照，立刻返回，
/// 算图在 worker，算完自己贴屏——拖一路都是跟手的。
unsafe fn slide_to(hwnd: HWND, g: &mut Ed, i: usize) {
    let live = g.dlg.as_ref().map(|d| d.kind.live()).unwrap_or(false);
    let Some(v) = slider_at(g, i) else { return };
    {
        let Some(d) = g.dlg.as_mut() else { return };
        if (d.vals[i] - v).abs() < 1e-9 {
            return;
        }
        d.vals[i] = v;
        d.focus = usize::MAX;
    }
    if live {
        preview_async(hwnd, g);
    }
}

/// 点进调整大小输入框：光标亮起并起一个闪烁定时器（用编辑窗句柄，关窗时系统会自动回收定时器）。
unsafe fn caret_start(g: &mut Ed) {
    g.caret_on = true;
    if !g.hwnd.is_invalid() {
        let _ = SetTimer(Some(g.hwnd), TID_CARET, CARET_MS, None);
    }
}
/// 离开输入框 / 关对话框 / 关窗：光标灭、定时器撤。
unsafe fn caret_stop(g: &mut Ed) {
    g.caret_on = false;
    if !g.hwnd.is_invalid() {
        let _ = KillTimer(Some(g.hwnd), TID_CARET);
    }
}

unsafe fn handle_dlg(hwnd: HWND, g: &mut Ed, id: usize) {
    match id {
        D_CLOSE | D_CANCEL | D_STAY | D_BACK => {
            close_dlg(g);
            caret_stop(g);
        }
        D_OK => {
            g.dlg_drag = None;
            dlg_frost_drop(g);
            g.row_drag = None;
            if let Some(d) = g.dlg.take() {
                if d.kind == PK::About {
                    // 关于页只是读：确定就是关窗，没有可提交的东西。
                } else {
                    commit_dlg(g, &d);
                }
            }
            caret_stop(g);
        }
        id if (D_SLIDER..=D_SLIDER + 2).contains(&id) => {
            slide_to(hwnd, g, id - D_SLIDER);
        }
        D_FW | D_FH => {
            if let Some(d) = g.dlg.as_mut() {
                let i = if id == D_FW { 0 } else { 1 };
                d.focus = i;
                d.buf = format!("{:.0}", d.vals[i]);
            }
            caret_start(g);
        }
        D_KEEP => {
            if let Some(d) = g.dlg.as_mut() {
                d.keep = !d.keep;
                if d.keep {
                    d.vals[1] = (d.vals[0] / d.aspect).round().clamp(1.0, 20000.0);
                }
                d.focus = usize::MAX;
            }
            caret_stop(g);
        }
        _ => {}
    }
    let _ = InvalidateRect(Some(hwnd), None, false);
}

/// 工具栏悬停补间的代数：进条/离条各拨一档，旧节拍自己发现过期就退场。
static VAN_GEN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// 关这扇：编辑窗不带开关窗动效（他 2026-11-03 定），当场销毁窗口。
/// DestroyWindow 只能在建窗那条线上调，这几个调用点全在 UI 线程的消息处理里。
unsafe fn begin_close(hwnd: HWND) {
    let _ = DestroyWindow(hwnd);
}

/// 16ms 一格推三块浮片的悬停补间：底坞的高亮/摊标、左栏的展宽/出字。
/// 时长和主窗口 anim_tick 那四行同一套（栏宽 0.22、出字 0.18、摊标 0.18、高亮 0.14），
/// 三扇窗按同一节拍动才不会看着像两个程序。
/// HWND 不带 Send，过线程只递原始句柄，用前再包回来。
fn start_vanim(hwnd: HWND) {
    use std::sync::atomic::Ordering;
    let h = hwnd.0 as isize;
    let tag = VAN_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        let hwnd = HWND(h as *mut core::ffi::c_void);
        // 切底坞那一拍的 dt 必须按**真实经过时间**算：这一拍末尾会整窗重画，
        // 大图（降采样预览）重画一趟远不止 16ms，写死 0.016 会把 0.12s 的
        // 切换拖成近一秒。钳在 [16ms,50ms]，既不因卡一拍跳过动画，也不被拖长。
        let mut last = std::time::Instant::now();
        loop {
            std::thread::sleep(std::time::Duration::from_millis(16));
            let now = std::time::Instant::now();
            let swap_dt = (now - last).as_secs_f64().clamp(0.016, 0.05);
            last = now;
            if VAN_GEN.load(Ordering::SeqCst) != tag {
                return;
            }
            let mut alive = false;
            unsafe {
                let mut g = ed().lock().unwrap();
                let rc = client(hwnd);
                let l = lay(rc, &g);
                let in_bar = over(&l.bar, g.pt.0, g.pt.1);
                // 一次解引用再按字段借：&mut 透过 MutexGuard 每次都是重借整个 guard，
                // 四行并排写会被判成"同一对象借两次"。
                let e = &mut *g;
                // 拖着浮层时整条补间节拍冻结：这一拍只推进时间会让条/栏每 16ms 整窗
                // 重画一次，和拖动抢帧，看着就是一跳一跳的。松手后节拍自然会接着走。
                if e.dlg_drag.is_some() {
                    continue;
                }
                for (slot, on, dur) in [(&mut e.bar_t, in_bar, crate::anim::MOTION)] {
                    let nt = step_t(*slot, on, 0.016, dur);
                    if nt != *slot {
                        *slot = nt;
                        alive = true;
                    }
                }
                // 底坞「功能键 ↔ 参数条」切换：目标由当前是否开着 docked 参数决定。
                // 时长 0.12s（比原先 0.24 快一倍），dt 用真实经过时间，卡帧也按时走完。
                let swap_on = e.dlg.as_ref().is_some_and(|d| d.kind.docked());
                let nt = step_t(e.bar_swap, swap_on, swap_dt, 0.12);
                if nt != e.bar_swap {
                    e.bar_swap = nt;
                    alive = true;
                }
                // 右栏摊开/收拢：目标由「更多设置」那枚切（insp_open），时长与主窗
                // 右栏同档 0.22s。走到头 step_t 返回原值，节拍自然摘掉。
                let nt = step_t(e.insp_t, e.insp_open, swap_dt, 0.22);
                if nt != e.insp_t {
                    e.insp_t = nt;
                    alive = true;
                }
                // 字标波浪：固定时长的单向时间线，一拍 16ms 往前推。推完这一拍画回
                // 静止态并摘掉记号；指针还压着也不再重播（稿子里只跳一轮）。
                let brand_was = e.brand_live && e.brand_t < crate::glass::BRAND_WAVE_DUR;
                if brand_was {
                    e.brand_t = (e.brand_t + 0.016).min(crate::glass::BRAND_WAVE_DUR);
                    if e.brand_t >= crate::glass::BRAND_WAVE_DUR {
                        e.brand_t = 0.0;
                        e.brand_live = false;
                    }
                    alive = true;
                }
                // 图标放大：进度由画的时候推进（iconzoom::hook 里 step），这一拍只问
                // "还有没有在走的"，要不要继续刷听它。
                if e.hover_zoom.busy() {
                    alive = true;
                }
            }
            if !alive {
                return;
            }
            unsafe {
                // 开下一帧：报时长。放大扫过的那块带子这里用不上——编辑窗补间走的是
                // 整窗无效化，不像主窗那样只刷一条带子。
                ed().lock().unwrap().hover_zoom.begin(0.016);
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
    });
}

unsafe fn on_mouse_move(hwnd: HWND, x: i32, y: i32) {
    let mut g = ed().lock().unwrap();
    let old = g.pt;
    g.pt = (x, y);
    // 右栏悬停（卡头放大/悬停雾）要走 16ms 补间节拍：指针进了右栏就把节拍起起来，
    // 离开右栏后没有别的动画，节拍自己摘掉。
    if g.dlg.is_none() && !g.ctx_open && g.insp_open && over(&g.insp_rect, x, y) {
        start_vanim(hwnd);
    }
    // 选择器浮层：悬停高亮和拉框都只认它自己那张命中表，底下画布一并不跟。
    if g.dlg_drag.is_none() {
        if let Some((rect, top, k)) = g.dlg.as_ref().filter(|d| d.kind == PK::Pick).map(|d| {
            (
                d.rect,
                d.rect.top + crate::refwin::glass_strip(&g.th).h,
                g.scale,
            )
        }) {
            let redraw = match g.pick.as_mut() {
                Some(p) if p.dragging() => {
                    let _ = p.drag_move(rect, top, k, x, y);
                    true
                }
                Some(p) => p.mouse_move(rect, top, k, x, y),
                None => false,
            };
            drop(g);
            if redraw {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            return;
        }
    }
    // 磁吸那档按指针到图标中心的偏移跟手，坐标每一下都报给同一枚接口。
    g.hover_zoom.set_pt(x, y);
    // 左键已经松了（在别处松的手）：果冻那枚不能一直扁着。
    if GetKeyState(VK_LBUTTON.0 as i32) >= 0 && g.hover_zoom.release() {
        start_vanim(hwnd);
    }
    let mut dirty = old != g.pt;
    // 拖着浮层这一帧要刷的那一块：旧框 ∪ 新框，四周再放一圈影子。整窗不碰——
    // 拖动发涩就是每一下都回整窗重画（大图要重缩、壳要重算磨砂）。
    let mut panel: Option<RECT> = None;
    if let Some((sx, sy, px, py)) = g.drag_pan {
        // 鼠标怎么动，图就怎么动：`pan` 是图片矩形的屏幕位移，两轴同向累加。
        // 这里原来是 `py - (y - sy)`（注释还写"按实际手感反向"），结果上下颠倒：
        // 鼠标往下拖、图往上跑。fit 时图小于画布、`clamp_pan` 把位移钳成 0，
        // 所以只有放大之后才看得出来（用户 2026-11-26 实测）。
        let l = lay(client(hwnd), &g);
        // 改 pan 之前先把旧映射记下来：裁切框要按图像坐标跟着走（见 remap_crop）。
        let old_ir = img_rect(&g, l.canvas, l.client);
        let z = zoom_at(&g, l.canvas);
        g.pan = (px + x - sx, py + (y - sy));
        clamp_pan(&mut g, l.canvas);
        let new_ir = img_rect(&g, l.canvas, l.client);
        remap_crop(&mut g, &old_ir, z, &new_ir, z);
        // 拖图只失效画布那一块：三块栏和顶条这一帧不动，位图复用 + 只重缩图区，
        // 不再整窗重画（那是"放大后移动不流畅"的主因）。
        panel = Some(l.canvas);
        dirty = true;
    }
    if let Some((ox, oy)) = g.dlg_drag {
        let rc = client(hwnd);
        let keep = (90.0 * g.scale) as i32;
        // 影外扩和主窗 `browse.rs::shadow_off` 同一条规矩：影位图最外 8 物理像素
        // 线性收 0，但 AlphaBlend 的半像素落点可能让最后一点灰纱压在脏区边上——
        // 边界上少刷一像素，旧影就沿那条边留一道直角线（看着就是一圈方块）。
        // 多兜 4 设计像素，代价可忽略。
        let reach = crate::glass::shadow_reach(g.scale) + (4.0 * g.scale).round() as i32;
        if let Some(d) = g.dlg.as_mut() {
            let (w, h) = (d.rect.right - d.rect.left, d.rect.bottom - d.rect.top);
            // 至少留一小截在客户区里，别一路拖到找不回来
            let nx = (x - ox).clamp(rc.left - w + keep, rc.right - keep);
            let ny = (y - oy).clamp(rc.top, rc.bottom - keep);
            // 顶到边上还在推：位置一动没动，这种移动一笔都不许画。
            if nx != d.rect.left || ny != d.rect.top {
                panel = Some(RECT {
                    left: d.rect.left.min(nx) - reach,
                    top: d.rect.top.min(ny) - reach,
                    right: d.rect.right.max(nx + w) + reach,
                    bottom: d.rect.bottom.max(ny + h) + reach,
                });
                d.rect = RECT {
                    left: nx,
                    top: ny,
                    right: nx + w,
                    bottom: ny + h,
                };
            }
        }
        dirty = panel.is_none();
    }
    // 选择器那几格是真子窗口：框一挪就得跟着挪（不挪会留在旧位置上）。
    if g.dlg_drag.is_some() && g.dlg.as_ref().is_some_and(|d| d.kind == PK::Pick) {
        drop(g);
        place_pick_edits(hwnd);
        let _ = InvalidateRect(Some(hwnd), panel.as_ref().map(|r| r as *const RECT), false);
        return;
    }
    if let Some(i) = g.row_drag {
        slide_to(hwnd, &mut g, i);
        dirty = true;
    }
    if let Some(i) = g.pane_drag {
        let p = g.pane.min(EP_TAB_NAMES.len() - 1);
        let kind = pane_ctls(p).get(i).map(|t| t.kind);
        let is_curve = kind.map(|k| k.is_curve()).unwrap_or(false);
        let is_wheel = matches!(kind, Some(PaneKind::Wheel));
        if is_wheel {
            // 色轮：命中矩形 → a/b，写本控件(a)与伴生(b)。
            // 关键：只有 a/b 真变了才提交预览——和滑杆一致。鼠标每帧都会发 move，
            // 若无条件触发，一秒几十次全分辨率预览（颜色页每帧要跑 3 段算子 +
            // 多次 gamma roundtrip ≈ 1.4 秒），后台线被灌满、界面就像卡死。
            let r = g.pane_ui.find(EP_CTL + i).map(|k| g.pane_ui.controls[k].rect);
            if let Some(r) = r {
                let (a, b) = wheel_ab_at(g.pt, r);
                if i + 1 < g.pane_vals[p].len() {
                    let da = (g.pane_vals[p][i] - a).abs();
                    let db = (g.pane_vals[p][i + 1] - b).abs();
                    if da > 1e-6 || db > 1e-6 {
                        // 色轮 a/b 是一对：一次拖动合并成一步历史（否则撤销要按两次、
                        // 且中间态只还原其中一个值，画面跳一半）。
                        begin_edit(&mut g, (p, i as i32));
                        g.pane_vals[p][i] = a;
                        g.pane_vals[p][i + 1] = b;
                        pane_preview_async(hwnd, &mut g);
                    }
                }
            }
        } else if is_curve {
            if pane_curve_drag_update(&mut g, p, i) {
                pane_preview_async(hwnd, &mut g);
            }
        } else if let Some(v) = pane_slider_at(&g, i) {
            if i < g.pane_vals[p].len() && (g.pane_vals[p][i] - v).abs() > 1e-9 {
                begin_edit(&mut g, (p, i as i32));
                g.pane_vals[p][i] = v;
                pane_preview_async(hwnd, &mut g);
            }
        }
        dirty = true;
    }
    if let Some((sx, sy)) = g.crop_seed {
        g.crop = Some((sx, sy, x, y));
        dirty = true;
    }
    // 左上角字标：指针进入就起一轮波浪（方案 04），移开立刻画回静止态。
    // 和主窗同一口径：进入从 0 起跑，走完自己收；离开只重画一次。
    let bhot = g.dlg.is_none() && over(&g.brand_rect, x, y);
    if bhot != g.brand_hot {
        g.brand_hot = bhot;
        g.brand_t = 0.0;
        g.brand_live = bhot;
        dirty = true;
        if bhot {
            start_vanim(hwnd);
        }
    }
    // 悬停变化也重画
    let hot = g.tb_ui.hit(x, y).is_some() || g.title_ui.hit(x, y).is_some();
    // 弹层行已经在 `g.ui` 里，命中一起查。
    if g.ui.hit(x, y).is_some() {
        dirty = true;
    }
    if hot {
        dirty = true;
    }
    // 进条/离条拨一下补间（条内挪动不打断，走完就停）：现在只剩底坞管高亮和摊标，
    // 和悬停放大共用这一只节拍线程。左栏已取消，不再有第二条补间。
    let l = lay(client(hwnd), &g);
    let was = over(&l.bar, old.0, old.1);
    let now = over(&l.bar, x, y);
    if was != now {
        start_vanim(hwnd);
    }
    // 坞里换到另一枚：条没离手、`was == now`，光靠上面那一条起不了拍，
    // 放大就会停在最后一次移动的那一格上钉住。所以命中区也要比一次。
    let zk = g.hover_zoom.hit(x, y);
    if g.zoom_hot != zk {
        g.zoom_hot = zk;
        // 先把这一枚挂上"要放大"那一档：节拍第一次问 busy 的时候画还没跑过，
        // 不挂行就看不到有人在走，节拍当场收摊，放大停在 0。
        g.hover_zoom.arm(zk);
        start_vanim(hwnd);
    }
    // 跟手的几档（磁吸/倾斜/橡皮筋）：指针在同一枚上挪动也要重画，图标才跟得住；
    // 橡皮筋按住拖动时悬停目标可能已经滑出命中区，手里揪着的那枚也算。
    if crate::iconzoom::tracks_pt() && (zk != crate::iconzoom::NONE || g.hover_zoom.dragging()) {
        dirty = true;
    }
    // 拖动浮层这一帧只刷浮层走过的那条带：其它层（地面、大图、三块栏）都还在原地。
    if let Some(r) = panel {
        let _ = InvalidateRect(Some(hwnd), Some(&r as *const RECT), false);
        return;
    }
    if dirty {
        // 拖右栏滑杆时只脏右栏：画布上的图由预览回执（WM_EDPREVIEW）自己刷。
        // 以前每个鼠标移动都整窗重画，滑杆头得排在画布那次 HALFTONE 大图缩放
        // 后面，明明只挪了几个像素却要等十几毫秒——这就是"滑杆发涩"的另一半。
        let r = if g.pane_drag.is_some() {
            Some(&l.insp as *const RECT)
        } else {
            None
        };
        let _ = InvalidateRect(Some(hwnd), r, false);
    }
}

unsafe fn on_mouse_up(hwnd: HWND, x: i32, y: i32) {
    let mut g = ed().lock().unwrap();
    // 选择器里拉滚动条：松手收尾，这一趟只归它自己。
    if g.pick.as_ref().is_some_and(|p| p.dragging()) {
        if let Some(p) = g.pick.as_mut() {
            p.drag_end();
        }
        drop(g);
        let _ = ReleaseCapture();
        let _ = InvalidateRect(Some(hwnd), None, false);
        return;
    }
    // 果冻按压 / 橡皮筋：松手让被按的那一枚晃回去（别的档恒 false）。
    // 橡皮筋按"松手这一刻"的指针算揪出去多远，先把最后位置报进去。
    g.hover_zoom.set_pt(x, y);
    if g.hover_zoom.release() {
        start_vanim(hwnd);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
    if g.drag_pan.take().is_some() {
        let _ = ReleaseCapture();
    }
    if g.dlg_drag.take().is_some() {
        // 松手这一帧起回到"现抓底"那套：糊影作废，整窗重画把磨砂还原。
        dlg_frost_drop(&mut g);
        let _ = ReleaseCapture();
        // 拖动期间冻结的补间这一下接着走：指针已经从标题条上下来，条要回位。
        start_vanim(hwnd);
        // 松手补一整帧：拖的那几帧只刷了浮层走过的带子，浮层落定这一下再整扇对一遍，
        // 顺手把离屏缓冲里带外那块也重新画齐（下一帧若只动一小块才不会有旧像素）。
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
    if g.row_drag.take().is_some() {
        let _ = ReleaseCapture();
        // 松手把最终值补一帧预览（走后台线，不堵消息循环）
        let live = g.dlg.as_ref().map(|d| d.kind.live()).unwrap_or(true);
        if !live {
            preview_async(hwnd, &g);
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
    if g.pane_drag.take().is_some() {
        let _ = ReleaseCapture();
        // 拖出编辑框松手 = 删点（ART 手势）；删了或普通松手都提交一帧。
        let pnow = g.pane;
        pane_curve_drop(&mut g, pnow);
        // 松手定案：把这次拖动记成一步历史（同控件多次拖动已在 record 里合并）。
        commit_active(&mut g);
        pane_commit(hwnd, &mut g);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
    if let Some((sx, sy)) = g.crop_seed.take() {
        // 拖出尺寸才算新的一框；没动的这一下（双击的前一半）保留原框
        if (x - sx).abs() > 2 || (y - sy).abs() > 2 {
            g.crop = Some((sx, sy, x, y));
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

/// 双击框内 = 应用裁切；裁剪没进行中的话，画布区双击 = 关这扇（他 2026-11-03 定的，
/// 改动没保存会先问一句）。栏子、顶条、浮层上的双击照旧当普通按下，不算关闭。
unsafe fn on_mouse_double(hwnd: HWND, x: i32, y: i32) {
    let mut g = ed().lock().unwrap();
    // 选择器里的双击：文件夹进去、文件直接接受。
    if let Some(rect) = g
        .dlg
        .as_ref()
        .filter(|d| d.kind == PK::Pick)
        .map(|d| d.rect)
    {
        if over(&rect, x, y) {
            let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
            let hit = g
                .dlg_ui
                .id_at(x, y)
                .filter(|id| *id >= crate::pick::ID_BASE);
            drop(g);
            if let Some(id) = hit {
                pick_do(hwnd, move |p, rect, top, k| {
                    p.click(rect, top, k, id, x, y, true, ctrl, shift)
                });
            }
            return;
        }
    }
    let l = lay(client(hwnd), &g);
    let inside = g.crop.map(|(x0, y0, x1, y1)| {
        over(
            &RECT {
                left: x0.min(x1),
                top: y0.min(y1),
                right: x0.max(x1),
                bottom: y0.max(y1),
            },
            x,
            y,
        )
    });
    if g.crop_mode && over(&l.canvas, x, y) && inside == Some(true) {
        apply_crop(&mut g);
        let _ = InvalidateRect(Some(hwnd), None, false);
        return;
    }
    if !g.crop_mode && g.dlg.is_none() && over(&l.canvas, x, y) && !g.pop_dismissed {
        drop(g);
        request_exit(hwnd);
        return;
    }
    drop(g);
    on_mouse_down(hwnd, x, y);
}

/// 画布区右键：菜单钉在按下那一点上，只挂这一张图此刻做得动的动作。
/// 顶条/栏子/浮层/对话框上按右键不动作——那些地方各有自己的入口。
unsafe fn on_mouse_right(hwnd: HWND, x: i32, y: i32) {
    let mut g = ed().lock().unwrap();
    g.pt = (x, y);
    if g.dlg.is_some() {
        return;
    }
    if g.ctx_open {
        g.ctx_open = false;
        let _ = InvalidateRect(Some(hwnd), None, false);
        return;
    }
    // 右栏 Flat 曲线节点：右键切直角/平滑（ART 用可拖切线手柄做同一件事；
    // Diagonal 类算子序列化没有切线，直角本来就做不了，右键落在对角线上不动）。
    if !g.ctx_open {
        if let Some(id) = g.pane_ui.id_at(x, y) {
            if (EP_CTL..EP_FOLD).contains(&id) {
                let i = id - EP_CTL;
                let pane = g.pane.min(EP_TAB_NAMES.len() - 1);
                let ctls = pane_ctls(pane);
                if let Some(t) = ctls.get(i).copied() {
                    if let PaneKind::Curve { diag: false } = t.kind {
                        let base = curve_group_base(&ctls, i);
                        let act = if curve_merged_section(ctls[base].section) {
                            base + *g.pane_curve_chn.get(&base).unwrap_or(&0)
                                % curve_group_len(&ctls, base)
                        } else {
                            i
                        };
                        let scale = g.scale;
                        let hit = g.pane_ui.find(EP_CTL + act)
                            .map(|kk| g.pane_ui.controls[kk].rect)
                            .and_then(|r| {
                                let pw = (r.right - r.left).max(1) as f64;
                                let ph = (r.bottom - r.top).max(1) as f64;
                                let nx = ((x - r.left) as f64 / pw).clamp(0.0, 1.0);
                                let ny = (1.0 - (y - r.top) as f64 / ph).clamp(0.0, 1.0);
                                Some((nx, ny, pw, ph))
                            });
                        if let Some((nx, ny, pw, ph)) = hit {
                            let rg = (CURVE_GRAB_PX * scale).max(2.0);
                            if let Some(pts) =
                                g.pane_curves[pane].get_mut(act).and_then(|c| c.as_mut())
                            {
                                let cnt = pts.len().saturating_sub(1) / 4;
                                let mut best = usize::MAX;
                                let mut best_d = f64::INFINITY;
                                for k in 0..cnt {
                                    let dx = (pts[1 + k * 4] - nx).abs() * pw;
                                    let dy = (pts[2 + k * 4] - ny).abs() * ph;
                                    let d = (dx * dx + dy * dy).sqrt();
                                    if d < best_d { best_d = d; best = k; }
                                }
                                if best < cnt && best_d <= rg {
                                    let b = 1 + best * 4;
                                    let nv = if pts[b + 2] > 0.01 || pts[b + 3] > 0.01 {
                                        0.0 // 平滑 → 直角（切线归零，段变直线）
                                    } else {
                                        0.35 // 直角 → 平滑（ART 插点同款）
                                    };
                                    pts[b + 2] = nv;
                                    pts[b + 3] = nv;
                                    // 形状变了：照 Check 分支口径走后台线重算提交。
                                    if g.pane_prev.is_none() {
                                        ensure_base(&mut g);
                                    }
                                    pane_preview_async(hwnd, &mut g);
                                    pane_commit(hwnd, &mut g);
                                    drop(g);
                                    let _ = InvalidateRect(Some(hwnd), None, false);
                                    return;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let l = lay(client(hwnd), &g);
    if !over(&l.canvas, x, y) {
        return;
    }
    // 浮层只留一层：工具条下拉和右栏的下拉弹层正开着就先收掉。
    g.tb_open = None;
    g.pick_open = false;
    let items = ctx_items(&g);
    g.ctx_items = items;
    g.ctx_at = (x, y);
    g.ctx_open = true;
    let _ = InvalidateRect(Some(hwnd), None, false);
}

/// 右栏数值框提交：把输入缓冲解析成数值、夹在值域内，走和滑杆松手同一条
/// 后台线（预览 + commit），不阻塞 UI。解析不出来就当取消。
unsafe fn pane_num_apply(hwnd: HWND, g: &mut Ed) {
    let Some((ci, buf, _)) = g.pane_num.take() else { return };
    caret_stop(g);
    let Ok(mut val) = buf.trim().parse::<f64>() else {
        let _ = InvalidateRect(Some(hwnd), None, false);
        return;
    };
    let p = g.pane.min(EP_TAB_NAMES.len() - 1);
    let Some(t) = pane_ctls(p).get(ci).copied() else {
        let _ = InvalidateRect(Some(hwnd), None, false);
        return;
    };
    let (lo, hi, step) = match t.kind {
        PaneKind::Slide { lo, hi, step, .. } => (lo, hi, step),
        _ => {
            let _ = InvalidateRect(Some(hwnd), None, false);
            return;
        }
    };
    val = val.clamp(lo, hi);
    // 与 ± 同口径：量化回 step 网格再夹一次（避免 0.1 累积偏差）。
    if step > 0.0 {
        val = (val / step).round() * step;
    }
    val = val.clamp(lo, hi);
    let cur = g.pane_vals[p].get(ci).copied().unwrap_or(t.init);
    if (val - cur).abs() <= 1e-9 {
        let _ = InvalidateRect(Some(hwnd), None, false);
        return;
    }
    if g.pane_prev.is_none() {
        ensure_base(g);
    }
    begin_edit(g, (p, ci as i32));
    g.pane_vals[p][ci] = val;
    pane_preview_async(hwnd, g);
    pane_commit(hwnd, g);
    let _ = InvalidateRect(Some(hwnd), None, false);
}

unsafe fn on_char(hwnd: HWND, ch: u32) {
    let mut g = ed().lock().unwrap();
    // 右栏数值框在输入：只认数字/负号/小数点/退格/回车，其余吞掉。
    if g.pane_num.is_some() {
        match ch {
            0x0D => pane_num_apply(hwnd, &mut g), // Enter 提交
            0x08 => {
                if let Some((_, buf, typed)) = g.pane_num.as_mut() {
                    // 第一次退格 = 整串清掉：点进来时框里是当前值的完整字符串，
                    // 逐字删十几下才清空不是人干的事。
                    if *typed {
                        buf.pop();
                    } else {
                        buf.clear();
                        *typed = true;
                    }
                }
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            // **先判 c < 0x80**：`c as u8` 会把宽字符截断成 ASCII——U+0130(İ) 截成
            // '0'、U+012D 截成 '-'，中文/土耳其输入法的 WM_CHAR 会往数值框里塞垃圾。
            c if (c < 0x80 && (c as u8).is_ascii_digit())
                || c == b'-' as u32
                || c == b'.' as u32 =>
            {
                if let Some((_, buf, typed)) = g.pane_num.as_mut() {
                    // **第一次敲键替换整串**：以前是直接 push，点进「12.50」再打 5
                    // 会变成「12.505」，用户以为框坏了（2026-11-26）。
                    if !*typed {
                        buf.clear();
                        *typed = true;
                    }
                    if buf.len() < 16 {
                        buf.push(c as u8 as char);
                    }
                }
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            _ => {}
        }
        return;
    }
    let editing = g
        .dlg
        .as_ref()
        .map(|d| d.kind == PK::Resize && d.focus <= 1)
        .unwrap_or(false);
    if !editing {
        return;
    }
    if ch == 0x0D {
        if let Some(d) = g.dlg.take() {
            commit_dlg(&mut g, &d);
        }
        let _ = InvalidateRect(Some(hwnd), None, false);
        return;
    }
    let mut changed = false;
    if let Some(d) = g.dlg.as_mut() {
        match ch {
            0x08 => {
                d.buf.pop();
                changed = true;
            }
            // 同右栏数值框：宽字符先按 0x80 挡掉，别让 `as u8` 截出假数字。
            c if c < 0x80 && (c as u8).is_ascii_digit() => {
                if d.buf.len() < 5 {
                    d.buf.push(c as u8 as char);
                    changed = true;
                }
            }
            _ => {}
        }
        if changed && !d.buf.is_empty() {
            let raw = d.buf.parse::<f64>().unwrap_or(d.vals[d.focus]);
            let (i, n) = (d.focus, raw.clamp(1.0, 20000.0));
            d.vals[i] = n;
            if (raw - n).abs() > 0.5 {
                d.buf = format!("{n:.0}");
            }
            sync_resize(d, i);
        }
    }
    if changed {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

unsafe fn on_key(hwnd: HWND, vk: u32, ctrl: bool, shift: bool) {
    // 参数框开着时只认 Esc/Enter：这时 Ctrl+O 会换文件而 dlg_base 还指着旧图，
    // Esc 一还原就把旧图挂在新路径上；Ctrl+S 会把没提交的预览态写盘。
    let (dlg_open, picking, exit_ask) = {
        let g = ed().lock().unwrap();
        (
            g.dlg.is_some(),
            g.dlg.as_ref().is_some_and(|d| d.kind == PK::Pick),
            g.dlg.as_ref().is_some_and(|d| d.kind == PK::Exit),
        )
    };
    // 选择器：Esc/Enter/方向键/退格/F2 都归它自己判（在框里打字走原生 EDIT，不经过这里）。
    if picking {
        pick_do(hwnd, move |p, rect, top, k| {
            p.key(rect, top, k, vk, ctrl, shift)
        });
        return;
    }
    // 「要保存吗」这一页上 Ctrl+S 必须照旧可用：用户想保存的意图再明确不过，
    // 而这里以前一律 return，面板一弹出来就再也存不了——正是「都无法保存」。
    // 其他参数框仍不放行：那会把没提交的预览态写盘。
    if dlg_open && !matches!(vk, 0x1B | 0x0D) && !(exit_ask && vk == 0x53 && ctrl) {
        return;
    }
    match (vk, ctrl, shift) {
        (0x53, true, false) => do_command(hwnd, M_SAVE),
        (0x53, true, true) => do_command(hwnd, M_SAVEAS),
        (0x4F, true, _) => do_command(hwnd, M_OPEN),
        (0x5A, true, _) => do_command(hwnd, M_UNDO),
        (0x59, true, _) => do_command(hwnd, M_REDO),
        (0x30, true, _) => do_command(hwnd, M_FIT),
        (0x31, true, _) => do_command(hwnd, M_ACTUAL),
        (0xBB, true, _) => do_command(hwnd, M_ZOOMIN),
        (0xBD, true, _) => do_command(hwnd, M_ZOOMOUT),
        (0x1B, _, _) => {
            let mut g = ed().lock().unwrap();
            // 右栏数值框在输入：Esc 只取消这一格，不关选择/裁切/菜单。
            if g.pane_num.take().is_some() {
                caret_stop(&mut g);
                drop(g);
                let _ = InvalidateRect(Some(hwnd), None, false);
                return;
            }
            if g.dlg.is_some() {
                close_dlg(&mut g);
            } else if g.pick_open {
                g.pick_open = false;
            } else if g.ctx_open {
                g.ctx_open = false;
            } else if g.tb_open.is_some() {
                g.tb_open = None;
            } else if g.crop_mode || g.crop.is_some() {
                g.crop_mode = false;
                g.crop = None;
            }
            drop(g);
            finalize_pick(hwnd);
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        (0x0D, _, _) => {
            let mut g = ed().lock().unwrap();
            // 参数框开着时 Enter 不往下落：裁切状态是另一套，别隔着对话框应用裁切。
            if g.dlg.is_some() {
                // 但「要保存吗」是一句真询问，回车就该按默认按钮「保存」走。
                // 这里原先直接 return，等于把唯一的默认按钮吃掉：用户按回车毫无反应。
                if g.dlg.as_ref().is_some_and(|d| d.kind == PK::Exit) {
                    close_dlg(&mut g);
                    drop(g);
                    finalize_pick(hwnd);
                    save_entry(hwnd, false, true);
                }
                return;
            }
            let has = g.crop.is_some();
            if has {
                apply_crop(&mut g);
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
        (0x25..=0x28, _, _) => {
            let mut g = ed().lock().unwrap();
            // 对话框开着时方向键不动背景，免得滑块还没拖明白图先跑了
            if g.dlg.is_some() {
                return;
            }
            let step = 48;
            let l = lay(client(hwnd), &g);
            // 先记旧映射：裁切框按图像坐标跟着平移（同拖动那条）。
            let old_ir = img_rect(&g, l.canvas, l.client);
            let z = zoom_at(&g, l.canvas);
            // 符号跟拖动手势一致：按左 = 把图往左推。以前这几条反着写，
            // 于是"按住左键往左拖"和"按左键"两个方向打架。
            match vk {
                0x25 => g.pan.0 -= step,
                0x27 => g.pan.0 += step,
                0x26 => g.pan.1 -= step,
                _ => g.pan.1 += step,
            }
            clamp_pan(&mut g, l.canvas);
            let new_ir = img_rect(&g, l.canvas, l.client);
            remap_crop(&mut g, &old_ir, z, &new_ir, z);
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        _ => {}
    }
}

/// 右栏一页内容总高（含组标题、每张卡标题、卡内控件、卡间缝）。滚轮据此夹偏移。
fn pane_content_h(g: &Ed, pane: usize) -> i32 {
    let tk = Tokens::new(g.scale);
    let title_h = tk.ctrl_h();
    let row_h = tk.ctrl_h() + tk.space(Space::Xs);
    let pad = tk.space(Space::Md);
    let gap = tk.space(Space::Sm);
    let cards = pane_cards(pane);
    let mut h = title_h + gap; // 页标题 + 缝
    for (ci, card) in cards.iter().enumerate() {
        let folded = g.pane_fold[pane].get(ci).copied().unwrap_or(false);
        h += title_h; // 卡标题栏
        if !folded {
            let body: i32 = card.ctls.iter().map(|t| pane_ctl_rows(t) * row_h).sum();
            h += body;
        }
        h += pad + gap; // 卡内下衬 + 卡间缝
    }
    h
}

fn tk_ctrl_h(g: &Ed) -> i32 {
    Tokens::new(g.scale).ctrl_h()
}

/// 视口高度变了（拉窗口 / 换 DPI）之后，把右栏滚动量按新视口重夹。
///
/// 折叠卡片、切页、滚轮翻页都夹过，唯独窗口 resize 没夹：窗口一拉高，可视区变大，
/// 旧的 `pane_scroll` 就超出新上限——页底空出一大块、控件全被滚到页顶之上，
/// 看起来像右栏坏了（与折叠那条同一个病，只是触发源不同）。
unsafe fn reclamp_pane_scroll(g: &mut Ed, hwnd: HWND) {
    let l = lay(client(hwnd), g);
    let p = g.pane.min(EP_TAB_NAMES.len() - 1);
    let view = (l.page.bottom - l.page.top).max(0);
    let max = pane_content_h(g, p).saturating_sub(view).max(0);
    g.pane_scroll = g.pane_scroll.clamp(0, max);
}

unsafe fn on_wheel(hwnd: HWND, x: i32, y: i32, delta: i32) {
    let mut g = ed().lock().unwrap();
    // 下拉弹层开着：滚轮先收掉它，别让锚在旧位置的弹层跟着页面滚走。
    g.pick_open = false;
    // 选择器浮层是模态的：滚轮落在里面交给自己那几条列表，落在外面也不滚背后的图。
    if let Some((rect, top, k)) = g.dlg.as_ref().filter(|d| d.kind == PK::Pick).map(|d| {
        (
            d.rect,
            d.rect.top + crate::refwin::glass_strip(&g.th).h,
            g.scale,
        )
    }) {
        let changed = over(&rect, x, y)
            && g.pick
                .as_mut()
                .is_some_and(|p| p.wheel(rect, top, k, delta));
        drop(g);
        if changed {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        return;
    }
    // 真·模态浮层（退出询问/关于）上滚轮不该动背后的图。
    // 参数框是 docked 的，d.rect 只是浮层壳预留的居中幻影矩形，真正的控件在底坞那条；
    // 拿它挡滚轮会把画布中央一起挡掉，锐化/曝光开着就没法缩放了——这里只挡模态那几扇。
    if g.dlg
        .as_ref()
        .is_some_and(|d| !d.kind.docked() && over(&d.rect, x, y))
    {
        return;
    }
    let l = lay(client(hwnd), &g);
    // 右栏内容区：滚轮翻参数页（画布滚轮仍是缩放）。八组参数多，必须能滚。
    if g.insp_t > 0.001 && over(&l.page, x, y) {
        // 内容比可视区矮时减法为负；clamp 要求 min<=max，负值会 panic。
        // 而这里是在 Win32 回调(extern "C")里，panic 不能 unwind → 直接 abort 闪退。
        // 故 max 必须钳到 >=0，且滚动量用 saturating 算术防下溢。
        let content = pane_content_h(&g, g.pane.min(EP_TAB_NAMES.len() - 1));
        let view = l.page.bottom - l.page.top;
        let max = content.saturating_sub(view).max(0);
        let stepv = (tk_ctrl_h(&g) * 3).max(1);
        let delta_px = delta.signum().saturating_mul(stepv);
        let before = g.pane_scroll;
        let next = g.pane_scroll.saturating_sub(delta_px);
        g.pane_scroll = if max <= 0 { 0 } else { next.clamp(0, max) };
        if g.pane_scroll != before {
            // 只失效右栏页区：整窗失效会让画布那张图跟着用 StretchDIBits 重缩一遍，
            // 滚一下右栏卡一次——比左栏/平移都狠。滚动压根没动画布。
            let _ = InvalidateRect(Some(hwnd), Some(&l.page), false);
        }
        return;
    }
    if !over(&l.canvas, x, y) {
        return;
    }
    let z = zoom_at(&g, l.canvas);
    // 按 delta 比例取幂：标准一格(120)=1.25 倍，与改造前总量一致；小 delta 则细分。
    let nz = (z * ZOOM_PER_NOTCH.powf(delta as f64 / WHEEL_DELTA)).clamp(0.02, 32.0);
    let ir = img_rect(&g, l.canvas, l.client);
    let ix = (x - ir.left) as f64 / z;
    let iy = (y - ir.top) as f64 / z;
    g.fit = false;
    g.zoom = nz;
    // 预览是按 zoom 出图的（见 preview_target_wh）：缩放一变，旧尺寸预览就与
    // 新映射不匹配，清掉让画布暂时显示全尺寸主图；下一次拖控件按新 zoom 重出。
    if !g.pane_out_bgra.is_empty() || !g.prev_bgra.is_empty() {
        release_vec(&mut g.pane_out_bgra);
        g.pane_out_wh = (0, 0);
        release_vec(&mut g.prev_bgra);
        g.prev_wh = (0, 0);
        PREV_GEN.fetch_add(1, Ordering::SeqCst);
        *PREV_OUT.lock().unwrap() = None;
    }
    let w = (g.iw as f64 * nz).round() as i32;
    let h = (g.ih as f64 * nz).round() as i32;
    // 与 img_rect 同一口径：水平按整窗客户区居中，纵向按画布。
    let centered_x = l.client.left + (l.client.right - l.client.left) / 2 - w / 2;
    let centered_y = l.canvas.top + (l.canvas.bottom - l.canvas.top - h) / 2;
    g.pan.0 = x - (ix * nz).round() as i32 - centered_x;
    g.pan.1 = y - (iy * nz).round() as i32 - centered_y;
    clamp_pan(&mut g, l.canvas);
    // 裁切框按图像坐标跟着缩放（`ir` 是缩放前的旧矩形，z 是旧倍率）。
    let new_ir = img_rect(&g, l.canvas, l.client);
    remap_crop(&mut g, &ir, z, &new_ir, nz);
    let _ = InvalidateRect(Some(hwnd), None, false);
}

fn title_hit(g: &Ed, rc: RECT, y: i32) -> bool {
    // 能拖窗口的是顶上那一条带子：整条按浮片的位置算（和主窗口同一口径），条以下
    // 一律归客户区。胶囊改成按内容宽之后，它两边那两截空白照样拖着走。
    let l = lay(rc, g);
    y >= rc.top && y <= l.title.bottom
}

unsafe fn hit_test(g: &Ed, hwnd: HWND, sx: i32, sy: i32) -> LRESULT {
    let mut rc = RECT::default();
    let _ = GetWindowRect(hwnd, &mut rc);
    let x = sx - rc.left;
    let y = sy - rc.top;
    if IsZoomed(hwnd).as_bool() {
        return LRESULT(HTCLIENT as isize);
    }
    // 八向判定与 HT* 那张表都在 `ui::resize`，和主窗口同一份。
    let tk = Tokens::new(g.scale);
    if let Some(hit) = crate::ui::resize::window_edge(&rc, (sx, sy), &tk) {
        return LRESULT(hit as isize);
    }
    if title_hit(g, client(hwnd), y) {
        // 这一条带子上浮着的几样都归客户区：窗钮、参数框、还开着的那圈浮层——不然
        // HTCAPTION 先被系统拿去拖窗口，它们连鼠标消息都收不到（主窗口同一处理）。
        let on_pop = (g.tb_open.is_some() || g.ctx_open) && g.ui.hit(x, y).is_some();
        // docked 参数框的 `d.rect` 是「浮层壳预留的居中幻影矩形」，真控件在底坞那一条；
        // 拿它挡标题条，窗口顶部正中一段就永远拖不动（用户会觉得标题栏"有一段是死的"）。
        // 判据与 on_mouse_down / on_wheel 里那两处一致：只有非 docked 才算真浮层。
        let on_dlg = g
            .dlg
            .as_ref()
            .is_some_and(|d| !d.kind.docked() && over(&d.rect, x, y));
        // 字标也得放行：HTCAPTION 那一片的移动会变成 WM_NCMOUSEMOVE，悬停波浪和
        // 点击弹关于都走不到（主窗 `WM_NCHITTEST` 里同一条）。对话框开着时照旧归标题栏。
        let on_brand = g.dlg.is_none() && over(&g.brand_rect, x, y);
        if on_pop || on_dlg || on_brand || g.title_ui.hit(x, y).is_some() {
            return LRESULT(HTCLIENT as isize);
        }
        return LRESULT(HTCAPTION as isize);
    }
    let _ = (sx, sy);
    LRESULT(HTCLIENT as isize)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            let dpi = GetDpiForWindow(hwnd);
            let k = dpi as f64 / 96.0;
            let mut g = ed().lock().unwrap();
            g.hwnd = hwnd;
            g.scale = k;
            crate::frame::set_scale(k);
            g.th = Theme::new_with(&g.skin, &g.density, k, &g.look);
            let face = g.th.face.clone();
            // 重开窗时这五支字体是上一扇窗留下的：先还回去再建，否则每开关一次
            // 编辑窗就漏 5 个 GDI 句柄（GDI 上限一万）。
            for h in [g.font, g.font_sm, g.font_b, g.font_num, g.bar_font] {
                if !h.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(h.0));
                }
            }
            // 标准档的字重只有一个开关：`zf` 里的那一格就是它，所有标准字一起跟。
            let sb = g.th.zf[theme::Z_BAR].1;
            g.font = mk_font(g.th.font, sb, &face);
            g.font_sm = mk_font(g.th.font_sm, sb, &face);
            g.font_b = mk_font(g.th.font, sb, &face);
            g.font_num = mk_font(g.th.font_sm, sb, "Consolas");
            g.bar_font = mk_font(
                (g.th.zf[theme::Z_BAR].0 - 1).max(8),
                g.th.zf[theme::Z_BAR].1,
                &face,
            );
            drop(g);
            update_title(&ed().lock().unwrap());
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let dpi = ((wp.0 >> 16) & 0xffff) as u32;
            let k = dpi as f64 / 96.0;
            let mut g = ed().lock().unwrap();
            g.scale = k;
            crate::frame::set_scale(k);
            g.th = Theme::new_with(&g.skin, &g.density, k, &g.look);
            // 重建前先把旧的四支字体还回去：GDI 句柄有一万的上限，多屏来回拖会攒。
            for h in [g.font, g.font_sm, g.font_b, g.font_num, g.bar_font] {
                if !h.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(h.0));
                }
            }
            let face = g.th.face.clone();
            let sb = g.th.zf[theme::Z_BAR].1;
            g.font = mk_font(g.th.font, sb, &face);
            g.font_sm = mk_font(g.th.font_sm, sb, &face);
            g.font_b = mk_font(g.th.font, sb, &face);
            g.font_num = mk_font(g.th.font_sm, sb, "Consolas");
            g.bar_font = mk_font(
                (g.th.zf[theme::Z_BAR].0 - 1).max(8),
                g.th.zf[theme::Z_BAR].1,
                &face,
            );
            drop(g);
            let pr = &*(lp.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                None,
                pr.left,
                pr.top,
                pr.right - pr.left,
                pr.bottom - pr.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            // 换档后字号变了：选择器那几格照新档重摆一遍。
            place_pick_edits(hwnd);
            // 行高/页高跟着档位全变：右栏滚动量也要按新视口重夹（同 WM_SIZE）。
            {
                let mut g = ed().lock().unwrap();
                reclamp_pane_scroll(&mut g, hwnd);
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let rc = client(hwnd);
            // 这一帧真要重画的就是这一块（拖浮层时是浮层走过的那条带）。
            // 上屏那一笔本来就裁在它里面，可**离屏缓冲没有裁**：`BeginPaint` 给的裁剪区
            // 挂在窗口 DC 上，`CreateCompatibleDC` 新建的那张面是另一只 DC，一点裁剪都没有。
            // 于是整扇窗每帧照样从头画一遍，"只刷一条带"等于白刷——他 2026-11-10 报的
            // "还是一样"就是这。拖动帧要真的省下来，必须把裁剪区切到离屏这张面上，
            // 上屏也只贴这一块。
            let dirty = RECT {
                left: ps.rcPaint.left.max(rc.left),
                top: ps.rcPaint.top.max(rc.top),
                right: ps.rcPaint.right.min(rc.right),
                bottom: ps.rcPaint.bottom.min(rc.bottom),
            };
            // 拖动浮层的首帧必须整窗画：糊影要从"还没盖对话框的完整背景"烘，
            // 只刷那一条带的话离屏缓冲别处是空的，烘出来就是一块跟手的色板。
            // 主窗口在同一处烘 `App.dlg_frost`，这里照搬。
            let frost_first = {
                let e = ed().lock().unwrap();
                e.dlg_drag.is_some() && e.dlg.is_some() && e.dlg_frost.is_none()
            };
            // 持久后备位图：尺寸不变就复用上一帧成品，不再每帧新建销毁一张整窗位图
            // （拖图/拖浮层时那笔分配是"移动发涩"的一部分）。新面内容为空，必须整窗画。
            let mem = CreateCompatibleDC(Some(hdc));
            let (bmp, fresh) = ed_back_bmp(hdc, rc.right - rc.left, rc.bottom - rc.top);
            let full = fresh
                || frost_first
                || dirty.right <= dirty.left
                || dirty.bottom <= dirty.top
                || (dirty.left <= rc.left
                    && dirty.top <= rc.top
                    && dirty.right >= rc.right
                    && dirty.bottom >= rc.bottom);
            let old = SelectObject(mem, HGDIOBJ(bmp.0));
            let keep = if full { 0 } else { SaveDC(mem) };
            if keep != 0 {
                let _ = IntersectClipRect(mem, dirty.left, dirty.top, dirty.right, dirty.bottom);
            }
            paint(mem, hwnd, if full { rc } else { dirty });
            if keep != 0 {
                let _ = RestoreDC(mem, keep);
            }
            let (bx, by, bw, bh) = if full {
                (0, 0, rc.right, rc.bottom)
            } else {
                (
                    dirty.left,
                    dirty.top,
                    dirty.right - dirty.left,
                    dirty.bottom - dirty.top,
                )
            };
            // GPU 上屏验证路径：整窗离屏位图交给 DComp 合成，GPU 成功就不再 BitBlt
            // （两者都画会叠一层）。失败自动回退到下面这条 GDI BitBlt。
            let gpu_up = ed_gpu_ensure(hwnd, (rc.right - rc.left) as u32, (rc.bottom - rc.top) as u32)
                && ed_gpu_present();
            if !gpu_up {
                let _ = BitBlt(hdc, bx, by, bw, bh, Some(mem), bx, by, SRCCOPY);
            }
            SelectObject(mem, old);
            let _ = DeleteDC(mem); // 位图留在 ED_BACK 里复用，不删
            let _ = EndPaint(hwnd, &ps);
            // 刚打开的选择器：壳这一帧已经上屏，原生输入框现在才露面（EDITS_ARMED）。
            if EDITS_ARMED.swap(false, std::sync::atomic::Ordering::Relaxed) {
                place_pick_edits(hwnd);
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            // 视口高度变了：右栏滚动量按新可视区重夹（否则页底空白、控件滚出页顶）。
            {
                let mut g = ed().lock().unwrap();
                reclamp_pane_scroll(&mut g, hwnd);
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        // 与主窗口一致：WS_THICKFRAME 默认会被系统描一圈非客户区边框，客户区已铺满，别画
        WM_NCPAINT => LRESULT(0),
        WM_NCACTIVATE => LRESULT(1),
        // 客户区盖满整个窗口；最大化时收进工作区，别压任务栏
        WM_NCCALCSIZE => {
            if wp.0 != 0 && IsZoomed(hwnd).as_bool() {
                let p = lp.0 as *mut NCCALCSIZE_PARAMS;
                let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                let mut mi = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetMonitorInfoW(mon, &mut mi).as_bool() {
                    let rc = &mut (*p).rgrc[0];
                    rc.left = rc.left.max(mi.rcWork.left);
                    rc.top = rc.top.max(mi.rcWork.top);
                    rc.right = rc.right.min(mi.rcWork.right);
                    rc.bottom = rc.bottom.min(mi.rcWork.bottom);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lp.0 & 0xffff) as i16 as i32;
            let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
            on_mouse_down(hwnd, x, y);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lp.0 & 0xffff) as i16 as i32;
            let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
            on_mouse_up(hwnd, x, y);
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let x = (lp.0 & 0xffff) as i16 as i32;
            let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
            on_mouse_double(hwnd, x, y);
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let x = (lp.0 & 0xffff) as i16 as i32;
            let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
            on_mouse_right(hwnd, x, y);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lp.0 & 0xffff) as i16 as i32;
            let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
            on_mouse_move(hwnd, x, y);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xffff) as i16 as i32;
            let pt = POINT {
                x: (lp.0 & 0xffff) as i16 as i32,
                y: ((lp.0 >> 16) & 0xffff) as i16 as i32,
            };
            let mut c = pt;
            let _ = ScreenToClient(hwnd, &mut c);
            on_wheel(hwnd, c.x, c.y, delta);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wp.0 as u32;
            let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
            on_key(hwnd, vk, ctrl, shift);
            LRESULT(0)
        }
        WM_CHAR => {
            on_char(hwnd, wp.0 as u32);
            LRESULT(0)
        }
        WM_EDPREVIEW => {
            // 后台预览线算完一帧：收走结果贴屏。换代/关框的旧结果直接丢。
            let out = PREV_OUT.lock().unwrap().take();
            let mut canvas = None;
            if let Some(o) = out {
                let fresh = o.epoch == PREV_GEN.load(Ordering::SeqCst);
                if fresh {
                    let mut g = ed().lock().unwrap();
                    // 预览只改画布上的图，面板那一帧已由 mouse_move 自己脏过。
                    // 整窗 InvalidateRect(None) 会连玻璃糊影、全部面板一起重画，
                    // 拖滑杆时一帧多花的这几毫秒直接叠成"一顿一顿"。
                    if o.pane {
                        // 右栏滑杆那一支：贴右栏专用缓冲，和底坞参数框互不覆盖。
                        g.pane_out_bgra = o.px;
                        g.pane_out_wh = (o.w, o.h);
                        canvas = Some(lay(client(hwnd), &g).canvas);
                    } else if g.dlg.is_some() {
                        g.prev_bgra = o.px;
                        g.prev_wh = (o.w, o.h);
                        canvas = Some(lay(client(hwnd), &g).canvas);
                    }
                }
            } else {
                // **GPU 权威**：结果只在显存，没有 CPU 像素可贴，这一条消息就是
                // 「画布从显存重采一帧」的信号（见 prev_worker 的空像素分支）。
                // 以前这里因为 out 为 None 直接落空，只能靠悬停补间顺手重画——
                // 指针一离开右栏、补间停摆，最后一帧预览就贴不上来（画面比滑杆慢一拍）。
                let g = ed().lock().unwrap();
                if gpu_main_active() {
                    canvas = Some(lay(client(hwnd), &g).canvas);
                }
            }
            if let Some(r) = canvas {
                let _ = InvalidateRect(Some(hwnd), Some(&r as *const RECT), false);
            }
            LRESULT(0)
        }
        WM_EDLOAD => {
            finish_load(hwnd);
            LRESULT(0)
        }
        WM_EDCOMMIT => {
            // 后台 commit 线的全尺寸（四页叠加）结果落地。撤销点已由改值处的
            // active_op→commit_active 记参数增量，这里只换图、不 push_undo。
            // 新鲜度 = 基准 Arc 指针身份：换图/撤销/旋转等外部改动都会走 set_img
            // 清掉 pane_prev，过期回执自然作废丢弃；commit 应用自己会把同一个 Arc
            // 原样还回去（下面那行）。期间又松手的新 commit 在队列里按序应用。
            let out = COMMIT_OUT.lock().unwrap().take();
            // commit 一旦落地，留给 commit 复用的那帧预览就彻底过期了：立刻放掉，
            // 否则一整幅 BGRA 会挂到下一次预览（50MP = 200MB 白占）。
            *LAST_PANE_PREVIEW.lock().unwrap() = None;
            if let Some(o) = out {
                let mut g = ed().lock().unwrap();
                if g.pane_prev.as_ref().map(|b| Arc::ptr_eq(b, &o.base)).unwrap_or(false) {
                    // set_img 会把降采样缓存一起清掉；这里的基准还是同一个 Arc，
                    // 先摘下来再还回去，下一次拖动就不用重新降采样（省一次起手顿）。
                    let small = std::mem::take(&mut g.pane_small);
                    set_img(&mut g, o.img);
                    // 稳定基准原样还回去（同步版 pane_commit 的同款语义）。
                    g.pane_prev = Some(o.base);
                    g.pane_small = small;
                    // 预览缓冲清掉：画布从此显示全尺寸新图。在飞预览已在
                    // pane_commit 起手时换代作废（旧 epoch 回执会被丢）。
                    *PREV_OUT.lock().unwrap() = None;
                    release_vec(&mut g.pane_out_bgra);
                    g.pane_out_wh = (0, 0);
                    drop(g);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            // 输入框光标的闪烁：TID_CARET 服务于调整大小的两个输入框，
            // 也服务于右栏数值框的软件输入态（两者不会同时在场）。
            if wp.0 as usize == TID_CARET {
                let active = {
                    let g = ed().lock().unwrap();
                    g.pane_num.is_some()
                        || g
                            .dlg
                            .as_ref()
                            .map(|d| d.kind == PK::Resize && d.focus <= 1)
                            .unwrap_or(false)
                };
                if active {
                    let mut g = ed().lock().unwrap();
                    g.caret_on = !g.caret_on;
                    drop(g);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                } else {
                    // 焦点已经离开输入框：灭光标、撤定时器、清掉残留的那一竖
                    {
                        let mut g = ed().lock().unwrap();
                        g.caret_on = false;
                    }
                    let _ = KillTimer(Some(hwnd), TID_CARET);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let code = (wp.0 >> 16) & 0xffff;
            let id = (wp.0 & 0xffff) as usize;
            // 选择器的原生输入框：每敲一个字收一次，按钮亮暗、行内容都跟着走。
            if code == 0x0300 && (crate::pick::E_PATH..=crate::pick::E_RENAME).contains(&id) {
                pick_do(hwnd, |p, _, _, _| p.sync_from_edits());
            } else if code == 0 {
                do_command(hwnd, id);
            }
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wp.0 as *mut core::ffi::c_void);
            // 绘制途中原生框会把这条消息同步发回来，那一帧的锁还在同线程手里：
            // 拿不到锁就用最近一帧记下的皮肤色（同主窗那一条）。
            match ed().try_lock() {
                Ok(g) => LRESULT(crate::ui::field::ctlcolor(hdc, &g.th.skin)),
                Err(_) => LRESULT(crate::ui::field::ctlcolor_cached(hdc)),
            }
        }
        // 别处把捕获拿走（比如切窗）：选择器手里那条滚动条不能再算在拖着。
        WM_CAPTURECHANGED => {
            // 这条也可能是本线程持锁里 `ReleaseCapture` 同步回来的，那时锁还在同一个
            // 线程手上：拿不到就跳过——那条路径自己已经把拖拽账清了。
            if let Ok(mut g) = ed().try_lock() {
                if let Some(p) = g.pick.as_mut() {
                    if p.dragging() {
                        p.drag_end();
                    }
                }
            }
            LRESULT(0)
        }
        WM_NCHITTEST => {
            let x = (lp.0 & 0xffff) as i16 as i32;
            let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
            let g = ed().lock().unwrap();
            hit_test(&g, hwnd, x, y)
        }
        WM_SETCURSOR => {
            let g = ed().lock().unwrap();
            let crop = g.crop_mode && over(&lay(client(hwnd), &g).canvas, g.pt.0, g.pt.1);
            let bhot = g.brand_hot;
            drop(g);
            if crop {
                if let Ok(c) = LoadCursorW(None, IDC_CROSS) {
                    let _ = SetCursor(Some(c));
                    return LRESULT(1);
                }
            }
            if bhot {
                if let Ok(c) = LoadCursorW(None, IDC_HAND) {
                    let _ = SetCursor(Some(c));
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_GETMINMAXINFO => {
            let mm = &mut *(lp.0 as *mut MINMAXINFO);
            let k = ed().lock().unwrap().scale;
            mm.ptMinTrackSize = POINT {
                x: (680.0 * k) as i32,
                y: (480.0 * k) as i32,
            };
            let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(mon, &mut mi).as_bool() {
                let (wr, mr) = (mi.rcWork, mi.rcMonitor);
                mm.ptMaxPosition.x = wr.left - mr.left;
                mm.ptMaxPosition.y = wr.top - mr.top;
                mm.ptMaxSize.x = wr.right - wr.left;
                mm.ptMaxSize.y = wr.bottom - wr.top;
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            request_exit(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            // 撤掉 DComp 合成层，否则关窗后最后一帧残留；清拉黑，重开可重试。
            ed_gpu_release();
            ED_GPU_DEAD.store(false, Ordering::Relaxed);
            // 复位句柄：关窗后若再次打开能重新建窗（ed() 是 OnceLock 单例，不会再初始化）。
            let mut g = ed().lock().unwrap();
            // 撤掉输入框光标定时器，免得关窗后它还在 tick（关窗后下次重建 Ed 是同一单例，状态会留下来）
            caret_stop(&mut g);
            // 全幅像素和 GPU 常驻缓冲一并放掉，否则关窗后内存一直停在峰值。
            release_buffers(&mut g);
            g.hwnd = HWND::default();
            // 整窗离屏位图也放掉：ED_BACK 是主线程的 thread_local，主线程不退就一直挂着
            // （2560×1386 一张 14MB，关窗后没人再用，下次开窗重新建）。
            ed_back_release();
            // 只有独立 exe 模式关窗才退出进程；整合进主程序时主循环属于主窗口，不能带走。
            if STANDALONE.load(Ordering::SeqCst) {
                PostQuitMessage(0);
            }
            drop(g);
            // 设备被系统回收过（TDR）时，光清标志没用——下一次 dev_res() 还会拿到那块
            // 死设备，于是「重开编辑窗照样不动」。关窗是安全点（显示层已撤、缓冲已放），
            // 把管线与设备整条拆掉，重开时重新建一套。正常关窗不走这里，设备照旧常驻。
            if crate::gpu_session::device_lost() {
                crate::gpu_session::release_pipelines();
                crate::gpu_pipe::release_pipelines();
                crate::dx12::release_shared();
            }
            crate::gpu_session::clear_device_lost();
            // 把工作集还给系统。上面放掉的整窗位图/解码缓冲/GPU 显存都是大块，Windows
            // 不会因为 free 就立刻回收物理页，任务管理器「内存」会停在编辑时的峰值。
            // 用户 2026-11-25 明确要求保留这一笔（关窗后数字要小），并同步要求启动时也裁一次。
            // 注意口径：裁掉的是**工作集**，私有提交不变，脏页会写进 pagefile。
            let _ = windows::Win32::System::ProcessStatus::EmptyWorkingSet(
                windows::Win32::System::Threading::GetCurrentProcess(),
            );
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// 初始化全局 Ed：皮肤、密度、回传目标、载入首图。hwnd 在 WM_CREATE 里才落定。
fn init_ed(_path: &str, skin: &str, density: &str, notify: isize) {
    let mut g = ed().lock().unwrap();
    g.hwnd = HWND::default();
    g.skin = skin.to_string();
    g.density = density.to_string();
    g.look = Look::load(&g.skin);
    g.notify = if notify == 0 { None } else { Some(notify) };
    // 不在这里解码：先建窗、提前台，再由 open_with 起后台加载（见 start_load）。
}

/// 注册编辑窗类。整进程只注册一次。
fn ensure_class() {
    static REG: OnceLock<bool> = OnceLock::new();
    REG.get_or_init(|| unsafe {
        let hinst = HINSTANCE(GetModuleHandleW(None).unwrap().0);
        let arrow = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let cls = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            hCursor: arrow,
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            lpszClassName: PCWSTR(pw(CLASS).as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&cls) != 0
    });
}

/// 建一扇编辑窗（不跑循环），返回句柄。`frame` 是主窗给的窗口矩形（绝对坐标），
/// 抄它来摆，四扇窗的顶条/底坞/左栏在屏幕上才落在同一处（切窗动效的前提）。
unsafe fn create_ed_window(host: HWND, frame: Option<RECT>) -> Option<HWND> {
    ensure_class();
    // 落在调它的那扇窗所在屏幕的正中。WS_POPUP 不认 CW_USEDEFAULT 的层叠定位，
    // 不自己算就会甩到屏幕外去。
    let mut anchor = host;
    // 调用方给的那扇窗可能已经关了，句柄不作数就退回当前前台窗。
    if !IsWindow(Some(anchor)).as_bool() {
        anchor = GetForegroundWindow();
    }
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let mon = MonitorFromWindow(anchor, MONITOR_DEFAULTTONEAREST);
    if !GetMonitorInfoW(mon, &mut mi).as_bool() {
        let mut wa = RECT::default();
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut wa as *mut _ as *mut core::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        mi.rcWork = wa;
    }
    let (mut ww, mut wh, mut wx, mut wy) = (1180i32, 820i32, 0i32, 0i32);
    let rc = mi.rcWork;
    let (aw, ah) = (rc.right - rc.left, rc.bottom - rc.top);
    if let Some(f) = frame {
        // 主窗开着时：外框照抄主窗，四扇窗的栏才在屏幕上级级对齐。
        ww = (f.right - f.left).max(1);
        wh = (f.bottom - f.top).max(1);
        wx = f.left;
        wy = f.top;
    } else if aw > 0 && ah > 0 {
        // 没有主窗给的外框（命令行直接开）：仍铺满可用屏幕。
        ww = aw;
        wh = ah;
        wx = rc.left;
        wy = rc.top;
    }
    let hinst = HINSTANCE(GetModuleHandleW(None).unwrap().0);
    let hwnd = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        PCWSTR(pw(CLASS).as_ptr()),
        PCWSTR(pw(TITLE).as_ptr()),
        WS_POPUP | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU | WS_CLIPCHILDREN,
        wx,
        wy,
        ww,
        wh,
        None,
        None,
        Some(hinst),
        None,
    );
    let Ok(hwnd) = hwnd else {
        return None;
    };
    let dark = windows::core::BOOL::from(true);
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        &dark as *const _ as *const core::ffi::c_void,
        std::mem::size_of::<windows::core::BOOL>() as u32,
    );
    let nc = DWMNCRP_DISABLED;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_NCRENDERING_POLICY,
        &nc as *const _ as *const core::ffi::c_void,
        std::mem::size_of::<DWMNCRENDERINGPOLICY>() as u32,
    );
    let _ = ShowWindow(hwnd, SW_SHOW);
    let _ = UpdateWindow(hwnd);
    Some(hwnd)
}

/// 整合模式：在主进程内、由主消息循环驱动地打开编辑器窗口。不跑自己的消息循环。
/// `host` 是主窗口句柄，编辑器保存后通过 WM_COPYDATA 回传它（已在主程序里登记为 WM_EDIT_SAVED）。
pub unsafe fn open_with(
    host: HWND,
    path: &str,
    skin: &str,
    density: &str,
    frame: Option<RECT>,
) -> bool {
    STANDALONE.store(false, Ordering::SeqCst);
    // 已经开了一扇编辑窗：把新图灌进去、提到最前，不另开（Ed 是单例）。
    let existing = {
        let g = ed().lock().unwrap();
        if !g.hwnd.0.is_null() && IsWindow(Some(g.hwnd)).as_bool() {
            Some(g.hwnd)
        } else {
            None
        }
    };
    if let Some(h) = existing {
        if !path.is_empty() {
            open_path(h, Path::new(path));
        }
        let _ = ShowWindow(h, SW_RESTORE);
        let _ = SetForegroundWindow(h);
        return true;
    }
    init_ed(path, skin, density, host.0 as isize);
    let Some(h) = create_ed_window(host, frame) else {
        return false;
    };
    // 新窗也要提到最前（原来只有"已开窗"那支做了，首次打开总在宿主后面）。
    let _ = ShowWindow(h, SW_SHOW);
    let _ = SetForegroundWindow(h);
    let _ = BringWindowToTop(h);
    // 窗口已经在前台了，再起后台解码：画布先显示"加载中"，解完贴屏。
    if !path.is_empty() {
        start_load(h, Path::new(path));
    }
    true
}

/// 独立 exe 入口：建窗后自己跑消息循环，关窗即退出进程。
pub unsafe fn run_standalone(
    path: &str,
    skin: &str,
    density: &str,
    notify: isize,
    frame: Option<RECT>,
) {
    let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    STANDALONE.store(true, Ordering::SeqCst);
    if open_with(
        HWND(notify as *mut core::ffi::c_void),
        path,
        skin,
        density,
        frame,
    ) {
        let mut msg = MSG::default();
        loop {
            let r = GetMessageW(&mut msg, None, 0, 0);
            if !r.as_bool() {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}



