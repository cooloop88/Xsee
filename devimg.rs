//! devimg.rs —— 显存驻留的整幅图像。
//!
//! 编辑窗的主图**只在显存里**：一个 D3D12 DEFAULT 堆上的打包 BGRA buffer，
//! CPU 侧不留整幅副本。像素级参数链走 `gpu_session`，几何（裁剪/旋转/翻转）
//! 与缩放（贴屏、预览）走本模块的 `gpu_geom.hlsl`。
//!
//! CPU 只在三处碰像素，且都是**按块**：
//!   - 打开：解码器给出的整幅 RGBA 分块转 BGRA 上传，上传完就丢；
//!   - 贴屏：源矩形缩到视口大小（≤ 屏分辨率）读回一块；
//!   - 保存：分块读回交给编码器（保存是显式动作，那一刻的整幅是编码器要的）。
//!
//! 纪律：不要在这里加任何「整幅 CPU 缓存」。`read_all_bgra` 只给保存用。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use image::RgbaImage;

use crate::dx12::{self, Buf, Cmd, Device, Dispatch, Pipelines};

const HLSL: &str = include_str!("gpu_geom.hlsl");
const K_GEOM: usize = 0;
const K_SCALE: usize = 1;
const ENTRIES: [&str; 2] = ["geom_main", "scale_main"];

/// 上传/读回的中转块上限。32MB 只在一次操作内存活，操作完即还——
/// 这块**不能**改成常驻：它吃的是系统内存，一整幅 50MP 就是 200MB。
const CHUNK: usize = 32 * 1024 * 1024;

struct Gpu {
    dev: Arc<Device>,
    pl: Pipelines, // 2 UAV: u0 = 目标, u1 = 源
}

static GPU: OnceLock<Option<Arc<Gpu>>> = OnceLock::new();

fn gpu() -> Option<Arc<Gpu>> {
    GPU.get_or_init(|| {
        match (|| -> Result<Gpu, String> {
            let shared = dx12::shared().ok_or("no shared device")?;
            let dev = shared.dev.clone();
            let pl = dev.compile_pipelines(HLSL, "gpu_geom.hlsl", &ENTRIES, 2)?;
            Ok(Gpu { dev, pl })
        })() {
            Ok(g) => Some(Arc::new(g)),
            Err(e) => {
                eprintln!("gpu_geom init: {e}");
                None
            }
        }
    })
    .clone()
}

/// 显存里的一张整幅图。`Arc` 共享：基准/工作图/预览常常是同一张（零拷贝）。
pub struct DevImg {
    pub w: u32,
    pub h: u32,
    /// 全局唯一内容编号。贴屏缓存拿它当 key——不能用 Arc 指针，
    /// 旧图释放后新图可能落在同一地址，会误命中一张早就换掉的画面。
    pub id: u64,
    buf: Buf,
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static LIVE_BYTES: AtomicU64 = AtomicU64::new(0);
static LIVE_COUNT: AtomicU64 = AtomicU64::new(0);

impl Drop for DevImg {
    fn drop(&mut self) {
        LIVE_BYTES.fetch_sub(self.buf.size, Ordering::SeqCst);
        LIVE_COUNT.fetch_sub(1, Ordering::SeqCst);
    }
}

/// 当前驻留显存的整幅图总字节 / 张数（诊断用）。
pub fn live_stats() -> (usize, u64) {
    (
        LIVE_COUNT.load(Ordering::SeqCst) as usize,
        LIVE_BYTES.load(Ordering::SeqCst),
    )
}

impl DevImg {
    /// 分配一块空白显存图。内容未定义，读之前必须写满。
    pub fn alloc(w: u32, h: u32) -> Result<Arc<DevImg>, String> {
        if w == 0 || h == 0 {
            return Err("devimg: 尺寸为零".into());
        }
        let g = gpu().ok_or("gpu_geom: device init failed")?;
        let bytes = (w as u64) * (h as u64) * 4;
        let buf = g.dev.buffer(bytes)?;
        LIVE_BYTES.fetch_add(bytes, Ordering::SeqCst);
        LIVE_COUNT.fetch_add(1, Ordering::SeqCst);
        Ok(Arc::new(DevImg {
            w,
            h,
            id: NEXT_ID.fetch_add(1, Ordering::SeqCst),
            buf,
        }))
    }

    /// 显存地址（给 gpu_session 把它当输入用，省一次整幅拷贝）。
    pub fn va(&self) -> u64 {
        self.buf.va
    }

    pub fn bytes(&self) -> u64 {
        self.buf.size
    }

    /// 从解码器的 RGBA 整幅图上传（RGBA→BGRA 在 CPU 分块做，块 32MB）。
    /// 返回后调用方应当立刻 drop 那张 RGBA——显存已经是唯一副本。
    pub fn from_rgba(img: &RgbaImage) -> Result<Arc<DevImg>, String> {
        let (w, h) = (img.width(), img.height());
        let raw = img.as_raw();
        Self::upload_rows(w, h, |y0, n, out| {
            let row = (w as usize) * 4;
            let st = (y0 as usize) * row;
            let len = (n as usize) * row;
            if st + len > raw.len() {
                return;
            }
            out.copy_from_slice(&raw[st..st + len]);
            // RGBA → BGRA：只换每像素头尾两个字节，按 4 字节一组换。
            for p in out.chunks_exact_mut(4) {
                p.swap(0, 2);
            }
        })
    }

    /// 从打包 BGRA 上传（加载线的快速帧、外部已转换的数据）。
    pub fn from_bgra(w: u32, h: u32, raw: &[u8]) -> Result<Arc<DevImg>, String> {
        Self::upload_rows(w, h, |y0, n, out| {
            let row = (w as usize) * 4;
            let st = (y0 as usize) * row;
            let len = (n as usize) * row;
            if st + len <= raw.len() {
                out.copy_from_slice(&raw[st..st + len]);
            }
        })
    }

    /// 分块上传的公共骨架：`fill(y0, rows, out)` 往 `out` 里按行填 BGRA。
    fn upload_rows<F>(w: u32, h: u32, mut fill: F) -> Result<Arc<DevImg>, String>
    where
        F: FnMut(u32, u32, &mut [u8]),
    {
        let d = Self::alloc(w, h)?;
        let g = gpu().ok_or("gpu_geom: device init failed")?;
        let _busy = dx12::BusyGuard::enter();
        let row = (w as usize) * 4;
        let rows_per = (CHUNK / row.max(1)).max(1).min(h as usize) as u32;
        let chunk = rows_per as usize * row;
        let up = g.dev.upload(chunk as u64)?;
        let mut buf = vec![0u8; chunk];
        let mut y = 0u32;
        while y < h {
            let n = rows_per.min(h - y);
            let bytes = (n as usize) * row;
            fill(y, n, &mut buf[..bytes]);
            g.dev.write_upload(&up, &buf[..bytes])?;
            let mut cmd = Cmd::new(&g.dev, &g.pl)?;
            cmd.copy_upload_at(&d.buf, (y as u64) * (row as u64), &up, 0, bytes as u64);
            cmd.submit()?;
            y += n;
        }
        Ok(d)
    }

    /// 读回任意矩形（打包 BGRA）。分块走 readback，峰值只有一块。
    pub fn read_box_bgra(&self, x: u32, y: u32, w: u32, h: u32) -> Result<Vec<u8>, String> {
        let x = x.min(self.w.saturating_sub(1));
        let y = y.min(self.h.saturating_sub(1));
        let w = w.max(1).min(self.w - x);
        let h = h.max(1).min(self.h - y);
        let row = (w as usize) * 4;
        let rows_per = (CHUNK / row.max(1)).max(1).min(h as usize) as u32;
        let g = gpu().ok_or("gpu_geom: device init failed")?;
        let _busy = dx12::BusyGuard::enter();
        let rb = g.dev.readback((rows_per as usize * row) as u64)?;
        let mut out = vec![0u8; row * (h as usize)];
        let full_row = x == 0 && w == self.w;
        let mut cy = 0u32;
        while cy < h {
            let n = rows_per.min(h - cy);
            let mut cmd = Cmd::new(&g.dev, &g.pl)?;
            if full_row {
                let off = ((y + cy) as u64) * (self.w as u64) * 4;
                cmd.copy_to_readback_at(&rb, 0, &self.buf, off, (n as u64) * (row as u64));
            } else {
                for r in 0..n {
                    let src_off = (((y + cy + r) as u64) * (self.w as u64) + x as u64) * 4;
                    let dst_off = (r as u64) * (row as u64);
                    cmd.copy_to_readback_at(&rb, dst_off, &self.buf, src_off, row as u64);
                }
            }
            cmd.submit()?;
            let d0 = (cy as usize) * row;
            let len = (n as usize) * row;
            Device::read_map_at(&rb, 0, len, |m| {
                out[d0..d0 + len].copy_from_slice(m);
            })?;
            cy += n;
        }
        Ok(out)
    }

    /// 整幅读回为 BGRA。**只给保存用**——别拿它当"图在内存里的副本"。
    pub fn read_all_bgra(&self) -> Result<Vec<u8>, String> {
        self.read_box_bgra(0, 0, self.w, self.h)
    }

    /// 整幅读回并转成 RGBA（保存/编码器入口）。
    pub fn to_rgba(&self) -> Result<RgbaImage, String> {
        let mut px = self.read_all_bgra()?;
        use rayon::prelude::*;
        let row = (self.w as usize) * 4;
        px.par_chunks_mut(row).for_each(|r| {
            for p in r.chunks_exact_mut(4) {
                p.swap(0, 2);
            }
        });
        RgbaImage::from_raw(self.w, self.h, px).ok_or_else(|| "devimg: from_raw 失败".into())
    }

    /// 显存内整幅复制。
    pub fn duplicate(&self) -> Result<Arc<DevImg>, String> {
        let d = Self::alloc(self.w, self.h)?;
        let g = gpu().ok_or("gpu_geom: device init failed")?;
        let _busy = dx12::BusyGuard::enter();
        let mut cmd = Cmd::new(&g.dev, &g.pl)?;
        cmd.copy_region(&d.buf, 0, &self.buf, 0, self.buf.size);
        cmd.submit()?;
        Ok(d)
    }

    /// 裁剪（与 `edit::crop` 同语义：先钳到图内，宽高至少 1）。
    pub fn crop(&self, x: u32, y: u32, w: u32, h: u32) -> Result<Arc<DevImg>, String> {
        let x = x.min(self.w.saturating_sub(1));
        let y = y.min(self.h.saturating_sub(1));
        let w = w.max(1).min(self.w - x);
        let h = h.max(1).min(self.h - y);
        if x == 0 && y == 0 && w == self.w && h == self.h {
            return self.duplicate();
        }
        let d = Self::alloc(w, h)?;
        geom_into(&d, self, x, y, w, h, 0)?;
        Ok(d)
    }

    /// 旋转 90° × times（顺时针，与 `edit::rotate90` 同向）。
    pub fn rotate90(&self, times: u8) -> Result<Arc<DevImg>, String> {
        let t = times % 4;
        if t == 0 {
            return self.duplicate();
        }
        let mut cur = {
            let d = Self::alloc(self.h, self.w)?;
            geom_into(&d, self, 0, 0, self.w, self.h, if t == 1 { 1 } else { 2 })?;
            d
        };
        if t == 2 {
            // 180°：再来一次同向 90°（省一个 kernel 分支）。
            let d = Self::alloc(cur.w, cur.h)?;
            geom_into(&d, &cur, 0, 0, cur.w, cur.h, 1)?;
            cur = d;
        }
        Ok(cur)
    }

    pub fn flip(&self, horizontal: bool) -> Result<Arc<DevImg>, String> {
        let d = Self::alloc(self.w, self.h)?;
        geom_into(
            &d,
            self,
            0,
            0,
            self.w,
            self.h,
            if horizontal { 3 } else { 4 },
        )?;
        Ok(d)
    }

    /// 把源矩形缩放到 (dw,dh) 并读回 CPU。**贴屏的唯一入口**：
    /// 目标是视口大小（≤ 屏分辨率），与图像分辨率无关。
    pub fn scale_read(
        &self,
        sx: u32,
        sy: u32,
        sw: u32,
        sh: u32,
        dw: u32,
        dh: u32,
    ) -> Result<Vec<u8>, String> {
        let d = Self::alloc(dw, dh)?;
        scale_into(&d, self, sx, sy, sw, sh)?;
        d.read_all_bgra()
    }

    /// 亮度直方图（Rec.709，每 `step` 块取一个样本）。分条读回，不整幅进内存。
    /// 右栏曲线卡用它画背景。`step` 是「每多少个像素取 1 个」的粗化系数。
    pub fn luma_hist(&self, step: usize) -> Result<[u32; 256], String> {
        let mut bins = [0u32; 256];
        let band = 256u32;
        let step = step.max(1);
        let mut y = 0u32;
        while y < self.h {
            let n = band.min(self.h - y);
            let px = self.read_box_bgra(0, y, self.w, n)?;
            for c in px.chunks(4 * step) {
                let p = &c[..4];
                let l = (0.2126 * p[2] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[0] as f64)
                    as usize;
                bins[l.min(255)] += 1;
            }
            y += n;
        }
        Ok(bins)
    }
}

fn geom_into(
    d: &DevImg,
    s: &DevImg,
    ox: u32,
    oy: u32,
    sw: u32,
    sh: u32,
    mode: u32,
) -> Result<(), String> {
    let g = gpu().ok_or("gpu_geom: device init failed")?;
    let _busy = dx12::BusyGuard::enter();
    let npix = d.w * d.h;
    let mut uni = [0u32; 36];
    uni[0] = npix;
    uni[1] = d.w;
    uni[2] = d.h;
    uni[3] = sw.max(1);
    uni[4] = sh.max(1);
    uni[5] = ox;
    uni[6] = oy;
    uni[7] = s.w;
    uni[8] = mode;
    let mut cmd = Cmd::new(&g.dev, &g.pl)?;
    cmd.dispatch(
        &g.pl,
        &Dispatch {
            pso: K_GEOM,
            uavs: &[d.buf.va, s.buf.va],
            uni: &uni,
            groups: ((npix + 255) / 256, 1, 1),
        },
    )?;
    cmd.submit()?;
    Ok(())
}

fn scale_into(
    d: &DevImg,
    s: &DevImg,
    ox: u32,
    oy: u32,
    sw: u32,
    sh: u32,
) -> Result<(), String> {
    let g = gpu().ok_or("gpu_geom: device init failed")?;
    let npix = d.w * d.h;
    let mut uni = [0u32; 36];
    uni[0] = npix;
    uni[1] = d.w;
    uni[2] = d.h;
    uni[3] = sw.max(1);
    uni[4] = sh.max(1);
    uni[5] = ox;
    uni[6] = oy;
    uni[7] = s.w;
    uni[8] = 0;
    let mut cmd = Cmd::new(&g.dev, &g.pl)?;
    cmd.dispatch(
        &g.pl,
        &Dispatch {
            pso: K_SCALE,
            uavs: &[d.buf.va, s.buf.va],
            uni: &uni,
            groups: ((npix + 255) / 256, 1, 1),
        },
    )?;
    cmd.submit()?;
    Ok(())
}
