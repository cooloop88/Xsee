use std::cell::RefCell;

use windows::core::{HSTRING, Interface, Result};
use windows::Win32::Graphics::Gdi::{GetDC, ReleaseDC};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::UI::ColorSystem::GetICMProfileW;

use crate::Rgba;

/// 色彩管理这条要不要走。`XSEE_ICC=0` 整条关掉，留给对比测量。
fn icc_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("XSEE_ICC").map(|v| v != "0").unwrap_or(true))
}

// 显示器那一头的上下文。WIC 对象不跨线程共用，所以每个解码线程各留一份：
// 一条线程问一次 GDI、解析一次 profile，而不是每张图都问一遍。
// 第二个值 = 屏就是 sRGB（或问不到）。
thread_local! {
    static DST: RefCell<Option<Option<(IWICColorContext, bool)>>> = const { RefCell::new(None) };
}

fn srgb(factory: &IWICImagingFactory) -> Option<(IWICColorContext, bool)> {
    let c = unsafe { factory.CreateColorContext() }.ok()?;
    // EXIF 色域 1 就是 sRGB，用它建一个不依赖任何磁盘文件的上下文
    unsafe { c.InitializeFromExifColorSpace(1).ok()? };
    Some((c, true))
}

fn display_ctx(factory: &IWICImagingFactory) -> Option<(IWICColorContext, bool)> {
    let made = DST.with(|d| {
        let mut g = d.borrow_mut();
        if let Some(v) = g.as_ref() {
            return v.clone();
        }
        let v = display_of(factory);
        *g = Some(v.clone());
        v
    });
    made
}

fn display_of(factory: &IWICImagingFactory) -> Option<(IWICColorContext, bool)> {
    let hdc = unsafe { GetDC(None) };
    let mut buf = [0u16; 260];
    let mut len = buf.len() as u32;
    let ok = unsafe { GetICMProfileW(hdc, &mut len, Some(windows_core::PWSTR(buf.as_mut_ptr()))) };
    unsafe {
        let _ = ReleaseDC(None, hdc);
    }
    if !ok.as_bool() || len < 2 || len as usize > buf.len() {
        return srgb(factory);
    }
    let cut = len as usize - 1;
    let path = String::from_utf16_lossy(&buf[..cut]);
    // 系统默认那一档文件名里就带 sRGB：等于不用转，别为恒等变换烧 CPU
    if path.to_ascii_lowercase().contains("srgb") {
        return srgb(factory);
    }
    let c = unsafe { factory.CreateColorContext() }.ok()?;
    unsafe {
        c.InitializeFromFilename(&HSTRING::from(path.as_str())).ok()?;
    }
    Some((c, false))
}

/// 显示器那一档的 profile 路径，只为"这图到底走没走色彩管理"这类对账用。
pub fn display_profile() -> String {
    let hdc = unsafe { GetDC(None) };
    let mut buf = [0u16; 260];
    let mut len = buf.len() as u32;
    let ok = unsafe { GetICMProfileW(hdc, &mut len, Some(windows_core::PWSTR(buf.as_mut_ptr()))) };
    unsafe {
        let _ = ReleaseDC(None, hdc);
    }
    if !ok.as_bool() || len < 2 || len as usize > buf.len() {
        return "问不到（按 sRGB 处理）".to_string();
    }
    String::from_utf16_lossy(&buf[..len as usize - 1])
}

/// 这一张会不会真走色彩管理：屏那一头、图带的档、以及两者凑一起 managed() 的判定。
pub fn icc_diag(factory: &IWICImagingFactory, path: &str) -> (bool, bool) {
    let Ok(dec) = (unsafe {
        factory.CreateDecoderFromFilename(
            &HSTRING::from(path),
            None,
            windows::Win32::Foundation::GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )
    }) else {
        return (false, false);
    };
    let Ok(frame) = (unsafe { dec.GetFrame(0) }) else {
        return (false, false);
    };
    let has = src_ctx(factory, &frame).is_some();
    let scaled: IWICBitmapSource = match unsafe { factory.CreateBitmapScaler() } {
        Ok(sc) => {
            let (mut w, mut h) = (0u32, 0u32);
            let _ = unsafe { sc.GetSize(&mut w, &mut h) };
            let _ = unsafe { sc.Initialize(&frame, 64, 64, WICBitmapInterpolationModeFant) };
            match sc.cast() {
                Ok(v) => v,
                Err(_) => return (has, false),
            }
        }
        Err(_) => return (has, false),
    };
    (has, managed(factory, &frame, &scaled).is_some())
}

/// 帧自带的 ICC 上下文。只认 ICC 档那种（EXIF 那一位色域写着 sRGB 也不值得绕一圈）。
fn src_ctx(factory: &IWICImagingFactory, src: &IWICBitmapSource) -> Option<IWICColorContext> {
    let frame = unsafe { src.cast::<IWICBitmapFrameDecode>() }.ok()?;
    // 这条 API 要调用方先按数量把上下文对象建好再传进去，它只负责往里灌数据。
    // 直接递两个空槽问不出来：Windows 不报错，实际计数给 0，于是内嵌 ICC 永远"没有"。
    let mut want = 0u32;
    unsafe { frame.GetColorContexts(&mut [], &mut want).ok()? };
    if want == 0 {
        return None;
    }
    let mut ctxs: Vec<Option<IWICColorContext>> = Vec::new();
    for _ in 0..want.min(4) {
        ctxs.push(unsafe { factory.CreateColorContext() }.ok());
    }
    let mut real = 0u32;
    unsafe {
        frame.GetColorContexts(ctxs.as_mut_slice(), &mut real).ok()?;
    }
    let c = ctxs.into_iter().flatten().next()?;
    if unsafe { c.GetType() }.ok() == Some(WICColorContextProfile) {
        Some(c)
    } else {
        None
    }
}

/// 同一份像素只搬一次：先按目标框缩，再在小图上做色域转换。
/// 转换放在缩放之后是为了省 CPU（大图整张转一遍要几百毫秒），
/// 代价是缩放发生在编码值上——缩略图与屏幕档这一档看不出差别，测过再调顺序。
/// 内嵌 ICC 只能从解码帧上问，所以原始帧与缩放结果两个都要传进来。
fn managed(
    factory: &IWICImagingFactory,
    frame: &IWICBitmapSource,
    scaled: &IWICBitmapSource,
) -> Option<IWICColorTransform> {
    if !icc_on() {
        return None;
    }
    let (dctx, d_srgb) = display_ctx(factory)?;
    // 屏是 sRGB、图又没带 ICC：转了也是恒等，不走这条路
    let sc = match src_ctx(factory, frame) {
        Some(c) => c,
        None if d_srgb => return None,
        None => {
            let c = unsafe { factory.CreateColorContext() }.ok()?;
            unsafe { c.InitializeFromExifColorSpace(1).ok()? };
            c
        }
    };
    let ct = unsafe { factory.CreateColorTransformer() }.ok()?;
    unsafe {
        ct.Initialize(scaled, &sc, &dctx, &GUID_WICPixelFormat32bppBGRA).ok()?;
    }
    Some(ct)
}

/// 实测四种格式两个目标尺寸得出来的两档，不是按画质常识挑的：
/// 缩到 512 以内时三次和线性同速（tif 20 vs 10ms、jpeg 418 vs 417ms），那就留画质；
/// 预览尺寸三次和 Fant 都要贵一倍（jpeg 1029 / 530 vs 线性 515ms），改线性。
/// Fant 在 TIF 上是陷阱：同一张 1.9GB TIF 出 173px 缩略图 1197ms，线性只要 10ms。
fn pick_mode(tw: u32, th: u32) -> WICBitmapInterpolationMode {
    if tw.max(th) <= 512 {
        WICBitmapInterpolationModeCubic
    } else {
        WICBitmapInterpolationModeLinear
    }
}

/// 目标框内接尺寸。小图不放大。
pub fn fit(iw: u32, ih: u32, bw: u32, bh: u32) -> (u32, u32) {
    let s = (bw as f64 / iw as f64).min(bh as f64 / ih as f64);
    if s >= 1.0 {
        return (iw.max(1), ih.max(1));
    }
    (
        ((iw as f64 * s).round() as u32).max(1),
        ((ih as f64 * s).round() as u32).max(1),
    )
}

/// 解到目标框：WIC 缩放 -> 统一 32bppBGRA -> 紧凑 RGBA。
/// 挂 scaler 而不是自己按 DCT 档分两步，是要验 WIC 会不会把 JPEG 的 DCT 缩放
/// 并进这条管线里；并进来了才不会落地全尺寸位图。
pub fn source_to_box(
    factory: &IWICImagingFactory,
    src: &IWICBitmapSource,
    bw: u32,
    bh: u32,
) -> Result<Rgba> {
    let (tw, th, buf) = source_to_box_bgra(factory, src, bw, bh)?;
    Ok(Rgba {
        w: tw,
        h: th,
        px: bgra_to_rgba(&buf, tw * 4, tw, th),
    })
}

/// 同上，但保留 GDI 直接能用的 BGRA 行对齐缓冲，不做通道翻转。插值档自动挑。
pub fn source_to_box_bgra(
    factory: &IWICImagingFactory,
    src: &IWICBitmapSource,
    bw: u32,
    bh: u32,
) -> Result<(u32, u32, Vec<u8>)> {
    source_to_box_bgra_mode(factory, src, bw, bh, None)
}

/// 同上，可以钉死插值档做对比测量；传 None 走自动档。
pub fn source_to_box_bgra_mode(
    factory: &IWICImagingFactory,
    src: &IWICBitmapSource,
    bw: u32,
    bh: u32,
    mode: Option<WICBitmapInterpolationMode>,
) -> Result<(u32, u32, Vec<u8>)> {
    let (mut nw, mut nh) = (0u32, 0u32);
    unsafe {
        src.GetSize(&mut nw, &mut nh)?;
    }
    let (tw, th) = fit(nw, nh, bw, bh);
    let mode = mode.unwrap_or_else(|| pick_mode(tw, th));
    let stride = tw * 4;
    let mut buf = vec![0u8; stride as usize * th as usize];
    unsafe {
        let scaler = factory.CreateBitmapScaler()?;
        scaler.Initialize(src, tw, th, mode)?;
        let conv = factory.CreateFormatConverter()?;
        // 有色要转就先转：转换器接的是那条色彩变换链，本身只当一次通道拷贝
        let m = managed(factory, src, &scaler);
        let srcfmt: &IWICBitmapSource = match &m {
            Some(ct) => ct,
            None => &scaler,
        };
        conv.Initialize(
            srcfmt,
            &GUID_WICPixelFormat32bppBGRA,
            WICBitmapDitherTypeNone,
            None::<&IWICPalette>,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        let s: &IWICBitmapSource = &conv;
        s.CopyPixels(std::ptr::null(), stride, &mut buf)?;
    }
    Ok((tw, th, buf))
}

/// 只解一块区域，1:1 不缩放。超大图放大时补清晰层用的。
/// 实测 276 MP 的 JPEG：整张原尺寸 1.06 GB / 1.6 秒，裁 3072x1728 一块
/// 只要 27 MB / 0.6 秒，而且裁出来的字节和"整张解完再抠同一块"逐字节相同。
pub fn source_to_region_bgra(
    factory: &IWICImagingFactory,
    src: &IWICBitmapSource,
    rc: &WICRect,
) -> Result<(u32, u32, Vec<u8>)> {
    let w = rc.Width.max(1) as u32;
    let h = rc.Height.max(1) as u32;
    let stride = w * 4;
    let mut buf = vec![0u8; stride as usize * h as usize];
    unsafe {
        let cp = factory.CreateBitmapClipper()?;
        cp.Initialize(src, rc)?;
        let conv = factory.CreateFormatConverter()?;
        let m = managed(factory, src, &cp);
        let srcfmt: &IWICBitmapSource = match &m {
            Some(ct) => ct,
            None => &cp,
        };
        conv.Initialize(
            srcfmt,
            &GUID_WICPixelFormat32bppBGRA,
            WICBitmapDitherTypeNone,
            None::<&IWICPalette>,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        let s: &IWICBitmapSource = &conv;
        s.CopyPixels(std::ptr::null(), stride, &mut buf)?;
    }
    Ok((w, h, buf))
}

/// 按 EXIF 方向档把出图摆正：4 字节一像素的紧凑缓冲，整颗像素搬，
/// 所以 RGBA（缩略图）和 BGRA（看图）两条线共用这一个实现。宽高就地改。
/// 档 5/7 按 PIL/ExifTool 的口径：5 是主对角线镜像，7 是副对角线镜像。
pub fn orient(px: &mut Vec<u8>, w: &mut u32, h: &mut u32, o: u16) {
    if o <= 1 || o > 8 || px.is_empty() {
        return;
    }
    let (sw, sh) = (*w as usize, *h as usize);
    let (dw, dh) = if o >= 5 { (sh, sw) } else { (sw, sh) };
    if sw * sh * 4 != px.len() {
        return;
    }
    let mut out = vec![0u8; px.len()];
    for y in 0..sh {
        for x in 0..sw {
            let d = match o {
                2 => y * dw + (sw - 1 - x),
                3 => (sh - 1 - y) * dw + (sw - 1 - x),
                4 => (sh - 1 - y) * dw + x,
                5 => x * dw + y,
                6 => x * dw + (sh - 1 - y),
                7 => (dh - 1 - x) * dw + (sh - 1 - y),
                8 => (dh - 1 - x) * dw + y,
                _ => return,
            } * 4;
            let s = (y * sw + x) * 4;
            out[d..d + 4].copy_from_slice(&px[s..s + 4]);
        }
    }
    *px = out;
    *w = dw as u32;
    *h = dh as u32;
}

/// BGRA 行对齐缓冲 -> 紧凑 RGBA。尺寸已经很小，逐像素换即可。
pub(crate) fn bgra_to_rgba(buf: &[u8], stride: u32, w: u32, h: u32) -> Vec<u8> {
    let mut out = vec![0u8; w as usize * h as usize * 4];
    for y in 0..h as usize {
        let row = &buf[y * stride as usize..][..w as usize * 4];
        let dst = &mut out[y * w as usize * 4..][..w as usize * 4];
        for (d, s) in dst.chunks_exact_mut(4).zip(row.chunks_exact(4)) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = 0xFF;
        }
    }
    out
}
