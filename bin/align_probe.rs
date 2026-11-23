//! 画幅对齐探针：两张家输出尺寸不同时（如 Xsee 5240×3912 vs 其他家 5184×3888），
//! 从参考图中心取块在目标图里 SAD 搜索，报出目标相对参考的像素偏移。
//! 用法：`align_probe <ref.png|tif> <mov.png|tif>`（release 跑，~1s）

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: align_probe <ref> <mov>");
        std::process::exit(2);
    }
    let a = image::open(&args[1]).expect("ref 打不开").to_rgb8();
    let b = image::open(&args[2]).expect("mov 打不开").to_rgb8();
    let aw = a.width() as i64;
    let ah = a.height() as i64;
    let bw = b.width() as i64;
    let bh = b.height() as i64;
    let a = a.as_raw();
    let b = b.as_raw();
    println!("ref {aw}x{ah}  mov {bw}x{bh}");
    const P: i64 = 96; // 半块
    // 可选：自定义块中心（默认图中心）——中景重复纹理会锁假峰，换大树这种唯一结构。
    let (cx, cy) = if args.len() >= 5 {
        (args[3].parse::<i64>().unwrap(), args[4].parse::<i64>().unwrap())
    } else {
        (aw / 2, ah / 2)
    };
    let (mut best, mut bdx, mut bdy) = (u64::MAX, 0i64, 0i64);
    for dy in -80..=80 {
        for dx in -120..=120 {
            // mov 中对应块 = ref 块 + (dx,dy)，越界跳过
            if cx - P + dx < 0 || cx + P + dx >= bw || cy - P + dy < 0 || cy + P + dy >= bh {
                continue;
            }
            let mut sad: u64 = 0;
            let mut y = -P;
            while y < P {
                let mut x = -P;
                while x < P {
                    let ia = (((cy + y) * aw + cx + x) * 3) as usize;
                    let ib = (((cy + y + dy) * bw + cx + x + dx) * 3) as usize;
                    for c in 0..3 {
                        sad += (a[ia + c] as i32 - b[ib + c] as i32).unsigned_abs() as u64;
                    }
                    x += 2; // 隔行采样，速度换精度（块内纹理足够）
                }
                y += 2;
            }
            if sad < best {
                best = sad;
                bdx = dx;
                bdy = dy;
            }
        }
    }
    println!("ALIGN mov 相对 ref 偏移 dx={bdx} dy={bdy}  sad={best}");
}
