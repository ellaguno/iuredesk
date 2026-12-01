//! F5.4: publicar la clave propia en WKD de punta a punta contra un directorio falso: «Publicar en
//! WKD» manda la clave cifrada al servicio del dominio y, al abrir la confirmación cifrada que
//! llega, IureDesk la contesta solo (y solo si la pidió).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use iuredesk_accounts::MemoryStore;
use iuredesk_engine::iuredesk_crypto::smime::TrustStore;
use iuredesk_engine::iuredesk_crypto::{Crypto, MemoryVault, SealRequest, openpgp, wkd, wks};
use iuredesk_engine::{Event, OfflineTransport, Session, SessionConfig, Zone, security};
use iuredesk_model::{Mailbox, MessageId};
use iuredesk_store::{Store, sample};

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 1, 10, 0, 0).unwrap()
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
    settle(&mut s);
    s
}

fn settle(s: &mut Session) -> Vec<String> {
    let start = Instant::now();
    let mut out = Vec::new();
    let mut take = |evs: Vec<Event>| {
        for e in evs {
            if let Event::Notice(n) = e {
                out.push(n.text.es);
            }
        }
    };
    loop {
        take(s.poll());
        if s.is_idle() {
            take(s.poll());
            return out;
        }
        assert!(start.elapsed() < Duration::from_secs(30), "los trabajos de fondo no terminan");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Directorio WKD falso: responde las rutas dadas (sin la consulta) y 404 a lo demás.
fn fake_wkd(routes: HashMap<String, Vec<u8>>) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for s in listener.incoming().take(20) {
            let Ok(mut s) = s else { return };
            let mut buf = vec![0u8; 4096];
            let n = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let path = req.split_whitespace().nth(1).unwrap_or("").split('?').next().unwrap_or("").to_string();
            let resp = match routes.get(&path) {
                Some(body) => {
                    let mut r =
                        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())
                            .into_bytes();
                    r.extend_from_slice(body);
                    r
                }
                None => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            };
            let _ = s.write_all(&resp);
        }
    });
    format!("http://{addr}")
}

/// La ruta del método directo de WKD para `addr` (sin dominio ni consulta).
fn hu_path(addr: &str) -> String {
    let (_, direct) = wkd::urls(addr).unwrap();
    let domain = addr.rsplit_once('@').unwrap().1;
    direct.split(domain).nth(1).unwrap().split('?').next().unwrap().to_string()
}

#[test]
fn publish_and_auto_confirm_only_what_was_asked() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path());
    let (aid, ident) = s.identities().into_iter().next().unwrap();
    let me = ident.email.to_ascii_lowercase();
    let domain = me.rsplit_once('@').unwrap().1.to_string();
    let service = format!("key-submission@{domain}");
    let c = security::get().unwrap();
    let fpr = c.keys.generate_pgp(&ident.name, &me).unwrap();

    // Un dominio sin servicio de publicación: aviso claro y nada en la bandeja de salida. (Todo en
    // una sola prueba: el correo seguro y el directorio de pruebas son del proceso.)
    security::set_wkd_base(Some(fake_wkd(HashMap::new())));
    let before = s.outbox_entries().len();
    s.publish_key_wkd(aid, ident.clone()).unwrap();
    let notices = settle(&mut s);
    assert!(notices.iter().any(|n| n.contains("no ofrece publicar claves")), "{notices:?}");
    assert_eq!(s.outbox_entries().len(), before);

    // El servicio del dominio, con su clave en el directorio.
    let svc = Crypto::in_memory(Arc::new(MemoryVault::default()), TrustStore::empty());
    svc.keys.generate_pgp("WKS", &service).unwrap();
    let svc_pub = openpgp::parse_public(svc.keys.export_pgp_public(&service).unwrap().as_bytes()).unwrap();
    let mut routes = HashMap::new();
    routes.insert("/.well-known/openpgpkey/submission-address".to_string(), format!("{service}\n").into_bytes());
    routes.insert(hu_path(&service), openpgp::binary_public(&svc_pub).unwrap());
    security::set_wkd_base(Some(fake_wkd(routes)));

    // 1. «Publicar en WKD»: la clave sale cifrada hacia el servicio.
    s.publish_key_wkd(aid, ident.clone()).unwrap();
    let notices = settle(&mut s);
    assert!(notices.iter().any(|n| n.contains("se mandó a publicar")), "{notices:?}");
    let out = s.outbox_entries();
    let sent = out.iter().find(|o| o.subject == wks::SUBMISSION_SUBJECT).expect("la solicitud");
    assert!(sent.to.contains(&service));

    // 2. Llega la confirmación cifrada y firmada por el servicio.
    svc.keys.import_public(c.keys.export_pgp_public(&me).unwrap().as_bytes()).unwrap();
    let raw = format!(
        "From: {service}\r\nTo: {me}\r\nSubject: Confirm your key publication\r\nDate: Tue, 1 Dec 2026 10:00:00 -0600\r\nMessage-ID: <wks@d>\r\nMIME-Version: 1.0\r\nContent-Type: application/vnd.gnupg.wks\r\n\r\ntype: confirmation-request\r\nsender: {service}\r\naddress: {me}\r\nfingerprint: {fpr}\r\nnonce: n0nce42\r\n"
    );
    let sealed = svc
        .seal(raw.as_bytes(), std::slice::from_ref(&me), SealRequest { sign: true, encrypt: true, prefer_smime: false })
        .unwrap();
    let id = put_mail(&mut s, &service, &sealed);
    let _ = s.body(id);
    let notices = settle(&mut s);
    assert!(notices.iter().any(|n| n.contains("Se confirmó la publicación")), "{notices:?}");
    let out = s.outbox_entries();
    let reply = out.iter().find(|o| o.subject == wks::CONFIRMATION_SUBJECT).expect("la respuesta");
    assert!(reply.to.contains(&service));

    // 3. Otra solicitud igual (repetida o falsa) ya no se contesta.
    let id = put_mail(&mut s, &service, &sealed);
    let _ = s.body(id);
    let notices = settle(&mut s);
    assert!(!notices.iter().any(|n| n.contains("Se confirmó")), "{notices:?}");
    assert_eq!(s.outbox_entries().iter().filter(|o| o.subject == wks::CONFIRMATION_SUBJECT).count(), 1);
    security::set_wkd_base(None);
}

/// Copia un mensaje de la bandeja con este remitente y contenido.
fn put_mail(s: &mut Session, from: &str, raw: &[u8]) -> MessageId {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let base = s.rows()[0].id;
    let mut env = s.store().get_envelope(base).unwrap().unwrap();
    env.id = MessageId::UNASSIGNED;
    env.remote_id = Some(format!("wks-{n}"));
    env.message_id = Some(format!("<wks-{n}@d>"));
    env.from = vec![Mailbox { name: None, addr: from.into() }];
    env.subject = "...".into();
    let id = s.store().put_message(env, raw).unwrap();
    s.rebuild_rows();
    settle(s);
    id
}
