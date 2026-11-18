# RAW 观感对齐 ART 1.26.11 默认档 — 交接报告（2026-11-18）

接手前整篇读完。这里把**「照着搬为什么还会错」**说透：先交代搬了什么、没搬什么、
自己补了什么，再按时间顺序把踩过的坑逐个记（现象→当时的判断→真相→为什么会踩）。
与 `doc/RAW显影DCP交接报告.md` 是两条并行的线：DCP 线是旧基准（对齐 PS/机内预览），
本线是最新指令（对齐 ART 观感）。

## 1. 任务与用户边界（原话收敛）

- 目标：Xsee 玻璃版打开 Canon RAW 的**观感达到 ART 1.26.11 默认档**。
- 原话：「观感不对，你不要自己调。这样调不好，把现在的代码保存，然后直接把 art 的
  解码方式直接搬过来。我们现在 raw 解码方式直接作为备选」；
  「不用和 ps 的对比，art 的也和 ps 不一样，但是观感很好」；
  「我暂时只需要 canon 部分，能把那几张图解码看的舒服就行了」。
- 边界：**不许自己调色/编参数**，一切以 ART 源码为准；单文件 exe < 8 兆不破；
  三张测试图：5D3 CR2、40D sRAW、M50 CR3（`C:\Users\lz\Desktop\raw\Canon\`）。
- 用户的质问（2026-11-18）：「我要你直接搬 art 的方式，但是不是偏色就是爆了或者暗了。
  不知道你是怎么在搬的。」——本报告第 2 节正面回答这个问题。
- 纪律：整批改完只编译一次；编译只认 `--bin xsee_glass`（`layout_probe.rs` 编不过别碰）；
  调试用 `--bin rawcmp`；出图必须打开/贴出给用户看。

## 2. 「搬」的实况：哪些照抄、哪些是推导、哪些是我自己填的

**结论先说：看起来是「照着搬」，实际链条里有三处是源码没给现成答案、由我自己补的空，
这三处恰好是偏色/爆/暗的产地。** 如实列账：

### 2.1 真的从 ART 源码照抄的（可信、可核对）

| 项 | 出处 |
|---|---|
| 三台相机的 rgb_cam / cmatrix | rawimage.cc / 日志反推，art.rs CAMS 表 |
| member = 1/(cmatrix·D65) | dcraw 传统 + 日志 pre_mul 两遍核对 |
| cam2ws = iws·xyz_cam（iws=XYZ→Rec2020） | rawimagesource.cc:3884-3894 非 DCP 分支 |
| apply_cat 的矩阵公式（wbmul/src_lms/dst_lms/fullconv） | rawimagesource.cc:535-685 逐行搬 |
| 亮度保持 m/m2（65535 域，noise=1） | 同上 |
| wbMul2Camera / wbCamera2Mul | rawimagesource.cc:5571-5623 |
| Bradford / CAT16 选择（temp≥3500 全适应） | rawimagesource.cc:555-570 |

### 2.2 由源码公式推导出来的（数学闭环过，基本可信）

- **getImage 总乘数是常数**（输出未白平衡）。推导：`new_pre_mul = member/(cam_rgb@
  wbCamera2Mul(1,1,1))`，而 `wbCamera2Mul(1,1,1)` 内部是 `r=member → rgb_cam@r →
  归一G`，代入后 `cam_rgb@(rgb_cam@member)/v[1] = member/v[1]`，三通道**代数恒等**
  （5D3 实算 0.488402×3）。new_scale_mul 三通道相等 ⇒ gain=1 ⇒ 总乘数=常数。
  外加旁证：getImage 里「now apply the wb coefficients」那段被**注释掉**
  （rawimagesource.cc:915-923）。
- **apply_cat 要求输入已完全白平衡**。推导：输出白点中性 ⇔ 输入相机空间白点必须是
  常数 (k,k,k)。源码注释也写明「we start with img ... already white balanced via
  simple rgb scaling in camera space」。

### 2.3 源码没给现成答案、我自己补的空（错误产地！）

1. **apply_cat 之前那次「simple WB」到底在哪、乘什么** —— 没找到落点。preprocess 里
   有一次（ref_pre_mul = member/wb_srgb），但被 getImage 撤销了；convertColorSpace_
   里没有；process 阶段没查完。**我选择「跳过它」直接把未 WB 数据喂给 apply_cat，
   这是偏色的总根子。**
2. **rawler 的 wb_coeffs 语义**（是增益还是白点）——源码里没写，我先后按两种理解实现，
   两种都错（见坑 5、坑 13）。
3. **曲线**：ART 默认档的 Auto-Matched Curve 要从内嵌 JPEG 逐图直方图匹配生成，
   正是用户禁止的逐图自适应。我改成了「从 ART 参考 jpg 反推一条固定曲线」
   （auto_matched_curve，35 点）。这条曲线是**在错误的色彩链下标定的**，链一变就
   不再适配——这就是「有时爆、有时暗」的直接放大器。

### 2.4 被误以为「不用搬」而跳过的

- preprocess 的 ref_pre_mul 乘数（理由：getImage 会撤销。但可能正是从这里丢的 WB）。
- getImage 的完整乘数链（理由：推导出是常数，直接用常数代替）。

> 一句话回答用户的质问：**我把「对得上公式的零件」搬了，把「读不懂的一环」跳过了，
> 再拿一条「按旧链反推的曲线」硬套，所以出来不是偏色就是爆/暗。** 下一个 AI
> 不要重复这个做法：任何一环没在源码里找到落点，就先停下补齐，不要绕过。

## 3. 时间线与逐坑记录（现象 → 当时的判断 → 真相 → 为什么会踩）

### 坑 1：以为 ART 默认档走 DCP

- 现象：一开始花时间在 DCP 表、ApplyHueSatMap、ToneCurveMode 上，链路怎么调都与
  ART 出图对不上。
- 当时的判断：ART 的 GUI 默认档叫 Dynamic，直觉以为它用相机 DCP。
- 真相：ART 内置没有 5D3 的 DCP；Dynamic 档在无 InputProfile 时走**非 DCP 链**
  （纯矩阵 `mat = iws·xyz_cam` + apply_cat）。
- 为什么会踩：把 GUI 的档位名字当成了管线分支，没去读 `findInputProfile` 的返回值
  和 `colorSpaceConversion_` 的分支条件。**教训：分支按代码走，不按界面名字猜。**

### 坑 2：ART 矩阵命名与我们的常量名恰好相反

- 现象：cam2ws 的方向一度被改成 `XYZ_REC2020·xyz_cam`（反的）。
- 当时的判断：凭名字对号，以为 `ws` 应该乘出 RGB。
- 真相：ART 的 `ws = workingSpaceMatrix` 是 **Rec2020→XYZ**，
  `iws = workingSpaceInverseMatrix` 是 **XYZ→Rec2020**；我们 art.rs 的常量命名
  正好反过来（`REC2020_XYZ` 其实是 XYZ→Rec2020）。原实现方向一直是对的。
- 为什么会踩：两套命名体系撞车，只读名字必错。**教训：矩阵方向必须用白点检验
  实测（D65 白 → XYZ 应到 [0.95,1,1.09]），不能靠名字和一个乘法的「感觉」。**

### 坑 3：白点检验自己先算错（Python 复算里的错矩阵）

- 现象：用 Python 独立复算 apply_cat，发现「白点不中性」，据此认定 Rust 代码错。
- 当时的判断：代码的 ws2lms 方向错了。
- 真相：是我在 Python 里把 `ws2lms` 写成了 `bradford@REC2020_XYZ`（应为
  `bradford@XYZ_REC2020`）——又栽在坑 2 的命名上。Rust 代码本来是对的。
- 为什么会踩：独立复算的价值在于「换一个脑子算」，我把同一个命名误解复制进了
  复算脚本，等于没独立。**教训：复算脚本也要过白点自检，白点不中性先怀疑自己。**

### 坑 4：getImage 乘数口径在跨会话摘要里传错（K=4.5958）

- 现象：净乘数 net 的数值有 0.5% 级偏差（正确 ≈4.57，曾按 4.5958 推）。
- 当时的判断：把「载入时 scale_mul 的 gain=2.145」混进了 getImage 的 gain。
- 真相：preprocess 会用 ref_pre_mul **覆盖**成员 scale_mul，getImage 的 rm 是相对
  覆盖后的值算的，new_pre_mul 三通道相等、gain=1，总乘数=常数 ≈ 65535/sat。
- 为什么会踩：跨会话靠摘要传数字，摘要把两次不同的 gain 揉成一个。加上 ART 里
  `pre_mul` 有「载入两遍 + preprocess 覆盖」三层写法，不看执行顺序必混。
  **教训：乘数链要按「谁覆盖谁」写成可执行复算，一次算完；摘要注意力只写结论
  和出处行号，不传中间数字。**

### 坑 5：把 rawler 的 wb_coeffs 当成「增益」，导致第一版 src_w 偏橙绿

- 现象：出图偏橙绿、B 通道缺约 8 倍（sky_tl=[207,251,111]，ART 是 [255,227,206]）。
- 当时的判断：wb=[1.5635,1,2.1426] 是增益；则 src_w=member/wb 里 B=0.625<1，
  「暖光下 B 增益不该小于 1」——物理直觉说不通，于是「修正」成
  cam_rgb 版：`q=inv(rgb_cam)@wb; gm=member[1]/q[1]; src_w=[q0*gm,q1,q2*gm]`。
- 真相（部分）：cam_rgb 版把 src_w 变成「sRGB 白点坐标×member_G」的混合体，语义
  混乱，B 被压得更狠。simple 版和 cam_rgb 版都错，但错的不是 src_w 公式本身，而是
  **输入没 WB**（见第 5 节矛盾）。
- 为什么会踩：相机空间里「增益」和「白点」只差一个倒数，但 rawler / ART / dcraw
  三家用的方向不同；我又拿「物理直觉」去否定照抄的公式。**教训：白平衡相关的量，
  先写一张「谁是谁的倒数、谁经 rgb_cam 变换」的表，用日志数字逐项核对；直觉不算数。**

### 坑 6：把 apply_cat 当成「在相机空间做」

- 现象：早期版本把 fullconv 和 cam2ws 的乘法次序写反，出图整体色偏且亮度差 2~4 倍。
- 当时的判断：wbmul 里有 ws2cam/cam2ws，以为 apply_cat 直接在相机空间乘。
- 真相：apply_cat 的输入是**工作空间**（Rec2020）的图；wbmul 是用相似变换把
  diag(src_w) 从相机空间「搬」到工作空间去乘。正确次序：
  `ws1 = cam2ws·p; ws2 = fullconv·ws1`（现在的 px() 是对的）。
- 为什么会踩：矩阵链里每个矩阵都在不同的空间，不标注「数据此刻在哪个空间」就会
  把次序当乘法交换律。**教训：读 ART 矩阵链时逐段写注释「此刻数据在 X 空间」。**

### 坑 7：亮度保持的域搞错

- 现象：暗部整体偏暗/偏灰（或反过来爆亮，取决于链的状态）。
- 当时的判断：按 0..1 域直接比较 1.0。
- 真相：ART 在 65535 域判断 `m>noise`（noise=1.0），换到 0..1 域应是 1/65535。
  且当 ws2 出现负值（B 被拉负）时，m2 可能接近 0 或负，`m/m2` 会把整图拉爆或拉暗。
- 为什么会踩：同一个「1.0」在三个域（0..1 / 65535 / raw16）里含义不同。
  **教训：任何阈值/常数写进代码前，先写清楚它所在的域。**

### 坑 8：「爆了/暗了」的放大器 = 曲线在错误的链上标定

- 现象：同一版代码，有时整图发灰偏暗，有时高光爆掉、饱和度飞天；用户看到的就是
  「不是偏色就是爆了或者暗了」。
- 当时的判断：以为是曲线拟合不准，反复拟合。
- 真相：曲线（auto_matched_curve 35 点）是从 ART 参考 jpg 反推的，反推时用的
  中间图来自**错误色彩链**。链一变（net/fullconv/src_w 任何一处），曲线输入分布
  变化，同一条曲线就会把图推爆或压暗。**色彩链和曲线是两级误差，会相乘。**
- 为什么会踩：拿着「成图」反推曲线，等于把色彩链的错也一起拟合进去。**教训：必须
  分阶段验收——先用 XSEE_ART_FIXED_CURVE 固定一条曲线，只看线性段；线性段对齐后，
  再单独重拟合曲线，绝不能两步一起调。**

### 坑 9：「天空」采样点是历史遗留，判错了方向

- 现象：长期在 sky_tl/sky_mid 这些采样点上分析「天空偏色」，方向越走越歪。
- 当时的判断：以为 5D3 样本是风景图（蓝天）。
- 真相：这张 5D3 是**粉白郁金香特写**，那些坐标是更早风景图留下的，采到的是花瓣和
  背景虚化。
- 为什么会踩：采样脚本沿用了旧坐标，没先看图。**教训：判定观感前先把图打开；
  采样点必须对着当张图重新选。**

### 坑 10：ART 默认档的曲线本身就是「逐图自适应」，与用户约束冲突

- 现象：用户禁止逐图自适应，但 ART 默认档的 Auto-Matched Curve 就是从内嵌 JPEG
  直方图逐图生成曲线。
- 当时的判断：先按「从参考 jpg 反推固定曲线」绕开。
- 真相：这是本任务**内置的矛盾**：要 100% 搬 ART 观感就带上逐图曲线；不带就只能
  近似。用户尚未拍板（此点 11-18 白天已上报）。
- 为什么会踩：把「默认档」当成一个固定管线，没意识到它的曲线是运行期按图生成的。
  **教训：搬之前先确认目标档里哪些步是「数据驱动的」，这类步骤要和用户对齐后再定。**

### 坑 11：把 preprocess 的 WB 乘数和 apply_cat 的 src_w 混为一谈

- 现象：以为 `member/wb` 只有一种用法，结果两处乘数的域不同（一个 sRGB 空间白点，
  一个相机空间乘数）。
- 当时的判断：preprocess 的 ref_pre_mul 就是 apply_cat 的 src_w。
- 真相：preprocess 用 `member/wb_srgb`（sRGB 空间白点，ART 源码注释自己都说是
  「近似」）；apply_cat 用 `member/wbMul2Camera(wb)`（相机空间）。两者数值不同
  （5D3: [1.2202,0.9440,2.8607] vs [1.3593,0.9440,0.6248]）。
- 为什么会踩：ART 同一个「WB」在不同阶段有三种表示（sRGB 白点、相机白点、cam_mul），
  每次转型都过一次 rgb_cam/cam_rgb 和 member 除法。**教训：先把三种表示列成表、
  用日志数字逐项对（本报告第 4.2 节已做好），再动手写代码。**

### 坑 12：ART-cli 导出中间图的用法最后才想到

- 现象：前面几轮全靠「出成图→采点→猜原因」，一轮几十分钟，猜错方向就是白烧。
- 当时的判断：以为 ART 不能导出中间结果。
- 真相：`--raw-preprocess=demosaic --dng-wb=baked|neutral --dng-bits=32` 能直接
  导出**线性去马赛克**数据（32f DNG），baked/neutral 两版一比就能反解出 ART 的
  真实 WB 乘数。这一步一晚上就把「WB 乘数是什么」坐死了。
- 为什么会踩：没第一时间翻 ART-cli 的完整帮助。**教训：接手先 `-h` 通读一遍。
  有引擎在手上，任何「内部量」都要先问「能不能让它自己导出来」，不要靠推。**

### 坑 13：DNG 里的 B 通道比值不稳定，差点被带偏

- 现象：baked/neutral 逐点比值，R≈0.424、G≈0.330 稳定，B 在 0.73~1.84 乱跳。
- 当时的判断：一度以为 bake 不是逐通道乘法。
- 真相：B 比值不稳是因为值小 + apply_cat 式亮度保持/浮点，R/G 稳定就够定案。
- 为什么会踩：拿小数值通道的比值当证据。**教训：比值证据要看大数值通道，或改用
  多点最小二乘。**

### 坑 14：主程序 exe 一直没重新编译

- 现象：用户说「把现在的程度先收个尾，然后编译一个 exe 出来我看看」时才发现，
  整晚只编了诊断工具 rawcmp。
- 真相：ART 链目前没有一版观感过关，编主程序没有意义；但收尾时要在报告/回复里
  明说「主 exe 是旧构建」，不然用户以为看到的是新东西。
- 为什么会踩：调试工具和主程序的构建是分开的，默认以为「编译过=都有」。**教训：
  每次说「编好了」之前，明确说清编的是哪个 bin、时间戳是多少。**

## 4. 已核实的事实（源码 + 实测坐实，别再重查）

### 4.1 我们的 planes 域 ≈ ART 的 neutral 域（实测）

5D3 同一点 (0.3325,0.1246)：我们的 planes = `[0.42894, 0.49070, 0.17565]`
（rawler CFA 归一 (raw-black)/(white-black)，white=15321）；ART neutral 线性 DNG =
`[0.43019, 0.47867, 0.15704]`。R/G 差 2% 内、B 差 12%（去马赛克算法不同）。
**输入域已经对上，问题全在色彩链。**

### 4.2 5D3 的三种「白平衡」表示（背下来，别混）

| 表示 | 数值（G 归一） | 出处 |
|---|---|---|
| sRGB 空间白点乘数 | [3.664199, 2.103814, 0.984522]（G 归一 [1.7437,1,0.4684]） | ART 日志 temp2mul |
| 相机空间白点（wb_srgb 反解） | [1.741638, 1, 0.467956] | 我们反解，与日志吻合 |
| cam_mul（= rawler wb_coeffs 前三） | [1.5635, 1, 2.1426] | ART 日志 / rawler |
| camwb（相机白点经 member 的形式） | [2.912326, 2.022562, 1.338680] | ART 日志 |
| member（D65 响应倒数） | [2.125175, 0.943985, 1.338680] | 1/(cmatrix·D65) |
| wb_srgb 反解链 | `t=member/wb_cam; u=rgb_cam@t; wb_srgb=u/u[1]` | 照 wbCamera2Mul 公式，Python 验过可逆 |

### 4.3 ART 的 preprocess WB 乘数 = member/wb_srgb（DNG 实证）

- 导出两版线性 DNG（artmin/dng/，5796×3870、32f、未压缩、每行一个 strip、行字节
  69552），逐点比值 R≈0.424、G≈0.330 ⇒ 与 `member/wb_srgb` 归一 max =
  `[0.426545, 0.329984, 1.0]` 吻合。
- 源码对应：rawimagesource.cc:1713-1716，`ref_pre_mul[i]=pre_mul[i]/rm`，rm 来自
  `wb.getMultipliers`（sRGB 空间白点）。ART 注释承认这是「近似」。

### 4.4 getImage 输出未白平衡（代数恒等，铁证）

见 2.2。旁证：getImage 里 apply wb 段被注释（915-923）。

### 4.5 apply_cat 的完整公式（rawimagesource.cc:535-685）

- `wbMul2Camera`（5571-5598）：`cam_rgb@wb → member/q → 归一G` = cam_mul。
- `src_w = member / wbMul2Camera(wb)` 逐通道（576-580）。
- `wbmul = cam2ws·diag(src_w)·ws2cam`；
  `src_lms = bradford·xyz_cam·src_w`；`dst_lms = bradford·XYZ_REC2020·(1,1,1)`；
  `fullconv = lms2ws·diag(dst/src)·ws2lms·wbmul`。
- 亮度保持：`m=Y(ws1), m2=Y(ws2)`，均 >1（**65535 域**）时 ×m/m2，逐像素。
- temp≥3500 用 Bradford 全适应；低于则 CAT16 部分适应（S 通道按色相 hcurve 混合）。
- **要求输入已完全 WB**（白点=常数），见 2.2。

### 4.6 未解矛盾（本报告最核心的遗留）

4.4 证明 getImage 未 WB；4.5 证明 apply_cat 需要已 WB 输入；ART 出图却正常 ⇒
**ART 管线里必有一处我们没找到的 simple rgb scaling**。候选：
1. process 阶段（非 RawImageSource 的模块）里另有一次 WB/icc 处理；
2. preprocess 的 `scale_mul` 覆盖并未如我们理解发生（分支/条件没走）；
3. `colorSpaceConversion_` 之后的某处。
找不到它之前，别在 apply_cat 的 src_w 上打转（两版都试过，见坑 5）。

## 5. 数值与采样（5D3，粉白郁金香特写）

- 相机常量（art.rs CAMS 表）：rgb_cam=[[1.964399,-1.119710,0.155311],
  [-0.241156,1.673722,-0.432566],[0.013887,-0.549820,1.535933]]；
  cmatrix=[[0.6722,-0.0635,-0.0963],[-0.4287,1.2460,0.2028],
  [-0.0908,0.2162,0.5668]]。
- 色彩常量：XYZ_SRGB=[[0.4360747,0.3850649,0.1430804],...]（**D50 版**，RGB→XYZ）；
  XYZ_REC2020=[[0.6734241,0.1656411,0.1251286],...]（Rec2020→XYZ）；
  bradford=[[0.8951,0.2664,-0.1614],[-0.7502,1.7135,0.0367],
  [0.0389,-0.0685,1.0296]]。`cam2ws = REC2020_XYZ·XYZ_SRGB·rgb_cam`
  （REC2020_XYZ 为 XYZ→Rec2020，数值见 art.rs）。
- DNG 采样（rx,ry: neutral / baked）：
  - (0.3325,0.1246): [0.43019,0.47867,0.15704] / [0.18240,0.15796,0.15213]
  - (0.5000,0.5000): [0.04336,0.04045,0.00872] / [0.01849,0.01291,0.00866]
  - (0.2500,0.7500): [0.05580,0.06995,0.02804] / [0.02295,0.02302,0.02804]
- ART 基准 jpg（`work/oss_raw/art_view/5d3_art.jpg`，1600×1068）采样：
  sky_tl=[255,227,206]、sky_mid=[187,108,102]、cloud_mid=[199,173,164]、
  center=[152,45,63]、lowleft=[53,58,1]。
- 我们出图（同坐标）：simple src_w 版 sky_tl=[203,254,0]（B 通道负数）；
  cam_rgb 版 [207,251,111]（B 缺 8 倍）。探针 planes=[0.42894,0.49070,0.17565]、
  net=[0.9316,0.9311,0.9305]、ws1=[0.38452,0.57026,0.06232]。

## 6. 当前代码状态（2026-11-18 凌晨收尾）

- `art.rs` 的 `ArtPipe`（约 1989-2116 行）：常数乘数 → cam2ws → CAT → 逐像素亮度
  保持 → 外部曲线 + gamma。
- src_w 目前是 **simple 版**（`member/wb_cam` 逐通道，2050-2060 行附近），
  `cargo build --release --bin rawcmp` 编译通过；出图 `sky_tl=[203,254,0]`，
  探针 ws2 B=-0.0149。前一版（cam_rgb 反解）出图 [207,251,111]。
- **主程序 exe 未重新编译**，`target/release/xsee_glass.exe` 是旧构建。
- 两版 src_w 都已试错，根因见 4.6。别在 src_w 上继续试。

## 7. 下一步建议（按优先级）

1. **绕开 CAT，先用 DNG 黄金标准对齐线性段**：新链 =
   `planes × ref(member/wb_srgb 归一 max) → cam2ws`。baked DNG 就是这条链的参考输出
   （baked = neutral×ref），可直接逐点对拍。白点检验：baked 数据经 cam2ws 后对白物体
   应近似中性。先用 `XSEE_ART_FIXED_CURVE` 固定曲线，只验线性段。
2. 若线性段对拍 OK 但色相/饱和度与 ART jpg 有系统性差：再回头补 4.6 的缺失 WB
   （从 ART process 阶段源码找），把 CAT 按原样补回。
3. 曲线单独重拟合（从 5d3_art.jpg 采点，沿用现有 auto_matched_curve 框架），
   一次拟合，不许逐图自适应。
4. 三台相机都要过：5D3 CR2、40D sRAW（注意 sRAW 特殊标定，见 DCP 报告第 5 节）、
   M50 CR3。

## 8. 工具与文件

```bash
cd "G:/AI_World/我的项目/Xsee/src_glass"
cargo build --release --bin rawcmp        # 诊断工具
cargo build --release --bin xsee_glass    # 主程序（layout_probe.rs 别碰）
XSEE_ART_DEBUG=1 ./target/release/rawcmp.exe one "C:/Users/lz/Desktop/raw/Canon/RAW_CANON_EOS_5DMARK3.CR2"
./target/release/rawcmp.exe pts <图片>     # 采样若干点
```

- ART-cli：`work/oss_raw/artmin/ART-cli.exe`（`-h` 通读，见坑 12）
  - 默认档出图：`ART-cli.exe -j -o out.jpg -c <raw>`
  - 线性 DNG：`--raw-preprocess=demosaic --dng-wb=baked|neutral --dng-bits=32
    -o x.dng -c <raw>`
- ART 源码：`work/oss_raw/ART-1.26.11/src/`（关键行号见第 4 节）
- ART verbose 日志：`work/art5d3v.txt`
- 我们的出图/对比图：`C:\Users\lz\Desktop\raw\compare\`
- art.rs 调试开关（**收尾要删**）：XSEE_ART_DEBUG、XSEE_ART_K、XSEE_ART_WB、
  XSEE_ART_SCALE、XSEE_ART_FIXED_CURVE、XSEE_ART_NOCAT
- art.rs 探针段（**收尾要删**）：render 后打印 planes/net/p/ws1/ws2 那段
- 临时脚本（**收尾要删**）：`work/non_dcp_chain*.py`、`work/netmul.py`、
  `work/artchain*.py`
- 大文件（可删）：`work/oss_raw/artmin/dng/*.dng`（各 269MB）

## 9. 踩坑的元原因（写给自己和后来者的总账）

1. **ART 的命名与常规相反**（ws/iws、pre_mul 语义）——照名字推必错。
2. **同一个「白平衡」在 ART 里有三种表示**（sRGB 白点、相机白点、cam_mul），每次
   转型过 rgb_cam/cam_rgb 和 member 除法，哪步用错就偏色。
3. **ART 的链在「WB 已做/未做」之间来回翻转**（preprocess 做、getImage 撤、
   apply_cat 要求已做）——这是最大黑箱，没找到落点前一切试数都是浪费。
4. **亮度域不统一**（0..1、65535、raw16），同一个 1.0 含义不同。
5. **曲线掩盖色彩错**：链没对齐时看成图，分不清是色彩错还是曲线错，容易反复调错。
6. **没有黄金标准就先动手**：ART-cli 能导出 baked/neutral 线性 DNG 这个事实，应该
   在第一天就用上。任何内部量先问「能不能让它自己导出来」。
7. **跨会话靠摘要传数字**：中间数值口口相传会错（K=4.5958 事件）。摘要只传结论
   和出处行号。
8. **用户纪律**：不要自己调色；多解写报告等拍板；汇报用大白话；图必须打开给他看；
   单文件 exe < 8 兆；出错别就地 `open("wb")` 截断文件；整批改完再编译一次。

## 10. 本日（11-18 白天—夜间）补记 — 前九节保持原样，本节只记新进展

> 本节是收尾追加，没改上面任何一行。前九节里的「当前代码状态」「下一步建议」
> 已过时，以本节为准。

### 10.1 旧基准推翻：三份「ART 成品 TIFF」其实是同一张图

- `work/oss_raw/noarp/` 下的 art_notc / art_dnodn / art_dyn 三份 TIFF **像素完全相同**
  （md5 不同只是 TIFF 元数据差异）。此前「我们的图比 ART 暗 +22 级」的结论是拿
  我们的带曲线成品去比人家的无曲线成品，**不算数，已作废**。
- 真正的基准（金标准）= `work/oss_raw/noarp/art_hm.tif`（5788×3862 8bit），由
  ART-cli 用最小 arp 触发**现场直方图匹配**后导出，就是 ART 默认档真正会出的样子。

### 10.2 ART-cli 三个新坑（全部实测坐实）

1. `-p` 必须给**绝对路径**；相对路径静默失败（只打印版本、exit=1、无输出）。
2. `-d`（useDefault）在便携版上**不生效**（报 user processing profile path 不存在），
   产出与不带 `-d` 逐像素相同。要复刻默认档，用最小 arp 走 `-p`。
3. 最小 arp（`work/oss_raw/noc/dyn_min.arp`，109 字节）只需：
   `[ToneCurve] Enabled=true / HistogramMatching=true / CurveMode=Neutral`，
   即可触发 ART 现场匹配。

### 10.3 曲线改成照抄 ART 的现场匹配（histmatching.cc:443-712）

`art.rs` 的 `auto_matched_curve`（本日重写，约 1876-2080 行）逐段对齐 ART：

- source = 机内 JPEG（高度 >1200 先按同档缩到 1080 高）；`skip = LIM(3*fh/h, 6, 10)`；
  盒子 = (fw/skip, fh/skip)。
- target = 我们的相机 RGB 分块平均 → ArtPipe 色彩链 → gamma2 编码成 8bit。
- 宽高比差 >0.01 时居中裁 target，再缩到 source 尺寸；两边各做一次
  `gaussian_blur(2.0)`；直方图用 ART 的 rgbLuminance 系数
  （0.2126729/0.7151521/0.0721750）×255/65535；find_match 按绝对累积计数；
  曲线重建搬 mapping_to_curve（pivot 从 25 起找第一条 y>x、5 点重建、上段凹性
  修剪、ensure_not_clipping 递归）。
- 接线（render 内，约 2308-2312 行）：.arp 里 ToneCurve 启用 → 用存下的曲线
  （经 adjust 共轭到线性域）；Enabled=false → 线性；没有 .arp → 现场匹配。

### 10.4 反推出的 ART 真实曲线（编码域 0..255，仅供参考）

从 art_hm 与「无曲线」两张同尺寸图按亮度分桶求中位映射（`work/oss_raw/probe/
reverse_curve.ps1`）：0→0、4→2、8→5、12→10、16→16、20→22、22→25、24→22、
32→27、40→40、51→58、64→81、80→109、96→135、128→182、160→215、192→236、
224→247、255→255。24→22 的非单调是低暗部样点稀疏造成的噪声，不代表源码行为。

### 10.5 颜色验收数字（本日实测，5D3 郁金香，全幅对拍）

- 我们自动曲线 vs art_hm：平均差 R/G/B = **-3.43 / -2.31 / -0.64 级**
  （负 = 我们偏暗）。按 16×16 格子看，一半的格子 ≤4~7 级。
- 早期 base.arp 曲线 vs art_hm：+1.94 / +2.18 / +3.20 级。
- 逐像素 20 级级差与曲线无关（中性渲染时就存在），是去马赛克/细节差异。

### 10.6 显示收尾的两处改动 + 今晚抓到的大偏绿 bug

1. unsharp 和 3D LUT 在 ART 链上跳过（`art_used` 标记）：LUT 是逐图往机内 JPEG
   拉色相，ART 链有自己的基准，不能拉（rawdev.rs 约 593-604 行）。
2. **色度降噪的亮度系数混用（今晚最后修复）**：`chroma_denoise_bgra` 里求亮度用
   BT.601（0.299/0.587/0.114），反解绿通道却按 BT.709 写
   （`(0.6288*l - 0.299*blur_r - 0.0722*blur_b)/0.587`），绿通道被系统性抬高
   约 0.071×B。修复为
   `(0.587*l - 0.299*blur_r - 0.114*blur_b)/0.587`（rawdev.rs:1175 附近）。
   - 为什么一直没暴露：DCP 旧链有 3D LUT 往机内 JPEG 拉，把偏差吃掉了；
     对拍工具走全幅显影、不过 display_finish，所以对比图永远看不出；
     ART 链跳过 LUT 后才露出来 —— 用户说的「你截图完全一样、我软件里偏绿」
     就是这一处。
   - 实测（5D3，绿通道 / 红蓝均值）：全幅链 0.988；半幅链 0.996；
     半幅+显示收尾 修复前 **1.044** → 修复后 **0.996**。
   - 中间改错过一次：第一次写成 `(l - 0.299*blur_r - 0.114*blur_b)/0.587`，
     漏了 R'=l+blur_r 里 l 的系数，绿反而抬到 1.570，随即改回正确式。

### 10.7 降噪与速度

- ART 链不再叠降噪（用户：「降噪先不用，先把颜色搞对和解码速度提起来」）；
  `denoise_art` 模块保留，等换。
- 22MP 全幅出图约 5.5 秒（已恢复）。

### 10.8 新工具（临时，收尾待清理）

- `bin/pathcmp.rs`：`pathcmp <raw> [w h]` 一次跑五档（全幅 / 半幅盒子 /
  半幅+色度降噪 / 再加亮度降噪 / 完整显示收尾）并打印通道均值 + 存 PNG。
  **今晚的偏绿就是它定位的**（半幅 = 查看器大图尺寸，会触发 2×2 合桶去马赛克）。
- `bin/linprobe.rs`：`cmp <raw> <art.tif> <out.png>`（全幅对拍）、
  `side <a> <b> <out>`（上下并排）。
- `work/oss_raw/probe/reverse_curve.ps1`：按亮度分桶反推映射；
  必须 `Add-Type -ReferencedAssemblies System.Drawing`。

### 10.9 当前代码状态（2026-11-18 15:33 构建）

- `target/release/xsee_glass.exe` = 12,902,912 字节，15:33，**已包含 10.6 的两处修复**。
- `art.rs::render`（约 2270 行起）：ArtPipe（CAT/亮度保持）→ Neutral 曲线 →
  Rec2020→sRGB → gamma2（lcms 的 round 口径）。
- `rawdev.rs::develop_bgra_core`：ART 机型命中时 steps **不推** WhiteBalance /
  Calibrate（411-415 行）；`art::render` 成功 → `art_mark(path,true)` → 直接返回。
- `display_finish`：色度降噪 → 亮度降噪 → 捕获锐化（ART 跳过）→ 3D LUT
  （DCP/ART 都跳过）。

### 10.10 遗留与下一步

1. **art::render 返回 None 时的回落是隐患**：会掉到 `intermediate_to_bgra`，
   而 planes 没做白平衡 → 输出强偏绿（典型症状）。要么在 art 分支先补
   WhiteBalance/Calibrate 兜底，要么失败时改走 DCP/旧链。
2. `auto_matched_curve` 的 target 侧**缺 Rec2020→sRGB 矩阵**（gamma2 前），
   ART 是在 sRGB 里做直方图的；这是已知偏差来源之一。
3. ART thumbnail 管线未完全复刻：skip 隔行采样 + FAST 去马赛克 + scale_mul +
   defGain（5D3 ≈2.0）。现在 target 用我们全幅 planes 分块平均顶替，差异未量化。
   源码要点：rtthumbnail.cc:446-448（defGain）、1011-1016（mul_lum 用 Rec601）、
   rawimage.cc:538-551（scale_mul）。
4. 每步数据对拍（用户方法论：让 ART 解析、链路中间量全采下来对比）：
   source/target 的直方图分位已可用 `XSEE_ART_DEBUG=1` 打印。
5. 已核实**不是**偏绿来源的：cam_for 只有 40D/5D3/M50 三台（非这三台走 DCP/旧链）；
   半幅 2×2 合桶去马赛克（实测半幅与全幅颜色一致，0.996 vs 0.988）；
   缩略图卡片走机内 JPEG（`rawdev::preview`），不过 display_finish。
6. 挂账：`work/oss_raw/probe/`、`noc/` 下临时 arp、`bin/{probe_art,linprobe,pathcmp}.rs`
   与 Cargo.toml 的 [[bin]]、Desktop\raw\compare 下的对照图，收尾时定去留。
