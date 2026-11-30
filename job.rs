use std::sync::{Condvar, Mutex, OnceLock};
use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::core::{HSTRING, Result};

use crate::Rgba;
use crate::Thumb;
use crate::View;
use crate::preview;

pub fn init_com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

/// 解码线程统一栈：LibRaw 是 C/C++ 递归解析器，Rust 捕获不到 C 栈溢出
/// （Minolta A2.MRW / Leica M8.DNG 就是这么把 1 MB 默认栈撑爆的）。
/// 所有后台解码、显影、批量转换线程都从这里起，不要再直接 std::thread::spawn。
pub const DECODE_STACK: usize = 16 * 1024 * 1024;

pub fn spawn_decode<F, T>(f: F) -> std::thread::JoinHandle<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    std::thread::Builder::new()
        .stack_size(DECODE_STACK)
        .spawn(f)
        .expect("创建解码线程失败")
}

thread_local! {
    static FACTORY: IWICImagingFactory = unsafe {
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
            .expect("WIC imaging factory")
    };
}

/// 现行口径的合规成品：**必有一边贴齐框边（±1），另一边只多不少**。
/// 这条快筛不只盯「一边贴齐、另一边缩水」的旧内接——PSD 的档内预览直出
/// （160×120、125×125 这类）两边都不贴框，同样要认出来重做，否则改了生成
/// 口径也只在没缓存的新图上生效。判错只是多读一次原图头，`stale_fit` 会按
/// 原图重算期望尺寸确证，所以原图本身就比框小、保持原尺寸的那批小贴图
/// （160×107 这类）不会被误伤。
fn maybe_old_contain(img: &Rgba, bw: u32, bh: u32) -> bool {
    let near_w = (img.w as i64 - bw as i64).abs() <= 1;
    let near_h = (img.h as i64 - bh as i64).abs() <= 1;
    let ok = (near_w && img.h + 1 >= bh) || (near_h && img.w + 1 >= bw);
    !ok
}

/// 这条缓存是不是旧口径剩下的：不猜尺寸，按现行 `fit_cover` 重算这张原图
/// 该有的成品尺寸，对不上才算旧。只有 `maybe_old_contain` 筛出来的才调。
fn stale_fit(path: &str, bw: u32, bh: u32, img: &Rgba) -> bool {
    let Ok((nw, nh)) = open_size(path) else {
        return false;
    };
    let (dw, dh) = crate::dec::fit_cover(nw, nh, bw, bh);
    (dw as i64 - img.w as i64).abs() > 1 || (dh as i64 - img.h as i64).abs() > 1
}

/// 一张图是不是占位灰块（`placeholder` 那组固定色 56/60/68、不透明）。
/// 抽样看几百个点就够：真照片不可能整片都是这组值。
fn is_placeholder(img: &Rgba) -> bool {
    let n = img.px.len() / 4;
    if n == 0 {
        return false;
    }
    let step = (n / 400).max(1);
    let mut i = 0usize;
    while i < n {
        let o = i * 4;
        if o + 3 >= img.px.len() {
            break;
        }
        // 缓存里那份是 JPEG 重编码过的，平坦灰也会漂一两级，按 ±4 认。
        let near = |v: u8, t: u8| (v as i16 - t as i16).abs() <= 4;
        if !near(img.px[o], 56) || !near(img.px[o + 1], 60) || !near(img.px[o + 2], 68) {
            return false;
        }
        i += step;
    }
    true
}

/// 本进程里已经为哪几张「缓存里的旧账」重解过（占位灰块、DNG 里那张别的画）。
/// 重解一次还是老样子就先记下来，别每刷一次界面又解一遍；下次启动再试。
static PH_TRIED: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();

fn ph_retry(path: &str, bw: u32, bh: u32) -> bool {
    let key = format!("{bw}x{bh}|{path}");
    let slot = PH_TRIED.get_or_init(|| Mutex::new(std::collections::HashSet::new()));
    match slot.lock() {
        Ok(mut m) => {
            if m.len() > 4096 {
                m.clear();
            }
            m.insert(key)
        }
        Err(_) => true,
    }
}

/// 这张 DNG 是不是 Ricoh **GXR** 拍的？
///
/// 只有 GXR 需要绕开"扫字节取最大 JPEG"：它的 SubIFD 里塞的是 640×480 测试条纹，
/// 不是原图那幅画；IFD0 那张 160×120 才是相机给的真预览。GR 的容器布局一模一样，
/// 但那张 640×480 就是真预览，老路没问题——所以按机型区别对待（2026-11-30 用户定）。
fn dng_gxr(path: &str) -> bool {
    preview::dng_model(path).is_some_and(|m| m.to_ascii_uppercase().contains("GXR"))
}

pub fn make(path: &str, bw: u32, bh: u32) -> Result<Thumb> {
    // 命中缓存：只解一张几十 KB 的小 JPEG，原图连文件都不打开，只 stat 一次。
    // 缓存里的像素是摆正过的，所以这条线不再读方向。
    if let Some((img, has_fp)) = crate::cache::lookup_full(path, bw, bh) {
        // 占位灰块是「上次没出图」留下的账，不是成品：GPR 以前只给灰块、X3F 走自写
        // 预览、CRW 也补了显影兜底，口径变了之后旧灰块一入库就永远命中，改也改不动。
        // 认出灰块就绕过缓存重解一次、覆盖同键；还出不来本进程不再重复试（坏档别
        // 每刷一次界面就再拖一遍盘）。
        // 另一笔旧账：DNG 的 IFD0 预览太小（GXR 160×120）时，老口径会拿 SubIFD 里那张
        // 别的画（640×480 测试条纹）当缩略图，缓存里存的根本不是原图那幅。这类档也
        // 重解一次（现在会走低精度显影），同样每进程一次。
        if preview::is_raw(path)
            && ph_retry(path, bw, bh)
            && (is_placeholder(&img) || dng_gxr(path))
        {
            let t = match tier_thumb(path, bw, bh) {
                Some(t) => t,
                None => decode(path, bw, bh)?,
            };
            stash(path, bw, bh, &t.img, true);
            return Ok(t);
        }
        // 生成口径从「内接」换成「短边贴齐、长边保留」，但档位 key 没变（也不许变：
        // 全软件只有一档）。旧记录里那批内接图照样会命中，认出来就重解一次覆盖同键，
        // JPEG 和指纹一起重写（`stash(force)`），浏览到哪张修到哪张，不清库不换档。
        if maybe_old_contain(&img, bw, bh) && stale_fit(path, bw, bh, &img) {
            let t = match tier_thumb(path, bw, bh) {
                Some(t) => t,
                None => decode(path, bw, bh)?,
            };
            stash(path, bw, bh, &t.img, true);
            return Ok(t);
        }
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
    // 缩略图档按短边贴齐、长边保留算目标尺寸（裁只在显示层做），短边恒够指纹线。
    let (dw, dh) = crate::dec::fit_cover(nw, nh, bw, bh);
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

/// 大图/预览专用：**只读原图解码，绝不往缩略图库写任何数据**。
/// 长边不超过 `long` 的完整等比图（内接、不裁），给从绳上摘下来的悬浮图用：
/// 绳上挂的是 (226,156) 缩略图，摘下来就该换成这一张能缩放的大图。
pub fn open_long(path: &str, long: u32) -> Result<Thumb> {
    // 盒子按「摆正后」算，和 `decode_buf` 的契约一致（换向收在那边，喂解码器之前
    // 已经换回存储方向）。早先这里反过来直接喂存储宽高，是因为解码那侧不换向：
    // 按摆正口径算会被 WIC 再收一次 fit，长边短一截，摘下来的悬浮图追着取档就
    // 卡在原地白解。补丁撤进 `decode_buf` 之后，两边都按屏幕方向说话。
    let (nw, nh) = open_size(path).unwrap_or((long, long));
    // SVG 是矢量：24×24 viewBox 的图标也按长边 `long` 栅格化，放大看才不糊。
    let (tw, th) = crate::svg::fit_in(path, nw, nh, long, long);
    decode_to(path, tw, th)
}

/// 右格预览专用：宽度贴到 `w`（不超过预览窗宽，小图不放大），**高度按原图比例
/// 不设上限**，整张完整显示、不裁。同样只读不写主缩略图库。
pub fn open_width(path: &str, w: u32) -> Result<Thumb> {
    let (nw, nh) = open_size(path).unwrap_or((w, w));
    // 位图小图不放大；SVG 是矢量，按窗宽栅格化才清楚（见 `svg::fit_width`）。
    let (tw, th) = crate::svg::fit_width(path, nw, nh, w);
    decode_to(path, tw, th)
}

/// 小档一次开档的上限（2026-11-13 22:10 定）。
///
/// 老路出这一张图要开四次文件：`sniff_orient` 的 4KB（嗅不到再来 64KB）、
/// `decode_to` 的 256KB 找内嵌预览、`make_wic` → `read_all` 整份解码。机械盘上
/// 贵的不是带宽，是每次 open 的定位；340KB 的图为此白付两遍寻道。
///
/// 现在小档只开一次：先读头（256KB，正是老路本来就要读的那一截）——
/// 内嵌预览够用就到此为止，一个字节都不多读；预览撑不满、必须整幅解码时，
/// 才把剩下的补进同一个缓冲。两种情况都少一次 open，**字节数一点没多**。
///
/// 线画在 1MB：再大的档常带 320×240 起步的预览，读 256KB 就出图，本来就不亏；
/// 而小档的预览多是 160×120，撑不满 226×156，那截头读回来是白读。
pub const SINGLE_READ_MAX: u64 = 1024 * 1024;

/// RAW 真解码开关（rawler 显影，见 [`rawdev`]）。存 HKCU 界面偏好（RawDecode，默认开），
/// 环境变量 `XSEE_RAW=0|1` 在场时优先。开关在色彩管理页（bin/colorgui.rs）。
pub const RAW_DECODE_PREF: &str = "RawDecode";

static RAWDEV: std::sync::Mutex<Option<(bool, std::time::Instant)>> = std::sync::Mutex::new(None);

/// 环境变量正在盖着界面设置吗（`XSEE_RAW`）。
pub fn raw_env_forcing() -> bool {
    std::env::var("XSEE_RAW").is_ok()
}

/// 现读一遍开关，不吃缓存（界面显示用）。
pub fn raw_dev_now() -> bool {
    match std::env::var("XSEE_RAW").ok().as_deref() {
        Some("0") => false,
        Some("1") => true,
        _ => crate::theme::ui_num(RAW_DECODE_PREF, 1) != 0,
    }
}

/// 解码线程每张 RAW 都要问一次，但不许每张都开注册表：一秒节流，和屏档同一个做法。
pub fn raw_dev_on() -> bool {
    if let Ok(v) = std::env::var("XSEE_RAW") {
        return v != "0";
    }
    let mut g = RAWDEV.lock().unwrap();
    if let Some((v, at)) = g.as_ref() {
        if at.elapsed().as_millis() < 1000 {
            return *v;
        }
    }
    let v = crate::theme::ui_num(RAW_DECODE_PREF, 1) != 0;
    *g = Some((v, std::time::Instant::now()));
    v
}

/// 写开关并让解码线程立刻跟上。环境变量在场时它仍然优先，界面会照实说。
pub fn raw_dev_set(v: bool) {
    crate::theme::ui_put_num(RAW_DECODE_PREF, v as u32);
    *RAWDEV.lock().unwrap() = Some((v, std::time::Instant::now()));
}

/// 扫字节找到的机内预览，最长边低于这个就当没找到（图标级的不要）。
/// 老 Nikon 的 160×120 在线上，铺 226 是糊一点，但比灰块强。
const RAW_EMBED_MIN: u32 = 96;

/// 机内预览长边低于这个数就值得怀疑：先跟原图尺寸比一眼，只有原图零头时
/// 不再拿它当缩略图（见 `from_embedded`）。门槛压到 1024 是为了常见的
/// 半尺寸预览（6000 的档配 3000 的预览）不触发这次额外的尺寸查询。
const RAW_PREVIEW_DOUBT: u32 = 1024;

/// 机内预览是不是**原图那幅画**——比的是**长宽比**，不是像素多少。
///
/// 早先按"长边至少到原图四分之一"判，两头都出事：
/// ① Sony SRF 那张 640×480 的合法预览只有原图 1/5，被挡掉，缩略图变灰块；
/// ② 反过来，DNG 里那段 252×378 的无损 JPEG（raw 数据，不是预览）尺寸够，
///    却被当成预览。
/// 换一幅画最容易露馅的就是比例：GXR 那张彩条是 4:3 的 640×480，原图是
/// 3:4 的 2736×3648，比例一对比就露。差 4% 以内当同一幅画（各家的预览
/// 常按整像素抹掉一两行，比例不会严丝合缝）。
///
/// 基准只认 rawler 的成图尺寸，**不认 `open_size`**：后者会退到嗅探/WIC，
/// 拿到的可能正是这张小预览自己的尺寸，一比自己永远"够格"，判据就废了。
/// rawler 根本没收录的机型（3FR / X3F / P40+）量不出成图尺寸——这时这份
/// 预览就是唯一能看的画，拿它出图也强过灰块。
fn preview_represents_raw(path: &str, pw: u32, ph: u32) -> bool {
    let Some((nw, nh)) = crate::rawdev::pixel_size(path) else {
        return true;
    };
    if pw == 0 || ph == 0 || nw == 0 || nh == 0 {
        return true;
    }
    let a = pw as f64 / ph as f64;
    let b = nw as f64 / nh as f64;
    // 差一次 90° 也算同一幅画：预览是摆正后的（v.w/v.h），rawler 的 crop 是
    // 存储方向，竖拍档两边正好反过来（D700 那张 2832×4256 对 4256×2832）。
    let near = |x: f64, y: f64| ((x - y) / y).abs() <= 0.04;
    near(a, b) || near(a, 1.0 / b)
}

/// 缩略图档专用：按固定 (226,156) 「短边贴齐、长边完整保留」算目标尺寸，
/// 裁长边只在显示层做，缓存里这张永远是完整的等比图。短边贴齐是为了保住
/// `sim::MIN_SIDE` 那条指纹最小像素线；`fit_cover` 把 s 钳在 1 以内只是不把比框
/// 还小的原图凭空放大造像素，显示层「卡片变大时缩略图等比放大适配新框」另说。
/// 这条线出完图由 `make` 入库，别的口径不许借用。
/// 诊断口：按缩略图口径完整出一张，**不入库、不写盘**（写库在 `remake` 里）。
/// 正式出图请走 `remake`；这里只给 `verify thumb` 用，看某一档到底出不出得来。
pub fn decode(path: &str, bw: u32, bh: u32) -> Result<Thumb> {
    // 小档先只读头，尺寸也从这一截里嗅；像素要不要再补，交给 decode_buf 按
    // 「预览够不够用」现场定。读不到（超大档、打开失败）就退回老路。
    if let Some((buf, full)) = small_head(path) {
        let (tw, th) = match size_from_bytes(&buf, path) {
            // SVG 走矢量口径：小 viewBox 也按缩略图框放大栅格化（见 `svg::fit_box`）。
            Some((nw, nh)) => crate::svg::fit_box(path, nw, nh, bw, bh),
            None => (bw, bh),
        };
        return decode_buf(path, tw, th, Some(buf), full);
    }
    // 大档（> `SINGLE_READ_MAX`）这条拿不到头，尺寸只能单问。RAW 容器里
    // CR3 / RW2 是 WIC 不认的，`open_size` 直接失败，必须再给一级机内预览尺寸，
    // 否则 3:2 的档被硬塞进 226×156。
    let (tw, th) = match open_size(path).ok().or_else(|| raw_size(path)) {
        Some((nw, nh)) => crate::svg::fit_box(path, nw, nh, bw, bh),
        None => (bw, bh),
    };
    decode_to(path, tw, th)
}

/// 只解到明确的 (tw, th)，不查缓存、不写缓存。缩略图、悬浮图、右格预览三条线
/// 共用这一段解码，差别只在各自怎么算目标尺寸、以及 `make` 会不会把成品入库。
fn decode_to(path: &str, tw: u32, th: u32) -> Result<Thumb> {
    decode_buf(path, tw, th, None, false)
}

/// `decode_to` 的主体。`pre` 是「这次已经读进内存的字节」：给了就不再为预览和方向
/// 开文件；`pre_full` 说明它是不是整份文件——不是的话，等到真要整幅解码时再补。
fn decode_buf(
    path: &str,
    tw: u32,
    th: u32,
    pre: Option<Vec<u8>>,
    pre_full: bool,
) -> Result<Thumb> {
    // 换成 image 的 inflate 试过：只解压快 1.4~2.4 倍，但整张位图要落到我们自己的堆
    // （44MP 峰值 350MB）且 16 位上慢 7 倍，端到端持平，所以仍旧只走 WIC。
    // 档内预览坏掉不能把整张图判死：内嵌段解不动就回落到老实开原图。
    // （xmppmax_v1_10_1_5_g.jpg 正是这种：内嵌那段报 0x88982F61，原图 WIC 全解 243ms 好好的。）
    // 一次开档拿回来的头，档内预览和方向两件事都从它读；整幅解码那条要读全文件，
    // 只能再开一次，但不再为"问个方向"单独开第三趟。
    // 只有本来就要看档内预览的格式才读这一截：PNG、TIFF、BMP 这些没预览也没方向，
    // 给它们读 256KB 头纯属白花一次盘。
    let small = pre.is_some();
    let (mut buf, mut full) = match pre {
        Some(b) => (b, pre_full),
        None => {
            let b = if preview::has_preview(path) || preview::is_raw(path) {
                preview::read_head(path, preview::HEAD).unwrap_or_default()
            } else {
                Vec::new()
            };
            (b, false)
        }
    };
    // 目标框 (tw, th) 一律是「摆正后」的尺寸（调用方都在屏幕方向里算）。可 WIC 缩放、
    // 内嵌预览的 `source_to_exact`、rawler 显影出来的像素，全都在**存储方向**里动手；
    // 竖拍档（EXIF o>=5）必须把这对尺寸换回存储方向再喂，否则会先被非等比拉伸、
    // 末尾 `orient` 再转 90°，成品比例整个反过来。`open_long` 早先就是踩了这个坑。
    let o = orient_buf(path, &buf);
    let (dtw, dth) = if o >= 5 { (th, tw) } else { (tw, th) };
    // 预览段自己可能已经是正立的（Phase One IIQ），那它就不该再跟着主 raw 转。
    let po = if preview_upright(path) { 1 } else { o };
    let (ptw, pth) = if po >= 5 { (th, tw) } else { (tw, th) };
    // RAW 的缩略图源顺序（2026-11-30 用户定）：档里自带的预览 → 没有预览才显影
    // （低精度）→ 再不行才占位灰块。DNG 只认 IFD0 那张，避免 SubIFD 里别的画顶上来。
    let (made, oo) = if let Some(t) = from_embedded(path, ptw, pth, &buf) {
        (Ok(t), po)
    } else if let Some(r) = from_psd(path, ptw, pth) {
        // PSD 没有 WIC 解码器，档内预览不存在（或解不出像素）时自己解合成图。
        (r, po)
    } else if let Some(t) = crate::svg::thumb(path, ptw, pth) {
        // SVG：WIC 没有位图解码器，按缩略图口径直接栅格化（见 svg.rs）。
        // 目标尺寸已经是 `svg::fit_box` 算好的矢量口径，不再走后面的缩放。
        (Ok(t), po)
    } else if dng_gxr(path) {
        // Ricoh GXR 的 DNG：SubIFD 里那张 640×480 是测试条纹，系统的 DNG 解码器
        // 恰好挑面积最大的那张，WIC 这条路也不能走。先低精度显影（内容与原图一致、
        // 225 格位也够看）；显影关着或失败才退回 IFD0 那张 160×120 的真预览——软，
        // 但仍是同一幅画。两者都没有才摆占位图。
        let made = develop_thumb(path, dtw, dth)
            .or_else(|| {
                let (w, h, b) = preview::dng_ifd0_bgra(path)?;
                bgra_thumb(w, h, b, dtw, dth)
            })
            .map(|img| Thumb {
                img,
                from_preview: false,
            })
            .ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL));
        (made, o)
    } else {
        // 档内预览撑不满、非得整幅解码：这时候才把剩下的字节补进来（同一份缓冲，
        // 头那截不再重读）。补不动就让下面的 `make_wic` 按文件名去读，跟以前一样。
        // **RAW 不补**：WIC 的内存流没有一家 RAW 解码器认（DNG 是系统扩展按文件名
        // 解的，不走内存流），补进来只是白读几十 MB —— GPR 这类整档 30MB 以上，
        // 读完还是解不出，接着才去显影，等于多花两三百毫秒。
        if small && !full && !preview::is_raw(path) {
            full = grow_to_full(path, &mut buf);
        }
        // 没有可用的档内预览才要开原图，这一步才是内存大户。
        let mut _p = if big_file(path) { big_permit() } else { None };
        // 整份字节在手就直接喂 WIC 的内存流（和 `make_wic` 自己读到的那条路同一条）；
        // 内存流解不开（个别第三方解码器不认）再按文件名解一次，跟以前一样。
        let wic = if full {
            make_wic_mem(&FACTORY.with(|f| f.clone()), &buf, ptw, pth)
                .or_else(|_| make_wic(path, ptw, pth))
        } else {
            make_wic(path, ptw, pth)
        };
        match wic {
            Ok(t) => (Ok(t), po),
            // WIC 不认的格式（hdr / exr 这类）交给 image 库自带的解码器。
            Err(e) => {
                // 8K 级全景全解约 400 MB，比 TIF 那种 800 MB 的大图小一半：
                // 放开两槽令牌让它们八路并行，只有 16K 以上的超大档仍旧两槽。
                if !huge_file(path) {
                    _p.take();
                }
                // WIC 和 image 都不认、档里又没有预览段（GPR / CRW 这类）：按
                // 2026-11-30 用户定的口径，这时候才允许拿**显影结果**当缩略图——
                // 缩略图优先由内嵌预览生成，没有内置预览才有了"解码出来的那张"。
                // 再不行才交回错误摆占位图。
                match from_image_lib(path, ptw, pth) {
                    Some(t) => (Ok(t), po),
                    None => {
                        // 显影是整份档读进内存（24MP 约 100MB 起），令牌得自己再要一张；
                        // 先把上面那张 WIC 的还回去，免得同一个线程占两槽跟别人顶死。
                        drop(_p.take());
                        match develop_thumb(path, dtw, dth) {
                            Some(img) => (
                                Ok(Thumb {
                                    img,
                                    from_preview: false,
                                }),
                                o,
                            ),
                            None => (Err(e), o),
                        }
                    }
                }
            }
        }
    };
    let mut t = match made {
        Ok(t) => t,
        // 真解不开（坏档、系统也缺解码器）也给一张占位图：格子里至少有东西，
        // 不会整块空白。占位图照常入库，下次 has_thumb 直接命中，不重演失败。
        Err(_) => placeholder(dtw, dth),
    };
    crate::dec::orient(&mut t.img.px, &mut t.img.w, &mut t.img.h, oo);
    Ok(t)
}

/// 小档先读头：最多 `HEAD` 字节，文件比这还小就一次读全（`full = true`）。
/// 超过 `SINGLE_READ_MAX` 的档返回 None，走老路；空档、读不够 16 字节也返回 None。
fn small_head(path: &str) -> Option<(Vec<u8>, bool)> {
    // 大小先认扫描线带回来的那份，问不到才去 stat。
    let len = crate::cache::file_stamp(path)
        .map(|(l, _)| l)
        .or_else(|| std::fs::metadata(path).ok().map(|m| m.len()))?;
    if len == 0 || len > SINGLE_READ_MAX {
        return None;
    }
    let buf = preview::read_head(path, (len as usize).min(preview::HEAD))?;
    if buf.len() < 16 {
        return None;
    }
    let full = buf.len() as u64 >= len;
    Some((buf, full))
}

/// 把剩下的字节补进 `buf`（头那截已经在里面，从它的长度处接着读）。
/// 读不动、长度对不上都返回 false，调用方据此走按文件名解码的老路。
fn grow_to_full(path: &str, buf: &mut Vec<u8>) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Some(len) = crate::cache::file_stamp(path).map(|(l, _)| l) else {
        return false;
    };
    if len == 0 || len > SINGLE_READ_MAX || buf.len() as u64 > len {
        return false;
    }
    let Ok(mut f) = crate::fsx::open_read(path) else {
        return false;
    };
    if f.seek(SeekFrom::Start(buf.len() as u64)).is_err() {
        return false;
    }
    // 同 `read_all_max`：补容量也要能失败。补不动就交回按文件名解，不 abort。
    if buf.try_reserve(len as usize - buf.len()).is_err() {
        return false;
    }
    // 一截截补，文件比预期大时不越界、也不再涨容量。
    let mut chunk = [0u8; 256 * 1024];
    while (buf.len() as u64) < len {
        let n = match f.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => return false,
        };
        let room = (len as usize).saturating_sub(buf.len());
        let take = n.min(room);
        buf.extend_from_slice(&chunk[..take]);
    }
    buf.len() as u64 == len
}

/// 尺寸：先按档头嗅（jpg/png/gif/bmp/psd/tiff 都认得），嗅不出来让 WIC 从内存流
/// 报一次，最后才退回开文件问 —— 单次读这条路上绝大多数时候一次盘都不用碰。
/// `bytes` 可能只是头，所以 WIC 那条能省则省：它只读解码器头，不解像素。
fn size_from_bytes(bytes: &[u8], path: &str) -> Option<(u32, u32)> {
    preview::size_of_bytes(bytes)
        .or_else(|| wic_size_mem(bytes))
        // `open_size` 内部已经接了 RAW 那一级（问 rawler 的 crop 框），这里不再重复。
        .or_else(|| open_size(path).ok())
}

/// RAW 尺寸的最后一级：**问 rawler**。
/// CR3 / RW2 / CRW / RAF 这些容器 WIC 一律不认（`0x88982F50` 找不到组件），
/// `sniff_orient` 也只懂 TIFF 家族的 IFD0/SubIFD，两关都过不去就只能拿框尺寸
/// 兜底，3:2 的档被硬塞进 226×156，比例整个歪掉。
/// 不再按容器逐个写解析器——rawler 里面有 200+ 机型的结构表，它给得出
/// `crop_area`（显影最后裁的那个框），实测 8 种容器与显影输出逐个一致。
fn raw_size(path: &str) -> Option<(u32, u32)> {
    if !preview::is_raw(path) {
        return None;
    }
    crate::rawdev::pixel_size(path)
}

/// 从内存流问尺寸：只建解码器读头，不解像素。
fn wic_size_mem(bytes: &[u8]) -> Option<(u32, u32)> {
    unsafe {
        let factory = FACTORY.with(|f| f.clone());
        let stream = factory.CreateStream().ok()?;
        stream.InitializeFromMemory(bytes).ok()?;
        let decoder = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 {
            None
        } else {
            Some((w, h))
        }
    }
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
    let img = match reader.decode() {
        Ok(i) => i,
        // 扩展名不在 image 库的名单里就拒绝解（Hasselblad 的 .3FR 正是 TIFF 外壳、
        // IFD0 存着一张 218×290 的机内预览）：按字节重认一次格式再解。
        Err(_) => {
            let f = crate::fsx::open_read(path).ok()?;
            let mut lim = image::Limits::default();
            lim.max_alloc = Some(4 * 1024 * 1024 * 1024);
            let mut r = image::ImageReader::new(std::io::BufReader::new(f))
                .with_guessed_format()
                .ok()?;
            r.limits(lim);
            r.decode().ok()?
        }
    };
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
            *v = (srgb_encode(i as f32 / 65535.0) * 255.0)
                .round()
                .clamp(0.0, 255.0) as u8;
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
    let p50 = samp.get(samp.len() / 2).copied().unwrap_or(f32::INFINITY);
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
    let guide = guide.unwrap_or_else(|| guide_from(px, stride));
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

struct Permit;

/// 大图令牌闸：`live` 是正在解的张数，上限**每次取令牌时现算**。
struct BigGate {
    live: Mutex<usize>,
    cv: Condvar,
}

fn big_gate() -> &'static BigGate {
    static G: OnceLock<BigGate> = OnceLock::new();
    G.get_or_init(|| BigGate {
        live: Mutex::new(0),
        cv: Condvar::new(),
    })
}

impl Drop for Permit {
    fn drop(&mut self) {
        let g = big_gate();
        let mut n = g.live.lock().unwrap_or_else(|e| e.into_inner());
        *n = n.saturating_sub(1);
        drop(n);
        g.cv.notify_one();
    }
}

/// 大图槽数：按**当前**可用物理内存定，空得多就多放几张一起解。
/// 每张大图全幅位图约 200–400 MB，而整份读盘的上限已经到 512 MB——
/// 这个数必须现算：开软件时内存宽裕、后来被别的程序吃掉（三维/渲染软件）时，
/// 槽数要跟着收。定死第一次那个数，机器一紧张就会把一屏大图顶成十几个 GB，
/// 再大的 `Vec` 分配失败在 Rust 里是直接 abort（没有 panic 日志，进程瞬退）。
fn big_slots() -> usize {
    unsafe {
        let mut m = windows::Win32::System::SystemInformation::MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<
                windows::Win32::System::SystemInformation::MEMORYSTATUSEX,
            >() as u32,
            ..Default::default()
        };
        if windows::Win32::System::SystemInformation::GlobalMemoryStatusEx(&mut m).is_ok() {
            let gb = m.ullAvailPhys / (1024 * 1024 * 1024);
            if gb >= 16 {
                return 6;
            }
            if gb >= 8 {
                return 4;
            }
            if gb >= 4 {
                return 2;
            }
            return 1;
        }
    }
    2
}

/// 大图令牌：同时最多 `big_slots()` 张大图在解，多出来的 worker 在这儿停着等，
/// 不占 CPU。可用内存一少，上限当场收，不把一屏图顶成几个 GB。
fn big_permit() -> Option<Permit> {
    let g = big_gate();
    let mut n = g.live.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if *n < big_slots() {
            *n += 1;
            return Some(Permit);
        }
        n = g.cv.wait(n).unwrap_or_else(|e| e.into_inner());
    }
}

/// 整份读进内存的上限。超过的（全尺寸 TIF 那种几百 MB 起的）还是让 WIC 直读。
/// 512 MB：WIC 按文件名是 4 KB 小缓冲读盘，机械盘上 233 MB 的 PNG 光读就要十几秒，
/// 顺序大块读只要一两秒；峰值内存由 `big_permit` 的槽数兜住。
const MEM_DECODE_MAX: u64 = 512 * 1024 * 1024;

fn read_all(path: &str) -> Option<Vec<u8>> {
    read_all_max(path, MEM_DECODE_MAX)
}

/// 同 `read_all`，但上限由调用方给：看图线放宽到 [`VIEW_MEM_MAX`]，
/// 缩略图线维持 160MB。超过上限返回 None，调用方回落文件名直读。
fn read_all_max(path: &str, max: u64) -> Option<Vec<u8>> {
    // 大小先认扫描线带回来的那份，问不到才去 stat。
    let len = crate::cache::file_stamp(path)
        .map(|(l, _)| l)
        .or_else(|| std::fs::metadata(path).ok().map(|m| m.len()))?;
    if len > max {
        return None;
    }
    let mut f = crate::fsx::open_read(path).ok()?;
    // 预留要能失败：几百 MB 这一笔在内存吃紧时（同时六路大图）是会分配不出来的，
    // `Vec::with_capacity` 失败直接 abort，进程当场没、连 panic 日志都没有。
    // 预留失败就当"这条整份读不进来"，让调用方回落按文件名解——慢一点，但不崩。
    let mut v = Vec::new();
    if v.try_reserve(len as usize).is_err() {
        return None;
    }
    // 不交给 `read_to_end`：文件在读到一半变大时它还要再涨容量，涨不动一样 abort。
    // 按上限一截截往里读，涨容量走 `try_reserve`。
    use std::io::Read;
    let mut chunk = [0u8; 256 * 1024];
    loop {
        let n = f.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        if v.len() + n > max as usize {
            return None;
        }
        if v.try_reserve(n).is_err() {
            return None;
        }
        v.extend_from_slice(&chunk[..n]);
    }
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
        // 缩略图统一把透明像素压到白底；查看/预览不经过这里，透明度不受影响。
        crate::dec::source_to_box_flat(&factory, &frame, bw, bh, [u8::MAX; 3]).map(|img| Thumb {
            img,
            from_preview: false,
        })
    }
}

fn make_wic_mem(factory: &IWICImagingFactory, bytes: &[u8], bw: u32, bh: u32) -> Result<Thumb> {
    unsafe {
        let stream = factory.CreateStream()?;
        stream.InitializeFromMemory(bytes)?;
        let decoder = factory.CreateDecoderFromStream(
            &stream,
            std::ptr::null(),
            WICDecodeMetadataCacheOnDemand,
        )?;
        let frame = decoder.GetFrame(0)?;
        // 缩略图统一把透明像素压到白底；查看/预览不经过这里，透明度不受影响。
        crate::dec::source_to_box_flat(factory, &frame, bw, bh, [u8::MAX; 3]).map(|img| Thumb {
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
    let permit = if raw && big_file(path) {
        big_permit()
    } else {
        None
    };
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
    embedded_view_sized(path, bw, bh).map(|(v, _)| v)
}

/// 同 `embedded_view`，额外带回**预览源自己的长边像素数**。
/// 查看器要判断"这份预览够不够撑满画布"，那是源分辨率的事——拿缩放后的尺寸去比
/// 永远比不出结论（`fit` 只缩不放，缩放后必然 ≤ 画布），结果一张 4032 的机内预览
/// 也被当成"太小别显示"，双击就是黑屏。
pub fn embedded_view_sized(path: &str, bw: u32, bh: u32) -> Option<(View, u32)> {
    let head = preview::read_head(path, preview::HEAD)?;
    // 这里只出预览像素，方向就用预览自己的：IIQ 的预览段已经是正立的。
    let o = if preview_upright(path) { 1 } else { orient_buf(path, &head) };
    // 盒子按存储方向喂（`source_to_box` 在存储空间里 fit）：竖拍档不换回来，
    // 解出来的宽只有目标的一半多，查看器再放大就发虚。
    let (cbw, cbh) = if o >= 5 && bw > 0 && bh > 0 { (bh, bw) } else { (bw, bh) };
    // 预览像素有两条来源：扫字节找连续 JPEG 交 WIC 边解边缩（快），或问 rawler
    // 按容器结构挑（准）。**先快后比大**：扫到的那张已经够大（≥1024）就用它，
    // 扫到的偏小则再问 rawler 一次，谁大用谁——老 Nikon 的档里扫出来是 160×120
    // 的图标级缩略图，而 rawler 按 IFD 取到的是 4000×3000 的真预览；反过来
    // ORF/SRF 档里 rawler 没有预览段，扫字节那份才是唯一的。
    // 缩略图那条线（`from_embedded`）也是这同一个次序，只是门槛按格子尺寸定。
    let scan = embedded_frame(path, 64, &head);
    let scan_px = scan.as_ref().and_then(|e| {
        let (mut pw, mut ph) = (0u32, 0u32);
        unsafe { e.frame.GetSize(&mut pw, &mut ph).ok() }.map(|_| (pw, ph))
    });
    // 扫到的这张够大（≥`RAW_PREVIEW_DOUBT`）就直接用；不够大或者解不出像素，
    // 都再问 rawler 一次（`rawdev::preview` 内部会取大的那份）。两条来源都空
    // （CRW 这类）才返回 None，交给调用方决定显影。
    let mut pick: Option<(u32, u32, u32, u32, Vec<u8>)> = None;
    if let (Some(e), Some((pw, ph))) = (scan.as_ref(), scan_px) {
        if pw.max(ph) >= RAW_PREVIEW_DOUBT || !preview::is_raw(path) {
            if let Ok((w, h, px)) =
                crate::dec::source_to_box_bgra(&e.factory, &e.frame, cbw, cbh)
            {
                pick = Some((pw, ph, w, h, px));
            }
        }
    }
    let (pw, ph, mut w, mut h, mut px) = match pick {
        Some(v) => v,
        None => {
            if let Some((sw, sh, bgra)) = crate::rawdev::preview(path) {
                let (w, h, px) = bgra_to_box(sw, sh, &bgra, cbw, cbh)?;
                (sw, sh, w, h, px)
            } else if preview::is_raw(path) {
                // 两条预览来源都空：让 WIC 按容器解**档里那张缩小图**。
                // DNG / MRW / ERF / IIQ 的 IFD0 就是相机或转换器写进去的预览，
                // 和缩略图那条线看到的是同一张（实测 11~110ms，不是真显影）。
                // WIC 也不认这个容器（CRW / X3F / GPR）才返回 None，交给调用方。
                let v = unsafe { wic_view(path, bw, bh, None) }.ok()?;
                let mut v = v;
                if let Ok((nw, nh)) = open_size(path) {
                    v.nw = nw;
                    v.nh = nh;
                }
                let src = v.w.max(v.h);
                return Some((v, src));
            } else {
                return None;
            }
        }
    };
    // 预览帧自己的尺寸只能当 fallback：RAW 的机内预览常是半尺寸（450D CR2 预览
    // 2256×1504、原图 4272×2848），拿它当原图口径状态栏和 1:1 都跟着错。
    // 原图口径统一走 open_size（RAW 已落到 rawler 的 crop_area）。
    let (pnw, pnh) = if o >= 5 { (ph, pw) } else { (pw, ph) };
    let (nw, nh) = open_size(path).unwrap_or((pnw, pnh));
    let src_max = pw.max(ph);
    crate::dec::orient(&mut px, &mut w, &mut h, o);
    Some((View { w, h, nw, nh, px }, src_max))
}

/// 有档内预览就拿它当像素来源，省掉整张解码。预览撑不满目标框、或预览段解不出
/// 像素（建得出帧、CopyPixels 失败的坏预览）都返回 None，让调用方回落老实解码。
/// PSD 单独放宽：Photoshop 写进档里的预览长边一律不超过 160，而合成图整幅几百 MB，
/// 为两百上下的格位去解它要几百毫秒、还要占住"大文件只许两路"的名额。
/// 预览不是原图，不能按原样直接入库——那样成品是 160×*，短边可能不足 96、
/// 两边都不贴 226/156。所以这里把它等比处理到 `decode_to` 算好的合规尺寸再交出去
/// （定案 2026-11-13：「把 psd 的预览图处理成合规尺寸然后进缩略图，这样最快」）。
/// **不设放大上限**（他 2026-11-13 15:26 定：「已经有一套缩略图尺寸规则存在」）：
/// 缩放倍数由 `fit_cover` 那一套规则定死，预览只是像素来源，预览多大不影响成品尺寸，
/// 也就不需要再补一层几何例外。原来的 1.5 倍闸本意是"160 的小图铺大格位是糊"，
/// 但糊不糊是清晰度问题，与"成品必须合规"无关；设了闸只会在同一批 PSD 里
/// 一半走预览一半走整幅自解，出图快慢和观感都不一致。
fn from_embedded(path: &str, bw: u32, bh: u32, head: &[u8]) -> Option<Thumb> {
    // RAW 的机内预览有快慢两条，**先快后慢**：
    // 1. 扫字节找到的连续 JPEG，交给 WIC 边解边缩（CR3 的 6000×4000 只要 275ms，
    //    因为 WIC 直接出 226 宽，不用先落一张 24MB 的位图）；
    // 2. 扫不到才问 rawler——它按各家容器结构解析（RAF 的预览不在连续段里，
    //    只有它认），代价是全解成 DynamicImage 再缩。
    // 两边都没有的（GPR / CRW 这类）返回 None，交给 `decode_buf` 末尾的显影兜底
    // （2026-11-30 用户定：缩略图优先由内嵌预览生成，没有预览才允许拿解码结果）。
    if preview::is_raw(path) {
        // Ricoh **GXR** 的 DNG 是这里唯一的例外：它的 SubIFD 里那张 640×480 是测试
        // 条纹，"扫字节取最大 JPEG"扫到的是另一幅画。这条档一律交回 `decode_buf`，
        // 由那儿做低精度显影（好过拿条纹冒充）。GR 的容器布局一模一样，但那张
        // 640×480 就是真预览，老路没问题——所以只按机型区别对待（2026-11-30 用户定）。
        if dng_gxr(path) {
            return None;
        }
        let mut cand: Option<(u32, u32, Rgba)> = None;
        if let Some(e) = embedded_frame(path, RAW_EMBED_MIN, head) {
            let (mut pw, mut ph) = (0u32, 0u32);
            if unsafe { e.frame.GetSize(&mut pw, &mut ph) }.is_ok() {
                if let Ok(img) = crate::dec::source_to_exact(&e.factory, &e.frame, bw, bh) {
                    cand = Some((pw, ph, img));
                }
            }
        }
        if cand.is_none() {
            if let Some((sw, sh, bgra)) = crate::rawdev::preview(path) {
                if let Some(img) = bgra_thumb(sw, sh, bgra, bw, bh) {
                    cand = Some((sw, sh, img));
                }
            }
        }
        let (pw, ph, img) = cand?;
        // 预览小到撑不起一张缩略图时，先确认它真是原图那幅画面：有的档里塞的是
        // 相机自己生成的测试图（Ricoh GXR 的 R0017428.DNG 内嵌一张彩条），拿它缩
        // 226 宽，格子里就和双击看到的大图不是一回事。不认就返回 None 去显影。
        if pw.max(ph) < RAW_PREVIEW_DOUBT && !preview_represents_raw(path, pw, ph) {
            return None;
        }
        return Some(Thumb {
            img,
            from_preview: true,
        });
    }
    let psd = preview::is_psd(path);
    let min_short = if psd { 0 } else { bw.min(bh) };
    let e = embedded_frame(path, min_short, head)?;
    // 强制缩放到 (bw,bh)：这对尺寸是 `decode_to` 按原图 `fit_cover` 算好的合规成品
    // （必有一边 226/156、另一边只多不少），预览比例与它一致（Photoshop 等比缩），
    // 所以成品与正常解码的图同尺寸，短边恒 ≥156、指纹源够格。
    let img = crate::dec::source_to_exact(&e.factory, &e.frame, bw, bh).ok()?;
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
    let psd = crate::psd::decode(path)?;
    let (sw, sh) = (psd.w, psd.h);
    // CMYK 合成图先在 mscms 里按档翻成 sRGB（WIC 那条链吃不了 CMYK 源）；
    // RGB / 灰度那种把档一路递下去，在缩放之后由 WIC 套一次。
    // 色彩全在 mscms 里做掉（原因见 `dec::rgb_to_srgb` 的注释），到这里像素已是 sRGB，
    // 后面 WIC 只负责缩放，不再带源档。
    let bgra = psd_to_bgra(sw, sh, psd.mode, psd.px, psd.icc.as_deref())?;
    let (bw, bh) = if bw == 0 || bh == 0 { (sw, sh) } else { (bw, bh) };
    let (w, h) = crate::dec::fit(sw, sh, bw, bh);
    if (w, h) == (sw, sh) {
        return Some((sw, sh, sw, sh, bgra));
    }
    // 缩到屏幕档走帐篷核，和 RAW / 缩略图同一条口径。PSD 的合成图动辄几千像素，
    // WIC 的线性档只采 2×2，大倍率缩小会把高频纹理采成噪点、边缘发硬，
    // 观感就是"锐化过头"；三次档在 ≤512 档还会过冲起边，同样不能用于这里。
    let px = bgra_resize(sw, sh, bgra, w, h)?;
    Some((sw, sh, w, h, px))
}

/// PSD 合成图的 4 字节组 → BGRA：CMYK 走 mscms 按档翻 sRGB，其余只在有 ICC 时套一次。
fn psd_to_bgra(sw: u32, sh: u32, mode: u16, raw: Vec<u8>, icc: Option<&[u8]>) -> Option<Vec<u8>> {
    if mode == 4 {
        crate::dec::cmyk_to_bgra(sw, sh, &raw, icc)
    } else {
        match icc {
            Some(p) => crate::dec::rgb_to_srgb(sw, sh, &raw, p),
            None => Some(raw),
        }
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

/// RAW 显影成 BGRA 并缩到目标框，返回 (显影宽, 显影高, 出图宽, 出图高, BGRA)。
/// 输出**未摆正**：摆正只由调用方做一次（看图线在 [`rawler_view_emit`]）。
/// 显影中途先交低清帧（半尺寸合桶、同一张脸，见
/// [`crate::rawdev::develop_bgra_staged`]）。emit 参数 = (出图宽, 出图高, BGRA)，
/// 已经按同一个目标框缩好——查看器拿它先上屏，正片到了无缝替换。
fn rawler_scaled_emit(
    path: &str,
    bw: u32,
    bh: u32,
    live: bool,
    emit: &mut dyn FnMut(u32, u32, Vec<u8>),
) -> Option<(u32, u32, u32, u32, Vec<u8>)> {
    let _p = big_permit()?;
    // RAW 显示核心：**rawler 显影优先**（2026-11-16 换引擎）。
    //
    // 早先这里是系统 WIC 编解码器（Microsoft Camera Raw Decoder）优先，理由是
    // "厂商协作的渲染管线"，实测两条硬伤：① 它的解码是单线程整幅、不吃目标尺寸，
    // CR2/CR3 固定 1.0~1.1s 打底（同样 22MP 的 NEF 只要 0.5s，说明就是 Canon
    // 那两条编解码器的实现问题）；② 出图的脸是它自己的一套色彩，得再套一遍
    // `calibrate_to_preview` 才和缩略图对上，等于显影两次。
    // rawler 那边解码/去马赛克/校色全是 rayon 并行的，同一张 5D3 的 CR2
    // 显影 + 标定 + 缩放 + 收尾整条链 1.26s → 0.37s。所以现在反过来：
    // rawler 先上，它显影不出来的容器（CRW/X3F/P40+、四色传感器）才回落 WIC。
    //
    // 两条路出的都是**存储方向**：摆正只由调用方做一次（缩略图线在 `decode_buf`，
    // 看图线在 `rawler_view`）。以前这里拿 `wic_view` 又转了一遍，K-5 II s 这类
    // 竖拍 PEF 就被转了两次——2162×3264 竖图被转成横图，用户看到的就是"方向不对"。
    //
    // 盒子传下去：显影层据此决定要不要走半尺寸合桶（反正还要缩一半以上）。
    // 只有"没有可用机内预览"的 RAW 才会走到这里（有预览的在 preview_view 就返回了），
    // 所以渐进只对这些格式生效。live=true 时把「上色完成、锐化之前」的整幅先缩小交一帧，
    // 尺寸/摆正/显示收尾都和正片同一口径，最后换锐化版，中间不跳。
    let mut quick = |w: u32, h: u32, bgra: Vec<u8>| {
        if !live || w == 0 || h == 0 {
            return;
        }
        let (tw, th) = if bw == 0 || bh == 0 {
            // 按原尺寸显影（实际尺寸/全屏全解码）时，进度帧按 1600 长边出，
            // 不能每帧都拷一整幅几十 MB。
            let (pw, ph) = crate::dec::fit(w, h, 1600, 1600);
            (pw.max(1), ph.max(1))
        } else {
            crate::dec::fit(w, h, bw.max(1), bh.max(1))
        };
        if let Some(mut px) = bgra_resize(w, h, bgra, tw, th) {
            crate::rawdev::display_finish(&mut px, tw, th, path);
            emit(tw, th, px);
        }
    };
    // 不看图线时走不带 emit 的那条：带 emit 的版本会在锐化前额外拷一份整幅
    // （24MP 约 96MB），缩略图/编辑线不该付这份钱。
    let developed = if live {
        crate::rawdev::develop_bgra_core_emit(path, (bw, bh), &mut quick)
    } else {
        crate::rawdev::develop_bgra_core(path, (bw, bh))
    };
    let (sw, sh, bgra) = match developed {
        // `develop_bgra_core` 内部已经标定过了（`intermediate_to_bgra` 末尾），
        // 这里**不能再标一次**——那是把整幅 24MP 套两遍 LUT、外加白问一次
        // 参照图（实测重复的这 240ms 纯属白花）。
        Some(v) => v,
        // rawler 不认这个容器（或者显影里撞上它没实现的分支）：问系统编解码器。
        // 这条兜底路径出的是**别的脸**，所以必须补一次标定。
        None => match unsafe { wic_full_stored(path) } {
            Some((w, h, mut px)) if w.max(h) >= 1000 => {
                crate::rawdev::calibrate_to_preview(&mut px, w, h, path, false);
                (w, h, px)
            }
            _ => return None,
        },
    };
    let (tw, th) = if bw == 0 || bh == 0 {
        (sw, sh)
    } else {
        crate::dec::fit(sw, sh, bw.max(1), bh.max(1))
    };
    let mut px = bgra_resize(sw, sh, bgra, tw, th)?;
    crate::rawdev::display_finish(&mut px, tw, th, path);
    Some((sw, sh, tw, th, px))
}

/// 档里一点预览都没有时的缩略图来源：真显影一次，再缩到成品尺寸。
///
/// 2026-11-30 用户定：**缩略图优先由内嵌预览生成，没有内置预览才用解码出来的那张**。
/// 在此之前这条线遇到没有预览段的容器（GPR / CRW）一律摆占位灰块，格子里是灰的、
/// 双击却能看到显影结果，两处对不上。
///
/// 同一天用户又定：**缩略图的显影可以只出低精度**，不必全精度。所以走
/// [`crate::rawdev::develop_bgra_thumb`]（Bayer 档 4×4 分色合桶、跳过反卷积），
/// 出来的图比原图小一个数量级，再缩到格子大小；反正 226×156 放不下全幅的细节。
///
/// `bw/bh` 是**存储方向**的成品尺寸（调用方已按方向换过轴），显影输出同样在存储
/// 方向，最后摆正仍由 `decode_buf` 统一做。真解码开关关着就不做——那是用户明确
/// 关掉的"显影"，缩略图也不该偷偷跑。
fn develop_thumb(path: &str, bw: u32, bh: u32) -> Option<Rgba> {
    if !(preview::is_raw(path) && raw_dev_on()) {
        return None;
    }
    // 显影要把整份档读进内存再出平面（24MP 档约 100MB，X-Trans/四色还要全幅
    // 288MB 的 f32 平面），令牌口径和 WIC 那条一样按大小卡槽；60MB 以上的
    // 超大档连查看器都按两槽卡，缩略图不为它开特例——还按老样子摆占位。
    if huge_file(path) {
        return None;
    }
    let _p = if big_file(path) { big_permit() } else { None };
    let (w, h, bgra) = crate::rawdev::develop_bgra_thumb(path)?;
    bgra_thumb(w, h, bgra, bw, bh)
}

/// 一份 BGRA 缓冲按给死的 (tw,th) 缩成缩略图。RAW 的机内预览和显影结果
/// 都用这条落笔，免得两处各写一遍 WIC 位图样板。
fn bgra_thumb(sw: u32, sh: u32, bgra: Vec<u8>, tw: u32, th: u32) -> Option<Rgba> {
    let px = bgra_resize(sw, sh, bgra, tw, th)?;
    Some(Rgba {
        w: tw,
        h: th,
        px: crate::dec::bgra_to_rgba(&px, tw * 4, tw, th),
    })
}

/// 大比例缩小时的落笔。**不借 WIC 的线性缩放**：它只有 2×2 的取样窗，
/// 22MP 显影图缩到屏幕档（3~4 倍）只抽掉零散几个像素，传感器噪声几乎原样留下，
/// 精确帧一换上，画面就比机内预览脏一大截（5D3 那张最明显）。
/// 帐篷核的窗口随缩放比放大，按面积平均，噪点跟着被抹平。
/// 传进来的字节是 BGRA，这里按四个通道一视同仁地算：各通道独立加权，
/// R/B 的位置原样保留，交回去还是 BGRA。
/// （降噪在 rawdev::intermediate_to_bgra 里做过了——力度向机内预览的噪声
/// 水平看齐，这里不再叠一遍，双重平滑会把细节抹烂。）
///
/// **自己写而不是借 `image::imageops::resize`**：那个是单线程的，24MP→屏幕
/// 实测 226ms，是显影链路里第三贵的一步。这里是同一套可分离帐篷核
/// （`FilterType::Triangle` 的原样公式：支持半径 = 1×缩放比，核 = 1-|t|，
/// 权重和归一），横向一趟按源行并行、纵向一趟按目标行并行，实测 226ms → 25ms。
/// 中间层是 f32，精度比 `image` 的 u8 累加更稳。
fn bgra_resize(sw: u32, sh: u32, bgra: Vec<u8>, tw: u32, th: u32) -> Option<Vec<u8>> {
    if sw == 0 || sh == 0 || tw == 0 || th == 0 {
        return None;
    }
    if (sw, sh) == (tw, th) {
        return Some(bgra);
    }
    resize_bgra(sw, sh, &bgra, tw, th)
}

/// 查看窗把全尺寸帧缩到屏幕大小时用：只读源像素，不搬走那张 View 的缓冲。
/// 走的是同一套帐篷核（大倍率缩小时支持半径跟着放大，等于面积平均），
/// GDI 的 HALFTONE 大倍率缩小会把高频噪点采样成花斑（他 2026-11-26 报的噪点）。
pub fn resize_view(v: &View, tw: u32, th: u32) -> Option<View> {
    if v.w == 0 || v.h == 0 || tw == 0 || th == 0 || (v.w, v.h) == (tw, th) {
        return None;
    }
    let px = resize_bgra(v.w, v.h, &v.px, tw, th)?;
    Some(View {
        w: tw,
        h: th,
        nw: v.nw,
        nh: v.nh,
        px,
    })
}

fn resize_bgra(sw: u32, sh: u32, bgra: &[u8], tw: u32, th: u32) -> Option<Vec<u8>> {
    if sw == 0 || sh == 0 || tw == 0 || th == 0 {
        return None;
    }
    let (sw, sh, tw, th) = (sw as usize, sh as usize, tw as usize, th as usize);
    use rayon::prelude::*;

    // 横向：每一条源行独立算，输出 (tw, sh) 的 f32 中间层。
    let wx = axis_weights(sw, tw);
    let mut mid = vec![0f32; tw * sh * 4];
    mid.par_chunks_mut(tw * 4).enumerate().for_each(|(y, out)| {
        let src = &bgra[y * sw * 4..(y + 1) * sw * 4];
        for (x, taps) in wx.iter().enumerate() {
            let (left, ws) = taps;
            let (mut a, mut b, mut c, mut d) = (0f32, 0f32, 0f32, 0f32);
            for (i, w) in ws.iter().enumerate() {
                let o = (left + i) * 4;
                a += src[o] as f32 * w;
                b += src[o + 1] as f32 * w;
                c += src[o + 2] as f32 * w;
                d += src[o + 3] as f32 * w;
            }
            let o = x * 4;
            out[o] = a;
            out[o + 1] = b;
            out[o + 2] = c;
            out[o + 3] = d;
        }
    });

    // 纵向：每个目标行独立算（读中间层、写自己那一行）。
    let wy = axis_weights(sh, th);
    let mut out = vec![0u8; tw * th * 4];
    out.par_chunks_mut(tw * 4).enumerate().for_each(|(y, line)| {
        let (top, ws) = &wy[y];
        for x in 0..tw {
            let (mut a, mut b, mut c, mut d) = (0f32, 0f32, 0f32, 0f32);
            for (i, w) in ws.iter().enumerate() {
                let o = (top + i) * tw * 4 + x * 4;
                a += mid[o] * w;
                b += mid[o + 1] * w;
                c += mid[o + 2] * w;
                d += mid[o + 3] * w;
            }
            let o = x * 4;
            line[o] = a.clamp(0.0, 255.0) as u8;
            line[o + 1] = b.clamp(0.0, 255.0) as u8;
            line[o + 2] = c.clamp(0.0, 255.0) as u8;
            line[o + 3] = d.clamp(0.0, 255.0) as u8;
        }
    });
    Some(out)
}

/// 一条轴的采样权重表：每个目标位置 → (源起点, 各抽头的归一化权重)。
/// 公式照 `image` 的 `FilterType::Triangle`：核 `1-|t|`，抽头位置取像素中心
/// `j+0.5`，支持半径 = 缩放比（缩小放得开、放大就是双线性），权重和归一。
fn axis_weights(src: usize, dst: usize) -> Vec<(usize, Vec<f32>)> {
    let ratio = src as f32 / dst as f32;
    let sratio = ratio.max(1.0);
    (0..dst)
        .map(|i| {
            let center = (i as f32 + 0.5) * ratio;
            let left = (center - sratio).floor().max(0.0) as usize;
            let right = ((center + sratio).ceil() as isize).clamp(1, src as isize) as usize;
            let right = right.max(left + 1).min(src);
            let mut ws: Vec<f32> = (left..right)
                .map(|j| (1.0 - ((j as f32 + 0.5 - center) / sratio).abs()).max(0.0))
                .collect();
            let sum: f32 = ws.iter().sum();
            if sum > 0.0 {
                for w in &mut ws {
                    *w /= sum;
                }
            }
            (left, ws)
        })
        .collect()
}

/// 把一张现成的 BGRA 像素按目标框缩好（`fit`，不裁），返回 (宽, 高, BGRA)。
/// 用来给 `rawdev::preview` 出来的机内预览换尺寸——那条路拿到的是裸像素，
/// 没有 WIC 帧可喂，得先包成一个内存位图再交给同一条缩放器。
fn bgra_to_box(sw: u32, sh: u32, bgra: &[u8], bw: u32, bh: u32) -> Option<(u32, u32, Vec<u8>)> {
    let factory = FACTORY.with(|f| f.clone());
    unsafe {
        let bmp = factory
            .CreateBitmapFromMemory(sw, sh, &GUID_WICPixelFormat32bppBGRA, sw * 4, bgra)
            .ok()?;
        crate::dec::source_to_box_bgra(&factory, &bmp, bw, bh).ok()
    }
}

/// 看图线（查看档与全屏档）的 RAW 预览：**档里有预览就用，不解全幅**。
/// 2026-11-20 用户改定：两档同一口径，读不到预览（没有 / 过小 / 不代表原图）
/// 才按屏幕盒子解码；预览被放大到 1:1 是上采样——明知取舍，换来「秒到、色调一致」。
///
/// 只有两处让路，都不是"嫌它小"：
/// ① `bw/bh == 0`（按原尺寸出图，编码/导出那条线）：要的是真 RAW 数据，必须显影；
/// ② 这份预览根本不是原图那幅画（彩条/图标级，`preview_represents_raw` 判否）：
///    宁可显影，也不能把别的图当这张显示。
/// 档内预览小到撑不起屏幕框就别用它——放大到窗口是一片糊（OM-5 这类档里
/// 只塞了 160×120 的预览）。判据只比**屏幕框**，不掺原图尺寸：预览源长边
/// 不到框长边一半（即放大超过 2 倍）就回落真解码。放在 `raw_dev_on` 之后，
/// 真解码关着时预览仍是唯一来源，不能拦。
fn preview_too_small(src_max: u32, bw: u32, bh: u32) -> bool {
    if bw == 0 || bh == 0 {
        return false;
    }
    src_max.saturating_mul(2) < bw.max(bh)
}

/// 这些容器里常带一张内嵌预览（TIFF 的缩略图、JPEG 的 EXIF 缩略图、HEIF 的
/// 预览、PSD 的缩略图资源等），查看模式可以先拿它出图，不读整幅。
/// RAW 不在这里——它有自己的机内预览分支（`preview_view`）。
fn has_embedded(path: &str) -> bool {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "tif" | "tiff" | "jpg" | "jpeg" | "jpe" | "heic" | "heif" | "avif" | "webp" | "psd" | "psb"
    )
}

fn preview_view(path: &str, bw: u32, bh: u32) -> Option<View> {
    if bw == 0 || bh == 0 {
        return None;
    }
    let (v, src_max) = embedded_view_sized(path, bw, bh)?;
    if !raw_dev_on() {
        // 真解码关着：预览就是唯一来源，彩条也照显示（否则整张空白）
        return Some(v);
    }
    // 小预览撑不起屏幕框：回落真解码（按屏幕尺寸出图，不解全幅）。
    if preview_too_small(src_max, bw, bh) {
        return None;
    }
    // 比例判据吃的是**预览自己的宽高**（`v.w/v.h` 就是预览的等比尺寸，
    // 只有缩小时会差一两像素，4% 的容差足够）。
    if !preview_represents_raw(path, v.w, v.h) {
        return None;
    }
    Some(v)
}

/// 这条线是真解析 RAW 的地方（看图线读不到预览时才走，编辑/编码一律走）：
/// 显影出像素、按屏幕盒子缩好，摆正在这里做一次。nw/nh 必须跟 `open_size`
/// 同源（头里嗅的尺寸摆正口径），不能用显影输出那对——rawler 的 Best 裁切会比
/// 头尺寸少几个像素，屏幕档的键两边各算各的就差一像素，档永远存不进也读不出。
/// 显影中途先交低清 View 给 `emit`（摆正、口径与正片完全一致，粗帧和正片连
/// 倍率算法吃的尺寸都一样，换帧无跳变）。
fn rawler_view_emit(
    path: &str,
    bw: u32,
    bh: u32,
    live: bool,
    emit: &mut dyn FnMut(View),
) -> Option<View> {
    if !(preview::is_raw(path) && raw_dev_on()) {
        return None;
    }
    // 盒子是屏幕方向；显影出来的像素是存储方向，先换回来再 fit（见 `decode_buf` 同一套）。
    let o = orient_of(path);
    let (cbw, cbh) = if o >= 5 && bw > 0 && bh > 0 { (bh, bw) } else { (bw, bh) };
    // nw/nh 一次定好，低清帧和正片共用——两边各查一遍就给了口径漂留缝隙。
    let onw = open_size(path).ok();
    let (snw, snh, mut w, mut h, mut px) = rawler_scaled_emit(path, cbw, cbh, live, &mut |mut tw, mut th, mut qx| {
        crate::dec::orient(&mut qx, &mut tw, &mut th, o);
        let (nw, nh) = onw.unwrap_or((tw, th));
        emit(View { w: tw, h: th, nw, nh, px: qx });
    })?;
    crate::dec::orient(&mut px, &mut w, &mut h, o);
    let (mw, mh) = if o >= 5 { (snh, snw) } else { (snw, snh) };
    let (nw, nh) = onw.unwrap_or((mw, mh));
    Some(View { w, h, nw, nh, px })
}

/// 摆正方向。RAW 的权威源分两层，**解码器说的优先、但它只在外置机型上真的报了**：
/// rawler 只有 DNG / QTK / Phase One 这些解码器会把方向填进 `RawImage`，其余
/// （CR2/SRW/DCR/NEF/ARW…）一律留 `Normal`（源码里挂着 TODO）。所以不能像早先
/// 那样"rawler 报 1 就当 1"——Samsung NX300 的 IFD0 明写 6、Kodak DCR 明写 8，
/// 都被它吞成 1，缩略图与大图各走各的源，出现"缩略图竖、大图横"。
/// 现在的口径：rawler 报了非 1 就信它（IIQ 的方向只在自己的 makernote 里，
/// 档头恒为 1）；它报 1 时回落档头的 EXIF 方向。
fn orient_of(path: &str) -> u16 {
    if preview::is_raw(path) {
        if let Some(o) = crate::rawdev::orientation(path) {
            if o != 1 {
                return o;
            }
        }
    }
    preview::orientation(path)
}

/// 预览段是不是**已经摆正**的。Phase One IIQ 把缩略图/预览段（TIFF 外壳里那张
/// 340×255）写成正立图，IFD0 的 0x0112 恒为 1；真正要转的是主 raw，方向记在它
/// 自己的 makernote（tag 0x0100）里。这类档的预览不能再跟着主 raw 转一次，
/// 否则正立的海岸线会被转成躺倒。别的容器预览都写在存储方向里，不适用。
fn preview_upright(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".iiq")
}

/// 同一套口径的"头已经在手"版本：出图线一趟只开一次档，方向别为它再开一次。
fn orient_buf(path: &str, head: &[u8]) -> u16 {
    if preview::is_raw(path) {
        if let Some(o) = crate::rawdev::orientation(path) {
            if o != 1 {
                return o;
            }
        }
    }
    preview::orient_head(head)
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
    // SVG：嗅探和 WIC 都不认，尺寸只能从 width/height/viewBox 读。放在最前面，
    // 免得为一张矢量图去开三次文件、问一遍 WIC 组件。
    if crate::svg::is_svg(path) {
        return crate::svg::size(path)
            .ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL));
    }
    let (sniffed, o) = preview::sniff_orient(path);
    // RAW 口径只认 rawler：头里嗅到的、WIC 能打开的，都可能只是内嵌缩略图
    // （Phase One IIQ 头里/WIC 给 340×255，真显影是 4090×5450；Canon CR2 的
    // IFD0 是半尺寸预览）。所以 RAW 不参与"嗅探/WIC 优先"这套，先问 rawler 的
    // crop_area——它按机型表 + 档内裁切标签给，才是真正的成图分辨率。
    // 问不到再落回下面那套老逻辑兜底。
    if preview::is_raw(path) {
        if let Some(v) = raw_size(path) {
            // 方向同理：和尺寸同一个权威源（见 orient_of），不然盒子转了、像素没转。
            let o = orient_of(path);
            let v = if o >= 5 { (v.1, v.0) } else { v };
            return Ok(v);
        }
    }
    let (w, h) = match sniffed {
        Some(v) => v,
        // WIC 不认的格式（hdr / exr）尺寸只能问各自解码头。
        None => match wic_size(path) {
            Ok(v) => v,
            Err(e) => {
                if is_hdr(path) {
                    crate::hdr::size(path).ok_or(e)?
                } else {
                    // 最后一关：RAW 容器（CR3 / RW2 / CRW / RAF）WIC 与 image 库
                    // 都不认，尺寸只能问 rawler 的 crop 框——它有 200+ 机型表。
                    // 少了这一级，查看器会拿 1×1 兜底，1:1 的盒子算出来是
                    // 一个像素，一张图被缩成一个点再拉伸满屏。
                    raw_size(path)
                        .or_else(|| image::image_dimensions(path).ok())
                        .ok_or(e)?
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

/// 看图用：按显示口径出图（RAW 预览优先、显影补位，见 [`decode_view_mode_emit`]）。
/// bw/bh 传 0 表示按原图尺寸出图。
pub fn decode_view(path: &str, bw: u32, bh: u32) -> Result<View> {
    decode_view_mode_emit(path, bw, bh, None, false, false, false, false, &mut |_| {})
}

/// 同 [`decode_view`]，RAW 真解码中途先交低清 View 给 `emit`（同一张脸，见
/// [`rawler_view_emit`]）。非 RAW 的图 emit 不会被调用。
/// force_raw=true 表示跳过预览强制显影——看图线（含全屏）一律传 false，
/// 只有编辑/编码与测速工具用它（那几处要真 RAW 数据，见 rawdev::align_look）。
pub fn decode_view_emit(
    path: &str,
    bw: u32,
    bh: u32,
    force_raw: bool,
    emit: &mut dyn FnMut(View),
) -> Result<View> {
    decode_view_mode_emit(path, bw, bh, None, force_raw, false, false, false, emit)
}

/// 这张原图在盘上有没有屏幕档（缓存档）。有就别再渐进，按现在的方式一趟出图。
fn tier_cached(path: &str) -> bool {
    match open_size(path) {
        Ok((nw, nh)) if nw > 0 && nh > 0 => crate::screen::on_disk(path, nw, nh),
        _ => false,
    }
}

/// 看图线的大 HDR：解一段交一段（上部分先出、下面留黑），最后交正片。
/// 目标盒太小（缩略图/格子）不交帧，直接一趟出图。
fn hdr_view_emit(path: &str, bw: u32, bh: u32, emit: &mut dyn FnMut(View)) -> Option<View> {
    if !is_hdr(path) || bw == 0 || bh == 0 {
        return None;
    }
    let (nw, nh) = crate::hdr::size(path)?;
    let (tw, th) = crate::dec::fit(nw, nh, bw, bh);
    if (tw as u64) * (th as u64) < 1_000_000 {
        return None;
    }
    let to_view = |img: &Rgba| -> View {
        let mut px = img.px.clone();
        // View 的像素是 BGRA，hdr::decode 给的是 RGBA。
        for p in px.chunks_exact_mut(4) {
            p.swap(0, 2);
        }
        View {
            w: img.w,
            h: img.h,
            nw,
            nh,
            px,
        }
    };
    let img = crate::hdr::decode_emit(path, bw, bh, &mut |p| emit(to_view(p)))?;
    Some(to_view(&img))
}

/// 强制真显影出图（编辑/编码这条线）：RAW 一律显影（bw/bh=0 按原尺寸），
/// 显影不出回落普通口径（预览）。给"要真 RAW 数据"的场合用。
pub fn decode_view_raw(path: &str, bw: u32, bh: u32) -> Result<View> {
    decode_view_mode_emit(path, bw, bh, None, true, false, false, false, &mut |_| {})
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
    let f = crate::fsx::open_read(path).ok()?;
    let mut d = jpeg_decoder::Decoder::new(std::io::BufReader::new(f));
    d.read_info().ok()?;
    let info = d.info()?;
    let (sw, sh) = (info.width as u32, info.height as u32);
    if sw == 0 || sh == 0 {
        return None;
    }
    // `jpeg_decoder::scale` 也是按**存储方向**选档的：盒子先换回存储方向再比，
    // 否则竖拍档按摆正口径去要，实际解出来只有七五成，查看器再放大就发虚。
    let o = preview::orientation(path);
    let (cbw, cbh) = if o >= 5 && bw > 0 && bh > 0 { (bh, bw) } else { (bw, bh) };
    let (tw, th) = crate::dec::fit(sw, sh, cbw, cbh);
    // 档位的算法抄 jpeg-decoder 的 choose_idct_size：output = len * idct / 8。
    let scaled = |len: u32, idct: u32| (len * idct - 1) / 8 + 1;
    // 请求值给目标的九成：DCT 档是 1/8、1/4、1/2 跳着来的，差一格就贵一倍，
    // 输出比目标小一成再拉上来，肉眼看不出来。
    let rw = tw * 9 / 10;
    let rh = th * 9 / 10;
    if scaled(sw, 4) < rw && scaled(sh, 4) < rh {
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
    // `View` 里的 nw/nh 是**摆正后**的整图尺寸（界面按它算倍率），和上面选档用的
    // 存储宽高不是一回事，别混用。
    let (nw, nh) = if o >= 5 { (sh, sw) } else { (sw, sh) };
    Some(View { w, h, nw, nh, px })
}

/// 同 [`decode_view`]，可以指定缩放插值模式。
pub fn decode_view_mode(
    path: &str,
    bw: u32,
    bh: u32,
    mode: Option<WICBitmapInterpolationMode>,
) -> Result<View> {
    decode_view_mode_emit(path, bw, bh, mode, false, false, false, false, &mut |_| {})
}

/// 看图线专用（2026-11-22 用户定）：没有可用预览的 RAW 一律半尺寸解码求快。
/// 走到真显影那一步时盒子钳到原图一半，显影层见两轴都要缩一半以上就自动走
/// 合桶半尺寸去马赛克（`rawdev::develop_bgra_core` 的 half 判据）。
/// 有可用预览照旧走预览；编辑/编码（[`decode_view_raw`]）与工具（[`decode_view`]）
/// 不受影响，仍按要的尺寸出图。放大态超过半分辨率的上采样发虚是接受的取舍。
pub fn decode_view_fast(path: &str, bw: u32, bh: u32, emit: &mut dyn FnMut(View)) -> Result<View> {
    decode_view_mode_emit(path, bw, bh, None, false, true, false, true, emit)
}

/// 实际尺寸（右键「实际尺寸」、全屏里切到 100%）：RAW 也要解全幅，
/// 不拿机内预览顶、不钳半尺寸。其余格式与 [`decode_view`] 同口径。
pub fn decode_view_actual(path: &str, bw: u32, bh: u32, emit: &mut dyn FnMut(View)) -> Result<View> {
    decode_view_mode_emit(path, bw, bh, None, false, false, true, true, emit)
}

/// 同 [`decode_view_mode`]，RAW 显影中途先交低清 View 给 `emit`。
#[allow(clippy::too_many_arguments)]
pub fn decode_view_mode_emit(
    path: &str,
    bw: u32,
    bh: u32,
    mode: Option<WICBitmapInterpolationMode>,
    force_raw: bool,
    half: bool,
    raw_full: bool,
    progressive: bool,
    emit: &mut dyn FnMut(View),
) -> Result<View> {
    // 大 PNG：流式解码，缩小场景边解边上屏（渐进），原尺寸也走这条直接出图。
    // WIC 解一张 8000×6000 的 16bit PNG 实测 5 秒，这里 1.5 秒。
    // 小图仍留给 WIC（不动它们既有的 alpha/缩放口径）；隔行、解到一半出错
    // 同样返回 None，回落到下面 WIC 原路径。
    if !force_raw
        && mode.is_none()
        && crate::pngfast::enabled(path)
        && (progressive || crate::pngfast::big(path))
    {
        // 不再判方向：`preview::orientation` 只解 TIFF / JPEG 头，PNG 恒返回 1，
        // 原来那条 `progressive || orientation <= 1` 只会让人误以为渐进路径漏了摆正。
        if let Some(v) = crate::pngfast::decode_view_emit(path, bw, bh, emit) {
            return Ok(v);
        }
    }
    if preview::is_raw(path) {
        // RAW 显示口径（2026-11-20 用户改定，取代 11-16 那版）：
        // ① **看图一律预览优先**——查看档与全屏档同一口径：有档内预览就显示预览，
        //    不问大小、不换帧、不解全幅，双击/中键进来都是多快就是多快；
        // ② **读不到预览才解码**：没有预览段（老 Canon CRW）、预览过小撑不起
        //    屏幕框、预览不是这幅画（彩条）——这几处才按 bw/bh 屏幕盒子解码，
        //    不解原图全幅；显影观感向预览看齐（align_look + display_finish）。
        // ③ **真解析全幅只在编辑/编码窗口**：decode_view_raw 传 force_raw=true、
        //    bw/bh=0，要的就是原尺寸真数据；测速工具也走这条口径。
        if !force_raw && !raw_full {
            if let Some(v) = preview_view(path, bw, bh) {
                return Ok(v);
            }
        }
        // 走到这说明预览没接住（没有 / 过小 / 不是这幅画）：看图线（half=true）
        // 把盒子钳到原图一半再显影，合桶去马赛克只算四分之一的像素。
        // bw/bh 传 0（按原尺寸）同样钳。原图不到 800 万像素的显影本来就快
        // （同 screen.rs 的不值得存线），钳半只白丢清晰度，不钳。
        // 编辑/编码（force_raw）不经过这里。
        let (bw, bh) = if half && !force_raw {
            match open_size(path) {
                Ok((nw, nh)) => {
                    if nw as u64 * nh as u64 >= 8_000_000 {
                        let (hw, hh) = ((nw / 2).max(1), (nh / 2).max(1));
                        if bw == 0 || bh == 0 || bw.max(bh) > hw.max(hh) {
                            (hw, hh)
                        } else {
                            (bw, bh)
                        }
                    } else {
                        (bw, bh)
                    }
                }
                Err(_) => (bw, bh),
            }
        } else {
            (bw, bh)
        };
        if let Some(v) = rawler_view_emit(path, bw, bh, progressive, emit) {
            return Ok(v);
        }
        if let Some(v) = embedded_view(path, bw, bh) {
            return Ok(v);
        }
    }
    // 档内缩略图优先（2026-11-26 用户定）：带内嵌预览的容器先看预览撑不撑得起
    // 画布，撑得起就直接用它出图，不读整幅（TIFF 大图这一步省得最多）。
    // 门槛沿用 RAW 那条：预览源长边不到画布长边一半（放大超过 2 倍）就不用。
    // 条保险：预览必须比原图小（别把主图里的 JPEG 段当预览）、
    // 宽高比要和原图对得上（允许 90° 差）。只走查看模式的口径（half=true）；
    // 全屏与 1:1 追求精度，仍按盒子/全幅真解码，不吃预览。
    if half && !force_raw && bw > 0 && bh > 0 && has_embedded(path) {
        if let Ok((nw, nh)) = open_size(path) {
            if nw > 0 && nh > 0 && (bw < nw || bh < nh) {
                if let Some((v, src_max)) = embedded_view_sized(path, bw, bh) {
                    let near = |a: f64, b: f64| ((a - b) / b).abs() <= 0.04;
                    let ar_v = v.w as f64 / v.h.max(1) as f64;
                    let ar_n = nw as f64 / nh as f64;
                    if (near(ar_v, ar_n) || near(ar_v, 1.0 / ar_n))
                        && (src_max as u64) * 2 >= bw.max(bh) as u64
                        && src_max < nw.max(nh)
                    {
                        return Ok(v);
                    }
                }
            }
        }
    }
    if let Some(v) = psd_view(path, bw, bh) {
        return Ok(v);
    }
    // SVG：WIC 没有解码器，按画布盒子直接栅格化（见 svg.rs）。矢量图不参与
    // "预览顶替/缓存档"那几条位图规则——要多大就画多大，放大也清楚。
    if let Some(v) = crate::svg::view(path, bw, bh) {
        return Ok(v);
    }
    // EXR：WIC 没有解码器，CreateDecoderFromFilename 找组件本身要 90~240ms。
    // 和 PSD 一样前置，直接走按块累加那条路，别先交一次 WIC 失败的冤枉钱。
    if crate::exrfast::enabled()
        && path.rsplit('.').next().is_some_and(|e| e.eq_ignore_ascii_case("exr"))
    {
        // 有缓存档就一趟出图（现在的方式）；没有才边解边交预览帧。
        if progressive && !tier_cached(path) {
            if let Some(v) = crate::exrfast::decode_view_emit(path, bw, bh, emit) {
                return Ok(v);
            }
        }
        if let Some(v) = crate::exrfast::decode_view(path, bw, bh) {
            return Ok(v);
        }
    }
    // HDR：有缓存档就一趟出图；没有才边解边交预览帧。
    if progressive && !tier_cached(path) {
        if let Some(v) = hdr_view_emit(path, bw, bh, emit) {
            return Ok(v);
        }
    }
    let wic = unsafe { wic_view(path, bw, bh, mode) };
    match wic {
        Ok(v) => Ok(v),
        // 和缩略图同一条退路：WIC 不认 hdr / exr，交给 image 库。
        Err(e) => image_lib_view(path, bw, bh).map_or(Err(e), Ok),
    }
}

/// WIC 直解入口（诊断/对比用）：RAW 装了系统编解码器（Microsoft Camera Raw
/// Decoder 等）时，这里能拿到厂商协作管线渲染的整幅。不经预览/显影分支。
pub fn decode_view_wic(path: &str, bw: u32, bh: u32) -> Result<View> {
    crate::job::init_com();
    unsafe { wic_view(path, bw, bh, None) }
}

/// 看图线整份读盘的上限。WIC 从文件名解码是按 4KB 小缓冲往盘上读的：
/// 一张 8000×6000 的 16bit PNG（253MB）走文件名要 4 秒，顺序 read 只要约 0.4 秒，
/// 解码本身不到 0.1 秒——慢在全在盘上。这里给看图线单独放宽到 512MB，
/// 让这类图也能先整份读进内存再交 WIC 内存流；缩略图线仍走 160MB 的老上限。
/// 再大的档（1.9GB TIF）不读进内存，宁可慢也不把整档塞进去。
const VIEW_MEM_MAX: u64 = 512 * 1024 * 1024;

unsafe fn wic_view(
    path: &str,
    bw: u32,
    bh: u32,
    mode: Option<WICBitmapInterpolationMode>,
) -> Result<View> {
    unsafe {
        let factory = FACTORY.with(|f| f.clone());
        // 先整份读进内存再解：比 CreateDecoderFromFilename 的 4KB 缓冲快一个数量级。
        // bytes 必须活到 source_to_box_bgra_mode 返回（WIC 内存流借用不复制）。
        let bytes = read_all_max(path, VIEW_MEM_MAX);
        let stream = bytes.as_ref().and_then(|b| {
            let s = factory.CreateStream().ok()?;
            s.InitializeFromMemory(b).ok()?;
            Some(s)
        });
        // 内存流解码器不认（个别第三方组件）就回落文件名直读，别让整条看图线断掉。
        let decoder = match stream.as_ref().and_then(|s| {
            factory
                .CreateDecoderFromStream(s, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
                .ok()
        }) {
            Some(d) => d,
            None => factory.CreateDecoderFromFilename(
                &HSTRING::from(path),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )?,
        };
        let frame = decoder.GetFrame(0)?;
        let (mut nw, mut nh) = (0u32, 0u32);
        frame.GetSize(&mut nw, &mut nh)?;
        let (bw, bh) = if bw == 0 || bh == 0 {
            (nw, nh)
        } else {
            (bw, bh)
        };
        // 同上：WIC 在存储方向里 fit，竖拍档先把盒子换回存储方向。
        let o = preview::orientation(path);
        let (cbw, cbh) = if o >= 5 && bw > 0 && bh > 0 { (bh, bw) } else { (bw, bh) };
        // 插值档回项目既定口径：mode=None 走高质量缩放（大倍率逐级减半，
        // 等价面积平均，屏幕档不留走样）；显式给了 mode 才按老路钉死插值档
        // 做对比测量。
        let (mut w, mut h, mut px) = match mode {
            Some(m) => {
                crate::dec::source_to_box_bgra_mode(&factory, &frame, cbw, cbh, Some(m))?
            }
            None => crate::dec::source_to_box_bgra_hq(&factory, &frame, cbw, cbh)?,
        };
        crate::dec::orient(&mut px, &mut w, &mut h, o);
        let (nw, nh) = if o >= 5 { (nh, nw) } else { (nw, nh) };
        Ok(View { w, h, nw, nh, px })
    }
}

/// WIC 整幅、**存储方向不摆正**。只给显影线（`rawler_scaled_emit`）用：
/// 那条线约定"往外交未摆正的像素，摆正由调用方做一次"，而 `wic_view` 内部
/// 已经转过了，两处都转就是转两次（竖拍档变横图）。
/// 拿不到像素（无编解码器 / 格式不认）返回 None，调用方回落 rawler 显影。
/// 系统没有解码器的容器（扩展名）。WIC 的 `CreateDecoderFromFilename` 在
/// 找不到组件时要花 90~240ms 才失败，同一容器每开一张都白花一次。
static WIC_NO_CODEC: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    std::sync::OnceLock::new();

fn wic_no_codec() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    WIC_NO_CODEC.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

const WINCODEC_ERR_COMPONENTNOTFOUND: windows::core::HRESULT =
    windows::core::HRESULT(0x88982F50u32 as i32);

unsafe fn wic_full_stored(path: &str) -> Option<(u32, u32, Vec<u8>)> {
    unsafe {
        let factory = FACTORY.with(|f| f.clone());
        // **这个容器系统根本没装解码器**就记一笔，下次同扩展名直接跳过。
        // 不然每开一张 PEF/RAF 都要先花 90~240ms 让 WIC 找一遍组件再报
        // `WINCODEC_ERR_COMPONENTNOTFOUND`——纯浪费，而且每张都白花一次。
        // 按扩展名记（编解码器是按容器的，不是按文件的），一个会话一张表。
        let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        if wic_no_codec().lock().map(|g| g.contains(&ext)).unwrap_or(false) {
            return None;
        }
        let d = factory.CreateDecoderFromFilename(
            &HSTRING::from(path),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        );
        let decoder = match d {
            Ok(v) => v,
            Err(e) => {
                // 只有"找不到组件"才是容器级的；其它错误（文件坏了、权限）
                // 是这一张的事，不能记到扩展名头上。
                if e.code() == WINCODEC_ERR_COMPONENTNOTFOUND {
                    if let Ok(mut g) = wic_no_codec().lock() {
                        g.insert(ext);
                    }
                }
                return None;
            }
        };
        let frame = decoder.GetFrame(0).ok()?;
        let (mut nw, mut nh) = (0u32, 0u32);
        frame.GetSize(&mut nw, &mut nh).ok()?;
        crate::dec::source_to_box_bgra_mode(&factory, &frame, nw, nh, None).ok()
    }
}

/// 超大图放大时补的那一层清晰区：只解屏上这一块，1:1 不缩放。
/// 只走 WIC——自写的 hdr/exr/psd 解析器没有局部解码能力，返回 None
/// 就是"这张没有清晰层"，查看器继续用封顶帧。
/// 带 EXIF 方向标记的也跳过：那块矩形是按摆正后的坐标算的，没摆正会对不上。
/// RAW 也跳过：系统装了相机编解码包时 WIC 出的是它自己显影的脸，
/// 叠在 rawler 显影的底图上就是一块两色的补丁（2026-11-15 看图口径：RAW 只认显影一张脸）。
pub fn decode_region(path: &str, x: u32, y: u32, w: u32, h: u32) -> Option<View> {
    if preview::is_raw(path) || preview::orientation(path) > 1 {
        return None;
    }
    unsafe {
        let factory = FACTORY.with(|f| f.clone());
        let decoder = factory
            .CreateDecoderFromFilename(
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
    // EXR 按块直接累加到目标盒，不解整幅 f32（见 exrfast）。口径和下面
    // image 库那条完全一致，同一条 tone_map；不支持的档再回落。
    if crate::exrfast::enabled()
        && path.rsplit('.').next().is_some_and(|e| e.eq_ignore_ascii_case("exr"))
    {
        if let Some(v) = crate::exrfast::decode_view(path, bw, bh) {
            return Some(v);
        }
    }
    if is_hdr(path) {
        // 图有多大解多大：放大看细节时按 4096 封顶，整屏就一直是拉伸出来的。
        let (nw, nh) = crate::hdr::size(path).unwrap_or((0, 0));
        let (bw, bh) = if bw == 0 || bh == 0 {
            (
                if nw > 0 { nw } else { 4096 },
                if nh > 0 { nh } else { 4096 },
            )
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 小预览判据：预览源长边不到屏幕框一半就回落真解码。只比屏幕框，不掺原图尺寸。
    #[test]
    fn preview_too_small_half_screen_box() {
        // OM-5 这张：预览 160，屏幕框 1920×1080 → 160*2=320 < 1920 → 回落
        assert!(preview_too_small(160, 1920, 1080));
        // 正常预览 1600×1200（长边 1600）对 1920 框：3200 >= 1920 → 用预览
        assert!(!preview_too_small(1600, 1920, 1080));
        // 恰好一半 = 960：不回落（严格小于才算小）
        assert!(!preview_too_small(960, 1920, 1080));
        assert!(preview_too_small(959, 1920, 1080));
        // 框 0（调用方要求全幅）→ 不回落，交给别的判据
        assert!(!preview_too_small(160, 0, 0));
    }

    /// 现编一张 400×300 的 JPEG（不带 EXIF）。
    fn jpg_plain() -> Vec<u8> {
        let img = image::DynamicImage::new_rgb8(400, 300);
        let mut b = std::io::Cursor::new(Vec::new());
        img.write_to(&mut b, image::ImageFormat::Jpeg).unwrap();
        b.into_inner()
    }

    /// 给 JPEG 补一段 APP1 EXIF，只带一个方向档（小端 TIFF），插在 SOI 后面。
    /// WIC 解像素不受影响，方向由我们自己的嗅探读走。
    fn with_orientation(jpg: &[u8], o: u16) -> Vec<u8> {
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"II");
        tiff.extend_from_slice(&42u16.to_le_bytes());
        tiff.extend_from_slice(&8u32.to_le_bytes()); // IFD0 在块内偏移 8
        tiff.extend_from_slice(&1u16.to_le_bytes()); // 一条
        tiff.extend_from_slice(&0x0112u16.to_le_bytes()); // Orientation
        tiff.extend_from_slice(&3u16.to_le_bytes()); // SHORT
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&o.to_le_bytes());
        tiff.extend_from_slice(&0u32.to_le_bytes()); // 下一个 IFD：没有
        let mut out = vec![0xFF, 0xD8];
        let seg = (2 + 6 + tiff.len()) as u16;
        out.extend_from_slice(&[0xFF, 0xE1]);
        out.extend_from_slice(&seg.to_be_bytes());
        out.extend_from_slice(b"Exif\0\0");
        out.extend_from_slice(&tiff);
        out.extend_from_slice(&jpg[2..]);
        out
    }

    /// `open_long` 的盒子要按存储宽高算：EXIF 竖排（o=6）的档存的是横着的，
    /// 解完 orient 换回来，交出去的长边必须真的贴到要的那一档。按摆正口径算
    /// 盒子会短一截（要 300 交 225），摘下来的悬浮图按这对尺寸追着取档，
    /// 取回来还是不够，就卡在原地一趟趟白解。
    #[test]
    fn open_long_hits_the_requested_long_edge() {
        init_com(); // WIC 要 COM，浮窗那两条线程也是进来先做这一步
        let dir = std::env::temp_dir().join("xsee_job_test");
        std::fs::create_dir_all(&dir).unwrap();

        // 不带方向：存的就是横的，长边 = 要的档
        let plain = dir.join("open_long_plain.jpg");
        std::fs::write(&plain, jpg_plain()).unwrap();
        let t = open_long(plain.to_str().unwrap(), 300).unwrap();
        assert_eq!((t.img.w, t.img.h), (300, 225));
        std::fs::remove_file(&plain).ok();

        // o=6：存储 400×300，屏幕 300×400。要 300 长边就得真给 300。
        let rot = dir.join("open_long_rot6.jpg");
        std::fs::write(&rot, with_orientation(&jpg_plain(), 6)).unwrap();
        let t = open_long(rot.to_str().unwrap(), 300).unwrap();
        assert_eq!((t.img.w, t.img.h), (225, 300));
        // 小一档也贴
        let t = open_long(rot.to_str().unwrap(), 150).unwrap();
        assert_eq!((t.img.w, t.img.h), (113, 150));
        // 要的比原图还大：1:1，不凭空放大
        let t = open_long(rot.to_str().unwrap(), 5000).unwrap();
        assert_eq!((t.img.w, t.img.h), (300, 400));
        std::fs::remove_file(&rot).ok();
    }

    /// 自写的并行帐篷缩放必须和 `image` 的 `FilterType::Triangle` 同一张图：
    /// 逐像素平均差 ≤ 1 级、最大差 ≤ 3 级（两边都是 u8 落笔，末位差 1 正常）。
    #[test]
    fn bgra_resize_matches_image_triangle() {
        let (sw, sh) = (301usize, 193usize);
        let mut px = Vec::with_capacity(sw * sh * 4);
        let mut seed = 12345u64;
        for _ in 0..sw * sh {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let v = (seed >> 33) as u8;
            px.extend_from_slice(&[v, v.wrapping_add(37), v.wrapping_mul(3), 255]);
        }
        let src = image::RgbaImage::from_raw(sw as u32, sh as u32, px.clone()).unwrap();
        for &(tw, th) in &[(97u32, 61u32), (150, 96), (600, 400)] {
            let mine = bgra_resize(sw as u32, sh as u32, px.clone(), tw, th).unwrap();
            let theirs =
                image::imageops::resize(&src, tw, th, image::imageops::FilterType::Triangle)
                    .into_raw();
            assert_eq!(mine.len(), theirs.len());
            let mut worst = 0i32;
            let mut sum = 0i64;
            for (a, b) in mine.iter().zip(theirs.iter()) {
                let d = (*a as i32 - *b as i32).abs();
                worst = worst.max(d);
                sum += d as i64;
            }
            let mean = sum as f64 / mine.len() as f64;
            assert!(mean < 1.2, "缩放平均差 {mean:.2} 级（{sw}×{sh}→{tw}×{th}）");
            assert!(worst <= 4, "缩放最大差 {worst} 级（{sw}×{sh}→{tw}×{th}）");
        }
    }
}
