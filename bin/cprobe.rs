#![windows_subsystem = "console"]

// 坏文件探针：一个进程只解一张，成功/失败/崩了全看退出码。
//   0 = 正常返回（解开了或干净地报错）
//   101 = Rust panic
//   0xC0000005 之类 = 原生崩溃（访问越界），这种 catch_unwind 兜不住，只能靠子进程隔离
// usage: cprobe <文件>
use std::io::Write;

fn main() {
    let Some(path) = std::env::args().skip(1).next() else {
        eprintln!("用法：cprobe <文件>");
        std::process::exit(2);
    };
    xsee_host::job::init_com();
    print!("{path}");
    let _ = std::io::stdout().flush();
    let t = std::time::Instant::now();
    match xsee_host::job::make(&path, xsee_host::THUMB_TIER.0, xsee_host::THUMB_TIER.1) {
        Ok(th) => println!(
            "  OK  {}x{}  {:.0} ms",
            th.img.w,
            th.img.h,
            t.elapsed().as_secs_f64() * 1000.0
        ),
        Err(e) => println!("  ERR {e}  {:.0} ms", t.elapsed().as_secs_f64() * 1000.0),
    }
}
