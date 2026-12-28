//! Pruebas de interacción (egui_kittest) sobre el buzón de ejemplo: paleta y comandos, selección
//! y panel de lectura, densidad, atajos por esquema, bienvenida, y una prueba de rendimiento con
//! 100 000 mensajes. El arnés verifica además que todo control tenga nombre accesible.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use egui::{Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use iuredesk_accounts::MemoryStore;
use iuredesk_engine::{DensityPref, OfflineTransport, Session, SessionConfig, ShortcutScheme, ThemePref, Zone};
use iuredesk_model::{AccountId, Folder, FolderRole, MessageId};
use iuredesk_store::{AccountLabel, Store, sample};
use iuredesk_ui::{DeskApp, Options};

/// Las pruebas que renderizan se turnan (algunos controladores no aguantan dos dispositivos).
static GPU: Mutex<()> = Mutex::new(());

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 21, 11, 20, 0).unwrap()
}

fn spanish() {
    iuredesk_ui::iurefficient_ui::lang::set_lang(iuredesk_ui::iurefficient_ui::lang::Lang::Es);
    iuredesk_engine::lang::set_lang(iuredesk_engine::lang::Lang::Es);
}

fn session_on(store: Store, conversations: bool) -> Session {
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
    s.prefs.mark_read_delay_ms = 0;
    s.set_conversations(conversations);
    s
}

fn sample_app(dir: &std::path::Path, conversations: bool) -> DeskApp {
    spanish();
    let store = Store::open(dir).unwrap();
    sample::populate(&store, sample::DEFAULT_SEED, now()).unwrap();
    DeskApp::new(
        session_on(store, conversations),
        Options { system_fonts: false, no_theme_watch: true, ..Default::default() },
    )
}

fn harness(app: DeskApp, size: egui::Vec2) -> Harness<'static, DeskApp> {
    Harness::builder().with_size(size).build_ui_state(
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

/// Corre cuadros hasta que no quede trabajo de fondo y la UI se calme.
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
    h.run();
}

fn folder_role(app: &DeskApp, id: MessageId) -> FolderRole {
    let f = app.session.store().get_envelope(id).unwrap().unwrap().folder;
    app.session.folder(f).unwrap().role
}

#[test]
fn palette_opens_with_ctrl_k_and_runs_a_command() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(sample_app(dir.path(), false), vec2(1440.0, 900.0));
    settle(&mut h);
    let id = h.state().session.rows()[2].id;
    h.state_mut().session.request_focus(id);
    settle(&mut h);
    assert_eq!(h.state().session.focused(), Some(id));

    h.key_press_modifiers(Modifiers::COMMAND, Key::K);
    h.run();
    assert!(h.state().palette.is_open());
    h.event(egui::Event::Text("archivar".into()));
    h.run();
    h.key_press(Key::Enter);
    settle(&mut h);
    assert!(!h.state().palette.is_open());
    assert_eq!(folder_role(h.state(), id), FolderRole::Archive);
    assert!(h.query_all_by_label_contains("Mensaje archivado").next().is_some(), "aviso con deshacer");

    // «Deshacer» del aviso.
    h.get_by_label("Deshacer").click();
    settle(&mut h);
    assert_eq!(folder_role(h.state(), id), FolderRole::Inbox);
}

#[test]
fn clicking_a_row_shows_the_message_in_the_reading_pane() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(sample_app(dir.path(), true), vec2(1440.0, 900.0));
    settle(&mut h);
    let row = h.state().session.rows()[4];
    let subject = h.state_mut().session.envelope(row.id).unwrap().subject.clone();
    assert!(h.state().session.focused().is_none());
    h.query_all_by_label_contains(&subject).next().expect("fila visible").click();
    settle(&mut h);
    assert_eq!(h.state().session.focused(), Some(row.id));
    let (base, _) = iuredesk_model::normalize_subject(&subject);
    assert!(h.query_by_label(&base).is_some(), "el asunto encabeza el panel de lectura");
    assert!(h.query_all_by_label_contains("Responder").next().is_some(), "barra de acciones contextual");
}

#[test]
fn density_switch_restyles_and_persists_in_the_session() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(sample_app(dir.path(), false), vec2(1440.0, 900.0));
    settle(&mut h);
    assert_eq!(h.state().session.prefs.density, DensityPref::Compact);
    // Menú rápido de la barra de título: tema y densidad.
    h.get_by_label("Apariencia").click();
    h.run();
    h.get_by_label("Densa").click();
    settle(&mut h);
    assert_eq!(h.state().session.prefs.density, DensityPref::Dense);
    assert_eq!(iuredesk_ui::iurefficient_ui::theme::density(&h.ctx), iuredesk_ui::iurefficient_ui::Density::Dense);
    // En densa hay encabezado de columnas.
    assert!(h.query_by_label_contains("Asunto").is_some());
    h.get_by_label("Apariencia").click();
    h.run();
    h.get_by_label("Cómoda").click();
    settle(&mut h);
    assert_eq!(h.state().session.prefs.density, DensityPref::Comfortable);
}

#[test]
fn integrated_header_has_named_window_controls_and_a_drag_area() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    spanish();
    let store = Store::open(dir.path()).unwrap();
    sample::populate(&store, sample::DEFAULT_SEED, now()).unwrap();
    let chrome = iuredesk_ui::WindowChrome::named("adwaita");
    let app = DeskApp::new(
        session_on(store, true),
        Options { system_fonts: false, no_theme_watch: true, chrome, ..Default::default() },
    );
    // El arnés exige nombre accesible en todos los controles.
    let mut h = harness(app, vec2(1280.0, 800.0));
    settle(&mut h);
    for label in ["Minimizar", "Maximizar", "Cerrar", "Barra de título", "Comandos", "Apariencia", "IureDesk"] {
        assert!(h.query_by_label(label).is_some(), "falta «{label}» en la barra");
    }
    assert!(h.query_all_by_label_contains("Entrada · ").next().is_some(), "título de la carpeta");
    // La zona de arrastre ocupa la barra de lado a lado, arriba de todo.
    let drag = h.get_by_label("Barra de título").rect();
    assert!(drag.top() <= 1.0 && drag.width() >= 1270.0, "{drag:?}");
    // La búsqueda de la barra filtra el correo; se enfoca con el atajo del esquema (Ctrl+E).
    h.key_press_modifiers(Modifiers::COMMAND, Key::E);
    h.run();
    h.event(egui::Event::Text("Northwind".into()));
    settle(&mut h);
    assert_eq!(h.state().session.search_query(), "Northwind");

    // Con la barra del sistema la fila sigue, sin botones de ventana ni arrastre.
    let dir2 = tempfile::tempdir().unwrap();
    let mut h2 = harness(sample_app(dir2.path(), true), vec2(1280.0, 800.0));
    settle(&mut h2);
    assert!(h2.query_by_label("Comandos").is_some());
    assert!(h2.query_by_label("Minimizar").is_none());
    assert!(h2.query_by_label("Barra de título").is_none());
}

#[test]
fn gmail_scheme_archives_with_e_and_outlook_does_not() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(sample_app(dir.path(), false), vec2(1440.0, 900.0));
    settle(&mut h);
    let id = h.state().session.rows()[1].id;
    h.state_mut().session.request_focus(id);
    settle(&mut h);
    h.key_press(Key::E);
    settle(&mut h);
    assert_eq!(folder_role(h.state(), id), FolderRole::Inbox, "en Outlook la E no archiva");
    h.state_mut().session.prefs.scheme = ShortcutScheme::Gmail;
    h.key_press(Key::E);
    settle(&mut h);
    assert_eq!(folder_role(h.state(), id), FolderRole::Archive);
    h.key_press(Key::Z);
    settle(&mut h);
    assert_eq!(folder_role(h.state(), id), FolderRole::Inbox, "Z deshace en Gmail");
}

#[test]
fn modules_render_without_unnamed_controls() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut a = sample_app(dir.path(), true);
    // UX-12: Notas solo con IureEditor (sin depender de lo instalado en la máquina).
    a.set_suite(
        iuredesk_engine::iuredesk_integrations::Suite::empty()
            .with_app(iuredesk_engine::iuredesk_integrations::SisterApp::Editor, "/opt/iureditor/iureditor")
            .with_opener(Arc::new(Recorder::default())),
    );
    let mut h = harness(a, vec2(1280.0, 800.0));
    settle(&mut h);
    for (label, expect) in [
        ("Calendario", "Semana laboral"),
        ("Contactos", "Andrés Brown"),
        ("Notas", "Notas"),
        ("Tareas", "Despacho"),
        ("Asistente", "La IA propone"),
        ("Correo (", "Entrada"),
    ] {
        h.query_all_by_label_contains(label).next().unwrap_or_else(|| panic!("riel: {label}")).click();
        settle(&mut h);
        assert!(h.query_all_by_label_contains(expect).next().is_some(), "{label}: falta «{expect}»");
    }
}

#[test]
fn welcome_screen_when_there_are_no_accounts() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    spanish();
    let dir = tempfile::tempdir().unwrap();
    let mut s = session_on(Store::open(dir.path()).unwrap(), false);
    s.prefs.theme = ThemePref::Light;
    let app = DeskApp::new(s, Options::default());
    let mut h = harness(app, vec2(1100.0, 760.0));
    settle(&mut h);
    assert!(h.query_by_label("Agrega tu cuenta de correo").is_some());
    // «¿Vienes de Outlook…? Importa tu correo» va centrado como el resto, no pegado a la izquierda.
    let lead = h.get_by_label("¿Vienes de Outlook, Thunderbird o Apple Mail?").rect();
    let link = h.get_by_label("Importa tu correo").rect();
    let tagline = h.get_by_label("Correo, calendario, contactos, notas y tareas — todo en un lugar.").rect();
    let row_mid = (lead.left() + link.right()) / 2.0;
    assert!(
        (row_mid - tagline.center().x).abs() < 4.0,
        "fila de importar no centrada: {lead:?} … {link:?} (lema {tagline:?})"
    );
    if let Some(w) = h.state_mut().session.wizard.as_mut() {
        w.email = "laura@gmail.com".into();
    }
    h.run();
    assert!(h.state().session.wizard.as_ref().is_some_and(|w| w.can_continue()));
    // La tarjeta del proveedor (sin red) ofrece un solo camino.
    h.state_mut().demo_provider_step("laura@gmail.com");
    settle(&mut h);
    assert!(h.query_all_by_label_contains("Gmail").next().is_some());
    assert!(
        h.query_all_by_label_contains("contraseña de app").next().is_some()
            || h.query_all_by_label_contains("Continuar con Google").next().is_some()
    );
}

#[test]
fn mailto_opens_a_compose_window_and_saves_a_draft() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    spanish();
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    sample::populate(&store, sample::DEFAULT_SEED, now()).unwrap();
    let app = DeskApp::new(
        session_on(store, false),
        Options { mailto: Some("mailto:ana@example.com?subject=Hola".into()), ..Default::default() },
    );
    let mut h = harness(app, vec2(1440.0, 900.0));
    settle(&mut h);
    assert!(h.query_all_by_label_contains("Nuevo mensaje: Hola").next().is_some());
    let drafts_before = h.state_mut().session.unified_unread(FolderRole::Drafts);
    let _ = drafts_before;
    h.get_by_label("Guardar borrador").click();
    settle(&mut h);
    assert!(h.query_all_by_label_contains("Borrador guardado").next().is_some());
}

#[test]
fn list_scrolling_over_100k_rows_stays_cheap() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    spanish();
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let account = AccountId(1);
    store
        .put_account_label(&AccountLabel { id: account, name: "Prueba".into(), email: "p@example.com".into() })
        .unwrap();
    let inbox = store
        .put_folder(&Folder {
            account,
            name: "Entrada".into(),
            role: FolderRole::Inbox,
            remote_path: "INBOX".into(),
            ..Default::default()
        })
        .unwrap();
    let t = Instant::now();
    let mut rng = sample::Rng::new(7);
    for _ in 0..10 {
        let mut batch = sample::synthetic_messages(&mut rng, &[inbox], 10_000, now());
        for m in &mut batch {
            m.raw = None;
            m.body_text = None;
            m.envelope.account = account;
        }
        store.put_messages(batch).unwrap();
    }
    eprintln!("100 000 mensajes insertados en {:?}", t.elapsed());
    let mut h = harness(
        DeskApp::new(
            session_on(store, false),
            Options { system_fonts: false, no_theme_watch: true, ..Default::default() },
        ),
        vec2(1280.0, 800.0),
    );
    settle(&mut h);
    assert_eq!(h.state().session.rows().len(), 100_000);
    let first = h.state().session.rows()[0].id;
    // El cuerpo de la lista recibe el foco con un clic en la primera fila.
    let subject = h.state_mut().session.envelope(first).unwrap().subject.clone();
    // (La fila, no su casilla «Seleccionar …».)
    h.query_all_by_label_contains(&subject)
        .find(|n| n.accesskit_node().role() != egui::accesskit::Role::CheckBox)
        .unwrap()
        .click();
    // Pasos contados: con 100 000 filas, el indicador de carga puede seguir girando.
    h.run_steps(4);
    assert_eq!(h.state().mail_cursor(), Some(0));
    let t = Instant::now();
    let frames = 60;
    for _ in 0..frames {
        h.key_press(Key::PageDown);
        h.run_steps(1);
    }
    let per_frame = t.elapsed() / frames;
    assert!(h.state().mail_cursor().is_some_and(|c| c > 600), "RePág avanza: {:?}", h.state().mail_cursor());
    eprintln!("RePág sobre 100 000 filas: {per_frame:?} por cuadro");
    h.key_press(Key::End);
    settle(&mut h);
    assert_eq!(h.state().mail_cursor(), Some(99_999));
    let last = h.state().session.rows()[99_999].id;
    assert_eq!(h.state().session.focused(), Some(last), "Fin llega a la última fila");
    assert!(per_frame < Duration::from_millis(250), "{per_frame:?} por cuadro");
}

#[test]
fn compose_send_lands_in_the_outbox_and_undo_reopens_it() {
    use egui::accesskit::Role;
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(sample_app(dir.path(), false), vec2(1440.0, 900.0));
    settle(&mut h);
    h.get_by_label("Nuevo mensaje").click();
    settle(&mut h);
    assert_eq!(h.state().composer_count(), 1);
    // Destinatario: al escribir la coma se vuelve burbuja.
    h.get_by_role_and_label(Role::TextInput, "Para").focus();
    h.run();
    h.event(egui::Event::Text("ana@example.com,".into()));
    settle(&mut h);
    assert!(h.query_all_by_label_contains("ana@example.com").next().is_some(), "burbuja del destinatario");
    h.get_by_role_and_label(Role::TextInput, "Asunto").focus();
    h.run();
    h.event(egui::Event::Text("Prueba desde kittest".into()));
    settle(&mut h);
    assert!(h.query_all_by_label_contains("Nuevo mensaje: Prueba desde kittest").next().is_some());
    h.get_by_label("Enviar").click();
    settle(&mut h);
    assert_eq!(h.state().composer_count(), 0, "la ventana se cierra al enviar");
    assert_eq!(h.state().session.outbox_entries().len(), 1, "espera en la bandeja de salida");
    assert!(h.query_all_by_label_contains("Enviando").next().is_some(), "aviso «Enviando… Deshacer»");
    assert!(h.query_all_by_label_contains("Bandeja de salida").next().is_some(), "aparece en los favoritos");
    h.get_by_label("Deshacer").click();
    settle(&mut h);
    assert!(h.state().session.outbox_entries().is_empty(), "deshacer lo saca de la cola");
    assert_eq!(h.state().composer_count(), 1, "y vuelve al redactor");
    assert_eq!(h.state().composer_subject().as_deref(), Some("Prueba desde kittest"));
}

#[test]
fn quoted_history_is_collapsed_in_the_reading_pane() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(sample_app(dir.path(), false), vec2(1440.0, 900.0));
    settle(&mut h);
    let id = {
        let s = &mut h.state_mut().session;
        let rows: Vec<_> = s.rows().iter().map(|r| r.id).take(300).collect();
        rows.into_iter().find(|&id| s.envelope(id).is_some_and(|e| e.in_reply_to.is_some())).unwrap()
    };
    h.state_mut().session.request_focus(id);
    settle(&mut h);
    let toggle = h.get_by_label("… mostrar texto citado");
    toggle.click();
    settle(&mut h);
    assert!(h.query_by_label("Ocultar texto citado").is_some());
}

/// F7.1: un borrador guardado se reabre en el redactor desde «Borradores» con «Editar borrador».
#[test]
fn saved_draft_reopens_in_the_composer() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut app = sample_app(dir.path(), false);
    app.demo_reopen_draft();
    assert_eq!(app.composer_count(), 1);
    assert_eq!(app.composer_subject().as_deref(), Some("Propuesta de honorarios — caso 241/2026"));
    let mut h = harness(app, vec2(1440.0, 900.0));
    settle(&mut h);
    assert!(h.query_all_by_label_contains("Editar borrador").next().is_some(), "botón en la barra");
}

/// UX-38: en Para / CC / CCO la etiqueta comparte línea base con lo que tiene a la derecha, sea
/// el campo vacío (con su texto de ayuda) o una burbuja. Antes el campo quedaba 5 px más arriba y
/// las burbujas 3 px más abajo que la etiqueta.
#[test]
fn recipient_rows_share_a_baseline_with_their_label() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut app = sample_app(dir.path(), false);
    app.demo_compose();
    let mut h = harness(app, vec2(1440.0, 900.0));
    settle(&mut h);
    let label_rect = |text: &str| {
        let found: Vec<egui::Rect> = h.query_all_by_value(text).map(|n| n.rect()).collect();
        // La etiqueta sale dos veces (su caja de ancho fijo y el texto): vale el texto.
        assert!(!found.is_empty(), "etiqueta «{text}»");
        found.last().copied().unwrap_or(egui::Rect::NOTHING)
    };
    // El campo de cada fila (lleva el nombre de su etiqueta) a la altura de la etiqueta; en CCO,
    // vacío, es todo lo que hay.
    for name in ["Para", "CC", "CCO"] {
        let label = label_rect(name);
        let field = h.get_by_label(name).rect();
        assert!(field.left() >= label.right(), "{name}: el campo a la derecha de la etiqueta");
        assert!((field.center().y - label.center().y).abs() < 0.6, "{name}: etiqueta {label:?}, campo {field:?}");
    }
    // Las burbujas, igual: su nombre a la altura de la etiqueta de su fila.
    for (name, person) in [("Para", "Carmen Brown"), ("CC", "Pablo Ruiz")] {
        let label = label_rect(name).center().y;
        let chips: Vec<f32> = h.query_all_by_value(person).map(|n| n.rect().center().y).collect();
        assert!(chips.iter().any(|y| (y - label).abs() < 0.6), "{name}: burbuja en {chips:?}, etiqueta en {label}");
    }
}

/// UX-38 (cuenta real del dueño): con varios destinatarios de nombre largo las burbujas no bajaban
/// de renglón; se salían por la derecha y ensanchaban la ventana. Ahora caben en su ancho.
#[test]
fn long_recipient_chips_wrap_inside_the_window() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut app = sample_app(dir.path(), false);
    app.demo_compose();
    let mut h = harness(app, vec2(1440.0, 900.0));
    settle(&mut h);
    let right = h.get_by_label("Asunto").rect().right();
    let names = [
        "Carlos Alberto Sanchez [gte. tesoreria banca electronica subsidiarias jr]",
        "Alfredo Serna [supervisor atencion a usuarios]",
        "Emilio Martínez-Parente Zubiría",
        "Cinthia Karem Ramos [gerente de comunicacion corporativa y mkt digital y algo más largo aún que no cabe en un renglón entero de la ventana]",
    ];
    let typed: String = names.iter().enumerate().map(|(i, n)| format!("{n} <p{i}@example.org>, ")).collect();
    h.get_by_label("Para").click();
    settle(&mut h);
    h.get_by_label("Para").type_text(&typed);
    settle(&mut h);
    assert!((h.get_by_label("Asunto").rect().right() - right).abs() < 0.5, "la ventana no se ensancha");
    for i in 0..names.len() {
        let close = h.get_by_label(&format!("Quitar p{i}@example.org")).rect();
        assert!(close.right() <= right + 0.5, "burbuja {i} fuera: {close:?}, borde {right}");
    }
    let rows: std::collections::BTreeSet<i32> = (0..names.len())
        .map(|i| h.get_by_label(&format!("Quitar p{i}@example.org")).rect().center().y as i32)
        .collect();
    assert!(rows.len() >= 3, "bajaron de renglón: {rows:?}");
}

/// F7.1 → UX-12: «Nueva nota» crea la nota y la abre en IureEditor (aquí no hay editor ligero).
#[test]
fn new_note_goes_to_iureditor() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut a = sample_app(dir.path(), true);
    let rec = Arc::new(Recorder::default());
    a.set_suite(
        iuredesk_engine::iuredesk_integrations::Suite::empty()
            .with_app(iuredesk_engine::iuredesk_integrations::SisterApp::Editor, "/opt/iureditor/iureditor")
            .with_opener(rec.clone()),
    );
    let mut h = harness(a, vec2(1280.0, 800.0));
    settle(&mut h);
    h.query_all_by_label_contains("Notas").next().unwrap().click();
    settle(&mut h);
    let before = h.state().session.notes().len();
    h.query_by_label("Nueva nota").expect("botón Nueva nota").click();
    settle(&mut h);
    assert_eq!(h.state().session.notes().len(), before + 1);
    assert!(h.query_by_label("Texto de la nota").is_none(), "sin editor ligero");
    let start = std::time::Instant::now();
    while rec.0.lock().unwrap().is_empty() {
        assert!(start.elapsed() < std::time::Duration::from_secs(15), "no se abrió IureEditor");
        h.run_steps(1);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Anota lo que se abriría (las pruebas nunca lanzan nada).
#[derive(Default)]
struct Recorder(std::sync::Mutex<Vec<String>>);

impl iuredesk_engine::iuredesk_integrations::Opener for Recorder {
    fn open_url(&self, url: &str) -> std::io::Result<()> {
        self.0.lock().unwrap().push(url.to_string());
        Ok(())
    }
    fn launch(&self, program: &std::path::Path, args: &[String]) -> std::io::Result<()> {
        self.0.lock().unwrap().push(format!("{} {}", program.display(), args.join(" ")));
        Ok(())
    }
}

/// UX-15: sin asistente configurado no hay IA a la vista: ni módulo en el riel, ni ✦ en la
/// cabecera, ni globo, ni «¿Qué necesito atender hoy?»; con él, todo vuelve.
#[test]
fn ai_is_hidden_until_an_assistant_is_configured() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut a = sample_app(dir.path(), true);
    a.demo_no_ai();
    let mut h = harness(a, vec2(1280.0, 800.0));
    settle(&mut h);
    assert!(!h.state().session.ai_available());
    assert!(h.query_all_by_label_contains("Panel del asistente").next().is_none(), "botón ✦");
    assert!(h.query_all_by_label_contains("Pregúntale al asistente").next().is_none(), "globo");
    assert!(h.query_all_by_label_contains("¿Qué necesito atender hoy?").next().is_none(), "triage");
    assert!(!h.state().session.is_enabled("ai.panel"));
    h.state_mut().session.run("nav.assistant").unwrap();
    settle(&mut h);
    assert_ne!(h.state().session.module, iuredesk_engine::Module::Assistant);

    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(sample_app(dir.path(), true), vec2(1280.0, 800.0));
    settle(&mut h);
    assert!(h.state().session.ai_available());
    assert!(h.query_all_by_label_contains("Panel del asistente").next().is_some());
    assert!(h.query_all_by_label_contains("Pregúntale al asistente").next().is_some());
}

/// UX-15: «Mi día» se personaliza: quitar una tarjeta la esconde y se puede volver a poner.
#[test]
fn today_cards_can_be_removed_and_put_back() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(sample_app(dir.path(), true), vec2(1440.0, 900.0));
    settle(&mut h);
    h.state_mut().session.run("nav.today").unwrap();
    settle(&mut h);
    h.get_by_label("Personalizar esta página").click();
    settle(&mut h);
    // Recordatorios va al final de la columna derecha: se desplaza como el usuario.
    h.get_by_label("Quitar Recordatorios").scroll_to_me();
    settle(&mut h);
    h.get_by_label("Quitar Recordatorios").click();
    settle(&mut h);
    let l = h.state().session.prefs.today_layout.normalized();
    assert_eq!(l.hidden, vec![iuredesk_engine::today_layout::TodayCard::Reminders]);
    h.get_by_label("Recordatorios").scroll_to_me();
    settle(&mut h);
    h.get_by_label("Recordatorios").click();
    settle(&mut h);
    assert!(h.state().session.prefs.today_layout.normalized().hidden.is_empty());
    h.get_by_label("Subir Correo").scroll_to_me();
    settle(&mut h);
    h.get_by_label("Subir Correo").click();
    settle(&mut h);
    let l = h.state().session.prefs.today_layout.normalized();
    assert_eq!(l.left.first(), Some(&iuredesk_engine::today_layout::TodayCard::Mail));
}

/// Al abrir el redactor no se ve una ventana que se va ensanchando cuadro a cuadro: queda de su
/// tamaño desde el primer momento.
#[test]
fn the_compose_window_does_not_grow_after_opening() {
    spanish();
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(sample_app(dir.path(), false), vec2(1440.0, 900.0));
    settle(&mut h);
    h.get_by_label("Nuevo mensaje").click();
    h.run_steps(3);
    let mut widths = Vec::new();
    for _ in 0..20 {
        h.step();
        widths.push(h.get_by_label("Asunto").rect().width());
    }
    let (first, last) = (widths[0], widths[widths.len() - 1]);
    assert!((last - first).abs() < 1.0, "la ventana cambió de ancho: {widths:?}");
}

/// El redactor se abre en su propia ventana (maximizada) y vuelve a la de IureDesk sin perder lo
/// escrito.
#[test]
fn the_composer_moves_to_its_own_window_and_back() {
    use egui::accesskit::Role;
    spanish();
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(sample_app(dir.path(), false), vec2(1440.0, 900.0));
    settle(&mut h);
    h.get_by_label("Nuevo mensaje").click();
    settle(&mut h);
    h.get_by_role_and_label(Role::TextInput, "Asunto").focus();
    h.run();
    h.event(egui::Event::Text("Escrito a mis anchas".into()));
    settle(&mut h);
    h.get_by_label("Abrir en ventana propia maximizada").click();
    settle(&mut h);
    assert_eq!(h.state().composer_count(), 1);
    h.get_by_label("Volver a la ventana de IureDesk").click();
    settle(&mut h);
    assert_eq!(h.state().composer_subject().as_deref(), Some("Escrito a mis anchas"));
    assert!(h.query_by_label("Abrir en ventana propia maximizada").is_some());
}

/// Un archivo soltado sobre la ventana, como lo entrega el sistema.
#[derive(Debug)]
struct Dropped(std::path::PathBuf);

impl egui::DroppedFile for Dropped {
    fn path(&self) -> &std::path::Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

/// Pedido del dueño (2026-12-09): arrastrar archivos al redactor los adjunta. Lo soltado va al
/// mensaje abierto (sin repetir un archivo ni adjuntar carpetas); sin redactor, abre uno nuevo.
#[test]
fn dropped_files_become_attachments() {
    spanish();
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let pdf = files.path().join("contrato firmado.pdf");
    let png = files.path().join("recibo.png");
    std::fs::write(&pdf, b"%PDF-1.4").unwrap();
    std::fs::write(&png, b"png").unwrap();
    let drop = |h: &mut Harness<'_, DeskApp>, paths: &[&std::path::Path]| {
        for p in paths {
            h.input_mut().dropped_files.push(Arc::new(Dropped(p.to_path_buf())));
        }
        settle(h);
    };
    let mut h = harness(sample_app(dir.path(), false), vec2(1440.0, 900.0));
    settle(&mut h);

    // Sin redactor abierto: se abre un mensaje nuevo con el archivo.
    assert_eq!(h.state().composer_count(), 0);
    drop(&mut h, &[&pdf]);
    assert_eq!(h.state().composer_count(), 1);
    assert_eq!(h.state().composer_attachments(0), ["contrato firmado.pdf"]);

    // Con el redactor abierto: se suman; el repetido y la carpeta no.
    drop(&mut h, &[&png, &pdf, files.path()]);
    assert_eq!(h.state().composer_count(), 1);
    assert_eq!(h.state().composer_attachments(0), ["contrato firmado.pdf", "recibo.png"]);
    assert!(h.query_by_label("Quitar recibo.png").is_some(), "el adjunto se ve en el redactor");
    // El editor del cuerpo no los toma también como imágenes (avisaba de que el PDF no lo era).
    assert_eq!(h.state().composer_inline_images(), 0);
    assert!(h.query_by_label_contains("como imagen").is_none(), "sin error de imagen");

    // En su propia ventana sigue recibiendo lo que le sueltan.
    let txt = files.path().join("notas.txt");
    std::fs::write(&txt, b"hola").unwrap();
    h.get_by_label("Abrir en ventana propia maximizada").click();
    settle(&mut h);
    drop(&mut h, &[&txt]);
    assert_eq!(h.state().composer_count(), 1);
    assert_eq!(h.state().composer_attachments(0), ["contrato firmado.pdf", "recibo.png", "notas.txt"]);
    assert!(h.query_by_label_contains("como imagen").is_none(), "sin error de imagen");
}

/// En Notas lo soltado es de la nota: no abre un correo.
#[test]
fn files_dropped_on_notes_do_not_open_a_message() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let png = files.path().join("plano.png");
    std::fs::write(&png, b"png").unwrap();
    let mut h = harness(sample_app(dir.path(), false), vec2(1440.0, 900.0));
    settle(&mut h);
    h.state_mut().session.set_notes_available(true);
    h.state_mut().session.module = iuredesk_engine::Module::Notes;
    h.input_mut().dropped_files.push(Arc::new(Dropped(png)));
    settle(&mut h);
    assert_eq!(h.state().composer_count(), 0);
}

/// Regresión del dueño (2026-11-24): Tab en el asunto se perdía en los botones de la barra de
/// formato (no llegaba al mensaje) y Ctrl+Intro no enviaba desde el mensaje.
#[test]
fn tab_reaches_the_message_and_ctrl_enter_sends() {
    use egui::accesskit::Role;
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(sample_app(dir.path(), false), vec2(1440.0, 900.0));
    settle(&mut h);
    h.get_by_label("Nuevo mensaje").click();
    settle(&mut h);
    h.get_by_role_and_label(Role::TextInput, "Para").focus();
    h.run();
    h.event(egui::Event::Text("ana@example.com,".into()));
    settle(&mut h);
    h.get_by_role_and_label(Role::TextInput, "Asunto").focus();
    h.run();
    h.event(egui::Event::Text("Prueba".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Tab);
    settle(&mut h);
    h.event(egui::Event::Text("Hola desde el mensaje".into()));
    settle(&mut h);
    assert!(
        h.state().composer_body().is_some_and(|b| b.contains("Hola desde el mensaje")),
        "Tab desde el asunto lleva al mensaje: {:?}",
        h.state().composer_body()
    );
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    settle(&mut h);
    assert_eq!(h.state().composer_count(), 0, "Ctrl+Intro desde el mensaje envía");
    assert_eq!(h.state().session.outbox_entries().len(), 1);
}

/// Al pulsar Responder (o Responder a todos, Reenviar) el cursor ya está en el mensaje: se puede
/// escribir sin hacer clic (dueño 2026-11-26). Nuevo mensaje empieza en «Para».
#[test]
fn reply_opens_ready_to_type_in_the_message() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    for cmd in ["mail.reply", "mail.reply_all", "mail.forward"] {
        let dir = tempfile::tempdir().unwrap();
        let mut h = harness(sample_app(dir.path(), false), vec2(1440.0, 900.0));
        settle(&mut h);
        let id = h.state().session.rows()[0].id;
        h.state_mut().session.request_focus(id);
        settle(&mut h);
        // Como en la vida real: la lista con el foco del teclado tras elegir el correo.
        if let Some(list) = h.state().mail_list_id() {
            h.ctx.memory_mut(|m| m.request_focus(list));
            h.run_steps(2);
        }
        let ctx = h.ctx.clone();
        h.state_mut().run(&ctx, cmd);
        settle(&mut h);
        h.event(egui::Event::Text("Escribo de inmediato".into()));
        settle(&mut h);
        let body = h.state().composer_body().unwrap_or_default();
        assert!(body.starts_with("Escribo de inmediato"), "{cmd}: {body:?}");
    }
    // Nuevo mensaje: a «Para».
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(sample_app(dir.path(), false), vec2(1440.0, 900.0));
    settle(&mut h);
    h.get_by_label("Nuevo mensaje").click();
    settle(&mut h);
    h.event(egui::Event::Text("ana@example.com".into()));
    settle(&mut h);
    assert_eq!(h.state().composer_body().unwrap_or_default().trim(), "", "no se escribió en el mensaje");
    assert!(h.query_all_by_value("ana@example.com").next().is_some(), "lo escrito va al campo «Para»");
}

/// Un clic de verdad: presionar en un cuadro y soltar en otro (así llega del ratón).
fn slow_click(h: &mut Harness<'_, DeskApp>, at: egui::Pos2) {
    h.event(egui::Event::PointerMoved(at));
    h.run_steps(1);
    h.event(egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    h.run_steps(1);
    h.event(egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    h.run_steps(1);
}

/// Regresión (dueño 2026-12-02): elegir una sugerencia de destinatario con el ratón dejaba lo
/// escrito como burbuja inválida, y la X de una burbuja no respondía al clic.
#[test]
fn recipient_suggestion_and_chip_x_work_with_the_mouse() {
    use egui::accesskit::Role;
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(sample_app(dir.path(), false), vec2(1440.0, 900.0));
    settle(&mut h);
    h.get_by_label("Nuevo mensaje").click();
    settle(&mut h);
    h.get_by_role_and_label(Role::TextInput, "Para").focus();
    h.run();
    h.event(egui::Event::Text("carmen".into()));
    settle(&mut h);
    let at = h.get_by_label_contains("carmen.brown@example.net").rect().center();
    slow_click(&mut h, at);
    settle(&mut h);
    assert_eq!(h.state().composer_to(), ["carmen.brown@example.net"], "la sugerencia elegida, nada más");

    let x = h.get_by_label("Quitar carmen.brown@example.net").rect().center();
    slow_click(&mut h, x);
    settle(&mut h);
    assert!(h.state().composer_to().is_empty(), "la X quita la burbuja");
}

/// Pedido del dueño (2026-12-02): una imagen dentro del texto del correo. «Insertar imagen…» la
/// pone en el cursor como imagen en línea y sale dentro del mensaje (`image/png` con su
/// `Content-ID`); si se borra del texto, ya no viaja.
#[test]
fn image_inside_the_message_body() {
    use egui::accesskit::Role;
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(sample_app(dir.path(), false), vec2(1440.0, 900.0));
    settle(&mut h);
    h.get_by_label("Nuevo mensaje").click();
    settle(&mut h);
    assert!(h.query_by_label_contains("Insertar imagen").is_some(), "el botón de la barra");
    let png = dir.path().join("plano.png");
    image::RgbaImage::from_pixel(60, 40, image::Rgba([20, 90, 160, 255])).save(&png).unwrap();
    h.state_mut().composer_insert_image(&png);
    settle(&mut h);
    let body = h.state().composer_body().unwrap();
    assert!(body.contains("](cid:img-"), "{body}");
    assert_eq!(h.state().composer_inline_images(), 1);

    h.get_by_role_and_label(Role::TextInput, "Para").focus();
    h.run_steps(1);
    h.event(egui::Event::Text("ana@example.com,".into()));
    settle(&mut h);
    h.get_by_role_and_label(Role::TextInput, "Asunto").focus();
    h.run_steps(1);
    h.event(egui::Event::Text("Con plano".into()));
    settle(&mut h);
    h.get_by_label("Enviar").click();
    settle(&mut h);
    let out = h.state().session.outbox_entries();
    assert_eq!(out.len(), 1);
    let blob = h.state().session.store().blobs().get(&out[0].draft_blob).unwrap();
    let queued = String::from_utf8_lossy(&blob);
    assert!(
        queued.contains("plano.png") && queued.contains("img-"),
        "la imagen va con el borrador: {}",
        &queued[..queued.len().min(400)]
    );
}

/// S1.12: «Revisar la ortografía al escribir» en Ajustes → Correo apaga el corrector de los
/// editores; los idiomas elegidos lo vuelven a crear con ellos.
#[test]
fn spell_check_can_be_turned_off_and_its_languages_chosen() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(sample_app(dir.path(), false), vec2(1440.0, 900.0));
    settle(&mut h);
    assert_eq!(h.state_mut().spell_languages_in_use(), Some(vec!["es".to_string(), "en".to_string()]));
    h.state_mut().demo_settings("mail", None);
    settle(&mut h);
    h.get_by_label_contains("Revisar la ortografía al escribir").click();
    settle(&mut h);
    assert!(!h.state().session.prefs.spell_check);
    assert_eq!(h.state_mut().spell_languages_in_use(), None, "apagado: los editores no revisan");
    h.get_by_label_contains("Revisar la ortografía al escribir").click();
    settle(&mut h);
    h.state_mut().session.prefs.spell_languages = vec!["en".into()];
    assert_eq!(h.state_mut().spell_languages_in_use(), Some(vec!["en".to_string()]), "otro idioma, otro corrector");
}

/// Regresión (dueño 2026-12-02): Ctrl+V con solo una imagen en el portapapeles. egui-winit se
/// queda con la tecla y manda `PasteImage`; el editor no lo atendía y la imagen se perdía.
#[test]
fn pasting_an_image_from_the_clipboard_into_a_message() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(sample_app(dir.path(), false), vec2(1440.0, 900.0));
    settle(&mut h);
    h.get_by_label("Nuevo mensaje").click();
    settle(&mut h);
    // El cursor en el cuerpo del mensaje.
    h.get_by_label("Mensaje").click();
    settle(&mut h);
    let img = egui::ColorImage::new([30, 20], vec![egui::Color32::from_rgb(200, 30, 30); 600]);
    h.event(egui::Event::PasteImage(std::sync::Arc::new(img)));
    settle(&mut h);
    let body = h.state().composer_body().unwrap();
    assert!(body.contains("](cid:img-"), "la imagen pegada en el texto: {body}");
    assert_eq!(h.state().composer_inline_images(), 1);
}
