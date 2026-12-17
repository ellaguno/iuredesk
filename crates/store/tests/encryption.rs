//! P.9: almacén cifrado. Nada legible en disco, llave obligatoria y conversión en ambos sentidos.

use std::path::Path;

use chrono::{TimeZone, Utc};
use iuredesk_model::{AccountId, Folder, FolderId, FolderRole, Mailbox, MessageEnvelope, MessageId};
use iuredesk_store::{Store, StoreError, StoreKey};

const SUBJECT: &str = "Zanahoriaexclusiva presupuesto";
const BODY: &[u8] = b"From: ana@example.com\r\nSubject: x\r\n\r\nSecretoprofundo del contrato";

fn folder(s: &Store) -> FolderId {
    s.put_folder(&Folder {
        account: AccountId(1),
        name: "INBOX".into(),
        remote_path: "INBOX".into(),
        role: FolderRole::Inbox,
        ..Default::default()
    })
    .unwrap()
}

fn fill(s: &Store) -> Vec<MessageId> {
    let f = folder(s);
    (0..40)
        .map(|n| {
            let env = MessageEnvelope {
                folder: f,
                remote_id: Some(format!("uid-{n}")),
                from: vec![Mailbox::new("Ana Pérez", "ana@example.com")],
                subject: format!("{SUBJECT} {n}"),
                date: Utc.with_ymd_and_hms(2026, 5, 1, 12, 0, 0).unwrap() + chrono::Duration::minutes(n),
                preview: "Vistazoprivado".into(),
                ..Default::default()
            };
            let mut raw = BODY.to_vec();
            raw.extend_from_slice(format!(" {n}").as_bytes());
            s.put_message(env, &raw).unwrap()
        })
        .collect()
}

/// Todos los bytes de los archivos bajo `root`.
fn all_bytes(root: &Path) -> Vec<u8> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.extend(std::fs::read(&p).unwrap());
            }
        }
    }
    out
}

fn contains(hay: &[u8], needle: &str) -> bool {
    hay.windows(needle.len()).any(|w| w == needle.as_bytes())
}

fn check(s: &Store, ids: &[MessageId]) {
    check_n(s, ids, 40);
}

fn check_n(s: &Store, ids: &[MessageId], n: u64) {
    assert_eq!(s.stats().unwrap().messages, n);
    assert!(s.get_raw(ids[3]).unwrap().starts_with(BODY));
    assert_eq!(s.get_envelope(ids[7]).unwrap().unwrap().subject, format!("{SUBJECT} 7"));
    assert_eq!(s.search("zanahoriaexclusiva", 100).unwrap().len(), 40);
}

#[test]
fn encrypted_store_leaves_nothing_readable_on_disk() {
    let key = StoreKey::generate().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let ids = {
        let s = Store::open_with_key(dir.path(), Some(&key)).unwrap();
        assert!(s.is_encrypted());
        let ids = fill(&s);
        check(&s, &ids);
        ids
    };
    assert!(Store::is_encrypted_at(dir.path()));
    let disk = all_bytes(dir.path());
    for secret in ["Zanahoriaexclusiva", "zanahoriaexclusiva", "Secretoprofundo", "Vistazoprivado", "ana@example.com"] {
        assert!(!contains(&disk, secret), "«{secret}» visible en disco");
    }
    assert!(!contains(&disk, "redb"), "cabecera de redb visible");

    // Sin llave o con otra, no abre (y no estropea nada).
    assert!(matches!(Store::open(dir.path()), Err(StoreError::Locked)));
    let other = StoreKey::generate().unwrap();
    assert!(matches!(Store::open_with_key(dir.path(), Some(&other)), Err(StoreError::WrongKey)));

    let s = Store::open_with_key(dir.path(), Some(&key)).unwrap();
    check(&s, &ids);
}

#[test]
fn plain_store_is_readable_baseline() {
    // Que la prueba de arriba signifique algo: sin cifrar, el asunto sí se ve.
    let dir = tempfile::tempdir().unwrap();
    {
        let s = Store::open(dir.path()).unwrap();
        fill(&s);
        assert!(!s.is_encrypted());
    }
    assert!(contains(&all_bytes(dir.path()), "Zanahoriaexclusiva"));
    // Una llave no cifra un almacén existente: hace falta convertirlo.
    let key = StoreKey::generate().unwrap();
    assert!(!Store::open_with_key(dir.path(), Some(&key)).unwrap().is_encrypted());
}

#[test]
fn convert_encrypt_rekey_and_decrypt() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    let ids = {
        let s = Store::open(&root).unwrap();
        fill(&s)
    };
    let k1 = StoreKey::generate().unwrap();
    let mut last = (0, 0);
    Store::convert(&root, None, Some(&k1), &mut |d, t| last = (d, t)).unwrap();
    assert!(last.1 > 0 && last.0 == last.1, "avance {last:?}");
    assert!(Store::is_encrypted_at(&root));
    assert!(!contains(&all_bytes(&root), "Zanahoriaexclusiva"));
    assert!(!dir.path().join("store.converting").exists() && !dir.path().join("store.old").exists());
    check(&Store::open_with_key(&root, Some(&k1)).unwrap(), &ids);

    // Convertir a lo mismo no hace nada; sin la llave de origen, no se puede.
    Store::convert(&root, Some(&k1), Some(&k1), &mut |_, _| {}).unwrap();
    assert!(matches!(Store::convert(&root, None, None, &mut |_, _| {}), Err(StoreError::Locked)));

    let k2 = StoreKey::generate().unwrap();
    Store::convert(&root, Some(&k1), Some(&k2), &mut |_, _| {}).unwrap();
    assert!(matches!(Store::open_with_key(&root, Some(&k1)), Err(StoreError::WrongKey)));
    let s = Store::open_with_key(&root, Some(&k2)).unwrap();
    check(&s, &ids);
    // Sigue escribiendo y buscando tras la conversión.
    let f = s.folders(AccountId(1)).unwrap()[0].id;
    let env = MessageEnvelope { folder: f, subject: "Pepinonuevo".into(), date: Utc::now(), ..Default::default() };
    s.put_message(env, b"x").unwrap();
    assert_eq!(s.search("pepinonuevo", 10).unwrap().len(), 1);
    drop(s);

    Store::convert(&root, Some(&k2), None, &mut |_, _| {}).unwrap();
    assert!(!Store::is_encrypted_at(&root));
    let s = Store::open(&root).unwrap();
    check_n(&s, &ids, 41);
    assert_eq!(s.search("pepinonuevo", 10).unwrap().len(), 1);
}

#[test]
fn interrupted_conversion_is_finished_or_discarded() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    let ids = fill(&Store::open(&root).unwrap());

    // Copia a medias (sin marca de terminada): se descarta y el original sigue.
    std::fs::create_dir_all(dir.path().join("store.converting/blobs")).unwrap();
    check(&Store::open(&root).unwrap(), &ids);
    assert!(!dir.path().join("store.converting").exists());

    // Corte justo tras apartar el original: la copia terminada ocupa su lugar.
    let key = StoreKey::generate().unwrap();
    Store::convert(&root, None, Some(&key), &mut |_, _| {}).unwrap();
    std::fs::rename(&root, dir.path().join("store.converting")).unwrap();
    std::fs::write(dir.path().join("store.converting/.conversion-complete"), b"").unwrap();
    std::fs::create_dir_all(dir.path().join("store.old")).unwrap();
    check(&Store::open_with_key(&root, Some(&key)).unwrap(), &ids);
    assert!(!dir.path().join("store.old").exists());
    assert!(!root.join(".conversion-complete").exists());
}

#[test]
fn damaged_search_index_is_rebuilt_not_fatal() {
    let key = StoreKey::generate().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let ids = fill(&Store::open_with_key(dir.path(), Some(&key)).unwrap());
    for e in std::fs::read_dir(dir.path().join("search")).unwrap().flatten() {
        if e.file_name() != "iuredesk-schema" && e.path().is_file() {
            std::fs::write(e.path(), b"basura").unwrap();
        }
    }
    let s = Store::open_with_key(dir.path(), Some(&key)).unwrap();
    check(&s, &ids);
}
