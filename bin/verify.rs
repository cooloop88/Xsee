#![windows_subsystem = "console"]

// 这轮新加功能的离线判据。用法：
//   verify icc <图片>       解一张 512 的图，打像素校验和与三通道均值（外面拿 XSEE_ICC 开/关跑两遍对）
//   verify rot <图片>       复制一份，只改方向标记转四次，报每次的标记值与文件里变动的字节区间
//   verify io <路径>        报这块盘的寻道惩罚判定与据此定的并发上限
use std::io::Read;

fn fnv(b: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &x in b {
        h ^= x as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn icc(path: &str) {
    xsee_host::job::init_com();
    let v = match xsee_host::job::decode_view(path, 512, 512) {
        Ok(v) => v,
        Err(e) => {
            println!("解不开：{e}");
            return;
        }
    };
    // 像素是 BGRA
    let (mut b, mut g, mut r) = (0u64, 0u64, 0u64);
    let n = (v.w.max(1) * v.h.max(1)) as u64;
    for p in v.px.chunks_exact(4) {
        b += p[0] as u64;
        g += p[1] as u64;
        r += p[2] as u64;
    }
    println!(
        "{}x{} 校验和 {:016X} 均值 B{:.2} G{:.2} R{:.2}",
        v.w,
        v.h,
        fnv(&v.px),
        b as f64 / n as f64,
        g as f64 / n as f64,
        r as f64 / n as f64
    );
}

fn rot(path: &str) {
    let tmp = std::env::temp_dir().join(format!("xsee-rot-{}.jpg", std::process::id()));
    std::fs::copy(path, &tmp).expect("复制样本");
    let before = std::fs::read(&tmp).expect("读原件");
    let mut prev = before.clone();
    println!("起始标记 {}", xsee_host::preview::orientation(&tmp.to_string_lossy()));
    for k in 1..=4 {
        if let Err(e) = xsee_host::edit::rotate_tag(&tmp.to_string_lossy(), 1) {
            println!("第 {k} 次转失败：{e}");
            return;
        }
        let now = std::fs::read(&tmp).expect("读回转后");
        let diff: Vec<usize> = now
            .iter()
            .zip(prev.iter())
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(i, _)| i)
            .collect();
        println!(
            "第 {k} 次右转 → 标记 {}  字节数 {}→{}  变了 {} 处 {:?}",
            xsee_host::preview::orientation(&tmp.to_string_lossy()),
            prev.len(),
            now.len(),
            diff.len(),
            &diff[..diff.len().min(4)]
        );
        prev = now;
    }
    let after = std::fs::read(&tmp).expect("读末态");
    println!(
        "转满四次回到起始：{}（文件字节完全一致：{}）",
        xsee_host::preview::orientation(&tmp.to_string_lossy()),
        after == before
    );
    let _ = std::fs::remove_file(&tmp);
}

fn io(path: &str) {
    let mut f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => {
            println!("打不开 {path}：{e}");
            return;
        }
    };
    let mut buf = [0u8; 1];
    let _ = f.read(&mut buf);
    println!(
        "{path} → 判定：{}",
        match xsee_host::pool::seek_penalty_pub(path) {
            Some(true) => "机械盘（吃寻道），同时读限 3 路",
            Some(false) => "固态/闪存（不吃寻道），同时读限 8 路",
            None => "问不到盘型（网络盘或非盘路径），不设限",
        }
    );
}

/// 让程序自己交代：屏那一头是什么档、这张图带没带档、这一张走不走色彩管理。
fn iccinfo(path: &str) {
    xsee_host::job::init_com();
    unsafe {
        use windows::Win32::Graphics::Imaging::*;
        use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).unwrap();
        println!("屏的 profile：{}", xsee_host::dec::display_profile());
        let (has, on) = xsee_host::dec::icc_diag(&factory, path);
        println!(
            "这张带内嵌 ICC：{}  实际走色彩管理：{}",
            if has { "是" } else { "否" },
            if on { "是" } else { "否（屏是 sRGB 或图没带档，跳过恒等变换）" }
        );
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 {
        eprintln!("用法：verify <icc|iccinfo|rot|io> <路径>");
        return;
    }
    match a[1].as_str() {
        "icc" => icc(&a[2]),
        "iccinfo" => iccinfo(&a[2]),
        "rot" => rot(&a[2]),
        "io" => io(&a[2]),
        other => eprintln!("不认识 {other}"),
    }
}
