//! P.11 con egui_kittest: revisar y fusionar contactos duplicados desde Contactos.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use iuredesk_accounts::MemoryStore;
use iuredesk_engine::{OfflineTransport, Session, SessionConfig, ThemePref, Zone};
use iuredesk_model::{Contact, Labeled};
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

fn add(app: &mut DeskApp, name: &str, email: &str, phone: &str) {
    let c = Contact {
        full_name: name.into(),
        emails: if email.is_empty() { vec![] } else { vec![Labeled::new("work", email)] },
        phones: if phone.is_empty() { vec![] } else { vec![Labeled::new("cell", phone)] },
        ..Default::default()
    };
    app.session.save_contact_edit(c).unwrap();
}

/// El aviso de la lista abre la revisión; «Fusionar» deja uno; «No son duplicados» lo quita de la
/// lista; sin grupos, la ventana lo dice.
#[test]
fn review_and_merge_duplicates() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut a = app(dir.path());
    add(&mut a, "Rocío Barragán", "rocio@despacho.mx", "");
    add(&mut a, "Rocio Barragan", "", "+52 55 4000 1234");
    add(&mut a, "R. Barragán", "ROCIO@despacho.mx", "55 4000 1234");
    add(&mut a, "Tomás Ibarra", "tomas@uno.mx", "");
    add(&mut a, "Tomas Ibarra", "tomas@dos.mx", "");
    let base = a.session.contact_duplicates().len();
    assert!(base >= 2);
    let before = a.session.contacts().len();
    let mut h = harness(a);
    let ctx = h.ctx.clone();
    h.state_mut().run(&ctx, "nav.contacts");
    settle(&mut h);
    let link = format!("{base} posibles duplicados · Revisar");
    h.get_by_label(&link).click();
    settle(&mut h);
    assert!(h.state().duplicates_open());
    if let Some(d) = std::env::var_os("IUREDESK_SHOT_DIR") {
        h.render().unwrap().save(std::path::Path::new(&d).join("contact-duplicates.png")).unwrap();
    }
    // El primer grupo con «Fusionar (3)» es el de Rocío.
    h.get_by_label("Fusionar (3)").click();
    settle(&mut h);
    assert_eq!(h.state_mut().session.contacts().len(), before - 2);
    assert_eq!(h.state_mut().session.contact_duplicates().len(), base - 1);
    // «No son duplicados» con los dos Tomás (y los del ejemplo, si los hubiera).
    for _ in 0..10 {
        let Some(n) = h.query_all_by_label("No son duplicados").next() else { break };
        n.click();
        settle(&mut h);
    }
    assert!(h.state_mut().session.contact_duplicates().is_empty());
    assert_eq!(h.state_mut().session.contacts().len(), before - 2, "descartar no borra");
    assert!(h.query_by_label_contains("Sin duplicados").is_some());
    h.query_all_by_label("Cerrar").next().unwrap().click();
    settle(&mut h);
    assert!(!h.state().duplicates_open());
    assert!(h.query_by_label_contains("posibles duplicados").is_none());
}
