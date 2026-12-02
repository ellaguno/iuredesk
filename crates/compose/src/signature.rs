//! Firmas (con formato) por identidad.
//!
//! Cada identidad puede tener una firma para mensajes nuevos y otra para respuestas y reenvíos.
//! La libreta se guarda en el almacén local (clave `compose/signatures`). Si una identidad no
//! tiene entrada, se usa el texto de `Identity::signature` de la cuenta (HTML o texto plano).
//!
//! Imágenes (un logotipo): el archivo va al almacén de blobs y la firma lo nombra con `cid:`
//! ([`SignatureBook::add_image`]). Al guardar o enviar un borrador, [`SignatureBook::sync_images`]
//! le pone cada imagen de la firma como adjunto en línea: viaja dentro del mensaje (sin «mostrar
//! imágenes» en el otro lado ni depender de una web) y el redactor la dibuja como cualquier otra.

use std::collections::BTreeMap;

use iuredesk_model::account::Identity;
use iuredesk_store::Store;
use serde::{Deserialize, Serialize};

use iuredesk_model::BlobHash;

use crate::address::address_key;
use crate::draft::{Attachment, AttachmentKind, AttachmentSource, Draft};
use crate::error::{ComposeError, Result};
use crate::rich::{Block, RichBody};

/// Clave del almacén.
const STORE_KEY: &str = "compose/signatures";
/// Prefijo del encabezado de un reenvío en línea (lo produce [`crate::reply::forward`]).
pub(crate) const FORWARD_MARK: &str = "----------";

/// Dónde va la firma al responder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignaturePlacement {
    /// Encima del texto citado (Outlook, Gmail, Apple Mail).
    #[default]
    AboveQuote,
    /// Al final, debajo de la cita (estilo Thunderbird, respuesta abajo).
    BelowQuote,
}

/// Una firma con nombre.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signature {
    pub name: String,
    pub body: RichBody,
}

/// Qué firma usa cada identidad.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentitySignatures {
    /// Firma para mensajes nuevos (nombre).
    #[serde(default)]
    pub new_message: Option<String>,
    /// Firma para respuestas y reenvíos (nombre).
    #[serde(default)]
    pub reply: Option<String>,
}

/// Libreta de firmas.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignatureBook {
    #[serde(default)]
    pub signatures: Vec<Signature>,
    /// Por dirección de identidad (clave normalizada).
    #[serde(default)]
    pub by_identity: BTreeMap<String, IdentitySignatures>,
    #[serde(default)]
    pub placement: SignaturePlacement,
    /// Imágenes de las firmas por `Content-ID` (sin `cid:`).
    #[serde(default)]
    pub images: BTreeMap<String, SignatureImage>,
}

/// Imagen de una firma, guardada en el almacén de blobs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignatureImage {
    pub filename: String,
    pub mime: String,
    pub blob: BlobHash,
    pub size: u64,
}

/// Tamaño máximo de una imagen de firma (una firma pesada viaja en cada correo).
pub const MAX_SIGNATURE_IMAGE: usize = 512 * 1024;
/// Imágenes de firma como mucho.
const MAX_SIGNATURE_IMAGES: usize = 200;
/// Sufijo de los `Content-ID` de las imágenes de firma.
const CID_DOMAIN: &str = "firma.iuredesk";

/// Tipo de imagen por su firma de bytes (solo las que todos los clientes muestran).
pub fn image_mime(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some("image/gif")
    } else {
        None
    }
}

impl SignatureBook {
    /// Carga la libreta del almacén (vacía si no hay).
    pub fn load(store: &Store) -> Result<Self> {
        match store.sync_state(STORE_KEY)? {
            Some(bytes) => Ok(serde_json::from_slice(&bytes)?),
            None => Ok(Self::default()),
        }
    }

    /// Guarda la libreta.
    pub fn save(&self, store: &Store) -> Result<()> {
        let bytes = serde_json::to_vec(self)?;
        store.put_sync_state(STORE_KEY, &bytes)?;
        Ok(())
    }

    /// Añade o reemplaza una firma por nombre.
    pub fn upsert(&mut self, sig: Signature) {
        match self.signatures.iter_mut().find(|s| s.name == sig.name) {
            Some(s) => *s = sig,
            None => self.signatures.push(sig),
        }
    }

    /// Quita una firma y sus asignaciones.
    pub fn remove(&mut self, name: &str) -> Result<()> {
        let before = self.signatures.len();
        self.signatures.retain(|s| s.name != name);
        if self.signatures.len() == before {
            return Err(ComposeError::NotFound { what: "la firma", name: name.to_string() });
        }
        for v in self.by_identity.values_mut() {
            if v.new_message.as_deref() == Some(name) {
                v.new_message = None;
            }
            if v.reply.as_deref() == Some(name) {
                v.reply = None;
            }
        }
        Ok(())
    }

    /// Asigna firmas a una identidad.
    pub fn assign(&mut self, identity_email: &str, sigs: IdentitySignatures) {
        self.by_identity.insert(address_key(identity_email), sigs);
    }

    /// Guarda una imagen para una firma y devuelve su `Content-ID` (para `![…](cid:…)`). La misma
    /// imagen da el mismo id. PNG, JPEG o GIF de hasta [`MAX_SIGNATURE_IMAGE`].
    pub fn add_image(&mut self, store: &Store, filename: &str, data: &[u8]) -> Result<String> {
        let mime = image_mime(data).ok_or_else(|| ComposeError::Attachment {
            name: filename.to_string(),
            reason: "no es una imagen PNG, JPEG o GIF".into(),
        })?;
        if data.len() > MAX_SIGNATURE_IMAGE {
            return Err(ComposeError::TooLarge { size: data.len() as u64, max: MAX_SIGNATURE_IMAGE as u64 });
        }
        let blob = store.blobs().put(data)?;
        let hex: String = blob.0.iter().take(8).map(|b| format!("{b:02x}")).collect();
        let cid = format!("{hex}@{CID_DOMAIN}");
        if !self.images.contains_key(&cid) && self.images.len() >= MAX_SIGNATURE_IMAGES {
            return Err(ComposeError::TooLarge { size: self.images.len() as u64, max: MAX_SIGNATURE_IMAGES as u64 });
        }
        let ext = mime.trim_start_matches("image/").replace("jpeg", "jpg");
        let stem: String = std::path::Path::new(filename)
            .file_stem()
            .map(|s| {
                s.to_string_lossy().chars().filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_')).take(40).collect()
            })
            .filter(|s: &String| !s.is_empty())
            .unwrap_or_else(|| "firma".into());
        self.images.insert(
            cid.clone(),
            SignatureImage { filename: format!("{stem}.{ext}"), mime: mime.into(), blob, size: data.len() as u64 },
        );
        Ok(cid)
    }

    /// Las imágenes de firma como `(cid, origen)` (para dibujarlas en el redactor).
    pub fn image_sources(&self) -> Vec<(String, AttachmentSource)> {
        self.images.iter().map(|(cid, i)| (cid.clone(), AttachmentSource::Blob(i.blob))).collect()
    }

    /// Pone al borrador, como adjuntos en línea, las imágenes de firma que su cuerpo usa, y quita
    /// las de una firma anterior que ya no usa (al cambiar de identidad).
    pub fn sync_images(&self, draft: &mut Draft) {
        let used = draft.body.content_ids();
        let norm = |c: &str| c.trim().trim_start_matches('<').trim_end_matches('>').to_ascii_lowercase();
        draft.attachments.retain(|a| match &a.kind {
            AttachmentKind::Inline { content_id } => {
                let c = norm(content_id);
                !c.ends_with(&format!("@{CID_DOMAIN}")) || used.iter().any(|u| norm(u) == c)
            }
            _ => true,
        });
        for cid in used {
            let key = norm(&cid);
            let Some(img) = self.images.get(&key) else { continue };
            let present = draft
                .attachments
                .iter()
                .any(|a| matches!(&a.kind, AttachmentKind::Inline { content_id } if norm(content_id) == key));
            if !present {
                let mut a = Attachment::inline_image(img.filename.clone(), img.mime.clone(), key, Vec::new());
                a.source = AttachmentSource::Blob(img.blob);
                a.size = img.size;
                draft.attachments.push(a);
            }
        }
    }

    /// Firma que corresponde a la identidad (`reply` = respuesta o reenvío).
    pub fn for_identity(&self, identity: &Identity, reply: bool) -> Option<RichBody> {
        if let Some(entry) = self.by_identity.get(&address_key(&identity.email)) {
            let name =
                if reply { entry.reply.as_ref().or(entry.new_message.as_ref()) } else { entry.new_message.as_ref() };
            return name.and_then(|n| self.signatures.iter().find(|s| &s.name == n)).map(|s| s.body.clone());
        }
        identity_signature(identity)
    }
}

/// Firma guardada en la propia identidad de la cuenta (HTML si parece HTML; si no, texto).
pub fn identity_signature(identity: &Identity) -> Option<RichBody> {
    let raw = identity.signature.as_deref()?.trim();
    if raw.is_empty() {
        return None;
    }
    let body =
        if raw.contains('<') && raw.contains('>') { RichBody::from_html(raw) } else { RichBody::from_plain(raw) };
    (!body.is_empty()).then_some(body)
}

/// Pone (o quita, con `None`) la firma del documento. Si ya había una, la nueva ocupa su lugar;
/// si no, va encima de la cita o del reenvío ([`SignaturePlacement::AboveQuote`]) o al final.
pub fn apply(body: &mut RichBody, signature: Option<&RichBody>, placement: SignaturePlacement) {
    let old = body.remove_signature();
    let Some(sig) = signature.filter(|s| !s.is_empty()) else { return };
    // Una firma no lleva firma dentro.
    let blocks: Vec<Block> = sig.blocks.iter().filter(|b| !matches!(b, Block::Signature { .. })).cloned().collect();
    let block = Block::Signature { blocks };
    let at = old.unwrap_or_else(|| match placement {
        SignaturePlacement::AboveQuote => quote_anchor(&body.blocks).unwrap_or(body.blocks.len()),
        SignaturePlacement::BelowQuote => body.blocks.len(),
    });
    let at = at.min(body.blocks.len());
    body.blocks.insert(at, block);
}

/// Posición donde empieza lo citado: la línea de atribución («… escribió:») antes de la primera
/// cita, o el encabezado de un reenvío.
fn quote_anchor(blocks: &[Block]) -> Option<usize> {
    for (i, b) in blocks.iter().enumerate() {
        match b {
            Block::Quote { .. } => {
                let prev = i.checked_sub(1).and_then(|p| blocks.get(p).map(|b| (p, b)));
                if let Some((p, Block::Paragraph { .. })) = prev {
                    let text = RichBody { blocks: vec![blocks.get(p).cloned().unwrap_or(Block::Rule)] }.text_content();
                    if text.trim_end().ends_with(':') {
                        return Some(p);
                    }
                }
                return Some(i);
            }
            Block::Paragraph { .. } => {
                let text = RichBody { blocks: vec![b.clone()] }.text_content();
                if text.trim_start().starts_with(FORWARD_MARK) {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ident(sig: Option<&str>) -> Identity {
        Identity { name: "Ana".into(), email: "ana@acme.mx".into(), signature: sig.map(String::from), reply_to: None }
    }

    #[test]
    fn apply_above_quote_and_replace() {
        let mut body = RichBody {
            blocks: vec![
                Block::paragraph(""),
                Block::paragraph("El lun, Bob escribió:"),
                Block::Quote { blocks: vec![Block::paragraph("hola")] },
            ],
        };
        let sig = RichBody::from_plain("Ana\nAcme");
        apply(&mut body, Some(&sig), SignaturePlacement::AboveQuote);
        assert!(matches!(body.blocks[1], Block::Signature { .. }));
        let other = RichBody::from_plain("Otra");
        apply(&mut body, Some(&other), SignaturePlacement::BelowQuote);
        assert!(matches!(&body.blocks[1], Block::Signature { blocks } if blocks == &other.blocks));
        apply(&mut body, None, SignaturePlacement::AboveQuote);
        assert!(body.signature().is_none());
        apply(&mut body, Some(&sig), SignaturePlacement::BelowQuote);
        assert!(matches!(body.blocks.last(), Some(Block::Signature { .. })));
    }

    #[test]
    fn book_lookup_and_fallback() {
        let mut book = SignatureBook::default();
        assert!(book.for_identity(&ident(None), false).is_none());
        let html = ident(Some("<b>Ana</b><br>Acme"));
        assert_eq!(book.for_identity(&html, false).unwrap().text_content(), "Ana\nAcme");
        book.upsert(Signature { name: "corta".into(), body: RichBody::from_plain("A.") });
        book.upsert(Signature { name: "larga".into(), body: RichBody::from_plain("Ana López") });
        book.assign(
            "ANA@acme.mx",
            IdentitySignatures { new_message: Some("larga".into()), reply: Some("corta".into()) },
        );
        assert_eq!(book.for_identity(&html, false).unwrap().text_content(), "Ana López");
        assert_eq!(book.for_identity(&html, true).unwrap().text_content(), "A.");
        book.remove("corta").unwrap();
        assert_eq!(book.for_identity(&html, true).unwrap().text_content(), "Ana López");
        assert!(book.remove("nada").is_err());
    }

    #[test]
    fn book_persists() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let mut book = SignatureBook::load(&store).unwrap();
        book.upsert(Signature { name: "x".into(), body: RichBody::from_plain("X") });
        book.save(&store).unwrap();
        assert_eq!(SignatureBook::load(&store).unwrap(), book);
    }
}
