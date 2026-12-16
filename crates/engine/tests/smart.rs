//! P.7: carpetas inteligentes (búsquedas guardadas): se guardan desde la búsqueda en curso, la
//! lista es siempre el resultado de esa búsqueda (al día), cuentan sus no leídos y guardar,
//! renombrar y borrar se deshacen.

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use iuredesk_accounts::MemoryStore;
use iuredesk_engine::{FolderSel, OfflineTransport, Outcome, Session, SessionConfig, Zone};
use iuredesk_model::{AccountId, Flags, Folder, FolderId, FolderRole, Mailbox, MessageEnvelope};
use iuredesk_store::Store;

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

fn mail(st: &Store, folder: FolderId, n: u32, subject: &str, seen: bool) {
    let env = MessageEnvelope {
        folder,
        remote_id: Some(format!("r{n}")),
        message_id: Some(format!("m{n}@test")),
        from: vec![Mailbox::new("Ana", "ana@example.com")],
        subject: subject.into(),
        date: Utc.with_ymd_and_hms(2026, 12, 1, 9, 0, 0).unwrap() + chrono::Duration::minutes(i64::from(n)),
        flags: Flags { seen, ..Default::default() },
        ..Default::default()
    };
    st.put_message(env, b"x").unwrap();
}

fn unread(s: &mut Session, id: u32) -> u64 {
    let start = Instant::now();
    loop {
        let n = s.smart_unread(id);
        settle(s);
        let again = s.smart_unread(id);
        if n == again && start.elapsed() > Duration::from_millis(50) {
            return again;
        }
        assert!(start.elapsed() < Duration::from_secs(20));
    }
}

#[test]
fn a_saved_search_becomes_a_live_folder_with_undo() {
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
    mail(&st, inbox, 1, "Factura de octubre", false);
    mail(&st, inbox, 2, "Factura de noviembre", true);
    mail(&st, inbox, 3, "Junta del lunes", false);
    let mut s = session(Arc::clone(&st));
    settle(&mut s);

    // Sin búsqueda no hay qué guardar.
    let Outcome::Notice(n) = s.save_search("Nada").unwrap() else { panic!("debe avisar") };
    assert!(n.text.es.contains("Primero busca"), "{n:?}");
    assert!(s.smart_folders().is_empty());

    s.set_search("factura");
    settle(&mut s);
    assert_eq!(s.rows().len(), 2);
    let query = s.effective_search();
    assert!(query.ends_with("factura"), "{query}");
    let Outcome::Notice(n) = s.save_search("  Facturas  ").unwrap() else { panic!("debe avisar") };
    assert!(n.undo);
    let saved = s.smart_folders().first().cloned().unwrap();
    assert_eq!((saved.name.as_str(), saved.query.as_str()), ("Facturas", query.as_str()));
    assert_eq!(s.folder_sel(), FolderSel::Smart(saved.id), "se abre la carpeta nueva");
    assert!(s.search_query().is_empty(), "la barra de búsqueda queda libre");
    settle(&mut s);
    assert_eq!(s.folder_title(), "Facturas");
    assert_eq!(s.rows().len(), 2);
    assert_eq!(unread(&mut s, saved.id), 1);

    // Al día: un correo nuevo que coincide aparece y cuenta.
    mail(&st, inbox, 4, "Factura de diciembre", false);
    s.rebuild_rows();
    settle(&mut s);
    assert_eq!(s.rows().len(), 3);
    assert_eq!(unread(&mut s, saved.id), 2);

    // Buscar dentro de la carpeta inteligente acota su búsqueda.
    s.set_search("diciembre");
    settle(&mut s);
    assert_eq!(s.rows().len(), 1);
    s.select_folder(FolderSel::Smart(saved.id));
    settle(&mut s);

    // Renombrar y deshacer.
    s.rename_smart(saved.id, "Cobranza").unwrap();
    assert_eq!(s.folder_title(), "Cobranza");
    s.run("undo").unwrap();
    assert_eq!(s.smart_folder(saved.id).map(|f| f.name.as_str()), Some("Facturas"));

    // Borrar (los correos no se tocan) y deshacer.
    s.delete_smart(saved.id).unwrap();
    assert!(s.smart_folders().is_empty());
    assert_ne!(s.folder_sel(), FolderSel::Smart(saved.id), "vuelve a la entrada");
    assert_eq!(st.list_ids(inbox).unwrap().len(), 4);
    s.run("undo").unwrap();
    assert_eq!(s.smart_folders().len(), 1);

    // Deshacer la creación la quita.
    s.run("undo").unwrap();
    s.run("undo").unwrap();
    assert!(s.smart_folders().is_empty(), "{:?}", s.smart_folders());
}

#[test]
fn smart_folders_by_command_and_their_key() {
    let dir = tempfile::tempdir().unwrap();
    let st = Arc::new(Store::open(dir.path()).unwrap());
    let mut s = session(st);
    s.set_search("de:ana");
    let out = s.run("mail.save_search:Ana").unwrap();
    assert!(matches!(out, Outcome::Notice(_)));
    let id = s.smart_folders().first().map(|f| f.id).unwrap();
    s.run(&format!("mail.rename_smart:{id}:Ana López")).unwrap();
    assert_eq!(s.smart_folder(id).map(|f| f.name.as_str()), Some("Ana López"));
    let key = iuredesk_engine::session::folder_key(FolderSel::Smart(id));
    assert_eq!(iuredesk_engine::session::folder_from_key(&key), Some(FolderSel::Smart(id)));
    // Sin argumentos no abre nada: explica.
    assert!(matches!(s.run("mail.delete_smart").unwrap(), Outcome::Notice(_)));
    s.run(&format!("mail.delete_smart:{id}")).unwrap();
    assert!(s.smart_folders().is_empty());
    // Los nombres y las búsquedas se acotan; sin nombre no se crea.
    let long: String = "x".repeat(500);
    s.add_smart(&long, "factura").unwrap();
    assert_eq!(
        s.smart_folders().first().map(|f| f.name.chars().count()),
        Some(iuredesk_engine::session::MAX_SMART_NAME)
    );
    assert!(matches!(s.add_smart("   ", "factura").unwrap(), Outcome::Notice(_)));
    assert_eq!(s.smart_folders().len(), 1);
}
