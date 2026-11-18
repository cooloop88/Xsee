# RAW 显影对齐机内预览 — 交接报告（2026-11-17）

接手前请整篇读完。这份报告把**已经验证过的事实**和**还没解决的问题**分开写，
别再重复我走过的弯路（光查表轴序就返工了三次）。

## 1. 任务与硬约束（用户原话收敛而来）

测试图三张：
- `C:\Users\lz\Desktop\raw\Canon\RAW_CANON_EOS_5DMARK3.CR2`（5D3）
- `C:\Users\lz\Desktop\raw\Canon\RAW_CANON_40D_SRAW_V103.CR2`（40D，**sRAW**）
- `C:\Users\lz\Desktop\raw\Canon\canon-cr3-sample.CR3`（**EOS M50**，不是 EOS R）

目标：全量解码的显影结果颜色与机内预览一致；**编辑模式的解码底图必须已是预览观感**
（预览分辨率不一、编辑功能弱，调不回去）。

约束：
1. **禁止逐图自适应**。原话："我的要求就是不要针对每一张图调整，相机本身的处理流程
   也不会每张图都换一个方式"。CDF 直方图匹配、3D LUT 色相对齐、auto_levels 分位硬钳
   这些都已撤，不许加回来。
2. **禁止自加高光处理**。原话："高光那个不用改，就用 ps 的一整套"。我加过高光软肩部，
   被否，已删。
3. **颜色一致为主，降噪可以用别家算法**（原话）。佳能机内降噪在 DIGIC 芯片/固件里，
   GitHub 上没有原版，Magic Lantern 也没复刻，不用再找。
4. 关键证据：用户实测"**PS 里面看这张图和预览是一样的**"（只验证过 CR3 那张），
   所以走 Adobe DCP 路线。

## 2. 当前状态与实测数字

主程序已接入 DCP 显影链，**默认 Camera Standard（机内照片风格）**。
2026-11-17 夜曾改 Adobe Color 优先并把 40D sRAW 接进同链，**用户看图否掉
（"天空变暗了也没有之前的好…这个要还原"、"葡萄树的更差了"），两处均已还原**：
for_model 回 Camera Standard→Adobe Standard（dcp.rs:442），sRAW 回旧链
（rawdev.rs:326 只走 Bayer）。Adobe Color 链保留在 `for_model_style(...,"color")`
供诊断。**别再改回 color / 别原样接回 sRAW DCP，除非用户重新点头。**
主程序 exe 本次已重新编译（还原版）。

**基准已纠正：内嵌预览 JPEG ≠ PS 渲染。** 用户给了三张 PS 单屏截图作基准
（ACR 面板三张全为 Adobe Color、所有滑块 0、白平衡原照设置），并实测评价
双屏对比："第一张（40D 葡萄）暗了一点，第二张（CR3 城市）暗部偏灰偏红，
第三张比 PS 还好一点可能亮了一点"——那是**旧主程序（Camera Standard 链、
40D 未接 DCP）**的观感。PS 渲染的 CR3 天空比内嵌预览更深更饱和，
所以旧表里"color 链 vs 内嵌预览 -18.1 更差"是**基准用错的结论，作废**。

旧网格数字（vs **内嵌预览**，仅供链路内部对照，不再当验收基准；
16×16 网格平均色差，单位 0-255 级；亮度差负=显影偏暗）：

| 图 | 链路 | ΔR | ΔG | ΔB | 亮度差 |
|---|---|---|---|---|---|
| CR3 | Camera Standard | 9.0 | 8.9 | 16.2 | -7.2 |
| CR3 | Adobe Color | 16.1 | 18.0 | 26.4 | -18.1 |
| 5D3 | Camera Standard | 8.6 | 11.4 | 11.4 | -9.6 |
| 5D3 | Adobe Color | 9.1 | 8.1 | 10.4 | -3.5 |

（2026-11-17 晚矩阵域修复后的数字；修复前 CR3 camera -6.0 / 5D3 camera -15.3 / 5D3 color -9.0。
Adobe Standard 单链本轮没跑 full，旧数字 -39.9/-25.8 已作废，需要时 `rawcmp var adobe`。）

- CR3 的云**已经不发白、层次恢复**（最早的问题之一，已解决）。
- 噪点 σ 仍高于预览（用户允许用别家降噪，优先级低于颜色）。

## 3. 代码落点

- `dcp.rs`（新建，约 900 行）：DCP/XMP 解析与显影。
  - `for_model`（dcp.rs:442）：主程序用，**Adobe Color 优先**→Camera Standard→Adobe Standard。
  - `for_model_style`（dcp.rs:452）：诊断用，`"camera"` / `"adobe"` / `"color"` 三种。
  - `prepare`（dcp.rs:557）：白平衡→白点迭代→双光源插值→矩阵/LUT/曲线预算。
  - `pixel`（dcp.rs:844）：单像素全流程；`stages`（dcp.rs:890）：逐级诊断探针。
  - `hsd_apply`（dcp.rs:762）/ `apply_delta`（dcp.rs:833）：DeltaTable 查表与应用。
  - `b85_decode`（dcp.rs:370）/ `xmp_look_table`（dcp.rs:395）：Adobe XMP 外观解码。
- `acr3_tone.rs`（新建）：ACR3 默认影调曲线 1025 点正向表。
- `rawdev.rs:326-336`：DCP 链接入（Bayer 与 sRAW/LinearRaw 都走；有 DCP 时不做
  WhiteBalance/Calibrate 步骤）；`rawdev.rs:467/497`：`dcp_used` 标记，DCP 路径跳过旧的 3D LUT 对齐。
- `bin/rawcmp.rs`：诊断工具（见第 7 节用法）。
- `Cargo.toml`：新增 `flate2 = "1.1"`（XMP 的 zlib 解压）。

## 4. 已验证的技术事实（别再重查）

### 4.1 DCP 文件
- 目录：`C:\ProgramData\Adobe\CameraRaw\CameraProfiles\`
  - `Camera\<Make Model>\<Make Model> Camera Standard.dcp`（机内照片风格，另有
    Faithful/Landscape/Neutral/Portrait/Monochrome）
  - `Adobe Standard\<Make Model> Adobe Standard.dcp`
- **DCP 是 TIFF 结构但魔数是 0x4352（"CR"），不是 42**，解析器必须接受两种。
- rawler 的 `clean_model` 不带厂商（"EOS 5D Mark III"），拼目录要 `clean_make + " " + clean_model`。
- tag：ColorMatrix 50721/50722、ForwardMatrix 50964/50965、光源 50778/50779、
  HueSatMap 维数 50937 + 数据 50938/50939、LookTable **维数 50981（LONG×3）+ 数据 50982（FLOAT 流）**、
  编码 51107/51108、ProfileToneCurve 50940、BaselineExposure 50730、BaselineExposureOffset 51109。

### 4.2 三维 DeltaTable 的两个易错点（都踩过）
1. **三元组分量顺序两种格式不一样**：
   - DCP（50938/50939/50982）：`(hue_shift, sat_scale, val_scale)`，hue_shift 单位是度。
   - XMP（Adobe Color 等）：**`(val_scale, sat_scale, hue_shift)`，顺序相反**。
   判据：XMP 第三分量取值 -180~170，只可能是色相度数。
2. **内存轴序：val 最慢、sat 最快**，即 `index = (v*hueDiv + h)*satDiv + s`。
   DCP 和 XMP **都是**这个顺序（用"sat=0 平面的 val_scale 恒等于 1.000"验证过，
   换成 hue 最慢则中性面 val_scale 在 0.55~1.47 乱跳，必错）。
   注意 RawTherapee `dcp.cc` 的 hsdApply 也是这个下标，照抄是对的；
   **但 HueSatMap 的 val_divisions=1 时两种轴序等价**，所以只有 LookTable 会暴露错误。
   **判据要看 val_scale 分量**：DCP 是第 3 分量、XMP 是第 1 分量。
   中性面（s=0）上 hue_shift 随 hue 任意变化是正常的（s=0 时色相移无效果），
   拿第 1 分量当判据会把 DCP 表误判成乱码（我踩过）。
3. **DCP 自带 LookTable（90x16x16）是 sRGB gamma 域**：encoding tag 51108 的值是
   138629705（非 0/1 的怪值），RT 按"非零即 gamma"处理（dcp.cc:1204），照抄。
   XMP 内嵌 look 头里 encoding=0 才是线性。gamma 域做法：v 先套 sRGB gamma 再查表，
   val_scale 乘在编码值上、再反 gamma 回线性（dcp.rs hsd_apply 已实现）。
   **val 最后一档（v=15）切片是 Adobe 自带的高光压缩**（val_scale 随 hue 平滑变化
   0.03~0.89，中性 sat_scale=1）——高光肩部在 Adobe look 里本来就有，不是 bug，别删。

### 4.3 矩阵作用域：未 WB 的 raw，除 camera_white 一步完成 WB+曝光（2026-11-17 晚定案）
**旧结论"ForwardMatrix 直接作用在除过 AsShotNeutral 的相机 RGB、不要乘对角白阵"是错的，已推翻。**
RawTherapee `dcp.cc` makeXyzCam（1890 行）：`cam_xyz = inv(fwd × inv(diag(camera_white)))`，
即 **相机→XYZ = fwd × diag(1/camera_white)，作用在未白平衡的 raw 上**；
`camera_white = ColorMatrix_mix × white_xyz`（拍摄白的相机响应，未归一）。
除以 camera_white 同时完成白平衡和曝光标定。配套两条：
- **不要再除 AsShotNeutral**（neutral 只用于求 white_xy 和插值权重）；
- **bl_scale 只乘 2^BaselineExposureOffset**（RT setStep2ApplyState 1534 行），
  **不乘 BaselineExposure**——它的补偿已含在 camera_white 标定里，再乘就双重。
  三台机 Camera Standard 的 Offset = -0.25（5D3/M50）/ 0（40D）。
无 FM 只有 CM 时：相机→XYZ = mapWhite(拍摄白→D50) × inv(CM)，同样不除 neutral。
自检：拍摄白走完整链三通道相等；M50 的 FM 满足 X2P×FM≈I（Adobe 按 ProPhoto 域标定），
所以 M50 上矩阵域修复≈全局缩放，**别以为 M50 没变化就是没修对**，5D3 变化明显（-15.3→-9.6）。
历史弯路：曾"除 neutral + 乘 BE + fwd 直乘"混用三条管线的域，天空曝光差约 0.5 挡。

### 4.4 色域外回退只查负值
`apply_delta` 原来把"任一通道 >1"也当色域外回退原值，**亮于白的 >1 是合法高光**，
这样会让亮天空整片跳过 LookTable。RawTherapee 的 `setUnlessOOG` 只查负值，已改成一致。

### 4.5 Adobe Color（新版 ACR / PS 默认）不是 .dcp
在 `C:\ProgramData\Adobe\CameraRaw\Settings\Adobe\Profiles\Adobe Raw\Adobe Color.xmp`
（同目录还有 Landscape/Neutral/Portrait/Vivid/Monochrome）。
**Adobe Color = 机型 Adobe Standard.dcp 的矩阵与 HueSatMap（90x30x1）
+ XMP 内嵌的通用 LookTable（36x16x16，encoding=0 线性）
+ ACR3 默认影调曲线**（Adobe Standard 本身没有 ProfileToneCurve）。

XMP `crs:Table_<MD5>` 属性解码步骤（已在 dcp.rs:370-435 实现）：
1. 私有 base85，字符表
   `0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ.-:+=^!/*?`'|()[]{}@%$#`
   （出自 DNG SDK dng_big_table.cpp）。
2. **数字低位在前**（`v += digit * 85^i`），不是常见的 `v = v*85 + digit`——
   用高位在前解出来是乱码，zlib 头都找不到。
3. 每 5 字符一组 → u32 **小端**；末组按 `len*4/5` 截字节。
4. 解出 = `u32LE 解压后长度` + **zlib 流**（`78 9c` 在偏移 4）。
5. 解压后 = **6×u32LE 头**（[0, 1, hueDiv, satDiv, valDiv, encoding]）+ f32LE 三元组。
   Adobe Color 为 36×16×16，110616 字节 = 24 + 36*16*16*3*4，严丝合缝。

### 4.6 ACR3 默认影调曲线
- 线性域，**18% 灰提亮约 2.16 倍（+1.11 挡）**，我的表 fwd(0.18)=0.388 与公开数据吻合。
- `acr3_tone.rs` 是从 `pyrocat101/Fujifilm-LUTs` 仓库 `generate_profiles.py` 里的
  `ACR3_INVERSE_TABLE`（1025 项，标注出自 DNG SDK 1.7.1 dng_render.cpp 的
  `dng_tone_curve_acr3_default::EvaluateInverse`）数值反演得到的。
  若要精确正向表，可直接取 DNG SDK 的 `Evaluate` 表替换。
- **XMP 里的 `ToneCurvePV2012` 七点曲线不要叠加**：实测加上后两张图都更差
  （CR3 -17.1→-18.4，5D3 -9.0→-9.7）。它应理解为 ACR 面板默认值的记录，不是额外一级。

### 4.7 其它实测
- 三台机 DCP 的 BaselineExposure 全是 0；Camera Standard 的 BaselineExposureOffset
  5D3/M50 = **-0.25**，40D = 0；Adobe Standard 全 0。
- RAW 文件自身（`raw.dng_tags`）**没有** BaselineExposure/Offset，不用找。
- 白电平：5D3 = 15321，M50 = 11892，40D sRAW = 65535（cpp=3）。
- Adobe Color 链里"拍摄白"经 LookTable 后被压到约 0.6 线性、曲线后约 0.87，
  即**高光到不了纯白**——这是表里真实的值（v=15 高光压缩切片），不是 bug。

### 4.8 本轮（2026-11-17 晚）独立复算验证过、确认正确的环节
用 Python 脱离 Rust 独立复算，与 `rawcmp var` 探针逐级对拍：
- DCP LookTable 90x16x16：B 轴序 + (hue,sat,val) 分量序 + gamma 域，
  天空像素三线性插值全 RGB = [0.0857,0.0947,0.1534]，与探针 [0.0857,0.0948,0.1535] 吻合。
- ProfileToneCurve 控制点直读：M50 128 点 f(0.156)=0.4615，与探针曲线级 0.4624 吻合
  （4096 档 Hermite 插值误差 <0.001）。
- 白点迭代自洽：camera_white/neutral 三通道比值相等（M50 0.9834、5D3 1.1172、40D 0.9951）。
- mix 权重方向与 RT 一致（mix=光源1权重，1/T 插值）。
**结论：DCP/XMP 解析与查表应用已无已知 bug；剩余色差不是代码错，见第 5 节。**

### 4.9 PS 截图基准与特征块对比（2026-11-17 夜，验收基准以此为准）
用户给的三张 PS 单屏全截图就是承诺的零调整基准：**ACR 配置文件三张全 Adobe Color、
曝光/对比度/高光/阴影/白色/黑色/自然饱和度/饱和度全 0、白平衡原照设置**
（色温 5D3 3500K/-2、40D 4950K/+15、CR3 5550K/-1；状态栏 Display P3 - 16 位）。
截图在 `C:\Users\lz\.qoder-cn\tmp\G--AI-World------Xsee-src-glass\images\2db554ad-36d2-475a-a712-2a0229f94a35\`
（5c46e269=5D3 郁金香、2513556e=40D 葡萄、8eec55f9=CR3 城市）。

对比法：大块均匀内容取块均值，不需像素级对齐。PS 侧用整屏比例坐标；我们侧的显影图
（`Desktop\raw\compare\{name}_{style}_full.png` 右半）占满整幅，换算
`((fx-0.080)/0.661, (fy-0.045)/0.717)`。脚本 `work\ps_block_cmp.ps1`（已修好可跑；
PowerShell 逗号优先级高于除法，数组逐元素要加括号）。块均值（0-255）：

| 块 | PS 基准 | Camera Standard | Adobe Color |
|---|---|---|---|
| CR3 天空 | [58 90 133] | [73 100 148] 偏亮偏红 | **[47 87 134] 贴近**（R 低 11） |
| CR3 建筑面 | [53 54 57] | [55 58 62] | [55 60 63] |
| 5D3 花瓣 | [240 170 135] | **[235 168 134] 贴近** | [237 189 167] 偏白（G+19 B+32） |
| 5D3 暗背景 | [86 64 29] | [79 51 41] B+12 偏红 | [91 57 47] B+18 偏红 |
| 40D 两块 | [54 56 61] / [153 159 22] | 当时未接 DCP | 当时未接 DCP |

读数与决策：
- **CR3 走 Adobe Color 才贴近 PS**；camera 链天空整片 +15 亮、R+15 = 用户嘴里的
  "偏灰偏红"。主程序据此改 Adobe Color 优先。
- **5D3 花瓣 camera 更近、color 偏白**，与"CR3 选 color"不一致 ⇒ color 链在 5D3 上
  仍有未定位的偏差（候选：5D3 Adobe Standard 的 HueSatMap 90x30x1 双光源 mix、
  或截图色管理偏差，见下）。**未解决，别当已修好。**
- **注意：PS 状态栏是 Display P3**，截图像素经 P3→屏幕色管理，与我们的 sRGB PNG
  有系统偏差（同色在 P3 编码下饱和度数值偏低）。两链对同一基准的**相对比较**有效，
  绝对差值不可全信；5D3 花瓣的取舍若再议，先补块或导 16bit TIFF 基准排除 P3 因素。
- ACR3 曲线定义域已核对：gen_profiles.py 注释明写反表输入=曲线后线性值、
  inv(0.39)≈0.18 与我的正向表 fwd(0.18)=0.388 自洽，**曲线域没错，别再怀疑它**。

## 5. 还没解决（按建议优先级）

1. **5D3 的 Adobe Color 链花瓣偏白**（块对比 [237 189 167] vs PS [240 170 135]，
   G+19 B+32 = 饱和度不足），而 CR3 同链贴近 PS ⇒ 偏差与机型相关。候选落点：
   5D3 Adobe Standard 的 HueSatMap（90x30x1、双光源 mix m≈0.65）读表/插值，
   或 PS 截图的 Display P3 色管理偏差（4.9）。**先排除 P3**：让用户在 PS 里对 5D3
   那张默认设置导 16bit TIFF（注明色彩空间），与 `rawcmp var color` 的 full 图
   逐块对拍；有 TIFF 基准后 P3 因素一次排除。别再纯推演。
2. **40D sRAW 已接 DCP（本轮落地），但比 PS 基准暗约 15~30 级，未验收**。
   块对比：暗背景 PS [54 56 61] vs color [28 41 42]；亮叶 PS [153 159 22] vs
   color [119 147 14]。`rawcmp var color` 网格 vs 内嵌预览 -30.5（matrix 级就 -42.5）。
   **已定位到矩阵/曝光标定级，不是 look/曲线/风格**：rawcmp 的 raw 域探针
   （variants 里新增）读数 max [0.448 0.912 0.637]、中性块 raw mean
   [0.0140 0.0400 0.0277]（R/G 0.350）。判读：
   - R/G 0.35 ≈ 未 WB 域（若 sRAW 已 WB 应 ≈0.96）⇒ **不是双重白平衡**；
   - G max 0.912 ⇒ 白电平 65535 标定没错（不是差倍数）；
   - 中性块 raw G=0.040 与 PS 的 G=56（线性 0.0395）几乎相等，但 ACR3 是提亮曲线，
     过矩阵后 G 反而被压到 0.022 ⇒ **cam2xyz 的曝光标定把 sRAW 数据压暗了**。
   嫌疑根因**已对拍确认（2026-11-17 夜，Python 直解 CR2 ColorData tag 0x4001）**：
   - offset 63（常规 WB，40D=version 3）= [2341,1024,1024,1570] → 归一
     [2.2861,1,1.5332] = raw.wb_coeffs ✓；
   - offset 78（sRAW 组）= [512,1170,1170,763] → 归一 [0.4376,1,0.6522]
     = **常规组的倒数** ⇒ sRAW 的 YUV 是机内已 WB 数据，解码乘倒数脱 WB
     （cr2.rs:716-769 version 0），域方向对、不是双重 WB；
   - **真坑：倒数组是整数系数（乘后 >>8）**。G 乘 1170/256≈4.57，白场景到
     74872 **超 16bit 被 clampbits 钳到 65535**；R 只到 32766、B 只到 48830。
     三通道白电平不齐，Rescale 统一除 65535 ⇒ 曝光与逐通道标定一起错。
     与探针 max [0.448 0.912 0.637] 吻合（亮区 R/G、B/G 比理论值偏高=G 被钳）。
   **修法（按格式固定标定，不属逐图自适应）**：sRAW 进 DCP 前把三通道各归回
   理论白电平 `white_i = c_i × y_white / 256`（c=[512,1170,763] 来自 ColorData
   offset 78；G 基准 1170 是 Canon 固定常数，故也可由 wb_coeffs 反推
   c_i = 1170/wb_i；y_white=16383 待核实）。本张等价于 inter 乘
   [2.001, 0.8753, 1.3420]。只适用于 version 0 sRAW（40D/5D3 代），
   version 1/2（5D2/5D3 新固件等）系数式不同要另核。修好再让 sRAW 走 DCP
   （rawdev.rs 的 sraw 开关本轮已按用户要求还原为只走 Bayer）。
   **用户已否掉未修标定的 sRAW DCP 链（"葡萄树的更差了"），别再原样接回。**
3. **5D3 整体偏暗**（vs 内嵌预览 camera -9.6 / color -3.5）：矩阵域修复吃掉大半。
   剩余若仍不可接受，再确认机内是否开了 ALO（自动亮度优化）/DLO。
4. **降噪**：σ 仍高于预览，可用别家算法（用户已许可）。
5. 旧遗留"CR3 天空风格差 / PS=预览矛盾 / 待 ACR 基准"三条**已结案**：基准就是
   用户给的 PS 零调整截图（4.9），PS 基准下 color 链天空贴近；内嵌预览只作
   链路内部对照，不作验收。ACR3 曲线定义域也已核对自洽（4.9 末条）。

## 6. 不要再做的事

- 不要逐图自适应（CDF/LUT 对齐/auto_levels），用户明确否过。
- 不要自加高光软肩部/肩部压缩，用户明确否过。
- 不要叠加 XMP 的 ToneCurvePV2012。
- 不要除 AsShotNeutral 后再直乘 ForwardMatrix（域混用，见 4.3）；不要乘 BaselineExposure。
- 不要把 >1 当色域外。
- 不要删 LookTable val 最后一档的高光压缩切片（那是 Adobe 自带的肩部）。
- 不要再去 GitHub 找佳能机内降噪算法。
- `layout_probe.rs` 基线就编不过，**别修它**；验证主程序用 `--bin xsee_glass`。

## 7. 工具用法

```bash
cd "G:/AI_World/我的项目/Xsee/src_glass"
cargo build --release --bin rawcmp        # 诊断工具
cargo build --release --bin xsee_glass    # 主程序

./target/release/rawcmp.exe              # 三张图 预览/显影对比图 + σ + 网格色差
./target/release/rawcmp.exe var          # Camera Standard 分步 matrix/look/full/fullpv（三张都跑）
./target/release/rawcmp.exe var color    # Adobe Color 分步（三张都跑，含 40D sRAW）
./target/release/rawcmp.exe var adobe    # Adobe Standard 分步
./target/release/rawcmp.exe dcp          # 三链参数 dump + 白/灰中性自检
./target/release/rawcmp.exe hi           # CR3 高光裁切定量
```

对比图输出到 `C:\Users\lz\Desktop\raw\compare\`（`var` 的文件名带风格前缀）。
`var` 每张图先打一行 raw 域统计（max/mean；40D 另打中性块 raw mean 与 R/G，
判 sRAW 的 WB/白电平域，见第 5 节第 2 条）。
参考源码缓存：RawTherapee `dcp.cc`、`color.cc`、`color.h` 在本会话
`C:\Users\lz\.qoder-cn\tmp\G--AI-World------Xsee-src-glass\tool-outputs\` 及 `%TEMP%\rt_color.h`，
`%TEMP%\gen_profiles.py`（base85/ACR3 表来源），`%TEMP%\adobe_color_look.bin`（解出的表）。

## 8. 参考来源

- DNG SDK 镜像（dng_render.cpp 等）：https://android.googlesource.com/platform/external/dng_sdk/
- base85 / ACR3 表 / Creative Profile 管线：https://github.com/pyrocat101/Fujifilm-LUTs
- RawTherapee dcp.cc / color.h（HSV、hsdApply、setUnlessOOG）：https://github.com/Beep6581/RawTherapee
- XMP 内嵌表与 DCP 互转工具：https://github.com/lisanet/FujifilmCameraProfiles
