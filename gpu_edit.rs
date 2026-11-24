//! gpu_edit.rs —— 编辑链路的 GPU 计算引擎（逐元素算子）。
//!
//! 复用 dx12.rs 的 compute 底座：工作缓冲是交错 f32 RGB（0..1，w*h*3 个元素），
//! 上传显存 → 一次 dispatch → 读回 CPU。后续所有逐元素算子（曝光/饱和/曲线…）
//! 都按这个模板加 kernel（gpu_point.hlsl）+ 一个 pub 函数。
//!
//! 失败一律 panic（无 CPU 兜底，见 GPU 迁移方案 P0）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::dx12::{self, Buf, Cmd, Device, Dispatch, Pipelines};

const HLSL: &str = include_str!("gpu_point.hlsl");

struct DeviceRes {
    dev: Arc<Device>,
    point: Pipelines, // u0 = 工作缓冲
}

static DEVICE: OnceLock<Option<Arc<DeviceRes>>> = OnceLock::new();

fn device_res() -> Option<Arc<DeviceRes>> {
    DEVICE
        .get_or_init(|| {
            match (|| -> Result<DeviceRes, String> {
                let dev = Arc::new(Device::new()?);
                let point = dev.compile_pipelines(
                    HLSL,
                    "gpu_point.hlsl",
                    &["exposure_main", "white_balance_main", "lut_apply_main", "rgb_lut_main", "saturation_main"],
                    4, // u0=工作缓冲, u1..u3=LUT(R/G/B)
                )?;
                Ok(DeviceRes { dev, point })
            })() {
                Ok(r) => Some(Arc::new(r)),
                Err(e) => {
                    eprintln!("gpu_edit init: {e}");
                    None
                }
            }
        })
        .clone()
}

/// 按元素数缓存的显存工作缓冲（upload→default→readback 三段）。
struct WorkBuf {
    data: Buf,   // DEFAULT UAV，就地运算
    up: Buf,     // UPLOAD，写输入
    rb: Buf,     // READBACK，取结果
    run_lock: Mutex<()>, // 同尺寸并发时串行，避免两组 dispatch 穿插
}

static BUFS: OnceLock<Mutex<HashMap<usize, Arc<WorkBuf>>>> = OnceLock::new();

fn work_buf(dev: &Device, n: usize) -> Result<Arc<WorkBuf>, String> {
    let map = BUFS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(b) = map.lock().unwrap().get(&n) {
        return Ok(b.clone());
    }
    let bytes = (n * 4) as u64;
    let b = Arc::new(WorkBuf {
        data: dev.buffer(bytes)?,
        up: dev.upload(bytes)?,
        rb: dev.readback(bytes)?,
        run_lock: Mutex::new(()),
    });
    map.lock().unwrap().insert(n, b.clone());
    Ok(b)
}

pub fn f32_bytes(v: &[f32]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 4) }
}

/// LUT 缓冲（65536 项 f32，0..65535 域）+ upload，全局三份（R/G/B，在 work_buf 锁内使用）。
struct LutBuf {
    data: Buf,
    up: Buf,
}
struct LutSet {
    r: LutBuf,
    g: LutBuf,
    b: LutBuf,
}
static LUT: OnceLock<Mutex<Option<LutSet>>> = OnceLock::new();
fn lut_set(dev: &Device) -> Result<std::sync::MutexGuard<'static, Option<LutSet>>, String> {
    let m = LUT.get_or_init(|| Mutex::new(None));
    let mut g = m.lock().map_err(|_| "gpu_edit: lut lock poisoned")?;
    if g.is_none() {
        let mk = |dev: &Device| -> Result<LutBuf, String> {
            let bytes = (65536u64) * 4;
            Ok(LutBuf { data: dev.buffer(bytes)?, up: dev.upload(bytes)? })
        };
        *g = Some(LutSet { r: mk(dev)?, g: mk(dev)?, b: mk(dev)? });
    }
    Ok(g)
}

enum Luts<'a> {
    None,
    One(&'a [f32; 65536]),
    Three(&'a [f32; 65536], &'a [f32; 65536], &'a [f32; 65536]),
}

/// 把工作缓冲交给 GPU、跑一条 kernel、读回。uni 是 36 个 root constant。
fn run_kernel(ws: &mut [f32], pso: usize, uni: &[u32; 36], luts: Luts<'_>) -> Result<(), String> {
    let n = ws.len();
    if n == 0 {
        return Ok(());
    }
    let res = device_res().ok_or("gpu_edit: device init failed")?;
    let wb = work_buf(&res.dev, n)?;
    let _guard = wb.run_lock.lock().map_err(|_| "gpu_edit: lock poisoned")?;
    let lg = lut_set(&res.dev)?;
    let ls = lg.as_ref().ok_or("gpu_edit: lut buf")?;

    let dev = &res.dev;
    dev.write_upload(&wb.up, f32_bytes(ws))?;
    let mut cmd = Cmd::new(dev, &res.point)?;
    cmd.copy_upload(&wb.data, &wb.up, (n * 4) as u64);
    match luts {
        Luts::None => {}
        Luts::One(l) => {
            dev.write_upload(&ls.r.up, f32_bytes(l))?;
            cmd.copy_upload(&ls.r.data, &ls.r.up, 65536 * 4);
        }
        Luts::Three(r, g, b) => {
            dev.write_upload(&ls.r.up, f32_bytes(r))?;
            dev.write_upload(&ls.g.up, f32_bytes(g))?;
            dev.write_upload(&ls.b.up, f32_bytes(b))?;
            cmd.copy_upload(&ls.r.data, &ls.r.up, 65536 * 4);
            cmd.copy_upload(&ls.g.data, &ls.g.up, 65536 * 4);
            cmd.copy_upload(&ls.b.data, &ls.b.up, 65536 * 4);
        }
    }
    cmd.dispatch(&res.point, &Dispatch {
        pso,
        uavs: &[wb.data.va, ls.r.data.va, ls.g.data.va, ls.b.data.va],
        uni,
        groups: (((n as u32) + 255) / 256, 1, 1),
    })?;
    cmd.copy_to_readback(&wb.rb, &wb.data, (n * 4) as u64);
    cmd.submit()?;
    dx12::Device::read_map(&wb.rb, n * 4, |m| {
        let src = unsafe { std::slice::from_raw_parts(m.as_ptr() as *const f32, n) };
        ws.copy_from_slice(src);
    })?;
    Ok(())
}

/// 曝光：在交错 f32 RGB（0..1）工作缓冲上逐元素做。
/// CPU 路径 with_rgb_planes 把 0..1 放大到 0..65535，调用 exposure_core
/// 减 `black*2000`，再 /65535 写回——等价到 0..1 上是减 `black*2000/65535`。
/// 这里直接按 0..1 算，故 blackv 要除 65535 才与 CPU 逐位一致。
/// 无 CPU 兜底，失败 panic。
pub fn exposure(ws: &mut [f32], comp: f32, black: f32) {
    let n = ws.len();
    // 线性百分比：UI 值即亮度增减百分比（调 3 = 亮 3%），不再是 2^comp 的翻倍效应。
    let exp_scale = 1.0 + comp / 100.0;
    let blackv = black * 2000.0f32 / 65535.0f32;
    let mut uni = [0u32; 36];
    uni[0] = n as u32;
    uni[1] = exp_scale.to_bits();
    uni[2] = blackv.to_bits();
    run_kernel(ws, 0, &uni, Luts::None).expect("GPU 曝光失败（无 CPU 兜底）");
}

/// 白平衡：每个像素 RGB 各乘一个增益（0..1 交错缓冲）。无 CPU 兜底，失败 panic。
pub fn white_balance(ws: &mut [f32], rr: f32, gg: f32, bb: f32) {
    let mut uni = [0u32; 36];
    uni[0] = ws.len() as u32;
    uni[4] = rr.to_bits();
    uni[5] = gg.to_bits();
    uni[6] = bb.to_bits();
    run_kernel(ws, 1, &uni, Luts::None).expect("GPU 白平衡失败（无 CPU 兜底）");
}

/// 通用 LUT 应用：lut 是 65536 项、0..65535 域的输出表；
/// 对每个像素 v(0..1)，k=trunc(v*65535)，out=lut[k]/65535。无兜底。
pub fn apply_lut(ws: &mut [f32], lut: &[f32; 65536]) {
    let mut uni = [0u32; 36];
    uni[0] = ws.len() as u32;
    uni[7] = 65536u32; // lut_n (c1.w)
    run_kernel(ws, 2, &uni, Luts::One(lut)).expect("GPU LUT 失败（无 CPU 兜底）");
}

/// 三通道各自 LUT（RGB Curves）。无兜底。
pub fn apply_rgb_lut(ws: &mut [f32], r: &[f32; 65536], g: &[f32; 65536], b: &[f32; 65536]) {
    let mut uni = [0u32; 36];
    uni[0] = ws.len() as u32;
    uni[7] = 65536u32; // lut_n (c1.w)
    run_kernel(ws, 3, &uni, Luts::Three(r, g, b)).expect("GPU RGB LUT 失败（无 CPU 兜底）");
}

/// 饱和度/振动。lum = Rec2020 工作空间亮度行；sat=1+s/100；vib=v/100（自然饱和度强度）。
pub fn saturation(ws: &mut [f32], saturation_param: f32, vibrance_param: f32) {
    let mut uni = [0u32; 36];
    uni[0] = ws.len() as u32;
    let sat = 1.0f32 + saturation_param / 100.0f32;
    let vib = vibrance_param / 100.0f32;
    uni[8] = 0.2790177f32.to_bits();  // c2.x lum_r
    uni[9] = 0.6753402f32.to_bits();  // c2.y lum_g
    uni[10] = 0.0456377f32.to_bits(); // c2.z lum_b
    uni[11] = sat.to_bits();          // c2.w
    uni[12] = vib.to_bits();          // c3.x
    uni[13] = (if vibrance_param != 0.0 { 1.0f32.to_bits() } else { 0u32 }); // c3.y vib_on（必须是 float 1.0 的位型，不是整数1）
    run_kernel(ws, 4, &uni, Luts::None).expect("GPU 饱和度失败（无 CPU 兜底）");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: &[f32], b: &[f32]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() <= 1e-5)
    }

    #[test]
    fn exposure_matches_cpu_core() {
        let n = 64 * 64 * 3;
        let mut base = vec![0.0f32; n];
        for (i, v) in base.iter_mut().enumerate() {
            *v = ((i % 251) as f32) / 250.0; // 0..1 交错 RGB
        }
        let comp = 1.5f32;
        let black = 0.02f32;
        let mut cpu = base.clone();
        let scale = 1.0 + comp / 100.0;
        let blackv = black * 2000.0f32 / 65535.0f32;
        for v in cpu.iter_mut() {
            *v = (*v * scale - blackv).max(0.0);
        }
        let mut gpu = base.clone();
        exposure(&mut gpu, comp, black);
        assert!(approx(&cpu, &gpu), "GPU 曝光与 CPU 核心不一致");
    }

    #[test]
    fn white_balance_matches_cpu() {
        let n = 64 * 64 * 3;
        let mut base = vec![0.0f32; n];
        for (i, v) in base.iter_mut().enumerate() {
            *v = ((i % 251) as f32) / 250.0;
        }
        let (rr, gg, bb) = (1.2f32, 0.9f32, 1.05f32);
        let mut cpu = base.clone();
        for px in cpu.chunks_exact_mut(3) {
            px[0] = (px[0] * rr).max(0.0);
            px[1] = (px[1] * gg).max(0.0);
            px[2] = (px[2] * bb).max(0.0);
        }
        let mut gpu = base.clone();
        white_balance(&mut gpu, rr, gg, bb);
        assert!(approx(&cpu, &gpu), "GPU 白平衡与 CPU 不一致");
    }
}
