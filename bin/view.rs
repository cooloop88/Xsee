#![windows_subsystem = "windows"]

fn main() {
    // 后台提前初始化显卡/编译着色器（约 0.8s），不阻塞界面启动；
    // 这样第一次打开 RAW 时锐化不用等显卡，预览档也能走 GPU。
    std::thread::spawn(xsee_host::gpu::warmup);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let some = args.first().cloned().unwrap_or_default();
    if some.is_empty() || some.starts_with('-') {
        eprintln!("用法: view <文件夹或某张图>");
        std::process::exit(2);
    }
    xsee_host::viewer::run_cli(&some);
}
