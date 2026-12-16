//! UX-39: al escribir un destinatario salen primero las personas más usadas. El índice vive en
//! el almacén (se alimenta al guardar correo), la sesión lo lee en segundo plano y avisa con
//! `directory_generation` cuando llega.

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use iuredesk_accounts::MemoryStore;
use iuredesk_engine::{OfflineTransport, Session, SessionConfig, Zone};
use iuredesk_model::{
    AccountId, AddressBook, Contact, Folder, FolderId, FolderRole, Labeled, Mailbox, MessageEnvelope,
};
use iuredesk_store::{AccountLabel, Store};

fn session(dir: &std::path::Path) -> Session {
    iuredesk_engine::lang::set_lang(iuredesk_engine::lang::Lang::Es);
    Session::new(SessionConfig {
        store: Arc::new(Store::open(dir).unwrap()),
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

fn folder(st: &Store, name: &str, role: FolderRole) -> FolderId {
    st.put_folder(&Folder {
        account: AccountId(1),
        name: name.into(),
        remote_path: name.into(),
        role,
        ..Default::default()
    })
    .unwrap()
}

fn mail(st: &Store, folder: FolderId, n: u32, from: Mailbox, to: Mailbox) {
    let env = MessageEnvelope {
        folder,
        remote_id: Some(format!("{}-{n}", folder.get())),
        message_id: Some(format!("m{}-{n}@test", folder.get())),
        from: vec![from],
        to: vec![to],
        subject: format!("asunto {n}"),
        date: Utc.with_ymd_and_hms(2026, 12, 1, 9, 0, 0).unwrap() + chrono::Duration::minutes(i64::from(n)),
        ..Default::default()
    };
    st.put_message(env, b"x").unwrap();
}

/// Pide las sugerencias como la interfaz: prepara, espera a que llegue el índice y las lee.
fn suggest(s: &mut Session, text: &str) -> Vec<String> {
    let before = s.directory_generation();
    s.suggest_prepare(text);
    let start = Instant::now();
    while s.directory_generation() == before && start.elapsed() < Duration::from_secs(10) {
        let _ = s.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    s.suggest_addresses(text, 6).into_iter().map(|m| m.addr).collect()
}

#[test]
fn suggestions_follow_what_the_user_sends_and_receives() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path());
    let st = s.store().clone();
    st.put_account_label(&AccountLabel { id: AccountId(1), name: "Yo".into(), email: "yo@example.org".into() })
        .unwrap();
    let inbox = folder(&st, "INBOX", FolderRole::Inbox);
    let sent = folder(&st, "Sent", FolderRole::Sent);
    let me = || Mailbox::new("Yo", "yo@example.org");

    // Un contacto guardado al que nunca se le ha escrito.
    let book = st.put_address_book(&AddressBook { name: "Personal".into(), ..Default::default() }).unwrap();
    st.put_contact(&Contact {
        address_book: book,
        uid: "c1".into(),
        full_name: "Mariana Agenda".into(),
        emails: vec![Labeled::new("", "mariana@agenda.example.com")],
        ..Default::default()
    })
    .unwrap();
    // Sin correo todavía: solo el contacto (como antes de UX-39), sin esperar al índice.
    assert_eq!(
        s.suggest_addresses("mar", 6).into_iter().map(|m| m.addr).collect::<Vec<_>>(),
        ["mariana@agenda.example.com"]
    );

    // Marta escribe mucho; a Mario se le escribió dos veces; una tienda manda avisos.
    for n in 0..30 {
        mail(&st, inbox, n, Mailbox::new("Marta Recibida", "marta@example.com"), me());
        mail(&st, inbox, 100 + n, Mailbox::new("Marketing Tienda", "marketing@tienda.example.com"), me());
    }
    for n in 0..2 {
        mail(&st, sent, n, me(), Mailbox::new("Mario Enviado", "mario@example.com"));
    }
    // A quien se le escribió, luego el contacto guardado y al final quien solo escribe (la tienda,
    // una máquina a la que nunca se le escribió, no sale).
    assert_eq!(suggest(&mut s, "mar"), ["mario@example.com", "mariana@agenda.example.com", "marta@example.com"]);
    // El nombre viene de las cabeceras.
    assert_eq!(s.suggest_addresses("mario", 6).first().and_then(|m| m.name.clone()).as_deref(), Some("Mario Enviado"));
    // Ya cargado, pedirlo otra vez no vuelve a leer el almacén enseguida ni cambia la generación.
    let generation = s.directory_generation();
    s.suggest_prepare("mar");
    for _ in 0..20 {
        let _ = s.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(s.directory_generation(), generation);
}

/// PLAN.md §9: con el índice de personas, la sesión reconoce al remitente que imita a alguien con
/// quien el usuario ya se escribe, y no molesta con los demás.
#[test]
fn senders_imitating_known_people_are_flagged() {
    use iuredesk_engine::sender_check::SenderRisk;
    use iuredesk_model::MessageId;

    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path());
    let st = s.store().clone();
    st.put_account_label(&AccountLabel { id: AccountId(1), name: "Yo".into(), email: "yo@example.org".into() })
        .unwrap();
    let inbox = folder(&st, "INBOX", FolderRole::Inbox);
    let sent = folder(&st, "Sent", FolderRole::Sent);
    let me = || Mailbox::new("Yo", "yo@example.org");
    for n in 0..3 {
        mail(&st, sent, n, me(), Mailbox::new("Ana López", "ana@despacho-lopez.mx"));
        mail(&st, inbox, n, Mailbox::new("Banco", "avisos@banorte.com.mx"), me());
    }
    // El índice llega en segundo plano: mientras tanto no se avisa (nunca se espera al disco).
    let fake = Mailbox::new("", "avisos@banort3.com.mx");
    let first = s.sender_warning(MessageId(1), &fake);
    let start = Instant::now();
    let mut risk = first;
    while risk.is_none() && start.elapsed() < Duration::from_secs(10) {
        let _ = s.poll();
        std::thread::sleep(Duration::from_millis(5));
        risk = s.sender_warning(MessageId(2), &fake);
    }
    assert_eq!(
        risk,
        Some(SenderRisk::LookalikeDomain { real: "banort3.com.mx".into(), resembles: "banorte.com.mx".into() })
    );
    assert!(matches!(
        s.sender_warning(MessageId(3), &Mailbox::new("Ana López", "ana.lopez@gmail.com")),
        Some(SenderRisk::KnownNameOtherAddress { .. })
    ));
    // Los conocidos, lo propio y los desconocidos sin parecido pasan sin aviso.
    assert_eq!(s.sender_warning(MessageId(4), &Mailbox::new("Ana López", "ana@despacho-lopez.mx")), None);
    assert_eq!(s.sender_warning(MessageId(5), &me()), None);
    assert_eq!(s.sender_warning(MessageId(6), &Mailbox::new("Nueva Clienta", "clienta@otra.example.com")), None);
}
