//! P.13 con egui_kittest: la nota «Ideas para el despacho» del ejemplo no se revuelve cuando egui
//! rehace el atlas de glifos (el editor de notas guarda sus galleys entre cuadros).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use egui::vec2;
use egui_kittest::Harness;
use iuredesk_accounts::MemoryStore;
use iuredesk_engine::{Module, OfflineTransport, Session, SessionConfig, ThemePref, Zone};
use iuredesk_store::{Store, sample};
use iuredesk_ui::{DeskApp, Options};

static GPU: Mutex<()> = Mutex::new(());
/// Si está puesto, el cuadro llena el atlas de glifos antes de pintar la app.
static FILL: AtomicBool = AtomicBool::new(false);

fn app(dir: &std::path::Path) -> DeskApp {
    let now = Utc.with_ymd_and_hms(2026, 10, 21, 11, 20, 0).unwrap();
    let st = Store::open(dir).unwrap();
    sample::populate(&st, sample::DEFAULT_SEED, now).unwrap();
    drop(st);
    iuredesk_ui::iurefficient_ui::lang::set_lang(iuredesk_ui::iurefficient_ui::lang::Lang::Es);
    iuredesk_engine::lang::set_lang(iuredesk_engine::lang::Lang::Es);
    let mut s = Session::new(SessionConfig {
        store: Arc::new(Store::open(dir).unwrap()),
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
    let mut app = DeskApp::new(s, Options { system_fonts: false, no_theme_watch: true, ..Default::default() });
    app.dismiss_reminders();
    app.set_suite(
        iuredesk_engine::iuredesk_integrations::Suite::empty()
            .with_app(iuredesk_engine::iuredesk_integrations::SisterApp::Editor, "/opt/iureditor/iureditor"),
    );
    app.session.module = Module::Notes;
    app
}

fn harness(app: DeskApp) -> Harness<'static, DeskApp> {
    Harness::builder().with_size(vec2(1280.0, 800.0)).build_ui_state(
        |ui, app: &mut DeskApp| {
            if FILL.swap(false, Ordering::SeqCst) {
                // Muchos glifos a muchos tamaños, como tras usar el zoom un rato.
                let mut size = 8.0f32;
                while ui.ctx().fonts(|f| f.font_atlas_fill_ratio()) < 0.85 && size < 2000.0 {
                    let _ = ui.painter().layout_no_wrap(
                        "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789áéíóúñ".into(),
                        egui::FontId::proportional(size),
                        egui::Color32::WHITE,
                    );
                    size += 1.0;
                }
            }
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

/// Píxeles distintos entre dos capturas del mismo tamaño.
fn diff(a: &image::RgbaImage, b: &image::RgbaImage) -> usize {
    a.pixels().zip(b.pixels()).filter(|(x, y)| x != y).count()
}

#[test]
fn note_text_survives_a_font_atlas_rebuild() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(app(dir.path()));
    settle(&mut h);
    let before = h.render().unwrap();
    FILL.store(true, Ordering::SeqCst);
    h.run_steps(1); // llena el atlas
    settle(&mut h); // el siguiente cuadro empieza con el atlas nuevo
    let after = h.render().unwrap();
    if let Ok(d) = std::env::var("IUREDESK_SHOT_DIR") {
        before.save(std::path::Path::new(&d).join("note-before.png")).unwrap();
        after.save(std::path::Path::new(&d).join("note-after.png")).unwrap();
    }
    assert_eq!(before.dimensions(), after.dimensions());
    let n = diff(&before, &after);
    assert!(n == 0, "la nota cambió tras rehacer el atlas: {n} píxeles distintos");
}
