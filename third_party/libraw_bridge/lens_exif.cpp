// ART 1.26.11 —— "从打开一张 raw 到输出显示图像" 链路上镜头 EXIF 校正相关源码
// 整文件、逐行搬运（GPL-3.0+, Alberto Griggio / darktable developers）。
//
// 来源文件：
//   src/engine/lensexif.cc   （1240 行，全部计算函数）
//   src/engine/lensexif.h    （ExifLensCorrection / CorrectionData 类定义）
//   src/engine/iptransform.cc（pow3/pow4/pown/normn/CLIPTOC、
//                              interpolateTransformCubic 标量路径、
//                              interpolateTransformChannelsCubic 标量路径、
//                              transCoord / transformGeneral 主循环 /
//                              transformLCPCAOnly / transform_perspective）
//
//  Copyright (c) 2020-2026 Alberto Griggio <alberto.griggio@gmail.com>
//  Copyright (c) 2004-2010 Gabor Horvath <hgabor@rawtherapee.com>
//  Copyright (c) 2010-2020 darktable developers
//  Copyright (c) 2019-2023 darktable developers (Olympus lens code)
//
//  ART is free software: you can redistribute it and/or modify it under the
//  terms of the GNU General Public License as published by the Free Software
//  Foundation, either version 3 of the License, or (at your option) any later
//  version.  ART is distributed in the hope that it will be useful, but
//  WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY
//  or FITNESS FOR A PARTICULAR PURPOSE.  See the GNU General Public License
//  for more details.
//
// 本桥接版本只做以下"去框架"替换，计算步骤一行未删、未简化、未重写：
//   - 去 Exiv2：把 Exiv2::getULong/getLong/getUShort/getDouble 用等价的
//     大小端读取函数实现（字节序语义一致），Exiv2::byte -> unsigned char。
//     tag 读取部分参数化：原始系数由调用方通过 C ABI 传入。
//   - 去 FramesMetaData / Glib::ustring / settings / plistener / make 检测：
//     几何参数 w2/h2/r 由宽高在内部按 ART 原公式算出；make/isDNG/rotation
//     通过构造函数 ABI 参数传入；verbose 输出整段去掉。
//   - 去 OpenMP pragma / ART_SIMD：只保留 ART 的标量代码路径
//     （interpolateTransformCubic / interpolateTransformChannelsCubic 的
//     #else 非 SIMD 分支，逐行照搬）。
//   - Imagefloat 的 r(y,x)/g(y,x)/b(y,x) 用行指针平面 const float*const* 代替，
//     访问语义不变；LUTf/Color::gamma2/igamma2 属颜色管理、不在本链路。
//   - MSVC /std:c++17，不定义 ART_SIMD / _OPENMP。
//
// 重要事实（供 Rust 侧参考）：ART 1.26.11 的 ExifLensCorrection 里**没有**
// scale_ 成员。correctDistortion 的 `double scale` 是每次调用的入参，来自
// transformGeneral 的 `ascale`（= getTransformAutoFill(...) 或 1.0）。
// 本桥接把它作为函数参数原样保留（见 artalgo_lenscorr_correct_distortion
// 与 ArtTransformConfig::ascale）。即使 has_dist()==false（例如 Olympus
// 0x150a 全 0），correctDistortion 的第一支仍执行 x*=scale; y*=scale;，
// 这一支已照搬。

#include <algorithm>
#include <array>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <memory>
#include <sstream>
#include <string>
#include <type_traits>
#include <unordered_map>
#include <unordered_set>
#include <utility>
#include <vector>

namespace {

// ---- rt_math.h / opthelper.h 对应的通用小工具（照搬）----
#define SQR(x) ((x) * (x))

inline float pow_F(float a, float b) { return std::pow(a, b); }

// ---- sleef.h:1064-1135 —— xcbrtf（ART 用的 2-ulp 快速倒数立方根）逐行照搬 ----
// 不改成 1/cbrt：那是另一种近似，会引入与 ART 不同的舍入。
union ArtFloatBits { float f; int32_t i; };
inline int32_t floatToRawIntBits(float f) { ArtFloatBits u; u.f = f; return u.i; }
inline float intBitsToFloat(int32_t i) { ArtFloatBits u; u.i = i; return u.f; }
inline float xfabsf(float x)
{
    return intBitsToFloat(0x7fffffffL & floatToRawIntBits(x));
}
inline float mulsignf(float x, float y)
{
    return intBitsToFloat(floatToRawIntBits(x) ^
                          (floatToRawIntBits(y) & (1 << 31)));
}
inline float mlaf(float x, float y, float z) { return x * y + z; }
inline int ilogbp1f(float d)
{
    int m = d < 5.421010862427522E-20f;
    d = m ? 1.8446744073709552E19f * d : d;
    int q = (floatToRawIntBits(d) >> 23) & 0xff;
    q = m ? q - (64 + 0x7e) : q - 0x7e;
    return q;
}
inline float ldexpkf(float x, int q)
{
    float u;
    int m;
    m = q >> 31;
    m = (((m + q) >> 6) - m) << 4;
    q = q - (m << 2);
    u = intBitsToFloat(((int32_t)(m + 0x7f)) << 23);
    u = u * u;
    x = x * u * u;
    u = intBitsToFloat(((int32_t)(q + 0x7f)) << 23);
    return x * u;
}
inline float xcbrtf(float d)
{
    float x, y, q = 1.0f;
    int e, r;

    e = ilogbp1f(d);
    d = ldexpkf(d, -e);
    r = (e + 6144) % 3;
    q = (r == 1) ? 1.2599210498948731647672106f : q;
    q = (r == 2) ? 1.5874010519681994747517056f : q;
    q = ldexpkf(q, (e + 6144) / 3 - 2048);

    q = mulsignf(q, d);
    d = xfabsf(d);

    x = -0.601564466953277587890625f;
    x = mlaf(x, d, 2.8208892345428466796875f);
    x = mlaf(x, d, -5.532182216644287109375f);
    x = mlaf(x, d, 5.898262500762939453125f);
    x = mlaf(x, d, -3.8095417022705078125f);
    x = mlaf(x, d, 2.2241256237030029296875f);

    y = d * x * x;
    y = (y - (2.0f / 3.0f) * y * (y * x - 1.0f)) * q;

    return y;
}

template <class T>
constexpr const T &LIM(const T &val, const T &low, const T &high)
{
    return std::max(low, std::min(val, high));
}

template <class A, class B>
inline typename std::common_type<A, B>::type mx(A a, B b) { return a > b ? a : b; }

// ===========================================================================
// Exiv2 读取函数的等价实现（仅字节序语义，不含任何图像数学）
// Exiv2::ByteOrder / Exiv2::byte 的替代
// ===========================================================================
enum ByteOrder { littleEndian, bigEndian, invalidByteOrder };
using byte = unsigned char;

inline uint16_t getUShort(const byte *buf, ByteOrder bo)
{
    if (bo == littleEndian) {
        return (uint16_t)((uint16_t)buf[0] | ((uint16_t)buf[1] << 8));
    } else {
        return (uint16_t)(((uint16_t)buf[0] << 8) | (uint16_t)buf[1]);
    }
}

inline uint32_t getULong(const byte *buf, ByteOrder bo)
{
    if (bo == littleEndian) {
        return (uint32_t)buf[0] | ((uint32_t)buf[1] << 8) |
               ((uint32_t)buf[2] << 16) | ((uint32_t)buf[3] << 24);
    } else {
        return ((uint32_t)buf[0] << 24) | ((uint32_t)buf[1] << 16) |
               ((uint32_t)buf[2] << 8) | (uint32_t)buf[3];
    }
}

inline int32_t getLong(const byte *buf, ByteOrder bo)
{
    return (int32_t)getULong(buf, bo);
}

inline double getDouble(const byte *buf, ByteOrder bo)
{
    uint64_t v = 0;
    if (bo == bigEndian) {
        for (int i = 0; i < 8; ++i) {
            v = (v << 8) | (uint64_t)buf[i];
        }
    } else {
        for (int i = 0; i < 8; ++i) {
            v |= (uint64_t)buf[i] << (8 * i);
        }
    }
    double d;
    std::memcpy(&d, &v, sizeof(d));
    return d;
}

// ===========================================================================
// lensexif.h: ExifLensCorrection::CorrectionData 抽象基类（照搬）
// ===========================================================================
class CorrectionData {
public:
    virtual ~CorrectionData() = default;
    virtual void get_coeffs(std::vector<float> &knots,
                            std::vector<float> &dist,
                            std::vector<float> &vig,
                            std::array<std::vector<float>, 3> &ca,
                            bool &is_dng) const = 0;
    virtual bool has_dist() const = 0;
    virtual bool has_ca() const = 0;
    virtual bool has_vign() const = 0;
};

// ===========================================================================
// lensexif.cc:59-163 —— SonyCorrectionData（get_coeffs 逐行照搬）
// ===========================================================================
class SonyCorrectionData : public CorrectionData {
public:
    int nc;
    std::array<short, 16> distortion;
    std::array<short, 16> ca_r;
    std::array<short, 16> ca_b;
    std::array<short, 16> vignetting;

    void get_coeffs(std::vector<float> &knots, std::vector<float> &dist,
                    std::vector<float> &vig,
                    std::array<std::vector<float>, 3> &ca,
                    bool &is_dng) const override
    {
        is_dng = false;
        const float scale = 1.f;

        knots.resize(nc);
        for (int i = 0; i < 3; ++i) {
            ca[i].resize(nc);
        }
        dist.resize(nc);
        vig.resize(nc);

        constexpr float vig_scaling =
            0.7f; // empirically determined on my lenses

        for (int i = 0; i < nc; i++) {
            knots[i] = float(i) / (nc - 1);

            dist[i] = (distortion[i] * std::pow(2.f, -14.f) + 1) * scale;

            ca[0][i] = ca[1][i] = ca[2][i] = 1.f;
            ca[0][i] *= ca_r[i] * std::pow(2.f, -21.f) + 1;
            ca[2][i] *= ca_b[i] * std::pow(2.f, -21.f) + 1;

            vig[i] = std::pow(
                2.f, 0.5f - std::pow(2.f, vig_scaling * vignetting[i] *
                                                    std::pow(2.f, -13.f) -
                                                1));
        }
    }

    bool has_dist() const override { return true; }
    bool has_vign() const override { return true; }
    bool has_ca() const override { return true; }

    // [n, n values] for distortion and vignetting, [2n, n red, n blue] for CA
    // （原 parse(posd,posc,posv) 不含 Exiv2，逐行照搬）
    static SonyCorrectionData *parse(const std::vector<float> &posd,
                                     const std::vector<float> &posc,
                                     const std::vector<float> &posv)
    {
        if (posd.empty() || posc.empty() || posv.empty()) {
            return nullptr;
        }
        const int n = posd[0];
        if (n < 2 || n > 16 || posc[0] != 2 * n || posv[0] != n ||
            posd.size() < size_t(n) + 1 || posc.size() < 2 * size_t(n) + 1 ||
            posv.size() < size_t(n) + 1) {
            return nullptr;
        }
        SonyCorrectionData *ret = new SonyCorrectionData();
        ret->nc = n;
        for (int i = 0; i < n; ++i) {
            ret->distortion[i] = posd[i + 1];
            ret->ca_r[i] = posc[i + 1];
            ret->ca_b[i] = posc[n + i + 1];
            ret->vignetting[i] = posv[i + 1];
        }
        return ret;
    }

    // 原 Exiv2 版 parse(const Exiv2::ExifData&) 的 tag 读取由调用方完成，
    // 调用方直接把 posd/posc/posv 三个 float 向量经 C ABI 传入即可。
};

// ===========================================================================
// lensexif.cc:165-221 —— FujiCorrectionData（get_coeffs 逐行照搬）
// ===========================================================================
class FujiCorrectionData : public CorrectionData {
public:
    float cropf;
    std::vector<float> knots;
    std::vector<float> distortion;
    std::vector<float> ca_r;
    std::vector<float> ca_b;
    std::vector<float> vignetting;

    void get_coeffs(std::vector<float> &knots, std::vector<float> &dist,
                    std::vector<float> &vig,
                    std::array<std::vector<float>, 3> &ca,
                    bool &is_dng) const override
    {
        is_dng = false;

        const bool add_zero = this->knots[0] > 0.f;
        const int m = this->knots.size();
        const int n = m + (add_zero ? 1 : 0);
        const int o = add_zero ? 1 : 0;
        knots.resize(n);
        dist.resize(n);
        vig.resize(n);
        for (int i = 0; i < 3; ++i) {
            ca[i].resize(n);
        }

        for (int i = 0; i < m; i++) {
            knots[i + o] = cropf * this->knots[i];

            dist[i + o] = distortion[i] / 100 + 1;

            ca[0][i + o] = ca[1][i + o] = ca[2][i + o] = 1.f;

            ca[0][i + o] *= ca_r[i] + 1;
            ca[2][i + o] *= ca_b[i] + 1;

            // processVignette() divides by the square of what we store here,
            // and the camera divides by V/100 only once, so store its sqrt.
            vig[i + o] = std::sqrt(std::max(vignetting[i], 1.f) / 100);
        }

        if (add_zero) {
            knots[0] = 0.f;
            dist[0] = dist[1];
            for (int i = 0; i < 3; ++i) {
                ca[i][0] = ca[i][1];
            }
            vig[0] = 1.f;
        }
    }

    bool has_dist() const override { return true; }
    bool has_vign() const override { return true; }
    bool has_ca() const override { return true; }
};

// ===========================================================================
// lensexif.cc:223-325 —— DNGCorrectionData（get_coeffs 逐行照搬）
// ===========================================================================
class DNGCorrectionData : public CorrectionData {
public:
    float cx_d;
    float cy_d;
    float cx_v;
    float cy_v;
    std::vector<float> warp_rectilinear;
    std::vector<float> vignette_radial;

    DNGCorrectionData()
        : cx_d(0), cy_d(0), cx_v(0), cy_v(0), warp_rectilinear(),
          vignette_radial()
    {
    }

    void get_coeffs(std::vector<float> &knots, std::vector<float> &dist,
                    std::vector<float> &vig,
                    std::array<std::vector<float>, 3> &ca,
                    bool &is_dng) const override
    {
        is_dng = true;
        knots = {cx_d, cy_d, cx_v, cy_v};
        dist = warp_rectilinear;
        vig = vignette_radial;
    }

    // lensexif.cc:249-320 parse(const std::vector<Exiv2::byte>&) 逐行照搬，
    // 仅把 Exiv2::getULong/getDouble 换成上面等价的实现、去掉 verbose 输出。
    static DNGCorrectionData *parse(const std::vector<byte> &buf)
    {
        if (buf.size() < 4) {
            return nullptr;
        }
        DNGCorrectionData ret;
        const byte *data = &buf[0];
        uint32_t num_entries = getULong(data, bigEndian);
        size_t idx = 4;
        bool ok = false;

        for (size_t i = 0; i < num_entries && idx < buf.size(); ++i) {
            uint32_t opid = getULong(data + idx, bigEndian);
            idx += 4;
            idx += 4; // version
            idx += 4; // flags
            size_t size = getULong(data + idx, bigEndian);
            idx += 4;
            if (opid == 1) { // WarpRectilinear
                uint32_t n = getULong(data + idx, bigEndian);
                size_t wstart = idx + 4;
                size_t cstart = wstart + 6 * 8;
                if (n == 3) {
                    wstart += 6 * 8;
                    cstart += 6 * 8 * 2;
                } else if (n != 1) {
                    cstart = buf.size() + 1;
                }
                if (cstart + 8 * 2 <= buf.size()) {
                    ret.warp_rectilinear.resize(6);
                    for (int j = 0; j < 6; ++j) {
                        ret.warp_rectilinear[j] =
                            getDouble(data + wstart, bigEndian);
                        wstart += 8;
                    }
                    ret.cx_d = getDouble(data + cstart, bigEndian);
                    cstart += 8;
                    ret.cy_d = getDouble(data + cstart, bigEndian);
                    ok = true;
                }
            } else if (opid == 3) { // FixVignetteRadial
                size_t start = idx;
                size_t end = idx + 7 * 8;
                if (end <= buf.size()) {
                    ret.vignette_radial.resize(5);
                    for (int j = 0; j < 5; ++j) {
                        ret.vignette_radial[j] =
                            getDouble(data + start, bigEndian);
                        start += 8;
                    }
                    ret.cx_v = getDouble(data + start, bigEndian);
                    start += 8;
                    ret.cy_v = getDouble(data + start, bigEndian);
                    ok = true;
                }
            }
            idx += size;
        }

        if (!ok) {
            return nullptr;
        } else {
            return new DNGCorrectionData(ret);
        }
    }

    bool has_dist() const override { return !warp_rectilinear.empty(); }
    bool has_vign() const override { return !vignette_radial.empty(); }
    bool has_ca() const override { return false; }
};

// ===========================================================================
// lensexif.cc:346-413 —— OlympusCorrectionData（get_coeffs 逐行照搬）
// ===========================================================================
class OlympusCorrectionData : public CorrectionData {
public:
    std::array<float, 4> distortion;
    std::array<float, 6> cacorr;
    bool ca_ok;

    void get_coeffs(std::vector<float> &knots, std::vector<float> &dist,
                    std::vector<float> &vig,
                    std::array<std::vector<float>, 3> &ca,
                    bool &is_dng) const override
    {
        is_dng = false;
        constexpr int nc = 16;

        float drs = distortion[3];
        float dk2 = distortion[0];
        float dk4 = distortion[1];
        float dk6 = distortion[2];

        float car0 = cacorr[0];
        float car2 = cacorr[1];
        float car4 = cacorr[2];
        float cab0 = cacorr[3];
        float cab2 = cacorr[4];
        float cab4 = cacorr[5];

        knots.resize(nc);
        for (int i = 0; i < 3; ++i) {
            ca[i].resize(nc);
        }
        dist.resize(nc);

        for (int i = 0; i < nc; i++) {
            const float r = float(i) / (nc - 1);
            knots[i] = r;

            // Convert the polynomial to a spline by evaluating it at each knot
            //
            // The distortion polynomial maps a radius Rout in the output
            // (undistorted) image, where the corner is defined as Rout=1, to a
            // radius in the input (distorted) image, where the corner is
            // defined as Rin=1. Rin = Rout*dk0 * (1 + dk2 * (Rout*dk0)^2 + dk4
            // * (Rout*dk0)^4 + dk6 * (Rout*dk0)^6)
            //
            // r_cor is Rin / Rout.
            const float rs2 = powf(r * drs, 2);
            const float r_cor =
                drs * (1 + rs2 * (dk2 + rs2 * (dk4 + rs2 * dk6)));
            dist[i] = r_cor;

            const float rd = r;
            const float rd2 = powf(rd, 2);

            ca[0][i] = ca[1][i] = ca[2][i] = 1.f;
            if (r > 0) {
                ca[0][i] += rd * (car0 + rd2 * (car2 + rd2 * car4)) / r;
                ca[2][i] += rd * (cab0 + rd2 * (cab2 + rd2 * cab4)) / r;
            }
        }
    }

    bool has_dist() const override
    {
        return distortion[0] || distortion[1] || distortion[2];
    }
    bool has_vign() const override { return false; }
    bool has_ca() const override { return ca_ok; }
};

// ===========================================================================
// lensexif.cc:464-678 —— NikonCorrectionData（全部计算逐行照搬）
// ===========================================================================
class NikonCorrectionData : public CorrectionData {
public:
    std::vector<float> dist_k;
    std::vector<float> vig_c;
    std::array<std::vector<float>, 2> ca_k;
    std::array<float, 2> ca_s;
    bool ca_ok;

    NikonCorrectionData() : ca_s{0.f, 0.f}, ca_ok(false) {}

    void get_coeffs(std::vector<float> &knots, std::vector<float> &dist,
                    std::vector<float> &vig,
                    std::array<std::vector<float>, 3> &ca,
                    bool &is_dng) const override
    {
        is_dng = false;
        constexpr int nc = 32;

        knots.resize(nc);
        dist.resize(nc);
        vig.resize(nc);
        for (int i = 0; i < 3; ++i) {
            ca[i].resize(nc);
        }

        const int red = 0;
        const bool with_ca = has_ca();

        for (int i = 0; i < nc; ++i) {
            const float r = float(i) / (nc - 1);
            knots[i] = r;

            // The ratio between the radius in the distorted input and the
            // radius in the corrected output, which is what
            // correctDistortion() wants.
            dist[i] = poly(dist_k, r);

            // The same polynomial is the gain to apply for vignetting.
            // processVignette() divides by the square of what we store here,
            // so store 1/sqrt(gain).
            const float g = poly(vig_c, r);
            vig[i] = g > 0.f ? 1.f / std::sqrt(g) : 1.f;

            ca[0][i] = ca[1][i] = ca[2][i] = 1.f;
            if (with_ca) {
                ca[0][i] = ca_s[red] + poly(ca_k[red], r);
                ca[2][i] = ca_s[1 - red] + poly(ca_k[1 - red], r);
            }
        }
    }

    bool has_dist() const override { return nonzero(dist_k); }
    bool has_vign() const override { return nonzero(vig_c); }
    bool has_ca() const override { return ca_ok; }

    // lensexif.cc:519-604 parse(const std::vector<Exiv2::byte>&) 逐行照搬
    static NikonCorrectionData *parse(const std::vector<byte> &buf)
    {
        constexpr size_t hdr = 10; // "Nikon\0" plus 4 version bytes
        if (buf.size() < hdr + 8 || memcmp(&buf[0], "Nikon", 6) != 0) {
            return nullptr;
        }

        const byte *base = &buf[hdr];
        const size_t size = buf.size() - hdr;

        ByteOrder bo;
        if (base[0] == 'I' && base[1] == 'I') {
            bo = littleEndian;
        } else if (base[0] == 'M' && base[1] == 'M') {
            bo = bigEndian;
        } else {
            return nullptr;
        }
        if (getUShort(base + 2, bo) != 42) {
            return nullptr;
        }

        const uint32_t ifd = getULong(base + 4, bo);
        if (ifd + 2 > size) {
            return nullptr;
        }
        const uint16_t n = getUShort(base + ifd, bo);

        NikonCorrectionData ret;
        for (uint16_t i = 0; i < n; ++i) {
            const size_t e = size_t(ifd) + 2 + size_t(i) * 12;
            if (e + 12 > size) {
                break;
            }
            const uint16_t tag = getUShort(base + e, bo);
            if (tag < 5 || tag > 7) {
                continue;
            }
            const uint32_t count = getULong(base + e + 4, bo);
            const uint32_t off = getULong(base + e + 8, bo);
            // the three entries of interest are all undef[] and much larger
            // than 4 bytes, so the value is always stored out of line
            if (count <= 4 || off > size || count > size - off) {
                continue;
            }
            const byte *p = base + off;

            size_t pos = 0x10;
            if (tag == 5) {
                read_coeffs(p, count, bo, pos, ret.dist_k);
            } else if (tag == 6) {
                read_coeffs(p, count, bo, pos, ret.vig_c);
            } else {
                ret.ca_ok = read_coeffs(p, count, bo, pos, ret.ca_k[0],
                                        &ret.ca_s[0]) &&
                            read_coeffs(p, count, bo, pos, ret.ca_k[1],
                                        &ret.ca_s[1]);
            }
        }

        if (!ret.has_dist() && !ret.has_vign()) {
            return nullptr;
        }
        // verbose 输出整段去掉
        return new NikonCorrectionData(ret);
    }

private:
    // lensexif.cc:625-632
    static float poly(const std::vector<float> &c, float r)
    {
        float p = 0.f;
        for (size_t j = 0; j < c.size(); ++j) {
            p = p * r + c[j];
        }
        return 1.f + p * r;
    }

    // lensexif.cc:634-642
    static bool nonzero(const std::vector<float> &c)
    {
        for (auto v : c) {
            if (v) {
                return true;
            }
        }
        return false;
    }

    // lensexif.cc:647-670
    static bool read_coeffs(const byte *p, size_t size,
                            ByteOrder bo, size_t &pos,
                            std::vector<float> &out, float *scalar = nullptr)
    {
        if (pos + 4 > size) {
            return false;
        }
        const uint32_t n = getULong(p + pos, bo);
        if (!n || n > 32 || pos + 4 + 8 * (size_t(n) + 1) > size) {
            return false;
        }
        pos += 4;
        out.resize(n);
        for (uint32_t i = 0; i < n; ++i, pos += 8) {
            out[i] = to_float(p + pos, bo);
        }
        if (scalar) {
            *scalar = to_float(p + pos, bo);
        }
        pos += 8;
        return true;
    }

    // lensexif.cc:672-677
    static float to_float(const byte *p, ByteOrder bo)
    {
        const int32_t num = getLong(p, bo);
        const int32_t den = getLong(p + 4, bo);
        return den ? float(num) / float(den) : 0.f;
    }
};

// ===========================================================================
// lensexif.cc:680-696 —— interpolate（逐行照搬）
// ===========================================================================
float interpolate(const std::vector<float> &xi, const std::vector<float> &yi,
                  float x)
{
    if (x < xi[0]) {
        return yi[0];
    }

    for (size_t i = 1; i < xi.size(); i++) {
        if (x >= xi[i - 1] && x <= xi[i]) {
            float dydx = (yi[i] - yi[i - 1]) / (xi[i] - xi[i - 1]);

            return yi[i - 1] + (x - xi[i - 1]) * dydx;
        }
    }

    return yi[yi.size() - 1];
}

// ===========================================================================
// lensexif.cc:1012-1071 —— fit_even_poly（逐行照搬）
// ===========================================================================
template <class F>
std::vector<double> fit_even_poly(int ncoeffs, F f, double &max_err)
{
    constexpr int N = 129;
    std::vector<std::vector<double>> A(ncoeffs,
                                       std::vector<double>(ncoeffs + 1, 0.0));
    for (int i = 0; i < N; ++i) {
        const double r = double(i) / (N - 1);
        const double u = r * r;
        const double y = f(r);
        std::vector<double> p(ncoeffs);
        p[0] = 1;
        for (int k = 1; k < ncoeffs; ++k) {
            p[k] = p[k - 1] * u;
        }
        for (int a = 0; a < ncoeffs; ++a) {
            for (int b = 0; b < ncoeffs; ++b) {
                A[a][b] += p[a] * p[b];
            }
            A[a][ncoeffs] += p[a] * y;
        }
    }
    // gaussian elimination with partial pivoting
    for (int c = 0; c < ncoeffs; ++c) {
        int piv = c;
        for (int r = c + 1; r < ncoeffs; ++r) {
            if (std::abs(A[r][c]) > std::abs(A[piv][c])) {
                piv = r;
            }
        }
        std::swap(A[c], A[piv]);
        for (int r = c + 1; r < ncoeffs; ++r) {
            const double m = A[r][c] / A[c][c];
            for (int k = c; k <= ncoeffs; ++k) {
                A[r][k] -= m * A[c][k];
            }
        }
    }
    std::vector<double> coef(ncoeffs);
    for (int r = ncoeffs - 1; r >= 0; --r) {
        double v = A[r][ncoeffs];
        for (int k = r + 1; k < ncoeffs; ++k) {
            v -= A[r][k] * coef[k];
        }
        coef[r] = v / A[r][r];
    }
    max_err = 0;
    for (int i = 0; i < N; ++i) {
        const double r = double(i) / (N - 1);
        const double u = r * r;
        double v = 0, pw = 1;
        for (int k = 0; k < ncoeffs; ++k) {
            v += coef[k] * pw;
            pw *= u;
        }
        max_err = std::max(max_err, std::abs(v - f(r)));
    }
    return coef;
}

// lensexif.cc:1073-1087
void put_u32(std::vector<unsigned char> &out, uint32_t v)
{
    for (int i = 3; i >= 0; --i) {
        out.push_back((v >> (8 * i)) & 0xff);
    }
}

void put_f64(std::vector<unsigned char> &out, double d)
{
    uint64_t v;
    std::memcpy(&v, &d, sizeof(v));
    for (int i = 7; i >= 0; --i) {
        out.push_back((v >> (8 * i)) & 0xff);
    }
}

// ===========================================================================
// lensexif.h / lensexif.cc:700-931 —— ExifLensCorrection
// 构造函数中"读 EXIF"的部分参数化：系数由调用方经 C ABI 传入；
// 其余初始化（w2_/h2_/r_/get_coeffs/Fuji 结点改写/DNG 中心换算）逐行照搬。
// ===========================================================================
class ExifLensCorrection {
public:
    std::unique_ptr<CorrectionData> data_;
    std::vector<float> knots_;
    std::vector<float> dist_;
    std::vector<float> dist_knots_;
    bool dist_r2_;
    std::vector<float> vig_;
    std::array<std::vector<float>, 3> ca_;
    bool is_dng_;
    bool swap_xy_;
    float w2_;
    float h2_;
    float r_;

    ExifLensCorrection()
        : dist_r2_(false), is_dng_(false), swap_xy_(false), w2_(0), h2_(0),
          r_(0)
    {
    }

    // lensexif.cc:706-716 的几何初始化（把构造函数里的 width/height/rotate
    // 逻辑参数化：rawRotationDeg>=0 时由 coarse.rotate+rawRotationDeg 推出
    // swap_xy；调用方也可以直接传 swapXY）
    void init_geometry(int width, int height, bool swap_xy)
    {
        swap_xy_ = swap_xy;
        if (swap_xy_) {
            std::swap(width, height);
        }
        w2_ = width * 0.5f;
        h2_ = height * 0.5f;
        r_ = 1 / std::sqrt(SQR(w2_) + SQR(h2_));
    }

    // lensexif.cc:894-930（get_coeffs 之后的所有计算，逐行照搬）
    void init_coeffs()
    {
        if (data_) {
            data_->get_coeffs(knots_, dist_, vig_, ca_, is_dng_);
            dist_knots_ = knots_;
            if (dynamic_cast<FujiCorrectionData *>(data_.get())) {
                // Fuji's knots are radii in the distorted (source) image and its
                // factor is source/output, but correctDistortion() looks the
                // factor up by output radius: move the knots to output radii.
                // The factor goes like r^2 (no distortion at the centre), so
                // interpolate in r^2 and start from 1 at r = 0 instead of holding
                // the first knot's value there.
                for (size_t i = 1; i < knots_.size(); ++i) {
                    dist_knots_[i] = SQR(knots_[i] / dist_[i]);
                }
                dist_knots_[0] = 0.f;
                dist_[0] = 1.f;
                dist_r2_ = true;
            }

            if (is_dng_) {
                float cx_d = knots_[0] * width_;
                float cy_d = knots_[1] * height_;
                float cx_v = knots_[2] * width_;
                float cy_v = knots_[3] * height_;
                float mx_d = std::max(cx_d, width_ - cx_d);
                float my_d = std::max(cy_d, height_ - cy_d);
                float m_d = std::sqrt(SQR(mx_d) + SQR(my_d));
                float mx_v = std::max(cx_v, width_ - cx_v);
                float my_v = std::max(cy_v, height_ - cy_v);
                float m_v = std::sqrt(SQR(mx_v) + SQR(my_v));
                knots_[0] = cx_d;
                knots_[1] = cy_d;
                knots_[2] = cx_v;
                knots_[3] = cy_v;
                knots_.push_back(m_d);
                knots_.push_back(m_v);
            }
        }
    }

    // 保存原始 width/height 供 DNG 中心换算使用（来自构造函数参数）
    int width_ = 0;
    int height_ = 0;

    bool ok() const { return data_.get(); }

    bool isCACorrectionAvailable() const
    {
        return data_.get() && data_->has_ca();
    }

    // ---- lensexif.cc:941-1008，逐行照搬 ----
    void correctDistortion(double &x, double &y, int cx, int cy,
                           double scale) const
    {
        if (!data_ || !data_->has_dist()) {
            x *= scale;
            y *= scale;
            return;
        }

        if (!is_dng_) {
            float xx = x + cx;
            float yy = y + cy;
            if (swap_xy_) {
                std::swap(xx, yy);
            }

            float ccx = xx - w2_;
            float ccy = yy - h2_;
            float rr = r_ * std::sqrt(SQR(ccx) + SQR(ccy));
            float dr = interpolate(dist_knots_, dist_, dist_r2_ ? SQR(rr) : rr);

            x = dr * ccx + w2_;
            y = dr * ccy + h2_;
            if (swap_xy_) {
                std::swap(x, y);
            }
            x -= cx;
            y -= cy;

            x *= scale;
            y *= scale;
        } else if (dist_.size() == 6) {
            float xx = x + cx;
            float yy = y + cy;
            if (swap_xy_) {
                std::swap(xx, yy);
            }

            const float cx1 = knots_[0];
            const float cy1 = knots_[1];
            const float m = knots_[4];

            const float dx = (xx - cx1) / m;
            const float dy = (yy - cy1) / m;
            const float dx2 = SQR(dx);
            const float dy2 = SQR(dy);
            const float r2 = dx2 + dy2;
            const float f =
                dist_[0] + r2 * (dist_[1] + r2 * (dist_[2] + r2 * dist_[3]));
            const float dx_r = f * dx;
            const float dy_r = f * dy;
            const float dxdy2 = 2 * dx * dy;
            const float dx_t = dist_[4] * dxdy2 + dist_[5] * (r2 + 2 * dx2);
            const float dy_t = dist_[5] * dxdy2 + dist_[4] * (r2 + 2 * dx2);

            x = cx1 + m * (dx_r + dx_t);
            y = cy1 + m * (dy_r + dy_t);

            if (swap_xy_) {
                std::swap(x, y);
            }
            x -= cx;
            y -= cy;

            x *= scale;
            y *= scale;
        }
    }

    // ---- lensexif.cc:1172-1195，逐行照搬 ----
    void correctCA(double &x, double &y, int cx, int cy, int channel) const
    {
        if (data_ && data_->has_ca()) {
            float xx = x + cx;
            float yy = y + cy;
            if (swap_xy_) {
                std::swap(xx, yy);
            }

            float ccx = xx - w2_;
            float ccy = yy - h2_;
            float dr = interpolate(knots_, ca_[channel],
                                   r_ * std::sqrt(SQR(ccx) + SQR(ccy)));

            x = dr * ccx + w2_;
            y = dr * ccy + h2_;
            if (swap_xy_) {
                std::swap(x, y);
            }
            x -= cx;
            y -= cy;
        }
    }

    // ---- lensexif.cc:1197-1238，逐行照搬（去 OMP pragma）----
    void processVignette(int width, int height, float **rawData) const
    {
        if (!data_ || !data_->has_vign()) {
            return;
        }

        if (!is_dng_) {
            for (int y = 0; y < height; ++y) {
                for (int x = 0; x < width; ++x) {
                    float cx = x - w2_;
                    float cy = y - h2_;
                    float sf = interpolate(knots_, vig_,
                                           r_ * std::sqrt(SQR(cx) + SQR(cy)));
                    rawData[y][x] /= SQR(sf);
                }
            }
        } else if (vig_.size() == 5) {
            const float cx = knots_[2];
            const float cy = knots_[3];
            const float m2 = 1.f / SQR(knots_[5]);

            for (int y = 0; y < height; ++y) {
                for (int x = 0; x < width; ++x) {
                    const float r2 = m2 * (SQR(x - cx) + SQR(y - cy));
                    const float g =
                        1.f +
                        r2 *
                            (vig_[0] +
                             r2 * (vig_[1] +
                                   r2 * (vig_[2] + r2 * (vig_[3] + r2 * vig_[4]))));
                    rawData[y][x] *= g;
                }
            }
        }
    }

    // ---- lensexif.cc:1091-1165，逐行照搬（去 verbose）----
    bool getDNGOpcodes(std::vector<unsigned char> &out,
                       int planes, bool with_vignette) const
    {
        // the data of a DNG is already expressed in opcodes
        if (!data_ || is_dng_) {
            return false;
        }
        const bool dist = data_->has_dist();
        const bool vign = with_vignette && data_->has_vign();
        if (!dist && !vign) {
            return false;
        }

        out.clear();
        put_u32(out, (dist ? 1 : 0) + (vign ? 1 : 0));
        constexpr uint32_t version = 0x01030000;
        constexpr uint32_t optional = 1;

        if (dist) {
            double err = 0;
            const auto k = fit_even_poly(
                4,
                [&](double r) {
                    return interpolate(dist_knots_, dist_, dist_r2_ ? r * r : r);
                },
                err);
            put_u32(out, 1); // WarpRectilinear
            put_u32(out, version);
            put_u32(out, optional);
            put_u32(out, 4 + planes * 6 * 8 + 2 * 8);
            put_u32(out, planes);
            for (int p = 0; p < planes; ++p) {
                for (int i = 0; i < 4; ++i) {
                    put_f64(out, k[i]);
                }
                put_f64(out, 0); // tangential
                put_f64(out, 0);
            }
            put_f64(out, 0.5); // centre
            put_f64(out, 0.5);
        }

        if (vign) {
            double err = 0;
            // gain = 1 + k0 r^2 + ... + k4 r^10, as applied by processVignette()
            auto k = fit_even_poly(
                6,
                [&](double r) {
                    const float sf = interpolate(knots_, vig_, r);
                    return 1.0 / SQR(sf);
                },
                err);
            put_u32(out, 3); // FixVignetteRadial
            put_u32(out, version);
            put_u32(out, optional);
            put_u32(out, 7 * 8);
            // k[0] is the constant term, the opcode has an implicit 1
            const double g0 = k[0];
            for (int i = 1; i < 6; ++i) {
                put_f64(out, k[i] / g0);
            }
            put_f64(out, 0.5);
            put_f64(out, 0.5);
        }
        return true;
    }
};

// ===========================================================================
// lensexif.cc:826-888 —— Fuji makernote 读系数逻辑（原构造函数内，纯计算部分）
// 参数化：调用方传入三个 makernote 字符串与 CropMode 值，内部逐行照搬解析。
// ===========================================================================
static FujiCorrectionData *build_fuji_from_makernotes(
    const std::string &distortion_params,
    const std::string &chromatic_params,
    const std::string &vignetting_params,
    const std::string &crop_mode)
{
    const auto getvec = [](const std::string &s) -> std::vector<float> {
        std::istringstream src(s);
        std::vector<float> ret;
        float val;
        while (src >> val) {
            ret.push_back(val);
        }
        return ret;
    };

    auto posd = getvec(distortion_params);
    auto posc = getvec(chromatic_params);
    auto posv = getvec(vignetting_params);

    // each table is [scale, N knots, N values (, N more values
    // for CA)], with N depending on the camera. The CA table
    // can have its own knots (e.g. no knot at 0).
    const size_t n = posd.empty() ? 0 : (posd.size() - 1) / 2;
    // the CA table has either the same knots or the same minus the
    // one at 0, and possibly a trailing extra value
    size_t nc = 0;
    for (size_t c : {n, n - 1}) {
        if (c >= 2 && !posc.empty() && posc.size() >= 1 + 3 * c &&
            posc.size() <= 2 + 3 * c) {
            nc = c;
            break;
        }
    }
    const auto same = [](float a, float b) {
        return std::abs(a - b) < 1e-4f;
    };
    bool ok = n >= 2 && posd.size() == 1 + 2 * n &&
              posv.size() == 1 + 2 * n && nc >= 2;
    for (size_t i = 0; ok && i < n; ++i) {
        ok = same(posd[i + 1], posv[i + 1]) &&
             (i == 0 || posd[i + 1] > posd[i]);
    }
    for (size_t i = 1; ok && i < nc; ++i) {
        ok = posc[i + 1] > posc[i];
    }

    if (ok) {
        FujiCorrectionData *fuji = new FujiCorrectionData();

        const std::vector<float> kc(posc.begin() + 1,
                                    posc.begin() + 1 + nc);
        const std::vector<float> cr(posc.begin() + 1 + nc,
                                    posc.begin() + 1 + 2 * nc);
        const std::vector<float> cb(posc.begin() + 1 + 2 * nc,
                                    posc.begin() + 1 + 3 * nc);
        fuji->knots.assign(posd.begin() + 1, posd.begin() + 1 + n);
        fuji->distortion.assign(posd.begin() + 1 + n, posd.end());
        fuji->vignetting.assign(posv.begin() + 1 + n, posv.end());
        for (size_t i = 0; i < n; ++i) {
            fuji->ca_r.push_back(
                interpolate(kc, cr, fuji->knots[i]));
            fuji->ca_b.push_back(
                interpolate(kc, cb, fuji->knots[i]));
        }

        // Account for the 1.25x crop modes in some Fuji cameras
        if (crop_mode == "2" || crop_mode == "4") {
            fuji->cropf = 1.25f;
        } else {
            fuji->cropf = 1;
        }
        return fuji;
    }
    return nullptr;
}

} // namespace

// ===========================================================================
// ArtTransformConfig —— iptransform.cc transformGeneral 主循环的参数化配置
// 字段与 ART transformGeneral / calcVignettingParams 里的变量一一对应。
// ===========================================================================
struct ArtTransformConfig {
    int cx, cy;             // transformGeneral 的 cx, cy
    int sx, sy;             // transformGeneral 的 sx, sy
    int oW, oH;             // 原始图像宽高（用于 w2/h2/maxRadius）
    double cost, sint;      // get_rotation() 的结果
    double ascale;          // getTransformAutoFill() 或 1.0 —— 即 correctDistortion 的 scale
    double distAmount;      // params->distortion.amount
    double chDist[3];       // enableCA ? [red, 0, blue] : {0,0,0}
    int highQuality;        // 高质量控制（决定三次/双线性、use_enc）
    int enableCA;
    int enableDistortion;
    int enableLCPDist;      // pLCPMap && params->lensProf.useDist
    int enableVignetting;
    double vig_w2, vig_h2;  // calcVignettingParams 的中心（像素坐标，未含 cx/cy）
    double v, b, mul;       // calcVignettingParams 的 v/b/mul
    int darkening;          // params->vignetting.amount <= 0
    double (*gradient_factor)(void *, double, double); // 可为 nullptr
    double (*pcv_factor)(void *, double, double);      // 可为 nullptr
    void *factor_ctx;
};

namespace {

// ---- iptransform.cc:37-98，逐行照搬 ----
float pow3(float x) { return x * x * x; }
float pow4(float x) { return (x * x) * (x * x); }

float pown(float x, int n)
{
    switch (n) {
    case 0:
        return 1;
    case 2:
        return x * x;
    case 4:
        return pow4(x);
    case 6:
        return (x * x) * pow4(x);
    case 8:
        return pow4(x) * pow4(x);
    default:
        return pow_F(x, n);
    }
}

float normn(float a, float b, int n)
{
    switch (n) {
    case 2:
        return sqrtf(a * a + b * b);
    case 4:
        return sqrtf(sqrtf(pow4(a) + pow4(b)));
    case 6:
        return sqrtf(xcbrtf(pow3(a) * pow3(a) + pow3(b) * pow3(b)));
    case 8:
        return sqrtf(sqrtf(sqrtf(pow4(a) * pow4(a) + pow4(b) * pow4(b))));
    default:
        return pow_F(pown(a, n) + pown(b, n), 1.f / n);
    }
}

template <class T1, class T2> inline T1 CLIPTOC(T1 a, T2 b, T2 c, bool &clipped)
{
    if (a >= b) {
        if (a <= c) {
            return a;
        } else {
            clipped = true;
            return c;
        }
    } else {
        clipped = true;
        return b;
    }
}

// ---- iptransform.cc:198-236（非 SIMD 分支），逐行照搬 ----
// Imagefloat 的 src->r(y,x) 用 r[y][x] 代替，数学不变。
inline void interpolateTransformCubic(const float *const *r,
                                      const float *const *g,
                                      const float *const *b,
                                      int xs, int ys, float Dx, float Dy,
                                      float &rr, float &gg, float &bb)
{
    constexpr float A = -0.85f;

    // Vertical
    const float t1Vert = A * (Dy - Dy * Dy);
    const float t2Vert = (3.f - 2.f * Dy) * Dy * Dy;
    const float w3Vert = t1Vert * Dy;
    const float w2Vert = t1Vert * Dy - t1Vert + t2Vert;
    const float w1Vert = 1.f - (t1Vert * Dy) - t2Vert;
    const float w0Vert = t1Vert - (t1Vert * Dy);

    float rv[4], gv[4], bv[4];
    for (int i = 0; i < 4; ++i) {
        rv[i] = w0Vert * r[ys][xs + i] + w1Vert * r[ys + 1][xs + i] +
                w2Vert * r[ys + 2][xs + i] +
                w3Vert * r[ys + 3][xs + i];
        gv[i] = w0Vert * g[ys][xs + i] + w1Vert * g[ys + 1][xs + i] +
                w2Vert * g[ys + 2][xs + i] +
                w3Vert * g[ys + 3][xs + i];
        bv[i] = w0Vert * b[ys][xs + i] + w1Vert * b[ys + 1][xs + i] +
                w2Vert * b[ys + 2][xs + i] +
                w3Vert * b[ys + 3][xs + i];
    }

    // Horizontal
    const float t1Hor = A * (Dx - Dx * Dx);
    const float t2Hor = (3.f - 2.f * Dx) * Dx * Dx;
    const float w3Hor = t1Hor * Dx;
    const float w2Hor = t1Hor * Dx - t1Hor + t2Hor;
    const float w1Hor = 1.f - (t1Hor * Dx) - t2Hor;
    const float w0Hor = t1Hor - (t1Hor * Dx);

    rr = (rv[0] * w0Hor + rv[1] * w1Hor + rv[2] * w2Hor + rv[3] * w3Hor);
    gg = (gv[0] * w0Hor + gv[1] * w1Hor + gv[2] * w2Hor + gv[3] * w3Hor);
    bb = (bv[0] * w0Hor + bv[1] * w1Hor + bv[2] * w2Hor + bv[3] * w3Hor);
}

// ---- iptransform.cc:271-300（非 SIMD 分支），逐行照搬 ----
inline void interpolateTransformChannelsCubic(const float *const *src, int xs,
                                              int ys, float Dx, float Dy,
                                              float &dest)
{
    constexpr float A = -0.85f;

    // Vertical
    const float t1Vert = A * (Dy - Dy * Dy);
    const float t2Vert = (3.f - 2.f * Dy) * Dy * Dy;
    const float w3Vert = t1Vert * Dy;
    const float w2Vert = t1Vert * Dy - t1Vert + t2Vert;
    const float w1Vert = 1.f - (t1Vert * Dy) - t2Vert;
    const float w0Vert = t1Vert - (t1Vert * Dy);

    float cv[4];
    for (int i = 0; i < 4; ++i) {
        cv[i] = w0Vert * src[ys][xs + i] + w1Vert * src[ys + 1][xs + i] +
                w2Vert * src[ys + 2][xs + i] + w3Vert * src[ys + 3][xs + i];
    }

    // Horizontal
    const float t1Hor = A * (Dx - Dx * Dx);
    const float t2Hor = (3.f - 2.f * Dx) * Dx * Dx;
    const float w3Hor = t1Hor * Dx;
    const float w2Hor = t1Hor * Dx - t1Hor + t2Hor;
    const float w1Hor = 1.f - (t1Hor * Dx) - t2Hor;
    const float w0Hor = t1Hor - (t1Hor * Dx);

    dest = (cv[0] * w0Hor + cv[1] * w1Hor + cv[2] * w2Hor + cv[3] * w3Hor);
}

// ===========================================================================
// iptransform.cc:1132-1390 —— transformGeneral 主循环（逐行照搬）
// 这是"correctDistortion 怎么被用来重采样整幅图像"的地方：
//   correctDistortion -> 居中 -> 旋转 -> 畸变 s -> CA -> 整数/小数拆分
//   -> 双三次（highQuality）/ 双线性 -> 暗角乘子。
// ===========================================================================
static void transform_general_impl(
    ExifLensCorrection *lenscorr,
    const float *const *src_r, const float *const *src_g,
    const float *const *src_b,
    float *const *dst_r, float *const *dst_g, float *const *dst_b,
    int trans_W, int trans_H, int orig_W, int orig_H,
    const ArtTransformConfig &cfg)
{
    const float *const *chOrig[3] = {src_r, src_g, src_b};
    float *const *chTrans[3] = {dst_r, dst_g, dst_b};

    double w2 = (double)cfg.oW / 2.0 - 0.5;
    double h2 = (double)cfg.oH / 2.0 - 0.5;
    double maxRadius = sqrt((double)(cfg.oW * cfg.oW + cfg.oH * cfg.oH)) / 2.0;

    const bool use_enc = cfg.highQuality != 0;
    constexpr float invalid = 0.f;

    bool darkening = cfg.darkening != 0;

    for (int y = 0; y < trans_H; y++) {
        for (int x = 0; x < trans_W; x++) {
            double x_d = x, y_d = y;

            if (cfg.enableLCPDist && lenscorr) {
                lenscorr->correctDistortion(x_d, y_d, cfg.cx, cfg.cy,
                                           cfg.ascale); // must be first transform
            } else {
                x_d *= cfg.ascale;
                y_d *= cfg.ascale;
            }

            x_d += cfg.ascale * (cfg.cx - w2); // centering x coord & scale
            y_d += cfg.ascale * (cfg.cy - h2); // centering y coord & scale

            double vig_x_d = 0., vig_y_d = 0.;

            if (cfg.enableVignetting) {
                vig_x_d =
                    cfg.ascale * (x + cfg.cx - cfg.vig_w2);
                vig_y_d =
                    cfg.ascale * (y + cfg.cy - cfg.vig_h2);
            }

            // rotate
            double Dxc = x_d * cfg.cost - y_d * cfg.sint;
            double Dyc = x_d * cfg.sint + y_d * cfg.cost;

            // distortion correction
            double s = 1;

            if (cfg.enableDistortion) {
                double r =
                    sqrt(Dxc * Dxc + Dyc * Dyc) / maxRadius; // sqrt is slow
                s = 1.0 - cfg.distAmount + cfg.distAmount * r;
            }

            double r2 = 0.;

            if (cfg.enableVignetting) {
                double vig_Dx = vig_x_d * cfg.cost - vig_y_d * cfg.sint;
                double vig_Dy = vig_x_d * cfg.sint + vig_y_d * cfg.cost;
                r2 = sqrt(vig_Dx * vig_Dx + vig_Dy * vig_Dy);
            }

            for (int c = 0; c < (cfg.enableCA ? 3 : 1); c++) {
                double Dx = Dxc * (s + cfg.chDist[c]);
                double Dy = Dyc * (s + cfg.chDist[c]);

                // de-center
                Dx += w2;
                Dy += h2;

                if (!(std::fabs(Dx) < 1e7 && std::fabs(Dy) < 1e7)) {
                    Dx = Dy = -1e7; // NaN/Inf/huge: invalid, (int) would be UB
                }

                // Extract integer and fractions of source screen coordinates
                int xc = (int)Dx;
                Dx -= (double)xc;
                xc -= cfg.sx;
                int yc = (int)Dy;
                Dy -= (double)yc;
                yc -= cfg.sy;

                // Convert only valid pixels
                if (yc >= 0 && yc < orig_H && xc >= 0 &&
                    xc < orig_W) {

                    // multiplier for vignetting correction
                    double vignmul = 1.0;

                    if (cfg.enableVignetting) {
                        if (darkening) {
                            vignmul /= std::max(
                                cfg.v + cfg.mul * tanh(cfg.b * (maxRadius - s * r2) /
                                                       maxRadius),
                                0.001);
                        } else {
                            vignmul *=
                                (cfg.v + cfg.mul * tanh(cfg.b * (maxRadius - s * r2) /
                                                        maxRadius));
                        }
                    }

                    if (cfg.gradient_factor) {
                        vignmul *= cfg.gradient_factor(cfg.factor_ctx,
                                                       cfg.cx + x, cfg.cy + y);
                    }
                    if (cfg.pcv_factor) {
                        vignmul *= cfg.pcv_factor(cfg.factor_ctx,
                                                  cfg.cx + x, cfg.cy + y);
                    }

                    if (use_enc) {
                        vignmul = vignmul > 0.f ? xcbrtf((float)vignmul) : 0.f;
                    }

                    if (yc > 0 && yc < orig_H - 2 && xc > 0 &&
                        xc < orig_W - 2) {
                        // all interpolation pixels inside image
                        if (!cfg.highQuality) {
                            dst_r[y][x] =
                                vignmul *
                                (src_r[yc][xc] * (1.0 - Dx) * (1.0 - Dy) +
                                 src_r[yc][xc + 1] * Dx * (1.0 - Dy) +
                                 src_r[yc + 1][xc] * (1.0 - Dx) * Dy +
                                 src_r[yc + 1][xc + 1] * Dx * Dy);
                            dst_g[y][x] =
                                vignmul *
                                (src_g[yc][xc] * (1.0 - Dx) * (1.0 - Dy) +
                                 src_g[yc][xc + 1] * Dx * (1.0 - Dy) +
                                 src_g[yc + 1][xc] * (1.0 - Dx) * Dy +
                                 src_g[yc + 1][xc + 1] * Dx * Dy);
                            dst_b[y][x] =
                                vignmul *
                                (src_b[yc][xc] * (1.0 - Dx) * (1.0 - Dy) +
                                 src_b[yc][xc + 1] * Dx * (1.0 - Dy) +
                                 src_b[yc + 1][xc] * (1.0 - Dx) * Dy +
                                 src_b[yc + 1][xc + 1] * Dx * Dy);
                        } else if (cfg.enableCA) {
                            interpolateTransformChannelsCubic(chOrig[c], xc - 1,
                                                               yc - 1,
                                                               (float)Dx, (float)Dy,
                                                               chTrans[c][y][x]);
                            chTrans[c][y][x] *= vignmul;
                        } else {
                            interpolateTransformCubic(
                                src_r, src_g, src_b, xc - 1, yc - 1,
                                (float)Dx, (float)Dy,
                                dst_r[y][x], dst_g[y][x], dst_b[y][x]);
                            dst_r[y][x] *= vignmul;
                            dst_g[y][x] *= vignmul;
                            dst_b[y][x] *= vignmul;
                        }
                    } else {
                        // edge pixels
                        int y1 = LIM(yc, 0, orig_H - 1);
                        int y2 = LIM(yc + 1, 0, orig_H - 1);
                        int x1 = LIM(xc, 0, orig_W - 1);
                        int x2 = LIM(xc + 1, 0, orig_W - 1);

                        if (cfg.enableCA) {
                            chTrans[c][y][x] =
                                vignmul *
                                (chOrig[c][y1][x1] * (1.0 - Dx) * (1.0 - Dy) +
                                 chOrig[c][y1][x2] * Dx * (1.0 - Dy) +
                                 chOrig[c][y2][x1] * (1.0 - Dx) * Dy +
                                 chOrig[c][y2][x2] * Dx * Dy);
                        } else {
                            dst_r[y][x] =
                                (src_r[y1][x1] * (1.0 - Dx) * (1.0 - Dy) +
                                 src_r[y1][x2] * Dx * (1.0 - Dy) +
                                 src_r[y2][x1] * (1.0 - Dx) * Dy +
                                 src_r[y2][x2] * Dx * Dy);
                            dst_g[y][x] =
                                (src_g[y1][x1] * (1.0 - Dx) * (1.0 - Dy) +
                                 src_g[y1][x2] * Dx * (1.0 - Dy) +
                                 src_g[y2][x1] * (1.0 - Dx) * Dy +
                                 src_g[y2][x2] * Dx * Dy);
                            dst_b[y][x] =
                                (src_b[y1][x1] * (1.0 - Dx) * (1.0 - Dy) +
                                 src_b[y1][x2] * Dx * (1.0 - Dy) +
                                 src_b[y2][x1] * (1.0 - Dx) * Dy +
                                 src_b[y2][x2] * Dx * Dy);
                            dst_r[y][x] *= vignmul;
                            dst_g[y][x] *= vignmul;
                            dst_b[y][x] *= vignmul;
                        }
                    }
                } else {
                    if (cfg.enableCA) {
                        // not valid (source pixel x,y not inside source image,
                        // etc.)
                        chTrans[c][y][x] = invalid;
                    } else {
                        dst_r[y][x] = invalid;
                        dst_g[y][x] = invalid;
                        dst_b[y][x] = invalid;
                    }
                }
            }
        }
    }
}

// ===========================================================================
// iptransform.cc:1392-1459 —— transformLCPCAOnly（逐行照搬）
// ===========================================================================
static void transform_lcp_ca_only_impl(
    ExifLensCorrection *lenscorr,
    const float *const *src_r, const float *const *src_g,
    const float *const *src_b,
    float *const *dst_r, float *const *dst_g, float *const *dst_b,
    int trans_W, int trans_H, int orig_W, int orig_H,
    int cx, int cy)
{
    const float *const *chOrig[3] = {src_r, src_g, src_b};
    float *const *chTrans[3] = {dst_r, dst_g, dst_b};

    for (int y = 0; y < trans_H; y++) {
        for (int x = 0; x < trans_W; x++) {
            for (int c = 0; c < 3; c++) {
                double Dx = x;
                double Dy = y;

                lenscorr->correctCA(Dx, Dy, cx, cy, c);

                // Extract integer and fractions of coordinates
                int xc = (int)Dx;
                Dx -= (double)xc;
                int yc = (int)Dy;
                Dy -= (double)yc;

                // Convert only valid pixels
                if (yc >= 0 && yc < orig_H && xc >= 0 &&
                    xc < orig_W) {

                    if (yc > 0 && yc < orig_H - 2 && xc > 0 &&
                        xc < orig_W - 2) {
                        // all interpolation pixels inside image
                        interpolateTransformChannelsCubic(chOrig[c], xc - 1,
                                                          yc - 1, (float)Dx,
                                                          (float)Dy,
                                                          chTrans[c][y][x]);
                    } else {
                        // edge pixels
                        int y1 = LIM(yc, 0, orig_H - 1);
                        int y2 = LIM(yc + 1, 0, orig_H - 1);
                        int x1 = LIM(xc, 0, orig_W - 1);
                        int x2 = LIM(xc + 1, 0, orig_W - 1);

                        chTrans[c][y][x] =
                            chOrig[c][y1][x1] * (1.0 - Dx) * (1.0 - Dy) +
                            chOrig[c][y1][x2] * Dx * (1.0 - Dy) +
                            chOrig[c][y2][x1] * (1.0 - Dx) * Dy +
                            chOrig[c][y2][x2] * Dx * Dy;
                    }
                } else {
                    // not valid (source pixel x,y not inside source image,
                    // etc.)
                    chTrans[c][y][x] = -1.f;
                }
            }
        }
    }
}

// ===========================================================================
// iptransform.cc:393-481 —— transCoord（点集坐标变换，逐行照搬）
// ===========================================================================
static bool trans_coord_impl(
    int W, int H, const double *src_xy, int n,
    double *red_xy, double *green_xy, double *blue_xy,
    ExifLensCorrection *lenscorr, bool use_lcp_dist,
    double ascaleDef, double cost, double sint,
    double distAmount, double ca_red, double ca_blue)
{
    bool clipped = false;

    if (!use_lcp_dist && distAmount == 0 && ca_red == 0 && ca_blue == 0 &&
        sint == 0 && cost == 1) {
        for (int i = 0; i < n; i++) {
            red_xy[2 * i] = green_xy[2 * i] = blue_xy[2 * i] = src_xy[2 * i];
            red_xy[2 * i + 1] = green_xy[2 * i + 1] = blue_xy[2 * i + 1] =
                src_xy[2 * i + 1];
        }
        return clipped;
    }

    double oW = W, oH = H;
    double w2 = (double)oW / 2.0 - 0.5;
    double h2 = (double)oH / 2.0 - 0.5;
    double maxRadius = sqrt((double)(oW * oW + oH * oH)) / 2;

    bool needsDist = distAmount != 0;
    double ascale = ascaleDef > 0 ? ascaleDef : 1.0;

    for (int i = 0; i < n; i++) {
        double x_d = src_xy[2 * i], y_d = src_xy[2 * i + 1];

        if (use_lcp_dist && lenscorr) {
            lenscorr->correctDistortion(x_d, y_d, 0, 0, ascale);
        } else {
            x_d *= ascale;
            y_d *= ascale;
        }

        x_d += ascale * (0 - w2); // centering x coord & scale
        y_d += ascale * (0 - h2); // centering y coord & scale

        // rotate
        double Dx = x_d * cost - y_d * sint;
        double Dy = x_d * sint + y_d * cost;

        // distortion correction
        double s = 1;

        if (needsDist) {
            double r = sqrt(Dx * Dx + Dy * Dy) / maxRadius; // sqrt is slow
            s = 1.0 - distAmount + distAmount * r;
        }

        // LCP CA is not reflected in preview (and very small), so don't add it
        // here

        red_xy[2 * i] = CLIPTOC(Dx * (s + ca_red) + w2, 0, W - 1, clipped);
        red_xy[2 * i + 1] = CLIPTOC(Dy * (s + ca_red) + h2, 0, H - 1, clipped);
        green_xy[2 * i] = CLIPTOC(Dx * s + w2, 0, W - 1, clipped);
        green_xy[2 * i + 1] = CLIPTOC(Dy * s + h2, 0, H - 1, clipped);
        blue_xy[2 * i] = CLIPTOC(Dx * (s + ca_blue) + w2, 0, W - 1, clipped);
        blue_xy[2 * i + 1] = CLIPTOC(Dy * (s + ca_blue) + h2, 0, H - 1, clipped);
    }

    return clipped;
}

// ===========================================================================
// 补搬：ART autofill 缩放计算链（Coord2D 版）
//   iptransform.cc:393-481  transCoord（点集坐标变换）
//   iptransform.cc:484-582  transCoord（裁剪窗口重载）
//   iptransform.cc:1461-1488 getTransformAutoFill
// 逐行照搬坐标计算步骤；params-> 导出的量全部参数化到 ArtTransCoordParams；
// LensCorrection* 用 ExifLensCorrection* 替代，correctDistortion 直接复用已有方法。
// ===========================================================================

// ---- coord2d.h:23-34 —— Coord2D 最小版，照搬 ----
class Coord2D {
public:
    double x, y;
    Coord2D(double x_, double y_) : x(x_), y(y_) {}
    Coord2D() : x(0), y(0) {}
    void set(double x_, double y_)
    {
        x = x_;
        y = y_;
    }
};

// ART ImProcFunctions 里从 params-> 读取、但本桥接由调用方注入的量。
// 字段名与 ART 中的表达式一一对应。
struct ArtTransCoordParams {
    bool needCA;           // params->cacorrection.enabled && (|red|>1e-15 || |blue|>1e-15)
    bool needDistortion;   // params->distortion.enabled && |amount|>1e-15
    bool needRotation;     // params->rotate.enabled && |degree|>1e-15
    bool needPerspective;  // params->perspective.enabled && 非零单项
    bool useDist;          // params->lensProf.useDist
    bool autofill;         // params->commonTrans.autofill
    double distAmount;     // params->distortion.amount
    double caRed;          // params->cacorrection.red
    double caBlue;         // params->cacorrection.blue
    double cost, sint;     // get_rotation(params, cost, sint)
};

static double getTransformAutoFill(int oW, int oH, ExifLensCorrection *pLCPMap,
                                   const ArtTransCoordParams &P);

// ---- iptransform.cc:393-481 —— transCoord（点集坐标变换，逐行照搬）----
static bool transCoord(int W, int H, const std::vector<Coord2D> &src,
                       std::vector<Coord2D> &red,
                       std::vector<Coord2D> &green,
                       std::vector<Coord2D> &blue, double ascaleDef,
                       ExifLensCorrection *pLCPMap,
                       const ArtTransCoordParams &P)
{
    // 把 params-> 导出的量还原成 ART 里的局部变量名，下面的坐标计算与 ART 逐行一致
    const bool needCA = P.needCA;
    const bool needDistortion = P.needDistortion;
    const bool needRotation = P.needRotation;
    const bool needPerspective = P.needPerspective;
    const bool useDist = P.useDist;
    const bool autofill = P.autofill;
    const double distAmount = P.distAmount;
    const double caRed = P.caRed;
    const double caBlue = P.caBlue;
    const double cost = P.cost;
    const double sint = P.sint;

    bool clipped = false;

    red.clear();
    green.clear();
    blue.clear();

    if (!needCA && !needDistortion && !needRotation && !needPerspective &&
        (!useDist || pLCPMap == nullptr)) {
        for (size_t i = 0; i < src.size(); i++) {
            red.push_back(Coord2D(src[i].x, src[i].y));
            green.push_back(Coord2D(src[i].x, src[i].y));
            blue.push_back(Coord2D(src[i].x, src[i].y));
        }

        return clipped;
    }

    double oW = W, oH = H;
    double w2 = (double)oW / 2.0 - 0.5;
    double h2 = (double)oH / 2.0 - 0.5;
    double maxRadius = sqrt((double)(oW * oW + oH * oH)) / 2;

    // auxiliary variables for distortion correction
    bool needsDist = needDistortion; // for performance

    // auxiliary variables for rotation
    // cost, sint 由 get_rotation() 算出后由调用方经 P 注入

    double ascale = ascaleDef > 0 ? ascaleDef
                                  : (autofill
                                         ? getTransformAutoFill((int)oW, (int)oH,
                                                                pLCPMap, P)
                                         : 1.0);

    for (size_t i = 0; i < src.size(); i++) {
        double x_d = src[i].x, y_d = src[i].y;

        if (pLCPMap && useDist) {
            pLCPMap->correctDistortion(x_d, y_d, 0, 0, ascale);
        } else {
            x_d *= ascale;
            y_d *= ascale;
        }

        x_d += ascale * (0 - w2); // centering x coord & scale
        y_d += ascale * (0 - h2); // centering y coord & scale

        // rotate
        double Dx = x_d * cost - y_d * sint;
        double Dy = x_d * sint + y_d * cost;

        // distortion correction
        double s = 1;

        if (needsDist) {
            double r = sqrt(Dx * Dx + Dy * Dy) / maxRadius; // sqrt is slow
            s = 1.0 - distAmount + distAmount * r;
        }

        // LCP CA is not reflected in preview (and very small), so don't add it
        // here

        red.push_back(Coord2D(Dx * (s + caRed) + w2, Dy * (s + caRed) + h2));
        green.push_back(Coord2D(Dx * s + w2, Dy * s + h2));
        blue.push_back(Coord2D(Dx * (s + caBlue) + w2, Dy * (s + caBlue) + h2));
    }

    // Clip all points and track if they were any corrections
    for (size_t i = 0; i < src.size(); i++) {
        red[i].x = CLIPTOC(red[i].x, 0, W - 1, clipped);
        red[i].y = CLIPTOC(red[i].y, 0, H - 1, clipped);
        green[i].x = CLIPTOC(green[i].x, 0, W - 1, clipped);
        green[i].y = CLIPTOC(green[i].y, 0, H - 1, clipped);
        blue[i].x = CLIPTOC(blue[i].x, 0, W - 1, clipped);
        blue[i].y = CLIPTOC(blue[i].y, 0, H - 1, clipped);
    }

    return clipped;
}

// ---- iptransform.cc:484-582 —— transCoord（裁剪窗口重载，逐行照搬）----
static bool transCoord(int W, int H, int x, int y, int w, int h,
                       int &xv, int &yv, int &wv, int &hv,
                       double ascaleDef, ExifLensCorrection *pLCPMap,
                       const ArtTransCoordParams &P)
{
    const int DivisionsPerBorder = 32;

    int x1 = x, y1 = y;
    int x2 = x1 + w - 1;
    int y2 = y1 + h - 1;

    // Build all edge points and half-way points
    std::vector<Coord2D> corners(8);
    corners[0].set(x1, y1);
    corners[1].set(x1, y2);
    corners[2].set(x2, y2);
    corners[3].set(x2, y1);
    corners[4].set((x1 + x2) / 2, y1);
    corners[5].set((x1 + x2) / 2, y2);
    corners[6].set(x1, (y1 + y2) / 2);
    corners[7].set(x2, (y1 + y2) / 2);

    // Add several steps inbetween
    int xstep = (x2 - x1) / DivisionsPerBorder;

    if (xstep < 1) {
        xstep = 1;
    }

    for (int i = x1 + xstep; i <= x2 - xstep; i += xstep) {
        corners.push_back(Coord2D(i, y1));
        corners.push_back(Coord2D(i, y2));
    }

    int ystep = (y2 - y1) / DivisionsPerBorder;

    if (ystep < 1) {
        ystep = 1;
    }

    for (int i = y1 + ystep; i <= y2 - ystep; i += ystep) {
        corners.push_back(Coord2D(x1, i));
        corners.push_back(Coord2D(x2, i));
    }

    std::vector<Coord2D> r, g, b;

    bool clipped = transCoord(W, H, corners, r, g, b, ascaleDef, pLCPMap, P);

    // Merge all R G Bs into one X/Y pool
    std::vector<Coord2D> transCorners;
    transCorners.insert(transCorners.end(), r.begin(), r.end());
    transCorners.insert(transCorners.end(), g.begin(), g.end());
    transCorners.insert(transCorners.end(), b.begin(), b.end());

    // find the min/max of all coordinates, so the borders
    double x1d = transCorners[0].x;

    for (size_t i = 1; i < transCorners.size(); i++)
        if (transCorners[i].x < x1d) {
            x1d = transCorners[i].x;
        }

    int x1v = (int)(x1d);

    double y1d = transCorners[0].y;

    for (size_t i = 1; i < transCorners.size(); i++)
        if (transCorners[i].y < y1d) {
            y1d = transCorners[i].y;
        }

    int y1v = (int)(y1d);

    double x2d = transCorners[0].x;

    for (size_t i = 1; i < transCorners.size(); i++)
        if (transCorners[i].x > x2d) {
            x2d = transCorners[i].x;
        }

    int x2v = (int)ceil(x2d);

    double y2d = transCorners[0].y;

    for (size_t i = 1; i < transCorners.size(); i++)
        if (transCorners[i].y > y2d) {
            y2d = transCorners[i].y;
        }

    int y2v = (int)ceil(y2d);

    xv = x1v;
    yv = y1v;
    wv = x2v - x1v + 1;
    hv = y2v - y1v + 1;

    return clipped;
}

// ---- iptransform.cc:1461-1488 —— getTransformAutoFill（逐行照搬）----
static double getTransformAutoFill(int oW, int oH,
                                   ExifLensCorrection *pLCPMap,
                                   const ArtTransCoordParams &P)
{
    if (!P.needCA && !P.needDistortion && !P.needRotation &&
        !P.needPerspective &&
        (!P.useDist || pLCPMap == nullptr)) {
        return 1;
    }

    double scaleU = 2,
           scaleL = 0.001; // upper and lower border, iterate inbetween

    do {
        double scale = (scaleU + scaleL) * 0.5;

        int orx, ory, orw, orh;
        bool clipped = transCoord(oW, oH, 0, 0, oW, oH, orx, ory, orw, orh,
                                  scale, pLCPMap, P);

        if (clipped) {
            scaleU = scale;
        } else {
            scaleL = scale;
        }
    } while (scaleU - scaleL > 0.001);

    return scaleL;
}

// ===========================================================================
// iptransform.cc:304-378 —— transform_perspective（逐行照搬）
// PerspectiveCorrection 由回调注入：persp(ctx, Dx, Dy) 等价于 pc(Dx, Dy)；
// 回调为 nullptr 时是恒等变换。
// ===========================================================================
static void transform_perspective_impl(
    void *persp_ctx, void (*persp)(void *, double &, double &),
    const float *const *src_r, const float *const *src_g,
    const float *const *src_b,
    float *const *dst_r, float *const *dst_g, float *const *dst_b,
    int W, int H, int orig_W, int orig_H,
    int cx, int cy, int sx, int sy, double s)
{
    constexpr float invalid = 0.f;

    for (int y = 0; y < H; ++y) {
        for (int x = 0; x < W; ++x) {
            double Dx = (x + cx) * s;
            double Dy = (y + cy) * s;
            if (persp) {
                persp(persp_ctx, Dx, Dy);
            }
            Dx /= s;
            Dy /= s;
            Dx -= sx;
            Dy -= sy;

            if (!(std::fabs(Dx) < 1e7 && std::fabs(Dy) < 1e7)) {
                Dx = Dy = -1e7; // NaN/Inf/huge: invalid, and (int) would be UB
            }

            // Extract integer and fractions of source screen coordinates
            int xc = Dx;
            Dx -= xc;
            int yc = Dy;
            Dy -= yc;

            // Convert only valid pixels
            if (yc >= 0 && yc < orig_H && xc >= 0 && xc < orig_W) {
                if (yc > 0 && yc < orig_H - 2 && xc > 0 && xc < orig_W - 2) {
                    // all interpolation pixels inside image
                    interpolateTransformCubic(src_r, src_g, src_b, xc - 1,
                                              yc - 1, (float)Dx, (float)Dy,
                                              dst_r[y][x], dst_g[y][x],
                                              dst_b[y][x]);
                } else {
                    // edge pixels
                    int y1 = LIM(yc, 0, orig_H - 1);
                    int y2 = LIM(yc + 1, 0, orig_H - 1);
                    int x1 = LIM(xc, 0, orig_W - 1);
                    int x2 = LIM(xc + 1, 0, orig_W - 1);

                    dst_r[y][x] = (src_r[y1][x1] * (1.0 - Dx) * (1.0 - Dy) +
                                   src_r[y1][x2] * Dx * (1.0 - Dy) +
                                   src_r[y2][x1] * (1.0 - Dx) * Dy +
                                   src_r[y2][x2] * Dx * Dy);
                    dst_g[y][x] = (src_g[y1][x1] * (1.0 - Dx) * (1.0 - Dy) +
                                   src_g[y1][x2] * Dx * (1.0 - Dy) +
                                   src_g[y2][x1] * (1.0 - Dx) * Dy +
                                   src_g[y2][x2] * Dx * Dy);
                    dst_b[y][x] = (src_b[y1][x1] * (1.0 - Dx) * (1.0 - Dy) +
                                   src_b[y1][x2] * Dx * (1.0 - Dy) +
                                   src_b[y2][x1] * (1.0 - Dx) * Dy +
                                   src_b[y2][x2] * Dx * Dy);
                }
            } else {
                dst_r[y][x] = invalid;
                dst_g[y][x] = invalid;
                dst_b[y][x] = invalid;
            }
        }
    }
}

} // namespace

// ===========================================================================
// C ABI 入口
// ===========================================================================
extern "C" {

// 构造：rawRotationDeg>=0 时 ART 用 (coarse.rotate+rawRotationDeg)%360 判定 swap
int artalgo_lenscorr_swap_xy_from_rotation(int coarse_rotate,
                                           int raw_rotation_deg)
{
    if (raw_rotation_deg < 0) {
        return 0;
    }
    int rot = (coarse_rotate + raw_rotation_deg) % 360;
    return (rot == 90 || rot == 270) ? 1 : 0;
}

// ---- Olympus：distortion[4] 即 Exif.OlympusIp.0x150a 的 4 个 float；
//      cacorr[6] 即 0x150c 的 6 个 float（ca_ok=0 时内部清零）----
void *artalgo_lenscorr_new_olympus(const float distortion[4],
                                   const float cacorr[6], int ca_ok,
                                   int swap_xy, int width, int height)
{
    OlympusCorrectionData *d = new OlympusCorrectionData();
    for (int i = 0; i < 4; ++i) {
        d->distortion[i] = distortion[i];
    }
    for (int i = 0; i < 6; ++i) {
        d->cacorr[i] = ca_ok ? cacorr[i] : 0.f;
    }
    d->ca_ok = ca_ok != 0;

    ExifLensCorrection *c = new ExifLensCorrection();
    c->width_ = width;
    c->height_ = height;
    c->init_geometry(width, height, swap_xy != 0);
    c->data_.reset(d);
    c->init_coeffs();
    return c;
}

// ---- Sony：posd/posc/posv 是 tag 0x7037/0x7035/0x7032 读出的 float 数组，
//      格式 [n, values...]（CA 为 [2n, n red, n blue]）----
void *artalgo_lenscorr_new_sony(const float *posd, int nposd,
                                const float *posc, int nposc,
                                const float *posv, int nposv,
                                int swap_xy, int width, int height)
{
    SonyCorrectionData *d = SonyCorrectionData::parse(
        std::vector<float>(posd, posd + nposd),
        std::vector<float>(posc, posc + nposc),
        std::vector<float>(posv, posv + nposv));
    ExifLensCorrection *c = new ExifLensCorrection();
    c->width_ = width;
    c->height_ = height;
    c->init_geometry(width, height, swap_xy != 0);
    c->data_.reset(d);
    c->init_coeffs();
    return c;
}

// ---- Fuji：三个 makernote 字符串（"distortion params"/"CA params"/
//      "vignetting params"）由调用方从 EXIF 取得，crop_mode 是 "CropMode" 值 ----
void *artalgo_lenscorr_new_fuji(const char *distortion_params,
                                const char *chromatic_params,
                                const char *vignetting_params,
                                const char *crop_mode,
                                int swap_xy, int width, int height)
{
    FujiCorrectionData *d = build_fuji_from_makernotes(
        distortion_params ? distortion_params : "",
        chromatic_params ? chromatic_params : "",
        vignetting_params ? vignetting_params : "",
        crop_mode ? crop_mode : "");
    ExifLensCorrection *c = new ExifLensCorrection();
    c->width_ = width;
    c->height_ = height;
    c->init_geometry(width, height, swap_xy != 0);
    c->data_.reset(d);
    c->init_coeffs();
    return c;
}

// ---- Nikon Z 系列：多项式系数（最高次在前，隐含常数 1）----
void *artalgo_lenscorr_new_nikon(const float *dist_k, int nd,
                                 const float *vig_c, int nv,
                                 const float *ca_k0, int nk0,
                                 const float *ca_k1, int nk1,
                                 float ca_s0, float ca_s1, int ca_ok,
                                 int swap_xy, int width, int height)
{
    NikonCorrectionData *d = new NikonCorrectionData();
    d->dist_k.assign(dist_k, dist_k + nd);
    d->vig_c.assign(vig_c, vig_c + nv);
    d->ca_k[0].assign(ca_k0, ca_k0 + nk0);
    d->ca_k[1].assign(ca_k1, ca_k1 + nk1);
    d->ca_s[0] = ca_s0;
    d->ca_s[1] = ca_s1;
    d->ca_ok = ca_ok != 0;
    ExifLensCorrection *c = new ExifLensCorrection();
    c->width_ = width;
    c->height_ = height;
    c->init_geometry(width, height, swap_xy != 0);
    c->data_.reset(d);
    c->init_coeffs();
    return c;
}

// ---- DNG：显式系数版本（cx/cy/cx_v/cy_v 为 0..1 归一化中心）----
void *artalgo_lenscorr_new_dng(float cx_d, float cy_d,
                               float cx_v, float cy_v,
                               const double warp[6], const double vig[5],
                               int has_warp, int has_vig,
                               int swap_xy, int width, int height)
{
    DNGCorrectionData *d = new DNGCorrectionData();
    d->cx_d = cx_d;
    d->cy_d = cy_d;
    d->cx_v = cx_v;
    d->cy_v = cy_v;
    if (has_warp) {
        d->warp_rectilinear.assign(warp, warp + 6);
    }
    if (has_vig) {
        d->vignette_radial.assign(vig, vig + 5);
    }
    ExifLensCorrection *c = new ExifLensCorrection();
    c->width_ = width;
    c->height_ = height;
    c->init_geometry(width, height, swap_xy != 0);
    c->data_.reset(d);
    c->init_coeffs();
    return c;
}

// ---- DNG：原始 OpcodeList3 字节（调用方从 EXIF 取出的 big-endian blob）----
void *artalgo_lenscorr_new_dng_from_opcodes(const unsigned char *buf, int len,
                                            int swap_xy,
                                            int width, int height)
{
    DNGCorrectionData *d =
        DNGCorrectionData::parse(std::vector<byte>(buf, buf + len));
    ExifLensCorrection *c = new ExifLensCorrection();
    c->width_ = width;
    c->height_ = height;
    c->init_geometry(width, height, swap_xy != 0);
    c->data_.reset(d);
    c->init_coeffs();
    return c;
}

// ---- Nikon：原始 0xc7d5 blob ----
void *artalgo_lenscorr_new_nikon_from_blob(const unsigned char *buf, int len,
                                           int swap_xy,
                                           int width, int height)
{
    NikonCorrectionData *d =
        NikonCorrectionData::parse(std::vector<byte>(buf, buf + len));
    ExifLensCorrection *c = new ExifLensCorrection();
    c->width_ = width;
    c->height_ = height;
    c->init_geometry(width, height, swap_xy != 0);
    c->data_.reset(d);
    c->init_coeffs();
    return c;
}

void artalgo_lenscorr_delete(void *ctx)
{
    delete static_cast<ExifLensCorrection *>(ctx);
}

int artalgo_lenscorr_ok(void *ctx)
{
    return ctx && static_cast<ExifLensCorrection *>(ctx)->ok() ? 1 : 0;
}

int artalgo_lenscorr_is_dng(void *ctx)
{
    return ctx && static_cast<ExifLensCorrection *>(ctx)->is_dng_ ? 1 : 0;
}

int artalgo_lenscorr_has_ca(void *ctx)
{
    return ctx && static_cast<ExifLensCorrection *>(ctx)
                      ->isCACorrectionAvailable()
               ? 1
               : 0;
}

// 返回构造函数算出的几何参数（w2 = width/2, h2 = height/2,
// r = 1/sqrt(w2^2+h2^2)，已考虑 swap_xy）
void artalgo_lenscorr_get_geometry(void *ctx, float *w2, float *h2, float *r)
{
    ExifLensCorrection *c = static_cast<ExifLensCorrection *>(ctx);
    if (!c) {
        return;
    }
    if (w2) *w2 = c->w2_;
    if (h2) *h2 = c->h2_;
    if (r) *r = c->r_;
}

// 单点变换：完全等价于 ExifLensCorrection::correctDistortion
void artalgo_lenscorr_correct_distortion(void *ctx, double *x, double *y,
                                         int cx, int cy, double scale)
{
    if (!ctx || !x || !y) {
        return;
    }
    static_cast<ExifLensCorrection *>(ctx)->correctDistortion(*x, *y, cx, cy,
                                                              scale);
}

void artalgo_lenscorr_correct_ca(void *ctx, double *x, double *y,
                                 int cx, int cy, int channel)
{
    if (!ctx || !x || !y) {
        return;
    }
    static_cast<ExifLensCorrection *>(ctx)->correctCA(*x, *y, cx, cy, channel);
}

// 整幅图的畸变采样坐标图（输出 out_map_x/y 各 W*H）
void artalgo_lenscorr_generate_distortion_map(void *ctx, int W, int H,
                                              int cx, int cy, double scale,
                                              float *out_map_x,
                                              float *out_map_y)
{
    if (!ctx || !out_map_x || !out_map_y) {
        return;
    }
    ExifLensCorrection *c = static_cast<ExifLensCorrection *>(ctx);
    for (int y = 0; y < H; ++y) {
        for (int x = 0; x < W; ++x) {
            double px = x, py = y;
            c->correctDistortion(px, py, cx, cy, scale);
            out_map_x[y * W + x] = (float)px;
            out_map_y[y * W + x] = (float)py;
        }
    }
}

void artalgo_lenscorr_generate_ca_map(void *ctx, int W, int H,
                                      int cx, int cy, int channel,
                                      float *out_map_x, float *out_map_y)
{
    if (!ctx || !out_map_x || !out_map_y) {
        return;
    }
    ExifLensCorrection *c = static_cast<ExifLensCorrection *>(ctx);
    for (int y = 0; y < H; ++y) {
        for (int x = 0; x < W; ++x) {
            double px = x, py = y;
            c->correctCA(px, py, cx, cy, channel);
            out_map_x[y * W + x] = (float)px;
            out_map_y[y * W + x] = (float)py;
        }
    }
}

// 用户要求的便捷 ABI：给定 Olympus distortion[4]，直接生成坐标图。
void artalgo_olympus_undistort_coords(const float distortion[4], int W, int H,
                                      float *out_map_x, float *out_map_y)
{
    const float zero[6] = {0, 0, 0, 0, 0, 0};
    void *ctx = artalgo_lenscorr_new_olympus(distortion, zero, 0, 0, W, H);
    // ART 的 ascale 由调用方决定；便捷入口按 autofill 关闭（scale=1.0）。
    artalgo_lenscorr_generate_distortion_map(ctx, W, H, 0, 0, 1.0,
                                             out_map_x, out_map_y);
    artalgo_lenscorr_delete(ctx);
}

// 暗角：rawData 为 height 个行指针（可指向调用方的 0..65535 数据）
void artalgo_lenscorr_process_vignette(void *ctx, int width, int height,
                                       float **rawData)
{
    if (ctx) {
        static_cast<ExifLensCorrection *>(ctx)->processVignette(width, height,
                                                                rawData);
    }
}

void artalgo_lenscorr_process_vignette_flat(void *ctx, int width, int height,
                                            float *rawData)
{
    if (!ctx || !rawData) {
        return;
    }
    std::vector<float *> rows((size_t)height);
    for (int y = 0; y < height; ++y) {
        rows[y] = rawData + (size_t)y * (size_t)width;
    }
    static_cast<ExifLensCorrection *>(ctx)->processVignette(width, height,
                                                            rows.data());
}

// DNG OpcodeList3 输出；返回写入的字节数（0 表示无可转换内容）
int artalgo_lenscorr_get_dng_opcodes(void *ctx, int planes, int with_vignette,
                                     unsigned char *out, int cap)
{
    if (!ctx) {
        return 0;
    }
    std::vector<unsigned char> tmp;
    if (!static_cast<ExifLensCorrection *>(ctx)->getDNGOpcodes(
            tmp, planes, with_vignette != 0)) {
        return 0;
    }
    int n = (int)std::min<size_t>(tmp.size(), (size_t)(cap > 0 ? cap : 0));
    if (out && n) {
        std::memcpy(out, tmp.data(), n);
    }
    return n;
}

// ---- iptransform 重采样入口（整幅图，planar 输入/输出）----
void artalgo_transform_general(
    void *lenscorr,
    const float *const *src_r, const float *const *src_g,
    const float *const *src_b,
    float *const *dst_r, float *const *dst_g, float *const *dst_b,
    int orig_W, int orig_H, int trans_W, int trans_H,
    const ArtTransformConfig *cfg)
{
    if (!cfg) {
        return;
    }
    transform_general_impl(static_cast<ExifLensCorrection *>(lenscorr),
                           src_r, src_g, src_b, dst_r, dst_g, dst_b,
                           trans_W, trans_H, orig_W, orig_H, *cfg);
}

void artalgo_transform_lcp_ca_only(
    void *lenscorr,
    const float *const *src_r, const float *const *src_g,
    const float *const *src_b,
    float *const *dst_r, float *const *dst_g, float *const *dst_b,
    int orig_W, int orig_H, int trans_W, int trans_H,
    int cx, int cy)
{
    if (!lenscorr) {
        return;
    }
    transform_lcp_ca_only_impl(static_cast<ExifLensCorrection *>(lenscorr),
                               src_r, src_g, src_b, dst_r, dst_g, dst_b,
                               trans_W, trans_H, orig_W, orig_H, cx, cy);
}

int artalgo_trans_coord(int W, int H, const double *src_xy, int n,
                        double *red_xy, double *green_xy, double *blue_xy,
                        void *lenscorr, int use_lcp_dist, double ascaleDef,
                        double cost, double sint, double distAmount,
                        double ca_red, double ca_blue)
{
    return trans_coord_impl(W, H, src_xy, n, red_xy, green_xy, blue_xy,
                            static_cast<ExifLensCorrection *>(lenscorr),
                            use_lcp_dist != 0, ascaleDef, cost, sint,
                            distAmount, ca_red, ca_blue)
               ? 1
               : 0;
}

void artalgo_transform_perspective(
    void *persp_ctx, void (*persp)(void *, double &, double &),
    const float *const *src_r, const float *const *src_g,
    const float *const *src_b,
    float *const *dst_r, float *const *dst_g, float *const *dst_b,
    int W, int H, int orig_W, int orig_H,
    int cx, int cy, int sx, int sy, double s)
{
    transform_perspective_impl(persp_ctx, persp, src_r, src_g, src_b,
                               dst_r, dst_g, dst_b, W, H, orig_W, orig_H,
                               cx, cy, sx, sy, s);
}

// ---- autofill 缩放计算链入口（iptransform.cc:1461-1488 getTransformAutoFill）----
// needs* 开关由调用方决定（替代 params-> 框架）。便捷入口里 distortion/CA/
// rotation 的幅值取恒等；真实畸变来自 lenscorr 内部的 correctDistortion
// （use_dist != 0 时生效）。
double artalgo_get_transform_autofill(
    int oW, int oH, void *lenscorr,
    int need_ca, int need_dist, int need_rot, int need_persp, int use_dist)
{
    ArtTransCoordParams P;
    P.needCA = need_ca != 0;
    P.needDistortion = need_dist != 0;
    P.needRotation = need_rot != 0;
    P.needPerspective = need_persp != 0;
    P.useDist = use_dist != 0;
    P.autofill = true;
    P.distAmount = 0.0;
    P.caRed = 0.0;
    P.caBlue = 0.0;
    P.cost = 1.0;
    P.sint = 0.0;

    return getTransformAutoFill(oW, oH,
                                static_cast<ExifLensCorrection *>(lenscorr), P);
}

// 完整入口：把 params-> 导出的幅值也交给调用方。cost/sint 按 ART 原公式
//   cost = cos(degree * RT_PI / 180), sint = sin(degree * RT_PI / 180)
// 算出（见 iptransform.cc:386-387）。
double artalgo_get_transform_autofill_full(
    int oW, int oH, void *lenscorr,
    int need_ca, int need_dist, int need_rot, int need_persp, int use_dist,
    double rotation_degree, double dist_amount, double ca_red, double ca_blue,
    int autofill_enabled)
{
    ArtTransCoordParams P;
    P.needCA = need_ca != 0;
    P.needDistortion = need_dist != 0;
    P.needRotation = need_rot != 0;
    P.needPerspective = need_persp != 0;
    P.useDist = use_dist != 0;
    P.autofill = autofill_enabled != 0;
    P.distAmount = dist_amount;
    P.caRed = ca_red;
    P.caBlue = ca_blue;
    const double rad = rotation_degree * (3.14159265358979323846 / 180.0);
    P.cost = std::cos(rad);
    P.sint = std::sin(rad);

    return getTransformAutoFill(oW, oH,
                                static_cast<ExifLensCorrection *>(lenscorr), P);
}

} // extern "C"
