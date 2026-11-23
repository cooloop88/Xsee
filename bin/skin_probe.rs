//! 皮肤效果探针：四列整窗 + 三张接缝特写。
//!
//!   cargo run --release --bin skin_probe -- work/qc/skin_compare.png work/qc/skin_joints.png
//!
//! 这不是窗口截图，而是用**皮肤文件自己的五基色 + `L.*` 真几何**（`zone_rects`）离屏
//! 画一张 1280×800 的整窗骨架：顶条（地址栏/搜索/分段图标/窗钮）、左栏与文件夹树、
//! 中间网格与滚动条、右栏页签与页面、底坞与状态行。四列并排，列间留空，列顶写名字。
//!
//! 第二张是同一起点（顶条↔左栏↔网格）的 4× 放大，用来一眼看「分离 + 圆角」和
//! 「相接 + 直角」：接缝是连续实色、没有缝、也没有圆角过渡。
#![allow(unsafe_op_in_unsafe_fn)]
#![windows_subsystem = "windows"]

use std::ffi::c_void;

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DT_CENTER, DT_LEFT, DT_RIGHT, DT_VCENTER, DeleteDC, DeleteObject, HFONT, HGDIOBJ, SelectObject,
};
use xsee_host::glass;
use xsee_host::theme::{self, Skin, mix};
use xsee_host::ui;
use xsee_host::ui::control::{Role, State as CtlState, Ui, Variant};
use xsee_host::ui::fonts;
use xsee_host::ui::kit;
use xsee_host::ui::layout::{Layout, ZoneIn};
use xsee_host::ui::menu::{self, Chrome, Row, Style};
use xsee_host::ui::paint_gdi;
use xsee_host::ui::tokens::Tokens;

const W: i32 = 1280;
const H: i32 = 800;
/// 列与列、图与图之间的留白。
const GUT: i32 = 24;
/// 每列抬头的字带。
const HEAD: i32 = 52;
/// 图底留白（让最后一行字不贴边）。
const FOOT: i32 = 20;
/// 接缝特写的放大倍数与截取边长（设计像素）。
const ZOOM: i32 = 4;
const CROP: i32 = 200;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out_cmp = args
        .first()
        .cloned()
        .unwrap_or_else(|| "skin_compare.png".into());
    let out_joint = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| "skin_joints.png".into());

    let names = [
        theme::default_name(),
        "浮光·深空浮片".to_string(),
        "案纸·赭橙".to_string(),
        "看图台·依据版".to_string(),
    ];

    unsafe {
        // 每一套先离屏画成一张 1280×800 的直通 RGBA，并单独落一张整窗图。
        let mut wins: Vec<Vec<u8>> = Vec::with_capacity(names.len());
        let dir = std::path::Path::new(&out_cmp)
            .parent()
            .unwrap_or(std::path::Path::new("."));
        for n in &names {
            let buf = render(n);
            let img = image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_raw(
                W as u32,
                H as u32,
                buf.clone(),
            )
            .expect("buffer");
            let p = dir.join(format!("win_{n}.png"));
            img.save(&p).expect("save window png");
            println!("wrote {}", p.display());
            wins.push(buf);
        }

        // ── 1. 四列对照大图 ──
        let cw = GUT + names.len() as i32 * (W + GUT);
        let ch = HEAD + H + FOOT;
        let mut big = Canvas::new(cw, ch, 0x101215);
        for (i, n) in names.iter().enumerate() {
            let x = GUT + i as i32 * (W + GUT);
            let look = theme::Look::load(n);
            let f = Fonts::new(look.face());
            blit(&mut big, &wins[i], x, HEAD);
            paint_gdi::text(
                big.mem,
                &RECT {
                    left: x,
                    top: 6,
                    right: x + W,
                    bottom: HEAD - 10,
                },
                &format!("{}. {}", i + 1, n),
                0xf2f4f8,
                f.b22,
                DT_LEFT | DT_VCENTER,
            );
            paint_gdi::text(
                big.mem,
                &RECT {
                    left: x,
                    top: 6,
                    right: x + W,
                    bottom: HEAD - 10,
                },
                &subtitle(&look.layout),
                0x8b93a0,
                f.f13,
                DT_RIGHT | DT_VCENTER,
            );
            f.free();
        }
        big.save(&out_cmp);
        println!("wrote {out_cmp}  {cw}x{ch}  4 columns × 1280×800");

        // ── 2. 三张接缝特写（顶条↔左栏↔网格，4×）──
        let cell = CROP * ZOOM;
        let jw = GUT + 3 * (cell + GUT);
        let jh = HEAD + cell + FOOT;
        let mut jbig = Canvas::new(jw, jh, 0x101215);
        let picks = [
            (1usize, "分离 + 圆角"),
            (2, "相接 + 直角"),
            (3, "相接 + 直角（深色）"),
        ];
        for (k, (idx, tag)) in picks.iter().enumerate() {
            let x = GUT + k as i32 * (cell + GUT);
            let n = &names[*idx];
            let look = theme::Look::load(n);
            let _s = theme::skin_of(n);
            let f = Fonts::new(look.face());
            paint_gdi::text(
                jbig.mem,
                &RECT {
                    left: x,
                    top: 6,
                    right: x + cell,
                    bottom: HEAD - 10,
                },
                &format!("{tag}（{n}）"),
                0xf2f4f8,
                f.b22,
                DT_LEFT | DT_VCENTER,
            );
            zoom_into(&mut jbig, &wins[*idx], x, HEAD);
            f.free();
        }
        jbig.save(&out_joint);
        println!("wrote {out_joint}  {jw}x{jh}  3 × {cell}×{cell} ({ZOOM}×)");

        // ── 3. 每套皮肤：常态 / 悬停 / 按下 / 选中 / 禁用 五态 × 五种宿主 ──
        //     同一键改动必须让这五处一起变；图里就是那五处的实测。
        let mut report = String::new();
        for n in &names {
            let p = dir.join(format!("states_{n}.png"));
            let board = state_board(n, p.to_str().unwrap());
            println!("wrote {}", p.display());
            let p = dir.join(format!("menu_{n}.png"));
            let menu = menu_shot(n, p.to_str().unwrap());
            println!("wrote {}", p.display());
            report.push_str(&audit(n));
            report.push_str(&board);
            report.push_str(&menu);
            report.push('\n');
        }
        report.push_str(&seam(&wins[2], "案纸·赭橙"));
        let log = out_joint.replace(".png", ".txt");
        std::fs::write(&log, &report).expect("write report");
        println!("{report}");
        println!("wrote {log}");
    }
}

fn px(buf: &[u8], x: i32, y: i32) -> u32 {
    let i = ((y * W + x) * 4) as usize;
    (buf[i] as u32) << 16 | (buf[i + 1] as u32) << 8 | buf[i + 2] as u32
}

/// 从离屏位图里取一个像素（GDI 是 BGRA，按 RGB 还原）。
unsafe fn sample(c: &Canvas, x: i32, y: i32) -> u32 {
    if x < 0 || y < 0 || x >= c.w || y >= c.h {
        return 0;
    }
    let i = ((y * c.w + x) * 4) as usize;
    let b = *c.bits.add(i) as u32;
    let g = *c.bits.add(i + 1) as u32;
    let r = *c.bits.add(i + 2) as u32;
    (r << 16) | (g << 8) | b
}

fn run(buf: &[u8], axis: char, fixed: i32, from: i32, to: i32) -> String {
    let mut out = String::new();
    for v in from..=to {
        let c = if axis == 'x' {
            px(buf, v, fixed)
        } else {
            px(buf, fixed, v)
        };
        out.push_str(&format!("{:06x} ", c));
    }
    out
}

fn seam(buf: &[u8], name: &str) -> String {
    let mut o = format!("[{name}] 接缝取样（RGB 十六进制）\n");
    o.push_str(&format!(
        "  顶条↔左栏 x=30  y=49..55 : {}\n",
        run(buf, 'y', 30, 49, 55)
    ));
    o.push_str(&format!(
        "  左栏↔网格 y=300 x=55..61 : {}\n",
        run(buf, 'x', 300, 55, 61)
    ));
    o.push_str(&format!(
        "  左栏↔底坞 x=30  y=753..759: {}\n",
        run(buf, 'y', 30, 753, 759)
    ));
    o.push_str(&format!(
        "  右栏↔底坞 x=1000 y=753..759: {}\n",
        run(buf, 'y', 1000, 753, 759)
    ));
    o
}

/// 浅色核对：把「圆角键、gap、板块矩形、五色与对比度」原样打出来。
/// 数据全部来自读文件之后的 `Look` / `Skin` / `zone_rects`，不是手抄的注释。
unsafe fn audit(name: &str) -> String {
    let look = theme::Look::load(name);
    let s = theme::skin_of(name);
    let l = &look.layout;
    let v = theme::visual();
    let h = |c: u32| format!("#{:06x}", c);
    let mut o = format!("[audit] {name}\n");
    o.push_str(&format!(
        "  五色：地 {}  文 {}  主 {}  主上字 {}  板 {}\n",
        h(s.win),
        h(s.ink),
        h(s.acc),
        h(s.acc_ink),
        h(s.pane)
    ));
    o.push_str(&format!(
        "  对比度：文/地 {:.2}:1   次文/地 {:.2}:1   灰文/地 {:.2}:1   主上字/主 {:.2}:1\n",
        theme::contrast(s.ink, s.win),
        theme::contrast(s.ink_dim, s.win),
        theme::contrast(s.ink_off, s.win),
        theme::contrast(s.acc_ink, s.acc)
    ));
    o.push_str(&format!(
        "  表面：opacity {:.3}  tint {}  frame {}  边框 {}  g.radius {}  sb_w {}  check {}\n",
        v.opacity(),
        h(v.tint()),
        v.frame(),
        h(s.line),
        Tokens::new(1.0).radius_of(),
        v.sb_w(),
        v.check()
    ));
    o.push_str(&format!(
        "  文字：dim {}  off {}  主色上字 {}   主题：acc {}  acc_soft {}  acc_deep {}\n",
        h(s.ink_dim),
        h(s.ink_off),
        h(s.acc_ink),
        h(s.acc),
        h(s.acc_soft),
        h(s.mark)
    ));
    o.push_str(&format!(
        "  结构：chrome {}  chrome_hi {}  menu {}  popup {}  pane {}  pane_head {}  canvas {}  grid {}\n",
        h(s.chrome), h(s.chrome_hi), h(s.menu), h(s.popup), h(s.pane), h(s.pane_head), h(s.canvas), h(s.grid)));
    o.push_str(&format!(
        "  线/状态：line {}  line_soft {}  line_ctl {}  line_ctl_hi {}  hov_bg {}  prs_bg {}  sel_bg {}  menu_hov_bg {}\n",
        h(s.line), h(s.line_soft), h(s.line_ctl), h(s.line_ctl_hi), h(s.hov_bg), h(s.prs_bg), h(s.sel_bg), h(s.menu_hov_bg)));
    o.push_str(&format!(
        "  控件：field {}  check_bg {}  check_edge {}\n",
        h(s.field),
        h(s.check_bg),
        h(s.check_edge)
    ));
    let g = |o: &mut String, n: &str, x: &xsee_host::ui::layout::Geom| {
        o.push_str(&format!("  L.{n}: w={:?} h={:?} gap={:?} edge={:?} inner={:?} radius={:?} stroke={:?} float={:?}\n",
            x.w, x.h, x.gap, x.edge, x.inner, x.radius, x.stroke, x.float));
    };
    g(&mut o, "top", &l.top);
    g(&mut o, "left", &l.left);
    g(&mut o, "right", &l.right);
    g(&mut o, "bottom", &l.bottom);
    o.push_str(&format!(
        "  L.top.reserve={:?}  L.right.tabs_h={:?} page_gap={:?}\n",
        l.pill_reserve, l.tabs_h, l.page_gap
    ));

    let rc = RECT {
        left: 0,
        top: 0,
        right: W,
        bottom: H,
    };
    let zi = ZoneIn {
        m: 12,
        bar_h: Tokens::new(1.0).bar_h(),
        rail_open: 118,
        rail_t: 0.0,
        insp_t: 1.0,
        insp_linear: false,
        org_w: 0,
        dock_w: 0,
        pill_need: 940,
        any_page: true,
        detail: false,
        pane_head_h: 26,
        page_dy: 0,
        tree_rows: 6,
        tree_on: true,
        row: 26,
    };
    let z = l.zone_rects(rc, 1.0, &zi);
    let r = |o: &mut String, n: &str, q: &RECT| {
        o.push_str(&format!(
            "  {n}: ({},{})-({},{})  {}×{}\n",
            q.left,
            q.top,
            q.right,
            q.bottom,
            q.right - q.left,
            q.bottom - q.top
        ))
    };
    r(&mut o, "顶条", &z.pill);
    r(&mut o, "左栏", &z.rail);
    r(&mut o, "网格", &z.grid);
    r(&mut o, "右栏", &z.insp);
    r(&mut o, "底坞", &z.dock);
    o.push_str(&format!("  接缝：顶底->左上 dy={}   左栏右->网格左 dx={}   左栏底->坞顶 dy={}   右栏底->坞顶 dy={}\n",
        z.rail.top - z.pill.bottom, z.grid.left - z.rail.right,
        z.dock.top - z.rail.bottom, z.dock.top - z.insp.bottom));
    o.push_str(&format!(
        "  底坞通栏：{}（宽 {} / 窗 1280）\n",
        z.dock.left == 0 && z.dock.right == W,
        z.dock.right - z.dock.left
    ));
    o
}

/// 列顶右侧那半句：这套皮肤的版式口径（间隙 / 圆角 / 板面），让人不用猜。
fn subtitle(l: &Layout) -> String {
    let gap = |g: &xsee_host::ui::layout::Geom| g.gap.unwrap_or(12.0);
    let rad = |g: &xsee_host::ui::layout::Geom| g.radius.unwrap_or(10.0);
    format!(
        "gap {:.0}/{:.0}/{:.0}/{:.0}  ·  圆角 顶{:.0} 左{:.0} 右{:.0} 底{:.0}  ·  板 {}",
        gap(&l.top),
        gap(&l.left),
        gap(&l.right),
        gap(&l.bottom),
        rad(&l.top),
        rad(&l.left),
        rad(&l.right),
        rad(&l.bottom),
        if l.top.float() {
            "浮起(投影+发丝边)"
        } else {
            "贴窗(单边结构线)"
        },
    )
    .to_string()
}

/// 五态 × 五宿主的离屏探针：每格都由 `paint_gdi::resolve` 算出来，
/// 与真实窗口/菜单/树行走同一条路径；图上直接标出采样点的 RGB。
///
/// 返回值是逐格实测表（供 `skin_joints.txt` 落盘），不是手抄的期望值。
unsafe fn state_board(name: &str, path: &str) -> String {
    let look = theme::Look::load(name);
    let s = theme::skin_of(name);
    let f = Fonts::new(look.face());
    let tk = Tokens::new(1.0);
    const CW: i32 = 152;
    const CH: i32 = 62;
    const LX: i32 = 116;
    const TOP: i32 = 46;
    let w = LX + 5 * (CW + 8) + 18;
    let h = TOP + 5 * (CH + 10) + 20;
    let c = Canvas::new(w, h, s.win);

    let roles: [(Role, &str); 5] = [
        (Role::Button, "按钮"),
        (Role::MenuRow, "菜单行"),
        (Role::ListRow, "树/列表行"),
        (Role::Tab, "页签"),
        (Role::Checkbox, "勾选"),
    ];
    let states: [(&str, CtlState); 5] = [
        ("常态", CtlState::default()),
        (
            "悬停",
            CtlState {
                hover: true,
                ..Default::default()
            },
        ),
        (
            "按下",
            CtlState {
                pressed: true,
                ..Default::default()
            },
        ),
        (
            "选中",
            CtlState {
                selected: true,
                ..Default::default()
            },
        ),
        (
            "禁用",
            CtlState {
                disabled: true,
                ..Default::default()
            },
        ),
    ];

    let hh = |c: &Canvas, x: i32, y: i32, s: &str, col: u32| {
        txt(
            c.mem,
            &RECT {
                left: x,
                top: y,
                right: x + CW,
                bottom: y + 22,
            },
            s,
            col,
            f.f11,
            DT_LEFT,
        );
    };
    let h0 = 18;
    txt(
        c.mem,
        &RECT {
            left: 12,
            top: 4,
            right: w - 12,
            bottom: h0 + 16,
        },
        &format!("{name} · 五态 × 五宿主（每格取格内左上角底色像素）"),
        s.ink,
        f.f13,
        DT_LEFT,
    );
    for (j, (label, _)) in states.iter().enumerate() {
        let x = LX + j as i32 * (CW + 8);
        hh(&c, x, h0, label, s.ink_dim);
    }
    let mut o = format!("[states] {name}（实测像素）\n");
    for (i, (role, rname)) in roles.iter().enumerate() {
        let y = TOP + i as i32 * (CH + 10);
        txt(
            c.mem,
            &RECT {
                left: 12,
                top: y,
                right: LX - 8,
                bottom: y + CH,
            },
            rname,
            s.ink,
            f.f11,
            DT_LEFT,
        );
        let mut line = format!("  {rname}:");
        for (j, (label, st)) in states.iter().enumerate() {
            let x = LX + j as i32 * (CW + 8);
            let r = RECT {
                left: x,
                top: y,
                right: x + CW,
                bottom: y + CH,
            };
            let spec = paint_gdi::resolve(*role, Variant::Secondary, st, &s, &tk, CH, s.pane);
            paint_gdi::paint(c.mem, &r, &spec, Some("Aa"), f.f13);
            // 采样点避开中间的字，取左上内边 6px 处——纯底色。
            let got = sample(&c, x + 7, y + 7);
            line.push_str(&format!(" {label} #{got:06x}"));
        }
        o.push_str(&line);
        o.push('\n');
    }
    c.save(path);
    f.free();
    o
}

/// 右键菜单单独出图：面板、分隔线、图标列、快捷键、勾选、行悬停全部走 `ui::menu::draw_panel`
/// ——与主窗/编辑窗/参考窗的右键菜单是同一条绘制路径，所以这张图能当"菜单吃皮肤"的证据。
unsafe fn menu_shot(name: &str, path: &str) -> String {
    let look = theme::Look::load(name);
    let s = theme::skin_of(name);
    let f = Fonts::new(look.face());
    let tk = Tokens::new(1.0);
    let w = 440;
    let h = 380;
    let c = Canvas::new(w, h, s.win);
    let rect = RECT {
        left: 30,
        top: 26,
        right: 410,
        bottom: 354,
    };
    let rad = menu::panel_radius(&tk);
    glass::fill_round(c.mem, &rect, rad, rad, s.popup, 255);
    glass::stroke_round(c.mem, &rect, rad, s.line, 1, 255);

    let rows = vec![
        Row {
            id: 1,
            label: "打开",
            key: "Enter",
            icon: None,
            sep: false,
            submenu: false,
            checked: true,
            check_end: false,
            disabled: false,
        },
        Row {
            id: 2,
            label: "打开所在文件夹",
            key: "Ctrl+O",
            icon: None,
            sep: false,
            submenu: false,
            checked: false,
            check_end: false,
            disabled: false,
        },
        Row::separator(),
        Row {
            id: 4,
            label: "复制到…",
            key: "",
            icon: None,
            sep: false,
            submenu: true,
            checked: false,
            check_end: false,
            disabled: false,
        },
        Row {
            id: 5,
            label: "移动到…",
            key: "",
            icon: None,
            sep: false,
            submenu: true,
            checked: false,
            check_end: false,
            disabled: false,
        },
        Row::separator(),
        Row {
            id: 7,
            label: "重命名",
            key: "F2",
            icon: None,
            sep: false,
            submenu: false,
            checked: false,
            check_end: false,
            disabled: false,
        },
        Row {
            id: 8,
            label: "删除",
            key: "Del",
            icon: None,
            sep: false,
            submenu: false,
            checked: false,
            check_end: false,
            disabled: false,
        },
        Row::separator(),
        Row {
            id: 10,
            label: "属性",
            key: "Alt+Enter",
            icon: None,
            sep: false,
            submenu: false,
            checked: false,
            check_end: false,
            disabled: false,
        },
    ];
    let mut layout = Vec::new();
    let mut y = rect.top + tk.px(theme::MENU_INSET);
    for (i, row) in rows.iter().enumerate() {
        let h = if row.sep {
            tk.px(theme::MENU_SEP_H)
        } else {
            tk.item_side()
        };
        layout.push((
            i,
            RECT {
                left: rect.left + 1,
                top: y,
                right: rect.right - 1,
                bottom: y + h,
            },
        ));
        y += h;
    }
    let mut ui = Ui::new();
    // 指针停在第二行：悬停底那一档要在图里看得见。
    let pt = (rect.left + 60, layout[1].1.top + 8);
    menu::draw_panel(
        c.mem,
        &mut ui,
        &tk,
        &s,
        Chrome::None,
        &rect,
        &rows,
        &layout,
        pt,
        None,
        None,
        f.f13,
        f.f11,
        Style::new(false, false),
    );

    // 采样点避开文字与勾，取"纯底色"的位置：面板取最后一行之下、行悬停取第二行左侧、
    // 分隔线取分隔行正中、勾选行取第一行左侧（这里只剩面板底，勾是字形不是底色）。
    let panel = sample(&c, rect.left + 14, rect.bottom - 10);
    let hover = sample(&c, rect.left + 30, layout[1].1.top + 10);
    let sep = sample(
        &c,
        rect.left + 30,
        (layout[2].1.top + layout[2].1.bottom) / 2,
    );
    let checked = sample(&c, rect.left + 30, layout[0].1.top + 10);
    c.save(path);
    f.free();
    format!(
        "[menu] {name}\n  面板 #{panel:06x}   行悬停 #{hover:06x}   分隔 #{sep:06x}   勾选行底 #{checked:06x}\n  期望：面板=popup({:#06x}) 行悬停=menu_hov_bg({:#06x}) 分隔=line_soft({:#06x})\n",
        s.popup, s.menu_hov_bg, s.line_soft
    )
}

unsafe fn render(name: &str) -> Vec<u8> {
    let look = theme::Look::load(name);
    let s = theme::skin_of(name);
    let mut c = Canvas::new(W, H, s.win);
    let f = Fonts::new(look.face());
    draw_window(&mut c, &s, &look, &f);
    f.free();
    c.rgba()
}

/// 这套皮肤的「板面色」：`sf.opacity=1` 用 `sf.tint`/皮肤派生板色；
/// 半透明就把 tint 按 opacity 压到地面色上；没 tint（看图台）面板就是地面本身。
fn surface(s: &Skin) -> u32 {
    let v = theme::visual();
    if v.opacity() >= 0.999 {
        if v.tint() == 0 { s.pane } else { v.tint() }
    } else if v.tint() == 0 {
        s.win
    } else {
        mix(s.win, v.tint(), v.opacity())
    }
}

fn edge(s: &Skin) -> u32 {
    // 边框色只有一支：皮肤派生出来的那一档（`sf.edge` 已撤）。
    s.line
}

unsafe fn draw_window(c: &mut Canvas, s: &Skin, look: &theme::Look, f: &Fonts) {
    let hdc = c.mem;
    let tk = Tokens::new(1.0);
    let rc = RECT {
        left: 0,
        top: 0,
        right: W,
        bottom: H,
    };
    let zi = ZoneIn {
        m: 12,
        bar_h: tk.bar_h(),
        rail_open: 118,
        rail_t: 0.0,
        insp_t: 1.0,
        insp_linear: false,
        org_w: 0,
        dock_w: 0,
        pill_need: 940,
        any_page: true,
        detail: false,
        pane_head_h: 26,
        page_dy: 0,
        tree_rows: 6,
        tree_on: true,
        row: 26,
    };
    let z = look.layout.zone_rects(rc, 1.0, &zi);

    // 地面
    fill(hdc, &rc, s.win);
    let l = &look.layout;
    let surf = surface(s);
    let line = edge(s);
    let rad_of = tk.radius_of();

    // ── 顶条 ──
    let top_rad = l.top.radius_px(1.0, z.pill.bottom - z.pill.top, rad_of);
    if l.top.float() {
        glass::drop_shadow(hdc, &z.pill, top_rad, 1.0);
    }
    glass::fill_round(hdc, &z.pill, top_rad, top_rad, surf, 255);
    if l.top.float() {
        if l.top.stroke() != 0 {
            glass::stroke_round(hdc, &z.pill, top_rad, line, l.top.stroke(), 255);
        }
    } else if l.top.stroke() != 0 {
        // 相接版：只画朝内那条底边。
        fill(
            hdc,
            &RECT {
                left: z.pill.left,
                top: z.pill.bottom - 1,
                right: z.pill.right,
                bottom: z.pill.bottom,
            },
            line,
        );
    }
    let pad = 14;
    let fh = 30;
    let fy = z.pill.top + (z.pill.bottom - z.pill.top - fh) / 2;
    let addr = RECT {
        left: z.pill.left + pad,
        top: fy,
        right: z.pill.left + pad + 330,
        bottom: fy + fh,
    };
    field(
        hdc,
        &addr,
        s,
        f,
        "D:\\照片\\2026-11   ·   1,284 张",
        line,
        tk.radius(fh),
    );
    let srch = RECT {
        left: addr.right + 10,
        top: fy,
        right: addr.right + 10 + 210,
        bottom: fy + fh,
    };
    field(hdc, &srch, s, f, "⌕  搜索", line, tk.radius(fh));
    // 视图分段（三格，第二格活动）
    let sw = 34;
    let sx = srch.right + 14;
    for i in 0..3 {
        let r = RECT {
            left: sx + i * (sw + 2),
            top: fy,
            right: sx + i * (sw + 2) + sw,
            bottom: fy + fh,
        };
        if i == 1 {
            glass::fill_round(hdc, &r, tk.radius(fh), tk.radius(fh), s.acc, 255);
            txt(hdc, &r, "▦", s.acc_ink, f.f13, DT_CENTER);
        } else {
            glass::fill_round(hdc, &r, tk.radius(fh), tk.radius(fh), s.chrome_hi, 255);
            txt(
                hdc,
                &r,
                if i == 0 { "☰" } else { "▤" },
                s.ink_dim,
                f.f13,
                DT_CENTER,
            );
        }
    }
    // 窗钮（右端）
    let wb = 38;
    let wx = z.pill.right - 12 - wb * 3;
    for (i, g) in ["—", "□", "✕"].iter().enumerate() {
        let r = RECT {
            left: wx + i as i32 * wb,
            top: z.pill.top,
            right: wx + (i + 1) as i32 * wb,
            bottom: z.pill.bottom,
        };
        txt(hdc, &r, g, s.ink_dim, f.f13, DT_CENTER);
    }

    // ── 左栏 ──
    let rail_rad = l.left.radius_px(1.0, z.rail.bottom - z.rail.top, rad_of);
    if l.left.float() {
        glass::drop_shadow(hdc, &z.rail, rail_rad, 1.0);
    }
    glass::fill_round(hdc, &z.rail, rail_rad, rail_rad, surf, 255);
    if l.left.stroke() != 0 {
        if l.left.float() {
            glass::stroke_round(hdc, &z.rail, rail_rad, line, l.left.stroke(), 255);
        } else {
            fill(
                hdc,
                &RECT {
                    left: z.rail.right - 1,
                    top: z.rail.top,
                    right: z.rail.right,
                    bottom: z.rail.bottom,
                },
                line,
            );
        }
    }
    let icons = ["▤", "▦", "▥", "◫", "⌕", "⚙"];
    for (i, g) in icons.iter().enumerate() {
        let cy = z.rail.top + 26 + i as i32 * 46;
        let r = RECT {
            left: z.rail.left + 9,
            top: cy - 15,
            right: z.rail.right - 9,
            bottom: cy + 15,
        };
        if i == 1 {
            glass::fill_round(hdc, &r, tk.radius(30), tk.radius(30), s.acc, 255);
            txt(hdc, &r, g, s.acc_ink, f.f13, DT_CENTER);
        } else {
            txt(hdc, &r, g, s.ink_off, f.f13, DT_CENTER);
        }
    }

    // ── 网格 + 滚动条 ──
    let gp = theme::visual().card_pad();
    let gap = gp.max(3);
    let cw = 176;
    let chh = 148;
    let cols = ((z.grid.right - z.grid.left - gp * 2 + gap) / (cw + gap)).max(1);
    let rows = ((z.grid.bottom - z.grid.top - gp * 2 + gap) / (chh + gap)).max(1);
    for row in 0..rows.min(4) {
        for col in 0..cols.min(5) {
            let x = z.grid.left + gp + col * (cw + gap);
            let y = z.grid.top + gp + row * (chh + gap);
            if x + cw > z.grid.right || y + chh > z.grid.bottom {
                continue;
            }
            let r = RECT {
                left: x,
                top: y,
                right: x + cw,
                bottom: y + chh,
            };
            let cr = card_rad(rad_of);
            glass::fill_round(hdc, &r, cr, cr, s.pane, 255);
            if cr > 0 {
                glass::stroke_round(hdc, &r, cr, line, 1, 255);
            } else {
                glass::stroke_round(hdc, &r, 0, line, 1, 255);
            }
            let ir = RECT {
                left: r.left + 4,
                top: r.top + 4,
                right: r.right - 4,
                bottom: r.bottom - 24,
            };
            glass::fill_round(hdc, &ir, cr.max(2) - 2, cr.max(2) - 2, s.grid, 255);
            // 一张图的示意：远山 + 落日，颜色都从这套皮肤的色调里取。
            let m1 = mix(s.grid, s.ink, 0.16);
            let m2 = mix(s.grid, s.ink, 0.30);
            let m3 = mix(s.grid, s.acc, 0.35);
            let base = ir.bottom;
            let bh = (ir.bottom - ir.top) / 3;
            for k in 0..3 {
                let rr = RECT {
                    left: ir.left + 8 + k * 12,
                    top: base - bh * (k + 1),
                    right: ir.right - 8 - k * 10,
                    bottom: base,
                };
                fill(
                    hdc,
                    &rr,
                    if k == 2 {
                        m1
                    } else if k == 1 {
                        m2
                    } else {
                        m3
                    },
                );
                let _ = rr;
            }
            let sun = (ir.left + ir.right) / 2;
            let sr = RECT {
                left: sun - 13,
                top: ir.top + 20,
                right: sun + 13,
                bottom: ir.top + 46,
            };
            glass::fill_round(hdc, &sr, 13, 13, mix(s.grid, s.acc, 0.55), 255);
            let tag = RECT {
                left: r.right - 40,
                top: ir.bottom - 18,
                right: r.right - 8,
                bottom: ir.bottom - 4,
            };
            glass::fill_round(hdc, &tag, 3, 3, s.acc, 255);
            txt(hdc, &tag, "JPG", s.acc_ink, f.f11, DT_CENTER);
            txt(
                hdc,
                &RECT {
                    left: r.left + 7,
                    top: r.bottom - 22,
                    right: r.right - 7,
                    bottom: r.bottom - 2,
                },
                &format!("IMG_{:04}.JPG", row * cols + col + 421),
                s.ink_dim,
                f.f11,
                DT_LEFT,
            );
            if row == 0 && col == 0 {
                glass::stroke_round(hdc, &r, cr, s.acc, 2, 255);
            }
        }
    }
    // 滚动条槽：主窗不铺轨道（槽就是列表地面），滑块走 `ui::list::draw_scrollbar`
    // 那一处（三态取色都在 `ui::kit::scrollbar`），探针不再自己掺色。
    fill(hdc, &z.gsb, s.grid);
    let th = RECT {
        left: z.gsb.left,
        top: z.gsb.top + 60,
        right: z.gsb.right,
        bottom: z.gsb.top + 60 + (z.gsb.bottom - z.gsb.top) / 2,
    };
    ui::list::draw_scrollbar(hdc, &tk, s, &th, false, false);

    // ── 左栏树（压在网格左上，像展开后的那一块）──
    if z.tree.right > z.tree.left {
        let trad = l.tree_radius_px(1.0, z.tree.bottom - z.tree.top, rad_of);
        glass::fill_round(hdc, &z.tree, trad, trad, surf, 255);
        if l.left.stroke() != 0 {
            glass::stroke_round(hdc, &z.tree, trad, line, 1, 255);
        }
        txt(
            hdc,
            &RECT {
                left: z.tree.left + 10,
                top: z.tree.top + 4,
                right: z.tree.right - 8,
                bottom: z.tree.top + 28,
            },
            "文件夹",
            s.ink,
            f.f11,
            DT_LEFT,
        );
        let rows = [
            "D:\\",
            "  照片",
            "    2026-11",
            "    导出",
            "  收藏",
            "  桌面",
        ];
        for (i, r) in rows.iter().enumerate() {
            let y = z.tree.top + 30 + i as i32 * 26;
            if y + 26 > z.tree.bottom {
                break;
            }
            let rr = RECT {
                left: z.tree.left + 4,
                top: y,
                right: z.tree.right - 4,
                bottom: y + 26,
            };
            if i == 2 {
                fill(hdc, &rr, mix(surf, s.acc, 0.12));
            }
            txt(
                hdc,
                &rr,
                r,
                if i == 2 { s.ink } else { s.ink_dim },
                f.f11,
                DT_LEFT,
            );
        }
    }

    // ── 右栏：页签 + 页面 ──
    let insp_rad = l.right.radius_px(1.0, z.insp.bottom - z.insp.top, rad_of);
    if l.right.float() {
        glass::drop_shadow(hdc, &z.insp, insp_rad, 1.0);
    }
    glass::fill_round(hdc, &z.insp, insp_rad, insp_rad, surf, 255);
    if l.right.stroke() != 0 {
        if l.right.float() {
            glass::stroke_round(hdc, &z.insp, insp_rad, line, l.right.stroke(), 255);
        } else {
            fill(
                hdc,
                &RECT {
                    left: z.insp.left,
                    top: z.insp.top,
                    right: z.insp.left + 1,
                    bottom: z.insp.bottom,
                },
                line,
            );
        }
    }
    let tabs = ["预览", "分类", "转换", "搜图"];
    let tabs_h = (z.page.top - z.insp.top).max(30);
    let tw = (z.insp.right - z.insp.left) / 4;
    for (i, t) in tabs.iter().enumerate() {
        let r = RECT {
            left: z.insp.left + i as i32 * tw,
            top: z.insp.top,
            right: z.insp.left + (i + 1) as i32 * tw,
            bottom: z.insp.top + tabs_h,
        };
        let on = i == 2;
        txt(
            hdc,
            &r,
            t,
            if on { s.ink } else { s.ink_off },
            f.f11,
            DT_CENTER,
        );
        if on {
            fill(
                hdc,
                &RECT {
                    left: r.left + 12,
                    top: r.bottom - 2,
                    right: r.right - 12,
                    bottom: r.bottom,
                },
                s.acc,
            );
        }
    }
    if tabs_h > 0 && z.insp.right > z.insp.left {
        // 页签下那条分隔：稿子 `.tabs` 用 `--line`，不是往底里掺 8%。
        fill(
            hdc,
            &RECT {
                left: z.insp.left,
                top: z.insp.top + tabs_h - 1,
                right: z.insp.right,
                bottom: z.insp.top + tabs_h,
            },
            line,
        );
    }
    let px = z.page.left + 12;
    let pw = (z.page.right - z.page.left - 24).max(40);
    let mut y = z.page.top + 8;
    txt(
        hdc,
        &RECT {
            left: px,
            top: y,
            right: px + pw,
            bottom: y + 20,
        },
        "输出格式",
        s.ink,
        f.f13,
        DT_LEFT,
    );
    y += 24;
    let fmts = ["JPG", "PNG", "WEBP", "AVIF"];
    let fw = (pw - 6) / 4;
    for (i, t) in fmts.iter().enumerate() {
        let r = RECT {
            left: px + i as i32 * (fw + 2),
            top: y,
            right: px + i as i32 * (fw + 2) + fw,
            bottom: y + 30,
        };
        if i == 1 {
            glass::fill_round(hdc, &r, tk.radius(30), tk.radius(30), s.acc, 255);
            txt(hdc, &r, t, s.acc_ink, f.f11, DT_CENTER);
        } else {
            // 未选态：稿子 `.fmt u` 是 `--ctl` 底 + `--ctlEdge` 边，不是白。
            glass::fill_round(hdc, &r, tk.radius(30), tk.radius(30), skin_field(s), 255);
            glass::stroke_round(hdc, &r, tk.radius(30), line_ctl(s), 1, 255);
            txt(hdc, &r, t, s.ink_dim, f.f11, DT_CENTER);
        }
    }
    y += 44;
    txt(
        hdc,
        &RECT {
            left: px,
            top: y,
            right: px + pw,
            bottom: y + 20,
        },
        "质量",
        s.ink,
        f.f13,
        DT_LEFT,
    );
    txt(
        hdc,
        &RECT {
            left: px,
            top: y,
            right: px + pw,
            bottom: y + 20,
        },
        "82",
        s.ink_dim,
        f.f11,
        DT_RIGHT,
    );
    y += 22;
    // 滑条与控件窗共用 `ui::kit::slider`：探针看到的轨道/走过段/滑头就是程序里画的那一套。
    kit::slider(
        hdc,
        &tk,
        s,
        RECT {
            left: px,
            top: y + 2,
            right: px + pw,
            bottom: y + 18,
        },
        82.0,
        0.0,
        100.0,
    );
    y += 34;
    txt(
        hdc,
        &RECT {
            left: px,
            top: y,
            right: px + pw,
            bottom: y + 20,
        },
        "输出到",
        s.ink,
        f.f13,
        DT_LEFT,
    );
    y += 24;
    let fld = RECT {
        left: px,
        top: y,
        right: px + pw - 60,
        bottom: y + 32,
    };
    field(hdc, &fld, s, f, "D:\\导出", line, tk.radius(32));
    let bb = RECT {
        left: px + pw - 54,
        top: y,
        right: px + pw,
        bottom: y + 32,
    };
    field(hdc, &bb, s, f, "浏览", line, tk.radius(32));
    y += 46;
    let cb = 18;
    let boxr = RECT {
        left: px,
        top: y,
        right: px + cb,
        bottom: y + cb,
    };
    glass::fill_round(hdc, &boxr, tk.radius(cb), tk.radius(cb), s.acc, 255);
    txt(hdc, &boxr, "✓", s.acc_ink, f.f13, DT_CENTER);
    txt(
        hdc,
        &RECT {
            left: px + cb + 8,
            top: y,
            right: px + pw,
            bottom: y + cb,
        },
        "保持目录结构",
        s.ink_dim,
        f.f11,
        DT_LEFT,
    );
    y += cb + 16;
    let prog = RECT {
        left: px,
        top: y,
        right: px + pw,
        bottom: y + 4,
    };
    fill(hdc, &prog, line);
    fill(
        hdc,
        &RECT {
            left: px,
            top: y,
            right: px + (pw as f64 * 0.42) as i32,
            bottom: y + 4,
        },
        s.acc,
    );
    txt(
        hdc,
        &RECT {
            left: px,
            top: y + 8,
            right: px + pw,
            bottom: y + 26,
        },
        "42%  ·  还剩 2 分 10 秒",
        s.ink_off,
        f.f11,
        DT_LEFT,
    );
    let by = (z.page.bottom - 40).max(y + 36);
    let btn = RECT {
        left: px,
        top: by,
        right: px + pw,
        bottom: by + 34,
    };
    glass::fill_round(hdc, &btn, tk.radius(34), tk.radius(34), s.acc, 255);
    txt(hdc, &btn, "开始转换", s.acc_ink, f.f13, DT_CENTER);

    // ── 底坞 + 状态行 ──
    let dock_rad = l.bottom.radius_px(1.0, z.dock.bottom - z.dock.top, rad_of);
    if l.bottom.float() {
        glass::drop_shadow(hdc, &z.dock, dock_rad, 1.0);
        glass::fill_round(hdc, &z.dock, dock_rad, dock_rad, surf, 255);
        if l.bottom.stroke() != 0 {
            glass::stroke_round(hdc, &z.dock, dock_rad, line, l.bottom.stroke(), 255);
        }
    } else {
        glass::fill_round(hdc, &z.dock, dock_rad, dock_rad, surf, 255);
        if l.bottom.stroke() != 0 {
            fill(
                hdc,
                &RECT {
                    left: z.dock.left,
                    top: z.dock.top,
                    right: z.dock.right,
                    bottom: z.dock.top + 1,
                },
                line,
            );
        }
    }
    let db = ["◧", "▦", "★", "⚙", "⌕"];
    let cy = z.dock.top + (z.dock.bottom - z.dock.top) / 2;
    for (i, g) in db.iter().enumerate() {
        let cx = z.dock.left + 34 + i as i32 * 44;
        txt(
            hdc,
            &RECT {
                left: cx - 18,
                top: cy - 14,
                right: cx + 18,
                bottom: cy + 14,
            },
            g,
            if i == 1 { s.acc } else { s.ink_dim },
            f.f13,
            DT_CENTER,
        );
    }
    txt(
        hdc,
        &RECT {
            left: z.dock.left,
            top: z.dock.top,
            right: z.dock.right - 20,
            bottom: z.dock.bottom,
        },
        "1280×800  ·  1,284 张  ·  选中 3 张  ·  状态：就绪",
        s.ink_off,
        f.f11,
        DT_RIGHT,
    );
    let _ = f.f12;
}

/// 卡片圆角：跟 `card_rad()` 同一档（`Tokens::radius_of()`，即皮肤 `g.radius`）。
fn card_rad(fallback: i32) -> i32 {
    fallback
}

/// 控件底：皮肤 `field` 键，没配就回落面板白（老皮肤照旧）。
fn skin_field(s: &Skin) -> u32 {
    if s.field != 0 { s.field } else { s.chrome_hi }
}

/// 控件描边：皮肤 `line_ctl` 键，没配就回落发丝线。
fn line_ctl(s: &Skin) -> u32 {
    if s.line_ctl != 0 { s.line_ctl } else { s.line }
}

unsafe fn field(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    r: &RECT,
    s: &Skin,
    f: &Fonts,
    text: &str,
    line: u32,
    rad: i32,
) {
    // 输入框底：稿子 `.srch`/`.in` 用的是 `--ctl`（皮肤 `field` 键），不是面板白。
    glass::fill_round(hdc, r, rad, rad, skin_field(s), 255);
    glass::stroke_round(
        hdc,
        r,
        rad,
        if s.line_ctl != 0 { s.line_ctl } else { line },
        1,
        255,
    );
    txt(
        hdc,
        &RECT {
            left: r.left + 9,
            top: r.top,
            right: r.right - 4,
            bottom: r.bottom,
        },
        text,
        s.ink,
        f.f11,
        DT_LEFT,
    );
}

unsafe fn txt(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    r: &RECT,
    s: &str,
    c: u32,
    f: HFONT,
    flags: windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT,
) {
    paint_gdi::text(hdc, r, s, c, f, flags | DT_VCENTER);
}

unsafe fn fill(hdc: windows::Win32::Graphics::Gdi::HDC, r: &RECT, c: u32) {
    if r.right <= r.left || r.bottom <= r.top {
        return;
    }
    glass::fill_round(hdc, r, 0, 0, c, 255);
}

// ── 离屏位图 ──────────────────────────────────────────────────────────

struct Canvas {
    mem: windows::Win32::Graphics::Gdi::HDC,
    dib: windows::Win32::Graphics::Gdi::HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    w: i32,
    h: i32,
}

impl Canvas {
    unsafe fn new(w: i32, h: i32, bg: u32) -> Canvas {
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
        let mut bits: *mut c_void = std::ptr::null_mut();
        let mem = CreateCompatibleDC(None);
        let dib = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            .expect("CreateDIBSection");
        let old = SelectObject(mem, HGDIOBJ(dib.0));
        let c = Canvas {
            mem,
            dib,
            old,
            bits: bits as *mut u8,
            w,
            h,
        };
        let all = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        fill(mem, &all, bg);
        c
    }

    /// 直通 RGBA（GDI 直写的像素 alpha 是 0，按 RGB 补不透明）。
    unsafe fn rgba(&self) -> Vec<u8> {
        let n = (self.w * self.h) as usize;
        let src = std::slice::from_raw_parts(self.bits as *const u8, n * 4);
        let mut out = vec![0u8; n * 4];
        for i in 0..n {
            let a = src[i * 4 + 3];
            if a == 0 {
                out[i * 4] = src[i * 4 + 2];
                out[i * 4 + 1] = src[i * 4 + 1];
                out[i * 4 + 2] = src[i * 4];
                out[i * 4 + 3] = 255;
            } else {
                let un = |c: u8| ((c as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8;
                out[i * 4] = un(src[i * 4 + 2]);
                out[i * 4 + 1] = un(src[i * 4 + 1]);
                out[i * 4 + 2] = un(src[i * 4]);
                out[i * 4 + 3] = 255;
            }
        }
        out
    }

    unsafe fn save(&self, path: &str) {
        let buf = self.rgba();
        let img = image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_raw(
            self.w as u32,
            self.h as u32,
            buf,
        )
        .expect("buffer");
        img.save(path).expect("save png");
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.mem, self.old);
            let _ = DeleteObject(HGDIOBJ(self.dib.0));
            let _ = DeleteDC(self.mem);
        }
    }
}

/// 把一张直通 RGBA 贴进画布。
unsafe fn blit(dst: &mut Canvas, src: &[u8], x0: i32, y0: i32) {
    for y in 0..H {
        for x in 0..W {
            let si = ((y * W + x) * 4) as usize;
            let dx = x0 + x;
            let dy = y0 + y;
            if dx < 0 || dy < 0 || dx >= dst.w || dy >= dst.h {
                continue;
            }
            let di = ((dy * dst.w + dx) * 4) as usize;
            let base = dst.bits.add(di);
            *base = src[si + 2];
            *base.add(1) = src[si + 1];
            *base.add(2) = src[si];
            *base.add(3) = 255;
        }
    }
}

/// 从一张 1280×800 的直通 RGBA 里截 (0,0,200,200)，最近邻放大 4×，贴到 (x0,y0)。
unsafe fn zoom_into(dst: &mut Canvas, src: &[u8], x0: i32, y0: i32) {
    let cell = CROP * ZOOM;
    for y in 0..cell {
        for x in 0..cell {
            let sx = x / ZOOM;
            let sy = y / ZOOM;
            let si = ((sy * W + sx) * 4) as usize;
            let dx = x0 + x;
            let dy = y0 + y;
            if dx >= dst.w || dy >= dst.h {
                continue;
            }
            let di = ((dy * dst.w + dx) * 4) as usize;
            let base = dst.bits.add(di);
            *base = src[si + 2];
            *base.add(1) = src[si + 1];
            *base.add(2) = src[si];
            *base.add(3) = 255;
        }
    }
}

struct Fonts {
    f11: HFONT,
    f13: HFONT,
    f12: HFONT,
    b22: HFONT,
}
impl Fonts {
    unsafe fn new(face: &str) -> Fonts {
        Fonts {
            f11: fonts::make(face, 11, false),
            f12: fonts::make(face, 12, false),
            f13: fonts::make(face, 13, false),
            b22: fonts::make(face, 22, true),
        }
    }
    unsafe fn free(&self) {
        for h in [self.f11, self.f13, self.f12, self.b22] {
            let _ = DeleteObject(HGDIOBJ(h.0));
        }
    }
}
