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
    p.imgdata.params.use_camera_wb = 1;   // as-shot 白平衡，和 ART 默认一致
    p.imgdata.params.output_bps = 8;
    p.imgdata.params.no_auto_bright = 1;  // ART 不做自动提亮
    p.imgdata.params.output_color = 1;    // sRGB
    if (p.dcraw_process() != LIBRAW_SUCCESS) return -2;
    libraw_processed_image_t *img = p.dcraw_make_mem_image(nullptr);
    if (!img || img->type != LIBRAW_IMAGE_BITMAP || img->bits != 8 || img->colors < 3) {
        if (img) LibRaw::dcraw_clear_mem(img);
        return -3;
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
