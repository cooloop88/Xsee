//! gpu_session.rs —— 常驻显存编辑会话：图像上传一次留在显存，
//! 转换 + 全部 GPU 算子在同一条 command list 上依次 dispatch，链尾才读回一次 BGRA。
//! 这是消除"全尺寸每帧来回搬 500MB"的核心（阶段 2）。
//!
//! 当前支持：BGRA→ws、曝光、白平衡、饱和度、RGB曲线LUT、SoftLight LUT、ws→BGRA。
//! 链里其它 CPU 算子仍由调用方决定（本会话逐阶段推进，先服务最常用的曝光链）。

use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::sync::{Arc, Mutex, OnceLock};

use crate::dx12::{self, Buf, Cmd, Device, Dispatch, Pipelines};

const HLSL: &str = include_str!("gpu_point.hlsl");

// kernel 索引（与 gpu_edit.rs 编译 entries 顺序一致）
const K_EXPOSURE: usize = 0;
const K_WHITE_BALANCE: usize = 1;
const K_LUT: usize = 2;
const K_RGB_LUT: usize = 3;
const K_SATURATION: usize = 4;
const K_BGRA_TO_WS: usize = 5;
const K_WS_TO_BGRA: usize = 6;
const K_TO_LINEAR: usize = 7;
const K_TO_DISPLAY: usize = 8;
const K_CHANNEL_MIXER: usize = 9;

const ENTRIES: [&str; 10] = [
    "exposure_main", "white_balance_main", "lut_apply_main", "rgb_lut_main",
    "saturation_main", "bgra_to_ws_main", "ws_to_bgra_main",
    "to_linear_main", "to_display_main", "channel_mixer_main",
];

struct DevRes {
    dev: Arc<Device>,
    pl: Pipelines, // 4 UAV: u0=ws, u1=inBGRA/lut, u2=outBGRA/lutG, u3=lutB
}
static DEV: OnceLock<Option<Arc<DevRes>>> = OnceLock::new();
fn dev_res() -> Option<Arc<DevRes>> {
    DEV.get_or_init(|| {
        match (|| -> Result<DevRes, String> {
            // 用全局共享 device（与 gpu_pipe 同底），使复杂算子能直接在 ws 的 VA 上接力。
            let shared = crate::dx12::shared().ok_or("no shared device")?;
            let dev = shared.dev.clone();
            let pl = dev.compile_pipelines(HLSL, "gpu_point.hlsl", &ENTRIES, 4)?;
            Ok(DevRes { dev, pl })
        })() {
            Ok(r) => Some(Arc::new(r)),
            Err(e) => { eprintln!("gpu_session init: {e}"); None }
        }
    })
    .clone()
}

/// 全局共享 device（供 gpu_pipe 复用，实现跨模块 VA 接力）。
pub(crate) fn shared_device() -> Option<Arc<Device>> {
    crate::dx12::shared().map(|s| s.dev.clone())
}

/// 一组像素级算子（按顺序在显存上执行）。
pub enum Op {
    ToLinear,
    ToDisplay,
    Exposure { comp: f32, black: f32 },
    WhiteBalance { rr: f32, gg: f32, bb: f32 },
    Lut { table: Box<[f32; 65536]> },
    RgbLut { r: Box<[f32; 65536]>, g: Box<[f32; 65536]>, b: Box<[f32; 65536]> },
    Saturation { sat: f32, vib: f32 },
    ChannelMixer { m: [f32; 9] },
    ToneEqualizer { bands: [i32; 5], regularization: i32, pivot: f32 },
    LogEncoding { gain: f32, black_ev: f32, white_ev: f32, target_gray: f32, satcontrol: i32, hlcompr: i32 },
    ToneCurve { curve: Vec<f64> },
    Drc { threshold: f32, amount: f32, satcontrol: i32 },
    LogEncodingAuto { autogain: bool, gain_in: f32, target_gray: f32, satcontrol: i32, hlcompr: i32 },
    LogEncodingReg1 { gain: f32, black_ev: f32, white_ev: f32, target_gray: f32, satcontrol: i32, hlcompr: i32, regularization: i32 },
    Sharpen { sigma: f32, amount: f32 },
    PcvVignette { strength: f32, roundness: f32, feather: f32, cx: f32, cy: f32 },
    // 剩余 9 个界面算子的 GPU 实现（无 CPU 兜底）
    LuminanceCurve { l: Box<[f32;32770]>, a: Box<[f32;65536]>, b: Box<[f32;65536]>, chroma: f32 },
    TextureBoost { strength: f32, detail: f32, iterations: i32 },
    Impulse { thresh: f32 },
    ColorCorrection { params: [f32;25] },
    Defringe { radius: f32, thresh: f32, hue: Box<[f32;65536]> },
    Dehaze { ambient: [f32;3], omega: f32, luminance: bool },
    HslEqualizer { hue: Box<[f32;65536]>, sat: Box<[f32;65536]>, lit: Box<[f32;65536]>, smoothing: f32 },
    Denoise { luminance: f32, chrominance: f32, detail: f32 },
}

/// 按 (w,h) 缓存的常驻显存缓冲集合。
struct Resident {
    bgra_up: Buf,   // UPLOAD 暂存：CPU 写入的打包 BGRA
    ws_up: Buf,     // UPLOAD 暂存：tone_eq 写回交错 f32
    bgra_in: Buf,   // u1 DEFAULT 输入打包 BGRA
    ws: Buf,        // u0 工作 f32（w*h*3）
    bgra_out: Buf,  // u2 输出打包 BGRA
    lut_r: Buf, lut_g: Buf, lut_b: Buf, // LUT 三表（也复用为 bgra_to_ws 的 u1 / ws_to_bgra 的 u2）
    lut_r_up: Buf, lut_g_up: Buf, lut_b_up: Buf, // UPLOAD 暂存：LUT 表上传（DEFAULT 堆不能 CPU Map，且三表须各自独立，共一块会在提交前串味）
    staging: Buf,   // readback（w*h*4）
    /// 当前 bgra_in 装的是哪份原图的数据身份：(bgra 数据指针, w, h)。
    /// 拖动参数时原图不变，据此跳过整张原图的 CPU→显存重传。
    bgra_key: Mutex<Option<(usize, u32, u32)>>,
    w: u32, h: u32,
    lock: Mutex<()>,
}
static RES: OnceLock<Mutex<HashMap<(u32, u32), Arc<Resident>>>> = OnceLock::new();

fn resident(dev: &Device, w: u32, h: u32) -> Result<Arc<Resident>, String> {
    let map = RES.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(r) = map.lock().unwrap().get(&(w, h)) { return Ok(r.clone()); }
    let npix = w as u64 * h as u64;
    let r = Arc::new(Resident {
        bgra_up: dev.upload(npix * 4)?,
        ws_up: dev.upload(npix * 3 * 4)?,
        bgra_in: dev.buffer(npix * 4)?,
        ws: dev.buffer(npix * 3 * 4)?,
        bgra_out: dev.buffer(npix * 4)?,
        lut_r: dev.buffer(65536 * 4)?,
        lut_g: dev.buffer(65536 * 4)?,
        lut_b: dev.buffer(65536 * 4)?,
        lut_r_up: dev.upload(65536 * 4)?,
        lut_g_up: dev.upload(65536 * 4)?,
        lut_b_up: dev.upload(65536 * 4)?,
        staging: dev.readback(npix * 3 * 4)?, // 够大：既装 BGRA(npix*4) 也装 ws(npix*3*4)
        bgra_key: Mutex::new(None),
        w, h, lock: Mutex::new(()),
    });
    map.lock().unwrap().insert((w, h), r.clone());
    Ok(r)
}

/// base 的 RGBA→BGRA 缓存：拖动时基准图 stable（同一块内存），只转一次。
/// 存 `Arc<Vec<u8>>`：命中返回同一 Arc（指针稳定，供 run() 判定原图是否未变），
/// 也省掉每次 96MB 的深拷贝。
static BASE_BGRA: OnceLock<Mutex<Option<(usize, u32, u32, Arc<Vec<u8>>)>>> = OnceLock::new();

/// 把 base(RGBA) 转成打包 BGRA，按数据指针+尺寸缓存（拖动基准稳定，只算一次）。
pub fn base_bgra(base: &[u8], w: u32, h: u32) -> Arc<Vec<u8>> {
    let key = base.as_ptr() as usize;
    let cache = BASE_BGRA.get_or_init(|| Mutex::new(None));
    if let Some((p, cw, ch, px)) = cache.lock().unwrap().as_ref() {
        if *p == key && *cw == w && *ch == h {
            return px.clone();
        }
    }
    let npix = (w as usize) * (h as usize);
    let mut px = Vec::with_capacity(npix * 4);
    for c in base.chunks_exact(4) {
        px.extend_from_slice(&[c[2], c[1], c[0], c[3]]);
    }
    let px = Arc::new(px);
    *cache.lock().unwrap() = Some((key, w, h, px.clone()));
    px
}

/// 执行一组算子：bgra(打包 BGRA) → GPU 转换 → 算子链 → 读回打包 BGRA。
/// 全程一次上传、一次读回，中间不落地 CPU。
pub fn run(bgra: &[u8], w: u32, h: u32, ops: &[Op]) -> Result<Vec<u8>, String> {
    let npix = w as usize * h as usize;
    if bgra.len() < npix * 4 { return Err("session: bad bgra len".into()); }
    let res = dev_res().ok_or("session: device init failed")?;
    let r = resident(&res.dev, w, h)?;
    let _g = r.lock.lock().map_err(|_| "session: lock poisoned")?;
    let dev = &res.dev;

    let mut cmd = Cmd::new(dev, &res.pl)?;

    // 上传输入（打包 BGRA）到 UPLOAD 暂存，再拷到 DEFAULT。
    // 原图未变（拖动参数）时 bgra_in 已常驻显存，跳过这趟整图 CPU→GPU 重传。
    // copy_upload 只是录进 cmd，与后续 dispatch 同一条 list 一次 submit，无额外 fence。
    let key = (bgra.as_ptr() as usize, w, h);
    {
        let mut bk = r.bgra_key.lock().map_err(|_| "session: bgra_key poisoned")?;
        if *bk != Some(key) {
            dev.write_upload(&r.bgra_up, bgra)?;
            cmd.copy_upload(&r.bgra_in, &r.bgra_up, (npix * 4) as u64);
            *bk = Some(key);
        }
    }

    // BGRA → ws（u0=ws, u1=bgra_in）
    let mut uni = [0u32; 36];
    uni[0] = npix as u32;
    cmd.dispatch(&res.pl, &Dispatch {
        pso: K_BGRA_TO_WS, uavs: &[r.ws.va, r.bgra_in.va, r.bgra_out.va, r.lut_b.va],
        uni: &uni, groups: (((npix as u32) + 255) / 256, 1, 1),
    })?;

    // 依次 dispatch 算子（全部在 ws 上就地，不读回）
    // 注意：算子 kernel 处理的是交错 f32（npix*3 个元素），n 必须是 npix*3；
    // 格式转换 kernel 才用 npix（像素数）。
    // ToneEqualizer 需要 8+ UAV 的复杂管线（引导滤波），用独立的 gpu_pipe 实现：
    // 先把当前 ws 读回 → tone_eq_gpu 算 → 再上传回 ws。仍是 GPU 计算（非 CPU 回退），
    // 代价是这一步多一次读回/上传；相比 CPU 的 1 秒仍快一个数量级。
    for op in ops {
        // 需要多缓冲复杂管线的算子（gpu_pipe）：把主 cmd flush 到 ws 后，用 Chain
        // 直接在常驻 ws 的 VA 上接力（零整图 CPU 中转），再重开主 cmd。
        // 先看是否是「已显存接力化」的算子（record_* 系列）。
        match op {
            Op::ToneEqualizer { bands, regularization, pivot } => {
                cmd.submit()?;
                let mut chain = crate::gpu_pipe::Chain::new()?;
                chain.attach_external("ws", r.ws.va);
                crate::gpu_pipe::record_tone_eq(&mut chain, w as usize, h as usize, bands, *regularization, *pivot)?;
                chain.submit()?;
                cmd = Cmd::new(dev, &res.pl)?;
                continue;
            }
            Op::Sharpen { sigma, amount } => {
                cmd.submit()?; // flush 点级算子结果到 ws
                let mut chain = crate::gpu_pipe::Chain::new()?;
                chain.attach_external("ws", r.ws.va);
                crate::gpu_pipe::record_usm(&mut chain, w as usize, h as usize, *sigma, *amount)?;
                chain.submit()?;
                cmd = Cmd::new(dev, &res.pl)?;
                continue;
            }
            Op::PcvVignette { strength, roundness, feather, cx, cy } => {
                cmd.submit()?;
                let mut chain = crate::gpu_pipe::Chain::new()?;
                chain.attach_external("ws", r.ws.va);
                crate::gpu_pipe::record_pcv(&mut chain, w as usize, h as usize, *strength, *roundness, *feather, *cx, *cy)?;
                chain.submit()?;
                cmd = Cmd::new(dev, &res.pl)?;
                continue;
            }
            Op::ToneCurve { curve } => {
                cmd.submit()?;
                let mut chain = crate::gpu_pipe::Chain::new()?;
                chain.attach_external("ws", r.ws.va);
                crate::gpu_pipe::record_tone_curve(&mut chain, w as usize, h as usize, curve)?;
                chain.submit()?;
                cmd = Cmd::new(dev, &res.pl)?;
                continue;
            }
            Op::LogEncoding { gain, black_ev, white_ev, target_gray, satcontrol, hlcompr } => {
                cmd.submit()?;
                let mut chain = crate::gpu_pipe::Chain::new()?;
                chain.attach_external("ws", r.ws.va);
                crate::gpu_pipe::record_log_encoding(&mut chain, w as usize, h as usize, *gain, *black_ev, *white_ev, *target_gray, *satcontrol, *hlcompr)?;
                chain.submit()?;
                cmd = Cmd::new(dev, &res.pl)?;
                continue;
            }
            Op::Drc { threshold, amount, satcontrol } => {
                cmd.submit()?;
                let mut chain = crate::gpu_pipe::Chain::new()?;
                chain.attach_external("ws", r.ws.va);
                crate::gpu_pipe::record_drc(&mut chain, w as usize, h as usize, *threshold, *amount, *satcontrol)?;
                chain.submit()?;
                cmd = Cmd::new(dev, &res.pl)?;
                continue;
            }
            Op::ColorCorrection { params } => {
                cmd.submit()?;
                let mut chain = crate::gpu_pipe::Chain::new()?;
                chain.attach_external("ws", r.ws.va);
                crate::gpu_pipe::record_color_correction(&mut chain, w as usize, h as usize, params)?;
                chain.submit()?;
                cmd = Cmd::new(dev, &res.pl)?;
                continue;
            }
            Op::LuminanceCurve { l, a, b, chroma } => {
                cmd.submit()?;
                let mut chain = crate::gpu_pipe::Chain::new()?;
                chain.attach_external("ws", r.ws.va);
                crate::gpu_pipe::record_luminance_curve(&mut chain, w as usize, h as usize, &l[..], &a[..], &b[..], *chroma)?;
                chain.submit()?;
                cmd = Cmd::new(dev, &res.pl)?;
                continue;
            }
            Op::LogEncodingAuto { autogain, gain_in, target_gray, satcontrol, hlcompr } => {
                cmd.submit()?;
                let mut chain = crate::gpu_pipe::Chain::new()?;
                chain.attach_external("ws", r.ws.va);
                crate::gpu_pipe::record_log_encoding_auto(&mut chain, w as usize, h as usize,
                    *autogain, *gain_in, *target_gray, *satcontrol, *hlcompr)?;
                chain.submit()?;
                cmd = Cmd::new(dev, &res.pl)?;
                continue;
            }
            Op::LogEncodingReg1 { gain, black_ev, white_ev, target_gray, satcontrol, hlcompr, regularization } => {
                cmd.submit()?;
                let mut chain = crate::gpu_pipe::Chain::new()?;
                chain.attach_external("ws", r.ws.va);
                crate::gpu_pipe::record_log_encoding_reg1(&mut chain, w as usize, h as usize,
                    *gain, *black_ev, *white_ev, *target_gray, *satcontrol, *hlcompr, *regularization)?;
                chain.submit()?;
                cmd = Cmd::new(dev, &res.pl)?;
                continue;
            }
            Op::TextureBoost { strength, detail, iterations } => {
                cmd.submit()?;
                let mut chain = crate::gpu_pipe::Chain::new()?;
                chain.attach_external("ws", r.ws.va);
                crate::gpu_pipe::record_texture_boost(&mut chain, w as usize, h as usize, *strength, *detail, *iterations)?;
                chain.submit()?;
                cmd = Cmd::new(dev, &res.pl)?;
                continue;
            }
            Op::Impulse { thresh } => {
                cmd.submit()?;
                let mut chain = crate::gpu_pipe::Chain::new()?;
                chain.attach_external("ws", r.ws.va);
                crate::gpu_pipe::record_impulse(&mut chain, w as usize, h as usize, *thresh)?;
                chain.submit()?;
                cmd = Cmd::new(dev, &res.pl)?;
                continue;
            }
            Op::Defringe { radius, thresh, hue } => {
                cmd.submit()?;
                let mut chain = crate::gpu_pipe::Chain::new()?;
                chain.attach_external("ws", r.ws.va);
                crate::gpu_pipe::record_defringe(&mut chain, w as usize, h as usize, *radius, *thresh, hue)?;
                chain.submit()?;
                cmd = Cmd::new(dev, &res.pl)?;
                continue;
            }
            Op::Dehaze { ambient, omega, luminance } => {
                cmd.submit()?;
                let mut chain = crate::gpu_pipe::Chain::new()?;
                chain.attach_external("ws", r.ws.va);
                crate::gpu_pipe::record_dehaze(&mut chain, w as usize, h as usize, *ambient, *omega, *luminance)?;
                chain.submit()?;
                cmd = Cmd::new(dev, &res.pl)?;
                continue;
            }
            Op::HslEqualizer { hue, sat, lit, smoothing } => {
                cmd.submit()?;
                let mut chain = crate::gpu_pipe::Chain::new()?;
                chain.attach_external("ws", r.ws.va);
                crate::gpu_pipe::record_hsl_equalizer(&mut chain, w as usize, h as usize, hue, sat, lit, *smoothing)?;
                chain.submit()?;
                cmd = Cmd::new(dev, &res.pl)?;
                continue;
            }
            Op::Denoise { luminance, chrominance, detail } => {
                cmd.submit()?;
                let mut chain = crate::gpu_pipe::Chain::new()?;
                chain.attach_external("ws", r.ws.va);
                crate::gpu_pipe::record_denoise(&mut chain, w as usize, h as usize, *luminance, *chrominance, *detail)?;
                chain.submit()?;
                cmd = Cmd::new(dev, &res.pl)?;
                continue;
            }
            _ => {}
        }
        // 其余点级算子仍在主 cmd 上 dispatch（见下方 match）。
        let mut u = [0u32; 36];
        u[0] = (npix * 3) as u32;
        match op {
            Op::ToLinear => { dispatch(&mut cmd, &res.pl, &r, K_TO_LINEAR, &u)?; }
            Op::ToDisplay => { dispatch(&mut cmd, &res.pl, &r, K_TO_DISPLAY, &u)?; }
            Op::Exposure { comp, black } => {
                u[1] = (1.0 + *comp / 100.0).to_bits();
                u[2] = (*black * 2000.0 / 65535.0).to_bits();
                dispatch(&mut cmd, &res.pl, &r, K_EXPOSURE, &u)?;
            }
            Op::WhiteBalance { rr, gg, bb } => {
                u[4] = rr.to_bits(); u[5] = gg.to_bits(); u[6] = bb.to_bits();
                dispatch(&mut cmd, &res.pl, &r, K_WHITE_BALANCE, &u)?;
            }
            Op::Lut { table } => {
                dev.write_upload(&r.lut_r_up, crate::gpu_edit::f32_bytes(&table[..]))?;
                cmd.copy_upload(&r.lut_r, &r.lut_r_up, 65536 * 4);
                u[7] = 65536;
                dispatch_lut(&mut cmd, &res.pl, &r, K_LUT, &u)?;
            }
            Op::RgbLut { r: lr, g: lg, b: lb } => {
                dev.write_upload(&r.lut_r_up, crate::gpu_edit::f32_bytes(&lr[..]))?;
                cmd.copy_upload(&r.lut_r, &r.lut_r_up, 65536 * 4);
                dev.write_upload(&r.lut_g_up, crate::gpu_edit::f32_bytes(&lg[..]))?;
                cmd.copy_upload(&r.lut_g, &r.lut_g_up, 65536 * 4);
                dev.write_upload(&r.lut_b_up, crate::gpu_edit::f32_bytes(&lb[..]))?;
                cmd.copy_upload(&r.lut_b, &r.lut_b_up, 65536 * 4);
                u[7] = 65536;
                dispatch_lut(&mut cmd, &res.pl, &r, K_RGB_LUT, &u)?;
            }
            Op::Saturation { sat, vib } => {
                u[8] = 0.2790177f32.to_bits(); u[9] = 0.6753402f32.to_bits();
                u[10] = 0.0456377f32.to_bits(); u[11] = (1.0 + sat / 100.0).to_bits();
                // 自然饱和度强度 vib/100 ∈[-1,1]；kernel 内做保号幂变换 sign(d)*|d|^(1-vib*0.1)。
                u[12] = (vib / 100.0).to_bits();
                u[13] = if *vib != 0.0 { 1.0f32.to_bits() } else { 0u32 };
                dispatch(&mut cmd, &res.pl, &r, K_SATURATION, &u)?;
            }
            Op::ChannelMixer { m } => {
                u[14] = m[0].to_bits(); u[15] = m[1].to_bits(); u[16] = m[2].to_bits();
                u[17] = m[3].to_bits(); u[18] = m[4].to_bits(); u[19] = m[5].to_bits();
                u[20] = m[6].to_bits(); u[21] = m[7].to_bits(); u[22] = m[8].to_bits();
                dispatch(&mut cmd, &res.pl, &r, K_CHANNEL_MIXER, &u)?;
            }
            Op::ToneEqualizer { .. } | Op::LogEncoding { .. } | Op::ToneCurve { .. } | Op::Drc { .. } | Op::LogEncodingAuto { .. } | Op::LogEncodingReg1 { .. }
            | Op::LuminanceCurve { .. } | Op::TextureBoost { .. } | Op::Impulse { .. }
            | Op::ColorCorrection { .. } | Op::Defringe { .. } | Op::Dehaze { .. } | Op::HslEqualizer { .. } | Op::Denoise { .. } => unreachable!(), // 已在上面单独处理
            Op::Sharpen { .. } | Op::PcvVignette { .. } => unreachable!(), // 已在第一个 match 走 Chain 显存接力并 continue
        }
    }

    // ws → 打包 BGRA（u0=ws, u2=bgra_out）
    uni[0] = npix as u32;
    cmd.dispatch(&res.pl, &Dispatch {
        pso: K_WS_TO_BGRA, uavs: &[r.ws.va, r.bgra_in.va, r.bgra_out.va, r.lut_b.va],
        uni: &uni, groups: (((npix as u32) + 255) / 256, 1, 1),
    })?;
    cmd.copy_to_readback(&r.staging, &r.bgra_out, (npix * 4) as u64);
    cmd.submit()?;

    let mut out = vec![0u8; npix * 4];
    dx12::Device::read_map(&r.staging, npix * 4, |m| out.copy_from_slice(m))?;
    Ok(out)
}

fn dispatch(cmd: &mut Cmd<'_>, pl: &Pipelines, r: &Resident, pso: usize, u: &[u32; 36]) -> Result<(), String> {
    cmd.dispatch(pl, &Dispatch {
        pso, uavs: &[r.ws.va, r.bgra_in.va, r.bgra_out.va, r.lut_b.va],
        uni: u, groups: (((u[0] as u32) + 255) / 256, 1, 1),
    }).map_err(|e| e.to_string())
}

fn dispatch_lut(cmd: &mut Cmd<'_>, pl: &Pipelines, r: &Resident, pso: usize, u: &[u32; 36]) -> Result<(), String> {
    cmd.dispatch(pl, &Dispatch {
        pso, uavs: &[r.ws.va, r.lut_r.va, r.lut_g.va, r.lut_b.va],
        uni: u, groups: (((u[0] as u32) + 255) / 256, 1, 1),
    }).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_resident_buffer_reused() {
        // 连续两帧用同一尺寸：第二帧应命中缓存（不重建显存缓冲），结果仍正确。
        let (w, h) = (16u32, 16u32);
        let npix = (w * h) as usize;
        let bgra = vec![64u8; npix * 4];
        let a = run(&bgra, w, h, &[]).unwrap(); // 纯转换往返
        let b = run(&bgra, w, h, &[]).unwrap();
        assert_eq!(a, b, "两帧结果应一致");
        // 验证缓存命中：连续两次取同一尺寸的 Resident 应返回同一个实例（非重建）。
        let r1 = resident(&dev_res().unwrap().dev, w, h).unwrap();
        let r2 = resident(&dev_res().unwrap().dev, w, h).unwrap();
        assert!(Arc::ptr_eq(&r1, &r2), "缓存命中应返回同一 Resident 实例");
    }

    #[test]
    fn session_exposure_matches_cpu() {
        let (w, h) = (32u32, 32u32);
        let npix = (w * h) as usize;
        let mut bgra = vec![0u8; npix * 4];
        for i in 0..npix {
            bgra[i * 4] = (i * 7 % 256) as u8;
            bgra[i * 4 + 1] = (i * 13 % 256) as u8;
            bgra[i * 4 + 2] = (i * 29 % 256) as u8;
            bgra[i * 4 + 3] = 255;
        }
        // 只跑曝光，comp=1.0 black=0
        let out = run(&bgra, w, h, &[Op::Exposure { comp: 1.0, black: 0.0 }]).unwrap();
        let scale = 2.0f32;
        for i in 0..npix {
            let r = (bgra[i * 4 + 2] as f32 / 255.0 * scale).min(1.0);
            let g = (bgra[i * 4 + 1] as f32 / 255.0 * scale).min(1.0);
            let b = (bgra[i * 4] as f32 / 255.0 * scale).min(1.0);
            let er = (r * 255.0).round() as u8;
            let eg = (g * 255.0).round() as u8;
            let eb = (b * 255.0).round() as u8;
            assert!((out[i * 4 + 2] as i32 - er as i32).abs() <= 1, "R @ {i}");
            assert!((out[i * 4 + 1] as i32 - eg as i32).abs() <= 1, "G @ {i}");
            assert!((out[i * 4] as i32 - eb as i32).abs() <= 1, "B @ {i}");
            assert_eq!(out[i * 4 + 3], 255, "A @ {i}");
        }
    }

    #[test]
    fn session_rgb_lut_matches_cpu() {
        // 钉住 RGB 曲线 LUT 上传修复：此前 write_upload 直接写 DEFAULT 堆的
        // lut_r/g/b（Map 必失败），整条链 Err。现在经 lut_up 中转应正确出图。
        let (w, h) = (32u32, 32u32);
        let npix = (w * h) as usize;
        let mut bgra = vec![0u8; npix * 4];
        for i in 0..npix {
            bgra[i * 4] = (i * 29 % 256) as u8;     // B
            bgra[i * 4 + 1] = (i * 13 % 256) as u8; // G
            bgra[i * 4 + 2] = (i * 7 % 256) as u8;  // R
            bgra[i * 4 + 3] = 255;
        }
        // 三通道各自不同的一元 LUT：R 减半、G 提亮、B 反转，恒等之外的明确变化。
        let mut lr = Box::new([0f32; 65536]);
        let mut lg = Box::new([0f32; 65536]);
        let mut lb = Box::new([0f32; 65536]);
        for i in 0..65536 {
            lr[i] = i as f32 * 0.5;                       // R ×0.5
            lg[i] = ((i as f32) * 0.5 + 16384.0).min(65535.0); // G 提亮
            lb[i] = 65535.0 - i as f32;                   // B 反转
        }
        let out = run(&bgra, w, h, &[Op::RgbLut { r: lr.clone(), g: lg.clone(), b: lb.clone() }]).unwrap();
        for i in 0..npix {
            // GPU 里 v(0..1) → k=trunc(v*65535) → lut[k]/65535 → 再 round*255 回 8bit。
            let exp = |raw: u8, lut: &[f32; 65536]| -> u8 {
                let k = (raw as f32 / 255.0 * 65535.0) as usize;
                (lut[k] / 65535.0 * 255.0).round().clamp(0.0, 255.0) as u8
            };
            let er = exp(bgra[i * 4 + 2], &lr);
            let eg = exp(bgra[i * 4 + 1], &lg);
            let eb = exp(bgra[i * 4], &lb);
            assert!((out[i * 4 + 2] as i32 - er as i32).abs() <= 1, "R @ {i}");
            assert!((out[i * 4 + 1] as i32 - eg as i32).abs() <= 1, "G @ {i}");
            assert!((out[i * 4] as i32 - eb as i32).abs() <= 1, "B @ {i}");
        }
    }

    #[test]
    fn session_bgra_key_reupload_on_content_change() {
        // 钉住 bgra_key 复用：同尺寸换图（内容变、指针变）必须重新上传，
        // 结果须反映新内容；同指针（拖动）则复用常驻 bgra_in。
        let (w, h) = (16u32, 16u32);
        let npix = (w * h) as usize;
        let mut bgra_a = vec![64u8; npix * 4]; // 全灰
        let mut bgra_b = vec![200u8; npix * 4]; // 亮
        for i in 0..npix { bgra_a[i * 4 + 3] = 255; bgra_b[i * 4 + 3] = 255; }
        // 空算子链：纯 BGRA→ws→BGRA 往返，输出应≈输入（含 A 硬编码 255）。
        let out_a = run(&bgra_a, w, h, &[]).unwrap();
        let out_b = run(&bgra_b, w, h, &[]).unwrap();
        // 换图后结果必须不同（否则 bgra_key 错误跳过了上传）。
        assert_ne!(out_a, out_b, "换图后应重新上传，结果必须反映新内容");
        // 同内容再跑一次，结果稳定。
        let out_a2 = run(&bgra_a, w, h, &[]).unwrap();
        assert_eq!(out_a, out_a2, "同内容重跑结果应一致");
    }
}
