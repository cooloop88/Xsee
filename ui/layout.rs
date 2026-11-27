//! 版式微调层：一份骨架 + 可切换的几何 / 表面参数。
//!
//! 三套版面不是三份布局：骨架固定为「顶条 / 左栏 / 中间网格 / 右栏 / 底坞」，
//! 三套只换各板的宽高、板间 gap、圆角、描边、浮起，以及栏内元素顺序与提示文字。
//! 颜色、字号、字重不在这里，仍归皮肤。
//!
//! 皮肤文件里的键一律以 `L.` 开头，缺省 = [`Layout::default()`]，默认值逐项等于
//! 现在 `zones()` 里用的常量，所以老皮肤不带 layout 时一个像素都不变。

use std::collections::HashMap;

use windows::Win32::Foundation::RECT;

use crate::anim::ease_rail;

/// 现状：一条缝管到底（`Space::Md`）。
pub const DEFAULT_GAP: f64 = 12.0;
/// 现状：全软件只有一个圆角值。
pub const DEFAULT_RADIUS: f64 = 10.0;
/// 现状：发丝边 1px。
pub const DEFAULT_STROKE: i32 = 1;

/// 一块板的几何 / 表面参数。全部可缺省；`None` = 走现状公式。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Geom {
    /// 设计像素。`None` = 按现状公式（吃满 / 按内容量 / 按拖分记忆）。
    pub w: Option<f64>,
    /// 设计像素。`None` = 现状（顶条 / 底坞都取 `Tokens::bar_h()`）。
    pub h: Option<f64>,
    /// 这块板到相邻板的距离。`0` = 首尾相接；`None` = 12。
    pub gap: Option<f64>,
    /// 这块板到窗口边的距离。`None` = 跟 `gap`（现状两者同值）。
    pub edge: Option<f64>,
    /// 板内页面的内衬（右栏页签/正文四周）。`None` = 跟 `gap`（现状 12）。
    pub inner: Option<f64>,
    /// 圆角。`0` = 直角；大于半高按胶囊封顶；`None` = 10。
    pub radius: Option<f64>,
    /// 独立描边宽度。`0` = 不描；`None` = 1。
    pub stroke: Option<i32>,
    /// 是否浮起（投影 + 无边框）。`None` = true。
    pub float: Option<bool>,
}

impl Geom {
    pub fn gap_px(&self, k: f64, fallback: i32) -> i32 {
        self.gap.map(|v| (v * k).round() as i32).unwrap_or(fallback)
    }

    /// 板到窗口边。缺省跟 `gap`，所以老皮肤一个像素都不变。
    pub fn edge_px(&self, k: f64, gap: i32) -> i32 {
        self.edge.map(|v| (v * k).round() as i32).unwrap_or(gap)
    }

    /// 板内页面内衬。缺省跟 `gap`。
    pub fn inner_px(&self, k: f64, gap: i32) -> i32 {
        self.inner.map(|v| (v * k).round() as i32).unwrap_or(gap)
    }

    pub fn w_px(&self, k: f64, fallback: f64) -> i32 {
        self.w
            .map(|v| (v * k).round() as i32)
            .unwrap_or((fallback * k).round() as i32)
    }

    pub fn h_px(&self, k: f64, fallback: i32) -> i32 {
        self.h.map(|v| (v * k).round() as i32).unwrap_or(fallback)
    }

    /// 逐板圆角。`fallback` 是现状那一档（`Tokens::radius_of()`）；
    /// `0` 返回直角，其余按半高封顶（999 这种 CSS 胶囊值自然落到半高）。
    pub fn radius_px(&self, k: f64, h: i32, fallback: i32) -> i32 {
        let r = self
            .radius
            .map(|v| (v * k).round() as i32)
            .unwrap_or(fallback);
        if r <= 0 {
            0
        } else {
            r.min((h / 2).max(0)).max(1)
        }
    }

    /// 不按高度封顶的圆角值。卡片这类内容元素由调用方自己管封顶。
    pub fn radius_raw(&self, k: f64, fallback: i32) -> i32 {
        self.radius
            .map(|v| (v * k).round() as i32)
            .unwrap_or(fallback)
    }

    pub fn stroke(&self) -> i32 {
        self.stroke.unwrap_or(DEFAULT_STROKE).clamp(0, 1)
    }

    pub fn float(&self) -> bool {
        self.float.unwrap_or(true)
    }
}

/// 栏内一枚元素槽。所有字段缺省 = 保持现状公式算出来的矩形 / 颜色角色，
/// 皮肤写了哪个字段，那一个维度就由文件说了算。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    /// 相对所属版块原点的设计像素。`None` = 用现状公式的位置。
    pub x: Option<f64>,
    pub y: Option<f64>,
    /// `None` = 用现状公式的宽高。
    pub w: Option<f64>,
    pub h: Option<f64>,
    /// 距父底边的内衬。写了它、又没写 `h`，高度就由「父底 - bottom - 顶」推出来
    /// （稿子 `.insp{bottom:16px}` 就是这回事，窗口多高都贴着底）。
    pub bottom: Option<f64>,
    /// left / center / right / stretch / fill。缺省 left（写到 x 就按 x）。
    pub align: Option<String>,
    /// 缺省可见。
    pub visible: Option<bool>,
    /// 取色角色名（pane / field / line / ink / ink2 / ink3 / off / acc / acc_soft /
    /// seg_on / white）。槽自身不写 `#rrggbb`，一律引用角色。
    pub tone: Option<String>,
    /// 描边取色角色名，同上。`None` = 不另描边（跟 `tone` 一起缺省 = 现状公式）。
    pub edge: Option<String>,
    /// 选中 / 激活子格的面底色角色名。`None` = 现状公式（悬停色 / 主题色那一档）。
    pub on_tone: Option<String>,
    /// 选中子格上的图标/文字色角色名（稿子 B `.on{background:ink;color:#fff}`）。
    pub on_ink: Option<String>,
    /// 文字取色角色名，同上。
    pub ink: Option<String>,
    pub radius: Option<f64>,
    pub font: Option<f64>,
    pub pad: Option<f64>,
    pub gap: Option<f64>,
    /// 子格边长（视图四档 / 窗钮 / 缩放钮）。
    pub cell: Option<f64>,
    /// 子格圆角（视图四档的格子与容器可以不同）。
    pub cell_radius: Option<f64>,
    /// 缩放槽里那根刻度的宽。
    pub track: Option<f64>,
    /// 图标可见边长（顶条查找/视图格的图标；页签 ✕ 取它的一半作半对角）。
    /// `None` = 现状公式（按 `u` 等比换算那档）。
    pub icon: Option<f64>,
    /// 页签等分时的最小宽。`None` = 现状（10 设计像素下限）。
    pub min_w: Option<f64>,
    /// 右栏页签底色块的高（设计像素）。写了它就由皮肤说了算，不再跟按钮同高；
    /// `None` = 旧口径（`Tokens::ctrl_h() + 2×inset`）。
    pub block_h: Option<f64>,
    /// 页签底色块顶到栏顶、块底到分隔线的留空（两边等距，设计像素）。
    /// `None` = 旧公式（由内衬与条高反推）。
    pub air: Option<f64>,
    /// 页签条左右内衬（设计像素）。`None` = 跟随右栏内衬 `L.right.inner`。
    pub side: Option<f64>,
    /// 页签右侧 ✕ 的槽宽。`None` = 现状（12 设计像素）。
    pub close: Option<f64>,
    /// 页签 ✕ 槽的上下内距。`None` = 现状（干净版式 6 / 老版式 2）。
    pub close_pad: Option<f64>,
    /// 选中态底缘那条线的厚度（页签下划线）。`None` = 现状（2）。
    pub bar: Option<f64>,
    /// 缩放刻度的厚度。`None` = 现状（按 `u` 换算的 3）。
    pub track_h: Option<f64>,
    /// 顶条窗钮胶囊：☰ 与三枚窗钮之间那道竖线画不画。`None` = 画（现状）。
    pub sep: Option<bool>,
    /// 可伸缩权重：>0 时吃掉一行里剩下的宽（稿子 `flex:1`）。
    pub grow: Option<f64>,
    /// 元素"看得见的边"到外框的内收量。缺省按图标在子格里的实际内衬算（现状）；
    /// 稿子的 flex 行是按**外框** gap 排的，写 `0` 就按外框对缝。
    pub in_l: Option<f64>,
    pub in_r: Option<f64>,
    pub label: Option<String>,
}

/// 栏内元素顺序 / 对齐 / 提示文字 + 元素槽。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SlotCfg {
    pub order: Vec<String>,
    pub align: Option<String>,
    pub labels: HashMap<String, String>,
    pub items: HashMap<String, Item>,
    pub pad_l: Option<f64>,
    pub pad_r: Option<f64>,
    pub pad_t: Option<f64>,
    pub pad_b: Option<f64>,
    pub gap: Option<f64>,
}

/// 三块栏内槽位。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Slots {
    pub top: SlotCfg,
    pub bottom: SlotCfg,
    pub left: SlotCfg,
    pub right: SlotCfg,
}

impl SlotCfg {
    fn lines(&self, name: &str, out: &mut String) {
        if !self.order.is_empty() {
            out.push_str(&format!("L.slots.{name}.order={}\n", self.order.join(",")));
        }
        if let Some(a) = &self.align {
            out.push_str(&format!("L.slots.{name}.align={a}\n"));
        }
        for (f, v) in [
            ("pad_l", self.pad_l),
            ("pad_r", self.pad_r),
            ("pad_t", self.pad_t),
            ("pad_b", self.pad_b),
            ("gap", self.gap),
        ] {
            if let Some(v) = v {
                out.push_str(&format!("L.slots.{name}.{f}={v}\n"));
            }
        }
        for (id, text) in &self.labels {
            out.push_str(&format!("L.slots.{name}.labels.{id}={text}\n"));
        }
        // 元素槽按 id 排序写回，文件里一眼能看出这套版式怎么排的。
        let mut ids: Vec<&String> = self.items.keys().collect();
        ids.sort();
        for id in ids {
            let item = &self.items[id];
            let mut put = |f: &str, v: String| {
                out.push_str(&format!("L.slots.{name}.item.{id}.{f}={v}\n"));
            };
            for (f, v) in [
                ("x", item.x),
                ("y", item.y),
                ("w", item.w),
                ("h", item.h),
                ("bottom", item.bottom),
                ("radius", item.radius),
                ("font", item.font),
                ("pad", item.pad),
                ("gap", item.gap),
                ("cell", item.cell),
                ("cell_radius", item.cell_radius),
                ("track", item.track),
                ("icon", item.icon),
                ("min_w", item.min_w),
                ("block_h", item.block_h),
                ("air", item.air),
                ("side", item.side),
                ("close", item.close),
                ("close_pad", item.close_pad),
                ("bar", item.bar),
                ("track_h", item.track_h),
                ("grow", item.grow),
                ("in_l", item.in_l),
                ("in_r", item.in_r),
            ] {
                if let Some(v) = v {
                    put(f, v.to_string());
                }
            }
            if let Some(a) = &item.align {
                put("align", a.clone());
            }
            if let Some(v) = item.visible {
                put("visible", if v { "1".into() } else { "0".into() });
            }
            if let Some(v) = item.sep {
                put("sep", if v { "1".into() } else { "0".into() });
            }
            if let Some(v) = &item.tone {
                put("tone", v.clone());
            }
            if let Some(v) = &item.edge {
                put("edge", v.clone());
            }
            if let Some(v) = &item.on_tone {
                put("on_tone", v.clone());
            }
            if let Some(v) = &item.on_ink {
                put("on_ink", v.clone());
            }
            if let Some(v) = &item.ink {
                put("ink", v.clone());
            }
            if let Some(v) = &item.label {
                put("label", v.clone());
            }
        }
    }

    /// 取一枚元素槽；没写过就是 `None`（调用方走现状公式）。
    pub fn item(&self, id: &str) -> Option<&Item> {
        self.items.get(id)
    }

    /// 缺省可见。
    pub fn shown(&self, id: &str) -> bool {
        self.item(id).and_then(|i| i.visible).unwrap_or(true)
    }

    pub fn pad(&self, side: Pad, k: f64, fallback: i32) -> i32 {
        let v = match side {
            Pad::L => self.pad_l,
            Pad::R => self.pad_r,
            Pad::T => self.pad_t,
            Pad::B => self.pad_b,
        };
        v.map(|n| (n * k).round() as i32).unwrap_or(fallback)
    }

    pub fn gap_px(&self, k: f64, fallback: i32) -> i32 {
        self.gap.map(|n| (n * k).round() as i32).unwrap_or(fallback)
    }

    /// 一枚元素槽的矩形：写了哪个维度就换哪个维度，其余沿用 `fallback`。
    ///
    /// `parent` 是所属版块（顶条胶囊 / 右栏面板 / 底栏）的矩形；`x/y` 是相对它的
    /// 设计像素。`align`：`right` 贴 `pad_r`、`center` 居中、`stretch` 拉到父右缘（扣 `pad_r`）、
    /// `fill` 拉到父右缘（不扣，板底自身用）。
    pub fn rect(&self, id: &str, parent: RECT, fallback: RECT, k: f64) -> RECT {
        let Some(it) = self.item(id) else {
            return fallback;
        };
        let px = |v: f64| (v * k).round() as i32;
        let mut w = it.w.map(px).unwrap_or(fallback.right - fallback.left);
        let mut h = it.h.map(px).unwrap_or(fallback.bottom - fallback.top);
        let mut left = it.x.map(|x| parent.left + px(x)).unwrap_or(fallback.left);
        let top = it.y.map(|y| parent.top + px(y)).unwrap_or(fallback.top);
        if it.h.is_none() {
            if let Some(b) = it.bottom {
                h = (parent.bottom - px(b) - top).max(1);
            }
        }
        match it.align.as_deref() {
            Some("right") => {
                left = parent.right - self.pad(Pad::R, k, 0) - w;
            }
            Some("center") => {
                left = parent.left + ((parent.right - parent.left) - w) / 2;
            }
            Some("stretch") => {
                w = (parent.right - self.pad(Pad::R, k, 0) - left).max(1);
            }
            // 通栏：拉到父右缘，**不**扣 `pad_r`——顶条/底条这类「板底」的
            // 内衬是给栏内内容用的，不能把板自己缩进去。
            Some("fill") => {
                w = (parent.right - left).max(1);
            }
            _ => {}
        }
        w = w.max(1);
        h = h.max(1);
        RECT {
            left,
            top,
            right: left + w,
            bottom: top + h,
        }
    }
}

/// 内衬四边。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pad {
    L,
    R,
    T,
    B,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub top: Geom,
    pub bottom: Geom,
    pub left: Geom,
    pub right: Geom,
    pub center: Geom,
    /// 目录树浮片宽（现状 236）。
    pub tree_w: Option<f64>,
    /// 目录树浮片圆角；`None` = 跟 `left.radius`。
    pub tree_radius: Option<f64>,
    /// 左栏展开时那一道地板宽（现状 118）。
    pub open_min: Option<f64>,
    /// 右栏页签条高（现状 30）。
    pub tabs_h: Option<f64>,
    /// 右栏可拖到多窄（现状 170）。
    pub right_min: Option<f64>,
    /// 右栏收拢到多窄时整栏消失（现状 24）。
    pub collapse_at: Option<f64>,
    /// 页签条到页内容的缝（现状 6）。
    pub page_gap: Option<f64>,
    /// 右栏左缘的拖分手柄半径（现状 6）。
    pub grip: Option<f64>,
    /// 底坞最窄（现状 240）。
    pub dock_min: Option<f64>,
    /// 中间网格最窄（现状 140）。
    pub grid_min: Option<f64>,
    /// 中间网格最小高（现状 60）。
    pub grid_min_h: Option<f64>,
    /// 滚动条槽宽（现状 10，最小 8）。
    pub sb_w: Option<f64>,
    pub sb_min: Option<f64>,
    /// 滚动条槽到列表框外框的那道内收（现状 2）。
    pub sb_pad: Option<f64>,
    /// 顶条右端窗钮组的宽（含它左边那道缝）。`None` = 现状按 `title_cap_w` 推。
    pub top_wb: Option<f64>,
    /// 顶条胶囊上限 / 下限 / 右端给窗钮胶囊留的宽 / 最小可用宽（现状 940 / 300 / 160 / 240）。
    pub pill_max: Option<f64>,
    pub pill_min: Option<f64>,
    pub pill_reserve: Option<f64>,
    pub pill_room: Option<f64>,
    /// 缩略图卡片：宽 / 高 / 缝。`None` = 跟 `Theme` 那一档。
    pub card_w: Option<f64>,
    pub card_h: Option<f64>,
    pub card_gap: Option<f64>,
    /// 四栏统一的表现形式：圆角 / 描边宽 / 是否浮起（`L.radius` / `L.stroke` / `L.float`）。
    /// 哪一栏没单独写 `L.<栏>.<字段>` 就落到这里；再没写走默认（10 / 1 / 浮起）。
    /// 宽、高、缝、边距、内衬仍然逐栏，这三支管不着。
    pub form_radius: Option<f64>,
    pub form_stroke: Option<i32>,
    pub form_float: Option<bool>,
    /// 四栏里哪几个的 radius / stroke / float 是皮肤文件单独写的：bit0 / bit1 / bit2，
    /// 下标 0=top 1=bottom 2=left 3=right。只给 `settle` 与 `lines` 用，不进任何几何公式。
    own: [u8; 4],
    pub slots: Slots,
}

impl Default for Layout {
    fn default() -> Self {
        let gap = Some(DEFAULT_GAP);
        let radius = Some(DEFAULT_RADIUS);
        Self {
            top: Geom {
                w: None,
                h: None,
                gap,
                edge: None,
                inner: None,
                radius,
                stroke: Some(DEFAULT_STROKE),
                float: Some(true),
            },
            bottom: Geom {
                w: None,
                h: None,
                gap,
                edge: None,
                inner: None,
                radius,
                stroke: Some(DEFAULT_STROKE),
                float: Some(true),
            },
            left: Geom {
                w: Some(56.0),
                h: None,
                gap,
                edge: None,
                inner: None,
                radius,
                stroke: Some(DEFAULT_STROKE),
                float: Some(true),
            },
            right: Geom {
                w: Some(286.0),
                h: None,
                gap,
                edge: None,
                inner: None,
                radius,
                stroke: Some(DEFAULT_STROKE),
                float: Some(true),
            },
            center: Geom {
                w: None,
                h: None,
                gap,
                edge: None,
                inner: None,
                radius,
                stroke: Some(DEFAULT_STROKE),
                float: Some(false),
            },
            tree_w: Some(236.0),
            tree_radius: None,
            open_min: Some(118.0),
            tabs_h: Some(30.0),
            right_min: Some(170.0),
            collapse_at: Some(24.0),
            page_gap: Some(6.0),
            grip: Some(6.0),
            dock_min: Some(240.0),
            grid_min: Some(140.0),
            grid_min_h: Some(60.0),
            sb_w: Some(10.0),
            sb_min: Some(8.0),
            sb_pad: Some(2.0),
            top_wb: None,
            pill_max: Some(940.0),
            pill_min: Some(300.0),
            pill_reserve: Some(160.0),
            pill_room: Some(240.0),
            card_w: None,
            card_h: None,
            card_gap: None,
            form_radius: None,
            form_stroke: None,
            form_float: None,
            own: [0; 4],
            slots: Slots::default(),
        }
    }
}

impl Layout {
    pub fn is_default(&self) -> bool {
        *self == Layout::default()
    }

    /// 右栏页签条高（设备像素）：绘制（页签头矩形）、页内容上边界、命中统一取这一个数。
    /// 2026-11-07 他要求整排页签压低 30%，故在此处对配置值乘 0.7（默认 30 → 21）。
    /// 各皮肤写的 `L.right.tabs_h` 同样按 0.7 生效，换皮肤观感一致。
    pub fn tabs_h_px(&self, k: f64) -> i32 {
        (self.tabs_h.unwrap_or(30.0) * 0.7 * k).round() as i32
    }

    /// 读一条 `L.*` 键。认不出的键返回 false，交给上层静默忽略。
    pub fn set(&mut self, key: &str, v: &str) -> bool {
        let Some(rest) = key.strip_prefix("L.") else {
            return false;
        };
        let parts: Vec<&str> = rest.split('.').collect();
        // 四栏统一的表现形式：`L.radius` / `L.stroke` / `L.float` 一支管四栏。
        // 单栏写过的（`L.top.radius` 那类）仍然以自己为准，老皮肤逐栏写满也不变。
        if parts.len() == 1 {
            match parts[0] {
                "radius" => self.form_radius = num(v),
                "stroke" => {
                    self.form_stroke = v.trim().parse::<i32>().ok().map(|n| n.clamp(0, 1));
                }
                "float" => {
                    self.form_float = Some(matches!(
                        v.trim().to_ascii_lowercase().as_str(),
                        "1" | "true" | "yes"
                    ));
                }
                _ => return false,
            }
            return true;
        }
        if parts.len() < 2 {
            return false;
        }
        // 栏内槽：L.slots.<栏>.order / align / labels.<id>
        if parts[0] == "slots" && parts.len() >= 3 {
            let cfg = match parts[1] {
                "top" => Some(&mut self.slots.top),
                "bottom" => Some(&mut self.slots.bottom),
                "left" => Some(&mut self.slots.left),
                "right" => Some(&mut self.slots.right),
                _ => None,
            };
            let Some(cfg) = cfg else { return false };
            match parts[2] {
                "order" | "items" => {
                    cfg.order = v
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                }
                "align" => {
                    let a = v.trim().to_ascii_lowercase();
                    // split = 第一枚钉左、其余靠右（顶条现状），其余三种是整排对齐。
                    if !matches!(a.as_str(), "split" | "start" | "center" | "end") {
                        return false;
                    }
                    cfg.align = Some(a);
                }
                "labels" if parts.len() == 4 => {
                    cfg.labels.insert(parts[3].to_string(), v.to_string());
                }
                "pad_l" => cfg.pad_l = num(v),
                "pad_r" => cfg.pad_r = num(v),
                "pad_t" => cfg.pad_t = num(v),
                "pad_b" => cfg.pad_b = num(v),
                "gap" => cfg.gap = num(v),
                "item" if parts.len() == 5 => {
                    let it = cfg.items.entry(parts[3].to_string()).or_default();
                    if !set_item(it, parts[4], v) {
                        return false;
                    }
                }
                _ => return false,
            }
            return true;
        }
        // 别名：L.top.items / L.top.item.<id>.<字段>（皮肤里少打一层 slots 也能读）。
        if parts.len() >= 2
            && matches!(parts[0], "top" | "bottom" | "left" | "right")
            && (parts[1] == "items" || parts[1] == "item")
        {
            let cfg = match parts[0] {
                "top" => &mut self.slots.top,
                "bottom" => &mut self.slots.bottom,
                "left" => &mut self.slots.left,
                _ => &mut self.slots.right,
            };
            if parts[1] == "items" && parts.len() == 2 {
                cfg.order = v
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                return true;
            }
            if parts[1] == "item" && parts.len() == 4 {
                let it = cfg.items.entry(parts[2].to_string()).or_default();
                return set_item(it, parts[3], v);
            }
            return false;
        }
        // 卡片：L.card.w / h / gap
        if parts[0] == "card" && parts.len() == 2 {
            let n = num(v);
            match parts[1] {
                "w" => self.card_w = n,
                "h" => self.card_h = n,
                "gap" => self.card_gap = n,
                _ => return false,
            }
            return true;
        }
        // 单值外挂键：L.<区>.<字段>
        if parts.len() != 2 {
            return false;
        }
        let field = parts[1];
        // 不属于五区 Geom 的补充几何：名字虽然挂着区名，但不是宽高圆角那几个字段。
        let supp = match (parts[0], field) {
            ("left", "tree_w") => Some(set_num(&mut self.tree_w, v)),
            ("left", "open_min") => Some(set_num(&mut self.open_min, v)),
            ("right", "tabs_h") => Some(set_num(&mut self.tabs_h, v)),
            ("right", "min_w") => Some(set_num(&mut self.right_min, v)),
            ("right", "collapse_at") => Some(set_num(&mut self.collapse_at, v)),
            ("right", "page_gap") => Some(set_num(&mut self.page_gap, v)),
            ("right", "grip") => Some(set_num(&mut self.grip, v)),
            ("bottom", "min_w") => Some(set_num(&mut self.dock_min, v)),
            ("center", "min_w") => Some(set_num(&mut self.grid_min, v)),
            ("center", "min_h") => Some(set_num(&mut self.grid_min_h, v)),
            ("center", "sb_w") => Some(set_num(&mut self.sb_w, v)),
            ("center", "sb_min") => Some(set_num(&mut self.sb_min, v)),
            ("center", "sb_pad") => Some(set_num(&mut self.sb_pad, v)),
            ("top", "wb") => Some(set_num(&mut self.top_wb, v)),
            ("top", "max_w") => Some(set_num(&mut self.pill_max, v)),
            ("top", "min_w") => Some(set_num(&mut self.pill_min, v)),
            ("top", "reserve") => Some(set_num(&mut self.pill_reserve, v)),
            ("top", "room") => Some(set_num(&mut self.pill_room, v)),
            _ => None,
        };
        if let Some(done) = supp {
            return done;
        }
        let (g, idx) = match parts[0] {
            "top" => (&mut self.top, 0usize),
            "bottom" => (&mut self.bottom, 1),
            "left" => (&mut self.left, 2),
            "right" => (&mut self.right, 3),
            "center" => (&mut self.center, 4),
            _ => return false,
        };
        match field {
            "w" => g.w = num(v),
            "h" => g.h = num(v),
            "gap" => g.gap = num(v),
            "edge" => g.edge = num(v),
            "inner" => g.inner = num(v),
            "radius" => {
                g.radius = num(v);
                if idx < 4 {
                    self.own[idx] |= 1;
                }
            }
            "stroke" => {
                g.stroke = v.trim().parse::<i32>().ok().map(|n| n.clamp(0, 1));
                if idx < 4 {
                    self.own[idx] |= 2;
                }
            }
            "float" => {
                g.float = Some(matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes"
                ));
                if idx < 4 {
                    self.own[idx] |= 4;
                }
            }
            _ => return false,
        }
        true
    }

    /// 读完所有键后调一次：`L.radius` / `L.stroke` / `L.float` 落进四栏里
    /// 没单独写过的那几格，让「改一处、四栏同一条形式」成立。宽高之类不走这里。
    pub fn settle(&mut self) {
        let (fr, fs, ff) = (self.form_radius, self.form_stroke, self.form_float);
        for (i, g) in [
            &mut self.top,
            &mut self.bottom,
            &mut self.left,
            &mut self.right,
        ]
        .into_iter()
        .enumerate()
        {
            if self.own[i] & 1 == 0 {
                if let Some(r) = fr {
                    g.radius = Some(r);
                }
            }
            if self.own[i] & 2 == 0 {
                if let Some(s) = fs {
                    g.stroke = Some(s);
                }
            }
            if self.own[i] & 4 == 0 {
                if let Some(f) = ff {
                    g.float = Some(f);
                }
            }
        }
    }

    /// 写回皮肤文件。只写和默认不同的项；默认皮肤一行 `L.` 都不出。
    pub fn lines(&self) -> String {
        let mut out = String::new();
        let d = Layout::default();
        // 四栏统一那三支先各写一次；四栏里由它们继承来的值不再重复写一遍，
        // 只有皮肤真正单栏写过的那一栏才另写自己的值。
        num_line("L.radius", self.form_radius, d.form_radius, &mut out);
        if let Some(s) = self.form_stroke {
            out.push_str(&format!("L.stroke={s}\n"));
        }
        if let Some(f) = self.form_float {
            out.push_str(&format!("L.float={}\n", u8::from(f)));
        }
        let strip = |g: &Geom, i: usize, dg: &Geom| {
            let mut g = *g;
            if self.own[i] & 1 == 0 && self.form_radius.is_some() {
                g.radius = dg.radius;
            }
            if self.own[i] & 2 == 0 && self.form_stroke.is_some() {
                g.stroke = dg.stroke;
            }
            if self.own[i] & 4 == 0 && self.form_float.is_some() {
                g.float = dg.float;
            }
            g
        };
        geom_lines("top", &strip(&self.top, 0, &d.top), &d.top, &mut out);
        geom_lines(
            "bottom",
            &strip(&self.bottom, 1, &d.bottom),
            &d.bottom,
            &mut out,
        );
        geom_lines("left", &strip(&self.left, 2, &d.left), &d.left, &mut out);
        geom_lines(
            "right",
            &strip(&self.right, 3, &d.right),
            &d.right,
            &mut out,
        );
        geom_lines("center", &self.center, &d.center, &mut out);
        num_line("L.left.tree_w", self.tree_w, d.tree_w, &mut out);
        num_line(
            "L.left.tree_radius",
            self.tree_radius,
            d.tree_radius,
            &mut out,
        );
        num_line("L.left.open_min", self.open_min, d.open_min, &mut out);
        num_line("L.right.tabs_h", self.tabs_h, d.tabs_h, &mut out);
        num_line("L.right.min_w", self.right_min, d.right_min, &mut out);
        num_line(
            "L.right.collapse_at",
            self.collapse_at,
            d.collapse_at,
            &mut out,
        );
        num_line("L.right.page_gap", self.page_gap, d.page_gap, &mut out);
        num_line("L.right.grip", self.grip, d.grip, &mut out);
        num_line("L.bottom.min_w", self.dock_min, d.dock_min, &mut out);
        num_line("L.center.min_w", self.grid_min, d.grid_min, &mut out);
        num_line("L.center.min_h", self.grid_min_h, d.grid_min_h, &mut out);
        num_line("L.center.sb_w", self.sb_w, d.sb_w, &mut out);
        num_line("L.center.sb_min", self.sb_min, d.sb_min, &mut out);
        num_line("L.center.sb_pad", self.sb_pad, d.sb_pad, &mut out);
        num_line("L.top.max_w", self.pill_max, d.pill_max, &mut out);
        num_line("L.top.min_w", self.pill_min, d.pill_min, &mut out);
        num_line("L.top.reserve", self.pill_reserve, d.pill_reserve, &mut out);
        num_line("L.top.room", self.pill_room, d.pill_room, &mut out);
        num_line("L.card.w", self.card_w, d.card_w, &mut out);
        num_line("L.card.h", self.card_h, d.card_h, &mut out);
        num_line("L.card.gap", self.card_gap, d.card_gap, &mut out);
        self.slots.top.lines("top", &mut out);
        self.slots.bottom.lines("bottom", &mut out);
        self.slots.left.lines("left", &mut out);
        self.slots.right.lines("right", &mut out);
        out
    }

    /// 顶条胶囊矩形：和 `browse::top_pill` 同一个式子，数字改从 layout 取。
    pub fn pill_rect(&self, rc: RECT, k: f64, m: i32, bar_h: i32, need: i32) -> RECT {
        let px = |v: f64| (v * k).round() as i32;
        let zl = rc.left + m;
        let zr = (rc.right - px(self.pill_reserve.unwrap_or(160.0)))
            .max(zl + px(self.pill_room.unwrap_or(240.0)));
        let cap_w = px(self.pill_max.unwrap_or(940.0));
        // 顶条显式给宽时以它为准（槽位对齐才有地方可挪）；缺省仍按内容量宽。
        let want = match self.top.w {
            Some(w) => px(w),
            None => {
                if need > 0 {
                    need.min(cap_w)
                } else {
                    cap_w
                }
            }
        };
        let pill_w = want.max(px(self.pill_min.unwrap_or(300.0))).min(zr - zl);
        let pl = (rc.left + ((rc.right - rc.left) - pill_w) / 2)
            .min(zr - pill_w)
            .max(zl);
        RECT {
            left: pl,
            top: rc.top + m,
            right: pl + pill_w,
            bottom: rc.top + m + bar_h,
        }
    }

    /// 现骨架的五块板 + 滚动条槽 + 右栏页面矩形。逐项和 `browse::zones` 的老式子对齐。
    pub fn zone_rects(&self, rc: RECT, k: f64, i: &ZoneIn) -> ZoneOut {
        let px = |v: f64| (v * k).round() as i32;
        let g_t = self.top.gap_px(k, i.m);
        let g_b = self.bottom.gap_px(k, i.m);
        let g_l = self.left.gap_px(k, i.m);
        let g_r = self.right.gap_px(k, i.m);
        // 板到窗口边可以和板与板之间不同：浮起版四周 16、板间 16/20，案纸两边都是 0。
        let e_t = self.top.edge_px(k, g_t);
        let e_b = self.bottom.edge_px(k, g_b);
        let e_l = self.left.edge_px(k, g_l);
        let e_r = self.right.edge_px(k, g_r);
        let in_r = self.right.inner_px(k, g_r);
        let bar_h = self.top.h_px(k, i.bar_h);
        let dock_h = self.bottom.h_px(k, i.bar_h);
        let wall_t = rc.top + e_t + bar_h + g_t;
        let wall_b =
            (rc.bottom - e_b - dock_h - g_b).max(wall_t + px(self.grid_min_h.unwrap_or(60.0)));
        // 顶条胶囊也成槽：稿子 A 把它钉在网格左缘（x=92），B 是通栏（x=0 + stretch）。
        let pill = self.slots.top.rect(
            "pill",
            rc,
            self.pill_rect(rc, k, e_t, bar_h, i.pill_need),
            k,
        );

        let left_w = self.left.w_px(k, 56.0);
        let rail_open = i.rail_open.max(px(self.open_min.unwrap_or(118.0)));
        let rail_w = left_w + (((rail_open - left_w).max(0)) as f64 * ease_rail(i.rail_t)) as i32;
        let rail = RECT {
            left: rc.left + e_l,
            top: wall_t,
            right: rc.left + e_l + rail_w,
            bottom: wall_b,
        };

        let half = (rc.right - rc.left) / 2;
        let right_min = px(self.right_min.unwrap_or(170.0));
        let base_w = if i.org_w >= right_min {
            i.org_w.min(half)
        } else {
            self.right.w_px(k, 286.0).min(half)
        };
        let insp_e = if i.insp_linear { i.insp_t } else { ease_rail(i.insp_t) };
        let insp_w = (base_w as f64 * insp_e).round() as i32;
        let insp_r = rc.right - e_r;
        let insp = if i.any_page && insp_w >= px(self.collapse_at.unwrap_or(24.0)) {
            RECT {
                left: insp_r - insp_w,
                top: wall_t,
                right: insp_r,
                bottom: wall_b,
            }
        } else {
            RECT {
                left: insp_r,
                top: wall_t,
                right: insp_r,
                bottom: wall_t,
            }
        };
        // 右栏本体也成槽：稿子 A `right:16 top:80 bottom:16 width:346`，
        // B `right:0 top:52 bottom:44 width:360`，一并由皮肤给。
        let insp = self.slots.right.rect("insp", rc, insp, k);

        // 页签条高只从 `tabs_h_px` 出，页内容上边界跟着同一支走，不会和页签重叠或拉缝。
        let tabs_h = self.tabs_h_px(k);
        // 页签**底线**到栏顶的高度：皮肤给了页签块高（`tabs.block_h`）就按
        // 「上留白 + 块高 + 下留白 + 线」算，与绘制侧 `tab_geo` 同一支；
        // 没给仍是老口径（栏内衬 + 条高）。页内容从这条线往下排，页签换了高度
        // 也不会和内容叠在一起（`L.right.inner=0` 的贴边皮肤以前就叠）。
        let tab_line = match self.slots.right.item("tabs") {
            Some(it) if it.block_h.is_some() => {
                let bh = (it.block_h.unwrap_or(0.0) * k).round() as i32;
                let air = it
                    .air
                    .map(|v| (v * k).round() as i32)
                    .unwrap_or((1.0 * k) as i32);
                let lh = crate::glass::rule_lw(k);
                2 * air + bh + lh
            }
            _ => in_r + tabs_h,
        };
        // 页内容第一个元素到页签底线的距离：**按页签文字量，不按底色块量**。
        // 他 2026-11-28 给的目视口径是「文字到分隔线的距离 = 分隔线到下面内容的距离」：
        // 文字在块里上下居中，块底到墨迹底还留着 `(块高 − 墨迹高) / 2` 这一截，
        // 页内容若只从「线 + air」起，就比文字那一边近了一整截（深色皮肤实测
        // 文字到线 13px、线到预览框 5px，所以他一眼看出不等距）。
        // 墨迹高按页签字号估（中文墨迹高≈字号，误差不超过 1px）；
        // 没给 `tabs.block_h` 的老皮肤仍走 `page_gap`，一个像素不变。
        let page_air = match self.slots.right.item("tabs") {
            Some(it) if it.block_h.is_some() => {
                let bh = it.block_h.unwrap_or(0.0);
                let air = it.air.unwrap_or(1.0);
                let ink = crate::theme::tab_ink_h() as f64;
                px(air + ((bh - ink) * 0.5).max(0.0))
            }
            _ => px(self.page_gap.unwrap_or(6.0)),
        };
        let page_top = insp.top + tab_line + page_air;
        let page = if i.any_page {
            RECT {
                left: insp.left + in_r,
                top: page_top,
                right: insp.right - in_r,
                bottom: insp.bottom - in_r,
            }
        } else {
            RECT {
                left: insp.left,
                top: insp.top,
                right: insp.left,
                bottom: insp.top,
            }
        };
        // 页内容也成槽：稿子 A `.body{padding:16px 18px}`、B/依据版 `.body{padding:18px 20px}`。
        // 不写这个槽时仍按页签高 + 页缝推，老皮肤一个像素不变；写了 `y/bottom/x` 就按文件摆，
        // 页切换那点纵向位移（`page_dy`）再叠回去，动画不受影响。
        let page = match self.slots.right.item("body") {
            Some(_) => {
                let p = self.slots.right.rect("body", insp, page, k);
                RECT {
                    top: p.top + i.page_dy,
                    bottom: p.bottom + i.page_dy,
                    ..p
                }
            }
            None => RECT {
                top: page.top + i.page_dy,
                bottom: page.bottom + i.page_dy,
                ..page
            },
        };

        let dock_bottom = rc.bottom - e_b;
        let room = (rc.right - rc.left - e_b * 2).max(px(self.dock_min.unwrap_or(240.0)));
        // 皮肤显式给了 `bottom.w` 就以它为准（通栏底条用得上）；缺省仍走量宽结果，
        // 老皮肤与默认布局的「按内容量居中」一个像素都不动。
        let auto_w = if i.dock_w > 0 {
            i.dock_w
        } else {
            self.bottom.w_px(k, 650.0)
        };
        let dock_w = match self.bottom.w {
            Some(_) => self.bottom.w_px(k, 650.0),
            None => auto_w,
        }
        .clamp(px(self.dock_min.unwrap_or(240.0)), room);
        let dock_left = rc.left + ((rc.right - rc.left) - dock_w) / 2;
        let dock = RECT {
            left: dock_left,
            top: dock_bottom - dock_h,
            right: dock_left + dock_w,
            bottom: dock_bottom,
        };
        // 底坞也成槽：稿子「依据版」是 `left:62 right:342 bottom:0` 通栏，
        // A 是居中胶囊。写 `L.slots.bottom.item.dock` 就按文件摆，不写保持居中。
        let dock = self.slots.bottom.rect("dock", rc, dock, k);

        let wall_r = if i.any_page {
            // 画布右缘跟右栏的**动画宽度**，不是固定全宽：收回时画布向右铺满，
            // 展开时回到原位。用 base_w 会让收回变成纯视觉折叠、图一格不扩。
            (insp_r - insp_w - g_r).max(rc.left + px(self.grid_min.unwrap_or(140.0)))
        } else {
            (rc.right - e_r).max(rc.left + px(self.grid_min.unwrap_or(140.0)))
        };
        let sbw = px(self.sb_w.unwrap_or(10.0)).max(px(self.sb_min.unwrap_or(8.0)));
        let p2 = px(self.sb_pad.unwrap_or(2.0)).max(2);
        let head_h = if i.detail { i.pane_head_h } else { 0 };
        let grid = RECT {
            left: rc.left + e_l + left_w + g_l,
            top: wall_t + p2 + head_h,
            right: (wall_r - sbw - p2).max(rc.left + px(self.grid_min.unwrap_or(140.0))),
            bottom: (wall_b - p2).max(wall_t + p2 + head_h + 1),
        };
        let gsb = RECT {
            left: wall_r - sbw - p2,
            top: wall_t + p2,
            right: wall_r - p2,
            bottom: (wall_b - p2).max(wall_t + p2 + 1),
        };

        let tree = if i.tree_on {
            let want = px(32.0) + i.tree_rows * i.row + px(9.0);
            let tl = rc.left + e_l + left_w + g_l;
            RECT {
                left: tl,
                top: wall_t,
                right: tl + self.tree_w_px(k, 236.0),
                bottom: (wall_t + want).min(wall_b),
            }
        } else {
            RECT {
                left: rc.left,
                top: wall_t,
                right: rc.left,
                bottom: wall_t,
            }
        };

        let grip = px(self.grip.unwrap_or(6.0));
        let spo = if i.any_page {
            RECT {
                left: insp.left - grip,
                top: insp.top,
                right: insp.left + grip,
                bottom: insp.bottom,
            }
        } else {
            RECT {
                left: insp.left,
                top: insp.top,
                right: insp.left,
                bottom: insp.top,
            }
        };

        ZoneOut {
            pill,
            rail,
            insp,
            tree,
            grid,
            gsb,
            dock,
            page,
            spo,
            wall_t,
            wall_b,
            wall_r,
        }
    }

    pub fn tree_w_px(&self, k: f64, fallback: f64) -> i32 {
        (self.tree_w.unwrap_or(fallback) * k).round() as i32
    }

    pub fn tree_radius_px(&self, k: f64, h: i32, fallback: i32) -> i32 {
        match self.tree_radius {
            Some(v) => {
                let r = (v * k).round() as i32;
                if r <= 0 {
                    0
                } else {
                    r.min((h / 2).max(0)).max(1)
                }
            }
            None => self.left.radius_px(k, h, fallback),
        }
    }

    pub fn card_w_px(&self, k: f64, fallback: i32) -> i32 {
        self.card_w
            .map(|v| (v * k).round() as i32)
            .unwrap_or(fallback)
    }

    pub fn card_h_px(&self, k: f64, fallback: i32) -> i32 {
        self.card_h
            .map(|v| (v * k).round() as i32)
            .unwrap_or(fallback)
    }

    pub fn card_gap_px(&self, k: f64, fallback: i32) -> i32 {
        self.card_gap
            .map(|v| (v * k).round() as i32)
            .unwrap_or(fallback)
    }
}

/// 一行槽位里一枚控件的量宽结果。`w` 是外框宽（含标签），`in_l` / `in_r` 是
/// 可见内容相对外框的左右缩进——槽与槽之间的分隔线按内容边取中，不按外框。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SlotSpec {
    pub w: i32,
    pub in_l: i32,
    pub in_r: i32,
    /// 伸缩权重（稿子 `flex:1`）：>0 的那几枚分掉整行剩下的宽，第一枚不再把余量
    /// 全吃掉。缺省 0 = 现状行为。
    pub grow: f64,
}

/// `order` 整理成完整、无重复、只含 `known` 的序列；没列出的按 `defaults` 补在后面。
/// 槽参数只改次序，不隐藏控件——少写一个 id 不会让那枚控件消失。
pub fn slot_sequence(order: &[String], defaults: &[&'static str]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(defaults.len());
    for id in order {
        if defaults.iter().any(|d| *d == id) && !out.iter().any(|s| s == id) {
            out.push(id.clone());
        }
    }
    for d in defaults {
        if !out.iter().any(|s| s == *d) {
            out.push((*d).to_string());
        }
    }
    out
}

/// 一行槽位的摆放。`seam` 是两枚控件**内容边**之间的目标空档（现状 `2*sp`），
/// 实际缝 = `seam - in_r(前) - in_l(后)`。
/// `split` = 第一枚钉左、其余靠右（顶条现状）；`start|center|end` 整排对齐。
/// 返回 (id, left, right) 和「内容总宽」（各宽 + 各缝），后者喂 `path_w` / `dock_w`。
pub fn place_row(
    order: &[String],
    defaults: &[&'static str],
    spec: impl Fn(&str) -> SlotSpec,
    align: &str,
    x0: i32,
    x1: i32,
    seam: i32,
) -> (Vec<(String, i32, i32)>, i32) {
    let ids = slot_sequence(order, defaults);
    let specs: Vec<SlotSpec> = ids.iter().map(|id| spec(id)).collect();
    let seams: Vec<i32> = specs
        .windows(2)
        .map(|w| (seam - w[0].in_r - w[1].in_l).max(0))
        .collect();
    let total = specs.iter().map(|s| s.w).sum::<i32>() + seams.iter().sum::<i32>();
    let mut out: Vec<(String, i32, i32)> = Vec::with_capacity(ids.len());
    if ids.is_empty() {
        return (out, 0);
    }
    // `flex:1` 那一档：整行比内容宽时，多出来的宽按权重分给写了 `grow` 的槽，
    // 第一枚按自己的宽钉在左边（不再把余量全吃掉）。没写 `grow` 的老皮肤走原逻辑。
    let grow_sum: f64 = specs.iter().map(|s| s.grow.max(0.0)).sum();
    let mut widths: Vec<i32> = specs.iter().map(|s| s.w).collect();
    if grow_sum > 0.0 {
        let extra = (x1 - x0 - total).max(0);
        let mut used = 0;
        let mut first_grow: Option<usize> = None;
        for (i, s) in specs.iter().enumerate() {
            if s.grow > 0.0 {
                first_grow.get_or_insert(i);
                let add = (extra as f64 * s.grow / grow_sum).floor() as i32;
                widths[i] += add;
                used += add;
            }
        }
        if let Some(f) = first_grow {
            widths[f] += extra - used;
        }
    }
    if align == "split" && ids.len() > 1 && grow_sum <= 0.0 {
        // 右半截从右往左排；第一枚从左边起，右缘取第二枚左缘减缝（条比内容宽时
        // 它自然把多出来的那截吃掉，和原来的面包屑一样）。
        let mut right = x1;
        let mut rr: Vec<i32> = vec![0; ids.len()];
        for i in (1..ids.len()).rev() {
            rr[i] = right;
            right -= widths[i] + seams[i - 1];
        }
        out.push((ids[0].clone(), x0, rr[1] - widths[1] - seams[0]));
        for i in 1..ids.len() {
            out.push((ids[i].clone(), rr[i] - widths[i], rr[i]));
        }
    } else {
        let grown: i32 = widths.iter().sum::<i32>() + seams.iter().sum::<i32>();
        let start = match align {
            "end" => x1 - grown,
            "center" => x0 + (x1 - x0 - grown) / 2,
            _ => x0,
        };
        let mut x = start;
        for (i, s) in specs.iter().enumerate() {
            let _ = s;
            out.push((ids[i].clone(), x, x + widths[i]));
            x += widths[i] + seams.get(i).copied().unwrap_or(0);
        }
    }
    (out, total)
}

/// `zone_rects` 的动态输入。这些都是每一帧从窗口状态量出来的，不是皮肤配置。
#[derive(Clone, Copy, Debug, Default)]
pub struct ZoneIn {
    /// 现状空格档（`Tokens::space(Space::Md)`）。
    pub m: i32,
    /// 现状条高（`Tokens::bar_h()`）。
    pub bar_h: i32,
    pub rail_open: i32,
    pub rail_t: f64,
    pub insp_t: f64,
    /// 右栏开合是否走匀速（编辑窗用：动画要一个速度，不要 cubic-bezier 的忽快忽慢）。
    /// 主浏览窗/测试参照保持 false，仍按 `ease_rail` 缓动。
    pub insp_linear: bool,
    pub org_w: i32,
    pub dock_w: i32,
    pub pill_need: i32,
    pub any_page: bool,
    pub detail: bool,
    pub pane_head_h: i32,
    pub page_dy: i32,
    pub tree_rows: i32,
    pub tree_on: bool,
    pub row: i32,
}

/// `zone_rects` 的产出。`browse::zones` 只负责把这些矩形映射到 `Zones` 的字段。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoneOut {
    pub pill: RECT,
    pub rail: RECT,
    pub insp: RECT,
    pub tree: RECT,
    pub grid: RECT,
    pub gsb: RECT,
    pub dock: RECT,
    pub page: RECT,
    pub spo: RECT,
    pub wall_t: i32,
    pub wall_b: i32,
    pub wall_r: i32,
}

fn num(v: &str) -> Option<f64> {
    let s = v.trim();
    match s.to_ascii_lowercase().as_str() {
        "" | "none" | "null" | "auto" => None,
        _ => s.parse::<f64>().ok(),
    }
}

fn set_num(dst: &mut Option<f64>, v: &str) -> bool {
    *dst = num(v);
    true
}

/// 一枚元素槽的一个字段。写错了返回 false，让上层知道这个键没被接住。
fn set_item(it: &mut Item, field: &str, v: &str) -> bool {
    match field {
        "x" => it.x = num(v),
        "y" => it.y = num(v),
        "w" => it.w = num(v),
        "h" => it.h = num(v),
        "bottom" => it.bottom = num(v),
        "radius" => it.radius = num(v),
        "font" => it.font = num(v),
        "pad" => it.pad = num(v),
        "gap" => it.gap = num(v),
        "cell" => it.cell = num(v),
        "cell_radius" => it.cell_radius = num(v),
        "track" => it.track = num(v),
        "icon" => it.icon = num(v),
        "min_w" => it.min_w = num(v),
        "block_h" => it.block_h = num(v),
        "air" => it.air = num(v),
        "side" => it.side = num(v),
        "close" => it.close = num(v),
        "close_pad" => it.close_pad = num(v),
        "bar" => it.bar = num(v),
        "track_h" => it.track_h = num(v),
        "grow" => it.grow = num(v),
        "in_l" => it.in_l = num(v),
        "in_r" => it.in_r = num(v),
        "align" => {
            let a = v.trim().to_ascii_lowercase();
            if !matches!(a.as_str(), "left" | "center" | "right" | "stretch" | "fill") {
                return false;
            }
            it.align = Some(a);
        }
        "visible" => {
            it.visible = Some(matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            ));
        }
        "sep" => {
            it.sep = Some(matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            ));
        }
        "tone" => it.tone = Some(v.trim().to_string()),
        "edge" => it.edge = Some(v.trim().to_string()),
        "on_tone" => it.on_tone = Some(v.trim().to_string()),
        "on_ink" => it.on_ink = Some(v.trim().to_string()),
        "ink" => it.ink = Some(v.trim().to_string()),
        "label" => it.label = Some(v.to_string()),
        _ => return false,
    }
    true
}

fn fmt_num(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v}")
    }
}

fn geom_lines(name: &str, g: &Geom, d: &Geom, out: &mut String) {
    if g.w != d.w {
        out.push_str(&format!(
            "L.{name}.w={}\n",
            g.w.map(fmt_num).unwrap_or_else(|| "auto".into())
        ));
    }
    if g.h != d.h {
        out.push_str(&format!(
            "L.{name}.h={}\n",
            g.h.map(fmt_num).unwrap_or_else(|| "auto".into())
        ));
    }
    if g.gap != d.gap {
        out.push_str(&format!(
            "L.{name}.gap={}\n",
            g.gap.map(fmt_num).unwrap_or_else(|| "auto".into())
        ));
    }
    if g.edge != d.edge {
        out.push_str(&format!(
            "L.{name}.edge={}\n",
            g.edge.map(fmt_num).unwrap_or_else(|| "auto".into())
        ));
    }
    if g.inner != d.inner {
        out.push_str(&format!(
            "L.{name}.inner={}\n",
            g.inner.map(fmt_num).unwrap_or_else(|| "auto".into())
        ));
    }
    if g.radius != d.radius {
        out.push_str(&format!(
            "L.{name}.radius={}\n",
            g.radius.map(fmt_num).unwrap_or_else(|| "auto".into())
        ));
    }
    if g.stroke != d.stroke {
        out.push_str(&format!(
            "L.{name}.stroke={}\n",
            g.stroke.unwrap_or(DEFAULT_STROKE)
        ));
    }
    if g.float != d.float {
        out.push_str(&format!("L.{name}.float={}\n", u8::from(g.float())));
    }
}

fn num_line(key: &str, v: Option<f64>, d: Option<f64>, out: &mut String) {
    if v != d {
        let s = v.map(fmt_num).unwrap_or_else(|| "auto".into());
        out.push_str(&format!("{key}={s}\n"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tokens::{Space, Tokens};

    fn zi(k: f64) -> ZoneIn {
        let tk = Tokens::new(k);
        ZoneIn {
            m: tk.space(Space::Md),
            bar_h: tk.bar_h(),
            rail_open: (118.0 * k).round() as i32,
            rail_t: 0.0,
            insp_t: 1.0,
            insp_linear: false,
            org_w: 286,
            dock_w: 650,
            pill_need: 940,
            any_page: true,
            detail: false,
            pane_head_h: 26,
            page_dy: 0,
            tree_rows: 0,
            tree_on: false,
            row: 26,
        }
    }

    /// 老式子原样抄一份，用来钉住「默认 layout = 现状」。
    fn legacy(rc: RECT, k: f64, i: &ZoneIn) -> ZoneOut {
        let px = |v: f64| (v * k).round() as i32;
        let m = i.m;
        let bar_h = i.bar_h;
        let wall_t = rc.top + m + bar_h + m;
        let wall_b = (rc.bottom - m - bar_h - m).max(wall_t + px(60.0));
        let zl = rc.left + m;
        let zr = (rc.right - px(160.0)).max(zl + px(240.0));
        let cap_w = px(940.0);
        let want = if i.pill_need > 0 {
            i.pill_need.min(cap_w)
        } else {
            cap_w
        };
        let pill_w = want.max(px(300.0)).min(zr - zl);
        let pl = (rc.left + ((rc.right - rc.left) - pill_w) / 2)
            .min(zr - pill_w)
            .max(zl);
        let pill = RECT {
            left: pl,
            top: rc.top + m,
            right: pl + pill_w,
            bottom: rc.top + m + bar_h,
        };

        let left_w = px(56.0);
        let rail_w = left_w + (((i.rail_open - left_w).max(0)) as f64 * ease_rail(i.rail_t)) as i32;
        let rail = RECT {
            left: rc.left + m,
            top: wall_t,
            right: rc.left + m + rail_w,
            bottom: wall_b,
        };

        let half = (rc.right - rc.left) / 2;
        let base_w = if i.org_w >= px(170.0) {
            i.org_w.min(half)
        } else {
            px(286.0).min(half)
        };
        let insp_w = (base_w as f64 * ease_rail(i.insp_t)).round() as i32;
        let insp_r = rc.right - m;
        let insp = if i.any_page && insp_w >= px(24.0) {
            RECT {
                left: insp_r - insp_w,
                top: wall_t,
                right: insp_r,
                bottom: wall_b,
            }
        } else {
            RECT {
                left: insp_r,
                top: wall_t,
                right: insp_r,
                bottom: wall_t,
            }
        };
        let tabs_h = Layout::default().tabs_h_px(k);
        let page_top = insp.top + m + tabs_h + px(6.0);
        let page = if i.any_page {
            RECT {
                left: insp.left + m,
                top: page_top + i.page_dy,
                right: insp.right - m,
                bottom: insp.bottom - m,
            }
        } else {
            RECT {
                left: insp.left,
                top: insp.top,
                right: insp.left,
                bottom: insp.top,
            }
        };

        let dock_bottom = rc.bottom - m;
        let room = (rc.right - rc.left - m * 2).max(px(240.0));
        let dock_w = if i.dock_w > 0 { i.dock_w } else { px(650.0) }.clamp(px(240.0), room);
        let dock_left = rc.left + ((rc.right - rc.left) - dock_w) / 2;
        let dock = RECT {
            left: dock_left,
            top: dock_bottom - bar_h,
            right: dock_left + dock_w,
            bottom: dock_bottom,
        };

        let wall_r = if i.any_page {
            (insp_r - base_w - m).max(rc.left + px(140.0))
        } else {
            (rc.right - m).max(rc.left + px(140.0))
        };
        let sbw = px(10.0).max(8);
        let p2 = px(2.0).max(2);
        let head_h = if i.detail { i.pane_head_h } else { 0 };
        let grid = RECT {
            left: rc.left + m + left_w + m,
            top: wall_t + p2 + head_h,
            right: (wall_r - sbw - p2).max(rc.left + px(140.0)),
            bottom: (wall_b - p2).max(wall_t + p2 + head_h + 1),
        };
        let gsb = RECT {
            left: wall_r - sbw - p2,
            top: wall_t + p2,
            right: wall_r - p2,
            bottom: (wall_b - p2).max(wall_t + p2 + 1),
        };
        let tree = if i.tree_on {
            let want = px(32.0) + i.tree_rows * i.row + px(9.0);
            let tl = rc.left + m + left_w + m;
            RECT {
                left: tl,
                top: wall_t,
                right: tl + px(236.0),
                bottom: (wall_t + want).min(wall_b),
            }
        } else {
            RECT {
                left: rc.left,
                top: wall_t,
                right: rc.left,
                bottom: wall_t,
            }
        };
        let spo = if i.any_page {
            RECT {
                left: insp.left - px(6.0),
                top: insp.top,
                right: insp.left + px(6.0),
                bottom: insp.bottom,
            }
        } else {
            RECT {
                left: insp.left,
                top: insp.top,
                right: insp.left,
                bottom: insp.top,
            }
        };
        ZoneOut {
            pill,
            rail,
            insp,
            tree,
            grid,
            gsb,
            dock,
            page,
            spo,
            wall_t,
            wall_b,
            wall_r,
        }
    }

    #[test]
    fn default_geometry_matches_legacy() {
        for &(w, h) in &[(1280, 800), (1600, 1000), (900, 600)] {
            for &k in &[1.0, 1.25, 1.5, 2.0] {
                let rc = RECT {
                    left: 0,
                    top: 0,
                    right: (w as f64 * k) as i32,
                    bottom: (h as f64 * k) as i32,
                };
                let mut i = zi(k);
                i.org_w = (286.0 * k).round() as i32;
                i.dock_w = (650.0 * k).round() as i32;
                i.pill_need = (940.0 * k).round() as i32;
                let got = Layout::default().zone_rects(rc, k, &i);
                let want = legacy(rc, k, &i);
                assert_eq!(got, want, "{w}x{h}@{k}");
            }
        }
    }

    #[test]
    fn zero_gap_and_zero_radius_are_expressible() {
        let l = Layout::default();
        assert_eq!(l.left.gap_px(1.0, 12), 12);
        assert_eq!(l.left.radius_px(1.0, 56, 10), 10);
        let mut g = Geom {
            gap: Some(0.0),
            radius: Some(0.0),
            ..Default::default()
        };
        assert_eq!(g.gap_px(1.0, 12), 0);
        assert_eq!(g.radius_px(1.0, 56, 10), 0);
        g.radius = Some(999.0);
        assert_eq!(g.radius_px(1.0, 48, 10), 24);
        g.radius = Some(20.0);
        assert_eq!(g.radius_px(2.0, 96, 10), 40);
    }

    #[test]
    fn zero_gap_connects_panels() {
        let rc = RECT {
            left: 0,
            top: 0,
            right: 1280,
            bottom: 800,
        };
        let mut i = zi(1.0);
        i.org_w = 286;
        i.dock_w = 650;
        i.pill_need = 940;
        let mut l = Layout::default();
        l.left.gap = Some(0.0);
        l.top.gap = Some(0.0);
        l.right.gap = Some(0.0);
        l.bottom.gap = Some(0.0);
        let z = l.zone_rects(rc, 1.0, &i);
        assert_eq!(z.rail.left, rc.left);
        assert_eq!(z.pill.top, rc.top);
        assert_eq!(z.insp.right, rc.right);
        assert_eq!(z.dock.bottom, rc.bottom);
        assert_eq!(z.grid.top, z.wall_t + 2);
    }

    /// 通栏底条靠 `bottom.w`：皮肤显式给宽时盖过量宽结果；不写就还是量宽居中。
    #[test]
    fn explicit_bottom_width_wins_over_measured() {
        let rc = RECT {
            left: 0,
            top: 0,
            right: 1280,
            bottom: 800,
        };
        let i = zi(1.0);
        let mut l = Layout::default();
        assert!(l.set("L.bottom.w", "4096"));
        assert!(l.set("L.bottom.edge", "0"));
        let z = l.zone_rects(rc, 1.0, &i);
        assert_eq!(z.dock.left, 0);
        assert_eq!(z.dock.right, 1280);

        let d = Layout::default().zone_rects(rc, 1.0, &i);
        assert_eq!(d.dock.right - d.dock.left, 650);
        assert_eq!(d.dock.left, 315);
    }

    #[test]
    fn parse_and_roundtrip() {
        let mut l = Layout::default();
        assert!(l.set("L.left.gap", "0"));
        assert!(l.set("L.left.radius", "0"));
        assert!(l.set("L.right.w", "360"));
        assert!(l.set("L.top.h", "48"));
        assert!(l.set("L.right.stroke", "0"));
        assert!(l.set("L.right.float", "0"));
        assert!(l.set("L.center.sb_w", "6"));
        assert!(l.set("L.card.w", "214"));
        assert!(l.set("L.card.h", "214"));
        assert!(l.set("L.card.gap", "20"));
        assert!(l.set("L.slots.top.order", "search,path,view,zoom"));
        assert!(l.set("L.slots.top.align", "start"));
        assert!(l.set("L.slots.top.labels.zoom", "缩放"));
        assert!(!l.set("L.nope.zzz", "1"));

        let text = l.lines();
        assert!(text.contains("L.left.gap=0"));
        assert!(text.contains("L.right.w=360"));
        assert!(text.contains("L.right.float=0"));
        assert!(text.contains("L.slots.top.order=search,path,view,zoom"));
        assert!(text.contains("L.slots.top.labels.zoom=缩放"));

        let mut back = Layout::default();
        for line in text.lines() {
            let (k, v) = line.split_once('=').unwrap();
            assert!(back.set(k, v), "认不出 {line}");
        }
        assert_eq!(back, l);
    }

    #[test]
    fn default_writes_no_layout_lines() {
        assert!(Layout::default().lines().is_empty());
        assert!(Layout::default().is_default());
    }

    /// 一支 `L.radius` / `L.stroke` / `L.float` 管四栏的表现形式；
    /// 单栏写过的仍以自己为准，宽高那几支一概不受影响。
    #[test]
    fn one_form_key_sets_all_four_bars() {
        let mut l = Layout::default();
        assert!(l.set("L.radius", "20"));
        assert!(l.set("L.stroke", "0"));
        assert!(l.set("L.float", "0"));
        assert!(l.set("L.left.radius", "6"));
        assert!(l.set("L.right.w", "346"));
        l.settle();
        assert_eq!(l.left.radius, Some(6.0), "单栏写过的不能被全栏键盖掉");
        for g in [l.top, l.bottom, l.left, l.right] {
            assert_eq!(g.stroke, Some(0));
            assert_eq!(g.float, Some(false));
        }
        assert_eq!(l.top.radius, Some(20.0));
        assert_eq!(l.bottom.radius, Some(20.0));
        assert_eq!(l.right.radius, Some(20.0));
        // 写回：统一键只写一次，继承来的值不再逐栏重复。
        let text = l.lines();
        assert!(text.contains("L.radius=20"));
        assert!(text.contains("L.left.radius=6"));
        assert!(!text.contains("L.top.radius"));
        assert!(!text.contains("L.right.stroke"));
    }

    /// 默认顶条：第一枚钉左、其余靠右，缝按内容缩进扣，结果必须等于原式子的
    /// `sc.left - sp*2` / `vs.left + v_in - sp*2` / `mr.left + z_in - sp*2`。
    #[test]
    fn split_places_top_row_like_legacy() {
        let defaults = ["addr", "search", "view", "zoom"];
        let spec = |id: &str| match id {
            "addr" => SlotSpec {
                w: 600,
                in_l: 0,
                in_r: 0,
                grow: 0.0,
            },
            "search" => SlotSpec {
                w: 200,
                in_l: 0,
                in_r: 0,
                grow: 0.0,
            },
            "view" => SlotSpec {
                w: 120,
                in_l: 3,
                in_r: 3,
                grow: 0.0,
            },
            _ => SlotSpec {
                w: 100,
                in_l: 4,
                in_r: 4,
                grow: 0.0,
            },
        };
        let (row, span) = place_row(&[], &defaults, spec, "split", 20, 1200, 36);
        assert_eq!(span, 600 + 200 + 120 + 100 + 36 + 33 + 29);
        let get = |id: &str| {
            let it = row.iter().find(|(s, _, _)| s == id).unwrap();
            (it.1, it.2)
        };
        assert_eq!(get("zoom"), (1100, 1200));
        // 1100 - (36 - 3 - 4) = 1071
        assert_eq!(get("view"), (951, 1071));
        // 951 - (36 - 0 - 3) = 918
        assert_eq!(get("search"), (718, 918));
        // 718 - (36 - 0 - 0) = 682
        assert_eq!(get("addr"), (20, 682));
    }

    #[test]
    fn slot_order_is_a_permutation_only() {
        let defaults = ["addr", "search", "view", "zoom"];
        let order = vec!["zoom".to_string(), "addr".to_string(), "nope".to_string()];
        assert_eq!(
            slot_sequence(&order, &defaults),
            vec!["zoom", "addr", "search", "view"]
        );
        let order = vec!["zoom".to_string(), "zoom".to_string()];
        assert_eq!(
            slot_sequence(&order, &defaults),
            vec!["zoom", "addr", "search", "view"]
        );
    }

    #[test]
    fn centered_row_puts_total_in_the_middle() {
        let defaults = ["a", "b"];
        let spec = |id: &str| SlotSpec {
            w: if id == "a" { 100 } else { 80 },
            in_l: 0,
            in_r: 0,
            grow: 0.0,
        };
        let (row, total) = place_row(&[], &defaults, spec, "center", 0, 400, 20);
        assert_eq!(total, 200);
        assert_eq!(row[0].1, 100);
        assert_eq!(row[1].2, 300);
    }

    /// 稿子 `.srch{flex:1}`：写了 `grow` 的那枚吃掉整行余量，第一枚不再独吞。
    #[test]
    fn grow_lets_search_fill_the_middle() {
        let defaults = ["addr", "search", "view", "zoom"];
        let spec = |id: &str| match id {
            "addr" => SlotSpec {
                w: 300,
                in_l: 0,
                in_r: 0,
                grow: 0.0,
            },
            "search" => SlotSpec {
                w: 260,
                in_l: 0,
                in_r: 0,
                grow: 1.0,
            },
            "view" => SlotSpec {
                w: 120,
                in_l: 0,
                in_r: 0,
                grow: 0.0,
            },
            _ => SlotSpec {
                w: 100,
                in_l: 0,
                in_r: 0,
                grow: 0.0,
            },
        };
        let (row, span) = place_row(&[], &defaults, spec, "split", 18, 1020, 12);
        assert_eq!(span, 300 + 260 + 120 + 100 + 12 * 3);
        let get = |id: &str| {
            let it = row.iter().find(|(s, _, _)| s == id).unwrap();
            (it.1, it.2)
        };
        assert_eq!(get("addr"), (18, 318));
        assert_eq!(get("search"), (330, 776));
        assert_eq!(get("view"), (788, 908));
        assert_eq!(get("zoom"), (920, 1020));
    }

    /// 胶囊 / 右栏槽：写了 `x/y/w/h/bottom` 就按文件摆，默认皮肤一字不动。
    #[test]
    fn slot_pill_and_insp_follow_skin() {
        let rc = RECT {
            left: 0,
            top: 0,
            right: 1280,
            bottom: 800,
        };
        let mut i = zi(1.0);
        i.pill_need = 940;
        i.org_w = 346;
        let mut l = Layout::default();
        assert!(l.set("L.top.w", "940"));
        assert!(l.set("L.top.h", "48"));
        assert!(l.set("L.top.edge", "16"));
        assert!(l.set("L.top.gap", "16"));
        assert!(l.set("L.right.edge", "16"));
        let base = l.zone_rects(rc, 1.0, &i);
        assert!(base.pill.left > 92, "默认胶囊是居中摆的");
        assert!(l.set("L.slots.top.item.pill.x", "92"));
        assert!(l.set("L.slots.top.item.pill.y", "16"));
        assert!(l.set("L.slots.top.item.pill.w", "940"));
        assert!(l.set("L.slots.top.item.pill.h", "48"));
        assert!(l.set("L.slots.right.item.insp.bottom", "16"));
        let z = l.zone_rects(rc, 1.0, &i);
        assert_eq!(
            z.pill,
            RECT {
                left: 92,
                top: 16,
                right: 1032,
                bottom: 64
            }
        );
        assert_eq!(
            z.insp,
            RECT {
                left: 918,
                top: 80,
                right: 1264,
                bottom: 784
            }
        );
        assert_eq!(z.grid, base.grid, "胶囊/右栏槽不该动网格");
    }

    /// 一个槽只动它自己：底坞通栏后其余版块逐字段不变。
    #[test]
    fn one_slot_moves_only_that_element() {
        let rc = RECT {
            left: 0,
            top: 0,
            right: 1280,
            bottom: 800,
        };
        let mut i = zi(1.0);
        i.pill_need = 940;
        let mut l = Layout::default();
        assert!(l.set("L.bottom.h", "46"));
        assert!(l.set("L.bottom.edge", "0"));
        let base = l.zone_rects(rc, 1.0, &i);
        assert_eq!(
            base.dock,
            RECT {
                left: 315,
                top: 754,
                right: 965,
                bottom: 800
            }
        );
        assert!(l.set("L.slots.bottom.pad_r", "342"));
        assert!(l.set("L.slots.bottom.item.dock.x", "62"));
        assert!(l.set("L.slots.bottom.item.dock.align", "stretch"));
        let z = l.zone_rects(rc, 1.0, &i);
        assert_eq!(
            z.dock,
            RECT {
                left: 62,
                top: 754,
                right: 938,
                bottom: 800
            }
        );
        assert_eq!(z.pill, base.pill);
        assert_eq!(z.insp, base.insp);
        assert_eq!(z.grid, base.grid);
    }

    /// 页内容槽：只挪页框，右栏/网格一动不动（稿子 A `.body{padding:16 18}`）。
    #[test]
    fn body_slot_moves_only_the_page() {
        let rc = RECT {
            left: 0,
            top: 0,
            right: 1280,
            bottom: 800,
        };
        let mut i = zi(1.0);
        i.org_w = 346;
        let mut l = Layout::default();
        assert!(l.set("L.top.h", "48"));
        assert!(l.set("L.top.edge", "16"));
        assert!(l.set("L.top.gap", "16"));
        assert!(l.set("L.right.w", "346"));
        assert!(l.set("L.right.edge", "16"));
        assert!(l.set("L.right.inner", "12"));
        assert!(l.set("L.right.tabs_h", "38"));
        assert!(l.set("L.right.page_gap", "0"));
        assert!(l.set("L.slots.right.item.insp.bottom", "16"));
        let base = l.zone_rects(rc, 1.0, &i);
        // 页签条高走 `tabs_h_px`（38 × 0.7 = 26.6 → 27），页顶 80 + 12 + 27 + 0 = 119。
        assert_eq!(base.page, rect(930, 119, 1252, 772));
        assert!(l.set("L.slots.right.pad_r", "18"));
        assert!(l.set("L.slots.right.item.body.x", "18"));
        assert!(l.set("L.slots.right.item.body.y", "66"));
        assert!(l.set("L.slots.right.item.body.align", "stretch"));
        assert!(l.set("L.slots.right.item.body.bottom", "16"));
        let z = l.zone_rects(rc, 1.0, &i);
        assert_eq!(z.page, rect(936, 146, 1246, 768));
        assert_eq!(z.insp, base.insp);
        assert_eq!(z.grid, base.grid);
        assert_eq!(z.pill, base.pill);
        assert_eq!(z.dock, base.dock);
        // 页切换的纵向位移还要叠在槽上，不然动画会被槽钉死。
        let mut i2 = i;
        i2.page_dy = 12;
        let z2 = l.zone_rects(rc, 1.0, &i2);
        assert_eq!(z2.page, rect(936, 158, 1246, 780));
    }

    /// 通栏 `fill`：顶条板底铺满窗口，内衬只作用于栏内内容。
    #[test]
    fn fill_stretches_bar_to_window_edge() {
        let rc = RECT {
            left: 0,
            top: 0,
            right: 1280,
            bottom: 800,
        };
        let i = zi(1.0);
        let mut l = Layout::default();
        assert!(l.set("L.top.w", "4096"));
        assert!(l.set("L.top.h", "52"));
        assert!(l.set("L.top.edge", "0"));
        assert!(l.set("L.top.gap", "0"));
        assert!(l.set("L.slots.top.pad_r", "14"));
        assert!(l.set("L.slots.top.item.pill.x", "0"));
        assert!(l.set("L.slots.top.item.pill.y", "0"));
        assert!(l.set("L.slots.top.item.pill.align", "fill"));
        let z = l.zone_rects(rc, 1.0, &i);
        assert_eq!(z.pill, rect(0, 0, 1280, 52));
    }

    fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
        RECT {
            left: l,
            top: t,
            right: r,
            bottom: b,
        }
    }

    #[test]
    fn item_slots_roundtrip_and_alias_forms() {
        let mut l = Layout::default();
        assert!(l.set("L.slots.top.items", "addr,search,view,zoom,wb"));
        assert!(l.set("L.slots.top.gap", "12"));
        assert!(l.set("L.slots.top.pad_l", "18"));
        assert!(l.set("L.slots.top.pad_r", "12"));
        assert!(l.set("L.slots.top.item.search.h", "32"));
        assert!(l.set("L.slots.top.item.search.radius", "999"));
        assert!(l.set("L.slots.top.item.view.w", "140"));
        assert!(l.set("L.slots.top.item.view.h", "32"));
        assert!(l.set("L.slots.top.item.view.cell", "32"));
        assert!(l.set("L.slots.top.item.view.cell_radius", "7"));
        assert!(l.set("L.slots.top.item.view.gap", "2"));
        assert!(l.set("L.slots.top.item.view.pad", "3"));
        assert!(l.set("L.slots.top.item.view.tone", "field"));
        assert!(l.set("L.slots.top.item.zoom.align", "right"));
        assert!(l.set("L.slots.top.item.zoom.track", "88"));
        assert!(l.set("L.slots.top.item.wb.visible", "0"));
        // 别名：L.top.items / L.top.item.<id>.*
        assert!(l.set("L.right.items", "insp,tabs"));
        assert!(l.set("L.right.item.tabs.h", "44"));
        assert!(l.set("L.right.item.tabs.pad", "18"));
        assert!(l.set("L.right.item.tabs.ink", "ink3"));

        let text = l.lines();
        assert!(text.contains("L.slots.top.item.search.h=32"));
        assert!(text.contains("L.slots.top.item.view.cell_radius=7"));
        assert!(text.contains("L.slots.top.item.zoom.align=right"));
        assert!(text.contains("L.slots.right.item.tabs.h=44"));

        let mut back = Layout::default();
        for line in text.lines() {
            let (k, v) = line.split_once('=').unwrap();
            assert!(back.set(k, v), "认不出 {line}");
        }
        assert_eq!(back, l);
    }

    /// 槽只改它自己：改 search 的宽，其它三枚的矩形一个像素都不动。
    #[test]
    fn one_slot_moves_only_that_item() {
        let mut l = Layout::default();
        assert!(l.set("L.slots.top.item.search.w", "320"));
        let parent = rect(0, 0, 1280, 52);
        let a0 = rect(22, 9, 500, 43);
        let s0 = rect(510, 9, 700, 43);
        let v0 = rect(720, 9, 860, 43);
        let z0 = rect(880, 9, 1000, 43);
        let a1 = l.slots.top.rect("addr", parent, a0, 1.0);
        let s1 = l.slots.top.rect("search", parent, s0, 1.0);
        let v1 = l.slots.top.rect("view", parent, v0, 1.0);
        let z1 = l.slots.top.rect("zoom", parent, z0, 1.0);
        assert_eq!(a1, a0);
        assert_eq!(v1, v0);
        assert_eq!(z1, z0);
        assert_eq!(s1.right - s1.left, 320);
        assert_eq!(s1.left, s0.left);

        // 再换一套皮肤（同一套槽从文件读进来），search 跟着文件走。
        let mut other = Layout::default();
        assert!(other.set("L.slots.top.item.search.w", "240"));
        assert!(other.set("L.slots.top.item.search.x", "160"));
        assert!(other.set("L.slots.top.item.search.h", "34"));
        let s2 = other.slots.top.rect("search", parent, s0, 1.0);
        assert_eq!((s2.left, s2.right, s2.bottom - s2.top), (160, 400, 34));
        // 没写槽的元素仍按现状
        assert_eq!(other.slots.top.rect("view", parent, v0, 1.0), v0);
    }

    /// 缺省布局不写任何槽：旧 `.skin` 不带这些键也能逐像素还原。
    #[test]
    fn empty_slots_are_the_identity() {
        let parent = rect(0, 0, 1280, 800);
        let fb = rect(12, 12, 300, 44);
        let l = Layout::default();
        assert_eq!(l.slots.top.rect("search", parent, fb, 1.0), fb);
        assert_eq!(l.slots.right.rect("tabs", parent, fb, 1.0), fb);
        assert!(l.slots.top.item("search").is_none());
        assert!(l.slots.top.shown("search"));
        assert!(l.lines().is_empty());
    }
}
