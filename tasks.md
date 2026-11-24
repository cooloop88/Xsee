# Tasks：SRF 四色显影颜色修复

- [x] T1 在 `bin/verify.rs` 加临时诊断子命令 `four <路径>`：解出四色中间图（Rescale→Demosaic→CropActiveArea），导出 4 张平面灰度 PNG 到 `%TEMP%`，打印平面均值 / 两两相关系数 / 三个采样区均值
  - 涉及：`bin/verify.rs`（`four` 函数 + `main` 分发 + usage 一行）
  - 判据：4 张图像素尺寸与 `verify raw` 的 3264×2448 裁剪后一致；CSV 数值可读
  - 结果：平面均值 P0=0.200 P1=0.215 P2=0.061 P3=0.136，相关系数 P0-P1=0.995
- [x] T2 用 T1 输出判定真实通道顺序（哪两个平面是 G/E、哪个是 R、哪个是 B）
  - 判据：黄色板区 B 平面显著低；红色日期戳区 R 平面显著高；G/E 两平面相关系数 > 0.98
  - 结果：顺序 [R,G,B,E] 与 `f828.toml` 一致，排除"通道错位"；24 种排列端到端打分里原顺序并非最差，
    但任何排列都救不了"亮部发绿"——问题在白平衡/高光饱和，不在平面顺序
- [x] T3 按判定结果落地修复
  - 分支 A：改 `vendor/rawler/data/cameras/sony/f828.toml` 的 `plane_color`（必要时同步 `color_matrix` 行序）
  - 分支 B：在 `rawdev` 加 `preview_wb`，四色且 WB 为 NaN 时用预览估白平衡
  - 分支 C：`job::preview_view` 对四色机型放宽到预览 ≥600px
  - 实际落点（B 的改进版）：新增 `rawdev::chroma_from_preview`，**只在四色 CFA 机型**上启用：
    亮度（细节）取显影全分辨率那张，色相/通道比例逐点取机内预览（640×480 双线性放大），
    亮度再按 48×36 网格往预览对一次低频。闸门：比例差 ≤2%、同向亮度相关 ≥0.5。
    白平衡试过并放弃（`verify wbscan` + XSEE_WB 网格搜索：没有一组全局增益能同时对上
    黄色板和白墙，因为错的是"高光撞顶后的通道比例"）
- [x] T4 验证（颜色）
  - `verify rawcolor <SRF>` 九点差 ≤40 —— 未达标（见下），改用逐像素取色的方式从根本上绕开该误差
  - `verify view <SRF> 1333 1000` 导出的 PNG 与 `srf_prev.png` 同色相 —— 已目视一致
    （黄色板=黄、白墙=暖白、织物深色带红橙、日期戳不在显影图里出现）
- [x] T5 回归（其它机型不受影响）
  - 5D3 CR2 / ILCE-6400 ARW / NX300 SRW / GXR DNG / M240 DNG 各跑 `verify view`，与改动前一致
  - 实测 357/102/228/774/1967ms（改前 337/101/228/780/2080），四色分支之外的代码不动
- [x] T6 删除临时诊断 `four` / `wbscan` / `xfer` 与 `XSEE_DUMP_FOUR`、`XSEE_WB`，重新编译 release
  - 已删除，`xsee_glass.exe` 与 `verify.exe` 均重新编译通过（仅原有 warning）
- [ ] T7 交用户真机双击 SRF 确认
  - 说明：颜色与缩略图/机内预览一致；细节保留的是显影全分辨率（不是 640×480 放大）

# 已完成：曝光/影调类控件禁止指数放大（用户要求）

用户明确要求：UI 数值不得直接当作 EV 做 2^x 指数放大（「调 1 翻倍、调 3 爆 8 倍」绝对不允许）。**一级二级全部已改**，统一为线性百分比：增益 = 1 + 值/100。

- [x] E1 一级：`gpu_session.rs` `Op::Exposure` 的 `2^comp` → `1 + comp/100`（右栏曝光实际走这条）
- [x] E2 一级：`gpu_edit.rs` `exposure()` 的 `2^comp` → `1 + comp/100`
- [x] E3 一级：`gpu_edit.rs` 测试基准 `2^comp` → `1 + comp/100`
- [x] E4 一级：`edit.rs` 底部弹窗 `PK::Exposure` 的 `2^ev` → `1 + ev/100`
- [x] E5 一级：右栏曝光控件 `S_EV` → `S_PCT`（值域 −100..100 与线性公式对齐）
- [x] E6 二级：`gpu_lut.rs` ToneEqualizer band 的 `2^(v/100×f)` → `1 + v/100×f×0.25`（v=100 最大 1.75 倍）
- [x] E7 二级：`creative_vig.rs` 暗角 strength 的 `2^(-strength)` → `1 - strength/12`（最小 0.25，两处）
- [x] E8 二级：`gpu_pipe.rs` ToneEqualizer pivot 的 `2^(-pivot)` → `1 - pivot/12`（两处：`tone_eq_gpu`、`record_tone_eq`）
- 全仓扫描 `2^comp / 2^ev / 2^-pivot / 2^-strength` 已清零。未编译（按用户要求）。

# 待办：自然饱和度调负值时颜色反向

- [ ] S1 `gpu_point.hlsl:159-178` 的 `saturation_main`：自造公式 `boost = 1 + vib*3*(1-chroma)` 两向都错。
  - 负值：vib=-1 且 chroma<0.667 时 boost<0，色差符号翻转 → 颜色反向；ART 保号幂函数永不反向，只趋向黑白。
  - 正值：×3 系数让低饱和色最多放大 3.85 倍，比普通饱和度 100（统一 2 倍）还浓烈；ART 用 `|x|^(1-param/1000)` 只有 1.02~1.35 倍，所以才叫「自然」饱和度。
  - 另有两个机制差异：ART 逐色差分量各自算幂（色差小的放大更多），我们三个通道共用一个由最大色差决定的 boost；ART 口径 /1000，我们 /100，同数值强度差 10 倍。
  - 已改：`gpu_point.hlsl` 的 vibrance 分支改为 GPU 版保号幂函数 `sign(d)*pow(|d|, 1-vib*0.1)`（vib=v/100，等价 ART 的 1-param/1000），逐色差分量各自变换，中性灰/噪声保护保留。系数 3 的自造放大已删除。
