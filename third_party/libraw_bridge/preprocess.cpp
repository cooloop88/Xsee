// ART 1.26.11 两个 RAW 预处理算法逐行照搬（GPL-3.0+）。
//
// 来源文件与行号（ART-1.26.11）：
//   src/engine/green_equil_RT.cc:37-91   RawImageSource::green_equilibrate_global
//   src/engine/green_equil_RT.cc:94-286  RawImageSource::green_equilibrate
//   src/engine/cfa_linedn_RT.cc:42-362   RawImageSource::cfa_linedn（线降噪主体）
//   src/engine/cfa_linedn_RT.cc:423-546  RawImageSource::ddct8x8s（8x8 DCT/IDCT）
//   src/engine/rawimagesource.h:260-268  GreenEqulibrateThreshold
//   src/engine/rawimagesource.h:270-274  CFALineDenoiseRowBlender
//   src/engine/rt_math.h:32,97-100       MAXVAL / CLIP
//
// 版权（原文）：
//   Copyright (c) 2008-2010 Emil Martinec <ejmartin@uchicago.edu>
//   Copyright (c) 2017     Ingo Weyrich <heckflore67@gmx.de>
//   DCT 代码 Copyright(C) 1997 Takuya OOURA（可任意使用/修改/分发，保留原文）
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
//   - 不定义 _OPENMP / ART_SIMD，只保留标量路径；SIMD 段只是标量计算的等价
//     快速路径，删掉不改变任何计算结果。所有计算步骤一行未删。
//   - 去掉 plistener / settings / MyMutex / volatile progress 等框架依赖。
//   - array2D<float> 用本文件的 Plane<float>（row 指针数组）代替。
//   - 外部依赖全部参数化：
//       * green_equilibrate_global 的 border（ART 成员，Bayer 默认 4，
//         XTRANS=7，FOVEON=0）→ 参数 border。
//       * cfa_linedn 的 clip_pt = 0.8 * initialGain * 65535.0 中的
//         initialGain（ART 成员 double）→ 参数 initialGain。
//       * CFALineDenoiseRowBlender::operator()(row) → 参数 row_blend（长度 H
//         的浮点数组；nullptr 表示基类默认值 1.f）。
//   - 不按机型跳过任何算法：只要调用即完整执行，无 ST_BAYER / 尺寸 / 阈值
//     条件判断（这些上层判断在 rawimagesource.cc:2039-2116，已留在调用方）。
//   - 已知未纳入：PDAFGreenEqulibrateThreshold / PDAF 行混合器是
//     pdaflinesfilter.cc 中的派生类，需要 PDAF 像素坐标 tile 数据；其基类
//     operator() 语义由 thresh_norm / row_blend 完整参数化覆盖。

#include <algorithm>
#include <cmath>
#include <cstdint>
#include <vector>

namespace {

// ---- ART rt_math.h / rawimagesource.cc 中的通用小工具 ----
#define SQR(x) ((x) * (x))
#define FC(row, col) (filters >> ((((row) << 1 & 14) + ((col) & 1)) << 1) & 3)

constexpr int MAXVAL = 0xffff;

template <class T>
constexpr T LIM(const T &a, const T &lo, const T &hi)
{
    return a < lo ? lo : (a > hi ? hi : a);
}

template <typename T>
constexpr T CLIP(const T &a)
{
    return LIM(a, static_cast<T>(0), static_cast<T>(MAXVAL));
}

// 行连续的二维缓冲区，模拟 ART 的 array2D<float> 的 float** 访问方式。
// buf 为空时 row[i] 直接指向外部内存（C ABI 的 raw_flat），修改可写回。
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

// ---- rawimagesource.h:260-268 ----
// 基类版本：operator() 对任意 (row, column) 返回常数 thresh_。
struct GreenEqulibrateThreshold {
    explicit GreenEqulibrateThreshold(float t) : thresh_(t) {}
    float operator()(int row, int column) const
    {
        (void)row;
        (void)column;
        return thresh_;
    }
    const float thresh_;
};

// ===========================================================================
// green_equil_RT.cc:37-91 —— green_equilibrate_global（全局绿平衡）
// ===========================================================================
void green_equilibrate_global(Plane<float> &rawData, int W, int H,
                              unsigned filters, int border)
{
    // global correction
    int ng1 = 0, ng2 = 0;
    double avgg1 = 0., avgg2 = 0.;

    for (int i = border; i < H - border; i++) {
        double avgg = 0.;
        for (int j = border + ((FC(i, border) & 1) ^ 1); j < W - border;
             j += 2) {
            avgg += rawData[i][j];
        }

        int ng = (W - 2 * border + (FC(i, border) & 1)) / 2;

        if (i & 1) {
            avgg2 += avgg;
            ng2 += ng;
        } else {
            avgg1 += avgg;
            ng1 += ng;
        }
    }

    // Avoid division by zero
    if (ng1 == 0 || avgg1 == 0.0) {
        ng1 = 1;
        avgg1 = 1.0;
    }
    if (ng2 == 0 || avgg2 == 0.0) {
        ng2 = 1;
        avgg2 = 1.0;
    }

    double corrg1 = (avgg1 / ng1 + avgg2 / ng2) / 2.0 / (avgg1 / ng1);
    double corrg2 = (avgg1 / ng1 + avgg2 / ng2) / 2.0 / (avgg2 / ng2);

    for (int i = border; i < H - border; i++) {
        double corrg = (i & 1) ? corrg2 : corrg1;

        for (int j = border + ((FC(i, border) & 1) ^ 1); j < W - border;
             j += 2) {
            rawData[i][j] *= corrg;
        }
    }
}

// ===========================================================================
// green_equil_RT.cc:94-286 —— green_equilibrate（方向平均绿平衡，标量路径）
// ===========================================================================
void green_equilibrate(Plane<float> &rawData, int W, int H,
                       unsigned filters,
                       const GreenEqulibrateThreshold &thresh)
{
    // thresh = threshold for performing green equilibration; max percentage
    // difference of G1 vs G2 G1-G2 differences larger than this will be assumed
    // to be Nyquist texture, and left untouched

    int height = H, width = W;

    // local variables
    Plane<float> cfa(width / 2 + (width & 1), height);

    for (int i = 0; i < height; ++i) {
        int j = (FC(i, 0) & 1) ^ 1;
        for (; j < width; j += 2) {
            cfa[i][j >> 1] = rawData[i][j];
        }
    }

    constexpr float eps = 1.f; // tolerance to avoid dividing by zero

    // The green equilibration algorithm starts here
    // now smooth the cfa data

    for (int rr = 4; rr < height - 4; rr++) {
        int cc = 5 - (FC(rr, 2) & 1);

        for (; cc < width - 6; cc += 2) {
            // neighbour checking code from Manuel Llorens Garcia
            float o1_1 = cfa[rr - 1][(cc - 1) >> 1];
            float o1_2 = cfa[rr - 1][(cc + 1) >> 1];
            float o1_3 = cfa[rr + 1][(cc - 1) >> 1];
            float o1_4 = cfa[rr + 1][(cc + 1) >> 1];
            float o2_1 = cfa[rr - 2][cc >> 1];
            float o2_2 = cfa[rr + 2][cc >> 1];
            float o2_3 = cfa[rr][(cc - 2) >> 1];
            float o2_4 = cfa[rr][(cc + 2) >> 1];

            float d1 = (o1_1 + o1_2) + (o1_3 + o1_4);
            float d2 = (o2_1 + o2_2) + (o2_3 + o2_4);

            float c1 =
                (std::fabs(o1_1 - o1_2) + std::fabs(o1_1 - o1_3) +
                 std::fabs(o1_1 - o1_4) + std::fabs(o1_2 - o1_3) +
                 std::fabs(o1_3 - o1_4) + std::fabs(o1_2 - o1_4));
            float c2 =
                (std::fabs(o2_1 - o2_2) + std::fabs(o2_1 - o2_3) +
                 std::fabs(o2_1 - o2_4) + std::fabs(o2_2 - o2_3) +
                 std::fabs(o2_3 - o2_4) + std::fabs(o2_2 - o2_4));

            float tf = thresh(rr, cc);

            if (c1 + c2 < 6 * tf * std::fabs(d1 - d2)) {
                // pixel interpolation
                float gin = cfa[rr][cc >> 1];

                float gmp2p2 = gin - cfa[rr + 2][(cc + 2) >> 1];
                float gmm2m2 = gin - cfa[rr - 2][(cc - 2) >> 1];
                float gmm2p2 = gin - cfa[rr - 2][(cc + 2) >> 1];
                float gmp2m2 = gin - cfa[rr + 2][(cc - 2) >> 1];

                float gse = o1_4 + 0.5f * gmp2p2;
                float gnw = o1_1 + 0.5f * gmm2m2;
                float gne = o1_2 + 0.5f * gmm2p2;
                float gsw = o1_3 + 0.5f * gmp2m2;

                float wtse = 1.f / (eps + SQR(gmp2p2) +
                                    SQR(cfa[rr + 3][(cc + 3) >> 1] - o1_4));
                float wtnw = 1.f / (eps + SQR(gmm2m2) +
                                    SQR(cfa[rr - 3][(cc - 3) >> 1] - o1_1));
                float wtne = 1.f / (eps + SQR(gmm2p2) +
                                    SQR(cfa[rr - 3][(cc + 3) >> 1] - o1_2));
                float wtsw = 1.f / (eps + SQR(gmp2m2) +
                                    SQR(cfa[rr + 3][(cc - 3) >> 1] - o1_3));

                float ginterp =
                    (gse * wtse + gnw * wtnw + gne * wtne + gsw * wtsw) /
                    (wtse + wtnw + wtne + wtsw);

                if (ginterp - gin < tf * (ginterp + gin)) {
                    rawData[rr][cc] = 0.5f * (ginterp + gin);
                }
            }
        }
    }
}

// ===========================================================================
// cfa_linedn_RT.cc:410-546 —— 8x8 DCT / IDCT（OOURA，逐行照搬）
// ===========================================================================
#define C8_1R 0.49039264020161522456f
#define C8_1I 0.09754516100806413392f
#define C8_2R 0.46193976625564337806f
#define C8_2I 0.19134171618254488586f
#define C8_3R 0.41573480615127261854f
#define C8_3I 0.27778511650980111237f
#define C8_4R 0.35355339059327376220f
#define W8_4R 0.70710678118654752440f

void ddct8x8s(int isgn, float a[8][8])
{
    int j;
    float x0r, x0i, x1r, x1i, x2r, x2i, x3r, x3i;
    float xr, xi;

    if (isgn < 0) {
        for (j = 0; j <= 7; j++) {
            x0r = a[0][j] + a[7][j];
            x1r = a[0][j] - a[7][j];
            x0i = a[2][j] + a[5][j];
            x1i = a[2][j] - a[5][j];
            x2r = a[4][j] + a[3][j];
            x3r = a[4][j] - a[3][j];
            x2i = a[6][j] + a[1][j];
            x3i = a[6][j] - a[1][j];
            xr = x0r + x2r;
            xi = x0i + x2i;
            a[0][j] = C8_4R * (xr + xi);
            a[4][j] = C8_4R * (xr - xi);
            xr = x0r - x2r;
            xi = x0i - x2i;
            a[2][j] = C8_2R * xr - C8_2I * xi;
            a[6][j] = C8_2R * xi + C8_2I * xr;
            xr = W8_4R * (x1i - x3i);
            x1i = W8_4R * (x1i + x3i);
            x3i = x1i - x3r;
            x1i += x3r;
            x3r = x1r - xr;
            x1r += xr;
            a[1][j] = C8_1R * x1r - C8_1I * x1i;
            a[7][j] = C8_1R * x1i + C8_1I * x1r;
            a[3][j] = C8_3R * x3r - C8_3I * x3i;
            a[5][j] = C8_3R * x3i + C8_3I * x3r;
        }

        for (j = 0; j <= 7; j++) {
            x0r = a[j][0] + a[j][7];
            x1r = a[j][0] - a[j][7];
            x0i = a[j][2] + a[j][5];
            x1i = a[j][2] - a[j][5];
            x2r = a[j][4] + a[j][3];
            x3r = a[j][4] - a[j][3];
            x2i = a[j][6] + a[j][1];
            x3i = a[j][6] - a[j][1];
            xr = x0r + x2r;
            xi = x0i + x2i;
            a[j][0] = C8_4R * (xr + xi);
            a[j][4] = C8_4R * (xr - xi);
            xr = x0r - x2r;
            xi = x0i - x2i;
            a[j][2] = C8_2R * xr - C8_2I * xi;
            a[j][6] = C8_2R * xi + C8_2I * xr;
            xr = W8_4R * (x1i - x3i);
            x1i = W8_4R * (x1i + x3i);
            x3i = x1i - x3r;
            x1i += x3r;
            x3r = x1r - xr;
            x1r += xr;
            a[j][1] = C8_1R * x1r - C8_1I * x1i;
            a[j][7] = C8_1R * x1i + C8_1I * x1r;
            a[j][3] = C8_3R * x3r - C8_3I * x3i;
            a[j][5] = C8_3R * x3i + C8_3I * x3r;
        }
    } else {
        for (j = 0; j <= 7; j++) {
            x1r = C8_1R * a[1][j] + C8_1I * a[7][j];
            x1i = C8_1R * a[7][j] - C8_1I * a[1][j];
            x3r = C8_3R * a[3][j] + C8_3I * a[5][j];
            x3i = C8_3R * a[5][j] - C8_3I * a[3][j];
            xr = x1r - x3r;
            xi = x1i + x3i;
            x1r += x3r;
            x3i -= x1i;
            x1i = W8_4R * (xr + xi);
            x3r = W8_4R * (xr - xi);
            xr = C8_2R * a[2][j] + C8_2I * a[6][j];
            xi = C8_2R * a[6][j] - C8_2I * a[2][j];
            x0r = C8_4R * (a[0][j] + a[4][j]);
            x0i = C8_4R * (a[0][j] - a[4][j]);
            x2r = x0r - xr;
            x2i = x0i - xi;
            x0r += xr;
            x0i += xi;
            a[0][j] = x0r + x1r;
            a[7][j] = x0r - x1r;
            a[2][j] = x0i + x1i;
            a[5][j] = x0i - x1i;
            a[4][j] = x2r - x3i;
            a[3][j] = x2r + x3i;
            a[6][j] = x2i - x3r;
            a[1][j] = x2i + x3r;
        }

        for (j = 0; j <= 7; j++) {
            x1r = C8_1R * a[j][1] + C8_1I * a[j][7];
            x1i = C8_1R * a[j][7] - C8_1I * a[j][1];
            x3r = C8_3R * a[j][3] + C8_3I * a[j][5];
            x3i = C8_3R * a[j][5] - C8_3I * a[j][3];
            xr = x1r - x3r;
            xi = x1i + x3i;
            x1r += x3r;
            x3i -= x1i;
            x1i = W8_4R * (xr + xi);
            x3r = W8_4R * (xr - xi);
            xr = C8_2R * a[j][2] + C8_2I * a[j][6];
            xi = C8_2R * a[j][6] - C8_2I * a[j][2];
            x0r = C8_4R * (a[j][0] + a[j][4]);
            x0i = C8_4R * (a[j][0] - a[j][4]);
            x2r = x0r - xr;
            x2i = x0i - xi;
            x0r += xr;
            x0i += xi;
            a[j][0] = x0r + x1r;
            a[j][7] = x0r - x1r;
            a[j][2] = x0i + x1i;
            a[j][5] = x0i - x1i;
            a[j][4] = x2r - x3i;
            a[j][3] = x2r + x3i;
            a[j][6] = x2i - x3r;
            a[j][1] = x2i + x3r;
        }
    }
}

// ===========================================================================
// cfa_linedn_RT.cc:42-362 —— cfa_linedn（线降噪主体，逐行照搬）
// ===========================================================================
#define TS 224 // Tile size of 224 instead of 512 speeds up processing

void cfa_linedn(Plane<float> &rawData, int W, int H,
                float noise, bool horizontal, bool vertical,
                double initialGain, const float *row_blend)
{
    // local variables
    int height = H, width = W;

    const float clip_pt = 0.8 * initialGain * 65535.0;

    const float eps = 1e-5; // tolerance to avoid dividing by zero

    const float gauss[5] = {0.20416368871516755, 0.18017382291138087,
                            0.1238315368057753, 0.0662822452863612,
                            0.02763055063889883};
    const float rolloff[8] = {0,        0.135335, 0.249352, 0.411112,
                              0.606531, 0.800737, 0.945959, 1};
    const float window[8] = {0, .25, .75, 1, 1, .75, .25, 0};

    float noisevar =
        SQR(3 * noise * 65535); // _noise_ (as a fraction of saturation) is
                                // input to the algorithm
    float noisevarm4 = 4.0f * noisevar;

    // std::vector<float> 代替 malloc；定义域内每个被读取的元素都先被写入。
    std::vector<float> RawDataTmp((size_t)width * (size_t)height, 0.f);

    // allocate memory and assure the arrays don't have same 64 byte
    // boundary to avoid L1 conflict misses
    std::vector<float> cfain_buf((size_t)3 * TS * TS + (size_t)2 * 16, 0.f);
    float *cfain = cfain_buf.data();
    float *cfadiff = cfain + (1 * TS * TS) + 1 * 16;
    float *cfadn = cfain + (2 * TS * TS) + 2 * 16;
    float cfablur[TS];

    float linehvar[4], linevvar[4], noisefactor[4][8][2], coeffsq;
    float dctblock[4][8][8];

    for (int i = 0; i < height; i++)
        for (int j = 0; j < width; j++) {
            RawDataTmp[i * width + j] = rawData[i][j];
        }

    // Main algorithm: Tile loop
    for (int top = 0; top < height - 16; top += TS - 32)
        for (int left = 0; left < width - 16; left += TS - 32) {

            int bottom = std::min(top + TS, height);
            int right = std::min(left + TS, width);
            int numrows = bottom - top;
            int numcols = right - left;
            int indx1;

            // load CFA data; data should be in linear gamma space, before
            // white balance multipliers are applied
            for (int rr = top; rr < top + numrows; rr++)
                for (int cc = left, indx = (rr - top) * TS;
                     cc < left + numcols; cc++, indx++) {
                    cfain[indx] = rawData[rr][cc];
                }

            // pad the block to a multiple of 16 on both sides

            if (numcols < TS) {
                indx1 = numcols % 16;

                for (int i = 0; i < (16 - indx1); i++)
                    for (int rr = 0; rr < numrows; rr++) {
                        cfain[(rr)*TS + numcols + i] =
                            cfain[(rr)*TS + numcols - i - 1];
                    }

                numcols += 16 - indx1;
            }

            if (numrows < TS) {
                indx1 = numrows % 16;

                for (int i = 0; i < (16 - indx1); i++)
                    for (int cc = 0; cc < numcols; cc++) {
                        cfain[(numrows + i) * TS + cc] =
                            cfain[(numrows - i - 1) * TS + cc];
                    }

                numrows += 16 - indx1;
            }

            // The cleaning algorithm starts here

            // gaussian blur of CFA data
            for (int rr = 8; rr < numrows - 8; rr++) {
                for (int indx = rr * TS, indxb = 0;
                     indx < rr * TS + numcols; indx++, indxb++) {
                    cfablur[indxb] = gauss[0] * cfain[indx];

                    for (int i = 1; i < 5; i++) {
                        cfablur[indxb] +=
                            gauss[i] * (cfain[indx - (2 * i) * TS] +
                                        cfain[indx + (2 * i) * TS]);
                    }
                }

                for (int indx = rr * TS + 8, indxb = 8;
                     indx < rr * TS + numcols - 8; indx++, indxb++) {
                    cfadn[indx] = gauss[0] * cfablur[indxb];

                    for (int i = 1; i < 5; i++) {
                        cfadn[indx] += gauss[i] * (cfablur[indxb - 2 * i] +
                                                   cfablur[indxb + 2 * i]);
                    }

                    cfadiff[indx] =
                        cfain[indx] - cfadn[indx]; // hipass cfa data
                }
            }

            // begin block DCT
            for (int rr = 8; rr < numrows - 22;
                 rr += 8) // (rr,cc) shift by 8 to overlap blocks
                for (int cc = 8; cc < numcols - 22; cc += 8) {
                    for (int ey = 0; ey < 2;
                         ey++) // (ex,ey) specify RGGB subarray
                        for (int ex = 0; ex < 2; ex++) {
                            // grab an 8x8 block of a given RGGB channel
                            for (int i = 0; i < 8; i++)
                                for (int j = 0; j < 8; j++) {
                                    dctblock[2 * ey + ex][i][j] =
                                        cfadiff[(rr + 2 * i + ey) * TS +
                                                cc + 2 * j + ex];
                                }

                            ddct8x8s(-1,
                                     dctblock[2 * ey + ex]); // forward DCT
                        }

                    for (int ey = 0; ey < 2;
                         ey++) // (ex,ey) specify RGGB subarray
                        for (int ex = 0; ex < 2; ex++) {
                            linehvar[2 * ey + ex] = linevvar[2 * ey + ex] =
                                0;

                            for (int i = 4; i < 8; i++) {
                                linehvar[2 * ey + ex] +=
                                    SQR(dctblock[2 * ey + ex][0][i]);
                                linevvar[2 * ey + ex] +=
                                    SQR(dctblock[2 * ey + ex][i][0]);
                            }

                            // Wiener filter for line denoising; roll off
                            // low frequencies
                            for (int i = 1; i < 8; i++) {
                                coeffsq = SQR(dctblock[2 * ey + ex][i]
                                                      [0]); // vertical
                                noisefactor[2 * ey + ex][i][0] =
                                    coeffsq /
                                    (coeffsq + rolloff[i] * noisevar + eps);
                                coeffsq = SQR(dctblock[2 * ey + ex][0]
                                                      [i]); // horizontal
                                noisefactor[2 * ey + ex][i][1] =
                                    coeffsq /
                                    (coeffsq + rolloff[i] * noisevar + eps);
                                // noisefactor labels are [RGGB
                                // subarray][row/col position][0=vert,1=hor]
                            }
                        }

                    // horizontal lines
                    if (horizontal &&
                        noisevarm4 > (linehvar[0] +
                                      linehvar[1])) { // horizontal lines
                        for (int i = 1; i < 8; i++) {
                            dctblock[0][0][i] *=
                                0.5f *
                                (noisefactor[0][i][1] +
                                 noisefactor[1][i]
                                           [1]); // or should we use MIN???
                            dctblock[1][0][i] *=
                                0.5f *
                                (noisefactor[0][i][1] +
                                 noisefactor[1][i]
                                           [1]); // or should we use MIN???
                        }
                    }

                    if (horizontal &&
                        noisevarm4 > (linehvar[2] +
                                      linehvar[3])) { // horizontal lines
                        for (int i = 1; i < 8; i++) {
                            dctblock[2][0][i] *=
                                0.5f *
                                (noisefactor[2][i][1] +
                                 noisefactor[3][i]
                                           [1]); // or should we use MIN???
                            dctblock[3][0][i] *=
                                0.5f *
                                (noisefactor[2][i][1] +
                                 noisefactor[3][i]
                                           [1]); // or should we use MIN???
                        }
                    }

                    // vertical lines
                    if (vertical &&
                        noisevarm4 >
                            (linevvar[0] + linevvar[2])) { // vertical lines
                        for (int i = 1; i < 8; i++) {
                            dctblock[0][i][0] *=
                                0.5f *
                                (noisefactor[0][i][0] +
                                 noisefactor[2][i]
                                           [0]); // or should we use MIN???
                            dctblock[2][i][0] *=
                                0.5f *
                                (noisefactor[0][i][0] +
                                 noisefactor[2][i]
                                           [0]); // or should we use MIN???
                        }
                    }

                    if (vertical &&
                        noisevarm4 >
                            (linevvar[1] + linevvar[3])) { // vertical lines
                        for (int i = 1; i < 8; i++) {
                            dctblock[1][i][0] *=
                                0.5f *
                                (noisefactor[1][i][0] +
                                 noisefactor[3][i]
                                           [0]); // or should we use MIN???
                            dctblock[3][i][0] *=
                                0.5f *
                                (noisefactor[1][i][0] +
                                 noisefactor[3][i]
                                           [0]); // or should we use MIN???
                        }
                    }

                    for (int ey = 0; ey < 2;
                         ey++) // (ex,ey) specify RGGB subarray
                        for (int ex = 0; ex < 2; ex++) {
                            ddct8x8s(1,
                                     dctblock[2 * ey + ex]); // inverse DCT

                            // multiply by window fn and add to output
                            // (cfadn)
                            for (int i = 0; i < 8; i++)
                                for (int j = 0; j < 8; j++) {
                                    cfadn[(rr + 2 * i + ey) * TS + cc +
                                          2 * j + ex] +=
                                        window[i] * window[j] *
                                        dctblock[2 * ey + ex][i][j];
                                }
                        }
                }

            // %%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%
            // copy smoothed results to temporary buffer
            for (int rr = 16; rr < numrows - 16; rr++) {
                int row = rr + top;

                for (int col = 16 + left, indx = rr * TS + 16;
                     indx < rr * TS + numcols - 16; indx++, col++) {
                    if (rawData[row][col] < clip_pt &&
                        cfadn[indx] < clip_pt) {
                        RawDataTmp[row * width + col] = CLIP(cfadn[indx]);
                    }
                }
            }
        }

    // copy temporary buffer back to image matrix
    for (int i = 0; i < height; i++) {
        float f = row_blend ? row_blend[i] : 1.f;
        if (f > 0.f) {
            float f2 = 1.f - f;
            for (int j = 0; j < width; j++) {
                rawData[i][j] =
                    f * RawDataTmp[i * width + j] + f2 * rawData[i][j];
            }
        }
    }
}
#undef TS

} // namespace

// ===========================================================================
// C ABI 入口（raw_flat 为 W*H 行主序 CFA，0..65535 域，原地修改写回）
// ===========================================================================

// green_equilibrate_global 的 border 来自 RawImageSource 成员（Bayer=4,
// XTRANS=7, FOVEON=0）；为完整参数化而暴露为入参。
extern "C" void artalgo_green_equilibrate_global(float *raw_flat, int W, int H,
                                                 unsigned filters, int border)
{
    if (!raw_flat || W <= 0 || H <= 0) {
        return;
    }
    Plane<float> raw;
    raw.attach(raw_flat, W, H);
    green_equilibrate_global(raw, W, H, filters, border);
}

// thresh_norm 即 ART 的 0.01 * raw.bayersensor.greenthresh，
// 对应 GreenEqulibrateThreshold::operator() 的常数返回值。
extern "C" void artalgo_green_equilibrate(float *raw_flat, int W, int H,
                                          unsigned filters, float thresh_norm)
{
    if (!raw_flat || W <= 0 || H <= 0) {
        return;
    }
    Plane<float> raw;
    raw.attach(raw_flat, W, H);
    GreenEqulibrateThreshold thresh(thresh_norm);
    green_equilibrate(raw, W, H, filters, thresh);
}

// direction 使用 ART 的 LineNoiseDirection 位值：
//   1=HORIZONTAL, 2=VERTICAL, 3=BOTH, 5=PDAF_LINES（=1|4，仅水平）。
// horizontal = direction & 1, vertical = direction & 2，与
// rawimagesource.cc:2111-2114 完全一致。
// strength 即 cfa_linedn 的 noise 入参；调用方应按 ART 传入
// 0.00002 * raw.bayersensor.linenoise。
// initialGain 即 RawImageSource::initialGain（double），用于
// clip_pt = 0.8 * initialGain * 65535.0。
// row_blend 为长度 H 的每行混合系数（CFALineDenoiseRowBlender），
// nullptr 表示基类默认值 1.f（全量替换）。
// filters 在 ART 的 cfa_linedn 中未被使用，保留以对齐示例 ABI。
extern "C" void artalgo_line_denoise(float *raw_flat, int W, int H,
                                     unsigned filters, float strength,
                                     int direction, double initialGain,
                                     const float *row_blend)
{
    (void)filters;
    if (!raw_flat || W <= 0 || H <= 0) {
        return;
    }
    Plane<float> raw;
    raw.attach(raw_flat, W, H);
    const bool horizontal = (direction & 1) != 0;
    const bool vertical = (direction & 2) != 0;
    cfa_linedn(raw, W, H, strength, horizontal, vertical, initialGain,
               row_blend);
}
