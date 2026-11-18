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

use crate::anim::{MOTION, ease_css, step_t};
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
const M_CLOSE: usize = 503;
const M_UNDO: usize = 510;
const M_REDO: usize = 511;
const M_REVERT: usize = 512;
const M_FIT: usize = 520;
const M_ACTUAL: usize = 521;
const M_ZOOMIN: usize = 522;
const M_ZOOMOUT: usize = 523;
const M_PAN: usize = 524;
const M_GRAY: usize = 530;
const M_INVERT: usize = 531;
const M_THRESHOLD: usize = 532;
const M_AUTOLEVEL: usize = 533;
const M_HUE: usize = 534;
const M_BALANCE: usize = 535;
const M_AUTOADJ: usize = 540;
const M_NORMALIZE: usize = 541;
const M_EXPOSURE: usize = 542;
const M_RESIZE: usize = 543;
const M_ROT90: usize = 544;
const M_ROT180: usize = 545;
const M_ROT270: usize = 546;
const M_FLIPH: usize = 547;
const M_FLIPV: usize = 548;
const M_CROP: usize = 549;
const M_ROTATE: usize = 553;
const M_BLUR: usize = 550;
const M_SHARPEN: usize = 551;
const M_DESPECKLE: usize = 552;
const M_BG: usize = 560;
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

const FILE_MENU: &[Mi] = &[
    mi("打开(O)...", "Ctrl+O", M_OPEN),
    mi("保存(S)", "Ctrl+S", M_SAVE),
    mi("另存为(A)...", "Ctrl+Shift+S", M_SAVEAS),
    mi("关闭(X)", "Esc", M_CLOSE),
];
const EDIT_MENU: &[Mi] = &[
    mi("撤销(U)", "Ctrl+Z", M_UNDO),
    mi("重做(R)", "Ctrl+Y", M_REDO),
    mi("还原为原图", "", M_REVERT),
];
const ZOOM_MENU: &[Mi] = &[
    mi("适应窗口(F)", "Ctrl+0", M_FIT),
    mi("实际大小(100%)", "Ctrl+1", M_ACTUAL),
    mi("放大(+)", "Ctrl++", M_ZOOMIN),
    mi("缩小(-)", "Ctrl+-", M_ZOOMOUT),
];
const COLOR_MENU: &[Mi] = &[
    mi("灰度(G)", "", M_GRAY),
    mi("反转图像(I)", "", M_INVERT),
    mi("阈值(T)...", "", M_THRESHOLD),
    mi("自动色阶调整(A)", "", M_AUTOLEVEL),
    mi("色调/饱和度(H)...", "", M_HUE),
    mi("颜色均衡(B)...", "", M_BALANCE),
];
const ADJUST_MENU: &[Mi] = &[
    mi("自动调整(A)", "", M_AUTOADJ),
    mi("标准化图像(N)", "", M_NORMALIZE),
    mi("曝光(E)...", "", M_EXPOSURE),
    mi("调整大小(R)...", "", M_RESIZE),
    mi("旋转角度(A)...", "", M_ROTATE),
    mi("向左旋转 90°", "", M_ROT270),
    mi("向右旋转 90°", "", M_ROT90),
    mi("旋转 180°", "", M_ROT180),
    mi("水平翻转（左右）", "", M_FLIPH),
    mi("垂直翻转（上下）", "", M_FLIPV),
    mi("裁剪(C)", "", M_CROP),
];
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
const FILTER_MENU: &[Mi] = &[
    mi("模糊(B)...", "", M_BLUR),
    mi("锐化(S)...", "", M_SHARPEN),
    mi("消除斑点(D)", "", M_DESPECKLE),
];
const EFFECT_MENU: &[Mi] = &[mi("背景颜色(B)...", "", M_BG)];
const HELP_MENU: &[Mi] = &[mi("关于(A)", "", M_ABOUT)];

/// 画布区右键菜单：只挂当前这张图真做得动的动作。撤销/重做没有历史时不出现，
/// 还原只在图被改过之后出现——和主窗口右键菜单同一个口径。
fn ctx_items(g: &Ed) -> Vec<Mi> {
    let mut v = vec![
        mi("保存(S)", "Ctrl+S", M_SAVE),
        mi("另存为(A)...", "Ctrl+Shift+S", M_SAVEAS),
    ];
    if !g.undo.is_empty() {
        v.push(mi("撤销(U)", "Ctrl+Z", M_UNDO));
    }
    if !g.redo.is_empty() {
        v.push(mi("重做(R)", "Ctrl+Y", M_REDO));
    }
    if g.dirty {
        v.push(mi("还原为原图", "", M_REVERT));
    }
    v.extend_from_slice(&[
        mi("向左旋转 90°", "", M_ROT270),
        mi("向右旋转 90°", "", M_ROT90),
        mi("旋转 180°", "", M_ROT180),
        mi("水平翻转（左右）", "", M_FLIPH),
        mi("垂直翻转（上下）", "", M_FLIPV),
    ]);
    v.push(if g.crop_mode && g.crop.is_some() {
        mi("应用裁剪(C)", "", M_CROP)
    } else if g.crop_mode {
        mi("退出裁剪", "Esc", M_CROP)
    } else {
        mi("裁剪(C)", "", M_CROP)
    });
    v.extend_from_slice(&[
        mi("适应窗口(F)", "Ctrl+0", M_FIT),
        mi("实际大小(100%)", "Ctrl+1", M_ACTUAL),
        mi("关闭(X)", "Esc", M_CLOSE),
    ]);
    v
}

const MENUS: &[(&str, &[Mi])] = &[
    ("文件(F)", FILE_MENU),
    ("编辑(E)", EDIT_MENU),
    ("缩放至(Z)", ZOOM_MENU),
    ("颜色(C)", COLOR_MENU),
    ("调整(A)", ADJUST_MENU),
    ("过滤(L)", FILTER_MENU),
    ("效果(X)", EFFECT_MENU),
    ("帮助(H)", HELP_MENU),
];

struct Tb {
    id: usize,
    label: &'static str,
    icon: u8,
}

/// 左栏八枚菜单图标的图码：和 MENUS 一行一条对齐。能复用工具那套图形的就复用，
/// 图形本体（文件/编辑/漏斗/星标/信息）取的是主窗口 icon_line 里同一批 SVG 路径。
const MENU_ICONS: [u8; 8] = [16, 17, 5, 10, 9, 18, 19, 20];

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
        id: M_BLUR,
        label: "模糊",
        icon: 12,
    },
    Tb {
        id: M_SHARPEN,
        label: "锐化",
        icon: 13,
    },
    Tb {
        id: M_DESPECKLE,
        label: "消除斑点",
        icon: 14,
    },
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum PK {
    Resize,
    Rotate,
    Exposure,
    Hue,
    Threshold,
    Blur,
    Sharpen,
    Balance,
    Bg,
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
            PK::Exposure => "曝光",
            PK::Hue => "色调/饱和度",
            PK::Threshold => "阈值",
            PK::Blur => "模糊",
            PK::Sharpen => "锐化",
            PK::Balance => "颜色均衡",
            PK::Bg => "背景颜色",
            PK::Exit => "保存更改",
            PK::Pick => "选择文件",
            PK::About => "关于 Xsee",
        }
    }
    fn labels(self) -> &'static [&'static str] {
        match self {
            PK::Resize => &["宽度", "高度"],
            PK::Rotate => &["角度"],
            PK::Exposure => &["曝光", "伽马"],
            PK::Hue => &["色相", "饱和度", "亮度"],
            PK::Threshold => &["阈值"],
            PK::Blur => &["半径"],
            PK::Sharpen => &["半径", "强度"],
            PK::Balance => &["红", "绿", "蓝"],
            PK::Bg => &["红", "绿", "蓝"],
            PK::Exit | PK::Pick | PK::About => &[],
        }
    }
    fn steps(self) -> &'static [f64] {
        match self {
            PK::Resize => &[1.0, 1.0],
            PK::Rotate => &[15.0],
            // 小数步长一律 0.01：色相饱和/亮度、曝光、锐化都按这个最小单位吸附。
            // 角度（色相 5°、旋转 15°）和整数类（阈值/模糊/均衡/背景/尺寸）单位不同，不变。
            PK::Exposure => &[0.01, 0.01],
            PK::Hue => &[5.0, 0.01, 0.01],
            PK::Threshold => &[5.0],
            PK::Blur => &[1.0],
            PK::Sharpen => &[0.01, 0.01],
            PK::Balance => &[5.0, 5.0, 5.0],
            PK::Bg => &[5.0, 5.0, 5.0],
            PK::Exit | PK::Pick | PK::About => &[],
        }
    }
    /// 每一行拖得到的上下限。滑块的头出不了这一档，值也一律夹在它里面。
    fn ranges(self) -> &'static [(f64, f64)] {
        match self {
            PK::Resize => &[(1.0, 20000.0), (1.0, 20000.0)],
            PK::Rotate => &[(0.0, 360.0)],
            PK::Exposure => &[(-3.0, 3.0), (0.2, 3.0)],
            PK::Hue => &[(-180.0, 180.0), (0.0, 3.0), (-1.0, 1.0)],
            PK::Threshold => &[(0.0, 255.0)],
            PK::Blur => &[(0.0, 20.0)],
            PK::Sharpen => &[(0.0, 10.0), (0.0, 3.0)],
            PK::Balance => &[(-100.0, 100.0), (-100.0, 100.0), (-100.0, 100.0)],
            PK::Bg => &[(0.0, 255.0), (0.0, 255.0), (0.0, 255.0)],
            PK::Exit | PK::Pick | PK::About => &[],
        }
    }
    /// 这一页拖滑块时要不要当场把效果算到图上给他看。
    /// 如今实时预览一律在降采样底图上算（见 `preview`），模糊/锐化也快得跟得上，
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
    img: RgbaImage,
    orig: RgbaImage,
    bgra: Vec<u8>,
    /// 首图还在后台解码（RAW 全分辨率显影要 1 秒级）：窗口已弹出，画布显示"加载中"。
    loading: bool,
    /// 解码失败的提示（画布上替代"加载中"显示）。
    load_err: Option<String>,
    /// 当前加载代号：后台解完回传时比一下，过期的结果丢掉（换图快时不会把旧图贴上来）。
    load_gen: u64,
    iw: u32,
    ih: u32,
    zoom: f64,
    fit: bool,
    pan: (i32, i32),
    undo: Vec<RgbaImage>,
    redo: Vec<RgbaImage>,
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
    /// 左边图标栏（菜单入口）悬停展开的补间：静止 56 只给图标，压上去平滑扩到 118。
    rail_t: f64,
    /// 栏宽走完之后再推这一档，标签才淡进来——和主窗口左栏同一节拍（宽先字后）。
    rail_em_t: f64,
    menu_open: Option<usize>,
    tb_open: Option<usize>,
    /// 画布区右键菜单：开没开、这一页挂哪几条、锚在鼠标那一点。
    ctx_open: bool,
    ctx_items: Vec<Mi>,
    ctx_at: (i32, i32),
    /// 这一下左键刚把右键菜单收掉：紧跟着的那下双击不算"画布双击关窗"。
    pop_dismissed: bool,
    /// 菜单条那一行（左栏图标）：命中只查它，`push_hit` 保序。
    mb_ui: crate::ui::control::Ui,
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
    dlg_base: Option<RgbaImage>,
    /// 预览底图：整张原图（与 `dlg_base` 同尺寸），实时预览就在这张上按原分辨率算，
    /// 效果与"确定"后一致。缩放/平移只改显示映射，不重裁重算。
    /// Arc 是给后台预览线用的——每次拖动快照只加引用计数，不整张深拷贝。
    dlg_prev: Option<Arc<RgbaImage>>,
    /// 降采样预览贴屏用的 BGRA 缓冲与尺寸。paint 里若有它就用它替 g.bgra/g.iw/g.ih，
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
            img: RgbaImage::new(1, 1),
            orig: RgbaImage::new(1, 1),
            bgra: vec![0; 4],
            loading: false,
            load_err: None,
            load_gen: 0,
            iw: 1,
            ih: 1,
            zoom: 1.0,
            fit: true,
            pan: (0, 0),
            undo: Vec::new(),
            redo: Vec::new(),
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
            hover_zoom: crate::iconzoom::Sheet::default(),
            zoom_hot: crate::iconzoom::NONE,
            zoom_pin: crate::iconzoom::pin_from_env(),
            dock_w: 0,
            pill_w: 0,
            rail_t: 0.0,
            rail_em_t: 0.0,
            menu_open: None,
            tb_open: None,
            ctx_open: false,
            ctx_items: Vec::new(),
            ctx_at: (0, 0),
            pop_dismissed: false,
            mb_ui: crate::ui::control::Ui::new(),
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

/// 工具条图标：24 格网 + SVG 折线，工艺照主窗口 browse.rs 的 icon()。
/// 线宽以格为单位，随按钮尺寸缩放；实心块用 alpha 叠到底色上，和设计稿的 opacity 对齐。
unsafe fn icon(hdc: HDC, code: u8, r: &RECT, bg: u32, c: u32) {
    let sz = (r.right - r.left).min(r.bottom - r.top);
    if sz <= 0 {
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
        12 => {
            // 模糊：三层同心圆
            ell_stroke_svg(hdc, x, y, u, c, 2.0, 12.0, 12.0, 8.0);
            ell_stroke_svg(hdc, x, y, u, c, 2.2, 12.0, 12.0, 4.5);
            ell_svg(hdc, x, y, u, c, bg, 1.0, 12.0, 12.0, 1.7);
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
    /// 左边那条图标栏：菜单的入口全搬到这里了
    rail: RECT,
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
    let zi = crate::ui::layout::ZoneIn {
        m,
        bar_h: h,
        // 左栏静止宽走 `L.left.w`（缺省 56），展开宽就是这一档。
        rail_open: px(118.0),
        rail_t: g.rail_t,
        // 编辑窗没有右栏，也没有目录树浮片。
        insp_t: 0.0,
        org_w: 0,
        dock_w: g.dock_w,
        pill_need: g.pill_w,
        any_page: false,
        detail: false,
        pane_head_h: 0,
        page_dy: 0,
        tree_rows: 0,
        tree_on: false,
        row: 0,
    };
    let z = th.layout.zone_rects(rc, k, &zi);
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
    let rail = z.rail;
    let bar = z.dock;
    Lay {
        client: rc,
        title,
        cap,
        rail,
        bar,
        canvas: RECT {
            left: rail.right + th.layout.left.gap_px(k, m),
            top: z.wall_t,
            right: z.wall_r,
            bottom: z.wall_b,
        },
    }
}

fn zoom_at(g: &Ed, cv: RECT) -> f64 {
    if g.fit {
        let z = (cv.right - cv.left) as f64 / g.iw.max(1) as f64;
        let z2 = (cv.bottom - cv.top) as f64 / g.ih.max(1) as f64;
        z.min(z2).max(0.01)
    } else {
        g.zoom.clamp(0.02, 32.0)
    }
}

fn img_rect(g: &Ed, cv: RECT, client: RECT) -> RECT {
    let z = zoom_at(g, cv);
    let w = (g.iw as f64 * z).round() as i32;
    let h = (g.ih as f64 * z).round() as i32;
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

fn pop_geom(g: &Ed, l: &Lay, idx: usize) -> Vec<(usize, RECT)> {
    let k = g.scale;
    let items = MENUS.get(idx).map(|m| m.1).unwrap_or(&[]);
    // 菜单从左边那条图标栏里那一行的右边往右开。锚点按展开档的栏宽算，
    // 不跟着栏子的展开动画一起走，不然弹层会滑一下。
    let ay = g
        .mb_ui
        .find(idx)
        .map(|k| g.mb_ui.controls[k].rect.top)
        .unwrap_or(l.rail.top);
    let x = l.rail.left + ((118.0 * k).round() as i32) + Tokens::new(k).space(Space::Md);
    pop_geom_at(g, items, x, ay, l.client)
}

/// 画布区右键菜单：钉在鼠标按下的那一点上。
fn ctx_pop_geom(g: &Ed, l: &Lay) -> Vec<(usize, RECT)> {
    pop_geom_at(g, &g.ctx_items, g.ctx_at.0, g.ctx_at.1, l.client)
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
        PK::Exposure => {
            if i == 0 {
                format!("{v:+.2} EV")
            } else {
                format!("{v:.2}")
            }
        }
        PK::Hue => {
            if i == 0 {
                format!("{v:+.0}°")
            } else if i == 1 {
                format!("{v:.2}×")
            } else {
                format!("{v:+.2}")
            }
        }
        PK::Threshold | PK::Blur => format!("{v:.0}"),
        PK::Sharpen => {
            if i == 0 {
                format!("{v:.2}")
            } else {
                format!("{v:.2}")
            }
        }
        PK::Balance => format!("{v:+.0}"),
        PK::Bg => format!("{v:.0}"),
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
        PK::Exposure => [0.0, 1.0, 0.0],
        PK::Hue => [0.0, 1.0, 0.0],
        PK::Threshold => [128.0, 0.0, 0.0],
        PK::Blur => [3.0, 0.0, 0.0],
        PK::Sharpen => [1.5, 0.6, 0.0],
        PK::Balance => [0.0, 0.0, 0.0],
        PK::Bg => [255.0, 255.0, 255.0],
        PK::Exit | PK::Pick | PK::About => [0.0; 3],
    };
    let rect = dlg_rect_for(&g, &l, kind);
    g.menu_open = None;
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
    g.dlg_base = if kind == PK::Exit || kind == PK::About {
        None
    } else {
        Some(g.img.clone())
    };
    // 参数功能占住底坞那一条：先备一张预览底图。原图 g.img 一丝不动，
    // 拖滑块只在底图上算、贴屏；确定时才对 dlg_base 原图全量算一遍。
    // 所有参数一律用整张原图做底图（和锐化同一套）：预览与"确定"应用的效果完全一致，
    // 滚轮缩放/拖图平移只改显示映射、不重裁重算；只有拖滑块才重算一帧。
    if kind.docked() {
        g.dlg_prev = Some(Arc::new(g.img.clone()));
    } else {
        g.dlg_prev = None;
    }
    g.prev_bgra.clear();
    g.prev_wh = (0, 0);
    // 上一代的预览结果全作废：旧后台线就算算完也贴不上来。
    PREV_GEN.fetch_add(1, Ordering::SeqCst);
    *PREV_OUT.lock().unwrap() = None;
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

unsafe fn refresh_dib(g: &mut Ed) {
    g.iw = g.img.width();
    g.ih = g.img.height();
    g.bgra.clear();
    g.bgra.reserve((g.iw as usize) * (g.ih as usize) * 4);
    for p in g.img.pixels() {
        g.bgra.extend_from_slice(&[p.0[2], p.0[1], p.0[0], p.0[3]]);
    }
}

unsafe fn push_state(g: &mut Ed, img: RgbaImage) {
    g.undo.push(img);
    if g.undo.len() > 12 {
        g.undo.remove(0);
    }
    g.redo.clear();
}

unsafe fn push_undo(g: &mut Ed) {
    let cur = g.img.clone();
    push_state(g, cur);
}

unsafe fn set_img(g: &mut Ed, img: RgbaImage) {
    g.img = img;
    refresh_dib(g);
    g.dirty = true;
    g.crop = None;
    g.crop_mode = false;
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
        PK::Exposure => {
            let mut img = base.clone();
            edit::exposure(&mut img, v[0], v[1]);
            Some(img)
        }
        PK::Hue => {
            let mut img = base.clone();
            edit::hue_sat(&mut img, v[0], v[1], v[2]);
            Some(img)
        }
        PK::Threshold => {
            let mut img = base.clone();
            edit::threshold(&mut img, v[0].clamp(0.0, 255.0) as u8);
            Some(img)
        }
        PK::Blur => {
            let mut img = base.clone();
            edit::blur(&mut img, v[0] as f32);
            Some(img)
        }
        PK::Sharpen => {
            let mut img = base.clone();
            edit::sharpen(&mut img, v[0] as f32, v[1] as f32);
            Some(img)
        }
        PK::Balance => {
            let mut img = base.clone();
            edit::color_balance(&mut img, v[0], v[1], v[2]);
            Some(img)
        }
        PK::Bg => Some(edit::flatten_bg(base, [v[0] as u8, v[1] as u8, v[2] as u8])),
        PK::Exit | PK::Pick | PK::About => None,
    }
}

/// 确定：算到"打开框时那张"上，改之前那张进撤销栈，算出来那张换进显示。
/// 预览画到屏上的那一层在这里整个作废重算，所以拖的过程中怎么中断都不会留下半成品。
unsafe fn commit_dlg(g: &mut Ed, d: &Dlg) {
    g.prev_bgra.clear();
    g.prev_wh = (0, 0);
    g.dlg_prev = None;
    // 换代 + 清回执：确定这一刻起旧预览全作废，后台线就算正在算也贴不上来。
    PREV_GEN.fetch_add(1, Ordering::SeqCst);
    *PREV_OUT.lock().unwrap() = None;
    let base = g.dlg_base.take().unwrap_or_else(|| g.img.clone());
    if let Some(img) = render_param(&base, d) {
        push_state(g, base);
        set_img(g, img);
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
    g.prev_bgra.clear();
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
        if g.dlg.is_some() {
            return;
        }
        let rc = client(hwnd);
        let (w, h) = p.size(g.scale);
        let cx = (rc.left + rc.right) / 2;
        let cy = (rc.top + rc.bottom) / 2;
        g.menu_open = None;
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
/// 算法优化见 edit::blur / edit::sharpen。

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
    /// 已按降采样比缩好的参数值
    vals: [f64; 3],
}

struct PrevOut {
    epoch: u64,
    w: u32,
    h: u32,
    /// BGRA
    px: Vec<u8>,
}

static PREV_SNAP: Mutex<Option<PrevSnap>> = Mutex::new(None);
static PREV_OUT: Mutex<Option<PrevOut>> = Mutex::new(None);
static PREV_RUNNING: AtomicBool = AtomicBool::new(false);
static PREV_GEN: AtomicU64 = AtomicU64::new(0);

/// 后台解码首图的回执：代号 + 结果（Err 是解码失败的提示文本）。
struct LoadOut {
    seq: u64,
    result: Result<RgbaImage, String>,
}
static LOAD_OUT: Mutex<Option<LoadOut>> = Mutex::new(None);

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
        let d = Dlg {
            kind: s.kind,
            rect: RECT::default(),
            vals: s.vals,
            focus: usize::MAX,
            buf: String::new(),
            keep: false,
            aspect: 1.0,
        };
        let Some(img) = render_param(&s.base, &d) else {
            continue;
        };
        let (w, h) = (img.width(), img.height());
        let mut raw = img.into_raw();
        for px in raw.chunks_exact_mut(4) {
            px.swap(0, 2); // RGBA → BGRA
        }
        *PREV_OUT.lock().unwrap() = Some(PrevOut { epoch: s.epoch, w, h, px: raw });
        unsafe {
            let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
            let _ = PostMessageW(Some(hwnd), WM_EDPREVIEW, WPARAM(0), LPARAM(0));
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
    let (base, d) = (g.dlg_prev.clone(), g.dlg.clone());
    let (Some(base), Some(d)) = (base, d) else {
        return;
    };
    // 所有参数底图都是整张原图（k=1），参数原值直接送去算，不再按采样比缩放。
    *PREV_SNAP.lock().unwrap() = Some(PrevSnap {
        epoch: PREV_GEN.load(Ordering::SeqCst),
        base,
        kind: d.kind,
        vals: d.vals,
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
    let s = format!("{TITLE} — {name}{}", if g.dirty { " *" } else { "" });
    let _ = SetWindowTextW(g.hwnd, &HSTRING::from(s));
}

/// 起一次后台加载：先在 UI 线程把旧状态清干净、置"加载中"并更新标题，
/// 再起 worker 解码（RAW 全分辨率显影要 1 秒级），解完 PostMessage 回 UI 线程贴屏。
/// 窗口不在这里等——调用方先建好窗再调它，所以窗口立刻出现、前台也先提好。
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
    g.prev_bgra.clear();
    g.prev_wh = (0, 0);
    // 后台预览线的旧活全作废（旧图算出来的帧不能贴到新文件上）。
    PREV_GEN.fetch_add(1, Ordering::SeqCst);
    *PREV_OUT.lock().unwrap() = None;
    g.path = path.to_path_buf();
    g.undo.clear();
    g.redo.clear();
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
        let result = encode::decode(&p, false);
        // 换代了就丢（用户已经切到别的图/关窗），别把旧图贴上来。
        let fresh = {
            let g = ed().lock().unwrap();
            !g.hwnd.0.is_null() && g.load_gen == mygen
        };
        *LOAD_OUT.lock().unwrap() = Some(LoadOut { seq: mygen, result });
        if fresh {
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd_raw as *mut core::ffi::c_void)), WM_EDLOAD, WPARAM(0), LPARAM(0));
            }
        }
    });
}

/// WM_EDLOAD：收走后台解码结果贴屏。
unsafe fn finish_load(hwnd: HWND) {
    let out = LOAD_OUT.lock().unwrap().take();
    let Some(out) = out else { return };
    {
        let mut g = ed().lock().unwrap();
        if g.load_gen != out.seq {
            return; // 过期回执
        }
        g.loading = false;
        match out.result {
            Ok(img) => {
                g.orig = img.clone();
                g.img = img;
                g.load_err = None;
                refresh_dib(&mut g);
                update_title(&g);
            }
            Err(e) => {
                g.load_err = Some(e);
            }
        }
    }
    let _ = InvalidateRect(Some(hwnd), None, false);
}

fn save_ext_ok(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some("jpg" | "jpeg" | "jpe" | "jfif" | "png" | "bmp" | "tif" | "tiff" | "gif")
    )
}

// 文件对话框是模态的，会泵本窗口消息；持锁弹框必然和 paint 抢同一把锁，
// 所以先在锁外选路径，再进来保存。
/// 存盘。`pick` 为真、或当前文件没名字 / 扩展名存不了时，先开自绘选择器问路径；
/// 拿到路径后在锁外落盘。`close_after` 表示这一趟是关闭询问里的「保存」，
/// 存成功就接着关窗。
unsafe fn save_entry(hwnd: HWND, pick: bool, close_after: bool) {
    let cur = ed().lock().unwrap().path.clone();
    if !pick && !cur.as_os_str().is_empty() && save_ext_ok(&cur) {
        let ok = {
            let mut g = ed().lock().unwrap();
            save_to(hwnd, &mut g, cur)
        };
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

unsafe fn save_to(_hwnd: HWND, g: &mut Ed, path: PathBuf) -> bool {
    match encode::save_rgba(&g.img, &path.to_string_lossy()) {
        Ok(()) => {
            g.path = path.clone();
            g.dirty = false;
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
        Err(_) => false,
    }
}

unsafe fn open_path(hwnd: HWND, p: &Path) {
    start_load(hwnd, p);
}

unsafe fn request_exit(hwnd: HWND) {
    let dirty = {
        let mut g = ed().lock().unwrap();
        // 参数框还开着就先收掉（预览作废、回到打开框前那张），再问要不要保存。
        // 不然关闭询问这一页会把没提交的预览定格成工作图，取消后撤销链直接跳档。
        if g.dlg.is_some() {
            close_dlg(&mut g);
        }
        g.dirty
    };
    // 选择器若刚被收掉：拆框和回执都在锁外跑。
    finalize_pick(hwnd);
    let _ = InvalidateRect(Some(hwnd), None, false);
    if dirty {
        let mut g = ed().lock().unwrap();
        open_param(hwnd, &mut g, PK::Exit);
        return;
    }
    // 有没保存的改动那一路已经弹了参数框；走到这里当场收。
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
        M_CLOSE => {
            drop(g);
            request_exit(hwnd);
            return;
        }
        M_UNDO => {
            if let Some(prev) = g.undo.pop() {
                let cur = g.img.clone();
                g.redo.push(cur);
                g.img = prev;
                refresh_dib(&mut g);
                // 撤回到和原图一模一样就不算脏了，关闭时不再问"保存更改"。
                g.dirty = g.orig != g.img;
            }
        }
        M_REDO => {
            if let Some(next) = g.redo.pop() {
                let cur = g.img.clone();
                g.undo.push(cur);
                g.img = next;
                refresh_dib(&mut g);
                g.dirty = g.orig != g.img;
            }
        }
        M_REVERT => {
            if g.orig != g.img {
                push_undo(&mut g);
                let o = g.orig.clone();
                set_img(&mut g, o);
                // 还原后就是盘上那张：不置脏，标题不带星号。
                g.dirty = false;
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
            let nz = if id == M_ZOOMIN { z * 1.25 } else { z / 1.25 };
            g.fit = false;
            g.zoom = nz.clamp(0.02, 32.0);
        }
        M_GRAY => {
            let mut img = g.img.clone();
            edit::grayscale(&mut img);
            push_undo(&mut g);
            set_img(&mut g, img);
        }
        M_INVERT => {
            let mut img = g.img.clone();
            edit::invert(&mut img);
            push_undo(&mut g);
            set_img(&mut g, img);
        }
        M_AUTOLEVEL => {
            let mut img = g.img.clone();
            edit::auto_adjust(&mut img);
            push_undo(&mut g);
            set_img(&mut g, img);
        }
        M_AUTOADJ => {
            let mut img = g.img.clone();
            edit::auto_adjust(&mut img);
            edit::normalize(&mut img);
            push_undo(&mut g);
            set_img(&mut g, img);
        }
        M_NORMALIZE => {
            let mut img = g.img.clone();
            edit::normalize(&mut img);
            push_undo(&mut g);
            set_img(&mut g, img);
        }
        M_FLIPH | M_FLIPV => {
            let img = if id == M_FLIPH {
                edit::flip_h(&g.img)
            } else {
                edit::flip_v(&g.img)
            };
            push_undo(&mut g);
            set_img(&mut g, img);
        }
        M_ROT90 | M_ROT180 | M_ROT270 => {
            let t = if id == M_ROT90 {
                1
            } else if id == M_ROT180 {
                2
            } else {
                3
            };
            let img = edit::rotate90(&g.img, t);
            push_undo(&mut g);
            set_img(&mut g, img);
        }
        M_DESPECKLE => {
            let mut img = g.img.clone();
            edit::despeckle(&mut img);
            push_undo(&mut g);
            set_img(&mut g, img);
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
        M_THRESHOLD => open_param(hwnd, &mut g, PK::Threshold),
        M_BLUR => open_param(hwnd, &mut g, PK::Blur),
        M_SHARPEN => open_param(hwnd, &mut g, PK::Sharpen),
        M_RESIZE => open_param(hwnd, &mut g, PK::Resize),
        M_ROTATE => open_param(hwnd, &mut g, PK::Rotate),
        M_EXPOSURE => open_param(hwnd, &mut g, PK::Exposure),
        M_HUE => open_param(hwnd, &mut g, PK::Hue),
        M_BALANCE => open_param(hwnd, &mut g, PK::Balance),
        M_BG => open_param(hwnd, &mut g, PK::Bg),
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
    let img = edit::crop(&g.img, cx0, cy0, cx1 - cx0, cy1 - cy0);
    push_undo(g);
    set_img(g, img);
    g.crop = None;
    g.crop_mode = false;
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

unsafe fn paint(hdc: HDC, hwnd: HWND, dirty: RECT) {
    // 空白区贴图按整屏铺，窗口只取景。
    crate::glass::set_origin(hwnd);
    let mut g = ed().lock().unwrap();
    // 命中表每帧重收：先清空，再由这一帧真正画出来的控件重新登记。
    g.ui.clear();
    // 对话框控件表同样每帧重收：底坞参数条在绘画中段登记，浮层对话框在尾段登记，
    // 两处共用这一张表，统一在帧首清一次（不能像以前那样在尾段清，会把底坞那批抹掉）。
    g.dlg_ui.clear();
    // 这一帧的气泡重新记账：没有图标被指着就不该再冒名字。
    g.hover_zoom.clear_tip();
    let rc = client(hwnd);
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

    // 左边那条图标栏就是菜单的入口：八组命令一枚图标一行，静止只给图标，
    // 指针压上去整栏往右展、标签跟着长出来——摆法、尺寸、动画全照主窗口左栏那一套。
    // 左栏的形式也交给皮肤：浮起档 = 糊影 + 落地影 + 整圈发丝边；通栏档 = 掺一层纱
    // （`sf.opacity`）+ 只描朝内那条右边线。以前这里把"浮胶囊 + 静止全透"写死，
    // 主界面换成通栏它不动。
    crate::glass::bar_body(
        hdc,
        &l.rail,
        &s,
        &th.layout.left,
        k,
        crate::glass::Sides::RIGHT,
    );
    // 内容底与栏面同一支取色（`of` = 菜单壳那一支：`sf.tint` + `sf.opacity` 的真 alpha）。
    let rail_pane = crate::glass::of(&s, k);
    let face = theme::mix(gp.wall, rail_pane.tint, rail_pane.alpha as f64 / 255.0);
    // 这一栏的字色和主窗口左栏读同一支笔 `bar(B_LEFT)`：常态统一灰、悬停和开弹层转正色。
    // 悬停底与"正在用"那档底都由 `Role::ListRow` 的角色表给出，不再手写掺色比例。
    g.mb_ui.clear();
    let tk = Tokens::new(k);
    let side = tk.item_side();
    let rr = tk.radius(side);
    let hov_spec = crate::ui::paint_gdi::resolve(
        crate::ui::control::Role::ListRow,
        crate::ui::control::Variant::Plain,
        &crate::ui::control::State {
            hover: true,
            ..crate::ui::control::State::default()
        },
        &s,
        &tk,
        side,
        gp.pane,
    );
    let on_spec = crate::ui::paint_gdi::resolve(
        crate::ui::control::Role::ListRow,
        crate::ui::control::Variant::Plain,
        &crate::ui::control::State {
            selected: true,
            ..crate::ui::control::State::default()
        },
        &s,
        &tk,
        side,
        gp.pane,
    );
    let hov_ink = hov_spec.text;
    let on_bg = on_spec.bg.unwrap_or(gp.pane);
    let on_ink = on_spec.text;
    let isz = tk.icon_fit(side);
    // 左栏菜单图标的竖缝：基准 6 设计像素（旧 4 + 整体加 2），再叠图标增量。
    let gapr = tk.icon_gap(6.0);
    // 图标列钉在栏左缘（稿子 .rk 的内衬 9），栏展宽只往右长：收起 56 时 9+38 正好
    // 居中，展开后图标不跟着挪，标签才有整条右半边可用。
    let x0 = l.rail.left + (9.0 * k).round() as i32;
    let te = ease_css(g.rail_em_t);
    let mut top = l.rail.top + (10.0 * k).round() as i32;
    for (i, (label, _)) in MENUS.iter().enumerate() {
        let r = RECT {
            left: x0,
            top,
            right: x0 + side,
            bottom: top + side,
        };
        if r.bottom > l.rail.bottom - (4.0 * k) as i32 {
            break;
        }
        // 命中区比图标宽：整条栏都是热区，指针在图标右边那截一样能按。
        let hit = RECT {
            left: l.rail.left + (4.0 * k) as i32,
            top: r.top,
            right: (r.right + (150.0 * k) as i32).min(l.rail.right),
            bottom: r.bottom,
        };
        let open = g.menu_open == Some(i);
        g.mb_ui.add_front(
            i,
            crate::ui::control::Role::Button,
            crate::ui::control::Variant::Plain,
            hit,
            crate::ui::control::State::default(),
        );
        let pt = g.pt;
        let hov = hot_at(&mut g.mb_ui, i, pt)
            || g.zoom_pin == crate::iconzoom::key(crate::iconzoom::GRP_ERAIL, i as u64);
        // 图标悬停只换图标与文字颜色，不垫底块；展开/选中的那层底仍照旧铺。
        if open {
            let hg = RECT {
                left: l.rail.left + (5.0 * k).round() as i32,
                top: r.top,
                right: l.rail.right - (5.0 * k).round() as i32,
                bottom: r.bottom,
            };
            let keep = round_clip(hdc, &hg, rr);
            fill(hdc, &hg, on_bg);
            unround(hdc, keep);
        }
        let col = if open {
            on_ink
        } else if hov {
            hov_ink
        } else {
            s.bar(theme::B_LEFT)
        };
        // 图标的透明边按它真正压着的那层底色混：悬停不再垫底，仍按栏面。
        let ibg = if open { on_bg } else { rail_pane.tint };
        // 放大走全软件图标共用那一接口。这一列不冒气泡：栏摊开时行内已经有名字了。
        let (gx, gy, gw, gh) = crate::iconzoom::hook(
            &mut g.hover_zoom,
            hdc,
            &s,
            crate::iconzoom::GRP_ERAIL,
            i as u64,
            (r.left + (side - isz) / 2, r.top + (side - isz) / 2, isz),
            "",
            gfont,
            k,
            crate::iconzoom::Side::Right,
            &room,
            hov,
        );
        // 命中按整行（图标只占当中那一格，右边那截也要算压着这一枚）。
        g.hover_zoom.hit_box(
            crate::iconzoom::key(crate::iconzoom::GRP_ERAIL, i as u64),
            hit,
        );
        icon_box(hdc, MENU_ICONS[i], gx, gy, gw, gh, ibg, col);
        if te > 0.02 {
            let lr = RECT {
                left: r.right + (10.0 * k).round() as i32,
                top: r.top,
                right: l.rail.right - (9.0 * k).round() as i32,
                bottom: r.bottom,
            };
            // 栏里只出正字：括号那枚键名在 118 宽的栏内摆不下，也读不着。
            let lab: &str = label.split('(').next().unwrap_or(*label);
            txt(
                hdc,
                &lr,
                lab,
                theme::mix(face, col, te),
                g.font,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
            );
        }
        top = r.bottom + gapr;
    }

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
    // 首图还在后台解码：画布留空等图，不画"加载中"提示。
    // （RAW 显影和机内预览效果不一致，不能拿预览过渡，否则图会跳一下；解完 finish_load 重画。）
    if g.loading {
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
    // 半径类预览底图是整张原图（open_param 里定的），滚轮缩放/拖图平移只改显示映射，
    // 不需要重裁重算——所以这里不再按视口触发预览。预览只在拖滑块（slide_to）时重算。
    // 实时预览时贴的是预览缓冲（同宽高比，显示矩形照原尺寸算正好），否则贴原图。
    let (src_w, src_h, src_ptr) = if g.prev_wh.0 > 0 && !g.prev_bgra.is_empty() {
        (
            g.prev_wh.0,
            g.prev_wh.1,
            g.prev_bgra.as_ptr() as *const core::ffi::c_void,
        )
    } else {
        (g.iw, g.ih, g.bgra.as_ptr() as *const core::ffi::c_void)
    };
    if g.iw > 1 || g.ih > 1 || g.img.as_raw().len() > 4 {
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
        // 整张图源原样铺到 ir 那一块，超出画布的部分交给上面设好的裁剪区切。
        // 别先裁源行号再按裁过的源高铺进画布：那样纵向等于"贴下边对齐"，
        // 图往下挪、画出来的内容反而往上走。目标与源必须**同比例各裁一块**。
        if ir.right > l.canvas.left
            && ir.left < l.canvas.right
            && ir.bottom > l.canvas.top
            && ir.top < l.canvas.bottom
        {
            let (sx, sy, sw, sh) = cover_crop(src_w, src_h, &ir);
            // 只贴和脏区相交的那一块：拖动浮层时每帧只脏标题条附近几十像素，
            // 整张图重缩一遍就是"按住标题栏拖动发涩"的来源；裁过之后一帧只缩一个角。
            let clip = RECT {
                left: ir.left.max(l.canvas.left).max(dirty.left),
                top: ir.top.max(l.canvas.top).max(dirty.top),
                right: ir.right.min(l.canvas.right).min(dirty.right),
                bottom: ir.bottom.min(l.canvas.bottom).min(dirty.bottom),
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
                let _ = SetStretchBltMode(hdc, HALFTONE);
                let _ = StretchDIBits(
                    hdc,
                    clip.left,
                    clip.top,
                    clip.right - clip.left,
                    clip.bottom - clip.top,
                    qx,
                    qy,
                    qw,
                    qh,
                    Some(src_ptr),
                    &bi,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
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

    // 菜单弹层：宽按内容、行高用主题的 row、热点用选中色，都跟主窗口弹层一致
    if let Some(idx) = g.menu_open {
        let rows = pop_geom(&g, &l, idx);
        let items = MENUS.get(idx).map(|m| m.1).unwrap_or(&[]);
        paint_pop(hdc, &mut g, &th, &rows, items);
    }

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

    // 参数对话框
    // 和主窗口那套一样：拖动浮层时磨砂从**拖动前烘好的整屏糊影**取。首帧整窗
    // 重画，离屏缓冲上正是还没盖对话框的完整背景，趁这一刻烘一张；之后的脏区
    // 帧只按浮层当前位置取块，不再从只画了一条的缓冲里现抓底——那正是"色块
    // 跟着窗口走"的根因（主窗口早先踩过同一坑，方法搬过来）。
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
    // 名字气泡最后画：工具条的气泡要压在栏、画布、对话框之上（那几处都已画完）。
    g.hover_zoom.draw_tip(hdc);
    let _ = hwnd;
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
        if g.dlg.as_ref().is_some_and(|d| !d.kind.docked()) {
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
    // 菜单弹层
    if let Some(_) = g.menu_open {
        let hit = g.ui.id_at(x, y);
        if let Some(id) = hit {
            g.menu_open = None;
            drop(g);
            do_command(hwnd, id);
            let _ = InvalidateRect(Some(hwnd), None, false);
            return;
        }
        // 点在菜单条上就换一栏
        if let Some(i) = g.mb_ui.id_at(x, y) {
            g.menu_open = Some(i);
            let _ = InvalidateRect(Some(hwnd), None, false);
            return;
        }
        g.menu_open = None;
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
    // 菜单条
    if let Some(i) = g.mb_ui.id_at(x, y) {
        let same = g.menu_open == Some(i);
        g.tb_open = None;
        g.menu_open = if same { None } else { Some(i) };
        let _ = InvalidateRect(Some(hwnd), None, false);
        return;
    }
    // 工具条
    if let Some(id) = g.tb_ui.id_at(x, y) {
        if id != 0 {
            if id == M_ROT90 || id == M_FLIPH {
                g.tb_open = Some(id);
                g.menu_open = None;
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
                let in_rail = over(&l.rail, g.pt.0, g.pt.1);
                // 一次解引用再按字段借：&mut 透过 MutexGuard 每次都是重借整个 guard，
                // 四行并排写会被判成"同一对象借两次"。
                let e = &mut *g;
                // 拖着浮层时整条补间节拍冻结：这一拍只推进时间会让条/栏每 16ms 整窗
                // 重画一次，和拖动抢帧，看着就是一跳一跳的。松手后节拍自然会接着走。
                if e.dlg_drag.is_some() {
                    continue;
                }
                for (slot, on, dur) in [
                    (&mut e.bar_t, in_bar, crate::anim::MOTION),
                    (&mut e.rail_t, in_rail, MOTION),
                    (&mut e.rail_em_t, in_rail, MOTION),
                ] {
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
        // 上下按用户实际手感反向：鼠标往上（y 减小）图跟着往上（pan.1 增大）。
        // 左右保持原样。
        g.pan = (px + x - sx, py - (y - sy));
        let l = lay(client(hwnd), &g);
        clamp_pan(&mut g, l.canvas);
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
    let hot = g.tb_ui.hit(x, y).is_some()
        || g.mb_ui.hit(x, y).is_some()
        || g.title_ui.hit(x, y).is_some();
    // 弹层行已经在 `g.ui` 里，命中一起查。
    if g.ui.hit(x, y).is_some() {
        dirty = true;
    }
    if hot {
        dirty = true;
    }
    // 进条/离条拨一下补间（条内挪动不打断，走完就停）：底坞管高亮和摊标，
    // 左栏管展宽和出字，两路共用这一只节拍线程。
    let l = lay(client(hwnd), &g);
    let was = (over(&l.bar, old.0, old.1), over(&l.rail, old.0, old.1));
    let now = (over(&l.bar, x, y), over(&l.rail, x, y));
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
        let _ = InvalidateRect(Some(hwnd), None, false);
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
    let l = lay(client(hwnd), &g);
    if !over(&l.canvas, x, y) {
        return;
    }
    // 浮层只留一层：左栏菜单和工具条下拉正开着就先收掉。
    g.menu_open = None;
    g.tb_open = None;
    let items = ctx_items(&g);
    g.ctx_items = items;
    g.ctx_at = (x, y);
    g.ctx_open = true;
    let _ = InvalidateRect(Some(hwnd), None, false);
}

unsafe fn on_char(hwnd: HWND, ch: u32) {
    let mut g = ed().lock().unwrap();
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
            c if (c as u8 as char).is_ascii_digit() => {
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
    let (dlg_open, picking) = {
        let g = ed().lock().unwrap();
        (
            g.dlg.is_some(),
            g.dlg.as_ref().is_some_and(|d| d.kind == PK::Pick),
        )
    };
    // 选择器：Esc/Enter/方向键/退格/F2 都归它自己判（在框里打字走原生 EDIT，不经过这里）。
    if picking {
        pick_do(hwnd, move |p, rect, top, k| {
            p.key(rect, top, k, vk, ctrl, shift)
        });
        return;
    }
    if dlg_open && !matches!(vk, 0x1B | 0x0D) {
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
            if g.dlg.is_some() {
                close_dlg(&mut g);
            } else if g.ctx_open {
                g.ctx_open = false;
            } else if g.menu_open.is_some() {
                g.menu_open = None;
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
            // 符号跟拖动手势一致：按左 = 把图往左推。以前这几条反着写，
            // 于是"按住左键往左拖"和"按左键"两个方向打架。
            match vk {
                0x25 => g.pan.0 -= step,
                0x27 => g.pan.0 += step,
                0x26 => g.pan.1 -= step,
                _ => g.pan.1 += step,
            }
            let l = lay(client(hwnd), &g);
            clamp_pan(&mut g, l.canvas);
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        _ => {}
    }
}

unsafe fn on_wheel(hwnd: HWND, x: i32, y: i32, delta: i32) {
    let mut g = ed().lock().unwrap();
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
    if !over(&l.canvas, x, y) {
        return;
    }
    let z = zoom_at(&g, l.canvas);
    let nz = (z * if delta > 0 { 1.25 } else { 0.8 }).clamp(0.02, 32.0);
    let ir = img_rect(&g, l.canvas, l.client);
    let ix = (x - ir.left) as f64 / z;
    let iy = (y - ir.top) as f64 / z;
    g.fit = false;
    g.zoom = nz;
    let w = (g.iw as f64 * nz).round() as i32;
    let h = (g.ih as f64 * nz).round() as i32;
    // 与 img_rect 同一口径：水平按整窗客户区居中，纵向按画布。
    let centered_x = l.client.left + (l.client.right - l.client.left) / 2 - w / 2;
    let centered_y = l.canvas.top + (l.canvas.bottom - l.canvas.top - h) / 2;
    g.pan.0 = x - (ix * nz).round() as i32 - centered_x;
    g.pan.1 = y - (iy * nz).round() as i32 - centered_y;
    clamp_pan(&mut g, l.canvas);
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
        let on_pop = (g.menu_open.is_some() || g.tb_open.is_some() || g.ctx_open)
            && g.ui.hit(x, y).is_some();
        let on_dlg = g.dlg.as_ref().is_some_and(|d| over(&d.rect, x, y));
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
            let full = frost_first
                || dirty.right <= dirty.left
                || dirty.bottom <= dirty.top
                || (dirty.left <= rc.left
                    && dirty.top <= rc.top
                    && dirty.right >= rc.right
                    && dirty.bottom >= rc.bottom);
            let mem = CreateCompatibleDC(Some(hdc));
            let bmp = CreateCompatibleBitmap(
                hdc,
                (rc.right - rc.left).max(1),
                (rc.bottom - rc.top).max(1),
            );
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
            let _ = BitBlt(hdc, bx, by, bw, bh, Some(mem), bx, by, SRCCOPY);
            SelectObject(mem, old);
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            let _ = DeleteDC(mem);
            let _ = EndPaint(hwnd, &ps);
            // 刚打开的选择器：壳这一帧已经上屏，原生输入框现在才露面（EDITS_ARMED）。
            if EDITS_ARMED.swap(false, std::sync::atomic::Ordering::Relaxed) {
                place_pick_edits(hwnd);
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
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
            if let Some(o) = out {
                let fresh = o.epoch == PREV_GEN.load(Ordering::SeqCst);
                if fresh {
                    let mut g = ed().lock().unwrap();
                    if g.dlg.is_some() {
                        g.prev_bgra = o.px;
                        g.prev_wh = (o.w, o.h);
                        drop(g);
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
            }
            LRESULT(0)
        }
        WM_EDLOAD => {
            finish_load(hwnd);
            LRESULT(0)
        }
        WM_TIMER => {
            // 输入框光标的闪烁：TID_CARET 这个定时器只服务于调整大小的两个输入框。
            if wp.0 as usize == TID_CARET {
                let active = {
                    let g = ed().lock().unwrap();
                    g.dlg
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
            // 复位句柄：关窗后若再次打开能重新建窗（ed() 是 OnceLock 单例，不会再初始化）。
            let mut g = ed().lock().unwrap();
            // 撤掉输入框光标定时器，免得关窗后它还在 tick（关窗后下次重建 Ed 是同一单例，状态会留下来）
            caret_stop(&mut g);
            // 选择器还开着就一并放掉：子输入框随父窗销毁，回执不再跑。
            g.pick = None;
            g.pick_hooks = None;
            g.pick_close = None;
            g.dlg = None;
            g.hwnd = HWND::default();
            // 只有独立 exe 模式关窗才退出进程；整合进主程序时主循环属于主窗口，不能带走。
            if STANDALONE.load(Ordering::SeqCst) {
                PostQuitMessage(0);
            }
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
