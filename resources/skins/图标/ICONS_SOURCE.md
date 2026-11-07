# 图标档来源与版本

本目录 47 套 `.icons` 由各上游图标库的 **Iconify 整包数据**（`@iconify-json/<集合>` 的 `icons.json`）一次性取回后，按本目录既有的 `name=` / `key=` / `[0]..[9]` / `[n=名字]` 格式整份重建。每套的十槽和已有功能图标保留原有路径；缺的功能图标（含 `min` / `plus`）从同一包里按名字取，因此同档内网格、笔宽、端点风格一致，不同档之间保持各自上游的风格差异。

数据集用 CDN：`https://cdn.jsdelivr.net/npm/@iconify-json/<集合>/icons.json`；“版本”列是 npm 包版本，“数据快照”列是 `icons.json` 里的 `lastModified`。许可与完整版权行见仓库根目录 `THIRD-PARTY.md`。

## 逐档来源

| 档位文件 | key | 上游 Iconify 集合 | npm 版本 | 数据快照 | 许可 | 本次新增的格子（上游图标名） |
| --- | --- | --- | --- | --- | --- | --- |
| `00-tabler_line` | `tabler_line` | Tabler Icons（`tabler`） | 1.2.43 | 2026-10-28 | MIT | +2 格：min=minus、plus=plus |
| `01-tabler_filled` | `tabler_filled` | Tabler Icons（`tabler`） | 1.2.43 | 2026-10-28 | MIT | +4 格：min=minus、plus=plus、drive=server、window-min=minus |
| `02-lucide` | `lucide` | Lucide（`lucide`） | 1.2.152 | 2026-11-07 | ISC + MIT（复合） | +2 格：min=minus、plus=plus |
| `03-bi` | `bi` | Bootstrap Icons（`bi`） | 1.2.7 | 2025-12-04 | MIT | +2 格：min=dash、plus=plus |
| `04-ph_regular` | `ph_regular` | Phosphor Icons（`ph`） | 1.2.2 | 2024-05-06 | MIT | +2 格：min=minus、plus=plus |
| `05-ph_bold` | `ph_bold` | Phosphor Icons（`ph`） | 1.2.2 | 2024-05-06 | MIT | +2 格：min=minus-bold、plus=plus-bold |
| `06-ph_fill` | `ph_fill` | Phosphor Icons（`ph`） | 1.2.2 | 2024-05-06 | MIT | +2 格：min=minus、plus=plus |
| `07-ph_duotone` | `ph_duotone` | Phosphor Icons（`ph`） | 1.2.2 | 2024-05-06 | MIT | +2 格：min=minus、plus=plus |
| `08-ph_light` | `ph_light` | Phosphor Icons（`ph`） | 1.2.2 | 2024-05-06 | MIT | +2 格：min=minus-light、plus=plus-light |
| `09-iconoir` | `iconoir` | Iconoir（`iconoir`） | 1.2.12 | 2026-10-07 | MIT | +3 格：min=minus、plus=plus、pic=media-image |
| `10-hero_outline` | `hero_outline` | Heroicons（`heroicons-outline`） | 1.2.1 | 2024-08-04 | MIT | +3 格：min=minus、plus=plus、canvas=pencil |
| `11-hero_solid` | `hero_solid` | Heroicons（`heroicons-solid`） | 1.2.1 | 2024-08-04 | MIT | +3 格：min=minus、plus=plus、canvas=pencil |
| `12-fluent_regular` | `fluent_regular` | Fluent UI System Icons（`fluent`） | 1.2.61 | 2026-10-31 | MIT | +2 格：min=subtract-12-regular、plus=add-12-regular |
| `13-fluent_filled` | `fluent_filled` | Fluent UI System Icons（`fluent`） | 1.2.61 | 2026-10-31 | MIT | +2 格：min=subtract-12-filled、plus=add-12-filled |
| `14-mingcute_line` | `mingcute_line` | MingCute Icons（`mingcute`） | 1.2.10 | 2026-11-07 | Apache-2.0 | +2 格：min=minimize-line、plus=add-line |
| `15-mingcute_fill` | `mingcute_fill` | MingCute Icons（`mingcute`） | 1.2.10 | 2026-11-07 | Apache-2.0 | +2 格：min=minimize-fill、plus=add-fill |
| `16-ms_rounded` | `ms_rounded` | Material Symbols（Google）（`material-symbols`） | 1.2.98 | 2026-10-28 | Apache-2.0 | +2 格：min=minimize、plus=add |
| `17-mdi` | `mdi` | Material Design Icons（Pictogrammers）（`mdi`） | 1.2.3 | 2025-01-20 | 图标 Apache-2.0，代码 MIT | +2 格：min=minus、plus=plus |
| `18-carbon` | `carbon` | Carbon Icons（IBM）（`carbon`） | 1.2.30 | 2026-10-23 | Apache-2.0 | +2 格：min=subtract、plus=add |
| `19-iconpark_line` | `iconpark_line` | IconPark（字节跳动）（`icon-park-outline`） | 1.2.4 | 2025-08-11 | Apache-2.0 | +2 格：min=minus、plus=plus |
| `20-antd_outline` | `antd_outline` | Ant Design Icons（`ant-design`） | 1.2.9 | 2026-08-31 | MIT | +3 格：min=minus-outlined、plus=plus-outlined、canvas=layout-outlined |
| `21-radix` | `radix` | Radix Icons（`radix-icons`） | 1.2.6 | 2025-12-20 | MIT | +3 格：min=minus、plus=plus、tag=bookmark |
| `22-majesticons_line` | `majesticons_line` | Majesticons（免费档）（`majesticons`） | 1.2.5 | 2026-07-13 | MIT | +3 格：min=minus-line、plus=plus-line、convert=refresh-line |
| `23-majesticons_solid` | `majesticons_solid` | Majesticons（免费档）（`majesticons`） | 1.2.5 | 2026-07-13 | MIT | +20 格：min=minus、plus=plus、screenshot=camera、canvas=pencil、convert=refresh、menu=menu、view-thumb=view-grid、view-small=view-rows、view-list=view-list、view-detail=view-columns、drive=hard-drive、pc=monitor、star=star、tag=tag、pic=image、file=file、clock=clock、window-min=minus、window-max=maximize、window-close=close |
| `24-pixelarticons` | `pixelarticons` | Pixelarticons（`pixelarticons`） | 1.2.10 | 2026-08-18 | MIT | +3 格：min=minus、plus=plus、convert=switch |
| `25-octicon` | `octicon` | Primer Octicons（`octicon`） | 1.2.40 | 2026-10-23 | MIT | +4 格：min=dash-24、plus=plus-24、canvas=pencil-24、convert=arrow-switch-24 |
| `26-mynaui_outline` | `mynaui_outline` | Myna UI Icons（`mynaui`） | 1.2.19 | 2026-07-18 | MIT | +2 格：min=minus、plus=plus |
| `27-mynaui_solid` | `mynaui_solid` | Myna UI Icons（`mynaui`） | 1.2.19 | 2026-07-18 | MIT | +2 格：min=minus-solid、plus=plus-solid |
| `28-hugeicons` | `hugeicons` | Hugeicons（免费档）（`hugeicons`） | 1.2.35 | 2026-09-16 | MIT | +2 格：min=minus、plus=plus |
| `29-feather` | `feather` | Feather Icons（`feather`） | 1.2.1 | 2024-08-04 | MIT | +4 格：min=minus、plus=plus、convert=repeat、view-small=menu |
| `30-system_uicons` | `system_uicons` | System UIcons（`system-uicons`） | 1.2.4 | 2025-08-11 | Unlicense | +2 格：min=minus、plus=plus |
| `31-akar` | `akar` | Akar Icons（`akar-icons`） | 1.2.7 | 2025-08-11 | MIT | +3 格：min=minus、plus=plus、convert=arrow-cycle |
| `32-tdesign_outline` | `tdesign_outline` | TDesign Icons（腾讯）（`tdesign`） | 1.2.20 | 2026-10-31 | MIT | +20 格：min=minus、plus=plus、screenshot=screenshot、canvas=artboard、convert=swap、menu=menu、view-thumb=dashboard、view-small=menu、view-list=view-list、view-detail=article、drive=hard-drive、pc=desktop、star=star、tag=bookmark、pic=image、file=file、clock=time、window-min=minus、window-max=fullscreen、window-close=close |
| `33-grommet` | `grommet` | Grommet Icons（`grommet-icons`） | 1.2.4 | 2025-10-27 | Apache-2.0 | +2 格：min=subtract、plus=add |
| `34-gravity` | `gravity` | Gravity UI Icons（`gravity-ui`） | 1.2.15 | 2026-10-16 | MIT | +6 格：min=minus、plus=plus、view-thumb=layout-cells、view-small=layout-rows、pc=tv、window-close=xmark |
| `35-qlementine` | `qlementine` | Qlementine Icons（`qlementine-icons`） | 1.2.16 | 2026-08-24 | MIT | +2 格：min=minus-12、plus=plus-12 |
| `36-teenyicons` | `teenyicons` | Teenyicons（`teenyicons`） | 1.2.2 | 2024-08-04 | MIT | +4 格：min=minus-solid、plus=add-solid、convert=refresh-solid、drive=database-solid |
| `37-proicons` | `proicons` | ProIcons（`proicons`） | 1.2.20 | 2026-07-24 | MIT | +2 格：min=subtract、plus=add |
| `38-famicons` | `famicons` | Famicons（`famicons`） | 1.2.2 | 2025-08-11 | MIT | +4 格：min=remove、plus=add、view-small=menu、tag=bookmark |
| `39-ix` | `ix` | Siemens IX Icons（`ix`） | 1.2.14 | 2026-10-16 | MIT | +2 格：min=minus、plus=plus |
| `40-lsicon` | `lsicon` | LSIcon（Wis Design）（`lsicon`） | 1.2.5 | 2025-08-11 | MIT | +6 格：min=minus-filled、plus=circle-add-filled、canvas=edit-filled、convert=switch-filled、drive=database-filled、window-max=shell-window-maximize-filled |
| `41-meteor` | `meteor` | Meteor Icons（`meteor-icons`） | 1.2.10 | 2026-10-01 | MIT | +4 格：min=minus、plus=plus、convert=refresh、drive=google-drive |
| `42-charm` | `charm` | Charm Icons（`charm`） | 1.2.3 | 2025-07-14 | MIT | +6 格：min=minus、plus=plus、canvas=layout-dashboard、view-small=layout-rows、view-list=layout-list、view-detail=layout-list |
| `43-mono` | `mono` | Mono Icons（`mono-icons`） | 1.2.0 | 2024-08-04 | MIT | +4 格：min=remove、plus=add、convert=switch、drive=database |
| `44-iconamoon` | `iconamoon` | IconaMoon（`iconamoon`） | 1.2.2 | 2024-08-04 | CC BY 4.0（Iconify 标注；上游仓库无 LICENSE） | +9 格：min=sign-minus、plus=sign-plus、view-small=menu-burger-horizontal、view-list=playlist、view-detail=file-document、pc=screen-full、tag=bookmark、pic=file-image、window-min=sign-minus |
| `45-solar_bold` | `solar_bold` | Solar（480 Design）（`solar`） | 1.2.14 | 2026-11-07 | CC BY 4.0 | +2 格：min=minus-bold、plus=add-bold |
| `46-solar_linear` | `solar_linear` | Solar（480 Design）（`solar`） | 1.2.14 | 2026-11-07 | CC BY 4.0 | +3 格：min=minus-linear、plus=add-linear、pic=gallery-linear |

## 取法说明

- 整套下载一次，没有按单枚去取；47 套共用 37 个上游合集（`ph` 5 档、`tabler` / `majesticons` / `mynaui` / `solar` 各 2 档共用同一份）。当次还多取了一份 `heroicons` 全量包，没有任何档使用，可忽略。
- `min` / `plus` 成对从同一后缀族里取（如 `-line` / `-fill` / `-solid` / `-bold`），避免一档里一个细线、一个实心圆；网格优先沿用该档 `window-min` 的网格，保证与窗钮同视觉尺寸。
- 上游链路：`.icons` 里的路径是上游 SVG 摊平后的结果（圆弧保留，Q/T 换成三次贝塞尔，按该档网格换算笔宽），属于对上游文件的修改；Apache-2.0 那几家按该许可要求在 `THIRD-PARTY.md` 里注明。
- 上游确实没有对应图形的名字留空（运行期回退到内置 Tabler 字形），见下表。

## 仍未覆盖的格子（上游无此图形）

| 档位文件 | 缺的格子 | 原因 |
| --- | --- | --- |
| `21-radix` | folder | radix-icons 集合没有 folder 系列 |
| `31-akar` | view-small / view-list / drive | akar-icons 集合没有列表视图与磁盘类图形 |
| `44-iconamoon` | drive | iconamoon 集合没有磁盘 / 服务器类图形 |

