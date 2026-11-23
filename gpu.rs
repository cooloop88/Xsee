//! gpu.rs —— wgpu 显影加速 Phase 1：RLD 锐化（对照 third_party/libraw_bridge/sharpen.cpp 逐位对齐）。
//!
//! 纪律清单（gpu-raw-调研.md 第二节，LightCraft 真实 issue 换来的）：
//! - **DX12-first**：实例只挂 DX12 后端，枚举时绝不加载 Vulkan 驱动（Intel igvk64.dll 会崩进程）；
//!   `XSEE_GPU_BACKEND=vulkan` 可显式放开。
//! - **FXC 编译器**（d3dcompiler_47.dll，系统自带）——不让 wgpu Auto 捡 PATH 上的 dxcompiler.dll。
//! - **软件适配器拒选**（WARP/llvmpipe：CPU 管线更快）。
//! - **错误作用域**包住整段工作 + 读回校验；任何失败返回 Err，调用方回退 CPU。
//! - oracle 门槛：CPU vs GPU mean |Δ| < 0.5 LSB / max ≤ 3 LSB @8bit（LightCraft 口径）。
//!
//! 算法要点（sharpen.cpp 逐行核对）：
//! - Y = Rec2020 亮度，blend mask（±1/±2 梯度 + sigmoid，边界复制，σ=2.0 IIR 模糊），
//!   impulse 标记（5×5 钳位块平均），20 轮 RL（3×3 DIV + 3×3 MULT + 提前收敛判定），RGB 乘比因子。
//! - σ=2.0 的高斯是 Young–van Vliet 三阶 IIR（双精度顺/逆向递归）——GPU 上用「分块三遍扫描」：
//!   F（块内零态扫描）→ C（按行串行链接仿射初态，纯 A^K 链）→ O（零态 + g_i·初态修正）。
//!   顺向钳边初始化折进前三个扫描位置的输入（e=(b1+b2+b3, b2+b3, b3)·x0）；
//!   逆向 Triggs–Sdika 端点修正 = 起点后移一位 + 初态 (v1,v2,v3) + v1 直写端点。
//! - v1 只支持 radius∈[0.25,0.6)（3×3 档，实测 OM-5 II radius=0.5077）与 corner_boost 关闭；
//!   其余 regime 返回 Err 回退 CPU。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

const WGSL: &str = include_str!("gpu_rld.wgsl");
const K: u32 = 64; // IIR 分块长度

/// 与 WGSL `Uni` 逐字段对齐（全标量，4 字节对齐，140 字节）。
#[repr(C)]
struct Uni {
    w: u32, h: u32, dim_x: u32, dir: u32, scan_pass: u32,
    line_count: u32, len: u32, nchunks: u32, k: u32,
    stride: u32, line_pitch: u32, full_len: u32, pos0: u32,
    thr: f32, amount: f32,
    c0: f32, c1: f32, c2: f32, b0: f32, b1: f32,
    yvv_b1: f32, yvv_b2: f32, yvv_b3: f32, yvv_b: f32, e0: f32, e1: f32, e2: f32,
    m00: f32, m01: f32, m02: f32, m10: f32, m11: f32, m12: f32, m20: f32, m21: f32, m22: f32,
}

impl Uni {
    fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self as *const Self as *const u8, std::mem::size_of::<Self>()) }
    }
}

struct GpuCtx {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipelines: std::collections::HashMap<&'static str, wgpu::ComputePipeline>,
    bg_la: wgpu::BindGroup,
    bg_lc_blend: wgpu::BindGroup, // scan_dst → blend（blend mask 就地模糊）
    bg_lc_y: wgpu::BindGroup,     // scan_dst → outp（impulse 模糊）
    uni: wgpu::Buffer,
    coefs: wgpu::Buffer,
    rgb: wgpu::Buffer,
    y: wgpu::Buffer,
    orig: wgpu::Buffer,
    blend: wgpu::Buffer,
    impulse: wgpu::Buffer,
    tmpi: wgpu::Buffer,
    tmp: wgpu::Buffer,
    outp: wgpu::Buffer,
    scan_src: wgpu::Buffer,
    scan_fwd: wgpu::Buffer,
    scan_dst: wgpu::Buffer,
    f0: wgpu::Buffer,
    inits: wgpu::Buffer,
    staging: wgpu::Buffer,
    w: u32,
    h: u32,
    /// 整段运行期锁：一次锐化 = 写输入 → 一长串**有状态的** pass（IIR 分块扫描、
    /// RL 20 轮）→ 读回，全部打在同一组缓冲上。上下文按 (w,h) 共享，两条显影线
    /// 并发解到同一尺寸时（查看线 × 缩略图线，或两张同机型的图）没这把锁就会
    /// 互相穿插对方的 pass，IIR 状态链被打断，读回来的是碎掉的画面——用户看到的
    /// 「缩放时偶发噪声帧」就是它。锁住串行化，GPU 提速保留。
    run_lock: Mutex<()>,
}

// 查看窗口降采样档的锐化尺寸会随窗口变化；按 (w,h) 缓存上下文，避免每次重建设备。
static CTX: OnceLock<Mutex<HashMap<(u32, u32), Arc<GpuCtx>>>> = OnceLock::new();

fn rw() -> wgpu::BindingType {
    wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: false }, has_dynamic_offset: false, min_binding_size: None }
}
fn r() -> wgpu::BindingType {
    wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None }
}
fn uni_ty() -> wgpu::BindingType {
    wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }
}
fn make_layout(device: &wgpu::Device, entries: &[(u32, wgpu::BindingType)]) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &entries
            .iter()
            .map(|(i, ty)| wgpu::BindGroupLayoutEntry { binding: *i, visibility: wgpu::ShaderStages::COMPUTE, ty: *ty, count: None })
            .collect::<Vec<_>>(),
    })
}

// 显卡初始化/着色器编译与图片尺寸无关，单独缓存；缓冲按尺寸分配，很快。
struct DeviceRes {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipelines: HashMap<&'static str, wgpu::ComputePipeline>,
    layout_la: wgpu::BindGroupLayout,
    layout_lc: wgpu::BindGroupLayout,
    _module: wgpu::ShaderModule,
}

static DEVICE: OnceLock<Option<Arc<DeviceRes>>> = OnceLock::new();

/// 程序启动时调用：提前初始化显卡、编译着色器，消除首次锐化约 0.8s 的停顿。
pub fn warmup() {
    let _ = DEVICE.get_or_init(|| pollster::block_on(init_device_async()).map(Arc::new));
}

async fn init_device_async() -> Option<DeviceRes> {
    let backends = match std::env::var_os("XSEE_GPU_BACKEND").as_deref() {
        Some(s) if s == "vulkan" => wgpu::Backends::VULKAN,
        _ => wgpu::Backends::DX12,
    };
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
    desc.backends = backends;
    // FXC（d3dcompiler_47.dll，系统自带）——不让 wgpu 捡 PATH 上的 dxcompiler.dll
    desc.backend_options.dx12.shader_compiler = wgpu::Dx12Compiler::Fxc;
    let instance = wgpu::Instance::new(desc);
    // 枚举 + 拒选软件适配器（WARP/llvmpipe 跑不过 CPU 管线）
    let adapter = instance
        .enumerate_adapters(backends)
        .await
        .into_iter()
        .filter(|a| a.get_info().device_type != wgpu::DeviceType::Cpu)
        .max_by_key(|a| (a.get_info().device_type == wgpu::DeviceType::DiscreteGpu) as u8)?;
    // rgb 平面 246MB 超默认 128MiB 绑定上限，抬高到 512MiB（3080 原生上限远高于此）
    let limits = wgpu::Limits {
        max_storage_buffer_binding_size: 512 * 1024 * 1024,
        max_buffer_size: 512 * 1024 * 1024,
        max_storage_buffers_per_shader_stage: 12,
        ..Default::default()
    };
    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor {
            label: Some("xsee_gpu"),
            required_features: wgpu::Features::empty(),
            required_limits: limits,
            experimental_features: Default::default(),
            memory_hints: wgpu::MemoryHints::default(),
            trace: Default::default(),
        })
        .await
        .ok()?;

    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("gpu_rld.wgsl"),
        source: wgpu::ShaderSource::Wgsl(WGSL.into()),
    });

    // LA: uni + rgb,y,orig,blend,impulse,tmpI,tmp,outp + 拷贝用 c_blend,c_y,c_src（9-11）
    let layout_la = make_layout(&device, &[
        (0, uni_ty()), (1, rw()), (2, rw()), (3, rw()), (4, rw()), (5, rw()), (6, rw()), (7, rw()), (8, rw()),
        (9, rw()), (10, rw()), (11, rw()),
    ]);
    // LC: uni,coefs,scan_src,scan_fwd,scan_dst,f0,inits
    let layout_lc = make_layout(&device, &[
        (0, uni_ty()), (1, r()), (2, rw()), (3, rw()), (4, rw()), (5, rw()), (6, rw()),
    ]);
    let playout = |l: &wgpu::BindGroupLayout| -> wgpu::PipelineLayout {
        device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(l)],
            immediate_size: 0,
        })
    };
    let playout_la = playout(&layout_la);
    let playout_lc = playout(&layout_lc);

    let entry_names = [
        "init_y", "blend_calc", "blend_border", "impulse_mark", "rl_init",
        "conv3x3_div", "conv3x3_mult", "check_stop", "rl_finish", "final_rgb",
        "iir_f", "iir_c", "iir_o", "scan_copy",
        "copy_blend2src", "copy_y2src",
    ];
    let mut pipelines = std::collections::HashMap::new();
    for name in entry_names {
        let pl = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(name),
            layout: Some(if name.starts_with("iir_") || name == "scan_copy" {
                &playout_lc
            } else {
                &playout_la
            }),
            module: &module,
            entry_point: Some(name.into()),
            compilation_options: Default::default(),
            cache: None,
        });
        pipelines.insert(name, pl);
    }

    Some(DeviceRes { device, queue, pipelines, layout_la, layout_lc, _module: module })
}

fn init_ctx(w: u32, h: u32) -> Option<GpuCtx> {
    let res = DEVICE.get_or_init(|| pollster::block_on(init_device_async()).map(Arc::new)).as_ref()?;
    let device = res.device.clone();
    let queue = res.queue.clone();
    let pipelines = res.pipelines.clone();
    let layout_la = &res.layout_la;
    let layout_lc = &res.layout_lc;
    let n = (w * h) as u64;
    let mk = |size: u64, usage: wgpu::BufferUsages, label: &str| -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage,
            mapped_at_creation: false,
        })
    };
    let st = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC;
    let rgb = mk(n * 12, st, "rgb");
    let y = mk(n * 4, st, "y");
    let orig = mk(n * 4, st, "orig");
    // blend 保持常规 STORAGE/COPY（dump_plane 要 COPY_SRC）；MAP_READ 只能与 COPY_DST 组合，
    // 不能和 STORAGE 同用。IIR 单测钩子改为 copy 到 staging 后映射 staging。
    let blend = mk(n * 4, st, "blend");
    let impulse = mk(n * 4, st, "impulse");
    let tmpi = mk(n * 4, st, "tmpI");
    let tmp = mk(n * 4, st, "tmp");
    let outp = mk(n * 4, st, "outp");
    let scan_src = mk(n * 4, st, "scan_src");
    let scan_fwd = mk(n * 4, st, "scan_fwd");
    let scan_dst = mk(n * 4, st, "scan_dst");
    let f0 = mk(n * 4, st, "f0");
    let lines_max = w.max(h) as u64;
    let chunks_max = (lines_max - 1) / K as u64 + 1;
    let inits = mk(lines_max * chunks_max * 12, st, "inits");
    let uni = mk(std::mem::size_of::<Uni>() as u64, wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, "uni");
    let coefs = mk(3 * K as u64 * 4, wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST, "coefs");
    let staging = mk(n * 12, wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, "staging");

    let bg_la = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("bg_la"),
        layout: &layout_la,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: uni.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: rgb.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 2, resource: y.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 3, resource: orig.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 4, resource: blend.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 5, resource: impulse.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 6, resource: tmpi.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 7, resource: tmp.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 8, resource: outp.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 9, resource: blend.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 10, resource: y.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 11, resource: scan_src.as_entire_binding() },
        ],
    });
    // LC 两个实例只差 scan_dst 落点：blend blur 就地写 blend；impulse blur 写 outp
    let mk_lc = |dst_buf: &wgpu::Buffer, label: &str| -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: &layout_lc,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uni.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: coefs.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: scan_src.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: scan_fwd.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 4, resource: dst_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 5, resource: f0.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 6, resource: inits.as_entire_binding() },
            ],
        })
    };
    let bg_lc_blend = mk_lc(&blend, "bg_lc_blend");
    let bg_lc_y = mk_lc(&outp, "bg_lc_y");

    Some(GpuCtx {
        device, queue, pipelines, bg_la, bg_lc_blend, bg_lc_y, uni, coefs,
        rgb, y, orig, blend, impulse, tmpi, tmp, outp, scan_src, scan_fwd, scan_dst,
        f0, inits, staging, w, h,
        run_lock: Mutex::new(()),
    })
}

struct Yvv {
    b1: f64, b2: f64, b3: f64, big_b: f64,
    m: [[f64; 3]; 3],
}

fn yvv(sigma: f64) -> Yvv {
    // calculateYvVFactors<double> + Triggs–Sdika M 归一，逐行照搬
    let q = if sigma < 2.5 {
        3.97156 - 4.14554 * (1.0 - 0.26891 * sigma).sqrt()
    } else {
        0.98711 * sigma - 0.96330
    };
    let b0 = 1.57825 + 2.44413 * q + 1.4281 * q * q + 0.422205 * q * q * q;
    let mut b1 = 2.44413 * q + 2.85619 * q * q + 1.26661 * q * q * q;
    let mut b2 = -1.4281 * q * q - 1.26661 * q * q * q;
    let mut b3 = 0.422205 * q * q * q;
    let big_b = 1.0 - (b1 + b2 + b3) / b0;
    b1 /= b0; b2 /= b0; b3 /= b0;
    let mut m = [[0.0f64; 3]; 3];
    m[0][0] = -b3 * b1 + 1.0 - b3 * b3 - b2;
    m[0][1] = (b3 + b1) * (b2 + b3 * b1);
    m[0][2] = b3 * (b1 + b3 * b2);
    m[1][0] = b1 + b3 * b2;
    m[1][1] = -(b2 - 1.0) * (b2 + b3 * b1);
    m[1][2] = -(b3 * b1 + b3 * b3 + b2 - 1.0) * b3;
    m[2][0] = b3 * b1 + b2 + b1 * b1 - b2 * b2;
    m[2][1] = b1 * b2 + b3 * b2 * b2 - b1 * b3 * b3 - b3 * b3 * b3 - b3 * b2 + b3;
    m[2][2] = b3 * (b1 + b3 * b2);
    let norm = (1.0 + b1 - b2 + b3) * (1.0 + b2 + (b1 - b3) * b3);
    for row in &mut m { for v in row { *v /= norm; } }
    Yvv { b1, b2, b3, big_b, m }
}

const LUM: [f32; 3] = [0.636958, 0.144617, 0.168881];

/// 调试钩子：对任意小平面跑一次 GPU IIR（STANDARD σ），返回结果。
/// oracle 用它做合成输入单测，定位分块扫描的偏差模式。
pub fn debug_iir_blur(input: &[f32], w: u32, h: u32, sigma: f64) -> Result<Vec<f32>, &'static str> {
    let ctx = match init_ctx(w, h) {
        Some(c) => c,
        None => return Err("gpu init fail"),
    };
    let g = yvv(sigma);
    let mut uni = Uni {
        w, h, dim_x: 0, dir: 0, scan_pass: 0,
        line_count: h, len: w, nchunks: (w - 1) / K + 1, k: K,
        stride: 1, line_pitch: w, full_len: w, pos0: 0,
        thr: 1.0, amount: 1.0,
        c0: 1.0, c1: 0.0, c2: 0.0, b0: 1.0, b1: 0.0,
        yvv_b1: g.b1 as f32, yvv_b2: g.b2 as f32, yvv_b3: g.b3 as f32, yvv_b: g.big_b as f32,
        // 钳边折进输入必须除以 B：t0=B·(x0+e0·x0)=(1-Σ+Σ)x0=x0
        e0: ((g.b1 + g.b2 + g.b3) / g.big_b) as f32,
        e1: ((g.b2 + g.b3) / g.big_b) as f32,
        e2: (g.b3 / g.big_b) as f32,
        m00: g.m[0][0] as f32, m01: g.m[0][1] as f32, m02: g.m[0][2] as f32,
        m10: g.m[1][0] as f32, m11: g.m[1][1] as f32, m12: g.m[1][2] as f32,
        m20: g.m[2][0] as f32, m21: g.m[2][1] as f32, m22: g.m[2][2] as f32,
    };
    let a1 = [g.b1, g.b2, g.b3, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    let mut acc = [1.0f64, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
    let mut coefs: Vec<f32> = Vec::with_capacity((3 * K) as usize);
    for _i in 0..K {
        acc = mat3_mul(&a1, &acc);
        coefs.push(acc[0] as f32);
        coefs.push(acc[1] as f32);
        coefs.push(acc[2] as f32);
    }
    ctx.queue.write_buffer(&ctx.coefs, 0, f32_bytes(&coefs));
    ctx.queue.write_buffer(&ctx.scan_src, 0, f32_bytes(input));
    let guard_v = ctx.device.push_error_scope(wgpu::ErrorFilter::Validation);
    let guard_i = ctx.device.push_error_scope(wgpu::ErrorFilter::Internal);
    iir_blur(&ctx, &mut uni, &ctx.bg_lc_blend, &g)?;
    let _ = ctx.device.poll(wgpu::PollType::wait_indefinitely());
    if pollster::block_on(guard_i.pop()).is_some() || pollster::block_on(guard_v.pop()).is_some() {
        return Err("iir test error scope tripped");
    }
    let n = (w * h) as u64 * 4;
    let mut enc = ctx.device.create_command_encoder(&Default::default());
    enc.copy_buffer_to_buffer(&ctx.blend, 0, &ctx.staging, 0, n);
    ctx.queue.submit([enc.finish()]);
    let _ = ctx.device.poll(wgpu::PollType::wait_indefinitely());
    ctx.staging.slice(..n).map_async(wgpu::MapMode::Read, |_| {});
    let _ = ctx.device.poll(wgpu::PollType::wait_indefinitely());
    let mapped = match ctx.staging.slice(..n).get_mapped_range() {
        Ok(m) => m,
        Err(_) => { ctx.staging.unmap(); return Err("map fail"); }
    };
    let out: Vec<f32> = mapped
        .as_ref()
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect();
    drop(mapped);
    ctx.staging.unmap();
    Ok(out)
}

/// GPU RLD 锐化：接口与 artalgo_rld_sharpen 一致（交错 RGB 0..65535，就地修改）。
/// 任何失败返回 Err（调用方回退 CPU）。
pub fn rld_sharpen(
    rgb_data: &mut [f32], w: u32, h: u32,
    radius: f32, amount: f32, contrast: f32,
    corner_boost: f32, _corner_lat: f32,
) -> Result<(), &'static str> {
    // 3×3 档整段都支持：预览降采样会把半径折算到 0.25 以下（σ 很小时 c1/c2≈0，
    // 卷积退化为直通，数值仍稳）。σ≥0.6 走 IIR/5×5 档，GPU 未实现。
    if !(0.001..0.6).contains(&radius) {
        return Err("radius regime not supported on GPU");
    }
    if corner_boost > 0.01 {
        return Err("corner boost not supported on GPU");
    }
    if w < 8 || h < 8 {
        return Err("too small");
    }
    let map = CTX.get_or_init(|| Mutex::new(HashMap::new()));
    let ctx_arc: Arc<GpuCtx> = {
        let mut m = map.lock().map_err(|_| "gpu ctx lock poisoned")?;
        match m.get(&(w, h)) {
            Some(c) => c.clone(),
            None => {
                let c = Arc::new(init_ctx(w, h).ok_or("gpu init failed")?);
                m.insert((w, h), c.clone());
                c
            }
        }
    };
    let ctx: &GpuCtx = &ctx_arc;
    // 上下文按 (w,h) 全局共享、缓冲同组复用：整段（写输入→状态性 pass→读回）
    // 必须独占，否则同尺寸的两路显影并发时 pass 互相穿插，读回来是碎画面。
    // 拿锁放在 init 之后：初始化本身没共享缓冲，失败也不许占着别人等。
    let _run = ctx.run_lock.lock().map_err(|_| "gpu run lock poisoned")?;

    // ---- CPU 侧系数（f64 算 f32 出，与 C++ 的 double 计算/float 使用一致）----
    let amount_f = amount / 100.0;
    let contrast_thr = (contrast / 100.0f32).powf(1.2);
    let sigma = radius as f64;
    let c0 = 1.0f64;
    let c1 = (-0.5 * (1.0 / sigma) * (1.0 / sigma)).exp();
    let c2 = (-(1.0 / sigma) * (1.0 / sigma)).exp();
    let sum = c0 + 4.0 * (c1 + c2);
    let (c0, c1, c2) = (c0 / sum, c1 / sum, c2 / sum);
    let mut kb1 = (-1.0 / (2.0 * sigma * sigma)).exp();
    let bsum = 2.0 * kb1 + 1.0;
    kb1 /= bsum;
    let kb0 = 1.0 / bsum;
    let g2 = yvv(2.0);

    let mut uni = Uni {
        w, h, dim_x: 0, dir: 0, scan_pass: 0,
        line_count: h, len: w, nchunks: (w - 1) / K + 1, k: K,
        stride: 1, line_pitch: w, full_len: w, pos0: 0,
        thr: contrast_thr, amount: amount_f,
        c0: c0 as f32, c1: c1 as f32, c2: c2 as f32, b0: kb0 as f32, b1: kb1 as f32,
        yvv_b1: g2.b1 as f32, yvv_b2: g2.b2 as f32, yvv_b3: g2.b3 as f32, yvv_b: g2.big_b as f32,
        e0: ((g2.b1 + g2.b2 + g2.b3) / g2.big_b) as f32,
        e1: ((g2.b2 + g2.b3) / g2.big_b) as f32,
        e2: (g2.b3 / g2.big_b) as f32,
        m00: g2.m[0][0] as f32, m01: g2.m[0][1] as f32, m02: g2.m[0][2] as f32,
        m10: g2.m[1][0] as f32, m11: g2.m[1][1] as f32, m12: g2.m[1][2] as f32,
        m20: g2.m[2][0] as f32, m21: g2.m[2][1] as f32, m22: g2.m[2][2] as f32,
    };

    // coefs：g 行（row0(A^{t+1})，t=0..K-1），f64 算 f32 出
    let a1 = [g2.b1, g2.b2, g2.b3, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    let mut acc = [1.0f64, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
    let mut coefs: Vec<f32> = Vec::with_capacity((3 * K) as usize);
    for _i in 0..K {
        acc = mat3_mul(&a1, &acc); // A^(i+1)
        coefs.push(acc[0] as f32);
        coefs.push(acc[1] as f32);
        coefs.push(acc[2] as f32);
    }
    ctx.queue.write_buffer(&ctx.coefs, 0, f32_bytes(&coefs));
    let rgb_bytes = unsafe {
        std::slice::from_raw_parts(rgb_data.as_ptr() as *const u8, rgb_data.len() * 4)
    };
    ctx.queue.write_buffer(&ctx.rgb, 0, rgb_bytes);

    // 错误作用域包住全部工作（RAII 守卫，poll 后弹出）
    let guard_v = ctx.device.push_error_scope(wgpu::ErrorFilter::Validation);
    let guard_i = ctx.device.push_error_scope(wgpu::ErrorFilter::Internal);

    let mut enc = ctx.device.create_command_encoder(&Default::default());
    {
        let mut cp = enc.begin_compute_pass(&Default::default());
        // 1. 亮度初始化
        run(&ctx, &mut cp, &ctx.bg_la, "init_y", &uni, (w.div_ceil(16), h.div_ceil(16), 1));
        // 2. blend mask
        run(&ctx, &mut cp, &ctx.bg_la, "blend_calc", &uni, (w.div_ceil(16), h.div_ceil(16), 1));
        run(&ctx, &mut cp, &ctx.bg_la, "blend_border", &uni, (w.div_ceil(16), h.div_ceil(16), 1));
        drop(cp);
        ctx.queue.submit([enc.finish()]);
        dump_plane(ctx, &ctx.blend, "blend0");
        let mut enc = ctx.device.create_command_encoder(&Default::default());
        let mut cp = enc.begin_compute_pass(&Default::default());
        // 3. blend mask σ=2.0 IIR（就地）：blend→src，结果直写 blend
        let g2d = flat2(&mut uni, w * h);
        run(&ctx, &mut cp, &ctx.bg_la, "copy_blend2src", &uni, g2d);
        drop(cp);
        ctx.queue.submit([enc.finish()]);
    }
    iir_blur(ctx, &mut uni, &ctx.bg_lc_blend, &g2)?;
    dump_plane(ctx, &ctx.blend, "blend");
    {
        let mut enc = ctx.device.create_command_encoder(&Default::default());
        let mut cp = enc.begin_compute_pass(&Default::default());
        // 4. impulse：y→src，结果写 outp；5×5 钳位块平均
        let g2d = flat2(&mut uni, w * h);
        run(&ctx, &mut cp, &ctx.bg_la, "copy_y2src", &uni, g2d);
        drop(cp);
        ctx.queue.submit([enc.finish()]);
    }
    iir_blur(ctx, &mut uni, &ctx.bg_lc_y, &g2)?;
    dump_plane(ctx, &ctx.impulse, "impulse");
    dump_plane(ctx, &ctx.outp, "lpf");
    {
        let mut enc = ctx.device.create_command_encoder(&Default::default());
        let mut cp = enc.begin_compute_pass(&Default::default());
        run(&ctx, &mut cp, &ctx.bg_la, "impulse_mark", &uni, (w.div_ceil(16), h.div_ceil(16), 1));
        // 5. RL 20 轮
        let g2d = flat2(&mut uni, w * h);
        run(&ctx, &mut cp, &ctx.bg_la, "rl_init", &uni, g2d);
        for _k in 0..20 {
            run(&ctx, &mut cp, &ctx.bg_la, "conv3x3_div", &uni, (w.div_ceil(16), h.div_ceil(16), 1));
            run(&ctx, &mut cp, &ctx.bg_la, "conv3x3_mult", &uni, (w.div_ceil(16), h.div_ceil(16), 1));
            let g2d = flat2(&mut uni, w * h);
            run(&ctx, &mut cp, &ctx.bg_la, "check_stop", &uni, g2d);
        }
        let g2d = flat2(&mut uni, w * h);
        run(&ctx, &mut cp, &ctx.bg_la, "rl_finish", &uni, g2d);
        drop(cp);
        ctx.queue.submit([enc.finish()]);
        dump_plane(ctx, &ctx.y, "yfinal");
        let mut enc = ctx.device.create_command_encoder(&Default::default());
        let mut cp = enc.begin_compute_pass(&Default::default());
        let g2d = flat2(&mut uni, w * h);
        run(&ctx, &mut cp, &ctx.bg_la, "final_rgb", &uni, g2d);
        drop(cp);
        // 6. 读回
        enc.copy_buffer_to_buffer(&ctx.rgb, 0, &ctx.staging, 0, w as u64 * h as u64 * 12);
        ctx.queue.submit([enc.finish()]);
    }
    let _ = ctx.device.poll(wgpu::PollType::wait_indefinitely());

    // 弹错误作用域（后推先弹）
    if let Some(e) = pollster::block_on(guard_i.pop()) {
        eprintln!("gpu scope internal: {e}");
        return Err("gpu error scope tripped");
    }
    if let Some(e) = pollster::block_on(guard_v.pop()) {
        eprintln!("gpu scope validation: {e}");
        return Err("gpu error scope tripped");
    }

    // 读回
    let (tx, rx) = std::sync::mpsc::channel();
    ctx.staging
        .map_async(wgpu::MapMode::Read, .., move |r| {
            let _ = tx.send(r.is_ok());
        });
    let _ = ctx.device.poll(wgpu::PollType::wait_indefinitely());
    if rx.recv_timeout(std::time::Duration::from_secs(60)).is_err() {
        return Err("readback timeout");
    }
    let mapped = ctx
        .staging
        .get_mapped_range(..)
        .map_err(|_| "mapped range unavailable")?;
    let src = unsafe { std::slice::from_raw_parts(mapped.as_ptr() as *const f32, rgb_data.len()) };
    rgb_data.copy_from_slice(src);
    drop(mapped);
    ctx.staging.unmap();
    Ok(())
}

/// 一维核 2D 展平：返回 dispatch 组数，同时把 X 维写进 uni.dim_x
fn flat2(uni: &mut Uni, n: u32) -> (u32, u32, u32) {
    let gx = (n - 1) / 64 + 1;
    uni.dim_x = gx.min(65535);
    (uni.dim_x, (gx - 1) / 65535 + 1, 1)
}

fn dump_plane(ctx: &GpuCtx, buf: &wgpu::Buffer, name: &str) {
    let ok = std::env::var_os("XSEE_GPU_DUMP").is_some();
    if !ok { return; }
    let prefix = std::env::var("XSEE_GPU_DUMP").unwrap_or_default();
    let n = (ctx.w * ctx.h) as u64 * 4;
    let mut enc = ctx.device.create_command_encoder(&Default::default());
    enc.copy_buffer_to_buffer(buf, 0, &ctx.staging, 0, n);
    ctx.queue.submit([enc.finish()]);
    let _ = ctx.device.poll(wgpu::PollType::wait_indefinitely());
    ctx.staging.slice(..n).map_async(wgpu::MapMode::Read, |_| {});
    let _ = ctx.device.poll(wgpu::PollType::wait_indefinitely());
    let mapped = match ctx.staging.slice(..n).get_mapped_range() {
        Ok(m) => m,
        Err(_) => { ctx.staging.unmap(); return; }
    };
    let path = format!("{prefix}_{name}.f32");
    let _ = std::fs::write(&path, &mapped[..]);
    drop(mapped);
    ctx.staging.unmap();
    eprintln!("gpu dump: {path}");
}

fn f32_bytes(v: &[f32]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 4) }
}

fn mat3_mul(x: &[f64; 9], y: &[f64; 9]) -> [f64; 9] {
    let mut o = [0.0f64; 9];
    for i in 0..3 {
        for j in 0..3 {
            o[i * 3 + j] = x[i * 3] * y[j] + x[i * 3 + 1] * y[3 + j] + x[i * 3 + 2] * y[6 + j];
        }
    }
    o
}

fn run(ctx: &GpuCtx, cp: &mut wgpu::ComputePass<'_>, bg: &wgpu::BindGroup, name: &str, uni: &Uni, groups: (u32, u32, u32)) {
    ctx.queue.write_buffer(&ctx.uni, 0, uni.bytes());
    cp.set_pipeline(&ctx.pipelines[name]);
    cp.set_bind_group(0, bg, &[]);
    cp.dispatch_workgroups(groups.0, groups.1, groups.2);
}

/// σ 的 Young–van Vliet IIR 模糊（STANDARD 模式）：H 顺/逆 + V 顺/逆。
/// 入口数据在 scan_src（由调用方拷入），结果落 bg 选定的 scan_dst。
fn iir_blur(ctx: &GpuCtx, uni: &mut Uni, bg: &wgpu::BindGroup, _g: &Yvv) -> Result<(), &'static str> {
    // 完整可分离 IIR：H 顺 → H 逆 → V 顺 → V 逆（缺任何一遍都不是 σ=2 高斯）。
    // dir=0 水平（stride=1, pitch=w），dir=1 垂直（stride=w, pitch=1）；
    // pass=0 顺向（读 scan_src，写 scan_fwd），pass=1 逆向（读 scan_fwd + Triggs 端点，写 scan_dst）。
    for (dir, (stride, line_pitch, line_count, full_len)) in [
        (0u32, (1u32, ctx.w, ctx.h, ctx.w)),
        (1u32, (ctx.w, 1, ctx.w, ctx.h)),
    ] {
        for pass in [0u32, 1u32] {
            let len = full_len - pass;               // 顺 N，逆 N-1（端点由 C 直写）
            let nchunks = (len - 1) / K + 1;
            uni.dir = dir;
            uni.scan_pass = pass;
            uni.line_count = line_count;
            uni.len = len;
            uni.nchunks = nchunks;
            uni.stride = stride;
            uni.line_pitch = line_pitch;
            uni.full_len = full_len;
            uni.pos0 = pass;
            if dir == 1 && pass == 0 {
                // H 两遍已把结果写在 scan_dst；V 顺向要拿它当输入
                let g2d = flat2(uni, ctx.w * ctx.h);
                let mut enc0 = ctx.device.create_command_encoder(&Default::default());
                {
                    let mut cp0 = enc0.begin_compute_pass(&Default::default());
                    run(ctx, &mut cp0, bg, "scan_copy", uni, g2d);
                    drop(cp0);
                    ctx.queue.submit([enc0.finish()]);
                }
            }
            let mut enc = ctx.device.create_command_encoder(&Default::default());
            {
                let mut cp = enc.begin_compute_pass(&Default::default());
                let g2d = flat2(uni, line_count * nchunks);
                run(ctx, &mut cp, bg, "iir_f", uni, g2d);
                run(ctx, &mut cp, bg, "iir_c", uni, (line_count / 64 + 1, 1, 1));
                let g2d = flat2(uni, line_count * len);
                run(ctx, &mut cp, bg, "iir_o", uni, g2d);
                drop(cp);
                ctx.queue.submit([enc.finish()]);
            }
        }
    }
    Ok(())
}
