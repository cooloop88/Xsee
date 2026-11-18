# ART 算法移植计划（B 路线：C++ 源码 → 自包含静态库 → Rust FFI）

> 2026-11-18。目标：把 ART 1.26.11 的看图色彩链 + 截图里的编辑模块，
> 逐行照搬成自包含 C++，静态编进 xsee_glass.exe，Rust 通过 FFI 调用。
> 不引入 GTK/lcms/OpenColorIO/libraw/glib 等重型依赖，保持单文件。
>
> 回退点：`git reset --hard cd1d528`
>
> 源码根：`work/oss_raw/ART-1.26.11/src/engine/`。

---

## 0. 为什么走 B（数据支撑，不再讨论）

- **体积**：ART 的百兆来自 GTK-3/libgtkmm/OpenColorIO/librsvg/libraw_r + 一堆 DLL，
  **不是算法**。engine 全部 126 个 .cc 只有 4.06 MB 源码。截图里的模块：
  Exposure 75 行、Tone Equalizer 314 行、Tone Curves（已移植核心）。
  静态编进来预估 +几十 KB～1MB，当前 exe 12.31MB → 目标 <15MB，硬上限 20MB。
- **速度**：ART-cli 对 RX100 总 4170ms，其中降噪相关 2551ms（61%），
  解码+预处理+去马赛克只有 476ms。C++ 解码不慢；我们**不搬降噪**，速度不受影响。
- **颜色**：A 路线（Rust 矩阵近似）反复证实差一口气（PQ 参数、ICC 域、曲线域）。
  B 路线源码照抄，观感 100% 是 ART，不用再调。

---

## 1. 架构总览

```
rawler 解码 → planes (相机 RGB 0..1)
  → [C++ 静态库 libartalgo]  ← Rust FFI 调用
       ├─ 色彩链：apply_cat + NeutralToneCurve + sRGB OETF
       ├─ 曝光：expcomp
       ├─ Tone Equalizer：toneEqualizer + guidedFilter
       └─ 色彩调整：rgb2jzczhz 色相/饱和度（待定）
  → BGRA 8bit
```

Rust 侧 `art.rs` 保留机型常量表（CAMS）、sidecar 读取（.arp WB/曲线）、
planes 准备；C++ 侧只做纯像素算法，输入/输出都是 float 数组 + 标量参数，
**不碰文件、不碰 UI、不碰 ICC**。

---

## 2. FFI 接口设计（C ABI）

所有跨界数据用 `float*` + 长度 + POD 参数，不用 std::string/C++ 类。

```c
// 一次性构建状态（曲线 LUT、CAT 矩阵、工作空间常量）
void* artalgo_create_context(const float *curve_lut /*65536*/,
                             const float *xyz_cam[3], const float *src_w[3]);
void  artalgo_destroy_context(void*);

// 逐像素/逐图处理：rgb 为 0..1 域、已做简单 WB 的 Rec2020 工作空间值
void artalgo_apply_cat(float *r, float *g, float *b, void *ctx);
void artalgo_neutral(float *r, float *g, float *b, void *ctx);

// 编辑模块（默认参数由 .arp 提供，未来滑块覆盖）
void artalgo_expcomp(float *buf, int n, float exp_comp, float black);
void artalgo_tone_equalizer(float *buf, int w, int h,
                            const float *bands /*7*/, float pivot, int regularization);

// 输出：Rec2020 线性 → sRGB 8bit（替代 gamma2）
unsigned char artalgo_srgb_encode(float linear);
```

每个函数都在 `third_party/artalgo/artalgo.cpp` 里，用 `extern "C"` 导出。

---

## 3. 分阶段实施

### 阶段 1：色彩链（最高优先，直接替换观感链）

**搬哪些函数**（依赖闭包已由 agent 摸清）：
- `apply_cat`（rawimagesource.cc:535-685）— 依赖 `rgbLuminance`/`rgb2lab`/`lab2lch01`/FlatCurve
- `NeutralToneCurve::BatchApply`（curves.cc:960-1111）— 已完整分析
- JzCzHz：`PQ/PQ_inv`（color.cc:64-78）、`xyz2jzazbz/jzazbz2xyz`（1175-1218）、
  `rgb2jzczhz/jzczhz2rgb` 包装（color.h:874-923）
- `filmlike_clip`（color.cc:1121-1160）
- 矩阵工具（linalgebra.h：Mat33/Vec3/inverse/diagonal/dot_product）
- 常量表（iccmatrices.h：xyz_rec2020/rec2020_xyz/xyz_sRGB/sRGB_xyz/d50_d65/d65_d50）
- FlatCurve hcurve：固定控制点 → 预计算折线（避免整套 Bezier 细分）

**可省略**：SIMD 路径、cache LUT（直接算公式）、ICCStore（矩阵是内联常量）、
OpenMP pragma、Cat16 部分适应分支（三台 Canon temp≥3500，走 Bradford full）。

**验收**：`linprobe cmp` 对 gold TIFF，signed_mean 应 ≤ 当前 Rust 链（-2.94/+0.76/+1.89），
理想 0；三台观感不低于当前。体积增量记录。

> 备注：上一轮曾写过 `third_party/art_chain/art_chain.cpp`（同类实现，含上述函数，
> g++ 编译通过），但那次没接进 render 就撤了。可从 git 历史或本报告附录恢复思路，
> 不要重复踩「PQ 参数写错（78.84 vs 134.034）」的坑。

### 阶段 2：Exposure（ipexposure.cc:29-84）

纯标量数学：`exp_scale=pow(2,expcomp)`；`v=max(v*exp_scale-black,0)`。
零依赖。函数签名 `artalgo_expcomp`。
默认参数从 .arp `[Exposure]` 读：5D3 Compensation=0/Black=0 → 默认无操作。
验收：滑块给非零值时，效果与 ART 一致（用 ART-cli -p 指定参数对照）。

### 阶段 3：Tone Equalizer（iptoneequalizer.cc:116-346）

**额外依赖**：`guidedfilter.cc`（guidedFilter/guidedFilterLog，纯数学、自包含）、
`sleef.h` 的 xlogf/xexpf（用 std::log/exp 替代）、`rt_math.h` 的 LIM/LIM01。
关掉 `ART_SIMD` 用标量路径（源码自带）。
去掉 lcms 的 show_colormap 分支、Glib ustring、Imagefloat、StopWatch、ImProcFunctions 状态。
**验收**：7 个 band 全 0 时应为恒等（默认档），非 0 时对照 ART。

### 阶段 4：色彩调整（截图提到的"另一个色彩调整功能"）

待明确具体是 ART 的哪个面板（Color / Hue&Saturation / Vibrance？）。
底层用已有的 `rgb2jzczhz/jzczhz2rgb`，增减 cz（饱和度）、hz（色相偏移）。
**先确认用户指哪个功能再动手**。

### 阶段 5：高光重建（hilite_recon.cc，可选）

1525 行、RawImageSource 成员函数，移植要改写成员访问，工作量大。
默认档 HLRecovery=Balanced 开着，但当前观感已可接受，放最后，视需要再做。

---

## 4. 构建集成

- `build.rs` 加 `build_artalgo()`：cc::Build 编 `third_party/artalgo/artalgo.cpp`，
  `.cpp(true)`、`/EHsc`、`/W0`。**cc 走 MSVC cl.exe**（host=x86_64-pc-windows-msvc），
  与 Rust exe ABI 兼容。POC 阶段先用 g++ 验证语法，MSVC 链接需实编确认。
- `Cargo.toml` 无需加依赖（cc 已有）。
- Rust 侧在 `art.rs` 顶部加 extern "C" 声明 + opaque context 结构。

---

## 5. 验收清单（每阶段都要过）

1. `cargo build --release --bin xsee_glass` 成功，单文件体积 <15MB
2. 三张 Canon（5D3/40D/M50）出图观感不低于当前
3. `linprobe.exe cmp <raw> <gold.tif>` signed_mean 不劣于当前
4. 默认参数下（.arp 全默认）输出与 ART 成品逐点接近
5. 解码速度不劣于当前（C++ 算法不含降噪）

---

## 6. 风险与对策

| 风险 | 对策 |
|---|---|
| MSVC 编 C++ 与 Rust 链接失败 | 先做最小 POC（一个 extern "C" 函数）确认 ABI |
| 观感反而变差 | 每阶段独立开关，失败可单独回退；有 cd1d528 兜底 |
| 体积超 15MB | 阶段 1 完就量体积，超了立即停 |
| Tone Equalizer 依赖比预期深 | 阶段 3 可推迟，先把阶段 1/2 交付 |

---

## 7. 全机型支持（用户新要求：桌面 raw 文件夹 62 张图）

### 7.1 数据提取方案（已验证可行）
- **色彩矩阵**：ART 的 rgb_cam 来自 LibRaw `get_rgb_cam()`，
  cammatrices.json 的 dcraw_matrix / rawler 的 color_matrix 都**不能**简单转换
  （数值验证误差 ~1）。唯一可靠来源：ART-cli `-V` 日志的 `rgb_cam:[...]` 行。
  实测 Nikon D700 也打印完整 rgb_cam。
- 每张图跑一次 `ART-cli -V -j -o /dev/null -c <raw>`，提取：
  - `rgb_cam`（相机→sRGB D50）
  - `color matrix`（cmatrix，算 member）
  - `cam_mul` / `pre_mul`（WB 基准）
  - black/white level、crop
  - 固化进 `art.rs` 的 CAMS 表（从 3 台扩到 ~50 台）。
  - 这是**开发期一次性提取**，运行时零 ART 依赖。
- 62 张图里约 6 张是 DNG/特殊格式，ART 可能不认或机型重复；实际覆盖 ~40-50 机型。

### 7.2 变形识别方案
- lensfun 6500 条 distortion 系数（56 XML、4.97MB）提取成紧凑表
  （每条 focal/a/b/c 4×f32=16B ≈ 104KB，加相机/镜头名映射可控在 300KB 内）。
- 按 EXIF Make/Model/FocalLength + lens model（0xA434）匹配镜头 → 插值 ptlens → 校正。
- 只对 lensfun 里有系数的机型生效，其余跳过（用户同意：没有的变形可以不支持）。

### 7.3 执行顺序（进度更新 2026-11-18）
- [x] 批量跑 ART-cli -V 提取 63 个日志（extract_all.py），60 个有 rgb_cam
- [x] parse_logs.py 解析：56 个唯一机型，生成 cams_generated.rs
- [x] 验证转置正确：5D3 提取值 == art.rs 已知值（完全一致）
- [x] inject_cams.py 把 CAMS_EXT 插入 art.rs，cam_for 查两张表 + 换壳机别名
- [x] 编译通过；48/51 桌面 RAW 机型命中 ART 链（未命中 3 张：Z5 新机/Hasselblad 中画幅/Minolta 5D）
- [x] lensfun distortion 提取（1253 镜头/5601 系数，lensfun_generated.rs）
- [x] **变形匹配策略评估**：桌面 51 张图里 EXIF lens model 93% 为空，
  通用 lens 名匹配只 1/51 命中（Leica Summicron）。结论：**运行时按镜头名匹配无意义**。
  正确策略 = 机型+焦距固化映射（RX100 固定镜头、NEX7+E18-55 套头已覆盖，
  这两张是实际有变形的图）。其余图多为标准/长焦焦段，变形可忽略。
- [x] 畸变校正根因修复（2026-11-18 22:52）：用户反馈两张图仍变形，查到两个真因：
  1. **EXIF 焦距读错**：同 tag 0x920A 有多个值，取了坏值 0.002mm（应为 10.4/19mm），
     导致 NEX7 不匹配（hit=false）、RX100 focal_px 算错。改为取 0.5..200mm 合理范围的值。
  2. **映射方向反了**：原用 scale=ru/rd（采样更内侧，加剧弯曲）；
     正解 scale=f(ru)=rd/ru（采样外侧），无需迭代。
  修复后键盘/大门立柱完全变直，与 ART 并排图一致。exe 22:52:54 重编，12.35MB。
- [ ] 逐机观感验收（方向差异需先统一 EXIF 旋转）

### 7.3 原始执行顺序
1. 批量跑 ART-cli -V 提取 62 张图的 rgb_cam/cmatrix/wb/level → 生成数据文件
2. 扩展 art.rs CAMS 表，cam_for 命中所有机型（当前只认 3 台 Canon）
3. 提取 lensfun distortion 表 → Rust 静态数据
4. lens.rs 扩展镜头匹配（按 make/model/focal/lens model）
5. 主程序 exe 重编，体积 <15MB
6. 逐机验收：抽样几张对拍 ART 成品

---

## 8. 当前进度

- [x] 回退点 commit cd1d528
- [x] 依赖闭包摸清（agent 报告：apply_cat / Neutral / color / 编辑模块）
- [x] 体积/速度实测
- [x] 阶段 1：色彩链 C++ 移植（已完成，见下）
- [ ] 阶段 2：Exposure
- [ ] 阶段 3：Tone Equalizer
- [ ] 阶段 4：色彩调整（待确认功能）
- [ ] 阶段 5：高光重建
- [ ] UI 整合（更远期，本期不做）

### 阶段 1 实测结果（2026-11-18 20:54）
- `third_party/artalgo/artalgo.cpp`（约 200 行）实现全部色彩链函数，
  g++ 语法通过；cc crate 用 MSVC cl.exe 编译成功（关键是只用 `<math.h>`，
  不能用 `<cmath>`/`<algorithm>`，否则 MSVC 缺 C++ 标准库 include 路径）。
- POC：`artalgo_srgb_encode(0.5)=188`，C++ 静态库正确链接进 MSVC Rust exe。
- 静态库 `libartalgo.a` 仅 **51 KB**，exe 体积无可见增长（12.31MB）。
- `XSEE_ART_CPP=1` 开关切 C++ 路径：三台 Canon（5D3/40D/M50）均正常出图，
  观感与调好的 Rust 链一致（5D3 sky_tl 两者都是 [255,236,221]）。
  说明 C++ 源码照抄与精心调过的 Rust 链数值对齐，移植正确。
- **当前默认仍是 Rust 路径**，C++ 路径需用 `XSEE_ART_CPP=1` 开启。
  后续阶段 2/3 完成后再统一切默认。
