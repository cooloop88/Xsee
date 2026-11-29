//! 把 resources/xsee.ico 编进 exe 的资源段，任务栏和桌面才有图标。
//!
//! 只调 Windows SDK 自带的 rc.exe，不引入任何 crate 依赖；找不到 rc.exe 或编译失败
//! 时只报一条 warning 就跳过，不会把构建搞挂。
use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

/// 在 SDK 的 bin 目录里挑版本号最高的那份 rc.exe。
fn sdk_rc() -> Option<PathBuf> {
    let mut best: Option<(u32, PathBuf)> = None;
    for ver in std::fs::read_dir(Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin")).ok()? {
        let dir = ver.ok()?.path();
        let exe = dir.join("x64").join("rc.exe");
        if !exe.is_file() {
            continue;
        }
        let major = dir
            .file_name()?
            .to_string_lossy()
            .split('.')
            .next()?
            .parse()
            .unwrap_or(0);
        if best.as_ref().is_none_or(|(m, _)| major >= *m) {
            best = Some((major, exe));
        }
    }
    best.map(|(_, p)| p)
}

/// 离线编译 GoPro 官方 VC-5 解码器（third_party/gpr_vc5，Apache-2.0 / MIT）。
///
/// GPR 是 Compression=9 的 DNG，压缩块是 VC-5 小波，rawler 和 WIC 都不认。
/// 只编解码需要的 20 个 C 文件；示例程序、DNG SDK、编码器一概不碰。
fn build_vc5() {
    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("third_party/gpr_vc5");
    let mut b = cc::Build::new();
    b.include(root.join("vc5_decoder"))
        .include(root.join("vc5_common"))
        .include(root.join("common_public"))
        .include(root.join("common_private"))
        .define("GPR_TIMING", Some("0"))
        .define("GPR_WRITING", Some("0"))
        .define("GPR_JPEG_AVAILABLE", Some("0"))
        .define("_CRT_SECURE_NO_WARNINGS", None)
        .warnings(false)
        .flag_if_supported("/W0");
    for dir in ["vc5_decoder", "vc5_common", "common_private"] {
        let Ok(entries) = std::fs::read_dir(root.join(dir)) else {
            panic!("VC-5 源码目录缺失：{}", root.join(dir).display());
        };
        for e in entries.flatten() {
            if e.path().extension().is_some_and(|x| x == "c") {
                b.file(e.path());
            }
        }
    }
    b.compile("gpr_vc5");
    println!("cargo:rerun-if-changed=third_party/gpr_vc5");
}

/// 把 ART 1.26.11 算法（自包含 C++）编成静态库，MSVC 工具链，链接进 exe。
fn build_artalgo() {
    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("third_party/artalgo");
    let src = root.join("artalgo.cpp");
    if !src.is_file() {
        return;
    }
    let mut b = cc::Build::new();
    b.cpp(true)
        .include(&root)
        .file(&src)
        .warnings(false)
        .flag_if_supported("/W0")
        .flag_if_supported("/EHsc")
        // ART 算子的 OpenMP 行并行（stage_ops2 里 23 个 pragma 在此之前是死的）
        .flag_if_supported("/openmp");
    b.compile("artalgo");
    println!("cargo:rerun-if-changed={}", root.display());
}

/// 把 LibRaw 0.22.3 解码器编成静态库（路线 A：ART 同款解码）。
/// 源文件严格按官方 Makefile.msvc 的 LIB_OBJECTS 精确清单（79 个），
/// 由 work/artprobe/gen_libraw_sources.py 解析生成 libraw_bridge/sources.txt。
/// 不再遍历目录自己猜——之前这么做把占位文件 postprocessing_ph.cpp 也编进来，
/// 与 aspect_ratio.cpp 符号冲突（LNK2005 fuji_rotate 重复）。
fn build_libraw() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest.join("third_party/LibRaw-0.22.3");
    let src = root.join("src");
    if !src.is_dir() {
        return;
    }
    let list_file = manifest.join("third_party/libraw_bridge/sources.txt");
    let list = match std::fs::read_to_string(&list_file) {
        Ok(s) => s,
        Err(_) => panic!("缺少 {}", list_file.display()),
    };
    let mut files: Vec<PathBuf> = list.lines()
        .filter(|l| !l.trim().is_empty())
        .map(PathBuf::from)
        .collect();
    // C ABI 桥接层 + ART rcd 去马赛克，和 LibRaw 一起编进同一个静态库。
    let bridge_dir = manifest.join("third_party/libraw_bridge");
    for name in ["libraw_bridge.cpp", "rcd_demosaic.cpp", "xtrans_demosaic.cc", "histmatch.cpp", "sharpen.cpp", "ca_correct.cpp", "lens_exif.cpp", "preprocess.cpp", "badpixels.cpp", "stage_ops.cpp", "stage_ops2.cpp"] {
        let p = bridge_dir.join(name);
        if p.is_file() {
            files.push(p);
        }
    }
    println!("cargo:rerun-if-changed={}", list_file.display());
    println!("cargo:rerun-if-changed={}", bridge_dir.display());
    println!("cargo:warning=LibRaw: compiling {} cpp files", files.len());
    let mut b = cc::Build::new();
    b.cpp(true)
        .include(&root)
        .include(&src)
        .include(root.join("libraw"))
        .define("WIN32", None)
        .define("LIBRAW_NODLL", None)
        .define("_CRT_SECURE_NO_WARNINGS", None)
        .warnings(false)
        .flag_if_supported("/W0")
        .flag_if_supported("/EHsc")
        .flag_if_supported("/MP")
        .flag_if_supported("/utf-8")
        .flag_if_supported("/std:c++17")
        // stage_ops / stage_ops2 算子的 OpenMP（NLMeans/fattal/detail_mask 已带
        // pragma，此前没开 flag 全在单线程跑）
        .flag_if_supported("/openmp");
    for f in &files {
        b.file(f);
    }
    b.compile("libraw");
    println!("cargo:rerun-if-changed={}", root.display());
}

fn main() {
    build_vc5();
    build_artalgo();
    build_libraw();
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=resources/xsee.rc");
    println!("cargo:rerun-if-changed=resources/xsee.ico");
    println!("cargo:rerun-if-changed=resources/fmt");

    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    build_skins_data(&manifest);
    let resources = manifest.join("resources");
    if !resources.join("xsee.rc").is_file() || !resources.join("xsee.ico").is_file() {
        return;
    }
    let Some(rc) = sdk_rc() else {
        println!("cargo:warning=没找到 Windows SDK 的 rc.exe，图标未嵌入，程序功能不受影响");
        return;
    };
    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("xsee.res");
    // rc.exe 按当前目录解析 .rc 里的相对路径，所以在这里 cwd 到 resources。
    let built = Command::new(&rc)
        .current_dir(&resources)
        .arg("/nologo")
        .arg("/fo")
        .arg(&out)
        .arg("xsee.rc")
        .status()
        .is_ok_and(|s| s.success());
    if built {
        println!("cargo:rustc-link-arg-bins={}", out.display());
    } else {
        println!("cargo:warning=rc.exe 编译 xsee.rc 失败，图标未嵌入");
    }
}

/// 递归收集一个资源目录下带指定扩展名的文件（相对路径，`/` 分隔）。
fn collect_skins(dir: &Path, rel: &str, ext: &str, items: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if p.is_dir() {
            let rel = if rel.is_empty() { name } else { format!("{rel}/{name}") };
            collect_skins(&p, &rel, ext, items);
        } else if p.extension().and_then(|x| x.to_str()) == Some(ext) {
            items.push(if rel.is_empty() { name } else { format!("{rel}/{name}") });
        }
    }
}

/// 把 resources/skins 下的出厂皮肤与图标档扫成一张编译期资源表（OUT_DIR/skins_data.rs），
/// 表项是「相对 resources/skins 的路径 + include_str! 原文」。exe 从此自带全部皮肤与
/// 图标档，不再依赖 exe 旁的 skins\ 目录；盘上的同名文件仍以盘上为准（用户另存为的
/// 那份算他的）。加/删皮肤只要动这个目录再重编，不用改任何 Rust 代码。
fn build_skins_data(manifest: &Path) {
    println!("cargo:rerun-if-changed=resources/skins");
    let root = manifest.join("resources").join("skins");
    let mut out = String::from(
        "// 本文件由 build.rs 扫描 resources/skins 生成，勿手改；加皮肤/图标档直接放文件。\n",
    );
    for (const_name, sub, ext) in [("SKIN_FILES", "皮肤", "skin"), ("ICON_FILES", "图标", "icons")] {
        let mut items = Vec::new();
        collect_skins(&root.join(sub), "", ext, &mut items);
        items.sort();
        out.push_str(&format!("pub static {const_name}: &[(&str, &str)] = &[\n"));
        for rel in &items {
            out.push_str(&format!(
                "    ({rel:?}, include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/resources/skins/{sub}/{rel}\"))),\n"
            ));
        }
        out.push_str("];\n");
    }
    let dst = PathBuf::from(env::var("OUT_DIR").unwrap()).join("skins_data.rs");
    if std::fs::write(&dst, out).is_err() {
        println!("cargo:warning=skins_data.rs 写不出来，出厂皮肤/图标档退回盘上那套");
    }
}

// 注：内嵌皮肤的菜单分组取 rel 首段（浅色/深色）——theme.rs scan() 那头做。
// 直接摆在 皮肤/ 顶层（rel 不带 /）的按盘上同档口径归「皮肤」组，scan() 里同一条
// 三元逻辑管两种来源，这里不用特判。
