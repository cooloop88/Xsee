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
