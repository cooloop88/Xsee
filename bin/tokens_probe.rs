//! 设计令牌探针：打印统一层 `ui::tokens` 的档位与 `glass::pal` 的颜色档
//! （设计 px 口径，scale = 1）。给人核对"这一个数从哪儿来"用。
//!
//! 出处只有两处：几何在 `ui/tokens.rs`，颜色由 `ui/palette.rs` 从皮肤基准现算。
//! 这里**不再读 `theme::REF_*`**——那批名字现在只是按稿子语义起的转发名。

use xsee_host::glass;
use xsee_host::theme;
use xsee_host::ui::palette::SkinRoles as _;
use xsee_host::ui::tokens::{Space, Tokens};

fn hex(c: u32) -> String {
    format!("{:06x}", c)
}

fn main() {
    let tk = Tokens::new(1.0);
    let skin = theme::glass_skin();
    let p = glass::pal(&skin);

    // ── 颜色：一律由皮肤基准现算 ──
    println!("wall {}", hex(p.wall));
    println!("win {}", hex(skin.win));
    println!("canvas {}", hex(skin.canvas));
    println!("glow {}", hex(p.wall_glow));
    println!("card {}", hex(p.card));
    println!("pane {}", hex(p.pane));
    println!("pane_solid {}", hex(p.pane_solid));
    println!("sel {}", hex(p.sel));
    println!("acc {}", hex(skin.acc));
    println!(
        "acc_deep {}",
        hex(skin.accent(xsee_host::ui::palette::AccentRole::Deep))
    );
    println!("ink {}", hex(p.ink));
    println!("ink_dim {}", hex(p.ink2));
    println!("mix_with {}", hex(skin.mix_with()));

    // ── 几何：从 Tokens 读 ──
    println!("bc_px {}", tk.space(Space::Md));
    println!("inset {}", tk.space(Space::Md));
    println!("pill_h {}", tk.bar_h());
    println!("dock_h {}", tk.bar_h());
    println!("vs_slot_w {}", tk.seg_slot());
    println!("icon {}", tk.icon());
    println!("vs_slot_h {}", tk.seg_slot());
    println!("item_h {}", tk.item_side());
    println!("item_rad {}", tk.radius(tk.item_side()));
    println!("frame_rad {}", tk.radius_of());
    println!("dlg_btn_h {}", tk.dlg_btn_h());
    println!("field_h {}", tk.field_h());

    // ── 动效：只有一个时长 ──
    println!("motion {}", xsee_host::anim::MOTION);
}
