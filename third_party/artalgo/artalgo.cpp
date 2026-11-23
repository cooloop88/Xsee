// ART 1.26.11 算法自包含移植 —— 逐行照抄 ART 源码，不依赖外部库。
// 出处（行号基于 ART-1.26.11）：
//   linalgebra.h            Mat33/Vec3/inverse/diagonal/dot_product
//   iccmatrices.h           xyz_rec2020/rec2020_xyz/xyz_sRGB/sRGB_xyz
//   color.cc:38-78          XYZ_D50_to_D65 / XYZ_D65_to_D50 / PQ / PQ_inv
//   color.cc:892-918,1034   computeXYZ2Lab(Y) / XYZ2Lab（内联去 LUT）
//   color.cc:294-303        lab2lch01
//   color.cc:1121-1160      filmlike_clip
//   color.cc:1175-1218      xyz2jzazbz / jzazbz2xyz
//   color.cc:691,735,1162   rgbxyz / xyz2rgb / yuv2hsl / hsl2yuv
//   color.h:874-923         rgb2jzczhz / jzczhz2rgb 包装
//   rawimagesource.cc:535   apply_cat
//   curves.cc:921-1111      NeutralToneCurve::ApplyState + BatchApply

#include "artalgo.h"
#include <math.h>

namespace {

inline float amax(float a,float b){return a>b?a:b;}
inline float amin(float a,float b){return a<b?a:b;}

#define SQR(x) ((x)*(x))
inline float LIM01(float x) { return x < 0.f ? 0.f : (x > 1.f ? 1.f : x); }
constexpr float RT_PI_F = 3.1415927f;
constexpr float RT_PI_F_180 = RT_PI_F / 180.f;

struct V3 { float v[3]; V3(){} V3(float a,float b,float c){v[0]=a;v[1]=b;v[2]=c;}
            float operator[](int i)const{return v[i];} float& operator[](int i){return v[i];} };
struct M3 { float m[3][3]; float* operator[](int i){return m[i];} const float* operator[](int i)const{return m[i];} };
inline V3 dot(const M3&a,const V3&b){V3 r;for(int i=0;i<3;i++)r[i]=a[i][0]*b[0]+a[i][1]*b[1]+a[i][2]*b[2];return r;}
inline M3 dot(const M3&a,const M3&b){M3 r;for(int i=0;i<3;i++)for(int j=0;j<3;j++)r[i][j]=a[i][0]*b[0][j]+a[i][1]*b[1][j]+a[i][2]*b[2][j];return r;}
inline M3 diagonal(float a,float b,float c){M3 r={{{0,0,0},{0,0,0},{0,0,0}}};r[0][0]=a;r[1][1]=b;r[2][2]=c;return r;}
inline M3 inverse(const M3&a){
    M3 r; float det=a[0][0]*(a[1][1]*a[2][2]-a[1][2]*a[2][1])
        -a[0][1]*(a[1][0]*a[2][2]-a[1][2]*a[2][0])+a[0][2]*(a[1][0]*a[2][1]-a[1][1]*a[2][0]);
    if(fabsf(det)<1e-10f)return diagonal(1,1,1); float d=1.f/det;
    r[0][0]=(a[1][1]*a[2][2]-a[1][2]*a[2][1])*d; r[0][1]=(a[0][2]*a[2][1]-a[0][1]*a[2][2])*d; r[0][2]=(a[0][1]*a[1][2]-a[0][2]*a[1][1])*d;
    r[1][0]=(a[1][2]*a[2][0]-a[1][0]*a[2][2])*d; r[1][1]=(a[0][0]*a[2][2]-a[0][2]*a[2][0])*d; r[1][2]=(a[0][2]*a[1][0]-a[0][0]*a[1][2])*d;
    r[2][0]=(a[1][0]*a[2][1]-a[1][1]*a[2][0])*d; r[2][1]=(a[0][1]*a[2][0]-a[0][0]*a[2][1])*d; r[2][2]=(a[0][0]*a[1][1]-a[0][1]*a[1][0])*d;
    return r;
}

// iccmatrices.h 常量表
static const M3 M_XYZ_REC2020={{{0.6734241f,0.1656411f,0.1251286f},{0.2790177f,0.6753402f,0.0456377f},{-0.0019300f,0.0299784f,0.7973330f}}};
static const M3 M_REC2020_XYZ={{{1.6473376f,-0.3935675f,-0.2359961f},{-0.6826036f,1.6475887f,0.0128190f},{0.0296524f,-0.0628993f,1.2531279f}}};
// ART 输出 profile 是 RTv2_sRGB，不是标准 sRGB：用它的 ICC matrix (RTv2_OM,
// iccstore.cc:1259) 替代 iccmatrices.h 的 xyz_sRGB。Rust 侧 art.rs RTv2_OM / inv3 同值，
// 保证 neutral_state 的 to_out/to_work 与 rec2020_to_srgb 用同一个输出矩阵。
static const M3 M_XYZ_SRGB={{{0.43603516f,0.38511658f,0.14305115f},{0.22248840f,0.71690369f,0.06060791f},{0.01391602f,0.09706116f,0.71391296f}}};
static const M3 M_SRGB_XYZ={{{3.13427431f,-1.61727402f,-0.49073480f},{-0.97879557f,1.91616160f,0.03345405f},{0.07197855f,-0.22898989f,1.40574837f}}};

// color.cc:38-78
inline void XYZ_D50_to_D65(float&X,float&Y,float&Z){static const M3 M={{{0.9555766f,-0.0230393f,0.0631636f},{-0.0282895f,1.0099416f,0.0210077f},{0.0122982f,-0.0204830f,1.3299098f}}};V3 r=dot(M,V3(X,Y,Z));X=r[0];Y=r[1];Z=r[2];}
inline void XYZ_D65_to_D50(float&X,float&Y,float&Z){static const M3 M={{{1.0478112f,0.0228866f,-0.0501270f},{0.0295424f,0.9904844f,-0.0170491f},{-0.0092345f,0.0150436f,0.7521316f}}};V3 r=dot(M,V3(X,Y,Z));X=r[0];Y=r[1];Z=r[2];}
inline float PQ(float X){X=amax(X,1e-10f);const float XX=powf(X*1e-4f,0.1593017578125f);return powf((0.8359375f+18.8515625f*XX)/(1.f+18.6875f*XX),134.034375f);}
inline float PQ_inv(float X){X=amax(X,1e-10f);const float XX=powf(X,7.460772656268214e-03f);return 1e4f*powf((0.8359375f-XX)/(18.6875f*XX-18.8515625f),6.277394636015326f);}

// color.cc:1175-1218
inline void xyz2jzazbz(float X,float Y,float Z,float&Jz,float&az,float&bz){
    XYZ_D50_to_D65(X,Y,Z);
    float Lp=PQ(0.674207838f*X+0.382799340f*Y-0.047570458f*Z);
    float Mp=PQ(0.149284160f*X+0.739628340f*Y+0.083327300f*Z);
    float Sp=PQ(0.070941080f*X+0.174768000f*Y+0.670970020f*Z);
    float Iz=0.5f*(Lp+Mp);
    az=3.524000f*Lp-4.066708f*Mp+0.542708f*Sp;
    bz=0.199076f*Lp+1.096799f*Mp-1.295875f*Sp;
    Jz=(0.44f*Iz)/(1.f-0.56f*Iz)-1.6295499532821566e-11f;
}
inline void jzazbz2xyz(float Jz,float az,float bz,float&X,float&Y,float&Z){
    Jz=Jz+1.6295499532821566e-11f;
    float Iz=Jz/(0.44f+0.56f*Jz);
    float L=PQ_inv(Iz+1.386050432715393e-1f*az+5.804731615611869e-2f*bz);
    float M=PQ_inv(Iz-1.386050432715393e-1f*az-5.804731615611891e-2f*bz);
    float S=PQ_inv(Iz-9.601924202631895e-2f*az-8.118918960560390e-1f*bz);
    X=+1.661373055774069e+00f*L-9.145230923250668e-01f*M+2.313620767186147e-01f*S;
    Y=-3.250758740427037e-01f*L+1.571847038366936e+00f*M-2.182538318672940e-01f*S;
    Z=-9.098281098284756e-02f*L-3.127282905230740e-01f*M+1.522766561305260e+00f*S;
    XYZ_D65_to_D50(X,Y,Z);
}

// color.cc:691,735,1162-1173
inline void rgbxyz(float r,float g,float b,float&x,float&y,float&z,const M3&ws){
    x=ws[0][0]*r+ws[0][1]*g+ws[0][2]*b; y=ws[1][0]*r+ws[1][1]*g+ws[1][2]*b; z=ws[2][0]*r+ws[2][1]*g+ws[2][2]*b;
}
inline void xyz2rgb(float x,float y,float z,float&r,float&g,float&b,const M3&iws){
    r=iws[0][0]*x+iws[0][1]*y+iws[0][2]*z; g=iws[1][0]*x+iws[1][1]*y+iws[1][2]*z; b=iws[2][0]*x+iws[2][1]*y+iws[2][2]*z;
}
inline void yuv2hsl(float u,float v,float&h,float&s){s=sqrtf(u*u+v*v);h=atan2f(u,v);}
inline void hsl2yuv(float h,float s,float&u,float&v){u=s*sinf(h);v=s*cosf(h);}

// color.h:879-923
inline void rgb2jzczhz(float R,float G,float B,float&Jz,float&cz,float&hz,const M3&ws){
    float x,y,z;rgbxyz(R,G,B,x,y,z,ws);float az,bz;xyz2jzazbz(x,y,z,Jz,az,bz);yuv2hsl(bz,az,hz,cz);
}
inline void jzczhz2rgb(float Jz,float cz,float hz,float&R,float&G,float&B,const M3&iws){
    float az,bz;hsl2yuv(hz,cz,bz,az);float x,y,z;jzazbz2xyz(Jz,az,bz,x,y,z);xyz2rgb(x,y,z,R,G,B,iws);
}

// color.cc:1121-1160
inline void filmlike_clip_tone(float*r,float*g,float*b,float L){
    float r_=*r>L?L:*r, b_=*b>L?L:*b; float g_=b_+((r_-b_)*(*g-*b)/(*r-*b)); *r=r_;*g=g_;*b=b_;
}
inline void filmlike_clip(float*r,float*g,float*b,float Lmax){
    const float L=Lmax;
    if(*r>=*g){ if(*g>*b)filmlike_clip_tone(r,g,b,L); else if(*b>*r)filmlike_clip_tone(b,r,g,L); else if(*b>*g)filmlike_clip_tone(r,b,g,L); else {*r=*r>L?L:*r;*g=*g>L?L:*g;*b=*g;} }
    else { if(*r>=*b)filmlike_clip_tone(g,r,b,L); else if(*b>*g)filmlike_clip_tone(b,g,r,L); else filmlike_clip_tone(g,b,r,L); }
}

// apply_cat 的 Lab/luminance（color.h:138,542；color.cc:1034,892-918,294-303）
inline float rgbLuminance(float r,float g,float b,const M3&ws){return r*ws[1][0]+g*ws[1][1]+b*ws[1][2];}
inline void labf(float f,float&out){
    const float kappa=24389.f/27.f, eps=65535.f*(216.f/24389.f);
    if(isnan(f)){out=f;return;}
    if(f<0.f)out=327.68f*((kappa*f/65535.f+16.f)/116.f);
    else if(f>65535.f)out=327.68f*cbrtf(f/65535.f);
    else if(f<=eps)out=327.68f*((kappa*f/65535.f+16.f)/116.f);
    else out=327.68f*cbrtf(f/65535.f);
}
inline void labfy(float f,float&out){
    const float kappa=24389.f/27.f, eps=65535.f*(216.f/24389.f);
    if(isnan(f)){out=f;return;}
    if(f<0.f)out=327.68f*(kappa*f/65535.f);
    else if(f>65535.f)out=327.68f*(116.f*cbrtf(f/65535.f)-16.f);
    else if(f<=eps)out=327.68f*(kappa*f/65535.f);
    else out=327.68f*(116.f*cbrtf(f/65535.f)-16.f);
}
inline void rgb2lab(float R,float G,float B,float&l,float&a,float&b,const M3&ws){
    float x,y,z;rgbxyz(R,G,B,x,y,z,ws);x/=0.9642f;z/=0.8249f;
    float fx,fy,fz;labf(x,fx);labf(y,fy);labf(z,fz);labfy(y,l);a=500.f*(fx-fy);b=200.f*(fy-fz);
}
inline void lab2lch01(float L,float a,float b,float&l,float&c,float&h){
    l=L/100.f;c=sqrtf(a*a+b*b)/100.f;h=atan2f(b,a);if(h<0.f)h+=2.f*RT_PI_F;h/=(2.f*RT_PI_F);
}

static const M3 M_BRADFORD={{{0.8951f,0.2664f,-0.1614f},{-0.7502f,1.7135f,0.0367f},{0.0389f,-0.0685f,1.0296f}}};
static const M3 M_CAT16={{{0.401288f,0.650173f,-0.051461f},{-0.250268f,1.204414f,0.045854f},{-0.002079f,0.048952f,0.953127f}}};

struct CatCtx { M3 fullconv; const M3* ws; };

} // namespace

// ---------------------------------------------------------------- C ABI

extern "C" void* artalgo_cat_create(const float* xyz_cam_v, const float* src_w_v, int use_cat16){
    M3 xyz_cam; for(int i=0;i<3;i++)for(int j=0;j<3;j++)xyz_cam[i][j]=xyz_cam_v[i*3+j];
    V3 src_w(src_w_v[0],src_w_v[1],src_w_v[2]);
    const M3&ws=M_XYZ_REC2020; M3 iws=M_REC2020_XYZ; const M3&cat=use_cat16?M_CAT16:M_BRADFORD;
    M3 ws2lms=dot(cat,ws), lms2ws=inverse(ws2lms);
    M3 cam2ws=dot(iws,xyz_cam), ws2cam=inverse(cam2ws);
    M3 wbmul=dot(cam2ws,dot(diagonal(src_w[0],src_w[1],src_w[2]),ws2cam));
    V3 sw=dot(cat,dot(xyz_cam,src_w)); V3 dst=dot(cat,dot(ws,V3(1,1,1)));
    float lm=dst[0]/sw[0],mm=dst[1]/sw[1],sm=dst[2]/sw[2];
    M3 conv=dot(ws2lms,wbmul);
    CatCtx*c=new CatCtx; c->fullconv=dot(lms2ws,dot(diagonal(lm,mm,sm),conv)); c->ws=&M_XYZ_REC2020; return c;
}
extern "C" void artalgo_cat_destroy(void*ctx){delete (CatCtx*)ctx;}

extern "C" void artalgo_cat_apply(float*rgb,void*ctx){
    CatCtx*c=(CatCtx*)ctx; const M3&ws=*c->ws;
    float in[3]={rgb[0],rgb[1],rgb[2]};
    float m=rgbLuminance(in[0],in[1],in[2],ws);
    V3 out=dot(c->fullconv,V3(in[0],in[1],in[2]));
    float m2=rgbLuminance(out[0],out[1],out[2],ws);
    if(m>1.f/65535.f && m2>1.f/65535.f){float f=m/m2;out[0]*=f;out[1]*=f;out[2]*=f;}
    rgb[0]=out[0];rgb[1]=out[1];rgb[2]=out[2];
}

extern "C" void artalgo_neutral_state(float*ws_o,float*iws_o,float*to_out_o,float*to_work_o,
        float*rhue,float*bhue,float*yhue,float*rrange,float*brange,float*yrange){
    M3 ws=M_XYZ_REC2020, iws=M_REC2020_XYZ;
    M3 om=M_XYZ_SRGB, iom=M_SRGB_XYZ;
    M3 to_out=dot(iom,ws), to_work=dot(iws,om);
    for(int i=0;i<3;i++)for(int j=0;j<3;j++){
        ws_o[i*3+j]=ws[i][j]; iws_o[i*3+j]=iws[i][j];
        to_out_o[i*3+j]=to_out[i][j]; to_work_o[i*3+j]=to_work[i][j];
    }
    float j,c;
    rgb2jzczhz(1,0,0,j,c,*rhue,ws);
    rgb2jzczhz(0,0,1,j,c,*bhue,ws);
    rgb2jzczhz(1,1,0,j,c,*yhue,ws);
    float ohue; rgb2jzczhz(1,0.5f,0,j,c,ohue,ws);
    *yrange=fabsf(ohue-*yhue)*0.8f;
    *rrange=fabsf(ohue-*rhue);
    *brange=*rrange;
}

extern "C" void artalgo_neutral(float*rgb,const float*curve_lut,
        const float*to_out_v,const float*to_work_v,const float*iws_v,
        float rhue,float bhue,float yhue,float rrange,float brange,float yrange){
    // 严格按 ART curves.cc:1014-1110 NeutralToneCurve::BatchApply：
    // 输入 rgb 为 0..65535（调用方 *65535），内部统一归一到 0..1 域运算，末尾乘回。
    // 之前本函数漏了入口归一，全程在 0..65535 域算，LUT 索引溢出→全黑/崩溃。
    M3 to_out,to_work,iws,ws=M_XYZ_REC2020;
    for(int i=0;i<3;i++)for(int j=0;j<3;j++){to_out[i][j]=to_out_v[i*3+j];to_work[i][j]=to_work_v[i*3+j];iws[i][j]=iws_v[i*3+j];}
    static const float dl[3]={1.1f,1.2f,1.5f}, th[3]={0.85f,0.75f,0.95f};
    auto scale=[](float l,float t){return (1.f-t)/sqrtf(l-1.f);};
    const float s[3]={scale(dl[0],th[0]),scale(dl[1],th[1]),scale(dl[2],th[2])};
    auto compr=[&](float x,int i){return s[i]*sqrtf(x-th[i]+SQR(s[i])/4.f)-s[i]*sqrtf(SQR(s[i])/4.f)+th[i];};
    auto gauss=[](float x,float b,float c){return expf(-SQR(x-b)/(2.f*SQR(c)));};

    // ART: rgb[j] = max(in[j]/65535, 0) —— 0..1 域
    float r=amax(rgb[0]/65535.f,0.f), g=amax(rgb[1]/65535.f,0.f), b=amax(rgb[2]/65535.f,0.f);
    float jz,cz,hue;rgb2jzczhz(r,g,b,jz,cz,hue,ws);
    float ilum=jz, iy=(r+g+b)/3.f;
    V3 rv=dot(to_out,V3(r,g,b));r=rv[0];g=rv[1];b=rv[2];
    float ac=amax(r,amax(g,b)),aac=fabsf(ac);
    float d[3]={0,0,0};if(ac!=0.f){d[0]=(ac-r)/aac;d[1]=(ac-g)/aac;d[2]=(ac-b)/aac;}
    float cd[3]={d[0]<th[0]?d[0]:compr(d[0],0),d[1]<th[1]?d[1]:compr(d[1],1),d[2]<th[2]?d[2]:compr(d[2],2)};
    r=ac-cd[0]*aac;g=ac-cd[1]*aac;b=ac-cd[2]*aac;
    rv=dot(to_work,V3(r,g,b));r=rv[0];g=rv[1];b=rv[2];
    float oy=(r+g+b)/3.f;
    if(oy>0.f){float f=iy/oy;r*=f;g*=f;b*=f;filmlike_clip(&r,&g,&b,65535.f);} // ART Lmax=whitept，0..1 域不触发
    // ART curves::setLutVal: nt=rgb*65535（rgb∈0..1 → nt∈0..65535），
    // val=lut[nt]（值域 0..65535），再 nt/65535 回到 0..1。带线性插值 + 安全 clamp。
    auto lut=[&](float v){
        float nt=v*65535.f;
        if(!(nt>0.f)) return 0.f;             // NaN 或 <=0
        if(nt>=65535.f) return curve_lut[65535]/65535.f;
        int idx=(int)nt;                       // 0..65534，安全
        float d=nt-(float)idx;
        float a=curve_lut[idx]/65535.f;
        float b=curve_lut[idx+1]/65535.f;
        return a+(b-a)*d;                      // 线性插值
    };
    r=lut(r);g=lut(g);b=lut(b);
    float jz2,cz2,h2;rgb2jzczhz(r,g,b,jz2,cz2,h2,ws);
    float hue2=hue;
    float hs=15.f*RT_PI_F_180*gauss(hue,rhue,rrange)-5.f*RT_PI_F_180*gauss(hue,bhue,brange);
    hs*=LIM01((r+g+b)/3.f);hue2+=hs;
    float sat=cz2,olum=jz2;
    float ccf=ilum>1e-5f?(1.f-(LIM01((olum/ilum)-1.f)*0.2f)):1.f;
    ccf=LIM01(ccf+0.5f*gauss(hue2,yhue,yrange));sat*=ccf;
    jzczhz2rgb(jz2,sat,hue2,r,g,b,iws);
    // ART: rc = LIM(rgb*65535, 0, whitept) —— 回 0..65535
    rgb[0]=amax(r*65535.f,0.f);rgb[1]=amax(g*65535.f,0.f);rgb[2]=amax(b*65535.f,0.f);
}

extern "C" void artalgo_expcomp(float*rgb,float exp_comp,float black){
    float scale=powf(2.f,exp_comp);
    for(int i=0;i<3;i++)rgb[i]=amax(rgb[i]*scale-black,0.f);
}

extern "C" unsigned char artalgo_srgb_encode(float linear){
    // ART color.h:692-694 gamma2：连续版 sRGB，阈值 0.003040/斜率 12.92310
    // （不是标准 sRGB 的 0.0031308/12.92）。sRGBGammaCurve=2.4。
    float c=LIM01(linear);
    float s=c<=0.003040f?12.92310f*c:1.055f*expf(logf(c)/2.4f)-0.055f;
    return (unsigned char)(LIM01(s)*255.f+0.5f);
}

extern "C" void artalgo_rec2020_to_srgb(float*rgb){
    V3 o=dot(M_SRGB_XYZ,dot(M_XYZ_REC2020,V3(rgb[0],rgb[1],rgb[2])));
    rgb[0]=o[0];rgb[1]=o[1];rgb[2]=o[2];
}
