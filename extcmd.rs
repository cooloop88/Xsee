//! 把外部命令挂到选中集上：选中一堆图，跑自己的 ImageMagick / Substance / 渲染器命令行。
//!
//! 名单是一份自含文本：`%LOCALAPPDATA%\xsee\commands.txt`，一行一条，三段用 `|` 隔开：
//!
//! ```text
//! # 名字 | 程序 | 参数模板
//! 缩到 2048 | C:\ImageMagick\magick.exe | convert %f -resize 2048x2048^> "out/%n.png"
//! 生成法线 | Substance.Stager.exe | -file %f -output %d
//! ```
//!
//! 占位符只有这几个，全部是参数级替换，文件名永远不会变成命令片段：
//! `%f` 每个选中文件一个参数、`%F` 全部合成一个参数（分号隔开）、`%d` 当前目录、
//! `%n` 第一个文件的主名（不含扩展名）、`%N` 第一个文件的文件名、`%%` 一个百分号。

use std::path::Path;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{
    CREATE_UNICODE_ENVIRONMENT, CreateProcessW, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION,
    STARTUPINFOW,
};
use windows::core::{PCWSTR, PWSTR};

pub struct Cmd {
    pub name: String,
    pub exe: String,
    pub args: String,
}

/// 名单所在的那个文件。
pub fn file() -> std::path::PathBuf {
    crate::cache::dir().join("commands.txt")
}

/// 读名单。文件不存在就是空表——第一次用的人本来就没有这条。
pub fn load() -> Vec<Cmd> {
    let Ok(text) = std::fs::read_to_string(file()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // 只切前三段：参数里再出现 | 是命令自己的事，别切坏了
        let mut it = line.splitn(3, '|');
        let (Some(name), Some(exe)) = (it.next(), it.next()) else {
            continue;
        };
        let name = name.trim().to_string();
        let exe = exe.trim().to_string();
        let args = it.next().unwrap_or("").trim().to_string();
        if name.is_empty() || exe.is_empty() {
            eprintln!("第 {} 行少了名字或程序，跳过", i + 1);
            continue;
        }
        out.push(Cmd { name, exe, args });
    }
    out
}

/// Windows 的 argv 规则：一串反斜杠紧挨引号时要翻倍，引号本身用反斜杠带出来。
/// 不这么做，以 `\` 结尾的路径会把收尾的引号吞掉，后面整条参数全串位。
fn q(s: &str) -> String {
    let mut out = String::from('"');
    let mut bs = 0usize;
    for ch in s.chars() {
        if ch == '\\' {
            bs += 1;
            continue;
        }
        if ch == '"' {
            out.push_str(&"\\".repeat(bs * 2 + 1));
            out.push('"');
        } else {
            out.push_str(&"\\".repeat(bs));
            out.push(ch);
        }
        bs = 0;
    }
    out.push_str(&"\\".repeat(bs * 2));
    out.push('"');
    out
}

fn stem(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default()
}

fn leaf(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// 展开参数模板。占位符之外的原样留着，所以 `-resize 50%%` 这种写法出来的就是 `50%`。
pub fn expand(tpl: &str, files: &[String], cwd: &str) -> Result<String, String> {
    let mut out = String::new();
    let mut it = tpl.chars().peekable();
    while let Some(ch) = it.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        match it.next() {
            None => out.push('%'),
            Some('%') => out.push('%'),
            Some('f') => {
                let v: Vec<String> = files.iter().map(|p| q(p)).collect();
                out.push_str(&v.join(" "));
            }
            Some('F') => out.push_str(&q(&files.join(";"))),
            Some('d') => out.push_str(&q(cwd)),
            Some('n') => out.push_str(&q(&files.first().map(|p| stem(p)).unwrap_or_default())),
            Some('N') => out.push_str(&q(&files.first().map(|p| leaf(p)).unwrap_or_default())),
            Some(o) => return Err(format!("不认的占位符 %{o}")),
        }
    }
    Ok(out)
}

/// 起进程：不抢控制台（用户命令可能带界面），也不等它跑完——渲染挂两小时
/// 不该把浏览窗钉住。工作目录给当前浏览的目录，模板里的相对路径才落得准。
pub fn run(cmd: &Cmd, files: &[String], cwd: &str) -> Result<(), String> {
    let args = expand(&cmd.args, files, cwd)?;
    let mut line = q(&cmd.exe);
    if !args.trim().is_empty() {
        line.push(' ');
        line.push_str(args.trim());
    }
    let mut wide: Vec<u16> = line.encode_utf16().chain([0]).collect();
    let exe: Vec<u16> = cmd.exe.encode_utf16().chain([0]).collect();
    let dir: Vec<u16> = cwd.encode_utf16().chain([0]).collect();
    let mut si = STARTUPINFOW::default();
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut pi = PROCESS_INFORMATION::default();
    let e = unsafe {
        CreateProcessW(
            PCWSTR(exe.as_ptr()),
            Some(PWSTR(wide.as_mut_ptr())),
            None,
            None,
            false,
            PROCESS_CREATION_FLAGS(CREATE_UNICODE_ENVIRONMENT.0),
            None,
            PCWSTR(dir.as_ptr()),
            &si,
            &mut pi,
        )
    };
    if let Err(e) = e {
        return Err(format!("起不来 {}：{e}", cmd.exe));
    }
    unsafe {
        let _ = CloseHandle(pi.hProcess);
        let _ = CloseHandle(pi.hThread);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 占位符各就各位() {
        let f = vec!["C:\\a b\\x y.jpg".to_string(), "C:\\d\\z.png".to_string()];
        // %n / %N 都指着选中的第一张：批量改名那类用法要的是同一个落点
        let s = expand("i %f -o %n.%N %%z", &f, "C:\\out").unwrap();
        assert_eq!(
            s,
            "i \"C:\\a b\\x y.jpg\" \"C:\\d\\z.png\" -o \"x y\".\"x y.jpg\" %z"
        );
        assert_eq!(
            expand("%d\\log", &f, "C:\\out").unwrap(),
            "\"C:\\out\"\\log"
        );
        // 空格不能把一条路径劈成两个参数
        assert_eq!(
            expand("%F", &f, "C:\\out").unwrap(),
            "\"C:\\a b\\x y.jpg;C:\\d\\z.png\""
        );
    }

    #[test]
    fn 反斜杠结尾不吞引号() {
        // 尾部反斜杠：必须把五对反斜杠换成十条 + 转义引号，否则收尾引号被吃掉
        assert_eq!(q("C:\\dir\\"), "\"C:\\dir\\\\\"");
        assert_eq!(q("含\"引号"), "\"含\\\"引号\"");
    }

    #[test]
    fn 不认的占位符要报错而不是原样送出去() {
        assert!(expand("%z", &[], "C:").is_err());
    }
}
