//! Migraciones del esquema de redb (ver `MIGRATIONS` en `lib.rs`).
//!
//! postcard no admite campos nuevos al final de un registro: cuando un tipo crece, la migración
//! lee los registros con la forma vieja (copiada aquí, congelada) y los vuelve a escribir.

use chrono::{DateTime, Utc};
use iuredesk_model::{
    AccountId, AddressBookId, Attendee, BlobHash, CalendarId, Classification, Contact, ContactId, ContactKind, Event,
    EventId, EventOverride, EventStatus, EventTime, Labeled, Mailbox, Note, NoteId, OnlineMeeting, PostalAddress,
    Reminder, Task, TaskId, TaskListId, TaskStatus, Transparency,
};
use redb::{ReadableTable, WriteTransaction};
use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::tables::{CONTACTS, EMAIL_LINKS, EVENTS, NOTES, SYNC_STATE, TASKS};
use crate::{codec, put_rec};

/// `Task` del esquema 1 (antes de UX-6).
#[derive(Serialize, Deserialize)]
pub(crate) struct TaskV1 {
    pub id: TaskId,
    pub list: TaskListId,
    pub uid: String,
    pub summary: String,
    pub description: String,
    pub due: Option<EventTime>,
    pub priority: u8,
    pub status: TaskStatus,
    pub percent_complete: u8,
    pub completed: Option<DateTime<Utc>>,
    pub created: Option<DateTime<Utc>>,
    pub updated: Option<DateTime<Utc>>,
    pub remote_id: Option<String>,
    pub etag: Option<String>,
}

/// `Note` del esquema 1 (antes de UX-6).
#[derive(Serialize, Deserialize)]
pub(crate) struct NoteV1 {
    pub id: NoteId,
    pub account: Option<AccountId>,
    pub title: String,
    pub body: String,
    pub tags: Vec<String>,
    pub pinned: bool,
    pub created: DateTime<Utc>,
    pub updated: DateTime<Utc>,
    pub remote_id: Option<String>,
}

/// 1 → 2 (UX-6): `Task` gana inicio, recordatorio y repetición; `Note` gana su archivo `.md`.
/// Un registro ilegible se deja como está (una migración nunca borra nada).
pub(crate) fn v1_to_v2(tx: &WriteTransaction) -> Result<()> {
    {
        let mut t = tx.open_table(TASKS)?;
        let mut out = Vec::new();
        for row in t.iter()? {
            let (k, v) = row?;
            if let Ok(o) = codec::decode::<TaskV1>(v.value()) {
                let new = Task {
                    id: o.id,
                    list: o.list,
                    uid: o.uid,
                    summary: o.summary,
                    description: o.description,
                    due: o.due,
                    priority: o.priority,
                    status: o.status,
                    percent_complete: o.percent_complete,
                    completed: o.completed,
                    created: o.created,
                    updated: o.updated,
                    remote_id: o.remote_id,
                    etag: o.etag,
                    ..Default::default()
                };
                out.push((k.value(), new));
            }
        }
        for (k, v) in out {
            put_rec(&mut t, k, &v)?;
        }
    }
    {
        let mut t = tx.open_table(NOTES)?;
        let mut out = Vec::new();
        for row in t.iter()? {
            let (k, v) = row?;
            if let Ok(o) = codec::decode::<NoteV1>(v.value()) {
                let new = Note {
                    id: o.id,
                    account: o.account,
                    title: o.title,
                    body: o.body,
                    tags: o.tags,
                    pinned: o.pinned,
                    created: o.created,
                    updated: o.updated,
                    remote_id: o.remote_id,
                    file: None,
                };
                out.push((k.value(), new));
            }
        }
        for (k, v) in out {
            put_rec(&mut t, k, &v)?;
        }
    }
    Ok(())
}

/// `Event` de los esquemas 1 y 2 (antes de UX-11).
#[derive(Serialize, Deserialize)]
pub(crate) struct EventV2 {
    pub id: EventId,
    pub calendar: CalendarId,
    pub uid: String,
    pub summary: String,
    pub location: String,
    pub description: String,
    pub start: EventTime,
    pub end: EventTime,
    pub rrule: Option<String>,
    pub exdates: Vec<String>,
    pub organizer: Option<Mailbox>,
    pub attendees: Vec<Attendee>,
    pub reminders: Vec<Reminder>,
    pub status: EventStatus,
    pub transparency: Transparency,
    pub sequence: u32,
    pub remote_id: Option<String>,
    pub etag: Option<String>,
    pub updated: Option<DateTime<Utc>>,
}

/// `Event` del esquema 3 (antes de R4.5).
#[derive(Serialize, Deserialize)]
pub(crate) struct EventV3 {
    pub id: EventId,
    pub calendar: CalendarId,
    pub uid: String,
    pub summary: String,
    pub location: String,
    pub description: String,
    pub start: EventTime,
    pub end: EventTime,
    pub rrule: Option<String>,
    pub exdates: Vec<String>,
    pub organizer: Option<Mailbox>,
    pub attendees: Vec<Attendee>,
    pub reminders: Vec<Reminder>,
    pub status: EventStatus,
    pub transparency: Transparency,
    pub sequence: u32,
    pub remote_id: Option<String>,
    pub etag: Option<String>,
    pub updated: Option<DateTime<Utc>>,
    pub online_meeting: Option<OnlineMeeting>,
}

/// `Contact` del esquema 5 (antes de los grupos, F5.1).
#[derive(Serialize, Deserialize)]
pub(crate) struct ContactV5 {
    pub id: ContactId,
    pub address_book: AddressBookId,
    pub uid: String,
    pub full_name: String,
    pub given_name: String,
    pub family_name: String,
    pub nickname: String,
    pub emails: Vec<Labeled>,
    pub phones: Vec<Labeled>,
    pub org: String,
    pub title: String,
    pub addresses: Vec<PostalAddress>,
    pub notes: String,
    pub birthday: Option<chrono::NaiveDate>,
    pub photo: Option<BlobHash>,
    pub remote_id: Option<String>,
    pub etag: Option<String>,
    pub updated: Option<DateTime<Utc>>,
}

/// 5 → 6 (F5.1): `Contact` gana su tipo (persona o grupo) y los miembros. Todo lo que había son
/// personas; los grupos que el servidor tenga llegan con la siguiente sincronización completa.
pub(crate) fn v5_to_v6(tx: &WriteTransaction) -> Result<()> {
    let mut t = tx.open_table(CONTACTS)?;
    let mut out = Vec::new();
    for row in t.iter()? {
        let (k, v) = row?;
        if let Ok(o) = codec::decode::<ContactV5>(v.value()) {
            let new = Contact {
                id: o.id,
                address_book: o.address_book,
                uid: o.uid,
                full_name: o.full_name,
                given_name: o.given_name,
                family_name: o.family_name,
                nickname: o.nickname,
                emails: o.emails,
                phones: o.phones,
                org: o.org,
                title: o.title,
                addresses: o.addresses,
                notes: o.notes,
                birthday: o.birthday,
                photo: o.photo,
                remote_id: o.remote_id,
                etag: o.etag,
                updated: o.updated,
                kind: ContactKind::Individual,
                members: Vec::new(),
            };
            out.push((k.value(), new));
        }
    }
    for (k, v) in out {
        put_rec(&mut t, k, &v)?;
    }
    Ok(())
}

/// 6 → 7 (UX-39): nace el índice de personas por uso; se llena con los mensajes que ya había.
pub(crate) fn v6_to_v7(tx: &WriteTransaction) -> Result<()> {
    crate::people::rebuild(tx).map(|_| ())
}

/// `EmailLink` del esquema 7 (antes de F9.4, sin instancia).
#[derive(Serialize, Deserialize)]
struct EmailLinkV7 {
    kind: String,
    id: String,
    label: String,
    how: String,
    remote_ref: Option<String>,
    created: DateTime<Utc>,
}

/// 7 → 8 (F9.4): cada vínculo de correo dice de qué instancia de Iurefficient es. Los que había
/// quedan sin instancia (`None`): el motor los asigna a la instancia conectada la primera vez
/// ([`crate::Store::claim_email_links`]). Un registro ilegible se deja como está.
pub(crate) fn v7_to_v8(tx: &WriteTransaction) -> Result<()> {
    let mut t = tx.open_table(EMAIL_LINKS)?;
    let mut rewrite = Vec::new();
    for row in t.iter()? {
        let (k, v) = row?;
        let Ok(old) = codec::decode::<Vec<EmailLinkV7>>(v.value()) else { continue };
        let new: Vec<crate::EmailLink> = old
            .into_iter()
            .map(|l| crate::EmailLink {
                kind: l.kind,
                id: l.id,
                label: l.label,
                how: l.how,
                remote_ref: l.remote_ref,
                created: l.created,
                instance: None,
            })
            .collect();
        rewrite.push((k.value().to_string(), codec::encode(&new)?));
    }
    for (k, bytes) in &rewrite {
        t.insert(k.as_str(), bytes.as_slice())?;
    }
    Ok(())
}

/// `Event` del esquema 4 (antes de F2.4).
#[derive(Serialize, Deserialize)]
pub(crate) struct EventV4 {
    pub id: EventId,
    pub calendar: CalendarId,
    pub uid: String,
    pub summary: String,
    pub location: String,
    pub description: String,
    pub start: EventTime,
    pub end: EventTime,
    pub rrule: Option<String>,
    pub exdates: Vec<String>,
    pub organizer: Option<Mailbox>,
    pub attendees: Vec<Attendee>,
    pub reminders: Vec<Reminder>,
    pub status: EventStatus,
    pub transparency: Transparency,
    pub sequence: u32,
    pub remote_id: Option<String>,
    pub etag: Option<String>,
    pub updated: Option<DateTime<Utc>>,
    pub online_meeting: Option<OnlineMeeting>,
    pub overrides: Vec<EventOverride>,
}

/// Marca local de «Privado» de antes de F2.4 (`sync_state`), por `UID`.
pub(crate) fn legacy_private_key(uid: &str) -> String {
    format!("cal-private/{}", uid.chars().take(300).collect::<String>())
}

/// 4 → 5 (F2.4): `Event` gana su clasificación (`CLASS`). Lo que se había marcado «Privado» en
/// este equipo (la marca local de antes) pasa a `Private`; lo demás, `Public` hasta que el
/// servidor diga otra cosa.
pub(crate) fn v4_to_v5(tx: &WriteTransaction) -> Result<()> {
    let state = tx.open_table(SYNC_STATE)?;
    let mut t = tx.open_table(EVENTS)?;
    let mut out = Vec::new();
    for row in t.iter()? {
        let (k, v) = row?;
        if let Ok(o) = codec::decode::<EventV4>(v.value()) {
            let private = state.get(legacy_private_key(&o.uid).as_str())?.is_some_and(|g| g.value() == b"1");
            let new = Event {
                id: o.id,
                calendar: o.calendar,
                uid: o.uid,
                summary: o.summary,
                location: o.location,
                description: o.description,
                start: o.start,
                end: o.end,
                rrule: o.rrule,
                exdates: o.exdates,
                organizer: o.organizer,
                attendees: o.attendees,
                reminders: o.reminders,
                status: o.status,
                transparency: o.transparency,
                sequence: o.sequence,
                remote_id: o.remote_id,
                etag: o.etag,
                updated: o.updated,
                online_meeting: o.online_meeting,
                overrides: o.overrides,
                class: if private { Classification::Private } else { Classification::Public },
            };
            out.push((k.value(), new));
        }
    }
    for (k, v) in out {
        put_rec(&mut t, k, &v)?;
    }
    Ok(())
}

/// Marca en `sync_state`: hay eventos migrados al esquema 4 cuyas excepciones siguen solo en el
/// objeto crudo. `iuredesk-pim-sync` las lee una vez al arrancar y borra la marca (la capa del
/// almacén no sabe leer iCalendar).
pub const OVERRIDES_BACKFILL_KEY: &str = "pim/overrides-backfill-v4";

/// 3 → 4 (R4.5): `Event` gana sus apariciones cambiadas (`overrides`, vacías al migrar; ver
/// [`OVERRIDES_BACKFILL_KEY`]).
pub(crate) fn v3_to_v4(tx: &WriteTransaction) -> Result<()> {
    let mut t = tx.open_table(EVENTS)?;
    let mut out = Vec::new();
    for row in t.iter()? {
        let (k, v) = row?;
        if let Ok(o) = codec::decode::<EventV3>(v.value()) {
            let new = EventV4 {
                id: o.id,
                calendar: o.calendar,
                uid: o.uid,
                summary: o.summary,
                location: o.location,
                description: o.description,
                start: o.start,
                end: o.end,
                rrule: o.rrule,
                exdates: o.exdates,
                organizer: o.organizer,
                attendees: o.attendees,
                reminders: o.reminders,
                status: o.status,
                transparency: o.transparency,
                sequence: o.sequence,
                remote_id: o.remote_id,
                etag: o.etag,
                updated: o.updated,
                online_meeting: o.online_meeting,
                overrides: Vec::new(),
            };
            out.push((k.value(), new));
        }
    }
    let any = !out.is_empty();
    for (k, v) in out {
        put_rec(&mut t, k, &v)?;
    }
    if any {
        tx.open_table(SYNC_STATE)?.insert(OVERRIDES_BACKFILL_KEY, [1u8].as_slice())?;
    }
    Ok(())
}

/// 2 → 3 (UX-11): `Event` gana su reunión en línea (`online_meeting`, vacía al migrar: la próxima
/// sincronización la trae del servidor).
pub(crate) fn v2_to_v3(tx: &WriteTransaction) -> Result<()> {
    let mut t = tx.open_table(EVENTS)?;
    let mut out = Vec::new();
    for row in t.iter()? {
        let (k, v) = row?;
        if let Ok(o) = codec::decode::<EventV2>(v.value()) {
            let new = EventV3 {
                id: o.id,
                calendar: o.calendar,
                uid: o.uid,
                summary: o.summary,
                location: o.location,
                description: o.description,
                start: o.start,
                end: o.end,
                rrule: o.rrule,
                exdates: o.exdates,
                organizer: o.organizer,
                attendees: o.attendees,
                reminders: o.reminders,
                status: o.status,
                transparency: o.transparency,
                sequence: o.sequence,
                remote_id: o.remote_id,
                etag: o.etag,
                updated: o.updated,
                online_meeting: None,
            };
            out.push((k.value(), new));
        }
    }
    for (k, v) in out {
        put_rec(&mut t, k, &v)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;
    use crate::Store;

    /// Un almacén del esquema 1 con tareas y notas se abre con todo intacto.
    #[test]
    fn migrates_tasks_and_notes_from_v1() {
        let dir = tempfile::tempdir().unwrap();
        let at = Utc.with_ymd_and_hms(2026, 10, 1, 9, 0, 0).unwrap();
        {
            let s = Store::open(dir.path()).unwrap();
            let tx = s.db.begin_write().unwrap();
            {
                let mut t = tx.open_table(TASKS).unwrap();
                let old = TaskV1 {
                    id: TaskId(7),
                    list: TaskListId(3),
                    uid: "u".into(),
                    summary: "Pagar".into(),
                    description: "renta".into(),
                    due: Some(EventTime::Date(at.date_naive())),
                    priority: 1,
                    status: TaskStatus::NeedsAction,
                    percent_complete: 0,
                    completed: None,
                    created: Some(at),
                    updated: Some(at),
                    remote_id: Some("r".into()),
                    etag: None,
                };
                put_rec(&mut t, 7, &old).unwrap();
                let mut n = tx.open_table(NOTES).unwrap();
                let old = NoteV1 {
                    id: NoteId(4),
                    account: None,
                    title: "Ideas".into(),
                    body: "# Hola".into(),
                    tags: vec!["x".into()],
                    pinned: true,
                    created: at,
                    updated: at,
                    remote_id: None,
                };
                put_rec(&mut n, 4, &old).unwrap();
                let mut meta = tx.open_table(crate::tables::META).unwrap();
                meta.insert(crate::META_SCHEMA, 1u32.to_le_bytes().as_slice()).unwrap();
            }
            tx.commit().unwrap();
        }
        let s = Store::open(dir.path()).unwrap();
        let t = s.get_task(TaskId(7)).unwrap().unwrap();
        assert_eq!((t.summary.as_str(), t.priority, t.start, t.rrule.as_str()), ("Pagar", 1, None, ""));
        let n = s.get_note(NoteId(4)).unwrap().unwrap();
        assert_eq!((n.title.as_str(), n.pinned, n.file), ("Ideas", true, None));
    }

    /// Un almacén del esquema 2 con eventos se abre con todo intacto y sin reunión en línea.
    #[test]
    fn migrates_events_from_v2() {
        let dir = tempfile::tempdir().unwrap();
        let at = Utc.with_ymd_and_hms(2026, 11, 3, 16, 0, 0).unwrap();
        {
            let s = Store::open(dir.path()).unwrap();
            let tx = s.db.begin_write().unwrap();
            {
                let mut t = tx.open_table(EVENTS).unwrap();
                let old = EventV2 {
                    id: EventId(9),
                    calendar: CalendarId(2),
                    uid: "ev-9".into(),
                    summary: "Revisión".into(),
                    location: "Sala 1".into(),
                    description: String::new(),
                    start: EventTime::DateTime { utc: at, tzid: None },
                    end: EventTime::DateTime { utc: at + chrono::Duration::hours(1), tzid: None },
                    rrule: Some("FREQ=WEEKLY".into()),
                    exdates: vec![],
                    organizer: Some(Mailbox { name: None, addr: "yo@x.com".into() }),
                    attendees: vec![],
                    reminders: vec![Reminder { minutes_before: 10 }],
                    status: EventStatus::Confirmed,
                    transparency: Transparency::Opaque,
                    sequence: 3,
                    remote_id: Some("r".into()),
                    etag: Some("e".into()),
                    updated: Some(at),
                };
                put_rec(&mut t, 9, &old).unwrap();
                let mut meta = tx.open_table(crate::tables::META).unwrap();
                meta.insert(crate::META_SCHEMA, 2u32.to_le_bytes().as_slice()).unwrap();
            }
            tx.commit().unwrap();
        }
        let s = Store::open(dir.path()).unwrap();
        let e = s.get_event(EventId(9)).unwrap().unwrap();
        assert_eq!((e.summary.as_str(), e.sequence, e.rrule.as_deref()), ("Revisión", 3, Some("FREQ=WEEKLY")));
        assert_eq!(e.reminders, vec![Reminder { minutes_before: 10 }]);
        assert_eq!(e.online_meeting, None);
    }

    /// R4.5: un evento del esquema 3 con reunión en línea se abre igual y sin apariciones cambiadas.
    #[test]
    fn migrates_events_from_v3() {
        let dir = tempfile::tempdir().unwrap();
        let at = Utc.with_ymd_and_hms(2026, 11, 2, 16, 0, 0).unwrap();
        {
            let s = Store::open(dir.path()).unwrap();
            let tx = s.db.begin_write().unwrap();
            {
                let mut t = tx.open_table(EVENTS).unwrap();
                let old = EventV3 {
                    id: EventId(5),
                    calendar: CalendarId(1),
                    uid: "serie".into(),
                    summary: "Diario".into(),
                    location: String::new(),
                    description: String::new(),
                    start: EventTime::DateTime { utc: at, tzid: Some("America/Mexico_City".into()) },
                    end: EventTime::DateTime { utc: at + chrono::Duration::hours(1), tzid: None },
                    rrule: Some("FREQ=DAILY".into()),
                    exdates: vec!["20261103T160000Z".into()],
                    organizer: None,
                    attendees: vec![],
                    reminders: vec![],
                    status: EventStatus::Confirmed,
                    transparency: Transparency::Opaque,
                    sequence: 1,
                    remote_id: None,
                    etag: None,
                    updated: Some(at),
                    online_meeting: Some(OnlineMeeting {
                        provider: iuredesk_model::MeetingProvider::Teams,
                        join_url: "https://teams.example/x".into(),
                    }),
                };
                put_rec(&mut t, 5, &old).unwrap();
                let mut meta = tx.open_table(crate::tables::META).unwrap();
                meta.insert(crate::META_SCHEMA, 3u32.to_le_bytes().as_slice()).unwrap();
            }
            tx.commit().unwrap();
        }
        let s = Store::open(dir.path()).unwrap();
        let e = s.get_event(EventId(5)).unwrap().unwrap();
        assert_eq!((e.summary.as_str(), e.exdates.len()), ("Diario", 1));
        assert_eq!(e.online_meeting.map(|m| m.join_url).as_deref(), Some("https://teams.example/x"));
        assert!(e.overrides.is_empty());
        assert_eq!(s.sync_state(OVERRIDES_BACKFILL_KEY).unwrap(), Some(vec![1]), "marca para leerlas del crudo");
    }

    /// F2.4: un almacén del esquema 4 se abre con la clasificación puesta; lo marcado «Privado»
    /// en este equipo (marca local de antes) pasa a `Private`.
    #[test]
    fn migrates_events_to_v5_with_their_class() {
        let dir = tempfile::tempdir().unwrap();
        let at = Utc.with_ymd_and_hms(2026, 11, 30, 10, 0, 0).unwrap();
        let ev = |id: u64, uid: &str| EventV4 {
            id: EventId(id),
            calendar: CalendarId(1),
            uid: uid.into(),
            summary: "Cita".into(),
            location: String::new(),
            description: String::new(),
            start: EventTime::DateTime { utc: at, tzid: None },
            end: EventTime::DateTime { utc: at + chrono::Duration::hours(1), tzid: None },
            rrule: None,
            exdates: vec![],
            organizer: None,
            attendees: vec![],
            reminders: vec![],
            status: EventStatus::Confirmed,
            transparency: Transparency::Opaque,
            sequence: 0,
            remote_id: None,
            etag: None,
            updated: Some(at),
            online_meeting: None,
            overrides: vec![],
        };
        {
            let s = Store::open(dir.path()).unwrap();
            let tx = s.db.begin_write().unwrap();
            {
                let mut t = tx.open_table(EVENTS).unwrap();
                put_rec(&mut t, 1, &ev(1, "medico")).unwrap();
                put_rec(&mut t, 2, &ev(2, "junta")).unwrap();
                let mut st = tx.open_table(SYNC_STATE).unwrap();
                st.insert(legacy_private_key("medico").as_str(), b"1".as_slice()).unwrap();
                st.insert(legacy_private_key("junta").as_str(), b"0".as_slice()).unwrap();
                let mut meta = tx.open_table(crate::tables::META).unwrap();
                meta.insert(crate::META_SCHEMA, 4u32.to_le_bytes().as_slice()).unwrap();
            }
            tx.commit().unwrap();
        }
        let s = Store::open(dir.path()).unwrap();
        assert_eq!(s.get_event(EventId(1)).unwrap().unwrap().class, Classification::Private);
        let j = s.get_event(EventId(2)).unwrap().unwrap();
        assert_eq!((j.class, j.summary.as_str()), (Classification::Public, "Cita"));
    }

    /// F9.4: un almacén del esquema 7 se abre con sus vínculos de correo intactos y sin instancia.
    #[test]
    fn migrates_email_links_to_v8() {
        let dir = tempfile::tempdir().unwrap();
        let created = DateTime::from_timestamp(1_790_000_000, 0).unwrap();
        let old = vec![
            EmailLinkV7 {
                kind: "case".into(),
                id: "241".into(),
                label: "241/2026 · Arrendamiento".into(),
                how: "document".into(),
                remote_ref: Some("d9".into()),
                created,
            },
            EmailLinkV7 {
                kind: "lead".into(),
                id: "7".into(),
                label: "Acme".into(),
                how: "activity".into(),
                remote_ref: None,
                created,
            },
        ];
        {
            let s = Store::open(dir.path()).unwrap();
            let tx = s.db.begin_write().unwrap();
            {
                let mut t = tx.open_table(EMAIL_LINKS).unwrap();
                t.insert("m@x", codec::encode(&old).unwrap().as_slice()).unwrap();
                t.insert("roto@x", [1u8, 0xff, 0xff].as_slice()).unwrap();
                let mut meta = tx.open_table(crate::tables::META).unwrap();
                meta.insert(crate::META_SCHEMA, 7u32.to_le_bytes().as_slice()).unwrap();
            }
            tx.commit().unwrap();
        }
        let s = Store::open(dir.path()).unwrap();
        let l = s.email_links("m@x").unwrap();
        assert_eq!(l.len(), 2);
        assert_eq!((l[0].id.as_str(), l[0].label.as_str()), ("241", "241/2026 · Arrendamiento"));
        assert_eq!(l[0].remote_ref.as_deref(), Some("d9"));
        assert_eq!(l[0].created, created);
        assert!(l.iter().all(|l| l.instance.is_none()));
        // El registro ilegible sigue ahí, sin tocar (una migración nunca borra).
        assert!(s.email_links("roto@x").is_err());
    }

    /// F5.1: un almacén del esquema 5 se abre con los contactos como personas, sin perder nada.
    #[test]
    fn migrates_contacts_to_v6() {
        let dir = tempfile::tempdir().unwrap();
        let old = ContactV5 {
            id: ContactId(7),
            address_book: AddressBookId(2),
            uid: "ana-1".into(),
            full_name: "Ana Pérez".into(),
            given_name: "Ana".into(),
            family_name: "Pérez".into(),
            nickname: String::new(),
            emails: vec![Labeled::new("work", "ana@acme.mx")],
            phones: vec![],
            org: "ACME".into(),
            title: String::new(),
            addresses: vec![],
            notes: "nota".into(),
            birthday: None,
            photo: None,
            remote_id: Some("/card/ana.vcf".into()),
            etag: Some("e1".into()),
            updated: None,
        };
        {
            let s = Store::open(dir.path()).unwrap();
            let tx = s.db.begin_write().unwrap();
            {
                let mut t = tx.open_table(CONTACTS).unwrap();
                put_rec(&mut t, 7, &old).unwrap();
                let mut meta = tx.open_table(crate::tables::META).unwrap();
                meta.insert(crate::META_SCHEMA, 5u32.to_le_bytes().as_slice()).unwrap();
            }
            tx.commit().unwrap();
        }
        let s = Store::open(dir.path()).unwrap();
        let c = s.get_contact(ContactId(7)).unwrap().unwrap();
        assert_eq!((c.full_name.as_str(), c.org.as_str(), c.notes.as_str()), ("Ana Pérez", "ACME", "nota"));
        assert_eq!(c.etag.as_deref(), Some("e1"));
        assert_eq!(c.kind, ContactKind::Individual);
        assert!(c.members.is_empty());
    }
}
