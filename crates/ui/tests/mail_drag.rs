//! P.8 con egui_kittest: arrastrar correos de la lista al riel (Tareas, Calendario) y a una carpeta.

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

fn press(h: &mut Harness<'_, DeskApp>, pos: egui::Pos2, pressed: bool) {
    h.event(egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(2);
}

/// Arrastra de `from` a `to` en pasos, como una mano; `shot` toma la captura antes de soltar.
fn drag(h: &mut Harness<'_, DeskApp>, from: egui::Pos2, to: egui::Pos2, shot: Option<&str>) {
    h.hover_at(from);
    h.run_steps(2);
    press(h, from, true);
    for k in 1..=12 {
        let t = k as f32 / 12.0;
        h.hover_at(from + (to - from) * t);
        h.run_steps(2);
    }
    if let (Some(name), Some(d)) = (shot, std::env::var_os("IUREDESK_SHOT_DIR")) {
        h.render().unwrap().save(std::path::Path::new(&d).join(name)).unwrap();
    }
    press(h, to, false);
    settle(h);
}

/// El botón del riel con ese nombre (el riel es la franja de la izquierda).
fn rail(h: &Harness<'_, DeskApp>, label: &str) -> egui::Pos2 {
    h.query_all_by_label_contains(label)
        .map(|n| n.rect())
        .find(|r| r.right() < 70.0)
        .map(|r| r.center())
        .unwrap_or_else(|| panic!("no está «{label}» en el riel"))
}

fn first_row(h: &Harness<'_, DeskApp>) -> egui::Pos2 {
    let body = h.query_all_by_label_contains("Mensajes de").next().unwrap().rect();
    egui::pos2(body.left() + 120.0, body.top() + 20.0)
}

/// P.8: soltar un correo sobre Tareas crea la tarea (con deshacer); sobre Calendario abre la cita.
#[test]
fn dropping_an_email_on_the_rail_creates_a_task_or_an_appointment() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(app(dir.path()));
    settle(&mut h);
    let list = h.state().session.task_lists().first().map(|l| l.id).expect("el ejemplo trae listas");
    let before = h.state().session.tasks(list).len();
    let first = h.state().session.rows().first().map(|r| r.id).unwrap();
    let subject = h.state_mut().session.envelope(first).map(|e| e.subject.clone()).unwrap();

    let (from, to) = (first_row(&h), rail(&h, "Tareas"));
    drag(&mut h, from, to, Some("mail-drag-task.png"));
    let tasks = h.state().session.tasks(list);
    assert_eq!(tasks.len(), before + 1, "se creó una tarea");
    assert!(tasks.iter().any(|t| t.summary == subject), "con el asunto «{subject}»");
    assert_eq!(h.state().session.module, iuredesk_engine::Module::Mail, "se queda en el correo");
    assert!(!egui::DragAndDrop::has_any_payload(&h.ctx), "el arrastre terminó");

    // Soltar en un lugar que no es destino no hace nada.
    let (from, nowhere) = (first_row(&h), egui::pos2(900.0, 500.0));
    drag(&mut h, from, nowhere, None);
    assert_eq!(h.state().session.tasks(list).len(), before + 1);

    // Calendario abre el formulario de la cita con el asunto.
    let (from, to) = (first_row(&h), rail(&h, "Calendario"));
    drag(&mut h, from, to, None);
    for _ in 0..5 {
        settle(&mut h);
    }
    assert!(
        h.query_all_by_role(Role::TextInput).any(|n| n.value().is_some_and(|v| v == subject)),
        "el formulario de la cita trae el asunto"
    );

    h.state_mut().session.select_folder(iuredesk_engine::FolderSel::default());
    for _ in 0..3 {
        settle(&mut h);
    }
    h.query_all_by_label("Cancelar").next().expect("botón Cancelar del formulario").click();
    for _ in 0..3 {
        settle(&mut h);
    }
    assert!(!h.query_all_by_role(Role::TextInput).any(|n| n.value().is_some_and(|v| v == subject)), "se cerró");

    // Una carpeta del panel: el correo se mueve ahí.
    let moved = h.state().session.rows().first().map(|r| r.id).unwrap();
    let clientes = h
        .query_all_by_label_contains("Clientes")
        .map(|n| n.rect())
        .find(|r| r.left() > 60.0 && r.right() < 300.0)
        .map(|r| r.center())
        .expect("carpeta Clientes en el panel");
    let from = first_row(&h);
    drag(&mut h, from, clientes, Some("mail-drag-folder.png"));
    let folder = h.state_mut().session.envelope(moved).map(|e| e.folder).unwrap();
    let name = h.state().session.folder(folder).map(|f| f.name.clone()).unwrap_or_default();
    assert_eq!(name, "Clientes");
}
