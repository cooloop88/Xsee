# 第三方图标许可清单

界面当前内置 15 套版式图标，存放在 `resources/skins/图标/*.icons`（一套一个文本文件，编译时由 `build.rs` 编进 exe）。每套取十枚固定功能图形：上一 / 下一 / 上一级 / 搜索 / 编辑 / 移动 / 复制 / 删除 / 信息 / 外观。顶部菜单、右键菜单和子菜单左边那一列固定用 Tabler·线，不随版式切换，出处见下表第一条。

取图统一走 Iconify 的 `@iconify-json/<集合>` 数据包，许可证按上游项目算。每套用的是上游哪个图标名，记在 `LICENSES/glyph-names.json`。

**“要求”口径**：MIT / ISC = 随副本附版权行和许可声明（本文件 + `LICENSES/` 即满足），不要求界面署名，不传染；Apache-2.0 = 除随附许可全文外，保留源文件声明并注明文件被改过（把 SVG 路径摊平就是改动）。

## 逐套清单

| 界面档位（key） | 上游项目 | 仓库 | 许可证 | 版权行（照抄上游 LICENSE） |
| --- | --- | --- | --- | --- |
| `tabler_line`（菜单列） | Tabler Icons | github.com/tabler/tabler-icons | MIT | Copyright (c) 2020-2026 Paweł Kuna |
| `ph_bold` | Phosphor Icons | github.com/phosphor-icons/core | MIT | Copyright (c) 2023 Phosphor Icons |
| `iconoir` | Iconoir | github.com/iconoir-icons/iconoir | MIT | Copyright (c) 2021 Luca Burgio |
| `mdi` | Material Design Icons（Pictogrammers） | github.com/Templarian/MaterialDesign | 图标 Apache-2.0，代码 MIT | 上游许可文本没有版权行，署名 Pictogrammers |
| `carbon` | Carbon Icons（IBM） | github.com/carbon-design-system/carbon（`packages/icons`） | Apache-2.0 | Copyright 2015 IBM Corp. |
| `radix` | Radix Icons | github.com/radix-ui/icons | MIT | Copyright (c) 2022 WorkOS |
| `majesticons_solid` | Majesticons（免费档） | github.com/halfmage/majesticons | MIT | Copyright (c) 2021 Gerrit Halfmann |
| `pixelarticons` | Pixelarticons | github.com/halfmage/pixelarticons | MIT | Copyright (c) 2019 Gerrit Halfmann |
| `akar` | Akar Icons | github.com/artcoholic/akar-icons | MIT | Copyright (c) 2020 Arturo Wibawa |
| `tdesign_outline` | TDesign Icons（腾讯） | github.com/Tencent/tdesign-icons | MIT | Copyright (c) 2021-present TDesign |
| `grommet` | Grommet Icons | github.com/grommet/grommet-icons | Apache-2.0 | SPDX-FileCopyrightText: © Hewlett Packard Enterprise Development LP（无年份） |
| `teenyicons` | Teenyicons | github.com/teenyicons/teenyicons.com | MIT | Copyright (c) 2020, Anja van Staden |
| `proicons` | ProIcons | github.com/ProCode-Software/proicons | MIT | Copyright (c) 2025 ProCode |
| `famicons` | Famicons | github.com/familyjs/famicons | MIT | Copyright (c) 2022-present Family |
| `meteor` | Meteor Icons | github.com/zkreations/meteor | MIT | Copyright (c) 2022 zkreations |
| `mono` | Mono Icons | github.com/mono-company/mono-icons | MIT | Copyright 2020 Mono Company BV |

## 随附文件

`LICENSES/` 目录放许可全文：`MIT.txt`、`ISC.txt`、`Apache-2.0.txt`、`Unlicense.txt`、`CC-BY-4.0.txt`，外加 `glyph-names.json`（每套版式对应的上游图标名）。当前内置的 15 套只用到 MIT 和 Apache-2.0；其余几份是早先核对其他图标库时留下的，随副本一并保留，不影响使用。

Apache-2.0 那几家（MDI 图标、Carbon、Grommet）要求“注明这些文件被改过”：`resources/skins/图标/*.icons` 里的路径是从上游 SVG 摊平、并把 Q/T 二次曲线换成三次贝塞尔之后的结果，属于已修改；这层说明写在每个 `.icons` 的头部注释里，也写在 `glyphs.rs` 的头部注释里。

## 品牌图标说明

`mdi` 那十枚是 chevron-double-left / chevron-double-right、arrow-up、search、pencil、folder-move、clipboard、trash、info-circle、palette，全是功能图形，没有品牌 logo。Material Design Icons 的许可表脚注写明 Brand / Logos 那一类不在此许可覆盖内，新增图标时仍按这条口径复查。
