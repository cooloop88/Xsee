// gpu_display.hlsl —— 双纹理合成：主图矩形内采显存主图，其余采 GDI 整窗 UI 层。
// t1 是编辑链产出的 B8G8R8A8 结构化缓冲 SRV，不是 CPU 上传的纹理：
// 这样编辑结果不用回读 CPU，也不需要再上传一次。
// 注意是 StructuredBuffer<uint>（stride 4）而不是 typed buffer：那个缓冲创建时
// Format=UNKNOWN，typed SRV 非法，采样会得到未定义值（整块纯黑）。

Texture2D<float4> uiTex   : register(t0);
StructuredBuffer<uint> mainTex : register(t1);
SamplerState samp : register(s0);

cbuffer Params : register(b0) {
    float4 imgr;   // 主图显示矩形：xy=左上, zw=右下（窗口像素，y 向下）
    float4 crop;   // 覆盖裁剪源 uv：xy=左上, zw=宽高（相对主图整幅）
    float2 winWH;  // 窗口尺寸（像素）
    float2 mainWH; // 主图源尺寸（像素）
};

struct VSOut {
    float4 pos : SV_POSITION;
    float2 uv  : TEXCOORD;
};

// 全屏三角形：无顶点缓冲，靠 SV_VertexID 生成。
VSOut vs(uint vid : SV_VertexID)
{
    float2 p = float2((vid << 1) & 2, vid & 2); // (0,0),(2,0),(0,2)
    VSOut o;
    // D3D NDC 的 y 向上，DIB 行 0 在上：不翻就上下颠倒。
    o.pos = float4(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0);
    o.uv = p;
    return o;
}

// 一个 uint 打包一个像素：bits0-7=B, 8-15=G, 16-23=R, 24-31=A（与 gpu_point.hlsl
// 的 ws_to_bgra_main 写出口径一致）。解包成 RGBA 给 B8G8R8A8 的 RTV，通道自然对上。
float4 unpack_bgra8(uint c)
{
    return float4(
        float((c >> 16) & 0xFFu) / 255.0,
        float((c >> 8) & 0xFFu) / 255.0,
        float(c & 0xFFu) / 255.0,
        1.0);
}

float4 sample_main_wh(float2 uv, float2 whf)
{
    int2 wh = int2(max(whf, float2(1.0, 1.0)));
    float2 f = clamp(uv, 0.0, 1.0) * whf - 0.5;
    int2 i = int2(floor(f));
    float2 t = frac(f);
    int2 p00 = clamp(i, int2(0, 0), wh - 1);
    int2 p11 = min(p00 + int2(1, 1), wh - 1);
    int2 p10 = int2(p11.x, p00.y);
    int2 p01 = int2(p00.x, p11.y);
    uint stride = (uint)wh.x;
    float4 a = unpack_bgra8(mainTex.Load((uint)p00.x + (uint)p00.y * stride));
    float4 b = unpack_bgra8(mainTex.Load((uint)p10.x + (uint)p10.y * stride));
    float4 c = unpack_bgra8(mainTex.Load((uint)p01.x + (uint)p01.y * stride));
    float4 d = unpack_bgra8(mainTex.Load((uint)p11.x + (uint)p11.y * stride));
    return lerp(lerp(a, b, t.x), lerp(c, d, t.x), t.y);
}

float4 sample_main(float2 uv)
{
    return sample_main_wh(uv, mainWH);
}

float4 ps(VSOut i) : SV_TARGET
{
    // 主图矩形内取编辑链显存结果；其余像素取 GDI 整窗 UI（顶条/底坞/面板/影）。
    // i.uv 与 winWH 同为窗口像素口径，行 0 在上，和 paint() 写进 b0 的 imgr 一致。
    float2 px = i.uv * winWH;
    if (px.x >= imgr.x && px.x < imgr.z && px.y >= imgr.y && px.y < imgr.w)
    {
        float2 span = max(imgr.zw - imgr.xy, float2(1.0, 1.0));
        float2 u = saturate((px - imgr.xy) / span);
        // crop 是 cover_crop 给出的源矩形（uv，左上+宽高），不是屏幕比例。
        return sample_main(crop.xy + u * crop.zw);
    }
    return uiTex.Sample(samp, i.uv);
}
