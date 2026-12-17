//! P.11: contactos duplicados. Se encuentran por correo, teléfono o nombre; fusionar deja uno con
//! todo y deshacer vuelve a como estaba; «no son duplicados» se recuerda.

use std::sync::Arc;

use chrono::{TimeZone, Utc};
use iuredesk_accounts::MemoryStore;
use iuredesk_engine::{OfflineTransport, Outcome, Session, SessionConfig, Zone};
use iuredesk_model::{Contact, ContactId, Labeled};
use iuredesk_store::{Store, sample};

fn session() -> (tempfile::TempDir, Session) {
    iuredesk_engine::lang::set_lang(iuredesk_engine::lang::Lang::Es);
    let dir = tempfile::tempdir().unwrap();
    let now = Utc.with_ymd_and_hms(2026, 10, 21, 11, 20, 0).unwrap();
    let st = Store::open(dir.path()).unwrap();
    sample::populate(&st, sample::DEFAULT_SEED, now).unwrap();
    let s = Session::new(SessionConfig {
        store: Arc::new(st),
        accounts: None,
        secrets: Arc::new(MemoryStore::default()),
        prefs_path: None,
        now: Some(now),
        zone: Zone::utc(),
        sample: true,
        sync: None,
        transport: Some(Arc::new(OfflineTransport)),
    })
    .unwrap();
    (dir, s)
}

fn add(s: &mut Session, name: &str, email: &str, phone: &str, org: &str) -> ContactId {
    let c = Contact {
        full_name: name.into(),
        emails: if email.is_empty() { vec![] } else { vec![Labeled::new("work", email)] },
        phones: if phone.is_empty() { vec![] } else { vec![Labeled::new("cell", phone)] },
        org: org.into(),
        ..Default::default()
    };
    s.save_contact_edit(c).unwrap();
    s.contact_selection()[0]
}

fn ours(s: &mut Session, ids: &[ContactId]) -> Vec<Vec<ContactId>> {
    s.contact_duplicates().into_iter().map(|g| g.ids).filter(|g| g.iter().any(|i| ids.contains(i))).collect()
}

#[test]
fn merging_keeps_everything_and_undo_restores_both() {
    let (_d, mut s) = session();
    let before = s.contacts().len();
    let a = add(&mut s, "Rocío Barragán", "rocio@despacho.mx", "", "Despacho Barragán");
    let b = add(&mut s, "", "ROCIO@despacho.mx", "+52 55 4000 1234", "");
    let c = add(&mut s, "Barragan Rocio", "", "", "");
    let other = add(&mut s, "Tomás Ibarra", "tomas@otra.mx", "", "");
    let groups = ours(&mut s, &[a, b, c, other]);
    assert_eq!(groups.len(), 1, "{groups:?}");
    assert_eq!(groups[0].len(), 3);
    assert_eq!(groups[0][0], a, "el más completo se queda");

    s.set_contact_selection(groups[0].clone());
    let out = s.run("contacts.merge").unwrap();
    assert!(matches!(out, Outcome::Notice(ref n) if n.undo), "{out:?}");
    assert_eq!(s.contacts().len(), before + 2);
    let m = s.contact(a).unwrap();
    assert_eq!(m.full_name, "Rocío Barragán");
    assert_eq!(m.emails.len(), 1);
    assert_eq!(m.phones.first().map(|p| p.value.as_str()), Some("+52 55 4000 1234"));
    assert!(s.contact(b).is_none() && s.contact(c).is_none());
    assert!(ours(&mut s, &[a]).is_empty());

    s.run("undo").unwrap();
    assert_eq!(s.contacts().len(), before + 4);
    assert!(s.contact(a).unwrap().phones.is_empty(), "el que quedó vuelve a como estaba");
    assert_eq!(ours(&mut s, &[a]).first().map(Vec::len), Some(3));
}

#[test]
fn not_duplicates_is_remembered_and_merge_all_asks_first() {
    let (_d, mut s) = session();
    let a = add(&mut s, "Ana Lucía Soto", "ana@uno.mx", "", "");
    let b = add(&mut s, "Ana Lucia Soto", "ana@dos.mx", "", "");
    let c = add(&mut s, "Pedro Ruiz", "pedro@x.mx", "", "");
    let d = add(&mut s, "", "PEDRO@x.mx", "", "Ruiz y Asociados");
    let e = add(&mut s, "Marta Gil", "marta@x.mx", "", "");
    let f = add(&mut s, "Marta Gil", "", "", "");
    assert_eq!(ours(&mut s, &[a, b, c, d, e, f]).len(), 3);
    s.ignore_duplicates(&[a, b]);
    assert_eq!(ours(&mut s, &[a, b, c, d, e, f]).len(), 2);
    assert!(s.prefs.ignored_duplicates.iter().any(|k| k.len() == 2));

    // Con varios grupos pregunta antes; `:yes` (CLI, MCP) no.
    let ask = s.run("contacts.merge_duplicates").unwrap();
    assert!(matches!(ask, Outcome::Confirm { ref command, .. } if command == "contacts.merge_duplicates:yes"));
    s.run("contacts.merge_duplicates:yes").unwrap();
    assert!(ours(&mut s, &[a, b, c, d, e, f]).is_empty());
    assert!(s.contact(a).is_some() && s.contact(b).is_some(), "los descartados siguen ahí");
    let pedro = s.contact(c).or_else(|| s.contact(d)).unwrap();
    assert_eq!((pedro.full_name.as_str(), pedro.org.as_str()), ("Pedro Ruiz", "Ruiz y Asociados"));
    // Un solo deshacer para todo.
    s.run("undo").unwrap();
    assert_eq!(ours(&mut s, &[a, b, c, d, e, f]).len(), 2);
}

#[test]
fn merge_needs_two_and_explains_why() {
    let (_d, mut s) = session();
    let a = add(&mut s, "Solo Uno", "solo@x.mx", "", "");
    s.set_contact_selection(vec![a]);
    let out = s.run("contacts.merge").unwrap();
    assert!(matches!(out, Outcome::Notice(ref n) if !n.undo), "{out:?}");
    assert!(s.contact(a).is_some());
}
