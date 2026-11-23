//! ART 1.26.11 `camconst.json`（相机常量）移植。
//!
//! 数据文件 `resources/camconst.json` 是 ART 原文照抄（JSONC：含 `//` 行注释与
//! 开头一整段 `/* ... */` 块注释），本模块负责：
//!   - 启动（首次调用）时加载并去注释，用 serde_json 反序列化整份文件；
//!   - 建 `MAKE MODEL` → 条目 的大小写不敏感索引（`make_model` 数组别名逐项展开）；
//!   - 按机型 + ISO 解析出 4 通道黑/白电平、ISO 分级数组、`raw_crop`（含
//!     `frame:[w,h]` 多宽高比）、`masked_areas`、`dcraw_matrix`（9/12）、
//!     `white_max`、`aperture_scaling`、`pdaf_pattern` 等。
//!
//! 照搬 ART `camconst.cc` 的语义：
//!   - `parseLevels`：数字→4 通道同值；数组 1→全同、3→G2=G1、4→原样。
//!   - `parse_camera_constants_file`：`make_model` 可为字符串或字符串数组，
//!     重复机型条目做 merge（后者覆盖前者）。
//!   - `get_Levels`：精确 ISO 命中优先，否则取绝对差最近的 ISO（差相同取较大者），
//!     ART 在解析时为没有 0 的表补一个 “最低 ISO 的拷贝” 作为 0 默认值。
//!   - `get_rawCrop`：`frame:[w,h]` 精确匹配优先，回退 `frame:[0,0]`。
//!
//! 只新增本文件；不改动 `libraw.rs` / `rawdev.rs` / `build.rs`（由集成方接线）。
//!
//! ```ignore
//! if let Some(cc) = camconst::lookup("Canon", "EOS 5D Mark II", 100) {
//!     if let Some(b) = cc.black { /* b = [R,G1,B,G2] */ }
//!     if let Some(c) = cc.crop_for(raw_w as i32, raw_h as i32) { /* [l,t,w,h] */ }
//! }
//! ```

use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;

// ---------------------------------------------------------------------------
// 公共 API 类型
// ---------------------------------------------------------------------------

/// 某个机型在给定 ISO 下解析后的相机常量。所有字段都是 `Option`，
/// 表示该机型在 camconst.json 里没有提供该项（此时应回退 LibRaw/dcraw 的默认值）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CamConst {
    /// 4 通道黑电平 `[R, G1, B, G2]`（camconst 语义：若 >0xffff 表示绝对值，
    /// 否则是加在 dcraw 基础黑电平上的 offset；见 ART rawimage.cc:1173-1180）。
    pub black: Option<[i32; 4]>,
    /// 4 通道白电平 `[R, G1, B, G2]`。
    pub white: Option<[i32; 4]>,
    /// dcraw 色彩矩阵，固定 12 个 i32：9 个值的条目尾部补 0（与 ART `short[12]` 一致）。
    pub matrix: Option<[i32; 12]>,
    /// 原始裁切（可能含多宽高比 frame），用 `crop_for(w, h)` 取当前尺寸的那一个。
    pub raw_crop: Option<CropFrames>,
    /// 黑电平测量用的遮蔽区（爬升格式与 `raw_crop` 相同，4 元组语义为
    /// `[top, left, bottom, right]`）。
    pub masked_areas: Option<CropFrames>,
    /// `ranges.white_max`：raw 上限，aperture scaling 后用 `scaled_white` 截断。
    pub white_max: Option<i32>,
    /// `ranges.aperture_scaling`：`[(aperture, scale_factor), ...]`（按光圈升序）。
    pub aperture_scaling: Vec<(f32, f32)>,
    /// `pdaf_pattern`：传感器 PDAF 行索引。
    pub pdaf_pattern: Vec<i32>,
    /// `pdaf_offset`：PDAF 图案起始行。
    pub pdaf_offset: i32,
    /// `global_green_equilibration`：`Some(true/false)` 表示该机型显式设置了该开关。
    pub global_green_equilibration: Option<bool>,
    /// 命中的 `make_model` 键（已大写）；调试/日志用。
    pub matched_key: String,
}

/// 一组按 `frame:[w,h]` 索引的裁切。取用规则照搬 ART `get_rawCrop`：
/// 先按 `(w,h)` 精确匹配，否则回退 `[0,0]`，都没有则 `None`。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CropFrames {
    /// 宽高 → 4 个整数（raw_crop: `[left, top, width, height]`；
    /// masked_areas: `[top, left, bottom, right]`）。
    pub frames: BTreeMap<(i32, i32), [i32; 4]>,
}

impl CropFrames {
    /// 按原始尺寸选择裁切：精确 frame 优先，回退 `[0,0]`。
    pub fn get(&self, raw_width: i32, raw_height: i32) -> Option<[i32; 4]> {
        self.frames
            .get(&(raw_width, raw_height))
            .or_else(|| self.frames.get(&(0, 0)))
            .copied()
    }
    /// ART `has_rawCrop`：存在 `(w,h)` 或 `(0,0)` 即视为有裁切。
    pub fn has(&self, raw_width: i32, raw_height: i32) -> bool {
        self.frames.contains_key(&(raw_width, raw_height)) || self.frames.contains_key(&(0, 0))
    }
}

impl CamConst {
    /// `raw_crop` 的便捷取法。
    pub fn crop_for(&self, raw_width: i32, raw_height: i32) -> Option<[i32; 4]> {
        self.raw_crop.as_ref()?.get(raw_width, raw_height)
    }
    /// `masked_areas` 的便捷取法。
    pub fn mask_for(&self, raw_width: i32, raw_height: i32) -> Option<[i32; 4]> {
        self.masked_areas.as_ref()?.get(raw_width, raw_height)
    }

    /// ART `CameraConst::get_dcrawMatrix`：无矩阵或全零返回 `None`。
    pub fn matrix(&self) -> Option<&[i32; 12]> {
        match &self.matrix {
            Some(m) if m[0] != 0 => Some(m),
            _ => None,
        }
    }
    /// 取前 9 个系数的 dcraw 矩阵（大多数机型是 9 个值）。
    pub fn matrix9(&self) -> Option<[i32; 9]> {
        self.matrix().map(|m| {
            let mut o = [0i32; 9];
            o.copy_from_slice(&m[..9]);
            o
        })
    }

    /// 按光圈应用 aperture scaling 并返回白电平（照搬 ART `get_Levels` bw==1 分支）。
    /// 没有 aperture_scaling 时原样返回 `white`。
    ///
    /// 行为：
    ///   - 光圈精确命中 → 用该 scale；
    ///   - 未命中 → 先做 1/3 档光圈名归一化（如 1.414→1.4），
    ///     再取“大于当前光圈的最小表项”的 scale（即 closest above，偏保守）；
    ///   - scale > 1 才放大，并用 `white_max` 截断（>0 时）。
    pub fn scaled_white(&self, iso: i32, fnumber: f32) -> Option<[i32; 4]> {
        let mut lvl = self.white?;
        if fnumber <= 0.0 || self.aperture_scaling.is_empty() {
            return Some(lvl);
        }
        // 表中键已按升序；ART 用 std::map<float,...>。
        let table = &self.aperture_scaling;
        let mut f = fnumber;
        let mut idx = table.binary_search_by(|&(a, _)| a.partial_cmp(&f).unwrap_or(std::cmp::Ordering::Equal)).ok();
        if idx.is_none() {
            // 1/3 档归一化：fnumber 可能是 1.414 这种精确值，表里的可能是 1.4。
            const FN_TAB: [[f32; 3]; 8] = [
                [0.7, 0.8, 0.9], [1.0, 1.1, 1.2], [1.4, 1.6, 1.8], [2.0, 2.2, 2.5],
                [2.8, 3.2, 3.5], [4.0, 4.5, 5.0], [5.6, 6.3, 7.1], [8.0, 9.0, 10.0],
            ];
            'outer: for avh in 0..8 {
                for k in 0..3 {
                    let av = (avh as i32 - 1) as f32 + k as f32 / 3.0;
                    let aperture = 2.0f32.powf(av).sqrt();
                    if f > aperture * 0.97 && f < aperture / 0.97 {
                        f = FN_TAB[avh][k];
                        idx = table.binary_search_by(|&(a, _)| a.partial_cmp(&f).unwrap_or(std::cmp::Ordering::Equal)).ok();
                        break 'outer;
                    }
                }
            }
        }
        let scale = match idx {
            Some(i) => table[i].1,
            None => {
                // closest above：第一个 aperture > f 的表项；全都不大于 f 则 1.0。
                table.iter().find(|&&(a, _)| a > f).map(|&(_, s)| s).unwrap_or(1.0)
            }
        };
        if scale > 1.0 {
            for v in &mut lvl {
                *v = (*v as f32 * scale) as i32;
                if let Some(wm) = self.white_max {
                    if *v > wm {
                        *v = wm;
                    }
                }
            }
        }
        // iso 仅用于接口对齐（白电平本身在 lookup 时已按 iso 选好）。
        let _ = iso;
        Some(lvl)
    }
}

/// 全局相机常量表。首次 `lookup` 时从 `resources/camconst.json` 懒加载。
static STORE: OnceLock<CameraStore> = OnceLock::new();

/// 显式初始化：用自定义路径加载（应在首次 `lookup` 前调用）。
/// 返回 `Err` 表示文件读取/解析失败；成功但重复初始化时返回 `Ok(())`。
pub fn init_file(path: impl AsRef<Path>) -> Result<(), String> {
    let store = CameraStore::load_from_file(path.as_ref())?;
    let _ = STORE.set(store); // 已经初始化过则保留先前的表
    Ok(())
}

/// 从字符串初始化（测试/自定义 camconst 内容用）。重复初始化不会替换已存在的表。
pub fn init_str(text: &str) -> Result<(), String> {
    let store = CameraStore::from_str(text)?;
    let _ = STORE.set(store);
    Ok(())
}

/// ART camconst.json 原文，编译期编进二进制——单文件分发脱离源码目录也能用。
const BUILTIN_CAMCONST: &str = include_str!("resources/camconst.json");

fn store() -> &'static CameraStore {
    STORE.get_or_init(|| {
        // 默认用编进 exe 的 camconst.json（单文件运行必需）。
        // XSEE_CAMCONST 环境变量可指定外部 camconst.json 覆盖（自定义机型常量）。
        if let Some(path) = std::env::var_os("XSEE_CAMCONST").map(std::path::PathBuf::from) {
            match CameraStore::load_from_file(&path) {
                Ok(s) => return s,
                Err(e) => eprintln!("[camconst] 加载 {} 失败: {}（回退内置表）", path.display(), e),
            }
        }
        match CameraStore::from_str(BUILTIN_CAMCONST) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("[camconst] 解析内置表失败: {}（将返回空表）", e);
                CameraStore::default()
            }
        }
    })
}

/// 按机型 + ISO 查询相机常量；未命中返回 `None`。
///
/// make/model 大小写不敏感。为兼容 LibRaw 的 `make`/`model` 字段（ Canon 的
/// `model` 常已含 make 前缀），内部会尝试 `MAKE MODEL`、`MODEL`、
/// 去掉 model 里的 make 前缀后再拼 `MAKE ...` 等多种键。
pub fn lookup(make: &str, model: &str, iso: i32) -> Option<CamConst> {
    store().lookup(make, model, iso)
}

/// 同 `lookup`，但使用显式传入的 store（用于已解析好表的调用方）。
pub fn lookup_in(store: &CameraStore, make: &str, model: &str, iso: i32) -> Option<CamConst> {
    store.lookup(make, model, iso)
}

/// 仅供测试/诊断：解析一段 camconst JSONC 文本成 `CameraStore`。
pub fn parse(text: &str) -> Result<CameraStore, String> {
    CameraStore::from_str(text)
}

// ---------------------------------------------------------------------------
// 解析辅助：JSONC 注释剥离
// ---------------------------------------------------------------------------

/// 去掉 JSON 里的 `//` 行注释与 `/* ... */` 块注释，**保留字符串内部**的这些字符。
/// 与 ART 用的 `cJSON_Minify` 等价（但保留换行以便定位错误），支持字符串里的
/// `\"` `\\` 转义，支持带 UTF-8 的字节流。
pub fn strip_jsonc_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            out.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' => {
                in_string = true;
                out.push(b);
                i += 1;
            }
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'/' => {
                // // 行注释：跳到行尾（换行符保留）
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => {
                // /* 块注释：跳到 */ 之后
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    // 保留换行，方便定位
                    if bytes[i] == b'\n' {
                        out.push(b'\n');
                    }
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            }
            _ => {
                out.push(b);
                i += 1;
            }
        }
    }
    // 输入保证是合法 UTF-8；剥离只删除了 ASCII 注释字节，结果仍是合法 UTF-8。
    String::from_utf8(out).unwrap_or_else(|_| src.to_string())
}

// ---------------------------------------------------------------------------
// serde 原始结构（直接映射 camconst.json 的形状，不做简化）
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct RawRoot {
    camera_constants: Vec<RawEntry>,
}

#[derive(Debug, Deserialize)]
struct RawEntry {
    make_model: RawMakeModel,
    #[serde(default)]
    dcraw_matrix: Option<Vec<i64>>,
    #[serde(default)]
    raw_crop: Option<RawCrop>,
    #[serde(default)]
    masked_areas: Option<RawCrop>,
    #[serde(default)]
    ranges: Option<RawRanges>,
    #[serde(default)]
    pdaf_pattern: Option<Vec<i64>>,
    #[serde(default)]
    pdaf_offset: Option<i64>,
    #[serde(default)]
    global_green_equilibration: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RawMakeModel {
    One(String),
    Many(Vec<String>),
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RawCrop {
    /// `[left, top, width, height]`（或 masked_areas 的 `[top,left,bottom,right]`）
    Flat(Vec<i64>),
    /// `[{ "frame":[w,h], "crop":[...] }, ...]`（masked_areas 用 "areas"）
    Framed(Vec<RawCropFrame>),
}

#[derive(Debug, Deserialize)]
struct RawCropFrame {
    frame: Vec<i64>,
    #[serde(default)]
    crop: Option<Vec<i64>>,
    #[serde(default)]
    areas: Option<Vec<i64>>,
}

#[derive(Debug, Deserialize)]
struct RawRanges {
    #[serde(default)]
    black: Option<RawLevels>,
    #[serde(default)]
    white: Option<RawLevels>,
    #[serde(default)]
    white_max: Option<i64>,
    #[serde(default)]
    aperture_scaling: Option<Vec<RawAperture>>,
}

#[derive(Debug, Deserialize)]
struct RawAperture {
    aperture: f32,
    scale_factor: f32,
}

/// `ranges.black` / `ranges.white` 的三种写法：
///   - 单个数字（4 通道同值）
///   - 数字数组（1/3/4 个）
///   - ISO 数组 `[{ "iso": 数字|数字数组, "levels": 数字|数字数组 }, ...]`
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RawLevels {
    One(i64),
    Values(Vec<i64>),
    ByIso(Vec<RawIsoLevels>),
}

#[derive(Debug, Deserialize)]
struct RawIsoLevels {
    iso: RawIso,
    levels: RawLevelValue,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RawIso {
    One(i64),
    Many(Vec<i64>),
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RawLevelValue {
    One(i64),
    Many(Vec<i64>),
}

// ---------------------------------------------------------------------------
// 解析后内部表示
// ---------------------------------------------------------------------------

/// 一个机型的常量（多个 `make_model` 别名共享同一份，clone 很便宜）。
#[derive(Debug, Clone, Default)]
struct ParsedEntry {
    black: Option<LevelMap>,
    white: Option<LevelMap>,
    matrix: Option<[i32; 12]>,
    raw_crop: Option<CropFrames>,
    masked_areas: Option<CropFrames>,
    white_max: Option<i32>,
    aperture_scaling: Vec<(f32, f32)>,
    pdaf_pattern: Vec<i32>,
    pdaf_offset: i32,
    global_green_equilibration: Option<bool>,
}

/// ISO → 4 通道电平，按 ISO 升序。key 0 是“默认”值（ART 会补）。
#[derive(Debug, Clone, Default)]
struct LevelMap(BTreeMap<i32, [i32; 4]>);

impl LevelMap {
    /// ART `parseLevels`：把数字/1/3/4 数组规范成 `[R,G1,B,G2]`。
    fn norm(v: &RawLevelValue) -> [i32; 4] {
        match v {
            RawLevelValue::One(x) => [clamp_i32(*x); 4],
            RawLevelValue::Many(a) => match a.len() {
                0 => [0; 4],
                1 => [clamp_i32(a[0]); 4],
                3 => [clamp_i32(a[0]), clamp_i32(a[1]), clamp_i32(a[2]), clamp_i32(a[1])],
                _ => [
                    clamp_i32(a[0]),
                    clamp_i32(a[1]),
                    clamp_i32(a[2]),
                    clamp_i32(a[3]),
                ],
            },
        }
    }

    fn from_raw(v: &RawLevels) -> Self {
        let mut m = BTreeMap::new();
        match v {
            RawLevels::One(x) => {
                m.insert(0, [clamp_i32(*x); 4]);
            }
            RawLevels::Values(a) => {
                let lv = Self::norm(&RawLevelValue::Many(a.clone()));
                m.insert(0, lv);
            }
            RawLevels::ByIso(items) => {
                for item in items {
                    let lv = Self::norm(&item.levels);
                    match &item.iso {
                        RawIso::One(i) => {
                            m.insert(clamp_i32(*i), lv);
                        }
                        RawIso::Many(is) => {
                            for &i in is {
                                m.insert(clamp_i32(i), lv);
                            }
                        }
                    }
                }
            }
        }
        // ART：没有 key 0 时，用最低 ISO 的值当 0 默认值。
        if !m.contains_key(&0) {
            if let Some((_, lv)) = m.iter().next() {
                m.insert(0, *lv);
            }
        }
        LevelMap(m)
    }

    /// ART `get_Levels`：精确命中优先；否则取绝对差最近的 ISO，差相同取较大的 key。
    /// 实现等价于 ART 的“升序 map 上，只要 abs diff <= 当前最优就继续前进”。
    fn get(&self, iso: i32) -> Option<[i32; 4]> {
        if let Some(v) = self.0.get(&iso) {
            return Some(*v);
        }
        let mut best_key: Option<i32> = None;
        let mut best_diff = i64::MAX;
        for &k in self.0.keys() {
            let diff = (k as i64 - iso as i64).abs();
            if diff <= best_diff {
                best_diff = diff;
                best_key = Some(k);
            } else {
                break; // 已升序，diff 开始增大即可停
            }
        }
        best_key.and_then(|k| self.0.get(&k).copied())
    }
}

fn clamp_i32(v: i64) -> i32 {
    if v > i32::MAX as i64 {
        i32::MAX
    } else if v < i32::MIN as i64 {
        i32::MIN
    } else {
        v as i32
    }
}

impl ParsedEntry {
    fn from_raw(e: &RawEntry) -> Self {
        let matrix = e.dcraw_matrix.as_ref().map(|v| {
            let mut m = [0i32; 12];
            for (i, &x) in v.iter().take(12).enumerate() {
                m[i] = clamp_i32(x);
            }
            m
        });
        let raw_crop = e.raw_crop.as_ref().map(parse_crop_frames);
        let masked_areas = e.masked_areas.as_ref().map(parse_crop_frames);
        let (black, white, white_max, aperture_scaling) = match &e.ranges {
            Some(r) => (
                r.black.as_ref().map(LevelMap::from_raw),
                r.white.as_ref().map(LevelMap::from_raw),
                r.white_max.map(clamp_i32),
                r.aperture_scaling
                    .as_ref()
                    .map(|a| a.iter().map(|x| (x.aperture, x.scale_factor)).collect())
                    .unwrap_or_default(),
            ),
            None => (None, None, None, Vec::new()),
        };
        ParsedEntry {
            black,
            white,
            matrix,
            raw_crop,
            masked_areas,
            white_max,
            aperture_scaling,
            pdaf_pattern: e
                .pdaf_pattern
                .as_ref()
                .map(|v| v.iter().map(|&x| clamp_i32(x)).collect())
                .unwrap_or_default(),
            pdaf_offset: e.pdaf_offset.map(clamp_i32).unwrap_or(0),
            global_green_equilibration: e.global_green_equilibration,
        }
    }

    /// ART 的 merge：后出现的非空字段覆盖前者的同名字段。
    fn merge(&mut self, other: &ParsedEntry) {
        if other.black.is_some() {
            self.black = other.black.clone();
        }
        if other.white.is_some() {
            self.white = other.white.clone();
        }
        if let Some(m) = other.matrix {
            if m[0] != 0 {
                self.matrix = Some(m);
            }
        }
        if let Some(c) = &other.raw_crop {
            merge_crop(self.raw_crop.get_or_insert_with(Default::default), c);
        }
        if let Some(c) = &other.masked_areas {
            merge_crop(self.masked_areas.get_or_insert_with(Default::default), c);
        }
        if other.white_max.is_some() {
            self.white_max = other.white_max;
        }
        if !other.aperture_scaling.is_empty() {
            self.aperture_scaling = other.aperture_scaling.clone();
        }
        if !other.pdaf_pattern.is_empty() {
            self.pdaf_pattern = other.pdaf_pattern.clone();
        }
        if other.pdaf_offset != 0 {
            self.pdaf_offset = other.pdaf_offset;
        }
        if other.global_green_equilibration.is_some() {
            self.global_green_equilibration = other.global_green_equilibration;
        }
    }

    fn to_camconst(&self, key: &str, iso: i32) -> CamConst {
        CamConst {
            black: self.black.as_ref().and_then(|m| m.get(iso)),
            white: self.white.as_ref().and_then(|m| m.get(iso)),
            matrix: self.matrix,
            raw_crop: self.raw_crop.clone(),
            masked_areas: self.masked_areas.clone(),
            white_max: self.white_max,
            aperture_scaling: self.aperture_scaling.clone(),
            pdaf_pattern: self.pdaf_pattern.clone(),
            pdaf_offset: self.pdaf_offset,
            global_green_equilibration: self.global_green_equilibration,
            matched_key: key.to_string(),
        }
    }
}

fn merge_crop(dst: &mut CropFrames, src: &CropFrames) {
    for (k, v) in &src.frames {
        dst.frames.insert(*k, *v);
    }
}

fn parse_crop_frames(raw: &RawCrop) -> CropFrames {
    let mut out = CropFrames::default();
    match raw {
        RawCrop::Flat(a) => {
            if a.len() >= 4 {
                out.frames.insert(
                    (0, 0),
                    [clamp_i32(a[0]), clamp_i32(a[1]), clamp_i32(a[2]), clamp_i32(a[3])],
                );
            }
        }
        RawCrop::Framed(frames) => {
            for f in frames {
                if f.frame.len() < 2 {
                    continue;
                }
                let vals = f.crop.as_ref().or(f.areas.as_ref());
                if let Some(v) = vals {
                    if v.len() >= 4 {
                        out.frames.insert(
                            (clamp_i32(f.frame[0]), clamp_i32(f.frame[1])),
                            [clamp_i32(v[0]), clamp_i32(v[1]), clamp_i32(v[2]), clamp_i32(v[3])],
                        );
                    }
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Store：解析 + 索引 + 查询
// ---------------------------------------------------------------------------

/// 解析后的相机常量表（可独立创建，用于测试或多实例场景）。
#[derive(Debug, Clone, Default)]
pub struct CameraStore {
    by_key: BTreeMap<String, ParsedEntry>,
}

impl CameraStore {
    /// 从文件加载（去注释 + 解析）。
    pub fn load_from_file(path: impl AsRef<Path>) -> Result<Self, String> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("读取 {}: {}", path.display(), e))?;
        Self::from_str(&text)
    }

    /// 从 JSONC 字符串解析整份 camconst.json。
    pub fn from_str(text: &str) -> Result<Self, String> {
        let clean = strip_jsonc_comments(text);
        let root: RawRoot = serde_json::from_str(&clean)
            .map_err(|e| format!("camconst.json 解析失败: {}", e))?;
        let mut by_key: BTreeMap<String, ParsedEntry> = BTreeMap::new();
        for e in root.camera_constants {
            let names = match &e.make_model {
                RawMakeModel::One(s) => vec![s.clone()],
                RawMakeModel::Many(v) => v.clone(),
            };
            let parsed = ParsedEntry::from_raw(&e);
            for name in names {
                let key = norm_key(&name);
                if key.is_empty() {
                    continue;
                }
                match by_key.get_mut(&key) {
                    Some(existing) => existing.merge(&parsed),
                    None => {
                        by_key.insert(key, parsed.clone());
                    }
                }
            }
        }
        Ok(CameraStore { by_key })
    }

    /// 条目数（诊断用）。
    pub fn len(&self) -> usize {
        self.by_key.len()
    }
    pub fn is_empty(&self) -> bool {
        self.by_key.is_empty()
    }
    /// 是否包含某个键（测试用，键需已大写规范化）。
    pub fn contains_key(&self, key: &str) -> bool {
        self.by_key.contains_key(&norm_key(key))
    }

    /// 按机型 + ISO 查询。见 [`lookup`] 的键匹配说明。
    pub fn lookup(&self, make: &str, model: &str, iso: i32) -> Option<CamConst> {
        for key in candidate_keys(make, model) {
            if let Some(e) = self.by_key.get(&key) {
                return Some(e.to_camconst(&key, iso));
            }
        }
        None
    }
}

/// `MAKE MODEL` 键规范化：去掉首尾空白，转 ASCII 大写，压缩连续空白为一个空格。
fn norm_key(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = false;
    for c in s.trim().chars() {
        if c.is_whitespace() {
            if !prev_space {
                out.push(' ');
            }
            prev_space = true;
        } else {
            out.push(c.to_ascii_uppercase());
            prev_space = false;
        }
    }
    out
}

/// 生成候选键，兼容 LibRaw 的 `make`/`model` 的各种组合：
///   - `MAKE MODEL`（ART 的做法）
///   - `MODEL`（当 model 已含 make 前缀，如 Canon 的 "Canon EOS ..."）
///   - `MAKE + (model 去掉开头的 make 后剩余部分)`（当 model 不含 make 前缀）
fn candidate_keys(make: &str, model: &str) -> Vec<String> {
    let mk = make.trim();
    let md = model.trim();
    let mut keys = Vec::with_capacity(4);
    let mut push = |s: String| {
        let k = norm_key(&s);
        if !k.is_empty() && !keys.contains(&k) {
            keys.push(k);
        }
    };
    if !mk.is_empty() && !md.is_empty() {
        push(format!("{} {}", mk, md));
    }
    if !md.is_empty() {
        push(md.to_string());
    }
    // model 以 make 开头 → 去掉重复前缀；make 是 "NIKON CORPORATION" 而 model 以 "NIKON " 开头时也覆盖。
    if !mk.is_empty() && !md.is_empty() {
        let mk_up = mk.to_ascii_uppercase();
        let md_up = md.to_ascii_uppercase();
        if md_up.starts_with(&mk_up) {
            let rest = md[mk.len()..].trim_start();
            if !rest.is_empty() {
                push(format!("{} {}", mk, rest));
            }
        } else {
            // make 可能含公司后缀（CORPORATION / CO., LTD.），取第一个词再试
            let first = mk.split_whitespace().next().unwrap_or(mk);
            let fu = first.to_ascii_uppercase();
            if md_up.starts_with(&fu) {
                push(format!("{} {}", first, md));
            }
        }
    }
    keys
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const SNIPPET: &str = r#"
    /* header
       with // inside block comment
    */
    {"camera_constants": [
      {
        // a camera with ISO-graded white, multi-frame crop and matrix alias
        "make_model": [ "Canon EOS 5D Mark II", "Canon Mark II Alt" ],
        "dcraw_matrix": [ 4716,603,-830,-7798,15474,2480,-1496,1937,6651 ],
        "raw_crop": [
          { "frame": [5616, 3744], "crop": [80, 40, 5520, 3660] },
          { "frame": [0, 0], "crop": [72, 38, 5496, 3670] }
        ],
        "masked_areas": [ 51, 2, 3804, 156 ],
        "ranges": {
          "black": 10,
          "white": [
            { "iso": 50,  "levels": 15600 },
            { "iso": [ 125, 160, 200 ], "levels": [ 15000, 15100, 15200 ] }, // G2=G1
            { "iso": 6400, "levels": [ 16200, 16200, 16100, 16200 ] }
          ],
          "white_max": 16383,
          "aperture_scaling": [ { "aperture": 1.4, "scale_factor": 1.08 } ]
        },
        "pdaf_pattern": [ 0, 12, 36 ],
        "pdaf_offset": 3,
        "global_green_equilibration": true
      },
      {
        "make_model": "Nikon D700",
        "dcraw_matrix": [ 7530,-1942,-255,-4318,11390,3362,-926,1694,7649, 1, 2, 3 ],
        "ranges": { "white": 16383 }
      }
    ]}
    "#;

    #[test]
    fn strip_comments_keeps_strings_and_removes_both_comment_styles() {
        let s = "{\n/* block */ \"a\": \"http://x /*y*/ \\\" q\", // tail\n \"b\": 1\n}";
        let out = strip_jsonc_comments(s);
        assert!(out.contains("http://x /*y*/"), "string content must survive: {}", out);
        assert!(!out.contains("/* block */"));
        assert!(!out.contains("// tail"));
        assert!(out.contains("\"b\": 1"));
    }

    #[test]
    fn parses_levels_iso_aliases_crop_and_matrix() {
        let store = CameraStore::from_str(SNIPPET).unwrap();
        assert_eq!(store.len(), 3, "two entries, one with two aliases");

        // 别名命中 + ISO 精确
        let cc = store.lookup("canon", "EOS 5D Mark II", 50).unwrap();
        assert_eq!(cc.black, Some([10; 4]));
        assert_eq!(cc.white, Some([15600; 4]));
        assert_eq!(cc.matrix9().unwrap()[0], 4716);
        // ISO 数组展开 + 3 值补 G2=G1
        assert_eq!(
            store.lookup("Canon", "Mark II Alt", 160).unwrap().white,
            Some([15000, 15100, 15200, 15100])
        );
        // ISO 未命中：取最近的 6400
        assert_eq!(
            store.lookup("Canon", "EOS 5D Mark II", 6000).unwrap().white,
            Some([16200, 16200, 16100, 16200])
        );
        // crop frame 精确/回退
        let cc = store.lookup("Canon", "EOS 5D Mark II", 50).unwrap();
        assert_eq!(cc.crop_for(5616, 3744), Some([80, 40, 5520, 3660]));
        assert_eq!(cc.crop_for(9999, 9999), Some([72, 38, 5496, 3670]));
        assert_eq!(cc.mask_for(1, 1), Some([51, 2, 3804, 156]));
        // 其它字段
        assert_eq!(cc.pdaf_pattern, vec![0, 12, 36]);
        assert_eq!(cc.pdaf_offset, 3);
        assert_eq!(cc.global_green_equilibration, Some(true));
        // aperture scaling：未精确命中取 closest above（1.4 > 1.2）
        let sw = cc.scaled_white(50, 1.2).unwrap();
        assert_eq!(sw, [((15600f32 * 1.08) as i32).min(16383); 4]);

        // 12 值矩阵原样保留
        let cc = store.lookup("NIKON", "Nikon D700", 0).unwrap();
        assert_eq!(cc.matrix.unwrap()[9], 1);
        assert_eq!(cc.matrix.unwrap()[11], 3);
        assert_eq!(cc.white, Some([16383; 4]));
    }

    #[test]
    fn lookup_tolerates_make_prefix_in_model() {
        let store = CameraStore::from_str(SNIPPET).unwrap();
        // LibRaw 常见：make="Canon", model="Canon EOS 5D Mark II"
        assert!(store.lookup("Canon", "Canon EOS 5D Mark II", 100).is_some());
        // make 含公司后缀、model 只取品牌名
        assert!(store.lookup("NIKON CORPORATION", "Nikon D700", 200).is_some());
    }

    /// 真正加载随源码附带的 ART 原版 camconst.json，确保整份文件无解析错误，
    /// 且全机型条目都进了表（不跳过任何机型条目格式）。
    #[test]
    fn parses_full_art_camconst() {
        let text = include_str!("resources/camconst.json");
        let store = CameraStore::from_str(text).expect("整份 camconst.json 必须能解析");
        assert!(store.len() > 300, "条目数异常: {}", store.len());
        // 抽几个不同格式/品牌的机型
        assert!(store.lookup("Canon", "EOS 5D Mark II", 100).is_some());
        assert!(store.lookup("NIKON CORPORATION", "NIKON D700", 200).is_some());
        // make_model 数组别名（原文件里存在）
        assert!(store.lookup("Canon", "EOS Rebel T2i", 100).is_some()
            || store.lookup("Canon", "EOS 550D", 100).is_some());
    }
}
