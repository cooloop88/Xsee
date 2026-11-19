//! LibRaw 解码验证：解码一张 RAW，打印 CFA 尺寸/颜色/像素样本。
fn main() {
    let path = std::env::args().nth(1).unwrap_or_default();
    if path.is_empty() {
        eprintln!("usage: lrtest <raw>");
        return;
    }
    let (make, model) = xsee_host::libraw::make_model(&path);
    println!("make={} model={}", make, model);
    if let Ok(c) = xsee_host::libraw::decode_file(&path) {
        let gm = c.cam_mul[1].max(1e-6);
        println!("cam_mul={:?} wb_norm=[{:.3},{:.3},{:.3}] black={} cblack={:?} max={}",
            c.cam_mul, c.cam_mul[0]/gm, 1.0, c.cam_mul[2]/gm, c.black, c.cblack, c.maximum);
        println!("rgb_cam3={:?} cmatrix3={:?}",
            c.rgb_cam.iter().map(|r| &r[..3]).collect::<Vec<_>>(),
            c.cmatrix.iter().map(|r| &r[..3]).collect::<Vec<_>>());
    }
    match xsee_host::libraw::decode_file(&path) {
        Ok(c) => {
            println!("raw={}x{} visible={}x{} margin=({},{}), colors={} max={} filters={:#x} float={}",
                c.raw_width, c.raw_height, c.width, c.height,
                c.left_margin, c.top_margin, c.colors, c.maximum, c.filters,
                c.data_u16.is_none());
            let n = c.raw_width * c.raw_height;
            if let Some(d) = &c.data_u16 {
                println!("u16 samples: {:?}", &d[..d.len().min(8)]);
                let y = c.top_margin + c.height / 2;
                let x = c.left_margin + c.width / 2;
                let idx = y * c.raw_width + x;
                println!("center CFA: val={} color_idx={}", d[idx], xsee_host::libraw::fc(c.filters, y as i32, x as i32));
                println!("data len ok={} (need {} got {})", n == d.len(), n, d.len());
            }
            if let Some(d) = &c.data_f32 {
                println!("f32 samples: {:?}", &d[..d.len().min(8)]);
            }
            // ART xtrans 去马赛克验证（原始三通道）
            if c.filters < 1000 {
                match xsee_host::libraw::xtrans_demosaic(&c) {
                    Ok((r, g, b)) => {
                        let y = c.top_margin + c.height / 2;
                        let x = c.left_margin + c.width / 2;
                        let idx = y * c.raw_width + x;
                        println!("xtrans raw RGB: center=({:.1},{:.1},{:.1}) xt={:?} rgb_cam={:?}",
                            r[idx], g[idx], b[idx], c.xtrans, c.rgb_cam);
                    }
                    Err(e) => println!("xtrans error: {}", e),
                }
            }
            // ART rcd 去马赛克验证
            match xsee_host::libraw::rcd_demosaic(&c) {
                Ok((r, g, b)) => {
                    let y = c.top_margin + c.height / 2;
                    let x = c.left_margin + c.width / 2;
                    let idx = y * c.raw_width + x;
                    let mx = r.iter().copied().fold(0f32, f32::max);
                    println!("rcd OK: center RGB=({:.1},{:.1},{:.1}) max_r={:.0} samples r={:?} g={:?} b={:?}",
                        r[idx], g[idx], b[idx], mx,
                        &r[idx..(idx+3).min(r.len())], &g[idx..(idx+3).min(g.len())], &b[idx..(idx+3).min(b.len())]);
                }
                Err(e) => println!("rcd skip: {}", e),
            }
        }
        Err(e) => eprintln!("decode error: {}", e),
    }
}
