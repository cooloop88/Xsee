# Xsee Glass 界面统一 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 把主窗、查看器、编辑器、画布及全部弹层/菜单/输入框/滑条/滚动条/表头/抓手/覆盖层收到同一套令牌、状态机、命中表和绘制后端上，做到改一处全软件同步。

**Architecture:** 新增 `ui/` 模块（`tokens` / `palette` / `control` / `paint_gdi` / `paint_px` / `field` / `menu` / `bar` / `list` / `dialog` / `resize`），窗口只负责布局和业务数据；颜色只来自 `theme::Skin` 的基准，且**绘制与测试一律经 `ui::palette` 的角色方法取**（`surface` / `text` / `icon` / `border` / `state` / `accent`），不直接读色槽字段；几何只来自 `tokens`，状态只来自 `control`，透明度只来自 `glass`，动效进度只来自 `anim` 的过渡表。按"基线 → 令牌 → 动效 → 控件模型 → 后端 → 输入框 → 颜色与透明 → 菜单 → 栏与路径栏 → 对话框壳 → 行与格子 → 覆盖层 → 其余窗口 → 缩放收口 → 视觉收口 → 皮肤落地 → 门禁"十七段推进，每段结束可编译、可截图、可回退。**落点是 Task 16：每个统一进来的数都要有皮肤键、都要在设置页上有入口，那一步没做完就不算统一完。**

**Tech Stack:** Rust 2024、`windows` crate、GDI/AlphaBlend、现有 `theme.rs` / `glass.rs` / `frame.rs` / `anim.rs` / `iconzoom.rs`。

## 修订说明（2026-11-04）

| # | 改动 | 原因 |
| --- | --- | --- |
| 1 | 任务从 13 个重排为 **17 个**，编号就是执行顺序 | 补进来 17 类界面件后，原 11/12/13 三个号不够用；用 10.5 这种号执行 agent 会读乱 |
| 2 | 新增 `Task 10 对话框壳`、`Task 12 覆盖层与状态件`、`Task 14 边缘缩放与缩放手收口`、`Task 16 皮肤文件重定与设置页同步`，并把原 11→13、12→15、13→17 | 表头列、展开三角、栏宽分隔条、半选、第 4 套滚动条、框选、拖放高亮、进度条、占位走光、八向抓手原先没有任何任务承接；皮肤落地原先也没任务 |
| 3 | Task 2 从"新建令牌"改成**接管既存常量** | 代码里已经有 `glass::rad` / `rad_small` / `INSET` / `BAR_H` 和 `theme::REF_*` 一整批，`rad_small` 还是 13，与两档定的 12 打架 |
| 4 | Task 3 与 2026-11-04 已定的**声明式过渡表**路线接上，明确先后 | 那条路线要收的就是 `anim.rs` 和 `browse.rs` 里同一批 `xxx_t` / `step_t`；两边各改一次必然撞车 |
| 5 | Task 5 的 `resolve` 加 `variant` 参数、`PaintSpec` 定稿（无 alpha、无 layer） | 主按钮悬停不换底要靠 `variant`；spec 带 alpha 就与"透明度只走 `glass`"互斥 |
| 6 | 删掉 `SURFACE_ALPHA` 单一档那条 | 定案：**磨玻璃只剩一个效果、三个数**（注册表模糊半径 + `glass_dark` 明暗 + `glass_tint` 颜色）；`Pal` 四档作废、左栏展开那笔连续取值删掉；`veil` 收进 `glass`。见 §4.9 与 Task 7 |
| 7 | 新增 `Task 8` 里的 `ui/paint_px.rs`，画布弹层列为透明度例外 | 画布走 `UpdateLayeredWindow`、不经 `BeginPaint`，取不到屏幕底，真磨砂在这扇窗上无处落笔 |
| 8 | 所有源码引用从行号改成**函数名** | 原计划里 `paint_bmenu` 标 7490（实际 23902）、编辑窗 `paint_pop` 标 2900（实际 1878）、`view_glass` 的状态栏标 `1963`（那是个 `dead_code` 函数）；行号已经会骗人 |
| 9 | 编译口径改成 `cargo build --release --bin xsee_glass --bin view_glass` | 产品入口只有这两个，`xedit_glass` 不存在；裸 `cargo build --release` 会把 23 个 `[[bin]]` 全编一遍 |
| 10 | 门禁扫描清单写死 7 个文件、禁止通配 | 仓库里有 `bin/browse.rs.bak-1435`、`bin/browse.rs.bak-r2`、`work/qc/browse.rs.bak-glass01`，通配扫会把旧备份的违规也算进来 |
| 11 | 新增 `ui/palette.rs`：角色枚举 + 实现在 `Skin` 上的 `SkinRoles`，**绘制与测试唯一的取色入口** | 老槽位要在中途退场。若 `resolve` 和测试直接写 `skin.hov` / `skin.ink_off`，退槽那一步就得连窗口代码带测试全改一遍——最容易漏的正是这里；断言认角色，Task 7 只换方法右侧 |
| 12 | `State` 定成五个字段，**没有 `danger`**；`Variant` 里 `Danger` 删掉 | 定案：三支红全撤，删除与关闭走别处已在用的悬停档 |
| 13 | Task 16 改为"老 `.skin` 整套作废重定、**不做兼容读取、24 套皮肤不管**"；Review Focus 与验收里"24 套皮肤逐套截图"删掉 | 他点名原稿还留着"老的皮肤不改一行"，要按新要求来：不用做皮肤兼容，那 24 套是这个改造要吃掉的包袱 |
| 14 | 分段图标 `REF_VS_ICON = 15` **并进 16 档**；`theme::UI_INK` 那支写死的 `0xbcc5cf` 与七支分栏笔色**在 Task 7 就删符号** | 减肥优先、不留例外档。原计划一处写"原样保留为记档例外"、一处写"这一步不动它，等拍板"，两条都被定案推翻 |
| 15 | `GlassAlpha` 四档枚举作废（Task 10 的标题条底不再传浓度档）；动效时长同时是皮肤键 `motion` | 与"磨玻璃只有一个效果""令牌全进 `.skin`"两条定案对齐；原稿"这一版不进 `.skin`"作废 |


**Spec:** `docs/superpowers/specs/2026-11-03-ui-unification-design.md`；统计口径见 `docs/superpowers/specs/2026-11-03-ui-inventory-report.md`。

## 实施状态（2026-11-04 这一轮真改了源码）

> 给人看的进度与卡点在 `docs/superpowers/plans/2026-11-04-ui-实施进度报告.md`；
> 这一节只按任务号记"落到哪一步"，数字以 `python work/qc/ui_gate.py --report` 为准。

编译：`cargo build --release --bin xsee_glass --bin view_glass` 通过；`cargo test --lib` **76 项全过**
（地基 41 + `ui::resize` 5 + `ui::list` 13 + `ui::bar` 4 + `ui::dialog` 5 + `ui::field` 3 + `ui::tokens` 5，与前表口径有重叠项）。
主窗截图 `work/qc/shots/glass_main_0.png`（2560×1386，PrintWindow 拍，不抢鼠标），
局部放大在 `work/qc/shots/crop_*.png`：左栏图标、右上角三枚窗钮、路径栏那排、底坞、选中的文件夹卡。
画面里没有黑块、没有裁字、没有出界；关闭钮那枚的红已经没了，选中卡与滑块走主题色。

**已经落地（对着任务号看）**

| 任务 | 落地的东西 | 验证 |
| --- | --- | --- |
| Task 2 | `glass::rad` / `rad_small` / `inset` / `bar_h` / `INSET` / `BAR_H` 与 `theme::REF_BC_PX`…`REF_ITEM_RAD` **七个符号全部从代码里消失**，五扇窗 + `refwin` + `line` 约 90 处调用点改问 `Tokens::new(k).radius_of / space / size / icon / bar_h / seg_slot`；档位值由 `Radius/Space/Size/IconSize::logic()` 一处给出，`SPACE_LOGIC` 等三张表反过来由档位算出 | `ui::tokens` 5 项测试 + 门禁 `glass::rad(` / `REF_` 两条命中 0 |
| Task 3 | 五档时长并成 `anim::MOTION` + `MotionRole` | 已在前一轮 |
| Task 4/5 | `ui::control`（22 类角色 / 状态机 / 命中表）与 `ui::paint_gdi`（`resolve` / `paint` / `text` / `measure` / **新增 `measure_wrap`**） | 15 项测试 |
| Task 7 | 三支红、`0xe5f7b0`、`0xc8f050` 退场；`glass::pal()` 真读皮肤；**164 行"直接读退场色槽"改问角色方法**（`ink_dim`→`text(Secondary)`、`ink_off`→`text(Disabled)`、`hov`/`prs`/`sel`/`focus`→`state(*)`、`acc_ink`→`accent(OnAccent)`），这七支的角色方法体里就是 `return self.<槽>`，换写法不换值 | 主窗截图逐块看过 |
| Task 11（起头） | 新建 `ui/list.rs`：`thumb_rect`（滑块多长、顶边在哪儿，全软件只这一处——树与缩略图区那两份算式删掉）与 `draw_scrollbar`（夹圆头 + 铺色 + 还原裁剪，列表那枚和转换页那枚共用一支笔）。**树 / 整理面板那四处滑块没并**：它们现在是方的、还按四套版式各挑一档笔色，并过来就是改观感，等他看图定 | `ui::list` 3 项测试（到底不溢出、下限 24、位置等比） |
| Task 7（掺色一支） | `Pal` 多带一个 `mix_with` 字段与 `Pal::tint(base, step)`：**"比这块底亮一档"只走这里**，掺哪一支由皮肤定。窗口里 27 处 `mix(底, 0xffffff, x)` 全部换成 `…tint(底, x)`（底坞分隔线、顶条那一排、勾选框、悬停底、编辑窗底坞线、画布弹层底、查看器底坞）。当前皮肤是深底，`mix_with` 就是白，所以**取值一模一样、画面不动**；换浅底皮肤时它们会自动改成往黑掺 | 门禁"第二支掺色基准"34 → 6 |
| Task 14 | 新建 `ui/resize.rs`：`Edge` / `band` / `edge_hit` / `grip_cursor` / `hit_result` / `window_edge` / `scale_from` / `anchor`。画布 `refwin` 与悬浮图 `floatwin` 各自那份 `enum Grip`、`grip_cursor` 表、倍率表、锚点表**删掉**，改走这一处；主窗与编辑窗的 `WM_NCHITTEST` 八向 `HT*` 表改走 `window_edge`；`refwin::State.edge` 字段与 `floatwin::EDGE` 常量随调用点退场 | `ui::resize` 5 项测试（角优先、缩放带跟 DPI、窄块不给边、锚点、角取两向幅度大者） |
| Task 1/17 | `work/qc/ui_gate.py` 建好：十条规则 + 三支红 + 第二支掺色基准 + `danger`；`--report` 只列清单，默认阻断；放行只能在行尾写 `// 门禁放行：理由`，没有整文件豁免；注释行不参与扫描 | 已清零（2026-11-04 中午，`--report` 0 命中） |
| Task 4/5（悬停定案） | `resolve` 里可点整块面（Button / MenuRow / ToolbarItem / DockItem / Tab / IconButton）改成**三段**：常态深色底 → 悬停 `accent.deep` → 按下 `accent`；新增 `Skin::ink_on(bg)` 按底色亮度选字色。列表行 / 表头 / 输入框 / 勾选仍走"掺一档"，不铺整块主题色 | `paint_gdi` 4 项新测试（含 `ink_flips_with_the_face_so_text_stays_legible`） |
| Task 7（透明度收口） | `glass::fill_round(hdc, r, rad_top, rad_bot, c, alpha)`：3×3 子采样覆盖率位图，一支兼做实心与半透明圆角填充。`browse.rs` 的 `fill_aa` / `veil_aa` / `fill_aa_ex`（约 110 行）与 `editor.rs::veil`（36 行）删除；3 处"搬像素"的 `AlphaBlend` 逐行写放行理由 | 门禁 `veil` 5 + `AlphaBlend` 4 全部清零 |
| Task 11（六类件） | `ui/list.rs` 补齐 `draw_row` / `draw_header`（▲▼ + 列命中）/ `draw_expander`（独立命中、20px 外扩）/ `draw_splitter`（画 1px、命中 8px）/ `draw_checkbox3`（半选与勾同色）/ `check_mark` / `pin`；纯几何另立 `row_content_left` / `expander_box` / `expander_hit` / `splitter_hit` / `check_box` | `ui::list` 13 项测试（含"零面积分隔条不许变成可命中"） |
| Task 12（模块侧） | `overlay_rect` / `progress` / `progress_frac` / `band_t` / `pending_band` / `section_title`：**覆盖层与进度条不进 `Ui::add`**；`band_t` 在 `motion = 0` 时恒 0，占位带静止不闪 | `ui::list` 里 3 项（含 `pending_band_freezes_when_motion_is_zero`） |
| Task 9（模块侧） | `ui/bar.rs`：`Item` / `state_for` / `draw_items` / `bubble_rect`。当前项只提亮不铺底、禁用不响应悬停、悬停放大只作用图标本体、气泡不登记命中 | `ui::bar` 4 项（含 `current_item_is_not_filled_like_selected`） |
| Task 10（模块侧） | `ui/dialog.rs`：`titlebar_h` / `close_rect` / `draw_titlebar_reg` / `btn_rects` / `draw_frame` / `draw_titlebar` / `draw_close` / `draw_btn_row`。标题条与 ✕ 的命中分层、按钮排固定 30 高、关闭不铺红 | `ui::dialog` 5 项（含 `titlebar_is_dragable_and_close_is_its_own_hit`、`close_is_not_red`） |
| Task 9（死码） | `browse.rs` 的 `paint_rail_old()`（79 行）删除；`spv` / `sph` 两条零面积分隔条留在原地，待与 `draw_splitter` 接线同批删（否则 drag 0/1 两支变死码） | `cargo build` 无引用告警 |

**没做完的，按大小排**

1. **Task 8~13 的窗口侧迁移没做**——组合控件模块已经齐了（`tokens` / `palette` / `control` / `paint_gdi` / `field` / `list` / `bar` / `dialog` / `resize`），缺 `menu` 与 `paint_px` 两块；更关键的是**没有一扇窗建过 `Ui` 表**（`Ui::new()` 零命中），绘制点还没接到 `resolve` / `paint`。主窗 2.76 万行是最大的一块，本轮没动它的绘制结构。
2. **门禁已清零（2026-11-04 中午）**：最后 29 处全部落位——14 处"悬停就变纯白"换成 `Skin::ink_hot()`；选中态按他看着转换页的拍板统一成"主题色本体 + OnAccent 字"（转换页分段、右栏头页签、整理面板选中行、半选勾、已选角标）；详情栏/转换页 7 支具体档映射到最近角色（正文/次文/禁用/列表地面/发丝边，色差 ≤10/255）；剩下 2 行真·画法用色（图标高光、徽标描边影）逐行放行；读退场槽那 1 处改走 `Skin::select_with_accent()`。`veil` / `veil_aa` 5 处与 `AlphaBlend` 4 处**已清零**（`glass::fill_round` + 逐行放行理由）；原生 `EDIT` 6 处**已清零**（`ui::field` 接管）。**掺色基准已经清零**：`Pal::tint` 立成唯一入口后 27 处 `mix(底, 0xffffff, x)` 全部改走它，剩下 4 处（落地影的黑、离屏清底、全屏看图黑底、水印默认色）按 `// 门禁放行：理由` 逐行放行。
   后 49 处退场槽（`sel_ink` / `acc_soft` / `mark` / `flash`）本轮也换了：内置皮肤实测 `sel_ink` 与 `acc_ink` 同值、`mark` 与 `ink_dim` 同值、`acc_soft`/`flash` 与 `accent.deep` 色差 ≤ 10/255，看不出来。
3. **Task 11 的模块侧做完了，迁移没做**：`ui/list.rs` 已有行 / 表头 / 展开三角 / 分隔条 / 三态勾选 / 滚动条六类件；`tree_sb` / `grid_sb` / `conv_sb` 三套滚动条**还没改调** `draw_scrollbar`，树和整理面板那四处滑块**没并**（方头 + 四套版式各挑笔色，并过来就改观感）。计划里写的"以图搜图结果那条迷你滚动条"在代码里**找不到**——只有三套（`conv_sb` 直接复用 `grid_sb`），这条按实际情况记下来。
4. **Task 15 的观感验收没跑**：悬停/按下七类控件七张图、125% 与 150% 各拖一次五扇窗的四边四角——这些要真点真拖，本轮只做了静态截图。分段钮 15→16 与 22×20→24×24 在截图里已生效，等他看图点头。
5. **Task 16 皮肤键表 / 设置页**按他这句取消在本轮做："不用做皮肤，24 套皮肤不管"。
6. 查看窗 / 编辑窗 / 画布 / 悬浮图本轮没拍图（`work/qc/shoot_glass.py` 只起主窗）。

## Global Constraints

- 本仓库**不是 git 仓库**，无法 `commit`。每个任务以"编译 + 探针 + 截图"作为检查点；任务最后一步统一写"检查点"，不写 `git commit`。
- **源码引用一律写函数名，不写行号。** 本计划原稿的行号已经错过：`paint_bmenu` 标 7490 实际在 23902，编辑窗 `paint_pop` 标 2900 实际在 1878，查看器标的 1963 是个 `#[allow(dead_code)]` 的废弃函数。
- **扫描与统计只许用显式文件清单**：`bin/browse.rs`、`viewer.rs`、`editor.rs`、`refwin.rs`、`line.rs`、`floatwin.rs`、`shot.rs` 七个。仓库里另有 `bin/browse.rs.bak-1435`、`bin/browse.rs.bak-r2`、`work/qc/browse.rs.bak-glass01` 三份旧备份带同样的函数名，通配扫目录会把它们一起算进来。
- **死代码不许顺手改**：`viewer.rs` 的 `paint_status()`（状态条已按他要求撤掉，张数与尺寸进窗口标题）、`browse.rs` 里恒赋零面积的左栏 `spv` 与树–预览 `sph` 两条分隔条（按 Task 11 删除）。`browse.rs` 的 `paint_rail_old()` 已在 2026-11-04 第二轮删除（79 行、全仓无调用）。
- 全软件**只有两种圆角**：`Frame = 20`、`Element = 12`；小控件按 `min(半径, 高 / 2)` 钳制（§3.3）。**`Tokens` 是接管既存常量，不是再起一处**：`glass::rad()`(20)、`glass::rad_small()`(**13**)、`theme::REF_ITEM_RAD`(12) 三个出处必须收敛成一个，落地后这三个符号从代码里消失。
- 所有输入框 / 目录框 / 数字框：高 **28**、1px 框、圆角 `Element`、半透明底、原地改名（§4.8）。
- 所有对话框按钮高 **30**（§3.4）。
- **颜色只从基准派生**（定案 2026-11-04）：皮肤只写 `base`（界面底）、`accent`（主题色）、`mix_with`（**唯一一支**掺色基准），其余深浅一律"本色往 `mix_with` 掺第几档"。不许出现第二支掺色基准，绘制代码里不许出现任何 `0x......`（现状基数：写死十六进制 89 处、其中纯白 47 处纯黑 8 处）。
- **与主题色相关的只有两支**：`accent` 与它加深一档 `accent.deep`，交互在这两档之间流转。**不许有"比主题色更亮"的第三支**——`sel`（与 `accent` 实测同值）、`focus`（内置皮肤里也与 `accent` 同值）、`acc_soft`、`acc_ink`、`mark`（已等于 `ink_dim`）、`flash` 这些各占一支的做法全部退掉，改由基准派生；`theme::UI_INK` 那支写死的 `0xbcc5cf` 连同七支分栏笔色一起收进中性档、符号删；分段图标 `REF_VS_ICON = 15` 并进 16 档。
- **没有红色**：主窗关闭、主窗删除、编辑窗关闭那三处一模一样的"往面板色里掺红"，加面板头两枚 ✕ 用的另一支红，**五处全撤**，删除与关闭并入别处已在用的悬停档，只靠图标和位置区分。
- 按下必须有反馈：走阶梯里"按下"那一档 + 下沉 1px + 图标缩 0.97（§3.8）。
- 动效只有一个时长常量 `anim::MOTION = 0.2`，`0` = 关闭（§5.1）；**能加哪些动效按文末附 A 的分级判**，动画进度归 `anim` 的声明式过渡表，`ui::control` 不另存一份 `t`。
- **磨玻璃只有一个效果、一个接口**：模糊半径读注册表（`Software\Xsee\UI\Glass\blur`），明暗与颜色是两个皮肤键（`glass_dark` / `glass_tint`）。`Pal` 里那四档浓淡作废，左栏展开时两档间连续取值那笔**删掉**（他确认从来没有要求过）；`browse.rs` 的 `veil()` / `veil_aa()` 收进 `glass`；`glass::pal()` 现在忽略入参，必须改成真读皮肤。画布弹层是能力缺口（分层窗取不到屏幕底），用同参数的不透明近似，不算第二套透明。
- **令牌进 `.skin`**（推翻原决策 10）：圆角、间距、控件高、图标档、动效时长、磨砂明暗与颜色、掺色基准与阶梯都要有皮肤键；现在 `.skin` 那套内容全是老版，**整套作废重定，不做兼容、不给 24 套皮肤补默认值**。皮肤设置页的配色与字体两块同步改（Task 16）。
- 所有"统一"项只能调 `ui::*` / `glass::*`；窗口里不许再出现 `CreateWindowExW("EDIT")`、`AlphaBlend`、裸 alpha、`DUR_*`、颜色十六进制，也不许再自写边缘缩放命中（`WM_NCHITTEST` 里自己判边角）和 `grip_at()` 副本——那些走 `ui::resize`（§4.8 / §4.9 / Task 14）。
- **验收编译口径**：产品入口只有 `xsee_glass`（`bin/browse.rs`，编辑窗是它内部 `editor::open_with()` 开的）和 `view_glass` 两个；`xedit_glass` 不存在。统一用 `cargo build --release --bin xsee_glass --bin view_glass` + `cargo test --lib`。**下面各任务里写的裸 `cargo build --release` 都按这条口径执行**，不再逐处重复，图快会白等一轮全量编译（`Cargo.toml` 里有 23 个 `[[bin]]`）。
- **性能硬预算**（每一项改动都不许突破，基线见 Task 1）：
  - 缩略图滚动单帧 **≤ 16.7 ms**（基线 15.8 ms，距 60fps 只剩 0.9 ms）
  - 冷启动到界面画完 **≤ 400 ms**（基线 0.1–0.4 s）
  - 进程内存峰值 **≤ 150 MB**（基线 118 MB）
  - 对话框整窗重绘 **≤ 16 ms**
- **滚动路径禁令**：不许内存分配、不许调 GDI+、不许做模糊、不许逐像素读写；`Ui` 控件表必须复用。
- **不换渲染后端**：本计划全程用现有 GDI。GDI+ / Direct2D / 换框架都不在范围内，后置条件见文末附录。
- 目标 DPI：125%（`k = 1.25`）为截图基准；另跑 100% 和 150% 各一组。
- 截图统一用 `target\release\winshot.exe <pid> <out.png>`；对比用 `work\qc\pngcmp.py`，期望差异像素为 0（视觉收口阶段除外）。

## Review Focus

1. **高 DPI 下的输入框内缩与圆角**：125% / 150% / 200% 时 1px 框、28 高、光标是否被裁；期望字不贴边、光标完整可见。
2. **多显示器与全屏切换时的玻璃**：把窗口拖到第二块屏、进出全屏、切 DPI；期望模糊层和圆角不出现黑边、不错位。
3. **键盘导航**：`Alt` 菜单、`Tab` 焦点、方向键切页签、`Esc` 关弹层；期望焦点环可见且只在键盘操作时出现。
4. **大目录滚动**：10,000 个文件下单帧耗时；期望不高于基线 +1ms，滚动时悬停高亮不闪、不残影。
5. **皮肤切换与键表**：切到**按新键表写的一份皮肤**（老的 24 套作废，不参与验收）；期望没有旧色残留、没有哪块面还在读退掉的槽，主题色深一档跟着 `accent` 走，玻璃底色不跳。缺键回代码默认、越界值被 `Skin::checked()` 拦住、读到老键只忽略并提示不换算。
6. **抓手与边缘缩放**：画布图块八向手、悬浮图八向手、五扇窗的拖边改大小；期望手感不回退，且 125% / 150% 下边缘命中区不缩水到拖不动。
7. **覆盖层与占位**：框选橡皮筋、拖放落点高亮、整窗提示纱、缩略图未就绪走光；期望覆盖层不被 `Ui::hit()` 当成可点件，走光带在 `MOTION = 0`（关掉动效）时静止而不闪。

---

### Task 1: 基线采集与门禁骨架

**Files:**
- Create: `work/qc/ui_gate.py`
- Create: `docs/superpowers/plans/notes/2026-11-03-ui-baseline.md`
- Modify: `bin/tokens_probe.rs`（现打印 `theme::REF_*`，Task 2 之后要改读 `Tokens`）
- Create: `work/qc/_check_tokens.py` —— **这个脚本仓库里根本没有**（原起草的注释声称它拿 `sa_ref.html` 逐项对拍，本轮逐目录核过，`work/qc` 没有任何 token 文件、仓库里也没有 `sa_ref.html`）。所以要守稿值必须**新建**，不是"跟着换轨"。

**Interfaces:**
- Produces: `ui_gate.py` 退出码 0 = 通过；基线笔记里的截图路径和耗时数字供后续任务对比。

- [ ] **Step 1: 采集基线截图**

用 `work/qc/theme_shots.py` 和 `work/qc/shot_windows.py` 的现有流程，分别拍：

- 主窗：静止、图标悬停、按下、左栏收起与摊开（**记下这块玻璃由 62% 连续变到 92% 这件事**，四档纱浓的观感基线就在这）、菜单打开、对话框、文件夹树、缩略图格
- 主窗本轮补进来的件：详细资料列头条（悬停那根竖线 + 排序箭头）、树展开三角、半选勾选、格右上角多选勾、转换页页脚进度条与停止钮、缩略图未就绪的走光带、框选拉出的矩形、拖放落到树/格子/整表三种高亮、整窗提示纱
- 查看器：底坞、导航箭头、**窗口标题里的张数与尺寸**（自绘状态条 `paint_status` 是废弃函数，别去拍它）
- 编辑器：底坞、菜单、8 个参数页、裁剪拖框时的四周压暗与三等分线
- 画布：标题条、右键菜单、说明卡、一张图的八向边缘（悬停换双向箭头那一档）
- 悬浮图：关闭钮、八条边缘抓手
- 五扇窗各自的拖边改大小位置（`ui_gate.py` 记不住，手工拍命中前后的坐标）

存到 `work/qc/ui_baseline/`。把每张图的路径、尺寸、DPI 记进基线笔记。

- [ ] **Step 2: 记录基线耗时与预算表**

运行一次大目录（10,000 文件）滚动，用现有 `bin/bench.rs` 或 `work/qc/stall_diag.py`，把四项实测写进基线笔记，并在旁边列出硬预算：

| 指标 | 基线 | 硬预算 |
| --- | --- | --- |
| 缩略图滚动单帧 | 15.8 ms | ≤ 16.7 ms |
| 冷启动到画完 | 119–387 ms | ≤ 400 ms |
| 内存峰值 | 118 MB | ≤ 150 MB |
| 对话框整窗重绘 | 待测 | ≤ 16 ms |

后续每个任务收尾都复测这四项，超预算即回退该任务，不许“先合进去再优化”。

- [ ] **Step 3: 写门禁脚本骨架**

`work/qc/ui_gate.py` 扫描 `bin/browse.rs`、`editor.rs`、`viewer.rs`、`refwin.rs`、`line.rs`、`floatwin.rs`、`shot.rs`，命中以下模式即退出码 1 并打印行号：

```python
TARGETS = [                      # 显式清单，禁止通配：仓库里有 *.bak-1435 / *.bak-r2 / *.bak-glass01 三份旧备份
    "bin/browse.rs", "viewer.rs", "editor.rs", "refwin.rs",
    "line.rs", "floatwin.rs", "shot.rs",
]

FORBIDDEN = [
    r'0x[0-9a-fA-F]{6}',                    # 写死颜色（当前基数 89 处：主窗 75 / 编辑窗 6 / 画布 3 / 查看器 5）
    r'\bAlphaBlend\s*\(',                   # 绕过 glass 自己合成
    r'CreateWindowExW\([\s\S]{0,400}?EDIT', # 绕过 ui::field（跨行匹配）
    r'\bDUR_[A-Z_]+\b',                     # 旧动效常量
    r'\bveil(?:_aa)?\s*\(',                 # 窗口自定义透明浓度
    r'glass::rad(?:_small)?\s*\(',          # 旧圆角出处，必须改走 Tokens::radius
    r'\bREF_[A-Z_]+\b',                     # theme.rs 那批稿值，Task 2 接管后窗口侧不许再引
    r'\bHT(TOP|BOTTOM|LEFT|RIGHT)[A-Z]*\b', # 自己报边角，改走 ui::resize
    r'\bfn grip_at\b',                      # 八向抓手副本，改走 ui::resize
    r'skin\s*\.\s*(hov|prs|sel|sel_ink|focus|acc_ink|acc_soft|mark|flash|ink_off|ink_dim|bar_ink)\b',
                                             # 绕过 ui::palette 直接读退场槽；取色只能问角色方法
]
```

`SURFACE_ALPHA` 那条从清单里去掉：磨玻璃不再有"某个透明度常量"这一支，`Pal` 四档作废，窗口侧要拦的是**裸 alpha 数字**本身（见 Global Constraints 与 Task 7）。

同时提供 `--measure` 模式：从 `tokens_probe` 之外的静态值里列出对话框按钮高度和输入框高度，供 Task 15 对表。

第一轮把已存在的违规全部打印出来（只报告，不阻断），作为收口清单。

- [ ] **Step 4: 运行门禁，确认能列出违规**

Run: `python work/qc/ui_gate.py --report`
Expected: 打印四个窗口的违规行号，退出码 0（`--report` 模式只报告）。

Run: `python work/qc/ui_gate.py --measure`
Expected: 打印当前对话框按钮高度（26）和输入框高度（26/28 混用）的清单。

- [ ] **Step 5: 检查点**

Run: `cargo build --release`
Expected: 编译通过，无新增警告。

---

### Task 2: 令牌模块

**Files:**
- Create: `ui/mod.rs`
- Create: `ui/tokens.rs`
- Modify: `lib.rs`（在 `pub mod theme;` 附近加 `pub mod ui;`）
- Modify: `glass.rs` 的 `rad()` / `rad_small()` / `INSET`，`theme.rs` 的 `REF_ITEM_H` / `REF_ITEM_RAD` / `REF_DOCK_ICON` / `REF_VS_SLOT_W` / `REF_VS_SLOT_H` / `REF_VS_ICON` / `REF_BC_PX`
- Modify: `bin/tokens_probe.rs`（改读 `Tokens`，不再读 `theme::REF_*`）；`work/qc/_check_tokens.py` 那条对拍链路**在仓库里不存在**，要稿值对拍得先新建（见 Task 1）

**Interfaces:**
- Consumes: 无
- Produces:
  - `ui::tokens::{Tokens, Radius, Space, Size, IconSize}`
  - `Tokens::new(k: f64) -> Tokens`
  - `Tokens::px(&self, v: f64) -> i32`
  - `Tokens::radius(&self, r: Radius, h: i32) -> i32`
  - `Tokens::space(&self, s: Space) -> i32`
  - `Tokens::size(&self, s: Size) -> i32`
  - `Tokens::icon(&self, i: IconSize) -> i32`
  - 常量 `DLG_BTN_H: i32 = 30`、`FIELD_H: i32 = 28`、`BAR_H: i32 = 56`（顶条/底坞同高，来自 `glass::BAR_H`，**不属于 `Size` 档**）
  - 常量 `SEG_ICON: IconSize = IconSize::Sm`：视图分段图标按定案**并进 16 档**。原 `theme::REF_VS_ICON = 15` 那对"钮宽 22、图标 15"是早期拍板值，本轮按"减肥优先、不留例外档"改掉（设计稿 §10.2 第 20 项）；分段钮外形也不再钉 `22 × 20`，由 `icon(Sm) + space(Xs) × 2` 推出 = 24 × 24。**这是观感变化**，Task 15 单独拍这四枚钮给他看，不许因为"会变 1 像素"就把它退回例外档

**接管而非并存**：这一步的产物不是"多一个 `Tokens`"，而是把上面那些既存符号改名搬进来。`glass::rad_small()` 现值 **13**，两档定的是 12——2026-11-02 他已把底坞那档 42/13 并到左栏的 38/12（见 `theme.rs` 里 `REF_ITEM_H` 的注释），所以 13→12 是执行既有拍板，不是新决定。收编完之后 `glass::rad`、`glass::rad_small`、`REF_ITEM_H`、`REF_ITEM_RAD`、`REF_DOCK_ICON` 这些名字必须从代码里消失，`ui_gate.py` 里那两条 `glass::rad` / `REF_` 规则才能退绿。

- [ ] **Step 1: 写失败测试**

在 `ui/tokens.rs` 末尾：

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radius_has_only_two_tiers() {
        let t = Tokens::new(1.0);
        assert_eq!(t.radius(Radius::Frame, 40), 20);
        assert_eq!(t.radius(Radius::Element, 24), 12);
    }

    #[test]
    fn radius_clamps_to_half_height() {
        let t = Tokens::new(1.0);
        assert_eq!(t.radius(Radius::Element, 13), 6);
        assert_eq!(t.radius(Radius::Frame, 30), 15);
    }

    #[test]
    fn spacing_and_sizes_match_spec() {
        let t = Tokens::new(1.0);
        assert_eq!(t.space(Space::Sm), 8);
        assert_eq!(t.space(Space::Xxxl), 32);
        assert_eq!(t.size(Size::Xl), 44);
        assert_eq!(t.icon(IconSize::Md), 19);
        assert_eq!(DLG_BTN_H, 30);
        assert_eq!(FIELD_H, 28);
    }

    #[test]
    fn inherits_existing_single_sources() {
        let t = Tokens::new(1.0);
        assert_eq!(BAR_H, 56);                          // 原 glass::BAR_H
        assert_eq!(t.space(Space::Md), 12);             // 原 glass::INSET
        assert_eq!(t.size(Size::Lg), 38);               // 原 theme::REF_ITEM_H
        assert_eq!(t.radius(Radius::Element, 38), 12);  // 原 glass::rad_small = 13，收到 12
        assert_eq!(t.icon(IconSize::Md), 19);           // 原 theme::REF_DOCK_ICON
        assert_eq!(t.icon(SEG_ICON), 16);                // 原 theme::REF_VS_ICON = 15，按定案并进 16 档
        assert_eq!(t.icon(SEG_ICON) + 2 * t.space(Space::Xs), 24);  // 分段钮外形由档位推出，不再钉 22×20
    }

    #[test]
    fn px_scales_by_dpi() {
        assert_eq!(Tokens::new(1.25).px(8.0), 10);
    }
}
```

- [ ] **Step 2: 运行测试，确认失败**

Run: `cargo test --lib ui::tokens`
Expected: FAIL，`unresolved import ui::tokens`。

- [ ] **Step 3: 实现令牌**

`ui/mod.rs`：

```rust
pub mod tokens;
```

`lib.rs` 在 `pub mod theme;` 附近加 `pub mod ui;`。

`ui/tokens.rs`：

```rust
//! 全软件几何唯一出处：两档圆角、七档间距、五档控件高、四档图标、一支栏高。
//! 这里的数字是**缺键时的默认值**；定案后每一档都有皮肤键（§3.9），
//! Task 16 起 `Tokens` 从 `Skin` 读覆盖值，签名不变。窗口里不再写 8.0 * k / 12.0 * k。

pub const FRAME: i32 = 20;
pub const ELEMENT: i32 = 12;
pub const DLG_BTN_H: i32 = 30;
pub const FIELD_H: i32 = 28;
/// 顶条 / 底坞同高。接管 `glass::BAR_H`，不进 `Size` 档——它是栏高不是控件高。
pub const BAR_H: i32 = 56;
/// 视图分段图标。原 `theme::REF_VS_ICON = 15` 按定案并进 16 档，分段钮外形
/// 由 `icon(Sm) + space(Xs) * 2` 推出（24×24），不再钉 22×20 那对死数。
pub const SEG_ICON: IconSize = IconSize::Sm;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Radius { Frame, Element }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Space { Xs, Sm, Md, Lg, Xl, Xxl, Xxxl }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Size { Xs, Sm, Md, Lg, Xl }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconSize { Xs, Sm, Md, Lg }

#[derive(Clone, Copy, Debug)]
pub struct Tokens { pub k: f64 }

impl Tokens {
    pub fn new(k: f64) -> Self { Self { k } }
    pub fn px(&self, v: f64) -> i32 { (v * self.k).round() as i32 }

    /// 全软件只有两档；小控件按半高钳制，避免 13px 勾选框被 12 圆角吃掉。
    pub fn radius(&self, r: Radius, h: i32) -> i32 {
        let base = match r { Radius::Frame => FRAME, Radius::Element => ELEMENT };
        (base as f64 * self.k).round().min((h / 2).max(0) as f64) as i32
    }

    pub fn space(&self, s: Space) -> i32 {
        let v = match s {
            Space::Xs => 4.0, Space::Sm => 8.0, Space::Md => 12.0,
            Space::Lg => 16.0, Space::Xl => 20.0, Space::Xxl => 24.0,
            Space::Xxxl => 32.0,
        };
        self.px(v)
    }

    pub fn size(&self, s: Size) -> i32 {
        let v = match s {
            Size::Xs => 26.0, Size::Sm => 28.0, Size::Md => 32.0,
            Size::Lg => 38.0, Size::Xl => 44.0,
        };
        self.px(v)
    }

    pub fn icon(&self, i: IconSize) -> i32 {
        let v = match i {
            IconSize::Xs => 14.0, IconSize::Sm => 16.0,
            IconSize::Md => 19.0, IconSize::Lg => 22.0,
        };
        self.px(v)
    }
}
```

`Tokens` **只管几何，不管颜色**：掺色基准 `mix_with`、阶梯 `tint_t1`…`tint_t5`、磨砂 `glass_dark` / `glass_tint`、动效 `motion` 都是皮肤键，由 `ui::palette` 与 `glass` / `anim` 各自读，不在 `Tokens` 上再存一份——否则同一语义两个出处，正是这次要消灭的东西。

- [ ] **Step 4: 运行测试，确认通过**

Run: `cargo test --lib ui::tokens`
Expected: 4 passed。

- [ ] **Step 5: 检查点**

Run: `cargo build --release`
Expected: 通过。旧绘制尚未改，截图与基线逐像素一致（`pngcmp.py` 差异 0）。

---

### Task 3: 动效收敛为单常量

**Files:**
- Modify: `anim.rs`（`DUR_EXPAND` / `DUR_APPEAR` / `DUR_INPUT` / `DUR_HOVER` / `DUR_FLIP` 五个常量与 `step_t`）
- Modify: `bin/browse.rs`（`App` 里那批 `rail_t` / `insp_t` / `rail_em_t` / `card_t` / `card_off_t` / `pill_t` / `page_t` / `pop_t` / `sarc_t` / `flip_t` 字段及其推进处）
- Modify: `editor.rs`（`bar_t` / `rail_t` / `rail_em_t`）
- Modify: `viewer.rs`（`bar_t` / `nav_t` / `chrome_t` / `enter_t` / `leave_t` / `full_t`）
- Modify: `iconzoom.rs`（悬停弹簧时长）

**Interfaces:**
- Produces: `anim::MOTION: f64 = 0.2`；删除 `DUR_HOVER` / `DUR_INPUT` / `DUR_APPEAR` / `DUR_EXPAND` / `DUR_FLIP`。
- Produces: `anim::MotionRole`（`Hover | Input | Appear | Expand | Flip`）与 `MotionRole::duration() -> f64`、`MotionRole::ease() -> fn(f64) -> f64`。

**与动效改造方案的分工（先定再动手）**：本方案（附 A）与另一份"声明式过渡表"路线改的是**同一堆字段**——`App` 里那些 `xxx_t` 加 `step_t` 推进加绘制处 `ease_*`。两边各改一次必然撞车，所以规矩定死：

1. 本任务只做**时长并档**（五档 → 一个 `MOTION`）和角色到曲线的映射，字段布局不动。
2. 过渡表落地时接管这些 `xxx_t` 字段，把"每帧推进"从各窗口搬到表里；本任务不给这些字段改名，避免它落地时二次改。
3. 做完本任务就停，等过渡表那边先落；两边不在同一轮里改 `browse.rs` 的动效推进处。
4. 能动效化与否按附 A.1 的面积分级判；错峰浮入这类整屏同时动的，先限"同时在动的张数"再谈（单张卡本体一帧就 12.6~14.4 ms）。

- [ ] **Step 1: 写失败测试**

在 `anim.rs` 末尾：

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_role_uses_one_duration() {
        for r in [MotionRole::Hover, MotionRole::Input, MotionRole::Appear,
                  MotionRole::Expand, MotionRole::Flip] {
            assert_eq!(r.duration(), MOTION);
        }
        assert_eq!(MOTION, 0.2);
    }

    #[test]
    fn step_t_reaches_target() {
        let mut t = 0.0;
        for _ in 0..100 { t = step_t(t, true, 0.016, MOTION); }
        assert_eq!(t, 1.0);
    }
}
```

- [ ] **Step 2: 运行测试，确认失败**

Run: `cargo test --lib anim`
Expected: FAIL，找不到 `MotionRole` / `MOTION`。

- [ ] **Step 3: 实现单常量与角色**

`anim.rs` 顶部替换五档常量为：

```rust
/// 全界面唯一时长。0 = 关闭动效。
pub const MOTION: f64 = 0.2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MotionRole { Hover, Input, Appear, Expand, Flip }

impl MotionRole {
    pub fn duration(self) -> f64 { MOTION }
    pub fn ease(self) -> fn(f64) -> f64 {
        match self {
            MotionRole::Expand | MotionRole::Flip => ease_rail,
            _ => ease_css,
        }
    }
}
```

- [ ] **Step 4: 替换所有调用点**

把四个文件里的 `DUR_*` 全部换成 `MotionRole::*`（时间）或 `MOTION`（直接算比例）：

- `browse.rs`：`rail_t` / `insp_t` → `MotionRole::Expand`，`rail_em_t` / `card_t` / `card_off_t` / `pill_t` / `page_t` → `MotionRole::Appear`，`pop_t` / `sarc_t` → `MotionRole::Input`，`flip_t` 与 `dur_flip()` 的默认值 → `MotionRole::Flip.duration()`。
- `editor.rs`：`bar_t` → `MotionRole::Hover`，`rail_t` → `MotionRole::Expand`，`rail_em_t` → `MotionRole::Appear`。
- `viewer.rs`：`bar_t` → `MotionRole::Hover`，`nav_t` / `chrome_t` → `MotionRole::Appear`，`enter_t` / `leave_t` / `full_t` → `MotionRole::Expand`。
- `iconzoom.rs`：`DUR_HOVER` → `MotionRole::Hover.duration()`。

**注意 `viewer.rs` 里的比例式**：现有代码有 `leave_t * DUR_EXPAND / DUR_APPEAR`、`enter_t * DUR_EXPAND / DUR_HOVER` 这类拿两个时长相除做交叉淡出的写法。收成单一时长后这些系数恒等于 `1.0`，必须**同时化简**成 `ease_css(leave_t)` / `1.0 - ease_css(enter_t)`，只留常量不化简会在代码里留下永远为 1 的死乘法。化简后逐帧对比录一次，确认淡入淡出没有跳变。

- [ ] **Step 5: 编译并确认旧常量清零**

Run: `cargo build --release`，再 `python work/qc/ui_gate.py --report`
Expected: 编译通过；`DUR_` 命中数为 0。

- [ ] **Step 6: 检查点**

拍主窗悬停、左栏展开、翻面三组录像/截图。期望：全部动效同时变 0.2s，没有某个窗还停在 0.14 或 0.34。

---

### Task 4: 控件状态机与命中表

**Files:**
- Create: `ui/control.rs`
- Modify: `ui/mod.rs`

**Interfaces:**
- Consumes: `ui::tokens::Tokens`
- Produces:
  - `ui::control::{Role, Variant, Fill, State, Control, Ui}` —— `Variant` 定死四项 `{ Primary, Secondary, Ghost, Plain }`，**没有 `Danger`**；`Fill` 五档 `{ Normal, Hover, Pressed, Selected, Disabled }`，同样没有 danger
  - `State { hover, pressed, selected, disabled, focus }` —— 字段名用 `pressed`，不是设计稿旧版那个 `press`；**五个字段，没有 `danger`**（定案：三支红全撤，删除与关闭走别处已在用的悬停档，不给它留颜色位）
  - `State::fill(&self) -> Fill`、`State::ring(&self) -> bool`
  - `Ui::new()`、`Ui::clear()`、`Ui::add(id, role, variant, rect, state)`、`Ui::hit(x, y) -> Option<usize>`、`Ui::sync_hover(pt)`、`Ui::end()`
  - `Fill { Normal, Hover, Pressed, Selected, Disabled }`
  - `Ui` **不存动画进度**：淡入淡出的账归 `anim` 的过渡表（按"控件 × 属性"记），`Ui` 只存控件表与 `hot` / `active` / `focus` 三个 id。两处各存一份就是"同一语义两个出处"。

- [ ] **Step 1: 写失败测试**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::RECT;

    fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
        RECT { left: l, top: t, right: rr, bottom: b }
    }

    #[test]
    fn disabled_wins_over_everything() {
        let s = State { hover: true, pressed: true, selected: true,
                        disabled: true, focus: true };
        assert_eq!(s.fill(), Fill::Disabled);
        assert!(!s.ring());
    }

    #[test]
    fn pressed_beats_hover_selected() {
        let s = State { hover: true, pressed: true, selected: true,
                        disabled: false, focus: false };
        assert_eq!(s.fill(), Fill::Pressed);
    }

    #[test]
    fn hit_returns_topmost_and_skips_disabled() {
        let mut ui = Ui::new();
        ui.add(1, Role::Button, Variant::Secondary, r(0, 0, 100, 40), State::default());
        ui.add(2, Role::Button, Variant::Secondary, r(20, 10, 60, 30), State { disabled: true, ..State::default() });
        assert_eq!(ui.hit(25, 15), Some(1));
        assert_eq!(ui.hit(200, 200), None);
    }

    #[test]
    fn sync_hover_sets_only_under_cursor() {
        let mut ui = Ui::new();
        ui.add(1, Role::IconButton, Variant::Ghost, r(0, 0, 20, 20), State::default());
        ui.add(2, Role::IconButton, Variant::Ghost, r(20, 0, 40, 20), State::default());
        ui.sync_hover((25, 5));
        assert!(!ui.controls[0].state.hover);
        assert!(ui.controls[1].state.hover);
    }
}
```

- [ ] **Step 2: 运行测试，确认失败**

Run: `cargo test --lib ui::control`
Expected: FAIL，模块不存在。

- [ ] **Step 3: 实现 `ui/control.rs`**

要点：

- `Role` 覆盖 **22 类**（与设计稿 §4.1 同一份，别在这里数出第二个数）：`Button, IconButton, ToolbarItem, DockItem, MenuRow, Tab, Checkbox, Radio, Combo, Slider, Numeric, Input, ListRow, GridCell, ScrollBar, Badge, Status` 这 17 类，加本轮补进来的 `ListHeader`（详细资料列头条）、`Splitter`（栏宽分隔条）、`Expander`（树与类别的 ▸▾）、`Grip`（图块八向缩放手）、`Progress`（只读进度条）、`Overlay`（框选 / 拖放高亮 / 提示纱：画但不登记命中）。
- `State` 用 `#[derive(Clone, Copy, Default)]`；`fill()` 优先级 `Disabled > Pressed > Hover > Selected > Normal`；`ring()` = `focus && !disabled`。
- `Ui.controls: Vec<Control>`，`add` 按绘制顺序 push；`hit` 反向遍历，命中第一个未禁用的。
- `sync_hover` 用 `over(rect, x, y)`（可复用 `browse.rs` 的判定，或本地实现 `x >= left && ...`）。
- 不在绘制路径分配：`Ui` 由窗口持有并 `clear()` 复用。

- [ ] **Step 4: 运行测试，确认通过**

Run: `cargo test --lib ui::control`
Expected: 4 passed。

- [ ] **Step 5: 检查点**

Run: `cargo build --release`
Expected: 通过。此任务不改绘制，截图与基线一致。

---

### Task 5: GDI 绘制后端与四类控件

**Files:**
- Create: `ui/palette.rs`、`ui/paint_gdi.rs`
- Modify: `ui/mod.rs`

**Interfaces:**
- Consumes: `theme::Skin`、`ui::tokens::Tokens`、`ui::control::{Role, Variant, State, Fill}`、`glass`
- Produces:
  - `ui::palette`：角色枚举 `Surface / TextRole / IconRole / BorderRole / StateRole / AccentRole` + `pub trait SkinRoles`（实现在 `theme::Skin` 上，`theme.rs` 的字段表这一步不动）——**绘制与测试唯一的取色入口**。方法名一次定死：`surface(Surface)`、`text(TextRole)`、`icon(IconRole)`、`border(BorderRole)`、`state(StateRole)`、`accent(AccentRole)`。Task 5 这一步它们的右侧临时读老槽（`skin.hov` …），Task 7 只把右侧换成"基准 + 阶梯"，**方法名、调用点、测试断言一行都不改**
  - `PaintSpec { bg: Option<u32>, border: Option<(u32, i32)>, radius: i32, text: u32, icon: Option<u32>, dy: i32, ring: bool, icon_scale: f64 }` —— **没有 `alpha`、没有 `layer`、没有 danger 色位**：叠色与磨砂只归 `glass`，控件层不存在半透明这个概念；按下就是换成"按下"那一档的实色，不是在悬停上再叠一层
  - `resolve(role: Role, variant: Variant, st: &State, skin: &Skin, tk: &Tokens, h: i32) -> PaintSpec` —— 带 `variant`，因为主行动按钮（确定/保存）悬停不换底、只提亮字与图标，只看 `role` 判不出来。**`resolve` 内部只调 `SkinRoles` 的方法，不许出现 `skin.字段名`**
  - `unsafe paint(hdc: HDC, r: &RECT, spec: &PaintSpec, label: Option<&str>, font: HFONT)`
  - `Role::Overlay` / `Role::Progress` / 路径栏那根只读刻度：走 `paint` 落笔但**不进 `Ui::add`**，避免 `hit()` 把它们当可点件

- [ ] **Step 1: 写失败测试**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use theme::luma;   // 亮度只用于断言与对比度，不参与取色；定义在 theme.rs 一份，Task 5 这一步就顺手加进去
    use ui::control::{Role, State, Variant};
    use ui::palette::{AccentRole, SkinRoles, StateRole, Surface, TextRole};
    use ui::tokens::Tokens;

    #[test]
    fn disabled_asks_the_disabled_text_role() {
        let skin = theme::glass_skin();
        let tk = Tokens::new(1.0);
        let st = State { disabled: true, ..State::default() };
        let s = resolve(Role::Button, Variant::Secondary, &st, &skin, &tk, 28);
        assert_eq!(s.text, skin.text(TextRole::Disabled));
        assert_eq!(s.bg, Some(skin.surface(Surface::Pane)));
    }

    #[test]
    fn press_moves_content_one_px() {
        let skin = theme::glass_skin();
        let tk = Tokens::new(1.0);
        let st = State { pressed: true, hover: true, ..State::default() };
        let s = resolve(Role::Button, Variant::Secondary, &st, &skin, &tk, 28);
        assert_eq!(s.dy, 1);
        assert_eq!(s.bg, Some(skin.state(StateRole::Pressed)));
    }

    #[test]
    fn menu_row_hover_asks_state_not_accent() {
        let skin = theme::glass_skin();
        let tk = Tokens::new(1.0);
        let st = State { hover: true, ..State::default() };
        let s = resolve(Role::MenuRow, Variant::Plain, &st, &skin, &tk, 30);
        assert_eq!(s.bg, Some(skin.state(StateRole::Hover)));
        assert_ne!(s.bg, Some(skin.accent(AccentRole::Base)));
    }

    #[test]
    fn accent_family_is_two_shades_and_nothing_brighter() {
        // 定案：与主题色相关的只有两支，不许有"比主题色更亮"的第三支
        let skin = theme::glass_skin();
        let base = skin.accent(AccentRole::Base);
        assert!(luma(skin.accent(AccentRole::Deep)) < luma(base));
        assert!(luma(skin.accent(AccentRole::OnAccent)) < luma(base));
    }

    #[test]
    fn radius_is_element_for_buttons() {
        let skin = theme::glass_skin();
        let tk = Tokens::new(1.0);
        let s = resolve(Role::Button, Variant::Secondary, &State::default(), &skin, &tk, 30);
        assert_eq!(s.radius, 12);
    }
}
```

- [ ] **Step 2: 运行测试，确认失败**

Run: `cargo test --lib ui::paint_gdi`
Expected: FAIL，模块不存在。

- [ ] **Step 3: 实现 `resolve` 与 `paint`**

`resolve` 映射表（**这一列列的全是 `SkinRoles` 的方法，不是皮肤槽名**——设计稿 §3.1 的角色清单是唯一出处）：

| Role | 常态底 | Hover | Pressed | Selected | 字 |
| --- | --- | --- | --- | --- | --- |
| `Button` | `surface(Raised)` | `state(Hover)` | `state(Pressed)` | `accent(Base)` 底 + `accent(OnAccent)` 字 | `text(Primary)` |
| `IconButton` / `ToolbarItem` / `DockItem` | 不铺底 | `state(Hover)` | `state(Pressed)` | 图标 `accent(Base)` | `text(Primary)` |
| `MenuRow` | 不铺底 | `state(Hover)` | `state(Pressed)` | `accent(Base)` 底 + `accent(OnAccent)` 字 | `text(Primary)` |
| `Tab` | 不铺底 | `state(Hover)` | `state(Pressed)` | 图标与字 `accent(Base)` | `text(Primary)` |

`Disabled` 不分 Role：一律 `surface(Pane)` + `text(Disabled)`，不铺状态底、不放大图标、不冒气泡。`Primary` 变体的差异只在"Hover 不换底、字与图标从 `accent(Deep)` 提到 `accent(Base)`"。

**`danger` 这一档取消**（定案：没有红）。现在写着"红雾"的五处——主窗关闭 `browse.rs` 一处、主窗删除一处、编辑窗关闭一处（三处是同一句"往面板色里掺红"抄了三遍），加面板头两枚 ✕ 用的另一支红 `0xc0392b`——全部改走别处已在用的悬停档。`0xff6363`、`0xffb0b0`、`0xc0392b` 三支从代码里消失，`PaintSpec` 与 `Variant` 都不再为"危险"留颜色位。

`variant` 的分岔只剩两条有效的：`Primary`（确定 / 保存）悬停**不换底**，只把字与图标从 `accent.deep` 提到 `accent`；按下才走"按下"那一档。`Ghost` / `Plain` 按表。`Variant` 就是 `{ Primary, Secondary, Ghost, Plain }` 四项——**原稿里的 `Danger` 从 Task 4 定枚举时就没进**，这一步不需要"删枚举项"，只需要确认没有任何分支在它上面写颜色。

新增的六类 `Role` 在这一层的归法：`ListHeader` 有底（同 `Button` 的 `Ghost`）、`Splitter` 常态不铺底只有悬停一条淡线、`Expander` 只变色不铺底、`Grip` 与 `Progress` **不铺悬停底**（前者只换光标、后者是只读）、`Overlay` 由调用方给纯色描边不走状态表。

`paint` 顺序固定：底 → 1px 边 → 圆角裁剪 → 字（带 `dy`）→ 图标（带 `dy` 与 `icon_scale`）。圆角统一 `tk.radius(Radius::Element, h)`，小控件由它内部按半高钳制。

**测试断言里没有一支皮肤槽名**——这是刻意的。定案后 `hov` / `prs` / `sel` / `sel_ink` / `focus` / `acc_ink` / `ink_off` 都不再是皮肤键，改由"基准 + 阶梯"现算。如果测试直接断言 `skin.hov`，Task 7 退槽时就得连测试一起重写一遍，而"键删了、测试还按旧槽断言"正是这次最容易漏的坑（编译过，但验收对项目毫无意义）。现在断言的是角色，Task 7 只换 `SkinRoles` 各方法的右侧实现，**Task 5 的调用点与测试一行都不用动**。

- [ ] **Step 4: 运行测试，确认通过**

Run: `cargo test --lib ui::paint_gdi`
Expected: 5 passed。

- [ ] **Step 5: 补滑条与数值的几何/步进（统一实现，不放窗口里）**

`ui/control.rs` 增加（纯几何，不画像素）：

```rust
/// 值 → 滑头中心 x。track 是轨道矩形，min/max 是数值范围。
pub fn slider_x(track: &RECT, v: f64, min: f64, max: f64) -> i32;

/// 鼠标 x → 值。snap 为 0 表示连续；四档缩放传 `Some(4)`。
pub fn slider_value_at(track: &RECT, x: i32, min: f64, max: f64, snap: Option<u32>) -> f64;

/// 上下键 / 滚轮步进；越界钳回 min/max。
pub fn numeric_step(v: f64, dir: i32, step: f64, min: f64, max: f64) -> f64;
```

测试：

```rust
#[test]
fn slider_round_trips_and_clamps() {
    let t = RECT { left: 0, top: 0, right: 100, bottom: 6 };
    assert_eq!(slider_x(&t, 0.0, 0.0, 1.0), 0);
    assert_eq!(slider_x(&t, 1.0, 0.0, 1.0), 100);
    assert!((slider_value_at(&t, 50, 0.0, 1.0, None) - 0.5).abs() < 1e-6);
    assert_eq!(slider_value_at(&t, -20, 0.0, 1.0, None), 0.0);
    assert_eq!(numeric_step(9.0, 1, 2.0, 0.0, 10.0), 10.0);
}
```

Run: `cargo test --lib ui::control` → 全绿。

- [ ] **Step 6: 检查点**

`cargo build --release` 通过；`ui_gate.py --report` 不新增违规。

---

### Task 6: 统一输入框（原生 EDIT 全部收口）

**Files:**
- Create: `ui/field.rs`
- Modify: `ui/mod.rs`
- Modify: `bin/browse.rs` 的 `create_conv_edits`、`create_dlg_edit`、`open_sarc`、`begin_rename`、`begin_rename_tree`、`create_rule_edits`，以及 `WM_CTLCOLOREDIT` 分支
- Modify: `editor.rs` 的"调整大小"宽/高两个自绘数字框
- Modify: `bin/browse.rs` 的地址栏文本表面（`addr_xs` / `addr_caret()` / 拖选与 `Ctrl+C` 那几处）

**Interfaces:**
- Consumes: `tokens::{FIELD_H, Tokens, Radius}`、`control::{State, Role}`、`glass`
- Produces:
  - `ui::field::{FieldSpec, create, place, paint, inner_rect, H}`
  - `FieldSpec<'a> { id: usize, text: &'a str, numeric: bool, max_len: usize }`
  - `unsafe create(parent: HWND, rect: RECT, spec: &FieldSpec, font: HFONT) -> Option<HWND>`
  - `unsafe place(ed: HWND, rect: RECT, k: f64)`
  - `unsafe paint(hdc: HDC, tk: &Tokens, rect: &RECT, st: &State)`
  - `inner_rect(r: RECT, px: i32) -> RECT` —— 外框内缩，`EDIT` 就嵌这层
  - `pub const H: i32 = 28`

- [ ] **Step 1: 写失败测试**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::RECT;

    #[test]
    fn frame_is_one_px_inside_field_height() {
        let r = RECT { left: 0, top: 0, right: 140, bottom: H };
        let inner = inner_rect(r, 1);
        assert_eq!(inner.left, 1);
        assert_eq!(inner.top, 1);
        assert_eq!(inner.right, 139);
        assert_eq!(inner.bottom, H - 1);
    }

    #[test]
    fn height_constant_is_28() {
        assert_eq!(H, 28);
    }
}
```

- [ ] **Step 2: 运行测试，确认失败**

Run: `cargo test --lib ui::field`
Expected: FAIL，模块不存在。

- [ ] **Step 3: 实现 `ui/field.rs`**

要点：

- `create` 是**全仓库唯一**创建 `EDIT` 的地方：`WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL`，数字框加 `ES_NUMBER`，**不再挂 `WS_BORDER`**。
- 把现有 `edit_proc`（回车/ESC 转给父窗口）搬进来，用 `SetWindowSubclass` 挂同一份子类过程；`WM_CTLCOLOREDIT` 返回统一底刷。
- **`WM_CTLCOLOREDIT` 返回的是实色刷，不是透明刷**：原生子窗口不能真透明，所以返回 `glass::surface_color(back)`——按磨玻璃同一个明暗算出的**实色等价**，视觉上与外框一致。这个换算只在这里做一次，窗口里不许再 `SetBkColor`，也不许自己 `mix`。
- `EM_SETMARGINS` 设左右 `space(Sm)`；垂直居中由 `create` 时算出的单行高保证。
- `place`：外框内缩 1px；`numeric` 右对齐。
- `paint`：`glass::surface` 那一个磨玻璃入口铺底（§4.9 三个数，不再传浓度档）、1px 框（常态 `border(Soft)`，悬停 `state(Hover)`，聚焦 `accent(Base)` 2px 内缩 1px）、圆角 `Element`。
- 原生控件不可圆角：外框负责圆角，`EDIT` 内缩后四角由外框补。

- [ ] **Step 4: 迁移 11 个原生框**

逐个替换为 `ui::field::create`：

| 位置 | id |
| --- | --- |
| `create_conv_edits`（宽、高、输出目录、水印、模板） | `E_TW + i` |
| `create_dlg_edit`（6 种对话框共用） | `E_DLG` |
| `open_sarc`（查找胶囊） | `E_SARC` |
| 缩略图/列表改名 | `E_REN` |
| 文件夹树改名 | `E_REN` |
| `create_rule_edits`（目录、扩展名） | `E_RULE + i` |

删除各处的 `CreateWindowExW("EDIT")` 和各自的 `WM_CTLCOLOREDIT` 分支，全部转到 `ui::field`。

- [ ] **Step 5: 迁移 2 个自绘数字框**

`editor.rs` 的“调整大小”宽/高改用 `ui::field::paint` 画外框、`ui::field::place` 放光标；仍保留自绘光标逻辑，不改为原生。

- [ ] **Step 6: 地址栏文本只换外框，不动选区**

`browse.rs` 的顶条地址栏是**自绘 + 自实现选区**的文本表面（`addr_xs` 分段表、`addr_caret(xs, x)` 由鼠标 x 反推光标落点、拖选、`Ctrl+C`），不是原生 `EDIT`，也不是只读文本。这一步只做两件事：外框改调 `ui::field::paint`（高 28、1px 框、圆角 `Element`、内边距 `space(Sm)`），字色与光标色改问 `resolve(Role::Input, ...)`。**选区算法、分段点击、光标闪烁一律不动**——换成原生 `EDIT` 会丢掉分段点击的现有手感，不在这次改造范围内。

- [ ] **Step 7: 检查点**

Run: `cargo build --release`
Expected: 通过。逐个打开 6 种对话框、转换页、查找、树改名、缩略图改名、扫描规则，量输入框高度全部 28；地址栏拖选仍能选中、`Ctrl+C` 仍能复制、分段点击仍能跳目录；`ui_gate.py --report` 里 `CreateWindowExW(...EDIT)` 命中数为 0。

---

### Task 7: 主题色收口与透明度入口统一

**Files:**
- Modify: `theme.rs`（`Skin` 派生方法、`glass_skin()`、`Skin::derive()` 里的 `acc_soft` / `flash`）
- Modify: `ui/palette.rs`（**这一步真正改的就是这里**：`SkinRoles` 各方法的右侧从"读老槽"换成"基准 + 阶梯现算"，方法名一个不动）
- Modify: `glass.rs`（`pal()` 改成真读 `Skin`、`Pal` 四档 alpha 作废、新增面入口）
- Modify: `bin/browse.rs`（`veil()` / `veil_aa()` 搬进 `glass`，`0xc8f050`、`0xe5f7b0` 两处写死色，`glass::of(&skin, pal.a_strip, k)` 那 29 处改问同一个入口）
- Modify: `ui/paint_gdi.rs`

**Interfaces:**
- Produces:
  - `theme::Skin::accent_deep(&self) -> u32` = `mix(self.acc, self.win, 一档固定比例)` —— `Skin` 现在没有 `base` 字段，`base` 语义这一步读 `win`，Task 16 重定键表后换成真键。这是**全软件唯一与主题色有关的派生**；主题色相关从此只有两支（`accent` 本身 + 这一支）
  - **不再有** `acc_soft_c()`、`acc_focus()`：上一版这里给"淡染底"和"比主色更亮"各留了一支，按定案撤。需要淡染就用阶梯档，需要更亮说明那一笔的角色选错了
  - `theme::Skin::mix_with(&self) -> u32` —— 唯一一支掺色基准；`theme::tint(base, step) -> u32` 按阶梯档往它掺。代码里出现第二支掺色基准（掺白又掺黑）即违规
  - `Skin` 里这些槽**从皮肤文件退掉**：`sel`（与 `accent` 实测同值）、`focus`、`acc_soft`、`acc_ink`、`mark`、`flash`、`hov`、`prs`、`sel_ink`、`bar_ink[7]`（七块地方各配一支笔色）—— 状态与深浅改问阶梯，不再各占一支。**退场只动 `ui/palette.rs` 的实现**：`state(Hover)` 从此返回 `tint(base, mix_with, T几)`，`icon(Default)` 返回 `text(Secondary)`，`theme.rs` 里字段可以先留着没人读（Task 16 才从结构体和键表里删干净）。`0xbcc5cf` 那个 `theme::UI_INK` 符号在这一步删掉，调用点改问 `icon(Default)`
  - `glass::surface(hdc, r)` 一个入口，参数只有"注册表模糊半径 + `glass_dark` + `glass_tint`"三个数；**`GlassAlpha` 四档枚举作废**（上一版这里写的是保留四档，按定案推翻）
  - `glass::surface_color(back, tint) -> u32` —— 同一个明暗档的**实色等价**，给原生 `EDIT` 和画布那种糊不了的面用
  - `glass::pal(skin)` 真读 `Skin`：12 支色全部由 `base` + `accent` + `mix_with` 现算，写死的 `sel: 0xc8f050` 等一并消失

- [ ] **Step 1: 写失败测试**

在 `theme.rs`：

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deep_is_derived_from_accent() {
        let mut a = glass_skin();
        a.acc = 0xc8f050;
        a.win = 0x0b0d10;
        let d = a.accent_deep();
        assert_ne!(d, a.acc);

        a.acc = 0x5da6ff;
        assert_ne!(a.accent_deep(), d, "换主题色后深一档必须跟着变");
    }

    #[test]
    fn the_ladder_mixes_into_one_colour_only() {
        // 定案：一个皮肤只允许掺一种颜色，深浅 = 往同一支基准掺的阶梯
        let a = glass_skin();
        assert_ne!(a.mix_with(), 0, "掺色基准必须有值");
        let steps: Vec<u32> = (1..=5).map(|s| tint(a.win, s)).collect();
        let up = luma(steps[0]) < luma(steps[4]);
        for w in steps.windows(2) {
            assert_ne!(luma(w[0]), luma(w[1]), "两档算出同一个色，阶梯没生效");
            assert_eq!(luma(w[1]) > luma(w[0]), up, "五档必须朝同一边单调，不许有的档掺白有的档掺黑");
        }
    }

    #[test]
    fn nothing_sits_brighter_than_accent() {
        // 定案：没有"比主题色更亮"那一档
        let a = glass_skin();
        assert!(luma(a.accent_deep()) < luma(a.acc));
    }
}
```

`luma` 在 `theme.rs` 里定义一份（`pub fn luma(c: u32) -> u32`，只用来做这类断言与对比度计算，不参与取色），Task 5 的 `ui/paint_gdi.rs` 测试直接 `use theme::luma`，不另写第二个。

- [ ] **Step 2: 运行测试，确认失败**

Run: `cargo test --lib theme`
Expected: FAIL，`accent_deep` / `mix_with` / `tint` / `luma` 里至少有一支不存在。

- [ ] **Step 3: 实现派生色**

`theme.rs` 加：`accent_deep()`（= `mix(acc, win, 一档固定比例)`）、`mix_with()`（唯一一支掺色基准）、`tint(base, step)`、`luma(c)`。**上一版这里写的 `acc_soft_c()` / `acc_focus()` 两支按定案不做**：需要淡染取阶梯档，需要"更亮"说明那一笔角色选错了。

`glass_skin()` 与 `Skin::derive()` 里写死的 `acc_soft = 0x232b1c`、`flash = 0x1a2010` 不再是色值：这两个字段本轮先从默认值和 `derive()` 的赋值里去掉（字段本身留到 Task 16 随键表一起删），用到它们的地方改问 `accent_deep()` 与磨砂入口（§4.9）。`Skin` 没有 `base` 字段，这一步 `base` 语义一律读 `win`；Task 16 重定键表时才把 `base` 变成真键。

- [ ] **Step 4: 删除写死的主色**

- `glass.rs` `pal()`：`sel: 0xc8f050` → 走 `accent` 角色；`pane` / `pane_solid` / `card` / `wall` 从基准 + 阶梯现算，不再钉在函数里。
- `bin/browse.rs` 里 `0xc8f050` 的 `fill(...)` → `accent(Base)`。
- `browse.rs` 菜单架展开项的 `0xe5f7b0` → `state(Hover)` 那一档（它本来就是"展开 = 悬停态常驻"，不需要一支比主色更亮的绿）。
- 标题条/页签等用 `sel` 的位置统一改 `accent_deep()` 或 `accent`（按 §3.1 角色）。
- `theme::UI_INK`（写死 `0xbcc5cf`）**这一步就删**：它与皮肤那七支分栏笔色是同一语义两个出处，定案已拍（设计稿 §10.2 第 21 项）——符号删掉，调用点改问 `icon(Default)` = `text(Secondary)`，`bar_ink[7]` 同时停止被绘制引用。这会让那七块地方的图标常态色从此跟着皮肤基准走，属预期变化，Task 15 单独拍图给他看，**不许**因为这处会变色就把它留着。

- [ ] **Step 5: 磨玻璃收成"一个效果、三个数"**

`glass.rs` 加：

```rust
/// 磨玻璃只有这一个入口。模糊半径读注册表，明暗与颜色读皮肤，别处不许自己凑。
pub unsafe fn surface(hdc: HDC, r: &RECT) {
    let (dark, tint) = (sk.glass_dark(), sk.glass_tint());
    frost_then_blend(hdc, r, tint, dark, blur_px(k));
}

/// 实色等价：原生 `EDIT` 与画布那种糊不了的面用同一个明暗，只是不做模糊。
pub fn surface_color(back: u32) -> u32 { tint_of_dark(back) }
```

`Pal` 里 `a_strip` / `a_dock` / `a_insp` / `a_open` **四支全删**，`GlassAlpha` 那种"四档语义名"的折中方案作废。左栏展开时那两处 `a_strip → a_open` 连续取值**整段删掉**：展开动效从此只走位移，不改玻璃明暗（他确认从来没有要求过"摊开时变实"）。

把字段、菜单、面板、卡片、模态遮罩、截屏取景压暗那层里所有直接写 alpha 的调用改为 `glass::surface`；`ui::field` 的 `WM_CTLCOLOREDIT` 用 `surface_color`；`browse.rs` 的 `veil()` / `veil_aa()` 整个搬进 `glass`，14 处调用点改调新入口。**参考画布**糊不了（分层窗取不到屏幕底），用同明暗的不透明近似走 `surface_color`，这是能力缺口不是第二种透明。

- [ ] **Step 5b: 五处红撤干净**

主窗关闭、主窗删除、编辑窗关闭那三处一模一样的"往面板色里掺红"，加面板头两枚 ✕ 的 `0xc0392b`，全部改调别处已在用的悬停档（`state(Hover)`）。`Variant` 里**根本没有 `Danger` 这个变体**（Task 4 定枚举时就没给），所以这一步删的是窗口代码里那五条红雾分支自己算的颜色，不是删枚举项。改完 `grep -rn "ff6363\|ffb0b0\|c0392b" --include=*.rs`（只扫那七个文件）必须为空。

- [ ] **Step 6: 运行测试，确认通过**

Run: `cargo test --lib theme`
Expected: 2 passed。

- [ ] **Step 7: 检查点**

`cargo build --release`；`python work/qc/ui_gate.py --report` 中四个绿色十六进制与三支红的命中数全部为 0；切换 3 套不同主题色（绿 / 蓝 / 红）截图，`accent.deep` 必须分别偏绿 / 偏蓝 / 偏红，且界面上**没有第三支主题色**出现。

**这一步起观感是要变的，不是要保持原样**：顶条、底坞、右栏详情、展开面板从此同一个玻璃明暗，原先靠四档拉开的层次会一起变平。所以这里**不做逐像素对基线**，改拍三张给他看图——顶条 / 左栏摊开 / 右栏详情各一张，`glass_dark` 与掺色阶梯每一档给多少由他点头，我不替他挑数。

---

### Task 8: 菜单统一 + 画布像素后端

**Files:**
- Create: `ui/menu.rs`
- Create: `ui/paint_px.rs`
- Modify: `ui/mod.rs`
- Modify: `bin/browse.rs` 的 `paint_popup`、`paint_popup_sq`、`paint_open_menu`、`paint_ctx_menu`、`paint_bmenu`（这支在文件很靠后，别和 `paint_popup` 混）与菜单命中重算处
- Modify: `editor.rs` 的 `paint_pop`
- Modify: `refwin.rs` 的 `paint_menu`

**Interfaces:**
- Consumes: `ui::paint_gdi::paint`、`ui::control::{Ui, Role, State}`、`tokens`
- Produces:
  - `ui::paint_px`：`trait Painter` 的第二个实现，落笔到 `*mut u32` 缓冲，保留现有"字写完后钉不透、`rr_cov` 算圆角覆盖度、恢复四角、描发丝边"的顺序
  - `draw_panel` 面向 `&mut dyn Painter`，不直接吃 `HDC`：主窗 / 查看器 / 编辑窗给 GDI 实现，参考画布给像素实现
  - 画布弹层的**底仍是不透明实色 + `drop_shadow_ring`**，不调 `glass::surface`：分层窗不经 `BeginPaint`、抓不到屏幕底，真磨砂在这扇窗上无处落笔。这是记档例外，不是漏改
  - `ui::menu::{Row, Panel, row_at}`
  - `Row { id: usize, label: &'static str, key: &'static str, icon: Option<u8>, sep: bool, submenu: bool, checked: bool, disabled: bool }`
  - `row_at(rect: &RECT, rows: &[Row], tk: &Tokens, y: i32) -> Option<usize>` —— 菜单面板的 y 坐标 → 行下标；分隔线与禁用行返回 `None`
  - `unsafe draw_panel(hdc, ui: &mut Ui, tk: &Tokens, rect: &RECT, rows: &[Row], pt: (i32,i32), keep: Option<usize>)`
  - 行高 = `tk.size(Size::Lg)`（38），分隔高 = `tk.px(6.0)`

- [ ] **Step 1: 写失败测试**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use ui::tokens::Tokens;
    use windows::Win32::Foundation::RECT;

    fn rows() -> [Row; 3] {
        [
            Row { id: 1, label: "打开", key: "", icon: None, sep: false, submenu: false, checked: false, disabled: false },
            Row { id: 0, label: "", key: "", icon: None, sep: true, submenu: false, checked: false, disabled: false },
            Row { id: 2, label: "删除", key: "", icon: None, sep: false, submenu: false, checked: false, disabled: true },
        ]
    }

    #[test]
    fn row_at_skips_separators_and_disabled_rows() {
        let tk = Tokens::new(1.0);
        let rc = RECT { left: 0, top: 0, right: 200, bottom: 200 };
        let rows = rows();
        assert_eq!(row_at(&rc, &rows, &tk, 10), Some(0));
        assert_eq!(row_at(&rc, &rows, &tk, 38 + 3), None); // 分隔线
        assert_eq!(row_at(&rc, &rows, &tk, 38 + 6 + 10), None); // 禁用行
        assert_eq!(row_at(&rc, &rows, &tk, 500), None); // 面板外
    }

    #[test]
    fn menu_row_height_is_lg() {
        let tk = Tokens::new(1.0);
        assert_eq!(tk.size(ui::tokens::Size::Lg), 38);
    }
}
```

- [ ] **Step 2: 运行测试，确认失败**

Run: `cargo test --lib ui::menu`
Expected: FAIL，模块不存在。

- [ ] **Step 3: 实现 `draw_panel`**

- 底：`glass::pane`，圆角 `Radius::Frame`。
- 行：`Role::MenuRow`，悬停 `state(Hover)`（不再铺标题栏主色），按下 `state(Pressed)`，选中 `accent(Base)` 底 + `accent(OnAccent)` 字。
- 分隔线、快捷键列、图标列、子菜单箭头沿用现有几何，但圆角/高走令牌。
- 每一行登记到 `ui`，id 用菜单命令号；分隔线和禁用行不登记。

- [ ] **Step 4: 三处改为调 `draw_panel`**

- 主窗 `paint_popup` / `paint_popup_sq` / `paint_open_menu` / `paint_ctx_menu` / `paint_bmenu`。
- 编辑窗 `paint_pop`。
- 画布 `paint_menu` 走 `ui::paint_px` 那份 `Painter`：直接往它的 `*mut u32` 缓冲上落笔（实色底 + `rr_cov` 圆角覆盖度 + 字写完钉不透 + 恢复四角），再由现成的 `UpdateLayeredWindow` 一次性贴出去。**不要**改成"先画到内存 DC 再 `AlphaBlend` 回来"——那是绕过 `glass` 自己合成，正撞在门禁的 `AlphaBlend` 那条上。

- [ ] **Step 5: 检查点**

`cargo build --release`；三处菜单截图并排：行高、圆角、悬停色必须一致；点击命中与可见行一致；子菜单、快捷键、勾选记号不丢。

---

### Task 9: 工具栏 / 底坞 / 左栏 / 路径栏

**Files:**
- Create: `ui/bar.rs`
- Modify: `ui/mod.rs`
- Modify: `bin/browse.rs` 的 `paint_menu_bar`、`paint_bar`、`paint_path`、`paint_rail`、`paint_dock_tabs`
- Modify: `viewer.rs` 的底坞与导航箭头绘制处
- Modify: `editor.rs` 的标题钮、菜单架、工具栏绘制处

**动 `paint_rail` 之前先看一眼它下面那坨死代码**：`browse.rs` 里同时存在 `paint_rail()`（11049 一带，在跑）和 `paint_rail_old()`（紧接其后，**全仓无调用**）。按名字搜会一次搜出两份几乎一样的左栏绘制，改到 `paint_rail_old` 上就等于白干一整轮。这一步顺手把 `paint_rail_old()` 删掉，删之前用 `cargo build` 的未使用告警再确认一次没有调用点。

路径栏的视图四档那枚图标原是 **15**（`theme::REF_VS_ICON`，注释记的是早期拍板"按原版来——钮宽 22、图标 15"），Task 2 已按定案把它并进 `Tokens::SEG_ICON = IconSize::Sm`（16），分段钮外形同步由"图标 + 内边距"推出（24 × 24）。**这一步就是把那四处调用点换成 `tk.icon(SEG_ICON)`**，不留 15 的副本；15→16 与 22×20→24×24 是这次少数几处会看得出来的尺寸变化之一，Task 15 拍那四枚钮的图给他确认。

**Interfaces:**
- Consumes: `ui::paint_gdi`、`iconzoom`、`tokens`
- Produces:
  - `ui::bar::{Item, draw_items}`
  - `Item { id: usize, rect: RECT, icon: Option<u8>, label: &'static str, disabled: bool, current: bool }`
  - `unsafe draw_items(hdc, ui: &mut Ui, tk: &Tokens, skin: &Skin, items: &[Item], pt: (i32,i32))`
  - `state_for(it: &Item, hover: bool) -> ui::control::State` —— 当前项只置 `selected` 的“提亮”语义，不铺底

- [ ] **Step 1: 写失败测试**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::RECT;

    #[test]
    fn current_item_is_not_filled_like_selected() {
        let it = Item { id: 7, rect: RECT { left: 0, top: 0, right: 20, bottom: 20 },
                        icon: Some(1), label: "预览", disabled: false, current: true };
        let st = state_for(&it, false);
        assert_eq!(st.fill(), ui::control::Fill::Normal);
    }
}
```

- [ ] **Step 2: 运行测试，确认失败**

Run: `cargo test --lib ui::bar`
Expected: FAIL。

- [ ] **Step 3: 实现 `draw_items`**

- 悬停：底 `state(Hover)` + 图标 `accent(Base)` + 放大 1.18（只放大图标本体）+ 名字气泡（只有无文字项）。
- 按下：底 `state(Pressed)` + 下沉 1px + 图标 0.97。
- 当前项：只提亮图标/文字（转 `accent(Base)`），不铺选中底。
- 禁用：`text(Disabled)`，不响应悬停、不冒泡。
- 删除 / 关闭类：**没有专属颜色**（三支红全撤），与别处悬停走同一档，只靠图标与位置区分。

- [ ] **Step 4: 迁移四处**

主窗 `paint_bar` / `paint_rail` / `paint_path`；查看器 `paint_bar` + 导航箭头（箭头悬停改走 `state(Hover)`，不再是那笔白色掺 14%）；编辑器左栏 + 工具栏。

路径栏的缩放刻度**保持只读**：`−` / `+` 走 `Item`，中间刻度只画不登记。

- [ ] **Step 5: 检查点**

`cargo build --release`；悬停/按下录像；气泡只在底坞、标题胶囊、路径栏出现；左栏和编辑窗菜单不冒泡；路径栏四档当前项只提亮不铺底。

---

### Task 10: 对话框与浮层外壳

**Files:**
- Create: `ui/dialog.rs`
- Modify: `ui/mod.rs`
- Modify: `bin/browse.rs` 的对话框绘制与命中登记（`D_TITLEBAR`、`dlg_btns`、`open_dlg` 那套）、两层模态的命中判定
- Modify: `editor.rs` 的浮层面板（`D_TITLEBAR`、`D_CLOSE`、退出确认那三颗钮）
- Modify: `refwin.rs` 的说明卡（"知道了"那一颗）

**Interfaces:**
- Consumes: `ui::paint_gdi::paint`、`ui::control::{Ui, Role, Variant}`、`ui::field`、`glass`、`ui::tokens::DLG_BTN_H`
- Produces:
  - `ui::dialog::{draw_frame, draw_titlebar, draw_close, draw_btn_row}`
  - 标题条高度、✕ 的摆位、按钮排的间距**只在这一处**——现在主窗对话框、编辑窗浮层、画布说明卡各自写了一份 ✕ 和一条标题条
  - `draw_btn_row` 固定钮高 30、圆角 `Element`、主行动钮走 `Variant::Primary`
  - 两层模态（确认框压在设置窗上）由 `Ui` 的表尾优先保证，`hit()` 天然只认最上层

- [ ] **Step 1: 写失败测试**

```rust
#[test]
fn titlebar_is_dragable_and_close_is_its_own_hit() {
    let mut ui = Ui::new();
    let bar = RECT { left: 0, top: 0, right: 400, bottom: 34 };
    draw_titlebar_reg(&mut ui, bar, State::default());       // 只登记，不断言像素
    assert_eq!(ui.hit(10, 10), Some(ID_TITLEBAR));            // 标题条本体 = 可拖
    assert_ne!(ui.hit(380, 10), Some(ID_TITLEBAR));           // 右上角那枚 ✕ 不吞进整条
    assert_eq!(ui.hit(380, 10), Some(ID_CLOSE));
}

#[test]
fn btn_row_is_30_tall_and_primary_is_last() {
    let tk = Tokens::new(1.0);
    let row = btn_rects(400, 2, &tk);                         // 两颗钮
    assert_eq!(row[0].bottom - row[0].top, DLG_BTN_H);        // 30
    assert_eq!(row.len(), 2);
}
```

- [ ] **Step 2: 运行测试，确认失败**

Run: `cargo test --lib ui::dialog`
Expected: FAIL，模块不存在。

- [ ] **Step 3: 实现 `ui/dialog.rs`**

要点：标题条底走 `glass::surface(...)` 这一个入口（§4.9 三个数，**不再传 `GlassAlpha` 浓度档**——那个枚举按定案作废）；✕ 用 `Role::IconButton` + `Variant::Ghost`，**关闭不铺红**，与别处悬停同一档，只靠图标和位置区分；`D_TITLEBAR` 的命中登记进 `Ui`，拖动仍由窗口的 `WM_LBUTTONDOWN` 起，但**坐标判定改问 `ui.hit()`**，不再各处重算。

- [ ] **Step 4: 迁移三处宿主**

主窗 13 种 `DlgKind`、编辑窗 10 种 `PK`（含"保存更改"那颗关闭前确认）、画布说明卡。每迁一种就打开看一眼：标题条能不能拖、✕ 能不能点、按钮排有没有变成 30 高。

- [ ] **Step 5: 检查点**

Run: `cargo build --release`
Expected: 通过；对话框整窗重绘仍在预算 ≤ 16 ms 内；确认框压在设置窗上时只有上层响应。

---

### Task 11: 行 / 格子 / 四套滚动条 / 表头 / 三角 / 分隔条

**Files:**
- Create: `ui/list.rs`
- Modify: `ui/mod.rs`
- Modify: `bin/browse.rs` 的树行与类别行绘制、格子绘制那一大块、`detail_head`（详细资料列头条）、`band_pick` 之外的行命中重算处 `tree_hot_at`、三套滚动条 `tree_sb` / `grid_sb` / `conv_sb`、以图搜图结果那条迷你条、三态勾选 `CheckState`、格右上角多选勾与类别 pin
- Modify: `viewer.rs` 的列表模式（若有）

**Interfaces:**
- Consumes: `ui::control::Ui`、`ui::paint_gdi`、`ui::tokens`
- Produces:
  - `ui::list::{draw_row, draw_header, draw_expander, draw_splitter, draw_checkbox3, draw_scrollbar, thumb_rect}`
  - `draw_row(hdc, ui, tk, skin, rect, state, indent, icon, text, sub)`
  - `draw_header(hdc, ui, tk, skin, cols, hot_col, sort) -> Option<usize>` —— 列头条：悬停档、排序箭头 `▲▼`、列边界抓手都登记命中
  - `draw_expander(hdc, ui, tk, skin, r, open, hover)` —— 树与类别那两处的 ▸▾，独立命中
  - `draw_splitter(ui, tk, r, hover)` —— 栏宽分隔条：**常态不铺底**，命中带固定 8 物理像素，悬停才淡显一条
  - `draw_checkbox3(..., Check3::{Off, On, Part})` —— 半选那一态不再另起一支色
  - `draw_scrollbar(hdc, ui, tk, skin, track, thumb, hover, pressed)`
  - `thumb_rect(track: RECT, pos: i32, view_h: i32, total_h: i32) -> RECT` —— `pos` 是当前滚动位置，`view_h/total_h` 是可视高度与内容总高

- [ ] **Step 1: 写失败测试**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::RECT;

    fn track() -> RECT {
        RECT { left: 0, top: 10, right: 8, bottom: 110 } // 高 100
    }

    #[test]
    fn thumb_stays_inside_track() {
        let t = track();
        let top = thumb_rect(t, 0, 50, 100);
        assert_eq!(top.top, 10);
        assert!(top.bottom <= 110);

        let bot = thumb_rect(t, 50, 50, 100);
        assert!(bot.top >= 10);
        assert_eq!(bot.bottom, 110);
    }

    #[test]
    fn thumb_never_shorter_than_min() {
        let t = track();
        let th = thumb_rect(t, 0, 10, 10_000);
        assert!(th.bottom - th.top >= 24);
    }
}
```

- [ ] **Step 2: 运行测试，确认失败**

Run: `cargo test --lib ui::list`
Expected: FAIL。

- [ ] **Step 3: 实现行、格子、滚动条**

颜色一律经 `ui::palette` 的角色方法问（`surface` / `text` / `icon` / `border` / `state` / `accent`），不读槽名——定案后 `hov` / `prs` / `sel` / `ink_off` 都不再是皮肤键（Task 5 定方法，Task 7 换方法右侧）：

- 树行、列表行：悬停 = 掺色阶梯上一档（不再"主色掺 10% + 一圈细框"），按下 = 再上一档 + 下沉 1px，选中 = 强调那两支之一，圆角 `Element`。
- 缩略图格：上浮 3px + 影深 10→18 保留；悬停、按下、选中同上；格右上角多选勾与左上角 pin 走中性档。
- 滚动条：统一宽度、`Element` 圆角、悬停走同一档、拖动再上一档。

- [ ] **Step 4: 表头列、展开三角、分隔条、半选**

- `detail_head`：列头条改 `draw_header`，悬停那根竖线走强调色，点列排序与拖列边界（`col_drag`）都由它登记命中；排序箭头 `▲▼` 颜色跟字色。
- 树与类别的 ▸▾ 改 `draw_expander`：独立命中，不再"整行一点就折叠"。
- 右栏分隔条 `spo` 改 `draw_splitter`，**保持不画**（那条缝就是把手），命中带固定 8 物理像素；125% / 150% 各量一次拖得动。
- 三态勾选的半选改 `draw_checkbox3` 的 `Part` 态，横杠颜色与勾同一支，不另开色。
- **顺手删死代码**：左栏 `spv`、树–预览 `sph` 这两条恒赋零面积的分隔条连同它们的命中判定一起删；删前用 `cargo build` 的告警确认没有引用。

- [ ] **Step 5: 迁移四套滚动条**

`tree_sb`、`grid_sb`、`conv_sb` **加上以图搜图结果那条迷你条**（它先前没被统计，轨道用 `veil` 铺、拇指实心填，跟前三套算法都不同）全部改调 `draw_scrollbar`，删除各自的拇指计算副本。`veil` 这时已由 Task 7 收进 `glass`，这里不许再自带 alpha。

- [ ] **Step 6: 检查点**

Run: `cargo build --release`
Expected: 通过。**滚动仍要逐像素对基线**（这一步不改观感）：大目录滚动单帧 ≤ Task 1 记下的四项预算，悬停高亮不闪、不残影；框选、拖拽、双击、列排序、拖列宽、点三角展开、拖右栏宽度——每个的命中与可见位置一致。

---

### Task 12: 临时覆盖层与状态件

这批是第一轮盘点整类漏掉的，共同点是**画在窗口上、但不该被点**，所以它们必须和控件层分开，否则 `Ui::hit()` 会把它们当成可点件。

**Files:**
- Modify: `ui/list.rs`（`Overlay` / `Progress` 两类落笔处）
- Modify: `bin/browse.rs` 的框选 `band` 绘制与 `band_pick`、拖放高亮 `Hl{Grid, Tree, Here}` 三处、整窗提示纱 `veil(... skin.flash ...)` 与 `FLASH_MS` 心跳、转换页页脚进度条与停止钮 `C_STOP`、缩略图未就绪的 `wait_band()` / `shimmer_t`、扫描名单与文件关联那几处的分组标题条、格右上角多选勾与类别 pin
- Modify: `viewer.rs` 的画布框选放大选框、`editor.rs` 的裁剪压暗层与三等分线

**Interfaces:**
- Produces:
  - `ui::list::overlay_rect(hdc, r, role, color_role)` —— 只描边不铺底，**不进 `Ui::add`**
  - `ui::list::progress(hdc, tk, track, done, total)` —— 只读，不登记命中
  - `ui::list::pending_band(hdc, tk, cell, t)` —— 未就绪占位，节拍取 `anim::MOTION`，`MOTION = 0` 时静止不闪
  - `ui::list::section_title(hdc, tk, skin, r, text)` —— 分组标题一条实现
  - `ui::list::check_mark(...)` / `pin(...)` —— 多选勾与 pin，颜色走中性档

- [ ] **Step 1: 写失败测试**

```rust
#[test]
fn overlay_and_progress_are_not_hit_registered() {
    let mut ui = Ui::new();
    draw_overlay(&mut ui, RECT { left: 0, top: 0, right: 50, bottom: 50 });
    draw_progress(&mut ui, RECT { left: 0, top: 60, right: 50, bottom: 63 }, 3, 10);
    assert!(ui.controls.is_empty(), "覆盖层与只读进度条不许登记命中");
}

#[test]
fn pending_band_freezes_when_motion_is_zero() {
    assert_eq!(band_t(0.0, 0.5), band_t(0.0, 9.0), "关掉动效后占位带不能继续自转");
}
```

- [ ] **Step 2: 运行测试，确认失败**

Run: `cargo test --lib ui::list`
Expected: FAIL，函数不存在。

- [ ] **Step 3: 实现并迁移**

三类覆盖层各自的颜色改成问角色（提示纱那一支写死的暗绿 `0x1a2010` 从代码里消失，由磨砂的明暗 + 颜色表达，见 Task 7）；进度条与停止钮分离——条是只读、钮是普通按钮（高 30）；百分比继续走状态栏文字，**不新增控件**；拖放三处高亮并成一个函数按落点选档。

- [ ] **Step 4: 检查点**

Run: `cargo build --release`
Expected: 通过。滚 10,000 张目录复测四项预算（滚动单帧仍 ≤ 16.7 ms）；关掉动效（`MOTION = 0`）后占位带静止不闪；框选、拖放、提示纱三处都不吃点击——在它们覆盖的位置上点一下，应该点到底下的格子或树行。

---

### Task 13: 查看器 / 编辑器 / 画布 / 绳 / 悬浮图剩余控件

**Files:**
- Modify: `viewer.rs` 的 `paint_bar`（底坞）、`paint_nav`（两枚导航箭头）、`paint_image`（画布框选放大那层选框）——**`paint_status` 是带 `#[allow(dead_code)]` 的废弃函数，不要动它、也不要"顺手迁过去"**
- Modify: `editor.rs` 的 `paint_pop`（弹层）与 `paint`（工具栏、8 个参数页的滑条与数值、裁剪压暗层与三等分线都在这一个函数里，改之前先在里面定位到每一块）
- Modify: `refwin.rs` 的 `paint_strip`（标题条与关闭钮、透明度滑条）、`paint_menu`（右键菜单，Task 8 已接 `draw_panel`，这里补滑条与钮）、`paint_intro`（引导卡与"知道了"钮）
- Modify: `line.rs`（卡片壳）
- Modify: `floatwin.rs:500-560`

**Interfaces:**
- Consumes: `ui::{bar, menu, field, paint_gdi, control}`
- Produces: 无新接口；只做调用替换。

- [ ] **Step 1: 替换查看器控件**

底坞、导航箭头、状态栏：底坞走 `ui::bar::draw_items`；箭头悬停改问 `state(Hover)`（不再是那笔白色掺 14%）；状态栏用 `Role::Status`，不登记命中。

- [ ] **Step 2: 替换编辑器控件**

工具栏、左栏、8 个参数页的滑条与数值、对话框按钮（高 30、圆角 12）、勾选框（圆角按半高钳制）。

`editor.rs` 里 16 个滑条的**拖动位置**改调 `ui::control::slider_x` / `slider_value_at`，不再自己算 `x / w`；2 个可键入数字框（调整大小宽/高）走 `ui::field`；16 个只读读数保持文本，只用 `numeric_step` 处理滚轮步进（如果有）。

- [ ] **Step 3: 替换画布控件**

标题条、关闭钮（悬停 `state(Hover)`，不铺红）、透明度滑条（悬停加粗、拖动走 `state(Pressed)`；它调的是 §4.9 那三个数里的明暗，不再调浓度档）、右键菜单（已在 Task 8）、说明卡按钮（`Role::Button`）。`refwin.rs` 的打开/关闭钮与缩放条同批换掉。

- [ ] **Step 4: 绳与悬浮图**

`line.rs` 只换卡片壳圆角（`Frame`）和悬停放大时长（`MOTION`）；`floatwin.rs` 关闭钮走 `Role::IconButton`，右键系统菜单保持现状（明确例外）。

- [ ] **Step 5: 焦点环收口**

所有 `Ui` 控件补 `focus` 置位：`Tab` 在可聚焦控件间移动，`Alt` 打开菜单，`Esc` 关弹层。焦点环只在 `focus && !disabled` 时画（`State::ring()`），鼠标点击不产生焦点环。

- [ ] **Step 6: 检查点**

四扇窗各拍 3 态（静止/悬停/按下）；键盘 Tab 焦点可见；绳和悬浮图手感不回退。

---

### Task 14: 边缘缩放与八向抓手收口（`ui::resize`）

"把窗口或图块拖大"这件事现在有五份实现：主窗自己报边、编辑窗自己报八向、画布自己报边还另挂 `WS_THICKFRAME`、悬浮图没有窗口级只能自算边缘、查看窗干脆用系统原生框。抓手那三处（画布图块八向、悬浮图八向、编辑窗裁剪框）又各写一遍。**这一层不收，改一处全软件同步在缩放这块就是空的。**

**Files:**
- Create: `ui/resize.rs`
- Modify: `ui/mod.rs`
- Modify: `bin/browse.rs` 的 `WM_NCHITTEST` 分支
- Modify: `editor.rs` 的 `WM_NCHITTEST` 分支（八向那一段）
- Modify: `refwin.rs` 的 `WM_NCHITTEST` 分支 + `grip_at()` + `apply_resize()`
- Modify: `floatwin.rs` 的 `grip_at()` + `apply_resize()`
- 登记为例外：`viewer.rs` 保持系统 `WS_OVERLAPPEDWINDOW`，不改自绘（改了要重做边框、最大化、Aero Snap 一整套，不在这次范围）

**Interfaces:**
- Produces:
  - `ui::resize::{Edge, edge_hit, grip_cursor, grip_size}`
  - `edge_hit(client: &RECT, pt: (i32, i32), tk: &Tokens) -> Option<Edge>` —— 边框厚度取 `Tokens`，八向判定只这一处
  - `grip_cursor(Edge) -> HCURSOR` —— 双向箭头光标一张表，画布与悬浮图共用
  - 边界的边角重叠优先规则（右下角优先给 `BottomRight`）在这一处定，不再各写各的 `if`

- [ ] **Step 1: 写失败测试**

```rust
#[test]
fn corners_win_over_edges() {
    let c = RECT { left: 0, top: 0, right: 800, bottom: 600 };
    let tk = Tokens::new(1.0);
    assert_eq!(edge_hit(&c, (797, 597), &tk), Some(Edge::BottomRight));
    assert_eq!(edge_hit(&c, (799, 300), &tk), Some(Edge::Right));
    assert_eq!(edge_hit(&c, (400, 300), &tk), None, "客户区中间不许报边");
}

#[test]
fn edge_band_scales_with_dpi() {
    let c = RECT { left: 0, top: 0, right: 800, bottom: 600 };
    let far = edge_hit(&c, (792, 300), &Tokens::new(1.0));
    let near = edge_hit(&c, (792, 300), &Tokens::new(1.5));
    assert!(near.is_some(), "150% 下 8 物理像素这条带不许缩到拖不动");
    assert!(far.is_none() || near.is_some());
}
```

- [ ] **Step 2: 运行测试，确认失败**

Run: `cargo test --lib ui::resize`
Expected: FAIL，模块不存在。

- [ ] **Step 3: 实现 `ui/resize.rs`**

边框厚度、边角判定、光标映射三件事只在这里。`Edge` 与画布/悬浮图现有的 `Grip` 合并成一套，`grip_at()` 那两份副本删除（门禁里已经有 `fn grip_at` 这条规则盯着）。

- [ ] **Step 4: 三处 `WM_NCHITTEST` 改为只调 `edge_hit`**

窗口各自保留消息分支本身（`HTCAPTION`、`HTCLIENT` 这些还是窗口的事），但**边角判定和返回 `HT*` 的表**必须出自 `ui::resize`。画布那处 `WS_THICKFRAME` 与自报边并存是重复能力，留自报、把样式位摘掉。

- [ ] **Step 5: 检查点**

Run: `cargo build --release`
Expected: 通过。125% 与 150% 各拖一次五扇窗的四边四角；画布图块八向、悬浮图八向手感不回退；`ui_gate.py` 里 `HT*` 与 `fn grip_at` 两条命中数为 0（`ui/resize.rs` 自身除外）。

---

### Task 15: 视觉收口

**Files:**
- Modify: `ui/tokens.rs`、`ui/paint_gdi.rs`、`ui/field.rs`、`ui/bar.rs`、`ui/list.rs`、`ui/menu.rs`
- Modify: 四个窗口里剩余的几何常量

**Interfaces:** 无新接口。

- [ ] **Step 1: 量一遍全软件圆角**

用截图逐处量：所有框架类必须 20，所有元素类必须 12，勾选框/胶囊按半高。把不在两档内的位置改回 `Tokens::radius`。

- [ ] **Step 2: 量一遍按钮与输入框高度**

对话框按钮全部 30；输入框/目录框/数字框全部 28。用 `ui_gate.py` 的 `--measure` 模式（Task 1 脚本扩展）输出偏差清单。

- [ ] **Step 3: 统一悬停与按下**

用 `python work/qc/mouse_probe.py` 扫过每个可点控件，截图对比：悬停必须落到同一个 `state(Hover)` 档（**七类控件七张图，色值只许一个**）；按下必须走到 `state(Pressed)` + 下沉 1px；禁用不响应。

- [ ] **Step 4: 检查点**

`cargo build --release`；`ui_gate.py` 退出码 0。**"24 套皮肤逐套截图"这一项按定案取消**——老 `.skin` 内容整套作废、Task 16 才重定键表，拿它们跑矩阵等于验一份正要废掉的东西。这一步改验**三支不同 `accent` 的临时皮肤**（绿 / 蓝 / 橙各一支）：深一档、淡染、焦点环、选中底必须全自动跟着换，界面里不许出现旧色残留，也不许出现"比主题色更亮"的那一档。

---

### Task 16: 皮肤文件重定 + 皮肤设置页同步

这一步是整件事的落点：**统一接口是为了皮肤能覆盖**。到这一步，前面收进 `Tokens` / `glass` / `ui::*` 的每一个数都要在皮肤文件里有同名键、在设置页里有入口，否则等于白收。

**Files:**
- Modify: `theme.rs`（`Skin` 结构、解析、`Skin::checked()`、`glass_skin()` 的默认值）
- Modify: `ui/tokens.rs`（档位默认值留在这里，但**从此读皮肤覆盖值**：`radius_*` / `space_*` / `size_*` / `icon_*` / `bar_h` / `dlg_btn_h` / `field_h` 有键就用键，没键用默认。`Tokens::new(k)` 签名不变，多接一个已解析的 `&Skin`）
- Modify: `ui/palette.rs`（`base` 从"临时读 `win`"换成真键；`state()` / `border()` / `icon()` 的右侧改问 `tint(base, mix_with, T几)`，方法名与调用点一行不动）
- Modify: `builtin.skin`（老内容整套作废，按新键表重写一份默认）
- Modify: `bin/browse.rs` 的皮肤设置对话框（配色页、字体页两块）
- Modify: `bin/skin.rs`（那个逐皮肤画迷你预览的工具要跟着新键跑）

**键表**（与 §3.9 一一对应，皮肤写基准，派生的不占键）：

| 组 | 键 |
| --- | --- |
| 基准色 | `base`、`accent`、`mix_with`（**只此一支**掺色基准） |
| 掺色阶梯 | `tint_t1` … `tint_t5` |
| 磨玻璃 | `glass_dark`、`glass_tint`（模糊半径仍读注册表，不进皮肤） |
| 圆角 | `radius_frame`、`radius_element` |
| 间距 | `space_t1` … `space_t7` |
| 控件高 | `size_t1` … `size_t5`、`dlg_btn_h`、`field_h`、`bar_h` |
| 图标 | `icon_t1` … `icon_t4` |
| 字 | 十块版块的字号键保留；`acc_ink` 退掉 |
| 动效 | `motion`（0 = 关掉全部动效） |

- [ ] **Step 1: 把老键全部退场**

`sel`、`sel_ink`、`hov`、`prs`、`focus`、`acc_soft`、`mark`、`flash`、`bar_ink[7]`、`surface`、`chrome_hi`、`pane_head`、`grid`、`line`、`line_soft`、`inv`、`dim`、`off` 这些槽从皮肤文件里取消——它们要么由 `base` + 阶梯现算，要么由 `accent` 现算。**不做兼容读取**：读到就忽略并提示，不映射、不换算。老的 24 套皮肤不用管，它们本来就是这个改造要吃掉的包袱。

- [ ] **Step 2: 解析与校验跟着改**

缺键回代码默认、数值限幅、未知键忽略并打印一行提示。`Skin::checked()` 的规则表按新键重写。

- [ ] **Step 3: 配色页改成只给基准**

页面上从"三十来支色块逐个调"改成：**基准三支**（界面底、主题色、掺色那一支）+ **阶梯五档滑条** + **磨玻璃两支**（明暗、颜色）+ 主题色加深那一档只给"加深多少"一个滑条，**不给独立色块**。原来那一整排各自独立的色块（尤其 `focus`、`acc_soft`、`mark`、`flash`）从页上删掉。

- [ ] **Step 4: 字体页删一处、加一处**

十块版块的字号与字重保留；压在主题色上的字色不再让人调，改由对比度自动挑（`accent` 往 `base` 掺），页上那枚色块删掉。

- [ ] **Step 5: 尺寸类给一个入口**

圆角两档、控件高档位、图标档、动效时长——这些现在只在代码里，页上要有对应控件，否则"皮肤能改"是空的。控件本身用这次做出来的 `ui::slider` / `ui::field` / `ui::dialog`，正好自证可用。

- [ ] **Step 6: 检查点**

Run: `cargo build --release`
Expected: 通过。**逐键验收**：每个新键改一个明显不同的值 → 存盘 → 重载 → 截图，确认真的生效；再反向对一遍"设置页上每个控件对应哪个键"。两边对不齐就是还有东西没统一，回前面补，不许在这里放过。

---

### Task 17: 门禁与文档

**Files:**
- Modify: `work/qc/ui_gate.py`
- Create: `ui/README.md`
- Modify: `README.md`（外观章节）
- Modify: `docs/superpowers/specs/2026-11-03-ui-unification-design.md`（若实现与设计有偏差，回写）

**Interfaces:**
- Produces: `ui_gate.py` 默认模式退出码 1 = 有违规，0 = 干净。

- [ ] **Step 1: 打开门禁**

把 Task 1 的 `--report` 改为默认阻断：七个窗口文件命中 Task 1 里那**十条** `FORBIDDEN`（写死颜色 / `AlphaBlend` / 原生 `EDIT` / `DUR_` / `veil` / `glass::rad` / `REF_` / `HT*` / `fn grip_at` / **绕过 `ui::palette` 直接读退场色槽**）即失败，另加两条：三支红（`ff6363`、`ffb0b0`、`c0392b`）与**第二支掺色基准**（同一处既掺白又掺黑）出现即失败。白名单只有探针与调试代码，逐行放行，不许整文件豁免。

- [ ] **Step 2: 跑门禁**

Run: `python work/qc/ui_gate.py`
Expected: 退出码 0，输出 "clean"。

- [ ] **Step 3: 写 `ui/README.md`**

内容：控件清单、令牌表（两档圆角、间距、尺寸、`MOTION`）、如何加新控件、如何加新主题色、如何加新动效、唯一入口规则。

- [ ] **Step 4: 更新 README 外观章节**

写清：全软件只有两种圆角、一种悬停色、一种透明度、一个动效时长。

- [ ] **Step 5: 最终检查点**

Run: `cargo build --release`；`cargo test --lib`；`python work/qc/ui_gate.py`
Expected: 全部通过；主窗/查看器/编辑器/画布各一张最终截图存 `work/qc/ui_final/`。

---

## 附：任务依赖

```
Task 1 ─┬─ Task 2（令牌）─┐
        └─ Task 3（动效）─┴─ Task 4（状态机）─ Task 5（后端）
                                                    │
        ┌───────────────────────────────────────────┤
        │  以下可并行：                              │
        │  Task 6 输入框   Task 7 颜色与磨玻璃      │
        │  Task 8 菜单+像素后端   Task 9 栏与路径栏 │
        │  Task 10 对话框壳      Task 11 行与格子   │
        │  Task 12 覆盖层        Task 14 边缘缩放   │
        └───────────────────────────┬───────────────┘
                                    │
                     Task 13（其余四窗剩余控件）
                                    │
                     Task 15（视觉收口，数值要他点头）
                                    │
                     Task 16（皮肤文件重定 + 设置页同步）
                                    │
                     Task 17（门禁与文档）
```

- Task 2 与 Task 3 互不依赖，可并行；Task 4 要等两者都完（`Role` 反推曲线要用 MotionRole，几何要用 Tokens）。
- Task 6 / 7 / 8 / 9 / 10 / 11 / 12 / 14 都只依赖 Task 5 的 `paint_gdi` + `palette`（角色方法是取色唯一入口）与 Task 4 的 `Ui`，彼此独立，可并行。
- Task 7 会改到皮肤结构与 `glass`，与 Task 6（输入框底色走 `surface_color`）有接口约定：**先合 Task 7 的键表，再合 Task 6 的底色调用**，反了要回改。
- Task 13 依赖 6–12 与 14 全部完成。
- Task 16 必须在 Task 15 之后：数值还没定就往皮肤文件里开放键，等于把半成品尺寸固化进皮肤。
- Task 17 必须最后。

---

## 附 A：动效白名单

全软件只做下面五类动效。表里没有的效果默认不做；要加，先按“每帧重算多少像素”评估成本，并复测四项性能预算。

| 效果 | 实现方式 | 时长 | 允许位置 |
| --- | --- | --- | --- |
| 悬停 / 选中 / 按下 | 颜色过渡，`State::fill()` | `MOTION` | 所有可交互控件 |
| 弹层出现 | 淡入 + 上移 4px | `MOTION` | 菜单、右键菜单、提示气泡 |
| 面板展开 / 收起 | 位移 + 淡入 | `MOTION` | 左栏、底坞、详情栏 |
| 卡片上浮 | 位移 3px + 阴影加深 | `MOTION` | 缩略图格 |
| 翻面 | 上/下栏 180° | `MOTION` | 主页 ⇄ 查看模式 |

**按下反馈固定**：底换到 `state(Pressed)` 那一档 + 内容下沉 1px + 图标缩 0.97，不加回弹。

### A.1 可行性分级

判断标准只有一条：**这个效果每帧要重算多少像素？**

| 效果类型 | GDI 成本 | 结论 |
| --- | --- | --- |
| 颜色 / 透明度过渡 | 极低 | ✅ 直接做 |
| 位移、缩放、上浮 1–3px | 低 | ✅ 做；图标/文字用预生成位图，不每帧缩放 |
| 圆角面板展开 / 收起 | 中 | ✅ 做；配脏区 + 缓存位图 |
| 淡入淡出、交叉溶解 | 低–中 | ✅ 两张烘焙位图互叠 |
| 弹簧 / 惯性 / 回弹 | 低（纯数学） | ✅ `step_t` + bezier 够用 |
| 鼠标跟随光晕 / 高光 | 中 | ⚠️ 只在小区域做，或烘焙渐变位图平移 |
| 整块背景实时模糊动画 | 高 | ❌ 60fps 做不到；用两档烘焙模糊交叉淡入代替 |
| 液体玻璃折射 / 镜面变形 | 极高 | ❌ 需 shader；最多用静态高光近似 |
| 背景视差 / 动态渐变 | 高 | ❌ 每帧全屏重算，不值 |
| 粒子 / 流光 / 扫光 | 高 | ❌ 工具软件里也不合适 |

一句话：**状态过渡都能做，每帧重算大面积的物理效果基本不能做。**

### A.2 开源动效怎么用

- 只抄**参数**（时长、曲线、位移距离、阴影变化），不抄实现。
- 网页/Figma 的玻璃动效，先过 A.1 分级；`liquid glass`、大面积实时模糊一律不落地。
- 所有时长统一 `anim::MOTION`；曲线只用 `ease_css` / `ease_rail` 两支。

---

## 附 B：渲染后端边界与 GDI+ 后置条件

### B.1 本计划的边界

- 全程使用现有 **GDI**，不引入新渲染后端。
- 不做：GDI+、Direct2D、Skia、egui/Slint、WebView2。
- 理由：缩略图滚动单帧 15.8 ms，距 60fps 只剩 0.9 ms；当前观感差距主要来自圆角/颜色/间距不统一，不来自抗锯齿。换后端会先失去 `ScrollDC` 条带复用与位图缓存，收益小于风险。

### B.2 GDI+ 现在不加

不在 Task 1–17 里。原因：

1. **进不了滚动路径**：GDI+ 的路径填充和渐变是 CPU 抗锯齿，滚动时用它会直接顶穿 16.7 ms。
2. **文字和渐变更慢**：GDI 的 ClearType 已经很好，换成 GDI+ 绘制反而可能变糊、变慢。
3. **当前瓶颈不在这**：六种圆角、三种绿、菜单行铺主色，这些是令牌和状态机的问题，GDI+ 一个都解决不了。
4. **有初始化成本**：`GdiplusStartup` / `GdiplusShutdown`、`GdiplusStartupInput`，还要和现有 HDC 混用，出错面变大。

### B.3 什么情况下才回头加

Task 15 视觉收口之后，如果同时满足下面三条，再做一次**限时一天的 spike**：

1. 125% 和 150% 截图里，圆角弧、斜线、细圈在 **3 处以上**明显锯齿；
2. 这些位置都属于**静态面**（对话框、菜单、按钮），不在滚动路径；
3. 预烘焙成位图后，仍无法接受边缘质量。

Spike 范围硬限制：

- 只允许 `Win32_Graphics_GdiPlus` feature，只在**静态面**调用；
- 结果必须预烘焙成位图，滚动路径仍然零 GDI+；
- 复测四项预算，滚动单帧涨幅 **> 0.3 ms 即放弃**；
- 失败就删代码，不留半套。

### B.4 Direct2D / 换框架

明确不做，除非出现“必须动画时实时模糊”这类硬需求。即使到时要做，也只用 `ID2D1DCRenderTarget::BindDC` **逐块接入**，不整窗重写。换框架（egui/Slint/WebView2）会同时失去低内存、快滚动、无依赖三个优势，不作为候选。
