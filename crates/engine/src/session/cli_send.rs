//! P.12: enviar un correo desde `iuredesk-cli` (con la ventana abierta lo hace ella; cerrada, una
//! sesión sin ventana). El mismo camino que el redactor: firma de la cuenta, bandeja de salida,
//! copia en «Enviados».

use std::path::PathBuf;

use iuredesk_compose::{Attachment, AttachmentSource, RichBody};
use serde::{Deserialize, Serialize};

use super::Session;
use crate::command_report::{CommandReport, ReportStatus, report};
use crate::lang::Text;

/// Adjuntos de una vez como mucho.
pub const MAX_CLI_ATTACHMENTS: usize = 50;

/// Lo que pide la CLI.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SendRequest {
    /// Destinatarios separados por comas.
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    /// Cuerpo en Markdown.
    pub body: String,
    /// Archivos (rutas absolutas).
    pub attachments: Vec<PathBuf>,
    /// Correo de la cuenta remitente (por omisión, la primera).
    pub account: Option<String>,
}

impl Session {
    /// Arma el mensaje y lo pone en la bandeja de salida. Nunca abre nada.
    pub fn send_request(&mut self, r: &SendRequest) -> CommandReport {
        let account = match r.account.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
            None => None,
            Some(email) => match self.labels.iter().find(|l| l.email.eq_ignore_ascii_case(email)) {
                Some(l) => Some(l.id),
                None => {
                    return CommandReport::error(Text::new(
                        format!("There is no account «{email}» in IureDesk."),
                        format!("No hay una cuenta «{email}» en IureDesk."),
                    ));
                }
            },
        };
        let mut cd = self.compose_new(account);
        if cd.account.is_none() {
            return CommandReport::error(Text::new(
                "There is no account to send from: add one in IureDesk.",
                "No hay una cuenta para enviar: agrega una en IureDesk.",
            ));
        }
        let d = &mut cd.draft;
        d.to = crate::compose::lenient_addresses(&r.to);
        d.cc = crate::compose::lenient_addresses(&r.cc);
        d.bcc = crate::compose::lenient_addresses(&r.bcc);
        if d.to.is_empty() && d.cc.is_empty() && d.bcc.is_empty() {
            return CommandReport::error(Text::new("Who is it for? (--to)", "¿Para quién es? (--para)"));
        }
        d.subject = r.subject.trim().chars().take(998).collect();
        d.body = RichBody::from_markdown(&r.body);
        let sig = self.signature_for(&cd.draft.identity, false);
        iuredesk_compose::signature::apply(&mut cd.draft.body, sig.as_ref(), self.signature_placement());
        for p in r.attachments.iter().take(MAX_CLI_ATTACHMENTS) {
            let meta = match std::fs::metadata(p) {
                Ok(m) if m.is_file() => m,
                _ => {
                    return CommandReport::error(Text::new(
                        format!("Can't attach {}: it doesn't exist or isn't a file.", p.display()),
                        format!("No se puede adjuntar {}: no existe o no es un archivo.", p.display()),
                    ));
                }
            };
            let filename = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "adjunto".into());
            cd.draft.attachments.push(Attachment {
                filename,
                mime_type: String::new(),
                source: AttachmentSource::Path(p.clone()),
                kind: Default::default(),
                size: meta.len(),
            });
        }
        let to = r.to.trim().to_string();
        match self.send(&cd) {
            Ok(out) => {
                let mut rep = report(&out);
                if rep.status == ReportStatus::Ok {
                    rep.text = Text::new(format!("Sending to {to}…"), format!("Enviando a {to}…"));
                }
                rep
            }
            Err(e) => CommandReport::error(e.text()),
        }
    }

    /// ¿Queda algo por salir? (`None` = vacía; `Some(Err)` = un envío falló, con su motivo.)
    pub fn outbox_pending(&self) -> Option<Result<usize, Text>> {
        let entries = self.outbox_entries();
        if entries.is_empty() {
            return None;
        }
        if let Some(e) = entries.iter().find(|e| e.state == iuredesk_compose::OutboxState::Failed) {
            let why = e
                .last_error
                .as_ref()
                .map(|x| Text::new(x.message(iuredesk_compose::Lang::En), x.message(iuredesk_compose::Lang::Es)))
                .unwrap_or_else(|| Text::new("It could not be sent.", "No se pudo enviar."));
            return Some(Err(why));
        }
        Some(Ok(entries.len()))
    }
}
