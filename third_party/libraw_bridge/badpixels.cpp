// ART 1.26.11 坏点 / 热点校正整块逐行照搬（GPL-3.0+）。
// 来源文件与行号（ART-1.26.11，src/engine/）：
//   pixelsmap.h:32-90                    badPix / PixelsMap（位图容器，整文件搬）
//   badpixels.cc:32-35                   fc(cfa, r, c)
//   badpixels.cc:37-59                   sum5x5（仅保留标量路径，SIMD 段等价删除）
//   badpixels.cc:66-207                  RawImageSource::interpolateBadPixelsBayer
//   badpixels.cc:212-339                 RawImageSource::interpolateBadPixelsNColours
//   badpixels.cc:344-606                 RawImageSource::interpolateBadPixelsXtrans
//   badpixels.cc:613-781                 RawImageSource::findHotDeadPixels
//   dfmanager.cc:596-648                 DFManager::scanBadPixelsFile 中的
//                                        ".badpixels 文本 → badPix 列表" 解析段
//                                        （fgets / sscanf "%d %d" / offset 语义）
//   median.h:56-60,79-93,113-140,173-213,6229-6233
//                                        median<3/5/7/9> 及变参包装（标量）
//
// 版权（原文）：
//   Copyright (c) 2004-2019 Gabor Horvath <hgabor@rawtherapee.com>
//   Copyright (c) 2019-2026 Alberto Griggio <alberto.griggio@gmail.com>
//   Copyright (c) 2004-2010 Gabor Horvath <hgabor@rawtherapee.com> (median)
//
// ART is free software: you can redistribute it and/or modify it under the
// terms of the GNU General Public License as published by the Free Software
// Foundation, either version 3 of the License, or (at your option) any later
// version.  ART is distributed in the hope that it will be useful, but
// WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY
// or FITNESS FOR A PARTICULAR PURPOSE.  See the GNU General Public License
// for more details.
//
// 本桥接版本：
//   - 不定义 _OPENMP / ART_SIMD，只保留标量单线程路径；所有计算步骤一行未删。
//     去除 BENCHFUN / StopWatch / settings->verbose / Glib / MyMutex / NonCopyable。
//   - array2D<float> 用本文件的 Plane<float>（row 指针数组 + attach）代替，
//     [y][x] 访问语义不变；float** 用同样的 row 指针风格。
//   - 外部依赖全部参数化：W/H、filters(FC)、colors、xtrans[6][6](XTRANSFC)、
//     is_xtrans、thresh、find_hot/find_dead、rawData。
//   - 全机型照搬：不按机型 / 图像内容跳过任何步骤；只要调用即完整执行。
//   - .badpixels 的文件遍历（Gio 目录枚举、makmodel 键、bpList 查找）留在调用方，
//     只把"单行坐标解析 + 首行 offset + 填 PixelsMap"做成 C ABI（内存字符串入口）。
//   - C ABI 里 raw_flat 为行主序 float CFA（0..65535 域），原地修改写回；
//     ncolours 版本要求缓冲为 H 行 × (W*colors) 列。

#include <algorithm>
#include <array>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <utility>
#include <vector>

namespace {

// ---- ART rt_math.h / rawimage.h 对应的通用小工具 ----
#define FC(row, col) (filters >> ((((row) << 1 & 14) + ((col) & 1)) << 1) & 3)
#define LIKELY(x) (x)

inline float fabsf_(float x) { return std::fabs(x); }

// 行连续的二维缓冲区，模拟 ART 的 array2D<float> 的 float** 访问方式。
// attach() 使 row[i] 直接指向外部内存（C ABI 的 raw_flat），修改可写回。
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
// pixelsmap.h —— badPix / PixelsMap（去掉 NonCopyable 基类，其余逐行照搬）
// ===========================================================================

struct badPix {
    uint16_t x;
    uint16_t y;
    badPix(uint16_t xc, uint16_t yc): x(xc), y(yc) {}
};

class PixelsMap {
    int w; // line width in base_t units
    int h; // height
    typedef unsigned long base_t;
    static constexpr size_t base_t_size = sizeof(base_t);
    base_t *pm;

public:
    PixelsMap(int width, int height)
        : w((width / (base_t_size * 8)) + 1), h(height), pm(new base_t[h * w])
    {
        clear();
    }

    ~PixelsMap() { delete[] pm; }
    int width() const { return w; }
    int height() const { return h; }

    // if a pixel is set returns true
    bool get(int x, int y) const
    {
        return (pm[y * w + x / (base_t_size * 8)] &
                (base_t)1 << (x % (base_t_size * 8))) != 0;
    }

    // set a pixel
    void set(int x, int y)
    {
        pm[y * w + x / (base_t_size * 8)] |= (base_t)1
                                             << (x % (base_t_size * 8));
    }

    // set pixels from a list
    int set(const std::vector<badPix> &bp)
    {
        for (std::vector<badPix>::const_iterator iter = bp.begin();
             iter != bp.end(); ++iter) {
            set(iter->x, iter->y);
        }

        return (int)bp.size();
    }

    void clear() { memset(pm, 0, h * w * base_t_size); }
    // return 0 if at least one pixel in the word(base_t) is set, otherwise
    // return the number of pixels to skip to the next word base_t
    int skipIfZero(int x, int y) const
    {
        return pm[y * w + x / (base_t_size * 8)] == 0
                   ? (int)(base_t_size * 8 - x % (base_t_size * 8))
                   : 0;
    }
};

// ===========================================================================
// median.h —— 标量中值（badpixels.cc 中实际用到的 3/5/7/9 点）
// ===========================================================================

template <typename T> inline T median(std::array<T, 3> array)
{
    return std::max(std::min(array[0], array[1]),
                    std::min(array[2], std::max(array[0], array[1])));
}

template <typename T> inline T median(std::array<T, 5> array)
{
    T tmp = std::min(array[0], array[1]);
    array[1] = std::max(array[0], array[1]);
    array[0] = tmp;
    tmp = std::min(array[3], array[4]);
    array[4] = std::max(array[3], array[4]);
    array[3] = std::max(array[0], tmp);
    array[1] = std::min(array[1], array[4]);
    tmp = std::min(array[1], array[2]);
    array[2] = std::max(array[1], array[2]);
    array[1] = tmp;
    tmp = std::min(array[2], array[3]);
    return std::max(array[1], tmp);
}

template <typename T> inline T median(std::array<T, 7> array)
{
    T tmp = std::min(array[0], array[5]);
    array[5] = std::max(array[0], array[5]);
    array[0] = tmp;
    tmp = std::min(array[0], array[3]);
    array[3] = std::max(array[0], array[3]);
    array[0] = tmp;
    tmp = std::min(array[1], array[6]);
    array[6] = std::max(array[1], array[6]);
    array[1] = tmp;
    tmp = std::min(array[2], array[4]);
    array[4] = std::max(array[2], array[4]);
    array[2] = tmp;
    array[1] = std::max(array[0], array[1]);
    tmp = std::min(array[3], array[5]);
    array[5] = std::max(array[3], array[5]);
    array[3] = tmp;
    tmp = std::min(array[2], array[6]);
    array[6] = std::max(array[2], array[6]);
    array[3] = std::max(tmp, array[3]);
    array[3] = std::min(array[3], array[6]);
    tmp = std::min(array[4], array[5]);
    array[4] = std::max(array[1], tmp);
    tmp = std::min(array[1], tmp);
    array[3] = std::max(tmp, array[3]);
    return std::min(array[3], array[4]);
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

template <typename T, typename... ARGS> inline T median(T arg, ARGS... args)
{
    return median(
        std::array<T, sizeof...(args) + 1>{std::move(arg), std::move(args)...});
}

// ===========================================================================
// badpixels.cc 匿名命名空间辅助函数
// ===========================================================================

unsigned fc_(const unsigned int cfa[2][2], int r, int c)
{
    return cfa[r & 1][c & 1];
}

inline void sum5x5(float **in, int col, float &sum)
{
    // 25 fabs function calls and 25 float additions without SSE
    // （对应 badpixels.cc:53-57 的非 SIMD 分支）
    for (int nn = col; nn < col + 5; ++nn) {
        sum += (fabsf_(in[0][nn]) + fabsf_(in[1][nn])) +
               (fabsf_(in[2][nn]) + fabsf_(in[3][nn])) + fabsf_(in[4][nn]);
    }
}

// ===========================================================================
// badpixels.cc:66-207 —— interpolateBadPixelsBayer（整函数）
// ===========================================================================

int interpolateBadPixelsBayer(const PixelsMap &bitmapBads, float **rawData,
                              int W, int H, unsigned filters)
{
    const unsigned int cfarray[2][2] = {{FC(0, 0), FC(0, 1)},
                                        {FC(1, 0), FC(1, 1)}};
    constexpr float eps = 1.f;
    int counter = 0;

    for (int row = 2; row < H - 2; ++row) {
        for (int col = 2; col < W - 2; ++col) {
            const int sk = bitmapBads.skipIfZero(
                col, row); // optimization for a stripe all zero

            if (sk) {
                col += sk - 1; //-1 is because of col++ in cycle
                continue;
            }

            if (!bitmapBads.get(col, row)) {
                continue;
            }

            float wtdsum = 0.f, norm = 0.f;

            // diagonal interpolation
            if (fc_(cfarray, row, col) == 1) {
                // green channel. We can use closer pixels than for red or blue
                // channel. Distance to center pixel is sqrt(2) => weighting is
                // 0.70710678 For green channel following pixels will be used
                // for interpolation. Pixel to be interpolated is in center. 1
                // means that pixel is used in this step, if itself and his
                // counterpart are not marked bad 0 0 0 0 0 0 1 0 1 0 0 0 0 0 0
                // 0 1 0 1 0
                // 0 0 0 0 0
                for (int dx = -1; dx <= 1; dx += 2) {
                    if (bitmapBads.get(col + dx, row - 1) ||
                        bitmapBads.get(col - dx, row + 1)) {
                        continue;
                    }

                    const float dirwt =
                        0.70710678f / (fabsf_(rawData[row - 1][col + dx] -
                                             rawData[row + 1][col - dx]) +
                                       eps);
                    wtdsum += dirwt * (rawData[row - 1][col + dx] +
                                       rawData[row + 1][col - dx]);
                    norm += dirwt;
                }
            } else {
                // red and blue channel. Distance to center pixel is sqrt(8) =>
                // weighting is 0.35355339 For red and blue channel following
                // pixels will be used for interpolation. Pixel to be
                // interpolated is in center. 1 means that pixel is used in this
                // step, if itself and his counterpart are not marked bad 1 0 0
                // 0 1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 1 0 0 0 1
                for (int dx = -2; dx <= 2; dx += 4) {
                    if (bitmapBads.get(col + dx, row - 2) ||
                        bitmapBads.get(col - dx, row + 2)) {
                        continue;
                    }

                    const float dirwt =
                        0.35355339f / (fabsf_(rawData[row - 2][col + dx] -
                                             rawData[row + 2][col - dx]) +
                                       eps);
                    wtdsum += dirwt * (rawData[row - 2][col + dx] +
                                       rawData[row + 2][col - dx]);
                    norm += dirwt;
                }
            }

            // channel independent. Distance to center pixel is 2 => weighting
            // is 0.5 Additionally for all channel following pixels will be used
            // for interpolation. Pixel to be interpolated is in center. 1 means
            // that pixel is used in this step, if itself and his counterpart
            // are not marked bad 0 0 1 0 0 0 0 0 0 0 1 0 0 0 1 0 0 0 0 0 0 0 1
            // 0 0

            // horizontal interpolation
            if (!(bitmapBads.get(col - 2, row) ||
                  bitmapBads.get(col + 2, row))) {
                const float dirwt =
                    0.5f /
                    (fabsf_(rawData[row][col - 2] - rawData[row][col + 2]) +
                     eps);
                wtdsum +=
                    dirwt * (rawData[row][col - 2] + rawData[row][col + 2]);
                norm += dirwt;
            }

            // vertical interpolation
            if (!(bitmapBads.get(col, row - 2) ||
                  bitmapBads.get(col, row + 2))) {
                const float dirwt =
                    0.5f /
                    (fabsf_(rawData[row - 2][col] - rawData[row + 2][col]) +
                     eps);
                wtdsum +=
                    dirwt * (rawData[row - 2][col] + rawData[row + 2][col]);
                norm += dirwt;
            }

            if (LIKELY(norm >
                       0.f)) { // This means, we found at least one pair of
                               // valid pixels in the steps above, likelihood of
                               // this case is about 99.999%
                rawData[row][col] =
                    wtdsum / (2.f * norm); // gradient weighted average, Factor
                                           // of 2.f is an optimization to avoid
                                           // multiplications in former steps
                counter++;
            } else { // backup plan -- simple average. Same method for all
                     // channels. We could improve this, but it's really
                     // unlikely that this case happens
                int tot = 0;
                float sum = 0.f;

                for (int dy = -2; dy <= 2; dy += 2) {
                    for (int dx = -2; dx <= 2; dx += 2) {
                        if (bitmapBads.get(col + dx, row + dy)) {
                            continue;
                        }

                        sum += rawData[row + dy][col + dx];
                        tot++;
                    }
                }

                if (tot > 0) {
                    rawData[row][col] = sum / tot;
                    counter++;
                }
            }
        }
    }

    return counter; // Number of interpolated pixels.
}

// ===========================================================================
// badpixels.cc:212-339 —— interpolateBadPixelsNColours（整函数）
// ===========================================================================

int interpolateBadPixelsNColours(const PixelsMap &bitmapBads, float **rawData,
                                 int W, int H, int colors)
{
    constexpr float eps = 1.f;
    int counter = 0;

    for (int row = 2; row < H - 2; ++row) {
        for (int col = 2; col < W - 2; ++col) {
            const int sk = bitmapBads.skipIfZero(
                col, row); // optimization for a stripe all zero

            if (sk) {
                col += sk - 1; //-1 is because of col++ in cycle
                continue;
            }

            if (!bitmapBads.get(col, row)) {
                continue;
            }

            // MSVC 无 VLA：用 std::vector 替代 float wtdsum[colors] / norm[colors]
            std::vector<float> wtdsum(colors);
            std::vector<float> norm(colors);
            for (int c = 0; c < colors; ++c) {
                wtdsum[c] = norm[c] = 0.f;
            }

            // diagonal interpolation
            for (int dx = -1; dx <= 1; dx += 2) {
                if (bitmapBads.get(col + dx, row - 1) ||
                    bitmapBads.get(col - dx, row + 1)) {
                    continue;
                }

                for (int c = 0; c < colors; ++c) {
                    const float dirwt =
                        0.70710678f /
                        (fabsf_(rawData[row - 1][(col + dx) * colors + c] -
                               rawData[row + 1][(col - dx) * colors + c]) +
                         eps);
                    wtdsum[c] +=
                        dirwt * (rawData[row - 1][(col + dx) * colors + c] +
                                 rawData[row + 1][(col - dx) * colors + c]);
                    norm[c] += dirwt;
                }
            }

            // horizontal interpolation
            if (!(bitmapBads.get(col - 1, row) ||
                  bitmapBads.get(col + 1, row))) {
                for (int c = 0; c < colors; ++c) {
                    const float dirwt =
                        1.f / (fabsf_(rawData[row][(col - 1) * colors + c] -
                                     rawData[row][(col + 1) * colors + c]) +
                               eps);
                    wtdsum[c] += dirwt * (rawData[row][(col - 1) * colors + c] +
                                          rawData[row][(col + 1) * colors + c]);
                    norm[c] += dirwt;
                }
            }

            // vertical interpolation
            if (!(bitmapBads.get(col, row - 1) ||
                  bitmapBads.get(col, row + 1))) {
                for (int c = 0; c < colors; ++c) {
                    const float dirwt =
                        1.f / (fabsf_(rawData[row - 1][col * colors + c] -
                                     rawData[row + 1][col * colors + c]) +
                               eps);
                    wtdsum[c] += dirwt * (rawData[row - 1][col * colors + c] +
                                          rawData[row + 1][col * colors + c]);
                    norm[c] += dirwt;
                }
            }

            if (LIKELY(norm[0] >
                       0.f)) { // This means, we found at least one pair of
                               // valid pixels in the steps above, likelihood of
                               // this case is about 99.999%
                for (int c = 0; c < colors; ++c) {
                    rawData[row][col * colors + c] =
                        wtdsum[c] /
                        (2.f * norm[c]); // gradient weighted average, Factor
                                         // of 2.f is an optimization to avoid
                                         // multiplications in former steps
                }

                counter++;
            } else { // backup plan -- simple average. Same method for all
                     // channels. We could improve this, but it's really
                     // unlikely that this case happens
                int tot = 0;
                std::vector<float> sum(colors);
                for (int c = 0; c < colors; ++c) {
                    sum[c] = 0.f;
                }

                for (int dy = -2; dy <= 2; dy += 2) {
                    for (int dx = -2; dx <= 2; dx += 2) {
                        if (bitmapBads.get(col + dx, row + dy)) {
                            continue;
                        }

                        for (int c = 0; c < colors; ++c) {
                            sum[c] +=
                                rawData[row + dy][(col + dx) * colors + c];
                        }

                        tot++;
                    }
                }

                if (tot > 0) {
                    for (int c = 0; c < colors; ++c) {
                        rawData[row][col * colors + c] = sum[c] / tot;
                    }

                    counter++;
                }
            }
        }
    }

    return counter; // Number of interpolated pixels.
}

// ===========================================================================
// badpixels.cc:344-606 —— interpolateBadPixelsXtrans（整函数）
// XTRANSFC(row,col) = xtrans6x6[(unsigned)row % 6][(unsigned)col % 6] 参数化
// ===========================================================================

int interpolateBadPixelsXtrans(const PixelsMap &bitmapBads, float **rawData,
                               int W, int H, const unsigned char *xtrans6x6)
{
    const auto XTRANSFC = [xtrans6x6](int row, int col) -> unsigned int {
        return xtrans6x6[((unsigned int)row % 6) * 6 + ((unsigned int)col % 6)];
    };

    constexpr float eps = 1.f;
    int counter = 0;

    for (int row = 2; row < H - 2; ++row) {
        for (int col = 2; col < W - 2; ++col) {
            const int skip = bitmapBads.skipIfZero(
                col, row); // optimization for a stripe all zero

            if (skip) {
                col += skip - 1; //-1 is because of col++ in cycle
                continue;
            }

            if (!bitmapBads.get(col, row)) {
                continue;
            }

            float wtdsum = 0.f, norm = 0.f;
            const unsigned int pixelColor = XTRANSFC(row, col);

            if (pixelColor == 1) {
                // green channel. A green pixel can either be a solitary green
                // pixel or a member of a 2x2 square of green pixels
                if (XTRANSFC(row, col - 1) == XTRANSFC(row, col + 1)) {
                    // If left and right neighbor have same color, then this is
                    // a solitary green pixel For these the following pixels
                    // will be used for interpolation. Pixel to be interpolated
                    // is in center and marked with a P. Pairs of pixels used in
                    // this step are numbered. A pair will be used if none of
                    // the pixels of the pair is marked bad 0 means, the pixel
                    // has a different color and will not be used 0 1 0 2 0 3 5
                    // 0 6 4 0 0 P 0 0 4 6 0 5 3 0 2 0 1 0
                    for (int dx = -1; dx <= 1;
                         dx +=
                         2) { // pixels marked 5 or 6 in above example. Distance
                              // to P is sqrt(2) => weighting is 0.70710678f
                        if (bitmapBads.get(col + dx, row - 1) ||
                            bitmapBads.get(col - dx, row + 1)) {
                            continue;
                        }

                        const float dirwt =
                            0.70710678f / (fabsf_(rawData[row - 1][col + dx] -
                                                 rawData[row + 1][col - dx]) +
                                           eps);
                        wtdsum += dirwt * (rawData[row - 1][col + dx] +
                                           rawData[row + 1][col - dx]);
                        norm += dirwt;
                    }

                    for (int dx = -1; dx <= 1;
                         dx +=
                         2) { // pixels marked 1 or 2 on above example. Distance
                              // to P is sqrt(5) => weighting is 0.44721359f
                        if (bitmapBads.get(col + dx, row - 2) ||
                            bitmapBads.get(col - dx, row + 2)) {
                            continue;
                        }

                        const float dirwt =
                            0.44721359f / (fabsf_(rawData[row - 2][col + dx] -
                                                 rawData[row + 2][col - dx]) +
                                           eps);
                        wtdsum += dirwt * (rawData[row - 2][col + dx] +
                                           rawData[row + 2][col - dx]);
                        norm += dirwt;
                    }

                    for (int dx = -2; dx <= 2;
                         dx +=
                         4) { // pixels marked 3 or 4 on above example. Distance
                              // to P is sqrt(5) => weighting is 0.44721359f
                        if (bitmapBads.get(col + dx, row - 1) ||
                            bitmapBads.get(col - dx, row + 1)) {
                            continue;
                        }

                        const float dirwt =
                            0.44721359f / (fabsf_(rawData[row - 1][col + dx] -
                                                 rawData[row + 1][col - dx]) +
                                           eps);
                        wtdsum += dirwt * (rawData[row - 1][col + dx] +
                                           rawData[row + 1][col - dx]);
                        norm += dirwt;
                    }
                } else {
                    // this is a member of a 2x2 square of green pixels
                    // For these the following pixels will be used for
                    // interpolation. Pixel to be interpolated is at position P
                    // in the example. Pairs of pixels used in this step are
                    // numbered. A pair will be used if none of the pixels of
                    // the pair is marked bad 0 means, the pixel has a different
                    // color and will not be used 1 0 0 3 0 P 2 0 0 2 1 0 3 0 0
                    // 0

                    // pixels marked 1 in above example. Distance to P is
                    // sqrt(2) => weighting is 0.70710678f
                    const int offset1 = XTRANSFC(row - 1, col - 1) ==
                                                XTRANSFC(row + 1, col + 1)
                                            ? 1
                                            : -1;

                    if (!(bitmapBads.get(col - offset1, row - 1) ||
                          bitmapBads.get(col + offset1, row + 1))) {
                        const float dirwt =
                            0.70710678f /
                            (fabsf_(rawData[row - 1][col - offset1] -
                                   rawData[row + 1][col + offset1]) +
                             eps);
                        wtdsum += dirwt * (rawData[row - 1][col - offset1] +
                                           rawData[row + 1][col + offset1]);
                        norm += dirwt;
                    }

                    // pixels marked 2 in above example. Distance to P is 1 =>
                    // weighting is 1.f
                    int offsety = XTRANSFC(row - 1, col) != 1 ? 1 : -1;
                    int offsetx = offset1 * offsety;

                    if (!(bitmapBads.get(col + offsetx, row) ||
                          bitmapBads.get(col, row + offsety))) {
                        const float dirwt =
                            1.f / (fabsf_(rawData[row][col + offsetx] -
                                         rawData[row + offsety][col]) +
                                   eps);
                        wtdsum += dirwt * (rawData[row][col + offsetx] +
                                           rawData[row + offsety][col]);
                        norm += dirwt;
                    }

                    const int offsety2 = -offsety;
                    const int offsetx2 = -offsetx;
                    offsetx *= 2;
                    offsety *= 2;

                    // pixels marked 3 in above example. Distance to P is
                    // sqrt(5) => weighting is 0.44721359f
                    if (!(bitmapBads.get(col + offsetx, row + offsety2) ||
                          bitmapBads.get(col + offsetx2, row + offsety))) {
                        const float dirwt =
                            0.44721359f /
                            (fabsf_(rawData[row + offsety2][col + offsetx] -
                                   rawData[row + offsety][col + offsetx2]) +
                             eps);
                        wtdsum +=
                            dirwt * (rawData[row + offsety2][col + offsetx] +
                                     rawData[row + offsety][col + offsetx2]);
                        norm += dirwt;
                    }
                }
            } else {
                // red and blue channel.
                // Each red or blue pixel has exactly one neighbor of same color
                // in distance 2 and four neighbors of same color which can be
                // reached by a move of a knight in chess. For the distance 2
                // pixel (marked with an X) we generate a virtual counterpart
                // (marked with a V) For red and blue channel following pixels
                // will be used for interpolation. Pixel to be interpolated is
                // in center and marked with a P. Pairs of pixels used in this
                // step are numbered except for distance 2 pixels which are
                // marked X and V. A pair will be used if none of the pixels of
                // the pair is marked bad 0 1 0 0 0    0 0 X 0 0   remaining
                // cases are symmetric 0 0 0 0 2    1 0 0 0 2 X 0 P 0 V    0 0 P
                // 0 0 0 0 0 0 1    0 0 0 0 0 0 2 0 0 0    0 2 V 1 0

                // Find two knight moves landing on a pixel of same color as the
                // pixel to be interpolated. If we look at first and last row of
                // 5x5 square, we will find exactly two knight pixels.
                // Additionally we know that the column of this pixel has 1 or
                // -1 horizontal distance to the center pixel When we find a
                // knight pixel, we get its counterpart, which has distance
                // (+-3,+-3), where the signs of distance depend on the corner
                // of the found knight pixel. These pixels are marked 1 or 2 in
                // above examples. Distance to P is sqrt(5) => weighting is
                // 0.44721359f The following loop simply scans the four possible
                // places. To keep things simple, it does not stop after finding
                // two knight pixels, because it will not find more than two
                for (int d1 = -2, offsety = 3; d1 <= 2; d1 += 4, offsety -= 6) {
                    for (int d2 = -1, offsetx = 3; d2 < 1;
                         d2 += 2, offsetx -= 6) {
                        if (XTRANSFC(row + d1, col + d2) == pixelColor) {
                            if (!(bitmapBads.get(col + d2, row + d1) ||
                                  bitmapBads.get(col + d2 + offsetx,
                                                 row + d1 + offsety))) {
                                const float dirwt =
                                    0.44721359f /
                                    (fabsf_(rawData[row + d1][col + d2] -
                                           rawData[row + d1 + offsety]
                                                  [col + d2 + offsetx]) +
                                     eps);
                                wtdsum += dirwt * (rawData[row + d1][col + d2] +
                                                   rawData[row + d1 + offsety]
                                                          [col + d2 + offsetx]);
                                norm += dirwt;
                            }
                        }
                    }
                }

                // now scan for the pixel of same color in distance 2 in each
                // direction (marked with an X in above examples).
                bool distance2PixelFound = false;
                int dx, dy;

                // check horizontal
                for (dx = -2, dy = 0; dx <= 2; dx += 4) {
                    if (XTRANSFC(row, col + dx) == pixelColor) {
                        distance2PixelFound = true;
                        break;
                    }
                }

                if (!distance2PixelFound) {
                    // no distance 2 pixel on horizontal, check vertical
                    for (dx = 0, dy = -2; dy <= 2; dy += 4) {
                        if (XTRANSFC(row + dy, col) == pixelColor) {
                            distance2PixelFound = true;
                            break;
                        }
                    }
                }

                // calculate the value of its virtual counterpart (marked with a
                // V in above examples)
                float virtualPixel;

                if (dy == 0) {
                    virtualPixel = 0.5f * (rawData[row - 1][col - dx] +
                                           rawData[row + 1][col - dx]);
                } else {
                    virtualPixel = 0.5f * (rawData[row - dy][col - 1] +
                                           rawData[row - dy][col + 1]);
                }

                // and weight as usual. Distance to P is 2 => weighting is 0.5f
                const float dirwt =
                    0.5f /
                    (fabsf_(virtualPixel - rawData[row + dy][col + dx]) + eps);
                wtdsum += dirwt * (virtualPixel + rawData[row + dy][col + dx]);
                norm += dirwt;
            }

            if (LIKELY(norm >
                       0.f)) { // This means, we found at least one pair of
                               // valid pixels in the steps above, likelihood of
                               // this case is about 99.999%
                rawData[row][col] =
                    wtdsum / (2.f * norm); // gradient weighted average, Factor
                                           // of 2.f is an optimization to avoid
                                           // multiplications in former steps
                counter++;
            }
        }
    }

    return counter; // Number of interpolated pixels.
}

// ===========================================================================
// badpixels.cc:613-781 —— findHotDeadPixels（整函数，含 710/759 判定分支）
// is_xtrans / xtrans6x6 / find_hot / find_dead 全部参数化
// ===========================================================================

int findHotDeadPixels(PixelsMap &bpMap, float **rawData, int W, int H,
                      unsigned filters, float thresh, bool findHotPixels,
                      bool findDeadPixels, bool is_xtrans,
                      const unsigned char *xtrans6x6)
{
    (void)filters; // ART 原函数体未使用 FC / filters
    const auto XTRANSFC = [xtrans6x6](int row, int col) -> unsigned int {
        return xtrans6x6[((unsigned int)row % 6) * 6 + ((unsigned int)col % 6)];
    };

    const float varthresh =
        (20.f * (thresh / 100.f) + 1.f) / 24.f * (is_xtrans ? 0.25f : 1.f);

    // counter for dead or hot pixels
    int counter = 0;

    // 单线程执行原 OpenMP parallel 区块的内容（cfablur / firstRow / lastRow /
    // medbuf 原先是线程局部，这里即单线程的等价结果）。
    {
        Plane<float> cfablur(W, 5); // ARRAY2D_CLEAR_DATA -> 零初始化
        int firstRow = -1;
        int lastRow = -1;

        std::array<float, 25> medbuf;

        const auto med_xt = [&](unsigned int c, int y0, int x0) -> float {
            size_t n = 0;
            for (int y = y0; y < y0 + 5; ++y) {
                for (int x = x0; x < x0 + 5; ++x) {
                    if (XTRANSFC(y, x) == c) {
                        medbuf[n++] = rawData[y][x];
                    }
                }
            }
            if (n >= 9) {
                return median(medbuf[0], medbuf[1], medbuf[2], medbuf[3],
                              medbuf[4], medbuf[5], medbuf[6], medbuf[7],
                              medbuf[8]);
            } else if (n >= 7) {
                return median(medbuf[0], medbuf[1], medbuf[2], medbuf[3],
                              medbuf[4], medbuf[5], medbuf[6]);
            } else if (n >= 5) {
                return median(medbuf[0], medbuf[1], medbuf[2], medbuf[3],
                              medbuf[4]);
            } else if (n >= 3) {
                return median(medbuf[0], medbuf[1], medbuf[2]);
            } else {
                return medbuf[0];
            }
        };

        for (int i = 2; i < H - 2; ++i) {
            if (firstRow == -1) {
                firstRow = i;
                if (firstRow > 2) {
                    for (int row = firstRow - 2; row < firstRow; ++row) {
                        const int destRow = row % 5;
                        for (int j = 2; j < W - 2; ++j) {
                            const float temp =
                                is_xtrans ? med_xt(XTRANSFC(row, j),
                                                   row - 2, j - 2)
                                          : median(rawData[row - 2][j - 2],
                                                   rawData[row - 2][j],
                                                   rawData[row - 2][j + 2],
                                                   rawData[row][j - 2],
                                                   rawData[row][j],
                                                   rawData[row][j + 2],
                                                   rawData[row + 2][j - 2],
                                                   rawData[row + 2][j],
                                                   rawData[row + 2][j + 2]);
                            cfablur[destRow][j] = rawData[row][j] - temp;
                        }
                    }
                }
            }
            lastRow = i;
            const int destRow = i % 5;
            for (int j = 2; j < W - 2; ++j) {
                const float temp =
                    is_xtrans ? med_xt(XTRANSFC(i, j), i - 2, j - 2)
                              : median(rawData[i - 2][j - 2], rawData[i - 2][j],
                                       rawData[i - 2][j + 2], rawData[i][j - 2],
                                       rawData[i][j], rawData[i][j + 2],
                                       rawData[i + 2][j - 2], rawData[i + 2][j],
                                       rawData[i + 2][j + 2]);
                cfablur[destRow][j] = rawData[i][j] - temp;
            }

            if (i - 1 > firstRow) {
                const int rr = i - 2;
                const int rr0 = rr % 5;
                for (int cc = 2; cc < W - 2; ++cc) {
                    // evaluate pixel for heat/death
                    float pixdev = cfablur[rr0][cc];

                    if (!findDeadPixels && pixdev <= 0.f) {
                        continue;
                    }

                    if (!findHotPixels && pixdev >= 0.f) {
                        continue;
                    }

                    pixdev = fabsf_(pixdev);
                    float hfnbrave = -pixdev;
                    sum5x5(cfablur, cc - 2, hfnbrave);
                    if (pixdev > varthresh * hfnbrave) {
                        // mark the pixel as "bad"
                        bpMap.set(cc, rr);
                        ++counter;
                    }
                } // end of pixel evaluation
            }
        }

        if (lastRow > 0 && lastRow < H - 2) {
            // cfa pixel heat/death evaluation
            for (int rr = lastRow - 1; rr < lastRow + 1; ++rr) {
                const int i = rr + 2;
                const int destRow = i % 5;
                if (i >= H - 2) {
                    for (int j = 2; j < W - 2; j++) {
                        cfablur[destRow][j] = 0.f;
                    }
                } else {
                    for (int j = 2; j < W - 2; ++j) {
                        const float temp =
                            is_xtrans
                                ? med_xt(XTRANSFC(i, j), i - 2, j - 2)
                                : median(
                                      rawData[i - 2][j - 2], rawData[i - 2][j],
                                      rawData[i - 2][j + 2], rawData[i][j - 2],
                                      rawData[i][j], rawData[i][j + 2],
                                      rawData[i + 2][j - 2], rawData[i + 2][j],
                                      rawData[i + 2][j + 2]);
                        cfablur[destRow][j] = rawData[i][j] - temp;
                    }
                }

                const int rr0 = rr % 5;
                for (int cc = 2; cc < W - 2; ++cc) {
                    // evaluate pixel for heat/death
                    float pixdev = cfablur[rr0][cc];

                    if (!findDeadPixels && pixdev <= 0.f) {
                        continue;
                    }

                    if (!findHotPixels && pixdev >= 0.f) {
                        continue;
                    }

                    pixdev = fabsf_(pixdev);
                    float hfnbrave = -pixdev;
                    sum5x5(cfablur, cc - 2, hfnbrave);
                    if (pixdev > varthresh * hfnbrave) {
                        // mark the pixel as "bad"
                        bpMap.set(cc, rr);
                        ++counter;
                    }
                } // end of pixel evaluation
            }
        }
    } // end of parallel processing

    return counter;
}

// ===========================================================================
// dfmanager.cc:596-648 —— scanBadPixelsFile 的解析核心（改为内存字符串入口）
// 逐行模拟 fgets(line, 256, file) + sscanf(line, "%d %d", &x, &y) 的语义，
// 首行单数字 = offset，后续双数字 = badPix(x+offset, y+offset)。
// 文件遍历 / makmodel 键 / bpList 存储留给调用方。
// ===========================================================================

int parseBadPixels(const char *text, PixelsMap &pm)
{
    if (!text) {
        return 0;
    }

    std::vector<badPix> bp;
    char line[256];
    const char *p = text;

    // 与 fgets(line, sizeof(line), file) 等价的逐行读取：
    // 每行最多 255 字符，遇到 '\n' 立即结束并把 '\n' 留在缓冲区内。
    const auto nextLine = [&]() -> bool {
        if (*p == '\0') {
            return false;
        }
        size_t n = 0;
        while (n < sizeof(line) - 1 && *p != '\0') {
            line[n++] = *p;
            const bool isNL = (*p == '\n');
            ++p;
            if (isNL) {
                break;
            }
        }
        line[n] = '\0';
        return true;
    };

    if (nextLine()) {
        int x, y;
        int offset = 0;
        int numparms = std::sscanf(line, "%d %d", &x, &y);

        if (numparms == 1) { // only one number in first line means, that this
                             // is the offset.
            offset = x;
        } else if (numparms == 2) {
            bp.push_back(badPix(x + offset, y + offset));
        }

        while (nextLine()) {
            if (std::sscanf(line, "%d %d", &x, &y) == 2) {
                bp.push_back(badPix(x + offset, y + offset));
            }
        }
    }

    int numPixels = (int)bp.size();

    if (numPixels > 0) {
        for (std::vector<badPix>::const_iterator iter = bp.begin();
             iter != bp.end(); ++iter) {
            pm.set(iter->x, iter->y);
        }
    }

    return numPixels;
}

} // namespace

// ===========================================================================
// C ABI 入口
// ===========================================================================

extern "C" void *artalgo_pixelsmap_new(int W, int H)
{
    return new PixelsMap(W, H);
}

extern "C" void artalgo_pixelsmap_set(void *pm, int x, int y)
{
    if (pm) {
        ((PixelsMap *)pm)->set(x, y);
    }
}

extern "C" int artalgo_pixelsmap_get(void *pm, int x, int y)
{
    return pm ? (((PixelsMap *)pm)->get(x, y) ? 1 : 0) : 0;
}

extern "C" void artalgo_pixelsmap_delete(void *pm)
{
    delete (PixelsMap *)pm;
}

extern "C" int artalgo_parse_badpixels(const char *text, void *pm)
{
    if (!pm) {
        return 0;
    }
    return parseBadPixels(text, *(PixelsMap *)pm);
}

extern "C" int artalgo_interpolate_bad_bayer(float *raw_flat, int W, int H,
                                             unsigned filters, void *pm)
{
    if (!raw_flat || !pm) {
        return 0;
    }
    Plane<float> raw;
    raw.attach(raw_flat, W, H);
    return interpolateBadPixelsBayer(*(PixelsMap *)pm, raw, W, H, filters);
}

extern "C" int artalgo_interpolate_bad_ncolours(float *raw_flat, int W, int H,
                                                unsigned filters, int colors,
                                                void *pm)
{
    (void)filters; // NColours 插值不使用 FC
    if (!raw_flat || !pm || colors <= 0) {
        return 0;
    }
    Plane<float> raw;
    raw.attach(raw_flat, W * colors, H);
    return interpolateBadPixelsNColours(*(PixelsMap *)pm, raw, W, H, colors);
}

extern "C" int artalgo_interpolate_bad_xtrans(float *raw_flat, int W, int H,
                                              const unsigned char *xtrans6x6,
                                              void *pm)
{
    if (!raw_flat || !pm || !xtrans6x6) {
        return 0;
    }
    Plane<float> raw;
    raw.attach(raw_flat, W, H);
    return interpolateBadPixelsXtrans(*(PixelsMap *)pm, raw, W, H, xtrans6x6);
}

extern "C" int artalgo_find_hotdead(float *raw_flat, int W, int H,
                                    unsigned filters, float thresh,
                                    int find_hot, int find_dead, int is_xtrans,
                                    const unsigned char *xtrans6x6, void *pm)
{
    if (!raw_flat || !pm) {
        return 0;
    }
    Plane<float> raw;
    raw.attach(raw_flat, W, H);
    return findHotDeadPixels(*(PixelsMap *)pm, raw, W, H, filters, thresh,
                             find_hot != 0, find_dead != 0, is_xtrans != 0,
                             xtrans6x6);
}
