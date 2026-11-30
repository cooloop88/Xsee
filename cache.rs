use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, TryLockError};
use std::time::{Duration, Instant, UNIX_EPOCH};

use image::ExtendedColorType;
use image::codecs::jpeg::JpegEncoder;

use crate::Rgba;
use crate::scan;

/// 自己的缩略图缓存：定长索引 + 只追加的数据段。
/// 索引每条 80 字节，数据段存 JPEG，读命中只要解一张几十 KB 的小 JPEG。
/// 缩略图和相似指纹写进同一条记录：每张图每个档只有一份账，指纹跟着它自己
/// 那一档的缩略图生成、失效、搬走，不再另开一个库。
/// 记录格式的第 4 版：从 32 字节长到 80 字节（多了 40 字节指纹）。旧索引在启动时
/// 原地迁过来，数据段不动，缩略图一张都不用重做。
const REC: usize = 80;
/// 上一版的索引：32 字节一条、没有指纹。只在迁移时读一次，迁完删掉。
const OLD_REC: usize = 32;
/// 单张缩略图 JPEG 的上限。坏索引里的长度字段不能直接拿去申请缓冲区。
const MAX_REC_LEN: u32 = 16 * 1024 * 1024;
/// 索引的最大读取体积；超过就按坏文件处理，别让坏数据拖住启动。
const MAX_LIST_BYTES: u64 = 64 * 1024 * 1024;

const IDX_FILE: &str = "thumbs.idx";
/// 上一版的索引：32 字节一条、没有指纹。只在迁移时读一次，迁完删掉。
/// 这个名字不进下面的改名表——它是旧格式，得让 `migrate_index` 按 32 字节读。
const OLD_IDX_FILE: &str = "cache2.idx";
const DAT_FILE: &str = "thumbs.dat";
/// 屏幕档单独一套账。它和缩略图同一种记录、同一个数据段写法，但一张档几百 KB、
/// 一张缩略图几十 KB，混在一起的话缩略图那份索引会被几万条大图撑大，
/// 启动读表、查"这张扫过没有"、全部重建都要连档一起扫——那些动作跟档没关系。
const TIER_IDX_FILE: &str = "bigview.idx";
const TIER_DAT_FILE: &str = "bigview.dat";
/// 盒子的长边超过这个数就不是缩略图，是档：档盒子长边恒为 `screen::LONG`（2560），
/// 而格位、相似页预览再大也只到几百。拿它认出旧版混存留下的档条目，
/// 把它们从缩略图索引里清出去。
const TIER_MIN_SIDE: u16 = 2048;
/// 看过的图的名字：一行一个完整路径，只追加。索引里只存路径哈希，反推不出是谁，
/// 有了这份名单才谈得上"把整座缩略图重做一遍"——全部重建的名单从这儿来。
const NAME_FILE: &str = "thumbs.paths";
/// 给工具程序用的同一个名字，别在别处再抄一遍字面量。
pub const PATHS_FILE: &str = NAME_FILE;

static DISABLED: AtomicBool = AtomicBool::new(false);
static HITS: AtomicU64 = AtomicU64::new(0);

pub fn set_enabled(on: bool) {
    DISABLED.store(!on, Ordering::Relaxed);
}

/// 缓存目录只放 C 盘的用户缓存里：%LOCALAPPDATA%\xsee\thumbs。
/// 分发包是"一个 exe + 一个 skins"，旁边不该凭空长出一个几百 MB 的 thumbs；
/// 所以这里压根不留 exe 旁这条路，AppData 写不进就换 LocalLow / 公用目录。
/// 环境变量 XSEE_CACHE_DIR 直接指定（调试用）。
fn cache_dir() -> &'static Path {
    static CHOSEN: OnceLock<PathBuf> = OnceLock::new();
    CHOSEN.get_or_init(|| {
        let mut cand: Vec<PathBuf> = Vec::new();
        if let Some(p) = std::env::var_os("XSEE_CACHE_DIR") {
            cand.push(PathBuf::from(p));
        } else {
            if let Some(l) = std::env::var_os("LOCALAPPDATA") {
                cand.push(PathBuf::from(&l).join("xsee").join("thumbs"));
                cand.push(PathBuf::from(l).join("Temp").join("xsee-thumbs"));
            }
            if let Some(u) = std::env::var_os("USERPROFILE") {
                cand.push(
                    PathBuf::from(u)
                        .join("AppData")
                        .join("LocalLow")
                        .join("xsee")
                        .join("thumbs"),
                );
            }
            if let Some(p) = std::env::var_os("PUBLIC") {
                cand.push(PathBuf::from(p).join("xsee").join("thumbs"));
            }
        }
        for c in &cand {
            // 只试 mkdir 不够：这台机器上有些目录能建但里面建不出文件，所以要真建一个。
            let probe = c.join(".probe");
            if std::fs::create_dir_all(c).is_ok() && std::fs::File::create(&probe).is_ok() {
                let _ = std::fs::remove_file(&probe);
                migrate_names(c);
                return c.clone();
            }
        }
        // 全都不让写就退系统临时目录，宁可缓存失效，也不在分发包旁边留下东西。
        std::env::temp_dir().join("xsee-thumbs")
    })
}

pub fn dir() -> PathBuf {
    cache_dir().to_path_buf()
}

/// 索引是定长 80 字节一条。给导入确认框读包里那本账的条数：只看文件长度，
/// 不打开、不锁、不改文件，也不会把包里的账当成当前库。
pub fn idx_entries(path: &Path) -> Option<usize> {
    Some((std::fs::metadata(path).ok()?.len() / REC as u64) as usize)
}

/// 老名字（cache4.idx / cache2.dat / cache2.name / tier.*）看不出哪本是谁的账，
/// 换成 thumbs.* 和 bigview.*：只挪文件名，字节一个不动，缩略图一张都不用重做。
const NAME_UP: &[(&str, &str)] = &[
    ("cache4.idx", "thumbs.idx"),
    ("cache2.dat", "thumbs.dat"),
    ("cache2.name", "thumbs.paths"),
    ("tier.idx", "bigview.idx"),
    ("tier.dat", "bigview.dat"),
];

/// 整理数据段半途留下的 `.pack` / `.pack.new` / `.pack.old` 跟着数据段一起挪，
/// 不然下次启动的恢复那步找不到标记，会把半截数据段当成完整的。
/// 新名字上已经躺着文件就不动（上一次只挪了一半的情况）。
fn migrate_names(dir: &Path) {
    let Ok(all) = std::fs::read_dir(dir) else {
        return;
    };
    for e in all.flatten() {
        let Some(name) = e.file_name().to_str().map(str::to_string) else {
            continue;
        };
        for &(old, new) in NAME_UP {
            if !name.starts_with(old) {
                continue;
            }
            let rest = &name[old.len()..];
            if !rest.is_empty() && !rest.starts_with('.') {
                continue;
            }
            let target = format!("{new}{rest}");
            if dir.join(&target).exists() {
                continue;
            }
            let _ = std::fs::rename(e.path(), dir.join(&target));
        }
    }
}

/// 相似指纹：dHash 256 位 + DCT 63 位，和缩略图记录存在一起。
/// 位布局是存储格式的一部分，sim 只负责怎么算、怎么比。
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Fp {
    pub d: [u64; 4],
    pub c: u64,
}

impl Fp {
    fn to_bytes(self) -> [u8; 40] {
        let mut b = [0u8; 40];
        for (i, w) in self.d.iter().enumerate() {
            b[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
        }
        b[32..40].copy_from_slice(&self.c.to_le_bytes());
        b
    }

    fn from_bytes(b: &[u8]) -> Fp {
        let mut d = [0u64; 4];
        for (i, w) in d.iter_mut().enumerate() {
            *w = u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap());
        }
        Fp {
            d,
            c: u64::from_le_bytes(b[32..40].try_into().unwrap()),
        }
    }
}

#[derive(Clone, Copy)]
struct Slot {
    mtime: u32,
    size: u64,
    off: u32,
    len: u32,
    /// None = 这条只有缩略图，指纹还没补/这一档太小不记指纹。
    fp: Option<Fp>,
}

pub type Key = (u64, u16, u16);

struct Idx {
    map: HashMap<Key, Slot>,
    file: Option<File>,
}

struct Dat {
    /// 追加句柄。append 模式由系统保证每次都落在真实文件尾，多个实例同时出图
    /// 也不会互相盖住对方的字节。
    file: Option<File>,
    /// 可定位的读写句柄，只用来往空洞里写（append 句柄的写永远落尾，填不了洞）。
    rw: Option<File>,
    pos: u64,
    /// 数据段里没人引用的空洞 (起点, 长度)，按起点升序。
    /// 这张表不存盘：启动时从索引里所有还在用的区间反推出来，所以永远不会和账本对不上。
    free: Vec<(u64, u64)>,
    free_bytes: u64,
}

/// 填洞时小于这个零头就不留了：留着也塞不进下一张，还多一条记录要管。
const MIN_RUN: u64 = 4096;

fn enabled() -> bool {
    !DISABLED.load(Ordering::Relaxed)
}

/// 两套缓存：缩略图（连带相似指纹）和屏幕档。各有各的索引和数据段。
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Store {
    Thumb,
    Tier,
}

impl Store {
    fn i(self) -> usize {
        self as usize
    }
    fn idx_file(self) -> &'static str {
        match self {
            Store::Thumb => IDX_FILE,
            Store::Tier => TIER_IDX_FILE,
        }
    }
    fn dat_file(self) -> &'static str {
        match self {
            Store::Thumb => DAT_FILE,
            Store::Tier => TIER_DAT_FILE,
        }
    }
}

static IDXS: [OnceLock<Mutex<Idx>>; 2] = [OnceLock::new(), OnceLock::new()];
static DATS: [OnceLock<Mutex<Dat>>; 2] = [OnceLock::new(), OnceLock::new()];

fn idx(s: Store) -> &'static Mutex<Idx> {
    IDXS[s.i()].get_or_init(|| Mutex::new(Idx::open(s)))
}

/// 等一把锁，最多 `ms` 毫秒。缩略图库整理那两把锁一旦被谁攥住不放，宁可当场认输，
/// 也不能让维护页永远停在「清点记录…」——那种状态除了重启软件没别的出路。
/// 认输的后果都是往安全那边倒：拿不到锁就当没整理成，库里一张都没动。
fn lock_wait<T>(m: &'static Mutex<T>, ms: u64) -> Option<MutexGuard<'static, T>> {
    let t0 = Instant::now();
    loop {
        match m.try_lock() {
            Ok(g) => return Some(g),
            Err(TryLockError::Poisoned(_)) => return None,
            Err(TryLockError::WouldBlock) => {
                if t0.elapsed() >= Duration::from_millis(ms) {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }
}

fn dat(s: Store) -> &'static Mutex<Dat> {
    DATS[s.i()].get_or_init(|| Mutex::new(Dat::open(s)))
}

fn fnv(path: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in path.as_bytes() {
        h ^= b.to_ascii_lowercase() as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

/// 屏幕档是编码好的成品 JPEG，影调已经烘死在像素里。出图口径一变（比如 RAW
/// 补了自动色阶），旧档就是另一种样子：同一张图「适应窗口」贴盘上的旧档、
/// 「实际大小」重新显影，屏幕上两张不一样。所以档的键要带一个口径版本。
/// 缩略图不带：它按原图尺寸/时间戳验命中，换代时自有重建路径。
/// **改出图管线（显影/色调映射）时把这个数加一。**
const TIER_GEN: u64 = 3;

/// 索引键里的路径哈希。屏幕档多混一版口径版本，换代时旧档自然不再命中。
fn key_hash(s: Store, path: &str) -> u64 {
    match s {
        Store::Tier => fnv(path) ^ TIER_GEN.wrapping_mul(0x9e37_79b9_7f4a_7c15),
        Store::Thumb => fnv(path),
    }
}

/// 指纹表按哈希和索引对齐：同一张图大小写不同的路径必须落到同一条。
pub fn hash_of(path: &str) -> u64 {
    fnv(path)
}

#[derive(Clone, Copy, PartialEq)]
struct Stamp {
    mtime: u32,
    size: u64,
}

/// 原图动了就作废，所以命中必须验这两项。
fn stamp(path: &str) -> Option<Stamp> {
    if let Some(st) = KNOWN.with(|k| {
        k.borrow()
            .as_ref()
            .filter(|(p, _)| p == path)
            .map(|(_, st)| *st)
    }) {
        return Some(st);
    }
    let m = std::fs::metadata(path).ok()?;
    let secs = m
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs();
    Some(Stamp {
        mtime: secs.min(u32::MAX as u64) as u32,
        size: m.len(),
    })
}

thread_local! {
    /// 扫描线从目录枚举里顺手带回当前这一张的大小和修改时间。同一个文件在这一趟里
    /// 要问七八次（查缓存、判大小、入库、挂指纹、算指纹），慢盘上这些都是白跑的
    /// 盘访问。只有路径正是当前这一张才认这份现成的，对不上照常去问盘。
    static KNOWN: RefCell<Option<(String, Stamp)>> = RefCell::new(None);
}

/// 开始处理这一张：把枚举时拿到的大小和修改时间（秒）记在当前线程上。
pub fn note_size(path: &str, size: u64, mtime: u32) {
    KNOWN.with(|k| {
        *k.borrow_mut() = Some((
            path.to_string(),
            Stamp {
                mtime: mtime.min(u32::MAX),
                size,
            },
        ))
    });
}

/// 这一张完了，别把这份数留给下一张。
pub fn forget_size() {
    KNOWN.with(|k| *k.borrow_mut() = None);
}

/// 文件的大小和修改时间：先认扫描线带回来的那份，问不到才去 stat。
/// 出图那条线判大小、备缓冲区都靠它。
pub fn file_stamp(path: &str) -> Option<(u64, u32)> {
    let st = stamp(path)?;
    Some((st.size, st.mtime))
}

fn rec_bytes(k: &Key, s: &Slot) -> [u8; REC] {
    let mut b = [0u8; REC];
    b[0..8].copy_from_slice(&k.0.to_le_bytes());
    b[8..10].copy_from_slice(&k.1.to_le_bytes());
    b[10..12].copy_from_slice(&k.2.to_le_bytes());
    b[12..16].copy_from_slice(&s.mtime.to_le_bytes());
    b[16..24].copy_from_slice(&s.size.to_le_bytes());
    b[24..28].copy_from_slice(&s.off.to_le_bytes());
    b[28..32].copy_from_slice(&s.len.to_le_bytes());
    b[32..72].copy_from_slice(&s.fp.map(Fp::to_bytes).unwrap_or([0u8; 40]));
    b[72] = s.fp.is_some() as u8;
    b
}

fn rec_parse(chunk: &[u8]) -> (Key, Slot) {
    let k = (
        u64::from_le_bytes(chunk[0..8].try_into().unwrap()),
        u16::from_le_bytes(chunk[8..10].try_into().unwrap()),
        u16::from_le_bytes(chunk[10..12].try_into().unwrap()),
    );
    let s = Slot {
        mtime: u32::from_le_bytes(chunk[12..16].try_into().unwrap()),
        size: u64::from_le_bytes(chunk[16..24].try_into().unwrap()),
        off: u32::from_le_bytes(chunk[24..28].try_into().unwrap()),
        len: u32::from_le_bytes(chunk[28..32].try_into().unwrap()),
        fp: (chunk[72] & 1 != 0).then(|| Fp::from_bytes(&chunk[32..72])),
    };
    (k, s)
}

/// 旧索引（32 字节一条）转成新索引（80 字节一条），指纹位先空着。
/// 数据段格式没变，一条 JPEG 都不用重写；迁完把旧索引删掉，下次启动不会再走这里。
/// 返回 false 表示旧索引还在、这次没迁成——调用方别落一个空的新索引把重试堵死。
fn migrate_index() -> bool {
    let old = cache_dir().join(OLD_IDX_FILE);
    let dst = cache_dir().join(IDX_FILE);
    if dst.exists() {
        return true;
    }
    let Ok(all) = std::fs::read(&old) else {
        return true;
    };
    let dat_len = cache_dir()
        .join(DAT_FILE)
        .metadata()
        .map(|m| m.len())
        .unwrap_or(0);
    let full = all.len() / OLD_REC * OLD_REC;
    let mut out = Vec::with_capacity(full / OLD_REC * REC);
    for chunk in all[..full].chunks_exact(OLD_REC) {
        let k = (
            u64::from_le_bytes(chunk[0..8].try_into().unwrap()),
            u16::from_le_bytes(chunk[8..10].try_into().unwrap()),
            u16::from_le_bytes(chunk[10..12].try_into().unwrap()),
        );
        let s = Slot {
            mtime: u32::from_le_bytes(chunk[12..16].try_into().unwrap()),
            size: u64::from_le_bytes(chunk[16..24].try_into().unwrap()),
            off: u32::from_le_bytes(chunk[24..28].try_into().unwrap()),
            len: u32::from_le_bytes(chunk[28..32].try_into().unwrap()),
            fp: None,
        };
        if s.len == 0 || s.len > MAX_REC_LEN || s.off as u64 + s.len as u64 > dat_len {
            continue;
        }
        out.extend_from_slice(&rec_bytes(&k, &s));
    }
    let tmp = dst.with_extension("migrate");
    if std::fs::write(&tmp, &out).is_err() {
        return false;
    }
    if let Ok(f) = std::fs::File::open(&tmp) {
        let _ = f.sync_all();
    }
    if std::fs::rename(&tmp, &dst).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    let _ = std::fs::remove_file(&old);
    true
}

impl Idx {
    fn open(s: Store) -> Idx {
        if !enabled() {
            return Idx {
                map: HashMap::new(),
                file: None,
            };
        }
        let p = cache_dir().join(s.idx_file());
        // 上一次整理没走完的话，必须在这一步之前把旧数据段放回去：下面算 dat_len
        // 要拿它过滤记录，数据段还是半截的话整本账都会被当成坏条丢掉。
        recover_pack(&cache_dir().join(s.dat_file()));
        // 上一次版本留下的 32 字节索引先原地迁过来；数据段不动。
        if s == Store::Thumb
            && !p.exists()
            && cache_dir().join(OLD_IDX_FILE).exists()
            && !migrate_index()
        {
            // 旧索引还在但这次没迁成：本次不建新索引，别把下次启动的重试也堵死。
            return Idx {
                map: HashMap::new(),
                file: None,
            };
        }
        let dat_len = cache_dir()
            .join(s.dat_file())
            .metadata()
            .map(|m| m.len())
            .unwrap_or(0);
        let mut map = HashMap::new();
        let mut keep = 0usize;
        let mut truncate = false;
        // 旧版把档和缩略图记在同一本账上。这次分开，缩略图那本里长边过千的
        // 条目（只可能是档）读的时候就剔掉，重写一遍，别继续撑着缩略图的表。
        let mut dropped = 0usize;
        if let Ok(mut f) = File::open(&p) {
            let sz = f.metadata().map(|m| m.len()).unwrap_or(0);
            if sz > MAX_LIST_BYTES {
                // 这么大的索引只可能是坏文件；留档后重建，别在启动路上读它。
                let old = cache_dir().join(format!("{}.old", s.idx_file()));
                if std::fs::rename(&p, &old).is_err() {
                    if let Ok(f2) = OpenOptions::new().write(true).open(&p) {
                        let _ = f2.set_len(0);
                    }
                }
            } else {
                let mut all = Vec::new();
                let _ = f.read_to_end(&mut all);
                let full = all.len() / REC * REC;
                if all.len() != full {
                    // 崩在追加中途会留半条。不截掉的话，下次 append 会从错位处接着写，
                    // 之后所有索引项都对不上号，缩略图长期失效。
                    truncate = true;
                }
                for chunk in all[..full].chunks_exact(REC) {
                    let (k, s2) = rec_parse(chunk);
                    // 长度越界或指向数据段外的记录不能信：坏值会被当成缓冲区大小。
                    // len 为 0 不是坏条：指纹迁进来时原图那档可能没有缩略图。
                    if s2.len > MAX_REC_LEN || s2.off as u64 + s2.len as u64 > dat_len {
                        continue;
                    }
                    if s2.len == 0 && s2.fp.is_none() {
                        continue;
                    }
                    if s == Store::Thumb && k.1.max(k.2) >= TIER_MIN_SIDE {
                        dropped += 1;
                        continue;
                    }
                    map.insert(k, s2);
                }
                keep = full;
            }
        }
        if truncate {
            if let Ok(f2) = OpenOptions::new().write(true).open(&p) {
                let _ = f2.set_len(keep as u64);
            }
        }
        let file = OpenOptions::new().create(true).append(true).open(&p).ok();
        let mut i = Idx { map, file };
        if dropped > 0 {
            rewrite(s, &mut i);
        }
        i
    }
}

impl Dat {
    fn open(s: Store) -> Dat {
        if !enabled() {
            return Dat {
                file: None,
                rw: None,
                pos: 0,
                free: Vec::new(),
                free_bytes: 0,
            };
        }
        let p = cache_dir().join(s.dat_file());
        recover_pack(&p);
        // append 不带 read 时这个句柄是只写的，命中读盘会直接失败，所以两个都要。
        let file = OpenOptions::new()
            .read(true)
            .create(true)
            .append(true)
            .open(&p)
            .ok();
        let rw = OpenOptions::new().read(true).write(true).open(&p).ok();
        let pos = file
            .as_ref()
            .and_then(|f| f.metadata().ok())
            .map(|m| m.len())
            .unwrap_or(0);
        // 空洞从"索引里还在用的区间"反推：没被引用的那截就是可以拿回来重写的地方。
        // 索引要是等不到，就当没有空洞——写新的只会往尾巴追加，绝不会盖到别人的字节。
        let used: Vec<(u64, u64)> = lock_wait(idx(s), 20_000)
            .map(|i| {
                i.map
                    .values()
                    .filter(|s| s.len > 0)
                    .map(|s| (s.off as u64, s.len as u64))
                    .collect()
            })
            .unwrap_or_default();
        let (free, free_bytes) = holes(pos, &used);
        Dat {
            file,
            rw,
            pos,
            free,
            free_bytes,
        }
    }
}

/// 把"文件里被这些区间占着的字节"求补集，得到 [0, len) 之间的空洞。
/// 重叠的区间（同一份字节挂在两个键上）会被并起来，不会被当成可用空间。
fn holes(len: u64, used: &[(u64, u64)]) -> (Vec<(u64, u64)>, u64) {
    let mut u: Vec<(u64, u64)> = used
        .iter()
        .map(|&(o, l)| (o, l.min(len.saturating_sub(o))))
        .filter(|&(o, l)| o < len && l > 0)
        .collect();
    u.sort_unstable();
    let mut free: Vec<(u64, u64)> = Vec::new();
    let mut at = 0u64;
    for (o, l) in u {
        if o > at {
            free.push((at, o - at));
        }
        at = at.max(o + l);
    }
    if at < len {
        free.push((at, len - at));
    }
    let bytes = free.iter().map(|(_, l)| l).sum();
    (free, bytes)
}

/// 给一段新字节找位置：先填空洞（第一个装得下的），没有洞才追加到文件尾。
/// 返回 None 表示放不下（追加会越过 4 GB 上限，偏移量只有 4 字节）。
fn alloc(d: &mut Dat, len: u64) -> Option<u64> {
    if len == 0 {
        return None;
    }
    if let Some(i) = d.free.iter().position(|&(_, l)| l >= len) {
        let (off, have) = d.free[i];
        d.free_bytes -= have;
        if have - len >= MIN_RUN {
            d.free[i] = (off + len, have - len);
            d.free_bytes += have - len;
        } else {
            // 零头一起占掉：写下去会盖住它，留着反而是个填不满的洞
            d.free.remove(i);
        }
        return Some(off);
    }
    let off = d.pos;
    // 偏移和长度在索引里都只有 4 字节，追加到越界就没地方记了
    if off.checked_add(len).map_or(true, |e| e > u32::MAX as u64) {
        return None;
    }
    Some(off)
}

/// 一段字节确认没人引用了，放回空洞表并把相邻的并起来。
fn give_back(d: &mut Dat, off: u64, len: u64) {
    if len == 0 {
        return;
    }
    let at = d.free.partition_point(|&(o, _)| o < off);
    d.free.insert(at, (off, len));
    d.free_bytes += len;
    // 跟后一块接得上就合成一块；合并不改变空洞总量，只动区间。
    // 碎洞填不进大图，整块才用得上。
    if at + 1 < d.free.len() && d.free[at].0 + d.free[at].1 == d.free[at + 1].0 {
        let l = d.free.remove(at + 1).1;
        d.free[at].1 += l;
    }
    // 再跟前一块接
    if at > 0 && d.free[at - 1].0 + d.free[at - 1].1 == d.free[at].0 {
        let (po, pl) = d.free.remove(at - 1);
        let (co, cl) = d.free.remove(at - 1);
        d.free.insert(at - 1, (po, pl + cl));
        debug_assert_eq!(co, po + pl);
    }
}

/// 把一段 JPEG 写到指定位置：追加位走 append 句柄，洞位走可定位的句柄。
/// 返回是否写成功；追加失败时调用方还要把真实 EOF 对齐回去（见 put）。
fn write_at(d: &mut Dat, off: u64, jpg: &[u8]) -> (bool, bool) {
    let appended = off >= d.pos;
    let ok = if appended {
        match d.file.as_mut() {
            Some(f) => f.write_all(jpg).is_ok(),
            None => false,
        }
    } else {
        match d.rw.as_mut() {
            Some(f) => f.seek(SeekFrom::Start(off)).is_ok() && f.write_all(jpg).is_ok(),
            None => false,
        }
    };
    (ok, appended)
}

/// 删掉一条打不开的缩略图。索引只追加，必须整份重写，坏记录才不会下次启动又回来。
/// 这条要是还带着指纹，就把缩略图指针清掉、指纹留着——坏的是那段 JPEG，
/// 相似库里这张图不该跟着消失。
fn forget(s: Store, key: Key) {
    let d = dat(s);
    let Ok(mut i) = idx(s).lock() else { return };
    let Some(slot) = i.map.get(&key).copied() else {
        return;
    };
    if slot.len == 0 && slot.fp.is_none() {
        return;
    }
    let (oo, ol) = (slot.off as u64, slot.len as u64);
    if slot.fp.is_none() {
        i.map.remove(&key);
    } else {
        i.map.insert(
            key,
            Slot {
                mtime: slot.mtime,
                size: slot.size,
                off: 0,
                len: 0,
                fp: slot.fp,
            },
        );
    }
    // 那段 JPEG 现在没人指了，收回来给下一张用——坏条不回收就是垃圾的第二来源。
    release_locked(&i, d, oo, ol, key);
    rewrite(s, &mut i);
}

/// 把内存里这份表整份落到盘上：先写临时文件、同步、原子替换，再把追加句柄接回来。
/// 追加句柄必须先放下，不然同名替换顶不掉一个正被人攥着的文件。
fn rewrite(s: Store, i: &mut Idx) {
    let p = cache_dir().join(s.idx_file());
    let mut out = Vec::with_capacity(i.map.len() * REC);
    for (k, s) in &i.map {
        out.extend_from_slice(&rec_bytes(k, s));
    }
    let tmp = p.with_extension("rewrite");
    if std::fs::write(&tmp, &out).is_err() {
        return;
    }
    if let Ok(f) = std::fs::File::open(&tmp) {
        let _ = f.sync_all();
    }
    // 先关掉追加句柄再替换，换完立刻重开；全程持着 idx 锁，别的线程看不到中间态。
    i.file = None;
    if std::fs::rename(&tmp, &p).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    i.file = OpenOptions::new().create(true).append(true).open(&p).ok();
}

/// 按绝对偏移读满一截，**不移动文件指针**（Windows 的 `seek_read` 走带偏移的
/// `ReadFile`）。数据段那个 append 句柄是所有线程共用的一份文件位置：读要是用
/// `seek` + `read`，并发之间就会互相把位置改掉，只能攥着全局锁读——那正是
/// 「全部重建」四路、网格滚动、右格预览互相拖慢的地方。带偏移的读没有这个约束，
/// 句柄复制一份出来就能各读各的。
fn read_exact_at(buf: &mut [u8], f: &File, off: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    let mut done = 0usize;
    while done < buf.len() {
        let n = f.seek_read(&mut buf[done..], off + done as u64)?;
        if n == 0 {
            return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof));
        }
        done += n;
    }
    Ok(())
}

/// 按 (路径, 盒尺寸) 取缓存里那份 JPEG。
/// None = 压根没这条（或这条只剩指纹、没有缩略图）；Some((key, None)) = 有条目但
/// 数据段读不出来（坏条）；Some((key, Some(jpg))) = 拿到了。要不要把坏条删掉归调用方决定。
fn cached(s: Store, path: &str, bw: u32, bh: u32) -> Option<(Key, Option<Vec<u8>>)> {
    // 键里的宽高是 u16：超过 65535 的盒子在这里截断，会读出一条别人的记录。
    // `has_at` 一直是这么挡的，读路径也得同一道闸。
    if bw > u16::MAX as u32 || bh > u16::MAX as u32 {
        return None;
    }
    let st = stamp(path)?;
    let key = (key_hash(s, path), bw as u16, bh as u16);
    // 还攒在内存里没落盘的那份先认：它比盘上那条新，而且省掉读盘。
    if let Some(jpg) = batch().lock().ok().and_then(|b| {
        let &n = b.at.get(&(s, key))?;
        let p = &b.items[n];
        (p.st == st).then(|| p.jpg.clone())
    }) {
        return Some((key, Some(jpg)));
    }
    let slot = {
        let i = idx(s).lock().ok()?;
        i.map
            .get(&key)
            .filter(|s| s.mtime == st.mtime && s.size == st.size)?
            .clone()
    };
    if slot.len == 0 {
        // 指纹记录：图在这一档没缓存（或者那段 JPEG 坏过被清掉了），照没命中走。
        return None;
    }
    if slot.len > MAX_REC_LEN {
        return Some((key, None));
    }
    let mut jpg = vec![0u8; slot.len as usize];
    // 读盘放到锁外（2026-11-13 22:25 定）：数据段锁只负责「句柄还开着没」这一件事。
    // 攥着它做随机读，等于把所有并发读串成一条线——重建四路、网格滚动、右格预览
    // 同时在读时，每张都得排在别人一次寻道（机械盘约 6 毫秒）后面。这跟 `compact`
    // 持锁顺序读写是同一个教训。
    // 句柄复制一份（`try_clone` 只是 DuplicateHandle，微秒级），读用带偏移的
    // `ReadFile`，不动共享位置；append 那条写路照旧靠 `write_all` 落尾，互不干扰。
    let rd = {
        let d = dat(s).lock().ok()?;
        d.file.as_ref()?.try_clone().ok()?
    };
    let read_ok = read_exact_at(&mut jpg, &rd, slot.off as u64).is_ok();
    Some((key, read_ok.then_some(jpg)))
}

fn to_rgba(jpg: &[u8]) -> Option<Rgba> {
    let img = image::load_from_memory(jpg).ok()?.into_rgba8();
    Some(Rgba {
        w: img.width(),
        h: img.height(),
        px: img.into_raw(),
    })
}

/// 命中就返回紧凑 RGBA；原图改过、数据段读飞了、JPEG 解不开都算没命中，
/// 后两种顺手把这条缩略图清掉，免得每次滚回来都撞同一堵墙。另外告诉调用方
/// 这条记录里有没有现成指纹——没有就顺手补一个，不用等"补齐指纹"那一趟。
pub fn lookup_full(path: &str, bw: u32, bh: u32) -> Option<(Rgba, bool)> {
    if !enabled() {
        return None;
    }
    let (key, jpg) = cached(Store::Thumb, path, bw, bh)?;
    let img = match jpg.as_deref().and_then(to_rgba) {
        Some(i) => i,
        None => {
            forget(Store::Thumb, key);
            return None;
        }
    };
    let has_fp = batch()
        .lock()
        .ok()
        .and_then(|b| {
            b.at.get(&(Store::Thumb, key))
                .map(|&n| b.items[n].fp.is_some())
        })
        .or_else(|| {
            idx(Store::Thumb)
                .lock()
                .ok()
                .and_then(|i| i.map.get(&key).map(|s| s.fp.is_some()))
        })
        .unwrap_or(false);
    HITS.fetch_add(1, Ordering::Relaxed);
    Some((img, has_fp))
}

/// 只拿图，不记命中也不删坏条。重建前拿它当"缓存里原来那张"的对照。
pub fn peek(path: &str, bw: u32, bh: u32) -> Option<Rgba> {
    peek_at(Store::Thumb, path, bw, bh)
}

/// 屏幕档那一本里的同一张。和缩略图分开存，见 [`Store`]。
pub fn tier_peek(path: &str, bw: u32, bh: u32) -> Option<Rgba> {
    peek_at(Store::Tier, path, bw, bh)
}

fn peek_at(s: Store, path: &str, bw: u32, bh: u32) -> Option<Rgba> {
    if !enabled() {
        return None;
    }
    cached(s, path, bw, bh).and_then(|(_, jpg)| jpg.as_deref().and_then(to_rgba))
}

/// 这条路径在这一档有没有"现在还作数"的缩略图：原图时间戳、大小都得对得上，
/// 长度还得真有数据（只剩指纹的记录不算）。只查索引不解 JPEG，也不碰数据段——
/// 扫描文件夹判断"这张扫过没有"靠它；扫描线把枚举拿到的大小和时间递下来时，
/// 连问盘那一步都省了，几万张就只是几万次数值比对。
pub fn has_thumb(path: &str, bw: u32, bh: u32) -> bool {
    has_at(Store::Thumb, path, bw, bh)
}

/// 同上，问的是屏幕档那一本。
pub fn tier_has(path: &str, bw: u32, bh: u32) -> bool {
    has_at(Store::Tier, path, bw, bh)
}

fn has_at(s: Store, path: &str, bw: u32, bh: u32) -> bool {
    if !enabled() || bw > u16::MAX as u32 || bh > u16::MAX as u32 {
        return false;
    }
    let Some(st) = stamp(path) else { return false };
    let key = (key_hash(s, path), bw as u16, bh as u16);
    // 攒在内存里还没落盘的也算有：扫描线靠这一句判"这张扫过没有"。
    if batch().lock().map_or(false, |b| {
        b.at.get(&(s, key)).is_some_and(|&n| b.items[n].st == st)
    }) {
        return true;
    }
    idx(s).lock().map_or(false, |i| {
        i.map
            .get(&key)
            .is_some_and(|s| s.len > 0 && s.mtime == st.mtime && s.size == st.size)
    })
}

/// 这一轮里有多少张是缓存直接给的（一张原图都没解）。
pub fn hits() -> u64 {
    HITS.load(Ordering::Relaxed)
}

/// 文件被搬走：把旧路径的缩略图数据原样挂一份到新路径上。
/// 只是省解码，失败也不影响正确性——新路径查不到照样重新生成；
/// 缓存键里带完整路径，旧图绝不会被拿去配新文件。
pub fn move_path(old: &str, new: &str) {
    if !enabled() || old == new {
        return;
    }
    let Some(st) = stamp(new) else { return };
    // 缩略图和屏幕档是两本账，改名两边都得跟上：档漏搬一次，下次看这张就白解一遍原图。
    for s in [Store::Thumb, Store::Tier] {
        move_in(s, old, new, st);
    }
}

fn move_in(s: Store, old: &str, new: &str, st: Stamp) {
    let oh = fnv(old);
    let nh = fnv(new);
    let Ok(mut i) = idx(s).lock() else { return };
    let olds: Vec<(u16, u16, Slot)> = i
        .map
        .iter()
        .filter(|(k, _)| k.0 == oh)
        .map(|(k, v)| (k.1, k.2, *v))
        .collect();
    if olds.is_empty() {
        return;
    }
    // 字节一个都不搬：同一份 JPEG 再以新路径记一条就完事。老写法要把 JPEG 读出来
    // 重新追加一份，改一次名就多留一份谁也不删的垃圾。
    for (bw, bh, slot) in olds {
        let key = (nh, bw, bh);
        if i.map.contains_key(&key) {
            continue;
        }
        let mut v = slot;
        v.mtime = st.mtime;
        v.size = st.size;
        i.map.insert(key, v);
        if let Some(f) = i.file.as_mut() {
            let _ = f.write_all(&rec_bytes(&key, &v));
        }
    }
    // 改了名的这张要能在"全部重建"的名单里找得到。名单只记缩略图那一本。
    if s == Store::Thumb {
        note_path(new);
    }
}

pub fn store(path: &str, bw: u32, bh: u32, img: &Rgba) {
    store_fp(path, bw, bh, img, None);
}

/// 出图时顺手把指纹一起写进这条记录。指纹是这一档缩略图算出来的，
/// 所以它就该和这张缩略图同生共死，不再另写一份表。
pub fn store_fp(path: &str, bw: u32, bh: u32, img: &Rgba, fp: Option<Fp>) {
    let Some(jpg) = encode(img) else { return };
    put_at(Store::Thumb, path, bw, bh, img, jpg, fp, false);
}

/// 重建那条线要用：同一个键不能"已经存过就跳过"，必须拿新解出来的那张盖上去。
/// 索引只追加，同键留两条时后写的胜出，下次启动读到的也是新的这条。
pub fn replace(path: &str, bw: u32, bh: u32, img: &Rgba) {
    replace_fp(path, bw, bh, img, None);
}

pub fn replace_fp(path: &str, bw: u32, bh: u32, img: &Rgba, fp: Option<Fp>) {
    let Some(jpg) = encode(img) else { return };
    put_at(Store::Thumb, path, bw, bh, img, jpg, fp, true);
}

/// 出图线专用：JPEG 字节已经在手（刚编出来准备算指纹的那串），直接用，不再编第二遍。
/// 缩略图和它的指纹进同一条索引记录，一次落盘。
pub fn store_jpg(path: &str, bw: u32, bh: u32, img: &Rgba, jpg: Vec<u8>, fp: Option<Fp>) {
    put_at(Store::Thumb, path, bw, bh, img, jpg, fp, false);
}

/// 屏幕档入库。档不参与以图搜图，所以没有指纹那一项。
pub fn tier_store_jpg(path: &str, bw: u32, bh: u32, img: &Rgba, jpg: Vec<u8>) {
    put_at(Store::Tier, path, bw, bh, img, jpg, None, false);
}

/// 攒够这么多 JPEG 字节才写一次盘。几十万张逐张写，在机械盘上就是几十万次寻道；
/// 攒起来一次落，磁头只跑几十趟。中途崩溃这批丢掉，重扫即可。
const BATCH_BYTES: usize = 128 * 1024 * 1024;

/// 攒着待落的一张。只存 JPEG 字节和键，不存解码后的像素——那是它的十几倍大。
struct Pending {
    s: Store,
    path: String,
    st: Stamp,
    key: Key,
    jpg: Vec<u8>,
    fp: Option<Fp>,
}

#[derive(Default)]
struct Batch {
    items: Vec<Pending>,
    /// 按 (哪一本, 键) 找下标：读路径要先认还没落盘的那份，入队也靠它判重。
    at: HashMap<(Store, Key), usize>,
    bytes: usize,
}

static BATCH: OnceLock<Mutex<Batch>> = OnceLock::new();

fn batch() -> &'static Mutex<Batch> {
    BATCH.get_or_init(|| Mutex::new(Batch::default()))
}

/// 落盘单独一条线：出图线和界面线把整批交出去就走，不等磁头。通道只容一批在排队，
/// 落盘跟不上时出图线在交接口自然减速，内存不会涨过两批。
enum Msg {
    Batch(Batch),
    Done(std::sync::mpsc::Sender<()>),
}

fn flusher() -> &'static std::sync::mpsc::SyncSender<Msg> {
    static S: OnceLock<std::sync::mpsc::SyncSender<Msg>> = OnceLock::new();
    S.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Msg>(1);
        std::thread::spawn(move || {
            while let Ok(m) = rx.recv() {
                match m {
                    Msg::Batch(b) => flush(b),
                    Msg::Done(ack) => {
                        let _ = ack.send(());
                    }
                }
            }
        });
        tx
    })
}

/// 走底层 put，不再回到 put_at：否则这些条目又被接回队列，永远落不了盘。
fn flush(b: Batch) {
    for p in b.items {
        put(p.s, &p.path, p.st, p.key, p.jpg, p.fp);
    }
}

fn hand_off(b: Batch) {
    if b.items.is_empty() {
        return;
    }
    let _ = flusher().send(Msg::Batch(b));
}

/// 把攒着的交给落盘线，不等它写完。退出目录、重建收尾、扫描收尾都走这条。
pub fn batch_flush() {
    let b = std::mem::take(&mut *batch().lock().unwrap());
    hand_off(b);
}

/// 关软件：先把攒着的交出去，再等落盘线把手上的全写完才返回。调用前必须先停掉
/// 还在出图的线程，否则它们随后塞进来的条目没人再落。
pub fn batch_shutdown() {
    batch_flush();
    let (tx, rx) = std::sync::mpsc::channel();
    if flusher().send(Msg::Done(tx)).is_ok() {
        let _ = rx.recv();
    }
}

/// 出图一律先进内存攒着，攒够一档、退出目录或关软件时才落盘。缩略图和屏幕档
/// 共用这一份队列，内存上限就是 BATCH_BYTES 那一份（外加落盘线手上正在写的那份）。
fn put_at(
    s: Store,
    path: &str,
    bw: u32,
    bh: u32,
    img: &Rgba,
    jpg: Vec<u8>,
    fp: Option<Fp>,
    force: bool,
) {
    let Some((st, key)) = stamp_key(s, path, bw, bh, img) else {
        return;
    };
    // 盘上已经有这一档、原图也没动过：非强制、无指纹时不必再收一遍。
    if !force && fp.is_none() {
        if let Ok(i) = idx(s).lock() {
            if i.map
                .get(&key)
                .is_some_and(|v| v.mtime == st.mtime && v.size == st.size && v.len > 0)
            {
                return;
            }
        }
    }
    let full = {
        let mut b = batch().lock().unwrap();
        let existing = b.at.get(&(s, key)).copied();
        if let Some(n) = existing {
            // 队列里已经有这一张：重建那条要拿新解的盖上去，其余原样留着，不重复写。
            if force {
                let old = b.items[n].jpg.len();
                b.bytes -= old;
                b.bytes += jpg.len();
                b.items[n] = Pending {
                    s,
                    path: path.to_string(),
                    st,
                    key,
                    jpg,
                    fp,
                };
            }
        } else {
            let n = b.items.len();
            b.bytes += jpg.len();
            b.at.insert((s, key), n);
            b.items.push(Pending {
                s,
                path: path.to_string(),
                st,
                key,
                jpg,
                fp,
            });
        }
        // 满了就整份取出、先松锁再交出去：交接那一下可能等落盘线，别攥着队列锁等。
        (b.bytes >= BATCH_BYTES).then(|| std::mem::take(&mut *b))
    };
    if let Some(b) = full {
        hand_off(b);
    }
}

pub fn replace_jpg(path: &str, bw: u32, bh: u32, img: &Rgba, jpg: Vec<u8>, fp: Option<Fp>) {
    put_at(Store::Thumb, path, bw, bh, img, jpg, fp, true);
}

fn stamp_key(s: Store, path: &str, bw: u32, bh: u32, img: &Rgba) -> Option<(Stamp, Key)> {
    if !enabled()
        || bw > u16::MAX as u32
        || bh > u16::MAX as u32
        || img.w > u16::MAX as u32
        || img.h > u16::MAX as u32
    {
        return None;
    }
    let st = stamp(path)?;
    Some((st, (key_hash(s, path), bw as u16, bh as u16)))
}

/// 把一张位图编成缓存里那种 JPEG 字节。出图线先编一次拿到手，指纹从这串字节算、
/// 落盘也落这串字节——同一份像素，不用写完再从盘上读回来解一遍。
///
/// 质量 88（2026-11-13 从 75 提上来）：缩略图会被卡片等比放大 1.2 倍左右，
/// q75 的块效应跟着一起放大，肉眼就是"糊"；88 对 226×156 这种小图只多两成字节，
/// 而色边、方块明显收敛。
pub fn encode(img: &Rgba) -> Option<Vec<u8>> {
    encode_quality(img, 88)
}

/// 指定质量编一份缓存用 JPEG。缩略图那档固定 88；屏幕档要当原图看，用 85。
pub fn encode_quality(img: &Rgba, q: u8) -> Option<Vec<u8>> {
    // image 的 JPEG 编码器只收 L8/Rgb8（给 Rgba8 直接回 Unsupported），
    // 缩略图本来全不透明，所以扔掉 alpha 再编。
    let mut rgb = Vec::with_capacity((img.w as usize) * (img.h as usize) * 3);
    for p in img.px.chunks_exact(4) {
        rgb.extend_from_slice(&p[..3]);
    }
    let mut jpg = Vec::new();
    {
        let mut enc = JpegEncoder::new_with_quality(&mut jpg, q);
        if enc
            .encode(&rgb, img.w, img.h, ExtendedColorType::Rgb8)
            .is_err()
        {
            return None;
        }
    }
    if jpg.is_empty() || jpg.len() as u32 > MAX_REC_LEN {
        return None;
    }
    Some(jpg)
}

/// 缓存里那种 JPEG 字节解回紧凑 RGBA。和从盘上读回来那条用的是同一个解码器。
pub fn decode(jpg: &[u8]) -> Option<Rgba> {
    to_rgba(jpg)
}

fn put(s: Store, path: &str, st: Stamp, key: Key, jpg: Vec<u8>, fp: Option<Fp>) {
    // "全部重建"的名单只记缩略图那一本：档不在重建范围内，重建格子小图用不着它。
    if s == Store::Thumb {
        note_path(path);
    }
    let len = jpg.len() as u64;
    // 数据段句柄要先建好：`Dat::open` 得读索引算空洞，攥着索引锁再去触发它就是自锁。
    let d = dat(s);
    // 查旧条目、分配位置、落新记录必须在一个不可分割的窗口里做完，锁的顺序统一
    // 先索引后数据段：不然两个线程同时重做同一张，会把同一段字节当成两个洞发出去。
    let Ok(mut i) = idx(s).lock() else { return };
    let old = i.map.get(&key).map(|v| (v.off as u64, v.len as u64));
    if let Some((oo, ol)) = old {
        release_locked(&i, d, oo, ol, key);
    }
    let off = {
        let Ok(mut d) = d.lock() else { return };
        let Some(off) = alloc(&mut d, len) else {
            return;
        };
        let (ok, appended) = write_at(&mut d, off, &jpg);
        if !ok {
            if appended {
                // 半途失败（典型是盘满）时真实 EOF 已经越过 pos；append 句柄的写
                // 永远落在真实文件尾，不同步回去，后面每条记录的 off 都指向残骸。
                if let Some(f) = d.file.as_ref() {
                    if let Ok(m) = f.metadata() {
                        d.pos = m.len();
                    }
                }
            }
            give_back(&mut d, off, len);
            return;
        }
        if appended {
            d.pos = off + len;
        }
        off
    };
    let slot = Slot {
        mtime: st.mtime,
        size: st.size,
        off: off as u32,
        len: len as u32,
        fp,
    };
    i.map.insert(key, slot.clone());
    if let Some(f) = i.file.as_mut() {
        let _ = f.write_all(&rec_bytes(&key, &slot));
    }
}

/// 把一段字节还给空洞表，前提是索引里再没有别的记录指着它（改名会把同一份字节
/// 挂在两个键上，那种不能回收）。调用方要攥着这一本的索引锁，并且句柄已经建好。
fn release_locked(i: &Idx, d: &Mutex<Dat>, off: u64, len: u64, not_key: Key) {
    if len == 0 {
        return;
    }
    let shared = i.map.iter().any(|(k, v)| {
        *k != not_key && v.len > 0 && {
            let a = v.off as u64;
            a < off + len && off < a + v.len as u64
        }
    });
    if shared {
        return;
    }
    if let Ok(mut g) = d.lock() {
        give_back(&mut g, off, len);
    }
}

/// 数据段里空着的字节数：作废、重做腾出来的位置都记在这儿，下一张写进来会先填这些洞。
/// 它只活在内存里（启动时从索引反推），所以不会和账本对不上。
pub fn free_bytes() -> u64 {
    free_at(Store::Thumb)
}

fn free_at(s: Store) -> u64 {
    dat(s).lock().map(|d| d.free_bytes).unwrap_or(0)
}

/// 数据段旁边的临时文件：`thumbs.dat.pack`（标记）、`.pack.new`（新抄的那份）、
/// `.pack.old`（换下来的旧那份）。
fn side(dpath: &Path, ext: &str) -> PathBuf {
    let mut p = dpath.as_os_str().to_os_string();
    p.push(ext);
    PathBuf::from(p)
}

/// 上一次整理没走完进程就没了：看见标记就把换下来的旧数据段放回去。
/// 索引那份从头到尾没动过（改索引是最后的动作），所以只有旧数据段和它对得上。
fn recover_pack(dpath: &Path) {
    let mark = side(dpath, ".pack");
    if !mark.exists() {
        return;
    }
    let old = side(dpath, ".pack.old");
    if old.exists() {
        let _ = std::fs::remove_file(dpath);
        let _ = std::fs::rename(&old, dpath);
    }
    let _ = std::fs::remove_file(side(dpath, ".pack.new"));
    let _ = std::fs::remove_file(&mark);
}

/// 整理数据段：把还在被引用的字节紧凑抄一份，换掉旧文件，空着的位置清零。
/// 空洞复用已经保证"不再产生新的死字节"，这一趟是把攒下来的那些还给盘。
/// 全程攥着索引和数据段两把锁，这几秒里别的缓存调用排队等。
/// 换文件分两步且先落标记：中途断电或进程被杀，下次启动自己退回整理前的状态，
/// 不会出现"新账配旧账"——那会把甲图的缩略图当成乙图的画出来。
/// 整理数据段。`prog(已抄条数, 总条数, 已写字节, 这一本原来多大)` 每 256 条报一次，
/// 给维护页的进度条用；不管进度就传 `&|_, _, _, _| {}`。
pub fn compact(
    s: Store,
    prog: &(dyn Fn(usize, usize, u64, u64) + Sync),
) -> Option<(u64, u64)> {
    if !enabled() {
        return None;
    }
    let dpath = cache_dir().join(s.dat_file());
    let mark = side(&dpath, ".pack");
    let tmp = side(&dpath, ".pack.new");
    let old = side(&dpath, ".pack.old");
    // 数据段那一本必须先点着，而且要在**没攥索引锁**的时候点：`Dat::open` 初始化
    // 要读索引来算空洞，它自己会去锁索引。先锁索引、再触发它初始化，就是不折不扣的
    // 自死锁——屏幕档那本头一次整理就卡在这儿，框里停在「清点记录…」，一秒都不动。
    // （`put` 早就这么排了，`compact` 这一处漏了。）
    let dm = dat(s);
    // 等锁给个上限：正常几秒就进去，真碰上谁把锁攥死，认输返回也比让这一页
    // 永远卡在「清点记录…」强（那除了重启软件没别的办法）。
    let Some(mut i) = lock_wait(idx(s), 90_000) else {
        return None;
    };
    let Some(mut d) = lock_wait(dm, 90_000) else {
        return None;
    };
    let before = d.pos;
    if before == 0 && i.map.is_empty() {
        // 这本还没存过东西：别为了整理凭空落一个空文件在缓存目录里。
        return Some((0, 0));
    }
    // 按老位置从头到尾抄，读盘就是近似顺序；乱着读机械盘要吃双倍时间
    let mut keys: Vec<Key> = i
        .map
        .iter()
        .filter(|(_, v)| v.len > 0)
        .map(|(k, _)| *k)
        .collect();
    keys.sort_by_key(|k| i.map.get(k).map(|v| v.off).unwrap_or(0));
    // 几万条记录逐条 write_all 会让盘吃几万次小写，两把锁就这么被攥住好几分钟，
    // 界面每帧去问账本就全堵在锁上（点「整理数据段」像死机就是这么来的）。
    // 写端合成 1MB 一刷、读端按老位置连着读（只有碰上洞才 seek），
    // 抄的是同样的字节、同样的顺序，持锁时间却能短一个数量级。
    let file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&tmp)
        .ok()?;
    let mut out = BufWriter::with_capacity(1 << 20, file);
    let mut next = 0u64;
    let mut moved: Vec<(Key, u32)> = Vec::with_capacity(keys.len());
    let mut buf = Vec::new();
    // 头一条一定要 seek：句柄当前位置未必在 0。之后位置就跟着读到哪儿走。
    let mut rd = u64::MAX;
    let total = keys.len();
    for (n, k) in keys.into_iter().enumerate() {
        let (off, len) = match i.map.get(&k) {
            Some(v) if v.len > 0 => (v.off as u64, v.len as usize),
            _ => continue,
        };
        buf.clear();
        buf.resize(len, 0);
        let read_ok = d.rw.as_mut().is_some_and(|f| {
            (rd == off || f.seek(SeekFrom::Start(off)).is_ok())
                && f.read_exact(&mut buf).is_ok()
        });
        rd = off + len as u64;
        if !read_ok || out.write_all(&buf).is_err() {
            // 旧文件一个字都还没动，直接收手就是安全的
            drop(out);
            let _ = std::fs::remove_file(&tmp);
            return None;
        }
        moved.push((k, next as u32));
        next += len as u64;
        // 每 256 条报一次：几万条也只报几百次，抢锁/原子写可以忽略。
        if n & 255 == 0 {
            prog(n + 1, total, next, before);
        }
    }
    prog(total, total, next, before);
    if out.flush().is_err() || out.get_ref().sync_all().is_err() {
        drop(out);
        let _ = std::fs::remove_file(&tmp);
        return None;
    }
    drop(out);
    if std::fs::write(&mark, b"pending").is_err() {
        let _ = std::fs::remove_file(&tmp);
        return None;
    }
    // 句柄不放下来，同名替换顶不掉一个正被人攥着的文件
    d.file = None;
    d.rw = None;
    if std::fs::rename(&dpath, &old).is_err() {
        let _ = std::fs::remove_file(&mark);
        let _ = std::fs::remove_file(&tmp);
        reopen_dat(&mut d, &dpath);
        return None;
    }
    if std::fs::rename(&tmp, &dpath).is_err() {
        let _ = std::fs::rename(&old, &dpath);
        let _ = std::fs::remove_file(&mark);
        reopen_dat(&mut d, &dpath);
        return None;
    }
    reopen_dat(&mut d, &dpath);
    for (k, noff) in &moved {
        if let Some(v) = i.map.get_mut(k) {
            v.off = *noff;
        }
    }
    rewrite(s, &mut i);
    let _ = std::fs::remove_file(&old);
    let _ = std::fs::remove_file(&mark);
    Some((before, d.pos))
}

/// 换完文件后把两个句柄接回来，并按新文件重算位置（新数据段没有洞）。
fn reopen_dat(d: &mut Dat, p: &Path) {
    d.file = OpenOptions::new()
        .read(true)
        .create(true)
        .append(true)
        .open(&p)
        .ok();
    d.rw = OpenOptions::new().read(true).write(true).open(&p).ok();
    d.pos = d
        .file
        .as_ref()
        .and_then(|f| f.metadata().ok())
        .map(|m| m.len())
        .unwrap_or(0);
    d.free.clear();
    d.free_bytes = 0;
}

/// 给测量台报账用：有缩略图的条数 + 数据段字节（只剩指纹的记录不算缩略图）。
pub fn stats() -> (usize, u64) {
    stats_at(Store::Thumb)
}

/// 屏幕档那一本的账，单独报：它和缩略图各占各的文件，混着报看不清谁吃的盘。
pub fn tier_stats() -> (usize, u64) {
    stats_at(Store::Tier)
}

fn stats_at(s: Store) -> (usize, u64) {
    let n = idx(s)
        .lock()
        .map(|i| i.map.values().filter(|s| s.len > 0).count())
        .unwrap_or(0);
    let p = cache_dir().join(s.dat_file());
    let bytes = p.metadata().map(|m| m.len()).unwrap_or(0);
    (n, bytes)
}

/// 把一枚指纹挂到已有的索引键上。缩略图指针原样留着——指纹和缩略图是一条记录，
/// 这一步只补那 40 个字节。原图时间戳对不上就不硬挂：旧指纹配新图会认错。
/// 排除规则命中的路一律不挂：贴图的缩略图照常缓存，但不进搜图库。
pub fn attach_fp(path: &str, bw: u32, bh: u32, fp: Fp) {
    if !enabled() || scan::excluded(path) || bw > u16::MAX as u32 || bh > u16::MAX as u32 {
        return;
    }
    let Some(st) = stamp(path) else { return };
    let key = (fnv(path), bw as u16, bh as u16);
    // 这张还攒在内存里没落盘：指纹直接补到队列那条上，跟着它一起写，不单独落一笔。
    if let Ok(mut b) = batch().lock() {
        let existing = b.at.get(&(Store::Thumb, key)).copied();
        if let Some(n) = existing {
            if b.items[n].st == st {
                b.items[n].fp = Some(fp);
                return;
            }
        }
    }
    let Ok(mut i) = idx(Store::Thumb).lock() else {
        return;
    };
    let old = i.map.get(&key).copied();
    let (off, len, old_fp) = match old {
        Some(s) if s.mtime == st.mtime && s.size == st.size => (s.off, s.len, s.fp),
        _ => (0, 0, None),
    };
    if old_fp == Some(fp) {
        return;
    }
    let slot = Slot {
        mtime: st.mtime,
        size: st.size,
        off,
        len,
        fp: Some(fp),
    };
    i.map.insert(key, slot);
    if let Some(f) = i.file.as_mut() {
        let _ = f.write_all(&rec_bytes(&key, &slot));
    }
}

/// 按索引键写指纹。补库那条线用：候选已经按原图时间戳筛过，这里不再碰文件。
/// 返回 true 表示表里原来没这枚指纹、这次真写进去了。
pub fn put_fp(key: Key, fp: Fp) -> bool {
    if !enabled() {
        return false;
    }
    let Ok(mut i) = idx(Store::Thumb).lock() else {
        return false;
    };
    let Some(s) = i.map.get(&key).copied() else {
        return false;
    };
    if s.fp == Some(fp) {
        return false;
    }
    let slot = Slot { fp: Some(fp), ..s };
    i.map.insert(key, slot);
    if let Some(f) = i.file.as_mut() {
        if f.write_all(&rec_bytes(&key, &slot)).is_err() {
            return false;
        }
    }
    true
}

/// 全库指纹快照给相似库建内存表：一条记录一枚指纹，带档位和原图时间戳。
pub fn fps() -> Vec<(u64, u16, u16, u32, u64, Fp)> {
    let Ok(i) = idx(Store::Thumb).lock() else {
        return Vec::new();
    };
    i.map
        .iter()
        .filter_map(|(k, s)| s.fp.map(|fp| (k.0, k.1, k.2, s.mtime, s.size, fp)))
        .collect()
}

/// 这一档里"缩略图在、指纹还缺"的那些，补库用。返回 (路径, 键, 原图时间戳, 长度)。
/// 原图已经被改过或删掉的跳过：补出来的指纹得对得上现在这张图才有意义。
/// `prefix` 有值就只要这个文件夹底下的。
pub fn missing_fps(bw: u32, bh: u32, prefix: Option<&str>) -> Vec<(String, Key, u32, u64)> {
    if !enabled() || bw > u16::MAX as u32 || bh > u16::MAX as u32 {
        return Vec::new();
    }
    let cand: Vec<(Key, u32, u64)> = match idx(Store::Thumb).lock() {
        Ok(i) => i
            .map
            .iter()
            .filter(|(k, s)| k.1 == bw as u16 && k.2 == bh as u16 && s.len > 0 && s.fp.is_none())
            .map(|(k, s)| (*k, s.mtime, s.size))
            .collect(),
        Err(_) => return Vec::new(),
    };
    let paths = path_map();
    let mut out = Vec::with_capacity(cand.len());
    for (key, mtime, size) in cand {
        let Some(p) = paths.get(&key.0) else { continue };
        if let Some(pre) = prefix {
            if !p.to_ascii_lowercase().starts_with(pre) {
                continue;
            }
        }
        let Some(st) = stamp(p) else { continue };
        if st.mtime != mtime || st.size != size {
            continue;
        }
        out.push((p.clone(), key, mtime, size));
    }
    out
}

/// 补库时按索引键直接读那张缩略图，不用路径、不用再 stat 原图。
pub fn thumb_at(key: Key) -> Option<Rgba> {
    if !enabled() {
        return None;
    }
    let slot = {
        let i = idx(Store::Thumb).lock().ok()?;
        *i.map.get(&key)?
    };
    if slot.len == 0 || slot.len > MAX_REC_LEN {
        return None;
    }
    let mut jpg = vec![0u8; slot.len as usize];
    {
        let mut d = dat(Store::Thumb).lock().ok()?;
        let f = d.file.as_mut()?;
        if f.seek(SeekFrom::Start(slot.off as u64)).is_err() || f.read_exact(&mut jpg).is_err() {
            return None;
        }
    }
    to_rgba(&jpg)
}

/// 把一批指纹并进索引，旧的 sim1.rec 迁移用。有缩略图且时间戳对得上的，
/// 缩略图指针照抄；只有指纹、缩略图那一档没缓存的，记一条长度 0 的记录。
/// 原图已经改过/不在盘上的行直接丢掉——旧指纹配新图比没有更坏。
/// 返回 true 表示整批已经落盘，可以删旧文件了。
pub fn import_fps(rows: &[(String, u32, u32, u32, u64, Fp)]) -> bool {
    if !enabled() || rows.is_empty() {
        return true;
    }
    let mut imported: Vec<String> = Vec::new();
    let ok = {
        let Ok(mut i) = idx(Store::Thumb).lock() else {
            return false;
        };
        let mut buf = Vec::new();
        for (path, bw, bh, mtime, size, fp) in rows {
            if *bw > u16::MAX as u32 || *bh > u16::MAX as u32 || scan::excluded(path) {
                continue;
            }
            let key = (fnv(path), *bw as u16, *bh as u16);
            let (off, len) = match i.map.get(&key).copied() {
                Some(s) if s.mtime == *mtime && s.size == *size => (s.off, s.len),
                _ => {
                    let Some(st) = stamp(path) else { continue };
                    if st.mtime != *mtime || st.size != *size {
                        continue;
                    }
                    (0, 0)
                }
            };
            let slot = Slot {
                mtime: *mtime,
                size: *size,
                off,
                len,
                fp: Some(*fp),
            };
            i.map.insert(key, slot);
            buf.extend_from_slice(&rec_bytes(&key, &slot));
            imported.push(path.clone());
        }
        if buf.is_empty() {
            true
        } else {
            let Some(f) = i.file.as_mut() else {
                return false;
            };
            if f.write_all(&buf).is_err() {
                return false;
            }
            // 迁移要删源文件，先确认这批量真落盘了。
            f.sync_all().is_ok()
        }
    };
    // 索引只存哈希，迁移进来的路径得在名字名单里有一笔，相似结果才显示得出来。
    for p in &imported {
        note_path(p);
    }
    ok
}

/// 把这些键的指纹摘掉，缩略图本身留着。清理死路径时用，重写一次索引顺便压实。
pub fn clear_fps(keys: &[Key]) -> usize {
    if !enabled() || keys.is_empty() {
        return 0;
    }
    let Ok(mut i) = idx(Store::Thumb).lock() else {
        return 0;
    };
    let mut n = 0usize;
    for key in keys {
        let Some(s) = i.map.get(key).copied() else {
            continue;
        };
        if s.fp.is_none() {
            continue;
        }
        if s.len == 0 {
            i.map.remove(key);
        } else {
            i.map.insert(*key, Slot { fp: None, ..s });
        }
        n += 1;
    }
    if n > 0 {
        rewrite(Store::Thumb, &mut i);
    }
    n
}

/// 缓存这条线现在通不通。关着的时候相似库也不该写，免得测量台的历史污染真库。
pub fn on() -> bool {
    enabled()
}

/// 看过的图的名字，一行一个，只追加不删。存一条缩略图就顺手记一笔，
/// 同一张图被不同盒尺寸存过会留好几行，取的时候去重。
fn names() -> &'static Mutex<Option<File>> {
    static N: OnceLock<Mutex<Option<File>>> = OnceLock::new();
    N.get_or_init(|| {
        Mutex::new(
            enabled()
                .then(|| {
                    OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(cache_dir().join(NAME_FILE))
                })
                .and_then(|r| r.ok()),
        )
    })
}

fn note_path(path: &str) {
    if !enabled() || path.is_empty() {
        return;
    }
    if let Ok(mut f) = names().lock() {
        if let Some(f) = f.as_mut() {
            let _ = writeln!(f, "{path}");
        }
    }
    // 哈希对照表只在相似库问过之后才在内存里；没初始化就别为写一行名字把几 MB 读起来。
    if let Some(m) = PATHS.get() {
        if let Ok(mut m) = m.lock() {
            m.insert(fnv(path), path.to_string());
        }
    }
}

static PATHS: OnceLock<Mutex<HashMap<u64, String>>> = OnceLock::new();

/// 索引只存路径哈希，指纹结果要显示路径，所以从名字名单建一份对照。
/// 名单里同一张图可能有很多行（每换一个档就记一笔），后读到的覆盖先读到的，无所谓。
fn paths() -> &'static Mutex<HashMap<u64, String>> {
    PATHS.get_or_init(|| {
        let mut m = HashMap::new();
        if enabled() {
            if let Ok(all) = std::fs::read(cache_dir().join(NAME_FILE)) {
                for line in all.split(|b| *b == b'\n') {
                    if line.is_empty() {
                        continue;
                    }
                    let p = String::from_utf8_lossy(line).into_owned();
                    m.insert(fnv(&p), p);
                }
            }
        }
        Mutex::new(m)
    })
}

/// 哈希 → 路径的一份快照。相似库启动时照着它把索引里的指纹配回路径。
pub fn path_map() -> HashMap<u64, String> {
    paths().lock().map(|m| m.clone()).unwrap_or_default()
}

/// 名单上还没作废的那些名字。整座缩略图重做靠的就是这份名单——索引本身给不出路径。
/// 一条路径占几十字节，四万张也就几 MB，只在点"全部重建"时才读一遍。
pub fn known_paths() -> Vec<String> {
    if !enabled() {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    let Some(all) = std::fs::read(cache_dir().join(NAME_FILE)).ok() else {
        return out;
    };
    let mut seen = std::collections::HashSet::new();
    for line in all.split(|b| *b == b'\n') {
        if line.is_empty() {
            continue;
        }
        let p = String::from_utf8_lossy(line).into_owned();
        if seen.insert(p.to_ascii_lowercase()) {
            out.push(p);
        }
    }
    // 排序键只算一次（`sort_by_cached_key`）。用 `sort_by_key` 的话每次比较都要
    // 小写化分配一个 String：十七万条就是三百多万次分配，而这一句只是给
    // 「重建全部」排个执行顺序。
    out.sort_by_cached_key(|p| p.to_ascii_lowercase());
    out
}
