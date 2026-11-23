// 自包含 shim，让 ART 的 xtrans_demosaic.cc 原样编译（不定义 ART_SIMD，只走标量路径）。
#pragma once
#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <cstdio>
#include <iostream>
#include <memory>
#include <string>

using ushort = unsigned short;

// ---- 基础宏/函数（ART rt_math.h）----
#define MAX(a, b) ((a) > (b) ? (a) : (b))
#define MIN(a, b) ((a) < (b) ? (a) : (b))
#define CLIP(x) (x)
template <typename T> constexpr T SQR(T x) { return x * x; }
template <typename T> constexpr T LIM01(const T &a) { return std::max(T(0), std::min(a, T(1))); }
template <typename T> constexpr T intp(T a, T b, T c) { return a * b + (T(1) - a) * c; }
template <typename T> constexpr const T &min(const T &a, const T &b) { return a < b ? a : b; }
template <typename T> constexpr const T &max(const T &a, const T &b) { return a > b ? a : b; }
template <typename T> constexpr T LIM(T a, T lo, T hi) { return a < lo ? lo : (a > hi ? hi : a); }

// ---- LUTf 最小实现 ----
// 照搬 ART lut.h:310-313 的整数索引 operator[]：
//   return data[LIM<int>(index, 0, upperBound)];
// ART 的 LUTf 默认带 LUT_CLIP_BELOW|LUT_CLIP_ABOVE，整数索引被钳到 [0, size-1]。
// 漏掉这个钳位会导致 xtrans_demosaic.cc 的 cbrt[(int)xyz] 在亮部越界读 → 偶发
// 0xC0000005（X-Trans + camconst 紧白电平才会触发）。这里补上同样的钳位。
struct LUTf {
    float *data;
    unsigned size;
    explicit LUTf(int s) : data(new float[s + 3]()), size((unsigned)s) {}
    ~LUTf() { delete[] data; }
    int upper_bound() const { return (int)size - 1; }
    float &operator[](int i) { return data[LIM<int>(i, 0, upper_bound())]; }
    float operator[](int i) const { return data[LIM<int>(i, 0, upper_bound())]; }
    float &operator[](unsigned i) { return data[LIM<int>((int)i, 0, upper_bound())]; }
    float &operator[](size_t i) { return data[LIM<int>((int)i, 0, upper_bound())]; }
};

// ---- Color 常量 ----
namespace Color {
constexpr double eps = 216.0 / 24389.0;
constexpr double kappa = 24389.0 / 27.0;
}

// ---- array2D<float>：flat buffer，[row][col]，行指针 ----
template <typename T> struct array2D {
    T *buf;
    int w, h;
    array2D() : buf(nullptr), w(0), h(0) {}
    array2D(int width, int height) : buf(new T[(size_t)width * height]()), w(width), h(height) {}
    ~array2D() { delete[] buf; }
    T *operator[](int r) { return buf + (size_t)r * w; }
    const T *operator[](int r) const { return buf + (size_t)r * w; }
    void resize(int width, int height) {
        delete[] buf;
        w = width; h = height;
        buf = new T[(size_t)w * h]();
    }
};

// ---- Glib 最小 shim（plistener 进度串）----
namespace Glib {
struct ustring {
    std::string s;
    ustring() {}
    ustring(const char *p) : s(p ? p : "") {}
    static ustring compose(const ustring &a, const ustring &) { return a; }
};
}
namespace art { namespace utils {
inline Glib::ustring M(const char *) { return Glib::ustring(""); }
}}

// ---- ProgressListener：空操作 ----
struct ProgressListener {
    void setProgress(double) {}
    void setProgressStr(const Glib::ustring &) {}
};

// ---- StopWatch 空壳 ----
struct StopWatch {
    StopWatch() {}
    explicit StopWatch(const char *) {}
};

namespace art { namespace engine {

// ---- RawImage（ri）：提供 xtrans 矩阵 + rgb_cam ----
struct RawImageShim {
    int xtrans[6][6];
    float rgb_cam[3][4];
    void getXtransMatrix(int out[6][6]) const { std::memcpy(out, xtrans, sizeof(xtrans)); }
    void getRgbCam(float out[3][4]) const { std::memcpy(out, rgb_cam, sizeof(rgb_cam)); }
};

// 全局 ri（由 C ABI 入口填充），原文件用 ri->xxx
inline RawImageShim *g_ri = nullptr;
#define ri g_ri

// ---- RawImageSource：原文件把它当类用，方法是它的成员 ----
struct RawImageSource {
    int W, H;
    array2D<float> rawData;
    array2D<float> red, green, blue;
    ProgressListener *plistener;

    RawImageSource() : W(0), H(0), plistener(nullptr) {}

    void cielab(const float (*rgb)[3], float *l, float *a, float *b,
                int width, int height, int labWidth, const float xyz_cam[3][3]);
    void xtransborder_interpolate(int border, array2D<float> &red, array2D<float> &green, array2D<float> &blue);
    void xtrans_interpolate(int passes, bool useCieLab);
    void fast_xtrans_interpolate(const array2D<float> &rawData, array2D<float> &red, array2D<float> &green, array2D<float> &blue);
    void fast_xtrans_interpolate_blend(const float *const *blend, const array2D<float> &rawData,
                                       array2D<float> &red, array2D<float> &green, array2D<float> &blue);
};

}} // namespace art::engine
