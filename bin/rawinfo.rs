#![windows_subsystem = "console"]

//! LibRaw 解码诊断：不显影，只打印 make/model、尺寸和 decode_file 的具体错误。
//! 排查「这张 RAW 为什么看不了」时先跑它，错误信息比查看器里那层 WIC 兜底清楚。
//! 用法：rawinfo <RAW 文件>

fn main() {
    // 显影链里 catch_unwind 会把 panic 吞成 None，这里把原始 panic 打到 stderr。
    std::panic::set_hook(Box::new(|info| {
        eprintln!("PANIC: {info}");
    }));
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("用法：rawinfo <RAW 文件>");
        std::process::exit(2);
    };
    println!("文件: {path}");
    let (make, model) = xsee_host::libraw::make_model(&path);
    println!("make={make:?} model={model:?}");
    println!("dims={:?} orientation={}", xsee_host::libraw::dims(&path), xsee_host::libraw::orientation(&path));
    match xsee_host::libraw::decode_file(&path) {
        Ok(c) => println!(
            "DECODE OK raw={}x{} crop={}x{} colors={} filters=0x{:X} max={} black={} cblack={:?} cam_mul={:?}",
            c.raw_width,
            c.raw_height,
            c.width,
            c.height,
            c.colors,
            c.filters,
            c.maximum,
            c.black,
            c.cblack,
            c.cam_mul
        ),
        Err(e) => println!("DECODE ERR {e}"),
    }
    match xsee_host::libraw::develop_planes(&path) {
        Ok((planes, w, h, wb, rgb, cm, pm, deconv)) => {
            println!(
                "PLANES OK {w}x{h} pixels={} wb={wb:?} pm={pm:?} deconv={deconv}",
                planes.len()
            );
            println!("rgb_cam={rgb:?}");
            println!("cmatrix={cm:?}");
            let (mk, md) = xsee_host::libraw::make_model(&path);
            println!("cam_for 表命中={}", xsee_host::art::cam_for(&mk, &md).is_some());
        }
        Err(e) => println!("PLANES ERR {e}"),
    }
    match xsee_host::libraw::develop_bgra_full(&path) {
        Ok((w, h, _)) => println!("DCFULL OK {w}x{h}"),
        Err(e) => println!("DCFULL ERR {e}"),
    }
    match xsee_host::rawdev::develop_bgra(&path) {
        Some((w, h, px)) => {
            let mean = px
                .chunks_exact(4)
                .map(|p| (p[0] as u32 + p[1] as u32 + p[2] as u32) / 3)
                .sum::<u32>() as f64
                / (w as usize * h as usize).max(1) as f64;
            println!("DEVELOP OK {w}x{h} mean={mean:.2}");
        }
        None => println!("DEVELOP ERR (None)"),
    }
}
