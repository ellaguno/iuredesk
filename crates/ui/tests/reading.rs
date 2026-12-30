//! UX-3: leer cómodo. Panel contextual plegable (riel) y desplegable, «Abrir en ventana» por
//! comando y Mayús+Intro, lectura enfocada con Esc, zoom del cuerpo, y adjuntos que
//! se abren con la app del sistema (con confirmación para los ejecutables).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use egui::{Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use iuredesk_accounts::MemoryStore;
use iuredesk_engine::{OfflineTransport, Session, SessionConfig, ThemePref, Zone};
use iuredesk_model::{AttachmentMeta, MessageId};
use iuredesk_store::{Store, sample};
use iuredesk_ui::{DeskApp, Options};

static GPU: Mutex<()> = Mutex::new(());

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 21, 11, 20, 0).unwrap()
}

fn spanish() {
    iuredesk_ui::iurefficient_ui::lang::set_lang(iuredesk_ui::iurefficient_ui::lang::Lang::Es);
    iuredesk_engine::lang::set_lang(iuredesk_engine::lang::Lang::Es);
}

fn sample_store(dir: &std::path::Path) -> Store {
    spanish();
    let store = Store::open(dir).unwrap();
    sample::populate(&store, sample::DEFAULT_SEED, now()).unwrap();
    store
}

fn app_on(store: Store) -> DeskApp {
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
    s.set_conversations(false);
    DeskApp::new(s, Options { system_fonts: false, no_theme_watch: true, ..Default::default() })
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

/// Un mensaje cuyo remitente es un contacto (el panel contextual tiene algo que mostrar).
fn message_with_contact(h: &mut Harness<'_, DeskApp>) -> MessageId {
    let ids: Vec<MessageId> = h.state().session.rows().iter().take(200).map(|r| r.id).collect();
    for id in ids {
        if !h.state_mut().session.context_card(id).is_empty() {
            return id;
        }
    }
    panic!("el buzón de ejemplo no tiene mensajes de contactos");
}

fn focus(h: &mut Harness<'_, DeskApp>, id: MessageId) {
    h.state_mut().session.request_focus(id);
    settle(h);
    assert_eq!(h.state().session.focused(), Some(id));
}

#[test]
fn context_panel_collapses_to_a_rail_and_back() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(app_on(sample_store(dir.path())), vec2(1440.0, 900.0));
    settle(&mut h);
    let id = message_with_contact(&mut h);
    focus(&mut h, id);
    assert!(!h.state().session.prefs.context_collapsed);

    // Ventana ancha: columna con su botón de plegar en la cabecera.
    h.get_by_label_contains("Plegar el panel").click();
    settle(&mut h);
    assert!(h.state().session.prefs.context_collapsed, "plegado (se recuerda en las preferencias)");
    assert!(h.query_by_label_contains("Plegar el panel").is_none());
    // El riel: un clic lo despliega.
    h.get_by_label_contains("Mostrar el panel contextual").click();
    settle(&mut h);
    assert!(!h.state().session.prefs.context_collapsed);

    // El comando (paleta, atajo Ctrl+Shift+I) hace lo mismo.
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::I);
    settle(&mut h);
    assert!(h.state().session.prefs.context_collapsed);
}

#[test]
fn narrow_window_puts_the_context_in_a_strip() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(app_on(sample_store(dir.path())), vec2(1200.0, 860.0));
    settle(&mut h);
    let id = message_with_contact(&mut h);
    focus(&mut h, id);
    // Bajo 1300 px: franja compacta (sin columna ni riel).
    assert!(h.query_by_label_contains("Plegar el panel").is_none());
    assert!(h.query_by_label_contains("Mostrar el panel contextual").is_none());
    let strip = h.get_by_label("Contexto del mensaje");
    strip.click_accesskit();
    settle(&mut h);
    assert!(h.query_by_label_contains("Ocultar detalles").is_some(), "franja desplegada");
}

#[test]
fn open_in_window_by_command_and_keyboard() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(app_on(sample_store(dir.path())), vec2(1440.0, 900.0));
    settle(&mut h);
    let rows: Vec<MessageId> = h.state().session.rows().iter().take(4).map(|r| r.id).collect();
    focus(&mut h, rows[1]);

    let ctx = h.ctx.clone();
    h.state_mut().run(&ctx, "mail.open_window");
    settle(&mut h);
    assert_eq!(h.state().reader_windows(), vec![rows[1]]);
    // Sin backend de ventanas múltiples egui la dibuja dentro de la principal, con «Cerrar».
    assert!(h.query_by_label_contains("Cerrar ventana").is_some());
    // Otra vez el mismo mensaje: no se duplica.
    h.state_mut().run(&ctx, "mail.open_window");
    settle(&mut h);
    assert_eq!(h.state().reader_windows().len(), 1);

    // Mayús+Intro con otro mensaje: una segunda ventana.
    focus(&mut h, rows[2]);
    h.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
    settle(&mut h);
    assert_eq!(h.state().reader_windows(), vec![rows[1], rows[2]]);

    // «Siguiente» en la ventana cambia de mensaje.
    let next = h.query_all_by_label_contains("Mensaje siguiente").last().unwrap();
    next.click_accesskit();
    settle(&mut h);
    assert_eq!(h.state().reader_windows(), vec![rows[1], rows[3]]);

    // Cerrar es seguro: quedan las demás.
    h.query_all_by_label_contains("Cerrar ventana").next().unwrap().click_accesskit();
    settle(&mut h);
    assert_eq!(h.state().reader_windows().len(), 1);

    // Regresión: «Responder» desde la ventana abría el redactor dentro de la principal, escondido
    // detrás de la ventana del mensaje. Ahora va en su propia ventana.
    h.query_all_by_label("Responder").last().unwrap().click_accesskit();
    settle(&mut h);
    assert_eq!(h.state().composer_count(), 1);
    assert_eq!(h.state().composer_own_window(0), Some(true));
}

#[test]
fn focused_reading_hides_the_list_and_esc_returns() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(app_on(sample_store(dir.path())), vec2(1440.0, 900.0));
    settle(&mut h);
    let id = h.state().session.rows()[0].id;
    focus(&mut h, id);
    h.get_by_label_contains("Lectura enfocada").click();
    settle(&mut h);
    assert!(h.state().reading_focus());
    assert!(h.query_by_label("Nuevo mensaje").is_none(), "sin carpetas");
    h.key_press(Key::Escape);
    settle(&mut h);
    assert!(!h.state().reading_focus());
    assert!(h.query_by_label("Nuevo mensaje").is_some());

    // Zoom del cuerpo (solo en el correo): Ctrl + y Ctrl 0.
    h.key_press_modifiers(Modifiers::COMMAND, Key::Plus);
    settle(&mut h);
    assert_eq!(h.state().session.prefs.reading_zoom_pct, 110);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Num0);
    settle(&mut h);
    assert_eq!(h.state().session.prefs.reading_zoom_pct, 100);
}

/// Reemplaza el original de un mensaje por uno con estos adjuntos (nombre, tipo, base64).
fn with_files(store: &Store, id: MessageId, files: &[(&str, &str, &str)]) {
    let mut env = store.get_envelope(id).unwrap().unwrap();
    let mut raw = String::from(
        "From: a@example.com\r\nTo: b@example.com\r\nSubject: Adjuntos\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/mixed; boundary=\"XX\"\r\n\r\n--XX\r\nContent-Type: text/plain\r\n\r\nHola\r\n",
    );
    env.attachments.clear();
    for (name, mime, b64) in files {
        raw.push_str(&format!(
            "--XX\r\nContent-Type: {mime}; name=\"{name}\"\r\nContent-Disposition: attachment; filename=\"{name}\"\r\n\
             Content-Transfer-Encoding: base64\r\n\r\n{b64}\r\n"
        ));
        env.attachments.push(AttachmentMeta {
            filename: name.to_string(),
            mime_type: mime.to_string(),
            ..Default::default()
        });
    }
    raw.push_str("--XX--\r\n");
    env.has_attachments = true;
    store.put_message(env, raw.as_bytes()).unwrap();
}

#[test]
fn attachments_open_with_the_system_and_executables_ask_first() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let mut app = app_on(sample_store(dir.path()));
    app.set_attachment_cache(cache.path().to_path_buf());
    let mut h = harness(app, vec2(1440.0, 900.0));
    settle(&mut h);
    let id = h.state().session.rows()[0].id;
    // «%PDF-1.4 hola» y «MZ» (un ejecutable de Windows).
    with_files(
        h.state().session.store(),
        id,
        &[
            ("../informe final.pdf", "application/pdf", "JVBERi0xLjQgaG9sYQ=="),
            ("setup.exe", "application/octet-stream", "TVo="),
        ],
    );
    h.state_mut().session.retry_body(id);
    focus(&mut h, id);

    iuredesk_ui::capture_opened_urls();
    // Clic en el PDF: se escribe en la caché privada (nombre saneado) y se abre.
    h.get_by_label("Adjunto ../informe final.pdf").click();
    settle(&mut h);
    let opened = iuredesk_ui::opened_urls();
    assert_eq!(opened.len(), 1, "{opened:?}");
    let path = opened[0].strip_prefix("open:").unwrap();
    assert!(path.starts_with(&cache.path().display().to_string()) && path.ends_with("informe final.pdf"), "{path}");
    assert_eq!(std::fs::read(path).unwrap(), b"%PDF-1.4 hola");

    // El ejecutable pide confirmación y no se abre solo.
    h.get_by_label("Adjunto setup.exe").click();
    settle(&mut h);
    assert!(h.state().attachment_confirm_open());
    assert_eq!(iuredesk_ui::opened_urls().len(), 1, "nada se abrió aún");
    h.get_by_label("Cancelar").click();
    settle(&mut h);
    assert!(!h.state().attachment_confirm_open());
    assert_eq!(iuredesk_ui::opened_urls().len(), 1);
    // Clic derecho → «Abrir» → confirmar.
    h.get_by_label("Adjunto setup.exe").click_secondary();
    h.run();
    h.get_by_label("Abrir").click();
    settle(&mut h);
    assert!(h.state().attachment_confirm_open());
    h.get_by_label("Abrir de todos modos").click();
    settle(&mut h);
    let opened = iuredesk_ui::opened_urls();
    assert_eq!(opened.len(), 2, "{opened:?}");
    assert!(opened[1].starts_with("open:") && opened[1].ends_with("setup.exe"));
}

/// Regresión (dueño 2026-11-13): en una conversación, pulsar un mensaje anterior debe abrirlo
/// para leerlo (y volver a pulsarlo lo pliega).
#[test]
fn earlier_message_in_a_conversation_opens_on_click() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(app_on(sample_store(dir.path())), vec2(1440.0, 900.0));
    h.state_mut().session.set_conversations(true);
    settle(&mut h);
    let ids: Vec<MessageId> = h.state().session.rows().iter().take(400).map(|r| r.id).collect();
    let (id, first) = ids
        .into_iter()
        .find_map(|id| {
            let conv = h.state_mut().session.conversation(id);
            (conv.len() >= 3).then(|| (conv.last().unwrap().id, conv[0].clone()))
        })
        .expect("una conversación de tres o más");
    focus(&mut h, id);
    let addr = first.from[0].addr.clone();
    let name = first.from[0].name.clone().filter(|n| !n.is_empty()).unwrap_or(addr.clone());
    // UX-24: desplegado, el remitente abre su tarjeta (nombre, avatar y dirección); plegado no.
    let card = format!("Tarjeta de contacto de {name}");
    let cards = |h: &Harness<'_, DeskApp>| h.query_all_by_label(&card).count();
    let closed = cards(&h);
    let opened = |h: &Harness<'_, DeskApp>| cards(h) > closed;
    let label = format!("Mensaje de {name}");
    let headers: Vec<_> = h.query_all_by_label(&label).collect();
    assert!(!headers.is_empty(), "cabecera del mensaje anterior");
    // Clic de ratón de verdad sobre el nombre del remitente (texto de la cabecera).
    let header_rect = headers[0].rect();
    let name_rect = h
        .query_all_by_label(&name)
        .map(|n| n.rect())
        .find(|r| header_rect.contains_rect(*r))
        .expect("el nombre dentro de la cabecera");
    let at = name_rect.center();
    h.event(egui::Event::PointerMoved(at));
    h.run_steps(1);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(1);
    }
    settle(&mut h);
    assert!(opened(&h), "al pulsarlo se abre");
    // Volver a pulsarlo lo pliega.
    h.query_all_by_label(&label).next().unwrap().click();
    settle(&mut h);
    assert!(!opened(&h), "y se pliega");

    // En la ventana de lectura propia también (antes no miraba el clic y no se abría).
    let ctx = h.ctx.clone();
    h.state_mut().run(&ctx, "mail.open_window");
    settle(&mut h);
    assert_eq!(h.state().reader_windows(), vec![id]);
    let before = cards(&h);
    h.query_all_by_label(&label).last().expect("cabecera en la ventana").click();
    settle(&mut h);
    assert!(cards(&h) > before, "se abre en la ventana");
}

/// UX-22: el texto de un correo HTML (pintado como imagen) se selecciona arrastrando y se copia
/// con Ctrl+C; un clic suelto quita la selección.
#[test]
fn html_body_text_selects_and_copies() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let app = app_on(sample_store(dir.path()));
    let mut h = harness(app, vec2(1440.0, 900.0));
    settle(&mut h);
    let id = h.state().session.rows()[0].id;
    let env = h.state().session.store().get_envelope(id).unwrap().unwrap();
    let raw = "From: a@example.com\r\nTo: b@example.com\r\nSubject: Seleccionar\r\nMIME-Version: 1.0\r\n\
               Content-Type: text/html; charset=utf-8\r\n\r\n\
               <p style=\"font-size:22px;margin:0\">Texto para copiar del correo</p><p>Segunda línea</p>\r\n";
    h.state().session.store().put_message(env, raw.as_bytes()).unwrap();
    h.state_mut().session.retry_body(id);
    focus(&mut h, id);
    let body = h.get_by_label_contains("Texto para copiar").rect();
    // De la izquierda del cuerpo hasta abajo de todo: las dos líneas.
    let from = body.left_top() + vec2(2.0, 12.0);
    let to = body.left_bottom() + vec2(400.0, -2.0);
    let press = |h: &mut Harness<'_, DeskApp>, pos: egui::Pos2, pressed: bool| {
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        h.run_steps(1);
    };
    h.hover_at(from);
    h.run_steps(1);
    press(&mut h, from, true);
    for k in 1..=8 {
        h.event(egui::Event::PointerMoved(from + (to - from) * (k as f32 / 8.0)));
        h.run_steps(1);
    }
    press(&mut h, to, false);
    h.event(egui::Event::Copy);
    h.run_steps(1);
    let copied: Vec<String> = h
        .output()
        .platform_output
        .commands
        .iter()
        .filter_map(|c| match c {
            egui::OutputCommand::CopyText(t) => Some(t.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(copied, ["Texto para copiar del correo\nSegunda línea"], "{copied:?}");
    // Un clic suelto quita la selección: Ctrl+C ya no copia nada.
    h.hover_at(from);
    press(&mut h, from, true);
    press(&mut h, from, false);
    h.event(egui::Event::Copy);
    h.run_steps(1);
    assert!(!h.output().platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(_))));
}

/// UX-22 (regresión, dueño 2026-11-26): con el correo abierto a la vez en su ventana y en el panel,
/// cada render borraba la selección del otro y en el panel «se deseleccionaba de inmediato».
#[test]
fn selection_in_the_pane_survives_with_the_window_open() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let app = app_on(sample_store(dir.path()));
    let mut h = harness(app, vec2(1600.0, 900.0));
    settle(&mut h);
    let id = h.state().session.rows()[0].id;
    let env = h.state().session.store().get_envelope(id).unwrap().unwrap();
    let raw = "From: a@example.com\r\nTo: b@example.com\r\nSubject: Seleccionar\r\nMIME-Version: 1.0\r\n\
               Content-Type: text/html; charset=utf-8\r\n\r\n\
               <p style=\"font-size:22px;margin:0\">Texto para copiar del correo</p><p>Segunda línea</p>\r\n";
    h.state().session.store().put_message(env, raw.as_bytes()).unwrap();
    h.state_mut().session.retry_body(id);
    focus(&mut h, id);
    let ctx = h.ctx.clone();
    h.state_mut().run(&ctx, "mail.open_window");
    settle(&mut h);
    assert_eq!(h.state().reader_windows(), vec![id]);
    // Los dos cuerpos: el del panel (a la derecha) y el de la ventana, que flota encima de parte
    // del panel; el arrastre empieza en la parte del panel que queda a la vista.
    let mut bodies: Vec<egui::Rect> = h.get_all_by_label_contains("Texto para copiar").map(|n| n.rect()).collect();
    bodies.sort_by(|a, b| a.left().total_cmp(&b.left()));
    let (window, body) = (bodies[0], bodies[1]);
    // De derecha a izquierda, hasta poco después del borde de la ventana.
    let from = egui::pos2(body.right() - 20.0, body.top() + 12.0);
    let to = egui::pos2(window.right().max(body.left()) + 60.0, body.top() + 12.0);
    let press = |h: &mut Harness<'_, DeskApp>, pos: egui::Pos2, pressed: bool| {
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        h.run_steps(1);
    };
    h.hover_at(from);
    h.run_steps(1);
    press(&mut h, from, true);
    for k in 1..=8 {
        h.event(egui::Event::PointerMoved(from + (to - from) * (k as f32 / 8.0)));
        h.run_steps(1);
    }
    press(&mut h, to, false);
    // Unos cuadros después la selección sigue ahí.
    h.run_steps(10);
    h.event(egui::Event::Copy);
    h.run_steps(1);
    let copied: Vec<String> = h
        .output()
        .platform_output
        .commands
        .iter()
        .filter_map(|c| match c {
            egui::OutputCommand::CopyText(t) => Some(t.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(copied.len(), 1, "{copied:?}");
    assert!(!copied[0].is_empty() && "Texto para copiar del correo".ends_with(&copied[0]), "{copied:?}");
}

/// UX-23: Supr con el ratón sobre una fila que no es la elegida pide confirmación y borra solo esa;
/// la elegida sigue elegida y abierta. Cancelar no borra nada.
#[test]
fn delete_key_over_a_row_asks_and_deletes_that_one() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let app = app_on(sample_store(dir.path()));
    let mut h = harness(app, vec2(1440.0, 900.0));
    settle(&mut h);
    let rows: Vec<MessageId> = h.state().session.rows().iter().map(|r| r.id).take(8).collect();
    let open = rows[0];
    focus(&mut h, open);
    // Una fila visible con un asunto que no se repite (para apuntar a ella sin dudas).
    let subjects: Vec<String> =
        rows.iter().map(|id| h.state_mut().session.envelope(*id).unwrap().subject.clone()).collect();
    let k = (1..rows.len())
        .find(|&k| subjects.iter().filter(|s| **s == subjects[k]).count() == 1 && subjects[k] != subjects[0])
        .unwrap();
    let (other, subject) = (rows[k], subjects[k].clone());
    // Su fila en la lista (la columna del medio; el asunto también puede salir en «Hoy»).
    let row = h
        .query_all_by_label_contains(&subject)
        .map(|n| n.rect())
        .find(|r| r.left() > 280.0 && r.right() < 720.0)
        .unwrap_or_else(|| panic!("fila de «{subject}»"));
    let over = |h: &mut Harness<'_, DeskApp>| {
        h.hover_at(row.center());
        h.run_steps(2);
    };
    // Cancelar: nada cambia.
    over(&mut h);
    assert_eq!(h.state().hovered_message(), Some(other), "la fila bajo el ratón");
    h.key_press(Key::Delete);
    settle(&mut h);
    assert!(h.query_by_label_contains("¿Enviar a la papelera").is_some(), "el aviso dice cuál");
    h.get_by_label("Cancelar").click();
    settle(&mut h);
    assert!(!h.state_mut().session.in_trash(other));
    // Confirmar: solo ese, y la selección sigue.
    over(&mut h);
    h.key_press(Key::Delete);
    settle(&mut h);
    h.get_by_label("Eliminar").click();
    settle(&mut h);
    assert!(h.state_mut().session.in_trash(other));
    assert!(!h.state_mut().session.in_trash(open));
    assert_eq!(h.state().session.focused(), Some(open), "el abierto sigue abierto");
}

/// UX-40 (dueño 2026-12-11): al elegir una conversación, la lectura brinca al mensaje de su fila
/// (el último); antes la vista se quedaba donde estaba (en mensajes viejos) y no se veía cuál se
/// había abierto.
#[test]
fn choosing_a_message_jumps_to_it_in_the_conversation() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(app_on(sample_store(dir.path())), vec2(1440.0, 520.0));
    h.state_mut().session.set_conversations(true);
    settle(&mut h);
    let ids: Vec<MessageId> = h.state().session.rows().iter().take(400).map(|r| r.id).collect();
    let convs: Vec<_> = ids.into_iter().map(|id| (id, h.state_mut().session.conversation(id))).collect();
    let (row, conv) =
        convs.iter().max_by_key(|c| c.1.len()).filter(|c| c.1.len() >= 3).expect("una conversación de tres o más");
    let (single_row, single) = convs.iter().find(|c| c.1.len() == 1).expect("un mensaje suelto");
    // La cabecera en pantalla del mensaje `k` de `conv` (entre las de quien lo firma, por orden).
    let top_of = |h: &Harness<'_, DeskApp>, conv: &[iuredesk_model::MessageEnvelope], k: usize| {
        let from = &conv[k].from[0];
        let name = from.name.clone().filter(|n| !n.is_empty()).unwrap_or(from.addr.clone());
        let label = format!("Mensaje de {name}");
        let same_before = conv[..k].iter().filter(|e| e.from[0].addr == from.addr).count();
        let mut tops: Vec<f32> = h.query_all_by_label(&label).map(|n| n.rect().top()).collect();
        tops.sort_by(f32::total_cmp);
        tops[same_before]
    };
    // Un mensaje solo: dónde empieza la lectura.
    focus(&mut h, *single_row);
    let start = top_of(&h, single, 0);
    // La conversación: la cabecera de su último mensaje queda arriba y los anteriores, por encima.
    let last = conv.iter().position(|e| e.id == *row).expect("el mensaje de la fila");
    assert!(last >= 2, "la fila es de los últimos");
    focus(&mut h, *row);
    let at = top_of(&h, conv, last);
    // (La conversación lleva un renglón más en su cabecera: «N mensajes en esta conversación».)
    assert!((at - start).abs() < 40.0, "el mensaje elegido queda arriba: {at} (el principio: {start})");
    assert!(top_of(&h, conv, 0) < start - 40.0, "los anteriores se van hacia arriba");
    // De vuelta al mensaje solo: otra vez desde arriba (la vista no hereda el desplazamiento).
    focus(&mut h, *single_row);
    let again = top_of(&h, single, 0);
    assert!((again - start).abs() < 2.0, "{again} / {start}");
}

/// PLAN.md §9: un correo de un dominio que imita al de alguien a quien el usuario le escribe se
/// lee con un aviso arriba; uno de esa persona, sin él.
#[test]
fn a_sender_imitating_a_known_one_shows_a_warning() {
    use iuredesk_model::{FolderRole, Mailbox, MessageEnvelope};

    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let store = sample_store(dir.path());
    // Alguien del buzón de ejemplo a quien se le escribió, con un dominio de nombre largo.
    let known = store
        .people_usage()
        .unwrap()
        .into_iter()
        .filter(|p| p.sent > 0)
        .find(|p| p.addr.rsplit_once('@').is_some_and(|(_, d)| d.split('.').next().is_some_and(|b| b.len() >= 5)))
        .expect("el buzón de ejemplo tiene a quién se le escribe");
    let (local, domain) = known.addr.rsplit_once('@').unwrap();
    let (base, rest) = domain.split_once('.').unwrap();
    let fake_domain = format!("{base}s.{rest}");
    let inbox = store.all_folders().unwrap().into_iter().find(|f| f.role == FolderRole::Inbox).unwrap();
    let fake = MessageEnvelope {
        account: inbox.account,
        folder: inbox.id,
        message_id: Some("falso@phish.example".into()),
        from: vec![Mailbox::new(known.name.clone(), format!("{local}@{fake_domain}"))],
        to: vec![Mailbox::addr("yo@example.com")],
        subject: "Urgente: actualiza tus datos de pago".into(),
        date: now(),
        preview: "Tu cuenta será suspendida si no confirmas hoy.".into(),
        ..Default::default()
    };
    let fake_id = store.put_message(fake, b"Subject: x\r\n\r\nTu cuenta sera suspendida.\r\n").unwrap();

    let mut h = harness(app_on(store), vec2(1440.0, 900.0));
    settle(&mut h);
    focus(&mut h, fake_id);
    // El índice de personas llega en segundo plano.
    let start = Instant::now();
    while h.query_all_by_label_contains("Cuidado:").next().is_none() && start.elapsed() < Duration::from_secs(20) {
        settle(&mut h);
    }
    // Con el nombre de esa persona, el aviso dice desde dónde suele escribir.
    let labels: Vec<String> = h.query_all_by_label_contains("Cuidado:").map(|n| format!("{n:?}")).collect();
    let text = labels.join(" | ");
    assert!(text.contains("normalmente te escribe desde") && text.contains(&fake_domain), "{text}");
    if let Ok(dir) = std::env::var("IUREDESK_SHOT_DIR") {
        h.render().unwrap().save(std::path::Path::new(&dir).join("sender-warning.png")).unwrap();
    }
}

/// Dueño 2026-12-17: los adjuntos, a la mano en la barra del mensaje («📎 2 adjuntos»), sin bajar
/// por el correo para descubrir si trae. Del menú se abren (un ejecutable pregunta igual), se
/// guardan, y «Ver en el mensaje» lleva la lectura hasta ellos. Sin adjuntos, no hay botón.
#[test]
fn attachments_are_one_click_away_from_the_bar() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let mut app = app_on(sample_store(dir.path()));
    app.set_attachment_cache(cache.path().to_path_buf());
    let mut h = harness(app, vec2(1440.0, 900.0));
    settle(&mut h);
    let id = h.state().session.rows()[0].id;
    with_files(
        h.state().session.store(),
        id,
        &[("acta.pdf", "application/pdf", "JVBERi0xLjQgaG9sYQ=="), ("setup.exe", "application/octet-stream", "TVo=")],
    );
    h.state_mut().session.retry_body(id);
    focus(&mut h, id);

    iuredesk_ui::capture_opened_urls();
    h.get_by_label("2 adjuntos").click();
    h.run();
    h.get_by_label_contains("acta.pdf  ·").click();
    settle(&mut h);
    let opened = iuredesk_ui::opened_urls();
    assert_eq!(opened.len(), 1, "{opened:?}");
    assert!(opened[0].starts_with("open:") && opened[0].ends_with("acta.pdf"));
    // Desde la barra, un ejecutable también pide confirmación.
    h.get_by_label("2 adjuntos").click();
    h.run();
    h.get_by_label_contains("setup.exe  ·").click();
    settle(&mut h);
    assert!(h.state().attachment_confirm_open());
    h.get_by_label("Cancelar").click();
    settle(&mut h);
    assert_eq!(iuredesk_ui::opened_urls().len(), 1);
    // «Guardar todos…» está en el menú; «Ver en el mensaje» baja hasta los adjuntos.
    h.get_by_label("2 adjuntos").click();
    h.run();
    assert!(h.query_all_by_label("Guardar todos…").count() >= 2, "en el menú y bajo el mensaje");
    h.get_by_label("Ver en el mensaje").click();
    settle(&mut h);
    assert!(!h.state().attachment_jump_pending(), "la lectura llegó a los adjuntos");

    // Una conversación sin adjuntos no muestra el botón y el comando lo dice.
    let rows: Vec<MessageId> = h.state().session.rows().iter().map(|r| r.id).collect();
    let plain = rows
        .into_iter()
        .find(|m| h.state_mut().session.conversation(*m).iter().all(|e| !e.has_attachments))
        .expect("el ejemplo tiene conversaciones sin adjuntos");
    focus(&mut h, plain);
    assert!(h.query_by_label("1 adjunto").is_none() && h.query_all_by_label_contains(" adjuntos").next().is_none());
    let ctx = h.ctx.clone();
    h.state_mut().run(&ctx, "mail.attachments");
    settle(&mut h);
    assert!(h.query_all_by_label_contains("no tiene adjuntos").next().is_some());
}

/// UX-40 (dueño 2026-12-30: «al picar una liga en un correo no sale la opción de copiar la liga»):
/// el enlace se buscaba bajo el puntero en cada cuadro y se perdía al ir hacia el menú. En HTML y en
/// texto plano, «Copiar enlace» sigue ahí y copia; en texto plano un clic además lo abre.
#[test]
fn right_click_on_a_link_offers_to_copy_it() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let button = |h: &mut Harness<'_, DeskApp>, pos: egui::Pos2, button: egui::PointerButton| {
        h.hover_at(pos);
        h.run_steps(1);
        let mut copied = Vec::new();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE });
            h.run_steps(1);
            copied.extend(h.output().platform_output.commands.iter().filter_map(|c| match c {
                egui::OutputCommand::CopyText(t) => Some(t.clone()),
                _ => None,
            }));
        }
        copied
    };
    let html = "<p style=\"font-size:22px;margin:0\"><a href=\"https://x.mx/a?b=1\">Liga para copiar</a></p>";
    let plain = "https://x.mx/a?b=1 es la Liga para copiar";
    for (kind, body) in [("html", html), ("plain", plain)] {
        let dir = tempfile::tempdir().unwrap();
        let mut h = harness(app_on(sample_store(dir.path())), vec2(1440.0, 900.0));
        settle(&mut h);
        iuredesk_ui::capture_opened_urls();
        let id = h.state().session.rows()[0].id;
        let env = h.state().session.store().get_envelope(id).unwrap().unwrap();
        let raw = format!(
            "From: a@example.com\r\nTo: b@example.com\r\nSubject: Ligas\r\nMIME-Version: 1.0\r\n\
             Content-Type: text/{kind}; charset=utf-8\r\n\r\n{body}\r\n"
        );
        h.state().session.store().put_message(env, raw.as_bytes()).unwrap();
        h.state_mut().session.retry_body(id);
        focus(&mut h, id);
        let at = h.get_by_label_contains("Liga para copiar").rect().left_top() + vec2(30.0, 12.0);
        button(&mut h, at, egui::PointerButton::Secondary);
        h.run_steps(3);
        assert!(h.query_by_label("https://x.mx/a?b=1").is_none(), "la dirección no tapa el menú");
        let copy = h.get_by_label("Copiar enlace").rect().center();
        // El puntero llega al menú y se queda ahí unos cuadros.
        h.hover_at(copy);
        h.run_steps(5);
        assert_eq!(button(&mut h, copy, egui::PointerButton::Primary), ["https://x.mx/a?b=1"], "{kind}");
        h.run_steps(3);
        assert!(h.query_by_label("Copiar enlace").is_none(), "el menú se cierra");
        assert!(iuredesk_ui::opened_urls().is_empty(), "copiar no abre");
        button(&mut h, at, egui::PointerButton::Primary);
        h.run_steps(3);
        assert_eq!(iuredesk_ui::opened_urls(), ["https://x.mx/a?b=1"], "{kind}");
        // Fuera del enlace, el menú no lo ofrece.
        button(&mut h, at + vec2(300.0, 0.0), egui::PointerButton::Secondary);
        h.run_steps(3);
        assert!(h.query_by_label("Copiar enlace").is_none(), "{kind}");
    }
}
