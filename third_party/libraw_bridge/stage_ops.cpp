// ART 1.26.11 的 13 个 STAGE 处理模块逐行照搬进 C++ 桥接库（GPL-3.0+）。
//
// 来源（src/engine/）：
//   ipexposure.cc, ipchmixer.cc, iphsl.cc, iptoneequalizer.cc, ipsaturation.cc,
//   iplabadjustments.cc, iplocalcontrast.cc, ipsoftlight.cc, iprgbcurves.cc,
//   impulse_denoise.cc, PF_correct_RT.cc, ipgrain.cc, iplogenc.cc
// 为去掉 ART 依赖而内联的最小依赖实现来自：
//   color.cc/color.h（RGB<->XYZ<->Lab、RGB<->YUV、gamma 表、huelab_to_huehsv2）
//   diagonalcurves.cc / flatcurves.cc（DiagonalCurve / FlatCurve）
//   gauss.cc / rt_algo.cc（gaussianBlur / markImpulse）
//   guidedfilter.cc / rescale.h / sleef.h（guidedFilter / guidedFilterLog）
//   wavelet.h / cplx_wavelet_level.h / cplx_wavelet_filter_coeffs.h（小波分解）
//   rng.h / rt_algo.h / ipsmoothing.cc（add_noise：filmGrain 的 NOISE 区域核心）
//   iccmatrices.h / linalgebra.h（工作空间矩阵 / 3x3 矩阵求逆）
//
//  Copyright (c) 2004-2026 the RawTherapee developers
//  Copyright (c) 2018-2026 Alberto Griggio <alberto.griggio@gmail.com>
//  Copyright (c) 2008-2010 Emil Martinec <ejmartin@uchicago.edu>
//  Copyright (c) 2018 Aurelien Pierre (darktable tone equalizer)
//
//  ART is free software: you can redistribute it and/or modify it under the
//  terms of the GNU General Public License as published by the Free Software
//  Foundation, either version 3 of the License, or (at your option) any later
//  version.  ART is distributed in the hope that it will be useful, but
//  WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY
//  or FITNESS FOR A PARTICULAR PURPOSE.  See the GNU General Public License
//  for more details.
//
// 本桥接版本：
//   - MSVC /std:c++17；未定义 ART_SIMD / _OPENMP，只保留标量单线程代码路径。
//   - 全部 params->xxx 改为 extern "C" 函数参数；workingProfile 改为直接传
//     3x3 工作空间矩阵 ws / 逆矩阵 iws（sRGB D65 默认矩阵见 kDefaultWS）。
//   - Imagefloat 的 r()/g()/b()/setMode()/normalizeFloatTo* 改为 float** 平面
//     （Plane<T> 行指针风格）；RGB<->LAB<->YUV 转换由本文件内联实现，并提供
//     artalgo_rgb_to_lab / lab_to_rgb / rgb_to_yuv / yuv_to_rgb C ABI，调用方
//     也可自行预先转好域。
//   - 所有 GUI/IO 相关分支（pipetteBuffer/editWhatever、lcms show_colormap、
//     settings->verbose、StopWatch/BENCHFUN、ImageSource::getAutoLog 的图像加载）
//     均已剥离或以参数替代，算法计算步骤一条未删。
//   - localContrast 的 generateMasks 结果以 blend 数组参数传入；
//     filmGrain 的 guidedSmoothing 仅 NOISE 区域分支被触发，以参数化强度/
//     粒度调用内联 add_noise（FFTW 卷积改为等价的直接空间卷积）。

#include <algorithm>
#include <array>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <limits>
#include <memory>
#include <utility>
#include <vector>

namespace {

// ---------------------------------------------------------------------------
// rt_math.h / opthelper.h / sleef.h 对应的标量小工具
// ---------------------------------------------------------------------------
#define SQR(x) ((x) * (x))
#define MAXVALF 65535.f
#define CURVES_MIN_POLY_POINTS 1000

template <class A, class B>
inline typename std::common_type<A, B>::type mx(A a, B b) { return a > b ? a : b; }
template <class T> inline T mx(T a, T b, T c) { return mx(mx(a, b), c); }
template <class A, class B>
inline typename std::common_type<A, B>::type mn(A a, B b) { return a < b ? a : b; }
template <class T> inline T mn(T a, T b, T c) { return mn(mn(a, b), c); }
template <class T> inline T LIM(T a, T lo, T hi) { return std::max(lo, std::min(a, hi)); }
template <class T> inline T LIM01(T a) { return LIM(a, T(0), T(1)); }
template <class T> inline T SGN(T a) { return a < T(0) ? T(-1) : T(1); }
template <class T> inline T intp(T a, T b, T c) { return a * b + (T(1) - a) * c; }
#define CLIPD(a) ((a) < 0.0 ? 0.0 : ((a) > 1.0 ? 1.0 : (a)))

inline float pow_F(float a, float b) { return std::pow(a, b); }
inline float xexpf(float x) { return std::exp(x); }
inline float xlogf(float x) { return std::log(x); }
inline float xcbrtf(float x) { return std::cbrt(x); }
inline float xatan2f(float y, float x) { return std::atan2(y, x); }
inline float pow2f(float x) { return x * x; }

// sleef.h:1504-1514
inline float xlin2log(float x, float base)
{
    return xlogf(x * (base - 1.f) + 1.f) / xlogf(base);
}
inline float xlog2lin(float x, float base)
{
    return (pow_F(base, x) - 1.f) / (base - 1.f);
}

// ---------------------------------------------------------------------------
// Plane<T>：行连续的二维缓冲区，模拟 ART 的 array2D / float** 访问方式。
// ---------------------------------------------------------------------------
template <class T> struct Plane {
    int W = 0, H = 0;
    std::vector<T> buf;
    std::vector<T *> row;

    Plane() = default;
    Plane(int w, int h) { resize(w, h); }
    void resize(int w, int h)
    {
        W = w; H = h;
        buf.assign((size_t)w * (size_t)h, T(0));
        row.resize(h);
        for (int i = 0; i < h; ++i) row[i] = buf.data() + (size_t)i * (size_t)w;
    }
    // 直接引用外部 float** 的每一行（不拥有内存）
    void attachRows(T **rows, int w, int h)
    {
        W = w; H = h; buf.clear(); row.resize(h);
        for (int i = 0; i < h; ++i) row[i] = rows[i];
    }
    T *operator[](int i) { return row[i]; }
    const T *operator[](int i) const { return row[i]; }
    operator T **() { return row.data(); }
    operator const T *const *() const { return (const T *const *)row.data(); }
};

// ---------------------------------------------------------------------------
// LUTf / LUTu 最小实现（LUT.h）
// ---------------------------------------------------------------------------
struct LUTf {
    std::vector<float> data;
    bool valid = false;
    LUTf() = default;
    LUTf(int n, float v = 0.f) { resize(n, v); }
    void resize(int n, float v = 0.f) { data.assign((size_t)n, v); valid = true; }
    void reset() { data.clear(); valid = false; }
    void clear(float v = 0.f) { std::fill(data.begin(), data.end(), v); }
    operator bool() const { return valid; }
    float &operator[](float i)
    {
        int k = (int)i;
        if (k < 0) k = 0;
        if (k >= (int)data.size()) k = (int)data.size() - 1;
        return data[k];
    }
    float operator[](float i) const
    {
        int k = (int)i;
        if (k < 0) k = 0;
        if (k >= (int)data.size()) k = (int)data.size() - 1;
        return data[k];
    }
    float &operator[](int i) { return data[i]; }
    float operator[](int i) const { return data[i]; }
    void makeIdentity(float divisor = 1.f)
    {
        if (!valid) resize(65536);
        for (int i = 0; i < (int)data.size(); ++i) data[i] = (float)i / divisor;
    }
    LUTf &operator*=(float f)
    {
        for (auto &v : data) v *= f;
        return *this;
    }
};

struct LUTu {
    std::vector<unsigned int> data;
    LUTu() = default;
    LUTu(int n) { resize(n); }
    void resize(int n) { data.assign((size_t)n, 0u); }
    void clear() { std::fill(data.begin(), data.end(), 0u); }
    int getSize() const { return (int)data.size(); }
    unsigned int &operator[](int i) { return data[i]; }
    unsigned int operator[](int i) const { return data[i]; }
    LUTu &operator+=(const LUTu &o)
    {
        for (size_t i = 0; i < data.size(); ++i) data[i] += o.data[i];
        return *this;
    }
};

// ---------------------------------------------------------------------------
// Color 常量与 gamma 表（color.h / color.cc）
// ---------------------------------------------------------------------------
constexpr double kappa = 24389.0 / 27.0;
constexpr double kappaInv = 27.0 / 24389.0;
constexpr float epsilonExpInv3f = (float)(6.0 / 29.0);
constexpr float D50x = 0.9642f;
constexpr float D50z = 0.8249f;
constexpr double epskap = 8.0;
constexpr float c1By116 = 1.0f / 116.0f;
constexpr float c16By116 = 16.0f / 116.0f;
constexpr double sRGBGammaCurve = 2.4;

// color.h:685-718
inline double gamma2(double x)
{
    return x <= 0.003040 ? x * 12.92310 : 1.055 * std::exp(std::log(x) / sRGBGammaCurve) - 0.055;
}
inline double igamma2(double x)
{
    return x <= 0.039286 ? x / 12.92310 : std::exp(std::log((x + 0.055) / 1.055) * sRGBGammaCurve);
}

struct GammaTables {
    std::vector<float> g2, ig2;
    GammaTables()
    {
        g2.resize(65536);
        ig2.resize(65536);
        for (int i = 0; i < 65536; ++i) {
            g2[i] = (float)(65535.0 * gamma2(i / 65535.0));
            ig2[i] = (float)(65535.0 * igamma2(i / 65535.0));
        }
    }
    float gamma2curve(int i) const { return g2[LIM(i, 0, 65535)]; }
    float igammatab_srgb(float i) const { return ig2[LIM((int)i, 0, 65535)]; }
    float gamma_srgb(int i) const { return g2[LIM(i, 0, 65535)]; }
    float igamma_srgb(int i) const { return ig2[LIM(i, 0, 65535)]; }
};
const GammaTables &gammaTables()
{
    static const GammaTables t;
    return t;
}

// color.h:601-609
inline float f2xyz(float f)
{
    return (f > epsilonExpInv3f) ? f * f * f : (116.f * f - 16.f) * (float)kappaInv;
}

// color.cc:141-163 / 892-918（cachef / cachefy 直接计算，不用 LUT）
// 注意：阈值是 eps_max = 65535*216/24389 ≈ 580.4，不是 epsilonExpInv3。
constexpr float kEpsMax = (float)(MAXVALF * (216.0 / 24389.0));
inline float computeXYZ2Lab(float f)
{
    if (std::isnan(f)) return f;
    if (f < 0.f || f <= kEpsMax)
        return 327.68f * (float)((kappa * f / MAXVALF + 16.0) / 116.0);
    return 327.68f * xcbrtf(f / MAXVALF);
}
inline float computeXYZ2LabY(float f)
{
    if (std::isnan(f)) return f;
    if (f < 0.f || f <= kEpsMax) return 327.68f * (float)(kappa * f / MAXVALF);
    return 327.68f * (116.f * xcbrtf(f / MAXVALF) - 16.f);
}

// color.cc:1034-1049 / 857-868
inline void xyz2lab(float X, float Y, float Z, float &L, float &a, float &b)
{
    float x = X / D50x, z = Z / D50z, y = Y;
    float fx = computeXYZ2Lab(x), fy = computeXYZ2Lab(y), fz = computeXYZ2Lab(z);
    L = computeXYZ2LabY(y);
    a = 500.f * (fx - fy);
    b = 200.f * (fy - fz);
}
inline void lab2xyz(float L, float a, float b, float &x, float &y, float &z)
{
    float LL = L / 327.68f, aa = a / 327.68f, bb = b / 327.68f;
    float fy = c1By116 * LL + c16By116;
    float fx = 0.002f * aa + fy;
    float fz = fy - 0.005f * bb;
    x = 65535.f * f2xyz(fx) * D50x;
    z = 65535.f * f2xyz(fz) * D50z;
    y = (LL > (float)epskap) ? 65535.f * fy * fy * fy : 65535.f * LL / (float)kappa;
}

// 默认 sRGB D65 工作空间矩阵（iccmatrices.h:43-51）
struct Mat3 {
    float a[3][3];
    float *operator[](int i) { return a[i]; }
    const float *operator[](int i) const { return a[i]; }
};
const Mat3 kDefaultWS = {{{0.4124564f, 0.3575761f, 0.1804375f},
                          {0.2126729f, 0.7151522f, 0.0721750f},
                          {0.0193339f, 0.1191920f, 0.9503041f}}};
const Mat3 kDefaultIWS = {{{3.2404542f, -1.5371385f, -0.4985314f},
                           {-0.9692660f, 1.8760108f, 0.0415560f},
                           {0.0556434f, -0.2040259f, 1.0572252f}}};

inline float rgbLuminance(float r, float g, float b, const Mat3 &ws)
{
    return r * ws[1][0] + g * ws[1][1] + b * ws[1][2];
}
inline void rgbxyz(float r, float g, float b, float &x, float &y, float &z, const Mat3 &ws)
{
    x = ws[0][0] * r + ws[0][1] * g + ws[0][2] * b;
    y = ws[1][0] * r + ws[1][1] * g + ws[1][2] * b;
    z = ws[2][0] * r + ws[2][1] * g + ws[2][2] * b;
}
inline void xyz2rgb(float x, float y, float z, float &r, float &g, float &b, const Mat3 &iws)
{
    r = iws[0][0] * x + iws[0][1] * y + iws[0][2] * z;
    g = iws[1][0] * x + iws[1][1] * y + iws[1][2] * z;
    b = iws[2][0] * x + iws[2][1] * y + iws[2][2] * z;
}
inline void rgb2lab(float R, float G, float B, float &l, float &a, float &bb, const Mat3 &ws)
{
    float x, y, z;
    rgbxyz(R, G, B, x, y, z, ws);
    xyz2lab(x, y, z, l, a, bb);
}
inline void lab2rgb(float l, float a, float bb, float &R, float &G, float &B, const Mat3 &iws)
{
    float x, y, z;
    lab2xyz(l, a, bb, x, y, z);
    xyz2rgb(x, y, z, R, G, B, iws);
}
// color.h:622-638
inline void rgb2yuv(float r, float g, float b, float &Y, float &u, float &v, const Mat3 &ws)
{
    Y = rgbLuminance(r, g, b, ws);
    u = Y - b;
    v = r - Y;
}
inline void yuv2rgb(float Y, float u, float v, float &r, float &g, float &b, const Mat3 &ws)
{
    b = Y - u;
    r = v + Y;
    g = (Y - r * ws[1][0] - b * ws[1][2]) / ws[1][1];
}
// color.cc:1162-1173
inline void yuv2hsl(float u, float v, float &h, float &s)
{
    s = std::sqrt(SQR(u) + SQR(v));
    h = xatan2f(u, v);
}
inline void hsl2yuv(float h, float s, float &u, float &v)
{
    u = s * std::sin(h);
    v = s * std::cos(h);
}
// color.h:827-868
inline double huelab_to_huehsv2(float HH)
{
    double hr = 0.0;
    if (HH >= 0.f && HH < 0.6f) hr = 0.11666 * double(HH) + 0.93;
    else if (HH >= 0.6f && HH < 1.4f) hr = 0.1125 * double(HH) - 0.0675;
    else if (HH >= 1.4f && HH < 2.f) hr = 0.2666 * double(HH) - 0.2833;
    else if (HH >= 2.f && HH <= 3.14159f) hr = 0.1489 * double(HH) - 0.04785;
    else if (HH >= -3.1416f && HH < -2.8f) hr = 0.23419 * double(HH) + 1.1557;
    else if (HH >= -2.8f && HH < -2.3f) hr = 0.16 * double(HH) + 0.948;
    else if (HH >= -2.3f && HH < -0.9f) hr = 0.12143 * double(HH) + 0.85928;
    else if (HH >= -0.9f && HH < -0.1f) hr = 0.2125 * double(HH) + 0.94125;
    else if (HH >= -0.1f && HH < 0.f) hr = 0.1 * double(HH) + 0.93;
    if (hr < 0.0) hr += 1.0;
    else if (hr > 1.0) hr -= 1.0;
    return hr;
}

// ---------------------------------------------------------------------------
// DiagonalCurve / FlatCurve —— diagonalcurves.cc / flatcurves.cc / curves.h
// ---------------------------------------------------------------------------
// utils/curvetypes.h：注意本版本 DCT_NURBS = 3，DCT_Parametric = 2
enum DCType { DCT_Empty = -1, DCT_Linear = 0, DCT_Spline = 1,
              DCT_Parametric = 2, DCT_NURBS = 3, DCT_CatmullRom = 4 };
enum FCType { FCT_Empty = -1, FCT_Linear = 0, FCT_MinMaxCPoints = 1 };

// curves.h:92-160 —— parametric 曲线用的基本函数
inline double basel(double x, double m1, double m2)
{
    if (x == 0.0) return 0.0;
    double k = std::sqrt((m1 - 1.0) * (m1 - m2) * 0.5) / (1.0 - m2);
    double l = (m1 - m2) / (1.0 - m2) + k;
    double lx = std::log(x);
    return m2 * x + (1.0 - m2) * (2.0 - std::exp(k * lx)) * std::exp(l * lx);
}
inline double baseu(double x, double m1, double m2) { return 1.0 - basel(1.0 - x, m1, m2); }
inline double cupper(double x, double m, double hr)
{
    if (hr > 1.0) return baseu(x, m, 2.0 * (hr - 1.0) / m);
    double x1 = (1.0 - hr) / m, x2 = x1 + hr;
    if (x >= x2) return 1.0;
    if (x < x1) return x * m;
    return 1.0 - hr + hr * baseu((x - x1) / hr, m, 0);
}
inline double clower(double x, double m, double sr) { return 1.0 - cupper(1.0 - x, m, sr); }
inline double p00(double x, double prot) { return clower(x, 2.0, prot); }
inline double p11(double x, double prot) { return cupper(x, 2.0, prot); }
inline double p01(double x, double prot)
{
    return x <= 0.5 ? clower(x * 2.0, 2.0, prot) * 0.5
                    : 0.5 + cupper((x - 0.5) * 2.0, 2.0, prot) * 0.5;
}
inline double p10(double x, double prot)
{
    return x <= 0.5 ? cupper(x * 2.0, 2.0, prot) * 0.5
                    : 0.5 + clower((x - 0.5) * 2.0, 2.0, prot) * 0.5;
}
inline double pfull(double x, double prot, double sh, double hl)
{
    return (1 - sh) * (1 - hl) * p00(x, prot) + sh * hl * p11(x, prot) +
           (1 - sh) * hl * p01(x, prot) + sh * (1 - hl) * p10(x, prot);
}

// curves.cc:101-186 —— 折线 / hash / 差分（DiagonalCurve 与 FlatCurve 共用）
struct PolyCurveData {
    std::vector<double> poly_x, poly_y, dyByDx;
    struct Hash { int smallerValue = 0, higherValue = 0; };
    std::vector<Hash> hash;
    int hashSize = 1000;
    bool firstPointIncluded = false;
    double x1 = 0, y1 = 0, x2 = 0, y2 = 0, x3 = 0, y3 = 0, increment = 0;
    int nbr_points = 0;

    void AddPolygons()
    {
        if (firstPointIncluded) { poly_x.push_back(x1); poly_y.push_back(y1); }
        for (int k = 1; k < (nbr_points - 1); ++k) {
            double t = k * increment, t2 = t * t, tr = 1. - t, tr2 = tr * tr, tr2t = tr * 2 * t;
            poly_x.push_back(tr2 * x1 + tr2t * x2 + t2 * x3);
            poly_y.push_back(tr2 * y1 + tr2t * y2 + t2 * y3);
        }
        poly_x.push_back(x3);
        poly_y.push_back(y3);
    }
    void fillDyByDx()
    {
        dyByDx.resize(poly_x.size() - 1);
        for (size_t i = 0; i + 1 < poly_x.size(); ++i)
            dyByDx[i] = (poly_y[i + 1] - poly_y[i]) / (poly_x[i + 1] - poly_x[i]);
    }
    void fillHash()
    {
        hash.resize(hashSize + 2);
        unsigned int polyIter = 0;
        const double inc = 1. / hashSize;
        double milestone = 0.;
        for (unsigned short i = 0; i < (hashSize + 1);) {
            while (polyIter < poly_x.size() && poly_x[polyIter] <= milestone) ++polyIter;
            hash[i].smallerValue = (int)polyIter - 1;
            ++i;
            milestone = i * inc;
        }
        milestone = 0.; polyIter = 0;
        for (unsigned int i = 0; i < (unsigned)(hashSize + 1);) {
            while (polyIter < poly_x.size() && poly_x[polyIter] < (milestone + inc)) ++polyIter;
            hash[i].higherValue = (int)polyIter;
            ++i;
            milestone = i * inc;
        }
        hash[hashSize + 1].smallerValue = (int)poly_x.size() - 1;
        hash[hashSize + 1].higherValue = (int)poly_x.size();
    }
};

// diagonalcurves.cc:39-148 / 160-303 / 444-585
struct DiagonalCurve {
    int N = 0, ppn = 1000, kind = DCT_Empty;
    std::vector<double> x, y, ypp;
    PolyCurveData pcd;
    double mc = 0, mfc = 0, msc = 0, mhc = 0;

    explicit DiagonalCurve(const std::vector<double> &p, int poly_pn = 1000)
    {
        ppn = poly_pn > 65500 ? 65500 : poly_pn;
        pcd.hashSize = 1000;
        if (ppn < 500) pcd.hashSize = 100;
        if (ppn < 50) pcd.hashSize = 10;
        if (p.size() < 3) {
            kind = DCT_Empty;
        } else {
            bool identity = true;
            kind = (DCType)(int)p[0];
            if (kind == DCT_Linear || kind == DCT_Spline || kind == DCT_NURBS ||
                kind == DCT_CatmullRom) {
                N = (int)(p.size() - 1) / 2;
                x.resize(N); y.resize(N);
                int ix = 1;
                for (int i = 0; i < N; ++i) {
                    x[i] = p[ix++]; y[i] = p[ix++];
                    if (std::fabs(x[i] - y[i]) >= 0.000009) identity = false;
                }
                if (x[0] != 0.0 || x[N - 1] != 1.0) identity = false;
                if (x[0] == 0.f && x[1] == 0.f) x[1] = 0.01f;
                if (x[0] == 1.f && x[1] == 1.f) x[0] = 0.99f;
                if (!identity) {
                    if (kind == DCT_Spline && N > 2) spline_cubic_set();
                    else if (kind == DCT_NURBS && N > 2) { nurbs_set(); pcd.fillHash(); }
                    else if (kind == DCT_CatmullRom && N > 2) catmull_rom_set();
                    else kind = DCT_Linear;
                }
            } else if (kind == DCT_Parametric) {
                if ((p.size() == 8 || p.size() == 9) &&
                    (p.at(4) != 0.0 || p.at(5) != 0.0 || p.at(6) != 0.0 || p.at(7) != 0.0)) {
                    identity = false;
                    x.assign(9, 0.0);
                    x[0] = p[0];
                    for (int i = 1; i < 4; ++i) x[i] = std::min(std::max(p[i], 0.001), 0.99);
                    for (int i = 4; i < 8; ++i) x[i] = (p[i] + 100.0) / 200.0;
                    x[8] = (p.size() < 9) ? 1.0 : p[8] / 100.0;
                    mc = -std::log(2.0) / std::log(x[2]);
                    double mbase = pfull(0.5, x[8], x[6], x[5]);
                    mfc = mbase <= 1e-14 ? 0.0 : std::exp(std::log(mbase) / mc);
                    msc = -std::log(2.0) / std::log(x[1] / x[2]);
                    mhc = -std::log(2.0) / std::log((x[3] - x[2]) / (1 - x[2]));
                }
            }
            if (identity) kind = DCT_Empty;
        }
    }

    bool isIdentity() const { return kind == DCT_Empty; }

    void spline_cubic_set()
    {
        std::vector<double> u(N - 1);
        ypp.assign(N, 0.0);
        ypp[0] = u[0] = 0.0;
        for (int i = 1; i < N - 1; ++i) {
            double sig = (x[i] - x[i - 1]) / (x[i + 1] - x[i - 1]);
            double pp = sig * ypp[i - 1] + 2.0;
            ypp[i] = (sig - 1.0) / pp;
            u[i] = ((y[i + 1] - y[i]) / (x[i + 1] - x[i]) -
                    (y[i] - y[i - 1]) / (x[i] - x[i - 1]));
            u[i] = (6.0 * u[i] / (x[i + 1] - x[i - 1]) - sig * u[i - 1]) / pp;
        }
        ypp[N - 1] = 0.0;
        for (int k = N - 2; k >= 0; --k) ypp[k] = ypp[k] * ypp[k + 1] + u[k];
    }

    void nurbs_set()
    {
        int nb = N + (N - 3) * 2;
        std::vector<double> sc_x(nb), sc_y(nb), sc_length(N + 2);
        double total_length = 0.;
        int j = 0, k = 0;
        for (int i = 0; i < N - 1;) {
            double length, dx, dy;
            if (!i) { sc_x[j] = x[i]; sc_y[j++] = y[i++]; }
            else { sc_x[j] = (x[i - 1] + x[i]) / 2.; sc_y[j++] = (y[i - 1] + y[i]) / 2.; }
            sc_x[j] = x[i]; sc_y[j] = y[i++];
            dx = sc_x[j] - sc_x[j - 1]; dy = sc_y[j] - sc_y[j - 1];
            length = std::sqrt(dx * dx + dy * dy); j++;
            if (i == N - 1) { sc_x[j] = x[i]; sc_y[j] = y[i]; }
            else { sc_x[j] = (x[i - 1] + x[i]) / 2.; sc_y[j] = (y[i - 1] + y[i]) / 2.; }
            dx = sc_x[j] - sc_x[j - 1]; dy = sc_y[j] - sc_y[j - 1];
            length += std::sqrt(dx * dx + dy * dy); j++;
            sc_length[k++] = length; total_length += length;
        }
        pcd.poly_x.clear(); pcd.poly_y.clear();
        size_t sc_xsize = (size_t)j - 1;
        j = 0;
        if (x[0] > 0.) { pcd.poly_x.push_back(0.); pcd.poly_y.push_back(y[0]); }
        for (size_t i = 0; i < sc_xsize; i += 3) {
            pcd.nbr_points = (int)(((double)(ppn + N - 2) * sc_length[i / 3]) / total_length);
            if (pcd.nbr_points < 2) pcd.nbr_points = 2; // 原版在此 printf+exit；此处避免致命退出
            pcd.increment = 1.0 / (double)(pcd.nbr_points - 1);
            pcd.x1 = sc_x[i]; pcd.y1 = sc_y[i];
            pcd.x2 = sc_x[i + 1]; pcd.y2 = sc_y[i + 1];
            pcd.x3 = sc_x[i + 2]; pcd.y3 = sc_y[i + 2];
            pcd.firstPointIncluded = !i;
            pcd.AddPolygons();
        }
        pcd.poly_x.push_back(3.0);
        pcd.poly_y.push_back(y[N - 1]);
        pcd.fillDyByDx();
    }

    // diagonalcurves.cc:310-450 —— Catmull-Rom
    static double pow2(double v) { return v * v; }
    static double cr_tj(double ti, double xi, double yi, double xj, double yj)
    { return std::pow(std::sqrt(pow2(xj - xi) + pow2(yj - yi)), 0.375) + ti; }
    static void cr_spline(int n, double p0x, double p0y, double p1x, double p1y,
                          double p2x, double p2y, double p3x, double p3y,
                          std::vector<double> &rx, std::vector<double> &ry)
    {
        double t0 = 0, t1 = cr_tj(t0, p0x, p0y, p1x, p1y);
        double t2 = cr_tj(t1, p1x, p1y, p2x, p2y);
        double t3 = cr_tj(t2, p2x, p2y, p3x, p3y);
        double space = (t2 - t1) / n;
        rx.push_back(p1x); ry.push_back(p1y);
        if (p1y == p2y && (p1y == 0 || p1y == 1)) {
            for (int i = 1; i < n - 1; ++i) {
                double t = p1x + space * i;
                if (t >= p2x) break;
                rx.push_back(t); ry.push_back(p1y);
            }
        } else {
            for (int i = 1; i < n - 1; ++i) {
                double t = t1 + space * i, c, d;
                c = (t1 - t) / (t1 - t0); d = (t - t0) / (t1 - t0);
                double a1x = c * p0x + d * p1x, a1y = c * p0y + d * p1y;
                c = (t2 - t) / (t2 - t1); d = (t - t1) / (t2 - t1);
                double a2x = c * p1x + d * p2x, a2y = c * p1y + d * p2y;
                c = (t3 - t) / (t3 - t2); d = (t - t2) / (t3 - t2);
                double a3x = c * p2x + d * p3x, a3y = c * p2y + d * p3y;
                c = (t2 - t) / (t2 - t0); d = (t - t0) / (t2 - t0);
                double b1x = c * a1x + d * a2x, b1y = c * a1y + d * a2y;
                c = (t3 - t) / (t3 - t1); d = (t - t1) / (t3 - t1);
                double b2x = c * a2x + d * a3x, b2y = c * a2y + d * a3y;
                c = (t2 - t) / (t2 - t1); d = (t - t1) / (t2 - t1);
                rx.push_back(c * b1x + d * b2x);
                ry.push_back(c * b1y + d * b2y);
            }
        }
        rx.push_back(p2x); ry.push_back(p2y);
    }
    static void cr_reflect(double px, double py, double cx, double cy, double &rx, double &ry)
    {
        constexpr double epsilon = 1e-5;
        double dx = px - cx, dy = py - cy;
        rx = cx - dx * 0.01;
        ry = dx > epsilon ? (dy / dx) * (rx - cx) + cy : cy;
    }
    void catmull_rom_set()
    {
        int n_points = std::max(ppn * 65, 65000);
        pcd.poly_x.clear(); pcd.poly_y.clear();
        double xf, yf, xl, yl;
        cr_reflect(x[1], y[1], x[0], y[0], xf, yf);
        cr_reflect(x[N - 2], y[N - 2], x[N - 1], y[N - 1], xl, yl);
        for (int i = 0; i < N - 1; ++i) {
            int n = std::max(int(n_points * (x[i + 1] - x[i]) + 0.5), 2);
            cr_spline(n, i == 0 ? xf : x[i - 1], i == 0 ? yf : y[i - 1],
                      x[i], y[i], x[i + 1], y[i + 1],
                      i == N - 2 ? xl : x[i + 2], i == N - 2 ? yl : y[i + 2],
                      pcd.poly_x, pcd.poly_y);
        }
    }

    double getVal(double t) const
    {
        switch (kind) {
        case DCT_Parametric: {
            if (t <= 1e-14) return 0.0;
            double tv = std::exp(mc * std::log(t));
            double base = pfull(tv, x[8], x[6], x[5]);
            double stretched = base <= 1e-14 ? 0.0 : std::exp(std::log(base) / mc);
            if (t < x[2]) {
                double stv = std::exp(msc * std::log(stretched / mfc));
                double sbase = pfull(stv, x[8], x[7], 0.5);
                return mfc * (sbase <= 1e-14 ? 0.0 : std::exp(std::log(sbase) / msc));
            }
            double htv = std::exp(mhc * std::log((stretched - mfc) / (1 - mfc)));
            double hbase = pfull(htv, x[8], 0.5, x[4]);
            return mfc + (1 - mfc) * (hbase <= 1e-14 ? 0.0 : std::exp(std::log(hbase) / mhc));
        }
        case DCT_Linear:
        case DCT_Spline: {
            if (t > x[N - 1]) return y[N - 1];
            if (t < x[0]) return y[0];
            unsigned int k_lo = 0, k_hi = (unsigned)N - 1;
            while (k_hi > 1 + k_lo) {
                unsigned int k = (k_hi + k_lo) / 2;
                if (x[k] > t) k_hi = k; else k_lo = k;
            }
            double h = x[k_hi] - x[k_lo];
            if (kind == DCT_Linear) return y[k_lo] + (t - x[k_lo]) * (y[k_hi] - y[k_lo]) / h;
            double a = (x[k_hi] - t) / h, b = (t - x[k_lo]) / h;
            double r = a * y[k_lo] + b * y[k_hi] +
                ((a * a * a - a) * ypp[k_lo] + (b * b * b - b) * ypp[k_hi]) * (h * h) / 6.0;
            return CLIPD(r);
        }
        case DCT_CatmullRom: {
            auto it = std::lower_bound(pcd.poly_x.begin(), pcd.poly_x.end(), t);
            if (it == pcd.poly_x.end()) return pcd.poly_y.back();
            auto d = it - pcd.poly_x.begin();
            if (it + 1 < pcd.poly_x.end() && t - *it > *(it + 1) - t) ++d;
            return CLIPD(pcd.poly_y[d]);
        }
        case DCT_NURBS: {
            unsigned short i = (unsigned short)(t * pcd.hashSize);
            if (i > (pcd.hashSize + 1)) return t;
            unsigned int k_lo = pcd.hash[i].smallerValue;
            unsigned int k_hi = pcd.hash[i].higherValue;
            while (k_hi > 1 + k_lo) {
                unsigned int k = (k_hi + k_lo) / 2;
                if (pcd.poly_x[k] > t) k_hi = k; else k_lo = k;
            }
            return CLIPD(pcd.poly_y[k_lo] + (t - pcd.poly_x[k_lo]) * pcd.dyByDx[k_lo]);
        }
        case DCT_Empty:
        default:
            return t;
        }
    }
};

// flatcurves.cc:25-128 / 130-393
struct FlatCurve {
    int N = 0, ppn = 1000, kind = FCT_Empty;
    std::vector<double> x, y, lt, rt;
    PolyCurveData pcd;
    double identityValue = 0.5;
    bool periodic = true;

    FlatCurve() = default;
    FlatCurve(const std::vector<double> &p, bool isPeriodic = true, int poly_pn = 1000)
        : identityValue(0.5), periodic(isPeriodic)
    {
        ppn = poly_pn > 65500 ? 65500 : poly_pn;
        if (p.size() > 4) {
            bool identity = true;
            kind = (FCType)(int)p[0];
            if (kind == FCT_MinMaxCPoints) {
                int oneMore = periodic ? 1 : 0;
                N = (int)(p.size() - 1) / 4;
                x.resize(N + oneMore); y.resize(N + oneMore);
                lt.resize(N + oneMore); rt.resize(N + oneMore);
                int ix = 1;
                for (int i = 0; i < N; ++i) {
                    x[i] = p[ix++]; y[i] = p[ix++]; lt[i] = p[ix++]; rt[i] = p[ix++];
                    if (y[i] >= identityValue + 1.e-7 || y[i] <= identityValue - 1.e-7)
                        identity = false;
                }
                if (periodic) {
                    x[N] = p[1] + 1.0; y[N] = p[2]; lt[N] = p[3]; rt[N] = p[4];
                }
                if (!identity && N > (periodic ? 1 : 0)) { ctrlpoints_set(); pcd.fillHash(); }
            }
            if (identity) kind = FCT_Empty;
        }
    }
    void setIdentityValue(double v)
    {
        identityValue = v;
        bool identity = true;
        for (int i = 0; i < N + (periodic ? 1 : 0); ++i)
            if (y[i] >= v + 1.e-7 || y[i] <= v - 1.e-7) { identity = false; break; }
        if (!identity && N > (periodic ? 1 : 0)) { ctrlpoints_set(); pcd.fillHash(); kind = FCT_MinMaxCPoints; }
        else { pcd.poly_x.clear(); pcd.poly_y.clear(); pcd.hash.clear(); kind = FCT_Empty; }
    }
    bool isIdentity() const { return kind == FCT_Empty; }

    void ctrlpoints_set()
    {
        int N_ = periodic ? N : N - 1;
        if (N_ <= 0) { // 退化曲线：退化为常量 identityValue
            pcd.poly_x.clear(); pcd.poly_y.clear();
            pcd.poly_x.push_back(0.0); pcd.poly_y.push_back(identityValue);
            pcd.poly_x.push_back(3.0); pcd.poly_y.push_back(identityValue);
            pcd.fillDyByDx();
            return;
        }
        int nb = N_ * 6;
        std::vector<double> sx(nb), sy(nb), sl(N_ * 2);
        std::vector<bool> slin(N_ * 2);
        double total_length = 0.;
        unsigned int j = 0, k = 0;
        for (int i = 0; i < N_;) {
            double length, dx, dy;
            bool startLinear = (rt[i] == 0.) || (y[i] == y[i + 1]);
            bool endLinear = (lt[i + 1] == 0.) || (y[i] == y[i + 1]);
            if (startLinear && endLinear) {
                sx[j] = x[i]; sy[j++] = y[i];
                sx[j] = x[i + 1]; sy[j] = y[i + 1];
                slin[k] = true; i++;
                dx = sx[j] - sx[j - 1]; dy = sy[j] - sy[j - 1];
                length = std::sqrt(dx * dx + dy * dy); j++;
                sl[k++] = length; total_length += length;
            } else {
                double xp1, xp2, yp2, xp3;
                xp1 = startLinear ? x[i] : (x[i + 1] - x[i]) * rt[i] + x[i];
                xp3 = endLinear ? x[i + 1] : (x[i] - x[i + 1]) * lt[i + 1] + x[i + 1];
                xp2 = (xp1 + xp3) / 2.0;
                yp2 = (y[i] + y[i + 1]) / 2.0;
                if (rt[i] + lt[i + 1] > 1.0) xp1 = xp3 = xp2;
                if (startLinear) {
                    sx[j] = x[i]; sy[j++] = y[i];
                    sx[j] = xp2; sy[j] = yp2; slin[k] = true;
                    dx = sx[j] - sx[j - 1]; dy = sy[j] - sy[j - 1];
                    length = std::sqrt(dx * dx + dy * dy); j++;
                    sl[k++] = length; total_length += length;
                } else {
                    sx[j] = x[i]; sy[j++] = y[i];
                    sx[j] = xp1; sy[j] = y[i];
                    dx = sx[j] - sx[j - 1]; dy = sy[j] - sy[j - 1];
                    length = std::sqrt(dx * dx + dy * dy); j++;
                    sx[j] = xp2; sy[j] = yp2; slin[k] = false;
                    dx = sx[j] - sx[j - 1]; dy = sy[j] - sy[j - 1];
                    length += std::sqrt(dx * dx + dy * dy); j++;
                    sl[k++] = length; total_length += length;
                }
                if (endLinear) {
                    sx[j] = xp2; sy[j++] = yp2;
                    sx[j] = x[i + 1]; sy[j] = y[i + 1]; slin[k] = true;
                    dx = sx[j] - sx[j - 1]; dy = sy[j] - sy[j - 1];
                    length = std::sqrt(dx * dx + dy * dy); j++;
                    sl[k++] = length; total_length += length;
                } else {
                    sx[j] = xp2; sy[j++] = yp2;
                    sx[j] = xp3; sy[j] = y[i + 1];
                    dx = sx[j] - sx[j - 1]; dy = sy[j] - sy[j - 1];
                    length = std::sqrt(dx * dx + dy * dy); j++;
                    sx[j] = x[i + 1]; sy[j] = y[i + 1]; slin[k] = false;
                    dx = sx[j] - sx[j - 1]; dy = sy[j] - sy[j - 1];
                    length += std::sqrt(dx * dx + dy * dy); j++;
                    sl[k++] = length; total_length += length;
                }
                i++;
            }
        }
        pcd.poly_x.clear(); pcd.poly_y.clear();
        j = 0;
        if (!periodic && sx[j] != 0.) { pcd.poly_x.push_back(0.); pcd.poly_y.push_back(sy[j]); }
        pcd.poly_x.push_back(sx[j]); pcd.poly_y.push_back(sy[j]);
        pcd.firstPointIncluded = false;
        for (unsigned int i = 0; i < k; ++i) {
            if (slin[i]) { j++; pcd.poly_x.push_back(sx[j]); pcd.poly_y.push_back(sy[j++]); }
            else {
                pcd.nbr_points = (int)(((double)ppn * sl[i]) / total_length);
                if (pcd.nbr_points < 2) pcd.nbr_points = 2;
                pcd.increment = 1.0 / (double)(pcd.nbr_points - 1);
                pcd.x1 = sx[j]; pcd.y1 = sy[j++];
                pcd.x2 = sx[j]; pcd.y2 = sy[j++];
                pcd.x3 = sx[j]; pcd.y3 = sy[j++];
                pcd.AddPolygons();
            }
        }
        pcd.poly_x.push_back(3.0);
        pcd.poly_y.push_back(sy[j - 1]);
        pcd.fillDyByDx();
    }

    double getVal(double t) const
    {
        if (kind == FCT_MinMaxCPoints) {
            if (t < pcd.poly_x[0]) t += 1.0;
            unsigned int k_lo = 0, k_hi = (unsigned)pcd.poly_x.size() - 1;
            while (k_hi > 1 + k_lo) {
                unsigned int k = (k_hi + k_lo) / 2;
                if (pcd.poly_x[k] > t) k_hi = k; else k_lo = k;
            }
            return pcd.poly_y[k_lo] + (t - pcd.poly_x[k_lo]) * pcd.dyByDx[k_lo];
        }
        return identityValue;
    }
};

// ---------------------------------------------------------------------------
// gauss.cc —— gaussianBlur（完整标量路径，来自 gauss.cc / rt_algo.cc）
// ---------------------------------------------------------------------------
void compute7x7kernel(float sigma, float kernel[7][7])
{
    const double temp = -2.f * SQR(sigma);
    float sum = 0.f;
    for (int i = -3; i <= 3; ++i)
        for (int j = -3; j <= 3; ++j) {
            if ((SQR(i) + SQR(j)) <= SQR(3.0 * 1.15)) {
                kernel[i + 3][j + 3] = std::exp((SQR(i) + SQR(j)) / temp);
                sum += kernel[i + 3][j + 3];
            } else kernel[i + 3][j + 3] = 0.f;
        }
    for (int i = 0; i < 7; ++i)
        for (int j = 0; j < 7; ++j) kernel[i][j] /= sum;
}
void compute5x5kernel(float sigma, float kernel[5][5])
{
    const double temp = -2.f * SQR(sigma);
    float sum = 0.f;
    for (int i = -2; i <= 2; ++i)
        for (int j = -2; j <= 2; ++j) {
            if ((SQR(i) + SQR(j)) <= SQR(3.0 * 0.84)) {
                kernel[i + 2][j + 2] = std::exp((SQR(i) + SQR(j)) / temp);
                sum += kernel[i + 2][j + 2];
            } else kernel[i + 2][j + 2] = 0.f;
        }
    for (int i = 0; i < 5; ++i)
        for (int j = 0; j < 5; ++j) kernel[i][j] /= sum;
}
template <class T>
void calculateYvVFactors(const T sigma, T &b1, T &b2, T &b3, T &B, T M[3][3])
{
    T q;
    if (sigma < 2.5) q = 3.97156 - 4.14554 * std::sqrt(1.0 - 0.26891 * sigma);
    else q = 0.98711 * sigma - 0.96330;
    T b0 = 1.57825 + 2.44413 * q + 1.4281 * q * q + 0.422205 * q * q * q;
    b1 = 2.44413 * q + 2.85619 * q * q + 1.26661 * q * q * q;
    b2 = -1.4281 * q * q - 1.26661 * q * q * q;
    b3 = 0.422205 * q * q * q;
    B = 1.0 - (b1 + b2 + b3) / b0;
    b1 /= b0; b2 /= b0; b3 /= b0;
    M[0][0] = -b3 * b1 + 1.0 - b3 * b3 - b2;
    M[0][1] = (b3 + b1) * (b2 + b3 * b1);
    M[0][2] = b3 * (b1 + b3 * b2);
    M[1][0] = b1 + b3 * b2;
    M[1][1] = -(b2 - 1.0) * (b2 + b3 * b1);
    M[1][2] = -(b3 * b1 + b3 * b3 + b2 - 1.0) * b3;
    M[2][0] = b3 * b1 + b2 + b1 * b1 - b2 * b2;
    M[2][1] = b1 * b2 + b3 * b2 * b2 - b1 * b3 * b3 - b3 * b3 * b3 - b3 * b2 + b3;
    M[2][2] = b3 * (b1 + b3 * b2);
}
template <class T>
void gauss3x3(T **src, T **dst, const int W, const int H,
              const T c0, const T c1, const T c2, const T b0, const T b1)
{
    dst[0][0] = src[0][0];
    for (int j = 1; j < W - 1; ++j) dst[0][j] = b1 * (src[0][j - 1] + src[0][j + 1]) + b0 * src[0][j];
    dst[0][W - 1] = src[0][W - 1];
    for (int i = 1; i < H - 1; ++i) {
        dst[i][0] = b1 * (src[i - 1][0] + src[i + 1][0]) + b0 * src[i][0];
        for (int j = 1; j < W - 1; ++j)
            dst[i][j] = c2 * (src[i - 1][j - 1] + src[i - 1][j + 1] + src[i + 1][j - 1] + src[i + 1][j + 1]) +
                        c1 * (src[i - 1][j] + src[i][j - 1] + src[i][j + 1] + src[i + 1][j]) + c0 * src[i][j];
        dst[i][W - 1] = b1 * (src[i - 1][W - 1] + src[i + 1][W - 1]) + b0 * src[i][W - 1];
    }
    dst[H - 1][0] = src[H - 1][0];
    for (int j = 1; j < W - 1; ++j) dst[H - 1][j] = b1 * (src[H - 1][j - 1] + src[H - 1][j + 1]) + b0 * src[H - 1][j];
    dst[H - 1][W - 1] = src[H - 1][W - 1];
}
template <class T>
void gauss3x3mult(T **src, T **dst, const int W, const int H,
                  const T c0, const T c1, const T c2, const T b0, const T b1)
{
    dst[0][0] *= src[0][0];
    for (int j = 1; j < W - 1; ++j) dst[0][j] *= b1 * (src[0][j - 1] + src[0][j + 1]) + b0 * src[0][j];
    dst[0][W - 1] *= src[0][W - 1];
    for (int i = 1; i < H - 1; ++i) {
        dst[i][0] *= b1 * (src[i - 1][0] + src[i + 1][0]) + b0 * src[i][0];
        for (int j = 1; j < W - 1; ++j)
            dst[i][j] *= c2 * (src[i - 1][j - 1] + src[i - 1][j + 1] + src[i + 1][j - 1] + src[i + 1][j + 1]) +
                         c1 * (src[i - 1][j] + src[i][j - 1] + src[i][j + 1] + src[i + 1][j]) + c0 * src[i][j];
        dst[i][W - 1] *= b1 * (src[i - 1][W - 1] + src[i + 1][W - 1]) + b0 * src[i][W - 1];
    }
    dst[H - 1][0] *= src[H - 1][0];
    for (int j = 1; j < W - 1; ++j) dst[H - 1][j] *= b1 * (src[H - 1][j - 1] + src[H - 1][j + 1]) + b0 * src[H - 1][j];
    dst[H - 1][W - 1] *= src[H - 1][W - 1];
}
template <class T>
void gauss3x3div(T **src, T **dst, T **divBuffer, const int W, const int H,
                 const T c0, const T c1, const T c2, const T b0, const T b1)
{
    dst[0][0] = mx(divBuffer[0][0] / (src[0][0] > 0.f ? src[0][0] : 1.f), 0.f);
    for (int j = 1; j < W - 1; ++j) {
        float tmp = b1 * (src[0][j - 1] + src[0][j + 1]) + b0 * src[0][j];
        dst[0][j] = mx(divBuffer[0][j] / (tmp > 0.f ? tmp : 1.f), 0.f);
    }
    dst[0][W - 1] = mx(divBuffer[0][W - 1] / (src[0][W - 1] > 0.f ? src[0][W - 1] : 1.f), 0.f);
    for (int i = 1; i < H - 1; ++i) {
        float tmp = b1 * (src[i - 1][0] + src[i + 1][0]) + b0 * src[i][0];
        dst[i][0] = mx(divBuffer[i][0] / (tmp > 0.f ? tmp : 1.f), 0.f);
        for (int j = 1; j < W - 1; ++j) {
            tmp = c2 * (src[i - 1][j - 1] + src[i - 1][j + 1] + src[i + 1][j - 1] + src[i + 1][j + 1]) +
                  c1 * (src[i - 1][j] + src[i][j - 1] + src[i][j + 1] + src[i + 1][j]) + c0 * src[i][j];
            dst[i][j] = mx(divBuffer[i][j] / (tmp > 0.f ? tmp : 1.f), 0.f);
        }
        tmp = b1 * (src[i - 1][W - 1] + src[i + 1][W - 1]) + b0 * src[i][W - 1];
        dst[i][W - 1] = mx(divBuffer[i][W - 1] / (tmp > 0.f ? tmp : 1.f), 0.f);
    }
    dst[H - 1][0] = mx(divBuffer[H - 1][0] / (src[H - 1][0] > 0.f ? src[H - 1][0] : 1.f), 0.f);
    for (int j = 1; j < W - 1; ++j) {
        float tmp = b1 * (src[H - 1][j - 1] + src[H - 1][j + 1]) + b0 * src[H - 1][j];
        dst[H - 1][j] = mx(divBuffer[H - 1][j] / (tmp > 0.f ? tmp : 1.f), 0.f);
    }
    dst[H - 1][W - 1] = mx(divBuffer[H - 1][W - 1] / (src[H - 1][W - 1] > 0.f ? src[H - 1][W - 1] : 1.f), 0.f);
}
template <class T>
void gauss7x7div(T **src, T **dst, T **divBuffer, const int W, const int H, float sigma)
{
    float kernel[7][7]; compute7x7kernel(sigma, kernel);
    const float c31 = kernel[0][2], c30 = kernel[0][3], c22 = kernel[1][1], c21 = kernel[1][2],
                c20 = kernel[1][3], c11 = kernel[2][2], c10 = kernel[2][3], c00 = kernel[3][3];
#ifdef _OPENMP
#pragma omp parallel for schedule(static) if ((size_t)W * H >= 262144)
#endif
    for (int i = 3; i < H - 3; ++i) {
        dst[i][0] = dst[i][1] = dst[i][2] = 1.f;
        for (int j = 3; j < W - 3; ++j) {
            const float val =
                c31 * (src[i - 3][j - 1] + src[i - 3][j + 1] + src[i - 1][j - 3] + src[i - 1][j + 3] +
                       src[i + 1][j - 3] + src[i + 1][j + 3] + src[i + 3][j - 1] + src[i + 3][j + 1]) +
                c30 * (src[i - 3][j] + src[i][j - 3] + src[i][j + 3] + src[i + 3][j]) +
                c22 * (src[i - 2][j - 2] + src[i - 2][j + 2] + src[i + 2][j - 2] + src[i + 2][j + 2]) +
                c21 * (src[i - 2][j - 1] + src[i - 2][j + 1] * c21 + src[i - 1][j - 2] + src[i - 1][j + 2] +
                       src[i + 1][j - 2] + src[i + 1][j + 2] + src[i + 2][j - 1] + src[i + 2][j + 1]) +
                c20 * (src[i - 2][j] + src[i][j - 2] + src[i][j + 2] + src[i + 2][j]) +
                c11 * (src[i - 1][j - 1] + src[i - 1][j + 1] + src[i + 1][j - 1] + src[i + 1][j + 1]) +
                c10 * (src[i - 1][j] + src[i][j - 1] + src[i][j + 1] + src[i + 1][j]) + c00 * src[i][j];
            dst[i][j] = divBuffer[i][j] / std::max(val, 0.00001f);
        }
        dst[i][W - 3] = dst[i][W - 2] = dst[i][W - 1] = 1.f;
    }
    for (int i = 0; i < 3; ++i) for (int j = 0; j < W; ++j) dst[i][j] = 1.f;
    for (int i = H - 3; i < H; ++i) for (int j = 0; j < W; ++j) dst[i][j] = 1.f;
}
template <class T>
void gauss5x5div(T **src, T **dst, T **divBuffer, const int W, const int H, float sigma)
{
    float kernel[5][5]; compute5x5kernel(sigma, kernel);
    const float c21 = kernel[0][1], c20 = kernel[0][2], c11 = kernel[1][1], c10 = kernel[1][2], c00 = kernel[2][2];
#ifdef _OPENMP
#pragma omp parallel for schedule(static) if ((size_t)W * H >= 262144)
#endif
    for (int i = 2; i < H - 2; ++i) {
        dst[i][0] = dst[i][1] = 1.f;
        for (int j = 2; j < W - 2; ++j) {
            const float val = c21 * (src[i - 2][j - 1] + src[i - 2][j + 1] + src[i - 1][j - 2] + src[i - 1][j + 2] +
                                     src[i + 1][j - 2] + src[i + 1][j + 2] + src[i + 2][j - 1] + src[i + 2][j + 1]) +
                              c20 * (src[i - 2][j] + src[i][j - 2] + src[i][j + 2] + src[i + 2][j]) +
                              c11 * (src[i - 1][j - 1] + src[i - 1][j + 1] + src[i + 1][j - 1] + src[i + 1][j + 1]) +
                              c10 * (src[i - 1][j] + src[i][j - 1] + src[i][j + 1] + src[i + 1][j]) + c00 * src[i][j];
            dst[i][j] = divBuffer[i][j] / std::max(val, 0.00001f);
        }
        dst[i][W - 2] = dst[i][W - 1] = 1.f;
    }
    for (int i = 0; i < 2; ++i) for (int j = 0; j < W; ++j) dst[i][j] = 1.f;
    for (int i = H - 2; i < H; ++i) for (int j = 0; j < W; ++j) dst[i][j] = 1.f;
}
template <class T>
void gauss7x7mult(T **src, T **dst, const int W, const int H, float sigma)
{
    float kernel[7][7]; compute7x7kernel(sigma, kernel);
    const float c31 = kernel[0][2], c30 = kernel[0][3], c22 = kernel[1][1], c21 = kernel[1][2],
                c20 = kernel[1][3], c11 = kernel[2][2], c10 = kernel[2][3], c00 = kernel[3][3];
#ifdef _OPENMP
#pragma omp parallel for schedule(static) if ((size_t)W * H >= 262144)
#endif
    for (int i = 3; i < H - 3; ++i)
        for (int j = 3; j < W - 3; ++j) {
            const float val =
                c31 * (src[i - 3][j - 1] + src[i - 3][j + 1] + src[i - 1][j - 3] + src[i - 1][j + 3] +
                       src[i + 1][j - 3] + src[i + 1][j + 3] + src[i + 3][j - 1] + src[i + 3][j + 1]) +
                c30 * (src[i - 3][j] + src[i][j - 3] + src[i][j + 3] + src[i + 3][j]) +
                c22 * (src[i - 2][j - 2] + src[i - 2][j + 2] + src[i + 2][j - 2] + src[i + 2][j + 2]) +
                c21 * (src[i - 2][j - 1] + src[i - 2][j + 1] * c21 + src[i - 1][j - 2] + src[i - 1][j + 2] +
                       src[i + 1][j - 2] + src[i + 1][j + 2] + src[i + 2][j - 1] + src[i + 2][j + 1]) +
                c20 * (src[i - 2][j] + src[i][j - 2] + src[i][j + 2] + src[i + 2][j]) +
                c11 * (src[i - 1][j - 1] + src[i - 1][j + 1] + src[i + 1][j - 1] + src[i + 1][j + 1]) +
                c10 * (src[i - 1][j] + src[i][j - 1] + src[i][j + 1] + src[i + 1][j]) + c00 * src[i][j];
            dst[i][j] *= val;
        }
}
template <class T>
void gauss5x5mult(T **src, T **dst, const int W, const int H, float sigma)
{
    float kernel[5][5]; compute5x5kernel(sigma, kernel);
    const float c21 = kernel[0][1], c20 = kernel[0][2], c11 = kernel[1][1], c10 = kernel[1][2], c00 = kernel[2][2];
#ifdef _OPENMP
#pragma omp parallel for schedule(static) if ((size_t)W * H >= 262144)
#endif
    for (int i = 2; i < H - 2; ++i)
        for (int j = 2; j < W - 2; ++j) {
            const float val = c21 * (src[i - 2][j - 1] + src[i - 2][j + 1] + src[i - 1][j - 2] + src[i - 1][j + 2] +
                                     src[i + 1][j - 2] + src[i + 1][j + 2] + src[i + 2][j - 1] + src[i + 2][j + 1]) +
                              c20 * (src[i - 2][j] + src[i][j - 2] + src[i][j + 2] + src[i + 2][j]) +
                              c11 * (src[i - 1][j - 1] + src[i - 1][j + 1] + src[i + 1][j - 1] + src[i + 1][j + 1]) +
                              c10 * (src[i - 1][j] + src[i][j - 1] + src[i][j + 1] + src[i + 1][j]) + c00 * src[i][j];
            dst[i][j] *= val;
        }
}
template <class T>
void gaussHorizontal(T **src, T **dst, const int W, const int H, const double sigma)
{
    double b1, b2, b3, B, M[3][3];
    calculateYvVFactors<double>(sigma, b1, b2, b3, B, M);
    for (int i = 0; i < 3; ++i) for (int j = 0; j < 3; ++j)
        M[i][j] /= (1.0 + b1 - b2 + b3) * (1.0 + b2 + (b1 - b3) * b3);
    // 行独立递归滤波；temp2 每线程一份（递归扫描器不可共享）
#ifdef _OPENMP
#pragma omp parallel if ((size_t)W * H >= 262144)
#endif
    {
    std::vector<double> temp2((size_t)W);
#ifdef _OPENMP
#pragma omp for schedule(static)
#endif
    for (int i = 0; i < H; ++i) {
        temp2[0] = B * src[i][0] + b1 * src[i][0] + b2 * src[i][0] + b3 * src[i][0];
        temp2[1] = B * src[i][1] + b1 * temp2[0] + b2 * src[i][0] + b3 * src[i][0];
        temp2[2] = B * src[i][2] + b1 * temp2[1] + b2 * temp2[0] + b3 * src[i][0];
        for (int j = 3; j < W; ++j) temp2[j] = B * src[i][j] + b1 * temp2[j - 1] + b2 * temp2[j - 2] + b3 * temp2[j - 3];
        double a = src[i][W - 1] + M[0][0] * (temp2[W - 1] - src[i][W - 1]) + M[0][1] * (temp2[W - 2] - src[i][W - 1]) + M[0][2] * (temp2[W - 3] - src[i][W - 1]);
        double b = src[i][W - 1] + M[1][0] * (temp2[W - 1] - src[i][W - 1]) + M[1][1] * (temp2[W - 2] - src[i][W - 1]) + M[1][2] * (temp2[W - 3] - src[i][W - 1]);
        double c = src[i][W - 1] + M[2][0] * (temp2[W - 1] - src[i][W - 1]) + M[2][1] * (temp2[W - 2] - src[i][W - 1]) + M[2][2] * (temp2[W - 3] - src[i][W - 1]);
        temp2[W - 1] = a;
        temp2[W - 2] = B * temp2[W - 2] + b1 * temp2[W - 1] + b2 * b + b3 * c;
        temp2[W - 3] = B * temp2[W - 3] + b1 * temp2[W - 2] + b2 * temp2[W - 1] + b3 * b;
        for (int j = W - 4; j >= 0; --j) temp2[j] = B * temp2[j] + b1 * temp2[j + 1] + b2 * temp2[j + 2] + b3 * temp2[j + 3];
        for (int j = 0; j < W; ++j) dst[i][j] = (T)temp2[j];
    }
    }
}
template <class T>
void gaussVertical(T **src, T **dst, const int W, const int H, const double sigma)
{
    double b1, b2, b3, B, M[3][3];
    calculateYvVFactors<double>(sigma, b1, b2, b3, B, M);
    for (int i = 0; i < 3; ++i) for (int j = 0; j < 3; ++j)
        M[i][j] /= (1.0 + b1 - b2 + b3) * (1.0 + b2 + (b1 - b3) * b3);
    static const int numcols = 8;
    // 8 列块间独立递归滤波；temp2/暂存数组每线程一份
#ifdef _OPENMP
#pragma omp parallel if ((size_t)W * H >= 262144)
#endif
    {
    Plane<double> temp2(numcols, H);
    double temp2Hm1[numcols], temp2H[numcols], temp2Hp1[numcols];
#ifdef _OPENMP
#pragma omp for schedule(static)
#endif
    for (int i = 0; i < std::max(0, W - numcols + 1); i += numcols) {
        for (int k = 0; k < numcols; ++k) {
            temp2[0][k] = B * src[0][i + k] + b1 * src[0][i + k] + b2 * src[0][i + k] + b3 * src[0][i + k];
            temp2[1][k] = B * src[1][i + k] + b1 * temp2[0][k] + b2 * src[0][i + k] + b3 * src[0][i + k];
            temp2[2][k] = B * src[2][i + k] + b1 * temp2[1][k] + b2 * temp2[0][k] + b3 * src[0][i + k];
        }
        for (int j = 3; j < H; ++j) for (int k = 0; k < numcols; ++k)
            temp2[j][k] = B * src[j][i + k] + b1 * temp2[j - 1][k] + b2 * temp2[j - 2][k] + b3 * temp2[j - 3][k];
        for (int k = 0; k < numcols; ++k) {
            temp2Hm1[k] = src[H - 1][i + k] + M[0][0] * (temp2[H - 1][k] - src[H - 1][i + k]) + M[0][1] * (temp2[H - 2][k] - src[H - 1][i + k]) + M[0][2] * (temp2[H - 3][k] - src[H - 1][i + k]);
            temp2H[k] = src[H - 1][i + k] + M[1][0] * (temp2[H - 1][k] - src[H - 1][i + k]) + M[1][1] * (temp2[H - 2][k] - src[H - 1][i + k]) + M[1][2] * (temp2[H - 3][k] - src[H - 1][i + k]);
            temp2Hp1[k] = src[H - 1][i + k] + M[2][0] * (temp2[H - 1][k] - src[H - 1][i + k]) + M[2][1] * (temp2[H - 2][k] - src[H - 1][i + k]) + M[2][2] * (temp2[H - 3][k] - src[H - 1][i + k]);
        }
        for (int k = 0; k < numcols; ++k) {
            dst[H - 1][i + k] = temp2[H - 1][k] = temp2Hm1[k];
            dst[H - 2][i + k] = temp2[H - 2][k] = B * temp2[H - 2][k] + b1 * temp2[H - 1][k] + b2 * temp2H[k] + b3 * temp2Hp1[k];
            dst[H - 3][i + k] = temp2[H - 3][k] = B * temp2[H - 3][k] + b1 * temp2[H - 2][k] + b2 * temp2[H - 1][k] + b3 * temp2H[k];
        }
        for (int j = H - 4; j >= 0; --j) for (int k = 0; k < numcols; ++k)
            dst[j][i + k] = temp2[j][k] = B * temp2[j][k] + b1 * temp2[j + 1][k] + b2 * temp2[j + 2][k] + b3 * temp2[j + 3][k];
    }
    }
    // 尾列（W % numcols）串行补齐
    Plane<double> temp2(numcols, H);
    for (int i = W - (W % numcols); i < W; ++i) {
        temp2[0][0] = B * src[0][i] + b1 * src[0][i] + b2 * src[0][i] + b3 * src[0][i];
        temp2[1][0] = B * src[1][i] + b1 * temp2[0][0] + b2 * src[0][i] + b3 * src[0][i];
        temp2[2][0] = B * src[2][i] + b1 * temp2[1][0] + b2 * temp2[0][0] + b3 * src[0][i];
        for (int j = 3; j < H; ++j) temp2[j][0] = B * src[j][i] + b1 * temp2[j - 1][0] + b2 * temp2[j - 2][0] + b3 * temp2[j - 3][0];
        double a = src[H - 1][i] + M[0][0] * (temp2[H - 1][0] - src[H - 1][i]) + M[0][1] * (temp2[H - 2][0] - src[H - 1][i]) + M[0][2] * (temp2[H - 3][0] - src[H - 1][i]);
        double b = src[H - 1][i] + M[1][0] * (temp2[H - 1][0] - src[H - 1][i]) + M[1][1] * (temp2[H - 2][0] - src[H - 1][i]) + M[1][2] * (temp2[H - 3][0] - src[H - 1][i]);
        double c = src[H - 1][i] + M[2][0] * (temp2[H - 1][0] - src[H - 1][i]) + M[2][1] * (temp2[H - 2][0] - src[H - 1][i]) + M[2][2] * (temp2[H - 3][0] - src[H - 1][i]);
        dst[H - 1][i] = temp2[H - 1][0] = a;
        dst[H - 2][i] = temp2[H - 2][0] = B * temp2[H - 2][0] + b1 * temp2[H - 1][0] + b2 * b + b3 * c;
        dst[H - 3][i] = temp2[H - 3][0] = B * temp2[H - 3][0] + b1 * temp2[H - 2][0] + b2 * temp2[H - 1][0] + b3 * b;
        for (int j = H - 4; j >= 0; --j) dst[j][i] = temp2[j][0] = B * temp2[j][0] + b1 * temp2[j + 1][0] + b2 * temp2[j + 2][0] + b3 * temp2[j + 3][0];
    }
}
template <class T>
void gaussVerticaldiv(T **src, T **dst, T **divBuffer, const int W, const int H, const double sigma)
{
    double b1, b2, b3, B, M[3][3];
    calculateYvVFactors<double>(sigma, b1, b2, b3, B, M);
    for (int i = 0; i < 3; ++i) for (int j = 0; j < 3; ++j) M[i][j] /= (1.0 + b1 - b2 + b3) * (1.0 + b2 + (b1 - b3) * b3);
    static const int numcols = 8;
    // 8 列块间独立；temp2 与 a/b/c 暂存每线程一份
#ifdef _OPENMP
#pragma omp parallel if ((size_t)W * H >= 262144)
#endif
    {
    Plane<double> temp2(numcols, H);
    double a[numcols], b[numcols], c[numcols];
#ifdef _OPENMP
#pragma omp for schedule(static)
#endif
    for (int i = 0; i < W - numcols + 1; i += numcols) {
        for (int k = 0; k < numcols; ++k) {
            temp2[0][k] = B * src[0][i + k] + b1 * src[0][i + k] + b2 * src[0][i + k] + b3 * src[0][i + k];
            temp2[1][k] = B * src[1][i + k] + b1 * temp2[0][k] + b2 * src[0][i + k] + b3 * src[0][i + k];
            temp2[2][k] = B * src[2][i + k] + b1 * temp2[1][k] + b2 * temp2[0][k] + b3 * src[0][i + k];
        }
        for (int j = 3; j < H; ++j) for (int k = 0; k < numcols; ++k)
            temp2[j][k] = B * src[j][i + k] + b1 * temp2[j - 1][k] + b2 * temp2[j - 2][k] + b3 * temp2[j - 3][k];
        for (int k = 0; k < numcols; ++k) {
            a[k] = src[H - 1][i + k] + M[0][0] * (temp2[H - 1][k] - src[H - 1][i + k]) + M[0][1] * (temp2[H - 2][k] - src[H - 1][i + k]) + M[0][2] * (temp2[H - 3][k] - src[H - 1][i + k]);
            b[k] = src[H - 1][i + k] + M[1][0] * (temp2[H - 1][k] - src[H - 1][i + k]) + M[1][1] * (temp2[H - 2][k] - src[H - 1][i + k]) + M[1][2] * (temp2[H - 3][k] - src[H - 1][i + k]);
            c[k] = src[H - 1][i + k] + M[2][0] * (temp2[H - 1][k] - src[H - 1][i + k]) + M[2][1] * (temp2[H - 2][k] - src[H - 1][i + k]) + M[2][2] * (temp2[H - 3][k] - src[H - 1][i + k]);
        }
        for (int k = 0; k < numcols; ++k) {
            dst[H - 1][i + k] = mx(divBuffer[H - 1][i + k] / (temp2[H - 1][k] = a[k]), 0.f);
            dst[H - 2][i + k] = mx(divBuffer[H - 2][i + k] / (temp2[H - 2][k] = B * temp2[H - 2][k] + b1 * temp2[H - 1][k] + b2 * b[k] + b3 * c[k]), 0.f);
            dst[H - 3][i + k] = mx(divBuffer[H - 3][i + k] / (temp2[H - 3][k] = B * temp2[H - 3][k] + b1 * temp2[H - 2][k] + b2 * temp2[H - 1][k] + b3 * b[k]), 0.f);
        }
        for (int j = H - 4; j >= 0; --j) for (int k = 0; k < numcols; ++k)
            dst[j][i + k] = mx(divBuffer[j][i + k] / (temp2[j][k] = B * temp2[j][k] + b1 * temp2[j + 1][k] + b2 * temp2[j + 2][k] + b3 * temp2[j + 3][k]), 0.f);
    }
    }
    // 尾列串行补齐
    Plane<double> temp2(numcols, H);
    for (int i = W - (W % numcols); i < W; ++i) {
        temp2[0][0] = B * src[0][i] + b1 * src[0][i] + b2 * src[0][i] + b3 * src[0][i];
        temp2[1][0] = B * src[1][i] + b1 * temp2[0][0] + b2 * src[0][i] + b3 * src[0][i];
        temp2[2][0] = B * src[2][i] + b1 * temp2[1][0] + b2 * temp2[0][0] + b3 * src[0][i];
        for (int j = 3; j < H; ++j) temp2[j][0] = B * src[j][i] + b1 * temp2[j - 1][0] + b2 * temp2[j - 2][0] + b3 * temp2[j - 3][0];
        double A = src[H - 1][i] + M[0][0] * (temp2[H - 1][0] - src[H - 1][i]) + M[0][1] * (temp2[H - 2][0] - src[H - 1][i]) + M[0][2] * (temp2[H - 3][0] - src[H - 1][i]);
        double Bv = src[H - 1][i] + M[1][0] * (temp2[H - 1][0] - src[H - 1][i]) + M[1][1] * (temp2[H - 2][0] - src[H - 1][i]) + M[1][2] * (temp2[H - 3][0] - src[H - 1][i]);
        double C = src[H - 1][i] + M[2][0] * (temp2[H - 1][0] - src[H - 1][i]) + M[2][1] * (temp2[H - 2][0] - src[H - 1][i]) + M[2][2] * (temp2[H - 3][0] - src[H - 1][i]);
        dst[H - 1][i] = mx(divBuffer[H - 1][i] / (temp2[H - 1][0] = A), 0.f);
        dst[H - 2][i] = mx(divBuffer[H - 2][i] / (temp2[H - 2][0] = B * temp2[H - 2][0] + b1 * temp2[H - 1][0] + b2 * Bv + b3 * C), 0.f);
        dst[H - 3][i] = mx(divBuffer[H - 3][i] / (temp2[H - 3][0] = B * temp2[H - 3][0] + b1 * temp2[H - 2][0] + b2 * temp2[H - 1][0] + b3 * Bv), 0.f);
        for (int j = H - 4; j >= 0; --j) dst[j][i] = mx(divBuffer[j][i] / (temp2[j][0] = B * temp2[j][0] + b1 * temp2[j + 1][0] + b2 * temp2[j + 2][0] + b3 * temp2[j + 3][0]), 0.f);
    }
}
template <class T>
void gaussVerticalmult(T **src, T **dst, const int W, const int H, const double sigma)
{
    double b1, b2, b3, B, M[3][3];
    calculateYvVFactors<double>(sigma, b1, b2, b3, B, M);
    for (int i = 0; i < 3; ++i) for (int j = 0; j < 3; ++j) M[i][j] /= (1.0 + b1 - b2 + b3) * (1.0 + b2 + (b1 - b3) * b3);
    static const int numcols = 8;
    // 8 列块间独立；temp2 与 aa/bb/cc 暂存每线程一份
#ifdef _OPENMP
#pragma omp parallel if ((size_t)W * H >= 262144)
#endif
    {
    Plane<double> temp2(numcols, H);
    double aa[numcols], bb[numcols], cc[numcols];
#ifdef _OPENMP
#pragma omp for schedule(static)
#endif
    for (int i = 0; i < W - numcols + 1; i += numcols) {
        for (int k = 0; k < numcols; ++k) {
            temp2[0][k] = B * src[0][i + k] + b1 * src[0][i + k] + b2 * src[0][i + k] + b3 * src[0][i + k];
            temp2[1][k] = B * src[1][i + k] + b1 * temp2[0][k] + b2 * src[0][i + k] + b3 * src[0][i + k];
            temp2[2][k] = B * src[2][i + k] + b1 * temp2[1][k] + b2 * temp2[0][k] + b3 * src[0][i + k];
        }
        for (int j = 3; j < H; ++j) for (int k = 0; k < numcols; ++k)
            temp2[j][k] = B * src[j][i + k] + b1 * temp2[j - 1][k] + b2 * temp2[j - 2][k] + b3 * temp2[j - 3][k];
        for (int k = 0; k < numcols; ++k) {
            aa[k] = src[H - 1][i + k] + M[0][0] * (temp2[H - 1][k] - src[H - 1][i + k]) + M[0][1] * (temp2[H - 2][k] - src[H - 1][i + k]) + M[0][2] * (temp2[H - 3][k] - src[H - 1][i + k]);
            bb[k] = src[H - 1][i + k] + M[1][0] * (temp2[H - 1][k] - src[H - 1][i + k]) + M[1][1] * (temp2[H - 2][k] - src[H - 1][i + k]) + M[1][2] * (temp2[H - 3][k] - src[H - 1][i + k]);
            cc[k] = src[H - 1][i + k] + M[2][0] * (temp2[H - 1][k] - src[H - 1][i + k]) + M[2][1] * (temp2[H - 2][k] - src[H - 1][i + k]) + M[2][2] * (temp2[H - 3][k] - src[H - 1][i + k]);
        }
        for (int k = 0; k < numcols; ++k) {
            dst[H - 1][i + k] *= temp2[H - 1][k] = aa[k];
            dst[H - 2][i + k] *= temp2[H - 2][k] = B * temp2[H - 2][k] + b1 * temp2[H - 1][k] + b2 * bb[k] + b3 * cc[k];
            dst[H - 3][i + k] *= temp2[H - 3][k] = B * temp2[H - 3][k] + b1 * temp2[H - 2][k] + b2 * temp2[H - 1][k] + b3 * bb[k];
        }
        for (int j = H - 4; j >= 0; --j) for (int k = 0; k < numcols; ++k)
            dst[j][i + k] *= (temp2[j][k] = B * temp2[j][k] + b1 * temp2[j + 1][k] + b2 * temp2[j + 2][k] + b3 * temp2[j + 3][k]);
    }
    }
    // 尾列串行补齐
    Plane<double> temp2(numcols, H);
    for (int i = W - (W % numcols); i < W; ++i) {
        temp2[0][0] = B * src[0][i] + b1 * src[0][i] + b2 * src[0][i] + b3 * src[0][i];
        temp2[1][0] = B * src[1][i] + b1 * temp2[0][0] + b2 * src[0][i] + b3 * src[0][i];
        temp2[2][0] = B * src[2][i] + b1 * temp2[1][0] + b2 * temp2[0][0] + b3 * src[0][i];
        for (int j = 3; j < H; ++j) temp2[j][0] = B * src[j][i] + b1 * temp2[j - 1][0] + b2 * temp2[j - 2][0] + b3 * temp2[j - 3][0];
        double A = src[H - 1][i] + M[0][0] * (temp2[H - 1][0] - src[H - 1][i]) + M[0][1] * (temp2[H - 2][0] - src[H - 1][i]) + M[0][2] * (temp2[H - 3][0] - src[H - 1][i]);
        double Bv = src[H - 1][i] + M[1][0] * (temp2[H - 1][0] - src[H - 1][i]) + M[1][1] * (temp2[H - 2][0] - src[H - 1][i]) + M[1][2] * (temp2[H - 3][0] - src[H - 1][i]);
        double C = src[H - 1][i] + M[2][0] * (temp2[H - 1][0] - src[H - 1][i]) + M[2][1] * (temp2[H - 2][0] - src[H - 1][i]) + M[2][2] * (temp2[H - 3][0] - src[H - 1][i]);
        dst[H - 1][i] *= temp2[H - 1][0] = A;
        dst[H - 2][i] *= temp2[H - 2][0] = B * temp2[H - 2][0] + b1 * temp2[H - 1][0] + b2 * Bv + b3 * C;
        dst[H - 3][i] *= temp2[H - 3][0] = B * temp2[H - 3][0] + b1 * temp2[H - 2][0] + b2 * temp2[H - 1][0] + b3 * Bv;
        for (int j = H - 4; j >= 0; --j) dst[j][i] *= (temp2[j][0] = B * temp2[j][0] + b1 * temp2[j + 1][0] + b2 * temp2[j + 2][0] + b3 * temp2[j + 3][0]);
    }
}
enum eGaussType { GAUSS_STANDARD, GAUSS_DIV, GAUSS_MULT };
template <class T>
void gaussianBlur(T **src, T **dst, const int W, const int H, const double sigma,
                  eGaussType gausstype = GAUSS_STANDARD, T **buffer2 = nullptr)
{
    static constexpr double GAUSS_SKIP = 0.25, GAUSS_3X3_LIMIT = 0.6, GAUSS_5X5_LIMIT = 0.84, GAUSS_7X7_LIMIT = 1.15;
    if (sigma < GAUSS_SKIP) {
        if (src != dst) for (int i = 0; i < H; ++i) memcpy(dst[i], src[i], (size_t)W * sizeof(T));
    } else if (sigma < GAUSS_3X3_LIMIT) {
        double c0 = 1.0, c1 = std::exp(-0.5 * (SQR(1.0 / sigma))), c2 = std::exp(-SQR(1.0 / sigma));
        double sum = c0 + 4.0 * (c1 + c2); c0 /= sum; c1 /= sum; c2 /= sum;
        double b1 = std::exp(-1.0 / (2.0 * sigma * sigma)), bsum = 2.0 * b1 + 1.0; b1 /= bsum; double b0 = 1.0 / bsum;
        if (src != dst) {
            switch (gausstype) {
            case GAUSS_MULT: gauss3x3mult<T>(src, dst, W, H, c0, c1, c2, b0, b1); break;
            case GAUSS_DIV: gauss3x3div<T>(src, dst, buffer2, W, H, c0, c1, c2, b0, b1); break;
            case GAUSS_STANDARD: gauss3x3<T>(src, dst, W, H, c0, c1, c2, b0, b1); break;
            }
        } else {
            Plane<T> tmp(W, H);
            gauss3x3<T>(src, tmp, W, H, c0, c1, c2, b0, b1);
            for (int i = 0; i < H; ++i) memcpy(dst[i], tmp[i], (size_t)W * sizeof(T));
        }
    } else {
        switch (gausstype) {
        case GAUSS_MULT:
            if (sigma <= GAUSS_5X5_LIMIT && src != dst) gauss5x5mult<T>(src, dst, W, H, sigma);
            else if (sigma <= GAUSS_7X7_LIMIT && src != dst) gauss7x7mult<T>(src, dst, W, H, sigma);
            else { gaussHorizontal<T>(src, src, W, H, sigma); gaussVerticalmult<T>(src, dst, W, H, sigma); }
            break;
        case GAUSS_DIV:
            if (sigma <= GAUSS_5X5_LIMIT && src != dst) gauss5x5div<T>(src, dst, buffer2, W, H, sigma);
            else if (sigma <= GAUSS_7X7_LIMIT && src != dst) gauss7x7div<T>(src, dst, buffer2, W, H, sigma);
            else { gaussHorizontal<T>(src, dst, W, H, sigma); gaussVerticaldiv<T>(dst, dst, buffer2, W, H, sigma); }
            break;
        case GAUSS_STANDARD:
            gaussHorizontal<T>(src, dst, W, H, sigma);
            gaussVertical<T>(dst, dst, W, H, sigma);
            break;
        }
    }
}

// rt_algo.cc —— markImpulse（脉冲噪声标记）
void markImpulse(int width, int height, float **src, char **impulse, float thresh)
{
    Plane<float> lpf(width, height);
    gaussianBlur<float>(src, lpf, width, height, mx(2.f, thresh - 1.f));
    float impthr = mx(1.f, 5.5f - thresh);
    float impthrDiv24 = impthr / 24.0f;
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int i = 0; i < height; ++i) {
        int i1, j1, j;
        float hpfabs, hfnbrave;
        for (j = 0; j < 2; ++j) {
            hpfabs = std::fabs(src[i][j] - lpf[i][j]);
            for (i1 = mx(0, i - 2), hfnbrave = 0.f; i1 <= mn(i + 2, height - 1); ++i1)
                for (j1 = 0; j1 <= j + 2; ++j1) hfnbrave += std::fabs(src[i1][j1] - lpf[i1][j1]);
            impulse[i][j] = (hpfabs > ((hfnbrave - hpfabs) * impthrDiv24));
        }
        for (; j < width - 2; ++j) {
            hpfabs = std::fabs(src[i][j] - lpf[i][j]);
            for (i1 = mx(0, i - 2), hfnbrave = 0.f; i1 <= mn(i + 2, height - 1); ++i1)
                for (j1 = j - 2; j1 <= j + 2; ++j1) hfnbrave += std::fabs(src[i1][j1] - lpf[i1][j1]);
            impulse[i][j] = (hpfabs > ((hfnbrave - hpfabs) * impthrDiv24));
        }
        for (; j < width; ++j) {
            hpfabs = std::fabs(src[i][j] - lpf[i][j]);
            for (i1 = mx(0, i - 2), hfnbrave = 0.f; i1 <= mn(i + 2, height - 1); ++i1)
                for (j1 = j - 2; j1 < width; ++j1) hfnbrave += std::fabs(src[i1][j1] - lpf[i1][j1]);
            impulse[i][j] = (hpfabs > ((hfnbrave - hpfabs) * impthrDiv24));
        }
    }
}

// ---------------------------------------------------------------------------
// guidedfilter.cc / rescale.h / sleef.h —— 快速引导滤波
// ---------------------------------------------------------------------------
int calculate_subsampling(int w, int h, int r)
{
    if (r == 1) return 1;
    if (mx(w, h) <= 600) return 1;
    for (int s = 5; s > 0; --s) if (r % s == 0) return s;
    return LIM(r / 2, 2, 4);
}

// guidedfilter.cc:88-171 —— (2*rad+1)^2 窗口均值，边界收缩，double 累加
void box_mean(Plane<float> &d, const Plane<float> &s, int rad)
{
    const int W = s.W, H = s.H;
    if (rad <= 0) {
        if (&d != &s) for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) d[y][x] = s[y][x];
        return;
    }
    Plane<float> tmp(W, H);
    for (int y = 0; y < H; ++y) {
        const float *row = s[y];
        double acc = 0.0;
        for (int x = 0; x <= std::min(rad, W - 1); ++x) acc += row[x];
        for (int x = 0; x < W; ++x) {
            const int lo = std::max(0, x - rad), hi = std::min(W - 1, x + rad);
            tmp[y][x] = float(acc / double(hi - lo + 1));
            if (x + rad + 1 < W) acc += row[x + rad + 1];
            if (x - rad >= 0) acc -= row[x - rad];
        }
    }
    constexpr int BLOCK = 64;
    const int nblocks = (W + BLOCK - 1) / BLOCK;
    for (int blk = 0; blk < nblocks; ++blk) {
        const int x0 = blk * BLOCK, n = std::min(BLOCK, W - x0);
        double acc[BLOCK];
        for (int k = 0; k < n; ++k) acc[k] = 0.0;
        for (int y = 0; y <= std::min(rad, H - 1); ++y)
            for (int k = 0; k < n; ++k) acc[k] += tmp[y][x0 + k];
        for (int y = 0; y < H; ++y) {
            const int lo = std::max(0, y - rad), hi = std::min(H - 1, y + rad);
            const double inv = 1.0 / double(hi - lo + 1);
            for (int k = 0; k < n; ++k) d[y][x0 + k] = float(acc[k] * inv);
            if (y + rad + 1 < H) for (int k = 0; k < n; ++k) acc[k] += tmp[y + rad + 1][x0 + k];
            if (y - rad >= 0) for (int k = 0; k < n; ++k) acc[k] -= tmp[y - rad][x0 + k];
        }
    }
}

// rescale.h:28-51
inline float getBilinearValue(const Plane<float> &src, float x, float y)
{
    const int W = src.W, H = src.H;
    int xi = std::min((int)x, W - 1), yi = std::min((int)y, H - 1);
    float xf = x - xi, yf = y - yi;
    int xi1 = std::min(xi + 1, W - 1), yi1 = std::min(yi + 1, H - 1);
    float bl = src[yi][xi], br = src[yi][xi1], tl = src[yi1][xi], tr = src[yi1][xi1];
    float b = xf * br + (1.f - xf) * bl, t = xf * tr + (1.f - xf) * tl;
    return yf * t + (1.f - yf) * b;
}
void rescaleBilinear(const Plane<float> &src, Plane<float> &dst)
{
    const int Ws = src.W, Hs = src.H, Wd = dst.W, Hd = dst.H;
    float col_scale = float(Ws) / float(Wd), row_scale = float(Hs) / float(Hd);
    for (int y = 0; y < Hd; ++y) {
        float ymrs = y * row_scale;
        for (int x = 0; x < Wd; ++x) dst[y][x] = getBilinearValue(src, x * col_scale, ymrs);
    }
}

void guidedFilter(const Plane<float> &guide, const Plane<float> &src,
                  Plane<float> &dst, int r, float epsilon, int subsampling = 0)
{
    const int W = src.W, H = src.H;
    if (subsampling <= 0) subsampling = calculate_subsampling(W, H, r);
    enum Op { MUL, DIVEPSILON, ADD, SUB, ADDMUL, SUBMUL };
    const auto apply = [=](Op op, Plane<float> &res, const Plane<float> &a,
                           const Plane<float> &b, const Plane<float> *c = nullptr) {
        const int w = res.W, h = res.H;
        // 只在 guidedFilter 内部以子采样平面（≤0.1MP）被调用，纯串行——
        // 并行区对这种量级是纯开销（空闲线程在屏障上自旋反而拖慢计算）。
        for (int y = 0; y < h; ++y) for (int x = 0; x < w; ++x) {
            float aa = a[y][x], bb = b[y][x], rr;
            switch (op) {
            case MUL: rr = aa * bb; break;
            case DIVEPSILON: rr = aa / (bb + epsilon); break;
            case ADD: rr = aa + bb; break;
            case SUB: rr = aa - bb; break;
            case ADDMUL: rr = aa * bb + (*c)[y][x]; break;
            case SUBMUL: rr = (*c)[y][x] - (aa * bb); break;
            default: rr = 0; break;
            }
            res[y][x] = rr;
        }
    };
    const Plane<float> &I = guide, &p = src;
    Plane<float> &q = dst;
    const auto f_subsample = [](Plane<float> &d, const Plane<float> &s) {
        if (d.W == s.W && d.H == s.H) {
            for (int y = 0; y < s.H; ++y) for (int x = 0; x < s.W; ++x) d[y][x] = s[y][x];
        } else rescaleBilinear(s, d);
    };
    const int w = W / subsampling, h = H / subsampling;
    const auto f_mean = [](Plane<float> &d, Plane<float> &s, int rad) {
        rad = LIM(rad, 0, (std::min(s.W, s.H) - 1) / 2 - 1);
        box_mean(d, s, rad);
    };
    Plane<float> I1(w, h), p1(w, h);
    f_subsample(I1, I);
    f_subsample(p1, p);
    double sumI = 0.0, sumP = 0.0;
    for (int y = 0; y < h; ++y) {
        double ri = 0.0, rp = 0.0;
        for (int x = 0; x < w; ++x) { ri += I1[y][x]; rp += p1[y][x]; }
        sumI += ri; sumP += rp;
    }
    const float offI = float(sumI / double(w * h)), offP = float(sumP / double(w * h));
    for (int y = 0; y < h; ++y) for (int x = 0; x < w; ++x) { I1[y][x] -= offI; p1[y][x] -= offP; }
    float r1 = float(r) / subsampling;
    Plane<float> meanI(w, h); f_mean(meanI, I1, (int)r1);
    Plane<float> meanp(w, h); f_mean(meanp, p1, (int)r1);
    Plane<float> &corrIp = p1; apply(MUL, corrIp, I1, p1); f_mean(corrIp, corrIp, (int)r1);
    Plane<float> &corrI = I1; apply(MUL, corrI, I1, I1); f_mean(corrI, corrI, (int)r1);
    Plane<float> &varI = corrI; apply(SUBMUL, varI, meanI, meanI, &corrI);
    Plane<float> &covIp = corrIp; apply(SUBMUL, covIp, meanI, meanp, &corrIp);
    Plane<float> &a = varI; apply(DIVEPSILON, a, covIp, varI);
    Plane<float> &b = covIp; apply(SUBMUL, b, a, meanI, &meanp);
    Plane<float> &meana = a; f_mean(meana, a, (int)r1);
    Plane<float> &meanb = b; f_mean(meanb, b, (int)r1);
    const int Ws = meana.W, Hs = meana.H, Wd = q.W, Hd = q.H;
    const float col_scale = float(Ws) / float(Wd), row_scale = float(Hs) / float(Hd);
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < Hd; ++y) {
        float ymrs = y * row_scale;
        for (int x = 0; x < Wd; ++x)
            q[y][x] = getBilinearValue(meana, x * col_scale, ymrs) * (I[y][x] - offI) +
                      getBilinearValue(meanb, x * col_scale, ymrs) + offP;
    }
}
void guidedFilterLog(float base, Plane<float> &chan, int r, float eps, int subsampling = 0)
{
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < chan.H; ++y) for (int x = 0; x < chan.W; ++x)
        chan[y][x] = xlin2log(mx(chan[y][x], 0.f), base);
    guidedFilter(chan, chan, chan, r, eps, subsampling);
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < chan.H; ++y) for (int x = 0; x < chan.W; ++x)
        chan[y][x] = xlog2lin(mx(chan[y][x], 0.f), base);
}

// ---------------------------------------------------------------------------
// rng.h —— xoshiro++128 + Marsaglia polar（filmGrain/add_noise 用）
// ---------------------------------------------------------------------------
class RNG {
    uint32_t s[4];
    uint32_t rotl(uint32_t x, int k) const { return (x << k) | (x >> (32 - k)); }
    uint32_t next32()
    {
        const uint32_t result = rotl(s[0] + s[3], 7) + s[0];
        const uint32_t t = s[1] << 9;
        s[2] ^= s[0]; s[3] ^= s[1]; s[1] ^= s[2]; s[0] ^= s[3];
        s[2] ^= t; s[3] = rotl(s[3], 11);
        return result;
    }
public:
    explicit RNG(uint32_t seed) { s[0] = seed ? seed : 1; s[1] = s[2] = s[3] = 0; }
    uint32_t randint(uint32_t ub) { return next32() % ub; }
    float randfloat()
    {
        uint32_t ub = std::numeric_limits<int>::max();
        return float(double(randint(ub)) / double(ub));
    }
};
class NormalDistribution {
    float mean_, sd_, spare_; bool has_;
public:
    explicit NormalDistribution(float mean = 0, float sd = 1)
        : mean_(mean), sd_(sd), spare_(0), has_(false) {}
    float operator()(RNG &rng)
    {
        if (has_) { has_ = false; return spare_ * sd_ + mean_; }
        double u, v, s;
        do { u = rng.randfloat() * 2.f - 1.f; v = rng.randfloat() * 2.f - 1.f; s = u * u + v * v; }
        while (s >= 1.f || s == 0.f);
        s = std::sqrt(-2.f * std::log(s) / s);
        spare_ = (float)(v * s); has_ = true;
        return mean_ + sd_ * (float)(u * s);
    }
};

// ipsmoothing.cc 的 Convolution 用 FFTW；这里改为等价的直接空间卷积
// （边界钳位），核很小（半径 0.5..2.25），结果一致且无 FFTW 依赖。
struct DirectConvolution {
    Plane<float> kernel;
    int W, H;
    DirectConvolution(const Plane<float> &k, int w, int h) : kernel(k), W(w), H(h) {}
    void operator()(const Plane<float> &src, Plane<float> &dst) const
    {
        const int kw = kernel.W, kh = kernel.H, cx = kw / 2, cy = kh / 2;
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
            double acc = 0.0;
            for (int ky = 0; ky < kh; ++ky) {
                int sy = LIM(y + ky - cy, 0, H - 1);
                for (int kx = 0; kx < kw; ++kx) {
                    int sx = LIM(x + kx - cx, 0, W - 1);
                    acc += kernel[ky][kx] * src[sy][sx];
                }
            }
            dst[y][x] = (float)acc;
        }
    }
};

// ipsmoothing.cc:618-750 —— add_noise（filmGrain 的 NOISE 区域核心）
enum NoiseChannel { NC_L = 0, NC_LC = 1, NC_C = 2 };
void add_noise(Plane<float> &R, Plane<float> &G, Plane<float> &B,
               const Mat3 &ws, int strength, int coarseness, double scale,
               NoiseChannel chan, int oX, int oY, int fW, int fH)
{
    const int W = R.W, H = R.H;
    const float sf = LIM01(float(strength) / (chan == NC_L ? 200.f : 100.f)) / (float)scale;
    const float radius = (0.5f + 1.75f * float(coarseness) / 100.f) / (1.5f * (float)scale);
    RNG rng(42u + (unsigned)chan + (unsigned)coarseness +
            (unsigned)oY * (unsigned)fW + (unsigned)oX);
    Plane<float> kernel;
    {
        const int sz = (int)std::ceil(radius) * 2 + 1;
        kernel.resize(sz, sz);
        const int c = sz / 2;
        double totd = 0.0;
        for (int i = 0; i < sz; ++i) for (int j = 0; j < sz; ++j) {
            float r = std::sqrt(SQR(i - c) + SQR(j - c));
            float d = r - radius;
            kernel[i][j] = d < 0.f ? 1.f : mx(1.f - d, 0.f);
            totd += kernel[i][j];
        }
        const float tot = (float)totd;
        for (int i = 0; i < kernel.H; ++i) for (int j = 0; j < kernel.W; ++j) kernel[i][j] /= tot;
    }
    DirectConvolution conv(kernel, W, H);
    constexpr uint32_t normd_size = 5233;
    float normd[normd_size];
    NormalDistribution d;
    for (uint32_t i = 0; i < normd_size; ++i) normd[i] = d(rng);
    const auto noise = [&](Plane<float> &a, int ch) {
        constexpr float chan_sd[5] = {1.f, 0.7f, 1.f, 1.3f};
        const float c01 = float(coarseness) / 100.f;
        const float cc = 655.35f / (20.f + std::pow(c01, 0.5f) * 80.f);
        const float sd = chan_sd[ch];
        Plane<float> noisebuf(W, H);
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
            float v = a[y][x];
            float mu = mx(v, 0.f) * cc;
            float r = normd[rng.randint(normd_size)] * sd;
            float m = mu + std::sqrt(mu) * r;
            noisebuf[y][x] = m / cc - v;
        }
        conv(noisebuf, noisebuf);
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x)
            a[y][x] = mx(a[y][x] + sf * noisebuf[y][x], 0.f);
    };
    if (chan == NC_LC) { noise(R, 1); noise(G, 2); noise(B, 3); }
    else if (chan == NC_L) {
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x)
            rgb2yuv(R[y][x], G[y][x], B[y][x], G[y][x], R[y][x], B[y][x], ws);
        noise(G, 0);
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x)
            yuv2rgb(G[y][x], R[y][x], B[y][x], R[y][x], G[y][x], B[y][x], ws);
    } else {
        Plane<float> Y(W, H);
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
            float u, v; rgb2yuv(R[y][x], G[y][x], B[y][x], Y[y][x], u, v, ws);
        }
        noise(R, 1); noise(G, 2); noise(B, 3);
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
            float l, u, v;
            rgb2yuv(R[y][x], G[y][x], B[y][x], l, u, v, ws);
            yuv2rgb(Y[y][x], u, v, R[y][x], G[y][x], B[y][x], ws);
        }
    }
}

// ---------------------------------------------------------------------------
// wavelet.h / cplx_wavelet_level.h —— Daubechies 4 小波分解 / 重建
// （iplocalcontrast.cc 的 local_contrast_wavelets 依赖）
// ---------------------------------------------------------------------------
constexpr int kDaub4Len = 6, kDaub4Offset = 2;
const float kDaub4Anal[2][6] = {
    {0.f, 0.f, 0.34150635f, 0.59150635f, 0.15849365f, -0.091506351f},
    {-0.091506351f, -0.15849365f, 0.59150635f, -0.34150635f, 0.f, 0.f}};

struct WaveletLevel {
    int lvl, m_w, m_h, m_w2, m_h2, skip;
    bool subsamp_out;
    std::vector<float> wavbuf;
    float *wavcoeffs[4];

    WaveletLevel(float *src, float *dst, int level, int subsamp, int w, int h,
                 int skipcrop)
        : lvl(level), m_w(w), m_h(h), skip(1 << level),
          subsamp_out(((subsamp >> level) & 1) != 0)
    {
        if (subsamp) {
            skip = 1;
            for (int n = 0; n < level; ++n) skip *= 2 - ((subsamp >> n) & 1);
            skip /= skipcrop;
            if (skip < 1) skip = 1;
        }
        m_w2 = subsamp_out ? (w + 1) / 2 : w;
        m_h2 = subsamp_out ? (h + 1) / 2 : h;
        int n = m_w2 * m_h2;
        // ART 的 create() 把 3 个子带放在同一 3n 块里；level0 重建时 tmpLo
        // 复用 wavcoeffs[2] 并需要额外 2n 空间，因此这里多分配一段。
        wavbuf.assign((size_t)5 * n, 0.f);
        wavcoeffs[0] = nullptr;
        for (int j = 1; j < 4; ++j) wavcoeffs[j] = wavbuf.data() + (size_t)n * (j - 1);
        decompose(src, dst);
    }

    void analysisHaarH(const float *src, float *lo, float *hi, int width, int row) const
    {
        for (int i = 0; i < width - skip; ++i) {
            lo[row * width + i] = src[i] + src[i + skip];
            hi[row * width + i] = src[i] - src[i + skip];
        }
        for (int i = std::max(width - skip, skip); i < width; ++i) {
            lo[row * width + i] = src[i] + src[i - skip];
            hi[row * width + i] = src[i] - src[i - skip];
        }
    }
    void analysisHaarV(const float *src, float *lo, float *hi, int width, int height, int row) const
    {
        if (row < height - skip) {
            for (int j = 0; j < width; ++j) {
                lo[j] = 0.25f * (src[row * width + j] + src[(row + skip) * width + j]);
                hi[j] = 0.25f * (src[row * width + j] - src[(row + skip) * width + j]);
            }
        } else if (row >= std::max(height - skip, skip)) {
            for (int j = 0; j < width; ++j) {
                lo[j] = 0.25f * (src[row * width + j] + src[(row - skip) * width + j]);
                hi[j] = 0.25f * (src[row * width + j] - src[(row - skip) * width + j]);
            }
        }
    }
    void synthesisHaarH(const float *lo, const float *hi, float *dst, int width, int height) const
    {
        // 行间独立（读 lo/hi 同行、写 dst 同行）
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
        for (int k = 0; k < height; ++k) {
            for (int i = 0; i < skip; ++i) dst[k * width + i] = lo[k * width + i] + hi[k * width + i];
            for (int i = skip; i < width; ++i)
                dst[k * width + i] = 0.5f * (lo[k * width + i] + hi[k * width + i] +
                                             lo[k * width + i - skip] - hi[k * width + i - skip]);
        }
    }
    void synthesisHaarV(const float *lo, const float *hi, float *dst, int width, int height) const
    {
        // lo/hi 此时已完整（前一步 HaarH 的输出），行间独立写 dst
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
        for (int i = 0; i < skip; ++i) for (int j = 0; j < width; ++j)
            dst[width * i + j] = lo[i * width + j] + hi[i * width + j];
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
        for (int i = skip; i < height; ++i) for (int j = 0; j < width; ++j)
            dst[width * i + j] = 0.5f * (lo[i * width + j] + hi[i * width + j] +
                                         lo[(i - skip) * width + j] - hi[(i - skip) * width + j]);
    }
    void analysisSubsampH(float *src, float *lo, float *hi, float *fLo, float *fHi,
                          int taps, int offset, int srcwidth, int dstwidth, int row) const
    {
        for (int i = 0; i < srcwidth; i += 2) {
            float lv = 0.f, hv = 0.f;
            if (i > skip * taps && i < srcwidth - skip * taps) {
                for (int j = 0, l = -skip * offset; j < taps; ++j, l += skip) {
                    float v = src[i - l];
                    lv += fLo[j] * v; hv += fHi[j] * v;
                }
            } else {
                for (int j = 0; j < taps; ++j) {
                    int arg = mx(0, mn(i + skip * (offset - j), srcwidth - 1));
                    lv += fLo[j] * src[arg]; hv += fHi[j] * src[arg];
                }
            }
            lo[row * dstwidth + (i / 2)] = lv;
            hi[row * dstwidth + (i / 2)] = hv;
        }
    }
    void analysisSubsampV(float *src, float *lo, float *hi, float *fLo, float *fHi,
                          int taps, int offset, int width, int height, int row) const
    {
        if (row > skip * taps && row < height - skip * taps) {
            for (int k = 0; k < width; ++k) {
                float lv = 0.f, hv = 0.f;
                for (int j = 0, l = -skip * offset; j < taps; ++j, l += skip) {
                    lv += fLo[j] * src[(row - l) * width + k];
                    hv += fHi[j] * src[(row - l) * width + k];
                }
                lo[k] = lv; hi[k] = hv;
            }
        } else {
            for (int k = 0; k < width; ++k) {
                float lv = 0.f, hv = 0.f;
                for (int j = 0; j < taps; ++j) {
                    int arg = mx(0, mn(row + skip * (offset - j), height - 1)) * width + k;
                    lv += fLo[j] * src[arg]; hv += fHi[j] * src[arg];
                }
                lo[k] = lv; hi[k] = hv;
            }
        }
    }
    void synthesisSubsampH(float *lo, float *hi, float *dst, float *fLo, float *fHi,
                           int taps, int offset, int srcwidth, int dstwidth, int height) const
    {
        int shift = skip * (taps - offset - 1);
        // 行间独立（读 lo/hi、写 dst 同一行）
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
        for (int k = 0; k < height; ++k) {
            int i = 0;
            for (; i < std::min(skip * taps + 1, dstwidth); ++i) {
                float tot = 0.f;
                int i_src = (i + shift) / 2, begin = (i + shift) % 2;
                for (int j = begin, l = 0; j < taps; j += 2, l += skip) {
                    int arg = mx(0, mn(i_src - l, srcwidth - 1));
                    tot += fLo[j] * lo[k * srcwidth + arg] + fHi[j] * hi[k * srcwidth + arg];
                }
                dst[k * dstwidth + i] = tot;
            }
            for (; i < std::min(dstwidth - skip * taps, dstwidth); ++i) {
                float tot = 0.f;
                int i_src = (i + shift) / 2, begin = (i + shift) % 2;
                for (int j = begin, l = 0; j < taps; j += 2, l += skip)
                    tot += fLo[j] * lo[k * srcwidth + i_src - l] + fHi[j] * hi[k * srcwidth + i_src - l];
                dst[k * dstwidth + i] = tot;
            }
            for (; i < dstwidth; ++i) {
                float tot = 0.f;
                int i_src = (i + shift) / 2, begin = (i + shift) % 2;
                for (int j = begin, l = 0; j < taps; j += 2, l += skip) {
                    int arg = mx(0, mn(i_src - l, srcwidth - 1));
                    tot += fLo[j] * lo[k * srcwidth + arg] + fHi[j] * hi[k * srcwidth + arg];
                }
                dst[k * dstwidth + i] = tot;
            }
        }
    }
    void synthesisSubsampV(float *lo, float *hi, float *dst, float *fLo, float *fHi,
                           int taps, int offset, int width, int srcheight,
                           int dstheight, float blend) const
    {
        const float srcFactor = 1.f - blend;
        int shift = skip * (taps - offset - 1);
        // lo/hi 已完整（前一步 SubsampH 的输出），行间独立写 dst
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
        for (int i = 0; i < dstheight; ++i) {
            int i_src = (i + shift) / 2, begin = (i + shift) % 2;
            if (i > skip * taps && i < dstheight - skip * taps) {
                for (int k = 0; k < width; ++k) {
                    float tot = 0.f;
                    for (int j = begin, l = 0; j < taps; j += 2, l += skip)
                        tot += fLo[j] * lo[(i_src - l) * width + k] + fHi[j] * hi[(i_src - l) * width + k];
                    dst[width * i + k] = dst[width * i + k] * srcFactor + blend * 4.f * tot;
                }
            } else {
                for (int k = 0; k < width; ++k) {
                    float tot = 0.f;
                    for (int j = begin, l = 0; j < taps; j += 2, l += skip) {
                        int arg = mx(0, mn(i_src - l, srcheight - 1)) * width + k;
                        tot += fLo[j] * lo[arg] + fHi[j] * hi[arg];
                    }
                    dst[width * i + k] = dst[width * i + k] * srcFactor + blend * 4.f * tot;
                }
            }
        }
    }
    void decompose(float *src, float *dst)
    {
        // 行间独立（analysisHaarV 只读 src 的 row/row±skip，输出写 dst/系数的
        // 同一行）；tmpLo/tmpHi 是行尺寸暂存，每线程一份。
        float fV[2 * kDaub4Len], fH[2 * kDaub4Len];
        for (int n = 0; n < 2; ++n) for (int i = 0; i < kDaub4Len; ++i) {
            fV[kDaub4Len * n + i] = kDaub4Anal[n][i];
            fH[kDaub4Len * n + i] = kDaub4Anal[n][i];
        }
        if (subsamp_out) {
#ifdef _OPENMP
#pragma omp parallel
#endif
        {
        std::vector<float> tmpLo((size_t)m_w), tmpHi((size_t)m_w);
#ifdef _OPENMP
#pragma omp for schedule(static)
#endif
            for (int row = 0; row < m_h; row += 2) {
                analysisSubsampV(src, tmpLo.data(), tmpHi.data(), fV, fV + kDaub4Len,
                                 kDaub4Len, kDaub4Offset, m_w, m_h, row);
                analysisSubsampH(tmpLo.data(), dst, wavcoeffs[1], fH, fH + kDaub4Len,
                                 kDaub4Len, kDaub4Offset, m_w, m_w2, row / 2);
                analysisSubsampH(tmpHi.data(), wavcoeffs[2], wavcoeffs[3], fH, fH + kDaub4Len,
                                 kDaub4Len, kDaub4Offset, m_w, m_w2, row / 2);
            }
        }
        } else {
#ifdef _OPENMP
#pragma omp parallel
#endif
        {
        std::vector<float> tmpLo((size_t)m_w), tmpHi((size_t)m_w);
#ifdef _OPENMP
#pragma omp for schedule(static)
#endif
            for (int row = 0; row < m_h; ++row) {
                analysisHaarV(src, tmpLo.data(), tmpHi.data(), m_w, m_h, row);
                analysisHaarH(tmpLo.data(), dst, wavcoeffs[1], m_w, row);
                analysisHaarH(tmpHi.data(), wavcoeffs[2], wavcoeffs[3], m_w, row);
            }
        }
        }
    }
    void reconstruct(float *tmpLo, float *tmpHi, float *src, float *dst,
                     float blend = 1.f)
    {
        float fV[2 * kDaub4Len], fH[2 * kDaub4Len];
        for (int n = 0; n < 2; ++n) for (int i = 0; i < kDaub4Len; ++i) {
            fV[kDaub4Len * n + i] = kDaub4Anal[n][kDaub4Len - 1 - i];
            fH[kDaub4Len * n + i] = kDaub4Anal[n][kDaub4Len - 1 - i];
        }
        if (subsamp_out) {
            synthesisSubsampH(wavcoeffs[2], wavcoeffs[3], tmpHi, fH, fH + kDaub4Len,
                              kDaub4Len, kDaub4Offset, m_w2, m_w, m_h2);
            synthesisSubsampH(src, wavcoeffs[1], tmpLo, fH, fH + kDaub4Len,
                              kDaub4Len, kDaub4Offset, m_w2, m_w, m_h2);
            synthesisSubsampV(tmpLo, tmpHi, dst, fV, fV + kDaub4Len,
                              kDaub4Len, kDaub4Offset, m_w, m_h2, m_h, blend);
        } else {
            synthesisHaarH(wavcoeffs[2], wavcoeffs[3], tmpHi, m_w, m_h2);
            synthesisHaarH(src, wavcoeffs[1], tmpLo, m_w, m_h2);
            synthesisHaarV(tmpLo, tmpHi, dst, m_w, m_h);
        }
    }
};

struct WaveletDecomposition {
    float *coeff0 = nullptr;
    int lvltot = 0;
    std::vector<std::unique_ptr<WaveletLevel>> levels;
    // 每级 lopass 缓冲：levels[i] 的 dst，coeff0 指向最后一级的缓冲
    std::vector<std::vector<float>> lopass;

    WaveletDecomposition(float *src, int width, int height, int maxlvl,
                         int subsampling, int skipcrop)
    {
        size_t bufsz = (size_t)(width / 2 + 1) * (height / 2 + 1);
        lopass.resize(maxlvl);
        for (int lvl = 0; lvl < maxlvl; ++lvl) {
            lopass[lvl].assign(bufsz, 0.f);
            float *srcp = (lvl == 0) ? src : lopass[lvl - 1].data();
            float *dstp = lopass[lvl].data();
            int prevw = (lvl == 0) ? width : levels[lvl - 1]->m_w2;
            int prevh = (lvl == 0) ? height : levels[lvl - 1]->m_h2;
            levels.emplace_back(new WaveletLevel(srcp, dstp, lvl, subsampling,
                                                 prevw, prevh, skipcrop));
        }
        lvltot = maxlvl - 1;
        coeff0 = lopass.back().data();
    }
    int maxlevel() const { return lvltot + 1; }
    int level_W(int l) const { return levels[l]->m_w2; }
    int level_H(int l) const { return levels[l]->m_h2; }
    float **level_coeffs(int l) const { return levels[l]->wavcoeffs; }

    void reconstruct(float *dst, float blend = 1.f)
    {
        if (lvltot >= 1) {
            int width = levels[1]->m_w, height = levels[1]->m_h;
            std::vector<float> tmpHi((size_t)width * height);
            for (int lvl = lvltot; lvl > 0; --lvl) {
                float *tmpLo = levels[lvl]->wavcoeffs[2];
                levels[lvl]->reconstruct(tmpLo, tmpHi.data(), coeff0, coeff0, 1.f);
            }
        }
        int width = levels[0]->m_w, height = levels[0]->m_h2;
        float *tmpLo = levels[0]->wavcoeffs[2];
        std::vector<float> tmpHi((size_t)width * height);
        levels[0]->reconstruct(tmpLo, tmpHi.data(), coeff0, dst, blend);
    }
};

// ===========================================================================
// 12 个 STAGE 模块核心（全部计算步骤逐行照搬，params 已参数化）
// ===========================================================================

// ---- 1. ipexposure.cc:29-85 —— expcomp / exposure ----
void exposure_core(float **r, float **g, float **b, int W, int H,
                   bool enabled, float expcomp, float black)
{
    if (!enabled) return;
    const float exp_scale = pow_F(2.f, expcomp);
    const float blackv = black * 2000.f;
    float **chan[3] = {r, g, b};
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y)
        for (int x = 0; x < W; ++x)
            for (int c = 0; c < 3; ++c) {
                float &v = chan[c][y][x];
                v = std::max(v * exp_scale - blackv, 0.f);
            }
}

// ---- 2. ipchmixer.cc:43-140 —— get_mixer_matrix（四色法）----
// linalgebra.h：3x3 矩阵最小实现
struct M33 {
    double a[3][3];
    M33() { memset(a, 0, sizeof(a)); }
    M33(double v00, double v01, double v02, double v10, double v11, double v12,
        double v20, double v21, double v22)
    {
        a[0][0] = v00; a[0][1] = v01; a[0][2] = v02;
        a[1][0] = v10; a[1][1] = v11; a[1][2] = v12;
        a[2][0] = v20; a[2][1] = v21; a[2][2] = v22;
    }
    double *operator[](int i) { return a[i]; }
    const double *operator[](int i) const { return a[i]; }
};
M33 mat_inv(const M33 &m)
{
    double a = m[0][0], b = m[0][1], c = m[0][2],
           d = m[1][0], e = m[1][1], f = m[1][2],
           g = m[2][0], h = m[2][1], i = m[2][2];
    double A = e * i - f * h, B = -(d * i - f * g), C = d * h - e * g;
    double det = a * A + b * B + c * C;
    if (det == 0.0) return M33();
    return M33(A / det, -(b * i - c * h) / det, (b * f - c * e) / det,
               B / det, (a * i - c * g) / det, -(a * f - c * d) / det,
               C / det, -(a * h - b * g) / det, (a * e - b * d) / det);
}
M33 mat_mul(const M33 &x, const M33 &y)
{
    M33 r;
    for (int i = 0; i < 3; ++i) for (int j = 0; j < 3; ++j) {
        double s = 0.0;
        for (int k = 0; k < 3; ++k) s += x[i][k] * y[k][j];
        r[i][j] = s;
    }
    return r;
}
void get_mixer_matrix_core(const int *hue_tweak, const int *sat_tweak,
                           const Mat3 &ws,
                           float &rr, float &rg, float &rb,
                           float &gr, float &gg, float &gb,
                           float &br, float &bg, float &bb)
{
    constexpr float D65_x = 0.3127f, D65_y = 0.3290f;
    const auto rgb2xy = [&](const M33 &rgb) -> M33 {
        M33 xyz = mat_mul(M33(ws[0][0], ws[0][1], ws[0][2],
                              ws[1][0], ws[1][1], ws[1][2],
                              ws[2][0], ws[2][1], ws[2][2]), rgb);
        float sum = (float)(xyz[0][0] + xyz[1][0] + xyz[2][0]);
        if (sum == 0.f) return M33(D65_x, D65_y, 1.f - D65_x - D65_y, 0, 0, 0, 0, 0, 0);
        float x = xyz[0][0] / sum, y = xyz[1][0] / sum;
        return M33(x, y, 1.f - x - y, 0, 0, 0, 0, 0, 0);
    };
    const auto get_matrix = [](const M33 &rxy, const M33 &gxy, const M33 &bxy,
                               const M33 &white) -> M33 {
        M33 m(rxy[0][0], gxy[0][0], bxy[0][0],
              rxy[0][1], gxy[0][1], bxy[0][1],
              rxy[0][2], gxy[0][2], bxy[0][2]);
        M33 mi = mat_inv(m);
        M33 kr;
        for (int i = 0; i < 3; ++i) kr[i][0] = mi[i][0] * white[0][0] + mi[i][1] * white[0][1] + mi[i][2] * white[0][2];
        M33 krm;
        for (int i = 0; i < 3; ++i) krm[i][i] = kr[i][0];
        return mat_mul(m, krm);
    };
    M33 red(1, 0, 0, 0, 0, 0, 0, 0, 0), green(0, 0, 0, 1, 0, 0, 0, 0, 0),
        blue(0, 0, 0, 0, 0, 0, 1, 0, 0);
    M33 r_xy = rgb2xy(red), g_xy = rgb2xy(green), b_xy = rgb2xy(blue);
    M33 white(D65_x, D65_y, 1.f - D65_x - D65_y, 0, 0, 0, 0, 0, 0);
    M33 M = get_matrix(r_xy, g_xy, b_xy, white);
    const auto tweak = [&](const M33 &c, int hue, int sat, float hrange, float srange) -> M33 {
        const float x = (float)c[0][0], y = (float)c[0][1];
        float dx = x - D65_x, dy = y - D65_y;
        double radius = std::sqrt(dx * dx + dy * dy);
        double angle = std::atan2(dy, dx);
        const float dh = float(hue) / 100.f * 360.f * hrange;
        const float ds = 1.f + (float(sat) / 100.f * srange);
        radius *= ds;
        angle += dh;
        double px = radius * std::cos(angle) + D65_x;
        double py = radius * std::sin(angle) + D65_y;
        return M33(px, py, 1.0 - px - py, 0, 0, 0, 0, 0, 0);
    };
    M33 N = get_matrix(
        tweak(r_xy, hue_tweak[0], sat_tweak[0], 0.075f, 0.3f),
        tweak(g_xy, hue_tweak[1], sat_tweak[1], 0.1f, 0.5f),
        tweak(b_xy, hue_tweak[2], sat_tweak[2], 0.075f, 0.5f), white);
    M33 Minv = mat_inv(M);
    if (Minv[1][1] == 0.0) {
        rr = 1; rg = 0; rb = 0; gr = 0; gg = 1; gb = 0; br = 0; bg = 0; bb = 1;
    } else {
        M33 res = mat_mul(N, Minv);
        rr = (float)res[0][0]; rg = (float)res[0][1]; rb = (float)res[0][2];
        gr = (float)res[1][0]; gg = (float)res[1][1]; gb = (float)res[1][2];
        br = (float)res[2][0]; bg = (float)res[2][1]; bb = (float)res[2][2];
    }
}

// ipchmixer.cc:142-218 —— channelMixer
void channel_mixer_core(float **r, float **g, float **b, int W, int H,
                        bool enabled, const float *m)
{
    if (!enabled) return;
    const float RR = m[0], RG = m[1], RB = m[2];
    const float GR = m[3], GG = m[4], GB = m[5];
    const float BR = m[6], BG = m[7], BB = m[8];
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        float rv = r[y][x], gv = g[y][x], bv = b[y][x];
        r[y][x] = std::max(rv * RR + gv * RG + bv * RB, 0.f);
        g[y][x] = std::max(rv * GR + gv * GG + bv * GB, 0.f);
        b[y][x] = std::max(rv * BR + gv * BG + bv * BB, 0.f);
    }
}

// ---- 3. iphsl.cc:29-220 —— hslEqualizer ----
constexpr float RT_PI_F = 3.1415927f;
void toneEqGuide_impl(Plane<float> &Y, int regularization, double scale);

void hsl_core(float **r, float **g, float **b, int W, int H,
              bool enabled,
              const std::vector<double> &hpts, const std::vector<double> &spts,
              const std::vector<double> &lpts, float smoothing, double scale,
              const Mat3 &ws)
{
    if (!enabled) return;
    // setMode(YUV) + normalizeFloatTo1
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        float rv = r[y][x], gv = g[y][x], bv = b[y][x];
        float Yv, uv, vv;
        rgb2yuv(rv, gv, bv, Yv, uv, vv, ws);
        g[y][x] = Yv / 65535.f;
        b[y][x] = uv / 65535.f;
        r[y][x] = vv / 65535.f;
    }
    Plane<float> Y; Y.attachRows(g, W, H);
    Plane<float> mask(W, H);
    FlatCurve hcurve(hpts, true, (int)(CURVES_MIN_POLY_POINTS / scale));
    FlatCurve scurve(spts, true, (int)(CURVES_MIN_POLY_POINTS / scale));
    FlatCurve lcurve(lpts, true, (int)(CURVES_MIN_POLY_POINTS / scale));
    const float pi2 = 2.f * RT_PI_F;
    const auto hue01 = [=](float h) -> float {
        float v = h / pi2;
        if (v < 0.f) return 1.f + v;
        if (v > 1.f) return v - 1.f;
        return v;
    };
    const auto tolin = [](float yy, float base) -> float {
        float v = (yy - 0.5f) * 2.f;
        return SGN(v) * LIM01(xlog2lin(std::fabs(v), base));
    };
    const float smooth = std::pow(10.f, LIM01(smoothing / 10.f)) - 1.f;

#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        float h, s;
        float u = b[y][x], v = r[y][x];
        yuv2hsl(u, v, h, s);
        r[y][x] = h;
        b[y][x] = s;
    }

    if (!scurve.isIdentity()) {
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x)
            mask[y][x] = scurve.getVal(hue01(r[y][x]));
        const int radius = (int)(4 / scale * smooth + 0.5);
        constexpr float eps = 0.001f;
        if (radius > 0) guidedFilter(Y, mask, mask, radius, eps);
        FlatCurve coeff({FCT_MinMaxCPoints, 0.25, 0.0, 0.5, 0.18, 1, 1, 0, 0.35});
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
            float f = tolin(mask[y][x], 2.f);
            float s = 1.f + (f < 0 ? coeff.getVal(b[y][x]) : 1.f - coeff.getVal(b[y][x]));
            b[y][x] *= 1.f + SGN(f) * pow_F(LIM01(std::fabs(f)), s);
        }
    }
    if (!lcurve.isIdentity()) {
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x)
            mask[y][x] = lcurve.getVal(hue01(r[y][x]));
        const int radius = (int)(25 / scale * smooth + 0.5);
        constexpr float eps = 0.0001f;
        if (radius > 0) guidedFilter(Y, mask, mask, radius, eps);
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x)
            g[y][x] *= 1.f + tolin(mask[y][x], 10.f);
    }
    if (!hcurve.isIdentity()) {
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x)
            mask[y][x] = hcurve.getVal(hue01(r[y][x]));
        const int radius = (int)(4 / scale * smooth + 0.5);
        constexpr float eps = 0.001f;
        if (radius > 0) guidedFilter(Y, mask, mask, radius, eps);
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x)
            r[y][x] += tolin(mask[y][x], 32.f) * RT_PI_F;
    }
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        float h = r[y][x], s = b[y][x], u, v;
        hsl2yuv(h, s, u, v);
        b[y][x] = u * 65535.f;
        r[y][x] = v * 65535.f;
        g[y][x] *= 65535.f;
    }
    // setMode(RGB)
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        float Yv = g[y][x], u = b[y][x], v = r[y][x];
        yuv2rgb(Yv, u, v, r[y][x], g[y][x], b[y][x], ws);
    }
}

// ---- 4. iptoneequalizer.cc:66-375 —— toneEqualizer ----
void toneEqGuide_impl(Plane<float> &Y, int regularization, double scale)
{
    const int W = Y.W, H = Y.H;
    const auto log2 = [](float x) -> float { return xlogf(x) / xlogf(2.f); };
    const auto exp2 = [](float x) -> float { return pow_F(2.f, x); };
    const int detail = regularization > 0 ? 5 : 0;
    int radius = (int)(float(detail) / scale + 0.5f);
    float epsilon = 0.01f + 0.002f * mx(detail - 3, 0);
    if (radius > 0) guidedFilterLog(10.f, Y, radius, epsilon);
    if (regularization > 1) {
        Plane<float> Y2(W, H);
        constexpr float base_epsilon = 0.004f, base_posterization = 5.f;
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
            float l = LIM(log2(mx(Y[y][x], 1e-9f)), -16.f, 6.f);
            float ll = std::round(l * base_posterization) / base_posterization;
            Y2[y][x] = Y[y][x];
            Y[y][x] = exp2(ll);
        }
        radius = (int)(350.f / scale);
        epsilon = base_epsilon;
        guidedFilter(Y2, Y, Y, radius, epsilon);
        int reg = 5 - std::min(regularization, 4);
        if (reg > 1) guidedFilter(Y2, Y, Y, radius * (reg - 1), epsilon / 100.f);
    }
}

const std::vector<std::array<float, 3>> colormap = {
    {0.5f, 0.f, 0.5f}, {0.5f, 0.f, 0.5f}, {0.5f, 0.f, 0.5f},
    {0.5f, 0.f, 0.5f}, {0.5f, 0.f, 0.5f},
    {0.f, 0.f, 1.f}, {0.5f, 0.5f, 0.5f}, {1.f, 1.f, 0.f}, {1.f, 0.f, 0.f},
    {1.f, 0.f, 0.f}, {1.f, 0.f, 0.f}, {1.f, 0.f, 0.f}};

void tone_eq_impl(Plane<float> &R, Plane<float> &G, Plane<float> &B,
                  const int *bands, int regularization, double scale,
                  const Mat3 &ws, bool show_color_map)
{
    const int W = R.W, H = R.H;
    Plane<float> Y(W, H);
    const auto log2 = [](float x) -> float { return xlogf(x) / xlogf(2.f); };
    const auto exp2 = [](float x) -> float { return pow_F(2.f, x); };
    const float centers[12] = {-16.f, -14.f, -12.f, -10.f, -8.f, -6.f,
                               -4.f, -2.f, 0.f, 2.f, 4.f, 6.f};
    const auto conv = [&](int v, float lo, float hi) -> float {
        const float f = v < 0 ? lo : hi;
        return exp2(float(v) / 100.f * f);
    };
    const float factors[12] = {
        conv(bands[0], 2.f, 3.f), conv(bands[0], 2.f, 3.f), conv(bands[0], 2.f, 3.f),
        conv(bands[0], 2.f, 3.f), conv(bands[0], 2.f, 3.f), conv(bands[1], 2.f, 3.f),
        conv(bands[2], 2.5f, 2.5f), conv(bands[3], 3.f, 2.f), conv(bands[4], 3.f, 2.f),
        conv(bands[4], 3.f, 2.f), conv(bands[4], 3.f, 2.f), conv(bands[4], 3.f, 2.f)};
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x)
        Y[y][x] = LIM(rgbLuminance(R[y][x], G[y][x], B[y][x], ws), 1e-5f, 32.f);
    toneEqGuide_impl(Y, regularization, scale);
    const auto gauss = [](float b, float x) -> float { return xexpf(-SQR(x - b) / 4.0f); };
    float w_sum = 0.f;
    for (int i = 0; i < 12; ++i) w_sum += gauss(centers[i], 0.f);
    constexpr float luma_lo = -14.f, luma_hi = 4.f;
    const auto process_pixel = [&](float y) -> float {
        const float luma = LIM(log2(mx(y, 0.f)), luma_lo, luma_hi);
        float correction = 0.f;
        for (int c = 0; c < 12; ++c) correction += gauss(centers[c], luma) * factors[c];
        return correction / w_sum;
    };
    // show_colormap 路径：原版通过 lcms 将 colormap 转到工作空间；
    // 桥接版本直接采用 colormap（lcms monitor profile 已剥离）。
    std::vector<std::array<float, 3>> cur_colormap;
    if (show_color_map) cur_colormap = colormap;
    const auto process_colormap = [&](float y) -> std::array<float, 3> {
        std::array<float, 3> ret = {0.f, 0.f, 0.f};
        const float luma = LIM(log2(mx(y, 0.f)), luma_lo, luma_hi);
        for (int c = 0; c < 12; ++c) {
            float w = gauss(centers[c], luma);
            for (int i = 0; i < 3; ++i) ret[i] += w * cur_colormap[c][i];
        }
        for (int i = 0; i < 3; ++i) ret[i] = LIM01(ret[i] / w_sum);
        return ret;
    };
    if (show_color_map) {
        LUTf lut_r(65537), lut_g(65537), lut_b(65537);
        for (int i = 0; i < 65536; ++i) {
            float y = float(i) / 65535.f;
            auto rgb = process_colormap(y);
            lut_r[i] = rgb[0]; lut_g[i] = rgb[1]; lut_b[i] = rgb[2];
        }
        lut_r[65536] = cur_colormap.back()[0];
        lut_g[65536] = cur_colormap.back()[1];
        lut_b[65536] = cur_colormap.back()[2];
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
            int cY = (int)(Y[y][x] * 65535.f);
            R[y][x] = lut_r[cY]; G[y][x] = lut_g[cY]; B[y][x] = lut_b[cY];
        }
        return;
    }
    LUTf lut(65536);
    for (int i = 0; i < 65536; ++i) lut[i] = process_pixel(float(i) / 65535.f);
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        float cY = Y[y][x];
        float corr = cY > 1.f ? process_pixel(cY) : lut[cY * 65535.f];
        R[y][x] *= corr; G[y][x] *= corr; B[y][x] *= corr;
    }
}

bool tone_equalizer_core(float **r, float **g, float **b, int W, int H,
                         bool enabled, const int *bands, int regularization,
                         float pivot, double scale, const Mat3 &ws,
                         bool show_color_map)
{
    if (!enabled) return false;
    const float gain = 1.f / 65535.f * std::pow(2.f, -pivot);
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        r[y][x] *= gain; g[y][x] *= gain; b[y][x] *= gain;
    }
    Plane<float> R, G, B;
    R.attachRows(r, W, H); G.attachRows(g, W, H); B.attachRows(b, W, H);
    tone_eq_impl(R, G, B, bands, regularization, scale, ws, show_color_map);
    const float ig = show_color_map ? 65535.f : 1.f / gain;
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        r[y][x] *= ig; g[y][x] *= ig; b[y][x] *= ig;
    }
    return show_color_map;
}

// ---- 5. ipsaturation.cc:30-83 —— saturationVibrance ----
void saturation_vibrance_core(float **r, float **g, float **b, int W, int H,
                              bool enabled, float saturation_param,
                              float vibrance_param, const Mat3 &ws)
{
    if (!enabled || (saturation_param == 0.f && vibrance_param == 0.f)) return;
    const float saturation = 1.f + saturation_param / 100.f;
    const float vibrance = 1.f - vibrance_param / 1000.f;
    const float noise = pow_F(2.f, -16.f);
    const bool vib = vibrance_param != 0.f;
    const auto apply_vibrance = [&](float x, float v) -> float {
        float ax = std::fabs(x / 65535.f);
        if (ax > noise) return SGN(x) * pow_F(ax, v) * 65535.f;
        return x;
    };
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        float &rv = r[y][x], &gv = g[y][x], &bv = b[y][x];
        float l = rgbLuminance(rv, gv, bv, ws);
        float rl = rv - l, gl = gv - l, bl = bv - l;
        if (vib) { rl = apply_vibrance(rl, vibrance); gl = apply_vibrance(gl, vibrance); bl = apply_vibrance(bl, vibrance); }
        rv = mx(l + saturation * rl, noise);
        gv = mx(l + saturation * gl, noise);
        bv = mx(l + saturation * bl, noise);
    }
}

// ---- 6. iplabadjustments.cc:36-365 —— labAdjustments ----
void fillCurveArray(DiagonalCurve *dc, LUTf &out, int skip, bool needed)
{
    if (needed) {
        for (int i = 0; i <= 0xffff; i += (i < 0xffff - skip ? skip : 1)) {
            float val = (float)i / 65535.f;
            val = (float)dc->getVal(val);
            out[i] = val;
        }
        if (skip > 1) {
            float skipmul = 1.f / (float)skip;
            for (int i = 0; i <= 0x10000 - skip; i += skip)
                for (int j = 1; j < skip; ++j)
                    out[i + j] = (out[i] * (skip - j) + out[i + skip] * j) * skipmul;
        }
        out *= 65535.f;
    } else out.makeIdentity();
}
void get_L_curve(LUTf &out, int brightness, int contrast,
                 const std::vector<double> &curve, const LUTu &histogram, int skip)
{
    if (brightness) {
        std::vector<double> pts = {DCT_NURBS, 0.0, 0.0, 0.1,
            0.1 + std::fabs(brightness) / 150.0, 0.7,
            std::min(1.0, 0.7 + std::fabs(brightness) / 300.0), 1.0, 1.0};
        if (brightness < 0) { std::swap(pts[3], pts[4]); std::swap(pts[5], pts[6]); }
        DiagonalCurve brightcurve(pts, CURVES_MIN_POLY_POINTS / skip);
        for (int i = 0; i < 32768; ++i) {
            float val = (float)i / 32767.f;
            val = (float)brightcurve.getVal(val);
            out[i] = LIM01(val);
        }
    } else out.makeIdentity(32767.f);
    if (contrast) {
        int sum = 0;
        float avg = 0.f;
        for (int i = 0; i < 32768; ++i) { avg += out[i] * (float)histogram[i]; sum += histogram[i]; }
        std::vector<double> pts;
        if (sum) {
            avg /= sum;
            pts = {DCT_NURBS, 0.0, 0.0,
                   avg - avg * (0.6 - contrast / 250.0), avg - avg * (0.6 + contrast / 250.0),
                   avg + (1 - avg) * (0.6 - contrast / 250.0),
                   avg + (1 - avg) * (0.6 + contrast / 250.0), 1.0, 1.0};
        } else pts = {DCT_NURBS, 0.0, 1.0, 1.0, 1.0};
        DiagonalCurve contrastcurve(pts, CURVES_MIN_POLY_POINTS / skip);
        for (int i = 0; i < 32768; ++i) out[i] = (float)contrastcurve.getVal(out[i]);
    }
    std::unique_ptr<DiagonalCurve> tcurve;
    if (!curve.empty() && curve[0] != 0) tcurve.reset(new DiagonalCurve(curve, CURVES_MIN_POLY_POINTS / skip));
    if (tcurve && tcurve->isIdentity()) tcurve = nullptr;
    if (tcurve) {
        for (int i = 0; i < 32768; ++i) out[i] = 32767.f * (float)tcurve->getVal(out[i]);
    } else out *= 32767.f;
    for (int i = 32768; i < 32770; ++i) out[i] = (float)i;
}
void get_ab_curves(LUTf &aout, LUTf &bout, const std::vector<double> &acurve,
                   const std::vector<double> &bcurve, int skip)
{
    std::unique_ptr<DiagonalCurve> dc;
    if (!acurve.empty() && acurve[0] != 0) dc.reset(new DiagonalCurve(acurve, CURVES_MIN_POLY_POINTS / skip));
    fillCurveArray(dc.get(), aout, skip, dc && !dc->isIdentity());
    dc = nullptr;
    if (!bcurve.empty() && bcurve[0] != 0) dc.reset(new DiagonalCurve(bcurve, CURVES_MIN_POLY_POINTS / skip));
    fillCurveArray(dc.get(), bout, skip, dc && !dc->isIdentity());
}
void lab_adjustments_core(float **L, float **a, float **bb, int W, int H,
                          bool enabled, int brightness, int contrast,
                          float chromaticity,
                          const std::vector<double> &lcurvePts,
                          const std::vector<double> &acurvePts,
                          const std::vector<double> &bcurvePts, double scale)
{
    if (!enabled) return;
    LUTu hist16(65536);
    LUTf lcurve(32770, 0.f), acurve(65536), bcurve(65536);
    if (contrast != 0) {
        hist16.clear();
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x)
            hist16[LIM((int)L[y][x], 0, 65535)]++;
    }
    get_L_curve(lcurve, brightness, contrast, lcurvePts, hist16, (int)scale);
    get_ab_curves(acurve, bcurve, acurvePts, bcurvePts, (int)scale);
    const float chroma = (chromaticity + 100.f) / 100.f;
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        float &lv = L[y][x], &av = a[y][x], &bv = bb[y][x];
        lv = lcurve[lv];
        av = (acurve[av + 32768.f] - 32768.f) * chroma;
        bv = (bcurve[bv + 32768.f] - 32768.f) * chroma;
    }
}

// ---- 7. iprgbcurves.cc:29-151 —— rgbCurves ----
void rgb_curves_core(float **r, float **g, float **b, int W, int H,
                     bool enabled,
                     const std::vector<double> &rc, const std::vector<double> &gc,
                     const std::vector<double> &bc, double scale)
{
    if (!enabled) return;
    const auto RGBCurve = [&](const std::vector<double> &pts, LUTf &out) {
        std::unique_ptr<DiagonalCurve> tcurve;
        if (!pts.empty() && pts[0] != 0)
            tcurve.reset(new DiagonalCurve(pts, (int)(CURVES_MIN_POLY_POINTS / scale)));
        if (tcurve && tcurve->isIdentity()) tcurve = nullptr;
        if (tcurve) {
            out.resize(65536, 0.f);
            const GammaTables &gt = gammaTables();
            for (int i = 0; i < 65536; ++i) {
                float val = gt.gamma2curve(i) / 65535.f;
                val = (float)tcurve->getVal(val);
                out[i] = gt.igammatab_srgb(val * 65535.f);
            }
        } else out.reset();
    };
    LUTf rCurve, gCurve, bCurve;
    RGBCurve(rc, rCurve); RGBCurve(gc, gCurve); RGBCurve(bc, bCurve);
    if (rCurve || gCurve || bCurve) {
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
            if (rCurve) r[y][x] = rCurve[r[y][x]];
            if (gCurve) g[y][x] = gCurve[g[y][x]];
            if (bCurve) b[y][x] = bCurve[b[y][x]];
        }
    }
}

// ---- 8. ipsoftlight.cc:31-80 —— softLight ----
void soft_light_core(float **r, float **g, float **b, int W, int H,
                     bool enabled, float strength)
{
    if (!enabled || strength <= 0.f) return;
    const float blend = strength / 100.f;
    const GammaTables &gt = gammaTables();
    const auto sl = [&](float x) -> float {
        float v = gt.gamma_srgb((int)x) / MAXVALF;
        float v2 = v * v, v22 = v2 * 2.f;
        v = v2 + v22 - v22 * v;
        return intp(blend, gt.igamma_srgb((int)(v * MAXVALF)), x);
    };
    LUTf f(65536);
    for (int i = 0; i < 65536; ++i) f[i] = sl((float)i);
    const auto apply = [&](float x) -> float { return x <= 65535.f ? f[x] : x; };
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        r[y][x] = apply(r[y][x]); g[y][x] = apply(g[y][x]); b[y][x] = apply(b[y][x]);
    }
}

// ---- 9. impulse_denoise.cc:36-197 —— impulsedenoise ----
void impulse_nr(float **L, float **a, float **bb, int width, int height, double thresh)
{
    std::vector<std::vector<char>> impbuf(1, std::vector<char>((size_t)width * height));
    std::vector<char *> impish(height);
    impish[0] = impbuf[0].data();
    for (int i = 1; i < height; ++i) impish[i] = impish[i - 1] + width;
    markImpulse(width, height, L, impish.data(), (float)thresh);
    const float eps = 1.0f;
    for (int i = 0; i < height; ++i) {
        int i1, j1, j;
        float wtdsum[3], dirwt, norm;
        for (j = 0; j < 2; ++j) {
            if (!impish[i][j]) continue;
            norm = 0.f; wtdsum[0] = wtdsum[1] = wtdsum[2] = 0.f;
            for (i1 = mx(0, i - 2); i1 <= mn(i + 2, height - 1); ++i1)
                for (j1 = 0; j1 <= j + 2; ++j1) {
                    if (impish[i1][j1]) continue;
                    dirwt = 1.f / (SQR(L[i1][j1] - L[i][j]) + eps);
                    wtdsum[0] += dirwt * L[i1][j1];
                    wtdsum[1] += dirwt * a[i1][j1];
                    wtdsum[2] += dirwt * bb[i1][j1];
                    norm += dirwt;
                }
            if (norm) { L[i][j] = wtdsum[0] / norm; a[i][j] = wtdsum[1] / norm; bb[i][j] = wtdsum[2] / norm; }
        }
        for (; j < width - 2; ++j) {
            if (!impish[i][j]) continue;
            norm = 0.f; wtdsum[0] = wtdsum[1] = wtdsum[2] = 0.f;
            for (i1 = mx(0, i - 2); i1 <= mn(i + 2, height - 1); ++i1)
                for (j1 = j - 2; j1 <= j + 2; ++j1) {
                    if (impish[i1][j1]) continue;
                    dirwt = 1.f / (SQR(L[i1][j1] - L[i][j]) + eps);
                    wtdsum[0] += dirwt * L[i1][j1];
                    wtdsum[1] += dirwt * a[i1][j1];
                    wtdsum[2] += dirwt * bb[i1][j1];
                    norm += dirwt;
                }
            if (norm) { L[i][j] = wtdsum[0] / norm; a[i][j] = wtdsum[1] / norm; bb[i][j] = wtdsum[2] / norm; }
        }
        for (; j < width; ++j) {
            if (!impish[i][j]) continue;
            norm = 0.f; wtdsum[0] = wtdsum[1] = wtdsum[2] = 0.f;
            for (i1 = mx(0, i - 2); i1 <= mn(i + 2, height - 1); ++i1)
                for (j1 = j - 2; j1 < width; ++j1) {
                    if (impish[i1][j1]) continue;
                    dirwt = 1.f / (SQR(L[i1][j1] - L[i][j]) + eps);
                    wtdsum[0] += dirwt * L[i1][j1];
                    wtdsum[1] += dirwt * a[i1][j1];
                    wtdsum[2] += dirwt * bb[i1][j1];
                    norm += dirwt;
                }
            if (norm) { L[i][j] = wtdsum[0] / norm; a[i][j] = wtdsum[1] / norm; bb[i][j] = wtdsum[2] / norm; }
        }
    }
}
void impulsedenoise_core(float **L, float **a, float **bb, int W, int H,
                         bool enabled, float thresh, double scale)
{
    if (!enabled || W < 8 || H < 8 || scale < 0.5) return;
    float t = thresh / (float)scale;
    impulse_nr(L, a, bb, W, H, t / 20.0);
}

// ---- 10. PF_correct_RT.cc:47-244 —— defringe ----
void pf_correct_rt_impl(float **L, float **a, float **bb, int W, int H,
                        double radius, int thresh, const std::vector<double> &huecurve)
{
    std::unique_ptr<FlatCurve> chCurve;
    if (huecurve.size() && (int)huecurve.at(0) > FCT_Linear)
        chCurve.reset(new FlatCurve(huecurve));
    Plane<float> fringeFlat((size_t)W * H, 1);
    float *fringe = fringeFlat[0];
    Plane<float> tmpa(W, H), tmpb(W, H);
    gaussianBlur<float>(a, tmpa, W, H, radius);
    gaussianBlur<float>(bb, tmpb, W, H, radius);
    double chromave = 0.0;
    for (int i = 0; i < H; ++i) for (int j = 0; j < W; ++j) {
        float chromaChfactor = 1.f;
        if (chCurve) {
            const float HH = xatan2f(bb[i][j], a[i][j]);
            float chparam = (float)chCurve->getVal(huelab_to_huehsv2(HH)) - 0.5f;
            if (chparam < 0.f) chparam *= 2.f;
            chromaChfactor = SQR(1.f + chparam);
        }
        const float chroma = chromaChfactor *
            (SQR(a[i][j] - tmpa[i][j]) + SQR(bb[i][j] - tmpb[i][j]));
        chromave += chroma;
        fringe[i * W + j] = chroma;
    }
    chromave /= (double)(H * W);
    if (chromave > 0.0) {
        for (int j = 0; j < W * H; ++j) fringe[j] = 1.f / (fringe[j] + (float)chromave);
        const float threshfactor = 1.f / (SQR(thresh / 33.f) * (float)chromave * 5.0f + (float)chromave);
        const int halfwin = (int)std::ceil(2 * radius) + 1;
        for (int i = 0; i < H; ++i) {
            int j = 0;
            for (; j < halfwin - 1; ++j) {
                if (fringe[i * W + j] < threshfactor) {
                    float atot = 0.f, btot = 0.f, norm = 0.f;
                    for (int i1 = std::max(0, i - halfwin + 1); i1 < std::min(H, i + halfwin); ++i1)
                        for (int j1 = 0; j1 < j + halfwin; ++j1) {
                            const float wt = fringe[i1 * W + j1];
                            atot += wt * a[i1][j1]; btot += wt * bb[i1][j1]; norm += wt;
                        }
                    a[i][j] = atot / norm; bb[i][j] = btot / norm;
                }
            }
            for (; j < W - halfwin + 1; ++j) {
                if (fringe[i * W + j] < threshfactor) {
                    float atot = 0.f, btot = 0.f, norm = 0.f;
                    for (int i1 = std::max(0, i - halfwin + 1); i1 < std::min(H, i + halfwin); ++i1)
                        for (int j1 = j - halfwin + 1; j1 < j + halfwin; ++j1) {
                            const float wt = fringe[i1 * W + j1];
                            atot += wt * a[i1][j1]; btot += wt * bb[i1][j1]; norm += wt;
                        }
                    a[i][j] = atot / norm; bb[i][j] = btot / norm;
                }
            }
            for (; j < W; ++j) {
                if (fringe[i * W + j] < threshfactor) {
                    float atot = 0.f, btot = 0.f, norm = 0.f;
                    for (int i1 = std::max(0, i - halfwin + 1); i1 < std::min(H, i + halfwin); ++i1)
                        for (int j1 = j - halfwin + 1; j1 < W; ++j1) {
                            const float wt = fringe[i1 * W + j1];
                            atot += wt * a[i1][j1]; btot += wt * bb[i1][j1]; norm += wt;
                        }
                    a[i][j] = atot / norm; bb[i][j] = btot / norm;
                }
            }
        }
    }
}
void defringe_core(float **L, float **a, float **bb, int W, int H,
                   bool enabled, float radius, int thresh, double scale,
                   const std::vector<double> &huecurve)
{
    (void)L;
    if (!enabled || W < 8 || H < 8) return;
    pf_correct_rt_impl(L, a, bb, W, H, radius / scale, thresh, huecurve);
}

// ---- 11. ipgrain.cc:32-97 —— filmGrain（guidedSmoothing 的 NOISE 区域）----
void film_grain_core(float **r, float **g, float **b, int W, int H,
                     bool enabled, int strength, int iso, int color,
                     double scale, int pipeline_kind, const Mat3 &ws,
                     int oX, int oY, int fW, int fH)
{
    if (!enabled) return;
    // ProcParamsOverride：iso_min=20, iso_max=6400
    constexpr int iso_min = 20, iso_max = 6400;
    int coarseness = (int)(LIM01(float(iso - iso_min + 1) / float(iso_max - iso_min)) * 100.f + 0.5f);
    const int nlevels = (pipeline_kind == 1) ? 3 : (int)std::ceil(3 / scale);
    // guidedSmoothing：setMode(RGB) + normalizeFloatTo1
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        r[y][x] /= 65535.f; g[y][x] /= 65535.f; b[y][x] /= 65535.f;
    }
    Plane<float> R, G, B;
    R.attachRows(r, W, H); G.attachRows(g, W, H); B.attachRows(b, W, H);
    // cur_pipeline == OUTPUT || PREVIEW 才施加噪声
    if (pipeline_kind == 1 || pipeline_kind == 2) {
        if (color) add_noise(R, G, B, ws, strength / 2, coarseness / 2, scale, NC_LC, oX, oY, fW, fH);
        for (int i = 0; i < nlevels; ++i)
            add_noise(R, G, B, ws, strength / (nlevels - i), coarseness / (i + 1),
                      scale, NC_L, oX, oY, fW, fH);
    }
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        r[y][x] *= 65535.f; g[y][x] *= 65535.f; b[y][x] *= 65535.f;
    }
}

// ---- 12. iplogenc.cc:38-408 —— logEncoding ----
float find_gray(float source_gray, float target_gray)
{
    if (source_gray <= 0.f) return 0.f;
    const auto f = [=](float x) -> float {
        return std::pow(x, source_gray) - 1 - target_gray * x + target_gray;
    };
    float lo = 1.f;
    while (f(lo) <= 0.f) lo *= 2.f;
    float hi = lo * 2.f;
    while (f(hi) >= 0.f) hi *= 2.f;
    if (std::isinf(hi)) return 0.f;
    for (int iter = 0; iter < 100; ++iter) {
        float mid = lo + (hi - lo) / 2.f, v = f(mid);
        if (std::fabs(v) < 1e-4f || (hi - lo) / lo <= 1e-4f) return mid;
        if (v > 0.f) lo = mid; else hi = mid;
    }
    return 0.f;
}
inline float power_norm(float r, float g, float b)
{
    r = std::fabs(r); g = std::fabs(g); b = std::fabs(b);
    float r2 = SQR(r), g2 = SQR(g), b2 = SQR(b);
    float d = r2 + g2 + b2, n = r * r2 + g * g2 + b * b2;
    return n / std::max(d, 1e-12f);
}
inline float log_norm(float r, float g, float b, const Mat3 &ws)
{
    constexpr float hi = std::numeric_limits<float>::max() / 100.f;
    return std::min(hi, power_norm(r, g, b) / 2.f + rgbLuminance(r, g, b, ws) / 2.f);
}
inline float ev2gray(float ev) { return std::pow(2.f, -ev + std::log2(0.18f)); }
inline float gray2ev(float gray) { return std::log2(0.18f / gray); }

struct LogEncParams {
    float gain, blackEv, whiteEv, targetGray;
    int satcontrol, highlightCompression, regularization;
};

void log_encode_impl(Plane<float> &rgb, int W, int H, const LogEncParams &lp,
                     double scale, int full_width, int full_height, const Mat3 &ws)
{
    if (!lp.satcontrol && lp.highlightCompression == 0) { /* 继续：log 编码本身仍要执行 */ }
    const float gray = ev2gray(lp.gain);
    const float shadows_range = lp.blackEv;
    const float dynamic_range = std::max(lp.whiteEv - lp.blackEv, 0.5f);
    const float noise = pow_F(2.f, -16.f);
    const float log2 = xlogf(2.f);
    const float base = (lp.targetGray > 1 && lp.targetGray < 100 && dynamic_range > 0)
        ? find_gray(std::fabs(lp.blackEv) / dynamic_range, lp.targetGray / 100.f) : 0.f;
    const float linbase = mx(base, 0.f);
    const bool satcontrol = lp.satcontrol != 0;
    const bool hlcompr = lp.highlightCompression > 0;
    const float hlcompr_factor = LIM01(float(lp.highlightCompression) / 100.f);
    constexpr float compr_l = 1.01f, compr_t = 0.8f;
    const float compr_p = std::max(hlcompr_factor, 0.1f);
    const float compr_s = (compr_l - compr_t) /
        std::pow(std::pow((1.f - compr_t) / (compr_l - compr_t), -compr_p) - 1.f, 1.f / compr_p);
    const auto compr = [&](float x) -> float {
        if (x < compr_t) return x;
        float n = (x - compr_t) / compr_s;
        float d = std::pow(1.f + std::pow((x - compr_t) / compr_s, compr_p), 1.f / compr_p);
        float res = compr_t + compr_s * n / d;
        if (hlcompr_factor < 0.1f) res = intp(hlcompr_factor * 10.f, res, x);
        return res;
    };
    const auto apply = [&](float x) -> float {
        x = mx(x, noise);
        x = mx(x / gray, noise);
        if (hlcompr) x = compr(x);
        x = mx((xlogf(x) / log2 - shadows_range) / dynamic_range, noise);
        if (linbase > 0.f) x = xlog2lin(x, linbase);
        return x;
    };
    const auto sf = [](float s, float c) -> float {
        if (c > mx(0.f, 1.f / 65536.f)) return 1.f - std::min(std::fabs(s) / c, 1.f);
        return 0.f;
    };
    const auto apply_sat = [&](float &rv, float &gv, float &bv, float f) {
        float ll = rgbLuminance(rv, gv, bv, ws);
        float rl = rv - ll, gl = gv - ll, bl = bv - ll;
        float s = intp(mx(mx(sf(rl, rv), sf(gl, gv)), sf(bl, bv)),
                       pow_F(f, 0.3f) * 0.6f + 0.4f, 1.f);
        rv = ll + s * rl; gv = ll + s * gl; bv = ll + s * bl;
    };
    if (lp.regularization == 0) {
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
            float rv = rgb[y][x], gv = rgb[y][x + W], bv = rgb[y][x + 2 * W];
            float m = log_norm(rv / 65535.f, gv / 65535.f, bv / 65535.f, ws);
            if (m > noise) {
                float mm = apply(m), f = mm / m;
                rv *= f; bv *= f; gv *= f;
                if (satcontrol && f < 1.f) apply_sat(rv, gv, bv, f);
            }
            rgb[y][x] = rv; rgb[y][x + W] = gv; rgb[y][x + 2 * W] = bv;
        }
    } else {
        Plane<float> Y(W, H);
        {
            constexpr float base_posterization = 20.f, lo = 1e-5f, hi = 128.f;
            Plane<float> Y2(W, H);
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
            for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
                Y2[y][x] = log_norm(rgb[y][x], rgb[y][x + W], rgb[y][x + 2 * W], ws) / 65535.f;
                Y2[y][x] = LIM(Y2[y][x], lo, hi);
                float l = xlogf(Y2[y][x]);
                float ll = std::round(l * base_posterization) / base_posterization;
                Y[y][x] = xexpf(ll);
            }
            const float radius = mx(mx(full_width, W), mx(full_height, H)) / 30.f;
            const float epsilon = 0.005f;
            guidedFilter(Y2, Y, Y, (int)radius, epsilon);
        }
        const float blend = LIM01(float(lp.regularization) / 100.f);
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
            float &rv = rgb[y][x], &gv = rgb[y][x + W], &bv = rgb[y][x + 2 * W];
            float t = Y[y][x], t2;
            if (t > noise && (t2 = log_norm(rv / 65535.f, gv / 65535.f, bv / 65535.f, ws)) > noise) {
                float c = apply(t), f = c / t, f2 = apply(t2) / t2;
                f = intp(blend, f, f2);
                rv *= f; gv *= f; bv *= f;
                if (satcontrol && f < 1.f) apply_sat(rv, gv, bv, f);
            }
        }
    }
}
void log_encoding_core(float **r, float **g, float **b, int W, int H,
                       bool enabled, const LogEncParams &lp, double scale,
                       int full_width, int full_height, const Mat3 &ws)
{
    if (!enabled) return;
    // 用单个连续缓冲承载三平面，便于 log_encode_impl 的 [y][x+W] 索引风格
    Plane<float> rgb(3 * W, H);
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        rgb[y][x] = r[y][x]; rgb[y][x + W] = g[y][x]; rgb[y][x + 2 * W] = b[y][x];
    }
    log_encode_impl(rgb, W, H, lp, scale, full_width, full_height, ws);
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        r[y][x] = rgb[y][x]; g[y][x] = rgb[y][x + W]; b[y][x] = rgb[y][x + 2 * W];
    }
}

// ---- iplogenc.cc:307-400 —— getAutoLog 的参数化版本（输入为降采样 Y 平面）----
void log_auto_params_impl(const Plane<float> &Y, bool autogain,
                          float &gain, float &whiteEv, float &blackEv)
{
    constexpr float noise = 1e-5f;
    float vmin = std::numeric_limits<float>::max(), vmax = -std::numeric_limits<float>::max();
    for (int y = 0; y < Y.H; ++y) for (int x = 0; x < Y.W; ++x) {
        float l = Y[y][x];
        if (l > noise) { vmin = std::min(vmin, l); vmax = std::max(vmax, l); }
    }
    vmin *= 0.5f; vmax *= 1.5f;
    if (vmax > vmin) {
        const float log2 = xlogf(2.f);
        float dynamic_range = -xlogf(vmin / vmax) / log2;
        if (autogain) {
            double tot = 0.f; int n = 0;
            float gmax = std::min(vmax / 2.f, 0.25f);
            float gmin = std::max(vmin * std::pow(2.f, std::max((dynamic_range - 1.f) / 2.f, 1.f)), 0.05f);
            for (int y = 0; y < Y.H; ++y) for (int x = 0; x < Y.W; ++x) {
                float l = Y[y][x];
                if (l >= gmin && l <= gmax) { tot += l; ++n; }
            }
            if (n > 0) gain = gray2ev((float)(tot / n));
        }
        constexpr double MIN_WHITE = 2.f, MAX_BLACK = -3.5f;
        float gray = ev2gray(gain);
        whiteEv = std::max((double)(xlogf(vmax / gray) / log2), MIN_WHITE);
        blackEv = std::min((double)(whiteEv - dynamic_range), MAX_BLACK);
    }
}

// ---- localContrast 内部：local_contrast_wavelets（iplocalcontrast.cc:95-435）----
void local_contrast_wavelets(Plane<float> &Y,
                             float contrast, const std::vector<double> &curvePts,
                             double scale)
{
    const int W = Y.W, H = Y.H;
    int wavelet_level = 7;
    int dim = std::min(W, H);
    while ((1 << wavelet_level) >= dim && wavelet_level > 1) --wavelet_level;
    int skip = (int)scale;
    WaveletDecomposition wd(Y[0], W, H, wavelet_level, 1, skip);
    int maxlvl = wd.maxlevel();
    if (contrast != 0) {
        int W_L = wd.level_W(0), H_L = wd.level_H(0);
        float *wl0 = wd.coeff0;
        float maxh = 2.5f, maxl = 2.5f;
        float multL = contrast * (maxl - 1.f) / 100.f + 1.f;
        float multH = contrast * (maxh - 1.f) / 100.f + 1.f;
        double avedbl = 0.0;
        float max0 = 0.f, min0 = std::numeric_limits<float>::max();
        // 统计三遍全系数：+ 归约 omp2.0 原生支持；min/max 归约要 llvm 变体，
        // 用线程局部极值 + critical 合并的 2.0 兼容写法。
#ifdef _OPENMP
#pragma omp parallel for schedule(static) reduction(+:avedbl)
#endif
        for (int i = 0; i < W_L * H_L; ++i) avedbl += wl0[i];
#ifdef _OPENMP
#pragma omp parallel
#endif
        {
            float lmin = std::numeric_limits<float>::max(), lmax = 0.f;
#ifdef _OPENMP
#pragma omp for schedule(static)
#endif
            for (int i = 0; i < W_L * H_L; ++i) {
                lmin = std::min(lmin, wl0[i]);
                lmax = std::max(lmax, wl0[i]);
            }
#ifdef _OPENMP
#pragma omp critical
#endif
            {
                min0 = std::min(min0, lmin);
                max0 = std::max(max0, lmax);
            }
        }
        max0 /= 327.68f; min0 /= 327.68f;
        float ave = (float)(avedbl / double(W_L * H_L)), av = ave / 327.68f;
        float ah = std::fabs(av - max0) > 1e-6f ? (multH - 1.f) / (av - max0) : 0.f;
        float bh = 1.f - max0 * ah;
        float al = std::fabs(av - min0) > 1e-6f ? (multL - 1.f) / (av - min0) : 0.f;
        float bl = 1.f - min0 * al;
        if (max0 > 0.f) {
            // reshape 逐系数独立（读写同一 wl0[i]）
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
            for (int i = 0; i < W_L * H_L; ++i) {
                if (wl0[i] < 32768.f) {
                    float prov;
                    if (wl0[i] > ave) { float kh = ah * (wl0[i] / 327.68f) + bh; prov = wl0[i]; wl0[i] = ave + kh * (wl0[i] - ave); }
                    else { float kl = al * (wl0[i] / 327.68f) + bl; prov = wl0[i]; wl0[i] = ave - kl * (ave - wl0[i]); }
                    float diflc = wl0[i] - prov; wl0[i] = prov + diflc;
                }
            }
        }
    }
    float mean[10], meanN[10], sigma[10], sigmaN[10], MaxP[10], MaxN[10];
    // evaluate_params 逐层统计 wl[1..3] 的正负平均/标准差/极值
    for (int lvl = 0; lvl < maxlvl; ++lvl) {
        int W_L = wd.level_W(lvl), H_L = wd.level_H(lvl);
        float **wl = wd.level_coeffs(lvl);
        float avLP[4], avLN[4], maxL[4], minL[4], sigP[4], sigN[4];
        for (int dir = 1; dir < 4; ++dir) {
            const float thres = 5.f;
            int countP = 0, countN = 0;
            double averaP = 0.0, averaN = 0.0;
            float mxL = 0.f, mnL = 0.f;
            // 两遍全系数统计：+ 归约原生支持；极值用线程局部 + critical 合并
#ifdef _OPENMP
#pragma omp parallel
#endif
            {
#ifdef _OPENMP
#pragma omp for schedule(static) reduction(+:averaP,countP,averaN,countN) nowait
#endif
                for (int i = 0; i < W_L * H_L; ++i) {
                    float v = wl[dir][i];
                    if (v >= thres) { averaP += v; countP++; if (v > mxL) mxL = v; }
                    else if (v < -thres) { averaN += v; countN++; if (v < mnL) mnL = v; }
                }
#ifdef _OPENMP
#pragma omp critical
#endif
                {
                    maxL[dir] = std::max(maxL[dir], mxL);
                    minL[dir] = std::min(minL[dir], mnL);
                }
            }
            avLP[dir] = countP > 0 ? (float)(averaP / countP) : 0.f;
            avLN[dir] = countN > 0 ? (float)(averaN / countN) : 0.f;
            double variP = 0.0, variN = 0.0; countP = countN = 0;
#ifdef _OPENMP
#pragma omp parallel for schedule(static) reduction(+:variP,countP,variN,countN)
#endif
            for (int i = 0; i < W_L * H_L; ++i) {
                float v = wl[dir][i];
                if (v >= thres) { variP += SQR(v - avLP[dir]); countP++; }
                else if (v <= -thres) { variN += SQR(v - avLN[dir]); countN++; }
            }
            sigP[dir] = countP > 0 ? (float)std::sqrt(variP / countP) : 0.f;
            sigN[dir] = countN > 0 ? (float)std::sqrt(variN / countN) : 0.f;
        }
        float AvL = 0, AvN = 0, SL = 0, SN = 0, maxLP = 0, maxLN = 0;
        for (int dir = 1; dir < 4; ++dir) {
            AvL += avLP[dir]; AvN += avLN[dir]; SL += sigP[dir]; SN += sigN[dir];
            maxLP += maxL[dir]; maxLN += minL[dir];
        }
        mean[lvl] = AvL / 3; meanN[lvl] = AvN / 3; sigma[lvl] = SL / 3;
        sigmaN[lvl] = SN / 3; MaxP[lvl] = maxLP / 3; MaxN[lvl] = maxLN / 3;
    }
    (void)meanN; (void)sigmaN; (void)MaxN;
    // WavOpacityCurveWL：默认曲线或传入曲线
    FlatCurve curve;
    if (curvePts.empty() || (int)curvePts[0] == FCT_Linear) {
        std::vector<double> dflt = {FCT_MinMaxCPoints, 0.0, 0.5, 0.0, 0.0, 1.0, 0.5, 0.0, 0.0};
        curve = FlatCurve(dflt, false, (int)(CURVES_MIN_POLY_POINTS / 2));
        curve.setIdentityValue(0.);
    } else {
        curve = FlatCurve(curvePts, false, (int)(CURVES_MIN_POLY_POINTS / 2));
        curve.setIdentityValue(0.);
    }
    for (int dir = 1; dir < 4; ++dir) for (int level = 0; level < maxlvl; ++level) {
        int W_L = wd.level_W(level), H_L = wd.level_H(level);
        float **wl = wd.level_coeffs(level);
        if (MaxP[level] > 0.f && mean[level] != 0.f && sigma[level] != 0.f) {
            float insigma = 0.666f;
            float logmax = std::log(MaxP[level]);
            float rapX = (mean[level] + sigma[level]) / MaxP[level];
            float inx = std::log(insigma), iny = std::log(rapX);
            float rap = std::fabs(iny) > 1e-6f ? inx / iny : 1.f;
            float asig = 0.166f / sigma[level], bsig = 0.5f - asig * mean[level];
            float amean = 0.5f / mean[level];
            // 系数逐个调整：读写同一系数，flat 下标行间无依赖；深层小平面
            // 不值得起线程团队，量级门槛与 gauss 同款。
#ifdef _OPENMP
#pragma omp parallel for schedule(static) if ((size_t)W_L * H_L >= 262144)
#endif
            for (int i = 0; i < W_L * H_L; ++i) {
                float absciss;
                float &val = wl[dir][i];
                if (std::isnan(val)) continue;
                if (std::fabs(val) >= (mean[level] + sigma[level])) {
                    float valc = xlogf(std::fabs(val)), valcc = valc - logmax;
                    absciss = xexpf(valcc * rap);
                } else if (std::fabs(val) >= mean[level]) absciss = asig * std::fabs(val) + bsig;
                else absciss = amean * std::fabs(val);
                float kc = curve.getVal((float)((int)(absciss * 500.f)) / 500.f) - 0.5f;
                float reduceeffect = kc <= 0.f ? 1.f : 1.5f;
                float kinterm = 1.f + reduceeffect * kc;
                kinterm = kinterm <= 0.f ? 0.01f : kinterm;
                val *= kinterm;
            }
        }
    }
    wd.reconstruct(Y[0], 1.f);
}
void local_contrast_core(float **L, int W, int H, bool enabled,
                         const float *blend, float contrast,
                         const std::vector<double> &curvePts, double scale)
{
    if (!enabled) return;
    Plane<float> Lp; Lp.attachRows(L, W, H);
    Plane<float> Lwork(W, H);
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) Lwork[y][x] = L[y][x];
    local_contrast_wavelets(Lwork, contrast, curvePts, scale);
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        float b = blend ? blend[(size_t)y * W + x] : 1.f;
        L[y][x] = intp(b, Lwork[y][x], Lp[y][x]);
        Lp[y][x] = L[y][x];
    }
}

Mat3 mat3_from(const float *p, const Mat3 &def)
{
    Mat3 m;
    for (int i = 0; i < 3; ++i) for (int j = 0; j < 3; ++j) m[i][j] = p ? p[i * 3 + j] : def[i][j];
    return m;
}

} // namespace

// ===========================================================================
// extern "C" ABI 入口
// 说明：所有 r/g/b、L/a/b 均为 float** （H 行、每行 W 个 float），原地修改。
//       ws9/iws9 为行主序 3x3 工作空间矩阵（nullptr = sRGB D65 默认）。
// ===========================================================================
extern "C" {

void artalgo_exposure(float **r, float **g, float **b, int W, int H,
                      int enabled, float expcomp, float black)
{ exposure_core(r, g, b, W, H, enabled != 0, expcomp, black); }

void artalgo_channel_mixer(float **r, float **g, float **b, int W, int H,
                           int enabled, const float *m)
{ channel_mixer_core(r, g, b, W, H, enabled != 0, m); }

void artalgo_channel_mixer_matrix_from_tweaks(
    const int *hue_tweak, const int *sat_tweak, const float *ws9, float *out9)
{
    Mat3 ws = mat3_from(ws9, kDefaultWS);
    float rr, rg, rb, gr, gg, gb, br, bg, bb;
    get_mixer_matrix_core(hue_tweak, sat_tweak, ws, rr, rg, rb, gr, gg, gb, br, bg, bb);
    const float m[9] = {rr, rg, rb, gr, gg, gb, br, bg, bb};
    for (int i = 0; i < 9; ++i) out9[i] = m[i];
}

void artalgo_hsl_equalizer(float **r, float **g, float **b, int W, int H,
                           int enabled,
                           const double *hpts, int hn,
                           const double *spts, int sn,
                           const double *lpts, int ln,
                           float smoothing, double scale, const float *ws9)
{
    Mat3 ws = mat3_from(ws9, kDefaultWS);
    hsl_core(r, g, b, W, H, enabled != 0,
             std::vector<double>(hpts, hpts + hn), std::vector<double>(spts, spts + sn),
             std::vector<double>(lpts, lpts + ln), smoothing, scale, ws);
}

int artalgo_tone_equalizer(float **r, float **g, float **b, int W, int H,
                           int enabled, const int *bands, int regularization,
                           float pivot, double scale, const float *ws9,
                           int show_colormap)
{
    Mat3 ws = mat3_from(ws9, kDefaultWS);
    return tone_equalizer_core(r, g, b, W, H, enabled != 0, bands, regularization,
                               pivot, scale, ws, show_colormap != 0) ? 1 : 0;
}

void artalgo_saturation_vibrance(float **r, float **g, float **b, int W, int H,
                                 int enabled, float saturation, float vibrance,
                                 const float *ws9)
{
    saturation_vibrance_core(r, g, b, W, H, enabled != 0, saturation, vibrance,
                             mat3_from(ws9, kDefaultWS));
}

void artalgo_lab_adjustments(float **L, float **a, float **bb, int W, int H,
                             int enabled, int brightness, int contrast,
                             float chromaticity,
                             const double *lcurve, int ln,
                             const double *acurve, int an,
                             const double *bcurve, int bn, double scale)
{
    lab_adjustments_core(L, a, bb, W, H, enabled != 0, brightness, contrast, chromaticity,
                         std::vector<double>(lcurve, lcurve + ln),
                         std::vector<double>(acurve, acurve + an),
                         std::vector<double>(bcurve, bcurve + bn), scale);
}

void artalgo_local_contrast(float **L, int W, int H, int enabled,
                            const float *blend, float contrast,
                            const double *curve, int cn, double scale)
{
    local_contrast_core(L, W, H, enabled != 0, blend, contrast,
                        std::vector<double>(curve, curve + cn), scale);
}

void artalgo_soft_light(float **r, float **g, float **b, int W, int H,
                        int enabled, float strength)
{ soft_light_core(r, g, b, W, H, enabled != 0, strength); }

void artalgo_rgb_curves(float **r, float **g, float **b, int W, int H,
                        int enabled,
                        const double *rc, int rn, const double *gc, int gn,
                        const double *bc, int bn, double scale)
{
    rgb_curves_core(r, g, b, W, H, enabled != 0,
                    std::vector<double>(rc, rc + rn), std::vector<double>(gc, gc + gn),
                    std::vector<double>(bc, bc + bn), scale);
}

void artalgo_impulse_denoise(float **L, float **a, float **bb, int W, int H,
                             int enabled, float thresh, double scale)
{ impulsedenoise_core(L, a, bb, W, H, enabled != 0, thresh, scale); }

void artalgo_defringe(float **L, float **a, float **bb, int W, int H,
                      int enabled, float radius, int thresh, double scale,
                      const double *huecurve, int hn)
{
    defringe_core(L, a, bb, W, H, enabled != 0, radius, thresh, scale,
                  std::vector<double>(huecurve, huecurve + hn));
}

void artalgo_film_grain(float **r, float **g, float **b, int W, int H,
                        int enabled, int strength, int iso, int color,
                        double scale, int pipeline_kind, const float *ws9,
                        int offset_x, int offset_y, int full_width, int full_height)
{
    film_grain_core(r, g, b, W, H, enabled != 0, strength, iso, color, scale,
                    pipeline_kind, mat3_from(ws9, kDefaultWS),
                    offset_x, offset_y, full_width, full_height);
}

void artalgo_log_encoding(float **r, float **g, float **b, int W, int H,
                          int enabled, float gain, float blackEv, float whiteEv,
                          float targetGray, int satcontrol, int highlightCompression,
                          int regularization, double scale, int full_width,
                          int full_height, const float *ws9)
{
    LogEncParams lp;
    lp.gain = gain; lp.blackEv = blackEv; lp.whiteEv = whiteEv; lp.targetGray = targetGray;
    lp.satcontrol = satcontrol; lp.highlightCompression = highlightCompression;
    lp.regularization = regularization;
    log_encoding_core(r, g, b, W, H, enabled != 0, lp, scale, full_width,
                      full_height, mat3_from(ws9, kDefaultWS));
}

void artalgo_log_auto_params(const float *Yplane, int W, int H, int autogain,
                             float gain_in, float *gain, float *whiteEv, float *blackEv)
{
    Plane<float> Y;
    Y.W = W; Y.H = H;
    Y.buf.assign(Yplane, Yplane + (size_t)W * H); // Yplane 为 W*H 行主序连续缓冲
    Y.row.resize(H);
    for (int i = 0; i < H; ++i) Y.row[i] = Y.buf.data() + (size_t)i * W;
    *gain = gain_in;
    log_auto_params_impl(Y, autogain != 0, *gain, *whiteEv, *blackEv);
}

// 域转换辅助（调用方也可自行预先转好域）
void artalgo_rgb_to_lab(float **r, float **g, float **b,
                        float **L, float **a, float **bb, int W, int H, const float *ws9)
{
    Mat3 ws = mat3_from(ws9, kDefaultWS);
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x)
        rgb2lab(r[y][x], g[y][x], b[y][x], L[y][x], a[y][x], bb[y][x], ws);
}
void artalgo_lab_to_rgb(float **L, float **a, float **bb,
                        float **r, float **g, float **b, int W, int H, const float *iws9)
{
    Mat3 iws = mat3_from(iws9, kDefaultIWS);
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x)
        lab2rgb(L[y][x], a[y][x], bb[y][x], r[y][x], g[y][x], b[y][x], iws);
}
void artalgo_rgb_to_yuv(float **r, float **g, float **b,
                        float **Y, float **u, float **v, int W, int H, const float *ws9)
{
    Mat3 ws = mat3_from(ws9, kDefaultWS);
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x)
        rgb2yuv(r[y][x], g[y][x], b[y][x], Y[y][x], u[y][x], v[y][x], ws);
}
void artalgo_yuv_to_rgb(float **Y, float **u, float **v,
                        float **r, float **g, float **b, int W, int H, const float *ws9)
{
    Mat3 ws = mat3_from(ws9, kDefaultWS);
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x)
        yuv2rgb(Y[y][x], u[y][x], v[y][x], r[y][x], g[y][x], b[y][x], ws);
}

} // extern "C"

