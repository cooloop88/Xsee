// ART 1.26.11 剩余 STAGE 处理模块（colorCorrection / guidedSmoothing / dehaze /
// dynamicRangeCompression / filmSimulation / blackAndWhite / filmNegative）
// 逐行照搬进 C++ 桥接库（GPL-3.0+）。
//
// 来源（src/engine/）：
//   ipcolorcorrection.cc, ipsmoothing.cc, ipdehaze.cc, tmo_fattal02.cc,
//   ipfilmsim.cc, ipbw.cc, filmnegativeproc.cc, masks.cc
// 为去掉 ART 依赖而内联的最小依赖实现来自：
//   color.cc/color.h（RGB<->HSL<->YUV、RGB<->JzAzBz、gamma 表）
//   diagonalcurves.cc / flatcurves.cc（DiagonalCurve / FlatCurve）
//   guidedfilter.cc / rescale.h / sleef.h（guidedFilter / guidedFilterLog）
//   gauss.cc / boxblur.h / convolution.h（gaussianBlur / boxblur / 直接卷积）
//   rt_algo.cc / ipdenoise.cc（findMinMaxPercentile / Median_Denoise / find_fast_dct_dim）
//   rng.h / ipsmoothing.cc（add_noise）
//
//  Copyright (c) 2004-2026 the RawTherapee developers
//  Copyright (c) 2018-2026 Alberto Griggio <alberto.griggio@gmail.com>
//  Copyright (c) 2019 Alberto Romei <aldrop8@gmail.com>
//  Copyright (c) 2003,2004 Grzegorz Krawczyk
//  Copyright (c) 2017-2026 Alberto Griggio <alberto.griggio@gmail.com> (Fattal TMO)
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
//     3x3 工作空间矩阵 ws / 逆矩阵 iws。
//   - Imagefloat 的 r()/g()/b()/setMode()/normalizeFloatTo* 改为 float** 平面
//     （Plane<T> 行指针风格）；RGB<->HSL<->YUV<->JzAzBz 转换在本文件内联。
//   - LUTf/DiagonalCurve/FlatCurve 为 stage_ops.cpp 的最小实现副本。
//   - GUI/IO 分支（pipetteBuffer、editWhatever、lcms/CTL、plistener、
//     BENCHFUN、settings->verbose、GUI options）均已剥离或参数化。
//   - filmSimulation 在 ART 1.26.11 中正是一个纯 CLUTApplication 包装，没有
//     任何可剥离的标量像素数学；见文件末尾 artalgo_film_sim 的说明。
//   - DRC (ToneMapFattal02) 的 FFTW REDFT00 DCT-I 由等价的自包含 DCT-I
//     实现替代（数学完全相同，仅性能不同）。
#include <algorithm>
#include <array>
#include <cassert>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <limits>
#include <memory>
#include <numeric>
#include <queue>
#include <string>
#include <unordered_map>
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
// 与 GSChannel 同口径：ipsmoothing.cc:628 的 `chan == Channel::L ? 200 : 100`
// 按名字比较，值序照内部枚举 { L, C, LC }。
enum NoiseChannel { NC_L = 0, NC_C = 1, NC_LC = 2 };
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

// stage_ops.cpp:2806-2816 —— mat3_from
Mat3 mat3_from(const float *p, const Mat3 &def)
{
    if (!p) return def;
    Mat3 m;
    for (int i = 0; i < 3; ++i) for (int j = 0; j < 3; ++j) m[i][j] = p[i * 3 + j];
    return m;
}


// color.cc / color.h —— HSL、JzAzBz、gamma 曲线（供本文件各模块复用）
// ---------------------------------------------------------------------------
constexpr float RT_PI_F = 3.14159265358979323846f;
constexpr float RT_PI = RT_PI_F;
constexpr float RT_PI_F_180 = RT_PI_F / 180.f;
constexpr float RT_INFINITY_F = std::numeric_limits<float>::infinity();

inline double hue2rgb(double p, double q, double t)
{
    if (t < 0.) t += 6.;
    else if (t > 6.) t -= 6.;
    if (t < 1.) return p + (q - p) * t;
    else if (t < 3.) return q;
    else if (t < 4.) return p + (q - p) * (4. - t);
    else return p;
}

inline void rgb2hsl(float r, float g, float b, float &h, float &s, float &l)
{
    double var_R = double(r) / 65535.0;
    double var_G = double(g) / 65535.0;
    double var_B = double(b) / 65535.0;
    double m = mn(var_R, var_G, var_B);
    double M = mx(var_R, var_G, var_B);
    double C = M - m;
    double l_ = (M + m) / 2.;
    l = (float)l_;
    if (C < 0.00001 && C > -0.00001) {
        h = 0.f; s = 0.f;
    } else {
        double h_;
        if (l_ <= 0.5) s = (float)((M - m) / (M + m));
        else s = (float)((M - m) / (2.0 - M - m));
        if (var_R == M) h_ = (var_G - var_B) / C;
        else if (var_G == M) h_ = 2. + (var_B - var_R) / C;
        else h_ = 4. + (var_R - var_G) / C;
        h = (float)(h_ / 6.0);
        if (h < 0.f) h += 1.f;
        if (h > 1.f) h -= 1.f;
    }
}

inline void hsl2rgb(float h, float s, float l, float &r, float &g, float &b)
{
    if (s == 0) {
        r = g = b = 65535.0f * l;
    } else {
        double m2, h_ = double(h), s_ = double(s), l_ = double(l);
        if (l <= 0.5f) m2 = l_ * (1.0 + s_);
        else m2 = l_ + s_ - l_ * s_;
        double m1 = 2.0 * l_ - m2;
        r = (float)(65535.0 * hue2rgb(m1, m2, h_ * 6.0 + 2.0));
        g = (float)(65535.0 * hue2rgb(m1, m2, h_ * 6.0));
        b = (float)(65535.0 * hue2rgb(m1, m2, h_ * 6.0 - 2.0));
    }
}

inline void XYZ_D50_to_D65(float &X, float &Y, float &Z)
{
    constexpr float M[3][3] = {{0.9555766f, -0.0230393f, 0.0631636f},
                               {-0.0282895f, 1.0099416f, 0.0210077f},
                               {0.0122982f, -0.0204830f, 1.3299098f}};
    float nx = M[0][0] * X + M[0][1] * Y + M[0][2] * Z;
    float ny = M[1][0] * X + M[1][1] * Y + M[1][2] * Z;
    float nz = M[2][0] * X + M[2][1] * Y + M[2][2] * Z;
    X = nx; Y = ny; Z = nz;
}
inline void XYZ_D65_to_D50(float &X, float &Y, float &Z)
{
    constexpr float M[3][3] = {{1.0478112f, 0.0228866f, -0.0501270f},
                               {0.0295424f, 0.9904844f, -0.0170491f},
                               {-0.0092345f, 0.0150436f, 0.7521316f}};
    float nx = M[0][0] * X + M[0][1] * Y + M[0][2] * Z;
    float ny = M[1][0] * X + M[1][1] * Y + M[1][2] * Z;
    float nz = M[2][0] * X + M[2][1] * Y + M[2][2] * Z;
    X = nx; Y = ny; Z = nz;
}
inline float jzazbz_PQ(float X)
{
    X = mx(X, 1e-10f);
    const float XX = pow_F(X * 1e-4f, 0.1593017578125f);
    return pow_F((0.8359375f + 18.8515625f * XX) / (1.f + 18.6875f * XX), 134.034375f);
}
inline float jzazbz_PQ_inv(float X)
{
    X = mx(X, 1e-10f);
    const float XX = pow_F(X, 7.460772656268214e-03f);
    return 1e4f * pow_F((0.8359375f - XX) / (18.6875f * XX - 18.8515625f), 6.277394636015326f);
}
inline void xyz2jzazbz(float X, float Y, float Z, float &Jz, float &az, float &bz)
{
    XYZ_D50_to_D65(X, Y, Z);
    float Lp = jzazbz_PQ(0.674207838f * X + 0.382799340f * Y - 0.047570458f * Z);
    float Mp = jzazbz_PQ(0.149284160f * X + 0.739628340f * Y + 0.083327300f * Z);
    float Sp = jzazbz_PQ(0.070941080f * X + 0.174768000f * Y + 0.670970020f * Z);
    float Iz = 0.5f * (Lp + Mp);
    az = 3.524000f * Lp - 4.066708f * Mp + 0.542708f * Sp;
    bz = 0.199076f * Lp + 1.096799f * Mp - 1.295875f * Sp;
    Jz = (0.44f * Iz) / (1.f - 0.56f * Iz) - 1.6295499532821566e-11f;
}
inline void jzazbz2xyz(float Jz, float az, float bz, float &X, float &Y, float &Z)
{
    Jz = Jz + 1.6295499532821566e-11f;
    float Iz = Jz / (0.44f + 0.56f * Jz);
    float L = jzazbz_PQ_inv(Iz + 1.386050432715393e-1f * az + 5.804731615611869e-2f * bz);
    float M = jzazbz_PQ_inv(Iz - 1.386050432715393e-1f * az - 5.804731615611891e-2f * bz);
    float S = jzazbz_PQ_inv(Iz - 9.601924202631895e-2f * az - 8.118918960560390e-1f * bz);
    X = +1.661373055774069e+00f * L - 9.145230923250668e-01f * M + 2.313620767186147e-01f * S;
    Y = -3.250758740427037e-01f * L + 1.571847038366936e+00f * M - 2.182538318672940e-01f * S;
    Z = -9.098281098284756e-02f * L - 3.127282905230740e-01f * M + 1.522766561305260e+00f * S;
    XYZ_D65_to_D50(X, Y, Z);
}
inline void rgb2jzazbz(float R, float G, float B, float &Jz, float &az, float &bz, const Mat3 &ws)
{
    float X, Y, Z; rgbxyz(R, G, B, X, Y, Z, ws);
    xyz2jzazbz(X, Y, Z, Jz, az, bz);
}
inline void jzazbz2rgb(float Jz, float az, float bz, float &R, float &G, float &B, const Mat3 &iws)
{
    float X, Y, Z; jzazbz2xyz(Jz, az, bz, X, Y, Z);
    xyz2rgb(X, Y, Z, R, G, B, iws);
}

inline float gamma2curve_at(float x)
{
    return gammaTables().gamma2curve((int)LIM(x, 0.f, 65535.f));
}
inline float gamma_srgbclipped_at(int i) { return gammaTables().gamma2curve(i); }

// curves.cc:50-51
const std::vector<double> kFilmCurveDef = {DCT_Spline, 0, 0, 0.11, 0.09, 0.32, 0.47, 0.66, 0.87, 1, 1};
// ipbw.cc:334-335
const std::vector<double> kSatCurveDef = {FCT_MinMaxCPoints, 0, 0, 0.35, 0, 0.5, 1, 0.35, 0.35, 1, 0, 0, 0.35};

// ---------------------------------------------------------------------------
// rt_algo.cc:201-346 —— findMinMaxPercentile（单线程直方图路径，数学等价）
// ---------------------------------------------------------------------------
void findMinMaxPercentile(const float *data, size_t size, float minPrct,
                          float &minOut, float maxPrct, float &maxOut)
{
    if (size == 0) return;
    float minVal = data[0], maxVal = data[0];
    for (size_t i = 1; i < size; ++i) {
        minVal = std::min(minVal, data[i]);
        maxVal = std::max(maxVal, data[i]);
    }
    if (std::fabs(maxVal - minVal) == 0.f) { minOut = maxOut = minVal; return; }
    const unsigned int histoSize = (unsigned int)std::min<size_t>(65536, size);
    const float scale = (histoSize - 1) / (maxVal - minVal);
    std::vector<uint32_t> histo(histoSize, 0);
    for (size_t i = 0; i < size; ++i)
        histo[(uint16_t)(scale * (data[i] - minVal))]++;
    size_t k = 0, count = 0;
    const float threshmin = minPrct * (float)size;
    while (count < threshmin && k < histoSize) count += histo[k++];
    if (k > 0) {
        const size_t count_ = count - histo[k - 1];
        const float c0 = count - threshmin, c1 = threshmin - (float)count_;
        minOut = (c1 * (float)k + c0 * (float)(k - 1)) / (c0 + c1);
    } else minOut = (float)k;
    minOut = LIM(minOut / scale + minVal, minVal, maxVal);
    const float threshmax = maxPrct * (float)size;
    while (count < threshmax && k < histoSize) count += histo[k++];
    if (k > 0) {
        const size_t count_ = count - histo[k - 1];
        const float c0 = count - threshmax, c1 = threshmax - (float)count_;
        maxOut = (c1 * (float)k + c0 * (float)(k - 1)) / (c0 + c1);
    } else maxOut = (float)k;
    maxOut = LIM(maxOut / scale + minVal, minVal, maxVal);
}

// ---------------------------------------------------------------------------
// rescale.h —— rescaleNearest / rescaleBilinear（最近邻与双线性重采样）
// ---------------------------------------------------------------------------
void rescaleNearestPlane(const Plane<float> &src, Plane<float> &dst)
{
    const int Ws = src.W, Hs = src.H, Wd = dst.W, Hd = dst.H;
    if (Ws == Wd && Hs == Hd) {
        for (int y = 0; y < Hd; ++y) for (int x = 0; x < Wd; ++x) dst[y][x] = src[y][x];
        return;
    }
    const float col_scale = (float)Ws / (float)Wd, row_scale = (float)Hs / (float)Hd;
    for (int y = 0; y < Hd; ++y) {
        int sy = std::min((int)(y * row_scale), Hs - 1);
        for (int x = 0; x < Wd; ++x) {
            int sx = std::min((int)(x * col_scale), Ws - 1);
            dst[y][x] = src[sy][sx];
        }
    }
}

// boxblur.h —— 可分离盒式模糊（边界夹紧，与 boxblur 等价的标量实现）
void boxblurPlane(const Plane<float> &src, Plane<float> &dst, int radius)
{
    const int W = src.W, H = src.H;
    if (radius <= 0) {
        if (&dst != &src) for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) dst[y][x] = src[y][x];
        return;
    }
    Plane<float> tmp(W, H);
    for (int y = 0; y < H; ++y) {
        double acc = 0.0;
        for (int x = 0; x <= std::min(radius, W - 1); ++x) acc += src[y][x];
        for (int x = 0; x < W; ++x) {
            const int lo = std::max(0, x - radius), hi = std::min(W - 1, x + radius);
            tmp[y][x] = (float)(acc / (hi - lo + 1));
            if (x + radius + 1 < W) acc += src[y][x + radius + 1];
            if (x - radius >= 0) acc -= src[y][x - radius];
        }
    }
    for (int x = 0; x < W; ++x) {
        double acc = 0.0;
        for (int y = 0; y <= std::min(radius, H - 1); ++y) acc += tmp[y][x];
        for (int y = 0; y < H; ++y) {
            const int lo = std::max(0, y - radius), hi = std::min(H - 1, y + radius);
            dst[y][x] = (float)(acc / (hi - lo + 1));
            if (y + radius + 1 < H) acc += tmp[y + radius + 1][x];
            if (y - radius >= 0) acc -= tmp[y - radius][x];
        }
    }
}

// gauss.cc —— build_gaussian_kernel（半径向上取整后按 sigma 计算并归一化）
void buildGaussianKernel(double sigma, Plane<float> &kernel)
{
    int rad = std::max(1, (int)std::ceil(2.5 * sigma));
    kernel.resize(2 * rad + 1, 2 * rad + 1);
    double sum = 0.0;
    for (int i = -rad; i <= rad; ++i)
        for (int j = -rad; j <= rad; ++j) {
            double v = std::exp(-(double)(i * i + j * j) / (2.0 * sigma * sigma));
            kernel[i + rad][j + rad] = (float)v;
            sum += v;
        }
    for (auto &v : kernel.buf) v = (float)(v / sum);
}

// rt_algo.cc:956-985 —— find_fast_dct_dim
int findFastDctDim(int dim)
{
    for (int n = std::max(dim, 2); ; ++n) {
        int m = n - 1;
        for (int p : {2, 3, 5, 7}) while (m % p == 0) m /= p;
        if (m == 1) return n;
    }
}


// ---------------------------------------------------------------------------
// tmo_fattal02.cc:94-133 —— Grid（对应 Array2Df，(x,y) 索引映射到 [y][x]）
// ---------------------------------------------------------------------------
struct Grid {
    Plane<float> p;
    Grid() = default;
    Grid(int w, int h) : p(w, h) {}
    float &operator()(int x, int y) { return p[y][x]; }
    const float &operator()(int x, int y) const { return p[y][x]; }
    float &operator()(int i) { return p.buf[i]; }
    const float &operator()(int i) const { return p.buf[i]; }
    float *operator[](int y) { return p[y]; }
    const float *operator[](int y) const { return p[y]; }
    int getRows() const { return p.H; }
    int getCols() const { return p.W; }
    float *data() { return p.buf.data(); }
    const float *data() const { return p.buf.data(); }
};
const int RT_dimension_cap = 1920;
void rescale_bilinear(const Grid &src, Grid &dst, bool multithread);
void solve_pde_fft(Grid *F, Grid *U, Grid *buf);

void downSample(const Grid &A, Grid &B)
{
    const int width = B.getCols();
    const int height = B.getRows();

    // Note, I've uncommented all omp directives. They are all ok but are
    // applied to too small problems and in total don't lead to noticeable
    // speed improvements. The main issue is the pde solver and in case of the
    // fft solver uses optimised threaded fftw routines.
    // #pragma omp parallel for
    for (int y = 0; y < height; y++) {
        for (int x = 0; x < width; x++) {
            float p = A(2 * x, 2 * y);
            p += A(2 * x + 1, 2 * y);
            p += A(2 * x, 2 * y + 1);
            p += A(2 * x + 1, 2 * y + 1);
            B(x, y) = p * 0.25f; // p / 4.0f;
        }
    }
}

void gaussianBlur(const Grid &I, Grid &L, bool multithread)
{
    const int width = I.getCols();
    const int height = I.getRows();

    if (width < 3 || height < 3) {
        if (&I != &L) {
            for (int i = 0, n = width * height; i < n; ++i) {
                L(i) = I(i);
            }
        }

        return;
    }

    Grid T(width, height);

    //--- X blur
#ifdef _OPENMP
#pragma omp parallel for shared(I, T) if (multithread)
#endif

    for (int y = 0; y < height; y++) {
        for (int x = 1; x < width - 1; x++) {
            float t = 2.f * I(x, y);
            t += I(x - 1, y);
            t += I(x + 1, y);
            T(x, y) = t * 0.25f; // t / 4.f;
        }

        T(0, y) = (3.f * I(0, y) + I(1, y)) * 0.25f; // / 4.f;
        T(width - 1, y) =
            (3.f * I(width - 1, y) + I(width - 2, y)) * 0.25f; // / 4.f;
    }

    //--- Y blur
#ifdef _OPENMP
#pragma omp parallel for if (multithread)
#endif

    for (int x = 0; x < width - 7; x += 8) {
        for (int y = 1; y < height - 1; y++) {
            for (int xx = 0; xx < 8; ++xx) {
                float t = 2.f * T(x + xx, y);
                t += T(x + xx, y - 1);
                t += T(x + xx, y + 1);
                L(x + xx, y) = t * 0.25f; // t/4.0f;
            }
        }

        for (int xx = 0; xx < 8; ++xx) {
            L(x + xx, 0) =
                (3.f * T(x + xx, 0) + T(x + xx, 1)) * 0.25f; // / 4.0f;
            L(x + xx, height - 1) =
                (3.f * T(x + xx, height - 1) + T(x + xx, height - 2)) *
                0.25f; // / 4.0f;
        }
    }

    for (int x = width - (width % 8); x < width; x++) {
        for (int y = 1; y < height - 1; y++) {
            float t = 2.f * T(x, y);
            t += T(x, y - 1);
            t += T(x, y + 1);
            L(x, y) = t * 0.25f; // t/4.0f;
        }

        L(x, 0) = (3.f * T(x, 0) + T(x, 1)) * 0.25f; // / 4.0f;
        L(x, height - 1) =
            (3.f * T(x, height - 1) + T(x, height - 2)) * 0.25f; // / 4.0f;
    }
}

void createGaussianPyramids(Grid **pyramids, int nlevels, bool multithread)
{
    // pyramids[0] is already set
    int width = pyramids[0]->getCols();
    int height = pyramids[0]->getRows();

    Grid *L = new Grid(width, height);
    gaussianBlur(*pyramids[0], *L, multithread);

    for (int k = 1; k < nlevels; k++) {
        if (width > 2 && height > 2) {
            width /= 2;
            height /= 2;
            pyramids[k] = new Grid(width, height);
            downSample(*L, *pyramids[k]);
        } else {
            // RT - now nlevels is fixed in tmo_fattal02 (see the comment in
            // there), so it might happen that we have to add some padding to
            // the gaussian pyramids
            pyramids[k] = new Grid(width, height);

            for (int j = 0, n = width * height; j < n; ++j) {
                (*pyramids[k])(j) = (*L)(j);
            }
        }

        if (k < nlevels - 1) {
            delete L;
            L = new Grid(width, height);
            gaussianBlur(*pyramids[k], *L, multithread);
        }
    }

    delete L;
}

//--------------------------------------------------------------------

float calculateGradients(Grid *H, Grid *G, int k, bool multithread)
{
    const int width = H->getCols();
    const int height = H->getRows();
    const float divider = pow(2.0f, k + 1);
    double avgGrad = 0.0; // use double precision for large summations

#ifdef _OPENMP
#pragma omp parallel for reduction(+ : avgGrad) if (multithread)
#endif

    for (int y = 0; y < height; y++) {
        int n = (y == 0 ? 0 : y - 1);
        int s = (y + 1 == height ? y : y + 1);

        for (int x = 0; x < width; x++) {
            float gx, gy;
            int w, e;
            w = (x == 0 ? 0 : x - 1);
            e = (x + 1 == width ? x : x + 1);

            gx = ((*H)(w, y) - (*H)(e, y));

            gy = ((*H)(x, s) - (*H)(x, n));
            // note this implicitly assumes that H(-1)=H(0)
            // for the fft-pde slover this would need adjustment as H(-1)=H(1)
            // is assumed, which means gx=0.0, gy=0.0 at the boundaries
            // however, the impact is not visible so we ignore this here

            (*G)(x, y) = sqrt(gx * gx + gy * gy) / divider;
            avgGrad += (*G)(x, y);
        }
    }

    return avgGrad / (width * height);
}

//--------------------------------------------------------------------

void upSample(const Grid &A, Grid &B)
{
    const int width = B.getCols();
    const int height = B.getRows();
    const int awidth = A.getCols();
    const int aheight = A.getRows();

    // #pragma omp parallel for shared(A, B)
    for (int y = 0; y < height; y++) {
        for (int x = 0; x < width; x++) {
            int ax = static_cast<int>(x * 0.5f); // x / 2.f;
            int ay = static_cast<int>(y * 0.5f); // y / 2.f;
            ax = (ax < awidth) ? ax : awidth - 1;
            ay = (ay < aheight) ? ay : aheight - 1;

            B(x, y) = A(ax, ay);
        }
    }

    //--- this code below produces 'use of uninitialized value error'
    //   int width = A->getCols();
    //   int height = A->getRows();
    //   int x,y;

    //   for( y=0 ; y<height ; y++ )
    //     for( x=0 ; x<width ; x++ )
    //     {
    //       (*B)(2*x,2*y) = (*A)(x,y);
    //       (*B)(2*x+1,2*y) = (*A)(x,y);
    //       (*B)(2*x,2*y+1) = (*A)(x,y);
    //       (*B)(2*x+1,2*y+1) = (*A)(x,y);
    //     }
}

void calculateFiMatrix(Grid *FI, Grid *gradients[], float avgGrad[],
                       int nlevels, int detail_level, float alfa, float beta,
                       float noise, bool multithread)
{
    int width = gradients[nlevels - 1]->getCols();
    int height = gradients[nlevels - 1]->getRows();
    Grid **fi = new Grid *[nlevels];

    fi[nlevels - 1] = new Grid(width, height);

#ifdef _OPENMP
#pragma omp parallel for shared(fi) if (multithread)
#endif
    for (int k = 0; k < width * height; k++) {
        (*fi[nlevels - 1])(k) = 1.0f;
    }

    for (int k = nlevels - 1; k >= 0; k--) {
        width = gradients[k]->getCols();
        height = gradients[k]->getRows();

        // only apply gradients to levels>=detail_level but at least to the
        // coarsest
        if ((k >= detail_level || k == nlevels - 1) && beta != 1.f) {
            const float a = std::max(alfa * avgGrad[k], 1e-6f);
            // DEBUG_STR << "calculateFiMatrix: apply gradient to level " << k
            // << endl;
#ifdef _OPENMP
#pragma omp parallel for shared(fi, avgGrad) if (multithread)
#endif
            for (int y = 0; y < height; y++) {
                for (int x = 0; x < width; x++) {
                    float grad = ((*gradients[k])(x, y) < 1e-4f)
                                     ? 1e-4
                                     : (*gradients[k])(x, y);
                    float value = pow((grad + noise) / a, beta - 1.0f);

                    (*fi[k])(x, y) *= value;
                }
            }
        }

        // create next level
        if (k > 1) {
            width = gradients[k - 1]->getCols();
            height = gradients[k - 1]->getRows();
            fi[k - 1] = new Grid(width, height);
        } else {
            fi[0] = FI; // highest level -> result
        }

        if (k > 0) {
            upSample(*fi[k], *fi[k - 1]); // upsample to next level
            gaussianBlur(*fi[k - 1], *fi[k - 1], multithread);
        }
    }

    for (int k = 1; k < nlevels; k++) {
        delete fi[k];
    }

    delete[] fi;
}


void tmo_fattal02(size_t width, size_t height, const Grid &Y, Grid &L,
                  float alfa, float beta, float noise, int detail_level,
                  bool multithread)
{
    // #ifdef TIMER_PROFILING
    //     msec_timer stop_watch;
    //     stop_watch.start();
    // #endif
    // static const float black_point = 0.1f;
    // static const float white_point = 0.5f;
    // static const float gamma = 1.0f; // 0.8f;

    // static const int   detail_level = 3;
    if (detail_level < 0) {
        detail_level = 0;
    }

    if (detail_level > 3) {
        detail_level = 3;
    }

    // ph.setValue(2);
    // if (ph.canceled()) return;

    /* RT -- we use a hardcoded value for nlevels, to limit the
     * dependency of the result on the image size. When using an auto computed
     * nlevels value, you would get vastly different results with different
     * image sizes, making it essentially impossible to preview the tool
     * inside RT. With a hardcoded value, the results for the preview are much
     * closer to those for the final image */
    // int MSIZE = 32;         // minimum size of gaussian pyramid
    // // I believe a smaller value than 32 results in slightly better overall
    // // quality but I'm only applying this if the newly implemented fft solver
    // // is used in order not to change behaviour of the old version
    // // TODO: best let the user decide this value
    // // if (fftsolver)
    // {
    //    MSIZE = 8;
    // }

    // int size = width * height;

    // find max value, normalize to range 0..100 and take logarithm
    // float minLum = Y (0, 0);
    //     float maxLum = Y (0, 0);

    // #ifdef _OPENMP
    //     #pragma omp parallel for reduction(max:maxLum) if(multithread)
    // #endif

    //     for ( int i = 0 ; i < size ; i++ ) {
    //         maxLum = std::max (maxLum, Y (i));
    //     }

    Grid *H = new Grid(width, height);
    // float temp = 100.f / maxLum;
    float eps = 1e-4f;
#ifdef _OPENMP
#pragma omp parallel if (multithread)
#endif
    {
#ifdef ART_SIMD
        vfloat epsv = F2V(eps);
        // vfloat tempv = F2V (temp);
#endif
#ifdef _OPENMP
// MSVC 经典 /openmp(2.0) 要求 omp for 索引必须是有符号整型（GCC 无此限制），
// size_t 索引改 int——height/width 均为 int 量级，不会溢出。
#pragma omp for schedule(dynamic, 16)
#endif

        for (int i = 0; i < height; ++i) {
            size_t j = 0;
#ifdef ART_SIMD

            for (; j < width - 3; j += 4) {
                STVFU((*H)[i][j], xlogf(/*tempv **/ LVFU(Y[i][j]) + epsv));
            }

#endif

            for (; j < width; ++j) {
                (*H)[i][j] = xlogf(/*temp **/ Y[i][j] + eps);
            }
        }
    }

    /** RT - this is also here to reduce the dependency of the results on the
     * input image size, with the primary aim of having a preview in RT that is
     * reasonably close to the actual output image. Intuitively, what we do is
     * to put a cap on the dimension of the image processed, so that it is close
     * in size to the typical preview that you will see on a normal consumer
     * monitor. (That's where the 1920 value for RT_dimension_cap comes from.)
     * However, we can't simply downscale the input Y array and then upscale it
     * on output, because that would cause a big loss of sharpness (confirmed by
     * testing).
     * So, we use a different method: we downscale the H array, so that we
     * compute a downscaled gaussian pyramid and a downscaled FI matrix. Then,
     * we upscale the FI matrix later on, before it gets combined with the
     * original input luminance array H. This seems to preserve the input
     * sharpness and at the same time significantly reduce the dependency of the
     * result on the input size. Clearly this is a hack, and keep in mind that I
     * do not really know how Fattal works (it comes from LuminanceHDR almost
     * verbatim), so this should probably be revised/reviewed by someone who
     * knows better... also, we use a quite naive bilinear interpolation
     * algorithm (see rescale_bilinear below), which could definitely be
     * improved */
    int fullwidth = width;
    int fullheight = height;
    int dim = std::max(width, height);
    Grid *fullH = nullptr;

    if (dim > RT_dimension_cap) {
        float s = float(RT_dimension_cap) / float(dim);
        Grid *HH = new Grid(width * s, height * s);
        rescale_bilinear(*H, *HH, multithread);
        fullH = H;
        H = HH;
        width = H->getCols();
        height = H->getRows();
    }

    /** RT */

    const int nlevels = 7; // RT -- see above

    Grid *pyramids[nlevels];
    pyramids[0] = H;
    createGaussianPyramids(pyramids, nlevels, multithread);

    // calculate gradients and its average values on pyramid levels
    Grid *gradients[nlevels];
    float avgGrad[nlevels];

    for (int k = 0; k < nlevels; k++) {
        gradients[k] =
            new Grid(pyramids[k]->getCols(), pyramids[k]->getRows());
        avgGrad[k] =
            calculateGradients(pyramids[k], gradients[k], k, multithread);
        if (k != 0) // pyramids[0] is H. Will be deleted later
            delete pyramids[k];
    }

    // calculate fi matrix
    Grid *FI = new Grid(width, height);
    calculateFiMatrix(FI, gradients, avgGrad, nlevels, detail_level, alfa, beta,
                      noise, multithread);

    for (int i = 0; i < nlevels; i++) {
        delete gradients[i];
    }

    /** - RT - bring back the FI image to the input size if it was downscaled */
    if (fullH) {
        delete H;
        H = fullH;
        Grid *FI2 = new Grid(fullwidth, fullheight);
        rescale_bilinear(*FI, *FI2, multithread);
        delete FI;
        FI = FI2;
        width = fullwidth;
        height = fullheight;
    }

    /** RT */

    // attenuate gradients
    Grid *Gx = new Grid(width, height);
    Grid *Gy = &L; // use L as buffer for Gy

    // the fft solver solves the Poisson pde but with slightly different
    // boundary conditions, so we need to adjust the assembly of the right hand
    // side accordingly (basically fft solver assumes U(-1) = U(1), whereas zero
    // Neumann conditions assume U(-1)=U(0)), see also divergence calculation
#ifdef _OPENMP
#pragma omp parallel for if (multithread)
#endif

    for (int y = 0; y < height; y++) {
        // sets index+1 based on the boundary assumption H(N+1)=H(N-1)
        unsigned int yp1 = (y + 1 >= height ? height - 2 : y + 1);

        for (size_t x = 0; x < width; x++) {
            // sets index+1 based on the boundary assumption H(N+1)=H(N-1)
            unsigned int xp1 = (x + 1 >= width ? width - 2 : x + 1);
            // forward differences in H, so need to use between-points approx of
            // FI
            (*Gx)(x, y) = ((*H)(xp1, y) - (*H)(x, y)) * 0.5 *
                          ((*FI)(xp1, y) + (*FI)(x, y));
            (*Gy)(x, y) = ((*H)(x, yp1) - (*H)(x, y)) * 0.5 *
                          ((*FI)(x, yp1) + (*FI)(x, y));
        }
    }

    delete H;

    // calculate divergence
#ifdef _OPENMP
#pragma omp parallel for if (multithread)
#endif

    for (int y = 0; y < height; ++y) {
        for (size_t x = 0; x < width; ++x) {
            (*FI)(x, y) = (*Gx)(x, y) + (*Gy)(x, y);

            if (x > 0) {
                (*FI)(x, y) -= (*Gx)(x - 1, y);
            }

            if (y > 0) {
                (*FI)(x, y) -= (*Gy)(x, y - 1);
            }

            if (x == 0) {
                (*FI)(x, y) += (*Gx)(x, y);
            }

            if (y == 0) {
                (*FI)(x, y) += (*Gy)(x, y);
            }
        }
    }

    // delete Gx; // RT - reused as temp buffer in solve_pde_fft, deleted later

    // solve pde and exponentiate (ie recover compressed image)
    // 注：原版此处有 fftwMutex 加锁；桥接版无共享 FFTW 计划，无需加锁。
    solve_pde_fft(FI, &L, Gx);
    delete Gx;
    delete FI;

#ifdef _OPENMP
#pragma omp parallel if (multithread)
#endif
    {
// #ifdef ART_SIMD
//         vfloat gammav = F2V (gamma);
// #endif
#ifdef _OPENMP
#pragma omp for schedule(dynamic, 16)
#endif

        for (int i = 0; i < height; i++) {
            size_t j = 0;
#ifdef ART_SIMD

            for (; j < width - 3; j += 4) {
                STVFU(L[i][j], xexpf(/*gammav **/ LVFU(L[i][j])));
            }

#endif

            for (; j < width; j++) {
                L[i][j] = xexpf(/*gamma **/ L[i][j]);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// tmo_fattal02.cc:1103-1107 —— rescale_bilinear（rescaleBilinear 的 Grid 适配）
// ---------------------------------------------------------------------------
void rescale_bilinear(const Grid &src, Grid &dst, bool multithread)
{
    rescaleBilinear(src.p, dst.p);
}

// ---------------------------------------------------------------------------
// tmo_fattal02.cc:709-866 —— 自包含 DCT-I（FFTW REDFT00 的数学等价实现）
// 说明：原版调用 FFTW 的 REDFT00。这里用同样的未归一化 DCT-I 定义直接计算：
//   Y[k] = X[0] + 2*sum_{j=1}^{n-2} X[j]*cos(pi*j*k/(n-1)) + (-1)^k*X[n-1]
// 逐行、逐列两次一维变换，与 FFTW 的二维计划完全一致；只是 O(n^2) 而非 FFT。
// ---------------------------------------------------------------------------
// cos 表按变换长度构建一次复用。此前每次 dct1 都重建整张 n×n 表，2D 变换
// 要算 2×n³ 次 cos（DRC 预览 1 秒卡的根源）；cos 表值与原式逐位一致，结果不变。
static void dct_build_table(float *tbl, int n)
{
    const int N = n - 1;
    for (int j = 0; j < n; ++j)
        for (int k = 0; k < n; ++k)
            tbl[(size_t)j * n + k] = std::cos(RT_PI * (double)(j % (2 * N)) * k / N);
}
static void dct1_table(const float *tbl, const float *in, float *out, int n)
{
    if (n < 2) { if (n == 1) out[0] = in[0]; return; }
    const int N = n - 1;
    for (int k = 0; k < n; ++k) {
        double acc = 0.5 * (double)in[0] + 0.5 * ((k & 1) ? -1.0 : 1.0) * (double)in[N];
        for (int j = 1; j < N; ++j) acc += (double)in[j] * tbl[(size_t)j * n + k];
        out[k] = (float)(2.0 * acc);
    }
}

bool dct2dRedft00(int width, int height, float *in, float *out)
{
    if (width < 2 || height < 2) return false;
    std::vector<float> tmp((size_t)width * height);
    std::vector<float> rowtbl((size_t)width * width), coltbl((size_t)height * height);
    dct_build_table(rowtbl.data(), width);
    dct_build_table(coltbl.data(), height);
    // 行变换：行间独立并行
#ifdef _OPENMP
#pragma omp parallel
#endif
    {
    std::vector<float> buf(width > height ? width : height);
#ifdef _OPENMP
#pragma omp for schedule(static)
#endif
    for (int y = 0; y < height; ++y) {
        float *src = in + (size_t)y * width;
        float *dst = tmp.data() + (size_t)y * width;
        dct1_table(rowtbl.data(), src, buf.data(), width);
        for (int x = 0; x < width; ++x) dst[x] = buf[x];
    }
    }
    // 列变换：列间独立并行（gather/scatter 步长访问）
#ifdef _OPENMP
#pragma omp parallel
#endif
    {
    std::vector<float> col(height), buf(height);
#ifdef _OPENMP
#pragma omp for schedule(static)
#endif
    for (int x = 0; x < width; ++x) {
        for (int y = 0; y < height; ++y) col[y] = tmp[(size_t)y * width + x];
        dct1_table(coltbl.data(), col.data(), buf.data(), height);
        for (int y = 0; y < height; ++y) out[(size_t)y * width + x] = buf[y];
    }
    }
    return true;
}

// tmo_fattal02.cc:832-866
bool transform_ev2normal(Grid *A, Grid *T)
{
    const int width = A->getCols(), height = A->getRows();
    for (int y = 1; y < height - 1; ++y)
        for (int x = 1; x < width - 1; ++x) (*A)(x, y) *= 0.25f;
    for (int x = 1; x < width - 1; x++) { (*A)(x, 0) *= 0.5f; (*A)(x, height - 1) *= 0.5f; }
    for (int y = 1; y < height - 1; y++) { (*A)(0, y) *= 0.5; (*A)(width - 1, y) *= 0.5f; }
    return dct2dRedft00(width, height, A->data(), T->data());
}

// tmo_fattal02.cc:869-903
bool transform_normal2ev(Grid *A, Grid *T)
{
    const int width = A->getCols(), height = A->getRows();
    if (!dct2dRedft00(width, height, A->data(), T->data())) return false;
    const float factor = 1.0f / ((height - 1) * (width - 1));
    for (int y = 0; y < height; y++)
        for (int x = 0; x < width; x++) (*T)(x, y) *= factor;
    for (int x = 0; x < width; x++) { (*T)(x, 0) *= 0.5f; (*T)(x, height - 1) *= 0.5f; }
    for (int y = 0; y < height; y++) { (*T)(0, y) *= 0.5f; (*T)(width - 1, y) *= 0.5f; }
    return true;
}

// tmo_fattal02.cc:905-916
std::vector<double> get_lambda(int n)
{
    std::vector<double> v(n);
    for (int i = 0; i < n; i++) v[i] = -4.0 * SQR(std::sin((double)i / (2 * (n - 1)) * RT_PI));
    return v;
}

// tmo_fattal02.cc:954-1074 —— solve_pde_fft（DCT-I 替代 FFTW）
void solve_pde_fft(Grid *F, Grid *U, Grid *buf)
{
    const int width = F->getCols(), height = F->getRows();
    Grid *F_tr = buf;
    if (!transform_normal2ev(F, F_tr)) {
        for (int i = 0, n = width * height; i < n; ++i) (*U)(i) = 0.f;
        return;
    }
    std::vector<double> l1 = get_lambda(height), l2 = get_lambda(width);
    for (int y = 0; y < height; y++)
        for (int x = 0; x < width; x++)
            (*F_tr)(x, y) = (float)((*F_tr)(x, y) / (l1[y] + l2[x]));
    (*F_tr)(0, 0) = 0.f;
    transform_ev2normal(F_tr, U);
}

// ---------------------------------------------------------------------------
// ipdenoise.cc:2668-2973 —— Median_Denoise（中值滤波，nth_element 等价实现）
// ---------------------------------------------------------------------------
enum DenoiseMedian { MD_3X3_SOFT = 0, MD_3X3_STRONG = 1, MD_5X5_SOFT = 2,
                     MD_5X5_STRONG = 3, MD_7X7 = 4, MD_9X9 = 5 };
inline void medianFilterWindow(const Plane<float> &in, Plane<float> &out,
                               int W, int H, int radius, bool useUpperBound, float upperBound)
{
    const int maxn = (2 * radius + 1) * (2 * radius + 1);
    std::vector<float> vals(maxn);
    for (int y = radius; y < H - radius; ++y)
        for (int x = radius; x < W - radius; ++x) {
            if (useUpperBound && in[y][x] > upperBound) { out[y][x] = in[y][x]; continue; }
            int n = 0;
            for (int dy = -radius; dy <= radius; ++dy)
                for (int dx = -radius; dx <= radius; ++dx) vals[n++] = in[y + dy][x + dx];
            std::nth_element(vals.begin(), vals.begin() + n / 2, vals.begin() + n);
            out[y][x] = vals[n / 2];
        }
}
void medianDenoise(const Plane<float> &src, Plane<float> &dst, bool useUpperBound,
                   float upperBound, int W, int H, DenoiseMedian medianType,
                   int iterations, Plane<float> *buffer)
{
    iterations = std::max(1, iterations);
    int border = 1;
    switch (medianType) {
    case MD_3X3_SOFT: case MD_3X3_STRONG: border = 1; break;
    case MD_5X5_SOFT: case MD_5X5_STRONG: border = 2; break;
    case MD_7X7: border = 3; break;
    case MD_9X9: border = 4; break;
    }
    Plane<float> owned;
    Plane<float> *buf = buffer;
    if (buf == nullptr) { owned.resize(W, H); buf = &owned; }
    const Plane<float> *cur = &src;
    Plane<float> *out = &dst;
    for (int it = 0; it < iterations; ++it) {
        for (int i = 0; i < border; ++i)
            for (int j = 0; j < W; ++j) (*out)[i][j] = (*cur)[i][j];
        int radius = (medianType == MD_3X3_SOFT || medianType == MD_3X3_STRONG) ? 1
                   : (medianType == MD_5X5_SOFT || medianType == MD_5X5_STRONG) ? 2
                   : (medianType == MD_7X7) ? 3 : 4;
        medianFilterWindow(*cur, *out, W, H, radius, useUpperBound, upperBound);
        for (int i = H - border; i < H; ++i)
            for (int j = 0; j < W; ++j) (*out)[i][j] = (*cur)[i][j];
        for (int i = border; i < H - border; ++i)
            for (int j = 0; j < border; ++j) (*out)[i][j] = (*cur)[i][j];
        for (int i = border; i < H - border; ++i)
            for (int j = W - border; j < W; ++j) (*out)[i][j] = (*cur)[i][j];
        if (it + 1 < iterations) { cur = out; out = buf; }
    }
    if (&dst != out) for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) dst[y][x] = (*out)[y][x];
}


// ---------------------------------------------------------------------------
// tmo_fattal02.cc:1109-1118 —— rescale_nearest / luminance 适配
// ---------------------------------------------------------------------------
inline void rescale_nearest(const Grid &src, Grid &dst)
{
    rescaleNearestPlane(src.p, dst.p);
}
inline float tmo_luminance(float r, float g, float b, const Mat3 &ws)
{
    return rgbLuminance(r, g, b, ws);
}

// ---------------------------------------------------------------------------
// tmo_fattal02.cc:1121-1297 —— ToneMapFattal02
// ---------------------------------------------------------------------------
void ToneMapFattal02(Plane<float> &R, Plane<float> &G, Plane<float> &B,
                     float threshold, float amount, bool satcontrol,
                     const Mat3 &ws)
{
    const int detail_level = 3;

    float alpha = 1.f;
    if (threshold < 0) alpha += (threshold * 0.9f) / 100.f;
    else if (threshold > 0) alpha += threshold / 100.f;
    float beta = 1.f - (amount * 0.3f) / 100.f;
    if (alpha <= 0 || beta <= 0) return;

    const int w = R.W, h = R.H;
    Grid Yr(w, h);
    constexpr float epsilon = 1e-4f;
    constexpr float luminance_noise_floor = 65.535f;
    constexpr float min_luminance = 1.f;

    for (int y = 0; y < h; ++y)
        for (int x = 0; x < w; ++x)
            Yr(x, y) = std::max(tmo_luminance(R[y][x], G[y][x], B[y][x], ws), min_luminance);

    int w2 = findFastDctDim(w);
    int h2 = findFastDctDim(h);
    Grid L(w2, h2);
    float scale_ratio = (float)std::max(w, h) / (float)RT_dimension_cap;
    {
        float r = scale_ratio;
        DenoiseMedian med;
        if (r >= 3) med = MD_7X7;
        else if (r >= 2) med = MD_5X5_STRONG;
        else if (r >= 1) med = MD_5X5_SOFT;
        else med = MD_3X3_STRONG;
        medianDenoise(Yr.p, Yr.p, true, luminance_noise_floor, w, h, med, 1, &L.p);
    }

    float noise = alpha * 0.01f;

    rescale_nearest(Yr, L);
    tmo_fattal02(w2, h2, L, L, alpha, beta, noise, detail_level, true);

    const float hr = (float)h2 / (float)h;
    const float wr = (float)w2 / (float)w;

    float scale = 65535.f;
    float offset = 0.f;
    {
        float ratio = 0.f;
        int ww, hh;
        if (w >= h) { ratio = 200.f / w; ww = 200; hh = ratio * h; }
        else { ratio = 200.f / h; hh = 200; ww = ratio * w; }
        Grid tmp(ww, hh);
        int sz = ww * hh;
        int idx = sz / 2;
        int oidx = LIM((int)(sz * 0.05f + 0.5f), 1, sz - 1);
        rescale_nearest(Yr, tmp);
        std::sort(tmp.data(), tmp.data() + sz);
        float oldMedian = tmp(idx);
        float old_min = 0.f;
        for (int i = 0; i <= oidx; ++i) old_min += tmp(i);
        old_min /= oidx;
        rescale_nearest(L, tmp);
        std::sort(tmp.data(), tmp.data() + sz);
        float newMedian = tmp(idx);
        scale = (oldMedian == 0.f || newMedian == 0.f) ? 65535.f : (oldMedian / newMedian);
        float new_min = 0.f;
        for (int i = 0; i <= oidx; ++i) new_min += tmp(i);
        new_min /= oidx;
        offset = old_min - new_min;
    }

    for (int y = 0; y < h; y++) {
        int yy = std::min((int)(y * hr + 1), h2 - 1);
        for (int x = 0; x < w; x++) {
            int xx = std::min((int)(x * wr + 1), w2 - 1);
            float Y = std::max(Yr(x, y), epsilon);
            float l = std::max(L(xx, yy), epsilon) * (scale / Y);
            float &r = R[y][x];
            float &g = G[y][x];
            float &b = B[y][x];
            float s = 1.f;
            if (l > 1.f) {
                r = std::max(r * l - offset, r);
                g = std::max(g * l - offset, g);
                b = std::max(b * l - offset, b);
                if (satcontrol) s = pow_F(1.f / l, 0.3f);
            } else {
                r *= l;
                g *= l;
                b *= l;
                if (satcontrol) s = pow_F(l, 0.3f);
            }
            if (satcontrol && s != 1.f) {
                float ll = tmo_luminance(r, g, b, ws);
                float rl = r - ll, gl = g - ll, bl = b - ll;
                r = ll + s * rl;
                g = ll + s * gl;
                b = ll + s * bl;
            }
        }
    }
}


// ---------------------------------------------------------------------------
// nlmeans.cc:58-474 —— A2D shim + NLMeans / laplacian / detail_mask（CPU 标量路径）
// 说明：原版含 ART_SIMD/OpenMP/abortPoint/FFTW 等分支，这里只保留等价标量数学。
// ---------------------------------------------------------------------------
struct A2D : Plane<float> {
    A2D() = default;
    A2D(int w, int h) : Plane<float>(w, h) {}
    A2D(int w, int h, int) : Plane<float>(w, h) {}
    int width() const { return W; }
    int height() const { return H; }
    void operator()(int w, int h) { resize(w, h); }
    void fill(float v) { std::fill(buf.begin(), buf.end(), v); }
};
enum class BlurType { GAUSS, BOX };
constexpr int ARRAY2D_ALIGNED = 0;
constexpr int ARRAY2D_CLEAR_DATA = 1;
inline bool xisnanf(float x) { return std::isnan(x); }
inline bool xisinff(float x) { return std::isinf(x); }
void detail_mask(const A2D &src, A2D &mask, float scaling, float threshold,
                 float ceiling, float factor, BlurType blur_type, float blur,
                 bool multithread);

void NLMeans(A2D &img, float normcoeff, int strength,
             int detail_thresh, float scale, bool multithread)
{
    if (!strength) {
        return;
    }

    

    // these two can be changed if needed. increasing max_patch_radius doesn't
    // affect performance, whereas max_search_radius *really* does
    // (the complexity is O(max_search_radius^2 * W * H))
    constexpr int max_patch_radius = 2;
    constexpr int max_search_radius = 5;

    const int search_radius = int(std::ceil(float(max_search_radius) / scale));
    const int patch_radius = int(std::ceil(float(max_patch_radius) / scale));

    const int W = img.width();
    const int H = img.height();

    // the strength parameter controls the scaling of the weights
    // (called h^2 in the papers)
    const float h2 =
        SQR(std::pow(float(strength) / 100.f, 0.9f) / 10.f /*30.f*/ / scale);

    // this is the main difference between our version and more conventional
    // nl-means implementations: instead of varying the patch size, we control
    // the detail preservation by using a varying weight scaling for the
    // pixels, depending on our estimate of how much details there are in the
    // pixel neighborhood. We do this by computing a "detail mask", using a
    // laplacian filter with additional averaging and smoothing. The
    // detail_thresh parameter controls the degree of detail preservation: the
    // (averaged, smoothed) laplacian is first normalized to [0,1], and then
    // modified by compression and offseting depending on the detail_thresh
    // parameter, i.e. mask[y][x] = mask[y][x] * (1 - f) + f,
    // where f = detail_thresh / 100
    float amount = LIM(float(detail_thresh) / 100.f, 0.f, 0.99f);
    A2D mask(W, H, ARRAY2D_ALIGNED);
    {
        A2D &LL = img;
        detail_mask(LL, mask, normcoeff, 1e-3f * normcoeff, normcoeff, amount,
                    BlurType::GAUSS, 2.f / scale, multithread);
    }

    auto &dst = img;
    const int border = search_radius + patch_radius;
    const int WW = W + border * 2;
    const int HH = H + border * 2;

    const float factor = normcoeff;
    A2D src(WW, HH, ARRAY2D_ALIGNED);
#ifdef _OPENMP
#pragma omp parallel for if (multithread)
#endif
    for (int y = 0; y < HH; ++y) {
        int yy = y <= border ? 0 : y >= H ? H - 1 : y - border;
        for (int x = 0; x < WW; ++x) {
            int xx = x <= border ? 0 : x >= W ? W - 1 : x - border;
            float Y = img[yy][xx] / factor;
            src[y][x] = Y;
        }
    }

#ifdef _OPENMP
#pragma omp parallel for if (multithread)
#endif
    for (int y = 0; y < H; ++y) {
        for (int x = 0; x < W; ++x) {
            // dst->g(y, x) = 0.f;
            dst[y][x] = 0.f;
        }
    }

    constexpr int lutsz = 8192;
    constexpr float lutfactor = 100.f / float(lutsz - 1);
    LUTf explut(lutsz);
    for (int i = 0; i < lutsz; ++i) {
        float x = float(i) * lutfactor;
        explut[i] = xexpf(-x);
    }

#ifdef _OPENMP
#pragma omp parallel for if (multithread)
#endif
    for (int y = 0; y < H; ++y) {
        for (int x = 0; x < W; ++x) {
            mask[y][x] = (1.f / std::max(mask[y][x] * h2, 1e-9f)) / lutfactor;
        }
    }

    // process by tiles, for cache locality and to parallelize
    const int tile_size = 150;
    const int ntiles_x = int(std::ceil(float(WW) / (tile_size - 2 * border)));
    const int ntiles_y = int(std::ceil(float(HH) / (tile_size - 2 * border)));
    const int ntiles = ntiles_x * ntiles_y;

#ifdef ART_SIMD
    const vfloat zerov = F2V(0.0);
    const vfloat v1e_5f = F2V(1e-5f);
    const vfloat v65535f = F2V(factor);
#endif

    // A stale preview update skips the remaining tiles (no throwing out of an
    // OpenMP region) and is unwound by the abortPoint() after it.
    

#ifdef _OPENMP
#pragma omp parallel if (multithread)
#endif
    {

#ifdef ART_SIMD
        // flush denormals to zero to avoid performance penalty
        const auto oldMode = _MM_GET_FLUSH_ZERO_MODE();
        _MM_SET_FLUSH_ZERO_MODE(_MM_FLUSH_ZERO_ON);
#endif

#ifdef _OPENMP
#pragma omp for schedule(dynamic, 2)
#endif
        for (int tile = 0; tile < ntiles; ++tile) {
            if (false) {
                continue;
            }
            const int tile_y = tile / ntiles_x;
            const int tile_x = tile % ntiles_x;

            const int start_y = tile_y * (tile_size - 2 * border);
            const int end_y = std::min(start_y + tile_size, HH);
            const int TH = end_y - start_y;

            const int start_x = tile_x * (tile_size - 2 * border);
            const int end_x = std::min(start_x + tile_size, WW);
            const int TW = end_x - start_x;

            const auto Y = [=](int y) -> int {
                return LIM(y + start_y, 0, HH - 1);
            };
            const auto X = [=](int x) -> int {
                return LIM(x + start_x, 0, WW - 1);
            };

            const auto score = [&](int tx, int ty, int zx, int zy) -> float {
                return SQR(src[Y(zy)][X(zx)] - src[Y(zy + ty)][X(zx + tx)]);
            };

            // Squared differences, then their sums over the (2p+1)^2 patch.
            //
            // The patch distance used to come from an integral image of the
            // scores, i.e. as a difference of four large cumulative sums.
            // Those are accumulated in float, so their rounding error grows
            // with the size of the tile and is unrelated to the (small)
            // distance being computed: a one-ulp change in the input moved
            // dist2, and hence the weights, by far more than the noise it
            // was meant to measure. Summing each patch directly (separably)
            // makes dist2 depend only on its own (2p+1)^2 scores, with a
            // relative error of a few ulps.
            A2D S(TW, TH, ARRAY2D_ALIGNED);
            A2D SH(TW, TH, ARRAY2D_ALIGNED);
            A2D St(TW, TH, ARRAY2D_ALIGNED);
            A2D SW(TW, TH, ARRAY2D_ALIGNED | ARRAY2D_CLEAR_DATA);

            // interior of the tile, where dist2 is needed, and the rows /
            // columns of scores that feed it
            const int iy0 = border, iy1 = TH - border; // [iy0, iy1)
            const int ix0 = border, ix1 = TW - border;
            const int sy0 = iy0 - patch_radius, sy1 = iy1 + patch_radius;
            const int sx0 = ix0 - patch_radius, sx1 = ix1 + patch_radius;

            for (int ty = -search_radius; ty <= search_radius; ++ty) {
                for (int tx = -search_radius; tx <= search_radius; ++tx) {
                    // Step 1 — squared differences, summed over the patch
                    const bool x_in_range =
                        start_x + sx0 >= 0 && start_x + sx1 - 1 < WW &&
                        start_x + sx0 + tx >= 0 &&
                        start_x + sx1 - 1 + tx < WW;
                    for (int yy = sy0; yy < sy1; ++yy) {
                        float *out = S[yy];
                        if (x_in_range) {
                            // no clamping needed along this row
                            const float *ra = src[Y(yy)] + start_x;
                            const float *rb =
                                src[Y(yy + ty)] + start_x + tx;
                            for (int xx = sx0; xx < sx1; ++xx) {
                                const float d = ra[xx] - rb[xx];
                                out[xx] = d * d;
                            }
                        } else {
                            for (int xx = sx0; xx < sx1; ++xx) {
                                out[xx] = score(tx, ty, xx, yy);
                            }
                        }
                    }
                    // same summation order for every pixel: -p, ..., +p
                    for (int yy = sy0; yy < sy1; ++yy) {
                        float *out = SH[yy];
                        const float *in = S[yy];
                        for (int xx = ix0; xx < ix1; ++xx) {
                            out[xx] = in[xx - patch_radius];
                        }
                        for (int k = -patch_radius + 1; k <= patch_radius;
                             ++k) {
                            for (int xx = ix0; xx < ix1; ++xx) {
                                out[xx] += in[xx + k];
                            }
                        }
                    }
                    for (int yy = iy0; yy < iy1; ++yy) {
                        float *out = St[yy];
                        const float *in0 = SH[yy - patch_radius];
                        for (int xx = ix0; xx < ix1; ++xx) {
                            out[xx] = in0[xx];
                        }
                        for (int k = -patch_radius + 1; k <= patch_radius;
                             ++k) {
                            const float *in = SH[yy + k];
                            for (int xx = ix0; xx < ix1; ++xx) {
                                out[xx] += in[xx];
                            }
                        }
                    }

                    // Step 2 — Compute weight and estimate for patches
                    // V(x), V(y) with y = x + t
                    for (int yy = start_y + border; yy < end_y - border; ++yy) {
                        int y = yy - border;
                        int xx = start_x + border;
#ifdef ART_SIMD
                        for (; xx < end_x - border - 3; xx += 4) {
                            int x = xx - border;
                            int sx = xx + tx;
                            int sy = yy + ty;

                            int sty = yy - start_y;
                            int stx = xx - start_x;

                            vfloat dist2 = vmaxf(LVFU(St[sty][stx]), zerov);
                            vfloat d = dist2 * LVFU(mask[y][x]);
                            vfloat weight = explut[d];
                            STVFU(SW[y - start_y][x - start_x],
                                  LVFU(SW[y - start_y][x - start_x]) + weight);
                            vfloat Y = weight * LVFU(src[sy][sx]);
                            STVFU(dst[y][x], LVFU(dst[y][x]) + Y);
                        }
#endif
                        for (; xx < end_x - border; ++xx) {
                            int x = xx - border;
                            int sx = xx + tx;
                            int sy = yy + ty;

                            int sty = yy - start_y;
                            int stx = xx - start_x;

                            float dist2 = std::max(St[sty][stx], 0.f);
                            float d = dist2 * mask[y][x];
                            float weight = explut[d];
                            SW[y - start_y][x - start_x] += weight;
                            float Y = weight * src[sy][sx];
                            dst[y][x] += Y;

                            assert(!std::isinf(dst[y][x]));
                            assert(!std::isnan(dst[y][x]));
                        }
                    }
                }
            }

            // Compute final estimate at pixel x = (x1, x2)
            for (int yy = start_y + border; yy < end_y - border; ++yy) {
                int y = yy - border;
                int xx = start_x + border;
#ifdef ART_SIMD
                for (; xx < end_x - border - 3; xx += 4) {
                    int x = xx - border;

                    const vfloat Y = LVFU(dst[y][x]);
                    const vfloat f =
                        (v1e_5f + LVFU(SW[y - start_y][x - start_x]));
                    STVFU(dst[y][x], (Y / f) * v65535f);
                }
#endif
                for (; xx < end_x - border; ++xx) {
                    int x = xx - border;

                    const float Y = dst[y][x];
                    const float f = (1e-5f + SW[y - start_y][x - start_x]);
                    dst[y][x] = (Y / f) * factor;

                    assert(!std::isnan(dst[y][x]));
                }
            }
        }

#ifdef ART_SIMD
        _MM_SET_FLUSH_ZERO_MODE(oldMode);
#endif
    } // omp parallel

    // (abortPoint 已剥离)
}

void laplacian(const A2D &src, A2D &dst, float threshold,
               float ceiling, float factor, bool multiThread)
{
    const int W = src.width();
    const int H = src.height();

    const auto X = [W](int x) -> int {
        return x < 0 ? x + 2 : (x >= W ? x - 2 : x);
    };

    const auto Y = [H](int y) -> int {
        return y < 0 ? y + 2 : (y >= H ? y - 2 : y);
    };

    const auto get = [&src](int y, int x) -> float {
        return std::max(src[y][x], 0.f);
    };

    dst(W, H);
    const float f = factor / ceiling;

#ifdef _OPENMP
#pragma omp parallel for if (multiThread)
#endif
    for (int y = 0; y < H; ++y) {
        int n = Y(y - 1), s = Y(y + 1);
        for (int x = 0; x < W; ++x) {
            int w = X(x - 1), e = X(x + 1);
            float v = -8.f * get(y, x) + get(n, x) + get(s, x) + get(y, w) +
                      get(y, e) + get(n, w) + get(n, e) + get(s, w) + get(s, e);
            dst[y][x] = LIM(std::abs(v) - threshold, 0.f, ceiling) * f;
        }
    }
}



void detail_mask(const A2D &src, A2D &mask, float scaling,
                 float threshold, float ceiling, float factor,
                 BlurType blur_type, float blur, bool multithread)
{
    const int W = src.width();
    const int H = src.height();
    mask(W, H);

    if (W < 8 || H < 8) {
        mask.fill(1.f);
    } else {
        A2D L2(W / 4, H / 4, ARRAY2D_ALIGNED);
        A2D m2(W / 4, H / 4, ARRAY2D_ALIGNED);
        rescaleBilinear(src, L2);
#ifdef _OPENMP
#pragma omp parallel for if (multithread)
#endif
        for (int y = 0; y < H / 4; ++y) {
            for (int x = 0; x < W / 4; ++x) {
                L2[y][x] = xlin2log(std::max(L2[y][x] / scaling, 0.f), 50.f);
            }
        }
        laplacian(L2, m2, threshold / scaling, ceiling / scaling, factor,
                  multithread);
        rescaleBilinear(m2, mask);

        const auto scurve = [](float x) -> float {
            constexpr float b = 101.f;
            constexpr float a = 2.23f;
            return xlin2log(pow_F(x, a), b);
        };

        const float thr = 1.f - factor;
#ifdef _OPENMP
#pragma omp parallel for if (multithread)
#endif
        for (int y = 0; y < H; ++y) {
            for (int x = 0; x < W; ++x) {
                mask[y][x] = scurve(LIM01(mask[y][x] + thr));
            }
        }

        if (blur_type == BlurType::GAUSS) {
            // 就地模糊整个函数跑——外面包 omp parallel 只会起 N 个线程各自
            // 完整踩同一块 mask（真并行在 gaussianBlur 内部的 gauss 行/列
            // 循环里，这里再包一层纯属 32 路竞态写坏堆，NLMeans 开多线程后
            // 被堆探针逮到）。直接调用。
            gaussianBlur<float>(mask, mask, W, H, blur);
        } else if (blur_type == BlurType::BOX) {
            if (int(blur) > 0) {
                for (int i = 0; i < 3; ++i) {
                    boxblurPlane(mask, mask, (int)blur);
                }
            }
        }
    }

#if 0
    {
        Imagefloat tmp(W, H);
        for (int i = 0; i < H; ++i) {
            for (int j = 0; j < W; ++j) {
                tmp.r(i, j) = tmp.g(i, j) = tmp.b(i, j) = mask[i][j] * 65535.f;
            }
        }
        tmp.saveTIFF("/tmp/mask.tif", 16);
    }
#endif
}

// ---------------------------------------------------------------------------
// guidedfilter.h —— 带 guide 的 guidedFilterLog 重载（ipsmoothing 使用）
// ---------------------------------------------------------------------------
void guidedFilterLogGuide(const Plane<float> &guide, float base, Plane<float> &chan,
                          int r, float eps)
{
    for (int y = 0; y < chan.H; ++y) for (int x = 0; x < chan.W; ++x)
        chan[y][x] = xlin2log(mx(chan[y][x], 0.f), base);
    guidedFilter(guide, chan, chan, r, eps);
    for (int y = 0; y < chan.H; ++y) for (int x = 0; x < chan.W; ++x)
        chan[y][x] = xlog2lin(mx(chan[y][x], 0.f), base);
}

// ---------------------------------------------------------------------------
// ipsmoothing.cc:360-436 —— guided_smoothing
// ---------------------------------------------------------------------------
// ipsmoothing.cc:55 的内部枚举是 { L, C, LC }（0=明度,1=色度,2=明度+色度），
// procparams 的 channel_1 值直接 int 强转过来（ipsmoothing.cc:1096/1102），
// 值序必须与之一致——此前 LC/C 值互换导致「色度」选中时跑了全 RGB 平滑。
enum GSChannel { GS_L = 0, GS_C = 1, GS_LC = 2 };
void guided_smoothing(A2D &R, A2D &G, A2D &B, const Mat3 &ws, const Mat3 &iws,
                      GSChannel chan, int radius, float epsilon, double scale)
{
    int r = std::max((int)std::round(radius / scale), 0);
    if (r > 0) {
        const int W = R.width(), H = R.height();
        A2D iR(W, H, 0), iG(W, H, 0), iB(W, H, 0);
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
            iR[y][x] = R[y][x]; iG[y][x] = G[y][x]; iB[y][x] = B[y][x];
        }
        const bool rgb = (chan == GS_LC);
        const bool luminance = (chan == GS_L);
        if (rgb) {
            guidedFilterLog(10.f, R, r, epsilon);
            guidedFilterLog(10.f, G, r, epsilon);
            guidedFilterLog(10.f, B, r, epsilon);
        } else {
            A2D guide(W, H, 0);
            for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
                float l = rgbLuminance(R[y][x], G[y][x], B[y][x], ws);
                guide[y][x] = xlin2log(mx(l, 0.f), 10.f);
            }
            guidedFilterLogGuide(guide, 10.f, R, r, epsilon);
            guidedFilterLogGuide(guide, 10.f, G, r, epsilon);
            guidedFilterLogGuide(guide, 10.f, B, r, epsilon);

            for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
                float rr = R[y][x], gg = G[y][x], bb = B[y][x];
                float ir = iR[y][x], ig = iG[y][x], ib = iB[y][x];
                float iY, iu, iv, oY, ou, ov;
                rgb2yuv(ir, ig, ib, iY, iu, iv, ws);
                rgb2yuv(rr, gg, bb, oY, ou, ov, ws);
                if (luminance) { ou = iu; ov = iv; }
                else {
                    float bump = oY > 1e-5f ? iY / oY : 1.f;
                    ou *= bump; ov *= bump; oY = iY;
                }
                yuv2rgb(oY, ou, ov, R[y][x], G[y][x], B[y][x], ws);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// ipsmoothing.cc:438-462 —— find_region
// ---------------------------------------------------------------------------
void find_region(const A2D &mask, int &min_x, int &min_y, int &max_x, int &max_y)
{
    const int W = mask.width(), H = mask.height();
    min_x = W - 1; min_y = H - 1; max_x = 0; max_y = 0;
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x)
        if (mask[y][x] > 0.f) {
            min_x = std::min(min_x, x); max_x = std::max(max_x, x);
            min_y = std::min(min_y, y); max_y = std::max(max_y, y);
        }
    ++max_x; ++max_y;
}

// ---------------------------------------------------------------------------
// ipsmoothing.cc:464-524 —— gaussian_smoothing（直接卷积替代 FFTW 卷积）
// ---------------------------------------------------------------------------
void gaussian_smoothing(A2D &R, A2D &G, A2D &B, const Mat3 &ws, GSChannel chan,
                        double sigma, double scale)
{
    double s = sigma / scale;
    const int W = R.width(), H = R.height();
    A2D kernel;
    const bool high_precision = s > 0;
    if (high_precision) buildGaussianKernel(s, kernel);
    const auto blur = [&](A2D &a) {
        if (high_precision) {
            DirectConvolution conv(kernel, W, H);
            A2D tmp(W, H, 0);
            conv(a, tmp);
            for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) a[y][x] = tmp[y][x];
        } else {
            gaussianBlur<float>(a, a, W, H, s);
        }
    };
    if (chan == GS_LC) { blur(R); blur(G); blur(B); }
    else {
        const bool luminance = (chan == GS_L);
        A2D iR(W, H, 0), iG(W, H, 0), iB(W, H, 0);
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
            iR[y][x] = R[y][x]; iG[y][x] = G[y][x]; iB[y][x] = B[y][x];
        }
        blur(R); blur(G); blur(B);
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
            float iY, iu, iv, oY, ou, ov;
            rgb2yuv(iR[y][x], iG[y][x], iB[y][x], iY, iu, iv, ws);
            rgb2yuv(R[y][x], G[y][x], B[y][x], oY, ou, ov, ws);
            if (luminance) yuv2rgb(oY, iu, iv, R[y][x], G[y][x], B[y][x], ws);
            else yuv2rgb(iY, ou, ov, R[y][x], G[y][x], B[y][x], ws);
        }
    }
}

// ---------------------------------------------------------------------------
// ipsmoothing.cc:753-804 —— halation
// ---------------------------------------------------------------------------
void halation(A2D &R, A2D &G, A2D &B, int size, float color)
{
    if (size <= 0) return;
    A2D kernel(2 * size + 1, 2 * size + 1, 0);
    float radius = (float)size;
    for (int i = -size, y = 0; i <= size; ++i, ++y)
        for (int j = -size, x = 0; j <= size; ++j, ++x) {
            float dist = SQR(i) + SQR(j);
            float e = dist == 0.f ? 1.f : 1.f / dist;
            kernel[y][x] = e * std::max((radius - std::sqrt(dist)) / radius, 0.f);
        }
    float norm = 0.f;
    for (int y = 0; y < kernel.height(); ++y) for (int x = 0; x < kernel.width(); ++x) norm += kernel[y][x];
    for (auto &v : kernel.buf) v /= norm;
    const int W = R.width(), H = R.height();
    DirectConvolution conv(kernel, W, H);
    A2D hR(W, H, 0), hG(W, H, 0), hB(W, H, 0);
    conv(R, hR); conv(G, hG); conv(B, hB);
    constexpr float cR = 0.7f, cB = 1.f;
    const float cG = 1.f - color / 3.f;
    const auto halate = [](float &rgbv, float blurred, float c) {
        float halated = (rgbv - blurred) * c;
        rgbv = halated + blurred;
    };
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        halate(R[y][x], hR[y][x], cR);
        halate(G[y][x], hG[y][x], cG);
        halate(B[y][x], hB[y][x], cB);
    }
}

// ---------------------------------------------------------------------------
// ipsmoothing.cc:91-356 —— 镜头/运动模糊核与 lens_motion_blur
// ---------------------------------------------------------------------------
void blur_2D_Bspline(const A2D &src, A2D &dst)
{
    const int height = src.height(), width = src.width();
    constexpr int FSIZE = 5;
    constexpr float filter[FSIZE] = {1.f / 16.f, 4.f / 16.f, 6.f / 16.f, 4.f / 16.f, 1.f / 16.f};
    for (int i = 0; i < height; ++i) for (int j = 0; j < width; ++j) {
        float acc = 0.f;
        for (int ii = 0; ii < FSIZE; ++ii) for (int jj = 0; jj < FSIZE; ++jj) {
            const int row = LIM(i + (ii - (FSIZE - 1) / 2), 0, height - 1);
            const int col = LIM(j + (jj - (FSIZE - 1) / 2), 0, width - 1);
            acc += filter[ii] * filter[jj] * src[row][col];
        }
        dst[j][i] = acc;
    }
}
void create_lens_kernel(A2D &buffer, const float n, const float m, const float k, const float rotation)
{
    const int width = buffer.width(), height = buffer.height();
    const float eps = 1.f / (float)width;
    const float radius = float(width / 2);
    for (int i = 0; i < height; ++i) for (int j = 0; j < width; ++j) {
        const float x = (i - 1) / radius - 1;
        const float y = (j - 1) / radius - 1;
        const float r = std::hypot(x, y);
        const float M = std::cos((2.f * std::asin(k) + RT_PI_F * m) / (2.f * n)) /
                        std::cos((2.f * std::asin(k * std::cos(n * (std::atan2(y, x) + rotation))) + RT_PI_F * m) / (2.f * n));
        buffer[i][j] = (M >= r + eps);
    }
}
void create_motion_kernel(A2D &buffer, const float angle, const float curvature, const float offset)
{
    const int width = buffer.width();
    for (auto &v : buffer.buf) v = 0.f;
    const float A = curvature / 2.f, B = 1.f;
    const float C = -A * offset * offset + B * offset;
    const float eps = 1.f / (float)width;
    const float radius = float(width / 2);
    const float corr_angle = -RT_PI_F / 4.f - angle;
    const float M[2][2] = {{std::cos(corr_angle), -std::sin(corr_angle)},
                           {std::sin(corr_angle),  std::cos(corr_angle)}};
    for (int i = 0; i < 8 * width; ++i) {
        const float x = (i / 8.f - 1) / radius - 1;
        const float X = x - offset;
        const float y = X * X * A + X * B + C;
        const float rot_x = x * M[0][0] + y * M[0][1];
        const float rot_y = x * M[1][0] + y * M[1][1];
        const int y_f[2] = {(int)std::round((rot_y + 1) * radius - eps), (int)std::round((rot_y + 1) * radius + eps)};
        const int x_f[2] = {(int)std::round((rot_x + 1) * radius - eps), (int)std::round((rot_x + 1) * radius + eps)};
        for (int l = 0; l < 2; ++l) for (int m = 0; m < 2; ++m)
            if (x_f[l] > 0 && x_f[l] < width - 1 && y_f[m] > 0 && y_f[m] < width - 1)
                buffer[y_f[m]][x_f[l]] = 1.f;
    }
}
float compute_norm(A2D &buffer)
{
    float norm = 0.f;
    for (int y = 0; y < buffer.height(); ++y) for (int x = 0; x < buffer.width(); ++x) norm += buffer[y][x];
    return norm;
}
void normalize_kernel(A2D &buffer, const float norm)
{
    for (auto &v : buffer.buf) v /= norm;
}
struct LensBlurParams {
    int mode = 0;  // 0=LENS, 1=MOTION
    double radius = 1.0;
    float angle = 0.f, curvature = 0.f, offset = 0.f, numblades = 5.f;
};
bool build_blur_kernel(A2D &out, const LensBlurParams &p, double scale)
{
    int radius = (int)std::ceil(p.radius / scale);
    if (radius < 1) return false;
    int kersz = 2 * radius + 1;
    A2D buf(kersz, kersz, 0);
    out(kersz, kersz);
    constexpr float torad = RT_PI_F / 180.f;
    if (p.mode == 1) create_motion_kernel(buf, (p.angle + 90) * torad, p.curvature, p.offset);
    else create_lens_kernel(buf, p.numblades, 1.f, 1.f, p.angle * torad + RT_PI_F);
    blur_2D_Bspline(buf, out);
    float norm = compute_norm(out);
    normalize_kernel(out, norm);
    return true;
}
void lens_motion_blur(Plane<float> &R, Plane<float> &G, Plane<float> &B,
                      const A2D &mask, const LensBlurParams &p, double scale)
{
    const int W = R.W, H = R.H;
    A2D kernel;
    if (build_blur_kernel(kernel, p, scale)) {
        DirectConvolution conv(kernel, W, H);
        A2D bmask(W, H, 0);
        conv(mask, bmask);
        const auto process = [&](Plane<float> &plane) {
            Plane<float> tmp(W, H);
            for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x)
                tmp[y][x] = plane[y][x] * LIM01(mask[y][x]);
            conv(tmp, tmp);
            for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x)
                if (bmask[y][x] > 1e-6f) tmp[y][x] /= bmask[y][x];
            for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x)
                plane[y][x] = intp(LIM01(mask[y][x]), tmp[y][x], plane[y][x]);
        };
        process(R); process(G); process(B);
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
        for (int k = 0; k < height; ++k) {
            for (int i = 0; i < skip; ++i) dst[k * width + i] = lo[k * width + i] + hi[k * width + i];
            for (int i = skip; i < width; ++i)
                dst[k * width + i] = 0.5f * (lo[k * width + i] + hi[k * width + i] +
                                             lo[k * width + i - skip] - hi[k * width + i - skip]);
        }
    }
    void synthesisHaarV(const float *lo, const float *hi, float *dst, int width, int height) const
    {
        for (int i = 0; i < skip; ++i) for (int j = 0; j < width; ++j)
            dst[width * i + j] = lo[i * width + j] + hi[i * width + j];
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
        std::vector<float> tmpLo((size_t)m_w), tmpHi((size_t)m_w);
        // 分析滤波器 = Daub4_anal（lopass 与 hipass 数组相邻）
        float fV[2 * kDaub4Len], fH[2 * kDaub4Len];
        for (int n = 0; n < 2; ++n) for (int i = 0; i < kDaub4Len; ++i) {
            fV[kDaub4Len * n + i] = kDaub4Anal[n][i];
            fH[kDaub4Len * n + i] = kDaub4Anal[n][i];
        }
        if (subsamp_out) {
            for (int row = 0; row < m_h; row += 2) {
                analysisSubsampV(src, tmpLo.data(), tmpHi.data(), fV, fV + kDaub4Len,
                                 kDaub4Len, kDaub4Offset, m_w, m_h, row);
                analysisSubsampH(tmpLo.data(), dst, wavcoeffs[1], fH, fH + kDaub4Len,
                                 kDaub4Len, kDaub4Offset, m_w, m_w2, row / 2);
                analysisSubsampH(tmpHi.data(), wavcoeffs[2], wavcoeffs[3], fH, fH + kDaub4Len,
                                 kDaub4Len, kDaub4Offset, m_w, m_w2, row / 2);
            }
        } else {
            for (int row = 0; row < m_h; ++row) {
                analysisHaarV(src, tmpLo.data(), tmpHi.data(), m_w, m_h, row);
                analysisHaarH(tmpLo.data(), dst, wavcoeffs[1], m_w, row);
                analysisHaarH(tmpHi.data(), wavcoeffs[2], wavcoeffs[3], m_w, row);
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

// ---------------------------------------------------------------------------
// ipsmoothing.cc:806-961 —— wavelet_smoothing（CPU 标量路径）
// ---------------------------------------------------------------------------
void wavelet_smoothing(Plane<float> &Rp, Plane<float> &Gp, Plane<float> &Bp,
                       const Mat3 &ws, float strength, int levels, float gamma,
                       double scale, GSChannel chan)
{
    if (strength <= 0.1f) return;
    const int W = Rp.W, H = Rp.H;
    A2D R(W, H, 0), G(W, H, 0), B(W, H, 0);
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        R[y][x] = Rp[y][x]; G[y][x] = Gp[y][x]; B[y][x] = Bp[y][x];
    }
    const int nlevels = std::max(levels - (int)std::log2(scale), 2);
    constexpr float eps = 0.01f;
    const float s = SQR((float)strength / 125.f * (1.f + strength / 25.f));
    const auto mad = [](float *coeffs, int len) -> float {
        float med = 0.f;
        std::vector<float> buf(len);
        for (int i = 0; i < len; ++i) buf[i] = std::abs(coeffs[i]);
        findMinMaxPercentile(buf.data(), len, 0.5f, med, 0.5f, med);
        return med / 0.6745f;
    };
    const auto wav = [&](float *data) {
        WaveletDecomposition wd(data, W, H, nlevels, 1, 1);
        for (int lvl = 0; lvl < wd.maxlevel(); ++lvl)
            for (int dir = 1; dir < 4; ++dir) {
                const int lW = wd.level_W(lvl), lH = wd.level_H(lvl);
                float **coeffs = wd.level_coeffs(lvl);
                float m = SQR(mad(coeffs[dir], lW * lH) * 65535.f);
                float level_factor = (float)(m * 5.0 / (lvl + 1));
                const int n = lW * lH;
                for (int i = 0; i < n; ++i) {
                    float mag = SQR(coeffs[dir][i] * 65535.f);
                    float sf = mag / (mag + level_factor * s *
                                xexpf(-mag / std::max(9 * level_factor * s, 1e-12f)) + eps);
                    float f = SQR(sf) / (sf + eps);
                    coeffs[dir][i] *= f;
                }
            }
        wd.reconstruct(data);
    };
    if (gamma > 1.f) {
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
            R[y][x] = pow_F(std::max(R[y][x], 0.f), 1.f / gamma);
            G[y][x] = pow_F(std::max(G[y][x], 0.f), 1.f / gamma);
            B[y][x] = pow_F(std::max(B[y][x], 0.f), 1.f / gamma);
        }
    }
    if (chan == GS_LC) { wav(R.buf.data()); wav(G.buf.data()); wav(B.buf.data()); }
    else {
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x)
            rgb2yuv(R[y][x], G[y][x], B[y][x], G[y][x], R[y][x], B[y][x], ws);
        if (chan == GS_L) wav(G.buf.data());
        else { wav(R.buf.data()); wav(B.buf.data()); }
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x)
            yuv2rgb(G[y][x], R[y][x], B[y][x], R[y][x], G[y][x], B[y][x], ws);
    }
    if (gamma > 1.f) {
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
            Rp[y][x] = pow_F(std::max(R[y][x], 0.f), gamma);
            Gp[y][x] = pow_F(std::max(G[y][x], 0.f), gamma);
            Bp[y][x] = pow_F(std::max(B[y][x], 0.f), gamma);
        }
    } else {
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
            Rp[y][x] = R[y][x]; Gp[y][x] = G[y][x]; Bp[y][x] = B[y][x];
        }
    }
}




// ---------------------------------------------------------------------------
// extern "C" ABI 所需的 POD 结构（全部为 C 布局，params->xxx 已参数化）
// ---------------------------------------------------------------------------

// ipcolorcorrection.cc: 单个 color correction region
// mode: 0=YUV, 1=RGB, 2=RGB_LUMINANCE(rgbluminance), 3=HSL, 4=JZAZBZ, 5=LUT
struct ArtCCRegion {
    int mode = 0;
    int enabled = 0;
    int hsl = 0;
    int jzazbz = 0;
    int rgbmode = 0;      // 0=YUV/JZAZBZ, 1=RGB, 2=RGB+luminance
    float a = 0.f, b = 0.f;
    float abca = 0.f, abcb = 0.f;
    float slope[3] = {1.f, 1.f, 1.f};
    float offset[3] = {0.f, 0.f, 0.f};
    float power[3] = {1.f, 1.f, 1.f};
    float pivot[3] = {1.f, 1.f, 1.f};
    float compression[3][2] = {{0.f, 0.f}, {0.f, 0.f}, {0.f, 0.f}};
    float saturation = 1.f;
    float outsaturation = 1.f;
    float hueshift = 0.f;
    float hslgamma = 1.f;
    // HSL 模式逐行染色定义（procparams hue[3]/sat[3]/factor[3]）：
    // ipcolorcorrection.cc:334-365 用三个槽分别构造 slope/offset/power 行。
    float hue[3] = {0.f, 0.f, 0.f};
    float sat[3] = {0.f, 0.f, 0.f};
    float factor[3] = {0.f, 0.f, 0.f};
    // LUT 模式：外部提供等价的 CLUT 应用回调（原版 CLUTApplication 依赖 lcms/GUI）
    void *lut_ctx = nullptr;
    void (*lut_apply)(void *ctx, int W, float *r, float *g, float *b) = nullptr;
};

// ipsmoothing.cc: 单个 smoothing region
// mode: 0=NLMEANS, 1=WAVELETS, 2=GUIDED, 3=GAUSSIAN, 4=GAUSSIAN_GLOW,
//       5=NOISE, 6=LENS, 7=MOTION, 8=HALATION
// channel: procparams Channel 值直接强转 GSChannel（0=L, 1=C, 2=LC）
struct ArtSmoothRegion {
    int mode = 2;
    int channel = 2;      // 0=L(明度), 1=C(色度), 2=LC(明度+色度)
    int enabled = 1;
    int iterations = 1;
    double sigma = 1.0;
    float falloff = 0.5f;
    int radius = 5;
    float epsilon = 1.f;
    int nlstrength = 20, nldetail = 20;
    float wav_strength = 50.f, wav_gamma = 1.f;
    int wav_levels = 4;
    int noise_strength = 20, noise_coarseness = 20;
    LensBlurParams lens;
    float halation_size = 1.0f;   // procparams 是 double（GUI 0.001..5）
    float halation_color = 0.f;
};

// ipbw.cc: blackAndWhite 参数
struct ArtBWParams {
    float mixerRed = 43.f, mixerGreen = 33.f, mixerBlue = 30.f;
    float gammaRed = 0.f, gammaGreen = 0.f, gammaBlue = 0.f;
    const char *setting = "NormalContrast";
    const char *filter = "";
    int colorCastEnabled = 0;
    float colorCastBottom = 0.f;  // 饱和度
    float colorCastTop = 0.f;     // 色相（度）
};

// filmnegativeproc.cc: FilmNegative 参数
struct ArtFilmNegParams {
    int enabled = 1;
    float greenExp = 1.f;
    float redRatio = 1.f;
    float blueRatio = 1.f;
    float refInput[3] = {0.f, 0.f, 0.f};   // 0 => 用中值估计
    float refOutput[3] = {0.f, 0.f, 0.f};  // 0 => MAXVALF/24
    int backCompat = 0;  // 0=CURRENT, 1=V1, 2=V2
    // backCompat 时由调用方提供 RAW 白平衡乘数（imgsrc->getWBMults 的结果）
    float wb_rm = 1.f, wb_gm = 1.f, wb_bm = 1.f, wb_autoGainComp = 1.f;
    float wb2_rm = 1.f, wb2_gm = 1.f, wb2_bm = 1.f;  // V2 分支的 3500K 乘数
};

// ---------------------------------------------------------------------------
// ipcolorcorrection.cc:127-188 / 463-600 —— CDL 核心（标量路径）
// ---------------------------------------------------------------------------
void cc_abcoord2(float x, float y, float &a, float &b, const Mat3 &ws)
{
    const auto abcoord = [](float v) -> float {
        return SGN(v) * xlog2lin(std::abs(v), 4.f);
    };
    x = abcoord(x);
    y = abcoord(y);
    float h = std::atan2(y, x) / (2.f * RT_PI_F);
    float s = std::sqrt(SQR(x) + SQR(y));
    float u, v;
    // hs2uv
    if (h < 0.f) h += 1.f;
    else if (h > 1.f) h -= 1.f;
    float R, G, B;
    hsl2rgb(h, s, 0.5f, R, G, B);
    R /= 65535.f; G /= 65535.f; B /= 65535.f;
    float Y;
    rgb2yuv(R, G, B, Y, u, v, ws);
    float s2;
    yuv2hsl(u, v, h, s2);
    hsl2yuv(h, s, u, v);
    a = v;
    b = u;
}

void cc_yuv2jzazbz(float &Y, float &u, float &v, const Mat3 &ws)
{
    float R, G, B;
    yuv2rgb(Y, u, v, R, G, B, ws);
    rgb2jzazbz(R / 65535.f, G / 65535.f, B / 65535.f, Y, v, u, ws);
}
void cc_jzazbz2yuv(float &Jz, float &az, float &bz, const Mat3 &ws, const Mat3 &iws)
{
    float R, G, B;
    jzazbz2rgb(Jz, az, bz, R, G, B, iws);
    rgb2yuv(R * 65535.f, G * 65535.f, B * 65535.f, Jz, bz, az, ws);
}
void cc_yuv2hsl(float Y, float u, float v, float &h, float &s, float &l, const Mat3 &ws)
{
    float R, G, B;
    yuv2rgb(Y, u, v, R, G, B, ws);
    rgb2hsl(R, G, B, h, s, l);
    h *= 2.f * RT_PI_F;
}
void cc_hsl2yuv(float h, float s, float l, float &Y, float &u, float &v, const Mat3 &ws)
{
    h /= (2.f * RT_PI_F);
    if (h < 0.f) h += 1.f;
    else if (h > 1.f) h -= 1.f;
    float R, G, B;
    hsl2rgb(h, s, l, R, G, B);
    rgb2yuv(R, G, B, Y, u, v, ws);
}

// ipcolorcorrection.cc:334-372 —— HSL 模式的逐行染色：hue/sat/factor 三个槽
// 分别构造 slope/offset/power 行（槽位语义：0=高光染色 Slope、1=阴影染色
// Offset、2=中间调染色 Power）。sat 按 ^2.5 压缩、factor/100+1 为强度。
void cc_hsl_rows(ArtCCRegion &reg, const Mat3 &ws)
{
    bool any = false;
    for (int c = 0; c < 3; ++c) {
        if (reg.hue[c] != 0.f || reg.sat[c] != 0.f || reg.factor[c] != 0.f) {
            any = true;
            break;
        }
    }
    if (!any) {
        return;
    }
    float slope[3] = {1.f, 1.f, 1.f}, offset[3] = {0.f, 0.f, 0.f};
    float power[3] = {1.f, 1.f, 1.f};
    for (int c = 0; c < 3; ++c) {
        const float hue = (reg.hue[c] / 180.f) * RT_PI_F;
        float s01 = reg.sat[c] / 100.f;
        s01 = s01 < 0.f ? 0.f : (s01 > 1.f ? 1.f : s01);
        const float sat = std::pow(s01, 2.5f);
        const float f = (reg.factor[c] / 100.f) + 1.f;
        // hs2uv 的等价舞步（cc_abcoord2 同款）：hsl→yuv→hsl→yuv
        float h01 = hue / (2.f * RT_PI_F);
        if (h01 < 0.f) h01 += 1.f;
        else if (h01 > 1.f) h01 -= 1.f;
        float R, G, B, Y, u, v, h2, s2;
        hsl2rgb(h01, sat, 0.5f, R, G, B);
        R /= 65535.f; G /= 65535.f; B /= 65535.f;
        rgb2yuv(R, G, B, Y, u, v, ws);
        yuv2hsl(u, v, h2, s2);
        hsl2yuv(h2, sat, u, v);
        // Y=0.5 处取 RGB，换到 0..2 域（原版 yuv2rgb(0.5,...) 后 ×2）
        yuv2rgb(0.5f * 65535.f, u, v, R, G, B, ws);
        R = R / 32767.5f; G = G / 32767.5f; B = B / 32767.5f;
        switch (c) {
        case 0: // SLOPE
            slope[0] = R * f; slope[1] = G * f; slope[2] = B * f;
            break;
        case 1: // OFFSET
            offset[0] = R + f - 2.f; offset[1] = G + f - 2.f; offset[2] = B + f - 2.f;
            break;
        default: // POWER
            power[0] = (2.f - R) * (2.f - f);
            power[1] = (2.f - G) * (2.f - f);
            power[2] = (2.f - B) * (2.f - f);
            break;
        }
    }
    for (int c = 0; c < 3; ++c) {
        reg.slope[c] = slope[c];
        reg.offset[c] = offset[c];
        reg.power[c] = power[c];
        reg.pivot[c] = 1.f;
        if (slope[c] != 1.f || offset[c] != 0.f || power[c] != 1.f) {
            reg.enabled = 1;
        }
    }
}

void cc_cdl(const ArtCCRegion &reg, float &Y, float &u, float &v,
            const Mat3 &ws, const Mat3 &iws, float fR, float fG, float fB)
{
    const float *slope = reg.slope;
    const float *offset = reg.offset;
    const float *power = reg.power;
    const float *pivot = reg.pivot;
    const float saturation = reg.saturation;
    const float hueshift = reg.hueshift;
    const float outsaturation = reg.outsaturation;
    const float (*compression)[2] = reg.compression;

    if (hueshift != 0.f) {
        float h, s;
        if (reg.hsl) {
            float l;
            cc_yuv2hsl(Y, u, v, h, s, l, ws);
            h += hueshift;
            cc_hsl2yuv(h, s, l, Y, u, v, ws);
        } else {
            if (reg.jzazbz) cc_yuv2jzazbz(Y, u, v, ws);
            yuv2hsl(u, v, h, s);
            h += hueshift;
            hsl2yuv(h, s, u, v);
            if (reg.jzazbz) cc_jzazbz2yuv(Y, u, v, ws, iws);
        }
    }

    if (reg.rgbmode) {
        if (saturation != 1.f) { u *= saturation; v *= saturation; }
        if (reg.enabled) {
            float rgb[3];
            yuv2rgb(Y, u, v, rgb[0], rgb[1], rgb[2], ws);
            const bool use_gamma = reg.hsl && reg.hslgamma != 1.f;
            for (int i = 0; i < 3; ++i) {
                float vv = rgb[i] / 65535.f;
                if (use_gamma && vv > 0.f) vv = pow_F(vv, 1.f / reg.hslgamma);
                vv = vv * slope[i] + offset[i] / 2.f;
                if (vv > 0.f) {
                    if (pivot[i] != 1.f) vv = pow_F(vv / pivot[i], power[i]) * pivot[i];
                    else vv = pow_F(vv, power[i]);
                    if (compression[i][0] != 0.f)
                        vv = xlogf(vv * compression[i][0] + 1.f) / compression[i][1];
                } else vv = 0.f;
                if (use_gamma && vv > 0.f) vv = pow_F(vv, reg.hslgamma);
                rgb[i] = vv * 65535.f;
            }
            if (reg.rgbmode != 2) {
                rgb2yuv(rgb[0], rgb[1], rgb[2], Y, u, v, ws);
            } else {
                float rr, gg, bb;
                yuv2rgb(Y, u, v, rr, gg, bb, ws);
                float Y1 = rgbLuminance(rr + (rgb[0] - rr) * fR,
                                        gg + (rgb[1] - gg) * fG,
                                        bb + (rgb[2] - bb) * fB, ws);
                if (Y > 0.f) { float f = Y1 / Y; u *= f; v *= f; }
                Y = Y1;
            }
        }
        float f = mx(Y, 0.f);
        u += f * reg.abcb;
        v += f * reg.abca;
        if (outsaturation != 1.f) { u *= outsaturation; v *= outsaturation; }
    } else {
        if (reg.enabled) {
            float YY = (Y / 65535.f) * slope[0] + offset[0] / 2.f;
            if (YY > 0.f) {
                if (pivot[0] != 1.f) YY = pow_F(YY / pivot[0], power[0]) * pivot[0];
                else YY = pow_F(YY, power[0]);
                if (compression[0][0] != 0.f)
                    YY = xlogf(YY * compression[0][0] + 1.f) / compression[0][1];
                YY *= 65535.f;
            } else YY = 0.f;
            if (Y > 0.f) { float f = YY / Y; Y = YY; u *= f; v *= f; }
            else Y = YY;
        }
        if (reg.jzazbz) cc_yuv2jzazbz(Y, u, v, ws);
        if (saturation != 1.f) { u *= saturation; v *= saturation; }
        float f = mx(Y, 0.f);
        u += f * reg.abcb;
        v += f * reg.abca;
        if (outsaturation != 1.f) { u *= outsaturation; v *= outsaturation; }
        if (reg.jzazbz) cc_jzazbz2yuv(Y, u, v, ws, iws);
    }
}

// ---------------------------------------------------------------------------
// ipsmoothing.cc:526-616 —— nlmeans_smoothing（CPU 标量路径）
// ---------------------------------------------------------------------------
void nlmeans_smoothing_cpu(A2D &R, A2D &G, A2D &B, const Mat3 &ws, const Mat3 &iws,
                           GSChannel chan, int strength, int detail, int iterations,
                           double scale)
{
    A2D iY;
    const int W = R.width(), H = R.height();
    if (chan == GS_L) {
        iY(W, H);
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
            float u, v;
            rgb2yuv(R[y][x], G[y][x], B[y][x], iY[y][x], u, v, ws);
        }
        for (int i = 0; i < iterations; ++i) NLMeans(iY, 1.f, strength, detail, (float)scale, true);
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
            float Y, u, v;
            rgb2yuv(R[y][x], G[y][x], B[y][x], Y, u, v, ws);
            yuv2rgb(iY[y][x], u, v, R[y][x], G[y][x], B[y][x], ws);
        }
    } else {
        if (chan == GS_C) {
            iY(W, H);
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
            for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
                float u, v;
                rgb2yuv(R[y][x], G[y][x], B[y][x], iY[y][x], u, v, ws);
            }
        }
        for (int i = 0; i < iterations; ++i) {
            NLMeans(R, 1.f, strength, detail, (float)scale, true);
            NLMeans(G, 1.f, strength, detail, (float)scale, true);
            NLMeans(B, 1.f, strength, detail, (float)scale, true);
        }
        if (chan == GS_C) {
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
            for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
                float Y, u, v;
                rgb2yuv(R[y][x], G[y][x], B[y][x], Y, u, v, ws);
                yuv2rgb(iY[y][x], u, v, R[y][x], G[y][x], B[y][x], ws);
            }
        }
    }
    (void)iws;
}

// ---------------------------------------------------------------------------
// ipbw.cc:52-213 —— computeBWMixerConstants（Glib::ustring -> const char*）
// ---------------------------------------------------------------------------
void computeBWMixerConstants(const char *setting, const char *filter,
                             float &filcor, float &mixerRed, float &mixerGreen,
                             float &mixerBlue, float &kcorec, double &rrm,
                             double &ggm, double &bbm)
{
    float somm;
    float som = mixerRed + mixerGreen + mixerBlue;
    if (som >= 0.f && som < 1.f) som = 1.f;
    if (som < 0.f && som > -1.f) som = -1.f;
    static const std::unordered_map<std::string, std::array<float, 3>> presets = {
        {"NormalContrast", {43.f, 33.f, 30.f}},
        {"Panchromatic", {33.3f, 33.3f, 33.3f}},
        {"HyperPanchromatic", {41.f, 25.f, 34.f}},
        {"LowSensitivity", {27.f, 27.f, 46.f}},
        {"HighSensitivity", {30.f, 28.f, 42.f}},
        {"Orthochromatic", {0.f, 42.f, 58.f}},
        {"HighContrast", {40.f, 34.f, 60.f}},
        {"Luminance", {30.f, 59.f, 11.f}},
        {"Landscape", {66.f, 24.f, 10.f}},
        {"Portrait", {54.f, 44.f, 12.f}},
        {"InfraRed", {-40.f, 200.f, -17.f}}};
    auto it = presets.find(setting);
    if (it != presets.end()) {
        mixerRed = it->second[0]; mixerGreen = it->second[1]; mixerBlue = it->second[2];
    }
    if (std::strcmp(setting, "RGB-Abs") == 0 || std::strcmp(setting, "ROYGCBPM-Abs") == 0)
        kcorec = som / 100.f;

    rrm = mixerRed; ggm = mixerGreen; bbm = mixerBlue;
    somm = mixerRed + mixerGreen + mixerBlue;
    if (somm >= 0.f && somm < 1.f) somm = 1.f;
    if (somm < 0.f && somm > -1.f) somm = -1.f;
    mixerRed /= somm; mixerGreen /= somm; mixerBlue /= somm;

    float filred = 1.f, filgreen = 1.f, filblue = 1.f;
    filcor = 1.f;
    static const std::unordered_map<std::string, std::array<float, 4>> filters = {
        {"None", {1.f, 1.f, 1.f, 1.f}},
        {"Red", {1.f, 0.05f, 0.f, 1.08f}},
        {"Orange", {1.f, 0.6f, 0.f, 1.35f}},
        {"Yellow", {1.f, 1.f, 0.05f, 1.23f}},
        {"YellowGreen", {0.6f, 1.f, 0.3f, 1.32f}},
        {"Green", {0.2f, 1.f, 0.3f, 1.41f}},
        {"Cyan", {0.05f, 1.f, 1.f, 1.23f}},
        {"Blue", {0.f, 0.05f, 1.f, 1.20f}},
        {"Purple", {1.f, 0.05f, 1.f, 1.23f}}};
    auto it2 = filters.find(filter ? filter : "None");
    if (it2 != filters.end()) {
        filred = it2->second[0]; filgreen = it2->second[1];
        filblue = it2->second[2]; filcor = it2->second[3];
    }
    mixerRed *= filred; mixerGreen *= filgreen; mixerBlue *= filblue;
    if (mixerRed + mixerGreen + mixerBlue == 0.f) mixerRed += 1.f;
    mixerRed = filcor * mixerRed / (mixerRed + mixerGreen + mixerBlue);
    mixerGreen = filcor * mixerGreen / (mixerRed + mixerGreen + mixerBlue);
    mixerBlue = filcor * mixerBlue / (mixerRed + mixerGreen + mixerBlue);
    if (filter && std::strcmp(filter, "None") != 0) {
        som = mixerRed + mixerGreen + mixerBlue;
        if (som >= 0.f && som < 1.f) som = 1.f;
        if (som < 0.f && som > -1.f) som = -1.f;
        if (std::strcmp(setting, "RGB-Abs") == 0) kcorec = kcorec * som;
    }
}



} // anonymous namespace

extern "C" {


// ===========================================================================
// extern "C" ABI —— 7 个模块
// ===========================================================================

// ---------------------------------------------------------------------------
// 1. ipcolorcorrection.cc:38-953 —— colorCorrection
// 输入/输出为 YUV 域平面（r=v, g=Y, b=u），与 ART 的 setMode(YUV) 一致。
// abmask[i][y][x] / Lmask[i][y][x]：blend 掩码（NULL 表示全 1）。
// ---------------------------------------------------------------------------
void artalgo_color_correction(float **r, float **g, float **b, int W, int H,
                              const float *ws9, const float *iws9,
                              int n, const ArtCCRegion *regions,
                              float ***abmask, float ***Lmask)
{
    if (!regions || n <= 0) return;
    Mat3 ws = mat3_from(ws9, kDefaultWS);
    Mat3 iws = mat3_from(iws9, kDefaultIWS);
    float abca_arr[256], abcb_arr[256];
    if (n > 256) n = 256;
    // HSL 模式先用 hue/sat/factor 构造 slope/offset/power 行（局部副本，
    // ipcolorcorrection.cc 在进 CDL 前做的同一道预处理）。
    std::vector<ArtCCRegion> regs(regions, regions + n);
    for (int i = 0; i < n; ++i) {
        abca_arr[i] = regs[i].abca;
        abcb_arr[i] = regs[i].abcb;
        if (regs[i].hsl) {
            cc_hsl_rows(regs[i], ws);
        }
        if (!regs[i].rgbmode && regs[i].mode != 5)
            cc_abcoord2(regs[i].a, regs[i].b, abca_arr[i], abcb_arr[i], ws);
    }
    const float max_ws = mx(ws[1][0], ws[1][1], ws[1][2]);
    const float fR = max_ws / ws[1][0], fG = max_ws / ws[1][1], fB = max_ws / ws[1][2];

    // regs/掩码只读，行间写不相交（LUT 模式在 Rust 侧恒为 None，无回调重入风险）
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y) {
        for (int i = 0; i < n; ++i) {
            const ArtCCRegion &reg = regs[i];
            if (reg.mode == 5) {
                if (!reg.enabled) continue;
                // LUT 模式：CLUTApplication 依赖 lcms/外部 .clut 文件；
                // 由调用方通过 lut_apply 回调提供等价变换。
                if (!reg.lut_apply) continue;
                float rr[4096], gg[4096], bb[4096];
                if (W > 4096) continue;
                for (int x = 0; x < W; ++x) yuv2rgb(g[y][x], b[y][x], r[y][x], rr[x], gg[x], bb[x], ws);
                reg.lut_apply(reg.lut_ctx, W, rr, gg, bb);
                for (int x = 0; x < W; ++x) {
                    float Y, u, v;
                    rgb2yuv(rr[x], gg[x], bb[x], Y, u, v, ws);
                    float blend = abmask ? abmask[i][y][x] : 1.f;
                    float lblend = Lmask ? Lmask[i][y][x] : 1.f;
                    g[y][x] = intp(lblend, Y, g[y][x]);
                    b[y][x] = intp(blend, u, b[y][x]);
                    r[y][x] = intp(blend, v, r[y][x]);
                }
                continue;
            }
            for (int x = 0; x < W; ++x) {
                float blend = abmask ? abmask[i][y][x] : 1.f;
                float lblend = Lmask ? Lmask[i][y][x] : 1.f;
                if (blend <= 0.f && lblend <= 0.f) continue;
                float Y = g[y][x], u = b[y][x], v = r[y][x];
                float Y_new = Y, u_new = u, v_new = v;
                ArtCCRegion tmp = reg;
                tmp.abca = abca_arr[i]; tmp.abcb = abcb_arr[i];
                cc_cdl(tmp, Y_new, u_new, v_new, ws, iws, fR, fG, fB);
                g[y][x] = intp(lblend, Y_new, Y);
                b[y][x] = intp(blend, u_new, u);
                r[y][x] = intp(blend, v_new, v);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 2. ipsmoothing.cc:998-1209 —— guidedSmoothing（RGB 0..65535 工作空间）
// ---------------------------------------------------------------------------
void artalgo_guided_smoothing(float **r, float **g, float **b, int W, int H,
                              const float *ws9, const float *iws9, double scale,
                              int n, const ArtSmoothRegion *regions, float ***masks)
{
    if (!regions || n <= 0) return;
    Mat3 ws = mat3_from(ws9, kDefaultWS);
    Mat3 iws = mat3_from(iws9, kDefaultIWS);
    A2D R(W, H, 0), G(W, H, 0), B(W, H, 0);
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        R[y][x] = r[y][x] / 65535.f;
        G[y][x] = g[y][x] / 65535.f;
        B[y][x] = b[y][x] / 65535.f;
    }
    for (int i = 0; i < n; ++i) {
        const ArtSmoothRegion &reg = regions[i];
        if (!reg.enabled) continue;
        float **blend = masks ? masks[i] : nullptr;
        A2D maskA;
        if (blend) maskA.attachRows(blend, W, H);
        int min_x = 0, min_y = 0, max_x = W, max_y = H;
        if (blend) find_region(maskA, min_x, min_y, max_x, max_y);
        int ww = max_x - min_x, hh = max_y - min_y;
        if (ww <= 0 || hh <= 0) continue;
        const bool full = !blend || (reg.mode == 6 || reg.mode == 7) ||
                          ww * hh >= (W * H) / 2;
        A2D wR(ww, hh, 0), wG(ww, hh, 0), wB(ww, hh, 0);
        if (full) {
            min_x = 0; min_y = 0; max_x = W; max_y = H; ww = W; hh = H;
            wR.resize(W, H); wG.resize(W, H); wB.resize(W, H);
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
            for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
                wR[y][x] = R[y][x]; wG[y][x] = G[y][x]; wB[y][x] = B[y][x];
            }
        } else {
            for (int y = min_y; y < max_y; ++y) for (int x = min_x; x < max_x; ++x) {
                wR[y - min_y][x - min_x] = R[y][x];
                wG[y - min_y][x - min_x] = G[y][x];
                wB[y - min_y][x - min_x] = B[y][x];
            }
        }
        GSChannel ch = (GSChannel)reg.channel;
        if (reg.mode == 0) {
            nlmeans_smoothing_cpu(wR, wG, wB, ws, iws, ch, reg.nlstrength,
                                  reg.nldetail, reg.iterations, scale);
        } else if (reg.mode == 1) {
            wavelet_smoothing(wR, wG, wB, ws, reg.wav_strength, reg.wav_levels,
                              reg.wav_gamma, scale, ch);
        } else if (reg.mode == 5) {
            add_noise(wR, wG, wB, ws, reg.noise_strength, reg.noise_coarseness,
                      scale, (NoiseChannel)ch, 0, 0, W, H);
        } else if (reg.mode == 6 || reg.mode == 7) {
            if (!blend) { maskA.resize(W, H); for (auto &v : maskA.buf) v = 1.f; }
            lens_motion_blur(wR, wG, wB, maskA, reg.lens, scale);
        } else if (reg.mode == 8) {
            halation(wR, wG, wB, (int)(50 * reg.halation_size / scale), LIM01(reg.halation_color + 0.5f));
        } else if (reg.mode == 2) {
            const float epsilon = std::max(0.001f * (float)std::pow(2, -reg.epsilon), 1e-6f);
            for (int it = 0; it < reg.iterations; ++it)
                guided_smoothing(wR, wG, wB, ws, iws, ch, reg.radius, epsilon, scale);
        } else {
            double sigma = reg.sigma;
            const bool glow = (reg.mode == 4);
            for (int it = 0; it < reg.iterations; ++it) {
                gaussian_smoothing(wR, wG, wB, ws, ch, sigma, scale);
                if (glow) {
                    sigma *= 1.5;
                    float f = pow_F(reg.falloff, (float)it);
                    float f2 = 1.f + 1.f / f;
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
                    for (int y = min_y; y < max_y; ++y) for (int x = min_x; x < max_x; ++x) {
                        float &rr = wR[y - min_y][x - min_x];
                        float &gg = wG[y - min_y][x - min_x];
                        float &bb = wB[y - min_y][x - min_x];
                        rr = (R[y][x] + rr / f) / f2;
                        gg = (G[y][x] + gg / f) / f2;
                        bb = (B[y][x] + bb / f) / f2;
                    }
                }
            }
        }
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
        for (int y = min_y; y < max_y; ++y) for (int x = min_x; x < max_x; ++x) {
            float bv = blend ? blend[y][x] : 1.f;
            R[y][x] = intp(bv, wR[y - min_y][x - min_x], R[y][x]);
            G[y][x] = intp(bv, wG[y - min_y][x - min_x], G[y][x]);
            B[y][x] = intp(bv, wB[y - min_y][x - min_x], B[y][x]);
        }
    }
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        r[y][x] = R[y][x] * 65535.f;
        g[y][x] = G[y][x] * 65535.f;
        b[y][x] = B[y][x] * 65535.f;
    }
}

// ---------------------------------------------------------------------------
// 2b. ipdenoise.cc:4338-4360 finalSmoothing 的 NLMeans 步 —— 单张 Y 平面
// （0..65535）。strength/detail 即 procparams 的 NLStrength/NLDetail。
// ---------------------------------------------------------------------------
void artalgo_nlmeans_y(float **y, int W, int H, int strength, int detail,
                       float scale)
{
    if (W <= 0 || H <= 0 || strength <= 0) return;
    A2D img;
    img.attachRows(y, W, H);
    NLMeans(img, 65535.f, strength, detail, scale, true);
}

// ---------------------------------------------------------------------------
// 3. ipdehaze.cc:64-537 —— dehaze
// ---------------------------------------------------------------------------
void artalgo_dehaze(float **r, float **g, float **b, int W, int H,
                    const float *ws9, float scale, int blackpoint,
                    const double *strengthCurve, int strengthCurveN,
                    float depth, int luminance, int showDepthMap)
{
    Mat3 ws = mat3_from(ws9, kDefaultWS);
    Plane<float> R, G, B;
    R.attachRows(r, W, H); G.attachRows(g, W, H); B.attachRows(b, W, H);
    // normalize
    float maxval = 0.f;
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x)
        maxval = mx(mx(mx(maxval, R[y][x]), G[y][x]), B[y][x]);
    maxval = mx(maxval * 2.f, 65535.f);
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        R[y][x] /= maxval; G[y][x] /= maxval; B[y][x] /= maxval;
    }
    // subtract_black
    if (blackpoint > 0) {
        constexpr int sizecap = 200;
        float ratio = (float)W / (float)H;
        int ww = ratio >= 1.f ? sizecap : (int)(sizecap / ratio);
        int hh = ratio >= 1.f ? (int)(sizecap / ratio) : sizecap;
        Plane<float> rr(ww, hh), gg(ww, hh), bb(ww, hh);
        rescaleNearestPlane(R, rr); rescaleNearestPlane(G, gg); rescaleNearestPlane(B, bb);
        int radius = std::max(std::max(ww, hh) / 20, 1);
        boxblurPlane(rr, rr, radius); boxblurPlane(gg, gg, radius); boxblurPlane(bb, bb, radius);
        float black[3] = {RT_INFINITY_F, RT_INFINITY_F, RT_INFINITY_F};
        for (int y = 0; y < hh; ++y) for (int x = 0; x < ww; ++x) {
            black[0] = std::min(black[0], rr[y][x]);
            black[1] = std::min(black[1], gg[y][x]);
            black[2] = std::min(black[2], bb[y][x]);
        }
        float scaling = (float)blackpoint / 100.f;
        for (int c = 0; c < 3; ++c) black[c] = std::max(0.f, black[c] * scaling);
        Plane<float> *planes[3] = {&R, &G, &B};
        for (int c = 0; c < 3; ++c)
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
            for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x)
                (*planes[c])[y][x] = std::max((*planes[c])[y][x] - black[c], 0.f);
    }
    // dark channel / ambient
    int patchsize = std::max((int)(5 / scale), 2);
    Plane<float> dark(W, H);
    Plane<float> RR(200, 200), GG(200, 200), BB(200, 200), DD(200, 200);
    rescaleNearestPlane(R, RR); rescaleNearestPlane(G, GG); rescaleNearestPlane(B, BB);
    // guidedFilter on R,G,B at patchsize radius, epsilon 1e-1
    Plane<float> fR(W, H), fG(W, H), fB(W, H);
    guidedFilter(R, R, fR, patchsize, 1e-1f);
    guidedFilter(G, G, fG, patchsize, 1e-1f);
    guidedFilter(B, B, fB, patchsize, 1e-1f);
    // dark channel on downscaled (2x2 patches)
    const auto get_dark = [&](const Plane<float> &r0, const Plane<float> &g0,
                              const Plane<float> &b0, Plane<float> &dst,
                              int ps, const float *ambient, bool clip) {
        const int w = r0.W, h = r0.H;
        for (int y = 0; y < h; y += ps) {
            int pH = std::min(y + ps, h);
            for (int x = 0; x < w; x += ps) {
                int pW = std::min(x + ps, w);
                float val = RT_INFINITY_F;
                for (int yy = y; yy < pH; ++yy) for (int xx = x; xx < pW; ++xx) {
                    float rv = r0[yy][xx], gv = g0[yy][xx], bv = b0[yy][xx];
                    if (ambient) { rv /= ambient[0]; gv /= ambient[1]; bv /= ambient[2]; }
                    val = std::min(std::min(std::min(val, rv), gv), bv);
                }
                if (clip) val = LIM01(val);
                for (int yy = y; yy < pH; ++yy) for (int xx = x; xx < pW; ++xx) dst[yy][xx] = val;
            }
        }
    };
    get_dark(RR, GG, BB, DD, 2, nullptr, false);
    // estimate ambient light
    std::priority_queue<float> pq;
    for (int y = 0; y < DD.H; y += 2) for (int x = 0; x < DD.W; x += 2)
        if (DD[y][x] >= 0.f && DD[y][x] <= 1.f - 1e-5f) pq.push(DD[y][x]);
    if (pq.empty()) {
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
            R[y][x] *= maxval; G[y][x] *= maxval; B[y][x] *= maxval;
        }
        return;
    }
    auto percentile = [](std::priority_queue<float> &q, float prcnt) {
        size_t keep = LIM<size_t>((size_t)(q.size() * prcnt), 1, q.size());
        while (q.size() > keep) q.pop();
        return q.top();
    };
    float darklim = percentile(pq, 0.95f);
    std::priority_queue<float> lq;
    for (int y = 0; y < DD.H; y += 2) for (int x = 0; x < DD.W; x += 2) {
        if (DD[y][x] >= darklim && DD[y][x] <= 1.f)
            for (int yy = y; yy < std::min(y + 2, DD.H); ++yy)
                for (int xx = x; xx < std::min(x + 2, DD.W); ++xx)
                    lq.push(RR[yy][xx] + GG[yy][xx] + BB[yy][xx]);
    }
    if (lq.empty()) {
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
            R[y][x] *= maxval; G[y][x] *= maxval; B[y][x] *= maxval;
        }
        return;
    }
    float bright_lim = percentile(lq, 0.95f);
    double rr = 0, gg = 0, bb = 0; int cnt = 0;
    for (int y = 0; y < DD.H; y += 2) for (int x = 0; x < DD.W; x += 2) {
        if (DD[y][x] < darklim || DD[y][x] > 1.f) continue;
        for (int yy = y; yy < std::min(y + 2, DD.H); ++yy)
            for (int xx = x; xx < std::min(x + 2, DD.W); ++xx)
                if (RR[yy][xx] + GG[yy][xx] + BB[yy][xx] >= bright_lim) {
                    rr += RR[yy][xx]; gg += GG[yy][xx]; bb += BB[yy][xx]; ++cnt;
                }
    }
    cnt = std::max(cnt, 1);
    float ambient[3] = {(float)(rr / cnt), (float)(gg / cnt), (float)(bb / cnt)};
    for (int c = 0; c < 3; ++c) ambient[c] = std::max(ambient[c], 1e-5f);
    float max_t = darklim > 0 ? -1.125f * std::log(darklim)
                              : std::log(std::numeric_limits<float>::max()) / 2;
    patchsize = std::max(std::max(W, H) / 600, 2);
    get_dark(fR, fG, fB, dark, patchsize, ambient, true);
    // strength LUT
    std::vector<double> curve;
    if (strengthCurve && strengthCurveN > 0) curve.assign(strengthCurve, strengthCurve + strengthCurveN);
    else curve = {FCT_Linear};
    FlatCurve strength_curve(curve, false);
    strength_curve.setIdentityValue(0.5);
    LUTf strengthLut(65536);
    for (int i = 0; i < 65536; ++i)
        strengthLut[i] = (float)((strength_curve.getVal(gamma2curve_at((float)i) / 65535.f) - 0.5) * 1.3);
    Plane<char> add_haze(W, H);
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        float Y = rgbLuminance(R[y][x], G[y][x], B[y][x], ws) * maxval;
        float sv = strengthLut[Y];
        add_haze[y][x] = sv < 0.f;
        dark[y][x] = 1.f - std::abs(sv) * dark[y][x];
    }
    // guided filter transmission map
    int radius = patchsize * 4;
    Plane<float> t(W, H);
    guidedFilter(B, dark, t, radius, 1e-5f);
    float depthv = -depth / 100.f;
    const float teps = 1e-6f, t0 = std::max(teps, std::exp(depthv * max_t));
    float ambientY = rgbLuminance(ambient[0], ambient[1], ambient[2], ws);
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        float rgbv[3] = {R[y][x], G[y][x], B[y][x]};
        float tl = 1.f - std::min(rgbv[0] / ambient[0], std::min(rgbv[1] / ambient[1], rgbv[2] / ambient[2]));
        float mt = std::max(std::max(t[y][x], t0), tl + teps);
        if (showDepthMap) {
            R[y][x] = G[y][x] = B[y][x] = LIM01(1.f - mt);
        } else if (luminance) {
            float Y = rgbLuminance(rgbv[0], rgbv[1], rgbv[2], ws);
            float YY = (Y - ambientY) / mt + ambientY;
            if (Y > 1e-5f) {
                if (add_haze[y][x]) YY = Y + Y - YY;
                float f = YY / Y;
                R[y][x] = rgbv[0] * f; G[y][x] = rgbv[1] * f; B[y][x] = rgbv[2] * f;
            }
        } else {
            float rv = (rgbv[0] - ambient[0]) / mt + ambient[0];
            float gv = (rgbv[1] - ambient[1]) / mt + ambient[1];
            float bv = (rgbv[2] - ambient[2]) / mt + ambient[2];
            if (add_haze[y][x]) {
                R[y][x] += (R[y][x] - rv); G[y][x] += (G[y][x] - gv); B[y][x] += (B[y][x] - bv);
            } else { R[y][x] = rv; G[y][x] = gv; B[y][x] = bv; }
        }
    }
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        R[y][x] *= maxval; G[y][x] *= maxval; B[y][x] *= maxval;
    }
}

// ---------------------------------------------------------------------------
// 4. tmo_fattal02.cc:1301-1306 —— dynamicRangeCompression
// ---------------------------------------------------------------------------
void artalgo_drc(float **r, float **g, float **b, int W, int H,
                 const float *ws9, float threshold, float amount, int satcontrol)
{
    Mat3 ws = mat3_from(ws9, kDefaultWS);
    Plane<float> R, G, B;
    R.attachRows(r, W, H); G.attachRows(g, W, H); B.attachRows(b, W, H);
    ToneMapFattal02(R, G, B, threshold, amount, satcontrol != 0, ws);
}

// ---------------------------------------------------------------------------
// 5. ipfilmsim.cc:91-160 —— filmSimulation
// ART 1.26.11 的该函数仅是 CLUTApplication 的包装：没有任何标量像素数学，
// 全部工作由外部 .clut/.ctl 文件 + lcms + CTL 解释器完成。为不丢步骤，
// 这里把 CLUT 应用作为回调参数交给调用方，strength 按原版 /100 传入。
// ---------------------------------------------------------------------------
void artalgo_film_sim(float **r, float **g, float **b, int W, int H,
                      int enabled, float strength, void *clut_ctx,
                      void (*clut_apply)(void *ctx, int W, int H, float **r,
                                         float **g, float **b, float strength))
{
    if (!enabled || !clut_apply) return;
    // ART 原版把 strength/100.f 传给 CLUTApplication 构造函数；这里原样传给回调。
    clut_apply(clut_ctx, W, H, r, g, b, strength / 100.f);
}

// ---------------------------------------------------------------------------
// 6. ipbw.cc:215-367 —— blackAndWhite
// ---------------------------------------------------------------------------
void artalgo_black_and_white(float **r, float **g, float **b, int W, int H,
                             const float *ws9, const ArtBWParams *p)
{
    if (!p) return;
    float bwr = p->mixerRed, bwg = p->mixerGreen, bwb = p->mixerBlue;
    float bwrgam = p->gammaRed, bwggam = p->gammaGreen, bwbgam = p->gammaBlue;
    float gamvalr = 125.f, gamvalg = 125.f, gamvalb = 125.f;
    if (bwrgam < 0) gamvalr = 100.f;
    if (bwggam < 0) gamvalg = 100.f;
    if (bwbgam < 0) gamvalb = 100.f;
    float gammabwr = 1.f - bwrgam / gamvalr;
    float gammabwg = 1.f - bwggam / gamvalg;
    float gammabwb = 1.f - bwbgam / gamvalb;
    bool hasgammabw = gammabwr != 1.f || gammabwg != 1.f || gammabwb != 1.f;
    float filcor, kcorec = 1.f;
    double rrm, ggm, bbm;
    computeBWMixerConstants(p->setting, p->filter, filcor, bwr, bwg, bwb,
                            kcorec, rrm, ggm, bbm);
    LUTf gamma_r, gamma_g, gamma_b;
    if (hasgammabw) {
        gamma_r.resize(65536); gamma_g.resize(65536); gamma_b.resize(65536);
        for (int i = 0; i < 65536; ++i) {
            gamma_r[i] = pow_F((float)i / 65535.f, gammabwr) * 65535.f;
            gamma_g[i] = pow_F((float)i / 65535.f, gammabwg) * 65535.f;
            gamma_b[i] = pow_F((float)i / 65535.f, gammabwb) * 65535.f;
        }
    }
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        float rv = r[y][x], gv = g[y][x], bv = b[y][x];
        if (hasgammabw) { rv = gamma_r[rv]; gv = gamma_g[gv]; bv = gamma_b[bv]; }
        r[y][x] = g[y][x] = b[y][x] = ((bwr * rv + bwg * gv + bwb * bv) * kcorec);
    }
    if (p->colorCastEnabled && p->colorCastBottom > 0.f) {
        float s = pow_F(p->colorCastBottom / 100.f, 3.f);
        float h = p->colorCastTop / 180.f * RT_PI;
        float u, v;
        hsl2yuv(h, s, u, v);
        LUTf ulut(65536), vlut(65536);
        DiagonalCurve filmcurve(kFilmCurveDef);
        FlatCurve satcurve(kSatCurveDef);
        for (int i = 0; i < 65536; ++i) {
            float x = gamma_srgbclipped_at(i) / 65535.f;
            float yy = (float)filmcurve.getVal(x) * 65535.f;
            float c = (float)satcurve.getVal(x);
            hsl2yuv(h, s * c, u, v);
            ulut[i] = yy * u;
            vlut[i] = yy * v;
        }
        // setMode(YUV)：此时 r=g=b，直接 rgb2yuv 得到 Y,u,v
        Mat3 ws = mat3_from(ws9, kDefaultWS);
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
            float Y, uu, vv;
            rgb2yuv(r[y][x], g[y][x], b[y][x], Y, uu, vv, ws);
            g[y][x] = Y;
            b[y][x] = uu;
            r[y][x] = vv;
        }
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
        for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
            b[y][x] += ulut[g[y][x]];
            r[y][x] += vlut[g[y][x]];
        }
    }
}

// ---------------------------------------------------------------------------
// 7. filmnegativeproc.cc:226-416 —— FilmNegative
// ---------------------------------------------------------------------------
bool artalgo_film_negative(float **in_r, float **in_g, float **in_b,
                           float **out_r, float **out_g, float **out_b,
                           int W, int H, const ArtFilmNegParams *p,
                           float *refIn_out, float *refOut_out)
{
    if (!p || !p->enabled) return false;
    float rexp = -(p->greenExp * p->redRatio);
    float gexp = -p->greenExp;
    float bexp = -(p->greenExp * p->blueRatio);
    float refIn[3], refOut[3];
    bool refsUpdated = false;
    const auto medians = [&](int borderPercent, float *out) {
        int bW = W * borderPercent / 100, bH = H * borderPercent / 100;
        const int x1 = bW, y1 = bH, x2 = W - bW, y2 = H - bH;
        std::vector<float> rv, gv, bv;
        rv.reserve((size_t)(x2 - x1) * (y2 - y1));
        for (int i = y1; i < y2; ++i) for (int j = x1; j < x2; ++j) {
            rv.push_back(in_r[i][j]); gv.push_back(in_g[i][j]); bv.push_back(in_b[i][j]);
        }
        if (rv.empty()) { out[0] = out[1] = out[2] = 1.f; return; }
        findMinMaxPercentile(rv.data(), rv.size(), 0.5f, out[0], 0.5f, out[0]);
        findMinMaxPercentile(gv.data(), gv.size(), 0.5f, out[1], 0.5f, out[1]);
        findMinMaxPercentile(bv.data(), bv.size(), 0.5f, out[2], 0.5f, out[2]);
    };
    for (int c = 0; c < 3; ++c) { refIn[c] = p->refInput[c]; refOut[c] = p->refOutput[c]; }
    if (p->backCompat == 1) {
        medians(0, refIn);
        refOut[0] = refOut[1] = refOut[2] = MAXVALF / 24.f;
        refOut[0] *= p->wb_rm; refOut[1] *= p->wb_gm; refOut[2] *= p->wb_bm;
        refsUpdated = true;
    } else if (p->backCompat == 2) {
        float rm = p->wb_rm, gm = p->wb_gm, bm = p->wb_bm;
        float rm2 = p->wb2_rm, gm2 = p->wb2_gm, bm2 = p->wb2_bm;
        float mg = mx(rm2, gm2, bm2);
        rm2 /= mg; gm2 /= mg; bm2 /= mg;
        if (refIn[1] == 0.f) {
            medians(20, refIn);
            refOut[0] = refOut[1] = refOut[2] = MAXVALF / 24.f;
        } else if (refIn[1] > 0.f) {
            refIn[0] *= rm * p->wb_autoGainComp;
            refIn[1] *= gm * p->wb_autoGainComp;
            refIn[2] *= bm * p->wb_autoGainComp;
            refOut[0] = refOut[1] = refOut[2] = MAXVALF / 512.f;
        }
        refOut[0] *= rm * p->wb_autoGainComp / rm2;
        refOut[1] *= gm * p->wb_autoGainComp / gm2;
        refOut[2] *= bm * p->wb_autoGainComp / bm2;
        refsUpdated = true;
    } else {
        if (refIn[1] <= 0.f) { medians(20, refIn); refsUpdated = true; }
        if (refOut[1] <= 0.f) {
            refOut[0] = refOut[1] = refOut[2] = MAXVALF / 24.f;
            refsUpdated = true;
        }
    }
    float rmult = refOut[0] / pow_F(mx(refIn[0], 1.f), rexp);
    float gmult = refOut[1] / pow_F(mx(refIn[1], 1.f), gexp);
    float bmult = refOut[2] / pow_F(mx(refIn[2], 1.f), bexp);
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        out_r[y][x] = LIM(rmult * pow_F(mx(in_r[y][x], 1e-6f), rexp), 0.f, MAXVALF);
        out_g[y][x] = LIM(gmult * pow_F(mx(in_g[y][x], 1e-6f), gexp), 0.f, MAXVALF);
        out_b[y][x] = LIM(bmult * pow_F(mx(in_b[y][x], 1e-6f), bexp), 0.f, MAXVALF);
    }
    if (refIn_out) for (int c = 0; c < 3; ++c) refIn_out[c] = refIn[c];
    if (refOut_out) for (int c = 0; c < 3; ++c) refOut_out[c] = refOut[c];
    return refsUpdated;
}

// ---------------------------------------------------------------------------
// 色轮 GUI (a,b) → CDL 色度偏移 (abca,abcb)。GPU 路径要用：ART 原生在
// cc_cdl_all 里对每个 region 调 cc_abcoord2 把 a/b 转成 abca/abcb，GPU 那条链
// 没有这道预处理，之前直接把 abca/abcb 填成 1/abscale(=1) → 色轮一偏就满量程
// 色偏。这里复用同一个 cc_abcoord2，保证 CPU/GPU 两条路径口径一致。
// ---------------------------------------------------------------------------
void artalgo_cc_abcoord(float a, float b, const float *ws9, float *out_abca, float *out_abcb)
{
    Mat3 ws = mat3_from(ws9, kDefaultWS);
    cc_abcoord2(a, b, *out_abca, *out_abcb, ws);
}


} // extern "C"
