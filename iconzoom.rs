//! 悬停放大：全软件所有图标共用的一接口。
//!
//! 指针压到哪一枚，只有那一枚的图标原地长一档，同时在它旁边浮出一枚圆角气泡写它的
//! 名字。别的图标一颗像素都不动——不挤位、不撑栏、不把整条摊开。
//!
//! 用法（每扇窗在自己的状态里放一枚 [`Sheet`]）：
//! 1. 每帧开画前 `sheet.begin(dt)`；
//! 2. 鼠标消息用 `sheet.hit(x, y)` 问"指针压着哪一枚"，变了就起动画帧；
//! 3. 画每一枚图标时 `let (x, y, sz) = iconzoom::hook(...)`，拿返回的方块去画图标；
//! 4. 脏区带并上 `sheet.band()`，动画是否还要继续拍问 `sheet.busy()`。
//!
//! 方块是画的时候顺手记下的，所以命中区和画面上那枚永远严丝合缝，不用每个窗口再
//! 维护一份。窗口尺寸一变要 [`Sheet::drop_boxes`]，否则旧位置还挨得住点。
#![allow(unsafe_op_in_unsafe_fn)]

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{HDC, HFONT};
use windows::Win32::Graphics::Gdi::{DT_CENTER, DT_SINGLELINE, DT_VCENTER};

use crate::anim::{MOTION, ease_css, step_t, union_rect};
use crate::glass;
use crate::theme::{Skin, mix};
use crate::ui::paint_gdi;
use crate::ui::tokens::{Space, Tokens};

/// 图标放大到原边长的几倍。全软件就这一个数。
pub const ZOOM: f64 = 1.42;
/// 气泡到**图标方块**的缝（设计像素）。全软件就这一个数，上下左右都不再另算。
/// 2026-11-06：以前贴的是栏/胶囊的外沿，顶条比图标高出一圈，同样的缝看着更远；
/// 改成贴图标自身方块之后，上栏与下栏的视觉间距才真正一致。锚点统一后 2 太挤，
/// 按他实测再加 5 → 7。
pub const TIP_GAP: f64 = 7.0;

/// 气泡缝的**唯一入口**：上栏、下栏、左栏（以及查看窗/编辑窗的同一接口）都从这里取，
/// 不许任何调用点自己写偏移。
pub fn tip_gap(k: f64) -> i32 {
    (TIP_GAP * k).round() as i32
}
/// 气泡内衬：左右用间距 SM、上下用间距 XS（都取现成的间距档，不另造数值）。
/// 气泡大小 = 文字实测宽 + 左右内衬、字高 + 上下内衬。

/// 没有图标被压着。
pub const NONE: u64 = u64::MAX;

/// 分组：同一扇窗里几排图标各占一段，免得底坞第 3 枚和左栏第 3 枚撞成一个键。
pub const GRP_DOCK: u64 = 1;
pub const GRP_RAIL: u64 = 2;
pub const GRP_TITLE: u64 = 3;
pub const GRP_PATH: u64 = 4;
pub const GRP_TABS: u64 = 5;
pub const GRP_POP: u64 = 6;
pub const GRP_VDOCK: u64 = 7;
pub const GRP_ETOOL: u64 = 8;
pub const GRP_ERAIL: u64 = 9;

pub fn key(group: u64, id: u64) -> u64 {
    (group << 40) | id
}

/// 探针：`XSEE_HV_ICON=<组>:<命令号>` 把某一枚图标钉到"放大到底、名字已冒出"那一档。
/// 组号就是下面这些 `GRP_*`，命令号是那枚按钮自己的 id。
///
/// 为什么要有这一枚：挪真指针会抢用户的鼠标，往窗口贴 WM_MOUSEMOVE 又常常送不进
/// 自绘窗口，没有鼠标消息就没人起拍——只靠 `hot` 截出来永远是静止那一档。
/// 启动时读一次，之后每帧拿现成的键去比；不设环境变量就一次求值都不做。
pub fn pin_from_env() -> u64 {
    let Ok(v) = std::env::var("XSEE_HV_ICON") else { return NONE };
    let Some((g, id)) = v.split_once(':') else { return NONE };
    match (g.parse::<u64>(), id.parse::<u64>()) {
        (Ok(g), Ok(id)) => key(g, id),
        _ => NONE,
    }
}

/// 气泡落在图标块的哪一侧。下栏的图标往上冒字，顶条的往下，左栏的往右。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Above,
    Below,
    Right,
}

/// 一排图标的悬停进度 + 命中区 + 脏区带。一扇窗一枚。
pub struct Sheet {
    rows: Vec<Row>,
    boxes: Vec<(u64, RECT)>,
    band: Option<RECT>,
    /// 上一帧的带子：`begin` 清 band 时挪到这里不清丢。渲染侧（网格跳格）
    /// 在本帧 `hook` 重推之前就要读"上一帧扫到哪儿"，读的是这份。
    prev_band: Option<RECT>,
    dt: f64,
    /// 帧号：[`Sheet::begin`] 每帧加一。
    stamp: u64,
    /// 这一帧有没有哪一枚刚好落到位（0 或 1）。落位那一帧自己已经不算"在动"，
    /// 但最后一笔（气泡收干净）还得有人画——和左栏 `rail_settle` 是同一个坑。
    landed: bool,
    /// 唯一允许冒名字的那一枚。指针一换目标就立刻改指新的，旧气泡当帧消失，
    /// 不再等它慢慢淡出（否则两枚的气泡会同时挂在屏幕上）。
    tip: u64,
    /// 这一帧要冒的那一枚名字。`hook` 只把它记下来，不落笔——气泡不属于任何一栏，
    /// 必须等整窗（四栏、页签、正文、网格、菜单）都画完，由宿主在收尾处
    /// `draw_tip()` 统一画上去，否则后画的栏会把它压住（他 2026-11-07 报的）。
    pending_tip: Option<Tip>,
    /// 上一帧真正落过笔的那枚名字。局部帧只刷网格、不跑栏的时候（`hook` 一次都没调），
    /// 卡片底会把气泡那块盖掉；收尾处拿这一份补回来（他 2026-11-07 报的
    /// 「上栏图标的文字标签被缩略图框的底色挡住」）。
    held_tip: Option<Tip>,
}

/// 一枚待画的名字气泡：只存落笔所需的东西，`hook` 调用处的借用不用带出去。
#[derive(Clone)]
struct Tip {
    rect: RECT,
    name: String,
    font: HFONT,
    t: f64,
    // 气泡底就是菜单壳/四栏那一块面：`glass::of` 给的面（`sf.tint` + `sf.opacity` 真 alpha），
    // 圆角按气泡高度钳过。字色仍从这块面的色渐显到墨色。
    pane: glass::Pane,
    ink: u32,
}

// GDI 句柄是进程级的，这一枚只在 UI 线程写、在窗口自己的锁里读；和 `App`/`Ed`
// 一样补一个 `Send`，否则含 `HFONT` 的 `Sheet` 放不进 `Mutex`。
unsafe impl Send for Tip {}

struct Row {
    key: u64,
    t: f64,
    /// 这一枚的目标：指针压着 = true。`busy` 靠它判断"还没走到目标"，
    /// 不然刚被指上的那一枚还是 0，动画拍会以为什么都没在走、直接收摊。
    want: bool,
    /// 这一枚最后一次推进是哪一帧。同一帧里画两遍（部分重绘、或者 WM_PAINT 紧跟
    /// 动画拍）只许走一格，不然动画会按画了几遍就跑几倍快。
    stamp: u64,
}

impl Default for Sheet {
    fn default() -> Self {
        Sheet {
            rows: Vec::new(),
            boxes: Vec::new(),
            band: None,
            prev_band: None,
            dt: 0.0,
            landed: false,
            stamp: 0,
            tip: NONE,
            pending_tip: None,
            held_tip: None,
        }
    }
}

impl Sheet {
    /// 每一帧开画前叫一次：报上这一帧的时长，并清掉上一轮记下的带子。
    ///
    /// 脏区带不在 `step` 那头清——动画拍先读 `band()` 再调这里，顺序反了会把刚画出来的
    /// 那一笔抹掉，落位最后一帧就没人补，屏幕上停在半截气泡上（和左栏 `rail_settle` 同一个坑）。
    pub fn begin(&mut self, dt: f64) {
        self.dt = dt;
        self.prev_band = self.band.take();
        self.band = None;
        self.landed = false;
        self.pending_tip = None;
        self.stamp = self.stamp.wrapping_add(1);
    }

    /// 挂上"这一枚要被指了"。鼠标消息里调：行先建好，动画拍第一次问 `busy()` 就看得见它，
    /// 不用等画完第一帧。
    pub fn arm(&mut self, k: u64) {
        if k == NONE {
            // 指针离开所有图标：立刻收掉上一枚的名字。以前这里直接 return，
            // `tip` 留着旧键，旧气泡就跟着指针多挂几百毫秒（他 2026-11-07 报的
            //「移到下一枚时上一枚的文字提示还没消失」）。
            self.tip = NONE;
            self.held_tip = None;
            return;
        }
        // 目标一换，冒字权立刻转给新的这一枚：旧的那枚这一帧就不许再画气泡。
        // 上一枚的落定副本也一起作废，等新的这一枚 `hook` 重新记一份。
        self.tip = k;
        self.held_tip = None;
        let stamp = self.stamp;
        match self.rows.iter_mut().find(|r| r.key == k) {
            Some(r) => r.want = true,
            None => self.rows.push(Row { key: k, t: 0.0, want: true, stamp }),
        }
    }

    /// 这一枚走到哪了（已套 ease）。
    pub fn step(&mut self, k: u64, hot: bool) -> f64 {
        let dt = self.dt;
        let stamp = self.stamp;
        if hot {
            self.tip = k;
        }
        let i = match self.rows.iter().position(|r| r.key == k) {
            Some(i) => i,
            None => {
                self.rows.push(Row { key: k, t: 0.0, want: hot, stamp });
                self.rows.len() - 1
            }
        };
        let r = &mut self.rows[i];
        r.want = hot;
        let mut land = false;
        if r.stamp != stamp {
            r.stamp = stamp;
            let before = r.t;
            r.t = step_t(r.t, hot, dt, MOTION);
            land = (r.t == 0.0 || r.t == 1.0) && before != r.t;
            // 指针已经离开、这一枚也缩到底了：落定副本作废，免得只刷网格的帧
            // 把它补回屏幕上。
            if !hot && r.t == 0.0 && self.tip == k {
                self.tip = NONE;
                self.held_tip = None;
            }
        }
        if land {
            self.landed = true;
        }
        ease_css(r.t)
    }

    /// 当前最大的那一枚走到哪了。计步日志读它。
    pub fn peak(&self) -> f64 {
        self.rows.iter().fold(0.0f64, |m, r| m.max(r.t))
    }

    /// 还有没有要拍的帧：哪一枚还没走到自己的目标，或者上一帧刚落位。
    pub fn busy(&self) -> bool {
        self.landed
            || self.rows.iter().any(|r| (r.want && r.t < 1.0) || (!r.want && r.t > 0.0))
    }

    /// 这一帧是不是"悬停帧"：还有哪一枚压着/在放大，或者气泡还在。
    /// 主窗拿它决定这一帧走「从成品底图 `base` 拷回 + 只画元素」那条路。
    /// 和 [`Sheet::busy`] 的差别：落位那一帧 `landed` 已经清掉了，但行里
    /// 仍留着上一帧的进度，这里照样认——那一帧正是要把最后一块旧像素擦掉的。
    pub fn tail(&self) -> bool {
        self.tip != NONE
            || self.held_tip.is_some()
            || self.rows.iter().any(|r| r.t > 0.0)
    }

    /// 上一笔画的时候扫过的整块（放大到顶的图标块 ∪ 气泡）。动画拍算脏区读它。
    pub fn band(&self) -> Option<RECT> {
        self.band
    }

    /// 渲染侧用的带子：本帧 `hook` 还没跑时给上一帧的，跑过之后给本帧的。
    /// 网格跳格在 `paint_grid`（先于各栏的 `hook`）里读，拿到的是上一帧的
    /// 扫过区——正是"哪些格子被气泡/放大图标压着"的那一份。
    pub fn prev_band(&self) -> Option<RECT> {
        self.prev_band.or(self.band)
    }

    /// 每帧起笔前清掉上一帧记下的气泡。`begin()` 只在动画拍被调，整窗重绘
    /// （鼠标移动、滚动、缩略图到达）不一定经过它；不清的话，指针已经离开、
    /// 这一帧又没有 `hook` 记账，旧名字会被 `draw_tip()` 再画一遍。
    pub fn clear_tip(&mut self) {
        self.pending_tip = None;
    }

    /// 整窗收尾画名字气泡：四栏、页签、正文、网格、菜单全部画完之后再调这一下。
    ///
    /// 气泡不归任何一栏，不能在各栏自己的 `paint_*` 里顺手落笔——按「上栏 → 左右栏 → 下栏」
    /// 排层之后，上栏的气泡会被后画的右栏整块压掉（他 2026-11-07 报的）。
    /// 局部脏区/条带帧也一样：`hook` 已把气泡矩形并进 `band`，这里只按当前裁剪落笔，
    /// 带子以外的旧像素不动，带子以内重画一遍。
    pub unsafe fn draw_tip(&self, hdc: HDC) {
        if let Some(t) = &self.pending_tip {
            draw_tip(hdc, t);
        }
    }

    /// 收尾的**真正最后一笔**：本帧刚记下的优先；这一帧没跑栏（`hook` 一次没调，
    /// 比如只刷网格的那一帧），就把上一帧落定的那份补回来——否则卡片底/选中纱
    /// 已经把气泡那块盖掉，收尾不补，屏幕上就只剩框的底色（他 2026-11-07 报的
    /// 「上栏图标的文字标签被缩略图框的底色挡住」）。
    /// `r` 是本帧真正重画的范围；带子碰不到气泡就不补，免得在别的区域留旧字。
    pub unsafe fn draw_tip_keep(&self, hdc: HDC, r: &RECT) {
        if let Some(t) = &self.pending_tip {
            draw_tip(hdc, t);
        } else if let Some(t) = &self.held_tip {
            if overlap(&t.rect, r) {
                draw_tip(hdc, t);
            }
        }
    }

    /// 指针压着的那一枚。没有图标被压着返回 [`NONE`]。
    /// 后登记的优先：弹层压在底栏上面，就该先认弹层那一枚。
    pub fn hit(&self, x: i32, y: i32) -> u64 {
        self.boxes
            .iter()
            .rev()
            .find(|(_, r)| over(r, x, y))
            .map(|(k, _)| *k)
            .unwrap_or(NONE)
    }

    /// 探针用：把这一枚直接钉到"放大到底"那一档，不等动画帧。
    /// 自动化桌面里挪真指针常常收不到 WM_MOUSEMOVE，要截"某一枚正在放大 + 冒名字"
    /// 的样子只能这么截（和主窗 `XSEE_HV_DOCK` 那枚开关一个用途）。
    pub fn pin(&mut self, k: u64) {
        self.tip = k;
        let stamp = self.stamp;
        match self.rows.iter_mut().find(|r| r.key == k) {
            Some(r) => {
                r.t = 1.0;
                r.want = true;
                r.stamp = stamp;
            }
            None => self.rows.push(Row { key: k, t: 1.0, want: true, stamp }),
        }
    }

    /// 把某一枚的命中区改成调用方给的矩形。
    ///
    /// 接口默认按**放大后的图标方块**记命中区，图标占满整枚钮时那就够了；
    /// 图标只占钮中间一小块（窗钮、☰、顶条那四档都是）就不够——指针压在钮的
    /// 内沿上也该亮、该放大，不然那一圈按下去没反应。命中按整枚钮，放大仍按图标方块。
    pub fn hit_box(&mut self, k: u64, r: RECT) {
        self.remember(k, r);
    }

    /// 窗口尺寸一变：旧方块和旧进度全部作废。
    pub fn drop_boxes(&mut self) {
        self.boxes.clear();
        self.rows.clear();
        self.tip = NONE;
        self.held_tip = None;
    }

    fn remember(&mut self, k: u64, r: RECT) {
        match self.boxes.iter_mut().find(|(bk, _)| *bk == k) {
            Some(slot) => slot.1 = r,
            None => self.boxes.push((k, r)),
        }
    }

    fn push_band(&mut self, r: RECT) {
        union_rect(&mut self.band, r);
    }
}

fn over(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

/// 两块矩形有没有相交（收尾补画气泡时用）。
fn overlap(a: &RECT, b: &RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

/// 一枚图标这一帧的全部做工：推进它的悬停进度、把方块算大、需要时在它旁边画一枚
/// 名字气泡，并把这一帧可能扫到的整块记进脏区带。
///
/// `base` 是图标**静止时**的 `(x, y, 边长)`，返回值是这一帧该用的同一三元组。
/// 气泡贴的是**图标自身放大到顶的方块**（`maxbox`），不是任何栏/胶囊的外沿：
/// 各栏的板子比图标高出一圈，贴板沿会让同样的缝在不同栏里看着不一样远。
/// `room` 是气泡不许越出去的那一块（一般给窗口客户区）。
/// `name` 给空串就只放大、不冒名字——那一排的称呼另有出处（比如左栏摊开时的行内标签）。
pub unsafe fn hook(
    sh: &mut Sheet,
    hdc: HDC,
    skin: &Skin,
    grp: u64,
    id: u64,
    base: (i32, i32, i32),
    name: &str,
    font: HFONT,
    k: f64,
    side: Side,
    room: &RECT,
    hot: bool,
) -> (i32, i32, i32) {
    let kk = key(grp, id);
    let t = sh.step(kk, hot);
    let (x, y, sz) = base;
    let big = (sz as f64 * (1.0 + (ZOOM - 1.0) * t)).round() as i32;
    let nx = x - (big - sz) / 2;
    let ny = y - (big - sz) / 2;
    // 命中区按放大后那一档记：指针停在冒出来的那半截图标上也还算压着它。
    sh.remember(kk, RECT { left: nx, top: ny, right: nx + big, bottom: ny + big });
    if t <= 0.02 {
        return (nx, ny, big);
    }
    // 脏区带按**放大到顶**那一档记。气泡的宽只跟名字走、和进度无关，所以第一帧就把
    // 整块圈下来，后面每一帧的边都落在带子里头，不会露半截（同 `App::dock_max` 的办法）。
    let maxsz = (sz as f64 * ZOOM).round() as i32;
    let mx = x - (maxsz - sz) / 2;
    let my = y - (maxsz - sz) / 2;
    let maxbox = RECT { left: mx, top: my, right: mx + maxsz, bottom: my + maxsz };
    if name.is_empty() {
        sh.push_band(maxbox);
        return (nx, ny, big);
    }
    let br = place(&maxbox, name, hdc, font, k, side, room);
    // 脏区带永远把气泡这块圈上：目标换走、这一枚不再冒字的那一帧，旧的这块也得重画
    // 一次，否则屏幕上会留下上一枚的字。
    sh.push_band(union(maxbox, br));
    // 只有"当前被指着的那一枚"能冒字：指针从 A 挪到 B，A 的气泡当帧就消失，
    // 不用等它淡完，不会出现两枚气泡同时挂着的空档。
    if sh.tip == kk {
        // 只记账不落笔：气泡不属于任何一栏，得等整窗所有栏画完再由宿主统一画。
        // 气泡底与菜单壳、四栏、目录树**同一支**：`glass::of` 取 `sf.tint` 与
        // `sf.opacity` 的真 alpha，圆角按气泡高度钳一档；描边与字色同源。
        let mut pane = glass::of(skin, k);
        pane.radius = Tokens::new(k).radius(br.bottom - br.top);
        let tip = Tip {
            rect: br,
            name: name.to_string(),
            font,
            t,
            pane,
            ink: glass::pal(skin).ink,
        };
        // 落定副本：这一帧之后如果只刷网格（`hook` 一次没调），收尾处拿它补画，
        // 免得名字被后画的卡片底压住。
        sh.held_tip = Some(tip.clone());
        sh.pending_tip = Some(tip);
    }
    (nx, ny, big)
}

/// 气泡该摆在哪一块：横向钉在**图标**正中（指哪枚说哪枚），上/下/右一律贴
/// **图标放大到顶的方块**（`box_`），缝统一取 [`tip_gap`]。调用方不再传栏的外沿——
/// 各栏的板子比图标高出一圈，贴板沿会让上栏的标签比下栏看着远。
unsafe fn place(
    box_: &RECT,
    name: &str,
    hdc: HDC,
    font: HFONT,
    k: f64,
    side: Side,
    room: &RECT,
) -> RECT {
    let (tw, th) = text_sz(hdc, name, font);
    let tok = Tokens::new(k);
    let padx = tok.space(Space::Sm);
    let pady = tok.space(Space::Xs);
    let w = tw + padx * 2;
    let h = th + pady * 2;
    let gap = tip_gap(k);
    let (mut left, mut top) = match side {
        Side::Above => ((box_.left + box_.right) / 2 - w / 2, box_.top - gap - h),
        Side::Below => ((box_.left + box_.right) / 2 - w / 2, box_.bottom + gap),
        Side::Right => (box_.right + gap, (box_.top + box_.bottom - h) / 2),
    };
    // 别飞出窗口：挤不动就往里靠，不裁字。
    let lo = room.left + 2;
    left = left.clamp(lo, (room.right - 2 - w).max(lo));
    let tlo = room.top + 2;
    top = top.clamp(tlo, (room.bottom - 2 - h).max(tlo));
    RECT { left, top, right: left + w, bottom: top + h }
}

/// 一枚名字气泡。底走 **`glass::of` + `bar_face`**——与菜单壳、四栏、目录树
/// 字面同一个函数、同一条「糊影 + 色纱」链：颜色 `sf.tint`、浓淡 `sf.opacity`
/// （真 alpha，不写死 255，也不在这里预混实色）。外面再补一圈 1px 结构线
/// （`p.edge` ← `BorderRole::Control`，与菜单/对话框同一支），圆角与填充同半径
/// （全软件那一档、按气泡高度钳过）。字压在底上，淡入按进度从面色退到墨色。
///
/// 由宿主在整窗收尾处调用（见 [`Sheet::draw_tip`]），不跟着任何一栏排层。
unsafe fn draw_tip(hdc: HDC, t: &Tip) {
    glass::panel_face(hdc, &t.rect, &t.pane);
    if t.pane.edge != 0 {
        glass::border(hdc, &t.rect, t.pane.radius.max(1), t.pane.edge);
    }
    let mut rc = t.rect;
    draw_text(hdc, &mut rc, &t.name, mix(t.pane.tint, t.ink, t.t), t.font);
}

unsafe fn draw_text(hdc: HDC, r: &mut RECT, s: &str, c: u32, font: HFONT) {
    paint_gdi::text(hdc, r, s, c, font, DT_CENTER | DT_SINGLELINE | DT_VCENTER);
}

unsafe fn text_sz(hdc: HDC, s: &str, font: HFONT) -> (i32, i32) {
    // 气泡再小也得兜得住一枚字，所以这里给下限；"这段字多宽"本身由统一层回答。
    let (w, h) = paint_gdi::measure(hdc, s, font);
    (w.max(8), h.max(8))
}

fn union(a: RECT, b: RECT) -> RECT {
    RECT {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    }
}
