# 三个 HTML 版面 → 三套 `.skin`

对象是两份附件里的 3 个版面（`看图台_依据版.html` 的「依据版」、`两版式_含动效.html` 的「A·深·浮级」「B·浅·案纸」）。
下面先把 CSS 里实际写的值抄下来（不取近似、不凭感觉），再写清哪些键能表达、哪些表达不了。

## 1. 版面规格（原文件里的实际 CSS 值）

### 1.1 看图台·依据版（`看图台_依据版.html`）

| 项 | 实际值 |
| --- | --- |
| 基色 | `--wall:#0d1014` `--wall2:#0a0d10` `--rule:#1e242c` `--rule2:#2b333d` |
| 文字 | `--ink:#eef1f4` `--ink2:#96a2ae` `--ink3:#616c78` |
| 主题色 | `--acc:#c8f050`，主题色上的字 `--accInk:#0d1206` |
| 字族 | `"Segoe UI","Microsoft YaHei UI",sans-serif`；展示字 `Bahnschrift,Segoe UI Semibold`（700）；等宽 `Consolas` |
| 字号 | 正文 13；面包屑 12.5；分区标题 11（700）；格子标题 11；详情 11.5；菜单 12.5；状态栏 11 |
| 圆角 | `sortb/nav/dens/iin` 8；`fmt` 9；`menu/go` 12；`wb` 7；`ck` 6；`hint` 6；`sizer` 999（胶囊）；`strip u` 3；`track` 2；抽屉 `how` 10 |
| 描边 | 分区线 1px；勾选框 1.5px；选中格 2px |
| 半透明 | `hint` `rgba(10,13,16,.72)`；格子标题压条 `linear-gradient(transparent, rgba(6,8,10,.9))`；没有磨砂 |
| 阴影 | 只有弹出菜单：`0 24px 50px -22px #000` |
| 高度 | 顶带 50；左栏 62；右栏 342；底坞 46；右栏页签 44 |
| 卡片 | 网格 `minmax(150px,1fr)`、缝 3；卡片缩略区按 62% 高；卡片本身无圆角、底色 `#000` |

### 1.2 版式 A · 深·浮级（`两版式_含动效.html` 的 `.A`）

| 项 | 实际值 |
| --- | --- |
| 基色 | `--bg:#0a0c0f`；`--pane:rgba(255,255,255,.055)`；`--edge:rgba(255,255,255,.11)`；`--hair:rgba(255,255,255,.07)`；`--ctl:rgba(255,255,255,.05)`；`--segOn:rgba(255,255,255,.15)`；`--card:#12151a`；`--cap:rgba(8,10,13,.86)` |
| 文字 | `--ink:#e9edf2` `--ink2:#9aa5b0` `--ink3:#65707b` |
| 主题色 | `--acc:#c8f050`，主题色上的字 `--accInk:#0a0c0f` |
| 字族 | 同 1.1；正文 13 |
| 字号 | 11 / 11.5 / 12 / 13 四档；标题 700 |
| 圆角 | 顶条·`wb`·底坞 999（胶囊）；`rail`·`insp` 20；`rk`·`tabs` 12；`go`·`menu` 14；`fmt` 10；`in`·`seg3` 9；`mi`·`tabs u` 8；`ck` 5 |
| 描边 | 浮片 1px `--edge`；发丝线 1px `--hair` |
| 半透明 / 磨砂 | 浮片是 `backdrop-filter: blur(26px) saturate(170%)` + 5.5% 白纱；菜单 `blur(30px) saturate(180%)`；卡片标题压条 `rgba(8,10,13,.86)` |
| 阴影 | `--sh:0 22px 44px -22px rgba(0,0,0,.95)`；`--shSoft:0 16px 34px -20px .90`；`--cardSh:0 10px 26px -16px .90`；`--cardShHi:0 20px 38px -16px .96` |
| 布局 | 顶条 `left:92 top:16 940×48`；`wb right:16 176×48`；`rail left:16 top:80 bottom:80 w60 radius20`；`grid left:92 right:378 top:80 bottom:78 gap16 minmax(232px,1fr) rows198`；`insp right:16 top:80 bottom:16 w346`；`dock h44 bottom:16`；页签 `u` 高 30 |
| 控件高 | `fmt u` 34；`row` 34；`in` 32；`ck` 28（勾选框 18）；`go` 46 |

### 1.3 版式 B · 浅·案纸（`.B`）

| 项 | 实际值 |
| --- | --- |
| 基色 | `--bg:#f4f5f7`；`--bar:#fff`；`--line:#e3e6eb`；`--wash:#f7f8fa`；`--ctl:#f2f4f6`；`--segOn:#e9edf1`；`--card:#fff` |
| 文字 | `--ink:#171b21` `--ink2:#4c555f` `--ink3:#8a929b` |
| 主题色 | `--acc:#b4530f`（赭橙），主题色上的字 `#fff` |
| 字号 | 11 / 12 / 12.5 / 13；分区标题 700 |
| 圆角 | `srch/rk/menu` 8；`segv/wbtn/dk/seg3` 7；`fmt/in/go` 6；`mi` 5；`ck` 4 |
| 描边 | 1px `--line`；活动页签下划线 2px |
| 半透明 / 磨砂 | **无**。设计明确「零磨砂零浮片」，卡片、菜单、按钮都是实底 |
| 阴影 | `--cardSh:0 2px 6px -3px rgba(20,26,34,.22)`；悬停 `0 10px 20px -8px .30` |
| 布局 | 顶条全宽 h52，只有底边线；`rail w58 top:52 bottom:44`；`grid left:58 right:360 top:52 bottom:44 padding:20 24 gap:20 minmax(214px,1fr) rows214`；`insp w360`；`dock 全宽 h44`；页签 h44 |
| 控件高 | `fmt` 36；`row` 36；`in` 34；`ck` 30（勾选框 18）；`go` 44 |

## 2. 落成哪三套皮肤

| 中文名 | 文件 | order | 设计意图（一句） |
| --- | --- | --- | --- |
| 看图台·依据版 | `resources/skins/皮肤/深色/看图台·依据版.skin` | 35 | 把整面墙压成一块最暗底板，只靠 1px 结构线和一支亮柠檬分层，缩略图无圆角无投影，像一块依据板。 |
| 浮光·深空浮片 | `resources/skins/皮肤/深色/浮光·深空浮片.skin` | 36 | 深空底上把顶条/左右栏/底坞做成浮起的磨砂玻璃片，靠 11% 亮边与投影分区，像浮在照片上方的取景器。 |
| 案纸·赭橙 | `resources/skins/皮肤/浅色/案纸·赭橙.skin` | 37 | 浅灰桌面上铺白色实底卡片，浮片不磨砂只留 1px 浅边和轻投影，唯一彩色是赭橙，像一张暖色案纸。 |

五基色（全部写在文件末尾的 `b.*` 五行）：

| 皮肤 | ground | ink | accent | accent_deep | inv |
| --- | --- | --- | --- | --- | --- |
| 看图台·依据版 | `#0d1014` | `#eef1f4` | `#c8f050` | `#86a136` | `#0d1206` |
| 浮光·深空浮片 | `#0a0c0f` | `#e9edf2` | `#c8f050` | `#86a136` | `#0a0c0f` |
| 案纸·赭橙 | `#f4f5f7` | `#171b21` | `#b4530f` | `#794013` | `#ffffff` |

三份蓝本都只有一支主题色。第二档是同一色相压暗出来的（深色压黑 18%，浅色往深字色压 28%），
没有引入第二支色相。

**没有第 6 色。** 三套皮肤里所有"看起来像额外颜色"的东西都落在五色连线上：

- `badge_ink` 分别取 `#eef1f4` / `#e9edf2` / `#ffffff`，是 `b.ink` 或 `b.inv` 本身；
- `ui_ink_off` 取地面→文字连线上的现成档（`#50545a` / `#4a4e53` / `#74787e`）；
- A 版的白色薄纱（`rgba(255,255,255,.055)`）写成 `sf.tint=0xe9edf2`（文字色）+ `sf.opacity=0.055`，
  是文字色压出来的半透明层，不是新色相。

## 3. 键名核对

只用了当前实现里真实存在的键：

- 5 个：`b.ground / b.ink / b.accent / b.accent_deep / b.inv`
- 14 个几何：`g.radius g.field_h g.bar_h g.path_h g.path_h_loose g.tab_pad g.tab_gap g.check g.sb_w g.sb_min g.slider_track g.slider_thumb g.tree_row_h g.card_pad`
- 13 个排版：`g.size_xs/sm/md/lg/xl`、`g.icon`（全软件一枚图标档）、`g.space_xs/sm/md/lg/xl/xxl/xxxl`
- 9 个表面：`sf.opacity sf.blur_sigma sf.blur_radius sf.tint sf.shadow_alpha sf.shadow_blur sf.shadow_dy sf.hi sf.stroke_w`
- 2 个状态：`st.hover_mix st.press_mix`
- 2 个功能语义色：`badge_ink ui_ink_off`
- 字体：`face` + `z.<10 个区块>`；没有写不存在的键，也没有写 `zc.*`（那会另外引入字色）。

另外为深色五色皮肤修了两处**实现层**问题（不属于新键）：

1. `from_bases` 原来只有一条「往白抬 30%~85%」的阶梯。深底用同一比例会把 `grid` 抬到 `#babec3`，
   整块发灰。现在按地面亮度分两条阶梯：浅底逐字不变；深底只抬 3%~17%，且结构线往亮处抬
   （深底上的线本来就是浅线）。
2. `b.accent_deep` 的读回槽原来映射到 `acc_soft`，存盘再读会漂；改成 `mark`（`bases_with` 的读取口径）。

## 4. 透明度：保留了什么、改成了不透明什么、为什么

| 皮肤 | 保留的透明度 | 改成不透明的部件 | 原因 |
| --- | --- | --- | --- |
| 看图台·依据版 | `sf.opacity=0.0`、`sf.blur_radius=44`（现值）；文件里照写，能力在 | 无 | 蓝本本来就没有磨砂浮片，只有 `hint` 一层 72% 的暗纱和菜单投影；这层暗纱属于提示浮层，不是皮肤底 |
| 浮光·深空浮片 | `sf.opacity=0.055`、`sf.tint=0xe9edf2`、`sf.blur_radius=26`、`sf.hi=0.11`、`sf.shadow_*` 全部写入 | 无 | 这一版的核心就是玻璃，不能压平。5.5% 白纱 + 26px 模糊照着 CSS 写 |
| 案纸·赭橙 | `sf.opacity=0.0`、`sf.blur_radius=44` 照写（将来玻璃版可改这一行） | 卡片、菜单、按钮 | 蓝本明确要求「零磨砂、实底卡片 / 实底按钮」；实现本来就把这些面画成不透明实底，所以没有新增不透明化，只是不加玻璃 |

保守取值（与蓝本有差距，但不改结构就改不到）：

- A 版投影 CSS 是 `.95`，皮肤取 `0.72`；CSS 的 `-22px` spread 在 GDI 阴影里没有对应参数，
  只能对到 `shadow_blur=44 / shadow_dy=22`。
- A 版的 5.5% 白纱在蓝本里铺在**所有浮片**上；皮肤只有 `sf.opacity` 一支，玻璃路径生效时才可见，
  普通卡片仍是实底——这一条属于结构差异。
- 磨砂半径的最终取值会被注册表里的全局 `blur` 覆盖（`glass::blur_px` 先问注册表，没有才用皮肤值），
  所以 `sf.blur_radius` 是"默认值"而不是"每皮肤强制值"。这条能力原样保留，没有为配色去动它。

## 5. 皮肤只能做到哪一层（结构差异未实现，别当成做到了）

三套皮肤能表达：**颜色、圆角、控件高、间距、字号/字族、描边宽、投影/高光、磨砂与底色不透明度**。
下面这些是版面依赖的**布局结构**，当前布局工程还没做，皮肤层做不到：

1. **浮起无边框面板 / 胶囊顶条**：A 版顶条是 `position:absolute left:92 top:16 940×48 radius:999`，
   左栏和右栏是 `radius:20` 的浮片。当前窗口的顶条/左栏/右栏/底坞仍是贴边整条，`g.radius` 改不动它们的形状。
   探针图里那几条浮片是**示意合成**，不是真窗口。
2. **多档圆角**：A 版同时用 999 / 20 / 12 / 14 / 10 / 9 / 8 / 5。皮肤只有一个全局 `g.radius`，
   控件层再按高度算一个圆角，做不出"胶囊 vs 卡片 vs 输入框"三套半径。
3. **分区尺寸**：蓝本的左栏 62、右栏 342/346/360、顶带 44~52 是布局常量，当前左栏 56、右栏 286 是写死的。
   皮肤只能改控件高（`g.bar_h` 等），改不了栏宽。
4. **通栏顶条 vs 悬浮顶条**、**双栏并排**的具体边距（`left:58/92 right:360/378`）属布局，未实现。
5. **卡片比例**：蓝本是 `rows:198/214` + `minmax(232/214px,1fr)`；当前缩略图档位固定（181×125 等），
   不由皮肤决定。
6. **逐元素字重与行内字号**：蓝本同一区块里 400/500/700 混排、11 与 12.5 混排；皮肤只有"每区块一档字号 + 一档加粗"。
7. **CSS 渐变/伪元素/悬停过渡**：`linear-gradient` 标题压条、`::after` 下划线动效、`transition` 都不在 GDI 皮肤层。

## 6. 验证

- `cargo check --all-targets`：0 error。
- `cargo test --lib`：**121 passed**（原 118 + 新增 3 条）。
  新增三条：`three_new_skins_parse_and_keep_five_bases`（解析 + 五基色齐全 + 24 槽全在五色线段 + 主题色实色 2 档）、
  `three_new_skins_visual_values_are_in_range`（43 个键写全，原值读回不被钳制）、
  `three_new_skins_round_trip_through_their_own_writer`（走 `skin_text` 存一遍再解析：五基色、24 槽、字号/加粗/43 键全部一致）。
- `work/qc/ui_gate.py`：9 个文件，**0 命中**。
- 量化（`work/qc/skin_three.py`，口径同 `theme::mix`）：
  | 皮肤 | 8 级色族 | 去重实色 | 主题色实色 |
  | --- | --- | --- | --- |
  | 看图台·依据版 | 9 | 18 | 2（`#86a136` / `#c8f050`） |
  | 浮光·深空浮片 | 7 | 17 | 2（同上） |
  | 案纸·赭橙 | 9 | 19 | 2（`#794013` / `#b4530f`） |
  对比度：文字/地面 16.8 / 16.7 / 15.8；主题色上的字/主题色 14.5 / 15.0 / 5.0，均在 4.5 以上。
- 探针图：`work/qc/skin_three_probe.png`（1540×2216，默认皮肤 + 3 套新皮肤同图；
  每行 = 主窗 720×480 + 转换窗 360×480 + 勾选/进度区 4× 放大）。
  说明：这是用统一控件层的取色/几何离屏**合成**的示意面，不是窗口截图。
- 产物：`target_alt5c/release/xsee_glass.exe`，**8,047,104 字节，2026/11/4 22:03:21**，一次 release。
  未检测到正在运行的 `xsee_glass` 进程；为不动 `target\release` 下那份带 `skins` 的实例目录，
  沿用上一轮的备用目录 `target_alt5c`。

## 7. 文件放到了哪

源码/打包位置（`resources/skins/皮肤/<系列>/`，也就是 exe 旁 `skins\皮肤\` 的来源）：

- `资源 → resources/skins/皮肤/深色/看图台·依据版.skin`
- `resources/skins/皮肤/深色/浮光·深空浮片.skin`
- `resources/skins/皮肤/浅色/案纸·赭橙.skin`

运行期扫描位置（`skin_dir()`：exe 旁 `skins\` 优先，否则 `%LOCALAPPDATA%\xsee\skins`）已各放一份：

- `target\release\skins\皮肤\{深色|浅色}\`
- `target_alt5c\release\skins\皮肤\{深色|浅色}\`
- `G:\AI_World\我的项目\Xsee\skins\皮肤\{深色|浅色}\`
- `%LOCALAPPDATA%\xsee\skins\皮肤\{深色|浅色}\`

已有 25 套皮肤文件一个字节没动；新文件独立，解析失败只会让这一套不出现，不会顶掉默认皮肤。
