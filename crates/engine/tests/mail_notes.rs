//! P.3: las notas de Apple que viven en la carpeta `Notes` de una cuenta IMAP (iCloud) se ven en
//! Notas, en solo lectura, y se pueden copiar a las notas propias (con deshacer).

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use iuredesk_accounts::MemoryStore;
use iuredesk_engine::{OfflineTransport, Outcome, Session, SessionConfig, Zone};
use iuredesk_model::{AccountId, Folder, FolderId, FolderRole, MessageEnvelope};
use iuredesk_store::{AccountLabel, Store};

fn session(st: Arc<Store>) -> Session {
    iuredesk_engine::lang::set_lang(iuredesk_engine::lang::Lang::Es);
    Session::new(SessionConfig {
        store: st,
        accounts: None,
        secrets: Arc::new(MemoryStore::default()),
        prefs_path: None,
        now: Some(Utc.with_ymd_and_hms(2026, 12, 11, 12, 0, 0).unwrap()),
        zone: Zone::utc(),
        sample: false,
        sync: None,
        transport: Some(Arc::new(OfflineTransport)),
    })
    .unwrap()
}

fn folder(st: &Store, name: &str, role: FolderRole, parent: Option<FolderId>) -> FolderId {
    st.put_folder(&Folder {
        account: AccountId(1),
        name: name.into(),
        remote_path: name.into(),
        role,
        parent,
        ..Default::default()
    })
    .unwrap()
}

/// Una nota como la guarda Apple Notas: HTML, con el título repetido como primera línea.
fn apple_note(st: &Store, folder: FolderId, n: u32, title: &str, lines: &[&str]) {
    let html: String = std::iter::once(format!("<div><b>{title}</b></div>"))
        .chain(lines.iter().map(|l| format!("<div>{l}</div>")))
        .collect();
    let raw = format!(
        "From: yo@icloud.com\r\nSubject: {title}\r\nDate: Tue, 1 Dec 2026 09:0{n}:00 +0000\r\n\
         X-Uniform-Type-Identifier: com.apple.mail-note\r\nMime-Version: 1.0\r\n\
         Content-Type: text/html; charset=utf-8\r\n\r\n<html><body>{html}</body></html>\r\n"
    );
    let env = MessageEnvelope {
        folder,
        remote_id: Some(format!("n{n}")),
        subject: title.into(),
        preview: lines.join(" "),
        date: Utc.with_ymd_and_hms(2026, 12, 1, 9, n, 0).unwrap(),
        ..Default::default()
    };
    st.put_message(env, raw.as_bytes()).unwrap();
}

fn wait_body(s: &mut Session, id: iuredesk_model::MessageId) {
    let start = Instant::now();
    while s.body(id).is_none() {
        s.poll();
        assert!(start.elapsed() < Duration::from_secs(20), "el cuerpo no llega");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_notes_folder_of_an_account_is_read_as_notes_and_copied() {
    let dir = tempfile::tempdir().unwrap();
    let st = Arc::new(Store::open(dir.path()).unwrap());
    st.put_account_label(&AccountLabel { id: AccountId(1), name: "iCloud".into(), email: "yo@icloud.com".into() })
        .unwrap();
    let inbox = folder(&st, "INBOX", FolderRole::Inbox, None);
    let notes = folder(&st, "Notes", FolderRole::Custom, None);
    // `INBOX/Notes` es una carpeta de correo cualquiera, no la de Apple.
    let nested = folder(&st, "Notes", FolderRole::Custom, Some(inbox));
    apple_note(&st, notes, 1, "Compras", &["leche", "pan"]);
    apple_note(&st, notes, 2, "Ideas", &["una app de notas"]);
    apple_note(&st, nested, 3, "No es nota", &["correo"]);
    let mut s = session(Arc::clone(&st));

    let folders = s.mail_notes_folders();
    assert_eq!(folders.len(), 1, "{folders:?}");
    let f = folders.first().unwrap();
    assert_eq!((f.folder, f.account_name.as_str(), f.count), (notes, "iCloud", 2));
    assert!(s.mail_notes(nested).is_empty(), "solo la carpeta Notes de la raíz");

    let list = s.mail_notes(notes);
    let titles: Vec<&str> = list.iter().map(|n| n.title.as_str()).collect();
    assert_eq!(titles, ["Ideas", "Compras"], "la más reciente primero");
    let compras = list.iter().find(|n| n.title == "Compras").unwrap().id;

    // Antes de tener el cuerpo, copiar avisa y no crea nada.
    let before = s.notes().len();
    wait_body(&mut s, compras);
    let Outcome::Notice(n) = s.copy_mail_note(compras).unwrap() else { panic!("debe avisar") };
    assert!(n.undo, "la copia se puede deshacer");
    let copied: Vec<_> = s.notes().into_iter().filter(|n| n.title == "Compras").collect();
    assert_eq!(copied.len(), 1);
    let body = &copied.first().unwrap().body;
    assert!(body.contains("leche") && body.contains("pan"), "{body:?}");
    assert!(!body.trim_start().starts_with("Compras"), "sin el título repetido: {body:?}");
    assert_eq!(s.notes().len(), before + 1);
    assert_eq!(s.mail_notes(notes).len(), 2, "la nota de iCloud sigue ahí");

    s.run("undo").unwrap();
    assert_eq!(s.notes().len(), before, "deshacer borra la copia");

    // Un correo que no está en la carpeta de notas no se copia como nota.
    let other = st.list_ids(nested).unwrap();
    assert!(s.copy_mail_note(*other.first().unwrap()).is_err());
}
