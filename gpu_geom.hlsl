// gpu_geom.hlsl —— 显存内整幅 BGRA 的几何搬运与缩放。
//
// 存在意义：编辑窗的主图只住在显存里（devimg::DevImg），裁剪/旋转/翻转/贴屏缩放
// 都不能再走 CPU。这里两个 kernel 把它们全包了——源和目标都是 DEFAULT 堆的
// 打包 BGRA（一个 uint 一个像素，bits0-7=B, 8-15=G, 16-23=R, 24-31=A）。
//
// root signature 与 dx12::build_root_sig 一致：b0 = 36 个 u32；u0 = 目标，u1 = 源。
// 两端都是 UAV（只读的那一侧也按 UAV 绑，shader 里不写即可）。

cbuffer Uni : register(b0)
{
    uint n      : packoffset(c0.x);   // 目标像素数 dw*dh
    uint dw     : packoffset(c0.y);   // 目标宽
    uint dh     : packoffset(c0.z);   // 目标高
    uint sw     : packoffset(c0.w);   // 源矩形宽（像素）
    uint sh     : packoffset(c1.x);   // 源矩形高
    uint ox     : packoffset(c1.y);   // 源矩形左上
    uint oy     : packoffset(c1.z);
    uint stride : packoffset(c1.w);   // 源整幅宽（寻址用）
    uint mode   : packoffset(c2.x);   // 几何模式：0 原样 / 1 顺 90° / 2 逆 90° / 3 横翻 / 4 竖翻
}

RWStructuredBuffer<uint> dst : register(u0);
RWStructuredBuffer<uint> src : register(u1);

uint fetch(uint x, uint y)
{
    return src[y * stride + x];
}

// 几何：全部按「目标像素反查源像素」写，一遍读写，不产生中间缓冲。
// 旋转 90° 时 dw/dh 与 sw/sh 是互换的（调用方给对），故这里只按公式查。
[numthreads(256, 1, 1)]
void geom_main(uint3 tid : SV_DispatchThreadID)
{
    uint i = tid.x;
    if (i >= n) { return; }
    uint x = i % dw;
    uint y = i / dw;
    uint cx, cy;
    if (mode == 1u) {          // 顺时针 90°：dst(x,y) = src(y, h-1-x)
        cx = ox + y;
        cy = oy + (sh - 1u - x);
    } else if (mode == 2u) {   // 逆时针 90°：dst(x,y) = src(w-1-y, x)
        cx = ox + (sw - 1u - y);
        cy = oy + x;
    } else if (mode == 3u) {   // 水平翻转
        cx = ox + (sw - 1u - x);
        cy = oy + y;
    } else if (mode == 4u) {   // 垂直翻转
        cx = ox + x;
        cy = oy + (sh - 1u - y);
    } else {                   // 原样搬运（裁剪 / 整幅复制）
        cx = ox + x;
        cy = oy + y;
    }
    dst[i] = fetch(cx, cy);
}

float4 unpack_bgra(uint c)
{
    return float4(
        (float)((c >> 16u) & 0xFFu) / 255.0,
        (float)((c >>  8u) & 0xFFu) / 255.0,
        (float)( c         & 0xFFu) / 255.0,
        (float)((c >> 24u)        ) / 255.0);
}

// 源矩形内 (u,v) 像素坐标（0..sw-1 / 0..sh-1）处的双线性样本。
// 像素中心在 +0.5；边缘钳位，避免缩小时取到矩形外（那会把相邻内容混进来）。
float4 samp_bilinear(float u, float v)
{
    float fu = u - 0.5;
    float fv = v - 0.5;
    float fl_u = floor(fu);
    float fl_v = floor(fv);
    float tx = saturate(fu - fl_u);
    float ty = saturate(fv - fl_v);
    uint x0 = (uint)max(fl_u, 0.0);
    uint y0 = (uint)max(fl_v, 0.0);
    x0 = min(x0, sw - 1u);
    y0 = min(y0, sh - 1u);
    uint x1 = min(x0 + 1u, sw - 1u);
    uint y1 = min(y0 + 1u, sh - 1u);
    float4 a = unpack_bgra(fetch(ox + x0, oy + y0));
    float4 b = unpack_bgra(fetch(ox + x1, oy + y0));
    float4 c = unpack_bgra(fetch(ox + x0, oy + y1));
    float4 d = unpack_bgra(fetch(ox + x1, oy + y1));
    return lerp(lerp(a, b, tx), lerp(c, d, tx), ty);
}

// 缩放：源矩形 → (dw,dh)。
//   放大（倍率 < 1.5）：双线性一次采样，保持锐度。
//   缩小：4×4 面积平均（最近邻取点），比 GDI 的 HALFTONE 点采样干净得多——
//        贴屏那条老路每帧让 GDI 把整幅图重采样一遍，这里一次 dispatch 出视口大小。
[numthreads(256, 1, 1)]
void scale_main(uint3 tid : SV_DispatchThreadID)
{
    uint i = tid.x;
    if (i >= n) { return; }
    uint x = i % dw;
    uint y = i / dw;
    float rx = (float)sw / (float)dw;
    float ry = (float)sh / (float)dh;
    float4 acc = 0.0;
    if (rx < 1.5 && ry < 1.5) {
        acc = samp_bilinear(((float)x + 0.5) * rx, ((float)y + 0.5) * ry);
    } else {
        [unroll] for (uint j = 0; j < 4; j++) {
            [unroll] for (uint k = 0; k < 4; k++) {
                float u = ((float)x + ((float)j + 0.5) * 0.25) * rx;
                float v = ((float)y + ((float)k + 0.5) * 0.25) * ry;
                uint sx2 = min(ox + (uint)min(u, (float)(sw - 1u)), ox + sw - 1u);
                uint sy2 = min(oy + (uint)min(v, (float)(sh - 1u)), oy + sh - 1u);
                acc += unpack_bgra(fetch(sx2, sy2));
            }
        }
        acc *= 0.0625;
    }
    uint ri = (uint)round(saturate(acc.r) * 255.0);
    uint gi = (uint)round(saturate(acc.g) * 255.0);
    uint bi = (uint)round(saturate(acc.b) * 255.0);
    uint ai = (uint)round(saturate(acc.a) * 255.0);
    dst[i] = bi | (gi << 8u) | (ri << 16u) | (ai << 24u);
}
