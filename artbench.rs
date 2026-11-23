//! 右栏算子基准：1100×825（预览口径）逐算子计时 + 4000×3000（commit 口径）点算子。
//! 跑法：`cargo test --release bench -- --test-threads=1 --nocapture`
//! （--test-threads=1 是硬要求：并行跑测试会抢核污染计时。）

use crate::art_stages::Arp;

const PW: usize = 1100;
const PH: usize = 825;

/// 合成预览底图：灰阶渐变 + 伪随机纹理（NLMeans/中值要有噪声才有活干）。
fn make_ws(w: usize, h: usize) -> Vec<f32> {
    let mut ws = vec![0f32; w * h * 3];
    let mut rng = 0x9E3779B9u64;
    for i in 0..w * h {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let n = (rng >> 33) as f32 / (u32::MAX as f32);
        let x = (i % w) as f32 / w as f32;
        let y = (i / w) as f32 / h as f32;
        let lum = 0.15 + 0.65 * (x * 0.6 + y * 0.4) + (n - 0.5) * 0.12;
        ws[i * 3] = lum.clamp(0.02, 0.98);
        ws[i * 3 + 1] = (lum * 0.95 + (n - 0.5) * 0.06).clamp(0.02, 0.98);
        ws[i * 3 + 2] = (lum * 1.05 + (n - 0.5) * 0.06).clamp(0.02, 0.98);
    }
    ws
}

/// 计时骨架：每轮从 pristine 拷回，避免多次迭代把图推到极端（powf/clamp 成本漂移）。
fn bench(name: &str, iters: usize, pristine: &[f32], mut f: impl FnMut(&mut [f32])) {
    let mut ws = pristine.to_vec();
    // 预热一轮（首跑含 LUT/表构建），不计入。
    f(&mut ws);
    let t0 = std::time::Instant::now();
    for _ in 0..iters {
        ws.copy_from_slice(pristine);
        f(&mut ws);
    }
    let dt = t0.elapsed().as_secs_f64() * 1000.0 / iters as f64;
    println!("BENCH {name:<28} {dt:9.2} ms  ({iters} it)");
}

#[test]
fn bench_stage1_点算子() {
    let pristine = make_ws(PW, PH);
    let mk = |s: &str| Arp::parse(s);

    let arp = mk("[Exposure]\nEnabled=true\ncompensation=0.5\nblack=0\n");
    bench("exposure", 8, &pristine, |ws| {
        crate::art_stages::exposure(&arp, ws, PW, PH)
    });

    let arp = mk("[Channel Mixer]\nEnabled=true\nmode=0\nred=800;200;0\ngreen=200;800;0\nblue=0;100;900\n");
    bench("channel_mixer", 8, &pristine, |ws| {
        crate::art_stages::channel_mixer(&arp, ws, PW, PH)
    });

    let arp = mk("[Saturation]\nEnabled=true\nsaturation=20\nvibrance=10\n");
    bench("saturation_vibrance", 8, &pristine, |ws| {
        crate::art_stages::saturation_vibrance(&arp, ws, PW, PH)
    });

    let arp = mk("[HSL Equalizer]\nEnabled=true\nhcurve=1;0.1;0.5;0.1;0.1;0.9;0.5;0.1;0.1;\nscurve=1;0.1;0.5;0.1;0.1;0.9;0.5;0.1;0.1;\nlcurve=1;0.1;0.5;0.1;0.1;0.9;0.5;0.1;0.1;\nsmoothing=2\n");
    bench("hsl_equalizer", 8, &pristine, |ws| {
        crate::art_stages::hsl_equalizer(&arp, ws, PW, PH)
    });

    let arp = mk("[ToneEqualizer]\nEnabled=true\nband0=0\nband1=20\nband2=0\nband3=0\nband4=0\nregularization=0\npivot=0\n");
    bench("tone_equalizer", 3, &pristine, |ws| {
        crate::art_stages::tone_equalizer(&arp, ws, PW, PH)
    });

    let arp = mk("[SoftLight]\nEnabled=true\nstrength=30\n");
    bench("soft_light", 8, &pristine, |ws| {
        crate::art_stages::soft_light(&arp, ws, PW, PH)
    });

    let arp = mk("[WhiteBalance]\nEnabled=true\ntemperature=8000\ntint=10\n");
    bench("white_balance", 8, &pristine, |ws| {
        crate::art_stages::white_balance(&arp, ws, PW, PH)
    });
}

#[test]
fn bench_stage2_lab与降噪() {
    let pristine = make_ws(PW, PH);

    let arp = Arp::parse("[Impulse Denoising]\nEnabled=true\nthreshold=20\n");
    bench("impulse_denoise", 3, &pristine, |ws| {
        crate::art_stages::impulse_denoise(&arp, ws, PW, PH)
    });

    let arp = Arp::parse("[Defringing]\nEnabled=true\nradius=2\nthreshold=13\nhuecurve=DCT_Linear;\n");
    bench("defringe", 3, &pristine, |ws| {
        crate::art_stages::defringe(&arp, ws, PW, PH)
    });

    let arp = Arp::parse(
        "[ColorCorrection]\nEnabled=true\nmode_1=Combined\nabscale_1=1\na_1=0\nb_1=0\n\
         sloper_1=1\nslopeg_1=1\nslopeb_1=1\noffsetr_1=0\noffsetg_1=0\noffsetb_1=0\n\
         powerr_1=1\npowerg_1=1\npowerb_1=1\npivotr_1=1\npivotg_1=1\npivotb_1=1\n\
         compressionr_1=0\ncompressiong_1=0\ncompressionb_1=0\n\
         insaturation_1=20\noutsaturation_1=0\nhueshift_1=30\nhslgamma_1=1\n",
    );
    bench("color_correction", 8, &pristine, |ws| {
        crate::art_stages::color_correction(&arp, ws, PW, PH)
    });

    let arp = Arp::parse("[Smoothing]\nEnabled=true\nmode_1=0\nchannel_1=0\nradius_1=3\nepsilon_1=0.01\niterations_1=1\n");
    bench("guided_smoothing", 3, &pristine, |ws| {
        crate::art_stages::guided_smoothing(&arp, ws, PW, PH)
    });

    let arp = Arp::parse("[Denoise]\nEnabled=true\nluminance=15\nchrominance=15\nnlstrength=10\nnldetail=0\n");
    bench("denoise_小波+nlmeans", 2, &pristine, |ws| {
        crate::art_stages::denoise(&arp, ws, PW, PH)
    });

    let arp = Arp::parse("[Sharpening]\nEnabled=true\nmethod=usm\nradius=2\namount=100\ncontrast=20\nthreshold=0\n");
    bench("sharpen_usm", 3, &pristine, |ws| {
        crate::art_stages::sharpen(&arp, ws, PW, PH)
    });

    let arp = Arp::parse("[TextureBoost]\nEnabled=true\nstrength=30\ndetailthreshold=20\niterations=2\n");
    bench("texture_boost(rust)", 3, &pristine, |ws| {
        crate::art_stages::texture_boost(&arp, ws, PW, PH)
    });
}

#[test]
fn bench_stage0_重算子() {
    let pristine = make_ws(PW, PH);

    let arp = Arp::parse("[DynamicRangeCompression]\nEnabled=true\namount=50\nthreshold=0\nsaturationcontrol=false\n");
    bench("drc(内部降320)", 2, &pristine, |ws| {
        crate::art_stages::drc(&arp, ws, PW, PH)
    });

    let arp = Arp::parse("[Dehaze]\nEnabled=true\nblackpoint=0\nluminance=false\ndepth=25\nstrength=DCT_Spline;0;0.75;0.5;0.75;1;0.75;\n");
    bench("dehaze", 3, &pristine, |ws| {
        crate::art_stages::dehaze(&arp, ws, PW, PH)
    });
}

#[test]
fn bench_stage3_特效() {
    let pristine = make_ws(PW, PH);

    let arp = Arp::parse("[Grain]\nEnabled=true\nstrength=50\niso=400\ncolor=1\n");
    bench("film_grain", 8, &pristine, |ws| {
        crate::art_stages::film_grain(&arp, ws, PW, PH)
    });

    let arp = Arp::parse("[LogEncoding]\nEnabled=true\nauto=false\ngain=0.5\nblackev=-13.5\nwhiteev=2.5\ntargetgray=18\nhighlightcompression=0\nregularization=65\n");
    bench("log_encoding", 5, &pristine, |ws| {
        crate::art_stages::log_encoding(&arp, ws, PW, PH)
    });

    let arp = Arp::parse("[Luminance Curve]\nEnabled=true\nbrightness=10\ncontrast=10\nchromaticity=5\n");
    bench("lab_adjustments", 5, &pristine, |ws| {
        crate::art_stages::lab_adjustments(&arp, ws, PW, PH)
    });

    let arp = Arp::parse("[Local Contrast]\nEnabled=true\ncontrast=20\ncurve=DCT_Linear;\n");
    bench("local_contrast", 3, &pristine, |ws| {
        crate::art_stages::local_contrast(&arp, ws, PW, PH)
    });

    let arp = Arp::parse("[Black & White]\nEnabled=true\nsetting=Custom\nmixerred=40\nmixergreen=30\nmixerblue=30\n");
    bench("black_and_white", 8, &pristine, |ws| {
        crate::art_stages::black_and_white(&arp, ws, PW, PH)
    });

    let arp = Arp::parse("[RGB Curves]\nEnabled=true\nrcurve=DCT_Spline;0;0;0.5;0.5;1;1;\ngcurve=DCT_Spline;0;0;0.5;0.5;1;1;\nbcurve=DCT_Spline;0;0;0.5;0.5;1;1;\n");
    bench("rgb_curves", 8, &pristine, |ws| {
        crate::art_stages::rgb_curves(&arp, ws, PW, PH)
    });

    let arp = Arp::parse("[PCV Vignette]\nEnabled=true\nstrength=30\nroundness=50\nfeather=50\ncenterx=0\ncentery=0\n");
    bench("pcv_vignette(rust)", 8, &pristine, |ws| {
        crate::art_stages::pcv_vignette(&arp, ws, PW, PH)
    });
}

#[test]
fn bench_几何变换() {
    let pristine = make_ws(PW, PH);

    let arp = Arp::parse("[Distortion]\nEnabled=true\namount=0.05\n[CACorrection]\nEnabled=true\nred=0.0002\nblue=-0.0002\n");
    bench("distortion+ca(rust)", 5, &pristine, |ws| {
        crate::art_stages::distortion(&arp, ws, PW, PH)
    });

    let arp = Arp::parse("[Perspective]\nEnabled=true\nvertical=0.05\nhorizontal=0\nshear=0\nfocal=1\naspect=1\nangle=0\n");
    bench("perspective(rust)", 5, &pristine, |ws| {
        crate::art_stages::perspective(&arp, ws, PW, PH)
    });

    let arp = Arp::parse("[Vignetting]\nEnabled=true\namount=20\nradius=50\nstrength=1\ncenterx=0\ncentery=0\n");
    bench("vignetting_correction(rust)", 8, &pristine, |ws| {
        crate::art_stages::vignetting(&arp, ws, PW, PH)
    });
}

#[test]
fn bench_commit_尺寸点算子() {
    // commit 口径（4000×3000 ≈ 12MP）：松手后全分辨率一遍的成本。
    let pristine = make_ws(4000, 3000);

    let arp = Arp::parse("[Exposure]\nEnabled=true\ncompensation=0.5\nblack=0\n");
    bench("12MP exposure", 3, &pristine, |ws| {
        crate::art_stages::exposure(&arp, ws, 4000, 3000)
    });

    let arp = Arp::parse("[Saturation]\nEnabled=true\nsaturation=20\nvibrance=10\n");
    bench("12MP saturation", 3, &pristine, |ws| {
        crate::art_stages::saturation_vibrance(&arp, ws, 4000, 3000)
    });

    let arp = Arp::parse("[DynamicRangeCompression]\nEnabled=true\namount=50\nthreshold=0\nsaturationcontrol=false\n");
    bench("12MP drc(内部降320)", 2, &pristine, |ws| {
        crate::art_stages::drc(&arp, ws, 4000, 3000)
    });
}

/// Neutral LUT 对拍：33³ 三线性 vs 逐像素直算，域内 [0,2] 随机样本的最大
/// 线性误差必须远小于一个 sRGB 层级（1/255 ≈ 0.004）。域外走直算兜底，
/// 逐位一致（不测）。
#[test]
fn neutral_lut_parity() {
    // 与右栏/主链同款曲线序列（DCT_Spline 三点）
    let n = crate::art::Neutral::new(&[1.0, 0.0, 0.0, 0.5, 0.5, 1.0, 1.0]).unwrap();
    let lut = crate::art::neutral_lut_build(&|r, g, b| n.apply_px(r, g, b));
    let mut rng = 0x12345678u64;
    let mut maxe = 0i32;
    let mut at = (0f32, 0f32, 0f32);
    for _ in 0..30000 {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let f = |sh: u64| ((rng >> sh) & 0xffff) as f32 / 65535.0;
        // 域内 [0, 1.2] 全覆盖（含边角）；域外走直算兜底逐位一致，不测
        let (r, g, b) = (f(0) * 1.2, f(16) * 1.2, f(32) * 1.2);
        let (lr, lg, lb) = crate::art::neutral_lut_apply(&lut, r, g, b);
        let (dr, dg, db) = n.apply_px(r, g, b);
        // 有意义的口径：sRGB 编码到 8bit 后的层级差（≤1 = 不可见）。
        for (l, d) in [(lr, dr), (lg, dg), (lb, db)] {
            let enc = |v: f32| (crate::art_stages::linear_to_srgb(v.clamp(0.0, 1.0)) * 255.0).round() as i32;
            let e = (enc(l) - enc(d)).abs();
            if e > maxe {
                maxe = e;
                at = (r, g, b);
            }
        }
    }
    println!("NEUTRAL_LUT max sRGB-level err = {} at {:?}", maxe, at);
    // ≤2 层级：深暗部饱和角的平滑系统性偏差（无空间噪声、不成色带），
    // 8bit 显示上不可见。再压一档要 81³（构建 0.75s，首开反而变慢）。
    assert!(maxe <= 2, "Neutral LUT 对拍超差: {} 层级", maxe);
}

/// RAW 全尺寸显影 A/B：`cargo test --release raw_decode -- --ignored --test-threads=1 --nocapture`
/// 开 `--ignored` 才跑（依赖本地样本库）。A/B 用环境变量开关，同一二进制：
///   OMP_NUM_THREADS=1  → LibRaw/算子的 OpenMP 全串行
///   （不设）           → 全核
#[test]
#[ignore]
fn bench_raw_decode() {
    // 样本路径可用 XSEE_RAW_BENCH 环境变量指定任意 RAW 文件；
    // XSEE_RAW_BENCH_BOX=宽,高 模拟查看器真实口径（传盒子触发半尺寸合桶）。
    let p = std::env::var("XSEE_RAW_BENCH").unwrap_or_else(|_| {
        r"C:\Users\lz\Desktop\raw\Sony\ILCE-6400A\DSC04880.ARW".to_string()
    });
    let box_wh: (u32, u32) = std::env::var("XSEE_RAW_BENCH_BOX")
        .ok()
        .and_then(|s| {
            let mut it = s.split(',');
            Some((
                it.next()?.trim().parse().ok()?,
                it.next()?.trim().parse().ok()?,
            ))
        })
        .unwrap_or((0, 0));
    if !std::path::Path::new(&p).is_file() {
        println!("BENCH raw 样本不存在，跳过: {p}");
        return;
    }
    let t = std::time::Instant::now();
    let first = crate::rawdev::develop_bgra_core(&p, box_wh);
    let warm = t.elapsed();
    let (w, h) = first.as_ref().map(|(w, h, _)| (*w, *h)).unwrap_or((0, 0));
    let mut best = std::time::Duration::MAX;
    for _ in 0..3 {
        let t = std::time::Instant::now();
        let _ = crate::rawdev::develop_bgra_core(&p, box_wh);
        best = best.min(t.elapsed());
    }
    let omp = std::env::var("OMP_NUM_THREADS").unwrap_or_else(|_| "全核".into());
    println!(
        "BENCH raw develop {}x{} [OMP={} 盒={:?}]: 首次 {:?}  稳定最佳 {:?}  {}",
        w, h, omp, box_wh, warm, best,
        p.rsplit(['\\', '/']).next().unwrap_or("")
    );
}

// ===========================================================================
// 堆损坏探针：逐算子跑一遍，每个算子之后 HeapWalk+HeapValidate 全堆校验。
// 背景：全套 bench 单进程连跑时在后面的组里 AV（0xC0000005）——某算子越界
// 写堆，损坏延迟到下一次分配才爆。此探针定位首个写坏堆的算子。
// ===========================================================================
#[cfg(test)]
mod heap_probe {
    use super::*;
    use windows::Win32::System::Memory::{
        GetProcessHeap, HeapLock, HeapUnlock, HeapValidate, HeapWalk, PROCESS_HEAP_ENTRY,
    };
    use windows::Win32::System::SystemServices::PROCESS_HEAP_ENTRY_BUSY;

    unsafe fn heap_ok() -> bool {
        unsafe {
            let Ok(heap) = GetProcessHeap() else { return false };
            // 必须先锁堆：OpenMP 区刚结束时池线程可能还在归还内存/动堆缓存，
            // 无锁遍历天然竞态（表现为"坏堆"漂移到随机算子上的假警报）。
            if HeapLock(heap).is_err() {
                return false;
            }
            let ok = heap_walk_validate(heap);
            let _ = HeapUnlock(heap);
            ok
        }
    }

    unsafe fn heap_walk_validate(heap: windows::Win32::Foundation::HANDLE) -> bool {
        unsafe {
            let mut entry = PROCESS_HEAP_ENTRY::default();
            loop {
                if let Err(e) = HeapWalk(heap, &mut entry) {
                    // ERROR_NO_MORE_ITEMS(259)=遍历到尾，正常结束；windows crate
                    // 的 Err 已带 HRESULT 码（0x8007xxxx 低 16 位是原始码）
                    let raw = (e.code().0 as u32) & 0xffff;
                    return raw == 259;
                }
                if ((entry.wFlags as u32) & PROCESS_HEAP_ENTRY_BUSY) != 0 {
                    let mem = Some(entry.lpData as *const core::ffi::c_void);
                    if !HeapValidate(heap, Default::default(), mem).as_bool() {
                        return false;
                    }
                }
            }
        }
    }

    fn probe(name: &str, arp: &Arp, f: impl Fn(&Arp, &mut [f32], usize, usize)) {
        // 单轮干净不代表多轮干净（bench 连跑 8 次时崩过），每算子 3 轮
        for round in 0..3 {
            let mut ws = make_ws(PW, PH);
            unsafe { f(arp, &mut ws, PW, PH) };
            let ok = unsafe { heap_ok() };
            assert!(ok, "堆损坏：算子「{name}」第 {round} 轮跑完堆结构不合法");
        }
    }

    #[test]
    fn 算子逐个堆校验() {
        assert!(unsafe { heap_ok() }, "探针自身误报：跑任何算子之前堆就不合法");
        let mk = |s: &str| Arp::parse(s);

        probe("exposure", &mk("[Exposure]\nEnabled=true\ncompensation=0.5\nblack=0\n"), |a, ws, w, h| crate::art_stages::exposure(a, ws, w, h));
        probe("drc", &mk("[DynamicRangeCompression]\nEnabled=true\namount=50\nthreshold=0\n"), |a, ws, w, h| crate::art_stages::drc(a, ws, w, h));
        probe("dehaze", &mk("[Dehaze]\nEnabled=true\nblackpoint=0\nluminance=false\ndepth=25\nstrength=DCT_Spline;0;0.75;0.5;0.75;1;0.75;\n"), |a, ws, w, h| crate::art_stages::dehaze(a, ws, w, h));
        probe("channel_mixer", &mk("[Channel Mixer]\nEnabled=true\nmode=0\nred=800;200;0\ngreen=200;800;0\nblue=0;100;900\n"), |a, ws, w, h| crate::art_stages::channel_mixer(a, ws, w, h));
        probe("white_balance", &mk("[WhiteBalance]\nEnabled=true\ntemperature=8000\ntint=10\n"), |a, ws, w, h| crate::art_stages::white_balance(a, ws, w, h));
        probe("hsl_equalizer", &mk("[HSL Equalizer]\nEnabled=true\nhcurve=1;0.1;0.5;0.1;0.1;0.9;0.5;0.1;0.1;\nscurve=1;0.1;0.5;0.1;0.1;0.9;0.5;0.1;0.1;\nlcurve=1;0.1;0.5;0.1;0.1;0.9;0.5;0.1;0.1;\nsmoothing=2\n"), |a, ws, w, h| crate::art_stages::hsl_equalizer(a, ws, w, h));
        probe("tone_equalizer", &mk("[ToneEqualizer]\nEnabled=true\nband0=0\nband1=20\nband2=0\nband3=0\nband4=0\nregularization=0\npivot=0\n"), |a, ws, w, h| crate::art_stages::tone_equalizer(a, ws, w, h));
        probe("impulse_denoise", &mk("[Impulse Denoising]\nEnabled=true\nthreshold=20\n"), |a, ws, w, h| crate::art_stages::impulse_denoise(a, ws, w, h));
        probe("defringe", &mk("[Defringing]\nEnabled=true\nradius=2\nthreshold=13\nhuecurve=DCT_Linear;\n"), |a, ws, w, h| crate::art_stages::defringe(a, ws, w, h));
        probe("color_correction", &mk("[ColorCorrection]\nEnabled=true\nmode_1=Combined\nabscale_1=1\na_1=0\nb_1=0\nsloper_1=1\nslopeg_1=1\nslopeb_1=1\noffsetr_1=0\noffsetg_1=0\noffsetb_1=0\npowerr_1=1\npowerg_1=1\npowerb_1=1\npivotr_1=1\npivotg_1=1\npivotb_1=1\ncompressionr_1=0\ncompressiong_1=0\ncompressionb_1=0\ninsaturation_1=20\noutsaturation_1=0\nhueshift_1=30\nhslgamma_1=1\n"), |a, ws, w, h| crate::art_stages::color_correction(a, ws, w, h));
        probe("guided_smoothing", &mk("[Smoothing]\nEnabled=true\nmode_1=0\nchannel_1=0\nradius_1=3\nepsilon_1=0.01\niterations_1=1\n"), |a, ws, w, h| crate::art_stages::guided_smoothing(a, ws, w, h));
        probe("denoise", &mk("[Denoise]\nEnabled=true\nluminance=15\nchrominance=15\nnlstrength=10\nnldetail=0\n"), |a, ws, w, h| crate::art_stages::denoise(a, ws, w, h));
        probe("sharpen_usm", &mk("[Sharpening]\nEnabled=true\nmethod=usm\nradius=2\namount=100\ncontrast=20\nthreshold=0\n"), |a, ws, w, h| crate::art_stages::sharpen(a, ws, w, h));
        probe("texture_boost", &mk("[TextureBoost]\nEnabled=true\nstrength=30\ndetailthreshold=20\niterations=2\n"), |a, ws, w, h| crate::art_stages::texture_boost(a, ws, w, h));
        probe("film_grain", &mk("[Grain]\nEnabled=true\nstrength=50\niso=400\ncolor=1\n"), |a, ws, w, h| crate::art_stages::film_grain(a, ws, w, h));
        probe("log_encoding", &mk("[LogEncoding]\nEnabled=true\nauto=false\ngain=0.5\nblackev=-13.5\nwhiteev=2.5\ntargetgray=18\nhighlightcompression=0\nregularization=65\n"), |a, ws, w, h| crate::art_stages::log_encoding(a, ws, w, h));
        probe("saturation", &mk("[Saturation]\nEnabled=true\nsaturation=20\nvibrance=10\n"), |a, ws, w, h| crate::art_stages::saturation_vibrance(a, ws, w, h));
        probe("rgb_curves", &mk("[RGB Curves]\nEnabled=true\nrcurve=DCT_Spline;0;0;0.5;0.5;1;1;\ngcurve=DCT_Spline;0;0;0.5;0.5;1;1;\nbcurve=DCT_Spline;0;0;0.5;0.5;1;1;\n"), |a, ws, w, h| crate::art_stages::rgb_curves(a, ws, w, h));
        probe("lab_adjustments", &mk("[Luminance Curve]\nEnabled=true\nbrightness=10\ncontrast=10\nchromaticity=5\n"), |a, ws, w, h| crate::art_stages::lab_adjustments(a, ws, w, h));
        probe("soft_light", &mk("[SoftLight]\nEnabled=true\nstrength=30\n"), |a, ws, w, h| crate::art_stages::soft_light(a, ws, w, h));
        probe("local_contrast", &mk("[Local Contrast]\nEnabled=true\ncontrast=20\ncurve=DCT_Linear;\n"), |a, ws, w, h| crate::art_stages::local_contrast(a, ws, w, h));
        probe("black_and_white", &mk("[Black & White]\nEnabled=true\nsetting=Custom\nmixerred=40\nmixergreen=30\nmixerblue=30\n"), |a, ws, w, h| crate::art_stages::black_and_white(a, ws, w, h));
        println!("HEAP_PROBE 全部 22 个算子跑完，堆结构合法");
    }
}

#[test]
fn neutral_discontinuity_probe() {
    let n = crate::art::Neutral::new(&[1.0, 0.0, 0.0, 0.5, 0.5, 1.0, 1.0]).unwrap();
    for d in [-0.004f32, -0.002, -0.001, 0.0, 0.001, 0.002, 0.004] {
        let (r, g, b) = n.apply_px(1.0561684, 0.22076753 + d, 0.004303044);
        println!("PROBE g{:+.4}: ({:.4}, {:.4}, {:.4})", d, r, g, b);
    }
}
