pub mod anim;
pub mod appicon;
pub mod art;
pub mod art_stages;
pub mod assoc;
pub mod cache;
pub mod camconst;
pub mod catdb;
pub mod creative_vig;
pub mod clip;
pub mod cmp;
pub mod dec;
pub mod acr3_tone;
pub mod dcp;
pub mod denoise_art;
pub mod dx12;
pub mod gpu;
pub mod gpu_edit;
pub mod gpu_lut;
pub mod gpu_pipe;
// [EDIT-OFF] 编辑专用 GPU 模块移除（2026-11-26）：gpu_session/gpu_display 已删。
// 保留 dx12/gpu/gpu_edit/gpu_pipe 是看图显影必需（RLD 锐化 + ART stage 链）。
pub mod lens;
pub mod libraw;
pub mod drag;
pub mod drop;
pub mod texture_boost;
pub mod edit;
// [EDIT-OFF] 编辑窗模块移除（2026-11-26）：editor.rs 已删除，git 快照 30369ddb 可恢复。
pub mod encode;
pub mod exif;
pub mod exrfast;
pub mod exsort;
pub mod extcmd;
pub mod floatwin;
pub mod fmticon;
pub mod frame;
pub mod fsx;
pub mod fx;
pub mod glass;
pub mod glyphs;
pub mod hdr;
pub mod hlrec;
pub mod iconzoom;
pub mod job;
pub mod line;
pub mod menuicons;
pub mod pick;
pub mod pool;
pub mod preview;
pub mod psd;
pub mod pngfast;
pub mod rawdev;
pub mod refwin;
pub mod scan;
pub mod screen;
pub mod shot;
pub mod sim;
/// 编译期资源表（build.rs 扫描 resources/skins 生成）：出厂皮肤与图标档的清单。
/// 内容用 include_str! 直接编进 exe，运行时不依赖 exe 旁的 skins\ 目录；
/// 盘上同名的文件仍以盘上为准。
pub mod skins_data {
    include!(concat!(env!("OUT_DIR"), "/skins_data.rs"));
}
pub mod svg;
pub mod sysicon;
pub mod theme;
pub mod ui;
pub mod viewer;
pub mod x3f;
pub mod gprvc5;

#[cfg(test)]
mod artbench;

pub struct Rgba {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

pub struct Thumb {
    pub img: Rgba,
    /// 内嵌预览直接来的，没解全图
    pub from_preview: bool,
}

/// 缩略图的固定模板尺寸：**全软件只有这一档，编译期定死，和滑块、系统缩放、
/// DPI 全无关**（他 2026-11-13 定）。主界面格子、画布模式那根线、别处要一张
/// 小图的地方都读它；解码、缓存、以图搜图指纹三件事共用同一对 key。
/// 换一个数字就是换一本账、多一档，不许按运行环境现算。
///
/// 2026-11-13 由 181×125 提到 226×156：他的 125% 屏上卡片最大是 252×189 物理像素，
/// 181×125 的源被放大 1.5 倍，满屏都糊。156 = 125 档 × 1.25，覆盖到滑块 125 那档
/// 仍 1:1；最大档（150）只剩 1.21 倍轻微放大。像素 1.56 倍，缓存实测约 5.9→11 KB/张。
pub const THUMB_TIER: (u32, u32) = (226, 156);

/// 看图用：BGRA 行对齐位图 + 原图尺寸
pub struct View {
    pub w: u32,
    pub h: u32,
    pub nw: u32,
    pub nh: u32,
    pub px: Vec<u8>,
}

/// 落盘文件名里共用的时间戳：2026-10-21_014530。
pub unsafe fn stamp_now() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let st = GetLocalTime();
    format!(
        "{:04}-{:02}-{:02}_{:02}{:02}{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}

/// 进程峰值工作集（MB）。看图这条线只用这一个口径量内存。
pub fn peak_mb() -> f64 {
    use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::GetCurrentProcess;
    unsafe {
        let mut c = PROCESS_MEMORY_COUNTERS::default();
        c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let _ = K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb);
        c.PeakWorkingSetSize as f64 / 1048576.0
    }
}
