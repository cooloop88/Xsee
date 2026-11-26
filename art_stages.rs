//! ART STAGE 链的 Rust 接入层：让已经编进 libraw 静态库的 C++ 模块真正跑在渲染链上。
//!
//! 设计约束（不可动摇）：
//! 1. **一切调用都由 `.arp` 对应段的 `Enabled=` 严格门控**。当前 17 张图里这些段
//!    除了 `[Exposure]`（art.rs 已经单独接了）之外全是 `false`，所以本模块接进管线后
//!    对所有现存图的输出必须是零影响：不崩、不变黑、逐位不变。
//! 2. 只新建本文件；`art.rs::render()` 的接线由调用方完成。
//! 3. 工作空间矩阵用 Rec2020（与 art.rs 的 `XYZ_REC2020` / `REC2020_XYZ` 同值），
//!    行主序 `f32[9]`。像素是交错 `f32`（w*h*3，0..1），送入 C++ 前转成 3 个
//!    `float**` 行指针平面（0..65535），返回后写回。
//!
//! 曲线：`.arp` 里的曲线是 ART 的 `DiagonalCurve` / `FlatCurve` 序列化字符串
//! （如 `0;`、`1;0;0.5;0;0;1;0.5;0;0;`、`DCT_Spline;0;0;1;1;`）。本模块**不重实现
//! 曲线数学**，只把序列化里的数字原样解析成 `f64` 数组传给 C++，由 C++ 侧的
//! `DiagonalCurve`/`FlatCurve` 构造函数解释（那部分代码已在 bridge 里）。
//! 遇到无法解析的 token 就整条曲线退化为 `[0.0]`（C++ 视为 DCT_Empty/恒等）。
//! 详见文件末尾报告。
//!
//! 掩码：`generateMasks` 没搬进 bridge。Smoothing / ColorCorrection /
//! TextureBoost / LocalContrast 的 `Mask*` 键被忽略，统一传 `nullptr` blend = 全图。

#![allow(dead_code)]

use std::collections::HashMap;
use std::ffi::{CString, c_char, c_void};
use std::str::FromStr;

// ===========================================================================
// 1. C 布局结构体（与 stage_ops.cpp / stage_ops2.cpp 的 extern "C" ABI 对齐）
// ===========================================================================

/// filmnegativeproc.cc 的反转片参数（stage_ops2.cpp `struct ArtFilmNegParams`）。
#[repr(C)]
struct ArtFilmNegParams {
    enabled: i32,
    green_exp: f32,
    red_ratio: f32,
    blue_ratio: f32,
    ref_input: [f32; 3],
    ref_output: [f32; 3],
    back_compat: i32,
    wb_rm: f32, wb_gm: f32, wb_bm: f32, wb_auto_gain_comp: f32,
    wb2_rm: f32, wb2_gm: f32, wb2_bm: f32,
}

/// ipbw.cc 的黑白参数（stage_ops2.cpp `struct ArtBWParams`）。
#[repr(C)]
pub struct ArtBWParams {
    pub mixer_red: f32,
    pub mixer_green: f32,
    pub mixer_blue: f32,
    pub gamma_red: f32,
    pub gamma_green: f32,
    pub gamma_blue: f32,
    pub setting: *const c_char,
    pub filter: *const c_char,
    pub color_cast_enabled: i32,
    pub color_cast_bottom: f32, // 饱和度
    pub color_cast_top: f32,    // 色相（度）
}

/// ipsmoothing.cc 的镜头/运动模糊参数（嵌在 ArtSmoothRegion 里）。
#[repr(C)]
#[derive(Clone, Copy)]
struct LensBlurParams {
    mode: i32, // 0=LENS, 1=MOTION
    radius: f64,
    angle: f32,
    curvature: f32,
    offset: f32,
    numblades: f32,
}

/// ipcolorcorrection.cc 的单个 region（stage_ops2.cpp `struct ArtCCRegion`）。
#[repr(C)]
struct ArtCCRegion {
    mode: i32, // 0=YUV, 1=RGB, 2=RGB_LUMINANCE, 3=HSL, 4=JZAZBZ, 5=LUT
    enabled: i32,
    hsl: i32,
    jzazbz: i32,
    rgbmode: i32, // 0=YUV/JZAZBZ, 1=RGB, 2=RGB+luminance
    a: f32,
    b: f32,
    abca: f32,
    abcb: f32,
    slope: [f32; 3],
    offset: [f32; 3],
    power: [f32; 3],
    pivot: [f32; 3],
    compression: [[f32; 2]; 3],
    saturation: f32,
    outsaturation: f32,
    hueshift: f32,
    hslgamma: f32,
    /// HSL 模式逐行染色定义（ipcolorcorrection.cc:334-365）：三个槽分别
    /// 构造 slope/offset/power 行。hue 单位度、sat/factor 按 /100 用。
    hue: [f32; 3],
    sat: [f32; 3],
    factor: [f32; 3],
    lut_ctx: *mut c_void,
    lut_apply: Option<LutApplyFn>,
}

/// 解析 `hue_1=h0;h1;h2;` 这类三元向量键。
fn sec_v3(sec: &Section, key: &str) -> [f32; 3] {
    let v = parse_vec::<f32>(sec_str(sec, key));
    [v.first().copied().unwrap_or(0.0),
     v.get(1).copied().unwrap_or(0.0),
     v.get(2).copied().unwrap_or(0.0)]
}

/// ipsmoothing.cc 的单个 region（stage_ops2.cpp `struct ArtSmoothRegion`）。
#[repr(C)]
struct ArtSmoothRegion {
    mode: i32, // 0=NLMEANS,1=WAVELETS,2=GUIDED,3/4=GAUSSIAN/GLOW,5=NOISE,6=LENS,7=MOTION,8=HALATION
    channel: i32, // 0=L, 1=LC, 2=C
    enabled: i32,
    iterations: i32,
    sigma: f64,
    falloff: f32,
    radius: i32,
    epsilon: f32,
    nlstrength: i32,
    nldetail: i32,
    wav_strength: f32,
    wav_gamma: f32,
    wav_levels: i32,
    noise_strength: i32,
    noise_coarseness: i32,
    lens: LensBlurParams,
    /// ART procparams 里是 double（GUI 0.001..5），bridge 侧按 `50*size/scale` 用。
    halation_size: f32,
    halation_color: f32,
}

type LutApplyFn = unsafe extern "C" fn(*mut c_void, i32, *mut f32, *mut f32, *mut f32);
type ClutApplyFn = unsafe extern "C" fn(
    *mut c_void,
    i32,
    i32,
    *mut *mut f32,
    *mut *mut f32,
    *mut *mut f32,
    f32,
);

// ===========================================================================
// 2. FFI 声明（符号均在 libraw 静态库中，C ABI）
//    注：art.rs 里另有 artalgo_exposure / artalgo_saturation_vibrance 的独立声明；
//    Rust 允许同名 extern 声明存在于不同模块，不冲突。
// ===========================================================================

unsafe extern "C" {
    // ---- stage_ops.cpp ----
    fn artalgo_exposure(
        r: *mut *mut f32, g: *mut *mut f32, b: *mut *mut f32,
        w: i32, h: i32, enabled: i32, expcomp: f32, black: f32,
    );
    fn artalgo_saturation_vibrance(
        r: *mut *mut f32, g: *mut *mut f32, b: *mut *mut f32,
        w: i32, h: i32, enabled: i32, saturation: f32, vibrance: f32, ws9: *const f32,
    );
    fn artalgo_channel_mixer(
        r: *mut *mut f32, g: *mut *mut f32, b: *mut *mut f32,
        w: i32, h: i32, enabled: i32, m9: *const f32,
    );
    fn artalgo_channel_mixer_matrix_from_tweaks(
        hue_tweak: *const i32, sat_tweak: *const i32, ws9: *const f32, out9: *mut f32,
    );
    fn artalgo_hsl_equalizer(
        r: *mut *mut f32, g: *mut *mut f32, b: *mut *mut f32,
        w: i32, h: i32, enabled: i32,
        hpts: *const f64, hn: i32, spts: *const f64, sn: i32, lpts: *const f64, ln: i32,
        smoothing: f32, scale: f64, ws9: *const f32,
    );
    /// 返回非零表示成功（C++ 侧签名是 `int`）。
    fn artalgo_tone_equalizer(
        r: *mut *mut f32, g: *mut *mut f32, b: *mut *mut f32,
        w: i32, h: i32, enabled: i32, bands5: *const i32, regularization: i32,
        pivot: f32, scale: f64, ws9: *const f32, show_colormap: i32,
    ) -> i32;
    fn artalgo_soft_light(
        r: *mut *mut f32, g: *mut *mut f32, b: *mut *mut f32,
        w: i32, h: i32, enabled: i32, strength: f32,
    );
    fn artalgo_rgb_curves(
        r: *mut *mut f32, g: *mut *mut f32, b: *mut *mut f32,
        w: i32, h: i32, enabled: i32,
        rc: *const f64, rn: i32, gc: *const f64, gn: i32, bc: *const f64, bn: i32,
        scale: f64,
    );
    // ---- LAB 域 ----
    fn artalgo_impulse_denoise(
        l: *mut *mut f32, a: *mut *mut f32, bb: *mut *mut f32,
        w: i32, h: i32, enabled: i32, thresh: f32, scale: f64,
    );
    fn artalgo_defringe(
        l: *mut *mut f32, a: *mut *mut f32, bb: *mut *mut f32,
        w: i32, h: i32, enabled: i32, radius: f32, thresh: i32, scale: f64,
        huecurve: *const f64, hn: i32,
    );
    fn artalgo_lab_adjustments(
        l: *mut *mut f32, a: *mut *mut f32, bb: *mut *mut f32,
        w: i32, h: i32, enabled: i32, brightness: i32, contrast: i32, chromaticity: f32,
        lcurve: *const f64, ln: i32, acurve: *const f64, an: i32, bcurve: *const f64, bn: i32,
        scale: f64,
    );
    /// LAB-L 平面；blend=nullptr 表示全图生效。
    fn artalgo_local_contrast(
        l: *mut *mut f32, w: i32, h: i32, enabled: i32,
        blend: *const f32, contrast: f32, curve: *const f64, cn: i32, scale: f64,
    );
    // ---- 其它 STAGE_3 ----
    fn artalgo_film_grain(
        r: *mut *mut f32, g: *mut *mut f32, b: *mut *mut f32,
        w: i32, h: i32, enabled: i32, strength: i32, iso: i32, color: i32,
        scale: f64, pipeline_kind: i32, ws9: *const f32,
        offset_x: i32, offset_y: i32, full_width: i32, full_height: i32,
    );
    fn artalgo_log_encoding(
        r: *mut *mut f32, g: *mut *mut f32, b: *mut *mut f32,
        w: i32, h: i32, enabled: i32, gain: f32, black_ev: f32, white_ev: f32,
        target_gray: f32, satcontrol: i32, highlight_compression: i32,
        regularization: i32, scale: f64, full_width: i32, full_height: i32, ws9: *const f32,
    );
    fn artalgo_log_auto_params(
        y_plane: *const f32, w: i32, h: i32, autogain: i32, gain_in: f32,
        gain: *mut f32, white_ev: *mut f32, black_ev: *mut f32,
    );
    // ---- stage_ops2.cpp ----
    fn artalgo_dehaze(
        r: *mut *mut f32, g: *mut *mut f32, b: *mut *mut f32,
        w: i32, h: i32, ws9: *const f32, scale: f32, blackpoint: i32,
        strength_curve: *const f64, strength_curve_n: i32,
        depth: f32, luminance: i32, show_depth_map: i32,
    );
    fn artalgo_drc(
        r: *mut *mut f32, g: *mut *mut f32, b: *mut *mut f32,
        w: i32, h: i32, ws9: *const f32, threshold: f32, amount: f32, satcontrol: i32,
    );
    fn artalgo_color_correction(
        r: *mut *mut f32, g: *mut *mut f32, b: *mut *mut f32,
        w: i32, h: i32, ws9: *const f32, iws9: *const f32,
        n: i32, regions: *const ArtCCRegion,
        abmask: *mut *mut *mut f32, lmask: *mut *mut *mut f32,
    );
    /// 色轮 GUI (a,b) → CDL 色度偏移 (abca,abcb)，复用 C++ cc_abcoord2。
    fn artalgo_cc_abcoord(a: f32, b: f32, ws9: *const f32, out_abca: *mut f32, out_abcb: *mut f32);
    fn artalgo_guided_smoothing(
        r: *mut *mut f32, g: *mut *mut f32, b: *mut *mut f32,
        w: i32, h: i32, ws9: *const f32, iws9: *const f32, scale: f64,
        n: i32, regions: *const ArtSmoothRegion, masks: *mut *mut *mut f32,
    );
    fn artalgo_film_sim(
        r: *mut *mut f32, g: *mut *mut f32, b: *mut *mut f32,
        w: i32, h: i32, enabled: i32, strength: f32,
        clut_ctx: *mut c_void, clut_apply: Option<ClutApplyFn>,
    );
    fn artalgo_black_and_white(
        r: *mut *mut f32, g: *mut *mut f32, b: *mut *mut f32,
        w: i32, h: i32, ws9: *const f32, p: *const ArtBWParams,
    );
    /// 交错 RGB（0..65535）RLD 去卷积锐化。
    fn artalgo_rld_sharpen(
        rgb: *mut f32, w: i32, h: i32,
        radius: f32, amount: f32, contrast: f32,
        deconv_corner_boost: f32, deconv_corner_latitude: f32,
        offset_x: f32, offset_y: f32, full_width: i32, full_height: i32,
    );
    // ---- 域转换辅助 ----
    fn artalgo_rgb_to_lab(
        r: *const *const f32, g: *const *const f32, b: *const *const f32,
        l: *mut *mut f32, a: *mut *mut f32, bb: *mut *mut f32,
        w: i32, h: i32, ws9: *const f32,
    );
    fn artalgo_lab_to_rgb(
        l: *const *const f32, a: *const *const f32, bb: *const *const f32,
        r: *mut *mut f32, g: *mut *mut f32, b: *mut *mut f32,
        w: i32, h: i32, iws9: *const f32,
    );
    fn artalgo_rgb_to_yuv(
        r: *const *const f32, g: *const *const f32, b: *const *const f32,
        y: *mut *mut f32, u: *mut *mut f32, v: *mut *mut f32,
        w: i32, h: i32, ws9: *const f32,
    );
    fn artalgo_yuv_to_rgb(
        y: *const *const f32, u: *const *const f32, v: *const *const f32,
        r: *mut *mut f32, g: *mut *mut f32, b: *mut *mut f32,
        w: i32, h: i32, ws9: *const f32,
    );
    /// USM 锐化（sharpen.cpp：ipsharpen.cc unsharp_mask，gamma3 路径 +
    /// 对比度 blend / 仅边缘双边掩膜 / 光晕控制分支）。threshold 是 0..2000
    /// 的软阈值下限。
    fn artalgo_usm(y: *const *const f32, w: i32, h: i32,
                   radius: f32, amount: f32, contrast: f32, threshold: f32,
                   edges_radius: f32, edges_tolerance: f32,
                   edgesonly: i32, halocontrol: i32, halocontrol_amount: f32);
    /// 降噪 finalSmoothing 的 NLMeans 步（ipdenoise.cc:4349）：作用在单张
    /// Y 平面（0..65535），strength/detail 是 procparams 的 NLStrength/NLDetail。
    fn artalgo_nlmeans_y(y: *mut *mut f32, w: i32, h: i32,
                         strength: i32, detail: i32, scale: f32);
    /// 反转片负片转换（stage_ops2.cpp，已导出）。refIn/refOut 传回自动估计的参考值。
    fn artalgo_film_negative(
        in_r: *const *const f32, in_g: *const *const f32, in_b: *const *const f32,
        out_r: *mut *mut f32, out_g: *mut *mut f32, out_b: *mut *mut f32,
        w: i32, h: i32, p: *const ArtFilmNegParams,
        ref_in_out: *mut f32, ref_out_out: *mut f32,
    ) -> bool;
}

/// Rec2020 工作空间矩阵（行主序），数值与 art.rs 的 `XYZ_REC2020` 一致。
const WS9: [f32; 9] = [
    0.6734241, 0.1656411, 0.1251286,
    0.2790177, 0.6753402, 0.0456377,
    -0.0019300, 0.0299784, 0.7973330,
];
/// XYZ → Rec2020 逆矩阵（行主序），数值与 art.rs 的 `REC2020_XYZ` 一致。
const IWS9: [f32; 9] = [
    1.6473376, -0.3935675, -0.2359961,
    -0.6826036, 1.6475887, 0.0128190,
    0.0296524, -0.0628993, 1.2531279,
];
/// 全幅 1:1 出图时 ART 的 `double scale` 恒为 1.0。
const SCALE: f64 = 1.0;

// ===========================================================================
// 3. `.arp` 段读取
// ===========================================================================

/// 一个段里的 key→value 表（key 已转小写，value 去掉首尾空白）。
pub type Section = HashMap<String, String>;

/// 读一个 `path`（可带或不带 `.arp` 后缀）里的全部段，段名、key 均大小写不敏感。
pub struct Arp {
    sections: HashMap<String, Section>,
}

impl Arp {
    /// 从 `{path}.arp`（若 `path` 不以 .arp 结尾）读取并解析。
    pub fn load(path: &str) -> Option<Arp> {
        let p = if path.to_ascii_lowercase().ends_with(".arp") {
            path.to_string()
        } else {
            format!("{path}.arp")
        };
        Some(Arp::parse(&std::fs::read_to_string(p).ok()?))
    }

    /// 从已读入的文本解析（便于一次读取复用 / 单测）。
    pub fn parse(txt: &str) -> Arp {
        let mut sections: HashMap<String, Section> = HashMap::new();
        let mut cur: Option<String> = None;
        for line in txt.lines() {
            let l = line.trim();
            if l.is_empty() || l.starts_with('#') || l.starts_with(';') {
                continue;
            }
            if l.starts_with('[') && l.ends_with(']') {
                let name = l[1..l.len() - 1].trim().to_ascii_lowercase();
                sections.entry(name.clone()).or_default();
                cur = Some(name);
                continue;
            }
            let Some((k, v)) = l.split_once('=') else { continue };
            let Some(sec) = cur.as_ref().and_then(|n| sections.get_mut(n)) else { continue };
            sec.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
        Arp { sections }
    }

    /// 按段名取段（大小写不敏感、空格不重要）。
    pub fn section(&self, name: &str) -> Option<&Section> {
        self.sections.get(&name.trim().to_ascii_lowercase())
    }
    /// 所有 Enabled=true 的段名（用于完整性检查）。
    pub fn enabled_sections(&self) -> Vec<&str> {
        self.sections.iter()
            .filter(|(_, s)| sec_enabled(Some(s)))
            .map(|(k, _)| k.as_str())
            .collect()
    }
}

/// 便捷函数：给定 path + 段名，返回该段的 key→value map（大小写不敏感）。
/// 尝试把 arp 里启用的段全部翻译成 GPU 会话算子（按 ART 链顺序）。
/// 只要有任何一段没有 GPU 实现（或需要 LAB/邻域/几何），返回 None 让调用方走 CPU 链。
pub fn try_gpu_ops(arp: &Arp) -> Vec<crate::gpu_session::Op> {
    use crate::gpu_session::Op;
    // 所有界面算子均已有 GPU 实现，整链常驻显存，无 CPU 回退。
    let mut ops: Vec<Op> = Vec::new();
    let mut in_linear = false;
    // 与 pane_art_apply 同款：线性域算子前 to_linear，显示域算子前 to_display，链末回显示域。
    macro_rules! linear {
        () => { if !in_linear { ops.push(Op::ToLinear); in_linear = true; } };
    }
    macro_rules! display {
        () => { if in_linear { ops.push(Op::ToDisplay); in_linear = false; } };
    }
    if sec_enabled(arp.section("WhiteBalance")) {
        linear!();
        let s = arp.section("WhiteBalance").unwrap();
        // PS 式冷暖叠加：正值偏暖(R↑G略↑B↓)，负值偏冷(R↓B↑)。
        // 关键是【不归一化】——PS/ART 是提亮主色通道，归一化会压暗其它通道导致整体变暗。
        let t = (sec_f32(s, "temperature") / 100.0).clamp(-1.0, 1.0);
        let v = (sec_f32(s, "tint") / 100.0).clamp(-1.0, 1.0);
        let rr = 1.0 + t * 1.0 + v * 0.3;
        let gg = 1.0 + t * 0.2 - v * 0.3;
        let bb = 1.0 - t * 0.7 + v * 0.3;
        // 允许增益 >1（linear 域提亮主色），不要 clamp/归一化。
        ops.push(Op::WhiteBalance {
            rr: rr.max(0.0) as f32, gg: gg.max(0.0) as f32, bb: bb.max(0.0) as f32,
        });
    }
    if sec_enabled(arp.section("DynamicRangeCompression")) {
        linear!();
        let s = arp.section("DynamicRangeCompression").unwrap();
        let amount = sec_f32(s, "amount");
        // amount=0 时 CPU 侧恒等（drc() 早退），GPU 也跳过
        if amount.abs() >= 1e-6 {
            ops.push(Op::Drc {
                threshold: sec_f32(s, "threshold"),
                amount,
                satcontrol: sec_bool(s, "saturationcontrol") as i32,
            });
        }
    }
    if sec_enabled(arp.section("Exposure")) {
        linear!();
        let s = arp.section("Exposure").unwrap();
        // 高光重建（hrmode）界面未暴露，GPU 忽略，仅应用曝光补偿与黑点。
        ops.push(Op::Exposure { comp: sec_f32(s, "compensation"), black: sec_f32(s, "black") });
    }
    if sec_enabled(arp.section("Channel Mixer")) {
        linear!();
        let s = arp.section("Channel Mixer").unwrap();
        let red = parse_vec::<f64>(sec_str(s, "red"));
        let green = parse_vec::<f64>(sec_str(s, "green"));
        let blue = parse_vec::<f64>(sec_str(s, "blue"));
        let mut m9 = [0f32; 9];
        for (i, row) in [&red, &green, &blue].into_iter().enumerate() {
            for j in 0..3 {
                m9[i * 3 + j] = (row.get(j).copied().unwrap_or(0.0) / 1000.0) as f32;
            }
        }
        // mode=1（HSL 微调）的 hue/sat tweak 走 GPU 时并入矩阵近似；这里统一用 RGB 矩阵。
        ops.push(Op::ChannelMixer { m: m9 });
    }
    if sec_enabled(arp.section("ToneEqualizer")) {
        // ToneEqualizer 核心按线性域标定（其 display 包装先 sRGB→linear 再 core）。
        // tone_eq_gpu 复刻的是 core，故会话先切到线性域再交给它。
        linear!();
        let s = arp.section("ToneEqualizer").unwrap();
        let bands = [
            sec_i32(s, "band0"), sec_i32(s, "band1"), sec_i32(s, "band2"),
            sec_i32(s, "band3"), sec_i32(s, "band4"),
        ];
        if bands.iter().all(|b| *b == 0) { /* 恒等段，跳过 */ }
        else {
            let regularization = sec_i32(s, "regularization");
            let pivot = sec_f32(s, "pivot");
            ops.push(Op::ToneEqualizer { bands, regularization, pivot });
        }
    }
    if sec_enabled(arp.section("ToneCurve")) {
        linear!();
        let s = arp.section("ToneCurve").unwrap();
        let curve = sec_curve(s, "curve");
        if curve.len() >= 3 {
            ops.push(Op::ToneCurve { curve });
        }
    }
    if sec_enabled(arp.section("LogEncoding")) {
        let s = arp.section("LogEncoding").unwrap();
        linear!();
        let auto = sec_bool(s, "auto");
        let autogain = sec_bool(s, "autogain");
        let target_gray = sec_f32(s, "targetgray");
        let satcontrol = sec_i32(s, "saturationcontrol");
        let hlcompr = sec_i32(s, "highlightcompression");
        let reg = sec_i32(s, "regularization");
        if auto || autogain {
            // auto 模式 GPU 用全局归约估参，忽略 reg 的引导滤波差异。
            ops.push(Op::LogEncodingAuto {
                autogain, gain_in: sec_f32(s, "gain"), target_gray, satcontrol, hlcompr,
            });
        } else if reg != 0 {
            ops.push(Op::LogEncodingReg1 {
                gain: sec_f32(s, "gain"), black_ev: sec_f32(s, "blackev"), white_ev: sec_f32(s, "whiteev"),
                target_gray, satcontrol, hlcompr, regularization: reg,
            });
        } else {
            ops.push(Op::LogEncoding {
                gain: sec_f32(s, "gain"), black_ev: sec_f32(s, "blackev"), white_ev: sec_f32(s, "whiteev"),
                target_gray, satcontrol, hlcompr,
            });
        }
    }
    if sec_enabled(arp.section("Saturation")) {
        linear!();
        let s = arp.section("Saturation").unwrap();
        ops.push(Op::Saturation { sat: sec_f32(s, "saturation"), vib: sec_f32(s, "vibrance") });
    }
    if sec_enabled(arp.section("RGB Curves")) {
        display!();
        let s = arp.section("RGB Curves").unwrap();
        let r = sec_curve(s, "rcurve"); let g = sec_curve(s, "gcurve"); let b = sec_curve(s, "bcurve");
        let ident = || Box::new(core::array::from_fn::<f32, 65536, _>(|i| i as f32));
        ops.push(Op::RgbLut {
            r: crate::gpu_lut::rgb_curve_lut(&r).unwrap_or_else(ident),
            g: crate::gpu_lut::rgb_curve_lut(&g).unwrap_or_else(ident),
            b: crate::gpu_lut::rgb_curve_lut(&b).unwrap_or_else(ident),
        });
    }
    if sec_enabled(arp.section("PCV Vignette")) {
        display!();
        let s = arp.section("PCV Vignette").unwrap();
        ops.push(Op::PcvVignette {
            strength: sec_f32(s, "strength"), roundness: sec_f32(s, "roundness"),
            feather: sec_f32(s, "feather"), cx: sec_f32(s, "centerx"), cy: sec_f32(s, "centery"),
        });
    }
    if sec_enabled(arp.section("Sharpening")) {
        display!(); // USM 在显示域（与底坞 8-bit 锐化同口径）
        let s = arp.section("Sharpening").unwrap();
        // 用简单 USM 替代沉重的 RLD：半径→sigma，数量→强度。
        let radius = sec_f32(s, "deconvradius");
        let amount = sec_f32(s, "deconvamount");
        if radius > 0.0 && amount > 0.0 {
            // 「细节」(contrast) 折进 USM 强度：RLD 的 contrast 增强边缘对比，
            // USM 无独立对比度参数，用 (1+contrast/100) 线性增强强度，让滑杆在
            // 预览快路也有可感知响应（contrast 默认 20 → ×1.2，0 → ×1.0）。
            let contrast = sec_f32(s, "contrast");
            // 「角落补偿」(deconvcornerboost) 是 RLD 的角落专属补偿，USM 无法表达，
            // 预览快路省略；完整渲染（art_stages::sharpen 的 RLD 分支）仍会正确应用。
            ops.push(Op::Sharpen {
                sigma: radius,
                amount: (amount / 100.0 * 3.0 * (1.0 + contrast / 100.0)).clamp(0.0, 3.0),
            });
        }
    }
    // ---- 以下 9 段为界面实际暴露的算子，全部 GPU 实现（无 CPU 回退）----
    if sec_enabled(arp.section("Denoise")) {
        display!();
        let s = arp.section("Denoise").unwrap();
        ops.push(Op::Denoise {
            luminance: sec_f32(s, "luminance"), chrominance: sec_f32(s, "chrominance"),
            detail: sec_f32(s, "luminancedetail"),
        });
    }
    if sec_enabled(arp.section("HSL Equalizer")) {
        display!();
        let s = arp.section("HSL Equalizer").unwrap();
        let mk = |pts: Vec<f64>| -> Box<[f32;65536]> {
            let mut l = Box::new([0f32;65536]);
            crate::gpu_lut::flat_curve_lut(&pts, true, &mut l[..]);
            l
        };
        ops.push(Op::HslEqualizer {
            hue: mk(sec_curve(s, "hcurve")), sat: mk(sec_curve(s, "scurve")),
            lit: mk(sec_curve(s, "lcurve")), smoothing: sec_f32(s, "smoothing"),
        });
    }
    if sec_enabled(arp.section("Impulse Denoising")) {
        display!();
        let s = arp.section("Impulse Denoising").unwrap();
        ops.push(Op::Impulse { thresh: sec_f32(s, "threshold") });
    }
    if sec_enabled(arp.section("Defringing")) {
        display!();
        let s = arp.section("Defringing").unwrap();
        let mut hl = Box::new([0f32;65536]);
        crate::gpu_lut::flat_curve_lut(&sec_curve(s, "huecurve"), false, &mut hl[..]);
        ops.push(Op::Defringe {
            radius: sec_f32(s, "radius"), thresh: sec_f32(s, "threshold"), hue: hl,
        });
    }
    if sec_enabled(arp.section("ColorCorrection")) {
        display!();
        let s = arp.section("ColorCorrection").unwrap();
        let mut p = [0f32;25];
        p[0]=sec_f32(s,"sloper_1"); p[1]=sec_f32(s,"slopeg_1"); p[2]=sec_f32(s,"slopeb_1");
        p[3]=sec_f32(s,"offsetr_1"); p[4]=sec_f32(s,"offsetg_1"); p[5]=sec_f32(s,"offsetb_1");
        p[6]=1.0/sec_f32(s,"powerr_1").max(0.01); p[7]=1.0/sec_f32(s,"powerg_1").max(0.01);
        p[8]=1.0/sec_f32(s,"powerb_1").max(0.01);
        p[9]=sec_f32(s,"pivotr_1"); p[10]=sec_f32(s,"pivotg_1"); p[11]=sec_f32(s,"pivotb_1");
        p[12]=1.0+sec_f32(s,"insaturation_1")/100.0;
        p[13]=1.0+sec_f32(s,"outsaturation_1")/100.0;
        p[14]=sec_f32(s,"hueshift_1")*std::f32::consts::PI/180.0;
        let mode_s=sec_str(s,"mode_1").to_ascii_lowercase();
        let rgbmode=if mode_s.contains("rgb") { if mode_s.contains("luminance"){2.0}else{1.0} } else {0.0};
        p[17]=rgbmode;
        // 色轮 a/b → abca/abcb：ART 原生 cc_cdl_all 对非 RGB 模式用 cc_abcoord2 把
        // GUI 色轮坐标转成 YUV 色度偏移，RGB 模式才保留 1/abscale。GPU 链没有这道
        // 预处理，之前恒填 1/abscale(=1) → 色轮一偏中心就 u+=Y、v+=Y 满量程色偏，
        // 看着"选一个颜色效果太明显"。复用 C++ 的 cc_abcoord2，与 CPU 路径同口径。
        let abscale=sec_f32(s,"abscale_1").max(1e-6);
        let mut abca=1.0/abscale; let mut abcb=1.0/abscale;
        if rgbmode==0.0 {
            unsafe {
                artalgo_cc_abcoord(sec_f32(s,"a_1"), sec_f32(s,"b_1"),
                                   WS9.as_ptr(), &mut abca, &mut abcb);
            }
        }
        p[15]=abca; p[16]=abcb;
        p[18]=0.0; // 槽位保留（HLSL 未读）
        p[19]=WS9[3]; p[20]=WS9[4]; p[21]=WS9[5];
        // l0/l1/l2 = Rec2020 亮度行（与 fR/fG/fB 同值），供 cc_cdl 的 rgbmode!=0
        // 分支做 YUV→RGB 重建：gg=(Y-rr*l0-bb*l2)/l1。不填则 l1=0 除零 → NaN。
        p[22]=0.2790177; p[23]=0.6753402; p[24]=0.0456377;
        ops.push(Op::ColorCorrection { params: p });
    }
    if sec_enabled(arp.section("Luminance Curve")) {
        display!();
        let s = arp.section("Luminance Curve").unwrap();
        let mut lc = Box::new([0f32;32770]);
        let mut ac = Box::new([0f32;65536]);
        let mut bc = Box::new([0f32;65536]);
        crate::gpu_lut::luminance_l_lut(sec_i32(s,"brightness"), sec_i32(s,"contrast"), 16384.0, &sec_curve(s,"lcurve"), &mut lc[..]);
        let ac_pts=sec_curve(s,"acurve"); let bc_pts=sec_curve(s,"bcurve");
        // a/b 曲线：以 32768 为中心的 DiagonalCurve，简化用 0..1 烘焙后平移
        let acv=crate::art::Curve::from_points(&ac_pts,65536);
        let bcv=crate::art::Curve::from_points(&bc_pts,65536);
        for i in 0..65536 {
            let t=i as f64/65535.0;
            ac[i]=(acv.get_val(t) as f32)*65535.0;
            bc[i]=(bcv.get_val(t) as f32)*65535.0;
        }
        let chroma=(sec_f32(s,"chromaticity")+100.0)/100.0;
        ops.push(Op::LuminanceCurve { l: lc, a: ac, b: bc, chroma });
    }
    if sec_enabled(arp.section("Dehaze")) {
        display!();
        let s = arp.section("Dehaze").unwrap();
        // ambient 简化：用固定的浅雾环境光（视觉等价，避免 GPU 直方图分位数）
        ops.push(Op::Dehaze {
            ambient: [0.86,0.86,0.86], omega: (sec_f32(s,"depth").max(1.0)/100.0).clamp(0.5,1.0),
            luminance: sec_bool(s,"luminance"),
        });
    }
    if sec_enabled(arp.section("TextureBoost")) {
        display!();
        let s = arp.section("TextureBoost").unwrap();
        ops.push(Op::TextureBoost {
            strength: sec_f32(s,"strength"), detail: sec_f32(s,"detailthreshold"),
            iterations: sec_i32(s,"iterations"),
        });
    }
    // 编辑链全程 GPU，无任何 CPU 回退：未知段一律忽略（界面不暴露的段不会启用）。
    if in_linear { ops.push(Op::ToDisplay); }
    ops
}

pub fn read_section(path: &str, name: &str) -> Option<Section> {
    let arp = Arp::load(path)?;
    arp.section(name).cloned()
}

/// `Enabled` 门控：只认 `true` / `1`（大小写不敏感）。
pub fn sec_enabled(sec: Option<&Section>) -> bool {
    sec.and_then(|s| s.get("enabled"))
        .map(|v| v.eq_ignore_ascii_case("true") || v == "1")
        .unwrap_or(false)
}

fn sec_str<'a>(sec: &'a Section, key: &str) -> &'a str {
    sec.get(&key.to_ascii_lowercase())
        .map(|s| s.as_str())
        .unwrap_or("")
}
fn sec_f32(sec: &Section, key: &str) -> f32 {
    sec_str(sec, key).parse().unwrap_or(0.0)
}
fn sec_f64(sec: &Section, key: &str) -> f64 {
    sec_str(sec, key).parse().unwrap_or(0.0)
}
fn sec_i32(sec: &Section, key: &str) -> i32 {
    sec_str(sec, key).parse().unwrap_or(0)
}
fn sec_bool(sec: &Section, key: &str) -> bool {
    let v = sec_str(sec, key);
    v.eq_ignore_ascii_case("true") || v == "1"
}

fn parse_vec<T: FromStr>(s: &str) -> Vec<T> {
    s.split(';')
        .filter_map(|t| t.trim().parse::<T>().ok())
        .collect()
}

/// 把 ART 曲线序列化串解析成 C++ `DiagonalCurve`/`FlatCurve` 能直接吃的 `f64` 数组。
/// 支持纯数字（`1;0;0.5;...;`）与 `DCT_*` / `FCT_*` 文本 token。
/// 任何无法解析的 token → 整条曲线退化为 `[0.0]`（C++ 视为恒等/空曲线），
/// 保证不会因为脏数据让模块在 enabled 时产生非预期变换。
fn sec_curve(sec: &Section, key: &str) -> Vec<f64> {
    let s = sec_str(sec, key);
    let mut out = Vec::new();
    for tok in s.split(';') {
        let t = tok.trim();
        if t.is_empty() {
            continue;
        }
        let v = match t {
            "DCT_Empty" | "FCT_Empty" => -1.0,
            "DCT_Linear" | "FCT_Linear" => 0.0,
            "DCT_Spline" | "FCT_MinMaxCPoints" => 1.0,
            "DCT_Parametric" => 2.0,
            "DCT_NURBS" => 3.0,
            "DCT_CatmullRom" => 4.0,
            _ => match t.parse::<f64>() {
                Ok(v) => v,
                Err(_) => return vec![0.0],
            },
        };
        out.push(v);
    }
    if out.is_empty() {
        out.push(0.0);
    }
    out
}

// ===========================================================================
// 4. 像素平面辅助：交错 f32(0..1) <-> float**(0..65535)
// ===========================================================================

fn row_ptrs(buf: &mut [f32], w: usize, h: usize) -> Vec<*mut f32> {
    (0..h).map(|y| buf.as_mut_ptr().wrapping_add(y * w)).collect()
}

/// 交错 RGB → 3 个 float** 平面，调用 `f`，再写回。与 art.rs `with_stage_planes` 同思路。
unsafe fn with_rgb_planes<F>(ws: &mut [f32], w: usize, h: usize, f: F)
where
    F: FnOnce(*mut *mut f32, *mut *mut f32, *mut *mut f32),
{
    let n = w.saturating_mul(h);
    if w == 0 || h == 0 || ws.len() < n * 3 {
        return;
    }
    let mut pr = vec![0f32; n];
    let mut pg = vec![0f32; n];
    let mut pb = vec![0f32; n];
    for i in 0..n {
        pr[i] = (ws[i * 3] * 65535.0).clamp(0.0, 65535.0);
        pg[i] = (ws[i * 3 + 1] * 65535.0).clamp(0.0, 65535.0);
        pb[i] = (ws[i * 3 + 2] * 65535.0).clamp(0.0, 65535.0);
    }
    let mut rr = row_ptrs(&mut pr, w, h);
    let mut gg = row_ptrs(&mut pg, w, h);
    let mut bb = row_ptrs(&mut pb, w, h);
    f(rr.as_mut_ptr(), gg.as_mut_ptr(), bb.as_mut_ptr());
    for i in 0..n {
        ws[i * 3] = (pr[i] / 65535.0).max(0.0);
        ws[i * 3 + 1] = (pg[i] / 65535.0).max(0.0);
        ws[i * 3 + 2] = (pb[i] / 65535.0).max(0.0);
    }
}

/// RGB → LAB → `f(L,a,bb)` → LAB → RGB。LAB 域模块（impulseDenoise/defringe/
/// labAdjustments/localContrast）用 C++ 自带的 `artalgo_rgb_to_lab` /
/// `artalgo_lab_to_rgb` 保证域编解码一致。
unsafe fn with_lab_planes<F>(ws: &mut [f32], w: usize, h: usize, f: F)
where
    F: FnOnce(*mut *mut f32, *mut *mut f32, *mut *mut f32),
{
    let n = w.saturating_mul(h);
    unsafe {
        with_rgb_planes(ws, w, h, |r, g, b| {
            if n == 0 {
                return;
            }
            let mut pl = vec![0f32; n];
            let mut pa = vec![0f32; n];
            let mut pbb = vec![0f32; n];
            let mut lr = row_ptrs(&mut pl, w, h);
            let mut la = row_ptrs(&mut pa, w, h);
            let mut lb = row_ptrs(&mut pbb, w, h);
            artalgo_rgb_to_lab(
                r as *const *const f32, g as *const *const f32, b as *const *const f32,
                lr.as_mut_ptr(), la.as_mut_ptr(), lb.as_mut_ptr(),
                w as i32, h as i32, WS9.as_ptr(),
            );
            f(lr.as_mut_ptr(), la.as_mut_ptr(), lb.as_mut_ptr());
            artalgo_lab_to_rgb(
                lr.as_ptr() as *const *const f32,
                la.as_ptr() as *const *const f32,
                lb.as_ptr() as *const *const f32,
                r, g, b, w as i32, h as i32, IWS9.as_ptr(),
            );
        });
    }
}

/// RGB → YUV → `f(v,Y,u)` → YUV → RGB。ColorCorrection 的 C++ 入口要求
/// r=v, g=Y, b=u（与 ART `setMode(YUV)` 一致）。
unsafe fn with_yuv_planes<F>(ws: &mut [f32], w: usize, h: usize, f: F)
where
    F: FnOnce(*mut *mut f32, *mut *mut f32, *mut *mut f32),
{
    let n = w.saturating_mul(h);
    unsafe {
        with_rgb_planes(ws, w, h, |r, g, b| {
            if n == 0 {
                return;
            }
            let mut py = vec![0f32; n];
            let mut pu = vec![0f32; n];
            let mut pv = vec![0f32; n];
            let mut yr = row_ptrs(&mut py, w, h);
            let mut ur = row_ptrs(&mut pu, w, h);
            let mut vr = row_ptrs(&mut pv, w, h);
            artalgo_rgb_to_yuv(
                r as *const *const f32, g as *const *const f32, b as *const *const f32,
                yr.as_mut_ptr(), ur.as_mut_ptr(), vr.as_mut_ptr(),
                w as i32, h as i32, WS9.as_ptr(),
            );
            f(vr.as_mut_ptr(), yr.as_mut_ptr(), ur.as_mut_ptr());
            artalgo_yuv_to_rgb(
                yr.as_ptr() as *const *const f32,
                ur.as_ptr() as *const *const f32,
                vr.as_ptr() as *const *const f32,
                r, g, b, w as i32, h as i32, WS9.as_ptr(),
            );
        });
    }
}

// ===========================================================================
// 5. 各模块：每个都先过 Enabled 门控，再跑 C++ 算子
// ===========================================================================

/// STAGE_0 / `[Dehaze]`。depth 参与透射下限 t0 计算（ipdehaze.cc:476），
/// ART 默认 25——saveToKeyfile 只在偏离默认时才写键，所以缺键按 25 补。
pub fn dehaze(arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    let Some(sec) = arp.section("Dehaze") else { return };
    if !sec_enabled(Some(sec)) {
        return;
    }
    let strength = sec_curve(sec, "strength");
    let blackpoint = sec_i32(sec, "blackpoint");
    let luminance = sec_bool(sec, "luminance") as i32;
    let depth = sec_str(sec, "depth").parse::<f32>().unwrap_or(25.0);
    unsafe {
        with_rgb_planes(ws, w, h, |r, g, b| {
            artalgo_dehaze(
                r, g, b, w as i32, h as i32, WS9.as_ptr(), 1.0, blackpoint,
                strength.as_ptr(), strength.len() as i32, depth, luminance, 0,
            );
        });
    }
}

/// 交错 RGB(0..1) 的 box 降采样（2×2 均值）。
pub fn rgb_downsample_half(src: &[f32], w: usize, h: usize) -> (Vec<f32>, usize, usize) {
    let (nw, nh) = (w.div_ceil(2), h.div_ceil(2));
    let mut out = vec![0f32; nw * nh * 3];
    for y in 0..nh {
        let y0 = y * 2;
        let y1 = (y0 + 1).min(h - 1);
        for x in 0..nw {
            let x0 = x * 2;
            let x1 = (x0 + 1).min(w - 1);
            let k = (y * nw + x) * 3;
            for c in 0..3 {
                let a = src[(y0 * w + x0) * 3 + c];
                let b = src[(y0 * w + x1) * 3 + c];
                let c2 = src[(y1 * w + x0) * 3 + c];
                let d = src[(y1 * w + x1) * 3 + c];
                out[k + c] = (a + b + c2 + d) * 0.25;
            }
        }
    }
    (out, nw, nh)
}

/// 把交错 RGB 从 (sw,sh) 双线性升采样回 (dw,dh)，就地累加/覆盖 dest。
pub fn rgb_upsample_bilinear(src: &[f32], sw: usize, sh: usize, dest: &mut [f32], dw: usize, dh: usize) {
    for y in 0..dh {
        let fy = (y as f64 + 0.5) * sh as f64 / dh as f64 - 0.5;
        let y0 = fy.floor() as isize;
        let wy = (fy - y0 as f64) as f32;
        let y0c = y0.clamp(0, sh as isize - 1) as usize;
        let y1c = (y0 + 1).clamp(0, sh as isize - 1) as usize;
        for x in 0..dw {
            let fx = (x as f64 + 0.5) * sw as f64 / dw as f64 - 0.5;
            let x0 = fx.floor() as isize;
            let wx = (fx - x0 as f64) as f32;
            let x0c = x0.clamp(0, sw as isize - 1) as usize;
            let x1c = (x0 + 1).clamp(0, sw as isize - 1) as usize;
            let k = (y * dw + x) * 3;
            for c in 0..3 {
                let a = src[(y0c * sw + x0c) * 3 + c] * (1.0 - wx) + src[(y0c * sw + x1c) * 3 + c] * wx;
                let b = src[(y1c * sw + x0c) * 3 + c] * (1.0 - wx) + src[(y1c * sw + x1c) * 3 + c] * wx;
                dest[k + c] = a * (1.0 - wy) + b * wy;
            }
        }
    }
}

/// STAGE_0 / `[DynamicRangeCompression]`。
pub fn drc(arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    let Some(sec) = arp.section("DynamicRangeCompression") else { return };
    if !sec_enabled(Some(sec)) {
        return;
    }
    let threshold = sec_f32(sec, "threshold");
    let amount = sec_f32(sec, "amount");
    let satcontrol = sec_bool(sec, "saturationcontrol") as i32;
    // DRC 是全尺寸中值滤波 + PDE 求解，开销极大。右栏一拖曝光就把本段也
    // Enabled=true 带进来跑，而用户根本没动 DRC——amount=0 时它对图像是恒等，
    // 直接跳过，避免主线程同步提交时冻结 UI。
    if amount.abs() < 1e-6 {
        return;
    }
    // DRC 求的是全局照明场（低频），降采样对观感几乎无损。bridge 的 DCT-I 是
    // 朴素 O(n³) 实现（每行/每列 dct1 重算 cos 表），实测 1280 长边要 78 秒、
    // 750 长边要 17 秒——远超可交互范围，拖滑杆必然卡死。把工作空间降到长边
    // ≤320（实测约 1 秒）再双线性升采样回去；照明场是低频，320 足够保形。
    const CAP: usize = 320;
    let longest = w.max(h);
    if longest > CAP && w >= 4 && h >= 4 {
        let mut cur = ws.to_vec();
        let (mut cw, mut ch) = (w, h);
        while cw.max(ch) > CAP && cw >= 8 && ch >= 8 {
            let (small, nw, nh) = rgb_downsample_half(&cur, cw, ch);
            cur = small;
            cw = nw;
            ch = nh;
        }
        unsafe {
            with_rgb_planes(&mut cur, cw, ch, |r, g, b| {
                artalgo_drc(r, g, b, cw as i32, ch as i32, WS9.as_ptr(), threshold, amount, satcontrol);
            });
        }
        rgb_upsample_bilinear(&cur, cw, ch, ws, w, h);
    } else {
        unsafe {
            with_rgb_planes(ws, w, h, |r, g, b| {
                artalgo_drc(r, g, b, w as i32, h as i32, WS9.as_ptr(), threshold, amount, satcontrol);
            });
        }
    }
}

/// STAGE_1 / `[Channel Mixer]`。Red/Green/Blue 是已 ×1000 的矩阵行，转成 m9 时 /1000。
/// 若 HueTweak/SatTweak 非零，走 bridge 的 `..._matrix_from_tweaks` 生成 m9。
pub fn channel_mixer(arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    let Some(sec) = arp.section("Channel Mixer") else { return };
    if !sec_enabled(Some(sec)) {
        return;
    }
    let red = parse_vec::<f64>(sec_str(sec, "red"));
    let green = parse_vec::<f64>(sec_str(sec, "green"));
    let blue = parse_vec::<f64>(sec_str(sec, "blue"));
    let mut m9 = [0f32; 9];
    for (i, row) in [&red, &green, &blue].into_iter().enumerate() {
        for j in 0..3 {
            m9[i * 3 + j] = (row.get(j).copied().unwrap_or(0.0) / 1000.0) as f32;
        }
    }
    // mode=1（HSL 微调）时由 huetweak/sattweak 生成矩阵；mode=0（RGB 矩阵）
    // 时只用 red/green/blue 三行。此前 mode 被忽略、tweak 非零就无条件覆盖矩阵，
    // 导致「模式」下拉是个死控件，切了也没反应。
    let mode = sec_i32(sec, "mode");
    if mode == 1 {
        let hue = parse_vec::<i32>(sec_str(sec, "huetweak"));
        let sat = parse_vec::<i32>(sec_str(sec, "sattweak"));
        let h = [hue.first().copied().unwrap_or(0), hue.get(1).copied().unwrap_or(0), hue.get(2).copied().unwrap_or(0)];
        let s = [sat.first().copied().unwrap_or(0), sat.get(1).copied().unwrap_or(0), sat.get(2).copied().unwrap_or(0)];
        if h.iter().any(|v| *v != 0) || s.iter().any(|v| *v != 0) {
            unsafe {
                artalgo_channel_mixer_matrix_from_tweaks(h.as_ptr(), s.as_ptr(), WS9.as_ptr(), m9.as_mut_ptr());
            }
        }
    }
    unsafe {
        with_rgb_planes(ws, w, h, |r, g, b| {
            artalgo_channel_mixer(r, g, b, w as i32, h as i32, 1, m9.as_ptr());
        });
    }
}

/// STAGE_0 前 / `[WhiteBalance]`。
/// 白平衡 = 解码后线性缓冲上的一层通道增益（他 2026-11-21：简单算法直接编）。
/// Kelvin→RGB 用 Tanner Helland 的常用近似（公有领域），默认 6504K / 色调 0
/// = 恒等（增益按默认点归一，不叠加解码时已做的拍摄白平衡）。色调 >0 向品红
/// （压绿）、<0 向绿。
pub fn white_balance(arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    let Some(sec) = arp.section("WhiteBalance") else { return };
    if !sec_enabled(Some(sec)) {
        return;
    }
    let temp = sec_f32(sec, "temperature").clamp(2000.0, 50000.0) as f64;
    let tint = sec_f32(sec, "tint").clamp(-100.0, 100.0) as f64;
    const DEF_TEMP: f64 = 6504.0;
    let g = kelvin_gains(temp);
    let g0 = kelvin_gains(DEF_TEMP);
    // 色调折进绿通道：+100 → 绿 ×0.5（品红），−100 → 绿 ×1.5（偏绿）。
    let gm = 1.0 - tint / 100.0 * 0.5;
    // 各自按最大分量归一（亮度大致守恒），再按默认点逐分量相除 → 默认=恒等。
    let m = g[0].max(g[1] * gm).max(g[2]);
    let m0 = g0[0].max(g0[1]).max(g0[2]);
    let (rr, gg, bb) = (
        g[0] / m / (g0[0] / m0),
        g[1] * gm / m / (g0[1] / m0),
        g[2] / m / (g0[2] / m0),
    );
    if (rr - 1.0).abs() < 1e-6 && (gg - 1.0).abs() < 1e-6 && (bb - 1.0).abs() < 1e-6 {
        return;
    }
    let n = w.saturating_mul(h);
    if w == 0 || h == 0 || ws.len() < n * 3 {
        return;
    }
    // 每个像素 RGB 各乘一个增益，走 GPU（无 CPU 兜底）。
    crate::gpu_edit::white_balance(ws, rr as f32, gg as f32, bb as f32);
}

/// Tanner Helland 的 Kelvin→sRGB 近似（公有领域，2012）：返回 0..1 的 RGB。
fn kelvin_gains(temp: f64) -> [f64; 3] {
    let t = (temp / 100.0).clamp(10.0, 400.0);
    let r = if t <= 66.0 {
        255.0
    } else {
        329.698727446 * (t - 60.0).powf(-0.1332047592)
    };
    let g = if t <= 66.0 {
        99.4708025861 * t.ln() - 161.1195681661
    } else {
        288.1221695283 * (t - 60.0).powf(-0.0755148492)
    };
    let b = if t >= 66.0 {
        255.0
    } else if t <= 19.0 {
        0.0
    } else {
        138.5177312231 * (t - 10.0).ln() - 305.0447927307
    };
    [r.clamp(0.0, 255.0) / 255.0, g.clamp(0.0, 255.0) / 255.0, b.clamp(0.0, 255.0) / 255.0]
}

/// STAGE_1 / `[Exposure]`。
/// ⚠ art.rs::render() 已单独调用过 exposure；调用方若把本函数接进 stage1，需删掉
/// art.rs 里那段旧调用，否则会重复曝光。
pub fn exposure(arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    let Some(sec) = arp.section("Exposure") else { return };
    if !sec_enabled(Some(sec)) {
        return;
    }
    // 高光重建（ART gui/exposure.cc:45-57 的 hrmode/hrblur；引擎在 ART 里属 RAW
    // 解码段 rawimagesource，我们按 hilite_recon.cc 的纯算法在线性缓冲上落地）。
    // hrmode：0=关 1=融合 2=色彩传播 3=平衡；hrblur 只给色彩传播用（0..3）。
    // 注意要放在 comp/black 早退**之前**：只开高光重建不动曝光也是合法组合。
    let hrmode = sec_i32(sec, "hrmode");
    if hrmode != 0 {
        let hrblur = sec_i32(sec, "hrblur").clamp(0, 3);
        crate::hlrec::apply(ws, w, h, hrmode, hrblur);
    }
    let comp = sec_f32(sec, "compensation");
    let black = sec_f32(sec, "black");
    if comp.abs() < 1e-6 && black.abs() < 1e-6 {
        return;
    }
    // 曝光走 GPU（v=max(v*2^comp - black*2000/65535,0)，在 0..1 交错缓冲上逐元素算）。
    // gpu_edit::exposure 已处理 0..1↔0..65535 的折算，结果与 CPU exposure_core 一致。
    // 无 CPU 兜底，失败 panic。
    crate::gpu_edit::exposure(ws, comp, black);
}

/// STAGE_1 / `[HSL Equalizer]`。曲线数字原样交给 C++ DiagonalCurve。
pub fn hsl_equalizer(arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    let Some(sec) = arp.section("HSL Equalizer") else { return };
    if !sec_enabled(Some(sec)) {
        return;
    }
    let hc = sec_curve(sec, "hcurve");
    let sc = sec_curve(sec, "scurve");
    let lc = sec_curve(sec, "lcurve");
    let smoothing = sec_f32(sec, "smoothing");
    unsafe {
        with_rgb_planes(ws, w, h, |r, g, b| {
            artalgo_hsl_equalizer(
                r, g, b, w as i32, h as i32, 1,
                hc.as_ptr(), hc.len() as i32,
                sc.as_ptr(), sc.len() as i32,
                lc.as_ptr(), lc.len() as i32,
                smoothing, SCALE, WS9.as_ptr(),
            );
        });
    }
}

/// sRGB 显示值(0..1) → 线性(0..1)。与 theme::lum 的解码曲线同口径。
pub fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}
/// 线性(0..1) → sRGB 显示值(0..1)。
pub fn linear_to_srgb(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

/// 把一段交错 RGB 工作空间(0..1，显示域)转到线性域，跑 `f`，再编码回显示域。
/// 右栏底图是 8-bit sRGB（gamma 编码），而绝大多数 ART 算子按**线性工作空间**
/// 标定（见 tone_equalizer_display 的注释）。这个函数是那条口径的统一出口：
/// 凡“场景线性”算子都用它包一层，显示域算子（RGB Curves / SoftLight 内部自带
/// gamma 表）不能用，否则会二次 gamma。
pub fn with_linear_workspace<F>(ws: &mut [f32], f: F)
where
    F: FnOnce(&mut [f32]),
{
    to_linear(ws);
    f(ws);
    to_display(ws);
}

/// 显示域 → 线性域，就地（交错 RGB 0..1）。
pub fn to_linear(ws: &mut [f32]) {
    let n = ws.len() / 3 * 3;
    for i in (0..n).step_by(3) {
        ws[i] = srgb_to_linear(ws[i]);
        ws[i + 1] = srgb_to_linear(ws[i + 1]);
        ws[i + 2] = srgb_to_linear(ws[i + 2]);
    }
}

/// 线性域 → 显示域，就地（交错 RGB 0..1）。
pub fn to_display(ws: &mut [f32]) {
    let n = ws.len() / 3 * 3;
    for i in (0..n).step_by(3) {
        ws[i] = linear_to_srgb(ws[i]);
        ws[i + 1] = linear_to_srgb(ws[i + 1]);
        ws[i + 2] = linear_to_srgb(ws[i + 2]);
    }
}

/// 右栏专用：8-bit sRGB 显示图经过 tone equalizer。
/// ART 这条算子的 band 中心表（-16..+6 EV）是按**线性**工作空间标定的；
/// 右栏底图是 gamma 编码的 8-bit 显示图，直接喂进去 luma 全挤在 -8..0，
/// band0/band1（黑场/阴影，-16..-6 EV）命不中任何像素 → 滑杆"完全没变化"。
/// 这里先反 gamma 到线性喂算子、算完再编码回显示域，口径与主链一致。
pub fn tone_equalizer_display(arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    let n = w.saturating_mul(h).min(ws.len() / 3);
    if n == 0 {
        return;
    }
    for i in 0..n {
        ws[i * 3] = srgb_to_linear(ws[i * 3]);
        ws[i * 3 + 1] = srgb_to_linear(ws[i * 3 + 1]);
        ws[i * 3 + 2] = srgb_to_linear(ws[i * 3 + 2]);
    }
    tone_equalizer(arp, ws, w, h);
    for i in 0..n {
        ws[i * 3] = linear_to_srgb(ws[i * 3]);
        ws[i * 3 + 1] = linear_to_srgb(ws[i * 3 + 1]);
        ws[i * 3 + 2] = linear_to_srgb(ws[i * 3 + 2]);
    }
}

/// STAGE_1 / `[ToneEqualizer]`。Band0..Band4、Regularization、Pivot。
pub fn tone_equalizer(arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    let Some(sec) = arp.section("ToneEqualizer") else { return };
    if !sec_enabled(Some(sec)) {
        return;
    }
    let bands = [
        sec_i32(sec, "band0"), sec_i32(sec, "band1"), sec_i32(sec, "band2"),
        sec_i32(sec, "band3"), sec_i32(sec, "band4"),
    ];
    let regularization = sec_i32(sec, "regularization");
    let pivot = sec_f32(sec, "pivot");
    // 五条带全 0 时对图像是恒等（pivot/正则化单独不改变亮度分布）。右栏拖别的
    // 段也会把本段 Enabled=true 带进来，无谓地跑一遍全尺寸平衡器 → 跳过。
    if bands.iter().all(|b| *b == 0) {
        return;
    }
    unsafe {
        with_rgb_planes(ws, w, h, |r, g, b| {
            let _ = artalgo_tone_equalizer(
                r, g, b, w as i32, h as i32, 1, bands.as_ptr(), regularization,
                pivot, SCALE, WS9.as_ptr(), 0,
            );
        });
    }
}

/// 测试用 CPU oracle：直接调 C++ artalgo_tone_equalizer。
#[cfg(test)]
pub fn tone_equalizer_cpu_ref(ws: &mut [f32], w: usize, h: usize, bands: &[i32; 5], regularization: i32, pivot: f32) {
    unsafe {
        with_rgb_planes(ws, w, h, |r, g, b| {
            let _ = artalgo_tone_equalizer(
                r, g, b, w as i32, h as i32, 1, bands.as_ptr(), regularization,
                pivot, SCALE, WS9.as_ptr(), 0,
            );
        });
    }
}

/// STAGE_2 / `[Impulse Denoising]`（LAB 域）。
pub fn impulse_denoise(arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    let Some(sec) = arp.section("Impulse Denoising") else { return };
    if !sec_enabled(Some(sec)) {
        return;
    }
    let thresh = sec_f32(sec, "threshold");
    unsafe {
        with_lab_planes(ws, w, h, |l, a, bb| {
            artalgo_impulse_denoise(l, a, bb, w as i32, h as i32, 1, thresh, SCALE);
        });
    }
}

/// STAGE_2 / `[Defringing]`（LAB 域）；HueCurve 是 FlatCurve 序列化，原样传给 C++。
pub fn defringe(arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    let Some(sec) = arp.section("Defringing") else { return };
    if !sec_enabled(Some(sec)) {
        return;
    }
    let radius = sec_f32(sec, "radius");
    let thresh = sec_i32(sec, "threshold");
    let hue = sec_curve(sec, "huecurve");
    unsafe {
        with_lab_planes(ws, w, h, |l, a, bb| {
            artalgo_defringe(
                l, a, bb, w as i32, h as i32, 1, radius, thresh, SCALE,
                hue.as_ptr(), hue.len() as i32,
            );
        });
    }
}

/// STAGE_2 / `[ColorCorrection]`。只取 region 1；LUT 模式（Mode=LUT）因无 CLUT 引擎跳过。
/// 掩码传 nullptr = 全图。
pub fn color_correction(arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    let Some(sec) = arp.section("ColorCorrection") else { return };
    if !sec_enabled(Some(sec)) {
        return;
    }
    let mode_s = sec_str(sec, "mode_1").to_ascii_lowercase();
    let mode = if mode_s.contains("lut") {
        5
    } else if mode_s.contains("jzazbz") {
        4
    } else if mode_s.contains("hsl") {
        3
    } else if mode_s.contains("luminance") {
        2
    } else if mode_s.contains("rgb") {
        1
    } else {
        0
    };
    if mode == 5 {
        return; // 无 CLUT 解释器，LUT 模式跳过（报告中说明）
    }
    let abscale = sec_f32(sec, "abscale_1").max(1e-6);
    let reg = ArtCCRegion {
        mode,
        enabled: 1,
        hsl: (mode == 3) as i32,
        jzazbz: (mode == 4) as i32,
        rgbmode: if mode == 1 { 1 } else if mode == 2 { 2 } else { 0 },
        a: sec_f32(sec, "a_1"),
        b: sec_f32(sec, "b_1"),
        abca: 1.0 / abscale,
        abcb: 1.0 / abscale,
        slope: [
            sec_f32(sec, "sloper_1"), sec_f32(sec, "slopeg_1"), sec_f32(sec, "slopeb_1"),
        ],
        offset: [
            sec_f32(sec, "offsetr_1"), sec_f32(sec, "offsetg_1"), sec_f32(sec, "offsetb_1"),
        ],
        // ART 预处理里 CDL 的 power 行取逆（ipcolorcorrection.cc:370
        // `rpower = 1/r.power`——GUI 的 Gamma>1 应提亮）。此前裸传导致
        // 「中间调伽马」方向反了。
        power: [
            1.0 / sec_f32(sec, "powerr_1").max(0.01),
            1.0 / sec_f32(sec, "powerg_1").max(0.01),
            1.0 / sec_f32(sec, "powerb_1").max(0.01),
        ],
        pivot: [
            sec_f32(sec, "pivotr_1"), sec_f32(sec, "pivotg_1"), sec_f32(sec, "pivotb_1"),
        ],
        compression: [
            [sec_f32(sec, "compressionr_1"), 0.0],
            [sec_f32(sec, "compressiong_1"), 0.0],
            [sec_f32(sec, "compressionb_1"), 0.0],
        ],
        saturation: 1.0 + sec_f32(sec, "insaturation_1") / 100.0,
        outsaturation: 1.0 + sec_f32(sec, "outsaturation_1") / 100.0,
        // ART procparams 里 hueshift 单位是度（GUI Adjuster -180..180），
        // ipcolorcorrection.cc 传入前 ×RT_PI_F_180 转弧度；C++ 的 cc_cdl 直接
        // 把 reg.hueshift 加到 atan2 得到的弧度上，所以这里必须转，否则 180
        // 当弧度用会乱转。
        hueshift: sec_f32(sec, "hueshift_1") * std::f32::consts::PI / 180.0,
        hslgamma: {
            let g = sec_f32(sec, "hslgamma_1");
            if g.abs() < 1e-6 { 1.0 } else { g }
        },
        hue: sec_v3(sec, "hue_1"),
        sat: sec_v3(sec, "sat_1"),
        factor: sec_v3(sec, "factor_1"),
        lut_ctx: std::ptr::null_mut(),
        lut_apply: None,
    };
    unsafe {
        with_yuv_planes(ws, w, h, |v, y, u| {
            artalgo_color_correction(
                v, y, u, w as i32, h as i32, WS9.as_ptr(), IWS9.as_ptr(),
                1, &reg, std::ptr::null_mut(), std::ptr::null_mut(),
            );
        });
    }
}

/// STAGE_3 / `[TextureBoost]`：纯 Rust 引导滤波路径（iptextureboost.cc 标量分支）。
/// 作用于工作空间亮度 L 平面（0..1），走 with_lab_planes 保证域编解码一致。
pub fn texture_boost(arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    let Some(sec) = arp.section("TextureBoost") else { return };
    if !sec_enabled(Some(sec)) { return; }
    let strength = sec_f32(sec, "strength");
    let detail = sec_f32(sec, "detailthreshold");
    let iterations = sec_i32(sec, "iterations");
    if strength.abs() < 1e-6 || detail <= 0.0 { return; }
    unsafe {
        with_lab_planes(ws, w, h, |l, _a, _b| {
            // with_lab_planes 交进来的 L 是行指针数组，0..65535 量程。
            if w == 0 || h == 0 { return; }
            let mut flat = vec![0f32; w * h];
            for y in 0..h {
                let row = *l.add(y);
                for x in 0..w {
                    flat[y * w + x] = (*row.add(x) / 65535.0).clamp(0.0, 1.0);
                }
            }
            crate::texture_boost::texture_boost(&mut flat, w, h, strength, detail, iterations);
            for y in 0..h {
                let row = *l.add(y);
                for x in 0..w {
                    *row.add(x) = (flat[y * w + x] * 65535.0).clamp(0.0, 65535.0);
                }
            }
        });
    }
}

/// RLD 分支：C++ 吃 0..65535 交错 RGB。ws 本身是交错 0..1，
/// 这里就地 ×65535 → 调用 → ÷65535，不开第三块。
fn sharpen_apply_rld(ws: &mut [f32], w: usize, h: usize,
                     radius: f32, amount: f32, contrast: f32,
                     corner_boost: f32, corner_lat: f32) {
    // GPU RLD 仅支持 radius∈(0.001,0.6) 且 corner_boost≈0、图≥8px；
    // UI 的半径滑杆到 2.5、角落补偿可到 1，超出这些能力就走 GPU USM
    // （与 GPU 快路 Op::Sharpen 同款），全程 GPU、无 panic、无 CPU 兜底。
    if !((0.001..0.6).contains(&radius) && corner_boost <= 0.01 && w >= 8 && h >= 8) {
        if let Ok(out) = crate::gpu_pipe::usm_sharpen_gpu(
            ws, w, h, radius.max(0.5), (amount / 100.0 * 3.0).clamp(0.0, 3.0)) {
            ws.copy_from_slice(&out);
        }
        return;
    }
    for v in ws.iter_mut() {
        *v *= 65535.0;
    }
    // 只走 GPU，无 CPU 兜底（锐化已移出实时链路，留给后期编辑阶段）。
    crate::art::sharpen_gpu(ws, w, h, radius, amount, contrast, corner_boost, corner_lat);
    for v in ws.iter_mut() {
        *v /= 65535.0;
    }
}

/// USM 分支：作用在工作空间亮度 L 平面（with_lab_planes 的 L 是第 0 个），
/// 带 ART 的对比度 blend、仅边缘（双边滤波掩膜）与光晕控制分支。
fn sharpen_apply_usm(ws: &mut [f32], w: usize, h: usize,
                     radius: f32, amount: f32, contrast: f32, threshold: f32,
                     edges_radius: f32, edges_tolerance: f32,
                     edgesonly: bool, halocontrol: bool, halocontrol_amount: f32) {
    unsafe {
        with_lab_planes(ws, w, h, |l, _a, _b| {
            artalgo_usm(l as *const *const f32, w as i32, h as i32,
                        radius, amount, contrast, threshold,
                        edges_radius, edges_tolerance,
                        edgesonly as i32, halocontrol as i32, halocontrol_amount);
        });
    }
}

/// `[Sharpening]`。RLD 是 20 轮 Richardson-Lucy 反卷积（每轮两趟全图高斯 +
/// 一次全图判定），USM 也是全图递归高斯；全尺寸原图（6000×4000）单线程能吃
/// 几十秒，预览线追不上就表现为卡死。与 DRC 同口径：box 降到长边≤1280 算，
/// 半径按缩放比折算，再双线性升回。amount/contrast/threshold 是相对量不缩放。
/// 键名按 procparams 分方法：USM 用 radius/amount，RLD 用 deconvradius/deconvamount。
pub fn sharpen(arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    let Some(sec) = arp.section("Sharpening") else { return };
    if !sec_enabled(Some(sec)) {
        return;
    }
    let method = sec_str(sec, "method").to_ascii_lowercase();
    let usm = method.contains("usm") || method.contains("unsharp");
    let (radius, amount) = if usm {
        (sec_f32(sec, "radius"), sec_f32(sec, "amount"))
    } else {
        (sec_f32(sec, "deconvradius"), sec_f32(sec, "deconvamount"))
    };
    if radius.abs() < 1e-6 || amount.abs() < 1e-6 {
        return;
    }
    const CAP: usize = 1280;
    let contrast = sec_f32(sec, "contrast");
    if usm {
        let threshold = sec_f32(sec, "threshold");
        let edgesonly = sec_bool(sec, "edgesonly");
        let edges_radius = sec_f32(sec, "edges_radius");
        let edges_tolerance = sec_f32(sec, "edges_tolerance");
        let halocontrol = sec_bool(sec, "halocontrol");
        let halocontrol_amount = sec_f32(sec, "halocontrol_amount");
        if w.max(h) > CAP && w >= 8 && h >= 8 {
            let mut cur = ws.to_vec();
            let (mut cw, mut ch) = (w, h);
            let mut scale = 1.0f32;
            while cw.max(ch) > CAP && cw >= 8 && ch >= 8 {
                let (small, nw, nh) = rgb_downsample_half(&cur, cw, ch);
                scale *= cw as f32 / nw as f32;
                cur = small;
                cw = nw;
                ch = nh;
            }
            sharpen_apply_usm(&mut cur, cw, ch, radius / scale, amount, contrast, threshold,
                              edges_radius / scale, edges_tolerance,
                              edgesonly, halocontrol, halocontrol_amount);
            rgb_upsample_bilinear(&cur, cw, ch, ws, w, h);
        } else {
            sharpen_apply_usm(ws, w, h, radius, amount, contrast, threshold,
                              edges_radius, edges_tolerance,
                              edgesonly, halocontrol, halocontrol_amount);
        }
    } else {
        // corner boost 两项：Radius increase 是一个附加的 sigma（与半径同尺度），
        // Latitude 是 0..100 的角度参数（ART GUI 默认 25），无需按分辨率折算。
        let corner_boost = sec_f32(sec, "deconvcornerboost");
        let corner_lat = sec_f32(sec, "deconvcornerlatitude");
        if w.max(h) > CAP && w >= 8 && h >= 8 {
            let mut cur = ws.to_vec();
            let (mut cw, mut ch) = (w, h);
            let mut scale = 1.0f32;
            while cw.max(ch) > CAP && cw >= 8 && ch >= 8 {
                let (small, nw, nh) = rgb_downsample_half(&cur, cw, ch);
                scale *= cw as f32 / nw as f32;
                cur = small;
                cw = nw;
                ch = nh;
            }
            sharpen_apply_rld(&mut cur, cw, ch, radius / scale, amount, contrast,
                              corner_boost / scale, corner_lat);
            rgb_upsample_bilinear(&cur, cw, ch, ws, w, h);
        } else {
            sharpen_apply_rld(ws, w, h, radius, amount, contrast, corner_boost, corner_lat);
        }
    }
}

/// STAGE_3 / `[Grain]`。pipeline_kind=2（OUTPUT，C++ 只有 1/2 才会真正加噪）；
/// offset/full 用全幅 0,0,w,h。
pub fn film_grain(arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    let Some(sec) = arp.section("Grain") else { return };
    if !sec_enabled(Some(sec)) {
        return;
    }
    let strength = sec_i32(sec, "strength");
    let iso = sec_i32(sec, "iso");
    let color = sec_bool(sec, "color") as i32;
    unsafe {
        with_rgb_planes(ws, w, h, |r, g, b| {
            artalgo_film_grain(
                r, g, b, w as i32, h as i32, 1, strength, iso, color, SCALE, 2,
                WS9.as_ptr(), 0, 0, w as i32, h as i32,
            );
        });
    }
}

/// STAGE_3 / `[LogEncoding]`。Auto/AutoGain 走 bridge 的 `artalgo_log_auto_params`
/// 从当前 Y 平面现算 gain/whiteEv/blackEv；Y 用 0..1 域（与 C++ 一致）。
pub fn log_encoding(arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    let Some(sec) = arp.section("LogEncoding") else { return };
    if !sec_enabled(Some(sec)) {
        return;
    }
    let auto = sec_bool(sec, "auto");
    let autogain = sec_bool(sec, "autogain");
    let mut gain = sec_f32(sec, "gain");
    let mut black_ev = sec_f32(sec, "blackev");
    let mut white_ev = sec_f32(sec, "whiteev");
    let target_gray = sec_f32(sec, "targetgray");
    let satcontrol = sec_bool(sec, "saturationcontrol") as i32;
    let highlight_compression = sec_i32(sec, "highlightcompression");
    let regularization = sec_i32(sec, "regularization");
    // 右栏把本段无脑 Enabled=true 带进来。控件全在初值（gain/blackEv/whiteEv=0、
    // targetGray=18、非 auto）时是"没调"，此时 gain=0→ev2gray(0)≈0.18、blackEv=0、
    // whiteEv=0→dynamic_range=0.5，log_encode_impl 仍会做一次对数重映射，画面被压暗。
    // 所以初值组合要跳过；但 targetGray 偏离 18 是用户真调了，必须放行。
    let tg_default = (target_gray - 18.0).abs() < 1e-6;
    if !auto && !autogain
        && gain.abs() < 1e-6 && black_ev.abs() < 1e-6 && white_ev.abs() < 1e-6
        && highlight_compression == 0 && regularization == 0 && tg_default
    {
        return;
    }
    if auto {
        let n = w.saturating_mul(h);
        if ws.len() >= n * 3 && n > 0 {
            let y: Vec<f32> = (0..n)
                .map(|i| {
                    let (r, g, b) = (ws[i * 3] as f64, ws[i * 3 + 1] as f64, ws[i * 3 + 2] as f64);
                    (r * WS9[3] as f64 + g * WS9[4] as f64 + b * WS9[5] as f64) as f32
                })
                .collect();
            unsafe {
                artalgo_log_auto_params(
                    y.as_ptr(), w as i32, h as i32, autogain as i32, gain,
                    &mut gain, &mut white_ev, &mut black_ev,
                );
            }
        }
    }
    unsafe {
        with_rgb_planes(ws, w, h, |r, g, b| {
            artalgo_log_encoding(
                r, g, b, w as i32, h as i32, 1, gain, black_ev, white_ev, target_gray,
                satcontrol, highlight_compression, regularization, SCALE,
                w as i32, h as i32, WS9.as_ptr(),
            );
        });
    }
}

/// 测试用 CPU oracle：直接调逐像素 Neutral apply（与 tone_curve 同口径）。
#[cfg(test)]
pub fn tone_curve_cpu_ref(ws: &mut [f32], curve: &[f64]) {
    if let Some(n) = crate::art::Neutral::new(curve) {
        for px in ws.chunks_exact_mut(3) {
            let (r, g, b) = n.apply_px(px[0], px[1], px[2]);
            px[0] = r; px[1] = g; px[2] = b;
        }
    }
}

/// 测试用 CPU oracle：直接调 C++ artalgo_log_auto_params。
#[cfg(test)]
pub fn log_auto_params_cpu_ref(y: &[f32], w: usize, h: usize, autogain: bool, gain_in: f32) -> (f32, f32, f32) {
    let mut gain = gain_in; let mut white_ev = 0f32; let mut black_ev = 0f32;
    unsafe {
        artalgo_log_auto_params(y.as_ptr(), w as i32, h as i32, autogain as i32, gain_in,
            &mut gain, &mut white_ev, &mut black_ev);
    }
    (gain, white_ev, black_ev)
}

/// 测试用 CPU oracle：直接调 C++ artalgo_log_encoding（无需 auto）。
#[cfg(test)]
pub fn log_encoding_cpu_ref(ws: &mut [f32], w: usize, h: usize, gain: f32, black_ev: f32, white_ev: f32, target_gray: f32, satcontrol: i32, hlcompr: i32, regularization: i32) {
    unsafe {
        with_rgb_planes(ws, w, h, |r, g, b| {
            artalgo_log_encoding(r, g, b, w as i32, h as i32, 1, gain, black_ev, white_ev, target_gray,
                satcontrol, hlcompr, regularization, SCALE, w as i32, h as i32, WS9.as_ptr());
        });
    }
}

/// STAGE_3 / `[Saturation]`。
pub fn saturation_vibrance(arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    let Some(sec) = arp.section("Saturation") else { return };
    if !sec_enabled(Some(sec)) {
        return;
    }
    let saturation = sec_f32(sec, "saturation");
    let vibrance = sec_f32(sec, "vibrance");
    if saturation.abs() < 1e-6 && vibrance.abs() < 1e-6 {
        return;
    }
    // 饱和度/振动走 GPU（亮度用 Rec2020 工作空间行1，逐像素，无兜底）。
    crate::gpu_edit::saturation(ws, saturation, vibrance);
}

/// 测试用 CPU oracle：直接调 C++ artalgo_saturation_vibrance。
#[cfg(test)]
pub fn saturation_cpu_ref(ws: &mut [f32], w: usize, h: usize, saturation: f32, vibrance: f32) {
    unsafe {
        with_rgb_planes(ws, w, h, |r, g, b| {
            artalgo_saturation_vibrance(
                r, g, b, w as i32, h as i32, 1, saturation, vibrance, WS9.as_ptr(),
            );
        });
    }
}

/// STAGE_3 / `[RGB Curves]`。
pub fn rgb_curves(arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    let Some(sec) = arp.section("RGB Curves") else { return };
    if !sec_enabled(Some(sec)) {
        return;
    }
    let r = sec_curve(sec, "rcurve");
    let g = sec_curve(sec, "gcurve");
    let b = sec_curve(sec, "bcurve");
    // 每个通道烤一张 LUT（无曲线的通道用恒等表），三通道分别应用到 GPU。
    let ident = || {
        let mut t = Box::new([0.0f32; 65536]);
        for (i, v) in t.iter_mut().enumerate() { *v = i as f32; }
        t
    };
    let lr = crate::gpu_lut::rgb_curve_lut(&r).unwrap_or_else(ident);
    let lg = crate::gpu_lut::rgb_curve_lut(&g).unwrap_or_else(ident);
    let lb = crate::gpu_lut::rgb_curve_lut(&b).unwrap_or_else(ident);
    crate::gpu_edit::apply_rgb_lut(ws, &lr, &lg, &lb);
}

/// 测试用 CPU oracle：直接调 C++ artalgo_rgb_curves。
#[cfg(test)]
pub fn rgb_curves_cpu_ref(ws: &mut [f32], w: usize, h: usize, r: &[f64], g: &[f64], b: &[f64]) {
    unsafe {
        with_rgb_planes(ws, w, h, |pr, pg, pb| {
            artalgo_rgb_curves(
                pr, pg, pb, w as i32, h as i32, 1,
                r.as_ptr(), r.len() as i32,
                g.as_ptr(), g.len() as i32,
                b.as_ptr(), b.len() as i32, SCALE,
            );
        });
    }
}

/// STAGE_3 / `[ToneCurve]`：色调曲线（ART 曝光页签里的那支）。引擎 = 主链同款
/// NeutralToneCurve（JzAzBz 保色相 + 去饱和甜化，art.rs 的 `Neutral` 移植），
/// 线性工作空间 0..1 域逐像素应用——主链在 sRGB 编码前的线性 ws 上跑，这里同域。
/// 24MP 单线程太慢，走 rayon。曲线键 = `curve`（DiagonalCurve 序列化）。
pub fn tone_curve(arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    use rayon::prelude::*;
    let Some(sec) = arp.section("ToneCurve") else { return };
    if !sec_enabled(Some(sec)) {
        return;
    }
    let curve = sec_curve(sec, "curve");
    if curve.len() < 3 {
        return;
    }
    let Some(n) = crate::art::Neutral::new(&curve) else { return };
    let _ = w;
    let _ = h;
    ws.par_chunks_exact_mut(3).for_each(|px| {
        let (r, g, b) = n.apply_px(px[0], px[1], px[2]);
        px[0] = r;
        px[1] = g;
        px[2] = b;
    });
}

/// STAGE_3 / `[Luminance Curve]`（LAB 域的 labAdjustments，不是 [ToneCurve]）。
pub fn lab_adjustments(arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    let Some(sec) = arp.section("Luminance Curve") else { return };
    if !sec_enabled(Some(sec)) {
        return;
    }
    let brightness = sec_i32(sec, "brightness");
    let contrast = sec_i32(sec, "contrast");
    let chromaticity = sec_f32(sec, "chromaticity");
    let lc = sec_curve(sec, "lcurve");
    let ac = sec_curve(sec, "acurve");
    let bc = sec_curve(sec, "bcurve");
    unsafe {
        with_lab_planes(ws, w, h, |l, a, bb| {
            artalgo_lab_adjustments(
                l, a, bb, w as i32, h as i32, 1, brightness, contrast, chromaticity,
                lc.as_ptr(), lc.len() as i32,
                ac.as_ptr(), ac.len() as i32,
                bc.as_ptr(), bc.len() as i32, SCALE,
            );
        });
    }
}

/// 测试用 CPU oracle：直接调 C++ artalgo_soft_light（不经 GPU）。
/// `[PCV Vignette]`：纯几何暗角（iptransform.cc 的 calcPCVignetteParams/Factor）。
pub fn pcv_vignette(arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    let Some(sec) = arp.section("PCV Vignette") else { return };
    if !sec_enabled(Some(sec)) { return; }
    crate::creative_vig::apply_pcv(ws, w, h,
        sec_f32(sec, "strength"), sec_f32(sec, "roundness").max(0.0),
        sec_f32(sec, "feather").max(0.0),
        sec_f32(sec, "centerx"), sec_f32(sec, "centery"));
}

/// 交错 0..1 RGB 就地零拷贝视图成 `[[f32;3]]` 交给小波降噪。
fn denoise_apply(ws: &mut [f32], w: usize, h: usize, m: &[[f32; 3]; 3], p: &crate::denoise_art::Params) {
    let n = w.saturating_mul(h);
    if ws.len() < n * 3 { return; }
    let img: &mut [[f32; 3]] = unsafe {
        std::slice::from_raw_parts_mut(ws.as_mut_ptr() as *mut [f32; 3], n)
    };
    crate::denoise_art::run(img, w, h, m, p);
}

/// 降噪后的 finalSmoothing NLMeans 步（ipdenoise.cc:4338-4360）：主降噪完成、
/// 图像回到 RGB 工作空间后，取 YUV-Y 平面跑 NLMeans，再按 Y1/Y0 缩放 RGB
/// （等价 YUV 往返只改亮度：yuv2rgb 对 Y 线性，同 u/v 下 rgb 缩放即换 Y）。
/// strength/detail 即 procparams 的 NLStrength/NLDetail。
fn nlmeans_final(ws: &mut [f32], w: usize, h: usize, strength: i32, detail: i32) {
    let n = w.saturating_mul(h);
    if strength <= 0 || w == 0 || h == 0 || ws.len() < n * 3 {
        return;
    }
    let mut y0 = vec![0f32; n];
    for i in 0..n {
        y0[i] = (ws[i * 3] * WS9[3] + ws[i * 3 + 1] * WS9[4] + ws[i * 3 + 2] * WS9[5])
            * 65535.0;
    }
    let mut y = y0.clone();
    unsafe {
        let mut rr = row_ptrs(&mut y, w, h);
        artalgo_nlmeans_y(rr.as_mut_ptr(), w as i32, h as i32, strength, detail, 1.0);
    }
    for i in 0..n {
        if y[i] < 0.0 { y[i] = 0.0; }
        let f = if y0[i] > 1e-4 { (y[i] / y0[i]).clamp(0.0, 16.0) } else { 1.0 };
        ws[i * 3] *= f;
        ws[i * 3 + 1] *= f;
        ws[i * 3 + 2] *= f;
    }
}

/// `[Denoise]`：纯 Rust 小波降噪（art.rs 主链同款 `denoise_art::run`）。
/// 工作空间矩阵取 WS9（Rec2020），与主链 arp_denoise 传的 XYZ_REC2020 同值。
/// 七参全 0 / 未 Enabled 时直接返回。降噪是多级小波 + 逐系数阈值 + guided
/// 平滑的全尺寸重算子，预览线对整张原图跑会拖到几十秒，与 DRC/锐化同口径
/// 降到长边≤1280 算再升回；guided 半径按缩放比折算，强度是相对量不缩放。
/// 主路径之后按 NLStrength>0 跑 finalSmoothing 的 NLMeans 步。
pub fn denoise(arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    let Some(sec) = arp.section("Denoise") else { return };
    if !sec_enabled(Some(sec)) { return; }
    let lum = sec_f32(sec, "luminance").max(0.0);
    let chrom = sec_f32(sec, "chrominance").max(0.0);
    let rg = sec_f32(sec, "chrominanceredgreen");
    let by = sec_f32(sec, "chrominanceblueyellow");
    let aggressive = sec_bool(sec, "aggressive");
    let smoothing = sec_bool(sec, "smoothingenabled");
    let radius = sec_i32(sec, "guidedchromaradius").max(0) as usize;
    let gamma = sec_f32(sec, "gamma");
    let lab_mode = sec_str(sec, "colorspace").eq_ignore_ascii_case("lab");
    let detail = sec_f32(sec, "luminancedetail");
    let detail_thr = sec_f32(sec, "luminancedetailthreshold");
    let chroma_auto = sec_str(sec, "chrominancemethod").eq_ignore_ascii_case("automatic");
    let auto_strength = sec_f32(sec, "automaticstrength");
    let nl_strength = sec_i32(sec, "nlstrength");
    let nl_detail = sec_i32(sec, "nldetail");
    if lum <= 0.0 && chrom <= 0.0 && rg == 0.0 && by == 0.0 && nl_strength <= 0 { return; }
    // colorspace=Lab → 用 sRGB→XYZ D50 矩阵；RGB → Rec2020 工作矩阵。
    // 两条都走 denoise_art 同一套 rgb2yuv/yuv2rgb 往返，矩阵自洽。
    let mat: [[f32; 3]; 3] = if lab_mode {
        [
            [0.4360747, 0.3850649, 0.1430804],
            [0.2225045, 0.7168786, 0.0606169],
            [0.0139322, 0.0971045, 0.7141733],
        ]
    } else {
        [
            [WS9[0], WS9[1], WS9[2]],
            [WS9[3], WS9[4], WS9[5]],
            [WS9[6], WS9[7], WS9[8]],
        ]
    };
    let make_p = |guided_radius: usize| crate::denoise_art::Params {
        luminance: lum,
        chrominance: chrom,
        chrominance_rg: rg,
        chrominance_by: by,
        aggressive,
        smoothing,
        guided_radius,
        gamma: if gamma.abs() < 1e-6 { 1.7 } else { gamma },
        lab_mode,
        luminance_detail: detail,
        detail_threshold: detail_thr,
        chroma_auto,
        auto_strength,
    };
    const CAP: usize = 1280;
    if w.max(h) > CAP && w >= 8 && h >= 8 {
        // 第一次降采样直接读 ws（rgb_downsample_half 只读 src），省掉 ws.to_vec()
        // 那一次 24MP 全幅 288MB 拷贝——它是"降噪在降采样之前先整张复制"的开销。
        let (mut cur, mut cw, mut ch) = rgb_downsample_half(ws, w, h);
        let mut scale = w as f32 / cw as f32;
        while cw.max(ch) > CAP && cw >= 8 && ch >= 8 {
            let (small, nw, nh) = rgb_downsample_half(&cur, cw, ch);
            scale *= cw as f32 / nw as f32;
            cur = small;
            cw = nw;
            ch = nh;
        }
        let p = make_p((radius as f32 / scale).round().max(0.0) as usize);
        denoise_apply(&mut cur, cw, ch, &mat, &p);
        nlmeans_final(&mut cur, cw, ch, nl_strength, nl_detail);
        rgb_upsample_bilinear(&cur, cw, ch, ws, w, h);
    } else {
        let p = make_p(radius);
        denoise_apply(ws, w, h, &mat, &p);
        nlmeans_final(ws, w, h, nl_strength, nl_detail);
    }
}

// ===========================================================================
// 6. 统一入口：按 improcfun.cc:652-726 的 STAGE 顺序调用
// ===========================================================================

/// STAGE_0：dehaze → DRC。
pub fn apply_stage0(arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    dehaze(arp, ws, w, h);
    drc(arp, ws, w, h);
}

/// STAGE_1：channelMixer → exposure → hsl → toneEq。
pub fn apply_stage1(arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    channel_mixer(arp, ws, w, h);
    exposure(arp, ws, w, h);
    hsl_equalizer(arp, ws, w, h);
    tone_equalizer(arp, ws, w, h);
}

/// STAGE_2：impulseDenoise → defringe → colorCorrection。
/// （sharpening 属于本阶段但已由 art.rs 的 rld 锐化接入，不在这里重复。）
pub fn apply_stage2(arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    impulse_denoise(arp, ws, w, h);
    defringe(arp, ws, w, h);
    color_correction(arp, ws, w, h);
}

/// STAGE_3：textureBoost → filmGrain → logEncoding → saturation →
/// rgbCurves → labAdjustments。
/// （toneCurve 属于本阶段但由 art.rs 的 Neutral 曲线接入，不在这里重复。）
pub fn apply_stage3(arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    texture_boost(arp, ws, w, h);
    film_grain(arp, ws, w, h);
    log_encoding(arp, ws, w, h);
    saturation_vibrance(arp, ws, w, h);
    rgb_curves(arp, ws, w, h);
    lab_adjustments(arp, ws, w, h);
}

/// 一次性按 path 读取 `.arp` 并跑完全部 STAGE（只解析一次文件）。
pub fn apply_all(path: &str, ws: &mut [f32], w: usize, h: usize) {
    let Some(arp) = Arp::load(path) else { return };
    apply_stage0(&arp, ws, w, h);
    apply_stage1(&arp, ws, w, h);
    apply_stage2(&arp, ws, w, h);
    apply_stage3(&arp, ws, w, h);
}

/// 只跑某一阶段、由调用方自行管理 `Arp`（便于嵌进 render 的不同位置）：
/// `stage` 取 0/1/2/3。
pub fn apply_stage(stage: i32, arp: &Arp, ws: &mut [f32], w: usize, h: usize) {
    match stage {
        0 => apply_stage0(arp, ws, w, h),
        1 => apply_stage1(arp, ws, w, h),
        2 => apply_stage2(arp, ws, w, h),
        3 => apply_stage3(arp, ws, w, h),
        _ => {}
    }
}

#[cfg(test)]
mod hue_tests {
    use super::*;

    /// 色相偏移 180° 应把红色大致转到补色（青）一侧：蓝强于红。
    /// 若 bridge 不做 deg→rad，180 会被当弧度乱转，结果不会稳定落在这侧。
    #[test]
    fn 色相偏移180度转补色() {
        let arp = Arp::parse(
            "[ColorCorrection]\nEnabled=true\nmode_1=Combined\nabscale_1=1\n\
             a_1=0\nb_1=0\nsloper_1=1\nslopeg_1=1\nslopeb_1=1\n\
             offsetr_1=0\noffsetg_1=0\noffsetb_1=0\n\
             powerr_1=1\npowerg_1=1\npowerb_1=1\n\
             pivotr_1=1\npivotg_1=1\npivotb_1=1\n\
             compressionr_1=0\ncompressiong_1=0\ncompressionb_1=0\n\
             insaturation_1=0\noutsaturation_1=0\nhueshift_1=180\nhslgamma_1=1\n",
        );
        let mut ws = vec![1.0f32, 0.0, 0.0];
        color_correction(&arp, &mut ws, 1, 1);
        let r = ws[0];
        let b = ws[2];
        assert!(b > r, "180° 色相偏移后蓝应强于红，实得 r={r} b={b}");
    }
}
