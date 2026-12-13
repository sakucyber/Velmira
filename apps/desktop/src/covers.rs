use crossbeam_channel::{bounded, Receiver, Sender};
use eframe::egui::{self, Color32, ColorImage, TextureHandle, TextureOptions};
use std::{
    collections::{HashSet, VecDeque},
    thread,
};
use vm_core::BookSummary;
use vm_store::{Command, CoverSize, Store};

const CACHE_CAPACITY: usize = 40;
const IN_FLIGHT: usize = 2;
type CoverEntry = (String, Option<TextureHandle>);
type LoadCover = (String, Vec<u8>);

pub struct ShelfCovers {
    known: VecDeque<CoverEntry>,
    in_flight: HashSet<String>,
    decode: Sender<LoadCover>,
    completed: Receiver<CoverEntry>,
}

impl ShelfCovers {
    pub fn spawn(ctx: egui::Context) -> std::io::Result<Self> {
        let (decode, requests) = bounded::<LoadCover>(IN_FLIGHT);
        let (results, completed) = bounded(IN_FLIGHT);
        thread::Builder::new()
            .name("velmira-covers".into())
            .spawn(move || {
                for (id, bytes) in requests {
                    let texture = vm_media::decode_page(&bytes, 320).ok().map(|image| {
                        let color = ColorImage::from_rgba_unmultiplied(
                            [image.width as usize, image.height as usize],
                            &image.pixels,
                        );
                        ctx.load_texture("book-cover", color, TextureOptions::LINEAR)
                    });
                    if results.send((id, texture)).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            })?;
        Ok(Self {
            known: VecDeque::new(),
            in_flight: HashSet::new(),
            decode,
            completed,
        })
    }

    pub fn poll(&mut self) {
        while let Ok((id, texture)) = self.completed.try_recv() {
            self.finish(id, texture);
        }
    }

    pub fn loaded(&mut self, id: String, bytes: Option<Vec<u8>>) {
        if let Some(bytes) = bytes {
            if self.decode.try_send((id.clone(), bytes)).is_ok() {
                return;
            }
        }
        self.finish(id, None);
    }

    fn finish(&mut self, id: String, texture: Option<TextureHandle>) {
        self.in_flight.remove(&id);
        if let Some(index) = self.known.iter().position(|(known, _)| known == &id) {
            self.known.remove(index);
        }
        if self.known.len() >= CACHE_CAPACITY {
            self.known.pop_front();
        }
        self.known.push_back((id, texture));
    }

    pub fn read_failed(&mut self) {
        for id in std::mem::take(&mut self.in_flight) {
            self.finish(id, None);
        }
    }

    pub fn show_at(
        &mut self,
        ui: &mut egui::Ui,
        store: &Store,
        book: &BookSummary,
        size: egui::Vec2,
    ) -> egui::Response {
        let p = crate::theme::palette(ui.visuals().dark_mode);
        if let Some(index) = self.known.iter().position(|(id, _)| id == &book.id) {
            let entry = self.known.remove(index).expect("known cover index");
            let response = if let Some(texture) = &entry.1 {
                let response = ui.add(
                    egui::Image::new((texture.id(), size))
                        .corner_radius(10)
                        .sense(egui::Sense::click()),
                );
                ui.painter().rect_stroke(
                    response.rect,
                    10,
                    egui::Stroke::new(1.0_f32, p.line),
                    egui::StrokeKind::Middle,
                );
                response
            } else {
                self.procedural(ui, book, size)
            };
            self.known.push_back(entry);
            return response;
        }
        if book.format != vm_core::BookFormat::Txt
            && self.in_flight.len() < IN_FLIGHT
            && !self.in_flight.contains(&book.id)
            && store
                .send(Command::ReadCover {
                    book_id: book.id.clone(),
                    size: CoverSize::Shelf,
                })
                .is_ok()
        {
            self.in_flight.insert(book.id.clone());
        }
        self.procedural(ui, book, size)
    }

    fn procedural(
        &self,
        ui: &mut egui::Ui,
        book: &BookSummary,
        size: egui::Vec2,
    ) -> egui::Response {
        let night = ui.visuals().dark_mode;
        let p = crate::theme::palette(night);
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
        if !ui.is_rect_visible(rect) {
            return response;
        }
        let painter = ui.painter_at(rect);
        let seed = book.id.bytes().fold(0u64, |hash, byte| {
            hash.wrapping_mul(31).wrapping_add(u64::from(byte))
        });
        // A small, stable landscape for books without artwork. Ink and paper
        // are drawn as geometry so scrolling never retains a bitmap per TXT.
        let colors = [
            (33, 92, 86),
            (51, 77, 111),
            (117, 63, 64),
            (77, 78, 110),
            (117, 83, 50),
            (54, 88, 102),
            (71, 93, 69),
            (119, 70, 84),
        ];
        let (r, g, b) = colors[seed as usize % colors.len()];
        let base = crate::theme::mix(
            Color32::from_rgb(r, g, b),
            p.bg,
            if night { 0.32 } else { 0.0 },
        );
        let ink = Color32::from_rgb(255, 247, 222);
        let pos = |x: f32, y: f32| rect.min + egui::vec2(size.x * x, size.y * y);
        let radius = (size.x * 0.065).clamp(4.0, 10.0);
        painter.rect_filled(rect, radius, base);
        let golden = crate::theme::mix(ink, Color32::from_rgb(240, 147, 80), 0.4);
        let sun = pos(0.32 + (seed >> 8 & 31) as f32 * 0.014, 0.59);
        painter.circle_stroke(
            sun,
            size.x * 0.135,
            egui::Stroke::new(0.8_f32, crate::theme::mix(base, golden, 0.46)),
        );
        painter.circle_filled(sun, size.x * 0.098, golden);

        // Triangle strips avoid the seams between adjacent polygons.
        for (layer, tint) in [
            crate::theme::mix(base, ink, if night { 0.20 } else { 0.33 }),
            crate::theme::mix(base, ink, if night { 0.09 } else { 0.15 }),
            crate::theme::mix(base, Color32::BLACK, 0.19),
        ]
        .into_iter()
        .enumerate()
        {
            let mut mesh = egui::Mesh::default();
            let phase = (seed >> (layer * 6 + 12) & 63) as f32 * 0.1;
            for step in 0..=36u32 {
                let x = step as f32 / 36.0;
                let y = 0.64
                    + layer as f32 * 0.09
                    + 0.052 * (x * 6.6 + phase).sin()
                    + 0.027 * (x * 19.0 + phase).cos()
                    + 0.009 * (x * 51.0 + phase).sin();
                mesh.colored_vertex(pos(x, y), tint);
                mesh.colored_vertex(pos(x, 0.92), tint);
                if step > 0 {
                    let i = step * 2;
                    mesh.add_triangle(i - 2, i - 1, i);
                    mesh.add_triangle(i, i - 1, i + 1);
                }
            }
            painter.add(mesh);
        }
        let edge = crate::theme::mix(base, Color32::BLACK, 0.19);
        painter.rect_filled(
            egui::Rect::from_min_max(pos(0.0, 0.9), rect.max),
            egui::CornerRadius {
                sw: radius as u8,
                se: radius as u8,
                ..Default::default()
            },
            edge,
        );
        painter.line_segment(
            [pos(0.08, 0.01), pos(0.08, 0.99)],
            egui::Stroke::new(size.x * 0.028, Color32::from_black_alpha(43)),
        );
        painter.line_segment(
            [pos(0.097, 0.01), pos(0.097, 0.99)],
            egui::Stroke::new(0.8_f32, Color32::from_white_alpha(75)),
        );
        let title = egui::Rect::from_min_max(pos(0.17, 0.085), pos(0.94, 0.46));
        let mut layout = egui::text::LayoutJob::simple(
            book.title.chars().take(100).collect(),
            egui::FontId::proportional((size.x * 0.126).clamp(10.0, 22.0)),
            ink,
            title.width(),
        );
        layout.wrap.max_rows = 3;
        layout.wrap.break_anywhere = true;
        let galley = painter.layout_job(layout);
        painter
            .with_clip_rect(title.intersect(ui.clip_rect()))
            .galley(
                title.left_center() - egui::vec2(0.0, galley.size().y / 2.0),
                galley,
                ink,
            );
        painter.line_segment(
            [pos(0.17, 0.47), pos(0.36, 0.47)],
            egui::Stroke::new(1.5_f32, golden),
        );
        painter.text(
            pos(0.92, 0.93),
            egui::Align2::RIGHT_CENTER,
            book.format.as_str().to_ascii_uppercase(),
            egui::FontId::proportional((size.x * 0.075).clamp(8.0, 11.0)),
            ink,
        );
        painter.rect_stroke(
            rect,
            radius,
            egui::Stroke::new(0.75_f32, Color32::from_black_alpha(30)),
            egui::StrokeKind::Inside,
        );
        response
    }
}
