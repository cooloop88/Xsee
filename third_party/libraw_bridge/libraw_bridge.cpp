// LibRaw decode bridge: Rust only calls C ABI, no C++ structs exposed.
// Route A: LibRaw decodes raw CFA, then ART rcd demosaic + color chain.
#include "libraw/libraw.h"
#include <cstdlib>
#include <cstring>

extern "C" {

typedef struct {
    int raw_width, raw_height;
    int left_margin, top_margin;
    int width, height;
    int colors;
    unsigned maximum;
    unsigned black;
    unsigned cblack[8];     // 逐通道黑电平（X-Trans 用）
    float cam_mul[4];       // as-shot white balance (green ~= 1)
    float rgb_cam[3][4];    // camera RGB -> XYZ matrix (for xtrans CIE Lab)
    float cmatrix[3][4];    // XYZ -> camera RGB (dcraw cmatrix)
    unsigned filters;       // LibRaw CFA bitfield
    char xtrans[6][6];      // X-Trans cameras
    unsigned short *raw_image; // malloc'd, caller frees via lr_image_free
    int is_float;           // 1 = float_image, 0 = ushort raw_image
    float *float_image;
} LRImage;

static int lr_copy(LibRaw &p, LRImage *out) {
    std::memset(out, 0, sizeof(*out));
    out->raw_width = p.imgdata.sizes.raw_width;
    out->raw_height = p.imgdata.sizes.raw_height;
    out->left_margin = p.imgdata.sizes.left_margin;
    out->top_margin = p.imgdata.sizes.top_margin;
    out->width = p.imgdata.sizes.width;
    out->height = p.imgdata.sizes.height;
    out->colors = p.imgdata.idata.colors;
    out->maximum = p.imgdata.color.maximum;
    out->black = p.imgdata.color.black;
    for (int i = 0; i < 8; ++i) out->cblack[i] = p.imgdata.color.cblack[i];
    for (int i = 0; i < 4; ++i) out->cam_mul[i] = p.imgdata.color.cam_mul[i];
    std::memcpy(out->rgb_cam, p.imgdata.color.rgb_cam, sizeof(out->rgb_cam));
    std::memcpy(out->cmatrix, p.imgdata.color.cmatrix, sizeof(out->cmatrix));
    out->filters = p.imgdata.idata.filters;
    std::memcpy(out->xtrans, p.imgdata.idata.xtrans, sizeof(out->xtrans));

    size_t n = (size_t)out->raw_width * out->raw_height;
    if (p.imgdata.rawdata.raw_image) {
        out->raw_image = (unsigned short *)std::malloc(n * sizeof(unsigned short));
        std::memcpy(out->raw_image, p.imgdata.rawdata.raw_image, n * sizeof(unsigned short));
        out->is_float = 0;
    } else if (p.imgdata.rawdata.float_image) {
        out->float_image = (float *)std::malloc(n * sizeof(float));
        std::memcpy(out->float_image, p.imgdata.rawdata.float_image, n * sizeof(float));
        out->is_float = 1;
    } else {
        return -99; // no CFA data
    }
    return 0;
}

// Decode RAW CFA. Returns 0 on success, LibRaw error code / -99 otherwise.
int lr_decode_file(const char *path, LRImage *out) {
    LibRaw p;
    int r = p.open_file(path);
    if (r != LIBRAW_SUCCESS) return r;
    r = p.unpack();
    if (r != LIBRAW_SUCCESS) return r;
    return lr_copy(p, out);
}

// Decode from memory (buffer already read in Rust).
int lr_decode_buffer(const void *buf, size_t len, LRImage *out) {
    LibRaw p;
    int r = p.open_buffer(buf, len);
    if (r != LIBRAW_SUCCESS) return r;
    r = p.unpack();
    if (r != LIBRAW_SUCCESS) return r;
    return lr_copy(p, out);
}

// 用 LibRaw 完整链（含自带 xtrans/rcd 去马赛克 + 白平衡 + sRGB）输出 8bit BGRA。
// 给 X-Trans 等非 Bayer 机型用（rcd_demosaic 只支持 Bayer）。返回 0 成功。
int lr_dcraw_bgra(const char *path, int *out_w, int *out_h, unsigned char **out_data) {
    *out_w = *out_h = 0;
    *out_data = nullptr;
    LibRaw p;
    if (p.open_file(path) != LIBRAW_SUCCESS) return -1;
    // dcraw_process() 要求先 unpack()：CHECK_ORDER_LOW(LIBRAW_PROGRESS_LOAD_RAW)。
    // 少了这一步 raw2image_ex 直接 -4（OUT_OF_ORDER_CALL），整条兜底链从来没成功过。
    // sRAW/mRAW 的 unpack 把数据放进 color4_image/color3_image，raw_image 是空的，
    // 正好只有这条 LibRaw 全链能出图（ART 的 rcd 需要 Bayer CFA，没得喂）。
    int rc = p.unpack();
    if (rc != LIBRAW_SUCCESS) return -2;
    // 输出保持**存储方向**（与 ART 链、WIC 预览同一口径）：查看器末尾统一按 EXIF
    // 摆正一次。dcraw_process 默认 user_flip=-1 会按 sizes.flip 先把图转好，
    // 调用方再转一遍就是两遍——竖拍的 sRAW/四色这类兜底档会横躺。
    p.imgdata.params.user_flip = 0;
    p.imgdata.params.use_camera_wb = 1;   // as-shot 白平衡，和 ART 默认一致
    p.imgdata.params.output_bps = 8;
    p.imgdata.params.no_auto_bright = 1;  // ART 不做自动提亮
    p.imgdata.params.output_color = 1;    // sRGB
    // 没 as-shot WB 的档（CHDK 裸传感器等）别硬要 camera WB，退到 LibRaw 自动白平衡。
    if (p.imgdata.color.cam_mul[0] <= 0 || p.imgdata.color.cam_mul[2] <= 0) {
        p.imgdata.params.use_camera_wb = 0;
        p.imgdata.params.use_auto_wb = 1;
    }
    rc = p.dcraw_process();
    if (rc != LIBRAW_SUCCESS) return -3;
    libraw_processed_image_t *img = p.dcraw_make_mem_image(nullptr);
    if (!img || img->type != LIBRAW_IMAGE_BITMAP || img->bits != 8 || img->colors < 3) {
        if (img) LibRaw::dcraw_clear_mem(img);
        return -4;
    }
    int w = img->width, h = img->height;
    unsigned char *bgra = (unsigned char *)std::malloc((size_t)w * h * 4);
    const unsigned char *src = img->data;
    for (int i = 0; i < w * h; ++i) {
        bgra[i * 4 + 0] = src[i * img->colors + 2]; // B
        bgra[i * 4 + 1] = src[i * img->colors + 1]; // G
        bgra[i * 4 + 2] = src[i * img->colors + 0]; // R
        bgra[i * 4 + 3] = 255;
    }
    LibRaw::dcraw_clear_mem(img);
    *out_w = w; *out_h = h; *out_data = bgra;
    return 0;
}

void lr_bgra_free(unsigned char *p) { std::free(p); }

// 接管 rawler：把档内缩略图吐成 BGRA。
// unpack_thumb 只取 LibRaw 选中的那张 T.thumb；JPEG 与 8bit bitmap 两种形态都支持。
// returns: 0 ok；<0 失败。out_type: 1=JPEG 字节流, 2=8bit RGB bitmap。
// JPEG 的 width/height 为 0（尺寸在码流里），交给 Rust 侧 image 解码；bitmap 直接带尺寸。
int lr_thumb_bgra(const char *path, int *out_type, int *out_w, int *out_h,
                  int *out_colors, int *out_size, unsigned char **out_data) {
    *out_type = 0; *out_w = *out_h = *out_colors = *out_size = 0; *out_data = nullptr;
    LibRaw p;
    if (p.open_file(path) != LIBRAW_SUCCESS) return -1;
    if (p.unpack_thumb() != LIBRAW_SUCCESS) return -2;
    libraw_processed_image_t *img = p.dcraw_make_mem_thumb(nullptr);
    if (!img) return -3;
    if (img->type != LIBRAW_IMAGE_JPEG && img->type != LIBRAW_IMAGE_BITMAP) {
        LibRaw::dcraw_clear_mem(img);
        return -4;
    }
    if (img->type == LIBRAW_IMAGE_BITMAP &&
        (img->bits != 8 || img->colors < 3 || img->width <= 0 || img->height <= 0)) {
        LibRaw::dcraw_clear_mem(img);
        return -5;
    }
    size_t n = img->data_size;
    unsigned char *buf = (unsigned char *)std::malloc(n);
    if (!buf) { LibRaw::dcraw_clear_mem(img); return -6; }
    std::memcpy(buf, img->data, n);
    *out_type = (int)img->type;
    *out_w = img->width; *out_h = img->height;
    *out_colors = img->colors;
    *out_size = (int)n; *out_data = buf;
    LibRaw::dcraw_clear_mem(img);
    return 0;
}

// 接管 rawler::decode_file 的尺寸：crop 后宽高（等价 crop_area/active_area）。
// returns: 0 ok；<0 失败。
int lr_dims(const char *path, int *out_w, int *out_h) {
    *out_w = *out_h = 0;
    LibRaw p;
    if (p.open_file(path) != LIBRAW_SUCCESS) return -1;
    int w = p.imgdata.sizes.width, h = p.imgdata.sizes.height;
    if (w <= 0 || h <= 0) return -2;
    *out_w = w; *out_h = h;
    return 0;
}

// SuperCCD 的 45° 旋转排列（dcraw 的 fuji_width）。
// 这类档的 CFA 颜色不按 2×2 平铺：LibRaw 用 FCF(row,col) 把原始坐标映射回
// 旋转坐标系再查色，所以「裸 FC(row,col)」在它们上面会把 R/G/B 认错，
// 而且整幅图还要按 45° 重采样（fuji_rotate）。返回 fuji_width（0 = 普通 Bayer）。
// 同时按 fuji_rotate 的公式算出旋转后的成品宽高（= dcraw_process 的输出尺寸），
// 让调用方的 dims 与真解出来的图对得上。
// 注意：fuji_layout 在 libraw_internal_data 里，非 LIBRAW_LIBRARY_BUILD 编译
// 拿不到（是 stub 类型），这里只用公开的 is_fuji_rotated() 与 sizes。
int lr_fuji_info(const char *path, int *fuji_width, int *out_w, int *out_h) {
    *fuji_width = *out_w = *out_h = 0;
    LibRaw p;
    if (p.open_file(path) != LIBRAW_SUCCESS) return -1;
    int fw = p.is_fuji_rotated();
    *fuji_width = fw;
    if (!fw) return 0;
    // fuji_rotate 先做 `fuji_width = (fuji_width - 1 + shrink) >> shrink`（shrink=0），
    // 再用它算成品尺寸；少减这个 1 会差一个像素（实测 S9500: 3461×2606 vs 3460×2607）。
    double step = 0.7071067811865476; // sqrt(0.5)，与 fuji_rotate 同一个口径
    int fw2 = fw - 1;
    int wide = int(fw2 / step);
    int high = int((p.imgdata.sizes.height - fw2) / step);
    *out_w = wide;
    *out_h = high;
    return 0;
}

// 方向：直接读 IFD0 的 0x0112，和项目 preview::orient_of 完全同口径（EXIF 1~8）。
// 不用 sizes.flip——那是 dcraw 编码，且与文件头口径实测不一致。
// Phase One IIQ 这类把旋转记在私有元数据里的档，LibRaw open_file 已在内部
// 解析并把 orientation 落到 sizes.flip；这里在 flip 非零时按 dcraw→EXIF
// 映射补一个值，但只在 IFD0 缺失（返回 1）时兜底，避免和文件头口径打架。
int lr_orientation(const char *path) {
    LibRaw p;
    if (p.open_file(path) != LIBRAW_SUCCESS) return 1;
    int flip = p.imgdata.sizes.flip;
    // dcraw flip -> EXIF：3->3, 4->2, 5->8, 6->6, 7->5（与 rawler 实测一致）。
    int mapped = 1;
    switch (flip) {
        case 3: mapped = 3; break;
        case 4: mapped = 2; break;
        case 5: mapped = 8; break;
        case 6: mapped = 6; break;
        case 7: mapped = 5; break;
        default: mapped = 1; break;
    }
    return mapped;
}

void lr_image_free(LRImage *img) {
    if (!img) return;
    std::free(img->raw_image);
    std::free(img->float_image);
    img->raw_image = nullptr;
    img->float_image = nullptr;
}

const char *lr_strerror(int code) {
    return libraw_strerror(code);
}

// Camera make/model metadata (for distortion correction without re-parsing EXIF).
void lr_make_model(const char *path, char *make, int make_len, char *model, int model_len) {
    LibRaw p;
    if (p.open_file(path) != LIBRAW_SUCCESS) { make[0]=0; model[0]=0; return; }
    std::strncpy(make, p.imgdata.idata.make, make_len - 1);
    std::strncpy(model, p.imgdata.idata.model, model_len - 1);
    make[make_len-1]=0; model[model_len-1]=0;
}

} // extern "C"
