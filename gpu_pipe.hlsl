// gpu_pipe.hlsl —— 编辑链复杂算子的 GPU kernel 集（ToneEqualizer / 引导滤波 / DRC / LogEncoding）。
// cs_5_1，FXC 编译。root signature（与 gpu_pipe.rs 一致）：
//   b0 = 36 个 root constants
//   u0..u7 = RWStructuredBuffer<float>（多平面，具体含义每个 kernel 注释里写）
//
// 约定：图像平面是行主序 float，长度 w*h；交错 RGB 平面长度 w*h*3。
// 常量布局见 gpu_pipe.rs 的 Uni 结构（36 个 u32）。

// 逐像素 kernel 的线性下标。`Dispatch` 每个维度的线程组上限是 65535：
// 大图（> 65535*256 = 1677 万像素）groups.x 会溢出（22MP 算出 87310），
// D3D12 直接判非法参数、整条 GPU 链静默失败。CPU 侧因此把 (g,1,1) 折成
// (65535, ceil(g/65535), 1) 两维发（见 dx12::Cmd::dispatch），这里把 y 折回线性。
// **只用于 256 线程的逐像素 kernel**；下面按行处理的 box_h/box_v（64 线程）不用。
#define PX_ID(tid) ((tid).x + (tid).y * (65535u * 256u))

cbuffer Uni : register(b0)
{
    uint  n      : packoffset(c0.x);  // 元素数
    uint  w      : packoffset(c0.y);
    uint  h      : packoffset(c0.z);
    uint  rad    : packoffset(c0.w);  // box filter 半径
    float epsilon: packoffset(c1.x);  // 引导滤波 eps
    float p0     : packoffset(c1.y);  // 通用参数
    float p1     : packoffset(c1.z);
    float p2     : packoffset(c1.w);
    float p3     : packoffset(c2.x);
    float p4     : packoffset(c2.y);
    float p5     : packoffset(c2.z);
    float p6     : packoffset(c2.w);
    // 12 个 bands factor（ToneEqualizer）
    float f0  : packoffset(c3.x);  float f1  : packoffset(c3.y);
    float f2  : packoffset(c3.z);  float f3  : packoffset(c3.w);
    float f4  : packoffset(c4.x);  float f5  : packoffset(c4.y);
    float f6  : packoffset(c4.z);  float f7  : packoffset(c4.w);
    float f8  : packoffset(c5.x);  float f9  : packoffset(c5.y);
    float f10 : packoffset(c5.z);  float f11 : packoffset(c5.w);
}

RWStructuredBuffer<float> b0buf : register(u0);
RWStructuredBuffer<float> b1buf : register(u1);
RWStructuredBuffer<float> b2buf : register(u2);
RWStructuredBuffer<float> b3buf : register(u3);
RWStructuredBuffer<float> b4buf : register(u4);
RWStructuredBuffer<float> b5buf : register(u5);
RWStructuredBuffer<float> b6buf : register(u6);
RWStructuredBuffer<float> b7buf : register(u7);

#define PI 3.14159265359

// 前向声明（logenc_blend_main 在 lg_apply 定义之前使用）
inline float lg_compr(float x, float t, float s, float p, float factor);
inline float lg_apply(float x, float gray, float shadows, float dr, float linbase,
                      float noise, float hlt, float hls, float hlp, float hlf,
                      float has_hl, float has_lb);

// ---- 通用逐元素 ----
[numthreads(256, 1, 1)]
void copy_main(uint3 tid : SV_DispatchThreadID) {
    uint i = PX_ID(tid); if (i >= n) return;
    b1buf[i] = b0buf[i];
}

// 交错 RGB → 亮度平面 Y（Rec2020 行1），夹到 [1e-5, 32]
[numthreads(256, 1, 1)]
void luma_main(uint3 tid : SV_DispatchThreadID) {
    uint p = PX_ID(tid); if (p >= n) return;
    float r = b0buf[p * 3u], g = b0buf[p * 3u + 1u], b = b0buf[p * 3u + 2u];
    float y = r * p0 + g * p1 + b * p2;
    b1buf[p] = clamp(y, 1e-5f, 32.f);
}

// 亮度查 LUT 后乘回 RGB：rgb *= (cY>1 ? process(cY) : lut[(int)(cY*65535)])
// u0=rgb(in/out)  u1=Y平面  u2=LUT(65536)
[numthreads(256, 1, 1)]
void apply_luma_lut_main(uint3 tid : SV_DispatchThreadID) {
    uint p = PX_ID(tid); if (p >= n) return; // n = 像素数
    float cY = b1buf[p];
    float corr = b2buf[min((uint)(cY * 65535.0), 65535u)];
    b0buf[p * 3u]     *= corr;
    b0buf[p * 3u + 1u] *= corr;
    b0buf[p * 3u + 2u] *= corr;
}

// ---- 盒滤（滑动窗口均值），两遍：水平 u0→u1，垂直 u1→u0 ----
// 盒滤：**逐像素**，O(rad) 直接求和。
//
// 历史教训（别退回去）：这里原本是「一个线程处理一整行/一整列」的滑动窗口。
// 6000×3000 时只有 3000 个线程、每个串行跑 6000 次；更致命的是 warp 内 32 个
// 线程分布在 32 个不同的行上，每次访存都是 32 路**非合并**，带宽利用率不到 1/8。
// 引导滤波一次就要 6 轮盒滤、TextureBoost 两轮引导 = 12 轮，50MP（10000×5000）
// 下单条提交超过 8 秒 TDR 上限，DXGI 直接 device removed（0x887A0006），
// 此后整条 GPU 编辑链永久回退 CPU。之前只把 double 换成 float 治的是症状。
//
// 现在改成 256 线程逐像素：warp 内 32 个线程沿 x 连续，访存完美合并；
// 单轮 50MP 约 1~2ms。rad 由 detailthreshold 决定（界面固定 0.2 → rad=1，
// 第二级半径 ×4=4），O(rad) 的重复读全部命中 L1，代价可忽略。
// 若将来把 detail 开放给用户，rad 很大时需改回 tile + 共享内存的滑动窗口。
[numthreads(256, 1, 1)]
void box_h_main(uint3 tid : SV_DispatchThreadID) {
    uint i = PX_ID(tid);
    if (i >= n) return;
    uint x = i % w, y = i / w;
    int r = min((int)rad, (int)((min(w, h) - 1) / 2) - 1);
    r = max(r, 0);
    uint lo = (x > (uint)r) ? x - (uint)r : 0u;
    uint hi = min(x + (uint)r, w - 1);
    uint base = y * w;
    float acc = 0.0;
    for (uint k = lo; k <= hi; ++k) acc += b0buf[base + k];
    b1buf[i] = acc / (float)(hi - lo + 1);
}
// 垂直盒滤：读 u1 写 u0（与 box_h 的 u0→u1 配对，一趟往返回原平面）。
[numthreads(256, 1, 1)]
void box_v_main(uint3 tid : SV_DispatchThreadID) {
    uint i = PX_ID(tid);
    if (i >= n) return;
    uint x = i % w, y = i / w;
    int r = min((int)rad, (int)((min(w, h) - 1) / 2) - 1);
    r = max(r, 0);
    uint lo = (y > (uint)r) ? y - (uint)r : 0u;
    uint hi = min(y + (uint)r, h - 1);
    float acc = 0.0;
    for (uint k = lo; k <= hi; ++k) acc += b1buf[k * w + x];
    b0buf[i] = acc / (float)(hi - lo + 1);
}

// 2x2 box 降采样：u0=源(w*h) → u1=目标((w/2)*(h/2))。w/h 为源尺寸。
[numthreads(256, 1, 1)]
void downsample2_main(uint3 tid : SV_DispatchThreadID) {
    uint i = PX_ID(tid);
    uint dw = (w + 1u) / 2u, dh = (h + 1u) / 2u;
    if (i >= dw * dh) return;
    uint dx = i % dw, dy = i / dw;
    uint sx0 = min(dx * 2u, w - 1u), sy0 = min(dy * 2u, h - 1u);
    uint sx1 = min(sx0 + 1u, w - 1u), sy1 = min(sy0 + 1u, h - 1u);
    b1buf[i] = 0.25 * (b0buf[sy0*w+sx0] + b0buf[sy0*w+sx1] + b0buf[sy1*w+sx0] + b0buf[sy1*w+sx1]);
}
// 双线性升采样：u0=源(sw*sh) → u1=目标(dw*dh)。uni: w=dw,h=dh,p0=sw,p1=sh
[numthreads(256, 1, 1)]
void upsample_main(uint3 tid : SV_DispatchThreadID) {
    uint i = PX_ID(tid);
    if (i >= w * h) return;
    uint x = i % w, y = i / w;
    float sw = p0, sh = p1;
    float fx = (float(x) + 0.5f) * sw / float(w) - 0.5f;
    float fy = (float(y) + 0.5f) * sh / float(h) - 0.5f;
    int x0 = clamp((int)floor(fx), 0, (int)sw - 1), x1 = min(x0 + 1, (int)sw - 1);
    int y0 = clamp((int)floor(fy), 0, (int)sh - 1), y1 = min(y0 + 1, (int)sh - 1);
    float tx = fx - floor(fx), ty = fy - floor(fy);
    float a = b0buf[y0*(int)sw+x0]*(1-tx) + b0buf[y0*(int)sw+x1]*tx;
    float b = b0buf[y1*(int)sw+x0]*(1-tx) + b0buf[y1*(int)sw+x1]*tx;
    b1buf[i] = a*(1-ty) + b*ty;
}

// ===== DRC (Fattal02) 的单平面 kernel 集 =====
// 全部在降采样工作平面（w2×h2）上做，链尾升采样回全尺寸。
// DRC_log: u0=H(亮度) → u1=log(max(H,eps))
[numthreads(256,1,1)]
void drc_log_main(uint3 tid:SV_DispatchThreadID){ uint i=PX_ID(tid); if(i>=n)return; b1buf[i]=log(max(b0buf[i],1e-4f)); }

// DRC_grad: u0=H → u1=|∇H|（central diff，边界 clamp）
[numthreads(256,1,1)]
void drc_grad_main(uint3 tid:SV_DispatchThreadID){
    uint x=tid.x; if(x>=w)return;
    for(uint y=0;y<h;++y){
        int xl=(x==0?0:(int)x-1), xr=(x+1==w?(int)x:(int)x+1);
        int yu=(y==0?0:(int)y-1), yd=(y+1==h?(int)y:(int)y+1);
        float gx=b0buf[y*w+(uint)xl]-b0buf[y*w+(uint)xr];
        float gy=b0buf[(uint)yd*w+x]-b0buf[(uint)yu*w+x];
        b1buf[y*w+x]=sqrt(gx*gx+gy*gy);
    }
}

// DRC_fi: u0=grad, u1=局部平均grad(box blur结果) → u0=FI=pow((grad+noise)/(alpha*avg+eps), beta-1)
[numthreads(256,1,1)]
void drc_fi_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return;
    float g=b0buf[i], avg=b1buf[i];
    float a=max(p0*avg,1e-6f); // p0=alpha
    b0buf[i]=pow((g+p1)/a, p2); // p1=noise, p2=beta-1
}

// DRC_attgrad: u0=H, u1=FI → u2=Gx, u3=Gy（前向差分×FI均值，边界 H(N+1)=H(N-1)）
[numthreads(256,1,1)]
void drc_attgrad_main(uint3 tid:SV_DispatchThreadID){
    uint x=tid.x; if(x>=w)return;
    for(uint y=0;y<h;++y){
        uint xp1=(x+1>=w)?w-2:x+1, yp1=(y+1>=h)?h-2:y+1;
        uint idx=y*w+x;
        b2buf[idx]=(b0buf[y*w+xp1]-b0buf[idx])*0.5f*(b1buf[y*w+xp1]+b1buf[idx]);
        b3buf[idx]=(b0buf[yp1*w+x]-b0buf[idx])*0.5f*(b1buf[yp1*w+x]+b1buf[idx]);
    }
}

// DRC_div: u0=Gx,u1=Gy → u2=div（Neumann 边界修正）
[numthreads(256,1,1)]
void drc_div_main(uint3 tid:SV_DispatchThreadID){
    uint x=tid.x; if(x>=w)return;
    for(uint y=0;y<h;++y){
        uint idx=y*w+x;
        float d=b0buf[idx]+b1buf[idx];
        if(x>0)d-=b0buf[idx-1]; else d+=b0buf[idx];
        if(y>0)d-=b1buf[idx-w]; else d+=b1buf[idx];
        b2buf[idx]=d;
    }
}

// DRC_jacobi: u0=U(cur),u1=div(F) → u2=U(next)=(neighbors - F)/4（Neumann 镜像边界）
[numthreads(256,1,1)]
void drc_jacobi_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return;
    uint x=i%w, y=i/w;
    uint xl=(x==0?1:x-1), xr=(x+1==w?w-2:x+1);
    uint yu=(y==0?1:y-1), yd=(y+1==h?h-2:y+1);
    b2buf[i]=(b0buf[y*w+xl]+b0buf[y*w+xr]+b0buf[yu*w+x]+b0buf[yd*w+x]-b1buf[i])*0.25f;
}

// DRC_exp: u0=U → u0=exp(U)（写回同名，就地）
[numthreads(256,1,1)]
void drc_exp_main(uint3 tid:SV_DispatchThreadID){ uint i=PX_ID(tid); if(i>=n)return; b0buf[i]=exp(b0buf[i]); }
// 清零缓冲
[numthreads(256,1,1)]
void zero_main(uint3 tid:SV_DispatchThreadID){ uint i=PX_ID(tid); if(i>=n)return; b0buf[i]=0.0; }

// LogAuto 归约第一步：每 256 元素块算 (vmin,vmax,sum,cnt in [gmin,gmax])，写入 4 个数组
// u0=Y平面, u1=vmin数组, u2=vmax数组, u3=sum数组(float), u4=cnt数组(float)
// p0=noise(1e-5), p1=gmin, p2=gmax（初版 gmin/gmax 依赖 vmin/vmax，故第一遍只算 vmin/vmax，第二遍算 sum/cnt）
[numthreads(256,1,1)]
void logauto_minmax_block(uint3 tid:SV_DispatchThreadID){
    uint blk=tid.x; if((float)blk>=p3)return; // p3=nblk（float 比较避免 signed/unsigned mismatch）
    uint base=blk*256u;
    float mn=3.4e35f, mx=-3.4e35f;
    for(uint k=0;k<256u && base+k<n;++k){
        float v=b0buf[base+k];
        if(v>p0){ mn=min(mn,v); mx=max(mx,v); }
    }
    b1buf[tid.x]=mn; b2buf[tid.x]=mx;
}
[numthreads(256,1,1)]
void logauto_sumcnt_block(uint3 tid:SV_DispatchThreadID){
    uint blk=tid.x; if((float)blk>=p3)return; // p3=nblk
    uint base=blk*256u;
    float s=0.0f, c=0.0f;
    for(uint k=0;k<256u && base+k<n;++k){
        float v=b0buf[base+k];
        if(v>=p1 && v<=p2){ s+=v; c+=1.0f; }
    }
    b3buf[tid.x]=s; b4buf[tid.x]=c;
}
// 折半归约：u0=输入数组 → u1=输出（前一半），n=当前长度，每线程处理2个
[numthreads(256,1,1)]
void reduce_minmax(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return;
    b1buf[i]=min(b0buf[i*2u],b0buf[i*2u+1u]);
}
[numthreads(256,1,1)]
void reduce_sum(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return;
    b1buf[i]=b0buf[i*2u]+b0buf[i*2u+1u];
}

// DRC_final: u0=rgb(in/out, 全尺寸0..1), u1=Yr(全尺寸亮度), u2=L(升采样后的低频场)
// p0=scale, p1=offset, p2..p4=lum系数, p5=satcontrol
[numthreads(256,1,1)]
void drc_final_main(uint3 tid:SV_DispatchThreadID){
    uint p=PX_ID(tid); if(p>=n)return; // n=像素数
    float Y=max(b1buf[p],1e-4f);
    float L=max(b2buf[p],1e-4f);
    float l=max(L*(p0/Y),1e-4f);
    float s=1.f;
    if(l>1.f){
        b0buf[p*3u]=max(b0buf[p*3u]*l-p1,b0buf[p*3u]);
        b0buf[p*3u+1u]=max(b0buf[p*3u+1u]*l-p1,b0buf[p*3u+1u]);
        b0buf[p*3u+2u]=max(b0buf[p*3u+2u]*l-p1,b0buf[p*3u+2u]);
        if(p5>0.5f)s=pow(1.f/l,0.3f);
    }else{
        b0buf[p*3u]*=l; b0buf[p*3u+1u]*=l; b0buf[p*3u+2u]*=l;
        if(p5>0.5f)s=pow(l,0.3f);
    }
    if(p5>0.5f && s!=1.f){
        float r=b0buf[p*3u],g=b0buf[p*3u+1u],b=b0buf[p*3u+2u];
        float ll=r*p2+g*p3+b*p4;
        b0buf[p*3u]=ll+s*(r-ll); b0buf[p*3u+1u]=ll+s*(g-ll); b0buf[p*3u+2u]=ll+s*(b-ll);
    }
}

// ===== LogEncoding reg>0（引导滤波版）=====
// u0=rgb(in/out,0..1), u1=Y2平面(log_norm钳位), u2=Y平面(posterized→引导滤波后)
// posterize: Y2=clamp(log_norm(rgb),1e-5,128); Y=exp(round(log(Y2)*20)/20)
[numthreads(256,1,1)]
void logenc_posterize_main(uint3 tid:SV_DispatchThreadID){
    uint p=PX_ID(tid); if(p>=n)return;
    float r=b0buf[p*3u],g=b0buf[p*3u+1u],b=b0buf[p*3u+2u];
    float ar=abs(r),ag=abs(g),ab=abs(b);
    float d=ar*ar+ag*ag+ab*ab;
    float pn=(ar*ar*ar+ag*ag*ag+ab*ab*ab)/max(d,1e-12);
    float m=clamp(pn/2.0+(r*p0+g*p1+b*p2)/2.0,1e-5f,128.f); // p0..p2=lum
    float l=log(m);
    float ll=round(l*20.0)/20.0;
    b1buf[p]=m;   // Y2
    b2buf[p]=exp(ll); // Y
}
// blend: t=Y[p](平滑场), t2=当前像素log_norm
// f=apply(t)/t, f2=apply(t2)/t2, f=intp(blend,f,f2), rgb*=f
[numthreads(256,1,1)]
void logenc_blend_main(uint3 tid:SV_DispatchThreadID){
    uint p=PX_ID(tid); if(p>=n)return;
    float t=b2buf[p]; // Y 平滑场
    float r=b0buf[p*3u],g=b0buf[p*3u+1u],b=b0buf[p*3u+2u];
    float ar=abs(r),ag=abs(g),ab=abs(b);
    float d=ar*ar+ag*ag+ab*ab;
    float pn=(ar*ar*ar+ag*ag*ag+ab*ab*ab)/max(d,1e-12);
    float t2=min(3.4e35,pn/2.0+(r*p0+g*p1+b*p2)/2.0);
    float noise=p5;
    float f=0.f,f2=0.f;
    if(t>noise) f=lg_apply(t,f0,f1,f2,f3,p5,f4,f5,f6,f7,f8,f9)/t;
    if(t2>noise) f2=lg_apply(t2,f0,f1,f2,f3,p5,f4,f5,f6,f7,f8,f9)/t2;
    float w=p3; // blend in [0,1]
    float ff=w*f+(1.0f-w)*f2;
    b0buf[p*3u]=r*ff; b0buf[p*3u+1u]=g*ff; b0buf[p*3u+2u]=b*ff;
}

// ===== 简单锐化 USM（与底坞 edit::sharpen 同款：盒滤模糊 + 差值叠加）=====
// 交错 RGB 盒滤模糊：u0=src(交错) → u1=dst(交错)。每线程一像素，3 通道，滑动窗口 rad=p0。
[numthreads(256,1,1)]
void usm_blur_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return; // n=像素数
    uint x=i%w, y=i/w;
    int r=(int)p0;
    int iy=(int)y, ix=(int)x;
    for(uint c=0;c<3u;++c){
        double acc=0; uint cnt=0;
        for(int dy=-r;dy<=r;++dy){
            int yy=clamp(iy+dy,0,(int)h-1); // clamp 边界（与底坞 edit::blur 一致）
            for(int dx=-r;dx<=r;++dx){
                int xx=clamp(ix+dx,0,(int)w-1);
                acc+=b0buf[((uint)yy*w+(uint)xx)*3u+c];
                cnt++;
            }
        }
        b1buf[i*3u+c]=(float)(acc/max(cnt,1u));
    }
}
// u0=rgb(in/out, 交错), u1=blur(交错), p0=amount。用已有的 box_blur_steps 做模糊。
// ===== DRC 简单局部对比度增强（替代 Fattal，保持均值不爆亮）=====
// 复用 usm_blur_main 做局部均值(local=u1)，然后按阈值+强度增强局部对比度。
// u0=rgb(in/out), u1=local(box blur), p0=强度(amount→倍数), p1=阈值(0..1)
[numthreads(256,1,1)]
void drc_local_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return; // n=像素数
    for(uint c=0;c<3u;++c){
        float orig=b0buf[i*3u+c], local=b1buf[i*3u+c];
        float diff=orig-local;
        // 阈值：只增强超过阈值的差值（软阈值）
        float ad=abs(diff);
        float over=max(ad-p1,0.0);
        float boosted=sign(diff)*(p1+over*p0);
        float res=local+boosted;
        b0buf[i*3u+c]=clamp(res,0.0,1.0);
    }
}

// ===== 色彩空间 RGB↔LAB / RGB↔YUV（平面），与 C ABI 逐位对齐 =====
// 工作缓冲 0..1 交错 RGB；C++ LAB 平面 0..65535 域（L≈0..331, a/b≈±200）。
// b4buf[0..8]=WS9, b4buf[9..17]=IWS9（Rec2020 工作矩阵）
inline float3 pl_rgbxyz(float r,float g,float b){
    return float3(b4buf[0]*r+b4buf[1]*g+b4buf[2]*b,
                  b4buf[3]*r+b4buf[4]*g+b4buf[5]*b,
                  b4buf[6]*r+b4buf[7]*g+b4buf[8]*b);
}
inline float pl_f2xyz(float f){ return f>0.2068965517f ? f*f*f : (116.0f*f-16.0f)*(27.0f/24389.0f); }
inline float pl_cxyz2lab(float f){
    if(isnan(f)) return f;
    if(f<0.0f || f<=580.4448f) return 327.68f*((24389.0f/27.0f*f/65535.0f+16.0f)/116.0f);
    return 327.68f*pow(f/65535.0f,1.0f/3.0f);
}
inline float pl_cxyz2labY(float f){
    if(isnan(f)) return f;
    if(f<0.0f || f<=580.4448f) return 327.68f*(24389.0f/27.0f*f/65535.0f);
    return 327.68f*(116.0f*pow(f/65535.0f,1.0f/3.0f)-16.0f);
}
// LAB(0..65535 域) → XYZ，再 → 交错 RGB(0..1)。用 b4buf[9..17]=IWS9。
inline float3 pl_lab2xyz(float L, float a, float bb){
    float LL=L/327.68f, aa=a/327.68f, b2=bb/327.68f;
    float fy=LL/116.0f+16.0f/116.0f;
    float fx=0.002f*aa+fy, fz=fy-0.005f*b2;
    float x=65535.0f*pl_f2xyz(fx)*0.9642f;
    float z=65535.0f*pl_f2xyz(fz)*0.8249f;
    float y=LL>8.0f ? 65535.0f*fy*fy*fy : 65535.0f*LL/(24389.0f/27.0f);
    return float3(x,y,z);
}
inline float3 pl_xyz2rgb(float3 xyz){
    return float3(b4buf[9]*xyz.x+b4buf[10]*xyz.y+b4buf[11]*xyz.z,
                  b4buf[12]*xyz.x+b4buf[13]*xyz.y+b4buf[14]*xyz.z,
                  b4buf[15]*xyz.x+b4buf[16]*xyz.y+b4buf[17]*xyz.z)/65535.0f;
}
// YUV(0..1, 行1=luminance) ↔ HSL（ART 约定：s=√(u²+v²), h=atan2(u,v)）
inline float2 pl_yuv2hsl(float u, float v){ return float2(atan2(u,v), sqrt(u*u+v*v)); }
inline float2 pl_hsl2yuv(float h, float s){ return float2(s*sin(h), s*cos(h)); }
// u0=rgb(0..1交错) → u1=L, u2=a, u3=b 平面
[numthreads(256,1,1)]
void rgb_to_lab_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return;
    float r=b0buf[i*3u]*65535.0f,g=b0buf[i*3u+1u]*65535.0f,b=b0buf[i*3u+2u]*65535.0f;
    float3 xyz=pl_rgbxyz(r,g,b);
    float x=xyz.x/0.9642f,y=xyz.y,z=xyz.z/0.8249f;
    float fx=pl_cxyz2lab(x),fy=pl_cxyz2lab(y),fz=pl_cxyz2lab(z);
    b1buf[i]=pl_cxyz2labY(y);
    b2buf[i]=500.0f*(fx-fy);
    b3buf[i]=200.0f*(fy-fz);
}
// u1=L,u2=a,u3=b → u0=rgb(0..1交错)
[numthreads(256,1,1)]
void lab_to_rgb_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return;
    float LL=b1buf[i]/327.68f,aa=b2buf[i]/327.68f,bb=b3buf[i]/327.68f;
    float fy=LL/116.0f+16.0f/116.0f;
    float fx=0.002f*aa+fy, fz=fy-0.005f*bb;
    float x=65535.0f*pl_f2xyz(fx)*0.9642f;
    float z=65535.0f*pl_f2xyz(fz)*0.8249f;
    float y=LL>8.0f ? 65535.0f*fy*fy*fy : 65535.0f*LL/(24389.0f/27.0f);
    b0buf[i*3u]=(b4buf[9]*x+b4buf[10]*y+b4buf[11]*z)/65535.0f;
    b0buf[i*3u+1u]=(b4buf[12]*x+b4buf[13]*y+b4buf[14]*z)/65535.0f;
    b0buf[i*3u+2u]=(b4buf[15]*x+b4buf[16]*y+b4buf[17]*z)/65535.0f;
}
// YUV（0..1 域，行1=luminance）
[numthreads(256,1,1)]
void rgb_to_yuv_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return;
    float r=b0buf[i*3u],g=b0buf[i*3u+1u],b=b0buf[i*3u+2u];
    float Y=b4buf[3]*r+b4buf[4]*g+b4buf[5]*b;
    b1buf[i]=Y; b2buf[i]=Y-b; b3buf[i]=r-Y;
}
[numthreads(256,1,1)]
void yuv_to_rgb_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return;
    float Y=b1buf[i],u=b2buf[i],v=b3buf[i];
    float b=Y-u,r=v+Y;
    float g=(Y-r*b4buf[3]-b*b4buf[5])/b4buf[4];
    b0buf[i*3u]=r; b0buf[i*3u+1u]=g; b0buf[i*3u+2u]=b;
}

// ===== 亮度曲线 lab_adjustments：LAB 三平面查 LUT =====
// u0=L(读写入), u1=A(读写入), u2=B(读写入), u3=lcurve(32770), u4=acurve(65536), u5=bcurve(65536)
// 常量 p0=chroma
[numthreads(256,1,1)]
void lab_adjust_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return;
    float chroma=p0;
    float lv=b0buf[i];
    int li=(int)clamp(lv,0.0f,32767.0f);
    b0buf[i]=b3buf[li];
    float av=b1buf[i], bv=b2buf[i];
    int ai=(int)clamp(av+32768.0f,0.0f,65535.0f);
    int bi=(int)clamp(bv+32768.0f,0.0f,65535.0f);
    b1buf[i]=(b4buf[ai]-32768.0f)*chroma;
    b2buf[i]=(b5buf[bi]-32768.0f)*chroma;
}

// ===== HSL Equalizer（YUV→HSL 极坐标，曲线 mask 查 LUT，guided 在 Rust 层）=====
// hue01(h): h/2π 折到 [0,1]
inline float pl_hue01(float h){
    float t=h/6.2831854f;
    if(t<0.0f) t+=1.0f;
    if(t>1.0f) t-=1.0f;
    return t;
}
// tolin(yy,base): SGN(v)*clamp((base^|v|-1)/(base-1),0,1)
inline float pl_tolin(float yy,float base){
    float v=(yy-0.5f)*2.0f;
    float sg=v<0.0f?-1.0f:1.0f;
    float av=abs(v);
    return sg*clamp((pow(base,av)-1.0f)/(base-1.0f),0.0f,1.0f);
}
// prep: u0=yuv交错(n3,写回 h,s,Y)；u1=hueLUT,u2=satLUT,u3=litLUT(65536)；u4/u5/u6=mask_s/mask_l/mask_h(out)
[numthreads(256,1,1)]
void hsl_prep_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=(n/3u))return;
    float Y=b0buf[i*3u],u=b0buf[i*3u+1u],v=b0buf[i*3u+2u];
    float2 hs=pl_yuv2hsl(u,v);
    float h=hs.x,s=hs.y;
    float t=pl_hue01(h);
    int li=(int)clamp(t*65535.0f,0.0f,65535.0f);
    b4buf[i]=b2buf[li]; // sat mask (satLUT = u2)
    b5buf[i]=b3buf[li]; // lit mask (litLUT = u3)
    b6buf[i]=b1buf[li]; // hue mask (hueLUT = u1)
    b0buf[i*3u]=h; b0buf[i*3u+1u]=s; b0buf[i*3u+2u]=Y;
}
// apply: u0=交错(h,s,Y)；u1=mS,u2=mL,u3=mH（滤波后）；写回 u0=Y,u,v
[numthreads(256,1,1)]
void hsl_apply_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=(n/3u))return;
    float h=b0buf[i*3u],s=b0buf[i*3u+1u],Y=b0buf[i*3u+2u];
    float ms=b1buf[i], ml=b2buf[i], mh=b3buf[i];
    float f=pl_tolin(ms,2.0f);
    float sv=clamp(s,0.0f,1.0f);
    float coeff=(0.18f*clamp((sv-0.25f)/0.25f,0.0f,1.0f))*(1.0f-sv)+sv*0.35f;
    float expo=1.0f+(f<0.0f?coeff:1.0f-coeff);
    s=s*(1.0f+((f<0.0f)?-1.0f:1.0f)*pow(clamp(abs(f),0.0f,1.0f),expo));
    Y=Y*(1.0f+pl_tolin(ml,10.0f));
    h=h+pl_tolin(mh,32.0f)*3.1415927f;
    float2 uv=pl_hsl2yuv(h,s);
    b0buf[i*3u]=Y; b0buf[i*3u+1u]=uv.x; b0buf[i*3u+2u]=uv.y;
}

// ===== Dehaze 去雾（简化：暗通道 + 透射率，0..1 域）=====
// dark: u0=R,u1=G,u2=B,u3=dark(out)；p0/p1/p2=ambient。3x3 局部 min(r/amb)
[numthreads(256,1,1)]
void dehaze_dark_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return;
    int x=(int)(i%w), y=(int)(i/w);
    float a0=max(p0,1e-4f),a1=max(p1,1e-4f),a2=max(p2,1e-4f); // ambient from constants
    float mn=1e9f;
    for(int dy=-1;dy<=1;dy++)for(int dx=-1;dx<=1;dx++){
        int xx=clamp(x+dx,0,(int)w-1), yy=clamp(y+dy,0,(int)h-1);
        uint j=(uint)yy*w+(uint)xx;
        mn=min(mn, min(b0buf[j]/a0, min(b1buf[j]/a1, b2buf[j]/a2)));
    }
    b3buf[i]=clamp(mn,0.0f,1.0f);
}
// apply: u0=R,u1=G,u2=B(读写), u3=dark；p0=amb0,p1=amb1,p2=amb2,p3=omega(=0.85),p4=luminance
[numthreads(256,1,1)]
void dehaze_apply_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return;
    float R=b0buf[i],G=b1buf[i],B=b2buf[i];
    float dark=b3buf[i];
    float t=1.0f-p3*dark;
    t=max(t,0.1f);
    float a0=p0,a1=p1,a2=p2;
    if(p4>0.5f){
        float Y=0.2126f*R+0.7152f*G+0.0722f*B;
        float ay=0.2126f*a0+0.7152f*a1+0.0722f*a2;
        float YY=(Y-ay)/t+ay;
        if(Y>1e-5f){ float f=YY/Y; R*=f;G*=f;B*=f; }
    } else {
        R=(R-a0)/t+a0; G=(G-a1)/t+a1; B=(B-a2)/t+a2;
    }
    b0buf[i]=max(R,0.0f); b1buf[i]=max(G,0.0f); b2buf[i]=max(B,0.0f);
}

// ===== Defringing 去边（LAB a/b 平面）=====
// huelab_to_huehsv2：stage_ops.cpp:331-346 的 8 段线性
inline float pl_huelab2hsv2(float h){
    float hr;
    if(h>=0.0f){
        if(h<0.6f) hr=0.11666f*h+0.93f;
        else if(h<1.4f) hr=0.1125f*h-0.0675f;
        else if(h<2.0f) hr=0.2666f*h-0.2833f;
        else hr=0.1489f*h-0.04785f;
    } else {
        if(h>-0.6f) hr=0.11666f*h+0.93f;
        else if(h>-1.4f) hr=0.1125f*h-0.0675f;
        else if(h>-2.0f) hr=0.2666f*h-0.2833f;
        else hr=0.1489f*h-0.04785f;
    }
    if(hr<0.0f) hr+=1.0f; if(hr>1.0f) hr-=1.0f;
    return hr;
}
// chroma: u0=a,u1=b,u2=tmpa,u3=tmpb,u4=huecurve LUT(65536)；写 u5=fringe
[numthreads(256,1,1)]
void defringe_chroma_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return;
    float a=b0buf[i],b=b1buf[i],ta=b2buf[i],tb=b3buf[i];
    float chf=1.0f;
    float hue=atan2(b,a);
    float hv=pl_huelab2hsv2(hue);
    int hi=(int)clamp(hv*65535.0f,0.0f,65535.0f);
    float cp=b4buf[hi]-0.5f;
    if(cp<0.0f) cp*=2.0f;
    chf=(1.0f+cp)*(1.0f+cp);
    float da=a-ta, db=b-tb;
    b5buf[i]=chf*(da*da+db*db);
}
// normalize: u0=fringe, p0=chromave, p1=threshfactor 由下式算；写 u1=fringe'(权重)
// threshfactor = 1/((thresh/33)²*chromave*5+chromave)，p2=thresh
[numthreads(256,1,1)]
void defringe_norm_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return;
    float f=b0buf[i];
    b1buf[i]=1.0f/(f+p0);
}
// window: u0=a,u1=b(原始只读),u2=fringe'(权重),u3=out a,u4=out b；p0=threshfactor,p1=halfwin
[numthreads(256,1,1)]
void defringe_window_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return;
    int x=(int)(i%w), y=(int)(i/w);
    float wt0=b2buf[i]; // fringe' = 1/(chroma+chromave)
    float thr=p0;        // threshfactor
    // C++: 仅当 fringe' < threshfactor（即色度显著高于均值）时才做窗口替换，否则原样。
    if(wt0 >= thr){ b3buf[i]=b0buf[i]; b4buf[i]=b1buf[i]; return; }
    int hw=(int)p1;
    float atot=0,btot=0,norm=0;
    for(int dy=-hw+1;dy<hw;dy++)for(int dx=-hw+1;dx<hw;dx++){
        int xx=clamp(x+dx,0,(int)w-1), yy=clamp(y+dy,0,(int)h-1);
        uint j=(uint)yy*w+(uint)xx;
        float wj=b2buf[j];
        atot+=wj*b0buf[j]; btot+=wj*b1buf[j]; norm+=wj;
    }
    if(norm>0.0f){ b3buf[i]=atot/norm; b4buf[i]=btot/norm; }
    else { b3buf[i]=b0buf[i]; b4buf[i]=b1buf[i]; }
}

// ===== ColorCorrection cc_cdl（纯逐像素，YUV 0..1 域）=====
// u0=Y, u1=u, u2=v（读写）；u3=参数(25 float)：
// 0..2 slope, 3..5 offset, 6..8 power(已取逆), 9..11 pivot, 12 sat, 13 outsat,
// 14 hueshift(rad), 15 abca, 16 abcb, 17 rgbmode, 18 hsl, 19 fR, 20 fG, 21 fB,
// 22..24 = WS9 行1 (luminance 系数)
inline float pl_cdl(float vv, float sl, float off, float pw, float piv, float cm0, float cm1){
    vv=vv*sl+off*0.5f;
    if(vv>0.0f){
        if(abs(piv-1.0f)>1e-6) vv=pow(vv/piv,pw)*piv;
        else vv=pow(vv,pw);
        if(abs(cm0)>1e-8 && abs(cm1)>1e-8) vv=log(vv*cm0+1.0f)/cm1;
    } else vv=0.0f;
    return vv;
}
[numthreads(256,1,1)]
void cc_cdl_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return;
    float Y=b0buf[i],u=b1buf[i],v=b2buf[i];
    float sl0=b3buf[0],sl1=b3buf[1],sl2=b3buf[2];
    float of0=b3buf[3],of1=b3buf[4],of2=b3buf[5];
    float pw0=b3buf[6],pw1=b3buf[7],pw2=b3buf[8];
    float pv0=b3buf[9],pv1=b3buf[10],pv2=b3buf[11];
    float sat=b3buf[12],outsat=b3buf[13],hs=b3buf[14];
    float abca=b3buf[15],abcb=b3buf[16];
    int rgbmode=(int)b3buf[17];
    float fR=b3buf[19],fG=b3buf[20],fB=b3buf[21];
    float l0=b3buf[22],l1=b3buf[23],l2=b3buf[24];
    // 色相偏移（极坐标 YUV-HSL）
    if(abs(hs)>1e-6){
        float2 hu=pl_yuv2hsl(u,v);
        hu.x+=hs;
        float2 uv=pl_hsl2yuv(hu.x,hu.y);
        u=uv.x; v=uv.y;
    }
    if(rgbmode!=0){
        // yuv→rgb（用 luminance 行）
        float bb=Y-u, rr=v+Y;
        float gg=(Y-rr*l0-bb*l2)/l1;
        float r0=rr,g0=gg,b0=bb;
        if(rgbmode==1){ u*=sat; v*=sat; }
        rr=pl_cdl(rr,sl0,of0,pw0,pv0,0,1);
        gg=pl_cdl(gg,sl1,of1,pw1,pv1,0,1);
        bb=pl_cdl(bb,sl2,of2,pw2,pv2,0,1);
        if(rgbmode==2){
            float Y1=(rr+(r0-rr)*fR)*l0+(gg+(g0-gg)*fG)*l1+(bb+(b0-bb)*fB)*l2;
            if(Y>1e-6){ float f=Y1/Y; u*=f; v*=f; } Y=Y1;
        } else {
            float Y2=rr*l0+gg*l1+bb*l2;
            Y=Y2;
        }
    } else {
        float YY=Y*sl0+of0*0.5f;
        if(YY>0.0f) YY=pl_cdl(YY,1.0f,0.0f,pw0,pv0,0,1); else YY=0.0f;
        if(Y>1e-6){ float f=YY/Y; u*=f; v*=f; } Y=YY;
        u*=sat; v*=sat;
    }
    float ff=max(Y,0.0f);
    u+=ff*abcb; v+=ff*abca;
    u*=outsat; v*=outsat;
    b0buf[i]=Y; b1buf[i]=u; b2buf[i]=v;
}

// ===== Impulse Denoising：HPF 标记 + 5x5 非局部加权均值 =====
// mark: u0=hpf(|L-lpf|), u1=impulse(out char-as-float)；p0=impthrDiv24
[numthreads(256,1,1)]
void impulse_mark_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return;
    int x=(int)(i%w), y=(int)(i/w);
    float hpf=b0buf[i];
    float nb=0;
    for(int dy=-2;dy<=2;dy++)for(int dx=-2;dx<=2;dx++){
        int xx=clamp(x+dx,0,(int)w-1), yy=clamp(y+dy,0,(int)h-1);
        nb+=b0buf[(uint)yy*w+(uint)xx];
    }
    b1buf[i]=(hpf>(nb-hpf)*p0)?1.0f:0.0f;
}
// replace: u0=L,u1=A,u2=B(原始), u3=impulse标记；写 u4=L',u5=A',u6=B'（ping-pong）
[numthreads(256,1,1)]
void impulse_replace_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return;
    int x=(int)(i%w), y=(int)(i/w);
    if(b3buf[i]<0.5f){ b4buf[i]=b0buf[i]; b5buf[i]=b1buf[i]; b6buf[i]=b2buf[i]; return; }
    float L=b0buf[i];
    float ws=0, asum=0, bsum=0;
    for(int dy=-2;dy<=2;dy++)for(int dx=-2;dx<=2;dx++){
        int xx=clamp(x+dx,0,(int)w-1), yy=clamp(y+dy,0,(int)h-1);
        uint j=(uint)yy*w+(uint)xx;
        if(b3buf[j]>0.5f) continue;
        float d=b0buf[j]-L;
        float wt=1.0f/(d*d+1.0f);
        ws+=wt; asum+=wt*b0buf[j]; bsum+=wt*b1buf[j];
    }
    if(ws>0.0f){ b4buf[i]=asum/ws; b5buf[i]=bsum/ws; b6buf[i]=b2buf[i]; }
    else { b4buf[i]=L; b5buf[i]=b1buf[i]; b6buf[i]=b2buf[i]; }
}

// ===== 编辑算子 elementwise 基础块（供 TextureBoost/Denoise/Grain 等复用）=====
// 通用两输入算术：out[i] = f(u0[i],u1[i])，op 由 p0 指定（写 u2）
//   op0: a-b    op1: a+b    op2: a*b    op3: max(a, p1)    op4: min(a,p1)
//   op5: a/b(p1 保护)   op6: -a
[numthreads(256,1,1)]
void ew_bin_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return;
    float a=b0buf[i], b=b1buf[i];
    int op=(int)p0;
    float v;
    if(op==0) v=a-b;
    else if(op==1) v=a+b;
    else if(op==2) v=a*b;
    else if(op==3) v=max(a,p1);
    else if(op==4) v=min(a,p1);
    else if(op==5) v=a/(abs(b)>1e-8?b:p1);
    else if(op==6) v=-a;
    else v=a;
    b2buf[i]=v;
}
// 软阈值 shrink：out = mag/(mag + nv*exp(-mag/(9*nv)) + eps)，mag=a²
// p0=nv(逐像素由 u1 提供则设 p0<0), p1=eps；u0=coeff, u1=nv(平面)
[numthreads(256,1,1)]
void ew_shrink_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return;
    float coeff=b0buf[i];
    float nv = p0<0.0 ? b1buf[i] : p0;
    float mag=coeff*coeff;
    nv=max(nv,1e-8);
    float v=mag/(mag+nv*exp(-mag/(9.0f*nv))+p1);
    b2buf[i]=coeff*v;
}
// TextureBoost 的 mid 分支：ART 在 `isguided == false` 时走 gaussianBlur(sigma=fradius)。
// **sigma=0.7 不是 δ**：gauss.cc 里 GAUSS_SKIP=0.25（小于它才不滤）、GAUSS_3X3_LIMIT=0.6
// （小于它用固定 3×3），0.7 落在「真核」区间。曾经按「近似 δ」写成 copy，结果
// mid ≡ L、(L-mid) 恒为 0，纹理整段失效（用户 2026-11-26 报「调了没有变化」）。
// 可分离高斯，u0 源 → u2 目的（水平）、u2 源 → u1 目的（垂直）；p0 = sigma。
inline float tb_gw(int k, float s) { return exp(-(float)(k*k) / (2.0f*s*s)); }
[numthreads(256,1,1)]
void tb_gauss_h_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return;
    uint x=i%w, y=i/w;
    float s=max(p0,1e-3f);
    int r=(int)ceil(3.0f*s); r=clamp(r,1,4);
    float acc=b0buf[i], wsum=1.0f;
    for(int k=1;k<=r;++k){
        float wk=tb_gw(k,s);
        int xl=max((int)x-k,0), xr=min((int)x+k,(int)w-1);
        acc+=wk*(b0buf[y*w+xl]+b0buf[y*w+xr]);
        wsum+=2.0f*wk;
    }
    b2buf[i]=acc/wsum;
}
[numthreads(256,1,1)]
void tb_gauss_v_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return;
    uint x=i%w, y=i/w;
    float s=max(p0,1e-3f);
    int r=(int)ceil(3.0f*s); r=clamp(r,1,4);
    float acc=b2buf[i], wsum=1.0f;
    for(int k=1;k<=r;++k){
        float wk=tb_gw(k,s);
        int yl=max((int)y-k,0), yr=min((int)y+k,(int)h-1);
        acc+=wk*(b2buf[yl*w+x]+b2buf[yr*w+x]);
        wsum+=2.0f*wk;
    }
    b1buf[i]=acc/wsum;
}
// TextureBoost 合成：y = max(base + (y-mid)*s1 + (mid-base)*s2, minval) 再与旧 y 混合 blend
// u0=y(读写), u1=mid, u2=base；p0=s1,p1=s2,p2=minval,p3=blend
[numthreads(256,1,1)]
void tb_compose_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return;
    float y=b0buf[i], mid=b1buf[i], base=b2buf[i];
    float nv=max(base+(y-mid)*p0+(mid-base)*p1, p2);
    b0buf[i]=nv*p3+y*(1.0f-p3);
}
// Grain 噪声生成（逐像素 stateless hash + Box-Muller）：out = mu + sqrt(mu)*z
// u0=通道平面(0..1)，写 u1=noisebuf；p0=sf, p1=cc, p2=seed, p3=sd
inline uint pl_hash(uint x){ x^=x>>16; x*=2146121005u; x^=x>>15; x*=2221713035u; x^=x>>16; return x; }
inline float pl_rand(uint seed){ return (float)(pl_hash(seed)&16777215u)/16777216.0f; }
[numthreads(256,1,1)]
void grain_noise_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return;
    float a=b0buf[i];
    uint sd=(uint)p2+i*747796405u+2891336453u;
    float u1=max(pl_rand(sd),1e-6f), u2=pl_rand(sd+1u);
    float z=sqrt(-2.0f*log(u1))*cos(6.2831853f*u2)*p3;
    float mu=max(a,0.0f)*p1;
    float m=mu+sqrt(mu)*z;
    float noise=m/max(p1,1e-5f)-a;
    b1buf[i]=noise*p0;
}

// ===== PCV 暗角 / 渐变（逐像素乘因子，参数从 u1 缓冲读）=====
// PCV 参数布局（float 数组，b1buf）：
// 0:ex 1:ey 2:ew 3:eh 4:oe_a 5:oe_b 6:oe1_a 7:oe1_b 8:oe2_a 9:oe2_b
// 10:ie_mul 11:ie1_mul 12:ie2_mul 13:sepmix 14:sep 15:super_ellipse 16:portrait
// 17:scale 18:fadeout_mul 19:x1 20:x2 21:y1 22:y2
inline float pl_normn(float a, float b, int n){
    if(n==2) return sqrt(a*a+b*b);
    if(n==4){float s=a*a; s*=s; float t=b*b; t*=t; return sqrt(sqrt(s+t));}
    if(n==6){ // 与 Rust creative_vig::normn 的 cbrt 近似保持一致（(a⁶+b⁶)^(1/3)，非数学的 1/6）
        float a3=a*a*a, b3=b*b*b;
        return pow(a3*a3+b3*b3, 1.0/3.0);
    }
    return pow(pow(abs(a),(float)n)+pow(abs(b),(float)n),1.0/(float)n);
}
[numthreads(256,1,1)]
void pcv_apply_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return; // n=像素数
    int x=(int)(i%w), y=(int)(i/w);
    float ex=b1buf[0],ey=b1buf[1],ew=b1buf[2],eh=b1buf[3];
    float oe_a=b1buf[4],oe_b=b1buf[5],oe1_a=b1buf[6],oe1_b=b1buf[7],oe2_a=b1buf[8],oe2_b=b1buf[9];
    float ie_mul=b1buf[10],ie1_mul=b1buf[11],ie2_mul=b1buf[12],sepmix=b1buf[13];
    int sep=(int)b1buf[14]; bool sup=b1buf[15]>0.5; bool portrait=b1buf[16]>0.5;
    float scale=b1buf[17],fade=b1buf[18];
    int x1=(int)b1buf[19],x2=(int)b1buf[20],y1=(int)b1buf[21],y2=(int)b1buf[22];
    float fo=1.0;
    if(x<x1||x>x2||y<y1||y>y2){
        int dx=x<x1?x1-x:x-x2; if(dx<0)dx=0;
        int dy=y<y1?y1-y:y-y2; if(dy<0)dy=0;
        fo=sqrt((float)(dx*dx+dy*dy))*fade;
        if(fo>=1.0)fo=1.0;
    }
    float a=abs((float)(x)-(float)ex-ew*0.5);
    float bb=abs((float)(y)-(float)ey-eh*0.5);
    if(portrait){float t=a;a=bb;bb=t;}
    float dist=pl_normn(a,bb,2);
    float sinv=dist==0?0:bb/dist, cosv=dist==0?1:a/dist;
    float dist_oe,dist_ie;
    if(sup){
        float d1=oe1_a*oe1_b/pl_normn(oe1_b*cosv,oe1_a*sinv,sep);
        float d2=oe2_a*oe2_b/pl_normn(oe2_b*cosv,oe2_a*sinv,sep+2);
        dist_oe=d1*(1-sepmix)+d2*sepmix;
        dist_ie=d1*ie1_mul*(1-sepmix)+d2*ie2_mul*sepmix;
    }else{
        float denom=sqrt(oe_b*cosv*oe_b*cosv+oe_a*sinv*oe_a*sinv);
        float d=oe_a*oe_b/max(denom,1e-8);
        dist_oe=d; dist_ie=ie_mul*d;
    }
    if(dist<=dist_ie)return; // 因子=1
    float val;
    if(dist>=dist_oe) val=scale;
    else{
        float t=(PI*0.5)*(dist-dist_ie)/max(dist_oe-dist_ie,1e-6);
        float shaped=scale<1.0? pow(cos(t),4) : 1.0-pow(sin(t),4);
        val=scale+shaped*(1.0-scale);
    }
    if(fo<1.0)val=fo+val*(1.0-fo);
    b0buf[i*3u]*=val; b0buf[i*3u+1u]*=val; b0buf[i*3u+2u]*=val;
}

// DRC 亮度重映射：把 L 场(u0)按"Y中位数/L中位数"缩放写回 u0。
// 先用 reduce 算中位数近似（用均值），结果放 u1[0]（1 元素），u2=Y平面。
// drc_scale_reduce: 每线程累加 L 和 Y，最后写局部和到 u1[tid]
[numthreads(256,1,1)]
void drc_scale_sum(uint3 tid:SV_DispatchThreadID){
    uint blk=tid.x; if((float)blk>=p3)return;
    uint base=blk*256u;
    float sl=0, sy=0;
    for(uint k=0;k<256u && base+k<n;++k){ sl+=b0buf[base+k]; sy+=b2buf[base+k]; }
    b1buf[blk]=sl; b3buf[blk]=sy;
}
// 写最终 scale = (sumY/sumL) 到 u4[0]
[numthreads(1,1,1)]
void drc_scale_final(uint3 tid:SV_DispatchThreadID){
    float sl=0,sy=0;
    for(uint i=0;i<(uint)n;++i){ sl+=b1buf[i]; sy+=b3buf[i]; }
    float s = sl>1e-6 ? sy/sl : 1.0f;
    b4buf[0]=clamp(s,0.25f,4.0f);
}
// drc_final 用 u5[0] 作为 scale（替代原 root const p0）
[numthreads(256,1,1)]
void drc_final_buf_main(uint3 tid:SV_DispatchThreadID){
    uint p=PX_ID(tid); if(p>=n)return;
    float Y=max(b1buf[p],1e-4f);
    float L=max(b2buf[p],1e-4f);
    float scale=b4buf[0];
    float l=max(L*(scale/Y),1e-4f);
    float s=1.f;
    if(l>1.f){
        b0buf[p*3u]=max(b0buf[p*3u]*l,b0buf[p*3u]);
        b0buf[p*3u+1u]=max(b0buf[p*3u+1u]*l,b0buf[p*3u+1u]);
        b0buf[p*3u+2u]=max(b0buf[p*3u+2u]*l,b0buf[p*3u+2u]);
    }else{
        b0buf[p*3u]*=l; b0buf[p*3u+1u]*=l; b0buf[p*3u+2u]*=l;
    }
}

[numthreads(256,1,1)]
void usm_apply_main(uint3 tid:SV_DispatchThreadID){
    uint i=PX_ID(tid); if(i>=n)return; // n = 像素数，每线程处理一个像素的 3 通道
    for(uint c=0;c<3u;++c){
        float orig=b0buf[i*3u+c], blur=b1buf[i*3u+c];
        b0buf[i*3u+c]=max(orig+p0*(orig-blur),0.0);
    }
}

// ToneCurve：65³ 四面体插值 3D LUT。u0=rgb(in/out), u1=LUT(65*65*65*3)。
// 常量：n=像素数, p0=LUT_MAX(1.2), p1=N-1(64)。布局 i=((bi*N+gi)*N+ri)*3。
float3 lut3(uint ri, uint gi, uint bi) {
    uint N = (uint)p1 + 1u;
    uint idx = ((bi * N + gi) * N + ri) * 3u;
    return float3(b1buf[idx], b1buf[idx+1u], b1buf[idx+2u]);
}
[numthreads(256, 1, 1)]
void tone_curve_3dlut_main(uint3 tid : SV_DispatchThreadID) {
    uint p = PX_ID(tid); if (p >= n) return;
    float N1 = p1;
    float fr = clamp(b0buf[p*3u]   / p0 * N1, 0.0, N1);
    float fg = clamp(b0buf[p*3u+1u] / p0 * N1, 0.0, N1);
    float fb = clamp(b0buf[p*3u+2u] / p0 * N1, 0.0, N1);
    uint r0 = (uint)floor(fr), g0 = (uint)floor(fg), b0 = (uint)floor(fb);
    uint r1 = min(r0+1u,(uint)N1), g1 = min(g0+1u,(uint)N1), b1 = min(b0+1u,(uint)N1);
    float dr = fr-r0, dg = fg-g0, db = fb-b0;
    float3 acc = 0;
    if (dr>=dg && dg>=db)
        acc = lut3(r0,g0,b0)*(1-dr)+lut3(r1,g0,b0)*(dr-dg)+lut3(r1,g1,b0)*(dg-db)+lut3(r1,g1,b1)*db;
    else if (dg>dr && dg>=db) {
        if (dr>=db) acc = lut3(r0,g0,b0)*(1-dg)+lut3(r0,g1,b0)*(dg-dr)+lut3(r1,g1,b0)*(dr-db)+lut3(r1,g1,b1)*db;
        else        acc = lut3(r0,g0,b0)*(1-dg)+lut3(r0,g1,b0)*(dg-db)+lut3(r0,g1,b1)*(db-dr)+lut3(r1,g1,b1)*dr;
    } else if (db>=dr && dr>dg)
        acc = lut3(r0,g0,b0)*(1-db)+lut3(r0,g0,b1)*(db-dr)+lut3(r1,g0,b1)*(dr-dg)+lut3(r1,g1,b1)*dg;
    else if (db>=dg && dg>dr)
        acc = lut3(r0,g0,b0)*(1-db)+lut3(r0,g0,b1)*(db-dg)+lut3(r0,g1,b1)*(dg-dr)+lut3(r1,g1,b1)*dr;
    else if (dr>=db && db>dg)
        acc = lut3(r0,g0,b0)*(1-dr)+lut3(r1,g0,b0)*(dr-db)+lut3(r1,g0,b1)*(db-dg)+lut3(r1,g1,b1)*dg;
    else
        acc = lut3(r0,g0,b0)*(1-db)+lut3(r0,g0,b1)*(db-dg)+lut3(r0,g1,b1)*(dg-dr)+lut3(r1,g1,b1)*dr;
    b0buf[p*3u]=acc.r; b0buf[p*3u+1u]=acc.g; b0buf[p*3u+2u]=acc.b;
}

// LogEncoding 每像素 apply（stage_ops.cpp:2740-2747）。
// u0=rgb(in/out), u1=Y平面(guide，reg>0时), p0..p5 + f0..f3 传标量参数。
// 参数：p0=gray, p1=shadows_range, p2=dynamic_range, p3=linbase,
//       f0=noise, f1=hlcompr_factor, f2=compr_t, f3=compr_s; f4=compr_p, f5=blend, f6=has_hlcompr, f7=has_linbase
inline float lg_compr(float x, float t, float s, float p, float factor) {
    if (x < t) return x;
    float n = (x - t) / s;
    float d = pow(1.0 + pow((x - t) / s, p), 1.0 / p);
    float res = t + s * n / d;
    if (factor < 0.1) { float w = factor * 10.0; res = w * res + (1.0 - w) * x; }
    return res;
}
inline float lg_apply(float x, float gray, float shadows, float dr, float linbase,
                      float noise, float hlt, float hls, float hlp, float hlf,
                      float has_hl, float has_lb) {
    x = max(x, noise);
    x = max(x / gray, noise);
    if (has_hl > 0.5) x = lg_compr(x, hlt, hls, hlp, hlf);
    x = max((log(x) / 0.69314718056 - shadows) / dr, noise);
    if (has_lb > 0.5) x = (pow(linbase, x) - 1.0) / (linbase - 1.0);
    return x;
}
// reg=0：m=log_norm(rgb)，f=apply(m)/m，rgb*=f
[numthreads(256, 1, 1)]
void log_enc_reg0_main(uint3 tid : SV_DispatchThreadID) {
    uint p = PX_ID(tid); if (p >= n) return;
    // 工作缓冲是 0..1（等价 C++ 的 plane/65535）。
    float r = b0buf[p*3u], g = b0buf[p*3u+1u], b = b0buf[p*3u+2u];
    // power_norm（对 0..1 域，与 C++ 对 plane/65535 同口径）
    float ar=abs(r), ag=abs(g), ab=abs(b);
    float d = ar*ar+ag*ag+ab*ab;
    float pn = (ar*ar*ar+ag*ag*ag+ab*ab*ab)/max(d,1e-12);
    float m = min(3.4e35, pn/2.0 + (r*p0+g*p1+b*p2)/2.0); // p0..p2=lum 系数
    if (m > p5) { // p5=noise
        float f = lg_apply(m, f0, f1, f2, f3, p5, f4, f5, f6, f7, f8, f9) / m;
        b0buf[p*3u]=r*f; b0buf[p*3u+1u]=g*f; b0buf[p*3u+2u]=b*f;
    }
}

// xlin2log / xlog2lin（stage_ops.cpp:83-90），p0=base
[numthreads(256, 1, 1)]
void xlin2log_main(uint3 tid : SV_DispatchThreadID) {
    uint i = PX_ID(tid); if (i >= n) return;
    float x = max(b0buf[i], 0.0);
    b1buf[i] = log(x * (p0 - 1.0) + 1.0) / log(p0);
}
[numthreads(256, 1, 1)]
void xlog2lin_main(uint3 tid : SV_DispatchThreadID) {
    uint i = PX_ID(tid); if (i >= n) return;
    float x = max(b0buf[i], 0.0);
    b1buf[i] = (pow(p0, x) - 1.0) / (p0 - 1.0);
}
// posterize：Y2=原值(b1), Y=exp2(round(log2(Y)*5)/5)(b2)
[numthreads(256, 1, 1)]
void posterize_main(uint3 tid : SV_DispatchThreadID) {
    uint i = PX_ID(tid); if (i >= n) return;
    float y = b0buf[i];
    float l = clamp(log2(max(y, 1e-9)), -16.0, 6.0);
    float ll = round(l * 5.0) / 5.0;
    b1buf[i] = y;
    b2buf[i] = pow(2.0, ll);
}

// 泛型逐元素 a*b / a/(b+eps) / a-b*b / c-a*b 等（guided filter 步）
// op: 0=MUL(a*b→o) 1=DIVEPS(a/(b+eps)→o) 2=SUBMUL(c-a*b→o)
[numthreads(256, 1, 1)]
void elem_main(uint3 tid : SV_DispatchThreadID) {
    uint i = PX_ID(tid); if (i >= n) return;
    float a = b0buf[i], b = b1buf[i], c = b2buf[i];
    uint op = (uint)p0;
    float r;
    if (op == 0u) r = a * b;
    else if (op == 1u) r = a / (b + epsilon);
    else if (op == 2u) r = c - a * b;
    else r = a + b;
    b3buf[i] = r;
}

// ===== 显存接力辅助 kernel（Chain 化剩余算子）=====
// 交错 RGB(u0) → R(u1)/G(u2)/B(u3) 三平面。n=像素数。
[numthreads(256, 1, 1)]
void rgb_split_main(uint3 tid : SV_DispatchThreadID) {
    uint i = PX_ID(tid); if (i >= n) return;
    b1buf[i] = b0buf[i*3u];
    b2buf[i] = b0buf[i*3u+1u];
    b3buf[i] = b0buf[i*3u+2u];
}
// R(u1)/G(u2)/B(u3) 三平面 → 交错 RGB(u0)。n=像素数。
[numthreads(256, 1, 1)]
void rgb_merge_main(uint3 tid : SV_DispatchThreadID) {
    uint i = PX_ID(tid); if (i >= n) return;
    b0buf[i*3u]   = b1buf[i];
    b0buf[i*3u+1u] = b2buf[i];
    b0buf[i*3u+2u] = b3buf[i];
}
// 交错 RGB 平面 u0 与 u1 按权重 lerp：out = u0*(1-p0) + u1*p0（写回 u0）。
// 用于 Denoise 亮度/色度混合。n=像素数。
[numthreads(256, 1, 1)]
void rgb_lerp_main(uint3 tid : SV_DispatchThreadID) {
    uint i = PX_ID(tid); if (i >= n) return;
    float w = p0;
    b0buf[i*3u]   = b0buf[i*3u]  *(1.0-w) + b1buf[i*3u]  *w;
    b0buf[i*3u+1u] = b0buf[i*3u+1u]*(1.0-w) + b1buf[i*3u+1u]*w;
    b0buf[i*3u+2u] = b0buf[i*3u+2u]*(1.0-w) + b1buf[i*3u+2u]*w;
}
// 单平面亮度 lerp：out = u0*(1-p0) + u1*p0（写回 u0）。n=像素数。
[numthreads(256, 1, 1)]
void plane_lerp_main(uint3 tid : SV_DispatchThreadID) {
    uint i = PX_ID(tid); if (i >= n) return;
    b0buf[i] = b0buf[i]*(1.0-p0) + b1buf[i]*p0;
}
// 单平面标量乘：u0 *= p0。n=元素数。
[numthreads(256, 1, 1)]
void plane_scale_main(uint3 tid : SV_DispatchThreadID) {
    uint i = PX_ID(tid); if (i >= n) return;
    b0buf[i] = b0buf[i]*p0;
}
// 交错 RGB(u0) → 交错 Yuv(u0 写回)。Y=Rec2020 行1。n=像素数。供 HSL 均衡器用
// （hsl_prep/apply 用逐像素交错 Yuv，区别于 rgb_to_yuv_main 的分离平面）。
// M18 矩阵在 u1（b1buf），区别于分离平面版放在 u4。
[numthreads(256, 1, 1)]
void rgb_to_yuv_i_main(uint3 tid : SV_DispatchThreadID) {
    uint i = PX_ID(tid); if (i >= n) return;
    float r=b0buf[i*3u], g=b0buf[i*3u+1u], b=b0buf[i*3u+2u];
    float Y=b1buf[3]*r+b1buf[4]*g+b1buf[5]*b;
    b0buf[i*3u]=Y; b0buf[i*3u+1u]=Y-b; b0buf[i*3u+2u]=r-Y;
}
// 交错 Yuv(u0) → 交错 RGB(u0 写回)。n=像素数。M18 矩阵在 u1。
[numthreads(256, 1, 1)]
void yuv_i_to_rgb_main(uint3 tid : SV_DispatchThreadID) {
    uint i = PX_ID(tid); if (i >= n) return;
    float Y=b0buf[i*3u], u=b0buf[i*3u+1u], v=b0buf[i*3u+2u];
    float b=Y-u, r=v+Y;
    float g=(Y-r*b1buf[3]-b*b1buf[5])/b1buf[4];
    b0buf[i*3u]=r; b0buf[i*3u+1u]=g; b0buf[i*3u+2u]=b;
}
