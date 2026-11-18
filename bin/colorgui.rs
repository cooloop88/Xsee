//! 色彩管理页：哪块屏用哪份色彩档、按不按图里的档走。
//!
//! 壳、标题条、落地影都归 `ui::dialog`，和别的对话框同一套；这一页只画内容、
//! 登记命中。所有颜色问皮肤角色，尺寸问 tokens，不写死任何像素值与 RGB。
//!
//! 三件事在这一页里说清楚：
//! 1. **现在生效的是哪份档**——系统关联的那份，还是手动指定的那份；
//! 2. **策略**——整条关掉 / 照图里的档 / 一律当 sRGB；
//! 3. **档里的校准曲线到底有没有被加载**——这一条决定了「校过色」是不是真的生效。

#![allow(unsafe_op_in_unsafe_fn)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    DT_END_ELLIPSIS, DT_LEFT, DT_SINGLELINE, DT_VCENTER, HDC, HFONT,
};

use xsee_host::theme::Theme;
use xsee_host::ui::palette::{AccentRole, SkinRoles, TextRole};
use xsee_host::ui::tokens::Tokens;

use super::{
    App, D_SHUT, dlg_button, dlg_check, dlg_radio, fill, frame, hline, open_ask, pick_open_files,
    refresh, txt,
};

/// 命中 id。`DlgKind::Color` 这一页独占 1700 起这一段，别和别的页撞。
pub const D_CM_OFF: usize = 1700;
pub const D_CM_TRUST: usize = 1701;
pub const D_CM_SRGB: usize = 1702;
pub const D_CM_PICK: usize = 1703;
pub const D_CM_ONLY: usize = 1704;
pub const D_CM_CLEAR: usize = 1705;
pub const D_CM_SYS: usize = 1706;
pub const D_CM_HELP: usize = 1707;
pub const D_CM_RELOAD: usize = 1708;
pub const D_CM_RAW: usize = 1709;

/// 这一页的命中 id 都归它管（`mouse_down` 据此提前转进来）。
pub fn owns(id: usize) -> bool {
    (D_CM_OFF..=D_CM_RAW).contains(&id)
}

/// 下一次选档要不要绑当前这块屏。已经指定过档时以存下来的写法为准，
/// 这一份只在「还没有手动档」时当默认值用。
static ONLY: AtomicBool = AtomicBool::new(true);
/// 页内回话（选了哪份、写没写进去）。对话框一关就没人看，不必落盘。
static MSG: Mutex<String> = Mutex::new(String::new());

fn msg_set(s: impl Into<String>) {
    if let Ok(mut g) = MSG.lock() {
        *g = s.into();
    }
}

/// 只留文件名：路径太长会把整行顶掉，而目录那一段在下面的提示里已经说过了。
fn base_name(p: &str) -> String {
    std::path::Path::new(p)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(p)
        .to_string()
}

unsafe fn pane(hdc: HDC, s: &Theme, r: RECT, head: &str, font: HFONT) -> RECT {
    let k = s.scale;
    fill(hdc, &r, s.skin.pane);
    frame(hdc, &r, s.skin.line_soft);
    let hd = RECT {
        left: r.left + 1,
        top: r.top + 1,
        right: r.right - 1,
        bottom: r.top + (24.0 * k) as i32,
    };
    fill(hdc, &hd, s.skin.pane_head);
    hline(hdc, hd.left, hd.right, hd.bottom, s.skin.line);
    txt(
        hdc,
        &RECT {
            left: hd.left + (8.0 * k) as i32,
            top: hd.top,
            right: hd.right - (8.0 * k) as i32,
            bottom: hd.bottom,
        },
        head,
        s.skin.ink,
        font,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER,
    );
    r
}

/// 一页里的正文行：左基线固定内衬 12k，右缘对称，超长省略。
unsafe fn row(
    hdc: HDC,
    rect: RECT,
    k: f64,
    lx: i32,
    rx: i32,
    y: f64,
    text: &str,
    col: u32,
    font: HFONT,
) {
    let r = RECT {
        left: lx + (12.0 * k) as i32,
        top: rect.top + (y * k) as i32,
        right: rx - (12.0 * k) as i32,
        bottom: rect.top + ((y + 18.0) * k) as i32,
    };
    txt(
        hdc,
        &r,
        text,
        col,
        font,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
    );
}

fn ramp_text(v: Option<u32>) -> String {
    match v {
        Some(d) if d <= 256 => "未加载（曲线是直的）".to_string(),
        Some(d) => format!("已加载（最大偏差 {:.1}%）", d as f64 / 65535.0 * 100.0),
        None => "问不到".to_string(),
    }
}

fn vcgt_text(v: Option<bool>) -> &'static str {
    match v {
        Some(true) => "有",
        Some(false) => "无",
        None => "读不出",
    }
}

unsafe fn draw(hdc: HDC, a: &mut App, s: &Theme, rect: RECT) {
    let k = s.scale;
    let lx = rect.left + (16.0 * k) as i32;
    let rx = rect.right - (16.0 * k) as i32;
    let info = xsee_host::dec::screen_info();
    let mode = xsee_host::dec::mode_now();
    let raw = xsee_host::dec::manual_raw();
    let sec = s.skin.text(TextRole::Secondary);
    let dim = s.skin.text(TextRole::Faint);
    let body = a.font;

    // ── 现状 ─────────────────────────────────────────────
    pane(
        hdc,
        s,
        RECT {
            left: lx,
            top: rect.top + (42.0 * k) as i32,
            right: rx,
            bottom: rect.top + (204.0 * k) as i32,
        },
        "当前状态",
        body,
    );
    let dev_line = if info.dev.is_empty() {
        "显示器：问不到（按主屏处理）".to_string()
    } else {
        format!(
            "显示器：{}{}   {} × {}",
            info.dev,
            if info.primary { "（主屏）" } else { "" },
            info.w,
            info.h
        )
    };
    row(hdc, rect, k, lx, rx, 72.0, &dev_line, s.skin.ink, body);
    row(
        hdc,
        rect,
        k,
        lx,
        rx,
        94.0,
        if info.manual {
            "生效的档：手动指定（优先于系统关联）"
        } else if info.path.is_empty() {
            "生效的档：问不到，按 sRGB 处理"
        } else {
            "生效的档：系统关联的那份"
        },
        s.skin.ink,
        body,
    );
    row(
        hdc,
        rect,
        k,
        lx,
        rx,
        116.0,
        &format!(
            "档路径：{}",
            if info.path.is_empty() {
                "—".to_string()
            } else {
                info.path.clone()
            }
        ),
        sec,
        body,
    );
    row(
        hdc,
        rect,
        k,
        lx,
        rx,
        138.0,
        &format!(
            "系统关联：{}{}",
            if info.sys_path.is_empty() {
                "—".to_string()
            } else {
                base_name(&info.sys_path)
            },
            if info.manual && !info.sys_path.is_empty() {
                "（现在没在用）"
            } else {
                ""
            }
        ),
        sec,
        body,
    );
    row(
        hdc,
        rect,
        k,
        lx,
        rx,
        160.0,
        &format!(
            "校准曲线：档内 {} · 显卡 {}",
            vcgt_text(info.vcgt),
            ramp_text(info.ramp)
        ),
        if info.vcgt == Some(true) && !matches!(info.ramp, Some(d) if d > 256) {
            // 档里有曲线、显卡里却是直的：校过色但没生效，这一行得扎眼
            s.skin.accent(AccentRole::Deep)
        } else {
            sec
        },
        body,
    );

    // ── 策略 ─────────────────────────────────────────────
    pane(
        hdc,
        s,
        RECT {
            left: lx,
            top: rect.top + (214.0 * k) as i32,
            right: rx,
            bottom: rect.top + (360.0 * k) as i32,
        },
        "换算策略",
        body,
    );
    let cx = lx + (12.0 * k) as i32;
    let cw = (300.0 * k) as i32;
    let radio = |y: f64| RECT {
        left: cx,
        top: rect.top + (y * k) as i32,
        right: cx + cw,
        bottom: rect.top + ((y + 22.0) * k) as i32,
    };
    dlg_radio(hdc, a, s, radio(238.0), D_CM_OFF, "关掉（像素原样送屏）", mode == 0);
    dlg_radio(
        hdc,
        a,
        s,
        radio(266.0),
        D_CM_TRUST,
        "按图里的档（推荐）",
        mode == 1,
    );
    dlg_radio(
        hdc,
        a,
        s,
        radio(294.0),
        D_CM_SRGB,
        "一律当 sRGB（图带错档时用）",
        mode == 2,
    );
    row(
        hdc,
        rect,
        k,
        lx,
        rx,
        322.0,
        match mode {
            0 => "不做任何换算，带 P3 档的图在广色域屏上会更艳。",
            1 => "图里带档就照档换算；屏档也是 sRGB 时跳过恒等变换。",
            _ => "不认图里的档，一律按 sRGB 念。",
        },
        sec,
        body,
    );
    if xsee_host::dec::env_forcing() {
        row(
            hdc,
            rect,
            k,
            lx,
            rx,
            340.0,
            "注意：环境变量 XSEE_ICC 正在覆盖这一页的选择。",
            s.skin.accent(AccentRole::Deep),
            body,
        );
    }

    // ── RAW 解码 ─────────────────────────────────────────
    pane(
        hdc,
        s,
        RECT {
            left: lx,
            top: rect.top + (370.0 * k) as i32,
            right: rx,
            bottom: rect.top + (470.0 * k) as i32,
        },
        "RAW 解码",
        body,
    );
    let rawdev = xsee_host::job::raw_dev_now();
    dlg_check(
        hdc,
        a,
        s,
        RECT {
            left: cx,
            top: rect.top + (396.0 * k) as i32,
            right: cx + (460.0 * k) as i32,
            bottom: rect.top + (418.0 * k) as i32,
        },
        D_CM_RAW,
        "RAW 真解码（中键全屏看大图时按 RAW 数据显影）",
        rawdev,
    );
    row(
        hdc,
        rect,
        k,
        lx,
        rx,
        424.0,
        "普通查看与缩略图只显示档里自带的预览；关掉这枚，全屏也只看预览。",
        sec,
        body,
    );
    row(
        hdc,
        rect,
        k,
        lx,
        rx,
        444.0,
        if xsee_host::job::raw_env_forcing() {
            "注意：环境变量 XSEE_RAW 正在覆盖这一页的选择。"
        } else {
            "全屏首次显影约多等零点几秒，之后走屏幕档。"
        },
        if xsee_host::job::raw_env_forcing() {
            s.skin.accent(AccentRole::Deep)
        } else {
            sec
        },
        body,
    );

    // ── 手动指定 ─────────────────────────────────────────
    pane(
        hdc,
        s,
        RECT {
            left: lx,
            top: rect.top + (480.0 * k) as i32,
            right: rx,
            bottom: rect.top + (630.0 * k) as i32,
        },
        "手动指定档",
        body,
    );
    row(
        hdc,
        rect,
        k,
        lx,
        rx,
        506.0,
        &format!(
            "当前：{}",
            if raw.is_empty() {
                "未指定（跟随系统关联的档）".to_string()
            } else {
                raw.clone()
            }
        ),
        if raw.is_empty() { sec } else { s.skin.ink },
        body,
    );
    let bh = Tokens::new(k).ctrl_h();
    let by = rect.top + (534.0 * k) as i32;
    let mut bx = cx;
    let pick = RECT {
        left: bx,
        top: by,
        right: bx + (132.0 * k) as i32,
        bottom: by + bh,
    };
    dlg_button(hdc, a, s, pick, D_CM_PICK, "选择 ICC 档…", true);
    bx = pick.right + (16.0 * k) as i32;
    let only_on = if raw.is_empty() {
        ONLY.load(Ordering::Relaxed)
    } else {
        raw.contains('|')
    };
    let cb = RECT {
        left: bx,
        top: by,
        right: bx + (150.0 * k) as i32,
        bottom: by + bh,
    };
    dlg_check(hdc, a, s, cb, D_CM_ONLY, "只用于这块屏", only_on);
    bx = cb.right + (16.0 * k) as i32;
    dlg_button(
        hdc,
        a,
        s,
        RECT {
            left: bx,
            top: by,
            right: bx + (74.0 * k) as i32,
            bottom: by + bh,
        },
        D_CM_CLEAR,
        "清除",
        !raw.is_empty(),
    );
    let m = MSG.lock().map(|g| g.clone()).unwrap_or_default();
    row(
        hdc,
        rect,
        k,
        lx,
        rx,
        582.0,
        &m,
        if m.is_empty() { dim } else { s.skin.accent(AccentRole::Base) },
        body,
    );
    row(
        hdc,
        rect,
        k,
        lx,
        rx,
        604.0,
        "写进注册表，一秒内生效；文件不在了自动回系统口径。",
        dim,
        body,
    );

    // ── 显示器清单 ───────────────────────────────────────
    pane(
        hdc,
        s,
        RECT {
            left: lx,
            top: rect.top + (640.0 * k) as i32,
            right: rx,
            bottom: rect.top + (762.0 * k) as i32,
        },
        "显示器与各自的系统档",
        body,
    );
    let mons = xsee_host::dec::monitors();
    if mons.is_empty() {
        row(hdc, rect, k, lx, rx, 664.0, "没有枚举到显示器。", sec, body);
    }
    for (i, m) in mons.iter().take(4).enumerate() {
        let prof = xsee_host::dec::system_profile_of(&m.dev);
        let here = m.dev == info.dev;
        let text = format!(
            "{}{}{}   {} × {}   {}",
            if here { "▸ " } else { "   " },
            m.dev,
            if m.primary { "（主屏）" } else { "" },
            m.w,
            m.h,
            if prof.is_empty() {
                "无档（按 sRGB）".to_string()
            } else {
                base_name(&prof)
            }
        );
        row(
            hdc,
            rect,
            k,
            lx,
            rx,
            664.0 + i as f64 * 22.0,
            &text,
            if here { s.skin.ink } else { sec },
            body,
        );
    }

    // ── 底栏 ─────────────────────────────────────────────
    let band = (16.0 * k) as i32 + bh;
    let byy = rect.bottom - band + (band - bh) / 2;
    dlg_button(
        hdc,
        a,
        s,
        RECT {
            left: lx,
            top: byy,
            right: lx + (120.0 * k) as i32,
            bottom: byy + bh,
        },
        D_CM_SYS,
        "系统色彩管理",
        true,
    );
    dlg_button(
        hdc,
        a,
        s,
        RECT {
            left: lx + (120.0 * k) as i32 + (8.0 * k) as i32,
            top: byy,
            right: lx + (120.0 * k) as i32 + (8.0 * k) as i32 + (74.0 * k) as i32,
            bottom: byy + bh,
        },
        D_CM_RELOAD,
        "重新检测",
        true,
    );
    dlg_button(
        hdc,
        a,
        s,
        RECT {
            left: rect.right - (16.0 * k) as i32 - (74.0 * k) as i32 * 2 - (8.0 * k) as i32,
            top: byy,
            right: rect.right - (16.0 * k) as i32 - (74.0 * k) as i32 - (8.0 * k) as i32,
            bottom: byy + bh,
        },
        D_CM_HELP,
        "说明",
        true,
    );
    dlg_button(
        hdc,
        a,
        s,
        RECT {
            left: rect.right - (16.0 * k) as i32 - (74.0 * k) as i32,
            top: byy,
            right: rect.right - (16.0 * k) as i32,
            bottom: byy + bh,
        },
        D_SHUT,
        "关闭",
        true,
    );
}

pub(super) unsafe fn paint(hdc: HDC, a: &mut App, s: &Theme, rect: RECT) {
    draw(hdc, a, s, rect);
}

fn help_text() -> &'static str {
    "这一页管的是「颜色怎么从图片走到这块屏上」。\
     \n\
     \n\
     一件事先说清楚：图片里的 R、G、B 只是三个数字，怎么念出颜色由它携带的色彩档决定；\
     显示器也有自己的档。所谓色彩管理，就是先按图的档翻译成标准颜色，再按屏的档翻译成这块屏该收到什么值。\
     两边都齐了，看到的才是准的。\
     \n\
     \n\
     换算策略\n\
     关掉：像素原样送屏。广色域屏上会偏艳，只在排查问题时用。\
     按图里的档：默认就该选它。图带 P3、AdobeRGB 的档就照档换算，没带档按 sRGB 算。\
     一律当 sRGB：不认图里的档。专治导出工具把 P3 档塞给 sRGB 像素的那种图。\
     \n\
     \n\
     手动指定档\n\
     校色仪出的档、厂商给的 .icm 躺在硬盘上而 Windows 没自动绑上，用「选择 ICC 档…」直接指给它。\
     勾「只用于这块屏」，这份档就只在那块显示器上用——两块屏各校各的，不会串。\
     「清除」交回系统，之后跟着 Windows 里绑的那份走。\
     \n\
     \n\
     校准曲线\n\
     校色仪出的档里装了两样东西：一是这块屏的色彩描述（给软件换算用），二是一组校准曲线（给显卡用）。\
     第二样 Windows 只负责登记，不负责加载；真正把曲线推进显卡的是系统里那条校准加载任务，\
     或者校色软件自己的常驻程序。所以「档里有曲线」不等于「已经生效」：\
     这一页把两边分开报，显卡那一行显示「未加载」就说明校色没真正起作用。\
     \n\
     \n\
     改了策略为什么有的图没变\n\
     缩略图是入库那一刻按当时的设置做好的，已经存下来的不会跟着变；\
     要看变化，把那张图重新打开（大图和预览是现算的），或者重建缩略图。\
     \n\
     最省事的做法\n\
     校完色在系统「颜色管理」里把档绑到对应显示器，再确认那条校准加载任务在跑；\
     这一页只要显示「系统关联 + 显卡已加载」，就不必再手动指定。\
     \n\
     另外两条会互相抵消：那块屏开着 HDR 时 Windows 会绕过 ICC；\
     开着「自动管理颜色」时系统已经替你转了一遍，再让软件转就是两遍——两者只留一个。\
     \n\
     \n\
     RAW 真解码\n\
     打开后看图和右栏预览按 RAW 原始数据显影（白平衡、去马赛克、转 sRGB），\
     不再用相机机内那张 JPEG 预览；缩略图格子为了速度仍用机内预览。\
     没收录的机型自动退回机内预览。解一次 RAW 要几百毫秒，\
     第一遍看完就存进屏幕档，第二次起和别的图一样快。"
}

pub(super) unsafe fn click(hwnd: HWND, id: usize) {
    match id {
        D_CM_OFF | D_CM_TRUST | D_CM_SRGB => {
            let v = match id {
                D_CM_OFF => 0u8,
                D_CM_TRUST => 1,
                _ => 2,
            };
            xsee_host::dec::mode_set(v);
            msg_set(format!(
                "策略已改为「{}」；新打开的图立刻按它走，已存的小图不变{}",
                xsee_host::dec::mode_name(v),
                if xsee_host::dec::env_forcing() {
                    "；但环境变量 XSEE_ICC 仍然优先"
                } else {
                    ""
                }
            ));
        }
        D_CM_PICK => {
            let dir = std::env::var("SystemRoot")
                .map(|r| format!("{r}\\System32\\spool\\drivers\\color"))
                .unwrap_or_default();
            let filters = vec![
                (
                    "色彩配置文件 (*.icm;*.icc)".to_string(),
                    vec!["icm".to_string(), "icc".to_string()],
                ),
                ("全部文件".to_string(), Vec::new()),
            ];
            pick_open_files(
                hwnd,
                "选择色彩配置文件",
                &dir,
                filters,
                false,
                |hwnd, v| {
                    if let Some(p) = v.into_iter().next() {
                        let dev = xsee_host::dec::screen_info().dev;
                        // 和复选框同一个口径：已经指定过就照它存下来的写法，没有才看默认值
                        let raw_now = xsee_host::dec::manual_raw();
                        let want_only = if raw_now.is_empty() {
                            ONLY.load(Ordering::Relaxed)
                        } else {
                            raw_now.contains('|')
                        };
                        let only = want_only && !dev.is_empty();
                        let raw = if only {
                            format!("{dev}|{p}")
                        } else {
                            p.clone()
                        };
                        xsee_host::dec::manual_set(Some(&raw));
                        msg_set(if only {
                            format!("已指定「{}」，只用于 {dev}", base_name(&p))
                        } else {
                            format!("已指定「{}」，对所有屏生效", base_name(&p))
                        });
                        unsafe { refresh(hwnd) };
                    }
                },
            );
            return;
        }
        D_CM_ONLY => {
            let raw = xsee_host::dec::manual_raw();
            let dev = xsee_host::dec::screen_info().dev;
            if raw.is_empty() {
                let now = !ONLY.load(Ordering::Relaxed);
                ONLY.store(now, Ordering::Relaxed);
                msg_set(if now {
                    "下次选档只绑这块屏"
                } else {
                    "下次选档对所有屏生效"
                });
            } else {
                let path = raw
                    .split_once('|')
                    .map(|(_, p)| p.to_string())
                    .unwrap_or_else(|| raw.clone());
                if raw.contains('|') {
                    xsee_host::dec::manual_set(Some(&path));
                    msg_set("已改为对所有屏生效");
                } else if dev.is_empty() {
                    msg_set("问不到当前屏的设备名，没法只绑一块");
                } else {
                    xsee_host::dec::manual_set(Some(&format!("{dev}|{path}")));
                    msg_set(format!("已改为只对 {dev} 生效"));
                }
            }
            xsee_host::dec::refresh();
        }
        D_CM_RAW => {
            let now = !xsee_host::job::raw_dev_now();
            xsee_host::job::raw_dev_set(now);
            msg_set(if now {
                "RAW 真解码已开：看图和预览改按 RAW 显影，已存的缩略图不受影响"
            } else {
                "RAW 真解码已关：RAW 回到机内预览"
            });
            if xsee_host::job::raw_env_forcing() {
                msg_set("注意：环境变量 XSEE_RAW 仍然优先");
            }
        }
        D_CM_CLEAR => {
            xsee_host::dec::manual_set(None);
            msg_set("已清除手动档，改为跟随系统关联的那份");
        }
        D_CM_SYS => {
            let _ = std::process::Command::new("colorcpl.exe").spawn();
            msg_set("已打开系统的颜色管理；绑定档、勾选校准都在那里");
        }
        D_CM_RELOAD => {
            xsee_host::dec::refresh();
            msg_set("已重新读取屏档与显卡曲线");
        }
        D_CM_HELP => {
            open_ask(hwnd, "色彩管理说明", help_text(), false, 0);
            return;
        }
        _ => return,
    }
    refresh(hwnd);
}
