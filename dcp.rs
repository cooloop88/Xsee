//! DCP（DNG Camera Profile）显影：Adobe 给每台相机实测标定的颜色表，
//! 就是 Photoshop / Camera Raw 显影同源的那套数据（本机 `ProgramData\Adobe\CameraRaw`）。
//!
//! 流程照 DNG 参考代码与 RawTherapee `dcp.cc`：
//!   相机 RGB（除以 AsShotNeutral，拍摄白 = 1）
//!   → ColorMatrix / ForwardMatrix（双光源按白点色温以 1/T 插值）→ XYZ D50
//!   → ProPhoto 线性 → HueSatMap → LookTable → ProfileToneCurve
//!   → XYZ D50 → sRGB 线性（矩阵含 D50→D65 适应）→ 高光软肩部。
//!
//! 只支持三通道 Bayer；sRAW / X-Trans / 四色 / Foveon 不走这里。

// 以下两个矩阵与 sRGB 曲线原样取自 rawler 0.8.0（imgop/xyz.rs、imgop/srgb.rs）。
// 它们只是 DNG 规范里的固定常数与标准传递函数，与解码器无关；内联进来后
// 主程序不再为这几个常量/函数链接整个 rawler crate。
#[allow(clippy::excessive_precision)]
const XYZ_TO_SRGB_D50: [[f32; 3]; 3] = [
    [3.1338561, -1.6168667, -0.4906146],
    [-0.9787684, 1.9161415, 0.0334540],
    [0.0719453, -0.2289914, 1.4052427],
];
#[allow(clippy::excessive_precision)]
const XYZ_TO_PROFOTORGB_D50: [[f32; 3]; 3] = [
    [1.3459433, -0.2556075, -0.0511118],
    [-0.5445989, 1.5081673, 0.0205351],
    [0.0000000, 0.0000000, 1.2118128],
];

const SRGB_GAMMA: f32 = 2.4;
const SRGB_CROSSOVER: f32 = 0.00304;
const SRGB_LINEAR_GAIN: f32 = 12.92;
const SRGB_GAIN: f32 = 1.055;
const SRGB_OFFSET: f32 = SRGB_GAIN - 1.0;

/// 线性 → sRGB 编码。逐位照抄 rawler::imgop::srgb::srgb_apply_gamma。
#[inline]
pub(crate) fn srgb_apply_gamma(v: f32) -> f32 {
    if v <= SRGB_CROSSOVER {
        v * SRGB_LINEAR_GAIN
    } else {
        v.powf(1.0 / SRGB_GAMMA) * SRGB_GAIN - SRGB_OFFSET
    }
}

/// sRGB 编码 → 线性。逐位照抄 rawler::imgop::srgb::srgb_invert_gamma。
#[inline]
pub(crate) fn srgb_invert_gamma(v: f32) -> f32 {
    if v <= SRGB_CROSSOVER * SRGB_LINEAR_GAIN {
        v / SRGB_LINEAR_GAIN
    } else {
        ((v + SRGB_OFFSET) / SRGB_GAIN).powf(SRGB_GAMMA)
    }
}

const PROFILE_DIR: &str = r"C:\ProgramData\Adobe\CameraRaw\CameraProfiles";
const LOOK_DIR: &str = r"C:\ProgramData\Adobe\CameraRaw\Settings\Adobe\Profiles\Adobe Raw";

pub type Mat3 = [[f32; 3]; 3];

#[derive(Clone, Copy, Default)]
struct Hsb {
    hue_shift: f32, // 度（DNG 规范），应用时 ×6/360
    sat_scale: f32,
    val_scale: f32,
}

#[derive(Clone, Default)]
struct DeltaTable {
    dims: (usize, usize, usize), // hue, sat, val
    srgb_gamma: bool,
    data: Vec<Hsb>,
}

pub struct Dcp {
    cm: [Mat3; 2],
    fm: [Option<Mat3>; 2],
    temp: [f32; 2], // 标定光源色温（K），0 = 无第二光源
    huesat: [Option<DeltaTable>; 2],
    look: Option<DeltaTable>,
    tone: Vec<(f32, f32)>,
    baseline_exposure: f32,
    baseline_exposure_offset: f32,
}

/// 显影预算结果：一张图一份（白平衡决定矩阵与 LUT 插值）。
pub struct Ready {
    neutral: [f32; 3],
    cam2prophoto: Mat3,
    prophoto2srgb: Mat3,
    huesat: Option<DeltaTable>,
    look: Option<DeltaTable>,
    tone_lut: Vec<f32>,
    tone_end_slope: f32,
    bl_scale: f32,
    /// 诊断：白点 xy、插值权重、相机白（ColorMatrix×白XYZ）。
    pub dbg_white_xy: (f32, f32),
    pub dbg_mix: f32,
    pub dbg_cam_white: [f32; 3],
}

// ---------- 3×3 矩阵 ----------

fn mul(a: &Mat3, b: &Mat3) -> Mat3 {
    let mut r = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            for k in 0..3 {
                r[i][j] += a[i][k] * b[k][j];
            }
        }
    }
    r
}

fn mv(a: &Mat3, v: [f32; 3]) -> [f32; 3] {
    let mut r = [0.0; 3];
    for i in 0..3 {
        for j in 0..3 {
            r[i] += a[i][j] * v[j];
        }
    }
    r
}

fn inv(a: &Mat3) -> Option<Mat3> {
    let c = |i: usize, j: usize| a[i][j];
    let (r00, r10, r20) = (
        c(1, 1) * c(2, 2) - c(2, 1) * c(1, 2),
        c(2, 0) * c(1, 2) - c(1, 0) * c(2, 2),
        c(1, 0) * c(2, 1) - c(2, 0) * c(1, 1),
    );
    let det = c(0, 0) * r00 + c(0, 1) * r10 + c(0, 2) * r20;
    if det.abs() < 1e-12 {
        return None;
    }
    Some([
        [r00 / det, (c(0, 2) * c(2, 1) - c(0, 1) * c(2, 2)) / det, (c(0, 1) * c(1, 2) - c(0, 2) * c(1, 1)) / det],
        [r10 / det, (c(0, 0) * c(2, 2) - c(0, 2) * c(2, 0)) / det, (c(0, 2) * c(1, 0) - c(0, 0) * c(1, 2)) / det],
        [r20 / det, (c(0, 1) * c(2, 0) - c(0, 0) * c(2, 1)) / det, (c(0, 0) * c(1, 1) - c(0, 1) * c(1, 0)) / det],
    ])
}

fn mix(a: &Mat3, b: &Mat3, t: f32) -> Mat3 {
    let mut r = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            r[i][j] = a[i][j] * t + b[i][j] * (1.0 - t);
        }
    }
    r
}

// ---------- 白点 / 色温（DNG 参考代码） ----------

fn xyz_to_xy(v: [f32; 3]) -> (f32, f32) {
    let s = v[0] + v[1] + v[2];
    if s > 0.0 { (v[0] / s, v[1] / s) } else { (0.3457, 0.3585) }
}

fn xy_to_xyz(xy: (f32, f32)) -> [f32; 3] {
    let (mut x, mut y) = xy;
    x = x.clamp(1e-6, 0.999999);
    y = y.clamp(1e-6, 0.999999);
    if x + y > 0.999999 {
        let s = 0.999999 / (x + y);
        x *= s;
        y *= s;
    }
    [x / y, 1.0, (1.0 - x - y) / y]
}

fn illuminant_temp(light: i32) -> f32 {
    match light {
        3 | 17 => 2850.0,
        24 => 3200.0,
        23 => 5000.0,
        1 | 4 | 9 | 18 | 20 => 5500.0,
        10 | 19 | 21 => 6500.0,
        11 | 22 => 7500.0,
        12 => 6400.0,
        13 => 5050.0,
        2 | 14 => 4150.0,
        15 => 3525.0,
        16 => 2925.0,
        _ => 0.0,
    }
}

/// xy → 相关色温：黑体轨迹 31 段等温线法（DNG SDK `dng_temperature::Set_xy_coord`）。
fn xy_to_temperature(xy: (f32, f32)) -> f32 {
    const T: &[(f32, f32, f32, f32)] = &[
        (0.0, 0.18006, 0.26352, -0.24341),
        (10.0, 0.18066, 0.26589, -0.25479),
        (20.0, 0.18133, 0.26846, -0.26876),
        (30.0, 0.18208, 0.27119, -0.28539),
        (40.0, 0.18293, 0.27407, -0.30470),
        (50.0, 0.18388, 0.27709, -0.32675),
        (60.0, 0.18494, 0.28021, -0.35156),
        (70.0, 0.18611, 0.28342, -0.37915),
        (80.0, 0.18740, 0.28668, -0.40955),
        (90.0, 0.18880, 0.28997, -0.44278),
        (100.0, 0.19032, 0.29326, -0.47888),
        (125.0, 0.19462, 0.30141, -0.58204),
        (150.0, 0.19962, 0.30921, -0.70471),
        (175.0, 0.20525, 0.31647, -0.84901),
        (200.0, 0.21142, 0.32312, -1.0182),
        (225.0, 0.21807, 0.32909, -1.2168),
        (250.0, 0.22511, 0.33439, -1.4512),
        (275.0, 0.23247, 0.33904, -1.7298),
        (300.0, 0.24010, 0.34308, -2.0637),
        (325.0, 0.24702, 0.34655, -2.4681),
        (350.0, 0.25591, 0.34951, -2.9641),
        (375.0, 0.26400, 0.35200, -3.5814),
        (400.0, 0.27218, 0.35407, -4.3633),
        (425.0, 0.28039, 0.35577, -5.3762),
        (450.0, 0.28863, 0.35714, -6.7262),
        (475.0, 0.29685, 0.35823, -8.5955),
        (500.0, 0.30505, 0.35907, -11.324),
        (525.0, 0.31320, 0.35968, -15.628),
        (550.0, 0.32129, 0.36011, -23.325),
        (575.0, 0.32931, 0.36038, -40.770),
        (600.0, 0.33724, 0.36051, -116.45),
    ];
    let u = 2.0 * xy.0 / (1.5 - xy.0 + 6.0 * xy.1);
    let v = 3.0 * xy.1 / (1.5 - xy.0 + 6.0 * xy.1);
    let mut last_dt = 0.0f32;
    for i in 1..T.len() {
        let mut du = 1.0f32;
        let mut dv = T[i].3;
        let len = (1.0 + dv * dv).sqrt();
        du /= len;
        dv /= len;
        let uu = u - T[i].1;
        let vv = v - T[i].2;
        let mut dt = -uu * dv + vv * du;
        if dt <= 0.0 || i == T.len() - 1 {
            dt = -dt.min(0.0);
            let f = if i == 1 { 0.0 } else { dt / (last_dt + dt) };
            return 1.0e6 / (T[i - 1].0 * f + T[i].0 * (1.0 - f));
        }
        last_dt = dt;
    }
    6500.0
}

/// 无 ForwardMatrix 时的白点适应（DNG `MapWhiteMatrix`，线性化 Bradford）。
fn map_white_matrix(w1: [f32; 3], w2: [f32; 3]) -> Mat3 {
    const MB: Mat3 = [
        [0.8951, 0.2664, -0.1614],
        [-0.7502, 1.7135, 0.0367],
        [0.0389, -0.0685, 1.0296],
    ];
    let a = mv(&MB, w1).map(|v| v.max(0.0));
    let b = mv(&MB, w2).map(|v| v.max(0.0));
    let mut d = [[0.0; 3]; 3];
    for i in 0..3 {
        d[i][i] = (if a[i] > 0.0 { b[i] / a[i] } else { 10.0 }).clamp(0.1, 10.0);
    }
    mul(&inv(&MB).unwrap(), &mul(&d, &MB))
}

// ---------- TIFF 解析 ----------

struct Tiff<'a> {
    b: &'a [u8],
    le: bool,
}

impl<'a> Tiff<'a> {
    fn u16(&self, o: usize) -> u16 {
        let (a, b) = (self.b[o] as u16, self.b[o + 1] as u16);
        if self.le { a | b << 8 } else { a << 8 | b }
    }
    fn u32(&self, o: usize) -> u32 {
        let mut v = [0u8; 4];
        v.copy_from_slice(&self.b[o..o + 4]);
        if self.le { u32::from_le_bytes(v) } else { u32::from_be_bytes(v) }
    }
    fn type_size(t: u16) -> usize {
        match t {
            1 | 2 | 6 | 7 => 1,
            3 | 8 => 2,
            4 | 9 | 11 => 4,
            5 | 10 | 12 => 8,
            _ => 1,
        }
    }
}

struct Tag {
    ttype: u16,
    count: usize,
    offset: usize, // 值在文件里的位置
}

impl Tag {
    fn f64(&self, tf: &Tiff, i: usize) -> f64 {
        let o = self.offset + i * Tiff::type_size(self.ttype);
        if o + Tiff::type_size(self.ttype) > tf.b.len() {
            return 0.0;
        }
        match self.ttype {
            1 => tf.b[o] as f64,
            3 => tf.u16(o) as f64,
            4 => tf.u32(o) as f64,
            5 => {
                let d = tf.u32(o + 4);
                if d == 0 { 0.0 } else { tf.u32(o) as f64 / d as f64 }
            }
            8 => tf.u16(o) as i16 as f64,
            9 => tf.u32(o) as i32 as f64,
            10 => {
                let d = tf.u32(o + 4) as i32;
                if d == 0 { 0.0 } else { tf.u32(o) as i32 as f64 / d as f64 }
            }
            11 => f32::from_bits(tf.u32(o)) as f64,
            12 => {
                let mut v = [0u8; 8];
                v.copy_from_slice(&tf.b[o..o + 8]);
                if tf.le { f64::from_le_bytes(v) } else { f64::from_be_bytes(v) }
            }
            _ => 0.0,
        }
    }
    fn f32(&self, tf: &Tiff, i: usize) -> f32 {
        self.f64(tf, i) as f32
    }
}

fn parse_ifd(b: &[u8]) -> Option<(Tiff<'_>, std::collections::HashMap<u16, Tag>)> {
    if b.len() < 8 {
        return None;
    }
    let le = &b[0..2] == b"II";
    let tf = Tiff { b, le };
    // DCP 的魔数是 0x4352（"CR"），不是普通 TIFF 的 42。
    let magic = tf.u16(2);
    if magic != 42 && magic != 0x4352 {
        return None;
    }
    let mut tags = std::collections::HashMap::new();
    let base = tf.u32(4) as usize;
    if base + 2 > b.len() {
        return None;
    }
    let n = tf.u16(base) as usize;
    for i in 0..n {
        let o = base + 2 + i * 12;
        if o + 12 > b.len() {
            break;
        }
        let id = tf.u16(o);
        let ttype = tf.u16(o + 2);
        let count = tf.u32(o + 4) as usize;
        if !(1..=12).contains(&ttype) || count == 0 || count > 10 * 1024 * 1024 {
            continue;
        }
        let size = count * Tiff::type_size(ttype);
        let offset = if size <= 4 { o + 8 } else { tf.u32(o + 8) as usize };
        if offset + size > b.len() {
            continue;
        }
        tags.insert(id, Tag { ttype, count, offset });
    }
    Some((tf, tags))
}

fn mat_tag(tf: &Tiff, tags: &std::collections::HashMap<u16, Tag>, id: u16) -> Option<Mat3> {
    let t = tags.get(&id)?;
    if t.count < 9 {
        return None;
    }
    let mut m = [[0.0; 3]; 3];
    for r in 0..3 {
        for c in 0..3 {
            m[r][c] = t.f32(tf, r * 3 + c);
        }
    }
    Some(m)
}

fn delta_tag(
    tf: &Tiff,
    tags: &std::collections::HashMap<u16, Tag>,
    dims_id: u16,
    data_id: u16,
    enc_id: u16,
) -> Option<DeltaTable> {
    let d = tags.get(&dims_id)?;
    let dims = (d.f64(tf, 0) as usize, d.f64(tf, 1) as usize, d.f64(tf, 2) as usize);
    let data_tag = tags.get(&data_id)?;
    let n = data_tag.count / 3;
    if n == 0 || dims.0 == 0 || dims.1 == 0 {
        return None;
    }
    let mut data = Vec::with_capacity(n);
    for i in 0..n {
        data.push(Hsb {
            hue_shift: data_tag.f32(tf, i * 3),
            sat_scale: data_tag.f32(tf, i * 3 + 1),
            val_scale: data_tag.f32(tf, i * 3 + 2),
        });
    }
    let srgb_gamma = tags.get(&enc_id).map(|t| t.f64(tf, 0) != 0.0).unwrap_or(false);
    Some(DeltaTable { dims, srgb_gamma, data })
}

/// Adobe XMP 的私有 base85：XML 安全的 85 字符表，数字低位在前（DNG SDK dng_big_table.cpp）。
const B85: &[u8; 85] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ.-:+=^!/*?`'|()[]{}@%$#";

fn b85_decode(s: &str) -> Option<Vec<u8>> {
    let mut idx = [255u8; 256];
    for (i, &c) in B85.iter().enumerate() {
        idx[c as usize] = i as u8;
    }
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len() * 4 / 5 + 4);
    for chunk in b.chunks(5) {
        let (mut v, mut p) = (0u64, 1u64);
        for &c in chunk {
            let d = idx[c as usize];
            if d == 255 {
                return None;
            }
            v += d as u64 * p;
            p *= 85;
        }
        let take = chunk.len() * 4 / 5;
        out.extend_from_slice(&(v as u32).to_le_bytes()[..take]);
    }
    Some(out)
}

/// 读 Adobe Raw 的 XMP 外观文件（Adobe Color 等）：`crs:Table_*` 属性 =
/// base85( u32 解压后长度 + zlib 流 )，解压后是 6×u32LE 头 + f32LE 三元组。
fn xmp_look_table(name: &str) -> Option<DeltaTable> {
    let text = std::fs::read_to_string(format!(r"{LOOK_DIR}\{name}.xmp")).ok()?;
    let at = text.find("crs:Table_")?;
    let rest = &text[at..];
    let q1 = rest.find('"')? + 1;
    let q2 = rest[q1..].find('"')? + q1;
    let blob = b85_decode(&rest[q1..q2])?;
    if blob.len() < 8 {
        return None;
    }
    let mut dec = flate2::read::ZlibDecoder::new(&blob[4..]);
    let mut raw = Vec::new();
    std::io::Read::read_to_end(&mut dec, &mut raw).ok()?;
    if raw.len() < 24 {
        return None;
    }
    let u32at = |i: usize| u32::from_le_bytes(raw[i * 4..i * 4 + 4].try_into().unwrap()) as usize;
    let dims = (u32at(2), u32at(3), u32at(4));
    let srgb_gamma = u32at(5) == 1;
    let n = dims.0.checked_mul(dims.1)?.checked_mul(dims.2)?;
    if dims.0 == 0 || raw.len() < 24 + n * 12 {
        return None;
    }
    let mut data = Vec::with_capacity(n);
    for i in 0..n {
        let o = 24 + i * 12;
        let f = |k: usize| f32::from_le_bytes(raw[o + k * 4..o + k * 4 + 4].try_into().unwrap());
        data.push(Hsb {
            // XMP 的三元组顺序与 DCP 相反：val, sat, hue（按取值范围判定：
            // 第三分量 -180~170 是色相位移的度数）。
            hue_shift: f(2),
            sat_scale: f(1),
            val_scale: f(0),
        });
    }
    Some(DeltaTable {
        dims,
        srgb_gamma,
        data,
    })
}

impl Dcp {
    /// 按 `rawler` 的 `clean_make`/`clean_model` 找配置文件：优先 Camera Standard
    /// （模仿机内照片风格），退到 Adobe Standard。rawler 的 model 不带厂商
    /// （"EOS 5D Mark III"），Adobe 的目录带（"Canon EOS 5D Mark III"），要拼。
    /// 2026-11-17 夜曾改 Adobe Color 优先，用户看图否掉（天空变暗不如机内风格链），
    /// 已还原；别再改回 color，除非他重新点头。
    pub fn for_model(make: &str, model: &str) -> Option<Dcp> {
        let full = if model.to_lowercase().starts_with(&make.to_lowercase()) {
            model.to_string()
        } else {
            format!("{make} {model}")
        };
        for name in [full, model.to_string()] {
            for p in [
                format!(r"{PROFILE_DIR}\Camera\{name}\{name} Camera Standard.dcp"),
                format!(r"{PROFILE_DIR}\Adobe Standard\{name} Adobe Standard.dcp"),
            ] {
                if let Ok(bytes) = std::fs::read(&p) {
                    if let Some(d) = Dcp::parse(&bytes) {
                        return Some(d);
                    }
                }
            }
        }
        None
    }

    /// 指定风格："camera"=机内照片风格，"adobe"=Adobe Standard（旧版 ACR 默认）。
    pub fn for_model_style(make: &str, model: &str, style: &str) -> Option<Dcp> {
        let full = if model.to_lowercase().starts_with(&make.to_lowercase()) {
            model.to_string()
        } else {
            format!("{make} {model}")
        };
        if style == "color" {
            // Adobe Color（新版 ACR / PS 默认）= 机型 Adobe Standard 矩阵
            // + Adobe Raw 目录里 XMP 内嵌的通用 LookTable + ACR3 默认影调曲线。
            let p = format!(r"{PROFILE_DIR}\Adobe Standard\{full} Adobe Standard.dcp");
            let mut d = Dcp::parse(&std::fs::read(p).ok()?)?;
            d.look = xmp_look_table("Adobe Color");
            if d.look.is_none() {
                return None;
            }
            d.tone = crate::acr3_tone::ACR3_TONE
                .iter()
                .enumerate()
                .map(|(i, &v)| (i as f32 / 1024.0, v))
                .collect();
            return Some(d);
        }
        let p = match style {
            "adobe" => format!(r"{PROFILE_DIR}\Adobe Standard\{full} Adobe Standard.dcp"),
            _ => format!(r"{PROFILE_DIR}\Camera\{full}\{full} Camera Standard.dcp"),
        };
        Dcp::parse(&std::fs::read(p).ok()?)
    }

    pub fn parse(b: &[u8]) -> Option<Dcp> {
        let (tf, tags) = parse_ifd(b)?;
        let cm1 = mat_tag(&tf, &tags, 50721)?;
        let cm2 = mat_tag(&tf, &tags, 50722).unwrap_or(cm1);
        let fm1 = mat_tag(&tf, &tags, 50964);
        let fm2 = mat_tag(&tf, &tags, 50965);
        let t1 = tags.get(&50778).map(|t| illuminant_temp(t.f64(&tf, 0) as i32)).unwrap_or(6500.0);
        let t2 = tags.get(&50779).map(|t| illuminant_temp(t.f64(&tf, 0) as i32)).unwrap_or(0.0);
        let hs1 = delta_tag(&tf, &tags, 50937, 50938, 51107);
        let hs2 = delta_tag(&tf, &tags, 50937, 50939, 51107);
        let look = delta_tag(&tf, &tags, 50981, 50982, 51108);
        let mut tone = Vec::new();
        if let Some(tc) = tags.get(&50940) {
            for i in 0..tc.count / 2 {
                let x = tc.f32(&tf, i * 2);
                let y = tc.f32(&tf, i * 2 + 1);
                tone.push((x, y));
            }
        }
        if tone.iter().all(|(x, y)| (x - y).abs() < 1e-6) {
            tone.clear();
        }
        let baseline_exposure = tags.get(&50730).map(|t| t.f32(&tf, 0)).unwrap_or(0.0);
        let baseline_exposure_offset = tags.get(&51109).map(|t| t.f32(&tf, 0)).unwrap_or(0.0);
        Some(Dcp {
            cm: [cm1, cm2],
            fm: [fm1, fm2],
            temp: [t1, t2],
            huesat: [hs1, hs2],
            look,
            tone,
            baseline_exposure,
            baseline_exposure_offset,
        })
    }

    /// 双光源插值权重（1 = 全用光源 1）。色温按 1/T 插值（DNG 参考口径）。
    fn mix_ratio(&self, xy: (f32, f32)) -> f32 {
        let (t1, t2) = (self.temp[0], self.temp[1]);
        if t2 <= 0.0 || t1 <= 0.0 || t1 == t2 {
            return 1.0;
        }
        let wt = xy_to_temperature(xy);
        if wt <= t1.min(t2) {
            return if t1 < t2 { 1.0 } else { 0.0 };
        }
        if wt >= t1.max(t2) {
            return if t1 > t2 { 1.0 } else { 0.0 };
        }
        let m = (1.0 / wt - 1.0 / t2) / (1.0 / t1 - 1.0 / t2);
        m.clamp(0.0, 1.0)
    }

    fn color_matrix_at(&self, xy: (f32, f32)) -> Mat3 {
        let m = self.mix_ratio(xy);
        mix(&self.cm[0], &self.cm[1], m)
    }

    /// DNG `FindNeutralToXY`：迭代求拍摄白对应的 xy（矩阵插值依赖色温、色温又依赖白点）。
    fn neutral_to_xy(&self, neutral: [f32; 3]) -> (f32, f32) {
        let mut last = (0.3457f32, 0.3585f32);
        for pass in 0..30 {
            let xyz2cam = self.color_matrix_at(last);
            let Some(inv_m) = inv(&xyz2cam) else { return last };
            let next = xyz_to_xy(mv(&inv_m, neutral));
            if (next.0 - last.0).abs() + (next.1 - last.1).abs() < 1e-7 {
                return next;
            }
            if pass == 29 {
                return ((last.0 + next.0) * 0.5, (last.1 + next.1) * 0.5);
            }
            last = next;
        }
        last
    }

    pub fn prepare(&self, wb: [f32; 4]) -> Option<Ready> {
        if !wb[0].is_finite() || wb.iter().take(3).any(|v| *v <= 0.0 || !v.is_finite()) {
            return None;
        }
        // AsShotNeutral：拍摄白在相机坐标里的值，最大分量归一到 1。
        let mut neutral = [1.0 / wb[0], 1.0 / wb[1], 1.0 / wb[2]];
        let mx = neutral.iter().copied().fold(0.0f32, f32::max);
        if mx <= 0.0 {
            return None;
        }
        for v in neutral.iter_mut() {
            *v /= mx;
        }
        let white_xy = self.neutral_to_xy(neutral);
        let m = self.mix_ratio(white_xy);
        let cm = mix(&self.cm[0], &self.cm[1], m);
        let white_xyz = xy_to_xyz(white_xy);
        let camera_white = mv(&cm, white_xyz);
        // 矩阵作用在**未白平衡**的相机 raw 上：除 camera_white 一步完成白平衡+曝光标定
        // （RT dcp.cc makeXyzCam：cam_xyz = inv(fwd × inv(diag(camera_white)))）。
        // 不再另除 AsShotNeutral、不再乘 BaselineExposure——那两套是别条管线的域，混用会错曝光。
        let cam2xyz = match (self.fm[0], self.fm[1]) {
            (None, None) => {
                // 只有 ColorMatrix（XYZ→相机）：inv 回相机→XYZ（拍摄白为白点），再适应到 D50。
                mul(&map_white_matrix(white_xyz, [0.96422, 1.0, 0.82521]), &inv(&cm)?)
            }
            (f1, f2) => {
                let fwd = match (f1, f2) {
                    (Some(a), Some(b)) => mix(&a, &b, m),
                    (Some(a), None) => a,
                    (None, Some(b)) => b,
                    _ => unreachable!(),
                };
                let mut inv_diag = [[0.0; 3]; 3];
                for i in 0..3 {
                    inv_diag[i][i] = 1.0 / camera_white[i];
                }
                mul(&fwd, &inv_diag)
            }
        };
        let cam2prophoto = mul(&XYZ_TO_PROFOTORGB_D50, &cam2xyz);
        let prophoto2srgb = mul(&XYZ_TO_SRGB_D50, &inv(&XYZ_TO_PROFOTORGB_D50)?);
        let huesat = match (&self.huesat[0], &self.huesat[1]) {
            (Some(a), Some(b)) => Some(mix_tables(a, b, m)),
            (Some(a), None) => Some(a.clone()),
            _ => None,
        };
        let (tone_lut, tone_end_slope) = tone_lut(&self.tone);
        Some(Ready {
            neutral,
            cam2prophoto,
            prophoto2srgb,
            huesat,
            look: self.look.clone(),
            tone_lut,
            tone_end_slope,
            // RT dcp.cc setStep2ApplyState：bl_scale 只认 BaselineExposureOffset；
            // BaselineExposure 的曝光补偿已含在 camera_white 标定里，再乘就双重。
            bl_scale: 2.0f32.powf(self.baseline_exposure_offset),
            dbg_white_xy: white_xy,
            dbg_mix: m,
            dbg_cam_white: camera_white,
        })
    }

    /// 诊断：解析到的内容概要（rawcmp dcp 用）。
    pub fn summary(&self) -> String {
        format!(
            "光源 {:.0}K/{:.0}K  FM {} huesat {} look {} 曲线点 {} 曝光 {:+.2}/{:+.2}",
            self.temp[0],
            self.temp[1],
            self.fm.iter().filter(|f| f.is_some()).count(),
            self.huesat
                .iter()
                .map(|h| h.as_ref().map(|t| format!("{}x{}x{}", t.dims.0, t.dims.1, t.dims.2)).unwrap_or("-".into()))
                .collect::<Vec<_>>()
                .join("/"),
            self.look.as_ref().map(|t| format!("{}x{}x{}", t.dims.0, t.dims.1, t.dims.2)).unwrap_or("-".into()),
            self.tone.len(),
            self.baseline_exposure,
            self.baseline_exposure_offset
        )
    }
}

fn mix_tables(a: &DeltaTable, b: &DeltaTable, t: f32) -> DeltaTable {
    if a.data.len() != b.data.len() || a.dims != b.dims {
        return a.clone();
    }
    let data = a
        .data
        .iter()
        .zip(b.data.iter())
        .map(|(x, y)| Hsb {
            hue_shift: x.hue_shift * t + y.hue_shift * (1.0 - t),
            sat_scale: x.sat_scale * t + y.sat_scale * (1.0 - t),
            val_scale: x.val_scale * t + y.val_scale * (1.0 - t),
        })
        .collect();
    DeltaTable { dims: a.dims, srgb_gamma: a.srgb_gamma, data }
}

/// ProfileToneCurve → 4096 档 LUT（单调三次 Hermite，Fritsch-Carlson 限切线），
/// 外加末端斜率供 >1 线性外推（不把过曝钳平）。
fn tone_lut(points: &[(f32, f32)]) -> (Vec<f32>, f32) {
    const N: usize = 4096;
    if points.len() < 2 {
        return ((0..N).map(|i| i as f32 / (N - 1) as f32).collect(), 1.0);
    }
    let n = points.len();
    let xs: Vec<f32> = points.iter().map(|p| p.0).collect();
    let ys: Vec<f32> = points.iter().map(|p| p.1).collect();
    let mut d = vec![0.0f32; n - 1];
    for i in 0..n - 1 {
        let dx = (xs[i + 1] - xs[i]).max(1e-9);
        d[i] = (ys[i + 1] - ys[i]) / dx;
    }
    let mut m = vec![0.0f32; n];
    m[0] = d[0];
    m[n - 1] = d[n - 2];
    for i in 1..n - 1 {
        m[i] = if d[i - 1] * d[i] <= 0.0 { 0.0 } else { (d[i - 1] + d[i]) * 0.5 };
    }
    for i in 0..n - 1 {
        if d[i].abs() < 1e-9 {
            m[i] = 0.0;
            m[i + 1] = 0.0;
        } else {
            let a = m[i] / d[i];
            let b = m[i + 1] / d[i];
            let s = a * a + b * b;
            if s > 9.0 {
                let t = 3.0 / s.sqrt();
                m[i] = t * a * d[i];
                m[i + 1] = t * b * d[i];
            }
        }
    }
    let eval = |x: f32| -> f32 {
        if x <= xs[0] {
            return ys[0];
        }
        if x >= xs[n - 1] {
            return ys[n - 1];
        }
        let mut i = 0;
        while i + 1 < n && xs[i + 1] < x {
            i += 1;
        }
        let h = (xs[i + 1] - xs[i]).max(1e-9);
        let t = ((x - xs[i]) / h).clamp(0.0, 1.0);
        let (t2, t3) = (t * t, t * t * t);
        (2.0 * t3 - 3.0 * t2 + 1.0) * ys[i]
            + (t3 - 2.0 * t2 + t) * h * m[i]
            + (-2.0 * t3 + 3.0 * t2) * ys[i + 1]
            + (t3 - t2) * h * m[i + 1]
    };
    let lut = (0..N).map(|i| eval(i as f32 / (N - 1) as f32)).collect();
    (lut, d[n - 2].max(0.0))
}

// ---------- HSV 与 DeltaTable 应用（Adobe 参考实现口径，h ∈ [0,6)） ----------

fn rgb2hsv(p: [f32; 3]) -> (f32, f32, f32) {
    let (r, g, b) = (p[0], p[1], p[2]);
    let v = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let d = v - mn;
    if v <= 0.0 || d <= 0.0 {
        return (0.0, 0.0, v.max(0.0));
    }
    let s = d / v;
    let mut h = if (v - r).abs() < 1e-9 {
        (g - b) / d
    } else if (v - g).abs() < 1e-9 {
        2.0 + (b - r) / d
    } else {
        4.0 + (r - g) / d
    };
    if h < 0.0 {
        h += 6.0;
    }
    (h, s, v)
}

fn hsv2rgb(h: f32, s: f32, v: f32) -> [f32; 3] {
    if s <= 0.0 {
        return [v; 3];
    }
    let h = h.rem_euclid(6.0);
    let i = h.floor();
    let f = h - i;
    let p = v * (1.0 - s);
    let q = v * (1.0 - s * f);
    let t = v * (1.0 - s * (1.0 - f));
    match i as usize {
        0 => [v, t, p],
        1 => [q, v, p],
        2 => [p, v, t],
        3 => [p, q, v],
        4 => [t, p, v],
        _ => [v, p, q],
    }
}

fn hsd_apply(tab: &DeltaTable, h: &mut f32, s: &mut f32, v: &mut f32) {
    let (hd, sd, vd) = tab.dims;
    if hd == 0 || sd == 0 || tab.data.is_empty() {
        return;
    }
    let h_scale = if hd < 2 { 0.0 } else { hd as f32 / 6.0 };
    let h_scaled = *h * h_scale;
    let s_scaled = *s * (sd - 1) as f32;
    let h0 = (h_scaled as i32).max(0);
    // 只有一档饱和度的表：不做饱和度方向插值，下标也别越界。
    let s0 = if sd >= 2 { (s_scaled as i32).clamp(0, sd as i32 - 2) } else { 0 };
    let s_hi = if sd >= 2 { s0 as usize + 1 } else { 0 };
    let (h0, h1) = if h0 >= hd as i32 - 1 { (hd - 1, 0) } else { (h0 as usize, h0 as usize + 1) };
    let hf = h_scaled - h0 as f32;
    let sf = if sd >= 2 { s_scaled - s0 as f32 } else { 0.0 };
    let (hf0, sf0) = (1.0 - hf, 1.0 - sf);
    let at = |hh: usize, ss: usize, vv: usize| -> Hsb {
        // 统一成 val 最慢、sat 最快：XMP 的表天生这个顺序，
        // DCP 文件是 hue 最慢、val 最快，读进来时在 delta_tag 里转置。
        let idx = (vv * hd + hh) * sd + ss;
        tab.data[idx.min(tab.data.len() - 1)]
    };
    let (hue_shift, sat_scale, val_scale);
    if vd < 2 {
        let e00 = at(h0, s0 as usize, 0);
        let e01 = at(h1, s0 as usize, 0);
        let e10 = at(h0, s_hi, 0);
        let e11 = at(h1, s_hi, 0);
        hue_shift = sf0 * (hf0 * e00.hue_shift + hf * e01.hue_shift) + sf * (hf0 * e10.hue_shift + hf * e11.hue_shift);
        sat_scale = sf0 * (hf0 * e00.sat_scale + hf * e01.sat_scale) + sf * (hf0 * e10.sat_scale + hf * e11.sat_scale);
        val_scale = sf0 * (hf0 * e00.val_scale + hf * e01.val_scale) + sf * (hf0 * e10.val_scale + hf * e11.val_scale);
    } else {
        let v_enc = if tab.srgb_gamma { srgb_apply_gamma(*v) } else { *v };
        let v_scaled = v_enc.clamp(0.0, 1.0) * (vd - 1) as f32;
        let v0 = (v_scaled as i32).clamp(0, vd as i32 - 2) as usize;
        let vf = v_scaled - v0 as f32;
        let vf0 = 1.0 - vf;
        let (mut hs0, mut ss0, mut vs0) = (0.0, 0.0, 0.0);
        let (mut hs1, mut ss1, mut vs1) = (0.0, 0.0, 0.0);
        for (vv, w) in [(v0, vf0), (v0 + 1, vf)] {
            let e00 = at(h0, s0 as usize, vv);
            let e01 = at(h1, s0 as usize, vv);
            let e10 = at(h0, s_hi, vv);
            let e11 = at(h1, s_hi, vv);
            hs0 += w * (hf0 * e00.hue_shift + hf * e01.hue_shift);
            ss0 += w * (hf0 * e00.sat_scale + hf * e01.sat_scale);
            vs0 += w * (hf0 * e00.val_scale + hf * e01.val_scale);
            hs1 += w * (hf0 * e10.hue_shift + hf * e11.hue_shift);
            ss1 += w * (hf0 * e10.sat_scale + hf * e11.sat_scale);
            vs1 += w * (hf0 * e10.val_scale + hf * e11.val_scale);
        }
        hue_shift = sf0 * hs0 + sf * hs1;
        sat_scale = sf0 * ss0 + sf * ss1;
        val_scale = sf0 * vs0 + sf * vs1;
        if tab.srgb_gamma {
            // 不 clamp 上限：>1 的高光保持比例，色域外由 apply_delta 回退原值，
            // 绝不能在这里把云钳平。
            *v = srgb_invert_gamma((v_enc * val_scale).max(0.0));
            *h = (*h + hue_shift * 6.0 / 360.0).rem_euclid(6.0);
            *s *= sat_scale;
            return;
        }
    }
    *h = (*h + hue_shift * 6.0 / 360.0).rem_euclid(6.0);
    *s *= sat_scale;
    *v *= val_scale;
}

/// 在 ProPhoto 线性 RGB 上应用一张 DeltaTable。只在出现负值/非有限时回退原值
/// （RawTherapee 的 setUnlessOOG 也只查负）：亮于白的 >1 是合法高光，
/// 若把 >1 当色域外，亮天空会整片跳过 LookTable，饱和度和明度都提不上来。
fn apply_delta(tab: &DeltaTable, p: [f32; 3]) -> [f32; 3] {
    let (mut h, mut s, mut v) = rgb2hsv(p);
    if v <= 0.0 {
        return p;
    }
    hsd_apply(tab, &mut h, &mut s, &mut v);
    let out = hsv2rgb(h, s.clamp(0.0, 1.0), v);
    if out.iter().any(|c| !c.is_finite() || *c < 0.0) { p } else { out }
}

impl Ready {
    pub fn pixel(&self, p: [f32; 3], use_look: bool, use_tone: bool) -> [f32; 3] {
        let cam = [
            p[0] * self.bl_scale,
            p[1] * self.bl_scale,
            p[2] * self.bl_scale,
        ];
        let mut pp = mv(&self.cam2prophoto, cam).map(|v| if v.is_finite() { v.max(0.0) } else { 0.0 });
        if let Some(hs) = &self.huesat {
            pp = apply_delta(hs, pp);
        }
        if use_look {
            if let Some(lk) = &self.look {
                pp = apply_delta(lk, pp);
            }
        }
        if use_tone && !self.tone_lut.is_empty() {
            let n = self.tone_lut.len() - 1;
            for c in pp.iter_mut() {
                *c = if *c <= 0.0 {
                    0.0
                } else if *c >= 1.0 {
                    1.0 + (*c - 1.0) * self.tone_end_slope
                } else {
                    let x = *c * n as f32;
                    let i = (x as usize).min(n - 1);
                    let f = x - i as f32;
                    self.tone_lut[i] * (1.0 - f) + self.tone_lut[i + 1] * f
                };
            }
        }
        let srgb = mv(&self.prophoto2srgb, pp);
        // 只套 DCP 自带曲线，不再额外加 shoulder/抬暗：Adobe 整套的高光形状
        // 已经写在 ProfileToneCurve 里，再加一道就是双重压暗。
        let mut out = [0.0; 3];
        for c in 0..3 {
            out[c] = if srgb[c].is_finite() { srgb[c].clamp(0.0, 1.0) } else { 0.0 };
        }
        out
    }

    /// 诊断：同一相机 RGB 分别只走矩阵 / 加 LookTable / 加色调曲线。
    pub fn debug_pixel(&self, p: [f32; 3]) -> [[f32; 3]; 3] {
        [self.pixel(p, false, false), self.pixel(p, true, false), self.pixel(p, true, true)]
    }

    /// 诊断：逐级 RGB（相机→ProPhoto→HueSat→Look→曲线→sRGB 线性）。
    pub fn stages(&self, p: [f32; 3]) -> Vec<(&'static str, [f32; 3])> {
        let cam = [
            p[0] * self.bl_scale,
            p[1] * self.bl_scale,
            p[2] * self.bl_scale,
        ];
        let mut out = vec![("相机raw×曝光offset", cam)];
        let mut pp = mv(&self.cam2prophoto, cam).map(|v| if v.is_finite() { v.max(0.0) } else { 0.0 });
        out.push(("ProPhoto", pp));
        if let Some(hs) = &self.huesat {
            pp = apply_delta(hs, pp);
            out.push(("+HueSatMap", pp));
        }
        if let Some(lk) = &self.look {
            pp = apply_delta(lk, pp);
            out.push(("+LookTable", pp));
        }
        if !self.tone_lut.is_empty() {
            let n = self.tone_lut.len() - 1;
            for c in pp.iter_mut() {
                *c = if *c <= 0.0 {
                    0.0
                } else if *c >= 1.0 {
                    1.0 + (*c - 1.0) * self.tone_end_slope
                } else {
                    let x = *c * n as f32;
                    let i = (x as usize).min(n - 1);
                    let f = x - i as f32;
                    self.tone_lut[i] * (1.0 - f) + self.tone_lut[i + 1] * f
                };
            }
            out.push(("+曲线", pp));
        }
        out.push(("sRGB线性", mv(&self.prophoto2srgb, pp)));
        out
    }

    /// 拍摄白在相机坐标里的值（诊断用）：输入这个应当出来中性灰白。
    pub fn neutral(&self) -> [f32; 3] {
        self.neutral
    }

    /// 诊断：白点 xy、插值权重、相机白（矩阵×白XYZ）、neutral 与它的逐通道比。
    /// 比值三通道相等才说明白点迭代收敛、矩阵链自洽。
    pub fn debug_white(&self) -> String {
        let xy = {
            // 反推：cam2prophoto 的逆把 ProPhoto 白映回相机坐标即相机白方向
            let inv_pp = inv(&self.cam2prophoto).unwrap();
            let cw = mv(&inv_pp, [1.0, 1.0, 1.0]);
            cw
        };
        let ratio = [
            self.neutral[0] / xy[0],
            self.neutral[1] / xy[1],
            self.neutral[2] / xy[2],
        ];
        format!("相机白方向 {xy:.4?}  neutral/相机白 {ratio:.4?}（应三通道相等）")
    }

    /// 相机 RGB（demosaic 后、未白平衡）→ sRGB 线性（含软肩部），就地改写。
    pub fn apply_to_srgb(&self, planes: &mut [[f32; 3]]) {
        use rayon::prelude::*;
        planes.par_chunks_mut(4096).for_each(|chunk| {
            for p in chunk.iter_mut() {
                *p = self.pixel(*p, true, true);
            }
        });
    }
}
