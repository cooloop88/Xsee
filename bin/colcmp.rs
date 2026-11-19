//! 颜色对比：几何对齐后算 RGB 三通道平均绝对差（测色偏，不只是亮度）。
//! 用法: colcmp <ours.png> <ref.jpg>
//! 输出: avgR avgG avgB avgAll (各通道平均绝对差) + 最佳 scale/shift
use image::{GenericImageView, imageops::FilterType};

fn rgb_small(p: &str, w: u32, h: u32) -> Vec<[f32; 3]> {
    let img = image::open(p).unwrap().to_rgb8();
    let sm = image::imageops::resize(&img, w, h, FilterType::Triangle);
    sm.pixels().map(|px| [px[0] as f32, px[1] as f32, px[2] as f32]).collect()
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 { eprintln!("usage: colcmp <ours.png> <ref.jpg>"); return; }
    let (ours, refer) = (&a[1], &a[2]);
    let (W, H) = (320u32, 214u32);
    let ro = rgb_small(ours, W, H);
    let rr = rgb_small(refer, W, H);
    let cx = W as f32 / 2.0;
    let cy = H as f32 / 2.0;
    // 用亮度找最佳 scale/shift（几何对齐），再算 RGB 三通道差。
    let lum = |p: [f32; 3]| 0.299 * p[0] + 0.587 * p[1] + 0.114 * p[2];
    let mut best = (1e9f32, 1.0f32, 0.0f32, 0.0f32);
    let mut s = 0.94f32;
    while s <= 1.101 {
        let mut dy = -12.0f32;
        while dy <= 12.1 {
            let mut dx = -12.0f32;
            while dx <= 12.1 {
                let mut sum = 0.0f32; let mut n = 0u32;
                for y in 4..(H as i32 - 4) {
                    for x in 4..(W as i32 - 4) {
                        let sx = cx + (x as f32 - cx) * s + dx;
                        let sy = cy + (y as f32 - cy) * s + dy;
                        if sx < 0.0 || sx >= W as f32 || sy < 0.0 || sy >= H as f32 { continue; }
                        sum += (lum(ro[(y as usize) * W as usize + x as usize])
                              - lum(rr[(sy as usize) * W as usize + sx as usize])).abs();
                        n += 1;
                    }
                }
                let avg = sum / n as f32;
                if avg < best.0 { best = (avg, s, dx, dy); }
                dx += 1.0;
            }
            dy += 1.0;
        }
        s += 0.005;
    }
    let (_, s, dx, dy) = best;
    // 在最佳对齐下算 RGB 三通道差
    let mut sr = [0f32; 3]; let mut n = 0u32;
    for y in 4..(H as i32 - 4) {
        for x in 4..(W as i32 - 4) {
            let sx = cx + (x as f32 - cx) * s + dx;
            let sy = cy + (y as f32 - cy) * s + dy;
            if sx < 0.0 || sx >= W as f32 || sy < 0.0 || sy >= H as f32 { continue; }
            let o = ro[(y as usize) * W as usize + x as usize];
            let r = rr[(sy as usize) * W as usize + sx as usize];
            for c in 0..3 { sr[c] += (o[c] - r[c]).abs(); }
            n += 1;
        }
    }
    let n = n as f32;
    println!("avgR={:.2} avgG={:.2} avgB={:.2} avgAll={:.2}  scale={:.3} shift=({:.0},{:.0})",
        sr[0]/n, sr[1]/n, sr[2]/n, (sr[0]+sr[1]+sr[2])/(3.0*n), s, dx, dy);
}
