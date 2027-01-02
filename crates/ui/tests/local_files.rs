//! S1.39 con egui_kittest: «Archivos en este equipo» junto a un correo, con un IureFiles de mentira
//! que contesta en su socket.
#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use egui::{accesskit::Role, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use iuredesk_accounts::MemoryStore;
use iuredesk_engine::iuredesk_integrations::{SisterApp, Suite};
use iuredesk_engine::{OfflineTransport, Session, SessionConfig, ThemePref, Zone};
use iuredesk_store::{Store, sample};
use iuredesk_ui::{DeskApp, Options};
use serde_json::{Value, json};

static GPU: Mutex<()> = Mutex::new(());

fn app(dir: &Path, suite: Suite) -> DeskApp {
    iuredesk_ui::iurefficient_ui::lang::set_lang(iuredesk_ui::iurefficient_ui::lang::Lang::Es);
    iuredesk_engine::lang::set_lang(iuredesk_engine::lang::Lang::Es);
    let store = Store::open(dir).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 10, 21, 11, 20, 0).unwrap();
    sample::populate(&store, sample::DEFAULT_SEED, now).unwrap();
    let mut s = Session::new(SessionConfig {
        store: Arc::new(store),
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
    s.prefs.theme = ThemePref::Light;
    let mut a = DeskApp::new(s, Options { system_fonts: false, no_theme_watch: true, ..Default::default() });
    a.dismiss_reminders();
    a.set_suite(suite);
    a
}

fn harness(app: DeskApp) -> Harness<'static, DeskApp> {
    Harness::builder().with_size(vec2(1440.0, 1300.0)).build_ui_state(
        |ui, app: &mut DeskApp| {
            let full = ui.ctx().content_rect();
            ui.scope_builder(egui::UiBuilder::new().max_rect(full), |ui| {
                ui.set_clip_rect(full);
                app.ui(ui);
            });
        },
        app,
    )
}

fn until(h: &mut Harness<'_, DeskApp>, what: &str, f: impl Fn(&Harness<'_, DeskApp>) -> bool) {
    let start = Instant::now();
    while !f(h) {
        assert!(start.elapsed() < Duration::from_secs(20), "esperando {what}");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Abre el primer correo y devuelve de quién es y el primero de otra persona.
fn open_first(h: &mut Harness<'_, DeskApp>) -> (String, iuredesk_model::MessageId) {
    h.state_mut().session.module = iuredesk_engine::Module::Mail;
    until(h, "la lista", |h| !h.state().session.rows().is_empty());
    let ids: Vec<_> = h.state().session.rows().iter().map(|r| r.id).collect();
    let who = |h: &mut Harness<'_, DeskApp>, id| h.state_mut().session.counterpart(id).unwrap().addr.to_lowercase();
    let first = who(h, ids[0]);
    let other = ids.iter().copied().find(|id| who(h, *id) != first).unwrap();
    h.state_mut().session.request_focus(ids[0]);
    (first, other)
}

/// Contesta con `files` a quien pregunte por `mail`, y nada a los demás; guarda lo preguntado.
fn fake(dir: &Path, mail: Arc<Mutex<String>>, files: Value) -> Arc<Mutex<Vec<Value>>> {
    let l = UnixListener::bind(dir.join("puente.sock")).unwrap();
    std::fs::write(dir.join("puente.json"), r#"{"en":"x","clave":"abc"}"#).unwrap();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&asked);
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let mut line = String::new();
            BufReader::new(&s).read_line(&mut line).unwrap();
            let v: Value = serde_json::from_str(&line).unwrap();
            let mine = v["args"]["correos"][0] == json!(*mail.lock().unwrap());
            let none = json!([]);
            let _ = writeln!(&s, "{}", json!({"bien": {"grupos": if mine { &files } else { &none }}}));
            log.lock().unwrap().push(v);
        }
    });
    asked
}

const TITLE: &str = "Archivos en este equipo";

#[test]
fn files_of_the_person_open_and_attach() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let (dir, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let at = |n: &str| home.path().join(n);
    let row = |n: &str| json!({"ruta": at(n), "nombre": n, "carpeta": "Acme", "modificado": 1_790_000_000_000_i64, "bytes": 2048});
    std::fs::write(at("contrato.pdf"), b"%PDF").unwrap();
    std::fs::write(at("instalar.exe"), b"MZ").unwrap();
    let rows = json!([row("contrato.pdf"), row("instalar.exe"), row("movido.pdf")]);
    let mail = Arc::new(Mutex::new(String::new()));
    let group = json!([{"id": 7, "tipo": "cliente", "nombre": "Acme, S.A.", "total": 31, "archivos": rows}]);
    let asked = fake(home.path(), Arc::clone(&mail), group);
    iuredesk_ui::capture_opened_urls();
    let mut h = harness(app(dir.path(), Suite::empty().with_files_dir(home.path())));
    let (who, other) = open_first(&mut h);
    *mail.lock().unwrap() = who;
    until(&mut h, "los archivos", |h| h.query_by_role_and_label(Role::Button, "contrato.pdf").is_some());
    assert!(h.query_by_label(TITLE).is_some() && h.query_by_label("Acme, S.A.").is_some());
    // Los renglones no ensanchan el panel.
    let left = |h: &Harness<'_, DeskApp>| h.get_by_label(TITLE).rect().left();
    let before = left(&h);
    h.run_steps(20);
    assert_eq!(left(&h), before);

    h.get_by_role_and_label(Role::Button, "contrato.pdf").click();
    h.run_steps(2);
    // Un programa no se abre, se muestra en su carpeta; y de lo que ya no está, se avisa.
    h.get_by_role_and_label(Role::Button, "instalar.exe").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "movido.pdf").click();
    h.run_steps(2);
    let open = iuredesk_ui::opened_urls();
    let want = [format!("open:{}", at("contrato.pdf").display()), format!("reveal:{}", at("instalar.exe").display())];
    assert_eq!(open, want);
    assert!(h.query_all_by_label_contains("ya no está ahí").count() > 0);

    h.get_by_label("Ver los 31 en IureFiles").click();
    until(&mut h, "que lo pida", |_| asked.lock().unwrap().iter().any(|a| a["herramienta"] == "mostrar"));
    assert_eq!(asked.lock().unwrap().iter().find(|a| a["herramienta"] == "mostrar").unwrap()["args"]["id"], 7);

    assert_eq!(h.state().composer_count(), 0);
    h.get_by_label("Adjuntar a la respuesta: contrato.pdf").click();
    h.run_steps(4);
    assert_eq!(h.state().composer_count(), 1);
    assert!(!h.state().composer_to().is_empty(), "es una respuesta");
    assert_eq!(h.state().composer_attachments(0), ["contrato.pdf"]);

    // Con el correo de otra persona, ni un cuadro con los archivos de la primera.
    h.state_mut().session.request_focus(other);
    until(&mut h, "el otro correo", |h| h.state().session.focused() == Some(other));
    h.run_steps(1);
    assert!(h.query_by_label("Acme, S.A.").is_none());
}

#[test]
fn files_of_a_contact() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let (dir, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let file = home.path().join("plano.dxf");
    std::fs::write(&file, b"0").unwrap();
    let mail = Arc::new(Mutex::new(String::new()));
    let rows = json!([{"ruta": file, "nombre": "plano.dxf"}]);
    fake(home.path(), Arc::clone(&mail), json!([{"id": 3, "nombre": "Obra", "total": 1, "archivos": rows}]));
    let mut h = harness(app(dir.path(), Suite::empty().with_files_dir(home.path())));
    let c = h.state_mut().session.contacts().iter().find(|c| !c.emails.is_empty()).unwrap().clone();
    *mail.lock().unwrap() = c.emails[0].value.to_lowercase();
    h.state_mut().session.module = iuredesk_engine::Module::Contacts;
    h.state_mut().session.set_contact_selection(vec![c.id]);
    until(&mut h, "sus archivos", |h| h.query_by_label(TITLE).is_some());
    // El clip le escribe un correo nuevo.
    h.get_by_label("Enviar por correo: plano.dxf").click();
    h.run_steps(4);
    assert_eq!(h.state().composer_to(), [c.emails[0].value.clone()]);
    assert_eq!(h.state().composer_attachments(0), ["plano.dxf"]);
}

#[test]
fn closed_or_absent_iurefiles() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let (dir, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    // Sin IureFiles no se ofrece nada.
    let mut h = harness(app(dir.path(), Suite::empty().with_files_dir(home.path())));
    open_first(&mut h);
    until(&mut h, "el panel", |h| h.query_by_label("Contexto").is_some());
    for _ in 0..10 {
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(h.query_by_label(TITLE).is_none());
    drop(h);
    // Cerrado, se ofrece abrirlo; y se puede pedir que no salga.
    let dir = tempfile::tempdir().unwrap();
    let suite = Suite::empty().with_files_dir(home.path()).with_app(SisterApp::Files, "/opt/iurefiles/iurefiles");
    let mut h = harness(app(dir.path(), suite));
    open_first(&mut h);
    until(&mut h, "la oferta", |h| h.query_by_label("Abrir IureFiles").is_some());
    h.get_by_label("No mostrar esto").click();
    until(&mut h, "que se quite", |h| h.query_by_label(TITLE).is_none());
    assert!(!h.state().session.prefs.local_files);
}
