//! Comandos de voz sobre la sesión: lo que hace cada [`VoiceIntent`] y lo que se contesta en voz
//! alta. «La IA propone, el usuario confirma» también aquí: responder o escribir deja el correo en
//! el redactor, nunca lo envía.

use iuredesk_model::{FolderRole, MessageEnvelope, MessageId};

use super::{Outcome, Session};
use crate::lang::Text;
use crate::voice::{VoiceIntent, fold};

/// Correos que se leen en voz alta.
const READ_MAX: usize = 5;
/// Mensajes que se miran por carpeta al buscar a una persona.
const SCAN_PER_FOLDER: usize = 400;

/// Lo que resulta de un comando de voz.
#[derive(Debug)]
pub struct VoiceReply {
    /// Lo que se dice en voz alta (y se muestra en el aviso).
    pub say: Text,
    /// Lo que la interfaz debe hacer después (abrir el redactor, ejecutar un comando…).
    pub outcome: Option<Outcome>,
    /// `false` si no se entendió o no se pudo.
    pub ok: bool,
}

impl VoiceReply {
    fn say(en: impl Into<String>, es: impl Into<String>) -> Self {
        Self { say: Text::new(en, es), outcome: None, ok: true }
    }
    fn fail(en: impl Into<String>, es: impl Into<String>) -> Self {
        Self { say: Text::new(en, es), outcome: None, ok: false }
    }
}

/// ¿Coincide la persona? Todas las palabras de `who` están en el nombre o la dirección.
fn matches(who: &[String], name: &str, addr: &str) -> bool {
    let hay = format!(" {} {} ", fold(name), fold(addr).replace(['.', '@', '-', '_'], " "));
    !who.is_empty() && who.iter().all(|w| hay.contains(&format!(" {w} ")) || hay.contains(&format!(" {w}")))
}

impl Session {
    /// Ejecuta lo pedido por voz.
    pub fn voice(&mut self, intent: &VoiceIntent) -> VoiceReply {
        match intent {
            VoiceIntent::ReadMail => self.voice_read_mail(),
            VoiceIntent::Agenda => self.voice_agenda(),
            VoiceIntent::Reply { who, text } => self.voice_reply(who, text),
            VoiceIntent::Write { who, text } => self.voice_write(who, text),
            VoiceIntent::Search(q) => {
                self.set_search(q);
                VoiceReply::say(format!("Searching for “{q}”."), format!("Busco «{q}»."))
            }
            VoiceIntent::Task { title, due } => {
                let date = due.map(|d| self.today() + chrono::Duration::days(d));
                match self.ai_create_task(title, date, "") {
                    Ok(_) => {
                        let (en, es) = match due {
                            Some(0) => (" for today", " para hoy"),
                            Some(1) => (" for tomorrow", " para mañana"),
                            _ => ("", ""),
                        };
                        VoiceReply::say(format!("Task created: {title}{en}."), format!("Tarea creada: {title}{es}."))
                    }
                    Err(e) => {
                        let t = e.text();
                        VoiceReply::fail(t.en, t.es)
                    }
                }
            }
            VoiceIntent::Command(id) => {
                let label = crate::command::find(id).map(|c| (c.en, c.es)).unwrap_or((id, id));
                if !self.is_enabled(id) {
                    return VoiceReply::fail(
                        format!("“{}” can't be done right now.", label.0),
                        format!("«{}» no se puede hacer ahora.", label.1),
                    );
                }
                match self.run(id) {
                    Ok(out) => VoiceReply {
                        say: Text::new(format!("Done: {}.", label.0), format!("Listo: {}.", label.1)),
                        outcome: Some(out),
                        ok: true,
                    },
                    Err(e) => {
                        let t = e.text();
                        VoiceReply::fail(t.en, t.es)
                    }
                }
            }
            VoiceIntent::Unknown(heard) => VoiceReply::fail(
                format!(
                    "I didn't understand “{heard}”. Try: read my mail, what do I have today, reply yes to Ana, search…, add a task…"
                ),
                format!(
                    "No entendí «{heard}». Prueba: léeme mis correos, qué tengo hoy, responde que sí a Ana, busca…, crea una tarea…"
                ),
            ),
        }
    }

    /// Bandejas de entrada (o enviados), lo más nuevo primero, acotado.
    fn voice_scan(&mut self, role: FolderRole) -> Vec<MessageEnvelope> {
        let folders: Vec<_> = self.folders.iter().filter(|f| f.role == role).map(|f| f.id).collect();
        let mut out: Vec<MessageEnvelope> = Vec::new();
        for f in folders {
            let Ok(order) = self.store.list_order(f) else { continue };
            for &(_, id) in order.iter().take(SCAN_PER_FOLDER) {
                if let Some(e) = self.envelope(MessageId(id)).cloned() {
                    out.push(e);
                }
            }
        }
        out.sort_by_key(|e| std::cmp::Reverse(e.date));
        out
    }

    fn voice_read_mail(&mut self) -> VoiceReply {
        let unread: Vec<MessageEnvelope> =
            self.voice_scan(FolderRole::Inbox).into_iter().filter(|e| !e.flags.seen).collect();
        if unread.is_empty() {
            return VoiceReply::say("You have no unread mail.", "No tienes correos sin leer.");
        }
        let n = unread.len();
        let mut en =
            if n == 1 { "You have one unread email.".to_string() } else { format!("You have {n} unread emails.") };
        let mut es =
            if n == 1 { "Tienes un correo sin leer.".to_string() } else { format!("Tienes {n} correos sin leer.") };
        for e in unread.iter().take(READ_MAX) {
            let from = e.from.first().map(|m| m.display().to_string()).unwrap_or_default();
            let subject: String = e.subject.chars().take(160).collect();
            en.push_str(&format!(" From {from}: {subject}."));
            es.push_str(&format!(" De {from}: {subject}."));
        }
        if n > READ_MAX {
            en.push_str(&format!(" And {} more.", n - READ_MAX));
            es.push_str(&format!(" Y {} más.", n - READ_MAX));
        }
        VoiceReply::say(en, es)
    }

    fn voice_agenda(&mut self) -> VoiceReply {
        let zone = self.zone;
        let events = self.today_events();
        let tasks = self.due_tasks();
        let mut en;
        let mut es;
        if events.is_empty() {
            en = "You have no appointments today.".to_string();
            es = "Hoy no tienes citas.".to_string();
        } else {
            let n = events.len();
            en = if n == 1 {
                "Today you have one appointment:".into()
            } else {
                format!("Today you have {n} appointments:")
            };
            es = if n == 1 { "Hoy tienes una cita:".into() } else { format!("Hoy tienes {n} citas:") };
            for (i, o) in events.iter().take(8).enumerate() {
                let sep = if i == 0 { " " } else { "; " };
                if o.all_day {
                    en.push_str(&format!("{sep}all day, {}", o.summary));
                    es.push_str(&format!("{sep}todo el día, {}", o.summary));
                } else {
                    let at = zone.local(o.start).format("%H:%M");
                    en.push_str(&format!("{sep}at {at}, {}", o.summary));
                    es.push_str(&format!("{sep}a las {at}, {}", o.summary));
                }
            }
            en.push('.');
            es.push('.');
        }
        if !tasks.is_empty() {
            let n = tasks.len();
            en.push_str(&if n == 1 { " And one task due.".to_string() } else { format!(" And {n} tasks due.") });
            es.push_str(&if n == 1 {
                " Y una tarea pendiente.".to_string()
            } else {
                format!(" Y {n} tareas pendientes.")
            });
        }
        VoiceReply::say(en, es)
    }

    /// El último correo de esa persona en las bandejas de entrada.
    fn voice_last_from(&mut self, who: &str) -> Option<MessageEnvelope> {
        let w: Vec<String> = fold(who).split_whitespace().map(str::to_string).collect();
        self.voice_scan(FolderRole::Inbox)
            .into_iter()
            .find(|e| e.from.first().is_some_and(|m| matches(&w, m.display(), &m.addr)))
    }

    fn voice_reply(&mut self, who: &str, text: &str) -> VoiceReply {
        let Some(env) = self.voice_last_from(who) else {
            return VoiceReply::fail(
                format!("I found no email from {who} in your inbox."),
                format!("No encontré correos de {who} en tu bandeja."),
            );
        };
        let name = env.from.first().map(|m| m.display().to_string()).unwrap_or_else(|| who.to_string());
        let before = self.focused;
        self.focused = Some(env.id);
        let built = self.reply_like("mail.reply");
        self.focused = before;
        match built {
            Ok(Outcome::Compose(mut cd)) => {
                if !text.is_empty() {
                    cd.draft.body.blocks.insert(0, iuredesk_compose::rich::Block::paragraph(text));
                }
                self.request_focus(env.id);
                let (en, es) = if text.is_empty() {
                    (format!("Reply to {name} is open."), format!("Abrí la respuesta a {name}."))
                } else {
                    (
                        format!("Your reply to {name} is ready: “{text}” Check it and send it."),
                        format!("Te dejé la respuesta a {name}: «{text}» Revísala y envíala."),
                    )
                };
                VoiceReply { say: Text::new(en, es), outcome: Some(Outcome::Compose(cd)), ok: true }
            }
            Ok(other) => VoiceReply { say: Text::new("", ""), outcome: Some(other), ok: true },
            Err(_) => VoiceReply::fail(
                format!("I couldn't open the email from {name} yet; try again in a moment."),
                format!("Aún no puedo abrir el correo de {name}; inténtalo en un momento."),
            ),
        }
    }

    fn voice_write(&mut self, who: &str, text: &str) -> VoiceReply {
        let w: Vec<String> = fold(who).split_whitespace().map(str::to_string).collect();
        // A quien te escribió o a quien le escribiste.
        let mut found = self.voice_last_from(who).and_then(|e| e.from.first().cloned());
        if found.is_none() {
            found = self
                .voice_scan(FolderRole::Sent)
                .into_iter()
                .find_map(|e| e.to.into_iter().find(|m| matches(&w, m.display(), &m.addr)));
        }
        let Some(to) = found else {
            return VoiceReply::fail(
                format!("I don't know {who}'s address. Write to them from a message of theirs."),
                format!("No sé la dirección de {who}. Escríbele desde un correo suyo."),
            );
        };
        let mut cd = self.compose_new(None);
        cd.draft.to = vec![to.clone()];
        if !text.is_empty() {
            cd.draft.body.blocks.insert(0, iuredesk_compose::rich::Block::paragraph(text));
        }
        let name = to.display().to_string();
        VoiceReply {
            say: Text::new(format!("New email to {name} is open."), format!("Abrí un correo nuevo para {name}.")),
            outcome: Some(Outcome::Compose(Box::new(cd))),
            ok: true,
        }
    }
}
