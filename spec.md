# Spec：SRF（Sony DSC-F828 四色 RGBE）大图颜色与缩略图不一致

## 1. 现象与已取得的证据

样本：`C:\Users\lz\Desktop\raw\Sony\sony-srf-sample.SRF`（3264×2448，机内预览 640×480）。

- 缩略图/机内预览（`srf_prev.png`）：黄色板 = 黄，白墙 = 暖白，织物 = 深色 + 红橙点缀，右下红色日期戳清晰。用户判定这个颜色是对的。
- 显影大图（`srf_view.png`）：同一画面，但亮部整体发绿/发青——黄色板变霓虹绿、白墙变青绿；暗部红橙织物反而基本正常；红色日期戳被压掉。
- `verify raw`：rawler 框 3264×2448、方向 1、`wb R/G/B/G2` 全为 NaN、相机矩阵 2 条（A、D65 均 3×4）。
- `verify rawcolor`：整幅 1/50/99 分位显影 0/48/251 vs 机内 1/52/250（说明 `align_look` 已生效），但空间九点差最大 ±208（蓝）、-102（红），平均 -19.1/-3.4/+12.7 —— 影调能对上、色相/通道对不上。
- 代码路径：`vendor/rawler/src/imgop/develop.rs` 对四色走 `Bilinear4Channel` + `map_4ch_to_rgb`；WB 元数据为 NaN 时用 `neutral_wb(&xyz2cam, 4)`（F828 约 [2.28, 1, 1.33, 1.31]）；相机库 `vendor/rawler/data/cameras/sony/f828.toml` 声明 `color_pattern = "ERBG"`、`plane_color = "RGBE"`，矩阵 12 个系数与 libraw `adobe_coeff("Sony DSC-F828")` 一致。

## 2. 为什么现有手段修不好

- 绿偏是**亮度相关**的（亮部绿、暗部正常），单靠 `align_look` 的逐通道一维 LUT 只能拉直直方图，改不了"同一亮度下通道比例错"的结构性色偏。
- 所以必须先确定四色平面到底对应 R/G/B/E 的哪个顺序（`plane_color` / `color_pattern` 是否与档内实际排列一致），再决定是改映射还是改白平衡。

## 3. 方案（决策规则 + 具体改动）

### 步骤 1：临时诊断子命令 `verify four`

文件：`bin/verify.rs`

- 新增 `fn four(path: &str)`，在 `main` 的分发里注册 `"four" => four(&a[2])`，usage 加一行。
- 实现：
  - `rawler::decode_file(path)` 拿 `RawImage`；
  - `RawDevelop::new_with(&[Rescale, Demosaic, CropActiveArea])` → `develop_intermediate` → `Intermediate::FourColor`；
  - 把 4 个平面分别 Box 降采样到不超过 1200 宽，存 `%TEMP%\xsee-four-<n>.png`（灰度）；
  - 打印 CSR：每平面全局均值、两两皮尔逊相关系数、黄色板/白墙/红色日期戳三个采样区的平面均值。
- 目的：两个平面若高度相关（>0.98）且均值接近，就是 G 与 E；黄色板区 B 平面显著低；日期戳区 R 平面显著高。据此确定真实顺序。

### 步骤 2：按诊断结果修复

- **分支 A（顺序错位，最可能）**：把 `f828.toml` 的 `plane_color` 改成实测顺序（`color_pattern` 保持一致，因为 `plane_lookup_table` 按 `PlaneColor` 把 CFA 颜色映射到平面号），若矩阵行序跟随通道语义则同步调整 `color_matrix` 的 12 个系数行顺序。改动只落在 `sony/f828.toml`（必要时加一个新的 4 色机型条目），不动 `Bilinear4Channel`。
- **分支 B（顺序正确，亮部发绿由 E 通道白平衡引起）**：WB 元数据为 NaN 且 `cpp` 四色时，用档内预览估一组白平衡替换 `neutral_wb`：在 `rawdev` 侧新增 `preview_wb(path)`，取预览三个区块的均值与四个平面均值求每通道增益（对绿归一、限制 0.25~4），仅在四色机型启用。
- **分支 C（两轮内无法在 rawler 内安全修好）**：该机型走机内预览出图。`job::preview_view` 已有此能力，把四色机型的阈值从"预览 ≥ 画布"放宽到"预览 ≥ 600px"，并在报告里明确说明放大会发虚。

### 步骤 3：验证

1. `verify rawcolor "C:\Users\lz\Desktop\raw\Sony\sony-srf-sample.SRF"`：九点差降到 40 以内。
2. `XSEE_DUMP_VIEW=%TEMP%\srf_fix.png verify view <SRF> 1333 1000`：黄色板仍是黄、白墙仍是暖白、日期戳红色可见。
3. 回归（大图必须与缩略图一致）：5D3 CR2、ILCE-6400 ARW、NX300 SRW、GXR DNG、M240 DNG 各跑一次 `verify view`，尺寸/耗时/像素校验和与本次改动前一致（四色分支之外的代码不动）。
4. 交用户在真机上双击 SRF 确认；不自行宣称"已修好"。

### 步骤 4：清理

- 验证通过后删除 `verify four` 子命令及其 usage 行（`XSEE_DUMP_FOUR` 一并删），保持 `bin/verify.rs` 只剩长期有用的诊断项。

## 4. 明确不做

- 不改 `Bilinear4Channel` 去马赛克算法本身。
- 不改其他机型的解码/显影路径。
- 不为单个机型引入"隐藏开关"或配置项；若走分支 C，判断条件写死在四色机型判定里并附注释说明原因。

## 5. 风险

- 分支 A 若把顺序改错，会从"绿偏"变成另一种偏色；以 `verify rawcolor` + 目视为准，一次只改一处。
- 分支 B 的预览估白平衡依赖预览与原始图内容一致（`same_scene` 已有同类判定可复用）；预览缺失时退回 `neutral_wb`。
- 分支 C 是画质妥协（640×480 放大），需在交付说明里如实写清。

## 6. 需要用户确认

- 是否接受"先诊断再按结果修"的执行方式；
- 若最终只能走分支 C（预览放大），是否接受大图发虚换取颜色正确。
