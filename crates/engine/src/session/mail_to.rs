//! P.8: un correo se vuelve cita, tarea o nota (PLAN.md §6: «arrastrar un correo al calendario →
//! cita; a tareas → tarea; a notas → nota»).
//!
//! La interfaz lo hace al soltar correos sobre Calendario, Tareas o Notas del riel; la paleta, la
//! CLI y MCP con `mail.to_event`, `mail.to_task[:<lista>]` y `mail.to_note`, sobre la selección.
//! La cita abre el formulario (asunto, texto del correo y enlace para volver a él; empieza en la
//! próxima media hora) y no se guarda hasta que el usuario lo decide. Las tareas y las notas se
//! crean al momento, una por correo, y se deshacen juntas.

use chrono::{Duration, Timelike};
use iuredesk_model::{MessageId, Note, Task, TaskListId};

use super::notes::{MAX_NOTE_BODY, MAX_NOTE_TITLE, NoteUndo};
use super::{Inverse, Notice, NoticeKind, Outcome, Session};
use crate::lang::{Text, pick};
use crate::{EngineError, Result};

/// Correos que se convierten de una vez como máximo.
pub const MAX_MAIL_TO: usize = 20;
/// Texto del correo que se copia a una cita o una tarea (la nota lleva el correo entero).
const MAX_DESCRIPTION: usize = 16 * 1024;
/// Mensajes más grandes no se leen para esto (queda el extracto).
const MAX_RAW: u64 = 8 * 1024 * 1024;
/// Largo máximo del título de una tarea.
const MAX_TITLE: usize = 1_000;

/// Lo que se copia de un correo.
struct MailSource {
    subject: String,
    /// «De: …», «Fecha: …» y el enlace para volver al correo.
    header: Vec<String>,
    text: String,
    markdown: String,
}

fn clip(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", s.get(..i).unwrap_or(s).trim_end()),
        None => s.to_string(),
    }
}

impl MailSource {
    fn title(&self, max: usize) -> String {
        let s = self.subject.trim();
        let s = if s.is_empty() { pick("(no subject)", "(sin asunto)") } else { s };
        s.chars().take(max).collect()
    }

    /// Encabezado y texto (para la descripción de una cita o una tarea).
    fn plain(&self) -> String {
        let text = clip(self.text.trim(), MAX_DESCRIPTION);
        let mut out = self.header.join("\n");
        if !text.is_empty() {
            out.push_str("\n\n");
            out.push_str(&text);
        }
        out
    }

    /// Encabezado y cuerpo en Markdown (para una nota).
    fn markdown(&self) -> String {
        let mut out = self.header.iter().map(|l| format!("{l}  ")).collect::<Vec<_>>().join("\n");
        let body = self.markdown.trim();
        if !body.is_empty() {
            out.push_str("\n\n---\n\n");
            out.push_str(body);
        }
        clip(&out, MAX_NOTE_BODY)
    }
}

impl Session {
    /// Los correos de la selección (o el abierto), en el orden de la lista.
    fn mail_to_ids(&self) -> Vec<MessageId> {
        let mut ids: Vec<MessageId> =
            if self.selection.is_empty() { self.focused.into_iter().collect() } else { self.selection.clone() };
        ids.truncate(MAX_MAIL_TO);
        ids
    }

    fn mail_source(&mut self, id: MessageId) -> Option<MailSource> {
        let env = self.envelope(id)?.clone();
        let (text, markdown) = match self.bodies.get(&id) {
            Some(b) => (b.text.clone(), super::mail_notes::mail_note_markdown("", b)),
            // Aún no se leyó: se lee del almacén si ya se bajó (acotado); si no, el extracto.
            None if env.blob.is_some() && env.size <= MAX_RAW => match self.store.get_raw(id) {
                Ok(raw) => {
                    let b = crate::body::parse(&raw);
                    let md = super::mail_notes::mail_note_markdown("", &b);
                    (b.text, md)
                }
                Err(_) => (env.preview.clone(), env.preview.clone()),
            },
            None => (env.preview.clone(), env.preview.clone()),
        };
        let from = env
            .from
            .first()
            .map(|m| match m.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
                Some(n) => format!("{n} <{}>", m.addr),
                None => m.addr.clone(),
            })
            .unwrap_or_default();
        let when = self.zone.local(env.date).format("%Y-%m-%d %H:%M").to_string();
        let mut header = Vec::new();
        if !from.is_empty() {
            header.push(format!("{} {from}", pick("From:", "De:")));
        }
        header.push(format!("{} {when}", pick("Date:", "Fecha:")));
        if let Some(mid) = env.message_id.as_deref().filter(|m| !m.trim().is_empty()) {
            header.push(format!("{} {}", pick("Open the email:", "Abrir el correo:"), crate::open::message_link(mid)));
        }
        Some(MailSource { subject: env.subject.clone(), header, text, markdown })
    }

    fn nothing_selected() -> Outcome {
        Outcome::Notice(Notice::info("Select a message first.", "Primero selecciona un mensaje."))
    }

    /// Cita a partir del correo: abre el formulario (no guarda nada).
    pub fn mail_to_event(&mut self) -> Result<Outcome> {
        let Some(id) = self.mail_to_ids().first().copied() else { return Ok(Self::nothing_selected()) };
        let Some(src) = self.mail_source(id) else { return Ok(Self::nothing_selected()) };
        let now = self.zone.local(self.now());
        let m = i64::from(now.hour()) * 60 + i64::from(now.minute());
        let next = ((m / 30) + 1) * 30;
        let start = crate::calendar::drag::at_minutes(now.date(), next.min(23 * 60));
        let Some(mut d) = self.new_event_draft(start, start + Duration::minutes(30), false) else {
            return Ok(Outcome::Notice(Notice::info(
                "Add an account with a calendar first.",
                "Primero agrega una cuenta con calendario.",
            )));
        };
        d.title = src.title(MAX_TITLE);
        d.description = src.plain();
        Ok(Outcome::EditEvent(Box::new(d)))
    }

    /// La lista donde caen las tareas: la pedida o la primera en la que se puede escribir.
    fn mail_task_list(&self, list: Option<TaskListId>) -> Option<(TaskListId, String)> {
        let lists = self.task_lists();
        let writable = |id: TaskListId| self.iure_can_write() || !self.is_iure_task(id);
        match list {
            Some(want) => lists.into_iter().find(|l| l.id == want && writable(l.id)),
            None => lists.into_iter().find(|l| writable(l.id)),
        }
        .map(|l| (l.id, l.name))
    }

    /// Una tarea por correo (título = asunto, notas = texto y enlace), con deshacer.
    pub fn mail_to_task(&mut self, list: Option<TaskListId>) -> Result<Outcome> {
        let ids = self.mail_to_ids();
        if ids.is_empty() {
            return Ok(Self::nothing_selected());
        }
        let Some((list, name)) = self.mail_task_list(list) else {
            return Ok(Outcome::Notice(Notice::info(
                "Add an account with a task list first.",
                "Primero agrega una cuenta con lista de tareas.",
            )));
        };
        let mut steps = Vec::new();
        for id in ids {
            let Some(src) = self.mail_source(id) else { continue };
            let t = Task {
                list,
                summary: src.title(MAX_TITLE),
                description: src.plain(),
                created: Some(self.now()),
                ..Default::default()
            };
            match self.write_task(&t) {
                Ok(tid) => steps.push((Inverse::TaskAdded(tid), None)),
                Err(e) if steps.is_empty() => return Err(e),
                Err(_) => break,
            }
        }
        let n = steps.len();
        if n == 0 {
            return Ok(Self::nothing_selected());
        }
        self.data_gen = self.data_gen.wrapping_add(1);
        let text = if n == 1 {
            Text::new(format!("Task added to \"{name}\""), format!("Tarea agregada a «{name}»"))
        } else {
            Text::new(format!("{n} tasks added to \"{name}\""), format!("{n} tareas agregadas a «{name}»"))
        };
        self.push_undo(text.clone(), steps);
        Ok(Outcome::Notice(Notice { kind: NoticeKind::Success, text, undo: true, secs: None }))
    }

    /// Una nota por correo (título = asunto, cuerpo = el correo en Markdown), con deshacer.
    pub fn mail_to_note(&mut self) -> Result<Outcome> {
        if !self.notes_available {
            return Ok(Outcome::Notice(Notice::info(
                "Notes are written in IureEditor: install it to use them here.",
                "Las notas se escriben en IureEditor: instálalo para usarlas aquí.",
            )));
        }
        let ids = self.mail_to_ids();
        if ids.is_empty() {
            return Ok(Self::nothing_selected());
        }
        let mut steps = Vec::new();
        for id in ids {
            let Some(src) = self.mail_source(id) else { continue };
            let now = self.now();
            let note = Note {
                title: src.title(MAX_NOTE_TITLE),
                body: src.markdown(),
                created: now,
                updated: now,
                ..Default::default()
            };
            match self.store.put_note(&note) {
                Ok(nid) => steps.push((Inverse::Note(Box::new(NoteUndo::Created(nid))), None)),
                Err(e) if steps.is_empty() => return Err(EngineError::Store(e.to_string())),
                Err(_) => break,
            }
        }
        let n = steps.len();
        if n == 0 {
            return Ok(Self::nothing_selected());
        }
        self.data_gen = self.data_gen.wrapping_add(1);
        self.notes_reconcile();
        let text = if n == 1 {
            Text::new("Note created from the email", "Nota creada a partir del correo")
        } else {
            Text::new(
                format!("{n} notes created from the emails"),
                format!("{n} notas creadas a partir de los correos"),
            )
        };
        self.push_undo(text.clone(), steps);
        Ok(Outcome::Notice(Notice { kind: NoticeKind::Success, text, undo: true, secs: None }))
    }

    /// `mail.to_event`, `mail.to_task[:<lista>]`, `mail.to_note` (sobre la selección).
    pub(crate) fn run_mail_to(&mut self, base: &str, arg: Option<&str>) -> Result<Outcome> {
        match base {
            "mail.to_event" => self.mail_to_event(),
            "mail.to_task" => {
                let list = arg.and_then(|a| a.trim().parse::<u64>().ok()).map(TaskListId);
                self.mail_to_task(list)
            }
            _ => self.mail_to_note(),
        }
    }
}
