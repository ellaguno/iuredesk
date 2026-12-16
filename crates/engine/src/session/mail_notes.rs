//! P.3: notas que viven en una cuenta de correo (PLAN.md §5: iCloud «IMAP "Notes" (sólo lectura)»).
//!
//! Apple Notas guarda cada nota como un correo en la carpeta `Notes` de la cuenta IMAP (iCloud, y
//! también Gmail u otra si se activó ahí). La sincronización de correo ya trae esa carpeta; aquí se
//! leen sus mensajes como notas: el asunto es el título y el cuerpo, el texto. No se escriben de
//! vuelta (el formato de Apple no es estable y una copia mal hecha rompe la nota en el iPhone):
//! quien quiera editarla la copia a sus notas.

use iuredesk_model::{AccountId, FolderId, MessageId, Note};

use super::notes::{MAX_NOTE_BODY, MAX_NOTE_TITLE, NoteUndo};
use super::{Inverse, Notice, Outcome, Session, store_err};
use crate::lang::Text;
use crate::{EngineError, Result};

/// Nombre de la carpeta de Apple Notas en IMAP.
pub const NOTES_FOLDER: &str = "Notes";
/// Notas de una cuenta que se listan como máximo.
pub const MAX_MAIL_NOTES: usize = 2_000;

/// Carpeta de notas de una cuenta de correo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailNotesFolder {
    /// Carpeta (de correo) con las notas.
    pub folder: FolderId,
    /// Cuenta.
    pub account: AccountId,
    /// Nombre visible de la cuenta («iCloud», la dirección…).
    pub account_name: String,
    /// Notas que tiene (según el almacén local).
    pub count: usize,
}

/// Una nota de una cuenta de correo (solo lectura).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailNote {
    /// El correo que la guarda.
    pub id: MessageId,
    /// Título (el asunto).
    pub title: String,
    /// Extracto.
    pub preview: String,
    /// Última modificación (la fecha del correo).
    pub updated: chrono::DateTime<chrono::Utc>,
}

/// ¿Es la carpeta de Apple Notas? `Notes` en la raíz de la cuenta (no `INBOX/Notes`).
pub fn is_notes_folder(f: &iuredesk_model::Folder) -> bool {
    f.parent.is_none() && f.role == iuredesk_model::FolderRole::Custom && f.name.eq_ignore_ascii_case(NOTES_FOLDER)
}

fn clip(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => s.get(..i).unwrap_or(s).to_string(),
        None => s.to_string(),
    }
}

/// Texto de la nota sin el título repetido: Apple pone el título también como primera línea
/// (en negrita o como encabezado).
pub fn mail_note_text(title: &str, text: &str) -> String {
    let body = text.trim_start();
    let first = body.lines().next().unwrap_or("");
    let bare = first.trim().trim_matches(['*', '_', '#', ' ']).trim();
    let rest = if !bare.is_empty() && bare == title.trim() { body.get(first.len()..).unwrap_or("") } else { body };
    rest.trim_matches(['\n', '\r']).to_string()
}

/// Cuerpo de la nota en Markdown: Apple la guarda en HTML (un `<div>` por línea, listas,
/// negritas); si no hay HTML, el texto tal cual.
pub fn mail_note_markdown(title: &str, body: &crate::body::MessageBody) -> String {
    let md = match body.html.as_deref() {
        Some(html) if html.len() <= MAX_NOTE_BODY => {
            iuredesk_compose::RichBody::from_html(html).to_markdown().replace("\\\n", "  \n")
        }
        _ => body.text.clone(),
    };
    clip(&mail_note_text(title, &md), MAX_NOTE_BODY)
}

impl Session {
    /// Carpetas de notas de las cuentas de correo (vacío si ninguna tiene).
    pub fn mail_notes_folders(&self) -> Vec<MailNotesFolder> {
        let mut out: Vec<MailNotesFolder> = self
            .folders
            .iter()
            .filter(|f| is_notes_folder(f))
            .map(|f| {
                let label = self.labels.iter().find(|l| l.id == f.account);
                let account_name = label
                    .map(|l| if l.name.trim().is_empty() { l.email.clone() } else { l.name.clone() })
                    .unwrap_or_default();
                let count = self.store.list_ids(f.id).map(|v| v.len()).unwrap_or(0);
                MailNotesFolder { folder: f.id, account: f.account, account_name, count }
            })
            .collect();
        out.sort_by(|a, b| a.account_name.cmp(&b.account_name));
        out
    }

    /// Notas de una carpeta de notas de correo, las más recientes primero.
    pub fn mail_notes(&self, folder: FolderId) -> Vec<MailNote> {
        if !self.folder(folder).is_some_and(is_notes_folder) {
            return Vec::new();
        }
        let mut v: Vec<MailNote> = self
            .store
            .list_envelopes(folder, 0, MAX_MAIL_NOTES)
            .unwrap_or_default()
            .into_iter()
            .map(|e| MailNote {
                id: e.id,
                title: if e.subject.trim().is_empty() {
                    crate::lang::pick("Untitled note", "Nota sin título").to_string()
                } else {
                    e.subject.trim().to_string()
                },
                preview: e.preview,
                updated: e.date,
            })
            .collect();
        v.sort_by_key(|n| std::cmp::Reverse(n.updated));
        v
    }

    /// Cuerpo en Markdown de una nota de una cuenta de correo; `None` mientras se descarga (lo
    /// pide en segundo plano).
    pub fn mail_note_body(&mut self, id: MessageId) -> Option<String> {
        let title = self.store.get_envelope(id).ok().flatten().map(|e| e.subject).unwrap_or_default();
        self.body(id).map(|b| mail_note_markdown(&title, b))
    }

    /// Copia una nota de una cuenta de correo a las notas propias (editable), con deshacer.
    pub fn copy_mail_note(&mut self, id: MessageId) -> Result<Outcome> {
        let env = self.store.get_envelope(id).map_err(store_err)?.ok_or(EngineError::NoSelection)?;
        if !self.folder(env.folder).is_some_and(is_notes_folder) {
            return Err(EngineError::NoSelection);
        }
        let Some(body) = self.mail_note_body(id) else {
            return Ok(Outcome::Notice(Notice::info(
                "The note is still downloading; try again in a moment.",
                "La nota aún se está descargando; vuelve a intentarlo en un momento.",
            )));
        };
        let now = self.now();
        let title = clip(env.subject.trim(), MAX_NOTE_TITLE);
        let note = Note { body, title, created: now, updated: now, ..Default::default() };
        let new = self.store.put_note(&note).map_err(store_err)?;
        self.note_focus = Some(new);
        self.data_gen = self.data_gen.wrapping_add(1);
        let text = Text::new("Copied to your notes", "Copiada a tus notas");
        self.push_undo(text.clone(), vec![(Inverse::Note(Box::new(NoteUndo::Created(new))), None)]);
        Ok(Outcome::Notice(Notice { undo: true, ..Notice::success(text.en.clone(), text.es.clone()) }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_repeated_title_line_is_dropped() {
        assert_eq!(mail_note_text("Compras", "Compras\n\nleche\npan"), "leche\npan");
        assert_eq!(mail_note_text("Compras", "  Otra cosa\nleche"), "Otra cosa\nleche");
        assert_eq!(mail_note_text("", "\n\nhola"), "hola");
        assert_eq!(mail_note_text("Á", "Á"), "");
        assert_eq!(mail_note_text("Compras", "**Compras**\n\nleche"), "leche");
        assert_eq!(mail_note_text("Compras", "# Compras\nleche"), "leche");
    }

    #[test]
    fn apple_html_becomes_markdown_lines() {
        let body = crate::body::MessageBody {
            html: Some("<html><body><div><b>Compras</b></div><div>leche</div><div>pan</div><ul><li>uno</li></ul></body></html>".into()),
            ..Default::default()
        };
        let md = mail_note_markdown("Compras", &body);
        assert!(!md.contains("Compras"), "{md:?}");
        let lines: Vec<&str> = md.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        assert!(lines.contains(&"leche") && lines.contains(&"pan"), "{md:?}");
        assert!(md.contains("- uno") || md.contains("* uno"), "{md:?}");
    }

    #[test]
    fn only_a_top_level_custom_notes_folder_counts() {
        let mut f = iuredesk_model::Folder { name: "Notes".into(), ..Default::default() };
        assert!(is_notes_folder(&f));
        f.name = "notes".into();
        assert!(is_notes_folder(&f));
        f.parent = Some(FolderId::new(3));
        assert!(!is_notes_folder(&f));
        f.parent = None;
        f.role = iuredesk_model::FolderRole::Archive;
        assert!(!is_notes_folder(&f));
        f.role = iuredesk_model::FolderRole::Custom;
        f.name = "Notas de juntas".into();
        assert!(!is_notes_folder(&f));
    }
}
