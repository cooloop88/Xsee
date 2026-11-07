use std::sync::OnceLock;

use crossbeam_channel::{Receiver, Sender, bounded};
use windows::core::{HSTRING, Result};
use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};

use crate::Rgba;
use crate::Thumb;
use crate::View;
use crate::preview;

pub fn init_com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

thread_local! {
    static FACTORY: IWICImagingFactory = unsafe {
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
            .expect("WIC imaging factory")
    };
}

pub fn make(path: &str, bw: u32, bh: u32) -> Result<Thumb> {
    // 命中缓存：只解一张几十 KB 的小 JPEG，原图连文件都不打开，只 stat 一次。
    // 缓存里的像素是摆正过的，所以这条线不再读方向。
    if let Some((img, has_fp)) = crate::cache::lookup_full(path, bw, bh) {
        // 这条记录里还没有指纹就顺手补一个：浏览到哪，相似库就补到哪。
        if !has_fp {
            crate::sim::note(path, bw, bh, &img);
        }
        return Ok(Thumb {
            img,
            from_preview: false,
        });
    }
    let t = match tier_thumb(path, bw, bh) {
        Some(t) => t,
        None => decode(path, bw, bh)?,
    };
    stash(path, bw, bh, &t.img, false);
    Ok(t)
}

/// hdr / exr 这类浮点图：缩略图和屏幕档一趟做出来，原图只读这一遍。
/// 先按屏幕档尺寸解（读盘 + 色调映射都只付一次），存成档，再从它缩出格子里那张。
/// 这样双击和滚轮翻到的时候档已经在盘上，不用再为看个图等一秒。
/// 不是这两种格式、或者解不动，就返回 None 让调用方走原来的缩略图那条。
fn tier_thumb(path: &str, bw: u32, bh: u32) -> Option<Thumb> {
    if !crate::screen::floats(path) {
        return None;
    }
    let (nw, nh) = open_size(path).ok()?;
    if nw == 0 || nh == 0 {
        return None;
    }
    let (tw, th) = crate::screen::box_of(nw, nh);
    let v = decode_view(path, tw, th).ok()?;
    crate::screen::save(path, &v);
    let (dw, dh) = crate::dec::fit(nw, nh, bw, bh);
    if dw == 0 || dh == 0 || v.w == 0 || v.h == 0 {
        return None;
    }
    let rgba = crate::dec::bgra_to_rgba(&v.px, v.w * 4, v.w, v.h);
    let src = image::RgbaImage::from_raw(v.w, v.h, rgba)?;
    let dst = image::imageops::resize(&src, dw, dh, image::imageops::FilterType::Triangle);
    Some(Thumb {
        img: Rgba {
            w: dw,
            h: dh,
            px: dst.into_raw(),
        },
        from_preview: false,
    })
}

/// 缩略图和它的指纹一次入库：JPEG 只编一遍，索引只写一条记录。
/// 指纹吃的就是这串要落盘的字节，和查询时从盘上读回来解的是同一串，
/// 所以"入库和查询必须吃同一份像素"这条仍然成立，但省掉写完再读回来那一趟。
fn stash(path: &str, bw: u32, bh: u32, img: &Rgba, force: bool) {
    let Some(jpg) = crate::cache::encode(img) else {
        return;
    };
    let fp = crate::sim::fp_of_jpg(path, bw, bh, &jpg);
    if force {
        crate::cache::replace_jpg(path, bw, bh, img, jpg, fp);
    } else {
        crate::cache::store_jpg(path, bw, bh, img, jpg, fp);
    }
    if let Some(fp) = fp {
        crate::sim::adopt(path, bw, bh, Some(fp));
    }
}

/// 重建：绕开缓存把原图重解一遍，顺手和缓存里那张比一眼。
/// 返回 (新图, 缓存里原来那张对不对)。本来就没缓存也算"不对"——反正都要现做一张。
pub fn remake(path: &str, bw: u32, bh: u32) -> Result<(Thumb, bool)> {
    let old = crate::cache::peek(path, bw, bh);
    let t = decode(path, bw, bh)?;
    let ok = old.as_ref().is_some_and(|o| same_pic(o, &t.img));
    stash(path, bw, bh, &t.img, true);
    Ok((t, ok))
}

/// 缓存里那张和原图重解出来那张是不是同一个东西。缩略图错位就是"格子里是 A、点开是 B"，
/// 靠元数据看不出来，只能把两张摆在一起比。JPEG 有损，同图重编也就差几个色阶；
/// 换了一张图差得远。取几百个点求平均色差，超过 12 判成对不上。
fn same_pic(a: &Rgba, b: &Rgba) -> bool {
    if a.w != b.w || a.h != b.h {
        return false;
    }
    let n = (a.w * a.h) as usize;
    if n == 0 {
        return true;
    }
    let step = (n / 400).max(1);
    let (mut sum, mut cnt) = (0u64, 0u64);
    let mut i = 0usize;
    while i < n {
        let o = i * 4;
        if o + 3 >= a.px.len() || o + 3 >= b.px.len() {
            break;
        }
        for c in 0..3 {
            sum += (a.px[o + c] as i64 - b.px[o + c] as i64).unsigned_abs();
        }
        cnt += 3;
        i += step;
    }
    cnt > 0 && sum / cnt <= 12
}

/// 老实出一次缩略图，不查缓存也不写缓存。
fn decode(path: &str, bw: u32, bh: u32) -> Result<Thumb> {
    // 换成 image 的 inflate 试过：只解压快 1.4~2.4 倍，但整张位图要落到我们自己的堆
    // （44MP 峰值 350MB）且 16 位上慢 7 倍，端到端持平，所以仍旧只走 WIC。
    // 档内预览坏掉不能把整张图判死：内嵌段解不动就回落到老实开原图。
    // （xmppmax_v1_10_1_5_g.jpg 正是这种：内嵌那段报 0x88982F61，原图 WIC 全解 243ms 好好的。）
    // 一次开档拿回来的头，档内预览和方向两件事都从它读；整幅解码那条要读全文件，
    // 只能再开一次，但不再为"问个方向"单独开第三趟。
    // 只有本来就要看档内预览的格式才读这一截：PNG、TIFF、BMP 这些没预览也没方向，
    // 给它们读 256KB 头纯属白花一次盘。
    let head = if preview::has_preview(path) || preview::is_raw(path) {
        preview::read_head(path, preview::HEAD).unwrap_or_default()
    } else {
        Vec::new()
    };
    let made = if let Some(t) = from_embedded(path, bw, bh, &head) {
        Ok(t)
    } else if let Some(r) = from_psd(path, bw, bh) {
        // PSD 没有 WIC 解码器，档内预览又不可用（或太小）时自己解合成图。
        r
    } else {
        // 没有可用的档内预览才要开原图，这一步才是内存大户。
        let _p = if big_file(path) { big_permit() } else { None };
        match make_wic(path, bw, bh) {
            Ok(t) => Ok(t),
            // WIC 不认的格式（hdr / exr 这类）交给 image 库自带的解码器。
            Err(e) => {
                // 8K 级全景全解约 400 MB，比 TIF 那种 800 MB 的大图小一半：
                // 放开两槽令牌让它们八路并行，只有 16K 以上的超大档仍旧两槽。
                if !huge_file(path) {
                    drop(_p);
                }
                from_image_lib(path, bw, bh).map_or_else(|| Err(e), Ok)
            }
        }
    };
    let mut t = match made {
        Ok(t) => t,
        // 真解不开（坏档、系统也缺解码器）也给一张占位图：格子里至少有东西，
        // 不会整块空白。占位图照常入库，下次 has_thumb 直接命中，不重演失败。
        Err(_) => placeholder(bw, bh),
    };
    crate::dec::orient(
        &mut t.img.px,
        &mut t.img.w,
        &mut t.img.h,
        preview::orient_head(&head),
    );
    Ok(t)
}

/// 6 MB 以上的档全尺寸位图就上百 MB，按这个线卡并发。
/// 大小先认扫描线从目录枚举带回来的那份，问不到才去 stat。
fn big_file(path: &str) -> bool {
    crate::cache::file_stamp(path).is_some_and(|(len, _)| len > 6_000_000)
}

/// 60 MB 以上是 16K 级全景，f32 解码 1.6 GB 起，仍旧按大图两槽卡。
fn huge_file(path: &str) -> bool {
    crate::cache::file_stamp(path).is_some_and(|(len, _)| len > 60_000_000)
}

/// image 库兜底解码的像素上限：200M 像素的 f32 RGB 就地占 2.4 GB，
/// big_permit 只放两张同时解，64 GB 的机器吃得下。
const IMAGE_LIB_MAX_PIXELS: u64 = 200_000_000;

/// WIC 认不出的格式的最后一道：image 库自带的解码器。Cargo.toml 没关 default，
/// hdr / exr / tga / dds / qoi / pnm 这些格式段本来就编进来了，只是缩略图线以前
/// 只问 WIC，解码器等于躺在那儿没接线——HDRI 目录那批 hdr/exr 每次扫都整批记失败。
///
/// 缩略图这条路只求快：解出来就地缩到目标框，再只对缩略图那么点像素做色调映射。
/// 以前是全尺寸 tone_map 再交给 WIC 缩，白白多走 400 MB 和一遍整图遍历。
fn from_image_lib(path: &str, bw: u32, bh: u32) -> Option<Thumb> {
    // hdr 自己抽行解：只解目标高度那几十上百条扫描线，像素转换量只剩百分之一二，
    // 不用把一亿个像素摊成浮点、也就没有 1.2 GB 的峰值内存。
    // .pic 也可能是 Softimage 的位图，头不是 Radiance 就继续往下走 image 库。
    if is_hdr(path) {
        if let Some(img) = crate::hdr::decode(path, bw, bh) {
            return Some(Thumb {
                img,
                from_preview: false,
            });
        }
    }
    let img = image_lib_decode(path)?;
    let (w, h) = (img.width(), img.height());
    let (tw, th) = crate::dec::fit(w, h, bw, bh);
    let px = fit_image(img, tw, th);
    Some(Thumb {
        img: Rgba { w: tw, h: th, px },
        from_preview: false,
    })
}

/// Radiance HDR（.hdr / .pic）：这些是环境贴图，自己有抽行解码器。
fn is_hdr(path: &str) -> bool {
    path.rsplit('.')
        .next()
        .is_some_and(|e| e.eq_ignore_ascii_case("hdr") || e.eq_ignore_ascii_case("pic"))
}

/// image 库解码（带放宽的 Limits）。缩略图和大图查看共用这一份。
fn image_lib_decode(path: &str) -> Option<image::DynamicImage> {
    // 先只读头拿尺寸：超过像素上限的档根本不该解，1.6 GB 白解一遍再扔太亏。
    // 拿不到头（个别格式不支持只读尺寸）就照旧往下解，下面还有一道同样的检查。
    if let Ok((w, h)) = image::image_dimensions(path) {
        // f32 整幅在 8K 全景上就是几百 MB；超过这个头就不硬解，交给占位图。
        if w == 0 || h == 0 || w as u64 * h as u64 > IMAGE_LIB_MAX_PIXELS {
            return None;
        }
    }
    // image 库默认只许单张分配 512 MB，50 MP 的 hdr 就要 600 MB、16K 全景要
    // 2.3 GB，会被直接拒掉。放到 4 GB（仍挡住声称天文数字尺寸的坏档）。
    // Limits 是 non_exhaustive，只能改现成实例的字段。
    let mut lim = image::Limits::default();
    lim.max_alloc = Some(4 * 1024 * 1024 * 1024);
    let mut reader = image::ImageReader::open(path).ok()?;
    reader.limits(lim);
    let img = reader.decode().ok()?;
    if img.width() == 0
        || img.height() == 0
        || img.width() as u64 * img.height() as u64 > IMAGE_LIB_MAX_PIXELS
    {
        return None;
    }
    Some(img)
}

/// 把 image 库解出来的图缩到 tw×th 并转成紧凑 RGBA。
fn fit_image(img: image::DynamicImage, tw: u32, th: u32) -> Vec<u8> {
    let (w, h) = (img.width(), img.height());
    let npx = (tw * th) as usize;
    match img {
        // 浮点图不能交给 image 的 resize：它按 DEFAULT_MAX_VALUE=1.0 把每个通道
        // clamp 回 0..1，HDR 的高光整片被削成纯白。这里自己做区域平均（线性域），
        // 再只对缩略图那么大点像素做色调映射。
        image::DynamicImage::ImageRgb32F(b) => {
            let guide = guide_from(b.as_raw(), 3);
            let avg = box_f32(b.as_raw(), w, h, 3, tw, th);
            tone_map(&avg, npx, false, Some(guide))
        }
        image::DynamicImage::ImageRgba32F(b) => {
            let guide = guide_from(b.as_raw(), 4);
            let avg = box_f32(b.as_raw(), w, h, 4, tw, th);
            tone_map(&avg, npx, true, Some(guide))
        }
        other => {
            let small = if tw == w && th == h {
                other
            } else {
                // Triangle（双线性）：缩略图这一档够用，比 Lanczos 快一截。
                other.resize_exact(tw, th, image::imageops::FilterType::Triangle)
            };
            small.into_rgba8().into_raw()
        }
    }
}

/// 把浮点图按区域平均缩到 tw×th（线性域平均，不 clamp）。
/// 一遍扫完源像素：每个源像素只访问一次，复杂度 O(源像素数)。
fn box_f32(px: &[f32], w: u32, h: u32, stride: usize, tw: u32, th: u32) -> Vec<f32> {
    let mut out = vec![0f32; (tw * th * stride as u32) as usize];
    if tw == 0 || th == 0 {
        return out;
    }
    if tw == w && th == h {
        let n = out.len().min(px.len());
        out[..n].copy_from_slice(&px[..n]);
        return out;
    }
    let (wu, hu) = (w as usize, h as usize);
    for ty in 0..th as usize {
        let y0 = ty * hu / th as usize;
        let y1 = (((ty + 1) * hu / th as usize).max(y0 + 1)).min(hu);
        for tx in 0..tw as usize {
            let x0 = tx * wu / tw as usize;
            let x1 = (((tx + 1) * wu / tw as usize).max(x0 + 1)).min(wu);
            let mut acc = [0f64; 4];
            for y in y0..y1 {
                let row = &px[y * wu * stride..];
                for x in x0..x1 {
                    let o = x * stride;
                    for c in 0..stride {
                        acc[c] += row[o + c] as f64;
                    }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as f64;
            let d = (ty * tw as usize + tx) * stride;
            for c in 0..stride {
                out[d + c] = (acc[c] / n) as f32;
            }
        }
    }
    out
}

/// sRGB 显示编码（IEC 61966-2-1 分段曲线）。
/// 以前用 2.2 幂近似，暗部压得更沉、中间调发灰，就是"看着不如 jpg 通透"的一部分。
fn srgb_encode(v: f32) -> f32 {
    if v <= 0.003_130_8 {
        (12.92 * v).max(0.0)
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

/// sRGB 编码查表。每个像素三个通道各要一次 `powf(1/2.4)`，一张 10000×3182 的
/// hdr 就是近一亿次幂运算，实测占整条解码的一半以上。输入先量化到 1/65535
/// 再查表，误差只有 8 位输出的零头。
fn srgb_lut() -> &'static [u8; 65536] {
    static LUT: OnceLock<Box<[u8; 65536]>> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut t = Box::new([0u8; 65536]);
        for (i, v) in t.iter_mut().enumerate() {
            *v = (srgb_encode(i as f32 / 65535.0) * 255.0).round().clamp(0.0, 255.0) as u8;
        }
        t
    })
}

#[inline(always)]
fn encode(lut: &[u8; 65536], v: f32) -> u8 {
    lut[(v.clamp(0.0, 1.0) * 65535.0) as usize]
}

/// ACES RRT+ODT 的 Hill 拟合：输入输出都是显示线性。
/// 比起逐通道 Reinhard，高光滚降把太阳边缘整圈留住、亮部不会三通道一齐压到满值而漂白。
fn aces(r: f32, g: f32, b: f32) -> [f32; 3] {
    // sRGB → ACES AP1
    let x = 0.59719 * r + 0.35458 * g + 0.04823 * b;
    let y = 0.07600 * r + 0.90834 * g + 0.01566 * b;
    let z = 0.02840 * r + 0.13383 * g + 0.83777 * b;
    let f = |v: f32| {
        let v = v.max(0.0);
        let a = v * (v + 0.024_578_6) - 0.000_090_537;
        let bb = v * (0.983_729 * v + 0.432_951) + 0.238_081;
        (a / bb).max(0.0)
    };
    let (x, y, z) = (f(x), f(y), f(z));
    // ACES AP1 → sRGB
    [
        (1.60475 * x - 0.53108 * y - 0.07367 * z).max(0.0),
        (-0.10208 * x + 1.10813 * y - 0.00605 * z).max(0.0),
        (-0.00327 * x - 0.07276 * y + 1.07602 * z).max(0.0),
    ]
}

/// 曝光依据：从原始（未缩放）像素统计的中位亮度，以及超过 1.0 的像素占比。
/// 缩放会平均值把太阳稀释掉（8K 全景缩到缩略图，太阳亮度能从 6000 掉到个位数），
/// 所以这份统计必须在 box 平均之前、在抽样的原始像素上做。
pub(crate) struct ToneGuide {
    pub p50: f32,
    pub over1: f32,
}

pub(crate) fn guide_from(px: &[f32], stride: usize) -> ToneGuide {
    let mut samp: Vec<f32> = Vec::with_capacity(px.len() / stride / 64 + 1);
    for (i, p) in px.chunks_exact(stride).enumerate() {
        let l = 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2];
        // 每 64 个取一个，中位数对采样密度不敏感。
        if i % 64 == 0 {
            samp.push(l.max(0.0));
        }
    }
    samp.sort_unstable_by(|a, b| a.partial_cmp(b).unwrap());
    let p50 = samp
        .get(samp.len() / 2)
        .copied()
        .unwrap_or(f32::INFINITY);
    let n = samp.len().max(1);
    let over1 = samp.iter().filter(|&&v| v > 1.0).count() as f32 / n as f32;
    ToneGuide { p50, over1 }
}

/// HDR/EXR 是浮点高动态范围：直接 clamp 到 0..1 会让天空和太阳周边整片白。
/// 走 ACES 压高光，最后 sRGB 编码。输的是紧凑 RGBA（第 4 通道给 255，或沿用浮点 alpha）。
///
/// 曝光固定 1.1：素材方给的预览图也是统一增益，多数场景乘 1.1 后中位亮度和预览一致。
/// 只有纯天空全景、雪景这类整体辐射值高一个数量级的图，1.1 会把大面积顶到纯白、层次全丢；
/// 那时才降到不爆白的程度。不按平均亮度归一化——那会把夜景提亮、把棚拍压暗。
///
/// 光看中位亮度会误判：白天城市全景的中位数也落在天空（>0.35），但画面里一个超过 1.0
/// 的像素都没有，1.1 根本不会爆，压下去只剩一片灰。所以还要看 over1：真的有过曝像素
/// 才降曝光。
pub(crate) fn tone_map(px: &[f32], npx: usize, alpha: bool, guide: Option<ToneGuide>) -> Vec<u8> {
    let stride = if alpha { 4 } else { 3 };
    let guide =
        guide.unwrap_or_else(|| guide_from(px, stride));
    let exposure = if guide.p50 * 1.1 > 0.35 && guide.over1 > 0.01 {
        0.10 / guide.p50.max(1e-6)
    } else {
        1.1
    };
    let mut out = vec![0u8; npx * 4];
    // 查表在循环里每像素要摸三次，OnceLock 那次原子读挪到外面，内层只剩数组索引。
    let lut = srgb_lut();
    // 三十多万像素以下分线程的开销比算的还贵，小图就单线程做完。
    let threads = if npx >= 1 << 18 {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .min(32)
    } else {
        1
    };
    if threads <= 1 {
        tone_run(px, &mut out, 0, npx, stride, alpha, exposure, lut);
        return out;
    }
    let chunk = npx.div_ceil(threads);
    std::thread::scope(|s| {
        let mut base = 0usize;
        for piece in out.chunks_mut(chunk * 4) {
            let n = piece.len() / 4;
            s.spawn(move || tone_run(px, piece, base, n, stride, alpha, exposure, lut));
            base += n;
        }
    });
    out
}

/// 把 [base, base+n) 这段像素做完整条色调映射，写成紧凑 RGBA。
fn tone_run(
    px: &[f32],
    out: &mut [u8],
    base: usize,
    n: usize,
    stride: usize,
    alpha: bool,
    exposure: f32,
    lut: &[u8; 65536],
) {
    for i in 0..n {
        let o = (base + i) * stride;
        let [mut r, mut g, mut b] =
            aces(px[o] * exposure, px[o + 1] * exposure, px[o + 2] * exposure);
        // ACES 的漫反射白只到 0.8 上下，白墙、灯、云顶在预览图里应该落成纯白。
        // 把显示线性归一到 1.0，亮部才不是一片灰。
        const WHITE: f32 = 1.25;
        r = (r * WHITE).min(1.0);
        g = (g * WHITE).min(1.0);
        b = (b * WHITE).min(1.0);
        // 高光压完色彩会变淡，按亮度加权补一点饱和度：暗部几乎不动，
        // 亮部少加，免得把色阶推过 1.0 削平。
        let l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let sat = 1.0 + 0.14 * (1.0 - l.min(1.0));
        r = l + (r - l) * sat;
        g = l + (g - l) * sat;
        b = l + (b - l) * sat;
        let d = i * 4;
        out[d] = encode(lut, r);
        out[d + 1] = encode(lut, g);
        out[d + 2] = encode(lut, b);
        out[d + 3] = if alpha {
            (px[o + 3].clamp(0.0, 1.0) * 255.0).round() as u8
        } else {
            255
        };
    }
}

/// 真解不开时的兜底：一张深灰的占位图，格子里至少有东西。
fn placeholder(bw: u32, bh: u32) -> Thumb {
    let (tw, th) = (bw.max(1), bh.max(1));
    let mut px = vec![0u8; (tw * th * 4) as usize];
    for p in px.chunks_exact_mut(4) {
        p[0] = 56;
        p[1] = 60;
        p[2] = 68;
        p[3] = 255;
    }
    Thumb {
        img: Rgba { w: tw, h: th, px },
        from_preview: false,
    }
}


struct Permit(Sender<()>);

impl Drop for Permit {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

/// 两槽令牌通道：同时最多两张大图在解，第四第五个 worker 在这儿停着等，
/// 不占 CPU。宁可慢一点，也不要一屏把 800MB 顶上去。
fn big_permit() -> Option<Permit> {
    static SLOT: OnceLock<(Sender<()>, Receiver<()>)> = OnceLock::new();
    let (tx, rx) = SLOT.get_or_init(|| {
        let (tx, rx) = bounded::<()>(2);
        let _ = tx.send(());
        let _ = tx.send(());
        (tx, rx)
    });
    rx.recv().ok().map(|_| Permit(tx.clone()))
}

/// 整份读进内存的上限。超过的（全尺寸 TIF 那种几百 MB 起的）还是让 WIC 直读，
/// 宁可慢也不把整档塞进内存。
const MEM_DECODE_MAX: u64 = 160 * 1024 * 1024;

fn read_all(path: &str) -> Option<Vec<u8>> {
    // 大小先认扫描线带回来的那份，问不到才去 stat。
    let len = crate::cache::file_stamp(path)
        .map(|(l, _)| l)
        .or_else(|| std::fs::metadata(path).ok().map(|m| m.len()))?;
    if len > MEM_DECODE_MAX {
        return None;
    }
    let mut f = std::fs::File::open(path).ok()?;
    let mut v = Vec::with_capacity(len as usize);
    std::io::Read::read_to_end(&mut f, &mut v).ok()?;
    Some(v)
}

/// 只走 WIC 的那条路，给对比测量当基线用。
/// WIC 从文件名解码是按 4 KB 小缓冲往盘上读的：112 MB 的 BMP 在机械盘上要 4.7 秒，
/// 换成顺序 read 只要 0.45 秒，而解码本身只要 0.05 秒。所以先整份读进内存再交给
/// WIC，内存流解不开（个别第三方解码器不认）就退回文件名直读。
pub fn make_wic(path: &str, bw: u32, bh: u32) -> Result<Thumb> {
    let factory = FACTORY.with(|f| f.clone());
    if let Some(bytes) = read_all(path) {
        if let Ok(t) = make_wic_mem(&factory, &bytes, bw, bh) {
            return Ok(t);
        }
    }
    unsafe {
        let decoder = factory.CreateDecoderFromFilename(
            &HSTRING::from(path),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )?;
        let frame = decoder.GetFrame(0)?;
        crate::dec::source_to_box(&factory, &frame, bw, bh).map(|img| Thumb {
            img,
            from_preview: false,
        })
    }
}

fn make_wic_mem(
    factory: &IWICImagingFactory,
    bytes: &[u8],
    bw: u32,
    bh: u32,
) -> Result<Thumb> {
    unsafe {
        let stream = factory.CreateStream()?;
        stream.InitializeFromMemory(bytes)?;
        let decoder = factory.CreateDecoderFromStream(
            &stream,
            std::ptr::null(),
            WICDecodeMetadataCacheOnDemand,
        )?;
        let frame = decoder.GetFrame(0)?;
        crate::dec::source_to_box(factory, &frame, bw, bh).map(|img| Thumb {
            img,
            from_preview: false,
        })
    }
}

/// 档内预览开出来的一帧，连同它的数据来源。WIC 的内存流只借用不复制，
/// 所以这块字节（和读它时占的内存坑位）必须跟帧一起活到像素拷完。
struct Embedded {
    factory: IWICImagingFactory,
    frame: IWICBitmapFrameDecode,
    _bytes: Vec<u8>,
    _permit: Option<Permit>,
}

/// 档内自带预览开成一个 WIC 帧。格式不对、没有预览、或预览最大边还短于
/// `min_short` 返回 None。门槛由各调用方自己定：缩略图要求够大，
/// 看图第一帧只求别是 32px 图标，糊一点也比空白强。
/// `head` 是调用方一次开档拿回来的头，预览段就从它里找。
fn embedded_frame(path: &str, min_short: u32, head: &[u8]) -> Option<Embedded> {
    let raw = preview::is_raw(path);
    if !(raw || preview::has_preview(path)) {
        return None;
    }
    // RAW 没有预览段索引，只能整档扫字节，几十 MB 起跳，和大图解码共用两槽令牌。
    let permit = if raw && big_file(path) { big_permit() } else { None };
    let bytes = if raw {
        preview::raw_preview(path)
    } else {
        preview::embedded_bytes_at(path, head)
    };
    let bytes = bytes?;
    let factory = FACTORY.with(|f| f.clone());
    unsafe {
        let stream = factory.CreateStream().ok()?;
        stream.InitializeFromMemory(&bytes).ok()?;
        let decoder = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let (mut pw, mut ph) = (0u32, 0u32);
        frame.GetSize(&mut pw, &mut ph).ok()?;
        if (pw.max(ph) as usize) < min_short as usize {
            return None;
        }
        Some(Embedded {
            factory,
            frame,
            _bytes: bytes,
            _permit: permit,
        })
    }
}

/// 看图第一帧：只吃档内预览，零全尺寸解码。JPEG 巨型档这条是 1ms 出图。
pub fn embedded_view(path: &str, bw: u32, bh: u32) -> Option<View> {
    let head = preview::read_head(path, preview::HEAD)?;
    let e = embedded_frame(path, 64, &head)?;
    let (mut nw, mut nh) = (0u32, 0u32);
    unsafe { e.frame.GetSize(&mut nw, &mut nh).ok()? };
    let (mut w, mut h, mut px) = crate::dec::source_to_box_bgra(&e.factory, &e.frame, bw, bh).ok()?;
    let o = preview::orient_head(&head);
    crate::dec::orient(&mut px, &mut w, &mut h, o);
    let (nw, nh) = if o >= 5 { (nh, nw) } else { (nw, nh) };
    Some(View { w, h, nw, nh, px })
}

/// 有档内预览就直接用，省掉整张解码。预览撑不满目标框、或预览段解不出像素
/// （建得出帧、CopyPixels 失败的坏预览）都返回 None，让调用方回落老实解码。
/// PSD 单独放宽：Max 写进档里的预览长边一律不超过 160，而合成图整幅几百 MB，
/// 为两百上下的格位去解它要几百毫秒、还要占住"大文件只许两路"的名额；
/// 实测同一张 PSD 两种来路的缩略图拿去搜同场景的导出图最多差 16 位（认亲线 40），
/// 所以小中格位直接用预览。但放大过 1.5 倍就不干了——418×288 那种大格位
/// 铺一张 160 的小图是糊，不是降取样档次，那种仍旧整幅解。
fn from_embedded(path: &str, bw: u32, bh: u32, head: &[u8]) -> Option<Thumb> {
    let psd = preview::is_psd(path);
    let min_short = if psd { 0 } else { bw.min(bh) };
    let e = embedded_frame(path, min_short, head)?;
    let img = crate::dec::source_to_box(&e.factory, &e.frame, bw, bh).ok()?;
    if psd && (bw.max(bh) as f64) > 1.5 * (img.w.max(img.h) as f64) {
        return None;
    }
    Some(Thumb {
        img,
        from_preview: true,
    })
}

/// 解 PSD 合成图并缩到目标框，返回 (原图宽, 原图高, 出图宽, 出图高, BGRA)。
/// 非 PSD、或合成图不在支持表里（灰度/索引/16 位以上/超大）返回 None。
/// 那份几十上百 MB 的合成图缓冲在这个函数里就随 `bgra` 一起释放，往外只交缩好的，
/// 所以令牌要占到这里为止——不然八个 worker 一人一份合成图，一屏就是七八百 MB。
fn psd_scaled(path: &str, bw: u32, bh: u32) -> Option<(u32, u32, u32, u32, Vec<u8>)> {
    if !preview::is_psd(path) {
        return None;
    }
    let _p = big_permit()?;
    let (sw, sh, bgra) = crate::psd::decode(path)?;
    let (bw, bh) = if bw == 0 || bh == 0 { (sw, sh) } else { (bw, bh) };
    let factory = FACTORY.with(|f| f.clone());
    unsafe {
        let bmp = factory
            .CreateBitmapFromMemory(sw, sh, &GUID_WICPixelFormat32bppBGRA, sw * 4, &bgra)
            .ok()?;
        // WIC 把像素抄进自己的位图了，这份先撒手，别让两份 111 MB 同时活着。
        drop(bgra);
        let (w, h, px) = crate::dec::source_to_box_bgra(&factory, &bmp, bw, bh).ok()?;
        Some((sw, sh, w, h, px))
    }
}

fn from_psd(path: &str, bw: u32, bh: u32) -> Option<Result<Thumb>> {
    let (_, _, w, h, bgra) = psd_scaled(path, bw, bh)?;
    Some(Ok(Thumb {
        img: Rgba {
            w,
            h,
            px: crate::dec::bgra_to_rgba(&bgra, w * 4, w, h),
        },
        from_preview: false,
    }))
}

/// 看图这条线的 PSD 档。合成图没有方向标记（`orientation` 对它恒为 1），
/// 所以这条不再走摆正，省一次开文件。
fn psd_view(path: &str, bw: u32, bh: u32) -> Option<View> {
    let (nw, nh, w, h, px) = psd_scaled(path, bw, bh)?;
    Some(View { w, h, nw, nh, px })
}

/// 打开文件头读尺寸和位深，不解像素。位深返回 0 表示未知，界面改显示格式名。
/// 尺寸是摆正之后的口径，和出图一致。
pub fn open_meta(path: &str) -> Option<(u32, u32, u32)> {
    let (w, h) = open_size(path).ok()?;
    let lower = path.to_ascii_lowercase();
    let bpp = if lower.ends_with(".jpg") || lower.ends_with(".jpeg") || lower.ends_with(".jpe") {
        24
    } else {
        0
    };
    Some((w, h, bpp))
}

/// 原图宽高，摆正之后的口径：查看器拿它算盒子，所以必须是屏幕上那个方向。
/// 先读文件头嗅，认不出再开解码器。
pub fn open_size(path: &str) -> Result<(u32, u32)> {
    let (sniffed, o) = preview::sniff_orient(path);
    let (w, h) = match sniffed {
        Some(v) => v,
        // WIC 不认的格式（hdr / exr）尺寸只能问各自解码头。
        None => match wic_size(path) {
            Ok(v) => v,
            Err(e) => {
                if is_hdr(path) {
                    crate::hdr::size(path).ok_or(e)?
                } else {
                    image::image_dimensions(path).map_err(|_| e)?
                }
            }
        },
    };
    Ok(if o >= 5 { (h, w) } else { (w, h) })
}

/// 只开文件读存储尺寸，不解像素，也不管方向。用来量"打开"这一步的开销。
pub fn wic_size(path: &str) -> Result<(u32, u32)> {
    unsafe {
        let factory = FACTORY.with(|f| f.clone());
        let decoder = factory.CreateDecoderFromFilename(
            &HSTRING::from(path),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )?;
        let frame = decoder.GetFrame(0)?;
        let (mut nw, mut nh) = (0u32, 0u32);
        frame.GetSize(&mut nw, &mut nh)?;
        Ok((nw, nh))
    }
}

/// 看图用：一律真解码，绝不走内嵌预览。bw/bh 传 0 表示按原图尺寸出图。
pub fn decode_view(path: &str, bw: u32, bh: u32) -> Result<View> {
    decode_view_mode(path, bw, bh, None)
}

/// JPEG 的 DCT 降档：扫描数据照样整份读，但 IDCT 只做 1/2、1/4、1/8 里的一档。
/// 这条只给"全解要几百毫秒以上"的大图兜底用——实测 7~8 MP 上它比 WIC 全解还慢
/// 一倍多（61 毫秒对 28 毫秒），那种尺寸该走全解；可一旦到了 20 MP 以上，
/// 全解要三百毫秒起，滚轮一路拨过去时没有它就整屏空着。
/// 没档可降（1/2 档盖不住目标）或不是 JPEG 就返回 None。
pub fn decode_tier(path: &str, bw: u32, bh: u32) -> Option<View> {
    if !crate::screen::has_tier(path) {
        return None;
    }
    let f = std::fs::File::open(path).ok()?;
    let mut d = jpeg_decoder::Decoder::new(std::io::BufReader::new(f));
    d.read_info().ok()?;
    let info = d.info()?;
    let (sw, sh) = (info.width as u32, info.height as u32);
    if sw == 0 || sh == 0 {
        return None;
    }
    // 摆正之后的口径才和画布盒子对得上
    let o = preview::orientation(path);
    let (nw, nh) = if o >= 5 { (sh, sw) } else { (sw, sh) };
    let (tw, th) = crate::dec::fit(nw, nh, bw, bh);
    // 档位的算法抄 jpeg-decoder 的 choose_idct_size：output = len * idct / 8。
    let scaled = |len: u32, idct: u32| ((len * idct - 1) / 8 + 1);
    // 请求值给目标的九成：DCT 档是 1/8、1/4、1/2 跳着来的，差一格就贵一倍，
    // 输出比目标小一成再拉上来，肉眼看不出来。
    let rw = tw * 9 / 10;
    let rh = th * 9 / 10;
    if scaled(nw, 4) < rw && scaled(nh, 4) < rh {
        return None;
    }
    let (w, h) = d
        .scale(
            rw.max(1).min(u16::MAX as u32) as u16,
            rh.max(1).min(u16::MAX as u32) as u16,
        )
        .ok()?;
    let (mut w, mut h) = (w as u32, h as u32);
    if w == 0 || h == 0 {
        return None;
    }
    let buf = d.decode().ok()?;
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => {
            if buf.len() < (w * h * 3) as usize {
                return None;
            }
            for p in buf.chunks_exact(3) {
                px.extend_from_slice(&[p[2], p[1], p[0], 0xFF]);
            }
        }
        jpeg_decoder::PixelFormat::L8 => {
            if buf.len() < (w * h) as usize {
                return None;
            }
            for &v in &buf[..(w * h) as usize] {
                px.extend_from_slice(&[v, v, v, 0xFF]);
            }
        }
        // CMYK、16 位灰度都很少见，交给 WIC 那条去解
        _ => return None,
    }
    crate::dec::orient(&mut px, &mut w, &mut h, o);
    Some(View {
        w,
        h,
        nw,
        nh,
        px,
    })
}

/// 同上，但可以指定缩放插值模式。
pub fn decode_view_mode(
    path: &str,
    bw: u32,
    bh: u32,
    mode: Option<WICBitmapInterpolationMode>,
) -> Result<View> {
    if let Some(v) = psd_view(path, bw, bh) {
        return Ok(v);
    }
    let wic = unsafe { wic_view(path, bw, bh, mode) };
    match wic {
        Ok(v) => Ok(v),
        // 和缩略图同一条退路：WIC 不认 hdr / exr，交给 image 库。
        Err(e) => image_lib_view(path, bw, bh).map_or(Err(e), Ok),
    }
}

unsafe fn wic_view(
    path: &str,
    bw: u32,
    bh: u32,
    mode: Option<WICBitmapInterpolationMode>,
) -> Result<View> {
    unsafe {
        let factory = FACTORY.with(|f| f.clone());
        let decoder = factory.CreateDecoderFromFilename(
            &HSTRING::from(path),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )?;
        let frame = decoder.GetFrame(0)?;
        let (mut nw, mut nh) = (0u32, 0u32);
        frame.GetSize(&mut nw, &mut nh)?;
        let (bw, bh) = if bw == 0 || bh == 0 { (nw, nh) } else { (bw, bh) };
        let (mut w, mut h, mut px) =
            crate::dec::source_to_box_bgra_mode(&factory, &frame, bw, bh, mode)?;
        let o = preview::orientation(path);
        crate::dec::orient(&mut px, &mut w, &mut h, o);
        let (nw, nh) = if o >= 5 { (nh, nw) } else { (nw, nh) };
        Ok(View {
            w,
            h,
            nw,
            nh,
            px,
        })
    }
}

/// 超大图放大时补的那一层清晰区：只解屏上这一块，1:1 不缩放。
/// 只走 WIC——自写的 hdr/exr/psd 解析器没有局部解码能力，返回 None
/// 就是"这张没有清晰层"，查看器继续用封顶帧。
/// 带 EXIF 方向标记的也跳过：那块矩形是按摆正后的坐标算的，没摆正会对不上。
pub fn decode_region(path: &str, x: u32, y: u32, w: u32, h: u32) -> Option<View> {
    if preview::orientation(path) > 1 {
        return None;
    }
    unsafe {
        let factory = FACTORY.with(|f| f.clone());
        let decoder = factory.CreateDecoderFromFilename(
            &HSTRING::from(path),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )
        .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let (mut nw, mut nh) = (0u32, 0u32);
        frame.GetSize(&mut nw, &mut nh).ok()?;
        let (x, y) = (x.min(nw), y.min(nh));
        let rc = WICRect {
            X: x as i32,
            Y: y as i32,
            Width: w.min(nw - x).max(1) as i32,
            Height: h.min(nh - y).max(1) as i32,
        };
        let (rw, rh, px) = crate::dec::source_to_region_bgra(&factory, &frame, &rc).ok()?;
        Some(View {
            w: rw,
            h: rh,
            nw,
            nh,
            px,
        })
    }
}

/// 大图查看的 image 库退路：解全图、缩到画布尺寸、色调映射，再换成 BGRA。
fn image_lib_view(path: &str, bw: u32, bh: u32) -> Option<View> {
    if is_hdr(path) {
        // 图有多大解多大：放大看细节时按 4096 封顶，整屏就一直是拉伸出来的。
        let (nw, nh) = crate::hdr::size(path).unwrap_or((0, 0));
        let (bw, bh) = if bw == 0 || bh == 0 {
            (if nw > 0 { nw } else { 4096 }, if nh > 0 { nh } else { 4096 })
        } else {
            (bw, bh)
        };
        if let Some(mut img) = crate::hdr::decode(path, bw, bh) {
            let (w, h) = (img.w, img.h);
            // View 的像素是 BGRA，hdr::decode 给的是 RGBA。
            for p in img.px.chunks_exact_mut(4) {
                p.swap(0, 2);
            }
            // 状态栏和缩放比例仍要原始尺寸。
            let (nw, nh) = if nw > 0 { (nw, nh) } else { (w, h) };
            return Some(View {
                w,
                h,
                nw,
                nh,
                px: img.px,
            });
        }
    }
    let img = image_lib_decode(path)?;
    let (nw, nh) = (img.width(), img.height());
    let (tw, th) = if bw == 0 || bh == 0 {
        (nw, nh)
    } else {
        crate::dec::fit(nw, nh, bw, bh)
    };
    let mut px = fit_image(img, tw, th);
    // View 的像素是 BGRA，tone_map / into_rgba8 给的是 RGBA。
    for p in px.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
    Some(View {
        w: tw,
        h: th,
        nw,
        nh,
        px,
    })
}
