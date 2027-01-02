//! Interfaz de escritorio egui (capa L6): riel de módulos, carpetas con el panel «Hoy», lista
//! virtual densa, lectura (HTML con `html-view` en segundo plano), panel contextual, calendario,
//! contactos, notas, tareas, paleta de comandos, asistente de alta y redactor. PLAN.md §6.
//!
//! La UI no guarda datos: lee de [`iuredesk_engine::Session`] y despacha comandos por id.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unimplemented,
    clippy::todo,
    clippy::unreachable
)]

mod app;
mod assistant;
mod attach_ui;
mod avatars;
mod calendar;
mod compose;
mod compose_images;
mod contact_editor;
mod crash_ui;
mod dedup_ui;
mod diagnostics;
mod diagram_ui;
mod event_editor;
mod files;
mod header;
mod html;
mod import_ui;
mod invitation;
mod iure;
mod iure_badge;
mod links;
mod local_files;
mod mail;
mod mail_drag;
mod md_body;
mod meeting;
mod note_diagrams;
mod note_preview;
mod onboarding;
mod opened;
mod person;
mod pim;
mod project_task_ui;
mod reader;
mod recording_ui;
mod reminders;
mod remote_images_ui;
mod rules_ui;
mod security_ui;
mod server_form;
mod settings;
mod shortcuts_ui;
mod suite_ui;
mod task_board;
mod task_editor;
mod today;
mod today_bg;
mod today_news;
mod today_projects;
mod today_weather;
mod transcript_ui;
mod update_ui;
mod widgets;

pub use app::{DeskApp, Incoming, Notifier, Options};
pub use diagnostics::FrameSummary;
pub use header::{ButtonLayout, ControlStyle, WindowButton, WindowChrome};
pub use iurefficient_ui;

thread_local! {
    /// Enlaces «abiertos» en este hilo cuando una prueba los captura (no se lanza el navegador).
    static CAPTURED_URLS: std::cell::RefCell<Option<Vec<String>>> = const { std::cell::RefCell::new(None) };
}

/// Pruebas: desde ahora, en este hilo, [`open_url`] guarda los enlaces en vez de abrirlos.
#[doc(hidden)]
pub fn capture_opened_urls() {
    CAPTURED_URLS.with(|c| *c.borrow_mut() = Some(Vec::new()));
}

/// Pruebas: los enlaces que se habrían abierto desde [`capture_opened_urls`].
#[doc(hidden)]
pub fn opened_urls() -> Vec<String> {
    CAPTURED_URLS.with(|c| c.borrow().clone().unwrap_or_default())
}

/// Si una prueba captura lo abierto, guarda `what` y devuelve `true` (no se lanza nada).
pub(crate) fn capture(what: String) -> bool {
    CAPTURED_URLS.with(|c| c.borrow_mut().as_mut().map(|v| v.push(what))).is_some()
}

/// Abre un enlace con el manejador del sistema (solo `http`, `https` y `mailto`; en Linux,
/// `xdg-open` y después `gio`). Nunca bloquea. `false` si no se pudo lanzar.
pub fn open_url(href: &str) -> bool {
    let h = href.trim();
    let lower = h.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:")) {
        return false;
    }
    let captured = CAPTURED_URLS.with(|c| {
        c.borrow_mut().as_mut().map(|v| {
            v.push(h.to_string());
        })
    });
    if captured.is_some() {
        return true;
    }
    iuredesk_desktop::launch::open_detached(h).is_ok()
}
