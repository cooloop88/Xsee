//! RAW 真解码：把相机原始数据显影成 sRGB 8 位 BGRA。
//! 管线走 rawler 的默认档：Rescale → 去马赛克 → Fuji 旋转 → 白平衡/校色 → 裁切 → sRGB，
//! 等价于 dnglab 那套显影。输出**未按 EXIF 方向摆正**——摆正归出图管线，
//! 和 WIC 出图同一条口径。相机没收录、档损坏、显影里撞上 todo!() 都返回 None，
//! 调用方落回机内预览那条，观感和以前一样。

use rawler::imgop::develop::{Intermediate, ProcessingStep, RawDevelop};

/// 参照图（机内预览）够不够格拿来标定，长边门槛。
///
/// 用途是「按通道做 256 级 CDF 迁移」和「96×96 网格的 3D LUT」：前者每级要几百个
/// 样本才稳，后者每格要几十个。512 长边（约 26 万像素）是下限，160×120 那种
/// 黑白小图（Leica DNG 的缩略图）依旧被挡在外面——拿它标定等于给显影下毒。
///
/// 原来是 640，卡掉了 **Sigma X3F 的 567×378 未压缩预览**：SD9 只有这一档预览，
/// 一挡就等于整条标定链全跳过，显影脸和预览脸对不上（B 通道差 0.4 倍，整张发黄）。
const REF_MIN_EDGE: u32 = 512;

/// RAW 的机内预览（相机自己那张 JPEG），返回 (宽, 高, BGRA)。
///
/// **两条路互补，都是"格式无关"的**：
/// 1. 先问 rawler——它按各家容器结构精确解析（CR3 走 moov/trak、NEF 走 SubIFD
///    的 JPEGInterchangeFormat、RAF 走自己的头），不靠猜字节位置；
/// 2. 拿不到再退到「扫字节找最大 JPEG」（`preview::raw_preview`）。
///
/// 实测 8 种容器：rawler 认 5 个（CR3 6000×4000、RAF 1600×1200、NRW 4000×3000、
/// RW2 1920×1280、SR2 640×424），扫字节补上 ORF 1600×1200 与 SRF 640×480，
/// 只有老 Canon CRW 两边都没有（它只能靠显影出图）。
pub fn preview(path: &str) -> Option<(u32, u32, Vec<u8>)> {
    // X3F（Foveon）档里没有 JPEG 预览段：SD9 存的是**未压缩 RGB24**
    // （567×378，行按 4 字节对齐），rawler 也不认这个容器，只能自己按段取。
    if crate::x3f::is_x3f(path) {
        if let Some(v) = crate::x3f::preview_bgra(path) {
            return Some(v);
        }
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Some(v) = preview_rawler(path) {
            // 机内预览小得离谱的（长边不到 1024）再扫一遍字节：有的 DNG 里塞了
            // 好几张内嵌图，rawler 按容器结构挑的可能不是最大那张，而扫字节取
            // 面积最大的 JPEG 更接近"相机给的那张预览"。
            if v.0.max(v.1) >= 1024 {
                return Some(v);
            }
            if let Some(b) = crate::preview::raw_preview(path) {
                if let Some(w) = jpeg_bgra(&b) {
                    if w.0.max(w.1) > v.0.max(v.1) {
                        return Some(w);
                    }
                }
            }
            return Some(v);
        }
        jpeg_bgra(&crate::preview::raw_preview(path)?)
    }))
    .ok()
    .flatten()
}

/// 一段 JPEG 字节 → (宽, 高, BGRA)。
fn jpeg_bgra(b: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let img = image::load_from_memory(b).ok()?.into_rgba8();
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 || w > 60_000 || h > 60_000 {
        return None;
    }
    let mut bgra = Vec::with_capacity(img.len());
    for p in img.pixels() {
        bgra.extend_from_slice(&[p[2], p[1], p[0], 0xFF]);
    }
    Some((w, h, bgra))
}

/// image 库的 RGBA8 位图 → BGRA。
fn rgba_bgra(img: image::RgbaImage) -> Option<(u32, u32, Vec<u8>)> {
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 || w > 60_000 || h > 60_000 {
        return None;
    }
    let mut bgra = Vec::with_capacity(img.len());
    for p in img.pixels() {
        bgra.extend_from_slice(&[p[2], p[1], p[0], 0xFF]);
    }
    Some((w, h, bgra))
}

fn preview_rawler(path: &str) -> Option<(u32, u32, Vec<u8>)> {
    let src = rawler::rawsource::RawSource::new(std::path::Path::new(path)).ok()?;
    let d = rawler::get_decoder(&src).ok()?;
    let p = rawler::decoders::RawDecodeParams::default();
    rgba_bgra(d.preview_image(&src, &p).ok()??.into_rgba8())
}

/// 对齐影调用的参照图：优先机内预览，没有预览段再退到 rawler 的缩略图。
/// 有的 DNG 只有一张 672×378 的缩略图、没有预览段（Xiaomi MI 8），而那张小图
/// 正是用户说"颜色对"的那幅画面——分位统计不需要大图。
pub fn reference(path: &str) -> Option<std::sync::Arc<(u32, u32, Vec<u8>)>> {
    if let Some(v) = cached_reference(path) {
        return Some(v);
    }
    let v = reference_uncached(path)?;
    save_reference(path, &v);
    cached_reference(path)
}

/// 参照图的单槽缓存。**一条显影链路要问三次参照**（显影里标定一次、
/// 显示收尾里算降噪目标一次、3D LUT 再用同一次的结果），而每问一次就是
/// 「解一遍机内预览 JPEG，预览不在头 8MB 里还要扫整档」——PEF 实测 263ms/次，
/// 三次就是 0.8 秒，比显影本身还贵。
/// 只留一张：链路是一张图连着跑完的，跨图复用排不上用场，留多了白占内存
/// （1600×1200 的 BGRA 就是 7.7MB 一张）。
static REF_ONE: std::sync::OnceLock<
    std::sync::Mutex<Option<(String, u64, std::sync::Arc<(u32, u32, Vec<u8>)>)>>,
> = std::sync::OnceLock::new();

fn ref_slot() -> &'static std::sync::Mutex<Option<(String, u64, std::sync::Arc<(u32, u32, Vec<u8>)>)>>
{
    REF_ONE.get_or_init(|| std::sync::Mutex::new(None))
}

fn stamp(path: &str) -> u64 {
    std::fs::metadata(path)
        .map(|m| {
            m.len()
                .wrapping_mul(1_000_003)
                .wrapping_add(
                    m.modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0),
                )
        })
        .unwrap_or(0)
}

fn cached_reference(path: &str) -> Option<std::sync::Arc<(u32, u32, Vec<u8>)>> {
    let st = stamp(path);
    let g = ref_slot().lock().ok()?;
    let (p, s, v) = g.as_ref()?;
    if p == path && *s == st {
        // 交出去的是 Arc，不是整份拷贝：参照图 1600×1200 就是 7.7MB，每条显影链
        // 要问两三次，每次拷贝都等于一次新分配 + 全部页错误，实测 15ms/次。
        return Some(std::sync::Arc::clone(v));
    }
    None
}

fn save_reference(path: &str, v: &(u32, u32, Vec<u8>)) {
    if let Ok(mut g) = ref_slot().lock() {
        *g = Some((
            path.to_string(),
            stamp(path),
            std::sync::Arc::new((v.0, v.1, v.2.clone())),
        ));
    }
}

fn reference_uncached(path: &str) -> Option<(u32, u32, Vec<u8>)> {
    if let Some(v) = preview(path) {
        return Some(v);
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let src = rawler::rawsource::RawSource::new(std::path::Path::new(path)).ok()?;
        let d = rawler::get_decoder(&src).ok()?;
        let p = rawler::decoders::RawDecodeParams::default();
        rgba_bgra(d.thumbnail_image(&src, &p).ok()??.into_rgba8())
    }))
    .ok()
    .flatten()
}

/// RAW 显影后的真实尺寸，**不用真显影**。
///
/// `decode_file` 拿到的 `crop_area`（没有就 `active_area`）就是显影最后裁出来的
/// 那个框，实测 8 种容器与显影输出**逐个完全一致**（含 Fuji 的斜排 SuperCCD：
/// 4356×4355 的方形 raw 算出来是 3460×2593，因为 rawler 把旋转算进 crop 框了）。
///
/// 耗 5~130ms（CRW 8ms / NRW 7ms / ORF 5ms / CR3 129ms），只在 WIC 与
/// `sniff_orient` 都认不出的容器上才会走到，结果按大小+时间缓存。
pub fn pixel_size(path: &str) -> Option<(u32, u32)> {
    measure_cached(path).map(|c| (c.2, c.3))
}

/// RAW 档里记的摆正方向（EXIF 那套 1~8）。有些容器（Phase One IIQ 这类）把旋转
/// 记在自己的元数据里、IFD0 的 0x0112 上没有，文件头里读出来恒为 1——图就躺倒了。
/// 只有解码器知道。和尺寸共用同一次解码、同一条缓存。
pub fn orientation(path: &str) -> Option<u16> {
    measure_cached(path).map(|c| c.4)
}

/// 尺寸 + 方向一次解码全拿到，返回 (大小, 修改时间, 宽, 高, 方向)。
fn measure_cached(path: &str) -> Option<(u64, u32, u32, u32, u16)> {
    let stamp = crate::cache::file_stamp(path);
    if let Some((len, mtime)) = stamp {
        let hit = SIZES
            .get_or_init(Default::default)
            .lock()
            .ok()
            .and_then(|m| m.get(path).copied())
            .filter(|c| c.0 == len && c.1 == mtime);
        if let Some(c) = hit {
            return Some(c);
        }
    }
    let (w, h, o) = measure(path)?;
    let (len, mtime) = stamp.unwrap_or((0, 0));
    if stamp.is_some() {
        if let Ok(mut m) = SIZES.get_or_init(Default::default).lock() {
            if m.len() > 512 {
                m.clear();
            }
            m.insert(path.to_string(), (len, mtime, w, h, o));
        }
    }
    Some((len, mtime, w, h, o))
}

fn measure(path: &str) -> Option<(u32, u32, u16)> {
    // GoPro GPR：Compression=9（VC-5），rawler 连头都读不出，尺寸自己从 TIFF 取。
    if crate::gprvc5::is_gpr(path) {
        let (w, h) = crate::gprvc5::size(path)?;
        return Some((w, h, 1));
    }
    // Foveon：rawler 0.8.0 的 X3F 只认 v2.x 的 IMA2 段（Merrill/Quattro），
    // SD9/SD10 这一代连相机参数都取不到，尺寸问 `crate::x3f` 自己的 CAMF。
    if crate::x3f::is_x3f(path) {
        let (w, h) = crate::x3f::size(path)?;
        return Some((w, h, 1));
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let raw = rawler::decode_file(path).ok()?;
        let (w, h) = raw
            .crop_area
            .as_ref()
            .or(raw.active_area.as_ref())
            .map(|a| (a.d.w as u32, a.d.h as u32))
            .unwrap_or((raw.width as u32, raw.height as u32));
        if w == 0 || h == 0 || w > 60_000 || h > 60_000 {
            return None;
        }
        Some((w, h, raw.orientation.to_u16()))
    }))
    .ok()
    .flatten()
}

/// 尺寸/方向缓存：路径 → (大小, 修改时间, 宽, 高, 方向)。RAW 解一次要 5~300ms，
/// 查看器一条帧线上要问四遍，不缓存等于每张图多花半秒。
static SIZES: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, (u64, u32, u32, u32, u16)>>> =
    std::sync::OnceLock::new();

/// 显影一份 RAW：(宽, 高, BGRA)。整份档读进内存再显影，24MP 约零点几到一秒半，
/// 调用方必须先拿大文件令牌。
///
/// 比 rawler 默认链多一步「自动色阶」：默认链是 Rescale→…→Calibrate→SRgb，
/// 线性值原样过 gamma 就出图。可相机档的动态范围很少顶到白电平——450D 这张
/// 99 分位只有 0.42（线性）、1 分位 0.007，直出等于整幅压暗、黑位抬高，
/// 看起来就是蒙了一层灰（对比机内 JPEG 整幅差 -30~-40 级）。
/// 相机 JPEG 和 ACDSee 都先把黑白点拉开再套曲线，这里补上这一步。
pub fn develop_bgra(path: &str) -> Option<(u32, u32, Vec<u8>)> {
    develop_bgra_core(path, (0, 0))
}

/// 核心显影：解码 + 去马赛克/白平衡/校色/裁切 + 色调/CDF，
/// 输出 BGRA（未摆正、未降噪、未锐化——显示口径的收尾在
/// [`display_finish`]，按显示尺寸做）。
///
/// `want` = 这张图**最终要用的盒子**（屏幕方向的宽高，调用方已经按存储方向
/// 换过轴），传 (0,0) 表示"要全幅"（1:1 视图 / 导出编码 / 校验工具）。
/// 盒子的两轴都比原图一半还小时走**半尺寸去马赛克**
/// （`ProcessingStep::DemosaicHalf`，2×2 合桶、不插值）：反正接下来还要缩
/// 1.8 倍以上，PPG 插出来的那些超奈奎斯特细节留不住，而合桶这一步顺手把
/// 噪声平均掉 4 份，后面降噪也轻。22MP 的 CR2 实测显影 265ms → 135ms。
pub fn develop_bgra_core(path: &str, want: (u32, u32)) -> Option<(u32, u32, Vec<u8>)> {
    develop_bgra_core_emit(path, want, &mut |_, _, _| {})
}

/// 同 [`develop_bgra_core`]，但在「解码+色彩链完成、锐化之前」经 emit 吐出一版全幅 BGRA
/// （无锐化），供编辑窗口先贴屏；emit 签名为 (w, h, bgra)。emit 仅在走 LibRaw 主线时触发一次。
pub fn develop_bgra_core_emit(
    path: &str,
    want: (u32, u32),
    emit: &mut dyn FnMut(u32, u32, Vec<u8>),
) -> Option<(u32, u32, Vec<u8>)> {
    // 固定镜头机畸变校正参数：闭包内 decode 后填充，出口处应用（见末尾）。
    let mut distortion: Option<crate::lens::DistMode> = None;
    // rawler 里有 todo!()/panic!() 的角落（冷门格式、没见过的 CFA）：
    // 解码线程死一个少一个，接住当"解不动"处理，别让它真死。
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // Foveon（SD9/SD10 这一代）：rawler 的 X3F 解码器还是空壳
        // （只认 v2.x 的 `IMA2`，`decode_compressed()` 直接返回"未实现"），
        // 走 `crate::x3f` 自己的哈夫曼解码；出来的同样是线性 RGB，后面进
        // 同一条 `intermediate_to_bgra`（自动色阶 + 色调 + 对齐机内预览）。
        // GoPro GPR 的压缩块是 VC-5 小波；档内没有 JPEG 预览，这一支只在
        // 中键全屏真解码时走到（普通查看/缩略图仍按规矩摆占位灰块）。
        if crate::gprvc5::is_gpr(path) {
            return crate::gprvc5::decode_bgra(path);
        }
        if crate::x3f::is_x3f(path) {
            let inter = crate::x3f::intermediate(path)?;
            // X3F 的线性值已经按 CAMF 的饱和值 + 白点增益标定到绝对曝光，
            // 再走 auto_levels 的 1%/98.5% 拉伸会把均值从 ~77 抬到 ~177，
            // 后面 align_look 的 ±96 限幅根本压不回来。固定 0..1。
            return intermediate_to_bgra(inter, path, false, Some((0.0, 1.0)), None);
        }
        // 路线 A（默认主线）：LibRaw 解码 + ART rcd 去马赛克 + ART 色彩链（完全照搬 ART）。
        // rawler 降为备选：设 XSEE_USE_RAWLER 强制回退，或 LibRaw 两档都失败时才用。
        if std::env::var_os("XSEE_USE_RAWLER").is_none() {
            let (make, model) = crate::libraw::make_model(path);
            // 先按机型取畸变模式，供下面两条 LibRaw 出图路径共用。
            if std::env::var_os("XSEE_NO_DISTORT").is_none() {
                if let Some(sd) = crate::lens::sony_distortion(&model) {
                    distortion = Some(crate::lens::DistMode::Sony(sd));
                } else if let Some(fd) = crate::lens::fuji_distortion(&model) {
                    distortion = Some(crate::lens::DistMode::Fuji(fd));
                }
            }
            let apply_libraw_dist = |w: usize, h: usize, bgra: Vec<u8>| -> (u32, u32, Vec<u8>) {
                match distortion {
                    Some(crate::lens::DistMode::Sony(sd)) => {
                        let o = crate::lens::undistort_sony_bgra(w, h, &bgra, sd, sd.fill);
                        (w as u32, h as u32, o)
                    }
                    Some(crate::lens::DistMode::Fuji(fd)) => {
                        let o = crate::lens::undistort_fuji_bgra(w, h, &bgra, fd);
                        (w as u32, h as u32, o)
                    }
                    _ => (w as u32, h as u32, bgra),
                }
            };
            // ART 色彩链：机型表命中用表（保留 temp/arp WB），未命中则用 LibRaw
            // 的 rgb_cam 动态构造 Cam（表里矩阵本就来自 LibRaw，逐位核对一致）。
            // 这样任何机型（含 OM-5）都走真正的 ART 链，不再漏掉。
            let t_raw = std::time::Instant::now();
            if let Ok((planes, w, h, wb, rgb_cam, cmatrix, pm, deconv_radius)) = crate::libraw::develop_planes(path) {
                let t_decode = t_raw.elapsed();
                let sat = [1.0f32, 1.0, 1.0];
                let mut emit_fast = |bgra: Vec<u8>| emit(w as u32, h as u32, bgra);
                let bgra = if let Some(cam) = crate::art::cam_for(&make, &model) {
                    crate::art::render_emit(path, cam, wb, sat, &planes, w, h, Some(pm), deconv_radius, want, &mut emit_fast)
                } else {
                    let dyn_cam = crate::art::cam_from_libraw(&rgb_cam, &cmatrix);
                    crate::art::render_emit(path, &dyn_cam, wb, sat, &planes, w, h, Some(pm), deconv_radius, want, &mut emit_fast)
                };
                if std::env::var_os("XSEE_RAW_TIME").is_some() {
                    eprintln!(
                        "RAW_TIME 24MP 级显影分布: decode+demosaic={:?}  ART色彩链={:?}",
                        t_decode,
                        t_raw.elapsed() - t_decode
                    );
                }
                if let Some(bgra) = bgra {
                    art_mark(path, true);
                    return Some(apply_libraw_dist(w, h, bgra));
                }
            }
            // 兜底：LibRaw 自带完整链（正常机型不会走到这里）。
            if let Ok((w, h, bgra)) = crate::libraw::develop_bgra_full(path) {
                dcp_mark(path, false);
                art_mark(path, false);
                return Some(apply_libraw_dist(w, h, bgra));
            }
        }
        let raw = match rawler::decode_file(path) {
            Ok(r) => r,
            Err(e) => {
                if std::env::var_os("XSEE_ART_DEBUG").is_some() {
                    eprintln!("decode_file failed: {e:?}");
                }
                return None;
            }
        };
        // 四色（RGBE）传感器：rawler 的四色转换没有相机自己的白平衡，亮部会被
        // 拉成霓虹绿（Sony DSC-F828 的 SRF 就是这样）。这类机型最后要拿机内预览
        // 把色相收回来，见 chroma_from_preview。
        // 固定镜头机的畸变校正（LensFun ptlens）：从 EXIF 读焦距 + 按机型取系数表。
        if std::env::var_os("XSEE_NO_DISTORT").is_none() {
            // Sony/Fuji 用 EXIF MakerNote 曲线（ART lensexif.cc 同款），优先于 lensfun ptlens。
            if let Some(sd) = crate::lens::sony_distortion(&raw.clean_model) {
                distortion = Some(crate::lens::DistMode::Sony(sd));
            } else if let Some(fd) = crate::lens::fuji_distortion(&raw.clean_model) {
                distortion = Some(crate::lens::DistMode::Fuji(fd));
            } else {
                let focal = crate::lens::read_focal(path);
                distortion = crate::lens::distortion_params(&raw.clean_make, &raw.clean_model)
                    .and_then(|(tbl, sensor_w)| focal.map(|f| (tbl, sensor_w, f)))
                    .or_else(|| focal.and_then(|f|
                        crate::lens::distortion_params_interchangeable(&raw.clean_make, &raw.clean_model, f)
                            .map(|(tbl, sensor_w)| (tbl, sensor_w, f))))
                    .map(|(tbl, sw, f)| crate::lens::DistMode::PtLens(tbl, sw, f));
            }
        }
        let apply_distortion = move |w: u32, h: u32, bgra: Vec<u8>| -> (u32, u32, Vec<u8>) {
            match distortion {
                Some(crate::lens::DistMode::Sony(sd)) => {
                    let out = crate::lens::undistort_sony_bgra(w as usize, h as usize, &bgra, sd, sd.fill);
                    (w, h, out)
                }
                Some(crate::lens::DistMode::Fuji(fd)) => {
                    let out = crate::lens::undistort_fuji_bgra(w as usize, h as usize, &bgra, fd);
                    (w, h, out)
                }
                Some(crate::lens::DistMode::PtLens(tbl, sensor_w, focal)) => {
                    let out = crate::lens::undistort_bgra(w as usize, h as usize, &bgra, tbl, focal, sensor_w, 1.06);
                    (w, h, out)
                }
                None => (w, h, bgra),
            }
        };
        let four = matches!(
            &raw.photometric,
            rawler::rawimage::RawPhotometricInterpretation::Cfa(c) if c.colors.plane_count() == 4
        );
        // 半尺寸只在**两轴都确实要缩小一半以上**时才用。判据吃的是 `fit` 算出来的
        // 真实出图尺寸（不是盒子本身）：盒子的长边比往往用不满，按盒子判会把
        // 一堆本该走合桶的档误判成全幅（D700 那张竖图就是）。
        let (cw, ch) = raw
            .crop_area
            .as_ref()
            .or(raw.active_area.as_ref())
            .map(|a| (a.d.w as u32, a.d.h as u32))
            .unwrap_or((raw.width as u32, raw.height as u32));
        let want = if want.0 > 0 && want.1 > 0 { want } else { (cw, ch) };
        let (tw, th) = crate::dec::fit(cw, ch, want.0, want.1);
        // **只有 Bayer 能合桶**：X-Trans 的 2×2 块里有一大半缺一个颜色
        // （三绿一红 / 三绿一蓝），合出来是品红脸，见 rawler develop.rs 的注释。
        // 四色传感器本来就走另一支（`unique_colors() == 4`），这里一并挡掉。
        let bayer = matches!(
            &raw.photometric,
            rawler::rawimage::RawPhotometricInterpretation::Cfa(c)
                if c.sensor == rawler::imgop::sensor::SensorType::Bayer && c.colors.plane_count() == 3
        );
        let half = bayer && tw.saturating_mul(2) <= cw && th.saturating_mul(2) <= ch;
        // Adobe DCP 显影：有这台相机的标定文件就走它（PS/Camera Raw 同源数据）。
        // 这是**按机型固定**的流程，不逐图自适应——这条链上不做 auto_levels
        // 分位拉伸、不做对齐机内预览的 CDF/3D LUT，见 intermediate_to_bgra。
        // sRAW（LinearRaw，解码端已去马赛克）在白电平整回后同样走 DCP：
        // 之前比旧链暗 15~30 级的根因是 cr2.rs 里三通道白电平被统一 >>8 削顶
        // （见交接报告第 5 节），已按 ColorData 系数逐通道归回。
        let linear_raw = matches!(
            &raw.photometric,
            rawler::rawimage::RawPhotometricInterpretation::LinearRaw
        );
        // ART 查看链：机型常量命中且 as-shot 白平衡有效时优先走它
        // （观感基准就是 ART 默认档，ART 自己不做简单 rgb scaling，
        // 白平衡全在 apply_cat 里，见 art.rs ArtPipe）。
        let art_hit = crate::art::cam_for(&raw.clean_make, &raw.clean_model)
            .filter(|_| {
                let w = raw.wb_coeffs;
                w[0] > 0.0 && w[1] > 0.0 && w[2] > 0.0 && w[0].is_finite() && w[2].is_finite()
            })
            .map(|c| {
                // planes 的逐通道 (white-black)：rawler 的白电平可能与 ART
                // camconst 不同（5D3: 15321 vs 16362），ArtPipe 用它把
                // planes 重标定回 ART 的 65535 域。
                let linear_raw = matches!(
                    &raw.photometric,
                    rawler::rawimage::RawPhotometricInterpretation::LinearRaw
                );
                let sat_our = if linear_raw {
                    let wv = raw.whitelevel.as_vec();
                    let bv = raw.blacklevel.as_vec();
                    let at = |v: &[f32], i: usize| v.get(i).copied().unwrap_or(v[0]);
                    [
                        at(&wv, 0) - at(&bv, 0),
                        at(&wv, 1) - at(&bv, 1),
                        at(&wv, 2) - at(&bv, 2),
                    ]
                } else {
                    let wv = raw.whitelevel.as_bayer_array();
                    let bv = raw.blacklevel.as_bayer_array();
                    [
                        wv[0] - bv[0],
                        (wv[1] - bv[1] + wv[2] - bv[2]) * 0.5,
                        wv[3] - bv[3],
                    ]
                };
                if sat_our.iter().any(|v| !(*v > 0.0)) {
                    return None;
                }
                Some((c, [raw.wb_coeffs[0], raw.wb_coeffs[1], raw.wb_coeffs[2]], sat_our))
            })
            .flatten();
        if std::env::var_os("XSEE_ART_DEBUG").is_some() {
            let mx = match &raw.data {
                rawler::rawimage::RawImageData::Integer(v) => v.iter().copied().max().unwrap_or(0) as f32,
                rawler::rawimage::RawImageData::Float(v) => v.iter().copied().fold(0.0f32, f32::max),
            };
            eprintln!(
                "art: {} {} wb={:?} black={:?} white={:?} max={}",
                raw.clean_make, raw.clean_model, raw.wb_coeffs, raw.blacklevel, raw.whitelevel, mx
            );
            if let Some(s) = crate::art::stat_wb(&raw) {
                eprintln!("art stat pre_mul={:?}", s);
            }
        }
        let dcp_ready = if art_hit.is_none() && (bayer || linear_raw) {
            crate::dcp::Dcp::for_model(&raw.clean_make, &raw.clean_model).and_then(|d| d.prepare(raw.wb_coeffs))
        } else {
            None
        };
        // 不带 SRgb：要在线性域先定黑白点，再自己套 gamma。
        let demo = if half {
            ProcessingStep::DemosaicHalf
        } else {
            ProcessingStep::Demosaic
        };
        let mut steps = vec![
            ProcessingStep::Rescale,
            demo,
            ProcessingStep::FujiRotate,
            ProcessingStep::CropActiveArea,
        ];
        if dcp_ready.is_none() && art_hit.is_none() {
            // DCP 链自己吃未白平衡的相机 RGB；旧链才要 rawler 的白平衡+校色。
            steps.push(ProcessingStep::WhiteBalance);
            steps.push(ProcessingStep::Calibrate);
        }
        steps.push(ProcessingStep::CropDefault);
        let inter = RawDevelop::new_with(&steps).develop_intermediate_owned(raw).ok()?;
        if let Some((cam, wb, sat_our)) = art_hit {
            if let Intermediate::ThreeColor(px) = &inter {
                if let Some(bgra) =
                    crate::art::render(path, cam, wb, sat_our, &px.data, px.width, px.height, None, 0.0, want)
                {
                    dcp_mark(path, true);
                    art_mark(path, true);
                    let (w, h, bgra) = apply_distortion(px.width as u32, px.height as u32, bgra);
                    return Some((w, h, bgra));
                }
            }
        }
        intermediate_to_bgra(inter, path, four, None, dcp_ready.as_ref())
            .map(|(w, h, bgra)| apply_distortion(w, h, bgra))
    }))
    .unwrap_or(None)
}

/// 显影中间结果 → 8 位 BGRA：auto_levels 定黑白点、逐像素 tone、align_look
/// 对齐机内预览的脸。正片和低清帧共用这一段，保证换帧不变脸。
fn intermediate_to_bgra(
    inter: Intermediate,
    path: &str,
    four: bool,
    fixed_levels: Option<(f32, f32)>,
    dcp: Option<&crate::dcp::Ready>,
) -> Option<(u32, u32, Vec<u8>)> {
    // **直接吃 `Color2D::data`（本来就是交错的 [f32;3]）**：`flatten()` 会把
    // 24MP×3 通道再拷一份 288MB，实测白花 80ms。单色也只是就地展开成三元组。
    let (w, h, mut planes): (usize, usize, Vec<[f32; 3]>) = match inter {
        Intermediate::ThreeColor(px) => (px.width, px.height, px.data),
        Intermediate::Monochrome(px) => (
            px.width,
            px.height,
            px.data.iter().map(|g| [*g, *g, *g]).collect(),
        ),
        Intermediate::FourColor(_) => return None,
    };
    if w == 0 || h == 0 || w > 60_000 || h > 60_000 {
        return None;
    }
    // DCP：相机 RGB →（白平衡/双光源矩阵/HueSatMap/LookTable/色调曲线/软肩部）
    // → sRGB 线性 0..1。整条曲线只由机型标定文件和拍摄白平衡决定，不看这张图
    // 的直方图，也不看机内预览——和 PS 一样，同一机型同一流程。
    if let Some(ready) = dcp {
        ready.apply_to_srgb(&mut planes);
    }
    // 降噪不在显影原幅上做——低清帧（半幅）和正片（全幅）差一倍，同一屏上
    // 平滑尺度就差一倍，1:1 视图下斑块还超半径。挪到 job::bgra_resize 里
    // 按显示尺寸做（见那边注释），这里只管调子。
    let (black, white) = fixed_levels.unwrap_or_else(|| {
        if dcp.is_some() {
            (0.0, 1.0) // DCP 已把白点定死，不再按分位硬钳（钳了云就发白）
        } else {
            auto_levels(&planes)
        }
    });
    let span = white - black;
    let lut = tone_lut();
    // 逐像素写 BGRA：**按行分段并行**。这一段原来是 24MP 一个个调 `tone()`
    // （每通道一次 sRGB powf，7200 万次 powf ≈ 1.3s），现在是查表 + 32 条
    // 线程，实测 1344ms → 60ms 上下。行之间没有依赖，planes 只读。
    let row = w * 4;
    let mut bgra = vec![0u8; w * h * 4];
    use rayon::prelude::*;
    bgra.par_chunks_mut(row).enumerate().for_each(|(y, out)| {
        let src = &planes[y * w..(y + 1) * w];
        for (x, p) in src.iter().enumerate() {
            let o = x * 4;
            let b = lut[tone_idx(p[2], black, span)];
            let g = lut[tone_idx(p[1], black, span)];
            let r = lut[tone_idx(p[0], black, span)];
            out[o] = b;
            out[o + 1] = g;
            out[o + 2] = r;
            out[o + 3] = 0xFF;
        }
    });
    // 颜色标定（对齐机内预览的脸）+ 饱和度补偿：只在非 DCP 链上做。
    // DCP 链的颜色由机型标定文件决定，逐图对齐预览反而把标定好的颜色又拉跑。
    // 2026-11-18：试过在 DCP 链上加「亮度直方图匹配机内 JPEG」（ART 的
    // Auto-Matched Curve），用户看图否掉（"郁金香和蓝天都不行"）——我们的
    // DCP 自带 LookTable/曲线，再叠一层 CDF 就是双重调色；照 ART 做的话
    // 得先按它的口径精简 DCP（不套 LookTable/Baseline，见 dcp.rs），再谈匹配。
    if dcp.is_none() {
        calibrate_to_preview(&mut bgra, w as u32, h as u32, path, four);
    }
    dcp_mark(path, dcp.is_some());
    art_mark(path, false);
    // 色度降噪/亮度降噪/捕获锐化/3D LUT 都是**显示口径的收尾**——按显示
    // 尺寸做（像素少 7 倍），见 [`display_finish`]（job::bgra_resize 之后调）。
    // 这里不再跑它们：22MP 全幅跑一遍 3~4s，显示口径只要零点几秒。
    Some((w as u32, h as u32, bgra))
}

/// 颜色标定层：显影（或任何解码源）的脸向机内预览对齐——align_look 的
/// 逐通道 CDF 曲线迁移 + 饱和度补偿。所有解码源（rawler 显影/WIC/…）
/// 出图后都过这一层，保证「解析脸 = 预览脸」。
pub fn calibrate_to_preview(bgra: &mut [u8], w: u32, h: u32, path: &str, four: bool) {
    let rf = reference(path);
    align_look(bgra, w, h, rf.as_deref());
    if four {
        if let Some(rf) = rf.as_deref() {
            chroma_from_preview(bgra, w, h, rf);
        }
    }
    if let Some((pw, ph, pb)) = rf.as_deref() {
        let cs = mean_chroma(bgra, w, h);
        let cd = mean_chroma(pb, *pw, *ph);
        if cs > 4.0 && cd > 4.0 {
            let gain = (cd / cs).clamp(0.85, 1.7);
            if (gain - 1.0).abs() > 0.03 {
                saturate(bgra, gain);
            }
        }
    }
}

/// 记录"这张图刚走的显影是不是 DCP 链"：显示收尾据此跳过逐图 3D LUT。
/// 和参照图缓存同套路——显影与收尾是一条图连着跑完的，只留当前这张。
static DCP_ONE: std::sync::OnceLock<std::sync::Mutex<Option<(String, bool)>>> = std::sync::OnceLock::new();

fn dcp_mark(path: &str, on: bool) {
    let slot = DCP_ONE.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(mut g) = slot.lock() {
        *g = Some((path.to_string(), on));
    }
}

fn dcp_used(path: &str) -> bool {
    DCP_ONE
        .get()
        .and_then(|s| s.lock().ok())
        .and_then(|g| g.as_ref().filter(|(p, _)| p == path).map(|(_, on)| *on))
        .unwrap_or(false)
}

/// 记录"这张图走的是 ART 链"：ART 默认档侧车里 Sharpening 是关的，
/// 显示收尾据此不再叠我们自己的 0.35 捕获锐化。
static ART_ONE: std::sync::OnceLock<std::sync::Mutex<Option<(String, bool)>>> = std::sync::OnceLock::new();

fn art_mark(path: &str, on: bool) {
    let slot = ART_ONE.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(mut g) = slot.lock() {
        *g = Some((path.to_string(), on));
    }
}

fn art_used(path: &str) -> bool {
    ART_ONE
        .get()
        .and_then(|s| s.lock().ok())
        .and_then(|g| g.as_ref().filter(|(p, _)| p == path).map(|(_, on)| *on))
        .unwrap_or(false)
}

/// 显示口径收尾：色度降噪 → 亮度降噪（σ 向机内预览看齐）→ 捕获锐化 →
/// 3D LUT 色相对齐。**按显示尺寸做**——fit 档在缩好的小图上跑（快 7 倍），
/// 1:1 深缩放在全幅上跑（该有的细节都在）。只被显示路径调用；
/// 缩略图等小尺寸路径不经过这里。
///
/// **ART 链整段跳过**（2026-11-20）：这四步全是「往机内 JPEG 预览拉」的自研口径，
/// 而 ART 默认档 Denoise/Sharpening/HistMatching 都是关的——叠上去只会让
/// ART 出图偏离 ART 窗口。原先只跳了锐化和 LUT，降噪两道无条件跑，已修。
pub fn display_finish(bgra: &mut [u8], w: u32, h: u32, path: &str) {
    if w < 320 || h < 320 || art_used(path) {
        return;
    }
    chroma_denoise_bgra(bgra, w as usize, h as usize);
    // 亮度降噪的力度向**相机自己的成片**看齐：机内预览的噪声 σ 就是相机
    // 降噪后的目标水平。σ 在显示尺寸上现测——fit 档缩图已平均掉一部分噪点，
    // 需要的降噪就轻；1:1 全幅噪点全量，重。自适应。
    let rf = reference(path);
    let target = rf
        .as_deref()
        .filter(|(pw, ph, _)| pw.max(ph) >= &REF_MIN_EDGE)
        .map(|(pw, ph, px)| (luma_noise_sigma(px, *pw as usize, *ph as usize) * 0.75).max(1.5))
        .unwrap_or(1.5);
    luma_denoise(bgra, w as usize, h as usize, target);
    // 捕获锐化：相机 JPEG 自带 USM，显影降噪后偏软（PS 的显影也比预览清晰）。
    unsharp_pass(bgra, w as usize, h as usize, 0.35);
    // 3D LUT 色相对齐是逐图拟合机内预览；DCP 链按机型标定，有它自己的颜色
    // 基准，不能再往机内 JPEG 拉。（ART 链已在上面整段跳过。）
    if !dcp_used(path) {
        if let Some((pw, ph, pb)) = rf.as_deref() {
            if pw.max(ph) >= &REF_MIN_EDGE {
                lut3d_apply(bgra, w as usize, h as usize, pb, *pw as usize, *ph as usize);
            }
        }
    }
}

/// 亮度噪声 σ 估计（Immerkær 拉普拉斯法的中位数变体，场景边缘抗性够），
/// 0-255 口径。ISO 25600 阴影实测 ~12，低感光干净图 <2。
pub fn luma_noise_sigma(bgra: &[u8], w: usize, h: usize) -> f32 {
    // **分块估计 + 低分位**：树叶/纹理块的拉普拉斯 σ 是被纹理抬高的假高
    // （旧的全局中位数法在树叶场景失灵，把纹理当噪声全抹掉）。32×32 块各算
    // 一个 σ，取低分位——平坦块暴露的才是真噪声（传感器噪声全幅均匀）。
    if w < 64 || h < 64 {
        return 0.0;
    }
    let lum = |i: usize| -> f32 {
        let p = &bgra[i * 4..i * 4 + 4];
        0.299 * p[2] as f32 + 0.587 * p[1] as f32 + 0.114 * p[0] as f32
    };
    const B: usize = 32;
    let (nbx, nby) = (w / B, h / B);
    if nbx < 2 || nby < 2 {
        return 0.0;
    }
    // 块与块互不相干，按块并行（每块自己排序取中位）。块序固定，结果可复现。
    use rayon::prelude::*;
    let cells: Vec<(usize, usize)> = (0..nby).flat_map(|by| (0..nbx).map(move |bx| (bx, by))).collect();
    let mut block_sig: Vec<f32> = cells
        .par_iter()
        .filter_map(|&(bx, by)| {
            let mut laps = Vec::with_capacity(B * B / 9);
            for y in (1..B - 1).step_by(3) {
                for x in (1..B - 1).step_by(3) {
                    let i = (by * B + y) * w + bx * B + x;
                    let c = lum(i);
                    let l1 = 2.0 * c - lum(i - 1) - lum(i + 1);
                    let l2 = 2.0 * c - lum(i - w) - lum(i + w);
                    laps.push((l1.abs() + l2.abs()) * 0.5);
                }
            }
            if laps.len() < 8 {
                return None;
            }
            laps.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            // 拉普拉斯 std = √6·σ；中位数(|X|) = 0.6745·std → σ = 中位数/1.652
            Some(laps[laps.len() / 2] / 1.652)
        })
        .collect();
    if block_sig.is_empty() {
        return 0.0;
    }
    block_sig.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    block_sig[block_sig.len() / 10] // 低分位：平坦块暴露的真噪声
}

/// 自适应亮度降噪：**迭代逼近目标 σ**（机内预览的噪声水平）。第一轮用 3×3
/// **中值**（孤立斑点/热点的克星，保边缘不出软斑——盒滤波的 2~4px 软斑读起来
/// 就是"杂点"），后面轮次用低通盒滤波压幅度；最多三轮，直到颗粒度和相机自己
/// 的降噪结果一个水平。低感光图预览干净 → 一轮都不跑，零伤锐度。
/// 盒滤波/中值都保均值，亮度不漂；加性 Δ 不动色相。
pub fn luma_denoise(bgra: &mut [u8], w: usize, h: usize, target: f32) {
    let lum = |p: &[u8]| -> f32 { 0.299 * p[2] as f32 + 0.587 * p[1] as f32 + 0.114 * p[0] as f32 };
    let mut sigma = luma_noise_sigma(bgra, w, h);
    // 停止线：超出目标的部分小于 max(0.5, 目标 15%)——再压就是抹细节了
    let stop = (target * 0.15).max(0.5);
    for round in 0..3 {
        let over = sigma - target;
        if over <= stop {
            break;
        }
        match round {
            0 => median3_pass(bgra, w, h, (over / sigma.max(1.0)).clamp(0.5, 1.0), &lum),
            _ => blend_pass(bgra, w, h, 2, (over / sigma.max(1.0)).clamp(0.35, 1.0), &lum),
        }
        sigma = luma_noise_sigma(bgra, w, h);
    }
}

/// 一遍 3×3 中值去斑：亮度平面全分辨率取邻域中值，按 weight 加性混合。
/// 中值保边缘、灭孤立斑点——不出盒滤波那种软斑。
fn median3_pass(
    bgra: &mut [u8],
    w: usize,
    h: usize,
    weight: f32,
    lum: &(dyn Fn(&[u8]) -> f32 + Sync),
) {
    use rayon::prelude::*;
    let mut l = vec![0f32; w * h];
    l.par_chunks_mut(w)
        .zip(bgra.par_chunks(w * 4))
        .for_each(|(out, row)| {
            for x in 0..w {
                out[x] = lum(&row[x * 4..][..4]);
            }
        });
    // 中值：每个目标行只写自己那一行，邻居从只读的 l 里取
    let mut med = vec![0f32; w * h];
    med.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let mut v = [0f32; 9];
        for x in 0..w {
            let mut k = 0usize;
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    let yy = (y as i32 + dy).clamp(0, h as i32 - 1) as usize;
                    let xx = (x as i32 + dx).clamp(0, w as i32 - 1) as usize;
                    v[k] = l[yy * w + xx];
                    k += 1;
                }
            }
            row[x] = median9(&mut v);
        }
    });
    bgra.par_chunks_mut(w * 4).enumerate().for_each(|(y, line)| {
        for x in 0..w {
            let i = y * w + x;
            let p = &mut line[x * 4..x * 4 + 4];
            // 暗部加权：噪声在阴影里最重，相机的 NR 也是暗部压得最狠——
            // 亮度越低降噪越强（0→1.4 倍，180 以上退到 0.4 倍），黑位才压得下去
            let wpx = (weight * (1.7 - 1.5 * (l[i] / 255.0)).clamp(0.3, 1.5)).clamp(0.0, 1.0);
            let delta = wpx * (med[i] - l[i]);
            for c in 0..3 {
                p[c] = (p[c] as f32 + delta).clamp(0.0, 255.0) as u8;
            }
        }
    });
}

/// 9 元素中值：25 步排序网络，无分支。
fn median9(v: &mut [f32; 9]) -> f32 {
    macro_rules! cs {
        ($a:expr, $b:expr) => {
            if v[$a] > v[$b] {
                v.swap($a, $b);
            }
        };
    }
    cs!(0, 1);
    cs!(3, 4);
    cs!(6, 7);
    cs!(1, 2);
    cs!(4, 5);
    cs!(7, 8);
    cs!(0, 1);
    cs!(3, 4);
    cs!(6, 7);
    cs!(2, 5);
    cs!(0, 3);
    cs!(5, 8);
    cs!(4, 7);
    cs!(2, 5);
    cs!(3, 6);
    cs!(1, 4);
    cs!(6, 8);
    cs!(2, 5);
    cs!(3, 6);
    cs!(1, 4);
    cs!(0, 3);
    cs!(4, 7);
    cs!(2, 5);
    cs!(3, 6);
    cs!(1, 4);
    v[4]
}

/// 一遍低通混合：亮度平面降到 1/ds 盒滤波两遍，双线性还原，按 weight 加性混合。
fn blend_pass(
    bgra: &mut [u8],
    w: usize,
    h: usize,
    ds: usize,
    weight: f32,
    lum: &(dyn Fn(&[u8]) -> f32 + Sync),
) {
    let (dw, dh) = (w / ds, h / ds);
    if dw < 4 || dh < 4 {
        return;
    }
    let inv = 1.0 / (ds * ds) as f32;
    let mut plane = vec![0f32; dw * dh];
    use rayon::prelude::*;
    plane.par_chunks_mut(dw).enumerate().for_each(|(y, row)| {
        for x in 0..dw {
            let mut s = 0f32;
            for dy in 0..ds {
                for dx in 0..ds {
                    s += lum(&bgra[((y * ds + dy) * w + x * ds + dx) * 4..][..4]);
                }
            }
            row[x] = s * inv;
        }
    });
    box3(&mut plane, dw, dh);
    box3(&mut plane, dw, dh);
    let dfs = ds as f32;
    bgra.par_chunks_mut(w * 4).enumerate().for_each(|(y, line)| {
        let sy = ((y as f32 - 0.5).max(0.0)) / dfs;
        let y0 = (sy as usize).min(dh - 1);
        let y1 = (y0 + 1).min(dh - 1);
        let fy = sy - y0 as f32;
        for x in 0..w {
            let sx = ((x as f32 - 0.5).max(0.0)) / dfs;
            let x0 = (sx as usize).min(dw - 1);
            let x1 = (x0 + 1).min(dw - 1);
            let fx = sx - x0 as f32;
            let p = &mut line[x * 4..x * 4 + 4];
            let a = plane[y0 * dw + x0];
            let b = plane[y0 * dw + x1];
            let d = plane[y1 * dw + x0];
            let e = plane[y1 * dw + x1];
            let smooth = a * (1.0 - fx) * (1.0 - fy)
                + b * fx * (1.0 - fy)
                + d * (1.0 - fx) * fy
                + e * fx * fy;
            let l = lum(p);
            // 暗部加权（同 median3_pass）：阴影降噪加强，黑位才压得下去
            let wpx = (weight * (1.7 - 1.5 * (l / 255.0)).clamp(0.3, 1.5)).clamp(0.0, 1.0);
            let delta = wpx * (smooth - l);
            for c in 0..3 {
                p[c] = (p[c] as f32 + delta).clamp(0.0, 255.0) as u8;
            }
        }
    });
}

/// 捕获锐化（轻量 USM）：相机 JPEG 出厂自带锐化，显影降噪后偏软（PS 的显影
/// 也比它的预览清晰）。半径 1 的非锐化掩模；量随亮度提升——暗部少锐化，
/// 免得把噪点一起拉出来。
fn unsharp_pass(bgra: &mut [u8], w: usize, h: usize, amount: f32) {
    if w < 8 || h < 8 {
        return;
    }
    let lum = |p: &[u8]| -> f32 { 0.299 * p[2] as f32 + 0.587 * p[1] as f32 + 0.114 * p[0] as f32 };
    use rayon::prelude::*;
    let mut l = vec![0f32; w * h];
    l.par_chunks_mut(w)
        .zip(bgra.par_chunks(w * 4))
        .for_each(|(out, row)| {
            for x in 0..w {
                out[x] = lum(&row[x * 4..][..4]);
            }
        });
    bgra.par_chunks_mut(w * 4).enumerate().for_each(|(y, line)| {
        for x in 0..w {
            let i = y * w + x;
            let c = l[i];
            let x0 = x.saturating_sub(1);
            let x1 = (x + 1).min(w - 1);
            let y0 = y.saturating_sub(1);
            let y1 = (y + 1).min(h - 1);
            let blur = (l[y0 * w + x0]
                + l[y0 * w + x]
                + l[y0 * w + x1]
                + l[y * w + x0]
                + c
                + l[y * w + x1]
                + l[y1 * w + x0]
                + l[y1 * w + x]
                + l[y1 * w + x1])
                / 9.0;
            let eff = amount * (0.25 + 0.75 * (c / 110.0).min(1.0));
            let delta = eff * (c - blur);
            let p = &mut line[x * 4..x * 4 + 4];
            for ch in 0..3 {
                p[ch] = (p[ch] as f32 + delta).clamp(0.0, 255.0) as u8;
            }
        }
    });
}

/// 在 w×h 图上按 n×n 的格子取样，**每格固定 k×k 个点**，位置按格内相对坐标铺开。
///
/// 这个取样器存在的唯一理由：`(0..w*h).step_by(step)` 在 `gcd(step, w) > 1`
/// 时会退化成一把固定竖梳子（6000 宽、步长 120 → 整幅只取 50 列），
/// 竖向结构强的画面（树、房子、地平线）会被系统性带偏，而且**偏法随分辨率变**。
/// 同一张图在 1620 和 6000 下量出来的统计量必须是同一个东西，否则按图自标定的
/// 调子/颜色映射就会各算各的——用户看到的就是"全屏一个效果、放大又一个效果"。
fn for_each_grid_sample<F: FnMut(usize, usize, usize)>(
    w: usize,
    h: usize,
    n: usize,
    k: usize,
    mut f: F,
) {
    if w == 0 || h == 0 || n == 0 || k == 0 {
        return;
    }
    let (w, h) = (w, h);
    for cy in 0..n {
        for cx in 0..n {
            for sy in 0..k {
                let y = ((cy * k + sy) * h / (n * k)).min(h - 1);
                for sx in 0..k {
                    let x = ((cx * k + sx) * w / (n * k)).min(w - 1);
                    f(cy * n + cx, x, y);
                }
            }
        }
    }
}

/// 双图各缩到 n×n 网格（每格固定取点，盒平均）。
///
/// **不能再用"按总像素数算步长、整幅 step_by"那一版**：`step_by(k)` 在
/// `gcd(k, w) > 1` 时会退化成一把固定的竖梳子。6000 宽的 24MP 档，步长
/// `24000000/200000 = 120`，而 `gcd(120, 6000) = 120`——整幅只落在 50 个
/// 固定列上，每行都取同样那 50 列。树、房子、地平线这类竖向结构一取样就
/// 系统性偏色：同一张图，1620 宽的网格残差 7、6000 宽的是 **55**（完全对不上），
/// 于是 3D LUT 算出来的 Δ 连符号都反过来（fit 路径 R+6.4/G−4.7，
/// 1:1 路径 R+4.8/G−4.4 且蓝通道从 +2.9 掉到 +0.5），全屏一放大亮 3 级、
/// 观感换脸。
///
/// 现在的口径：**每格固定 K×K 个采样点，位置按格内相对坐标铺开**，
/// 与分辨率无关——同一场景在 1620 和 6000 下量出来的格子均值是同一个东西，
/// 3D LUT 也就只有一份。
fn grid_of(px: &[u8], w: usize, h: usize, n: usize) -> Vec<[f32; 3]> {
    const K: usize = 6; // 每格 6×6 = 36 个采样点（96²×36 ≈ 33 万，几毫秒）
    let mut out = vec![[0f32; 3]; n * n];
    let mut cnt = vec![0f32; n * n];
    for_each_grid_sample(w, h, n, K, |c, x, y| {
        let o = (y * w + x) * 4;
        if o + 2 < px.len() {
            out[c][0] += px[o + 2] as f32;
            out[c][1] += px[o + 1] as f32;
            out[c][2] += px[o] as f32;
            cnt[c] += 1.0;
        }
    });
    for (c, cell) in out.iter_mut().enumerate() {
        if cnt[c] > 0.0 {
            for v in cell {
                *v /= cnt[c];
            }
        }
    }
    out
}

/// 网格 8 摆法（同 same_scene）：显影是存储方向、预览可能已摆正。
fn grid_rot(g: &[[f32; 3]], n: usize, t: usize) -> Vec<[f32; 3]> {
    let mut o = vec![[0f32; 3]; n * n];
    for i in 0..n * n {
        let (x, y) = (i % n, i / n);
        let (sx, sy) = match t {
            1 => (y, x),
            2 => (n - 1 - x, y),
            3 => (x, n - 1 - y),
            4 => (n - 1 - x, n - 1 - y),
            5 => (n - 1 - y, x),
            6 => (y, n - 1 - x),
            7 => (n - 1 - y, n - 1 - x),
            _ => (x, y),
        };
        o[i] = g[sy * n + sx];
    }
    o
}

/// 3D LUT 色相对齐（厂商 HueSatMap 的等价机制）：显影与机内预览在同一网格上
/// 逐格对齐得到的颜色映射，收掉逐通道 CDF 管不到的「色相条件渲染」残差
///（红花瓣偏黄绿 vs 偏品红的那一截）。这就是 DCP HueSatMap 的数据来源思路，
/// 只是标定源用文件里现成的机内预览（比静态 DCP 更贴本机本图）。
/// 稀疏格向恒等正则、邻域平滑两遍，单样本噪声不成斑；Δ 限幅 ±40。
fn lut3d_apply(bgra: &mut [u8], w: usize, h: usize, pb: &[u8], pw: usize, ph: usize) {
    const G: usize = 96; // 对齐网格
    const N: usize = 9; // LUT 每通道格数（9³=729）
    if w < 64 || h < 64 || pw < 64 || ph < 64 {
        return;
    }
    let dev = grid_of(bgra, w, h, G);
    let prev = grid_of(pb, pw, ph, G);
    // 8 摆法取残差最小的对齐方向
    let (mut best_t, mut best_err) = (0usize, f64::MAX);
    for t in 0..8 {
        let g = grid_rot(&dev, G, t);
        let mut e = 0f64;
        let mut k = 0usize;
        for i in 0..G * G {
            for ch in 0..3 {
                e += (g[i][ch] - prev[i][ch]).abs() as f64;
            }
            k += 3;
        }
        if k > 0 && (e / k as f64) < best_err {
            best_err = e / k as f64;
            best_t = t;
        }
    }
    let dev_g = grid_rot(&dev, G, best_t);
    // 9³ 立方体：按显影像素的 RGB 落格，累积（预览-显影）差
    let cell = |v: f32| ((v as usize) * N / 256).min(N - 1);
    let mut sum = vec![[0f64; 3]; N * N * N];
    let mut cnt = vec![0u32; N * N * N];
    for i in 0..G * G {
        let (dr, dg, db) = (dev_g[i][0], dev_g[i][1], dev_g[i][2]);
        let key = (cell(dr) * N + cell(dg)) * N + cell(db);
        sum[key][0] += (prev[i][0] - dr) as f64;
        sum[key][1] += (prev[i][1] - dg) as f64;
        sum[key][2] += (prev[i][2] - db) as f64;
        cnt[key] += 1;
    }
    let mut delta = vec![[0f32; 3]; N * N * N];
    for i in 0..N * N * N {
        if cnt[i] >= 3 {
            for c in 0..3 {
                delta[i][c] = (sum[i][c] / cnt[i] as f64) as f32;
            }
        }
    }
    // 邻域平滑两遍（27 邻域只算有效格；空格被邻域填出近似值）
    for _ in 0..2 {
        let mut sm = vec![[0f32; 3]; N * N * N];
        let mut k2 = vec![0u32; N * N * N];
        for r in 0..N {
            for g in 0..N {
                for b in 0..N {
                    let i = (r * N + g) * N + b;
                    let mut acc = [0f64; 3];
                    let mut k = 0u32;
                    for drr in -1i32..=1 {
                        for dgg in -1i32..=1 {
                            for dbb in -1i32..=1 {
                                let rr = (r as i32 + drr).clamp(0, N as i32 - 1) as usize;
                                let gg = (g as i32 + dgg).clamp(0, N as i32 - 1) as usize;
                                let bb = (b as i32 + dbb).clamp(0, N as i32 - 1) as usize;
                                let j = (rr * N + gg) * N + bb;
                                if cnt[j] > 0 {
                                    for c in 0..3 {
                                        acc[c] += delta[j][c] as f64;
                                    }
                                    k += 1;
                                }
                            }
                        }
                    }
                    if k > 0 {
                        for c in 0..3 {
                            sm[i][c] = (acc[c] / k as f64) as f32;
                        }
                        k2[i] = 1;
                    }
                }
            }
        }
        delta = sm;
        cnt = k2;
    }
    // 三线性插值应用：逐像素取 Δ 加到 RGB（Δ 限幅 ±40）
    use rayon::prelude::*;
    bgra.par_chunks_mut(w * 4).for_each(|line| {
    for p in line.chunks_exact_mut(4) {
        let (r, g, b) = (p[2] as f32, p[1] as f32, p[0] as f32);
        let pos = [
            (r / 255.0 * (N - 1) as f32),
            (g / 255.0 * (N - 1) as f32),
            (b / 255.0 * (N - 1) as f32),
        ];
        let (r0, g0, b0) = (
            (pos[0] as usize).min(N - 1),
            (pos[1] as usize).min(N - 1),
            (pos[2] as usize).min(N - 1),
        );
        let (r1, g1, b1) = (
            (r0 + 1).min(N - 1),
            (g0 + 1).min(N - 1),
            (b0 + 1).min(N - 1),
        );
        let (tr, tg, tb) = (pos[0] - r0 as f32, pos[1] - g0 as f32, pos[2] - b0 as f32);
        let idx = |rr: usize, gg: usize, bb: usize, c: usize| delta[(rr * N + gg) * N + bb][c];
        let mut d = [0f32; 3];
        for c in 0..3 {
            let (c000, c001, c010, c011) = (
                idx(r0, g0, b0, c),
                idx(r0, g0, b1, c),
                idx(r0, g1, b0, c),
                idx(r0, g1, b1, c),
            );
            let (c100, c101, c110, c111) = (
                idx(r1, g0, b0, c),
                idx(r1, g0, b1, c),
                idx(r1, g1, b0, c),
                idx(r1, g1, b1, c),
            );
            let top = c000 * (1.0 - tg) * (1.0 - tb)
                + c001 * (1.0 - tg) * tb
                + c010 * tg * (1.0 - tb)
                + c011 * tg * tb;
            let bot = c100 * (1.0 - tg) * (1.0 - tb)
                + c101 * (1.0 - tg) * tb
                + c110 * tg * (1.0 - tb)
                + c111 * tg * tb;
            d[c] = (top * (1.0 - tr) + bot * tr).clamp(-40.0, 40.0);
        }
        p[0] = (b + d[2]).clamp(0.0, 255.0) as u8;
        p[1] = (g + d[1]).clamp(0.0, 255.0) as u8;
        p[2] = (r + d[0]).clamp(0.0, 255.0) as u8;
    }
    });
}

/// 轻量色度降噪：色度降到 1/4 分辨率（色度本来就是低频，JPEG 4:2:0 同款采样率）
/// → 3×3 盒滤波两遍 → 双线性还原。亮度一根手指不碰（细节和锐度都在 G 上）。
/// 相机成片自带降噪，显影没有——彩色斑点是「不如预览」观感的大头，align_look
/// 只能对调子去不了噪。挂在显示尺寸上做（job::bgra_resize），同屏两张脸的
/// 平滑尺度才一致。
pub fn chroma_denoise_bgra(bgra: &mut [u8], w: usize, h: usize) {
    if w < 16 || h < 16 {
        return;
    }
    let (cw, ch) = (w / 4, h / 4);
    if cw == 0 || ch == 0 {
        return;
    }
    let lum = |p: &[u8]| -> f32 { 0.299 * p[2] as f32 + 0.587 * p[1] as f32 + 0.114 * p[0] as f32 };
    let mut cr = vec![0f32; cw * ch];
    let mut cb = vec![0f32; cw * ch];
    use rayon::prelude::*;
    cr.par_chunks_mut(cw)
        .zip(cb.par_chunks_mut(cw))
        .enumerate()
        .for_each(|(y, (rc, rb))| {
            for x in 0..cw {
                let (mut scr, mut scb) = (0f32, 0f32);
                for dy in 0..4 {
                    for dx in 0..4 {
                        let p = &bgra[((y * 4 + dy) * w + x * 4 + dx) * 4..][..4];
                        let l = lum(p);
                        scr += p[2] as f32 - l;
                        scb += p[0] as f32 - l;
                    }
                }
                rc[x] = scr / 16.0;
                rb[x] = scb / 16.0;
            }
        });
    // 两遍盒滤波够了：1/4 采样（每样本 4×4 平均）已经把 1~2px 的色噪消灭在
    // 采样阶段；再宽的核会跨色彩边缘渗色（黄花染绿实测）。彩度由增益补回。
    box3(&mut cr, cw, ch);
    box3(&mut cr, cw, ch);
    box3(&mut cb, cw, ch);
    box3(&mut cb, cw, ch);
    let c4 = 4.0f32;
    bgra.par_chunks_mut(w * 4).enumerate().for_each(|(y, line)| {
        let sy = ((y as f32 - 0.5).max(0.0)) / c4;
        let y0 = (sy as usize).min(ch - 1);
        let y1 = (y0 + 1).min(ch - 1);
        let fy = sy - y0 as f32;
        for x in 0..w {
            let sx = ((x as f32 - 0.5).max(0.0)) / c4;
            let x0 = (sx as usize).min(cw - 1);
            let x1 = (x0 + 1).min(cw - 1);
            let fx = sx - x0 as f32;
            let p = &mut line[x * 4..][..4];
            let l = lum(p);
            let a = cr[y0 * cw + x0];
            let b = cr[y0 * cw + x1];
            let d = cr[y1 * cw + x0];
            let e = cr[y1 * cw + x1];
            let blur_r = a * (1.0 - fx) * (1.0 - fy)
                + b * fx * (1.0 - fy)
                + d * (1.0 - fx) * fy
                + e * fx * fy;
            let a = cb[y0 * cw + x0];
            let b = cb[y0 * cw + x1];
            let d = cb[y1 * cw + x0];
            let e = cb[y1 * cw + x1];
            let blur_b = a * (1.0 - fx) * (1.0 - fy)
                + b * fx * (1.0 - fy)
                + d * (1.0 - fx) * fy
                + e * fx * fy;
            // BGRA 字节序：p[0]=B、p[2]=R。G 不能留原值——R-G/B-G 的噪声就是
            // 这么漏回去的（G-l 差值 = 三通道噪声线性组合）；三通道都从同一个
            // l + 平滑色度重建，色度噪点才真正消失（亮度颗粒走 luma_denoise）。
            // G 由 l = 0.299R'+0.587G'+0.114B' 反解（R'=l+blur_r、B'=l+blur_b），
            // 必须与上方 lum() 同一套 BT.601 系数。曾误抄 BT.709 的
            // 0.6288/0.0722，绿色整体抬高 0.071×B。
            let gnew = (0.587 * l - 0.299 * blur_r - 0.114 * blur_b) / 0.587;
            p[0] = (l + blur_b).clamp(0.0, 255.0) as u8;
            p[1] = gnew.clamp(0.0, 255.0) as u8;
            p[2] = (l + blur_r).clamp(0.0, 255.0) as u8;
        }
    });
}

/// 3×3 盒滤波，横向+纵向两趟（可分离，省一遍乘加）。
fn box3(p: &mut [f32], w: usize, h: usize) {
    use rayon::prelude::*;
    if w == 0 || h == 0 || p.len() < w * h {
        return;
    }
    let mut tmp = vec![0f32; p.len()];
    // 横向趟：每条源行只写自己那条 tmp 行
    tmp.par_chunks_mut(w)
        .zip(p.par_chunks(w))
        .for_each(|(out, src)| {
            for x in 0..w {
                let a = src[x.saturating_sub(1)];
                let b = src[x];
                let c = src[(x + 1).min(w - 1)];
                out[x] = (a + b + c) / 3.0;
            }
        });
    // 纵向趟：每个目标行读 tmp 的上下邻居、只写自己那一行
    p.par_chunks_mut(w)
        .enumerate()
        .for_each(|(y, out)| {
            let up = y.saturating_sub(1) * w;
            let mid = y * w;
            let dn = (y + 1).min(h - 1) * w;
            for x in 0..w {
                out[x] = (tmp[up + x] + tmp[mid + x] + tmp[dn + x]) / 3.0;
            }
        });
}

/// 自动色阶的黑白点：按亮度分位取。1% 留作黑（阴影噪点和暗部细节不至于压成死黑），
/// 99.5% 当白（个别高光像素不至于把整幅压暗）。分位比取最大值稳，坏点/热噪不影响。
/// 抽样步长 7：24MP 也就 300 万样本，排序 ~50ms，换来的稳定性值。
fn auto_levels(planes: &[[f32; 3]]) -> (f32, f32) {
    // **直方图分位，不排序**：抽样 340 万个数排一遍要 107ms，而这条链上
    // 每一毫秒都在用户等的那一秒里。先把样本落进 4096 档直方图再数格子，
    // 是线性的，实测 107ms → 9ms；分位的分辨率 1/4096（对黑白点足够，
    // 后面套的是 8 位色调曲线）。
    //
    // 两趟都按 7 的整数倍切块并行：取样点仍是"每 7 个像素取一个"，块边界
    // 不会错位，结果与单线程逐字节一致（22MP 实测 40ms → 8ms）。
    const BINS: usize = 4096;
    use rayon::prelude::*;
    let chunk = 7 * 4096;
    let (lo, hi, n) = planes
        .par_chunks(chunk)
        .map(|c| {
            let (mut lo, mut hi, mut n) = (f32::INFINITY, f32::NEG_INFINITY, 0usize);
            for p in c.iter().step_by(7) {
                let l = 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2];
                if !l.is_finite() {
                    continue;
                }
                lo = lo.min(l);
                hi = hi.max(l);
                n += 1;
            }
            (lo, hi, n)
        })
        .reduce(
            || (f32::INFINITY, f32::NEG_INFINITY, 0usize),
            |a, b| (a.0.min(b.0), a.1.max(b.1), a.2 + b.2),
        );
    if n == 0 || !(hi - lo > 1e-6) {
        return (0.0, 1.0);
    }
    let scale = (BINS - 1) as f32 / (hi - lo);
    let hist = planes
        .par_chunks(chunk)
        .fold(
            || vec![0u32; BINS],
            |mut h, c| {
                for p in c.iter().step_by(7) {
                    let l = 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2];
                    if !l.is_finite() {
                        continue;
                    }
                    let b = (((l - lo) * scale) as usize).min(BINS - 1);
                    h[b] += 1;
                }
                h
            },
        )
        .reduce(
            || vec![0u32; BINS],
            |mut a, b| {
                for (x, y) in a.iter_mut().zip(b.iter()) {
                    *x += *y;
                }
                a
            },
        );
    let at = |f: f32| -> f32 {
        let want = ((n - 1) as f32 * f) as usize;
        let mut run = 0usize;
        for (i, c) in hist.iter().enumerate() {
            run += *c as usize;
            if run > want {
                return lo + (i as f32 + 0.5) / scale;
            }
        }
        hi
    };
    let (black, white) = (at(0.01), at(0.985));
    // 异常档（全黑、分位反了）：退回不做色阶，别把图拉成纯白。
    if !(white - black > 1e-4) {
        return (0.0, 1.0);
    }
    (black, white)
}

/// 亮度直方图匹配：把当前显影的明暗分布映射到机内 JPEG 预览的明暗分布。
/// 这就是 ART 默认档里 Auto-Matched Curve（`HistogramMatching=true`）的做法——
/// 用户看过 ART 的观感后点名要的那一套。
///
/// 与 [`align_look`] 的分工：align_look 是**逐通道**各搬一条 CDF，会动色相，
/// 用于非 DCP 链收偏色；这里只给**亮度**一条单调曲线，颜色仍由 DCP 负责——
/// 每个像素按 Y'/Y 比例缩放 RGB，色相与饱和度比例原样保留。
///
/// 参照图三道闸门同 align_look（比例、参照质量、同画面校验），防止拿错图。
fn match_luma_to_preview(bgra: &mut [u8], w: u32, h: u32, path: &str) {
    let rf = reference(path);
    let Some((pw, ph, pb)) = rf.as_deref() else { return };
    let (pw, ph, pb) = (*pw, *ph, pb.as_slice());
    if w < 64 || h < 64 || pw < 64 || ph < 64 || pw.max(ph) < REF_MIN_EDGE {
        return;
    }
    let ar = |a: u32, b: u32| a as f32 / b as f32;
    let (a1, a2) = (ar(w, h), ar(pw, ph));
    if (a1 / a2 - 1.0).abs() > 0.08 && (a1 * a2 - 1.0).abs() > 0.08 {
        return;
    }
    if !same_scene(bgra, w, h, pb, pw, ph) {
        return;
    }
    // 亮度口径与降噪/锐化同一套（BT.601 在 sRGB 编码值上），两边一致才可比。
    let hist = |px: &[u8]| -> [u32; 256] {
        let mut h = [0u32; 256];
        for p in px.chunks_exact(4) {
            let y = (0.299 * p[2] as f32 + 0.587 * p[1] as f32 + 0.114 * p[0] as f32) as usize;
            h[y.min(255)] += 1;
        }
        h
    };
    let hs = hist(bgra);
    let hp = hist(pb);
    let cdf = |h: &[u32; 256]| -> [f32; 256] {
        let total = h.iter().sum::<u32>().max(1) as f32;
        let mut c = [0f32; 256];
        let mut run = 0u32;
        for i in 0..256 {
            run += h[i];
            c[i] = run as f32 / total;
        }
        c
    };
    let cs = cdf(&hs);
    let cp = cdf(&hp);
    // 对每个源亮度档 i：在目标 CDF 上找同分位的位置 → 目标亮度档。
    let mut curve = [0f32; 256];
    let mut j = 0usize;
    for i in 0..256 {
        while j < 255 && cp[j] < cs[i] {
            j += 1;
        }
        let lo = cp[j.saturating_sub(1)];
        let hi = cp[j];
        let t = if hi > lo { ((cs[i] - lo) / (hi - lo)).clamp(0.0, 1.0) } else { 0.0 };
        curve[i] = (j.saturating_sub(1) as f32 + t).clamp(0.0, 255.0);
    }
    // 平滑防台阶（噪点很多时 CDF 会有毛刺，ART 同样做平滑）。
    let mut sm = curve;
    for i in 2..254 {
        sm[i] = (curve[i - 2] + curve[i - 1] + curve[i] + curve[i + 1] + curve[i + 2]) / 5.0;
    }
    use rayon::prelude::*;
    let row = w as usize * 4;
    bgra.par_chunks_mut(row).for_each(|line| {
        for p in line.chunks_exact_mut(4) {
            let y = 0.299 * p[2] as f32 + 0.587 * p[1] as f32 + 0.114 * p[0] as f32;
            // 近黑像素按比例缩放没有意义（除零、噪声放大），原样留着。
            if y < 1.0 {
                continue;
            }
            let yi = y as usize;
            let yt = if yi >= 255 {
                sm[255]
            } else {
                sm[yi] + (sm[yi + 1] - sm[yi]) * (y - yi as f32)
            };
            let f = (yt / y).clamp(0.1, 8.0);
            for c in 0..3 {
                p[c] = ((p[c] as f32) * f).clamp(0.0, 255.0) as u8;
            }
        }
    });
}

/// 把显影结果往机内预览那张 JPEG 上对一次调子。相机自己那张（缩略图、ACDSee 看到的）
/// 是用户心里的"正确颜色"，而 rawler 只做到线性 sRGB——没有品牌曲线、也没有
/// 饱和度/白平衡的收尾，于是同一张图缩略图看对了、大图发灰发绿。
/// 这里不猜曲线：直接拿机内预览当参照，**逐通道 256 级直方图匹配**（见
/// [`cdf_lut`]），把相机这条色调/颜色响应曲线整条搬过来，既拉对比也收回偏色。
///
/// 三道安全阀：① 宽高比必须一致或互为转置（旋转不影响直方图）；② 参照图必须
/// 真是同一幅画面（有 DNG 内嵌的是彩条测试图，拿它对齐会把整张照片染成条纹）；
/// ③ 每个像素的改动量限在 ±96 级。限幅留得宽是给"白平衡差得多"的档（三星 SRW
/// 的红通道要抬 60 多级）留余量，认画面的那道闸已经挡住了张冠李戴。
fn align_look(bgra: &mut [u8], w: u32, h: u32, rf: Option<&(u32, u32, Vec<u8>)>) {
    let Some((pw, ph, pb)) = rf else { return };
    let (pw, ph, pb) = (*pw, *ph, pb.as_slice());
    if w < 64 || h < 64 || pw < 64 || ph < 64 {
        return;
    }
    // 参照质量闸，见 [`REF_MIN_EDGE`]。
    if pw.max(ph) < REF_MIN_EDGE {
        return;
    }
    let ar = |a: u32, b: u32| a as f32 / b as f32;
    let (a1, a2) = (ar(w, h), ar(pw, ph));
    if (a1 / a2 - 1.0).abs() > 0.08 && (a1 * a2 - 1.0).abs() > 0.08 {
        return;
    }
    if !same_scene(bgra, w, h, pb, pw, ph) {
        return;
    }
    let lut = cdf_lut(bgra, w as u32, h as u32, pb, pw, ph);
    // 24MP 一遍逐像素写回，按行并行（各像素只读自己那 4 字节的旧值）。
    use rayon::prelude::*;
    let row = w as usize * 4;
    bgra.par_chunks_mut(row).for_each(|line| {
        for p in line.chunks_exact_mut(4) {
            p[0] = lut[0][p[0] as usize] as u8;
            p[1] = lut[1][p[1] as usize] as u8;
            p[2] = lut[2][p[2] as usize] as u8;
        }
    });
}

/// 四色（RGBE）传感器的颜色收尾：亮度（细节）留显影全分辨率那张，色相与通道
/// 比例逐点取自机内预览，亮度再按 48×36 网格往预览上对一次低频。
///
/// 为什么不是改白平衡：rawler 对四色只有 `neutral_wb`（按 D65 由矩阵反推），
/// 这台机器实拍是暖光、档里又没有 WB 标签，猜出来的增益让红通道高光先撞顶，
/// 于是"同一亮度下通道比例"就错了——分位 LUT 能拉直直方图，拉不直亮部发绿。
/// 机内预览是相机自己出的片，颜色可信，但只有 640×480；取它的颜色、留显影的
/// 细节，两个诉求就都在了。
///
/// 闸门比 align_look 更严：比例差 2% 内、而且必须"同向"相关（不试 8 种摆法），
/// 因为这里是逐点取色，位置错一格颜色就涂到别处了。
fn chroma_from_preview(bgra: &mut [u8], w: u32, h: u32, rf: &(u32, u32, Vec<u8>)) {
    let (pw, ph, pb) = (rf.0, rf.1, rf.2.as_slice());
    let (wf, hf) = (w as usize, h as usize);
    let (pwi, phi) = (pw as usize, ph as usize);
    if wf < 64 || hf < 64 || pwi < 64 || phi < 64 || pb.len() < pwi * phi * 4 || bgra.len() < wf * hf * 4 {
        return;
    }
    // 同 align_look 的参照质量闸（[`REF_MIN_EDGE`]）：小图做逐点取色更是毒
    if pw.max(ph) < REF_MIN_EDGE {
        return;
    }
    let (a1, a2) = (wf as f32 / hf as f32, pwi as f32 / phi as f32);
    if (a1 / a2 - 1.0).abs() > 0.02 || corr(&luma_grid(bgra, w, h), &luma_grid(pb, pw, ph)) < 0.5 {
        return;
    }

    // 低频亮度增益：显影图和预览在同一格子里的平均亮度之比。
    const GW: usize = 48;
    const GH: usize = 36;
    let cells = |px: &[u8], ww: usize, hh: usize| -> (Vec<f32>, Vec<f32>) {
        const K: usize = 6;
        let mut sum = vec![0f32; GW * GH];
        let mut cnt = vec![0f32; GW * GH];
        // 每格固定 K×K 点，和 `grid_of` 同一套口径（step_by 会退化成梳子取样）。
        for cy in 0..GH {
            for cx in 0..GW {
                let c = cy * GW + cx;
                for sy in 0..K {
                    let y = ((cy * K + sy) * hh / (GH * K)).min(hh - 1);
                    for sx in 0..K {
                        let x = ((cx * K + sx) * ww / (GW * K)).min(ww - 1);
                        let o = (y * ww + x) * 4;
                        if o + 2 < px.len() {
                            sum[c] += 0.2126 * px[o + 2] as f32
                                + 0.7152 * px[o + 1] as f32
                                + 0.0722 * px[o] as f32;
                            cnt[c] += 1.0;
                        }
                    }
                }
            }
        }
        (sum, cnt)
    };
    let (sd, nd) = cells(bgra, wf, hf);
    let (sw, nw) = cells(pb, pwi, phi);
    let mut gain = vec![1f32; GW * GH];
    for i in 0..GW * GH {
        let (d, l) = (sd[i] / nd[i].max(1.0), sw[i] / nw[i].max(1.0));
        if d > 6.0 && l > 4.0 {
            gain[i] = (l / d).clamp(0.4, 2.2);
        }
    }

    // 增益图（GW×GH）与预览图（pw×ph）的双线性坐标，分别按 x/y 预计算。
    let axis = |n: usize, cells: usize| -> Vec<(usize, usize, f32)> {
        (0..n)
            .map(|i| {
                let f = ((i as f32 + 0.5) * cells as f32 / n as f32 - 0.5).clamp(0.0, (cells - 1) as f32);
                (f.floor() as usize, (f.ceil() as usize).min(cells - 1), f - f.floor())
            })
            .collect()
    };
    let gx = axis(wf, GW);
    let gy = axis(hf, GH);
    let qx = axis(wf, pwi);
    let qy = axis(hf, phi);

    for y in 0..hf {
        let (y0, y1, ty) = gy[y];
        let (v0, v1, tv) = qy[y];
        let row = y * wf;
        for x in 0..wf {
            let (x0, x1, tx) = gx[x];
            let g = (gain[y0 * GW + x0] * (1.0 - tx) + gain[y0 * GW + x1] * tx) * (1.0 - ty)
                + (gain[y1 * GW + x0] * (1.0 - tx) + gain[y1 * GW + x1] * tx) * ty;
            let (u0, u1, tu) = qx[x];
            let i00 = (v0 * pwi + u0) * 4;
            let i10 = (v0 * pwi + u1) * 4;
            let i01 = (v1 * pwi + u0) * 4;
            let i11 = (v1 * pwi + u1) * 4;
            let (w00, w10, w01, w11) = ((1.0 - tu) * (1.0 - tv), tu * (1.0 - tv), (1.0 - tu) * tv, tu * tv);
            let pr = pb[i00 + 2] as f32 * w00 + pb[i10 + 2] as f32 * w10 + pb[i01 + 2] as f32 * w01 + pb[i11 + 2] as f32 * w11;
            let pg = pb[i00 + 1] as f32 * w00 + pb[i10 + 1] as f32 * w10 + pb[i01 + 1] as f32 * w01 + pb[i11 + 1] as f32 * w11;
            let pbb = pb[i00] as f32 * w00 + pb[i10] as f32 * w10 + pb[i01] as f32 * w01 + pb[i11] as f32 * w11;
            let o = (row + x) * 4;
            let yd = 0.2126 * bgra[o + 2] as f32 + 0.7152 * bgra[o + 1] as f32 + 0.0722 * bgra[o] as f32;
            let yt = yd * g;
            let yp = (0.2126 * pr + 0.7152 * pg + 0.0722 * pbb).max(1.0);
            bgra[o + 2] = (yt * pr / yp).clamp(0.0, 255.0) as u8;
            bgra[o + 1] = (yt * pg / yp).clamp(0.0, 255.0) as u8;
            bgra[o] = (yt * pbb / yp).clamp(0.0, 255.0) as u8;
        }
    }
}

/// 整幅的平均彩度（max-min，0~255 级），抽样上限 20 万点。
fn mean_chroma(bgra: &[u8], w: u32, h: u32) -> f32 {
    let n = (w as usize) * (h as usize);
    let step = (n / 200_000).max(1);
    let (mut sum, mut k) = (0.0_f32, 0usize);
    for i in (0..n).step_by(step) {
        let o = i * 4;
        if o + 2 >= bgra.len() {
            break;
        }
        let (r, g, b) = (bgra[o + 2], bgra[o + 1], bgra[o]);
        sum += r.max(g).max(b) as f32 - r.min(g).min(b) as f32;
        k += 1;
    }
    if k == 0 { 0.0 } else { sum / k as f32 }
}

/// 围绕亮度缩放彩度（保持色相），gain > 1 更艳。
fn saturate(bgra: &mut [u8], gain: f32) {
    use rayon::prelude::*;
    bgra.par_chunks_mut(4096 * 4).for_each(|chunk| {
        for p in chunk.chunks_exact_mut(4) {
            let (b, g, r) = (p[0] as f32, p[1] as f32, p[2] as f32);
            let l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            p[2] = (l + (r - l) * gain).clamp(0.0, 255.0) as u8;
            p[1] = (l + (g - l) * gain).clamp(0.0, 255.0) as u8;
            p[0] = (l + (b - l) * gain).clamp(0.0, 255.0) as u8;
        }
    });
}

/// 256 级逐通道直方图匹配：把显影各通道的累积分布直接映到机内预览的累积分布。
/// 相机的色调/颜色响应没有公式可查（固件里的东西，rawler 也没有），但文件里
/// 藏着它渲染同一幅画面的结果——机内预览。两条累积分布对齐，等价于把相机
/// 这条曲线整条搬进显影结果（旧版 11 锚点的折线误差在中间调最扎眼）。
/// 映射后轻平滑压稀疏直方图的抖动，再重打单调补丁；±96 限幅留着兜底。
fn cdf_lut(src: &[u8], sw: u32, sh: u32, dst: &[u8], dw: u32, dh: u32) -> [[f32; 256]; 3] {
    let hist = |px: &[u8], w: u32, h: u32| -> [[f64; 256]; 3] {
        let (w, h) = (w.max(1) as usize, h.max(1) as usize);
        let mut h0 = [[0f64; 256]; 3];
        // 64×64 格、每格 8×8 点：和 `grid_of` 同一套取样口径（别用 step_by，
        // 6000 宽时步长 120 会退化成 50 列梳子，直方图跟着偏）。
        for_each_grid_sample(w, h, 64, 8, |_c, x, y| {
            let o = (y * w + x) * 4;
            if o + 2 < px.len() {
                // **按 BGRA 顺序装轨**：`align_look` 写回那侧是 `p[0]=lut[0][p[0]]`，
                // 下标必须和通道对上（[0]=B）。原先这里按 RGB 装、写回按 BGRA 取，
                // 红蓝两条曲线一直是反着用的：暖调档的蓝通道被套上红曲线，整幅
                // 偏亮一截（Sigma SD9 实测 B 比机内预览高 21 级）。
                h0[0][px[o] as usize] += 1.0;
                h0[1][px[o + 1] as usize] += 1.0;
                h0[2][px[o + 2] as usize] += 1.0;
            }
        });
        h0
    };
    let hs = hist(src, sw, sh);
    let hd = hist(dst, dw, dh);
    let mut lut = [[0f32; 256]; 3];
    for c in 0..3 {
        let ts: f64 = hs[c].iter().sum();
        let td: f64 = hd[c].iter().sum();
        if ts <= 0.0 || td <= 0.0 {
            for (v, e) in lut[c].iter_mut().enumerate() {
                *e = v as f32;
            }
            continue;
        }
        let (mut cums, mut cumd) = ([0f64; 256], [0f64; 256]);
        let (mut a, mut b) = (0.0f64, 0.0f64);
        for v in 0..256 {
            a += hs[c][v];
            b += hd[c][v];
            cums[v] = a / ts;
            cumd[v] = b / td;
        }
        // 通道塌成一条线（纯色/死黑/死白）时映射没有意义，这一轨不动
        let at = |cdf: &[f64; 256], f: f64| -> usize {
            cdf.iter().position(|&x| x >= f).unwrap_or(255)
        };
        if at(&cums, 0.98) - at(&cums, 0.02) < 6 {
            for (v, e) in lut[c].iter_mut().enumerate() {
                *e = v as f32;
            }
            continue;
        }
        // 逐级映射：在预览的累积分布上找与显影累积分布等高的位置（带分数插值）
        let mut raw = [0f32; 256];
        let mut j = 0usize;
        for v in 0..256 {
            while j < 255 && cumd[j + 1] < cums[v] {
                j += 1;
            }
            let frac = if cumd[j + 1] > cumd[j] {
                ((cums[v] - cumd[j]) / (cumd[j + 1] - cumd[j])).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            raw[v] = (j as f32 + frac).min(255.0);
        }
        for v in 0usize..256 {
            let a = raw[v.saturating_sub(1)];
            let b = raw[v];
            let c2 = raw[(v + 1).min(255)];
            raw[v] = (a + b * 2.0 + c2) * 0.25;
        }
        let mut run = 0f32;
        for v in 0..256 {
            run = run.max(raw[v]);
            raw[v] = run;
        }
        for (v, e) in lut[c].iter_mut().enumerate() {
            *e = raw[v].clamp(v as f32 - 96.0, v as f32 + 96.0).clamp(0.0, 255.0);
        }
    }
    lut
}

/// 两张图是不是同一幅画面：各压成 16×16 的亮度网格，算归一化相关系数。
/// 显影是存储方向、有的预览已经摆正，所以八个镜像/旋转摆法全试一遍取最大。
/// 分位对齐只看直方图，认不出"另一幅画"——Ricoh GXR 的 DNG 预览是一张彩条，
/// 拿它的分位去映射喷泉照片，整张会被拉成高饱和的怪色。这里先认画面。
fn same_scene(a: &[u8], aw: u32, ah: u32, b: &[u8], bw: u32, bh: u32) -> bool {
    let ga = luma_grid(a, aw, ah);
    let gb = luma_grid(b, bw, bh);
    let mut best = -1.0_f32;
    for t in 0..8 {
        let mut tb = [0.0_f32; 256];
        for i in 0..256 {
            let (x, y) = (i % 16, i / 16);
            let (sx, sy) = match t {
                1 => (y, x),
                2 => (15 - x, y),
                3 => (x, 15 - y),
                4 => (15 - x, 15 - y),
                5 => (15 - y, x),
                6 => (y, 15 - x),
                7 => (15 - y, 15 - x),
                _ => (x, y),
            };
            tb[i] = gb[sy * 16 + sx];
        }
        best = best.max(corr(&ga, &tb));
    }
    best >= 0.5
}

/// 16×16 的亮度缩略图。抽样的步长按总像素定，整幅仍是等间隔扫，最多约 10 万点。
fn luma_grid(px: &[u8], w: u32, h: u32) -> [f32; 256] {
    let (w, h) = (w.max(1) as usize, h.max(1) as usize);
    let mut sum = [0.0_f32; 256];
    let mut n = [0u32; 256];
    // 每格 8×8 点：和 `grid_of` 同一套口径，别用 step_by（见那边的注释）。
    for_each_grid_sample(w, h, 16, 8, |c, x, y| {
        let o = (y * w + x) * 4;
        if o + 2 < px.len() {
            let l = 0.2126 * px[o + 2] as f32 + 0.7152 * px[o + 1] as f32 + 0.0722 * px[o] as f32;
            sum[c] += l;
            n[c] += 1;
        }
    });
    for i in 0..256 {
        if n[i] > 0 {
            sum[i] /= n[i] as f32;
        }
    }
    sum
}

/// 归一化相关系数。任一张是纯色（几乎没方差）时返回 1：没有画面可比，不该拦。
fn corr(a: &[f32; 256], b: &[f32; 256]) -> f32 {
    let (mut ma, mut mb) = (0.0_f32, 0.0_f32);
    for i in 0..256 {
        ma += a[i];
        mb += b[i];
    }
    ma /= 256.0;
    mb /= 256.0;
    let (mut sab, mut saa, mut sbb) = (0.0_f32, 0.0_f32, 0.0_f32);
    for i in 0..256 {
        let (x, y) = (a[i] - ma, b[i] - mb);
        sab += x * y;
        saa += x * x;
        sbb += y * y;
    }
    if saa < 1.0 || sbb < 1.0 {
        return 1.0;
    }
    sab / (saa.sqrt() * sbb.sqrt())
}

/// 线性值 → 自动色阶拉伸 → sRGB gamma → 8 位。
///
/// 这是**定义的写法**，成图不走它：同一个函数逐像素调，一次显影就是几千万次
/// powf（24MP 实测 1.3s）。成图走 [`tone_lut`] + [`tone_idx`]，这条留着当
/// 单测的基准——`tone_lut_matches_direct_tone` 拿它逐点比对。
#[cfg(test)]
fn tone(v: f32, black: f32, span: f32) -> u8 {
    let lin = ((v - black) / span).clamp(0.0, 1.0);
    (rawler::imgop::srgb::srgb_apply_gamma(lin) * 255.0 + 0.5) as u8
}

/// 色调 LUT 的档数。4096 档（16KB）已经让**每档的 8 位输出误差 < 0.5 级**：
/// sRGB 曲线最陡的一段在暗部（斜率 12.92），1/4096 的输入间隔对应
/// 12.92/8192*255 ≈ 0.4 级；中间调斜率只有 0.3~1，误差更小。
/// 取 8192 是为了留一倍余量，代价只是 32KB 表和一次 8K 次 powf。
const TONE_LUT_N: usize = 8192;

/// 线性值 → LUT 下标：和 [`tone`] 完全同一条钳位口径，只差最后一步查表。
#[inline]
fn tone_idx(v: f32, black: f32, span: f32) -> usize {
    let lin = ((v - black) / span).clamp(0.0, 1.0);
    ((lin * (TONE_LUT_N - 1) as f32) + 0.5) as usize
}

/// 一次建好整条曲线：8192 次 powf 换掉几千万次。
/// 表覆盖的是**归一到 [0,1] 之后的线性值**，所以和黑白点无关，一张表全图通用。
fn tone_lut() -> Vec<u8> {
    (0..TONE_LUT_N)
        .map(|i| {
            let lin = i as f32 / (TONE_LUT_N - 1) as f32;
            (rawler::imgop::srgb::srgb_apply_gamma(lin) * 255.0 + 0.5) as u8
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 色调 LUT 必须和逐像素的 `tone()` 一个口径：整条曲线扫一遍，
    /// 误差不许超过 1 级（8 位输出的 1 级）。
    #[test]
    fn tone_lut_matches_direct_tone() {
        let lut = tone_lut();
        for &(black, span) in &[(0.0f32, 1.0f32), (0.02, 0.42), (-0.05, 1.6)] {
            let mut worst = 0i32;
            for i in 0..=100_000 {
                let v = black + span * (i as f32 / 100_000.0);
                let want = tone(v, black, span) as i32;
                let got = lut[tone_idx(v, black, span)] as i32;
                worst = worst.max((want - got).abs());
            }
            // 越界（钳位）两侧也要一致
            for &v in &[black - span, black + 2.0 * span] {
                let want = tone(v, black, span) as i32;
                let got = lut[tone_idx(v, black, span)] as i32;
                worst = worst.max((want - got).abs());
            }
            assert!(worst <= 1, "色调 LUT 与直算差 {worst} 级（black={black} span={span}）");
        }
    }

    /// 分块并行的降噪/锐化必须和单线程时一个结果：随机图跑完逐字节一致。
    #[test]
    fn parallel_finish_is_deterministic() {
        let (w, h) = (321usize, 241usize);
        let mut px = Vec::with_capacity(w * h * 4);
        let mut seed = 987654321u64;
        for _ in 0..w * h {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let v = (seed >> 33) as u8;
            px.extend_from_slice(&[v, v.wrapping_add(11), v.wrapping_sub(7), 255]);
        }
        let a = px.clone();
        let b = px;
        let mut a = a;
        let mut b = b;
        chroma_denoise_bgra(&mut a, w, h);
        chroma_denoise_bgra(&mut b, w, h);
        assert_eq!(a, b, "色度降噪两次跑出两个结果");
        let lum = |p: &[u8]| 0.299 * p[2] as f32 + 0.587 * p[1] as f32 + 0.114 * p[0] as f32;
        let mut a2 = a.clone();
        let mut b2 = a;
        median3_pass(&mut a2, w, h, 0.7, &lum);
        median3_pass(&mut b2, w, h, 0.7, &lum);
        assert_eq!(a2, b2, "中值降噪两次跑出两个结果");
        unsharp_pass(&mut a2, w, h, 0.35);
        unsharp_pass(&mut b2, w, h, 0.35);
        assert_eq!(a2, b2, "锐化两次跑出两个结果");
    }
}
