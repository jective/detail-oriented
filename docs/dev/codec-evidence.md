# Codec evidence

What is actually _proven_ about every codec path this build advertises, and by which test.

Every row below names a real test that ran on this machine. The result column is the
honest four-way distinction the project uses everywhere: **passed**, **failed**,
**ignored** (with the reason it was skipped) or **not covered** (no test exists yet).

## How this was produced

```powershell
cargo test -p do-codecs -p do-capabilities -p do-vips
```

Recorded 2026-09-08 on Windows 11 x64, Rust 1.96 MSVC, with the native bundle at
`native/win-x64/bin` (libvips 8.18.6, libjxl 0.12.0, libheif 1.23.4 + x265 4.1 +
libde265 1.1.2, libavif tools 1.4.2, Jpegli at commit `031a0077`).

| Crate             | passed  | failed | ignored |
| ----------------- | ------- | ------ | ------- |
| `do-codecs`       | 496     | 0      | 0       |
| `do-capabilities` | 25      | 0      | 0       |
| `do-vips`         | 6       | 0      | 0       |
| **total**         | **527** | **0**  | **0**   |

**Nothing is `#[ignore]`d.** Every helper this crate drives — `heif-enc`, `heif-dec`,
`heif-info`, `cjpegli`, `djpegli`, `avifenc`, `avifdec`, `cjxl`, `djxl` — is present in
this installation, so every helper-backed test ran. Where a test could not run because a
helper is absent, the pattern in this crate is an early `eprintln!("skipped: …")` return
that names the missing executable; none of those messages appeared in this run.

---

## 1. Every encoder is reopened by an independent decoder

Brief §11's first requirement: a lossless or fidelity claim about an artifact must come
from a _different_ engine than the one that wrote it.

| Format | Written by              | Reopened by                                                  | Test                                                                           | Result |
| ------ | ----------------------- | ------------------------------------------------------------ | ------------------------------------------------------------------------------ | ------ |
| all    | each registered encoder | the first `decoders_for` entry with a different `probe().id` | `verify::every_required_destination_has_an_independent_decoder`                | passed |
| PNG    | OxiPNG                  | libvips `pngload`                                            | `verify::png_written_here_is_reopened_bit_exactly_by_libvips`                  | passed |
| PNG 16 | OxiPNG                  | libvips, compared at 16 bits                                 | `verify::sixteen_bit_png_is_compared_at_sixteen_bits`                          | passed |
| WebP   | libwebp                 | `image-webp` (pure Rust)                                     | `verify::lossless_webp_is_reopened_by_the_pure_rust_decoder`                   | passed |
| JXL    | libjxl                  | `jxl-oxide` (pure Rust)                                      | `verify::a_jxl_without_reconstruction_data_is_an_explicit_failure`             | passed |
| TIFF   | libvips `tiffsave`      | the `tiff` crate (pure Rust)                                 | `encode_tiff::the_lossless_schemes_are_sample_exact_at_eight_and_sixteen_bits` | passed |
| JPEG   | Jpegli (`cjpegli`)      | the `image` crate **and** MozJPEG                            | `encode_jpeg::jpegli_output_reopens_in_a_decoder_that_shares_no_code_with_it`  | passed |
| HEIC   | `heif-enc` (x265)       | `heif-dec` (libde265)                                        | `encode_heif::lossless_heic_round_trip_is_sample_exact`                        | passed |
| AVIF   | `avifenc` (aom)         | `avifdec` (dav1d)                                            | `encode_avif::lossless_round_trip_is_sample_exact_for_8_bit_rgba`              | passed |

Verification also has to be able to say **when it cannot** be independent:
`provider::verification_decoder_for` returns `None` and the pipeline reports
`Verification::NotVerified` with that reason. `verify::garbage_is_a_verification_failure_not_a_panic`
covers the failure direction.

---

## 2. Sample-exact lossless at source precision

Each row is a numeric comparison of decoded samples against the source at the source's own
precision — never a parameter flag being trusted.

| Format | Precision / detail                                          | Test                                                                                | Result |
| ------ | ----------------------------------------------------------- | ----------------------------------------------------------------------------------- | ------ |
| PNG    | 8-bit RGBA                                                  | `encode_png::eight_bit_round_trip_is_sample_exact`                                  | passed |
| PNG    | 16-bit                                                      | `encode_png::sixteen_bit_round_trip_is_sample_exact`                                | passed |
| PNG    | RGB hidden under alpha 0 survives OxiPNG                    | `encode_png::hidden_rgb_under_alpha_zero_survives_oxipng`                           | passed |
| APNG   | every frame's samples                                       | `encode_png::apng_frame_samples_survive_exactly`                                    | passed |
| APNG   | 16-bit frames keep their precision                          | `encode_png::apng_16_bit_frames_keep_their_precision`                               | passed |
| WebP   | lossless + `exact`, incl. RGB under alpha 0                 | `encode_webp::lossless_with_exact_is_sample_exact_including_rgb_under_alpha_zero`   | passed |
| WebP   | the corpus hidden-RGB fixture                               | `encode_webp::hidden_rgb_fixture_survives_a_lossless_exact_round_trip`              | passed |
| WebP   | _without_ `exact`, hidden RGB may change — and says so      | `encode_webp::lossless_without_exact_warns_that_hidden_rgb_may_change`              | passed |
| JXL    | 8-bit lossless, and the claim is labelled verified          | `encode_jxl::lossless_is_sample_exact_at_eight_bits_and_says_it_was_verified`       | passed |
| JXL    | 16-bit lossless incl. hidden RGB                            | `encode_jxl::lossless_is_sample_exact_at_sixteen_bits_including_hidden_rgb`         | passed |
| AVIF   | 8-bit RGBA `--lossless`                                     | `encode_avif::lossless_round_trip_is_sample_exact_for_8_bit_rgba`                   | passed |
| TIFF   | none/LZW/Deflate/PackBits at 8 **and** 16 bits              | `encode_tiff::the_lossless_schemes_are_sample_exact_at_eight_and_sixteen_bits`      | passed |
| TIFF   | ZSTD at 16 bits (via libvips; the `tiff` crate has no ZSTD) | same test, second half                                                              | passed |
| TIFF   | alpha + RGB hidden under alpha 0                            | `encode_tiff::alpha_and_the_rgb_hidden_under_it_survive_a_lossless_tiff_round_trip` | passed |
| TIFF   | an embedded ICC profile is summarised, not merely counted   | `decode_tiff::an_embedded_icc_profile_is_summarised_not_merely_counted`             | passed |
| QOI    | 8-bit RGB/RGBA                                              | `encode_simple::qoi_round_trips_sample_exactly`                                     | passed |
| QOI    | grey expanded to RGB exactly                                | `encode_simple::qoi_expands_gray_to_rgb_exactly`                                    | passed |
| BMP    | alpha kept and decoded back                                 | `encode_simple::bmp_keeps_alpha_when_asked_and_the_result_decodes_back`             | passed |
| ICO    | entry pixels at the source size                             | `encode_simple::ico_entry_pixels_survive_at_the_source_size`                        | passed |
| PNM    | 8-bit binary and ASCII                                      | `encode_simple::pnm_binary_and_ascii_both_round_trip_8_bit_rgb`                     | passed |
| PNM    | 16-bit grey, and 16-bit ASCII                               | `encode_simple::pnm_preserves_16_bit_gray`, `…::pnm_ascii_16_bit_round_trips_too`   | passed |
| HEIC   | x265 lossless 4:4:4                                         | `encode_heif::lossless_heic_round_trip_is_sample_exact`                             | passed |
| HEIC   | lossless **with alpha**, byte-identical                     | `encode_heif::alpha_survives_the_helper_and_is_exact_when_lossless`                 | passed |

And the negative direction — a lossless claim that would be false is refused, not made:

| Claim                                          | Test                                                                                 | Result |
| ---------------------------------------------- | ------------------------------------------------------------------------------------ | ------ |
| quality 100 is never called lossless (JPEG)    | `encode_jpeg::quality_100_is_never_called_lossless`                                  | passed |
| quality 100 is never called lossless (WebP)    | `encode_webp::quality_100_is_never_called_lossless`                                  | passed |
| quality 100 is never called lossless (AVIF)    | `encode_avif::quality_100_is_not_treated_as_lossless`                                | passed |
| VarDCT at distance 0 is not "lossless"         | `encode_jxl::vardct_at_distance_zero_is_not_called_lossless`                         | passed |
| GIF quantisation is always labelled lossy      | `encode_gif::quantisation_is_always_labelled_lossy_and_never_lossless`               | passed |
| lossy TIFF never claims sample-losslessness    | `encode_tiff::a_lossy_scheme_is_not_sample_exact_and_never_claims_to_be`             | passed |
| AVIF lossless refuses 4:2:0 / limited range    | `encode_avif::lossless_refuses_combinations_that_cannot_be_exact`                    | passed |
| HEIC lossless refuses what cannot be exact     | `encode_heif::lossless_refuses_what_cannot_be_exact_and_quality_100_is_not_lossless` | passed |
| no parameter spec claims a maximum is lossless | `parameters::no_parameter_claims_that_a_maximum_quality_is_lossless`                 | passed |
| no contract claims lossless JPEG re-encoding   | `contracts::no_contract_claims_lossless_jpeg_re_encoding`                            | passed |

---

## 3. JPEG → JXL → JPEG byte identity

| What                                                       | Test                                                                          | Result |
| ---------------------------------------------------------- | ----------------------------------------------------------------------------- | ------ |
| the original JPEG comes back byte-for-byte                 | `encode_jxl::the_jpeg_to_jxl_to_jpeg_round_trip_is_byte_identical`            | passed |
| the reconstructible JXL reopens through the decode adapter | `encode_jxl::a_reconstructible_jxl_round_trips_through_the_decoder_adapter`   | passed |
| reconstruction without a JPEG source is refused            | `encode_jxl::reconstruction_mode_without_a_jpeg_source_is_refused`            | passed |
| settings that do not apply in that mode are reported       | `encode_jxl::reconstruction_mode_reports_the_settings_that_do_not_apply`      | passed |
| the in-process `jbrd` probe is honest about this bundle    | `encode_jxl::the_in_process_reconstruction_probe_is_honest_about_this_bundle` | passed |

The bundled libjxl is built **without** JPEG transcoding, which is probed at run time
rather than assumed (ADR 0004 § Decision 3); the byte-identical path therefore runs through
the bundled `cjxl`/`djxl` helpers, and the capability registry says so in the libjxl engine
version string.

---

## 4. Parameter mapping — every advertised setting changes the output or is refused

| Codec       | What is asserted                                                         | Test                                                                                                             | Result |
| ----------- | ------------------------------------------------------------------------ | ---------------------------------------------------------------------------------------------------------------- | ------ |
| MozJPEG     | every parameter that claims an effect changes the bytes                  | `encode_jpeg::every_mozjpeg_parameter_that_claims_an_effect_changes_the_bytes`                                   | passed |
| MozJPEG     | structural settings land in the frame header                             | `encode_jpeg::structural_parameters_land_in_the_frame_header`                                                    | passed |
| Jpegli      | quality, distance, chroma and scan flags reach the binary                | `encode_jpeg::jpegli_quality_distance_chroma_and_scan_flags_reach_the_binary`                                    | passed |
| Jpegli      | `--xyb` / `--std_quant` / `--noadaptive_quantization` change the output  | `encode_jpeg::jpegli_only_switches_change_the_output_and_fixed_code_needs_baseline`                              | passed |
| Jpegli      | XYB decodes back through `djpegli` **and its own ICC profile**           | `encode_jpeg::xyb_output_round_trips_through_djpegli_and_its_own_icc_profile`                                    | passed |
| PNG         | every advertised still parameter changes the output                      | `encode_png::every_advertised_still_parameter_changes_the_output`                                                | passed |
| PNG palette | max colours, dithering and speed each change the output                  | `encode_png::palette_max_colors_actually_changes_the_output`, `…::palette_dithering_and_speed_change_the_output` | passed |
| APNG        | the parameters that do apply change the output                           | `encode_png::apng_parameters_that_do_apply_change_the_output`                                                    | passed |
| WebP        | every advertised parameter reaches the encoder and changes the bytes     | `encode_webp::every_advertised_parameter_reaches_the_encoder_and_changes_the_bytes`                              | passed |
| JXL         | every advertised parameter changes the bytes                             | `encode_jxl::every_advertised_parameter_changes_the_bytes`                                                       | passed |
| AVIF        | quality monotonically changes the size on `noise_rgb_512.png`            | `encode_avif::quality_changes_the_encoded_size_on_the_incompressible_fixture`                                    | passed |
| AVIF        | quality, chroma, depth and CICP land on real flags                       | `encode_avif::lossy_encode_maps_quality_chroma_depth_and_cicp_onto_real_flags`                                   | passed |
| TIFF        | every advertised option changes the output                               | `encode_tiff::every_advertised_option_changes_the_output`                                                        | passed |
| TIFF        | `Q` reaches `tiffsave` (Q=90 > Q=60 in bytes)                            | `encode_tiff::a_lossy_scheme_is_not_sample_exact_and_never_claims_to_be`                                         | passed |
| GIF         | every `gifsave` parameter changes the output                             | `encode_gif::every_gifsave_parameter_changes_the_output`                                                         | passed |
| GIF         | the option names are the ones `gifsave` declares                         | `encode_gif::the_option_names_are_the_ones_gifsave_declares`                                                     | passed |
| GIF         | an invalid option name would be rejected by libvips                      | `encode_gif::an_invalid_option_name_would_be_rejected_by_libvips`                                                | passed |
| HEIC        | the installed plugin reports the parameters this module documents        | `encode_heif::the_installed_plugin_reports_the_parameters_this_module_documents`                                 | passed |
| libwebp     | lossy quality changes the size on a noisy image                          | `ffi_webp::lossy_quality_changes_the_output_size_for_a_noisy_image`                                              | passed |
| every codec | each `ParameterSpec` names a real engine field and a real range          | `tests::every_parameter_spec_names_the_engine_field_it_maps_to`                                                  | passed |
| every codec | a missing engine hides its parameters instead of offering a dead control | `parameters::a_missing_engine_hides_its_parameters_rather_than_offering_a_dead_control`                          | passed |

### Invalid combinations are refused with `IncompatibleParameters`

| Codec  | Test                                                                                                                                                                                                                                          | Result |
| ------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------ |
| JPEG   | `encode_jpeg::distance_targets_and_jpegli_options_are_refused_by_mozjpeg`                                                                                                                                                                     | passed |
| JPEG   | `encode_jpeg::jpegli_refuses_what_the_binary_cannot_do`                                                                                                                                                                                       | passed |
| JPEG   | `encode_jpeg::out_of_range_parameters_are_reported_with_their_range`                                                                                                                                                                          | passed |
| PNG    | `encode_png::out_of_range_parameters_are_rejected_before_any_work`                                                                                                                                                                            | passed |
| PNG    | `encode_png::float_samples_are_refused_not_quantised`                                                                                                                                                                                         | passed |
| APNG   | `encode_png::apng_rejects_the_parameters_only_oxipng_could_honour`, `…::apng_refuses_interlacing_with_the_named_constraint`                                                                                                                   | passed |
| WebP   | `encode_webp::forbidden_combinations_are_refused_with_named_reasons`                                                                                                                                                                          | passed |
| WebP   | `encode_webp::oversize_images_are_refused_naming_the_real_limit`                                                                                                                                                                              | passed |
| JXL    | `encode_jxl::contradictory_mode_and_distance_combinations_are_refused`, `…::parameter_ranges_are_enforced`                                                                                                                                    | passed |
| AVIF   | `encode_avif::out_of_range_and_incompatible_parameters_are_refused_not_dropped`                                                                                                                                                               | passed |
| AVIF   | `encode_avif::float_and_cmyk_sources_are_refused_with_a_reason`                                                                                                                                                                               | passed |
| TIFF   | `encode_tiff::a_level_on_a_scheme_without_one_is_refused`                                                                                                                                                                                     | passed |
| TIFF   | `encode_tiff::a_tile_size_libtiff_would_reject_is_refused_here_first`                                                                                                                                                                         | passed |
| TIFF   | `encode_tiff::a_bitdepth_libvips_would_silently_disable_is_refused`                                                                                                                                                                           | passed |
| TIFF   | `encode_tiff::a_predictor_with_sub_byte_samples_is_refused`                                                                                                                                                                                   | passed |
| TIFF   | `encode_tiff::group4_without_one_bit_samples_is_refused`                                                                                                                                                                                      | passed |
| TIFF   | `encode_tiff::sixteen_bit_output_is_not_invented_from_eight_bit_input`                                                                                                                                                                        | passed |
| TIFF   | `encode_tiff::lossy_schemes_refuse_sixteen_bit_samples`                                                                                                                                                                                       | passed |
| GIF    | `encode_gif::out_of_range_parameters_are_rejected`                                                                                                                                                                                            | passed |
| HEIC   | `encode_heif::unsupported_values_are_refused_with_the_named_constraint`                                                                                                                                                                       | passed |
| HEIC   | `encode_heif::av1_is_rejected_with_a_pointer_at_the_avif_adapter`                                                                                                                                                                             | passed |
| simple | `encode_simple::all_four_encoders_refuse_cmyk`, `…::qoi_refuses_16_bit_input_rather_than_quantising_it`, `…::pnm_refuses_float_input`, `…::pnm_alpha_needs_pam_and_ascii_alpha_is_refused`, `…::ico_rejects_sizes_above_256_naming_the_limit` | passed |

**Four settings that libvips accepts and then silently ignores** are refused up front by
the TIFF adapter, because being quietly overruled is worse than an error: `bitdepth` on
anything but a one-band `uchar` image, a tile size that is not a multiple of 16,
`ccittfax4` without 1-bit samples, and a predictor with sub-byte samples. Each is a
separate test above and each carries libtiff's or libvips' own message in the error.

---

## 5. Animation and multi-page

| Container                       | What is asserted                                                  | Test                                                                                                                                                                                                                                                                                                                                    | Result |
| ------------------------------- | ----------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------ |
| GIF                             | frames, per-frame delays and loop count survive a round trip      | `encode_gif::animation_frames_delays_and_loop_count_survive`                                                                                                                                                                                                                                                                            | passed |
| GIF                             | loop count comes from the `NETSCAPE2.0` extension                 | `decode_gif::loop_count_comes_from_the_netscape_extension`                                                                                                                                                                                                                                                                              | passed |
| GIF                             | duplicate frames are kept when asked                              | `encode_gif::keep_duplicate_frames_stops_identical_frames_being_merged`                                                                                                                                                                                                                                                                 | passed |
| APNG                            | timing, disposal, blend and sub-rectangles round-trip exactly     | `encode_png::apng_timing_disposal_blend_and_rectangles_round_trip_exactly`                                                                                                                                                                                                                                                              | passed |
| APNG                            | a frame with no timing uses the spec's zero delay and says so     | `encode_png::apng_without_timing_uses_the_spec_zero_delay_and_reports_it`                                                                                                                                                                                                                                                               | passed |
| APNG                            | a separate default image is written and read back                 | `encode_png::apng_separate_default_image_is_written_and_read_back`                                                                                                                                                                                                                                                                      | passed |
| WebP                            | multi-frame input becomes a real animation and is never flattened | `encode_webp::multi_frame_input_becomes_a_real_animation_and_is_never_flattened`                                                                                                                                                                                                                                                        | passed |
| WebP                            | multi-frame input with no timing is refused, not flattened        | `encode_webp::multi_frame_input_without_timing_is_refused_not_flattened`                                                                                                                                                                                                                                                                | passed |
| JXL                             | frame count and tick-based timing survive a round trip            | `encode_jxl::animation_frame_count_and_timing_survive_a_round_trip`                                                                                                                                                                                                                                                                     | passed |
| TIFF                            | a 3-page encode comes back as 3 IFDs                              | `encode_tiff::a_multipage_encode_keeps_every_page`                                                                                                                                                                                                                                                                                      | passed |
| TIFF                            | a requested orientation reaches TIFF tag 274                      | `encode_tiff::a_requested_orientation_really_reaches_the_orientation_tag`                                                                                                                                                                                                                                                               | passed |
| TIFF                            | every page of the corpus fixture is decoded, in order             | `decode_tiff::every_page_is_decoded_and_page_two_is_really_page_two`                                                                                                                                                                                                                                                                    | passed |
| TIFF                            | every page is described before anything is decoded                | `decode_tiff::inspect_reports_every_page_and_the_compression_scheme`                                                                                                                                                                                                                                                                    | passed |
| ICO                             | every requested entry size is generated                           | `encode_simple::ico_generates_every_requested_size`                                                                                                                                                                                                                                                                                     | passed |
| JPEG/PNG/WebP/AVIF/HEIC/QOI/BMP | multi-frame input is refused rather than flattened                | `encode_jpeg::alpha_cmyk_and_multi_frame_inputs_are_refused_not_flattened`, `encode_png::multi_frame_input_is_refused_with_an_apng_suggestion`, `encode_avif::multiple_frames_are_refused_rather_than_flattened`, `encode_heif::wrong_params_and_multiple_frames_are_refused`, `encode_simple::{qoi,bmp,ico}_refuses_multi_frame_input` | passed |

The corpus fixture `anim_gif_disposal_previous_loop3.gif` carries delays **100/200/50/300 ms**
and a stored `NETSCAPE2.0` repeat count of 3, and the GIF tests assert exactly those
numbers. Getting the loop count right required a measured correction: libvips' `loop`
metadatum counts **plays** while the GIF extension counts **replays**, so the encoder
writes `loop = loop_count + 1` for a finite count (0 stays 0). Without it every re-encoded
GIF replayed one time fewer than its source.

---

## 6. Malformed input, limits and bombs

| Input                                             | Expected                                                            | Test                                                                                                                                 | Result |
| ------------------------------------------------- | ------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------ | ------ |
| `malformed_huge_dims.png`                         | `LimitExceeded` **before any allocation**                           | `decode_png::limits_fire_at_the_header_before_any_allocation`                                                                        | passed |
| `malformed_zero_dims.png`                         | `MalformedInput`                                                    | `decode_png::malformed_inputs_give_structured_errors_and_never_panic`                                                                | passed |
| `malformed_truncated.png`                         | `MalformedInput`                                                    | same                                                                                                                                 | passed |
| `malformed_truncated.jpg` / `malformed_empty.jpg` | structured error, never a panic                                     | `decode_jpeg::malformed_inputs_return_structured_errors_and_never_panic`                                                             | passed |
| `malformed_garbage.webp`                          | structured error                                                    | `decode_webp::malformed_input_gives_a_structured_error_and_never_panics`                                                             | passed |
| garbage into libjxl                               | structured error                                                    | `ffi_jxl::malformed_and_truncated_input_is_reported_not_panicked`                                                                    | passed |
| garbage into libwebp                              | structured error                                                    | `ffi_webp::malformed_input_is_reported_not_panicked`                                                                                 | passed |
| garbage dimensions into MozJPEG                   | error rather than an `exit()`                                       | `ffi_mozjpeg::encoding_garbage_dimensions_returns_errors_rather_than_aborting`                                                       | passed |
| a truncated entropy stream                        | promoted from libjpeg _warning_ to `MalformedInput`                 | `ffi_mozjpeg` warning-count tests                                                                                                    | passed |
| a truncated synthesised EXR                       | structured error                                                    | `decode_vips_optional::a_truncated_exr_is_an_error_not_a_panic`                                                                      | passed |
| a dimension over the limit (EXR)                  | `LimitExceeded` before samples are read                             | `decode_vips_optional::a_dimension_over_the_limit_is_refused_before_any_samples_are_read`                                            | passed |
| an unrecognised file                              | `UnrecognizedInput`, never a guess                                  | `registry::an_unrecognised_file_is_reported_not_guessed`                                                                             | passed |
| `mislabeled_png_as_jpg.jpg`                       | routed by signature, not extension                                  | `registry::a_file_is_routed_by_its_signature_not_its_extension`                                                                      | passed |
| absurd sample/frame/metadata counts               | `LimitExceeded`, computed in `u128` so a hostile header cannot wrap | `limits::*` (5 tests)                                                                                                                | passed |
| a helper that is not there                        | `UnsupportedByEngine` naming the searched path                      | `helper::missing_executable_is_reported_not_panicked`, `encode_{avif,heif}::missing_helper_is_unsupported_by_engine_naming_the_path` | passed |

### SVG is the hostile-input case with the most teeth

| What                                                                                              | Test                                                                  | Result |
| ------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------- | ------ |
| external references (network URLs, file paths) are **refused and counted**, never fetched or read | `decode_svg::external_references_are_refused_and_counted`             | passed |
| `malformed_svg_billion_laughs.svg` stays inside the limits                                        | `decode_svg::billion_laughs_stays_within_the_limits`                  | passed |
| recursive entities are rejected, not expanded                                                     | `decode_svg::recursive_entities_are_rejected_not_expanded`            | passed |
| the entity budget counts a simple chain correctly                                                 | `decode_svg::entity_budget_counts_a_simple_chain`                     | passed |
| a document with no entities has an empty budget                                                   | `decode_svg::a_document_without_entities_has_an_empty_budget`         | passed |
| embedded `data:` URIs still resolve                                                               | `decode_svg::embedded_data_uris_are_still_honoured`                   | passed |
| output dimension limits are enforced before allocation                                            | `decode_svg::output_dimension_limits_are_enforced_before_allocation`  | passed |
| malformed SVG is a structured error and never a panic                                             | `decode_svg::malformed_svg_gives_a_structured_error_and_never_panics` | passed |
| text without system fonts is reported loudly, not silently mis-rendered                           | `decode_svg::text_without_system_fonts_is_reported_loudly`            | passed |

---

## 7. HEIC through the newly built helpers

`heif-enc` / `heif-dec` / `heif-info` 1.23.4, x265 4.1 (8/10/12-bit), libde265 1.1.2.
All present, so all of these ran.

| What                                                                                       | Test                                                                                 | Result |
| ------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------ | ------ |
| 8-bit 4:2:0 encode, reopened with `heif-dec`                                               | `encode_heif::eight_bit_420_encodes_and_reopens_with_the_stored_geometry_and_chroma` | passed |
| 10-bit encode, real depth and chroma reported                                              | `encode_heif::encode_then_decode_reports_the_real_bit_depth_and_chroma`              | passed |
| lossless 4:4:4, byte-identical decode                                                      | `encode_heif::lossless_heic_round_trip_is_sample_exact`                              | passed |
| alpha: exact when lossless, present when lossy                                             | `encode_heif::alpha_survives_the_helper_and_is_exact_when_lossless`                  | passed |
| the encoder list names the default HEIC plugin                                             | `encode_heif::the_encoder_list_is_parsed_and_names_the_default_heic_plugin`          | passed |
| `-P` parameter list is parsed exactly                                                      | `encode_heif::the_encoder_parameter_list_is_parsed_exactly`                          | passed |
| the _installed_ plugin reports what the module documents                                   | `encode_heif::the_installed_plugin_reports_the_parameters_this_module_documents`     | passed |
| a valid ICC profile really reaches the container                                           | `encode_heif::a_valid_icc_profile_does_reach_the_container`                          | passed |
| metadata is only claimed when it landed                                                    | `encode_heif::metadata_is_only_claimed_when_it_really_landed_in_the_container`       | passed |
| cancellation kills the helper                                                              | `encode_heif::cancellation_is_honoured`                                              | passed |
| decode side: 11 tests over depth, chroma, CICP, primary-item selection and malformed files | `decode_heif::*`                                                                     | passed |

The measured lossy fidelity for reference: `heif-enc -q 80` at 4:2:0 on a 96×64 synthetic
gradient is 15.17 mean absolute levels from the source — reported by the test, not
asserted as a quality claim.

**Corpus gap (workstream G):** `fixtures/generated` still contains no `.heic` file, so
every HEIC test above encodes its own input first. A committed HEIC (plus a 10-bit and an
alpha variant, with provenance) would let the decode side be tested against a file this
build did not write. This is E's open request to G and is not something A can close.

---

## 8. Jpegli through `cjpegli` / `djpegli`

| What                                                    | Test                                                                                                                                   | Result |
| ------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------- | ------ |
| the helper is found, or the searched path is reported   | `encode_jpeg::jpegli_probe_finds_the_bundled_helper_or_says_where_it_looked`, `…::jpegli_without_the_helper_reports_the_searched_path` | passed |
| a real encode through the real binary                   | `encode_jpeg::jpegli_encodes_through_the_real_helper`                                                                                  | passed |
| quality, distance, chroma and progressive level         | `encode_jpeg::jpegli_quality_distance_chroma_and_scan_flags_reach_the_binary`                                                          | passed |
| XYB, `std_quant`, adaptive quantisation off, fixed code | `encode_jpeg::jpegli_only_switches_change_the_output_and_fixed_code_needs_baseline`                                                    | passed |
| reopened by an **independent** JPEG decoder             | `encode_jpeg::jpegli_output_reopens_in_a_decoder_that_shares_no_code_with_it`                                                          | passed |
| XYB output decoded by `djpegli` and colour-managed back | `encode_jpeg::xyb_output_round_trips_through_djpegli_and_its_own_icc_profile`                                                          | passed |
| what it really embedded, and what it refused            | `encode_jpeg::jpegli_reports_what_it_really_embedded`                                                                                  | passed |
| MozJPEG-only options are refused                        | `encode_jpeg::jpegli_refuses_what_the_binary_cannot_do`                                                                                | passed |
| cancellation kills the helper                           | `encode_jpeg::jpegli_honours_cancellation`                                                                                             | passed |
| its identity is the build pin, never the usage banner   | `engines::jpegli_reports_its_build_pin_and_never_a_usage_banner`                                                                       | passed |

---

## 9. The capability registry describes this installation

| What                                                           | Test                                                                                | Result |
| -------------------------------------------------------------- | ----------------------------------------------------------------------------------- | ------ |
| the snapshot is a probe, not a wish list                       | `tests::the_snapshot_describes_this_installation_not_a_wish_list`                   | passed |
| a format is only encodable if an encoder really exists         | `tests::a_format_is_only_encodable_if_an_encoder_really_exists`                     | passed |
| helper availability is read off the disk                       | `tests::helper_engine_availability_is_read_off_the_disk`                            | passed |
| **removing the helpers flips `available`** and produces a gate | `tests::pointing_the_registry_at_a_directory_without_the_helpers_flips_available`   | passed |
| HEIC and Jpegli are available _now_, with engine information   | `tests::heic_and_jpegli_are_available_with_their_engine_information`                | passed |
| every gated entry names its constraint                         | `tests::gated_entries_name_their_constraint`                                        | passed |
| every decode contract states its pixel models and precisions   | `tests::every_decode_contract_states_its_pixel_models_and_precisions`               | passed |
| a missing helper gates the format with the searched path       | `contracts::a_missing_helper_gates_the_format_with_the_searched_path`               | passed |
| libvips reports the version of the library that is loaded      | `engines::libvips_reports_the_version_of_the_library_that_is_loaded`                | passed |
| libjxl records whether _this_ build can transcode JPEG         | `engines::libjxl_records_whether_this_build_can_transcode_jpeg`                     | passed |
| the reported crate versions are the ones the lock resolved     | `engines::the_reported_crate_versions_are_the_ones_the_lock_resolved_for_do_codecs` | passed |
| the checked-in capability matrix matches this build            | `matrix::the_checked_in_matrix_matches_this_build`                                  | passed |

Two version bugs were found by writing that last group and are fixed:

- `png` appears **twice** in the workspace lock (0.17.16 transitively, 0.18.1 for
  `do-codecs`) and the build script reported the first match — a version this crate does
  not link. It now resolves through `do-codecs`' own dependency list.
- `ffi_mozjpeg::version()` used `CARGO_PKG_VERSION`, which is _do-codecs'_ version, so
  MozJPEG reported itself as "mozjpeg-sys 0.1.0". It now reports the linked
  `mozjpeg-sys 2.2.3`.
- The Jpegli engine's "version" was `cjpegli`'s **usage banner**
  (`Usage: …\cjpegli.exe INPUT OUTPUT [OPTIONS...]`), because the probe tried
  `--version`, then `-V`, then `--help` and took the first line of output. It is now the
  pinned commit, explicitly labelled as a build pin.

---

## 10. Native loading without `PATH`

The delay-load contract from ADR 0004 § Decision 2, verified by execution rather than by
reading the build scripts:

| Check                                                                                                          | Method                                                                                                                                          | Result      |
| -------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------- | ----------- |
| `do-worker.exe` delay-imports `libjxl.dll` and `libjxl_threads.dll`                                            | PE import-directory dump of `target/debug/do-worker.exe`                                                                                        | passed      |
| `do-worker.exe` starts with `PATH` reduced to `System32`                                                       | run with `PATH = %SystemRoot%\System32;%SystemRoot%` → exit 64 (usage), not `0xC0000135`                                                        | passed      |
| a full `probe` request succeeds under that `PATH`, with `DO_NATIVE_DIR` unset                                  | 145-byte framed `{"op":"probe"}` on stdin → 77 947 bytes of registry JSON, no error frame, exit 0                                               | passed      |
| the probe reached libjxl, libvips, libheif and Jpegli                                                          | the response contains `libjxl`, `libvips 8.18.6`, `libheif` and the Jpegli build pin                                                            | passed      |
| `cargo test -p do-worker` — 11 tests including `probe_reaches_the_real_engines_and_reports_an_honest_registry` | run with `CARGO_TARGET_DIR=target/a2-worker`, because a running `detail-oriented.exe` from another workstream held `target/debug/do-worker.exe` | passed      |
| `do-codecs`, `do-capabilities`, `do-metrics`, `do-worker` build scripts carry the flags                        | read                                                                                                                                            | passed      |
| `do-pipeline` build script carries the flags                                                                   | **added** — its test binary started failing with `STATUS_DLL_NOT_FOUND` the moment `DoCodecsProvider` began calling the registry                | passed      |
| `src-tauri` build script carries the flags                                                                     | **added**; not verified by execution — see below                                                                                                | not covered |

`detail-oriented.exe` as currently built has **no libjxl import at all**: the linker
dead-strips the libjxl code paths because the Tauri shell only spawns `do-worker` and never
calls a codec itself. The flags are therefore insurance rather than a present fix — but
they are the difference between "works" and "fails before `main` with no diagnostics" the
first time anything in `src-tauri` touches `do-codecs`. Rebuilding that binary to confirm
was not possible during this run: a `detail-oriented.exe` from another workstream was
running and holding the target directory. `cargo test -p do-worker` hit the same lock and
was run against a separate `CARGO_TARGET_DIR` instead — 11 passed, 0 failed, 0 ignored,
including a `probe` against the real engines.

---

## Appendix — every test that ran, by module

527 tests, all passed, none ignored.

### `contracts` — 4 passed

- `a_missing_helper_gates_the_format_with_the_searched_path` — passed
- `every_contract_states_what_happens_to_pages_and_layers` — passed
- `gif_encoding_is_never_described_as_lossless` — passed
- `no_contract_claims_lossless_jpeg_re_encoding` — passed

### `decode_avif` — 12 passed

- `a_truncated_report_is_an_error_not_a_default` — passed
- `alpha_monochrome_and_lossless_fixtures_decode_with_the_right_shape` — passed
- `an_image_sequence_is_reported_and_every_frame_is_decoded` — passed
- `cancellation_is_honoured` — passed
- `frame_lines_carry_index_size_and_duration` — passed
- `inspect_reports_cicp_depth_and_chroma_without_allocating_pixels` — passed
- `limits_fire_before_any_allocation` — passed
- `malformed_and_mislabelled_inputs_give_structured_errors` — passed
- `missing_helper_decode_is_unsupported_by_engine_naming_the_path` — passed
- `parses_every_field_of_a_real_info_report` — passed
- `probe_describes_the_path_that_would_actually_run` — passed
- `ten_bit_avif_survives_as_sixteen_bit_samples` — passed

### `decode_gif` — 17 passed

- `animated_gif_reports_every_frame_with_exact_delays` — passed
- `animation_decode_returns_every_frame_not_just_the_first` — passed
- `background_disposal_clears_the_rectangle_after_presentation` — passed
- `cancellation_is_honoured` — passed
- `delays_convert_exactly_from_hundredths_of_a_second` — passed
- `frame_selection_returns_only_the_requested_indices` — passed
- `gif_crate_version_matches_the_workspace_pin` — passed
- `handles_only_accepts_gif` — passed
- `limits_fire_before_the_canvas_is_allocated` — passed
- `loop_count_comes_from_the_netscape_extension` — passed
- `malformed_inputs_give_structured_errors_and_never_panic` — passed
- `previous_disposal_restores_the_snapshot` — passed
- `probe_reports_an_in_process_engine` — passed
- `still_gif_is_inspected_and_decoded_as_one_frame` — passed
- `the_test_gif_writer_produces_a_file_the_decoder_agrees_with` — passed
- `transparent_index_reveals_the_canvas_beneath` — passed
- `variant_reports_palette_size_and_transparency` — passed

### `decode_heif` — 11 passed

- `a_missing_helper_makes_decode_unsupported_by_engine` — passed
- `alpha_grayscale_and_burst_files_are_described_honestly` — passed
- `an_avif_reaching_this_adapter_is_refused_by_coding` — passed
- `box_dump_yields_item_codings_and_the_primary_id` — passed
- `cancellation_is_honoured` — passed
- `exif_survives_the_round_trip_without_the_heif_offset_header` — passed
- `limits_fire_before_allocation_and_malformed_input_never_panics` — passed
- `parses_a_two_item_report_including_cicp_alpha_and_depth` — passed
- `probe_says_unavailable_with_the_searched_path` — passed
- `round_trip_reports_real_coding_depth_and_chroma` — passed
- `ten_bit_heic_keeps_sixteen_bit_samples` — passed

### `decode_jpeg` — 12 passed

- `cancellation_is_honoured` — passed
- `cmyk_stays_four_channel_cmyk_and_is_not_adobe_inverted` — passed
- `decode_reports_orientation_and_does_not_apply_it` — passed
- `decoded_output_carries_the_source_bytes_and_metadata` — passed
- `density_and_icc_summaries_are_read_not_invented` — passed
- `grayscale_stays_one_channel` — passed
- `inspect_never_reports_an_orientation_it_did_not_read` — passed
- `inspect_reports_the_real_variant_chroma_and_progressive_flag` — passed
- `limits_are_enforced_before_any_pixel_buffer_exists` — passed
- `malformed_inputs_return_structured_errors_and_never_panic` — passed
- `multi_frame_selections_are_refused` — passed
- `probe_reports_the_bundled_mozjpeg` — passed

### `decode_jxl` — 19 passed

- `a_reconstructible_file_says_so_in_its_decode_notes` — passed
- `an_explicit_frame_selection_is_honoured_and_recorded` — passed
- `animation_frame_count_and_timing_survive_the_decode` — passed
- `bare_codestreams_are_recognised` — passed
- `cancellation_is_reported_as_canceled` — passed
- `eight_bit_rgba_decodes_with_straight_alpha` — passed
- `inspect_and_decode_agree_on_the_basic_shape` — passed
- `inspect_reports_basic_info_without_decoding_pixels` — passed
- `inspect_says_whether_reconstruction_data_is_present` — passed
- `jbrd_detection_matches_the_corpus` — passed
- `jbrd_detection_never_panics_on_hostile_input` — passed
- `jxlinfo_output_is_parsed_from_real_captured_text` — passed
- `limits_fire_before_pixel_buffers_are_allocated` — passed
- `malformed_input_gives_a_structured_error_and_never_panics` — passed
- `parse_disagreement_with_the_container_walk_is_reported` — passed
- `probe_reports_the_bundled_library_honestly` — passed
- `reconstruct_jpeg_rebuilds_the_original_byte_for_byte` — passed
- `reconstruct_jpeg_refuses_files_without_reconstruction_data` — passed
- `sixteen_bit_codestreams_are_not_quantised_on_decode` — passed

### `decode_png` — 24 passed

- `a_default_image_outside_the_animation_is_an_extra_reported_frame` — passed
- `apng_blend_over_actually_blends_onto_the_previous_frame` — passed
- `apng_decode_returns_every_frame_not_just_the_first` — passed
- `apng_disposal_background_clears_the_rectangle_after_presentation` — passed
- `apng_disposal_previous_restores_the_snapshot` — passed
- `apng_inspect_reports_every_frame_with_timing_and_blend` — passed
- `apng_sub_rectangles_and_timing_survive_a_round_trip` — passed
- `cancellation_is_honoured_per_frame` — passed
- `fctl_scan_survives_absurd_chunk_lengths` — passed
- `frame_selection_returns_only_the_requested_indices` — passed
- `handles_recognises_both_still_and_animated_png` — passed
- `hidden_rgb_under_alpha_zero_survives_decoding` — passed
- `icc_summary_reports_only_what_it_can_read` — passed
- `indexed_png_keeps_indexed_in_info_and_says_it_expands` — passed
- `inspect_reads_8_bit_gray_without_pixels` — passed
- `inspect_reports_16_bit_precision_honestly` — passed
- `limits_fire_at_the_header_before_any_allocation` — passed
- `malformed_inputs_give_structured_errors_and_never_panic` — passed
- `metadata_blocks_and_density_reach_image_info` — passed
- `odd_geometries_round_trip_sample_exactly` — passed
- `png_crate_version_matches_the_workspace_pin` — passed
- `probe_reports_an_in_process_engine` — passed
- `sixteen_bit_apng_is_composited_at_full_precision` — passed
- `sixteen_bit_decode_is_sample_exact_through_a_round_trip` — passed

### `decode_psd` — 11 passed

- `cancellation_is_honoured` — passed
- `capability_notes_state_the_composite_only_contract` — passed
- `colour_mode_and_depth_are_reported_verbatim` — passed
- `flat_8_bit_rgb_goes_through_the_psd_crate_and_is_exact` — passed
- `limits_are_enforced_from_the_header` — passed
- `non_psd_and_truncated_input_are_structured_errors` — passed
- `psb_is_refused_rather_than_guessed` — passed
- `psd_16_bit_composite_keeps_its_precision` — passed
- `psd_header_facts_are_read_without_decoding` — passed
- `psd_inspect_reports_layers_and_says_they_are_unavailable` — passed
- `unsupported_colour_modes_are_refused_not_mis_decoded` — passed

### `decode_simple` — 27 passed

- `bmp_24bit_header_facts_and_pixels` — passed
- `bmp_32bit_alpha_survives_and_matches_the_generator` — passed
- `bmp_dimension_limit_is_enforced_from_the_header` — passed
- `bmp_rejects_a_file_that_is_not_a_bmp` — passed
- `every_probe_is_available_and_names_its_real_crate` — passed
- `ico_all_returns_every_entry_and_index_selects_one` — passed
- `ico_full_size_entry_matches_the_generator_pixels` — passed
- `ico_inspect_lists_every_entry` — passed
- `ico_out_of_range_index_is_a_structured_error` — passed
- `malformed_pfm_headers_are_structured_errors` — passed
- `missing_files_are_io_errors_not_panics` — passed
- `pfm_row_order_is_flipped_back_to_top_down` — passed
- `pfm_stays_float_and_keeps_values_above_one` — passed
- `pgm16_stays_16_bit` — passed
- `pnm_ascii_round_trips_through_the_decoder` — passed
- `pnm_maxval_below_the_storage_range_is_reported` — passed
- `ppm16_stays_16_bit` — passed
- `ppm8_decodes_as_rgb8` — passed
- `qoi_garbage_is_a_structured_error_not_a_panic` — passed
- `qoi_matches_the_bmp_of_the_same_source_pixels` — passed
- `qoi_rgb_round_trips_with_the_right_geometry` — passed
- `qoi_rgba_is_sample_exact_against_the_generator` — passed
- `tga_and_bmp_of_the_same_source_agree` — passed
- `tga_pixels_match_the_generator_so_the_origin_bit_is_honoured` — passed
- `tga_reports_the_real_image_type_and_origin` — passed
- `tga_truncated_header_is_a_structured_error` — passed
- `truncated_pfm_body_is_a_structured_error` — passed

### `decode_svg` — 14 passed

- `a_document_without_entities_has_an_empty_budget` — passed
- `billion_laughs_stays_within_the_limits` — passed
- `cancellation_is_honoured` — passed
- `dpi_and_explicit_size_override_the_default` — passed
- `embedded_data_uris_are_still_honoured` — passed
- `entity_budget_counts_a_simple_chain` — passed
- `external_references_are_refused_and_counted` — passed
- `malformed_svg_gives_a_structured_error_and_never_panics` — passed
- `output_dimension_limits_are_enforced_before_allocation` — passed
- `probe_states_the_policy` — passed
- `recursive_entities_are_rejected_not_expanded` — passed
- `simple_vector_rasterises_at_its_declared_size` — passed
- `system_fonts_can_be_opted_into_and_the_note_changes` — passed
- `text_without_system_fonts_is_reported_loudly` — passed

### `decode_tiff` — 12 passed

- `a_page_limit_and_a_bad_header_are_structured_errors` — passed
- `an_embedded_icc_profile_is_summarised_not_merely_counted` — passed
- `cancellation_is_honoured` — passed
- `cmyk_stays_four_channel` — passed
- `every_page_is_decoded_and_page_two_is_really_page_two` — passed
- `inspect_reports_every_page_and_the_compression_scheme` — passed
- `limits_fire_before_allocation` — passed
- `malformed_inputs_give_structured_errors_and_never_panic` — passed
- `probe_reports_libvips_or_says_why_not` — passed
- `sixteen_bit_and_float_precision_survive` — passed
- `sub_byte_and_float_pages_keep_their_source_precision_tag` — passed
- `the_directory_reader_finds_compression_and_photometric` — passed

### `decode_vips_optional` — 11 passed

- `a_dimension_over_the_limit_is_refused_before_any_samples_are_read` — passed
- `a_file_of_the_wrong_format_is_refused_by_magic` — passed
- `a_truncated_exr_is_an_error_not_a_panic` — passed
- `exr_alpha_presence_is_reported_as_unknown_not_asserted` — passed
- `exr_samples_come_back_as_written` — passed
- `jp2_is_described_and_decoded_from_the_corpus` — passed
- `jp2_resolution_levels_are_never_reported_as_pages` — passed
- `probe_tracks_the_processs_real_libvips` — passed
- `the_half_rounding_is_measured_not_assumed` — passed
- `the_loader_nicknames_are_the_ones_libvips_actually_has` — passed
- `the_synthesised_exr_is_a_file_openexr_accepts` — passed

### `decode_webp` — 15 passed

- `an_animation_is_never_silently_reduced_to_one_frame` — passed
- `an_explicit_frame_selection_is_honoured_and_recorded` — passed
- `cancellation_is_reported_as_canceled` — passed
- `container_frame_headers_match_libwebps_own_decode` — passed
- `container_parser_survives_hostile_byte_patterns` — passed
- `decode_animation_returns_every_frame_with_timing` — passed
- `decode_of_a_still_without_alpha_drops_only_the_opaque_plane` — passed
- `decode_still_produces_source_precision_samples` — passed
- `inspect_a_lossless_alpha_still` — passed
- `inspect_a_lossy_still_without_decoding_pixels` — passed
- `inspect_reports_animation_structure_from_the_container_only` — passed
- `limits_fire_from_the_header_before_any_allocation` — passed
- `malformed_input_gives_a_structured_error_and_never_panics` — passed
- `metadata_blobs_are_carried_verbatim_and_summarised` — passed
- `probe_reports_the_linked_library_version` — passed

### `encode_avif` — 12 passed

- `cancellation_is_honoured` — passed
- `float_and_cmyk_sources_are_refused_with_a_reason` — passed
- `icc_exif_and_xmp_are_embedded_and_the_rest_is_reported` — passed
- `lossless_refuses_combinations_that_cannot_be_exact` — passed
- `lossless_round_trip_is_sample_exact_for_8_bit_rgba` — passed
- `lossy_encode_maps_quality_chroma_depth_and_cicp_onto_real_flags` — passed
- `missing_helper_is_unsupported_by_engine_naming_the_path` — passed
- `multiple_frames_are_refused_rather_than_flattened` — passed
- `out_of_range_and_incompatible_parameters_are_refused_not_dropped` — passed
- `quality_100_is_not_treated_as_lossless` — passed
- `quality_changes_the_encoded_size_on_the_incompressible_fixture` — passed
- `wrong_params_variant_is_an_internal_error` — passed

### `encode_gif` — 21 passed

- `alpha_threshold_is_applied_explicitly_and_reported` — passed
- `alpha_threshold_produces_only_fully_transparent_or_fully_opaque_pixels` — passed
- `an_invalid_option_name_would_be_rejected_by_libvips` — passed
- `animation_frames_delays_and_loop_count_survive` — passed
- `bit_depth_and_max_colors_cap_the_palette` — passed
- `bitdepth_for_colors_is_the_smallest_that_fits` — passed
- `cancellation_is_honoured` — passed
- `density_is_reported_as_uncarryable` — passed
- `every_gifsave_parameter_changes_the_output` — passed
- `fields_without_a_libvips_counterpart_are_reported_as_not_in_engine` — passed
- `interframe_and_interpalette_maxerror_reach_the_encoder` — passed
- `keep_duplicate_frames_stops_identical_frames_being_merged` — passed
- `metadata_that_gif_cannot_carry_is_refused_with_a_reason` — passed
- `out_of_range_parameters_are_rejected` — passed
- `probe_reports_a_real_libvips_version` — passed
- `quantisation_is_always_labelled_lossy_and_never_lossless` — passed
- `reuse_palette_on_a_non_gif_source_is_reported` — passed
- `sixteen_bit_input_is_reduced_explicitly` — passed
- `still_encode_round_trips_through_the_decoder` — passed
- `the_option_names_are_the_ones_gifsave_declares` — passed
- `wrong_params_variant_and_empty_sequence_are_refused` — passed

### `encode_heif` — 15 passed

- `a_valid_icc_profile_does_reach_the_container` — passed
- `alpha_survives_the_helper_and_is_exact_when_lossless` — passed
- `av1_is_rejected_with_a_pointer_at_the_avif_adapter` — passed
- `cancellation_is_honoured` — passed
- `eight_bit_420_encodes_and_reopens_with_the_stored_geometry_and_chroma` — passed
- `encode_then_decode_reports_the_real_bit_depth_and_chroma` — passed
- `lossless_heic_round_trip_is_sample_exact` — passed
- `lossless_refuses_what_cannot_be_exact_and_quality_100_is_not_lossless` — passed
- `metadata_is_only_claimed_when_it_really_landed_in_the_container` — passed
- `missing_helper_is_unsupported_by_engine_naming_the_path` — passed
- `the_encoder_list_is_parsed_and_names_the_default_heic_plugin` — passed
- `the_encoder_parameter_list_is_parsed_exactly` — passed
- `the_installed_plugin_reports_the_parameters_this_module_documents` — passed
- `unsupported_values_are_refused_with_the_named_constraint` — passed
- `wrong_params_and_multiple_frames_are_refused` — passed

### `encode_jpeg` — 24 passed

- `a_lossless_transform_round_trips_and_reports_mcu_alignment` — passed
- `a_transform_of_a_non_mcu_aligned_image_reports_the_partial_blocks` — passed
- `a_transform_without_the_source_bytes_is_refused_with_a_suggestion` — passed
- `alpha_cmyk_and_multi_frame_inputs_are_refused_not_flattened` — passed
- `distance_targets_and_jpegli_options_are_refused_by_mozjpeg` — passed
- `every_mozjpeg_parameter_that_claims_an_effect_changes_the_bytes` — passed
- `grayscale_output_is_single_component_and_notes_the_ignored_chroma` — passed
- `jpegli_encodes_through_the_real_helper` — passed
- `jpegli_honours_cancellation` — passed
- `jpegli_only_switches_change_the_output_and_fixed_code_needs_baseline` — passed
- `jpegli_output_reopens_in_a_decoder_that_shares_no_code_with_it` — passed
- `jpegli_probe_finds_the_bundled_helper_or_says_where_it_looked` — passed
- `jpegli_quality_distance_chroma_and_scan_flags_reach_the_binary` — passed
- `jpegli_refuses_what_the_binary_cannot_do` — passed
- `jpegli_reports_what_it_really_embedded` — passed
- `jpegli_without_the_helper_reports_the_searched_path` — passed
- `metadata_is_embedded_or_refused_with_a_reason` — passed
- `out_of_range_parameters_are_reported_with_their_range` — passed
- `probe_reports_the_in_process_mozjpeg` — passed
- `quality_100_is_never_called_lossless` — passed
- `sixteen_bit_input_is_reduced_explicitly_and_recorded` — passed
- `structural_parameters_land_in_the_frame_header` — passed
- `transform_crop_and_strip_are_reported_as_destructive` — passed
- `xyb_output_round_trips_through_djpegli_and_its_own_icc_profile` — passed

### `encode_jxl` — 21 passed

- `a_reconstructible_jxl_round_trips_through_the_decoder_adapter` — passed
- `alpha_mode_is_recorded_when_the_image_has_no_alpha` — passed
- `animation_frame_count_and_timing_survive_a_round_trip` — passed
- `cancellation_is_reported_as_canceled` — passed
- `contradictory_mode_and_distance_combinations_are_refused` — passed
- `encoded_output_reopens_as_a_jpeg_xl` — passed
- `every_advertised_parameter_changes_the_bytes` — passed
- `frames_with_mismatched_geometry_are_refused_not_flattened` — passed
- `grayscale_and_gray_alpha_sources_are_encoded_as_grayscale` — passed
- `lossless_is_sample_exact_at_eight_bits_and_says_it_was_verified` — passed
- `lossless_is_sample_exact_at_sixteen_bits_including_hidden_rgb` — passed
- `metadata_is_embedded_and_the_unsupported_kinds_are_reported` — passed
- `parameter_ranges_are_enforced` — passed
- `probe_reports_the_bundled_library_and_any_gate` — passed
- `reconstruction_mode_reports_the_settings_that_do_not_apply` — passed
- `reconstruction_mode_without_a_jpeg_source_is_refused` — passed
- `sixteen_bit_input_is_not_silently_quantised` — passed
- `the_in_process_reconstruction_probe_is_honest_about_this_bundle` — passed
- `the_jpeg_to_jxl_to_jpeg_round_trip_is_byte_identical` — passed
- `the_wrong_params_variant_is_a_programming_error` — passed
- `vardct_at_distance_zero_is_not_called_lossless` — passed

### `encode_png` — 30 passed

- `allow_alter_is_reported_as_appearance_only` — passed
- `apng_16_bit_frames_keep_their_precision` — passed
- `apng_accepts_a_single_frame_and_says_so` — passed
- `apng_frame_samples_survive_exactly` — passed
- `apng_parameters_that_do_apply_change_the_output` — passed
- `apng_refuses_interlacing_with_the_named_constraint` — passed
- `apng_rejects_an_empty_sequence_and_the_wrong_params_variant` — passed
- `apng_rejects_the_parameters_only_oxipng_could_honour` — passed
- `apng_reports_the_options_it_could_not_apply` — passed
- `apng_separate_default_image_is_written_and_read_back` — passed
- `apng_timing_disposal_blend_and_rectangles_round_trip_exactly` — passed
- `apng_without_timing_uses_the_spec_zero_delay_and_reports_it` — passed
- `cancellation_is_honoured` — passed
- `eight_bit_round_trip_is_sample_exact` — passed
- `engine_versions_match_the_workspace_pins` — passed
- `every_advertised_still_parameter_changes_the_output` — passed
- `explicit_bit_depth_reduction_is_recorded_as_lossy` — passed
- `float_samples_are_refused_not_quantised` — passed
- `hidden_rgb_under_alpha_zero_survives_oxipng` — passed
- `last_index_transparent_puts_transparency_last` — passed
- `metadata_is_embedded_and_iptc_is_refused` — passed
- `multi_frame_input_is_refused_with_an_apng_suggestion` — passed
- `out_of_range_parameters_are_rejected_before_any_work` — passed
- `palette_dithering_and_speed_change_the_output` — passed
- `palette_max_colors_actually_changes_the_output` — passed
- `palette_quantisation_is_labelled_lossy_and_honours_max_colors` — passed
- `probes_report_the_right_engines` — passed
- `sixteen_bit_round_trip_is_sample_exact` — passed
- `strip_safe_chunks_reports_what_it_removed` — passed
- `wrong_params_variant_is_an_internal_error` — passed

### `encode_simple` — 26 passed

- `all_four_encoders_refuse_cmyk` — passed
- `bmp_drops_alpha_only_when_the_caller_asked_and_records_the_loss` — passed
- `bmp_keep_alpha_on_an_opaque_image_does_not_invent_a_channel` — passed
- `bmp_keeps_alpha_when_asked_and_the_result_decodes_back` — passed
- `bmp_reduces_16_bit_input_with_a_recorded_note` — passed
- `bmp_refuses_multi_frame_input` — passed
- `bmp_rejects_the_wrong_params_variant` — passed
- `bmp_reports_every_metadata_kind_and_the_density_it_cannot_write` — passed
- `cancellation_is_honoured_before_work_starts` — passed
- `ico_bmp_entries_are_written_when_asked` — passed
- `ico_entry_pixels_survive_at_the_source_size` — passed
- `ico_generates_every_requested_size` — passed
- `ico_refuses_multi_frame_input` — passed
- `ico_rejects_an_oversized_source_when_no_sizes_are_requested` — passed
- `ico_rejects_sizes_above_256_naming_the_limit` — passed
- `pnm_alpha_needs_pam_and_ascii_alpha_is_refused` — passed
- `pnm_ascii_16_bit_round_trips_too` — passed
- `pnm_binary_and_ascii_both_round_trip_8_bit_rgb` — passed
- `pnm_preserves_16_bit_gray` — passed
- `pnm_refuses_float_input` — passed
- `pnm_refuses_multi_frame_input_and_reports_metadata` — passed
- `qoi_expands_gray_to_rgb_exactly` — passed
- `qoi_linear_flag_reaches_the_header_and_changes_no_sample` — passed
- `qoi_refuses_16_bit_input_rather_than_quantising_it` — passed
- `qoi_refuses_multi_frame_input` — passed
- `qoi_round_trips_sample_exactly` — passed

### `encode_tiff` — 20 passed

- `a_bitdepth_libvips_would_silently_disable_is_refused` — passed
- `a_level_on_a_scheme_without_one_is_refused` — passed
- `a_lossy_scheme_is_not_sample_exact_and_never_claims_to_be` — passed
- `a_multipage_encode_keeps_every_page` — passed
- `a_multipage_request_with_a_single_page_policy_is_refused` — passed
- `a_predictor_with_sub_byte_samples_is_refused` — passed
- `a_requested_orientation_really_reaches_the_orientation_tag` — passed
- `a_tile_size_libtiff_would_reject_is_refused_here_first` — passed
- `alpha_and_the_rgb_hidden_under_it_survive_a_lossless_tiff_round_trip` — passed
- `every_advertised_option_changes_the_output` — passed
- `group4_without_one_bit_samples_is_refused` — passed
- `lossless_schemes_are_named_honestly` — passed
- `lossy_schemes_refuse_sixteen_bit_samples` — passed
- `lzw_and_deflate_write_a_readable_tiff` — passed
- `nicknames_are_the_libvips_enum_nicknames` — passed
- `premultiplying_alpha_is_a_real_change_and_is_reported_as_one` — passed
- `probe_reports_libvips_or_says_why_not` — passed
- `sixteen_bit_output_is_not_invented_from_eight_bit_input` — passed
- `the_lossless_schemes_are_sample_exact_at_eight_and_sixteen_bits` — passed
- `wrong_params_variant_is_a_programming_error` — passed

### `encode_webp` — 14 passed

- `cancellation_is_reported_as_canceled` — passed
- `every_advertised_parameter_reaches_the_encoder_and_changes_the_bytes` — passed
- `forbidden_combinations_are_refused_with_named_reasons` — passed
- `hidden_rgb_fixture_survives_a_lossless_exact_round_trip` — passed
- `lossless_with_exact_is_sample_exact_including_rgb_under_alpha_zero` — passed
- `lossless_without_exact_warns_that_hidden_rgb_may_change` — passed
- `metadata_is_embedded_and_the_unsupported_kinds_are_reported` — passed
- `multi_frame_input_becomes_a_real_animation_and_is_never_flattened` — passed
- `multi_frame_input_without_timing_is_refused_not_flattened` — passed
- `oversize_images_are_refused_naming_the_real_limit` — passed
- `probe_reports_the_linked_library_version` — passed
- `quality_100_is_never_called_lossless` — passed
- `sixteen_bit_input_is_reduced_explicitly_and_reported` — passed
- `the_wrong_params_variant_is_a_programming_error` — passed

### `engines` — 7 passed

- `a_missing_helper_directory_makes_helper_engines_unavailable_with_the_path` — passed
- `in_process_engines_report_their_real_versions` — passed
- `jpegli_reports_its_build_pin_and_never_a_usage_banner` — passed
- `libjxl_records_whether_this_build_can_transcode_jpeg` — passed
- `libvips_reports_the_version_of_the_library_that_is_loaded` — passed
- `probing_every_engine_yields_one_entry_each_with_no_duplicates` — passed
- `the_reported_crate_versions_are_the_ones_the_lock_resolved_for_do_codecs` — passed

### `ffi_jxl` — 14 passed

- `absurd_dimensions_hit_the_limit_before_allocation` — passed
- `alpha_distance_on_an_opaque_image_is_reported_not_silently_ignored` — passed
- `animation_frames_and_durations_survive` — passed
- `cancellation_is_honoured_on_both_sides` — passed
- `distance_changes_the_output_size` — passed
- `exif_and_xmp_boxes_round_trip` — passed
- `icc_profile_is_embedded_and_returned` — passed
- `jpeg_reconstruction_matches_what_this_libjxl_actually_supports` — passed
- `lossless_u16_rgba_round_trip_is_sample_exact_including_hidden_rgb` — passed
- `lossless_u8_rgb_round_trip_is_sample_exact` — passed
- `malformed_and_truncated_input_is_reported_not_panicked` — passed
- `parameter_ranges_are_enforced_before_libjxl_is_touched` — passed
- `reconstruction_requires_a_jpeg_source` — passed
- `versions_are_probed_from_the_loaded_library` — passed

### `ffi_mozjpeg` — 23 passed

- `baseline_and_progressive_are_really_different_structures` — passed
- `crop_snaps_to_mcu_and_reports_discarded_content` — passed
- `encoding_garbage_dimensions_returns_errors_rather_than_aborting` — passed
- `every_base_quant_table_index_encodes` — passed
- `every_chroma_mode_lands_in_the_frame_header` — passed
- `force_grayscale_transform_drops_chroma_losslessly` — passed
- `grayscale_output_is_single_component_and_notes_the_ignored_chroma` — passed
- `identity_transform_with_optimize_only_is_lossless_and_keeps_dimensions` — passed
- `impossible_rotation_flip_combinations_are_rejected` — passed
- `markers_survive_unless_stripped` — passed
- `metadata_markers_are_written_and_readable` — passed
- `oversized_xmp_is_reported_not_silently_dropped` — passed
- `parameter_ranges_are_enforced` — passed
- `per_component_quality_produces_a_different_file_than_the_base_quality` — passed
- `progressive_conversion_is_a_lossless_reordering` — passed
- `quality_changes_output_size_for_a_noisy_image` — passed
- `restart_interval_and_smoothing_reach_the_bitstream` — passed
- `rotation_of_an_aligned_image_is_perfect_and_swaps_dimensions` — passed
- `transforming_garbage_returns_an_error_and_never_aborts` — passed
- `trellis_settings_change_the_output` — passed
- `unaligned_rotation_reports_imperfection_and_trimming_honestly` — passed
- `version_reports_the_compiled_api` — passed
- `wrong_channel_counts_and_sizes_are_rejected` — passed

### `ffi_webp` — 11 passed

- `animation_encode_honours_cancellation` — passed
- `animation_round_trip_preserves_timing_and_loop_count` — passed
- `attaching_nothing_returns_the_input_unchanged` — passed
- `exact_preserves_rgb_under_zero_alpha` — passed
- `invalid_config_is_rejected_by_libwebp` — passed
- `lossless_still_round_trip_is_sample_exact` — passed
- `lossy_quality_changes_the_output_size_for_a_noisy_image` — passed
- `malformed_input_is_reported_not_panicked` — passed
- `metadata_chunks_attach_and_read_back` — passed
- `oversized_images_are_refused_by_format` — passed
- `versions_are_probed_not_hard_coded` — passed

### `helper` — 6 passed

- `cancel_kills_the_child` — passed
- `captures_stdout_and_zero_exit` — passed
- `display_never_builds_a_shell_string_with_unquoted_spaces` — passed
- `missing_executable_is_reported_not_panicked` — passed
- `nonzero_exit_becomes_helper_failed_with_stderr_excerpt` — passed
- `stdin_is_delivered` — passed

### `jpeg_header` — 11 passed

- `absurd_segment_length_is_rejected` — passed
- `baseline_420_three_components` — passed
- `exif_xmp_and_multi_chunk_icc` — passed
- `incomplete_icc_sequence_warns_but_still_parses` — passed
- `iptc_8bim_extraction` — passed
- `jfif_density_and_adobe_transform_and_comment` — passed
- `progressive_and_arithmetic_eligibility` — passed
- `rejects_non_jpeg_and_truncation` — passed
- `restart_interval_and_multiple_scans` — passed
- `sampling_factors_map_to_every_supported_mode` — passed
- `truncated_stream_warns_and_never_panics` — passed

### `limits` — 5 passed

- `absurd_header_dimensions_exceed_the_limit` — passed
- `frame_and_metadata_limits` — passed
- `sample_product_cannot_wrap` — passed
- `still_and_sequence_helpers_agree_with_the_parts` — passed
- `zero_dimension_is_malformed_not_a_limit` — passed

### `matrix` — 1 passed

- `the_checked_in_matrix_matches_this_build` — passed

### `parameters` — 4 passed

- `a_missing_engine_hides_its_parameters_rather_than_offering_a_dead_control` — passed
- `every_encodable_format_publishes_parameters` — passed
- `keys_are_unique_within_a_format` — passed
- `no_parameter_claims_that_a_maximum_quality_is_lossless` — passed

### `pixels` — 13 passed

- `alpha_add_and_drop_are_inverse_for_opaque_data` — passed
- `be_and_ne_u16_conversions` — passed
- `compositor_disposal_background_and_previous` — passed
- `compositor_rejects_out_of_canvas_rectangles` — passed
- `compositor_source_replaces_and_over_blends` — passed
- `gray_to_rgb_replicates_and_keeps_alpha` — passed
- `invert_undoes_adobe_cmyk_inversion` — passed
- `models_and_channels_round_trip` — passed
- `palette_expansion_with_and_without_trns` — passed
- `premultiply_round_trip_is_exact_for_full_alpha` — passed
- `premultiply_unpremultiply_zero_alpha_loses_hidden_rgb` — passed
- `subbyte_unpack_preserves_indices_then_scales_separately` — passed
- `to_rgba8_from_16_bit_gray_is_explicit_reduction` — passed

### `png_io` — 11 passed

- `apng_frame_outside_canvas_is_rejected` — passed
- `apng_round_trip_preserves_timing_disposal_and_rectangles` — passed
- `cancellation_is_honoured` — passed
- `float_samples_are_refused_not_silently_quantized` — passed
- `header_dimension_limit_is_enforced_before_decoding` — passed
- `indexed_output_and_expansion_round_trip` — passed
- `metadata_chunks_round_trip` — passed
- `ms_rational_is_exact_for_common_delays` — passed
- `truncated_png_is_malformed_and_never_panics` — passed
- `write_then_decode_preserves_16_bit_rgba_exactly` — passed
- `write_then_decode_preserves_8_bit_gray_exactly` — passed

### `registry` — 9 passed

- `a_bundle_that_is_not_there_gates_the_helper_backed_formats_rather_than_panicking` — passed
- `a_file_is_routed_by_its_signature_not_its_extension` — passed
- `an_explicitly_requested_engine_is_never_silently_substituted` — passed
- `an_unrecognised_file_is_reported_not_guessed` — passed
- `every_format_the_brief_requires_has_a_decoder_here` — passed
- `every_required_destination_has_an_encoder_here` — passed
- `formats_with_two_readers_expose_both_so_verification_has_a_second_opinion` — passed
- `import_only_formats_refuse_to_be_written_with_a_reason` — passed
- `the_engine_named_by_encode_params_can_always_be_built` — passed

### `sniff` — 14 passed

- `actl_scan_does_not_overflow_on_absurd_lengths` — passed
- `apng_detected_by_actl_before_idat` — passed
- `extension_fallback_for_camera_raw_and_svgz` — passed
- `fixed_signatures` — passed
- `ico_and_cur_directories` — passed
- `isobmff_brands` — passed
- `jp2_signature_box` — passed
- `jxl_container_signature_box` — passed
- `pnm_variants` — passed
- `riff_webp_only_with_webp_fourcc` — passed
- `short_and_empty_buffers_are_none` — passed
- `svg_needs_xml_and_svg_tag` — passed
- `tga_by_extension_and_footer` — passed
- `tiff_both_endians_and_bigtiff` — passed

### `tests` — 15 passed

- `tests::a_format_is_only_encodable_if_an_encoder_really_exists` — passed
- `tests::black_png_roundtrip_and_metadata` — passed
- `tests::every_decode_contract_states_its_pixel_models_and_precisions` — passed
- `tests::every_parameter_spec_names_the_engine_field_it_maps_to` — passed
- `tests::from_memory_and_stats` — passed
- `tests::gated_entries_name_their_constraint` — passed
- `tests::heic_and_jpegli_are_available_with_their_engine_information` — passed
- `tests::helper_engine_availability_is_read_off_the_disk` — passed
- `tests::loads_and_reports_version` — passed
- `tests::missing_file_is_io_or_unrecognized` — passed
- `tests::pointing_the_registry_at_a_directory_without_the_helpers_flips_available` — passed
- `tests::resize_with_kernel_option_and_invalid_option` — passed
- `tests::saver_discovery_reflects_bundle` — passed
- `tests::the_serde_key_matches_do_types` — passed
- `tests::the_snapshot_describes_this_installation_not_a_wish_list` — passed

### `verify` — 7 passed

- `a_deliberately_altered_hidden_pixel_is_reported_and_attributed` — passed
- `a_jxl_without_reconstruction_data_is_an_explicit_failure` — passed
- `every_required_destination_has_an_independent_decoder` — passed
- `garbage_is_a_verification_failure_not_a_panic` — passed
- `lossless_webp_is_reopened_by_the_pure_rust_decoder` — passed
- `png_written_here_is_reopened_bit_exactly_by_libvips` — passed
- `sixteen_bit_png_is_compared_at_sixteen_bits` — passed

### `vips_util` — 4 passed

- `kernel_names_are_libvips_nicknames` — passed
- `model_mapping_covers_gray_rgb_cmyk_and_rejects_more` — passed
- `option_values_with_delimiters_are_refused` — passed
- `precision_mapping_rejects_unsupported_formats` — passed
