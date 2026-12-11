//! Índice de personas por uso (UX-39): se mantiene solo al guardar, mover y borrar correo.

use chrono::{DateTime, Duration, TimeZone, Utc};
use iuredesk_model::{AccountId, Folder, FolderId, FolderRole, Mailbox, MessageEnvelope};
use iuredesk_store::{AccountLabel, PersonUse, Store};

fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 5, 1, 12, 0, 0).unwrap()
}

fn folder(s: &Store, name: &str, role: FolderRole) -> FolderId {
    s.put_folder(&Folder {
        account: AccountId(1),
        name: name.into(),
        remote_path: name.into(),
        role,
        ..Default::default()
    })
    .unwrap()
}

fn msg(folder: FolderId, n: i64, from: &str, to: &[&str]) -> MessageEnvelope {
    MessageEnvelope {
        folder,
        remote_id: Some(format!("uid-{n}")),
        message_id: Some(format!("m{n}@test")),
        from: vec![Mailbox::new("Nombre", from)],
        to: to.iter().map(|a| Mailbox::addr(*a)).collect(),
        subject: format!("asunto {n}"),
        date: t0() + Duration::days(n),
        ..Default::default()
    }
}

fn person(s: &Store, addr: &str) -> Option<PersonUse> {
    s.people_usage().unwrap().into_iter().find(|p| p.addr == addr)
}

fn sorted(s: &Store) -> Vec<PersonUse> {
    let mut v = s.people_usage().unwrap();
    v.sort_by(|a, b| a.addr.cmp(&b.addr));
    v
}

struct Boxes {
    inbox: FolderId,
    sent: FolderId,
    trash: FolderId,
    drafts: FolderId,
}

fn setup(s: &Store) -> Boxes {
    s.put_account_label(&AccountLabel { id: AccountId(1), name: "Yo".into(), email: "yo@example.org".into() }).unwrap();
    Boxes {
        inbox: folder(s, "INBOX", FolderRole::Inbox),
        sent: folder(s, "Sent", FolderRole::Sent),
        trash: folder(s, "Trash", FolderRole::Trash),
        drafts: folder(s, "Drafts", FolderRole::Drafts),
    }
}

#[test]
fn sent_and_received_mail_feed_the_index() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(dir.path()).unwrap();
    let b = setup(&s);
    // Dos envíos a Ana (uno con copia a Beto), un recibido de Carla con Beto en copia.
    s.put_message(msg(b.sent, 1, "yo@example.org", &["Ana@Example.com"]), b"x").unwrap();
    s.put_message(msg(b.sent, 2, "yo@example.org", &["ana@example.com", "beto@example.com"]), b"x").unwrap();
    s.put_message(msg(b.inbox, 3, "carla@example.com", &["yo@example.org", "beto@example.com"]), b"x").unwrap();
    // Un borrador a medio escribir no cuenta.
    s.put_message(msg(b.drafts, 4, "yo@example.org", &["an@exam"]), b"x").unwrap();

    let ana = person(&s, "ana@example.com").unwrap();
    assert_eq!((ana.sent, ana.received_from, ana.received_with), (2, 0, 0));
    assert_eq!(ana.sent_last, (t0() + Duration::days(2)).timestamp());
    let beto = person(&s, "beto@example.com").unwrap();
    assert_eq!((beto.sent, beto.received_from, beto.received_with), (1, 0, 1));
    let carla = person(&s, "carla@example.com").unwrap();
    assert_eq!((carla.sent, carla.received_from, carla.name.as_str()), (0, 1, "Nombre"));
    assert_eq!(carla.received_last, (t0() + Duration::days(3)).timestamp());
    assert!(person(&s, "an@exam").is_none(), "los borradores no entran");
    // El remitente de lo enviado (uno mismo) no suma como remitente.
    assert_eq!(person(&s, "yo@example.org").map(|p| (p.sent, p.received_from, p.received_with)), Some((0, 0, 1)));
}

#[test]
fn resync_move_and_delete_keep_the_counts_exact() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(dir.path()).unwrap();
    let b = setup(&s);
    let id = s.put_message(msg(b.sent, 1, "yo@example.org", &["ana@example.com"]), b"x").unwrap();
    // El mismo mensaje vuelve a llegar al sincronizar (mismo id remoto): no cuenta doble.
    let again = s.put_message(msg(b.sent, 1, "yo@example.org", &["ana@example.com"]), b"x").unwrap();
    assert_eq!(id, again);
    assert_eq!(person(&s, "ana@example.com").map(|p| p.sent), Some(1));

    let got = s.put_message(msg(b.inbox, 2, "ana@example.com", &["yo@example.org"]), b"x").unwrap();
    assert_eq!(person(&s, "ana@example.com").map(|p| (p.sent, p.received_from)), Some((1, 1)));
    // A la papelera: deja de contar; de vuelta, cuenta otra vez.
    s.move_message(got, b.trash).unwrap();
    assert_eq!(person(&s, "ana@example.com").map(|p| (p.sent, p.received_from)), Some((1, 0)));
    s.move_message(got, b.inbox).unwrap();
    assert_eq!(person(&s, "ana@example.com").map(|p| (p.sent, p.received_from)), Some((1, 1)));
    // Borrados los dos, la persona sale del índice (y el propio usuario también).
    s.delete_message(got).unwrap();
    s.delete_message(id).unwrap();
    assert_eq!(s.people_usage().unwrap(), Vec::new());
    // Borrar una carpeta resta sus mensajes.
    s.put_message(msg(b.inbox, 5, "dora@example.com", &[]), b"x").unwrap();
    assert!(person(&s, "dora@example.com").is_some());
    s.delete_folder(b.inbox).unwrap();
    assert!(person(&s, "dora@example.com").is_none());
}

#[test]
fn rebuild_matches_the_incremental_index() {
    let dir = tempfile::tempdir().unwrap();
    let before = {
        let s = Store::open(dir.path()).unwrap();
        let b = setup(&s);
        for n in 0..40 {
            let other = format!("p{}@example.com", n % 7);
            if n % 3 == 0 {
                s.put_message(msg(b.sent, n, "yo@example.org", &[&other, "fija@example.com"]), b"x").unwrap();
            } else {
                s.put_message(msg(b.inbox, n, &other, &["yo@example.org"]), b"x").unwrap();
            }
        }
        let before = sorted(&s);
        assert!(before.len() >= 8);
        assert_eq!(s.rebuild_people().unwrap(), before.len());
        assert_eq!(sorted(&s), before, "reconstruir da lo mismo que ir sumando");
        before
    };
    // Y sobrevive a cerrar y abrir.
    let s = Store::open(dir.path()).unwrap();
    assert_eq!(sorted(&s), before);
}
