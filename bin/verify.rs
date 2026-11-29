#![windows_subsystem = "console"]

// 这轮新加功能的离线判据。用法：
//   verify icc <图片>       解一张 512 的图，打像素校验和与三通道均值（外面拿 XSEE_ICC 开/关跑两遍对）
//   verify rot <图片>       复制一份，只改方向标记转四次，报每次的标记值与文件里变动的字节区间
//   verify io <路径>        报这块盘的寻道惩罚判定与据此定的并发上限
use std::io::Read;

fn fnv(b: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &x in b {
        h ^= x as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn icc(path: &str) {
    xsee_host::job::init_com();
    let v = match xsee_host::job::decode_view(path, 512, 512) {
        Ok(v) => v,
        Err(e) => {
            println!("解不开：{e}");
            return;
        }
    };
    // 像素是 BGRA
    let (mut b, mut g, mut r) = (0u64, 0u64, 0u64);
    let n = (v.w.max(1) * v.h.max(1)) as u64;
    for p in v.px.chunks_exact(4) {
        b += p[0] as u64;
        g += p[1] as u64;
        r += p[2] as u64;
    }
    println!(
        "{}x{} 校验和 {:016X} 均值 B{:.2} G{:.2} R{:.2}",
        v.w,
        v.h,
        fnv(&v.px),
        b as f64 / n as f64,
        g as f64 / n as f64,
        r as f64 / n as f64
    );
}

fn rot(path: &str) {
    let tmp = std::env::temp_dir().join(format!("xsee-rot-{}.jpg", std::process::id()));
    std::fs::copy(path, &tmp).expect("复制样本");
    let before = std::fs::read(&tmp).expect("读原件");
    let mut prev = before.clone();
    println!(
        "起始标记 {}",
        xsee_host::preview::orientation(&tmp.to_string_lossy())
    );
    for k in 1..=4 {
        if let Err(e) = xsee_host::edit::rotate_tag(&tmp.to_string_lossy(), 1) {
            println!("第 {k} 次转失败：{e}");
            return;
        }
        let now = std::fs::read(&tmp).expect("读回转后");
        let diff: Vec<usize> = now
            .iter()
            .zip(prev.iter())
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(i, _)| i)
            .collect();
        println!(
            "第 {k} 次右转 → 标记 {}  字节数 {}→{}  变了 {} 处 {:?}",
            xsee_host::preview::orientation(&tmp.to_string_lossy()),
            prev.len(),
            now.len(),
            diff.len(),
            &diff[..diff.len().min(4)]
        );
        prev = now;
    }
    let after = std::fs::read(&tmp).expect("读末态");
    println!(
        "转满四次回到起始：{}（文件字节完全一致：{}）",
        xsee_host::preview::orientation(&tmp.to_string_lossy()),
        after == before
    );
    let _ = std::fs::remove_file(&tmp);
}

fn io(path: &str) {
    let mut f = match xsee_host::fsx::open_read(path) {
        Ok(f) => f,
        Err(e) => {
            println!("打不开 {path}：{e}");
            return;
        }
    };
    let mut buf = [0u8; 1];
    let _ = f.read(&mut buf);
    println!(
        "{path} → 判定：{}",
        match xsee_host::pool::seek_penalty_pub(path) {
            Some(true) => "机械盘（吃寻道），同时读限 3 路",
            Some(false) => "固态/闪存（不吃寻道），同时读限 8 路",
            None => "问不到盘型（网络盘或非盘路径），不设限",
        }
    );
}

/// 让程序自己交代：屏那一头是什么档、这张图带没带档、这一张走不走色彩管理。
fn iccinfo(path: &str) {
    xsee_host::job::init_com();
    unsafe {
        use windows::Win32::Graphics::Imaging::*;
        use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).unwrap();
        println!("策略：{}", xsee_host::dec::icc_mode_name());
        print!("{}", xsee_host::dec::calibration_report());
        let (has, on) = xsee_host::dec::icc_diag(&factory, path);
        println!(
            "这张带内嵌 ICC：{}  实际走色彩管理：{}",
            if has { "是" } else { "否" },
            if on {
                "是"
            } else {
                "否（屏是 sRGB 或图没带档，跳过恒等变换）"
            }
        );
    }
}

/// RAW 真解码诊断：这张为什么一直在显示机内预览。
/// 正常应该是「认得 → 显影成功 → decode_view 成功」三行全过；
/// 任何一行掉成「不认得 / 失败 / 没有」，说明真解码没走通，界面只能看内嵌预览。
/// `develop_bgra` 里所有错误都被 `?` 吞成 None，这里是唯一能看到原因的地方。
fn raw(path: &str) {
    xsee_host::job::init_com();
    let mb = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0) as f64 / 1048576.0;
    println!("路径         {path}");
    println!("大小         {mb:.1} MB");
    println!("is_raw       {}", xsee_host::preview::is_raw(path));
    println!("真解码开关   {}", xsee_host::job::raw_dev_on());
    let (sn, so) = xsee_host::preview::sniff_orient(path);
    println!("嗅探         尺寸 {sn:?} 方向 {so}（None = 头里认不出，查看器会拿 1×1 兜底）");
    match xsee_host::job::open_size(path) {
        Ok((w, h)) => println!("头里尺寸     {w}×{h}（摆正后）"),
        Err(e) => println!("头里尺寸     读不出：{e}"),
    }
    println!(
        "rawler 框     {:?}  方向 {:?}",
        xsee_host::rawdev::pixel_size(path),
        xsee_host::rawdev::orientation(path)
    );
    match xsee_host::job::embedded_view(path, 10_000, 10_000) {
        Some(v) => println!("档内预览     {}×{}（原图口径 {}×{}）", v.w, v.h, v.nw, v.nh),
        None => println!("档内预览     没有"),
    }
    match rawler::decode_file(path) {
        Ok(r) => {
            println!(
                "rawler       认得 {} {}（{} {}）{}×{} cpp{} bps{}",
                r.make, r.model, r.clean_make, r.clean_model, r.width, r.height, r.cpp, r.bps
            );
            // 白平衡与相机矩阵：显影偏色的两个源头，缺哪条一眼看出来。
            println!(
                "白平衡       R{} G{} B{} G2{}",
                r.wb_coeffs[0], r.wb_coeffs[1], r.wb_coeffs[2], r.wb_coeffs[3]
            );
            if r.color_matrix.is_empty() {
                println!("相机矩阵     无（显影退回恒等矩阵，颜色必偏）");
            } else {
                println!("相机矩阵     共 {} 条", r.color_matrix.len());
                for (illu, m) in &r.color_matrix {
                    println!(
                        "  光源{:?}  [{:.3} {:.3} {:.3} / {:.3} {:.3} {:.3} / {:.3} {:.3} {:.3}]",
                        illu, m[0], m[1], m[2], m[3], m[4], m[5], m[6], m[7], m[8]
                    );
                }
                let mut rows: Vec<(String, String)> = r
                    .color_matrix
                    .iter()
                    .map(|(k, m)| {
                        (
                            format!("{k:?}"),
                            m.iter().map(|v| format!("{v:.4}")).collect::<Vec<_>>().join(" "),
                        )
                    })
                    .collect();
                rows.sort();
                for (k, v) in rows {
                    println!("  {k:<12} {v}");
                }
            }
            let t = std::time::Instant::now();
            match rawler::imgop::develop::RawDevelop::default().develop_intermediate(&r) {
                Ok(i) => {
                    let d = i.dim();
                    println!("显影         成功 {}×{}  {}ms", d.w, d.h, t.elapsed().as_millis());
                }
                Err(e) => println!("显影         失败 {e}  {}ms", t.elapsed().as_millis()),
            }
        }
        Err(e) => println!("rawler       不认得：{e}"),
    }
    if let Ok((nw, nh)) = xsee_host::job::open_size(path) {
        let t = std::time::Instant::now();
        match xsee_host::job::decode_view(path, nw, nh) {
            Ok(v) => println!(
                "decode 1:1   {}×{}（要 {}×{}）{}ms",
                v.w,
                v.h,
                nw,
                nh,
                t.elapsed().as_millis()
            ),
            Err(e) => println!("decode 1:1   失败 {e}"),
        }
    }
    let t = std::time::Instant::now();
    match xsee_host::job::decode_view(path, 1600, 1000) {
        Ok(v) => println!(
            "decode_view  成功 {}×{}（原图口径 {}×{}）{}ms",
            v.w,
            v.h,
            v.nw,
            v.nh,
            t.elapsed().as_millis()
        ),
        Err(e) => println!("decode_view  失败 {e}  {}ms", t.elapsed().as_millis()),
    }
}

/// 缩略图这一档到底出不出得来：成品尺寸、是不是占位灰块、耗时。
/// 顺手报「按原图尺寸该出多大」，差着就是尺寸没认出来、只能拿框尺寸兜底。
/// 基准用 `open_size`（摆正后口径，和出图同源），不能用嗅探的存储宽高——
/// 竖拍档两条口径差 90°，比出来全是假警报。
fn thumb(path: &str) {
    xsee_host::job::init_com();
    let (bw, bh) = xsee_host::THUMB_TIER;
    let t0 = std::time::Instant::now();
    let t = match xsee_host::job::decode(path, bw, bh) {
        Ok(t) => t,
        Err(e) => {
            println!("缩略图       失败 {e}");
            return;
        }
    };
    let ms = t0.elapsed().as_millis();
    let (w, h) = (t.img.w, t.img.h);
    let px = &t.img.px;
    let n = (px.len() / 4).min(400);
    let mut dull = 0usize;
    for i in 0..n {
        let o = i * 4;
        if px[o] == 56 && px[o + 1] == 60 && px[o + 2] == 68 {
            dull += 1;
        }
    }
    let ph = n > 0 && dull == n;
    println!(
        "缩略图       {w}×{h}  {}  {ms}ms{}",
        if ph { "占位灰块（预览/ WIC / image 三段全废）" } else { "正常出图" },
        if t.from_preview { "  来源=档内预览" } else { "  来源=整幅解码" }
    );
    match xsee_host::job::open_size(path) {
        Ok((nw, nh)) => {
            let (ew, eh) = xsee_host::dec::fit_cover(nw, nh, bw, bh);
            if (ew, eh) != (w, h) {
                println!(
                    "               应为 {ew}×{eh}（按原图 {nw}×{nh} 等比），差 {:+}×{:+}",
                    w as i64 - ew as i64,
                    h as i64 - eh as i64
                );
            }
        }
        Err(_) => println!("               原图尺寸读不出，只能按框 {bw}×{bh} 出图（比例会歪）"),
    }
}

/// 显影出来的颜色与相机自己那张 JPEG 差多少：3×3 网格逐点比 RGB。
/// rawler 默认链（Rescale→Demosaic→WB→Calibrate→SRgb）**没有色调曲线**，
/// 若整片偏暗偏灰，这张表会把差距照出来；差得离谱则是相机矩阵那一步的问题。
fn rawcolor(path: &str) {
    xsee_host::job::init_com();
    let Some((w, h, bgra)) = xsee_host::rawdev::develop_bgra(path) else {
        println!("显影失败，没法比色");
        return;
    };
    println!("显影         {w}×{h}");
    // 基准直接用显影对齐时看的那张（内嵌预览，没有预览段就是 rawler 的缩略图），
    // 和 `align_look` 同源、同为存储方向，九个采样点才对得上号。
    let Some(rf) = xsee_host::rawdev::reference(path) else {
        println!("没有档内预览/缩略图，没有可比基准");
        return;
    };
    let (pw, ph, pv) = (rf.0, rf.1, rf.2.as_slice());
    println!("基准         {pw}×{ph}（机内 JPEG）");
    let at = |px: &[u8], w: u32, h: u32, fx: f64, fy: f64| -> (i64, i64, i64) {
        let x = ((fx * (w.max(1) as f64)) as u32).min(w.saturating_sub(1));
        let y = ((fy * (h.max(1) as f64)) as u32).min(h.saturating_sub(1));
        let o = ((y as usize) * w as usize + x as usize) * 4;
        if o + 3 < px.len() {
            (px[o + 2] as i64, px[o + 1] as i64, px[o] as i64)
        } else {
            (0, 0, 0)
        }
    };
    println!("            {:>15}  {:>15}  {:>14}", "显影 RGB", "机内 RGB", "差");
    // 基准可能是摆正过的（竖拍档的机内 JPEG 是转过的），按同一组相对坐标取点
    // 就对不上位置。四种 90° 摆法各算一遍，挑九点差最小的那套再逐点报。
    let at_rot = |t: usize, fx: f64, fy: f64| -> (i64, i64, i64) {
        let (u, v) = match t {
            1 => (1.0 - fy, fx),
            2 => (1.0 - fx, 1.0 - fy),
            3 => (fy, 1.0 - fx),
            _ => (fx, fy),
        };
        at(&pv, pw, ph, u, v)
    };
    let mut best_t = 0usize;
    let mut best_sum = i64::MAX;
    for t in 0..4 {
        let mut s = 0i64;
        for fy in [0.1, 0.5, 0.9] {
            for fx in [0.1, 0.5, 0.9] {
                let a = at(&bgra, w, h, fx, fy);
                let b = at_rot(t, fx, fy);
                s += (a.0 - b.0).abs() + (a.1 - b.1).abs() + (a.2 - b.2).abs();
            }
        }
        if s < best_sum {
            best_sum = s;
            best_t = t;
        }
    }
    if best_t != 0 {
        println!("（基准按旋转 {} 取点比对）", best_t * 90);
    }
    let (mut sr, mut sg, mut sb, mut n) = (0i64, 0i64, 0i64, 0i64);
    for fy in [0.1, 0.5, 0.9] {
        for fx in [0.1, 0.5, 0.9] {
            let a = at(&bgra, w, h, fx, fy);
            let b = at_rot(best_t, fx, fy);
            let d = (a.0 - b.0, a.1 - b.1, a.2 - b.2);
            println!(
                "  ({:.0}%,{:.0}%)  {:3},{:3},{:3}    {:3},{:3},{:3}    {:+4},{:+4},{:+4}",
                fx * 100.0,
                fy * 100.0,
                a.0,
                a.1,
                a.2,
                b.0,
                b.1,
                b.2,
                d.0,
                d.1,
                d.2
            );
            sr += d.0;
            sg += d.1;
            sb += d.2;
            n += 1;
        }
    }
    if n > 0 {
        println!(
            "  平均差      {:+.1} / {:+.1} / {:+.1}（正=显影比机内亮）",
            sr as f64 / n as f64,
            sg as f64 / n as f64,
            sb as f64 / n as f64
        );
    }
    // 整幅的分位与白裁切率：9 个点可能都落在中间调，看不出黑位抬高/高光爆掉。
    // 分位差 10 级以上说明影调整体没对齐，白裁切差 1 个点以上就是白点定得太低。
    let luma = |px: &[u8]| -> (i32, i32, i32, f64) {
        let mut v: Vec<u8> = px
            .chunks_exact(4)
            .step_by(7)
            .map(|p| (0.2126 * p[2] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[0] as f32) as u8)
            .collect();
        v.sort_unstable();
        let at = |f: f64| v[((v.len() - 1) as f64 * f) as usize] as i32;
        let clip = v.iter().filter(|&&x| x >= 254).count() as f64 * 100.0 / v.len() as f64;
        (at(0.01), at(0.5), at(0.99), clip)
    };
    let (a1, a5, a9, ac) = luma(&bgra);
    let (b1, b5, b9, bc) = luma(&pv);
    println!(
        "  整幅 1/50/99 分位  显影 {a1}/{a5}/{a9}   机内 {b1}/{b5}/{b9}   白裁切 {ac:.2}% / {bc:.2}%"
    );
    // 16×16 缩均后逐格比：场景细节滤掉，剩下的就是色调/颜色残差（点采样会被
    // 两边不同分辨率的细节污染，这个才是"调子差多少"的真数）。
    let cell = |px: &[u8], w: u32, h: u32| -> ([f32; 256], [f32; 256], [f32; 256], [u32; 256]) {
        let (w, h) = (w.max(1) as usize, h.max(1) as usize);
        let (mut r, mut g, mut b) = ([0f32; 256], [0f32; 256], [0f32; 256]);
        let mut n = [0u32; 256];
        let step = (w * h / 200_000).max(1);
        for i in (0..w * h).step_by(step) {
            let o = i * 4;
            if o + 2 >= px.len() {
                break;
            }
            let (x, y) = (i % w, i / w);
            let c = (y * 16 / h) * 16 + (x * 16 / w);
            r[c] += px[o + 2] as f32;
            g[c] += px[o + 1] as f32;
            b[c] += px[o] as f32;
            n[c] += 1;
        }
        for i in 0..256 {
            if n[i] > 0 {
                r[i] /= n[i] as f32;
                g[i] /= n[i] as f32;
                b[i] /= n[i] as f32;
            }
        }
        (r, g, b, n)
    };
    let (ar, ag, ab, an) = cell(&bgra, w, h);
    let (br, bg, bb, bn) = cell(&pv, pw, ph);
    // 显影是存储方向、有的预览是摆正过的：4 种 90° 摆法取残差最小的那套，
    // 不然竖拍档的格子全部错位，量出来是假残差。
    let cell_diff = |t: usize| -> (f64, f64, f64, f32, usize, usize) {
        let (mut sr2, mut sg2, mut sb2) = (0.0f64, 0.0f64, 0.0f64);
        let (mut worst, mut wc, mut ncell) = (0.0f32, 0usize, 0usize);
        for i in 0..256 {
            let (x, y) = (i % 16, i / 16);
            let (sx, sy) = match t {
                1 => (y, x),
                2 => (15 - x, y),
                3 => (x, 15 - y),
                4 => (15 - x, 15 - y),
                5 => (15 - y, x),
                6 => (y, 15 - x),
                7 => (15 - y, 15 - x),
                _ => (x, y),
            };
            let j = sy * 16 + sx;
            if an[j] == 0 || bn[i] == 0 {
                continue;
            }
            ncell += 1;
            let (dr, dg, db) =
                ((ar[j] - br[i]).abs(), (ag[j] - bg[i]).abs(), (ab[j] - bb[i]).abs());
            sr2 += dr as f64;
            sg2 += dg as f64;
            sb2 += db as f64;
            if dr.max(dg).max(db) > worst {
                worst = dr.max(dg).max(db);
                wc = i;
            }
        }
        (sr2, sg2, sb2, worst, wc, ncell)
    };
    let (mut best) = (f64::MAX, (0.0f64, 0.0f64, 0.0f64, 0.0f32, 0usize, 0usize));
    for t in 0..8 {
        let d = cell_diff(t);
        let total = d.0 + d.1 + d.2;
        if total < best.0 {
            best = (total, d);
        }
    }
    let (sr2, sg2, sb2, worst, wc, ncell) = best.1;
    if ncell > 0 {
        println!(
            "  16×16 缩均残差   平均 R{:.1} G{:.1} B{:.1}   最差格 {}±{:.0}（<5=调子已齐，>15=色调曲线没对上）",
            sr2 / ncell as f64,
            sg2 / ncell as f64,
            sb2 / ncell as f64,
            wc,
            worst
        );
    }
}

/// rawler 自己的 API 能给什么：按格式解析的缩略图/预览/全图、轻量元数据各自的
/// 尺寸与耗时。决定「RAW 缩略图和尺寸该走哪条」，而不是在外面按容器格式猜。
fn rawapi(path: &str) {
    use std::time::Instant;
    let src = match rawler::rawsource::RawSource::new(std::path::Path::new(path)) {
        Ok(s) => s,
        Err(e) => {
            println!("开档失败     {e}");
            return;
        }
    };
    let t = Instant::now();
    let d = match rawler::get_decoder(&src) {
        Ok(d) => d,
        Err(e) => {
            println!("识别失败     {e}");
            return;
        }
    };
    println!("识别解码器   {:?}  {}ms", d.format_hint(), t.elapsed().as_millis());
    let p = rawler::decoders::RawDecodeParams::default();
    for (name, kind) in [("缩略图 tb", 0u8), ("预览 pv", 1), ("全图 fl", 2)] {
        let t = Instant::now();
        let r = match kind {
            0 => d.thumbnail_image(&src, &p),
            1 => d.preview_image(&src, &p),
            _ => d.full_image(&src, &p),
        };
        let ms = t.elapsed().as_millis();
        match r {
            Ok(Some(img)) => println!("{name:<12} {}×{}  {ms}ms", img.width(), img.height()),
            Ok(None) => println!("{name:<12} 没有  {ms}ms"),
            Err(e) => println!("{name:<12} 报错 {e}  {ms}ms"),
        }
    }
    let t = Instant::now();
    match rawler::decode_dummy(&src) {
        Ok(r) => println!(
            "dummy        {}×{} cpp{}  {}ms",
            r.width,
            r.height,
            r.cpp,
            t.elapsed().as_millis()
        ),
        Err(e) => println!("dummy        失败 {e}  {}ms", t.elapsed().as_millis()),
    }
    let t = Instant::now();
    match rawler::decode_file(path) {
        Ok(r) => {
            let ms = t.elapsed().as_millis();
            println!("decode_file  {}×{} cpp{}  {ms}ms（含像素解压）", r.width, r.height, r.cpp);
            let f = |r: &rawler::imgop::Rect| format!("{}×{}@({},{})", r.d.w, r.d.h, r.p.x, r.p.y);
            println!(
                "active_area  {}",
                r.active_area.as_ref().map_or_else(|| "无".to_string(), |a| f(a))
            );
            println!(
                "crop_area    {}",
                r.crop_area.as_ref().map_or_else(|| "无".to_string(), |a| f(a))
            );
            println!(
                "fuji_rot     {}",
                r.fuji_rotation_width.map_or_else(|| "无".to_string(), |w| w.to_string())
            );
            let d = r
                .crop_area
                .as_ref()
                .or(r.active_area.as_ref())
                .map(|a| (a.d.w, a.d.h))
                .unwrap_or((r.width, r.height));
            println!("推算成图     {}×{}（比例 {:.4}）", d.0, d.1, d.0 as f64 / d.1 as f64);
        }
        Err(e) => println!("decode_file  失败 {e}"),
    }
}

/// 临时诊断：照查看器精确帧那条路解一张（`decode_view`），存成 PNG 直接看画面。
/// 用法：verify view <路径> [宽] [高]
fn view(a: &[String]) {
    xsee_host::job::init_com();
    let path = &a[2];
    let bw = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(1500);
    let bh = a.get(4).and_then(|s| s.parse().ok()).unwrap_or(1000);
    // 第 5 参 raw=1：强制真显影（全屏口径），并和预览优先帧做同盒 16×16 残差
    let force = a.get(5).and_then(|s| s.parse().ok()).unwrap_or(false);
    let t0 = std::time::Instant::now();
    let quick: std::sync::Mutex<Option<(u32, u32, Vec<u8>)>> = std::sync::Mutex::new(None);
    let v = match xsee_host::job::decode_view_emit(path, bw, bh, force, &mut |qv| {
        println!(
            "低清帧 {}×{}（原图 {}×{}）{}ms",
            qv.w, qv.h, qv.nw, qv.nh, t0.elapsed().as_millis()
        );
        *quick.lock().unwrap() = Some((qv.w, qv.h, qv.px.clone()));
    }) {
        Ok(v) => v,
        Err(e) => {
            println!("解不开：{e}");
            return;
        }
    };
    println!(
        "精确帧 {}×{}（原图 {}×{}）{}ms",
        v.w,
        v.h,
        v.nw,
        v.nh,
        t0.elapsed().as_millis()
    );
    if force {
        // 同盒对照：同一尺寸下解一版预览优先帧，逐格报显影帧的残差
        if let Ok(pv) = xsee_host::job::decode_view_emit(path, bw, bh, false, &mut |_| {}) {
            if pv.w == v.w && pv.h == v.h {
                let (mut sr, mut sg, mut sb) = (0f64, 0f64, 0f64);
                let n = (v.w as usize).min(v.h as usize) * (v.w as usize).max(v.h as usize);
                let step = (n / 100_000).max(1);
                let mut k = 0usize;
                for i in (0..n).step_by(step) {
                    let (a, b) = (&v.px[i * 4..i * 4 + 3], &pv.px[i * 4..i * 4 + 3]);
                    sr += (a[0] as i64 - b[0] as i64).abs() as f64;
                    sg += (a[1] as i64 - b[1] as i64).abs() as f64;
                    sb += (a[2] as i64 - b[2] as i64).abs() as f64;
                    k += 1;
                }
                if k > 0 {
                    println!(
                        "同盒残差(显影vs预览) 平均 R{:.1} G{:.1} B{:.1}",
                        sr / k as f64,
                        sg / k as f64,
                        sb / k as f64
                    );
                }
            }
        }
    }
    // 低清帧与精确帧同一显示口径的亮度均值：差多少就是换帧时的脸差
    if let Some((_, _, qpx)) = quick.into_inner().unwrap() {
        let mean = |px: &[u8]| -> f64 {
            let chunks = px.chunks_exact(4);
            let total = chunks.len();
            if total == 0 {
                return 0.0;
            }
            let step = (total / 40_000).max(1);
            let (mut n, mut s) = (0usize, 0f64);
            for p in chunks.step_by(step) {
                s += (p[0] as f64 + p[1] as f64 + p[2] as f64) / 3.0;
                n += 1;
            }
            s / n as f64
        };
        println!(
            "同口径亮度均值   低清 {:.1} / 精确 {:.1}",
            mean(&qpx),
            mean(&v.px)
        );
    }
    let out = std::env::var("XSEE_DUMP_VIEW").unwrap_or_else(|_| {
        std::env::temp_dir()
            .join("xsee-view.png")
            .to_string_lossy()
            .into_owned()
    });
    let mut rgb = Vec::with_capacity(v.px.len() / 4 * 3);
    for p in v.px.chunks_exact(4) {
        rgb.extend_from_slice(&[p[2], p[1], p[0]]);
    }
    if let Some(img) = image::RgbImage::from_raw(v.w, v.h, rgb) {
        let _ = img.save(&out);
        println!("已存 {out}");
    }
}
/// 低清进度帧诊断：显影中途那张同脸低清帧出不出、长什么样、和正片差多少。
/// 用法：verify staged <路径>
/// 先后打印低清/正片的尺寸、到达时刻、均值亮度；PNG 落 %TEMP% 可直接看。

/// 噪点溯源：画面上的 grain 是传感器原生的，还是显影管线带来的。
/// 取显影图里最平的几块 48×48，同一相对位置分别量三张图的 σ（标准差）：
/// 缩放后 CFA 原始数据（原生）／显影成片（所显示的）／机内预览（相机降噪后）。
/// 用法：verify noise <路径>
fn noise(path: &str) {
    xsee_host::job::init_com();
    for (k, v) in xsee_host::exif::rows(path) {
        if k.contains("ISO") || k.contains("感光") {
            println!("{k}: {v}");
        }
    }
    let Some((dw, dh, dbgra)) = xsee_host::rawdev::develop_bgra(path) else {
        println!("显影失败");
        return;
    };
    let luma = |px: &[u8], i: usize| -> f32 {
        let p = &px[i * 4..i * 4 + 4];
        0.299 * p[2] as f32 + 0.587 * p[1] as f32 + 0.114 * p[0] as f32
    };
    // 机内预览（相机降噪后的参照脸）
    let prev = xsee_host::job::embedded_view(path, 10_000, 10_000);
    // 原生：缩放后（黑白位归一）的 CFA 数据，按色分桶量 σ（避免色差冒充噪声）
    let noise_cfa = |rx: usize, ry: usize, rw: usize, rh: usize| -> Option<f32> {
        let raw = rawler::decode_file(path).ok()?;
        let mut scaled = raw.clone();
        scaled.apply_scaling().ok()?;
        let src = scaled.data.as_f32();
        let cfa = match &scaled.photometric {
            rawler::rawimage::RawPhotometricInterpretation::Cfa(c) => c.cfa.clone(),
            _ => return None,
        };
        // 显影坐标 → CFA 坐标（active_area 里有偏移就近似忽略，量噪声够了）
        let sx = rx * scaled.width / dw.max(1) as usize;
        let sy = ry * scaled.height / dh.max(1) as usize;
        let sw = (rw * scaled.width / dw.max(1) as usize).min(scaled.width - sx).max(4);
        let sh = (rh * scaled.height / dh.max(1) as usize).min(scaled.height - sy).max(4);
        let mut acc: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for y in 0..sh {
            for x in 0..sw {
                let c = (cfa.color_at((sy + y) % cfa.height, (sx + x) % cfa.width) as usize).min(2);
                acc[c].push(src[(sy + y) * scaled.width + sx + x]);
            }
        }
        let std = |v: &[f32]| -> f32 {
            if v.len() < 8 {
                return 0.0;
            }
            let m = v.iter().sum::<f32>() / v.len() as f32;
            (v.iter().map(|x| (x - m) * (x - m)).sum::<f32>() / v.len() as f32).sqrt()
        };
        let mut s = 0.0;
        for a in &acc {
            s += std(a);
        }
        Some(s / 3.0)
    };
    // 在显影图上找最平的 3 块 48×48（块内 σ 最小 = 场景最平，噪声才量得准）
    let bs = 48usize;
    let mut blocks: Vec<(f32, usize, usize)> = Vec::new();
    for by in (bs..dh as usize - bs).step_by(bs) {
        for bx in (bs..dw as usize - bs).step_by(bs) {
            let mut v = Vec::with_capacity(bs * bs);
            for y in 0..bs {
                for x in 0..bs {
                    v.push(luma(&dbgra, (by + y) * dw as usize + bx + x));
                }
            }
            let m = v.iter().sum::<f32>() / v.len() as f32;
            let s = (v.iter().map(|x| (x - m) * (x - m)).sum::<f32>() / v.len() as f32).sqrt();
            // 过曝白块/死黑块没有参考价值（σ≈0 但量的是削顶）；噪声的主场在阴影/中间调
            if (30.0..=120.0).contains(&m) {
                blocks.push((s, bx, by));
            }
        }
    }
    blocks.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    println!(
        "显影 {}×{}，取最平 3 块 {}×{} 量噪声 σ（0-255 口径）",
        dw, dh, bs, bs
    );
    for (s0, bx, by) in blocks.iter().take(3) {
        let dev = {
            let mut v = Vec::new();
            for y in 0..bs {
                for x in 0..bs {
                    v.push(luma(&dbgra, (by + y) * dw as usize + bx + x));
                }
            }
            let m = v.iter().sum::<f32>() / v.len() as f32;
            (m, (v.iter().map(|x| (x - m) * (x - m)).sum::<f32>() / v.len() as f32).sqrt())
        };
        let prev = prev.as_ref().and_then(|pv| {
            let px = bx * pv.w as usize / dw.max(1) as usize;
            let py = by * pv.h as usize / dh.max(1) as usize;
            let pw2 = (bs * pv.w as usize / dw.max(1) as usize).max(4);
            let ph2 = (bs * pv.h as usize / dh.max(1) as usize).max(4);
            if px + pw2 > pv.w as usize || py + ph2 > pv.h as usize {
                return None;
            }
            let mut v = Vec::new();
            for y in 0..ph2 {
                for x in 0..pw2 {
                    v.push(luma(&pv.px, (py + y) * pv.w as usize + px + x));
                }
            }
            let m = v.iter().map(|x| *x as f64).sum::<f64>() / v.len() as f64;
            Some((m as f32, (v.iter().map(|x| { let d = *x as f64 - m; (d * d) as f32 }).sum::<f32>() / v.len() as f32).sqrt()))
        });
        let native = noise_cfa(*bx, *by, bs, bs).unwrap_or(0.0) * 255.0; // CFA 是 0-1 归一，×255 对齐 0-255 口径
        // 场景起伏也算进块内 σ：三边同块同景，互相之间可比
        println!(
            "块({},{}) 平直度σ{:.1}  原生CFA {:.1}  显影 {:.1}(均值{:.0})  机内预览 {}",
            bx,
            by,
            s0,
            native,
            dev.1,
            dev.0,
            prev.map_or("—".into(), |(m, s)| format!("{:.1}(均值{:.0})", s, m))
        );
    }
    println!("判读：显影 σ ≈ 原生 CFA σ → 噪点是传感器原生的；机内预览 σ 小一个量级 → 相机自己降噪过");
}

/// 一个档里"自带的东西"到底有哪些：扫字节那份预览、rawler 那份预览、
/// 合并口径拿到的预览、方向、缩略图走的是哪条来源。用来回答"这个格式有没有预览"，
/// 不去显影、不去整幅解码——只读档。
fn prev(path: &str) {
    xsee_host::job::init_com();
    let sz = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0) as f64 / 1048576.0;
    println!("文件         {path}  {sz:.1} MB");
    println!("is_raw       {}", xsee_host::preview::is_raw(path));
    let scan = xsee_host::preview::raw_preview(path)
        .and_then(|b| xsee_host::preview::size_of_bytes(&b));
    match scan {
        Some((w, h)) => println!("扫字节预览   {w}×{h}"),
        None => println!("扫字节预览   无"),
    }
    match xsee_host::rawdev::preview(path) {
        Some((w, h, _)) => println!("rawler预览   {w}×{h}"),
        None => println!("rawler预览   无"),
    }
    match xsee_host::job::embedded_view(path, 10_000, 10_000) {
        Some(v) => println!("合并预览     {}×{}（原图口径 {}×{}）", v.w, v.h, v.nw, v.nh),
        None => println!("合并预览     无"),
    }
    println!("方向         {}", xsee_host::preview::orientation(path));
    let (bw, bh) = xsee_host::THUMB_TIER;
    let t0 = std::time::Instant::now();
    match xsee_host::job::decode(path, bw, bh) {
        Ok(t) => {
            let ms = t0.elapsed().as_millis();
            let px = &t.img.px;
            let n = (px.len() / 4).min(400);
            let mut dull = 0usize;
            for i in 0..n {
                let o = i * 4;
                if px[o] == 56 && px[o + 1] == 60 && px[o + 2] == 68 {
                    dull += 1;
                }
            }
            let ph = n > 0 && dull == n;
            println!(
                "缩略图       {}×{}  {}  {ms}ms{}",
                t.img.w,
                t.img.h,
                if ph { "占位灰块" } else { "正常出图" },
                if t.from_preview { "  来源=档内预览" } else { "  来源=整幅解码" }
            );
        }
        Err(e) => println!("缩略图       失败 {e}"),
    }
}

/// 连开三次同一张：第一次是冷口径（WIC 探路、参照图还没缓存），
/// 后两次是用户实际翻页时的稳态。全屏口径 = `force_raw`。
fn spd(path: &str) {
    xsee_host::job::init_com();
    for i in 0..3 {
        let t = std::time::Instant::now();
        let v = xsee_host::job::decode_view_emit(path, 1920, 1080, true, &mut |_| {});
        let ms = t.elapsed().as_millis();
        match v {
            Ok(v) => println!("第{}次  {ms}ms  {}×{}", i + 1, v.w, v.h),
            Err(e) => println!("第{}次  失败 {e}", i + 1),
        }
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 2 {
        eprintln!("用法：verify <icc|iccinfo|iccset|iccramp|iccdev|raw|thumb|rawcolor|rawapi|prev|spd|rot|io> <路径>");
        eprintln!("  raw <相机档>   真解码为什么没走通：认得/显影/出图三关逐条报原因");
        eprintln!("  thumb <路径>   缩略图这一档出不出得来：尺寸/是否灰块/耗时");
        eprintln!("  rawcolor <相机档>  显影 vs 机内 JPEG 逐点比色（查颜色不对）");
        eprintln!("  rawapi <相机档>  rawler 自带的预览/元数据能力与耗时");
        eprintln!("  view <相机档> [宽] [高]  照查看器精确帧那条路解一张并存 PNG（XSEE_DUMP_VIEW 指定文件名）");
        eprintln!("  iccset <x.icm|auto> [设备名]  手指定屏档；给设备名=只在那块屏上用");
        eprintln!("  iccramp              只看屏档与校准曲线加载没有（不要图片）");
        eprintln!("  iccdev               列出所有显示器的设备名");
        return;
    }
    if a[1] == "iccramp" {
        print!("{}", xsee_host::dec::calibration_report());
        return;
    }
    if a[1] == "iccdev" {
        for m in xsee_host::dec::monitors() {
            println!(
                "{}{}  {}×{}  左上({}, {})",
                m.dev,
                if m.primary { "（主屏）" } else { "" },
                m.w,
                m.h,
                m.x,
                m.y
            );
        }
        return;
    }
    if a.len() < 3 {
        eprintln!("用法：verify <icc|iccinfo|iccset|raw|rot|io> <路径>");
        return;
    }
    match a[1].as_str() {
        "icc" => icc(&a[2]),
        "view" => view(&a),
        "wicraw" => {
            xsee_host::job::init_com();
            let bw = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(5760);
            let bh = a.get(4).and_then(|s| s.parse().ok()).unwrap_or(3840);
            let t0 = std::time::Instant::now();
            match xsee_host::job::decode_view_wic(&a[2], bw, bh) {
                Ok(v) => {
                    println!("wicraw {}×{} {}ms", v.w, v.h, t0.elapsed().as_millis());
                    let out = std::env::var("XSEE_DUMP_VIEW")
                        .unwrap_or_else(|_| std::env::temp_dir().join("xsee-wicraw.png").to_string_lossy().into_owned());
                    let mut rgb = Vec::with_capacity(v.px.len() / 4 * 3);
                    for p in v.px.chunks_exact(4) {
                        rgb.extend_from_slice(&[p[2], p[1], p[0]]);
                    }
                    if let Some(img) = image::RgbImage::from_raw(v.w, v.h, rgb) {
                        let _ = img.save(&out);
                        println!("已存 {out}");
                    }
                }
                Err(e) => println!("wicraw 失败 {e}"),
            }
        }
        "forceraw" => {
            xsee_host::job::init_com();
            let t0 = std::time::Instant::now();
            match xsee_host::job::decode_view_raw(&a[2], 2160, 1440) {
                Ok(v) => println!(
                    "forceraw {}×{}（原图 {}×{}）{}ms",
                    v.w, v.h, v.nw, v.nh, t0.elapsed().as_millis()
                ),
                Err(e) => println!("forceraw 失败 {e}"),
            }
        }
        "noise" => noise(&a[2]),
        "iccinfo" => iccinfo(&a[2]),
        "iccset" => {
            if a[2].eq_ignore_ascii_case("auto") {
                xsee_host::theme::ui_put(xsee_host::dec::ICC_DISPLAY_PREF, None);
                println!("屏档已交回系统口径（一秒内生效）");
            } else {
                let dev = a.get(3).map(|s| s.trim()).unwrap_or("");
                let val = if dev.is_empty() {
                    a[2].clone()
                } else {
                    format!("{dev}|{}", a[2])
                };
                xsee_host::theme::ui_put(xsee_host::dec::ICC_DISPLAY_PREF, Some(val.as_str()));
                println!(
                    "屏档已设为：{}{}（一秒内生效；文件不在了会自动忽略）",
                    a[2],
                    if dev.is_empty() {
                        "（所有屏）".to_string()
                    } else {
                        format!("（只用于 {dev}）")
                    }
                );
            }
        }
        "raw" => raw(&a[2]),
        "thumb" => thumb(&a[2]),
        "rawcolor" => rawcolor(&a[2]),
        "rawapi" => rawapi(&a[2]),
        "prev" => prev(&a[2]),
        "spd" => spd(&a[2]),
        "rot" => rot(&a[2]),
        "io" => io(&a[2]),
        other => eprintln!("不认识 {other}"),
    }
}
