// gpu_display.hlsl —— 把一张 BGRA 纹理画到 swap chain 的全屏三角形。
// 用硬件线性采样替代 GDI 的 HALFTONE 缩放；缩放/平移只改顶点 UV 与 viewport。

Texture2D<float4> tex : register(t0);
SamplerState samp : register(s0);

struct VSOut {
    float4 pos : SV_POSITION;
    float2 uv  : TEXCOORD;
};

// 全屏三角形：无顶点缓冲，靠 SV_VertexID 生成。
VSOut vs(uint vid : SV_VertexID)
{
    float2 p = float2((vid << 1) & 2, vid & 2); // (0,0),(2,0),(0,2)
    VSOut o;
    o.pos = float4(p * 2.0 - 1.0, 0.0, 1.0);
    o.uv = p;
    return o;
}

float4 ps(VSOut i) : SV_TARGET
{
    return tex.Sample(samp, i.uv);
}
