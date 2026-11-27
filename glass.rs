//! 悬浮玻璃：四扇窗共用的浮层画法。
#![allow(unsafe_op_in_unsafe_fn)]
//! 一块玻璃 = 底下那层先糊一次 + 半透明的底 + 一圈发丝边 + 往下降一点的落地影。
//! 模糊 GDI 没有现成的高斯：先把底图缩到 1/4（缩小本身就是一次加权平均），
//! 再在缩略图上用滑动窗口盒模糊来回三遍（三遍盒 ≈ 高斯），最后半色调放大回来。
//! 出的是稿子 backdrop-filter 那种没有轮廓的色晕，不是看得清底下的半透明。
//! 底色调 alpha 铺色：源图取 1×1 纯色，靠 AlphaBlend 拉伸铺满，四角由裁剪区收圆。
//! 颜色一律由调用方从皮肤推（theme::mix），这里不写死任何 RGB。

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::OnceLock;

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, AlphaBlend, BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
    BLENDFUNCTION, BitBlt, COLORONCOLOR, ClientToScreen, CreateCompatibleDC, CreateDIBSection,
    CreateRectRgn, CreateSolidBrush, DIB_RGB_COLORS, DeleteDC, DeleteObject, ExtSelectClipRgn,
    FillRect, GdiFlush, GetClipRgn, GetObjectW, HALFTONE, HBITMAP, HBRUSH, HDC, HFONT, HGDIOBJ,
    HRGN, RGN_AND, RestoreDC, SRCCOPY, SaveDC, SelectClipRgn, SelectObject, SetBrushOrgEx,
    SetStretchBltMode, SetViewportOrgEx, StretchBlt,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD, REG_VALUE_TYPE, RegCloseKey, RegOpenKeyExW,
    RegQueryValueExW,
};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
use windows::core::PCWSTR;

use crate::ui::palette::SkinRoles;

use crate::theme::cref;
use crate::ui::tokens::{Space, Tokens};

/// 一块玻璃的配方。alpha 是底的不透明度（0–255，255 就是实心板）；
/// lift 是落地影往下降的像素数，0 就是不投影；
/// blur 是透过去的那层底要糊到多大一块（物理像素），0 = 不糊。
#[derive(Clone, Copy)]
pub struct Pane {
    pub tint: u32,
    pub alpha: u8,
    pub radius: i32,
    pub edge: u32,
    pub lift: i32,
    pub blur: i32,
}

thread_local! {
    /// 悬停帧的"只画元素"开关。为真时，所有栏面/浮片/糊影/色纱的入口一律直接返回，
    /// 一个像素都不合成——栏面已经从成品底图 `base` 拷回来了，这一帧只在其上画图标、
    /// 文字这些元素自身的内容（他 2026-11-07 定的架构）。只由主窗的帧循环在
    /// 面板那一段前后打开/关闭，其余时刻恒为 false。
    static MUTED: Cell<bool> = const { Cell::new(false) };
    /// 主窗四栏的落地影已经在列表之前单独落笔。栏本体这一段只画面和内容，
    /// 所有 `shadow_clip` 调用统一跳过，避免同一圈影在列表上面再出现一次。
    static SHADOW_MUTED: Cell<bool> = const { Cell::new(false) };
}

/// 打开/关闭"悬停帧只画元素"这一档。成对调用，帧开始处再兜底关一次。
pub fn mute(on: bool) {
    MUTED.with(|c| c.set(on));
}

fn muted() -> bool {
    MUTED.with(|c| c.get())
}

/// 只静音落地影，不静音栏面、描边或通用混合。主窗按"阴影 → 列表 → 栏本体"
/// 分层时使用；作用域限栏本体绘制段，弹层、对话框、气泡和提示语不受影响。
pub fn mute_shadow(on: bool) {
    SHADOW_MUTED.with(|c| c.set(on));
}

fn shadow_muted() -> bool {
    SHADOW_MUTED.with(|c| c.get())
}

/// 正文那一块：窗口边往里让一条缝，浮片都按它摆。
pub fn body(rc: &RECT, k: f64) -> RECT {
    let m = Tokens::new(k).space(Space::Md);
    RECT {
        left: rc.left + m,
        top: rc.top + m,
        right: (rc.right - m).max(rc.left + m + 1),
        bottom: (rc.bottom - m).max(rc.top + m + 1),
    }
}

/// 顶上那条玻璃的整条矩形。
pub fn pill(rc: &RECT, k: f64) -> RECT {
    let b = body(rc, k);
    RECT {
        left: b.left,
        top: b.top,
        right: b.right,
        bottom: b.top + Tokens::new(k).bar_h(),
    }
}

/// 玻璃版的四支角色色。稿子里这四支是**分档**的：墙最深，卡片和模块比墙亮一档，
/// 模块框又比模块底亮一档。这里把档位钉死（相邻两支至少差 8% 字色），
/// 免得出现一堆"看着差不多"的颜色分不清谁是谁。
/// 全部从皮肤派生：换皮肤跟着换，主色一律用皮肤自己的 acc。
pub struct Pal {
    /// 列表地面 #0b0d10
    pub wall: u32,
    /// 墙左上那团淡光 #141821（稿子 radial-gradient 的中心色）
    pub wall_glow: u32,
    /// 缩略图卡片底 #15181d
    pub card: u32,
    /// 浮片本体 #14181e（稿子 rgba(20,24,30)）
    pub pane: u32,
    /// 展开态/浮出面板的本体 #101318（稿子 rgba(16,19,24)）
    pub pane_solid: u32,
    /// 边框色：全软件唯一一支（板块、卡片、卡片悬停的描边都是它），问 `BorderRole::Control`。
    /// 原来这里另有"卡片静止边 6%"与"卡片悬停边 22%"两档，2026-11-06 他要求边框独立成一支色，
    /// 那两档就并回来了；悬停的反馈改由底色那一档给。
    pub edge: u32,
    /// 选中框：稿子的荧光绿，2px
    pub sel: u32,
    /// 字：正文 / 次文 / 微次 / 灰显（主色底上的字不在这里，走 `Skin::acc_ink` 那一档）
    pub ink: u32,
    pub ink2: u32,
    pub ink3: u32,
    pub ink4: u32,
    /// 这一支皮肤唯一的掺色基准（深底=往白掺，浅底=往黑掺）。阶梯一律经 [`Pal::tint`] 取，
    /// 一个皮肤不允许出现第二支掺色。
    pub mix_with: u32,
}

/// 玻璃那一层的配色**全部从皮肤基准现算**。
///
/// 以前这十二支色钉死在函数里（入参干脆叫 `_skin`，看都不看），换皮肤只换字和图标，
/// 等于皮肤管不到界面底色——皮肤的地基是空的。现在墙、浮片、卡片、选中框、字
/// 一律由 `Skin` 推出来，换主题色时选中框自动跟着变。
pub fn pal(skin: &crate::theme::Skin) -> Pal {
    use crate::ui::palette::{AccentRole, BorderRole, SkinRoles, TextRole};
    // 唯一一支掺色基准：深底掺白、浅底掺黑，一支皮肤里不会两头都用。
    let lift = skin.mix_with();
    // 边框色全场只有这一支：板块、卡片、卡片悬停的描边一律问同一个角色，
    // 不再各自往 chrome/pane 掺 lift（那等于三支没人管的边色，2026-11-06 他点名独立出来）。
    let bd = skin.border(BorderRole::Control);
    Pal {
        wall: skin.win,
        // 墙左上那团淡光：稿子里比浮片只蓝 3/255，肉眼分不出，并入浮片那一档
        wall_glow: skin.chrome,
        card: skin.pane,
        pane: skin.chrome,
        pane_solid: skin.popup,
        edge: bd,
        sel: skin.accent(AccentRole::Base),
        ink: skin.text(TextRole::Primary),
        ink2: skin.text(TextRole::Secondary),
        ink3: skin.text(TextRole::Disabled),
        // 第四档字色 = 皮肤禁用档（原来读 `visual().ink_off()`，那是第二来源，
        // 改皮肤 `off` 键时这一处不会跟着变）。
        ink4: skin.text(TextRole::Disabled),
        // 这一支皮肤**唯一**的掺色基准。窗口要"比这块底亮一档"就问 `Pal::tint`，
        // 不许再就地写 `mix(底, 0xffffff, x)`——那等于给一个皮肤开第二支掺色。
        mix_with: lift,
    }
}

impl Pal {
    /// 往 `base` 那一块底掺一档本皮肤的基准色。描边、分隔线、勾选框底这类
    /// "比底亮一点"的地方全走这里；深浅只由 `step` 决定，掺哪一支由皮肤定。
    pub fn tint(&self, base: u32, step: f64) -> u32 {
        crate::ui::palette::mix_onto(self.mix_with, base, step)
    }
}

/// 玻璃上不再有四档浓淡。
///
/// 2026-11-01 他拍板"直接把底图拿来模糊就行了，不用加深也不要变浅"，于是原来那四档
/// （顶条 62% / 底栏 66% / 详情栏 86% / 展开态 92%）全部归零，玻璃本体就只剩底下那层糊影，
/// 面板的边界靠发丝边 + 落地影撑着。四支恒为 0 的字段就是四个没人读的档位，
/// 现在删掉；左栏摊开时在那两档之间连续取值的插值也一并删（他确认从来没有要求过"摊开变实"）。
/// "能透出多少"归注册表那个模糊半径（`blur_px`），要往玻璃上压色归 `glass_dark` / `glass_tint`。

/// 全程序磨砂浓度的**唯一来源**：顶条、底坞、左右两栏、目录树、右键菜单、弹出菜单——
/// 凡是要糊的地方一律调这个，谁都不许再自己写一个数（以前左栏 44、面板 96、菜单 88，
/// 调一个地方要看三处）。数值是设计像素，这里乘 k 成物理像素；0 就是不糊。
/// 注册表 Software\Xsee\UI\Glass 下的 `blur`（DWORD），启动后第一次用到时读一次，
/// 之后全进程共用（和界面上别的摆位数一个口径：改完重开程序才生效）。不写就是 44。
pub fn blur_px(k: f64) -> i32 {
    (tuned_blur() as f64 * k).round() as i32
}

fn tuned_blur() -> u32 {
    static V: OnceLock<u32> = OnceLock::new();
    *V.get_or_init(|| unsafe {
        // 注册表没写时用皮肤键 `sf.blur_radius` 的默认值（44）。
        reg_blur(crate::theme::visual().blur_radius().min(400.0).round() as u32)
    })
}

unsafe fn reg_blur(def: u32) -> u32 {
    let key: Vec<u16> = "Software\\Xsee\\UI\\Glass"
        .encode_utf16()
        .chain([0])
        .collect();
    let mut hk = HKEY::default();
    if RegOpenKeyExW(
        HKEY_CURRENT_USER,
        PCWSTR(key.as_ptr()),
        None,
        KEY_READ,
        &mut hk,
    )
    .0 != 0
    {
        return def;
    }
    let name: Vec<u16> = "blur".encode_utf16().chain([0]).collect();
    let mut data = [0u8; 4];
    let mut cb = data.len() as u32;
    let mut kind = REG_VALUE_TYPE(0);
    let e = RegQueryValueExW(
        hk,
        PCWSTR(name.as_ptr()),
        None,
        Some(&mut kind),
        Some(data.as_mut_ptr()),
        Some(&mut cb),
    );
    let _ = RegCloseKey(hk);
    if e.0 != 0 || kind != REG_DWORD || cb != 4 {
        def
    } else {
        u32::from_ne_bytes(data).min(400)
    }
}

/// 一块玻璃的配方：底色、浓淡、发丝边、落地影、模糊半径，五项都从本皮肤现算。
///
/// 底色与浓淡**只走** [`surf_tint`] / [`surf_alpha`] 两支——全场所有"面"
/// （四栏、对话框、各种菜单、气泡、提示条、参考图窗弹层）都从这里取，
/// 任何调用点都不许再自己读 `sf.tint` / `sf.opacity` 或另写一个 alpha 算式。
pub fn of(skin: &crate::theme::Skin, k: f64) -> Pane {
    of_c(skin, false, k)
}

/// 展开态那一档（左栏摊开、浮出的目录树、详情栏）。本体色比浮片更深一档，字才读得清；
/// 浓淡与横条档**同一个数**，不再各挑一档。
pub fn of_solid(skin: &crate::theme::Skin, k: f64) -> Pane {
    of_c(skin, true, k)
}

/// **全场唯一的"面"取色口**。`solid` 选哪一档底：`false` = 浮片档（`Pal::pane`），
/// `true` = 展开态/实底档（`Pal::pane_solid`）。皮肤写了 `sf.tint` 就顶掉这两档。
///
/// 凡是要画"一层界面表面"的地方——四栏、对话框壳、下拉/右键菜单、气泡、提示条、
/// 参考图窗的弹层——都从这里拿色，不许自己读 `sf.tint`。
pub fn surf_tint(skin: &crate::theme::Skin, solid: bool) -> u32 {
    let v = crate::theme::visual();
    if v.tint() != 0 {
        return v.tint();
    }
    let p = pal(skin);
    if solid { p.pane_solid } else { p.pane }
}

/// 面的浓淡（0..=255），唯一来源 `sf.opacity`。
/// 0 = 这一层不铺（只剩发丝边和影）；255 = 实底；中间 = 按它叠在底下那层上。
///
/// 不经过 [`Pane`] 的绘制路径（像素后端、预乘位图、对比度计算）要浓淡就问这一支，
/// 不许再把 `visual().opacity()` 乘 255 抄一遍。
pub fn surf_alpha() -> u8 {
    (crate::theme::visual().opacity().clamp(0.0, 1.0) * 255.0).round() as u8
}

/// 面按当前浓淡压到地面色上的**预合成色**：给"只能填一块实色"的地方用
/// （像素后端的整块铺底、分隔线的对比度计算、纯色后备位图）。
pub fn surf_flat(skin: &crate::theme::Skin, solid: bool) -> u32 {
    crate::theme::mix(
        pal(skin).wall,
        surf_tint(skin, solid),
        surf_alpha() as f64 / 255.0,
    )
}

fn of_c(skin: &crate::theme::Skin, solid: bool, k: f64) -> Pane {
    let p = pal(skin);
    // 栏面就是那一层磨玻璃：颜色与浓淡都只走上面那两支（`sf.tint` / `sf.opacity`）。
    // 1 → alpha 255 铺实底；中间档 → 按 alpha 叠在墙上；0 → 这层不铺（露出背景），
    // 但发丝边和落地影照旧留着，栏不会整片消失。
    let tint = surf_tint(skin, solid);
    let alpha = surf_alpha();
    Pane {
        tint,
        alpha,
        radius: Tokens::new(k).radius_of(),
        // 边色只有那一支：板块、卡片、弹层都问 `Pal::edge`，皮肤文件里不再写死。
        edge: p.edge,
        lift: lift_px(k),
        // 浓度全走 `blur_px`（注册表 `blur` 现调现看），这里不再写死数字。
        blur: blur_px(k),
    }
}

/// 落地影的统一口径（左栏那一档）：桌面四周所有浮片都照这个数投影，
/// 任何调用点都不许再自己写一个下沉量。改这里就是全场一起改。
pub fn lift_px(k: f64) -> i32 {
    (crate::theme::visual().shadow_dy() * k).round() as i32
}

/// 落地影往本体外扩了多少像素（四周一样多）：3σ 那圈模糊 + 下沉量。
/// 只有一处要用它——浮层被拖动时算脏区：脏区不按这个数四周都留一圈，
/// 旧影就会在没留的那一侧留下一条刷不到的边。
pub fn shadow_reach(k: f64) -> i32 {
    shadow_pad(k) + lift_px(k)
}

/// 影位图往本体外留几像素。**必须是 4σ，不是 3σ**：模糊是三遍盒模糊，在 1/4
/// 分辨率上做（`rb = round(σk/4)`），放大 4 倍后的实际支撑 = 3·rb·4，再叠上
/// 取整和 HALFTONE 放大的半像素误差，正好顶到 3σ 那一圈。留 3σ 时位图边界上
/// 还有 alpha 11~20 的余量，`StretchBlt` 把它拉成一条**直的硬边**——就是窗口
/// 外面那圈"方块"（他 2026-11-10 报的）。留 4σ 后边界 alpha 归零，影才真正
/// 在四边散开。
fn shadow_pad(k: f64) -> i32 {
    (4.0 * crate::theme::visual().blur_sigma() * k).ceil() as i32
}

/// 只投影、不画本体。给那些本体走的是别的路径（圆角裁剪、磨砂菜单、缓存位图、
/// 烘好的糊影）却同样要落地影的面板用——这样"有没有影"不再取决于谁走了哪条画法。
/// 影比本体宽，所以要在面板自己的裁剪区**之外**调。
pub unsafe fn drop_shadow(hdc: HDC, r: &RECT, radius: i32, k: f64) {
    if muted() {
        return;
    }
    let p = Pane {
        tint: 0,
        alpha: 0,
        radius: radius.max(1),
        edge: 0,
        lift: lift_px(k),
        blur: 0,
    };
    shadow(hdc, r, &p);
}

thread_local! {
    /// 1×1 的纯色源图按颜色存着反复用。每次现建一张 DIB 是几微秒，
    /// 一帧十几块面板就是几十微秒的白扔。
    static PIXMAP: RefCell<HashMap<u32, HBITMAP>> = RefCell::new(HashMap::new());
    static BRUSHES: RefCell<HashMap<u32, HBRUSH>> = RefCell::new(HashMap::new());
    /// 渐变带按目标尺寸存：同一帧里几十张卡片的宽高都一样，建一次用几十次。
    static FADES: RefCell<HashMap<(i32, i32, u32, u8, u8), HBITMAP>> =
        RefCell::new(HashMap::new());
    /// 墙面上那团椭圆淡光：规格化 512×512 一张，按 (色, 圆心位, 散到哪) 存。
    static GLOWS: RefCell<HashMap<(u32, i32, i32), HBITMAP>> =
        RefCell::new(HashMap::new());
    /// 卡片落地影按 (卡宽, 卡高, 圆角, 下沉量) 存一张预乘黑的影。
    static CASTS: RefCell<HashMap<(i32, i32, i32, i32), HBITMAP>> =
        RefCell::new(HashMap::new());
    /// 面板的玻璃底按 (位置, 尺寸, 这一套玻璃参数, 墙的代号) 存一张烘好的底。
    static PANES: RefCell<HashMap<(i32, i32, i32, i32, u32, u8, i32, u32, i32, i32, i32, u64), HBITMAP>> =
        RefCell::new(HashMap::new());
}

unsafe fn brush(c: u32) -> HBRUSH {
    BRUSHES.with(|m| {
        let mut m = m.borrow_mut();
        if m.len() >= 512 {
            for (_, b) in m.drain() {
                let _ = DeleteObject(HGDIOBJ(b.0));
            }
        }
        *m.entry(c).or_insert_with(|| CreateSolidBrush(cref(c)))
    })
}

unsafe fn pixel(c: u32) -> Option<HBITMAP> {
    PIXMAP.with(|m| {
        let mut m = m.borrow_mut();
        if let Some(b) = m.get(&c) {
            return Some(*b);
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: 1,
                biHeight: -1,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let Ok(dib) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            return None;
        };
        let src = CreateCompatibleDC(None);
        let old = SelectObject(src, HGDIOBJ(dib.0));
        let one = RECT {
            left: 0,
            top: 0,
            right: 1,
            bottom: 1,
        };
        let _ = FillRect(src, &one, brush(c));
        SelectObject(src, old);
        let _ = DeleteDC(src);
        m.insert(c, dib);
        Some(dib)
    })
}

/// 往目标面上铺一层常量 alpha 的纯色。不裁剪，圆角由调用方夹好裁剪区。
/// 把纯色 `c` 按 `alpha` 混到目标上（AlphaBlend，源是一枚 1×1 的常量色）。
/// 不裁圆角、不留边：外面已经有裁剪的调用点直接用，没裁的自己在外面收。
pub unsafe fn blend(hdc: HDC, r: &RECT, c: u32, alpha: u8) {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || h <= 0 || alpha == 0 {
        return;
    }
    let Some(dib) = pixel(c) else { return };
    let src = CreateCompatibleDC(Some(hdc));
    let old = SelectObject(src, HGDIOBJ(dib.0));
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: alpha,
        AlphaFormat: 0,
    };
    let _ = AlphaBlend(hdc, r.left, r.top, w, h, src, 0, 0, 1, 1, bf);
    SelectObject(src, old);
    let _ = DeleteDC(src);
}

// 覆盖率蒙版缓存：键 = (宽, 高, 上半径, 下半径)。半径与矩形不变就复用，
// 不重复做弧上的采样；缓存按需清空，最多留 192 块。
thread_local! {
    static COV_CACHE: RefCell<HashMap<(i32, i32, i32, i32), Rc<Vec<u8>>>> =
        RefCell::new(HashMap::new());
    static RING_CACHE: RefCell<HashMap<(i32, i32, i32, i32), Rc<Vec<u8>>>> =
        RefCell::new(HashMap::new());
    static COV_HITS: Cell<usize> = Cell::new(0);
    static COV_MISSES: Cell<usize> = Cell::new(0);
}

const COV_CACHE_MAX: usize = 192;

/// 圆角矩形在整块区域里的覆盖率（0–255）。等半径走 `rr_cov`（和像素后端同一支），
/// 上下半径不同时才回落到逐行 3×3。结果进 `COV_CACHE`。
pub fn cov_mask(w: i32, h: i32, ra: i32, rb: i32) -> Rc<Vec<u8>> {
    if w <= 0 || h <= 0 {
        return Rc::new(Vec::new());
    }
    let key = (w, h, ra, rb);
    if let Some(m) = COV_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        COV_HITS.with(|n| n.set(n.get() + 1));
        return m;
    }
    COV_MISSES.with(|n| n.set(n.get() + 1));
    let cap = w.min(h) / 2;
    let ra = ra.clamp(0, cap);
    let rb = rb.clamp(0, cap);
    let mut v = vec![0u8; (w * h) as usize];
    if ra == rb {
        let rf = ra as f64;
        for y in 0..h {
            for x in 0..w {
                v[(y * w + x) as usize] =
                    (rr_cov(x as f64, y as f64, w as f64, h as f64, rf) * 255.0).round() as u8;
            }
        }
    } else {
        // 上下圆角不同（只有少数渐变面板）：沿用原来的逐行 3×3 子采样。
        for y in 0..h {
            let (rad, cy) = if y < ra {
                (ra, ra as f32)
            } else if y >= h - rb {
                (rb, (h - rb) as f32)
            } else {
                (0, 0.0)
            };
            let rf = rad as f32;
            let xr = (w - rad) as f32;
            let r2 = rf * rf;
            for x in 0..w {
                let al = match if x < rad {
                    Some(rf)
                } else if x >= w - rad {
                    Some(xr)
                } else {
                    None
                } {
                    Some(cx) => {
                        let mut n = 0u32;
                        for j in 0..3 {
                            let sy = y as f32 + (j as f32 + 0.5) / 3.0 - cy;
                            for i in 0..3 {
                                let sx = x as f32 + (i as f32 + 0.5) / 3.0 - cx;
                                if sx * sx + sy * sy <= r2 {
                                    n += 1;
                                }
                            }
                        }
                        (n * 255 / 9) as u8
                    }
                    _ => 255,
                };
                v[(y * w + x) as usize] = al;
            }
        }
    }
    let m = Rc::new(v);
    COV_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() >= COV_CACHE_MAX {
            c.clear();
        }
        c.insert(key, m.clone());
    });
    m
}

/// 1px（或 `width` 像素）圆角描边的覆盖率：外圈减内圈。
pub(crate) fn ring_mask(w: i32, h: i32, rad: i32, width: i32) -> Rc<Vec<u8>> {
    let key = (w, h, rad, width);
    if let Some(m) = RING_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return m;
    }
    let outer = cov_mask(w, h, rad, rad);
    let wi = w - width * 2;
    let hi = h - width * 2;
    let inner =
        (wi > 0 && hi > 0).then(|| cov_mask(wi, hi, (rad - width).max(0), (rad - width).max(0)));
    let mut v = vec![0u8; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let o = outer[(y * w + x) as usize] as u32;
            let i = match &inner {
                Some(m) if x >= width && y >= width && x < w - width && y < h - width => {
                    m[((y - width) * wi + (x - width)) as usize] as u32
                }
                _ => 0,
            };
            v[(y * w + x) as usize] = o.saturating_sub(i) as u8;
        }
    }
    let m = Rc::new(v);
    RING_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() >= COV_CACHE_MAX {
            c.clear();
        }
        c.insert(key, m.clone());
    });
    m
}

#[cfg(test)]
pub(crate) fn cov_cache_stats() -> (usize, usize) {
    (COV_HITS.with(|n| n.get()), COV_MISSES.with(|n| n.get()))
}

#[cfg(test)]
pub(crate) fn cov_cache_clear() {
    COV_CACHE.with(|c| c.borrow_mut().clear());
    RING_CACHE.with(|c| c.borrow_mut().clear());
}

/// 把一张覆盖率蒙版按 `c`/`alpha` 展开成预乘位图再 `AlphaBlend`。
unsafe fn blit_cov(hdc: HDC, r: &RECT, w: i32, h: i32, c: u32, alpha: u8, mask: &[u8]) {
    blit_mask(hdc, r, w, h, c, alpha, mask, false);
}

/// `blit_cov` 的底层：`invert` 为真时按 `255 - mask` 铺——圆角外补底（`round_off`）用。
unsafe fn blit_mask(
    hdc: HDC,
    r: &RECT,
    w: i32,
    h: i32,
    c: u32,
    alpha: u8,
    mask: &[u8],
    invert: bool,
) {
    if w <= 0 || h <= 0 || alpha == 0 || mask.len() < (w * h) as usize {
        return;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let Ok(dib) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
        return;
    };
    let src = CreateCompatibleDC(Some(hdc));
    let old = SelectObject(src, HGDIOBJ(dib.0));
    let px = bits as *mut u32;
    let (cr, cg, cb) = (
        ((c >> 16) & 0xff) as u32,
        ((c >> 8) & 0xff) as u32,
        (c & 0xff) as u32,
    );
    let a0 = alpha as u32;
    for i in 0..(w * h) as usize {
        let m = if invert {
            255 - mask[i] as u32
        } else {
            mask[i] as u32
        };
        let al = m * a0 / 255;
        *px.add(i) =
            (al << 24) | ((cr * al / 255) << 16) | ((cg * al / 255) << 8) | (cb * al / 255);
    }
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    // 门禁放行：逐像素 blit 带 alpha 的源图，不是往玻璃上压半透明；合成口径仍只有 glass 一处
    let _ = AlphaBlend(hdc, r.left, r.top, w, h, src, 0, 0, w, h, bf);
    SelectObject(src, old);
    let _ = DeleteObject(HGDIOBJ(dib.0));
    let _ = DeleteDC(src);
}

/// 把一块矩形内容先画进离屏 32bpp 面，再按覆盖率把圆角合成回目标。
///
/// 这是"圆角一律不许靠区域裁剪"的唯一实现。`CreateRoundRectRgn` 是 1-bit 掩码，
/// 弧上只能一格一格地开关，125% / 150% 下尤其明显；这里读 `cov_mask` 的 0–255
/// 过渡，预乘后 AlphaBlend，边上就是亚像素灰阶。
///
/// `m` 是给模糊多留的邻居宽度：离屏面比 `r` 四周各多 `m`（多抄一圈底图，不是裁剪），
/// `blur()` 才能像在整窗上那样往外采样。`draw` 里的坐标仍是窗口坐标——离屏 DC 的
/// 视口原点被折回 `(0,0)`，所以所有现有画法一行都不用改。
///
/// 返回 `false` 只在离屏面建不出来时（内存吃紧），调用方自己决定退化怎么画。
/// 离屏那一层：预乘过的成品面。`bmp` 的左上角对应窗口坐标 `(x0, y0)`，
/// 有效本体在 `(m, m)` 起的 `rw×rh` 那一块（外面一圈 alpha=0，只给模糊当邻居）。
struct Layer {
    bmp: HBITMAP,
    w: i32,
    h: i32,
    m: i32,
}

/// 把一层离屏面按覆盖率预乘好，留着不删。`round_layer` 与面缓存共用这一份。
unsafe fn round_layer_bmp<F: FnOnce(HDC)>(
    hdc: HDC,
    r: &RECT,
    rad: i32,
    m: i32,
    draw: F,
) -> Option<Layer> {
    let (rw, rh) = (r.right - r.left, r.bottom - r.top);
    if rw <= 1 || rh <= 1 {
        return None;
    }
    let m = m.max(0).min(neighbor(m, r));
    let (w, h) = (rw + m * 2, rh + m * 2);
    let (x0, y0) = (r.left - m, r.top - m);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let Ok(dib) = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
        return None;
    };
    if bits.is_null() {
        let _ = DeleteObject(HGDIOBJ(dib.0));
        return None;
    }
    let mem = CreateCompatibleDC(Some(hdc));
    let old = SelectObject(mem, HGDIOBJ(dib.0));
    // 窗口坐标 → 离屏设备坐标：逻辑 (x0,y0) 落在离屏面左上角 (0,0)。
    let ok = SetViewportOrgEx(mem, -x0, -y0, None).as_bool();
    if !ok {
        SelectObject(mem, old);
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteDC(mem);
        return None;
    }
    let _ = SetStretchBltMode(mem, HALFTONE);
    let _ = SetBrushOrgEx(mem, 0, 0, None);
    // 先把背景（含外扩那一圈）抄进来：它既是模糊的邻居，也是圆角以外的底。
    // 抄不动（面板有一截在客户区外）就整条放弃，让调用方走目标 DC 上的直画路径，
    // 绝不能拿一张全黑的离屏面去贴。
    if BitBlt(mem, x0, y0, w, h, Some(hdc), x0, y0, SRCCOPY).is_err() {
        SelectObject(mem, old);
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteDC(mem);
        return None;
    }
    let prev = bounds();
    set_bounds(RECT {
        left: x0,
        top: y0,
        right: x0 + w,
        bottom: y0 + h,
    });
    draw(mem);
    set_bounds(prev);
    // 覆盖率折进 alpha（预乘）：r 以内按蒙版，外扩那一圈 alpha = 0。
    let cov = cov_mask(rw, rh, rad.max(0), rad.max(0));
    let px = bits as *mut u32;
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) as usize;
            let a = if x >= m && y >= m && x < m + rw && y < m + rh {
                cov[((y - m) * rw + (x - m)) as usize] as u32
            } else {
                0
            };
            let v = *px.add(i);
            *px.add(i) = (a << 24)
                | ((((v >> 16) & 0xff) * a / 255) << 16)
                | ((((v >> 8) & 0xff) * a / 255) << 8)
                | ((v & 0xff) * a / 255);
        }
    }
    SelectObject(mem, old);
    let _ = DeleteDC(mem);
    Some(Layer {
        bmp: dib,
        w,
        h,
        m,
    })
}

/// 把预乘好的一层贴回窗口坐标 `r`。像素和 `round_layer_bmp` 里原来那一步完全一样。
unsafe fn blit_face(hdc: HDC, r: &RECT, bmp: HBITMAP, m: i32) {
    let (rw, rh) = (r.right - r.left, r.bottom - r.top);
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let mem = CreateCompatibleDC(Some(hdc));
    let old = SelectObject(mem, HGDIOBJ(bmp.0));
    let _ = AlphaBlend(hdc, r.left, r.top, rw, rh, mem, m, m, rw, rh, bf);
    SelectObject(mem, old);
    let _ = DeleteDC(mem);
}

unsafe fn blit_layer(hdc: HDC, r: &RECT, l: &Layer) {
    blit_face(hdc, r, l.bmp, l.m);
}

unsafe fn round_layer<F: FnOnce(HDC)>(hdc: HDC, r: &RECT, rad: i32, m: i32, draw: F) -> bool {
    match round_layer_bmp(hdc, r, rad, m, draw) {
        Some(l) => {
            blit_layer(hdc, r, &l);
            let _ = DeleteObject(HGDIOBJ(l.bmp.0));
            true
        }
        None => false,
    }
}

// ── 面板成品面缓存 ────────────────────────────────────────────────────────
//
// 一块栏面每帧重算的其实是同一张图：底图没变、几何没变，糊影/色纱/圆角预乘
// 出来的像素就一模一样。这里把 `round_layer_bmp` 的成品（预乘好的不透明面）
// 留下来，下一帧直接 AlphaBlend 上去，省掉抄底、缩小、三遍盒模糊、逐像素预乘。
//
// 过期判据由调用方给的 `bg` 令牌负责：令牌里必须已经摞进墙/底图版本、皮肤、
// 目录/缩略图/滚动/指针这些会让面板底下像素变化的项——宁可多失效一次，也绝不
// 拿旧背景贴出新色块。`XSEE_FACE_CACHE=0` 可整条关掉做 A/B。

const FACE_SLOTS: usize = 8;
const FACE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq)]
struct PanelKey {
    l: i32,
    t: i32,
    w: i32,
    h: i32,
    radius: i32,
    tint: u32,
    alpha: u8,
    blur: i32,
    bg: u64,
    src: u64,
}

struct PanelSlot {
    key: PanelKey,
    bmp: HBITMAP,
    m: i32,
    used: u64,
}

thread_local! {
    static PANE_FACES: RefCell<Vec<PanelSlot>> = const { RefCell::new(Vec::new()) };
    static PANE_TICK: Cell<u64> = const { Cell::new(0) };
}

fn face_cached() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| match std::env::var("XSEE_FACE_CACHE") {
        Ok(v) => v != "0",
        Err(_) => true,
    })
}

/// 换皮肤、换底图、改窗口大小这类会让**所有**缓存面失效的事，直接整批放掉。
pub fn face_cache_drop() {
    PANE_FACES.with(|c| {
        let mut v = c.borrow_mut();
        for s in v.drain(..) {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(s.bmp.0));
            }
        }
    });
}

fn face_tick() -> u64 {
    PANE_TICK.with(|c| {
        let n = c.get().wrapping_add(1);
        c.set(n);
        n
    })
}

unsafe fn face_hit(k: &PanelKey) -> Option<(HBITMAP, i32)> {
    if !face_cached() {
        return None;
    }
    let stamp = face_tick();
    PANE_FACES.with(|c| {
        let mut v = c.borrow_mut();
        if let Some(s) = v.iter_mut().find(|s| s.key == *k) {
            s.used = stamp;
            return Some((s.bmp, s.m));
        }
        None
    })
}

unsafe fn face_put(k: PanelKey, l: &Layer) -> bool {
    if !face_cached() {
        return false;
    }
    let bytes = (l.w.max(1) as usize) * (l.h.max(1) as usize) * 4;
    if bytes > FACE_BYTES {
        return false;
    }
    let stamp = face_tick();
    PANE_FACES.with(|c| {
        let mut v = c.borrow_mut();
        let live = |v: &Vec<PanelSlot>| -> usize {
            v.iter()
                .map(|s| {
                    let w = (s.key.w + s.m * 2).max(1) as usize;
                    let h = (s.key.h + s.m * 2).max(1) as usize;
                    w * h * 4
                })
                .sum()
        };
        while !v.is_empty() && (v.len() >= FACE_SLOTS || live(&v) + bytes > FACE_BYTES) {
            let i = v
                .iter()
                .enumerate()
                .min_by_key(|(_, s)| s.used)
                .map(|(i, _)| i)
                .unwrap_or(0);
            let s = v.remove(i);
            unsafe {
                let _ = DeleteObject(HGDIOBJ(s.bmp.0));
            }
        }
        v.push(PanelSlot {
            key: k,
            bmp: l.bmp,
            m: l.m,
            used: stamp,
        });
        true
    })
}

/// 一块"圆角作用域"：开的时候存一份底图，收的时候按覆盖率把圆角外还原。
///
/// 给那些"先按方格子画内容、靠裁剪收圆角"的调用点用（卡片、行、缩略图、气泡……）。
/// 以前它们用 `CreateRoundRectRgn + SelectClipRgn`，裁剪区是 1-bit 掩码，弧上只有
/// 开关两档；这里只把裁剪收成矩形（防内容溢出），圆角交给 `cov_mask` 的 255 档过渡。
/// 存底图是为了把圆角外还原成原来的底（压在缩略图墙上时不能拿一个背景色去补角）。
pub struct RoundScope {
    prev: Option<HRGN>,
    mem: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    r: RECT,
    /// 上 / 下两角的圆角半径。相等时就是普通四角圆；只有下角要收时传 `(0, rad)`。
    /// 分开存是为了让「内栏下边两角」这类只收半边的调用点也能走覆盖率这一支。
    ra: i32,
    rb: i32,
    /// 底图抄到了没有；抄不到就只还原裁剪，不要拿黑面去盖。
    painted: bool,
    /// 这块的离屏面是从池里借的：round_end 还池不销毁。池命中时零分配。
    pooled: bool,
}

thread_local! {
    /// 圆角作用域的离屏面池：一屏几十张卡全是同一尺寸，每圈 CreateDIBSection
    /// （~176KB 分配）+ CreateCompatibleDC + DeleteObject/DeleteDC 是纯浪费。
    /// 只留最近一块（嵌套的圆角作用域不走池，走原路新建，安全第一）。
    static ROUND_POOL: std::cell::RefCell<Option<(i32, i32, HDC, HBITMAP, *mut u32, bool)>>
        = const { std::cell::RefCell::new(None) };
}

/// 开一块圆角作用域。内部把这块底图抄进离屏面，并把裁剪区收成 `r` 的矩形。
/// 四角同半径；只收下角用 [`round_begin2`]。
pub unsafe fn round_begin(hdc: HDC, r: &RECT, rad: i32) -> RoundScope {
    round_begin2(hdc, r, rad, rad)
}

/// 同 [`round_begin`]，但上 / 下两角半径分开给：`ra=0, rb=rad` 就只收下边两角。
pub unsafe fn round_begin2(hdc: HDC, r: &RECT, ra: i32, rb: i32) -> RoundScope {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    // 旧裁剪先存着：GDI 的裁剪区没有栈。
    let keep = CreateRectRgn(0, 0, 0, 0);
    let had = GetClipRgn(hdc, keep) == 1;
    let prev = if had {
        Some(keep)
    } else {
        let _ = DeleteObject(HGDIOBJ(keep.0));
        None
    };
    let mut painted = false;
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let mut bmp = HBITMAP::default();
    let mut mem = HDC::default();
    let mut old = HGDIOBJ::default();
    let mut pooled = false;
    // 池里有同尺寸的闲置面就直接借：位图还挂在 DC 上，这里只抄底。
    let taken = ROUND_POOL.with(|c| {
        let mut slot = c.borrow_mut();
        match slot.as_mut() {
            Some((pw, ph, d, b, pbt, busy)) if *pw == w && *ph == h && !*busy => {
                *busy = true;
                Some((*d, *b, *pbt))
            }
            _ => None,
        }
    });
    if let Some((d, b, pbt)) = taken {
        mem = d;
        bmp = b;
        bits = pbt as *mut core::ffi::c_void;
        pooled = true;
        if w > 0 && h > 0 {
            painted = BitBlt(mem, 0, 0, w, h, Some(hdc), r.left, r.top, SRCCOPY).is_ok();
        }
    } else if w > 0 && h > 0 {
        mem = CreateCompatibleDC(Some(hdc));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        if let Ok(dib) = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            if !bits.is_null() {
                bmp = dib;
                old = SelectObject(mem, HGDIOBJ(bmp.0));
                painted = BitBlt(mem, 0, 0, w, h, Some(hdc), r.left, r.top, SRCCOPY).is_ok();
            } else {
                let _ = DeleteObject(HGDIOBJ(dib.0));
            }
        }
    }
    if bmp.is_invalid() {
        if !mem.is_invalid() {
            let _ = DeleteDC(mem);
        }
        mem = HDC::default();
    }
    // 只收成矩形：圆角由 `round_end` 的覆盖率负责，不再让 1-bit 区域决定弧线。
    let rect = CreateRectRgn(r.left, r.top, r.right, r.bottom);
    let _ = ExtSelectClipRgn(hdc, Some(rect), RGN_AND);
    let _ = DeleteObject(HGDIOBJ(rect.0));
    RoundScope {
        prev,
        mem,
        bmp,
        old,
        bits: bits as *mut u32,
        r: *r,
        ra,
        rb,
        painted,
        pooled,
    }
}

/// 收一块圆角作用域：恢复旧裁剪，再把圆角外按 `255 - cov` 用存下的底图还原。
pub unsafe fn round_end(hdc: HDC, sc: RoundScope) {
    match sc.prev {
        Some(r) => {
            let _ = SelectClipRgn(hdc, Some(r));
            let _ = DeleteObject(HGDIOBJ(r.0));
        }
        None => {
            let _ = SelectClipRgn(hdc, None);
        }
    }
    let (w, h) = (sc.r.right - sc.r.left, sc.r.bottom - sc.r.top);
    if sc.painted && !sc.bmp.is_invalid() && !sc.bits.is_null() && w > 0 && h > 0 {
        // 覆盖率只在有圆角的那两角 rr×rr 里小于 255：直边和中间全是全盖（还原 alpha=0，
        // 逐像素预乘了也是白写）。预乘和回写都只做需要收的那几角——一屏几十张卡每圈省下
        // 几万像素的无效循环，像素结果与整卡处理逐位一致。上/下半径分开后，只收下角的
        // 调用点上边两角 alpha 恒为 0，直接跳过。
        let cap = w.min(h) / 2;
        let ra = sc.ra.clamp(0, cap);
        let rb = sc.rb.clamp(0, cap);
        if ra > 0 || rb > 0 {
            let cov = cov_mask(w, h, ra, rb);
            let px = sc.bits;
            let premul = |cx: i32, cy: i32, rr: i32| {
                for y in cy..cy + rr {
                    for x in cx..cx + rr {
                        let i = (y * w + x) as usize;
                        let a = 255 - cov[i] as u32;
                        let v = *px.add(i);
                        *px.add(i) = if a == 0 {
                            0
                        } else {
                            (a << 24)
                                | ((((v >> 16) & 0xff) * a / 255) << 16)
                                | ((((v >> 8) & 0xff) * a / 255) << 8)
                                | ((v & 0xff) * a / 255)
                        };
                    }
                }
            };
            if ra > 0 {
                premul(0, 0, ra);
                premul(w - ra, 0, ra);
            }
            if rb > 0 {
                premul(0, h - rb, rb);
                premul(w - rb, h - rb, rb);
            }
            let bf = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let mut corner = |cx: i32, cy: i32, rr: i32| {
                let _ = AlphaBlend(
                    hdc,
                    sc.r.left + cx,
                    sc.r.top + cy,
                    rr,
                    rr,
                    sc.mem,
                    cx,
                    cy,
                    rr,
                    rr,
                    bf,
                );
            };
            if ra > 0 {
                corner(0, 0, ra);
                corner(w - ra, 0, ra);
            }
            if rb > 0 {
                corner(0, h - rb, rb);
                corner(w - rb, h - rb, rb);
            }
        }
    }
    if sc.pooled {
        // 还池：位图保持挂在 DC 上，下次同尺寸直接借。
        ROUND_POOL.with(|c| {
            let mut slot = c.borrow_mut();
            let mut reuse = false;
            if let Some((pw, ph, d, _b, _pbt, busy)) = slot.as_mut() {
                if *pw == w && *ph == h && d.0 == sc.mem.0 && *busy {
                    *busy = false;
                    reuse = true;
                }
            }
            if !reuse {
                // 尺寸变了或别的面占着：旧面销毁再换新面入池，别泄漏。
                if let Some((_, _, d, b, _, _)) = slot.take() {
                    if !b.is_invalid() {
                        let _ = DeleteObject(HGDIOBJ(b.0));
                    }
                    if !d.is_invalid() {
                        let _ = DeleteDC(d);
                    }
                }
                *slot = Some((w, h, sc.mem, sc.bmp, sc.bits, false));
            }
        });
    } else {
        if !sc.bmp.is_invalid() {
            SelectObject(sc.mem, sc.old);
            let _ = DeleteObject(HGDIOBJ(sc.bmp.0));
        }
        if !sc.mem.is_invalid() {
            let _ = DeleteDC(sc.mem);
        }
    }
}

/// 实心/半透明**圆角**填充，一支兼做两种 alpha。覆盖率蒙版按控件局部生成并缓存；
/// GDI 与像素后端（`paint_px` 的 `opaque`/`put_cov`）都读 `rr_cov`，同一份几何结果一致。
pub unsafe fn fill_round(hdc: HDC, r: &RECT, rad_top: i32, rad_bot: i32, c: u32, alpha: u8) {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || h <= 0 || alpha == 0 {
        return;
    }
    let ra = rad_top.min(w / 2).min(h / 2).max(0);
    let rb = rad_bot.min(w / 2).min(h / 2).max(0);
    // 半径太小时过渡带只有一两个像素，值不上这套开销，直接交给实色填充 / 常量混合。
    if ra <= 1 && rb <= 1 {
        if alpha == 255 {
            fill_rect(hdc, r, c);
        } else {
            blend(hdc, r, c, alpha);
        }
        return;
    }
    let mask = cov_mask(w, h, ra, rb);
    blit_cov(hdc, r, w, h, c, alpha, &mask);
}

/// 圆角**描边**：外圈减内圈的覆盖率，实色与 1px 都走这一支。
/// `width` 是整条笔宽（1px 边就传 1）；`alpha` 留给半透明焦点环。
pub unsafe fn stroke_round(hdc: HDC, r: &RECT, rad: i32, c: u32, width: i32, alpha: u8) {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || h <= 0 || alpha == 0 {
        return;
    }
    // 最小边 1px 的细条没有圆角立足之地（clamp 上界会算出 0），退化为实线/混合。
    // 顺带把「哪来的 1px」记一笔（只记第一次），坐标够反查调用方。
    if w.min(h) <= 1 {
        static FIRST: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        if FIRST.set(()).is_ok() {
            use std::io::Write as _;
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(std::env::temp_dir().join("xsee-panic.log"))
            {
                let _ = writeln!(
                    f,
                    "[hairline] rect=({},{})-({},{}) {}x{} rad={} width={}",
                    r.left, r.top, r.right, r.bottom, w, h, rad, width
                );
            }
        }
        if alpha == 255 {
            fill_rect(hdc, r, c);
        } else {
            blend(hdc, r, c, alpha);
        }
        return;
    }
    let width = width.clamp(1, w.min(h) / 2);
    let rad = rad.min(w.min(h) / 2).max(0);
    let mask = ring_mask(w, h, rad, width);
    blit_cov(hdc, r, w, h, c, alpha, &mask);
}

/// 一圈发丝边。玻璃和控件共用这一种描法——`ui::paint_gdi` 里按钮、输入框那圈 1px 边
/// 也是它，不再各写一份 `RoundRect`。
pub unsafe fn ring(hdc: HDC, r: &RECT, rad: i32, c: u32) {
    use crate::theme::mix;
    let rad = rad.max(1);
    // 两圈边都按覆盖率画（`FrameRgn` 是硬边，弧上会出阶梯）。外圈仍是 1px 近黑；
    // 内圈 2px 浅色贴着黑线内侧走。区域边界和原来一致：外圈压到 r 的右/下那一列，
    // 内圈从 +1 开始。
    let outer = RECT {
        left: r.left,
        top: r.top,
        right: r.right + 1,
        bottom: r.bottom + 1,
    };
    // 参数组 B（`sf.frame=0`）：只留控件自己那一圈发丝线，不再套近黑外圈。
    // 老皮肤默认 frame=1，仍走下面那两级边，像素不变。
    if crate::frame::style().is_none() {
        stroke_round(hdc, &outer, rad, c, 1, 255);
        return;
    }
    let v = crate::theme::visual();
    // 外圈那 1px 取皮肤第 7 色 `sf.hair`（和四栏同一条边），0 时才回落到调用方给的
    // `c`。以前这里钉死 `0x000000`，按钮/卡片/对话框壳的外圈就永远是一道近黑。
    let hair = v.hair();
    let stroke = if hair != 0 { hair } else { c };
    stroke_round(hdc, &outer, rad, stroke, v.stroke_w().max(1), 255);
    let it = RECT {
        left: r.left + 1,
        top: r.top + 1,
        right: r.right,
        bottom: r.bottom,
    };
    if it.right > it.left && it.bottom > it.top {
        // 内圈 2px 的"亮一档"用本皮肤的掺色基准：深色皮肤往白掺、浅色皮肤往黑掺，
        // 不再钉死 `0xffffff`（浅色皮肤上那一笔会发白）。
        stroke_round(
            hdc,
            &it,
            (rad - 1).max(0),
            mix(c, crate::theme::mix_with(), v.hi()),
            2,
            255,
        );
    }
}

/// 把一块悬浮玻璃的本体烘好存着，之后每帧只贴一次图。
/// 这些面板底下压的是静止的墙（网格不伸到它们底下），每帧重做一遍
/// "圆角裁剪 + 模糊 + 掺色"是白花钱：一块大面板两三毫秒。
/// `back` 是那张静止背景位图（整窗尺寸），`wallc` 是墙色（背景对不上时垫底），
/// `epoch` 一变就把缓存作废重烘。落地影不在这里——它比本体宽，每帧现画（见 `shadow`）。
/// 糊影要往外采的那一圈：和 `blur()` 取邻居的口径完全一致（半径多大就取多远，不越过客户区）。
unsafe fn neighbor(radius: i32, r: &RECT) -> i32 {
    let b = bounds();
    if b.right > b.left && b.bottom > b.top {
        radius
            .min(r.left - b.left)
            .min(r.top - b.top)
            .min(b.right - r.right)
            .min(b.bottom - r.bottom)
            .max(0)
    } else {
        0
    }
}

pub unsafe fn pane_cached(hdc: HDC, r: &RECT, p: &Pane, back: HBITMAP, wallc: u32, epoch: u64) {
    if muted() {
        return;
    }
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 1 || h <= 1 {
        return;
    }
    // 烘的时候连带外扩那一圈：边缘糊出来的和现算 `pane()` 一致，缓存命中与否都一个颜色。
    let m = neighbor(p.blur, r);
    let key = (
        w, h, r.left, r.top, p.tint, p.alpha, p.radius, p.edge, p.lift, p.blur, m, epoch,
    );
    let hit = PANES.with(|m| m.borrow().get(&key).copied());
    let dib = match hit {
        Some(d) => d,
        None => match bake_face(
            w + m * 2,
            h + m * 2,
            p,
            back,
            r.left - m,
            r.top - m,
            wallc,
            m,
        ) {
            Some(d) => {
                PANES.with(|m| {
                    let mut t = m.borrow_mut();
                    if t.len() > 48 {
                        for (_, b) in t.drain() {
                            let _ = DeleteObject(HGDIOBJ(b.0));
                        }
                    }
                    t.insert(key, d);
                });
                d
            }
            None => {
                pane(hdc, r, p);
                return;
            }
        },
    };
    shadow(hdc, r, p);
    // 贴回走 AlphaBlend：`bake_face` 已经把圆角折进 alpha（预乘），四角是透明的，
    // 不再需要 CreateRoundRectRgn 那块 1-bit 裁剪。位图比面板大一圈（外扩 m 只给
    // 模糊当邻居），源偏移 m。
    let src = CreateCompatibleDC(Some(hdc));
    let old = SelectObject(src, HGDIOBJ(dib.0));
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let _ = AlphaBlend(hdc, r.left, r.top, w, h, src, m, m, w, h, bf);
    SelectObject(src, old);
    let _ = DeleteDC(src);
    // 边框最后描，而且描在裁剪区外面：外描那半圈在面板之外，烘的位图里没有它，
    // 早描会被上面这次贴图连根盖掉 —— 以前左栏、顶条看着只有内圈没有外描就是这个来路。
    if p.edge != 0 {
        border(hdc, r, p.radius.max(1), p.edge);
    }
}

/// 按 `r` 那一档把本体烘成一张位图（含圆角 alpha、预乘），交给调用方存着。
/// 和 `pane_cached` 用的是同一份 `bake_face`，区别是不贴、只烘：调用方可以拿这一张
/// 在动效里每帧只抠当前矩形那一块 1:1 贴回去（`face_paste`）。
pub unsafe fn face_bake(p: &Pane, back: HBITMAP, r: &RECT, wallc: u32) -> Option<HBITMAP> {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 1 || h <= 1 {
        return None;
    }
    let m = neighbor(p.blur, r);
    bake_face(
        w + m * 2,
        h + m * 2,
        p,
        back,
        r.left - m,
        r.top - m,
        wallc,
        m,
    )
}

/// 把 `face`（按 `o` 那一档烘的那张本体）里 `r` 这一块 1:1 贴回屏幕，再落影、描边。
/// 为什么不走 1/4 那张糊影（`frost_blit`）：糊影只有四分之一大，贴回去要放大，
/// 矩形原点每挪一像素，取样的相位就换一档，糊出来的数跟着抖一两档——一块要摊开
/// 四百多像素的长条上，这个抖是看得出来的（他 2026-11-02：底坞展开时明暗还在轻轻变）。
/// 1:1 贴就没有相位这回事：同一个像素在静止、展开中、摊开三档拿到的是同一份字节。
pub unsafe fn face_paste(hdc: HDC, r: &RECT, p: &Pane, face: HBITMAP, o: &RECT) {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 1 || h <= 1 {
        return;
    }
    let m = neighbor(p.blur, o);
    shadow(hdc, r, p);
    let src = CreateCompatibleDC(Some(hdc));
    let old = SelectObject(src, HGDIOBJ(face.0));
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    // 本体要按圆角裁一遍再贴。烘出来的那张 `face` 是按"最宽那一档"（`o`）烘的，
    // 实际这块 `r` 往往比它窄，1:1 抠一块下来时右缘（或左缘）取到的是中段的直边，
    // 圆角就丢了——他 2026-11-02 看到的"底坞下面两个角没有圆角"就是这个。
    // 裁的方式和别的面板同一套：先落在离屏面上，再按覆盖率贴回（不是 1-bit 区域裁剪）。
    let rad = p.radius.max(1);
    let ok = round_layer(hdc, r, rad, 0, |mem| {
        let _ = AlphaBlend(
            mem,
            r.left,
            r.top,
            w,
            h,
            src,
            (r.left - o.left) + m,
            (r.top - o.top) + m,
            w,
            h,
            bf,
        );
    });
    if !ok {
        let _ = AlphaBlend(
            hdc,
            r.left,
            r.top,
            w,
            h,
            src,
            (r.left - o.left) + m,
            (r.top - o.top) + m,
            w,
            h,
            bf,
        );
    }
    SelectObject(src, old);
    let _ = DeleteDC(src);
    if p.edge != 0 {
        border(hdc, r, p.radius.max(1), p.edge);
    }
}

/// 底下是活画面（没有墙位图可存）的浮片：把"摊开那一档"的格子整块从 DC 上抄下来烘糊，
/// 再把当前这一档 1:1 贴回去。查看窗的底坞走这条。
/// 和 `pane` 的差别有两笔：一是投影不再打进糊源（不被自己的影压暗），二是烘的格子
/// 定在最宽那一档——动效里矩形原点每挪一像素，1/4 取样的相位就换一档，长条上看着就是明暗在跳。
pub unsafe fn pane_live(hdc: HDC, r: &RECT, p: &Pane, maxr: &RECT) {
    if muted() {
        return;
    }
    let (mw, mh) = (maxr.right - maxr.left, maxr.bottom - maxr.top);
    if mw <= 1 || mh <= 1 {
        pane_ring(hdc, r, p);
        return;
    }
    let m = neighbor(p.blur, maxr);
    match bake_live(hdc, p, maxr, m) {
        Some(face) => {
            face_paste(hdc, r, p, face, maxr);
            let _ = DeleteObject(HGDIOBJ(face.0));
        }
        None => pane_ring(hdc, r, p),
    }
}

/// 抄 + 烘成一格本体位图（含圆角 alpha、预乘）。`maxr` 外扩 `m` 那一圈只喂给模糊当邻居。
unsafe fn bake_live(hdc: HDC, p: &Pane, maxr: &RECT, m: i32) -> Option<HBITMAP> {
    let (w, h) = (
        maxr.right - maxr.left + m * 2,
        maxr.bottom - maxr.top + m * 2,
    );
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let Ok(grab) = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
        return None;
    };
    if bits.is_null() {
        let _ = DeleteObject(HGDIOBJ(grab.0));
        return None;
    }
    let mem = CreateCompatibleDC(Some(hdc));
    let old = SelectObject(mem, HGDIOBJ(grab.0));
    // 抄这一格用 StretchBlt 1:1，和 `blur()` 从同一个 DC 取像素走同一条原语。
    let _ = SetStretchBltMode(mem, COLORONCOLOR);
    let _ = SetBrushOrgEx(mem, 0, 0, None);
    let _ = StretchBlt(
        mem,
        0,
        0,
        w,
        h,
        Some(hdc),
        maxr.left - m,
        maxr.top - m,
        w,
        h,
        SRCCOPY,
    );
    let _ = GdiFlush();
    // 必须先摘下来再烘：一张位图同一时刻只能选进一个 DC，还挂在 `mem` 上就把句柄交给
    // `bake_face`，它那边 SelectObject 静默失败，BitBlt 抄到的是 1×1 的默认位图 —— 整块玻璃烘成实心黑。
    SelectObject(mem, old);
    let _ = DeleteDC(mem);
    let face = bake_face(w, h, p, grab, 0, 0, 0, m);
    let _ = DeleteObject(HGDIOBJ(grab.0));
    face
}

// 地面贴图：背景模式选「图片」时，按 `theme::bg_img()`（皮肤设置里选的那张）铺整窗。
// 没设图、图读不出来，调用方退回去铺纯色/渐变墙。铺法是"等比放大到两边都盖住、居中裁"，
// 不拉变形。按「路径 + 尺寸」各烘/解一次，之后每帧只贴；换一张图就自动作废重烘。
// 主窗、编辑窗、查看窗共用这一份：同一个来源、同一张烘好的图，别各画一套。

thread_local! {
    /// 解码出来的原图（32 位 DIB），按路径只解一次。
    static PHOTO_SRC: std::cell::RefCell<Option<(String, HBITMAP, i32, i32)>> =
        const { std::cell::RefCell::new(None) };
    /// 按窗口尺寸铺满之后的那一张，按「路径 + 尺寸」烘，一样变了就重烘。
    static PHOTO_WALL: std::cell::RefCell<Option<(String, i32, i32, HBITMAP)>> =
        const { std::cell::RefCell::new(None) };
}

/// 造一张 w×h 的 32 位 DIB（自上而下），返回位图和像素首址。
unsafe fn dib32(w: i32, h: i32) -> Option<(HBITMAP, *mut u8)> {
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let Ok(dib) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
        return None;
    };
    if bits.is_null() {
        let _ = DeleteObject(HGDIOBJ(dib.0));
        return None;
    }
    Some((dib, bits as *mut u8))
}

/// 解指定那张背景图（按路径只解一次）。解码器出的是 RGBA，DIB 要的是 BGRA。
/// 路径由调用方给：`sf.bg_img` 档传 `theme::bg_img()`，「背景贴图」上墙传
/// `blank_img()`——以前硬读 bg_img，传别的路径进来解出来永远是 None。
unsafe fn photo_src(path: &str) -> Option<(HBITMAP, i32, i32)> {
    if let Some((b, w, h)) = PHOTO_SRC.with(|c| {
        c.borrow()
            .as_ref()
            .and_then(|(p, b, w, h)| (*p == path).then_some((*b, *w, *h)))
    }) {
        return Some((b, w, h));
    }
    let img = crate::encode::decode(path, false).ok()?;
    let (w, h) = (img.width() as i32, img.height() as i32);
    if w < 2 || h < 2 {
        return None;
    }
    let (dib, bits) = dib32(w, h)?;
    let px = img.as_raw();
    for i in 0..(w as usize * h as usize) {
        let o = i * 4;
        *bits.add(o) = px[o + 2];
        *bits.add(o + 1) = px[o + 1];
        *bits.add(o + 2) = px[o];
        *bits.add(o + 3) = 255;
    }
    PHOTO_SRC.with(|c| {
        if let Some((_, o, ..)) = c.borrow_mut().replace((path.to_string(), dib, w, h)) {
            let _ = DeleteObject(HGDIOBJ(o.0));
        }
    });
    Some((dib, w, h))
}

unsafe fn photo_blit(hdc: HDC, r: &RECT, b: HBITMAP) -> bool {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let mem = CreateCompatibleDC(Some(hdc));
    let old = SelectObject(mem, HGDIOBJ(b.0));
    let _ = BitBlt(hdc, r.left, r.top, w, h, Some(mem), 0, 0, SRCCOPY);
    SelectObject(mem, old);
    let _ = DeleteDC(mem);
    true
}

/// 把贴图铺满 `r`（盖住地面）。没图、图坏了返回 false，调用方退回原墙色。
pub unsafe fn photo_ground(hdc: HDC, r: &RECT) -> bool {
    let Some(path) = crate::theme::bg_img() else {
        return false;
    };
    photo_ground_path(hdc, r, &path)
}

/// 按「路径 + 尺寸」烘一张 cover 铺满 `r` 的贴图墙。`photo_ground`（旧 `sf.bg_img`
/// 档）与「背景贴图」上墙（`bg_ground` 尾部）共用这一支。窗口 cover：图跟着窗口
/// 走，不依赖窗口在屏幕上的位置——整屏取景（blank_overlay）在窗口偏移 / 超出主屏
/// / 副屏时取景会被钳掉，墙上就缺一块图（他 2026-11-11 报的"缩略图框明显边界"）。
unsafe fn photo_ground_path(hdc: HDC, r: &RECT, path: &str) -> bool {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w < 8 || h < 8 {
        return false;
    }
    let hit = PHOTO_WALL.with(|c| match c.borrow().as_ref() {
        Some((p, pw, ph, b)) if *p == path && *pw == w && *ph == h => Some(*b),
        _ => None,
    });
    if let Some(b) = hit {
        return photo_blit(hdc, r, b);
    }
    let Some((sb, sw, sh)) = photo_src(path) else {
        return false;
    };
    let Some((dst, _)) = dib32(w, h) else {
        return false;
    };
    let mem = CreateCompatibleDC(Some(hdc));
    let old = SelectObject(mem, HGDIOBJ(dst.0));
    let sim = CreateCompatibleDC(Some(hdc));
    let old2 = SelectObject(sim, HGDIOBJ(sb.0));
    let _ = SetStretchBltMode(mem, HALFTONE);
    let cover = (w as f64 / sw as f64).max(h as f64 / sh as f64);
    let (cw, ch) = ((w as f64 / cover) as i32, (h as f64 / cover) as i32);
    let (sx, sy) = ((sw - cw) / 2, (sh - ch) / 2);
    let _ = StretchBlt(mem, 0, 0, w, h, Some(sim), sx, sy, cw, ch, SRCCOPY);
    SelectObject(sim, old2);
    let _ = DeleteDC(sim);
    SelectObject(mem, old);
    let _ = DeleteDC(mem);
    PHOTO_WALL.with(|c| {
        if let Some((_, _, _, o)) = c.borrow_mut().replace((path.to_string(), w, h, dst)) {
            let _ = DeleteObject(HGDIOBJ(o.0));
        }
    });
    photo_blit(hdc, r, dst)
}

// ---- 窗口底色：图片 / 纯色 / 线性渐变 ----
//
// 两份设计稿的 body 与主容器底色都是**纯色**（见 docs/layout-design.md 的背景一节）：
//   两版式_含动效.html：.A{--bg:#0a0c0f}  .B{--bg:#f4f5f7}
//   看图台_依据版.html：.win{--wall:#0d1014}  .viewer{--wall2:#0a0d10}
// 没有噪点、没有纹理、没有渐变。所以三套新皮肤只用 [`BG_SOLID`]；
// [`BG_LINEAR`] 留着给以后的设计稿，按覆盖率蒙版逐像素取色，不做矩形裁剪。
// 旧皮肤不带 `sf.bg` 这一行，仍是 [`BG_IMAGE`]（`photo_ground`），逐像素不变。
pub const BG_IMAGE: i32 = 0;
pub const BG_SOLID: i32 = 1;
pub const BG_LINEAR: i32 = 2;
pub const WALL_PHOTO: &str = "wall_test.jpg";

/// 当前皮肤这一档的背景色：`(起点色, 终点色)`。
/// 皮肤没写 `sf.bg_from` / `sf.bg_to` 时从五色里现算——起点就是地面，
/// 终点是地面往文字色走 8%，保证不引入第五色以外的新色相。
/// 背景两档颜色不再由皮肤写死：`sf.bg_from` / `sf.bg_to` 那两枚色块是第六、第七支色，
/// 五色契约下一律由基色派生——纯色就是地面（`canvas`），渐变从地面往文字色压一档，
/// 角度仍由 `sf.bg_angle` 定。文件列表那一档灰不在这张地图上铺（四栏是故意透这张图的，
/// 地图一灰整窗都灰），由网格区自己铺，见 `bin::browse` 的 `fill(hdc, &g, s.skin.grid)`。
pub fn bg_colors(skin: &crate::theme::Skin) -> (u32, u32) {
    (skin.canvas, crate::theme::mix(skin.canvas, skin.ink, 0.08))
}

/// 背景缓存的作废代号：模式、颜色、角度、地面与文字色，以及背景图片路径，任何一项变了
/// 都要重烘（换皮肤、把底色从图片改成纯色、或换了一张背景图都不能再贴旧的那一张）。
pub fn bg_signature(skin: &crate::theme::Skin) -> u64 {
    let v = crate::theme::visual();
    let (a, b) = bg_colors(skin);
    let mut s = (v.bg() as u64 & 0xff) << 56;
    s ^= (v.bg_angle().round().clamp(0.0, 360.0) as u64) << 48;
    s ^= (a as u64) << 24;
    s ^= b as u64;
    s ^= (skin.canvas as u64) << 8;
    s ^= skin.ink as u64;
    // 背景图片路径折进代号：FNV-1a 一把，换图即换签名。没图也折（与"设了图"区分）。
    let mut ph: u64 = 0xcbf29ce484222325;
    match crate::theme::bg_img() {
        Some(p) => {
            for byte in p.as_bytes() {
                ph ^= *byte as u64;
                ph = ph.wrapping_mul(0x100000001b3);
            }
        }
        None => {
            ph ^= 0xff;
            ph = ph.wrapping_mul(0x100000001b3);
        }
    }
    s ^= ph.rotate_left(17);
    // 「背景贴图」叠在墙上（bg_ground 尾部 blank_overlay），路径同样要折：
    // 换壁纸不换背景模式时墙也得重烘。
    match crate::theme::blank_img() {
        Some(p) => {
            for byte in p.as_bytes() {
                ph ^= *byte as u64;
                ph = ph.wrapping_mul(0x100000001b3);
            }
        }
        None => {
            ph ^= 0xff;
            ph = ph.wrapping_mul(0x100000001b3);
        }
    }
    s ^= ph.rotate_left(23);
    s
}

/// 按当前皮肤铺一层窗口底。返回 false 表示"这一档铺不出来"（图片缺文件），
/// 调用方退回自己的墙色。纯色 / 渐变永远铺得出来。
pub unsafe fn bg_ground(hdc: HDC, r: &RECT, skin: &crate::theme::Skin) -> bool {
    let (from, to) = bg_colors(skin);
    let ok = match crate::theme::visual().bg() {
        BG_SOLID => {
            fill_rect(hdc, r, from);
            true
        }
        BG_LINEAR => {
            linear_ground(hdc, r, from, to, crate::theme::visual().bg_angle());
            true
        }
        _ => photo_ground(hdc, r),
    };
    // 「背景贴图」（sf.blank_img）叠在底色之上——合栏后它是唯一的贴图入口，光铺在
    // 查看窗/编辑窗的空白区的话主窗的墙永远看不到图（他 2026-11-10 报"贴图没有起
    // 作用"就是这：blank 的落笔点原本一个都不在主窗）。按**窗口** cover（跟窗口走）：
    // blank_overlay 的整屏取景在窗口偏移 / 超出主屏 / 副屏（他双显示器）时取景会被
    // 钳到主屏范围，墙上就缺一块图——"缩略图框明显边界"（2026-11-11）。没图 / 图
    // 坏了就保持底色。
    if let Some(p) = crate::theme::blank_img() {
        photo_ground_path(hdc, r, &p);
    }
    ok
}

/// 4×4 有序抖动矩阵（Bayer）。8 位色阶上，低幅度渐变（每通道只跨十几级）
/// 直线插值会出现一条条可见的色带；抖动把量化误差摊到相邻像素上，带宽消失，
/// 代价是 ±0.5/255 的噪点——肉眼看不见，但放大 8× 能看到规则纹。
const BAYER4: [[f64; 4]; 4] = [
    [0.0, 8.0, 2.0, 10.0],
    [12.0, 4.0, 14.0, 6.0],
    [3.0, 11.0, 1.0, 9.0],
    [15.0, 7.0, 13.0, 5.0],
];

fn linear_at(from: u32, to: u32, t: f64, x: i32, y: i32) -> u32 {
    // CSS 的 linear-gradient 默认在 sRGB 里线性插值，不是感知空间；
    // 这里按同一口径逐通道线性取色，才和设计稿逐值对得上。
    let t = t.clamp(0.0, 1.0);
    let d = (BAYER4[(y & 3) as usize][(x & 3) as usize] / 16.0 - 0.5) * 0.75;
    let ch = |sh: u32| {
        let a = ((from >> sh) & 0xff) as f64;
        let b = ((to >> sh) & 0xff) as f64;
        (a + (b - a) * t + d).clamp(0.0, 255.0).round() as u32
    };
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

/// 按 CSS 角度铺线性渐变。角度制：0 = 向上、90 = 向右、180 = 向下（默认）、270 = 向左。
/// 整块矩形逐像素写进 DIB（不做裁剪区），再 1:1 贴回目标面。
unsafe fn linear_ground(hdc: HDC, r: &RECT, from: u32, to: u32, angle: f64) {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w < 1 || h < 1 {
        return;
    }
    let a = angle.to_radians();
    let (dx, dy) = (a.sin(), -a.cos());
    // 四角在方向向量上的投影，取最近/最远两端做 0→1 的归一：这正是 CSS
    // 「渐变线的两个端点是过中心、沿方向的那条线上离矩形最远的角」。
    let hw = w as f64 / 2.0;
    let hh = h as f64 / 2.0;
    let mut lo = f64::MAX;
    let mut hi = f64::MIN;
    for (cx, cy) in [(-hw, -hh), (hw, -hh), (-hw, hh), (hw, hh)] {
        let p = cx * dx + cy * dy;
        lo = lo.min(p);
        hi = hi.max(p);
    }
    let span = (hi - lo).max(1e-9);
    let Some((dst, bits)) = dib32(w, h) else {
        // DIB 建不出来就退回纯色：画面不能因为渐变失败空一块。
        fill_rect(hdc, r, from);
        return;
    };
    for y in 0..h {
        let py = y as f64 - hh;
        for x in 0..w {
            let px = x as f64 - hw;
            let t = ((px * dx + py * dy) - lo) / span;
            let c = linear_at(from, to, t, x, y);
            let o = ((y * w + x) * 4) as usize;
            *bits.add(o) = (c & 0xff) as u8;
            *bits.add(o + 1) = ((c >> 8) & 0xff) as u8;
            *bits.add(o + 2) = ((c >> 16) & 0xff) as u8;
            *bits.add(o + 3) = 255;
        }
    }
    let mem = CreateCompatibleDC(Some(hdc));
    let old = SelectObject(mem, HGDIOBJ(dst.0));
    let _ = BitBlt(hdc, r.left, r.top, w, h, Some(mem), 0, 0, SRCCOPY);
    SelectObject(mem, old);
    let _ = DeleteDC(mem);
    let _ = DeleteObject(HGDIOBJ(dst.0));
}

/// 圆角矩形在某个像素里的覆盖度（0–1）。和 `frame.rs` 的 `Shape::cov` 同一套口径：
/// 直边用解析式 `0.5−d`，四个角方窗里按 32×32 面积点数 —— 弧上线性斜坡会系统性
/// 高估（30/255 的整片偏差），所以角上宁可多点几次。
pub(crate) fn rr_cov(x0: f64, y0: f64, w: f64, h: f64, rad: f64) -> f64 {
    let hw = w * 0.5;
    let hh = h * 0.5;
    let rad = rad.min(hw).min(hh).max(0.0);
    let (ccx, ccy) = (hw, hh);
    let sd = |x: f64, y: f64| {
        let qx = (x - ccx).abs() - (hw - rad);
        let qy = (y - ccy).abs() - (hh - rad);
        let ox = qx.max(0.0);
        let oy = qy.max(0.0);
        (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - rad
    };
    let (cx, cy) = (x0 + 0.5, y0 + 0.5);
    let d = sd(cx, cy);
    if d <= -0.75 {
        return 1.0;
    }
    if d >= 0.75 {
        return 0.0;
    }
    let in_corner = cx.min(w - cx) < rad && cy.min(h - cy) < rad;
    if !in_corner {
        return (0.5 - d).clamp(0.0, 1.0);
    }
    const N: i32 = 32;
    let step = 1.0 / N as f64;
    let mut hit = 0u32;
    for j in 0..N {
        let y = y0 + (j as f64 + 0.5) * step;
        for i in 0..N {
            let x = x0 + (i as f64 + 0.5) * step;
            if sd(x, y) < 0.0 {
                hit += 1;
            }
        }
    }
    hit as f64 / (N * N) as f64
}

/// 烘本体那一格。整张先铺一层墙色再贴背景：万一这一格有一部分伸出背景位图，
/// GDI 不会替我们补那几行，留着位图的初始内存就是一条黑。
unsafe fn bake_face(
    w: i32,
    h: i32,
    p: &Pane,
    back: HBITMAP,
    rx: i32,
    ry: i32,
    wallc: u32,
    m: i32,
) -> Option<HBITMAP> {
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let mem = CreateCompatibleDC(None);
    let Ok(dib) = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
        let _ = DeleteDC(mem);
        return None;
    };
    if bits.is_null() {
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteDC(mem);
        return None;
    }
    let old = SelectObject(mem, HGDIOBJ(dib.0));
    let whole = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    };
    // 本体是外扩 m 里面那一格；外面那圈只用来给模糊提供邻居像素，
    // 贴回时按圆角裁掉，所以这里糊出来的边和现算 `pane()` 一模一样
    // （以前没有这圈邻居，烘出来的边缘一圈偏淡，看着就是"有的时候底色变暗"）。
    let inner = RECT {
        left: m,
        top: m,
        right: w - m,
        bottom: h - m,
    };
    let _ = FillRect(mem, &whole, brush(wallc));
    let bsrc = CreateCompatibleDC(Some(mem));
    let bold = SelectObject(bsrc, HGDIOBJ(back.0));
    let _ = BitBlt(mem, 0, 0, w, h, Some(bsrc), rx, ry, SRCCOPY);
    SelectObject(bsrc, bold);
    let _ = DeleteDC(bsrc);
    // 烘的这一格只覆盖 w×h，模糊不许采到这张小位图外面去（那是没画过的内存）；
    // 外扩的那一圈仍然在 bounds 里，所以边缘照样有邻居可采。
    let prev = bounds();
    set_bounds(whole);
    // 这里不用 face_body：它靠 1-bit 区域裁剪收角，裁掉的四角留着"背景"，
    // 再乘完 alpha 会贴上去一层半透明的背景副本。本体先按方形烘，圆角交给下面的蒙版。
    // 糊影 + 色纱这一笔仍走全软件唯一那份 `lay_face`。
    lay_face(mem, &inner, p, None);
    set_bounds(prev);

    // 圆角蒙版：本体的颜色本来就是方形烘的，这里按覆盖度折进 alpha 并做预乘。
    // 贴回时走 AlphaBlend，弧上才有亚像素过渡——以前直接 BitBlt 加
    // CreateRoundRectRgn 裁剪，弧上一步一个台阶，放大就是锯齿。
    let (il, it) = (m, m);
    let (ir, ib) = ((w - m).max(il + 1), (h - m).max(it + 1));
    let lw = (ir - il) as f64;
    let lh = (ib - it) as f64;
    let lrad = p.radius.max(1) as f64;
    let px = bits as *mut u32;
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) as usize;
            let v = *px.add(i);
            let a = if x >= il && x < ir && y >= it && y < ib {
                (rr_cov((x - il) as f64, (y - it) as f64, lw, lh, lrad) * 255.0).round() as u32
            } else {
                0
            };
            *px.add(i) = (a << 24)
                | ((((v >> 16) & 0xff) * a / 255) << 16)
                | ((((v >> 8) & 0xff) * a / 255) << 8)
                | ((v & 0xff) * a / 255);
        }
    }

    SelectObject(mem, old);
    let _ = DeleteDC(mem);
    Some(dib)
}

// 落地影：稿子是 `0 7px 22px rgba(0,0,0,.45)`，blur 22 设计 px 对应高斯 σ = 11。
// 以前这里是两层圆角硬边，放大能看出两圈台阶；现在整张按覆盖度算一次高斯蒙版。
// 烘好的位图按 (宽, 高, 圆角, 下沉, 倍率, 是否挖空) 缓存 —— 尺寸不变就一直是同一张，
// 滚动、悬停、重绘都只是 AlphaBlend 一次，不再逐帧重算模糊。
// σ 与浓度现在是皮肤键 `sf.blur_sigma` / `sf.shadow_alpha`（默认 8 / 0.45）。

thread_local! {
    /// 落地影的缓存：`sf.blur_sigma` 的 3σ 外扩（`s`）和 `sf.shadow_alpha` 的浓度
    /// 都是烘进位图里的，键里不带这两项的话，设置页改了浓度/模糊下一帧还是旧影。
    static SHADOWS: RefCell<HashMap<(i32, i32, i32, i32, i32, i32, bool), HBITMAP>> =
        RefCell::new(HashMap::new());
}

/// 烘一张 (w+2s)×(h+2s) 的预乘黑：圆角矩形先下移 `lift`，在 1/4 分辨率上做三遍盒模糊
/// （≈ 高斯，和 `blur()` 同一套），再半色调放大回物理像素，最后乘 `.45` 折成 alpha。
/// `hole` 把本体那一块挖掉（列表卡片只让影落在自己外面）。
unsafe fn shadow_bmp(w: i32, h: i32, rad: i32, lift: i32, s: i32, hole: bool) -> Option<HBITMAP> {
    let (ew, eh) = (w + s * 2, h + s * 2);
    if ew < 2 || eh < 2 {
        return None;
    }
    const Q: i32 = 4;
    let (sw, sh) = ((ew / Q).max(1), (eh / Q).max(1));
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: sw,
            biHeight: -sh,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let mem = CreateCompatibleDC(None);
    let Ok(dib) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
        let _ = DeleteDC(mem);
        return None;
    };
    if bits.is_null() {
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteDC(mem);
        return None;
    }
    let old = SelectObject(mem, HGDIOBJ(dib.0));
    std::ptr::write_bytes(bits as *mut u8, 0, (sw * sh * 4) as usize);
    let buf = std::slice::from_raw_parts_mut(bits as *mut u8, (sw * sh * 4) as usize);

    // 硬边蒙版：面板下移 lift 之后那一块圆角矩形，落在缓冲坐标 (s, s+lift)。
    let hw = w as f64 * 0.5;
    let hh = h as f64 * 0.5;
    let radf = (rad as f64).min(hw).min(hh).max(0.0);
    let (cx, cy) = (s as f64 + hw, s as f64 + lift as f64 + hh);
    for y in 0..sh {
        for x in 0..sw {
            let px = (x * Q) as f64 + Q as f64 * 0.5;
            let py = (y * Q) as f64 + Q as f64 * 0.5;
            let qx = (px - cx).abs() - (hw - radf);
            let qy = (py - cy).abs() - (hh - radf);
            let ox = qx.max(0.0);
            let oy = qy.max(0.0);
            let d = (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - radf;
            if d <= 0.0 {
                let i = ((y * sw + x) * 4) as usize;
                buf[i] = 255;
                buf[i + 1] = 255;
                buf[i + 2] = 255;
                buf[i + 3] = 255;
            }
        }
    }
    // 三遍盒模糊：1/4 分辨率上 σ ≈ 半径，放大 4 倍后 σ ≈ 4×半径。
    let sigma = crate::theme::visual().blur_sigma();
    let rb = ((sigma * crate::frame::scale() / Q as f64).round() as usize).max(1);
    let n = (sw * sh * 4) as usize;
    let mut tmp = vec![0u8; n];
    box_pass(buf, &mut tmp, sw as usize, sh as usize, rb, false, true);
    box_pass(&tmp, buf, sw as usize, sh as usize, rb, true, true);
    box_pass(buf, &mut tmp, sw as usize, sh as usize, rb, false, true);

    // 放大回物理尺寸
    let bmi2 = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: ew,
            biHeight: -eh,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits2: *mut core::ffi::c_void = std::ptr::null_mut();
    let mem2 = CreateCompatibleDC(None);
    let Ok(dib2) = CreateDIBSection(None, &bmi2, DIB_RGB_COLORS, &mut bits2, None, 0) else {
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteDC(mem);
        let _ = DeleteDC(mem2);
        return None;
    };
    if bits2.is_null() {
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteObject(HGDIOBJ(dib2.0));
        let _ = DeleteDC(mem);
        let _ = DeleteDC(mem2);
        return None;
    }
    let old2 = SelectObject(mem2, HGDIOBJ(dib2.0));
    let _ = SetStretchBltMode(mem2, HALFTONE);
    let _ = SetBrushOrgEx(mem2, 0, 0, None);
    let _ = StretchBlt(mem2, 0, 0, ew, eh, Some(mem), 0, 0, sw, sh, SRCCOPY);
    let _ = GdiFlush();

    // 灰度 → 预乘黑。挖空时把本体原位（不下移）那一块清掉。
    let px = bits2 as *mut u32;
    let pl = s as f64;
    let alpha = crate::theme::visual().shadow_alpha();
    for i in 0..(ew * eh) as usize {
        let v = (*px.add(i) & 0xff) as f64;
        let mut a = (v * alpha).round() as u32;
        // 位图**最外一圈必须绝对归零**。`box_pass` 在缓冲边界走的是"截断求平均"
        // （除数取 `hi - lo + 1`，取不到就少取），不是补零平均——所以不管外扩
        // 留得多宽，边界那一行/列永远还挂着一点 alpha，`AlphaBlend` 会把它拉成
        // 一条直角直线，看着就是窗口外面套了一圈方块（他 2026-11-10 连报两次）。
        // 4σ 外扩只是把这点 alpha 压小，不是消掉；这里直接按到边的距离做 8 物理
        // 像素线性收边，边界上恒为 0，方块就没了。这 8px 本来就在 4σ 的空档里
        // （该值约等于 0），所以影子本身的形状、浓度一个像素都不变。
        {
            let bx = (i % ew as usize) as i32;
            let by = (i / ew as usize) as i32;
            let edge = bx.min(by).min(ew - 1 - bx).min(eh - 1 - by);
            if edge < 8 {
                a = ((a as f64) * (edge as f64 / 8.0)).round() as u32;
            }
        }
        if hole {
            let x = (i as i32 % ew) as f64 + 0.5;
            let y = (i as i32 / ew) as f64 + 0.5;
            let qx = (x - (pl + hw)).abs() - (hw - radf);
            let qy = (y - (pl + hh)).abs() - (hh - radf);
            let ox = qx.max(0.0);
            let oy = qy.max(0.0);
            let d = (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - radf;
            // 挖空那一圈也按覆盖率渐隐（d = -0.5 处为 0、+0.5 处为满），
            // 以前是 `d < -0.5` 直接清 0，弧上留一圈 1-bit 的硬边。
            if d < 0.5 {
                a = ((a as f64) * (d + 0.5).clamp(0.0, 1.0)).round() as u32;
            }
        }
        *px.add(i) = a << 24;
    }

    SelectObject(mem2, old2);
    SelectObject(mem, old);
    let _ = DeleteObject(HGDIOBJ(dib.0));
    let _ = DeleteDC(mem);
    let _ = DeleteDC(mem2);
    Some(dib2)
}

/// 取（或烘）一张落地影并按缓冲外扩量贴回去。缓冲左上角 = 面板左上角再往外让 s。
unsafe fn shadow_clip(hdc: HDC, r: &RECT, w: i32, h: i32, rad: i32, lift: i32, hole: bool) {
    if shadow_muted() {
        return;
    }
    let k = crate::frame::scale();
    let s = shadow_pad(k) + lift;
    let a = (crate::theme::visual().shadow_alpha().clamp(0.0, 1.0) * 1000.0).round() as i32;
    let key = (w, h, rad, lift, s, a, hole);
    let hit = SHADOWS.with(|m| m.borrow().get(&key).copied());
    let bmp = match hit {
        Some(b) => b,
        None => match shadow_bmp(w, h, rad, lift, s, hole) {
            Some(b) => {
                SHADOWS.with(|m| {
                    let mut t = m.borrow_mut();
                    // 左栏摊开那几十帧每帧一个新宽度，影缓存会被这些一次性尺寸灌满。
                    // 溢出一条只丢**一条**：以前整表清空，别的栏下一帧全部重烘，
                    // 正好落在动效中段，看着就是"卡一下"。
                    if t.len() > 24 {
                        if let Some(k) = t.keys().next().copied() {
                            if let Some(v) = t.remove(&k) {
                                let _ = DeleteObject(HGDIOBJ(v.0));
                            }
                        }
                    }
                    t.insert(key, b);
                });
                b
            }
            None => return,
        },
    };
    let src = CreateCompatibleDC(Some(hdc));
    let old = SelectObject(src, HGDIOBJ(bmp.0));
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let (ew, eh) = (w + s * 2, h + s * 2);
    let _ = AlphaBlend(hdc, r.left - s, r.top - s, ew, eh, src, 0, 0, ew, eh, bf);
    SelectObject(src, old);
    let _ = DeleteDC(src);
}

/// 面板的落地影（影比本体宽，所以要在面板自己的裁剪区外面调）。
pub unsafe fn shadow(hdc: HDC, r: &RECT, p: &Pane) {
    if muted() {
        return;
    }
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if p.lift <= 0 || w <= 0 || h <= 0 {
        return;
    }
    shadow_clip(hdc, r, w, h, p.radius.max(1), p.lift, false);
}

/// 只铺在本体外面的落地影（本体内部一点都不压）。中间文件列表那整块的"本体"
/// 就是铺出来的卡片，影要是铺进去，卡片四周会被压暗一圈；所以烘焙时把本体挖空。
pub unsafe fn drop_shadow_ring(hdc: HDC, r: &RECT, radius: i32, k: f64) {
    if muted() {
        return;
    }
    let lift = lift_px(k);
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if lift <= 0 || w <= 0 || h <= 0 {
        return;
    }
    shadow_clip(hdc, r, w, h, radius.max(1), lift, true);
}

/// 主题色光晕：稿子里 `radial-gradient(circle at …, rgba(主色,.42), transparent 70%)`
/// 那一层。GDI 没有径向渐变，就逐像素按到圆心的距离线性衰减出一张预乘点阵再贴。
/// `reach` 是圆心到最远角那一段（稿子里 `circle` 的默认尺寸），`zero` 是衰减到全透明处
/// 占它的比例（稿子里那个 70%），`a0` 是圆心的不透明度。
/// 面积只有一枚钮那么大、一帧最多两枚，所以不烘缓存。
pub unsafe fn glow_radial(
    hdc: HDC,
    r: &RECT,
    rad: i32,
    cx: f64,
    cy: f64,
    reach: f64,
    zero: f64,
    col: u32,
    a0: f64,
) {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w < 2 || h < 2 || reach <= 0.0 || a0 <= 0.001 {
        return;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let Ok(dib) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
        return;
    };
    if bits.is_null() {
        let _ = DeleteObject(HGDIOBJ(dib.0));
        return;
    }
    let buf = std::slice::from_raw_parts_mut(bits as *mut u8, (w * h * 4) as usize);
    let (fr, fg, fb) = (
        ((col >> 16) & 255) as f64,
        ((col >> 8) & 255) as f64,
        (col & 255) as f64,
    );
    // 圆角内才落笔，弧上按覆盖率渐隐（和 shadow_bmp 那一段同一个 SDF）。
    let hw = w as f64 * 0.5;
    let hh = h as f64 * 0.5;
    let radf = (rad as f64).min(hw).min(hh).max(0.0);
    let zr = (reach * zero).max(1.0);
    for y in 0..h {
        for x in 0..w {
            let qx = (x as f64 + 0.5 - hw).abs() - (hw - radf);
            let qy = (y as f64 + 0.5 - hh).abs() - (hh - radf);
            let ox = qx.max(0.0);
            let oy = qy.max(0.0);
            let d = (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - radf;
            if d > 0.5 {
                continue;
            }
            let dx = x as f64 + 0.5 - cx;
            let dy = y as f64 + 0.5 - cy;
            let t = (dx * dx + dy * dy).sqrt() / zr;
            if t >= 1.0 {
                continue;
            }
            let mut a = a0 * (1.0 - t);
            if d > -0.5 {
                a *= (0.5 - d).clamp(0.0, 1.0);
            }
            let ai = (a * 255.0).round().clamp(0.0, 255.0) as u32;
            if ai == 0 {
                continue;
            }
            let i = ((y * w + x) * 4) as usize;
            buf[i] = (fb * ai as f64 / 255.0).round() as u8;
            buf[i + 1] = (fg * ai as f64 / 255.0).round() as u8;
            buf[i + 2] = (fr * ai as f64 / 255.0).round() as u8;
            buf[i + 3] = ai as u8;
        }
    }
    let src = CreateCompatibleDC(Some(hdc));
    let old = SelectObject(src, HGDIOBJ(dib.0));
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let _ = AlphaBlend(hdc, r.left, r.top, w, h, src, 0, 0, w, h, bf);
    SelectObject(src, old);
    let _ = DeleteObject(HGDIOBJ(dib.0));
    let _ = DeleteDC(src);
}

/// 只补一圈落地影（环形烘焙位图 + AlphaBlend），不碰本体。
/// 条带帧把网格整体搬了位置，压在网格上的栏影会被一起搬走；用这个入口在网格
/// 重画之后把影原位再铺一遍，像素与整窗帧一致，也不经过模糊/合成入口。
pub unsafe fn body_shadow(hdc: HDC, r: &RECT, radius: i32, lift: i32) {
    if muted() {
        return;
    }
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if lift <= 0 || w <= 0 || h <= 0 {
        return;
    }
    shadow_clip(hdc, r, w, h, radius.max(1), lift, true);
}

thread_local! {
    /// 落地影**实际**外扩的缓存（左/上/右/下），键与 `SHADOWS` 同口径：
    /// σ 的 3σ 截断量、下沉、圆角、浓度、是否挖空。
    static BLEEDS: RefCell<HashMap<(i32, i32, i32, i32, bool), [i32; 4]>> =
        RefCell::new(HashMap::new());
}

/// 落地影相对面板本体四边的**实际**外扩（物理像素，alpha > 1/255 的最远一格）。
///
/// `shadow_reach` 的 3σ 是模糊核的截断，不是可见影的边界：σ=44、k=2 时它算出来
/// 每边两百多像素，四条带合计能把网格盖掉大半。这里直接量烘出来的那张位图
/// （同一套盒模糊 + 半色调），一套皮肤 / 一档 k 只量一次，之后滚动帧只读缓存。
/// 返回 `[左, 上, 右, 下]`；量不出来时退回 3σ（宁可大，不能小）。
pub fn shadow_bleed(k: f64, hole: bool) -> [i32; 4] {
    let s = shadow_reach(k);
    let lift = lift_px(k);
    let rad = Tokens::new(k).radius_of().max(1);
    let a = (crate::theme::visual().shadow_alpha().clamp(0.0, 1.0) * 1000.0).round() as i32;
    let key = (s, lift, rad, a, hole);
    if let Some(v) = BLEEDS.with(|m| m.borrow().get(&key).copied()) {
        return v;
    }
    // 面板取远大于 3σk：外扩只由模糊核决定，量一次对任意尺寸都成立。
    let (w, h) = (480, 480);
    let mut out = [s; 4];
    if let Some(bmp) = unsafe { shadow_bmp(w, h, rad, lift, s, hole) } {
        let mut bm = BITMAP::default();
        let got = unsafe {
            GetObjectW(
                HGDIOBJ(bmp.0),
                std::mem::size_of::<BITMAP>() as i32,
                Some(&mut bm as *mut _ as *mut core::ffi::c_void),
            )
        };
        if got != 0 && !bm.bmBits.is_null() && bm.bmBitsPixel == 32 {
            let ew = bm.bmWidth.max(1);
            let eh = bm.bmHeight.max(1);
            let stride = bm.bmWidthBytes.max(ew * 4);
            let px = bm.bmBits as *const u8;
            // 本体在缓冲里的位置：四周让出 s，再按 `lift` 下移。
            let (bl, bt, br, bb) = (s, s + lift, s + w, s + lift + h);
            let (mut x0, mut x1, mut y0, mut y1) = (br, bl, bb, bt);
            let mut any = false;
            for y in 0..eh {
                for x in 0..ew {
                    let off = (y * stride + x * 4 + 3) as usize;
                    if unsafe { *px.add(off) } > 1 {
                        any = true;
                        x0 = x0.min(x);
                        x1 = x1.max(x + 1);
                        y0 = y0.min(y);
                        y1 = y1.max(y + 1);
                    }
                }
            }
            if any {
                out = [
                    (bl - x0).max(0),
                    (bt - y0).max(0),
                    (x1 - br).max(0),
                    (y1 - bb).max(0),
                ];
            }
        }
        unsafe {
            let _ = DeleteObject(HGDIOBJ(bmp.0));
        }
    }
    BLEEDS.with(|m| {
        m.borrow_mut().insert(key, out);
    });
    out
}

/// 板块边缘那一圈：走 C/D 那两套方案（照 CSS 的图层模型画，见 frame.rs）。
///
/// 外描会落在 `r` 外面 1 CSS px（×2 后是 2 CSS px），所以调用方给的是**板块矩形本身**，
/// 不用自己往外让 —— 让了等于让两遍。菜单、卡片那种小圆角仍走 `ring()`，不归这里管。
pub unsafe fn border(hdc: HDC, r: &RECT, rad: i32, c: u32) {
    match crate::frame::style() {
        // 外圈那 1px 用调用方给的 `c`（= 皮肤 `sf.hair` / `Pal::edge`），不再钉死近黑；
        // 内圈与上缘那两层几何、色阶照旧。
        Some(st) => crate::frame::paint_edge(hdc, r, rad, st, c),
        // `sf.frame=0`：装饰边框整套不画。板块的结构线由调用方按 `Sides` 的单边
        // 或这条 1px 发丝线收，不再套 C/D 那两层（那正是相接版面上暗缝的来源）。
        None => stroke_round(hdc, r, rad, c, 1, 255),
    }
}

/// 同一条边，但不要 D 顶上那道渐变。给列表这种整块滚动的大面子的：
/// 渐变按面板高 18% 铺，九百像素高的列表就是一百六十像素的浅色薄纱盖在最上面一行卡片上
/// —— 滚动时看得最清楚，就是"列表最上面一层浅色渐变蒙版"（他 2026-11-02 连报四次）。
pub unsafe fn border_flat(hdc: HDC, r: &RECT, rad: i32, c: u32) {
    match crate::frame::style() {
        Some(st) => crate::frame::paint_flat_edge(hdc, r, rad, st, c),
        None => stroke_round(hdc, r, rad, c, 1, 255),
    }
}

/// 面本体那一笔：**糊影 + 色纱**。全软件只此一份。
///
/// `src == Some` 时糊影贴的是预烘好的那张（左栏展开、缓存烘底），否则现算 `blur`；
/// 掺色永远是同一个 `blend(.., p.tint, p.alpha)`，不再有第二套 alpha 算式。
unsafe fn lay_face(hdc: HDC, r: &RECT, p: &Pane, src: Option<&Frost>) {
    match src {
        Some(f) => frost_blit(hdc, f, r),
        None => blur(hdc, r, p.blur),
    }
    blend(hdc, r, p.tint, p.alpha);
}


/// 预烘糊影的代号：就是那张位图本身。同一块矩形重新烘过（滚动/墙变了）
/// 会拿到新的位图句柄，代号跟着变——缓存面不会把旧糊影当成新的接着用。
fn frost_key(f: Option<&Frost>) -> u64 {
    match f {
        None => 0,
        // 句柄按对象对齐、低位恒为 0，`| 1` 只是把 0 号空位让出来。
        Some(f) => (f.bmp.0 as usize as u64) | 1,
    }
}

/// [`face_body`] 带缓存的那一支：`bg` 是调用方给的"这一帧面板底下是什么"令牌。
/// 令牌一样就没必要重算同一张面；令牌不一样宁可重烘一次，绝不贴旧背景。
unsafe fn face_body_bg(hdc: HDC, r: &RECT, p: &Pane, src: Option<&Frost>, bg: Option<u64>) {
    let rad = p.radius.max(1);
    // 不糊就只剩一层色纱：直接按覆盖率铺，连离屏面都不用开。
    if src.is_none() && p.blur < 2 {
        if p.alpha > 0 {
            fill_round(hdc, r, rad, rad, p.tint, p.alpha);
        }
        return;
    }
    // 预烘的那张已经糊过了，不再外扩邻居；现算的才要 `p.blur` 那一圈采样余量。
    let m = if src.is_some() { 0 } else { p.blur };
    if let Some(bg) = bg {
        let key = PanelKey {
            l: r.left,
            t: r.top,
            w: r.right - r.left,
            h: r.bottom - r.top,
            radius: rad,
            tint: p.tint,
            alpha: p.alpha,
            blur: p.blur,
            bg,
            src: frost_key(src),
        };
        if let Some((bmp, sm)) = face_hit(&key) {
            blit_face(hdc, r, bmp, sm);
            return;
        }
        if let Some(l) = round_layer_bmp(hdc, r, rad, m, |mem| lay_face(mem, r, p, src)) {
            // 存进缓存的那张归缓存所有，不能再删；没存下的（关掉缓存 / 超上限）当场释放。
            let kept = face_put(key, &l);
            blit_face(hdc, r, l.bmp, l.m);
            if !kept {
                let _ = DeleteObject(HGDIOBJ(l.bmp.0));
            }
            return;
        }
    }
    // 糊影 + 色纱整块先落在离屏面上，最后按覆盖率贴回：弧上是 256 档过渡，
    // 不再用 `CreateRoundRectRgn` 那种 1-bit 裁剪（那正是真机上"正面框还是锯齿"的来源）。
    let ok = round_layer(hdc, r, rad, m, |mem| lay_face(mem, r, p, src));
    if !ok {
        // 离屏面都开不出来时才退化：只铺那层色纱，不再用区域裁剪造硬边。
        if let Some(f) = src {
            frost_blit(hdc, f, r);
        }
        if p.alpha > 0 {
            fill_round(hdc, r, rad, rad, p.tint, p.alpha);
        }
    }
}

/// **全软件唯一的"面"入口**：一层"糊影 + 按 `sf.opacity` 掺 `sf.tint`"的链。
///
/// - `alpha == 0`：这一层不铺（露出后面的内容），发丝边与落地影仍由几何槽位画；
/// - `alpha == 255`：实底，圆角裁 + 直接填色，不磨砂、不上纱；
/// - 中间档：唯一一次 [`face_body`]（缩小盒模糊糊影 + 按 alpha 掺色）。
///
/// 四栏（`pane_slab` / `pane_clear`）、菜单与对话框壳（`ui::dialog::shell`）、
/// 目录树浮层、图标悬停气泡都只调这一处；颜色与 alpha 不再有第二个算式。
/// 圆角 / 描边 / 落地影 / 单边这些**几何**仍按各槽位分支，不在这里。
pub unsafe fn panel_face(hdc: HDC, r: &RECT, p: &Pane) {
    face_under(hdc, r, p, None, None);
}

/// 带缓存的面入口：`bg` 是这一帧面板底下那份背景的令牌（见 [`face_body_bg`]）。
/// 只给四栏/树/右栏这类"面板底下是墙 + 格子、令牌能说清"的调用点用。
pub unsafe fn panel_face_cached(hdc: HDC, r: &RECT, p: &Pane, bg: u64) {
    face_under(hdc, r, p, None, Some(bg));
}

/// 用一张**已经糊好的整屏糊影**当面：圆角、色纱、alpha 语义仍走同一条面链，
/// 只是把"从当前画面采样再糊"换成"按位置从 `f` 里取一块"。
///
/// 拖动浮层专用。拖动期间浮层底下那份背景一动不动（就是 `base_nd` 那张底图），
/// 糊一次整屏就能给任意位置用：每帧只剩一次 1/4 缩放贴图 + 掺纱（2ms 上下），
/// 而不是每帧重新糊一块（16ms）。
///
/// 注意**不能**改成"把上一帧的框内像素整块搬过来"：磨砂内容是按位置从背景里采的，
/// 搬过来就等于玻璃贴在屏上不动、只有框在滑，一眼就能看出玻璃没重绘。
pub unsafe fn panel_face_frost(hdc: HDC, r: &RECT, p: &Pane, f: &Frost) {
    face_under(hdc, r, p, Some(f), None);
}

/// [`panel_face`] 的内部实现。`src` 只有 `pane_frost` 那一支会传预烘好的糊影，
/// alpha 语义（0 不铺 / 255 实底 / 中间掺纱）三支完全共用，不按来源分叉。
unsafe fn face_under(hdc: HDC, r: &RECT, p: &Pane, src: Option<&Frost>, bg: Option<u64>) {
    if muted() {
        return;
    }
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || h <= 0 {
        return;
    }
    if p.alpha == 0 {
        return;
    }
    if p.alpha == 255 {
        let rad = p.radius.max(1);
        fill_round(hdc, r, rad, rad, p.tint, 255);
        return;
    }
    face_body_bg(hdc, r, p, src, bg);
}

/// 画一块悬浮玻璃。调用顺序：先画底下的内容，再画玻璃。
///
/// **面先铺、影后投**（影只铺在本体外面，和 `pane_clear_bg` 那条路同一个顺序）：
/// `panel_face` 是从目标面上抄一块底再糊的，影要是先投，抄到的那块底里就带着
/// 刚投下去的黑影，糊完再掺 5.5% 的纱仍然是"背景 × 0.28"——整块面被自己的影
/// 压暗一档，和四栏、对话框对不上（他 2026-11-10 报的"菜单和窗口的透明效果
/// 不一样"）。影本来就被面盖住看不见，压在面里只会把颜色带偏。
pub unsafe fn pane(hdc: HDC, r: &RECT, p: &Pane) {
    if muted() {
        return;
    }
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || h <= 0 {
        return;
    }
    face_under(hdc, r, p, None, None);
    if p.lift > 0 {
        shadow_clip(hdc, r, w, h, p.radius.max(1), p.lift, true);
    }
    if p.edge != 0 {
        border(hdc, r, p.radius.max(1), p.edge);
    }
}

/// 同一块玻璃，但落地影只铺在本体**外面**（本体那一块挖空），而且先落本体、再投影、
/// 最后描边——这个顺序和 `pane_cached` 那条路摆出来的层次是一样的。
/// 每帧现算模糊的那些帧要走这条：`pane` 是"先投影、后糊本体"，糊的源里带着刚投下去
/// 的那圈影，本体就被自己的影压暗一档；而 `pane_cached` 糊的是干净的墙，两条路出来的
/// 颜色对不上。本体本来就是糊出来的一张不透明底，影压在它里面本来就看不见——看不见
/// 的那一笔反倒把颜色带偏，那就干脆别压。
pub unsafe fn pane_ring(hdc: HDC, r: &RECT, p: &Pane) {
    pane_ring_bg(hdc, r, p, None);
}

pub unsafe fn pane_ring_cached(hdc: HDC, r: &RECT, p: &Pane, bg: u64) {
    pane_ring_bg(hdc, r, p, Some(bg));
}

unsafe fn pane_ring_bg(hdc: HDC, r: &RECT, p: &Pane, bg: Option<u64>) {
    if muted() {
        return;
    }
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || h <= 0 {
        return;
    }
    face_under(hdc, r, p, None, bg);
    if p.lift > 0 {
        shadow_clip(hdc, r, w, h, p.radius.max(1), p.lift, true);
    }
    if p.edge != 0 {
        border(hdc, r, p.radius.max(1), p.edge);
    }
}

/// 一块全透的板：底下露什么就是什么，本体那一层糊根本不画，只留落地影和发丝边。
/// 主界面的顶条、左栏、右栏、底坞走这一档（他 2026-11-02 定："底图本身就是一张磨砂
/// 的地图，不用在磨砂上再磨砂"）。这一档便宜在两块：不用从底图上抄一块下来、也不用
/// 缩小糊三遍，四块栏一帧就是四次描边 + 四次影，首帧那 180 毫秒直接没有了。
/// 还要糊的只剩两类：压住缩略图的浮层（左栏指上去展开、查看窗下栏）和菜单、独立窗口。
/// `p.edge == 0` 时连边都不描，由调用方收尾（`rounded()` 那一档四角要先还原底图）。
pub unsafe fn pane_clear(hdc: HDC, r: &RECT, p: &Pane) {
    pane_clear_bg(hdc, r, p, None);
}

pub unsafe fn pane_clear_cached(hdc: HDC, r: &RECT, p: &Pane, bg: u64) {
    pane_clear_bg(hdc, r, p, Some(bg));
}

unsafe fn pane_clear_bg(hdc: HDC, r: &RECT, p: &Pane, bg: Option<u64>) {
    if muted() {
        return;
    }
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || h <= 0 {
        return;
    }
    // 影只许铺在本体**外面**。以前本体是一张不透明糊底，影铺进矩形里面也会被它盖掉；
    // 本体现在不画了，再按老口径整块投，整条栏就被自己的影压暗一档（他 2026-11-02：
    // "改成透明以后下面的阴影都出来了，板块都变暗了"）。
    if p.lift > 0 {
        shadow_clip(hdc, r, w, h, p.radius.max(1), p.lift, true);
    }
    // 本体那一层只走唯一的面入口 `panel_face`：`alpha=0` 不铺（露出底图），
    // `alpha=255` 铺实底，中间档糊影 + 色纱。这里不再自己算 alpha、也不再自己 `blend`。
    face_under(hdc, r, p, None, bg);
    if p.edge != 0 {
        border(hdc, r, p.radius.max(1), p.edge);
    }
}

/// 一块实底板要描哪几条边。参数组 B（相接 / 直角）里四块板首尾相连，
/// 每块只画**朝内**的那一条分隔线（顶条画底边、左栏画右边、右栏画左边、底坞画顶边），
/// 不能四边全描——两条板的整圈边在 gap=0 的接缝上会并成 2px 双线，看起来像一条暗缝。
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Sides {
    pub left: bool,
    pub top: bool,
    pub right: bool,
    pub bottom: bool,
}

impl Sides {
    pub const NONE: Sides = Sides {
        left: false,
        top: false,
        right: false,
        bottom: false,
    };
    pub const BOTTOM: Sides = Sides {
        left: false,
        top: false,
        right: false,
        bottom: true,
    };
    pub const RIGHT: Sides = Sides {
        left: false,
        top: false,
        right: true,
        bottom: false,
    };
    pub const LEFT: Sides = Sides {
        left: true,
        top: false,
        right: false,
        bottom: false,
    };
    pub const TOP: Sides = Sides {
        left: false,
        top: true,
        right: false,
        bottom: false,
    };
}

/// 板块描边色：就是全软件那一支边框色（`Pal::edge` ← `BorderRole::Control`）。
/// 皮肤文件里的 `sf.edge` 已经撤掉——那是边框的第二支色，改一支栏调不动全场。
pub fn edge_color(skin: &crate::theme::Skin) -> u32 {
    pal(skin).edge
}

/// 第 7 色：上下左右四条栏那道 1px 细边框。显式 `sf.hair` 优先；0 = 回落到
/// 全软件那一支 `edge_color`（控件描边、卡片边、分隔线仍读 `edge_color`，不受它影响）。
pub fn bar_edge(skin: &crate::theme::Skin) -> u32 {
    let c = crate::theme::visual().hair();
    if c != 0 { c } else { edge_color(skin) }
}

/// 四栏那道 1px 细边框这一帧画不画：皮肤 `L.<栏>.stroke=0` 时默认不画；
/// 但**显式设了第 7 色就要画**——设置页那枚「四栏细边框色」不能调了没反应
/// （他 2026-11-09 报的：那些皮肤全写着 `stroke=0`，颜色调了也看不见）。
pub fn bar_edge_on(stroke: i32, skin: &crate::theme::Skin) -> u32 {
    if stroke == 0 && crate::theme::visual().hair() == 0 {
        0
    } else {
        bar_edge(skin)
    }
}

/// 上下栏那条竖向分割线的一整套参数（他 2026-11-07：上栏要跟下栏一个样）。
/// 返回 `(整格宽, 线宽, 线高)`：整格宽 = 线宽 + 两侧留白，排布局时按它扣位置；
/// 线本身由 [`vsep`] 画。各处**不许**再自己算第二份数值。
///
/// `tall` 选线高档：`false` 是图标档（下栏、面包屑段间，线高 18/24——和 18 的
/// 图标一个头）；`true` 是胶囊档（上栏组间，线高 26——查找胶囊多高线就多高。
/// 上栏比下栏高，组边的胶囊/槽都在 26 这档，还按图标档画就显得断了，他 2026-11-08）。
/// 分隔线线宽（**物理像素**，横竖两支线共用这一个数）。
///
/// 2 设计像素在 125% / 150% 缩放下会被 `round` 抬成 3 物理像素，看着比 2 粗一截
/// （他 2026-11-28 一眼看出来「不止 2 个像素」）。细线这种像素级的东西按物理像素定档：
/// 150% 以内恒 2，175% 才涨到 3，200% 是 3。横的（页签底线、分组线）和竖的
/// （上下栏组间、左栏图标组间、表头列缝）都从这里取，不会再各自算一次。
pub fn rule_lw(k: f64) -> i32 {
    ((1.5 * k).round() as i32).max(2)
}

pub fn vsep_metrics(s: &crate::theme::Theme, tall: bool) -> (i32, i32, i32) {
    let k = s.scale;
    let clean = crate::frame::style().is_none();
    let lw = rule_lw(k);
    // 两侧留白：干净版式按稿子 .dsep 的 8，其余按 5；线高 18 / 24。
    // 图标侧再整体加 2 设计像素，并叠 `g.icon` 超过 18 的那一截——线居中，两边一起长，
    // 不会因为图标变大而压到图标上（他 2026-11-08 要的图标间距联动）。
    let base = if clean {
        (8.0 * k).round() as i32
    } else {
        (5.0 * k).round() as i32
    };
    let grow = (2.0 * k).round() as i32
        + (((crate::theme::visual().icon() - crate::ui::tokens::ICON_LOGIC).max(0.0)) * k)
            .round()
            .max(0.0) as i32;
    let m = base + grow;
    let h = match (tall, clean) {
        (true, _) => (26.0 * k).round() as i32,
        (false, true) => (18.0 * k).round() as i32,
        (false, false) => (24.0 * k).round() as i32,
    };
    (lw + m * 2, lw, h)
}

/// 一条竖向分割线：直角端点，在 `top..bottom` 里竖直取中，`x` 是线左缘。
/// 线宽与颜色全软件只有一份（[`vsep_metrics`] + 这里）：2 设计像素，
/// 颜色就是字体那一支灰（`TextRole::Faint` = 四支笔里的 `four[2]`），
/// 上栏组间、下栏组间、左栏图标组间、表头列缝全走它，不再按版式分两支色。
pub unsafe fn vsep(hdc: HDC, s: &crate::theme::Theme, x: i32, top: i32, bottom: i32, tall: bool) {
    let (_, lw, h) = vsep_metrics(s, tall);
    let y0 = top + (bottom - top - h) / 2;
    let c = s.skin.text(crate::ui::palette::TextRole::Faint);
    let r = RECT {
        left: x,
        top: y0,
        right: x + lw,
        bottom: (y0 + h).max(y0 + 1),
    };
    fill_solid(hdc, &r, c);
}

thread_local! {
    /// 字标那支字（24 设计像素加粗）按字面缓存：三扇窗每帧都画，不能每帧重建。
    static BRAND_FONTS: RefCell<Vec<(String, isize)>> = const { RefCell::new(Vec::new()) };
}

unsafe fn brand_font(face: &str, px: i32) -> HFONT {
    let key = format!("{face}|{px}");
    if let Some(h) =
        BRAND_FONTS.with(|c| c.borrow().iter().find(|(k, _)| *k == key).map(|(_, h)| *h))
    {
        return HFONT(h as *mut core::ffi::c_void);
    }
    let f = crate::ui::fonts::make(face, px, true);
    BRAND_FONTS.with(|c| c.borrow_mut().push((key, f.0 as isize)));
    f
}

/// 字标那一段占多宽：`Xsee` 的字宽 + 右侧组间分隔线的一整格（线宽 + 两侧留白）。
/// 条高参与运算是因为分隔线两侧的留白随顶条高度走，和主窗那一段同一个口径。
pub unsafe fn brand_w(hdc: HDC, t: &crate::theme::Theme, bar_h: i32) -> i32 {
    brand_w_at(hdc, t, bar_h, 1.0)
}

/// 小窗标题栏那枚缩过的字标占多宽：与 [`brand_small`] 同一份量法，
/// 居中摆放前先用它算净宽。
pub unsafe fn brand_small_w(hdc: HDC, t: &crate::theme::Theme, bar_h: i32) -> i32 {
    brand_w_at(hdc, t, bar_h, BRAND_SMALL)
}

unsafe fn brand_w_at(hdc: HDC, t: &crate::theme::Theme, bar_h: i32, pct: f64) -> i32 {
    let k = t.scale;
    let u = ((bar_h as f64) / (44.0 * k)).clamp(0.75, 1.8);
    let font = brand_font(&t.face, (24.0 * k * pct).round() as i32);
    let w = crate::ui::paint_gdi::measure(hdc, "Xsee", font)
        .0
        .max(crate::ui::paint_gdi::measure(hdc, "X", font).0)
        .max(8);
    let (sep_w, sep_lw, _) = vsep_metrics(t, false);
    let sep = sep_lw + (((sep_w - sep_lw) as f64) * pct).round() as i32;
    let dash = (5.0 * u * k * pct).round() as i32;
    w + sep + 2 * dash
}

/// 字标悬停波浪（方案 04）的总时长：X 起跳、s/e/e 依次上浮、底线扫过。
/// 稿子那组关键帧原为 0.62 秒，他 2026-11-10 说慢，整体缩一档。下面各段都按
/// 这个总时长的比例分摊，换速度只改这一处。
pub const BRAND_WAVE_DUR: f64 = 0.40;

/// 一段关键帧的时间→值映射。CSS 默认逐段套同一条缓动，这里也逐段套，
/// 不拿整条时间线一把梭——否则中途那几个回弹点会被抹平。
fn wave_key(t: f64, keys: &[(f64, f64)]) -> f64 {
    if t <= keys[0].0 {
        return keys[0].1;
    }
    for pair in keys.windows(2) {
        let (t0, v0) = pair[0];
        let (t1, v1) = pair[1];
        if t <= t1 {
            let span = t1 - t0;
            let p = if span <= 0.0 {
                1.0
            } else {
                ((t - t0) / span).clamp(0.0, 1.0)
            };
            return v0 + (v1 - v0) * crate::anim::ease_rail(p);
        }
    }
    keys[keys.len() - 1].1
}

/// 四个字母这一帧的纵向偏移（设计像素，负数 = 上浮）。
/// 各段按总时长分摊（X 占 0.806、每个字母 0.742、s/e/e 晚 0.065/0.161/0.258），
/// 关键帧比例照稿子那四条，只是整体节奏跟着 [`BRAND_WAVE_DUR`] 走。
fn brand_wave_dy(secs: f64, k: f64) -> [i32; 4] {
    let key = |u: f64| {
        wave_key(
            u.clamp(0.0, 1.0),
            &[(0.0, 0.0), (0.42, -3.0), (0.72, 1.0), (1.0, 0.0)],
        )
    };
    let x = wave_key(
        (secs / (BRAND_WAVE_DUR * 0.806)).clamp(0.0, 1.0),
        &[(0.0, 0.0), (0.35, -3.0), (0.60, 1.0), (1.0, 0.0)],
    );
    let span = BRAND_WAVE_DUR * 0.742;
    let s = key((secs - BRAND_WAVE_DUR * 0.065) / span);
    let e1 = key((secs - BRAND_WAVE_DUR * 0.161) / span);
    let e2 = key((secs - BRAND_WAVE_DUR * 0.258) / span);
    [
        (x * k).round() as i32,
        (s * k).round() as i32,
        (e1 * k).round() as i32,
        (e2 * k).round() as i32,
    ]
}

/// 底线这一帧的 (横向缩放, 不透明度)：0 → 0.18 淡入，0.70 扫满，总时长内收干净。
fn brand_wave_sweep(secs: f64) -> (f64, f64) {
    let u = (secs / BRAND_WAVE_DUR).clamp(0.0, 1.0);
    let sx = wave_key(u, &[(0.0, 0.0), (0.70, 1.0), (1.0, 1.0)]);
    let a = wave_key(u, &[(0.0, 0.0), (0.18, 1.0), (0.70, 1.0), (1.0, 0.0)]);
    (sx, a)
}

/// 底线外那层虚影（方案 04）。稿子里那条底线是
/// `linear-gradient(90deg,transparent,acc 28%,acc 72%,transparent)`，外面还压着
/// `box-shadow:0 0 8px rgba(acc,.38)` 的一圈绿雾。GDI 只会铺硬边实色块，照雕出来
/// 就是一根两头齐、四周没光的色条——他说"没有稿子里那道虚影"差的就是这层。
/// 这里按像素现算一张预乘点阵：横向照 28%/72% 的位置收成渐隐，纵向按高斯往外晕，
/// 最后一个 AlphaBlend 贴上。宽度每帧都在变（正在扫），不做缓存；一条 200×40
/// 也就几千格，逐帧算得起。
///
/// `core` 是底线条本体（不含外晕），`glow` 是外晕半径（物理像素），`a` 是这一帧的
/// 整体不透明度（0–1，扫完淡出靠它）。晕的浓淡照稿子的 .38，不跟着皮肤走。
unsafe fn sweep_glow(hdc: HDC, core: &RECT, c: u32, glow: i32, a: f64) {
    let cw = core.right - core.left;
    let ch = core.bottom - core.top;
    if cw <= 0 || ch <= 0 || glow <= 0 || a <= 0.004 {
        return;
    }
    let g = glow;
    let (w, h) = (cw + 2 * g, ch + 2 * g);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let Ok(dib) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
        return;
    };
    if bits.is_null() {
        let _ = DeleteObject(HGDIOBJ(dib.0));
        return;
    }
    let buf = std::slice::from_raw_parts_mut(bits as *mut u8, (w * h * 4) as usize);
    let (fr, fg, fb) = (
        ((c >> 16) & 255) as f64,
        ((c >> 8) & 255) as f64,
        (c & 255) as f64,
    );
    let reach = g as f64;
    let sigma = reach * 0.5;
    let half = ch as f64 * 0.5;
    for y in 0..h {
        // 到线中心的纵向距离：线芯内满档，出了线芯按高斯衰减，外缘再乘一道
        // 线性窗收到 0——不乘的话截断处会留一圈硬边。
        let dy = (y as f64 + 0.5 - h as f64 * 0.5).abs();
        let vert = if dy <= half {
            1.0
        } else {
            let t = dy - half;
            if t >= reach {
                continue;
            }
            0.38 * (-(t * t) / (2.0 * sigma * sigma)).exp() * (1.0 - t / reach)
        };
        if vert <= 0.002 {
            continue;
        }
        for x in 0..w {
            // 横向：照稿子的 0/28%/72%/100% 四个停点，两头线性收到全透明。
            let u = (x as f64 + 0.5 - g as f64) / cw as f64;
            if !(0.0..=1.0).contains(&u) {
                continue;
            }
            let fade = if u < 0.28 {
                u / 0.28
            } else if u > 0.72 {
                (1.0 - u) / 0.28
            } else {
                1.0
            };
            let al = vert * fade * a;
            if al <= 0.004 {
                continue;
            }
            let ai = (al * 255.0).round().clamp(0.0, 255.0) as u32;
            let i = ((y * w + x) * 4) as usize;
            buf[i] = (fb * ai as f64 / 255.0).round() as u8;
            buf[i + 1] = (fg * ai as f64 / 255.0).round() as u8;
            buf[i + 2] = (fr * ai as f64 / 255.0).round() as u8;
            buf[i + 3] = ai as u8;
        }
    }
    let src = CreateCompatibleDC(Some(hdc));
    let old = SelectObject(src, HGDIOBJ(dib.0));
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let _ = AlphaBlend(hdc, core.left - g, core.top - g, w, h, src, 0, 0, w, h, bf);
    SelectObject(src, old);
    let _ = DeleteObject(HGDIOBJ(dib.0));
    let _ = DeleteDC(src);
}

/// 左上角字标（Xsee）：软件名当 logo 用。主窗、查看窗、编辑窗共用这一支——
/// 位置从 `bar.left + pad_l` 起、24 设计像素恒加粗；X 走主题色本体、see 走正文黑档；
/// 右边一道组间分隔线。返回整段占用的宽度（含分隔线右侧留白），
/// 调用方后头的面包屑/文件名一律从 `bar.left + pad_l + 返回值` 起排。
///
/// 悬停波浪：`secs` 是本次悬停已经走过的秒数，`live=false` 时画静止态。
/// 返回的第二个矩形是整段字标（含分隔线）的命中区，宿主拿它判鼠标进没进去。
pub unsafe fn brand_wave(
    hdc: HDC,
    t: &crate::theme::Theme,
    bar: RECT,
    pad_l: i32,
    secs: f64,
    live: bool,
) -> (i32, RECT) {
    brand_impl(hdc, t, bar, pad_l, secs, live, 1.0)
}

/// 小窗标题栏那枚字标的缩放：标准字标的 80%。他 2026-11-10 定——除主窗、查看窗、
/// 编辑窗顶条这三处，其余窗标题栏里的 logo 都嫌大，统一缩两成。
pub const BRAND_SMALL: f64 = 0.8;

/// 小窗标题栏那枚字标：同一支字、同一道分隔线，整段（字、字距、底线、分隔线长度）
/// 按 [`BRAND_SMALL`] 同比例缩。小窗一律静态，没有悬停波浪。
pub unsafe fn brand_small(hdc: HDC, t: &crate::theme::Theme, bar: RECT, pad_l: i32) -> i32 {
    brand_impl(hdc, t, bar, pad_l, 0.0, false, BRAND_SMALL).0
}

unsafe fn brand_impl(
    hdc: HDC,
    t: &crate::theme::Theme,
    bar: RECT,
    pad_l: i32,
    secs: f64,
    live: bool,
    pct: f64,
) -> (i32, RECT) {
    use crate::ui::palette::{AccentRole, SkinRoles, TextRole};
    use windows::Win32::Graphics::Gdi::{DT_LEFT, DT_SINGLELINE, DT_VCENTER};
    let k = t.scale;
    let u = (((bar.bottom - bar.top) as f64) / (44.0 * k)).clamp(0.75, 1.8);
    let font = brand_font(&t.face, (24.0 * k * pct).round() as i32);
    let x = bar.left + pad_l;
    // 逐字画要按"前缀宽"取每一格的左右边界：直接量单个字母会丢掉前一个字带过来的字距。
    let xw = crate::ui::paint_gdi::measure(hdc, "X", font).0.max(1);
    let xsw = crate::ui::paint_gdi::measure(hdc, "Xs", font).0.max(xw);
    let xsew = crate::ui::paint_gdi::measure(hdc, "Xse", font).0.max(xsw);
    let w = crate::ui::paint_gdi::measure(hdc, "Xsee", font).0.max(xsew);
    let (sep_w, sep_lw, sep_h) = vsep_metrics(t, false);
    // 分隔线那一格也按同一比例缩：线宽保持 1 物理像素，两侧留白与线高跟着字标走。
    let sep = sep_lw + (((sep_w - sep_lw) as f64) * pct).round() as i32;
    let dash = (5.0 * u * k * pct).round() as i32;
    let acc = t.skin.accent(AccentRole::Base);
    let ink = t.skin.text(TextRole::Primary);
    let dy = if live { brand_wave_dy(secs, k) } else { [0; 4] };
    let cols = [acc, ink, ink, ink];
    let bounds = [x + xw, x + xsw, x + xsew, x + w];
    let mut left = x;
    for (i, (ch, bound)) in ["X", "s", "e", "e"].iter().zip(bounds).enumerate() {
        let off = dy[i];
        crate::ui::paint_gdi::text(
            hdc,
            &RECT {
                left,
                top: bar.top + off,
                right: bound,
                bottom: bar.bottom + off,
            },
            ch,
            cols[i],
            font,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER,
        );
        left = bound;
    }
    // 底线：从字标左端往右扫。位置压在字底下面一点，扫满后淡出。两头渐隐 +
    // 外圈绿雾一起交给 `sweep_glow`——单独铺一条实色块就是"没有虚影"的那个样子。
    if live {
        let (sx, a) = brand_wave_sweep(secs);
        let lw = (w as f64 * sx).round() as i32;
        if lw > 0 && a > 0.01 {
            let lh = ((1.5 * k * pct).round() as i32).max(1);
            let ly = bar.top + (bar.bottom - bar.top) / 2 + (14.0 * k * pct).round() as i32;
            let core = RECT {
                left: x,
                top: ly,
                right: x + lw,
                bottom: ly + lh,
            };
            let glow = ((8.0 * k * pct).round() as i32).max(2);
            sweep_glow(hdc, &core, acc, glow, a);
        }
    }
    // 组间分隔线：标准字标走 `vsep` 那支唯一的实现；缩过的那枚线高也按比例收，
    // 直接按 `bar` 中线摆一段，不再借 `vsep`（它内部按条高取固定线高，缩不了）。
    let sx = x + w + dash + (sep - sep_lw) / 2;
    if (pct - 1.0).abs() < f64::EPSILON {
        vsep(hdc, t, sx, bar.top, bar.bottom, false);
    } else {
        let hh = ((sep_h as f64 * pct).round() as i32).max(4);
        let y0 = bar.top + (bar.bottom - bar.top - hh) / 2;
        let c = if crate::frame::style().is_none() {
            t.skin.line
        } else {
            let p = pal(&t.skin);
            p.tint(p.pane, 0.14)
        };
        fill_solid(
            hdc,
            &RECT {
                left: sx,
                top: y0,
                right: sx + sep_lw,
                bottom: y0 + hh,
            },
            c,
        );
    }
    let all = w + sep + 2 * dash;
    (
        all,
        RECT {
            left: x,
            top: bar.top,
            right: x + all,
            bottom: bar.bottom,
        },
    )
}

/// 静止版字标：现有调用点不用改，悬停态走 [`brand_wave`]。
pub unsafe fn brand(hdc: HDC, t: &crate::theme::Theme, bar: RECT, pad_l: i32) -> i32 {
    brand_wave(hdc, t, bar, pad_l, 0.0, false).0
}

thread_local! {
    /// 当前窗口客户区原点在屏幕上的位置。每扇窗开画前由 `set_origin` 立一次；
    /// 空白区贴图按整屏铺，窗口只当取景框，多窗口之间图案连续。
    static BLANK_ORIGIN: Cell<(i32, i32)> = const { Cell::new((0, 0)) };
    /// 第 6 色贴图的原图（32 位 DIB），按路径缓存，路径变了才重解。
    static BLANK_SRC: RefCell<Option<(String, HBITMAP, i32, i32)>> = const { RefCell::new(None) };
    /// 按整屏尺寸铺好的那一张，路径 / 缩放方式 / 屏幕尺寸任一变化才重烘。
    static BLANK_SHEET: RefCell<Option<(String, i32, i32, i32, HBITMAP)>> = const { RefCell::new(None) };
}

/// 每扇窗口开画前调一次：记下客户区原点，供空白区贴图做全屏取景。
pub unsafe fn set_origin(hwnd: windows::Win32::Foundation::HWND) {
    let mut p = POINT { x: 0, y: 0 };
    let _ = ClientToScreen(hwnd, &mut p);
    BLANK_ORIGIN.with(|c| c.set((p.x, p.y)));
}

/// 空白区是否单独配过（颜色或贴图）。对话框正文只在配过时才铺，没配就保持原来的
/// 玻璃 / 实底，老皮肤像素不变。
pub fn blank_on() -> bool {
    crate::theme::visual().blank() != 0 || crate::theme::blank_img().is_some()
}

/// 空白区实际纯色：显式 `sf.blank` 优先；0 = 用调用点给的老角色色（缺键回落）。
pub fn blank_color(fallback: u32, skin: &crate::theme::Skin) -> u32 {
    let c = skin.surface(crate::ui::palette::Surface::Blank);
    if c != 0 { c } else { fallback }
}

fn screen_size() -> (i32, i32) {
    unsafe {
        (
            GetSystemMetrics(SM_CXSCREEN).max(1),
            GetSystemMetrics(SM_CYSCREEN).max(1),
        )
    }
}

/// 相对路径解析：先找皮肤目录，再找 exe 同级；绝对路径原样用。
/// 与 `sf.bg` 的图片解析走同一处口径。
fn asset_path(p: &str) -> std::path::PathBuf {
    let pb = std::path::PathBuf::from(p);
    if pb.is_absolute() {
        return pb;
    }
    let a = crate::theme::skin_dir().join(&pb);
    if a.exists() {
        return a;
    }
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join(&pb)))
        .unwrap_or(pb)
}

unsafe fn blank_src(path: &str) -> Option<(HBITMAP, i32, i32)> {
    let hit = BLANK_SRC.with(|c| {
        c.borrow().as_ref().and_then(
            |(p, b, w, h)| {
                if p == path { Some((*b, *w, *h)) } else { None }
            },
        )
    });
    if let Some(v) = hit {
        return Some(v);
    }
    let full = asset_path(path);
    let img = crate::encode::decode(full.to_str()?, false).ok()?;
    let (w, h) = (img.width() as i32, img.height() as i32);
    if w < 2 || h < 2 {
        return None;
    }
    let (dib, bits) = dib32(w, h)?;
    let px = img.as_raw();
    for i in 0..(w as usize * h as usize) {
        let o = i * 4;
        *bits.add(o) = px[o + 2];
        *bits.add(o + 1) = px[o + 1];
        *bits.add(o + 2) = px[o];
        *bits.add(o + 3) = 255;
    }
    BLANK_SRC.with(|c| {
        if let Some((_, old, _, _)) = c.borrow_mut().replace((path.to_string(), dib, w, h)) {
            let _ = DeleteObject(HGDIOBJ(old.0));
        }
    });
    Some((dib, w, h))
}

unsafe fn blank_sheet(hdc: HDC, path: &str, mode: i32) -> Option<HBITMAP> {
    let (sw, sh) = screen_size();
    let hit = BLANK_SHEET.with(|c| {
        c.borrow().as_ref().and_then(|(p, m, w, h, b)| {
            if p == path && *m == mode && *w == sw && *h == sh {
                Some(*b)
            } else {
                None
            }
        })
    });
    if let Some(v) = hit {
        return Some(v);
    }
    let (src, iw, ih) = blank_src(path)?;
    let (dst, _) = dib32(sw, sh)?;
    let mem = CreateCompatibleDC(Some(hdc));
    let sdc = CreateCompatibleDC(Some(hdc));
    let old_dst = SelectObject(mem, HGDIOBJ(dst.0));
    let old_src = SelectObject(sdc, HGDIOBJ(src.0));
    let _ = SetStretchBltMode(mem, HALFTONE);
    match mode {
        // 拉伸：一张图铺满整屏，窗口只取景。
        1 => {
            let _ = StretchBlt(mem, 0, 0, sw, sh, Some(sdc), 0, 0, iw, ih, SRCCOPY);
        }
        // 居中按比例：按整屏比例 cover，裁中间。
        2 => {
            let (cw, ch) = if (sw as f64 / sh as f64) >= (iw as f64 / ih as f64) {
                let ch = ((ih as f64) * (sw as f64) / (iw as f64)).round() as i32;
                (iw, ch.min(ih))
            } else {
                let cw = ((iw as f64) * (sh as f64) / (ih as f64)).round() as i32;
                (cw.min(iw), ih)
            };
            let (cx, cy) = ((iw - cw) / 2, (ih - ch) / 2);
            let _ = StretchBlt(
                mem,
                0,
                0,
                sw,
                sh,
                Some(sdc),
                cx,
                cy,
                cw.max(1),
                ch.max(1),
                SRCCOPY,
            );
        }
        // 平铺：以整屏为单位重复，起点是屏幕原点（不是窗口原点）。
        _ => {
            let mut y = 0;
            while y < sh {
                let mut x = 0;
                while x < sw {
                    let w = iw.min(sw - x);
                    let h = ih.min(sh - y);
                    let _ = BitBlt(mem, x, y, w, h, Some(sdc), 0, 0, SRCCOPY);
                    x += iw;
                }
                y += ih;
            }
        }
    }
    SelectObject(mem, old_dst);
    SelectObject(sdc, old_src);
    let _ = DeleteDC(mem);
    let _ = DeleteDC(sdc);
    BLANK_SHEET.with(|c| {
        if let Some((_, _, _, _, old)) =
            c.borrow_mut()
                .replace((path.to_string(), mode, sw, sh, dst))
        {
            let _ = DeleteObject(HGDIOBJ(old.0));
        }
    });
    Some(dst)
}

unsafe fn fill_blank_solid(hdc: HDC, r: &RECT, color: u32) {
    // `color` 是皮肤里的 0xRRGGBB（和设置页色块、十六进制文本同一个值），
    // 必须先经 `cref` 换成 COLORREF（0x00BBGGRR）；直接 `COLORREF(color)` 会把
    // 红蓝对调，界面落笔就成了设置页那个值的反色。
    let br = CreateSolidBrush(cref(color));
    FillRect(hdc, r, br);
    let _ = DeleteObject(HGDIOBJ(br.0));
}

/// **全软件空白区的唯一落笔。**
///
/// 在调用方指定的实底上叠 `sf.blank_img`：贴图按整屏尺寸铺一次后缓存，窗口按
/// 客户区在屏幕上的位置取景。底色不再读 `sf.blank`，由调用方先按四栏那支定好
/// （对话框正文、右栏页正文走这一支）。
pub unsafe fn blank_tex(hdc: HDC, r: &RECT, base: u32) {
    let w = (r.right - r.left).max(0);
    let h = (r.bottom - r.top).max(0);
    if w == 0 || h == 0 {
        return;
    }
    fill_blank_solid(hdc, r, base);
    blank_overlay(hdc, r);
}

/// 只叠 `sf.blank_img`，不铺任何底色：谁调用，底色就由谁所在的壳/板提供。
/// 对话框壳面、右栏板底已经是四栏那一档，这里再铺第二块实色就是同一块底上盖
/// 另一块底（用户点名不要的那种"同色覆盖"）。
pub unsafe fn blank_overlay(hdc: HDC, r: &RECT) {
    let w = (r.right - r.left).max(0);
    let h = (r.bottom - r.top).max(0);
    if w == 0 || h == 0 {
        return;
    }
    let Some(path) = crate::theme::blank_img() else {
        return;
    };
    let (sw, sh) = screen_size();
    let Some(sheet) = blank_sheet(hdc, &path, crate::theme::visual().blank_mode()) else {
        return;
    };
    let (ox, oy) = BLANK_ORIGIN.with(|c| c.get());
    let (sx, sy) = (ox + r.left, oy + r.top);
    let (cx0, cy0) = (sx.max(0), sy.max(0));
    let (cx1, cy1) = ((sx + w).min(sw), (sy + h).min(sh));
    if cx1 <= cx0 || cy1 <= cy0 {
        return;
    }
    let mem = CreateCompatibleDC(Some(hdc));
    let old = SelectObject(mem, HGDIOBJ(sheet.0));
    let _ = BitBlt(
        hdc,
        r.left + (cx0 - sx),
        r.top + (cy0 - sy),
        cx1 - cx0,
        cy1 - cy0,
        Some(mem),
        cx0,
        cy0,
        SRCCOPY,
    );
    SelectObject(mem, old);
    let _ = DeleteDC(mem);
}

/// **全软件空白区的唯一落笔。**
///
/// 纯色 = `sf.blank`（0 = 用 `fallback`，即各窗口原来的角色色，老皮肤像素不变）；
/// 贴图 = `sf.blank_img`，按整屏尺寸铺一次后缓存，窗口按客户区在屏幕上的位置取景，
/// 所以窗口缩放 / 移动 / 多窗口并存时图案不缩放、不重排。缩放方式 `sf.blank_mode`：
/// 0 平铺 / 1 拉伸 / 2 居中按比例。
pub unsafe fn blank(hdc: HDC, r: &RECT, skin: &crate::theme::Skin, fallback: u32) {
    let color = blank_color(fallback, skin);
    blank_tex(hdc, r, color);
}

/// 一栏的本体怎么画，**只由皮肤里那一块板的 `L.*.float` 定档**：
/// 浮起 = 糊影 + 落地影 + 整圈发丝边；通栏 = 按 `sf.opacity` 掺一层纱（到 1 铺实底）+
/// 只描朝内那一条分隔线。圆角、描边宽同样从这一块板的 `L.*` 取。
/// 面走 [`of`]——与右键菜单壳完全同一支（`sf.tint` + `sf.opacity` 的真 alpha）。
///
/// 主界面、编辑窗、查看窗、画布一律调这里，谁都不许自己挑画法：以前只有主界面读这条
/// 判据，编辑窗和查看窗把"浮胶囊"写死在画法里，主界面换成通栏它们就不动
/// （他 2026-11-06 定：栏的形式是一套系统、受皮肤控制，改主画面其他窗要跟着变，
/// 不是照着主画面重画一遍）。
pub unsafe fn bar_body(
    hdc: HDC,
    r: &RECT,
    skin: &crate::theme::Skin,
    g: &crate::ui::layout::Geom,
    k: f64,
    sides: Sides,
) {
    if muted() {
        return;
    }
    let float = g.float();
    // 与菜单壳同一支面（`of` = `sf.tint` + `sf.opacity` × 255 的真 alpha），
    // 这里只按这块板的 `L.*` 改几何：圆角、落不落影、描不描边。
    let mut p = of(skin, k);
    p.radius = g.radius_px(k, (r.bottom - r.top).max(1), Tokens::new(k).radius_of());
    p.lift = if float { lift_px(k) } else { 0 };
    if g.stroke() == 0 {
        p.edge = 0;
    }
    if float {
        pane(hdc, r, &p);
    } else {
        pane_slab(hdc, r, &p, sides);
    }
}

/// 实色铺一块直角矩形。实底皮肤给右栏这类「不走 `pane_*`」的面板垫底用，
/// 铺完再画内容，收边由调用方按 `Sides` 只画一条，避免整圈双线。
pub unsafe fn fill_solid(hdc: HDC, r: &RECT, c: u32) {
    fill_rect(hdc, r, c);
}

/// 实底板：按 `Sides` 只描指定的 1px 边，接缝不会出现双线。本体与 `pane_clear` 同一口径：
/// `p.alpha` 到 255 铺实色（`sf.opacity=1`），中间档掺一层纱，0 才只描边。
/// 圆角一律按 `p.radius` 收，半径 0 就是直角板。
pub unsafe fn pane_slab(hdc: HDC, r: &RECT, p: &Pane, sides: Sides) {
    pane_slab_bg(hdc, r, p, sides, None);
}

pub unsafe fn pane_slab_cached(hdc: HDC, r: &RECT, p: &Pane, sides: Sides, bg: u64) {
    pane_slab_bg(hdc, r, p, sides, Some(bg));
}

unsafe fn pane_slab_bg(hdc: HDC, r: &RECT, p: &Pane, sides: Sides, bg: Option<u64>) {
    if muted() {
        return;
    }
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || h <= 0 {
        return;
    }
    if p.lift > 0 {
        shadow_clip(hdc, r, w, h, p.radius.max(1), p.lift, true);
    }
    // 本体只走唯一的面入口：四栏、菜单、气泡、树、对话框壳同一套 alpha 语义。
    face_under(hdc, r, p, None, bg);
    if p.edge != 0 {
        let e = 1;
        if sides.top {
            fill_rect(
                hdc,
                &RECT {
                    left: r.left,
                    top: r.top,
                    right: r.right,
                    bottom: r.top + e,
                },
                p.edge,
            );
        }
        if sides.left {
            fill_rect(
                hdc,
                &RECT {
                    left: r.left,
                    top: r.top,
                    right: r.left + e,
                    bottom: r.bottom,
                },
                p.edge,
            );
        }
        if sides.right {
            fill_rect(
                hdc,
                &RECT {
                    left: r.right - e,
                    top: r.top,
                    right: r.right,
                    bottom: r.bottom,
                },
                p.edge,
            );
        }
        if sides.bottom {
            fill_rect(
                hdc,
                &RECT {
                    left: r.left,
                    top: r.bottom - e,
                    right: r.right,
                    bottom: r.bottom,
                },
                p.edge,
            );
        }
    }
}

// ── 动效期间的玻璃：底烘一次，按进度裁着贴 ─────────────────────────────
//
// 浏览器做 backdrop-filter 是"背景层光栅化一次、动效只改裁剪"；这一版以前每帧
// 重算一遍模糊，左栏展开一帧 12 ms，16 ms 的帧预算被它吃掉快八成，一次别的
// 事情挤进来就丢帧——这就是"0.22 s 的动效看着卡"的来路。
//
// 下面这两件是配套的：`frost_bake` 把一块区域的糊影烘成位图（连同往外一圈邻居，
// 和 `blur()` 同一口径），`frost_blit` 每帧只把要贴的那一块拷过去。
// 只烘"糊"这一步，掺色、圆角、描边、投影仍旧每帧现画——那几笔是纯 GDI，
// 加起来不到半毫秒，而且这样栏子半展开时右缘的圆角才是对的。

/// 一块烘好的糊影：bmp 覆盖 `r` 往外扩 margin 的那一圈，x/y 是它的窗口坐标。
#[derive(Clone, Copy)]
pub struct Frost {
    pub bmp: HBITMAP,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

pub unsafe fn frost_bake(src: HDC, r: &RECT, radius: i32) -> Option<Frost> {
    if muted() {
        return None;
    }
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if radius < 2 || w < 8 || h < 8 {
        return None;
    }
    // 往外那一圈：和 blur() 一样，半径多大就取多远，不越过客户区。
    let b = bounds();
    let m = if b.right > b.left && b.bottom > b.top {
        radius
            .min(r.left - b.left)
            .min(r.top - b.top)
            .min(b.right - r.right)
            .min(b.bottom - r.bottom)
            .max(0)
    } else {
        0
    };
    let (x, y) = (r.left - m, r.top - m);
    let (ew, eh) = (w + m * 2, h + m * 2);
    let sw = (ew / 4).max(1);
    let sh = (eh / 4).max(1);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: sw,
            biHeight: -sh,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let Ok(dib) = CreateDIBSection(Some(src), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
        return None;
    };
    if bits.is_null() {
        let _ = DeleteObject(HGDIOBJ(dib.0));
        return None;
    }
    let mem = CreateCompatibleDC(Some(src));
    let old = SelectObject(mem, HGDIOBJ(dib.0));
    let _ = SetStretchBltMode(mem, COLORONCOLOR);
    let _ = SetBrushOrgEx(mem, 0, 0, None);
    let _ = StretchBlt(mem, 0, 0, sw, sh, Some(src), x, y, ew, eh, SRCCOPY);
    let _ = GdiFlush();
    let n = (sw * sh * 4) as usize;
    let buf = std::slice::from_raw_parts_mut(bits as *mut u8, n);
    let rad = ((radius as f64 / 3.0).round() as usize).max(1);
    let mut tmp = vec![0u8; n];
    box_pass(buf, &mut tmp, sw as usize, sh as usize, rad, false, false);
    box_pass(&tmp, buf, sw as usize, sh as usize, rad, true, false);
    box_pass(buf, &mut tmp, sw as usize, sh as usize, rad, false, false);
    buf.copy_from_slice(&tmp);
    SelectObject(mem, old);
    let _ = DeleteDC(mem);
    Some(Frost {
        bmp: dib,
        x,
        y,
        w: ew,
        h: eh,
    })
}

/// 把烘好的糊影贴进 `r`（窗口坐标）。r 必须落在烘的时候那一块里面。
/// 烘的那张只有 1/4 大（见 `frost_bake`），所以取源那一块时坐标和宽高都要按 1/4 折算，
/// 再缩放贴回 `r` 的尺寸——以前拿原尺寸的偏移去 BitBlt，源上一大半在界外，只能贴出
/// 栏子左边约四分之一宽的一条，就是悬停展开时那"一长条色块"。
pub unsafe fn frost_blit(hdc: HDC, f: &Frost, r: &RECT) {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || h <= 0 {
        return;
    }
    let (bw, bh) = ((f.w / 4).max(1), (f.h / 4).max(1));
    let sx = ((r.left - f.x) / 4).clamp(0, bw - 1);
    let sy = ((r.top - f.y) / 4).clamp(0, bh - 1);
    let sw = ((((r.right - f.x + 3) / 4).min(bw)) - sx).max(1);
    let sh = ((((r.bottom - f.y + 3) / 4).min(bh)) - sy).max(1);
    let mem = CreateCompatibleDC(Some(hdc));
    let old = SelectObject(mem, HGDIOBJ(f.bmp.0));
    let _ = SetStretchBltMode(hdc, HALFTONE);
    let _ = SetBrushOrgEx(hdc, 0, 0, None);
    let _ = StretchBlt(hdc, r.left, r.top, w, h, Some(mem), sx, sy, sw, sh, SRCCOPY);
    SelectObject(mem, old);
    let _ = DeleteDC(mem);
}

/// 用烘好的糊影顶替 `face()` 里那一步模糊：圆角裁剪 + 贴糊影 + 掺色 + 描边，
/// 落地影照旧先落。出来的像素和 `pane()` 一模一样，只差底下是烘的时候那一瞬的内容。
pub unsafe fn pane_frost(hdc: HDC, r: &RECT, p: &Pane, f: &Frost) {
    pane_frost_bg(hdc, r, p, f, None);
}

pub unsafe fn pane_frost_cached(hdc: HDC, r: &RECT, p: &Pane, f: &Frost, bg: u64) {
    pane_frost_bg(hdc, r, p, f, Some(bg));
}

unsafe fn pane_frost_bg(hdc: HDC, r: &RECT, p: &Pane, f: &Frost, bg: Option<u64>) {
    if muted() {
        return;
    }
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || h <= 0 {
        return;
    }
    // 影只铺在本体外面：洞挖掉（和 `pane_ring`/`pane_clear`/`pane_slab` 同一口径）。
    // 以前这里走 `shadow()` 整片，alpha 低的主题下面那层黑影会从本体里透出来，
    // 看着就是左栏张开时贴身一圈黑。
    if p.lift > 0 {
        shadow_clip(hdc, r, w, h, p.radius.max(1), p.lift, true);
    }
    let rad = p.radius.max(1);
    // 糊影是预烘好的那张，贴上来之后接同一条唯一的面链（圆角、alpha 语义不分叉）。
    face_under(hdc, r, p, Some(f), bg);
    border(hdc, r, rad, p.edge);
}

/// 把矩形那一圈的四角收圆：面板里的行、色块是按方格子画的，画完在外面补一层
/// 背景色，圆角外的部分就退回背景。outside 是这块面板外面压着的那一层颜色。
/// 补的那一层同样按覆盖率混（`255 - cov`），圆角外沿有亚像素过渡，不是一刀切。
pub unsafe fn round_off(hdc: HDC, r: &RECT, rad: i32, outside: u32) {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if rad <= 0 || w <= 0 || h <= 0 {
        return;
    }
    let mask = cov_mask(w, h, rad, rad);
    blit_mask(hdc, r, w, h, outside, 255, &mask, true);
}

thread_local! {
    /// 这一帧能安全采样的范围（客户区）。模糊要往外多取一圈半径——见 `blur()`。
    static BOUNDS: std::cell::Cell<RECT> =
        const { std::cell::Cell::new(RECT { left: 0, top: 0, right: 0, bottom: 0 }) };
}

/// 每帧开画之前把客户区报进来：模糊源最多取到这儿，再往外就是没画过的黑。
pub fn set_bounds(r: RECT) {
    BOUNDS.with(|b| b.set(r));
}

fn bounds() -> RECT {
    BOUNDS.with(|b| b.get())
}

/// 稿子每一块玻璃都带 `backdrop-filter: blur(...)`：透出来的不是底下的内容，是底下内容的糊影。
/// 只缩不放（老写法）留下的是半色调块，眼睛仍认得清底下是什么，看起来就像半透明；
/// 这里在三遍盒模糊里把轮廓彻底抹掉。
/// `radius` 是物理像素的模糊半径（稿子 blur(26px) 在 125% 屏上是 32），0 或太小就跳过。
///
/// 2026-11-01：糊影源往外多取一圈 `radius`。只取浮片自己那块时，四边被 clamp 成
/// 自己边缘的颜色，结果恒等于"这块区域的平均色"——再大的半径也只是把那块区域
/// 越抹越平，看着像一块实心色板，而不像底下透上来的一张糊图。往外取一圈，
/// 邻居的颜色能卷进来，才有 PS 高斯模糊那种大色块的样子。
pub unsafe fn blur(hdc: HDC, r: &RECT, radius: i32) {
    if muted() {
        return;
    }
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if radius < 2 || w < 8 || h < 8 {
        return;
    }
    // 往外那一圈：半径多大就取多远，但不许越过客户区（越界采到的是没画过的黑）。
    // 每边各自算，浮片贴着窗口边时那一侧就退化成原来的 clamp。
    let b = bounds();
    let m = if b.right > b.left && b.bottom > b.top {
        radius
            .min(r.left - b.left)
            .min(r.top - b.top)
            .min(b.right - r.right)
            .min(b.bottom - r.bottom)
            .max(0)
    } else {
        0
    };
    let (sl, st) = (r.left - m, r.top - m);
    let (ew, eh) = (w + m * 2, h + m * 2);
    // 缩到 1/4：半色调缩小本身带加权平均，先把细纹吃掉一层。
    let sw = (ew / 4).max(1);
    let sh = (eh / 4).max(1);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: sw,
            biHeight: -sh,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let Ok(dib) = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
        return;
    };
    if bits.is_null() {
        let _ = DeleteObject(HGDIOBJ(dib.0));
        return;
    }
    let mem = CreateCompatibleDC(Some(hdc));
    let old = SelectObject(mem, HGDIOBJ(dib.0));
    // 缩这一档用 COLORONCOLOR 就够：HALFTONE 带加权平均，每块大面板多花 1.4 毫秒，
    // 而紧接着就是三遍盒模糊，那点儿细纹本来也留不住。放大回去仍走 HALFTONE。
    let _ = SetStretchBltMode(mem, COLORONCOLOR);
    let _ = SetBrushOrgEx(mem, 0, 0, None);
    let _ = StretchBlt(mem, 0, 0, sw, sh, Some(hdc), sl, st, ew, eh, SRCCOPY);
    // GDI 的笔还没落到 DIB 内存里之前别去读 bits。
    let _ = GdiFlush();
    let n = (sw * sh * 4) as usize;
    let buf = std::slice::from_raw_parts_mut(bits as *mut u8, n);
    // 三遍盒模糊：每一遍是半径 r 的方窗，合计 σ ≈ r（1/4 分辨率上），换回物理像素就是 4r。
    // 2026-11-01：折算从 /8 收到 /5，再收到 /3——他拿 PS 半径 190 的样张比过，
    // /5 那一档（σ ≈ 0.8×radius）底下还看得清是哪张图，不够。
    // /3 的 σ ≈ 1.33×radius，44 设计像素在 125% 屏上 σ ≈ 73，卡片就只剩几团色。
    let rad = ((radius as f64 / 3.0).round() as usize).max(1);
    let mut tmp = vec![0u8; n];
    box_pass(buf, &mut tmp, sw as usize, sh as usize, rad, false, false);
    box_pass(&tmp, buf, sw as usize, sh as usize, rad, true, false);
    box_pass(buf, &mut tmp, sw as usize, sh as usize, rad, false, false);
    buf.copy_from_slice(&tmp);
    // 往外取过的那一圈只拿来当源：贴回去时仍只落在这块浮片上，
    // 多出来的部分裁掉——不然玻璃会往邻居身上淌一圈。
    let keep = SaveDC(hdc);
    let _ = windows::Win32::Graphics::Gdi::IntersectClipRect(hdc, r.left, r.top, r.right, r.bottom);
    let _ = SetStretchBltMode(hdc, HALFTONE);
    let _ = SetBrushOrgEx(hdc, 0, 0, None);
    let _ = StretchBlt(hdc, sl, st, ew, eh, Some(mem), 0, 0, sw, sh, SRCCOPY);
    let _ = RestoreDC(hdc, keep);
    SelectObject(mem, old);
    let _ = DeleteObject(HGDIOBJ(dib.0));
    let _ = DeleteDC(mem);
}

/// 一遍盒模糊：prefix sum 做滑动窗口，O(像素数)。
///
/// `zero` 决定缓冲边界外怎么算：
/// - `false`（糊影用）：clamp —— 越界的邻居不取，除数跟着缩成"能取到几个"。
///   糊的是照片/底图，边缘取邻居就是边缘像素，视觉上没有边界。
/// - `true`（落地影用）：**补零** —— 窗口恒为 `2rad+1`，越界那部分按 0 计入，
///   于是越靠近缓冲边界的像素，平均值越被拉向 0，图形自然淡出。
///
/// 这一支是"窗口外面套了一圈方块"的根因（他 2026-11-10 两报）：影位图里那块蒙版
/// 是圆角矩形，模糊本就该在四条边淡出；clamp 会把它**托住**（除数变小、平均值不降），
/// 边界上永远挂着实实在在的 alpha。位图外扩留多少都救不了——留 4σ 只是把那一圈
/// 从"浓"变"淡"，`AlphaBlend` 照样把位图的直角边拉成一条可见的直线。
fn box_pass(
    src: &[u8],
    dst: &mut [u8],
    w: usize,
    h: usize,
    rad: usize,
    vertical: bool,
    zero: bool,
) {
    let span = if vertical { h } else { w };
    let mut pre = vec![0i32; (span + 1) * 3];
    let den = (rad * 2 + 1) as i32;
    // 窗口两端取前缀和下标的边界。两种模式的**下标规则一样**（夹到 0..span，
    // 越界那截前缀和差值自然是 0），差别只在除数：补零用固定 `2rad+1`，
    // clamp 用"实际取到几个"。
    let pick = |i: i32, lim: usize| -> usize { i.clamp(0, lim as i32) as usize };
    if !vertical {
        for y in 0..h {
            for x in 0..w {
                let p = (y * w + x) * 4;
                pre[(x + 1) * 3] = pre[x * 3] + src[p] as i32;
                pre[(x + 1) * 3 + 1] = pre[x * 3 + 1] + src[p + 1] as i32;
                pre[(x + 1) * 3 + 2] = pre[x * 3 + 2] + src[p + 2] as i32;
            }
            for x in 0..w {
                let xi = x as i32;
                let lo = pick(xi - rad as i32, w);
                let hi = pick(xi + rad as i32 + 1, w);
                let k = if zero { den } else { (hi - lo).max(1) as i32 };
                let q = (y * w + x) * 4;
                dst[q] = (((pre[hi * 3] - pre[lo * 3]) / k).max(0)) as u8;
                dst[q + 1] = (((pre[hi * 3 + 1] - pre[lo * 3 + 1]) / k).max(0)) as u8;
                dst[q + 2] = (((pre[hi * 3 + 2] - pre[lo * 3 + 2]) / k).max(0)) as u8;
                dst[q + 3] = 255;
            }
        }
    } else {
        for x in 0..w {
            for y in 0..h {
                let p = (y * w + x) * 4;
                pre[(y + 1) * 3] = pre[y * 3] + src[p] as i32;
                pre[(y + 1) * 3 + 1] = pre[y * 3 + 1] + src[p + 1] as i32;
                pre[(y + 1) * 3 + 2] = pre[y * 3 + 2] + src[p + 2] as i32;
            }
            for y in 0..h {
                let yi = y as i32;
                let lo = pick(yi - rad as i32, h);
                let hi = pick(yi + rad as i32 + 1, h);
                let k = if zero { den } else { (hi - lo).max(1) as i32 };
                let q = (y * w + x) * 4;
                dst[q] = (((pre[hi * 3] - pre[lo * 3]) / k).max(0)) as u8;
                dst[q + 1] = (((pre[hi * 3 + 1] - pre[lo * 3 + 1]) / k).max(0)) as u8;
                dst[q + 2] = (((pre[hi * 3 + 2] - pre[lo * 3 + 2]) / k).max(0)) as u8;
                dst[q + 3] = 255;
            }
        }
    }
}

/// 只描一圈圆角边，不铺底。悬停时给已经画好的格子补一圈高亮用。
pub unsafe fn edge(hdc: HDC, r: &RECT, rad: i32, c: u32) {
    ring(hdc, r, rad.max(1), c);
}

/// 卡片那一层落地影。稿子是 `0 10px 24px -14px #000`：往下掉 10、模糊 24、再往里收 14，
/// 卡片落地影的回退画法：只在烘不出那张位图的时候走（内存吃紧）。GDI 没法逐像素衰减，
/// 这里就只铺一层——以前它叠两层实心圆角矩形，两层之间是一级台阶，正是"缩略图下有
/// 两层阴影"那个观感（他 2026-11-02 点的）。主路径按距离淡出，见 `make_cast`。
pub unsafe fn cast(hdc: HDC, r: &RECT, rad: i32, drop: i32) {
    if drop <= 0 {
        return;
    }
    // 偏移和最深那档都跟 `make_cast` 同一比例，两条路出来的影才对得上。
    let d = (drop * 7 / 20).max(1);
    let q = RECT {
        left: r.left + d / 2,
        top: r.top + d,
        right: (r.right - d / 2).max(r.left + d / 2 + 1),
        bottom: r.bottom + d,
    };
    // 回退路径同样按覆盖率收圆角：以前这一笔是区域裁剪，弧上只有开关两档。
    let a = (CAST_INK * 255.0).round() as u8;
    fill_round(hdc, &q, rad, rad, 0x000000, a);
}
thread_local! {
    /// 兼容内存 DC 便池：一帧几十次 CreateCompatibleDC/DeleteDC 往返是纯 GDI 开销，
    /// 建一次留着，调用方各自 SelectObject/还原，位图不跨调用占用。
    static SCRATCH_DC: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
}

/// 取一支常驻的兼容内存 DC（本线程一支，永不销毁；与首次调用的目标设备兼容）。
pub unsafe fn scratch_dc(hdc: HDC) -> HDC {
    SCRATCH_DC.with(|c| {
        let h = c.get();
        if h != 0 {
            return HDC(h as *mut core::ffi::c_void);
        }
        let d = CreateCompatibleDC(Some(hdc));
        c.set(d.0 as isize);
        d
    })
}

/// 把一枚预乘 ARGB 小位图贴到目标（便池 DC，一次 AlphaBlend）。贴完即还。
pub unsafe fn scratch_blit(hdc: HDC, x: i32, y: i32, w: i32, h: i32, bmp: HBITMAP) -> bool {
    if bmp.is_invalid() || w <= 0 || h <= 0 {
        return false;
    }
    let src = scratch_dc(hdc);
    let old = SelectObject(src, HGDIOBJ(bmp.0));
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let ok = AlphaBlend(hdc, x, y, w, h, src, 0, 0, w, h, bf).as_bool();
    SelectObject(src, old);
    ok
}

/// 同 [`scratch_blit`]，但源位图边长与目标宽高分开给：果冻按压把正方形图标瓷砖
/// 横向拉宽、纵向压扁，源仍是那枚烘好的方图，靠 AlphaBlend 拉伸落到不等边的格子里。
pub unsafe fn scratch_blit_box(
    hdc: HDC,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    bmp: HBITMAP,
    src: i32,
) -> bool {
    if bmp.is_invalid() || w <= 0 || h <= 0 || src <= 0 {
        return false;
    }
    let dc = scratch_dc(hdc);
    let old = SelectObject(dc, HGDIOBJ(bmp.0));
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let ok = AlphaBlend(hdc, x, y, w, h, dc, 0, 0, src, src, bf).as_bool();
    SelectObject(dc, old);
    ok
}

/// 卡片落地影的按尺寸缓存版：影的形状只由卡片的宽高、圆角、下沉量决定，一屏几十张卡
/// 全是同一个数。原来每格两层、每层一次整片半透明读写（约 0.3 毫秒一格），这里先烘一张
/// 带 alpha 的小图（预乘黑），之后每格一次 AlphaBlend。
pub unsafe fn cast_cached(hdc: HDC, r: &RECT, rad: i32, drop: i32) {
    if drop <= 0 {
        return;
    }
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 2 || h <= 2 {
        return;
    }
    let key = (w, h, rad, drop);
    let hit = CASTS.with(|m| m.borrow().get(&key).copied());
    let dib = match hit {
        Some(d) => d,
        None => match make_cast(w, h, rad, drop) {
            Some(d) => {
                CASTS.with(|m| {
                    let mut t = m.borrow_mut();
                    // 悬停那几帧的下沉量是连续值，键会一把一把地长；到量就整张丢掉重来。
                    if t.len() > 96 {
                        for (_, b) in t.drain() {
                            let _ = DeleteObject(HGDIOBJ(b.0));
                        }
                    }
                    t.insert(key, d);
                });
                d
            }
            None => {
                cast(hdc, r, rad, drop);
                return;
            }
        },
    };
    let src = scratch_dc(hdc);
    let old = SelectObject(src, HGDIOBJ(dib.0));
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let _ = AlphaBlend(hdc, r.left, r.top, w, h + drop, src, 0, 0, w, h + drop, bf);
    SelectObject(src, old);
}

/// 卡片落地影最深那一档的不透明度（紧贴卡底缘处），往外按距离平方淡到 0。
/// 原来那两块实心矩形叠出来最深约 40/255、浅档 16/255，这一档取它们的中间偏深。
const CAST_INK: f64 = 30.0 / 255.0;

/// 烘一张影：一块圆角矩形按"离它有多远"逐像素淡出来的预乘黑图（RGB 全 0，只剩 alpha）。
unsafe fn make_cast(w: i32, h: i32, rad: i32, drop: i32) -> Option<HBITMAP> {
    let sh = h + drop;
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -sh,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let hdc = CreateCompatibleDC(None);
    let Ok(dib) = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
        let _ = DeleteDC(hdc);
        return None;
    };
    if bits.is_null() {
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteDC(hdc);
        return None;
    }
    let n = (w * sh * 4) as usize;
    let buf = std::slice::from_raw_parts_mut(bits as *mut u8, n);
    buf.fill(0);
    // 一块软边影：卡片整块下移 off，越出这块圆角矩形的像素按距离平方淡出。
    // 以前这里叠两块实心圆角矩形（alpha 26/255 一块、16/255 一块），底缘下方先一条深带
    // 再一条浅带，中间那级台阶就是他看到的"缩略图下有两层阴影"（2026-11-02）。
    // 衰减必须收在 drop 以内：位图按 `h + drop` 建、`cast_cached` 也按它贴，
    // 软边尾巴伸出去会被齐根切掉，又变回一条硬边。
    let rr = (rad.max(0) as f64).min((w as f64 / 2.0).min(h as f64 / 2.0));
    let off = (drop as f64) * 0.35;
    let feather = (drop as f64) - off;
    let (hw, hh) = (w as f64 / 2.0, h as f64 / 2.0);
    let (cx, cy) = (hw, hh + off);
    for y in 0..sh {
        for x in 0..w {
            let d = round_sdf(x as f64 + 0.5, y as f64 + 0.5, cx, cy, hw, hh, rr);
            if d >= feather {
                continue;
            }
            let f = 1.0 - (d / feather).max(0.0);
            let p = ((y * w + x) * 4) as usize;
            buf[p + 3] = (CAST_INK * f * f * 255.0).round() as u8;
        }
    }
    let _ = DeleteDC(hdc);
    Some(dib)
}

/// 一张卡的外观层：落地影 + 卡面淡底 + 上下两道内沿 + 卡尾两条带连那道发丝线。
/// 这几件事原来要往墙上叠三回（影一回、淡底一回、带子一回）；合成一张一回叠完，
/// 混合的面积从两份整卡加一条窄带减到一份整卡多一点。他 2026-11-03 提的这条路。
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Face {
    pub w: i32,
    pub h: i32,
    pub rad: i32,
    pub drop: i32,
    pub meta: i32,
    pub lab: i32,
    pub inset: i32,
    /// 卡面淡底：透出底下那张墙的那一层
    pub plate: u32,
    pub plate_a: u8,
    /// 卡面上提亮、下压暗那两道内沿
    pub hi: u32,
    pub lo: u32,
    /// 卡尾那两条带的黑、各自的不透明度，和两条之间那道发丝线
    pub band: u32,
    pub sz_a: u8,
    pub nm_a: u8,
    pub hair: u32,
}

thread_local! {
    static FACES: RefCell<HashMap<Face, HBITMAP>> = RefCell::new(HashMap::new());
}

/// 往这块已预乘的像素上再叠一层纯色（`c` 没预乘、`a` 是 0..255）。烘图时按现在画法的
/// 先后一层层叠上去，所以一次贴出来的像素和分几回往墙上叠的一样。
fn over(c: u32, a: u32, acc: &mut [u32; 4]) {
    if a == 0 {
        return;
    }
    let inv = 255 - a;
    acc[0] = (((c >> 16) & 0xff) * a + acc[0] * inv) / 255;
    acc[1] = (((c >> 8) & 0xff) * a + acc[1] * inv) / 255;
    acc[2] = ((c & 0xff) * a + acc[2] * inv) / 255;
    acc[3] = (255 * a + acc[3] * inv) / 255;
}

/// 烘一张卡的外观层。卡片里头铺淡底、内沿、两条带；卡片外那一圈和底缘下面那条是落地影
/// ——卡里那部分影现在也是先画上再被墙重新盖掉，所以这里不收它。
unsafe fn make_face(f: &Face) -> Option<HBITMAP> {
    let (w, h, drop) = (f.w, f.h, f.drop.max(0));
    let sh = h + drop;
    if w < 3 || h < 4 || sh < 5 {
        return None;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -sh,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let hdc = CreateCompatibleDC(None);
    let Ok(dib) = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
        let _ = DeleteDC(hdc);
        return None;
    };
    if bits.is_null() {
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteDC(hdc);
        return None;
    }
    let buf = std::slice::from_raw_parts_mut(bits as *mut u8, (w * sh * 4) as usize);
    buf.fill(0);
    let rr = (f.rad.max(0) as f64)
        .min(w as f64 / 2.0)
        .min(h as f64 / 2.0);
    let off = (drop as f64) * 0.35;
    let feather = (drop as f64) - off;
    let (hw, hh) = (w as f64 / 2.0, h as f64 / 2.0);
    let band_top = h - f.meta - f.lab;
    for y in 0..sh {
        let py = y as f64 + 0.5;
        for x in 0..w {
            let px = x as f64 + 0.5;
            let mut acc = [0u32; 4];
            if y < h && round_sdf(px, py, hw, hh, hw, hh, rr) <= 0.0 {
                over(f.plate, f.plate_a as u32, &mut acc);
                if (y == 1 || y == h - 2) && x >= f.inset && x < w - f.inset {
                    over(if y == 1 { f.hi } else { f.lo }, 255, &mut acc);
                }
                if y >= band_top {
                    let j = y - band_top;
                    if j == f.meta - 1 && x > 0 && x < w - 1 {
                        over(f.hair, 255, &mut acc);
                    } else if j < f.meta {
                        over(f.band, f.sz_a as u32, &mut acc);
                    } else {
                        over(f.band, f.nm_a as u32, &mut acc);
                    }
                }
            } else if feather > 0.0 {
                let d = round_sdf(px, py, hw, hh + off, hw, hh, rr);
                if d < feather {
                    let ff = 1.0 - (d / feather).max(0.0);
                    over(
                        0x000000,
                        (CAST_INK * ff * ff * 255.0).round() as u32,
                        &mut acc,
                    );
                }
            }
            let p = ((y * w + x) * 4) as usize;
            buf[p] = acc[2] as u8;
            buf[p + 1] = acc[1] as u8;
            buf[p + 2] = acc[0] as u8;
            buf[p + 3] = acc[3] as u8;
        }
    }
    let _ = DeleteDC(hdc);
    Some(dib)
}

/// 把那张外观层贴到卡片这一格上（`r` 是卡片矩形，窗口坐标）。
/// 建不出图或贴不动就回 false，caller 照旧一格一格现画。
pub unsafe fn paste_face(hdc: HDC, r: &RECT, f: Face) -> bool {
    let dib = match FACES.with(|m| m.borrow().get(&f).copied()) {
        Some(d) => d,
        None => {
            let Some(d) = make_face(&f) else { return false };
            FACES.with(|m| {
                let mut t = m.borrow_mut();
                // 卡宽随列数和缩放变，键会一档一把地长；到量就整堆丢掉重来。
                if t.len() > 64 {
                    for (_, b) in t.drain() {
                        let _ = DeleteObject(HGDIOBJ(b.0));
                    }
                }
                t.insert(f, d);
            });
            d
        }
    };
    let sh = f.h + f.drop.max(0);
    let src = CreateCompatibleDC(Some(hdc));
    if src.is_invalid() {
        return false;
    }
    let old = SelectObject(src, HGDIOBJ(dib.0));
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let ok = AlphaBlend(hdc, r.left, r.top, f.w, sh, src, 0, 0, f.w, sh, bf).as_bool();
    SelectObject(src, old);
    let _ = DeleteDC(src);
    ok
}

/// 到一枚圆角矩形外缘的带符号距离：落在里面为负、外面为正（和 `shadow_bmp` 里那段
/// 是同一个式子）。影的软硬就按这个距离衰减，不再靠叠几块实心矩形。
fn round_sdf(x: f64, y: f64, cx: f64, cy: f64, hw: f64, hh: f64, rad: f64) -> f64 {
    let qx = (x - cx).abs() - (hw - rad);
    let qy = (y - cy).abs() - (hh - rad);
    let (ox, oy) = (qx.max(0.0), qy.max(0.0));
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - rad
}

/// 上下渐变的半透明色带：稿子里缩略图底缘那层
/// `linear-gradient(transparent, rgba(6,8,10,.9))`。AlphaBlend 只认一个整体 alpha，
/// 所以把渐变写进源图自己的 alpha 通道（预乘），一次混合铺完整条。
pub unsafe fn vfade(hdc: HDC, r: &RECT, c: u32, a0: u8, a1: u8) {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || h <= 0 {
        return;
    }
    let key = (w, h, c, a0, a1);
    let cached = FADES.with(|m| m.borrow().get(&key).copied());
    let dib = match cached {
        Some(d) => d,
        None => {
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let Ok(dib) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                return;
            };
            if bits.is_null() {
                let _ = DeleteObject(HGDIOBJ(dib.0));
                return;
            }
            let px = bits as *mut u32;
            let (rr, gg, bb) = (
                (c & 0xff) as f64,
                ((c >> 8) & 0xff) as f64,
                ((c >> 16) & 0xff) as f64,
            );
            for y in 0..h {
                let t = if h > 1 {
                    y as f64 / (h as f64 - 1.0)
                } else {
                    1.0
                };
                let a = (a0 as f64 + (a1 as f64 - a0 as f64) * t)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                let m = a as f64 / 255.0;
                let v: u32 = ((a as u32) << 24)
                    | ((((bb * m) as u32) & 0xff) << 16)
                    | ((((gg * m) as u32) & 0xff) << 8)
                    | (((rr * m) as u32) & 0xff);
                let row = (y * w) as usize;
                for x in 0..w {
                    *px.add(row + x as usize) = v;
                }
            }
            FADES.with(|m| {
                let mut m = m.borrow_mut();
                if m.len() >= 24 {
                    for (_, b) in m.drain() {
                        let _ = DeleteObject(HGDIOBJ(b.0));
                    }
                }
                m.insert(key, dib);
            });
            dib
        }
    };
    let src = CreateCompatibleDC(None);
    let old = SelectObject(src, HGDIOBJ(dib.0));
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let _ = AlphaBlend(hdc, r.left, r.top, w, h, src, 0, 0, w, h, bf);
    SelectObject(src, old);
    let _ = DeleteDC(src);
}

/// 墙面上那团椭圆淡光：稿子里的 `radial-gradient(900px 500px at 30% 0%, #141821, transparent 70%)`。
/// 按目标矩形建一次预乘位图存着，之后每帧一次 AlphaBlend；只有窗口改大小才重建。
/// 墙面那团淡光：把"墙色 + 椭圆渐变"预合成成一张 512×512 的不透明图缓存，
/// 画的时候直接拉伸铺到目标矩形。之前按目标尺寸存键——摊开动画每一帧宽度都
/// 不同，缓存永远不中，每帧都在逐像素重算一整幅（rail 一摊就是几十毫秒）。
/// 椭圆在矩形里的相对位置/半径（cx_frac、rx/w、ry/h、stop）不变，拉伸后落位
/// 一致；像素不透明，SRCCOPY 直接铺，和"铺墙色再叠半透明光"同一个结果。
pub unsafe fn glow(hdc: HDC, r: &RECT, cx_frac: f64, c: u32, rx: i32, ry: i32, stop: f64) {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || h <= 0 || rx <= 0 || ry <= 0 || stop <= 0.0 {
        return;
    }
    // 参数里不带墙色：调用方先铺墙。这里的光像素带 alpha，走 AlphaBlend 叠上去。
    // 缓存键只剩 (c, cx_frac, stop)，椭圆的相对半径在生成时按目标宽高折算。
    let key = (c, (cx_frac * 1000.0) as i32, (stop * 1000.0) as i32);
    const CW: i32 = 512;
    const CH: i32 = 512;
    let cached = GLOWS.with(|m| m.borrow().get(&key).copied());
    let dib = match cached {
        Some(d) => d,
        None => {
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: CW,
                    biHeight: -CH,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let Ok(dib) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                return;
            };
            if bits.is_null() {
                let _ = DeleteObject(HGDIOBJ(dib.0));
                return;
            }
            let px = bits as *mut u32;
            let (rr, gg, bb) = (
                (c & 0xff) as f64,
                ((c >> 8) & 0xff) as f64,
                ((c >> 16) & 0xff) as f64,
            );
            let cx = CW as f64 * cx_frac;
            // 椭圆半径换算成"占整幅的比例"，拉伸到任意目标都落同一个相对位置
            let fx = CW as f64 * (rx as f64 / w as f64).clamp(0.02, 4.0);
            let fy = CH as f64 * (ry as f64 / h as f64).clamp(0.02, 4.0);
            for y in 0..CH {
                let dy = (y as f64 / fy).powi(2);
                for x in 0..CW {
                    let dx = (x as f64 - cx) / fx;
                    let d = (dx * dx + dy).sqrt() / stop;
                    let a = if d >= 1.0 { 0.0 } else { 255.0 * (1.0 - d) };
                    let m = a / 255.0;
                    let v: u32 = ((a.round() as u32) << 24)
                        | ((((bb * m) as u32) & 0xff) << 16)
                        | ((((gg * m) as u32) & 0xff) << 8)
                        | (((rr * m) as u32) & 0xff);
                    *px.add((y * CW + x) as usize) = v;
                }
            }
            GLOWS.with(|m| {
                let mut m = m.borrow_mut();
                if m.len() >= 4 {
                    for (_, b) in m.drain() {
                        let _ = DeleteObject(HGDIOBJ(b.0));
                    }
                }
                m.insert(key, dib);
            });
            dib
        }
    };
    let src = CreateCompatibleDC(None);
    let old = SelectObject(src, HGDIOBJ(dib.0));
    // AlphaBlend 自带拉伸（源矩形 → 目标矩形），预乘像素的合成在这里做；
    // StretchBlt/SRCCOPY 不认 alpha，会把椭圆边缘 premultiply 到 0 的像素
    // 直接糊成黑块盖在墙上。
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let _ = AlphaBlend(hdc, r.left, r.top, w, h, src, 0, 0, CW, CH, bf);
    SelectObject(src, old);
    let _ = DeleteDC(src);
}

pub unsafe fn frosted(hdc: HDC, r: &RECT, radius: i32) {
    blur(hdc, r, radius);
}

/// 一枚磨砂玻璃浮层（弹层 / 工具下拉 / 右键菜单 / 参数对话框）：落地影 + 圆角裁剪 +
/// 高斯磨砂 + 调用方画内容 + 圆角描边，四步一锅端。
/// 主菜单、编辑窗的所有功能窗口全部走这一个接口，保证全程序磨砂口径完全一致——
/// 不再有谁手写 `drop_shadow`+`frosted`+`border` 三件套、弧度或边色各定一档。
/// 半径取全界面唯一的圆角值、模糊取同一档 `blur_px`、边色取 `edge`，和板块、卡片同族。
/// 调用方在 `draw` 里画行 / 标题 / 控件；draw 内部若要再裁小圆角须自行 SaveDC/RestoreDC 平衡。
pub unsafe fn frost_round<F: FnOnce(HDC)>(hdc: HDC, r: &RECT, k: f64, edge: u32, draw: F) {
    let rad = Tokens::new(k).radius(r.bottom - r.top);
    // 落地影比本体宽，要在合成本体之前投（影投在浮片外的墙上）。
    drop_shadow(hdc, r, rad, k);
    // 往圆角外多磨两像素，免得磨到的正好是圆角外沿那一圈没覆盖的缝；
    // 磨完连同内容一起按覆盖率贴回，弧上是亚像素过渡，不再靠 1-bit 区域裁剪收边。
    let fuzz = RECT {
        left: r.left - 2,
        top: r.top - 2,
        right: r.right + 2,
        bottom: r.bottom + 2,
    };
    let blur = blur_px(k);
    let mut draw = Some(draw);
    let ok = round_layer(hdc, r, rad, blur + 2, |mem| {
        frosted(mem, &fuzz, blur);
        if let Some(d) = draw.take() {
            d(mem);
        }
    });
    if !ok {
        frosted(hdc, &fuzz, blur);
        if let Some(d) = draw.take() {
            d(hdc);
        }
    }
    // 描边用本体矩形（不裁），和板块同一档 rad / edge。
    border(hdc, r, rad, edge);
}

/// 一枚缩略图卡片：先落影，再铺不透明的卡底，最后补一圈边。
/// 卡底必须是不透明的——稿子给它定了 #15181d，图还没出的那些格要靠它兜底。
pub unsafe fn card(hdc: HDC, r: &RECT, rad: i32, tint: u32, edge_c: u32, drop: i32) {
    cast(hdc, r, rad, drop);
    fill_round(hdc, r, rad, rad, tint, 255);
    ring(hdc, r, rad, edge_c);
}

unsafe fn fill_rect(hdc: HDC, r: &RECT, c: u32) {
    let _ = FillRect(hdc, r, brush(c));
}

/// 真圆角浮片：先把这一块现状存一份，跑 f 画内容（内容按方格子画），最后把四角
/// 圆外那一条还原成存下来的那一圈。
/// 为什么不用背景色去补角：浮片压在缩略图墙上，补出来的是四个墙色小三角，
/// 一眼就是"贴了块补丁"。存一份再还原，角上露出的才是它底下那张图。
pub unsafe fn rounded<F: FnOnce()>(hdc: HDC, r: &RECT, rad: i32, edge_c: u32, f: F) {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 2 || h <= 2 {
        f();
        return;
    }
    // 圆角 0 = 直角：不用再开离屏面还原四角，直接画（边仍按 `edge_c` 走，
    // `edge_c == 0` 表示调用方自己收边）。
    if rad <= 0 {
        f();
        if edge_c != 0 {
            border(hdc, r, 0, edge_c);
        }
        return;
    }
    let rad = rad.min(w / 2).min(h / 2).max(1);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let Ok(dib) = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
        f();
        return;
    };
    if bits.is_null() {
        let _ = DeleteObject(HGDIOBJ(dib.0));
        f();
        return;
    }
    let mem = CreateCompatibleDC(Some(hdc));
    let old = SelectObject(mem, HGDIOBJ(dib.0));
    let _ = BitBlt(mem, 0, 0, w, h, Some(hdc), r.left, r.top, SRCCOPY);
    f();
    // 圆角外（含过渡带）按覆盖率还原成存下来的底图：alpha = 255 - cov。
    // 原来的整数圆弧一行一行拷，弧上是一级一级的台阶；这里每个像素都有过渡档。
    let cov = cov_mask(w, h, rad, rad);
    let px = bits as *mut u32;
    for i in 0..(w * h) as usize {
        let a = 255 - cov[i] as u32;
        let v = *px.add(i);
        *px.add(i) = (a << 24)
            | ((((v >> 16) & 0xff) * a / 255) << 16)
            | ((((v >> 8) & 0xff) * a / 255) << 8)
            | ((v & 0xff) * a / 255);
    }
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let _ = AlphaBlend(hdc, r.left, r.top, w, h, mem, 0, 0, w, h, bf);
    // 收尾那圈边必须在这里描：上面刚把四角的圆外还原成底图，`f` 里画的边框
    // 被这一次还原连外圈一起擦掉了。所以 `f` 传进来的 Pane 要带 `edge: 0`（不自绘）。
    // `edge_c == 0` 是「不描边」那一档（layout 的 `stroke=0`），不是黑色。
    if edge_c != 0 {
        border(hdc, r, rad, edge_c);
    }
    SelectObject(mem, old);
    let _ = DeleteObject(HGDIOBJ(dib.0));
    let _ = DeleteDC(mem);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pal_reads_the_skin_instead_of_the_page_values() {
        let sk = crate::theme::glass_skin();
        let p = pal(&sk);
        assert_eq!(p.wall, sk.win);
        assert_eq!(p.pane, sk.chrome);
        assert_eq!(p.card, sk.pane);
        assert_eq!(p.pane_solid, sk.popup);
        assert_eq!(p.sel, sk.acc);
        assert_eq!(p.ink, sk.ink);
    }

    #[test]
    fn every_border_source_is_the_one_border_color() {
        // 2026-11-06 他要求"软件里所有的边框颜色专门独立一个颜色出来"：
        // 五个描边角色、板块边、卡片边必须落在同一支上，谁都不许再就地掺一档。
        use crate::ui::palette::{BorderRole, SkinRoles};
        let sk = crate::theme::Skin::from_bases([0xf4f5f7, 0x171b21, 0xb4530f, 0x794013, 0xffffff]);
        let bd = sk.border(BorderRole::Control);
        for r in [
            BorderRole::Hair,
            BorderRole::Soft,
            BorderRole::Control,
            BorderRole::Check,
        ] {
            assert_eq!(sk.border(r), bd, "边框角色 {r:?} 又长出第二支色");
        }
        // 悬停那一档不是第二支边框色，是全场悬停雾压在边框色上：比静止档深，输入框才有反馈。
        assert_ne!(
            sk.border(BorderRole::ControlHot),
            bd,
            "悬停描边和静止描边同一支，输入框指上去就没变化了"
        );
        let p = pal(&sk);
        assert_eq!(p.edge, bd, "板块边色没回到那一支边框色");
        assert_eq!(edge_color(&sk), bd);
    }

    #[test]
    fn swapping_the_accent_swaps_the_selection_ring() {
        // 换主题色时，选中框、淡染、深浅层次自动跟着走——这就是"皮肤地基"要的效果
        let mut sk = crate::theme::glass_skin();
        sk.acc = 0x5da6ff;
        let p = pal(&sk);
        assert_eq!(p.sel, 0x5da6ff);
        assert_ne!(p.sel, 0xc8f050, "代码里不许再钉着那支亮绿");
    }

    #[test]
    fn linear_gradient_interpolates_without_banding() {
        // 设计稿没用渐变；这条测的是能力：512 px 从 #0a0c0f 走到 #171b21，
        // 相邻像素每个通道的跳变不得超过 2（8 位量化 + 4×4 抖动的上限），
        // 也就是不会出现一眼能看出的色带。起点/终点也要落在两支实色上（±1 抖动）。
        let (a, b) = (0x0a0c0fu32, 0x171b21u32);
        let near = |c: u32, want: u32, x: i32| {
            for sh in [0u32, 8, 16] {
                let v = (c >> sh) & 0xff;
                let w = (want >> sh) & 0xff;
                assert!(
                    (v as i32 - w as i32).abs() <= 1,
                    "t 端点偏离实色: {c:06x} vs {want:06x} @x={x}"
                );
            }
        };
        near(linear_at(a, b, 0.0, 0, 0), a, 0);
        near(linear_at(a, b, 1.0, 0, 0), b, 0);
        let mut prev = linear_at(a, b, 0.0, 0, 0);
        for x in 1..=512 {
            let c = linear_at(a, b, x as f64 / 512.0, x, 0);
            for sh in [0u32, 8, 16] {
                let d = (((c >> sh) & 0xff) as i32 - ((prev >> sh) & 0xff) as i32).abs();
                assert!(d <= 2, "x={x} 通道跳变 {d}，出现色带");
            }
            prev = c;
        }
    }

    #[test]
    fn coverage_is_monotonic_and_symmetric() {
        let (w, h, rad) = (40, 40, 10);
        let m = cov_mask(w, h, rad, rad);
        let at = |x: i32, y: i32| m[(y * w + x) as usize] as i32;
        // 四角对称（左右、上下、对角）
        for y in 0..h {
            for x in 0..w {
                let v = at(x, y);
                assert!((v - at(w - 1 - x, y)).abs() <= 1, "左右不对称 ({x},{y})");
                assert!((v - at(x, h - 1 - y)).abs() <= 1, "上下不对称 ({x},{y})");
                assert!(
                    (v - at(w - 1 - x, h - 1 - y)).abs() <= 1,
                    "对角不对称 ({x},{y})"
                );
            }
        }
        // 从角往中间走，覆盖率只增不减；角上是过渡值，正中是满覆盖。
        assert!(at(0, 0) < 128, "角点不该是满覆盖：{}", at(0, 0));
        assert_eq!(at(w / 2, h / 2), 255);
        let mut prev = -1;
        for x in 0..(w / 2) {
            let v = at(x, 0);
            assert!(v >= prev, "顶边覆盖率在 x={x} 回落：{prev} → {v}");
            prev = v;
        }
        assert_eq!(prev, 255, "顶边走到中间应铺满");
    }

    #[test]
    fn coverage_matches_the_pixel_backend_geometry() {
        // GDI 的蒙版和 `paint_px` 的 `put_cov`/`opaque` 都读 `rr_cov`：同一像素同一数值。
        let (w, h, rad) = (37, 29, 10);
        let m = cov_mask(w, h, rad, rad);
        for (x, y) in [
            (0, 0),
            (w - 1, 0),
            (0, h - 1),
            (3, 2),
            (18, 0),
            (18, 14),
            (w - 1, h - 1),
        ] {
            let want =
                (rr_cov(x as f64, y as f64, w as f64, h as f64, rad as f64) * 255.0).round() as u8;
            assert_eq!(m[(y * w + x) as usize], want, "({x},{y})");
        }
    }

    #[test]
    fn stroke_stays_inside_and_never_thickens() {
        let (w, h, rad) = (40, 40, 10);
        let outer = cov_mask(w, h, rad, rad);
        let ring = ring_mask(w, h, rad, 1);
        // 角外与内芯都不落笔；直边中点满覆盖。
        assert_eq!(ring[0], 0, "圆角外不许越界");
        assert_eq!(ring[((h - 1) * w + (w - 1)) as usize], 0);
        assert_eq!(ring[(h / 2 * w + w / 2) as usize], 0, "内芯应留空");
        assert_eq!(ring[(w / 2) as usize], 255, "顶边 1px 应铺满");
        // 任何像素都不会画到外圈覆盖率之外。
        for i in 0..(w * h) as usize {
            assert!(ring[i] <= outer[i], "第 {i} 像素超出了外轮廓");
        }
        // 直边上离边 2px 的内芯应为 0（1px 边不向内加粗）；角上那一点允许是过渡值，
        // 因为圆弧在那里离边界不足 1px——但只许是极淡的过渡，不许成一条实线。
        assert!(ring[(2 * w + 2) as usize] <= 8, "圆角外侧不该出现实边");
        assert_eq!(ring[(2 * w + (w / 2)) as usize], 0);
    }

    #[test]
    fn cache_reuses_the_same_rect_and_radius() {
        cov_cache_clear();
        let (w, h, rad) = (24, 18, 8);
        let a = cov_mask(w, h, rad, rad);
        let b = cov_mask(w, h, rad, rad);
        assert_eq!(a.len(), b.len());
        let (hits, misses) = cov_cache_stats();
        assert_eq!(misses, 1, "同键只该生成一次");
        assert!(hits >= 1, "第二次应命中缓存：{hits}");
        // 换半径就是新键，必须重新生成。
        let _ = cov_mask(w, h, rad - 1, rad - 1);
        let (_, misses2) = cov_cache_stats();
        assert_eq!(misses2, 2);
        // 描边蒙版同样按 (宽,高,半径,笔宽) 复用。
        let _ = ring_mask(w, h, rad, 1);
        let _ = ring_mask(w, h, rad, 1);
        let (_, misses3) = cov_cache_stats();
        assert!(misses3 >= 2, "描边内圈也要走缓存，不该每次重算");
    }

    #[test]
    fn cov_mask_bottom_only_leaves_top_square() {
        // 编辑页右栏内栏只收下边两角：ra=0 的上角必须全盖，rb=rad 的下角要收圆。
        let (w, h, rad) = (40, 30, 10);
        let m = cov_mask(w, h, 0, rad);
        assert_eq!(m[0], 255, "左上角不该收");
        assert_eq!(m[(w - 1) as usize], 255, "右上角不该收");
        let bl = m[((h - 1) * w) as usize];
        let br = m[((h - 1) * w + (w - 1)) as usize];
        assert!(bl < 255, "左下角应收圆：{bl}");
        assert!(br < 255, "右下角应收圆：{br}");
        assert_eq!(m[((h - 1) * w + w / 2) as usize], 255, "下边直段仍全盖");
    }

    #[test]
    fn pane_slab_draws_only_the_sides_asked_for() {
        unsafe {
            let (w, h) = (40, 40);
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let mem = CreateCompatibleDC(None);
            let dib =
                CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
            let old = SelectObject(mem, HGDIOBJ(dib.0));
            let r = RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            };
            fill_rect(mem, &r, 0xffffff);
            let p = Pane {
                tint: 0,
                alpha: 0,
                radius: 0,
                edge: 0x00ff00,
                lift: 0,
                blur: 0,
            };
            pane_slab(
                mem,
                &r,
                &p,
                Sides {
                    right: true,
                    ..Sides::NONE
                },
            );
            let px = |x: i32, y: i32| -> u32 {
                let i = ((y * w + x) * 4) as usize;
                let q = bits as *const u8;
                (*q.add(i) as u32) | ((*q.add(i + 1) as u32) << 8) | ((*q.add(i + 2) as u32) << 16)
            };
            assert_eq!(px(w - 1, h / 2) & 0xffffff, 0x00ff00, "右边该画");
            assert_eq!(px(0, h / 2) & 0xffffff, 0xffffff, "左边不该画");
            assert_eq!(px(w / 2, 0) & 0xffffff, 0xffffff, "顶边不该画");
            assert_eq!(px(w / 2, h - 1) & 0xffffff, 0xffffff, "底边不该画");
            // 单边只占 1px，内芯保持板面的实色（不许变成 2px 双线）。
            assert_eq!(
                px(w - 2, h / 2) & 0xffffff,
                0xffffff,
                "右边内侧不该再画第二道"
            );
            // `Sides::NONE` = 一条边也不画（描边为 0 时走这条）。
            fill_rect(mem, &r, 0xffffff);
            pane_slab(mem, &r, &p, Sides::NONE);
            assert_eq!(px(w - 1, h / 2) & 0xffffff, 0xffffff);
            assert_eq!(px(w / 2, h - 1) & 0xffffff, 0xffffff);
            SelectObject(mem, old);
            let _ = DeleteObject(HGDIOBJ(dib.0));
            let _ = DeleteDC(mem);
        }
    }

    #[test]
    fn brand_wave_starts_and_ends_at_rest() {
        // 起跑、收尾都必须落回原位：静止态的字标和原来一个像素都不差。
        assert_eq!(brand_wave_dy(0.0, 1.0), [0; 4]);
        assert_eq!(brand_wave_dy(BRAND_WAVE_DUR, 1.0), [0; 4]);
        let (sx, a) = brand_wave_sweep(BRAND_WAVE_DUR);
        assert_eq!((sx, a), (1.0, 0.0), "底线扫到尾要收干净");
        // 中段顺序：X 先起跳，s/e/e 还压在各自那一段延迟里。
        let mid = brand_wave_dy(0.02, 1.0);
        assert!(mid[0] < 0, "X 没起跳: {mid:?}");
        assert_eq!(mid[1..], [0, 0, 0], "s/e/e 抢在延迟前动了: {mid:?}");
        // 底线 0.70 处扫满且完全不透明，之后才开始淡出。
        let (sx, a) = brand_wave_sweep(0.70 * BRAND_WAVE_DUR);
        assert_eq!((sx, a), (1.0, 1.0));
    }
}
