use std::path::Path;

use ab_glyph::{point, Font, FontRef, Glyph, ScaleFont};
use image::{ImageError, Rgba, RgbaImage};
use unicode_linebreak::linebreaks;

use super::WIDTH;

const HORIZONTAL_MARGIN: u32 = 44;
const INLINE_PADDING: u32 = 22;
const BLOCK_PADDING: u32 = 18;
const ROW_HEIGHT: u32 = 53;
const FONT_SIZE: f32 = 46.0;
const ROWS_PER_CAPTION: usize = 3;
const INNER_WIDTH: f32 = (WIDTH - 2 * (HORIZONTAL_MARGIN + INLINE_PADDING)) as f32;

pub(super) fn write_pages(
    folder: &Path,
    font: &FontRef<'_>,
    subtitle: &str,
) -> Result<usize, ImageError> {
    let font = font.as_scaled(FONT_SIZE);
    let subtitle = subtitle.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut lines = Vec::new();
    wrap_lines(&font, &subtitle, &mut lines);
    for (index, lines) in lines.chunks(ROWS_PER_CAPTION).enumerate() {
        let overlay = caption_image(&font, lines);
        overlay.save(folder.join(format!("captions-{index}.png")))?;
    }
    Ok(lines.len().div_ceil(ROWS_PER_CAPTION))
}

fn wrap_lines<F: Font>(font: &impl ScaleFont<F>, text: &str, lines: &mut Vec<String>) {
    let mut line = String::new();
    let mut end = 0;
    for (next, _) in linebreaks(text) {
        let part = text[end..next].trim_end();
        let part_width = width(font, part);
        line.push_str(part);
        if width(font, &line) > INNER_WIDTH {
            line.truncate(line.len() - part.len());
            push_line(&mut line, lines);
            if part_width > INNER_WIDTH {
                push_long_word(font, part, &mut line, lines);
            } else {
                line.push_str(part.trim_start());
            }
        }
        line.push_str(&text[end + part.len()..next]);
        end = next;
    }
    push_line(&mut line, lines);
}

fn push_long_word<F: Font>(
    font: &impl ScaleFont<F>,
    word: &str,
    line: &mut String,
    lines: &mut Vec<String>,
) {
    for character in word.trim_start().chars() {
        line.push(character);
        if width(font, line) > INNER_WIDTH {
            line.pop();
            push_line(line, lines);
            line.push(character);
        }
    }
}

fn push_line(line: &mut String, lines: &mut Vec<String>) {
    let text = line.trim();
    if !text.is_empty() {
        lines.push(text.to_owned());
    }
    line.clear();
}

fn width<F: Font>(font: &impl ScaleFont<F>, text: &str) -> f32 {
    text.chars().map(|c| font.h_advance(font.glyph_id(c))).sum()
}

fn caption_image<F: Font>(font: &impl ScaleFont<F>, lines: &[String]) -> RgbaImage {
    let content_width = lines
        .iter()
        .map(|line| width(font, line))
        .fold(0.0, f32::max);
    let width = ((content_width.ceil() as u32 + 2 * INLINE_PADDING).max(140) + 1) & !1;
    let height = (lines.len() as u32 * ROW_HEIGHT + 2 * BLOCK_PADDING + 1) & !1;
    let mut image = RgbaImage::new(width, height);
    const RADIUS: u32 = 15;
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        let dx = RADIUS.saturating_sub(x.min(width - 1 - x));
        let dy = RADIUS.saturating_sub(y.min(height - 1 - y));
        if dx * dx + dy * dy <= RADIUS * RADIUS {
            *pixel = Rgba([13, 19, 29, 222]);
        }
    }
    for (index, line) in lines.iter().enumerate() {
        let mut x = (width as f32 - self::width(font, line)) / 2.0;
        let y = (BLOCK_PADDING + index as u32 * ROW_HEIGHT) as f32
            + (ROW_HEIGHT as f32 + font.ascent() + font.descent()) / 2.0;
        for character in line.chars() {
            let id = font.glyph_id(character);
            let glyph = Glyph {
                id,
                scale: font.scale(),
                position: point(x, y),
            };
            if let Some(outline) = font.outline_glyph(glyph) {
                let bounds = outline.px_bounds();
                outline.draw(|px, py, coverage| {
                    let x = bounds.min.x as i32 + px as i32;
                    let y = bounds.min.y as i32 + py as i32;
                    if let Some(pixel) = image.get_pixel_mut_checked(x as u32, y as u32) {
                        let alpha = pixel[3] as f32 / 255.0;
                        let remaining = alpha * (1.0 - coverage);
                        let out_alpha = coverage + remaining;
                        if out_alpha > 0.0 {
                            for component in &mut pixel.0[..3] {
                                *component = ((255.0 * coverage
                                    + f32::from(*component) * remaining)
                                    / out_alpha)
                                    .round() as u8;
                            }
                            pixel[3] = (out_alpha * 255.0).round() as u8;
                        }
                    }
                });
            }
            x += font.h_advance(id);
        }
    }
    image
}
