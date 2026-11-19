//! ART 查看链：从 ART 1.26.11 移植的显影路径（只含查看用的那一段）。
//!
//! 数据流（与 ART 默认档一致，不走 DCP）：相机 RGB → 统一增益
//! （libraw pre_mul 基准换到 as-shot，净乘数是常数，见 [`ArtPipe`]）→
//! Camera→XYZ→Rec2020（非 DCP 分支 iws×xyz_cam）→ apply_cat 白点适应
//! （Bradford full adaptation，含逐像素亮度保持）→ 直方图匹配
//! （机内 JPEG 为源，RAW 中性显影为目标，histmatching.cc）→ 中性色调曲线
//! （curves.cc NeutralToneCurve）→ sRGB 8bit。

#![allow(dead_code)]

use std::sync::OnceLock;

// ART 1.26.11 算法静态库（third_party/artalgo，C ABI）
unsafe extern "C" {
    fn artalgo_srgb_encode(linear: f32) -> u8;
    fn artalgo_cat_create(xyz_cam: *const f32, src_w: *const f32, use_cat16: i32) -> *mut std::ffi::c_void;
    fn artalgo_cat_destroy(ctx: *mut std::ffi::c_void);
    fn artalgo_cat_apply(rgb: *mut f32, ctx: *mut std::ffi::c_void);
    fn artalgo_neutral_state(
        ws: *mut f32, iws: *mut f32, to_out: *mut f32, to_work: *mut f32,
        rhue: *mut f32, bhue: *mut f32, yhue: *mut f32,
        rrange: *mut f32, brange: *mut f32, yrange: *mut f32,
    );
    fn artalgo_neutral(
        rgb: *mut f32, curve_lut: *const f32, to_out: *const f32, to_work: *const f32,
        iws: *const f32, rhue: f32, bhue: f32, yhue: f32, rrange: f32, brange: f32, yrange: f32,
    );
    fn artalgo_expcomp(rgb: *mut f32, exp_comp: f32, black: f32);
    fn artalgo_rec2020_to_srgb(rgb: *mut f32);
    // ART histmatching.cc 原样搬过来的曲线生成算法
    fn artalgo_histmatch_curve(
        src_hist: *const i32, src_min: i32, src_max: i32,
        tgt_hist: *const i32, tgt_min: i32, tgt_max: i32,
        expcomp: f32, out_curve: *mut f64, out_cap: i32,
    ) -> i32;
}

type M3 = [[f64; 3]; 3];

pub const XYZ_SRGB: M3 = [
    [0.4360747, 0.3850649, 0.1430804],
    [0.2225045, 0.7168786, 0.0606169],
    [0.0139322, 0.0971045, 0.7141733],
];
const SRGB_XYZ: M3 = [
    [3.1338561, -1.6168667, -0.4906146],
    [-0.9787684, 1.9161415, 0.0334540],
    [0.0719453, -0.2289914, 1.4052427],
];
const XYZ_PROPHOTO: M3 = [
    [0.7976749, 0.1351917, 0.0313534],
    [0.2880402, 0.7118741, 0.0000857],
    [0.0000000, 0.0000000, 0.8252100],
];
const PROPHOTO_XYZ: M3 = [
    [1.3459433, -0.2556075, -0.0511118],
    [-0.5445989, 1.5081673, 0.0205351],
    [0.0000000, 0.0000000, 1.2118128],
];
const XYZ_REC2020: M3 = [
    [0.6734241, 0.1656411, 0.1251286],
    [0.2790177, 0.6753402, 0.0456377],
    [-0.0019300, 0.0299784, 0.7973330],
];
pub const REC2020_XYZ: M3 = [
    [1.6473376, -0.3935675, -0.2359961],
    [-0.6826036, 1.6475887, 0.0128190],
    [0.0296524, -0.0628993, 1.2531279],
];
/// 输出 profile RTv2_sRGB 的 rXYZ/gXYZ/bXYZ（从 .icc 的 s15Fixed16 读出）。
pub const RTv2_OM: M3 = [
    [0.43603515625, 0.3851165771484375, 0.1430511474609375],
    [0.2224884033203125, 0.7169036865234375, 0.06060791015625],
    [0.013916015625, 0.0970611572265625, 0.7139129638671875],
];

fn mul3(a: &M3, b: &M3) -> M3 {
    let mut r = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            r[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    r
}

fn mv3(a: &M3, v: [f64; 3]) -> [f64; 3] {
    [
        a[0][0] * v[0] + a[0][1] * v[1] + a[0][2] * v[2],
        a[1][0] * v[0] + a[1][1] * v[1] + a[1][2] * v[2],
        a[2][0] * v[0] + a[2][1] * v[1] + a[2][2] * v[2],
    ]
}

fn inv3(a: &M3) -> Option<M3> {
    let det = a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1])
        - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
        + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0]);
    if det.abs() < 1e-12 {
        return None;
    }
    let d = 1.0 / det;
    let mut r = [[0.0; 3]; 3];
    r[0][0] = (a[1][1] * a[2][2] - a[1][2] * a[2][1]) * d;
    r[0][1] = (a[0][2] * a[2][1] - a[0][1] * a[2][2]) * d;
    r[0][2] = (a[0][1] * a[1][2] - a[0][2] * a[1][1]) * d;
    r[1][0] = (a[1][2] * a[2][0] - a[1][0] * a[2][2]) * d;
    r[1][1] = (a[0][0] * a[2][2] - a[0][2] * a[2][0]) * d;
    r[1][2] = (a[0][2] * a[1][0] - a[0][0] * a[1][2]) * d;
    r[2][0] = (a[1][0] * a[2][1] - a[1][1] * a[2][0]) * d;
    r[2][1] = (a[0][1] * a[2][0] - a[0][0] * a[2][1]) * d;
    r[2][2] = (a[0][0] * a[1][1] - a[0][1] * a[1][0]) * d;
    Some(r)
}

fn m3f(a: &M3) -> [[f32; 3]; 3] {
    let mut r = [[0.0f32; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            r[i][j] = a[i][j] as f32;
        }
    }
    r
}

/// 三台 Canon 的相机常量，全部取自 ART 1.26.11 的 camconst.json
/// （-V 日志里 rgb_cam / color matrix / white level 的原样数字）。
/// 白平衡不进常量表：按每张照片自己的 as-shot 白平衡运行时算（见 [`pre_mul_from_wb`]）。
pub struct Cam {
    pub model: &'static str,
    pub temp: f32,
    /// libraw / camconst.json 的 rgb_cam（ART -V 打印的同一组数）：
    /// 白平衡后的相机 RGB → 线性 sRGB，行和 = 1。
    pub rgb_cam: M3,
    /// camconst.json 的 color matrix（XYZ → 相机 RGB，dcraw cmatrix 布局）。
    /// 只用它算相机对 D65 的原生响应：member = 1/(cmatrix@D65)。
    pub cmatrix: M3,
}

static CAMS: &[Cam] = &[
    Cam {
        model: "canon eos 40d",
        temp: 4971.027374,
        // ART -V 日志按列打印，已还原成行；行和 = 1（相机白 → sRGB 白）。
        rgb_cam: [
            [1.901740, -1.055621, 0.153881],
            [-0.144978, 1.551891, -0.406913],
            [0.033563, -0.505621, 1.472058],
        ],
        cmatrix: [
            [0.6070, -0.0746, -0.0856],
            [-0.7652, 1.5365, 0.2442],
            [-0.2025, 0.2553, 0.7314],
        ],
    },
    Cam {
        model: "canon eos 5d mark iii",
        temp: 3541.019440,
        // ART -V 日志按列打印，已还原成行；行和 = 1（相机白 → sRGB 白）。
        rgb_cam: [
            [1.964399, -1.119710, 0.155311],
            [-0.241156, 1.673722, -0.432566],
            [0.013887, -0.549820, 1.535933],
        ],
        cmatrix: [
            [0.6722, -0.0635, -0.0963],
            [-0.4287, 1.2460, 0.2028],
            [-0.0908, 0.2162, 0.5668],
        ],
    },
    Cam {
        model: "canon eos m50",
        temp: 5339.687347,
        rgb_cam: [
            [2.006135, -1.233771, 0.227637],
            [-0.237147, 1.800844, -0.563698],
            [-0.015793, -0.555222, 1.571015],
        ],
        cmatrix: [
            [0.8532, -0.0701, -0.1167],
            [-0.4094, 1.1879, 0.2508],
            [-0.0796, 0.2424, 0.7010],
        ],
    },
];

/// 机型名（make+model 拼起来的小写）命中时返回相机常量。

// 从 ART 1.26.11 -V 日志批量提取（work/artprobe/cams_extracted.json），逐行照搬。
// model key = ART desc 小写（make + model），cam_for 用 clean_make+" "+clean_model 小写匹配。
static CAMS_EXT: &[Cam] = &[
    Cam {
        model: "apple iphone8,2 back camera",
        temp: 0.0,
        rgb_cam: [
        [1.450551, -0.235382, -0.215169],
        [-0.224997, 1.553153, -0.328156],
        [-0.013482, -0.461213, 1.474694],
        ],
        cmatrix: [
        [0.963100, -0.374300, -0.090500],
        [-0.333000, 1.183800, 0.166400],
        [-0.028100, 0.139500, 0.515300],
        ],
    },
    Cam {
        model: "canon eos 40d",
        temp: 0.0,
        rgb_cam: [
        [1.782173, -0.865492, 0.083319],
        [-0.045861, 1.375263, -0.329402],
        [0.053091, -0.420252, 1.367161],
        ],
        cmatrix: [
        [0.607000, -0.074600, -0.085600],
        [-0.765200, 1.536500, 0.244200],
        [-0.202500, 0.255300, 0.731400],
        ],
    },
    Cam {
        model: "canon eos 450d",
        temp: 0.0,
        rgb_cam: [
        [1.906287, -1.052360, 0.146072],
        [-0.044482, 1.426962, -0.382480],
        [0.042081, -0.449284, 1.407202],
        ],
        cmatrix: [
        [0.578400, -0.026100, -0.082100],
        [-0.753900, 1.506400, 0.267300],
        [-0.198100, 0.268100, 0.742700],
        ],
    },
    Cam {
        model: "canon eos 5d mark iii",
        temp: 0.0,
        rgb_cam: [
        [1.964399, -1.119710, 0.155311],
        [-0.241156, 1.673722, -0.432566],
        [0.013887, -0.549820, 1.535933],
        ],
        cmatrix: [
        [0.672200, -0.063500, -0.096300],
        [-0.428700, 1.246000, 0.202800],
        [-0.090800, 0.216200, 0.566800],
        ],
    },
    Cam {
        model: "canon eos m50",
        temp: 0.0,
        rgb_cam: [
        [2.006135, -1.233771, 0.227637],
        [-0.237147, 1.800844, -0.563698],
        [-0.015793, -0.555222, 1.571015],
        ],
        cmatrix: [
        [0.853200, -0.070100, -0.116700],
        [-0.409400, 1.187900, 0.250800],
        [-0.079600, 0.242400, 0.701000],
        ],
    },
    Cam {
        model: "canon powershot a620",
        temp: 0.0,
        rgb_cam: [
        [1.362567, -0.186725, -0.175842],
        [-0.175834, 1.547345, -0.371511],
        [0.029739, -0.461461, 1.431722],
        ],
        cmatrix: [
        [1.526500, -0.619300, -0.155800],
        [-0.412500, 1.211600, 0.201000],
        [-0.088800, 0.163900, 0.522000],
        ],
    },
    Cam {
        model: "canon powershot g12",
        temp: 0.0,
        rgb_cam: [
        [1.386200, -0.176485, -0.209715],
        [-0.319009, 1.770467, -0.451458],
        [0.024024, -0.499213, 1.475189],
        ],
        cmatrix: [
        [1.324400, -0.550100, -0.124800],
        [-0.150800, 0.985800, 0.193500],
        [-0.027000, 0.108300, 0.436600],
        ],
    },
    Cam {
        model: "dji fc350",
        temp: 0.0,
        rgb_cam: [
        [1.844695, -0.655364, -0.189332],
        [-0.251293, 1.817932, -0.566639],
        [0.034036, -0.623304, 1.589268],
        ],
        cmatrix: [
        [1.000000, 0.000000, 0.000000],
        [0.000000, 1.000000, 0.000000],
        [0.000000, 0.000000, 1.000000],
        ],
    },
    Cam {
        model: "fujifilm s9000",
        temp: 0.0,
        rgb_cam: [
        [1.491666, -0.395883, -0.095783],
        [-0.042476, 1.379952, -0.337476],
        [0.027939, -0.348209, 1.320269],
        ],
        cmatrix: [
        [1.049100, -0.342300, -0.114500],
        [-0.738500, 1.502700, 0.253800],
        [-0.180900, 0.227500, 0.869200],
        ],
    },
    Cam {
        model: "fujifilm x-m5",
        temp: 0.0,
        rgb_cam: [
        [1.302964, -0.008118, -0.294846],
        [-0.201195, 1.625392, -0.424197],
        [-0.020761, -0.395145, 1.415907],
        ],
        cmatrix: [
        [1.283600, -0.590900, -0.103200],
        [-0.308600, 1.113200, 0.223600],
        [-0.003500, 0.087200, 0.533000],
        ],
    },
    Cam {
        model: "fujifilm x-pro1",
        temp: 0.0,
        rgb_cam: [
        [1.447364, -0.276310, -0.171055],
        [-0.202683, 1.652068, -0.449384],
        [0.019445, -0.444772, 1.425327],
        ],
        cmatrix: [
        [1.041200, -0.399600, -0.099300],
        [-0.372100, 1.164000, 0.236100],
        [-0.073300, 0.154000, 0.601100],
        ],
    },
    Cam {
        model: "fujifilm x-t10",
        temp: 0.0,
        rgb_cam: [
        [1.644239, -0.553863, -0.090376],
        [-0.189605, 1.645488, -0.455882],
        [0.050533, -0.540966, 1.490433],
        ],
        cmatrix: [
        [0.845800, -0.245100, -0.085500],
        [-0.459700, 1.244700, 0.240700],
        [-0.147500, 0.248200, 0.652600],
        ],
    },
    Cam {
        model: "fujifilm x100",
        temp: 0.0,
        rgb_cam: [
        [1.701428, -0.506241, -0.195186],
        [-0.178779, 1.567212, -0.388433],
        [0.001309, -0.354742, 1.353433],
        ],
        cmatrix: [
        [1.084100, -0.328800, -0.080700],
        [-0.465200, 1.255200, 0.234400],
        [-0.064200, 0.135500, 0.720600],
        ],
    },
    Cam {
        model: "fujifilm x20",
        temp: 0.0,
        rgb_cam: [
        [1.342486, -0.109800, -0.232686],
        [-0.124082, 1.535438, -0.411356],
        [-0.033073, -0.553516, 1.586589],
        ],
        cmatrix: [
        [1.176800, -0.497100, -0.113300],
        [-0.490400, 1.292700, 0.218300],
        [-0.048000, 0.172300, 0.460500],
        ],
    },
    Cam {
        model: "google mi 8",
        temp: 0.0,
        rgb_cam: [
        [0.980604, 0.004570, 0.014826],
        [0.000066, 0.997537, 0.002397],
        [0.000954, 0.000027, 0.999019],
        ],
        cmatrix: [
        [1.000000, 0.000000, 0.000000],
        [0.000000, 1.000000, 0.000000],
        [0.000000, 0.000000, 1.000000],
        ],
    },
    Cam {
        model: "google pixel 4 xl",
        temp: 0.0,
        rgb_cam: [
        [1.319136, -0.120076, -0.199060],
        [-0.170255, 1.467861, -0.297607],
        [-0.002000, -0.531924, 1.533924],
        ],
        cmatrix: [
        [1.062600, -0.446600, -0.111600],
        [-0.420500, 1.276600, 0.156200],
        [-0.073800, 0.213200, 0.547400],
        ],
    },
    Cam {
        model: "hasselblad 22-uncoated-3fr",
        temp: 0.0,
        rgb_cam: [
        [1.646029, -0.169176, -0.476852],
        [-0.168140, 1.434612, -0.266472],
        [0.016819, -0.488170, 1.471351],
        ],
        cmatrix: [
        [1.000000, 0.000000, 0.000000],
        [0.000000, 1.000000, 0.000000],
        [0.000000, 0.000000, 1.000000],
        ],
    },
    Cam {
        model: "kodak dcs pro slr/n",
        temp: 0.0,
        rgb_cam: [
        [2.873734, -2.254398, 0.380347],
        [-0.368387, 2.187252, -0.818486],
        [-0.154367, -0.964369, 2.119052],
        ],
        cmatrix: [
        [1.000000, 0.000000, 0.000000],
        [0.000000, 1.000000, 0.000000],
        [0.000000, 0.000000, 1.000000],
        ],
    },
    Cam {
        model: "kodak z1015 is",
        temp: 0.0,
        rgb_cam: [
        [1.463972, -0.277330, -0.186642],
        [-0.161877, 1.616786, -0.454908],
        [0.048757, -0.429573, 1.380817],
        ],
        cmatrix: [
        [1.126500, -0.428600, -0.099200],
        [-0.469400, 1.234300, 0.264700],
        [-0.109000, 0.152300, 0.544700],
        ],
    },
    Cam {
        model: "leica m (typ 240)",
        temp: 0.0,
        rgb_cam: [
        [1.663617, -0.434830, -0.228787],
        [-0.243316, 1.363702, -0.120386],
        [0.001718, -0.471148, 1.469431],
        ],
        cmatrix: [
        [0.719900, -0.214000, -0.071200],
        [-0.400500, 1.332700, 0.064900],
        [-0.081000, 0.252100, 0.667300],
        ],
    },
    Cam {
        model: "leica m8",
        temp: 0.0,
        rgb_cam: [
        [1.808357, -0.383159, -0.425198],
        [-0.152593, 1.453477, -0.300884],
        [0.075805, -0.663931, 1.588127],
        ],
        cmatrix: [
        [0.767500, -0.219600, -0.030500],
        [-0.586000, 1.411900, 0.185500],
        [-0.242500, 0.400600, 0.657800],
        ],
    },
    Cam {
        model: "minolta dg-5d",
        temp: 0.0,
        rgb_cam: [
        [1.513077, -0.399857, -0.113220],
        [-0.022251, 1.288439, -0.266188],
        [0.010315, -0.234662, 1.224347],
        ],
        cmatrix: [
        [1.000000, 0.000000, 0.000000],
        [0.000000, 1.000000, 0.000000],
        [0.000000, 0.000000, 1.000000],
        ],
    },
    Cam {
        model: "minolta dimage a2",
        temp: 0.0,
        rgb_cam: [
        [1.515585, -0.465556, -0.050029],
        [-0.006308, 1.335483, -0.329175],
        [0.009386, -0.237839, 1.228453],
        ],
        cmatrix: [
        [0.909700, -0.272600, -0.105300],
        [-0.807300, 1.550600, 0.276200],
        [-0.096600, 0.098100, 0.776300],
        ],
    },
    Cam {
        model: "nikon coolpix p340",
        temp: 0.0,
        rgb_cam: [
        [1.490568, -0.276027, -0.214541],
        [-0.265666, 1.646343, -0.380676],
        [0.009310, -0.486518, 1.477208],
        ],
        cmatrix: [
        [1.032100, -0.392000, -0.093100],
        [-0.275000, 1.114600, 0.182400],
        [-0.044200, 0.154500, 0.553800],
        ],
    },
    Cam {
        model: "nikon d700",
        temp: 0.0,
        rgb_cam: [
        [1.669079, -0.484794, -0.184285],
        [-0.000849, 1.252736, -0.251888],
        [0.046921, -0.300157, 1.253236],
        ],
        cmatrix: [
        [0.813900, -0.217100, -0.066400],
        [-0.874800, 1.654100, 0.229600],
        [-0.192300, 0.200800, 0.809300],
        ],
    },
    Cam {
        model: "nikon d7000",
        temp: 0.0,
        rgb_cam: [
        [1.714701, -0.618518, -0.096183],
        [-0.159748, 1.674401, -0.514653],
        [0.009342, -0.467916, 1.458574],
        ],
        cmatrix: [
        [0.819800, -0.223900, -0.072400],
        [-0.487100, 1.238800, 0.279800],
        [-0.104300, 0.205000, 0.718100],
        ],
    },
    Cam {
        model: "nikon d90",
        temp: 0.0,
        rgb_cam: [
        [1.826925, -0.654972, -0.171953],
        [-0.006813, 1.332168, -0.325355],
        [0.062587, -0.400578, 1.337991],
        ],
        cmatrix: [
        [0.730900, -0.140300, -0.051900],
        [-0.847400, 1.600800, 0.262200],
        [-0.243300, 0.282600, 0.806400],
        ],
    },
    Cam {
        model: "nikon z5_2",
        temp: 0.0,
        rgb_cam: [
        [1.481423, -0.254019, -0.227404],
        [-0.152053, 1.539166, -0.387113],
        [-0.003058, -0.402180, 1.405238],
        ],
        cmatrix: [
        [0.987400, -0.378400, -0.082300],
        [-0.472800, 1.267300, 0.228600],
        [-0.064800, 0.151300, 0.637500],
        ],
    },
    Cam {
        model: "olympus e-1",
        temp: 0.0,
        rgb_cam: [
        [1.422505, -0.115703, -0.306802],
        [-0.083904, 1.211535, -0.127630],
        [0.046261, -0.468607, 1.422347],
        ],
        cmatrix: [
        [1.184700, -0.476700, -0.094500],
        [-0.702700, 1.587800, 0.108900],
        [-0.269800, 0.412300, 0.831200],
        ],
    },
    Cam {
        model: "olympus e-330",
        temp: 0.0,
        rgb_cam: [
        [1.553415, -0.483765, -0.069650],
        [-0.034082, 1.291732, -0.257650],
        [0.041186, -0.402661, 1.361475],
        ],
        cmatrix: [
        [0.896200, -0.247300, -0.108400],
        [-0.798000, 1.599000, 0.206700],
        [-0.231900, 0.303500, 0.824900],
        ],
    },
    Cam {
        model: "olympus e-m1",
        temp: 0.0,
        rgb_cam: [
        [1.789963, -0.668912, -0.121051],
        [-0.216900, 1.752233, -0.535333],
        [0.054276, -0.558322, 1.504047],
        ],
        cmatrix: [
        [0.768700, -0.198400, -0.060600],
        [-0.432700, 1.192800, 0.272100],
        [-0.138100, 0.233900, 0.645200],
        ],
    },
    Cam {
        model: "olympus e-m10 mark ii",
        temp: 0.0,
        rgb_cam: [
        [1.705477, -0.532377, -0.173100],
        [-0.292146, 1.816779, -0.524633],
        [0.032225, -0.493435, 1.461210],
        ],
        cmatrix: [
        [0.838000, -0.263000, -0.063900],
        [-0.288700, 1.072500, 0.249600],
        [-0.062700, 0.142700, 0.543700],
        ],
    },
    Cam {
        model: "olympus e-m5 mark iii",
        temp: 0.0,
        rgb_cam: [
        [1.346273, -0.114962, -0.231311],
        [-0.218725, 1.607984, -0.389259],
        [0.018118, -0.424727, 1.406608],
        ],
        cmatrix: [
        [1.189600, -0.511000, -0.107600],
        [-0.318100, 1.137800, 0.204800],
        [-0.051900, 0.122400, 0.516500],
        ],
    },
    Cam {
        model: "olympus om-5 mark ii",
        temp: 0.0,
        rgb_cam: [
        [1.453125, -0.328125, -0.125000],
        [-0.179688, 1.375000, -0.195312],
        [0.007812, -0.281250, 1.273438],
        ],
        cmatrix: [
        [1.000000, 0.000000, 0.000000],
        [0.000000, 1.000000, 0.000000],
        [0.000000, 0.000000, 1.000000],
        ],
    },
    Cam {
        model: "olympus tg-7",
        temp: 0.0,
        rgb_cam: [
        [1.640625, -0.640625, 0.000000],
        [-0.250000, 1.531250, -0.281250],
        [0.031250, -0.437500, 1.406250],
        ],
        cmatrix: [
        [1.000000, 0.000000, 0.000000],
        [0.000000, 1.000000, 0.000000],
        [0.000000, 0.000000, 1.000000],
        ],
    },
    Cam {
        model: "panasonic dmc-fz70",
        temp: 0.0,
        rgb_cam: [
        [1.498630, -0.281910, -0.216720],
        [-0.295769, 1.702206, -0.406436],
        [0.032288, -0.613137, 1.580849],
        ],
        cmatrix: [
        [1.153200, -0.432400, -0.106600],
        [-0.237500, 1.084700, 0.174900],
        [-0.056400, 0.169900, 0.435100],
        ],
    },
    Cam {
        model: "panasonic dmc-g1",
        temp: 0.0,
        rgb_cam: [
        [1.574848, -0.535820, -0.039028],
        [-0.034153, 1.284626, -0.250472],
        [0.065982, -0.433566, 1.367585],
        ],
        cmatrix: [
        [0.819900, -0.206500, -0.105600],
        [-0.812400, 1.615600, 0.203300],
        [-0.245800, 0.302200, 0.722000],
        ],
    },
    Cam {
        model: "panasonic dmc-gh4",
        temp: 0.0,
        rgb_cam: [
        [1.761996, -0.556546, -0.205450],
        [-0.283382, 1.738439, -0.455056],
        [0.019184, -0.495934, 1.476751],
        ],
        cmatrix: [
        [0.712200, -0.210800, -0.051200],
        [-0.315500, 1.120100, 0.223100],
        [-0.054100, 0.142300, 0.504400],
        ],
    },
    Cam {
        model: "panasonic dmc-lf1",
        temp: 0.0,
        rgb_cam: [
        [1.573449, -0.362688, -0.210762],
        [-0.262548, 1.643967, -0.381418],
        [0.046673, -0.539235, 1.492562],
        ],
        cmatrix: [
        [0.937900, -0.326700, -0.081600],
        [-0.322700, 1.156000, 0.188100],
        [-0.092600, 0.192800, 0.534000],
        ],
    },
    Cam {
        model: "panasonic dmc-lx7",
        temp: 0.0,
        rgb_cam: [
        [1.492293, -0.297956, -0.194338],
        [-0.268978, 1.633717, -0.364739],
        [0.030679, -0.577488, 1.546809],
        ],
        cmatrix: [
        [1.014800, -0.374300, -0.099000],
        [-0.283700, 1.136600, 0.165900],
        [-0.070100, 0.189300, 0.489900],
        ],
    },
    Cam {
        model: "pentax k-3 ii",
        temp: 0.0,
        rgb_cam: [
        [1.670523, -0.592002, -0.078521],
        [-0.154403, 1.622273, -0.467870],
        [0.046477, -0.470304, 1.423827],
        ],
        cmatrix: [
        [0.741500, -0.205200, -0.072100],
        [-0.518500, 1.278800, 0.268200],
        [-0.144600, 0.215700, 0.677300],
        ],
    },
    Cam {
        model: "pentax k-5 ii s",
        temp: 0.0,
        rgb_cam: [
        [1.617642, -0.439077, -0.178565],
        [-0.176073, 1.665777, -0.489704],
        [0.012578, -0.407723, 1.395145],
        ],
        cmatrix: [
        [0.816900, -0.272500, -0.063900],
        [-0.444000, 1.201700, 0.274400],
        [-0.077100, 0.146500, 0.659900],
        ],
    },
    Cam {
        model: "pentax k10d",
        temp: 0.0,
        rgb_cam: [
        [1.598601, -0.411831, -0.186770],
        [-0.000498, 1.226949, -0.226451],
        [0.004428, -0.194651, 1.190223],
        ],
        cmatrix: [
        [0.967900, -0.296500, -0.081100],
        [-0.862200, 1.651400, 0.218200],
        [-0.097500, 0.088300, 0.979300],
        ],
    },
    Cam {
        model: "phase one h25",
        temp: 0.0,
        rgb_cam: [
        [2.449183, -1.270684, -0.178498],
        [-0.068360, 1.244079, -0.175719],
        [0.100353, -0.551368, 1.451015],
        ],
        cmatrix: [
        [0.290500, 0.073200, -0.023700],
        [-0.813500, 1.662600, 0.147600],
        [-0.303800, 0.425300, 0.751700],
        ],
    },
    Cam {
        model: "phase one p40+",
        temp: 0.0,
        rgb_cam: [
        [2.197864, -1.329043, 0.131179],
        [-0.126301, 1.591864, -0.465563],
        [-0.059239, -0.674316, 1.733555],
        ],
        cmatrix: [
        [0.803500, 0.043400, -0.096100],
        [-0.600100, 1.387200, 0.232000],
        [-0.115900, 0.306500, 0.543400],
        ],
    },
    Cam {
        model: "ricoh gr",
        temp: 0.0,
        rgb_cam: [
        [2.072305, -1.009599, -0.062706],
        [-0.150776, 1.773125, -0.622348],
        [0.045977, -0.427552, 1.381575],
        ],
        cmatrix: [
        [0.370800, -0.054300, -0.016000],
        [-0.538100, 1.225400, 0.355600],
        [-0.147100, 0.192900, 0.823400],
        ],
    },
    Cam {
        model: "ricoh gxr s10",
        temp: 0.0,
        rgb_cam: [
        [1.600553, -0.404196, -0.196358],
        [-0.185659, 1.549778, -0.364119],
        [0.093185, -0.504516, 1.411332],
        ],
        cmatrix: [
        [1.000000, 0.000000, 0.000000],
        [0.000000, 1.000000, 0.000000],
        [0.000000, 0.000000, 1.000000],
        ],
    },
    Cam {
        model: "samsung nx100",
        temp: 0.0,
        rgb_cam: [
        [1.535775, -0.408346, -0.127430],
        [-0.113210, 1.334621, -0.221411],
        [0.002021, -0.399167, 1.397147],
        ],
        cmatrix: [
        [1.033100, -0.323400, -0.116800],
        [-0.611100, 1.463900, 0.152000],
        [-0.135100, 0.264700, 0.833100],
        ],
    },
    Cam {
        model: "samsung nx300",
        temp: 0.0,
        rgb_cam: [
        [1.555534, -0.388431, -0.167103],
        [-0.174791, 1.508839, -0.334048],
        [0.014258, -0.471266, 1.457008],
        ],
        cmatrix: [
        [0.755700, -0.252200, -0.073800],
        [-0.467900, 1.294900, 0.189400],
        [-0.084000, 0.177700, 0.531100],
        ],
    },
    Cam {
        model: "sigma sd9",
        temp: 0.0,
        rgb_cam: [
        [2.024749, -0.667759, -0.356990],
        [-0.220710, 1.219712, 0.000998],
        [-0.011595, -0.146916, 1.158511],
        ],
        cmatrix: [
        [1.000000, 0.000000, 0.000000],
        [0.000000, 1.000000, 0.000000],
        [0.000000, 0.000000, 1.000000],
        ],
    },
    Cam {
        model: "sony dsc-r1",
        temp: 0.0,
        rgb_cam: [
        [1.597065, -0.406337, -0.190729],
        [-0.022162, 1.335669, -0.313507],
        [0.042169, -0.348981, 1.306811],
        ],
        cmatrix: [
        [0.851200, -0.264100, -0.069400],
        [-0.804100, 1.567000, 0.252600],
        [-0.182000, 0.211700, 0.741300],
        ],
    },
    Cam {
        model: "sony dsc-rx100",
        temp: 0.0,
        rgb_cam: [
        [1.537247, -0.458029, -0.079219],
        [-0.244336, 1.525847, -0.281511],
        [0.022580, -0.463919, 1.441340],
        ],
        cmatrix: [
        [0.865100, -0.275400, -0.105700],
        [-0.346400, 1.220600, 0.137300],
        [-0.056800, 0.139800, 0.443400],
        ],
    },
    Cam {
        model: "sony dslr-a700",
        temp: 0.0,
        rgb_cam: [
        [1.937197, -0.737652, -0.199545],
        [-0.005054, 1.289300, -0.284246],
        [0.048520, -0.372471, 1.323950],
        ],
        cmatrix: [
        [0.577500, -0.080500, -0.035900],
        [-0.857300, 1.629400, 0.239100],
        [-0.194300, 0.234200, 0.724900],
        ],
    },
    Cam {
        model: "sony ilce-6000",
        temp: 0.0,
        rgb_cam: [
        [1.820020, -0.726673, -0.093348],
        [-0.167573, 1.704186, -0.536613],
        [0.000927, -0.404171, 1.403244],
        ],
        cmatrix: [
        [0.599100, -0.145600, -0.045500],
        [-0.476400, 1.213500, 0.298000],
        [-0.070700, 0.142400, 0.670100],
        ],
    },
    Cam {
        model: "sony ilce-6400a",
        temp: 0.0,
        rgb_cam: [
        [1.527881, -0.302200, -0.225681],
        [-0.192387, 1.621887, -0.429500],
        [0.014408, -0.422590, 1.408182],
        ],
        cmatrix: [
        [0.765700, -0.284700, -0.060700],
        [-0.408300, 1.196600, 0.238900],
        [-0.068400, 0.141800, 0.584400],
        ],
    },
    Cam {
        model: "sony nex-7",
        temp: 0.0,
        rgb_cam: [
        [1.898822, -0.782953, -0.115869],
        [-0.166649, 1.692065, -0.525417],
        [0.007047, -0.424186, 1.417138],
        ],
        cmatrix: [
        [0.549100, -0.119200, -0.036300],
        [-0.495100, 1.234200, 0.294800],
        [-0.091100, 0.172200, 0.719100],
        ],
    },
];

/// 从 LibRaw 解出的 rgb_cam 动态构造 Cam（不依赖机型表）。
/// 机型表里的 rgb_cam 本就来自 LibRaw（Canon 5D3/Fuji 等逐位核对一致），
/// 中间查表纯属冗余——没进表的机型（如 OM-5）会漏掉 ART 链导致颜色偏差。
pub fn cam_from_libraw(rgb_cam: &[[f32; 4]; 3], cmatrix: &[[f32; 4]; 3]) -> Cam {
    let m3 = |a: &[[f32; 4]; 3]| -> M3 {
        let mut o = [[0f64; 3]; 3];
        for i in 0..3 { for j in 0..3 { o[i][j] = a[i][j] as f64; } }
        o
    };
    Cam {
        model: "libraw",
        temp: 0.0,
        rgb_cam: m3(rgb_cam),
        cmatrix: m3(cmatrix),
    }
}

pub fn cam_for(make: &str, model: &str) -> Option<&'static Cam> {
    let mut key = String::with_capacity(make.len() + model.len() + 1);
    for c in make.chars().chain(std::iter::once(' ')).chain(model.chars()) {
        for l in c.to_lowercase() {
            key.push(l);
        }
    }
    let key = key.trim().to_string();
    // 换壳机：Hasselblad Lunar == Sony NEX-7（ART 按 NEX-7 标定）。
    let key2 = if key == "hasselblad lunar" { "sony nex-7".to_string() } else { key.clone() };
    let hit = CAMS.iter().find(|c| c.model == key)
        .or_else(|| CAMS_EXT.iter().find(|c| c.model == key))
        .or_else(|| CAMS_EXT.iter().find(|c| c.model == key2));
    if hit.is_none() && std::env::var_os("XSEE_ART_DEBUG").is_some() {
        eprintln!("art: no camera for {:?}", key);
    }
    hit
}

/// 每张照片的白平衡系数（rawler 的 as-shot 乘数，前三位 R/G/B）→
/// ART 的 pre_mul：归一到最大分量 = 1。
pub fn pre_mul_from_wb(wb: [f32; 4]) -> Option<[f32; 3]> {
    let m = [wb[0], wb[1], wb[2]];
    if m.iter().any(|v| *v <= 0.0 || !v.is_finite()) {
        return None;
    }
    let mx = m[0].max(m[1]).max(m[2]);
    Some([m[0] / mx, m[1] / mx, m[2] / mx])
}

/// ART 的图像统计白平衡（rawimage.cc get_colorsCoeff 的 cam_mul==-1 分支）：
/// 8×8 块采样，块内任一像素越过 [black+8, white-25] 就整块丢弃并扣计数；
/// 每通道输出「像素数 / 像素值和」= 平均值的倒数。
pub fn stat_wb(raw: &rawler::rawimage::RawImage) -> Option<[f64; 4]> {
    use rawler::rawimage::{RawImageData, RawPhotometricInterpretation};
    let d = match &raw.data {
        RawImageData::Integer(v) => v,
        _ => return None,
    };
    let cf = match &raw.photometric {
        RawPhotometricInterpretation::Cfa(c) => c,
        _ => return None,
    };
    let (w, h) = (raw.width, raw.height);
    if w == 0 || h == 0 || d.len() < w * h {
        return None;
    }
    let cfa = &cf.cfa;
    let w_ovr: Option<f32> = std::env::var("XSEE_STAT_W").ok().and_then(|s| s.parse().ok());
    let white = |c: usize| -> f32 {
        if let Some(w) = w_ovr {
            return w;
        }
        let v = &raw.whitelevel.0;
        *v.get(c.min(v.len().saturating_sub(1))).unwrap_or(&65535) as f32
    };
    let black = |c: usize| -> f32 {
        let v = &raw.blacklevel.levels;
        let idx = if v.len() <= 1 { 0 } else { c.min(v.len() - 1) };
        let r = &v[idx];
        if r.d == 0 {
            0.0
        } else {
            r.n as f32 / r.d as f32
        }
    };
    let color = |y: usize, x: usize| -> usize {
        (cfa.color_at(y % cfa.height, x % cfa.width) as usize).min(3)
    };
    let mut dsum = [0f64; 8];
    for py in 0..2 {
        for px in 0..2 {
            let c = color(py, px);
            let ny = if py == 0 { (h + 1) / 2 } else { h / 2 };
            let nx = if px == 0 { (w + 1) / 2 } else { w / 2 };
            dsum[c + 4] += (nx * ny) as f64;
        }
    }
    let mut row = 0;
    while row < h {
        let ymax = (row + 8).min(h);
        let mut col = 0;
        while col < w {
            let xmax = (col + 8).min(w);
            let mut sum = [0f64; 4];
            let mut skip = false;
            'blk: for y in row..ymax {
                for x in col..xmax {
                    let c = color(y, x);
                    let val = d[y * w + x] as f32;
                    if val > white(c) - 25.0 || val < black(c) + 8.0 {
                        skip = true;
                        break 'blk;
                    }
                    sum[c] += val as f64;
                }
            }
            if skip {
                let nx0 = (xmax - col + 1) / 2;
                let nx1 = (xmax - col) / 2;
                let ny0 = (ymax - row + 1) / 2;
                let ny1 = (ymax - row) / 2;
                dsum[color(row, col) + 4] -= (nx0 * ny0) as f64;
                dsum[color(row, col + 1) + 4] -= (nx1 * ny0) as f64;
                dsum[color(row + 1, col) + 4] -= (nx0 * ny1) as f64;
                dsum[color(row + 1, col + 1) + 4] -= (nx1 * ny1) as f64;
            } else {
                for c in 0..4 {
                    dsum[c] += sum[c];
                }
            }
            col += 8;
        }
        row += 8;
    }
    // ART rawimage.cc:328 —— 统计累加的是原始值，最后再统一扣掉黑电平
    for c in 0..4 {
        dsum[c] -= black(c) as f64 * dsum[c + 4];
    }
    let mut out = [0f64; 4];
    for c in 0..4 {
        if dsum[c] != 0.0 {
            out[c] = dsum[c + 4] / dsum[c];
        }
    }
    Some(out)
}

/// art_dcp.bin 里的一台机器：ColorMatrix1/2、ForwardMatrix1/2、HueSatMap。
pub struct DcpData {
    pub cm1: M3,
    pub cm2: M3,
    pub fm1: M3,
    pub fm2: M3,
    pub has_cm2: bool,
    pub has_fm: bool,
    pub has_hsm: bool,
    pub has_hsm2: bool,
    pub hsm_srgb_gamma: bool,
    pub t1: f32,
    pub t2: f32,
    pub hd: usize,
    pub sd: usize,
    pub vd: usize,
    pub hsm1: Vec<[f32; 3]>,
    pub hsm2: Vec<[f32; 3]>,
}

fn rd_u32(b: &[u8], o: &mut usize) -> u32 {
    let v = u32::from_le_bytes([b[*o], b[*o + 1], b[*o + 2], b[*o + 3]]);
    *o += 4;
    v
}

fn rd_f32(b: &[u8], o: &mut usize) -> f32 {
    let v = f32::from_le_bytes([b[*o], b[*o + 1], b[*o + 2], b[*o + 3]]);
    *o += 4;
    v
}

fn rd_m3(b: &[u8], o: &mut usize) -> M3 {
    let mut m = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            let v = f64::from_le_bytes([
                b[*o],
                b[*o + 1],
                b[*o + 2],
                b[*o + 3],
                b[*o + 4],
                b[*o + 5],
                b[*o + 6],
                b[*o + 7],
            ]);
            *o += 8;
            m[i][j] = v;
        }
    }
    m
}

static DCP_TABLE: OnceLock<Vec<(String, DcpData)>> = OnceLock::new();

fn dcp_table() -> &'static Vec<(String, DcpData)> {
    DCP_TABLE.get_or_init(|| {
        const BIN: &[u8] = include_bytes!("art_dcp.bin");
        let mut out = Vec::new();
        if BIN.len() < 12 || &BIN[0..4] != b"ARTD" {
            return out;
        }
        let mut o = 8;
        let n = rd_u32(BIN, &mut o);
        for _ in 0..n {
            let ml = rd_u32(BIN, &mut o) as usize;
            let model = String::from_utf8_lossy(&BIN[o..o + ml]).to_string();
            o += ml;
            let flags = rd_u32(BIN, &mut o);
            let t1 = rd_f32(BIN, &mut o);
            let t2 = rd_f32(BIN, &mut o);
            let cm1 = rd_m3(BIN, &mut o);
            let cm2 = rd_m3(BIN, &mut o);
            let fm1 = rd_m3(BIN, &mut o);
            let fm2 = rd_m3(BIN, &mut o);
            let hd = rd_u32(BIN, &mut o) as usize;
            let sd = rd_u32(BIN, &mut o) as usize;
            let vd = rd_u32(BIN, &mut o) as usize;
            let count = rd_u32(BIN, &mut o) as usize;
            let mut hsm1 = Vec::with_capacity(count);
            for _ in 0..count {
                let a = rd_f32(BIN, &mut o);
                let b = rd_f32(BIN, &mut o);
                let c = rd_f32(BIN, &mut o);
                hsm1.push([a, b, c]);
            }
            let mut hsm2 = Vec::with_capacity(count);
            for _ in 0..count {
                let a = rd_f32(BIN, &mut o);
                let b = rd_f32(BIN, &mut o);
                let c = rd_f32(BIN, &mut o);
                hsm2.push([a, b, c]);
            }
            out.push((
                model.to_lowercase(),
                DcpData {
                    cm1,
                    cm2,
                    fm1,
                    fm2,
                    has_cm2: flags & 1 != 0,
                    has_fm: flags & 2 != 0,
                    has_hsm: flags & 4 != 0,
                    has_hsm2: flags & 8 != 0,
                    hsm_srgb_gamma: flags & 16 != 0,
                    t1,
                    t2,
                    hd,
                    sd,
                    vd,
                    hsm1,
                    hsm2,
                },
            ));
        }
        out
    })
}

pub fn dcp_for(cam: &Cam) -> Option<&'static DcpData> {
    dcp_table()
        .iter()
        .find(|(m, _)| m == cam.model)
        .map(|(_, d)| d)
}

fn mix3(a: &M3, wa: f64, b: &M3, wb: f64) -> M3 {
    let mut r = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            r[i][j] = a[i][j] * wa + b[i][j] * wb;
        }
    }
    r
}

fn map_white_matrix(w1: [f64; 3], w2: [f64; 3]) -> M3 {
    // dcp.cc mapWhiteMatrix：线性 Bradford
    const MB: M3 = [
        [0.8951, 0.2664, -0.1614],
        [-0.7502, 1.7135, 0.0367],
        [0.0389, -0.0685, 1.0296],
    ];
    let a1 = mv3(&MB, w1);
    let a2 = mv3(&MB, w2);
    let c = |v: f64| v.max(0.0);
    let (x1, y1, z1) = (c(a1[0]), c(a1[1]), c(a1[2]));
    let (x2, y2, z2) = (c(a2[0]), c(a2[1]), c(a2[2]));
    let f = |a: f64, b: f64| {
        let r = if a > 0.0 { b / a } else { 10.0 };
        r.max(0.1).min(10.0)
    };
    let d = [[f(x1, x2), 0.0, 0.0], [0.0, f(y1, y2), 0.0], [0.0, 0.0, f(z1, z2)]];
    let mbi = inv3(&MB).unwrap();
    mul3(&mul3(&mbi, &d), &MB)
}

fn xyz_to_xy(v: [f64; 3]) -> [f64; 2] {
    let t = v[0] + v[1] + v[2];
    if t > 0.0 {
        [v[0] / t, v[1] / t]
    } else {
        [0.3457, 0.3585]
    }
}

fn xy_to_xyz(mut xy: [f64; 2]) -> [f64; 3] {
    xy[0] = xy[0].clamp(0.000001, 0.999999);
    xy[1] = xy[1].clamp(0.000001, 0.999999);
    let sum = xy[0] + xy[1];
    if sum > 0.999999 {
        let s = 0.999999 / sum;
        xy[0] *= s;
        xy[1] *= s;
    }
    [xy[0] / xy[1], 1.0, (1.0 - xy[0] - xy[1]) / xy[1]]
}

fn color_matrix_for(d: &DcpData, mix: f64, preferred: i32) -> M3 {
    let mut c1 = true;
    let mut c2 = d.has_cm2;
    if preferred == 1 && c1 {
        c2 = false;
    } else if preferred == 2 && c2 {
        c1 = false;
    }
    if c1 && c2 {
        if mix >= 1.0 {
            d.cm1
        } else if mix <= 0.0 {
            d.cm2
        } else {
            mix3(&d.cm1, mix, &d.cm2, 1.0 - mix)
        }
    } else if c1 {
        d.cm1
    } else {
        d.cm2
    }
}

fn neutral_to_xy(d: &DcpData, neutral: [f64; 3], preferred: i32, wbtemp: f64) -> [f64; 2] {
    let mut last = [0.3457, 0.3585];
    // findXyztoCamera 用当前色温混合双光源矩阵（dcp.cc）
    let mix = matrix_mix(d, wbtemp);
    for pass in 0..30 {
        let cm = color_matrix_for(d, mix, preferred);
        let inv = inv3(&cm).unwrap_or([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
        let next = xyz_to_xy(mv3(&inv, neutral));
        if (next[0] - last[0]).abs() + (next[1] - last[1]).abs() < 0.0000001 {
            return next;
        }
        if pass == 29 {
            return [(last[0] + next[0]) * 0.5, (last[1] + next[1]) * 0.5];
        }
        last = next;
    }
    last
}

/// ART 的矩阵混合权重：双 CM/FM 时按 1/T 插值（dcp.cc makeXyzCam）。
fn matrix_mix(d: &DcpData, wbtemp: f64) -> f64 {
    if !(d.has_cm2 || (d.has_fm && d.t2 > 0.0)) {
        return 1.0;
    }
    let lt = d.t1 < d.t2;
    let (t1, t2) = (d.t1 as f64, d.t2 as f64);
    if t2 <= 0.0 || t1 == t2 {
        return 1.0;
    }
    if lt {
        if wbtemp <= t1 {
            1.0
        } else if wbtemp >= t2 {
            0.0
        } else {
            let it = 1.0 / wbtemp;
            (it - 1.0 / t2) / (1.0 / t1 - 1.0 / t2)
        }
    } else if wbtemp >= t1 {
        1.0
    } else if wbtemp <= t2 {
        0.0
    } else {
        let it = 1.0 / wbtemp;
        (it - 1.0 / t2) / (1.0 / t1 - 1.0 / t2)
    }
}

/// 相机 RGB（白平衡后）→ XYZ：ART 的非 DCP 路径
/// （rawimagesource.cc:1550-1559，xyz_cam = xyz_sRGB × rgb_cam）。
pub fn make_xyz_cam(cam: &Cam) -> M3 {
    mul3(&XYZ_SRGB, &cam.rgb_cam)
}

/// DNG 的 AsShotNeutral：相机白平衡乘数的倒数归一到最大分量 = 1。
/// ART 主链的数据是 unity 白平衡（白点 = [1,1,1]），as-shot 白点由 DCP
/// 的 neutral 承担（dcp.cc makeXyzCam 里的 neutral 同一个量）。
pub fn as_shot_neutral(pre_mul: [f32; 3]) -> [f64; 3] {
    if pre_mul.iter().any(|v| !(*v > 0.0)) {
        return [1.0, 1.0, 1.0];
    }
    let inv = [
        1.0 / pre_mul[0] as f64,
        1.0 / pre_mul[1] as f64,
        1.0 / pre_mul[2] as f64,
    ];
    let mx = inv[0].max(inv[1]).max(inv[2]);
    [inv[0] / mx, inv[1] / mx, inv[2] / mx]
}

/// ART dcp.cc makeXyzCam：相机 RGB（unity 白平衡）→ XYZ（D50）。
/// `neutral` 是这张照片的 AsShotNeutral（见 [`as_shot_neutral`]），
/// 迭代求出它的白点 xy，再按 ColorMatrix/ForwardMatrix 建矩阵。
pub fn make_xyz_cam_dcp(cam: &Cam, d: &DcpData, use_fwd_matrix: bool, neutral: [f64; 3]) -> M3 {
    let wbtemp = cam.temp as f64;
    let white_xy = neutral_to_xy(d, neutral, 0, wbtemp);
    let white_xyz = xy_to_xyz(white_xy);
    let mix = matrix_mix(d, wbtemp);
    let color_matrix = color_matrix_for(d, mix, 0);

    let fm2_ok = d.fm2.iter().flatten().any(|v| *v != 0.0);
    let cam_xyz = if use_fwd_matrix && d.has_fm {
        // dng_color_spec::SetWhiteXY：Fwd 优先于 CM
        let fwd = if fm2_ok {
            if mix >= 1.0 {
                d.fm1
            } else if mix <= 0.0 {
                d.fm2
            } else {
                mix3(&d.fm1, mix, &d.fm2, 1.0 - mix)
            }
        } else {
            d.fm1
        };
        let cw = mv3(&color_matrix, white_xyz);
        let wd = [[cw[0], 0.0, 0.0], [0.0, cw[1], 0.0], [0.0, 0.0, cw[2]]];
        let t = mul3(&fwd, &inv3(&wd).unwrap_or([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]));
        inv3(&t).unwrap_or(t)
    } else {
        let d50 = [0.3457, 0.3585, 0.2958];
        mul3(&color_matrix, &map_white_matrix(d50, white_xyz))
    };

    // cam_xyz 是 XYZ→Camera；经 sRGB 矩阵换成 camera→sRGB 后行归一，
    // 取逆再乘回 sRGB→XYZ 得到需要的 Camera→XYZ（dcp.cc 收尾段）。
    let mut cam_rgb = mul3(&cam_xyz, &XYZ_SRGB);
    for row in cam_rgb.iter_mut() {
        let s = row[0] + row[1] + row[2];
        if s.abs() > 1e-12 {
            for v in row.iter_mut() {
                *v /= s;
            }
        }
    }
    let rgb_cam = inv3(&cam_rgb).unwrap_or(XYZ_SRGB);
    mul3(&XYZ_SRGB, &rgb_cam)
}

/// HueSatMap 插值表（dcp.cc makeHueSatMap）。
pub fn make_hue_sat_map(cam: &Cam, d: &DcpData) -> Vec<[f32; 3]> {
    if !d.has_hsm {
        return Vec::new();
    }
    if !d.has_hsm2 || d.t2 <= 0.0 || d.t1 <= 0.0 || d.t1 == d.t2 {
        return d.hsm1.clone();
    }
    let reverse = d.t1 > d.t2;
    let t1 = if reverse { d.t2 } else { d.t1 } as f64;
    let t2 = if reverse { d.t1 } else { d.t2 } as f64;
    let wt = cam.temp as f64;
    let mut mix = if wt <= t1 {
        1.0
    } else if wt >= t2 {
        0.0
    } else {
        let it = 1.0 / wt;
        (it - 1.0 / t2) / (1.0 / t1 - 1.0 / t2)
    };
    if reverse {
        mix = 1.0 - mix;
    }
    if mix >= 1.0 {
        return d.hsm1.clone();
    }
    if mix <= 0.0 {
        return d.hsm2.clone();
    }
    let w1 = mix as f32;
    let w2 = 1.0 - w1;
    d.hsm1
        .iter()
        .zip(d.hsm2.iter())
        .map(|(a, b)| {
            [
                hue_interpolate(w1, a[0], w2, b[0]),
                w1 * a[1] + w2 * b[1],
                w1 * a[2] + w2 * b[2],
            ]
        })
        .collect()
}

fn wrap_360(x: f32) -> f32 {
    // dcp.cc 的 wrap_360 对 |x| < 360 原样返回（负的 hue_shift 保留负号），
    // 绕成 0..360 会让 hue_interpolate 误走 360° 分支，色相整圈偏掉。
    if x.abs() < 360.0 {
        x
    } else {
        x % 360.0
    }
}

fn hue_interpolate(mut f0: f32, mut hue0: f32, mut f1: f32, mut hue1: f32) -> f32 {
    let mut h1 = wrap_360(hue0);
    let mut h2 = wrap_360(hue1);
    let mut d = h2 - h1;
    if h1 > h2 {
        std::mem::swap(&mut h1, &mut h2);
        std::mem::swap(&mut f0, &mut f1);
        d = -d;
    }
    if d > 180.0 {
        h1 += 360.0;
        (f0 * f1 * h1 + f1 * (h2 - h1)) % 360.0
    } else {
        f0 * h1 + f1 * h2
    }
}

pub fn rgb2hsvdcp(r: f32, g: f32, b: f32) -> Option<(f32, f32, f32)> {
    let vmin = r.min(g).min(b);
    if vmin < 0.0 {
        return None;
    }
    let vmax = r.max(g).max(b);
    let del = vmax - vmin;
    let v = vmax;
    if del.abs() < 0.00001 {
        return Some((0.0, 0.0, v));
    }
    let s = del / vmax;
    let mut h = if r == vmax {
        (g - b) / del
    } else if g == vmax {
        2.0 + (b - r) / del
    } else {
        4.0 + (r - g) / del
    };
    if h < 0.0 {
        h += 6.0;
    } else if h > 6.0 {
        h -= 6.0;
    }
    Some((h, s, v))
}

pub fn hsv2rgbdcp(h: f32, s: f32, v: f32) -> (f32, f32, f32) {
    let sector = h as i32;
    let f = h - sector as f32;
    let vs = v * s;
    let p = v - vs;
    let q = v - f * vs;
    let t = p + v - q;
    match sector {
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        5 => (v, p, q),
        _ => (v, t, p),
    }
}

/// DCPProfile::hsdApply（0..1 域）。
pub fn hsd_apply(d: &DcpData, table: &[[f32; 3]], h: &mut f32, s: &mut f32, v: &mut f32) {
    let h_scale = if d.vd < 2 {
        d.hd as f32 / 6.0
    } else {
        d.hd as f32 / 6.0
    };
    let s_scale = (d.sd - 1) as f32;
    let v_scale = (d.vd - 1) as f32;
    let max_hue0 = d.hd - 1;
    let max_sat0 = d.sd - 2;
    let max_val0 = d.vd - 2;
    let hue_step = d.sd;
    let val_step = d.hd * hue_step;

    let mut hue_shift;
    let mut sat_scale;
    let mut val_scale;
    let mut v_enc = *v;

    if d.vd < 2 {
        let h_scaled = *h * h_scale;
        let s_scaled = *s * s_scale;
        let mut hi0 = (h_scaled as i32).max(0) as usize;
        let si0 = (s_scaled as i32).clamp(0, max_sat0 as i32) as usize;
        let mut hi1 = hi0 + 1;
        if hi0 >= max_hue0 {
            hi0 = max_hue0;
            hi1 = 0;
        }
        let hf1 = h_scaled - hi0 as f32;
        let sf1 = s_scaled - si0 as f32;
        let hf0 = 1.0 - hf1;
        let sf0 = 1.0 - sf1;
        let e00 = hi0 * hue_step + si0;
        let e01 =
            (e00 as isize + (hi1 as isize - hi0 as isize) * hue_step as isize) as usize;
        let hs0 = hue_interpolate(hf0, table[e00][0], hf1, table[e01][0]);
        let ss0 = hf0 * table[e00][1] + hf1 * table[e01][1];
        let vs0 = hf0 * table[e00][2] + hf1 * table[e01][2];
        let hs1 = hue_interpolate(hf0, table[e00 + 1][0], hf1, table[e01 + 1][0]);
        let ss1 = hf0 * table[e00 + 1][1] + hf1 * table[e01 + 1][1];
        let vs1 = hf0 * table[e00 + 1][2] + hf1 * table[e01 + 1][2];
        hue_shift = hue_interpolate(sf0, hs0, sf1, hs1);
        sat_scale = sf0 * ss0 + sf1 * ss1;
        val_scale = sf0 * vs0 + sf1 * vs1;
    } else {
        let h_scaled = *h * h_scale;
        let s_scaled = *s * s_scale;
        if d.hsm_srgb_gamma {
            v_enc = gamma2(*v);
        }
        let v_scaled = v_enc * v_scale;
        let mut hi0 = h_scaled as i32;
        let si0 = (s_scaled as i32).clamp(0, max_sat0 as i32) as usize;
        let vi0 = (v_scaled as i32).clamp(0, max_val0 as i32) as usize;
        let hi0u;
        let mut hi1 = hi0 + 1;
        if hi0 >= max_hue0 as i32 {
            hi0 = max_hue0 as i32;
            hi1 = 0;
        }
        hi0u = hi0 as usize;
        let hf1 = h_scaled - hi0 as f32;
        let sf1 = s_scaled - si0 as f32;
        let vf1 = v_scaled - vi0 as f32;
        let hf0 = 1.0 - hf1;
        let sf0 = 1.0 - sf1;
        let vf0 = 1.0 - vf1;
        let e00 = vi0 * val_step + hi0u * hue_step + si0;
        let e01 = (e00 as isize + (hi1 as isize - hi0u as isize) * hue_step as isize) as usize;
        let e10 = e00 + val_step;
        let e11 = e01 + val_step;
        let h00 = hue_interpolate(hf0, table[e00][0], hf1, table[e01][0]);
        let h10 = hue_interpolate(hf0, table[e10][0], hf1, table[e11][0]);
        let hs0 = hue_interpolate(vf0, h00, vf1, h10);
        let s00 = hf0 * table[e00][1] + hf1 * table[e01][1];
        let s10 = hf0 * table[e10][1] + hf1 * table[e11][1];
        let ss0 = vf0 * s00 + vf1 * s10;
        let v00 = hf0 * table[e00][2] + hf1 * table[e01][2];
        let v10 = hf0 * table[e10][2] + hf1 * table[e11][2];
        let vs0 = vf0 * v00 + vf1 * v10;
        let h01 = hue_interpolate(hf0, table[e00 + 1][0], hf1, table[e01 + 1][0]);
        let h11 = hue_interpolate(hf0, table[e10 + 1][0], hf1, table[e11 + 1][0]);
        let hs1 = hue_interpolate(vf0, h01, vf1, h11);
        let s01 = hf0 * table[e00 + 1][1] + hf1 * table[e01 + 1][1];
        let s11 = hf0 * table[e10 + 1][1] + hf1 * table[e11 + 1][1];
        let ss1 = vf0 * s01 + vf1 * s11;
        let v01 = hf0 * table[e00 + 1][2] + hf1 * table[e01 + 1][2];
        let v11 = hf0 * table[e10 + 1][2] + hf1 * table[e11 + 1][2];
        let vs1 = vf0 * v01 + vf1 * v11;
        hue_shift = hue_interpolate(sf0, hs0, sf1, hs1);
        sat_scale = sf0 * ss0 + sf1 * ss1;
        val_scale = sf0 * vs0 + sf1 * vs1;
    }
    hue_shift *= 6.0 / 360.0;
    *h += hue_shift;
    *s *= sat_scale;
    if d.hsm_srgb_gamma {
        *v = igamma2(v_enc * val_scale);
    } else {
        *v *= val_scale;
    }
}

fn gamma2(x: f32) -> f32 {
    if x <= 0.003040 {
        x * 12.92310
    } else {
        1.055 * (x.ln() / 2.4).exp() - 0.055
    }
}

fn igamma2(x: f32) -> f32 {
    if x <= 0.039286 {
        x / 12.92310
    } else {
        (((x + 0.055) / 1.055).ln() * 2.4).exp()
    }
}

fn gamma2_d(x: f64) -> f64 {
    if x <= 0.003040 {
        x * 12.92310
    } else {
        1.055 * (x.ln() / 2.4).exp() - 0.055
    }
}

fn igamma2_d(x: f64) -> f64 {
    if x <= 0.039286 {
        x / 12.92310
    } else {
        (((x + 0.055) / 1.055).ln() * 2.4).exp()
    }
}

/// ART Color::gammatab_srgb / igammatab_srgb：65536 项 float 表（clip=0）。
fn gamtab() -> &'static (Vec<f32>, Vec<f32>) {
    static T: OnceLock<(Vec<f32>, Vec<f32>)> = OnceLock::new();
    T.get_or_init(|| {
        let mut g = vec![0f32; 65536];
        let mut ig = vec![0f32; 65536];
        for i in 0..65536 {
            let x = i as f64 / 65535.0;
            g[i] = (gamma2_d(x) as f32) * 65535.0;
            ig[i] = (igamma2_d(x) as f32) * 65535.0;
        }
        (g, ig)
    })
}

/// LUTf 的 float 索引（clip=0）：截断起点 + 线性插值，两端按 maxs 处理。
fn lut_float(lut: &[f32], index: f64) -> f32 {
    let maxs = lut.len() - 2;
    let idx = if index < 0.0 || index.is_nan() {
        0
    } else if index > maxs as f64 {
        maxs
    } else {
        index as usize
    };
    let diff = index - idx as f64;
    let p1 = lut[idx];
    let p2 = lut[idx + 1] - p1;
    (p1 as f64 + p2 as f64 * diff) as f32
}

// ---------------------------------------------------------------- 曲线

const DCT_LINEAR: f64 = 0.0;
const DCT_SPLINE: f64 = 1.0;
const DCT_CATMULLROM: f64 = 4.0;

/// ART DiagonalCurve 的三种形状（查看链只用到 Linear / Spline / CatmullRom）。
pub enum Curve {
    Empty,
    Linear(Vec<f64>, Vec<f64>),
    Spline(Vec<f64>, Vec<f64>, Vec<f64>),
    Catmull(Vec<f64>, Vec<f64>),
}

fn catmull_rom_tj(ti: f64, xi: f64, yi: f64, xj: f64, yj: f64) -> f64 {
    const ALPHA: f64 = 0.375;
    ((xj - xi).powi(2) + (yj - yi).powi(2)).sqrt().powf(ALPHA) + ti
}

fn catmull_rom_spline(
    n_points: usize,
    p0: (f64, f64),
    p1: (f64, f64),
    p2: (f64, f64),
    p3: (f64, f64),
    res: &mut Vec<(f64, f64)>,
) {
    let t0 = 0.0;
    let t1 = catmull_rom_tj(t0, p0.0, p0.1, p1.0, p1.1);
    let t2 = catmull_rom_tj(t1, p1.0, p1.1, p2.0, p2.1);
    let t3 = catmull_rom_tj(t2, p2.0, p2.1, p3.0, p3.1);
    let space = (t2 - t1) / n_points as f64;
    res.push((p1.0, p1.1));
    if p1.1 == p2.1 && (p1.1 == 0.0 || p1.1 == 1.0) {
        for i in 1..n_points.saturating_sub(1) {
            let t = p1.0 + space * i as f64;
            if t >= p2.0 {
                break;
            }
            res.push((t, p1.1));
        }
    } else {
        for i in 1..n_points.saturating_sub(1) {
            let t = t1 + space * i as f64;
            let (c, d) = ((t1 - t) / (t1 - t0), (t - t0) / (t1 - t0));
            let a1 = (c * p0.0 + d * p1.0, c * p0.1 + d * p1.1);
            let (c, d) = ((t2 - t) / (t2 - t1), (t - t1) / (t2 - t1));
            let a2 = (c * p1.0 + d * p2.0, c * p1.1 + d * p2.1);
            let (c, d) = ((t3 - t) / (t3 - t2), (t - t2) / (t3 - t2));
            let a3 = (c * p2.0 + d * p3.0, c * p2.1 + d * p3.1);
            let (c, d) = ((t2 - t) / (t2 - t0), (t - t0) / (t2 - t0));
            let b1 = (c * a1.0 + d * a2.0, c * a1.1 + d * a2.1);
            let (c, d) = ((t3 - t) / (t3 - t1), (t - t1) / (t3 - t1));
            let b2 = (c * a2.0 + d * a3.0, c * a2.1 + d * a3.1);
            let (c, d) = ((t2 - t) / (t2 - t1), (t - t1) / (t2 - t1));
            res.push((c * b1.0 + d * b2.0, c * b1.1 + d * b2.1));
        }
    }
    res.push((p2.0, p2.1));
}

fn catmull_rom_reflect(px: f64, py: f64, cx: f64, cy: f64) -> (f64, f64) {
    const EPSILON: f64 = 1e-5;
    let dx = px - cx;
    let dy = py - cy;
    let rx = cx - dx * 0.01;
    let ry = if dx > EPSILON {
        (dy / dx) * (rx - cx) + cy
    } else {
        cy
    };
    (rx, ry)
}

fn catmull_rom_chain(n_points: usize, x: &[f64], y: &[f64]) -> Vec<(f64, f64)> {
    let n_cp = x.len();
    let first = catmull_rom_reflect(x[1], y[1], x[0], y[0]);
    let last = catmull_rom_reflect(x[n_cp - 2], y[n_cp - 2], x[n_cp - 1], y[n_cp - 1]);
    let segments = n_cp - 1;
    let mut res = Vec::with_capacity(n_points + segments);
    for i in 0..segments {
        let n = ((n_points as f64 * (x[i + 1] - x[i]) + 0.5) as i32).max(2) as usize;
        let p0 = if i == 0 { first } else { (x[i - 1], y[i - 1]) };
        let p3 = if i == segments - 1 {
            last
        } else {
            (x[i + 2], y[i + 2])
        };
        catmull_rom_spline(n, p0, (x[i], y[i]), (x[i + 1], y[i + 1]), p3, &mut res);
    }
    res
}

impl Curve {
    pub fn from_points(p: &[f64], poly_pn: usize) -> Curve {
        let ppn = poly_pn.min(65500);
        if p.len() < 3 {
            return Curve::Empty;
        }
        let kind = p[0];
        if kind == DCT_CATMULLROM || kind == DCT_SPLINE || kind == DCT_LINEAR {
            let n = (p.len() - 1) / 2;
            let mut x: Vec<f64> = (0..n).map(|i| p[1 + 2 * i]).collect();
            let y: Vec<f64> = (0..n).map(|i| p[2 + 2 * i]).collect();
            let mut identity = true;
            for i in 0..n {
                if (x[i] - y[i]).abs() >= 0.000009 {
                    identity = false;
                }
            }
            if x[0] != 0.0 || x[n - 1] != 1.0 {
                identity = false;
            }
            if x[0] == 0.0 && x[1] == 0.0 {
                x[1] = 0.01;
            }
            if x[0] == 1.0 && x[1] == 1.0 {
                x[0] = 0.99;
            }
            if identity {
                return Curve::Empty;
            }
            if kind == DCT_SPLINE && n > 2 {
                let mut ypp = vec![0.0; n];
                let mut u = vec![0.0; n];
                for i in 1..n - 1 {
                    let sig = (x[i] - x[i - 1]) / (x[i + 1] - x[i - 1]);
                    let pp = sig * ypp[i - 1] + 2.0;
                    ypp[i] = (sig - 1.0) / pp;
                    u[i] = ((y[i + 1] - y[i]) / (x[i + 1] - x[i])
                        - (y[i] - y[i - 1]) / (x[i] - x[i - 1]))
                        * 6.0
                        / (x[i + 1] - x[i - 1])
                        - sig * u[i - 1];
                    u[i] /= pp;
                }
                ypp[n - 1] = 0.0;
                for k in (0..n - 1).rev() {
                    ypp[k] = ypp[k] * ypp[k + 1] + u[k];
                }
                Curve::Spline(x, y, ypp)
            } else if kind == DCT_CATMULLROM && n > 2 {
                let n_points = (ppn * 65).max(65000);
                let poly = catmull_rom_chain(n_points, &x, &y);
                Curve::Catmull(
                    poly.iter().map(|p| p.0).collect(),
                    poly.iter().map(|p| p.1).collect(),
                )
            } else {
                Curve::Linear(x, y)
            }
        } else {
            Curve::Empty
        }
    }

    pub fn get_val(&self, t: f64) -> f64 {
        match self {
            Curve::Empty => t,
            Curve::Linear(x, y) | Curve::Spline(x, y, _) => {
                let n = x.len();
                if t > x[n - 1] {
                    return y[n - 1];
                }
                if t < x[0] {
                    return y[0];
                }
                let (mut lo, mut hi) = (0usize, n - 1);
                while hi > 1 + lo {
                    let k = (hi + lo) / 2;
                    if x[k] > t {
                        hi = k;
                    } else {
                        lo = k;
                    }
                }
                let h = x[hi] - x[lo];
                if h == 0.0 {
                    return y[lo];
                }
                if let Curve::Linear(..) = self {
                    y[lo] + (t - x[lo]) * (y[hi] - y[lo]) / h
                } else if let Curve::Spline(_, _, ypp) = self {
                    let a = (x[hi] - t) / h;
                    let b = (t - x[lo]) / h;
                    let r = a * y[lo]
                        + b * y[hi]
                        + ((a * a * a - a) * ypp[lo] + (b * b * b - b) * ypp[hi]) * h * h
                            / 6.0;
                    // ART 的 CLIPD 只夹下限
                    r.max(0.0)
                } else {
                    0.0
                }
            }
            Curve::Catmull(px, py) => {
                let mut d = px.partition_point(|&v| v < t);
                if d >= px.len() {
                    return py.last().unwrap().max(0.0);
                }
                if d + 1 < px.len() && t - px[d] > px[d + 1] - t {
                    d += 1;
                }
                py[d].max(0.0)
            }
        }
    }
}

/// iptonecurve.cc 的 adjust：在 sRGB 编码域重采样成 CatmullRom 曲线。
pub fn adjust(c: &[f64]) -> Vec<f64> {
    if c.len() < 3 {
        return vec![DCT_CATMULLROM, 0.0, 0.0, 1.0, 1.0];
    }
    let add_c = c[0] == DCT_CATMULLROM || c[0] == DCT_SPLINE;
    let curve = Curve::from_points(c, 1000);
    let (gt, igt) = gamtab();
    let mut pts: Vec<(f64, f64)> = Vec::with_capacity(40);
    let mut sample = |x: f64, pts: &mut Vec<(f64, f64)>| {
        let v = lut_float(gt, x * 65535.0) as f64 / 65535.0;
        let y = curve.get_val(v);
        let y = lut_float(igt, y * 65535.0) as f64 / 65535.0;
        pts.push((x, y));
    };
    for i in 0..25 {
        sample(i as f64 / 100.0, &mut pts);
    }
    let mut i = 25;
    let mut j = 2;
    while i < 100 {
        sample(i as f64 / 100.0, &mut pts);
        i += j;
        j *= 2;
    }
    if add_c {
        let n = (c.len() - 1) / 2;
        for k in 0..n {
            sample(c[2 * k + 1], &mut pts);
        }
    } else {
        let y = curve.get_val(1.0);
        let y = lut_float(igt, y * 65535.0) as f64 / 65535.0;
        pts.push((1.0, y));
    }
    // std::map 语义：同键后写覆盖；按 x 排序后保留每个键的最后一次
    pts.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut uniq: Vec<(f64, f64)> = Vec::with_capacity(pts.len());
    for (x, y) in pts {
        if let Some(last) = uniq.last_mut() {
            if last.0 == x {
                last.1 = y;
                continue;
            }
        }
        uniq.push((x, y));
    }
    let mut out = Vec::with_capacity(1 + uniq.len() * 2);
    out.push(DCT_CATMULLROM);
    for (x, y) in uniq {
        out.push(x);
        out.push(y);
    }
    out
}

/// 65536 项色调 LUT（ToneCurve::Set + setLutVal 的常用分支）。
pub struct ToneLut {
    lut: Vec<f32>,
}

impl ToneLut {
    pub fn new(curve: &Curve) -> ToneLut {
        let mut lut = vec![0.0f32; 65536];
        match curve {
            Curve::Empty => {
                for (i, v) in lut.iter_mut().enumerate() {
                    *v = i as f32;
                }
            }
            _ => {
                for (i, v) in lut.iter_mut().enumerate() {
                    *v = (curve.get_val(i as f64 / 65535.0) as f32) * 65535.0;
                }
            }
        }
        ToneLut { lut }
    }

    #[inline]
    pub fn at(&self, v: f32) -> f32 {
        if v <= 0.0 {
            return self.lut[0];
        }
        if v >= 65534.0 {
            return self.lut[65535];
        }
        let i = v as usize;
        let f = v - i as f32;
        let a = self.lut[i];
        a + (self.lut[i + 1] - a) * f
    }
}

// ---------------------------------------------------------------- JzAzBz

// ART color.cc:64-78 的 PQ 是 JzAzBz 论文版（指数 134.034375/6.27739、1.7 倍
// 标准 ST2084 的 m2），不是标准 PQ；输入按 nits 直接 1e-4 折算。
fn pq(x: f32) -> f32 {
    let x = x.max(1e-10);
    let xx = (x * 1e-4).powf(0.1593017578125);
    ((0.8359375 + 18.8515625 * xx) / (1.0 + 18.6875 * xx)).powf(134.034375)
}

fn pq_inv(x: f32) -> f32 {
    let x = x.max(1e-10);
    let xx = x.powf(7.460772656268214e-3);
    1e4 * ((0.8359375 - xx) / (18.6875 * xx - 18.8515625)).powf(6.277394636015326)
}

struct JzTables {
    pq: Vec<f32>,
    pq_inv: Vec<f32>,
}

static JZ: OnceLock<JzTables> = OnceLock::new();

fn jz() -> &'static JzTables {
    JZ.get_or_init(|| {
        let mut enc = vec![0.0f32; 65536];
        let mut dec = vec![0.0f32; 65536];
        for i in 0..65536 {
            let x = i as f32 / 65535.0;
            enc[i] = pq(x);
            dec[i] = pq_inv(0.04 * x);
        }
        JzTables {
            pq: enc,
            pq_inv: dec,
        }
    })
}

#[inline]
fn get_pq(x: f32) -> f32 {
    if (0.0..=1.0).contains(&x) {
        let t = jz();
        let v = x * 65535.0;
        let i = v as usize;
        if i >= 65535 {
            t.pq[65535]
        } else {
            let f = v - i as f32;
            t.pq[i] + (t.pq[i + 1] - t.pq[i]) * f
        }
    } else {
        pq(x)
    }
}

#[inline]
fn get_pq_inv(x: f32) -> f32 {
    const MAX: f32 = 0.04;
    if (0.0..=MAX).contains(&x) {
        let t = jz();
        let v = x * (65535.0 / MAX);
        let i = v as usize;
        if i >= 65535 {
            t.pq_inv[65535]
        } else {
            let f = v - i as f32;
            t.pq_inv[i] + (t.pq_inv[i + 1] - t.pq_inv[i]) * f
        }
    } else {
        pq_inv(x)
    }
}

const D50_D65: [[f32; 3]; 3] = [
    [0.9555766, -0.0230393, 0.0631636],
    [-0.0282895, 1.0099416, 0.0210077],
    [0.0122982, -0.0204830, 1.3299098],
];

// ART color.cc 的 XYZ_D65_to_D50 硬编码矩阵（不是 D50→D65 的逆）
const D65_D50: [[f32; 3]; 3] = [
    [1.0478112, 0.0228866, -0.0501270],
    [0.0295424, 0.9904844, -0.0170491],
    [-0.0092345, 0.0150436, 0.7521316],
];

fn xyz2jzazbz(mut x: f32, mut y: f32, mut z: f32) -> (f32, f32, f32) {
    let (nx, ny, nz) = (
        D50_D65[0][0] * x + D50_D65[0][1] * y + D50_D65[0][2] * z,
        D50_D65[1][0] * x + D50_D65[1][1] * y + D50_D65[1][2] * z,
        D50_D65[2][0] * x + D50_D65[2][1] * y + D50_D65[2][2] * z,
    );
    x = nx;
    y = ny;
    z = nz;
    let lp = get_pq(0.674207838 * x + 0.382799340 * y - 0.047570458 * z);
    let mp = get_pq(0.149284160 * x + 0.739628340 * y + 0.083327300 * z);
    let sp = get_pq(0.070941080 * x + 0.174768000 * y + 0.670970020 * z);
    let iz = 0.5 * (lp + mp);
    let az = 3.524000 * lp - 4.066708 * mp + 0.542708 * sp;
    let bz = 0.199076 * lp + 1.096799 * mp - 1.295875 * sp;
    let jz = (0.44 * iz) / (1.0 - 0.56 * iz) - 1.6295499532821566e-11;
    (jz, az, bz)
}

fn jzazbz2xyz(jz: f32, az: f32, bz: f32) -> (f32, f32, f32) {
    let jz = jz + 1.6295499532821566e-11;
    let iz = jz / (0.44 + 0.56 * jz);
    let l = get_pq_inv(iz + 1.386050432715393e-1 * az + 5.804731615611869e-2 * bz);
    let m = get_pq_inv(iz - 1.386050432715393e-1 * az - 5.804731615611891e-2 * bz);
    let s = get_pq_inv(iz - 9.601924202631895e-2 * az - 8.118918960560390e-1 * bz);
    let x = 1.661373055774069 * l - 9.145230923250668e-1 * m + 2.313620767186147e-1 * s;
    let y = -3.250758740427037e-1 * l + 1.571847038366936 * m - 2.182538318672940e-1 * s;
    let z = -9.098281098284756e-2 * l - 3.127282905230740e-1 * m + 1.522766561305260 * s;
    let m2 = &D65_D50;
    (
        m2[0][0] * x + m2[0][1] * y + m2[0][2] * z,
        m2[1][0] * x + m2[1][1] * y + m2[1][2] * z,
        m2[2][0] * x + m2[2][1] * y + m2[2][2] * z,
    )
}

pub fn rgb2jzczhz(r: f32, g: f32, b: f32, ws: &[[f32; 3]; 3]) -> (f32, f32, f32) {
    let x = ws[0][0] * r + ws[0][1] * g + ws[0][2] * b;
    let y = ws[1][0] * r + ws[1][1] * g + ws[1][2] * b;
    let z = ws[2][0] * r + ws[2][1] * g + ws[2][2] * b;
    let (j, az, bz) = xyz2jzazbz(x, y, z);
    (j, (bz * bz + az * az).sqrt(), bz.atan2(az))
}

pub fn jzczhz2rgb(j: f32, c: f32, h: f32, iws: &[[f32; 3]; 3]) -> (f32, f32, f32) {
    let az = c * h.cos();
    let bz = c * h.sin();
    let (x, y, z) = jzazbz2xyz(j, az, bz);
    (
        iws[0][0] * x + iws[0][1] * y + iws[0][2] * z,
        iws[1][0] * x + iws[1][1] * y + iws[1][2] * z,
        iws[2][0] * x + iws[2][1] * y + iws[2][2] * z,
    )
}

fn filmlike_tone(r: &mut f32, g: &mut f32, b: &mut f32, l: f32) {
    let r_ = if *r > l { l } else { *r };
    let b_ = if *b > l { l } else { *b };
    let den = *r - *b;
    let g_ = if den.abs() < 1e-12 {
        *g
    } else {
        b_ + (r_ - b_) * (*g - *b) / den
    };
    *r = r_;
    *g = g_;
    *b = b_;
}

pub fn filmlike_clip(r: &mut f32, g: &mut f32, b: &mut f32, lmax: f32) {
    let l = lmax;
    if *r >= *g {
        if *g > *b {
            filmlike_tone(r, g, b, l);
        } else if *b > *r {
            filmlike_tone(b, r, g, l);
        } else if *b > *g {
            filmlike_tone(r, b, g, l);
        } else {
            *r = (*r).min(l);
            *g = (*g).min(l);
            *b = *g;
        }
    } else if *r >= *b {
        filmlike_tone(g, r, b, l);
    } else if *b > *g {
        filmlike_tone(b, g, r, l);
    } else {
        filmlike_tone(g, b, r, l);
    }
}

// ---------------------------------------------------------------- NeutralToneCurve

pub struct Neutral {
    ws: [[f32; 3]; 3],
    iws: [[f32; 3]; 3],
    to_out: [[f32; 3]; 3],
    to_work: [[f32; 3]; 3],
    rhue: f32,
    bhue: f32,
    yhue: f32,
    rrange: f32,
    brange: f32,
    yrange: f32,
    lut: ToneLut,
}

impl Neutral {
    pub fn new(curve_points: &[f64]) -> Option<Neutral> {
        let curve = Curve::from_points(curve_points, 1000);
        // 矩阵名是"目标_源"：XYZ_REC2020 = Rec2020→XYZ、REC2020_XYZ = XYZ→Rec2020、
        // SRGB_XYZ = XYZ→sRGB。ART 的 ws=workingSpaceMatrix(Rec2020)、
        // to_out=dot_product(iom, work)（work=Rec2020→XYZ、iom=XYZ→输出）。
        let ws = m3f(&XYZ_REC2020);
        let iws = m3f(&REC2020_XYZ);
        // om = RTv2_sRGB.icc 的 rXYZ/gXYZ/bXYZ（实测读出，D50）；ART 的
        // to_out = inverse(om)·work、to_work = iwork·om
        let iom = inv3(&RTv2_OM).unwrap();
        let to_out = m3f(&mul3(&iom, &XYZ_REC2020));
        let to_work = m3f(&mul3(&REC2020_XYZ, &RTv2_OM));
        let hws = m3f(&XYZ_REC2020);
        let (_, _, rhue) = rgb2jzczhz(1.0, 0.0, 0.0, &hws);
        let (_, _, bhue) = rgb2jzczhz(0.0, 0.0, 1.0, &hws);
        let (_, _, yhue) = rgb2jzczhz(1.0, 1.0, 0.0, &hws);
        let (_, _, ohue) = rgb2jzczhz(1.0, 0.5, 0.0, &hws);
        let yrange = (ohue - yhue).abs() * 0.8;
        let rrange = (ohue - rhue).abs();
        Some(Neutral {
            ws,
            iws,
            to_out,
            to_work,
            rhue,
            bhue,
            yhue,
            rrange,
            brange: rrange,
            yrange,
            lut: ToneLut::new(&curve),
        })
    }

    #[inline]
    fn mv(m: &[[f32; 3]; 3], r: f32, g: f32, b: f32) -> (f32, f32, f32) {
        (
            m[0][0] * r + m[0][1] * g + m[0][2] * b,
            m[1][0] * r + m[1][1] * g + m[1][2] * b,
            m[2][0] * r + m[2][1] * g + m[2][2] * b,
        )
    }

    /// NeutralToneCurve::BatchApply，0..1 域、单像素。
    #[inline]
    pub fn apply_px(&self, mut r: f32, mut g: f32, mut b: f32) -> (f32, f32, f32) {
        const DL: [f32; 3] = [1.1, 1.2, 1.5];
        const TH: [f32; 3] = [0.85, 0.75, 0.95];
        let scale = |l: f32, t: f32| (1.0 - t) / (l - 1.0).sqrt();
        let s = [scale(DL[0], TH[0]), scale(DL[1], TH[1]), scale(DL[2], TH[2])];
        let compr = |x: f32, i: usize| {
            s[i] * (x - TH[i] + s[i] * s[i] / 4.0).sqrt() - s[i] * (s[i] * s[i] / 4.0).sqrt()
                + TH[i]
        };
        let gauss = |x: f32, b_: f32, c: f32| (-((x - b_) * (x - b_)) / (2.0 * c * c)).exp();

        r = r.max(0.0);
        g = g.max(0.0);
        b = b.max(0.0);
        let (jz, _cz, hue) = rgb2jzczhz(r, g, b, &self.ws);
        let ilum = jz;
        let iy = (r + g + b) / 3.0;

        let (mut r, mut g, mut b) = Self::mv(&self.to_out, r, g, b);
        let ac = r.max(g).max(b);
        let aac = ac.abs();
        let d = if ac != 0.0 {
            [(ac - r) / aac, (ac - g) / aac, (ac - b) / aac]
        } else {
            [0.0; 3]
        };
        let cd = [
            if d[0] < TH[0] { d[0] } else { compr(d[0], 0) },
            if d[1] < TH[1] { d[1] } else { compr(d[1], 1) },
            if d[2] < TH[2] { d[2] } else { compr(d[2], 2) },
        ];
        r = ac - cd[0] * aac;
        g = ac - cd[1] * aac;
        b = ac - cd[2] * aac;
        let (r2, g2, b2) = Self::mv(&self.to_work, r, g, b);
        r = r2;
        g = g2;
        b = b2;

        let oy = (r + g + b) / 3.0;
        if oy > 0.0 {
            let f = iy / oy;
            r *= f;
            g *= f;
            b *= f;
            // ART 的 Lmax = ToneCurve.whitept = 65535（0..1 域里等于不触发）
            filmlike_clip(&mut r, &mut g, &mut b, 65535.0);
        }

        r = self.lut.at(r * 65535.0) / 65535.0;
        g = self.lut.at(g * 65535.0) / 65535.0;
        b = self.lut.at(b * 65535.0) / 65535.0;

        let (jz2, cz2, _hue_after) = rgb2jzczhz(r, g, b, &self.ws);
        // ART 的色相扭转用的是曲线前的 hue，J/C 用曲线后的值
        let mut hue2 = hue;
        let mut hue_shift =
            15.0 * std::f32::consts::PI / 180.0 * gauss(hue, self.rhue, self.rrange);
        hue_shift += -5.0 * std::f32::consts::PI / 180.0 * gauss(hue, self.bhue, self.brange);
        hue_shift *= ((r + g + b) / 3.0).clamp(0.0, 1.0);
        hue2 += hue_shift;

        let mut sat = cz2;
        let olum = jz2;
        let mut ccf = if ilum > 1e-5 {
            1.0 - ((olum / ilum - 1.0).clamp(0.0, 1.0)) * 0.2
        } else {
            1.0
        };
        ccf = (ccf + 0.5 * gauss(hue2, self.yhue, self.yrange)).clamp(0.0, 1.0);
        sat *= ccf;

        let (r3, g3, b3) = jzczhz2rgb(jz2, sat, hue2, &self.iws);
        (
            r3.clamp(0.0, 1.0),
            g3.clamp(0.0, 1.0),
            b3.clamp(0.0, 1.0),
        )
    }
}

// ---------------------------------------------------------------- 直方图匹配

fn gaussian_blur(img: &mut [Vec<f32>], w: usize, h: usize, sigma: f32) {
    let radius = (sigma * 3.0).ceil() as isize;
    let mut k = Vec::with_capacity((radius * 2 + 1) as usize);
    let mut sum = 0.0f32;
    for i in -radius..=radius {
        let v = (-((i * i) as f32) / (2.0 * sigma * sigma)).exp();
        k.push(v);
        sum += v;
    }
    for v in k.iter_mut() {
        *v /= sum;
    }
    let mut tmp = vec![0.0f32; w * h];
    for ch in img.iter_mut() {
        for y in 0..h {
            for x in 0..w {
                let mut acc = 0.0;
                for (j, kv) in k.iter().enumerate() {
                    let sx = (x as isize + j as isize - radius).clamp(0, w as isize - 1) as usize;
                    acc += ch[y * w + sx] * kv;
                }
                tmp[y * w + x] = acc;
            }
        }
        for y in 0..h {
            for x in 0..w {
                let mut acc = 0.0;
                for (j, kv) in k.iter().enumerate() {
                    let sy = (y as isize + j as isize - radius).clamp(0, h as isize - 1) as usize;
                    acc += tmp[sy * w + x] * kv;
                }
                ch[y * w + x] = acc;
            }
        }
    }
}

struct Cdf {
    cdf: [i32; 256],
    min_val: i32,
    max_val: i32,
}

fn get_cdf(rgb: &[Vec<f32>]) -> Cdf {
    let mut cdf = [0i32; 256];
    let n = rgb[0].len();
    for i in 0..n {
        let lum = rgb[0][i] * 0.2126729 + rgb[1][i] * 0.7151521 + rgb[2][i] * 0.0721750;
        let v = ((lum.clamp(0.0, 1.0) * 65535.0) as i32 * 255) / 65535;
        cdf[v.clamp(0, 255) as usize] += 1;
    }
    let mut min_val = -1;
    let mut max_val = -1;
    let mut sum = 0;
    for i in 0..256 {
        if cdf[i] > 0 {
            if min_val < 0 {
                min_val = i as i32;
            }
            max_val = i as i32;
        }
        sum += cdf[i];
        cdf[i] = sum;
    }
    Cdf {
        cdf,
        min_val,
        max_val,
    }
}

fn find_match(val: i32, cdf: &[i32], mut j: usize) -> usize {
    if cdf[j] <= val {
        while j < 256 {
            if cdf[j] == val {
                return j;
            } else if cdf[j] > val {
                return if cdf[j] - val <= val - cdf[j - 1] {
                    j
                } else {
                    j - 1
                };
            }
            j += 1;
        }
        255
    } else {
        loop {
            if cdf[j] == val {
                return j;
            } else if cdf[j] < val {
                return if val - cdf[j] <= cdf[j + 1] - val {
                    j
                } else {
                    j + 1
                };
            }
            if j == 0 {
                return 0;
            }
            j -= 1;
        }
    }
}

fn ensure_not_clipping(curve: &mut Vec<f64>) {
    let c = Curve::from_points(curve, 1000);
    let pivot = curve[5];
    let mut start = pivot / 2.0;
    while start >= 0.01 {
        let mid = start / 2.0;
        let y = c.get_val(mid);
        if y <= 0.0 {
            curve[4] += (curve[3] - curve[4]) / 2.0;
            ensure_not_clipping(curve);
            return;
        }
        start = mid;
    }
    start = pivot + (1.0 - pivot) / 2.0;
    while start <= 0.9 {
        let mid = start + (1.0 - start) / 2.0;
        let y = c.get_val(mid);
        if y >= 1.0 {
            curve[8] += (curve[7] - curve[8]) * 0.1;
            ensure_not_clipping(curve);
            return;
        }
        start = mid;
    }
}

fn mapping_to_curve(mapping: &[i32], curve: &mut Vec<f64>) {
    curve.clear();
    let n = mapping.len();
    let mut idx = 15;
    while idx < n && mapping[idx] < idx as i32 {
        idx += 1;
    }
    if idx == n {
        idx = 1;
        while idx < n - 1 && mapping[idx] < idx as i32 {
            idx += 1;
        }
    }
    let coord = |v: i32| v as f64 / 255.0;

    fn doit(
        mapping: &[i32],
        curve: &mut Vec<f64>,
        start: usize,
        stop: usize,
        step: usize,
        addstart: bool,
        maxdelta: usize,
    ) {
        let maxdelta = if maxdelta == 0 { step * 2 } else { maxdelta };
        let mut prev = start;
        if addstart && mapping[start] >= 0 {
            curve.push(start as f64 / 255.0);
            curve.push(mapping[start] as f64 / 255.0);
        }
        for i in start..stop {
            let v = mapping[i];
            if v < 0 {
                continue;
            }
            let change = i > 0 && v != mapping[i - 1];
            let diff = i as i64 - prev as i64;
            if (change && (diff - step as i64).abs() <= 1) || diff > maxdelta as i64 {
                curve.push(i as f64 / 255.0);
                curve.push(v as f64 / 255.0);
                prev = i;
            }
        }
    }

    curve.push(0.0);
    curve.push(0.0);

    let mut start = 0usize;
    while start < idx && (mapping[start] < 0 || start < idx / 2) {
        start += 1;
    }

    let npoints = 8;
    let mut step = (n / npoints).max(1);
    let end = n;
    if idx <= end / 3 {
        doit(mapping, curve, start, idx, idx / 2, true, 0);
        step = (end - idx) / 4;
        doit(mapping, curve, idx, end, step, false, step);
    } else {
        let st = if idx > step { step } else { idx / 2 };
        doit(mapping, curve, start, idx, st, true, 0);
        let adopt = idx as i64 - step as i64 > step as i64 / 2
            && (curve[curve.len() - 2] - coord(idx as i32)).abs() > 0.01;
        doit(mapping, curve, idx, end, step, adopt, 0);
    }

    if curve.len() > 2 && 1.0 - curve[curve.len() - 2] <= coord(step as i32) / 3.0 {
        curve.pop();
        curve.pop();
    }
    curve.push(1.0);
    curve.push(1.0);

    // 去掉上段 S 曲线里的凹点
    let getpos = |x: f64, xa: f64, ya: f64, xb: f64, yb: f64| {
        (x - xa) / (xb - xa) * (yb - ya) + ya
    };
    let mut idx2: i32 = -1;
    let mut i = curve.len() as i64 - 1;
    while i > 0 {
        if curve[i as usize] <= 0.0 {
            idx2 = (i + 1) as i32;
            break;
        }
        i -= 2;
    }
    if idx2 >= 0 && (idx2 as usize) < curve.len() {
        let mut idx2 = idx2 as usize;
        while idx2 + 5 < curve.len() {
            let (xa, ya) = (curve[idx2], curve[idx2 + 1]);
            let (x, y) = (curve[idx2 + 2], curve[idx2 + 3]);
            let (xb, yb) = (curve[idx2 + 4], curve[idx2 + 5]);
            if getpos(x, xa, ya, xb, yb) > y {
                curve.drain(idx2 + 2..idx2 + 4);
            } else {
                idx2 += 2;
            }
        }
    }

    if curve.len() < 4 {
        curve.clear();
        curve.push(DCT_LINEAR);
    } else {
        curve.insert(0, DCT_SPLINE);
        let c = Curve::from_points(curve, 1000);
        curve.clear();
        curve.push(DCT_SPLINE);
        let mut pivot = -1.0;
        for i in 25..256 {
            let xx = i as f64 / 255.0;
            if c.get_val(xx) > xx {
                pivot = xx;
                break;
            }
        }
        if pivot > 0.0 {
            curve.push(0.0);
            curve.push(c.get_val(0.0));
            curve.push(pivot / 2.0);
            curve.push(c.get_val(pivot / 2.0));
            curve.push(pivot);
            curve.push(c.get_val(pivot));
            curve.push(pivot + (1.0 - pivot) / 2.0);
            curve.push(c.get_val(pivot + (1.0 - pivot) / 2.0));
            curve.push(1.0);
            curve.push(c.get_val(1.0));
            ensure_not_clipping(curve);
        } else {
            let mut x = 0.0;
            let mut gap = 0.05;
            while x < 1.0 {
                curve.push(x);
                curve.push(c.get_val(x));
                x += gap;
                gap *= 1.4;
            }
            curve.push(1.0);
            curve.push(c.get_val(1.0));
        }
    }
}

/// 曲线来源：ART 的 [ToneCurve] 三种状态。
enum ToneSource {
    /// .arp 里 Enabled=false：用户明确关了曲线，不应用。
    Disabled,
    /// .arp 里 Enabled=true 且带有效 Curve：ART 自己算好写下的曲线
    /// （sRGB 编码域 DiagonalCurve），照搬才能和 ART 出图 1:1 对上——
    /// 我们自己的直方图匹配会比它亮一大截（5D3 实测 p50 80 vs 86）。
    Curve(Vec<f64>),
    /// 没有 .arp 或曲线为空：按 ART 默认的 histmatching 现场匹配。
    Histogram,
}

/// 读 .arp 的 [White Balance]。ART 出图用的是这里保存的 WB：
/// CustomTemp（用户手调色温，如 5D3=3285K）时 Multipliers 是有效相机 WB；
/// Setting=Camera 时 Multipliers 可能是 [1,1,1]（40D）或等于 as-shot（M50）。
/// 返回 (Setting, Multipliers)。
fn arp_wb(path: &str) -> Option<(String, [f32; 3])> {
    let sidecar = format!("{path}.arp");
    let txt = std::fs::read_to_string(&sidecar).ok()?;
    let mut in_wb = false;
    let mut setting = String::new();
    let mut mult = None;
    for line in txt.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            in_wb = l.eq_ignore_ascii_case("[White Balance]");
            continue;
        }
        if !in_wb {
            continue;
        }
        let lower = l.to_ascii_lowercase();
        if let Some(v) = lower.strip_prefix("setting=") {
            setting = v.trim().to_string();
        } else if let Some(v) = lower.strip_prefix("multipliers=") {
            let p: Vec<f32> = v.split(';').filter_map(|s| s.trim().parse().ok()).collect();
            if p.len() == 3 && p.iter().all(|x| *x > 0.0) {
                mult = Some([p[0], p[1], p[2]]);
            }
        }
    }
    mult.map(|m| (setting, m))
}

fn arp_curve(path: &str) -> ToneSource {
    let sidecar = format!("{path}.arp");
    let Ok(txt) = std::fs::read_to_string(&sidecar) else {
        return ToneSource::Histogram;
    };
    let mut in_tone = false;
    let mut enabled = false;
    let mut curve = None;
    for line in txt.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            in_tone = l.eq_ignore_ascii_case("[ToneCurve]");
            continue;
        }
        if !in_tone {
            continue;
        }
        let lower = l.to_ascii_lowercase();
        if let Some(v) = lower.strip_prefix("enabled=") {
            enabled = v.trim() == "true";
        } else if lower.starts_with("curve=") {
            let v: Vec<f64> = l[6..].split(';').filter_map(|s| s.trim().parse().ok()).collect();
            if v.len() >= 4 && (v[0] == DCT_SPLINE || v[0] == DCT_CATMULLROM || v[0] == DCT_LINEAR) {
                curve = Some(v);
            }
        }
    }
    if !enabled {
        return ToneSource::Disabled;
    }
    match curve {
        Some(p) => ToneSource::Curve(p),
        None => ToneSource::Histogram,
    }
}

fn auto_matched_curve(
    path: &str,
    pipe: &ArtPipe,
    planes: &[[f32; 3]],
    w: usize,
    h: usize,
) -> Vec<f64> {
    let linear = vec![DCT_LINEAR];
    let preview_data = if let Some(p) = std::env::var_os("XSEE_ART_SRC") {
        // 调试用：直接指定源图（验证 source 档位对曲线的影响）
        std::fs::read(p.to_string_lossy().as_ref())
            .ok()
            .and_then(|b| {
                let img = image::load_from_memory(&b).ok()?.into_rgba8();
                let (w, h) = (img.width(), img.height());
                if w == 0 || h == 0 {
                    return None;
                }
                let mut bgra = Vec::with_capacity(img.len());
                for px in img.pixels() {
                    bgra.extend_from_slice(&[px[2], px[1], px[0], 0xFF]);
                }
                Some((w, h, bgra))
            })
    } else {
        crate::rawdev::preview(path)
    };
    let Some((pw, ph, bgra)) = preview_data else {
        return linear;
    };
    let (mut pw, mut ph) = (pw as usize, ph as usize);
    let mut bgra = bgra;
    let (fw, fh) = (w, h);
    if pw * 10 < fw {
        return linear;
    }
    // ART 的 source 是 libraw 的机内预览缩略图（M50 = CR3 的 PRVW 1620×1080），
    // 不是全尺寸机内 JPEG——skip 与 target 盒尺寸都由它的高度决定。相机给了
    // 全尺寸 JPEG 时先按同档高度缩下来，两边口径才一致。
    if ph > 1200 {
        let tph = 1080usize;
        let tpw = ((pw as f32 * tph as f32 / ph as f32).round() as usize).max(1);
        let mut small = vec![0u8; tpw * tph * 4];
        for y in 0..tph {
            let py = (y * ph / tph).min(ph - 1);
            for x in 0..tpw {
                let px = (x * pw / tpw).min(pw - 1);
                let so = (py * pw + px) * 4;
                let do_ = (y * tpw + x) * 4;
                small[do_..do_ + 4].copy_from_slice(&bgra[so..so + 4]);
            }
        }
        pw = tpw;
        ph = tph;
        bgra = small;
    }
    let skip = ((3 * fh / ph).clamp(6, 10)).max(1);
    let (tw, th) = ((fw / skip).max(1), (fh / skip).max(1));

    // target：planes 分块平均到低分辨率，跑 DCP 矩阵 + HSM，编码成 sRGB 8bit
    let mut target = [vec![0.0f32; tw * th], vec![0.0f32; tw * th], vec![0.0f32; tw * th]];
    let sx = fw as f32 / tw as f32;
    let sy = fh as f32 / th as f32;
    for ty in 0..th {
        let y0 = (ty as f32 * sy) as usize;
        let y1 = (((ty + 1) as f32 * sy) as usize).min(h);
        for tx in 0..tw {
            let x0 = (tx as f32 * sx) as usize;
            let x1 = (((tx + 1) as f32 * sx) as usize).min(w);
            let mut acc = [0.0f64; 3];
            let mut cnt = 0.0f64;
            for y in y0..y1 {
                for x in x0..x1 {
                    let p = planes[y * w + x];
                    acc[0] += p[0] as f64;
                    acc[1] += p[1] as f64;
                    acc[2] += p[2] as f64;
                    cnt += 1.0;
                }
            }
            if cnt == 0.0 {
                continue;
            }
            let (r, g, b) = pipe.px(
                (acc[0] / cnt) as f32,
                (acc[1] / cnt) as f32,
                (acc[2] / cnt) as f32,
            );
            let o = ty * tw + tx;
            target[0][o] = gamma2(r);
            target[1][o] = gamma2(g);
            target[2][o] = gamma2(b);
        }
    }

    // source：机内 JPEG 缩到同一盒子（最近邻）
    let (sw, sh) = {
        let sc = (tw as f32 / pw as f32).min(th as f32 / ph as f32);
        (
            ((pw as f32 * sc) as usize).max(1),
            ((ph as f32 * sc) as usize).max(1),
        )
    };
    let mut source = [vec![0.0f32; sw * sh], vec![0.0f32; sw * sh], vec![0.0f32; sw * sh]];
    for y in 0..sh {
        let py = (y * ph / sh).min(ph - 1);
        for x in 0..sw {
            let px = (x * pw / sw).min(pw - 1);
            let o = (py * pw + px) * 4;
            let d = y * sw + x;
            source[0][d] = bgra[o + 2] as f32 / 255.0;
            source[1][d] = bgra[o + 1] as f32 / 255.0;
            source[2][d] = bgra[o] as f32 / 255.0;
        }
    }

    // 宽高比不一致时居中裁 target，再缩到 source 尺寸
    let tr = (tw as f32 / th as f32).max(th as f32 / tw as f32);
    let sr = (sw as f32 / sh as f32).max(sh as f32 / sw as f32);
    let mut target = target;
    let (mut tw2, mut th2) = (tw, th);
    if (tr - sr).abs() > 0.01 {
        if tr > sr {
            let ch = th - (tw as f32 * sh as f32 / sw as f32) as usize;
            let cy = ch / 2;
            th2 -= ch;
            let mut cropped = [vec![0.0f32; tw * th2], vec![0.0f32; tw * th2], vec![0.0f32; tw * th2]];
            for y in 0..th2 {
                for x in 0..tw {
                    for c in 0..3 {
                        cropped[c][y * tw + x] = target[c][(y + cy) * tw + x];
                    }
                }
            }
            target = cropped;
        } else {
            let cw = tw - (th as f32 * sh as f32 / sw as f32) as usize;
            let cx = cw / 2;
            tw2 -= cw;
            let mut cropped = [vec![0.0f32; tw2 * th], vec![0.0f32; tw2 * th], vec![0.0f32; tw2 * th]];
            for y in 0..th {
                for x in 0..tw2 {
                    for c in 0..3 {
                        cropped[c][y * tw2 + x] = target[c][y * tw + x + cx];
                    }
                }
            }
            target = cropped;
            th2 = th;
        }
    }
    if tw2 != sw || th2 != sh {
        let mut scaled = [vec![0.0f32; sw * sh], vec![0.0f32; sw * sh], vec![0.0f32; sw * sh]];
        for y in 0..sh {
            let ty = (y * th2 / sh).min(th2 - 1);
            for x in 0..sw {
                let tx = (x * tw2 / sw).min(tw2 - 1);
                for c in 0..3 {
                    scaled[c][y * sw + x] = target[c][ty * tw2 + tx];
                }
            }
        }
        target = scaled;
    }

    gaussian_blur(&mut source, sw, sh, 2.0);
    gaussian_blur(&mut target, sw, sh, 2.0);

    let scdf = get_cdf(&source);
    let tcdf = get_cdf(&target);
    if std::env::var_os("XSEE_ART_DEBUG").is_some() {
        let pct = |c: &Cdf| {
            let ps = [1usize, 5, 10, 25, 50, 75, 90, 95, 99];
            let n = c.cdf[255] as i64;
            ps.iter()
                .map(|&p| {
                    let t = (n * p as i64 / 100) as i32;
                    let v = (0..256).find(|&i| c.cdf[i] >= t).unwrap_or(255);
                    format!("p{}={}", p, v)
                })
                .collect::<Vec<_>>()
                .join(" ")
        };
        eprintln!("art hist 预览 {}x{} skip={} 盒 {}x{}", pw, ph, skip, tw, th);
        eprintln!("art hist src: {}", pct(&scdf));
        eprintln!("art hist tgt: {}", pct(&tcdf));
    }
    // ART histmatching.cc 原样搬过来的算法：直接把 CDF 交给 C++ 生成曲线。
    // scdf/tcdf.cdf 已是累积 CDF，min/max 是直方图的 min_val/max_val。
    let mut src_hist = [0i32; 256];
    let mut tgt_hist = [0i32; 256];
    for i in 0..256 {
        src_hist[i] = scdf.cdf[i] as i32;
        tgt_hist[i] = tcdf.cdf[i] as i32;
    }
    let mut out = [0f64; 64];
    let n = unsafe {
        artalgo_histmatch_curve(
            src_hist.as_ptr(), scdf.min_val, scdf.max_val,
            tgt_hist.as_ptr(), tcdf.min_val, tcdf.max_val,
            0.0, out.as_mut_ptr(), 64,
        )
    };
    if n <= 0 {
        return vec![DCT_LINEAR];
    }
    out[..n as usize].to_vec()
}

// ---------------------------------------------------------------- 主管道

/// dcraw 的 D65 白点（d65_white），算相机原生响应用。
const D65_XYZ: [f64; 3] = [0.950456, 1.0, 1.088754];

/// 相机矩阵的原生白点乘数（≈D65 观察者下的响应倒数）。
/// ART 里这是 libraw 的 `pre_mul` 成员（dcraw 默认 WB）：
/// 1/(cmatrix @ D65)，经日志 As Shot WB 的 camwb 反推逐台核对过。
fn member_pre_mul(cam: &Cam) -> [f64; 3] {
    let resp = mv3(&cam.cmatrix, D65_XYZ);
    [
        if resp[0].abs() > 1e-9 { 1.0 / resp[0] } else { 1.0 },
        if resp[1].abs() > 1e-9 { 1.0 / resp[1] } else { 1.0 },
        if resp[2].abs() > 1e-9 { 1.0 / resp[2] } else { 1.0 },
    ]
}

/// ART 默认档的整条固定色彩链（rawimagesource getImage + colorSpaceConversion_
/// 非 DCP 分支 + apply_cat），在构造时压成两组矩阵：
///
/// - `net`：planes（sensor 归一 0..1）→ 已白平衡的相机 RGB（ART 的 65535 域 /65535）。
///   getImage 乘 scale_mul = pre_mul/max(pre_mul) × 65535/(white-black)，
///   white/black 用 libraw 实测值、与 planes 的归一域相同，所以 net 就是
///   pre_mul 归一 max（as-shot 白平衡乘数）。
/// - `cam2ws` / `fullconv`：Camera→Rec2020、CAT 白点适应（Bradford full）。
///   apply_cat 的 src_w 用 preprocess 覆盖后的 pre_mul（member/wb_srgb），
///   不能直接用 member；否则白点不中性，B 通道会被拉负。
///   apply_cat 的亮度保持是逐像素的，放在 [`ArtPipe::px`] 里做。
pub struct ArtPipe {
    net: [f32; 3],
    cam2ws: M3,
    fullconv: M3,
    /// 工作空间（Rec2020）的 Y 行，逐像素亮度保持用
    lum: [f64; 3],
}

impl ArtPipe {
    /// `wb` 是 as-shot 白平衡乘数（rawler 的 wb_coeffs 前三位）。
    pub fn new(cam: &Cam, wb: [f32; 3]) -> Option<Self> {
        if wb.iter().any(|v| !(*v > 0.0) || !v.is_finite()) {
            return None;
        }
        Self::build(cam, wb)
    }

    fn build(cam: &Cam, wb: [f32; 3]) -> Option<Self> {
        let xyz_cam = mul3(&XYZ_SRGB, &cam.rgb_cam);
        let cam2ws = mul3(&REC2020_XYZ, &xyz_cam);
        let ws2cam = inv3(&cam2ws)?;
        // 数据在 getImage 乘完白平衡后白点已是常数，
        // apply_cat 的源白点就是中性 ⇒ src_w=(1,1,1)，fullconv 自动退化为恒等。
        // 最终乘数归一绿（绿=1）：-V 打印的 scale_mul（3.5997/2.3024/4.9390，
        // preprocess 用统计 pre_mul 归一 max 算的）只是中间量，getImage 里还会乘
        // rm/gm/bm（rawimagesource.cc:1010-1023），净效果 = cam_mul/cam_mul[1]。
        // 拿 16bit 线性 TIFF 实测对拍：该乘数是 pre_mul 归一 max 的 2194/1024 倍。
        // rawler 的 wb_coeffs 本身就是绿=1（1.5635/1.0/2.1426），所以 net 直接用它。
        let src_w = [1.0f64, 1.0, 1.0];
        let gdiv = wb[1] as f64;
        if !(gdiv > 0.0 && gdiv.is_finite()) {
            return None;
        }
        let mut scale = 1.0f64;
        if let Some(v) = std::env::var_os("XSEE_ART_SCALE") {
            if let Ok(x) = v.to_string_lossy().trim().parse::<f64>() {
                scale = x;
            }
        }
        let mut net = [0.0f64; 3];
        for c in 0..3 {
            net[c] = wb[c] as f64 / gdiv * scale;
            if !net[c].is_finite() || net[c] <= 0.0 {
                return None;
            }
        }
        let net = [net[0] as f32, net[1] as f32, net[2] as f32];
        let bradford: M3 = [
            [0.8951, 0.2664, -0.1614],
            [-0.7502, 1.7135, 0.0367],
            [0.0389, -0.0685, 1.0296],
        ];
        let ws2lms = mul3(&bradford, &XYZ_REC2020);
        let lms2ws = inv3(&ws2lms)?;
        let wbmul = mul3(&cam2ws, &mul3(
            &[[src_w[0], 0.0, 0.0], [0.0, src_w[1], 0.0], [0.0, 0.0, src_w[2]]],
            &ws2cam,
        ));
        let src_lms = mv3(&bradford, mv3(&xyz_cam, src_w));
        let dst_lms = mv3(&bradford, mv3(&XYZ_REC2020, [1.0, 1.0, 1.0]));
        if !(src_lms.iter().all(|v| v.abs() > 1e-12)) {
            return None;
        }
        let lmsr = [
            dst_lms[0] / src_lms[0],
            dst_lms[1] / src_lms[1],
            dst_lms[2] / src_lms[2],
        ];
        let fullconv = if std::env::var_os("XSEE_ART_NOCAT").is_some() {
            [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
        } else {
            mul3(
                &lms2ws,
                &mul3(
                    &[[lmsr[0], 0.0, 0.0], [0.0, lmsr[1], 0.0], [0.0, 0.0, lmsr[2]]],
                    &mul3(&ws2lms, &wbmul),
                ),
            )
        };
        Some(Self {
            net,
            cam2ws,
            fullconv,
            lum: [XYZ_REC2020[1][0], XYZ_REC2020[1][1], XYZ_REC2020[1][2]],
        })
    }

    /// 单像素：planes（sensor 归一）→ 工作空间线性 Rec2020。
    /// ART 的 apply_cat 逐像素保亮度：m>1 && m2>1 时输出 ×m/m2（65535 域，
    /// 这里换成 0..1 域的 1/65535）。
    #[inline]
    pub fn px(&self, r: f32, g: f32, b: f32) -> (f32, f32, f32) {
        let p = [r as f64 * self.net[0] as f64, g as f64 * self.net[1] as f64, b as f64 * self.net[2] as f64];
        let ws1 = mv3(&self.cam2ws, p);
        let mut ws2 = mv3(&self.fullconv, ws1);
        let y1 = self.lum[0] * ws1[0] + self.lum[1] * ws1[1] + self.lum[2] * ws1[2];
        let y2 = self.lum[0] * ws2[0] + self.lum[1] * ws2[1] + self.lum[2] * ws2[2];
        const NOISE: f64 = 1.0 / 65535.0;
        if y1 > NOISE && y2 > NOISE {
            let f = y1 / y2;
            ws2 = [ws2[0] * f, ws2[1] * f, ws2[2] * f];
        }
        (ws2[0] as f32, ws2[1] as f32, ws2[2] as f32)
    }

    /// C++ 路径用：只做 planes×net→cam2ws，CAT/亮度保持交给 artalgo C++ 库。
    #[inline]
    pub fn px_ws1(&self, r: f32, g: f32, b: f32) -> (f32, f32, f32) {
        let p = [r as f64 * self.net[0] as f64, g as f64 * self.net[1] as f64, b as f64 * self.net[2] as f64];
        let ws1 = mv3(&self.cam2ws, p);
        (ws1[0] as f32, ws1[1] as f32, ws1[2] as f32)
    }
}

/// ART 默认档的白平衡（rawimage.cc:232 `forceAutoWB=true`）：8×8 块灰度世界，
/// 块内出现 <black+8 或 >white-25 的像素就整块跳过；pre_mul[c] = 像素数/像素和
/// （即 1/均值，Bayer 分支 425 行），最后归一 max。5D3 花瓣图 ART 日志实测
/// pre_mul=[0.4213,0.3769,1.0]，本函数按同一规则在 planes 上复算。
fn auto_wb(planes: &[[f32; 3]], w: usize, h: usize, sat_our: [f32; 3]) -> Option<[f32; 3]> {
    if w == 0 || h == 0 || planes.len() < w * h {
        return None;
    }
    let mut sum = [0.0f64; 3];
    let mut y0 = 0usize;
    while y0 < h {
        let mut x0 = 0usize;
        while x0 < w {
            let y1 = (y0 + 8).min(h);
            let x1 = (x0 + 8).min(w);
            let mut bs = [0.0f64; 3];
            let mut ok = true;
            for y in y0..y1 {
                for x in x0..x1 {
                    let p = planes[y * w + x];
                    for c in 0..3 {
                        let v = p[c] as f64;
                        let lo = 8.0 / sat_our[c] as f64;
                        let hi = 1.0 - 25.0 / sat_our[c] as f64;
                        if v < lo || v > hi {
                            ok = false;
                        }
                        bs[c] += v;
                    }
                }
            }
            if ok {
                for c in 0..3 {
                    sum[c] += bs[c];
                }
            }
            x0 += 8;
        }
        y0 += 8;
    }
    let n = (w * h) as f64;
    let mut m = [0.0f32; 3];
    for c in 0..3 {
        if !(sum[c] > 0.0) {
            return None;
        }
        m[c] = (n / sum[c]) as f32;
    }
    Some(m)
}

/// 全幅显影：planes 为相机 RGB（sensor 归一到 0..1），返回 BGRA。
/// `wb` 是这张照片自己的 as-shot 白平衡乘数（rawler 的 wb_coeffs），
/// `sat_our` 是 planes 归一用的逐通道 (white-black)。
pub fn render(
    path: &str,
    cam: &Cam,
    wb: [f32; 3],
    sat_our: [f32; 3],
    planes: &[[f32; 3]],
    w: usize,
    h: usize,
) -> Option<Vec<u8>> {
    if w == 0 || h == 0 || planes.len() < w * h {
        return None;
    }
    // ART 默认档 [White Balance] Setting=Camera：最终白平衡是 EXIF as-shot
    // （.arp 实测 5D3 temp=3541/Green=1.0063），preprocess 的统计 pre_mul
    // 只是内部参照；实测 ART/本程序 R/G 比 = 1.40 ≈ as-shot/统计 的 R/G 比。
    let mut wb = if wb.iter().all(|v| *v > 0.0 && v.is_finite()) {
        wb
    } else {
        match auto_wb(planes, w, h, sat_our) {
            Some(v) => v,
            None => return None,
        }
    };
    if let Some(v) = std::env::var_os("XSEE_ART_WB") {
        let parts: Vec<f32> = v
            .to_string_lossy()
            .split(',')
            .filter_map(|t| t.trim().parse().ok())
            .collect();
        if parts.len() == 3 {
            wb = [parts[0], parts[1], parts[2]];
        }
    }
    // .arp 里若保存了手调 WB（CustomTemp/Custom），ART 出图用的是它而非 as-shot。
    // 5D3 这张就是 CustomTemp=3285K、B 更高 → ART 偏冷、花瓣白；我们之前用
    // as-shot（B 更低）才偏暖。Setting=Camera 时 multipliers 不可用，保持 as-shot。
    if std::env::var_os("XSEE_ART_NO_ARP_WB").is_none() {
        if let Some((setting, mult)) = arp_wb(path) {
            let s = setting.to_ascii_lowercase();
            if (s.contains("custom") || s == "customtemp") && mult.iter().all(|v| *v > 0.0) {
                wb = mult;
            }
        }
    }
    let pipe = ArtPipe::new(cam, wb)?;
    // histmatching 曲线定义在 sRGB 编码域（get_luminance 量的是 8bit 值），
    // M_RGBCURVE 阶段会用 adjust 把它共轭到线性域再交给 Neutral 曲线
    // 有 .arp 且曲线启用就照搬 ART 存下的曲线（实测 5D3 p50 85 vs ART 86，
    // 逐档吻合）；没有才按 ART 默认的 histmatching 现场匹配。
    // 曲线来源：.arp 里存的 Curve 是 ART 出图实际用的那条（CustomTemp WB 配合它
    // 对拍 gold TIFF：R=-2.94/G=+0.76/B=+1.89，比现场 HM 的 -7.26/-2.50/-1.18 准）。
    // 默认照搬 .arp 曲线；现场 histmatching 留作无 .arp 时的兜底。
    let curve = match arp_curve(path) {
        ToneSource::Curve(p) => adjust(&p),
        ToneSource::Disabled => vec![DCT_LINEAR],
        ToneSource::Histogram => adjust(&auto_matched_curve(path, &pipe, planes, w, h)),
    };
    if std::env::var_os("XSEE_ART_DEBUG").is_some() {
        let c = Curve::from_points(&curve, 1000);
        let pts: Vec<String> = (0..=10)
            .map(|i| format!("{:.2}->{:.2}", i as f64 / 10.0, c.get_val(i as f64 / 10.0)))
            .collect();
        eprintln!("art curve {} 点（线性域）：{}", (curve.len() - 1) / 2, pts.join(" "));
    }
    let neutral = if std::env::var_os("XSEE_ART_NO_CURVE").is_some() {
        None
    } else {
        Neutral::new(&curve)
    };
    let to_srgb = m3f(&mul3(&inv3(&RTv2_OM).unwrap(), &XYZ_REC2020));

    // C++ 路径（XSEE_ART_CPP）：ART 源码照抄的 CAT + NeutralToneCurve + sRGB。
    // Rust 侧只做 planes×net→cam2ws，其余交给静态库。
    struct CatCtxPtr(*mut std::ffi::c_void);
    unsafe impl Sync for CatCtxPtr {}
    let cpp = if std::env::var_os("XSEE_ART_RUST").is_none() {
        // curve → 65536 LUT（线性域，值 0..65535）
        let cv = Curve::from_points(&curve, 1000);
        let curve_lut: Vec<f32> = (0..65536).map(|i| (cv.get_val(i as f64 / 65535.0) * 65535.0) as f32).collect();
        // neutral state
        let (mut ws, mut iws, mut to_out, mut to_work) = ([0f32;9],[0f32;9],[0f32;9],[0f32;9]);
        let (mut rhue, mut bhue, mut yhue, mut rrange, mut brange, mut yrange) = (0f32,0f32,0f32,0f32,0f32,0f32);
        unsafe { artalgo_neutral_state(ws.as_mut_ptr(), iws.as_mut_ptr(), to_out.as_mut_ptr(),
            to_work.as_mut_ptr(), &mut rhue, &mut bhue, &mut yhue, &mut rrange, &mut brange, &mut yrange); }
        // xyz_cam = XYZ_SRGB @ rgb_cam，src_w=(1,1,1)
        let xyz_cam_m = mul3(&XYZ_SRGB, &cam.rgb_cam);
        let mut xyz_cam = [0f32;9];
        for i in 0..3 { for j in 0..3 { xyz_cam[i*3+j] = xyz_cam_m[i][j] as f32; } }
        let src_w = [1f32,1f32,1f32];
        let ctx = unsafe { artalgo_cat_create(xyz_cam.as_ptr(), src_w.as_ptr(), 0) };
        Some((curve_lut, to_out, to_work, iws, rhue, bhue, yhue, rrange, brange, yrange, CatCtxPtr(ctx)))
    } else { None };

    use rayon::prelude::*;
    // 默认档的 Denoise 暂不接（denoise_art 模块保留待换），链上其余步骤不变。
    let mut out = vec![0u8; w * h * 4];
    out.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
        for x in 0..w {
            let p = planes[y * w + x];
            let (sr, sg, sb) = if let Some((clut, to_out, to_work, iws,
                rhue, bhue, yhue, rrange, brange, yrange, ctx)) = &cpp
            {
                // C++ ART 源码路径
                let (mut r, mut g, mut b) = pipe.px_ws1(p[0], p[1], p[2]);
                let mut rgb = [r, g, b];
                unsafe {
                    artalgo_cat_apply(rgb.as_mut_ptr(), ctx.0);
                    artalgo_neutral(rgb.as_mut_ptr(), clut.as_ptr(), to_out.as_ptr(),
                        to_work.as_ptr(), iws.as_ptr(), *rhue, *bhue, *yhue, *rrange, *brange, *yrange);
                    artalgo_rec2020_to_srgb(rgb.as_mut_ptr());
                }
                (rgb[0], rgb[1], rgb[2])
            } else {
                let (r, g, b) = pipe.px(p[0], p[1], p[2]);
                let (r, g, b) = match &neutral {
                    Some(n) => n.apply_px(r, g, b),
                    None => (r, g, b),
                };
                let m = &to_srgb;
                (m[0][0] * r + m[0][1] * g + m[0][2] * b,
                 m[1][0] * r + m[1][1] * g + m[1][2] * b,
                 m[2][0] * r + m[2][1] * g + m[2][2] * b)
            };
            let o = x * 4;
            // lcms 的 float→8bit 是 round(v*255)（cmsQuickSaturateWord），不是截断
            if cpp.is_some() {
                row[o]   = unsafe { artalgo_srgb_encode(sb) };
                row[o+1] = unsafe { artalgo_srgb_encode(sg) };
                row[o+2] = unsafe { artalgo_srgb_encode(sr) };
            } else {
                row[o]   = (gamma2(sb).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                row[o+1] = (gamma2(sg).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                row[o+2] = (gamma2(sr).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            }
            row[o + 3] = 255;
            let _ = (sr, sg, sb);
        }
    });
    if let Some((_, _, _, _, _, _, _, _, _, _, ctx)) = &cpp {
        unsafe { artalgo_cat_destroy(ctx.0); }
    }
    if std::env::var_os("XSEE_ART_DEBUG").is_some() {
        let mut vals: Vec<f64> = out
            .chunks_exact(4)
            .map(|p| 0.2126 * p[2] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[0] as f64)
            .collect();
        vals.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let n = vals.len();
        let ps = [1usize, 5, 10, 25, 50, 75, 90, 95, 99];
        let s: Vec<String> = ps
            .iter()
            .map(|&p| format!("p{}={:.0}", p, vals[(n * p / 100).min(n - 1)]))
            .collect();
        let med = |fx: f32, fy: f32| -> [u8; 3] {
            let x = ((fx * w as f32) as usize).clamp(6, w - 7);
            let y = ((fy * h as f32) as usize).clamp(6, h - 7);
            let ch = |i: usize| -> u8 {
                let mut v: Vec<u8> = (0..13)
                    .flat_map(|dy| (0..13).map(move |dx| (dy, dx)))
                    .map(|(dy, dx)| out[((y + dy - 6) * w + x + dx - 6) * 4 + i])
                    .collect();
                v.sort_unstable();
                v[v.len() / 2]
            };
            [ch(2), ch(1), ch(0)]
        };
        let pts = [
            ("sky_tl", 0.3325, 0.1246),
            ("sky_mid", 0.20, 0.20),
            ("cloud_mid", 0.499, 0.374),
            ("center", 0.50, 0.50),
            ("ground", 0.30, 0.80),
        ];
        // 链探针：打印 sky_tl 采样点的 planes 原值与两级中间值
        let (pxs, pys) = ((0.3325 * w as f32) as usize, (0.1246 * h as f32) as usize);
        let sp = planes[pys.min(h - 1) * w + pxs.min(w - 1)];
        let p3 = [
            sp[0] as f64 * pipe.net[0] as f64,
            sp[1] as f64 * pipe.net[1] as f64,
            sp[2] as f64 * pipe.net[2] as f64,
        ];
        let w1 = mv3(&pipe.cam2ws, p3);
        let w2 = mv3(&pipe.fullconv, w1);
        // gamma 前的 sRGB 线性值，直接和 ART 导出的 32f TIFF 对拍
        let (nr, ng, nb) = match &neutral {
            Some(n) => n.apply_px(w2[0] as f32, w2[1] as f32, w2[2] as f32),
            None => (w2[0] as f32, w2[1] as f32, w2[2] as f32),
        };
        let m = &to_srgb;
        let srgb_lin = [
            m[0][0] * nr + m[0][1] * ng + m[0][2] * nb,
            m[1][0] * nr + m[1][1] * ng + m[1][2] * nb,
            m[2][0] * nr + m[2][1] * ng + m[2][2] * nb,
        ];
        eprintln!(
            "art probe sky planes={:?} net={:?} p={:?} ws1={:?} ws2={:?} n={:?} srgb_lin={:?}",
            sp, pipe.net, p3, w1, w2, [nr, ng, nb], srgb_lin
        );
        // POC：验证 ART C++ 静态库已链接（MSVC ABI）。srgb_encode(0.5) 应为 188。
        unsafe {
            eprintln!(
                "artalgo POC srgb_encode(0.5)={} (expect 188)",
                artalgo_srgb_encode(0.5)
            );
        }
        let q: Vec<String> = pts
            .iter()
            .map(|&(n, fx, fy)| {
                let v = med(fx, fy);
                format!("{}={:?}", n, v)
            })
            .collect();
        eprintln!("art render 全图分位 {}  {}", s.join(" "), q.join("  "));
    }
    Some(out)
}

