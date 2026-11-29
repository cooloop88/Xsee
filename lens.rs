//! 镜头畸变校正：LensFun ptlens 模型，静态内置固定镜头相机的系数表。
//! 只做几何重采样，不依赖 lensfun/libraw DLL，保持单文件 exe。
//!
//! 链路（对拍 ART 1.26.11 + lensfun 走通）：
//!   1. 从 RAW 的 TIFF EXIF 读 FocalLength（0x920A）
//!   2. 按机型 + 焦距从 lensfun 的 ptlens 表插值出 a/b/c
//!   3. ptlens 反向映射：r_d = r_u·(a·r_u³+b·r_u²+c·r_u+(1-a-b-c))
//!      对每个输出像素迭代求 r_u，双线性重采样
//!   4. autofill 放大裁掉四角黑边（ART 的 getTransformAutoFill 同效）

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
