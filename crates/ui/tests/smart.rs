//! P.7 con egui_kittest: carpetas inteligentes (búsquedas guardadas) en el panel de Correo.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use egui::accesskit::Role;
use egui::{Key, vec2};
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

fn app(dir: &std::path::Path) -> DeskApp {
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
        sample: true,
        sync: None,
        transport: Some(Arc::new(OfflineTransport)),
    })
    .unwrap();
    s.prefs.theme = ThemePref::Light;
    let mut app = DeskApp::new(s, Options { system_fonts: false, no_theme_watch: true, ..Default::default() });
    app.dismiss_reminders();
    app
}

/// UX-12: Notas solo se muestra con IureEditor; sin él (los equipos de CI no lo tienen) el módulo
/// vuelve a «Hoy». Las pruebas de Notas fingen que está instalado.
#[allow(dead_code)]
fn with_editor(a: &mut DeskApp) {
    a.set_suite(
        iuredesk_engine::iuredesk_integrations::Suite::empty()
            .with_app(iuredesk_engine::iuredesk_integrations::SisterApp::Editor, "/opt/iureditor/iureditor"),
    );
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

/// P.7: con una búsqueda en curso, «Guardar como carpeta inteligente» pide el nombre y la carpeta
/// sale en el panel, abierta, con el resultado de la búsqueda.
#[test]
fn a_search_is_saved_as_a_smart_folder_from_the_list() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut a = app(dir.path());
    a.session.set_search("tiene:adjunto");
    let mut h = harness(a);
    settle(&mut h);
    let found = h.state().session.rows().len();
    assert!(found > 0, "el ejemplo tiene correos con adjuntos");
    assert!(!has(&h, "CARPETAS INTELIGENTES"), "sin carpetas inteligentes no hay sección");
    h.query_all_by_label_contains("Guardar como carpeta inteligente").next().unwrap().click();
    settle(&mut h);
    assert!(has(&h, "Búsqueda:"), "el diálogo dice qué se guarda");
    h.get_by_role_and_label(Role::TextInput, "Nombre de la carpeta").focus();
    h.event(egui::Event::Text("Con adjuntos".into()));
    h.key_press(Key::Enter);
    settle(&mut h);
    let smart = h.state().session.smart_folders().to_vec();
    assert_eq!(smart.len(), 1, "{smart:?}");
    assert_eq!(smart.first().map(|s| s.name.as_str()), Some("Con adjuntos"));
    assert!(has(&h, "CARPETAS INTELIGENTES"));
    assert_eq!(h.state().session.folder_title(), "Con adjuntos");
    assert_eq!(h.state().session.rows().len(), found, "la misma búsqueda");
    for _ in 0..20 {
        settle(&mut h);
    }
    if let Some(d) = std::env::var_os("IUREDESK_SHOT_DIR") {
        h.render().unwrap().save(std::path::Path::new(&d).join("smart-folder.png")).unwrap();
    }
    // Vuelve a la entrada y reabre la carpeta inteligente desde el panel.
    h.state_mut().session.select_folder(iuredesk_engine::FolderSel::default());
    settle(&mut h);
    h.query_all_by_label_contains("Con adjuntos").next().unwrap().click();
    settle(&mut h);
    assert_eq!(h.state().session.folder_title(), "Con adjuntos");
}
