// ART 1.26.11 CA_correct_RT.cc —— 色差(Chromatic Aberration)校正算法逐行照搬（GPL-3.0+）。
// 来源：src/engine/CA_correct_RT.cc（原始 2109 行，含 fc / LinEqSolve / CA_correct_RT 主体）
// 辅助来源：
//   src/engine/gauss.cc     —— gaussianBlur（GAUSS_STANDARD 标量路径）
//   src/engine/median.h     —— median<std::array<float,9>>
//   src/engine/rt_math.h    —— SQR / LIM / intp
//
//  Copyright (c) 2008-2010 Emil Martinec <ejmartin@uchicago.edu>
//  Copyright (c) for improvements (speedups, iterated correction and avoid
//  colour shift) 2018 Ingo Weyrich <heckflore67@gmx.de>
//  Copyright (c) 2004-2010 Gabor Horvath <hgabor@rawtherapee.com> (gauss/median)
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
//   - 不定义 ART_SIMD / _OPENMP，只保留标量单线程路径（结果与 ART 标量路径一致）。
//   - 去掉 StopWatch/measure、plistener、settings->verbose、ART_PROFILE_SCOPE、
//     所有 iostream 诊断输出；算法计算步骤一行未删。
//   - array2D<float> 用本文件的 Plane<float> 代替；[y][x] 访问语义不变。
//   - keep_negatives_ 取 RawImageSource 默认值 false（lowest = 0.f）。
//   - 对外 C ABI：artalgo_ca_correct，raw_data 为 W*H 行主序 CFA（0..65535），
//     原地修改；out_fit_params 为 double[64]，可为 nullptr。

#include <algorithm>
#include <array>
#include <cmath>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <limits>
#include <utility>
#include <vector>

namespace {

// ---- rt_math.h / opthelper.h 对应的通用小工具 ----
#define SQR(x) ((x) * (x))
#define FC(row, col) (filters >> ((((row) << 1 & 14) + ((col) & 1)) << 1) & 3)

template <class T>
constexpr const T &LIM(const T &val, const T &low, const T &high)
{
    return std::max(low, std::min(val, high));
}

template <class T>
constexpr T intp(T a, T b, T c)
{
    // a * b + (1 - a) * c
    return a * b + (T(1) - a) * c;
}

template <class A, class B>
inline typename std::common_type<A, B>::type mx(A a, B b) { return a > b ? a : b; }
template <class T> inline T mx(T a, T b, T c) { return mx(mx(a, b), c); }
template <class T> inline T mx(T a, T b, T c, T d)
{
    return mx(mx(a, b, c), d);
}
template <class A, class B>
inline typename std::common_type<A, B>::type mn(A a, B b) { return a < b ? a : b; }

// 行连续的二维缓冲区，模拟 ART 的 array2D<float> 的 float** 访问方式。
// buf 为空时 row[i] 直接指向外部内存（C ABI 的 raw_data），修改可写回。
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
    void attach(T *data, int w, int h)
    {
        W = w;
        H = h;
        buf.clear();
        row.resize(h);
        for (int i = 0; i < h; ++i) {
            row[i] = data + (size_t)i * (size_t)w;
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
// gauss.cc —— gaussianBlur（GAUSS_STANDARD 标量路径，完整搬入）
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

    std::vector<double> temp2(W);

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

    static const int numcols = 8;
    Plane<double> temp2(numcols, H);
    double temp2Hm1[numcols], temp2H[numcols], temp2Hp1[numcols];

    for (unsigned int i = 0;
         i < static_cast<unsigned>(std::max(0, W - numcols + 1));
         i += numcols) {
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

    // process remaining columns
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

    static const int numcols = 8;
    Plane<double> temp2(numcols, H);
    double temp2Hm1[numcols], temp2H[numcols], temp2Hp1[numcols];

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

    // process remaining columns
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

    static const int numcols = 8;
    Plane<double> temp2(numcols, H);
    double temp2Hm1[numcols], temp2H[numcols], temp2Hp1[numcols];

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

    // process remaining columns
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
            // compute 3x3 kernel values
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
// median.h —— median(std::array<T, N>) / median(std::array<T, 9>)（标量）
// ===========================================================================

template <typename T, std::size_t N> inline T median(std::array<T, N> array)
{
    const typename std::array<T, N>::iterator middle = array.begin() + N / 2;
    std::nth_element(array.begin(), middle, array.end());

    return (N % 2) ? *middle
                   : ((*middle + *std::max_element(array.begin(), middle)) /
                      static_cast<T>(2));
}

template <typename T> inline T median(std::array<T, 9> array)
{
    T tmp = std::min(array[1], array[2]);
    array[2] = std::max(array[1], array[2]);
    array[1] = tmp;
    tmp = std::min(array[4], array[5]);
    array[5] = std::max(array[4], array[5]);
    array[4] = tmp;
    tmp = std::min(array[7], array[8]);
    array[8] = std::max(array[7], array[8]);
    array[7] = tmp;
    tmp = std::min(array[0], array[1]);
    array[1] = std::max(array[0], array[1]);
    array[0] = tmp;
    tmp = std::min(array[3], array[4]);
    array[4] = std::max(array[3], array[4]);
    array[3] = tmp;
    tmp = std::min(array[6], array[7]);
    array[7] = std::max(array[6], array[7]);
    array[6] = tmp;
    tmp = std::min(array[1], array[2]);
    array[2] = std::max(array[1], array[2]);
    array[1] = tmp;
    tmp = std::min(array[4], array[5]);
    array[5] = std::max(array[4], array[5]);
    array[4] = tmp;
    tmp = std::min(array[7], array[8]);
    array[8] = std::max(array[7], array[8]);
    array[3] = std::max(array[0], array[3]);
    array[5] = std::min(array[5], array[8]);
    array[7] = std::max(array[4], tmp);
    tmp = std::min(array[4], tmp);
    array[6] = std::max(array[3], array[6]);
    array[4] = std::max(array[1], tmp);
    array[2] = std::min(array[2], array[5]);
    array[4] = std::min(array[4], array[7]);
    tmp = std::min(array[4], array[2]);
    array[2] = std::max(array[4], array[2]);
    array[4] = std::max(array[6], tmp);
    return std::min(array[4], array[2]);
}

// ---- CA_correct_RT.cc:40-43 ----
unsigned fc(const unsigned int cfa[2][2], int r, int c)
{
    return cfa[r & 1][c & 1];
}

// ---- CA_correct_RT.cc:48-122 ----
bool LinEqSolve(int nDim, double *pfMatr, double *pfVect, double *pfSolution)
{
    //==============================================================================
    // return 1 if system not solving, 0 if system solved
    // nDim - system dimension
    // pfMatr - matrix with coefficients
    // pfVect - vector with free members
    // pfSolution - vector with system solution
    // pfMatr becomes triangular after function call
    // pfVect changes after function call
    //
    // Developer: Henry Guennadi Levkin
    //
    //==============================================================================

    double fAcc;

    int i, j, k;

    for (k = 0; k < (nDim - 1); k++) { // base row of matrix
        // search of line with max element
        double fMaxElem = fabs(pfMatr[k * nDim + k]);
        int m = k;

        for (i = k + 1; i < nDim; i++) {
            if (fMaxElem < fabs(pfMatr[i * nDim + k])) {
                fMaxElem = pfMatr[i * nDim + k];
                m = i;
            }
        }

        // permutation of base line (index k) and max element line(index m)
        if (m != k) {
            for (i = k; i < nDim; i++) {
                fAcc = pfMatr[k * nDim + i];
                pfMatr[k * nDim + i] = pfMatr[m * nDim + i];
                pfMatr[m * nDim + i] = fAcc;
            }

            fAcc = pfVect[k];
            pfVect[k] = pfVect[m];
            pfVect[m] = fAcc;
        }

        if (pfMatr[k * nDim + k] == 0.) {
            // linear system has no solution
            return false; // needs improvement !!!
        }

        // triangulation of matrix with coefficients
        for (j = (k + 1); j < nDim; j++) { // current row of matrix
            fAcc = -pfMatr[j * nDim + k] / pfMatr[k * nDim + k];

            for (i = k; i < nDim; i++) {
                pfMatr[j * nDim + i] =
                    pfMatr[j * nDim + i] + fAcc * pfMatr[k * nDim + i];
            }

            pfVect[j] =
                pfVect[j] + fAcc * pfVect[k]; // free member recalculation
        }
    }

    for (k = (nDim - 1); k >= 0; k--) {
        pfSolution[k] = pfVect[k];

        for (i = (k + 1); i < nDim; i++) {
            pfSolution[k] -= (pfMatr[k * nDim + i] * pfSolution[i]);
        }

        pfSolution[k] = pfSolution[k] / pfMatr[k * nDim + k];
    }

    return true;
}
// end of linear equation solver

// ===========================================================================
// CA_correct_RT.cc:132-2106 —— CA_correct_RT 主体（改为自由函数）
// W / H / filters 由参数传入；keep_negatives_ 取默认值 false。
// ===========================================================================
float *ca_correct_rt(bool autoCA, size_t autoIterations,
                     double cared, double cablue,
                     bool avoidColourshift,
                     Plane<float> &rawData,
                     int W, int H, unsigned filters,
                     double *fitParamsTransfer,
                     bool fitParamsIn, bool fitParamsOut,
                     float *buffer, bool freeBuffer)
{
    constexpr size_t chunkSize = 2;
    constexpr bool measure = false; // StopWatch / measure 段整体去掉

    // multithreaded and vectorized by Ingo Weyrich
    const unsigned int cfa[2][2] = {{FC(0, 0), FC(0, 1)}, {FC(1, 0), FC(1, 1)}};
    constexpr int ts = 128;
    constexpr int tsh = ts / 2;
    constexpr int cb = 2; // 2 pixels border will be excluded from correction

    // shifts to location of vertical and diagonal neighbours
    constexpr int v1 = ts, v2 = 2 * ts, v3 = 3 * ts,
                  v4 = 4 * ts; //, p1=-ts+1, p2=-2*ts+2, p3=-3*ts+3, m1=ts+1,
                               //m2=2*ts+2, m3=3*ts+3;

    // Test for RGB cfa
    for (int i = 0; i < 2; i++) {
        for (int j = 0; j < 2; j++) {
            if (fc(cfa, i, j) == 3) {
                // std::cout 诊断输出去掉
                return buffer;
            }
        }
    }

    Plane<float> *redFactor = nullptr;
    Plane<float> *blueFactor = nullptr;
    Plane<float> *oldraw = nullptr;
    if (avoidColourshift) {
        redFactor =
            new Plane<float>((W + 1 - 2 * cb) / 2, (H + 1 - 2 * cb) / 2);
        blueFactor =
            new Plane<float>((W + 1 - 2 * cb) / 2, (H + 1 - 2 * cb) / 2);
        oldraw = new Plane<float>((W + 1 - 2 * cb) / 2, H - 2 * cb);
        // copy raw values before ca correction
        for (int i = cb; i < H - cb; ++i) {
            for (int j = cb + (fc(cfa, i, 0) & 1); j < W - cb; j += 2) {
                (*oldraw)[i - cb][(j - cb) / 2] = rawData[i][j];
            }
        }
    }

    // local variables
    const int width = W + (W & 1), height = H;
    constexpr int border = 8;
    constexpr int border2 = 16;

    const int vz1 = (height + border2) % (ts - border2) == 0 ? 1 : 0;
    const int hz1 = (width + border2) % (ts - border2) == 0 ? 1 : 0;
    const int vblsz =
        std::ceil((float)(height + border2) / (ts - border2) + 2 + vz1);
    const int hblsz = std::ceil((float)(width + border2) / (ts - border2) + 2 + hz1);

    // temporary array to store simple interpolation of G
    if (!buffer) {
        buffer = static_cast<float *>(malloc(
            (height * width + vblsz * hblsz * (2 * 2 + 1)) * sizeof(float)));
    }
    float *Gtmp = buffer;
    float *RawDataTmp = buffer + (height * width) / 2;

    // block CA shift values and weight assigned to block
    float *const blockwt = buffer + (height * width);
    memset(blockwt, 0,
           static_cast<unsigned long>(vblsz) * hblsz * (2 * 2 + 1) *
               sizeof(float));
    float(*blockshifts)[2][2] = (float(*)[2][2])(blockwt + vblsz * hblsz);

    // Because we can't break parallel processing, we need a switch do handle
    // the errors
    bool processpasstwo = true;
    double fitparams[2][2][16];

    const size_t iterations = autoCA ? std::max<size_t>(autoIterations, 1) : 1;

    const bool fitParamsSet =
        fitParamsTransfer && fitParamsIn && iterations < 2;
    if (autoCA && fitParamsSet) {
        // use stored parameters
        int index = 0;
        for (int c = 0; c < 2; ++c) {
            for (int d = 0; d < 2; ++d) {
                for (int e = 0; e < 16; ++e) {
                    fitparams[c][d][e] = fitParamsTransfer[index++];
                }
            }
        }
    }

    for (size_t it = 0; it < iterations && processpasstwo; ++it) {
        float blockave[2][2] = {};
        float blocksqave[2][2] = {};
        float blockdenom[2][2] = {};
        float blockvar[2][2];

        // order of 2d polynomial fit (polyord), and numpar=polyord^2
        int polyord = 4, numpar = 16;

        constexpr float eps = 1e-5f,
                        eps2 = 1e-10f; // tolerance to avoid dividing by zero

        {
            // direction of the CA shift in a tile
            int GRBdir[2][3];

            int shifthfloor[3], shiftvfloor[3], shifthceil[3], shiftvceil[3];

            // polynomial fit coefficients
            // residual CA shift amount within a plaquette
            float shifthfrac[3], shiftvfrac[3];

            // assign working space
            constexpr int buffersize = sizeof(float) * ts * ts +
                                       8 * sizeof(float) * ts * tsh + 8 * 64 +
                                       63;
            constexpr int buffersizePassTwo = sizeof(float) * ts * ts +
                                              4 * sizeof(float) * ts * tsh +
                                              4 * 64 + 63;
            char *const bufferThr = (char *)malloc(
                (autoCA && !fitParamsSet) ? buffersize : buffersizePassTwo);

            char *const data =
                (char *)((uintptr_t(bufferThr) + uintptr_t(63)) / 64 * 64);

            // shift the beginning of all arrays but the first by 64 bytes to
            // avoid cache miss conflicts on CPUs which have <= 4-way
            // associative L1-Cache

            // rgb data in a tile
            float *rgb[3];
            rgb[0] = (float *)data;
            rgb[1] = (float *)(data + sizeof(float) * ts * tsh + 1 * 64);
            rgb[2] =
                (float *)(data + sizeof(float) * (ts * ts + ts * tsh) + 2 * 64);

            if (autoCA && !fitParamsSet) {
                constexpr float caAutostrength = 8.f;
                // high pass filter for R/B in vertical direction
                float *rbhpfh =
                    (float *)(data + 2 * sizeof(float) * ts * ts + 3 * 64);
                // high pass filter for R/B in horizontal direction
                float *rbhpfv = (float *)(data + 2 * sizeof(float) * ts * ts +
                                          sizeof(float) * ts * tsh + 4 * 64);
                // low pass filter for R/B in horizontal direction
                float *rblpfh =
                    (float *)(data + 3 * sizeof(float) * ts * ts + 5 * 64);
                // low pass filter for R/B in vertical direction
                float *rblpfv = (float *)(data + 3 * sizeof(float) * ts * ts +
                                          sizeof(float) * ts * tsh + 6 * 64);
                // low pass filter for colour differences in horizontal
                // direction
                float *grblpfh =
                    (float *)(data + 4 * sizeof(float) * ts * ts + 7 * 64);
                // low pass filter for colour differences in vertical direction
                float *grblpfv = (float *)(data + 4 * sizeof(float) * ts * ts +
                                           sizeof(float) * ts * tsh + 8 * 64);
                // Main algorithm: Tile loop calculating correction parameters
                // per tile

                // local quadratic fit to shift data within a tile
                float coeff[2][3][2];
                // measured CA shift parameters for a tile
                float CAshift[2][2];

                // per thread data for evaluation of block CA shift variance
                float blockavethr[2][2] = {};
                float blocksqavethr[2][2] = {};
                float blockdenomthr[2][2] = {};

                for (int top = -border; top < height; top += ts - border2) {
                    for (int left = -border; left < width - (W & 1);
                         left += ts - border2) {
                        memset(bufferThr, 0, buffersize);
                        const int vblock = (top + border) / (ts - border2) + 1;
                        const int hblock = (left + border) / (ts - border2) + 1;
                        const int bottom = std::min(top + ts, height + border);
                        const int right =
                            std::min(left + ts, width - (W & 1) + border);
                        const int rr1 = bottom - top;
                        const int cc1 = right - left;
                        const int rrmin = top < 0 ? border : 0;
                        const int rrmax = bottom > height ? height - top : rr1;
                        const int ccmin = left < 0 ? border : 0;
                        const int ccmax = (right > width - (W & 1))
                                              ? width - (W & 1) - left
                                              : cc1;

                        // rgb from input CFA data
                        for (int rr = rrmin; rr < rrmax; rr++) {
                            int row = rr + top;
                            int cc = ccmin;
                            int col = cc + left;
                            for (; cc < ccmax; cc++, col++) {
                                int c = fc(cfa, rr, cc);
                                int indx1 = rr * ts + cc;
                                rgb[c][indx1 >> ((c & 1) ^ 1)] =
                                    rawData[row][col] / 65535.f;
                            }
                        }

                        // fill borders
                        if (rrmin > 0) {
                            for (int rr = 0; rr < border; rr++) {
                                for (int cc = ccmin; cc < ccmax; cc++) {
                                    int c = fc(cfa, rr, cc);
                                    rgb[c][(rr * ts + cc) >> ((c & 1) ^ 1)] =
                                        rgb[c][((border2 - rr) * ts + cc) >>
                                               ((c & 1) ^ 1)];
                                }
                            }
                        }

                        if (rrmax < rr1) {
                            for (int rr = 0; rr < border; rr++) {
                                for (int cc = ccmin; cc < ccmax; cc++) {
                                    int c = fc(cfa, rr, cc);
                                    rgb[c][((rrmax + rr) * ts + cc) >>
                                           ((c & 1) ^ 1)] =
                                        rawData[(height - rr - 2)][left + cc] /
                                        65535.f;
                                }
                            }
                        }

                        if (ccmin > 0) {
                            for (int rr = rrmin; rr < rrmax; rr++) {
                                for (int cc = 0; cc < border; cc++) {
                                    int c = fc(cfa, rr, cc);
                                    rgb[c][(rr * ts + cc) >> ((c & 1) ^ 1)] =
                                        rgb[c][(rr * ts + border2 - cc) >>
                                               ((c & 1) ^ 1)];
                                }
                            }
                        }

                        if (ccmax < cc1) {
                            for (int rr = rrmin; rr < rrmax; rr++) {
                                for (int cc = 0; cc < border; cc++) {
                                    int c = fc(cfa, rr, cc);
                                    rgb[c][(rr * ts + ccmax + cc) >>
                                           ((c & 1) ^ 1)] =
                                        rawData[(top + rr)][(width - cc - 2)] /
                                        65535.f;
                                }
                            }
                        }

                        // also, fill the image corners
                        if (rrmin > 0 && ccmin > 0) {
                            for (int rr = 0; rr < border; rr++) {
                                for (int cc = 0; cc < border; cc++) {
                                    int c = fc(cfa, rr, cc);
                                    rgb[c][(rr * ts + cc) >> ((c & 1) ^ 1)] =
                                        rawData[border2 - rr][border2 - cc] /
                                        65535.f;
                                }
                            }
                        }

                        if (rrmax < rr1 && ccmax < cc1) {
                            for (int rr = 0; rr < border; rr++) {
                                for (int cc = 0; cc < border; cc++) {
                                    int c = fc(cfa, rr, cc);
                                    rgb[c][((rrmax + rr) * ts + ccmax + cc) >>
                                           ((c & 1) ^ 1)] =
                                        rawData[(height - rr - 2)]
                                               [(width - cc - 2)] /
                                        65535.f;
                                }
                            }
                        }

                        if (rrmin > 0 && ccmax < cc1) {
                            for (int rr = 0; rr < border; rr++) {
                                for (int cc = 0; cc < border; cc++) {
                                    int c = fc(cfa, rr, cc);
                                    rgb[c][(rr * ts + ccmax + cc) >>
                                           ((c & 1) ^ 1)] =
                                        rawData[(border2 - rr)]
                                               [(width - cc - 2)] /
                                        65535.f;
                                }
                            }
                        }

                        if (rrmax < rr1 && ccmin > 0) {
                            for (int rr = 0; rr < border; rr++) {
                                for (int cc = 0; cc < border; cc++) {
                                    int c = fc(cfa, rr, cc);
                                    rgb[c][((rrmax + rr) * ts + cc) >>
                                           ((c & 1) ^ 1)] =
                                        rawData[(height - rr - 2)]
                                               [(border2 - cc)] /
                                        65535.f;
                                }
                            }
                        }

                        // end of border fill
                        // end of initialization

                        for (int rr = 3; rr < rr1 - 3; rr++) {
                            int row = rr + top;
                            int cc = 3 + (fc(cfa, rr, 3) & 1);
                            int indx = rr * ts + cc;
                            int c = fc(cfa, rr, cc);
                            for (; cc < cc1 - 3; cc += 2, indx += 2) {
                                // compute directional weights using image
                                // gradients
                                float wtu =
                                    1.f / SQR(eps +
                                              std::fabs(rgb[1][indx + v1] -
                                                        rgb[1][indx - v1]) +
                                              std::fabs(rgb[c][indx >> 1] -
                                                        rgb[c][(indx - v2) >> 1]) +
                                              std::fabs(rgb[1][indx - v1] -
                                                        rgb[1][indx - v3]));
                                float wtd =
                                    1.f / SQR(eps +
                                              std::fabs(rgb[1][indx - v1] -
                                                        rgb[1][indx + v1]) +
                                              std::fabs(rgb[c][indx >> 1] -
                                                        rgb[c][(indx + v2) >> 1]) +
                                              std::fabs(rgb[1][indx + v1] -
                                                        rgb[1][indx + v3]));
                                float wtl =
                                    1.f / SQR(eps +
                                              std::fabs(rgb[1][indx + 1] -
                                                        rgb[1][indx - 1]) +
                                              std::fabs(rgb[c][indx >> 1] -
                                                        rgb[c][(indx - 2) >> 1]) +
                                              std::fabs(rgb[1][indx - 1] -
                                                        rgb[1][indx - 3]));
                                float wtr =
                                    1.f / SQR(eps +
                                              std::fabs(rgb[1][indx - 1] -
                                                        rgb[1][indx + 1]) +
                                              std::fabs(rgb[c][indx >> 1] -
                                                        rgb[c][(indx + 2) >> 1]) +
                                              std::fabs(rgb[1][indx + 1] -
                                                        rgb[1][indx + 3]));

                                // store in rgb array the interpolated G value
                                // at R/B grid points using directional weighted
                                // average
                                rgb[1][indx] = (wtu * rgb[1][indx - v1] +
                                                wtd * rgb[1][indx + v1] +
                                                wtl * rgb[1][indx - 1] +
                                                wtr * rgb[1][indx + 1]) /
                                               (wtu + wtd + wtl + wtr);
                            }

                            if (row > -1 && row < height) {
                                int offset =
                                    (fc(cfa, row, std::max(left + 3, 0)) & 1);
                                int col = std::max(left + 3, 0) + offset;
                                int indx = rr * ts + 3 -
                                           (left < 0 ? (left + 3) : 0) + offset;
                                for (; col < std::min(cc1 + left - 3, width);
                                     col += 2, indx += 2) {
                                    Gtmp[(row * width + col) >> 1] =
                                        rgb[1][indx];
                                }
                            }
                        }

                        for (int rr = 4; rr < rr1 - 4; rr++) {
                            int cc = 4 + (fc(cfa, rr, 2) & 1);
                            int indx = rr * ts + cc;
                            int c = fc(cfa, rr, cc);
                            for (; cc < cc1 - 4; cc += 2, indx += 2) {
                                rbhpfv[indx >> 1] = std::fabs(
                                    std::fabs((rgb[1][indx] - rgb[c][indx >> 1]) -
                                              (rgb[1][indx + v4] -
                                               rgb[c][(indx + v4) >> 1])) +
                                    std::fabs((rgb[1][indx - v4] -
                                               rgb[c][(indx - v4) >> 1]) -
                                              (rgb[1][indx] - rgb[c][indx >> 1])) -
                                    std::fabs((rgb[1][indx - v4] -
                                               rgb[c][(indx - v4) >> 1]) -
                                              (rgb[1][indx + v4] -
                                               rgb[c][(indx + v4) >> 1])));
                                rbhpfh[indx >> 1] = std::fabs(
                                    std::fabs((rgb[1][indx] - rgb[c][indx >> 1]) -
                                              (rgb[1][indx + 4] -
                                               rgb[c][(indx + 4) >> 1])) +
                                    std::fabs((rgb[1][indx - 4] -
                                               rgb[c][(indx - 4) >> 1]) -
                                              (rgb[1][indx] - rgb[c][indx >> 1])) -
                                    std::fabs((rgb[1][indx - 4] -
                                               rgb[c][(indx - 4) >> 1]) -
                                              (rgb[1][indx + 4] -
                                               rgb[c][(indx + 4) >> 1])));

                                // low and high pass 1D filters of G in
                                // vertical/horizontal directions
                                float glpfv =
                                    (2.f * rgb[1][indx] + rgb[1][indx + v2] +
                                     rgb[1][indx - v2]);
                                float glpfh =
                                    (2.f * rgb[1][indx] + rgb[1][indx + 2] +
                                     rgb[1][indx - 2]);
                                rblpfv[indx >> 1] =
                                    0.25f *
                                    std::fabs(glpfv - (2.f * rgb[c][indx >> 1] +
                                                       rgb[c][(indx + v2) >> 1] +
                                                       rgb[c][(indx - v2) >> 1]));
                                rblpfh[indx >> 1] =
                                    0.25f *
                                    std::fabs(glpfh - (2.f * rgb[c][indx >> 1] +
                                                       rgb[c][(indx + 2) >> 1] +
                                                       rgb[c][(indx - 2) >> 1]));
                                grblpfv[indx >> 1] =
                                    0.25f *
                                    (glpfv + (2.f * rgb[c][indx >> 1] +
                                              rgb[c][(indx + v2) >> 1] +
                                              rgb[c][(indx - v2) >> 1]));
                                grblpfh[indx >> 1] =
                                    0.25f * (glpfh + (2.f * rgb[c][indx >> 1] +
                                                      rgb[c][(indx + 2) >> 1] +
                                                      rgb[c][(indx - 2) >> 1]));
                            }
                        }

                        for (int dir = 0; dir < 2; dir++) {
                            for (int k = 0; k < 3; k++) {
                                for (int c = 0; c < 2; c++) {
                                    coeff[dir][k][c] = 0;
                                }
                            }
                        }

                        // along line segments, find the point along each
                        // segment that minimizes the colour variance averaged
                        // over the tile; evaluate for up/down and left/right
                        // away from R/B grid point
                        for (int rr = 8; rr < rr1 - 8; rr++) {
                            int cc = 8 + (fc(cfa, rr, 2) & 1);
                            int indx = rr * ts + cc;
                            int c = fc(cfa, rr, cc);
                            for (; cc < cc1 - 8; cc += 2, indx += 2) {
                                // in linear interpolation, colour differences
                                // are a quadratic function of interpolation
                                // position; solve for the interpolation
                                // position that minimizes colour difference
                                // variance over the tile

                                // vertical
                                float gdiff =
                                    (rgb[1][indx + ts] - rgb[1][indx - ts]) +
                                    0.3f * (rgb[1][indx + ts + 1] -
                                            rgb[1][indx - ts + 1] +
                                            rgb[1][indx + ts - 1] -
                                            rgb[1][indx - ts - 1]);
                                float deltgrb =
                                    (rgb[c][indx >> 1] - rgb[1][indx]);

                                float gradwt =
                                    (rbhpfv[indx >> 1] +
                                     0.5f * (rbhpfv[(indx >> 1) + 1] +
                                             rbhpfv[(indx >> 1) - 1])) *
                                    (grblpfv[(indx >> 1) - v1] +
                                     grblpfv[(indx >> 1) + v1]) /
                                    (eps +
                                     0.1f * (grblpfv[(indx >> 1) - v1] +
                                             grblpfv[(indx >> 1) + v1]) +
                                     rblpfv[(indx >> 1) - v1] +
                                     rblpfv[(indx >> 1) + v1]);

                                coeff[0][0][c >> 1] +=
                                    gradwt * deltgrb * deltgrb;
                                coeff[0][1][c >> 1] += gradwt * gdiff * deltgrb;
                                coeff[0][2][c >> 1] += gradwt * gdiff * gdiff;

                                // horizontal
                                gdiff = (rgb[1][indx + 1] - rgb[1][indx - 1]) +
                                        0.3f * (rgb[1][indx + 1 + ts] -
                                                rgb[1][indx - 1 + ts] +
                                                rgb[1][indx + 1 - ts] -
                                                rgb[1][indx - 1 - ts]);

                                gradwt = (rbhpfh[indx >> 1] +
                                          0.5f * (rbhpfh[(indx >> 1) + v1] +
                                                  rbhpfh[(indx >> 1) - v1])) *
                                         (grblpfh[(indx >> 1) - 1] +
                                          grblpfh[(indx >> 1) + 1]) /
                                         (eps +
                                          0.1f * (grblpfh[(indx >> 1) - 1] +
                                                  grblpfh[(indx >> 1) + 1]) +
                                          rblpfh[(indx >> 1) - 1] +
                                          rblpfh[(indx >> 1) + 1]);

                                coeff[1][0][c >> 1] +=
                                    gradwt * deltgrb * deltgrb;
                                coeff[1][1][c >> 1] += gradwt * gdiff * deltgrb;
                                coeff[1][2][c >> 1] += gradwt * gdiff * gdiff;

                                //  In Mathematica,
                                //  f[x_]=Expand[Total[Flatten[
                                //  ((1-x) RotateLeft[Gint,shift1]+x
                                //  RotateLeft[Gint,shift2]-cfapad)^2[[dv;;-1;;2,dh;;-1;;2]]]]];
                                //  extremum =
                                //  -.5Coefficient[f[x],x]/Coefficient[f[x],x^2]
                            }
                        }

                        for (int dir = 0; dir < 2; dir++) {
                            for (int k = 0; k < 3; k++) {
                                for (int c = 0; c < 2; c++) {
                                    coeff[dir][k][c] *= 0.25f;
                                    if (k == 1) {
                                        coeff[dir][k][c] *= 0.3125f;
                                    } else if (k == 2) {
                                        coeff[dir][k][c] *= SQR(0.3125f);
                                    }
                                }
                            }
                        }

                        for (int c = 0; c < 2; c++) {
                            for (int dir = 0; dir < 2; dir++) { // vert/hor

                                // CAshift[dir][c] are the locations
                                // that minimize colour difference variances;
                                // This is the approximate _optical_ location of
                                // the R/B pixels
                                if (coeff[dir][2][c] > eps2) {
                                    CAshift[dir][c] =
                                        coeff[dir][1][c] / coeff[dir][2][c];
                                    blockwt[vblock * hblsz + hblock] =
                                        coeff[dir][2][c] /
                                        (eps + coeff[dir][0][c]);
                                } else {
                                    CAshift[dir][c] = 17.0;
                                    blockwt[vblock * hblsz + hblock] = 0;
                                }

                                // data structure = CAshift[vert/hor][colour]
                                // dir : 0=vert, 1=hor

                                // offset gives NW corner of square containing
                                // the min; dir : 0=vert, 1=hor
                                if (std::fabs(CAshift[dir][c]) < 2.0f) {
                                    blockavethr[dir][c] += CAshift[dir][c];
                                    blocksqavethr[dir][c] +=
                                        SQR(CAshift[dir][c]);
                                    blockdenomthr[dir][c] += 1;
                                }
                                // evaluate the shifts to the location that
                                // minimizes CA within the tile
                                blockshifts[vblock * hblsz + hblock][c][dir] =
                                    CAshift[dir]
                                           [c]; // vert/hor CA shift for R/B
                            } // vert/hor
                        } // colour
                    }
                }
                // end of diagnostic pass
                {
                    for (int dir = 0; dir < 2; dir++) {
                        for (int c = 0; c < 2; c++) {
                            blockdenom[dir][c] += blockdenomthr[dir][c];
                            blocksqave[dir][c] += blocksqavethr[dir][c];
                            blockave[dir][c] += blockavethr[dir][c];
                        }
                    }
                }

                {
                    for (int dir = 0; dir < 2; dir++)
                        for (int c = 0; c < 2; c++) {
                            if (blockdenom[dir][c]) {
                                blockvar[dir][c] =
                                    blocksqave[dir][c] / blockdenom[dir][c] -
                                    SQR(blockave[dir][c] / blockdenom[dir][c]);
                            } else {
                                processpasstwo = false;
                                // settings->verbose 诊断输出去掉
                                break;
                            }
                        }

                    // now prepare for CA correction pass
                    // first, fill border blocks of blockshift array
                    if (processpasstwo) {
                        for (int vblock = 1; vblock < vblsz - 1;
                             vblock++) { // left and right sides
                            for (int c = 0; c < 2; c++) {
                                for (int i = 0; i < 2; i++) {
                                    blockshifts[vblock * hblsz][c][i] =
                                        blockshifts[(vblock)*hblsz + 2][c][i];
                                    blockshifts[vblock * hblsz + hblsz -
                                                1][c][i] =
                                        blockshifts[(vblock)*hblsz + hblsz - 3]
                                                   [c][i];
                                }
                            }
                        }

                        for (int hblock = 0; hblock < hblsz;
                             hblock++) { // top and bottom sides
                            for (int c = 0; c < 2; c++) {
                                for (int i = 0; i < 2; i++) {
                                    blockshifts[hblock][c][i] =
                                        blockshifts[2 * hblsz + hblock][c][i];
                                    blockshifts[(vblsz - 1) * hblsz +
                                                hblock][c][i] =
                                        blockshifts[(vblsz - 3) * hblsz +
                                                    hblock][c][i];
                                }
                            }
                        }

                        // end of filling border pixels of blockshift array

                        // initialize fit arrays
                        double polymat[2][2][256], shiftmat[2][2][16];

                        for (int i = 0; i < 256; i++) {
                            polymat[0][0][i] = polymat[0][1][i] =
                                polymat[1][0][i] = polymat[1][1][i] = 0;
                        }

                        for (int i = 0; i < 16; i++) {
                            shiftmat[0][0][i] = shiftmat[0][1][i] =
                                shiftmat[1][0][i] = shiftmat[1][1][i] = 0;
                        }

                        int numblox[2] = {0, 0};

                        for (int vblock = 1; vblock < vblsz - 1; vblock++) {
                            for (int hblock = 1; hblock < hblsz - 1; hblock++) {
                                // block 3x3 median of blockshifts for
                                // robustness
                                for (int c = 0; c < 2; c++) {
                                    float bstemp[2];
                                    for (int dir = 0; dir < 2; dir++) {
                                        // temporary storage for median filter
                                        const std::array<float, 9> p = {
                                            blockshifts[(vblock - 1) * hblsz +
                                                        hblock - 1][c][dir],
                                            blockshifts[(vblock - 1) * hblsz +
                                                        hblock][c][dir],
                                            blockshifts[(vblock - 1) * hblsz +
                                                        hblock + 1][c][dir],
                                            blockshifts[(vblock)*hblsz +
                                                        hblock - 1][c][dir],
                                            blockshifts[(vblock)*hblsz + hblock]
                                                       [c][dir],
                                            blockshifts[(vblock)*hblsz +
                                                        hblock + 1][c][dir],
                                            blockshifts[(vblock + 1) * hblsz +
                                                        hblock - 1][c][dir],
                                            blockshifts[(vblock + 1) * hblsz +
                                                        hblock][c][dir],
                                            blockshifts[(vblock + 1) * hblsz +
                                                        hblock + 1][c][dir]};
                                        bstemp[dir] = median(p);
                                    }

                                    // now prepare coefficient matrix; use only
                                    // data points within caAutostrength/2 std
                                    // devs of zero
                                    if (SQR(bstemp[0]) >
                                            caAutostrength * blockvar[0][c] ||
                                        SQR(bstemp[1]) >
                                            caAutostrength * blockvar[1][c]) {
                                        continue;
                                    }

                                    numblox[c]++;

                                    for (int dir = 0; dir < 2; dir++) {
                                        double powVblockInit = 1.0;
                                        for (int i = 0; i < polyord; i++) {
                                            double powHblockInit = 1.0;
                                            for (int j = 0; j < polyord; j++) {
                                                double powVblock =
                                                    powVblockInit;
                                                for (int m = 0; m < polyord;
                                                     m++) {
                                                    double powHblock =
                                                        powHblockInit;
                                                    for (int n = 0; n < polyord;
                                                         n++) {
                                                        polymat[c][dir]
                                                               [numpar *
                                                                    (polyord *
                                                                         i +
                                                                     j) +
                                                                (polyord * m +
                                                                 n)] +=
                                                            powVblock *
                                                            powHblock *
                                                            blockwt[vblock *
                                                                        hblsz +
                                                                    hblock];
                                                        powHblock *= hblock;
                                                    }
                                                    powVblock *= vblock;
                                                }
                                                shiftmat[c][dir]
                                                        [(polyord * i + j)] +=
                                                    powVblockInit *
                                                    powHblockInit *
                                                    bstemp[dir] *
                                                    blockwt[vblock * hblsz +
                                                            hblock];
                                                powHblockInit *= hblock;
                                            }
                                            powVblockInit *= vblock;
                                        } // monomials
                                    } // dir
                                } // c
                            } // blocks
                        }
                        numblox[1] = std::min(numblox[0], numblox[1]);

                        // if too few data points, restrict the order of the fit
                        // to linear
                        if (numblox[1] < 32) {
                            polyord = 2;
                            numpar = 4;

                            if (numblox[1] < 10) {
                                // settings->verbose 诊断输出去掉
                                processpasstwo = false;
                            }
                        }

                        if (processpasstwo) {
                            // fit parameters to blockshifts
                            for (int c = 0; c < 2; c++) {
                                for (int dir = 0; dir < 2; dir++) {
                                    if (!LinEqSolve(numpar, polymat[c][dir],
                                                    shiftmat[c][dir],
                                                    fitparams[c][dir])) {
                                        // std::cout 诊断输出去掉
                                        processpasstwo = false;
                                    }
                                }
                            }
                        }
                    }
                    // fitparams[polyord*i+j] gives the coefficients of
                    // (vblock^i hblock^j) in a polynomial fit for i,j<=4
                }
                // end of initialization for CA correction pass
                // only executed if autoCA is true
            }

            // Main algorithm: Tile loop
            if (processpasstwo) {
                float *grbdiff = (float(*))(
                    data + 2 * sizeof(float) * ts * ts +
                    3 * 64); // there is no overlap in buffer usage => share
                // green interpolated to optical sample points for R/B
                float *gshift = (float(*))(
                    data + 2 * sizeof(float) * ts * ts +
                    sizeof(float) * ts * tsh +
                    4 * 64); // there is no overlap in buffer usage => share
                for (int top = -border; top < height; top += ts - border2) {
                    for (int left = -border; left < width - (W & 1);
                         left += ts - border2) {
                        memset(bufferThr, 0, buffersizePassTwo);
                        float lblockshifts[2][2];
                        const int vblock =
                            ((top + border) / (ts - border2)) + 1;
                        const int hblock =
                            ((left + border) / (ts - border2)) + 1;
                        const int bottom = std::min(top + ts, height + border);
                        const int right =
                            std::min(left + ts, width - (W & 1) + border);
                        const int rr1 = bottom - top;
                        const int cc1 = right - left;

                        const int rrmin = top < 0 ? border : 0;
                        const int rrmax = bottom > height ? height - top : rr1;
                        const int ccmin = left < 0 ? border : 0;
                        const int ccmax = (right > width - (W & 1))
                                              ? width - (W & 1) - left
                                              : cc1;

                        // rgb from input CFA data
                        for (int rr = rrmin; rr < rrmax; rr++) {
                            int row = rr + top;
                            int cc = ccmin;
                            int col = cc + left;
                            int indx = row * width + col;
                            int indx1 = rr * ts + cc;
                            for (; cc < ccmax; cc++, col++, indx++, indx1++) {
                                int c = fc(cfa, rr, cc);
                                rgb[c][indx1 >> ((c & 1) ^ 1)] =
                                    rawData[row][col] / 65535.f;

                                if ((c & 1) == 0) {
                                    rgb[1][indx1] = Gtmp[indx >> 1];
                                }
                            }
                        }

                        // fill borders
                        if (rrmin > 0) {
                            for (int rr = 0; rr < border; rr++) {
                                for (int cc = ccmin; cc < ccmax; cc++) {
                                    int c = fc(cfa, rr, cc);
                                    rgb[c][(rr * ts + cc) >> ((c & 1) ^ 1)] =
                                        rgb[c][((border2 - rr) * ts + cc) >>
                                               ((c & 1) ^ 1)];
                                    rgb[1][rr * ts + cc] =
                                        rgb[1][(border2 - rr) * ts + cc];
                                }
                            }
                        }

                        if (rrmax < rr1) {
                            for (int rr = 0; rr < std::min(border, rr1 - rrmax);
                                 rr++) {
                                for (int cc = ccmin; cc < ccmax; cc++) {
                                    int c = fc(cfa, rr, cc);
                                    rgb[c][((rrmax + rr) * ts + cc) >>
                                           ((c & 1) ^ 1)] =
                                        (rawData[(height - rr - 2)]
                                                [left + cc]) /
                                        65535.f;
                                    if ((c & 1) == 0) {
                                        rgb[1][(rrmax + rr) * ts + cc] =
                                            Gtmp[((height - rr - 2) * width +
                                                  left + cc) >>
                                                 1];
                                    }
                                }
                            }
                        }

                        if (ccmin > 0) {
                            for (int rr = rrmin; rr < rrmax; rr++) {
                                for (int cc = 0; cc < border; cc++) {
                                    int c = fc(cfa, rr, cc);
                                    rgb[c][(rr * ts + cc) >> ((c & 1) ^ 1)] =
                                        rgb[c][(rr * ts + border2 - cc) >>
                                               ((c & 1) ^ 1)];
                                    rgb[1][rr * ts + cc] =
                                        rgb[1][rr * ts + border2 - cc];
                                }
                            }
                        }

                        if (ccmax < cc1) {
                            for (int rr = rrmin; rr < rrmax; rr++) {
                                for (int cc = 0;
                                     cc < std::min(border, cc1 - ccmax); cc++) {
                                    int c = fc(cfa, rr, cc);
                                    rgb[c][(rr * ts + ccmax + cc) >>
                                           ((c & 1) ^ 1)] =
                                        (rawData[(top + rr)]
                                                [(width - cc - 2)]) /
                                        65535.f;
                                    if ((c & 1) == 0) {
                                        rgb[1][rr * ts + ccmax + cc] =
                                            Gtmp[((top + rr) * width +
                                                  (width - cc - 2)) >>
                                                 1];
                                    }
                                }
                            }
                        }

                        // also, fill the image corners
                        if (rrmin > 0 && ccmin > 0) {
                            for (int rr = 0; rr < border; rr++) {
                                for (int cc = 0; cc < border; cc++) {
                                    int c = fc(cfa, rr, cc);
                                    rgb[c][(rr * ts + cc) >> ((c & 1) ^ 1)] =
                                        (rawData[border2 - rr][border2 - cc]) /
                                        65535.f;
                                    if ((c & 1) == 0) {
                                        rgb[1][rr * ts + cc] =
                                            Gtmp[((border2 - rr) * width +
                                                  border2 - cc) >>
                                                 1];
                                    }
                                }
                            }
                        }

                        if (rrmax < rr1 && ccmax < cc1) {
                            for (int rr = 0; rr < std::min(border, rr1 - rrmax);
                                 rr++) {
                                for (int cc = 0;
                                     cc < std::min(border, cc1 - ccmax); cc++) {
                                    int c = fc(cfa, rr, cc);
                                    rgb[c][((rrmax + rr) * ts + ccmax + cc) >>
                                           ((c & 1) ^ 1)] =
                                        (rawData[(height - rr - 2)]
                                                [(width - cc - 2)]) /
                                        65535.f;
                                    if ((c & 1) == 0) {
                                        rgb[1][(rrmax + rr) * ts + ccmax + cc] =
                                            Gtmp[((height - rr - 2) * width +
                                                  (width - cc - 2)) >>
                                                 1];
                                    }
                                }
                            }
                        }

                        if (rrmin > 0 && ccmax < cc1) {
                            for (int rr = 0; rr < border; rr++) {
                                for (int cc = 0;
                                     cc < std::min(border, cc1 - ccmax); cc++) {
                                    int c = fc(cfa, rr, cc);
                                    rgb[c][(rr * ts + ccmax + cc) >>
                                           ((c & 1) ^ 1)] =
                                        (rawData[(border2 - rr)]
                                                [(width - cc - 2)]) /
                                        65535.f;
                                    if ((c & 1) == 0) {
                                        rgb[1][rr * ts + ccmax + cc] =
                                            Gtmp[((border2 - rr) * width +
                                                  (width - cc - 2)) >>
                                                 1];
                                    }
                                }
                            }
                        }

                        if (rrmax < rr1 && ccmin > 0) {
                            for (int rr = 0; rr < std::min(border, rr1 - rrmax);
                                 rr++) {
                                for (int cc = 0; cc < border; cc++) {
                                    int c = fc(cfa, rr, cc);
                                    rgb[c][((rrmax + rr) * ts + cc) >>
                                           ((c & 1) ^ 1)] =
                                        (rawData[(height - rr - 2)]
                                                [(border2 - cc)]) /
                                        65535.f;
                                    if ((c & 1) == 0) {
                                        rgb[1][(rrmax + rr) * ts + cc] =
                                            Gtmp[((height - rr - 2) * width +
                                                  (border2 - cc)) >>
                                                 1];
                                    }
                                }
                            }
                        }
                        // end of border fill

                        if (!autoCA || fitParamsIn) {
                            // manual CA correction; use red/blue slider values
                            // to set CA shift parameters
                            for (int rr = 3; rr < rr1 - 3; rr++) {
                                int cc = 3 + fc(cfa, rr, 1),
                                    c = fc(cfa, rr, cc), indx = rr * ts + cc;
                                for (; cc < cc1 - 3; cc += 2, indx += 2) {
                                    // compute directional weights using image
                                    // gradients
                                    float wtu =
                                        1.f /
                                        SQR(eps +
                                            std::fabs(rgb[1][(rr + 1) * ts + cc] -
                                                      rgb[1][(rr - 1) * ts + cc]) +
                                            std::fabs(rgb[c][(rr * ts + cc) >> 1] -
                                                      rgb[c][((rr - 2) * ts + cc) >>
                                                             1]) +
                                            std::fabs(rgb[1][(rr - 1) * ts + cc] -
                                                      rgb[1][(rr - 3) * ts + cc]));
                                    float wtd =
                                        1.f /
                                        SQR(eps +
                                            std::fabs(rgb[1][(rr + 1) * ts + cc] -
                                                      rgb[1][(rr - 1) * ts + cc]) +
                                            std::fabs(rgb[c][(rr * ts + cc) >> 1] -
                                                      rgb[c][((rr + 2) * ts + cc) >>
                                                             1]) +
                                            std::fabs(rgb[1][(rr + 1) * ts + cc] -
                                                      rgb[1][(rr + 3) * ts + cc]));
                                    float wtl =
                                        1.f /
                                        SQR(eps +
                                            std::fabs(rgb[1][rr * ts + cc + 1] -
                                                      rgb[1][rr * ts + cc - 1]) +
                                            std::fabs(rgb[c][(rr * ts + cc) >> 1] -
                                                      rgb[c][(rr * ts + cc - 2) >>
                                                             1]) +
                                            std::fabs(rgb[1][rr * ts + cc - 1] -
                                                      rgb[1][rr * ts + cc - 3]));
                                    float wtr =
                                        1.f /
                                        SQR(eps +
                                            std::fabs(rgb[1][rr * ts + cc + 1] -
                                                      rgb[1][rr * ts + cc - 1]) +
                                            std::fabs(rgb[c][(rr * ts + cc) >> 1] -
                                                      rgb[c][(rr * ts + cc + 2) >>
                                                             1]) +
                                            std::fabs(rgb[1][rr * ts + cc + 1] -
                                                      rgb[1][rr * ts + cc + 3]));

                                    // store in rgb array the interpolated G
                                    // value at R/B grid points using
                                    // directional weighted average
                                    rgb[1][indx] = (wtu * rgb[1][indx - v1] +
                                                    wtd * rgb[1][indx + v1] +
                                                    wtl * rgb[1][indx - 1] +
                                                    wtr * rgb[1][indx + 1]) /
                                                   (wtu + wtd + wtl + wtr);
                                }
                            }
                        }

                        if (!autoCA) {
                            float hfrac =
                                -((float)(hblock - 0.5) / (hblsz - 2) - 0.5);
                            float vfrac =
                                -((float)(vblock - 0.5) / (vblsz - 2) - 0.5) *
                                height / width;
                            lblockshifts[0][0] = 2 * vfrac * cared;
                            lblockshifts[0][1] = 2 * hfrac * cared;
                            lblockshifts[1][0] = 2 * vfrac * cablue;
                            lblockshifts[1][1] = 2 * hfrac * cablue;
                        } else {
                            // CA auto correction; use CA diagnostic pass to set
                            // shift parameters
                            lblockshifts[0][0] = lblockshifts[0][1] = 0;
                            lblockshifts[1][0] = lblockshifts[1][1] = 0;
                            double powVblock = 1.0;
                            for (int i = 0; i < polyord; i++) {
                                double powHblock = powVblock;
                                for (int j = 0; j < polyord; j++) {
                                    lblockshifts[0][0] +=
                                        powHblock *
                                        fitparams[0][0][polyord * i + j];
                                    lblockshifts[0][1] +=
                                        powHblock *
                                        fitparams[0][1][polyord * i + j];
                                    lblockshifts[1][0] +=
                                        powHblock *
                                        fitparams[1][0][polyord * i + j];
                                    lblockshifts[1][1] +=
                                        powHblock *
                                        fitparams[1][1][polyord * i + j];
                                    powHblock *= hblock;
                                }
                                powVblock *= vblock;
                            }
                            constexpr float bslim = 3.99; // max allowed CA
                                                          // shift
                            lblockshifts[0][0] =
                                LIM(lblockshifts[0][0], -bslim, bslim);
                            lblockshifts[0][1] =
                                LIM(lblockshifts[0][1], -bslim, bslim);
                            lblockshifts[1][0] =
                                LIM(lblockshifts[1][0], -bslim, bslim);
                            lblockshifts[1][1] =
                                LIM(lblockshifts[1][1], -bslim, bslim);
                        } // end of setting CA shift parameters

                        for (int c = 0; c < 3; c += 2) {

                            // some parameters for the bilinear interpolation
                            shiftvfloor[c] =
                                std::floor((float)lblockshifts[c >> 1][0]);
                            shiftvceil[c] =
                                std::ceil((float)lblockshifts[c >> 1][0]);
                            if (lblockshifts[c >> 1][0] < 0.f) {
                                std::swap(shiftvfloor[c], shiftvceil[c]);
                            }
                            shiftvfrac[c] =
                                std::fabs(lblockshifts[c >> 1][0] - shiftvfloor[c]);

                            shifthfloor[c] =
                                std::floor((float)lblockshifts[c >> 1][1]);
                            shifthceil[c] =
                                std::ceil((float)lblockshifts[c >> 1][1]);
                            if (lblockshifts[c >> 1][1] < 0.f) {
                                std::swap(shifthfloor[c], shifthceil[c]);
                            }
                            shifthfrac[c] =
                                std::fabs(lblockshifts[c >> 1][1] - shifthfloor[c]);

                            GRBdir[0][c] = lblockshifts[c >> 1][0] > 0 ? 2 : -2;
                            GRBdir[1][c] = lblockshifts[c >> 1][1] > 0 ? 2 : -2;
                        }

                        for (int rr = 4; rr < rr1 - 4; rr++) {
                            int cc = 4 + (fc(cfa, rr, 2) & 1);
                            int c = fc(cfa, rr, cc);
                            int indx = (rr * ts + cc) >> 1;
                            int indxfc =
                                (rr + shiftvfloor[c]) * ts + cc + shifthceil[c];
                            int indxff = (rr + shiftvfloor[c]) * ts + cc +
                                         shifthfloor[c];
                            int indxcc =
                                (rr + shiftvceil[c]) * ts + cc + shifthceil[c];
                            int indxcf =
                                (rr + shiftvceil[c]) * ts + cc + shifthfloor[c];
                            for (; cc < cc1 - 4; cc += 2, indxfc += 2,
                                                 indxff += 2, indxcc += 2,
                                                 indxcf += 2, ++indx) {
                                // perform CA correction using colour ratios or
                                // colour differences
                                float Ginthfloor =
                                    intp(shifthfrac[c], rgb[1][indxfc],
                                         rgb[1][indxff]);
                                float Ginthceil =
                                    intp(shifthfrac[c], rgb[1][indxcc],
                                         rgb[1][indxcf]);
                                // Gint is bilinear interpolation of G at CA
                                // shift point
                                float Gint =
                                    intp(shiftvfrac[c], Ginthceil, Ginthfloor);

                                // determine R/B at grid points using colour
                                // differences at shift point plus interpolated
                                // G value at grid point but first we need to
                                // interpolate G-R/G-B to grid points...
                                grbdiff[indx] = Gint - rgb[c][indx];
                                gshift[indx] = Gint;
                            }
                        }

                        shifthfrac[0] /= 2.f;
                        shifthfrac[2] /= 2.f;
                        shiftvfrac[0] /= 2.f;
                        shiftvfrac[2] /= 2.f;

                        for (int rr = 8; rr < rr1 - 8; rr++) {
                            int cc = 8 + (fc(cfa, rr, 2) & 1);
                            int c = fc(cfa, rr, cc);
                            int GRBdir0 = GRBdir[0][c];
                            int GRBdir1 = GRBdir[1][c];
                            for (int c = fc(cfa, rr, cc), indx = rr * ts + cc;
                                 cc < cc1 - 8; cc += 2, indx += 2) {
                                float grbdiffold =
                                    rgb[1][indx] - rgb[c][indx >> 1];

                                // interpolate colour difference from optical
                                // R/B locations to grid locations
                                float grbdiffinthfloor =
                                    intp(shifthfrac[c],
                                         grbdiff[(indx - GRBdir1) >> 1],
                                         grbdiff[indx >> 1]);
                                float grbdiffinthceil = intp(
                                    shifthfrac[c],
                                    grbdiff[((rr - GRBdir0) * ts + cc -
                                             GRBdir1) >>
                                            1],
                                    grbdiff[((rr - GRBdir0) * ts + cc) >> 1]);
                                // grbdiffint is bilinear interpolation of
                                // G-R/G-B at grid point
                                float grbdiffint =
                                    intp(shiftvfrac[c], grbdiffinthceil,
                                         grbdiffinthfloor);

                                // now determine R/B at grid points using
                                // interpolated colour differences and
                                // interpolated G value at grid point
                                float RBint = rgb[1][indx] - grbdiffint;

                                if (std::fabs(RBint - rgb[c][indx >> 1]) <
                                    0.25f * (RBint + rgb[c][indx >> 1])) {
                                    if (std::fabs(grbdiffold) > std::fabs(grbdiffint)) {
                                        rgb[c][indx >> 1] = RBint;
                                    }
                                } else {

                                    // gradient weights using difference from G
                                    // at CA shift points and G at grid points
                                    float p0 =
                                        1.f / (eps + std::fabs(rgb[1][indx] -
                                                               gshift[indx >> 1]));
                                    float p1 =
                                        1.f /
                                        (eps +
                                         std::fabs(rgb[1][indx] -
                                                   gshift[(indx - GRBdir1) >> 1]));
                                    float p2 =
                                        1.f /
                                        (eps +
                                         std::fabs(rgb[1][indx] -
                                                   gshift[((rr - GRBdir0) * ts +
                                                           cc) >>
                                                          1]));
                                    float p3 =
                                        1.f /
                                        (eps +
                                         std::fabs(rgb[1][indx] -
                                                   gshift[((rr - GRBdir0) * ts +
                                                           cc - GRBdir1) >>
                                                          1]));

                                    grbdiffint =
                                        (p0 * grbdiff[indx >> 1] +
                                         p1 * grbdiff[(indx - GRBdir1) >> 1] +
                                         p2 * grbdiff[((rr - GRBdir0) * ts +
                                                       cc) >>
                                                      1] +
                                         p3 * grbdiff[((rr - GRBdir0) * ts +
                                                       cc - GRBdir1) >>
                                                      1]) /
                                        (p0 + p1 + p2 + p3);

                                    // now determine R/B at grid points using
                                    // interpolated colour differences and
                                    // interpolated G value at grid point
                                    if (std::fabs(grbdiffold) > std::fabs(grbdiffint)) {
                                        rgb[c][indx >> 1] =
                                            rgb[1][indx] - grbdiffint;
                                    }
                                }

                                // if colour difference interpolation overshot
                                // the correction, just desaturate
                                if (grbdiffold * grbdiffint < 0) {
                                    rgb[c][indx >> 1] =
                                        rgb[1][indx] -
                                        0.5f * (grbdiffold + grbdiffint);
                                }
                            }
                        }

                        // copy CA corrected results to temporary image matrix
                        for (int rr = border; rr < rr1 - border; rr++) {
                            int c =
                                fc(cfa, rr + top,
                                   left + border + (fc(cfa, rr + top, 2) & 1));
                            int row = rr + top;
                            int cc = border + (fc(cfa, rr, 2) & 1);
                            int indx = (row * width + cc + left) >> 1;
                            int indx1 = (rr * ts + cc) >> 1;
                            for (; indx < (row * width + cc1 - border + left) >>
                                   1;
                                 indx++, indx1++) {
                                RawDataTmp[indx] = 65535.f * rgb[c][indx1];
                            }
                        }
                    }
                }

                // copy temporary image matrix back to image matrix
                // (the samples below the black level are clipped to 0, unless
                // they have to be kept)
                // keep_negatives_ 取 RawImageSource 默认值 false
                const float lowest = 0.f;

                for (int row = cb; row < height - cb; row++) {
                    int col = cb + (fc(cfa, row, 0) & 1);
                    int indx = (row * width + col) >> 1;
                    for (; col < width - cb; col += 2, indx++) {
                        rawData[row][col] = std::max(lowest, RawDataTmp[indx]);
                    }
                }
            }
            // clean up
            free(bufferThr);
        }
        if (avoidColourshift) {
            // to avoid or at least reduce the colour shift caused by raw ca
            // correction we compute the per pixel difference factors of red and
            // blue channel and apply a gaussian blur to them. Then we apply the
            // resulting factors per pixel on the result of raw ca correction

            {
                for (int i = 0; i < H - 2 * cb; ++i) {
                    const int firstCol = fc(cfa, i, 0) & 1;
                    const int colour = fc(cfa, i, firstCol);
                    Plane<float> *nonGreen =
                        colour == 0 ? redFactor : blueFactor;
                    int j = firstCol;
                    for (; j < W - 2 * cb; j += 2) {
                        (*nonGreen)[i / 2][j / 2] =
                            (rawData[i + cb][j + cb] <= 1.f ||
                             (*oldraw)[i][j / 2] <= 1.f)
                                ? 1.f
                                : LIM((*oldraw)[i][j / 2] /
                                          rawData[i + cb][j + cb],
                                      0.5f, 2.f);
                    }
                }

                {
                    if (H % 2) {
                        // odd height => factors are not set in last row => use
                        // values of preceding row
                        for (int j = 0; j < (W + 1 - 2 * cb) / 2; ++j) {
                            (*redFactor)[(H - 2 * cb + 1) / 2 - 1][j] =
                                (*redFactor)[(H - 2 * cb + 1) / 2 - 2][j];
                            (*blueFactor)[(H - 2 * cb + 1) / 2 - 1][j] =
                                (*blueFactor)[(H - 2 * cb + 1) / 2 - 2][j];
                        }
                    }

                    if (W % 2) {
                        // odd width => factors for one channel are not set in
                        // last column => use value of preceding column
                        const int ngRow = 1 - (fc(cfa, 0, 0) & 1);
                        const int ngCol = fc(cfa, ngRow, 0) & 1;
                        const int colour = fc(cfa, ngRow, ngCol);
                        Plane<float> *nonGreen =
                            colour == 0 ? redFactor : blueFactor;
                        for (int i = 0; i < (H + 1 - 2 * cb) / 2; ++i) {
                            (*nonGreen)[i][(W - 2 * cb + 1) / 2 - 1] =
                                (*nonGreen)[i][(W - 2 * cb + 1) / 2 - 2];
                        }
                    }
                }

                // blur correction factors
                gaussianBlur<float>(*redFactor, *redFactor, (W + 1 - 2 * cb) / 2,
                                    (H + 1 - 2 * cb) / 2, 30.0);
                gaussianBlur<float>(*blueFactor, *blueFactor, (W + 1 - 2 * cb) / 2,
                                    (H + 1 - 2 * cb) / 2, 30.0);

                // apply correction factors to avoid (reduce) colour shift
                for (int i = 0; i < H - 2 * cb; ++i) {
                    const int firstCol = fc(cfa, i, 0) & 1;
                    const int colour = fc(cfa, i, firstCol);
                    Plane<float> *nonGreen =
                        colour == 0 ? redFactor : blueFactor;
                    for (int j = firstCol; j < W - 2 * cb; j += 2) {
                        rawData[i + cb][j + cb] *= (*nonGreen)[i / 2][j / 2];
                    }
                }
            }
        }
    }

    if (autoCA && fitParamsTransfer && fitParamsOut) {
        // store calculated parameters
        int index = 0;
        for (int c = 0; c < 2; ++c) {
            for (int d = 0; d < 2; ++d) {
                for (int e = 0; e < 16; ++e) {
                    fitParamsTransfer[index++] = fitparams[c][d][e];
                }
            }
        }
    }

    if (freeBuffer) {
        free(buffer);
        buffer = nullptr;
    }

    if (avoidColourshift) {
        delete oldraw;
        delete redFactor;
        delete blueFactor;
    }

    return buffer;
}

} // namespace

// ===========================================================================
// C ABI 入口
// ===========================================================================
extern "C" void artalgo_ca_correct(
    float *raw_data, int W, int H, unsigned filters,
    int auto_ca, int auto_iterations, float cared, float cablue,
    int avoid_colourshift, float *out_fit_params)
{
    if (!raw_data || W < 1 || H < 1) {
        return;
    }

    // raw_data 为 W*H 行主序 CFA（0..65535）；
    // Plane 的 row[] 直接指向 raw_data，CA_correct_RT 的原地修改直接反映到输出。
    Plane<float> rawData;
    rawData.attach(raw_data, W, H);

    // fitParamsTransfer 原为 double[64]；若调用方给了缓冲区就用 double[64]
    // 栈中转（避免把 float* 当 double* 用），否则传 nullptr。
    double fitParams[64] = {};
    double *fitPtr = out_fit_params ? fitParams : nullptr;

    ca_correct_rt(auto_ca != 0,
                  static_cast<size_t>(auto_iterations < 1 ? 1 : auto_iterations),
                  static_cast<double>(cared),
                  static_cast<double>(cablue),
                  avoid_colourshift != 0,
                  rawData,
                  W, H, filters,
                  fitPtr,
                  false,                    // fitParamsIn
                  out_fit_params != nullptr, // fitParamsOut
                  nullptr,                   // buffer
                  true);                     // freeBuffer

    if (out_fit_params && fitPtr) {
        for (int i = 0; i < 64; ++i) {
            out_fit_params[i] = static_cast<float>(fitParams[i]);
        }
    }
}
