// 与 work/oss_raw/probe/probe.exe、probe_neutral.exe 对拍用的探针：
// 同命令、同语义，逐点比 JzAzBz 链与 Neutral 全链。临时工具，接线验证完即删。

use std::io::{self, BufRead, Write};
use xsee_host::art;

const WS: [[f32; 3]; 3] = [
    [0.6734241, 0.1656411, 0.1251286],
    [0.2790177, 0.6753402, 0.0456377],
    [-0.0019300, 0.0299784, 0.7973330],
];
const IWS: [[f32; 3]; 3] = [
    [1.6473376, -0.3935675, -0.2359961],
    [-0.6826036, 1.6475887, 0.0128190],
    [0.0296524, -0.0628993, 1.2531279],
];

fn main() {
    let stdin = io::stdin();
    let mut out = io::stdout().lock();
    let mut neutral: Option<art::Neutral> = None;
    for line in stdin.lock().lines() {
        let line = line.unwrap();
        let mut it = line.split_whitespace();
        let cmd = match it.next() {
            Some(c) => c,
            None => continue,
        };
        let arg = it.next().unwrap_or("");
        let a: Vec<f32> = line.split_whitespace().skip(1).filter_map(|s| s.parse().ok()).collect();
        match cmd {
            "R" => {
                let (j, c, h) = art::rgb2jzczhz(a[0], a[1], a[2], &WS);
                writeln!(out, "{j} {c} {h}").unwrap();
            }
            "I" => {
                let (r, g, b) = art::jzczhz2rgb(a[0], a[1], a[2], &IWS);
                writeln!(out, "{r} {g} {b}").unwrap();
            }
            "CURVE" => {
                let pts: Vec<f64> = arg.split(';').filter_map(|t| t.trim().parse().ok()).collect();
                neutral = art::Neutral::new(&art::adjust(&pts));
            }
            "N" => {
                let n = neutral.as_ref().expect("no curve");
                let (r, g, b) = n.apply_px(a[0], a[1], a[2]);
                writeln!(out, "{r} {g} {b}").unwrap();
            }
            "H" => {
                let (_, _, rhue) = art::rgb2jzczhz(1.0, 0.0, 0.0, &WS);
                let (_, _, bhue) = art::rgb2jzczhz(0.0, 0.0, 1.0, &WS);
                let (_, _, yhue) = art::rgb2jzczhz(1.0, 1.0, 0.0, &WS);
                let (_, _, ohue) = art::rgb2jzczhz(1.0, 0.5, 0.0, &WS);
                let yrange = (ohue - yhue).abs() * 0.8;
                let rrange = (ohue - rhue).abs();
                writeln!(out, "{rhue} {bhue} {yhue} {rrange} {rrange}").unwrap();
            }
            _ => {}
        }
    }
}
