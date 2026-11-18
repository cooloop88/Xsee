//! 缓存数据段的复用验证台：重做、加新图、改名之后盘上到底长多少字节，读回来串不串图。
//! 用法: cav <测试目录>      XSEE_CACHE_DIR 要预先指到一个空目录。
use xsee_host::{Rgba, cache};

const BOX: u32 = 96;

fn img(seed: u8) -> Rgba {
    let mut px = vec![0u8; (BOX * BOX * 4) as usize];
    for p in px.chunks_exact_mut(4) {
        p[0] = seed;
        p[1] = seed / 2;
        p[2] = seed / 3;
        p[3] = 255;
    }
    Rgba { w: BOX, h: BOX, px }
}

/// 造一个"原图"：缓存只问它的大小和修改时间，内容不参与。
fn touch(dir: &str, name: &str) -> String {
    let p = format!("{dir}\\{name}");
    let _ = std::fs::write(&p, b"stamp only");
    p
}

/// 读回来核对三个通道的值。串图=拿成了别张的字节，三个通道会一起偏。
fn verify(paths: &[String], seeds: &[u8]) -> usize {
    let mut bad = 0;
    for (i, p) in paths.iter().enumerate() {
        let want = seeds[i];
        match cache::lookup_full(p, BOX, BOX) {
            None => bad += 1,
            Some((img, _)) => {
                let off = ((BOX / 2) * (BOX + 1) as u32) as usize * 4;
                let got = (img.px[off], img.px[off + 1], img.px[off + 2]);
                let near = got.0.abs_diff(want) <= 3
                    && got.1.abs_diff(want / 2) <= 3
                    && got.2.abs_diff(want / 3) <= 3;
                if !near || img.w != BOX || img.h != BOX {
                    bad += 1;
                }
            }
        }
    }
    bad
}

fn report(tag: &str, prev: &mut u64) {
    // 验收看的是盘上的账：先把攒着的写干净再数。
    cache::batch_shutdown();
    let (n, b) = cache::stats();
    println!(
        "{tag:<12} 条数 {n:<6} 数据段 {:>10}（比上一步 +{}）  空洞 {:>10}",
        b,
        b.saturating_sub(*prev),
        cache::free_bytes()
    );
    *prev = b;
}

/// 整理模式：拿真实库的副本验"重抄一遍之后，还在用的字节一个都没搬错"。
/// 先从名单里抽一批读回像素存着，整理完再读一遍逐字节比对。
fn pack_mode(cache_dir: &str) {
    let names =
        match std::fs::read_to_string(std::path::Path::new(cache_dir).join(cache::PATHS_FILE)) {
            Ok(s) => s,
            Err(_) => {
                println!("没有 {}，先跑一遍默认模式", cache::PATHS_FILE);
                return;
            }
        };
    let mut paths: Vec<String> = names.lines().map(|s| s.to_string()).collect();
    paths.sort();
    paths.dedup();
    let mut picked: Vec<String> = Vec::new();
    let mut before: Vec<Vec<u8>> = Vec::new();
    for p in paths {
        if let Some((img, _)) = cache::lookup_full(&p, xsee_host::THUMB_TIER.0, xsee_host::THUMB_TIER.1) {
            picked.push(p);
            before.push(img.px);
            if picked.len() >= 300 {
                break;
            }
        }
    }
    let (n0, b0) = cache::stats();
    println!(
        "整理前：{n0} 条 · 数据段 {b0} 字节 · 空洞 {} 字节 · 抽样 {} 张",
        cache::free_bytes(),
        picked.len()
    );
    let t = std::time::Instant::now();
    let res = cache::compact(cache::Store::Thumb, &|_, _, _, _| {});
    let secs = t.elapsed().as_secs_f64();
    let (n1, b1) = cache::stats();
    match res {
        Some((before_bytes, after)) => println!(
            "整理后：{n1} 条 · 数据段 {after} 字节（{before_bytes} → {after}）· 空洞 {} 字节 · 耗时 {secs:.1} 秒",
            cache::free_bytes()
        ),
        None => println!("compact 返回失败：{n1} 条 · 数据段 {b1} 字节 · 耗时 {secs:.1} 秒"),
    }
    let mut diff = 0;
    for (i, p) in picked.iter().enumerate() {
        match cache::lookup_full(p, xsee_host::THUMB_TIER.0, xsee_host::THUMB_TIER.1) {
            Some((img, _)) => {
                if img.px != before[i] {
                    diff += 1;
                }
            }
            None => diff += 1,
        }
    }
    println!("抽样逐字节比对：{}/{} 张对不上", diff, picked.len());
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.first().map(|s| s.as_str()) == Some("pack") {
        if let Some(dir) = a.get(1).cloned() {
            pack_mode(&dir);
        }
        return;
    }
    let Some(dir) = a.first().cloned() else {
        eprintln!("用法: cav <测试目录> | cav pack <缓存目录>");
        return;
    };
    let mut paths: Vec<String> = Vec::new();
    let mut seeds: Vec<u8> = Vec::new();
    for i in 0..40usize {
        let s = (i as u32 * 5 + 10) as u8;
        let p = touch(&dir, &format!("src{i}.bin"));
        cache::store(&p, BOX, BOX, &img(s));
        paths.push(p);
        seeds.push(s);
    }
    let mut prev = 0u64;
    report("首批入库", &mut prev);
    println!("  读回核对：错 {} 张", verify(&paths, &seeds));

    for i in 0..paths.len() {
        seeds[i] = seeds[i].saturating_add(1);
        cache::replace(&paths[i], BOX, BOX, &img(seeds[i]));
    }
    report("全部重做", &mut prev);
    println!("  读回核对：错 {} 张", verify(&paths, &seeds));

    for i in 0..40usize {
        let s = (i as u32 * 3 + 7) as u8;
        let p = touch(&dir, &format!("add{i}.bin"));
        cache::store(&p, BOX, BOX, &img(s));
        paths.push(p);
        seeds.push(s);
    }
    report("又加一批", &mut prev);
    println!("  读回核对：错 {} 张", verify(&paths, &seeds));

    for i in 0..paths.len() {
        seeds[i] = seeds[i].saturating_add(2);
        cache::replace(&paths[i], BOX, BOX, &img(seeds[i]));
    }
    report("再全部重做", &mut prev);
    println!("  读回核对：错 {} 张", verify(&paths, &seeds));

    // 改名：字节不该再抄一份
    let before = cache::stats().1;
    for i in (0..paths.len()).step_by(2) {
        let np = touch(&dir, &format!("ren{i}.bin"));
        cache::move_path(&paths[i], &np);
        paths[i] = np;
    }
    let (n, b) = cache::stats();
    println!(
        "改名一半      条数 {n:<6} 数据段 {b:>10}（改名前后差 {}）",
        b.saturating_sub(before)
    );
    println!("  读回核对：错 {} 张", verify(&paths, &seeds));

    for i in 0..paths.len() {
        seeds[i] = seeds[i].saturating_add(3);
        cache::replace(&paths[i], BOX, BOX, &img(seeds[i]));
    }
    report("改名后再重做", &mut prev);
    println!("  读回核对：错 {} 张", verify(&paths, &seeds));
}
