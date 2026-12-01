//! R1.2: icono de IureDesk en la bandeja del sistema, con «Abrir IureDesk», «Nuevo mensaje» y
//! «Salir», y los no leídos en el texto emergente.
//!
//! - **Linux**: StatusNotifierItem por D-Bus con `ksni` (Rust puro sobre zbus; sin GTK ni
//!   libappindicator). Lo muestran KDE, Xfce, Cinnamon, Budgie y GNOME con la extensión
//!   AppIndicator; sin quien lo muestre, el icono simplemente no aparece.
//! - **Windows**: `Shell_NotifyIcon` (necesita el bucle de mensajes de la ventana, que ya corre).
//! - **macOS**: `NSStatusItem` en la barra de menús; hay que crearlo en el hilo principal con el
//!   bucle de eventos ya en marcha (por eso se crea al crear la app de eframe, no antes).
//!
//! Los clics llegan por [`OnTray`] desde otro hilo; la app los atiende en su siguiente cuadro.

use std::sync::Arc;

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

/// Lo que se pidió desde la bandeja.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayEvent {
    /// Traer la ventana al frente (también el clic izquierdo en el icono, en Windows).
    Open,
    /// Abrir el redactor.
    NewMessage,
    /// Cerrar IureDesk de verdad (aunque «Seguir en la bandeja» esté puesto).
    Quit,
}

/// Recibe lo que se pidió en la bandeja (desde otro hilo).
pub type OnTray = Arc<dyn Fn(TrayEvent) + Send + Sync>;

/// Textos del menú y del texto emergente.
#[derive(Clone, Debug)]
pub struct TrayLabels {
    pub open: String,
    pub new_message: String,
    pub quit: String,
}

const ID_OPEN: &str = "iuredesk-open";
const ID_NEW: &str = "iuredesk-new";
const ID_QUIT: &str = "iuredesk-quit";

/// El icono en la bandeja (se quita al soltarlo).
pub struct Tray {
    icon: TrayIcon,
    unread: Option<u64>,
}

/// Evento del menú según su id.
pub fn menu_event(id: &str) -> Option<TrayEvent> {
    match id {
        ID_OPEN => Some(TrayEvent::Open),
        ID_NEW => Some(TrayEvent::NewMessage),
        ID_QUIT => Some(TrayEvent::Quit),
        _ => None,
    }
}

/// Texto emergente con los no leídos.
pub fn tooltip(unread: u64, spanish: bool) -> String {
    match (unread, spanish) {
        (0, _) => "IureDesk".to_string(),
        (1, true) => "IureDesk · 1 sin leer".to_string(),
        (1, false) => "IureDesk · 1 unread".to_string(),
        (n, true) => format!("IureDesk · {n} sin leer"),
        (n, false) => format!("IureDesk · {n} unread"),
    }
}

impl Tray {
    /// Pone el icono (`rgba` de `side`×`side`). `None` si el sistema no lo permite. Llamar en el
    /// hilo principal con el bucle de eventos en marcha.
    pub fn start(rgba: Vec<u8>, side: u32, labels: &TrayLabels, on: OnTray) -> Option<Tray> {
        let icon = Icon::from_rgba(rgba, side, side).ok()?;
        let menu = Menu::new();
        let open = MenuItem::with_id(ID_OPEN, &labels.open, true, None);
        let new = MenuItem::with_id(ID_NEW, &labels.new_message, true, None);
        let quit = MenuItem::with_id(ID_QUIT, &labels.quit, true, None);
        menu.append_items(&[&open, &new, &PredefinedMenuItem::separator(), &quit]).ok()?;
        let on_menu = Arc::clone(&on);
        let handler: tray_icon::menu::MenuEventHandler = Arc::new(move |e: MenuEvent| {
            if let Some(ev) = menu_event(e.id.as_ref()) {
                on_menu(ev);
            }
        });
        MenuEvent::set_event_handler(Some(handler));
        // Clic izquierdo en el icono (Windows; en macOS y Linux abre el menú): traer la ventana.
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                on(TrayEvent::Open);
            }
        }));
        let icon = TrayIconBuilder::new()
            .with_id("iuredesk")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(!cfg!(windows))
            .with_tooltip("IureDesk")
            .with_title("")
            .with_icon(icon)
            .build()
            .ok()?;
        Some(Tray { icon, unread: None })
    }

    /// Actualiza el texto emergente con los no leídos (solo si cambió).
    pub fn set_unread(&mut self, unread: u64, spanish: bool) {
        if self.unread == Some(unread) {
            return;
        }
        self.unread = Some(unread);
        let _ = self.icon.set_tooltip(Some(tooltip(unread, spanish)));
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        MenuEvent::set_event_handler(None);
        TrayIconEvent::set_event_handler(None::<fn(TrayIconEvent)>);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_ids_and_tooltip() {
        assert_eq!(menu_event(ID_OPEN), Some(TrayEvent::Open));
        assert_eq!(menu_event(ID_NEW), Some(TrayEvent::NewMessage));
        assert_eq!(menu_event(ID_QUIT), Some(TrayEvent::Quit));
        assert_eq!(menu_event("otro"), None);
        assert_eq!(tooltip(0, true), "IureDesk");
        assert_eq!(tooltip(1, true), "IureDesk · 1 sin leer");
        assert_eq!(tooltip(12, false), "IureDesk · 12 unread");
    }
}
