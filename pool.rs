use std::collections::{HashSet, VecDeque};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{Receiver, unbounded};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery,
    STORAGE_PROPERTY_QUERY, StorageDeviceSeekPenaltyProperty,
};

use crate::Thumb;
use crate::job;

/// 读盘闸门。机械盘上几路同时读会互相打断寻道——README 里"并发加到 8 只换来约 2×"
/// 就是这个。令牌数按盘自己报的寻道代价给：要寻道的给 3，不寻道的给到 8（等于不限）。
/// 问不到盘型就不设限，保持原来的行为。`XSEE_IOPERMIT` 可以强行指定，用来做对比测量。
struct Sem {
    free: Mutex<usize>,
    cv: Condvar,
}

struct Permit<'a>(&'a Sem);

impl Sem {
    fn get(&self) -> Permit<'_> {
        let mut g = self.free.lock().unwrap();
        while *g == 0 {
            g = self.cv.wait(g).unwrap();
        }
        *g -= 1;
        Permit(self)
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        *self.0.free.lock().unwrap() += 1;
        self.0.cv.notify_one();
    }
}

/// 每块盘一道闸门：读缩略图档（在缓存盘）和读原图（可能在另一块盘）
/// 是两种不同的介质，不能共用一个令牌数。按盘符分开，各问各的。
static IO: OnceLock<Mutex<HashMap<u8, &'static Sem>>> = OnceLock::new();

fn drive_of(path: &str) -> u8 {
    let p = path.replace('/', "\\");
    let b = p.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        b[0].to_ascii_uppercase()
    } else {
        0
    }
}

/// 路径落在哪块盘就按哪块盘定；问不到盘型就不设限。
fn io_gate(path: &str) -> &'static Sem {
    let drive = drive_of(path);
    let m = IO.get_or_init(|| Mutex::new(HashMap::new()));
    let mut g = m.lock().unwrap();
    g.entry(drive).or_insert_with(|| {
        let n = std::env::var("XSEE_IOPERMIT")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or_else(|| match seek_penalty(path) {
                Some(true) => 3,
                Some(false) => 8,
                None => 8,
            });
        let sem: &'static Sem = Box::leak(Box::new(Sem {
            free: Mutex::new(n.max(1)),
            cv: Condvar::new(),
        }));
        sem
    })
}

/// 给外部量一下判定结果用（测量脚本与自测），逻辑只此一份。
pub fn seek_penalty_pub(path: &str) -> Option<bool> {
    seek_penalty(path)
}

/// 卷上问一次「这盘吃不吃寻道代价」。跨网络盘（UNC）问不了，返回 None 当不限。
fn seek_penalty(path: &str) -> Option<bool> {
    let p = path.replace('/', "\\");
    let b = p.as_bytes();
    if b.len() < 2 || !b[0].is_ascii_alphabetic() || b[1] != b':' {
        return None;
    }
    let dev = format!("\\\\.\\{}:", b[0] as char);
    let h = unsafe {
        CreateFileW(
            &windows_core::HSTRING::from(dev.as_str()),
            FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .ok()?;
    let q = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let mut out = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
    let mut got = 0u32;
    let e = unsafe {
        DeviceIoControl(
            h,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(&q as *const _ as *const core::ffi::c_void),
            std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some(&mut out as *mut _ as *mut core::ffi::c_void),
            std::mem::size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() as u32,
            Some(&mut got),
            None,
        )
    };
    unsafe {
        let _ = CloseHandle(h);
    }
    if e.is_err() {
        return None;
    }
    Some(out.IncursSeekPenalty)
}

pub struct Done {
    pub idx: usize,
    pub ms: f64,
    pub from_preview: bool,
    /// 原图尺寸。(0,0) 表示没要（格子视图不显示尺寸，就不为此多开一次文件）。
    pub dims: (u32, u32),
    /// 位深；0 = 未知，界面显示扩展名。
    pub bpp: u32,
    /// 重建模式下：缓存里原来那张和原图对不上（错位）。正常出图恒为 false。
    pub mismatch: bool,
    /// 这一趟只要原图尺寸（详细资料档那一列），没解像素，`res` 是空的。
    pub dims_only: bool,
    pub res: Result<Thumb, String>,
}

struct Queue {
    pending: Mutex<VecDeque<usize>>,
    cv: Condvar,
    closed: AtomicBool,
}

/// 缩略图工作池。队列是可见优先的双端队列：界面滚动时把新看见的几张插到队头，
/// 已经在解的那张解完由界面丢掉——滚过就弃算。
pub struct Pool {
    q: Arc<Queue>,
    done: Receiver<Done>,
    workers: Vec<JoinHandle<()>>,
}

impl Pool {
    /// `fresh` = 重建档：每张都绕开缓存重解一遍，顺带回报缓存里那张对不对。
    /// `dims_only` = 详细资料档：只读文件头拿原图尺寸，一张缩略图也不解。
    pub fn start(
        paths: Vec<String>,
        bw: u32,
        bh: u32,
        workers: usize,
        want_dims: bool,
        fresh: bool,
        dims_only: bool,
    ) -> Pool {
        let q = Arc::new(Queue {
            pending: Mutex::new(VecDeque::new()),
            cv: Condvar::new(),
            closed: AtomicBool::new(false),
        });
        let (done_tx, done) = unbounded::<Done>();
        let paths = Arc::new(paths);
        let handles = (0..workers)
            .map(|_| {
                let (q, done_tx, paths) = (q.clone(), done_tx.clone(), paths.clone());
                std::thread::spawn(move || {
                    job::init_com();
                    loop {
                        let mut guard = q.pending.lock().unwrap();
                        while guard.is_empty() && !q.closed.load(Ordering::Acquire) {
                            guard = q.cv.wait(guard).unwrap();
                        }
                        let Some(idx) = guard.pop_front() else {
                            break;
                        };
                        drop(guard);
                        // 取到这一张之后、还没开始读之前又换了目录：这一张已经是
                        // 上一个目录的了，别再开一趟。`shutdown` 只清队列，已经取走
                        // 的出图线程本来会照旧解完——切目录那一刻正好卡在读盘闸/大图
                        // 令牌上的那几张，会跟新目录的活儿叠着抢内存和磁头。
                        if q.closed.load(Ordering::Acquire) {
                            break;
                        }
                        // 读盘令牌整趟都拿着：这一趟从头读到尾，中间放手就等于让别人插进来抢磁头。
                        // 详细资料档那一趟只开文件头几十字节，不占令牌。
                        // 令牌按「这一趟实际读哪块盘」算：命中缩略图档读的是缓存盘，
                        // 没档才回去读原图所在的盘——两块盘介质不同，不该共用一个限流。
                        let _io = if dims_only {
                            None
                        } else {
                            let io_path = if !fresh && crate::cache::has_thumb(&paths[idx], bw, bh) {
                                crate::cache::dir().to_string_lossy().into_owned()
                            } else {
                                paths[idx].clone()
                            };
                            Some(io_gate(&io_path).get())
                        };
                        let t = std::time::Instant::now();
                        let (made, mismatch) = if dims_only {
                            (Err(windows_core::Error::empty()), false)
                        } else if fresh {
                            match job::remake(&paths[idx], bw, bh) {
                                Ok((th, ok)) => (Ok(th), !ok),
                                Err(e) => (Err(e), false),
                            }
                        } else {
                            (job::make(&paths[idx], bw, bh), false)
                        };
                        let from_preview = made.as_ref().map(|x| x.from_preview).unwrap_or(false);
                        // 详情视图那一列要原图尺寸。开一次文件头不读像素，
                        // 但每张都多这一笔不值当，所以只在真的要显示尺寸时才要。
                        let meta = if want_dims {
                            job::open_meta(&paths[idx]).unwrap_or((0, 0, 0))
                        } else {
                            (0, 0, 0)
                        };
                        let _ = done_tx.send(Done {
                            idx,
                            ms: t.elapsed().as_secs_f64() * 1000.0,
                            from_preview,
                            dims: (meta.0, meta.1),
                            bpp: meta.2,
                            mismatch,
                            dims_only,
                            res: made.map_err(|e| e.to_string()),
                        });
                    }
                })
            })
            .collect();
        drop(done_tx);
        Pool {
            q,
            done,
            workers: handles,
        }
    }

    pub fn submit(&self, idxs: &[usize]) {
        {
            let mut q = self.q.pending.lock().unwrap();
            q.extend(idxs.iter().copied());
        }
        self.q.cv.notify_all();
    }

    /// 测试用：还没被工作线程取走的任务数。
    pub fn depth(&self) -> usize {
        self.q.pending.lock().map(|q| q.len()).unwrap_or(0)
    }

    /// 把 visible 提到队头，其余顺序不变。
    pub fn prioritize(&self, visible: &[usize]) {
        let mut q = self.q.pending.lock().unwrap();
        let front: HashSet<usize> = visible.iter().copied().collect();
        let want: Vec<usize> = q.iter().filter(|i| front.contains(i)).copied().collect();
        if want.is_empty() {
            return;
        }
        q.retain(|i| !front.contains(i));
        for i in want.into_iter().rev() {
            q.push_front(i);
        }
        drop(q);
        self.q.cv.notify_all();
    }

    pub fn pending(&self) -> usize {
        self.q.pending.lock().unwrap().len()
    }

    /// 把还在排队、但已经不在窗口里的那些撤掉：快速掠过一千张目录时队里能堆几千张，
    /// 那些解完也没人看。只动没被工作线程取走的——正在解的那几张照旧回报。
    /// 返回被撤的下标，由界面把它们从「已排队」里摘掉，滚回去还能重新排。
    pub fn revoke(&self, keep: impl Fn(usize) -> bool) -> Vec<usize> {
        let mut q = self.q.pending.lock().unwrap();
        let mut dropped = Vec::new();
        q.retain(|i| {
            let k = keep(*i);
            if !k {
                dropped.push(*i);
            }
            k
        });
        dropped
    }

    pub fn recv(&self, timeout: Duration) -> Option<Done> {
        self.done.recv_timeout(timeout).ok()
    }

    pub fn shutdown(&self) {
        // 换目录之后，旧池队里那些没人要的任务必须当场作废：只置 closed 的话，
        // worker 会照旧把整条队列排空（滚动时按两屏预排的几百张），一路占着读盘
        // 令牌和 CPU，新目录的缩略图只能排队干等。已取走的那几张没法打断，照旧回报。
        {
            let mut q = self.q.pending.lock().unwrap();
            q.clear();
        }
        self.q.closed.store(true, Ordering::Release);
        self.q.cv.notify_all();
    }

    pub fn join(self) {
        for h in self.workers {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// 闸门的并发上限是真上限：12 条线程抢一个 3 的闸，同时在里的最多只能有 3 个。
    #[test]
    fn 信号量不会放过超过上限的并发() {
        let sem = Sem {
            free: Mutex::new(3),
            cv: Condvar::new(),
        };
        let now = AtomicUsize::new(0);
        let hi = AtomicUsize::new(0);
        std::thread::scope(|sp| {
            for _ in 0..12 {
                let (s, now, hi) = (&sem, &now, &hi);
                sp.spawn(move || {
                    let _p = s.get();
                    let c = now.fetch_add(1, Ordering::SeqCst) + 1;
                    hi.fetch_max(c, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    now.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        assert_eq!(
            hi.load(Ordering::SeqCst),
            3,
            "同时在里的数量应当正好贴着上限"
        );
    }

    /// 撤回只摘还在队里的那些，并回报摘掉了谁——界面拿这个名单把它们从"已排队"里
    /// 销账，滚回去还能重新排。开 0 条工作线程，队列就不会被消费，测的是纯语义。
    #[test]
    fn 撤回只摘还在队里的() {
        let paths: Vec<String> = (0..6).map(|i| format!("样本{i}")).collect();
        let p = Pool::start(paths, crate::THUMB_TIER.0, crate::THUMB_TIER.1, 0, false, false, false);
        p.submit(&(0..6).collect::<Vec<_>>());
        assert_eq!(p.pending(), 6);
        let back = p.revoke(|i| i < 4);
        assert_eq!(back, vec![4, 5]);
        assert_eq!(p.pending(), 4);
        p.shutdown();
    }
}
