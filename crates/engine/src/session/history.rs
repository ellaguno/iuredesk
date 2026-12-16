//! Historial de interacción de un contacto (PLAN.md §6, «contactos con historial de
//! interacción»): cuántas veces se han escrito, cuándo fue la última y los correos más recientes
//! entre los dos, para la ficha del contacto.
//!
//! Las cuentas salen del índice de personas en memoria (UX-39); los correos, de la búsqueda del
//! almacén por cada dirección del contacto (`de:` y `para:`), en segundo plano. La ficha pide el
//! historial en cada cuadro: mientras llega muestra lo que ya tenga (o «Buscando…»), nunca espera
//! al disco.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, TimeZone, Utc};
use iuredesk_model::{Contact, ContactId, FolderRole, MessageEnvelope, MessageId};
use iuredesk_store::Store;

use super::{EngineJob, JobOutput, Session};

/// Correos recientes que se muestran.
pub const HISTORY_MESSAGES: usize = 8;
/// Direcciones del contacto que se consultan.
const MAX_ADDRS: usize = 6;
/// Resultados que se piden a la búsqueda por dirección y sentido.
const PER_QUERY: usize = 40;
/// Tras esto el historial se vuelve a leer (llegó correo nuevo).
const REFRESH_AFTER: Duration = Duration::from_secs(60);
/// Contactos cuyo historial se recuerda.
const MAX_CACHED: usize = 64;

/// Un correo del historial.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryMessage {
    pub id: MessageId,
    pub subject: String,
    pub date: DateTime<Utc>,
    /// Lo escribió el contacto (si no, el usuario se lo escribió a él).
    pub from_them: bool,
}

/// Lo que la ficha muestra del trato con un contacto.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ContactHistory {
    /// Correos que el usuario le envió.
    pub sent: u32,
    /// Fecha del último de ellos.
    pub sent_last: Option<DateTime<Utc>>,
    /// Correos que el contacto le envió al usuario.
    pub received: u32,
    /// Fecha del último correo recibido en que apareció.
    pub received_last: Option<DateTime<Utc>>,
    /// Correos más recientes entre los dos, del más nuevo al más viejo.
    pub recent: Vec<HistoryMessage>,
    /// Aún se están buscando los correos.
    pub loading: bool,
}

impl ContactHistory {
    /// ¿Nunca se han escrito (ya buscado)?
    pub fn is_empty(&self) -> bool {
        !self.loading && self.sent == 0 && self.received == 0 && self.recent.is_empty()
    }
}

/// Estado en la sesión.
#[derive(Debug, Default)]
pub(crate) struct Histories {
    found: HashMap<ContactId, (Instant, Vec<String>, Arc<Vec<HistoryMessage>>)>,
    pending: HashSet<ContactId>,
}

/// Direcciones del contacto, limpias y en minúsculas.
fn addresses(c: &Contact) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for e in c.emails.iter().take(MAX_ADDRS) {
        if let Some(a) = super::people::clean_address(&e.value) {
            let a = a.to_lowercase();
            if !out.contains(&a) {
                out.push(a);
            }
        }
    }
    out
}

/// Los correos entre el usuario y esas direcciones (función pura sobre el almacén; segundo
/// plano). Fuera borradores, papelera y no deseado.
pub(crate) fn find_messages(store: &Store, addrs: &[String]) -> Vec<HistoryMessage> {
    let skip: HashSet<_> = store
        .all_folders()
        .unwrap_or_default()
        .into_iter()
        .filter(|f| matches!(f.role, FolderRole::Drafts | FolderRole::Trash | FolderRole::Junk))
        .map(|f| f.id)
        .collect();
    let has =
        |list: &[iuredesk_model::Mailbox]| list.iter().any(|m| addrs.iter().any(|a| m.addr.eq_ignore_ascii_case(a)));
    let mut seen: HashSet<MessageId> = HashSet::new();
    let mut out: Vec<HistoryMessage> = Vec::new();
    for addr in addrs {
        for query in [format!("de:{addr}"), format!("para:{addr}")] {
            let found: Vec<MessageEnvelope> = store.search(&query, PER_QUERY).unwrap_or_default();
            for e in found {
                if skip.contains(&e.folder) || !seen.insert(e.id) {
                    continue;
                }
                // La búsqueda es por palabras: se confirma la dirección exacta.
                let from_them = has(&e.from);
                if !(from_them || has(&e.to) || has(&e.cc) || has(&e.bcc)) {
                    continue;
                }
                out.push(HistoryMessage { id: e.id, subject: e.subject, date: e.date, from_them });
            }
        }
    }
    out.sort_by(|a, b| b.date.cmp(&a.date).then(b.id.get().cmp(&a.id.get())));
    out.truncate(HISTORY_MESSAGES);
    out
}

impl Session {
    /// Historial de interacción con este contacto. Pide los correos en segundo plano la primera
    /// vez (y cada minuto); mientras tanto devuelve lo que haya, con `loading`.
    pub fn contact_history(&mut self, contact: &Contact) -> ContactHistory {
        let addrs = addresses(contact);
        let mut out = ContactHistory::default();
        if addrs.is_empty() {
            return out;
        }
        self.refresh_recipients();
        let to_date = |secs: i64| (secs > 0).then(|| Utc.timestamp_opt(secs, 0).single()).flatten();
        for a in &addrs {
            if let Some(u) = self.recipients_usage(a) {
                out.sent = out.sent.saturating_add(u.sent);
                out.received = out.received.saturating_add(u.received_from);
                out.sent_last = out.sent_last.max(to_date(u.sent_last));
                if u.received_from > 0 {
                    out.received_last = out.received_last.max(to_date(u.received_last));
                }
            }
        }
        let cached = self.histories.found.get(&contact.id);
        let fresh = cached.is_some_and(|(t, a, _)| t.elapsed() < REFRESH_AFTER && *a == addrs);
        if let Some((_, _, recent)) = cached {
            out.recent = recent.as_ref().clone();
        }
        // El último recibido, del correo mismo si es más nuevo que lo que dice el índice.
        if let Some(m) = out.recent.iter().find(|m| m.from_them) {
            out.received_last = out.received_last.max(Some(m.date));
        }
        if !fresh {
            out.loading = cached.is_none();
            if self.histories.pending.insert(contact.id) {
                let store = Arc::clone(&self.store);
                let id = contact.id;
                self.bg.spawn_blocking(move || {
                    let found = find_messages(&store, &addrs);
                    JobOutput::Engine(EngineJob::ContactHistory { contact: id, addrs, found: Arc::new(found) })
                });
            }
        }
        out
    }

    pub(crate) fn on_contact_history(
        &mut self,
        contact: ContactId,
        addrs: Vec<String>,
        found: Arc<Vec<HistoryMessage>>,
    ) {
        self.histories.pending.remove(&contact);
        if self.histories.found.len() >= MAX_CACHED && !self.histories.found.contains_key(&contact) {
            self.histories.found.clear();
        }
        self.histories.found.insert(contact, (Instant::now(), addrs, found));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iuredesk_model::{Folder, Labeled, Mailbox};

    #[test]
    fn finds_both_directions_and_skips_drafts_and_lookalikes() {
        let dir = tempfile::tempdir().unwrap();
        let st = Store::open(dir.path()).unwrap();
        let mk = |name: &str, role| {
            st.put_folder(&Folder { name: name.into(), remote_path: name.into(), role, ..Default::default() }).unwrap()
        };
        let (inbox, sent, drafts) =
            (mk("INBOX", FolderRole::Inbox), mk("Sent", FolderRole::Sent), mk("Drafts", FolderRole::Drafts));
        let me = Mailbox::new("Yo", "yo@example.org");
        let ana = Mailbox::new("Ana", "ana@example.com");
        let put = |folder, n: i64, from: &Mailbox, to: &Mailbox, subject: &str| {
            let e = MessageEnvelope {
                folder,
                message_id: Some(format!("{n}@t")),
                from: vec![from.clone()],
                to: vec![to.clone()],
                subject: subject.into(),
                date: Utc.timestamp_opt(1_800_000_000 + n * 60, 0).unwrap(),
                ..Default::default()
            };
            st.put_message(e, b"x").unwrap();
        };
        put(inbox, 1, &ana, &me, "Hola");
        put(sent, 2, &me, &ana, "Re: Hola");
        put(drafts, 3, &me, &ana, "Borrador");
        put(inbox, 4, &Mailbox::new("Otra Ana", "ana@example.com.mx"), &me, "Otra persona");
        let c = Contact { emails: vec![Labeled::new("", "Ana@Example.com")], ..Default::default() };
        let found = find_messages(&st, &addresses(&c));
        let subjects: Vec<(&str, bool)> = found.iter().map(|m| (m.subject.as_str(), m.from_them)).collect();
        assert_eq!(subjects, [("Re: Hola", false), ("Hola", true)]);
    }
}
