//! Asistente de alta sin callejones sin salida (UX-2): cuenta repetida (sin distinguir
//! mayúsculas), fallos del navegador contra un proveedor OAuth falso (permiso negado, usuario de
//! prueba, bloqueo del administrador, `org_internal`, tiempo agotado, error del servidor de
//! tokens, sin *client id*) y «Configurar manualmente» contra IMAP y SMTP falsos.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use iuredesk_accounts::{AccountStore, MemoryStore, SecretPurpose, SecretStore};
use iuredesk_engine::onboarding::{OAuthIssue, ProbeStatus, WizardStep, known_provider_discovery, manual_setup};
use iuredesk_engine::{OfflineTransport, Session, SessionConfig, Zone};
use iuredesk_model::account::{Account, AccountKind, AuthMethod, OAuthProvider, Protocol, Security, ServerConfig};
use iuredesk_oauth::{ClientCredentials, ProviderConfig};

fn account(id: &str, email: &str) -> Account {
    let server = |protocol, host: &str, port| ServerConfig {
        protocol,
        host: host.into(),
        port,
        security: Security::Tls,
        auth: AuthMethod::OAuth2 { provider: OAuthProvider::Google },
        username: email.into(),
    };
    Account {
        id: id.into(),
        display_name: "Eduardo".into(),
        email: email.into(),
        kind: AccountKind::Gmail,
        incoming: server(Protocol::Imap, "imap.gmail.com", 993),
        outgoing: server(Protocol::Smtp, "smtp.gmail.com", 465),
        caldav_url: None,
        carddav_url: None,
        identities: Vec::new(),
        shared_of: None,
    }
}

fn session(dir: &std::path::Path, existing: &[Account]) -> (Session, Arc<MemoryStore>) {
    let accounts = AccountStore::at(dir.join("accounts.json"));
    for a in existing {
        accounts.upsert(a.clone()).unwrap();
    }
    let secrets = Arc::new(MemoryStore::default());
    let store = Arc::new(iuredesk_store::Store::open(dir.join("store")).unwrap());
    let s = Session::new(SessionConfig {
        store,
        accounts: Some(accounts),
        secrets: secrets.clone(),
        prefs_path: None,
        now: None,
        zone: Zone::utc(),
        sample: false,
        sync: None,
        transport: Some(Arc::new(OfflineTransport)),
    })
    .unwrap();
    (s, secrets)
}

fn wait(s: &mut Session, what: &str, mut f: impl FnMut(&Session) -> bool) {
    let start = Instant::now();
    while !f(s) {
        assert!(start.elapsed() < Duration::from_secs(30), "tiempo agotado: {what}");
        s.poll();
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn step(s: &Session) -> Option<WizardStep> {
    s.wizard.as_ref().map(|w| w.step)
}

#[test]
fn an_existing_account_is_explained_not_a_dead_end() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, _) = session(dir.path(), &[account("acct1-x", "eduardo@llaguno.com")]);
    s.wizard_begin();
    s.wizard.as_mut().unwrap().email = "  Eduardo@LLAGUNO.com ".into();
    s.wizard_detect();
    assert_eq!(step(&s), Some(WizardStep::Exists));
    assert_eq!(s.wizard.as_ref().and_then(|w| w.existing.as_deref()), Some("acct1-x"));
    // «Volver a iniciar sesión» lleva a la tarjeta de esa cuenta.
    s.reauth_account("acct1-x");
    let w = s.wizard.as_ref().unwrap();
    assert_eq!(w.step, WizardStep::Provider);
    assert!(w.reauth.as_ref().is_some_and(|a| a.id == "acct1-x"));
    // Al volver a iniciar sesión no se considera repetida.
    assert!(!s.wizard_check_existing());
    // Otra dirección sí sigue adelante.
    s.wizard_close();
    s.wizard_begin();
    s.wizard.as_mut().unwrap().email = "otra@llaguno.com".into();
    assert!(!s.wizard_check_existing());
}

// ------------------------------------------------------------------ proveedor OAuth falso

/// Saca un parámetro de la URL de autorización (solo los que manda la app: sin `+`).
fn query_param(url: &str, key: &str) -> String {
    let q = url.split_once('?').map_or("", |(_, q)| q);
    let raw = q.split('&').find_map(|kv| kv.strip_prefix(&format!("{key}="))).unwrap_or("");
    let mut out = Vec::new();
    let b = raw.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            out.push(u8::from_str_radix(&raw[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

/// «Navegador» que vuelve de la página del proveedor con `query` (más el `state` correcto).
fn browser_returning(query: &'static str) -> Arc<dyn Fn(&str) + Send + Sync> {
    Arc::new(move |authorize: &str| {
        let redirect = query_param(authorize, "redirect_uri");
        let state = query_param(authorize, "state");
        let addr = redirect.trim_start_matches("http://").trim_end_matches('/').to_string();
        std::thread::spawn(move || {
            let mut c = TcpStream::connect(addr).unwrap();
            write!(c, "GET /?{query}&state={state} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
            let mut sink = Vec::new();
            let _ = c.read_to_end(&mut sink);
        });
    })
}

/// Servidor de tokens falso que contesta siempre `status` con `body`.
fn token_server(status: u16, body: &'static str) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for c in l.incoming().take(4) {
            let Ok(mut c) = c else { continue };
            let mut r = BufReader::new(c.try_clone().unwrap());
            let mut len = 0usize;
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut form = vec![0u8; len];
            let _ = r.read_exact(&mut form);
            let _ = write!(
                c,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    format!("http://127.0.0.1:{port}/token")
}

fn fake_google(token_url: &str) -> ProviderConfig {
    ProviderConfig::custom(
        "google",
        "Google",
        "http://127.0.0.1:9/authorize",
        token_url,
        ClientCredentials::new("cid", None),
        &["openid", "email"],
    )
}

/// Asistente en la tarjeta de Google con el OAuth listo.
fn at_google_card(s: &mut Session) {
    s.wizard_begin();
    s.wizard.as_mut().unwrap().email = "ana@gmail.com".into();
    s.wizard_apply_discovery(known_provider_discovery("ana@gmail.com").unwrap());
    s.wizard.as_mut().unwrap().oauth_ready = true;
}

/// Corre el inicio de sesión y devuelve el motivo del fallo y el mensaje en español.
fn fail_with(
    cfg: Result<ProviderConfig, iuredesk_oauth::Error>,
    browser: Arc<dyn Fn(&str) + Send + Sync>,
    timeout: Duration,
) -> (OAuthIssue, String) {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, _) = session(dir.path(), &[]);
    at_google_card(&mut s);
    s.wizard_oauth_with(cfg, Some(browser), timeout);
    wait(&mut s, "fallo del OAuth", |s| step(s) != Some(WizardStep::Working));
    let w = s.wizard.as_ref().unwrap();
    // Nunca un callejón: de vuelta en la tarjeta, con el motivo y sus botones.
    assert_eq!(w.step, WizardStep::Provider);
    let msg = w.message.as_ref().map(|n| n.text.es.clone()).unwrap_or_default();
    assert!(!msg.is_empty());
    let issue = w.oauth_issue.expect("motivo del fallo");
    assert!(issue.offers_retry() || issue.offers_app_password(), "{issue:?} sin salida");
    (issue, msg)
}

const NO_TOKEN: &str = "http://127.0.0.1:9/token";

#[test]
fn oauth_access_denied() {
    let (issue, msg) =
        fail_with(Ok(fake_google(NO_TOKEN)), browser_returning("error=access_denied"), Duration::from_secs(20));
    assert_eq!(issue, OAuthIssue::Denied);
    assert!(msg.contains("No diste permiso"), "{msg}");
}

#[test]
fn oauth_test_user_403() {
    let (issue, msg) = fail_with(
        Ok(fake_google(NO_TOKEN)),
        browser_returning(
            "error=access_denied&error_description=IureDesk%20has%20not%20completed%20the%20Google%20verification%20process",
        ),
        Duration::from_secs(20),
    );
    assert_eq!(issue, OAuthIssue::TestUser);
    assert!(msg.contains("usuarios de prueba"), "{msg}");
}

#[test]
fn oauth_admin_policy_enforced() {
    let (issue, msg) =
        fail_with(Ok(fake_google(NO_TOKEN)), browser_returning("error=admin_policy_enforced"), Duration::from_secs(20));
    assert_eq!(issue, OAuthIssue::AdminBlocked);
    assert!(msg.contains("administrador"), "{msg}");
}

#[test]
fn oauth_org_internal() {
    let (issue, msg) =
        fail_with(Ok(fake_google(NO_TOKEN)), browser_returning("error=org_internal"), Duration::from_secs(20));
    assert_eq!(issue, OAuthIssue::OrgInternal);
    assert!(!issue.offers_retry() && issue.offers_app_password());
    assert!(msg.contains("otra organización"), "{msg}");
}

#[test]
fn oauth_browser_never_comes_back() {
    let (issue, msg) = fail_with(Ok(fake_google(NO_TOKEN)), Arc::new(|_: &str| {}), Duration::from_millis(300));
    assert_eq!(issue, OAuthIssue::TimedOut);
    assert!(msg.contains("Acceso bloqueado"), "{msg}");
}

#[test]
fn oauth_token_endpoint_rejects_by_policy() {
    let token = token_server(
        403,
        r#"{"error":"access_denied","error_description":"admin_policy_enforced: blocked by your administrator"}"#,
    );
    let (issue, _) = fail_with(Ok(fake_google(&token)), browser_returning("code=the-code"), Duration::from_secs(20));
    assert_eq!(issue, OAuthIssue::AdminBlocked);
}

#[test]
fn oauth_without_client_id() {
    let (issue, msg) = fail_with(
        Err(iuredesk_oauth::Error::MissingClientId { provider: "Google".into() }),
        Arc::new(|_: &str| {}),
        Duration::from_secs(5),
    );
    assert_eq!(issue, OAuthIssue::NoClientId);
    assert!(msg.contains("contraseña de app"), "{msg}");
}

#[test]
fn cancelling_the_browser_returns_to_the_card() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, _) = session(dir.path(), &[]);
    at_google_card(&mut s);
    s.wizard_oauth_with(Ok(fake_google(NO_TOKEN)), Some(Arc::new(|_: &str| {})), Duration::from_secs(60));
    assert_eq!(step(&s), Some(WizardStep::Working));
    wait(&mut s, "enlace listo", |s| s.wizard.as_ref().and_then(|w| w.oauth_link()).is_some());
    s.wizard_cancel_working();
    assert_eq!(step(&s), Some(WizardStep::Provider));
    // El resultado tardío de la cancelación se ignora.
    for _ in 0..20 {
        s.poll();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(step(&s), Some(WizardStep::Provider));
}

// ------------------------------------------------------------------ configurar manualmente

/// SMTP mínimo: acepta AUTH con `password`.
fn fake_smtp(password: &'static str) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for c in l.incoming().take(8) {
            let Ok(mut c) = c else { continue };
            std::thread::spawn(move || {
                let mut r = BufReader::new(c.try_clone().unwrap());
                let _ = c.write_all(b"220 fake ESMTP\r\n");
                let mut line = String::new();
                loop {
                    line.clear();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let up = line.trim_end().to_ascii_uppercase();
                    let reply: &[u8] = if up.starts_with("EHLO") {
                        b"250-fake\r\n250 AUTH PLAIN\r\n"
                    } else if up.starts_with("AUTH PLAIN ") {
                        let ok = base64_contains(line.trim_end().get(11..).unwrap_or(""), password);
                        if ok { b"235 2.7.0 OK\r\n" } else { b"535 5.7.8 bad credentials\r\n" }
                    } else if up == "QUIT" {
                        let _ = c.write_all(b"221 bye\r\n");
                        return;
                    } else {
                        b"250 OK\r\n"
                    };
                    if c.write_all(reply).is_err() {
                        return;
                    }
                }
            });
        }
    });
    port
}

/// ¿El AUTH PLAIN (base64) lleva esta contraseña al final?
fn base64_contains(b64: &str, password: &str) -> bool {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bits = 0u32;
    let mut n = 0;
    let mut out = Vec::new();
    for ch in b64.bytes().filter(|&c| c != b'=') {
        let Some(v) = T.iter().position(|&t| t == ch) else { return false };
        bits = (bits << 6) | v as u32;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
        }
    }
    out.ends_with(password.as_bytes())
}

#[test]
fn manual_setup_tests_each_server_and_lets_you_retry() {
    use iuredesk_imap::testing::{FakeCaps, FakeImap, PASSWORD, USER};
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let imap = rt.block_on(FakeImap::start(FakeCaps::default())).unwrap();
    let smtp = fake_smtp("smtp-secret");
    let dir = tempfile::tempdir().unwrap();
    let (mut s, secrets) = session(dir.path(), &[]);
    s.wizard_begin();
    s.wizard.as_mut().unwrap().email = USER.into();
    // Sin descubrimiento: el formulario propone mail.<dominio>.
    s.wizard_manual();
    assert_eq!(step(&s), Some(WizardStep::Manual));
    let proposed = manual_setup(USER, None);
    assert_eq!(
        s.wizard.as_ref().and_then(|w| w.manual.as_ref()).map(|m| m.incoming.host.clone()),
        Some(proposed.incoming.host)
    );
    {
        let w = s.wizard.as_mut().unwrap();
        w.password = PASSWORD.into();
        let m = w.manual.as_mut().unwrap();
        for (srv, port) in [(&mut m.incoming, imap.port()), (&mut m.outgoing, smtp)] {
            srv.host = "127.0.0.1".into();
            srv.port = port;
            srv.security = Security::Plain;
            srv.username = USER.into();
        }
        // Primero, la contraseña de salida equivocada.
        m.same_password = false;
        m.outgoing_password = "mal".into();
    }
    assert!(s.wizard.as_ref().unwrap().can_continue());
    s.wizard_manual_test();
    wait(&mut s, "prueba manual", |s| s.wizard.as_ref().and_then(|w| w.manual.as_ref()).is_some_and(|m| !m.testing()));
    let w = s.wizard.as_ref().unwrap();
    assert_eq!(w.step, WizardStep::Manual, "se queda en el formulario para corregir");
    let m = w.manual.as_ref().unwrap();
    assert_eq!(m.incoming_test, Some(ProbeStatus::Ok));
    assert!(
        matches!(&m.outgoing_test, Some(ProbeStatus::Failed(t)) if t.es.contains("contraseña")),
        "{:?}",
        m.outgoing_test
    );
    // Se corrige y se vuelve a probar sin empezar de nuevo.
    s.wizard.as_mut().unwrap().manual.as_mut().unwrap().outgoing_password = "smtp-secret".into();
    s.wizard_manual_test();
    wait(&mut s, "cuenta guardada", |s| step(s) == Some(WizardStep::Done));
    let saved = s.wizard.as_ref().and_then(|w| w.saved.clone()).unwrap();
    assert_eq!(saved.kind, AccountKind::Generic);
    assert_eq!(saved.incoming.protocol, Protocol::Imap);
    assert_eq!(secrets.get(&saved.id, SecretPurpose::Incoming).unwrap().as_deref(), Some(PASSWORD));
    assert_eq!(secrets.get(&saved.id, SecretPurpose::Outgoing).unwrap().as_deref(), Some("smtp-secret"));
    assert!(s.account(&saved.id).is_some());
    // Ya existe: un segundo alta con la misma dirección se explica.
    s.wizard_close();
    s.wizard_begin();
    s.wizard.as_mut().unwrap().email = USER.to_uppercase();
    s.wizard_detect();
    assert_eq!(step(&s), Some(WizardStep::Exists));
    drop(rt);
}

#[test]
fn manual_back_returns_to_where_you_came_from() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, _) = session(dir.path(), &[]);
    at_google_card(&mut s);
    s.wizard_manual();
    assert_eq!(step(&s), Some(WizardStep::Manual));
    // Gmail con OAuth: el formulario no copia servidores OAuth y propone mail.<dominio>.
    assert_eq!(s.wizard.as_ref().and_then(|w| w.manual.as_ref()).map(|m| m.incoming.auth), Some(AuthMethod::Password));
    s.wizard_manual_back();
    assert_eq!(step(&s), Some(WizardStep::Provider));
    // Sin tarjeta previa, «Atrás» vuelve al correo.
    s.wizard_close();
    s.wizard_begin();
    s.wizard.as_mut().unwrap().email = "ana@nada.example".into();
    s.wizard_manual();
    s.wizard_manual_back();
    assert_eq!(step(&s), Some(WizardStep::Email));
}

/// Puerto local sin nadie escuchando: la conexión se rechaza al instante.
fn closed_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

/// UX-4 (informe del dueño): si «Probar conexión» falla, el formulario manual y la contraseña
/// siguen ahí, cada sección dice qué falló, y se corrige y se vuelve a probar.
#[test]
fn a_failed_manual_test_keeps_everything_typed() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, _) = session(dir.path(), &[]);
    s.wizard_begin();
    s.wizard.as_mut().unwrap().email = "ellaguno@confiabilidad.com.mx".into();
    s.wizard_manual();
    let (pin, pout) = (closed_port(), closed_port());
    {
        let w = s.wizard.as_mut().unwrap();
        w.password = "secreto".into();
        let m = w.manual.as_mut().unwrap();
        m.set_protocol(Protocol::Pop3);
        for (srv, port) in [(&mut m.incoming, pin), (&mut m.outgoing, pout)] {
            srv.host = "127.0.0.1".into();
            srv.port = port;
            srv.security = Security::Plain;
            srv.username = "ellaguno".into();
        }
        m.same_password = false;
        m.outgoing_password = "otra".into();
        m.caldav_url = "https://dav.example/cal".into();
    }
    let typed = s.wizard.as_ref().unwrap().manual.clone().unwrap();
    s.wizard_manual_test();
    wait(&mut s, "prueba fallida", |s| s.wizard.as_ref().and_then(|w| w.manual.as_ref()).is_some_and(|m| !m.testing()));
    let w = s.wizard.as_ref().unwrap();
    assert_eq!(w.step, WizardStep::Manual);
    assert_eq!(w.password, "secreto");
    assert!(w.message.is_some());
    let m = w.manual.as_ref().unwrap();
    assert!(matches!(m.incoming_test, Some(ProbeStatus::Failed(_))), "{:?}", m.incoming_test);
    assert!(matches!(m.outgoing_test, Some(ProbeStatus::Failed(_))), "{:?}", m.outgoing_test);
    let mut kept = m.clone();
    kept.incoming_test = None;
    kept.outgoing_test = None;
    assert_eq!(kept, typed, "lo escrito no cambia");
    // Se corrige y se vuelve a probar.
    assert!(w.can_continue());
    s.wizard.as_mut().unwrap().manual.as_mut().unwrap().incoming.username = "ellaguno@confiabilidad.com.mx".into();
    s.wizard_manual_test();
    assert!(s.wizard.as_ref().unwrap().manual.as_ref().unwrap().testing());
    wait(&mut s, "segunda prueba", |s| s.wizard.as_ref().and_then(|w| w.manual.as_ref()).is_some_and(|m| !m.testing()));
    let w = s.wizard.as_ref().unwrap();
    assert_eq!(w.step, WizardStep::Manual);
    assert_eq!(w.manual.as_ref().unwrap().incoming.username, "ellaguno@confiabilidad.com.mx");
}

/// UX-4: «Atrás» no borra el formulario manual; con la misma dirección vuelve tal cual (también
/// a media prueba), con otra empieza de cero.
#[test]
fn back_from_manual_keeps_the_form_for_the_same_address() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, _) = session(dir.path(), &[]);
    s.wizard_begin();
    s.wizard.as_mut().unwrap().email = "ellaguno@confiabilidad.com.mx".into();
    s.wizard_manual();
    {
        let w = s.wizard.as_mut().unwrap();
        w.password = "secreto".into();
        w.manual.as_mut().unwrap().incoming.host = "127.0.0.1".into();
        w.manual.as_mut().unwrap().incoming.port = closed_port();
        w.manual.as_mut().unwrap().outgoing.host = "127.0.0.1".into();
        w.manual.as_mut().unwrap().outgoing.port = closed_port();
    }
    // «Atrás» a media prueba: el resultado tardío se ignora y el formulario no queda bloqueado.
    s.wizard_manual_test();
    s.wizard_manual_back();
    assert_eq!(step(&s), Some(WizardStep::Email));
    s.wizard.as_mut().unwrap().email = " Ellaguno@Confiabilidad.com.mx ".into();
    s.wizard_manual();
    let w = s.wizard.as_ref().unwrap();
    assert_eq!(w.step, WizardStep::Manual);
    assert_eq!(w.password, "secreto");
    let m = w.manual.as_ref().unwrap();
    assert_eq!(m.incoming.host, "127.0.0.1");
    assert!(!m.testing(), "sin «Probando…» colgado");
    assert!(w.can_continue());
    // Otra dirección: formulario nuevo y sin contraseña.
    s.wizard_manual_back();
    s.wizard.as_mut().unwrap().email = "ana@otro.example".into();
    s.wizard_manual();
    let w = s.wizard.as_ref().unwrap();
    assert!(w.password.is_empty());
    assert_eq!(w.manual.as_ref().unwrap().incoming.host, "mail.otro.example");
}

/// Proveedor de tokens que anota cada `invalidate`.
#[derive(Default)]
struct RecordingTokens(std::sync::Mutex<Vec<String>>);

impl iuredesk_oauth::TokenProvider for RecordingTokens {
    fn access_token<'a>(
        &'a self,
        _: &'a Account,
        _: iuredesk_oauth::TokenAudience,
    ) -> iuredesk_oauth::BoxFuture<'a, Result<String, iuredesk_oauth::Error>> {
        Box::pin(async { Ok("viejo".to_string()) })
    }
    fn invalidate(&self, account_id: &str) {
        self.0.lock().unwrap().push(account_id.to_string());
    }
}

/// Tras volver a iniciar sesión con OAuth, el token de acceso en memoria (con los permisos
/// viejos, p. ej. sin contactos) se descarta para que se pida uno con los permisos nuevos.
#[test]
fn oauth_reauth_invalidates_the_cached_token() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, _) = session(dir.path(), &[account("acct1-x", "ana@gmail.com")]);
    let tokens = Arc::new(RecordingTokens::default());
    s.set_token_provider(tokens.clone());
    s.reauth_account("acct1-x");
    assert_eq!(step(&s), Some(WizardStep::Provider));
    s.wizard.as_mut().unwrap().oauth_ready = true;
    let url = token_server(
        200,
        r#"{"access_token":"nuevo","token_type":"Bearer","expires_in":3600,"refresh_token":"r1","scope":"openid email"}"#,
    );
    s.wizard_oauth_with(Ok(fake_google(&url)), Some(browser_returning("code=abc")), Duration::from_secs(20));
    wait(&mut s, "inicio de sesión", |s| step(s) != Some(WizardStep::Working));
    assert_eq!(step(&s), Some(WizardStep::Done), "{:?}", s.wizard.as_ref().and_then(|w| w.message.clone()));
    assert!(tokens.0.lock().unwrap().iter().any(|id| id == "acct1-x"), "{:?}", tokens.0.lock().unwrap());
}

/// F8.1: Microsoft pide consentimiento del administrador → el asistente ofrece el enlace para TI;
/// el acceso condicional no ofrece contraseña de app (la política alcanza también a IMAP).
#[test]
fn microsoft_admin_consent_and_conditional_access() {
    let ms = || ProviderConfig::microsoft(ClientCredentials::new("cid", None), &Default::default()).unwrap();
    let run = |query: &'static str| {
        let dir = tempfile::tempdir().unwrap();
        let (mut s, _) = session(dir.path(), &[]);
        s.wizard_begin();
        s.wizard.as_mut().unwrap().email = "ana@outlook.com".into();
        s.wizard_apply_discovery(known_provider_discovery("ana@outlook.com").unwrap());
        s.wizard.as_mut().unwrap().oauth_ready = true;
        s.wizard_oauth_with(Ok(ms()), Some(browser_returning(query)), Duration::from_secs(20));
        wait(&mut s, "fallo del OAuth", |s| step(s) != Some(WizardStep::Working));
        let w = s.wizard.as_ref().unwrap();
        (w.oauth_issue.unwrap(), w.oauth_admin_link.clone())
    };
    let (issue, link) = run(
        "error=consent_required&error_description=AADSTS65001%3A%20The%20user%20or%20administrator%20has%20not%20consented",
    );
    assert_eq!(issue, OAuthIssue::AdminBlocked);
    let link = link.expect("enlace para TI");
    assert!(
        link.starts_with("https://login.microsoftonline.com/organizations/v2.0/adminconsent?client_id=cid"),
        "{link}"
    );

    let (issue, link) = run(
        "error=access_denied&error_description=AADSTS53003%3A%20Access%20has%20been%20blocked%20by%20Conditional%20Access",
    );
    assert_eq!(issue, OAuthIssue::ConditionalAccess);
    assert!(issue.offers_retry() && !issue.offers_app_password());
    assert!(link.is_none());
}

/// F8.1: el *client id* y el inquilino de la organización mandan sobre la compilación en el
/// inicio de sesión; lo que no sirve se rechaza sin tocar lo guardado.
#[test]
fn microsoft_org_settings_drive_the_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, _) = session(dir.path(), &[]);
    let id = "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0";
    s.set_microsoft_org(id, "Contoso.com").unwrap();
    let cfg = s.oauth_settings().microsoft().unwrap();
    assert_eq!(cfg.client.client_id, id);
    assert!(cfg.authorize_url.contains("/contoso.com/oauth2/v2.0/authorize"));
    assert!(cfg.admin_consent_url().unwrap().contains("/contoso.com/v2.0/adminconsent"));
    let err = s.set_microsoft_org("¿?", "contoso.com").unwrap_err();
    assert!(err.es.contains("Id. de aplicación"), "{}", err.es);
    assert_eq!(s.prefs.microsoft_org.tenant, "contoso.com");
    s.set_microsoft_org("", "").unwrap();
    assert!(s.prefs.microsoft_org.is_empty());
}

/// Exchange falso (F8.3): Autodiscover POX y EWS con Basic `ana@contoso.com:secreto`.
/// `ews` = Autodiscover da la URL de EWS; si no, responde un error de Autodiscover.
fn fake_exchange(ews: bool) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        use base64::Engine as _;
        let good = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("ana@contoso.com:secreto"));
        for c in l.incoming().take(40) {
            let Ok(mut c) = c else { continue };
            let mut r = BufReader::new(c.try_clone().unwrap());
            let (mut len, mut auth, mut first) = (0usize, String::new(), String::new());
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if first.is_empty() {
                    first = line.clone();
                }
                let lower = line.to_ascii_lowercase();
                if let Some(v) = lower.strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap_or(0);
                }
                if lower.starts_with("authorization:") {
                    auth = line["authorization:".len()..].trim().to_string();
                }
            }
            let mut body = vec![0u8; len];
            let _ = r.read_exact(&mut body);
            let (status, body) = if auth != good {
                (401, String::new())
            } else if first.contains("/autodiscover/autodiscover.xml") {
                if ews {
                    (
                        200,
                        format!(
                            r#"<?xml version="1.0"?><Autodiscover xmlns="http://schemas.microsoft.com/exchange/autodiscover/responseschema/2006"><Response xmlns="http://schemas.microsoft.com/exchange/autodiscover/outlook/responseschema/2006a"><Account><Action>settings</Action><Protocol><Type>EXPR</Type><EwsUrl>http://127.0.0.1:{port}/EWS/Exchange.asmx</EwsUrl></Protocol></Account></Response></Autodiscover>"#
                        ),
                    )
                } else {
                    (200, r#"<Autodiscover xmlns="a"><Response><Error><ErrorCode>500</ErrorCode><Message>The email address can't be found.</Message></Error></Response></Autodiscover>"#.to_string())
                }
            } else {
                (200, r#"<?xml version="1.0"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><m:SyncFolderHierarchyResponse xmlns:m="http://schemas.microsoft.com/exchange/services/2006/messages" xmlns:t="http://schemas.microsoft.com/exchange/services/2006/types"><m:ResponseMessages><m:SyncFolderHierarchyResponseMessage ResponseClass="Success"><m:ResponseCode>NoError</m:ResponseCode><m:SyncState>S1</m:SyncState><m:IncludesLastFolderInRange>true</m:IncludesLastFolderInRange><m:Changes/></m:SyncFolderHierarchyResponseMessage></m:ResponseMessages></m:SyncFolderHierarchyResponse></s:Body></s:Envelope>"#.to_string())
            };
            let extra = if status == 401 { "WWW-Authenticate: Basic realm=\"x\"\r\n" } else { "" };
            let _ = write!(
                c,
                "HTTP/1.1 {status} X\r\nContent-Type: text/xml\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    format!("http://127.0.0.1:{port}")
}

/// Lo que encontraría el descubrimiento de contoso.com: un Exchange sin la URL de EWS.
fn exchange_discovery(base: &str) -> iuredesk_autoconfig::Discovery {
    iuredesk_autoconfig::Discovery {
        email: "ana@contoso.com".into(),
        domain: "contoso.com".into(),
        kind: AccountKind::Exchange,
        candidates: Vec::new(),
        notes: Vec::new(),
        caldav: None,
        carddav: None,
        timed_out: false,
        exchange: Some(iuredesk_autoconfig::ExchangeHint {
            ews_url: None,
            autodiscover: vec![format!("{base}/autodiscover/autodiscover.xml")],
            ..Default::default()
        }),
    }
}

/// F8.3: «Exchange de tu empresa» con correo y contraseña: Autodiscover da la URL de EWS, se prueba
/// y se guarda la cuenta (Exchange, EWS de ida y vuelta, contraseña en el llavero). Contraseña
/// equivocada: se queda en la tarjeta y sugiere DOMINIO\usuario; Autodiscover sin EWS: al
/// formulario manual con Exchange ya elegido.
#[test]
fn exchange_of_your_company_with_autodiscover() {
    let base = fake_exchange(true);
    let dir = tempfile::tempdir().unwrap();
    let (mut s, secrets) = session(dir.path(), &[]);
    s.wizard_begin();
    s.wizard.as_mut().unwrap().email = "ana@contoso.com".into();
    s.wizard_apply_discovery(exchange_discovery(&base));
    assert_eq!(step(&s), Some(WizardStep::Provider));
    assert!(s.wizard.as_ref().unwrap().provider_name().contains("contoso.com"));
    assert!(!iuredesk_engine::onboarding::needs_manual(&exchange_discovery(&base)));

    s.wizard.as_mut().unwrap().password = "otra".into();
    s.wizard_test_and_save();
    wait(&mut s, "contraseña rechazada", |s| step(s) != Some(WizardStep::Working));
    let w = s.wizard.as_ref().unwrap();
    assert_eq!(w.step, WizardStep::Provider);
    assert!(format!("{:?}", w.message).contains("DOMINIO"), "{:?}", w.message);

    s.wizard.as_mut().unwrap().password = "secreto".into();
    s.wizard_test_and_save();
    wait(&mut s, "alta de Exchange", |s| step(s) != Some(WizardStep::Working));
    let w = s.wizard.as_ref().unwrap();
    assert_eq!(w.step, WizardStep::Done, "{:?}", w.message);
    let a = w.saved.clone().unwrap();
    assert_eq!(a.kind, AccountKind::Exchange);
    assert_eq!(a.incoming.protocol, Protocol::Ews);
    assert_eq!(a.incoming.host, format!("{base}/EWS/Exchange.asmx"));
    assert_eq!(a.outgoing.protocol, Protocol::Ews, "envía por el mismo servicio");
    assert_eq!(a.incoming.username, "ana@contoso.com");
    assert_eq!(secrets.get(&a.id, SecretPurpose::Incoming).unwrap().as_deref(), Some("secreto"));

    // Autodiscover sin EWS: formulario manual con Exchange.
    let base = fake_exchange(false);
    let dir = tempfile::tempdir().unwrap();
    let (mut s, _) = session(dir.path(), &[]);
    s.wizard_begin();
    s.wizard.as_mut().unwrap().email = "ana@contoso.com".into();
    s.wizard_apply_discovery(exchange_discovery(&base));
    s.wizard.as_mut().unwrap().password = "secreto".into();
    s.wizard_test_and_save();
    wait(&mut s, "Autodiscover sin EWS", |s| step(s) != Some(WizardStep::Working));
    let w = s.wizard.as_ref().unwrap();
    assert_eq!(w.step, WizardStep::Manual, "{:?}", w.message);
    assert!(format!("{:?}", w.message).contains("Configurar manualmente"), "{:?}", w.message);
    let m = w.manual.as_ref().unwrap();
    assert_eq!(m.incoming.protocol, Protocol::Ews);
    assert_eq!(m.incoming.host, "mail.contoso.com");
    assert_eq!(w.password, "secreto", "lo escrito se conserva");
}

/// Exchange local con autenticación moderna híbrida (F8.3): EWS solo acepta `Bearer at-hibrido`;
/// a lo demás, 401 con el desafío de Entra.
fn fake_hybrid_exchange() -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for c in l.incoming().take(20) {
            let Ok(mut c) = c else { continue };
            let mut r = BufReader::new(c.try_clone().unwrap());
            let (mut len, mut auth) = (0usize, String::new());
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                let lower = line.to_ascii_lowercase();
                if let Some(v) = lower.strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap_or(0);
                }
                if lower.starts_with("authorization:") {
                    auth = line["authorization:".len()..].trim().to_string();
                }
            }
            let mut body = vec![0u8; len];
            let _ = r.read_exact(&mut body);
            let (status, body) = if auth == "Bearer at-hibrido" {
                (200, r#"<?xml version="1.0"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><m:SyncFolderHierarchyResponse xmlns:m="http://schemas.microsoft.com/exchange/services/2006/messages" xmlns:t="http://schemas.microsoft.com/exchange/services/2006/types"><m:ResponseMessages><m:SyncFolderHierarchyResponseMessage ResponseClass="Success"><m:ResponseCode>NoError</m:ResponseCode><m:SyncState>S1</m:SyncState><m:IncludesLastFolderInRange>true</m:IncludesLastFolderInRange><m:Changes/></m:SyncFolderHierarchyResponseMessage></m:ResponseMessages></m:SyncFolderHierarchyResponse></s:Body></s:Envelope>"#.to_string())
            } else {
                (401, String::new())
            };
            let extra = if status == 401 {
                "WWW-Authenticate: Bearer client_id=\"00000002-0000-0ff1-ce00-000000000000\", authorization_uri=\"https://login.windows.net/common/oauth2/authorize\"\r\n"
            } else {
                ""
            };
            let _ = write!(
                c,
                "HTTP/1.1 {status} X\r\nContent-Type: text/xml\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    format!("http://127.0.0.1:{port}")
}

/// F8.3: un Exchange local híbrido que acepta la cuenta de Microsoft de la organización: el
/// asistente lo ofrece, pide el permiso para *ese* servidor, comprueba que EWS acepta el token y
/// guarda la cuenta con OAuth (el token de refresco en el llavero, ninguna contraseña). Si el
/// Exchange no acepta el token, se queda en la tarjeta diciendo qué pedirle a TI.
#[test]
fn exchange_hybrid_sign_in_with_the_organization() {
    let base = fake_hybrid_exchange();
    let ews = format!("{base}/EWS/Exchange.asmx");
    let discovery = |ews: &str| iuredesk_autoconfig::Discovery {
        email: "ana@contoso.com".into(),
        domain: "contoso.com".into(),
        kind: AccountKind::Exchange,
        candidates: Vec::new(),
        notes: Vec::new(),
        caldav: None,
        carddav: None,
        timed_out: false,
        exchange: Some(iuredesk_autoconfig::ExchangeHint {
            ews_url: Some(ews.to_string()),
            modern_auth: true,
            tenant: Some("contoso.onmicrosoft.com".into()),
            ..Default::default()
        }),
    };
    let ms = |token_url: &str| {
        ProviderConfig::custom(
            "microsoft",
            "Microsoft",
            "http://127.0.0.1:9/authorize",
            token_url,
            ClientCredentials::new("cid", None),
            &["openid"],
        )
    };
    let dir = tempfile::tempdir().unwrap();
    let (mut s, secrets) = session(dir.path(), &[]);
    s.wizard_begin();
    s.wizard.as_mut().unwrap().email = "ana@contoso.com".into();
    s.wizard_apply_discovery(discovery(&ews));
    assert_eq!(step(&s), Some(WizardStep::Provider));
    assert!(s.wizard_exchange_modern(), "se ofrece el inicio de sesión de la organización");

    let seen = Arc::new(std::sync::Mutex::new(String::new()));
    let (seen2, browser) = (Arc::clone(&seen), browser_returning("code=abc"));
    let open: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |u: &str| {
        *seen2.lock().unwrap() = u.to_string();
        browser(u)
    });
    let ok = token_server(
        200,
        r#"{"access_token":"at-hibrido","token_type":"Bearer","expires_in":3600,"refresh_token":"rt-hibrido","scope":"EWS.AccessAsUser.All"}"#,
    );
    s.wizard_exchange_oauth_with(Ok(ms(&ok)), Some(open), Duration::from_secs(20));
    wait(&mut s, "alta híbrida", |s| step(s) != Some(WizardStep::Working));
    let w = s.wizard.as_ref().unwrap();
    assert_eq!(w.step, WizardStep::Done, "{:?}", w.message);
    let scope = query_param(&seen.lock().unwrap(), "scope");
    assert!(scope.contains(&format!("{base}/EWS.AccessAsUser.All")), "pide el recurso del servidor: {scope}");
    let a = w.saved.clone().unwrap();
    assert_eq!((a.kind, a.incoming.protocol), (AccountKind::Exchange, Protocol::Ews));
    assert_eq!(a.incoming.host, ews);
    assert!(matches!(a.incoming.auth, AuthMethod::OAuth2 { provider: OAuthProvider::Microsoft }));
    assert_eq!(secrets.get(&a.id, SecretPurpose::OAuthRefresh).unwrap().as_deref(), Some("rt-hibrido"));
    assert!(secrets.get(&a.id, SecretPurpose::Incoming).unwrap().is_none(), "sin contraseña");

    // El Exchange no acepta el token: de vuelta en la tarjeta, con qué pedirle a TI.
    let dir = tempfile::tempdir().unwrap();
    let (mut s, _) = session(dir.path(), &[]);
    s.wizard_begin();
    s.wizard.as_mut().unwrap().email = "ana@contoso.com".into();
    s.wizard_apply_discovery(discovery(&ews));
    let wrong = token_server(
        200,
        r#"{"access_token":"otro","token_type":"Bearer","expires_in":3600,"refresh_token":"rt","scope":"x"}"#,
    );
    s.wizard_exchange_oauth_with(Ok(ms(&wrong)), Some(browser_returning("code=abc")), Duration::from_secs(20));
    wait(&mut s, "token rechazado", |s| step(s) != Some(WizardStep::Working));
    let w = s.wizard.as_ref().unwrap();
    assert_eq!(w.step, WizardStep::Provider, "{:?}", w.message);
    assert!(format!("{:?}", w.message).contains("autenticación moderna"), "{:?}", w.message);
}
