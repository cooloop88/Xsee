// gpu_rld_la.hlsl —— RLD 锐化主平面 kernel（WGSL gpu_rld.wgsl 的 LA 布局逐条等价移植）。
// 编译目标 cs_5_1，FXC(d3dcompiler_47.dll)。root signature:
//   b0 = 36 个 32-bit root constants（与 Rust #[repr(C)] Uni 逐字节对齐）
//   u0..u10 = 11 个 RWStructuredBuffer<float>（root UAV，免 descriptor heap）

cbuffer Uni : register(b0)
{
    uint  w           : packoffset(c0.x);
    uint  h           : packoffset(c0.y);
    uint  dim_x       : packoffset(c0.z);
    uint  dir         : packoffset(c0.w);
    uint  scan_pass   : packoffset(c1.x);
    uint  line_count  : packoffset(c1.y);
    uint  len         : packoffset(c1.z);
    uint  nchunks     : packoffset(c1.w);
    uint  k           : packoffset(c2.x);
    uint  stride      : packoffset(c2.y);
    uint  line_pitch  : packoffset(c2.z);
    uint  full_len    : packoffset(c2.w);
    uint  pos0        : packoffset(c3.x);
    float thr         : packoffset(c3.y);
    float amount      : packoffset(c3.z);
    float c0          : packoffset(c3.w);
    float c1          : packoffset(c4.x);
    float c2          : packoffset(c4.y);
    float b0          : packoffset(c4.z);
    float b1          : packoffset(c4.w);
    float yvv_b1      : packoffset(c5.x);
    float yvv_b2      : packoffset(c5.y);
    float yvv_b3      : packoffset(c5.z);
    float yvv_b       : packoffset(c5.w);
    float e0          : packoffset(c6.x);
    float e1          : packoffset(c6.y);
    float e2          : packoffset(c6.z);
    float m00         : packoffset(c6.w);
    float m01         : packoffset(c7.x);
    float m02         : packoffset(c7.y);
    float m10         : packoffset(c7.z);
    float m11         : packoffset(c7.w);
    float m12         : packoffset(c8.x);
    float m20         : packoffset(c8.y);
    float m21         : packoffset(c8.z);
    float m22         : packoffset(c8.w);
}

RWStructuredBuffer<float> rgb     : register(u0);
RWStructuredBuffer<float> ybuf    : register(u1);
RWStructuredBuffer<float> orig    : register(u2);
RWStructuredBuffer<float> blend   : register(u3);
RWStructuredBuffer<float> impulse : register(u4);
RWStructuredBuffer<float> tmpI    : register(u5);
RWStructuredBuffer<float> tmpbuf  : register(u6);
RWStructuredBuffer<float> outp    : register(u7);
RWStructuredBuffer<float> c_blend : register(u8);
RWStructuredBuffer<float> c_y     : register(u9);
RWStructuredBuffer<float> c_src   : register(u10);

static const float3 LUM = float3(0.636958f, 0.144617f, 0.168881f);
static const float OFFSET = 1000.0f;
static const float DELTA_FACTOR = 0.2f;

uint idx(uint x, uint yy) { return yy * w + x; }
int clampi(int v, int lo, int hi) { return clamp(v, lo, hi); }

float calc_blend_factor(float val, float threshold) {
    return 1.0f / (1.0f + exp(16.0f - 16.0f * val / threshold));
}

float get_output(uint t, float b) {
    // sharpen.cpp get_output：isnan(tmpI)→luminance；intp(b, max(tmpI,0), lum)
    if (isnan(tmpI[t])) { return ybuf[t]; }
    float v = max(tmpI[t], 0.0f);
    float lum = ybuf[t];
    return b * v + (1.0f - b) * lum;
}

// ---- 1. 亮度初始化 ----
[numthreads(16,16,1)]
void init_y(uint3 g : SV_DispatchThreadID) {
    if (g.x >= w || g.y >= h) { return; }
    uint t = idx(g.x, g.y);
    float yy = rgb[t*3u]*LUM.x + rgb[t*3u+1u]*LUM.y + rgb[t*3u+2u]*LUM.z;
    ybuf[t] = yy;
    orig[t] = yy;
}

// ---- 2. blend mask 内部区（±1/±2 梯度 + sigmoid）----
[numthreads(16,16,1)]
void blend_calc(uint3 g : SV_DispatchThreadID) {
    uint x = g.x; uint yy = g.y;
    if (x < 2u || yy < 2u || x >= w - 2u || yy >= h - 2u) { return; }
    uint t = idx(x, yy);
    float scale = 0.0625f / 327.68f;
    float dx1 = ybuf[t + 1u] - ybuf[t - 1u];
    float dy1 = ybuf[t + w] - ybuf[t - w];
    float dx2 = ybuf[t + 2u] - ybuf[t - 2u];
    float dy2 = ybuf[t + 2u*w] - ybuf[t - 2u*w];
    float contrast = sqrt(dx1*dx1 + dy1*dy1 + dx2*dx2 + dy2*dy2) * scale;
    blend[t] = calc_blend_factor(contrast, thr);
}

// ---- 3. blend 边界 = 内部区钳制采样 ----
[numthreads(16,16,1)]
void blend_border(uint3 g : SV_DispatchThreadID) {
    if (g.x >= w || g.y >= h) { return; }
    int sx = clampi((int)g.x, 2, (int)w - 3);
    int sy = clampi((int)g.y, 2, (int)h - 3);
    blend[idx(g.x, g.y)] = blend[idx((uint)sx, (uint)sy)];
}

// ---- 8. impulse 标记（5×5 钳位块平均，模糊结果在 outp）----
[numthreads(16,16,1)]
void impulse_mark(uint3 g : SV_DispatchThreadID) {
    uint x = g.x; uint yy = g.y;
    if (x >= w || yy >= h) { return; }
    uint t = idx(x, yy);
    float impthr_div24 = 3.5f / 24.0f;   // thresh=2: max(1, 5.5-2)=3.5
    float hpfabs = abs(ybuf[t] - outp[t]);
    float hfnbrave = 0.0f;
    for (int di = -2; di <= 2; di++) {
        int iy = clampi((int)yy + di, 0, (int)h - 1);
        for (int dj = -2; dj <= 2; dj++) {
            int jx = clampi((int)x + dj, 0, (int)w - 1);
            uint b = idx((uint)jx, (uint)iy);
            hfnbrave += abs(ybuf[b] - outp[b]);
        }
    }
    impulse[t] = (hpfabs > (hfnbrave - hpfabs) * impthr_div24) ? 1.0f : 0.0f;
}

// ---- 9. RL 初始化（+1000 偏置、估计、NaN 哨兵）----
[numthreads(64,1,1)]
void rl_init(uint3 wg : SV_GroupID, uint3 lid : SV_GroupThreadID) {
    uint n = w * h;
    uint t = (wg.y * dim_x + wg.x) * 64u + lid.x;
    if (t >= n) { return; }
    ybuf[t] = ybuf[t] + OFFSET;
    tmpI[t] = max(ybuf[t], 0.0f);
    outp[t] = asfloat(0x7fc00000u);
}

// ---- 10. RL 每轮：3×3 卷积 DIV ----
[numthreads(16,16,1)]
void conv3x3_div(uint3 g : SV_DispatchThreadID) {
    uint x = g.x; uint yy = g.y;
    if (x >= w || yy >= h) { return; }
    uint t = idx(x, yy);
    float val;
    bool interior = (x >= 1u && x < w - 1u && yy >= 1u && yy < h - 1u);
    if (interior) {
        val = c2 * (tmpI[t-w-1u] + tmpI[t-w+1u] + tmpI[t+w-1u] + tmpI[t+w+1u])
            + c1 * (tmpI[t-w] + tmpI[t-1u] + tmpI[t+1u] + tmpI[t+w])
            + c0 * tmpI[t];
    } else if (yy == 0u || yy == h - 1u) {
        if (x == 0u || x == w - 1u) {
            val = tmpI[t];
        } else {
            val = b1 * (tmpI[t-1u] + tmpI[t+1u]) + b0 * tmpI[t];
        }
    } else {
        val = b1 * (tmpI[t-w] + tmpI[t+w]) + b0 * tmpI[t];
    }
    float denom = (val > 0.0f) ? val : 1.0f;
    tmpbuf[t] = max(ybuf[t] / denom, 0.0f);
}

// ---- 11. RL 每轮：3×3 卷积 MULT ----
[numthreads(16,16,1)]
void conv3x3_mult(uint3 g : SV_DispatchThreadID) {
    uint x = g.x; uint yy = g.y;
    if (x >= w || yy >= h) { return; }
    uint t = idx(x, yy);
    float val;
    bool interior = (x >= 1u && x < w - 1u && yy >= 1u && yy < h - 1u);
    if (interior) {
        val = c2 * (tmpbuf[t-w-1u] + tmpbuf[t-w+1u] + tmpbuf[t+w-1u] + tmpbuf[t+w+1u])
            + c1 * (tmpbuf[t-w] + tmpbuf[t-1u] + tmpbuf[t+1u] + tmpbuf[t+w])
            + c0 * tmpbuf[t];
    } else if (yy == 0u || yy == h - 1u) {
        if (x == 0u || x == w - 1u) {
            val = tmpbuf[t];
        } else {
            val = b1 * (tmpbuf[t-1u] + tmpbuf[t+1u]) + b0 * tmpbuf[t];
        }
    } else {
        val = b1 * (tmpbuf[t-w] + tmpbuf[t+w]) + b0 * tmpbuf[t];
    }
    tmpI[t] = tmpI[t] * val;
}

// ---- 12. RL 每轮：提前收敛判定 ----
[numthreads(64,1,1)]
void check_stop(uint3 wg : SV_GroupID, uint3 lid : SV_GroupThreadID) {
    uint n = w * h;
    uint t = (wg.y * dim_x + wg.x) * 64u + lid.x;
    if (t >= n) { return; }
    if (!isnan(outp[t])) { return; }   // 已有值
    float l = ybuf[t];
    float delta = l * DELTA_FACTOR;
    if (abs(tmpI[t] - l) > delta) {
        float b = (impulse[t] > 0.0f) ? 0.0f : (blend[t] * amount);
        outp[t] = get_output(t, b);
    }
}

// ---- 13. RL 收尾：NaN→get_output，去偏置钳 0 ----
[numthreads(64,1,1)]
void rl_finish(uint3 wg : SV_GroupID, uint3 lid : SV_GroupThreadID) {
    uint n = w * h;
    uint t = (wg.y * dim_x + wg.x) * 64u + lid.x;
    if (t >= n) { return; }
    float l = outp[t];
    if (isnan(l)) {
        float b = (impulse[t] > 0.0f) ? 0.0f : (blend[t] * amount);
        l = get_output(t, b);
    }
    ybuf[t] = max(l - OFFSET, 0.0f);
}

// ---- 14. RGB 乘比因子 ----
[numthreads(64,1,1)]
void final_rgb(uint3 wg : SV_GroupID, uint3 lid : SV_GroupThreadID) {
    uint n = w * h;
    uint t = (wg.y * dim_x + wg.x) * 64u + lid.x;
    if (t >= n) { return; }
    float denom = (orig[t] > 0.0f) ? orig[t] : 1.0f;
    float factor = ybuf[t] / denom;
    rgb[t*3u]   = rgb[t*3u]   * factor;
    rgb[t*3u+1u] = rgb[t*3u+1u] * factor;
    rgb[t*3u+2u] = rgb[t*3u+2u] * factor;
}

// ---- 拷贝：blend/y → scan_src ----
[numthreads(64,1,1)]
void copy_blend2src(uint3 wg : SV_GroupID, uint3 lid : SV_GroupThreadID) {
    uint n = w * h;
    uint t = (wg.y * dim_x + wg.x) * 64u + lid.x;
    if (t >= n) { return; }
    c_src[t] = c_blend[t];
}

[numthreads(64,1,1)]
void copy_y2src(uint3 wg : SV_GroupID, uint3 lid : SV_GroupThreadID) {
    uint n = w * h;
    uint t = (wg.y * dim_x + wg.x) * 64u + lid.x;
    if (t >= n) { return; }
    c_src[t] = c_y[t];
}
