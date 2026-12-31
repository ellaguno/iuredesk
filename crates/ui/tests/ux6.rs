//! UX-6 con egui_kittest: editar una tarea (doble clic, Intro, F2 en la lista, desde «Mi día») y
//! la nota con su archivo Markdown y «Editar en IureEditor».

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use egui::{Key, vec2};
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

fn task_named(h: &Harness<'_, DeskApp>, name: &str) -> iuredesk_model::Task {
    let s = &h.state().session;
    s.task_lists().iter().flat_map(|l| s.tasks(l.id)).find(|t| t.summary == name).unwrap()
}

/// Elegir la tarea e Intro abre el editor; cambiar título y notas y «Guardar» deja la tarea cambiada (con
/// deshacer); Esc lo cierra; F2 cambia el título en la lista.
#[test]
fn edit_task_from_the_list() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(app(dir.path()));
    settle(&mut h);
    h.state_mut().session.module = Module::Tasks;
    settle(&mut h);
    let t = task_named(&h, "Enviar propuesta a Altamira");
    // Clic en la fila (la casilla tiene su propio nombre) la elige; Intro abre el editor (el
    // doble clic es `Response::double_clicked` de egui, que el arnés no simula con su reloj).
    h.get_by_label("Tarea Enviar propuesta a Altamira").click();
    h.run();
    h.key_press(Key::Enter);
    settle(&mut h);
    assert!(h.state().task_editor_open(), "Intro abre el editor");
    let title = h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Título de la tarea");
    title.focus();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
    h.event(egui::Event::Text("Enviar propuesta final".into()));
    h.run();
    h.query_all_by_label("Notas de la tarea").next().unwrap().focus();
    h.run();
    h.event(egui::Event::Text("Con descuento".into()));
    h.run();
    h.get_by_label("Guardar").click();
    settle(&mut h);
    assert!(!h.state().task_editor_open());
    let saved = h.state().session.task(t.id).unwrap();
    assert_eq!(saved.summary, "Enviar propuesta final");
    assert!(saved.description.contains("Con descuento"));
    assert!(h.query_all_by_label_contains("guardada").next().is_some(), "aviso con deshacer");
    h.state_mut().session.run("undo").unwrap();
    settle(&mut h);
    assert_eq!(h.state().session.task(t.id).unwrap().summary, "Enviar propuesta a Altamira");

    // Esc cierra el editor sin cambios.
    h.key_press(Key::Enter);
    settle(&mut h);
    assert!(h.state().task_editor_open());
    h.key_press(Key::Escape);
    settle(&mut h);
    assert!(!h.state().task_editor_open());
    // F2: cambiar el nombre en la lista.
    h.key_press(Key::F2);
    settle(&mut h);
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
    h.event(egui::Event::Text("Propuesta Altamira".into()));
    h.key_press(Key::Enter);
    settle(&mut h);
    assert_eq!(h.state().session.task(t.id).unwrap().summary, "Propuesta Altamira");
}

/// En «Mi día», pulsar una tarea abre su editor encima.
#[test]
fn edit_task_from_today() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(app(dir.path()));
    h.state_mut().session.module = Module::Today;
    settle(&mut h);
    h.get_by_label("Presentar escrito Arrendamiento Altamira").click();
    settle(&mut h);
    assert!(h.state().task_editor_open());
    assert_eq!(h.state().session.module, Module::Today);
    assert!(h.query_all_by_label("Prioridad").next().is_some());
}

/// La nota se guarda como `.md` en la carpeta de notas; la cabecera dice dónde y ofrece
/// «Editar en IureEditor».
#[test]
fn note_has_its_markdown_file() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let notes = tempfile::tempdir().unwrap();
    let mut a = app(dir.path());
    a.session.notes_fs_for_tests(notes.path().to_path_buf(), Duration::from_millis(30));
    assert!(a.session.notes_fs_flush(Duration::from_secs(10)));
    assert!(a.session.notes_fs_flush(Duration::from_secs(10)));
    a.session.module = Module::Notes;
    with_editor(&mut a);
    let mut h = harness(a);
    settle(&mut h);
    assert!(h.query_by_label("Editar en IureEditor").is_some());
    assert!(notes.path().join("Ideas para el despacho.md").is_file(), "las notas del ejemplo se exportaron");
    // Lo guardado fuera vuelve a la nota.
    let id = h.state().session.note_focus().unwrap();
    let p = h.state_mut().session.note_path(id).unwrap();
    let md = std::fs::read_to_string(&p).unwrap();
    std::fs::write(&p, format!("{md}\n- Agregado en IureEditor\n")).unwrap();
    let start = Instant::now();
    while !h.state().session.notes().iter().any(|n| n.id == id && n.body.contains("Agregado en IureEditor")) {
        assert!(start.elapsed() < Duration::from_secs(15));
        h.state_mut().session.notes_fs_flush(Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(40));
    }
    settle(&mut h);
    // La vista es el editor solo para leer: el texto es el valor de sus campos.
    let shown = h
        .query_all(
            egui_kittest::kittest::by().predicate(|n| n.value().is_some_and(|v| v.contains("Agregado en IureEditor"))),
        )
        .next()
        .is_some();
    assert!(shown, "la vista muestra lo nuevo");
}

/// UX-30: carpetas de notas en la barra lateral: «Nueva carpeta» la crea y entra; una nota nueva
/// va ahí; la ruta («Notas › Reuniones») vuelve a la principal, donde se ve la carpeta con su cifra.
#[test]
fn notes_sidebar_has_folders() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let notes = tempfile::tempdir().unwrap();
    let mut a = app(dir.path());
    a.session.notes_fs_for_tests(notes.path().to_path_buf(), Duration::from_millis(30));
    assert!(a.session.notes_fs_flush(Duration::from_secs(10)));
    a.session.module = Module::Notes;
    with_editor(&mut a);
    let mut h = harness(a);
    settle(&mut h);
    h.get_by_label("Nueva carpeta").click();
    settle(&mut h);
    h.get_by_label("Nombre de la carpeta").click();
    h.event(egui::Event::Text("Reuniones".into()));
    h.run_steps(2);
    h.get_by_label("Crear").click();
    settle(&mut h);
    assert_eq!(h.state().session.notes_folder_view(), "Reuniones");
    assert!(h.query_by_label("Esta carpeta aún no tiene notas.").is_some());
    let ctx = h.ctx.clone();
    h.state_mut().run(&ctx, "notes.new");
    let id = h.state().session.note_focus().unwrap();
    h.state_mut().session.save_note(id, "Junta semanal", "acuerdos").unwrap();
    assert!(h.state_mut().session.notes_fs_flush(Duration::from_secs(10)));
    assert!(notes.path().join("Reuniones").join("Junta semanal.md").is_file());
    settle(&mut h);
    // La ruta, bajo la búsqueda (no la barra de título, el botón del módulo ni el título del panel).
    h.query_all_by_label("Notas")
        .filter(|n| n.rect().left() > 50.0)
        .max_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
        .unwrap()
        .click();
    settle(&mut h);
    assert_eq!(h.state().session.notes_folder_view(), "");
    assert!(h.query_by_label("Reuniones").is_some(), "la carpeta en la principal");
}

/// UX-33: una nota se sube a un proyecto (o a una oportunidad) de Iurefficient desde su cabecera:
/// la búsqueda solo ofrece proyectos y oportunidades, y al subirla llega el aviso.
#[test]
fn note_uploads_to_an_iurefficient_project() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut a = app(dir.path());
    a.session.module = Module::Notes;
    with_editor(&mut a);
    let mut h = harness(a);
    settle(&mut h);
    h.get_by_label("Subir a Iurefficient").click();
    settle(&mut h);
    h.get_by_label("Busca un proyecto o una oportunidad").click();
    h.event(egui::Event::Text("altamira".into()));
    h.run_steps(3);
    assert!(h.query_by_label_contains("Constructora Altamira S.A.").is_none(), "un cliente no se ofrece");
    h.get_by_label_contains("Proyecto · 241/2026").click();
    h.run_steps(2);
    assert!(h.query_by_label_contains("como documento del proyecto").is_some());
    h.get_by_label("Subir").click();
    settle(&mut h);
    assert!(h.query_all_by_label_contains("Nota subida a proyecto 241/2026").next().is_some(), "el aviso");
}

/// La minuta de una transcripción con el motor de Iurefficient (lo que ofrece IureTranscribe): el
/// botón solo sale en notas de transcripción; sin proyecto, la minuta vuelve como nota nueva en la
/// misma carpeta, con el encabezado de la reunión y la liga a Iurefficient, sin cambiar la nota
/// que se ve.
#[test]
fn transcript_note_gets_minutes_from_iurefficient() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let notes = tempfile::tempdir().unwrap();
    let mut a = app(dir.path());
    a.session.notes_fs_for_tests(notes.path().to_path_buf(), Duration::from_millis(30));
    assert!(a.session.notes_fs_flush(Duration::from_secs(10)));
    a.session.module = Module::Notes;
    with_editor(&mut a);
    let folder = "Reuniones/2026-10-21 Junta";
    a.session.new_note_in(folder).unwrap();
    let id = a.session.note_focus().unwrap();
    let segs = iuredesk_engine::transcript::parse_timestamped("[00:00:03] Ana: Empecemos.\n[00:01:23] Luis: Va.\n");
    let body = format!(
        "**Grabación:** `/tmp/junta.wav`  \n**Participantes:** Ana, Luis\n\n{}\n",
        iuredesk_engine::transcript::to_markdown(&segs)
    );
    a.session.save_note(id, "Transcripción — Junta", &body).unwrap();
    a.session.set_notes_folder_view(folder);
    let mut h = harness(a);
    settle(&mut h);
    h.get_by_label("Minuta o resumen").click();
    settle(&mut h);
    assert!(h.query_by_label("Sin proyecto").is_some(), "sin proyecto por omisión");
    h.get_by_label("Redactar minuta").click();
    settle(&mut h);
    assert!(
        h.query_all_by_label_contains("Minuta de Iurefficient guardada junto a la transcripción").next().is_some(),
        "el aviso"
    );
    assert_eq!(h.state().session.note_focus(), Some(id), "la nota que se ve no cambia");
    let s = &h.state().session;
    let m = s.notes_matching("").into_iter().find(|n| n.title == "Minuta (Iurefficient) — Junta").expect("la minuta");
    assert_eq!(s.note_folder(&m), folder);
    assert!(m.body.starts_with("**Grabación:** `/tmp/junta.wav`"));
    assert!(m.body.contains("[Abrir en Iurefficient](https://"));
    assert!(m.body.contains("**Asistentes:** Ana, Luis"));
    assert!(s.iure_doc_state(id, iuredesk_engine::iure::DocKind::Minutes).is_none());
    // F9: el enlace dice de qué instancia es la minuta.
    assert!(m.body.contains("[Convertir compromisos en tareas](iuredesk://iure-commitments/d-minuta?instance="));
    // El resumen, con el mismo botón: otra nota en la misma carpeta, sin compromisos.
    h.get_by_label("Minuta o resumen").click();
    settle(&mut h);
    h.get_by_label("Resumen").click();
    h.run_steps(2);
    h.get_by_label("Redactar resumen").click();
    settle(&mut h);
    let s = &h.state().session;
    let r = s.notes_matching("").into_iter().find(|n| n.title == "Resumen (Iurefficient) — Junta").expect("el resumen");
    assert_eq!(s.note_folder(&r), folder);
    assert!(r.body.contains("Resumen de Junta: se acordó") && !r.body.contains("iure-commitments"), "{}", r.body);
    // Los compromisos de la minuta como tareas: sin proyecto en la minuta hay que elegir uno.
    h.get_by_label_contains("Minuta (Iurefficient) — Junta").click();
    settle(&mut h);
    h.get_by_label("Compromisos a tareas").click();
    settle(&mut h);
    assert!(h.query_by_label_contains("Para Ana").is_some(), "a quién le toca");
    h.get_by_label("Las tareas van en un proyecto").click();
    h.event(egui::Event::Text("altamira".into()));
    h.run_steps(3);
    h.get_by_label_contains("Proyecto · 241/2026").click();
    h.run_steps(2);
    h.get_by_label("Crear tareas (2)").click();
    settle(&mut h);
    assert!(h.query_all_by_label_contains("2 tareas creadas en Iurefficient").next().is_some(), "el aviso");
}

/// UX-41: mientras Iurefficient redacta se ve en qué sección va (antes, solo un indicador que
/// podía girar para siempre) y se puede dejar de esperar.
#[test]
fn iurefficient_documents_show_progress_and_can_be_dropped() {
    use iuredesk_engine::DocState;
    use iuredesk_engine::iure::DocKind;
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut a = app(dir.path());
    a.session.module = Module::Notes;
    with_editor(&mut a);
    a.session.new_note().unwrap();
    let id = a.session.note_focus().unwrap();
    let segs = iuredesk_engine::transcript::parse_timestamped("[00:00:03] Ana: Empecemos.\n[00:01:23] Luis: Va.\n");
    a.session.save_note(id, "Transcripción — Junta", &iuredesk_engine::transcript::to_markdown(&segs)).unwrap();
    a.session.iure_demo_document(id, DocKind::Minutes, DocState::Writing(Some((2, 5))));
    let mut h = harness(a);
    settle(&mut h);
    assert!(h.query_by_label("Minuta: sección 2 de 5").is_some());
    assert!(h.query_by_label("Minuta o resumen").is_some(), "el resumen se puede pedir mientras tanto");
    h.state_mut().session.iure_demo_document(id, DocKind::Summary, DocState::Waiting);
    settle(&mut h);
    assert!(h.query_by_label("Resumen: en espera").is_some());
    assert!(h.query_by_label("Minuta o resumen").is_none(), "ya se pidieron los dos");
    h.get_by_label("Dejar de esperar: Minuta").click();
    settle(&mut h);
    assert!(h.query_by_label("Minuta: sección 2 de 5").is_none());
    assert_eq!(h.state().session.iure_doc_state(id, DocKind::Minutes), None);
    h.get_by_label("Minuta o resumen").click();
    settle(&mut h);
    assert!(h.query_by_label("Redactar minuta").is_some(), "se ofrece lo que no se está redactando");
}

/// Fallo del dueño (2026-12-21), con varias instancias: al terminar de transcribir no veía la
/// opción de minuta (era un icono, y solo en la nota de la transcripción: la que queda abierta
/// es el resumen o la minuta de IureTranscribe) y el buscador de «Subir a Iurefficient» solo
/// encontraba proyectos de la principal. Desde el resumen de la reunión: el botón con su nombre,
/// un proyecto que solo existe en la segunda instancia aparece diciendo de cuál es, y la minuta
/// y la nota van a esa.
#[test]
fn meeting_notes_offer_minutes_and_find_projects_of_every_instance() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let notes = tempfile::tempdir().unwrap();
    let mut a = app(dir.path());
    let second = "notaria.iurefficient.com";
    a.session.iure_demo_second_instance(second, "ana@notaria.mx");
    a.session.notes_fs_for_tests(notes.path().to_path_buf(), Duration::from_millis(30));
    assert!(a.session.notes_fs_flush(Duration::from_secs(10)));
    a.session.module = Module::Notes;
    with_editor(&mut a);
    let folder = "Reuniones/2026-10-21 Junta";
    a.session.new_note_in(folder).unwrap();
    let transcript = a.session.note_focus().unwrap();
    let segs = iuredesk_engine::transcript::parse_timestamped("[00:00:03] Ana: Empecemos.\n[00:01:23] Luis: Va.\n");
    let body = format!("**Participantes:** Ana, Luis\n\n{}\n", iuredesk_engine::transcript::to_markdown(&segs));
    a.session.save_note(transcript, "Transcripción — Junta", &body).unwrap();
    // Como al terminar de transcribir: la última creada (el resumen) es la que queda abierta.
    a.session.new_note_in(folder).unwrap();
    let summary = a.session.note_focus().unwrap();
    a.session.save_note(summary, "Resumen — Junta", "Se acordó mandar la propuesta.\n").unwrap();
    a.session.set_notes_folder_view(folder);
    assert_eq!(a.session.transcript_note_for(summary), Some(transcript));
    let mut h = harness(a);
    settle(&mut h);
    assert_eq!(h.state().session.note_focus(), Some(summary));

    // La minuta, desde el resumen, en el proyecto de la segunda instancia.
    h.get_by_label("Minuta o resumen").click();
    settle(&mut h);
    h.get_by_label("Guardarla en un proyecto (opcional)").click();
    h.event(egui::Event::Text("venta".into()));
    h.run_steps(3);
    h.get_by_label(&format!("Proyecto · 77/2026 · Venta de Iurefficient — {second}")).click();
    h.run_steps(2);
    h.get_by_label("Redactar minuta").click();
    settle(&mut h);
    let s = &h.state().session;
    let m = s.notes_matching("").into_iter().find(|n| n.title == "Minuta (Iurefficient) — Junta").expect("la minuta");
    assert_eq!(s.note_folder(&m), folder);
    assert!(m.body.contains(&format!("(iuredesk://iure-commitments/d-minuta?instance={second})")), "{}", m.body);
    assert_eq!(s.note_focus(), Some(summary), "la nota que se ve no cambia");

    // Subir la nota: el mismo proyecto aparece y el aviso dice a qué instancia fue.
    h.get_by_label("Subir a Iurefficient").click();
    settle(&mut h);
    h.get_by_label("Busca un proyecto o una oportunidad").click();
    h.event(egui::Event::Text("venta".into()));
    h.run_steps(3);
    h.get_by_label(&format!("Proyecto · 77/2026 · Venta de Iurefficient — {second}")).click();
    h.run_steps(2);
    h.get_by_label("Subir").click();
    settle(&mut h);
    let said = format!("Nota subida a proyecto 77/2026 · Venta de Iurefficient ({second})");
    assert!(h.query_all_by_label_contains(&said).next().is_some(), "el aviso");
}
