/// 查看器缩放口径探针：对一张图按查看器会要的几种盒子走看图线解码
/// （`decode_view_fast`：无可用预览的 RAW 半尺寸显影），
/// 报告每档实际出的宽高和耗时；XSEE_ZOOM_CONC=1 时两线程并发解（模拟
/// 查看器 quick+follow 两条线同时跑），每个结果落 PNG 并做像素体检
/// （缓冲长度、均值、方差）——抓"坏帧"用。
/// 用法: zoomprobe <图片>...
use xsee_host::job;

fn sanity(tag: &str, bw: u32, bh: u32, v: &xsee_host::View, dump: Option<&str>) {
    let expect = v.w as usize * v.h as usize * 4;
    let ok_len = v.px.len() == expect;
    // 均值/方差抓"白噪声帧"和"负片帧"
    let n = v.px.len() / 4;
    let (mut sum, mut sum2) = (0f64, 0f64);
    for p in v.px.chunks_exact(4) {
        let l = (p[0] as f64 + p[1] as f64 + p[2] as f64) / 3.0;
        sum += l;
        sum2 += l * l;
    }
    let mean = sum / n as f64;
    let var = sum2 / n as f64 - mean * mean;
    let verdict = if !ok_len {
        format!("!! 缓冲长度不对 px={} 应为 {}", v.px.len(), expect)
    } else if mean > 200.0 && var > 3000.0 {
        format!("!! 疑似坏帧：均值 {mean:.0} 方差 {var:.0}")
    } else {
        format!("ok 均值 {mean:.0} 方差 {var:.0}")
    };
    println!("   {tag:<14} 要 {bw}x{bh} -> 出 {}x{}  {verdict}", v.w, v.h);
    if let Some(path) = dump {
        let mut px = v.px.clone();
        for p in px.chunks_exact_mut(4) {
            p.swap(0, 2);
            p[3] = 0xFF;
        }
        if let Some(img) = image::RgbaImage::from_raw(v.w, v.h, px) {
            let _ = img.save(path);
        }
    }
}

fn main() {
    let paths: Vec<String> = std::env::args().skip(1).collect();
    let conc = std::env::var("XSEE_ZOOM_CONC").map(|v| v == "1").unwrap_or(false);
    let dump_dir = std::env::var("XSEE_ZOOM_DUMP").ok();
    job::init_com();
    xsee_host::cache::set_enabled(false);
    for path in &paths {
        let (nw, nh) = job::open_size(path).unwrap_or((0, 0));
        println!("== {path}\n   open_size = {nw}x{nh}");
        let _ = job::decode_view_fast(path, 640, 480, &mut |_| {});
        // 查看器各态要的盒子：适应窗口（画布一档）、滚轮放大、1:1 全幅
        let boxes: Vec<(u32, u32, &str)> = vec![
            (2560, 1300, "Fit 画布"),
            (4000, 2000, "放大 1.6x"),
            (nw.max(1), nh.max(1), "1:1 全幅"),
        ];
        if conc {
            // 并发复现：quick 线（Fit 盒）+ follow 线（全幅盒）同时解，来 6 轮
            for round in 0..6 {
                let paths = [
                    path.clone(),
                    path.clone(),
                ];
                let boxs = [(2560, 1300), (nw.max(1), nh.max(1))];
                let mut hs = Vec::new();
                for (i, (p, b)) in paths.iter().zip(boxs).enumerate() {
                    let p = p.clone();
                    let dir = dump_dir.clone();
                    hs.push(std::thread::spawn(move || {
                        let t = std::time::Instant::now();
                        match job::decode_view_fast(&p, b.0, b.1, &mut |_| {}) {
                            Ok(v) => {
                                let ms = t.elapsed().as_secs_f64() * 1000.0;
                                let dump = dir.as_ref().map(|d| {
                                    format!("{d}\\conc_r{round}_t{i}_{}x{}.png", v.w, v.h)
                                });
                                sanity(&format!("r{round} 线{i}"), b.0, b.1, &v, dump.as_deref());
                                println!("      ({ms:.0} ms)");
                            }
                            Err(e) => println!("   r{round} 线{i} 失败：{e}"),
                        }
                    }));
                }
                for h in hs {
                    let _ = h.join();
                }
            }
        } else {
            for (bw, bh, tag) in boxes {
                for round in 0..2 {
                    let t = std::time::Instant::now();
                    match job::decode_view_fast(path, bw, bh, &mut |_| {}) {
                        Ok(v) => {
                            let ms = t.elapsed().as_secs_f64() * 1000.0;
                            if round == 1 {
                                let dump = dump_dir
                                    .as_ref()
                                    .map(|d| format!("{d}\\ser_{tag}_{}x{}.png", v.w, v.h));
                                sanity(tag, bw, bh, &v, dump.as_deref());
                                println!("      ({ms:.0} ms)");
                            }
                        }
                        Err(e) => println!("   {tag} 失败：{e}"),
                    }
                }
            }
        }
    }
}
