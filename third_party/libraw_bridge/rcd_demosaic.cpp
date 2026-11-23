// ART 1.26.11 rcd_demosaic.cc 逐行照搬（GPL-3.0，Luis Sanz Rodriguez / Ingo Weyrich / Alberto Griggio）。
// 去掉 OpenMP/Glib/StopWatch/ProgressListener 依赖，用自包含 buffer。
// 输入：rawData（0..65535 域的 CFA float，W×H），cfarray[2][2]（ART FC 宏解出的颜色索引）
// 输出：red/green/blue（0..65535 域的 float，W×H），与 ART RawImageSource::rcd_demosaic 一致。
#include <algorithm>
#include <cmath>
#include <cstring>
#include <vector>

namespace {

template <typename T> constexpr T SQR(T x) { return x * x; }
template <typename T> constexpr T LIM01(const T &a) { return std::max(T(0), std::min(a, T(1))); }
template <typename T> constexpr T intp(T a, T b, T c) { return a * b + (T(1) - a) * c; }

inline unsigned fc(const unsigned int cfa[2][2], int r, int c)
{
    return cfa[r & 1][c & 1];
}

// ART rcd_demosaic_cpu (lines 58-525), with array2D<float> -> flat float* + [r*W+c].
void rcd_demosaic_cpu(int W, int H, const unsigned int cfarray[2][2],
                      const float *rawData, float *red, float *green, float *blue,
                      int tileSize, int tileBorder)
{
    constexpr size_t chunkSize = 2;
    const int rcdBorder = tileBorder;
    const int tileSizeN = tileSize - 2 * tileBorder;
    const int numTh = H / tileSizeN + ((H % tileSizeN) ? 1 : 0);
    const int numTw = W / tileSizeN + ((W % tileSizeN) ? 1 : 0);
    const int w1 = tileSize, w2 = 2 * tileSize, w3 = 3 * tileSize, w4 = 4 * tileSize;
    constexpr float eps = 1e-5f;
    constexpr float epssq = 1e-10f;
    constexpr float scale = 65536.f;

    // tile 间完全独立（每 tile 自带缓冲；输出写入按 border 所有权互不相交）
    // ——天然并行单元。原版整图共享一套缓冲 + 逐 tile memset，并行化后改
    // 每线程逐 tile 分配（分配占比可忽略）。
    const int numTiles = numTh * numTw;
#ifdef _OPENMP
#pragma omp parallel for schedule(dynamic)
#endif
    for (int tileIdx = 0; tileIdx < numTiles; ++tileIdx) {
        const int tr = tileIdx / numTw;
        const int tc = tileIdx % numTw;
        float *const cfa = (float *)calloc(tileSize * tileSize, sizeof *cfa);
        float *rgbStore[3] = {
            (float *)malloc((size_t)tileSize * tileSize * sizeof(float)),
            (float *)malloc((size_t)tileSize * tileSize * sizeof(float)),
            (float *)malloc((size_t)tileSize * tileSize * sizeof(float))};
        float *const *const rgb = rgbStore;
        float *const VH_Dir = (float *)calloc(tileSize * tileSize, sizeof *VH_Dir);
        float *const PQ_Dir = (float *)calloc(tileSize * tileSize / 2, sizeof *PQ_Dir);
        float *const lpf = PQ_Dir;
        float *const P_CDiff_Hpf = (float *)calloc(tileSize * tileSize / 2, sizeof *P_CDiff_Hpf);
        float *const Q_CDiff_Hpf = (float *)calloc(tileSize * tileSize / 2, sizeof *Q_CDiff_Hpf);
        float *const bufferVFlat = (float *)malloc(3 * (size_t)(tileSize - 8) * sizeof(float));
        float *const bufferH = (float *)malloc((size_t)(tileSize - 6) * sizeof(float));

        {
                const int rowStart = tr * tileSizeN;
                const int rowEnd = std::min(rowStart + tileSize, H);
                if (rowStart + tileBorder == rowEnd - tileBorder) continue;
                const int colStart = tc * tileSizeN;
                const int colEnd = std::min(colStart + tileSize, W);
                if (colStart + tileBorder == colEnd - tileBorder) continue;

                const int tileRows = std::min(rowEnd - rowStart, tileSize);
                const int tilecols = std::min(colEnd - colStart, tileSize);

                for (int c = 0; c < 3; ++c)
                    std::memset(rgb[c], 0, (size_t)tileSize * tileSize * sizeof(float));
                std::memset(VH_Dir, 0, (size_t)tileSize * tileSize * sizeof(float));

                for (int row = rowStart; row < rowEnd; row++) {
                    const int c0 = fc(cfarray, row, colStart);
                    const int c1 = fc(cfarray, row, colStart + 1);
                    for (int col = colStart, indx = (row - rowStart) * tileSize;
                         col < colEnd; ++col, ++indx) {
                        cfa[indx] = rgb[c0][indx] = rgb[c1][indx] =
                            LIM01(rawData[(size_t)row * W + col] / scale);
                    }
                }

                float *const bV0 = bufferVFlat;
                float *const bV1 = bufferVFlat + (tileSize - 8);
                float *const bV2 = bufferVFlat + 2 * (tileSize - 8);
                for (int row = 3; row < std::min(tileRows - 3, 5); ++row) {
                    float *const rowbuf = row == 3 ? bV0 : (row == 4 ? bV1 : bV2);
                    for (int col = 4, indx = row * tileSize + col;
                         col < tilecols - 4; ++col, ++indx) {
                        rowbuf[col - 4] =
                            SQR((cfa[indx - w3] - cfa[indx - w1] - cfa[indx + w1] + cfa[indx + w3]) -
                                3.f * (cfa[indx - w2] + cfa[indx + w2]) + 6.f * cfa[indx]);
                    }
                }
                float *V0 = bV0;
                float *V1 = bV1;
                float *V2 = bV2;
                for (int row = 4; row < tileRows - 4; ++row) {
                    for (int col = 3, indx = row * tileSize + col;
                         col < tilecols - 3; ++col, ++indx) {
                        bufferH[col - 3] =
                            SQR((cfa[indx - 3] - cfa[indx - 1] - cfa[indx + 1] + cfa[indx + 3]) -
                                3.f * (cfa[indx - 2] + cfa[indx + 2]) + 6.f * cfa[indx]);
                    }
                    for (int col = 4, indx = (row + 1) * tileSize + col;
                         col < tilecols - 4; ++col, ++indx) {
                        V2[col - 4] =
                            SQR((cfa[indx - w3] - cfa[indx - w1] - cfa[indx + w1] + cfa[indx + w3]) -
                                3.f * (cfa[indx - w2] + cfa[indx + w2]) + 6.f * cfa[indx]);
                    }
                    for (int col = 4, indx = row * tileSize + col;
                         col < tilecols - 4; ++col, ++indx) {
                        float V_Stat = std::max(epssq, V0[col - 4] + V1[col - 4] + V2[col - 4]);
                        float H_Stat = std::max(epssq, bufferH[col - 4] + bufferH[col - 3] + bufferH[col - 2]);
                        VH_Dir[indx] = V_Stat / (V_Stat + H_Stat);
                    }
                    std::swap(V0, V2);
                    std::swap(V0, V1);
                }

                for (int row = 2; row < tileRows - 2; ++row) {
                    for (int col = 2 + (fc(cfarray, row, 0) & 1),
                             indx = row * tileSize + col, lpindx = indx / 2;
                         col < tilecols - 2; col += 2, indx += 2, ++lpindx) {
                        lpf[lpindx] =
                            cfa[indx] +
                            0.5f * (cfa[indx - w1] + cfa[indx + w1] + cfa[indx - 1] + cfa[indx + 1]) +
                            0.25f * (cfa[indx - w1 - 1] + cfa[indx - w1 + 1] + cfa[indx + w1 - 1] + cfa[indx + w1 + 1]);
                    }
                }

                for (int row = 4; row < tileRows - 4; ++row) {
                    for (int col = 4 + (fc(cfarray, row, 0) & 1),
                             indx = row * tileSize + col, lpindx = indx / 2;
                         col < tilecols - 4; col += 2, indx += 2, ++lpindx) {
                        const float cfai = cfa[indx];
                        const float N_Grad = eps +
                            (std::fabs(cfa[indx - w1] - cfa[indx + w1]) + std::fabs(cfai - cfa[indx - w2])) +
                            (std::fabs(cfa[indx - w1] - cfa[indx - w3]) + std::fabs(cfa[indx - w2] - cfa[indx - w4]));
                        const float S_Grad = eps +
                            (std::fabs(cfa[indx - w1] - cfa[indx + w1]) + std::fabs(cfai - cfa[indx + w2])) +
                            (std::fabs(cfa[indx + w1] - cfa[indx + w3]) + std::fabs(cfa[indx + w2] - cfa[indx + w4]));
                        const float W_Grad = eps +
                            (std::fabs(cfa[indx - 1] - cfa[indx + 1]) + std::fabs(cfai - cfa[indx - 2])) +
                            (std::fabs(cfa[indx - 1] - cfa[indx - 3]) + std::fabs(cfa[indx - 2] - cfa[indx - 4]));
                        const float E_Grad = eps +
                            (std::fabs(cfa[indx - 1] - cfa[indx + 1]) + std::fabs(cfai - cfa[indx + 2])) +
                            (std::fabs(cfa[indx + 1] - cfa[indx + 3]) + std::fabs(cfa[indx + 2] - cfa[indx + 4]));
                        const float lpfi = lpf[lpindx];
                        const float N_Est = cfa[indx - w1] * (lpfi + lpfi) / (eps + lpfi + lpf[lpindx - w1]);
                        const float S_Est = cfa[indx + w1] * (lpfi + lpfi) / (eps + lpfi + lpf[lpindx + w1]);
                        const float W_Est = cfa[indx - 1] * (lpfi + lpfi) / (eps + lpfi + lpf[lpindx - 1]);
                        const float E_Est = cfa[indx + 1] * (lpfi + lpfi) / (eps + lpfi + lpf[lpindx + 1]);
                        const float V_Est = (S_Grad * N_Est + N_Grad * S_Est) / (N_Grad + S_Grad);
                        const float H_Est = (W_Grad * E_Est + E_Grad * W_Est) / (E_Grad + W_Grad);
                        const float VH_Central_Value = VH_Dir[indx];
                        const float VH_Neighbourhood_Value =
                            0.25f * ((VH_Dir[indx - w1 - 1] + VH_Dir[indx - w1 + 1]) +
                                     (VH_Dir[indx + w1 - 1] + VH_Dir[indx + w1 + 1]));
                        const float VH_Disc =
                            std::fabs(0.5f - VH_Central_Value) < std::fabs(0.5f - VH_Neighbourhood_Value)
                                ? VH_Neighbourhood_Value : VH_Central_Value;
                        rgb[1][indx] = intp(VH_Disc, H_Est, V_Est);
                    }
                }

                for (int row = 3; row < tileRows - 3; ++row) {
                    for (int col = 3, indx = row * tileSize + col, indx2 = indx / 2;
                         col < tilecols - 3; col += 2, indx += 2, indx2++) {
                        P_CDiff_Hpf[indx2] = SQR(
                            (cfa[indx - w3 - 3] - cfa[indx - w1 - 1] - cfa[indx + w1 + 1] + cfa[indx + w3 + 3]) -
                            3.f * (cfa[indx - w2 - 2] + cfa[indx + w2 + 2]) + 6.f * cfa[indx]);
                        Q_CDiff_Hpf[indx2] = SQR(
                            (cfa[indx - w3 + 3] - cfa[indx - w1 + 1] - cfa[indx + w1 - 1] + cfa[indx + w3 - 3]) -
                            3.f * (cfa[indx - w2 + 2] + cfa[indx + w2 - 2]) + 6.f * cfa[indx]);
                    }
                }
                for (int row = 4; row < tileRows - 4; ++row) {
                    for (int col = 4 + (fc(cfarray, row, 0) & 1),
                             indx = row * tileSize + col, indx2 = indx / 2,
                             indx3 = (indx - w1 - 1) / 2, indx4 = (indx + w1 - 1) / 2;
                         col < tilecols - 4; col += 2, indx += 2, indx2++, indx3++, indx4++) {
                        float P_Stat = std::max(epssq, P_CDiff_Hpf[indx3] + P_CDiff_Hpf[indx2] + P_CDiff_Hpf[indx4 + 1]);
                        float Q_Stat = std::max(epssq, Q_CDiff_Hpf[indx3 + 1] + Q_CDiff_Hpf[indx2] + Q_CDiff_Hpf[indx4]);
                        PQ_Dir[indx2] = P_Stat / (P_Stat + Q_Stat);
                    }
                }
                for (int row = 4; row < tileRows - 4; ++row) {
                    for (int col = 4 + (fc(cfarray, row, 0) & 1),
                             indx = row * tileSize + col, c = 2 - fc(cfarray, row, col), pqindx = indx / 2,
                             pqindx2 = (indx - w1 - 1) / 2, pqindx3 = (indx + w1 - 1) / 2;
                         col < tilecols - 4; col += 2, indx += 2, ++pqindx, ++pqindx2, ++pqindx3) {
                        float PQ_Central_Value = PQ_Dir[pqindx];
                        float PQ_Neighbourhood_Value =
                            0.25f * (PQ_Dir[pqindx2] + PQ_Dir[pqindx2 + 1] + PQ_Dir[pqindx3] + PQ_Dir[pqindx3 + 1]);
                        float PQ_Disc =
                            (std::fabs(0.5f - PQ_Central_Value) < std::fabs(0.5f - PQ_Neighbourhood_Value))
                                ? PQ_Neighbourhood_Value : PQ_Central_Value;
                        float NW_Grad = eps +
                            std::fabs(rgb[c][indx - w1 - 1] - rgb[c][indx + w1 + 1]) +
                            std::fabs(rgb[c][indx - w1 - 1] - rgb[c][indx - w3 - 3]) +
                            std::fabs(rgb[1][indx] - rgb[1][indx - w2 - 2]);
                        float NE_Grad = eps +
                            std::fabs(rgb[c][indx - w1 + 1] - rgb[c][indx + w1 - 1]) +
                            std::fabs(rgb[c][indx - w1 + 1] - rgb[c][indx - w3 + 3]) +
                            std::fabs(rgb[1][indx] - rgb[1][indx - w2 + 2]);
                        float SW_Grad = eps +
                            std::fabs(rgb[c][indx - w1 + 1] - rgb[c][indx + w1 - 1]) +
                            std::fabs(rgb[c][indx + w1 - 1] - rgb[c][indx + w3 - 3]) +
                            std::fabs(rgb[1][indx] - rgb[1][indx + w2 - 2]);
                        float SE_Grad = eps +
                            std::fabs(rgb[c][indx - w1 - 1] - rgb[c][indx + w1 + 1]) +
                            std::fabs(rgb[c][indx + w1 + 1] - rgb[c][indx + w3 + 3]) +
                            std::fabs(rgb[1][indx] - rgb[1][indx + w2 + 2]);
                        float NW_Est = rgb[c][indx - w1 - 1] - rgb[1][indx - w1 - 1];
                        float NE_Est = rgb[c][indx - w1 + 1] - rgb[1][indx - w1 + 1];
                        float SW_Est = rgb[c][indx + w1 - 1] - rgb[1][indx + w1 - 1];
                        float SE_Est = rgb[c][indx + w1 + 1] - rgb[1][indx + w1 + 1];
                        float P_Est = (NW_Grad * SE_Est + SE_Grad * NW_Est) / (NW_Grad + SE_Grad);
                        float Q_Est = (NE_Grad * SW_Est + SW_Grad * NE_Est) / (NE_Grad + SW_Grad);
                        rgb[c][indx] = rgb[1][indx] + intp(PQ_Disc, Q_Est, P_Est);
                    }
                }
                for (int row = 4; row < tileRows - 4; ++row) {
                    for (int col = 4 + (fc(cfarray, row, 1) & 1),
                             indx = row * tileSize + col;
                         col < tilecols - 4; col += 2, indx += 2) {
                        float VH_Central_Value = VH_Dir[indx];
                        float VH_Neighbourhood_Value =
                            0.25f * ((VH_Dir[indx - w1 - 1] + VH_Dir[indx - w1 + 1]) +
                                     (VH_Dir[indx + w1 - 1] + VH_Dir[indx + w1 + 1]));
                        float VH_Disc =
                            (std::fabs(0.5f - VH_Central_Value) < std::fabs(0.5f - VH_Neighbourhood_Value))
                                ? VH_Neighbourhood_Value : VH_Central_Value;
                        float rgb1 = rgb[1][indx];
                        float N1 = eps + std::fabs(rgb1 - rgb[1][indx - w2]);
                        float S1 = eps + std::fabs(rgb1 - rgb[1][indx + w2]);
                        float W1 = eps + std::fabs(rgb1 - rgb[1][indx - 2]);
                        float E1 = eps + std::fabs(rgb1 - rgb[1][indx + 2]);
                        float rgb1mw1 = rgb[1][indx - w1];
                        float rgb1pw1 = rgb[1][indx + w1];
                        float rgb1m1 = rgb[1][indx - 1];
                        float rgb1p1 = rgb[1][indx + 1];
                        for (int c = 0; c <= 2; c += 2) {
                            float SNabs = std::fabs(rgb[c][indx - w1] - rgb[c][indx + w1]);
                            float EWabs = std::fabs(rgb[c][indx - 1] - rgb[c][indx + 1]);
                            float N_Grad = N1 + SNabs + std::fabs(rgb[c][indx - w1] - rgb[c][indx - w3]);
                            float S_Grad = S1 + SNabs + std::fabs(rgb[c][indx + w1] - rgb[c][indx + w3]);
                            float W_Grad = W1 + EWabs + std::fabs(rgb[c][indx - 1] - rgb[c][indx - 3]);
                            float E_Grad = E1 + EWabs + std::fabs(rgb[c][indx + 1] - rgb[c][indx + 3]);
                            float N_Est = rgb[c][indx - w1] - rgb1mw1;
                            float S_Est = rgb[c][indx + w1] - rgb1pw1;
                            float W_Est = rgb[c][indx - 1] - rgb1m1;
                            float E_Est = rgb[c][indx + 1] - rgb1p1;
                            float V_Est = (N_Grad * S_Est + S_Grad * N_Est) / (N_Grad + S_Grad);
                            float H_Est = (E_Grad * W_Est + W_Grad * E_Est) / (E_Grad + W_Grad);
                            rgb[c][indx] = rgb1 + intp(VH_Disc, H_Est, V_Est);
                        }
                    }
                }

                const int firstVertical = rowStart + ((tr == 0) ? rcdBorder : tileBorder);
                const int lastVertical = rowEnd - ((tr == numTh - 1) ? rcdBorder : tileBorder);
                const int firstHorizontal = colStart + ((tc == 0) ? rcdBorder : tileBorder);
                const int lastHorizontal = colEnd - ((tc == numTw - 1) ? rcdBorder : tileBorder);
                for (int row = firstVertical; row < lastVertical; ++row) {
                    for (int col = firstHorizontal; col < lastHorizontal; ++col) {
                        int idx = (row - rowStart) * tileSize + col - colStart;
                        size_t o = (size_t)row * W + col;
                        red[o] = std::max(0.f, rgb[0][idx] * scale);
                        green[o] = std::max(0.f, rgb[1][idx] * scale);
                        blue[o] = std::max(0.f, rgb[2][idx] * scale);
                    }
                }
        }
        free(cfa);
        free(rgbStore[0]);
        free(rgbStore[1]);
        free(rgbStore[2]);
        free(VH_Dir);
        free(PQ_Dir);
        free(P_CDiff_Hpf);
        free(Q_CDiff_Hpf);
        free(bufferVFlat);
        free(bufferH);
    }
}

// ART border_interpolate2 (demosaic_algos.cc 210-366), flat array version.
// 全局 FC 宏（ART dcraw.cc）: filters >> (((row<<1&14)|(col&1))<<1) &3
void border_interpolate2(int W, int H, int lborders, const unsigned int cfarray[2][2],
                         float *rawData, float *red, float *green, float *blue)
{
    auto FC = [cfarray](int row, int col) {
        return fc(cfarray, row, col);
    };
    const int bord = lborders, width = W, height = H;
    auto at = [](float *p, int w, int r, int c) -> float& { return p[(size_t)r * w + c]; };
    for (int i = 0; i < height; i++) {
        float sum[6];
        for (int j = 0; j < bord; j++) {
            for (int c = 0; c < 6; c++) sum[c] = 0;
            for (int i1 = i - 1; i1 < i + 2; i1++)
                for (int j1 = j - 1; j1 < j + 2; j1++)
                    if (i1 > -1 && i1 < height && j1 > -1) {
                        int c = FC(i1, j1);
                        sum[c] += at(rawData, width, i1, j1);
                        sum[c + 3]++;
                    }
            int c = FC(i, j);
            if (c == 1) {
                at(red, width, i, j) = sum[0] / sum[3];
                at(green, width, i, j) = at(rawData, width, i, j);
                at(blue, width, i, j) = sum[2] / sum[5];
            } else {
                at(green, width, i, j) = sum[1] / sum[4];
                if (c == 0) {
                    at(red, width, i, j) = at(rawData, width, i, j);
                    at(blue, width, i, j) = sum[2] / sum[5];
                } else {
                    at(red, width, i, j) = sum[0] / sum[3];
                    at(blue, width, i, j) = at(rawData, width, i, j);
                }
            }
        }
        for (int j = width - bord; j < width; j++) {
            for (int c = 0; c < 6; c++) sum[c] = 0;
            for (int i1 = i - 1; i1 < i + 2; i1++)
                for (int j1 = j - 1; j1 < j + 2; j1++)
                    if (i1 > -1 && i1 < height && j1 < width) {
                        int c = FC(i1, j1);
                        sum[c] += at(rawData, width, i1, j1);
                        sum[c + 3]++;
                    }
            int c = FC(i, j);
            if (c == 1) {
                at(red, width, i, j) = sum[0] / sum[3];
                at(green, width, i, j) = at(rawData, width, i, j);
                at(blue, width, i, j) = sum[2] / sum[5];
            } else {
                at(green, width, i, j) = sum[1] / sum[4];
                if (c == 0) {
                    at(red, width, i, j) = at(rawData, width, i, j);
                    at(blue, width, i, j) = sum[2] / sum[5];
                } else {
                    at(red, width, i, j) = sum[0] / sum[3];
                    at(blue, width, i, j) = at(rawData, width, i, j);
                }
            }
        }
    }
    for (int i = 0; i < bord; i++) {
        float sum[6];
        for (int j = bord; j < width - bord; j++) {
            for (int c = 0; c < 6; c++) sum[c] = 0;
            for (int i1 = i - 1; i1 < i + 2; i1++)
                for (int j1 = j - 1; j1 < j + 2; j1++)
                    if (i1 > -1 && i1 < height && j1 > -1) {
                        int c = FC(i1, j1);
                        sum[c] += at(rawData, width, i1, j1);
                        sum[c + 3]++;
                    }
            int c = FC(i, j);
            if (c == 1) {
                at(red, width, i, j) = sum[0] / sum[3];
                at(green, width, i, j) = at(rawData, width, i, j);
                at(blue, width, i, j) = sum[2] / sum[5];
            } else {
                at(green, width, i, j) = sum[1] / sum[4];
                if (c == 0) {
                    at(red, width, i, j) = at(rawData, width, i, j);
                    at(blue, width, i, j) = sum[2] / sum[5];
                } else {
                    at(red, width, i, j) = sum[0] / sum[3];
                    at(blue, width, i, j) = at(rawData, width, i, j);
                }
            }
        }
    }
    for (int i = height - bord; i < height; i++) {
        float sum[6];
        for (int j = bord; j < width - bord; j++) {
            for (int c = 0; c < 6; c++) sum[c] = 0;
            for (int i1 = i - 1; i1 < i + 2; i1++)
                for (int j1 = j - 1; j1 < j + 2; j1++)
                    if (i1 > -1 && i1 < height && j1 < width) {
                        int c = FC(i1, j1);
                        sum[c] += at(rawData, width, i1, j1);
                        sum[c + 3]++;
                    }
            int c = FC(i, j);
            if (c == 1) {
                at(red, width, i, j) = sum[0] / sum[3];
                at(green, width, i, j) = at(rawData, width, i, j);
                at(blue, width, i, j) = sum[2] / sum[5];
            } else {
                at(green, width, i, j) = sum[1] / sum[4];
                if (c == 0) {
                    at(red, width, i, j) = at(rawData, width, i, j);
                    at(blue, width, i, j) = sum[2] / sum[5];
                } else {
                    at(red, width, i, j) = sum[0] / sum[3];
                    at(blue, width, i, j) = at(rawData, width, i, j);
                }
            }
        }
    }
}

} // namespace

// C ABI: 对整幅 raw CFA 做 ART rcd 去马赛克。
// raw: W*H 个 float（0..65535 域 CFA），filters: LibRaw/ART 的 filters 值
// 输出 r/g/b: 各 W*H float（0..65535 域）
extern "C" void artalgo_rcd_demosaic(int W, int H, float *raw, unsigned filters,
                                     float *out_r, float *out_g, float *out_b)
{
    auto color = [](unsigned v) -> unsigned int {
        // LibRaw 0.22 filters color 3 = second green; ART rgb[] has 3 channels.
        return v == 3 ? 1u : v;
    };
    const unsigned int cfarray[2][2] = {
        {color((filters >> 0) & 3), color((filters >> 2) & 3)},
        {color((filters >> 4) & 3), color((filters >> 6) & 3)}
    };
    constexpr int tileBorder = 9;
    constexpr int tileSize = 194;
    rcd_demosaic_cpu(W, H, cfarray, raw, out_r, out_g, out_b, tileSize, tileBorder);
    border_interpolate2(W, H, 9, cfarray, raw, out_r, out_g, out_b);
}
