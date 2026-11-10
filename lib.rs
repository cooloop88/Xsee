pub mod anim;
pub mod appicon;
pub mod assoc;
pub mod cache;
pub mod clip;
pub mod catdb;
pub mod dec;
pub mod drag;
pub mod drop;
pub mod edit;
pub mod editor;
pub mod encode;
pub mod exsort;
pub mod extcmd;
pub mod fmticon;
pub mod floatwin;
pub mod frame;
pub mod fx;
pub mod glass;
pub mod glyphs;
pub mod hdr;
pub mod iconzoom;
pub mod job;
pub mod line;
pub mod menuicons;
pub mod pick;
pub mod pool;
pub mod preview;
pub mod psd;
pub mod refwin;
pub mod scan;
pub mod screen;
pub mod shot;
pub mod sim;
pub mod sysicon;
pub mod theme;
pub mod ui;
pub mod viewer;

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

/// 主界面格子、画布模式那根线、别要缩略图的地方共用这一档：同一个尺寸才共用同一份缓存，
/// 换一处写死一个数字就是多解一遍原图。
pub const THUMB_TIER: (u32, u32) = (181, 125);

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
