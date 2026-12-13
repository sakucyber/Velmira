//! Scan-convert egui triangle meshes. Samples have premultiplied sRGB colors,
//! and half-open spans share each pixel with exactly one triangle.
use eframe::egui::{
    self,
    epaint::{Primitive, Vertex},
    Color32, ColorImage, TextureId,
};
use std::{collections::HashMap, sync::Arc};

#[cfg(target_arch = "x86_64")]
#[path = "simd.rs"]
mod simd;

#[derive(Default)]
pub(crate) struct Surface {
    textures: HashMap<TextureId, Arc<ColorImage>>,
    // Keep the previous draw list, not another copy of the page-sized surface.
    last: Option<(f32, Vec<egui::ClippedPrimitive>)>,
    pub size: [usize; 2],
    pub pixels: Vec<u32>,
}

impl Surface {
    pub fn paint(
        &mut self,
        window: [u32; 2],
        point_scale: f32,
        jobs: Vec<egui::ClippedPrimitive>,
        delta: egui::TexturesDelta,
    ) {
        // Bound the single back buffer even if the window spans many monitors.
        let area = window[0] as f64 * window[1] as f64;
        let scale = (8_400_000.0 / area.max(1.0)).sqrt().min(1.0);
        let size = window.map(|n| ((n as f64 * scale) as usize).max(1));
        let [width, height] = size;
        let pixels = point_scale * scale as f32;
        let full = [0, 0, width, height];
        let dirty = match self.last.take() {
            Some((old_scale, previous)) if self.size == size && old_scale == pixels => {
                damage(&previous, &jobs, &delta, pixels, size)
            }
            _ => full,
        };
        self.size = size;
        if self.pixels.len() != width * height {
            self.pixels = vec![0; width * height];
        } else if dirty == full {
            self.pixels.fill(0);
        } else {
            let [x, y, x1, y1] = dirty;
            for row in y..y1 {
                self.pixels[row * width + x..row * width + x1].fill(0);
            }
        }
        for (id, patch) in delta.set {
            let egui::ImageData::Color(image) = patch.image;
            if let Some([x, y]) = patch.pos {
                if let Some(tex) = self.textures.get_mut(&id) {
                    let tex = Arc::make_mut(tex);
                    let [w, h] = image.size;
                    let [stride, rows] = tex.size;
                    if x + w <= stride && y + h <= rows && w > 0 {
                        for (row, data) in image.pixels.chunks_exact(w).enumerate() {
                            let start = (y + row) * stride + x;
                            tex.pixels[start..start + w].copy_from_slice(data);
                        }
                    }
                }
            } else if !image.pixels.is_empty() {
                self.textures.insert(id, image);
            }
        }
        let mut list_bytes = jobs.capacity() * std::mem::size_of::<egui::ClippedPrimitive>();
        for job in &jobs {
            let Primitive::Mesh(mesh) = &job.primitive else {
                continue;
            };
            list_bytes += mesh.vertices.capacity() * std::mem::size_of::<Vertex>()
                + mesh.indices.capacity() * std::mem::size_of::<u32>();
            if dirty == [0; 4] {
                continue;
            }
            let Some(texture) = self.textures.get(&mesh.texture_id) else {
                continue;
            };
            let r = job.clip_rect;
            let bounds = [
                ((r.left() * pixels).round() as usize).max(dirty[0]),
                ((r.top() * pixels).round() as usize).max(dirty[1]),
                ((r.right() * pixels).round() as usize).min(dirty[2]),
                ((r.bottom() * pixels).round() as usize).min(dirty[3]),
            ];
            if bounds[0] >= bounds[2] || bounds[1] >= bounds[3] {
                continue;
            }
            for indices in mesh.indices.as_chunks::<3>().0 {
                let tri = indices.map(|i| mesh.vertices[i as usize]);
                triangle(&mut self.pixels, width, bounds, pixels, texture, tri);
            }
        }
        for id in delta.free {
            self.textures.remove(&id);
            if jobs
                .iter()
                .any(|j| matches!(&j.primitive, Primitive::Mesh(m) if m.texture_id == id))
            {
                list_bytes = usize::MAX;
            }
        }
        if list_bytes <= 2 * 1024 * 1024 {
            self.last = Some((pixels, jobs));
        }
    }
}

/// Restrict repainting to the union of old and new changed geometry. Clips
/// move during scrolling. Both sides matter when content moves or disappears.
/// A texture update can alter pixels without changing any vertices.
fn damage(
    old: &[egui::ClippedPrimitive],
    new: &[egui::ClippedPrimitive],
    delta: &egui::TexturesDelta,
    scale: f32,
    [width, height]: [usize; 2],
) -> [usize; 4] {
    let mut area = egui::Rect::NOTHING;
    fn mesh(list: &[egui::ClippedPrimitive], i: usize) -> Option<(&egui::Mesh, egui::Rect)> {
        let job = list.get(i)?;
        match &job.primitive {
            Primitive::Mesh(mesh) => Some((mesh, job.clip_rect)),
            _ => None,
        }
    }
    for i in 0..old.len().max(new.len()) {
        let (before, after) = (mesh(old, i), mesh(new, i));
        if before == after
            && after.is_none_or(|(m, _)| !delta.set.iter().any(|(id, _)| *id == m.texture_id))
        {
            continue;
        }
        for (mesh, clip) in [before, after].into_iter().flatten() {
            let visible = mesh.calc_bounds().intersect(clip);
            if visible.is_positive() {
                area = area.union(visible);
            }
        }
    }
    if !area.is_positive() {
        return [0; 4];
    }
    [
        ((area.left() * scale).floor() as usize).min(width),
        ((area.top() * scale).floor() as usize).min(height),
        ((area.right() * scale).ceil() as usize).min(width),
        ((area.bottom() * scale).ceil() as usize).min(height),
    ]
}

#[derive(Clone, Copy)]
struct Point {
    x: f32,
    y: f32,
    uv: egui::Vec2,
    color: [f32; 4],
}

impl Point {
    fn between(self, other: Self, f: f32) -> Self {
        Self {
            x: self.x + (other.x - self.x) * f,
            y: self.y + (other.y - self.y) * f,
            uv: self.uv + (other.uv - self.uv) * f,
            color: std::array::from_fn(|i| self.color[i] + (other.color[i] - self.color[i]) * f),
        }
    }
    fn at(self, other: Self, y: f32) -> Self {
        self.between(other, (y - self.y) / (other.y - self.y))
    }
}

fn triangle(
    dst: &mut [u32],
    stride: usize,
    [left, top, right, bottom]: [usize; 4],
    scale: f32,
    tex: &ColorImage,
    vertices: [Vertex; 3],
) {
    let solid = vertices.iter().all(|v| v.uv == egui::epaint::WHITE_UV);
    let uniform = vertices[0].color == vertices[1].color && vertices[0].color == vertices[2].color;
    let tint = vertices[0].color.to_array();
    let mut points = vertices.map(|v| Point {
        x: v.pos.x * scale,
        y: v.pos.y * scale,
        uv: egui::vec2(
            v.uv.x * tex.width() as f32 - 0.5,
            v.uv.y * tex.height() as f32 - 0.5,
        ),
        color: v.color.to_array().map(f32::from),
    });
    points.sort_unstable_by(|a, b| a.y.total_cmp(&b.y));
    let [a, b, c] = points;
    let y0 = (((a.y - 0.5).ceil()) as usize).max(top);
    let y1 = (((c.y - 0.5).ceil()) as usize).min(bottom);
    for y in y0..y1 {
        let cy = y as f32 + 0.5;
        let mut l = a.at(c, cy);
        let mut r = if cy < b.y { a.at(b, cy) } else { b.at(c, cy) };
        if r.x < l.x {
            std::mem::swap(&mut l, &mut r);
        }
        let x0 = ((l.x - 0.5).ceil() as usize).max(left);
        let x1 = ((r.x - 0.5).ceil() as usize).min(right);
        if x0 >= x1 {
            continue;
        }
        let line = &mut dst[y * stride + x0..y * stride + x1];
        if solid && uniform {
            if tint[3] == 255 {
                line.fill(pack(tint));
            } else {
                #[cfg(target_arch = "x86_64")]
                simd::fill(line, tint);
                #[cfg(not(target_arch = "x86_64"))]
                for p in line {
                    blend(p, tint);
                }
            }
            continue;
        }
        let step = 1.0 / (r.x - l.x);
        let start = (x0 as f32 + 0.5 - l.x) * step;
        let uv0 = l.uv + (r.uv - l.uv) * start;
        let duv = (r.uv - l.uv) * step;
        if !solid
            && uniform
            && tint.iter().all(|v| *v == tint[0])
            && duv.y.abs() < 1.0e-5
            && line.len() >= 8
        {
            texture_span(line, tex, uv0, duv.x, tint[3]);
            continue;
        }
        for (x, pixel) in line.iter_mut().enumerate() {
            let mut color = if uniform {
                tint
            } else {
                l.between(r, start + x as f32 * step)
                    .color
                    .map(|v| (v + 0.5) as u8)
            };
            if !solid {
                let sample = sample(tex, uv0 + duv * x as f32);
                if color == [255; 4] {
                    color = sample;
                } else {
                    for (value, s) in color.iter_mut().zip(sample) {
                        *value = mul(*value, s);
                    }
                }
            }
            blend(pixel, color);
        }
    }
}

// Flat pages, covers and animation frames have constant UV height per
// scanline. Interpolate four separated channels in parallel with 8-bit weights.
fn texture_span(line: &mut [u32], tex: &ColorImage, uv: egui::Vec2, step: f32, opacity: u8) {
    let width = tex.width();
    let v = uv.y.clamp(0.0, (tex.height() - 1) as f32);
    let row = v as usize;
    let fy = ((v - row as f32) * 256.0 + 0.5) as u64;
    let top = &tex.pixels[row * width..][..width];
    let bottom = &tex.pixels[(row + 1).min(tex.height() - 1) * width..][..width];
    let mut u = (uv.x * 65536.0).round() as i64;
    let dx = (step * 65536.0).round() as i64;
    let max = ((width - 1) as i64) << 16;
    if opacity == 0 {
        return;
    }
    #[cfg(target_arch = "x86_64")]
    let line = if (1..=(4096 << 16)).contains(&dx) && u > -dx && u < max && line.len() >= 12 {
        let line = if u < 0 {
            // The first sample clamps to the edge during a leftward subpixel shift.
            texture_span(&mut line[..1], tex, uv, step, opacity);
            u += dx;
            &mut line[1..]
        } else {
            line
        };
        let count = line.len().min(((max - u + dx - 1) / dx).max(0) as usize) & !3;
        let (run, remainder) = line.split_at_mut(count);
        if !run.is_empty() {
            simd::texture(run, top, bottom, u, dx, fy as u16, opacity);
        }
        u += dx * count as i64;
        remainder
    } else {
        line
    };
    let unpack = |color: Color32| {
        let [r, g, b, a] = color.to_array().map(u64::from);
        b | (g << 16) | (r << 32) | (a << 48)
    };
    const MASK: u64 = 0x00ff_00ff_00ff_00ff;
    const HALF: u64 = 0x0080_0080_0080_0080;
    let lerp = |a: u64, b: u64, f: u64| ((a * (256 - f) + b * f + HALF) >> 8) & MASK;
    for dst in line {
        let fixed = u.clamp(0, max) as usize;
        let left = fixed >> 16;
        let right = (left + 1).min(width - 1);
        let fx = ((fixed >> 8) & 255) as u64;
        let a = lerp(unpack(top[left]), unpack(top[right]), fx);
        let b = lerp(unpack(bottom[left]), unpack(bottom[right]), fx);
        let mut color = lerp(a, b, fy);
        if opacity < 255 {
            color = lerp(0, color, u64::from(opacity) + u64::from(opacity >= 128));
        }
        blend(
            dst,
            [
                (color >> 32) as u8,
                (color >> 16) as u8,
                color as u8,
                (color >> 48) as u8,
            ],
        );
        u += dx;
    }
}

fn sample(tex: &ColorImage, uv: egui::Vec2) -> [u8; 4] {
    let x = uv.x.clamp(0.0, (tex.width() - 1) as f32);
    let y = uv.y.clamp(0.0, (tex.height() - 1) as f32);
    let (i, j) = (x as usize, y as usize);
    let fx = ((x - i as f32) * 256.0 + 0.5) as u32;
    let fy = ((y - j as f32) * 256.0 + 0.5) as u32;
    if (fx == 0 || fx == 256) && (fy == 0 || fy == 256) {
        return tex[(i + usize::from(fx == 256), j + usize::from(fy == 256))].to_array();
    }
    let next_x = (i + 1).min(tex.width() - 1);
    let next_y = (j + 1).min(tex.height() - 1);
    let mix = |a: Color32, b: Color32| {
        let [l, r] = [a, b].map(|c| c.to_array().map(u32::from));
        std::array::from_fn::<_, 4, _>(|k| l[k] * (256 - fx) + r[k] * fx)
    };
    let lo = mix(tex[(i, j)], tex[(next_x, j)]);
    let hi = mix(tex[(i, next_y)], tex[(next_x, next_y)]);
    std::array::from_fn(|k| ((lo[k] * (256 - fy) + hi[k] * fy + 32768) >> 16) as u8)
}

#[inline(always)]
fn mul(a: u8, b: u8) -> u8 {
    ((u16::from(a) * u16::from(b) + 127) / 255) as u8
}

#[inline(always)]
fn pack([r, g, b, _]: [u8; 4]) -> u32 {
    u32::from_le_bytes([b, g, r, 255])
}

#[inline(always)]
fn blend(dst: &mut u32, src: [u8; 4]) {
    if src[3] == 255 {
        *dst = pack(src);
    } else if src != [0; 4] {
        let [b, g, r, _] = dst.to_le_bytes();
        let inv = 255 - src[3];
        *dst = pack([
            src[0].saturating_add(mul(r, inv)),
            src[1].saturating_add(mul(g, inv)),
            src[2].saturating_add(mul(b, inv)),
            255,
        ]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damage_matches_full_redraw_after_move_clip_patch_and_removal() {
        use egui::{epaint::ImageDelta, pos2, vec2, ClippedPrimitive, Rect, TextureOptions};
        let id = TextureId::Managed(7);
        let rect = |x| Rect::from_min_size(pos2(x, 1.), vec2(16., 9.));
        let job = |x, clip_rect| {
            let mut mesh = egui::Mesh::with_texture(id);
            mesh.add_rect_with_uv(
                rect(x),
                Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
                Color32::WHITE,
            );
            ClippedPrimitive {
                clip_rect,
                primitive: Primitive::Mesh(mesh),
            }
        };
        let mut cached = Surface::default();
        let mut reference = Surface::default();
        let mut render = |jobs: Vec<ClippedPrimitive>, delta: egui::TexturesDelta| {
            cached.paint([64, 20], 1.5, jobs.clone(), delta.clone());
            reference.last = None;
            reference.paint([64, 20], 1.5, jobs, delta);
            assert_eq!(cached.pixels, reference.pixels);
        };
        let set = |patch| egui::TexturesDelta {
            set: vec![(id, patch)],
            free: vec![],
        };
        let full = ImageDelta::full(
            ColorImage::filled([2, 2], Color32::RED),
            TextureOptions::LINEAR,
        );
        let old = job(1., Rect::EVERYTHING);
        let moved = job(17.5, Rect::EVERYTHING);
        assert_eq!(
            damage(
                std::slice::from_ref(&old),
                std::slice::from_ref(&moved),
                &Default::default(),
                1.5,
                [64, 20]
            ),
            [1, 1, 51, 15]
        );
        render(vec![old], set(full));
        render(vec![moved], Default::default());
        let clipped = job(17.5, rect(24.));
        render(vec![clipped.clone()], Default::default());
        let patch = ImageDelta::partial(
            [1, 0],
            ColorImage::filled([1, 2], Color32::BLUE),
            TextureOptions::LINEAR,
        );
        render(vec![clipped.clone()], set(patch));
        render(vec![clipped.clone()], Default::default());
        render(vec![], Default::default());
        render(
            vec![clipped.clone()],
            egui::TexturesDelta {
                set: vec![],
                free: vec![id],
            },
        );
        render(vec![clipped], Default::default());
        assert!(cached.pixels.iter().all(|p| *p == 0));
    }

    #[test]
    fn scaled_triangles_share_pixels_and_respect_the_clip() {
        let tex = ColorImage::filled([1, 1], Color32::WHITE);
        let base = pack([0, 0, 255, 255]);
        let mut dst = vec![base; 8 * 8];
        let corners = [(0., 0.), (4., 0.), (4., 4.), (0., 4.)].map(|(x, y)| Vertex {
            pos: egui::pos2(x, y),
            uv: egui::epaint::WHITE_UV,
            color: Color32::from_rgba_premultiplied(128, 0, 0, 128),
        });
        for indices in [[0, 1, 2], [0, 2, 3]] {
            triangle(
                &mut dst,
                8,
                [1, 2, 7, 8],
                2.0,
                &tex,
                indices.map(|i| corners[i]),
            );
        }
        for (n, pixel) in dst.iter().enumerate() {
            assert_eq!(
                *pixel,
                if (1..7).contains(&(n % 8)) && n / 8 >= 2 {
                    pack([128, 0, 127, 255])
                } else {
                    base
                },
                "pixel {n}"
            );
        }
    }

    #[test]
    fn filtered_scanlines_match_reference_at_edges_and_in_reverse() {
        let tex = ColorImage::new(
            [2, 2],
            vec![
                Color32::RED,
                Color32::BLUE,
                Color32::GREEN,
                Color32::TRANSPARENT,
            ],
        );
        for (origin, step) in [(-0.5, 0.125), (1.5, -0.125)] {
            for opacity in [0, 90, 255] {
                let base = pack([24, 54, 76, 255]);
                let mut row = [base; 17];
                let uv = egui::vec2(origin, 0.375);
                texture_span(&mut row, &tex, uv, step, opacity);
                for (n, pixel) in row.iter().enumerate() {
                    let value = sample(&tex, uv + egui::vec2(step * n as f32, 0.));
                    let mut expected = base;
                    blend(&mut expected, value.map(|v| mul(v, opacity)));
                    for (actual, expected) in
                        pixel.to_le_bytes().into_iter().zip(expected.to_le_bytes())
                    {
                        assert!(actual.abs_diff(expected) <= 2);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "frames.rs"]
mod frames;
