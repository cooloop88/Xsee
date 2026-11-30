// 每档每枚用的是上游哪个图标，名字记在 LICENSES/glyph-names.json；
// 许可与版权行见 THIRD-PARTY.md。
//
// 每个 Set 是一套开源图标库（MIT / ISC / Apache 2.0 / Unlicense，个别 CC BY 4.0）。
// 图形原样取自各库，路径已经摊平成运行时那套解析器认识的命令
// （M/L/H/V/C/S/A/Z），圆弧仍在，只是 Q/T 换成了三次贝塞尔。
//
// 这里只编译出厂默认那一套（Lucide）；整套的正式住处在 skins\图标\ 下，
// 一套一个 *.icons 文件，`cargo run --bin mkglyphs` 可以重新导出。
// 盘上的文件优先于编译进来的：同名 key 以文件为准。

/// 一段路径。fill 为真走实心填充，否则按 w（图标自己的网格单位）描边；
/// alpha 是库里的 opacity（双色档的第二层就是这么画的）。
pub struct Part {
    pub d: &'static str,
    pub fill: bool,
    pub even: bool,
    pub alpha: f32,
    pub w: f32,
    pub dx: f32,
    pub dy: f32,
}

pub struct Glyph {
    /// 这套图标的网格边长（24 / 16 / 20 / 256 …），画的时候按它换算笔宽和坐标。
    pub grid: f32,
    pub parts: &'static [Part],
}

#[derive(Clone)]
pub struct Set {
    pub key: &'static str,
    pub label: &'static str,
    /// 顺序固定：上一文件夹 / 下一文件夹 / 上一层 / 查找 / 编辑 / 移到 / 复制到 /
    /// 删除 / 属性 / 外观。（底坞那排已经不放 查找 / 外观 了，但图标库的槽位
    /// 顺序不动：菜单、右键和别的窗还在按这套槽取图。）
    pub glyphs: [Option<&'static Glyph>; 10],
    /// 十槽之外的**功能图标**，按名字挂在这一套上（底坞的截屏 / 画布 / 格式转换、
    /// ☰、视图四档）。文件里写 `[n=screenshot]` 一块。
    /// 为什么单开一格而不占十槽里的位子：那十槽的顺序被菜单、右键、别的窗一起按
    /// 下标取，动不得；功能图标要跟着主题换，就得有自己的名字。
    /// 这一套里没有某个名字时，调用方退回固定那一套（见 browse.rs 的 `named_icon`）。
    pub named: &'static [(&'static str, &'static Glyph)],
}

static G_LUCIDE_0: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 17.97 4.29 A 2 2 0 0 1 21 6 V 18 A 2 2 0 0 1 17.97 19.71 L 7.97 13.72 A 2 2 0 0 1 7.97 10.28 z M 3 20 V 4",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_LUCIDE_1: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 21 4 V 20 M 6.03 4.29 A 2 2 0 0 0 3 6 V 18 A 2 2 0 0 0 6.03 19.71 L 16.03 13.72 A 2 2 0 0 0 16.03 10.28 z",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_LUCIDE_2: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 5 12 L 12 5 L 19 12 M 12 19 V 5",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_LUCIDE_3: Glyph = Glyph {
    grid: 24.0,
    parts: &[
        Part {
            d: "M 21 21 L 16.66 16.66",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 3 11 A 8 8 0 1 0 19 11 A 8 8 0 1 0 3 11",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
    ],
};
static G_LUCIDE_4: Glyph = Glyph {
    grid: 24.0,
    parts: &[
        Part {
            d: "M 12 3 H 5 A 2 2 0 0 0 3 5 V 19 A 2 2 0 0 0 5 21 H 19 A 2 2 0 0 0 21 19 V 12",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 18.38 2.62 A 1 1 0 0 1 21.38 5.62 L 12.36 14.64 A 2 2 0 0 1 11.51 15.14 L 8.64 15.98 A 0.5 0.5 0 0 1 8.02 15.36 L 8.86 12.49 A 2 2 0 0 1 9.36 11.64 z",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
    ],
};
static G_LUCIDE_5: Glyph = Glyph {
    grid: 24.0,
    parts: &[
        Part {
            d: "M 2 9 V 5 A 2 2 0 0 1 4 3 H 7.9 A 2 2 0 0 1 9.59 3.9 L 10.4 5.1 A 2 2 0 0 0 12.07 6 H 20 A 2 2 0 0 1 22 8 V 18 A 2 2 0 0 1 20 20 H 4 A 2 2 0 0 1 2 18 V 17 M 2 13 H 12",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 9 16 L 12 13 L 9 10",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
    ],
};
static G_LUCIDE_6: Glyph = Glyph {
    grid: 24.0,
    parts: &[
        Part {
            d: "M 10 8 H 20 A 2 2 0 0 1 22 10 V 20 A 2 2 0 0 1 20 22 H 10 A 2 2 0 0 1 8 20 V 10 A 2 2 0 0 1 10 8 Z",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 4 16 C 2.9 16 2 15.1 2 14 V 4 C 2 2.9 2.9 2 4 2 H 14 C 15.1 2 16 2.9 16 4",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
    ],
};
static G_LUCIDE_7: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 10 11 V 17 M 14 11 V 17 M 19 6 V 20 A 2 2 0 0 1 17 22 H 7 A 2 2 0 0 1 5 20 V 6 M 3 6 H 21 M 8 6 V 4 A 2 2 0 0 1 10 2 H 14 A 2 2 0 0 1 16 4 V 6",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_LUCIDE_8: Glyph = Glyph {
    grid: 24.0,
    parts: &[
        Part {
            d: "M 2 12 A 10 10 0 1 0 22 12 A 10 10 0 1 0 2 12",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 12 16 V 12 M 12 8 H 12.01",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
    ],
};
static G_LUCIDE_9: Glyph = Glyph {
    grid: 24.0,
    parts: &[
        Part {
            d: "M 12 22 A 1 1 0 0 1 12 2 A 10 9 0 0 1 22 11 A 5 5 0 0 1 17 16 H 14.75 A 1.75 1.75 0 0 0 13.35 18.8 L 13.65 19.2 A 1.75 1.75 0 0 1 12.25 22 z",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 13 6.5 A 0.5 0.5 0 1 0 14 6.5 A 0.5 0.5 0 1 0 13 6.5",
            fill: true,
            even: false,
            alpha: 1.0,
            w: 0.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 13 6.5 A 0.5 0.5 0 1 0 14 6.5 A 0.5 0.5 0 1 0 13 6.5",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 17 10.5 A 0.5 0.5 0 1 0 18 10.5 A 0.5 0.5 0 1 0 17 10.5",
            fill: true,
            even: false,
            alpha: 1.0,
            w: 0.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 17 10.5 A 0.5 0.5 0 1 0 18 10.5 A 0.5 0.5 0 1 0 17 10.5",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 6 12.5 A 0.5 0.5 0 1 0 7 12.5 A 0.5 0.5 0 1 0 6 12.5",
            fill: true,
            even: false,
            alpha: 1.0,
            w: 0.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 6 12.5 A 0.5 0.5 0 1 0 7 12.5 A 0.5 0.5 0 1 0 6 12.5",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 8 7.5 A 0.5 0.5 0 1 0 9 7.5 A 0.5 0.5 0 1 0 8 7.5",
            fill: true,
            even: false,
            alpha: 1.0,
            w: 0.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 8 7.5 A 0.5 0.5 0 1 0 9 7.5 A 0.5 0.5 0 1 0 8 7.5",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
    ],
};
/// 编译进 exe 的出厂默认那一套（theme::DEFAULT_LAYOUT 指向的 key）：
/// 当前在用的那份 Phosphor 粗图标库，整份编进来。
/// 单独拷一个 exe、skins\图标\ 不在或认不出来时靠它顶住，版式菜单不至于空。
const BUILTIN_ICONS: &str = include_str!("resources/skins/图标/05-ph_bold.icons");

/// 解析编译进来的那一套；文件万一坏了就退回手写的 Lucide 线稿，
/// 界面不至于落到一枚图标都画不出来的地步。
fn builtin_default() -> Set {
    if let Some(s) = parse_set_text(BUILTIN_ICONS) {
        return s;
    }
    Set {
        key: "lucide",
        label: "Lucide · 线",
        glyphs: [
            Some(&G_LUCIDE_0),
            Some(&G_LUCIDE_1),
            Some(&G_LUCIDE_2),
            Some(&G_LUCIDE_3),
            Some(&G_LUCIDE_4),
            Some(&G_LUCIDE_5),
            Some(&G_LUCIDE_6),
            Some(&G_LUCIDE_7),
            Some(&G_LUCIDE_8),
            Some(&G_LUCIDE_9),
        ],
        named: &[],
    }
}

/// 全部可用的图标库：skins\图标\ 下的 *.icons 一套一个文件，按文件名开头的序号排；
/// 文件里没有出厂默认那套时把它插回去。进程内只装一次。
pub fn all() -> &'static [Set] {
    static ALL: std::sync::OnceLock<Vec<Set>> = std::sync::OnceLock::new();
    ALL.get_or_init(load_all)
}

fn load_all() -> Vec<Set> {
    let mut loaded: Vec<(u32, Set)> = Vec::new();
    let dir = crate::theme::skin_dir().join("图标");
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && p.extension().map(|x| x == "icons").unwrap_or(false))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    for p in files {
        let ord = p
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.split('-').next())
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(999);
        if let Some(s) = parse_set_file(&p) {
            if loaded.iter().any(|(_, e)| e.key == s.key) {
                continue;
            }
            loaded.push((ord, s));
        }
    }
    if !loaded
        .iter()
        .any(|(_, e)| e.key == crate::theme::DEFAULT_LAYOUT)
    {
        loaded.push((2, builtin_default()));
    }
    // 编译进 exe 的出厂图库（build.rs 扫 resources/skins/图标 生成）：盘上已有
    // 同 key 的那套以盘上的为准，内置只补缺。序号照旧从文件名前缀取。
    for (rel, text) in crate::skins_data::ICON_FILES {
        let stem = rel.rsplit(['/', '\\']).next().unwrap_or(rel);
        let ord = stem
            .split('-')
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(999);
        if let Some(s) = parse_set_text(text) {
            if loaded.iter().any(|(_, e)| e.key == s.key) {
                continue;
            }
            loaded.push((ord, s));
        }
    }
    loaded.sort_by_key(|(o, _)| *o);
    loaded.into_iter().map(|(_, s)| s).collect()
}

/// 一套一个文本文件：name= 菜单名，key= 偏好键，[0]..[9] 每枚一块，`[n=名字]` 是
/// 功能图标那一格（见 `Set::named`）；块里 g= 网格、p= 一笔
/// （路径|fill|even|alpha|笔宽|dx|dy）。解析不动就整份跳过。
fn parse_set_file(p: &std::path::Path) -> Option<Set> {
    let text = std::fs::read_to_string(p).ok()?;
    parse_set_text(&text)
}

/// 解析一份图库文本。盘上的 `.icons` 与编译进 exe 的那份走同一条，
/// 保证"盘上没有时用内置"和读盘得到的是同一套东西。
fn parse_set_text(text: &str) -> Option<Set> {
    let mut label = String::new();
    let mut key = String::new();
    let mut glyphs: [Option<&'static Glyph>; 10] = [None; 10];
    let mut named: Vec<(&'static str, &'static Glyph)> = Vec::new();
    let mut cur: Option<usize> = None;
    let mut cur_name: Option<String> = None;
    let mut grid = 24.0f32;
    let mut parts: Vec<Part> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            // 先把上一块的笔收尾再开新块：漏了这一步，前一块会被后一块的笔接着画进去。
            flush_block(
                &mut cur,
                &mut cur_name,
                grid,
                &mut parts,
                &mut glyphs,
                &mut named,
            );
            let inner = line[1..line.len() - 1].trim();
            if let Some(nm) = inner.strip_prefix("n=") {
                if !nm.is_empty() {
                    cur_name = Some(nm.to_string());
                }
            } else if let Ok(n) = inner.parse::<usize>() {
                if n < 10 {
                    cur = Some(n);
                }
            }
            grid = 24.0;
            continue;
        }
        if let Some(v) = line.strip_prefix("name=") {
            label = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("key=") {
            key = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("g=") {
            grid = v.trim().parse().unwrap_or(24.0);
        } else if let Some(v) = line.strip_prefix("p=") {
            let f: Vec<&str> = v.split('|').collect();
            if f.len() >= 7 {
                parts.push(Part {
                    d: Box::leak(f[0].trim().to_string().into_boxed_str()),
                    fill: f[1].trim() == "1",
                    even: f[2].trim() == "1",
                    alpha: f[3].trim().parse().unwrap_or(1.0),
                    w: f[4].trim().parse().unwrap_or(2.0),
                    dx: f[5].trim().parse().unwrap_or(0.0),
                    dy: f[6].trim().parse().unwrap_or(0.0),
                });
            }
        }
    }
    flush_block(
        &mut cur,
        &mut cur_name,
        grid,
        &mut parts,
        &mut glyphs,
        &mut named,
    );
    if key.is_empty() {
        return None;
    }
    if label.is_empty() {
        label = key.clone();
    }
    Some(Set {
        key: Box::leak(key.into_boxed_str()),
        label: Box::leak(label.into_boxed_str()),
        glyphs,
        named: Box::leak(named.into_boxed_slice()),
    })
}

/// 收尾一块：`[3]` 那一格落进 `glyphs`，`[n=screenshot]` 那一格落进 `named`。
fn flush_block(
    cur: &mut Option<usize>,
    cur_name: &mut Option<String>,
    grid: f32,
    parts: &mut Vec<Part>,
    glyphs: &mut [Option<&'static Glyph>; 10],
    named: &mut Vec<(&'static str, &'static Glyph)>,
) {
    if let Some(i) = cur.take() {
        glyphs[i] = take_glyph(grid, std::mem::take(parts));
        return;
    }
    if let Some(nm) = cur_name.take() {
        if let Some(g) = take_glyph(grid, std::mem::take(parts)) {
            named.push((Box::leak(nm.into_boxed_str()) as &'static str, g));
        }
    } else {
        parts.clear();
    }
}

fn take_glyph(grid: f32, parts: Vec<Part>) -> Option<&'static Glyph> {
    if grid <= 0.0 || parts.is_empty() {
        return None;
    }
    Some(Box::leak(Box::new(Glyph {
        grid,
        parts: Box::leak(parts.into_boxed_slice()),
    })))
}

impl Set {
    /// 这套主题里按名字取一枚功能图标（`[n=名字]` 那一格）。没有这个名字就返回 None，
    /// 由调用方退回固定那一套图形。
    pub fn glyph_named(&self, name: &str) -> Option<&'static Glyph> {
        self.named.iter().find(|(n, _)| *n == name).map(|(_, g)| *g)
    }
}

pub fn find(key: &str) -> Option<&'static Set> {
    all().iter().find(|s| s.key == key)
}

// ── 全进程当前图标库：四扇窗共用的取图入口 ─────────────────────────────────
// Set 与 Glyph 都是 &'static，用裸指针原子量做无锁读：画一帧要取几十次图标，
// 不值得为此上一把锁。宿主换版式时写一次，各窗口下一帧自然读到新的一套。
static CURRENT: std::sync::atomic::AtomicPtr<Set> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

/// 宿主换图标库时写一次；None = 还没挂上（退回内置那一套的场景由调用方自己兜）。
pub fn set_current(set: Option<&'static Set>) {
    let p = set.map_or(std::ptr::null_mut(), |s| s as *const Set as *mut Set);
    CURRENT.store(p, std::sync::atomic::Ordering::Relaxed);
}

/// 当前在用的图标库。
pub fn current() -> Option<&'static Set> {
    let p = CURRENT.load(std::sync::atomic::Ordering::Relaxed);
    if p.is_null() {
        None
    } else {
        Some(unsafe { &*p })
    }
}

/// 只问当前图标库里有没有这个具名槽，不退回固定表。
pub fn themed(name: &str) -> Option<&'static Glyph> {
    current().and_then(|s| s.glyph_named(name))
}

/// 统一取图链：当前图标库 → 固定 Tabler 表 → 调用方手绘兜底。
/// 四扇窗、菜单、对话框都从这一口取，换版式时才能整张脸一起换。
pub fn icon_named(name: &str) -> Option<&'static Glyph> {
    themed(name).or_else(|| crate::menuicons::named_fixed(name))
}

/// 同一条链，顺带带出落点（`pack`/`menuicons`/`hand`），给 XSEE_ICON_TRACE 用。
pub fn icon_named_route(name: &str) -> (Option<&'static Glyph>, &'static str) {
    if let Some(g) = themed(name) {
        return (Some(g), "pack");
    }
    if let Some(g) = crate::menuicons::named_fixed(name) {
        return (Some(g), "menuicons");
    }
    (None, "hand")
}

// ─────────────────────────────────────────────────────────────────────────────
// SVG 图标的绘制层。原来整段住在 bin/browse.rs 里，只有主窗口用得上；
// 画布窗（refwin）和悬浮图（floatwin）要补图标就必须共用同一份算法，
// 所以在这一层落地：几扇窗都调这里，路径解析和缓存也只有一份。
// ─────────────────────────────────────────────────────────────────────────────
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::OnceLock;

use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::*;

use crate::theme::{cref, mix};
/// SVG 路径 → 折线。设计稿里的 d 只用到 M/L/H/V/C/S/A/Z（含相对形式），
/// 弧线按 15° 采样，26px 的图标上看不出多边形。
fn svg_toks(d: &str) -> Vec<(char, f64)> {
    let b = d.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i] as char;
        if c.is_ascii_alphabetic() {
            out.push((c, 0.0));
            i += 1;
        } else if c.is_ascii_digit() || c == '.' || c == '-' {
            let st = i;
            if c == '-' {
                i += 1;
            }
            while i < b.len() && (b[i] as char).is_ascii_digit() {
                i += 1;
            }
            if i < b.len() && b[i] == b'.' {
                i += 1;
                while i < b.len() && (b[i] as char).is_ascii_digit() {
                    i += 1;
                }
            }
            out.push((' ', d[st..i].parse().unwrap_or(0.0)));
        } else {
            i += 1;
        }
    }
    out
}

fn arc_pts(
    out: &mut Vec<(f64, f64)>,
    p0: (f64, f64),
    rx: f64,
    ry: f64,
    large: bool,
    sweep: bool,
    p1: (f64, f64),
) {
    let ((x0, y0), (x1, y1)) = (p0, p1);
    if rx == 0.0 || ry == 0.0 {
        out.push(p1);
        return;
    }
    let (rx, ry) = (rx.abs(), ry.abs());
    let (dx, dy) = ((x0 - x1) / 2.0, (y0 - y1) / 2.0);
    let lam = dx * dx / (rx * rx) + dy * dy / (ry * ry);
    let (rx, ry) = if lam > 1.0 {
        let s = lam.sqrt();
        (rx * s, ry * s)
    } else {
        (rx, ry)
    };
    let num = (rx * rx * ry * ry - rx * rx * dy * dy - ry * ry * dx * dx).max(0.0);
    let den = rx * rx * dy * dy + ry * ry * dx * dx;
    let coef = if large != sweep { 1.0 } else { -1.0 } * (num / den.max(1e-12)).sqrt();
    let (cxp, cyp) = (coef * rx * dy / ry, coef * -ry * dx / rx);
    let (cx, cy) = ((x0 + x1) / 2.0 + cxp, (y0 + y1) / 2.0 + cyp);
    let ang = |ux: f64, uy: f64, vx: f64, vy: f64| {
        let dot = (ux * vx + uy * vy)
            / ((ux * ux + uy * uy).sqrt() * (vx * vx + vy * vy).sqrt()).max(1e-12);
        let mut a = dot.clamp(-1.0, 1.0).acos();
        if ux * vy - uy * vx < 0.0 {
            a = -a;
        }
        a
    };
    let th1 = ang(1.0, 0.0, (dx - cxp) / rx, (dy - cyp) / ry);
    let mut dth = ang(
        (dx - cxp) / rx,
        (dy - cyp) / ry,
        (-dx - cxp) / rx,
        (-dy - cyp) / ry,
    );
    if !sweep && dth > 0.0 {
        dth -= std::f64::consts::TAU;
    }
    if sweep && dth < 0.0 {
        dth += std::f64::consts::TAU;
    }
    let n = (dth.abs() / (std::f64::consts::PI / 12.0)).ceil().max(2.0) as usize;
    for k in 1..=n {
        let t = th1 + dth * k as f64 / n as f64;
        out.push((cx + rx * t.cos(), cy + ry * t.sin()));
    }
}

/// SVG 路径解析缓存：d 全是 &'static 字面量，键 (地址, 长度)。每帧几十枚图标
/// 不再逐枚重新拆字符串；命中即克隆一份小向量，开销纳秒级。
pub fn parse_path(d: &str) -> Vec<Vec<(f64, f64)>> {
    static C: OnceLock<Mutex<HashMap<(usize, usize), Vec<Vec<(f64, f64)>>>>> = OnceLock::new();
    let key = (d.as_ptr() as usize, d.len());
    let c = C.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(v) = c.lock().unwrap().get(&key) {
        return v.clone();
    }
    let v = parse_path_raw(d);
    let mut c = c.lock().unwrap();
    if c.len() > 4096 {
        c.clear();
    }
    c.insert(key, v.clone());
    v
}

fn parse_path_raw(d: &str) -> Vec<Vec<(f64, f64)>> {
    let t = svg_toks(d);
    let mut subs: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut cur: Vec<(f64, f64)> = Vec::new();
    let (mut cx, mut cy) = (0.0, 0.0);
    let (mut sx, mut sy) = (0.0, 0.0);
    let mut ctrl: Option<(f64, f64)> = None;
    let mut i = 0;
    let mut cmd = 'M';
    let num = |t: &[(char, f64)], i: &mut usize| -> f64 {
        let v = t.get(*i).map(|x| x.1).unwrap_or(0.0);
        *i += 1;
        v
    };
    while i < t.len() {
        if t[i].0 != ' ' {
            cmd = t[i].0;
            i += 1;
        }
        let rel = cmd.is_ascii_lowercase();
        let up = cmd.to_ascii_uppercase();
        let has = |t: &[(char, f64)], i: usize| t.get(i).map(|x| x.0 == ' ').unwrap_or(false);
        // Z 不吃参数，它后面紧跟的必然是下一个命令字母。这道"必须有数字"的闸要对 Z 放行，
        // 否则一条 d 里第一个 z 就把整串截断，四宫格只剩左上那一格。
        if up != 'Z' && !has(&t, i) {
            break;
        }
        match up {
            'M' => {
                let (mut x, mut y) = (num(&t, &mut i), num(&t, &mut i));
                if rel {
                    x += cx;
                    y += cy;
                }
                if !cur.is_empty() {
                    subs.push(std::mem::take(&mut cur));
                }
                cx = x;
                cy = y;
                (sx, sy) = (x, y);
                cur.push((x, y));
                cmd = if rel { 'l' } else { 'L' };
                ctrl = None;
            }
            'L' => {
                let (mut x, mut y) = (num(&t, &mut i), num(&t, &mut i));
                if rel {
                    x += cx;
                    y += cy;
                }
                cx = x;
                cy = y;
                cur.push((x, y));
                ctrl = None;
            }
            'H' => {
                let mut x = num(&t, &mut i);
                if rel {
                    x += cx;
                }
                cx = x;
                cur.push((cx, cy));
                ctrl = None;
            }
            'V' => {
                let mut y = num(&t, &mut i);
                if rel {
                    y += cy;
                }
                cy = y;
                cur.push((cx, cy));
                ctrl = None;
            }
            'C' | 'S' => {
                let (x1, y1) = if up == 'C' {
                    let (mut a, mut b) = (num(&t, &mut i), num(&t, &mut i));
                    if rel {
                        a += cx;
                        b += cy;
                    }
                    (a, b)
                } else {
                    ctrl.map(|(a, b)| (2.0 * cx - a, 2.0 * cy - b))
                        .unwrap_or((cx, cy))
                };
                let (mut x2, mut y2) = (num(&t, &mut i), num(&t, &mut i));
                let (mut x, mut y) = (num(&t, &mut i), num(&t, &mut i));
                if rel {
                    x2 += cx;
                    y2 += cy;
                    x += cx;
                    y += cy;
                }
                let (ox, oy) = (cx, cy);
                let n = ((x - ox).hypot(y - oy) * 0.5).clamp(6.0, 24.0) as usize;
                for k in 1..=n {
                    let t = k as f64 / n as f64;
                    let m = 1.0 - t;
                    let px = m * m * m * ox
                        + 3.0 * m * m * t * x1
                        + 3.0 * m * t * t * x2
                        + t * t * t * x;
                    let py = m * m * m * oy
                        + 3.0 * m * m * t * y1
                        + 3.0 * m * t * t * y2
                        + t * t * t * y;
                    cur.push((px, py));
                }
                ctrl = Some((x2, y2));
                cx = x;
                cy = y;
            }
            'A' => {
                let (rx, ry) = (num(&t, &mut i), num(&t, &mut i));
                let _rot = num(&t, &mut i);
                let lf = num(&t, &mut i) != 0.0;
                let sf = num(&t, &mut i) != 0.0;
                let (mut x, mut y) = (num(&t, &mut i), num(&t, &mut i));
                if rel {
                    x += cx;
                    y += cy;
                }
                arc_pts(&mut cur, (cx, cy), rx, ry, lf, sf, (x, y));
                cx = x;
                cy = y;
                ctrl = None;
            }
            'Z' => {
                if let Some(&f) = cur.first() {
                    if cur
                        .last()
                        .map(|p| (p.0 - f.0).abs() > 0.01 || (p.1 - f.1).abs() > 0.01)
                        .unwrap_or(true)
                    {
                        cur.push(f);
                    }
                }
                if !cur.is_empty() {
                    subs.push(std::mem::take(&mut cur));
                }
                (cx, cy) = (sx, sy);
                ctrl = None;
            }
            _ => break,
        }
    }
    if cur.len() > 1 {
        subs.push(cur);
    }
    subs
}

pub unsafe fn ibrush(hdc: HDC, col: u32) -> (HGDIOBJ, HGDIOBJ, HBRUSH) {
    let br = CreateSolidBrush(cref(col));
    let ob = SelectObject(hdc, HGDIOBJ(br.0));
    let op = SelectObject(hdc, GetStockObject(NULL_PEN));
    (ob, op, br)
}

pub unsafe fn irestore(hdc: HDC, ob: HGDIOBJ, op: HGDIOBJ, br: HBRUSH) {
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    let _ = DeleteObject(HGDIOBJ(br.0));
}

/// 按网格单位建一支圆头图标笔。建不出来就退回普通笔，宁可笔风不对也不画空。
pub unsafe fn icon_pen(w: f64, u: f64, col: u32) -> HPEN {
    let width = (w * u).round().max(1.0) as u32;
    let style = PEN_STYLE(PS_GEOMETRIC.0 | PS_ENDCAP_ROUND.0 | PS_JOIN_ROUND.0);
    let lb = LOGBRUSH {
        lbStyle: BS_SOLID,
        lbColor: cref(col),
        ..Default::default()
    };
    let pen = ExtCreatePen(style, width, &lb, None);
    if pen.0.is_null() {
        CreatePen(PS_GEOMETRIC, width as i32, cref(col))
    } else {
        pen
    }
}

/// 实心多边形填充。SVG 的 opacity 用 mix(col,bg) 现算，皮肤换了它跟着换。
/// `even` 对应 SVG 的 fill-rule：evenodd 走 ALTERNATE，其余走 WINDING。
pub unsafe fn fill_svg_rule(
    hdc: HDC,
    x: i32,
    y: i32,
    u: f64,
    col: u32,
    bg: u32,
    alpha: f64,
    even: bool,
    d: &str,
) {
    let c = if alpha >= 0.999 {
        col
    } else {
        mix(col, bg, 1.0 - alpha)
    };
    let old = SetPolyFillMode(hdc, if even { ALTERNATE } else { WINDING });
    // 一条 path 里的多个子路径必须一次交出去，孔洞才挖得出来：逐条 Polygon
    // 会把每个子路径都当成实心形单独填，实心档的“i”“齿轮孔”就全糊成一块饼。
    let mut pts: Vec<POINT> = Vec::new();
    let mut counts: Vec<i32> = Vec::new();
    for sub in parse_path(d) {
        if sub.len() < 3 {
            continue;
        }
        counts.push(sub.len() as i32);
        pts.extend(sub.iter().map(|(a, b)| POINT {
            x: x + (a * u).round() as i32,
            y: y + (b * u).round() as i32,
        }));
    }
    if !counts.is_empty() {
        let (ob, op, br) = ibrush(hdc, c);
        let _ = PolyPolygon(hdc, pts.as_ptr(), &counts);
        irestore(hdc, ob, op, br);
    }
    let _ = SetPolyFillMode(hdc, CREATE_POLYGON_RGN_MODE(old));
}

/// 内置图形沿用的填充口径：GDI 默认的 ALTERNATE，和以前的 Polygon 一模一样。
pub unsafe fn fill_svg(hdc: HDC, x: i32, y: i32, u: f64, col: u32, bg: u32, alpha: f64, d: &str) {
    fill_svg_rule(hdc, x, y, u, col, bg, alpha, true, d);
}

pub unsafe fn stroke_svg(hdc: HDC, x: i32, y: i32, u: f64, col: u32, w: f64, d: &str) {
    let pen = icon_pen(w, u, col);
    let op = SelectObject(hdc, HGDIOBJ(pen.0));
    let ob = SelectObject(hdc, GetStockObject(NULL_BRUSH));
    for pts in parse_path(d) {
        if pts.len() < 2 {
            continue;
        }
        let v: Vec<POINT> = pts
            .iter()
            .map(|(a, b)| POINT {
                x: x + (a * u).round() as i32,
                y: y + (b * u).round() as i32,
            })
            .collect();
        let _ = Polyline(hdc, &v);
    }
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    let _ = DeleteObject(HGDIOBJ(pen.0));
}

pub unsafe fn ell_svg(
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
    let c = if alpha >= 0.999 {
        col
    } else {
        mix(col, bg, 1.0 - alpha)
    };
    let (px, py, pr) = (
        x + (cx * u).round() as i32,
        y + (cy * u).round() as i32,
        (r * u).round().max(1.0) as i32,
    );
    let (ob, op, br) = ibrush(hdc, c);
    let _ = Ellipse(hdc, px - pr, py - pr, px + pr, py + pr);
    irestore(hdc, ob, op, br);
}

pub unsafe fn ell_stroke_svg(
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
    let (px, py, pr) = (
        x + (cx * u).round() as i32,
        y + (cy * u).round() as i32,
        (r * u).round().max(1.0) as i32,
    );
    let pen = icon_pen(w, u, col);
    let op = SelectObject(hdc, HGDIOBJ(pen.0));
    let ob = SelectObject(hdc, GetStockObject(NULL_BRUSH));
    let _ = Ellipse(hdc, px - pr, py - pr, px + pr, py + pr);
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    let _ = DeleteObject(HGDIOBJ(pen.0));
}

thread_local! {
    /// 图标抗锯齿瓷砖：键 = (图形地址, 边长, 墨色)。图标是静止的，同键只烘一次；
    /// 悬停/换肤的颜色尺寸组合有限，涨过上限整表丢掉重建（同文字瓷砖的口径）。
    static AA_TILES: std::cell::RefCell<HashMap<(usize, i32, u32), HBITMAP>> =
        std::cell::RefCell::new(HashMap::new());
    /// 手绘图标（编辑窗那套）的 AA 瓷砖，和 Glyph 那张分开，免得 key 撞地址段。
    static AA_DRAW_TILES: std::cell::RefCell<HashMap<(usize, i32, u32), HBITMAP>> =
        std::cell::RefCell::new(HashMap::new());
}

/// 烘一枚图标瓷砖：4× 超采样画进灰度覆盖图（GDI 还是那支笔，台阶缩到 1/4 像素），
/// 盒式平均缩回目标尺寸，边缘自带覆盖率，再按墨色预乘成 alpha 瓷砖。
/// 实心零件的 opacity 折进灰度，不再拿 bg 现混——叠在玻璃上也是对的。
unsafe fn aa_tile(hdc: HDC, g: &Glyph, sz: i32, col: u32) -> Option<HBITMAP> {
    const SS: i32 = 4;
    if sz <= 0 || sz > 256 {
        return None;
    }
    let key = (g as *const Glyph as usize, sz, col);
    if let Some(b) = AA_TILES.with(|m| m.borrow().get(&key).copied()) {
        return Some(b);
    }
    let big = sz * SS;
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: big,
            biHeight: -big,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut cover_bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let cover = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut cover_bits, None, 0).ok()?;
    if cover_bits.is_null() {
        let _ = DeleteObject(HGDIOBJ(cover.0));
        return None;
    }
    let mem = crate::glass::scratch_dc(hdc);
    let old = SelectObject(mem, HGDIOBJ(cover.0));
    {
        let px = cover_bits as *mut u32;
        for i in 0..(big * big) as usize {
            *px.add(i) = 0xff000000;
        }
    }
    let u = big as f64 / g.grid as f64;
    for p in g.parts {
        let px = (p.dx as f64 * u).round() as i32;
        let py = (p.dy as f64 * u).round() as i32;
        // 描边零件原本就不吃 opacity（paint 的描边支没传 alpha），只有实心零件折灰度。
        let gray = if p.fill {
            (p.alpha.clamp(0.0, 1.0) * 255.0).round() as u32
        } else {
            255
        };
        let gc = gray | (gray << 8) | (gray << 16);
        if p.fill {
            fill_svg_rule(mem, px, py, u, gc, 0, 1.0, p.even, p.d);
        } else {
            stroke_svg(mem, px, py, u, gc, p.w as f64, p.d);
        }
    }
    SelectObject(mem, old);
    let bmi_t = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biWidth: sz,
            biHeight: -sz,
            ..bmi.bmiHeader
        },
        ..Default::default()
    };
    let mut tile_bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let tile = match CreateDIBSection(Some(hdc), &bmi_t, DIB_RGB_COLORS, &mut tile_bits, None, 0) {
        Ok(t) if !tile_bits.is_null() => t,
        Ok(t) => {
            let _ = DeleteObject(HGDIOBJ(t.0));
            let _ = DeleteObject(HGDIOBJ(cover.0));
            return None;
        }
        Err(_) => {
            let _ = DeleteObject(HGDIOBJ(cover.0));
            return None;
        }
    };
    let (cr, cg, cb) = ((col >> 16) & 255, (col >> 8) & 255, col & 255);
    let src = cover_bits as *const u32;
    let dst = tile_bits as *mut u32;
    for ty in 0..sz {
        for tx in 0..sz {
            let mut sum = 0u32;
            for sy in 0..SS {
                for sx in 0..SS {
                    sum += *src.add(((ty * SS + sy) * big + tx * SS + sx) as usize) & 255;
                }
            }
            let a = (sum + 8) / (SS * SS) as u32;
            *dst.add((ty * sz + tx) as usize) = (a << 24)
                | (((cr * a + 127) / 255) << 16)
                | (((cg * a + 127) / 255) << 8)
                | ((cb * a + 127) / 255);
        }
    }
    let _ = DeleteObject(HGDIOBJ(cover.0));
    AA_TILES.with(|m| {
        let mut t = m.borrow_mut();
        if t.len() >= 512 {
            for (_, b) in t.drain() {
                let _ = DeleteObject(HGDIOBJ(b.0));
            }
        }
        t.insert(key, tile);
    });
    Some(tile)
}

/// 把任意手绘图形（编辑窗那套 `icon_sq`）烘成抗锯齿瓷砖再贴屏。
///
/// 和 `aa_tile` 同一套 4× 超采样 + 盒式平均 + 墨色预乘，只是把"按 Glyph.parts 画"
/// 换成调用方给的闭包。编辑窗的底坞图标原来是 `stroke_svg`/`fill_svg` 直画到屏幕 DC，
/// GDI 的 Polyline 没有抗锯齿、斜线圆弧一步一台阶，和别的窗口那套 AA 瓷砖比就发虚。
/// `draw(dc, u, gray)`：在 dc 的 [0,big] 方格上用 `gray`（灰度墨）把图形画一遍，
/// 实心零件把 opacity 折进 gray、描边用纯 gray，和 `aa_tile` 的灰度口径一致。
pub unsafe fn aa_draw(
    hdc: HDC,
    key: usize,
    x: i32,
    y: i32,
    sz: i32,
    col: u32,
    draw: impl FnOnce(HDC, f64, u32),
) -> bool {
    if let Some(b) = aa_bake_draw(hdc, key, sz, col, draw) {
        return crate::glass::scratch_blit(hdc, x, y, sz, sz, b);
    }
    false
}

/// `aa_draw` 的烘瓷砖部分，单独拿出来的目的是让不等边（果冻压扁）那档也能先烘一枚
/// 正方形 AA 瓷砖、再按 scratch_blit_box 拉伸贴过去，一样保住抗锯齿。
pub unsafe fn aa_bake_draw(
    hdc: HDC,
    key: usize,
    sz: i32,
    col: u32,
    draw: impl FnOnce(HDC, f64, u32),
) -> Option<HBITMAP> {
    const SS: i32 = 4;
    if sz <= 0 || sz > 256 {
        return None;
    }
    let key = (key, sz, col);
    if let Some(b) = AA_DRAW_TILES.with(|m| m.borrow().get(&key).copied()) {
        return Some(b);
    }
    let big = sz * SS;
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: big,
            biHeight: -big,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut cover_bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let cover = match CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut cover_bits, None, 0) {
        Ok(c) if !cover_bits.is_null() => c,
        Ok(c) => {
            let _ = DeleteObject(HGDIOBJ(c.0));
            return None;
        }
        Err(_) => return None,
    };
    let mem = crate::glass::scratch_dc(hdc);
    let old = SelectObject(mem, HGDIOBJ(cover.0));
    {
        let px = cover_bits as *mut u32;
        for i in 0..(big * big) as usize {
            *px.add(i) = 0xff000000;
        }
    }
    let u = big as f64 / 24.0; // 编辑窗 icon_sq 一律 24 网格
    draw(mem, u, 0x00ffffff);
    SelectObject(mem, old);

    let bmi_t = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biWidth: sz,
            biHeight: -sz,
            ..bmi.bmiHeader
        },
        ..Default::default()
    };
    let mut tile_bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let tile = match CreateDIBSection(Some(hdc), &bmi_t, DIB_RGB_COLORS, &mut tile_bits, None, 0) {
        Ok(t) if !tile_bits.is_null() => t,
        Ok(t) => {
            let _ = DeleteObject(HGDIOBJ(t.0));
            let _ = DeleteObject(HGDIOBJ(cover.0));
            return None;
        }
        Err(_) => {
            let _ = DeleteObject(HGDIOBJ(cover.0));
            return None;
        }
    };
    let (cr, cg, cb) = ((col >> 16) & 255, (col >> 8) & 255, col & 255);
    let src = cover_bits as *const u32;
    let dst = tile_bits as *mut u32;
    for ty in 0..sz {
        for tx in 0..sz {
            let mut sum = 0u32;
            for sy in 0..SS {
                for sx in 0..SS {
                    sum += *src.add(((ty * SS + sy) * big + tx * SS + sx) as usize) & 255;
                }
            }
            let a = (sum + 8) / (SS * SS) as u32;
            *dst.add((ty * sz + tx) as usize) = (a << 24)
                | (((cr * a + 127) / 255) << 16)
                | (((cg * a + 127) / 255) << 8)
                | ((cb * a + 127) / 255);
        }
    }
    let _ = DeleteObject(HGDIOBJ(cover.0));
    AA_DRAW_TILES.with(|m| {
        let mut t = m.borrow_mut();
        if t.len() >= 512 {
            for (_, b) in t.drain() {
                let _ = DeleteObject(HGDIOBJ(b.0));
            }
        }
        t.insert(key, tile);
    });
    Some(tile)
}

/// 按图标自带的网格把一枚 Glyph 画进 sz×sz 的方格里。工具栏和菜单共用这一份算法。
pub unsafe fn paint(hdc: HDC, g: &Glyph, x: i32, y: i32, sz: i32, col: u32, bg: u32) {
    // GDI 的 Polyline/Polygon 没有抗锯齿，斜线圆弧一步一个台阶（他 2026-11-09 报
    // 栏上图标锯齿）。改贴超采样瓷砖；烘不出来退回直画，宁可锯齿也不画空。
    if let Some(b) = aa_tile(hdc, g, sz, col) {
        if crate::glass::scratch_blit(hdc, x, y, sz, sz, b) {
            return;
        }
    }
    let u = sz as f64 / g.grid as f64;
    for p in g.parts {
        let px = x + (p.dx as f64 * u).round() as i32;
        let py = y + (p.dy as f64 * u).round() as i32;
        if p.fill {
            fill_svg_rule(hdc, px, py, u, col, bg, p.alpha as f64, p.even, p.d);
        } else {
            stroke_svg(hdc, px, py, u, col, p.w as f64, p.d);
        }
    }
}

/// 把一枚 Glyph 画进**不等边**的格子里：先按最长边烘一枚正方形瓷砖，再拉伸贴过去。
/// 果冻按压把图标挤宽压扁时走这里；长宽差几个像素，拉伸看不出来，瓷砖的 AA 也保住了。
/// 贴不动就退回正方形居中直画，宁可形状差一档也不画空。
pub unsafe fn paint_box(hdc: HDC, g: &Glyph, x: i32, y: i32, w: i32, h: i32, col: u32, bg: u32) {
    if w <= 0 || h <= 0 {
        return;
    }
    if w == h {
        paint(hdc, g, x, y, w, col, bg);
        return;
    }
    let sz = w.max(h);
    if let Some(b) = aa_tile(hdc, g, sz, col) {
        if crate::glass::scratch_blit_box(hdc, x, y, w, h, b, sz) {
            return;
        }
    }
    let m = w.min(h);
    paint(hdc, g, x + (w - m) / 2, y + (h - m) / 2, m, col, bg);
}

/// 手绘矢量图标画进不等边格子：给一支世界变换，把 `draw` 画的 w×w 正方形
/// （`draw` 收到的边长就是 w）纵向拉伸到 h。果冻按压那档手绘图标走这里；
/// 字形/文字不吃 GDI 变换，别拿它套。
pub unsafe fn vector_box(
    hdc: HDC,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    draw: impl FnOnce(HDC, i32, i32, i32),
) {
    if w <= 0 || h <= 0 {
        return;
    }
    if w == h {
        draw(hdc, x, y, w);
        return;
    }
    let saved = SaveDC(hdc);
    let _ = SetGraphicsMode(hdc, GM_ADVANCED);
    let xf = XFORM {
        eM11: 1.0,
        eM12: 0.0,
        eM21: 0.0,
        eM22: h as f32 / w as f32,
        eDx: x as f32,
        eDy: y as f32,
    };
    if SetWorldTransform(hdc, &xf).as_bool() {
        draw(hdc, 0, 0, w);
    } else {
        draw(hdc, x, y, w);
    }
    let _ = RestoreDC(hdc, saved);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_carries_all_new_named_slots() {
        let s = builtin_default();
        for n in [
            "cmd-270", "cmd-347", "menu-main", "top-tools", "ed-save", "view-slide", "rail-color",
            "ui-power", "dlg-folder",
        ] {
            assert!(s.glyph_named(n).is_some(), "出厂套缺 {n}");
        }
    }

    #[test]
    fn icon_named_route_prefers_pack_then_fixed_then_hand() {
        // 这几个断言共用进程级 CURRENT，放同一个测试里顺序跑，别拆成并行用例。
        let set: &'static Set = Box::leak(Box::new(builtin_default()));
        set_current(Some(set));

        let (g, route) = icon_named_route("cmd-270");
        assert!(g.is_some() && route == "pack", "主题有的名字应落 pack");

        let (g, route) = icon_named_route("trash");
        assert!(g.is_some() && route == "menuicons", "主题缺的名字应回退固定表");

        let (g, route) = icon_named_route("__no_such_icon__");
        assert!(g.is_none() && route == "hand", "两套都没有应落 hand");

        assert!(crate::menuicons::find(270).is_some(), "命令号也走同一条链");
        set_current(None);
    }
}
