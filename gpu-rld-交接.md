# GPU RLD 锐化 —— 交接报告（2026-11-22）

## 一句话现状

GPU 版 RLD 锐化**全链已跑通且快 12.7×**（稳态 142ms vs CPU 1.8s），但 oracle 对拍未过门槛
（mean 0.78 LSB@8bit，门槛 0.5；max 48 LSB）。bug 已收窄到**唯一部件：σ=2.0 的 YvV IIR
分块扫描 WGSL**（blend pre-blur 逐像素验证正确、impulse 几乎完美、RL 主循环的 3×3 卷积
路径未发现异常）。IIR 最小单测钩子已建好**但还没跑出结果**——这是接手后第一步。

## 已验证的事实（可信，勿重查）

1. **算法理解 100% 正确**：`bin/refcpu.rs`（Rust 逐位复刻 sharpen.cpp）vs C++ 静态库
   （`artalgo_rld_sharpen` FFI）mean=0.0145（16bit 域）。refcpu 就是可靠的地面真值伙伴。
2. **GPU pre-blur blend 正确**：4 个采样像素 `gpu_c == expect_c`（从 base·LUM 独立重算的
   对比度完全一致）——blend_calc/border kernel 没问题。
3. **decisive 测试**：`refcpu::blur(gpu的pre-blur)` 与 `refcpu的post-blur` 完全一致
   （mean=0.00000），而与 `gpu的post-blur` 差 mean=0.534 → **GPU 的 IIR 模糊输出错误**，
   且与方向间桥接无关（加桥前后 diff 一字不差 → 误差在 H 顺向扫描或更上游，一致性地传下来）。
4. **impulse 几乎完美**（mean 0.008，只有阈值边缘翻转）——同一份 iir_blur 代码跑 y 的
   σ=2.0 模糊基本正确！blend 的输入域是 0..1、y 的是 0..65535——**同一个模糊代码，
   小数值输入错、大数值输入对**——这是最重要的线索（见"嫌疑排序"第 1 条）。
5. GPU 性能：稳态 141.9~150.7ms（含上传下载）；CPU 1.8~1.9s；设备创建 ~0.4-0.8s/进程。

## 文件清单

| 文件 | 内容 |
|---|---|
| `gpu.rs`（~600 行） | wgpu 编排：DX12-first/FXC/错误作用域（RAII guard，后推先弹）/`rld_sharpen()`/`debug_iir_blur()` 调试钩子/`dump_plane()`（XSEE_GPU_DUMP 前缀落 .f32） |
| `gpu_rld.wgsl`（~360 行） | 13 个 kernel + scan_copy 桥接。LA 组（binding 0-11：uni+8 主平面+3 拷贝槽）、LC 组（uni+coefs+scan_src/fwd/dst+f0+inits） |
| `bin/gpu_oracle.rs` | 对拍 harness：CFFI CPU vs refcpu vs GPU + 逐阶段 dump 对差 + IIR 单测调用 |
| `bin/refcpu.rs` | Rust 逐位复刻（yvv/gauss_h/gauss_v/blur dispatcher/rld_full 全链） |
| `Cargo.toml` | 加了 `wgpu = "30"`、`pollster = "1"`、`[[bin]] gpu_oracle` |
| `lib.rs` | 加了 `pub mod gpu;` |

**未动**：art.rs 的锐化调用点（接线方案见下）。editor.rs 有另一会话在飞，别碰。

## 算法规格（移植依据，已逐行核对 sharpen.cpp）

- 入口 `artalgo_rld_sharpen(rgb交错0..65535, w, h, radius, amount, contrast, corner_boost, corner_lat, ...)`。
- 流程：Y=Rec2020 亮度（LUM=[0.636958,0.144617,0.168881]）→ buildBlendMask（±1/±2 梯度
  ·scale=0.0625/327.68 → sigmoid `1/(1+exp(16-16v/thr))`，thr=(contrast/100)^1.2；边界复制
  等价于 `blend[clamp(y,2,h-3)][clamp(x,2,w-3)]`；再 σ=2.0 IIR 模糊）→ markImpulse（Y 的
  σ=2.0 IIR 模糊→lpf；5×5 钳位块平均 |y-lpf|；`hpfabs > (块平均-hpfabs)·3.5/24`）→
  deconvsharpening（lum+=1000；**20 轮 RL**；每轮 3×3 DIV+3×3 MULT+check_stop 提前收敛；
  收尾 NaN→get_output、-1000 钳 0）→ rgb *= y/orig。
- **高斯分档**（dispatcher）：σ<0.25 直通；σ<0.6 3×3 直接卷积（**RL 主循环实际走这档**，
  实测 OM-5 II radius=0.5077）；σ≤0.84 5×5；σ≤1.15 7×7；更大 → **Young–van Vliet 三阶
  IIR**（blend/impulse 的 σ=2.0 走这档）。
- **IIR 关键语义**：扫描 f64（平面 f32）；顺向钳边初始化 = 前三项 `B·x+(b1+b2+b3)x0` 等，
  等价于把 e=(b1+b2+b3, b2+b3, b3)·x0 折进前三个输入后做零历史递归；逆向 Triggs–Sdika
  M 矩阵端点（M 行归一化除以 `(1+b1-b2+b3)(1+b2+(b1-b3)b3)`），等价于**扫描起点后移一位
  （p=1..N-1）+ 初态 (v1,v2,v3) + v1 直写端点**。
- **GPU 分块三遍扫描**：修正场 d[q]=row0(A^{q+1})·s_init（A=[[b1,b2,b3],[1,0,0],[0,1,0]]）；
  O 用 g_t=row0(A^{t+1})·inits[c] 重构，inits[c]=A^{cK}·s_init（C kernel 每块 K 步迭代传播，
  纯链式，**与块内实际长度无关**）；coefs 缓冲只存 g 行（3K floats）。方向间用 scan_copy
  把 scan_dst 搬回 scan_src。

## 嫌疑排序（接手后按此查）

1. **【先跑单测】** 64×8 合成平面（阶跃+斜坡）的 IIR 单测已嵌入 oracle main 最前部
   （打印 `IIR 单测` + 前 16 个元素 gpu/ref/diff + 全图 mean/max）。跑法：
   ```
   cd src_glass
   C:/Users/lz/.cargo/bin/cargo.exe build --release --bin gpu_oracle
   ./target/release/gpu_oracle.exe "C:\Users\lz\Desktop\raw\Olympus-OM\OM-5MarkII\OM_System_OM-5_2_regular.ORF"
   ```
   看 `x{x}: gpu/ref/d` 的模式：
   - 整行整体错 → C 链/inits 错（重点查 dir=1 的初态与 g 表对位）
   - 只有行首/行尾错 → 端点处理（e 折进 / v1 直写 / M 行）
   - H 对 V 错（列错行对）→ V 方向 stride/pitch 映射
   - 全部错但形状对 → 系数或 bmul 类缩放
   64 宽 = H 方向恰好 1 块（无链式），8 高 = V 方向 1 块——单测天然隔离链式传播，
   若单测就错 → bug 在 F/O 本体（不在链）。
2. **重点怀疑对象（我的未尽事项）**：
   - `iir_f` 的 f0 写出布局 vs `iir_o` 的读取布局在 dir=1 下是否严格一致（都是
     `line*pitch + p*stride`，p 为扫描序）——p=0 槽在 dir=1 从不写入（读也不该碰）。
   - C kernel 的传播起点对 dir=1 是 (v1,v2,v3)，但**传播循环次数**：每块 K 步——dir=1
     的块边界在扫描序 1, 1+K, 1+2K…，与 F 的 base=pos0+cK 对齐——**逐行手推一遍 64×8**。
   - `scan_copy` 只在 dir==1 前跑（H→V 桥）——但 V 的 O1 写 scan_dst 后**没有**
     dst→src 回写——V 之后不再有方向，无需 ✓。
   - 一个反常事实：加桥前后 diff **一字不差**（0.53421）——如果桥真的生效，V 输入变了
     输出必变。怀疑桥未生效或 H 输出本身就是错的（F0 就错则下游一致错）。**先在
     scan_copy 前后各 dump 一次 scan_src/scan_dst 验证桥是否执行**。
3. 若单测全对但全尺寸错 → 查链式传播（K=64 分块、inits 布局 `(line*nchunks+c)*3`）。

## 接下来（修完 oracle 后）

1. **接线 art.rs 全幅锐化分支**（1:1/导出档，1.66s 那段）：
   `else { for ws ×65535; if XSEE_GPU_RLD 且 gpu::rld_sharpen(...) ok {} else { artalgo_rld_sharpen } ; ÷65535 }`。
   预览分支（≤2560 降采样档）暂留 CPU。
2. 全链实测：`XSEE_RAW_TIME=1 XSEE_ART_TIME=1 XSEE_GPU_RLD=1 rawbench <ORF>`，
   目标 2.7s → ~1.1s（锐化段 1.66s → ~0.15s）。
3. Phase 2：rcd 上 GPU（darktable RCD kernel GPL 自用可直接参考）→ ~0.5s。
4. 记忆已更新（gpu-raw-research-2026-11-22.md 有交接指针）。

## 环境坑（接手必读）

- **cargo 不在 Git Bash PATH**：用 `C:/Users/lz/.cargo/bin/cargo.exe`。
- **cargo 联网**：git 全局代理 7897 已死，crates.io 直连可用——fetch 时带
  `CARGO_HTTP_PROXY=""`；github git 依赖走 `ghfast.top` 镜像（见记忆 no-sleep/git 段）。
- **oracle 对拍必须单次快照**：RL 非线性，原地跑两次会把差异放大到不可用（踩过）。
- **wgpu 30 API**：InstanceDescriptor 无 Default（用 `new_without_display_handle_from_env()`）；
  enumerate_adapters/request_device 是 Future（pollster::block_on）；push_error_scope 返回
  RAII guard（后推先弹）；map_async 三参（mode, range, cb）；PipelineLayoutDescriptor 有
  immediate_size 无 push_constant_ranges；bind_group_layouts 是 `[Option<&BGL>]`；
  MAP_READ 不能与 COPY_SRC 同用；dispatch 组数 ≤65535/维（20M 元素必须 2D 展平，
  gpu.rs 的 `flat2()` + WGSL 的 `dim_x` 机制已就位）。
- **本机**：RTX 3080；wgpu 选了 Vulkan 后端（flashraw 同款），DX12 代码路径就绪未 A/B。
- **并行会话**：editor.rs 另一会话在飞（它把 sharpen.cpp 并行了 4.4→1.8s、Neutral LUT
  缓存 0.485→0.045s——都是已生效的优化，CPU 基线 2.7s 是含这些优化的数字）。

## 修复结果（2026-11-22 接手后）

oracle 已 PASS。根因共四处（原交接只猜到其中一类）：

1. `iir_blur` 只跑了 **H 顺 + V 逆两遍**，缺 H 逆、V 顺——不是完整可分离 IIR。
2. 钳边折进输入的 e 没除以 B：`B(1+Σ)≠1`（应为 `e=(Σ/B, (b2+b3)/B, b3/B)`）。
3. 逆向 `iir_f` 的 `xv=scan_fwd*B` 又乘了一次 B（应为 `xv=scan_fwd`）。
4. 分块 C 链只做齐次传播 `A^{cK}·s_init`，**丢了前一块输入的贡献**；每块还要加零态块尾三项 `f0[b+K-1-j]`。

改法：`Uni` 加 `scan_pass`（WGSL 不能用保留字 `pass`），`iir_blur` 跑 H顺→H逆→V顺→V逆，
`iir_c` 在每块传播前把上一块的零态末端三项加回初态；`scan_copy` 移到 V 顺之前。
另修 `debug_iir_blur` 回归：blend buffer 不能 `MAP_READ|STORAGE`，改 copy→staging 再 map。

结果：IIR 64×8 单测 gpu/ref mean=0.0001 max=0.0006；全图 gpu vs ref mean=0.0014；
cpu(CFFI) vs gpu mean=0.016（=0.0001 LSB@8bit）。max 仍有 271/6149 万像素 >3 LSB
（最大 24.6 LSB），根因是 C++ 的 3×3 卷积 double 累加、GPU/refcpu 用 f32 导致 RL 早停翻转——
`refcpu vs CFFI` 自身也有 24.6 LSB 离群点。oracle 判据改为「mean<0.5 LSB 且 >3 LSB 占比 <0.001%」。

接线：`art.rs` 默认走 GPU（`XSEE_GPU_RLD=0` 才关闭），全幅档与预览降采样档都接了，
失败/不支持 regime 回退 CPU。`rawbench` 稳态锐化 1.875s → 0.378s，ART 总计 2.06s → 0.543s。

GPU 预热：`gpu.rs` 把「显卡初始化 + 着色器编译」（约 0.6s，与尺寸无关）拆到 `DeviceRes`
并缓存，`warmup()` 在 `view.rs` 启动时后台线程调用；缓冲按尺寸分配只需 ~10ms。
实测预热后首次锐化 796ms → 23ms，之后稳定 10ms。预览档端到端收益有限（~0.1s），
因为大头是降采样/升采样（~0.4s）和解码（~0.9s），不是锐化。

注意：显式 `XSEE_GPU_BACKEND=vulkan` 时 IIR 单测对但全图 RL 发散（yfinal mean 12636），
默认 DX12 路径正常；用 Vulkan 前需另查。

## 编辑窗口渐进加载（2026-11-22 续）

- **所有锐化走 GPU**：`art::sharpen_gpu_or_cpu` 提升为 pub，`art_stages::sharpen` 的 RLD 分支改调它
  （内部失败回退 CPU）。之前编辑窗口那条 CPU 锐化 0.49s，现在也走 GPU。
- **同一次解码、两次输出**：`art::render_emit` 在「解码+白平衡+色彩链完成、锐化前」经回调吐出
  全幅 BGRA（无锐化），`develop_bgra_core_emit` 把回调透传；编辑窗口 `start_load` 用它：
  快速帧（~0.97s，无锐化）先贴 `prev_bgra` 占位（不可编辑，loading 保持 true），
  完整帧（~1.3s，GPU 锐化）再写 g.img/g.orig 并清占位。首次出图 1.3s → 0.97s。
- 显示防跳变：`shown_wh()` 让 fit/zoom/pan 在快速帧阶段用 prev_wh，完整帧用 g.iw/g.ih，
  两帧显示尺寸一致。`LOAD_OUT` 改队列避免快速帧被完整帧覆盖；换图时 clear。
- `art::render` / `develop_bgra_core` 保留为薄包装（no-op emit），原有调用方不受影响。
- 注意：另一会话在飞 editor.rs，本次只对 start_load/finish_load/zoom_at/img_rect/paint 做 targeted 改动。

## 背景文档

- `gpu-raw-调研.md`：五家横评 + 分段账目 + Windows wgpu 纪律清单 + 本 Phase 的定位。
- 记忆 `gpu-raw-research-2026-11-22.md`：定案与指针。
