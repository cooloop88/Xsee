//! 图标互动：全软件所有图标共用的一接口。
//!
//! 指针压到哪一枚，只有那一枚动起来，别的图标一颗像素都不动——不挤位、不撑栏、
//! 不把整条摊开。动法有六档（外观菜单「图标互动」选，全软件同一份，见 [`mode`]）：
//! 放大（原配，原地长一档）、磁吸浮起（跟手微移 + 上浮带影）、果冻按压（按下压扁、
//! 松手弹簧晃回）、立体倾斜（跟手倾角）、连锁弹跳（弹一下，波纹传给同排左右邻居）、
//! 橡皮筋拖拽（按住揪出来，松手弹回去）。六档都在旁边浮一枚圆角气泡写名字。
//!
//! 按住都有反馈，但各档的按法不一样：放大/连锁弹跳缩到 86%，磁吸把浮起收掉沉回栏上，
//! 倾斜朝指针倾得更狠，橡皮筋被捏住轻缩，果冻本来就是压扁。松手一律按同一条弹簧弹回。
//!
//! 用法（每扇窗在自己的状态里放一枚 [`Sheet`]）：
//! 1. 每帧开画前 `sheet.begin(dt)`；
//! 2. 鼠标消息用 `sheet.hit(x, y)` 问"指针压着哪一枚"，变了就起动画帧；
//!    移动时 `sheet.set_pt(x, y)` 报指针位置（磁吸/倾斜/橡皮筋跟手要用），按下/松手
//!    `sheet.press(k, x, y)` / `sheet.release()`（果冻、橡皮筋要用）；
//! 3. 画每一枚图标时 `let (x, y, w, h) = iconzoom::hook(...)`，拿返回的盒子去画图标
//!    （果冻那档长宽不等，字形走 `glyphs::paint_box`、矢量走 `glyphs::vector_box`）；
//! 4. 脏区带并上 `sheet.band()`，动画是否还要继续拍问 `sheet.busy()`。
//!
//! 方块是画的时候顺手记下的，所以命中区和画面上那枚永远严丝合缝，不用每个窗口再
//! 维护一份。窗口尺寸一变要 [`Sheet::drop_boxes`]，否则旧位置还挨得住点。
#![allow(unsafe_op_in_unsafe_fn)]

use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{DT_CENTER, DT_SINGLELINE, DT_VCENTER};
use windows::Win32::Graphics::Gdi::{HDC, HFONT};

use crate::anim::{MOTION, ease_css, step_t, union_rect};
use crate::glass;
use crate::theme::{Skin, mix};
use crate::ui::paint_gdi;
use crate::ui::tokens::{Space, Tokens};

/// 图标放大到原边长的几倍。全软件就这一个数。
pub const ZOOM: f64 = 1.42;

/// 图标互动六档。注册表 `icon_fx` 存的就是这个数；菜单、四扇窗都从这里取，
/// 不许任何调用点自己另记一份。**新档只能往后面加**：注册表里存的是这个下标。
pub const FX_ZOOM: u32 = 0;
pub const FX_MAGNET: u32 = 1;
pub const FX_JELLY: u32 = 2;
/// 立体倾斜：图标朝指针方向微缩、微挪，像被指针"看"了一下。
pub const FX_TILT: u32 = 3;
/// 连锁弹跳：被指那一枚弹一下，波纹沿同排左右各传三枚。
pub const FX_CHAIN: u32 = 4;
/// 橡皮筋拖拽：按住能把它揪出来一段，松手弹回原位。
pub const FX_RUBBER: u32 = 5;
/// 最后这一档的编号，读盘时拿它夹越界值。
const FX_LAST: u32 = FX_RUBBER;

/// `u32::MAX` = 还没读过盘。第一次问 [`mode`] 时现读注册表（独立入口的大图窗
/// 不吃主窗启动缓存），之后只认内存这一份；菜单换档走 [`set_mode`]。
static MODE: AtomicU32 = AtomicU32::new(u32::MAX);

/// 当前图标互动档。没设过就读注册表 `icon_fx`，没这条键退回连锁弹跳（出厂默认）。
pub fn mode() -> u32 {
    let m = MODE.load(Ordering::Relaxed);
    if m <= FX_LAST {
        return m;
    }
    let v = crate::theme::ui_num("icon_fx", FX_CHAIN).min(FX_LAST);
    // 读盘这几微秒里菜单可能已经换了档：只许从"没读过"翻成读到的，别盖掉新选择。
    let _ = MODE.compare_exchange(u32::MAX, v, Ordering::Relaxed, Ordering::Relaxed);
    MODE.load(Ordering::Relaxed)
}

/// 换图标互动档（外观菜单那六条）。落盘由宿主的偏好整存负责（`ui_items` 里有 `icon_fx`）。
pub fn set_mode(m: u32) {
    MODE.store(m.min(FX_LAST), Ordering::Relaxed);
}

/// 这一档要不要在指针挪动时接着拍帧：跟手的三档（磁吸/倾斜/橡皮筋）每动一下
/// 图标的样子都变，宿主不能用"悬停目标没换"当作不用重画。
pub fn tracks_pt() -> bool {
    matches!(mode(), FX_MAGNET | FX_TILT | FX_RUBBER)
}

// ── 磁吸浮起 / 果冻按压的效果数（2026-11-09 他点头的那份 HTML 示意是唯一出处）──

/// 磁吸：指针偏离图标中心多少，图标跟过去四分之一；横竖各最多 3 设计像素。
const MAG_PULL: f64 = 0.25;
const MAG_RANGE: f64 = 3.0;
/// 磁吸：浮起量（设计像素），影随进度往下长。
const MAG_LIFT: f64 = 2.0;
/// 果冻：悬停先微放大这一档；按下横向多挤出的比例（纵向同量收）。
const JELLY_HOVER: f64 = 0.06;
const JELLY_SQUASH: f64 = 0.18;
/// 果冻：按下压到底的行程时长（秒）。
const JELLY_PRESS: f64 = 0.07;
/// 果冻：松手弹簧的角频率与阻尼。首个回弹峰约在 0.12 秒（示意 380ms 那趟的 35% 处），
/// 晃两下衰减到看不见约半秒。
const JELLY_W: f64 = 26.0;
const JELLY_C: f64 = 8.0;
/// 果冻：形变锚点在图标高的 80% 处（示意 transform-origin 50% 80%），压扁时底脚不动。
const JELLY_ANCHOR: f64 = 0.8;

/// 按压回馈的行程与回弹弹簧：按住 70ms 走到头，松手按阻尼弹簧弹回（会轻微过冲）。
/// 行程时长和弹簧直接沿用果冻那三个数（同一条弹簧，不另造一份）。
/// 各档拿这 0→1 的按下进度按自己的互动方式表现（见 `hook` 各分支）：
/// 放大/连锁弹跳缩到 86%、磁吸把浮起收掉沉回栏上、倾斜倾得更狠、橡皮筋被捏住轻缩。
const PRESS_SHRINK: f64 = 0.14;
/// 磁吸：按下时往下沉多少（设计像素），像被按在栏上。
const MAG_SINK: f64 = 0.8;

/// 立体倾斜：按下时倾斜幅度加深的倍率，以及整体轻缩的比例。
const TILT_DEEP: f64 = 0.8;
const TILT_PRESS: f64 = 0.06;

/// 橡皮筋：按下被"捏住"时的轻缩比例（拖动时再按揪出量放大）。
const RUBBER_PRESS: f64 = 0.05;

/// 立体倾斜：指针偏到图标边缘时的收缩比例。示意是 ±13° 的真透视，GDI 只有仿射
/// 变换（正交投影下倾斜就是那根轴的余弦收缩），13° 的余弦 0.974 在 18px 图标里
/// 只差半像素，看不出来；这里按 26° 折算成 12%，配上朝指针的近距视差才读得出"在倾"。
const TILT_SQUASH: f64 = 0.12;
/// 立体倾斜：图标中心朝指针方向挪的近距离视差（设计像素）。
const TILT_SHIFT: f64 = 2.0;

/// 连锁弹跳：被指那一枚的弹幅（横/纵缩放的加减量）；波纹左右各传三枚，
/// 每远一格的振幅按 1.6 倍加一衰减（示意 `amp/(d*1.6+1)`）。
const CHAIN_AMP: f64 = 0.26;
const CHAIN_SPREAD: usize = 3;
/// 连锁弹跳：邻居之间隔多少秒起跳（示意 55ms/格）。
const CHAIN_STEP: f64 = 0.055;

/// 橡皮筋：跟手比例与最多能揪出多远（设计像素），拉满时放大这一档。
const RUBBER_PULL: f64 = 0.5;
const RUBBER_MAX: f64 = 15.0;
const RUBBER_GROW: f64 = 0.18;
/// 橡皮筋松手的回弹弹簧：约 0.6 秒过冲一次归零（示意 cubic-bezier(.34,1.56,.64,1)）。
const RUBBER_W: f64 = 15.0;
const RUBBER_C: f64 = 10.0;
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
    let Ok(v) = std::env::var("XSEE_HV_ICON") else {
        return NONE;
    };
    let Some((g, id)) = v.split_once(':') else {
        return NONE;
    };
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
    /// 指针现在的位置（窗口坐标）。磁吸/倾斜按它和图标中心的偏移跟手，橡皮筋按它
    /// 算拉出量；鼠标移动时由宿主 `set_pt` 报进来。
    pt: (i32, i32),
    /// 按下那一瞬间的指针位置。橡皮筋的拉出量是"现在"减"这里"。
    press_pt: (i32, i32),
    /// 最近一次画图报上来的界面缩放。松手时 `release` 没有 k，拿它把设备像素折回设计像素。
    k: f64,
    /// 正被按住的那一枚（果冻压扁它、橡皮筋揪住它）。松手 `release` 清掉。
    pressed: u64,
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
    /// 果冻的压扁量：+1 = 压到底（横挤 18%、纵收 18%），负数 = 回弹时竖向拉长。
    /// 按下朝 1 走，松手按阻尼弹簧晃回 0；只有果冻那档读它。
    q: f64,
    /// 压扁量的速度（弹簧积分用）。
    qv: f64,
    /// 连锁弹跳的振幅（这一轮这一枚弹多高）。0 = 没在弹。
    ca: f64,
    /// 连锁弹跳：触发之后已经走了多少秒。负数 = 还在排队（邻居延迟起跳）。
    ct: f64,
    /// 连锁弹跳：这一轮总共弹多久（秒，越远的邻居越长一点点）。
    cd: f64,
    /// 橡皮筋松手之后的回弹位移（设计像素）与速度；拖动中不用它，
    /// 按住时直接按指针现算（见 [`Sheet::rubber`]）。
    ox: f64,
    oy: f64,
    ovx: f64,
    ovy: f64,
    /// 按压回馈：0 = 原大，1 = 按到底（缩 [`PRESS_SHRINK`]）。所有档共用；
    /// 果冻那档自己压扁，不叠这一份。
    pz: f64,
    /// 按压回馈的速度（松手弹簧积分用）。
    pzv: f64,
}

impl Row {
    fn new(key: u64, t: f64, want: bool, stamp: u64) -> Row {
        Row {
            key,
            t,
            want,
            stamp,
            q: 0.0,
            qv: 0.0,
            ca: 0.0,
            ct: 0.0,
            cd: 0.0,
            ox: 0.0,
            oy: 0.0,
            ovx: 0.0,
            ovy: 0.0,
            pz: 0.0,
            pzv: 0.0,
        }
    }
}

impl Default for Sheet {
    fn default() -> Self {
        Sheet {
            rows: Vec::new(),
            boxes: Vec::new(),
            band: None,
            dt: 0.0,
            landed: false,
            stamp: 0,
            tip: NONE,
            pending_tip: None,
            held_tip: None,
            pt: (0, 0),
            press_pt: (0, 0),
            k: 1.0,
            pressed: NONE,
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
        self.band = None;
        self.landed = false;
        self.pending_tip = None;
        self.stamp = self.stamp.wrapping_add(1);
        // 连锁弹跳是一条固定时间线（触发 → 排队 → 弹完），不靠 step 的"往目标走"：
        // 这一拍把每一枚的计时往前推，走完了把振幅清掉（这一帧画的就是原样）。
        for r in &mut self.rows {
            if r.ca != 0.0 {
                r.ct += dt;
                if r.ct >= r.cd {
                    r.ca = 0.0;
                    r.ct = 0.0;
                }
            }
        }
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
        // 指针刚换到这一枚：连锁弹跳从它出发，同排左右按次序起波。
        if k != self.tip && mode() == FX_CHAIN {
            self.chain_fire(k);
        }
        // 目标一换，冒字权立刻转给新的这一枚：旧的那枚这一帧就不许再画气泡。
        // 上一枚的落定副本也一起作废，等新的这一枚 `hook` 重新记一份。
        self.tip = k;
        self.held_tip = None;
        let stamp = self.stamp;
        match self.rows.iter_mut().find(|r| r.key == k) {
            Some(r) => r.want = true,
            None => self.rows.push(Row::new(k, 0.0, true, stamp)),
        }
    }

    /// 连锁弹跳起波：同组的行按登记顺序（就是画的时候的排布顺序）算距离，
    /// 最近的这一枚弹幅最大，左右各传 [`CHAIN_SPREAD`] 枚，越远越轻、起跳越晚。
    fn chain_fire(&mut self, k: u64) {
        let grp = k >> 40;
        let members: Vec<usize> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.key >> 40 == grp)
            .map(|(i, _)| i)
            .collect();
        let Some(pos) = members.iter().position(|&i| self.rows[i].key == k) else {
            return;
        };
        for (p, &i) in members.iter().enumerate() {
            let d = p.abs_diff(pos);
            if d > CHAIN_SPREAD {
                continue;
            }
            let r = &mut self.rows[i];
            r.ca = if d == 0 {
                CHAIN_AMP
            } else {
                CHAIN_AMP / (d as f64 * 1.6 + 1.0)
            };
            r.cd = (420.0 + d as f64 * 20.0) / 1000.0;
            r.ct = -(d as f64 * CHAIN_STEP);
        }
    }

    /// 这一枚这一帧的连锁弹跳缩放 `(横, 纵)`：0~1 一路上按阻尼正弦弹一下，
    /// 前段撑大压扁、后段反过来晃一小下（对应示意里 .35 / .7 两个关键帧）。
    fn chain_scale(&self, k: u64) -> (f64, f64) {
        if mode() != FX_CHAIN {
            return (1.0, 1.0);
        }
        let Some(r) = self.rows.iter().find(|r| r.key == k) else {
            return (1.0, 1.0);
        };
        if r.ca == 0.0 || r.ct <= 0.0 {
            return (1.0, 1.0);
        }
        let p = (r.ct / r.cd).clamp(0.0, 1.0);
        let e = (-1.9 * p).exp();
        let s = (std::f64::consts::TAU * p).sin();
        (1.0 + r.ca * e * s, 1.0 - 0.7 * r.ca * e * s)
    }

    /// 这一枚这一帧的橡皮筋拉出量：按住时按指针现算（跟手，不打弹簧），
    /// 松手后读回弹状态。返回 `(x, y, 拉满比例)`，单位设计像素。
    fn rubber(&self, k: u64) -> (f64, f64, f64) {
        let kk = if self.k > 0.0 { self.k } else { 1.0 };
        if self.pressed == k {
            let (mut dx, mut dy) = (
                (self.pt.0 - self.press_pt.0) as f64 * RUBBER_PULL / kk,
                (self.pt.1 - self.press_pt.1) as f64 * RUBBER_PULL / kk,
            );
            let d = (dx * dx + dy * dy).sqrt();
            if d > RUBBER_MAX {
                dx *= RUBBER_MAX / d;
                dy *= RUBBER_MAX / d;
            }
            (dx, dy, d.min(RUBBER_MAX) / RUBBER_MAX)
        } else {
            let Some(r) = self.rows.iter().find(|r| r.key == k) else {
                return (0.0, 0.0, 0.0);
            };
            let d = (r.ox * r.ox + r.oy * r.oy).sqrt();
            (r.ox, r.oy, (d / RUBBER_MAX).min(1.0))
        }
    }

    /// 报指针现在的位置（窗口坐标）。磁吸那档每帧按它跟手，鼠标移动消息里调。
    pub fn set_pt(&mut self, x: i32, y: i32) {
        self.pt = (x, y);
    }

    /// 按下哪一枚（果冻压扁它、橡皮筋揪住它）。`(x, y)` 是按下那一瞬间的指针位置，
    /// 橡皮筋的拉出量从这里算。鼠标按下消息里调；别的档调了也没关系。
    pub fn press(&mut self, k: u64, x: i32, y: i32) {
        if k == NONE {
            return;
        }
        self.pressed = k;
        self.pt = (x, y);
        self.press_pt = (x, y);
    }

    /// 松手：被按的那一枚从当前压扁量按弹簧晃回 0（橡皮筋则记下拉到哪儿、走回弹弹簧）。
    /// 返回刚才是不是真有一枚被按着（宿主据此决定要不要起动画帧）。鼠标松手、以及
    /// "移动时发现左键已经不在按下"的兜底都走这里。
    pub fn release(&mut self) -> bool {
        let had = self.pressed != NONE;
        if had && mode() == FX_RUBBER {
            // 松手这一帧的高度就是屏幕上那枚被揪出去的样子：先按指针算出拉出量，
            // 记进行里交给弹簧往回弹，之后指针怎么动都不再影响它。
            let (ox, oy, _) = self.rubber(self.pressed);
            let key = self.pressed;
            let stamp = self.stamp;
            let i = match self.rows.iter().position(|r| r.key == key) {
                Some(i) => i,
                None => {
                    self.rows.push(Row::new(key, 0.0, false, stamp));
                    self.rows.len() - 1
                }
            };
            let r = &mut self.rows[i];
            r.ox = ox;
            r.oy = oy;
            r.ovx = 0.0;
            r.ovy = 0.0;
        }
        self.pressed = NONE;
        had
    }

    /// 现在是不是按住某一枚在拖。橡皮筋拖动中悬停目标没换，但图标跟着指针走，
    /// 每一帧都得重画——宿主拿它决定指针挪动时要不要接着拍。
    pub fn dragging(&self) -> bool {
        self.pressed != NONE
    }

    /// 这一枚的连锁弹跳是不是还没弹完（含排队中的邻居）。
    fn chain_live(&self, k: u64) -> bool {
        self.rows.iter().any(|r| r.key == k && r.ca != 0.0)
    }

    /// 这一枚的橡皮筋是不是还揪着 / 还在往回弹。
    fn rubber_live(&self, k: u64) -> bool {
        self.pressed == k
            || self
                .rows
                .iter()
                .any(|r| r.key == k && (r.ox != 0.0 || r.oy != 0.0 || r.ovx != 0.0 || r.ovy != 0.0))
    }

    /// 这一枚此刻的按压回馈量（画光晕那一层用）。只读，不推进——推进在 `step` 里，
    /// 所以宿主必须画完方块再来问，不然拿到的是上一帧的量。
    pub fn press_t(&self, k: u64) -> f64 {
        self.rows.iter().find(|r| r.key == k).map_or(0.0, |r| r.pz)
    }

    /// 这一枚走到哪了：返回 (悬停进度已套 ease, 果冻压扁量, 按压回馈量)。
    pub fn step(&mut self, k: u64, hot: bool) -> (f64, f64, f64) {
        let dt = self.dt;
        let stamp = self.stamp;
        if hot {
            self.tip = k;
        }
        let i = match self.rows.iter().position(|r| r.key == k) {
            Some(i) => i,
            None => {
                self.rows.push(Row::new(k, 0.0, hot, stamp));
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
            // 果冻弹簧：按下 70ms 压到底；松手阻尼弹簧晃回 0。只有果冻档推进它，
            // 别的档留着旧值不动（换回来还能接着晃）。
            if mode() == FX_JELLY {
                let (q0, v0) = (r.q, r.qv);
                if self.pressed == k {
                    r.q += (1.0 - r.q) * (dt / JELLY_PRESS).min(1.0);
                    if r.q > 0.995 {
                        r.q = 1.0;
                    }
                    r.qv = 0.0;
                } else if r.q != 0.0 || r.qv != 0.0 {
                    r.qv += (-JELLY_W * JELLY_W * r.q - JELLY_C * r.qv) * dt;
                    r.q += r.qv * dt;
                    if r.q.abs() < 0.005 && r.qv.abs() < 0.05 {
                        r.q = 0.0;
                        r.qv = 0.0;
                    }
                }
                // 弹簧刚停的那一帧也要补一笔（同悬停落位）：把最后一点形变擦干净。
                if (q0 != 0.0 || v0 != 0.0) && r.q == 0.0 && r.qv == 0.0 {
                    land = true;
                }
            }
            // 橡皮筋：松手之后按阻尼弹簧弹回原位（示意 cubic-bezier(.34,1.56,.64,1)
            // 那一下过冲）。按住的那一枚不在这里积分——它的位置直接跟指针现算。
            if mode() == FX_RUBBER
                && self.pressed != k
                && (r.ox != 0.0 || r.oy != 0.0 || r.ovx != 0.0 || r.ovy != 0.0)
            {
                let (ox0, oy0) = (r.ox, r.oy);
                r.ovx += (-RUBBER_W * RUBBER_W * r.ox - RUBBER_C * r.ovx) * dt;
                r.ovy += (-RUBBER_W * RUBBER_W * r.oy - RUBBER_C * r.ovy) * dt;
                r.ox += r.ovx * dt;
                r.oy += r.ovy * dt;
                if r.ox.abs() < 0.05 && r.oy.abs() < 0.05 && r.ovx.abs() < 1.0 && r.ovy.abs() < 1.0
                {
                    r.ox = 0.0;
                    r.oy = 0.0;
                    r.ovx = 0.0;
                    r.ovy = 0.0;
                }
                if (ox0 != 0.0 || oy0 != 0.0) && r.ox == 0.0 && r.oy == 0.0 {
                    land = true;
                }
            }
            // 按压回馈：所有档共用，果冻那档自己压扁就是它的回馈，不叠这一份。
            // 按住 70ms 缩到 86%，松手按和果冻同一条阻尼弹簧弹回（会轻微过冲）。
            if mode() != FX_JELLY {
                let (p0, v0) = (r.pz, r.pzv);
                if self.pressed == k {
                    r.pz += (1.0 - r.pz) * (dt / JELLY_PRESS).min(1.0);
                    if r.pz > 0.995 {
                        r.pz = 1.0;
                    }
                    r.pzv = 0.0;
                } else if r.pz != 0.0 || r.pzv != 0.0 {
                    r.pzv += (-JELLY_W * JELLY_W * r.pz - JELLY_C * r.pzv) * dt;
                    r.pz += r.pzv * dt;
                    if r.pz.abs() < 0.005 && r.pzv.abs() < 0.05 {
                        r.pz = 0.0;
                        r.pzv = 0.0;
                    }
                }
                if (p0 != 0.0 || v0 != 0.0) && r.pz == 0.0 && r.pzv == 0.0 {
                    land = true;
                }
            }
        }
        if land {
            self.landed = true;
        }
        (ease_css(r.t), r.q, r.pz)
    }

    /// 当前最大的那一枚走到哪了。计步日志读它。
    pub fn peak(&self) -> f64 {
        self.rows.iter().fold(0.0f64, |m, r| m.max(r.t))
    }

    /// 还有没有要拍的帧：哪一枚还没走到自己的目标，或者上一帧刚落位。
    pub fn busy(&self) -> bool {
        self.landed
            || self.rows.iter().any(|r| (r.want && r.t < 1.0) || (!r.want && r.t > 0.0))
            // 果冻：压着还没压到底、或者弹簧还在晃。压到底不动的那几帧不用拍。
            || (mode() == FX_JELLY
                && self.rows.iter().any(|r| {
                    if self.pressed == r.key {
                        r.q < 1.0
                    } else {
                        r.q != 0.0 || r.qv != 0.0
                    }
                }))
            // 连锁弹跳是一条到点就停的时间线（排队中的也算在动）。
            || (mode() == FX_CHAIN && self.rows.iter().any(|r| r.ca != 0.0))
            // 橡皮筋：松手后被揪出去的那一枚还在往回弹。
            || (mode() == FX_RUBBER
                && self.rows.iter().any(|r| {
                    self.pressed != r.key
                        && (r.ox != 0.0 || r.oy != 0.0 || r.ovx != 0.0 || r.ovy != 0.0)
                }))
            // 按压回馈：没压到底、或者松手还在弹回。
            || (mode() != FX_JELLY
                && self.rows.iter().any(|r| {
                    if self.pressed == r.key {
                        r.pz < 1.0
                    } else {
                        r.pz != 0.0 || r.pzv != 0.0
                    }
                }))
    }

    /// 这一帧是不是"悬停帧"：还有哪一枚压着/在放大，或者气泡还在。
    /// 主窗拿它决定这一帧走「从成品底图 `base` 拷回 + 只画元素」那条路。
    /// 和 [`Sheet::busy`] 的差别：落位那一帧 `landed` 已经清掉了，但行里
    /// 仍留着上一帧的进度，这里照样认——那一帧正是要把最后一块旧像素擦掉的。
    pub fn tail(&self) -> bool {
        self.tip != NONE
            || self.held_tip.is_some()
            || self.rows.iter().any(|r| r.t > 0.0)
            || (mode() == FX_JELLY && self.rows.iter().any(|r| r.q != 0.0 || r.qv != 0.0))
            || (mode() == FX_CHAIN && self.rows.iter().any(|r| r.ca != 0.0))
            || (mode() == FX_RUBBER && self.rows.iter().any(|r| r.ox != 0.0 || r.oy != 0.0))
            || (mode() != FX_JELLY && self.rows.iter().any(|r| r.pz != 0.0 || r.pzv != 0.0))
    }

    /// 上一笔画的时候扫过的整块（放大到顶的图标块 ∪ 气泡）。动画拍算脏区读它。
    pub fn band(&self) -> Option<RECT> {
        self.band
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
            None => self.rows.push(Row::new(k, 1.0, true, stamp)),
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
        self.pressed = NONE;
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

/// 一枚图标这一帧的全部做工：推进它的悬停进度（和果冻弹簧）、按当前互动档算出
/// 这一帧该用的盒子、需要时在它旁边画一枚名字气泡，并把这一帧可能扫到的整块记进脏区带。
///
/// `base` 是图标**静止时**的 `(x, y, 边长)`，返回值是这一帧该用的 `(x, y, 宽, 高)`
/// 四元组；放大与磁吸长宽相等，果冻、倾斜、连锁弹跳、橡皮筋各按自己的形变给长宽。
/// 气泡贴的是**图标自身效果最满的方块**（`maxbox`），不是任何栏/胶囊的外沿：
/// 各栏的板子比图标高出一圈，贴板沿会让同样的缝在不同栏里看着不一样远。
/// `room` 是气泡不许越出去的那一块（一般给窗口客户区）。
/// `name` 给空串就只动图标、不冒名字——那一排的称呼另有出处（比如左栏摊开时的行内标签）。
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
) -> (i32, i32, i32, i32) {
    let kk = key(grp, id);
    // 记下这一帧的界面缩放：松手消息里没有 k，`release` 要把设备像素折回设计像素。
    sh.k = k;
    let (t, q, pz) = sh.step(kk, hot);
    let (x, y, sz) = base;
    let fx = mode();
    // 这一帧的盒子 + 效果最大能扫到的方块（脏区、命中、气泡锚点都用它）。
    let (nx, ny, w, h, maxbox) = match fx {
        FX_MAGNET => {
            // 跟手：指针离开图标中心多少，图标朝它挪四分之一（封顶 ±3k），再整体浮起 2k。
            // 按下时浮起和跟手全收、还往下沉一点（像被按回栏上），松手再浮起来。
            let up = (t - pz).max(0.0);
            let cx = x + sz / 2;
            let cy = y + sz / 2;
            let lim = MAG_RANGE * k;
            let dx = ((sh.pt.0 - cx) as f64 * MAG_PULL).clamp(-lim, lim) * up;
            let dy = ((sh.pt.1 - cy) as f64 * MAG_PULL).clamp(-lim, lim) * up - MAG_LIFT * k * up
                + MAG_SINK * k * pz;
            let m = ((MAG_RANGE + MAG_LIFT) * k).ceil() as i32 + 1;
            // 影往下再长 drop（≤3k），m 已经把它包在里面。
            let mb = RECT {
                left: x - m,
                top: y - m,
                right: x + sz + m,
                bottom: y + sz + m,
            };
            (x + dx.round() as i32, y + dy.round() as i32, sz, sz, mb)
        }
        FX_JELLY => {
            // 悬停先微放大；压扁量 q 把横向挤宽、纵向收窄，锚点在图标高的 80% 处
            // （示意 transform-origin 50% 80%）：压下去底脚不动，看着像坐实了一下。
            let hs = 1.0 + JELLY_HOVER * t;
            let w = (sz as f64 * hs * (1.0 + JELLY_SQUASH * q)).round() as i32;
            let h = (sz as f64 * hs * (1.0 - JELLY_SQUASH * q)).round() as i32;
            let ax = x + sz / 2;
            let ay = y + (sz as f64 * JELLY_ANCHOR).round() as i32;
            // 最大形状：压到底（横最宽）与回弹峰（纵最高，约 -0.62 振幅，按 0.7 留余量）并集。
            let mw = (sz as f64 * hs * (1.0 + JELLY_SQUASH)).ceil() as i32;
            let mh = (sz as f64 * hs * (1.0 + JELLY_SQUASH * 0.7)).ceil() as i32;
            let mtop = ay - (mh as f64 * JELLY_ANCHOR).round() as i32;
            let mb = RECT {
                left: ax - mw / 2,
                top: mtop,
                right: ax - mw / 2 + mw,
                bottom: mtop + mh,
            };
            (
                ax - w / 2,
                ay - (h as f64 * JELLY_ANCHOR).round() as i32,
                w,
                h,
                mb,
            )
        }
        FX_TILT => {
            // 立体倾斜：GDI 没有透视，"绕轴转"只能折算成正交投影下的余弦收缩——
            // 指针偏到哪一侧，那一侧的轴就缩一点；再整体朝指针挪一点（近距视差）。
            // 偏到图标边缘缩 12%，配合 2k 的位移，读起来就是朝指针那头倾了一下。
            // 按下时朝指针那头倾得更狠、再挪近一点、整体轻缩一档，像被压住了一角。
            let cx = x as f64 + sz as f64 / 2.0;
            let cy = y as f64 + sz as f64 / 2.0;
            let half = (sz as f64 / 2.0).max(1.0);
            let deep = 1.0 + TILT_DEEP * pz;
            let lx = ((sh.pt.0 as f64 - cx) / half).clamp(-1.0, 1.0) * t * deep;
            let ly = ((sh.pt.1 as f64 - cy) / half).clamp(-1.0, 1.0) * t * deep;
            let ps = 1.0 - TILT_PRESS * pz;
            let w = (sz as f64 * (1.0 - TILT_SQUASH * lx.abs()) * ps).round() as i32;
            let h = (sz as f64 * (1.0 - TILT_SQUASH * ly.abs()) * ps).round() as i32;
            let ax = cx + lx * TILT_SHIFT * k;
            let ay = cy + ly * TILT_SHIFT * k;
            let m = (TILT_SHIFT * (1.0 + TILT_DEEP) * k).ceil() as i32 + 2;
            let mb = RECT {
                left: x - m,
                top: y - m,
                right: x + sz + m,
                bottom: y + sz + m,
            };
            (
                (ax - w as f64 / 2.0).round() as i32,
                (ay - h as f64 / 2.0).round() as i32,
                w,
                h,
                mb,
            )
        }
        FX_CHAIN => {
            // 连锁弹跳：横纵各自缩放的阻尼正弦（见 `chain_scale`），始终居中。
            // 按下时被指的那一枚缩到 86%（示意方案五的按下档），松手弹回。
            let (sx, sy) = sh.chain_scale(kk);
            let ps = 1.0 - PRESS_SHRINK * pz;
            let w = (sz as f64 * sx * ps).round() as i32;
            let h = (sz as f64 * sy * ps).round() as i32;
            let m = (sz as f64 * CHAIN_AMP).ceil() as i32 + 1;
            let mb = RECT {
                left: x - m,
                top: y - m,
                right: x + sz + m,
                bottom: y + sz + m,
            };
            (x + (sz - w) / 2, y + (sz - h) / 2, w, h, mb)
        }
        FX_RUBBER => {
            // 橡皮筋：揪得多远就挪多远、同时长大一档；松手后由弹簧把它送回去。
            // 按下先被"捏住"轻缩一档，拖动时再按揪出量放大。
            let (ox, oy, pull) = sh.rubber(kk);
            let grow = (1.0 + RUBBER_GROW * pull) * (1.0 - RUBBER_PRESS * pz);
            let w = (sz as f64 * grow).round() as i32;
            let h = w;
            let dx = (ox * k).round() as i32;
            let dy = (oy * k).round() as i32;
            // 最远能揪 [`RUBBER_MAX`]，再带上拉满时长大的那一圈。
            let m = ((RUBBER_MAX + sz as f64 * RUBBER_GROW / 2.0) * k).ceil() as i32 + 2;
            let mb = RECT {
                left: x - m,
                top: y - m,
                right: x + sz + m,
                bottom: y + sz + m,
            };
            (x + (sz - w) / 2 + dx, y + (sz - h) / 2 + dy, w, h, mb)
        }
        _ => {
            // 放大（原配）：原地长一档，居中。按下时在这一档的基础上再收回去
            // （示意方案三/五的 `:active scale(.86)`），松手弹回放大态。
            let grow = (1.0 + (ZOOM - 1.0) * t) * (1.0 - PRESS_SHRINK * pz);
            let big = (sz as f64 * grow).round() as i32;
            let nx = x - (big - sz) / 2;
            let ny = y - (big - sz) / 2;
            let maxsz = (sz as f64 * ZOOM).round() as i32;
            let mx = x - (maxsz - sz) / 2;
            let my = y - (maxsz - sz) / 2;
            let mb = RECT {
                left: mx,
                top: my,
                right: mx + maxsz,
                bottom: my + maxsz,
            };
            (nx, ny, big, big, mb)
        }
    };
    // 命中区：放大档按这帧真长到多大记（沿原来的口径，指针停在冒出来的那半截上也
    // 还算压着它）；其余档按静止方块 ∪ 效果最满那块记——图标挪出去、压扁了、
    // 揪出来一段，指针扫到边缘也还得算压着。
    let cur = RECT {
        left: nx,
        top: ny,
        right: nx + w,
        bottom: ny + h,
    };
    sh.remember(
        kk,
        if fx == FX_ZOOM {
            cur
        } else {
            union(
                RECT {
                    left: x,
                    top: y,
                    right: x + sz,
                    bottom: y + sz,
                },
                maxbox,
            )
        },
    );
    // 悬停进度、果冻形变、连锁波纹、橡皮筋位移、按压回馈全在静止档：这一帧和静止时
    // 一模一样，不必记脏区带。倾斜的分量按 `t` 缩放，t 归零时它自然也归零。
    let still = t <= 0.02
        && q.abs() < 0.005
        && (fx == FX_JELLY || pz.abs() < 0.005)
        && (fx != FX_CHAIN || !sh.chain_live(kk))
        && (fx != FX_RUBBER || !sh.rubber_live(kk));
    if still {
        return (nx, ny, w, h);
    }
    // 磁吸：浮起来的那一枚在底下留一道接触影（贴图标下沿，随进度往下长）。
    // 影画在返回之前——调用方紧跟着就把图标画上去，影永远压在图标底下。
    let mut reach = maxbox;
    if fx == FX_MAGNET {
        // 按下时图标沉回去，影也跟着收短（`up` 是"离栏的高度"）。
        let up = (t - pz).max(0.0);
        let drop = (3.0 * k * up).round() as i32;
        if drop > 0 {
            let pad = (1.0 * k).round() as i32;
            let floor = RECT {
                left: nx + sz / 5,
                top: ny + sz - pad,
                right: nx + sz - sz / 5,
                bottom: ny + sz + pad,
            };
            glass::cast_cached(hdc, &floor, (floor.bottom - floor.top) / 2, drop);
            reach.bottom = reach.bottom.max(floor.bottom + drop);
        }
    }
    // 脏区带按**效果最满**那一档记。气泡的宽只跟名字走、和进度无关，所以第一帧就把
    // 整块圈下来，后面每一帧的边都落在带子里头，不会露半截（同 `App::dock_max` 的办法）。
    if name.is_empty() {
        sh.push_band(reach);
        return (nx, ny, w, h);
    }
    let br = place(&reach, name, hdc, font, k, side, room);
    // 脏区带永远把气泡这块圈上：目标换走、这一枚不再冒字的那一帧，旧的这块也得重画
    // 一次，否则屏幕上会留下上一枚的字。
    sh.push_band(union(reach, br));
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
    (nx, ny, w, h)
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
    RECT {
        left,
        top,
        right: left + w,
        bottom: top + h,
    }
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
