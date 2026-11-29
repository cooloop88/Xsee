//! 统一的「读盘打开」入口：共享模式带上 FILE_SHARE_DELETE。
//!
//! std 的 `File::open` 共享模式只有 read+write：后台解码（缩略图预热、预览、RAW
//! 显影）正读着的那个文件，在回收站里挪不动——SHFileOperation 顶回 120（
//! DE_ACCESSDENIEDSRC），用户只看到「删除失败，文件可能正被其他程序打开」。
//! 解码窗口只有几十毫秒，但撞上的那一刻就是删不掉。源文件（图、RAW、头）的
//! 读盘一律走 [`open_read`]，解码期间也允许删；删掉的文件读句柄还能读完
//! 自己那一眼，互不干扰。写盘（缓存、日志、另存为）不走这里。

use std::fs::File;
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

/// 读源文件的统一入口：共享模式 r + w + delete。
pub fn open_read<P: AsRef<Path>>(path: P) -> io::Result<File> {
    std::fs::OpenOptions::new()
        .read(true)
        // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
        .share_mode(0x1 | 0x2 | 0x4)
        .open(path)
}
