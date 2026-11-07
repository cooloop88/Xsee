#![windows_subsystem = "console"]

// 分块加载的前提验证：WIC 只解一块区域，是不是就不用先把整张摊进内存。
// usage: reg <图片> <size|full|box|clip|check|dump> [宽 高]
//   full  整张原尺寸解出来（今天的对照）
//   box   整张缩到指定盒子（现在 1:1 封顶那一档）
//   clip  经 IWICBitmapClipper 裁一块出来，1:1 不解小
//   check 整张与裁块都解一遍，比对字节，证明裁的位置没偏
use std::error::Error;
use std::time::{Duration, Instant};

use windows::core::HSTRING;
use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};

unsafe fn mkconv(
    factory: &IWICImagingFactory,
    src: &IWICBitmapSource,
) -> Result<IWICFormatConverter, Box<dyn Error>> {
    let conv = factory.CreateFormatConverter()?;
    conv.Initialize(
        src,
        &GUID_WICPixelFormat32bppBGRA,
        WICBitmapDitherTypeNone,
        None::<&IWICPalette>,
        0.0,
        WICBitmapPaletteTypeCustom,
    )?;
    Ok(conv)
}

unsafe fn conv(
    factory: &IWICImagingFactory,
    src: &IWICBitmapSource,
    w: u32,
    h: u32,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let conv = mkconv(factory, src)?;
    let stride = w * 4;
    let mut buf = vec![0u8; stride as usize * h as usize];
    // 必须从转换器身上取像素：源自己多半是 24bpp，按 32bpp 的步长读会读出空洞
    let s: &IWICBitmapSource = &conv;
    s.CopyPixels(std::ptr::null(), stride, &mut buf)?;
    Ok(buf)
}

unsafe fn clip(
    factory: &IWICImagingFactory,
    frame: &IWICBitmapFrameDecode,
    rc: &WICRect,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let cp = factory.CreateBitmapClipper()?;
    cp.Initialize(frame, rc)?;
    conv(factory, &cp, rc.Width as u32, rc.Height as u32)
}

/// 从整张的 BGRA 缓冲里按行抠出同一块，拿来对拍裁块的结果。
fn slice_of(full: &[u8], nw: u32, rc: &WICRect) -> Vec<u8> {
    let stride = nw as usize * 4;
    let w = rc.Width as usize * 4;
    let mut out = Vec::with_capacity(w * rc.Height as usize);
    for y in 0..rc.Height as usize {
        let from = (rc.Y as usize + y) * stride + rc.X as usize * 4;
        out.extend_from_slice(&full[from..from + w]);
    }
    out
}

unsafe fn probe(path: &str, mode: &str, w: u32, h: u32) -> Result<(), Box<dyn Error>> {
    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    let factory: IWICImagingFactory =
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
    let dec = factory.CreateDecoderFromFilename(
        &HSTRING::from(path),
        None,
        GENERIC_READ,
        WICDecodeMetadataCacheOnDemand,
    )?;
    let frame = dec.GetFrame(0)?;
    let (mut nw, mut nh) = (0u32, 0u32);
    frame.GetSize(&mut nw, &mut nh)?;
    println!(
        "native {nw}x{nh}  {:.1} MP",
        nw as f64 * nh as f64 / 1e6
    );
    if mode == "size" {
        return Ok(());
    }
    // 区域默认取画面正中一块：够铺满 2560x1440 的屏再留一点余量
    let (rw, rh) = if w > 0 && h > 0 { (w, h) } else { (3072, 1728) };
    let rect = WICRect {
        X: (nw.saturating_sub(rw) / 2) as i32,
        Y: (nh.saturating_sub(rh) / 2) as i32,
        Width: rw.min(nw) as i32,
        Height: rh.min(nh) as i32,
    };
    let t = Instant::now();
    match mode {
        "full" => {
            let buf = conv(&factory, &frame, nw, nh)?;
            say("整张原尺寸", &format!("{nw}x{nh}"), buf.len(), t);
        }
        "box" => {
            let (bw, bh) = if w > 0 && h > 0 { (w, h) } else { (11314, 5657) };
            let sc = factory.CreateBitmapScaler()?;
            sc.Initialize(&frame, bw, bh, WICBitmapInterpolationModeFant)?;
            let buf = conv(&factory, &sc, bw, bh)?;
            say("整张缩到盒子", &format!("{bw}x{bh}"), buf.len(), t);
        }
        "clip" => {
            let buf = clip(&factory, &frame, &rect)?;
            say(
                "Clipper 裁区域",
                &format!("{}x{}", rect.Width, rect.Height),
                buf.len(),
                t,
            );
        }
        "check" => {
            let full = conv(&factory, &frame, nw, nh)?;
            let tf = t.elapsed();
            let a = clip(&factory, &frame, &rect)?;
            let ta = t.elapsed();
            let want = slice_of(&full, nw, &rect);
            println!(
                "整张 {:.0} ms / {} MB",
                tf.as_secs_f64() * 1000.0,
                full.len() / 1048576
            );
            println!(
                "Clipper {} ms  最大差 {}  平均差 {:.3}  一致: {}",
                (ta - tf).as_secs_f64() * 1000.0,
                max_diff(&a, &want),
                avg_diff(&a, &want),
                a == want
            );
            // 位置错还是数值差：把裁块去撞整张里各个偏移，撞得最准的那个就是它真实落点
            let (dx, dy) = best_offset(&full, nw, &a, &rect);
            println!(
                "裁块在整张里的实际落点偏移 dx={dx} dy={dy}（应为 0 0）"
            );
        }
        "dump" => {
            let full = conv(&factory, &frame, nw, nh)?;
            let a = clip(&factory, &frame, &rect)?;
            let want = slice_of(&full, nw, &rect);
            let dir = std::env::temp_dir();
            for (name, buf, w, h) in [
                ("reg_crop.png", &a, rect.Width as u32, rect.Height as u32),
                (
                    "reg_slice.png",
                    &want,
                    rect.Width as u32,
                    rect.Height as u32,
                ),
            ] {
                let mut rgb = Vec::with_capacity((w * h * 3) as usize);
                for p in buf.chunks_exact(4) {
                    rgb.extend_from_slice(&[p[2], p[1], p[0]]);
                }
                let img = image::ImageBuffer::<image::Rgb<u8>, Vec<u8>>::from_raw(w, h, rgb)
                    .ok_or("from_raw")?;
                let out = dir.join(name).display().to_string();
                image::DynamicImage::ImageRgb8(img).save(&out)?;
                println!("{out}");
            }
        }
        _ => eprintln!("不认识的模式 {mode}"),
    }
    // 留个尾巴给外面的内存采样进程读数
    std::thread::sleep(Duration::from_millis(1500));
    Ok(())
}

fn max_diff(a: &[u8], b: &[u8]) -> u32 {
    a.iter()
        .zip(b.iter())
        .map(|(x, y)| (*x as i32 - *y as i32).unsigned_abs())
        .max()
        .unwrap_or(0)
}

/// 每 37 字节抽一个，够判位置了，不必逐字节扫 20 MB。
fn avg_diff(a: &[u8], b: &[u8]) -> f64 {
    let mut s = 0u64;
    let mut n = 0u64;
    for i in (0..a.len().min(b.len())).step_by(37) {
        s += (a[i] as i32 - b[i] as i32).unsigned_abs() as u64;
        n += 1;
    }
    if n == 0 {
        0.0
    } else {
        s as f64 / n as f64
    }
}

fn err_at(full: &[u8], nw: u32, x: i32, y: i32, rc: &WICRect, a: &[u8]) -> f64 {
    let r = WICRect {
        X: x,
        Y: y,
        Width: rc.Width,
        Height: rc.Height,
    };
    let stride = nw as usize * 4;
    let w = r.Width as usize * 4;
    if r.X < 0 || r.Y < 0 || (r.X + r.Width) as usize * 4 > stride {
        return f64::MAX;
    }
    let mut s = 0u64;
    let mut n = 0u64;
    for row in (0..r.Height as usize).step_by(16) {
        let from = (r.Y as usize + row) * stride + r.X as usize * 4;
        if from + w > full.len() {
            return f64::MAX;
        }
        let base = row * w;
        for k in (0..w).step_by(149) {
            s += (full[from + k] as i32 - a[base + k] as i32).unsigned_abs() as u64;
            n += 1;
        }
    }
    if n == 0 {
        f64::MAX
    } else {
        s as f64 / n as f64
    }
}

/// 把裁块拿去整张上各处撞，撞得最准的那个偏移就是它真实落点。
fn best_offset(full: &[u8], nw: u32, a: &[u8], rc: &WICRect) -> (i32, i32) {
    let mut best = (rc.X, rc.Y, f64::MAX);
    for dy in ((rc.Y - 40).max(0)..rc.Y + 40).step_by(4) {
        for dx in ((rc.X - 40).max(0)..rc.X + 40).step_by(4) {
            let e = err_at(full, nw, dx, dy, rc, a);
            if e < best.2 {
                best = (dx, dy, e);
            }
        }
    }
    (best.0 - rc.X, best.1 - rc.Y)
}

fn say(tag: &str, got: &str, len: usize, t: Instant) {
    println!(
        "{tag} -> {got}  {:.1} MB  {:.0} ms",
        len as f64 / 1048576.0,
        t.elapsed().as_secs_f64() * 1000.0
    );
}

fn main() -> Result<(), Box<dyn Error>> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 {
        eprintln!("用法：reg <图片> <size|full|box|clip|check|dump> [宽 高]");
        return Ok(());
    }
    let w: u32 = a.get(3).and_then(|v| v.parse().ok()).unwrap_or(0);
    let h: u32 = a.get(4).and_then(|v| v.parse().ok()).unwrap_or(0);
    unsafe { probe(&a[1], &a[2], w, h) }
}
