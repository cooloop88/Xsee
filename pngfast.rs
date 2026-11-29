//! PNG 流式解码（渐进显示用）。
//!
//! 为什么单写一条：WIC 和 image 库都只给「整幅 decode 完」的 View，一张 8000×6000
//! 的 16bit PNG WIC 要 5 秒，这 5 秒里界面上什么都没有。这里用 png::Reader::next_row
//! 逐行读，一边按目标盒做区域平均（抗混叠，顺带压掉大倍率缩小的杂点），一边把
//! 已解出的部分 emit 成完整尺寸的 View 上屏——图从上往下一点点长出来。
//!
//! 缩小场景渐进上屏；目标盒不小于原图（1:1 / 放大）时直接逐行转 BGRA 出原尺寸。
//! 小图（见 [`big`]）仍留给 WIC，隔行、异常格式同样返回 None，调用方回落原路径。

use crate::View;
use png::Decoder;
use std::io::BufReader;
use std::io::Read;

/// 只有这些扩展名走这条（大小写不敏感）。
pub fn enabled(path: &str) -> bool {
    path.rsplit('.')
        .next()
        .is_some_and(|e| e.eq_ignore_ascii_case("png"))
}

/// 这张够不够大到值得绕开 WIC。只看文件头，不碰像素。
/// 8000×6000 的 16bit PNG WIC 整幅解要 5 秒，这条路 1.5 秒；
/// 小图仍留给 WIC，不动它们既有的 alpha/缩放口径。
pub fn big(path: &str) -> bool {
    let Ok(mut f) = crate::fsx::open_read(path) else {
        return false;
    };
    let mut h = [0u8; 33];
    if f.read_exact(&mut h).is_err() {
        return false;
    }
    if &h[..8] != b"\x89PNG\r\n\x1a\n" || &h[12..16] != b"IHDR" {
        return false;
    }
    let w = u32::from_be_bytes([h[16], h[17], h[18], h[19]]) as u64;
    let hh = u32::from_be_bytes([h[20], h[21], h[22], h[23]]) as u64;
    w * hh >= 8_000_000
}

/// 流式解码 + 边解边 emit。成功时返回最终完整帧。
///
/// `bw/bh` 是目标盒（屏幕区域），0 表示原尺寸。目标盒不小于原图时按原尺寸出图
/// （1:1 也不交给 WIC 整幅解）；只有真正缩小才按目标盒做区域平均并渐进上屏。
pub fn decode_view_emit(
    path: &str,
    bw: u32,
    bh: u32,
    emit: &mut dyn FnMut(View),
) -> Option<View> {
    let file = crate::fsx::open_read(path).ok()?;
    let mut decoder = Decoder::new(BufReader::with_capacity(1 << 20, file));
    // 直接出 8bit：16bit 源在解码阶段就 strip，省一半内存和一遍转换。
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let (nw, nh) = {
        let info = reader.info();
        (info.width, info.height)
    };
    if nw == 0 || nh == 0 || reader.info().interlaced {
        return None;
    }
    let (ct, bd) = reader.output_color_type();
    let ch: usize = match ct {
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        _ => return None,
    };
    if bd != png::BitDepth::Eight {
        return None;
    }
    let (tw, th) = if bw == 0 || bh == 0 {
        (nw, nh)
    } else {
        crate::dec::fit(nw, nh, bw, bh)
    };
    if tw == 0 || th == 0 {
        return None;
    }
    let line = reader.output_line_size(nw)?;
    if line < nw as usize * ch {
        return None;
    }

    // 原尺寸：逐行直接转 BGRA。整幅 8000×6000 有 192MB，不能逐帧整张拷给 emit；
    // 但可以边解边按 2400 宽摊一份低清预览，每解出约 1/24 高交一帧——
    // 屏上先看到整张轮廓自上而下长出来，解完再换成 1:1 原图。
    if tw == nw && th == nh {
        let (wu, hu) = (nw as usize, nh as usize);
        let mut px = vec![0u8; wu * hu * 4];
        // 只在「按盒子要图」时做预览（导出、探针传 0,0，不白花这份力气）；
        // 灰度/调色板类不常见，也不做，保持简单。
        // 全屏/1:1 的渐进预览按 2400 长边摊：1600 在 4K 屏上要放大 2.4 倍，
        // 解完换全幅之前那一段偏软；2400 只多约 17MB 一帧的拷贝（2026-11-26 定）。
        let pvw = wu.min(2400);
        let live = bw != 0 && bh != 0 && pvw < wu && (ch == 3 || ch == 4);
        let pvh = if live {
            ((nh as u64 * pvw as u64 + nw as u64 / 2) / nw as u64).max(1) as usize
        } else {
            0
        };
        let mut pcol_tx: Vec<usize> = Vec::new();
        let mut pcol_n: Vec<u32> = Vec::new();
        let mut pacc: Vec<u64> = Vec::new();
        let mut pv: Vec<u8> = Vec::new();
        let mut pacc_n = 0u32;
        let mut prow = 0usize;
        let mut pdone = 0usize;
        let mut pnext = 1usize;
        let pstep = if live { ((pvh / 24).max(1)).min(pvh) } else { 1 };
        if live {
            pcol_tx.reserve(wu);
            for x in 0..wu {
                pcol_tx.push((x * pvw / wu).min(pvw - 1));
            }
            pcol_n = vec![0u32; pvw];
            for &t in &pcol_tx {
                pcol_n[t] += 1;
            }
            pacc = vec![0u64; pvw * 4];
            pv = vec![0u8; pvw * pvh * 4];
            for p in pv.chunks_exact_mut(4) {
                p[3] = 255;
            }
            pnext = pstep;
        }
        for y in 0..hu {
            let row = match reader.next_row() {
                Ok(Some(r)) => r,
                Ok(None) => return None,
                Err(_) => return None,
            };
            let src = row.data();
            if src.len() < wu * ch {
                return None;
            }
            // 低清预览：目标行换了就先把上一行平均落进 pv
            if live {
                let pty = y * pvh / hu;
                if pty != prow {
                    finish_row(&pacc, pacc_n, &pcol_n, pvw, prow, &mut pv);
                    pdone = prow + 1;
                    pacc.fill(0);
                    pacc_n = 0;
                    prow = pty;
                }
            }
            let dst = &mut px[y * wu * 4..(y + 1) * wu * 4];
            match ch {
                4 => {
                    for x in 0..wu {
                        let s = x * 4;
                        let d = x * 4;
                        dst[d] = src[s + 2];
                        dst[d + 1] = src[s + 1];
                        dst[d + 2] = src[s];
                        dst[d + 3] = src[s + 3];
                    }
                }
                3 => {
                    for x in 0..wu {
                        let s = x * 3;
                        let d = x * 4;
                        dst[d] = src[s + 2];
                        dst[d + 1] = src[s + 1];
                        dst[d + 2] = src[s];
                        dst[d + 3] = 255;
                    }
                }
                2 => {
                    for x in 0..wu {
                        let s = x * 2;
                        let d = x * 4;
                        let g = src[s];
                        dst[d] = g;
                        dst[d + 1] = g;
                        dst[d + 2] = g;
                        dst[d + 3] = src[s + 1];
                    }
                }
                _ => {
                    for x in 0..wu {
                        let g = src[x];
                        let d = x * 4;
                        dst[d] = g;
                        dst[d + 1] = g;
                        dst[d + 2] = g;
                        dst[d + 3] = 255;
                    }
                }
            }
            // 低清预览累加：按源 RGBA 顺序摊到 1600 宽的桶里
            if live {
                for x in 0..wu {
                    let s = x * ch;
                    let d = pcol_tx[x] * 4;
                    pacc[d] += src[s] as u64;
                    pacc[d + 1] += src[s + 1] as u64;
                    pacc[d + 2] += src[s + 2] as u64;
                    pacc[d + 3] += if ch == 4 { src[s + 3] as u64 } else { 255 };
                }
                pacc_n += 1;
                if pdone >= pnext && pdone < pvh {
                    emit(View {
                        w: pvw as u32,
                        h: pvh as u32,
                        nw,
                        nh,
                        px: pv.clone(),
                    });
                    pnext = pnext.saturating_add(pstep);
                }
            }
        }
        if live && pacc_n > 0 && pdone < pvh {
            finish_row(&pacc, pacc_n, &pcol_n, pvw, prow, &mut pv);
        }
        return Some(View {
            w: nw,
            h: nh,
            nw,
            nh,
            px,
        });
    }

    let (wu, hu) = (nw as usize, nh as usize);
    let (twu, thu) = (tw as usize, th as usize);
    // 列分区：源 x -> 目标 tx。和 job::box_f32 同一口径（左闭右开、至少 1 列）。
    let mut col_tx = Vec::with_capacity(wu);
    for x in 0..wu {
        col_tx.push((x * twu / wu).min(twu - 1));
    }
    // 每列被几个源列摊到：平均时分母是「列数 × 行数」，只除行数会把亮度过冲
    // （8000→1018 时每列约 8 个源列，只除行数等于放亮 8 倍，u8 溢出成彩噪）。
    let mut col_n = vec![0u32; twu];
    for &t in &col_tx {
        col_n[t] += 1;
    }
    // 完整目标缓冲（BGRA）。emit 的每帧都从这里拷：上部已填、下部纯黑。
    let mut px = vec![0u8; twu * thu * 4];
    for p in px.chunks_exact_mut(4) {
        p[3] = 255;
    }
    // 目标行的累加和：只保留「当前正在凑的那一行」，凑满就写进 px。
    let mut acc = vec![0u64; twu * 4];
    let mut acc_n = 0u32;

    // 每完成约 1/24 的目标行 emit 一次（至少 1 行、最多 64 行一档），
    // 让上屏节奏更接近「解多少显示多少」。
    let emit_every = ((thu / 48).max(1)).min(64);
    let mut done_rows = 0usize;
    let mut next_emit = emit_every;

    for y in 0..hu {
        let row = match reader.next_row() {
            Ok(Some(r)) => r,
            Ok(None) => break,
            Err(_) => return None,
        };
        let src = row.data();
        if src.len() < wu * ch {
            return None;
        }
        let ty = y * thu / hu;
        if ty >= thu {
            break;
        }
        // 累加这一源行到当前目标行。
        for x in 0..wu {
            let s = x * ch;
            let d = col_tx[x] * 4;
            acc[d] += src[s] as u64;
            acc[d + 1] += src[s + 1] as u64;
            acc[d + 2] += src[s + 2] as u64;
            acc[d + 3] += 255;
        }
        acc_n += 1;

        // 下一个源行换了目标行 -> 当前目标行凑齐，平均写出。
        let next_ty = (y + 1) * thu / hu;
        if next_ty != ty || y + 1 == hu {
            finish_row(&acc, acc_n, &col_n, twu, done_rows, &mut px);
            done_rows += 1;
            acc.fill(0);
            acc_n = 0;
            // 阶段性上屏：拷当前进度。未解出的下部保持纯黑（和查看窗底色一致）。
            if done_rows >= next_emit && done_rows < thu {
                emit(View {
                    w: tw,
                    h: th,
                    nw,
                    nh,
                    px: px.clone(),
                });
                next_emit += emit_every;
            }
        }
    }
    // 收尾：没凑满的最后一行。
    if acc_n > 0 && done_rows < thu {
        finish_row(&acc, acc_n, &col_n, twu, done_rows, &mut px);
    }

    Some(View {
        w: tw,
        h: th,
        nw,
        nh,
        px,
    })
}

/// 把一个目标行的累加和平均成 BGRA，写进完整缓冲的第 row 行。
/// acc 存的是源 RGBA 顺序 [r,g,b,a]；View 要 BGRA，所以 R/B 对调。
/// 分母是「该目标列摊到的源列数 × 行数」——只除行数会放亮，8 倍溢出成彩噪。
fn finish_row(acc: &[u64], n: u32, col_n: &[u32], tw: usize, row: usize, px: &mut [u8]) {
    if n == 0 {
        return;
    }
    let d = row * tw * 4;
    for t in 0..tw {
        let s = t * 4;
        let o = d + s;
        let m = col_n[t] as u64 * n as u64;
        if m == 0 {
            continue;
        }
        px[o] = (acc[s + 2] / m) as u8; // B <- 源 B
        px[o + 1] = (acc[s + 1] / m) as u8; // G
        px[o + 2] = (acc[s] / m) as u8; // R
        px[o + 3] = 255;
    }
}

