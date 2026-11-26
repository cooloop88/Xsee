//! gpu_session.rs —— 常驻显存编辑会话：图像上传一次留在显存，
//! 转换 + 全部 GPU 算子在同一条 command list 上依次 dispatch，链尾才读回一次 BGRA。
//! 这是消除"全尺寸每帧来回搬 500MB"的核心（阶段 2）。
//!
//! 当前支持：BGRA→ws、曝光、白平衡、饱和度、RGB曲线LUT、SoftLight LUT、ws→BGRA。
//! 链里其它 CPU 算子仍由调用方决定（本会话逐阶段推进，先服务最常用的曝光链）。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::{
    ID3D12Resource, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
};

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
/// 管线（编译好的 PSO）也一起可变：关编辑窗时跟设备一并放掉。
/// 编译一次约几十到上百毫秒，属「进编辑窗」的代价，不该在关窗后继续占着内存。
static DEV: OnceLock<Mutex<Option<Arc<DevRes>>>> = OnceLock::new();
fn dev_cell() -> &'static Mutex<Option<Arc<DevRes>>> {
    DEV.get_or_init(|| Mutex::new(None))
}
fn dev_res() -> Option<Arc<DevRes>> {
    let mut cell = dev_cell().lock().unwrap();
    if let Some(r) = cell.as_ref() {
        return Some(r.clone());
    }
    let built = match (|| -> Result<DevRes, String> {
        // 用全局共享 device（与 gpu_pipe 同底），使复杂算子能直接在 ws 的 VA 上接力。
        let shared = crate::dx12::shared().ok_or("no shared device")?;
        let dev = shared.dev.clone();
        let pl = dev.compile_pipelines(HLSL, "gpu_point.hlsl", &ENTRIES, 4)?;
        Ok(DevRes { dev, pl })
    })() {
        Ok(r) => Some(Arc::new(r)),
        Err(e) => { eprintln!("gpu_session init: {e}"); None }
    };
    *cell = built.clone();
    built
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

/// 显示链可以直接采样的显存结果。持有 `Resident` 的 Arc，保证显示队列正在读
/// 这块资源时，编辑链不会把整套缓冲释放掉。
#[derive(Clone)]
pub struct GpuImage {
    pub res: ID3D12Resource,
    pub w: u32,
    pub h: u32,
    pub ready: u64,
    keep: Arc<Resident>,
}

/// 按 (w,h) 缓存的常驻显存缓冲集合。
struct Resident {
    bgra_in: Buf,   // u1 DEFAULT 输入打包 BGRA
    ws: Buf,        // u0 工作 f32（w*h*3）
    bgra_out: Buf,  // u2 输出打包 BGRA
    /// bgra_out 当前是否处于 PIXEL_SHADER_RESOURCE（显示链采样）态。
    /// 编辑链下次写它之前必须先等显示读完，再转回 UAV。
    out_srv: Mutex<bool>,
    /// 已经上传过 GPU 权威基准。为 true 时 run_gpu 不再从 CPU 收 bgra。
    base_ready: AtomicBool,
    lut_r: Buf, lut_g: Buf, lut_b: Buf, // LUT 三表（也复用为 bgra_to_ws 的 u1 / ws_to_bgra 的 u2）
    lut_r_up: Buf, lut_g_up: Buf, lut_b_up: Buf, // UPLOAD 暂存：LUT 表上传（DEFAULT 堆不能 CPU Map，且三表须各自独立，共一块会在提交前串味）
    /// 旧 CPU 回读路径（`run`）用的读回缓冲。**懒建**：GPU 权威路径根本不走
    /// `run`，一进编辑就常驻一整幅读回堆（28MP = 112MB）纯属白占。
    staging: Mutex<Option<Buf>>,
    /// 当前 bgra_in 装的是哪份原图的数据身份：(bgra 数据指针, w, h)。
    /// 拖动参数时原图不变，据此跳过整张原图的 CPU→显存重传。
    bgra_key: Mutex<Option<(usize, u32, u32)>>,
    w: u32,
    h: u32,
    lock: Mutex<()>,
}
static RES: OnceLock<Mutex<HashMap<(u32, u32), Arc<Resident>>>> = OnceLock::new();

fn resident(dev: &Device, w: u32, h: u32) -> Result<Arc<Resident>, String> {
    let map = RES.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(r) = map.lock().unwrap().get(&(w, h)) { return Ok(r.clone()); }
    let npix = w as u64 * h as u64;
    // D3D12 按 texel 总量卡 2^27（134,217,727）。这套常驻布局同时绑三块大缓冲：
    //   ws(npix*3) + bgra_in(npix) + bgra_out(npix) = npix*5
    // **实测**：24MP(6000×4000, 120M) 通过；28MP(7000×4000, 140M) 与
    // 32MP(8000×4000, 160M) 都在第一个算子就 device removed。所以上限是
    // 2^27/5 ≈ 26.8MP，不是单块 2^27。bgra_in 存基准、bgra_out 存结果，
    // 合并会让参数在结果图上反复叠加，这两块省不掉。
    // 越界必须在这里挡住：真提交上去会把设备判死（0x887A0006），
    // 此后整条编辑链永久回退 CPU，比"干净地拒绝"糟得多。
    const MAX_TEXELS: u64 = (1 << 27) - 1;
    let need = npix * 5;
    if need > MAX_TEXELS {
        return Err(format!(
            "图像 {w}x{h}（{:.1} MP）超出 GPU 编辑上限：需 {need} 个 texel，上限 {MAX_TEXELS}（约 {:.1} MP）",
            npix as f64 / 1e6,
            MAX_TEXELS as f64 / 5.0 / 1e6
        ));
    }
    let r = Arc::new(Resident {
        bgra_in: dev.buffer(npix * 4)?,
        ws: dev.buffer(npix * 3 * 4)?,
        bgra_out: dev.buffer(npix * 4)?,
        out_srv: Mutex::new(false),
        base_ready: AtomicBool::new(false),
        lut_r: dev.buffer(65536 * 4)?,
        lut_g: dev.buffer(65536 * 4)?,
        lut_b: dev.buffer(65536 * 4)?,
        lut_r_up: dev.upload(65536 * 4)?,
        lut_g_up: dev.upload(65536 * 4)?,
        lut_b_up: dev.upload(65536 * 4)?,
        staging: Mutex::new(None), // 懒建：只有默认（非 GPU 权威）预览路径会用到
        bgra_key: Mutex::new(None),
        w, h, lock: Mutex::new(()),
    });
    // 编辑期会在两个尺寸之间来回切：拖动预览走封顶 4MP 的降采样底图，
    // 松手提交走全幅（见 editor::preview_target_wh / ensure_gpu_base）。
    // 只留一套的话，每次切换都要重新分配一整幅（32MP 约 1GB）并重传基准；
    // 保留最近两套正好覆盖这个来回，再多就是白白占显存。
    let mut map = map.lock().unwrap();
    map.insert((w, h), r.clone());
    while map.len() > 2 {
        let victim = map.keys().find(|k| **k != (w, h)).copied();
        match victim {
            Some(v) => {
                map.remove(&v);
            }
            None => break,
        }
    }
    Ok(r)
}

/// base 的 RGBA→BGRA 缓存：拖动时基准图 stable（同一块内存），只转一次。
/// 存 `Arc<Vec<u8>>`：命中返回同一 Arc（指针稳定，供 run() 判定原图是否未变），
/// 也省掉每次 96MB 的深拷贝。
static BASE_BGRA: OnceLock<Mutex<Option<(usize, u32, u32, Arc<Vec<u8>>)>>> = OnceLock::new();

/// GPU 权威模式的当前帧：显示链每帧从这里取 SRV，不再从 CPU 上传主图。
static CURRENT: OnceLock<Mutex<Option<GpuImage>>> = OnceLock::new();
static CURRENT_GEN: AtomicU64 = AtomicU64::new(0);
static GPU_WRITING: AtomicBool = AtomicBool::new(false);

/// 关编辑窗时放掉按 (w,h) 常驻的显存缓冲和 BGRA 缓存。一台 28MP 的图这一套
/// 就有上传/工作/读回各几百 MB，关窗后没人再用，留着就是内存下不来的主因之一。
/// 设备本身保留，下次编辑重建缓冲即可。
/// 放掉与「这张图」绑定的显存：当前图、按尺寸缓存的显存套、BGRA 基准缓存。
///
/// **不碰 device 与已编译管线**。它们与图无关；实测（2026-11-25，memprobe）
/// 连管线一起摘只省约 20MB 私有提交，代价是下次进编辑窗第一个算子要 1.8 秒
/// ——FXC 运行时重编 gpu_point.hlsl 的全部入口（之后 9ms）。
pub fn release() {
    CURRENT_GEN.fetch_add(1, Ordering::SeqCst);
    GPU_WRITING.store(false, Ordering::SeqCst);
    if let Some(c) = CURRENT.get() {
        *c.lock().unwrap() = None;
    }
    if let Some(m) = RES.get() {
        m.lock().unwrap().clear();
    }
    if let Some(c) = BASE_BGRA.get() {
        *c.lock().unwrap() = None;
    }
}

/// 连已编译管线一起放。设备销毁前必须调（PSO 会拖着 device 的引用）。
/// 只有「确定要彻底关掉整条编辑链」时才走这里，例如诊断或进程退出。
pub fn release_pipelines() {
    if let Some(c) = DEV.get() {
        *c.lock().unwrap() = None;
    }
    // **必须连 RES / CURRENT 一起清**：这两处持有的都是刚刚被放掉那台设备的
    // ID3D12Resource。只清 DEV 的话，设备重建后 `resident()` 会命中旧尺寸条目、
    // 把旧设备的缓冲塞进新设备的命令表，立刻再吃一次 device removed——
    // 现象就是「崩过一次之后怎么点都没反应，只能重启软件」（2026-11-25 实机）。
    if let Some(m) = RES.get() {
        m.lock().map(|mut g| g.clear()).ok();
    }
    if let Some(c) = CURRENT.get() {
        *c.lock().unwrap() = None;
    }
    CURRENT_GEN.fetch_add(1, Ordering::SeqCst);
    GPU_WRITING.store(false, Ordering::SeqCst);
}

/// 诊断用：常驻显存套数 + 估算字节数（按 npix*24：BGRA 输入 4 + ws 12 +
/// BGRA 输出 4 + 读回 4；上传暂存不再常驻，见 `run`）。
pub fn mem_stats() -> (usize, u64) {
    let Some(m) = RES.get() else { return (0, 0) };
    let m = m.lock().unwrap();
    let bytes = m.values().map(|r| (r.w as u64) * (r.h as u64) * 24).sum();
    (m.len(), bytes)
}

/// 诊断用：base_bgra 缓存当前持有多少字节。
pub fn base_bgra_bytes() -> usize {
    BASE_BGRA.get().and_then(|c| c.lock().unwrap().as_ref().map(|(_, _, _, px)| px.len())).unwrap_or(0)
}

/// 丢掉 base 的 BGRA 缓存。基准换掉（`set_img`）时调用：那份 BGRA 已经过期，
/// 留着就是白白常驻一整幅（50MP = 200MB）。拖动期间会重新生成一次，只在
/// 一次拖动的**第一帧**付这笔转换钱；`base_bgra` 本身已按行并行，代价很小。
pub fn drop_base_cache() {
    if let Some(c) = BASE_BGRA.get() {
        *c.lock().unwrap() = None;
    }
}

/// DXGI 设备丢失/挂死（0x887A0005 REMOVED / 0x887A0006 HUNG）。这两个一旦出现，
/// 整块设备就废了：之后每次调用都要先等一次 DXGI 超时（几百 ms 到数秒），
/// 用户侧表现就是「拖了十几项之后点什么都没反应」。
/// 记下来让编辑链整体回退 CPU——慢，但能用；不再反复撞墙。
static DEVICE_LOST: AtomicBool = AtomicBool::new(false);

fn die_if_lost(e: &str) {
    if e.contains("0x887A0005")
        || e.contains("0x887A0006")
        || e.contains("device removed")
        || e.contains("DEVICE_REMOVED")
    {
        DEVICE_LOST.store(true, Ordering::SeqCst);
    }
}

/// 设备是否已经废了。调用方据此回退 CPU 路径，不要再试。
pub fn device_lost() -> bool {
    DEVICE_LOST.load(Ordering::SeqCst)
}

/// 关窗时清掉，下次重开窗口允许重新试一次。
/// 注意：这里只清标志。设备与管线要不要真拆，由调用方在安全的时机决定
/// （见 editor.rs WM_DESTROY：只有在 device_lost 为真时才拆整条 GPU 栈）。
pub fn clear_device_lost() {
    DEVICE_LOST.store(false, Ordering::SeqCst);
}

/// 显示链每帧取当前显存结果。没有 GPU 权威帧时返回 None，调用方回退 UI 层。
pub fn current_image() -> Option<GpuImage> {
    CURRENT.get_or_init(|| Mutex::new(None)).lock().ok()?.clone()
}

/// 编辑链正在改同一块显存结果：这一小段时间显示链不能采它。
pub fn is_writing() -> bool {
    GPU_WRITING.load(Ordering::SeqCst)
}

fn set_current(img: GpuImage) {
    // 必须 get_or_init：CURRENT 若还没被任何读取方初始化，get() 返回 None，
    // 这里会**静默丢图**——current_image() 永远为 None。后果是 run_gpu 报
    // "no base uploaded"、set_base 的判重分支永不命中（每次重复上传白转一份整图），
    // 整条 GPU 链等于从未生效。2026-11-25 探针实测：修复前 re-upload 每次 +85MB。
    let c = CURRENT.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = c.lock() {
        *g = Some(img);
    }
}

fn current_generation() -> u64 {
    CURRENT_GEN.load(Ordering::SeqCst)
}

fn bump_current_generation() {
    CURRENT_GEN.fetch_add(1, Ordering::SeqCst);
}

fn rgba_to_bgra(rgba: &[u8], w: u32, h: u32) -> Result<Vec<u8>, String> {
    use rayon::prelude::*;
    let npix = w as usize * h as usize;
    if rgba.len() < npix * 4 { return Err("gpu base: bad rgba len".into()); }
    let mut bgra = Vec::with_capacity(npix * 4);
    unsafe { bgra.set_len(npix * 4) };
    let row = w as usize * 4;
    bgra.par_chunks_mut(row)
        .zip(rgba[..npix * 4].par_chunks(row))
        .for_each(|(dst, src)| {
            for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            }
        });
    Ok(bgra)
}

/// 把一份 RGBA 原图上传到显存，作为后续所有 GPU 编辑的权威基准。
/// 只在解码完成（和必要时重新载入）时调用一次；CPU 临时 BGRA 随函数结束释放。
pub fn set_base_from_rgba(rgba: &[u8], w: u32, h: u32) -> Result<GpuImage, String> {
    if w == 0 || h == 0 { return Err("gpu base: bad size".into()); }
    // 设备已废：立刻返回，别让每一次 refresh_dib 都去等一次 DXGI 超时。
    if device_lost() { return Err("gpu base: device lost".into()); }
    let res = dev_res().ok_or("gpu base: device init failed")?;
    let r = resident(&res.dev, w, h)?;
    // 同一份原图（像素指针 + 尺寸都没变）整趟跳过。`refresh_dib` 挂在加载/几何/撤销
    // 多处，每次都重转一整幅 BGRA、再开一块整幅 UPLOAD 堆，白抬双倍峰值。
    // 指针即身份：`g.img` 只整体换 Arc，从不就地改像素。
    let key = (rgba.as_ptr() as usize, w, h);
    let same = {
        let bk = r.bgra_key.lock().map_err(|_| "gpu base: key poisoned")?;
        *bk == Some(key)
    };
    if same && r.base_ready.load(Ordering::SeqCst) {
        if let Some(img) = current_image() {
            if img.w == w && img.h == h { return Ok(img); }
        }
    }
    let _g = r.lock.lock().map_err(|_| "gpu base: lock poisoned")?;
    let shared = dx12::shared().ok_or("gpu base: no shared device")?;
    shared.wait_cross(&res.dev.queue, shared.display_done())?;

    let npix = w as usize * h as usize;
    let row_bytes = w as usize * 4;
    // 分块上传：UPLOAD 堆和暂存都固定 4MB，峰值不随图像大小抬一整幅。
    // 以前一次开 npix*4 的 UPLOAD 堆、外加一份整幅临时 BGRA（28MP 各 112MB），
    // 这两块都计入进程工作集——正是「进编辑内存抬一大截、上传完也不降」的来源。
    const CHUNK: usize = 4 << 20;
    let rows_per = (CHUNK / row_bytes.max(1)).max(1);
    let stage_bytes = rows_per * row_bytes;
    let up = res.dev.upload(stage_bytes as u64)?;
    let mut stage = vec![0u8; stage_bytes];
    {
        use rayon::prelude::*;
        let mut y = 0usize;
        while y < h as usize {
            let rows = rows_per.min(h as usize - y);
            let n = rows * row_bytes;
            // RGBA→BGRA 也按块做，不落一整幅临时图。
            stage[..n]
                .par_chunks_mut(row_bytes)
                .zip(rgba[y * row_bytes..(y + rows) * row_bytes].par_chunks(row_bytes))
                .for_each(|(d, s)| {
                    for (dd, ss) in d.chunks_exact_mut(4).zip(s.chunks_exact(4)) {
                        dd[0] = ss[2];
                        dd[1] = ss[1];
                        dd[2] = ss[0];
                        dd[3] = 255;
                    }
                });
            res.dev.write_upload(&up, &stage[..n])?;
            // upload 堆（固定 4MB）跨块复用：必须等 GPU 读完这一块再写下一块。
            // 原来把所有 CopyBufferRegion 录进同一条 list、最后一次性 submit，
            // 执行时 up 早已被最后一块覆盖，所有块都读到同一份数据——主图「百叶窗
            // 式撕裂」的直接来源。改成每块单独提交 + fence 等待。
            let mut c = Cmd::new(&res.dev, &res.pl)?;
            c.copy_upload_at(&r.bgra_in, (y * row_bytes) as u64, &up, 0, n as u64);
            c.submit().map_err(|e| format!("base copy_upload: {e}"))?;
            y += rows;
        }
    }
    drop((up, stage));
    // 把原图搬进结果缓冲：**不用 CopyBufferRegion**——两段 DEFAULT 堆缓冲的直接拷贝
    // 在这条 COMPUTE 列表上会让 Close 报 E_INVALIDARG（2026-11-25 探针实测：
    // copy_upload 通过、copy_region 失败，GPU 权威链因此从未真正生效）。
    // 改走已经稳定跑通的 BGRA→ws→BGRA 两个转换 kernel，语义完全等价。
    let mut uni = [0u32; 36];
    uni[0] = npix as u32;
    {
        let mut c = Cmd::new(&res.dev, &res.pl)?;
        if *r.out_srv.lock().map_err(|_| "gpu base: out_srv poisoned")? {
            c.transition(&r.bgra_out.res, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        }
        c.dispatch(&res.pl, &Dispatch {
            pso: K_BGRA_TO_WS,
            uavs: &[r.ws.va, r.bgra_in.va, r.bgra_out.va, r.lut_b.va],
            uni: &uni,
            groups: (((npix as u32) + 255) / 256, 1, 1),
        })?;
        c.dispatch(&res.pl, &Dispatch {
            pso: K_WS_TO_BGRA,
            uavs: &[r.ws.va, r.bgra_in.va, r.bgra_out.va, r.lut_b.va],
            uni: &uni,
            groups: (((npix as u32) + 255) / 256, 1, 1),
        })?;
        c.transition(&r.bgra_out.res, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        c.submit().map_err(|e| format!("base to result: {e}"))?;
    }

    *r.out_srv.lock().map_err(|_| "gpu base: out_srv poisoned")? = true;
    r.base_ready.store(true, Ordering::SeqCst);
    // 记下 bgra_in 装的是这份原图：默认路径的 run() 据此跳过整图重传。
    *r.bgra_key.lock().map_err(|_| "gpu base: key poisoned")? = Some(key);
    let ready = shared.signal_cross(&res.dev.queue)?;
    let img = GpuImage { res: r.bgra_out.res.clone(), w, h, ready, keep: r.clone() };
    bump_current_generation();
    set_current(img.clone());
    Ok(img)
}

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
    if base.len() >= npix * 4 {
        // 按行并行就地写：50MP 一整幅逐像素 extend_from_slice 要上百毫秒，
        // 这里一次分配 + 每行一个任务，只在换基准时跑一次。
        use rayon::prelude::*;
        unsafe { px.set_len(npix * 4) };
        let row = (w as usize) * 4;
        px.par_chunks_mut(row)
            .zip(base[..npix * 4].par_chunks(row))
            .for_each(|(dst, src)| {
                for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = s[3];
                }
            });
    } else {
        for c in base.chunks_exact(4) {
            px.extend_from_slice(&[c[2], c[1], c[0], c[3]]);
        }
    }
    let px = Arc::new(px);
    *cache.lock().unwrap() = Some((key, w, h, px.clone()));
    px
}

/// 执行一组算子：bgra(打包 BGRA) → GPU 转换 → 算子链 → 读回打包 BGRA。
/// 全程一次上传、一次读回，中间不落地 CPU。
pub fn run(bgra: &[u8], w: u32, h: u32, ops: &[Op]) -> Result<Vec<u8>, String> {
    if device_lost() { return Err("session: device lost".into()); }
    let npix = w as usize * h as usize;
    if bgra.len() < npix * 4 { return Err("session: bad bgra len".into()); }
    let res = dev_res().ok_or("session: device init failed")?;
    let r = resident(&res.dev, w, h)?;
    let _g = r.lock.lock().map_err(|_| "session: lock poisoned")?;
    let dev = &res.dev;

    // 上传输入（打包 BGRA）到 UPLOAD 暂存，再拷到 DEFAULT。
    // 原图未变（拖动参数）时 bgra_in 已常驻显存，跳过这趟整图 CPU→GPU 重传。
    //
    // UPLOAD 暂存**不常驻**：UPLOAD/READBACK 堆吃的是系统内存（不是显存），
    // 常驻一整幅 50MP 就是 200MB 白挂——以前 `Resident.bgra_up` 就是这么占着的。
    // 这里改成"要传才建、传完就放"：上传单独一条 list 先 submit（反正后面整条链
    // 也要等 fence），暂存随作用域结束即刻还给系统。换基准才走这一趟，拖动不受影响。
    let key = (bgra.as_ptr() as usize, w, h);
    let need_up = {
        let bk = r.bgra_key.lock().map_err(|_| "session: bgra_key poisoned")?;
        *bk != Some(key)
    };
    if need_up {
        let bytes = (npix * 4) as u64;
        let up = dev.upload(bytes)?;
        dev.write_upload(&up, bgra)?;
        let mut c = Cmd::new(dev, &res.pl)?;
        c.copy_upload(&r.bgra_in, &up, bytes);
        c.submit()?;
        drop(up);
        *r.bgra_key.lock().map_err(|_| "session: bgra_key poisoned")? = Some(key);
    }

    let mut cmd = Cmd::new(dev, &res.pl)?;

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
    // 读回缓冲懒建：默认（非 GPU 权威）路径第一次预览才分配，之后同尺寸复用。
    let staging = {
        let mut s = r.staging.lock().map_err(|_| "session: staging poisoned")?;
        if s.is_none() {
            *s = Some(dev.readback((npix * 4) as u64)?);
        }
        s.as_ref().ok_or("session: staging null")?.clone()
    };
    cmd.copy_to_readback(&staging, &r.bgra_out, (npix * 4) as u64);
    cmd.submit()?;

    let mut out = vec![0u8; npix * 4];
    dx12::Device::read_map(&staging, npix * 4, |m| out.copy_from_slice(m))?;
    Ok(out)
}

/// GPU 权威编辑：从已常驻显存的基准出发跑算子链，结果仍留在显存，
/// 只交付一个可供显示链采样的 SRV；全程零整图 readback、零 CPU 工作图。
pub fn run_gpu(ops: &[Op]) -> Result<GpuImage, String> {
    if device_lost() { return Err("gpu run: device lost".into()); }
    let g0 = current_generation();
    let prev = current_image().ok_or("gpu run: no base uploaded")?;
    let r = prev.keep.clone();
    let (w, h) = (prev.w, prev.h);
    if !r.base_ready.load(Ordering::SeqCst) {
        return Err("gpu run: base not ready".into());
    }
    let npix = w as usize * h as usize;
    let res = dev_res().ok_or("gpu run: device init failed")?;
    GPU_WRITING.store(true, Ordering::SeqCst);
    let made = (|| -> Result<GpuImage, String> {
        let _g = r.lock.lock().map_err(|_| "session: lock poisoned")?;
        let dev = &res.dev;
        let shared = dx12::shared().ok_or("gpu run: no shared device")?;
        shared.wait_cross(&dev.queue, shared.display_done())?;

        let mut cmd = Cmd::new(dev, &res.pl)?;
        if *r.out_srv.lock().map_err(|_| "session: out_srv poisoned")? {
            cmd.transition(&r.bgra_out.res, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        }

        // BGRA → ws（u0=ws, u1=bgra_in）
        let mut uni = [0u32; 36];
        uni[0] = npix as u32;
        cmd.dispatch(&res.pl, &Dispatch {
            pso: K_BGRA_TO_WS, uavs: &[r.ws.va, r.bgra_in.va, r.bgra_out.va, r.lut_b.va],
            uni: &uni, groups: (((npix as u32) + 255) / 256, 1, 1),
        })?;

        // 整条链只用一条命令列表：复杂算子（gpu_pipe 的多 pass）与逐像素算子
        // （gpu_point）交替录进同一个 cmd，末尾只 submit 一次、只等一次 fence。
        // 以前每个复杂算子都要 submit + 重建 Chain + 重建 Cmd，拖动一帧十几次同步
        // 等待，CPU 全耗在建分配器和等 GPU 上，GPU 每次只跑一小段就空转。
        let mut chain = crate::gpu_pipe::Chain::new()?;
        chain.attach_external("ws", r.ws.va);
        for op in ops {
            match op {
                Op::ToneEqualizer { bands, regularization, pivot } => {
                    crate::gpu_pipe::record_tone_eq(&mut chain, w as usize, h as usize, bands, *regularization, *pivot)?;
                    chain.flush_into(&mut cmd)?;
                    continue;
                }
                Op::Sharpen { sigma, amount } => {
                    crate::gpu_pipe::record_usm(&mut chain, w as usize, h as usize, *sigma, *amount)?;
                    chain.flush_into(&mut cmd)?;
                    continue;
                }
                Op::PcvVignette { strength, roundness, feather, cx, cy } => {
                    crate::gpu_pipe::record_pcv(&mut chain, w as usize, h as usize, *strength, *roundness, *feather, *cx, *cy)?;
                    chain.flush_into(&mut cmd)?;
                    continue;
                }
                Op::ToneCurve { curve } => {
                    crate::gpu_pipe::record_tone_curve(&mut chain, w as usize, h as usize, curve)?;
                    chain.flush_into(&mut cmd)?;
                    continue;
                }
                Op::LogEncoding { gain, black_ev, white_ev, target_gray, satcontrol, hlcompr } => {
                    crate::gpu_pipe::record_log_encoding(&mut chain, w as usize, h as usize, *gain, *black_ev, *white_ev, *target_gray, *satcontrol, *hlcompr)?;
                    chain.flush_into(&mut cmd)?;
                    continue;
                }
                Op::Drc { threshold, amount, satcontrol } => {
                    crate::gpu_pipe::record_drc(&mut chain, w as usize, h as usize, *threshold, *amount, *satcontrol)?;
                    chain.flush_into(&mut cmd)?;
                    continue;
                }
                Op::ColorCorrection { params } => {
                    crate::gpu_pipe::record_color_correction(&mut chain, w as usize, h as usize, params)?;
                    chain.flush_into(&mut cmd)?;
                    continue;
                }
                Op::LuminanceCurve { l, a, b, chroma } => {
                    crate::gpu_pipe::record_luminance_curve(&mut chain, w as usize, h as usize, &l[..], &a[..], &b[..], *chroma)?;
                    chain.flush_into(&mut cmd)?;
                    continue;
                }
                Op::LogEncodingAuto { autogain, gain_in, target_gray, satcontrol, hlcompr } => {
                    crate::gpu_pipe::record_log_encoding_auto(&mut chain, w as usize, h as usize,
                        *autogain, *gain_in, *target_gray, *satcontrol, *hlcompr)?;
                    chain.flush_into(&mut cmd)?;
                    continue;
                }
                Op::LogEncodingReg1 { gain, black_ev, white_ev, target_gray, satcontrol, hlcompr, regularization } => {
                    crate::gpu_pipe::record_log_encoding_reg1(&mut chain, w as usize, h as usize,
                        *gain, *black_ev, *white_ev, *target_gray, *satcontrol, *hlcompr, *regularization)?;
                    chain.flush_into(&mut cmd)?;
                    continue;
                }
                Op::TextureBoost { strength, detail, iterations } => {
                    crate::gpu_pipe::record_texture_boost(&mut chain, w as usize, h as usize, *strength, *detail, *iterations)?;
                    chain.flush_into(&mut cmd)?;
                    continue;
                }
                Op::Impulse { thresh } => {
                    crate::gpu_pipe::record_impulse(&mut chain, w as usize, h as usize, *thresh)?;
                    chain.flush_into(&mut cmd)?;
                    continue;
                }
                Op::Defringe { radius, thresh, hue } => {
                    crate::gpu_pipe::record_defringe(&mut chain, w as usize, h as usize, *radius, *thresh, hue)?;
                    chain.flush_into(&mut cmd)?;
                    continue;
                }
                Op::Dehaze { ambient, omega, luminance } => {
                    crate::gpu_pipe::record_dehaze(&mut chain, w as usize, h as usize, *ambient, *omega, *luminance)?;
                    chain.flush_into(&mut cmd)?;
                    continue;
                }
                Op::HslEqualizer { hue, sat, lit, smoothing } => {
                    crate::gpu_pipe::record_hsl_equalizer(&mut chain, w as usize, h as usize, hue, sat, lit, *smoothing)?;
                    chain.flush_into(&mut cmd)?;
                    continue;
                }
                Op::Denoise { luminance, chrominance, detail } => {
                    crate::gpu_pipe::record_denoise(&mut chain, w as usize, h as usize, *luminance, *chrominance, *detail)?;
                    chain.flush_into(&mut cmd)?;
                    continue;
                }
                _ => {}
            }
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
                | Op::ColorCorrection { .. } | Op::Defringe { .. } | Op::Dehaze { .. } | Op::HslEqualizer { .. } | Op::Denoise { .. } => unreachable!(),
                Op::Sharpen { .. } | Op::PcvVignette { .. } => unreachable!(),
            }
        }

        uni[0] = npix as u32;
        cmd.dispatch(&res.pl, &Dispatch {
            pso: K_WS_TO_BGRA, uavs: &[r.ws.va, r.bgra_in.va, r.bgra_out.va, r.lut_b.va],
            uni: &uni, groups: (((npix as u32) + 255) / 256, 1, 1),
        })?;
        cmd.transition(&r.bgra_out.res, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        cmd.submit()?;
        *r.out_srv.lock().map_err(|_| "session: out_srv poisoned")? = true;
        let ready = shared.signal_cross(&dev.queue)?;
        Ok(GpuImage { res: r.bgra_out.res.clone(), w, h, ready, keep: r.clone() })
    })();
    GPU_WRITING.store(false, Ordering::SeqCst);
    let img = match made {
        Ok(v) => v,
        Err(e) => {
            die_if_lost(&e);
            return Err(e);
        }
    };
    if g0 == current_generation() {
        set_current(img.clone());
    }
    Ok(img)
}

/// 保存链唯一一次读回：把当前显存结果搬回 CPU 交给编码器，随后 CPU 副本随保存结束释放。
/// 编辑/显示途中永不调用。
pub fn readback_current() -> Result<(u32, u32, Vec<u8>), String> {
    let img = current_image().ok_or("gpu readback: no current image")?;
    let r = img.keep.clone();
    let (w, h) = (img.w, img.h);
    let npix = w as usize * h as usize;
    let res = dev_res().ok_or("gpu readback: device init failed")?;
    GPU_WRITING.store(true, Ordering::SeqCst);
    let made = (|| -> Result<Vec<u8>, String> {
        let _g = r.lock.lock().map_err(|_| "readback: lock poisoned")?;
        let shared = dx12::shared().ok_or("readback: no shared device")?;
        shared.wait_cross(&res.dev.queue, shared.display_done())?;
        let rb = res.dev.readback((npix * 4) as u64)?;
        let mut cmd = Cmd::new(&res.dev, &res.pl)?;
        cmd.copy_srv_to_readback(&rb, &r.bgra_out, (npix * 4) as u64);
        cmd.submit()?;
        let mut out = vec![0u8; npix * 4];
        Device::read_map(&rb, npix * 4, |m| out.copy_from_slice(m))?;
        Ok(out)
    })();
    GPU_WRITING.store(false, Ordering::SeqCst);
    match made {
        Ok(v) => Ok((w, h, v)),
        Err(e) => {
            die_if_lost(&e);
            Err(e)
        }
    }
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
