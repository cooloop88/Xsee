//! 缩略图生成计时/验收：对一批文件逐个调 job::make，报成功、是否占位、耗时。
//! 用法: tm [-j N] [bw bh] <文件...>
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;
use xsee_host::{Rgba, job};

/// 占位图是 decode 全失败时那张深灰（56/60/68）。整幅同一个色就算占位。
fn is_placeholder(img: &Rgba) -> bool {
    let mut it = img.px.chunks_exact(4);
    let Some(first) = it.next() else {
        return true;
    };
    it.all(|p| p == first)
}

fn main() {
    let mut a: Vec<String> = std::env::args().skip(1).collect();
    if a.is_empty() {
        eprintln!("用法: tm [-j N] [bw bh] <文件...>");
        return;
    }
    let mut lanes = 1usize;
    if a[0] == "-j" && a.len() >= 2 {
        lanes = a[1].parse().unwrap_or(1).max(1);
        a.drain(0..2);
    }
    let (bw, bh, files) =
        if a.len() >= 2 && a[0].parse::<u32>().is_ok() && a[1].parse::<u32>().is_ok() {
            (
                a[0].parse().unwrap(),
                a[1].parse().unwrap(),
                a[2..].to_vec(),
            )
        } else {
            (256, 256, a.clone())
        };
    // 参数里以 @ 开头的那个当成清单文件，一行一个路径；用来绕过命令行长度限制。
    let mut list: Vec<String> = Vec::new();
    for f in &files {
        if let Some(p) = f.strip_prefix('@') {
            if let Ok(txt) = std::fs::read_to_string(p) {
                list.extend(
                    txt.lines()
                        .filter(|l| !l.trim().is_empty())
                        .map(|s| s.to_string()),
                );
            }
        } else {
            list.push(f.clone());
        }
    }
    job::init_com();
    let ok = AtomicUsize::new(0);
    let bad = AtomicUsize::new(0);
    let fake = AtomicUsize::new(0);
    let next = AtomicUsize::new(0);
    let t_all = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..lanes {
            s.spawn(|| {
                job::init_com();
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= list.len() {
                        break;
                    }
                    let p = &list[i];
                    let t0 = Instant::now();
                    match job::make(p, bw, bh) {
                        Ok(t) => {
                            let ms = t0.elapsed().as_secs_f64() * 1000.0;
                            let ph = is_placeholder(&t.img);
                            if ph {
                                fake.fetch_add(1, Ordering::Relaxed);
                            } else {
                                ok.fetch_add(1, Ordering::Relaxed);
                            }
                            println!(
                                "OK\t{ms:.0}ms\t{}x{}\t内嵌={}\t占位={}\t{p}",
                                t.img.w, t.img.h, t.from_preview, ph
                            );
                        }
                        Err(e) => {
                            let ms = t0.elapsed().as_secs_f64() * 1000.0;
                            println!("FAIL\t{ms:.0}ms\t{e}\t{p}");
                            bad.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            });
        }
    });
    println!(
        "== 路数 {lanes}  真解 {}  占位 {}  失败 {}  总耗时 {:.2}s",
        ok.load(Ordering::Relaxed),
        fake.load(Ordering::Relaxed),
        bad.load(Ordering::Relaxed),
        t_all.elapsed().as_secs_f64()
    );
}
