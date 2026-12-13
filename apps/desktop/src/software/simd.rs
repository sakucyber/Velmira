//! x86-64 guarantees SSE2. Keep the math identical to the scalar, premultiplied
//! fallback. A vector holds two RGBA pixels in 16-bit lanes during interpolation.
use eframe::egui::Color32;
use std::arch::x86_64::*;

#[inline(always)]
fn over(src: __m128i, base: __m128i) -> __m128i {
    // SAFETY: these operate only on SSE2 registers.
    unsafe {
        let alpha = _mm_shufflehi_epi16::<0xff>(_mm_shufflelo_epi16::<0xff>(src));
        let inverse = _mm_sub_epi16(_mm_set1_epi16(255), alpha);
        let weighted = _mm_mullo_epi16(base, inverse);
        // Rounded division by 255.
        let t = _mm_add_epi16(weighted, _mm_set1_epi16(128));
        let scaled = _mm_srli_epi16::<8>(_mm_add_epi16(t, _mm_srli_epi16::<8>(t)));
        _mm_add_epi16(src, scaled)
    }
}

#[inline(always)]
fn mix(left: __m128i, right: __m128i, f: __m128i) -> __m128i {
    // SAFETY: 0..=255 channels and 0..=256 weights bound the weighted sum.
    unsafe {
        let delta = _mm_mullo_epi16(_mm_sub_epi16(right, left), f);
        let value = _mm_add_epi16(_mm_slli_epi16::<8>(left), delta);
        _mm_srli_epi16::<8>(_mm_add_epi16(value, _mm_set1_epi16(128)))
    }
}

#[inline(always)]
fn rgba_to_bgra(color: __m128i) -> __m128i {
    // SAFETY: the immediate 0xc6 selects lanes [2,1,0,3] in each pixel.
    unsafe { _mm_shufflehi_epi16::<0xc6>(_mm_shufflelo_epi16::<0xc6>(color)) }
}

pub(super) fn fill(row: &mut [u32], tint: [u8; 4]) {
    if tint == [0; 4] {
        return;
    }
    let (groups, rest) = row.as_chunks_mut::<4>();
    // SAFETY: each unaligned load/store addresses exactly four u32 pixels.
    unsafe {
        let zero = _mm_setzero_si128();
        let src = _mm_set1_epi32(i32::from_le_bytes(tint));
        let src = rgba_to_bgra(_mm_unpacklo_epi8(src, zero));
        let alpha = _mm_set1_epi32(0xff000000u32 as i32);
        for group in groups {
            let ptr = group.as_mut_ptr().cast();
            let prev = _mm_loadu_si128(ptr);
            let lo = over(src, _mm_unpacklo_epi8(prev, zero));
            let hi = over(src, _mm_unpackhi_epi8(prev, zero));
            let color = _mm_or_si128(alpha, _mm_packus_epi16(lo, hi));
            _mm_storeu_si128(ptr, color);
        }
    }
    for p in rest {
        super::blend(p, tint);
    }
}

/// Blend four sub-pixel translated samples per step. The native-size path
/// reads adjacent groups. Scaling gathers pairs of adjacent texels instead.
pub(super) fn texture(
    row: &mut [u32],
    top: &[Color32],
    bottom: &[Color32],
    u: i64,
    step: i64,
    fy: u16,
    opacity: u8,
) {
    const { assert!(std::mem::size_of::<Color32>() == 4) }
    assert!(row.len().is_multiple_of(4));
    // SAFETY: each load includes both texels. The last coordinate and the
    // first are within the source rows, and all intermediate offsets increase.
    assert!(u >= 0 && step > 0 && step <= (4096 << 16) && !row.is_empty());
    let last = (u as u64 + step as u64 * (row.len() - 1) as u64) >> 16;
    assert!(last + 1 < top.len().min(bottom.len()) as u64);
    unsafe {
        let zero = _mm_setzero_si128();
        let weight_x = _mm_set1_epi16(((u >> 8) & 255) as i16);
        let weight_y = _mm_set1_epi16(fy as i16);
        let fade = _mm_set1_epi16(i16::from(opacity) + i16::from(opacity >= 128));
        let alpha = _mm_set1_epi32(0xff000000u32 as i32);
        let direct = step == 65536;
        for (i, group) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let x = u + i as i64 * 4 * step;
            let load = |source: &[Color32]| {
                let ptr = |a: i64| source.as_ptr().add((a >> 16) as usize).cast();
                if direct {
                    let a = _mm_loadu_si128(ptr(x));
                    if (x >> 8) & 255 == 0 {
                        return (_mm_unpacklo_epi8(a, zero), _mm_unpackhi_epi8(a, zero));
                    }
                    let b = _mm_loadu_si128(ptr(x + 65536));
                    return (
                        mix(
                            _mm_unpacklo_epi8(a, zero),
                            _mm_unpacklo_epi8(b, zero),
                            weight_x,
                        ),
                        mix(
                            _mm_unpackhi_epi8(a, zero),
                            _mm_unpackhi_epi8(b, zero),
                            weight_x,
                        ),
                    );
                }
                let pair = |x: i64| {
                    let a = _mm_loadl_epi64(ptr(x));
                    let b = _mm_loadl_epi64(ptr(x + step));
                    // Each load contains left and right RGBA pixels.
                    let pairs = _mm_unpacklo_epi32(a, b);
                    let left = _mm_unpacklo_epi8(pairs, zero);
                    let right = _mm_unpackhi_epi8(pairs, zero);
                    let fx = |v| (((v >> 8) & 255i64) as i32) * 65537;
                    let fx = _mm_set_epi32(fx(x + step), fx(x + step), fx(x), fx(x));
                    mix(left, right, fx)
                };
                (pair(x), pair(x + 2 * step))
            };
            let (mut lo, mut hi) = load(top);
            if fy != 0 {
                let (a, b) = load(bottom);
                lo = mix(lo, a, weight_y);
                hi = mix(hi, b, weight_y);
            }
            if opacity != 255 {
                lo = mix(zero, lo, fade);
                hi = mix(zero, hi, fade);
            }
            // Match scalar blend's transparent-pixel no-op even when a group
            // also contains opaque pixels and the destination was just cleared.
            let transparent = _mm_cmpeq_epi32(_mm_packus_epi16(lo, hi), zero);
            if _mm_movemask_epi8(transparent) == 0xffff {
                continue;
            }
            let ptr = group.as_mut_ptr().cast();
            let prev = _mm_loadu_si128(ptr);
            let lo = over(rgba_to_bgra(lo), _mm_unpacklo_epi8(prev, zero));
            let hi = over(rgba_to_bgra(hi), _mm_unpackhi_epi8(prev, zero));
            let color = _mm_or_si128(
                _mm_andnot_si128(transparent, alpha),
                _mm_packus_epi16(lo, hi),
            );
            _mm_storeu_si128(ptr, color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{blend, egui, texture_span, ColorImage};
    use super::*;

    #[test]
    fn fill_matches_scalar_blending_including_the_tail() {
        let background = [
            0, 0xff120123, 0xffffffff, 0xff9a30db, 0xff090817, 0xff075dde, 0,
        ];
        for alpha in 0..=255 {
            let tint = [alpha / 2, alpha, 255 - alpha, alpha];
            let mut actual = background;
            fill(&mut actual, tint);
            let mut expected = background;
            for pixel in &mut expected {
                blend(pixel, tint);
            }
            assert_eq!(actual, expected, "alpha={alpha}");
        }
    }

    #[test]
    fn translated_and_scaled_rows_match_individual_scalar_samples() {
        let image = ColorImage::new(
            [31, 2],
            (0..62)
                .map(|i| match i % 4 {
                    0 => Color32::TRANSPARENT,
                    1 => Color32::from_rgb(i, 255 - i, 20),
                    _ => Color32::from_rgba_premultiplied(77, 11, i, 95),
                })
                .collect(),
        );
        let background =
            std::array::from_fn::<_, 27, _>(|i| if i % 2 == 0 { 0 } else { 0xff9268bc });
        for (start, step) in [(0., 1.), (0.375, 1.), (-0.25, 0.625), (0.75, 1.5)] {
            for y in [0., 0.375, 0.999] {
                for opacity in [0, 1, 127, 128, 254, 255] {
                    let mut actual = background;
                    texture_span(&mut actual, &image, egui::vec2(start, y), step, opacity);
                    let mut expected = background;
                    for (i, pixel) in expected.iter_mut().enumerate() {
                        let uv = egui::vec2(start + i as f32 * step, y);
                        texture_span(std::slice::from_mut(pixel), &image, uv, step, opacity);
                    }
                    assert_eq!(
                        actual, expected,
                        "start={start} step={step} y={y} opacity={opacity}"
                    );
                }
            }
        }
    }
}
