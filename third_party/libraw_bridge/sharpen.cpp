// ART 1.26.11 "rld" 锐化 / 自动反卷积半径算法逐行照搬（GPL-3.0）。
// 来源：src/engine/{gauss.cc, rt_algo.cc, ipsharpen.cc, deconvautoradius.cc}
//   Copyright (c) 2004-2010 Gabor Horvath <hgabor@rawtherapee.com>
//   Copyright (c) 2017-2026 Alberto Griggio <alberto.griggio@gmail.com>
//   Copyright (c) 2017-2026 Ingo Weyrich <heckflore67@gmx.de>
//
// ART is free software: you can redistribute it and/or modify it under the
// terms of the GNU General Public License as published by the Free Software
// Foundation, either version 3 of the License, or (at your option) any later
// version.  ART is distributed in the hope that it will be useful, but
// WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY
// or FITNESS FOR A PARTICULAR PURPOSE.  See the GNU General Public License
// for more details.
//
// 去掉了 OpenMP / ART_SIMD / BENCHFUN / StopWatch / settings->verbose / assert
// 依赖，只保留标量代码路径；AlignedMatrix/AlignedVector/JaggedArray 用
// std::vector + 行指针数组替代。未定义 ART_SIMD。
//  corners boost 分支（deconvCornerBoost > 0.01）未移植：TG-7 配置中为 0。

#include <algorithm>
#include <cmath>
#include <cstring>
#include <cstdint>
#include <type_traits>
#include <vector>

namespace {

// ---- 通用小工具（对应 ART 的 rt_math.h / opthelper.h 宏）----
#define SQR(x) ((x) * (x))
#define FC(row, col) (filters >> ((((row) << 1 & 14) + ((col) & 1)) << 1) & 3)

inline float xexpf(float x) { return std::exp(x); }
inline float pow_F(float a, float b) { return std::pow(a, b); }
inline float fabsf_(float x) { return std::fabs(x); }
inline float sqrtf_(float x) { return std::sqrt(x); }

template <class A, class B>
inline typename std::common_type<A, B>::type mx(A a, B b) { return a > b ? a : b; }
template <class T> inline T mx(T a, T b, T c) { return mx(mx(a, b), c); }
template <class T> inline T mx(T a, T b, T c, T d)
{
    return mx(mx(a, b, c), d);
}
template <class A, class B>
inline typename std::common_type<A, B>::type mn(A a, B b) { return a < b ? a : b; }
template <class T> inline T mn(T a, T b, T c) { return mn(mn(a, b), c); }
template <class T> inline T intp(T a, T b, T c) { return a * b + (T(1) - a) * c; }

// 行连续的 float/char/double 二维缓冲区，模拟 ART 的 JaggedArray /
// array2D / AlignedMatrix 的 float** 访问方式。
template <class T> struct Plane {
    int W, H;
    std::vector<T> buf;
    std::vector<T *> row;

    Plane() : W(0), H(0) {}
    Plane(int w, int h) { resize(w, h); }
    void resize(int w, int h)
    {
        W = w;
        H = h;
        buf.assign((size_t)w * (size_t)h, T(0));
        row.resize(h);
        for (int i = 0; i < h; ++i) {
            row[i] = buf.data() + (size_t)i * (size_t)w;
        }
    }
    T *operator[](int i) { return row[i]; }
    const T *operator[](int i) const { return row[i]; }
    operator T **() { return row.data(); }
    operator const T *const *() const
    {
        return (const T *const *)row.data();
    }
};

// ===========================================================================
// gauss.cc —— 高斯模糊（gaussianBlur 的简化 dispatcher，buffer == nullptr）
// ===========================================================================

void compute7x7kernel(float sigma, float kernel[7][7])
{
    const double temp = -2.f * SQR(sigma);
    float sum = 0.f;
    for (int i = -3; i <= 3; ++i) {
        for (int j = -3; j <= 3; ++j) {
            if ((SQR(i) + SQR(j)) <= SQR(3.0 * 1.15)) {
                kernel[i + 3][j + 3] =
                    std::exp((SQR(i) + SQR(j)) / temp);
                sum += kernel[i + 3][j + 3];
            } else {
                kernel[i + 3][j + 3] = 0.f;
            }
        }
    }

    for (int i = 0; i < 7; ++i) {
        for (int j = 0; j < 7; ++j) {
            kernel[i][j] /= sum;
        }
    }
}

void compute5x5kernel(float sigma, float kernel[5][5])
{
    const double temp = -2.f * SQR(sigma);
    float sum = 0.f;
    for (int i = -2; i <= 2; ++i) {
        for (int j = -2; j <= 2; ++j) {
            if ((SQR(i) + SQR(j)) <= SQR(3.0 * 0.84)) {
                kernel[i + 2][j + 2] =
                    std::exp((SQR(i) + SQR(j)) / temp);
                sum += kernel[i + 2][j + 2];
            } else {
                kernel[i + 2][j + 2] = 0.f;
            }
        }
    }

    for (int i = 0; i < 5; ++i) {
        for (int j = 0; j < 5; ++j) {
            kernel[i][j] /= sum;
        }
    }
}

template <class T>
void calculateYvVFactors(const T sigma, T &b1, T &b2, T &b3, T &B, T M[3][3])
{
    // coefficient calculation
    T q;

    if (sigma < 2.5) {
        q = 3.97156 - 4.14554 * std::sqrt(1.0 - 0.26891 * sigma);
    } else {
        q = 0.98711 * sigma - 0.96330;
    }

    T b0 = 1.57825 + 2.44413 * q + 1.4281 * q * q + 0.422205 * q * q * q;
    b1 = 2.44413 * q + 2.85619 * q * q + 1.26661 * q * q * q;
    b2 = -1.4281 * q * q - 1.26661 * q * q * q;
    b3 = 0.422205 * q * q * q;
    B = 1.0 - (b1 + b2 + b3) / b0;

    b1 /= b0;
    b2 /= b0;
    b3 /= b0;

    // From: Bill Triggs, Michael Sdika: Boundary Conditions for Young-van Vliet
    // Recursive Filtering
    M[0][0] = -b3 * b1 + 1.0 - b3 * b3 - b2;
    M[0][1] = (b3 + b1) * (b2 + b3 * b1);
    M[0][2] = b3 * (b1 + b3 * b2);
    M[1][0] = b1 + b3 * b2;
    M[1][1] = -(b2 - 1.0) * (b2 + b3 * b1);
    M[1][2] = -(b3 * b1 + b3 * b3 + b2 - 1.0) * b3;
    M[2][0] = b3 * b1 + b2 + b1 * b1 - b2 * b2;
    M[2][1] =
        b1 * b2 + b3 * b2 * b2 - b1 * b3 * b3 - b3 * b3 * b3 - b3 * b2 + b3;
    M[2][2] = b3 * (b1 + b3 * b2);
}

// classical filtering if the support window is small and src != dst
template <class T>
void gauss3x3(T **src, T **dst, const int W, const int H,
              const T c0, const T c1, const T c2, const T b0, const T b1)
{
    // first row
    {
        dst[0][0] = src[0][0];

        for (int j = 1; j < W - 1; j++) {
            dst[0][j] = b1 * (src[0][j - 1] + src[0][j + 1]) + b0 * src[0][j];
        }

        dst[0][W - 1] = src[0][W - 1];
    }

#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int i = 1; i < H - 1; i++) {
        dst[i][0] = b1 * (src[i - 1][0] + src[i + 1][0]) + b0 * src[i][0];

        for (int j = 1; j < W - 1; j++) {
            dst[i][j] = c2 * (src[i - 1][j - 1] + src[i - 1][j + 1] +
                              src[i + 1][j - 1] + src[i + 1][j + 1]) +
                        c1 * (src[i - 1][j] + src[i][j - 1] + src[i][j + 1] +
                              src[i + 1][j]) +
                        c0 * src[i][j];
        }

        dst[i][W - 1] =
            b1 * (src[i - 1][W - 1] + src[i + 1][W - 1]) + b0 * src[i][W - 1];
    }

    // last row
    {
        dst[H - 1][0] = src[H - 1][0];

        for (int j = 1; j < W - 1; j++) {
            dst[H - 1][j] = b1 * (src[H - 1][j - 1] + src[H - 1][j + 1]) +
                            b0 * src[H - 1][j];
        }

        dst[H - 1][W - 1] = src[H - 1][W - 1];
    }
}

// classical filtering if the support window is small and src != dst
template <class T>
void gauss3x3mult(T **src, T **dst, const int W, const int H,
                  const T c0, const T c1, const T c2, const T b0, const T b1)
{
    // first row
    {
        dst[0][0] *= src[0][0];

        for (int j = 1; j < W - 1; j++) {
            dst[0][j] *= b1 * (src[0][j - 1] + src[0][j + 1]) + b0 * src[0][j];
        }

        dst[0][W - 1] *= src[0][W - 1];
    }

#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int i = 1; i < H - 1; i++) {
        dst[i][0] *= b1 * (src[i - 1][0] + src[i + 1][0]) + b0 * src[i][0];

        for (int j = 1; j < W - 1; j++) {
            dst[i][j] *= c2 * (src[i - 1][j - 1] + src[i - 1][j + 1] +
                               src[i + 1][j - 1] + src[i + 1][j + 1]) +
                         c1 * (src[i - 1][j] + src[i][j - 1] + src[i][j + 1] +
                               src[i + 1][j]) +
                         c0 * src[i][j];
        }

        dst[i][W - 1] *=
            b1 * (src[i - 1][W - 1] + src[i + 1][W - 1]) + b0 * src[i][W - 1];
    }

    // last row
    {
        dst[H - 1][0] *= src[H - 1][0];

        for (int j = 1; j < W - 1; j++) {
            dst[H - 1][j] *= b1 * (src[H - 1][j - 1] + src[H - 1][j + 1]) +
                             b0 * src[H - 1][j];
        }

        dst[H - 1][W - 1] *= src[H - 1][W - 1];
    }
}

template <class T>
void gauss3x3div(T **src, T **dst, T **divBuffer,
                 const int W, const int H, const T c0, const T c1, const T c2,
                 const T b0, const T b1)
{
    // first row
    {
        dst[0][0] = mx(divBuffer[0][0] / (src[0][0] > 0.f ? src[0][0] : 1.f), 0.f);

        for (int j = 1; j < W - 1; j++) {
            float tmp = (b1 * (src[0][j - 1] + src[0][j + 1]) + b0 * src[0][j]);
            dst[0][j] =
                mx(divBuffer[0][j] / (tmp > 0.f ? tmp : 1.f), 0.f);
        }

        dst[0][W - 1] = mx(
            divBuffer[0][W - 1] / (src[0][W - 1] > 0.f ? src[0][W - 1] : 1.f),
            0.f);
    }

#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int i = 1; i < H - 1; i++) {
        float tmp = (b1 * (src[i - 1][0] + src[i + 1][0]) + b0 * src[i][0]);
        dst[i][0] = mx(divBuffer[i][0] / (tmp > 0.f ? tmp : 1.f), 0.f);

        for (int j = 1; j < W - 1; j++) {
            tmp = (c2 * (src[i - 1][j - 1] + src[i - 1][j + 1] +
                         src[i + 1][j - 1] + src[i + 1][j + 1]) +
                   c1 * (src[i - 1][j] + src[i][j - 1] + src[i][j + 1] +
                         src[i + 1][j]) +
                   c0 * src[i][j]);
            dst[i][j] = mx(divBuffer[i][j] / (tmp > 0.f ? tmp : 1.f), 0.f);
        }

        tmp = (b1 * (src[i - 1][W - 1] + src[i + 1][W - 1]) + b0 * src[i][W - 1]);
        dst[i][W - 1] =
            mx(divBuffer[i][W - 1] / (tmp > 0.f ? tmp : 1.f), 0.f);
    }

    // last row
    {
        dst[H - 1][0] = mx(
            divBuffer[H - 1][0] / (src[H - 1][0] > 0.f ? src[H - 1][0] : 1.f),
            0.f);

        for (int j = 1; j < W - 1; j++) {
            float tmp = (b1 * (src[H - 1][j - 1] + src[H - 1][j + 1]) +
                         b0 * src[H - 1][j]);
            dst[H - 1][j] = mx(divBuffer[H - 1][j] / (tmp > 0.f ? tmp : 1.f), 0.f);
        }

        dst[H - 1][W - 1] = mx(
            divBuffer[H - 1][W - 1] /
                (src[H - 1][W - 1] > 0.f ? src[H - 1][W - 1] : 1.f),
            0.f);
    }
}

template <class T>
void gauss7x7div(T **src, T **dst, T **divBuffer,
                 const int W, const int H, float sigma)
{
    float kernel[7][7];
    compute7x7kernel(sigma, kernel);

    const float c31 = kernel[0][2];
    const float c30 = kernel[0][3];
    const float c22 = kernel[1][1];
    const float c21 = kernel[1][2];
    const float c20 = kernel[1][3];
    const float c11 = kernel[2][2];
    const float c10 = kernel[2][3];
    const float c00 = kernel[3][3];

#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int i = 3; i < H - 3; ++i) {
        dst[i][0] = dst[i][1] = dst[i][2] = 1.f;
        // I tried hand written SSE code but gcc vectorizes better
        for (int j = 3; j < W - 3; ++j) {
            const float val =
                c31 *
                    (src[i - 3][j - 1] + src[i - 3][j + 1] + src[i - 1][j - 3] +
                     src[i - 1][j + 3] + src[i + 1][j - 3] + src[i + 1][j + 3] +
                     src[i + 3][j - 1] + src[i + 3][j + 1]) +
                c30 * (src[i - 3][j] + src[i][j - 3] + src[i][j + 3] +
                       src[i + 3][j]) +
                c22 * (src[i - 2][j - 2] + src[i - 2][j + 2] +
                       src[i + 2][j - 2] + src[i + 2][j + 2]) +
                c21 * (src[i - 2][j - 1] + src[i - 2][j + 1] * c21 +
                       src[i - 1][j - 2] + src[i - 1][j + 2] +
                       src[i + 1][j - 2] + src[i + 1][j + 2] +
                       src[i + 2][j - 1] + src[i + 2][j + 1]) +
                c20 * (src[i - 2][j] + src[i][j - 2] + src[i][j + 2] +
                       src[i + 2][j]) +
                c11 * (src[i - 1][j - 1] + src[i - 1][j + 1] +
                       src[i + 1][j - 1] + src[i + 1][j + 1]) +
                c10 * (src[i - 1][j] + src[i][j - 1] + src[i][j + 1] +
                       src[i + 1][j]) +
                c00 * src[i][j];

            dst[i][j] = divBuffer[i][j] / std::max(val, 0.00001f);
        }
        dst[i][W - 3] = dst[i][W - 2] = dst[i][W - 1] = 1.f;
    }

    // first and last rows
    {
        for (int i = 0; i < 3; ++i) {
            for (int j = 0; j < W; ++j) {
                dst[i][j] = 1.f;
            }
        }
        for (int i = H - 3; i < H; ++i) {
            for (int j = 0; j < W; ++j) {
                dst[i][j] = 1.f;
            }
        }
    }
}

template <class T>
void gauss5x5div(T **src, T **dst, T **divBuffer,
                 const int W, const int H, float sigma)
{
    float kernel[5][5];
    compute5x5kernel(sigma, kernel);

    const float c21 = kernel[0][1];
    const float c20 = kernel[0][2];
    const float c11 = kernel[1][1];
    const float c10 = kernel[1][2];
    const float c00 = kernel[2][2];

#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int i = 2; i < H - 2; ++i) {
        dst[i][0] = dst[i][1] = 1.f;
        // I tried hand written SSE code but gcc vectorizes better
        for (int j = 2; j < W - 2; ++j) {
            const float val = c21 * (src[i - 2][j - 1] + src[i - 2][j + 1] +
                                     src[i - 1][j - 2] + src[i - 1][j + 2] +
                                     src[i + 1][j - 2] + src[i + 1][j + 2] +
                                     src[i + 2][j - 1] + src[i + 2][j + 1]) +
                              c20 * (src[i - 2][j] + src[i][j - 2] +
                                     src[i][j + 2] + src[i + 2][j]) +
                              c11 * (src[i - 1][j - 1] + src[i - 1][j + 1] +
                                     src[i + 1][j - 1] + src[i + 1][j + 1]) +
                              c10 * (src[i - 1][j] + src[i][j - 1] +
                                     src[i][j + 1] + src[i + 1][j]) +
                              c00 * src[i][j];

            dst[i][j] = divBuffer[i][j] / std::max(val, 0.00001f);
        }
        dst[i][W - 2] = dst[i][W - 1] = 1.f;
    }

    // first and last rows
    {
        for (int i = 0; i < 2; ++i) {
            for (int j = 0; j < W; ++j) {
                dst[i][j] = 1.f;
            }
        }
        for (int i = H - 2; i < H; ++i) {
            for (int j = 0; j < W; ++j) {
                dst[i][j] = 1.f;
            }
        }
    }
}

template <class T>
void gauss7x7mult(T **src, T **dst, const int W, const int H,
                  float sigma)
{
    float kernel[7][7];
    compute7x7kernel(sigma, kernel);
    const float c31 = kernel[0][2];
    const float c30 = kernel[0][3];
    const float c22 = kernel[1][1];
    const float c21 = kernel[1][2];
    const float c20 = kernel[1][3];
    const float c11 = kernel[2][2];
    const float c10 = kernel[2][3];
    const float c00 = kernel[3][3];

#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int i = 3; i < H - 3; ++i) {
        // I tried hand written SSE code but gcc vectorizes better
        for (int j = 3; j < W - 3; ++j) {
            const float val =
                c31 *
                    (src[i - 3][j - 1] + src[i - 3][j + 1] + src[i - 1][j - 3] +
                     src[i - 1][j + 3] + src[i + 1][j - 3] + src[i + 1][j + 3] +
                     src[i + 3][j - 1] + src[i + 3][j + 1]) +
                c30 * (src[i - 3][j] + src[i][j - 3] + src[i][j + 3] +
                       src[i + 3][j]) +
                c22 * (src[i - 2][j - 2] + src[i - 2][j + 2] +
                       src[i + 2][j - 2] + src[i + 2][j + 2]) +
                c21 * (src[i - 2][j - 1] + src[i - 2][j + 1] * c21 +
                       src[i - 1][j - 2] + src[i - 1][j + 2] +
                       src[i + 1][j - 2] + src[i + 1][j + 2] +
                       src[i + 2][j - 1] + src[i + 2][j + 1]) +
                c20 * (src[i - 2][j] + src[i][j - 2] + src[i][j + 2] +
                       src[i + 2][j]) +
                c11 * (src[i - 1][j - 1] + src[i - 1][j + 1] +
                       src[i + 1][j - 1] + src[i + 1][j + 1]) +
                c10 * (src[i - 1][j] + src[i][j - 1] + src[i][j + 1] +
                       src[i + 1][j]) +
                c00 * src[i][j];

            dst[i][j] *= val;
        }
    }
}

template <class T>
void gauss5x5mult(T **src, T **dst, const int W, const int H,
                  float sigma)
{
    float kernel[5][5];
    compute5x5kernel(sigma, kernel);

    const float c21 = kernel[0][1];
    const float c20 = kernel[0][2];
    const float c11 = kernel[1][1];
    const float c10 = kernel[1][2];
    const float c00 = kernel[2][2];

#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
    for (int i = 2; i < H - 2; ++i) {
        // I tried hand written SSE code but gcc vectorizes better
        for (int j = 2; j < W - 2; ++j) {
            const float val = c21 * (src[i - 2][j - 1] + src[i - 2][j + 1] +
                                     src[i - 1][j - 2] + src[i - 1][j + 2] +
                                     src[i + 1][j - 2] + src[i + 1][j + 2] +
                                     src[i + 2][j - 1] + src[i + 2][j + 1]) +
                              c20 * (src[i - 2][j] + src[i][j - 2] +
                                     src[i][j + 2] + src[i + 2][j]) +
                              c11 * (src[i - 1][j - 1] + src[i - 1][j + 1] +
                                     src[i + 1][j - 1] + src[i + 1][j + 1]) +
                              c10 * (src[i - 1][j] + src[i][j - 1] +
                                     src[i][j + 1] + src[i + 1][j]) +
                              c00 * src[i][j];

            dst[i][j] *= val;
        }
    }
}

// fast gaussian approximation if the support window is large
template <class T>
void gaussHorizontal(T **src, T **dst, const int W, const int H,
                     const double sigma)
{
    double b1, b2, b3, B, M[3][3];
    calculateYvVFactors<double>(sigma, b1, b2, b3, B, M);

    for (int i = 0; i < 3; i++)
        for (int j = 0; j < 3; j++) {
            M[i][j] /= (1.0 + b1 - b2 + b3) * (1.0 + b2 + (b1 - b3) * b3);
        }

    // 行独立递归滤波；temp2 每线程一份（递归扫描器不可共享）
#ifdef _OPENMP
#pragma omp parallel
#endif
    {
    std::vector<double> temp2(W);
#ifdef _OPENMP
#pragma omp for schedule(static)
#endif
    for (int i = 0; i < H; i++) {

        temp2[0] =
            B * src[i][0] + b1 * src[i][0] + b2 * src[i][0] + b3 * src[i][0];
        temp2[1] =
            B * src[i][1] + b1 * temp2[0] + b2 * src[i][0] + b3 * src[i][0];
        temp2[2] =
            B * src[i][2] + b1 * temp2[1] + b2 * temp2[0] + b3 * src[i][0];

        for (int j = 3; j < W; j++) {
            temp2[j] = B * src[i][j] + b1 * temp2[j - 1] + b2 * temp2[j - 2] +
                       b3 * temp2[j - 3];
        }

        double temp2Wm1 = src[i][W - 1] +
                          M[0][0] * (temp2[W - 1] - src[i][W - 1]) +
                          M[0][1] * (temp2[W - 2] - src[i][W - 1]) +
                          M[0][2] * (temp2[W - 3] - src[i][W - 1]);
        double temp2W = src[i][W - 1] +
                        M[1][0] * (temp2[W - 1] - src[i][W - 1]) +
                        M[1][1] * (temp2[W - 2] - src[i][W - 1]) +
                        M[1][2] * (temp2[W - 3] - src[i][W - 1]);
        double temp2Wp1 = src[i][W - 1] +
                          M[2][0] * (temp2[W - 1] - src[i][W - 1]) +
                          M[2][1] * (temp2[W - 2] - src[i][W - 1]) +
                          M[2][2] * (temp2[W - 3] - src[i][W - 1]);

        temp2[W - 1] = temp2Wm1;
        temp2[W - 2] =
            B * temp2[W - 2] + b1 * temp2[W - 1] + b2 * temp2W + b3 * temp2Wp1;
        temp2[W - 3] = B * temp2[W - 3] + b1 * temp2[W - 2] +
                       b2 * temp2[W - 1] + b3 * temp2W;

        for (int j = W - 4; j >= 0; j--) {
            temp2[j] = B * temp2[j] + b1 * temp2[j + 1] + b2 * temp2[j + 2] +
                       b3 * temp2[j + 3];
        }

        for (int j = 0; j < W; j++) {
            dst[i][j] = (T)temp2[j];
        }
    }
    }
}

template <class T>
void gaussVertical(T **src, T **dst, const int W, const int H,
                   const double sigma)
{
    double b1, b2, b3, B, M[3][3];
    calculateYvVFactors<double>(sigma, b1, b2, b3, B, M);

    for (int i = 0; i < 3; i++)
        for (int j = 0; j < 3; j++) {
            M[i][j] /= (1.0 + b1 - b2 + b3) * (1.0 + b2 + (b1 - b3) * b3);
        }

    // process 'numcols' columns for better usage of L1 cpu cache (especially
    // faster for large values of H)
    static const int numcols = 8;
    // 8 列块间独立递归滤波；temp2/暂存数组每线程一份（行级递归扫描器不可共享）
#ifdef _OPENMP
#pragma omp parallel
#endif
    {
    Plane<double> temp2(numcols, H);
    double temp2Hm1[numcols], temp2H[numcols], temp2Hp1[numcols];
#ifdef _OPENMP
#pragma omp for schedule(static)
#endif
    for (int i = 0; i < std::max(0, W - numcols + 1); i += numcols) {
        for (int k = 0; k < numcols; k++) {
            temp2[0][k] = B * src[0][i + k] + b1 * src[0][i + k] +
                          b2 * src[0][i + k] + b3 * src[0][i + k];
            temp2[1][k] = B * src[1][i + k] + b1 * temp2[0][k] +
                          b2 * src[0][i + k] + b3 * src[0][i + k];
            temp2[2][k] = B * src[2][i + k] + b1 * temp2[1][k] +
                          b2 * temp2[0][k] + b3 * src[0][i + k];
        }

        for (int j = 3; j < H; j++) {
            for (int k = 0; k < numcols; k++) {
                temp2[j][k] = B * src[j][i + k] + b1 * temp2[j - 1][k] +
                              b2 * temp2[j - 2][k] + b3 * temp2[j - 3][k];
            }
        }

        for (int k = 0; k < numcols; k++) {
            temp2Hm1[k] = src[H - 1][i + k] +
                          M[0][0] * (temp2[H - 1][k] - src[H - 1][i + k]) +
                          M[0][1] * (temp2[H - 2][k] - src[H - 1][i + k]) +
                          M[0][2] * (temp2[H - 3][k] - src[H - 1][i + k]);
            temp2H[k] = src[H - 1][i + k] +
                        M[1][0] * (temp2[H - 1][k] - src[H - 1][i + k]) +
                        M[1][1] * (temp2[H - 2][k] - src[H - 1][i + k]) +
                        M[1][2] * (temp2[H - 3][k] - src[H - 1][i + k]);
            temp2Hp1[k] = src[H - 1][i + k] +
                          M[2][0] * (temp2[H - 1][k] - src[H - 1][i + k]) +
                          M[2][1] * (temp2[H - 2][k] - src[H - 1][i + k]) +
                          M[2][2] * (temp2[H - 3][k] - src[H - 1][i + k]);
        }

        for (int k = 0; k < numcols; k++) {
            dst[H - 1][i + k] = temp2[H - 1][k] = temp2Hm1[k];
            dst[H - 2][i + k] = temp2[H - 2][k] =
                B * temp2[H - 2][k] + b1 * temp2[H - 1][k] + b2 * temp2H[k] +
                b3 * temp2Hp1[k];
            dst[H - 3][i + k] = temp2[H - 3][k] =
                B * temp2[H - 3][k] + b1 * temp2[H - 2][k] +
                b2 * temp2[H - 1][k] + b3 * temp2H[k];
        }

        for (int j = H - 4; j >= 0; j--) {
            for (int k = 0; k < numcols; k++) {
                dst[j][i + k] = temp2[j][k] =
                    B * temp2[j][k] + b1 * temp2[j + 1][k] +
                    b2 * temp2[j + 2][k] + b3 * temp2[j + 3][k];
            }
        }
    }
    }

    // process remaining columns（尾列串行补齐）
    Plane<double> temp2(numcols, H);
    for (int i = W - (W % numcols); i < W; i++) {
        temp2[0][0] =
            B * src[0][i] + b1 * src[0][i] + b2 * src[0][i] + b3 * src[0][i];
        temp2[1][0] =
            B * src[1][i] + b1 * temp2[0][0] + b2 * src[0][i] + b3 * src[0][i];
        temp2[2][0] = B * src[2][i] + b1 * temp2[1][0] + b2 * temp2[0][0] +
                      b3 * src[0][i];

        for (int j = 3; j < H; j++) {
            temp2[j][0] = B * src[j][i] + b1 * temp2[j - 1][0] +
                          b2 * temp2[j - 2][0] + b3 * temp2[j - 3][0];
        }

        double temp2Hm1 = src[H - 1][i] +
                          M[0][0] * (temp2[H - 1][0] - src[H - 1][i]) +
                          M[0][1] * (temp2[H - 2][0] - src[H - 1][i]) +
                          M[0][2] * (temp2[H - 3][0] - src[H - 1][i]);
        double temp2H = src[H - 1][i] +
                        M[1][0] * (temp2[H - 1][0] - src[H - 1][i]) +
                        M[1][1] * (temp2[H - 2][0] - src[H - 1][i]) +
                        M[1][2] * (temp2[H - 3][0] - src[H - 1][i]);
        double temp2Hp1 = src[H - 1][i] +
                          M[2][0] * (temp2[H - 1][0] - src[H - 1][i]) +
                          M[2][1] * (temp2[H - 2][0] - src[H - 1][i]) +
                          M[2][2] * (temp2[H - 3][0] - src[H - 1][i]);

        dst[H - 1][i] = temp2[H - 1][0] = temp2Hm1;
        dst[H - 2][i] = temp2[H - 2][0] = B * temp2[H - 2][0] +
                                          b1 * temp2[H - 1][0] + b2 * temp2H +
                                          b3 * temp2Hp1;
        dst[H - 3][i] = temp2[H - 3][0] = B * temp2[H - 3][0] +
                                          b1 * temp2[H - 2][0] +
                                          b2 * temp2[H - 1][0] + b3 * temp2H;

        for (int j = H - 4; j >= 0; j--) {
            dst[j][i] = temp2[j][0] = B * temp2[j][0] + b1 * temp2[j + 1][0] +
                                      b2 * temp2[j + 2][0] +
                                      b3 * temp2[j + 3][0];
        }
    }
}

template <class T>
void gaussVerticaldiv(T **src, T **dst, T **divBuffer, const int W, const int H,
                      const double sigma)
{
    double b1, b2, b3, B, M[3][3];
    calculateYvVFactors<double>(sigma, b1, b2, b3, B, M);

    for (int i = 0; i < 3; i++)
        for (int j = 0; j < 3; j++) {
            M[i][j] /= (1.0 + b1 - b2 + b3) * (1.0 + b2 + (b1 - b3) * b3);
        }

    // process 'numcols' columns for better usage of L1 cpu cache (especially
    // faster for large values of H)
    static const int numcols = 8;
    // 8 列块间独立递归滤波；temp2/暂存数组每线程一份
#ifdef _OPENMP
#pragma omp parallel
#endif
    {
    Plane<double> temp2(numcols, H);
    double temp2Hm1[numcols], temp2H[numcols], temp2Hp1[numcols];
#ifdef _OPENMP
#pragma omp for schedule(static)
#endif
    for (int i = 0; i < W - numcols + 1; i += numcols) {
        for (int k = 0; k < numcols; k++) {
            temp2[0][k] = B * src[0][i + k] + b1 * src[0][i + k] +
                          b2 * src[0][i + k] + b3 * src[0][i + k];
            temp2[1][k] = B * src[1][i + k] + b1 * temp2[0][k] +
                          b2 * src[0][i + k] + b3 * src[0][i + k];
            temp2[2][k] = B * src[2][i + k] + b1 * temp2[1][k] +
                          b2 * temp2[0][k] + b3 * src[0][i + k];
        }

        for (int j = 3; j < H; j++) {
            for (int k = 0; k < numcols; k++) {
                temp2[j][k] = B * src[j][i + k] + b1 * temp2[j - 1][k] +
                              b2 * temp2[j - 2][k] + b3 * temp2[j - 3][k];
            }
        }

        for (int k = 0; k < numcols; k++) {
            temp2Hm1[k] = src[H - 1][i + k] +
                          M[0][0] * (temp2[H - 1][k] - src[H - 1][i + k]) +
                          M[0][1] * (temp2[H - 2][k] - src[H - 1][i + k]) +
                          M[0][2] * (temp2[H - 3][k] - src[H - 1][i + k]);
            temp2H[k] = src[H - 1][i + k] +
                        M[1][0] * (temp2[H - 1][k] - src[H - 1][i + k]) +
                        M[1][1] * (temp2[H - 2][k] - src[H - 1][i + k]) +
                        M[1][2] * (temp2[H - 3][k] - src[H - 1][i + k]);
            temp2Hp1[k] = src[H - 1][i + k] +
                          M[2][0] * (temp2[H - 1][k] - src[H - 1][i + k]) +
                          M[2][1] * (temp2[H - 2][k] - src[H - 1][i + k]) +
                          M[2][2] * (temp2[H - 3][k] - src[H - 1][i + k]);
        }

        for (int k = 0; k < numcols; k++) {
            dst[H - 1][i + k] = mx(
                divBuffer[H - 1][i + k] / (temp2[H - 1][k] = temp2Hm1[k]), 0.f);
            dst[H - 2][i + k] = mx(
                divBuffer[H - 2][i + k] /
                    (temp2[H - 2][k] = B * temp2[H - 2][k] +
                                       b1 * temp2[H - 1][k] + b2 * temp2H[k] +
                                       b3 * temp2Hp1[k]),
                0.f);
            dst[H - 3][i + k] = mx(
                divBuffer[H - 3][i + k] /
                    (temp2[H - 3][k] = B * temp2[H - 3][k] +
                                       b1 * temp2[H - 2][k] +
                                       b2 * temp2[H - 1][k] + b3 * temp2H[k]),
                0.f);
        }

        for (int j = H - 4; j >= 0; j--) {
            for (int k = 0; k < numcols; k++) {
                dst[j][i + k] = mx(
                    divBuffer[j][i + k] /
                        (temp2[j][k] = B * temp2[j][k] + b1 * temp2[j + 1][k] +
                                       b2 * temp2[j + 2][k] +
                                       b3 * temp2[j + 3][k]),
                    0.f);
            }
        }
    }
    }

    // process remaining columns（尾列串行补齐）
    Plane<double> temp2(numcols, H);
    for (int i = W - (W % numcols); i < W; i++) {
        temp2[0][0] =
            B * src[0][i] + b1 * src[0][i] + b2 * src[0][i] + b3 * src[0][i];
        temp2[1][0] =
            B * src[1][i] + b1 * temp2[0][0] + b2 * src[0][i] + b3 * src[0][i];
        temp2[2][0] = B * src[2][i] + b1 * temp2[1][0] + b2 * temp2[0][0] +
                      b3 * src[0][i];

        for (int j = 3; j < H; j++) {
            temp2[j][0] = B * src[j][i] + b1 * temp2[j - 1][0] +
                          b2 * temp2[j - 2][0] + b3 * temp2[j - 3][0];
        }

        double temp2Hm1 = src[H - 1][i] +
                          M[0][0] * (temp2[H - 1][0] - src[H - 1][i]) +
                          M[0][1] * (temp2[H - 2][0] - src[H - 1][i]) +
                          M[0][2] * (temp2[H - 3][0] - src[H - 1][i]);
        double temp2H = src[H - 1][i] +
                        M[1][0] * (temp2[H - 1][0] - src[H - 1][i]) +
                        M[1][1] * (temp2[H - 2][0] - src[H - 1][i]) +
                        M[1][2] * (temp2[H - 3][0] - src[H - 1][i]);
        double temp2Hp1 = src[H - 1][i] +
                          M[2][0] * (temp2[H - 1][0] - src[H - 1][i]) +
                          M[2][1] * (temp2[H - 2][0] - src[H - 1][i]) +
                          M[2][2] * (temp2[H - 3][0] - src[H - 1][i]);

        dst[H - 1][i] = mx(
            divBuffer[H - 1][i] / (temp2[H - 1][0] = temp2Hm1), 0.f);
        dst[H - 2][i] = mx(
            divBuffer[H - 2][i] /
                (temp2[H - 2][0] = B * temp2[H - 2][0] + b1 * temp2[H - 1][0] +
                                   b2 * temp2H + b3 * temp2Hp1),
            0.f);
        dst[H - 3][i] = mx(
            divBuffer[H - 3][i] /
                (temp2[H - 3][0] = B * temp2[H - 3][0] + b1 * temp2[H - 2][0] +
                                   b2 * temp2[H - 1][0] + b3 * temp2H),
            0.f);

        for (int j = H - 4; j >= 0; j--) {
            dst[j][i] = mx(
                divBuffer[j][i] /
                    (temp2[j][0] = B * temp2[j][0] + b1 * temp2[j + 1][0] +
                                   b2 * temp2[j + 2][0] +
                                   b3 * temp2[j + 3][0]),
                0.f);
        }
    }
}

template <class T>
void gaussVerticalmult(T **src, T **dst, const int W, const int H,
                       const double sigma)
{
    double b1, b2, b3, B, M[3][3];
    calculateYvVFactors<double>(sigma, b1, b2, b3, B, M);

    for (int i = 0; i < 3; i++)
        for (int j = 0; j < 3; j++) {
            M[i][j] /= (1.0 + b1 - b2 + b3) * (1.0 + b2 + (b1 - b3) * b3);
        }

    // process 'numcols' columns for better usage of L1 cpu cache (especially
    // faster for large values of H)
    static const int numcols = 8;
    // 8 列块间独立递归滤波；temp2/暂存数组每线程一份
#ifdef _OPENMP
#pragma omp parallel
#endif
    {
    Plane<double> temp2(numcols, H);
    double temp2Hm1[numcols], temp2H[numcols], temp2Hp1[numcols];
#ifdef _OPENMP
#pragma omp for schedule(static)
#endif
    for (int i = 0; i < W - numcols + 1; i += numcols) {
        for (int k = 0; k < numcols; k++) {
            temp2[0][k] = B * src[0][i + k] + b1 * src[0][i + k] +
                          b2 * src[0][i + k] + b3 * src[0][i + k];
            temp2[1][k] = B * src[1][i + k] + b1 * temp2[0][k] +
                          b2 * src[0][i + k] + b3 * src[0][i + k];
            temp2[2][k] = B * src[2][i + k] + b1 * temp2[1][k] +
                          b2 * temp2[0][k] + b3 * src[0][i + k];
        }

        for (int j = 3; j < H; j++) {
            for (int k = 0; k < numcols; k++) {
                temp2[j][k] = B * src[j][i + k] + b1 * temp2[j - 1][k] +
                              b2 * temp2[j - 2][k] + b3 * temp2[j - 3][k];
            }
        }

        for (int k = 0; k < numcols; k++) {
            temp2Hm1[k] = src[H - 1][i + k] +
                          M[0][0] * (temp2[H - 1][k] - src[H - 1][i + k]) +
                          M[0][1] * (temp2[H - 2][k] - src[H - 1][i + k]) +
                          M[0][2] * (temp2[H - 3][k] - src[H - 1][i + k]);
            temp2H[k] = src[H - 1][i + k] +
                        M[1][0] * (temp2[H - 1][k] - src[H - 1][i + k]) +
                        M[1][1] * (temp2[H - 2][k] - src[H - 1][i + k]) +
                        M[1][2] * (temp2[H - 3][k] - src[H - 1][i + k]);
            temp2Hp1[k] = src[H - 1][i + k] +
                          M[2][0] * (temp2[H - 1][k] - src[H - 1][i + k]) +
                          M[2][1] * (temp2[H - 2][k] - src[H - 1][i + k]) +
                          M[2][2] * (temp2[H - 3][k] - src[H - 1][i + k]);
        }

        for (int k = 0; k < numcols; k++) {
            dst[H - 1][i + k] *= temp2[H - 1][k] = temp2Hm1[k];
            dst[H - 2][i + k] *= temp2[H - 2][k] =
                B * temp2[H - 2][k] + b1 * temp2[H - 1][k] + b2 * temp2H[k] +
                b3 * temp2Hp1[k];
            dst[H - 3][i + k] *= temp2[H - 3][k] =
                B * temp2[H - 3][k] + b1 * temp2[H - 2][k] +
                b2 * temp2[H - 1][k] + b3 * temp2H[k];
        }

        for (int j = H - 4; j >= 0; j--) {
            for (int k = 0; k < numcols; k++) {
                dst[j][i + k] *=
                    (temp2[j][k] = B * temp2[j][k] + b1 * temp2[j + 1][k] +
                                   b2 * temp2[j + 2][k] +
                                   b3 * temp2[j + 3][k]);
            }
        }
    }
    }

    // process remaining columns（尾列串行补齐）
    Plane<double> temp2(numcols, H);
    for (int i = W - (W % numcols); i < W; i++) {
        temp2[0][0] =
            B * src[0][i] + b1 * src[0][i] + b2 * src[0][i] + b3 * src[0][i];
        temp2[1][0] =
            B * src[1][i] + b1 * temp2[0][0] + b2 * src[0][i] + b3 * src[0][i];
        temp2[2][0] = B * src[2][i] + b1 * temp2[1][0] + b2 * temp2[0][0] +
                      b3 * src[0][i];

        for (int j = 3; j < H; j++) {
            temp2[j][0] = B * src[j][i] + b1 * temp2[j - 1][0] +
                          b2 * temp2[j - 2][0] + b3 * temp2[j - 3][0];
        }

        double temp2Hm1 = src[H - 1][i] +
                          M[0][0] * (temp2[H - 1][0] - src[H - 1][i]) +
                          M[0][1] * (temp2[H - 2][0] - src[H - 1][i]) +
                          M[0][2] * (temp2[H - 3][0] - src[H - 1][i]);
        double temp2H = src[H - 1][i] +
                        M[1][0] * (temp2[H - 1][0] - src[H - 1][i]) +
                        M[1][1] * (temp2[H - 2][0] - src[H - 1][i]) +
                        M[1][2] * (temp2[H - 3][0] - src[H - 1][i]);
        double temp2Hp1 = src[H - 1][i] +
                          M[2][0] * (temp2[H - 1][0] - src[H - 1][i]) +
                          M[2][1] * (temp2[H - 2][0] - src[H - 1][i]) +
                          M[2][2] * (temp2[H - 3][0] - src[H - 1][i]);

        dst[H - 1][i] *= temp2[H - 1][0] = temp2Hm1;
        dst[H - 2][i] *= temp2[H - 2][0] = B * temp2[H - 2][0] +
                                           b1 * temp2[H - 1][0] + b2 * temp2H +
                                           b3 * temp2Hp1;
        dst[H - 3][i] *= temp2[H - 3][0] = B * temp2[H - 3][0] +
                                           b1 * temp2[H - 2][0] +
                                           b2 * temp2[H - 1][0] + b3 * temp2H;

        for (int j = H - 4; j >= 0; j--) {
            dst[j][i] *=
                (temp2[j][0] = B * temp2[j][0] + b1 * temp2[j + 1][0] +
                               b2 * temp2[j + 2][0] + b3 * temp2[j + 3][0]);
        }
    }
}

enum eGaussType { GAUSS_STANDARD, GAUSS_DIV, GAUSS_MULT };

// gaussianBlurImpl 的简化 dispatcher：buffer == nullptr（无 boxblur 路径）。
// 3x3 / 5x5 / 7x7 用 src != dst 版本的核；更大 sigma 用 Young-van Vliet
// 递归（gaussHorizontal + gaussVertical{div,mult}）。
template <class T>
void gaussianBlur(T **src, T **dst, const int W, const int H,
                  const double sigma, T *buffer = nullptr,
                  eGaussType gausstype = GAUSS_STANDARD,
                  T **buffer2 = nullptr)
{
    (void)buffer;
    static constexpr auto GAUSS_SKIP = 0.25;
    static constexpr auto GAUSS_3X3_LIMIT = 0.6;
    static constexpr auto GAUSS_5X5_LIMIT = 0.84;
    static constexpr auto GAUSS_7X7_LIMIT = 1.15;

    if (sigma < GAUSS_SKIP) {
        // don't perform filtering
        if (src != dst) {
            for (int i = 0; i < H; ++i) {
                memcpy(dst[i], src[i], W * sizeof(T));
            }
        }
    } else if (sigma < GAUSS_3X3_LIMIT) {
        if (src != dst) {
            // If src != dst we can take the fast way
            // compute 3x3 kernel values
            double c0 = 1.0;
            double c1 = std::exp(-0.5 * (SQR(1.0 / sigma)));
            double c2 = std::exp(-SQR(1.0 / sigma));

            // normalize kernel values
            double sum = c0 + 4.0 * (c1 + c2);
            c0 /= sum;
            c1 /= sum;
            c2 /= sum;
            // compute kernel values for border pixels
            double b1 = std::exp(-1.0 / (2.0 * sigma * sigma));
            double bsum = 2.0 * b1 + 1.0;
            b1 /= bsum;
            double b0 = 1.0 / bsum;

            switch (gausstype) {
            case GAUSS_MULT:
                gauss3x3mult<T>(src, dst, W, H, c0, c1, c2, b0, b1);
                break;

            case GAUSS_DIV:
                gauss3x3div<T>(src, dst, buffer2, W, H, c0, c1, c2, b0, b1);
                break;

            case GAUSS_STANDARD:
                gauss3x3<T>(src, dst, W, H, c0, c1, c2, b0, b1);
                break;
            }
        } else {
            // 本桥接路径中 STANDARD 且 sigma<0.6 不会发生；为完整性保留
            // separated 3x3 的等价结果：用 gauss3x3 到临时缓冲再拷回。
            Plane<T> tmp(W, H);
            double c0 = 1.0;
            double c1 = std::exp(-0.5 * (SQR(1.0 / sigma)));
            double c2 = std::exp(-SQR(1.0 / sigma));
            double sum = c0 + 4.0 * (c1 + c2);
            c0 /= sum;
            c1 /= sum;
            c2 /= sum;
            double b1 = std::exp(-1.0 / (2.0 * sigma * sigma));
            double bsum = 2.0 * b1 + 1.0;
            b1 /= bsum;
            double b0 = 1.0 / bsum;
            gauss3x3<T>(src, tmp, W, H, c0, c1, c2, b0, b1);
            for (int i = 0; i < H; ++i) {
                memcpy(dst[i], tmp[i], W * sizeof(T));
            }
        }
    } else {
        switch (gausstype) {
        case GAUSS_MULT: {
            if (sigma <= GAUSS_5X5_LIMIT && src != dst) {
                gauss5x5mult<T>(src, dst, W, H, sigma);
            } else if (sigma <= GAUSS_7X7_LIMIT && src != dst) {
                gauss7x7mult<T>(src, dst, W, H, sigma);
            } else {
                gaussHorizontal<T>(src, src, W, H, sigma);
                gaussVerticalmult<T>(src, dst, W, H, sigma);
            }
            break;
        }

        case GAUSS_DIV: {
            if (sigma <= GAUSS_5X5_LIMIT && src != dst) {
                gauss5x5div<T>(src, dst, buffer2, W, H, sigma);
            } else if (sigma <= GAUSS_7X7_LIMIT && src != dst) {
                gauss7x7div<T>(src, dst, buffer2, W, H, sigma);
            } else {
                gaussHorizontal<T>(src, dst, W, H, sigma);
                gaussVerticaldiv<T>(dst, dst, buffer2, W, H, sigma);
            }
            break;
        }

        case GAUSS_STANDARD: {
            gaussHorizontal<T>(src, dst, W, H, sigma);
            gaussVertical<T>(dst, dst, W, H, sigma);
            break;
        }
        }
    }
}

// ===========================================================================
// rt_algo.cc —— 混合掩码 / 脉冲标记
// ===========================================================================

float calcBlendFactor(float val, float threshold)
{
    // sigmoid function
    // result is in ]0;1] range
    // inflexion point is at (x, y) (threshold, 0.5)
    return 1.f / (1.f + xexpf(16.f - 16.f * val / threshold));
}

// autoContrast == false 分支（doSharpening 总是如此调用）。
void buildBlendMask(float **luminance, float **blend, int W, int H,
                    float &contrastThreshold, float amount, bool autoContrast,
                    float blur_radius, float luminance_factor = 1.f)
{
    // doSharpening 总是以 autoContrast == false 调用，跳过自动对比度分支。
    (void)autoContrast;
    if (contrastThreshold == 0.f) {
        for (int j = 0; j < H; ++j) {
            for (int i = 0; i < W; ++i) {
                blend[j][i] = amount;
            }
        }
    } else {
        const float scale = 0.0625f / 327.68f * luminance_factor;

        for (int j = 2; j < H - 2; ++j) {
            int i = 2;
            for (; i < W - 2; ++i) {

                float contrast = sqrtf_(
                    SQR(luminance[j][i + 1] - luminance[j][i - 1]) +
                    SQR(luminance[j + 1][i] - luminance[j - 1][i]) +
                    SQR(luminance[j][i + 2] - luminance[j][i - 2]) +
                    SQR(luminance[j + 2][i] - luminance[j - 2][i])) *
                    scale;

                blend[j][i] =
                    amount * calcBlendFactor(contrast, contrastThreshold);
            }
        }

        {
            // upper border
            for (int j = 0; j < 2; ++j) {
                for (int i = 2; i < W - 2; ++i) {
                    blend[j][i] = blend[2][i];
                }
            }
            // lower border
            for (int j = H - 2; j < H; ++j) {
                for (int i = 2; i < W - 2; ++i) {
                    blend[j][i] = blend[H - 3][i];
                }
            }
            for (int j = 0; j < H; ++j) {
                // left border
                blend[j][0] = blend[j][1] = blend[j][2];
                // right border
                blend[j][W - 2] = blend[j][W - 1] = blend[j][W - 3];
            }
        }

        // blur blend mask to smooth transitions
        gaussianBlur<float>(blend, blend, W, H, blur_radius); // 2.0);
    }
}

void markImpulse(int width, int height, float **const src, char **impulse,
                 float thresh)
{
    // buffer for the lowpass image
    Plane<float> lpf(width, height);

    gaussianBlur<float>(src, lpf, width, height, mx(2.f, thresh - 1.f));

    //%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%

    float impthr = mx(1.f, 5.5f - thresh);
    float impthrDiv24 =
        impthr /
        24.0f; // Issue 1671: moved the Division outside the loop, impthr can be
               // optimized out too, but I let in the code at the moment

    for (int i = 0; i < height; i++) {
        int i1, j1, j;
        float hpfabs, hfnbrave;
        for (j = 0; j < 2; j++) {
            hpfabs = fabsf_(src[i][j] - lpf[i][j]);

            // block average of high pass data
            for (i1 = mx(0, i - 2), hfnbrave = 0.f;
                 i1 <= mn(i + 2, height - 1); i1++)
                for (j1 = 0; j1 <= j + 2; j1++) {
                    hfnbrave += fabsf_(src[i1][j1] - lpf[i1][j1]);
                }

            impulse[i][j] = (hpfabs > ((hfnbrave - hpfabs) * impthrDiv24));
        }

        for (; j < width - 2; j++) {
            hpfabs = fabsf_(src[i][j] - lpf[i][j]);

            // block average of high pass data
            for (i1 = mx(0, i - 2), hfnbrave = 0.f;
                 i1 <= mn(i + 2, height - 1); i1++)
                for (j1 = j - 2; j1 <= j + 2; j1++) {
                    hfnbrave += fabsf_(src[i1][j1] - lpf[i1][j1]);
                }

            impulse[i][j] = (hpfabs > ((hfnbrave - hpfabs) * impthrDiv24));
        }

        for (; j < width; j++) {
            hpfabs = fabsf_(src[i][j] - lpf[i][j]);

            // block average of high pass data
            for (i1 = mx(0, i - 2), hfnbrave = 0.f;
                 i1 <= mn(i + 2, height - 1); i1++)
                for (j1 = j - 2; j1 < width; j1++) {
                    hfnbrave += fabsf_(src[i1][j1] - lpf[i1][j1]);
                }

            impulse[i][j] = (hpfabs > ((hfnbrave - hpfabs) * impthrDiv24));
        }
    }
}

// ===========================================================================
// ipsharpen.cc —— deconvsharpening
// ===========================================================================

void deconvsharpening(float **luminance, float **blend, char **impulse, int W,
                      int H, double sigma, float amount)
{
    if (amount <= 0) {
        return;
    }

    const int maxiter = 20;
    const float delta_factor = 0.2f;

    if (sigma < 0.2f) {
        return;
    }

    Plane<float> tmp(W, H);
    Plane<float> tmpI(W, H);
    Plane<float> out(W, H);

    constexpr float offset = 1000.f;

    for (int i = 0; i < H; i++) {
        for (int j = 0; j < W; j++) {
            luminance[i][j] += offset;
            tmpI[i][j] = std::max(luminance[i][j], 0.f);
            out[i][j] = std::nanf("");
        }
    }

    const auto get_output = [&](int i, int j) -> float {
        if (std::isnan(tmpI[i][j])) {
            return luminance[i][j];
        }
        float b = impulse[i][j] ? 0.f : blend[i][j] * amount;
        return intp(b, std::max(tmpI[i][j], 0.0f), luminance[i][j]);
    };

    const auto check_stop = [&](int y, int x) -> void {
        if (std::isnan(out[y][x])) {
            float l = luminance[y][x];
            float delta = l * delta_factor;
            if (std::abs(tmpI[y][x] - l) > delta) {
                out[y][x] = get_output(y, x);
            }
        }
    };

    for (int k = 0; k < maxiter; k++) {
        gaussianBlur<float>(tmpI, tmp, W, H, sigma, nullptr, GAUSS_DIV, luminance);
        gaussianBlur<float>(tmp, tmpI, W, H, sigma, nullptr, GAUSS_MULT);
#ifdef _OPENMP
#pragma omp parallel for schedule(static)
#endif
        for (int y = 0; y < H; ++y) {
            for (int x = 0; x < W; ++x) {
                check_stop(y, x);
            }
        }
    }

    for (int i = 0; i < H; ++i) {
        for (int j = 0; j < W; ++j) {
            float l = out[i][j];
            if (std::isnan(l)) {
                l = get_output(i, j);
            }
            luminance[i][j] = std::max(l - offset, 0.f);
        }
    }
}

// ===========================================================================
// deconvautoradius.cc —— calcRadiusBayer
// ===========================================================================

float calcRadiusBayer(const float *const *rawData, int W, int H,
                      float lowerLimit, float upperLimit,
                      const unsigned int fc[2])
{
    float maxRatio = 1.f;
    for (int row = 4; row < H - 4; ++row) {
        for (int col = 5 + (fc[row & 1] & 1); col < W - 4; col += 2) {
            const float val00 = rawData[row][col];
            if (val00 > 0.f) {
                const float val1m1 = rawData[row + 1][col - 1];
                const float val1p1 = rawData[row + 1][col + 1];
                const float maxVal0 = std::max(val00, val1m1);
                if (val1m1 > 0.f && maxVal0 > lowerLimit) {
                    const float minVal = std::min(val00, val1m1);
                    if (maxVal0 > maxRatio * minVal) {
                        bool clipped = false;
                        if (maxVal0 == val00) { // check for influence by
                                                // clipped green in neighborhood
                            if (mx(rawData[row - 1][col - 1],
                                   rawData[row - 1][col + 1], val1p1) >=
                                upperLimit) {
                                clipped = true;
                            }
                        } else { // check for influence by clipped green in
                                 // neighborhood
                            if (mx(rawData[row][col - 2], val00,
                                   rawData[row + 2][col - 2],
                                   rawData[row + 2][col]) >= upperLimit) {
                                clipped = true;
                            }
                        }
                        if (!clipped) {
                            maxRatio = maxVal0 / minVal;
                        }
                    }
                }
                const float maxVal1 = std::max(val00, val1p1);
                if (val1p1 > 0.f && maxVal1 > lowerLimit) {
                    const float minVal = std::min(val00, val1p1);
                    if (maxVal1 > maxRatio * minVal) {
                        if (maxVal1 == val00) { // check for influence by
                                                // clipped green in neighborhood
                            if (mx(rawData[row - 1][col - 1],
                                   rawData[row - 1][col + 1], val1p1) >=
                                upperLimit) {
                                continue;
                            }
                        } else { // check for influence by clipped green in
                                 // neighborhood
                            if (mx(val00, rawData[row][col + 2],
                                   rawData[row + 2][col],
                                   rawData[row + 2][col + 2]) >= upperLimit) {
                                continue;
                            }
                        }
                        maxRatio = maxVal1 / minVal;
                    }
                }
            }
        }
    }
    float radius = std::sqrt((1.f / (std::log(1.f / maxRatio) / 2.f)) / -2.f);
    return radius;
}

// ---------------------------------------------------------------------------
// bilateral2.h 的朴素双边：RT 原版是格点近似模板（BL_OPER 宏族），预览档
// ≤1280 直接算精确滤波——空间高斯 sigma=edges_radius（bilateral2.h:682 的
// 分档半径）、值域高斯 sigma=edges_tolerance（bilateral2.h:47 的
// exp(-d²/(2·sens²))）。
// ---------------------------------------------------------------------------
void bilateral_naive(Plane<float> &src, Plane<float> &dst, int W, int H,
                     double sigma, double sens)
{
    if (sigma < 0.45) { // 与 RT dispatcher 一致：过小不滤波
        for (int y = 0; y < H; ++y) {
            for (int x = 0; x < W; ++x) dst[y][x] = src[y][x];
        }
        return;
    }
    const int r = std::max(1, (int)std::ceil(sigma * 2.0));
    const double inv2s2 = 1.0 / (2.0 * sigma * sigma);
    const double inv2r2 = 1.0 / (2.0 * std::max(sens, 1.0) * std::max(sens, 1.0));
    for (int y = 0; y < H; ++y) {
        for (int x = 0; x < W; ++x) {
            const float c = src[y][x];
            double acc = 0.0, wsum = 0.0;
            const int y0 = mx(0, y - r), y1 = mn(H - 1, y + r);
            const int x0 = mx(0, x - r), x1 = mn(W - 1, x + r);
            for (int yy = y0; yy <= y1; ++yy) {
                for (int xx = x0; xx <= x1; ++xx) {
                    const float v = src[yy][xx];
                    const double d2 = double(xx - x) * (xx - x)
                                    + double(yy - y) * (yy - y);
                    const double dv = double(v) - double(c);
                    const double wgt = std::exp(-d2 * inv2s2 - dv * dv * inv2r2);
                    acc += wgt * v;
                    wsum += wgt;
                }
            }
            dst[y][x] = wsum > 0.0 ? float(acc / wsum) : c;
        }
    }
}

// procparams.h Threshold::multiply 的锐化档语义（is_double、init_eql=false）：
// x 低于 bottom 不锐化，bottom..top 线性爬升，top..topRight 满幅，
// topRight..bottomRight 线性回落到 0（超大差值视为噪声/剪裁不锐化）。
// 右栏只有一条滑杆给 bottom，top 按 ART 默认 20:80 的 1:4 推导，
// topRight/bottomRight 固定 1200/2000（ThresholdAdjuster ctor 默认）。
float threshold_multiply(float x, float y, float bottom, float top,
                         float top_right, float bottom_right)
{
    if (y == 0.f) {
        return 0.f;
    }
    x = mn(x, bottom_right);
    if (x <= bottom) {
        return 0.f;
    }
    if (x < top) {
        return y * (x - bottom) / (top - bottom);
    }
    if (x <= top_right) {
        return y;
    }
    if (x < bottom_right) {
        return y * (1.f - (x - top_right) / (bottom_right - top_right));
    }
    return 0.f;
}

// ipsharpen.cc:79-164 sharpenHaloCtrl（标量移植）：按邻域 3 帧滑窗 max/min
// 抑制光晕。luminance 是 gamma 后的 Y，base 是未锐化基准（edgesonly 时为
// 双边滤波图），blurmap 是 b2。
void sharpen_halo_ctrl(float **luminance, float **blurmap, float **base,
                       float **blend, int W, int H, float threshold,
                       float amount, float halocontrol_amount)
{
    const float scale = (100.f - halocontrol_amount) * 0.01f;
    const float sharpFac = amount * 0.01f;
    for (int i = 2; i < H - 2; i++) {
        float max1 = 0, max2 = 0, min1 = 0, min2 = 0;
        for (int j = 2; j < W - 2; j++) {
            // compute 3 iterations, only forward
            float np1 =
                2.f * (base[i - 2][j] + base[i - 2][j + 1] + base[i - 2][j + 2] +
                       base[i - 1][j] + base[i - 1][j + 1] + base[i - 1][j + 2] +
                       base[i][j] + base[i][j + 1] + base[i][j + 2]) / 27.f +
                base[i - 1][j + 1] / 3.f;
            float np2 =
                2.f * (base[i - 1][j] + base[i - 1][j + 1] + base[i - 1][j + 2] +
                       base[i][j] + base[i][j + 1] + base[i][j + 2] +
                       base[i + 1][j] + base[i + 1][j + 1] + base[i + 1][j + 2]) / 27.f +
                base[i][j + 1] / 3.f;
            float np3 =
                2.f * (base[i][j] + base[i][j + 1] + base[i][j + 2] +
                       base[i + 1][j] + base[i + 1][j + 1] + base[i + 1][j + 2] +
                       base[i + 2][j] + base[i + 2][j + 1] + base[i + 2][j + 2]) / 27.f +
                base[i + 1][j + 1] / 3.f;
            float maxn = mx(np1, np2, np3);
            float minn = mn(np1, np2, np3);
            float max_ = mx(max1, max2, maxn);
            float min_ = mn(min1, min2, minn);
            max1 = max2;
            max2 = maxn;
            min1 = min2;
            min2 = minn;
            float labL = luminance[i][j];
            if (max_ < labL) {
                max_ = labL;
            }
            if (min_ > labL) {
                min_ = labL;
            }
            float diff = base[i][j] - blurmap[i][j];
            constexpr float upperBound = 2000.f;
            float delta = threshold_multiply(
                mn(fabsf(diff), upperBound), sharpFac * diff,
                threshold, threshold * 4.f, 1200.f, 2000.f);
            float newL = labL + delta;
            // applying halo control
            if (newL > max_) {
                newL = max_ + (newL - max_) * scale;
            } else if (newL < min_) {
                newL = min_ - (min_ - newL) * scale;
            }
            luminance[i][j] = intp(blend[i][j], newL, luminance[i][j]);
        }
    }
}

// ---------------------------------------------------------------------------
// ipsharpen.cc:250-340 unsharp_mask —— USM 分支（gamma3 展开 → 滤波 →
// 阈值曲线 → gamma 压回；仅边缘用双边滤波掩膜、光晕控制走 sharpenHaloCtrl）。
// blend（对比度阈值掩膜）由 doSharpening 在 gamma 前的原始 L* 上构建。
// Y 平面量程 0..65535。
extern "C" void artalgo_usm(
    float *const *Y, int W, int H,
    float radius, float amount, float contrast, float threshold,
    float edges_radius, float edges_tolerance,
    int edgesonly, int halocontrol, float halocontrol_amount)
{
    if (W < 8 || H < 8 || radius <= 0.f || amount <= 0.f) {
        return;
    }
    // doSharpening：blend = buildBlendMask（原始 L* 上，未过 gamma）。
    const float s_scale = 1.f;
    float contrast_thr = pow_F(contrast / 100.f, 1.2f) * s_scale;
    Plane<float> blend(W, H);
    buildBlendMask(const_cast<float **>(Y), blend.row.data(), W, H,
                   contrast_thr, 1.f, false, 2.f / s_scale);

    constexpr float GAMMA = 3.f;
    // apply_gamma<false>：gamma = 1/3，lut[i] = pow(i/65535, 1/3) * 65535。
    for (int y = 0; y < H; ++y) {
        for (int x = 0; x < W; ++x) {
            float l = Y[y][x];
            if (l < 0.f) l = 0.f;
            Y[y][x] = powf(std::max(l / 65535.f, 1e-18f), 1.f / GAMMA) * 65535.f;
        }
    }

    Plane<float> b2(W, H);
    if (edgesonly) {
        // 仅边缘：双边滤波保边 → 再高斯 → diff 取自双边图。
        Plane<float> b3(W, H);
        Plane<float> src(W, H);
        for (int y = 0; y < H; ++y) {
            for (int x = 0; x < W; ++x) src[y][x] = Y[y][x];
        }
        bilateral_naive(src, b3, W, H, edges_radius, edges_tolerance);
        gaussianBlur(b3.row.data(), b2.row.data(), W, H, (double)radius);
        if (halocontrol) {
            sharpen_halo_ctrl(const_cast<float **>(Y), b2.row.data(), b3.row.data(),
                              blend.row.data(), W, H, threshold, amount,
                              halocontrol_amount);
        } else {
            for (int i = 0; i < H; i++) {
                for (int j = 0; j < W; j++) {
                    constexpr float upperBound = 2000.f;
                    float diff = b3[i][j] - b2[i][j];
                    float delta = threshold_multiply(
                        mn(fabsf(diff), upperBound), amount * diff * 0.01f,
                        threshold, threshold * 4.f, 1200.f, 2000.f);
                    Y[i][j] = intp(blend[i][j], Y[i][j] + delta, Y[i][j]);
                }
            }
        }
    } else {
        gaussianBlur(const_cast<float **>(Y), b2.row.data(), W, H, (double)radius);
        if (halocontrol) {
            // 非 edgesonly：base 是未锐化的 Y 拷贝（ipsharpen.cc:310-324 的 labCopy）。
            Plane<float> labCopy(W, H);
            for (int i = 0; i < H; i++) {
                for (int j = 0; j < W; j++) labCopy[i][j] = Y[i][j];
            }
            sharpen_halo_ctrl(const_cast<float **>(Y), b2.row.data(), labCopy.row.data(),
                              blend.row.data(), W, H, threshold, amount,
                              halocontrol_amount);
        } else {
            for (int i = 0; i < H; i++) {
                for (int j = 0; j < W; j++) {
                    constexpr float upperBound = 2000.f;
                    float diff = Y[i][j] - b2[i][j];
                    float delta = threshold_multiply(
                        mn(fabsf(diff), upperBound), amount * diff * 0.01f,
                        threshold, threshold * 4.f, 1200.f, 2000.f);
                    Y[i][j] = intp(blend[i][j], Y[i][j] + delta, Y[i][j]);
                }
            }
        }
    }

    // apply_gamma<true>：gamma = 3，lut[i] = pow(i/65535, 3) * 65535。
    for (int y = 0; y < H; ++y) {
        for (int x = 0; x < W; ++x) {
            float l = Y[y][x];
            Y[y][x] = powf(std::max(l / 65535.f, 0.f), GAMMA) * 65535.f;
        }
    }
}

} // namespace

// ===========================================================================
// C ABI 入口
// ===========================================================================

extern "C" float artalgo_deconv_auto_radius(
    const float *const *rawData, int W, int H,
    float upperLimit, unsigned filters)
{
    const unsigned int fc[2] = {FC(0, 0), FC(1, 0)};
    // lowerLimit = 1000.f 在 ART 中硬编码。
    return calcRadiusBayer(rawData, W, H, 1000.f, upperLimit, fc);
}

// ipsharpen.cc:342 CornerBoostMask —— 距图心越远（角落）权重越大，
// latitude 越大则"中心平坦区"越宽、才开始加权到角落。
namespace {
class CornerBoostMask {
public:
    CornerBoostMask(int ox, int oy, int width, int height, int latitude)
        : ox_(ox), oy_(oy), w2_(width / 2), h2_(height / 2)
    {
        float rad = (float)std::max(w2_, h2_);
        r2_ = (rad - rad * std::min(1.f, std::max(0.f, float(latitude) / 150.f))) / 2.f;
        sigma_ = 2.f * rad * rad * 0.09f; // 2*(rad*0.3)^2
    }
    float operator()(int x, int y) const
    {
        float xx = float(x + ox_ - w2_);
        float yy = float(y + oy_ - h2_);
        float dist = std::sqrt(xx * xx + yy * yy);
        float e = xexpf(-SQR(std::max(dist - r2_, 0.f)) / sigma_);
        return 1.f - std::min(1.f, std::max(0.f, e));
    }
private:
    int ox_, oy_, w2_, h2_;
    float r2_, sigma_;
};
} // namespace

extern "C" void artalgo_rld_sharpen(
    float *rgb, int W, int H,
    float radius, float amount, float contrast, float deconv_corner_boost,
    float deconv_corner_latitude, float offset_x, float offset_y,
    int full_width, int full_height)
{
    (void)offset_x;
    (void)offset_y;
    (void)full_width;
    (void)full_height;

    if (W < 8 || H < 8) {
        return;
    }

    // get_luminance: linRec2020 工作空间的 Y 行 (iccmatrices.h:109)。
    // 输入 rgb 为 0..65535 域的交错 RGB。
    static const float LUM[3] = {0.636958f, 0.144617f, 0.168881f};
    Plane<float> Y(W, H);
    Plane<float> orig(W, H);

    for (int y = 0; y < H; ++y) {
        for (int x = 0; x < W; ++x) {
            const size_t idx = ((size_t)y * (size_t)W + (size_t)x) * 3;
            const float r = rgb[idx];
            const float g = rgb[idx + 1];
            const float b = rgb[idx + 2];
            orig[y][x] = Y[y][x] = r * LUM[0] + g * LUM[1] + b * LUM[2];
        }
    }

    // doSharpening: scale = 1（全分辨率），s_scale = sqrt(scale) = 1。
    const float s_scale = 1.f;
    float contrast_thr = pow_F(contrast / 100.f, 1.2f) * s_scale;
    Plane<float> blend(W, H);
    buildBlendMask(Y, blend, W, H, contrast_thr, 1.f, false, 2.f / s_scale);

    // method == "rld"
    Plane<char> impulse(W, H);
    markImpulse(W, H, Y, impulse, 2.f);

    // ipsharpen.cc:783-808：corner boost = 再跑一次 sigma+delta 的 YY2，
    // 用 CornerBoostMask 按纬度权重把两张结果混合（中央用原 sigma，角落用大 sigma）。
    float amount_f = amount / 100.f;
    if (deconv_corner_boost > 0.01f) {
        Plane<float> YY2(W, H);
        for (int y = 0; y < H; ++y) {
            for (int x = 0; x < W; ++x) {
                YY2[y][x] = Y[y][x];
            }
        }
        deconvsharpening(Y, blend, impulse, W, H, radius, amount_f);
        deconvsharpening(YY2, blend, impulse, W, H, radius + deconv_corner_boost, amount_f);
        int fw = full_width > 0 ? full_width : W;
        int fh = full_height > 0 ? full_height : H;
        CornerBoostMask mask(offset_x, offset_y, fw, fh, (int)deconv_corner_latitude);
        for (int y = 0; y < H; ++y) {
            for (int x = 0; x < W; ++x) {
                float b = mask(x, y);
                Y[y][x] = intp(b, YY2[y][x], Y[y][x]);
            }
        }
    } else {
        deconvsharpening(Y, blend, impulse, W, H, radius, amount_f);
    }

    // multiply(rgb, YY, Y): 每通道乘以 YY / Y。
    for (int y = 0; y < H; ++y) {
        for (int x = 0; x < W; ++x) {
            const float denom = orig[y][x] > 0.f ? orig[y][x] : 1.f;
            const float factor = Y[y][x] / denom;
            const size_t idx = ((size_t)y * (size_t)W + (size_t)x) * 3;
            rgb[idx] *= factor;
            rgb[idx + 1] *= factor;
            rgb[idx + 2] *= factor;
        }
    }
}
