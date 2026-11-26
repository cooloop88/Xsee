# LibRaw 接手 rawler 三件活的实测验证

> 状态：**纯验证，产品代码零改动**（2026-11-26）。
> 方法：源码拷到 `C:\Users\lz\AppData\Local\Temp\xsee_lrverify` 独立副本，在副本的 bridge 加一个 `lr_probe()` 探针，编译后跑桌面 raw/ 全部 62 档。主项目、另一个对话、正式 exe 均未触碰。
> 对照基线：主项目现成 `verify prev <档>`（rawler 预览 / 扫字节预览 / 方向 / 缩略图来源）。

## 结论：能接手。活 1、活 2 实测通过；活 3 尺寸通过、方向需额外处理。

| 活 | 实测结果 | 判定 |
|---|---|---|
| 1. 档内预览图 | LibRaw thumb **59/62 档有**；缺的 3 档 = CRW/GPR（rawler 也没有，占位灰块）+ X3F（open 失败，由自写模块接管） | ✅ 覆盖不输 rawler |
| 2. 参照图缩略图 | rayler 基线中"靠整幅解码"的 8 档（Leica M8 / ERF / 3FR / IIQ×2 / MRW×2 / DCR）LibRaw **全有 thumb** | ✅ 可砍 rawler 兜底 |
| 3. 尺寸 | crop 尺寸（如 5800×3870）与 raw 尺寸都能取到 | ✅ 通过 |
| 3. 方向 | `sizes.flip` 与项目 EXIF 方向口径**不一致**（flip=5↔EXIF 8、flip=6↔EXIF 6），需映射表或直接读 EXIF | ⚠ 需额外实现 |

## 关键证据

### MI 8 那张档（之前最担心的小缩略图）
`MI 8/IMG_20200101_174326.dng`：LibRaw `unpack_thumb` **成功**（JPG，55000 字节）。
基线里这档扫字节/rawler 预览都是 672×378，缩略图"来源=档内预览"——LibRaw 能取到同一张。

### rayler 靠整幅解码的档，LibRaw 全有 thumb
| 档 | LibRaw thumb |
|---|---|
| Leica M8.DNG | BMP 320×240 |
| Hasselblad 3FR | BMP 218×290 |
| Kodak DCR | BMP 750×1126 |
| Phase One IIQ ×2 | BMP 340×255 / 304×220 |
| Epson ERF / Minolta MRW ×2 | JPG |

### 方向字段对照（唯一需要动脑的地方）
| 档 | LibRaw flip | 项目方向 |
|---|---|---|
| Nikon D700.NEF | 5 | 8 |
| Kodak DCR | 5 | 8 |
| Pentax K5IIS.PEF | 6 | 6 |
| Samsung NX300.SRW | 6 | 6 |
| Hasselblad 3FR | 6 | 6 |
| GPR | 1 | 2（由自写模块接管，不算） |

dcraw 的 `flip` 与 EXIF orientation 不是同一套编码，**不可直接赋值**。两条路：
1. 建 flip→EXIF 映射表（5→8、6→6 已实测，但需更多样本钉死）；
2. 更稳妥：bridge 里直接读 IFD0 的 0x0112（EXIF orientation），与项目现有口径完全一致。推荐这条。

## 实现提示（供后续动手参考）

- bridge 加 `extern "C"` 函数：`open_file` → 读 `imgdata.sizes.width/height/flip` → `unpack_thumb` → `dcraw_make_mem_thumb`。
- JPEG 类型的 thumb：`processed_image.width/height` 返回 0（尺寸在 JPEG 数据内），**必须解码后才有尺寸**。BMP 类型才直接带 width/height。上游 `jpeg_bgra()` 已有解码路径。
- 活 2 可直接砍掉 rawler 兜底：既然活 1 的 LibRaw thumb + 扫字节已覆盖，`reference_uncached` 的 `rawler::thumbnail_image` 分支不再需要。
- 每步仍建议跑 `verify raw` 62 档（当前基线 62 成功 / 0 失败）确认无回归。

## 副本与清理

验证副本在 `C:\Users\lz\AppData\Local\Temp\xsee_lrverify`（含编译好的 `lrprobe.exe`），与主项目完全隔离，可随时删除或复现。主项目工作区未因本次验证产生任何改动。
