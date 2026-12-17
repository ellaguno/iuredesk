//! Comandos de voz sobre el buzón de ejemplo (sin IureVoz: lo oído se da como texto).

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use iuredesk_accounts::MemoryStore;
use iuredesk_engine::command::COMMANDS;
use iuredesk_engine::voice::{VoiceIntent, parse};
use iuredesk_engine::{OfflineTransport, Outcome, Session, SessionConfig, Zone};
use iuredesk_store::{Store, sample};

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 21, 15, 0, 0).unwrap()
}

fn session(dir: &std::path::Path) -> Session {
    iuredesk_engine::lang::set_lang(iuredesk_engine::lang::Lang::Es);
    let store = Store::open(dir).unwrap();
    sample::populate(&store, sample::DEFAULT_SEED, now()).unwrap();
    let mut s = Session::new(SessionConfig {
        store: Arc::new(store),
        accounts: None,
        secrets: Arc::new(MemoryStore::default()),
        prefs_path: None,
        now: Some(now()),
        zone: Zone::utc(),
        sample: true,
        sync: None,
        transport: Some(Arc::new(OfflineTransport)),
    })
    .unwrap();
    let start = Instant::now();
    while !s.is_idle() {
        assert!(start.elapsed() < Duration::from_secs(30));
        s.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    s
}

fn voice(s: &mut Session, heard: &str) -> iuredesk_engine::session::VoiceReply {
    let intent = parse(heard, COMMANDS);
    s.voice(&intent)
}

#[test]
fn voice_commands_act_on_the_mailbox() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path());

    // «Léeme mis correos»: cuántos y de quién.
    let r = voice(&mut s, "Léeme mis correos de hoy");
    assert!(r.ok && r.say.es.starts_with("Tienes "), "{}", r.say.es);
    assert!(r.say.es.contains(" De "), "{}", r.say.es);

    // «¿Qué tengo hoy?»
    let r = voice(&mut s, "¿qué tengo hoy?");
    assert!(r.ok && r.say.es.starts_with("Hoy "), "{}", r.say.es);

    // «Responde que sí a <remitente>»: redactor con «Sí.» arriba, sin enviar nada.
    let first = s.rows().first().map(|r| r.id).unwrap();
    let from = s.envelope(first).and_then(|e| e.from.first().cloned()).unwrap();
    let name = from.name.clone().unwrap_or(from.addr.clone());
    let first_name = name.split_whitespace().next().unwrap().to_string();
    let r = voice(&mut s, &format!("responde que sí a {name}"));
    assert!(r.ok, "{}", r.say.es);
    match r.outcome {
        Some(Outcome::Compose(cd)) => {
            assert!(cd.draft.to.iter().any(|m| m.addr == from.addr), "{:?}", cd.draft.to);
            assert!(cd.draft.body.to_plain().trim_start().starts_with("Sí."), "{}", cd.draft.body.to_plain());
        }
        other => panic!("{other:?}"),
    }
    assert!(r.say.es.contains("Revísala y envíala"));
    // Solo el nombre de pila también sirve.
    assert!(voice(&mut s, &format!("responde a {first_name} que lo reviso mañana")).ok);

    // «Escríbele a…»: correo nuevo con la dirección.
    let r = voice(&mut s, &format!("escríbele a {name} que ya está el contrato"));
    match r.outcome {
        Some(Outcome::Compose(cd)) => {
            assert_eq!(cd.draft.to.first().map(|m| m.addr.clone()), Some(from.addr.clone()));
            assert!(cd.draft.body.to_plain().contains("Ya está el contrato."));
        }
        other => panic!("{other:?}"),
    }
    // Alguien desconocido: lo dice, sin abrir nada.
    let r = voice(&mut s, "responde que sí a Zacarías Inexistente");
    assert!(!r.ok && r.outcome.is_none() && r.say.es.contains("No encontré"), "{}", r.say.es);

    // Tarea para mañana.
    let r = voice(&mut s, "crea una tarea llamar al notario para mañana");
    assert!(r.ok, "{}", r.say.es);
    assert_eq!(r.say.es, "Tarea creada: Llamar al notario para mañana.");

    // Buscar.
    let r = voice(&mut s, "busca contrato");
    assert!(r.ok && r.say.es.contains("contrato"));

    // Un comando por su nombre.
    s.request_focus(first);
    let r = voice(&mut s, "ejecuta sincronizar ahora");
    assert!(r.ok, "{}", r.say.es);
    assert!(r.say.es.starts_with("Listo: Sincronizar ahora"), "{}", r.say.es);

    // No entendido: invita con ejemplos.
    let r = voice(&mut s, "blablá");
    assert!(!r.ok && r.say.es.contains("No entendí"));
    assert!(matches!(parse("blablá", COMMANDS), VoiceIntent::Unknown(_)));
}
