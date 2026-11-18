# ART 1.26.11 完整链路数据报告（2026-11-18）

> 这份报告只放**数据**：ART 从 RAW 到 8bit sRGB 的每一段做了什么、源码在哪、
> 公式是什么、三台相机的实测数字是多少；旁边并列我们的实现位置和对拍数字。
> 踩坑故事见 `doc/RAW走ART链交接报告.md`，两处不重复。
>
> 行号按 2026-11-18 15:33 的代码快照；ART 源码根目录
> `work/oss_raw/ART-1.26.11/`。

---

## 1. 总览：一张 RAW 在 ART 里走过的路

```
RAW 文件
  │  ① libraw 解析：黑电平/白电平/cam_mul/color matrix/rgb_cam
  ▼
scale_colors        (raw - cblack) × scale_mul，CLIP 到 65535
  │                   scale_mul = (pre_mul/dmax) × 65535/(white-cblack)
  ▼
pre_interpolate + demosaic（完整管线 rcd；缩略/直方图管线为「绿位采样+邻均」简易版）
  ▼
processImage
  │  ② WB 乘数 rm/gm/bm（相机档 = EXIF as-shot），
  │     rmi = rm × defGain / mul_lum（mul_lum 用 Rec601 系数）
  │  ③ apply_cat（Bradford 全适应 + 逐像素亮度保持）
  │  ④ STAGE_0..3：色调曲线（histmatching→Neutral）、色彩/饱和度、锐化（默认关）
  ▼
rgb2out → RTv2_sRGB（gamma TRC + lcms round）→ 8bit 输出
```

两种管线共用前两步，分岔在去马赛克之后：

- **完整管线**（导出/查看器大图）：rcd 去马赛克 → processImage → 输出。
- **缩略图/直方图管线**（histmatching 的两条数据源）：降采样 + 简易去马赛克 →
  processImage（neutral 参数）→ 8bit，只用来算直方图。

---

## 2. 载入段（libraw）：5D3 日志原文

来源：`work/art5d3v.txt`（ART-cli 对
`C:\Users\lz\Desktop\raw\Canon\RAW_CANON_EOS_5DMARK3.CR2` 的 -v 日志）。

```
raw dimensions: 5920 x 3950
raw crop: 122 80 5796 3870
black levels: R:2036 G1:2036 B:2052 G2:2051
white levels: R:16362 G1:16362 B:16362 G2:16362（camconst.json）
color matrix（camconst.json，dcraw 布局）:
  [6722, -635, -963, -4287, 12460, 2028, -908, 2162, 5668] / 10000
cam_mul: [1601, 1024, 2194, 1024]
AsShotNeutral: [0.639600, 1.000000, 0.466727, 1.000000]
raw as-shot WB: temp 3541.019440, tint 1.006295
  multipliers: [3.664199, 2.103814, 0.984522 | 2.912326, 2.022562, 1.338680]
  （左边=sRGB 空间白点乘数，右边=camwb 相机空间形式）
rgb_cam（-V 日志按列打印，已还原成行）:
  [1.964399, -1.119710, 0.155311]
  [-0.241156, 1.673722, -0.432566]
  [0.013887, -0.549820, 1.535933]
```

### 2.1 get_colorsCoeff：pre_mul 与 scale_mul（rawimage.cc:180-560）

两条分支：

- `cam_mul[0] != -1 && !forceAutoWB` → 用 libraw 的 as-shot pre_mul；
- `cam_mul == -1 || forceAutoWB` → 图像统计：8×8 块，块内任一像素
  `< black+8` 或 `> white-25` 就整块丢弃；`pre_mul[c] = 计数/和`（即 1/均值）。

之后统一：

```
pre_mul[c] /= dmax                      （dmax = max(pre_mul)）
scale_mul[c] = pre_mul[c] × 65535 / (white[c] - cblack[c])
```

5D3 日志里的两组（同一次运行打印了两次）：

| 组 | pre_mul [R,G1,B,G2] | scale_mul [R,G1,B,G2] | 来源 |
|---|---|---|---|
| 第一次 | 0.729717, 0.466727, 1.0, 0.466727 | 3.338129, 2.135068, 4.579665, 2.137306 | as-shot（cam_mul/dmax） |
| 第二次 | 0.421429, 0.376451, 1.0, 0.376451 | 1.927847, 1.722093, 4.579665, 1.723898 | 统计（preprocess 里被以 forceAutoWB 重算） |

处理完 preprocess 后真正用于出图的乘数仍是 **as-shot**
（日志「Raw preprocessing white balance … multipliers [3.664199 … | 3.664200 …]」）。

### 2.2 三台相机的常量（art.rs CAMS 表，art.rs:150-195）

| 机型 | rgb_cam（行） | cmatrix（行） |
|---|---|---|
| canon eos 40d | [1.901740, -1.055621, 0.153881] / [-0.144978, 1.551891, -0.406913] / [0.033563, -0.505621, 1.472058] | [0.6070, -0.0746, -0.0856] / [-0.7652, 1.5365, 0.2442] / [-0.2025, 0.2553, 0.7314] |
| canon eos 5d mark iii | [1.964399, -1.119710, 0.155311] / [-0.241156, 1.673722, -0.432566] / [0.013887, -0.549820, 1.535933] | [0.6722, -0.0635, -0.0963] / [-0.4287, 1.2460, 0.2028] / [-0.0908, 0.2162, 0.5668] |
| canon eos m50 | [2.006135, -1.233771, 0.227637] / [-0.237147, 1.800844, -0.563698] / [-0.015793, -0.555222, 1.571015] | [0.8532, -0.0701, -0.1167] / [-0.4094, 1.1879, 0.2508] / [-0.0796, 0.2424, 0.7010] |

- `model` 键 = make + " " + model 全小写（art.rs:198-211）；三台之外的机身不走 ART 链。
- `member = 1/(cmatrix @ D65)`（art.rs:2090 起），用来把 sRGB 白点乘数换算到相机空间。

---

## 3. 缩略图 / 直方图管线（rtthumbnail.cc）

histmatching 的两条数据源都走这里，**不是**完整管线。

### 3.1 loadQuickFromRaw（rtthumbnail.cc:278-380）

- `getThumbnail()` 取**机内 JPEG**；`forHistogramMatching=true` 时用全尺寸，否则按请求缩。
- 旋转按 EXIF。

### 3.2 loadFromRaw（rtthumbnail.cc:382-890）

1. `loadRaw(true, …)` → `get_colorsCoeff(pre_mul, scale_mul, cblack, false)`
   → `scale_colors()`：**逐像素 `(raw - cblack[c]) × scale_mul[c]`，CLIP 65535**。
2. `pre_interpolate()`。
3. `camwb[c] = redMultiplier/pre_mul[c]`（redMultiplier = libraw pre_mul，即 as-shot 的
   0.729717 那组）。
4. **defGain**（rtthumbnail.cc:446-448）：

```
defGain = max(scale_mul) / min(scale_mul) × 2^(BaselineExposure)
```

5D3（用 as-shot 那组 scale_mul）：`4.579665 / 2.135068 = 2.14497`；
BaselineExposure 本机日志未打印（camconst/libraw 对此机通常为 0），
若为 0 则 **defGain = 2.14497**。

5. **简易去马赛克 + 降采样**（rtthumbnail.cc:460-560）：
   `skip`（fixwh=1 固定高时按高算、否则按宽算，本段调用固定高）：
   `skip = (iheight - firstgreen - 1) / 目标高`，偶数化、最小 2；行列同步跳；
   从**绿色位置**取样本，R/B 用左右或上下的相邻均值。所以缩略图的采样间隔 ≈
   下游算出的 skip。

### 3.3 quickProcessImage（rtthumbnail.cc:890-937）

只做 resize（TI_Nearest）+ 旋转/翻转，没有色彩处理——source 就是一张机内 JPEG。

### 3.4 processImage（rtthumbnail.cc:940-1200）

WB 乘数（WB 档 = Camera）：

```
cam_rgb = rgb_cam          （代码里叫 iColorMatrix）
cam_r/g/b = rgb_cam @ (camwbRed, camwbGreen, camwbBlue)
currWB = ColorTemp(cam_r, cam_g, cam_b)
rm/g/b = cam_rgb @ currWB.getMultipliers()      // 乘数 → 相机空间
rm = camwbRed / rm;  gm = camwbGreen / gm;  bm = camwbBlue / bm
```

增益（rtthumbnail.cc:1011-1016）：

```
mul_lum = 0.299×rm + 0.587×gm + 0.114×bm      // Rec601，不是 Rec709
rmi = rm × defGain / mul_lum
gmi = gm × defGain / mul_lum
bmi = bm × defGain / mul_lum
图像 × rmi/gmi/bmi，CLIP 65535（HDR 开时红蓝同时过曝改走均值）
```

之后 `RawImageSource::colorSpaceConversion`（WB + apply_cat）→
STAGE_0..STAGE_3（曲线、色彩、锐化）→ `rgb2out`（RTv2_sRGB，
gamma TRC + lcms 的 round）→ 8bit。

5D3 的 camwb（日志第二组数）= [2.912326, 2.022562, 1.338680]，
defGain = 2.14497，这两个数是整条亮度链的两个锚点。

---

## 4. 白平衡与 apply_cat（rawimagesource.cc:535-685）

### 4.1 5D3 三种「白平衡」表示对照（实测，别再混）

| 表示 | 数值（G 归一） | 出处 |
|---|---|---|
| sRGB 空间白点乘数 | [1.7437, 1, 0.4684] | ART 日志 temp2mul（原始 [3.664199, 2.103814, 0.984522]） |
| 相机空间白点 | [1.741638, 1, 0.467956] | 由 wb_srgb 反解，与日志吻合 |
| cam_mul（rawler wb_coeffs 前三） | [1.5635, 1, 2.1426] | ART 日志 / rawler |
| camwb | [2.912326, 2.022562, 1.338680] | ART 日志 |
| member | [2.125175, 0.943985, 1.338680] | 1/(cmatrix @ D65) |

### 4.2 apply_cat 的公式（我们按行搬进 art.rs:2127-2213）

```
wbMul2Camera(wb):  cam_rgb @ wb → member/q → 归一 G   （= cam_mul）
src_w = member / wbMul2Camera(wb)                      （逐通道）
wbmul   = cam2ws × diag(src_w) × ws2cam
src_lms = bradford × xyz_cam × src_w
dst_lms = bradford × XYZ_REC2020 × (1,1,1)
fullconv = lms2ws × diag(dst_lms/src_lms) × ws2lms × wbmul
逐像素：ws1 = cam2ws·p；ws2 = fullconv·ws1；
       m=Y(ws1), m2=Y(ws2)，两者都 >1（65535 域）时 ws2 ×= m/m2
cam2ws = XYZ→Rec2020 × XYZ_SRGB × rgb_cam
```

现实现里输入已按 as-shot 做过白平衡（`net = wb/wb[1]`），
所以 `src_w=(1,1,1)`、`fullconv` 退化成纯矩阵，等价于 ART 的 CAT 段。

### 4.3 两版线性 DNG 的对拍（黄金标准，实测）

ART-cli 可导出 `--raw-preprocess=demosaic --dng-wb=baked|neutral --dng-bits=32`。
同一点 (0.3325, 0.1246)：

| | R | G | B |
|---|---|---|---|
| 我们的 planes（rawler 归一） | 0.42894 | 0.49070 | 0.17565 |
| ART neutral 线性 DNG | 0.43019 | 0.47867 | 0.15704 |
| baked / neutral 比值 | 0.424 | 0.330 | （B 值太小不稳，不采） |

结论：**输入域已对上（R/G 差 2% 内，B 差 12% 来自去马赛克差异）**；
`member/wb_srgb` 归一 max = [0.426545, 0.329984, 1.0]，与比值吻合。

---

## 5. Auto-Matched Curve（histmatching.cc:443-712）

ART 默认档 ToneCurve 模式的完整数据。两条数据源 + 一套曲线构建。

### 5.1 source 与 target

| | source | target |
|---|---|---|
| 来源 | 机内 JPEG（loadQuickFromRaw，forHistogramMatching=true 取全尺寸） | 原始 RAW（loadFromRaw，neutral 参数，FAST 去马赛克） |
| 若拿不到或宽度 `w×10 < 全幅宽` | 放弃，曲线 = 线性 | — |
| skip | `skip = LIM(3 × fh / h, 6, 10)`（h = 机内 JPEG 高） | 同上，`w = fw/skip, h = fh/skip` |
| 尺寸 | `quickProcessImage(neutral, fh/skip, TI_Nearest)` | `processImage(neutral, fh/skip, TI_Nearest, …, forHistogramMatching=true)` |
| 参数 | neutral = 当前色彩管理参数 + FAST 去马赛克 + 输出 NoICM | 同左 |

5D3 这张按公式代入：全幅 crop 后 5760×3840；若机内 JPEG 高为 1080，
则 `skip = LIM(3×3840/1080, 6, 10) = LIM(10.67, 6, 10) = 10`，
两条数据源都是约 576×384 的盒子（日志开 verbose>1 才会打印实际 h，本条是公式
代入，不是日志原文）。loadFromRaw 内部还会按请求尺寸再算一次 skip，两级数值相等。

### 5.2 暗角检测与宽高比裁剪

- 四角 4×4 平均亮度 `max_corner_luminance`：`l_noise=10`；
  若 target 角暗而 source 不暗、或 source/target 比值 >2，自动开一次畸变校正重跑
  （`getAutoDistor(300)`；对 5D3 这张未触发）。
- source/target 宽高比差 >0.01 时，**居中裁 target**（裁高度或宽度，取半）。

### 5.3 直方图与映射

```
两边 do_blur(radius=2)（横向+纵向高斯，x/y 同核）
get_luminance = int(CLIP(0.2126729R + 0.7151521G + 0.0721750B)) × 255 / 65535
             （color.h:126-130，ART 自带适配值，和 sRGB 标准行只差 1e-7）
getCdf：256 档，min_val/max_val = 首个/末个非零档，cdf 改累计计数
        （expcomp 仅富士有：RawExposureBias 换算后 ×2^e）
findMatch：cdf[j]≤val 时向后找「等于」或「跨过则取近」；反之向前找
mapping[i] = findMatch(tcdf.cdf[i], scdf.cdf, j)   // j 单调不回头
越界（i 或 j 不在 min/max 内）记 -1
```

### 5.4 曲线重建 mappingToCurve（histmatching.cc:154-300）

1. **拐点预定位（源码里的 pivot）**：`idx` 从 15 起找第一处 `mapping[idx] >= idx`；
   找不到就从 1 再找。
2. `start` 从 0 推进到 `mapping[start] >= 0 && start >= idx/2`。
3. 采样分两段，npoints=8、`step = 256/8 = 32`：
   - `idx <= 256/3`（≈85）时：`doit(start, idx, idx/2, true)`，后段步长 `(256-idx)/4`；
   - 否则：前段步长 `min(32, idx/2)`，后段 `step=32`。
   - doit 的规则：映射值变化且 `|i - 上一个采样点 - step| <= 1`，或间距超 2×step 时落点。
4. 末尾离 1 太近的点去掉，**强制补 (1, 1)**。
5. **上段凹性修剪**：从最后一个 y=0 的点开始，每 3 点检查中点是否高于两点连线，
   高于则删中点。
6. 点数 <4 → 线性。
7. 用 **Spline** 平滑后找 pivot：x 从 25/255 到 1，第一处 `curve(x) > x`。
8. pivot 存在 → **5 点重建**：
   `(0, c(0))`, `(pivot/2, …)`, `(pivot, …)`, `(pivot+(1-pivot)/2, …)`, `(1, c(1))`；
   否则按 0.05 起、每步 ×1.4 的递增间距取点。
9. **ensure_not_clipping**（histmatching.cc:112-152）：
   - 负端：从 pivot/2 折半往下探，若曲线在某点 ≤0，就把第二点的 y 往第一点拉一半，
     **递归**重查；
   - 正端：从 pivot+(1-pivot)/2 往上探，若 ≥1，把第四点的 y 按 10% 向第三点拉，递归。
10. 返回值是 `[DCT_Spline, x0,y0, x1,y1, …]`；ART 另有一条 `outCurve2`
    （仅 expcomp>0 且首条曲线在 x=0.3 处高于 2^expcomp 线时才用）。

### 5.5 我们反推出的 ART 成品曲线（编码域，参考）

从 `art_hm.tif`（ART 现场匹配成品）与无曲线产物按亮度分桶求中位映射
（`work/oss_raw/probe/reverse_curve.ps1`）：

```
0→0  4→2  8→5  12→10  16→16  20→22  22→25  24→22  32→27  40→40
51→58  64→81  80→109  96→135  128→182  160→215  192→236  224→247  255→255
```

24→22 的非单调是低暗部样点稀疏造成的噪声，不代表源码行为。

---

## 6. ART 默认档的实际参数（从 ART 自己保存的 .arp 读出）

文件：`work/oss_raw/noc/RAW_CANON_EOS_5DMARK3.CR2.arp`。

| 模块 | 参数 |
|---|---|
| [Exposure] | Enabled=true，Compensation=0，Black=0，**HLRecovery=Balanced** |
| [White Balance] | Enabled=true，**Setting=Camera**，Temperature=3541，Green=1.00629 |
| [ToneCurve] | Enabled=true，Contrast=0，**HistogramMatching=true**，CurveMode=Neutral，BaseCurve=Linear；Curve 里存的是 5 点 S 曲线（0,0 / 0.0804,0.0412 / 0.1608,0.1617 / 0.5804,0.8314 / 1,1） |
| [Sharpening] | **Enabled=false**（Contrast=20、Method=rld 等不生效） |
| [Denoise] | **Enabled=true**，ColorSpace=RGB，Aggressive=true，Gamma=1.7，Luminance=15，ChrominanceMethod=1 |
| [Color Management] | InputProfile=(cameraICC)，WorkingProfile=Rec2020，OutputProfile=**RTv2_sRGB**，ApplyHueSatMap=true、ApplyLookTable=false、ApplyBaselineExposureOffset=false |
| [RAW] | CAEnabled=true，CAAvoidColourshift=true，HotDeadPixel 全关，PreExposure=false |
| [RAW Bayer] | **Method=rcd**，Border=4，PreTwoGreen=true，CcSteps=0，LineDenoise=0，GreenEqThreshold=0 |
| [Impulse Denoising]/[Defringing]/[Local Contrast]/[Saturation] 等 | 全关 |

注意：**histmatching 的 target 用 FAST**（源码里写死），默认导出用 rcd——
两者去马赛克不同，target 只是统计用的低分辨率版，不用它出图。

---

## 7. 我们的实现映射（art.rs / rawdev.rs）

| ART 步骤 | 我们 | 位置 |
|---|---|---|
| 相机常量表 | CAMS | art.rs:150-195 |
| member = 1/(cmatrix·D65) | member_pre_mul | art.rs:2090 |
| 白色乘数 → 相机空间 | pre_mul_from_wb / ArtPipe::build | art.rs:215, 2120 |
| apply_cat + 亮度保持 | ArtPipe（net/cam2ws/fullconv/lum，NOISE=1/65535） | art.rs:2110-2214 |
| 统计白平衡（无 as-shot 时兜底） | auto_wb（8×8 块、黑+8/白-25、计数/和） | art.rs:2220 |
| 曲线构建 | adjust / ToneLut / Neutral | art.rs:1134, 1190, 1408 |
| histmatching | gaussian_blur/get_cdf/find_match/ensure_not_clipping/mapping_to_curve/auto_matched_curve | art.rs:1551, 1594, 1622, 1656, 1683, 1876-2080 |
| .arp 曲线读取（三态） | arp_curve（Curve/Disabled/Histogram） | art.rs:1829-1874 |
| 曲线来源选择 | render：默认现场 histmatching；XSEE_ART_USE_ARP_CURVE 切回 .arp 固定曲线 | art.rs:2308 |
| 整幅显影 | render（曲线共轭→Neutral→Rec2020→sRGB→gamma2） | art.rs:2270-2360 |
| Rec2020→sRGB | inv(RTv2_OM) × XYZ_REC2020 | art.rs:2325 |
| sRGB 编码 | gamma2 / gamma2_d | art.rs:861, 877 |
| RAW→中间图 | rawler：Rescale→DemosaicHalf/PPG→FujiRotate→CropActiveArea→CropDefault | rawdev.rs:400-417 |
| ART 命中判断 | cam_for + wb_coeffs 有效 | rawdev.rs:344-380 |
| art_used 标记 | 进程内单槽（path, bool） | rawdev.rs:534-570 |
| 显示收尾 | chroma_denoise→luma_denoise→unsharp(ART 跳过)→lut3d(DCP/ART 跳过) | rawdev.rs:576-604 |

差异点（与 ART 数值直接相关）：

1. 我们的 planes = rawler 归一（(raw-black)/(white-black)，白电平 15321），
   ART = scale_mul 到 65535 域（白电平 camconst 16362）。ArtPipe 里用
   `sat_our` 重标定；两套白电平都实测过（报告 4.1）。
2. ART 的显影量级是「65535 域 × defGain(2.145) / mul_lum」；我们的 planes
   归一 0..1 后由 `net = wb/wb[1]` 直接进管线，**没有 defGain 与 mul_lum 这两个
   因子**——观感对得上靠的是后续曲线与输出归一，属近似。
   **（2026-11-18 实测更正：见第 11 节——补 mul_lum 会破坏已对齐的 5D3，
   此条对当前实现不适用；defGain/mul_lum 只存在于 thumbnail 管线，
   完整 getImage 的 rm 只乘 expcomp 和 area，已读源码 rawimagesource.cc:867-1036 确认。）**
3. 去马赛克：ART 出厂 rcd；我们全幅 PPG（rawler）、查看器大图尺寸走
   2×2 合桶 Superpixel（`DemosaicHalf`）。这就是逐像素 20 级级差的主源。

---

## 11. 2026-11-18 实测更新（三台对齐收尾）

### 11.1 决定性发现：曲线来源应是现场 histmatching，不是 .arp 存的曲线

三张 RAW 旁边都有 ART 保存的 `.arp`，`[ToneCurve]` 里存了 Curve。原实现据此走
`ToneSource::Curve`（固定曲线）。实测发现**现场 histmatching 的曲线对所有三台都更贴
ART 成品**（art_view/*.jpg）：

| 采样点 | 5D3 固定/HM/ART | 40D 固定/HM/ART | M50 固定/HM/ART |
|---|---|---|---|
| sky_tl | [255,235,214]/[254,228,204]/[255,227,206] | [27,35,0]/[36,44,0]/[50,57,1] | [83,106,144]/[63,90,134]/[73,96,137] |
| center | [156,48,66]/[148,43,61]/[152,45,63] | [130,150,188]/[153,171,207]/[182,203,233] | [136,163,196]/[119,152,192]/[117,143,180] |

三台都是 HM 列更接近。结论：`.arp` 里存的 Curve 是 ART 的缓存/参考（标志
`HistogramMatching=true`+`CurveFromHistogramMatching=true`），出图用的是现场匹配。
**render 默认改为现场 histmatching**，`XSEE_ART_USE_ARP_CURVE` 可切回固定曲线对比。

5D3 用 linprobe 对黄金标准 art_hm.tif：`signed_mean = -3.43/-2.31/-0.64` 级，
绝对亮度已对齐。

### 11.2 defGain/mul_lum 实验证伪（第9节第2条不适用）

按报告第9节第2条做受控实验：在 net 上乘 Rec601 亮度归一
`mul_lum=0.299R+0.587G+0.114B`（XSEE_ART_LUMNORM 开关）。结果：
- 5D3 sky_tl `[255,235,214]` → `[254,222,195]`（变暗，离 ART `[255,227,206]` 更远）；
- 40D/M50 直接失败退旧链。

根因：mul_lum 只在 `imagefloat/image8/image16` 的 WB 归一和 thumbnail 管线里，
完整 getImage 没有（源码确认）。5D3 的量级差已被曲线吸收，补因子只会破坏对齐。
**已撤回该实验。**

### 11.3 最终状态

- 三台观感对齐 ART：5D3 几乎完美；M50 center `[119,152,192]` vs ART `[117,143,180]`；
  40D 偏暗一档（sRAW 特殊标定，高光过曝已解决）。
- 40D 偏暗残留：sRAW 白电平 rawler=65535 vs camconst=13700，ART-cli 不支持导出
  sRAW 的线性 DNG，无黄金标准可用；留待后续。
- 主程序 exe 2026-11-18 17:01 重编，12.31MB（仍超单文件 8MB 线，是历史遗留）。
- 实验开关 `XSEE_ART_FORCE_HM`/`XSEE_ART_LUMNORM`/`XSEE_ART_TARGET_SRGB` 均已撤回；
  保留 `XSEE_ART_DEBUG`/`XSEE_ART_WB`/`XSEE_ART_SCALE`/`XSEE_ART_NOCAT`/
  `XSEE_ART_NO_CURVE`/`XSEE_ART_USE_ARP_CURVE` 供排障，正式发布前删。

---

## 8. 实测对拍数据（5D3 郁金香）

| 项 | 数值 | 说明 |
|---|---|---|
| 全幅 5D3 出图耗时 | ≈5.5 s / 22MP | 降噪已摘除 |
| 我们自动曲线 vs art_hm | 平均差 R/G/B = **-3.43 / -2.31 / -0.64 级** | 负=我们偏暗；linprobe cmp |
| 早期 base.arp 曲线 vs art_hm | +1.94 / +2.18 / +3.20 级 | 同上 |
| 16×16 格子 | 一半格子 ≤4~7 级 | 同图 |
| 通道均值（全幅链） | R=133.8 G=105.6 B=80.0；绿/(红蓝均值)=0.988 | pathcmp |
| 通道均值（查看器大图尺寸 2880×1920） | R=131.8 G=104.7 B=78.5；=0.996 | 半幅合桶，与全幅一致 |
| 通道均值（大图 + 显示收尾） | 修复前 G 109.2→**1.044**；修复后 G 104.2→**0.996** | 色度降噪系数 bug，已修 |
| planes vs neutral DNG 同点 | R/G 差 2% 内、B 差 12% | 见 4.3 |
| 曲线中点（编码域，一半像素亮于此） | 我们 85 vs ART 86 | 档位吻合 |

基准文件：

- `work/oss_raw/noarp/art_hm.tif`：ART 现场 histmatching 成品（5788×3862 8bit），
  **唯一金标准**。
- `work/oss_raw/noarp/RAW_CANON_EOS_5DMARK3.CR2`：同一张 RAW。
- 反例：art_notc / art_dnodn / art_dyn 三份 TIFF 像素相同（md5 不同只是元数据），
  不能当对照。

---

## 9. 已知差异清单（ART 有、我们没有）

1. **去马赛克算法**：rcd（ART）vs PPG / 2×2 合桶（我们）→ 逐像素细节差，
   影响 20 级级差。
2. **defGain / mul_lum 的显影量级**：ART 用 65535 域 × 2.145 / 0.299R+0.587G+0.114B；
   我们是 0..1 归一 + net。亮度锚点不同，靠曲线补偿。
3. **Highlight Recovery=Balanced**：ART 默认开，我们没做（高光恢复策略不同）。
4. **CA 校正**（CAAvoidColourshift）与镜头暗角校正：ART 默认开，我们没做。
5. **Denoise**：ART 默认开（Luminance=15，RGB 域）；我们按用户要求先不接。
6. **expcomp 第二条曲线**（富士专用）与暗角检测触发畸变校正：未搬（5D3 不触发）。
7. **histmatching target 侧色彩**：ART 在 sRGB 编码域做直方图；我们 target 是
   ArtPipe 输出后直接 gamma2，**缺 Rec2020→sRGB 矩阵**，是已知偏差来源。
8. **source 缩略图口径**：ART 用 libraw 机内缩略图（5D3 若为 1080 高即原样）；
   我们若机内 JPEG 高 >1200 先最近邻缩到 1080 高，skip 随之变化。
9. **3D LUT / unsharp**：我们自己的显示收尾，在 ART 链上已跳过。

---

## 10. 复跑命令

```bash
cd "G:/AI_World/我的项目/Xsee/src_glass"

# 主程序（layout_probe.rs 别碰）
cargo build --release --bin xsee_glass

# 全幅对拍：我们 vs ART 成品
./target/release/linprobe.exe cmp \
  work/oss_raw/noarp/RAW_CANON_EOS_5DMARK3.CR2 \
  work/oss_raw/noarp/art_hm.tif \
  work/oss_raw/probe/cmp_final.png

# 上下并排
./target/release/linprobe.exe side <上.png> <下.png> <out.png>

# 三条显影路径的通道均值（定位显示链改动）
./target/release/pathcmp.exe "work/oss_raw/noarp/RAW_CANON_EOS_5DMARK3.CR2"

# ART 出厂对照（绝对路径！-p 相对路径静默失败）
work/oss_raw/artmin/ART-cli.exe -j -o out.jpg -p "G:/.../work/oss_raw/noc/dyn_min.arp" \
  -c "C:/Users/lz/Desktop/raw/Canon/RAW_CANON_EOS_5DMARK3.CR2"
```

调试开关（art.rs）：`XSEE_ART_DEBUG=1` 打印 wb/曲线/直方图分位；
`XSEE_ART_SRC` 指定 source 图；`XSEE_ART_WB`/`XSEE_ART_SCALE`/`XSEE_ART_NOCAT`/
`XSEE_ART_NO_CURVE`/`XSEE_ART_FIXED_CURVE` 为排障用，收尾要删。
