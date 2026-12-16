//! P.3 con egui_kittest: las notas de Apple (carpeta «Notes» de una cuenta IMAP) en Notas.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use iuredesk_accounts::MemoryStore;
use iuredesk_engine::{Module, OfflineTransport, Session, SessionConfig, ThemePref, Zone};
use iuredesk_model::{AccountId, Folder, FolderRole, MessageEnvelope};
use iuredesk_store::{Store, sample};
use iuredesk_ui::{DeskApp, Options};

static GPU: Mutex<()> = Mutex::new(());

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 21, 11, 20, 0).unwrap()
}

fn app(dir: &std::path::Path) -> DeskApp {
    let st = Store::open(dir).unwrap();
    sample::populate(&st, sample::DEFAULT_SEED, now()).unwrap();
    let notes = st
        .put_folder(&Folder {
            account: AccountId(1),
            name: "Notes".into(),
            remote_path: "Notes".into(),
            role: FolderRole::Custom,
            ..Default::default()
        })
        .unwrap();
    for (n, title, lines, preview) in [
        (1, "Compras", "<div>leche</div><div>pan</div>", "leche pan"),
        (2, "Ideas", "<div>una app de notas</div>", "una app de notas"),
    ] {
        let raw = format!(
            "From: yo@icloud.com\r\nSubject: {title}\r\nDate: Tue, 20 Oct 2026 09:0{n}:00 +0000\r\n\
             Mime-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
             <html><body><div><b>{title}</b></div>{lines}</body></html>\r\n"
        );
        let env = MessageEnvelope {
            folder: notes,
            remote_id: Some(format!("n{n}")),
            subject: title.into(),
            preview: preview.into(),
            date: Utc.with_ymd_and_hms(2026, 10, 20, 9, n, 0).unwrap(),
            ..Default::default()
        };
        st.put_message(env, raw.as_bytes()).unwrap();
    }
    drop(st);
    iuredesk_ui::iurefficient_ui::lang::set_lang(iuredesk_ui::iurefficient_ui::lang::Lang::Es);
    iuredesk_engine::lang::set_lang(iuredesk_engine::lang::Lang::Es);
    let store = Store::open(dir).unwrap();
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

fn shows_value(h: &Harness<'_, DeskApp>, text: &str) -> bool {
    h.query_all(egui_kittest::kittest::by().predicate(|n| n.value().is_some_and(|v| v.contains(text)))).next().is_some()
}

/// P.3: la carpeta «Notes» de la cuenta (Apple Notas en iCloud) sale en Notas; sus notas se leen
/// sin poder editarlas y «Copiar a mis notas» crea una nota propia con el texto.
#[test]
fn icloud_notes_are_read_only_and_can_be_copied() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut a = app(dir.path());
    a.session.module = Module::Notes;
    with_editor(&mut a);
    let mut h = harness(a);
    settle(&mut h);
    assert!(has(&h, "· Notas"), "la fila de la cuenta con notas");
    h.query_all_by_label_contains("· Notas").next().unwrap().click();
    settle(&mut h);
    let start = Instant::now();
    // La más reciente (Ideas) se abre primero.
    while !shows_value(&h, "una app de notas") {
        if start.elapsed() > Duration::from_secs(20) {
            if let Some(d) = std::env::var_os("IUREDESK_SHOT_DIR") {
                h.render().unwrap().save(std::path::Path::new(&d).join("icloud-notes-fail.png")).unwrap();
            }
            panic!("el cuerpo de la nota no llega");
        }
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(10));
    }
    settle(&mut h);
    assert!(has(&h, "Solo lectura"));
    assert!(has(&h, "Ideas") && has(&h, "Compras"));
    assert!(!has(&h, "Editar en IureEditor"), "no se edita aquí");
    if let Some(d) = std::env::var_os("IUREDESK_SHOT_DIR") {
        h.render().unwrap().save(std::path::Path::new(&d).join("icloud-notes.png")).unwrap();
    }
    // Se elige Compras y se copia.
    h.query_all_by_label_contains("Compras").next().unwrap().click();
    settle(&mut h);
    let start = Instant::now();
    while !shows_value(&h, "leche") {
        assert!(start.elapsed() < Duration::from_secs(20), "Compras no se abre");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(10));
    }
    let before = h.state().session.notes().len();
    h.query_by_label("Copiar a mis notas").unwrap().click();
    settle(&mut h);
    let notes = h.state().session.notes();
    assert_eq!(notes.len(), before + 1);
    let copy = notes.iter().find(|n| n.title == "Compras").expect("la copia");
    assert!(copy.body.contains("leche") && copy.body.contains("pan"), "{:?}", copy.body);
    assert_eq!(h.state().session.note_focus(), Some(copy.id), "se abre la copia");
    assert!(has(&h, "Copiada a tus notas"));
    assert!(has(&h, "Editar en IureEditor"), "de vuelta en las notas propias");
}
