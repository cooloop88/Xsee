//! 目录探测探针：验证皮肤目录「两处依次探测 + 会话内缓存 + 挪窝重探」的三步行为。
//!
//!   cargo run --release --bin dirt_probe
//!
//! 建议把编译出来的 dirt_probe.exe 拷到一个空目录里再跑：它会在自己的 exe 旁
//! 造一个假 skins\（一颗空 .skin），跑完删掉。在 target/release 里直接跑的话，
//! 那一两秒内旁边的 xsee_glass.exe 也会看见这个假皮肤目录。
//!
//! 步骤与期望：
//!   1. exe 旁有 skins\     -> 探到 exe 旁（首次探测）
//!   2. 再取一次            -> 同一个答案（会话内缓存，不再找）
//!   3. 删掉 skins\ 再取    -> 缓存位置没了（挪窝），重探回落系统目录
use xsee_host::theme;

fn main() {
    match theme::ui_get("skins_dir") {
        Some(s) => println!("设置窗里指定过皮肤目录：{s}（探测缓存不参与，以下三步不成立）"),
        None => println!("没指定过皮肤目录，走探测缓存"),
    }
    let exe = std::env::current_exe().expect("exe");
    let dir = exe.parent().expect("dir").to_path_buf();
    let fake = dir.join("skins");
    std::fs::create_dir_all(&fake).expect("create skins");
    std::fs::write(fake.join("probe.skin"), "").expect("write skin");

    let p1 = theme::skin_dir();
    println!("1. exe旁有皮肤      -> {}", p1.display());
    let p1b = theme::skin_dir();
    println!("2. 再取一次(走缓存) -> {}", p1b.display());

    std::fs::remove_dir_all(&fake).expect("remove skins");
    let p2 = theme::skin_dir();
    println!("3. 皮肤挪走后重探   -> {}", p2.display());

    println!(
        "结论：缓存命中={}, 挪窝重探生效={}",
        p1 == p1b,
        p2 != p1
    );
}
