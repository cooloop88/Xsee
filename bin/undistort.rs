//! 一次性验证工具：对 PNG 做 LensFun ptlens 反向畸变校正。
//! 用法: undistort <in.png> <out.png> <focal_mm> <a> <b> <c> <sensor_width_mm>
use image::{GenericImageView, RgbImage};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let inp = &a[1];
    let outp = &a[2];
    let focal_mm: f64 = a[3].parse().unwrap();
    let (pa, pb, pc): (f64, f64, f64) = (a[4].parse().unwrap(), a[5].parse().unwrap(), a[6].parse().unwrap());
    let sensor_w: f64 = a[7].parse().unwrap();

    let img = image::open(inp).unwrap();
    let (w, h) = img.dimensions();
    let (w, h) = (w as usize, h as usize);
    let src = img.to_rgb8();
    let focal_px = focal_mm * (w as f64) / sensor_w;
    let cx = w as f64 / 2.0;
    let cy = h as f64 / 2.0;
    let k0 = 1.0 - pa - pb - pc;

    let mut dst = RgbImage::new(w as u32, h as u32);
    for y in 0..h {
        for x in 0..w {
            let dx = x as f64 - cx;
            let dy = y as f64 - cy;
            let rd = (dx * dx + dy * dy).sqrt() / focal_px;
            // 反向迭代求 ru，使 rd = ru*(a*ru^3+b*ru^2+c*ru+k0)
            let mut ru = rd;
            for _ in 0..12 {
                let f = ru * (pa * ru * ru * ru + pb * ru * ru + pc * ru + k0);
                if f <= 1e-12 { break; }
                ru = ru * rd / f;
            }
            let scale = if rd > 1e-12 { ru / rd } else { 1.0 };
            let sx = cx + dx * scale;
            let sy = cy + dy * scale;
            // 双线性
            let x0 = sx.floor() as i64;
            let y0 = sy.floor() as i64;
            let fx = sx - x0 as f64;
            let fy = sy - y0 as f64;
            let clamp = |v: i64, m: i64| v.max(0).min(m - 1);
            let (x0, y0) = (clamp(x0, w as i64), clamp(y0, h as i64));
            let x1 = clamp(x0 + 1, w as i64);
            let y1 = clamp(y0 + 1, h as i64);
            let p00 = src.get_pixel(x0 as u32, y0 as u32).0;
            let p10 = src.get_pixel(x1 as u32, y0 as u32).0;
            let p01 = src.get_pixel(x0 as u32, y1 as u32).0;
            let p11 = src.get_pixel(x1 as u32, y1 as u32).0;
            let px = |c: usize| -> u8 {
                let v = p00[c] as f64 * (1.0 - fx) * (1.0 - fy)
                      + p10[c] as f64 * fx * (1.0 - fy)
                      + p01[c] as f64 * (1.0 - fx) * fy
                      + p11[c] as f64 * fx * fy;
                v.max(0.0).min(255.0) as u8
            };
            dst.put_pixel(x as u32, y as u32, image::Rgb([px(0), px(1), px(2)]));
        }
    }
    dst.save(outp).unwrap();
    println!("saved {outp}  focal_px={focal_px:.1}  k0={k0:.5}");
}
