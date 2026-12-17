//! P.10 con egui_kittest: calendarios lado a lado en la vista de día.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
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

/// Cada calendario visible tiene su franja con su nombre, y cada evento sale en la de su
/// calendario.
#[test]
fn day_view_shows_one_lane_per_calendar() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut a = app(dir.path());
    a.session.set_cal_view(iuredesk_engine::calendar::nav::CalView::Month);
    let mut h = harness(a);
    let ctx = h.ctx.clone();
    h.state_mut().run(&ctx, "nav.calendar");
    settle(&mut h);
    h.query_all_by_label("Lado a lado").next().unwrap().click();
    settle(&mut h);
    assert_eq!(h.state().session.cal_view(), iuredesk_engine::calendar::nav::CalView::Day);
    let cals = h.state().session.side_by_side_calendars();
    assert_eq!(cals.len(), 3);
    // La cabecera de cada franja (la que está a la derecha de la barra lateral), en orden.
    let lane = |h: &Harness<'_, DeskApp>, name: &str| {
        h.query_all_by_label(name)
            .map(|n| n.rect())
            .filter(|r| r.left() > 320.0)
            .min_by(|a, b| a.top().total_cmp(&b.top()))
    };
    let lanes: Vec<egui::Rect> = cals.iter().map(|c| lane(&h, &c.name).expect("franja")).collect();
    for w in lanes.windows(2) {
        assert!(w[0].right() <= w[1].left() + 1.0, "{w:?}");
    }
    // Los eventos del día, cada uno bajo la franja de su calendario.
    let day = h.state().session.cal_anchor();
    let zone = h.state().session.zone();
    let from = zone.day_start(day);
    let to = zone.day_start(day + chrono::Duration::days(1));
    let occ = h.state_mut().session.visible_occurrences(from, to);
    let mut checked = 0;
    for o in occ.iter().filter(|o| !o.all_day) {
        let label = format!("{} {}", o.summary, zone.local(o.start).format("%H:%M"));
        let Some(n) = h.query_all_by_label(&label).next() else { continue };
        let r = n.rect();
        let Some(i) = cals.iter().position(|c| c.id == o.calendar) else { continue };
        let lane_r = lanes[i];
        assert!(
            r.left() >= lane_r.left() - 4.0 && r.right() <= lane_r.right() + 4.0,
            "{label}: {r:?} fuera de {lane_r:?}"
        );
        checked += 1;
    }
    assert!(checked > 0, "el ejemplo tiene eventos ese día");
    if let Some(d) = std::env::var_os("IUREDESK_SHOT_DIR") {
        h.render().unwrap().save(std::path::Path::new(&d).join("side-by-side.png")).unwrap();
    }
    // Apagarlo vuelve a la rejilla de una sola columna.
    h.query_all_by_label("Lado a lado").next().unwrap().click();
    settle(&mut h);
    assert!(lane(&h, "Trabajo").is_none(), "sin franjas");
}
