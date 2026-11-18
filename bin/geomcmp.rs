//! 测量两张图的几何对齐：对 ours 施加 scale+shift，找与 ref 差异最小的参数。
//! 用法: geomcmp <ours.png> <ref.jpg>
use image::{GenericImageView, imageops::FilterType};

fn gray_small(p: &str, w: u32, h: u32) -> Vec<f32> {
    let img = image::open(p).unwrap().to_rgb8();
    let sm = image::imageops::resize(&img, w, h, FilterType::Triangle);
    let mut v = Vec::with_capacity((w * h) as usize);
    for px in sm.pixels() {
        v.push(0.299 * px[0] as f32 + 0.587 * px[1] as f32 + 0.114 * px[2] as f32);
    }
    v
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (ours, refer) = (&a[1], &a[2]);
    let (W, H) = (320u32, 214u32);
    let ro = gray_small(ours, W, H);
    let rr = gray_small(refer, W, H);
    let cx = W as f32 / 2.0;
    let cy = H as f32 / 2.0;
    let mut best = (1e9f32, 1.0f32, 0.0f32, 0.0f32);
    // scale 0.95..1.10, shift -10..10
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
                        let o = ro[(y as usize) * W as usize + x as usize];
                        let r = rr[(sy as usize) * W as usize + sx as usize];
                        sum += (o - r).abs(); n += 1;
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
    println!("best avg_abs_diff={:.3}  scale={:.3}  shift=({:.1},{:.1})", best.0, best.1, best.2, best.3);
    let _ = (cx, cy);
}
