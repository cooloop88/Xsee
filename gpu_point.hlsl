// gpu_point.hlsl —— 编辑链路逐元素(point-wise)算子的 GPU kernel。
// 工作缓冲是交错 f32 RGB（0..1），w*h*3 个元素；每个 kernel 对每个元素独立运算。
// 编译目标 cs_5_1，FXC(d3dcompiler_47.dll)。root signature 与 dx12::build_root_sig 一致：
//   b0 = 36 个 32-bit root constants
//   u0 = RWStructuredBuffer<float>（工作缓冲，就地修改）
//
// 每个新算子在这里加一个 entry，Rust 侧在 gpu_edit.rs 里加对应调用即可。

// 逐像素 kernel 的线性下标。`Dispatch` 每个维度的线程组上限是 65535：
// 大图（> 65535*256 = 1677 万像素）groups.x 会溢出（22MP 算出 87310），
// D3D12 直接判非法参数、整条 GPU 链静默失败。CPU 侧因此把 (g,1,1) 折成
// (65535, ceil(g/65535), 1) 两维发（见 dx12::Cmd::dispatch），这里把 y 折回线性。
// **只用于 256 线程的逐像素 kernel**；按行处理（64 线程）的不要用这个宏。
#define PX_ID(tid) ((tid).x + (tid).y * (65535u * 256u))

cbuffer Uni : register(b0)
{
    uint  n          : packoffset(c0.x);  // 元素总数（w*h*3）
    float exp_scale  : packoffset(c0.y);  // 曝光：2^comp
    float blackv     : packoffset(c0.z);  // 曝光：已折算到 0..1 的 black*2000/65535
    float _pad0      : packoffset(c0.w);
    float gr         : packoffset(c1.x);  // 通道增益
    float gg         : packoffset(c1.y);
    float gb         : packoffset(c1.z);
    uint  lut_n      : packoffset(c1.w);  // LUT 项数
    // saturation/vibrance
    float lum_r      : packoffset(c2.x);
    float lum_g      : packoffset(c2.y);
    float lum_b      : packoffset(c2.z);
    float saturation : packoffset(c2.w);
    float vibrance   : packoffset(c3.x);
    float vib_on     : packoffset(c3.y);
    // channel mixer 3x3（行主序）
    float m00        : packoffset(c3.z);
    float m01        : packoffset(c3.w);
    float m02        : packoffset(c4.x);
    float m10        : packoffset(c4.y);
    float m11        : packoffset(c4.z);
    float m12        : packoffset(c4.w);
    float m20        : packoffset(c5.x);
    float m21        : packoffset(c5.y);
    float m22        : packoffset(c5.z);
}

RWStructuredBuffer<float> lutbuf : register(u1);
RWStructuredBuffer<float> lutg   : register(u2);
RWStructuredBuffer<float> lutb   : register(u3);

RWStructuredBuffer<float> buf : register(u0);

// [Exposure] 与 ART exposure_core 逐位对应：
//   v = max(v * 2^comp - black*2000, 0)
// 通道无关，故在交错缓冲上逐元素做即可（与 CPU 平面版结果一致）。
[numthreads(256, 1, 1)]
void exposure_main(uint3 tid : SV_DispatchThreadID)
{
    uint i = PX_ID(tid);
    if (i >= n) { return; }
    float v = buf[i];
    buf[i] = max(v * exp_scale - blackv, 0.0);
}

// [WhiteBalance]：每个像素 RGB 各乘一个增益（0..1 交错缓冲，max(...,0)）。
// 与 CPU rayon 版逐位一致。
[numthreads(256, 1, 1)]
void white_balance_main(uint3 tid : SV_DispatchThreadID)
{
    uint i = PX_ID(tid);
    if (i >= n) { return; }
    uint c = i % 3u;
    float gain = (c == 0u) ? gr : ((c == 1u) ? gg : gb);
    buf[i] = max(buf[i] * gain, 0.0);
}

// 通用 LUT 应用：lutbuf[k] 是 0..65535 域的输出，工作缓冲是 0..1。
// 索引 k = round(v*65535)，结果 /65535 回 0..1。linear 采样外的算子（SoftLight 等）走这里。
[numthreads(256, 1, 1)]
void lut_apply_main(uint3 tid : SV_DispatchThreadID)
{
    uint i = PX_ID(tid);
    if (i >= n) { return; }
    uint k = (uint)(buf[i] * 65535.0); // C++ f[(int)x] 是截断
    k = min(k, lut_n - 1u);
    buf[i] = lutbuf[k] / 65535.0;
}

// 三通道各自 LUT（RGB Curves）：u1/u2/u3 = R/G/B 的 65536 项表。
[numthreads(256, 1, 1)]
void rgb_lut_main(uint3 tid : SV_DispatchThreadID)
{
    uint i = PX_ID(tid);
    if (i >= n) { return; }
    uint k = (uint)(buf[i] * 65535.0);
    k = min(k, lut_n - 1u);
    uint c = i % 3u;
    float v = (c == 0u) ? lutbuf[k] : ((c == 1u) ? lutg[k] : lutb[k]);
    buf[i] = v / 65535.0;
}

// 通道混合：r'=max(r*m00+g*m01+b*m02,0) 等（channel_mixer_core 逐位对应）。
[numthreads(256, 1, 1)]
void channel_mixer_main(uint3 tid : SV_DispatchThreadID)
{
    uint i = PX_ID(tid);
    if (i >= n || i % 3u != 0u) { return; }
    float r = buf[i], g = buf[i + 1], b = buf[i + 2];
    buf[i]     = max(r * m00 + g * m01 + b * m02, 0.0);
    buf[i + 1] = max(r * m10 + g * m11 + b * m12, 0.0);
    buf[i + 2] = max(r * m20 + g * m21 + b * m22, 0.0);
}

// ---- 色域转换（与 art_stages::srgb_to_linear/linear_to_srgb 逐条对应）----
[numthreads(256, 1, 1)]
void to_linear_main(uint3 tid : SV_DispatchThreadID)
{
    uint i = PX_ID(tid);
    if (i >= n) { return; }
    float v = buf[i];
    buf[i] = v <= 0.04045 ? v / 12.92 : pow((v + 0.055) / 1.055, 2.4);
}

[numthreads(256, 1, 1)]
void to_display_main(uint3 tid : SV_DispatchThreadID)
{
    uint i = PX_ID(tid);
    if (i >= n) { return; }
    float v = saturate(buf[i]);
    buf[i] = v <= 0.0031308 ? v * 12.92 : 1.055 * pow(v, 1.0 / 2.4) - 0.055;
}

// ---- 常驻显存会话用的格式转换 ----
// u0 = 工作缓冲(float, w*h*3), u1 = BGRA 输入(uint, w*h), u2 = BGRA 输出(uint, w*h)
// 一个 uint 打包一个像素的 BGRA：bits0-7=B, 8-15=G, 16-23=R, 24-31=A。
[numthreads(256, 1, 1)]
void bgra_to_ws_main(uint3 tid : SV_DispatchThreadID)
{
    uint p = PX_ID(tid);
    if (p >= n) { return; }
    uint c = asuint(lutbuf[p]);                 // u1: 打包 BGRA（按位重解释 float→uint）
    float b = float(c & 0xFFu) / 255.0;
    float g = float((c >> 8u) & 0xFFu) / 255.0;
    float r = float((c >> 16u) & 0xFFu) / 255.0;
    buf[p * 3u]     = r;
    buf[p * 3u + 1u] = g;
    buf[p * 3u + 2u] = b;
}

[numthreads(256, 1, 1)]
void ws_to_bgra_main(uint3 tid : SV_DispatchThreadID)
{
    uint p = PX_ID(tid);
    if (p >= n) { return; }
    float r = buf[p * 3u];
    float g = buf[p * 3u + 1u];
    float b = buf[p * 3u + 2u];
    uint ri = (uint)round(saturate(r) * 255.0);
    uint gi = (uint)round(saturate(g) * 255.0);
    uint bi = (uint)round(saturate(b) * 255.0);
    lutg[p] = asfloat(bi | (gi << 8u) | (ri << 16u) | 0xFF000000u); // u2: 打包 BGRA 输出（按位重解释）
}

// 饱和度/振动：照搬 stage_ops.cpp:2320-2346 的 saturation_vibrance_core。
// 工作缓冲 0..1；亮度 = r*lum_r+g*lum_g+b*lum_b（Rec2020 工作空间行1）。
// vibrance 对色差 rl/gl/bl 做 pow(ax,vib) 保号；输出 max(l+sat*diff, noise)。
[numthreads(256, 1, 1)]
void saturation_main(uint3 tid : SV_DispatchThreadID)
{
    uint i = PX_ID(tid);
    if (i >= n || i % 3u != 0u) { return; } // 每像素只算一次（i 是像素首通道）
    float rv = buf[i], gv = buf[i + 1], bv = buf[i + 2];
    float l = rv * lum_r + gv * lum_g + bv * lum_b;
    float rl = rv - l, gl = gv - l, bl = bv - l;
    if (vib_on > 0.5) {
        // 自然饱和度 vs 饱和度的算法区别：
        //   饱和度 = 色差统一乘 (1+s)，调 100 就是统一 ×2，已饱和色也继续放大；
        //   自然饱和度 = 逐色差做保号幂变换 sign(d)*|d|^e：色差小的放大更多，
        //               已饱和色(|d|→1)几乎不变，中性灰(|d|=0)不产生颜色。
        // e = 1 - param/1000；uniform vibrance = param/100 ∈ [-1,1]，故 e = 1 - vibrance*0.1。
        // e∈[0.9,1.1] 恒正 → 永不反向；调 100 仅 ×1.02~1.35，严格小于饱和度的 ×2。
        float e = 1.0 - vibrance * 0.1;
        const float noise = 2.3283064365386963e-10; // 2^-16/65535，折算到 0..1 域
        if (abs(rl) > noise) rl = sign(rl) * pow(abs(rl), e);
        if (abs(gl) > noise) gl = sign(gl) * pow(abs(gl), e);
        if (abs(bl) > noise) bl = sign(bl) * pow(abs(bl), e);
    }
    const float noise = 2.3283064365386963e-10; // (2^-16)/65535，折算到 0..1
    buf[i]     = max(l + saturation * rl, noise);
    buf[i + 1] = max(l + saturation * gl, noise);
    buf[i + 2] = max(l + saturation * bl, noise);
}
