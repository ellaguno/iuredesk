//! UX-28: la foto del contacto en el avatar (lista de correos, Contactos). Las fotos vienen de la
//! libreta (vCard → blobs del almacén) y son datos externos: se decodifican fuera del hilo de la
//! interfaz, con límites, a un círculo de [`SIDE`] px; mientras tanto (o si fallan) quedan las
//! iniciales.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use egui::{Color32, ColorImage, Context, Painter, Pos2, Rect, TextureHandle, TextureOptions};
use iuredesk_model::BlobHash;
use iuredesk_store::Store;

/// Lado de la textura (cubre el avatar más grande con pantallas de alta densidad).
pub const SIDE: u32 = 96;
/// Fotos en memoria como mucho (se olvidan las más viejas).
const MAX_CACHED: usize = 256;
/// Decodificaciones a la vez.
const MAX_PENDING: usize = 4;
/// Tamaño máximo de la foto de origen.
const MAX_SOURCE: usize = 4 * 1024 * 1024;
/// Lado máximo que se acepta decodificar.
const MAX_DECODE_SIDE: u32 = 4096;

enum Slot {
    Loading,
    Ready(TextureHandle),
    Failed,
}

/// Caché de fotos de contactos.
pub struct Avatars {
    slots: HashMap<BlobHash, Slot>,
    order: VecDeque<BlobHash>,
    pending: usize,
    tx: Sender<(BlobHash, Option<ColorImage>)>,
    rx: Receiver<(BlobHash, Option<ColorImage>)>,
}

impl Default for Avatars {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self { slots: HashMap::new(), order: VecDeque::new(), pending: 0, tx, rx }
    }
}

impl Avatars {
    /// ¿Hay fotos decodificándose?
    pub fn busy(&self) -> bool {
        self.pending > 0
    }

    /// La foto ya lista (la pide si falta).
    pub fn get(&mut self, ctx: &Context, store: &Arc<Store>, h: BlobHash) -> Option<TextureHandle> {
        while let Ok((key, img)) = self.rx.try_recv() {
            self.pending = self.pending.saturating_sub(1);
            let slot = match img {
                Some(img) => Slot::Ready(ctx.load_texture(format!("avatar-{key}"), img, TextureOptions::LINEAR)),
                None => Slot::Failed,
            };
            self.slots.insert(key, slot);
        }
        match self.slots.get(&h) {
            Some(Slot::Ready(t)) => return Some(t.clone()),
            Some(_) => return None,
            None => {}
        }
        if self.pending >= MAX_PENDING {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
            return None;
        }
        if self.order.len() >= MAX_CACHED
            && let Some(old) = self.order.pop_front()
        {
            self.slots.remove(&old);
        }
        self.slots.insert(h, Slot::Loading);
        self.order.push_back(h);
        self.pending = self.pending.saturating_add(1);
        let (tx, store, ctx) = (self.tx.clone(), Arc::clone(store), ctx.clone());
        let spawned = std::thread::Builder::new().name("avatar".into()).spawn(move || {
            let img = store.blobs().get(&h).ok().filter(|b| b.len() <= MAX_SOURCE).and_then(|b| decode_round(&b, SIDE));
            let _ = tx.send((h, img));
            ctx.request_repaint();
        });
        if spawned.is_err() {
            self.pending = self.pending.saturating_sub(1);
            self.slots.insert(h, Slot::Failed);
        }
        None
    }
}

/// Decodifica una foto hostil con límites, la recorta al cuadrado del centro, la reduce a
/// `side`×`side` y deja transparente lo que queda fuera del círculo (con borde suave).
pub fn decode_round(bytes: &[u8], side: u32) -> Option<ColorImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_SIDE);
    limits.max_image_height = Some(MAX_DECODE_SIDE);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let img = reader.decode().ok()?;
    let (w, h) = (img.width(), img.height());
    let s = w.min(h);
    if s == 0 || side == 0 {
        return None;
    }
    let sq = img.crop_imm((w - s) / 2, (h - s) / 2, s, s);
    let sq = sq.resize_exact(side, side, image::imageops::FilterType::Triangle);
    let mut rgba = sq.to_rgba8();
    let r = side as f32 / 2.0;
    for (x, y, p) in rgba.enumerate_pixels_mut() {
        let (dx, dy) = (x as f32 + 0.5 - r, y as f32 + 0.5 - r);
        let edge = (r - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
        let [_, _, _, a] = &mut p.0;
        *a = (f32::from(*a) * edge).round() as u8;
    }
    let size = [rgba.width() as usize, rgba.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}

/// Avatar con foto si la hay; si no, el de iniciales del kit.
pub fn paint(painter: &Painter, center: Pos2, diameter: f32, name: &str, email: &str, photo: Option<&TextureHandle>) {
    match photo {
        Some(t) => {
            let rect = Rect::from_center_size(center, egui::vec2(diameter, diameter));
            let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            painter.image(t.id(), rect, uv, Color32::WHITE);
        }
        None => iurefficient_ui::widgets::avatar::paint_avatar(painter, center, diameter, name, email),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba([200, 30, 30, 255]));
        let mut out = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn round_crop_of_any_shape() {
        let img = decode_round(&png(300, 120), 48).unwrap();
        assert_eq!(img.size, [48, 48]);
        // Esquina transparente, centro opaco.
        assert_eq!(img.pixels[0].a(), 0);
        assert_eq!(img.pixels[24 * 48 + 24].a(), 255);
    }

    #[test]
    fn hostile_bytes_do_not_decode() {
        assert!(decode_round(b"", 48).is_none());
        assert!(decode_round(b"\x89PNG\r\n\x1a\nbasura", 48).is_none());
        assert!(decode_round(&png(10, 10), 0).is_none());
    }
}
