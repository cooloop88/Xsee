//! RAW 显影基准：同一张图反复显影计时（decode+demosaic+ART色彩链+畸变），
//! 输出 BGRA 不落盘，只打印耗时与头部校验和防"跑了个寂寞"。
//! 可选第三参存 PNG（额外跑一轮不计时的显影专门用于存盘，不污染计时）；
//! 存盘前自动裁掉遮罩黑边（margin 条），让画面区跟其他软件的全幅对齐。
//! 跑法：`XSEE_RAW_TIME=1 cargo run --release --bin rawbench -- <file> [iters] [save.png]`

/// 从四边向内找第一条"有内容"的行/列（遮罩 margin 条显影出来是黑的）。
fn trim_black_border(w: usize, h: usize, bgra: &[u8]) -> (usize, usize, usize, usize) {
    let lum = |x: usize, y: usize| -> u32 {
        let i = (y * w + x) * 4;
        let (b, g, r) = (bgra[i] as u32, bgra[i + 1] as u32, bgra[i + 2] as u32);
        r.max(g).max(b)
    };
    let row_has_content = |y: usize| -> bool { (0..w).step_by(4).any(|x| lum(x, y) > 12) };
    let col_has_content = |x: usize| -> bool { (0..h).step_by(4).any(|y| lum(x, y) > 12) };
    let mut l = 0usize;
    while l + 1 < w && !col_has_content(l) { l += 1; }
    let mut t = 0usize;
    while t + 1 < h && !row_has_content(t) { t += 1; }
    let mut r = w;
    while r > l + 1 && !col_has_content(r - 1) { r -= 1; }
    let mut b = h;
    while b > t + 1 && !row_has_content(b - 1) { b -= 1; }
    (l, t, r - l, b - t)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = match args.get(1) {
        Some(p) => p.clone(),
        None => {
            eprintln!("usage: rawbench <file> [iters] [save.png]");
            std::process::exit(2);
        }
    };
    let iters: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(3);
    let save_path = args.get(3).cloned();
    let mut last: Option<(u32, u32, Vec<u8>)> = None;
    for i in 0..iters {
        let t = std::time::Instant::now();
        let r = xsee_host::rawdev::develop_bgra_core(&path, (0, 0));
        let dt = t.elapsed();
        match r {
            Some((w, h, bgra)) => {
                // 头部校验和：确认真的出了全幅数据，且每轮结果一致（缓存没骗人）。
                let mut sum: u64 = 0;
                for b in bgra.iter().step_by(1024) {
                    sum += *b as u64;
                }
                println!(
                    "RAWBENCH run{} {:>9.1?}  {}x{}  bytes={:8}  checksum={sum:x}",
                    i, dt, w, h, bgra.len()
                );
                last = Some((w, h, bgra));
            }
            None => {
                println!("RAWBENCH run{} {:>9.1?}  FAILED", i, dt);
            }
        }
    }
    // 存盘走独立的未计时显影：横评对比图要各家同画幅，先裁掉遮罩黑边。
    if let Some(sp) = save_path {
        let t = std::time::Instant::now();
        if let Some((w, h, bgra)) = xsee_host::rawdev::develop_bgra_core(&path, (0, 0)) {
            let (x, y, cw, ch) = trim_black_border(w as usize, h as usize, &bgra);
            println!(
                "RAWBENCH save: trim 黑边 ({x},{y}) -> {cw}x{ch}（原 {w}x{h}）"
            );
            let mut rgba = Vec::with_capacity(cw * ch * 4);
            for row in 0..ch {
                let src = ((y + row) * w as usize + x) * 4;
                let line = &bgra[src..src + cw * 4];
                for px in line.chunks_exact(4) {
                    rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
                }
            }
            let img = image::RgbaImage::from_raw(cw as u32, ch as u32, rgba)
                .expect("png 尺寸不匹配");
            img.save(&sp).unwrap_or_else(|e| eprintln!("save 失败: {e}"));
            println!("RAWBENCH save+trim+encode {:>9.1?} -> {sp}", t.elapsed());
        }
    }
}
