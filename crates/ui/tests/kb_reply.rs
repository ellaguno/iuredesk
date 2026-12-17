//! P.17: contestar un correo con la base de conocimiento de tickets de Iurefficient (buzón de
//! ejemplo, sin red): «Sugerir respuesta» en el panel muestra soluciones de tickets parecidos y
//! respuestas predefinidas; «Usar en la respuesta» abre la respuesta con el texto, sin enviar.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use iuredesk_accounts::MemoryStore;
use iuredesk_engine::{Module, OfflineTransport, Session, SessionConfig, ThemePref, Zone};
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

/// El primer mensaje con panel de Iurefficient (de ejemplo).
fn open_with_panel(h: &mut Harness<'_, DeskApp>) -> iuredesk_model::MessageId {
    h.state_mut().session.module = Module::Mail;
    settle(h);
    let id = h.state().session.rows().iter().map(|r| r.id).next().unwrap();
    h.state_mut().session.request_focus(id);
    settle(h);
    assert_eq!(h.state().session.focused(), Some(id));
    id
}

#[test]
fn suggested_replies_go_into_the_reply_without_sending() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(app(dir.path()));
    let id = open_with_panel(&mut h);
    assert_eq!(h.state().composer_count(), 0);

    h.get_by_label("Sugerir respuesta").click();
    settle(&mut h);
    assert!(h.query_by_label("Respuestas sugeridas").is_some(), "la tarjeta aparece en el panel");
    assert!(h.query_by_label_contains("82 % parecido").is_some());
    assert!(h.query_by_label("Sugerir respuesta").is_none(), "el botón se va mientras se ve la tarjeta");

    h.get_by_label("Usar en la respuesta la solución de TK-1042").click();
    settle(&mut h);
    assert_eq!(h.state().composer_count(), 1, "la respuesta queda en el redactor");
    let body = h.state().composer_body().unwrap_or_default();
    assert!(body.starts_with("Gracias por escribirnos."), "{body}");
    assert!(body.contains("correo no deseado"), "los dos párrafos: {body}");
    assert!(!h.state().composer_to().is_empty(), "va al remitente");
    assert!(!matches!(h.state().session.outbox_pending(), Some(Ok(n)) if n > 0), "nada se envió");
    let _ = id;
}

#[test]
fn saved_replies_and_the_command_from_the_palette() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(app(dir.path()));
    let id = open_with_panel(&mut h);
    // Por id de comando (paleta, atajos, CLI): pide las respuestas y muestra el panel.
    h.state_mut().session.prefs.context_collapsed = true;
    let ctx = h.ctx.clone();
    h.state_mut().run(&ctx, "iure.kb_reply");
    settle(&mut h);
    assert!(!h.state().session.prefs.context_collapsed, "el panel se despliega");
    assert!(h.state().session.iure_kb_state(id).is_some());
    h.get_by_label("Usar en la respuesta la respuesta predefinida Pedir más datos").click();
    settle(&mut h);
    let body = h.state().composer_body().unwrap_or_default();
    assert!(body.starts_with("Para ayudarle mejor"), "{body}");
    // Cerrar la tarjeta devuelve el botón.
    h.get_by_label("Cerrar respuestas sugeridas").click();
    settle(&mut h);
    assert!(h.state().session.iure_kb_state(id).is_none());
}
