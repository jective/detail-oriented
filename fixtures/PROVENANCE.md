# Test corpus provenance

All files under `fixtures/generated/` are produced by `scripts/gen-fixtures.py` from procedural
content (deterministic seed 20260907) or from text rendered with Pillow's built-in bitmap font.
No photographs, artwork, fonts or sample images from third parties are included, so the corpus
is redistributable. The DetailOriented Pro contributors dedicate these generated fixtures to the
public domain under **CC0-1.0**.

`fixtures/manifest.json` lists every file with its SHA-256, category, description and, where
useful, expected properties tests can assert (dimensions, bit depth, hidden-RGB pattern, frame
durations, orientation value, CICP). Files that could not be generated on the current machine
appear as `"skipped"` with the reason.

## Coverage map (brief §11 "Test corpus")

| Requirement | Fixtures |
|---|---|
| photos | `photo_synthetic_*` (PNG, baseline JPEG 4:2:0, progressive 4:4:4) |
| text/screenshots | `text_screenshot_800x600.png` |
| gradients | `gradient_gray8_*`, `gradient_gray16_*`, `gradient_rgb16_*` |
| noisy images | `noise_rgb_512.png`, `noise_gray_512.png` |
| flat graphics | `flat_shapes_rgba_*`, `flat_indexed_8colors.png`, `flat_shapes.gif` |
| grayscale | `gray_photo_*`, `gray16_ramp.*` |
| RGB/RGBA | throughout; `rgba_alpha_gradient_256.png` |
| hidden RGB under zero alpha | `rgba_hidden_rgb_under_alpha0_128.png`, `qoi_rgba_128.qoi`, `jxl_lossless_rgba.jxl`, `avif_lossless_8bit.avif` |
| odd dimensions | `odd_33x17_rgb.png`, `odd_1x1_rgb.png`, `odd_257x255_rgba.png`, `odd_2x4097_l.png` |
| 16-bit values | `gradient_gray16_1024x64.png`, `gradient_rgb16_1024x64.png`, `gray16_ramp.tif`, `rgb16_deflate.tif`, `gray16_ramp.pgm` |
| CMYK / profiled | `cmyk_photo.jpg`, `cmyk_photo.tif`, `srgb_tagged.png/jpg`, `untagged_rgb.png` |
| wide gamut / HDR | `avif_hdr_pq_rec2020_10bit.avif` (Rec.2020/PQ signalled test pattern), `float_rgb_gradient.pfm` (linear float > 1.0) |
| all orientation values | `orient_1.jpg` … `orient_8.jpg` + `orient_canonical.png` |
| animation disposal/timing | `anim_gif_disposal_background.gif`, `anim_gif_disposal_previous_loop3.gif`, `anim_apng_blend_over.png`, `anim_webp.webp`, `jxl_animation.jxl` |
| multipage | `multipage_3pages.tif` |
| HEIF/HEIC | `heic_8bit_420_q50.heic`, `heic_10bit_444_q80.heic`, `heic_lossless_rgba.heic`, `heic_alpha_q70.heic` |
| malformed inputs | `malformed_*` (truncated JPEG/PNG, huge dims, zero dims, garbage WebP, empty, mislabeled, SVG external refs, SVG entity bomb) |
| large images | `--large` flag: `large_8000x6000_q90.jpg` (generated on demand, not committed) |

## Known gaps

- **HEIC** fixtures (`heic_*.heic`) require the from-source `heif-enc` helper
  (`scripts/native/build-heif.ps1`: libheif 1.23.4 + x265 4.1 + libde265 1.1.2). Without it the
  generator records them as skipped. The lossless variant was verified to decode bit-identically,
  including RGB under alpha 0, on 2026-09-08.
- **Camera RAW**: no redistributable RAW file exists without a third-party license; RAW is
  recorded as excluded in the capability matrix rather than implied.
- **Real photographs**: synthetic scenes exercise codecs but are not a substitute for perceptual
  evaluation on real photos; metric scores in docs are labelled as measured on this corpus.
