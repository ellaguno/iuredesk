//! Imágenes dentro del cuerpo de un correo: pegadas (Ctrl+V con una imagen en el portapapeles),
//! soltadas sobre el editor o elegidas con «Insertar imagen…».
//!
//! Cada una se vuelve un adjunto en línea (`cid:`) del borrador y el editor inserta
//! `![imagen](cid:…)`, que [`crate::md_body::CidImages`] dibuja en su lugar; al enviar viaja dentro
//! del mensaje (`multipart/related`). Las grandes se reducen a [`MAX_SIDE`] y las fotos sin
//! transparencia van como JPEG, para no mandar correos de decenas de MB por una captura.

use std::path::Path;
use std::sync::Mutex;

use iuredesk_engine::iuredesk_compose::Attachment;
use iurefficient_ui::pick;

/// Lado máximo (px) de una imagen insertada.
pub(crate) const MAX_SIDE: u32 = 2_400;
/// Archivo más grande que se acepta.
const MAX_FILE: u64 = 30 * 1024 * 1024;
/// Una imagen que ya cabe se manda tal cual si pesa menos de esto.
const KEEP_AS_IS: usize = 3 * 1024 * 1024;
/// Prefijo de los `Content-ID` de las imágenes del cuerpo.
pub(crate) const BODY_CID: &str = "img-";

/// Una imagen lista para el correo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Prepared {
    pub name: String,
    pub mime: &'static str,
    pub data: Vec<u8>,
}

fn too_big() -> String {
    pick("The image is too big.", "La imagen es demasiado grande.").to_string()
}

fn unreadable() -> String {
    pick("That file couldn't be read as an image.", "No se pudo leer ese archivo como imagen.").to_string()
}

/// Bytes de imagen → lista para el correo: PNG, JPEG o GIF que ya caben se quedan igual; lo demás
/// se reduce y se guarda como PNG (con transparencia) o JPEG.
pub(crate) fn prepare_bytes(stem: &str, data: Vec<u8>) -> Result<Prepared, String> {
    let fmt = image::guess_format(&data).map_err(|_| unreadable())?;
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(&data), fmt);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_000);
    limits.max_image_height = Some(16_000);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits.clone());
    let (w, h) = reader.into_dimensions().map_err(|_| unreadable())?;
    let keep = match fmt {
        image::ImageFormat::Png => Some(("png", "image/png")),
        image::ImageFormat::Jpeg => Some(("jpg", "image/jpeg")),
        image::ImageFormat::Gif => Some(("gif", "image/gif")),
        _ => None,
    };
    if let Some((ext, mime)) = keep
        && w <= MAX_SIDE
        && h <= MAX_SIDE
        && data.len() <= KEEP_AS_IS
    {
        return Ok(Prepared { name: format!("{stem}.{ext}"), mime, data });
    }
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(&data), fmt);
    reader.limits(limits);
    let img = reader.decode().map_err(|_| unreadable())?;
    let img = if img.width() > MAX_SIDE || img.height() > MAX_SIDE {
        img.resize(MAX_SIDE, MAX_SIDE, image::imageops::FilterType::Lanczos3)
    } else {
        img
    };
    encode(stem, &img)
}

fn encode(stem: &str, img: &image::DynamicImage) -> Result<Prepared, String> {
    let transparent = img.color().has_alpha() && img.to_rgba8().pixels().any(|p| p[3] < 255);
    let mut out = Vec::new();
    if transparent {
        img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).map_err(|_| unreadable())?;
        return Ok(Prepared { name: format!("{stem}.png"), mime: "image/png", data: out });
    }
    // Una captura de pantalla pesa menos en PNG que en JPEG y se ve nítida: se prueba primero.
    img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).map_err(|_| unreadable())?;
    if out.len() <= KEEP_AS_IS {
        return Ok(Prepared { name: format!("{stem}.png"), mime: "image/png", data: out });
    }
    let mut jpg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg, 85)
        .encode_image(&img.to_rgb8())
        .map_err(|_| unreadable())?;
    Ok(Prepared { name: format!("{stem}.jpg"), mime: "image/jpeg", data: jpg })
}

/// Un archivo de imagen → listo para el correo.
pub(crate) fn prepare_file(path: &Path) -> Result<Prepared, String> {
    let meta = std::fs::metadata(path).map_err(|_| unreadable())?;
    if !meta.is_file() {
        return Err(unreadable());
    }
    if meta.len() > MAX_FILE {
        return Err(too_big());
    }
    let data = std::fs::read(path).map_err(|_| unreadable())?;
    let stem: String = path
        .file_stem()
        .map(|s| {
            s.to_string_lossy()
                .chars()
                .map(|c| if c.is_alphanumeric() || c == '-' { c } else { '_' })
                .take(60)
                .collect()
        })
        .filter(|s: &String| !s.is_empty())
        .unwrap_or_else(|| "imagen".into());
    prepare_bytes(&stem, data)
}

/// `Content-ID` de una imagen (la misma imagen, el mismo id).
pub(crate) fn content_id(data: &[u8]) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    data.hash(&mut h);
    format!("{BODY_CID}{:016x}{:08x}@iuredesk", h.finish(), data.len())
}

/// El adjunto en línea y el Markdown que lo muestra.
pub(crate) fn inline(p: Prepared) -> (Attachment, String) {
    let cid = content_id(&p.data);
    let alt = pick("image", "imagen");
    let md = format!("![{alt}](cid:{cid})");
    (Attachment::inline_image(p.name, p.mime, cid, p.data), md)
}

/// Ctrl+V con solo una imagen en el portapapeles: egui-winit se queda con la tecla y manda
/// `Event::PasteImage`, que el editor de la suite (que espera `Paste` o la tecla V) no atiende; la
/// imagen se perdía (dueño 2026-12-02). Si el editor `editor` tiene el cursor, cada imagen se
/// guarda con `store` y el evento se cambia por el pegado de su Markdown, que el editor sí inserta.
/// Devuelve el error de guardar, si lo hubo.
pub(crate) fn route_pasted_images(
    ui: &mut egui::Ui,
    editor: egui::Id,
    text: &str,
    store: &dyn iure_doc_ui::ImageStore,
) -> Option<String> {
    let images: Vec<std::sync::Arc<egui::ColorImage>> = ui.input(|i| {
        i.events
            .iter()
            .filter_map(|e| match e {
                egui::Event::PasteImage(img) => Some(std::sync::Arc::clone(img)),
                _ => None,
            })
            .take(8)
            .collect()
    });
    if images.is_empty() || iure_doc_ui::caret_offset(ui.ctx(), editor, text).is_none() {
        return None;
    }
    let mut md = Vec::new();
    let mut error = None;
    for img in images {
        let rgba: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_srgba_unmultiplied()).collect();
        let pasted = iure_doc_ui::PastedImage { width: img.size[0], height: img.size[1], rgba };
        match store.save_pasted(&pasted) {
            Ok(rel) => md.push(format!("![{}]({rel})", pick("image", "imagen"))),
            Err(e) => error = Some(e),
        }
    }
    ui.input_mut(|i| {
        i.events.retain(|e| !matches!(e, egui::Event::PasteImage(_)));
        if !md.is_empty() {
            i.events.push(egui::Event::Paste(format!("\n\n{}\n\n", md.join("\n\n"))));
        }
    });
    error
}

/// Lo que el editor del correo guarda al pegar o soltar imágenes: quedan aquí hasta que la ventana
/// de redacción las pasa al borrador ([`Self::drain`]).
#[derive(Default)]
pub(crate) struct ComposeImages {
    pending: Mutex<Vec<Attachment>>,
}

impl ComposeImages {
    /// Guarda la imagen para el borrador y devuelve su `Content-ID`.
    fn add(&self, p: Prepared) -> String {
        let cid = content_id(&p.data);
        if let Ok(mut v) = self.pending.lock() {
            v.push(Attachment::inline_image(p.name, p.mime, cid.clone(), p.data));
        }
        cid
    }

    /// Las imágenes nuevas, para el borrador.
    pub(crate) fn drain(&self) -> Vec<Attachment> {
        self.pending.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default()
    }
}

impl iure_doc_ui::ImageStore for ComposeImages {
    fn save_pasted(&self, img: &iure_doc_ui::PastedImage) -> Result<String, String> {
        let (w, h) =
            (u32::try_from(img.width).map_err(|_| too_big())?, u32::try_from(img.height).map_err(|_| too_big())?);
        if w == 0 || h == 0 || w > 16_000 || h > 16_000 {
            return Err(too_big());
        }
        let buf = image::RgbaImage::from_raw(w, h, img.rgba.clone()).ok_or_else(unreadable)?;
        let mut dynimg = image::DynamicImage::ImageRgba8(buf);
        if w > MAX_SIDE || h > MAX_SIDE {
            dynimg = dynimg.resize(MAX_SIDE, MAX_SIDE, image::imageops::FilterType::Lanczos3);
        }
        let p = encode("imagen", &dynimg)?;
        Ok(format!("cid:{}", self.add(p)))
    }

    fn import(&self, path: &Path) -> Result<String, String> {
        let p = prepare_file(path)?;
        Ok(format!("cid:{}", self.add(p)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32, alpha: u8) -> Vec<u8> {
        let img = image::RgbaImage::from_fn(w, h, |x, y| image::Rgba([(x % 256) as u8, (y % 256) as u8, 90, alpha]));
        let mut out = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
        out
    }

    #[test]
    fn small_images_stay_as_they_are_big_ones_shrink() {
        let small = png(300, 200, 255);
        let p = prepare_bytes("captura", small.clone()).unwrap();
        assert_eq!((p.name.as_str(), p.mime, p.data == small), ("captura.png", "image/png", true));
        let p = prepare_bytes("foto", png(5000, 2500, 255)).unwrap();
        let back = image::load_from_memory(&p.data).unwrap();
        assert_eq!((back.width(), back.height()), (MAX_SIDE, 1200));
        // Con transparencia sigue en PNG.
        let p = prepare_bytes("logo", png(3000, 300, 100)).unwrap();
        assert_eq!(p.mime, "image/png");
        assert!(prepare_bytes("x", b"no soy imagen".to_vec()).is_err());
    }

    #[test]
    fn pasted_and_dropped_images_become_inline_attachments() {
        use iure_doc_ui::ImageStore;
        let store = ComposeImages::default();
        let pasted = iure_doc_ui::PastedImage { width: 2, height: 2, rgba: vec![255; 16] };
        let md = store.save_pasted(&pasted).unwrap();
        assert!(md.starts_with("cid:img-") && md.ends_with("@iuredesk"), "{md}");
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("Plano del local.png");
        std::fs::write(&f, png(40, 30, 255)).unwrap();
        let md2 = store.import(&f).unwrap();
        let atts = store.drain();
        assert_eq!(atts.len(), 2);
        assert_eq!(atts[1].filename, "Plano_del_local.png");
        assert!(matches!(&atts[1].kind,
            iuredesk_engine::iuredesk_compose::AttachmentKind::Inline { content_id } if md2.ends_with(content_id.as_str())));
        assert!(store.drain().is_empty());
        assert!(store.import(&dir.path().join("no-existe.png")).is_err());
    }
}
