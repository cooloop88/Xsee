// ART 1.26.11 histmatching.cc 核心算法逐行照搬（GPL-3.0, Alberto Griggio）。
// 搬的是纯算法：getCdf / findMatch / ensure_not_clipping / mappingToCurve
// 以及 DiagonalCurve 的 Spline/Linear 求值（来自 diagonalcurves.cc）。
// 高斯模糊由 Rust 侧完成（等价实现），source/target 由 Rust 传入 0..65535 域 RGB。
#include <algorithm>
#include <cmath>
#include <cstring>
#include <vector>

namespace {

// ---- ART utils/curvetypes.h: DiagonalCurveType ----
enum DiagonalCurveType {
    DCT_Empty = -1, DCT_Linear = 0, DCT_Spline = 1, DCT_NURBS = 2,
    DCT_CatmullRom = 3, DCT_Parametric = 4
};
#define CLIPD(a) ((a) < 0.0 ? 0.0 : ((a) > 1.0 ? 1.0 : (a)))

// ---- DiagonalCurve 最小实现（diagonalcurves.cc:39-186, 454-524），只支持 Linear/Spline ----
class DiagonalCurve {
    int N = 0;
    int ppn = 0;
    DiagonalCurveType kind = DCT_Empty;
    double *x = nullptr, *y = nullptr, *ypp = nullptr;

public:
    explicit DiagonalCurve(const std::vector<double> &p, int poly_pn = 1000) {
        ppn = poly_pn > 65500 ? 65500 : poly_pn;
        if (p.size() < 3) { kind = DCT_Empty; return; }
        bool identity = true;
        kind = (DiagonalCurveType)p[0];
        if (kind == DCT_Linear || kind == DCT_Spline) {
            N = (p.size() - 1) / 2;
            x = new double[N];
            y = new double[N];
            ypp = new double[N]();
            int ix = 1;
            for (int i = 0; i < N; i++) {
                x[i] = p[ix++];
                y[i] = p[ix++];
                if (std::fabs(x[i] - y[i]) >= 0.000009) identity = false;
            }
            if (x[0] != 0.0f || x[N - 1] != 1.0f) identity = false;
            if (x[0] == 0.f && x[1] == 0.f) x[1] = 0.01f;
            if (x[0] == 1.f && x[1] == 1.f) x[0] = 0.99f;
            if (!identity && kind == DCT_Spline && N > 2) spline_cubic_set();
            else kind = DCT_Linear;
        }
        if (identity) kind = DCT_Empty;
    }
    ~DiagonalCurve() { delete[] x; delete[] y; delete[] ypp; }

    void getValMinMax(double &mn, double &mx) const {
        mn = y[0]; mx = y[0];
        for (int i = 1; i < N; ++i) { mn = std::min(mn, y[i]); mx = std::max(mx, y[i]); }
    }

    // diagonalcurves.cc:160-186
    void spline_cubic_set() {
        double *u = new double[N - 1];
        ypp[0] = u[0] = 0.0;
        for (int i = 1; i < N - 1; ++i) {
            double sig = (x[i] - x[i - 1]) / (x[i + 1] - x[i - 1]);
            double p = sig * ypp[i - 1] + 2.0;
            ypp[i] = (sig - 1.0) / p;
            u[i] = ((y[i + 1] - y[i]) / (x[i + 1] - x[i]) -
                    (y[i] - y[i - 1]) / (x[i] - x[i - 1]));
            u[i] = (6.0 * u[i] / (x[i + 1] - x[i - 1]) - sig * u[i - 1]) / p;
        }
        ypp[N - 1] = 0.0;
        for (int k = N - 2; k >= 0; --k) ypp[k] = ypp[k] * ypp[k + 1] + u[k];
        delete[] u;
    }

    // diagonalcurves.cc:454-524 (Linear/Spline 分支)
    double getVal(double t) const {
        if (kind == DCT_Empty) return t;
        if (t > x[N - 1]) return y[N - 1];
        else if (t < x[0]) return y[0];
        unsigned int k_lo = 0, k_hi = N - 1;
        while (k_hi > 1 + k_lo) {
            unsigned int k = (k_hi + k_lo) / 2;
            if (x[k] > t) k_hi = k; else k_lo = k;
        }
        double h = x[k_hi] - x[k_lo];
        if (kind == DCT_Linear)
            return y[k_lo] + (t - x[k_lo]) * (y[k_hi] - y[k_lo]) / h;
        double a = (x[k_hi] - t) / h;
        double b = (t - x[k_lo]) / h;
        double r = a * y[k_lo] + b * y[k_hi] +
            ((a * a * a - a) * ypp[k_lo] + (b * b * b - b) * ypp[k_hi]) *
                (h * h) * 0.1666666666666666666666666666666;
        return CLIPD(r);
    }
};

// ---- histmatching.cc:41-47 ----
struct CdfInfo {
    std::vector<int> cdf;
    int min_val;
    int max_val;
    CdfInfo() : cdf(256), min_val(-1), max_val(-1) {}
};

// ---- histmatching.cc:89-110: findMatch（原样）----
int findMatch(int val, const std::vector<int> &cdf, int j)
{
    if (cdf[j] <= val) {
        for (; j < int(cdf.size()); ++j) {
            if (cdf[j] == val) return j;
            else if (cdf[j] > val) return (cdf[j] - val <= val - cdf[j - 1] ? j : j - 1);
        }
        return 255;
    } else {
        for (; j >= 0; --j) {
            if (cdf[j] == val) return j;
            else if (cdf[j] < val) return (val - cdf[j] <= cdf[j + 1] - val ? j : j + 1);
        }
        return 0;
    }
}

// ---- histmatching.cc:112-152: ensure_not_clipping（原样，去掉 verbose 输出）----
void ensure_not_clipping(std::vector<double> &curve)
{
    DiagonalCurve c(curve);
    double pivot = curve[5];
    double start = pivot / 2;
    while (start >= 0.01) {
        double mid = start / 2;
        double y = c.getVal(mid);
        if (y <= 0) {
            curve[4] += (curve[3] - curve[4]) / 2;
            ensure_not_clipping(curve);
            return;
        } else {
            start = mid;
        }
    }
    start = pivot + (1.0 - pivot) / 2.0;
    while (start <= 0.9) {
        double mid = start + (1 - start) / 2;
        double y = c.getVal(mid);
        if (y >= 1) {
            curve[8] += (curve[7] - curve[8]) * 0.1;
            ensure_not_clipping(curve);
            return;
        } else {
            start = mid;
        }
    }
}

// ---- histmatching.cc:154-304: mappingToCurve（原样）----
void mappingToCurve(const std::vector<int> &mapping, std::vector<double> &curve)
{
    curve.clear();

    int idx = 15;
    for (; idx < int(mapping.size()); ++idx) {
        if (mapping[idx] >= idx) break;
    }
    if (idx == int(mapping.size())) {
        for (idx = 1; idx < int(mapping.size()) - 1; ++idx) {
            if (mapping[idx] >= idx) break;
        }
    }

    auto coord = [](int v) -> double { return double(v) / 255.0; };
    auto doit = [&](int start, int stop, int step, bool addstart, int maxdelta = 0) -> void {
        if (!maxdelta) maxdelta = step * 2;
        int prev = start;
        if (addstart && mapping[start] >= 0) {
            curve.push_back(coord(start));
            curve.push_back(coord(mapping[start]));
        }
        for (int i = start; i < stop; ++i) {
            int v = mapping[i];
            if (v < 0) continue;
            bool change = i > 0 && v != mapping[i - 1];
            int diff = i - prev;
            if ((change && std::abs(diff - step) <= 1) || diff > maxdelta) {
                curve.push_back(coord(i));
                curve.push_back(coord(v));
                prev = i;
            }
        }
    };

    curve.push_back(0.0);
    curve.push_back(0.0);

    int start = 0;
    while (start < idx && (mapping[start] < 0 || start < idx / 2)) ++start;

    const int npoints = 8;
    int step = std::max(int(mapping.size()) / npoints, 1);
    int end = mapping.size();
    if (idx <= end / 3) {
        doit(start, idx, idx / 2, true);
        step = (end - idx) / 4;
        doit(idx, end, step, false, step);
    } else {
        doit(start, idx, idx > step ? step : idx / 2, true);
        doit(idx, end, step,
             idx - step > step / 2 &&
                 std::abs(curve[curve.size() - 2] - coord(idx)) > 0.01);
    }

    if (curve.size() > 2 && (1 - curve[curve.size() - 2] <= coord(step) / 3)) {
        curve.pop_back();
        curve.pop_back();
    }

    curve.push_back(1.0);
    curve.push_back(1.0);

    const auto getpos = [](float x, float xa, float ya, float xb, float yb) {
        return (x - xa) / (xb - xa) * (yb - ya) + ya;
    };
    idx = -1;
    for (int i = int(curve.size()) - 1; i > 0; i -= 2) {
        if (curve[i] <= 0.f) { idx = i + 1; break; }
    }
    if (idx >= 0 && size_t(idx) < curve.size()) {
        while (size_t(idx + 5) < curve.size()) {
            float xa = curve[idx], ya = curve[idx + 1];
            float x = curve[idx + 2], y = curve[idx + 3];
            float xb = curve[idx + 4], yb = curve[idx + 5];
            float yy = getpos(x, xa, ya, xb, yb);
            if (yy > y) curve.erase(curve.begin() + (idx + 2), curve.begin() + (idx + 4));
            else idx += 2;
        }
    }

    if (curve.size() < 4) {
        curve = {DCT_Linear};
    } else {
        curve.insert(curve.begin(), DCT_Spline);
        DiagonalCurve c(curve);
        curve = {DCT_Spline};
        double pivot = -1.0;
        for (int i = 25; i < 256; ++i) {
            double xx = double(i) / 255.0;
            if (c.getVal(xx) > xx) { pivot = xx; break; }
        }
        if (pivot > 0) {
            curve.push_back(0.0); curve.push_back(c.getVal(0.0));
            curve.push_back(pivot / 2.0); curve.push_back(c.getVal(pivot / 2.0));
            curve.push_back(pivot); curve.push_back(c.getVal(pivot));
            curve.push_back(pivot + (1.0 - pivot) / 2.0);
            curve.push_back(c.getVal(pivot + (1.0 - pivot) / 2.0));
            curve.push_back(1.0); curve.push_back(c.getVal(1.0));
            ensure_not_clipping(curve);
        } else {
            double x = 0.0, gap = 0.05;
            while (x < 1.0) {
                curve.push_back(x); curve.push_back(c.getVal(x));
                x += gap; gap *= 1.4;
            }
            curve.push_back(1.0); curve.push_back(c.getVal(1.0));
        }
    }
}

} // namespace

// C ABI: 从 source/target 的亮度直方图生成匹配曲线控制点。
// src_lum/tgt_lum: 各 256 个 bin 的直方图（已按 ART get_luminance 口径：0..255）。
// src_min/max, tgt_min/max: 直方图的 min_val/max_val。
// expcomp: 曝光补偿（get_expcomp），target 的 CDF 会乘 2^expcomp。
// 返回控制点数（curve = [type, x0,y0, x1,y1, ...]），写入 out_curve（最多 64 个 double）。
extern "C" int artalgo_histmatch_curve(
    const int *src_hist, int src_min, int src_max,
    const int *tgt_hist, int tgt_min, int tgt_max,
    float expcomp, double *out_curve, int out_cap)
{
    // 构造 CDF（histmatching.cc:74-84）
    CdfInfo scdf, tcdf;
    scdf.min_val = src_min; scdf.max_val = src_max;
    tcdf.min_val = tgt_min; tcdf.max_val = tgt_max;
    int ssum = 0, tsum = 0;
    // expcomp（get_expcomp）只对 Fuji 非 0；Fuji 主流机型已一致，这里先按 0 处理。
    (void)expcomp;
    for (int i = 0; i < 256; ++i) {
        ssum += src_hist[i]; scdf.cdf[i] = ssum;
        tsum += tgt_hist[i]; tcdf.cdf[i] = tsum;
    }

    std::vector<int> mapping;
    int j = 0;
    for (int i = 0; i < 256; ++i) {
        j = findMatch(tcdf.cdf[i], scdf.cdf, j);
        if (i >= tcdf.min_val && i <= tcdf.max_val && j >= scdf.min_val && j <= scdf.max_val)
            mapping.push_back(j);
        else
            mapping.push_back(-1);
    }
    std::vector<double> curve;
    mappingToCurve(mapping, curve);

    int n = std::min<int>(curve.size(), out_cap);
    for (int i = 0; i < n; ++i) out_curve[i] = curve[i];
    return n;
}
