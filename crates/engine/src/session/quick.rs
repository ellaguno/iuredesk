//! UX-28: aplicar un paso rápido ([`crate::quick_steps`]) a los correos elegidos.

use iuredesk_model::{FolderId, MessageId};

use super::{Notice, NoticeKind, Outcome, Session, UndoEntry};
use crate::Result;
use crate::lang::Text;
use crate::quick_steps::{QuickStep, StepAction, normalize};

impl Session {
    /// Pasos rápidos configurados.
    pub fn quick_steps(&self) -> &[QuickStep] {
        &self.prefs.quick_steps
    }

    /// Guarda los pasos rápidos (ya limpios: ver [`normalize`]).
    pub fn set_quick_steps(&mut self, steps: Vec<QuickStep>) {
        self.prefs.quick_steps = normalize(steps);
        self.save_prefs();
    }

    /// `mail.quick_step:<n>` (desde 1): todas sus acciones sobre los mismos correos (los elegidos
    /// o el abierto, con su conversación), y un solo «Deshacer» para todo. Sin número, pide
    /// elegir uno.
    pub(crate) fn run_quick_step(&mut self, arg: Option<&str>) -> Result<Outcome> {
        let Some(step) = arg
            .and_then(|a| a.trim().parse::<usize>().ok())
            .and_then(|n| n.checked_sub(1))
            .and_then(|i| self.prefs.quick_steps.get(i))
            .cloned()
        else {
            return Ok(Outcome::Notice(Notice::info(
                "Choose a quick step from the message menu (set them up in Settings → Mail).",
                "Elige un paso rápido en el menú del mensaje (se arman en Ajustes → Correo).",
            )));
        };
        let ids: Vec<MessageId> = self.targets();
        if ids.is_empty() {
            return Ok(Outcome::Notice(Notice::info("Select a message first.", "Primero elige un correo.")));
        }
        let (selection, focused) = (self.selection.clone(), self.focused);
        // Lo que hace cada acción entra en una pila aparte y luego se junta en una sola entrada.
        let saved = std::mem::take(&mut self.undo);
        let mut failed = None;
        let mut removed = false;
        for a in step.actions.iter().copied() {
            self.selection = ids.clone();
            let r = match a {
                StepAction::MarkRead => self.run("mail.mark_read"),
                StepAction::MarkUnread => self.run("mail.mark_unread"),
                StepAction::Flag | StepAction::Unflag => {
                    let on = a == StepAction::Flag;
                    self.set_flags_with(&ids, Text::new("", ""), |f| iuredesk_model::Flags { flagged: on, ..f })
                }
                StepAction::Mute => self.run("mail.mute"),
                StepAction::Archive => self.run("mail.archive"),
                StepAction::Delete => self.run("mail.delete"),
                StepAction::Move(f) => {
                    if self.folder(FolderId(f)).is_none() {
                        Ok(Outcome::Notice(Notice::error(Text::new(
                            "The quick step's folder no longer exists: edit it in Settings → Mail.",
                            "La carpeta del paso rápido ya no existe: edítalo en Ajustes → Correo.",
                        ))))
                    } else {
                        self.run(&format!("mail.move:{f}"))
                    }
                }
            };
            removed |= a.removes();
            match r {
                Ok(Outcome::Notice(n)) if n.kind == NoticeKind::Error => {
                    failed = Some(n);
                    break;
                }
                Ok(_) => {}
                Err(e) => {
                    failed = Some(Notice::error(e.text()));
                    break;
                }
            }
        }
        let done: Vec<UndoEntry> = std::mem::replace(&mut self.undo, saved);
        let steps: Vec<_> = done.into_iter().flat_map(|u| u.steps).collect();
        let text =
            Text::new(format!("Quick step «{}» applied", step.name), format!("Paso rápido «{}» aplicado", step.name));
        let has_undo = !steps.is_empty();
        self.push_undo(text.clone(), steps);
        if !removed {
            (self.selection, self.focused) = (selection, focused);
        }
        if let Some(n) = failed {
            return Ok(Outcome::Notice(n));
        }
        Ok(Outcome::Notice(Notice { kind: NoticeKind::Success, text, undo: has_undo, secs: None }))
    }
}
