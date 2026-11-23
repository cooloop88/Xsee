// 图形由 work/qc/xicon_add.py 从 Iconify 的 tabler 数据包取回摊平；
// 补一枚就是往那张表里加一行再跑一次，别手改图形本体。
//
// 菜单（顶部菜单、右键菜单、子菜单）左边那一列图标。这一份 Tabler·线是**兜底**：
// 现在所有取图口都先走 `glyphs::icon_named` 问当前图标库，这一套只在主题缺名字时顶上，
// 免得老皮肤或某套上游缺图时界面开天窗。图形原样取自 tabler，
// 命令已摊平成运行时解析器认识的那几种。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use crate::glyphs::{Glyph, Part};

static G_adjustments: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4 10 A 2 2 0 1 0 8 10 A 2 2 0 0 0 4 10 M 6 4 V 8 M 6 12 V 20 M 10 16 A 2 2 0 1 0 14 16 A 2 2 0 0 0 10 16 M 12 4 V 14 M 12 18 V 20 M 16 7 A 2 2 0 1 0 20 7 A 2 2 0 0 0 16 7 M 18 4 V 5 M 18 9 V 20",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_alphabet_latin: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 6 10 H 8 A 2 2 0 0 1 10 12 V 17 H 7 A 2 2 0 1 1 7 13 H 10 M 14 7 V 17 M 14 12 A 2 2 0 0 1 16 10 H 17 A 2 2 0 0 1 19 12 V 15 A 2 2 0 0 1 17 17 H 16 A 2 2 0 0 1 14 15 z",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_apps: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4 5 A 1 1 0 0 1 5 4 H 9 A 1 1 0 0 1 10 5 V 9 A 1 1 0 0 1 9 10 H 5 A 1 1 0 0 1 4 9 z M 4 15 A 1 1 0 0 1 5 14 H 9 A 1 1 0 0 1 10 15 V 19 A 1 1 0 0 1 9 20 H 5 A 1 1 0 0 1 4 19 z M 14 15 A 1 1 0 0 1 15 14 H 19 A 1 1 0 0 1 20 15 V 19 A 1 1 0 0 1 19 20 H 15 A 1 1 0 0 1 14 19 z M 14 7 H 20 M 17 4 V 10",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_arrow_bar_up: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 12 4 V 14 M 12 4 L 16 8 M 12 4 L 8 8 M 4 20 H 20",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_arrow_forward_up: Glyph = Glyph {
    grid: 24.0,
    parts: &[
        Part {
            d: "M 15 14 L 19 10 L 15 6",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 19 10 H 8 A 4 4 0 1 0 8 18 H 9",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
    ],
};
static G_arrow_left: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 5 12 H 19 M 5 12 L 11 18 M 5 12 L 11 6",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_arrow_right: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 5 12 H 19 M 13 18 L 19 12 M 13 6 L 19 12",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_arrows_sort: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 3 9 L 7 5 L 11 9 M 7 5 V 19 M 21 15 L 17 19 L 13 15 M 17 19 V 5",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_browser: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4 8 H 20 M 4 6 A 2 2 0 0 1 6 4 H 18 A 2 2 0 0 1 20 6 V 18 A 2 2 0 0 1 18 20 H 6 A 2 2 0 0 1 4 18 z M 8 4 V 8",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_browser_plus: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4 8 H 20 M 12 20 H 6 A 2 2 0 0 1 4 18 V 6 A 2 2 0 0 1 6 4 H 18 A 2 2 0 0 1 20 6 V 12 M 8 4 V 8 M 16 19 H 22 M 19 16 V 22",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_calendar: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4 7 A 2 2 0 0 1 6 5 H 18 A 2 2 0 0 1 20 7 V 19 A 2 2 0 0 1 18 21 H 6 A 2 2 0 0 1 4 19 z M 16 3 V 7 M 8 3 V 7 M 4 11 H 20 M 11 15 H 12 M 12 15 V 18",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_category: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4 4 H 10 V 10 H 4 z M 14 4 H 20 V 10 H 14 z M 4 14 H 10 V 20 H 4 z M 14 17 A 3 3 0 1 0 20 17 A 3 3 0 1 0 14 17",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_clipboard: Glyph = Glyph {
    grid: 24.0,
    parts: &[
        Part {
            d: "M 9 5 H 7 A 2 2 0 0 0 5 7 V 19 A 2 2 0 0 0 7 21 H 17 A 2 2 0 0 0 19 19 V 7 A 2 2 0 0 0 17 5 H 15",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 9 5 A 2 2 0 0 1 11 3 H 13 A 2 2 0 0 1 15 5 A 2 2 0 0 1 13 7 H 11 A 2 2 0 0 1 9 5",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
    ],
};
static G_clock_plus: Glyph = Glyph {
    grid: 24.0,
    parts: &[
        Part {
            d: "M 20.98 12.54 A 9 9 0 1 0 12.52 20.98 M 16 19 H 22 M 19 16 V 22",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 12 7 V 12 L 15 15",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
    ],
};
static G_copy: Glyph = Glyph {
    grid: 24.0,
    parts: &[
        Part {
            d: "M 7 9.67 A 2.67 2.67 0 0 1 9.67 7 H 18.33 A 2.67 2.67 0 0 1 21 9.67 V 18.33 A 2.67 2.67 0 0 1 18.33 21 H 9.67 A 2.67 2.67 0 0 1 7 18.33 z",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 4.01 16.74 A 2 2 0 0 1 3 15 V 5 C 3 3.9 3.9 3 5 3 H 15 C 15.75 3 16.16 3.38 16.5 4",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
    ],
};
static G_copy_plus: Glyph = Glyph {
    grid: 24.0,
    parts: &[
        Part {
            d: "M 7 9.67 A 2.67 2.67 0 0 1 9.67 7 H 18.33 A 2.67 2.67 0 0 1 21 9.67 V 18.33 A 2.67 2.67 0 0 1 18.33 21 H 9.67 A 2.67 2.67 0 0 1 7 18.33 z",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 4.01 16.74 A 2 2 0 0 1 3 15 V 5 C 3 3.9 3.9 3 5 3 H 15 C 15.75 3 16.16 3.38 16.5 4 M 11 14 H 17 M 14 11 V 17",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
    ],
};
static G_database_cog: Glyph = Glyph {
    grid: 24.0,
    parts: &[
        Part {
            d: "M 4 6 C 4 7.66 7.58 9 12 9 S 20 7.66 20 6 S 16.42 3 12 3 S 4 4.34 4 6",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 4 6 V 12 C 4 13.66 7.58 15 12 15 C 12.21 15 12.42 15 12.63 14.99 M 20 11.5 V 6",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 4 12 V 18 C 4 19.66 7.58 21 12 21 M 17 19 A 2 2 0 1 0 21 19 A 2 2 0 1 0 17 19 M 19 15.5 V 17 M 19 21 V 22.5 M 22.03 17.25 L 20.73 18 M 17.27 20 L 15.97 20.75 M 15.97 17.25 L 17.27 18 M 20.73 20 L 22.03 20.75",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
    ],
};
static G_device_desktop: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 3 5 A 1 1 0 0 1 4 4 H 20 A 1 1 0 0 1 21 5 V 15 A 1 1 0 0 1 20 16 H 4 A 1 1 0 0 1 3 15 z M 7 20 H 17 M 9 16 V 20 M 15 16 V 20",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_external_link: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 12 6 H 6 A 2 2 0 0 0 4 8 V 18 A 2 2 0 0 0 6 20 H 16 A 2 2 0 0 0 18 18 V 12 M 11 13 L 20 4 M 15 4 H 20 V 9",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_eye: Glyph = Glyph {
    grid: 24.0,
    parts: &[
        Part {
            d: "M 10 12 A 2 2 0 1 0 14 12 A 2 2 0 0 0 10 12",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 21 12 C 18.6 16 15.6 18 12 18 C 8.4 18 5.4 16 3 12 C 5.4 8 8.4 6 12 6 C 15.6 6 18.6 8 21 12",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
    ],
};
static G_file_info: Glyph = Glyph {
    grid: 24.0,
    parts: &[
        Part {
            d: "M 14 3 V 7 A 1 1 0 0 0 15 8 H 19",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 17 21 H 7 A 2 2 0 0 1 5 19 V 5 A 2 2 0 0 1 7 3 H 14 L 19 8 V 19 A 2 2 0 0 1 17 21",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 11 14 H 12 V 18 H 13 M 12 11 H 12.01",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
    ],
};
static G_file_off: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 3 3 L 21 21 M 7 3 H 14 L 19 8 V 15 M 19 19 A 2 2 0 0 1 17 21 H 7 A 2 2 0 0 1 5 19 V 5",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_file_symlink: Glyph = Glyph {
    grid: 24.0,
    parts: &[
        Part {
            d: "M 4 21 V 17 A 3 3 0 0 1 7 14 H 12",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 9 17 L 12 14 L 9 11 M 14 3 V 7 A 1 1 0 0 0 15 8 H 19",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 5 11 V 5 A 2 2 0 0 1 7 3 H 14 L 19 8 V 19 A 2 2 0 0 1 17 21 H 7.5",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
    ],
};
static G_filter: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4 4 H 20 V 6.17 A 2 2 0 0 1 19.41 7.59 L 15 12 V 19 L 9 21 V 12.5 L 4.52 7.57 A 2 2 0 0 1 4 6.23 z",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_folder: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 5 4 H 9 L 12 7 H 19 A 2 2 0 0 1 21 9 V 17 A 2 2 0 0 1 19 19 H 5 A 2 2 0 0 1 3 17 V 6 A 2 2 0 0 1 5 4",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_folder_off: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 8 4 H 9 L 12 7 H 19 A 2 2 0 0 1 21 9 V 17 M 19 19 H 5 A 2 2 0 0 1 3 17 V 6 A 2 2 0 0 1 4.19 4.17 M 3 3 L 21 21",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_folder_open: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 5 19 L 7.76 11.65 A 1 1 0 0 1 8.69 11 H 21 A 1 1 0 0 1 21.99 12.16 L 20.99 17.38 A 2 2 0 0 1 19.03 19 z A 2 2 0 0 1 3 17 V 6 A 2 2 0 0 1 5 4 H 9 L 12 7 H 19 A 2 2 0 0 1 21 9 V 11",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_folder_plus: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 12 19 H 5 A 2 2 0 0 1 3 17 V 6 A 2 2 0 0 1 5 4 H 9 L 12 7 H 19 A 2 2 0 0 1 21 9 V 12.5 M 16 19 H 22 M 19 16 V 22",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_folder_search: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 11 19 H 5 A 2 2 0 0 1 3 17 V 6 A 2 2 0 0 1 5 4 H 9 L 12 7 H 19 A 2 2 0 0 1 21 9 V 11.5 M 15 18 A 3 3 0 1 0 21 18 A 3 3 0 1 0 15 18 M 20.2 20.2 L 22 22",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_folder_share: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 13 19 H 5 A 2 2 0 0 1 3 17 V 6 A 2 2 0 0 1 5 4 H 9 L 12 7 H 19 A 2 2 0 0 1 21 9 V 13 M 16 22 L 21 17 M 21 21.5 V 17 H 16.5",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_help_circle: Glyph = Glyph {
    grid: 24.0,
    parts: &[
        Part {
            d: "M 3 12 A 9 9 0 1 0 21 12 A 9 9 0 0 0 3 12 M 12 16 V 16.01",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 12 13 A 2 2 0 0 0 12.91 9.22 A 1.98 1.98 0 0 0 10.5 9.7",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
    ],
};
static G_info_circle: Glyph = Glyph {
    grid: 24.0,
    parts: &[
        Part {
            d: "M 3 12 A 9 9 0 1 0 21 12 A 9 9 0 0 0 3 12 M 12 9 H 12.01",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 11 12 H 12 V 16 H 13",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
    ],
};
static G_layout_bottombar: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4 6 A 2 2 0 0 1 6 4 H 18 A 2 2 0 0 1 20 6 V 18 A 2 2 0 0 1 18 20 H 6 A 2 2 0 0 1 4 18 z M 4 15 H 20",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_layout_collage: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4 6 A 2 2 0 0 1 6 4 H 18 A 2 2 0 0 1 20 6 V 18 A 2 2 0 0 1 18 20 H 6 A 2 2 0 0 1 4 18 z M 10 4 L 14 20 M 12 12 L 4 14",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_layout_grid: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4 5 A 1 1 0 0 1 5 4 H 9 A 1 1 0 0 1 10 5 V 9 A 1 1 0 0 1 9 10 H 5 A 1 1 0 0 1 4 9 z M 14 5 A 1 1 0 0 1 15 4 H 19 A 1 1 0 0 1 20 5 V 9 A 1 1 0 0 1 19 10 H 15 A 1 1 0 0 1 14 9 z M 4 15 A 1 1 0 0 1 5 14 H 9 A 1 1 0 0 1 10 15 V 19 A 1 1 0 0 1 9 20 H 5 A 1 1 0 0 1 4 19 z M 14 15 A 1 1 0 0 1 15 14 H 19 A 1 1 0 0 1 20 15 V 19 A 1 1 0 0 1 19 20 H 15 A 1 1 0 0 1 14 19 z",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_layout_list: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4 6 A 2 2 0 0 1 6 4 H 18 A 2 2 0 0 1 20 6 V 8 A 2 2 0 0 1 18 10 H 6 A 2 2 0 0 1 4 8 z M 4 16 A 2 2 0 0 1 6 14 H 18 A 2 2 0 0 1 20 16 V 18 A 2 2 0 0 1 18 20 H 6 A 2 2 0 0 1 4 18 z",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_layout_navbar: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4 6 A 2 2 0 0 1 6 4 H 18 A 2 2 0 0 1 20 6 V 18 A 2 2 0 0 1 18 20 H 6 A 2 2 0 0 1 4 18 z M 4 9 H 20",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_layout_navbar_collapse: Glyph = Glyph {
    grid: 24.0,
    parts: &[
        Part {
            d: "M 4 18 V 6 A 2 2 0 0 1 6 4 H 18 A 2 2 0 0 1 20 6 V 18 A 2 2 0 0 1 18 20 H 6 A 2 2 0 0 1 4 18 M 4 9 H 20",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 10 16 L 12 14 L 14 16",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
    ],
};
static G_layout_sidebar: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4 6 A 2 2 0 0 1 6 4 H 18 A 2 2 0 0 1 20 6 V 18 A 2 2 0 0 1 18 20 H 6 A 2 2 0 0 1 4 18 z M 9 4 V 20",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_layout_sidebar_right: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4 6 A 2 2 0 0 1 6 4 H 18 A 2 2 0 0 1 20 6 V 18 A 2 2 0 0 1 18 20 H 6 A 2 2 0 0 1 4 18 z M 15 4 V 20",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_list: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 9 6 H 20 M 9 12 H 20 M 9 18 H 20 M 5 6 V 6.01 M 5 12 V 12.01 M 5 18 V 18.01",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_list_details: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 13 5 H 21 M 13 9 H 18 M 13 15 H 21 M 13 19 H 18 M 3 5 A 1 1 0 0 1 4 4 H 8 A 1 1 0 0 1 9 5 V 9 A 1 1 0 0 1 8 10 H 4 A 1 1 0 0 1 3 9 z M 3 15 A 1 1 0 0 1 4 14 H 8 A 1 1 0 0 1 9 15 V 19 A 1 1 0 0 1 8 20 H 4 A 1 1 0 0 1 3 19 z",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_list_numbers: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 11 6 H 20 M 11 12 H 20 M 12 18 H 20 M 4 16 A 2 2 0 1 1 8 16 C 8 16.59 7.5 17 7 17.5 L 4 20 H 8 M 6 10 V 4 L 4 6",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_logout: Glyph = Glyph {
    grid: 24.0,
    parts: &[
        Part {
            d: "M 14 8 V 6 A 2 2 0 0 0 12 4 H 5 A 2 2 0 0 0 3 6 V 18 A 2 2 0 0 0 5 20 H 12 A 2 2 0 0 0 14 18 V 16",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 9 12 H 21 L 18 9 M 18 15 L 21 12",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
    ],
};
static G_notes: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 5 5 A 2 2 0 0 1 7 3 H 17 A 2 2 0 0 1 19 5 V 19 A 2 2 0 0 1 17 21 H 7 A 2 2 0 0 1 5 19 z M 9 7 H 15 M 9 11 H 15 M 9 15 H 13",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_pencil: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4 20 H 8 L 18.5 9.5 A 2.83 2.83 0 1 0 14.5 5.5 L 4 16 z M 13.5 6.5 L 17.5 10.5",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_photo: Glyph = Glyph {
    grid: 24.0,
    parts: &[
        Part {
            d: "M 15 8 H 15.01 M 3 6 A 3 3 0 0 1 6 3 H 18 A 3 3 0 0 1 21 6 V 18 A 3 3 0 0 1 18 21 H 6 A 3 3 0 0 1 3 18 z",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 3 16 L 8 11 C 8.93 10.11 10.07 10.11 11 11 L 16 16",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 14 14 L 15 13 C 15.93 12.11 17.07 12.11 18 13 L 21 16",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
    ],
};
static G_photo_edit: Glyph = Glyph {
    grid: 24.0,
    parts: &[
        Part {
            d: "M 15 8 H 15.01 M 11 20 H 7 A 3 3 0 0 1 4 17 V 7 A 3 3 0 0 1 7 4 H 17 A 3 3 0 0 1 20 7 V 11",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 4 15 L 8 11 C 8.93 10.11 10.07 10.11 11 11 L 14 14 M 14 14 L 15 13 C 15.31 12.7 15.64 12.5 15.99 12.4 M 18.42 15.61 A 2.1 2.1 0 0 1 21.39 18.58 L 18 22 H 15 V 19 z",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
    ],
};
static G_photo_search: Glyph = Glyph {
    grid: 24.0,
    parts: &[
        Part {
            d: "M 15 8 H 15.01 M 11.5 21 H 6 A 3 3 0 0 1 3 18 V 6 A 3 3 0 0 1 6 3 H 18 A 3 3 0 0 1 21 6 V 11.5",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 15 18 A 3 3 0 1 0 21 18 A 3 3 0 1 0 15 18 M 20.2 20.2 L 22 22 M 3 16 L 8 11 C 8.93 10.11 10.07 10.11 11 11 L 13 13",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
    ],
};
static G_refresh: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 20 11 A 8.1 8.1 0 0 0 4.5 9 M 4 5 V 9 H 8 M 4 13 A 8.1 8.1 0 0 0 19.5 15 M 20 19 V 15 H 16",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_scissors: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 3 7 A 3 3 0 1 0 9 7 A 3 3 0 1 0 3 7 M 3 17 A 3 3 0 1 0 9 17 A 3 3 0 1 0 3 17 M 8.6 8.6 L 19 19 M 8.6 15.4 L 19 5",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_search: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 3 10 A 7 7 0 1 0 17 10 A 7 7 0 1 0 3 10 M 21 21 L 15 15",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_select_all: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 8 9 A 1 1 0 0 1 9 8 H 15 A 1 1 0 0 1 16 9 V 15 A 1 1 0 0 1 15 16 H 9 A 1 1 0 0 1 8 15 z M 12 20 V 20.01 M 16 20 V 20.01 M 8 20 V 20.01 M 4 20 V 20.01 M 4 16 V 16.01 M 4 12 V 12.01 M 4 8 V 8.01 M 4 4 V 4.01 M 8 4 V 4.01 M 12 4 V 4.01 M 16 4 V 4.01 M 20 4 V 4.01 M 20 8 V 8.01 M 20 12 V 12.01 M 20 16 V 16.01 M 20 20 V 20.01",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_sort_ascending: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4 6 H 11 M 4 12 H 11 M 4 18 H 13 M 15 9 L 18 6 L 21 9 M 18 6 V 18",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_sort_ascending_letters: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 15 10 V 5 C 15 3.62 15.62 3 17 3 S 19 3.62 19 5 V 10 M 19 7 H 15 M 19 21 H 15 L 19 14 H 15 M 4 15 L 7 18 L 10 15 M 7 6 V 18",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_sort_ascending_numbers: Glyph = Glyph {
    grid: 24.0,
    parts: &[
        Part {
            d: "M 4 15 L 7 18 L 10 15 M 7 6 V 18 M 17 3 A 2 2 0 0 1 19 5 V 8 A 2 2 0 1 1 15 8 V 5 A 2 2 0 0 1 17 3 M 15 16 A 2 2 0 1 0 19 16 A 2 2 0 1 0 15 16",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 19 16 V 19 A 2 2 0 0 1 17 21 H 15.5",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
    ],
};
static G_sort_descending: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4 6 H 13 M 4 12 H 11 M 4 18 H 11 M 15 15 L 18 18 L 21 15 M 18 6 V 18",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_tag_off: Glyph = Glyph {
    grid: 24.0,
    parts: &[
        Part {
            d: "M 7.15 7.14 A 0.5 0.5 0 0 0 7.5 8 A 0.5 0.5 0 0 0 7.84 7.87",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 3.88 3.88 A 3 3 0 0 0 3 6 V 11.17 A 2 2 0 0 0 3.59 12.59 L 11.3 20.3 A 2.41 2.41 0 0 0 14.7 20.3 L 17.5 17.5 M 19.5 15.5 L 20.29 14.71 A 2.41 2.41 0 0 0 20.29 11.3 L 12.58 3.59 A 2 2 0 0 0 11.17 3 H 7 M 3 3 L 21 21",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
    ],
};
static G_tag_plus: Glyph = Glyph {
    grid: 24.0,
    parts: &[
        Part {
            d: "M 6.5 7.5 A 1 1 0 1 0 8.5 7.5 A 1 1 0 1 0 6.5 7.5",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
        Part {
            d: "M 21 13 A 2.4 2.4 0 0 0 20.3 11.3 L 12.59 3.59 A 2 2 0 0 0 11.17 3 H 6 A 3 3 0 0 0 3 6 V 11.17 A 2 2 0 0 0 3.59 12.59 L 11.3 20.3 C 11.77 20.77 12.38 21 13 21 M 16 19 H 22 M 19 16 V 22",
            fill: false,
            even: false,
            alpha: 1.0,
            w: 2.0,
            dx: 0.0,
            dy: 0.0,
        },
    ],
};
static G_transform: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 3 6 A 3 3 0 1 0 9 6 A 3 3 0 0 0 3 6 M 21 11 V 8 A 2 2 0 0 0 19 6 H 13 L 16 9 M 16 3 L 13 6 M 3 13 V 16 A 2 2 0 0 0 5 18 H 11 L 8 15 M 8 21 L 11 18 M 15 18 A 3 3 0 1 0 21 18 A 3 3 0 0 0 15 18",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_trash: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4 7 H 20 M 10 11 V 17 M 14 11 V 17 M 5 7 L 6 19 A 2 2 0 0 0 8 21 H 16 A 2 2 0 0 0 18 19 L 19 7 M 9 7 V 4 A 1 1 0 0 1 10 3 H 14 A 1 1 0 0 1 15 4 V 7",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_typography: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4 20 H 7 M 14 20 H 21 M 6.9 15 H 13.8 M 10.2 6.3 L 16 20 M 5 20 L 11 4 H 13 L 20 20",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};

static G_aspect_ratio: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 3 7 A 2 2 0 0 1 5 5 H 19 A 2 2 0 0 1 21 7 V 17 A 2 2 0 0 1 19 19 H 5 A 2 2 0 0 1 3 17 z M 7 12 V 9 H 10 M 17 12 V 15 H 14",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_brush: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 3 21 V 17 A 4 4 0 1 1 7 21 z M 21 3 A 16 16 0 0 0 8.2 13.2 M 21 3 A 16 16 0 0 1 10.8 15.8 M 10.6 9 A 9 9 0 0 1 15 13.4",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_calendar_plus: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 12.5 21 H 6 A 2 2 0 0 1 4 19 V 7 A 2 2 0 0 1 6 5 H 18 A 2 2 0 0 1 20 7 V 12 M 16 3 V 7 M 8 3 V 7 M 4 11 H 20 M 16 19 H 22 M 19 16 V 22",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_chevron_left: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 15 6 L 9 12 L 15 18",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_chevron_right: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 9 6 L 15 12 L 9 18",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_command: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 7 9 A 2 2 0 1 1 9 7 V 17 A 2 2 0 1 1 7 15 H 17 A 2 2 0 1 1 15 17 V 7 A 2 2 0 1 1 17 9 z",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_database: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4 6 A 8 3 0 1 0 20 6 A 8 3 0 1 0 4 6 M 4 6 V 12 A 8 3 0 0 0 20 12 V 6 M 4 12 V 18 A 8 3 0 0 0 20 18 V 12",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_database_export: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4 6 C 4 7.66 7.58 9 12 9 C 16.42 9 20 7.66 20 6 C 20 4.34 16.42 3 12 3 C 7.58 3 4 4.34 4 6 M 4 6 V 12 C 4 13.66 7.58 15 12 15 C 13.12 15 14.18 14.91 15.15 14.76 M 20 12 V 6 M 4 12 V 18 C 4 19.66 7.58 21 12 21 C 12.16 21 12.31 21 12.47 21 M 16 19 H 22 M 19 16 L 22 19 L 19 22",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_database_import: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4 6 C 4 7.66 7.58 9 12 9 C 16.42 9 20 7.66 20 6 C 20 4.34 16.42 3 12 3 C 7.58 3 4 4.34 4 6 M 4 6 V 12 C 4 13.66 7.58 15 12 15 C 12.86 15 13.68 14.95 14.45 14.86 M 20 12 V 6 M 4 12 V 18 C 4 19.66 7.58 21 12 21 C 12.17 21 12.34 21 12.51 20.99 M 19 22 V 16 M 22 19 L 19 16 L 16 19",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_file: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 14 3 V 7 A 1 1 0 0 0 15 8 H 19 M 17 21 H 7 A 2 2 0 0 1 5 19 V 5 A 2 2 0 0 1 7 3 H 14 L 19 8 V 19 A 2 2 0 0 1 17 21",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_file_shredder: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 14 3 V 7 A 1 1 0 0 0 15 8 H 19 M 5 12 V 5 A 2 2 0 0 1 7 3 H 14 L 19 8 V 12 M 3 12 H 21 M 6 16 V 18 M 10 16 V 22 M 14 16 V 18 M 18 16 V 20",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_filter_off: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 8 4 H 20 V 6.17 A 2 2 0 0 1 19.41 7.59 L 15.5 11.5 M 15 15 V 19 L 9 21 V 12.5 L 4.52 7.57 A 2 2 0 0 1 4 6.23 V 4 M 3 3 L 21 21",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_frame: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4 7 H 20 M 4 17 H 20 M 7 4 V 20 M 17 4 V 20",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_layout_sidebar_right_collapse: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4 6 A 2 2 0 0 1 6 4 H 18 A 2 2 0 0 1 20 6 V 18 A 2 2 0 0 1 18 20 H 6 A 2 2 0 0 1 4 18 z M 15 4 V 20 M 9 10 L 11 12 L 9 14",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_line_height: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 3 8 L 6 5 L 9 8 M 3 16 L 6 19 L 9 16 M 6 5 V 19 M 13 6 H 20 M 13 12 H 20 M 13 18 H 20",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_link: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 9 15 L 15 9 M 11 6 L 11.46 5.46 A 5 5 0 0 1 18.53 12.54 L 18 13 M 13 18 L 12.6 18.53 A 5.07 5.07 0 0 1 5.48 18.53 A 4.97 4.97 0 0 1 5.48 11.46 L 6 11",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_lock: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 5 13 A 2 2 0 0 1 7 11 H 17 A 2 2 0 0 1 19 13 V 19 A 2 2 0 0 1 17 21 H 7 A 2 2 0 0 1 5 19 z M 11 16 A 1 1 0 1 0 13 16 A 1 1 0 0 0 11 16 M 8 11 V 7 A 4 4 0 1 1 16 7 V 11",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_menu_2: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4 6 H 20 M 4 12 H 20 M 4 18 H 20",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_minus: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 5 12 H 19",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_plus: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 12 5 V 19 M 5 12 H 19",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_palette: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 12 21 A 9 9 0 0 1 12 3 C 16.97 3 21 6.58 21 11 C 21 12.06 20.53 13.08 19.68 13.83 C 18.84 14.58 17.69 15 16.5 15 H 14 A 2 2 0 0 0 13 18.75 A 1.3 1.3 0 0 1 12 21 M 7.5 10.5 A 1 1 0 1 0 9.5 10.5 A 1 1 0 1 0 7.5 10.5 M 11.5 7.5 A 1 1 0 1 0 13.5 7.5 A 1 1 0 1 0 11.5 7.5 M 15.5 10.5 A 1 1 0 1 0 17.5 10.5 A 1 1 0 1 0 15.5 10.5",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_photo_minus: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 15 8 H 15.01 M 12.5 21 H 6 A 3 3 0 0 1 3 18 V 6 A 3 3 0 0 1 6 3 H 18 A 3 3 0 0 1 21 6 V 15 M 3 16 L 8 11 C 8.93 10.11 10.07 10.11 11 11 L 15 15 M 14 14 L 15 13 C 15.93 12.11 17.07 12.11 18 13 L 20 15 M 16 19 H 22",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_photo_plus: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 15 8 H 15.01 M 12.5 21 H 6 A 3 3 0 0 1 3 18 V 6 A 3 3 0 0 1 6 3 H 18 A 3 3 0 0 1 21 6 V 12.5 M 3 16 L 8 11 C 8.93 10.11 10.07 10.11 11 11 L 15 15 M 14 14 L 15 13 C 15.67 12.36 16.45 12.18 17.18 12.46 M 16 19 H 22 M 19 16 V 22",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_restore: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 3.06 13 A 9 9 0 1 0 3.55 8.91 M 3 4 V 9 H 8 M 11 12 A 1 1 0 1 0 13 12 A 1 1 0 1 0 11 12",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_rotate_2: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 15 4.55 A 8 8 0 0 0 9 19.45 M 9 15 V 20 H 4 M 18.37 7.16 V 7.17 M 13 19.94 V 19.95 M 16.84 18.37 V 18.38 M 19.37 15.1 V 15.11 M 19.94 11 V 11.01",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_rotate_clockwise: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 4.05 11 A 8 8 0 1 1 4.55 15 M 4.05 20 V 15 H 9.05",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_screenshot: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 7 19 A 2 2 0 0 1 5 17 M 5 13 V 11 M 5 7 A 2 2 0 0 1 7 5 M 11 5 H 13 M 17 5 A 2 2 0 0 1 19 7 M 19 11 V 13 M 19 17 V 21 M 21 19 H 17 M 13 19 H 11",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_search_off: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 5.04 5.06 A 7 7 0 0 0 14.95 14.95 M 16.53 12.52 A 7 7 0 0 0 7.5 3.46 M 3 3 L 21 21",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_square: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 3 5 A 2 2 0 0 1 5 3 H 19 A 2 2 0 0 1 21 5 V 19 A 2 2 0 0 1 19 21 H 5 A 2 2 0 0 1 3 19 z",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_tools: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 3 21 H 7 L 20 8 A 1.5 1.5 0 0 0 16 4 L 3 17 z M 14.5 5.5 L 18.5 9.5 M 12 8 L 7 3 L 3 7 L 8 12 M 7 8 L 5.5 9.5 M 16 12 L 21 17 L 17 21 L 12 16 M 16 17 L 14.5 18.5",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_x: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 18 6 L 6 18 M 6 6 L 18 18",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_zoom_in: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 3 10 A 7 7 0 1 0 17 10 A 7 7 0 1 0 3 10 M 7 10 H 13 M 10 7 V 13 M 21 21 L 15 15",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_zoom_out: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 3 10 A 7 7 0 1 0 17 10 A 7 7 0 1 0 3 10 M 7 10 H 13 M 21 21 L 15 15",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_zoom_reset: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 21 21 L 15 15 M 3.27 12.04 A 7.02 7.02 0 0 0 9.9 17 A 7.01 7.01 0 0 0 16.95 10.87 A 7 7 0 0 0 11.63 3.2 A 7.02 7.02 0 0 0 3.39 7.6 M 3 4 V 8 H 7",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};
static G_zoom_scan: Glyph = Glyph {
    grid: 24.0,
    parts: &[Part {
        d: "M 8 11 A 3 3 0 1 0 14 11 A 3 3 0 0 0 8 11 M 16 16 L 13.5 13.5 M 3 7 V 5 A 2 2 0 0 1 5 3 H 7 M 3 17 V 19 A 2 2 0 0 0 5 21 H 7 M 17 3 H 19 A 2 2 0 0 1 21 5 V 7 M 17 21 H 19 A 2 2 0 0 0 21 19 V 17",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }],
};

// 图标互动这一组：固定 Tabler·线，取自 tabler 数据包摊平（见 work/qc/xicon_menu_fx.py）。
// 图标互动（标题） = tabler/sparkles
static G_icons_fx: Glyph = Glyph {
    grid: 24.0,
    parts: &[
    Part {
        d: "M 16 18 A 2 2 0 0 1 18 20 A 2 2 0 0 1 20 18 A 2 2 0 0 1 18 16 A 2 2 0 0 1 16 18 M 16 6 A 2 2 0 0 1 18 8 A 2 2 0 0 1 20 6 A 2 2 0 0 1 18 4 A 2 2 0 0 1 16 6 M 9 18 A 6 6 0 0 1 15 12 A 6 6 0 0 1 9 6 A 6 6 0 0 1 3 12 A 6 6 0 0 1 9 18",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }
    ],
};

// 磁吸浮起 = tabler/magnet
static G_magnet: Glyph = Glyph {
    grid: 24.0,
    parts: &[
    Part {
        d: "M 4 13 V 5 A 2 2 0 0 1 6 3 H 7 A 2 2 0 0 1 9 5 V 13 A 2 2 0 0 0 15 13 V 5 A 2 2 0 0 1 17 3 H 18 A 2 2 0 0 1 20 5 V 13 A 8 8 0 0 1 4 13 M 4 8 H 9 M 15 8 H 19",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }
    ],
};

// 果冻按压 = tabler/hand-click
static G_press: Glyph = Glyph {
    grid: 24.0,
    parts: &[
    Part {
        d: "M 8 13 V 4.5 A 1.5 1.5 0 0 1 11 4.5 V 12 M 11 11.5 V 9.5 A 1.5 1.5 0 0 1 14 9.5 V 12 M 14 10.5 A 1.5 1.5 0 0 1 17 10.5 V 12",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    },
    Part {
        d: "M 17 11.5 A 1.5 1.5 0 0 1 20 11.5 V 16 A 6 6 0 0 1 14 22 H 12 H 12.21 A 6 6 0 0 1 7.2 19.3 L 7 19 C 6.69 18.52 5.59 16.61 3.71 13.27 A 1.5 1.5 0 0 1 4.25 11.25 A 1.87 1.87 0 0 1 6.53 11.53 L 8 13 M 5 3 L 4 2 M 4 7 H 3 M 14 3 L 15 2 M 15 6 H 16",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }
    ],
};

// 立体倾斜 = tabler/rotate-3d
static G_tilt: Glyph = Glyph {
    grid: 24.0,
    parts: &[
    Part {
        d: "M 12 3 A 7 7 0 0 1 19 10 V 14 L 16 11 M 22 11 L 19 14 M 8 15.5 L 3 12.5 L 8 9.5 L 13 12.5 V 18 L 8 21 Z",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    },
    Part {
        d: "M 3 12.5 V 18 L 8 21 M 8 15.54 L 13 12.52",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }
    ],
};

// 连锁弹跳 = tabler/bounce-right
static G_bounce: Glyph = Glyph {
    grid: 24.0,
    parts: &[
    Part {
        d: "M 4 15.5 C 7 14.5 9.5 15 12 20 C 12.5 17 13.5 14.5 15 12 M 18 9 A 2 2 0 1 1 18 5 A 2 2 0 0 1 18 9",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }
    ],
};

// 橡皮筋拖拽 = tabler/hand-grab
static G_rubber: Glyph = Glyph {
    grid: 24.0,
    parts: &[
    Part {
        d: "M 8 11 V 7.5 A 1.5 1.5 0 0 1 11 7.5 V 10 M 11 9.5 V 6.5 A 1.5 1.5 0 0 1 14 6.5 V 10 M 14 7.5 A 1.5 1.5 0 0 1 17 7.5 V 10",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    },
    Part {
        d: "M 17 9.5 A 1.5 1.5 0 0 1 20 9.5 V 14 A 6 6 0 0 1 14 20 H 12 H 12.21 A 6 6 0 0 1 7.2 17.3 L 7 17 C 6.69 16.52 5.59 14.61 3.71 11.27 A 1.5 1.5 0 0 1 4.25 9.25 A 1.87 1.87 0 0 1 6.53 9.53 L 8 11",
        fill: false,
        even: false,
        alpha: 1.0,
        w: 2.0,
        dx: 0.0,
        dy: 0.0,
    }
    ],
};

pub static MAP: &[(usize, &Glyph)] = &[
    (101, &G_folder_open),
    (102, &G_folder_search),
    (103, &G_refresh),
    (104, &G_logout),
    (105, &G_arrow_left),
    (106, &G_arrow_right),
    (107, &G_arrow_bar_up),
    (108, &G_refresh),
    (109, &G_search),
    (111, &G_select_all),
    (113, &G_eye),
    (116, &G_folder_share),
    (117, &G_copy_plus),
    (118, &G_trash),
    (119, &G_file_info),
    (120, &G_layout_grid),
    (121, &G_apps),
    (122, &G_list),
    (123, &G_list_details),
    (124, &G_file_shredder),
    (125, &G_palette),
    (126, &G_brush),
    (161, &G_info_circle),
    (220, &G_line_height),
    (230, &G_frame),
    (240, &G_photo_minus),
    (242, &G_photo_plus),
    (260, &G_sort_ascending_letters),
    (261, &G_alphabet_latin),
    (262, &G_sort_ascending_numbers),
    (263, &G_category),
    (264, &G_calendar),
    (265, &G_adjustments),
    (266, &G_notes),
    (267, &G_sort_ascending),
    (268, &G_sort_descending),
    (269, &G_folder_plus),
    (270, &G_clipboard),
    (271, &G_scissors),
    (272, &G_copy),
    (273, &G_pencil),
    (274, &G_photo),
    (275, &G_transform),
    (276, &G_clock_plus),
    (277, &G_help_circle),
    (278, &G_browser_plus),
    (279, &G_photo_edit),
    (280, &G_external_link),
    (282, &G_list_numbers),
    (284, &G_layout_sidebar_right),
    (285, &G_layout_sidebar_right_collapse),
    (286, &G_chevron_left),
    (287, &G_chevron_right),
    (288, &G_trash),
    (289, &G_copy),
    (290, &G_clipboard),
    (291, &G_pencil),
    (292, &G_tag_plus),
    (293, &G_zoom_in),
    (294, &G_zoom_out),
    (295, &G_zoom_reset),
    (296, &G_zoom_scan),
    (297, &G_lock),
    (300, &G_folder),
    (301, &G_eye),
    (303, &G_typography),
    (304, &G_apps),
    (305, &G_layout_list),
    (306, &G_layout_grid),
    (307, &G_layout_navbar_collapse),
    (308, &G_browser),
    (309, &G_layout_bottombar),
    (310, &G_database_export),
    (311, &G_database_import),
    (312, &G_database_cog),
    (313, &G_filter_off),
    (314, &G_folder_off),
    (315, &G_file_off),
    (316, &G_tag_off),
    (317, &G_photo_search),
    (318, &G_transform),
    (319, &G_layout_sidebar_right_collapse),
    (321, &G_database),
    (331, &G_layout_collage),
    (332, &G_file_symlink),
    (333, &G_link),
    (334, &G_calendar_plus),
    (335, &G_screenshot),
    // 壁纸三档（352 居中 / 353 平铺 / 354 还原）：跟着命令号搬家，347 让给参考图。
    (352, &G_aspect_ratio),
    (353, &G_layout_grid),
    (354, &G_restore),
    (441, &G_rotate_clockwise),
    (442, &G_rotate_2),
    // 图标互动后五档（M_IFX+1..+5）：此前空着，按动作各补一枚
    // （磁吸/按压/倾斜/弹跳/拖拽）；放大那枚（230）沿用上面的 frame，没动。
    (231, &G_magnet),
    (232, &G_press),
    (233, &G_tilt),
    (234, &G_bounce),
    (235, &G_rubber),
    (851, &G_search_off),
    (6999, &G_command),
];

/// 子菜单那几行没有命令号，按名字前缀认。第二列是具名槽：主题里写了这枚就换主题那枚。
pub static SUBS: &[(&str, &str, &Glyph)] = &[
    ("主工具栏", "menu-main", &G_layout_navbar),
    ("图标", "menu-icons", &G_apps),
    ("壁纸", "menu-wallpaper", &G_device_desktop),
    ("密度", "menu-density", &G_line_height),
    ("排列图标", "menu-arrange", &G_arrows_sort),
    ("查看", "menu-view", &G_eye),
    ("浏览器窗格", "menu-pane", &G_layout_sidebar),
    ("皮肤", "menu-skin", &G_brush),
    ("转到", "menu-goto", &G_arrow_forward_up),
    ("边框", "menu-frame", &G_frame),
    ("过滤", "menu-filter", &G_filter),
    ("图标互动", "menu-icons-fx", &G_icons_fx),
];

/// 固定表里按命令号取图（不查主题），回退链的最末一环才用它。
pub fn find_fixed(id: usize) -> Option<&'static Glyph> {
    MAP.iter().find(|(k, _)| *k == id).map(|(_, g)| *g)
}

/// 命令号对应的具名槽（`cmd-<id>`）。名字按 id 缓存成 &'static，各窗口共用同一串。
pub fn name_of(id: usize) -> &'static str {
    static CACHE: OnceLock<Mutex<HashMap<usize, &'static str>>> = OnceLock::new();
    let map = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(s) = map.lock().unwrap().get(&id) {
        return *s;
    }
    let s: &'static str = Box::leak(format!("cmd-{id}").into_boxed_str());
    map.lock().unwrap().insert(id, s);
    s
}

/// 按命令号取图标：先问当前图标库的 `cmd-<id>`，缺则退回固定表。
pub fn find(id: usize) -> Option<&'static Glyph> {
    crate::glyphs::icon_named(name_of(id)).or_else(|| find_fixed(id))
}

/// 带子菜单的那几行没有命令号，按名字前缀认。
pub fn find_label(label: &str) -> Option<&'static Glyph> {
    let head = label.split('(').next().unwrap_or(label);
    SUBS.iter()
        .find(|(k, _, _)| *k == head)
        .and_then(|(_, name, g)| crate::glyphs::icon_named(name).or(Some(*g)))
}

/// 按语义名取图形：底坞、左栏、☰ 那几枚不带命令号的按钮用这一张。
/// 这几个位置原来是手画的近似图形（截屏画成下载托盘、画布画成一只眼睛），
/// 换成和菜单同一族的上游图形。
pub static NAMED: &[(&str, &Glyph)] = &[
    ("menu", &G_menu_2),
    ("file", &G_file),
    ("tools", &G_tools),
    ("database", &G_database),
    ("screenshot", &G_screenshot),
    ("canvas", &G_layout_collage),
    ("convert", &G_transform),
    ("tree", &G_folder),
    ("tag", &G_tag_plus),
    ("skin", &G_palette),
    ("view-thumb", &G_layout_grid),
    ("view-small", &G_apps),
    ("view-list", &G_list),
    ("view-detail", &G_list_details),
    ("close", &G_x),
    ("min", &G_minus),
    ("plus", &G_plus),
    ("max", &G_square),
    ("edit", &G_pencil),
    ("view", &G_eye),
    ("help", &G_help_circle),
    ("copy", &G_copy),
    ("paste", &G_clipboard),
    ("trash", &G_trash),
];

/// 顶层菜单架那三条（工具/数据库/帮助）的图形。
pub static TOPS: &[(&str, &str, &Glyph)] = &[
    ("工具", "top-tools", &G_tools),
    ("数据库", "top-database", &G_database),
    ("帮助", "top-help", &G_help_circle),
];

/// 固定表里按语义名取图（不查主题），回退链的最末一环。
pub fn named_fixed(key: &str) -> Option<&'static Glyph> {
    NAMED.iter().find(|(k, _)| *k == key).map(|(_, g)| *g)
}

/// 按语义名取图：先问当前图标库，缺则退回固定 Tabler 表。
pub fn named(key: &str) -> Option<&'static Glyph> {
    crate::glyphs::icon_named(key)
}

pub fn top(name: &str) -> Option<&'static Glyph> {
    let head = name.split('(').next().unwrap_or(name);
    TOPS.iter()
        .find(|(k, _, _)| *k == head)
        .and_then(|(_, key, g)| crate::glyphs::icon_named(key).or(Some(*g)))
}
