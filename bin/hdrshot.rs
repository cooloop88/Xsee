//! 临时验收工具：把大图查看的结果存成 PNG，用来肉眼核对 hdr/exr 的出图观感。
//! 用法: hdrshot <w> <h> <文件...>
use std::path::PathBuf;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.len() < 3 {
        eprintln!("用法: hdrshot <宽> <高> <文件...>");
        std::process::exit(2);
    }
    let (bw, bh): (u32, u32) = (a[0].parse().unwrap(), a[1].parse().unwrap());
    xsee_host::job::init_com();
    for p in &a[2..] {
        let t = std::time::Instant::now();
        let v = match xsee_host::job::decode_view(p, bw, bh) {
            Ok(v) => v,
            Err(e) => {
                println!("FAIL {e}\t{p}");
                continue;
            }
        };
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        let mut px = v.px;
        for q in px.chunks_exact_mut(4) {
            q.swap(0, 2);
        }
        let stem = std::path::Path::new(p)
            .file_stem()
            .unwrap()
            .to_string_lossy()
            .to_string();
        let out = PathBuf::from("work").join(format!("shot_{stem}_{}x{}.png", v.w, v.h));
        let img = image::RgbaImage::from_raw(v.w, v.h, px).unwrap();
        img.save(&out).unwrap();
        println!(
            "OK {ms:.0}ms\t{}x{}\t原图{}x{}\t{}",
            v.w,
            v.h,
            v.nw,
            v.nh,
            out.display()
        );
    }
}
