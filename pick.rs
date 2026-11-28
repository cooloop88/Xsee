//! 自绘的三类选择器：文件 / 文件夹、颜色、字体。
//!
//! 原先四处系统对话框（`SHBrowseForFolderW`、`GetOpenFileNameW` / `GetSaveFileNameW`、
//! `ChooseColorW`、`ChooseFontW`）弹的都是浅色系统窗，皮肤一换就露馅。这里把它们
//! 收成同一套自绘窗：壳（落地影、面、边、标题条、按钮排）由宿主按 `ui::dialog` 那条
//! 路画，内容和输入归这里。命中 id 统一从 [`ID_BASE`] 起，宿主把它们转发给
//! [`Pick::click`] / [`Pick::key`] 即可。
//!
//! 原生输入框（路径 / 文件名 / 颜色码 / 改名）仍走 `ui::field`：外框自绘、内芯原生，
//! 全仓库只有那一处创建 `EDIT`。句柄存在 [`Pick::edits`] 里，生命周期归宿主管理
//! （建、毁、摆位都绕不开 `EN_KILLFOCUS` 的同步回调，必须由持有窗口锁的宿主两阶段做）。

#![allow(unsafe_op_in_unsafe_fn)]

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DEFAULT_CHARSET, DIB_RGB_COLORS, DT_CENTER,
    DT_END_ELLIPSIS, DT_LEFT, DT_SINGLELINE, DT_VCENTER, DeleteObject, EnumFontFamiliesExW, GetDC,
    HDC, HFONT, HGDIOBJ, LOGFONTW, ReleaseDC, SetDIBitsToDevice, TEXTMETRICW,
};
use windows::Win32::Storage::FileSystem::GetLogicalDrives;
use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
use windows::Win32::UI::Shell::StrCmpLogicalW;
use windows::Win32::UI::WindowsAndMessaging::{GetWindowTextLengthW, GetWindowTextW};
use windows::core::PCWSTR;

use crate::glyphs;
use crate::scan;
use crate::sysicon;
use crate::theme::Skin;
use crate::ui::control::{Fill, State, Ui};
use crate::ui::dialog;
use crate::ui::field;
use crate::ui::kit;
use crate::ui::list;
use crate::ui::paint_gdi;
use crate::ui::palette::{
    AccentRole, BorderRole, IconRole, SkinRoles, StateRole, Surface, TextRole, icon_ink, sel_face,
};
use crate::ui::tokens::{Space, Tokens};

/// 选择器占用的命中 id 段。宿主把落在这段里的 id 原样转回 [`Pick::click`]。
pub const ID_BASE: usize = 0x7000_0000;
pub const ID_OK: usize = ID_BASE;
pub const ID_CANCEL: usize = ID_BASE + 1;
pub const ID_UP: usize = ID_BASE + 2;
pub const ID_NEWDIR: usize = ID_BASE + 3;
pub const ID_SB: usize = ID_BASE + 4;
pub const ID_SV: usize = ID_BASE + 5;
pub const ID_HUE: usize = ID_BASE + 6;
pub const ID_FILTER: usize = ID_BASE + 7;
/// 文件行：`ID_ROW + i`。字体行：`ID_FONT_ROW + i`。
pub const ID_ROW: usize = ID_BASE + 0x1000;
pub const ID_FONT_ROW: usize = ID_BASE + 0x2000;

/// 原生输入框的控件 id，只进 `WM_COMMAND` 的低 16 位（不能用 [`ID_BASE`] 那一段）。
pub const E_PATH: usize = 0x7000;
pub const E_NAME: usize = 0x7001;
pub const E_HEX: usize = 0x7002;
pub const E_RENAME: usize = 0x7003;

const VK_ESC: u32 = 0x1B;
const VK_ENTER: u32 = 0x0D;
const VK_BACK: u32 = 0x08;
const VK_UP: u32 = 0x26;
const VK_DOWN: u32 = 0x28;
const VK_PGUP: u32 = 0x21;
const VK_PGDN: u32 = 0x22;
const VK_HOME: u32 = 0x24;
const VK_END: u32 = 0x23;
const VK_A: u32 = 0x41;
const VK_F2: u32 = 0x72;

/// 选中一条之后宿主该做的事。
pub enum Outcome {
    Paths(Vec<String>),
    Color(u32),
    Font(String),
}

/// 拖动过程中的实时值（皮肤设置窗边改边看）。
#[derive(Clone)]
pub enum Live {
    Color(u32),
    Font(String),
}

/// 一次输入处理完，告诉宿主接下来做什么。
pub enum Act {
    None,
    /// 点了确定：宿主调 `outcome()`，`None` 表示还不能收（窗继续开着）。
    Accept,
    Cancel,
    Live(Live),
    /// 焦点还给宿主窗口（列表吃方向键）。
    FocusList,
    /// 开始拖：SV 方块、色相条、滚动条。
    Capture,
}

/// 宿主的三个回执。`done` / `cancel` 在窗关掉之后跑；`live` 每动一下就跑一次。
#[derive(Default)]
pub struct Hooks {
    pub done: Option<Box<dyn FnOnce(HWND, Outcome) + Send>>,
    pub live: Option<Arc<dyn Fn(HWND, Live) + Send + Sync>>,
    pub cancel: Option<Box<dyn FnOnce(HWND) + Send>>,
}

impl Hooks {
    pub fn done<F: FnOnce(HWND, Outcome) + Send + 'static>(f: F) -> Self {
        Self {
            done: Some(Box::new(f)),
            ..Self::default()
        }
    }
    pub fn live<F: Fn(HWND, Live) + Send + Sync + 'static>(mut self, f: F) -> Self {
        self.live = Some(Arc::new(f));
        self
    }
    pub fn cancel<F: FnOnce(HWND) + Send + 'static>(mut self, f: F) -> Self {
        self.cancel = Some(Box::new(f));
        self
    }
}

// ───────────────────────────── 文件 / 文件夹 ─────────────────────────────

/// 文件选择器的参数。`filters` 每一项是（显示名，不带点的扩展名表）；空表 = 不过滤。
#[derive(Clone)]
pub struct FileSpec {
    pub title: String,
    pub save: bool,
    pub multi: bool,
    pub folder: bool,
    pub filters: Vec<(String, Vec<String>)>,
    pub def_ext: String,
    pub init_dir: String,
    pub def_name: String,
}

impl FileSpec {
    pub fn folder(title: &str, init_dir: &str) -> Self {
        Self {
            title: title.to_string(),
            save: false,
            multi: false,
            folder: true,
            filters: Vec::new(),
            def_ext: String::new(),
            init_dir: init_dir.to_string(),
            def_name: String::new(),
        }
    }

    pub fn open(
        title: &str,
        init_dir: &str,
        filters: Vec<(String, Vec<String>)>,
        multi: bool,
    ) -> Self {
        Self {
            title: title.to_string(),
            save: false,
            multi,
            folder: false,
            filters,
            def_ext: String::new(),
            init_dir: init_dir.to_string(),
            def_name: String::new(),
        }
    }

    pub fn save(
        title: &str,
        init_dir: &str,
        filters: Vec<(String, Vec<String>)>,
        def_ext: &str,
        def_name: &str,
    ) -> Self {
        Self {
            title: title.to_string(),
            save: true,
            multi: false,
            folder: false,
            filters,
            def_ext: def_ext.to_string(),
            init_dir: init_dir.to_string(),
            def_name: def_name.to_string(),
        }
    }
}

fn ext_table(list: &[&str]) -> Vec<String> {
    list.iter()
        .map(|s| (*s).trim_start_matches('.').to_ascii_lowercase())
        .collect()
}

/// 「图片 + 所有文件」这一组过滤器：屏幕贴图、看图那条线共用，扩展名表只写一次。
pub fn image_filters(exts: &[&str]) -> Vec<(String, Vec<String>)> {
    vec![
        ("图片".to_string(), ext_table(exts)),
        ("所有文件".to_string(), Vec::new()),
    ]
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn decode(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn over(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

/// 拼一条完整路径（`dir` 末尾有没有反斜杠都对）。
fn join(dir: &str, name: &str) -> String {
    PathBuf::from(dir).join(name).to_string_lossy().to_string()
}

/// 盘符根保留末尾反斜杠（`C:\`），其余目录去掉尾斜杠，和系统框回来的写法一致。
fn norm_dir(p: &str) -> String {
    let t = p.trim().trim_matches('"').replace('/', "\\");
    let t = t.trim_end_matches('\\');
    if t.len() == 2 && t.as_bytes()[1] == b':' {
        format!("{t}\\")
    } else {
        t.to_string()
    }
}

fn cmp_logical(a: &str, b: &str) -> std::cmp::Ordering {
    let (wa, wb) = (wide(a), wide(b));
    unsafe { StrCmpLogicalW(PCWSTR(wa.as_ptr()), PCWSTR(wb.as_ptr())).cmp(&0) }
}

struct Entry {
    name: String,
    dir: bool,
}

/// "此电脑"层最上面那一行：用户桌面的虚拟入口（他 2026-11-11 点的：光有三个盘，
/// 挑张桌面壁纸还得 C 盘→Users→一层层点）。名字在这里只管显示与命中，
/// 真路径由 [`desktop_dir`] 给——进/退在 [`FilePick::enter`] 和 [`FilePick::up`]
/// 里特判；这一层不会有人真的建一个叫"桌面"的目录。
const DESKTOP_ENTRY: &str = "桌面";

/// 用户桌面。与主窗左树第一项（`browse` 的 `desktop_dir`）同一算法，两边必须
/// 对上：文件框从这里进去、树里亮的就是同一行。
fn desktop_dir() -> Option<String> {
    let home = std::env::var("USERPROFILE").ok()?;
    let home = home.trim_end_matches('\\').to_string();
    if home.is_empty() {
        return None;
    }
    let d = format!("{home}\\Desktop");
    Path::new(&d).is_dir().then_some(d)
}

/// 此电脑那一层：桌面入口 + 逻辑盘符。
fn drives() -> Vec<Entry> {
    let mut out = vec![Entry {
        name: DESKTOP_ENTRY.to_string(),
        dir: true,
    }];
    let mask = unsafe { GetLogicalDrives() };
    for i in 0..26u32 {
        if mask & (1 << i) != 0 {
            let c = (b'A' + i as u8) as char;
            out.push(Entry {
                name: format!("{c}:\\"),
                dir: true,
            });
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq)]
enum Grab {
    None,
    Sv,
    Hue,
    Sb,
}

pub struct FilePick {
    spec: FileSpec,
    dir: String,
    entries: Vec<Entry>,
    /// 光标行；`usize::MAX` = 没有。
    sel: usize,
    marked: HashSet<String>,
    anchor: usize,
    scroll: usize,
    /// 下一帧要把这一行滚进可见区（键盘走位、新建文件夹）。
    reveal: Option<usize>,
    hot: Option<usize>,
    grab: Grab,
    sb_off: i32,
    renaming: Option<usize>,
    confirm_over: bool,
    name: String,
    msg: String,
    filter: usize,
}

impl FilePick {
    pub fn new(spec: FileSpec) -> Self {
        let mut p = Self {
            dir: if spec.init_dir.is_empty() {
                String::new()
            } else {
                norm_dir(&spec.init_dir)
            },
            spec,
            entries: Vec::new(),
            sel: usize::MAX,
            marked: HashSet::new(),
            anchor: usize::MAX,
            scroll: 0,
            reveal: None,
            hot: None,
            grab: Grab::None,
            sb_off: 0,
            renaming: None,
            confirm_over: false,
            name: String::new(),
            msg: String::new(),
            filter: 0,
        };
        if !p.dir.is_empty() && !Path::new(&p.dir).is_dir() {
            p.dir.clear();
        }
        p.name = p.spec.def_name.clone();
        p.reload();
        p
    }

    fn path_text(&self) -> String {
        if self.dir.is_empty() {
            "此电脑".to_string()
        } else {
            self.dir.clone()
        }
    }

    fn wanted(&self, e: &Entry) -> bool {
        if e.dir || self.spec.folder {
            return true;
        }
        match self.spec.filters.get(self.filter) {
            Some((_, exts)) if !exts.is_empty() => {
                let ext = Path::new(&e.name)
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                exts.iter().any(|x| x.eq_ignore_ascii_case(&ext))
            }
            _ => true,
        }
    }

    fn reload(&mut self) {
        // 自绘选择器也照资源管理器的显示开关走：系统关了就别把隐藏项列出来，
        // 系统开了（连受保护的系统文件一起开）才露面。
        let view = scan::hidden_view();
        let mut list: Vec<Entry> = if self.dir.is_empty() {
            drives()
        } else {
            scan::read_level(&self.dir)
                .into_iter()
                .filter(|it| view.allows(it.hidden, it.system))
                .map(|it| Entry {
                    name: it.path.rsplit('\\').next().unwrap_or(&it.path).to_string(),
                    dir: it.is_dir,
                })
                .collect()
        };
        list.retain(|e| self.wanted(e));
        if self.dir.is_empty() {
            // "此电脑"层：桌面在首、盘符按字母，这一层的序就是设计序，
            // 不进文件名排序——StrCmpLogicalW 会把"桌面"排到盘符后面去。
        } else {
            list.sort_by(|a, b| match (a.dir, b.dir) {
                (true, false) => std::cmp::Ordering::Less,
                (false, true) => std::cmp::Ordering::Greater,
                _ => cmp_logical(&a.name, &b.name),
            });
        }
        self.entries = list;
        self.sel = usize::MAX;
        self.anchor = usize::MAX;
        self.marked.clear();
        self.scroll = 0;
        self.reveal = None;
        self.renaming = None;
        self.confirm_over = false;
        self.hot = None;
        if !self.name.is_empty() {
            self.sel = self
                .entries
                .iter()
                .position(|e| !e.dir && e.name.eq_ignore_ascii_case(&self.name))
                .unwrap_or(usize::MAX);
        }
    }

    fn up(&mut self) {
        if self.dir.is_empty() {
            return;
        }
        // "此电脑→桌面"进去的，回退直接回此电脑：Desktop 的真上级是用户目录，
        // 按文件系统走一级会把人扔进 C:\Users\…，反而离出发点更远。
        if let Some(d) = desktop_dir() {
            if norm_dir(&d) == self.dir {
                self.dir.clear();
                self.msg.clear();
                self.reload();
                return;
            }
        }
        let d = self.dir.trim_end_matches('\\');
        let parent = match Path::new(d).parent() {
            Some(p) => p.to_string_lossy().to_string(),
            None => String::new(),
        };
        self.dir = if parent.len() == 2 && parent.as_bytes()[1] == b':' {
            norm_dir(&parent)
        } else {
            parent
        };
        self.msg.clear();
        self.reload();
    }

    fn go(&mut self, text: &str) {
        let t = text.trim().trim_matches('"');
        if t == "此电脑" {
            self.dir.clear();
        } else if t.is_empty() {
            self.msg = "路径是空的".to_string();
            return;
        } else if Path::new(t).is_dir() {
            self.dir = norm_dir(t);
        } else {
            self.msg = format!("找不到文件夹：{t}");
            return;
        }
        self.msg.clear();
        self.reload();
    }

    fn enter(&mut self, i: usize) {
        let Some(e) = self.entries.get(i) else { return };
        if !e.dir {
            return;
        }
        // "此电脑"层的桌面是虚拟入口：真路径不在这一层的名字里。
        if self.dir.is_empty() && e.name == DESKTOP_ENTRY {
            match desktop_dir() {
                Some(d) => self.dir = norm_dir(&d),
                None => {
                    self.msg = "找不到桌面文件夹".to_string();
                    return;
                }
            }
        } else {
            self.dir = join(&self.dir, &e.name);
        }
        self.msg.clear();
        self.name.clear();
        self.reload();
    }

    fn new_folder(&mut self) {
        if self.dir.is_empty() {
            self.msg = "先进入一个磁盘再新建文件夹".to_string();
            return;
        }
        let mut name = "新建文件夹".to_string();
        let mut n = 2;
        while Path::new(&join(&self.dir, &name)).exists() {
            name = format!("新建文件夹 ({n})");
            n += 1;
        }
        if let Err(e) = std::fs::create_dir(join(&self.dir, &name)) {
            self.msg = format!("新建失败：{e}");
            return;
        }
        self.reload();
        if let Some(i) = self.entries.iter().position(|e| e.name == name) {
            self.sel = i;
            self.renaming = Some(i);
            self.reveal = Some(i);
        }
    }

    fn commit_rename(&mut self, text: &str) {
        let Some(i) = self.renaming.take() else {
            return;
        };
        let Some(e) = self.entries.get(i) else { return };
        // "此电脑"层的桌面入口是虚拟行，没有可改名的真路径（同 new_folder 的口径）。
        if self.dir.is_empty() {
            self.msg = "此电脑这一层没有可改名的对象".to_string();
            return;
        }
        let new = text.trim();
        let old = e.name.clone();
        if new.is_empty() || new == old {
            return;
        }
        if new
            .chars()
            .any(|c| matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        {
            self.msg = "名字里不能有 \\ / : * ? \" < > |".to_string();
            return;
        }
        if let Err(err) = std::fs::rename(join(&self.dir, &old), join(&self.dir, new)) {
            self.msg = format!("改名失败：{err}");
            return;
        }
        self.msg.clear();
        let was_sel = self.sel == i;
        self.reload();
        if was_sel {
            if let Some(k) = self.entries.iter().position(|x| x.name == new) {
                self.sel = k;
                self.reveal = Some(k);
            }
        }
    }

    /// 保存时目标文件已存在要先确认一次。
    fn save_target(&self) -> Option<String> {
        let name = self.name.trim();
        if name.is_empty() || self.dir.is_empty() {
            return None;
        }
        let mut p = join(&self.dir, name);
        if !name.contains('.') && !self.spec.def_ext.is_empty() {
            p.push('.');
            p.push_str(&self.spec.def_ext);
        }
        Some(p)
    }

    fn ok_act(&mut self) -> Act {
        if self.spec.save {
            let Some(p) = self.save_target() else {
                self.msg = "先填文件名".to_string();
                return Act::None;
            };
        if !self.confirm_over && Path::new(&p).exists() {
            // 同名文件已存在：第一次点「保存」不写盘，只把按钮换成「覆盖」，
            // 第二次才真写。这是防误覆盖的设计，但原先**一声不吭**——
            // 用户点一下毫无反应，只会认为保存功能坏了，然后去改格式；
            // 一改格式 confirm_over 又被重置，再点又是一次空点击（2026-11-26）。
            self.confirm_over = true;
            self.msg = "同名文件已存在，再点一次「覆盖」".to_string();
            return Act::None;
        }
        }
        Act::Accept
    }

    fn outcome(&self) -> Option<Outcome> {
        if self.spec.folder {
            if self.dir.is_empty() {
                return None;
            }
            if let Some(e) = self.entries.get(self.sel).filter(|e| e.dir) {
                return Some(Outcome::Paths(vec![join(&self.dir, &e.name)]));
            }
            return Some(Outcome::Paths(vec![self.dir.clone()]));
        }
        if self.spec.save {
            return self.save_target().map(|p| Outcome::Paths(vec![p]));
        }
        // 打开：多选集合 → 名字框里那个文件 → 光标行，三层依次兜底。
        let mut out: Vec<String> = Vec::new();
        if self.spec.multi {
            for e in &self.entries {
                if !e.dir && self.marked.contains(&e.name) {
                    out.push(join(&self.dir, &e.name));
                }
            }
        }
        if out.is_empty() {
            let name = self.name.trim();
            if !name.is_empty() {
                let p = join(&self.dir, name);
                if Path::new(&p).is_file() {
                    out.push(p);
                }
            }
        }
        if out.is_empty() {
            if let Some(e) = self.entries.get(self.sel).filter(|e| !e.dir) {
                out.push(join(&self.dir, &e.name));
            }
        }
        if out.is_empty() {
            None
        } else {
            Some(Outcome::Paths(out))
        }
    }
}

// ───────────────────────────── 颜色 ─────────────────────────────

fn rgb(r: f64, g: f64, b: f64) -> u32 {
    let q = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    (q(r) << 16) | (q(g) << 8) | q(b)
}

fn hsv_to_rgb(h: f64, s: f64, v: f64) -> u32 {
    let h = h.rem_euclid(360.0);
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match (h / 60.0) as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    rgb(r + m, g + m, b + m)
}

fn rgb_to_hsv(c: u32) -> (f64, f64, f64) {
    let r = ((c >> 16) & 0xff) as f64 / 255.0;
    let g = ((c >> 8) & 0xff) as f64 / 255.0;
    let b = (c & 0xff) as f64 / 255.0;
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let d = mx - mn;
    let h = if d == 0.0 {
        0.0
    } else if mx == r {
        60.0 * (((g - b) / d) % 6.0)
    } else if mx == g {
        60.0 * (((b - r) / d) + 2.0)
    } else {
        60.0 * (((r - g) / d) + 4.0)
    };
    (
        h.rem_euclid(360.0),
        if mx == 0.0 { 0.0 } else { d / mx },
        mx,
    )
}

fn parse_hex(s: &str) -> Option<u32> {
    let t = s.trim().trim_start_matches('#');
    if t.len() != 6 {
        return None;
    }
    u32::from_str_radix(t, 16).ok()
}

pub struct ColorPick {
    h: f64,
    s: f64,
    v: f64,
    /// 打开那一刻的色：左边那块"原"用，之后不随拖动变。
    old: u32,
    hex: String,
    sv_bits: Vec<u32>,
    sv_key: (i32, i32),
    /// 上次烘进 sv_bits 的色相：色相变一格就整块重烘。
    sv_hue: f64,
    hue_bits: Vec<u32>,
    hue_key: (i32, i32),
    grab: Grab,
}

impl ColorPick {
    pub fn new(c: u32) -> Self {
        let (h, s, v) = rgb_to_hsv(c);
        Self {
            h,
            s,
            v,
            old: c,
            hex: format!("#{c:06X}"),
            sv_bits: Vec::new(),
            sv_key: (-1, -1),
            sv_hue: -1.0,
            hue_bits: Vec::new(),
            hue_key: (-1, -1),
            grab: Grab::None,
        }
    }

    fn color(&self) -> u32 {
        hsv_to_rgb(self.h, self.s, self.v)
    }

    fn set_rgb(&mut self, c: u32) {
        let (h, s, v) = rgb_to_hsv(c);
        self.h = h;
        self.s = s;
        self.v = v;
        self.hex = format!("#{c:06X}");
    }

    fn set_h(&mut self, h: f64) {
        self.h = h.rem_euclid(360.0);
        self.hex = format!("#{:06X}", self.color());
    }

    fn set_sv(&mut self, s: f64, v: f64) {
        self.s = s.clamp(0.0, 1.0);
        self.v = v.clamp(0.0, 1.0);
        self.hex = format!("#{:06X}", self.color());
    }

    fn sv_buf(&mut self, w: usize, h: usize) -> &[u32] {
        let key = (w as i32, h as i32);
        if self.sv_key != key || self.sv_hue != self.h || self.sv_bits.len() != w * h {
            self.sv_bits.resize(w * h, 0);
            for y in 0..h {
                let v = 1.0 - y as f64 / (h.max(2) - 1) as f64;
                for x in 0..w {
                    let s = x as f64 / (w.max(2) - 1) as f64;
                    self.sv_bits[y * w + x] = hsv_to_rgb(self.h, s, v);
                }
            }
            self.sv_key = key;
            self.sv_hue = self.h;
        }
        &self.sv_bits
    }

    fn hue_buf(&mut self, w: usize, h: usize) -> &[u32] {
        let key = (w as i32, h as i32);
        if self.hue_key != key || self.hue_bits.len() != w * h {
            self.hue_bits.resize(w * h, 0);
            for y in 0..h {
                let c = hsv_to_rgb(y as f64 / (h.max(2) - 1) as f64 * 360.0, 1.0, 1.0);
                for x in 0..w {
                    self.hue_bits[y * w + x] = c;
                }
            }
            self.hue_key = key;
        }
        &self.hue_bits
    }
}

unsafe fn blit_bits(hdc: HDC, r: &RECT, bits: &[u32], w: i32, h: i32) {
    if w <= 0 || h <= 0 {
        return;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let _ = SetDIBitsToDevice(
        hdc,
        r.left,
        r.top,
        w as u32,
        h as u32,
        0,
        0,
        0,
        h as u32,
        bits.as_ptr() as *const core::ffi::c_void,
        &bmi,
        DIB_RGB_COLORS,
    );
}

// ───────────────────────────── 字体 ─────────────────────────────

unsafe extern "system" fn enum_face(
    lf: *const LOGFONTW,
    _tm: *const TEXTMETRICW,
    _ty: u32,
    lp: LPARAM,
) -> i32 {
    let out = &mut *(lp.0 as *mut Vec<String>);
    let name = decode(&(*lf).lfFaceName);
    if !name.is_empty() && !name.starts_with('@') {
        out.push(name);
    }
    1
}

/// 系统里能当界面字的字面，按名字排好、去掉重名。
pub unsafe fn faces() -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    let hdc = GetDC(None);
    let mut lf = LOGFONTW::default();
    lf.lfCharSet = DEFAULT_CHARSET;
    let _ = EnumFontFamiliesExW(
        hdc,
        &lf,
        Some(enum_face),
        LPARAM(&mut v as *mut _ as isize),
        0,
    );
    let _ = ReleaseDC(None, hdc);
    v.sort_by_key(|s| s.to_lowercase());
    v.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    v
}

pub struct FontPick {
    faces: Vec<String>,
    sel: usize,
    scroll: usize,
    hot: Option<usize>,
    grab: Grab,
    sb_off: i32,
    preview: HFONT,
    preview_face: String,
    preview_px: i32,
}

impl Default for FontPick {
    fn default() -> Self {
        Self {
            faces: Vec::new(),
            sel: usize::MAX,
            scroll: 0,
            hot: None,
            grab: Grab::None,
            sb_off: 0,
            preview: HFONT::default(),
            preview_face: String::new(),
            preview_px: 0,
        }
    }
}

impl Drop for FontPick {
    fn drop(&mut self) {
        if !self.preview.0.is_null() {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(self.preview.0));
            }
        }
    }
}

impl FontPick {
    pub fn new(face: &str, px: i32) -> Self {
        let mut p = Self::default();
        p.faces = unsafe { faces() };
        p.sel = p
            .faces
            .iter()
            .position(|f| f.eq_ignore_ascii_case(face))
            .unwrap_or(usize::MAX);
        p.preview_px = px;
        p
    }

    fn current(&self) -> Option<&str> {
        self.faces.get(self.sel).map(|s| s.as_str())
    }

    /// 预览字按当前选中字面和 24 设计像素那一档重建；换了才动。
    fn sync_preview(&mut self, px: i32) {
        let Some(face) = self.current().map(|s| s.to_string()) else {
            return;
        };
        if face == self.preview_face && px == self.preview_px && !self.preview.0.is_null() {
            return;
        }
        unsafe {
            if !self.preview.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(self.preview.0));
            }
            self.preview = crate::ui::fonts::make(&face, px.max(9), false);
        }
        self.preview_face = face;
        self.preview_px = px;
    }
}

// ───────────────────────────── 三合一 ─────────────────────────────

pub enum PickKind {
    File(FilePick),
    Color(ColorPick),
    Font(FontPick),
}

pub struct Pick {
    pub kind: PickKind,
    /// 这一场开着的那几个原生输入框。建、毁、摆位由宿主做，句柄记在这里。
    pub edits: HashMap<usize, HWND>,
    /// 下一步要抢焦点的框（新建文件夹后直接进改名）。
    focus: Option<usize>,
}

impl Pick {
    pub fn file(spec: FileSpec) -> Self {
        Self {
            kind: PickKind::File(FilePick::new(spec)),
            edits: HashMap::new(),
            focus: None,
        }
    }
    pub fn color(c: u32) -> Self {
        Self {
            kind: PickKind::Color(ColorPick::new(c)),
            edits: HashMap::new(),
            focus: None,
        }
    }
    pub fn font(face: &str, px: i32) -> Self {
        Self {
            kind: PickKind::Font(FontPick::new(face, px)),
            edits: HashMap::new(),
            focus: None,
        }
    }

    pub fn title(&self) -> String {
        match &self.kind {
            PickKind::File(f) => f.spec.title.clone(),
            PickKind::Color(_) => "选择颜色".to_string(),
            PickKind::Font(_) => "选择字体".to_string(),
        }
    }

    /// 文件选择器的（初始目录，预设文件名），给回归探针用；其余选择器 None。
    pub fn file_probe_info(&self) -> Option<(String, String)> {
        match &self.kind {
            PickKind::File(f) => Some((f.spec.init_dir.clone(), f.spec.def_name.clone())),
            _ => None,
        }
    }

    /// 整扇窗的尺寸（含标题条与按钮排），宿主按它居中。
    pub fn size(&self, k: f64) -> (i32, i32) {
        let (w, h) = match &self.kind {
            PickKind::File(_) => (640.0, 480.0),
            PickKind::Color(_) => (420.0, 420.0),
            PickKind::Font(_) => (620.0, 474.0),
        };
        ((w * k).round() as i32, (h * k).round() as i32)
    }

    fn focus_id(&self) -> Option<usize> {
        let f = unsafe { GetFocus() };
        if f.0.is_null() {
            return None;
        }
        self.edits.iter().find(|(_, h)| **h == f).map(|(id, _)| *id)
    }

    pub fn take_focus(&mut self) -> Option<usize> {
        self.focus.take()
    }

    /// 点确定时按钮上的字：保存撞名那一档换成「覆盖」。
    pub fn ok_label(&self) -> &'static str {
        match &self.kind {
            PickKind::File(f) => {
                if f.spec.folder {
                    "选择文件夹"
                } else if f.spec.save {
                    if f.confirm_over { "覆盖" } else { "保存" }
                } else {
                    "打开"
                }
            }
            PickKind::Color(_) | PickKind::Font(_) => "确定",
        }
    }

    pub fn ok_on(&self) -> bool {
        match &self.kind {
            PickKind::File(f) => {
                if f.spec.folder {
                    !f.dir.is_empty()
                } else if f.spec.save {
                    !f.name.trim().is_empty()
                } else {
                    f.outcome().is_some()
                }
            }
            PickKind::Color(_) => true,
            PickKind::Font(f) => f.current().is_some(),
        }
    }

    // ── 输入框 ──

    pub fn edit_rects(&self, rect: RECT, top: i32, k: f64) -> Vec<(usize, RECT)> {
        let mut out = Vec::new();
        match &self.kind {
            PickKind::File(f) => {
                let g = file_geom(f, rect, top, k);
                let tk = Tokens::new(k);
                let gap = tk.space(Space::Sm);
                let fh = tk.field_h();
                out.push((
                    E_PATH,
                    RECT {
                        left: g.top_row.left + fh + gap,
                        top: g.top_row.top,
                        right: g.top_row.right - fh - gap,
                        bottom: g.top_row.bottom,
                    },
                ));
                if !f.spec.folder {
                    out.push((E_NAME, g.name_r));
                }
                if let Some(i) = f.renaming {
                    if i >= f.scroll && i - f.scroll < g.visible.max(1) {
                        let row_top = g.list.top + (i - f.scroll) as i32 * g.row_h;
                        let icon = tk.px(8.0) + tk.px(24.0) + tk.px(8.0);
                        out.push((
                            E_RENAME,
                            RECT {
                                left: g.list.left + icon,
                                top: row_top + 2,
                                right: g.list.right - list::bar_w(&tk) - 4,
                                bottom: row_top + g.row_h - 2,
                            },
                        ));
                    }
                }
            }
            PickKind::Color(_) => out.push((E_HEX, color_geom(rect, top, k).hex)),
            PickKind::Font(_) => {}
        }
        out
    }

    pub fn edit_text(&self, id: usize) -> String {
        match (&self.kind, id) {
            (PickKind::File(f), E_PATH) => f.path_text(),
            (PickKind::File(f), E_NAME) => f.name.clone(),
            (PickKind::File(f), E_RENAME) => f
                .renaming
                .and_then(|i| f.entries.get(i))
                .map(|e| e.name.clone())
                .unwrap_or_default(),
            (PickKind::Color(c), E_HEX) => c.hex.clone(),
            _ => String::new(),
        }
    }

    /// 从这几个框里收一次输入。`Live` 只有颜色码那种「边打边看」的才回。
    pub fn sync_from_edits(&mut self) -> Act {
        let read = |id: usize, edits: &HashMap<usize, HWND>| -> Option<String> {
            let h = *edits.get(&id)?;
            unsafe {
                let n = GetWindowTextLengthW(h);
                if n <= 0 {
                    return Some(String::new());
                }
                let mut b = vec![0u16; n as usize + 1];
                let got = GetWindowTextW(h, &mut b);
                Some(String::from_utf16_lossy(&b[..got.max(0) as usize]))
            }
        };
        match &mut self.kind {
            PickKind::File(f) => {
                if let Some(t) = read(E_NAME, &self.edits) {
                    if t != f.name {
                        f.name = t;
                        f.confirm_over = false;
                    }
                }
                Act::None
            }
            PickKind::Color(c) => {
                if let Some(t) = read(E_HEX, &self.edits) {
                    if t != c.hex {
                        if let Some(v) = parse_hex(&t) {
                            c.set_rgb(v);
                            return Act::Live(Live::Color(v));
                        }
                        c.hex = t;
                    }
                }
                Act::None
            }
            PickKind::Font(_) => Act::None,
        }
    }

    // ── 命中与输入 ──

    /// 鼠标移动：更新列表悬停行，返回有没有变化（要重画）。
    pub fn mouse_move(&mut self, rect: RECT, top: i32, k: f64, x: i32, y: i32) -> bool {
        let (hot, row_h) = match &self.kind {
            PickKind::File(f) => {
                let g = file_geom(f, rect, top, k);
                let i = if over(&g.list, x, y) {
                    let j = (y - g.list.top) as usize / (g.row_h.max(1) as usize);
                    Some(f.scroll + j)
                } else {
                    None
                };
                (if i == Some(usize::MAX) { None } else { i }, g.row_h)
            }
            PickKind::Font(f) => {
                let g = font_geom(rect, top, k);
                let i = if over(&g.list, x, y) {
                    let j = (y - g.list.top) as usize / (g.row_h.max(1) as usize);
                    Some(f.scroll + j)
                } else {
                    None
                };
                (if i == Some(usize::MAX) { None } else { i }, g.row_h)
            }
            PickKind::Color(_) => (None, 0),
        };
        let _ = row_h;
        match &mut self.kind {
            PickKind::File(f) => {
                if hot == f.hot {
                    return false;
                }
                f.hot = hot;
                true
            }
            PickKind::Font(f) => {
                if hot == f.hot {
                    return false;
                }
                f.hot = hot;
                true
            }
            PickKind::Color(_) => false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn click(
        &mut self,
        rect: RECT,
        top: i32,
        k: f64,
        id: usize,
        x: i32,
        y: i32,
        dbl: bool,
        ctrl: bool,
        shift: bool,
    ) -> Act {
        if id == ID_CANCEL {
            return Act::Cancel;
        }
        match &mut self.kind {
            PickKind::File(f) => {
                let g = file_geom(f, rect, top, k);
                match id {
                    ID_OK => f.ok_act(),
                    ID_UP => {
                        f.up();
                        Act::None
                    }
                    ID_NEWDIR => {
                        f.new_folder();
                        if f.renaming.is_some() {
                            self.focus = Some(E_RENAME);
                        }
                        Act::None
                    }
                    ID_FILTER => {
                        f.filter = (f.filter + 1) % f.spec.filters.len().max(1);
                        f.reload();
                        Act::None
                    }
                    ID_SB => {
                        let n = f.entries.len();
                        let total = (n as i32) * g.row_h;
                        let view = (g.list.bottom - g.list.top).max(1);
                        if total <= view {
                            return Act::None;
                        }
                        let thumb =
                            list::thumb_rect(g.track, f.scroll as i32 * g.row_h, view, total);
                        if over(&thumb, x, y) {
                            f.grab = Grab::Sb;
                            f.sb_off = y - thumb.top;
                            return Act::Capture;
                        }
                        let span =
                            (g.track.bottom - g.track.top - (thumb.bottom - thumb.top)).max(1);
                        let t = ((y - g.track.top - (thumb.bottom - thumb.top) / 2) as f64
                            / span as f64)
                            .clamp(0.0, 1.0);
                        let max = (n as i32).saturating_sub(g.visible as i32).max(1);
                        f.scroll = (t * max as f64).round() as usize;
                        Act::None
                    }
                    i if i >= ID_ROW => {
                        let i = i - ID_ROW;
                        let Some(e) = f.entries.get(i) else {
                            return Act::None;
                        };
                        let is_dir = e.dir;
                        if shift && f.anchor != usize::MAX && f.spec.multi {
                            let (a, b) = (f.anchor.min(i), f.anchor.max(i));
                            for j in a..=b {
                                if let Some(e) = f.entries.get(j).filter(|e| !e.dir) {
                                    f.marked.insert(e.name.clone());
                                }
                            }
                            return Act::None;
                        }
                        if ctrl && f.spec.multi && !is_dir {
                            let n = e.name.clone();
                            if !f.marked.remove(&n) {
                                f.marked.insert(n);
                            }
                            f.sel = i;
                            f.anchor = i;
                            return Act::None;
                        }
                        f.sel = i;
                        f.anchor = i;
                        f.confirm_over = false;
                        if is_dir {
                            f.marked.clear();
                            if dbl {
                                f.enter(i);
                            }
                        } else if !f.spec.multi {
                            f.marked.clear();
                            let n = f.entries[i].name.clone();
                            f.marked.insert(n.clone());
                            f.name = n;
                            if dbl {
                                return Act::Accept;
                            }
                        } else if dbl {
                            return Act::Accept;
                        }
                        Act::None
                    }
                    _ => Act::None,
                }
            }
            PickKind::Color(c) => {
                let g = color_geom(rect, top, k);
                match id {
                    ID_OK => Act::Accept,
                    ID_SV => {
                        let w = (g.sv.right - g.sv.left).max(2);
                        let h = (g.sv.bottom - g.sv.top).max(2);
                        c.set_sv(
                            (x - g.sv.left) as f64 / (w - 1) as f64,
                            1.0 - (y - g.sv.top) as f64 / (h - 1) as f64,
                        );
                        c.grab = Grab::Sv;
                        Act::Live(Live::Color(c.color()))
                    }
                    ID_HUE => {
                        let hh = (g.hue.bottom - g.hue.top).max(2);
                        c.set_h((y - g.hue.top) as f64 / (hh - 1) as f64 * 360.0);
                        c.grab = Grab::Hue;
                        Act::Live(Live::Color(c.color()))
                    }
                    _ => Act::None,
                }
            }
            PickKind::Font(f) => match id {
                ID_OK => Act::Accept,
                ID_SB => {
                    let n = f.faces.len();
                    let g = font_geom(rect, top, k);
                    let total = (n as i32) * g.row_h;
                    let view = (g.list.bottom - g.list.top).max(1);
                    if total <= view {
                        return Act::None;
                    }
                    let thumb = list::thumb_rect(g.track, f.scroll as i32 * g.row_h, view, total);
                    if over(&thumb, x, y) {
                        f.grab = Grab::Sb;
                        f.sb_off = y - thumb.top;
                        return Act::Capture;
                    }
                    let span = (g.track.bottom - g.track.top - (thumb.bottom - thumb.top)).max(1);
                    let t = ((y - g.track.top - (thumb.bottom - thumb.top) / 2) as f64
                        / span as f64)
                        .clamp(0.0, 1.0);
                    let max = (n as i32).saturating_sub(g.visible as i32).max(1);
                    f.scroll = (t * max as f64).round() as usize;
                    Act::None
                }
                i if i >= ID_FONT_ROW => {
                    let i = i - ID_FONT_ROW;
                    if i < f.faces.len() {
                        f.sel = i;
                        if dbl {
                            return Act::Accept;
                        }
                        return Act::Live(Live::Font(f.faces[i].clone()));
                    }
                    Act::None
                }
                _ => Act::None,
            },
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn key(&mut self, rect: RECT, top: i32, k: f64, vk: u32, ctrl: bool, shift: bool) -> Act {
        let focus = self.focus_id();
        let path_text = if vk == VK_ENTER && focus == Some(E_PATH) {
            Some(self.edit_text(E_PATH))
        } else {
            None
        };
        let rename_text = if vk == VK_ENTER && focus == Some(E_RENAME) {
            Some(self.edit_text(E_RENAME))
        } else {
            None
        };
        match &mut self.kind {
            PickKind::File(f) => {
                if let Some(t) = path_text {
                    f.go(&t);
                    return Act::FocusList;
                }
                if let Some(t) = rename_text {
                    f.commit_rename(&t);
                    return Act::FocusList;
                }
                if vk == VK_ENTER && focus == Some(E_NAME) {
                    return f.ok_act();
                }
                match vk {
                    VK_ESC => {
                        if focus.is_some() {
                            return Act::FocusList;
                        }
                        if f.renaming.take().is_some() {
                            return Act::FocusList;
                        }
                        if f.confirm_over {
                            f.confirm_over = false;
                            return Act::None;
                        }
                        Act::Cancel
                    }
                    VK_ENTER => f.ok_act(),
                    VK_BACK => {
                        f.up();
                        Act::None
                    }
                    VK_UP | VK_DOWN | VK_PGUP | VK_PGDN | VK_HOME | VK_END => {
                        let g = file_geom(f, rect, top, k);
                        let n = f.entries.len();
                        if n == 0 {
                            return Act::None;
                        }
                        let page = g.visible.max(1);
                        let cur = if f.sel == usize::MAX { 0 } else { f.sel };
                        let next = match vk {
                            VK_UP => cur.saturating_sub(1),
                            VK_DOWN => (cur + 1).min(n - 1),
                            VK_PGUP => cur.saturating_sub(page),
                            VK_PGDN => (cur + page).min(n - 1),
                            VK_HOME => 0,
                            _ => n - 1,
                        };
                        f.sel = next;
                        f.anchor = next;
                        f.reveal = Some(next);
                        if let Some(e) = f.entries.get(next) {
                            if !e.dir && !f.spec.multi {
                                f.name = e.name.clone();
                            }
                        }
                        Act::None
                    }
                    VK_A if ctrl => {
                        if f.spec.multi {
                            f.marked = f
                                .entries
                                .iter()
                                .filter(|e| !e.dir)
                                .map(|e| e.name.clone())
                                .collect();
                        }
                        Act::None
                    }
                    VK_F2 if !shift => {
                        // "此电脑"层（桌面入口+盘符）没有可改名的真路径，不弹改名框。
                        if f.sel != usize::MAX && !f.dir.is_empty() {
                            f.renaming = Some(f.sel);
                            self.focus = Some(E_RENAME);
                        }
                        Act::None
                    }
                    _ => Act::None,
                }
            }
            PickKind::Color(c) => match vk {
                VK_ESC => {
                    if focus.is_some() {
                        Act::FocusList
                    } else {
                        Act::Cancel
                    }
                }
                VK_ENTER => {
                    if focus == Some(E_HEX) {
                        let t = c.hex.clone();
                        c.set_rgb(parse_hex(&t).unwrap_or(c.color()));
                        Act::Live(Live::Color(c.color()))
                    } else {
                        Act::Accept
                    }
                }
                _ => Act::None,
            },
            PickKind::Font(f) => match vk {
                VK_ESC => {
                    if focus.is_some() {
                        Act::FocusList
                    } else {
                        Act::Cancel
                    }
                }
                VK_ENTER => Act::Accept,
                VK_UP | VK_DOWN | VK_PGUP | VK_PGDN | VK_HOME | VK_END => {
                    let g = font_geom(rect, top, k);
                    let n = f.faces.len();
                    if n == 0 {
                        return Act::None;
                    }
                    let page = g.visible.max(1);
                    let cur = if f.sel == usize::MAX { 0 } else { f.sel };
                    let next = match vk {
                        VK_UP => cur.saturating_sub(1),
                        VK_DOWN => (cur + 1).min(n - 1),
                        VK_PGUP => cur.saturating_sub(page),
                        VK_PGDN => (cur + page).min(n - 1),
                        VK_HOME => 0,
                        _ => n - 1,
                    };
                    f.sel = next;
                    if next < f.scroll {
                        f.scroll = next;
                    } else if next >= f.scroll + page {
                        f.scroll = next + 1 - page;
                    }
                    Act::Live(Live::Font(f.faces[next].clone()))
                }
                _ => Act::None,
            },
        }
    }

    pub fn wheel(&mut self, rect: RECT, top: i32, k: f64, delta: i32) -> bool {
        let step = if delta > 0 { -3i32 } else { 3 };
        match &mut self.kind {
            PickKind::File(f) => {
                let g = file_geom(f, rect, top, k);
                let max = f.entries.len().saturating_sub(g.visible);
                let next = (f.scroll as i32 + step).clamp(0, max as i32) as usize;
                if next == f.scroll {
                    return false;
                }
                f.scroll = next;
                true
            }
            PickKind::Color(_) => false,
            PickKind::Font(f) => {
                let g = font_geom(rect, top, k);
                let max = f.faces.len().saturating_sub(g.visible);
                let next = (f.scroll as i32 + step).clamp(0, max as i32) as usize;
                if next == f.scroll {
                    return false;
                }
                f.scroll = next;
                true
            }
        }
    }

    pub fn drag_move(&mut self, rect: RECT, top: i32, k: f64, x: i32, y: i32) -> Act {
        match &mut self.kind {
            PickKind::File(f) => {
                let g = file_geom(f, rect, top, k);
                if f.grab == Grab::Sb {
                    let n = f.entries.len();
                    let total = (n as i32) * g.row_h;
                    let view = (g.list.bottom - g.list.top).max(1);
                    if total <= view {
                        return Act::None;
                    }
                    let thumb = list::thumb_rect(g.track, f.scroll as i32 * g.row_h, view, total);
                    let span = (g.track.bottom - g.track.top - (thumb.bottom - thumb.top)).max(1);
                    let t = ((y - g.track.top - f.sb_off) as f64 / span as f64).clamp(0.0, 1.0);
                    let max = (n as i32).saturating_sub(g.visible as i32).max(1);
                    f.scroll = (t * max as f64).round() as usize;
                }
                Act::None
            }
            PickKind::Color(c) => {
                let g = color_geom(rect, top, k);
                match c.grab {
                    Grab::Sv => {
                        let w = (g.sv.right - g.sv.left).max(2);
                        let h = (g.sv.bottom - g.sv.top).max(2);
                        c.set_sv(
                            (x - g.sv.left) as f64 / (w - 1) as f64,
                            1.0 - (y - g.sv.top) as f64 / (h - 1) as f64,
                        );
                        Act::Live(Live::Color(c.color()))
                    }
                    Grab::Hue => {
                        let hh = (g.hue.bottom - g.hue.top).max(2);
                        c.set_h((y - g.hue.top) as f64 / (hh - 1) as f64 * 360.0);
                        Act::Live(Live::Color(c.color()))
                    }
                    _ => Act::None,
                }
            }
            PickKind::Font(f) => {
                let g = font_geom(rect, top, k);
                if f.grab == Grab::Sb {
                    let n = f.faces.len();
                    let total = (n as i32) * g.row_h;
                    let view = (g.list.bottom - g.list.top).max(1);
                    if total <= view {
                        return Act::None;
                    }
                    let thumb = list::thumb_rect(g.track, f.scroll as i32 * g.row_h, view, total);
                    let span = (g.track.bottom - g.track.top - (thumb.bottom - thumb.top)).max(1);
                    let t = ((y - g.track.top - f.sb_off) as f64 / span as f64).clamp(0.0, 1.0);
                    let max = (n as i32).saturating_sub(g.visible as i32).max(1);
                    f.scroll = (t * max as f64).round() as usize;
                }
                Act::None
            }
        }
    }

    pub fn drag_end(&mut self) {
        match &mut self.kind {
            PickKind::File(f) => f.grab = Grab::None,
            PickKind::Color(c) => c.grab = Grab::None,
            PickKind::Font(f) => f.grab = Grab::None,
        }
    }

    pub fn dragging(&self) -> bool {
        match &self.kind {
            PickKind::File(f) => f.grab != Grab::None,
            PickKind::Color(c) => c.grab != Grab::None,
            PickKind::Font(f) => f.grab != Grab::None,
        }
    }

    pub fn outcome(&self) -> Option<Outcome> {
        match &self.kind {
            PickKind::File(f) => f.outcome(),
            PickKind::Color(c) => Some(Outcome::Color(c.color())),
            PickKind::Font(f) => f.current().map(|s| Outcome::Font(s.to_string())),
        }
    }

    /// 从宿主塞一句提示到面板底部（算不出路径、被覆盖确认拦下这类）。
    /// 面板不能有"点了但什么都不说"的出口——那和死机在用户眼里没区别。
    pub fn set_msg(&mut self, s: &str) {
        if let PickKind::File(f) = &mut self.kind {
            f.msg = s.to_string();
        }
    }

    // ── 绘制 ──

    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        &mut self,
        hdc: HDC,
        rect: RECT,
        top: i32,
        skin: &Skin,
        k: f64,
        font: HFONT,
        font_btn: HFONT,
        pt: (i32, i32),
        ui: &mut Ui,
    ) {
        let tk = Tokens::new(k);
        let pad = tk.space(Space::Md);
        let ok_label = self.ok_label();
        let ok_on = self.ok_on();
        // 按钮排：主行动钮在最右，与全软件对话框同一排法。
        let row = dialog::btn_rects(rect.right - pad, rect.bottom - pad, 2, &tk);
        let (r0, _, _) = unsafe {
            kit::action_button(
                hdc,
                &tk,
                skin,
                row[0],
                "取消",
                true,
                font_btn,
                skin.surface(Surface::Popup),
                pt,
            )
        };
        ui.push_hit((ID_CANCEL, r0));
        let (r1, _, _) = unsafe {
            kit::action_button(
                hdc,
                &tk,
                skin,
                row[1],
                ok_label,
                ok_on,
                font_btn,
                skin.surface(Surface::Popup),
                pt,
            )
        };
        if ok_on {
            ui.push_hit((ID_OK, r1));
        }
        match &mut self.kind {
            PickKind::File(f) => {
                let g = file_geom(f, rect, top, k);
                unsafe { paint_file(hdc, f, &g, skin, k, font, pt, ui) };
            }
            PickKind::Color(c) => {
                let g = color_geom(rect, top, k);
                unsafe { paint_color(hdc, c, &g, skin, k, font, pt, ui) };
            }
            PickKind::Font(f) => {
                let g = font_geom(rect, top, k);
                unsafe { paint_font(hdc, f, &g, skin, k, font, pt, ui) };
            }
        }
    }
}

struct FileGeom {
    top_row: RECT,
    bottom_row: RECT,
    list: RECT,
    track: RECT,
    row_h: i32,
    visible: usize,
    name_r: RECT,
    filter: RECT,
    label_w: i32,
}

fn body_rect(rect: RECT, top: i32, k: f64) -> RECT {
    let tk = Tokens::new(k);
    let pad = tk.space(Space::Md);
    RECT {
        left: rect.left + pad,
        top: top + pad,
        right: rect.right - pad,
        bottom: rect.bottom - tk.dlg_btn_h() - pad * 2,
    }
}

fn file_geom(f: &FilePick, rect: RECT, top: i32, k: f64) -> FileGeom {
    let tk = Tokens::new(k);
    let gap = tk.space(Space::Sm);
    let fh = tk.field_h();
    let body = body_rect(rect, top, k);
    let top_row = RECT {
        left: body.left,
        top: body.top,
        right: body.right,
        bottom: body.top + fh,
    };
    let bottom_row = RECT {
        left: body.left,
        top: body.bottom - fh,
        right: body.right,
        bottom: body.bottom,
    };
    let label_w = if f.spec.folder { 0 } else { tk.px(56.0) };
    let filter_w = if !f.spec.folder && f.spec.filters.len() > 1 {
        tk.px(104.0)
    } else {
        0
    };
    let name_r = RECT {
        left: bottom_row.left + label_w,
        top: bottom_row.top,
        right: bottom_row.right - filter_w - if filter_w > 0 { gap } else { 0 },
        bottom: bottom_row.bottom,
    };
    let filter = RECT {
        left: bottom_row.right - filter_w,
        top: bottom_row.top,
        right: bottom_row.right,
        bottom: bottom_row.bottom,
    };
    let list = RECT {
        left: body.left,
        top: top_row.bottom + gap,
        right: body.right,
        bottom: bottom_row.top - gap,
    };
    let bar = list::bar_w(&tk);
    let track = RECT {
        left: list.right - bar - 2,
        top: list.top + 2,
        right: list.right - 2,
        bottom: list.bottom - 2,
    };
    let row_h = tk.item_side();
    let visible = ((list.bottom - list.top) / row_h).max(0) as usize;
    FileGeom {
        top_row,
        bottom_row,
        list,
        track,
        row_h,
        visible,
        name_r,
        filter,
        label_w,
    }
}

struct ColorGeom {
    sv: RECT,
    hue: RECT,
    old: RECT,
    new: RECT,
    hex: RECT,
    rgb: RECT,
    block: i32,
}

fn color_geom(rect: RECT, top: i32, k: f64) -> ColorGeom {
    let tk = Tokens::new(k);
    let pad = tk.space(Space::Md);
    let gap = tk.space(Space::Sm);
    let body = body_rect(rect, top, k);
    let block = tk.px(44.0);
    let body_h = (body.bottom - body.top).max(1);
    let sw = (body_h - block - gap * 3 - tk.px(18.0)).clamp(tk.px(120.0), tk.px(250.0));
    let hue_w = tk.px(16.0);
    let sv = RECT {
        left: body.left,
        top: body.top,
        right: body.right - hue_w - gap,
        bottom: body.top + sw,
    };
    let hue = RECT {
        left: sv.right + gap,
        top: sv.top,
        right: body.right,
        bottom: sv.bottom,
    };
    let by = sv.bottom + gap;
    let old = RECT {
        left: sv.left,
        top: by,
        right: sv.left + block,
        bottom: by + block,
    };
    let new = RECT {
        left: old.right + gap,
        top: by,
        right: old.right + gap + block,
        bottom: by + block,
    };
    let hex = RECT {
        left: new.right + pad,
        top: by,
        right: new.right + pad + tk.px(120.0),
        bottom: by + tk.field_h(),
    };
    let rgb_r = RECT {
        left: hex.left,
        top: hex.bottom + gap,
        right: body.right,
        bottom: hex.bottom + gap + tk.px(18.0),
    };
    ColorGeom {
        sv,
        hue,
        old,
        new,
        hex,
        rgb: rgb_r,
        block,
    }
}

struct FontGeom {
    list: RECT,
    track: RECT,
    row_h: i32,
    visible: usize,
    preview: RECT,
}

fn font_geom(rect: RECT, top: i32, k: f64) -> FontGeom {
    let tk = Tokens::new(k);
    let gap = tk.space(Space::Md);
    let body = body_rect(rect, top, k);
    let list_w = tk.px(230.0);
    let list = RECT {
        left: body.left,
        top: body.top,
        right: body.left + list_w,
        bottom: body.bottom,
    };
    let bar = list::bar_w(&tk);
    let track = RECT {
        left: list.right - bar - 2,
        top: list.top + 2,
        right: list.right - 2,
        bottom: list.bottom - 2,
    };
    let row_h = tk.item_side();
    let visible = ((list.bottom - list.top) / row_h).max(0) as usize;
    let preview = RECT {
        left: list.right + gap,
        top: body.top,
        right: body.right,
        bottom: body.bottom,
    };
    FontGeom {
        list,
        track,
        row_h,
        visible,
        preview,
    }
}

// ───────────────────────────── 绘制 ─────────────────────────────

fn txt_ell(hdc: HDC, r: &RECT, s: &str, c: u32, font: HFONT) {
    unsafe {
        paint_gdi::text(
            hdc,
            r,
            s,
            c,
            font,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
        )
    };
}

fn txt_mid(hdc: HDC, r: &RECT, s: &str, c: u32, font: HFONT) {
    unsafe { paint_gdi::text(hdc, r, s, c, font, DT_CENTER | DT_SINGLELINE | DT_VCENTER) };
}

unsafe fn icon_button(
    hdc: HDC,
    rect: RECT,
    name: &str,
    path: &str,
    w: f64,
    skin: &Skin,
    k: f64,
    pt: (i32, i32),
) -> State {
    let tk = Tokens::new(k);
    let bg = skin.surface(Surface::Field);
    let hov = over(&rect, pt.0, pt.1);
    let rad = tk.radius(rect.bottom - rect.top);
    if hov {
        crate::glass::fill_round(
            hdc,
            &rect,
            rad,
            rad,
            skin.state_bg(StateRole::Hover, bg),
            255,
        );
    }
    let ink = icon_ink(skin, if hov { Fill::Hover } else { Fill::Normal }, bg);
    let sz = tk.icon_fit((rect.right - rect.left).min(rect.bottom - rect.top));
    let u = sz as f64 / 24.0;
    let x = (rect.left + rect.right) / 2 - (12.0 * u) as i32;
    let y = (rect.top + rect.bottom) / 2 - (12.0 * u) as i32;
    if let Some(g) = crate::glyphs::icon_named(name) {
        crate::glyphs::paint(hdc, g, x, y, sz, ink, bg);
        return State {
            hover: hov,
            ..State::default()
        };
    }
    glyphs::stroke_svg(hdc, x, y, u, ink, w, path);
    State {
        hover: hov,
        ..State::default()
    }
}

/// 文件夹那一枚：主题里写了 `dlg-folder` 就用主题那枚，没有才用下面这两笔。
unsafe fn folder_icon(hdc: HDC, x: i32, y: i32, sz: i32, skin: &Skin) {
    let col = skin.accent(AccentRole::Base);
    let bg = skin.surface(Surface::Field);
    if let Some(g) = crate::glyphs::icon_named("dlg-folder") {
        crate::glyphs::paint(hdc, g, x, y, sz, col, bg);
        return;
    }
    let u = sz as f64 / 24.0;
    glyphs::fill_svg(
        hdc,
        x,
        y,
        u,
        col,
        bg,
        1.0,
        "M3 6a1 1 0 0 1 1-1h5l2 2h9a1 1 0 0 1 1 1v3H3z",
    );
    glyphs::fill_svg(
        hdc,
        x,
        y,
        u,
        col,
        bg,
        0.72,
        "M3 10h18v8a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1z",
    );
}

unsafe fn drive_icon(hdc: HDC, x: i32, y: i32, sz: i32, skin: &Skin) {
    let col = skin.icon(IconRole::Default);
    let bg = skin.surface(Surface::Field);
    if let Some(g) = crate::glyphs::icon_named("dlg-drive") {
        crate::glyphs::paint(hdc, g, x, y, sz, col, bg);
        return;
    }
    let u = sz as f64 / 24.0;
    glyphs::fill_svg(
        hdc,
        x,
        y,
        u,
        col,
        bg,
        1.0,
        "M3 8h18v9a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1z",
    );
    // 门禁放行：硬盘图标侧壁那道高光，是图标画稿的一部分，不随皮肤取色
    glyphs::ell_svg(hdc, x, y, u, 0xffffff, bg, 0.8, 18.0, 12.5, 1.2);
    glyphs::fill_svg(hdc, x, y, u, col, bg, 0.6, "M5 5h9l2 3H4z");
}

unsafe fn file_icon(hdc: HDC, r: &RECT, name: &str, skin: &Skin, dir: &str) {
    let bg = skin.surface(Surface::Field);
    let sz = (r.right - r.left).max(2);
    let path = if dir.is_empty() {
        name.to_string()
    } else {
        join(dir, name)
    };
    if sysicon::draw(hdc, &path, r.left, r.top, sz, bg) {
        return;
    }
    let col = skin.icon(IconRole::Default);
    if let Some(g) = crate::glyphs::icon_named("dlg-file") {
        crate::glyphs::paint(hdc, g, r.left, r.top, sz, col, bg);
        return;
    }
    let u = sz as f64 / 24.0;
    glyphs::fill_svg(hdc, r.left, r.top, u, col, bg, 0.35, "M6 3h8l4 4v14H6z");
    glyphs::stroke_svg(hdc, r.left, r.top, u, col, 1.6, "M14 3v4h4");
}

unsafe fn paint_file(
    hdc: HDC,
    f: &mut FilePick,
    g: &FileGeom,
    skin: &Skin,
    k: f64,
    font: HFONT,
    pt: (i32, i32),
    ui: &mut Ui,
) {
    let tk = Tokens::new(k);
    let gap = tk.space(Space::Sm);
    let fb = skin.surface(Surface::Field);
    let fh = tk.field_h();
    // 顶行：向上钮 / 路径框 / 新建文件夹钮
    let up = RECT {
        left: g.top_row.left,
        top: g.top_row.top,
        right: g.top_row.left + fh,
        bottom: g.top_row.bottom,
    };
    let newdir = RECT {
        left: g.top_row.right - fh,
        top: g.top_row.top,
        right: g.top_row.right,
        bottom: g.top_row.bottom,
    };
    icon_button(
        hdc,
        up,
        "dlg-up",
        "M12 5.1 6.5 10.9h3.15v5.6h4.7v-5.6H17.5z M5.8 19.7h12.4",
        1.6,
        skin,
        k,
        pt,
    );
    ui.push_hit((ID_UP, up));
    icon_button(hdc, newdir, "dlg-newdir", "M12 6v12M6 12h12", 1.7, skin, k, pt);
    ui.push_hit((ID_NEWDIR, newdir));
    let path_r = RECT {
        left: up.right + gap,
        top: g.top_row.top,
        right: newdir.left - gap,
        bottom: g.top_row.bottom,
    };
    field::paint(hdc, &tk, skin, &path_r, &State::default());
    // 底行：文件名标签 + 框 + 过滤器循环钮
    if !f.spec.folder {
        let lab = RECT {
            left: g.bottom_row.left,
            top: g.bottom_row.top,
            right: g.bottom_row.left + g.label_w,
            bottom: g.bottom_row.bottom,
        };
        txt_ell(hdc, &lab, "文件名", skin.text(TextRole::Secondary), font);
        field::paint(hdc, &tk, skin, &g.name_r, &State::default());
        if g.filter.right > g.filter.left {
            let label = f
                .spec
                .filters
                .get(f.filter)
                .map(|x| x.0.as_str())
                .unwrap_or("所有文件");
            let st = State {
                hover: over(&g.filter, pt.0, pt.1),
                ..State::default()
            };
            let spec = paint_gdi::resolve(
                crate::ui::control::Role::Button,
                crate::ui::control::Variant::Plain,
                &st,
                skin,
                &tk,
                g.filter.bottom - g.filter.top,
                skin.surface(Surface::Popup),
            );
            paint_gdi::paint(hdc, &g.filter, &spec, Some(label), font);
            ui.push_hit((ID_FILTER, g.filter));
        }
    } else {
        txt_ell(
            hdc,
            &g.bottom_row,
            "选中一个文件夹后点「选择文件夹」；不选则用当前文件夹。",
            skin.text(TextRole::Secondary),
            font,
        );
    }
    // 列表体
    let lrad = tk.radius(g.row_h);
    crate::glass::fill_round(hdc, &g.list, lrad, lrad, fb, 255);
    let bar = list::bar_w(&tk);
    let row_right = g.list.right - bar - 2;
    let n = f.entries.len();
    let max_scroll = n.saturating_sub(g.visible);
    if f.scroll > max_scroll {
        f.scroll = max_scroll;
    }
    if let Some(i) = f.reveal.take() {
        if i < f.scroll {
            f.scroll = i;
        } else if i >= f.scroll + g.visible.max(1) {
            f.scroll = i + 1 - g.visible.max(1);
        }
    }
    for j in 0..g.visible {
        let i = f.scroll + j;
        let Some(e) = f.entries.get(i) else { break };
        let row = RECT {
            left: g.list.left + 1,
            top: g.list.top + j as i32 * g.row_h,
            right: row_right,
            bottom: g.list.top + j as i32 * g.row_h + g.row_h,
        };
        let marked = f.sel == i || (!e.dir && f.marked.contains(&e.name));
        if marked {
            let rr = tk.radius(row.bottom - row.top);
            crate::glass::fill_round(hdc, &row, rr, rr, sel_face(skin, fb), 255);
        }
        let hov = f.hot == Some(i);
        let tc = if hov {
            skin.ink_on(skin.state_bg(StateRole::Hover, fb))
        } else {
            skin.text(TextRole::Primary)
        };
        let box_ = tk.icon_fit(tk.px(24.0));
        let ix = row.left + tk.px(8.0);
        let iy = (row.top + row.bottom) / 2 - box_ / 2;
        if e.dir {
            if f.dir.is_empty() && e.name != DESKTOP_ENTRY {
                drive_icon(hdc, ix, iy, box_, skin);
            } else {
                // "此电脑"层的桌面入口和普通目录同用一枚实心文件夹，
                // 和主窗左树里桌面那一行对齐。
                folder_icon(hdc, ix, iy, box_, skin);
            }
        } else {
            let irect = RECT {
                left: ix,
                top: iy,
                right: ix + box_,
                bottom: iy + box_,
            };
            file_icon(hdc, &irect, &e.name, skin, &f.dir);
        }
        let tr = RECT {
            left: ix + box_ + tk.px(8.0),
            top: row.top,
            right: row.right - tk.px(4.0),
            bottom: row.bottom,
        };
        txt_ell(hdc, &tr, &e.name, tc, font);
        ui.push_hit((ID_ROW + i, row));
    }
    crate::glass::border(
        hdc,
        &g.list,
        tk.radius(g.list.bottom - g.list.top).min(lrad),
        skin.border(BorderRole::Soft),
    );
    if n > g.visible {
        let thumb = list::thumb_rect(
            g.track,
            f.scroll as i32 * g.row_h,
            (g.list.bottom - g.list.top).max(1),
            (n as i32) * g.row_h,
        );
        let hv = over(&thumb, pt.0, pt.1);
        list::draw_scrollbar(hdc, &tk, skin, &thumb, hv, f.grab == Grab::Sb);
        ui.push_hit((ID_SB, g.track));
    }
    if !f.msg.is_empty() {
        let mr = RECT {
            left: g.list.left + tk.px(8.0),
            top: g.list.bottom - tk.px(18.0),
            right: g.list.right - bar - tk.px(8.0),
            bottom: g.list.bottom - tk.px(2.0),
        };
        txt_ell(hdc, &mr, &f.msg, skin.text(TextRole::Secondary), font);
    }
}

unsafe fn paint_color(
    hdc: HDC,
    c: &mut ColorPick,
    g: &ColorGeom,
    skin: &Skin,
    k: f64,
    font: HFONT,
    _pt: (i32, i32),
    ui: &mut Ui,
) {
    let tk = Tokens::new(k);
    let sw = (g.sv.right - g.sv.left).max(1) as usize;
    let sh = (g.sv.bottom - g.sv.top).max(1) as usize;
    {
        let bits = c.sv_buf(sw, sh);
        blit_bits(hdc, &g.sv, bits, sw as i32, sh as i32);
    }
    let hw = (g.hue.right - g.hue.left).max(1) as usize;
    let hh = (g.hue.bottom - g.hue.top).max(1) as usize;
    {
        let hbits = c.hue_buf(hw, hh);
        blit_bits(hdc, &g.hue, hbits, hw as i32, hh as i32);
    }
    crate::glass::border(hdc, &g.sv, tk.radius(4), skin.border(BorderRole::Soft));
    crate::glass::border(hdc, &g.hue, tk.radius(4), skin.border(BorderRole::Soft));
    // SV 上的光标：一支与那一点颜色对比出来的圆环。
    let cx = g.sv.left + (c.s * (sw.max(2) - 1) as f64).round() as i32;
    let cy = g.sv.top + ((1.0 - c.v) * (sh.max(2) - 1) as f64).round() as i32;
    let mark = hsv_to_rgb(c.h, c.s, c.v);
    ring_rect(hdc, cx, cy, tk.px(5.0), skin.ink_on(mark));
    let hy = g.hue.top + (c.h / 360.0 * (hh.max(2) - 1) as f64).round() as i32;
    ring_rect(
        hdc,
        (g.hue.left + g.hue.right) / 2,
        hy,
        tk.px(3.0),
        skin.ink_on(hsv_to_rgb(c.h, 1.0, 1.0)),
    );
    ui.push_hit((ID_SV, g.sv));
    ui.push_hit((ID_HUE, g.hue));
    let brad = tk.radius(g.block);
    crate::glass::fill_round(hdc, &g.old, brad, brad, c.old, 255);
    crate::glass::border(hdc, &g.old, brad, skin.border(BorderRole::Soft));
    crate::glass::fill_round(hdc, &g.new, brad, brad, c.color(), 255);
    crate::glass::border(hdc, &g.new, brad, skin.border(BorderRole::ControlHot));
    let lab_h = tk.px(12.0);
    if g.block >= lab_h * 2 + 4 {
        let lo = RECT {
            left: g.old.left,
            top: g.old.bottom - lab_h - 2,
            right: g.old.right,
            bottom: g.old.bottom - 2,
        };
        txt_mid(hdc, &lo, "原", skin.ink_on(c.old), font);
        let ln = RECT {
            left: g.new.left,
            top: g.new.bottom - lab_h - 2,
            right: g.new.right,
            bottom: g.new.bottom - 2,
        };
        txt_mid(hdc, &ln, "新", skin.ink_on(c.color()), font);
    }
    field::paint(hdc, &tk, skin, &g.hex, &State::default());
    let col = c.color();
    let s = format!(
        "R {}   G {}   B {}",
        (col >> 16) & 0xff,
        (col >> 8) & 0xff,
        col & 0xff
    );
    txt_ell(hdc, &g.rgb, &s, skin.text(TextRole::Secondary), font);
}

unsafe fn ring_rect(hdc: HDC, cx: i32, cy: i32, r: i32, c: u32) {
    use windows::Win32::Graphics::Gdi::{
        CreatePen, Ellipse, GetStockObject, HGDIOBJ as HGO, NULL_BRUSH, PS_SOLID, SelectObject,
    };
    let pen = CreatePen(PS_SOLID, 2, crate::theme::cref(c));
    let op = SelectObject(hdc, HGO(pen.0));
    let ob = SelectObject(hdc, GetStockObject(NULL_BRUSH));
    let _ = Ellipse(hdc, cx - r, cy - r, cx + r, cy + r);
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    let _ = DeleteObject(HGO(pen.0));
}

unsafe fn paint_font(
    hdc: HDC,
    f: &mut FontPick,
    g: &FontGeom,
    skin: &Skin,
    k: f64,
    font: HFONT,
    pt: (i32, i32),
    ui: &mut Ui,
) {
    let tk = Tokens::new(k);
    let fb = skin.surface(Surface::Field);
    let rad = tk.radius(g.row_h);
    crate::glass::fill_round(hdc, &g.list, rad, rad, fb, 255);
    let bar = list::bar_w(&tk);
    let row_right = g.list.right - bar - 2;
    let n = f.faces.len();
    let max_scroll = n.saturating_sub(g.visible);
    if f.scroll > max_scroll {
        f.scroll = max_scroll;
    }
    for j in 0..g.visible {
        let i = f.scroll + j;
        let Some(name) = f.faces.get(i) else { break };
        let row = RECT {
            left: g.list.left + 1,
            top: g.list.top + j as i32 * g.row_h,
            right: row_right,
            bottom: g.list.top + j as i32 * g.row_h + g.row_h,
        };
        if f.sel == i {
            let rr = tk.radius(row.bottom - row.top);
            crate::glass::fill_round(hdc, &row, rr, rr, sel_face(skin, fb), 255);
        }
        let hov = f.hot == Some(i);
        let tc = if hov {
            skin.ink_on(skin.state_bg(StateRole::Hover, fb))
        } else {
            skin.text(TextRole::Primary)
        };
        let tr = RECT {
            left: row.left + tk.px(10.0),
            top: row.top,
            right: row.right - tk.px(4.0),
            bottom: row.bottom,
        };
        txt_ell(hdc, &tr, name, tc, font);
        ui.push_hit((ID_FONT_ROW + i, row));
    }
    crate::glass::border(
        hdc,
        &g.list,
        tk.radius(g.list.bottom - g.list.top).min(rad),
        skin.border(BorderRole::Soft),
    );
    if n > g.visible {
        let thumb = list::thumb_rect(
            g.track,
            f.scroll as i32 * g.row_h,
            (g.list.bottom - g.list.top).max(1),
            (n as i32) * g.row_h,
        );
        let hv = over(&thumb, pt.0, pt.1);
        list::draw_scrollbar(hdc, &tk, skin, &thumb, hv, f.grab == Grab::Sb);
        ui.push_hit((ID_SB, g.track));
    }
    // 右侧预览：选中字体画三行不同内容，字面名在下面。
    let Some(face) = f.current().map(|s| s.to_string()) else {
        txt_ell(
            hdc,
            &g.preview,
            "左边挑一个字体",
            skin.text(TextRole::Secondary),
            font,
        );
        return;
    };
    f.sync_preview(tk.px(24.0));
    let prad = tk.px(10.0).min((g.preview.bottom - g.preview.top) / 2);
    crate::glass::fill_round(hdc, &g.preview, prad, prad, fb, 255);
    crate::glass::border(hdc, &g.preview, prad, skin.border(BorderRole::Soft));
    let ink = skin.text(TextRole::Primary);
    let inner = RECT {
        left: g.preview.left + tk.px(16.0),
        top: g.preview.top + tk.px(14.0),
        right: g.preview.right - tk.px(16.0),
        bottom: g.preview.bottom - tk.px(14.0),
    };
    let lh = tk.px(40.0);
    let line1 = RECT {
        left: inner.left,
        top: inner.top,
        right: inner.right,
        bottom: inner.top + lh,
    };
    let line2 = RECT {
        left: inner.left,
        top: inner.top + lh,
        right: inner.right,
        bottom: inner.top + lh * 2,
    };
    let line3 = RECT {
        left: inner.left,
        top: inner.top + lh * 2,
        right: inner.right,
        bottom: inner.top + lh * 3,
    };
    txt_ell(hdc, &line1, "Xsee 看图", ink, f.preview);
    txt_ell(hdc, &line2, "Aa Bb Cc 0123", ink, f.preview);
    txt_ell(
        hdc,
        &line3,
        "永和九年，岁在癸丑",
        skin.text(TextRole::Secondary),
        f.preview,
    );
    let info = RECT {
        left: inner.left,
        top: inner.bottom - tk.px(18.0),
        right: inner.right,
        bottom: inner.bottom,
    };
    txt_ell(hdc, &info, &face, skin.text(TextRole::Secondary), font);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hsv_roundtrip_keeps_the_corners() {
        for c in [
            0x000000u32,
            0xFFFFFF,
            0xFF0000,
            0x00FF00,
            0x0000FF,
            0x123456,
        ] {
            let (h, s, v) = rgb_to_hsv(c);
            assert_eq!(hsv_to_rgb(h, s, v), c, "c={c:06X}");
        }
    }

    #[test]
    fn hex_parse_accepts_hash_and_bare() {
        assert_eq!(parse_hex("#12ab34"), Some(0x12AB34));
        assert_eq!(parse_hex("12AB34"), Some(0x12AB34));
        assert_eq!(parse_hex("#12345"), None);
        assert_eq!(parse_hex("xyzxyz"), None);
    }

    #[test]
    fn norm_dir_keeps_the_drive_root_and_drops_other_tails() {
        assert_eq!(norm_dir("C:\\"), "C:\\");
        assert_eq!(norm_dir("C:/"), "C:\\");
        assert_eq!(norm_dir("C:\\a\\b\\"), "C:\\a\\b");
    }

    #[test]
    fn join_puts_one_separator() {
        assert_eq!(join("C:\\", "a"), "C:\\a");
        assert_eq!(join("C:\\a", "b"), "C:\\a\\b");
    }

    #[test]
    fn logical_order_puts_2_before_10() {
        assert_eq!(cmp_logical("a2", "a10"), std::cmp::Ordering::Less);
    }

    #[test]
    fn desktop_layer_lists_the_entry_first_and_up_returns_to_root() {
        // 此电脑层的桌面是虚拟入口：enter 落到真桌面路径、up 直接回此电脑。
        let mut f = FilePick::new(FileSpec::open("t", "", vec![], false));
        assert_eq!(f.dir, "");
        assert_eq!(
            f.entries.first().map(|e| e.name.as_str()),
            Some(DESKTOP_ENTRY),
            "此电脑层第一行应是桌面"
        );
        let desk = desktop_dir().expect("测试机应有桌面目录");
        let di = f
            .entries
            .iter()
            .position(|e| e.name == DESKTOP_ENTRY)
            .unwrap();
        f.enter(di);
        assert_eq!(f.dir, norm_dir(&desk), "enter 桌面应落到真桌面路径");
        f.up();
        assert_eq!(f.dir, "", "从桌面回退应回此电脑，不是 C:\\Users\\…");
    }
}
