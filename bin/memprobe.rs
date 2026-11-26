//! 内存探针：不开 GUI，直接驱动与编辑器同一条 GPU 编辑链，逐帧量进程内存
//! 与各常驻/缓存缓冲的字节数。用来回答「进编辑后内存会不会持续涨」。
//!
//! 用法: memprobe.exe <图片路径> [轮数]
//!
//! 输出口径：
//!   ws   = 工作集（任务管理器「内存」那一列）
//!   priv = 提交大小里的私有部分（PROCESS_MEMORY_COUNTERS.PagefileUsage）
//!   res  = gpu_session 常驻显存套数 x 估算 MB（bgra_in 4 + ws 12 + bgra_out 4）
//!   pipe = gpu_pipe 具名临时缓冲缓存条目数 x 总 MB
//!   base_bgra = base 的 RGBA→BGRA 缓存（GPU 权威路径应为 0）
#![allow(unsafe_op_in_unsafe_fn)]

use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::GetCurrentProcess;

fn mem() -> (u64, u64) {
    unsafe {
        let mut c = PROCESS_MEMORY_COUNTERS::default();
        c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb);
        (c.WorkingSetSize as u64, c.PagefileUsage as u64)
    }
}

fn mb(b: u64) -> u64 {
    b / 1048576
}

fn line(tag: &str) {
    let (ws, pv) = mem();
    let (rn, rb) = xsee_host::gpu_session::mem_stats();
    let (bn, bb) = xsee_host::gpu_pipe::mem_stats();
    println!(
        "{tag:<18} ws={:>5}MB priv={:>5}MB | res={}x{}MB pipe={}x{}MB base_bgra={}MB",
        mb(ws),
        mb(pv),
        rn,
        mb(rb),
        bn,
        mb(bb),
        mb(xsee_host::gpu_session::base_bgra_bytes() as u64),
    );
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let Some(path) = a.first() else {
        eprintln!("用法: memprobe <图片> [轮数]   或   memprobe --synth <宽> <高> [轮数]");
        return;
    };
    unsafe { std::env::set_var("XSEE_GPU_DISP", "1") };

    // --synth W H：不依赖外部文件生成合成图，用来把「规模问题」和「kernel 本身
    // 有问题」切开——小图能过、大图挂，就是分组/显存规模问题。
    let (rounds, img) = if path == "--synth" {
        let w: u32 = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(1024);
        let h: u32 = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(768);
        let rounds: usize = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(20);
        let img = image::RgbaImage::from_fn(w, h, |x, y| {
            image::Rgba([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8, 255])
        });
        (rounds, img)
    } else {
        let rounds: usize = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(20);
        (rounds, image::open(path).expect("decode failed").to_rgba8())
    };
    let (w, h) = (img.width(), img.height());
    println!("img {w}x{h} raw={}MB rounds={rounds}", mb((w as u64) * (h as u64) * 4));
    line("0 decode");

    if let Err(e) = xsee_host::gpu_session::set_base_from_rgba(img.as_raw(), w, h) {
        eprintln!("base upload FAIL: {e}");
        return;
    }
    line("1 upload");

    // 一组覆盖两类路径的算子：
    // - 点算子（ToLinear/Exposure/WB/Saturation/ToDisplay）走 gpu_session 自己的 cmd；
    // - Sharpen / TextureBoost 走 gpu_pipe::Chain（吃 BUF_CACHE 的全幅临时缓冲），
    //   正是「继续编辑内存暴涨」那条路。
    let ops_all = vec![
        xsee_host::gpu_session::Op::ToLinear,
        xsee_host::gpu_session::Op::Exposure { comp: 8.0, black: 0.0 },
        xsee_host::gpu_session::Op::WhiteBalance { rr: 1.04, gg: 1.0, bb: 0.97 },
        xsee_host::gpu_session::Op::Sharpen { sigma: 0.6, amount: 0.8 },
        xsee_host::gpu_session::Op::Saturation { sat: 8.0, vib: 0.0 },
        xsee_host::gpu_session::Op::TextureBoost {
            strength: 0.5,
            // 默认 10 是压力档（半径 36/144）。ART 界面实际固定 detailthreshold=0.2
            // （半径 1/4），要复现用户现场就设 XSEE_TB_DETAIL=0.2。
            detail: std::env::var("XSEE_TB_DETAIL")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(10.0),
            iterations: 1,
        },
        xsee_host::gpu_session::Op::ToDisplay,
    ];
    // XSEE_ONLY_OP=k：只跑第 k 个算子（单独一个进程一次），用来定位到底哪个
    // kernel 在大尺寸上把 GPU 打挂。小图全过、大图挂，就缩到具体那一条。
    // XSEE_SKIP_OP=k：排除第 k 个算子，验证「去掉它之后大图能否整链跑通」。
    let only: Option<usize> = std::env::var("XSEE_ONLY_OP").ok().and_then(|s| s.parse().ok());
    let skip: Option<usize> = std::env::var("XSEE_SKIP_OP").ok().and_then(|s| s.parse().ok());
    let ops: Vec<_> = if let Some(k) = only {
        match ops_all.into_iter().nth(k) {
            Some(one) => {
                println!("only op #{k}");
                vec![one]
            }
            None => return,
        }
    } else if let Some(k) = skip {
        let all = ops_all.into_iter().enumerate()
            .filter(|(i, _)| *i != k)
            .map(|(_, o)| o)
            .collect::<Vec<_>>();
        println!("skip op #{k}");
        all
    } else {
        ops_all
    };

    for i in 0..rounds {
        if let Err(e) = xsee_host::gpu_session::run_gpu(&ops) {
            eprintln!("run_gpu[{i}] FAIL: {e}");
            break;
        }
        if i % 2 == 0 || i + 1 == rounds {
            line(&format!("{} frame", i + 2));
        }
    }

    // 同一份原图（指针不变）重复上传：必须命中判重，内存不应上涨。
    let before = mem();
    let _ = xsee_host::gpu_session::set_base_from_rgba(img.as_raw(), w, h);
    let after = mem();
    println!(
        "re-upload(same)    d_ws={}MB d_priv={}MB",
        mb(after.0.saturating_sub(before.0)),
        mb(after.1.saturating_sub(before.1))
    );
    line("re-upload after");

    match xsee_host::gpu_session::readback_current() {
        Ok((_, _, px)) => {
            println!("readback {}MB", mb(px.len() as u64));
            line("after readback");
        }
        Err(e) => eprintln!("readback FAIL: {e}"),
    }

    // ── 第一段：编辑窗关窗时真正做的事（放与图绑定的显存，留设备与管线）──
    xsee_host::gpu_session::release();
    xsee_host::gpu_pipe::release();
    line("released(buffers)");
    // 逐秒打点：这块钱是「立刻退」还是「过几秒才退」。
    for i in 1..=6 {
        std::thread::sleep(std::time::Duration::from_millis(1000));
        line(&format!("idle {i}s"));
    }
    // 重进编辑链（相当于再开一次编辑窗）：管线还在，首算子应当 ~10ms。
    let t = std::time::Instant::now();
    let ok = xsee_host::gpu_session::set_base_from_rgba(img.as_raw(), w, h).is_ok();
    println!("reopen upload: ok={ok} {}ms", t.elapsed().as_millis());
    let one = vec![xsee_host::gpu_session::Op::ToLinear];
    let t = std::time::Instant::now();
    let r = xsee_host::gpu_session::run_gpu(&one);
    println!("reopen first op: ok={} {}ms", r.is_ok(), t.elapsed().as_millis());
    let t = std::time::Instant::now();
    let r = xsee_host::gpu_session::run_gpu(&one);
    println!("reopen second op: ok={} {}ms", r.is_ok(), t.elapsed().as_millis());
    line("reopen done");

    // ── 第二段：彻底摘（管线 + 设备），看还能多省多少 ──
    xsee_host::gpu_session::release();
    xsee_host::gpu_pipe::release();
    if std::env::var_os("XSEE_KEEP_DEV").is_some() {
        println!("(keep device alive)");
    } else {
        xsee_host::gpu_session::release_pipelines();
        xsee_host::gpu_pipe::release_pipelines();
        xsee_host::dx12::release_shared();
    }
    line("pipes+dev dropped");
    for i in 1..=6 {
        std::thread::sleep(std::time::Duration::from_millis(1000));
        line(&format!("idle2 {i}s"));
    }
    // 再进一次：这次设备与管线都要重建，代价落在「reopen first op」上。
    let t = std::time::Instant::now();
    let ok = xsee_host::gpu_session::set_base_from_rgba(img.as_raw(), w, h).is_ok();
    println!("rebuild upload: ok={ok} {}ms", t.elapsed().as_millis());
    let t = std::time::Instant::now();
    let r = xsee_host::gpu_session::run_gpu(&one);
    println!("rebuild first op: ok={} {}ms", r.is_ok(), t.elapsed().as_millis());
    line("rebuild done");
}
