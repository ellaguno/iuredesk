//! S1: los anexos del correo para IureFiles, por el puente. De solo lectura: qué buzones hay, qué
//! anexos tiene cada uno (por páginas) y una copia de uno en la ruta que diga quien pregunta.
//!
//! Solo cuentan los mensajes ya descargados; esto no baja nada. Qué buzones se enseñan lo decide el
//! usuario en IureFiles.

use std::collections::BTreeSet;

use iuredesk_model::{AttachmentMeta, FolderRole, MessageId};
use iuredesk_store::Store;
use mail_parser::{MessageParser, MimeHeaders};
use serde_json::{Value, json};

use crate::tools::{ToolContext, ToolError};

/// Mensajes que se revisan por página como mucho.
const MAX_PAGE_MESSAGES: usize = 5_000;
/// Anexos por página; con los de un solo mensaje se puede pasar un poco.
const MAX_PAGE_ITEMS: usize = 2_000;
/// Anexos de un mensaje que se listan.
const MAX_PER_MESSAGE: usize = 100;
/// Caracteres de cada texto que declaró el remitente.
const MAX_TEXT: usize = 300;

fn store_failed(e: iuredesk_store::StoreError, ctx: &ToolContext) -> ToolError {
    ToolError::Failed(if ctx.spanish {
        format!("No se pudieron leer los datos locales: {e}")
    } else {
        format!("Could not read the local data: {e}")
    })
}

fn clip(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(MAX_TEXT).collect()
}

/// ¿Es un archivo para el usuario? Las firmas y los sobres cifrados son del mensaje, no de él.
fn is_file(a: &AttachmentMeta) -> bool {
    let mime = a.mime_type.trim().to_ascii_lowercase();
    let sealed = ["pkcs7-mime", "pkcs7-signature", "pgp-signature", "pgp-encrypted", "pgp-keys"];
    let sealed = mime.starts_with("application/") && sealed.iter().any(|s| mime.ends_with(s));
    a.is_listed() && !sealed && !a.filename.trim().is_empty()
}

/// Los buzones de este equipo.
pub(crate) fn mailboxes(store: &Store, ctx: &ToolContext) -> Result<Value, ToolError> {
    let labels = store.account_labels().map_err(|e| store_failed(e, ctx))?;
    let list: Vec<Value> =
        labels.iter().map(|l| json!({"id": l.id.get(), "nombre": clip(&l.name), "correo": clip(&l.email)})).collect();
    Ok(json!({"buzones": list}))
}

/// Una página de anexos de los buzones de `cuentas`, desde el mensaje que sigue a `despues`. Con
/// más por leer, `siguiente` es el `despues` de la que sigue. Sin borradores, papelera ni correo no
/// deseado.
pub(crate) fn list(store: &Store, a: &Value, ctx: &ToolContext) -> Result<Value, ToolError> {
    let fail = |e| store_failed(e, ctx);
    let accounts: Vec<u64> =
        a.get("cuentas").and_then(Value::as_array).into_iter().flatten().take(200).filter_map(Value::as_u64).collect();
    if accounts.is_empty() {
        return Err(ToolError::Params("cuentas: se esperaba una lista de buzones".into()));
    }
    let after = a.get("despues").and_then(Value::as_u64).unwrap_or(0);
    let mut ids = BTreeSet::new();
    let mut sent = BTreeSet::new();
    for f in store.all_folders().map_err(fail)? {
        if !accounts.contains(&f.account.get())
            || matches!(f.role, FolderRole::Drafts | FolderRole::Trash | FolderRole::Junk)
        {
            continue;
        }
        if f.role == FolderRole::Sent {
            sent.insert(f.id.get());
        }
        ids.extend(store.list_ids(f.id).map_err(fail)?.into_iter().map(MessageId::get).filter(|id| *id > after));
    }
    let more = ids.len() > MAX_PAGE_MESSAGES;
    let page: Vec<MessageId> = ids.into_iter().take(MAX_PAGE_MESSAGES).map(MessageId).collect();
    let mut out = Vec::new();
    let mut last = None;
    let mut full = false;
    for part in page.chunks(500) {
        for env in store.get_envelopes(part).map_err(fail)?.into_iter().flatten() {
            if out.len() >= MAX_PAGE_ITEMS {
                full = true;
                break;
            }
            last = Some(env.id.get());
            if env.blob.is_none() {
                continue;
            }
            let from = env.from.first();
            for (n, f) in env.attachments.iter().enumerate().filter(|(_, f)| is_file(f)).take(MAX_PER_MESSAGE) {
                out.push(json!({
                    "mensaje": env.id.get(),
                    "numero": n,
                    "cuenta": env.account.get(),
                    "nombre": clip(&f.filename),
                    "tipo": clip(&f.mime_type),
                    "bytes": f.size,
                    "fecha": env.date.timestamp(),
                    "de": from.and_then(|m| m.name.as_deref()).map(clip),
                    "correo": from.map(|m| clip(&m.addr)),
                    "asunto": clip(&env.subject),
                    "enviado": sent.contains(&env.folder.get()),
                    "id": env.message_id.as_deref().map(clip),
                }));
            }
        }
        if full {
            break;
        }
    }
    // Un mensaje borrado entre tanto no está en `last`: se sigue desde el final de la página.
    let next = if full { last } else { page.last().filter(|_| more).map(|m| m.get()) };
    Ok(json!({"anexos": out, "siguiente": next}))
}

/// El anexo `numero` de `mensaje`.
pub(crate) fn content(store: &Store, a: &Value, ctx: &ToolContext) -> Result<Vec<u8>, ToolError> {
    let gone = || {
        ToolError::Failed(
            if ctx.spanish {
                "Ese anexo ya no está en IureDesk."
            } else {
                "That attachment is no longer in IureDesk."
            }
            .into(),
        )
    };
    let num = |k: &str| {
        a.get(k).and_then(Value::as_u64).ok_or_else(|| ToolError::Params(format!("{k}: se esperaba un número")))
    };
    let (id, n) = (MessageId(num("mensaje")?), usize::try_from(num("numero")?).map_err(|_| gone())?);
    let env = store.get_envelope(id).map_err(|e| store_failed(e, ctx))?.ok_or_else(gone)?;
    let meta = env.attachments.get(n).filter(|f| is_file(f)).ok_or_else(gone)?;
    let raw = store.get_raw(id).map_err(|_| gone())?;
    let msg = MessageParser::default().parse(&raw).ok_or_else(gone)?;
    let part = msg.attachment(u32::try_from(n).map_err(|_| gone())?).ok_or_else(gone)?;
    // La lista pudo salir de la estructura que anunció el servidor: que sea de verdad ese.
    if part.attachment_name().unwrap_or("") != meta.filename {
        let same = |p: &&mail_parser::MessagePart<'_>| p.attachment_name() == Some(meta.filename.as_str());
        let mut named = msg.attachments().filter(same);
        return match (named.next(), named.next()) {
            (Some(p), None) => Ok(p.contents().to_vec()),
            _ => Err(gone()),
        };
    }
    Ok(part.contents().to_vec())
}
