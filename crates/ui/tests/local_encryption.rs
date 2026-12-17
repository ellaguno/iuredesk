//! P.9 con egui_kittest: «Cifrar los datos de este equipo» en Ajustes → Privacidad.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use egui::accesskit::Role;
use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use iuredesk_accounts::MemoryStore;
use iuredesk_engine::{OfflineTransport, Session, SessionConfig, ThemePref, Zone};
use iuredesk_store::{Store, sample};
use iuredesk_ui::{DeskApp, Options};

static GPU: Mutex<()> = Mutex::new(());

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 21, 11, 20, 0).unwrap()
}

fn app(dir: &std::path::Path, sample_mode: bool) -> DeskApp {
    iuredesk_ui::iurefficient_ui::lang::set_lang(iuredesk_ui::iurefficient_ui::lang::Lang::Es);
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
        sample: sample_mode,
        sync: None,
        transport: Some(Arc::new(OfflineTransport)),
    })
    .unwrap();
    s.prefs.theme = ThemePref::Light;
    let mut app = DeskApp::new(s, Options { system_fonts: false, no_theme_watch: true, ..Default::default() });
    app.dismiss_reminders();
    app
}

fn harness(app: DeskApp) -> Harness<'static, DeskApp> {
    Harness::builder().with_size(vec2(1440.0, 900.0)).build_ui_state(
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

fn settle(h: &mut Harness<'_, DeskApp>) {
    let start = Instant::now();
    let mut quiet = 0;
    while start.elapsed() < Duration::from_secs(60) {
        h.run_steps(1);
        if h.state().is_settled() {
            quiet += 1;
            if quiet > 4 {
                break;
            }
        } else {
            quiet = 0;
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    h.run_steps(2);
}

fn has(h: &Harness<'_, DeskApp>, text: &str) -> bool {
    h.query_all_by_label_contains(text).next().is_some()
}

fn open_privacy(h: &mut Harness<'_, DeskApp>) {
    h.get_by_label("Ajustes").click();
    settle(h);
    h.query_all_by_label("Privacidad").last().unwrap().click();
    settle(h);
}

/// P.9: el interruptor guarda la preferencia y dice que se aplica al volver a abrir; quitarlo
/// antes de reiniciar deja todo como estaba.
#[test]
fn encrypt_toggle_is_saved_and_applied_on_next_start() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(app(dir.path(), false));
    settle(&mut h);
    open_privacy(&mut h);
    assert!(has(&h, "DATOS DE ESTE EQUIPO"));
    assert!(has(&h, "Sin cifrar."));
    assert!(h.state().session.is_enabled("app.encrypt_data"));
    h.get_by_role_and_label(Role::CheckBox, "Cifrar los datos de este equipo").click();
    settle(&mut h);
    assert!(h.state().session.prefs.encrypt_store);
    assert!(has(&h, "Se cifrarán la próxima vez que abras IureDesk."));
    assert!(!h.state().session.is_enabled("app.encrypt_data"));
    assert!(h.state().session.is_enabled("app.decrypt_data"));
    if let Some(d) = std::env::var_os("IUREDESK_SHOT_DIR") {
        h.render().unwrap().save(std::path::Path::new(&d).join("local-encryption.png")).unwrap();
    }
    h.get_by_role_and_label(Role::CheckBox, "Cifrar los datos de este equipo").click();
    settle(&mut h);
    assert!(!h.state().session.prefs.encrypt_store);
    assert!(has(&h, "Sin cifrar."));
}

/// El buzón de ejemplo nunca se cifra: el interruptor está apagado y los comandos, desactivados.
#[test]
fn sample_mailbox_cannot_be_encrypted() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(app(dir.path(), true));
    settle(&mut h);
    open_privacy(&mut h);
    assert!(!h.state().session.is_enabled("app.encrypt_data"));
    h.get_by_role_and_label(Role::CheckBox, "Cifrar los datos de este equipo").click();
    settle(&mut h);
    assert!(!h.state().session.prefs.encrypt_store);
}
