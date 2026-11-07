//! 动效令牌与插值——四个窗口（浏览/大图/画布/编辑器）共用的唯一出处。
//!
//! 时长四档与曲线是稿子（Xsee_弹层动效.html §动效令牌）钉死的，不许各窗口
//! 自己发明第四个数。之前这几样长在 browse.rs 里，别的窗口用不着，只能各抄
//! 一份然后慢慢抄歪——现在收进库层，谁要动效谁 import。

use windows::Win32::Foundation::RECT;

// ── 唯一时长（秒）──

/// 全界面只有一个动效时长。原来分悬停 0.14 / 输入 0.16 / 出现 0.18 / 摊开 0.22 /
/// 翻面 0.34 五档，同一件事在不同控件上快慢不一，皮肤也调不到它。
/// 现在只改这一处；`0` = 关掉全部动效（一步到位，不插值）。
/// 皮肤重定键表那一步（Task 16）这一档开放成 `motion=` 键。
pub const MOTION: f64 = 0.18;

/// 动效只按角色分**曲线**，不再按角色分快慢。
pub enum MotionRole {
    /// 悬停高亮、图标放大
    Hover,
    /// 按下、选择、菜单淡入
    Input,
    /// 出现、上浮、切页
    Appear,
    /// 左栏 / 右栏 / 面板摊开
    Expand,
    /// 主页 ⇄ 查看翻面
    Flip,
}

impl MotionRole {
    /// 所有角色都是同一个数；`MOTION = 0` 即不动画。
    pub fn duration(self) -> f64 {
        MOTION
    }

    /// 角色只决定曲线：摊开与翻面走那条前松后紧的轨道线，其余走 CSS 那支。
    pub fn ease(self) -> fn(f64) -> f64 {
        match self {
            MotionRole::Expand | MotionRole::Flip => ease_rail,
            _ => ease_css,
        }
    }
}

// ── 曲线 ──

/// CSS cubic-bezier(x1,y1,x2,y2) 的时间→行程映射：对 x 解参数 s（牛顿三四步
/// 就收敛），代回 y。控制点 x 限定 [0,1]，单调有解。
pub fn bezier(x1: f64, y1: f64, x2: f64, y2: f64, t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let mut s = t;
    for _ in 0..4 {
        let u = 1.0 - s;
        let x = 3.0 * s * u * u * x1 + 3.0 * s * s * u * x2 + s * s * s;
        let dx = 3.0 * u * u * x1 + 6.0 * s * u * (x2 - x1) + 3.0 * s * s * (1.0 - x2);
        if dx.abs() < 1e-6 {
            break;
        }
        s -= (x - t) / dx;
        s = s.clamp(0.0, 1.0);
    }
    let u = 1.0 - s;
    3.0 * s * u * u * y1 + 3.0 * s * s * u * y2 + s * s * s
}

/// 稿子 `--e-enter`：cubic-bezier(.16,1,.3,1)。卡片上浮、标签淡入、"出现类"都用它。
pub fn ease_css(t: f64) -> f64 {
    bezier(0.16, 1.0, 0.3, 1.0, t)
}

/// 左栏宽那条：cubic-bezier(.2,.8,.2,1)。"摊开类"（栏宽、面板展开）用它。
pub fn ease_rail(t: f64) -> f64 {
    bezier(0.2, 0.8, 0.2, 1.0, t)
}

/// 一格推进：往目标走 dt/dur，走到就贴住。缓动不在这里做，画的时候套 ease_css/ease_rail。
pub fn step_t(t: f64, on: bool, dt: f64, dur: f64) -> f64 {
    let want = if on { 1.0 } else { 0.0 };
    if (t - want).abs() < 1e-4 {
        return want;
    }
    if dur <= 0.0 {
        // `MOTION = 0`（关掉全部动效）时一步到位，不做插值
        return want;
    }
    let d = dt / dur;
    if want > t {
        (t + d).min(1.0)
    } else {
        (t - d).max(0.0)
    }
}

// ── 脏区带 ──

/// 两块矩形取并集（None 起头）。
pub fn union_rect(dst: &mut Option<RECT>, r: RECT) {
    match dst {
        Some(d) => {
            d.left = d.left.min(r.left);
            d.top = d.top.min(r.top);
            d.right = d.right.max(r.right);
            d.bottom = d.bottom.max(r.bottom);
        }
        None => *dst = Some(r),
    }
}

/// 矩形四边外扩 m 像素（负数即内收）。
pub fn inflate_rect(r: RECT, m: i32) -> RECT {
    RECT {
        left: r.left - m,
        top: r.top - m,
        right: r.right + m,
        bottom: r.bottom + m,
    }
}

/// 动画脏区 = 上一帧矩形 ∪ 这一帧矩形，四边再让出影子余量。
pub fn anim_dirty(prev: Option<RECT>, cur: RECT, margin: i32) -> RECT {
    let mut d: Option<RECT> = None;
    if let Some(p) = prev {
        union_rect(&mut d, inflate_rect(p, margin));
    }
    union_rect(&mut d, inflate_rect(cur, margin));
    d.unwrap_or(cur)
}
