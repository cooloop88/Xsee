//! SVG 支持（零第三方依赖）：走 Windows 自带的 Direct2D SVG 渲染。
//!
//! 矢量图必须**按目标盒子栅格化**，不能像位图那样先解原图再缩：
//! `width`/`height`/`viewBox` 给的只是坐标口径，缩略图要 226×156 就直接
//! 按 226×156 出图，比"解一张 1000×1000 再缩"既清楚又快。
//!
//! 设备链：D3D11（BGRA 支持）→ `IDXGIDevice` → `D2D1CreateDevice` →
//! `ID2D1DeviceContext5` → `CreateSvgDocument`，目标是 BGRA8 的 D3D11 纹理；
//! 画完拷到 staging 纹理 Map 回 CPU，再做一次反预乘，就是查看器要的 BGRA
//! （和 WIC 那条路一个口径）。**不能用 WIC 位图当目标**：`CreateBitmapFromWicBitmap`
//! 建的是 D2D 自己的 GPU 位图，画完不会写回 WIC 源，回读永远是清屏色。
//!
//! 设备按进程缓存一套：D3D/D2D 设备和上下文都不便宜，缩略图一格建一套会卡；
//! 但 D2D 上下文不是线程安全的，所以用互斥把渲染串起来（SVG 本身很少，够用）。
//!
//! 已知口径：Direct2D 的 SVG 不支持 `<text>`、滤镜和部分 CSS，带这些的档
//! 会少画对应元素；解析不动就让调用方落占位图，绝不自己造一张位图冒充。

use std::io::Read;
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{HMODULE, HGLOBAL};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_SIZE_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1CreateDevice, ID2D1Device, ID2D1DeviceContext5,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGISurface};
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::System::Com::STREAM_SEEK_SET;
use windows::core::Interface;

use crate::{Rgba, Thumb, View};

/// 读头找根标签的长度。SVG 的根元素总在文件开头（前面最多一段 XML 声明/注释），
/// 256KB 足够；带几 MB base64 内嵌图的档也不用把整份读进这里。
const HEAD: u64 = 256 * 1024;
/// 整份交给解析器的上限。再大的 SVG 多是内嵌了巨幅位图，按矢量图硬解不值。
const MAX_FILE: u64 = 64 * 1024 * 1024;
/// 原图尺寸口径的上限（宽或高）。viewBox 写 100000 的档按这个数收，
/// 免得查看器算出一个几万倍的缩放比。
const MAX_SIDE: u32 = 16384;
/// 单张成品像素上限：约 32 MP / 128 MB。极端长宽比（10000:1）按短边贴框放大时
/// 长边会失控，到这里等比收一笔。
const MAX_PIXELS: u64 = 32_000_000;

/// 扩展名判定。不用 `Path`：解码热路径每张图都要问一次，省掉分配。
pub fn is_svg(path: &str) -> bool {
    let b = path.as_bytes();
    b.len() >= 4 && b[b.len() - 4..].eq_ignore_ascii_case(b".svg")
}

/// 原图尺寸：`width`/`height` 优先，缺了退 `viewBox`，都没有按 1000×1000。
/// 百分比尺寸解析不出绝对值（要看外部容器），当缺省处理。
pub fn size(path: &str) -> Option<(u32, u32)> {
    let text = read_text(path)?;
    let tag = svg_tag(&text)?;
    let vb = attr(tag, "viewBox").and_then(|s| parse_viewbox(&s));
    let w = attr(tag, "width").and_then(|s| len_px(&s));
    let h = attr(tag, "height").and_then(|s| len_px(&s));
    let (iw, ih) = match (w, h, vb) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some((vw, vh))) => (w, w * vh / vw),
        (None, Some(h), Some((vw, vh))) => (h * vw / vh, h),
        (Some(w), None, None) => (w, w),
        (None, Some(h), None) => (h, h),
        (_, _, Some((vw, vh))) => (vw, vh),
        _ => (1000.0, 1000.0),
    };
    Some(clamp_side(iw, ih))
}

/// 缩略图目标：位图沿用 `fit_cover`（短边贴齐、长边保留），**SVG 去掉 s≤1 的钳制**。
/// 24×24 viewBox 的图标按 226×156 的框出图才清楚；位图小图放大会造像素，所以只对矢量放开。
pub fn fit_box(path: &str, iw: u32, ih: u32, bw: u32, bh: u32) -> (u32, u32) {
    if !is_svg(path) || iw == 0 || ih == 0 || bw == 0 || bh == 0 {
        return crate::dec::fit_cover(iw, ih, bw, bh);
    }
    let s = (bw as f64 / iw as f64).max(bh as f64 / ih as f64);
    clamp_box(
        ((iw as f64 * s).round().max(1.0)) as u32,
        ((ih as f64 * s).round().max(1.0)) as u32,
    )
}

/// 内接目标框（不裁）：位图不放大，SVG 按矢量放大到框内。
pub fn fit_in(path: &str, iw: u32, ih: u32, bw: u32, bh: u32) -> (u32, u32) {
    if !is_svg(path) || iw == 0 || ih == 0 || bw == 0 || bh == 0 {
        return crate::dec::fit(iw, ih, bw, bh);
    }
    let s = (bw as f64 / iw as f64).min(bh as f64 / ih as f64);
    clamp_box(
        ((iw as f64 * s).round().max(1.0)) as u32,
        ((ih as f64 * s).round().max(1.0)) as u32,
    )
}

/// 宽度贴到 `w`：位图小图不放大，SVG 按矢量放大到窗宽。
pub fn fit_width(path: &str, iw: u32, ih: u32, w: u32) -> (u32, u32) {
    let iw = iw.max(1);
    let s = if is_svg(path) {
        w as f64 / iw as f64
    } else {
        (w as f64 / iw as f64).min(1.0)
    };
    clamp_box(
        ((iw as f64 * s).round().max(1.0)) as u32,
        ((ih as f64 * s).round().max(1.0)) as u32,
    )
}

/// 缩略图线入口：按 `(tw, th)` 直接栅格化，交回 RGBA（`Thumb` 的口径）。
/// 不是 SVG 立刻返回 None，调用方那条链对普通图一分钱不多花。
pub fn thumb(path: &str, tw: u32, th: u32) -> Option<Thumb> {
    if !is_svg(path) {
        return None;
    }
    let (vw, vh) = size(path)?;
    let (w, h, mut px) = render(path, vw, vh, tw, th)?;
    for p in px.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
    Some(Thumb {
        img: Rgba { w, h, px },
        from_preview: false,
    })
}

/// 看图线入口：按画布盒子出图，`bw`/`bh` 传 0 表示按原图尺寸。
/// `nw`/`nh` 仍是原始（摆正后）尺寸，查看器按它算缩放比。
pub fn view(path: &str, bw: u32, bh: u32) -> Option<View> {
    if !is_svg(path) {
        return None;
    }
    let (nw, nh) = size(path)?;
    let (tw, th) = if bw == 0 || bh == 0 {
        (nw, nh)
    } else {
        fit_in(path, nw, nh, bw, bh)
    };
    let (w, h, px) = render(path, nw, nh, tw, th)?;
    Some(View {
        w,
        h,
        nw,
        nh,
        px,
    })
}

/// 缓存着的设备链。D2D 上下文不线程安全，`render` 全程持锁。
struct Ctx {
    /// 只负责让设备活着（上下文不保证反向持有它）。
    _d2d: ID2D1Device,
    dc: ID2D1DeviceContext5,
    /// 画布纹理：D2D 画进它，再拷到 staging 读回 CPU。
    d3d: ID3D11Device,
    d3dctx: ID3D11DeviceContext,
}

static CTX: OnceLock<Mutex<Option<Ctx>>> = OnceLock::new();

// 设备链被多个解码线程共用，访问全部经 `CTX` 互斥串行化（D2D 上下文不并发使用）。
// COM 接口是进程内对象，手动声明可跨线程传递。
unsafe impl Send for Ctx {}

/// D2D 要的 `Matrix3x2` 在 windows-numerics 里，windows crate 没把它挂到
/// `Foundation::Numerics` 下。这里按同样的 repr(C) 布局写一份 2D 缩放矩阵，
/// 指针传过去（字段顺序 M11 M12 M21 M22 M31 M32），不新增任何依赖。
#[repr(C)]
struct Scale2D {
    m11: f32,
    m12: f32,
    m21: f32,
    m22: f32,
    m31: f32,
    m32: f32,
}

/// 现场诊断：`XSEE_SVG_DEBUG=1` 时把失败的步骤打到 stderr。
/// 默认不输出（缩略图线上每张图都会过这里，不能刷屏）。
fn note(step: &str, e: Option<&windows::core::Error>) {
    if std::env::var_os("XSEE_SVG_DEBUG").is_none() {
        return;
    }
    match e {
        Some(e) => eprintln!("[svg] {step} 失败: {e}"),
        None => eprintln!("[svg] {step} 失败"),
    }
}

unsafe fn build_ctx() -> Option<Ctx> {
    let levels = [D3D_FEATURE_LEVEL_11_0];
    let mut d3d: Option<ID3D11Device> = None;
    let mut d3dctx: Option<ID3D11DeviceContext> = None;
    let mut r = unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut d3d),
            None,
            Some(&mut d3dctx),
        )
    };
    // 没有显卡/驱动被禁用时退 WARP（软件光栅化）：慢一点，但 SVG 不能不出。
    if r.is_err() {
        d3d = None;
        d3dctx = None;
        r = unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut d3d),
                None,
                Some(&mut d3dctx),
            )
        };
    }
    if let Err(e) = r {
        note("D3D11 设备（硬件与 WARP 都失败）", Some(&e));
        return None;
    }
    let Some(d3d) = d3d else {
        note("D3D11 设备（空）", None);
        return None;
    };
    let Some(d3dctx) = d3dctx else {
        note("D3D11 立即上下文（空）", None);
        return None;
    };
    let dxgi: IDXGIDevice = match d3d.cast() {
        Ok(v) => v,
        Err(e) => {
            note("IDXGIDevice", Some(&e));
            return None;
        }
    };
    let d2d = match unsafe { D2D1CreateDevice(&dxgi, None) } {
        Ok(v) => v,
        Err(e) => {
            note("D2D1 设备", Some(&e));
            return None;
        }
    };
    let dc = match unsafe { d2d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE) } {
        Ok(v) => v,
        Err(e) => {
            note("D2D 设备上下文", Some(&e));
            return None;
        }
    };
    let dc = match dc.cast::<ID2D1DeviceContext5>() {
        Ok(v) => v,
        Err(e) => {
            note("ID2D1DeviceContext5（系统太旧？）", Some(&e));
            return None;
        }
    };
    Some(Ctx {
        _d2d: d2d,
        dc,
        d3d,
        d3dctx,
    })
}

/// 按 (vw, vh) 的视口解析、按 (tw, th) 栅格化，交回**预乘前的 BGRA**。
fn render(path: &str, vw: u32, vh: u32, tw: u32, th: u32) -> Option<(u32, u32, Vec<u8>)> {
    if vw == 0 || vh == 0 {
        return None;
    }
    let (tw, th) = clamp_box(tw.max(1), th.max(1));
    let len = match std::fs::metadata(path) {
        Ok(m) => m.len(),
        Err(_) => {
            note("stat", None);
            return None;
        }
    };
    if len == 0 || len > MAX_FILE {
        note("文件为空或过大", None);
        return None;
    }
    let bytes = match std::fs::read(path) {
        Ok(v) => v,
        Err(_) => {
            note("读文件", None);
            return None;
        }
    };
    let stream = unsafe {
        let s = match CreateStreamOnHGlobal(HGLOBAL::default(), true) {
            Ok(v) => v,
            Err(e) => {
                note("CreateStreamOnHGlobal", Some(&e));
                return None;
            }
        };
        let mut written = 0u32;
        // IStream::Write 给的是 HRESULT（不是 windows Result），只能看 is_err。
        if s.Write(
            bytes.as_ptr() as *const core::ffi::c_void,
            bytes.len() as u32,
            Some(&mut written),
        )
        .is_err()
        {
            note("IStream::Write", None);
            return None;
        }
        if written as usize != bytes.len() {
            note("IStream::Write 长度不符", None);
            return None;
        }
        let mut pos = 0u64;
        if let Err(e) = s.Seek(0, STREAM_SEEK_SET, Some(&mut pos)) {
            note("IStream::Seek", Some(&e));
            return None;
        }
        s
    };
    let cell = CTX.get_or_init(|| Mutex::new(None));
    let mut g = match cell.lock() {
        Ok(v) => v,
        Err(_) => {
            note("设备锁", None);
            return None;
        }
    };
    if g.is_none() {
        *g = unsafe { build_ctx() };
    }
    let Some(c) = g.as_ref() else {
        return None;
    };
    unsafe {
        let doc = match c.dc.CreateSvgDocument(
            &stream,
            D2D_SIZE_F {
                width: vw as f32,
                height: vh as f32,
            },
        ) {
            Ok(v) => v,
            Err(e) => {
                note("CreateSvgDocument", Some(&e));
                return None;
            }
        };
        // 画布纹理：默认用途（GPU 上），可作渲染目标。
        // 注意不能用 WIC 位图当 D2D 目标：CreateBitmapFromWicBitmap 建的是
        // D2D 自己的 GPU 位图，画完不会写回 WIC 源，回读永远是清屏色。
        let desc = D3D11_TEXTURE2D_DESC {
            Width: tw,
            Height: th,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            // D2D 要这张纹理既当目标又能被内部采样，两个 BindFlag 都要。
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut tex: Option<ID3D11Texture2D> = None;
        if let Err(e) = c.d3d.CreateTexture2D(&desc, None, Some(&mut tex)) {
            note("CreateTexture2D", Some(&e));
            return None;
        }
        let Some(tex) = tex else {
            note("CreateTexture2D（空）", None);
            return None;
        };
        let surface: IDXGISurface = match tex.cast() {
            Ok(v) => v,
            Err(e) => {
                note("IDXGISurface", Some(&e));
                return None;
            }
        };
        // 目标位图必须带 D2D1_BITMAP_OPTIONS_TARGET（默认属性是 0，EndDraw 会报
        // "未设置 TARGET 标志"）。
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            colorContext: core::mem::ManuallyDrop::new(None),
        };
        let target = match c.dc.CreateBitmapFromDxgiSurface(&surface, Some(&props)) {
            Ok(v) => v,
            Err(e) => {
                note("CreateBitmapFromDxgiSurface", Some(&e));
                return None;
            }
        };
        c.dc.SetTarget(&target);
        // 设备上下文的 BeginDraw/Clear 是不返回 HRESULT 的版本（1.1 接口）。
        c.dc.BeginDraw();
        // 透明底：SVG 没画到的地方保持透明，和 WIC 解带 alpha 的 PNG 同一口径。
        let clear = D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        };
        c.dc.Clear(Some(&clear as *const _));
        let m = Scale2D {
            m11: tw as f32 / vw as f32,
            m12: 0.0,
            m21: 0.0,
            m22: th as f32 / vh as f32,
            m31: 0.0,
            m32: 0.0,
        };
        c.dc.SetTransform(&m as *const Scale2D as *const _);
        c.dc.DrawSvgDocument(&doc);
        // EndDraw 出错（设备丢了）就当这张出不来，调用方落占位图。
        if let Err(e) = c.dc.EndDraw(None, None) {
            note("EndDraw", Some(&e));
            return None;
        }
        // 拷到 staging 纹理再 Map 读回 CPU（GPU 纹理不能直接读）。
        let sd = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..desc
        };
        let mut stage: Option<ID3D11Texture2D> = None;
        if let Err(e) = c.d3d.CreateTexture2D(&sd, None, Some(&mut stage)) {
            note("CreateTexture2D(staging)", Some(&e));
            return None;
        }
        let Some(stage) = stage else {
            note("CreateTexture2D(staging)（空）", None);
            return None;
        };
        c.d3dctx.CopyResource(&stage, &tex);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        if let Err(e) = c.d3dctx.Map(&stage, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) {
            note("Map(staging)", Some(&e));
            return None;
        }
        let row = (tw * 4) as usize;
        let mut px = vec![0u8; row * th as usize];
        for y in 0..th as usize {
            let src = mapped.pData as *const u8;
            let line = std::slice::from_raw_parts(src.add(y * mapped.RowPitch as usize), row);
            px[y * row..(y + 1) * row].copy_from_slice(line);
        }
        c.d3dctx.Unmap(&stage, 0);
        unpremultiply(&mut px);
        Some((tw, th, px))
    }
}

/// 预乘 BGRA → 直通 BGRA（`View` 的像素口径和 WIC 那条路一致）。
fn unpremultiply(px: &mut [u8]) {
    for p in px.chunks_exact_mut(4) {
        let a = p[3] as u32;
        if a == 0 {
            p[0] = 0;
            p[1] = 0;
            p[2] = 0;
        } else if a < 255 {
            for c in 0..3 {
                p[c] = (((p[c] as u32) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
}

fn clamp_box(w: u32, h: u32) -> (u32, u32) {
    let n = w as u64 * h as u64;
    if n <= MAX_PIXELS {
        return (w, h);
    }
    let s = (MAX_PIXELS as f64 / n as f64).sqrt();
    (
        ((w as f64 * s).round().max(1.0)) as u32,
        ((h as f64 * s).round().max(1.0)) as u32,
    )
}

fn clamp_side(w: f32, h: f32) -> (u32, u32) {
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return (1000, 1000);
    }
    let m = w.max(h);
    let s = if m > MAX_SIDE as f32 {
        MAX_SIDE as f32 / m
    } else {
        1.0
    };
    (
        ((w * s).round() as u32).max(1),
        ((h * s).round() as u32).max(1),
    )
}

fn read_text(path: &str) -> Option<String> {
    let f = crate::fsx::open_read(path).ok()?;
    let mut buf = Vec::with_capacity(64 * 1024);
    f.take(HEAD).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// 找根 `<svg …>` 标签，返回标签体（不含尖括号）。引号里的 `>` 不结束标签。
fn svg_tag(text: &str) -> Option<&str> {
    let start = text.find("<svg")?;
    let rest = &text[start..];
    let b = rest.as_bytes();
    match b.get(4) {
        Some(&c) if c == b'>' || c == b'/' || c.is_ascii_whitespace() => {}
        _ => return None,
    }
    let mut quote = 0u8;
    for (i, &c) in b.iter().enumerate() {
        match c {
            b'"' | b'\'' => {
                if quote == 0 {
                    quote = c;
                } else if quote == c {
                    quote = 0;
                }
            }
            b'>' if quote == 0 => return Some(&rest[..i]),
            _ => {}
        }
    }
    None
}

/// 取标签属性值。只认 `name = "…"` / `name='…'`，名字前必须是空白或 `<`。
fn attr(tag: &str, name: &str) -> Option<String> {
    let b = tag.as_bytes();
    let nb = name.as_bytes();
    let mut i = 0usize;
    while i + nb.len() <= b.len() {
        if b[i..].starts_with(nb) {
            let prev_ok = i > 0 && (b[i - 1].is_ascii_whitespace() || b[i - 1] == b'<');
            let after_ok = match b.get(i + nb.len()) {
                Some(&c) => c == b'=' || c.is_ascii_whitespace(),
                None => false,
            };
            if prev_ok && after_ok {
                let mut j = i + nb.len();
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                if b.get(j) != Some(&b'=') {
                    return None;
                }
                j += 1;
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                let q = *b.get(j)?;
                if q != b'"' && q != b'\'' {
                    return None;
                }
                let vs = j + 1;
                let ve = b[vs..].iter().position(|&c| c == q)? + vs;
                return Some(tag[vs..ve].to_string());
            }
        }
        i += 1;
    }
    None
}

/// `viewBox="minx miny w h"` 里的 w/h（逗号或空白分隔都认）。
fn parse_viewbox(s: &str) -> Option<(f32, f32)> {
    let v: Vec<f32> = s
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|x| !x.is_empty())
        .filter_map(|x| x.parse().ok())
        .collect();
    if v.len() == 4 && v[2] > 0.0 && v[3] > 0.0 {
        Some((v[2], v[3]))
    } else {
        None
    }
}

/// SVG 长度 → 像素。百分比依附于外部容器，解析不出绝对值，当缺省。
fn len_px(s: &str) -> Option<f32> {
    let v = s.trim();
    if v.is_empty() || v.ends_with('%') {
        return None;
    }
    let lower = v.to_ascii_lowercase();
    let units: [(&str, f32); 9] = [
        ("px", 1.0),
        ("pt", 96.0 / 72.0),
        ("pc", 16.0),
        ("mm", 96.0 / 25.4),
        ("cm", 96.0 / 2.54),
        ("in", 96.0),
        ("em", 16.0),
        ("ex", 8.0),
        ("", 1.0),
    ];
    for (u, k) in units {
        if lower.ends_with(u) {
            let num = &v[..v.len() - u.len()];
            let n: f32 = num.trim().parse().ok()?;
            let px = n * k;
            return (px.is_finite() && px > 0.0).then_some(px);
        }
    }
    None
}
