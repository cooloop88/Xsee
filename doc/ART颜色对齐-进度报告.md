# ART 颜色对齐进度报告

> 2026-11-19。目标：xsee 的 RAW 显影颜色和 ART 1.26.11 逐像素一致（降噪/锐化暂不管）。
> 当前分支 `glass`，最新提交 `52b5821`。工作树有**未提交的中间改动**（见第 4 节）。

---

## 1. 已确认并实现的（均已提交）

主线已全部迁到 LibRaw，rawler 降为备选（`XSEE_USE_RAWLER`）。

| 提交 | 内容 |
|---|---|
| `c027432` | 主线全迁 LibRaw；Bayer 走 rcd + ART 色彩链；X-Trans 暂走 LibRaw 完整链 |
| `8cf0e92` | **X-Trans 完全照搬 ART**：`xtrans_demosaic.cc` 1348 行原样编译（+ shim），修 cblack 黑电平，Fuji 品红脸修复 |
| `32d1822` | 修 OM-5 偏差：机型表缺失 → 从 LibRaw `rgb_cam` 动态构造 Cam，所有机型走 ART 链 |
| `ee565ff` | 修 DNG/Canon 黑电平：黑电平藏在 `cblack`（如 2047）而 `black=0` → 用显著 cblack；加 `colcmp` 颜色对比工具 |
| `52b5821` | **搬 ART 直方图匹配算法**：`histmatching.cc` 核心函数 + `DiagonalCurve` 原样编译；GH4 色卡 avgAll 36.8→26.4 |

去马赛克层（rcd / xtrans）和色彩链（CAT/Neutral/sRGB）、直方图匹配曲线，都是 ART 源码原样搬过来的 C++，通过 C ABI + shim 接入，Rust 侧只做数据准备。

## 2. 全库颜色核对结果（59 张，ART-cli 出参考图 + colcmp 比色）

- **主流机型全部一致**（avgAll 15-27，差异来自降噪/锐化/JPG 压缩，已声明不管）：
  Canon 5D3=22.7、Sony 全系=17-23、Fuji X-T10=16、OM-5=26、Nikon D90=15、Pentax=14-16、Sigma SD9=9.8、Leica M8=0.8 …
- 少数偏差：PhaseOne IIQ（冷门中画幅）、老样本图（orf-sample / fuji-raf-sample）、Canon 450D（有 .arp）。
- 修直方图匹配后 GH4 从 36.8 降到 26.4（已核对图，和 ART 基本对上）。

## 3. 关键未解决问题 —— 用户指出：核心数据流没有照搬

用户明确指出：前面做的都是表面补丁，**真正的数据流和 ART 不一致**。

### ART 的真实流程（源码确认）

去马赛克**之前**，CFA 就已经完成减黑 + 逐通道白平衡 + 16bit 映射（`rawimagesource.cc:3340-3361`）：

```
c4 = (c==1 && !(row&1)) ? 3 : c        // 区分 G1/G2：0=R,1=G1,2=B,3=G2
rawData[row][col] = sub_black(rawData[row][col], cblacksom[c4]) * scale_mul[c4]
```

其中（`rawimage.cc:548-550`）：

```
scale_mul[c] = (pre_mul[c] / dmax) * 65535.0 / (white - cblack[c])
```

- `pre_mul[c]`：白平衡乘数（as-shot / 灰度世界统计），已按 max 归一
- **白平衡融进 scale_mul，在去马赛克之前逐通道乘**
- 黑电平是逐通道 `cblack[c4]`（区分 G1/G2），不是标量
- 去马赛克后**不再单独做白平衡**

### 我们当前流程（错误）

```
u16 CFA 原样 → rcd/xtrans → (结果 - black) / (white-black) → ArtPipe::new(cam, wb) 里再乘 wb
```

- 原始 u16 直接喂去马赛克（`libraw.rs` 旧版 `d.iter().map(|&v| v as f32)`）
- 白平衡**推迟到去马赛克之后**
- 黑电平用单一 `max(cblack)`

**为什么这是根本问题**：rcd / xtrans 是**非线性算法**（方向判别、梯度、CIELab 都依赖相邻像素比值）。白平衡在去马赛克前逐通道乘 vs 之后统一乘，结果**不等价**。这解释了为什么主流机型"碰巧接近"（白平衡系数接近 1 时差异小），而白平衡偏离大的机型（老样本、色卡）偏差明显。

## 4. 未提交的中间改动（暂停时的状态，未编译验证）

工作树有 3 个文件的未提交改动，是照第 3 节公式重构数据流的**初稿**：

- `libraw.rs`：
  - `prepare_cfa()`：按 `CFA' = (raw - cblack[c4]) * scale_mul[c4]` 准备 CFA（0..65535 域，统计 WB 已乘进）
  - `stat_pre_mul()`：8×8 块灰度世界统计 pre_mul（照 ART）
  - `art_scale_mul()`：`pre_mul * 65535/(white-cblack)`，含 D700 verbose 日志 golden test
  - `wb_compensate()`：把统计 WB 补偿回 as-shot/.arp custom 的 net 乘数
  - `rcd_demosaic` / `xtrans_demosaic`：改为吃 prepare_cfa 后的数据
  - `develop_planes` 返回值增加 `pm`
- `art.rs`：`render()` 增加 `pm` 参数，用 `wb_compensate` 修正 net
- `rawdev.rs`：传递 `pm`（rawler 老链传 None）

**状态**：未完成、未编译、未验证。不要当作可用代码。

## 5. 下一步（恢复后从这里继续）

1. **编译验证**第 4 节的初稿（先确认能过）
2. **核对 pre_mul 来源**：ART 的 `pre_mul` 优先用 as-shot cam_mul（`rawimage.cc:447-450`），forceAutoWB 时才用统计值。初稿只实现了统计灰度世界，需要确认默认档走哪条
3. **golden test**：用 D700 verbose 日志核对 `scale_mul`；用几台机型的 `stat_pre_mul` 对拍 ART -V 日志
4. **修正白平衡补偿**：确保 `prepare_cfa` 乘进统计 WB 后，最终仍能回到 as-shot WB（ART 的 WB 模块行为）
5. **回归全库 59 张**：确认主流机型不退化，老样本/色卡偏差收敛
6. 编译 xsee_glass.exe，量体积，提交

## 6. 关键文件/路径

- ART 源码：`work/oss_raw/ART-1.26.11/src/engine/`
  - `rawimagesource.cc:3340-3361`（scale_colors，CFA 减黑+scale_mul）
  - `rawimage.cc:447-450, 548-550`（pre_mul / scale_mul 公式）
- 移植 C++：`third_party/libraw_bridge/`（`libraw_bridge.cpp` / `rcd_demosaic.cpp` / `xtrans_demosaic.cc` + `xtrans_shim.h` / `histmatch.cpp`）
- Rust：`libraw.rs`（解码+数据准备）、`art.rs`（ART 色彩链+曲线）、`rawdev.rs`（显影入口）
- 工具：`bin/colcmp.exe`（RGB 三通道色差）、`bin/lrtest.exe`（看 LibRaw 元数据）、`work/artprobe/batch_color.py` + `analyze_color.py`（批量核对）
- ART 参考图缓存：`work/artprobe/artref/`、verbose 日志：`work/artprobe/logs/`
