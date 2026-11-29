//! 把所有图标摊成一张 PNG，好逐枚看图形对不对。
//! 界面是 GDI 画的，无头浏览器截不到，所以这里把同一套绘制代码落到一张内存位图上再存盘。
//! 图标名打在每一格下面，改完跑一次就能看见哪枚画歪了。
//!
//!   cargo run --release --bin glyphgrid -- work/qc/glyphs_menu.png
//!   cargo run --release --bin glyphgrid -- work/qc/glyphs_sets.png --sets
//!   cargo run --release --bin glyphgrid -- work/qc/glyphs_named.png --named
use image::RgbaImage;
use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::core::PCWSTR;

use xsee_host::glyphs;
use xsee_host::menuicons;

const CELL: i32 = 56;
const LABEL: i32 = 20;
const PAD: i32 = 8;
const BG: u32 = 0x001e_1814;
const INK: u32 = 0x00f2_f5f8;
const DIM: u32 = 0x00a8_b4c0;

struct Surf {
    hdc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    w: i32,
    h: i32,
}

unsafe fn surf(w: i32, h: i32) -> Surf {
    let screen = GetDC(None);
    let hdc = CreateCompatibleDC(Some(screen));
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
    let bmp = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
    let old = SelectObject(hdc, HGDIOBJ(bmp.0));
    let name: Vec<u16> = "Consolas".encode_utf16().chain([0]).collect();
    let f = CreateFontW(
        13,
        0,
        0,
        0,
        FW_NORMAL.0 as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS,
        CLEARTYPE_QUALITY,
        0,
        PCWSTR(name.as_ptr()),
    );
    let br = CreateSolidBrush(COLORREF(BG));
    let _ = FillRect(
        hdc,
        &RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        },
        br,
    );
    let _ = DeleteObject(HGDIOBJ(br.0));
    let _ = SelectObject(hdc, HGDIOBJ(f.0));
    let _ = SetBkMode(hdc, TRANSPARENT);
    let _ = ReleaseDC(None, screen);
    Surf {
        hdc,
        bmp,
        old,
        bits: bits as *mut u8,
        w,
        h,
    }
}

unsafe fn put(s: &Surf, g: &glyphs::Glyph, x: i32, y: i32) {
    glyphs::paint(s.hdc, g, x, y, 26, INK, BG);
}

unsafe fn say(s: &Surf, x: i32, y: i32, w: i32, text: &str, col: u32) {
    SetTextColor(s.hdc, COLORREF(col));
    let mut u: Vec<u16> = text.encode_utf16().collect();
    let mut r = RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + LABEL,
    };
    let _ = DrawTextW(
        s.hdc,
        &mut u,
        &mut r,
        DT_CENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
}

unsafe fn kill(s: &Surf) {
    SelectObject(s.hdc, s.old);
    let _ = DeleteObject(HGDIOBJ(s.bmp.0));
    let _ = DeleteDC(s.hdc);
}

fn save(s: &Surf, path: &str) {
    let n = (s.w * s.h) as usize;
    let src = unsafe { std::slice::from_raw_parts(s.bits, n * 4) };
    let mut px = vec![0u8; n * 4];
    for i in 0..n {
        px[i * 4] = src[i * 4 + 2];
        px[i * 4 + 1] = src[i * 4 + 1];
        px[i * 4 + 2] = src[i * 4];
        px[i * 4 + 3] = 255;
    }
    match RgbaImage::from_raw(s.w as u32, s.h as u32, px) {
        Some(img) => {
            let p = std::path::Path::new(path);
            if let Some(d) = p.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            match img.save_with_format(p, image::ImageFormat::Png) {
                Ok(_) => println!("写了 {path}  {}×{}", s.w, s.h),
                Err(e) => eprintln!("存盘失败 {path}: {e}"),
            }
        }
        None => eprintln!("位图组不起来"),
    }
}

/// 菜单那一套：命令号、语义键、顶层六条、带子菜单那几条，全摊开。
unsafe fn sheet_menu(path: &str) {
    let mut items: Vec<(String, &glyphs::Glyph)> = Vec::new();
    for (id, g) in menuicons::MAP {
        items.push((id.to_string(), *g));
    }
    for (k, g) in menuicons::NAMED {
        items.push((format!("#{k}"), *g));
    }
    for (k, _key, g) in menuicons::TOPS {
        items.push((format!("$ {k}"), *g));
    }
    for (k, _key, g) in menuicons::SUBS {
        items.push((format!("& {k}"), *g));
    }
    let cols = 12;
    let rows = items.len().div_ceil(cols as usize) as i32;
    let s = surf(cols * CELL + 2 * PAD, rows * (CELL + LABEL) + 2 * PAD);
    for (i, (name, g)) in items.iter().enumerate() {
        let cx = PAD + (i as i32 % cols) * CELL;
        let cy = PAD + (i as i32 / cols) * (CELL + LABEL);
        put(&s, g, cx + (CELL - 26) / 2, cy);
        say(&s, cx - 8, cy + 27, CELL + 16, name, DIM);
    }
    println!(
        "菜单图标 {}/{} 枚（{} 命令号 + {} 语义键 + {} 顶层 + {} 子菜单）",
        items.len(),
        items.len(),
        menuicons::MAP.len(),
        menuicons::NAMED.len(),
        menuicons::TOPS.len(),
        menuicons::SUBS.len()
    );
    save(&s, path);
    kill(&s);
}

/// 47 套版式：一行一套，十枚槽位按固定顺序排。缺枚的画一个空框。
unsafe fn sheet_sets(path: &str) {
    let all = glyphs::all();
    let cols = 10;
    let gut = 200;
    let s = surf(
        gut + cols * CELL + 2 * PAD,
        all.len() as i32 * (CELL + LABEL) + 2 * PAD,
    );
    let mut miss: Vec<String> = Vec::new();
    for (r, set) in all.iter().enumerate() {
        let cy = PAD + r as i32 * (CELL + LABEL);
        say(&s, 2, cy + 6, gut - 8, set.key, DIM);
        let mut n = 0;
        for (i, g) in set.glyphs.iter().enumerate() {
            let cx = gut + PAD + i as i32 * CELL;
            match g {
                Some(g) => {
                    n += 1;
                    put(&s, g, cx + (CELL - 26) / 2, cy);
                }
                None => {
                    let pen = CreatePen(PS_SOLID, 1, COLORREF(0x0050_6070));
                    let ob = SelectObject(s.hdc, HGDIOBJ(pen.0));
                    let _ = Rectangle(s.hdc, cx + 8, cy + 8, cx + CELL - 8, cy + CELL - 8);
                    SelectObject(s.hdc, ob);
                    let _ = DeleteObject(HGDIOBJ(pen.0));
                }
            }
        }
        if n != set.glyphs.len() {
            miss.push(format!("{} {n}/{}", set.key, set.glyphs.len()));
        }
    }
    save(&s, path);
    kill(&s);
    println!("版式 {} 套，每套 {} 槽", all.len(), all[0].glyphs.len());
    println!(
        "缺枚：{}",
        if miss.is_empty() {
            "无".to_string()
        } else {
            miss.join("、")
        }
    );
}


/// 每套一张图：全部具名槽按 00 参考的顺序画。report.csv（xicon_refill 干跑产物）
/// 在旁边就按 IoU 从低到高排（最可疑的排最前），没有就按参考序。
/// 旁边落一个 .txt 索引：格子号 → 名字 / IoU / 上游名，目检时对着查。
unsafe fn sheet_packs(outdir: &str) {
    use std::collections::HashMap;
    // 参考名序：从 00 套的 [n=] 行抽（这套必须是全的，它是 206 名的出处）
    let mut ref_names: Vec<String> = Vec::new();
    let skin = xsee_host::theme::skin_dir().join("图标");
    if let Ok(text) = std::fs::read_to_string(skin.join("00-tabler_line.icons")) {
        for line in text.lines() {
            let l = line.trim();
            if l.starts_with("[n=") && l.ends_with(']') {
                ref_names.push(l[3..l.len() - 1].to_string());
            }
        }
    }
    // report.csv: pack,name,anchor,lib_icon,kw,iou,style → (pack,name) → iou
    let mut iou_map: HashMap<(String, String), f64> = HashMap::new();
    let mut icon_map: HashMap<(String, String), String> = HashMap::new();
    let rep = outdir_parent(outdir).join("report.csv");
    if let Ok(text) = std::fs::read_to_string(&rep) {
        for (i, line) in text.lines().enumerate() {
            if i == 0 {
                continue;
            }
            let f: Vec<&str> = line.split(',').collect();
            if f.len() >= 6 {
                if let Ok(v) = f[5].parse::<f64>() {
                    iou_map.insert((f[0].to_string(), f[1].to_string()), v);
                    icon_map.insert((f[0].to_string(), f[1].to_string()), f[3].to_string());
                }
            }
        }
    }
    let _ = std::fs::create_dir_all(outdir);
    let cols = 8usize;
    let chunk = 48usize;
    let all = glyphs::all();
    for set in all.iter() {
        // 这套缺的名（report 里有的按 IoU 升序，其余按参考序）排在前面
        let mut order: Vec<(String, f64)> = Vec::new();
        for name in &ref_names {
            let k = (set.key.to_string(), name.clone());
            let v = iou_map.get(&k).copied().unwrap_or(9.0);
            order.push((name.clone(), v));
        }
        let mut weak: Vec<(String, f64)> = order
            .iter()
            .filter(|(_, v)| *v < 9.0)
            .map(|(n, v)| (n.clone(), *v))
            .collect();
        weak.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap());
        let mut names: Vec<String> = weak.into_iter().map(|(n, _)| n).collect();
        names.extend(order.iter().filter(|(_, v)| *v >= 9.0).map(|(n, _)| n.clone()));
        let total = names.len();
        for (c, part) in names.chunks(chunk).enumerate() {
            let rows = part.len().div_ceil(cols) as i32;
            let gut = 170;
            let s = surf(
                gut + cols as i32 * CELL + 2 * PAD,
                rows * (CELL + LABEL + 8) + 2 * PAD + LABEL,
            );
            say(
                &s,
                PAD,
                PAD / 2,
                4000,
                &format!("{}  分片 {}/{}  共 {}（IoU 低→高，9=原有）", set.key, c + 1, total.div_ceil(chunk), total),
                DIM,
            );
            let mut idx_lines: Vec<String> = Vec::new();
            for (i, name) in part.iter().enumerate() {
                let cx = gut + PAD + (i % cols) as i32 * CELL;
                let cy = PAD + LABEL + (i / cols) as i32 * (CELL + LABEL + 8);
                let k = (set.key.to_string(), name.clone());
                let (g, fb) = match set.glyph_named(name) {
                    Some(g) => (Some(g), false),
                    None => (menuicons::named(name), true),
                };
                match g {
                    Some(g) => put(&s, g, cx + (CELL - 26) / 2, cy),
                    None => {
                        let pen = CreatePen(PS_SOLID, 1, COLORREF(0x0050_6070));
                        let ob = SelectObject(s.hdc, HGDIOBJ(pen.0));
                        let _ = Rectangle(s.hdc, cx + 8, cy + 8, cx + CELL - 8, cy + CELL - 8);
                        SelectObject(s.hdc, ob);
                        let _ = DeleteObject(HGDIOBJ(pen.0));
                    }
                }
                let iou_s = iou_map
                    .get(&k)
                    .map(|v| format!(" iou={v:.2}"))
                    .unwrap_or_default();
                let ic = icon_map.get(&k).map(|v| format!(" <- {}", v)).unwrap_or_default();
                say(&s, cx - 8, cy + 27, CELL + 16, &format!("#{}", i + c * chunk + 1), DIM);
                idx_lines.push(format!("#{} {}{}{}", i + c * chunk + 1, name, iou_s, ic));
            }
            let out = format!(
                "{}/{}-{}.png",
                outdir,
                set.key,
                c + 1
            );
            save(&s, &out);
            kill(&s);
            let _ = std::fs::write(
                format!("{}/{}-{}.txt", outdir, set.key, c + 1),
                idx_lines.join("\n"),
            );
        }
    }
    println!("具名槽总表 {} 套 → {}", all.len(), outdir);
}

fn outdir_parent(outdir: &str) -> std::path::PathBuf {
    std::path::Path::new(outdir)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

/// 底坞那 8 枚功能图形：一行一套，缺这套的画 Tabler 兜底那枚并在名字前打个叹号。
/// 分片存盘（每片 12 套），一张图三四千像素高会被压缩，看不出笔画对错。
unsafe fn sheet_named(path: &str) {
    const SLOTS: [&str; 18] = [
        "screenshot",
        "canvas",
        "convert",
        "menu",
        "view-thumb",
        "view-small",
        "view-list",
        "view-detail",
        "drive",
        "pc",
        "star",
        "tag",
        "pic",
        "file",
        "clock",
        "window-min",
        "window-max",
        "window-close",
    ];
    let all = glyphs::all();
    let gut = 168;
    let chunk = 12usize;
    for (n, part) in all.chunks(chunk).enumerate() {
        let w = gut + SLOTS.len() as i32 * (CELL / 2) + 2 * PAD;
        let h = part.len() as i32 * (CELL + LABEL) + 2 * PAD + LABEL;
        let s = surf(w, h);
        say(
            &s,
            PAD,
            PAD / 2,
            w - 2 * PAD,
            "槽序 1截屏 2画布 3转换 4菜单 5图块 6小图 7列表 8详细 9盘 10电脑 11星 12标签 13图 14文件 15时钟 16小 17大 18关（!＝这套没有，走兜底；文件夹不在这张表里，固定一枚）",
            DIM,
        );
        for (r, set) in part.iter().enumerate() {
            let cy = PAD + LABEL + r as i32 * (CELL + LABEL);
            say(&s, 2, cy + 6, gut - 8, set.key, DIM);
            for (i, name) in SLOTS.iter().enumerate() {
                let cx = gut + PAD + i as i32 * (CELL / 2);
                let (g, fb) = match set.glyph_named(name) {
                    Some(g) => (Some(g), false),
                    None => (menuicons::named(name), true),
                };
                match g {
                    Some(g) => glyphs::paint(
                        s.hdc,
                        g,
                        cx + (CELL / 2 - 22) / 2,
                        cy,
                        22,
                        if fb { DIM } else { INK },
                        BG,
                    ),
                    None => {
                        let pen = CreatePen(PS_SOLID, 1, COLORREF(0x0050_6070));
                        let ob = SelectObject(s.hdc, HGDIOBJ(pen.0));
                        let _ = Rectangle(s.hdc, cx + 4, cy + 8, cx + CELL / 2 - 4, cy + CELL - 8);
                        SelectObject(s.hdc, ob);
                        let _ = DeleteObject(HGDIOBJ(pen.0));
                    }
                }
                say(
                    &s,
                    cx - 14,
                    cy + 24,
                    CELL / 2 + 28,
                    &format!("{}{}", if fb { "!" } else { "" }, i + 1),
                    if fb { 0x0060_7080 } else { DIM },
                );
            }
        }
        let out = if n == 0 {
            path.to_string()
        } else {
            path.replace(".png", &format!("-{n}.png"))
        };
        save(&s, &out);
        kill(&s);
    }
    println!("功能图形 {} 套 × {} 槽", all.len(), SLOTS.len());
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| "glyphs_menu.png".to_string());
    unsafe {
        if args.iter().any(|a| a == "--sets") {
            sheet_sets(&out);
        } else if args.iter().any(|a| a == "--named") {
            sheet_named(&out);
        } else if args.iter().any(|a| a == "--packs") {
            sheet_packs(&out);
        } else {
            sheet_menu(&out);
        }
    }
}
