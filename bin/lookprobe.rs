/// 探针：把某套皮肤当前真正生效的字体、两档字号打出来，排查"改了没生效"用。
/// usage: lookprobe [皮肤名]      皮肤目录取 exe 旁边的 skins\，缓存目录用 XSEE_CACHE_DIR
use xsee_host::theme;

fn main() {
    let skin = std::env::args().nth(1).unwrap_or_else(theme::default_name);
    println!("皮肤 {skin}");
    println!("  文件 {:?}", theme::skin_path(&skin));
    let l = theme::Look::load(&skin);
    println!("  face {:?}", l.face);
    println!(
        "  标准字 {}（加粗={}） 标题字 {}（加粗={}）",
        l.px_std(0),
        l.std_bold,
        l.px_title(0),
        l.title_bold
    );
    for (n, (k, cn)) in theme::INK4_KEYS.iter().enumerate() {
        println!("  {k:<12} {cn} {:?}", l.ink4[n].map(|c| format!("{c:06x}")));
    }
    println!("  颜色草稿 {} 条", l.colors.len());
}
