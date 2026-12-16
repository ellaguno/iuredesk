//! P.8: un correo se vuelve cita (formulario sin guardar), tarea o nota (al momento, con
//! deshacer), con el asunto, el texto y el enlace para volver al correo.

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use iuredesk_accounts::MemoryStore;
use iuredesk_engine::{OfflineTransport, Outcome, Session, SessionConfig, Zone};
use iuredesk_model::{
    AccountId, Calendar, Flags, Folder, FolderId, FolderRole, Mailbox, MessageEnvelope, MessageId, TaskList,
};
use iuredesk_store::Store;

fn session(st: Arc<Store>) -> Session {
    iuredesk_engine::lang::set_lang(iuredesk_engine::lang::Lang::Es);
    Session::new(SessionConfig {
        store: st,
        accounts: None,
        secrets: Arc::new(MemoryStore::default()),
        prefs_path: None,
        now: Some(Utc.with_ymd_and_hms(2026, 12, 11, 12, 10, 0).unwrap()),
        zone: Zone::utc(),
        sample: false,
        sync: None,
        transport: Some(Arc::new(OfflineTransport)),
    })
    .unwrap()
}

fn settle(s: &mut Session) {
    let start = Instant::now();
    loop {
        s.poll();
        if s.is_idle() {
            s.poll();
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(30), "los trabajos de fondo no terminan");
        std::thread::sleep(Duration::from_millis(5));
    }
}

const RAW: &str = "From: Ana <ana@example.com>\r\nTo: yo@example.com\r\nSubject: Junta con el perito\r\n\
Message-ID: <m1@test>\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n\
Hola, nos vemos el jueves para revisar el dictamen.\r\n";

fn mail(st: &Store, folder: FolderId, n: u32, subject: &str, raw: &str) -> MessageId {
    let env = MessageEnvelope {
        folder,
        remote_id: Some(format!("r{n}")),
        message_id: Some(format!("m{n}@test")),
        from: vec![Mailbox::new("Ana", "ana@example.com")],
        subject: subject.into(),
        preview: "Extracto del correo".into(),
        date: Utc.with_ymd_and_hms(2026, 12, 1, 9, 0, 0).unwrap() + chrono::Duration::minutes(i64::from(n)),
        flags: Flags { seen: true, ..Default::default() },
        ..Default::default()
    };
    st.put_message(env, raw.as_bytes()).unwrap()
}

fn setup(with_pim: bool) -> (tempfile::TempDir, Arc<Store>, Vec<MessageId>) {
    let dir = tempfile::tempdir().unwrap();
    let st = Arc::new(Store::open(dir.path()).unwrap());
    let inbox = st
        .put_folder(&Folder {
            account: AccountId(1),
            name: "INBOX".into(),
            remote_path: "INBOX".into(),
            role: FolderRole::Inbox,
            ..Default::default()
        })
        .unwrap();
    let a = mail(&st, inbox, 1, "Junta con el perito", RAW);
    let b = mail(&st, inbox, 2, "", "Subject: \r\n\r\nSin asunto\r\n");
    if with_pim {
        st.put_calendar(&Calendar { account: AccountId(1), name: "Trabajo".into(), ..Default::default() }).unwrap();
        st.put_task_list(&TaskList { name: "Pendientes".into(), ..Default::default() }).unwrap();
    }
    (dir, st, vec![a, b])
}

#[test]
fn an_email_becomes_an_appointment_form() {
    let (_d, st, ids) = setup(true);
    let mut s = session(st);
    settle(&mut s);
    // Sin selección, explica.
    assert!(matches!(s.run("mail.to_event").unwrap(), Outcome::Notice(_)));
    s.set_selection(vec![ids[0]], Some(ids[0]));
    let Outcome::EditEvent(d) = s.run("mail.to_event").unwrap() else { panic!("debe abrir el formulario") };
    assert_eq!(d.title, "Junta con el perito");
    assert!(d.description.contains("De: Ana <ana@example.com>"), "{}", d.description);
    assert!(d.description.contains("iuredesk://message/"), "{}", d.description);
    assert!(d.description.contains("revisar el dictamen"), "el texto del correo: {}", d.description);
    // Empieza en la próxima media hora (12:10 → 12:30) y dura media hora.
    assert_eq!((d.start_min, d.end_min), (12 * 60 + 30, 13 * 60));
    assert!(d.id.is_none(), "no se guardó nada");
}

#[test]
fn emails_become_tasks_and_notes_with_undo() {
    let (_d, st, ids) = setup(true);
    let mut s = session(Arc::clone(&st));
    settle(&mut s);
    s.set_selection(ids.clone(), Some(ids[0]));
    let Outcome::Notice(n) = s.run("mail.to_task").unwrap() else { panic!("debe avisar") };
    assert!(n.undo, "{n:?}");
    assert!(n.text.es.contains("2 tareas agregadas a «Pendientes»"), "{n:?}");
    let list = s.task_lists().first().map(|l| l.id).unwrap();
    let tasks = s.tasks(list);
    let mut titles: Vec<&str> = tasks.iter().map(|t| t.summary.as_str()).collect();
    titles.sort();
    assert_eq!(titles, ["(sin asunto)", "Junta con el perito"]);
    let t = tasks.iter().find(|t| t.summary == "Junta con el perito").unwrap();
    assert!(t.description.contains("revisar el dictamen") && t.description.contains("iuredesk://message/"));
    s.run("undo").unwrap();
    assert!(s.tasks(list).is_empty(), "deshacer quita las dos");

    s.set_selection(vec![ids[0]], Some(ids[0]));
    let Outcome::Notice(n) = s.run("mail.to_note").unwrap() else { panic!("debe avisar") };
    assert!(n.undo);
    let notes = st.notes().unwrap();
    assert_eq!(notes.len(), 1);
    let note = notes.first().unwrap();
    assert_eq!(note.title, "Junta con el perito");
    assert!(
        note.body.contains("De: Ana <ana@example.com>") && note.body.contains("revisar el dictamen"),
        "{}",
        note.body
    );
    assert_eq!(s.module, iuredesk_engine::Module::Mail, "se queda en el correo");
    s.run("undo").unwrap();
    assert!(st.notes().unwrap().is_empty());
}

#[test]
fn without_calendar_or_list_it_explains() {
    let (_d, st, ids) = setup(false);
    let mut s = session(st);
    settle(&mut s);
    s.set_selection(vec![ids[0]], Some(ids[0]));
    let Outcome::Notice(n) = s.run("mail.to_event").unwrap() else { panic!() };
    assert!(n.text.es.contains("calendario"), "{n:?}");
    let Outcome::Notice(n) = s.run("mail.to_task").unwrap() else { panic!() };
    assert!(n.text.es.contains("lista de tareas"), "{n:?}");
    assert!(!n.undo);
}
