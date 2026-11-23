//! 阶段 1 探针：默认 layout 与老式子逐像素比对，并顺手把「浮起 / 相接」两组参数画出来。
//!
//!   cargo run --bin layout_probe --target-dir target_alt5c -- work/qc/layout_probe.png [scale]
//!
//! 比对的是几何产出：同一窗口尺寸下，老式子算出的五块板 / 滚动条槽 / 右栏页面矩形
//! 与 `Layout::default().zone_rects()` 的结果画成两张同尺寸位图，逐像素差必须为 0。
//! Windows 上不启停任何进程，所以这里不做窗口截图；窗口像素一致性由
//! `ui::layout::tests::default_geometry_matches_legacy` 在每个 DPI 档上钉住。
#![allow(unsafe_op_in_unsafe_fn)]

use image::{ImageBuffer, Rgba};
use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, CreateSolidBrush,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, FillRect, HDC, HGDIOBJ, SelectObject,
};
use xsee_host::anim::ease_rail;
use xsee_host::theme::{self, Skin};
use xsee_host::ui::layout::{Layout, ZoneIn, ZoneOut};

const W: i32 = 1280;
const H: i32 = 800;

fn px(v: f64, k: f64) -> i32 {
    (v * k).round() as i32
}

fn zi(k: f64) -> ZoneIn {
    ZoneIn {
        m: px(12.0, k),
        bar_h: px(56.0, k),
        rail_open: px(118.0, k),
        rail_t: 0.0,
        insp_t: 1.0,
        insp_linear: false,
        org_w: px(286.0, k),
        dock_w: px(650.0, k),
        pill_need: px(940.0, k),
        any_page: true,
        detail: false,
        pane_head_h: px(26.0, k),
        page_dy: 0,
        tree_rows: 0,
        tree_on: true,
        row: px(26.0, k),
    }
}

/// 老 `browse::zones()` 的式子原样抄一份，作为逐像素比对的参照。
fn legacy(rc: RECT, k: f64, i: &ZoneIn) -> ZoneOut {
    let m = i.m;
    let bar_h = i.bar_h;
    let wall_t = rc.top + m + bar_h + m;
    let wall_b = (rc.bottom - m - bar_h - m).max(wall_t + px(60.0, k));
    let zl = rc.left + m;
    let zr = (rc.right - px(160.0, k)).max(zl + px(240.0, k));
    let cap_w = px(940.0, k);
    let want = if i.pill_need > 0 {
        i.pill_need.min(cap_w)
    } else {
        cap_w
    };
    let pill_w = want.max(px(300.0, k)).min(zr - zl);
    let pl = (rc.left + ((rc.right - rc.left) - pill_w) / 2)
        .min(zr - pill_w)
        .max(zl);
    let pill = RECT {
        left: pl,
        top: rc.top + m,
        right: pl + pill_w,
        bottom: rc.top + m + bar_h,
    };

    let left_w = px(56.0, k);
    let rail_open = i.rail_open.max(px(118.0, k));
    let rail_w = left_w + (((rail_open - left_w).max(0)) as f64 * ease_rail(i.rail_t)) as i32;
    let rail = RECT {
        left: rc.left + m,
        top: wall_t,
        right: rc.left + m + rail_w,
        bottom: wall_b,
    };

    let half = (rc.right - rc.left) / 2;
    let base_w = if i.org_w >= px(170.0, k) {
        i.org_w.min(half)
    } else {
        px(286.0, k).min(half)
    };
    let insp_w = (base_w as f64 * ease_rail(i.insp_t)).round() as i32;
    let insp_r = rc.right - m;
    let insp = if i.any_page && insp_w >= px(24.0, k) {
        RECT {
            left: insp_r - insp_w,
            top: wall_t,
            right: insp_r,
            bottom: wall_b,
        }
    } else {
        RECT {
            left: insp_r,
            top: wall_t,
            right: insp_r,
            bottom: wall_t,
        }
    };
    let page_top = insp.top + m + px(30.0, k) + px(6.0, k);
    let page = if i.any_page {
        RECT {
            left: insp.left + m,
            top: page_top + i.page_dy,
            right: insp.right - m,
            bottom: insp.bottom - m,
        }
    } else {
        RECT {
            left: insp.left,
            top: insp.top,
            right: insp.left,
            bottom: insp.top,
        }
    };

    let dock_bottom = rc.bottom - m;
    let room = (rc.right - rc.left - m * 2).max(px(240.0, k));
    let dock_w = if i.dock_w > 0 { i.dock_w } else { px(650.0, k) }.clamp(px(240.0, k), room);
    let dock_left = rc.left + ((rc.right - rc.left) - dock_w) / 2;
    let dock = RECT {
        left: dock_left,
        top: dock_bottom - bar_h,
        right: dock_left + dock_w,
        bottom: dock_bottom,
    };

    let wall_r = if i.any_page {
        (insp_r - base_w - m).max(rc.left + px(140.0, k))
    } else {
        (rc.right - m).max(rc.left + px(140.0, k))
    };
    let sbw = px(10.0, k).max(px(8.0, k));
    let p2 = px(2.0, k).max(2);
    let head_h = if i.detail { i.pane_head_h } else { 0 };
    let grid = RECT {
        left: rc.left + m + left_w + m,
        top: wall_t + p2 + head_h,
        right: (wall_r - sbw - p2).max(rc.left + px(140.0, k)),
        bottom: (wall_b - p2).max(wall_t + p2 + head_h + 1),
    };
    let gsb = RECT {
        left: wall_r - sbw - p2,
        top: wall_t + p2,
        right: wall_r - p2,
        bottom: (wall_b - p2).max(wall_t + p2 + 1),
    };
    let tree = if i.tree_on {
        let want = px(32.0, k) + i.tree_rows * i.row + px(9.0, k);
        let tl = rc.left + m + left_w + m;
        RECT {
            left: tl,
            top: wall_t,
            right: tl + px(236.0, k),
            bottom: (wall_t + want).min(wall_b),
        }
    } else {
        RECT {
            left: rc.left,
            top: wall_t,
            right: rc.left,
            bottom: wall_t,
        }
    };
    let spo = if i.any_page {
        RECT {
            left: insp.left - px(6.0, k),
            top: insp.top,
            right: insp.left + px(6.0, k),
            bottom: insp.bottom,
        }
    } else {
        RECT {
            left: insp.left,
            top: insp.top,
            right: insp.left,
            bottom: insp.top,
        }
    };
    ZoneOut {
        pill,
        rail,
        insp,
        tree,
        grid,
        gsb,
        dock,
        page,
        spo,
        wall_t,
        wall_b,
        wall_r,
    }
}

fn blend(buf: &mut [u8], w: i32, x: i32, y: i32, c: [u8; 4], a: f64) {
    if x < 0 || y < 0 || x >= w || y >= (buf.len() as i32 / 4 / w) {
        return;
    }
    let i = ((y * w + x) * 4) as usize;
    let a = a.clamp(0.0, 1.0);
    for j in 0..4 {
        let dst = buf[i + j] as f64;
        buf[i + j] = (dst * (1.0 - a) + c[j] as f64 * a).round() as u8;
    }
}

fn fill_rect(buf: &mut [u8], w: i32, r: RECT, c: [u8; 4], a: f64) {
    for y in r.top..r.bottom {
        for x in r.left..r.right {
            blend(buf, w, x, y, c, a);
        }
    }
}

fn outline(buf: &mut [u8], w: i32, r: RECT, c: [u8; 4]) {
    if r.right <= r.left || r.bottom <= r.top {
        return;
    }
    for x in r.left..r.right {
        blend(buf, w, x, r.top, c, 1.0);
        blend(buf, w, x, r.bottom - 1, c, 1.0);
    }
    for y in r.top..r.bottom {
        blend(buf, w, r.left, y, c, 1.0);
        blend(buf, w, r.right - 1, y, c, 1.0);
    }
}

fn draw(buf: &mut [u8], w: i32, z: &ZoneOut) {
    // 五块板 + 槽 + 页面：颜色只用于看懂分区，不参与真值。
    fill_rect(buf, w, z.pill, [230, 170, 70, 255], 0.55);
    fill_rect(buf, w, z.rail, [80, 190, 130, 255], 0.55);
    fill_rect(buf, w, z.grid, [150, 160, 180, 255], 0.35);
    fill_rect(buf, w, z.gsb, [110, 110, 120, 255], 0.75);
    fill_rect(buf, w, z.insp, [170, 120, 230, 255], 0.55);
    fill_rect(buf, w, z.dock, [70, 140, 230, 255], 0.55);
    if z.tree.right > z.tree.left {
        fill_rect(buf, w, z.tree, [240, 220, 120, 255], 0.45);
        outline(buf, w, z.tree, [255, 245, 190, 255]);
    }
    if z.page.right > z.page.left {
        outline(buf, w, z.page, [210, 190, 255, 255]);
    }
    if z.spo.right > z.spo.left {
        outline(buf, w, z.spo, [255, 120, 120, 255]);
    }
    for r in [z.pill, z.rail, z.grid, z.insp, z.dock] {
        outline(buf, w, r, [235, 235, 235, 255]);
    }
}

fn blank(w: i32, h: i32) -> Vec<u8> {
    let mut v = vec![0u8; (w * h * 4) as usize];
    for i in 0..(w * h) as usize {
        v[i * 4] = 22;
        v[i * 4 + 1] = 24;
        v[i * 4 + 2] = 30;
        v[i * 4 + 3] = 255;
    }
    v
}

fn zi_skin(k: f64) -> ZoneIn {
    // 皮肤探针不传「记住的右栏宽」：`org_w=0` 让右栏走 `L.right.w`，
    // 不然 286 会把三套皮肤各自写的 346 / 360 / 342 全盖掉。
    ZoneIn { org_w: 0, ..zi(k) }
}

/// 从皮肤文件里只取 `L.*` 行，套在默认骨架上——探针不启动窗口，也不碰全局视觉。
fn layout_from_skin(path: &str) -> Layout {
    let mut l = Layout::default();
    let Ok(txt) = std::fs::read_to_string(path) else {
        return l;
    };
    for line in txt.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let k = k.trim();
            if k.starts_with("L.") {
                l.set(k, v.trim());
            }
        }
    }
    l.settle();
    l
}

/// 从皮肤文件里取五基色（`b.*`）；缺一行就用出厂那套。
fn bases_from_skin(path: &str) -> [u32; 5] {
    let mut b = [0x0b0d10u32, 0xeef0f2, 0xc8f050, 0x9aa3ad, 0x0d1014];
    let Ok(txt) = std::fs::read_to_string(path) else {
        return b;
    };
    for line in txt.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        let idx = match k {
            "b.ground" => 0,
            "b.ink" => 1,
            "b.accent" => 2,
            "b.accent_deep" => 3,
            "b.inv" => 4,
            _ => continue,
        };
        if let Some(hex) = v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
            if let Ok(c) = u32::from_str_radix(hex, 16) {
                b[idx] = c;
            }
        }
    }
    b
}

/// 真走一遍窗口底色的绘制路径（`glass::bg_ground`），把 DIB 抓成 RGBA。
/// 这是离屏探针，不启停任何进程：同一套 GDI 代码，只是目标面换成了我们的位图。
unsafe fn render_bg(skin: &Skin, w: i32, h: i32) -> (Vec<u8>, i32) {
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let dib = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).expect("dib");
    let mem: HDC = CreateCompatibleDC(None);
    let old = SelectObject(mem, HGDIOBJ(dib.0));
    let r = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    };
    let mode = theme::visual().bg();
    let ok = xsee_host::glass::bg_ground(mem, &r, skin);
    if !ok {
        // 默认皮肤走图片档；这张图不在盘上时窗口退回墙色，这里用同一个地面色。
        let br = CreateSolidBrush(COLORREF(
            ((skin.canvas & 0xff) << 16) | (skin.canvas & 0xff00) | ((skin.canvas >> 16) & 0xff),
        ));
        let _ = FillRect(mem, &r, br);
        let _ = DeleteObject(HGDIOBJ(br.0));
    }
    let n = (w * h * 4) as usize;
    let src = std::slice::from_raw_parts(bits as *const u8, n);
    let mut out = vec![0u8; n];
    for i in 0..(w * h) as usize {
        out[i * 4] = src[i * 4 + 2];
        out[i * 4 + 1] = src[i * 4 + 1];
        out[i * 4 + 2] = src[i * 4];
        out[i * 4 + 3] = 255;
    }
    SelectObject(mem, old);
    let _ = DeleteDC(mem);
    let _ = DeleteObject(HGDIOBJ(dib.0));
    (out, mode)
}

/// 一张底色图的三条硬指标：唯一色数（=1 就是纯色，没有贴图痕迹）、
/// 横/竖相邻最大通道差（量化台阶）、亮度阶梯数（渐变是否成条带）。
fn metrics(buf: &[u8], w: i32, h: i32) -> (usize, i32, i32, usize) {
    let mut set = std::collections::HashSet::new();
    let mut lums = std::collections::HashSet::new();
    let mut dx = 0i32;
    let mut dy = 0i32;
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let (r, g, b) = (buf[i] as i32, buf[i + 1] as i32, buf[i + 2] as i32);
            set.insert((r as u32) << 16 | (g as u32) << 8 | b as u32);
            lums.insert((r * 299 + g * 587 + b * 114) / 1000);
            if x + 1 < w {
                let j = ((y * w + x + 1) * 4) as usize;
                for c in 0..3 {
                    dx = dx.max((buf[i + c] as i32 - buf[j + c] as i32).abs());
                }
            }
            if y + 1 < h {
                let j = (((y + 1) * w + x) * 4) as usize;
                for c in 0..3 {
                    dy = dy.max((buf[i + c] as i32 - buf[j + c] as i32).abs());
                }
            }
        }
    }
    (set.len(), dx, dy, lums.len())
}

/// 最近邻 4× 放大一块区域，标注用的是原始像素，不做任何插值。
fn zoom4(buf: &[u8], w: i32, r: RECT) -> Vec<u8> {
    let (zw, zh) = ((r.right - r.left) * 4, (r.bottom - r.top) * 4);
    let mut out = vec![0u8; (zw * zh * 4) as usize];
    for y in 0..zh {
        for x in 0..zw {
            let sx = r.left + x / 4;
            let sy = r.top + y / 4;
            let s = ((sy * w + sx) * 4) as usize;
            let d = ((y * zw + x) * 4) as usize;
            out[d..d + 4].copy_from_slice(&buf[s..s + 4]);
        }
    }
    out
}

fn main() {
    let mut args = std::env::args().skip(1);
    let out = args.next().unwrap_or_else(|| "layout_probe.png".into());
    let k: f64 = args
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1.0f64)
        .max(0.25);
    let (w, h) = (px(W as f64, k), px(H as f64, k));
    let rc = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    };
    let i = zi(k);

    let old = legacy(rc, k, &i);
    let new = Layout::default().zone_rects(rc, k, &i);

    let mut a = blank(w, h);
    let mut b = blank(w, h);
    draw(&mut a, w, &old);
    draw(&mut b, w, &new);

    let mut diff = 0usize;
    let mut first = None;
    for i in 0..(w * h) as usize {
        let (x, y) = (i as i32 % w, i as i32 / w);
        let same = a[i * 4..i * 4 + 4] == b[i * 4..i * 4 + 4];
        if !same {
            diff += 1;
            if first.is_none() {
                first = Some((x, y));
            }
        }
    }

    println!("scale={k}  size={w}x{h}");
    println!("legacy = {old:?}");
    println!("default= {new:?}");
    println!("DIFF_PIXELS={diff}");
    if let Some((x, y)) = first {
        println!("FIRST_DIFF=({x},{y})");
    }

    // 三格并排：老式子 / 默认 layout / 相接直角参数组，方便一眼看出默认 0 差异、
    // 以及 gap=0、radius=0 时板与板确实接上了。
    let gap = px(16.0, k);
    let tw = w * 3 + gap * 2;
    let mut sheet = blank(tw, h);
    for x in 0..w {
        for y in 0..h {
            let px0 = ((y * tw + x) * 4) as usize;
            let src = ((y * w + x) * 4) as usize;
            sheet[px0..px0 + 4].copy_from_slice(&a[src..src + 4]);
        }
    }
    let ox = w + gap;
    for x in 0..w {
        for y in 0..h {
            let px0 = ((y * tw + ox + x) * 4) as usize;
            let src = ((y * w + x) * 4) as usize;
            sheet[px0..px0 + 4].copy_from_slice(&b[src..src + 4]);
        }
    }

    let mut l2 = Layout::default();
    l2.top.gap = Some(0.0);
    l2.bottom.gap = Some(0.0);
    l2.left.gap = Some(0.0);
    l2.right.gap = Some(0.0);
    l2.top.radius = Some(0.0);
    l2.bottom.radius = Some(0.0);
    l2.left.radius = Some(0.0);
    l2.right.radius = Some(0.0);
    let joined = l2.zone_rects(rc, k, &i);
    let mut c = blank(w, h);
    draw(&mut c, w, &joined);
    let ox = w * 2 + gap * 2;
    for x in 0..w {
        for y in 0..h {
            let px0 = ((y * tw + ox + x) * 4) as usize;
            let src = ((y * w + x) * 4) as usize;
            sheet[px0..px0 + 4].copy_from_slice(&c[src..src + 4]);
        }
    }

    // ---- 三套皮肤：同一份骨架 + 各自参数组（A 浮起 / B 相接）----
    let paths = [
        ("浮光 A", "resources/skins/皮肤/深色/浮光·深空浮片.skin"),
        ("案纸 B", "resources/skins/皮肤/浅色/案纸·赭橙.skin"),
        ("看图台 B", "resources/skins/皮肤/深色/看图台·依据版.skin"),
    ];
    let si = zi_skin(k);
    let mut sheet3 = blank(tw, h);
    for (idx, (name, path)) in paths.iter().enumerate() {
        let l = layout_from_skin(path);
        let z = l.zone_rects(rc, k, &si);
        println!("--- {name}  {path}");
        for (tag, r) in [
            ("pill", z.pill),
            ("rail", z.rail),
            ("grid", z.grid),
            ("insp", z.insp),
            ("dock", z.dock),
            ("page", z.page),
        ] {
            println!(
                "  {tag:<5} {}x{} @({},{})",
                r.right - r.left,
                r.bottom - r.top,
                r.left,
                r.top
            );
        }
        let mut one = blank(w, h);
        draw(&mut one, w, &z);
        let ox = idx as i32 * (w + gap);
        for x in 0..w {
            for y in 0..h {
                let d = ((y * tw + ox + x) * 4) as usize;
                let s = ((y * w + x) * 4) as usize;
                sheet3[d..d + 4].copy_from_slice(&one[s..s + 4]);
            }
        }
    }

    let img3: ImageBuffer<Rgba<u8>, Vec<u8>> =
        ImageBuffer::from_raw(tw as u32, h as u32, sheet3).expect("buffer");
    let out3 = format!("{}_skins.png", out.trim_end_matches(".png"));
    img3.save(&out3).expect("save png");
    println!("wrote {out3}  (左: 浮光 A / 中: 案纸 B / 右: 看图台 B)");

    let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
        ImageBuffer::from_raw(tw as u32, h as u32, sheet).expect("buffer");
    img.save(&out).expect("save png");
    println!("wrote {out}  {tw}x{h}  (左: 老式子 / 中: 默认 layout / 右: gap=0 radius=0)");
    assert_eq!(diff, 0, "默认 layout 与老式子在像素上不一致");

    // ---- 底色探针：整窗 100% + 同一块区域 4×（真走 GDI 底色路径）----
    let zw = px(120.0, k) * 4;
    let zh = px(80.0, k) * 4;
    let gap = px(16.0, k);
    let bw = w + gap + zw;
    let bh = h * 3 + gap * 2;
    let mut bg_sheet = vec![0u8; (bw * bh * 4) as usize];
    for i in 0..(bw * bh) as usize {
        bg_sheet[i * 4] = 18;
        bg_sheet[i * 4 + 1] = 18;
        bg_sheet[i * 4 + 2] = 18;
        bg_sheet[i * 4 + 3] = 255;
    }

    // 默认皮肤（内置、不带 sf.bg）先测一次：必须还是图片档，缺图时退回同一支地面色。
    let dflt = theme::glass_skin();
    let dvis = theme::Visual::default();
    theme::set_visual(dvis);
    let (_d_buf, d_mode) = unsafe { render_bg(&dflt, w, h) };
    println!(
        "\n--- default（内置皮肤）  sf.bg={d_mode}（缺省 = 图片档）  图在盘上={}；\
         实窗走 `photo_ground` → 失败退回 `ground()`（墙色 + 淡光），这条路径与改前逐字相同，\
         探针只验档位，不替代默认皮肤的整窗截图",
        std::path::Path::new(xsee_host::glass::WALL_PHOTO).exists()
    );

    let rows = [
        ("浮光 A", "resources/skins/皮肤/深色/浮光·深空浮片.skin"),
        ("案纸 B", "resources/skins/皮肤/浅色/案纸·赭橙.skin"),
        ("看图台 B", "resources/skins/皮肤/深色/看图台·依据版.skin"),
    ];
    for (idx, (name, path)) in rows.iter().enumerate() {
        let look = theme::look_of_file(std::path::Path::new(path)).expect("skin");
        theme::set_visual(look.visual);
        let skin = Skin::from_bases(bases_from_skin(path));
        let (buf, mode) = unsafe { render_bg(&skin, w, h) };
        let (from, to) = xsee_host::glass::bg_colors(&skin);
        let (uniq, dx, dy, lums) = metrics(&buf, w, h);
        println!("\n--- {name}  {path}");
        println!(
            "  sf.bg={mode}  起点=#{from:06x}  终点=#{to:06x}  角度={}",
            theme::visual().bg_angle()
        );
        println!("  唯一色数={uniq}  相邻最大通道差 横={dx} 竖={dy}  亮度阶梯数={lums}");
        for (tag, x, y) in [
            ("左上", 8, 8),
            ("右上", w - 8, 8),
            ("中心", w / 2, h / 2),
            ("左下", 8, h - 8),
            ("右下", w - 8, h - 8),
        ] {
            let i = ((y * w + x) * 4) as usize;
            println!(
                "   {tag} #{:02x}{:02x}{:02x}",
                buf[i],
                buf[i + 1],
                buf[i + 2]
            );
        }
        let zr = RECT {
            left: w / 2 - px(60.0, k),
            top: h / 2 - px(40.0, k),
            right: w / 2 + px(60.0, k),
            bottom: h / 2 + px(40.0, k),
        };
        let z = zoom4(&buf, w, zr);
        let stem = format!("{}_bg{}", out.trim_end_matches(".png"), idx);
        ImageBuffer::<Rgba<u8>, _>::from_raw(w as u32, h as u32, buf.clone())
            .unwrap()
            .save(format!("{stem}.png"))
            .expect("save full");
        ImageBuffer::<Rgba<u8>, _>::from_raw(zw as u32, zh as u32, z.clone())
            .unwrap()
            .save(format!("{stem}_zoom4.png"))
            .expect("save zoom");
        let ox = 0;
        let oy = idx as i32 * (h + gap);
        for y in 0..h {
            for x in 0..w {
                let d = (((oy + y) * bw + ox + x) * 4) as usize;
                let s = ((y * w + x) * 4) as usize;
                bg_sheet[d..d + 4].copy_from_slice(&buf[s..s + 4]);
            }
        }
        let zy = oy + (h - zh) / 2;
        for y in 0..zh {
            for x in 0..zw {
                let d = (((zy + y) * bw + w + gap + x) * 4) as usize;
                let s = ((y * zw + x) * 4) as usize;
                bg_sheet[d..d + 4].copy_from_slice(&z[s..s + 4]);
            }
        }
    }
    // 还原默认视觉，别把探针的最后一支皮肤留给后面的断言。
    theme::set_visual(theme::Visual::default());
    let bgout = format!("{}_bg.png", out.trim_end_matches(".png"));
    ImageBuffer::<Rgba<u8>, _>::from_raw(bw as u32, bh as u32, bg_sheet)
        .unwrap()
        .save(&bgout)
        .expect("save bg sheet");
    println!("\nwrote {bgout}  {bw}x{bh}  (每行左: 整窗100% / 右: 同一底色区域4×)");
}
