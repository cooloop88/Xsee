/* ART 1.26.11 algorithms - self-contained C ABI (no glib/gtk/lcms/libraw).
 * All cross-language data is POD (float*, int, scalars), no C++ types.
 *
 * Data domain:
 *   - color chain I/O: Rec2020 working space linear RGB, 0..1 (Imagefloat/65535)
 *   - curve_lut: 65536 floats, index = linear*65535, value = curve output (0..65535)
 */
#ifndef ARTALGO_H
#define ARTALGO_H

#ifdef __cplusplus
extern "C" {
#endif

/* One-time state: CAT matrix + working space constants.
 * xyz_cam: camera->XYZ 3x3 (row-major 9 floats); src_w: source white point 3 floats;
 * use_cat16: 0=Bradford(full), 1=CAT16. Returns opaque ptr, free with artalgo_cat_destroy. */
void *artalgo_cat_create(const float *xyz_cam, const float *src_w, int use_cat16);
void  artalgo_cat_destroy(void *ctx);

/* apply_cat: one pixel already in Rec2020 working space, already white-balanced.
 * rgb: 3 floats, 0..1 domain, modified in place. Noise threshold scaled to 1/65535. */
void artalgo_cat_apply(float *rgb, void *ctx);

/* NeutralToneCurve::BatchApply: neutral tone curve + JzCzHz hue/sat handling.
 * rgb: 3 floats, 0..65535 in place (entry normalizes to 0..1, exit scales back to
 * 0..65535 — matches ART curves.cc:1015/1107); curve_lut: 65536 floats, value 0..65535.
 * Pass rgb already multiplied by 65535 (Rust art.rs:3453 does so). */
void artalgo_neutral(float *rgb, const float *curve_lut,
                     const float *to_out, const float *to_work,
                     const float *iws,
                     float rhue, float bhue, float yhue,
                     float rrange, float brange, float yrange);

/* Build Neutral ApplyState (reference hues + to_out/to_work + ws/iws).
 * Outputs into caller buffers: to_out[9], to_work[9], iws[9], plus 6 hue/range values.
 * Working space fixed Rec2020, output profile fixed RTv2_sRGB (om=xyz_sRGB). */
void artalgo_neutral_state(float *ws, float *iws, float *to_out, float *to_work,
                           float *rhue, float *bhue, float *yhue,
                           float *rrange, float *brange, float *yrange);

/* Exposure compensation (ipexposure.cc:29): v = max(v*2^expcomp - black, 0), 0..1 domain. */
void artalgo_expcomp(float *rgb, float exp_comp, float black);

/* Final sRGB OETF: linear 0..1 -> 8bit. Replaces LCMS gamma2curve. */
unsigned char artalgo_srgb_encode(float linear);

/* Rec2020 working space -> sRGB linear matrix (0..1 domain), rgb in place. */
void artalgo_rec2020_to_srgb(float *rgb);

#ifdef __cplusplus
}
#endif

#endif /* ARTALGO_H */
