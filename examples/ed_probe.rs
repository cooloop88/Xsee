fn main() {
    let path = std::env::args().nth(1).unwrap_or_default();
    unsafe { xsee_host::editor::run_standalone(&path, "深·浮级·浮影R20", "normal", 0, None); }
}
