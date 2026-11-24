//! gpu.rs —— 原生 D3D12 显影加速：RLD 锐化（对照 third_party/libraw_bridge/sharpen.cpp 逐位对齐）。
//!
//! 底座是 dx12.rs（无 wgpu / 无 naga / 无 pollster，系统 d3dcompiler_47 + D3D12 API）。
//! 纪律清单（gpu-raw-调研.md 第二节，LightCraft 真实 issue 换来的）：
//! - **只走 DX12**：枚举硬件适配器、拒软件 WARP（CPU 管线更快）。
//! - **FXC 编译器**（d3dcompiler_47.dll，系统自带）——不碰 PATH 上的 dxcompiler.dll。
//! - **失败即停**：编译/建设备/读回任何一步失败返回 Err，调用方 fail-fast，无 CPU 兜底。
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

use crate::dx12::{self, Buf, Cmd, Device, Dispatch, Pipelines};

const HLSL_LA: &str = include_str!("gpu_rld_la.hlsl");
const HLSL_LC: &str = include_str!("gpu_rld_lc.hlsl");
const K: u32 = 64; // IIR 分块长度

/// 与 HLSL `cbuffer Uni` 逐字段对齐（36 个标量，144 字节，root constants b0）。
#[repr(C)]
#[derive(Clone, Copy)]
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
    /// 转成 36 个 32-bit root constants（HLSL packoffset c0.x..c8.w 一一对应）。
    fn words(&self) -> [u32; 36] {
        unsafe { std::mem::transmute(*self) }
    }
}

const _: () = {
    // 编译期钉住布局：Uni 必须正好 36 个 u32（root constants 数量）
    assert!(std::mem::size_of::<Uni>() == 36 * 4);
};

// LA 12 个 PSO 的索引（与 HLSL entry 名一一对应）
const LA_ENTRIES: [&str; 12] = [
    "init_y", "blend_calc", "blend_border", "impulse_mark", "rl_init",
    "conv3x3_div", "conv3x3_mult", "check_stop", "rl_finish", "final_rgb",
    "copy_blend2src", "copy_y2src",
];
const LC_ENTRIES: [&str; 4] = ["iir_f", "iir_c", "iir_o", "scan_copy"];
fn pi(name: &str) -> usize {
    match name {
        "init_y" => 0, "blend_calc" => 1, "blend_border" => 2, "impulse_mark" => 3,
        "rl_init" => 4, "conv3x3_div" => 5, "conv3x3_mult" => 6, "check_stop" => 7,
        "rl_finish" => 8, "final_rgb" => 9, "copy_blend2src" => 10, "copy_y2src" => 11,
        "iir_f" => 0, "iir_c" => 1, "iir_o" => 2, "scan_copy" => 3,
        _ => panic!("unknown kernel"),
    }
}

struct DeviceRes {
    dev: Arc<Device>,
    la: Pipelines, // u0..u10 = rgb,y,orig,blend,impulse,tmpI,tmp,outp,c_blend,c_y,c_src
    lc: Pipelines, // u0..u5  = coefs,scan_src,scan_fwd,scan_dst_blend,f0,inits
}

static DEVICE: OnceLock<Option<Arc<DeviceRes>>> = OnceLock::new();

fn device_res() -> Option<Arc<DeviceRes>> {
    DEVICE
        .get_or_init(|| match init_device().map(Arc::new) {
            Ok(r) => Some(r),
            Err(e) => { eprintln!("gpu init: {e}"); None }
        })
        .clone()
}

/// 程序启动时调用：提前初始化显卡、编译着色器，消除首次锐化约 0.8s 的停顿。
/// 零 CPU 兜底：初始化失败必须让调用方报错退出，不允许静默降级到 CPU。
pub fn warmup() -> Result<(), String> {
    device_res()
        .map(|_| ())
        .ok_or_else(|| "GPU 设备或着色器初始化失败：需要支持 DX12 的硬件显卡".to_string())
}

fn init_device() -> Result<DeviceRes, String> {
    let dev = Arc::new(Device::new()?);
    let la = dev.compile_pipelines(HLSL_LA, "gpu_rld_la.hlsl", &LA_ENTRIES, 11)?;
    // LC 布局两套 bind（scan_dst 落 blend 或 outp）在 DX12 下用 root UAV 直接换 VA，
    // 两个 PSO 共用一套 root signature / PSO 即可。
    let lc = dev.compile_pipelines(HLSL_LC, "gpu_rld_lc.hlsl", &LC_ENTRIES, 6)?;
    Ok(DeviceRes { dev, la, lc })
}

struct GpuCtx {
    res: Arc<DeviceRes>,
    // 默认堆（UAV）平面
    rgb: Buf, orig: Buf, y: Buf, blend: Buf, impulse: Buf,
    tmpi: Buf, tmp: Buf, outp: Buf,
    scan_src: Buf, scan_fwd: Buf, scan_dst: Buf, f0: Buf, inits: Buf, coefs: Buf,
    // upload（写输入）
    rgb_up: Buf, coefs_up: Buf, input_up: Buf,
    // readback（取结果）
    staging: Buf,
    w: u32, h: u32,
    /// 整段运行期锁：一次锐化 = 写输入 → 一长串**有状态的** pass（IIR 分块扫描、
    /// RL 20 轮）→ 读回，全部打在同一组缓冲上。上下文按 (w,h) 共享，两条显影线
    /// 并发解到同一尺寸时没这把锁会互相穿插 pass，读回来的是碎画面。锁住串行化。
    run_lock: Mutex<()>,
}

// 查看窗口降采样档的锐化尺寸会随窗口变化；按 (w,h) 缓存上下文，避免每次重建设备/缓冲。
static CTX: OnceLock<Mutex<HashMap<(u32, u32), Arc<GpuCtx>>>> = OnceLock::new();

fn init_ctx(w: u32, h: u32) -> Option<GpuCtx> {
    let res = device_res()?;
    let dev = &res.dev;
    let n = (w * h) as u64;
    let mk = |size: u64| -> Option<Buf> { dev.buffer(size).ok() };
    let rgb = mk(n * 12)?;
    let y = mk(n * 4)?;
    let orig = mk(n * 4)?;
    let blend = mk(n * 4)?;
    let impulse = mk(n * 4)?;
    let tmpi = mk(n * 4)?;
    let tmp = mk(n * 4)?;
    let outp = mk(n * 4)?;
    let scan_src = mk(n * 4)?;
    let scan_fwd = mk(n * 4)?;
    let scan_dst = mk(n * 4)?;
    let f0 = mk(n * 4)?;
    let lines_max = w.max(h) as u64;
    let chunks_max = (lines_max - 1) / K as u64 + 1;
    let inits = mk(lines_max * chunks_max * 12)?;
    let coefs = mk(3 * K as u64 * 4)?;
    let rgb_up = dev.upload(n * 12).ok()?;
    let coefs_up = dev.upload(3 * K as u64 * 4).ok()?;
    let input_up = dev.upload(n * 4).ok()?;
    let staging = dev.readback(n * 12).ok()?;
    Some(GpuCtx {
        res, rgb, orig, y, blend, impulse, tmpi, tmp, outp,
        scan_src, scan_fwd, scan_dst, f0, inits, coefs,
        rgb_up, coefs_up, input_up, staging, w, h,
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

/// 调试钩子：对任意小平面跑一次 GPU IIR（STANDARD σ），返回结果。
/// oracle 用它做合成输入单测，定位分块扫描的偏差模式。
pub fn debug_iir_blur(input: &[f32], w: u32, h: u32, sigma: f64) -> Result<Vec<f32>, &'static str> {
    let ctx = init_ctx(w, h).ok_or("gpu init fail")?;
    let g = yvv(sigma);
    let mut uni = Uni {
        w, h, dim_x: 0, dir: 0, scan_pass: 0,
        line_count: h, len: w, nchunks: (w - 1) / K + 1, k: K,
        stride: 1, line_pitch: w, full_len: w, pos0: 0,
        thr: 1.0, amount: 1.0,
        c0: 1.0, c1: 0.0, c2: 0.0, b0: 1.0, b1: 0.0,
        yvv_b1: g.b1 as f32, yvv_b2: g.b2 as f32, yvv_b3: g.b3 as f32, yvv_b: g.big_b as f32,
        e0: ((g.b1 + g.b2 + g.b3) / g.big_b) as f32,
        e1: ((g.b2 + g.b3) / g.big_b) as f32,
        e2: (g.b3 / g.big_b) as f32,
        m00: g.m[0][0] as f32, m01: g.m[0][1] as f32, m02: g.m[0][2] as f32,
        m10: g.m[1][0] as f32, m11: g.m[1][1] as f32, m12: g.m[1][2] as f32,
        m20: g.m[2][0] as f32, m21: g.m[2][1] as f32, m22: g.m[2][2] as f32,
    };
    let coefs = yvv_coefs(&g);
    let dev = &ctx.res.dev;
    dev.write_upload(&ctx.coefs_up, f32_bytes(&coefs)).map_err(|_| "write coefs")?;
    dev.write_upload(&ctx.input_up, f32_bytes(input)).map_err(|_| "write input")?;
    let mut cmd = Cmd::new(dev, &ctx.res.lc).map_err(|_| "cmd new")?;
    cmd.copy_upload(&ctx.coefs, &ctx.coefs_up, coefs.len() as u64 * 4);
    cmd.copy_upload(&ctx.scan_src, &ctx.input_up, input.len() as u64 * 4);
    // LC 段 uav：coefs,scan_src,scan_fwd,scan_dst(blend),f0,inits
    let lc_blend_uavs = [ctx.coefs.va, ctx.scan_src.va, ctx.scan_fwd.va, ctx.blend.va, ctx.f0.va, ctx.inits.va];
    iir_blur_lc(&mut cmd, &ctx, &mut uni, &lc_blend_uavs)?;
    let n = (w * h) as u64 * 4;
    cmd.copy_to_readback(&ctx.staging, &ctx.blend, n);
    cmd.submit().map_err(|_| "submit")?;
    let mut out = vec![0f32; (w * h) as usize];
    dx12::Device::read_map(&ctx.staging, n as usize, |m| {
        for (o, b) in out.chunks_exact_mut(1).zip(m.chunks_exact(4)) {
            o[0] = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        }
    }).map_err(|_| "readback")?;
    Ok(out)
}

/// GPU RLD 锐化：接口与 artalgo_rld_sharpen 一致（交错 RGB 0..65535，就地修改）。
/// 任何失败返回 Err（调用方 fail-fast，无 CPU 兜底）。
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
    // 上下文按 (w,h) 全局共享、缓冲同组复用：整段必须独占，否则同尺寸两路
    // 显影并发时 pass 互相穿插，读回来是碎画面。拿锁放在 init 之后。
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
    let g2 = yvv(2.0);

    let mut uni = Uni {
        w, h, dim_x: 0, dir: 0, scan_pass: 0,
        line_count: h, len: w, nchunks: (w - 1) / K + 1, k: K,
        stride: 1, line_pitch: w, full_len: w, pos0: 0,
        thr: contrast_thr, amount: amount_f,
        c0: c0 as f32, c1: c1 as f32, c2: c2 as f32, b0: 0.0, b1: 0.0, // b0/b1 下面按 kb 填
        yvv_b1: g2.b1 as f32, yvv_b2: g2.b2 as f32, yvv_b3: g2.b3 as f32, yvv_b: g2.big_b as f32,
        e0: ((g2.b1 + g2.b2 + g2.b3) / g2.big_b) as f32,
        e1: ((g2.b2 + g2.b3) / g2.big_b) as f32,
        e2: (g2.b3 / g2.big_b) as f32,
        m00: g2.m[0][0] as f32, m01: g2.m[0][1] as f32, m02: g2.m[0][2] as f32,
        m10: g2.m[1][0] as f32, m11: g2.m[1][1] as f32, m12: g2.m[1][2] as f32,
        m20: g2.m[2][0] as f32, m21: g2.m[2][1] as f32, m22: g2.m[2][2] as f32,
    };
    {
        let mut kb1 = (-1.0 / (2.0 * sigma * sigma)).exp();
        let bsum = 2.0 * kb1 + 1.0;
        kb1 /= bsum;
        uni.b0 = (1.0 / bsum) as f32;
        uni.b1 = kb1 as f32;
    }

    // coefs：g 行（row0(A^{t+1})，t=0..K-1），f64 算 f32 出
    let coefs = yvv_coefs(&g2);
    let dev = &ctx.res.dev;
    dev.write_upload(&ctx.coefs_up, f32_bytes(&coefs)).map_err(|_| "write coefs")?;
    dev.write_upload(&ctx.rgb_up, unsafe {
        std::slice::from_raw_parts(rgb_data.as_ptr() as *const u8, rgb_data.len() * 4)
    }).map_err(|_| "write rgb")?;

    // LA 布局 11 个 root UAV 的 VA（顺序 = HLSL u0..u10）
    let la_uavs = [
        ctx.rgb.va, ctx.y.va, ctx.orig.va, ctx.blend.va, ctx.impulse.va,
        ctx.tmpi.va, ctx.tmp.va, ctx.outp.va,
        ctx.blend.va, ctx.y.va, ctx.scan_src.va, // c_blend, c_y, c_src
    ];

    // XSEE_GPU_DUMP=前缀 时逐阶段落平面（定位用）；正常路径不分段、不额外读回。
    let dump_prefix = std::env::var("XSEE_GPU_DUMP").ok();
    let dump_plane = |cmd: &mut Cmd<'_>, buf: &Buf, name: &str| -> Result<(), &'static str> {
        let Some(prefix) = &dump_prefix else { return Ok(()) };
        let n = (w * h) as u64 * 4;
        cmd.copy_to_readback(&ctx.staging, buf, n);
        cmd.submit().map_err(|e| { eprintln!("dump submit {name}: {e}"); "dump submit" })?;
        let mut out = vec![0f32; (w * h) as usize];
        dx12::Device::read_map(&ctx.staging, n as usize, |m| {
            for (o, b) in out.chunks_exact_mut(1).zip(m.chunks_exact(4)) {
                o[0] = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            }
        }).map_err(|_| "dump readback")?;
        let bytes = unsafe { std::slice::from_raw_parts(out.as_ptr() as *const u8, out.len() * 4) };
        let _ = std::fs::write(format!("{prefix}_{name}.f32"), bytes);
        eprintln!("gpu dump: {prefix}_{name}.f32");
        Ok(())
    };

    // 整段一个 command list，一次 submit；每个 dispatch 后有 UAV barrier 保序。
    let mut cmd = Cmd::new(dev, &ctx.res.la).map_err(|_| "cmd new")?;
    // 1. 写输入
    cmd.copy_upload(&ctx.coefs, &ctx.coefs_up, coefs.len() as u64 * 4);
    cmd.copy_upload(&ctx.rgb, &ctx.rgb_up, rgb_data.len() as u64 * 4);
    // 2. 亮度初始化
    let words = uni.words();
    cmd.dispatch(&ctx.res.la, &Dispatch {
        pso: pi("init_y"), uavs: &la_uavs, uni: &words,
        groups: (w.div_ceil(16), h.div_ceil(16), 1),
    })?;
    // 3. blend mask
    cmd.dispatch(&ctx.res.la, &Dispatch {
        pso: pi("blend_calc"), uavs: &la_uavs, uni: &words,
        groups: (w.div_ceil(16), h.div_ceil(16), 1),
    })?;
    cmd.dispatch(&ctx.res.la, &Dispatch {
        pso: pi("blend_border"), uavs: &la_uavs, uni: &words,
        groups: (w.div_ceil(16), h.div_ceil(16), 1),
    })?;
    dump_plane(&mut cmd, &ctx.blend, "blend0")?;
    if dump_prefix.is_some() { cmd = Cmd::new(dev, &ctx.res.la).map_err(|_| "cmd redump")?; }
    // 4. blend mask σ=2.0 IIR（就地）：blend→src，结果直写 blend
    let g2d = flat2(&mut uni, w * h);
    let words = uni.words();
    cmd.dispatch(&ctx.res.la, &Dispatch {
        pso: pi("copy_blend2src"), uavs: &la_uavs, uni: &words, groups: g2d,
    })?;
    // LC 段的 uav：coefs,scan_src,scan_fwd,scan_dst(blend),f0,inits
    let lc_blend_uavs = [ctx.coefs.va, ctx.scan_src.va, ctx.scan_fwd.va, ctx.blend.va, ctx.f0.va, ctx.inits.va];
    iir_blur_lc(&mut cmd, &ctx, &mut uni, &lc_blend_uavs)?;
    dump_plane(&mut cmd, &ctx.blend, "blend")?;
    if dump_prefix.is_some() { cmd = Cmd::new(dev, &ctx.res.la).map_err(|_| "cmd redump")?; }
    // 5. impulse：y→src，结果写 outp；5×5 钳位块平均的模糊
    let g2d = flat2(&mut uni, w * h);
    let words = uni.words();
    cmd.dispatch(&ctx.res.la, &Dispatch {
        pso: pi("copy_y2src"), uavs: &la_uavs, uni: &words, groups: g2d,
    })?;
    let lc_outp_uavs = [ctx.coefs.va, ctx.scan_src.va, ctx.scan_fwd.va, ctx.outp.va, ctx.f0.va, ctx.inits.va];
    iir_blur_lc(&mut cmd, &ctx, &mut uni, &lc_outp_uavs)?;
    dump_plane(&mut cmd, &ctx.outp, "lpf")?;
    if dump_prefix.is_some() { cmd = Cmd::new(dev, &ctx.res.la).map_err(|_| "cmd redump")?; }
    // 6. impulse 标记 + RL 20 轮
    let words = uni.words();
    cmd.dispatch(&ctx.res.la, &Dispatch {
        pso: pi("impulse_mark"), uavs: &la_uavs, uni: &words,
        groups: (w.div_ceil(16), h.div_ceil(16), 1),
    })?;
    dump_plane(&mut cmd, &ctx.impulse, "impulse")?;
    if dump_prefix.is_some() { cmd = Cmd::new(dev, &ctx.res.la).map_err(|_| "cmd redump")?; }
    let g2d = flat2(&mut uni, w * h);
    let words = uni.words();
    cmd.dispatch(&ctx.res.la, &Dispatch {
        pso: pi("rl_init"), uavs: &la_uavs, uni: &words, groups: g2d,
    })?;
    for _k in 0..20 {
        let words = uni.words();
        cmd.dispatch(&ctx.res.la, &Dispatch {
            pso: pi("conv3x3_div"), uavs: &la_uavs, uni: &words,
            groups: (w.div_ceil(16), h.div_ceil(16), 1),
        })?;
        cmd.dispatch(&ctx.res.la, &Dispatch {
            pso: pi("conv3x3_mult"), uavs: &la_uavs, uni: &words,
            groups: (w.div_ceil(16), h.div_ceil(16), 1),
        })?;
        let g2d = flat2(&mut uni, w * h);
        let words = uni.words();
        cmd.dispatch(&ctx.res.la, &Dispatch {
            pso: pi("check_stop"), uavs: &la_uavs, uni: &words, groups: g2d,
        })?;
    }
    let g2d = flat2(&mut uni, w * h);
    let words = uni.words();
    cmd.dispatch(&ctx.res.la, &Dispatch {
        pso: pi("rl_finish"), uavs: &la_uavs, uni: &words, groups: g2d,
    })?;
    dump_plane(&mut cmd, &ctx.y, "yfinal")?;
    if dump_prefix.is_some() { cmd = Cmd::new(dev, &ctx.res.la).map_err(|_| "cmd redump")?; }
    let g2d = flat2(&mut uni, w * h);
    let words = uni.words();
    cmd.dispatch(&ctx.res.la, &Dispatch {
        pso: pi("final_rgb"), uavs: &la_uavs, uni: &words, groups: g2d,
    })?;
    // 7. 读回
    let bytes = rgb_data.len() as u64 * 4;
    cmd.copy_to_readback(&ctx.staging, &ctx.rgb, bytes);
    cmd.submit().map_err(|e| { eprintln!("gpu rld submit: {e}"); "submit" })?;
    dx12::Device::read_map(&ctx.staging, rgb_data.len() * 4, |m| {
        let src = unsafe { std::slice::from_raw_parts(m.as_ptr() as *const f32, rgb_data.len()) };
        rgb_data.copy_from_slice(src);
    }).map_err(|_| "readback")?;
    Ok(())
}

/// σ 的 Young–van Vliet IIR 模糊（STANDARD 模式）：H 顺/逆 + V 顺/逆。
/// 入口数据在 scan_src，结果落 scan_dst。
/// 同一个 command list 里录 4 组 (2 方向 × 顺/逆)，每组 f→c→o；V 顺向之前 scan_copy 桥接。
fn iir_blur_lc(
    cmd: &mut Cmd<'_>, ctx: &GpuCtx, uni: &mut Uni, uavs: &[u64],
) -> Result<(), &'static str> {
    // H 扫描 stride=1,pitch=w,count=h,full=w；V 扫描 stride=w,pitch=1,count=w,full=h
    for (dir, (stride, line_pitch, line_count, full_len)) in [
        (0u32, (1u32, ctx.w, ctx.h, ctx.w)),
        (1u32, (ctx.w, 1, ctx.w, ctx.h)),
    ] {
        for pass in [0u32, 1u32] {
            let len = full_len - pass;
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
                let words = uni.words();
                cmd.dispatch(&ctx.res.lc, &Dispatch {
                    pso: pi("scan_copy"), uavs, uni: &words, groups: g2d,
                })?;
            }
            // 顺序关键：flat2 会改 uni.dim_x，必须先算 groups（含 flat2），
            // 再把更新后的 uni 打成 root constants。iir_o 的 HLSL 用
            // id=(wg.y*dim_x+wg.x)*64+lid.x，dim_x 用旧值会让线程索引全错乱。
            // 历史 wgpu 版是 run() 内 write_buffer 读当前 uni，等价于此顺序。
            let gf = flat2(uni, line_count * nchunks);
            let words = uni.words();
            cmd.dispatch(&ctx.res.lc, &Dispatch {
                pso: pi("iir_f"), uavs, uni: &words, groups: gf,
            })?;
            let gc = (line_count / 64 + 1, 1, 1);
            let words = uni.words();
            cmd.dispatch(&ctx.res.lc, &Dispatch {
                pso: pi("iir_c"), uavs, uni: &words, groups: gc,
            })?;
            let go = flat2(uni, line_count * len);
            let words = uni.words();
            cmd.dispatch(&ctx.res.lc, &Dispatch {
                pso: pi("iir_o"), uavs, uni: &words, groups: go,
            })?;
        }
    }
    Ok(())
}

/// yvv 的 g 行系数：row0(A^{t+1})，t=0..K-1（f64 算 f32 出，与 C++ 一致）。
fn yvv_coefs(g: &Yvv) -> Vec<f32> {
    let a1 = [g.b1, g.b2, g.b3, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    let mut acc = [1.0f64, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
    let mut coefs: Vec<f32> = Vec::with_capacity((3 * K) as usize);
    for _i in 0..K {
        acc = mat3_mul(&a1, &acc);
        coefs.push(acc[0] as f32);
        coefs.push(acc[1] as f32);
        coefs.push(acc[2] as f32);
    }
    coefs
}

/// 一维核 2D 展平：返回 dispatch 组数，同时把 X 维写进 uni.dim_x
fn flat2(uni: &mut Uni, n: u32) -> (u32, u32, u32) {
    let gx = (n - 1) / 64 + 1;
    uni.dim_x = gx.min(65535);
    (uni.dim_x, (gx - 1) / 65535 + 1, 1)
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
