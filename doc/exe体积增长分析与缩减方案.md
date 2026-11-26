# exe 体积增长分析与缩减方案

> 状态：**调查与方案完成，代码未改动**（2026-11-26）。
> 起因：用户反馈"以前编译出来 15 兆，现在 20 兆，多出来的 5 兆是哪来的"。
> 本文回答两问：① 体积为什么涨；② 不靠编译开关还能怎么砍。
> 定位用「文件名 / 函数名」，不写行号（工作区仍在改动，行号会漂移）。

---

## 0. 结论

1. 当前 `target/release/xsee_glass.exe` = **21,215,232 字节（20.24 MB）**。"15 兆"是 ART 链刚移植完时的旧基线（11-18 实测 12.31~12.35 MB），此后整条 RAW 解码引擎从零长出来。
2. 多出来的体积**不是某一个改动**，是两个原因叠加：
   - **主因（代码本身长大）**：LibRaw 0.22.3 全量 90 个 cpp + 11 个桥接文件静态编进主程序，`liblibraw.a` 达 8.46 MB；同期 GPU 链从 wgpu 改原生 D3D12。
   - **次因（编译开关）**：`Cargo.toml` 有一处**尚未提交**的改动，把 `lto = "thin"` / `codegen-units = 1` 改成了 `lto = false` / `codegen-units = 16`，注释自带"exe 略大"。
3. 想**大幅**缩减（>3 MB）只有两条路，且都要碰功能边界：剪掉 rawler 链（**需先补 LibRaw 对接层接口**，见方案 1 修订）、按调用面裁 LibRaw 79 文件清单。
4. 纯无损手段（编译开关 + 资源挑瘦）合计不超过 3 MB。砍皮肤、砍嵌入资源是零头，不用碰。

---

## 1. 体积账本：钱花在哪

### 1.1 exe 段构成（objdump 实测）

| 段 | 大小 | 占比 |
|---|---|---|
| `.text`（代码） | 15,269,004 B（14.56 MB） | 72% |
| `.rdata`（常量/字符串/嵌入资源） | 4,542,600 B（4.33 MB） | 21% |
| `.data` | 583,680 B（0.56 MB） | 3% |
| `.pdata` | 462,732 B（0.44 MB） | 2% |

代码段是绝对主体。所以"减体积"本质就是"减静态链接进来的代码"。

### 1.2 静态 C/C++ 库（`build.rs` 用 `cc` 离线编）

| 静态库 | 体积 | 内容 |
|---|---|---|
| `liblibraw.a` | **8.46 MB** | LibRaw 0.22.3 共 79 个 cpp（`sources.txt` 官方清单）+ 11 个桥接文件 |
| `libgpr_vc5.a` | 230 KB | GoPro VC-5 小波解码器（20 个 C 文件） |
| `libartalgo.a` | 52 KB | ART 1.26.11 自包含算法 |

`liblibraw.a` 内部最大的编译单元：

| .o 文件 | 大小 | 说明 |
|---|---|---|
| `stage_ops2.o` | 1.43 MB | ART 算子（color_correction 等 7 模块） |
| `stage_ops.o` | 0.99 MB | ART 算子（exposure / hsl / tone / lab 等） |
| `lens_exif.o` | 0.50 MB | 2,454 行，EXIF 畸变曲线 |
| `aahd_demosaic.o` | 0.30 MB | LibRaw 自带去马赛克 |
| `sharpen.o` | 0.26 MB | 1,686 行 |
| `cameralist.o` | 0.23 MB | 机型列表 |
| `ca_correct.o` | 0.22 MB | 2,586 行 |

### 1.3 嵌入资源（合计 <600 KB，不是大头）

| 资源 | 大小 |
|---|---|
| `art_dcp.bin` | 133 KB |
| `resources/camconst.json` | 173 KB |
| `resources/skins/图标/05-ph_bold.icons` | 88 KB |
| `builtin.skin` | 8 KB |
| HLSL 五种 | 约 50 KB |

`resources/skins` 全部 4 MB 是**磁盘文件、运行时读取**，根本没进 exe——砍它对体积零收益。

---

## 2. 增长溯源：5 MB 从哪来

### 2.1 时间线（git 提交历史 + 文档记录）

| 时点 | 体积 | 事件 |
|---|---|---|
| 11-18 | 12.31~12.35 MB | ART 链移植完成，`doc/ART算法移植计划.md` 定目标 <15 MB、硬上限 20 MB |
| 11-19 起 | 逐步增长 | LibRaw 官方 79 文件编进主工程（`d98e20ad`） |
| 11-19~11-21 | 继续增长 | 路线 A 全链：LibRaw + ART rcd + ART 色彩链、X-Trans 1348 行原样编译、直方图匹配（`9b0f2c49`/`c0274327`/`8cf0e92e`/`52b58218`） |
| 11-24~11-26 | 继续增长 | GPU 编辑管线从 wgpu 改原生 D3D12（`6c1b5f86`），新增 `Win32_Graphics_DirectComposition` feature |
| 11-26 01:10 | **20.24 MB** | 当前产物 |

**判断**：用户记忆里的"15 兆"对应 ART 链时代（那时还没 LibRaw、没 X-Trans、没原生 D3D12）。从 15 到 20 的增量，主要是这一整批 RAW 引擎功能。

### 2.2 两个原因的权重

**原因 A：静态 C++ 解码链（主因）**
`build.rs` 现在把 LibRaw（90 cpp）、VC-5（20 C）、artalgo 全量静态链接。这些在 `d98e20ad` ~ `bcc07492` 一系列提交里陆续进来。`.text` 涨到 14.56 MB 就是直接证据。

**原因 B：编译配置被改成"体积不优化"（次因，且未提交）**
`Cargo.toml` 工作区当前状态：

```toml
- lto = "thin"          + lto = false
- codegen-units = 1     + codegen-units = 16
```

这是为编译提速改的（注释写"改一行 editor.rs 全量重编实测 5 分 51 秒"，改后增量才生效），代价注释已写明"exe 略大"。LTO 做跨模块内联与死代码消除，关掉通常增大 1~3 MB。

> 注：这次对照实验（独立 target 目录编 thin LTO 版本）因 MSVC 在独立目录编 `libraw_bridge.cpp` 报错未完成，**LTO 的确切贡献未量化**。要精确测量，需在正式 target 上把两行改回后重编一次再比。实验产生的临时目录已删除，`Cargo.toml` 已完整恢复。

---

## 3. 缩减方案（按收益排序）

### 方案 1：剪掉 rawler 链 ★推荐（**前提：先补 LibRaw 对接层**）

> **2026-11-26 修订**：初版写"只砍平时不执行的兜底、损失很小"，经逐调用点复核**该判断过乐观**。rawler 在本项目里不止做"兜底解码"，还被预览层与颜色标定层共用；直接剪会断功能，必须先补桥接。修订如下。

**性质**：先补接口、再剪代码的两步改造；收益最大的单点，但不是无损剪刀。

**依据**：`rawdev.rs` 写着"LibRaw 是默认主线，rawler 降为备选"，那是**全幅显影**这一条支。但 rawler 另有三处职责不在该支：

| rawler 用途 | 位置 | LibRaw 底层能力 | `libraw.rs` 对接层 |
|---|---|---|---|
| 全幅显影兜底 | `develop` 主线末段 | `dcraw_process` | ✅ 已有 `lr_dcraw_bgra` |
| 档内预览图 | `preview_rawler` | `dcraw_make_mem_thumb` | ❌ 未接 |
| 参照图缩略图 | `reference_uncached` | 同上 | ❌ 未接 |
| 尺寸/方向测量 | `measure` | `imgdata.sizes.flip` / `width`/`height` | ❌ 未接（`LRImage` 无方向字段） |

**关键阻塞点**：`reference()` 被颜色标定层三处共用——`calibrate_to_preview`、`display_finish`、`match_luma_to_preview`。即使用 LibRaw 主线出图，颜色对齐仍可能走 rawler 的缩略图兜底（典型：只有小缩略图、无预览段的 DNG，如 Xiaomi MI 8）。**格式覆盖面不是障碍**（LibRaw 覆盖 rawler 全部 29 种扩展名，机型库 1290 vs 739），障碍只在对接层没把 LibRaw 已有的缩略图/尺寸/方向接口暴露给 Rust。

**改造顺序**：
1. 在 `third_party/libraw_bridge/libraw_bridge.cpp` 补 3 个 `extern "C"`：缩略图 BGRA（`dcraw_make_mem_thumb`）、尺寸（`imgdata.sizes.width/height`）、方向（`imgdata.sizes.flip`）；`libraw.rs` 加对应声明。
2. 把 `preview_rawler` / `reference_uncached` / `measure` 逐个切到 LibRaw 实现，跑 `verify raw` 比对标定结果无回归。
3. 最后再摘 `rawler::` 引用与 Cargo 依赖。

**工作量**：主程序 26 处 `rawler::` 引用，集中在：

| 文件 | 引用数 |
|---|---|
| `rawdev.rs` | 18 |
| `art.rs` | 3 |
| `dcp.rs` | 3 |
| `x3f.rs` | 2 |

（`bin/verify.rs`、`bin/rawcmp.rs`、`bin/linprobe.rs` 的 18 处属于 probe bin，不影响主 exe。）

**收益**：剪净后预计 2~3 MB（rawler 源码约 3.3 MB）。

**代价**：LibRaw 打不开的档会失去兜底。经复核实际影响很小——JXL 压缩 DNG 的能力在 vendored 时已随 `jxl-oxide` 一起砍掉，X3F 由自写 `src/x3f.rs` 接管，两边都不依赖 rawler。

**前置验证**：先跑 `verify raw` 确认 62 档全过（当前基线 62 成功 / 0 失败），每完成一步改造重跑一次。

### 方案 2：LibRaw 79 文件清单瘦身

**性质**：有风险，需逐函数核对，工作量大。

**依据**：`build.rs` 把官方全清单 79 个 cpp 全编了，但 Rust 侧 `libraw.rs` 实际 extern 的函数只有约 12 个（rcd / xtrans / deconv / ca_correct / lenscorr / green_eq / line_denoise 等）。两个 `stage_ops` 文件合计 7,946 行、2.42 MB，导出的 exposure / hsl / tone / channel_mixer / lab / color_correction 等模块多数主程序没声明、没调用。

**做法**：按实际 extern 面裁 `extern "C"` 导出和对应实现，再调 `third_party/libraw_bridge/sources.txt`。

**收益**：1~2 MB。

**风险**：**不能按 Rust 调用面直接删**——LibRaw 内部的 `open` / `identify` / `dcraw_process` 也会调到部分算子。必须逐函数确认无内部引用。

### 方案 3：编译开关（已在本轮调查中量化方向，未实施）

出正式版时把 `Cargo.toml` 两行临时改回：

```toml
lto = "thin"
codegen-units = 1
```

**收益**：预计 1~3 MB（未实测）。**代价**：全量重编约 3~6 分钟，之后日常改代码会重回慢速增量。

### 不值得动的项

| 项 | 原因 |
|---|---|
| GPR VC-5（230 KB） | 换来 GoPro 格式支持，性价比高 |
| 嵌入资源（<600 KB） | 合计太小 |
| `resources/skins`（4 MB） | 磁盘读取，不在 exe 里 |
| OpenMP flag | 收益 100~300 KB，但后处理从并行退串行，大图明显变慢 |

---

## 4. 建议执行顺序

1. **先做方案 1**：语义边界清晰（备选链），风险可控，收益最大。跑 `verify raw` 扫清前提后剪。
2. **再看方案 3**：出正式版时改回两行 LTO 配置，属于常规操作。
3. **方案 2 放最后**：只在上面两步之后体积仍不达标时做，且必须逐函数核对 LibRaw 内部调用。

**目标**：方案 1 + 方案 3 合计可把 exe 压回 15~17 MB 区间；再叠加方案 2 有望接近 15 MB 旧基线。纯无损手段（方案 3 + 资源挑瘦）上限约 3 MB，单靠它到不了 15 MB。

---

## 5. 本次调查的工作区状态

- **代码未改动**：只动了 `doc/` 报告与 `.workbuddy/memory/` 日志。
- **`Cargo.toml`**：对照实验期间临时改过，已用备份完整恢复，仍是原来的 `lto = false` / `codegen-units = 16`。
- **正式产物**：`target/release/xsee_glass.exe` 未动，仍是 01:10:23 / 21,215,232 B。
- **临时目录**：对照实验的 `target_lto_test`（856 MB）已删除。
