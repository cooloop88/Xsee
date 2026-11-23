# GPU RAW 处理调研（2026-11-22）

样本四家（源码在 `work/oss_raw/`，另有 darktable 5.6.2 源码与 LibRaw/ART/RawTherapee 旧档），
外加 FlashRaw 的 web 调研报告。结论先行，依据在后。

---

## TL;DR

1. **全 GPU 显影管线在 Windows + Rust(wgpu/DX12) 已经工程化**，LightCraft 是活样板（纯 Rust + wgpu，
   Windows 默认 DX12，24MP 拖滑杆 3.9ms/帧）。不再是 darktable 那种"CPU 解码 + GPU 后期"的半 GPU 方案。
2. **旧结论「GPU 收益在显示层不在解码」要修正为**：显示层仍是第一收益；解码段里
   **数据并行部分（去马赛克/降噪/unpack 规整）可上 GPU，熵解码（Huffman/lossless JPEG）留 CPU**——
   这是 FlashRaw 作者实测的边界（GPU unpack 裸 u16 反而输 CPU：2.3ms vs 6.4ms/47MP，带宽受限）。
3. **Xsee 收益排序**（详见第三节算账）：
   - ① NLMeans 降噪上 GPU —— 自包含、经典 GPU 赢家，331ms → 预计 10~30ms，ART 色彩链零接触；
   - ② 滑杆拖动实时预览走 GPU —— 「顺滑」的正解，LightCraft 实测拖动 3.9ms vs CPU 22~42ms；
   - ③ RCD 去马赛克上 GPU —— 工程量最大、ART 对齐风险最高（FlashRaw 都没敢把 RCD 上 GPU），
     放最后或只服务全屏 1:1 档。
4. **解码器现在不换**。LibRaw 留任；FlashRaw 作为"将来可选的纯 Rust 解码器"观察对象
   （7 周新项目、Windows GPU 路径作者都没测过）。
5. Xsee 的 GDI 窗口架构不必推翻：第一阶段 GPU 离屏渲染 + readback 回 BGRA 走现有 blit 即可吃到
   大头收益；直绘 texture（零 readback）是后续选项，代价是引入 wgpu/互操作窗口层。

---

## 一、四家样本各是什么、能搬什么

### LightCraft 0.21.1 —— 最值得抄，当"工程纪律教科书"

- **是什么**：开源非破坏 RAW 编辑器（Lightroom 替代），纯 Rust workspace，
  `crates/gpu` 用 wgpu compute（WGSL）在 Metal/Vulkan/DX12 上算同一条显影链。
  主打「GPU-accelerated, CPU-exact」——**CPU 管线是 oracle**，GPU 算同一段。
- **架构**（docs/gpu-pipeline.md，全文值得通读）：
  - **Buffers not textures**：图像就是 `array<f32>`，用 CPU 的交错布局（RGB 1~3 通道），
    upload/readback 是纯 memcpy，没有布局转换。
  - **kernel 按 CPU 函数一比一镜像**：`geom/resize/blur/map/mask/finish`，每个 WGSL 对应一个命名的
    CPU 函数；精确查表（tone LUT、sRGB LUT、曲线 LUT、重采样 taps、OkLab 矩阵）**从 CPU 值上传/生成进
    WGSL prelude**——这是它敢宣称 CPU-exact 的根基。
  - **共享参数层**：`pipeline::plan` 让 CPU/GPU 两侧拿同一份有效参数，"两侧不可能漂移"。
  - **Stage cache**：GPU 版 `GpuStages` 挂在 CPU `StageCache` 里、同 key（源身份+geo+lin_key+半径），
    滑杆拖动 = 一次 `finish` dispatch + readback。
  - **buffer 池**：丢进池按精确尺寸回收（≤2GB）——"新建+清零 100~300MB buffer 的开销 ≈ pass 本身"。
- **对齐纪律**（我们最关心的）：等价测试 CPU vs GPU 按 8bit sRGB 比较，
  界线 **mean |Δ| < 0.5 LSB，max ≤ 3 LSB**；实测 M4 Pro/AMD RADV/lavapipe/WARP 全部 **max 1 LSB**。
  剩余差异来源：f32 vs f64 坐标、fast-math 超越函数、box filter 求和顺序——都低于 1 个 8bit 步。
- **Windows 血泪清单**（每条都是真实 issue 换来的，第二节汇总）。
- **性能**（作者实测，24MP）：

  | 场景 | CPU | GPU |
  |---|---|---|
  | loupe 冷启动（含 upload） | 415 ms | 32 ms |
  | 曝光滑杆拖动（暖） | 22–42 ms | **3.9 ms** |
  | NR 拖动（暖，1920×1280） | 186–471 ms | **10–18 ms** |
  | 导出 6000×4000 | 1037–1414 ms | 291–330 ms |

  设备创建+编 kernel ~0.4s/进程，启动后台线程预热，`ready()` 非阻塞询问。
- **不硬分块**：超 storage buffer 上限（24MP RGB f32=275MiB）直接回 CPU——因为邻域大的 filter
  （guided filter、dark channel）分块要宽 overlap+两遍 plan，不值。**这与我们「影不裁」的取舍同款。**
- **直绘**： adopt 窗口的 wgpu 设备，草稿渲染直接落 `Rgba8Unorm` texture 给 egui 画——零 readback。
  RTX 5070 实测拖动 1.69ms vs 带读回 2.05ms（差距随 loupe 尺寸/4K 屏变大）。

### Redlamp 0.3.5-alpha —— RAW 域全 GPU 的架构教科书（Swift/Metal，代码不可搬，思路全可搬）

- **是什么**：macOS/iOS RAW 编辑器（Tuist/Swift）。**LibRaw 只做 open+unpack，其余全自己的、全 GPU**：
  黑电平、白平衡、高光重建、镜头 shading、去马赛克、色彩，场景线性管线。
- **管线**（docs/raw-pipeline.md）：解码进沙盒 XPC 服务 → 样本+标定回传 → SessionBuilder
  **一条 command buffer** 编码 raw 域各段 → `rgba16Float` **mipmap 金字塔**（每半分辨率一层）：
  1. normalize（黑电平/行带偏移/白电平直方图截顶、as-shot 归一）
  2. 热点修复（8σ 且 2× 邻域最亮才替换，防误杀真高光）
  3. 高光重建（Zhang-Brainard 常色度情形，立方根空间拟合色偏；rev2 联合预测防台阶）
  4. DNG gain map（镜头 shading）
  5. 去马赛克：Bayer 用 **Menon 2007 方向滤波 4-pass + 平坦区双 demosaic 混合**（按噪声 σ 判定）；
     X-Trans 用 **Markesteijn（从 LibRaw CDDL 移植）单 pass**，**按 256 行 band+16 行上下文分块**
     （~120MB/6240px 宽）——若我们将来把 xtrans 搬 GPU，这是现成分块参数。
- **值得抄的三个设计**：
  - **keep-below-black**（DN-12）：normalize 不钳 0，负值保留穿过 demosaic/金字塔/降噪（平均回真值），
    到读取处再钳——在 ISO 51200 上，提前钳 0 会把暗部红抬 39%、蓝抬 27%，降噪救不回来。
    （对照：我们链上哪儿在提前钳？值得查一次。）
  - **process version / raw revision 双轨稳定性**：渲染改动进新 process version；raw 域改动进 raw revision，
    旧 edit 用"变体 session"按旧 revision 重建金字塔渲染，新旧互不惊扰。
    ——和我们 ART 对齐的诉求同构，将来 GPU 化改任一段都要这套闸门。
  - **camera bench**：每相机与机内 JPEG 比 ΔE2000（mean<0.5 worst<2）才承认支持。
- **性能锚点**：24MP 首建金字塔 ~0.71s、变体重建 0.64s（M1 Ultra 负载下）。

### FlashRaw 0.4.0 —— 解码器观察对象（暂不动）

- **是什么**：纯 Rust RAW 解码库（MIT/Apache，ybouane，2026-10 立项，125★，3 releases/7 天），
  ~40 格式，crates.io + PyPI（有 win_amd64 wheel）+ C/C++/LibRaw 兼容层。
- **GPU 架构**（docs/gpu.md）：wgpu/WGSL，Vulkan/Metal/DX12/GL 原生。**熵解码留 CPU**（顺序性），
  GPU 接管：位解包→线性化 LUT→黑白归一→去马赛克→WB→色彩矩阵→sRGB 编码→方向，
  **融合成每个 band 一次 dispatch**（无全尺寸中间缓冲）。结果可驻留 GPU（`to_texture()` 出
  `Rgba8Unorm`），可注入自己的 wgpu device 零拷贝互操作。
- **自测数字**（全 Metal/M1 Ultra，无独立显卡测量）：RAW→sRGB 比 LibRaw dcraw_process 快 8.8~17.9×；
  47MP CPU 34.5ms vs GPU 驻留 8.5ms（kernel 5.8ms）。
- **关键短板**：**GPU 去马赛克只有 bilinear/half-size/edge-aware/AHD，PPG 和 RCD 是 CPU-only**
  ——我们用的恰是 ART rcd；无高光恢复/降噪/镜头校正的 GPU 路径；DNG 相机 profile 走 CPU。
- **Windows**：代码支持 Vulkan/DX12，但**作者没测过**（README/CI/windows wheel 均无 GPU 验证），
  自述"Windows 不定期测试"。要用 = 我们当第一个实测者。
- **结论**：解码器替换收益被熵解码边界封顶（他自测对 lossless JPEG 文件只有 5~6% 收益），
  而我们 LibRaw 链刚全部对齐 ART，不动。观察它的格式覆盖增速。

### RapidRAW 1.7.0 —— WGSL 写法参考库

- Tauri(Rust)+React；解码用 **rawler**（我们已 vendor 的同一家）+ macOS Apple 原生 RAW。
- GPU 全在 `src-tauri/src/shaders/*.wgsl`（13 个：blur/guided/demosaic/develop/display/fog/relight…）
  + `src/render/gpu`。规模小、直白，适合当"某类算子的 WGSL 怎么写"的随手参考，
  架构上没有 LightCraft 那种 oracle 纪律。

### darktable 5.x OpenCL —— 对照系（GPL-3，代码不可抄，策略可学）

- 54 个 .cl kernel 覆盖整条 pixelpipe：RCD/PPG/VNG/LMMSE/Markesteijn 去马赛克全在 GPU
  （RCD 自 3.6/2021 就是 GPU-first）；**AMaZE 是例外**——2020 年其 OpenCL 版出伪影后 CPU-only 四年，
  2026-11 才重写合并，且马上追加专门提交修"precise division""border corners 对齐 CPU"
  ——GPU/CPU 对齐是真工程量，不是顺手的事。
- 解码（LibRaw）/EXIF/缩略图 I/O 不上 GPU；官方口径"nothing in darktable that only runs on GPU"
  ——**每个模块都保有 tuned CPU 实现，任何 OpenCL 错误→自动 CPU 重算**，回退零惊扰。
- 显存预算公式：（总量−600MB 强制头寸）×opencl_fraction；UMA 设备再乘 0.5 共享内存系数。
- **分块是兜底不是性能特性**："always slower, sometimes up to 10×"；laplacian 类模块根本不能分块。
- **逐模块成本模型**：CPU/GPU 工作量估计比值超"advantage hint"就路由 CPU——"便宜模块不值得
  一次 dispatch"的官方答案（flashraw 的 Backend::Auto 实测成本模型同理）。
- 实测：整管线 2.2~3×；官方单模块口径"often as much as 10×"；小显存（2GB）+分块反而比 CPU 慢
  （Pixls 实例：换 6GB 卡才解决）。
- **警告：darktable kernel 是 GPL-3，Xsee 不可拷代码，只能学策略。**
- **LibRaw 维护者官方立场**（2025-01 论坛）：库只管解码解压；压缩 RAW 结构性无并行收益；
  传输成本吃掉 LUT 上 GPU 的收益；"debayering should be done outside of LibRaw"——
  官方背书我们「解码留 CPU、显影段自己上 GPU」的分工，也印证"解码器不换"。

---

## 二、Windows + wgpu 工程纪律清单（LightCraft 真实 issue 换来的，直接抄）

1. **Windows 上把 DX12 设为默认（注意：wgpu 自身默认仍是 Vulkan，#2719 至今没翻）**：wgpu 枚举
   adapter 时会把实例里每个后端的驱动都加载一遍，一个会崩的 Vulkan 驱动（Intel igvk64.dll, UHD630）
   会在开窗前带走整个进程，且不可捕获——LightCraft 因此只让 wgpu 碰自己要用的后端，DX12-first、
   Vulkan 当 CI 备路。收益侧：Windows compute 实测 DX12 可比 Vulkan 快 ~6×（wgpu 讨论 #9020）。
   选卡别信 `power_preference`（它只是提示，#8793 有 HighPerformance 仍选中 iGPU 的实例）——
   `enumerate_adapters()` 后按名字/设备类型过滤。
2. **强制 FXC 编译器**（d3dcompiler_47.dll，系统自带）：wgpu 默认 Auto 会捡 PATH 上随便哪个
   dxcompiler.dll，配旧 DXC 缺 dxil.dll → "DXIL 未签名" 警告被当错误 → device lost → 开不出窗。
3. **FXC 两个编译坑**：`ptr<function,array>` + 循环变量索引、`vec4` 左值循环变量下标赋值
   （X3550 强展开→X3511 失败→整个模块建不出来）；工作数组放 `var<private>` 模块作用域、
   用 `array<f32,4>` 累加可绕。NVIDIA DX12 驱动还会把 FXC 合并的 16B store 跑错位
   （GTX 1070 实证）——存储步进加 1 元素间隔可绕。
4. **防 TDR 分段提交**：每个 stage 后 submit，且每 16M kernel 调用 flush 一次；
   逐像素段按 ~4MP 分 band。Windows TDR ~2s，慢 iGPU 上整段大提交会被 watchdog 杀且错误不上报。
5. **每 render 错误作用域**（OOM/validation/internal，线程局）+ readback 超时（60s）+
   **黑屏哨兵**：结果 buffer 先清零、逐像素段保证 alpha=255 全写——发现没写就"这帧回 CPU"；
   纯黑帧（n≥4096）单独回 CPU 重渲。致命错误（device lost/panic）才整进程停 GPU。
   设备创建前写 `gpu-init.marker`，成功后删；下次启动还在 = 上次死在驱动里，默认关 GPU 启动。
6. **等价测试进 CI**：CPU oracle vs GPU，8bit 意义上 mean<0.5 LSB / max≤3 LSB；
   软件适配器（WARP/lavapipe）可当无卡机器的测试载具（LightCraft 实测同样 max 1 LSB）。
   别追求逐位一致：WGSL 浮点允许实现宽松（FMA 收缩、abstract/relaxed 求值），跨厂商不保证
   bit-match——LightCraft（容差 1 LSB）和 darktable（专提交修 precise division）都走容差验证路线。
7. **buffer 池按精确尺寸回收**；**设备创建 0.4s 放后台线程**，首个渲染不等它。
8. **storage buffer 上限检查逐 buffer 做**，超限该帧回 CPU（不硬分块）。

---

## 三、Xsee 收益算账（对照现有分段）

现有链（`rawdev.rs::develop_bgra_core`）：LibRaw unpack+decode → ART rcd 去马赛克 →
ART 色彩链（`art::render`）→ 畸变校正 → `luma_denoise`(NLMeans)/`chroma_denoise` → GDI blit。
打点现成：`XSEE_RAW_TIME`（decode+demosaic / ART色彩链 两段）；分段明细 `artbench.rs`。
本机 RTX 3080（10GB，Vulkan/DX12 全通吃），比上述所有实测卡都强。

| 段 | 上 GPU？ | 预期 | 风险 | 备注 |
|---|---|---|---|---|
| 熵解码（LibRaw unpack） | ✗ | — | — | 顺序性，FlashRaw 实测 GPU 输 CPU |
| ART rcd 去马赛克 | △ 最后 | 24MP 秒级→百ms 级 | **高**：色彩细节口径变，ART 对齐要重验 | FlashRaw/谁都还没把 RCD 上 GPU；先只考虑 1:1 档 |
| ART 色彩链 | ✗（暂） | 点算子+查表，CPU 已够快 | — | 若进 GPU 管线顺势融合，不单独上 |
| **NLMeans 降噪** | ✓ **第一** | 331ms → 10~30ms | **低**：自包含，进出都是 BGRA，oracle 可比 | LightCraft 同段 186~471→10~18ms |
| 畸变校正（ Sony/Fuji warp） | ✓ 顺带 | warp 是 geom kernel 标准活 | 低 | 有 coverage mask 的边界精度坑（LightCraft 区间算术方案可抄） |
| **滑杆拖动实时预览** | ✓ **第二** | 每拖全链重算 → 单 dispatch | 中：要缓存"解码后线性源"上 GPU | 这就是「顺滑」差距的正解；首阶段离屏+readback 回 GDI，不推翻窗口架构 |

注：我们的预览管线已是 ACR 同构（1100px 预览档+单飞+合并），拖动痛点在 1:1 放大档与全屏档。
GPU 段的 stage cache 挂进现有 `pane_prev`/基准缓存语义即可（同 LightCraft 的 GpuStages⊂StageCache 做法）。

## 四、建议路线

- **Phase 1（先做，最小切口）**：`luma_denoise` NLMeans 搬 WGSL。接口不动（BGRA 进出），
  CPU 版本降级为 oracle + 回退；等价测试（mean<0.5/max≤3 LSB @8bit）+ `XSEE_ART_TIME` 计时对比。
  参考实现：LightCraft `map.wgsl`（luminance/colour NR）+ Redlamp `Denoise.metal`（Anscombe+NLM）+
  mpv 的 GLSL `nlmeans`。注意 WGSL 生态没有现成 NLMeans crate，这是移植不是捡现成；
  且单 dispatch 超 ~7s 会撞设备超时返回空输出（wgpu#4988）——NLMeans 按块分 dispatch，
  顺带契合 TDR 分段纪律。
- **Phase 2**：预览拖动路径——解码后线性源驻留 GPU，滑杆只重跑 finish 类点算子 dispatch；
  readback 回 BGRA 走现有 GDI blit。之后视需要再评估 texture 直绘（需 wgpu 窗口层，另案）。
- **Phase 3（可选）**：畸变 warp 上 GPU；RCD 去马赛克评估（先 1:1 档，ART 对齐按 Redlamp 的
  process-version 闸门纪律走，不上不改口径）。
- **不做**：换解码器；熵解码上 GPU；超 buffer 上限硬分块。

## 五、同图实测横评（2026-11-22，OM-5 Mark II 20.5MP ORF，RTX 3080 机器，静场稳态）

| 工具 | 路径 | 全幅显影+出图 | 备注 |
|---|---|---|---|
| FlashRaw 0.4.0 | GPU（Vulkan，Windows 首测通过） | 1.5s | --json：kernel 仅 **20.2ms** + 上传 3.9ms/下载 38.7ms + 熵解码 123ms；~700ms 是**每进程 wgpu 初始化+着色器编译**。嵌入长驻进程单图 ≈ 0.2s |
| FlashRaw 0.4.0 | CPU | **0.72s** | 全场最快 |
| darktable 5.6.2 | GPU（OpenCL 确认挂上） | **~3.0s** | `-d perf`：像素管线仅 **0.596s**（demosaic GPU 0.25s），~2.4s 是进程启动 |
| darktable 5.6.2 | CPU（--disable-opencl） | ~2.9s | GPU≈CPU，这条链瓶颈不在 GPU 段 |
| RawTherapee 5.13 | CPU | 2.7s | |
| Xsee | CPU（LibRaw+ART rcd+ART链） | 3.7s | decode+demosaic **1.40s** + ART 色彩链 **2.22s**（大头在色彩链 → Phase 2 收益段） |
| LightCraft 0.21.1 | — | 退出 | **ORF 不支持**（OM-5 II / E-M5 III 都静默回落内嵌缩略图；CR3 可真解码 6000×4000，管线本身没问题） |

**两个测量陷阱（教训）**：
1. **darktable 冷 `--configdir` 会吃 ~13s 初始化**（建库/模块/rc），显影本身 0.6s——首测误报 15s，
   用用户真实配置复测即 3s 档。横评必须用暖配置。
2. **GPU CLI 每次新进程重付 GPU 栈初始化**（flashraw ~700ms，lightcraft 同理）——CLI 跑分对 GPU 不公平，
   长驻进程才体现真实收益（flashraw GPU 后处理 20ms vs CPU 后处理 ~600ms，20~30×）。

各家默认渲染观感差异大（整体拼图 `work/oss_raw/bench_out/cmp_full.png`）：Xsee 偏亮（对齐机内预览口径），
FlashRaw/darktable 偏暗浓（场景参照默认档），RawTherapee 居中——画面风格是各家的默认档选择，不是对错。
画幅也不同（5184/5210/5232/5240 各有各的裁边），1:1 逐像素对齐需逐家 SAD 配准（`bin/align_probe.rs`）。

## 六、Xsee 全链分段与 GPU 化目标（2026-11-22 实测，20.5MP 暖态）

| 段 | 耗时 | 占比 | 内容 | GPU 化 |
|---|---|---|---|---|
| **锐化 RLD** | **1.66s** | **61%** | 20 轮 Richardson-Lucy（每轮 2 全图高斯+1 判定）；**另一会话已 CPU 并行 4.4→1.8s** | **首选**：WGSL 直译，每轮 ~4ms ×20 → ~0.1s |
| decode+demosaic | 0.89s | 33% | LibRaw 熵解码 ~0.2-0.3s + ART rcd ~0.6s | 熵解码不做；rcd 排第二（darktable RCD kernel 可直接参考，**GPL-3 用户拍板自用可用**）→ ~0.03s |
| Neutral | 0.045s | 2% | 65³ LUT——**另一会话已用 LUT 缓存解决**（原 0.485s） | 已取消 GPU 化 |
| 其余 | 0.10s | 4% | CAT/曲线/编码 | 顺手融 finish kernel |

**GPU 化后预期**：RLD 一刀 2.7s → ~1.1s（2.4×）；补 rcd → ~0.5s（5.4×）。
预览档（1100px）同步受益，进实时区间。横评已证天花板：flashraw GPU 后处理 20ms / LightCraft finish 5ms。

## 七、资料索引

```
work/oss_raw/flashraw/flashraw-0.4.0/   docs/gpu.md · docs/architecture.md · crates/flashraw-gpu/shaders/*.wgsl
work/oss_raw/redlamp/redlamp-0.3.5-alpha/  docs/raw-pipeline.md · docs/research/notes/*.md
work/oss_raw/lightcraft/lightcraft-0.21.1/ docs/gpu-pipeline.md · docs/hardware-parity.md · crates/gpu/src/wgsl/
work/oss_raw/rapidraw/RapidRAW-1.7.0/   src-tauri/src/shaders/*.wgsl · src/render/gpu/
work/oss_raw/darktable-release-5.6.2.zip（未解）
```
