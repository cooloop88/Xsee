# Xsee 版式微调层设计（layout v2）

> 只做设计，不改布局代码。所有常量取自当前源码，单位为设计像素（渲染时乘 `k`）。
>
> **2026-11-04 口径修订（暂停中，未动代码）**：三套版面不是布局大改，而是在现有五区骨架上的微调；
> 深色「浮起版」与浅色「案纸」结构完全一样，只差几何 / 表面参数与配色。正确抽象是
> **一份骨架 + 两组参数 + 皮肤配色**，不是三份 layout。核心可调量只有三项：
> 每块板的长 / 宽、圆角（可为 0）、板块间距（可为 0）；另有栏内元素顺序 / 对齐 / 可选提示。
> 自由画布、板块换边、新增区域都不在本期范围。

## 1 现状盘点

### 1.1 布局入口

| 窗口 | 入口 | 位置 | 产出的矩形 |
|---|---|---|---|
| 主窗 | `zones(a, rc, menu_h)` | [browse.rs](../bin/browse.rs#L4438) | `struct Zones`（[4379](../bin/browse.rs#L4379)）14 个字段：`bar / path / tree / pv / grid / gsb / hint / status / spv / sph / rail / insp / org / spo` |
| 主窗（滚动/动画态） | `zones_shift` | 19713 | 在 `zones` 结果上整体平移 |
| 主窗（落盘/重排） | `layout(hwnd)` | 20282 | 把 `Zones` 写进 `App`，触发重绘 |
| 编辑窗 | `lay(rc, g)` | [editor.rs](../editor.rs#L797) | `wall_t / wall_b / rail / cap / bar / canvas` |
| 查看窗 | `zones(rc)` | [viewer.rs](../viewer.rs#L883) | `bar0 / bar1 / status / area` |

### 1.2 写死常量（代表性）

主窗 `zones()`：22 处 `px(...)` + 6 个 `Tokens` 档。

| 量 | 当前值 | 去处 |
|---|---|---|
| 缝 | `Tokens::space(Space::Md)` | 四边、条到墙、片到片全用它 |
| 条高 | `Tokens::bar_h()` | 顶条、底坞、状态同一档 |
| 左栏（rail）静止 | `px(56.0)` | 只有图标 |
| 左栏展开 | `rail_open_w(a.rail_lab_w, k)`，下限 `px(118.0)` | 宽度按上一帧量出来的标签宽 |
| 右栏（insp） | `px(286.0)`；`base_w = org_w`，clamp `px(170.0)`…`half` | 右缘贴边 |
| 右栏页签 | `px(30.0)`，页内容再让 `px(6.0)` | 页签条 + 缝 |
| 底坞 | `px(650.0)`，clamp `px(240.0)`…窗宽−2m，居中 | 按内容宽量 |
| 目录树浮片 | 宽 `px(236.0)`，高 `px(32.0)+n*row+px(9.0)` | 只在按「目录树」时浮 |
| 滚动条 | `px(10.0).max(8)`，另留 `px(2.0)` 内收 | 只归网格 |
| 最小宽 | 网格 `px(140.0)`、右栏占位 `px(300.0)`、坞 `px(240.0)` | 防挤没 |
| 顶条胶囊 | 上限 `px(940.0)`、下限 `px(300.0)`、右端预留 `px(160.0)` | 与查看器共用 `top_pill` |

编辑窗 `lay()`：9 处。左栏 `px(56.0)→px(118.0)`、顶条 `px(560.0)`（clamp）、`cap_w = px(6.0)*2 + side*3`、画布左缘 = `m + px(56.0) + m`。

查看窗：4 块；全屏时 `bar0/bar1/status` 收成零宽，只剩 `area`。

### 1.3 可参数化 vs 结构性耦合

**可参数化（改公式几行就能生效）**
1. 所有宽/高/间距：已经是 `px()` / `Tokens`，换成读键即可。
2. 栏的显隐：`pane_tree / pane_pv / org_open / conv_open / search_open / bar_main / bar_status` 已经各是一个布尔。
3. 停靠边：左栏、右栏、顶条、底坞各自的矩形公式独立，但**本期不做换边**（会牵连命中表与滚动条归属）。

**结构性耦合（必须连着改，否则点击与画面错位）**
1. **绘制顺序**由 `paint` 里固定的调用序决定：墙 → 左栏/浮片 → 网格 → 右栏 → 顶条 → 底坞 → 提示纱。浮片一旦挪到别处而顺序不变，就被墙盖住。
2. **命中表**在 `hit_test` 里按字段顺序逐个 `over()`，**先判底坞再判网格**；它与绘制顺序是两份手抄同一顺序的表，任何一边改了另一边不会跟着变。
3. **滚动条归属**：`gsb` 是网格右侧一条独立竖带；网格换到左边/换方向时 `gsb` 得跟着换边，且「滑块骑在外框线上」这条画法要换轴。
4. **右栏是「一片玻璃 + 换页」**，不是四个独立区：`dock_tab` 0–3 决定 `org / pv / conv / search` 谁占 `page_rect`；把其中一页拆出去等于新增一个区域。
5. **拖分只有一处**：右栏左缘 `spo`（±`px(6.0)`）改 `org_w`；`spv / sph` 在悬浮版恒为零宽。
6. **左栏宽度不是纯函数**：`rail_lab_w` 是上一帧测量结果，展开宽有 1 帧滞后；布局参数化时必须保留这个回喂通道，或改成排版后回写。
7. **右栏让位**：`wall_r` 用目标宽 `base_w` 一次到位，不跟展开动画；网格宽度因此与右栏动画解耦。

## 2 版式微调层模型（一份骨架 + 参数组）

不引入自由布局引擎。屏幕骨架仍是现有五区：顶条 / 左栏 / 中间网格 / 右栏 / 底坞，绘制与命中继续按现有区域模型走。
layout 只做两件事：

1. **区域几何**：每块板的长 / 宽、板与板之间的 gap、圆角（0 = 直角）、描边宽度、是否浮起（投影）。
2. **槽内排列**：上栏（地址栏 / 搜索 / 视图 / 缩放）与下栏图标的顺序、对齐、间距，以及可增补的标签 / 提示文字。

颜色、字号、字重一律不在 layout 里；它们仍由皮肤（五基色 + 视觉键 + 字体键）提供。

```json
{
  "ver": 2,
  "skeleton": "browse-v1",
  "regions": {
    "top":    { "w": 940, "h": 56, "gap": 12, "radius": 28, "stroke": 0, "float": true },
    "left":   { "w": 56,  "h": null, "gap": 12, "radius": 10, "stroke": 0, "float": false },
    "center": { "w": null, "h": null, "gap": 12, "radius": 10, "stroke": 0, "float": false },
    "right":  { "w": 286, "h": null, "gap": 12, "radius": 10, "stroke": 0, "float": false },
    "bottom": { "w": 650, "h": 56, "gap": 12, "radius": 28, "stroke": 0, "float": true }
  },
  "slots": {
    "top":    { "order": ["path", "search", "view", "zoom"], "align": "center", "labels": {} },
    "bottom": { "order": ["file", "edit", "view", "tool"], "align": "center", "labels": {} },
    "left":   { "order": ["folder", "preview", "convert"], "align": "start", "labels": {} }
  }
}
```

字段约束（全部可缺省；缺省 = 现行常量，老皮肤逐像素不变）：

- `regions.<区>.w / h`：设计像素。`null` / 缺省 = 按现有公式（吃满 / 按内容量 / 按拖分记忆）算。
- `regions.<区>.gap`：该板与相邻板的距离。`0` = 首尾相接；`12`（`Space::Md`）= 现状。
- `regions.<区>.radius`：圆角，`0` = 直角；上限按板高的一半封顶（胶囊 = 半高）。
- `regions.<区>.stroke`：独立描边宽度，`0` = 不描。
- `regions.<区>.float`：是否浮起（投影 + 无边框）。`true` = 浮片，`false` = 贴边。
- `slots.<栏>.order[]`：只对栏内元素（上栏 / 下栏 / 左栏）生效，元素 id 必须与现状控件一一对应；缺省 = 现有顺序。
- `slots.<栏>.align`：`start|center|end`，缺省 = 现有对齐。
- `slots.<栏>.labels.<id>`：给该控件增补一枚标签 / 提示文字；缺省 = 不带。
- **不做**：`dock` 换边、新增第六区、中间混合形态、自由 x/y 摆放。

### 2.1 三套版面 = 同一骨架 + 两组参数

| | 参数组 A（深色·浮起 / 分离） | 参数组 B（浅色·相接 / 直角） |
|---|---|---|
| 板块 gap | > 0（实测 12 / 16 / 20） | 0（首尾相接） |
| 圆角 | > 0（面板圆角；顶条胶囊 = 半高） | 0（直角） |
| 投影 / 浮起 | 每板独立投影，无边框浮起 | 无独立投影，贴边相接 |
| 描边 | 各自 1px 细边 | 接通成整块，只留分隔线 |
| 配色 | 深 | 浅 |
| 骨架 | 完全相同 | 完全相同 |

结论：**不写三份 layout**。落盘是「一份 `skeleton=browse-v1` + 两组 `geometry / surface` 参数 + 两套皮肤配色」；
第三套只是再来一组参数。阶段 3 的验收只比这张表里列出的项。

### 2.2 与旧 v1 草案的差别

旧草案里的 `dock` 换边、`visible / order / collapsible`、`center.mode:mixed`、`float[]` 自由锚点，
本期**全部移出**：它们会动命中表与滚动条归属，收益不成比例。保留 `visible` 与 `resizable` 仅作为
现有开关的配置化（不是新能力）。

## 3 映射表

### 3.1 两套 HTML 版式（实测数值）

| | 版式 A（`.A`，浮片） | 版式 B（`.B`，贴边） |
|---|---|---|
| 顶条 | `absolute left:92 top:16 940×48`，`radius:999px` | `top:0` 全宽、`h:52`、只一条 `border-bottom` |
| 左栏 | rail 展开（给标签留 92） | `left:0 w:58 top:52 bottom:44`，`border-right` |
| 右栏 | `.pane` 1px 边 + 投影 | `w:360` 贴右 `border-left`，方角 |
| 底坞 | 居中胶囊 | 全宽 `h:44`，`border-top` |
| 中间 | `minmax(232px,1fr)`、行 198、缝 16 | `minmax(214px,1fr)`、行 214、缝 20 |
| 圆角 | 999 / 面板圆角 | 只有按钮 7 |

结论：A 与 B **结构相同**（顶条 + 左 rail + 中网格 + 右栏 + 底坞），差的是「浮起/贴边 + 圆角/直角 + 卡片尺寸/缝」。

### 3.2 20 版目录

20 份 `v*.html` 的结构标记（`grid-template-columns` + `position:fixed`）**每份恰好 2 处**，骨架一致。差异分布：

- 配色 8 份：`02 素白 / 03 米灰 / 04 宣纸 / 05 石墨 / 06 砚青 / 07 墨玉 / 08 玄黑` + `01 现状对照`。
- 边/影/玻璃 8 份：`09 雾玻璃 / 10 硬边 / 11 轻影 / 12 中性一档 / 13 双色 / 14 单点强调 / 19 亮边 / 20 暗缝`（视觉层，不是布局）。
- **密度/摆法 4 份**：`15 密排 / 16 疏朗 / 17 通栏 / 18 悬浮` —— 只有这 4 份动结构。

### 3.3 逐项判定（按微调层口径）

| 差异项 | 归属 | 落点 | 现状 / 代价 |
|---|---|---|---|
| 板块宽高（56/58/92、286/360、650…） | 几何参数 | `regions.*.w / h` | 常量改读键 |
| 板块间距 0 / 12 / 16 / 20 | 几何参数 | `regions.*.gap` | 常量改读键 |
| 圆角 0 / 面板圆角 / 半高胶囊 | 几何参数 | `regions.*.radius` | 需把「单一 `g.radius`」拆成逐板档 |
| 描边 / 无边框 | 表面参数 | `regions.*.stroke` + 视觉 `sf.*` | 需接到玻璃绘制入参 |
| 投影阶梯 / 浮起 | 表面参数 | `regions.*.float` + 视觉 `sf.shadow*` | 需接到绘制；现有投影为一档 |
| 上栏元素顺序 / 对齐 | 槽参数 | `slots.top` | 需拆现有 `pill` 的固定排布 |
| 下栏图标顺序 | 槽参数 | `slots.bottom` | 需拆现有 `dock` 分组固定序 |
| 提示 / 标签文字 | 槽参数 | `slots.*.labels` | 需新增绘制与 `pill_need` / `dock_w` 重算 |
| 卡片尺寸 232/198/16 ↔ 214/214/20 | 中心区几何 | `center`（阶段 2 后再接） | 现在算在 `paint_grid` 内，需接线 |
| 配色 / 字号 / 字重 | 皮肤层（非 layout） | 五基色 + 视觉键 + `z.*` / `zb.*` | 已具备 |
| CSS 常驻动效（呼吸光、流动渐变） | 不做 | — | 需帧节拍与持续重绘，单列「动画层」 |
| 任意 x/y 自由摆放 | 不做 | — | 命中表 / 滚动条 / 虚拟化按区域建模 |
| 板块换边 / 新增区域 | 不做 | — | 会破坏命中与滚动条归属 |

本期要做的：几何参数 5 项 + 槽参数 3 项；不做的 3 项在报告里单列。

## 4 阶段计划（阶段 1 / 2 已交付，阶段 3 待开工）

### 阶段 1 —— 区域几何可配（默认值 = 现常量）· 已交付
- 新增 `ui/layout.rs`：`Layout / Geom / SlotCfg`；`Layout::default()` 全部取 1.2 表的现值。
- `Look` 加 layout 字段，皮肤文件按 `L.*` 解析，缺省 = 默认；老皮肤不带 layout 等价于默认。
- 主窗先接：顶条 / 左栏 / 中间 / 右栏 / 底坞的 `w / h / gap / radius / stroke / float` 从 layout 取数，**公式原样**。
- 圆角支持「逐板一档」，取值 `0`（直角）与现有档；顶条胶囊按半高封顶。
- 验收（见 §6）：
  - [x] 1280×800 / 1600×1000 / 1920×1200 / 2560×1600 四档新旧 `Zones` 逐字段相等；
  - [x] 探针图逐像素比对 0 差异（1.0 / 1.25 / 1.5 / 2.0 四档 DPI）；
  - [x] `cargo check --all-targets` / `cargo test --lib` / `ui_gate.py` 全过。
- 回退：只动主窗取数与新增文件，`Layout::default()` 即回退开关。

### 阶段 2 —— 栏内元素顺序 / 对齐 / 提示 · 已交付
- 上栏四组（`addr` 面包屑+▾ / `search` 查找 / `view` 视图四档 / `zoom` 缩放）拆成 `slots.top.order`；
  底坞八枚（`back/fwd/up/shot/findsim/editor/ref/conv`）拆成 `slots.bottom.order`。
- `place_row()` 一处算位置：缝按「内容边」扣缩进，`split`（缺省，地址钉左、其余靠右）/ `start|center|end`。
- `labels.<id>` 承载提示文字：顶条贴控件左缘、底坞贴图标右侧，宽度一起进 `path_w` / `dock_w`。
- 命中表随配置重建：绘制和命中用同一份 `place_row` 矩形，`▾` / 查找 / 视图四枚 / 缩放两枚 / 底坞八枚全部按新矩形登记。
- 验收（见 §7）：
  - [x] 默认 order = 现状，默认 align = `split`，默认无标签 → 矩形算式与老式子逐项相等（单测钉死）；
  - [x] 顺序倒置 / 控件移位后，绘制与命中同时换位（同一份矩形）；
  - [x] 三项门禁全过。
- 回退：皮肤不带 `L.slots.*` 即现状；代码回退按 §7.4。

### 阶段 3 —— 三套版面落成「配置对」· 已交付
- 每套 = 一份 layout 参数 + 一套皮肤（五色、字号、字重、透明度 / 模糊键照常写入）。
- **只写一份骨架**：三套共用 `skeleton=browse-v1`，各自只换「参数组 A / B + 配色」，不复制布局。
- 只比这几项：板块宽高、gap（分离 / 相接）、圆角（浮起 / 直角）、栏内顺序与是否带提示、颜色字号。
- 验收（见 §8）：
  - [x] 逐项与 HTML 的 CSS 数值对表，>1px / >1pt 偏差逐条解释；
  - [x] 三套探针图与默认皮肤同图对比（`work/qc/layout_probe_skins.png`）；
  - [x] 报告单列「配置带来的差异」与「仍做不到的差异」。
- 不做：CSS 常驻动效（呼吸光、流动渐变）列为「动画层」；过渡类（悬停淡入、选中渐变）逐项单独实现。

### 明确不做（报告里单列）
- 任意 x/y 自由摆放；板块换边；新增第六区；中间「列表 + 预览同屏」。
- 常驻动画：需要帧节拍与持续重绘路径，不因做不了动效而降低静态观感。

## 5 结论

**一套骨架**
顶条 + 左栏 + 中间网格 + 右栏 + 底坞，绘制与命中仍按现有区域模型。

**两组参数**
A（浮起 / 分离）：gap > 0、圆角 > 0、独立投影与描边；B（相接 / 直角）：gap = 0、圆角 = 0、无独立投影。
深色与浅色结构完全相同，只差这两组参数与配色。

**三个可调量**
每块板的长 / 宽、圆角（可 0）、板块间距（可 0）；栏内再加顺序 / 对齐 / 可选提示。

**一句话**：本期只做「版式微调层」——一份骨架 + 可切换的几何 / 表面参数 + 皮肤配色，
以后新皮肤只是再给一组参数和五色，不改代码。

## 6 阶段 1 交付（2026-11-04）

### 6.1 交付点

| 项 | 位置 |
|---|---|
| layout 运行时 | [ui/layout.rs](../ui/layout.rs)（`Geom / SlotCfg / Layout / zone_rects / L.* 解析与写回`） |
| 皮肤挂载 | [theme.rs](../theme.rs)（`Look.layout` + `Theme.layout`，`L.*` 与老键同在 `key=value` 行里） |
| 主窗取数 | [browse.rs](../bin/browse.rs)（`zones()` 改走 `zone_rects`，绘制仍用原顺序） |
| 逐区圆角 / 描边 / 浮起 | 顶条胶囊、窗钮胶囊、左栏、树浮片、右栏、底坞；`glass::rounded` 新增圆角 0 与不描边两档 |
| 默认不变开关 | `Layout::default()`；老皮肤不带 `L.*` 即等价默认 |
| 源码快照 | `G:\AI_World\我的项目\Xsee\_src_snapshot_20261104_layout`（排除 target* / work / _ui_probe / .screenshots） |
| 逐像素探针 | `bin/layout_probe.rs`；产物 `work/qc/layout_probe.png` 与 `layout_probe_1.25/1.5/2.0.png` |

### 6.2 验收结果

- `cargo check --all-targets`：0 error。
- `cargo test --lib`：126 passed（新增 5 条 layout 测试）。
- `ui_gate.py`：0 命中。
- 默认 layout vs 老式子：1280×800、1600×1000、1920×1200、2560×1600 四档，`DIFF_PIXELS=0`。
- 单元测试 `default_geometry_matches_legacy` 覆盖 3 种窗口 × 4 个 DPI，逐字段相等。

### 6.3 设计遗漏清单（发现 → 统一 → 影响）

| # | 发现的缺口 | 如何统一 | 影响控件 |
|---|---|---|---|
| 1 | 圆角只有全程序一档（`Tokens::radius_of()` / `radius(h)`），无法逐板 0 / 胶囊 | 每块板一个 `radius`；`0` = 直角，大于半高按半高封顶 | 顶条胶囊、窗钮胶囊、左栏、树浮片、右栏、底坞、卡片 |
| 2 | 缝隙只有全局 `Space::Md`，板与板无法「首尾相接」 | 每块板一个 `gap`；`0` = 相接 | 四块板外边距、板间缝、右栏页内衬、滚动条槽 |
| 3 | 条高 `Tokens::bar_h()` 被顶条 / 底坞 / 状态条共用，不能分设 | `top.h` 与 `bottom.h` 各自可覆盖 | 顶条、底坞、状态条 |
| 4 | 栏宽写死 56 / 286 / 650 | `left.w` / `right.w` / `bottom.w`（`auto` = 按内容量） | 左栏、右栏、底坞 |
| 5 | 右栏的下限 / 收拢阈值 / 页缝 / 拖手 / 页签高没有键 | `right.min_w / collapse_at / page_gap / grip`、`right.tabs_h` | 右栏、页签条、拖分手柄 |
| 6 | 左栏展开地板 118、树浮片 236 写死 | `left.open_min`、`left.tree_w`、`left.tree_radius` | 左栏展开、目录树浮片 |
| 7 | 顶条胶囊 940 / 300 / 160 / 240 写死 | `top.max_w / min_w / reserve / room` | 顶条胶囊 |
| 8 | 网格最小 140 / 60、滚动条 10 / 8 / 2 写死 | `center.min_w / min_h`、`center.sb_w / sb_min / sb_pad` | 中间网格、滚动条槽 |
| 9 | 描边只有 `pal.edge` 一档，无法「不描边」 | 每块板 `stroke`（0 = 不描）；`glass::rounded` 认圆角 0 与 `edge=0` | 五块板、树浮片 |
| 10 | 浮起 / 投影只有视觉一档，无法逐板关 | 每块板 `float`；默认 true = 现状 | 五块板、树浮片 |
| 11 | 上栏 / 下栏元素顺序、对齐、提示文字没有承载位 | `slots.<栏>.order / align / labels.<id>` 已解析与保存；绘制接线在阶段 2 | 路径、查找、视图、缩放；底坞四组；左栏三枚 |
| 12 | 卡片尺寸 / 缝没有布局键 | `card.w / h / gap` 已解析与保存；`paint_grid` 接线在阶段 3 | 缩略图墙 |
| 13 | 字号 / 字重只有分档统一，不能按槽覆盖 | 视觉键已有分档；槽级覆盖排进阶段 3 | 所有文字 |
| 14 | 绘制顺序与命中表是两份手抄 | 阶段 2 起用同一份槽顺序重建命中 | 全部可点区域 |

### 6.4 阶段 1 明确未做

- 槽内顺序 / 对齐 / 提示文字的实际绘制与命中重建（阶段 2）。
- 卡片 232/198/16、214/214/20 的落图（阶段 3，键已就位）。
- 字号 / 字重的槽级覆盖（阶段 3）。
- CSS 常驻动效（动画层，不做）。
- 任意 x/y 自由摆放、板块换边、新增第六区（不做）。

### 6.5 回退

把 `ui/layout.rs`、`theme.rs`、`browse.rs`、`glass.rs`、`Cargo.toml`、`bin/layout_probe.rs` 按快照
`_src_snapshot_20261104_layout` 覆盖回去即可；没有改皮肤文件，也没有动 `target_alt5c` 里的旧产物。

## 7 阶段 2 交付（2026-11-04）

### 7.1 交付点

| 项 | 位置 |
|---|---|
| 槽位量宽 / 排序 / 摆放 | [ui/layout.rs](../ui/layout.rs)：`SlotSpec`、`slot_sequence()`、`place_row()` |
| 顶条四组接槽 | [browse.rs](../bin/browse.rs) `paint_path`：`addr / search / view / zoom` 先量宽再摆，`sc / vs / pr / tr / mr` 全部由摆好的矩形派生 |
| 底坞八枚接槽 | 同文件 `paint_bar`：`BtnDef.slot` 稳定名 + `slots.bottom.order` + `labels` |
| 标签承载 | `slot_label_w()` / `draw_slot_label()`；顶条贴控件左缘，底坞贴图标右侧 |
| 命中重建 | 同一份矩形喂 `reg_hit` / `a.ui.add` / `a.zoom.hit_box`，不再另算 |
| 顶条定宽 | `Layout::pill_rect` 认 `top.w`；缺省仍按内容量宽（现状） |

### 7.2 验收结果

- `cargo check --all-targets`：0 error。
- `cargo test --lib`：129 passed（新增 `split_places_top_row_like_legacy`、`slot_order_is_a_permutation_only`、`centered_row_puts_total_in_the_middle`）。
- `ui_gate.py`：0 命中。
- `layout_probe`：`DIFF_PIXELS=0`（区域几何未被本阶段改动）。
- 默认逐像素不变的三条依据：
  1. 默认 order = 现状、`align` 缺省 `split`、标签宽度全 0 → `place_row` 的矩形与原式子逐项相等（单测钉死 a 组 600/200/120/100、缝 36/33/29 那一组数）；
  2. `path_w = padl + span + padr`，`span` 就是原式子里的「面包屑 + 三道缝 + 查找 + 视图 + 缩放」之和；
  3. 底坞默认序补全后就是 `BTNS` 顺序，`nsep` / `items_w` / 居中取 `g0` 中心与原式相同。

### 7.3 设计遗漏清单（阶段 2 新增）

| # | 发现的缺口 | 如何统一 | 影响控件 |
|---|---|---|---|
| 15 | 顶条四组只有固定次序；`align` 没有落点（胶囊按内容自动量宽，对齐永远看不出变化） | `slots.top.order` 换序；`top.w` 显式给宽后 `start/center/end` 生效，缺省 `split` 保持现状 | 面包屑、查找、视图、缩放 |
| 16 | 底坞次序写死在 `BTNS`，没有稳定名字可引用 | `BtnDef.slot` 稳定名；`slots.bottom.order` 按名字换序，漏写的按现状补在后面（只换序不隐藏） | 底坞八枚 |
| 17 | 两枚控件之间的缝按外框量，遇到有内衬的控件（视图槽 / 缩放钮）会忽宽忽窄 | 缝统一按**内容边**算：`2sp - in_r(前) - in_l(后)`，由 `place_row` 一处算 | 顶条三道线、底坞分隔线 |
| 18 | 提示文字没有承载位 | `labels.<id>`：顶条贴控件左缘、底坞贴图标右侧；宽度进 `path_w` / `dock_w`；只提示，不抢点击 | 顶条四组、底坞八枚 |
| 19 | 绘制一套坐标、命中另抄一套，换序必错位 | `place_row` 的结果同时喂绘制和 `reg_hit` / `a.ui.add` / `zoom.hit_box` | 全部可点区域 |
| 20 | 底坞居中取 `g0` 中心，对齐却要窗口边，两个坐标系混用 | 居中仍取 `g0` 中心（与原式逐像素一致），`start / end` 才取 `a.client` 两侧 | 底坞本体 |
| 21 | 标签宽度只在绘制时算，量宽阶段拿不到 | `slot_label_w()` 在量宽阶段先算一遍，绘制复用同一个宽（`text_w` 同一字体） | 顶条 / 底坞所有带标签项 |

### 7.4 本阶段明确未做 / 回退

- 左栏 / 右栏的 `slots.left` / `slots.right` 键已能解析与写回，但**未接绘制**——三套版式用不到栏内重排，等真需要时再接。
- 字号 / 字重的槽级覆盖仍归阶段 3（视觉层键）。
- 回退：皮肤不带 `L.slots.*` 即回到现状；代码回退按 §6.5 同一份快照。

## 8 阶段 3 交付（2026-11-04）

### 8.1 交付点

| 项 | 位置 |
|---|---|
| 三套 = 一份骨架 + 两组参数 | 三份皮肤只写 `L.*` 参数段，布局代码只有 `ui/layout.rs` 一份，没有第二份 `zone_rects` |
| 参数组 A（浮起） | [浮光·深空浮片.skin](../../resources/skins/皮肤/深色/浮光·深空浮片.skin)：`top 940×48 / edge16 / gap16 / r999`、`left 60 r20`、`right 346 r20 gap16 inner12 tabs38 page_gap0`、`bottom 44 r999 gap20`，四块 `float=true stroke=1` |
| 参数组 B（相接） | [案纸·赭橙.skin](../../resources/skins/皮肤/浅色/案纸·赭橙.skin)：`top 52 / left 58 / right 360 / bottom 44`，`top.w / bottom.w` 通栏、`edge0 gap0 r0`，全部 `float=false` |
| 参数组 B（看图台） | [看图台·依据版.skin](../../resources/skins/皮肤/深色/看图台·依据版.skin)：`top 50 / left 62 / right 342 / bottom 46`，其余同 B |
| 新增三个几何量 | [ui/layout.rs](../ui/layout.rs)：`Geom.edge / inner`；`gap_px / edge_px / inner_px`；缺省全部回落 `gap` |
| 顶条定宽接上挖 | `Layout::pill_rect` 认 `top.w`；超出可用宽时夹到 `zr`（右端窗钮预留以内） |
| 页签与页缝键 | `right.tabs_h / right.page_gap` 独立于全局档 |
| 逐套探针 | [bin/layout_probe.rs](../bin/layout_probe.rs)：`layout_from_skin()` 只读皮肤里的 `L.*` 行，套在默认骨架上出矩形；第二张图 `work/qc/layout_probe_skins.png` |

### 8.2 逐项对数表（CSS 原值 ↔ 皮肤键 ↔ 探针实测）

探针窗口 1280×800、`k=1`；CSS 设计稿画布 2048×1152，固定宽高可直接比，位置只比「到本窗口边的距离」。
`m`（旧全局缝）在 A 组被 `edge=16` 取代，在 B 组被 `edge=0` 取代。

**A · 浮光（参数组 A）**

| 项 | CSS 原值（两版式_含动效.html `.A`） | 皮肤键 | 探针实测 | 差 |
|---|---|---|---|---|
| 顶条 宽/高 | `width:940 height:48` | `top.w/ h` | 940×48 | 0 |
| 顶条 圆角 | `border-radius:999px` | `top.radius=999` → 半高封顶 24 | 24 | 0（CSS 999 即胶囊） |
| 顶条 到窗 | `left:92 top:16` | `top.edge=16 gap=16` | y=16；x=170（居中） | y 0，x 78（§8.3-1） |
| 左栏 宽 | `width:60` | `left.w=60` | 60 | 0 |
| 左栏 圆角 | `border-radius:20px` | `left.radius=20` | 20 | 0 |
| 左栏 上下 | `top:80 bottom:80` | `left.edge=16 top.h=48 gap=16` | 80 → 高 640（800−160） | 0 |
| 右栏 宽 | `width:346` | `right.w=346` | 346 | 0 |
| 右栏 圆角 | `border-radius:20px` | `right.radius=20` | 20 | 0 |
| 右栏 右/上 | `right:16 top:80` | `right.edge=16` | 右 1264，上 80 | 0 |
| 右栏 下 | `bottom:16` → 784 | 与网格共 `wall_b` | 720 | −64（§8.3-2） |
| 右栏 与网格缝 | `.grid right:378` = 16 + 346 + 16 | `right.gap=16` | 16（网格右 890 → 右栏左 918） | 0（另有 12 归滚动条槽） |
| 页签高 | `margin 12 + padding 4 + u 30 + 4` = 50 | `inner=12 tabs_h=38 page_gap=0` | 页顶 130（80+50） | 0 |
| 底坞 高 | `height:44` | `bottom.h=44` | 44 | 0 |
| 底坞 圆角 | `border-radius:999px` | `bottom.radius=999` → 22 | 22 | 0 |
| 底坞 下/缝 | `bottom:16`；网格 `bottom:78`（板间 = 78−16−44 = 18） | `bottom.edge=16 gap=20` | 坞 740..784；左栏底 720（= CSS `bottom:80`）；网格底 718 | 网格底 −4（§8.3-5） |
| 面板底/边 | `--pane rgba(255,255,255,.055)`、`--edge .11` | `sf.opacity=.055 sf.hi=.11 stroke=1` | 整圈 1px | 整圈 vs 单边（§8.3-10） |

**B · 案纸（参数组 B）**

| 项 | CSS 原值（`.B`） | 皮肤键 | 探针实测 | 差 |
|---|---|---|---|---|
| 顶条 高 | `height:52` | `top.h=52` | 52 | 0 |
| 顶条 宽 | `left:0 right:0` 全宽 | `top.w=4096`（夹到可用宽） | 1120（1280−160） | −160（§8.3-3） |
| 顶条 到窗 | `top:0`，`border-bottom:1px` | `top.edge=0 gap=0 stroke=1` | y=0 | 0 |
| 左栏 宽 | `width:58` | `left.w=58` | 58 | 0 |
| 左栏 上下 | `top:52 bottom:44` | `left.edge=0 gap=0` | 52 → 高 704 | 0 |
| 网格 左/上 | `left:58 top:52` | `left.w / top.h / gap=0` | 58 / 54 | 上 +2（§8.3-5） |
| 右栏 宽 | `width:360` | `right.w=360` | 360 | 0 |
| 右栏 上/下 | `top:52 bottom:44` | `right.edge=0` | 52..756，高 704 | 0 |
| 页签高 | `height:44`，`padding:0 18px` | `inner=0 tabs_h=44 page_gap=0` | 页顶 96（52+44） | 0 |
| 底坞 高 | `height:44` | `bottom.h=44` | 44 | 0 |
| 底坞 宽/位 | `left:0 right:0 bottom:0` 全宽 | `bottom.w=4096`（夹到可用宽） | 1280×44 @0,756 | 0 |
| 圆角 | 板全直角（仅按钮 7） | 四块 `radius=0` | 0 | 0 |
| 板间 | 首尾相接 | `gap=0` | 0 | 0 |

**看图台（参数组 B，第二组尺寸）**

| 项 | CSS 原值（看图台_依据版.html） | 皮肤键 | 探针实测 | 差 |
|---|---|---|---|---|
| 顶带 高 | `band 50` | `top.h=50` | 50 | 0 |
| 左栏 宽 | `rail 62` | `left.w=62` | 62 | 0 |
| 右栏 宽 | `insp 342` | `right.w=342` | 342 | 0 |
| 底坞 高 | `dock 46` | `bottom.h=46` | 46 | 0 |
| 底坞 宽/位 | `left:62 right:342` → 876 宽 | 内容量 + 居中 | 650×46 @315,754 | 宽 −226（§8.3-4） |
| 页签高 | 44（同 B） | `tabs_h=44 inner=0 page_gap=0` | 页顶 94（50+44） | 0 |
| 圆角/板间 | 直角、相接 | `radius=0 gap=0 edge=0` | 0 / 0 | 0 |

结论：**三套只换参数，未写三份布局**；A 与 B 的结构（五区字段、绘制顺序、命中表）完全相同。

### 8.3 偏差清单（>1px / >1pt 逐条解释）

| # | 偏差 | 值 | 原因 / 边界 |
|---|---|---|---|
| 1 | A 顶条 x：170 vs CSS 92 | 78px | 现有 `pill_rect` 按窗口居中、且右端要让 160 给窗钮；CSS 是左钉 92。要改得动「居中」这条现状，收益为零，保留 |
| 2 | A 右栏底：720 vs CSS 784 | 64px | 五区模型里 `wall_b` 是网格/右栏共用下沿，底坞占高；CSS 的底坞是居中胶囊，可与右栏在竖直方向重叠。这是「区域不重叠」骨架的边界 |
| 3 | B/看图台 顶条右边预留 160 | −160px | 窗钮（最小化/最大化/关闭）画在顶条右侧，`top.reserve=160`；CSS 的 `.wbtns` 放在 `.top` 内部。若要全宽，需把窗钮改为叠画在板内（跨层，不在本期） |
| 4 | 看图台 底坞宽 650 vs CSS `left:62 right:342`（876） | −226px | 看台底条是「左栏与右栏之间的一段」，我们的坞只有「内容量居中」一档；要精确需给坞加左右锚（跨绘制与命中），不在本期 |
| 5 | 网格内沿：上 +2、右 −12 | +2 / −12 | `sbw + sb_pad` 滚动条槽骑在网格外框内；CSS 无独立滚动条带。A 另因 `bottom.gap=20`（保左栏底 80）再让 2 |
| 6 | 页面矩形不含 body padding | A 16/18、B 18/20 | 区域矩形只到页框；内衬由 `paint` 侧统一加（现状），不重复进矩形 |
| 7 | 顶条/底坞内衬 | A `padding 0 12 0 18`、B `0 14 0 22` | 槽位模型只排元素顺序与缝；首尾内衬仍取 `path`/`dock` 的现有 pad，未做槽级 pad 键 |
| 8 | 字号 | A 11/11.5/12/13、B 13/12.5… | 皮肤 `z.*` 与 `g.*` 已按 CSS 逐档写入；槽级覆盖未开（§8.4-26） |
| 9 | 描边画法 | 整圈 1px vs 单边 | `glass::rounded` 只有整圈描边；B 的 `border-bottom/left/right` 靠「板相接 + 缝 0」视觉上等价，逐像素不等价 |
| 10 | A/B 面板底色 | 半透明白纱 vs 实心白 | A 走 `sf.opacity=.055`，B 走 `float=false` + ground 基色；Windows 无 backdrop-filter，模糊用离屏近似（既有实现） |
| 11 | 底坞圆角 999 → 22/24/25 | 0 | 半高封顶是刻意规则（CSS 999 的效果就是胶囊） |

### 8.4 设计遗漏清单（阶段 3 新增）

| # | 发现的缺口 | 如何统一 | 影响控件 |
|---|---|---|---|
| 22 | 外边距 / 板间距 / 内衬混成一个 `gap`，B 的「贴窗 0 + 板间 0 + 页内衬 0」与 A 的「离窗 16 + 板间 16 + 内衬 12」没法同时表达 | 拆成 `edge / gap / inner` 三个量；缺省全部回落 `gap`，老皮肤与默认完全不变 | 四块板外边距、板间缝、右栏页内衬、树浮片、滚动条槽 |
| 23 | `top.w` 只在量宽处被读，`pill_rect` 保持旧上限 940 / 下限 300 / 预留 160 | `pill_rect` 认 `top.w`；超可用宽夹到 `zr`，低于下限夹到下限 | 顶条胶囊、查看器顶条 |
| 24 | 圆角只有一个全局档，表达不了「胶囊 / 面板圆角 / 直角」三档并存 | 每板 `radius`，`0`=直角，大于半高按半高封顶 | 顶条、窗钮、左栏、右栏、底坞、树浮片、卡片 |
| 25 | 页签高、页内容缝、底坞高都挂在全局 `bar_h` / 固定 30+6 | `right.tabs_h`、`right.page_gap`、`bottom.h` 独立 | 右栏页签条与页面、底坞、状态条 |
| 26 | 量出来的宽度盖住皮肤键：`right.w` 被拖分记忆 286 盖掉，`bottom.w` 被量宽结果 650 盖掉（B 的通栏底条读不到） | 明确优先级：右栏 = 拖分记忆 > `right.w` > 默认 286；底坞 = 显式 `bottom.w` > 量宽结果 > 默认 650。探针传 `org_w=0` 读皮肤值 | 右栏、网格宽度、`spo` 拖手、底坞与坞内命中 |

### 8.5 配置能带来的差异 / 仍做不到的差异

**配置带来（改皮肤即可）**

- 板块宽 / 高 / 外边距 / 板间缝 / 圆角（含 0 与胶囊）/ 描边开关 / 浮起开关。
- 栏内元素顺序、对齐、可选标签提示；命中表随同一份矩形重建。
- 配色（五色基色）、字号分档、透明度 / 模糊 / 投影强度。
- 三套共用 `skeleton=browse-v1`；新增皮肤 = 再给一组 `L.*` + 五色，不改代码。

**仍做不到（结构 / 绘制层边界）**

- CSS 常驻动效：`land` 落位、呼吸光、`numtick` 数字滚动、卡片 hover 抬升 —— 需帧节拍与持续重绘，单列「动画层」。
- 任意 x/y 自由摆放、板块换边、新增第六区、底坞与右栏纵向重叠。
- 看图台式「左栏到右栏之间」的底条左右锚（坞只有内容量居中 / 通栏两档）。
- CSS 单边 `border-bottom/left/right` 的逐像素画法（现为整圈 1px）。
- 顶条真正通栏到窗钮内侧（现预留 160）。
- `backdrop-filter` 的真实高斯模糊（现为离屏近似，属既有实现）。

### 8.6 验收结果 / 回退

- `cargo check --all-targets`：0 error。
- `cargo test --lib`：130 passed（新增 `explicit_bottom_width_wins_over_measured`；`edge/inner` 缺省回落 `gap` 使全部旧断言保持成立）。
- `ui_gate.py`：0 命中。
- `layout_probe`（默认 layout vs 老式子）：`DIFF_PIXELS=0`；三套皮肤探针图 `work/qc/layout_probe_skins.png` 与 8.2 表数值一致。
- 默认布局逐像素不变的三条锁：`Layout::default()` 全部取旧常量；`edge/inner` 缺省 = `gap`；皮肤不带 `L.*` 即等价默认。
- 回退点：
  1. 皮肤层：删掉三份 `.skin` 里的 `L.*` 段 → 立刻回到默认版式，不动代码。
  2. 代码层：按 §6.5 快照 `_src_snapshot_20261104_layout` 覆盖 `ui/layout.rs`、`theme.rs`、`browse.rs`、`glass.rs`、`Cargo.toml`、`bin/layout_probe.rs`。
  3. 构建：`target_alt5c` 可整目录丢弃，重跑 `cargo build --target-dir target_alt5c`。

## 9 背景层：贴图 → HTML 实色（2026-11-04）

### 9.1 旧的贴图链（已断）

| 环节 | 位置 | 说明 |
|---|---|---|
| 图源 | [glass.rs:1123](../glass.rs#L1123) `WALL_PHOTO` | 写死的 `…\src_glass\wall_test.jpg`；盘上只有 `wall_test1.jpg`，这张图**当前根本不存在** |
| 解码 | `photo_src()` | `encode::decode` 只解一次，失败返回 `None` |
| 贴上 | `photo_ground()` | 等比盖住 + 居中裁，铺满主窗地面；失败返回 false |
| 调用 | [browse.rs](../bin/browse.rs) `wall_bmp()`、[editor.rs](../editor.rs) `paint_glass` | 主窗与编辑窗各一处；图片进 `Wall` 缓存位图 |
| 磨砂 | `pane_frost` / `frost_bake` / `face_bake` | 玻璃底从**已经画好地面的帧缓冲**取样做盒模糊，所以贴图**参与磨砂** |
| 换皮肤 | 无 | 没有任何皮肤键控制这张图；`face_*` 是玻璃蒙版，与图片无关。**贴图不随皮肤变化** |

区分：主窗没有 `WS_EX_LAYERED` / `UpdateLayeredWindow`，不存在「桌面壁纸透出」；
窗内透明只发生在 ARGB DIB 合成阶段。旧皮肤看到的花纹只可能来自这张 `wall_test.jpg`。

### 9.2 两份 HTML 的实际底色（逐值）

| 设计稿 | 选择器 | CSS | 值 | 类型 |
|---|---|---|---|---|
| 两版式_含动效 | `.A` | `--bg:#0a0c0f`；`body{background:var(--bg)}` | `#0a0c0f` | 纯色 |
| 两版式_含动效 | `.B` | `--bg:#f4f5f7` | `#f4f5f7` | 纯色 |
| 看图台_依据版 | `.win` | `background:var(--wall)`，`--wall:#0d1014` | `#0d1014` | 纯色 |
| 看图台_依据版 | `.viewer` | `--wall2:#0a0d10`（查看窗内那一块） | `#0a0d10` | 纯色 |

两份稿子都**没有** `noise` / 纹理图 / `linear-gradient` / `radial-gradient`；页面外那层
`#111418` 只是稿架，不是窗口。因此三套皮肤按值走纯色，不引入渐变、不引入图片。

### 9.3 皮肤键与实现

| 键 | 值域 | 默认 | 落点 |
|---|---|---|---|
| `sf.bg` | 0 图片 / 1 纯色 / 2 线性渐变（也接受 `image / solid / linear`） | 0（旧皮肤逐像素不变） | `glass::bg_ground` |
| `sf.bg_angle` | 0–360，CSS 角度制（180 = 向下） | 180 | `linear_ground` 的方向向量 |
| `sf.bg_from` | `0xRRGGBB`，0 = 跟 `skin.canvas` | 0 | 纯色色 / 渐变起点 |
| `sf.bg_to` | `0xRRGGBB`，0 = 地面→文字 8% | 0 | 渐变终点 |

渐变的铺法是**整块矩形逐像素**写 DIB（不做裁剪区、不做矩形分块）：四角投影定 0→1，
逐通道 sRGB 线性插值（与 CSS 默认插值一致），4×4 Bayer 抖动压色带。
`Wall` / 面板缓存的作废代号加进 `bg_signature`，换皮肤或改键不会贴旧底。

三套皮肤：浮光 `#0a0c0f`、案纸 `#f4f5f7`、看图台 `#0d1014`，全部 `sf.bg=1`。

### 9.4 探针

`cargo run --bin layout_probe --target-dir target_alt5c -- work/qc/layout_probe.png 1`
额外产出：

- `work/qc/layout_probe_bg.png`：三行，每行左 = 整窗 1280×800（100%），右 = 同一块底色区域 4×；
- `work/qc/layout_probe_bg0.png` / `_bg1.png` / `_bg2.png` 与各自 `_zoom4.png`。

实测：三套唯一色数 **1**、相邻最大通道差 **0/0**、亮度阶梯数 **1**，五处采样与 CSS 值逐位相同。

## 10 边框归皮肤 + 相接版面收边（2026-11-05）

### 10.1 独立「边框」项已删除

| 项 | 原位置 | 处理 |
|---|---|---|
| 菜单 | 顶栏「外观 → 边框」，C / D 两档（`M_FRAME`） | 菜单项、常量、处理分支全部删除 |
| 存储 | 注册表 `Software\Xsee\UI\Glass` 下的 `frame`（旧 `FRAME_PREF`） | 不再读取、不再写入；老注册表值按未知键忽略，不改观感 |
| 运行时来源 | `frame::Style::current()` + `AtomicU8 STYLE` + `enabled()` | 删除；样式只由皮肤快照决定，`style_of(sf.frame)` 是纯函数 |

边框现在只有一处来源：皮肤键 `sf.frame`。

| 皮肤键 | 值 | 含义 |
|---|---|---|
| `sf.frame` | 0 / 1 / 2 | 0 = 不画装饰边框；1 = C（上亮下暗）；2 = D（顶部柔光）。缺省 1 = 老观感 |
| `sf.edge` | `0xRRGGBB` / 0 | 板块描边色；0 = 仍用皮肤派生的边色 |
| `L.<区>.stroke` | 0 / 1 | 这块板要不要那条 1px 线；0 = 完全不画 |

### 10.2 相接 / 直角版面：每块板只画朝内一条边

`glass::pane_slab(hdc, r, pane, Sides)` 按 `Sides` 逐边画；`Sides::NONE` 等于不画。
B 组（案纸）四块板相接时：

| 位置 | 旧行为 | 新行为 |
|---|---|---|
| 顶条底缘 | 整圈 C/D + 发丝边，与左栏右边并成 2px 暗缝 | `L.top.stroke=1` 只画底边 1px（`Sides::BOTTOM`） |
| 左栏右缘 | 整圈描边 | 只画右边 1px（`Sides::RIGHT`） |
| 右栏左缘 | 整圈描边 | 只画左边 1px（`Sides::LEFT`） |
| 底坞顶缘 | 整圈描边 | 只画顶边 1px（`Sides::TOP`） |
| 浮片（A 组） | 全环 + 投影 | 不变：`L.*.float=true` 仍走 `glass::border` 全环 |

`glass::border` / `border_flat` 在 `sf.frame=0` 时不再走 C/D 烘图，只保留调用方要的那条线；
`stroke_round` 不再固定画一圈。

### 10.3 通栏与直角

- `L.top.w=4096` + `L.top.reserve=0`：顶条从窗口左边铺到右边，不再给窗钮胶囊留位。
- `L.bottom.w=4096`：底坞取 zones 的坞矩形并左对齐，实测 1280×44 @ (0,756)，通栏。
- `g.radius=0`：按钮 / 输入框 / 菜单 / 页签 / 卡片 / 滚动条滑块 / 勾选全部直角；
  `Tokens::radius(h)` 在 `radius_of()==0` 时直接返回 0（不再保底 2px）。
- 描边色统一 `sf.edge=#e3e6eb`，与底色 `#f4f5f7` 只差一档，接缝是连续实色，不成暗缝。

### 10.4 探针（`bin/skin_probe.rs`）

- `work/qc/skin_compare.png`：四列 1280×800（默认 / 浮光 / 案纸 / 看图台），列顶中文皮肤名；
- `work/qc/win_<皮肤名>.png`：每套一张整窗 1280×800；
- `work/qc/skin_joints.png` + `skin_joints.txt`：顶条↔左栏↔网格 4× 特写与逐像素 RGB。

案纸实测：四边 gap 全 0；底坞通栏；接缝序列 `ffffff ffffff e3e6eb ffffff…`
（1px 线后立刻是实色，无 2px 暗缝、无圆角过渡）。

