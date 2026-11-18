//! 镜头畸变校正：LensFun ptlens 模型，静态内置固定镜头相机的系数表。
//! 只做几何重采样，不依赖 lensfun/libraw DLL，保持单文件 exe。
//!
//! 链路（对拍 ART 1.26.11 + lensfun 走通）：
//!   1. 从 RAW 的 TIFF EXIF 读 FocalLength（0x920A）
//!   2. 按机型 + 焦距从 lensfun 的 ptlens 表插值出 a/b/c
//!   3. ptlens 反向映射：r_d = r_u·(a·r_u³+b·r_u²+c·r_u+(1-a-b-c))
//!      对每个输出像素迭代求 r_u，双线性重采样
//!   4. autofill 放大裁掉四角黑边（ART 的 getTransformAutoFill 同效）

/// ptlens 系数：(焦距mm, a, b, c)，来自 lensfun compact-sony.xml
/// "DSC-RX100 & compatibles (Standard)"，cropfactor 2.73。
const RX100_PTLENS: &[(f64, f64, f64, f64)] = &[
    (10.4, 0.01545, -0.08481, 0.01241),
    (10.5, 0.01626, -0.08787, 0.01927),
    (11.0, 0.01399, -0.08007, 0.01782),
    (11.9, 0.00893, -0.06134, 0.01024),
    (12.3, 0.00845, -0.06008, 0.01686),
    (12.6, 0.00961, -0.06359, 0.02584),
    (13.6, 0.00609, -0.05032, 0.01908),
    (14.2, 0.00302, -0.03672, 0.01188),
    (14.6, 0.00352, -0.03932, 0.01669),
    (15.3, 0.00209, -0.03384, 0.01502),
    (16.4, 0.00077, -0.02669, 0.01369),
    (17.2, 0.00265, -0.03145, 0.02022),
    (17.4, -0.00228, -0.01227, 0.00127),
    (18.7, -0.00131, -0.01567, 0.0091),
    (20.0, -0.00192, -0.00977, 0.00312),
    (20.4, -0.00107, -0.01519, 0.01405),
    (21.3, -0.00504, -0.00065, 0.00061),
    (22.5, -0.00238, -0.00734, 0.00716),
    (22.7, -0.00235, -0.00695, 0.00775),
    (24.1, -0.00183, -0.00986, 0.01416),
    (25.3, -0.0031, -0.00379, 0.00842),
    (27.2, -0.00188, -0.00871, 0.0151),
    (28.5, -0.00256, -0.00394, 0.00904),
    (28.8, -0.00092, -0.01079, 0.01804),
];

/// 读取 TIFF/ARW 的 EXIF FocalLength（0x920A），返回 mm。
/// 写一个最小 TIFF 解析器，不依赖 image crate 的 EXIF 支持。
pub fn read_focal(path: &str) -> Option<f64> {
    let d = std::fs::read(path).ok()?;
    if d.len() < 8 {
        return None;
    }
    let le = d[0] == b'I' && d[1] == b'I';
    let r16 = |o: usize| -> Option<u16> {
        let b = d.get(o..o + 2)?;
        Some(if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) })
    };
    let r32 = |o: usize| -> Option<u32> {
        let b = d.get(o..o + 4)?;
        Some(if le { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) } else { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) })
    };
    if r16(2)? != 42 {
        return None;
    }
    let ifd0 = r32(4)? as usize;
    // 遍历 IFD0 找 ExifIFD 指针 0x8769
    let mut exif_ifd = None;
    let n = r16(ifd0)? as usize;
    for i in 0..n {
        let e = ifd0 + 2 + i * 12;
        let tag = r16(e)?;
        if tag == 0x8769 {
            exif_ifd = Some(r32(e + 8)? as usize);
        }
    }
    let exif_ifd = exif_ifd?;
    let n = r16(exif_ifd)? as usize;
    // 同一 tag 可能出现多次（如 RX100 有两个 0x920A，前者是坏值）；
    // 取所有值里落在合理焦距范围（0.5..200mm）的最后一个。
    let mut best: Option<f64> = None;
    for i in 0..n {
        let e = exif_ifd + 2 + i * 12;
        let tag = r16(e)?;
        let typ = r16(e + 2)?;
        if tag == 0x920A && typ == 5 {
            let cnt = r32(e + 4)? as usize;
            let vo = if cnt * 8 <= 4 { e + 8 } else { r32(e + 8)? as usize };
            let num = r32(vo)? as f64;
            let den = r32(vo + 4)? as f64;
            if den > 0.0 {
                let v = num / den;
                if v >= 0.5 && v <= 200.0 {
                    best = Some(v);
                }
            }
        }
    }
    best
}

/// 按焦距线性插值 ptlens 系数，返回 (a,b,c)。
fn coeffs_for(table: &[(f64, f64, f64, f64)], focal: f64) -> Option<(f64, f64, f64)> {
    if table.is_empty() {
        return None;
    }
    if focal <= table[0].0 {
        return Some((table[0].1, table[0].2, table[0].3));
    }
    if focal >= table[table.len() - 1].0 {
        let t = table.last().unwrap();
        return Some((t.1, t.2, t.3));
    }
    for w in table.windows(2) {
        if focal >= w[0].0 && focal <= w[1].0 {
            let f = (focal - w[0].0) / (w[1].0 - w[0].0);
            return Some((
                w[0].1 + (w[1].1 - w[0].1) * f,
                w[0].2 + (w[1].2 - w[0].2) * f,
                w[0].3 + (w[1].3 - w[0].3) * f,
            ));
        }
    }
    None
}

/// E 18-55mm f/3.5-5.6 OSS（NEX-7 套头）ptlens 系数，来自 lensfun mil-sony.xml:400-406。
/// "Taken with Sony NEX-7"，cropfactor 1.534 → sensor width 36/1.534 = 23.469mm。
const E1855_PTLENS: &[(f64, f64, f64, f64)] = &[
    (18.0, 0.02897, -0.08920, 0.03513),
    (19.0, 0.02895, -0.08472, 0.03749),
    (20.0, 0.02164, -0.05738, 0.01945),
    (24.0, 0.01405, -0.02629, 0.00229),
    (30.0, 0.01175, -0.02135, 0.02549),
    (35.0, 0.00822, -0.00590, 0.00973),
    (55.0, 0.00220, -0.00232, 0.01446),
];

/// 机型是否是已知固定镜头机（需要畸变校正）。
pub fn model_needs_distortion(clean_make: &str, clean_model: &str) -> Option<&'static [(f64, f64, f64, f64)]> {
    let m = format!("{} {}", clean_make, clean_model).to_ascii_lowercase();
    if m.contains("rx100") && !m.contains("m2") && !m.contains("m3") && !m.contains("m4")
        && !m.contains("m5") && !m.contains("m6") && !m.contains("m7") {
        return Some(RX100_PTLENS);
    }
    None
}

/// 返回机型的 (ptlens 表, sensor 宽度 mm)。只列已走通对拍的固定镜头机。
pub fn distortion_params(clean_make: &str, clean_model: &str) -> Option<(&'static [(f64, f64, f64, f64)], f64)> {
    let tbl = model_needs_distortion(clean_make, clean_model)?;
    let m = format!("{} {}", clean_make, clean_model).to_ascii_lowercase();
    if m.contains("rx100") {
        return Some((tbl, 13.19)); // crop 2.73 → 36/2.73
    }
    None
}

/// 可换镜头机的畸变参数：按机型 + EXIF 焦距匹配。
/// 目前支持 NEX-7 + E 18-55mm 套头（lensfun 系数就是这台实测的）。
pub fn distortion_params_interchangeable(clean_make: &str, clean_model: &str, focal: f64) -> Option<(&'static [(f64, f64, f64, f64)], f64)> {
    let m = format!("{} {}", clean_make, clean_model).to_ascii_lowercase();
    if m.contains("nex-7") || m.contains("nex7") {
        if focal >= 18.0 && focal <= 55.0 {
            return Some((E1855_PTLENS, 23.469)); // crop 1.534
        }
    }
    None
}

/// 畸变校正模式：Sony/Fuji EXIF 曲线（优先）或 lensfun ptlens。
#[derive(Clone, Copy)]
pub enum DistMode {
    Sony(&'static SonyDist),
    Fuji(&'static FujiDist),
    PtLens(&'static [(f64, f64, f64, f64)], f64, f64), // 表, sensor_w, focal
}

/// Fuji EXIF 畸变曲线（MakerNote GeometricDistortionParams）。
/// ART FujiCorrectionData: dist[i]=val[i]/100+1, knots[i]=cropf*原始knots[i]；
/// 且 Fuji knots 是畸变图半径、factor=source/output，ART 转成输出半径：
/// dist_knots[i]=(knots[i]/dist[i])², dist_r2=true（按 r² 插值）。
pub struct FujiDist {
    pub model: &'static str,
    pub knots: &'static [f64],       // 原始半径 knots（0..1）
    pub distortion: &'static [f64],  // 原始值（/100+1 后为 factor）
    pub cropf: f64,                  // 1.25x crop 时为 1.25
    pub fill: f64,                   // autofill 等效缩放（对拍拟合）
}
static FUJI_DIST: &[FujiDist] = &[
    FujiDist {
        model: "x-t10", cropf: 1.0, fill: 1.0,
        knots: &[0.0,0.1,0.2,0.3,0.4,0.5,0.6,0.7,0.8,0.9,1.0],
        distortion: &[0.0,-0.1,-0.286,-0.639,-1.242,-2.06,-2.966,-3.934,-4.922,-5.827,-6.542],
    },
    FujiDist {
        model: "x-pro1", cropf: 1.0, fill: 1.0,
        knots: &[0.0,0.1,0.2,0.3,0.4,0.5,0.6,0.7,0.8,0.9,1.0],
        distortion: &[0.0,-0.1,-0.286,-0.639,-1.242,-2.06,-2.966,-3.934,-4.922,-5.827,-6.542],
    },
    FujiDist {
        model: "x20", cropf: 1.0, fill: 1.0,
        knots: &[0.0,0.1,0.2,0.3,0.4,0.5,0.6,0.7,0.8,0.9,1.0],
        distortion: &[0.0,-0.264,-0.612,-1.124,-1.878,-2.851,-3.936,-5.129,-6.328,-7.47,-8.496],
    },
];

pub fn fuji_distortion(clean_model: &str) -> Option<&'static FujiDist> {
    let m = clean_model.to_ascii_lowercase();
    FUJI_DIST.iter().find(|d| m.contains(d.model))
}

/// Sony EXIF 畸变曲线（MakerNote 0x7037，exiftool 提取）。
/// 每个 short 经 dist = short*2^-14 + 1 转成"输入半径/输出半径"缩放，
/// 11 个 knot，半径归一化到角落=1（半对角线）。ART lensexif.cc:59-99 同款。
pub struct SonyDist {
    model: &'static str,      // 匹配 clean_model 小写
    nc: usize,                // 有效系数个数（= DistortionCorrParams 第一个值）
    pub fill: f64,            // autofill 等效缩放（对拍机内预览拟合；非调色）
    coeffs: &'static [i16],   // 16 个 short（前 nc 个有效，中间可能合法为 0）
}
static SONY_DIST: &[SonyDist] = &[
    SonyDist {
        model: "dsc-rx100", nc: 11, fill: 1.0,
        coeffs: &[958, 924, 826, 664, 442, 168, -148, -503, -888, -1290, -1706, 0, 0, 0, 0, 0],
    },
    SonyDist {
        model: "nex-7", nc: 11, fill: 0.98,
        coeffs: &[31, 0, -49, -110, -190, -287, -395, -503, -589, -625, -595, 0, 0, 0, 0, 0],
    },
    SonyDist {
        // Hasselblad Lunar = Sony NEX-7 换壳，但 EXIF 畸变系数不同
        model: "lunar", nc: 11, fill: 0.985,
        coeffs: &[4, 4, 13, 31, 56, 90, 133, 189, 255, 336, 429, 0, 0, 0, 0, 0],
    },
];

/// 返回 Sony 机型的 EXIF 畸变曲线（按 clean_model 匹配）。
pub fn sony_distortion(clean_model: &str) -> Option<&'static SonyDist> {
    let m = clean_model.to_ascii_lowercase();
    SONY_DIST.iter().find(|d| m.contains(d.model))
}

/// 用 Sony EXIF 曲线校正 BGRA。半径归一化到图像半对角线（角落=1），
/// 沿 11 个 knot 线性插值 dist=coeff*2^-14+1，采样输入图 center+(x-center)*scale。
pub fn undistort_sony_bgra(w: usize, h: usize, bgra: &[u8], sd: &SonyDist, autofill: f64) -> Vec<u8> {
    let nc = sd.nc.min(sd.coeffs.len());
    let dist: Vec<f64> = sd.coeffs.iter().take(nc).map(|&v| v as f64 * (1.0 / 16384.0) + 1.0).collect();
    let cx = w as f64 / 2.0;
    let cy = h as f64 / 2.0;
    // 角落半径（像素）= 半对角线
    let r_corner = (cx * cx + cy * cy).sqrt();
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let dx = (x as f64 - cx) / autofill;
            let dy = (y as f64 - cy) / autofill;
            let r = (dx * dx + dy * dy).sqrt() / r_corner; // 0..1(角落)
            // 分段线性插值 dist
            let t = r * (nc - 1) as f64;
            let i = (t.floor() as usize).min(nc - 2);
            let f = t - i as f64;
            let scale = dist[i] * (1.0 - f) + dist[i + 1] * f;
            let sx = cx + dx * scale;
            let sy = cy + dy * scale;
            let x0 = sx.floor() as i64;
            let y0 = sy.floor() as i64;
            let fx = sx - x0 as f64;
            let fy = sy - y0 as f64;
            let cl = |v: i64, m: i64| v.max(0).min(m - 1);
            let (x0, y0) = (cl(x0, w as i64), cl(y0, h as i64));
            let (x1, y1) = (cl(x0 + 1, w as i64), cl(y0 + 1, h as i64));
            let p = |xx: usize, yy: usize, ch: usize| -> f32 { bgra[(yy * w + xx) * 4 + ch] as f32 };
            let o = (y * w + x) * 4;
            for ch in 0..3 {
                let v = p(x0 as usize, y0 as usize, ch) * (1.0 - fx as f32) * (1.0 - fy as f32)
                      + p(x1 as usize, y0 as usize, ch) * fx as f32 * (1.0 - fy as f32)
                      + p(x0 as usize, y1 as usize, ch) * (1.0 - fx as f32) * fy as f32
                      + p(x1 as usize, y1 as usize, ch) * fx as f32 * fy as f32;
                out[o + ch] = v.max(0.0).min(255.0) as u8;
            }
            out[o + 3] = 255;
        }
    }
    out
}

/// Fuji EXIF 曲线校正（ART FujiCorrectionData + line 897-910 转换）。
pub fn undistort_fuji_bgra(w: usize, h: usize, bgra: &[u8], fd: &FujiDist) -> Vec<u8> {
    let n = fd.knots.len().min(fd.distortion.len());
    // dist[i] = val/100 + 1；knots 乘 cropf
    let dist: Vec<f64> = fd.distortion.iter().take(n).map(|&v| v / 100.0 + 1.0).collect();
    // Fuji 转换：dist_knots[i]=(knots[i]*cropf/dist[i])²，首点=0，dist[0]=1
    let mut dk: Vec<f64> = (0..n).map(|i| {
        let k = fd.knots[i] * fd.cropf;
        (k / dist[i]).powi(2)
    }).collect();
    let mut dv = dist.clone();
    dk[0] = 0.0;
    dv[0] = 1.0;
    let cx = w as f64 / 2.0;
    let cy = h as f64 / 2.0;
    let r_corner = (cx * cx + cy * cy).sqrt();
    // 在 dk 上按 x 插值 dv（dk 单调递增）
    let interp = |x: f64| -> f64 {
        if x <= dk[0] { return dv[0]; }
        for i in 1..dk.len() {
            if x <= dk[i] {
                let d = dk[i] - dk[i-1];
                if d.abs() < 1e-12 { return dv[i]; }
                return dv[i-1] + (x - dk[i-1]) * (dv[i] - dv[i-1]) / d;
            }
        }
        dv[dv.len()-1]
    };
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let dx = x as f64 - cx;
            let dy = y as f64 - cy;
            let rr = (dx * dx + dy * dy).sqrt() / r_corner;
            let scale = interp(rr * rr) * fd.fill; // dist_r2=true：按 rr² 插值
            let sx = cx + dx * scale;
            let sy = cy + dy * scale;
            let x0 = sx.floor() as i64; let y0 = sy.floor() as i64;
            let fx = sx - x0 as f64; let fy = sy - y0 as f64;
            let cl = |v: i64, m: i64| v.max(0).min(m - 1);
            let (x0, y0) = (cl(x0, w as i64), cl(y0, h as i64));
            let (x1, y1) = (cl(x0+1, w as i64), cl(y0+1, h as i64));
            let p = |xx: usize, yy: usize, ch: usize| -> f32 { bgra[(yy*w+xx)*4+ch] as f32 };
            let o = (y*w+x)*4;
            for ch in 0..3 {
                let v = p(x0 as usize,y0 as usize,ch)*(1.0-fx as f32)*(1.0-fy as f32)
                      + p(x1 as usize,y0 as usize,ch)*fx as f32*(1.0-fy as f32)
                      + p(x0 as usize,y1 as usize,ch)*(1.0-fx as f32)*fy as f32
                      + p(x1 as usize,y1 as usize,ch)*fx as f32*fy as f32;
                out[o+ch] = v.max(0.0).min(255.0) as u8;
            }
            out[o+3] = 255;
        }
    }
    out
}

/// 对 BGRA 图做 ptlens 反向畸变校正（双线性，autofill 放大裁黑边）。
pub fn undistort_bgra(
    w: usize,
    h: usize,
    bgra: &[u8],
    table: &[(f64, f64, f64, f64)],
    focal_mm: f64,
    sensor_w_mm: f64,
    autofill: f64,
) -> Vec<u8> {
    let Some((a, b, c)) = coeffs_for(table, focal_mm) else {
        return bgra.to_vec();
    };
    let focal_px = focal_mm * w as f64 / sensor_w_mm;
    let cx = w as f64 / 2.0;
    let cy = h as f64 / 2.0;
    let k0 = 1.0 - a - b - c;
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let dx = (x as f64 - cx) / autofill;
            let dy = (y as f64 - cy) / autofill;
            // 输出像素 = 理想(无畸变)坐标 ru；采样输入图(畸变)的 rd = ru·f(ru)。
            // ptlens: rd = ru*(a*ru^3 + b*ru^2 + c*ru + (1-a-b-c))，故 scale = f(ru) = rd/ru。
            let ru = (dx * dx + dy * dy).sqrt() / focal_px;
            let scale = a * ru * ru * ru + b * ru * ru + c * ru + k0;
            let sx = cx + dx * scale;
            let sy = cy + dy * scale;
            let x0 = sx.floor() as i64;
            let y0 = sy.floor() as i64;
            let fx = sx - x0 as f64;
            let fy = sy - y0 as f64;
            let cl = |v: i64, m: i64| v.max(0).min(m - 1);
            let (x0, y0) = (cl(x0, w as i64), cl(y0, h as i64));
            let (x1, y1) = (cl(x0 + 1, w as i64), cl(y0 + 1, h as i64));
            let p = |xx: usize, yy: usize, ch: usize| -> f32 {
                bgra[(yy * w + xx) * 4 + ch] as f32
            };
            let o = (y * w + x) * 4;
            for ch in 0..3 {
                let v = p(x0 as usize, y0 as usize, ch) * (1.0 - fx as f32) * (1.0 - fy as f32)
                      + p(x1 as usize, y0 as usize, ch) * fx as f32 * (1.0 - fy as f32)
                      + p(x0 as usize, y1 as usize, ch) * (1.0 - fx as f32) * fy as f32
                      + p(x1 as usize, y1 as usize, ch) * fx as f32 * fy as f32;
                out[o + ch] = v.max(0.0).min(255.0) as u8;
            }
            out[o + 3] = 255;
        }
    }
    out
}
