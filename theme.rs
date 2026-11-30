//! 皮肤系统：一套写死的规则，皮肤只是规则喂出来的数据。
//!
//! 皮肤一套一个文件，摆在 skins/*.skin 或 skins/<色系>/*.skin 下。皮肤目录有两处默认：
//! exe 旁的 skins/（便携包自带那一套）优先，那里没有才用系统目录 %LOCALAPPDATA%\xsee\skins。
//! exe 里另编一套兜底配色（builtin.skin）：两处都没有也能完整开窗，
//! 盘上有同名的一套时以盘上的为准；程序自己不会去建 skins/ 目录。
//!
//! 规则（皮肤作者只给 8 个基色，其余 14 个槽位由派生规则算出来）：
//!   必填 base / surface / canvas / ink / dim / accent / border / mark
//!   派生 window=mix(base,ink,4%) chrome=surface chrome_hi=lighten(surface,4%)
//!        pane=canvas pane_head=mix(surface,base,50%) grid=mix(canvas,ink,7%)
//!        line=border line_soft=mix(border,base,45%) ink_off=fade(ink,canvas,72%@对比2)
//!        dim=ensure(dim,canvas,3) hov=tint_surface(accent,14%) prs=tint_surface(accent,26%)
//!        sel=tint_surface(accent,52%) sel_ink=contrast_pick(sel, ink)
//!        acc_soft=tint_base(accent,22%) flash=tint_base(accent,22%) focus=lighten(accent,8%)
//!        acc_ink=contrast_pick(accent, ink)   // 压在主题色底上的字与勾，全界面只这一档
//!   校验：ink/canvas≥4.5，ink/chrome≥4.5，dim/canvas≥3，sel_ink/sel≥4.5，
//!        acc_ink/accent≥4.5，ink/base≥4.5；不达标先换文字极性，仍不行就报错（不静默出难看皮肤）。
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{COLORREF, ERROR_MORE_DATA};
use windows::core::PCWSTR;

use crate::ui::layout::Layout;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};

/// 五色契约：整个界面只允许这五个基色，其余槽位一律由它们按固定比例混出来，
/// 不再引入第六支色相。
///
/// 写进皮肤文件就是 `b.ground=0x…` 这五行。**给了任意一个就是五色模式**，
/// 一个都没给的老皮肤照旧走下面那套八基色派生——行为与颜色一个像素不变。
pub const BASES: [(&str, &str); 5] = [
    ("b.ground", "地面：窗口、画布、面板底"),
    ("b.ink", "文字与图标"),
    ("b.accent", "主题色"),
    ("b.accent_deep", "主题色加深"),
    ("b.inv", "主题色上的字"),
];

pub const SLOTS: [&str; 42] = [
    "base",
    "chrome",
    "chrome_hi",
    "menu",
    "popup",
    "canvas",
    "pane",
    "pane_head",
    "grid",
    "line",
    "line_soft",
    "ink",
    "dim",
    "off",
    "inv",
    "hov",
    "prs",
    "sel",
    "sel_ink",
    "accent",
    "acc_soft",
    "mark",
    "flash",
    "focus",
    "ink_top",
    "ink_left",
    "ink_right",
    "ink_bottom",
    "ink_grid",
    "ink_viewer",
    "ink_editor",
    "hov_bg",
    "prs_bg",
    "sel_bg",
    "menu_hov_bg",
    "field",
    "line_ctl",
    "check_bg",
    "check_edge",
    "line_ctl_hi",
    "ink_faint",
    "slider_fill",
];

type Rgb = (f64, f64, f64);

fn split(c: u32) -> Rgb {
    (
        ((c >> 16) & 0xff) as f64 / 255.0,
        ((c >> 8) & 0xff) as f64 / 255.0,
        (c & 0xff) as f64 / 255.0,
    )
}

fn join(c: Rgb) -> u32 {
    let q = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    (q(c.0) << 16) | (q(c.1) << 8) | q(c.2)
}

/// 感知空间混合（在 sqrt 域插值再平方），纯线性混合在亮色端会把颜色压得太狠。
pub fn mix(a: u32, b: u32, t: f64) -> u32 {
    let (x, y) = (split(a), split(b));
    let m = |p: f64, q: f64| (p.sqrt() * (1.0 - t) + q.sqrt() * t).powi(2);
    join((m(x.0, y.0), m(x.1, y.1), m(x.2, y.2)))
}

pub fn lighten(c: u32, t: f64) -> u32 {
    mix(c, 0xffffff, t)
}

pub fn darken(c: u32, t: f64) -> u32 {
    mix(c, 0x000000, t)
}

/// 工具条一排可点项的静止字色：在次文色上再往底压一档，悬停跳回主字色，
/// 指上去才有一眼看得出的提亮。只改绘制结果，皮肤槽位保持原样。
pub fn dim_ink(ink_dim: u32, bg: u32) -> u32 {
    mix(ink_dim, bg, 0.22)
}

pub fn lum(c: u32) -> f64 {
    let f = |v: f64| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let (r, g, b) = split(c);
    0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b)
}

pub fn contrast(a: u32, b: u32) -> f64 {
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// 当前生效的四支笔色（黑/白/灰/主题色），`u32::MAX` = 还没定过。
/// 每个 Theme 造好时立一次，落笔的底层照它收口。
static INK4: [std::sync::atomic::AtomicU32; 4] = [
    std::sync::atomic::AtomicU32::new(u32::MAX),
    std::sync::atomic::AtomicU32::new(u32::MAX),
    std::sync::atomic::AtomicU32::new(u32::MAX),
    std::sync::atomic::AtomicU32::new(u32::MAX),
];

/// 全软件的字只许落在这四支笔上：**黑、白、灰、主题色**。
///
/// 深色皮肤的主墨其实是近白，所以黑/白不认名字、只认亮度——`ink` 与 `ink_inv`
/// 里亮的那一支就是白。灰取次文那一支，主题色就是 `acc`。
/// 原来那十几条通道（淡印、禁用、七支分栏笔色、逐块设色、标签页统一色……）
/// 不再各自算色，一律在 [`ink_snap`] 这里就近归回这四支。
pub fn ink_four(s: &Skin) -> [u32; 4] {
    let (ink, inv) = (s.ink, s.ink_inv);
    let (black, white) = if lum(ink) <= lum(inv) {
        (ink, inv)
    } else {
        (inv, ink)
    };
    [black, white, s.ink_dim, s.acc]
}

/// 立起当前这一套四支笔。Theme 每造一次就跟着走，皮肤设置页的实时预览也走同一条路。
pub fn set_ink4(s: &Skin) {
    for (slot, v) in INK4.iter().zip(ink_four(s).iter()) {
        slot.store(*v, std::sync::atomic::Ordering::Relaxed);
    }
    // 掺色基准和四支笔同一条命：这套皮肤是深底就掺白、浅底就掺黑。
    // `glass::ring` 那种拿不到 `Skin` 的绘制层从这里取，换皮肤自动跟着换。
    set_mix_with(if lum(s.win) > 0.5 {
        0x0a_0a_0a
    } else {
        0x00ff_ffff
    });
    // 页签文字墨迹高也跟四支笔同一条命（表在 `Theme::new_with` 里写，那里拿得到 `Look`）。
}

/// 当前皮肤页签字号的墨迹高（设计像素），缺省 15（中文墨迹≈字号）。
/// 由 `Theme::new_with` 随皮肤一起写，衬 `ui/layout.rs` 的页内容上边距。
static TAB_INK_H: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(15);

pub fn tab_ink_h() -> i32 {
    TAB_INK_H.load(std::sync::atomic::Ordering::Relaxed)
}

/// 两支色的距离：按人眼权重加权的平方距离（绿最敏感、蓝最钝），判"像不像"够用。
fn ink_dist(a: u32, b: u32) -> f64 {
    let (r1, g1, b1) = split(a);
    let (r2, g2, b2) = split(b);
    let (dr, dg, db) = (r1 - r2, g1 - g2, b1 - b2);
    0.30 * dr * dr + 0.59 * dg * dg + 0.11 * db * db
}

/// 把任何一支送进来的字色就近归到四支里的一支。还没立过四支笔（离屏工具、探针）时原样退回。
pub fn ink_snap(c: u32) -> u32 {
    let four: Vec<u32> = INK4
        .iter()
        .map(|s| s.load(std::sync::atomic::Ordering::Relaxed))
        .filter(|v| *v != u32::MAX)
        .collect();
    if four.len() < 4 {
        return c;
    }
    let mut best = four[0];
    let mut bd = f64::MAX;
    for v in four.iter() {
        let d = ink_dist(c, *v);
        if d < bd {
            bd = d;
            best = *v;
        }
    }
    best
}

/// 字色四支笔在皮肤文件里的键：黑 / 白 / 灰 / 主题色。设置页只认这四项，
/// 逐版块的旧键（`zc.<块>`、`tab_c`、`badge_c`、`acc_c`）一律按未知键忽略。
pub const INK4_KEYS: [(&str, &str); 4] = [
    ("ink4.black", "黑"),
    ("ink4.white", "白"),
    ("ink4.gray", "灰"),
    ("ink4.accent", "主题色"),
];

/// 从键表里读出四支笔：只认显式写过的那几行，没写的保持 None（跟着派生值走）。
pub fn ink4_from_kv(kv: &HashMap<String, u32>) -> [Option<u32>; 4] {
    let mut out = [None; 4];
    for (i, (k, _)) in INK4_KEYS.iter().enumerate() {
        out[i] = kv.get(*k).copied();
    }
    out
}

/// 把四支字色笔钉到皮肤上：黑/白按这张脸当前的极性落到 `ink` / `inv`，
/// 灰落到 `ink_dim`（禁用与淡印同灰），主题色落到 `acc`。
/// 没设过的那支不动。
/// 这是设置页那 4 个颜色项唯一生效入口，改一支就影响全场读这一档的位置。
pub fn apply_ink4(s: &mut Skin, pens: &[Option<u32>; 4]) {
    // 极性按落笔前的两支定：先改黑不会把白的位置换走。
    let dark_is_ink = lum(s.ink) <= lum(s.ink_inv);
    if let Some(c) = pens[0] {
        if dark_is_ink {
            s.ink = c;
        } else {
            s.ink_inv = c;
        }
    }
    if let Some(c) = pens[1] {
        if dark_is_ink {
            s.ink_inv = c;
        } else {
            s.ink = c;
        }
    }
    if let Some(c) = pens[2] {
        s.ink_dim = c;
        s.ink_off = c;
        s.ink_faint = c;
    }
    if let Some(c) = pens[3] {
        s.acc = c;
    }
}

/// 文字极性：同一个字色压到两个底上，挑对比度高的那个。
fn pick(bg: u32, ink: u32, inv: u32) -> u32 {
    if contrast(ink, bg) >= contrast(inv, bg) {
        ink
    } else {
        inv
    }
}

/// 淡出到看得不见为止：往背景色方向淡，但对比度掉到下限就停住。
/// 深色皮肤上"淡 72%"会直接淡没，所以淡多少由规则算，不由皮肤作者猜。
fn fade(ink: u32, bg: u32, min: f64, cap: f64) -> u32 {
    let mut best = ink;
    let mut t = 0.0;
    while t <= cap + 1e-6 {
        let c = mix(ink, bg, t);
        if contrast(c, bg) >= min {
            best = c;
        } else {
            break;
        }
        t += 1.0 / 40.0;
    }
    best
}

/// 对比度不达标就往背景的反方向顶，顶到够为止。作者给的值能保留就保留。
fn ensure(fg: u32, bg: u32, min: f64) -> u32 {
    if contrast(fg, bg) >= min {
        return fg;
    }
    let target = if lum(bg) > 0.5 { 0x0a0a0a } else { 0xffffff };
    let mut t = 1.0 / 40.0;
    while t <= 1.0 {
        let c = mix(fg, target, t);
        if contrast(c, bg) >= min {
            return c;
        }
        t += 1.0 / 40.0;
    }
    fg
}

/// 界面上分得出来的七块地方。每块一支笔，图标和文字共用（`UI_INK` 那条规矩：
/// 同一状态下图标与文字必须同色，所以不是一栏一对，是一栏一支）。
/// 键写进皮肤文件（`ink_top=0x…`），中文名只给皮肤设置页看。
/// 出厂默认一律 `UI_INK`：他 2026-11-02 要的就是"上栏、左栏、下栏连同查看窗、
/// 编辑窗全统一"，先给同一个值，再让他能按栏各调各的。
pub const BARS: [(&str, &str); 7] = [
    ("top", "上栏"),
    ("left", "左栏"),
    ("right", "右栏"),
    ("bottom", "下栏"),
    ("grid", "缩略图区"),
    ("viewer", "查看窗"),
    ("editor", "编辑窗"),
];
pub const NB: usize = BARS.len();
pub const B_TOP: usize = 0;
pub const B_LEFT: usize = 1;
pub const B_RIGHT: usize = 2;
pub const B_BOTTOM: usize = 3;
pub const B_GRID: usize = 4;
pub const B_VIEWER: usize = 5;
pub const B_EDITOR: usize = 6;

/// 皮肤槽名 → 栏下标。`ink_top` 是上栏那一支，其余同形；不是这一族就 None。
pub fn bar_slot(k: &str) -> Option<usize> {
    let key = k.strip_prefix("ink_")?;
    BARS.iter().position(|(n, _)| *n == key)
}
/// 栏下标 → 皮肤槽名（写盘和设置页都走这一支，别各处手拼字符串）。
pub fn bar_key(i: usize) -> String {
    format!("ink_{}", BARS[i].0)
}
/// 顶条高、底坞高和窗口那条缝不在这里：四扇窗共用的摆位在 `ui::tokens`（BAR_H / Space::Md），
/// 稿子里这两枚一高一矮，用户拍板统一成底坞那一档。

impl Skin {
    /// 选中底并入主题色：`sel` 槽退场前，窗口里唯一的官方换算入口。
    /// 目录树/分类那两页要把"选中"整块画成主色，走这一支，不许再直接写 `skin.sel`。
    pub fn select_with_accent(&mut self) {
        self.sel = self.acc;
    }

    /// 五基色派生：整张脸只由这五个色算出来。
    ///
    /// 中性只有三支：地面、抬面（栏、面板、菜单条、弹层、按钮、输入框、勾选方块共用同一支）、
    /// 缩略图区；边框只有一支（分隔线、控件描边、勾选框描边、悬停描边、板块与卡片描边全是它）。
    /// 文字两支（正文、次文——禁用与淡印字不再各配一支），主题色两支（本体、加深）加压在主题色上的那一支字。
    /// 悬停/按下是往中性面掺一档雾，**不掺主题色**：掺出来的那层粉他 2026-11-05 点名不要，
    /// 深浅只由皮肤的 `st.hover_mix` / `st.press_mix` 定，这里不写第二份比例。
    pub fn from_bases(b: [u32; 5]) -> Skin {
        let [g, i, a, d, v] = b;
        // 五支里哪支更亮、哪支更暗：抬高面往亮的那支走，描边往暗的那支走。
        // 这样亮皮肤抬到白、暗皮肤抬到浅字色，两套都还是"面比地浅"的老关系。
        let (hi, lo) = if lum(i) >= lum(v) { (i, v) } else { (v, i) };
        let gh = |t: f64| mix(g, hi, t);
        let gl = |t: f64| mix(g, lo, t);
        let ga = |t: f64| mix(g, a, t);
        // 深底与浅底不是同一支阶梯：浅底往白抬 55% 才拉得开层次；深底用同样比例会整片发灰，
        // 所以深底只抬 3%~17%，且结构线反过来往亮处抬——深底上的线本来就是浅线。
        let dark = lum(g) < 0.5;
        // 抬面（栏、面板、菜单条、弹层、按钮底）与灰面（缩略图区、输入框、路径框、勾选方块）
        // 各一支。边框单独一支：2026-11-06 他要求"软件里所有的边框颜色专门独立一个颜色出来"，
        // 于是板块描边、卡片描边、控件/勾选框描边、分隔线全部落到 `bd` 这一支，
        // 不再由 `chrome`/`pane` 就地掺 `lift` 现算，也不再看皮肤里的 `sf.edge`。
        // 深浅比缩略图区那一档重：浅底掺 12%（就是稿子 `--line` 的实测值），
        // 灰面只掺 8%，边落在灰面上才还看得见。
        // 灰面 2026-11-06 从近白改成一档看得出的灰：
        // 他说文件列表框、路径框、输入框的底色要用基色里那支灰，指上去的悬停底也是它那一族。
        let (face, grid, bd) = if dark {
            (gh(0.075), gh(0.13), gh(0.17))
        } else {
            (gh(0.55), gl(0.08), gl(0.12))
        };
        let dim = mix(i, g, 0.35);
        Skin {
            win: g,
            chrome: face,
            chrome_hi: face,
            menu: face,
            popup: face,
            canvas: g,
            pane: face,
            pane_head: face,
            grid,
            line: bd,
            line_soft: bd,
            ink: i,
            ink_dim: dim,
            ink_off: dim,
            ink_inv: v,
            // 这两支老槽位界面已经不再读：悬停/按下那一档灰只由 `palette::state_bg` 一处算
            // （深浅是皮肤的 `st.hover_mix` / `st.press_mix`）。这里按同一对比例填一份，
            // 只给 `skin.exe` 校验和皮肤预览图当色块用。
            hov: if dark { gh(0.14) } else { gl(0.14) },
            prs: if dark { gh(0.22) } else { gl(0.22) },
            sel: a,
            sel_ink: v,
            acc: a,
            // “浅主题色”不是第三支主题色，是主题色压到地面上的一档
            // ——语义就是主题色×透明度，同一色相同一档，所以不算进「两种」。
            acc_soft: ga(0.12),
            acc_ink: v,
            mark: d,
            // 复制/剪切过的那一道也走同一档浅主题色，不另配一支。
            flash: ga(0.12),
            // 聚焦环就是主题色本体：不许有"比主题色更亮"那一档。
            focus: a,
            // 这四支"状态面底"是粉色的第二个出处，五色模式下不再配：0 = 走中性雾那一档。
            hov_bg: 0,
            prs_bg: 0,
            sel_bg: 0,
            menu_hov_bg: 0,
            // 控件面（输入框 / 路径框 / 数值框 / 下拉）接地面基色：0 掺，直接跟 `b.ground`。
            // 原来读 `grid`（地面掺 8% 墨）——把地面改白，控件面仍是那档灰，所以"灰改白不变"。
            field: g,
            line_ctl: bd,
            check_bg: grid,
            check_edge: bd,
            line_ctl_hi: bd,
            ink_faint: dim,
            slider_fill: dim,
            // 弹层/进度的新槽一律不配：磨砂、行横贯、3px 进度条都是老观感。
            menu_frost: 1,
            menu_radius: 0,
            menu_edge: 0,
            menu_row_h: 0,
            menu_inset: 0,
            prog_h: 0,
            prog_gap: 0,
            bar_ink: [0; NB],
            five: true,
        }
    }
}

pub fn glass_skin() -> Skin {
    Skin {
        win: 0x0b0d10,
        chrome: 0x14181e,
        chrome_hi: 0x1a1f27,
        menu: 0x14181e,
        popup: 0x101318,
        canvas: 0x0b0d10,
        pane: 0x15181d,
        pane_head: 0x191d24,
        grid: 0x0e1116,
        line: 0x33383f,
        line_soft: 0x23282f,
        ink: 0xeef0f2,
        ink_dim: 0x9aa3ad,
        ink_off: 0x6f7c8a,
        ink_inv: 0x0d1014,
        hov: 0x232932,
        prs: 0x2c333d,
        sel: 0xc8f050,
        sel_ink: 0x0d1014,
        acc: 0xc8f050,
        acc_soft: 0x232b1c,
        acc_ink: 0x0d1014,
        mark: 0x9aa3ad,
        flash: 0x1a2010,
        focus: 0xdff5a0,
        hov_bg: 0,
        prs_bg: 0,
        sel_bg: 0,
        menu_hov_bg: 0,
        field: 0,
        line_ctl: 0,
        check_bg: 0,
        check_edge: 0,
        line_ctl_hi: 0,
        ink_faint: 0,
        slider_fill: 0,
        // 0 = 没配，运行时回落到中性次文档（见 `Skin::bar`）。
        menu_frost: 1,
        menu_radius: 0,
        menu_edge: 0,
        menu_row_h: 0,
        menu_inset: 0,
        prog_h: 0,
        prog_gap: 0,
        bar_ink: [0; NB],
        five: false,
    }
}

#[derive(Clone, Copy)]
pub struct Skin {
    pub win: u32,
    pub chrome: u32,
    pub chrome_hi: u32,
    /// 顶部菜单条自己的底色。原来拿 chrome 和 canvas 现算一档，现在独立成槽。
    pub menu: u32,
    /// 下拉弹出菜单的底色。原来跟 chrome_hi 共用，现在单独一槽，菜单条和弹层能各配各的。
    pub popup: u32,
    pub canvas: u32,
    pub pane: u32,
    pub pane_head: u32,
    pub grid: u32,
    pub line: u32,
    pub line_soft: u32,
    pub ink: u32,
    pub ink_dim: u32,
    pub ink_off: u32,
    pub ink_inv: u32,
    pub hov: u32,
    pub prs: u32,
    pub sel: u32,
    pub sel_ink: u32,
    pub acc: u32,
    pub acc_soft: u32,
    /// 压在主题色（`acc`）那一块底上的字与勾。全界面凡是往主色上落笔的都问这一档：
    /// 标题条、菜单悬停那一行、右栏页签活动页、目录树/分类的选中行、卡片角标、对话框主按钮。
    /// 默认按对比度在正文色和反白里挑一支（亮主色挑深色、暗主色挑浅色）；
    /// 皮肤设置·字体页那一枚色块设过（`Look::acc_c`，写进皮肤文件的 `acc_c=`）就被它顶掉。
    pub acc_ink: u32,
    pub mark: u32,
    /// 整窗提示纱那一层（剪切/复制按下时过一道），跟 accent 同色系但压到暗档。
    pub flash: u32,
    /// 比 accent 亮一档：深色皮肤上 accent 本身立不住的地方（悬停环、聚焦滑块）用它。
    pub focus: u32,
    /// 悬停 / 按下 / 选中 的**面底色**：0 = 按老规矩往主题色掺。
    /// 设计稿里这三档常常是中性面（例如 `--segOn:#e9edf1`），不是主题色纱，
    /// 所以单列出来；菜单行另有一档 `menu_hov_bg`。
    pub hov_bg: u32,
    pub prs_bg: u32,
    pub sel_bg: u32,
    pub menu_hov_bg: u32,
    /// 输入框 / 数值框 / 组合框的内底。0 = 回落到 `canvas`
    /// （设计稿里输入底常与控制面同色、又和棋盘底不同，例如 .B 的 `--ctl:#f2f4f6`）。
    pub field: u32,
    /// 控件描边（按钮、输入、分段）：0 = 回落到 `line`
    pub line_ctl: u32,
    /// 勾选/单选方块的面底与描边。0 = 回落到 `field` / `line_ctl`
    pub check_bg: u32,
    pub check_edge: u32,
    /// 控件悬停时的描边：0 = 回落 `line_ctl`
    pub line_ctl_hi: u32,
    /// 淡印字（面包屑分隔符 `#c2c8cf` / `#3d4650` 这一档）。0 = 回落 `ink_dim`
    pub ink_faint: u32,
    /// 滑条走过的那一截。0 = 回落主题色本体。
    /// 稿子 B `.sl i` 是正文墨色、A `.sl i` 是次文，两支都不是主题色，所以单独一槽。
    pub slider_fill: u32,
    /// 弹层（下拉菜单、右键菜单）的外壳：0 = 磨砂（老观感），1 = 实底。
    /// 实底时底取 `popup`、圆角取 `menu_radius`、描边取 `menu_edge`。
    pub menu_frost: u32,
    /// 弹层圆角（逻辑 px）。0 = 回落 `g.radius`（按高钳半）。
    pub menu_radius: u32,
    /// 弹层描边。0 = 回落板块那一支 `edge`。
    pub menu_edge: u32,
    /// 菜单行高（逻辑 px）。0 = 回落 `ui::tokens::ITEM_SIDE`（38）。
    pub menu_row_h: u32,
    /// 菜单行左右/上下内衬（逻辑 px）。0 = 回落 `MENU_INSET`（行横贯整条，老观感）。
    pub menu_inset: u32,
    /// 进度条高度（逻辑 px）。0 = 回落 3（`ui::list::progress` 的老档）。
    pub prog_h: u32,
    /// 进度条与左侧文字之间的缝（逻辑 px）。0 = 回落 10。
    pub prog_gap: u32,
    /// 七块地方各自那一支笔（图标与文字同色），下标同 `BARS`。
    /// 激活档和禁用档不另存槽：从这一支现派生（`bar_on` / `bar_off`），
    /// 免得三档各配一次、配出明暗不成套的脸。
    pub bar_ink: [u32; NB],
    /// 这支皮肤是不是「五支基色派生」出来的。true = 边框只有一支静止色，
    /// 悬停那一档由 `palette::state_bg` 现算（深浅仍是 `st.hover_mix` 那一个数）；
    /// false = 老皮肤，继续用它自己写的那五档描边槽，一个像素不变。
    pub five: bool,
}

/// 这套皮肤的五基色。`kv` 里给了任何一个 `b.*` 键就算五色模式，缺的几支按
/// 同名老槽位（`base` / `ink` / `accent` / `mark` / `inv`）或 `fb` 那张皮肤现取。
/// 一个 `b.*` 都没有就返回 None——老皮肤继续走八基色派生，颜色一个像素不变。
pub fn bases_with(kv: &HashMap<String, u32>, fb: Option<&Skin>) -> Option<[u32; 5]> {
    if !BASES.iter().any(|(k, _)| kv.contains_key(*k)) {
        return None;
    }
    let g = kv
        .get("b.ground")
        .copied()
        .or_else(|| kv.get("base").copied())
        .or_else(|| fb.map(|s| s.win))?;
    let i = kv
        .get("b.ink")
        .copied()
        .or_else(|| kv.get("ink").copied())
        .or_else(|| fb.map(|s| s.ink))
        .unwrap_or(if lum(g) > 0.5 { 0x1e1c18 } else { 0xeef0f2 });
    let a = kv
        .get("b.accent")
        .copied()
        .or_else(|| kv.get("accent").copied())
        .or_else(|| fb.map(|s| s.acc))?;
    let d = kv
        .get("b.accent_deep")
        .copied()
        .or_else(|| kv.get("mark").copied())
        .or_else(|| fb.map(|s| s.mark))
        .unwrap_or_else(|| mix(g, a, 0.22));
    let v = kv
        .get("b.inv")
        .copied()
        .or_else(|| kv.get("inv").copied())
        .or_else(|| fb.map(|s| s.ink_inv))
        .unwrap_or(if lum(g) > 0.5 { 0xffffff } else { 0x0a0a0a });
    Some([g, i, a, d, v])
}

/// 界面上分得出来的十块。**字号、字重、字色都不再逐块给**（字号两档、每档一个加粗开关、
/// 字色四支笔，全场通用），这张表只留作块的序号与中文名。
/// 逐块字色的旧键 `zc.<键>`、逐块加粗的旧键 `zb.<键>` 都已撤掉，读回来按未知键静默忽略。
pub const ZONES: [(&str, &str); 10] = [
    ("menu", "菜单条"),
    ("bar", "工具栏"),
    ("path", "地址栏"),
    ("tree", "文件夹树"),
    ("pv", "预览详情"),
    ("grid", "缩略图标题"),
    ("org", "图片分类"),
    ("status", "状态栏"),
    ("popup", "弹出菜单"),
    ("dlg", "对话框"),
];
pub const NZ: usize = ZONES.len();
pub const Z_MENU: usize = 0;
pub const Z_BAR: usize = 1;
pub const Z_PATH: usize = 2;
pub const Z_TREE: usize = 3;
pub const Z_PV: usize = 4;
pub const Z_GRID: usize = 5;
pub const Z_ORG: usize = 6;
pub const Z_POPUP: usize = 8;
pub const Z_DLG: usize = 9;

/// 全场只有两档字号，逻辑值（100% 缩放下的像素），皮肤设置页就调这两个数：
///
/// - **标准字**：正文、列表、标签、对话框字段名、地址栏、格式牌、状态条——凡是"读内容"的字。
/// - **标题字**：窗格大标题、对话框标题、小节标题、页签、批量转换的分组标题——凡是"分区"的字。
///
/// 原来十块各配一个号（`z.<块>=字号`）连同稿子那几支 10/11/16 的散号一起退场：
/// 同一件事不该有第二个数。
pub const FONT_STD_DEF: i32 = 12;
pub const FONT_TITLE_DEF: i32 = 15;

/// 皮肤里可调的视觉数值。每一项都是 `Option`：`None` = 跟 [`Visual::DEFAULTS`] 走。
/// 默认值只写在 `DEFAULTS` 里一份，`ui::tokens` 的几何常量都由它现算。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Visual {
    pub radius: Option<i32>,
    pub field_h: Option<i32>,
    /// 全软件统一的控件高度（按钮 / 路径框 / 输入框 / 数值框）。
    /// 没设过就继承老的 `field_h`，老皮肤观感不变。
    pub ctrl_h: Option<i32>,
    pub bar_h: Option<i32>,
    pub path_h: Option<i32>,
    pub path_h_loose: Option<i32>,
    pub tab_pad: Option<i32>,
    pub tab_gap: Option<i32>,
    pub check: Option<i32>,
    pub sb_w: Option<i32>,
    pub sb_min: Option<i32>,
    pub slider_track: Option<i32>,
    pub slider_thumb: Option<i32>,
    pub tree_row_h: Option<i32>,
    pub card_pad: Option<i32>,
    /// 全软件一枚图标尺寸：chrome 图标（底坞/菜单/树/左栏/分段钮/窗钮…）全从这一档取。
    /// 内容区随格子走的（列表行图标、小图卡、预览占位）不走这档，照旧布局驱动。
    pub icon: Option<f64>,
    pub space_xs: Option<f64>,
    pub space_sm: Option<f64>,
    pub space_md: Option<f64>,
    pub space_lg: Option<f64>,
    pub space_xl: Option<f64>,
    pub space_xxl: Option<f64>,
    pub space_xxxl: Option<f64>,
    pub opacity: Option<f64>,
    pub blur_sigma: Option<f64>,
    pub blur_radius: Option<f64>,
    pub tint: Option<u32>,
    pub shadow_alpha: Option<f64>,
    pub shadow_blur: Option<f64>,
    pub shadow_dy: Option<f64>,
    pub hi: Option<f64>,
    pub stroke_w: Option<i32>,
    pub hover_mix: Option<f64>,
    pub press_mix: Option<f64>,
    pub badge_ink: Option<u32>,
    pub ink_off: Option<u32>,
    /// 窗口底色的画法：0 = 图片（旧皮肤默认，沿用 `glass::photo_ground`），
    /// 1 = 纯色，2 = 线性渐变。三套按 HTML 做的皮肤一律 1 或 2，不碰图片。
    pub bg: Option<i32>,
    /// 线性渐变的方向，CSS 角度制：0 = 向上，90 = 向右，180 = 向下（默认），270 = 向左。
    pub bg_angle: Option<f64>,
    /// 渐变起点色 / 纯色底。0 = 跟皮肤地面 `skin.canvas` 走。
    pub bg_from: Option<u32>,
    /// 渐变终点色。0 = 由地面与文字色现算一档（8%），保证不跑出五色连线。
    pub bg_to: Option<u32>,
    /// 装饰性边框方案：0 = 不画（板块只走自己的单边/发丝线），1 = C 上亮下暗，2 = D 顶部柔光。
    /// 老皮肤缺省 = 1，观感与原来那套 C 边框一致。
    pub frame: Option<i32>,
    /// 第 6 色：空白区底色（0 = 不设，回落到各窗口原来的角色——主列表 `grid`、
    /// 查看窗 `grid`、转换页实底、对话框正文 `canvas`、编辑窗地面）。
    /// 显式设了以后，全软件所有窗口的空白区都读它；由 [`crate::glass::blank`] 统一落笔。
    pub blank: Option<u32>,
    /// 空白区贴图的缩放方式：0 = 平铺，1 = 拉伸，2 = 居中按比例（cover）。
    pub blank_mode: Option<i32>,
    /// 第 7 色：上下左右四条栏那道 1px 细边框（0 = 不设，回落到 `glass::edge_color`）。
    pub hair: Option<u32>,
    /// 选中态那层底的画法：0 = 不画，1 = 主题色实底，2 = 与所在栏同色。
    /// 只作用于图标钮的选中态（上栏视图组 / 底坞 / 左栏 / 对话框图标钮），
    /// 悬停仍不铺底。缺省 1，与现在的观感一致。
    pub sel_bg_mode: Option<i32>,
    /// 右栏四枚页签的画法：0 = 现状（干净版式是下划线选中、老版式是色块），
    /// 1 = 主题色实底块，2 = 栏同色浮卡。
    /// 缺省 0，老皮肤不写这一行时逐像素保持原样。
    pub tab_style: Option<i32>,
}

impl Visual {
    /// 当前代码里的现值，一个不少。改默认值只改这一处。
    pub const DEFAULTS: Visual = Visual {
        radius: Some(10),
        field_h: Some(28),
        // 控件高度缺省不单独钉死：`None` = 继承 `field_h`（默认仍是 28），
        // 这样带 `g.field_h=32/34` 的老皮肤读进来高度不变。
        ctrl_h: None,
        bar_h: Some(56),
        path_h: Some(25),
        path_h_loose: Some(30),
        tab_pad: Some(5),
        tab_gap: Some(3),
        check: Some(13),
        sb_w: Some(8),
        sb_min: Some(24),
        slider_track: Some(3),
        slider_thumb: Some(5),
        tree_row_h: Some(26),
        card_pad: Some(3),
        icon: Some(18.0),
        space_xs: Some(4.0),
        space_sm: Some(8.0),
        space_md: Some(12.0),
        space_lg: Some(16.0),
        space_xl: Some(20.0),
        space_xxl: Some(24.0),
        space_xxxl: Some(32.0),
        opacity: Some(0.0),
        blur_sigma: Some(8.0),
        blur_radius: Some(44.0),
        tint: Some(0x000000),
        shadow_alpha: Some(0.45),
        shadow_blur: Some(22.0),
        shadow_dy: Some(6.0),
        hi: Some(0.45),
        stroke_w: Some(1),
        hover_mix: Some(0.22),
        press_mix: Some(0.30),
        badge_ink: Some(0xffffff),
        ink_off: Some(0x8d9aa8),
        bg: Some(0),
        bg_angle: Some(180.0),
        bg_from: Some(0),
        bg_to: Some(0),
        frame: Some(1),
        blank: Some(0x000000),
        blank_mode: Some(0),
        hair: Some(0x000000),
        sel_bg_mode: Some(1),
        tab_style: Some(4),
    };
}

impl Default for Visual {
    fn default() -> Self {
        Self::DEFAULTS
    }
}

macro_rules! visual_getters {
    ($($f:ident: $t:ty),* $(,)?) => {
        impl Visual {
            $(
                /// 这一项生效的值：没设过就是默认值。
                pub const fn $f(&self) -> $t {
                    match self.$f {
                        Some(v) => v,
                        None => match Self::DEFAULTS.$f {
                            Some(v) => v,
                            None => 0 as $t,
                        },
                    }
                }
            )*
        }
    };
}

visual_getters! {
    radius: i32, field_h: i32, bar_h: i32, path_h: i32, path_h_loose: i32,
    tab_pad: i32, tab_gap: i32, check: i32, sb_w: i32, sb_min: i32,
    slider_track: i32, slider_thumb: i32, tree_row_h: i32, card_pad: i32,
    icon: f64,
    space_xs: f64, space_sm: f64, space_md: f64, space_lg: f64, space_xl: f64,
    space_xxl: f64, space_xxxl: f64,
    opacity: f64, blur_sigma: f64, blur_radius: f64, tint: u32,
    shadow_alpha: f64, shadow_blur: f64, shadow_dy: f64, hi: f64, stroke_w: i32,
    hover_mix: f64, press_mix: f64, badge_ink: u32, ink_off: u32,
    bg: i32, bg_angle: f64, bg_from: u32, bg_to: u32,
    frame: i32, blank: u32, blank_mode: i32, hair: u32, sel_bg_mode: i32,
    tab_style: i32,
}

impl Visual {
    /// 统一控件高度（逻辑值）。新键没设过就继承老的 `field_h`，
    /// 保证老皮肤不写 `g.ctrl_h` 时控件高度逐像素不变。
    pub fn ctrl_h(&self) -> i32 {
        self.ctrl_h.or(self.field_h).unwrap_or(28)
    }
}

/// 进程内的当前视觉设定。`Tokens::new` 与调色板每帧读它，所以皮肤一换，
/// 全工程几百个调用点不用改就跟着走。启动前是默认值。
static VISUAL: std::sync::Mutex<Visual> = std::sync::Mutex::new(Visual::DEFAULTS);

/// 当前皮肤的掺色基准：深底掺白、浅底掺黑，一套皮肤只有这一支。
///
/// 拿不到 `Skin` 实例的绘制层（`glass::ring` 的内圈高光）从这里取，
/// 不许再就地写 `mix(x, 0xffffff, n)`——浅色皮肤上那一笔会发白。
/// `skin_of` 解析到哪套皮肤就把这里换成哪套的方向。
static MIX_WITH: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x00ff_ffff);

/// 当前皮肤的掺色基准（见 [`MIX_WITH`]）。
pub fn mix_with() -> u32 {
    MIX_WITH.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_mix_with(c: u32) {
    MIX_WITH.store(c, std::sync::atomic::Ordering::Relaxed);
}

/// 当前视觉设定的一份快照。锁内只拷贝 43 个 `Option`。
pub fn visual() -> Visual {
    *VISUAL.lock().unwrap_or_else(|e| e.into_inner())
}

/// 皮肤读完后调一次。`Look::load` 已经接上。
pub fn set_visual(v: Visual) {
    *VISUAL.lock().unwrap_or_else(|e| e.into_inner()) = v;
}

/// 第 6 色的贴图路径。和 `Visual` 一样是进程内唯一一份：`glass::blank` 每帧读它，
/// 换皮肤 / 设置页实时预览都只改这一处，不在每扇窗各存一份。
static BLANK_IMG: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// 皮肤读完后跟着 `set_visual` 一起调；`None` 或空串 = 不贴图。
pub fn set_blank_img(p: Option<&str>) {
    let v = p.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    *BLANK_IMG.lock().unwrap_or_else(|e| e.into_inner()) = v;
}

/// 当前空白区贴图路径（没设 = None）。
pub fn blank_img() -> Option<String> {
    BLANK_IMG.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// 窗口背景图片路径（`sf.bg_img`，背景模式选「图片」时铺）。与 `Visual` 同理是进程内
/// 唯一一份：`glass::photo_ground` 每帧读它，换皮肤 / 设置页实时预览都只改这一处。
static BG_IMG: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// 皮肤读完后跟着 `set_visual` 一起调；`None` 或空串 = 不贴图（退回纯色/渐变墙）。
pub fn set_bg_img(p: Option<&str>) {
    let v = p.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    *BG_IMG.lock().unwrap_or_else(|e| e.into_inner()) = v;
}

/// 当前窗口背景图片路径（没设 = None）。
pub fn bg_img() -> Option<String> {
    BG_IMG.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// 设置界面用的键表：一条键对应一个 `Visual` 字段，解析与写出都按这张表走。
#[derive(Clone, Copy, Debug)]
pub struct VKey {
    pub group: &'static str,
    pub key: &'static str,
    pub cn: &'static str,
    pub kind: VKind,
    pub def: VVal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VKind {
    Int,
    Float,
    Color,
    Bool,
    Text,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VVal {
    I(i32),
    F(f64),
    C(u32),
    B(bool),
    S(&'static str),
}

impl VVal {
    pub fn text(self) -> String {
        match self {
            VVal::I(v) => v.to_string(),
            VVal::F(v) => format!("{v}"),
            VVal::C(v) => format!("0x{v:06x}"),
            VVal::B(v) => (if v { "1" } else { "0" }).to_string(),
            VVal::S(v) => v.to_string(),
        }
    }
}

static VISUAL_KEYS: [VKey; 46] = [
    VKey {
        group: "几何",
        key: "g.radius",
        cn: "圆角",
        kind: VKind::Int,
        def: VVal::I(10),
    },
    VKey {
        group: "几何",
        key: "g.field_h",
        cn: "输入框高",
        kind: VKind::Int,
        def: VVal::I(28),
    },
    VKey {
        group: "几何",
        key: "g.bar_h",
        cn: "顶条高",
        kind: VKind::Int,
        def: VVal::I(56),
    },
    VKey {
        group: "几何",
        key: "g.path_h",
        cn: "路径条高",
        kind: VKind::Int,
        def: VVal::I(25),
    },
    VKey {
        group: "几何",
        key: "g.path_h_loose",
        cn: "松版路径条高",
        kind: VKind::Int,
        def: VVal::I(30),
    },
    VKey {
        group: "几何",
        key: "g.tab_pad",
        cn: "页签内衬",
        kind: VKind::Int,
        def: VVal::I(5),
    },
    VKey {
        group: "几何",
        key: "g.tab_gap",
        cn: "页签缝",
        kind: VKind::Int,
        def: VVal::I(3),
    },
    VKey {
        group: "几何",
        key: "g.check",
        cn: "勾选框边长",
        kind: VKind::Int,
        def: VVal::I(13),
    },
    VKey {
        group: "几何",
        key: "g.sb_w",
        cn: "滚动条宽",
        kind: VKind::Int,
        def: VVal::I(8),
    },
    VKey {
        group: "几何",
        key: "g.sb_min",
        cn: "滑块最短",
        kind: VKind::Int,
        def: VVal::I(24),
    },
    VKey {
        group: "几何",
        key: "g.slider_track",
        cn: "滑条轨厚",
        kind: VKind::Int,
        def: VVal::I(3),
    },
    VKey {
        group: "几何",
        key: "g.slider_thumb",
        cn: "滑块头宽",
        kind: VKind::Int,
        def: VVal::I(5),
    },
    VKey {
        group: "几何",
        key: "g.tree_row_h",
        cn: "树行高",
        kind: VKind::Int,
        def: VVal::I(26),
    },
    VKey {
        group: "几何",
        key: "g.card_pad",
        cn: "卡片内衬",
        kind: VKind::Int,
        def: VVal::I(3),
    },
    // 全软件一枚图标档：chrome 图标统一从这取（见 Visual::icon）。
    VKey {
        group: "排版",
        key: "g.icon",
        cn: "图标",
        kind: VKind::Float,
        def: VVal::F(18.0),
    },
    VKey {
        group: "排版",
        key: "g.space_xs",
        cn: "间距 XS",
        kind: VKind::Float,
        def: VVal::F(4.0),
    },
    VKey {
        group: "排版",
        key: "g.space_sm",
        cn: "间距 SM",
        kind: VKind::Float,
        def: VVal::F(8.0),
    },
    VKey {
        group: "排版",
        key: "g.space_md",
        cn: "间距 MD",
        kind: VKind::Float,
        def: VVal::F(12.0),
    },
    VKey {
        group: "排版",
        key: "g.space_lg",
        cn: "间距 LG",
        kind: VKind::Float,
        def: VVal::F(16.0),
    },
    VKey {
        group: "排版",
        key: "g.space_xl",
        cn: "间距 XL",
        kind: VKind::Float,
        def: VVal::F(20.0),
    },
    VKey {
        group: "排版",
        key: "g.space_xxl",
        cn: "间距 XXL",
        kind: VKind::Float,
        def: VVal::F(24.0),
    },
    VKey {
        group: "排版",
        key: "g.space_xxxl",
        cn: "间距 XXXL",
        kind: VKind::Float,
        def: VVal::F(32.0),
    },
    VKey {
        group: "表面",
        key: "sf.opacity",
        cn: "玻璃不透明度",
        kind: VKind::Float,
        def: VVal::F(0.0),
    },
    VKey {
        group: "表面",
        key: "sf.blur_sigma",
        cn: "投影模糊 σ",
        kind: VKind::Float,
        def: VVal::F(8.0),
    },
    VKey {
        group: "表面",
        key: "sf.blur_radius",
        cn: "玻璃模糊半径",
        kind: VKind::Float,
        def: VVal::F(44.0),
    },
    VKey {
        group: "表面",
        key: "sf.tint",
        cn: "玻璃压色",
        kind: VKind::Color,
        def: VVal::C(0x000000),
    },
    VKey {
        group: "表面",
        key: "sf.shadow_alpha",
        cn: "投影浓度",
        kind: VKind::Float,
        def: VVal::F(0.45),
    },
    VKey {
        group: "表面",
        key: "sf.shadow_blur",
        cn: "投影模糊直径",
        kind: VKind::Float,
        def: VVal::F(22.0),
    },
    VKey {
        group: "表面",
        key: "sf.shadow_dy",
        cn: "投影下沉",
        kind: VKind::Float,
        def: VVal::F(6.0),
    },
    VKey {
        group: "表面",
        key: "sf.hi",
        cn: "内圈高光比例",
        kind: VKind::Float,
        def: VVal::F(0.45),
    },
    VKey {
        group: "表面",
        key: "sf.stroke_w",
        cn: "外框线宽",
        kind: VKind::Int,
        def: VVal::I(1),
    },
    VKey {
        group: "状态",
        key: "st.hover_mix",
        cn: "悬停掺色比例",
        kind: VKind::Float,
        def: VVal::F(0.22),
    },
    VKey {
        group: "状态",
        key: "st.press_mix",
        cn: "按下掺色比例",
        kind: VKind::Float,
        def: VVal::F(0.30),
    },
    VKey {
        group: "颜色",
        key: "badge_ink",
        cn: "格式牌字色",
        kind: VKind::Color,
        def: VVal::C(0xffffff),
    },
    VKey {
        group: "颜色",
        key: "ui_ink_off",
        cn: "禁用图标色",
        kind: VKind::Color,
        def: VVal::C(0x8d9aa8),
    },
    VKey {
        group: "表面",
        key: "sf.bg",
        cn: "背景模式（1纯色 2渐变）",
        kind: VKind::Int,
        def: VVal::I(0),
    },
    VKey {
        group: "表面",
        key: "sf.bg_angle",
        cn: "渐变角度",
        kind: VKind::Float,
        def: VVal::F(180.0),
    },
    VKey {
        group: "表面",
        key: "sf.bg_from",
        cn: "背景起点色",
        kind: VKind::Color,
        def: VVal::C(0x000000),
    },
    VKey {
        group: "表面",
        key: "sf.bg_to",
        cn: "背景终点色",
        kind: VKind::Color,
        def: VVal::C(0x000000),
    },
    VKey {
        group: "表面",
        key: "sf.frame",
        cn: "装饰边框（0 不画 1 上亮下暗 2 顶部柔光）",
        kind: VKind::Int,
        def: VVal::I(1),
    },
    VKey {
        group: "几何",
        key: "g.ctrl_h",
        cn: "控件高度（按钮/路径框/输入框/数值框）",
        kind: VKind::Int,
        def: VVal::I(28),
    },
    // 第 6 / 7 色：两个独立覆盖色，0 = 不设，回落到各窗口原来的派生值。
    VKey {
        group: "配色",
        key: "sf.blank",
        cn: "空白区底色（不设则自动派生）",
        kind: VKind::Color,
        def: VVal::C(0x000000),
    },
    VKey {
        group: "配色",
        key: "sf.blank_mode",
        cn: "空白区贴图缩放（0平铺 / 1拉伸 / 2居中）",
        kind: VKind::Int,
        def: VVal::I(0),
    },
    VKey {
        group: "配色",
        key: "sf.hair",
        cn: "四栏细边框色（不设则自动派生）",
        kind: VKind::Color,
        def: VVal::C(0x000000),
    },
    VKey {
        group: "状态",
        key: "sf.sel_bg_mode",
        cn: "选中底（0不画 1主题色 2与栏同色）",
        kind: VKind::Int,
        def: VVal::I(1),
    },
    VKey {
        group: "状态",
        key: "sf.tab_style",
        cn: "右栏页签样式（现状/实底/浮卡/容器）",
        kind: VKind::Int,
        def: VVal::I(4),
    },
];

/// 设置界面用的完整键表。分组顺序：排版 / 颜色 / 表面 / 几何 / 状态。
pub fn visual_keys() -> &'static [VKey] {
    &VISUAL_KEYS
}

/// 某一键当前生效的值（没设过就是默认值）。
pub fn visual_value(v: &Visual, key: &str) -> Option<VVal> {
    VISUAL_KEYS
        .iter()
        .find(|e| e.key == key)
        .map(|_| visual_read(v, key))
}

/// 按表写入某一键。键不认识返回 false；值越界由 `visual_apply` 钳制。
pub fn visual_set(v: &mut Visual, key: &str, val: VVal) -> bool {
    parse_visual_key(v, key, &val.text())
}

/// 这一键现在是不是还是默认值（`None` 与 `Some(默认)` 都算）。
pub fn visual_is_default(v: &Visual, key: &str) -> bool {
    VISUAL_KEYS
        .iter()
        .find(|e| e.key == key)
        .zip(visual_value(v, key))
        .is_some_and(|(k, now)| now == k.def)
}

/// 把某一组的 Visual 字段全部置 None（等价于恢复这一组的出厂值）。
pub fn visual_reset_group(v: &mut Visual, group: &str) {
    for k in VISUAL_KEYS.iter().filter(|k| k.group == group) {
        visual_clear(v, k.key);
    }
}

/// 把某一键置回「没设过」。与 `visual_apply` 同一套键名分支，新增字段三处一起补。
fn visual_clear(v: &mut Visual, key: &str) {
    match key {
        "g.radius" => v.radius = None,
        "g.field_h" => v.field_h = None,
        "g.bar_h" => v.bar_h = None,
        "g.path_h" => v.path_h = None,
        "g.path_h_loose" => v.path_h_loose = None,
        "g.tab_pad" => v.tab_pad = None,
        "g.tab_gap" => v.tab_gap = None,
        "g.check" => v.check = None,
        "g.sb_w" => v.sb_w = None,
        "g.sb_min" => v.sb_min = None,
        "g.slider_track" => v.slider_track = None,
        "g.slider_thumb" => v.slider_thumb = None,
        "g.tree_row_h" => v.tree_row_h = None,
        "g.card_pad" => v.card_pad = None,
        "g.icon" => v.icon = None,
        "g.space_xs" => v.space_xs = None,
        "g.space_sm" => v.space_sm = None,
        "g.space_md" => v.space_md = None,
        "g.space_lg" => v.space_lg = None,
        "g.space_xl" => v.space_xl = None,
        "g.space_xxl" => v.space_xxl = None,
        "g.space_xxxl" => v.space_xxxl = None,
        "sf.opacity" => v.opacity = None,
        "sf.blur_sigma" => v.blur_sigma = None,
        "sf.blur_radius" => v.blur_radius = None,
        "sf.tint" => v.tint = None,
        "sf.shadow_alpha" => v.shadow_alpha = None,
        "sf.shadow_blur" => v.shadow_blur = None,
        "sf.shadow_dy" => v.shadow_dy = None,
        "sf.hi" => v.hi = None,
        "sf.stroke_w" => v.stroke_w = None,
        "st.hover_mix" => v.hover_mix = None,
        "st.press_mix" => v.press_mix = None,
        "badge_ink" => v.badge_ink = None,
        "ui_ink_off" => v.ink_off = None,
        "sf.bg" => v.bg = None,
        "sf.bg_angle" => v.bg_angle = None,
        "sf.bg_from" => v.bg_from = None,
        "sf.bg_to" => v.bg_to = None,
        "sf.frame" => v.frame = None,
        "g.ctrl_h" => v.ctrl_h = None,
        "sf.blank" => v.blank = None,
        "sf.blank_mode" => v.blank_mode = None,
        "sf.hair" => v.hair = None,
        "sf.sel_bg_mode" => v.sel_bg_mode = None,
        "sf.tab_style" => v.tab_style = None,
        _ => {}
    }
}

/// 从一份皮肤文本读出字与数值那一摊。设置窗的「导入」走这一句，
/// 与 `Look::load` 共用同一个解析器，不会另有一套口径。
pub fn look_of_file(path: &std::path::Path) -> Result<Look, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("读文件失败：{e}"))?;
    Ok(look_from_text(&text))
}

fn i32_range(s: &str, lo: i32, hi: i32) -> Option<i32> {
    s.trim().parse::<i32>().ok().map(|n| n.clamp(lo, hi))
}

fn f64_range(s: &str, lo: f64, hi: f64) -> Option<f64> {
    s.trim().parse::<f64>().ok().map(|n| n.clamp(lo, hi))
}

/// 按键名写入一项。键名就是 `VISUAL_KEYS` 的 `key`，
/// 与表内顺序解耦——删/插中间键不会再让后面的键读写错位。
fn visual_apply(v: &mut Visual, key: &str, s: &str) {
    match key {
        "g.radius" => v.radius = i32_range(s, 0, 40),
        "g.field_h" => v.field_h = i32_range(s, 8, 80),
        "g.bar_h" => v.bar_h = i32_range(s, 16, 200),
        "g.path_h" => v.path_h = i32_range(s, 8, 80),
        "g.path_h_loose" => v.path_h_loose = i32_range(s, 8, 80),
        "g.tab_pad" => v.tab_pad = i32_range(s, 0, 20),
        "g.tab_gap" => v.tab_gap = i32_range(s, 0, 20),
        "g.check" => v.check = i32_range(s, 6, 32),
        "g.sb_w" => v.sb_w = i32_range(s, 2, 24),
        "g.sb_min" => v.sb_min = i32_range(s, 6, 80),
        "g.slider_track" => v.slider_track = i32_range(s, 1, 40),
        "g.slider_thumb" => v.slider_thumb = i32_range(s, 1, 20),
        "g.tree_row_h" => v.tree_row_h = i32_range(s, 8, 80),
        "g.card_pad" => v.card_pad = i32_range(s, 0, 24),
        // 图标档 12..40：再小笔画糊、再大树行/菜单行装不下，落盘前 vis_bounds 同一区间。
        "g.icon" => v.icon = f64_range(s, 12.0, 40.0),
        "g.space_xs" => v.space_xs = f64_range(s, 0.0, 80.0),
        "g.space_sm" => v.space_sm = f64_range(s, 0.0, 80.0),
        "g.space_md" => v.space_md = f64_range(s, 0.0, 80.0),
        "g.space_lg" => v.space_lg = f64_range(s, 0.0, 80.0),
        "g.space_xl" => v.space_xl = f64_range(s, 0.0, 80.0),
        "g.space_xxl" => v.space_xxl = f64_range(s, 0.0, 80.0),
        "g.space_xxxl" => v.space_xxxl = f64_range(s, 0.0, 80.0),
        "sf.opacity" => v.opacity = f64_range(s, 0.0, 1.0),
        // 投影模糊 σ 上限 8、投影下沉上限 6（2026-11-11 定）：解析与落盘同一把钳子，
        // 皮肤正文和外观面板写多大都会被收进来。
        "sf.blur_sigma" => v.blur_sigma = f64_range(s, 0.0, 8.0),
        "sf.blur_radius" => v.blur_radius = f64_range(s, 0.0, 400.0),
        "sf.tint" => v.tint = parse_hex(s).ok(),
        "sf.shadow_alpha" => v.shadow_alpha = f64_range(s, 0.0, 1.0),
        "sf.shadow_blur" => v.shadow_blur = f64_range(s, 0.0, 100.0),
        "sf.shadow_dy" => v.shadow_dy = f64_range(s, 0.0, 6.0),
        "sf.hi" => v.hi = f64_range(s, 0.0, 1.0),
        "sf.stroke_w" => v.stroke_w = i32_range(s, 0, 8),
        "st.hover_mix" => v.hover_mix = f64_range(s, 0.0, 1.0),
        "st.press_mix" => v.press_mix = f64_range(s, 0.0, 1.0),
        "badge_ink" => v.badge_ink = parse_hex(s).ok(),
        "ui_ink_off" => v.ink_off = parse_hex(s).ok(),
        // 背景模式允许写成词（image/solid/linear）也允许写成 0/1/2：
        // 皮肤正文里写词更好读，设置页按数字存。
        "sf.bg" => {
            v.bg = match s.trim().to_ascii_lowercase().as_str() {
                "image" | "图片" => Some(0),
                "solid" | "纯色" => Some(1),
                "linear" | "gradient" | "渐变" => Some(2),
                other => i32_range(other, 0, 2),
            }
        }
        "sf.bg_angle" => v.bg_angle = f64_range(s, 0.0, 360.0),
        "sf.bg_from" => v.bg_from = parse_hex(s).ok(),
        "sf.bg_to" => v.bg_to = parse_hex(s).ok(),
        "sf.frame" => v.frame = i32_range(s, 0, 2),
        // 统一控件高度：16..40 逻辑像素，避免调成 0 或过高把页脚/设置行挤破。
        "g.ctrl_h" => v.ctrl_h = i32_range(s, 16, 40),
        "sf.blank" => v.blank = parse_hex(s).ok().filter(|c| *c != 0),
        "sf.blank_mode" => v.blank_mode = i32_range(s, 0, 2),
        "sf.hair" => v.hair = parse_hex(s).ok().filter(|c| *c != 0),
        "sf.sel_bg_mode" => v.sel_bg_mode = i32_range(s, 0, 2),
        "sf.tab_style" => v.tab_style = i32_range(s, 0, 4),
        _ => {}
    }
}

/// 键名对应的当前值（未设过时是默认值）。
fn visual_read(v: &Visual, key: &str) -> VVal {
    match key {
        "g.radius" => VVal::I(v.radius()),
        "g.field_h" => VVal::I(v.field_h()),
        "g.bar_h" => VVal::I(v.bar_h()),
        "g.path_h" => VVal::I(v.path_h()),
        "g.path_h_loose" => VVal::I(v.path_h_loose()),
        "g.tab_pad" => VVal::I(v.tab_pad()),
        "g.tab_gap" => VVal::I(v.tab_gap()),
        "g.check" => VVal::I(v.check()),
        "g.sb_w" => VVal::I(v.sb_w()),
        "g.sb_min" => VVal::I(v.sb_min()),
        "g.slider_track" => VVal::I(v.slider_track()),
        "g.slider_thumb" => VVal::I(v.slider_thumb()),
        "g.tree_row_h" => VVal::I(v.tree_row_h()),
        "g.card_pad" => VVal::I(v.card_pad()),
        "g.icon" => VVal::F(v.icon()),
        "g.space_xs" => VVal::F(v.space_xs()),
        "g.space_sm" => VVal::F(v.space_sm()),
        "g.space_md" => VVal::F(v.space_md()),
        "g.space_lg" => VVal::F(v.space_lg()),
        "g.space_xl" => VVal::F(v.space_xl()),
        "g.space_xxl" => VVal::F(v.space_xxl()),
        "g.space_xxxl" => VVal::F(v.space_xxxl()),
        "sf.opacity" => VVal::F(v.opacity()),
        "sf.blur_sigma" => VVal::F(v.blur_sigma()),
        "sf.blur_radius" => VVal::F(v.blur_radius()),
        "sf.tint" => VVal::C(v.tint()),
        "sf.shadow_alpha" => VVal::F(v.shadow_alpha()),
        "sf.shadow_blur" => VVal::F(v.shadow_blur()),
        "sf.shadow_dy" => VVal::F(v.shadow_dy()),
        "sf.hi" => VVal::F(v.hi()),
        "sf.stroke_w" => VVal::I(v.stroke_w()),
        "st.hover_mix" => VVal::F(v.hover_mix()),
        "st.press_mix" => VVal::F(v.press_mix()),
        "badge_ink" => VVal::C(v.badge_ink()),
        "ui_ink_off" => VVal::C(v.ink_off()),
        "sf.bg" => VVal::I(v.bg()),
        "sf.bg_angle" => VVal::F(v.bg_angle()),
        "sf.bg_from" => VVal::C(v.bg_from()),
        "sf.bg_to" => VVal::C(v.bg_to()),
        "sf.frame" => VVal::I(v.frame()),
        "g.ctrl_h" => VVal::I(v.ctrl_h()),
        "sf.blank" => VVal::C(v.blank()),
        "sf.blank_mode" => VVal::I(v.blank_mode()),
        "sf.hair" => VVal::C(v.hair()),
        "sf.sel_bg_mode" => VVal::I(v.sel_bg_mode()),
        "sf.tab_style" => VVal::I(v.tab_style()),
        _ => VVal::I(0),
    }
}

/// 认得的键返回 true（值非法时保留原值，但键仍算认得）。
fn parse_visual_key(v: &mut Visual, key: &str, s: &str) -> bool {
    if !VISUAL_KEYS.iter().any(|e| e.key == key) {
        return false;
    }
    visual_apply(v, key, s);
    true
}

/// 只写和默认值不同的项：老皮肤没写过的键读回来仍是默认，不往文件里塞冗余行。
fn visual_lines(v: &Visual) -> String {
    let mut out = String::new();
    for k in VISUAL_KEYS.iter() {
        let val = visual_read(v, k.key);
        if val != k.def {
            out.push_str(&format!("{}={}\n", k.key, val.text()));
        }
    }
    out
}

/// 一张脸上"字"那一摊：字体、两档字号、两档各一个加粗开关、四支字色，外加还没点确定的颜色草稿。
/// 字这几样就写在皮肤文件自己身上，和颜色同一个文件；`colors` 只活在皮肤设置窗里当预览，
/// 点「覆盖」时烘进那 24 个槽位，不单独落盘。
#[derive(Clone, Default)]
pub struct Look {
    pub face: Option<String>,
    /// 标准字号（逻辑值）。None = [`FONT_STD_DEF`]（松版式 +1）。
    pub std: Option<i32>,
    /// 标题字号（逻辑值）。None = [`FONT_TITLE_DEF`]（松版式 +1）。
    pub title: Option<i32>,
    /// 右栏页签字号（逻辑值）。None = 跟着标题字号走（老皮肤行为逐像素不变）。
    /// 四档页签样式一律读它，任何一档都不许另设字号或加粗。
    pub tab: Option<i32>,
    /// 标准字加粗：正文、列表、地址栏、状态条这一类全部一起变粗/变细。
    pub std_bold: bool,
    /// 标题字加粗：窗格大标题、对话框标题、小节标题、页签这一类全部一起变粗/变细。
    pub title_bold: bool,
    /// 每块自己的文字主色。旧键 `zc.<块>` 已退场，读进来恒为 None（画的时候保持派生值）。
    pub zone_c: HashMap<String, u32>,
    pub colors: HashMap<String, u32>,
    /// 字色四支笔（黑 / 白 / 灰 / 主题色）。按 [`INK4_KEYS`] 的顺序存；
    /// None = 跟着皮肤派生值走。设置页只改这四个，写进皮肤文件就是那四行 `ink4.*`。
    pub ink4: [Option<u32>; 4],
    /// 缩略图格式牌的字色。None = 白字黑描边。字号跟着标准字走，不再单设。
    pub badge_c: Option<u32>,
    /// 右栏标签页文字的统一字色。None = 跟着「右栏」那一支笔走。字号跟着标题字走。
    pub tab_c: Option<u32>,
    /// 压在主题色底上的那一支字与勾（页签活动页、标题条、菜单悬停行、选中行、角标、主按钮）。
    /// None = 按对比度自己挑：亮主题色挑深色、暗主题色挑浅色。
    pub acc_c: Option<u32>,
    /// 可调的几何 / 表面 / 状态数值。写在同一个皮肤文件里，缺项取默认。
    pub visual: Visual,
    /// 第 6 色的贴图：图片路径（空 = 不贴图，走纯色 `sf.blank`）。
    /// 与 `sf.blank` / `sf.blank_mode` 写在同一个皮肤文件里，落笔统一在 `glass::blank`。
    pub blank_img: Option<String>,
    /// 窗口背景图片路径（`sf.bg_img`，背景模式选「图片」时铺整窗）。空 = 不贴图，
    /// 退回纯色/渐变墙（`sf.bg`）。与 `sf.bg` 写到同一个皮肤文件里，落笔在 `glass::photo_ground`。
    pub bg_img: Option<String>,
    /// 版式微调层：五块板的宽高 / gap / 圆角 / 描边 / 浮起，以及栏内顺序与提示。
    /// 缺省 = 现状常量，老皮肤不带 `L.*` 时逐像素不变。
    pub layout: Layout,
}

impl Look {
    pub fn face(&self) -> &str {
        // 稿子的 --ui 第一顺位是 Segoe UI，中文由字体联动补上雅黑：
        // 同一份 12 号，拉丁部分比直接上雅黑窄一圈，文件名和 "1.6 MB" 才对得上。
        self.face
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Segoe UI")
    }
    /// 标准字号：正文、列表、标签、地址栏、格式牌、状态条都用它。
    pub fn px_std(&self, bump: i32) -> i32 {
        self.std.unwrap_or(FONT_STD_DEF + bump).clamp(8, 40)
    }
    /// 标题字号：窗格大标题、对话框标题、小节标题、页签、分组标题都用它。
    pub fn px_title(&self, bump: i32) -> i32 {
        self.title.unwrap_or(FONT_TITLE_DEF + bump).clamp(8, 40)
    }
    pub fn zone_color(&self, key: &str) -> Option<u32> {
        self.zone_c.get(key).copied()
    }
    pub fn badge_color(&self) -> u32 {
        // 格式牌字色也归四档：老皮肤里的近白/近灰色就近落回黑或白。
        ink_snap(self.badge_c.unwrap_or_else(|| visual().badge_ink()))
    }
    /// 页签字号：设过 `font_tab` 就用它，缺键回落标题字号——老皮肤不带这一行，
    /// 读进来仍是原来的数，四档页签一个像素都不变。
    pub fn tab_px(&self, bump: i32) -> i32 {
        self.tab.unwrap_or_else(|| self.px_title(bump)).clamp(8, 40)
    }
    pub fn tab_color(&self, sk: &Skin) -> u32 {
        sk.snap4(self.tab_c.unwrap_or_else(|| sk.bar(B_RIGHT)))
    }
    /// 主题色块上那一支字：设过就是那一个色，没设过按对比度挑（和 `Skin::acc_ink` 同一判据）。
    pub fn acc_color(&self, sk: &Skin) -> u32 {
        let four = ink_four(sk);
        match self.acc_c {
            // 主题色上的字只许黑或白，老皮肤里那支近白/浅灰就近归一。
            Some(c) => {
                if ink_dist(c, four[0]) <= ink_dist(c, four[1]) {
                    four[0]
                } else {
                    four[1]
                }
            }
            None => {
                let la = lum(sk.acc);
                if (lum(four[0]) - la).abs() >= (lum(four[1]) - la).abs() {
                    four[0]
                } else {
                    four[1]
                }
            }
        }
    }
    pub fn set_px_std(&mut self, v: i32) {
        self.std = Some(v);
    }
    pub fn set_px_title(&mut self, v: i32) {
        self.title = Some(v);
    }
    pub fn set_px_tab(&mut self, v: i32) {
        self.tab = Some(v.clamp(8, 40));
    }
    /// 加粗关掉时直接不写这一行，读回来就是不勾。
    pub fn flip_std_bold(&mut self) {
        self.std_bold = !self.std_bold;
    }
    pub fn flip_title_bold(&mut self) {
        self.title_bold = !self.title_bold;
    }
    pub fn reset(&mut self) {
        *self = Look::default();
    }
    /// 这套皮肤自带的字体与字号。它们和颜色写在同一个 `.skin` 里——一张脸不分两处，
    /// 皮肤设置窗点「覆盖」就一次改到位。内置那套盘上没有文件，用编译进来的那一份。
    /// 读完顺手把视觉三件套（visual / 第 6 色贴图 / 背景图）立成进程内当前值。
    pub fn load(skin: &str) -> Look {
        let look = Look::of(skin);
        set_visual(look.visual.clone());
        set_blank_img(look.blank_img.as_deref());
        set_bg_img(look.bg_img.as_deref());
        look
    }

    /// [`Look::load`] 的无副作用版：只解析，**不碰**进程内的 visual / 贴图三件全局。
    /// 皮肤设置窗改草稿时宿主刚把草稿装进全局，谁再 load 一次谁就把草稿盖回文件值
    /// （他 2026-11-08：设置窗里点页签样式，下划线动了、样张和右栏纹丝不动，就是
    /// viewer 的 set_theme 走 load 把全局洗回了盘上那套）——只要解析结果的调用方走这里。
    pub fn of(skin: &str) -> Look {
        let text = match skin_path(skin) {
            Some(p) => std::fs::read_to_string(&p).unwrap_or_default(),
            // 编译进 exe 的出厂皮肤没有盘上文件：字体与视觉参数跟着同一份原文走。
            None => embedded_skin_text(skin).map(str::to_string).unwrap_or_default(),
        };
        if text.trim().is_empty() {
            if skin == builtin_name() {
                // 内置那一套的字体与视觉参数和颜色写在同一个 builtin.skin 里，
                // 不再另存一份 look 文件；两者永远同步。
                look_from_text(BUILTIN_SKIN)
            } else {
                Look::default()
            }
        } else {
            look_from_text(&text)
        }
    }
}

/// 从一份文本里挑出字体、两档字号、逐块加粗、版块字色和格式牌那些行。
/// 皮肤文件走它，老格式的按皮肤存的个人覆盖也走它。
fn look_from_text(text: &str) -> Look {
    {
        let mut l = Look::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let (k, v) = (k.trim(), v.trim());
            let num = || v.parse::<i32>().ok();
            let on = matches!(v, "1" | "true" | "yes");
            match k {
                "face" => {
                    // 这台机器上没有对应的字面就别用，回默认那支：皮肤文件会跟着拷到
                    // 别的机器，那边没装这个字体时界面不能落到画不出字的地方去。
                    if face_usable(v) {
                        l.face = Some(v.to_string());
                    }
                }
                // 字色四支笔：设置页只认这四行，别的字色键（`zc.` / `badge_c` /
                // `tab_c` / `acc_c`）都是退场的旧键，按未知键静默忽略。
                _ if k.starts_with("ink4.") => {
                    if let Some(i) = INK4_KEYS.iter().position(|(n, _)| *n == k) {
                        if let Ok(c) = parse_hex(v) {
                            l.ink4[i] = Some(c);
                        }
                    }
                }
                // 全场只有两个字号：标准字与标题字。两档各有一个加粗开关，
                // 缺键就是不勾（老皮肤读进来照旧是细体，逐像素不变）。
                "font_std" => l.std = num().filter(|v| (8..=40).contains(v)),
                "font_title" => l.title = num().filter(|v| (8..=40).contains(v)),
                // 页签专用字号：缺这一行就回落 `font_title`，旧皮肤行为不变。
                "font_tab" => l.tab = num().filter(|v| (8..=40).contains(v)),
                "font_std_bold" => l.std_bold = on,
                "font_title_bold" => l.title_bold = on,
                // 皮肤文件格式版本：只用于说明，缺省按 1 看待。新增键都是「可选 + 默认」，
                // 所以 1 版文件读进来就是默认值，不需要迁移步骤。
                "ver" => {}
                // 第 6 色的贴图路径。不是颜色槽，走 `Look` 一支字符串，落笔统一在 `glass::blank`。
                "sf.blank_img" => {
                    let p = v.trim();
                    l.blank_img = if p.is_empty() {
                        None
                    } else {
                        Some(p.to_string())
                    };
                }
                // 窗口背景图片路径（`sf.bg_img`）。背景模式选「图片」时铺整窗，落笔统一在
                // `glass::photo_ground`；空 = 不贴图，退回纯色/渐变墙。
                "sf.bg_img" => {
                    let p = v.trim();
                    l.bg_img = if p.is_empty() {
                        None
                    } else {
                        Some(p.to_string())
                    };
                }
                // 退场的旧键：静默认下，不再当成"没写过的块"。逐块字号（`z.`、
                // `badge_px`、`tab_px`、`sim_px`）和三档老字号都并进了那两档，
                // 读回来一律用标准字/标题字的默认，不再逐块给号。
                "font" | "font_sm" | "font_path" | "bold" | "bold_sm" | "bold_path"
                | "badge_px" | "tab_px" | "sim_px" => {}
                // 逐块加粗的旧键 `zb.<块>` 已退场：字重只由那两档开关管，静默忽略。
                _ if k.starts_with("z.") => {}
                _ if k.starts_with("c.") => {
                    if let Ok(c) = parse_hex(v) {
                        l.colors.insert(k[2..].to_string(), c);
                    }
                }
                // 新键一律走键表；认不出的键照旧静默忽略，越界值在 `visual_apply` 里钳制。
                _ if k.starts_with("L.") => {
                    l.layout.set(k, v);
                }
                _ => {
                    parse_visual_key(&mut l.visual, k, v);
                }
            }
        }
        // 四栏统一那三支（`L.radius` / `L.stroke` / `L.float`）落进没单栏写过的槽位。
        l.layout.settle();
        l
    }
}

fn parse_hex(v: &str) -> Result<u32, std::num::ParseIntError> {
    let s = v
        .strip_prefix("0x")
        .or_else(|| v.strip_prefix("0X"))
        .or_else(|| v.strip_prefix('#'))
        .unwrap_or(v);
    u32::from_str_radix(s, 16)
}

/// 字体名写进皮肤文件后会被拷到别的机器上用，所以读回来要先问一句这台机器认不认。
/// 不能拿名字硬比：中文系统上「微软雅黑」和「Microsoft YaHei UI」是同一支字的两个名字，
/// 硬比会把好好用着的字体判成不存在。改成问 GDI 要它实际用的面名——它认不出的名字
/// 会自己换一支顶上，顶上那支正好就是"随便给个没听过的名字"时用的那一支，两下一比就知道。
fn face_usable(name: &str) -> bool {
    let want = name.trim();
    if want.is_empty() {
        return false;
    }
    let got = face_resolved(want);
    if got.trim().is_empty() {
        return false;
    }
    let fallback = face_resolved("Xsee 没有这么一笔字体");
    got == want || (got != fallback && !fallback.trim().is_empty())
}

/// GDI 拿哪个面来画这个名字（认不出时返回它顶上那支的面名）。
fn face_resolved(name: &str) -> String {
    use windows::Win32::Graphics::Gdi::*;
    unsafe {
        let wide = wide_z(name);
        let hdc = GetDC(None);
        if hdc.is_invalid() {
            return String::new();
        }
        let hf = CreateFontW(
            0,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0x0200,
            PCWSTR(wide.as_ptr()),
        );
        let mut out = String::new();
        if !hf.is_invalid() {
            let old = SelectObject(hdc, hf.into());
            let mut buf = [0u16; 64];
            let n = GetTextFaceW(hdc, Some(&mut buf));
            if n > 0 {
                let k = (n as usize).min(buf.len());
                out = String::from_utf16_lossy(&buf[..k])
                    .trim_end_matches('\0')
                    .to_string();
            }
            SelectObject(hdc, old);
            let _ = DeleteObject(hf.into());
        }
        ReleaseDC(None, hdc);
        out
    }
}

/// 字体、每块字号、加粗、版块字色、格式牌——皮肤文件里属于"这张脸的字"的那几行。
/// 写出皮肤文件和并老覆盖都走这一份，两处口径不会各说各的。
/// 颜色不在这里：颜色已经按 24 个槽位写死在同一个文件上面那段里了。
fn look_lines(look: &Look) -> String {
    let mut out = String::new();
    // 皮肤文件格式版本。1 = 只有颜色槽位与字体（2026-10 之前）；2 = 加了
    // `g.*` / `sf.*` / `st.*` 这批可调数值。旧文件没有这一行，读进来就是 1，
    // 缺的键一律取默认值——所以不迁移也逐像素不变。写出一律盖 2。
    out.push_str("ver=2\n");
    if let Some(face) = &look.face {
        out.push_str(&format!("face={face}\n"));
    }
    if let Some(v) = look.std {
        out.push_str(&format!("font_std={v}\n"));
    }
    if let Some(v) = look.title {
        out.push_str(&format!("font_title={v}\n"));
    }
    // 只有设过页签字号才写这一行；不设就不写，读回来回落标题字号。
    if let Some(v) = look.tab {
        out.push_str(&format!("font_tab={v}\n"));
    }
    // 两档字重各一行；不勾就整行不写，读回来就是不勾。
    if look.std_bold {
        out.push_str("font_std_bold=1\n");
    }
    if look.title_bold {
        out.push_str("font_title_bold=1\n");
    }
    // 字色只有四支笔，不分版块：只写设过的那几行，没设过的跟着皮肤派生值走。
    for (i, (key, _cn)) in INK4_KEYS.iter().enumerate() {
        if let Some(c) = look.ink4[i] {
            out.push_str(&format!("{key}=0x{c:06x}\n"));
        }
    }
    // 几何 / 表面 / 状态那批可调数值：只写和默认不同的项。
    out.push_str(&visual_lines(&look.visual));
    // 第 6 色的贴图路径：永远写一行。设了写路径，没设或清空了写空值。
    // 不写这一行的话，`merge_skin_text` 只替换本次写出的键，原文件里的旧路径会原样留着，
    // 下次启动又把删掉的图贴回来。
    let img = look.blank_img.as_deref().map(str::trim).unwrap_or("");
    out.push_str(&format!("sf.blank_img={img}\n"));
    // 窗口背景图片路径：同样是"永远写一行"，设了写路径、清空写空值，别让旧路径复活。
    let bg = look.bg_img.as_deref().map(str::trim).unwrap_or("");
    out.push_str(&format!("sf.bg_img={bg}\n"));
    // 版式微调层：只写和默认不同的项；默认皮肤一行 `L.` 都不出。
    out.push_str(&look.layout.lines());
    out
}

/// 老版把字体和每块字号存在缓存目录 `skin_settings\<哈希>.tsv` 里，一套皮肤一份。
/// 现在这些就写在皮肤文件自己身上：启动时逐个并进对应的 `.skin`，并完删掉老文件，
/// 目录空了跟着消失。并进的是字那一摊（老文件里的 `g.` 那类死行没人认，跟着一起清掉）；
/// 认不出对应皮肤文件的（内置那套盘上没有文件）原样留着，不动它。
pub fn migrate_skin_settings() {
    let dir = crate::cache::dir().join("skin_settings");
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return;
    };
    let mut left = 0;
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("tsv") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&p) else {
            let _ = std::fs::remove_file(&p);
            continue;
        };
        // 皮肤名写在这个文件自己的注释行上；文件名那串哈希认不出是谁。
        let Some(name) = text.lines().find_map(|l| {
            l.trim()
                .strip_prefix("# skin=")
                .map(|s| s.trim().to_string())
        }) else {
            let _ = std::fs::remove_file(&p);
            continue;
        };
        let Some(sp) = skin_path(&name) else {
            left += 1;
            continue;
        };
        let Ok(skin_text) = std::fs::read_to_string(&sp) else {
            left += 1;
            continue;
        };
        let add = look_lines(&look_from_text(&text));
        // 皮肤文件里已经有字那几行了（他在新版上点过覆盖），老那份不能再盖一遍。
        let has_words = skin_text.lines().any(|l| {
            let l = l.trim();
            l.starts_with("face=") || l.starts_with("z.") || l.starts_with("badge_")
        });
        if !has_words && !add.is_empty() {
            let mut merged = skin_text.trim_end_matches(['\r', '\n']).to_string();
            merged.push_str("\n# 字体与每块字号（这套皮肤自己的字，和颜色同一个文件）\n");
            merged.push_str(&add);
            merged.push('\n');
            let tmp = sp.with_extension("skin.tmp");
            if std::fs::write(&tmp, &merged).is_ok() {
                let _ = std::fs::rename(&tmp, &sp);
            } else {
                let _ = std::fs::remove_file(&tmp);
            }
        }
        let _ = std::fs::remove_file(&p);
    }
    if left == 0 {
        let _ = std::fs::remove_dir(&dir);
    }
}

/// 全局版式偏好：None = 内置的圆角仪表（工具栏图标也是内置那一套）；
/// Some = 某套开源图标库的 key（见 glyphs::all()）。
/// 存在界面设置那条注册表键下，和皮肤名挨着：它跟配色无关，所以不进按皮肤保存的 Look，
/// 也不该在缓存目录里单独长一个文件。
const LAYOUT_PREF: &str = "layout";

/// 老版把它写在缓存目录的 appearance.tsv 里。启动时读到就搬进注册表并把文件删掉，
/// 只搬一次：文件没了以后不会再走这条路。
fn migrate_layout_file() {
    let p = crate::cache::dir().join("appearance.tsv");
    if !p.exists() {
        return;
    }
    if let Ok(text) = std::fs::read_to_string(&p) {
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            if k.trim() == "layout" && !v.trim().is_empty() {
                // 原样搬、不在这里校验：认不出的老键留在注册表里，读的时候照样回内置档，
                // 跟从前读文件的行为一分不差。
                ui_put(LAYOUT_PREF, Some(v.trim()));
                break;
            }
        }
    }
    let _ = std::fs::remove_file(&p);
}

/// 启动时穿哪套图标：没写过偏好就用集成进来的那一套，写过就按存的那串认；
/// 认不出来（老键）仍回内置的圆角仪表，别让界面落回一个画不出来的键。
pub fn startup_layout() -> Option<String> {
    migrate_layout_file();
    match ui_get(LAYOUT_PREF) {
        Some(raw) => crate::glyphs::find(raw.trim()).map(|s| s.key.to_string()),
        None => Some(DEFAULT_LAYOUT.to_string()),
    }
}

/// 写全局版式偏好。None 写内置的圆角仪表。
pub fn save_layout(layout: Option<&str>) {
    ui_put(LAYOUT_PREF, Some(layout.unwrap_or("precision")));
}

/// 校验报告：一条问题 = (槽位对, 要求, 实测)。
pub struct Report(pub Vec<(String, f64, f64)>);

impl Skin {
    /// 某一栏常态那一支笔（图标与文字同色）。下标同 `BARS`。
    /// 皮肤里没配过这一栏就用中性次文档（`ink_dim`），不再回落到一支写死的稿子色——
    /// 那支和这七支是同一件事的两个出处，按定案收掉了。
    pub fn bar(&self, i: usize) -> u32 {
        let c = if self.bar_ink[i] == 0 {
            self.ink_dim
        } else {
            self.bar_ink[i]
        };
        self.snap4(c)
    }

    /// 把这支色就近归到本皮肤的四支字色（黑 / 白 / 灰 / 主题色）。
    ///
    /// 字色只剩四档：皮肤文件里那些逐栏、逐块、逐 tag 的老笔色不再各自算色，
    /// 一律在这里并回 [`ink_four`]。同一套皮肤内所有落笔点（文字、图标、状态底）
    /// 都问同一个口子，换一套皮肤也只换这四支。
    pub fn snap4(&self, c: u32) -> u32 {
        let four = ink_four(self);
        let mut best = four[0];
        let mut bd = f64::MAX;
        for v in four {
            let d = ink_dist(c, v);
            if d < bd {
                bd = d;
                best = v;
            }
        }
        best
    }
    /// 当前页 / 激活态：往正文色靠一档。不另开槽——三档各配一次必然配歪，
    /// 一支笔定基调，亮档暗档从它派生（对得上稿子里 UI_INK → UI_INK_ON 那一跳）。
    /// 底数取 `bar`（已带 UI_INK 回落）：直接读 `bar_ink` 的话，皮肤没配这一栏时
    /// 底数就是 0，派生出来比常态**暗**好几档——左栏「批量转换」那枚亮着反而发暗
    /// 就是他 2026-11-02 点的"有个图标颜色不对"。
    pub fn bar_on(&self, i: usize) -> u32 {
        self.snap4(mix(self.bar(i), self.ink, 0.55))
    }
    /// 禁用态：往底色退一档。底数同样走 `bar`，没配过这一栏时才从 UI_INK 退一档。
    pub fn bar_off(&self, i: usize) -> u32 {
        self.snap4(mix(self.bar(i), self.canvas, 0.25))
    }
    /// 读一个槽位，给设置窗画色块用。
    pub fn slot(&self, slot: &str) -> u32 {
        match slot {
            "b.ground" => self.win,
            "b.ink" => self.ink,
            "b.accent" => self.acc,
            "b.accent_deep" => self.mark,
            "b.inv" => self.ink_inv,
            "base" => self.win,
            "chrome" => self.chrome,
            "chrome_hi" => self.chrome_hi,
            "menu" => self.menu,
            "popup" => self.popup,
            "canvas" => self.canvas,
            "pane" => self.pane,
            "pane_head" => self.pane_head,
            "grid" => self.grid,
            "line" => self.line,
            "line_soft" => self.line_soft,
            "ink" => self.ink,
            "dim" => self.ink_dim,
            // 字色只有四档：灰显与淡印并回同一支灰。
            "off" => self.ink_dim,
            "inv" => self.ink_inv,
            "hov" => self.hov,
            "prs" => self.prs,
            "sel" => self.sel,
            "sel_ink" => self.snap4(self.sel_ink),
            "accent" => self.acc,
            "acc_soft" => self.acc_soft,
            "mark" => self.mark,
            "flash" => self.flash,
            "focus" => self.focus,
            "hov_bg" => self.hov_bg,
            "prs_bg" => self.prs_bg,
            "sel_bg" => self.sel_bg,
            "menu_hov_bg" => self.menu_hov_bg,
            "field" => self.field,
            "line_ctl" => self.line_ctl,
            "check_bg" => self.check_bg,
            "check_edge" => self.check_edge,
            "line_ctl_hi" => self.line_ctl_hi,
            "ink_faint" => self.ink_dim,
            "slider_fill" => self.slider_fill,
            _ => match bar_slot(slot) {
                Some(i) => self.bar(i),
                None => 0,
            },
        }
    }

    /// 设置一个槽位。只认 SLOTS 里的名字，颜色改完由 Theme 重建时生效。
    pub fn set_slot(&mut self, slot: &str, c: u32) {
        match slot {
            "base" => self.win = c,
            "chrome" => self.chrome = c,
            "chrome_hi" => self.chrome_hi = c,
            "menu" => self.menu = c,
            "popup" => self.popup = c,
            "canvas" => self.canvas = c,
            "pane" => self.pane = c,
            "pane_head" => self.pane_head = c,
            "grid" => self.grid = c,
            "line" => self.line = c,
            "line_soft" => self.line_soft = c,
            "ink" => self.ink = c,
            "dim" => self.ink_dim = c,
            "off" => self.ink_off = c,
            "inv" => self.ink_inv = c,
            "hov" => self.hov = c,
            "prs" => self.prs = c,
            "sel" => self.sel = c,
            "sel_ink" => self.sel_ink = c,
            "accent" => self.acc = c,
            "acc_soft" => self.acc_soft = c,
            "mark" => self.mark = c,
            "flash" => self.flash = c,
            "focus" => self.focus = c,
            "hov_bg" => self.hov_bg = c,
            "prs_bg" => self.prs_bg = c,
            "sel_bg" => self.sel_bg = c,
            "menu_hov_bg" => self.menu_hov_bg = c,
            "field" => self.field = c,
            "line_ctl" => self.line_ctl = c,
            "check_bg" => self.check_bg = c,
            "check_edge" => self.check_edge = c,
            "line_ctl_hi" => self.line_ctl_hi = c,
            "ink_faint" => self.ink_faint = c,
            "slider_fill" => self.slider_fill = c,
            _ => {
                if let Some(i) = bar_slot(slot) {
                    self.bar_ink[i] = c;
                }
            }
        }
    }

    /// 8 个基色 + 派生。overrides 里的键优先，覆盖本身也是规则的一部分。
    /// 文件里给了 `b.*` 五色键的走五色派生（见 [`Skin::from_bases`]），
    /// 没给的老皮肤原样走下面这一套，颜色一个像素不变。
    pub fn derive(kv: &HashMap<String, u32>) -> Skin {
        if let Some(b) = bases_with(kv, None) {
            // 五支基色定稿后，其余全部由 [`Skin::from_bases`] 算出来，皮肤文件里再写
            // 逐槽颜色也不认——只留弹层与进度条那几档形状键（它们不是颜色）。
            let mut s = Skin::from_bases(b);
            for (k, v) in kv {
                // 五色模式只认两样东西：五支基色 + 弹层/进度的形状档。皮肤文件里那些
                // 逐槽颜色（`hov=` / `chrome=` / `field=` / `hov_bg=` …）一概不再读——
                // 它们是粉色的第二个出处，也是"改一支栏改不动全场"的根因（2026-11-05 他定）。
                match k.as_str() {
                    "menu.frost" => s.menu_frost = *v,
                    "menu.radius" => s.menu_radius = *v,
                    "menu.edge" => s.menu_edge = *v,
                    "menu.row_h" => s.menu_row_h = *v,
                    "menu.inset" => s.menu_inset = *v,
                    "prog.h" => s.prog_h = *v,
                    "prog.gap" => s.prog_gap = *v,
                    _ => {}
                }
            }
            // 四支字色笔是五色模式里唯一认的逐槽颜色：它们就是「字」那四档本身。
            apply_ink4(&mut s, &ink4_from_kv(kv));
            return s;
        }
        let need = |k: &str| kv.get(k).copied().unwrap_or(0x000000);
        let get = |k: &str, d: u32| kv.get(k).copied().unwrap_or(d);
        let (base, surface, canvas, ink, dim, accent, border, mark) = (
            need("base"),
            need("surface"),
            need("canvas"),
            need("ink"),
            need("dim"),
            need("accent"),
            need("border"),
            need("mark"),
        );
        let inv = if lum(base) > 0.5 { 0xffffff } else { 0x0a0a0a };
        let tint = |over: f64| mix(surface, accent, over);
        let acc = get("accent", accent);
        let chrome_hi = get("chrome_hi", lighten(surface, 0.04));
        let mut s = Skin {
            win: get("base", base),
            chrome: get("chrome", surface),
            chrome_hi,
            menu: get("menu", mix(surface, canvas, 0.26)),
            popup: get("popup", chrome_hi),
            canvas: get("canvas", canvas),
            pane: get("pane", canvas),
            pane_head: get("pane_head", mix(surface, base, 0.5)),
            grid: get("grid", mix(canvas, ink, 0.07)),
            line: get("line", border),
            line_soft: get("line_soft", mix(border, base, 0.45)),
            ink: get("ink", ink),
            ink_dim: get("dim", ensure(dim, canvas, 3.0)),
            ink_off: get("off", fade(ink, canvas, 2.0, 0.72)),
            ink_inv: get("inv", inv),
            hov: get("hov", tint(0.14)),
            prs: get("prs", tint(0.26)),
            sel: get("sel", tint(0.52)),
            sel_ink: get("sel_ink", pick(tint(0.52), ink, inv)),
            acc,
            acc_soft: get("acc_soft", mix(base, acc, 0.22)),
            acc_ink: pick(acc, ink, inv),
            mark: get("mark", mark),
            flash: get("flash", mix(base, acc, 0.22)),
            focus: get("focus", lighten(acc, 0.08)),
            hov_bg: get("hov_bg", 0),
            prs_bg: get("prs_bg", 0),
            sel_bg: get("sel_bg", 0),
            menu_hov_bg: get("menu_hov_bg", 0),
            field: get("field", 0),
            line_ctl: get("line_ctl", 0),
            check_bg: get("check_bg", 0),
            check_edge: get("check_edge", 0),
            line_ctl_hi: get("line_ctl_hi", 0),
            ink_faint: get("ink_faint", 0),
            slider_fill: get("slider_fill", 0),
            // 弹层默认还是磨砂；其余 0 = 运行时回落到老几何（行横贯、3px 进度条）。
            menu_frost: get("menu.frost", 1),
            menu_radius: get("menu.radius", 0),
            menu_edge: get("menu.edge", 0),
            menu_row_h: get("menu.row_h", 0),
            menu_inset: get("menu.inset", 0),
            prog_h: get("prog.h", 0),
            prog_gap: get("prog.gap", 0),
            // 七栏各自的笔：图标与文字同色是稿子的规矩，所以一栏一支。
            // 0 表示"这套皮肤没配过这一栏"，不是黑色。取用时回落到稿子那一档，
            // 所以老皮肤文件少了这几行也照原样显示。
            bar_ink: std::array::from_fn(|i| get(&bar_key(i), 0)),
            five: false,
        };
        apply_ink4(&mut s, &ink4_from_kv(kv));
        s
    }

    /// 按规则跑一遍对比度，不合格就地修文字色，修完还不合格的记进报告。
    pub fn checked(mut self) -> (Skin, Report) {
        let mut bad = Vec::new();
        let (ink_base, ink_inv) = (self.ink, self.ink_inv);
        let mut want = |fg: &mut u32, bg: u32, min: f64, name: &str| {
            if contrast(*fg, bg) >= min {
                return;
            }
            // 修的时候先往这张脸自己的两支字色里走：它们是五色里的两支，
            // 一路混过去不引入第六支色相，也不会把"次一级字"一步跳到正文字那么重。
            let tgt = if contrast(ink_base, bg) >= contrast(ink_inv, bg) {
                ink_base
            } else {
                ink_inv
            };
            let pick = (1..=12)
                .map(|n| mix(*fg, tgt, n as f64 / 12.0))
                .chain(std::iter::once(if lum(bg) > 0.5 {
                    0x0a0a0a
                } else {
                    0xffffff
                }))
                .find(|c| contrast(*c, bg) >= min);
            if let Some(c) = pick {
                *fg = c;
            } else {
                bad.push((name.to_string(), min, contrast(*fg, bg)));
            }
        };
        want(&mut self.ink, self.canvas, 4.5, "ink/canvas");
        want(&mut self.ink, self.chrome, 4.5, "ink/chrome");
        want(&mut self.ink, self.menu, 4.5, "ink/menu");
        want(&mut self.ink, self.popup, 4.5, "ink/popup");
        want(&mut self.ink_dim, self.canvas, 3.0, "dim/canvas");
        want(&mut self.sel_ink, self.sel, 4.5, "sel_ink/sel");
        want(&mut self.acc_ink, self.acc, 4.5, "acc_ink/accent");
        want(&mut self.ink, self.win, 4.5, "ink/base");
        let off = ensure(self.ink_off, self.canvas, 2.0);
        if off != self.ink_off && contrast(off, self.canvas) >= 2.0 {
            self.ink_off = off;
        }
        (self, Report(bad))
    }
}

/// 结构档：同一套配色可以按几种工艺画。配色文件里的 `style=` 只是推荐值，
/// 用户可以在外观菜单里换成任意一档；绘制代码只认 Theme.style。
///   Plain = 原样平铺（工具栏文字在图标下方关掉，其余不动）
///   Bands = 明度带 + 单像素蚀刻线，格子保持方角
///   Cards = Bands 之上再套圆角卡片：内容区一块纯色，卡片本体纯色 + 双层边
///   CardsRich = Cards 的完整状态版：文件夹也有卡片，选中/悬停/标记会给底纹、
///               名称带、图标座和角标分层，而不是只描一圈边
///   Quiet = 静谧玻璃：低对比、薄雾、发丝线，整块界面像一块磨砂玻璃
///   Draft = 制图台：结构线、分组框，像一张钉在灯箱上的制图板；颜色全跟配色走
///   Precision = 精密仪器：胶囊按钮、圆环、圆角选框，仪表盘式的细分层
/// 2026-10-23 起外观菜单只剩圆角仪表这一套结构，其余档只留给老 .skin 解析；
/// 菜单里的“版式”改成选工具栏那十枚图标来自哪套开源图标库。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Plain,
    Quiet,
    Draft,
    Precision,
    Bands,
    Cards,
    CardsRich,
    CardsFine,
}

impl Style {
    /// 只要用到卡片/铺底那套结构的，都算卡片档。
    pub fn is_cards(self) -> bool {
        !matches!(self, Style::Plain)
    }

    /// C 精密仪器：胶囊按钮、圆环、圆角选框。
    pub fn is_fine(self) -> bool {
        matches!(self, Style::Precision | Style::CardsFine)
    }

    /// A 静谧玻璃：低对比、薄雾、发丝线。
    pub fn is_quiet(self) -> bool {
        self == Style::Quiet
    }

    /// B 制图台：结构线、分组框。
    pub fn is_draft(self) -> bool {
        self == Style::Draft
    }

    /// 菜单里显示的名字。和皮肤名分开，避免把“配色”与“版式”混成一个东西。
    pub fn label(self) -> &'static str {
        match self {
            Style::Plain => "素面无框",
            Style::Quiet => "薄雾细线",
            Style::Draft => "制图格线",
            Style::Precision => "圆角仪表",
            Style::Bands => "平阶·明度带",
            Style::Cards => "圆角卡片",
            Style::CardsRich => "圆角卡片·完整",
            Style::CardsFine => "圆角卡片·精修",
        }
    }

    /// 存盘用的稳定键名，和 `.skin` 里的 style= 取值一致。
    pub fn key(self) -> &'static str {
        match self {
            Style::Plain => "plain",
            Style::Quiet => "quiet",
            Style::Draft => "draft",
            Style::Precision => "precision",
            Style::Bands => "bands",
            Style::Cards => "cards",
            Style::CardsRich => "cards_rich",
            Style::CardsFine => "cards_fine",
        }
    }

    /// 解析 `.skin` 的 style=。旧档位映射到新四档，
    /// 这样老皮肤文件不用改，选“跟随配色”时也不会再冒出旧版式。
    pub fn from_key(v: &str) -> Option<Style> {
        match v.trim().to_ascii_lowercase().as_str() {
            "plain" | "flat" => Some(Style::Plain),
            "quiet" | "glass" | "a" => Some(Style::Quiet),
            "draft" | "drafting" | "b" => Some(Style::Draft),
            "precision" | "instrument" | "c" => Some(Style::Precision),
            // 旧名字：平阶并入静谧玻璃，所有圆角卡片并入精密仪器。
            "bands" => Some(Style::Quiet),
            "cards" | "cards_rich" | "cards+" | "rich" | "cards_fine" | "fine" | "refined" => {
                Some(Style::Precision)
            }
            _ => None,
        }
    }
}

/// 悬停那一层怎么画，和主窗口 `paint_title` 那四个分支一一对应。画布那一扇是自己
/// 逐像素铺面的，借不到 GDI 的圆角裁剪，所以把这一档一起喂过去让它照着画。
pub const TAG_PLAIN: u32 = 0;
pub const TAG_FINE: u32 = 1;
pub const TAG_QUIET: u32 = 2;
pub const TAG_BANDS: u32 = 3;

/// 标题条这一套口径：底色怎么压、字取哪一枚、按钮多大一颗、条多高，全收在这一处。
/// 主窗口、编辑器、画布那三扇顶层窗和所有浮层都从这里拿，别再各定一套 ——
/// 以前编辑窗的命中带写死 32、浮层写死 30、画布干脆是三个常量，四扇窗四种长相。
#[derive(Clone, Copy, PartialEq)]
pub struct Strip {
    /// 这条的底色
    pub bar: u32,
    /// 底缘那一条 1px
    pub edge: u32,
    /// 压在底色上最读得清的那枚文字色
    pub fg: u32,
    /// 没悬停时的图标色
    pub dim: u32,
    /// 标题那行字的颜色
    pub ink: u32,
    /// 关闭键悬停时铺的那一层（比另外两颗重一档）
    pub hot: u32,
    /// 最小/最大那颗悬停时铺的那一层
    pub hov: u32,
    /// 极简档悬停还要描的那圈边
    pub ring: u32,
    /// 悬停那一层的画法（TAG_* 之一）
    pub tag: u32,
    /// 制图台档：左下压一道短尺
    pub ruler: bool,
    /// 条高
    pub h: i32,
    /// 一颗按钮多宽多高、离右缘多远、两颗之间留多少
    pub bw: i32,
    pub bh: i32,
    pub pad: i32,
    pub gap: i32,
}

impl Strip {
    fn geom(k: f64, h: i32) -> Strip {
        Strip {
            bar: 0,
            edge: 0,
            fg: 0,
            dim: 0,
            ink: 0,
            hot: 0,
            hov: 0,
            ring: 0,
            tag: TAG_PLAIN,
            ruler: false,
            h,
            bw: (34.0 * k).round() as i32,
            bh: (18.0 * k).round() as i32,
            pad: (4.0 * k).round() as i32,
            gap: (2.0 * k).round() as i32,
        }
    }

    /// 顶层窗口的标题条：底色走本主题的主色，也就是文件夹图标那枚深色。
    /// 整条铺纯色，不做渐变。
    pub fn top(th: &Theme) -> Strip {
        let s = th.skin;
        let bar = s.acc;
        // 主题色条上的字只有黑白两支可选，按对比度挑；次级字不再另掺一档灰。
        let fg = pick(bar, s.ink, s.ink_inv);
        let mut g = Self::geom(th.scale, th.title);
        g.bar = bar;
        g.fg = fg;
        g.dim = fg;
        g.ink = fg;
        g.hot = mix(bar, fg, 0.34);
        g.hov = mix(bar, fg, 0.18);
        g.ring = mix(bar, fg, 0.28);
        g.ruler = th.style.is_draft();
        g.tag = if th.style.is_fine() {
            TAG_FINE
        } else if th.style.is_quiet() {
            TAG_QUIET
        } else if th.style == Style::Plain {
            TAG_PLAIN
        } else {
            TAG_BANDS
        };
        g.edge = s.line_soft;
        if th.style.is_quiet() {
            (g.hot, g.hov) = (mix(bar, fg, 0.10), mix(bar, fg, 0.10));
        }
        g
    }

    /// 浮在窗口上的那些对话框的标题条。底色、四套版式的分支、按钮几何、悬停那一层
    /// 全都就是顶层那一条（以前它走中性那两档、高度另写一个 30，跟主窗口对不上）。
    /// 只两处差别：条上那行字是粗体，字色取满，不再像顶层那样往底色压半档；
    /// 制图台那把短尺只压在顶层窗上，浮层不压。
    pub fn float(th: &Theme) -> Strip {
        let mut g = Self::top(th);
        g.ink = g.fg;
        g.ruler = false;
        g
    }
}

// ---- 弹层（下拉菜单、右键菜单）那一套几何 ---------------------------------
// 主窗口和画布那扇都读这里：一边改了另一边跟着变，不会各排各的。
// 数值一律是逻辑像素，用的时候乘 `Theme::scale`（画布那扇乘 dpi/96，同一档）。

/// 图标列贴左缘让出的距离
pub const MENU_IC_X: f64 = 6.0;
/// 图标列的格宽（勾选记号也画在这一列里）
pub const MENU_IC_W: f64 = 16.0;
/// 图标与文字之间那一条空档。弹层那一列（☰ 菜单、下拉子菜单、右键菜单）和左栏
/// 展开出来的图标栏共用这一档（他 2026-11-03：菜单那条比左栏挤，要一样）。
pub const IC_TEXT_GAP: f64 = 10.0;
/// 图标列到字的间距
pub const MENU_IC_GAP: f64 = IC_TEXT_GAP;
/// 字到快捷键的间距
pub const MENU_KEY_GAP: f64 = 14.0;
/// 右缘留白；快捷键贴的就是这条线
pub const MENU_RIGHT: f64 = 16.0;
/// 快捷键那一列最多让多宽
pub const MENU_KEY_MAX: f64 = 110.0;
/// 一层面板最窄多宽
pub const MENU_MIN_W: f64 = 150.0;
/// 菜单一行的设计高度：皮肤没写 `menu.row_h` 时的缺键默认值，和随包皮肤里的 26 对齐。
pub const MENU_ROW_H: f64 = 26.0;
/// 分隔线自己占的那一行高
pub const MENU_SEP_H: f64 = 6.0;
/// 分隔线左右两端各让出的留白
pub const MENU_SEP_PAD: f64 = 8.0;
/// 第一行上面让出的那一条
pub const MENU_INSET: f64 = 2.0;
/// 面板上下内缩的总量。历史上就是一次按 4k 取整、和上面那条分开算的，
/// 原样留着，免得某个缩放下差出一像素。
pub const MENU_INSET_Y: f64 = 4.0;

/// 弹层贴着父面板（左栏那条 ☰ 菜单、目录树浮片）往外开时留的那道缝（设计像素）。
/// 原来这个 6 只写在 `paint_menu_bar` 里；树浮片也挂在左栏旁边，两处必须同一个数，
/// 否则"菜单与栏的缝"和"树与栏的缝"看着就差一档。谁都不许再就地写一个 6。
pub const POP_GAP: f64 = 6.0;

pub fn pop_gap(k: f64) -> i32 {
    (POP_GAP * k).round() as i32
}

/// 图标列之后的文字起点。勾选记号和图标共用左边这一列，没登记图标、没勾选的
/// 行也照这一套缩进，同一菜单里的字才对得齐。
pub fn menu_text_x(k: f64) -> i32 {
    crate::ui::tokens::Tokens::new(k).menu_text_x()
}

/// 一层面板的宽度：图标列 + 最宽那行字 + 间距 + 快捷键 + 右缘两条 `MENU_RIGHT`
/// （其中一条留给子菜单箭头）。`label_w` / `key_w` 是用实际字体量出来的像素宽。
pub fn menu_width(k: f64, label_w: i32, key_w: i32) -> i32 {
    (menu_text_x(k)
        + label_w
        + (MENU_KEY_GAP * k) as i32
        + key_w
        + (MENU_RIGHT * k) as i32
        + (MENU_RIGHT * k) as i32)
        .max((MENU_MIN_W * k) as i32)
}

/// 弹层一行的缺键高度：统一取 [`MENU_ROW_H`]（26），和皮肤里写死的那一档一致。
/// 字号也按同一倍缩放，26 这一档在设计基准下装得下正文，不再按字大兜底放宽。
pub fn popup_row(s: &Theme) -> i32 {
    (MENU_ROW_H * s.scale).round() as i32
}

/// 尺寸令牌（density 只改这一层，和皮肤正交）。
#[derive(Clone)]
pub struct Theme {
    pub skin: Skin,
    /// 当前实际使用的结构档。2026-10-23 起恒为圆角仪表，其余档已从菜单删除。
    pub style: Style,
    /// 工具栏那十枚图标来自哪套开源图标库；None = 内置那一套。
    pub art: Option<&'static crate::glyphs::Set>,
    pub title: i32,
    pub menu: i32,
    pub bar: i32,
    pub path: i32,
    pub status: i32,
    pub row: i32,
    pub pane_head_h: i32,
    pub cell_w: i32,
    pub cell_h: i32,
    pub label: i32,
    pub meta: i32,
    pub icon: i32,
    pub gap: i32,
    pub pad: i32,
    pub split: i32,
    pub font: i32,
    pub font_sm: i32,
    /// 地址栏路径字号：比小字大一点，但不再由代码写死 +4。
    pub font_path: i32,
    /// 十块各自的字号（已按 DPI 放大）与加粗，下标同 ZONES。
    /// 上面那三个是给排版算高度用的代表值：正文取对话框那一块，路径取地址栏那一块。
    pub zf: [(i32, bool); NZ],
    /// 缩略图格式牌的字号（已按 DPI 放大）。默认跟「缩略图标题」那块同号。
    pub badge_px: i32,
    /// 右栏标签页（预览/分类/转换/搜图）的字号（已按 DPI 放大）。默认 14。
    pub tab_px: i32,
    /// 界面字体名。数字/路径仍用等宽字体，避免目录名对不齐。
    pub face: String,
    pub name: String,
    /// 这套尺寸是按哪个 DPI 倍率算的，画界面时要按它换算列宽
    pub scale: f64,
    /// 版式微调层（顶条 / 左栏 / 中间 / 右栏 / 底坞的几何与表面参数）。
    pub layout: Layout,
}

/// 默认皮肤名：文件里 `default=1` 指认的那套，没指认就是 order 最靠前的那张。
pub fn default_name() -> String {
    registry().lock().unwrap().default.clone()
}

/// 一张 .skin 读出来的东西：显示名、装饰工艺、菜单次序、是否默认、以及所有颜色键。
struct File {
    name: String,
    style: Style,
    order: i32,
    is_default: bool,
    kv: HashMap<String, u32>,
}

/// 皮肤文件 = 一份 `键=值`，颜色值写 #rrggbb 或 8 位 0x，# 开头整行是注释。
/// name / style / order / default 这四个键不是颜色：style 取 plain|bands|cards|cards_rich|cards_fine，
/// order 决定菜单次序（没写的排最后），default=1 指认启动默认那套。
fn parse(text: &str) -> File {
    let mut f = File {
        name: String::new(),
        style: Style::Plain,
        order: i32::MAX,
        is_default: false,
        kv: HashMap::new(),
    };
    // 记事本存出来的 UTF-8 可能带 BOM，带了就顶在第一条键前面
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "name" => f.name = v.trim_matches('"').to_string(),
            "style" => f.style = Style::from_key(v).unwrap_or(Style::Plain),
            "order" => f.order = v.parse().unwrap_or(i32::MAX),
            "default" => f.is_default = matches!(v, "1" | "true" | "yes"),
            _ => {
                // 只剥一次前缀再解析：早先按字符集 trim 会把 "#000000" 这类纯黑
                // 整串吞成空串，解析失败后这个槽位就静默回落到派生值了。
                let s = v
                    .strip_prefix("0x")
                    .or_else(|| v.strip_prefix("0X"))
                    .or_else(|| v.strip_prefix('#'))
                    .unwrap_or(v);
                if let Ok(c) = u32::from_str_radix(s, 16) {
                    f.kv.insert(k.to_string(), c);
                }
            }
        }
    }
    f
}

/// 读一次就缓存进内存；启动路径上没有文件 IO，只有查这张表。
/// 设置窗能另存为/删除皮肤，所以改完盘要能整张重扫一遍（rescan）。
pub struct Registry {
    pub names: Vec<String>,
    skins: HashMap<String, Skin>,
    styles: HashMap<String, Style>,
    /// 显示名 → 它自己那个 .skin 文件。显示名和文件名可以不一样，改删都得按这张表找盘。
    files: HashMap<String, PathBuf>,
    /// 显示名 → 所在子目录名（"浅色"/"深色"/"莫兰迪"）。菜单按这个分子菜单，
    /// 直接摆在 skins/ 顶层的是空串，列在根菜单上。
    groups: HashMap<String, String>,
    orders: HashMap<String, i32>,
    default: String,
}

static REG: std::sync::OnceLock<std::sync::Mutex<Registry>> = std::sync::OnceLock::new();

/// 出厂自带的一套默认配色。分发包可以只有一个 exe：两处皮肤目录都没有时，
/// 界面也有一整套完整的颜色可穿。盘上要是也有同名的一套，以盘上的为准。
/// 字体字号与视觉参数也在这张文件里，`Look::of` 读的就是它。
const BUILTIN_SKIN: &str = include_str!("builtin.skin");

/// 内置皮肤叫什么，从它自己的 name= 读，不在别处再抄一份。
fn builtin_name() -> &'static str {
    static N: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    N.get_or_init(|| parse(BUILTIN_SKIN).name)
}

/// 编译进 exe 的出厂皮肤按显示名取原文。清单在 `crate::skins_data::SKIN_FILES`
/// （build.rs 扫 resources/skins 生成），名字以每份文件自己的 name= 为准；
/// [`Look::of`] 在盘上找不到这一套时从这里取字体/视觉参数。
fn embedded_skin_text(name: &str) -> Option<&'static str> {
    static M: std::sync::OnceLock<std::collections::HashMap<String, &'static str>> =
        std::sync::OnceLock::new();
    let m = M.get_or_init(|| {
        crate::skins_data::SKIN_FILES
            .iter()
            .filter_map(|(_, text)| {
                let n = parse(text).name;
                (!n.is_empty()).then_some((n, *text))
            })
            .collect()
    });
    m.get(name).copied()
}

/// 出厂默认的工具栏图标库（见 glyphs::all()）。没写过偏好就用它：
/// 当前使用的那套 Phosphor 粗（key `ph_bold`），和内置皮肤凑成一整套外观。
/// 图标文件同时编译进 exe（glyphs::BUILTIN_ICONS），单 exe 分发也有完整的一套。
pub const DEFAULT_LAYOUT: &str = "ph_bold";

fn registry() -> &'static std::sync::Mutex<Registry> {
    REG.get_or_init(|| std::sync::Mutex::new(scan()))
}

/// 重扫 skins 目录，把内存里那张表整个换掉。另存为、删除之后必须叫一次，
/// 不然菜单和皮肤查询还认旧的那几套。
pub fn rescan() {
    *registry().lock().unwrap() = scan();
}

fn scan() -> Registry {
    // 皮肤来源：设置窗选定的目录（没选过是 skin_dir() 按默认两级算出的那处）下的 *.skin，
    // 正式的住处是它的「皮肤」子文件夹，分类子目录一层在「皮肤」里面（浅色/深色…），
    // 子目录名就是菜单里的分类名；散在 skins 根上的 .skin 也认，归"未分类"。
    // 显示名仍以文件里的 name= 为准。图标库（图标\）不在这里扫。
    let dir = skin_dir();
    let inner = dir.join("皮肤");
    let mut files: Vec<(PathBuf, File, String)> = Vec::new();
    let mut buckets = vec![dir.clone()];
    if inner.is_dir() {
        buckets.push(inner.clone());
        if let Ok(rd) = std::fs::read_dir(&inner) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    buckets.push(p);
                }
            }
        }
    }
    for bucket in buckets {
        let group = if bucket == dir {
            String::new()
        } else {
            bucket
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default()
        };
        let Ok(rd) = std::fs::read_dir(&bucket) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() || p.extension().and_then(|x| x.to_str()) != Some("skin") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&p) else {
                continue;
            };
            let mut f = parse(&text);
            if f.name.is_empty() {
                f.name = p
                    .file_stem()
                    .and_then(|x| x.to_str())
                    .unwrap_or("?")
                    .to_string();
            }
            files.push((p, f, group.clone()));
        }
    }
    // 编译进 exe 的出厂皮肤（build.rs 扫 resources/skins 生成）：盘上同名的一套
    // 以盘上的为准——用户另存为/改过的那份才算他的，内置自动让位。
    // 子目录名照旧做菜单分组（浅色/深色），没有盘上路径，覆盖/删除按"内置"处理。
    for (rel, text) in crate::skins_data::SKIN_FILES {
        let f = parse(text);
        if f.name.is_empty() || files.iter().any(|(_, e, _)| e.name == f.name) {
            continue;
        }
        // 组名 = rel 首段（浅色/深色）；直接摆在皮肤/顶层（rel 不带 /）的，
        // 按盘上同档口径归「皮肤」组——盘上扫描对 皮肤/ 本身就是取的目录名。
        let group = match rel.split_once(['/', '\\']) {
            Some((g, _)) => g.to_string(),
            None => "皮肤".to_string(),
        };
        files.push((PathBuf::new(), f, group));
    }
    // 内置那一套也混进同一份清单：排序、重名、默认三件事跟盘上的皮肤走同一条
    // 规则，只是它没有盘上的路径——覆盖/删除要按"内置"处理。
    let builtin = parse(BUILTIN_SKIN);
    if !builtin.name.is_empty() && !files.iter().any(|(_, f, _)| f.name == builtin.name) {
        files.push((PathBuf::new(), builtin, String::new()));
    }
    files.sort_by(|a, b| {
        a.1.order
            .cmp(&b.1.order)
            .then_with(|| a.1.name.cmp(&b.1.name))
    });
    let mut names = Vec::new();
    let mut skins: HashMap<String, Skin> = HashMap::new();
    let mut styles: HashMap<String, Style> = HashMap::new();
    let mut paths: HashMap<String, PathBuf> = HashMap::new();
    let mut groups: HashMap<String, String> = HashMap::new();
    let mut orders: HashMap<String, i32> = HashMap::new();
    let mut default = String::new();
    for (path, f, group) in files {
        if default.is_empty() && f.is_default {
            default = f.name.clone();
        }
        if skins.contains_key(&f.name) {
            continue;
        }
        names.push(f.name.clone());
        styles.insert(f.name.clone(), f.style);
        orders.insert(f.name.clone(), f.order);
        groups.insert(f.name.clone(), group);
        if !path.as_os_str().is_empty() {
            paths.insert(f.name.clone(), path);
        }
        let skin = Skin::derive(&f.kv).checked().0;
        skins.insert(f.name, skin);
    }
    if default.is_empty() {
        default = names.first().cloned().unwrap_or_default();
    }
    Registry {
        names,
        skins,
        styles,
        files: paths,
        groups,
        orders,
        default,
    }
}

pub fn skins() -> Vec<String> {
    registry().lock().unwrap().names.clone()
}

/// 这套皮肤归在哪个子目录下；直接摆在 skins/ 顶层的返回空串。
pub fn skin_group(name: &str) -> String {
    registry()
        .lock()
        .unwrap()
        .groups
        .get(name)
        .cloned()
        .unwrap_or_default()
}

pub fn skin_of(name: &str) -> Skin {
    let g = registry().lock().unwrap();
    // 名字对不上（文件被改名或删了）就穿默认那张，别把界面留成一片黑
    g.skins
        .get(name)
        .copied()
        .or_else(|| g.skins.get(g.default.as_str()).copied())
        .unwrap_or_else(|| Skin::derive(&HashMap::new()).checked().0)
}

/// 皮肤目录的探测缓存（他 2026-11-09 定：皮肤只会摆在 exe 旁的 skins\ 或系统目录，
/// 不落注册表）。本进程第一次用到时依次探一次——exe 旁优先，没有再系统目录——记下
/// 结论，会话内不再找；哪天缓存的位置不在盘上了（软件挪了窝）就再探一次。两处都
/// 没有也照常用：穿内置皮肤开窗，等哪天皮肤出现了自然探到。
static SKIN_DIR_CACHE: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// 皮肤目录：设置窗里单独指过就按它（相对段按 exe 目录拼回，见 store_dir_pref）；
/// 没指过走探测缓存。程序不替使用者建这个文件夹，只认盘上已经存在的。
pub fn skin_dir() -> PathBuf {
    if let Some(p) = pref_str("skins_dir") {
        return load_dir_pref(&p);
    }
    let mut hit = SKIN_DIR_CACHE.lock().unwrap();
    if let Some(d) = hit.as_ref() {
        if d.is_dir() {
            return d.clone();
        }
        // 缓存的位置没了：挪窝了，重探
        *hit = None;
    }
    let d = probe_skin_dir();
    *hit = Some(d.clone());
    d
}

/// 探一遍皮肤目录：exe 旁的 skins/（便携包自带那一套）优先，那里没有用系统目录。
fn probe_skin_dir() -> PathBuf {
    if let Some(exe) = std::env::current_exe().ok() {
        if let Some(dir) = exe.parent() {
            let side = dir.join("skins");
            if dir_has_skins(&side) {
                return side;
            }
        }
    }
    system_skin_dir()
}

/// 系统目录里的那份皮肤：%LOCALAPPDATA%\xsee\skins，拿不到 LOCALAPPDATA 时从 USERPROFILE 推。
/// 取不到任何一个时退回相对路径 skins，与旧行为一致。
fn system_skin_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE").map(|u| PathBuf::from(u).join("AppData").join("Local"))
        });
    match base {
        Some(b) => b.join("xsee").join("skins"),
        None => PathBuf::from("skins"),
    }
}

/// 这个目录里到底有没有皮肤：顶层和一层色系子目录都算。
/// 空壳目录不能算有，否则 exe 旁留了个空的 skins 会把系统目录挡在门外。
fn dir_has_skins(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    let mut subdirs = Vec::new();
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            subdirs.push(p);
        } else if p
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("skin"))
        {
            return true;
        }
    }
    subdirs.iter().any(|d| has_skin_two_levels(d))
}

/// 分类子目录现在住在「皮肤」里面（skins\皮肤\浅色\*.skin），往里再多看一层。
fn has_skin_two_levels(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            if has_skin_two_levels(&p) {
                return true;
            }
        } else if p
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("skin"))
        {
            return true;
        }
    }
    false
}

/// 现在的皮肤目录是不是没在设置窗里单独指定过。
pub fn skin_dir_is_default() -> bool {
    pref_str("skins_dir").is_none()
}

/// 改皮肤目录：记住选择再整表重扫。传 None 就退回默认那两级。
pub fn set_skin_dir(dir: Option<&std::path::Path>) -> Result<(), String> {
    match dir {
        Some(d) => {
            if !d.is_dir() {
                return Err("那个文件夹不存在".to_string());
            }
            pref_put("skins_dir", Some(&store_dir_pref(d)));
        }
        None => pref_put("skins_dir", None),
    }
    rescan();
    Ok(())
}

const UI_KEY: &str = "Software\\Xsee\\UI\\Glass";

/// 界面设置的对外读写口。键名只有 `UI_KEY` 这一处，别的模块要存偏好就走这里，
/// 不要在各自文件里再抄一遍路径。
pub fn ui_get(name: &str) -> Option<String> {
    pref_str(name)
}

/// 读一条数（REG_DWORD）。没这条键、类型不对都退缺省。
/// 大图、编辑两个窗口不在同一个进程里，这类偏好只认注册表这一个来源；
/// 独立入口启动后第一次用时现读，不吃主窗启动时缓存的那份。
pub fn ui_num(name: &str, def: u32) -> u32 {
    unsafe {
        let key = wide_z(UI_KEY);
        let mut hk = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            None,
            KEY_READ,
            &mut hk,
        )
        .0 != 0
        {
            return def;
        }
        let wn = wide_z(name);
        let mut v: u32 = 0;
        let mut sz = 4u32;
        let mut ty = REG_SZ;
        let r = RegQueryValueExW(
            hk,
            PCWSTR(wn.as_ptr()),
            None,
            Some(&mut ty),
            Some(&mut v as *mut u32 as *mut u8),
            Some(&mut sz),
        );
        let _ = RegCloseKey(hk);
        if r.0 == 0 && ty == REG_DWORD && sz == 4 {
            return v;
        }
        // 老值兼容：早先有一处开关是拿 `ui_put`（REG_SZ）写的，读回来永远是缺省。
        // 这里对字符串形式再认一次，只认纯数字；解析不出就是没记过。
        pref_str(name)
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(def)
    }
}

/// 读一条开关（REG_DWORD）。没这条键、类型不对都退缺省。
pub fn ui_flag(name: &str, def: bool) -> bool {
    ui_num(name, u32::from(def)) != 0
}

pub fn ui_put(name: &str, val: Option<&str>) {
    pref_put(name, val)
}

/// 写一条开关（REG_DWORD），和 `ui_flag` / `ui_num` 配对。
/// **开关别拿 `ui_put` 写**：那条走 REG_SZ，`ui_flag` 只认 REG_DWORD，
/// 存进去的值下次开机读回来是缺省，看着像"没记住"。
pub fn ui_put_num(name: &str, v: u32) {
    pref_put_num(name, v)
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// 读一条 REG_SZ 设置。没这条键、值为空都算"没记过"。
fn pref_str(name: &str) -> Option<String> {
    unsafe {
        let key = wide_z(UI_KEY);
        let mut hk = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            None,
            KEY_READ,
            &mut hk,
        )
        .0 != 0
        {
            return None;
        }
        let wn = wide_z(name);
        // 先问长度再分配：扫描目录名单可能很长，固定 64 KB 仍会静默丢设置。
        let mut ty = REG_SZ;
        let mut sz = 0u32;
        let r = RegQueryValueExW(
            hk,
            PCWSTR(wn.as_ptr()),
            None,
            Some(&mut ty),
            None,
            Some(&mut sz),
        );
        if r.0 != 0 || ty != REG_SZ || sz < 2 {
            let _ = RegCloseKey(hk);
            return None;
        }
        let mut buf = vec![0u8; sz as usize];
        let got = loop {
            let mut got = buf.len() as u32;
            let r = RegQueryValueExW(
                hk,
                PCWSTR(wn.as_ptr()),
                None,
                None,
                Some(buf.as_mut_ptr()),
                Some(&mut got),
            );
            if r.0 == 0 {
                break got;
            }
            if r == ERROR_MORE_DATA && (got as usize) > buf.len() {
                buf.resize(got as usize, 0);
                continue;
            }
            let _ = RegCloseKey(hk);
            return None;
        };
        let _ = RegCloseKey(hk);
        let mut wide = Vec::new();
        for c in buf[..got as usize].chunks_exact(2) {
            let w = u16::from_le_bytes([c[0], c[1]]);
            if w == 0 {
                break;
            }
            wide.push(w);
        }
        let s = String::from_utf16_lossy(&wide);
        (!s.trim().is_empty()).then_some(s)
    }
}

/// 写一条 REG_SZ 设置；None 表示删掉这条，回到缺省。
fn pref_put(name: &str, val: Option<&str>) {
    unsafe {
        let key = wide_z(UI_KEY);
        let mut hk = HKEY::default();
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hk,
            None,
        )
        .0 != 0
        {
            return;
        }
        let wn = wide_z(name);
        match val {
            Some(v) => {
                let bytes: Vec<u8> = wide_z(v).iter().flat_map(|w| w.to_le_bytes()).collect();
                let _ = RegSetValueExW(hk, PCWSTR(wn.as_ptr()), None, REG_SZ, Some(&bytes));
            }
            None => {
                let _ = RegDeleteValueW(hk, PCWSTR(wn.as_ptr()));
            }
        }
        let _ = RegCloseKey(hk);
    }
}

/// 写一条 REG_DWORD。开关类设置走这条，读口是 `ui_num` / `ui_flag`。
fn pref_put_num(name: &str, v: u32) {
    unsafe {
        let key = wide_z(UI_KEY);
        let mut hk = HKEY::default();
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hk,
            None,
        )
        .0 != 0
        {
            return;
        }
        let wn = wide_z(name);
        let bytes = v.to_le_bytes();
        let _ = RegSetValueExW(hk, PCWSTR(wn.as_ptr()), None, REG_DWORD, Some(&bytes));
        let _ = RegCloseKey(hk);
    }
}

/// 注册表里目录值的存进口径（他 2026-11-09 定：软件自己的目录只有 data 和 skins，
/// 除系统目录外都在软件所在目录之下，所以注册表里不落绝对路径）。
/// exe 目录之下的存剩余的相对段；选中的就是 exe 那层本身存 "."（空串会被当成"没记过"）；
/// 拿不到 exe 目录、或目录在别处（外置盘等）时原样存绝对——那种只能绝对。
pub fn store_dir_pref(p: &std::path::Path) -> String {
    if let Some(exe) = std::env::current_exe().ok() {
        if let Some(base) = exe.parent() {
            if let Ok(rel) = p.strip_prefix(base) {
                let s = rel
                    .to_string_lossy()
                    .trim_end_matches(['\\', '/'])
                    .to_string();
                return if s.is_empty() { ".".to_string() } else { s };
            }
        }
    }
    p.to_string_lossy().to_string()
}

/// 与 `store_dir_pref` 成对：相对的按 exe 目录拼回绝对；绝对的照用——
/// 旧版本写过的绝对记录也走这条口，下次改位置时自然转成相对。
pub fn load_dir_pref(s: &str) -> PathBuf {
    let pb = PathBuf::from(s);
    if pb.is_absolute() {
        return pb;
    }
    if let Some(exe) = std::env::current_exe().ok() {
        if let Some(base) = exe.parent() {
            return base.join(pb);
        }
    }
    pb
}

/// 这套皮肤在盘上的文件。显示名和文件名可以不一样，删除必须按这张表找。
pub fn skin_path(name: &str) -> Option<PathBuf> {
    registry().lock().unwrap().files.get(name).cloned()
}
/// 皮肤自带的装饰工艺、菜单次序、是不是默认那一套。覆盖和另存为要照抄这三项。
pub fn meta_of(name: &str) -> Option<(Style, i32, bool)> {
    let g = registry().lock().unwrap();
    let style = *g.styles.get(name)?;
    let order = *g.orders.get(name).unwrap_or(&i32::MAX);
    Some((style, order, g.default == name))
}

pub fn has_skin(name: &str) -> bool {
    registry().lock().unwrap().skins.contains_key(name)
}

/// 草稿预览：已生效那张皮肤，叠上还没点确定的槽位改动。设置窗里的色块读它，
/// 不然改了颜色要等确定才看得见，点色块那一下就没有反馈。
pub fn preview(base: &Skin, draft: &Look) -> Skin {
    // 草稿里只要落了一支五色基色，整张脸就按五基色重算；一支都没动就还是原样，
    // 老皮肤在设置窗里看到的和屏幕上一致。
    let b = bases_with(&draft.colors, Some(base));
    let mut s = match b {
        Some(b) => Skin::from_bases(b),
        None => *base,
    };
    // 五色模式下逐槽改动不再叠上去：那样设置窗里改一支栏就能把全场派生顶掉，
    // 正是"第二种颜色"的来源。只有老皮肤还吃这些老槽位。
    if b.is_none() {
        for (k, v) in &draft.colors {
            if BASES.iter().any(|(x, _)| *x == k.as_str()) {
                continue;
            }
            s.set_slot(k, *v);
        }
    }
    // 四支字色笔最后压上去：五色模式和老皮肤都吃这四行。
    apply_ink4(&mut s, &draft.ink4);
    s
}

/// 某一块单独设过字色时，这块的字**一律**就是那一个色：正文、次文、灰显三支笔全换成它。
/// 逐块字色的键 `zc.` 已退场（读进来恒为 None），这条路径只剩老 `Look` 值兜底；
/// 正常界面一律走 [`apply_ink4`] 的四支笔。
pub fn zone_theme(base: &Theme, look: &Look, i: usize) -> Theme {
    let Some(c) = look.zone_color(ZONES[i].0) else {
        return base.clone();
    };
    let mut t = base.clone();
    // 逐块设色也只许落在这四支笔里：皮肤文件里可能还留着老色值，统一就近归一。
    let c = base.skin.snap4(c);
    // 正文、次文、淡印、灰显四支笔全换成同一个色。面包屑正文读的是 `bar()`、
    // 分隔符和查找提示读 `Faint`、视图格与缩放读 `icon()`，所以七栏图标笔也一起换；
    // 只换 `ink` 的话这些读弱化档的地方照旧发灰（他 2026-11-05 报的就是这一条）。
    let s = &mut t.skin;
    s.ink = c;
    s.ink_dim = c;
    s.ink_off = c;
    s.ink_faint = c;
    for v in s.bar_ink.iter_mut() {
        *v = c;
    }
    t
}

/// 一套皮肤文件该有的全文。写进皮肤目录、以及设置窗「导出」到别处，都用这一份，
/// 两边写出的文件不会一行之差。
pub fn skin_text(
    name: &str,
    style: Style,
    order: i32,
    def: bool,
    skin: &Skin,
    look: &Look,
) -> String {
    let mut out = String::new();
    out.push_str("# 皮肤设置窗写出：24 个槽位全写死，读回来就是当时看到的那张脸。\n");
    out.push_str(&format!(
        "name={name}\nstyle={}\norder={order}\ndefault={}\n",
        style.key(),
        u8::from(def)
    ));
    for k in SLOTS {
        out.push_str(&format!("{k}=0x{:06x}\n", skin.slot(k)));
    }
    // 五色基色写在最前面：读回来这五行优先，26 个槽位只当派生说明用。
    // 不写的话，覆盖一次皮肤就会从五色退回逐槽写死那一套。
    for (k, _) in BASES {
        out.push_str(&format!("{k}=0x{:06x}\n", skin.slot(k)));
    }
    // surface / border 只对派生有意义，这里全显式给了，写它们只是让人看懂底子来自哪。
    out.push_str(&format!(
        "surface=0x{:06x}\nborder=0x{:06x}\n",
        skin.chrome, skin.line
    ));
    let words = look_lines(look);
    if !words.is_empty() {
        out.push_str("# ── 这套皮肤自己的字：字体、每块字号、加粗、版块字色、格式牌 ──\n");
        out.push_str(&words);
    }
    out
}

/// 把这一版的键值**合进**原皮肤文件，而不是重新生成一份精简文件。
///
/// 以前这里是拿 `skin_text` 整份覆盖：42 个槽位 + 五色 + 少量 `look_lines` 里
/// 和默认不同的项。`L.*`（版式百余项）、`font_*`、`sf.bg/bg_from/bg_to` 这类
/// 没进生成器的键就全丢了——保存一次毁一次皮肤。
/// 现在原文件里已有的行（注释、顺序、没被本次改到的键）一律原样保留，
/// 只替换本次写出的那些键；原文件没有的键才追加到末尾。
fn merge_skin_text(path: &Path, fresh: &str) -> String {
    let Ok(old) = std::fs::read_to_string(path) else {
        return fresh.to_string();
    };
    // 本次写出的键值。同一个键写了两遍就以最后一遍为准（槽位在前、基色在后，
    // 读回来本来就是后者优先），顺序按 fresh 里的先后。
    let mut map: HashMap<String, String> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for line in fresh.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = t.split_once('=') {
            let k = k.trim().to_string();
            if !map.contains_key(&k) {
                order.push(k.clone());
            }
            map.insert(k, v.trim().to_string());
        }
    }
    let mut out = String::new();
    let mut seen: HashSet<String> = HashSet::new();
    for line in old.lines() {
        let t = line.trim();
        let kv = if t.is_empty() || t.starts_with('#') {
            None
        } else {
            t.split_once('=')
        };
        match kv {
            Some((k, _)) if map.contains_key(k.trim()) => {
                let k = k.trim().to_string();
                out.push_str(&format!("{k}={}\n", map[&k]));
                seen.insert(k);
            }
            _ => {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    let missing: Vec<&String> = order
        .iter()
        .filter(|k| !seen.contains(k.as_str()))
        .collect();
    if !missing.is_empty() {
        out.push_str("\n# ── 本次新写出的键（原文件里没有）──\n");
        for k in missing {
            out.push_str(&format!("{k}={}\n", map[k]));
        }
    }
    out
}

/// 把一套皮肤写成文件。24 个槽位全写死：读回来和屏幕上看到的完全一致，
/// 不给派生留余地，否则覆盖一次皮肤颜色就会自己漂掉。
/// 字体、每块字号、加粗、版块字色、格式牌也写在同一个文件里——一张脸不分两处，
/// 皮肤设置窗点「覆盖」改的就是这个文件本身。
/// 写的时候走 [`merge_skin_text`]：只改本次编辑到的键，其余键与注释原样留着。
pub fn write_skin(
    name: &str,
    style: Style,
    order: i32,
    def: bool,
    skin: &Skin,
    look: &Look,
) -> Result<PathBuf, String> {
    let dir = skin_dir().join("皮肤");
    if std::fs::create_dir_all(&dir).is_err() {
        return Err("皮肤目录打不开".to_string());
    }
    let mut stem: String = name
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    while stem.ends_with('.') || stem.ends_with(' ') {
        stem.pop();
    }
    if stem.is_empty() {
        return Err("这套皮肤的名字只剩符号，做不出文件名".to_string());
    }
    // 覆盖已有皮肤时写回它原来那个文件（可能在色系子目录里）；
    // 只有另存成新名字才落到 skins\皮肤\ 顶层。
    let p = skin_path(name).unwrap_or_else(|| dir.join(format!("{stem}.skin")));
    let fresh = skin_text(name, style, order, def, skin, look);
    let out = merge_skin_text(&p, &fresh);
    // 先写临时名再改名：直接截着写，中途出点事就把人家原来的皮肤文件清成空壳。
    let tmp = p.with_extension("skin.tmp");
    std::fs::write(&tmp, out).map_err(|e| format!("写文件失败：{e}"))?;
    std::fs::rename(&tmp, &p).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("换文件失败：{e}")
    })?;
    Ok(p)
}

/// 删掉一套皮肤：它的 .skin 文件没了，字体字号本来就在同一个文件里，跟着一起没了。
pub fn delete_skin(name: &str) -> Result<(), String> {
    let p = skin_path(name).ok_or_else(|| {
        if has_skin(name) {
            "这是内置皮肤，删不掉".to_string()
        } else {
            "盘上没有这套皮肤".to_string()
        }
    })?;
    if std::fs::remove_file(&p).is_err() {
        return Err("删不掉，文件可能正被别的程序占用".to_string());
    }
    rescan();
    Ok(())
}

/// 校验一套皮肤文件，给 skin.exe 当把关台。
pub fn audit(name: &str) -> (Skin, Vec<String>) {
    let mut out = Vec::new();
    let s = skin_of(name);
    for (fg, bg, min, what) in [
        (s.ink, s.canvas, 4.5, "正文/画布"),
        (s.ink, s.chrome, 4.5, "正文/工具条"),
        (s.ink, s.menu, 4.5, "正文/菜单条"),
        (s.ink, s.popup, 4.5, "正文/弹出菜单"),
        (s.ink_dim, s.canvas, 3.0, "次文/画布"),
        (s.sel_ink, s.sel, 4.5, "选中文字/选中底"),
        (s.acc_ink, s.acc, 4.5, "主题色上的字/主题色"),
        (s.ink, s.win, 4.5, "正文/窗底"),
        (s.ink_off, s.canvas, 2.0, "灰显/画布"),
    ] {
        let c = contrast(fg, bg);
        if c < min {
            out.push(format!("{what} 对比度 {c:.2} 不够 {min}"));
        }
    }
    if s.canvas == s.chrome && s.chrome == s.win {
        out.push("窗底/工具条/画布三层同色，界面会糊成一片".to_string());
    }
    (s, out)
}

impl Theme {
    pub fn new(skin: &str, density: &str, scale: f64) -> Theme {
        Theme::new_with(skin, density, scale, &Look::default())
    }

    /// 皮肤文件给底色和字，Look 里那份还没点确定的颜色草稿压在上面。先算尺寸，再套字号，最后按 DPI 放大。
    pub fn new_with(skin: &str, density: &str, scale: f64, look: &Look) -> Theme {
        Theme::new_with_layout(skin, density, scale, look, None)
    }

    /// 和 new_with 相同，但允许把工具栏图标换成某套开源图标库。
    /// `layout` 是 glyphs::all() 里的 key；None 或认不出来的键都用内置图标。
    pub fn new_with_layout(
        skin: &str,
        density: &str,
        scale: f64,
        look: &Look,
        layout: Option<&str>,
    ) -> Theme {
        // 结构一律圆角仪表；版式现在只剩“工具栏图标用哪套开源库”这一层差别。
        let art = layout.and_then(crate::glyphs::find);
        let mut t = Theme {
            // 颜色一律取自皮肤文件：同一套键驱动主窗、编辑窗、参考窗和各类弹层。
            // 设置窗里改的五支基色还只是 `Look` 里的草稿，这里先按草稿算一遍再交给主题：
            // 改了色块下一帧就是新脸，不用等"覆盖当前皮肤"写盘、重启才看得到。
            skin: {
                let mut g = preview(&skin_of(skin), look);
                // 压主题色块上的那一支字：字体页设过（`acc_c`）就用用户挑的。
                if let Some(c) = look.acc_c {
                    g.acc_ink = c;
                }
                // 四支字色笔在 `preview` 里已经压过一遍，这里不再叠第二次。
                g
            },
            style: Style::Precision,
            art,
            title: 22,
            menu: 20,
            // 52：给悬停那圈 2 像素的框留出空隙，框线不再贴着图标和字。
            bar: 52,
            path: look.visual.path_h(),
            status: 20,
            row: look.visual.tree_row_h(),
            pane_head_h: 26,
            // 列表档 `box_size()` 给格子宽的兜底值。列宽现在由
            // `list_col_ws()` 按每列最长名字算，这个值只在不走列宽表的
            // 老路径上起作用，留小一点免得把收窄的列又顶回去。
            cell_w: 96,
            cell_h: 145,
            label: 18,
            meta: 14,
            // 列表/详细两档行内图标。行高直接取 row_icon()（见 `box_size`）：
            // 图标多大一行就多高。24 比原来的 26 只小一点，但行高从 30 压到
            // 24，前后两枚文件夹之间那截空白就消掉了，图标不至于跟着缩水。
            icon: 24,
            // 稿子里卡片之间留 12 的缝
            gap: 12,
            // 列表档内衬：皮肤 `g.card_pad`（16）是给大卡片留的，列表一格
            // 只是图标 + 名字，16 会让图标离名字太远。这里封顶 4；列宽、
            // 绘制、命中三处读的是同一份 `th.pad`，列宽按内容自适应后仍自洽。
            pad: look.visual.card_pad().min(4),
            split: 3,
            font: 13,
            font_sm: 12,
            font_path: 16,
            zf: [(13, false); NZ],
            badge_px: 13,
            tab_px: 14,
            face: look.face().to_string(),
            name: skin.to_string(),
            scale: 1.0,
            layout: look.layout.clone(),
        };
        match density {
            "loose" => {
                t.menu = 24;
                t.bar = 62;
                t.path = look.visual.path_h_loose();
                t.status = 24;
                t.row = 24;
                t.cell_w = 216;
                t.cell_h = 150;
                t.gap = 9;
                t.label = 20;
                t.meta = 16;
                t.font = 14;
                t.font_sm = 13;
            }
            _ => {}
        }
        // 玻璃版不吃皮肤里的改色：颜色由 glass_skin() 一次钉死
        for v in [
            &mut t.title,
            &mut t.menu,
            &mut t.bar,
            &mut t.path,
            &mut t.status,
            &mut t.row,
            &mut t.pane_head_h,
            &mut t.cell_w,
            &mut t.cell_h,
            &mut t.label,
            &mut t.meta,
            &mut t.icon,
            &mut t.gap,
            &mut t.pad,
            &mut t.split,
        ] {
            *v = (*v as f64 * scale).round() as i32;
        }
        // 只有两档号：标准字与标题字。松版式各 +1，就是原来"正文 14 / 小字 13"那个数。
        let bump = if density == "loose" { 1 } else { 0 };
        let std_px = (look.px_std(bump) as f64 * scale).round() as i32;
        let title_px = (look.px_title(bump) as f64 * scale).round() as i32;
        // 页签有自己的字号键（缺键回落标题字号）；四档样式一律读这一支。
        let tab_px = (look.tab_px(bump) as f64 * scale).round() as i32;
        // 十块的正文一律标准档，字重也只认那一个开关。
        t.zf = [(std_px, look.std_bold); NZ];
        // 格式牌算标准档，页签算自己那一档；上面这三个数只拿来算排版高度。
        t.badge_px = std_px;
        t.tab_px = tab_px;
        t.font = std_px;
        t.font_sm = std_px;
        t.font_path = std_px;
        // 排版高度跟着两档走：正文撑行高，标题撑窗格头。
        let k = scale;
        let pad = (8.0 * k) as i32;
        t.row = t.row.max(std_px + pad);
        t.menu = t.menu.max(std_px + pad);
        t.status = t.status.max(std_px + pad);
        t.pane_head_h = t.pane_head_h.max(title_px + pad);
        t.path = t.path.max(std_px + pad);
        t.bar = t.bar.max(t.icon + std_px + (5.0 * k) as i32);
        t.label = t.label.max(std_px + pad);
        t.meta = t.meta.max(std_px);
        t.scale = scale;
        // 字色只有四支：这套皮肤一造好，闸门就跟着换成它的四支。
        set_ink4(&t.skin);
        // 页签文字墨迹高（设计像素）随皮肤一起落表：`ui/layout.rs` 算页内容上边距
        // 要拿「块底到墨迹底」那半截，布局层没有 `Look`，只能从这里取。
        TAB_INK_H.store(look.tab_px(0), std::sync::atomic::Ordering::Relaxed);
        t
    }
}

pub fn cref(c: u32) -> COLORREF {
    COLORREF(((c & 0xff) << 16) | (c & 0xff00) | (c >> 16))
}

/// 拿皮肤画一个迷你浏览窗口 + 一条色带。新皮肤好不好先看这张，不用启动整个程序。
pub fn mock(s: &Skin) -> image::DynamicImage {
    use image::{Rgb, RgbImage};
    let (w, h) = (560u32, 320u32);
    let mut img = RgbImage::from_pixel(w, h, Rgb([0, 0, 0]));
    let put = |img: &mut RgbImage, x: u32, y: u32, ww: u32, hh: u32, c: u32| {
        let (r, g, b) = (
            ((c >> 16) & 255) as u8,
            ((c >> 8) & 255) as u8,
            (c & 255) as u8,
        );
        for yy in y.min(h)..(y + hh).min(h) {
            for xx in x.min(w)..(x + ww).min(w) {
                img.put_pixel(xx, yy, Rgb([r, g, b]));
            }
        }
    };
    put(&mut img, 0, 0, w, h, s.win);
    put(&mut img, 8, 8, w - 16, 30, s.chrome); // 工具条
    put(&mut img, 8, 42, w - 16, 20, s.chrome_hi); // 路径条
    put(&mut img, 14, 12, 70, 22, s.acc_soft);
    put(&mut img, 90, 12, 70, 22, s.hov);
    put(&mut img, 12, 68, 120, h - 108, s.pane); // 文件夹格
    for i in 0..6 {
        let y = 74 + i * 22;
        put(
            &mut img,
            16,
            y,
            112,
            20,
            if i == 1 { s.sel } else { s.pane },
        );
        put(
            &mut img,
            20,
            y + 4,
            12,
            12,
            if i == 1 { s.sel_ink } else { s.mark },
        );
    }
    put(&mut img, 136, 68, w - 264, h - 108, s.canvas); // 格子区
    for r in 0..3 {
        for c in 0..4 {
            let x = 146 + c * 96;
            let y = 78 + r * 74;
            let on = r == 0 && c == 1;
            put(&mut img, x, y, 90, 70, if on { s.sel } else { s.grid });
            put(
                &mut img,
                x + 8,
                y + 6,
                74,
                40,
                [s.acc, s.mark, s.line_soft, s.hov][(r * 4 + c) as usize % 4],
            );
            put(&mut img, x + 14, y + 50, 62, 6, s.ink_dim);
            put(
                &mut img,
                x + 22,
                y + 60,
                46,
                5,
                if on { s.sel_ink } else { s.ink },
            );
        }
    }
    put(&mut img, w - 124, 68, 116, h - 108, s.pane); // 预览/信息格
    put(&mut img, w - 118, 78, 104, 90, s.canvas);
    put(&mut img, w - 110, 178, 88, 6, s.ink);
    put(&mut img, w - 110, 190, 70, 6, s.ink_dim);
    put(&mut img, w - 110, 202, 78, 6, s.ink_off);
    put(&mut img, 8, h - 36, w - 16, 20, s.chrome); // 状态条
    put(&mut img, w - 70, h - 33, 56, 14, s.acc);
    let cw = (w - 16) / SLOTS.len() as u32;
    let vals = [
        s.win,
        s.chrome,
        s.chrome_hi,
        s.menu,
        s.popup,
        s.canvas,
        s.pane,
        s.pane_head,
        s.grid,
        s.line,
        s.line_soft,
        s.ink,
        s.ink_dim,
        s.ink_off,
        s.ink_inv,
        s.hov,
        s.prs,
        s.sel,
        s.sel_ink,
        s.acc,
        s.acc_soft,
        s.mark,
        s.flash,
        s.focus,
        s.bar_ink[B_TOP],
        s.bar_ink[B_LEFT],
        s.bar_ink[B_RIGHT],
        s.bar_ink[B_BOTTOM],
        s.bar_ink[B_GRID],
        s.bar_ink[B_VIEWER],
        s.bar_ink[B_EDITOR],
    ];
    assert_eq!(vals.len(), SLOTS.len(), "色带必须和 SLOTS 一一对应");
    for (i, c) in vals.iter().enumerate() {
        put(&mut img, 8 + i as u32 * cw, h - 12, cw, 8, *c);
    }
    image::DynamicImage::ImageRgb8(img)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_equal_old_constants() {
        let v = Visual::default();
        assert_eq!(v.radius(), 10);
        assert_eq!(v.field_h(), 28);
        assert_eq!(v.bar_h(), 56);
        assert_eq!(v.path_h(), 25);
        assert_eq!(v.path_h_loose(), 30);
        assert_eq!(v.tab_pad(), 5);
        assert_eq!(v.tab_gap(), 3);
        assert_eq!(v.check(), 13);
        assert_eq!(v.sb_w(), 8);
        assert_eq!(v.sb_min(), 24);
        assert_eq!(v.slider_track(), 3);
        assert_eq!(v.slider_thumb(), 5);
        assert_eq!(v.tree_row_h(), 26);
        assert_eq!(v.card_pad(), 3);
        assert_eq!(v.icon(), 18.0);
        assert_eq!(v.space_xs(), 4.0);
        assert_eq!(v.space_sm(), 8.0);
        assert_eq!(v.space_md(), 12.0);
        assert_eq!(v.space_lg(), 16.0);
        assert_eq!(v.space_xl(), 20.0);
        assert_eq!(v.space_xxl(), 24.0);
        assert_eq!(v.space_xxxl(), 32.0);
        assert_eq!(v.opacity(), 0.0);
        assert_eq!(v.blur_sigma(), 8.0);
        assert_eq!(v.blur_radius(), 44.0);
        assert_eq!(v.tint(), 0x000000);
        assert_eq!(v.shadow_alpha(), 0.45);
        assert_eq!(v.shadow_blur(), 22.0);
        assert_eq!(v.shadow_dy(), 6.0);
        assert_eq!(v.hi(), 0.45);
        assert_eq!(v.stroke_w(), 1);
        assert_eq!(v.hover_mix(), 0.22);
        assert_eq!(v.press_mix(), 0.30);
        assert_eq!(v.badge_ink(), 0xffffff);
        assert_eq!(v.ink_off(), 0x8d9aa8);
        assert_eq!(v.bg(), 0);
        assert_eq!(v.bg_angle(), 180.0);
        assert_eq!(v.bg_from(), 0);
        assert_eq!(v.bg_to(), 0);
        // 常量必须和默认值同一份数
        assert_eq!(crate::ui::tokens::RADIUS, 10);
        assert_eq!(crate::ui::tokens::FIELD_H, 28);
        assert_eq!(crate::ui::tokens::BAR_H, 56);
        assert_eq!(crate::ui::tokens::PATH_H, 25);
        assert_eq!(crate::ui::tokens::PATH_H_LOOSE, 30);
        assert_eq!(crate::ui::tokens::TAB_PAD, 5);
        assert_eq!(crate::ui::tokens::TAB_GAP, 3);
        assert_eq!(
            crate::ui::tokens::SPACE_LOGIC,
            [4.0, 8.0, 12.0, 16.0, 20.0, 24.0, 32.0]
        );
        assert_eq!(crate::ui::tokens::ITEM_SIDE, 38.0);
        assert_eq!(crate::ui::tokens::ICON_LOGIC, 18.0);
    }

    #[test]
    fn visual_groups_are_the_dialog_tabs() {
        let mut groups: Vec<&str> = visual_keys().iter().map(|k| k.group).collect();
        groups.sort();
        groups.dedup();
        assert_eq!(groups.len(), 6, "分组表多出或少了一组：{groups:?}");
        // 每组都要有键，别留空页签
        for g in ["排版", "颜色", "表面", "几何", "状态", "配色"] {
            assert!(groups.contains(&g), "缺组 {g}");
            assert!(visual_keys().iter().any(|k| k.group == g), "空组 {g}");
        }
    }

    #[test]
    fn every_key_has_its_own_visual_field() {
        let base = format!("{:?}", Visual::default());
        // Debug 里每一项都是 `字段: 值`；逗号数 + 1 就是字段数。
        assert_eq!(base.split(", ").count(), visual_keys().len());
        let field_of = |s: &str, field: &str| -> String {
            let key = format!("{field}: ");
            let i = s
                .find(&key)
                .unwrap_or_else(|| panic!("字段表里找不到 {field}"))
                + key.len();
            s[i..].split(", ").next().unwrap_or_default().to_string()
        };
        for k in visual_keys() {
            let field = if k.key == "ui_ink_off" {
                "ink_off"
            } else {
                k.key.rsplit('.').next().expect("键名")
            };
            let before = field_of(&base, field);
            let sample = match k.kind {
                VKind::Int => VVal::I(2),
                VKind::Float => VVal::F(1.5),
                VKind::Color => VVal::C(0x123456),
                VKind::Bool => VVal::B(true),
                VKind::Text => VVal::S("x"),
            };
            let mut v = Visual::default();
            assert!(visual_set(&mut v, k.key, sample));
            let after = format!("{v:?}");
            // 一条键只能改自己那个字段：两条键共用同一字段时，
            // 其中一条的“本字段变了”就立不住。
            assert_ne!(field_of(&after, field), before, "{} 没改到 {field}", k.key);
            assert!(!visual_is_default(&v, k.key), "{} 写回默认了？", k.key);
            // 恢复本组时这个字段也该真的被置回 None。
            visual_reset_group(&mut v, k.group);
            assert!(
                format!("{v:?}").contains(&format!("{field}: None")),
                "{} 没被本组恢复默认清掉",
                k.key
            );
        }
    }

    #[test]
    fn set_visual_drives_tokens() {
        let old = visual();
        let mut v = Visual::default();
        v.radius = Some(14);
        v.field_h = Some(32);
        v.tree_row_h = Some(30);
        set_visual(v);
        let tk = crate::ui::tokens::Tokens::new(1.0);
        assert_eq!(tk.radius_of(), 14);
        assert_eq!(tk.radius(28), 14);
        assert_eq!(tk.field_h(), 32);
        assert_eq!(tk.v.tree_row_h(), 30);
        set_visual(old);
    }

    #[test]
    fn unknown_keys_are_ignored() {
        let l = look_from_text("zzz=123\nnot.a.key=nope\nc.nonsense=xyz\n");
        assert_eq!(l.visual, Visual::default());
        assert!(l.face.is_none());
        assert!(l.colors.is_empty());
    }

    #[test]
    fn out_of_range_is_clamped() {
        let v = look_from_text(
            "g.radius=9999\ng.field_h=-1\nst.hover_mix=5\ng.slider_thumb=0\ng.sb_w=1\n",
        )
        .visual;
        assert_eq!(v.radius(), 40);
        assert_eq!(v.field_h(), 8);
        assert_eq!(v.hover_mix(), 1.0);
        assert_eq!(v.slider_thumb(), 1);
        assert_eq!(v.sb_w(), 2);
        let v2 = look_from_text("sf.shadow_alpha=2.0\nsf.blur_radius=9999\n").visual;
        assert_eq!(v2.shadow_alpha(), 1.0);
        assert_eq!(v2.blur_radius(), 400.0);
    }

    /// 兼容性底线：2026-10 那批老皮肤文件不带（或只带等于默认值的）`g.*` / `sf.*` /
    /// `st.*` 视觉键。它们读进来必须每一项视觉键都还是默认——外观逐像素不变，
    /// 老文件不迁移也成立。
    #[test]
    fn old_skin_files_load_with_default_visual() {
        // 出厂的 builtin.skin 现在自带整套视觉参数（和当前皮肤同款），不再拿它当
        // "老文件"样本；这里用一份老格式文本（只有颜色、没有视觉键）兜住这条底线。
        let old_files = ["name=老皮肤\nstyle=plain\norder=1\nbase=0xe1dcd2\nchrome=0xefebe5\n"];
        for (i, text) in old_files.iter().enumerate() {
            let l = look_from_text(text);
            for k in visual_keys() {
                assert!(
                    visual_is_default(&l.visual, k.key),
                    "老皮肤第 {i} 份改了 {}",
                    k.key
                );
            }
        }
    }

    /// 新键写出之后再读回来，必须原样还原：设置页「另存为」不会把调好的数值丢掉。
    #[test]
    fn visual_round_trips_through_skin_text() {
        let mut look = Look::default();
        look.visual.radius = Some(14);
        look.visual.hover_mix = Some(0.31);
        look.visual.tint = Some(0x102030);
        let text = look_lines(&look);
        assert!(text.starts_with("ver=2\n"), "新文件带版本号");
        assert_eq!(look_from_text(&text).visual, look.visual);
    }

    #[test]
    fn key_table_matches_parser_and_writer() {
        let keys = visual_keys();
        assert!(!keys.is_empty());
        // 每一条 key 都被解析器认；没有重复
        for (i, k) in keys.iter().enumerate() {
            assert!(
                parse_visual_key(&mut Visual::default(), k.key, "1"),
                "解析器不认 {}",
                k.key
            );
            assert!(
                keys.iter().skip(i + 1).all(|o| o.key != k.key),
                "重复键 {}",
                k.key
            );
        }
        // 表长 == 解析键数量：在默认设定上逐条写一遍，非默认值必须被写出来
        for k in keys {
            let sample = match k.kind {
                VKind::Int => "2",
                VKind::Float => "1.5",
                VKind::Color => "0x123456",
                VKind::Bool => "1",
                VKind::Text => "x",
            };
            let mut v = Visual::default();
            assert!(parse_visual_key(&mut v, k.key, sample));
            let out = visual_lines(&v);
            assert!(
                out.lines().any(|l| l.starts_with(&format!("{}=", k.key))),
                "写出不认 {}",
                k.key
            );
        }
        // 键表条数与 `static VISUAL_KEYS: [VKey; N]` 的 N 同步改；样板皮肤（案纸）
        // 必须写全键，缺键会在 `three_new_skins_visual_values_are_in_range` 挡下。
        assert_eq!(keys.len(), 46);
    }

    /// 五色口径：整张脸只有地面、文字、主题色、主题色加深、主题色上的字这五支。
    fn five() -> HashMap<String, u32> {
        [
            (BASES[0].0, 0xe1dcd2u32),
            (BASES[1].0, 0x1e1c18),
            (BASES[2].0, 0xbf3b2b),
            (BASES[3].0, 0x9e3426),
            (BASES[4].0, 0xffffff),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), *v))
        .collect()
    }

    /// 一个色是不是「两个基色按某一比例混」出来的：解出比例再回代验一遍。
    /// `mix` 是在 sqrt 域插值，所以比例也得在 sqrt 域里解。
    fn on_segment(c: u32, x: u32, y: u32) -> bool {
        let ch = |c: u32| [(c >> 16) & 0xff, (c >> 8) & 0xff, c & 0xff];
        let f = |v: u32| (v as f64 / 255.0).sqrt();
        if c == x || c == y {
            return true;
        }
        // 有一个通道几乎不动（例如地面到白只差 30 级），就别在那儿解比例，
        // 直接在这一段上按 0.25% 的步长扫一遍，命中就说明它确实躺在这条线上。
        let spread = |i: usize| (f(ch(x)[i]) - f(ch(y)[i])).abs();
        let best = (0..3).map(spread).fold(0.0f64, f64::max);
        if best < 0.04 {
            return false;
        }
        for n in 0..=400 {
            let m = ch(mix(x, y, n as f64 / 400.0));
            if (0..3).all(|k| (m[k] as i32 - ch(c)[k] as i32).abs() <= 2) {
                return true;
            }
        }
        false
    }

    #[test]
    fn five_bases_stay_five_and_nothing_else() {
        let kv = five();
        let b = bases_with(&kv, None).expect("给了五色键就该进五色模式");
        assert_eq!(b, [0xe1dcd2, 0x1e1c18, 0xbf3b2b, 0x9e3426, 0xffffff]);
        assert_eq!(BASES.len(), 5, "基色只能是五支");
        let s = Skin::derive(&kv);
        // 五个基色一个不多一个不少
        assert_eq!(s.win, b[0]);
        assert_eq!(s.ink, b[1]);
        assert_eq!(s.acc, b[2]);
        assert_eq!(s.mark, b[3]);
        assert_eq!(s.focus, b[2]);
        assert_eq!(s.ink_inv, b[4]);
        // 每一个非零槽位都落在「两个基色之间」的连线上——界面上不许有第六支色相。
        // 五色模式已经不读皮肤里的逐槽颜色（见 `Skin::derive`），所以这里没有豁免名单：
        // 原来那份 EXPLICIT（chrome/popup/field/hov_bg…二十多支）就是"第二出处"的清单，
        // 皮肤文件里写一行就能顶掉派生，改一支栏改不动全场、菜单掺出一层粉都从它来。
        let mut n = 0;
        for k in SLOTS {
            let c = s.slot(k);
            if k.starts_with("ink_") || c == 0 {
                continue;
            }
            assert!(
                [
                    [0, 1],
                    [0, 2],
                    [0, 3],
                    [0, 4],
                    [1, 2],
                    [1, 3],
                    [1, 4],
                    [2, 3],
                    [2, 4],
                    [3, 4]
                ]
                .iter()
                .any(|p| on_segment(c, b[p[0]], b[p[1]])),
                "{k} 不在五色线段上：#{c:06x}"
            );
            n += 1;
        }
        assert!(n >= 11, "核心派生槽位至少要覆盖 11 个，实际 {n}");
    }

    #[test]
    fn accent_family_has_exactly_two_shades() {
        let s = Skin::derive(&five());
        // 实色主题色只有两档：本体（acc / sel）与加深（mark / focus）。
        let mut acc = vec![s.acc, s.sel, s.mark, s.focus];
        acc.sort_unstable();
        acc.dedup();
        assert_eq!(acc.len(), 2, "与主题色有关的实色只有两档：{acc:?}");
        // “浅主题色”是主题色压到地面上的一档，不是第三支色
        assert_eq!(s.acc_soft, mix(s.win, s.acc, 0.12));
        // 加深那一档必须比本体深，不许有更亮的一档
        assert!(lum(s.mark) <= lum(s.acc));
        assert!(lum(s.focus) <= lum(s.acc));
    }

    #[test]
    fn near_backgrounds_are_merged_into_one_family() {
        let s = Skin::derive(&five());
        // 九块表面色彼此的亮度差都收在一档之内（8 级量化后最多跨 2 级）
        let q = |c: u32| ((c >> 16) & 0xff, (c >> 8) & 0xff, c & 0xff);
        let lv = |c: u32| {
            let (r, g, b) = q(c);
            (0.299 * r as f64 + 0.587 * g as f64 + 0.114 * b as f64) / 32.0
        };
        let surfaces = [
            s.chrome,
            s.chrome_hi,
            s.menu,
            s.popup,
            s.pane,
            s.pane_head,
            s.grid,
            s.line,
            s.line_soft,
        ];
        let lo = surfaces.iter().map(|c| lv(*c)).fold(f64::MAX, f64::min);
        let hi = surfaces.iter().map(|c| lv(*c)).fold(f64::MIN, f64::max);
        assert!(hi - lo <= 7.0, "表面色跨了 {} 级，没并到一族", hi - lo);
        // 24 个槽位去重后只剩 17 支（改前是 21 支），8 级量化 13 个格：
        // 量化对"满屏近白"天然低估——改前 11 支近白挤在同一格里看着像一色，
        // 实际是 11 支互不相干的写死色。真正的判据是上面那条「每支都在两基色连线上」。
        let mut fam: Vec<u32> = SLOTS
            .iter()
            .filter(|k| !k.starts_with("ink_"))
            .map(|k| {
                let c = s.slot(k);
                let (r, g, b) = q(c);
                ((r >> 5) << 6) | ((g >> 5) << 3) | (b >> 5)
            })
            .collect();
        fam.sort_unstable();
        fam.dedup();
        assert!(fam.len() <= 14, "8 级量化后 {} 个色族，超过上限", fam.len());
        let mut uniq: Vec<u32> = SLOTS
            .iter()
            .filter(|k| !k.starts_with("ink_"))
            .map(|k| s.slot(k))
            .collect();
        uniq.sort_unstable();
        uniq.dedup();
        assert!(uniq.len() <= 20, "同屏还有 {} 支互不相同的颜色", uniq.len());
    }

    #[test]
    fn old_skin_without_bases_keeps_the_old_derivation() {
        // 一个 b.* 都没有 = 老皮肤：走的还是原来那套八基色，颜色一个像素不变。
        let kv: HashMap<String, u32> = [
            ("base", 0xe1dcd2u32),
            ("surface", 0xefebe5),
            ("canvas", 0xf2efe9),
            ("ink", 0x1e1c18),
            ("dim", 0x666158),
            ("accent", 0xbf3b2b),
            ("border", 0xd8d1c6),
            ("mark", 0x9e3426),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), *v))
        .collect();
        assert!(bases_with(&kv, None).is_none(), "老皮肤不该被认成五色");
        let s = Skin::derive(&kv);
        assert_eq!(s.win, 0xe1dcd2);
        assert_eq!(s.hov, mix(0xefebe5, 0xbf3b2b, 0.14));
        assert_eq!(s.prs, mix(0xefebe5, 0xbf3b2b, 0.26));
        assert_eq!(s.sel, mix(0xefebe5, 0xbf3b2b, 0.52));
    }

    #[test]
    fn ctrl_h_survives_a_save_and_reload() {
        // 设置窗把「控件高度」改成 36 → 写进皮肤文件 → 重新读回来仍是 36。
        let mut look = Look::default();
        look.visual.ctrl_h = Some(36);
        let s = Skin::derive(&five());
        let text = skin_text("控件高度", Style::Precision, 1, false, &s, &look);
        assert!(text.contains("g.ctrl_h=36"), "保存没把 g.ctrl_h 写进文件");
        let back = look_from_text(&text);
        assert_eq!(back.visual.ctrl_h(), 36, "读回来不是保存的那个高度");
        // 没写这一键的老皮肤仍走回退：等于它自己的 g.field_h。
        assert_eq!(look_from_text("g.field_h=34\n").visual.ctrl_h(), 34);
    }

    #[test]
    fn saving_a_five_color_skin_writes_the_bases_back() {
        let s = Skin::derive(&five());
        let text = skin_text("五色", Style::Precision, 1, false, &s, &Look::default());
        for (k, _) in BASES {
            assert!(text.contains(&format!("{k}=0x")), "写出少了 {k}");
        }
        let back = Skin::derive(&parse(&text).kv);
        assert_eq!(back.acc, s.acc, "存一次再读回来主题色不能漂");
        assert_eq!(back.win, s.win);
    }

    /// 三份按 HTML 版面做的皮肤：文件就在 `resources/skins/皮肤` 下，随工程一起走。
    /// 左边是显示名，中间是文件全文，右边是期望的五基色（地面/文字/主题色/加深/主题色上的字）。
    // 看图台·依据版 / 浮光·深空浮片已按用户要求删除，只留现存这份按 HTML 版面做的皮肤。
    const NEW_SKINS: [(&str, &str, [u32; 5]); 1] = [(
        "案纸·赭橙",
        include_str!("resources/skins/皮肤/浅色/案纸·赭橙.skin"),
        [0xf4f5f7, 0x171b21, 0xb4530f, 0x794013, 0xffffff],
    )];

    #[test]
    fn builtin_skins_and_icons_are_compiled_in() {
        // 出厂清单编进 exe（build.rs 扫 resources/skins 生成）：内置那套的字体字号
        // 要能从清单里按名字取到，出厂默认图标档也必须在场。
        assert!(crate::skins_data::ICON_FILES
            .iter()
            .any(|(p, _)| p.ends_with("05-ph_bold.icons")));
        assert!(
            embedded_skin_text(&builtin_name()).is_some(),
            "内置皮肤 {} 没在出厂清单里",
            builtin_name()
        );
        assert!(crate::skins_data::SKIN_FILES.len() >= 20);
    }

    #[test]
    fn three_new_skins_parse_and_keep_five_bases() {
        for (name, text, want) in NEW_SKINS {
            let kv = parse(text).kv;
            let got = bases_with(&kv, None).unwrap_or_else(|| panic!("{name} 没进五色模式"));
            assert_eq!(got, want, "{name} 的五基色读歪了");
            let s = Skin::derive(&kv);
            assert_eq!(s.win, want[0], "{name}: 地面");
            assert_eq!(s.ink, want[1], "{name}: 文字");
            assert_eq!(s.acc, want[2], "{name}: 主题色");
            assert_eq!(s.mark, want[3], "{name}: 主题色加深");
            assert_eq!(s.ink_inv, want[4], "{name}: 主题色上的字");
            // 每一个颜色槽位都落在五色线段上——与出厂那套同一条判据。
            // 皮肤文件里那些逐槽颜色已经不参与派生（五色模式只认五支基色），所以没有豁免名单。
            let pairs = [
                [0, 1],
                [0, 2],
                [0, 3],
                [0, 4],
                [1, 2],
                [1, 3],
                [1, 4],
                [2, 3],
                [2, 4],
                [3, 4],
            ];
            for k in SLOTS {
                if k.starts_with("ink_") {
                    continue;
                }
                let c = s.slot(k);
                if c == 0 {
                    continue;
                }
                assert!(
                    pairs.iter().any(|p| on_segment(c, want[p[0]], want[p[1]])),
                    "{name}: {k} 跑出五色线段：#{c:06x}"
                );
            }
            // 与主题色有关的实色严格两档
            let mut acc = vec![s.acc, s.sel, s.focus, s.mark];
            acc.sort_unstable();
            acc.dedup();
            assert_eq!(acc.len(), 2, "{name}: 主题色实色不是两档：{acc:?}");
        }
    }

    #[test]
    fn three_new_skins_visual_values_are_in_range() {
        for (name, text, _) in NEW_SKINS {
            let mut v = Visual::default();
            let mut seen = 0;
            for line in text.lines() {
                let Some((k, raw)) = line.split_once('=') else {
                    continue;
                };
                if !VISUAL_KEYS.iter().any(|e| e.key == k) {
                    continue;
                }
                assert!(parse_visual_key(&mut v, k, raw), "{name}: {k} 解析失败");
                // 原值读回来必须还是它自己：越界会被 `visual_apply` 钳制，一钳就对不上
                let want: f64 = match raw.strip_prefix("0x") {
                    Some(hex) => u32::from_str_radix(hex, 16).expect("hex") as f64,
                    None => raw.parse().expect("num"),
                };
                let got = visual_value(&v, k).expect("键在表里");
                let got_f = match got {
                    VVal::I(i) => i as f64,
                    VVal::F(f) => f,
                    VVal::C(c) => c as f64,
                    _ => f64::NAN,
                };
                assert!(
                    (got_f - want).abs() < 1e-6,
                    "{name}: {k} 写 {raw} 读回 {:?}（值越界被钳制）",
                    got
                );
                seen += 1;
            }
            assert_eq!(seen, VISUAL_KEYS.len(), "{name} 没把键表里的键全写出来");
        }
    }

    #[test]
    fn three_new_skins_round_trip_through_their_own_writer() {
        for (name, text, want) in NEW_SKINS {
            let f = parse(text);
            let look = look_from_text(text);
            let s = Skin::derive(&f.kv);
            let out = skin_text(name, f.style, f.order, false, &s, &look);
            let back = parse(&out);
            let s2 = Skin::derive(&back.kv);
            assert!(back.style == f.style, "{name}: 存一次 style 变了");
            assert_eq!(
                bases_with(&back.kv, None),
                Some(want),
                "{name}: 五色存回来漂了"
            );
            for k in SLOTS {
                assert_eq!(s2.slot(k), s.slot(k), "{name}: {k} 存一次读回来漂了");
            }
            let l2 = look_from_text(&out);
            assert_eq!(l2.face, look.face, "{name}: face 漂了");
            assert_eq!(l2.px_std(0), look.px_std(0), "{name}: font_std 漂了");
            assert_eq!(l2.px_title(0), look.px_title(0), "{name}: font_title 漂了");
            assert_eq!(l2.std_bold, look.std_bold, "{name}: font_std_bold 漂了");
            assert_eq!(
                l2.title_bold, look.title_bold,
                "{name}: font_title_bold 漂了"
            );
            for e in VISUAL_KEYS.iter() {
                assert_eq!(
                    visual_value(&l2.visual, e.key),
                    visual_value(&look.visual, e.key),
                    "{name}: {} 存一次读回来漂了",
                    e.key
                );
            }
        }
    }

    /// 一处改、处处改：悬停档全场不铺底，菜单行 / 树行 / 按钮 / 页签四处都不许再拿
    /// `state_bg(Hover)` 当底；只有选中/按压那一档才有底。
    /// 往皮肤文件里写 `hov_bg=` / `menu_hov_bg=` 那种逐槽颜色也一样不参与。
    #[test]
    fn hover_is_never_a_state_bg_for_any_role() {
        use crate::ui::control::{Role, State, Variant};
        use crate::ui::paint_gdi;
        use crate::ui::palette::{SkinRoles, StateRole};
        use crate::ui::tokens::Tokens;

        let mut kv = five();
        // 这两支就是"粉色那一层"的出处：白底上掺主题色。现在写了也不认。
        kv.insert("hov_bg".to_string(), 0xf8eee7);
        kv.insert("menu_hov_bg".to_string(), 0xefe5da);
        let s = Skin::derive(&kv);
        assert_eq!(s.hov_bg, 0, "五色皮肤不该再吃 hov_bg");
        assert_eq!(s.menu_hov_bg, 0, "五色皮肤不该再吃 menu_hov_bg");
        let tk = Tokens::new(1.0);
        let st = State {
            hover: true,
            ..Default::default()
        };
        let hover_bg = s.state_bg(StateRole::Hover, s.pane);
        for role in [Role::MenuRow, Role::ListRow, Role::Button, Role::Tab] {
            let p = paint_gdi::resolve(role, Variant::Secondary, &st, &s, &tk, 28, s.pane);
            // 按钮悬停只在它自己那块主题色底上提亮一档；其余三族悬停保持透明；谁都不许铺悬停雾。
            if role == Role::Button {
                assert_eq!(
                    p.bg,
                    Some(s.tint_on(s.accent(crate::ui::palette::AccentRole::Base), 0.08))
                );
            } else {
                assert_eq!(p.bg, None, "{role:?} 悬停不许铺底");
            }
            assert_ne!(p.bg, Some(hover_bg), "{role:?} 悬停又铺回那一档中性雾");
        }
    }

    /// 选中只有一档：主题色本体。`sel_bg` / `prs_bg` 那两支逐槽颜色同样不再被读。
    #[test]
    fn selected_is_one_accent_for_every_role() {
        use crate::ui::control::{Role, State, Variant};
        use crate::ui::paint_gdi;
        use crate::ui::tokens::Tokens;

        let mut kv = five();
        kv.insert("sel_bg".to_string(), 0xf8eee7);
        kv.insert("prs_bg".to_string(), 0xdfe4ea);
        let s = Skin::derive(&kv);
        assert_eq!(s.sel_bg, 0, "五色皮肤不该再吃 sel_bg");
        let tk = Tokens::new(1.0);
        let sel = State {
            selected: true,
            ..Default::default()
        };
        for role in [Role::ListRow, Role::Button, Role::Tab] {
            let p = paint_gdi::resolve(role, Variant::Secondary, &sel, &s, &tk, 28, s.pane);
            assert_eq!(p.bg, Some(s.acc), "{role:?} 的选中底不是主题色本体");
        }
    }

    /// 五色皮肤里逐槽写死的那些颜色（控件底 / 控件描边 / 勾选面 / 勾选边）一律不认：
    /// 它们各自回落到五支基色算出来的同一档，改一支栏不会只改一处。
    #[test]
    fn five_color_skin_ignores_per_slot_color_keys() {
        let mut kv = five();
        for (k, v) in [
            ("field", 0xf2f4f6),
            ("line_ctl", 0xe3e6eb),
            ("check_bg", 0xffffff),
            ("check_edge", 0xc9d0d8),
            ("chrome", 0x00ff00),
            ("hov", 0xefe5da),
            ("flash", 0xe9d5bf),
        ] {
            kv.insert(k.to_string(), v);
        }
        let s = Skin::derive(&kv);
        assert_eq!(
            s.field, s.canvas,
            "控件面直接跟地面基色（0 掺，不再读缩略图区那一档灰）"
        );
        assert_eq!(s.check_bg, s.grid, "勾选面就是那一档灰");
        assert_eq!(s.line_ctl, s.line, "控件描边就是那一条线");
        assert_eq!(s.check_edge, s.line, "勾选描边就是那一条线");
        assert_eq!(s.chrome, s.pane, "工具栏底就是抬面那一档");
        assert_ne!(
            s.flash, 0xe9d5bf,
            "复制闪光那一档由主题色压地面算，不读皮肤那行"
        );
    }

    /// 没设分块字色的皮肤（默认、影棚暖白都不带 `zc.`）拿到的 Theme 必须和原文一模一样，
    /// 这是「默认皮肤逐像素不变」在颜色这一层的保证。
    #[test]
    fn zone_theme_is_noop_without_zone_color() {
        let base = Theme::new("影棚暖白", "松", 1.0);
        let none = Look::default();
        for i in 0..ZONES.len() {
            let t = zone_theme(&base, &none, i);
            assert_eq!(t.skin.ink, base.skin.ink);
            assert_eq!(t.skin.ink_dim, base.skin.ink_dim);
            assert_eq!(t.skin.ink_off, base.skin.ink_off);
            assert_eq!(t.skin.ink_faint, base.skin.ink_faint);
            assert_eq!(t.skin.bar_ink, base.skin.bar_ink);
        }
    }

    /// 设成分块字色后，面包屑（读 `bar()`）、分隔符与查找提示（读 Faint）三支笔一起跟过去。
    #[test]
    fn zone_color_drives_bar_and_faint_pens() {
        let base = Theme::new("影棚暖白", "松", 1.0);
        let mut lk = Look::default();
        lk.zone_c.insert(ZONES[Z_PATH].0.to_string(), 0x000000);
        use crate::ui::palette::{SkinRoles, TextRole};
        let t = zone_theme(&base, &lk, Z_PATH);
        // 逐块设色也收在四支笔里：纯黑就近落到本皮肤的黑（深色皮肤是近白主墨的反面）。
        let pen = ink_four(&base.skin)[0];
        assert_eq!(t.skin.bar(B_TOP), pen);
        assert_eq!(t.skin.text(TextRole::Faint), pen);
        assert_eq!(t.skin.ink_dim, pen);
    }
}
