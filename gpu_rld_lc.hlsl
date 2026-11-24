// gpu_rld_lc.hlsl —— RLD 锐化 IIR 分块扫描 kernel（WGSL gpu_rld.wgsl 的 LC 布局逐条等价移植）。
// 编译目标 cs_5_1，FXC(d3dcompiler_47.dll)。root signature:
//   b0 = 36 个 32-bit root constants（与 Rust #[repr(C)] Uni 逐字节对齐）
//   u0..u5 = 6 个 RWStructuredBuffer<float>（coefs,scan_src,scan_fwd,scan_dst,f0,inits）
// 注意：HLSL 中 `line` 是保留字，行号变量一律用 `ln`。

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

RWStructuredBuffer<float> coefs    : register(u0);
RWStructuredBuffer<float> scan_src : register(u1);
RWStructuredBuffer<float> scan_fwd : register(u2);
RWStructuredBuffer<float> scan_dst : register(u3);
RWStructuredBuffer<float> f0       : register(u4);
RWStructuredBuffer<float> inits    : register(u5);

uint scan_pos_to_line_pos(uint p) {
    if (scan_pass == 0u) { return p; }
    return full_len - 1u - p;
}

uint line_buf(uint ln, uint line_pos) {
    return ln * line_pitch + line_pos * stride;
}

// ---- IIR scan_copy：方向间桥接（H 结果 → V 输入）----
[numthreads(64,1,1)]
void scan_copy(uint3 wg : SV_GroupID, uint3 lid : SV_GroupThreadID) {
    uint id = (wg.y * dim_x + wg.x) * 64u + lid.x;
    if (id >= w * h) { return; }
    scan_src[id] = scan_dst[id];
}

// ---- IIR F：块内零态扫描（扫描序 p = pos0..pos0+len-1）----
[numthreads(64,1,1)]
void iir_f(uint3 wg : SV_GroupID, uint3 lid : SV_GroupThreadID) {
    uint id = (wg.y * dim_x + wg.x) * 64u + lid.x;
    uint ln = id / nchunks;
    uint c = id % nchunks;
    if (ln >= line_count) { return; }
    uint base = pos0 + c * k;
    uint remain = pos0 + len - base;
    uint cnt = min(k, remain);
    float p1 = 0.0f; float p2 = 0.0f; float p3 = 0.0f;
    for (uint t = 0u; t < cnt; t++) {
        uint p = base + t;
        uint lp = scan_pos_to_line_pos(p);
        uint bi = line_buf(ln, lp);
        float xv;
        if (scan_pass == 0u) {
            xv = scan_src[bi];
            // 钳边初始化折进输入：C++ 头三项 = B·x + e_i·x0
            if (p < 3u) {
                float x0 = scan_src[line_buf(ln, 0u)];
                float sel = (p == 0u) ? e0 : ((p == 1u) ? e1 : e2);
                xv = xv + sel * x0;
            }
        } else {
            xv = scan_fwd[bi];   // 逆向输入即顺向结果，不能再乘 B
        }
        float vv = yvv_b * xv + yvv_b1 * p1 + yvv_b2 * p2 + yvv_b3 * p3;
        p3 = p2; p2 = p1; p1 = vv;
        f0[ln * line_pitch + p * stride] = vv;
    }
}

// ---- IIR C：按行串行链接仿射初态 ----
[numthreads(64,1,1)]
void iir_c(uint3 g : SV_DispatchThreadID) {
    uint ln = g.x;
    if (ln >= line_count) { return; }
    float3 d;
    if (scan_pass == 0u) {
        d = float3(0.0f, 0.0f, 0.0f);
    } else {
        uint n = full_len;
        uint b_last = line_buf(ln, n - 1u);
        uint b_2 = line_buf(ln, n - 2u);
        uint b_3 = line_buf(ln, n - 3u);
        float xs = scan_src[b_last];
        float3 dv = float3(scan_fwd[b_last] - xs, scan_fwd[b_2] - xs, scan_fwd[b_3] - xs);
        float v1 = xs + dot(float3(m00, m01, m02), dv);
        float v2 = xs + dot(float3(m10, m11, m12), dv);
        float v3 = xs + dot(float3(m20, m21, m22), dv);
        d = float3(v1, v2, v3);
        scan_dst[b_last] = v1;   // 逆扫描覆盖 p=1..N-1，端点 p=0 这里直写
    }
    for (uint c = 0u; c < nchunks; c++) {
        uint st = (ln * nchunks + c) * 3u;
        inits[st] = d.x;
        inits[st + 1u] = d.y;
        inits[st + 2u] = d.z;
        if (c + 1u == nchunks) { break; }
        uint b = pos0 + c * k;
        uint e3 = b + k - 1u;
        float3 z = float3(
            f0[ln * line_pitch + e3 * stride],
            f0[ln * line_pitch + (e3 - 1u) * stride],
            f0[ln * line_pitch + (e3 - 2u) * stride]
        );
        for (uint t = 0u; t < k; t++) {
            float nx = yvv_b1 * d.x + yvv_b2 * d.y + yvv_b3 * d.z;
            d = float3(nx, d.x, d.y);
        }
        d = d + z;
    }
}

// ---- IIR O：输出 = f0 + g_{q%K}·初态 ----
[numthreads(64,1,1)]
void iir_o(uint3 wg : SV_GroupID, uint3 lid : SV_GroupThreadID) {
    uint id = (wg.y * dim_x + wg.x) * 64u + lid.x;
    uint ln = id / len;
    uint p = pos0 + (id % len);
    if (ln >= line_count) { return; }
    uint q = p - pos0;
    uint c = q / k;
    uint t = q % k;
    float val = f0[ln * line_pitch + p * stride]
        + coefs[t*3u]     * inits[(ln * nchunks + c) * 3u]
        + coefs[t*3u+1u] * inits[(ln * nchunks + c) * 3u + 1u]
        + coefs[t*3u+2u] * inits[(ln * nchunks + c) * 3u + 2u];
    uint bi = line_buf(ln, scan_pos_to_line_pos(p));
    if (scan_pass == 0u) { scan_fwd[bi] = val; } else { scan_dst[bi] = val; }
}
