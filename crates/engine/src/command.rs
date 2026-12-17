//! «Todo es un comando»: id estable, etiquetas en/es, icono, grupo y atajo por esquema. Menús,
//! barra de acciones, atajos y paleta despachan por id con [`crate::Session::run`]; las llamadas
//! programáticas nunca abren diálogos (devuelven un [`crate::Outcome`] que la UI interpreta).

use crate::prefs::ShortcutScheme;

/// Una combinación de teclas. `key` es el nombre de tecla de egui (`"R"`, `"Delete"`, `"Num1"`,
/// `"Slash"`…), así el motor no depende de egui y la UI la traduce con `Key::from_name`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Chord {
    /// Ctrl en Linux/Windows, ⌘ en macOS.
    pub command: bool,
    /// Ctrl además de ⌘ (solo tiene sentido en macOS; fuera de él equivale a `command`).
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: &'static str,
}

impl Chord {
    /// Tecla sola (atajos de una letra estilo Gmail).
    pub const fn key(key: &'static str) -> Chord {
        Chord { command: false, ctrl: false, shift: false, alt: false, key }
    }
    pub const fn cmd(key: &'static str) -> Chord {
        Chord { command: true, ctrl: false, shift: false, alt: false, key }
    }
    pub const fn cmd_shift(key: &'static str) -> Chord {
        Chord { command: true, ctrl: false, shift: true, alt: false, key }
    }
    pub const fn cmd_alt(key: &'static str) -> Chord {
        Chord { command: true, ctrl: false, shift: false, alt: true, key }
    }
    pub const fn cmd_ctrl(key: &'static str) -> Chord {
        Chord { command: true, ctrl: true, shift: false, alt: false, key }
    }
    pub const fn shift(key: &'static str) -> Chord {
        Chord { command: false, ctrl: false, shift: true, alt: false, key }
    }

    /// ¿Lleva modificadores? Los atajos de una tecla no se disparan mientras se escribe.
    pub fn has_modifier(&self) -> bool {
        self.command || self.ctrl || self.alt
    }

    /// Texto para mostrar: `Ctrl+Shift+R` (o `⌘⇧R` en macOS).
    pub fn label(&self, mac: bool) -> String {
        self.label_in(mac, crate::lang::spanish())
    }

    /// [`Chord::label`] en un idioma dado (la guía de uso se genera en los dos).
    pub fn label_in(&self, mac: bool, spanish: bool) -> String {
        let key = key_label(self.key, self.shift, spanish);
        let shift_in_key = self.shift && key != key_label(self.key, false, spanish);
        if mac {
            let mut s = String::new();
            if self.ctrl {
                s.push('⌃');
            }
            if self.alt {
                s.push('⌥');
            }
            if self.shift && !shift_in_key {
                s.push('⇧');
            }
            if self.command {
                s.push('⌘');
            }
            s.push_str(&key);
            s
        } else {
            let mut parts: Vec<String> = Vec::new();
            if self.command || self.ctrl {
                parts.push("Ctrl".into());
            }
            if self.alt {
                parts.push("Alt".into());
            }
            if self.shift && !shift_in_key {
                parts.push("Shift".into());
            }
            parts.push(key);
            parts.join("+")
        }
    }
}

/// Nombre visible de una tecla de egui.
fn key_label(key: &str, shift: bool, spanish: bool) -> String {
    let pick = |en: &'static str, es: &'static str| if spanish { es } else { en };
    match key {
        "Num0" | "Num1" | "Num2" | "Num3" | "Num4" | "Num5" | "Num6" | "Num7" | "Num8" | "Num9" => {
            let d = key.trim_start_matches("Num");
            if shift && d == "3" {
                return "#".into();
            }
            d.to_string()
        }
        "Delete" => pick("Del", "Supr").into(),
        "Backspace" => pick("Backspace", "Retroceso").into(),
        "Insert" => pick("Ins", "Insert").into(),
        "Enter" => "Enter".into(),
        "Escape" => "Esc".into(),
        "Slash" => "/".into(),
        "Plus" => "+".into(),
        "Minus" => "-".into(),
        "Comma" => ",".into(),
        "Period" => ".".into(),
        other => other.to_string(),
    }
}

/// Grupo del comando (sugerencia en la paleta).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    Mail,
    Calendar,
    Navigate,
    View,
    Assistant,
    App,
}

impl Group {
    pub fn label(self) -> &'static str {
        match self {
            Group::Mail => crate::lang::pick("Mail", "Correo"),
            Group::Calendar => crate::lang::pick("Calendar", "Calendario"),
            Group::Navigate => crate::lang::pick("Go to", "Ir a"),
            Group::View => crate::lang::pick("View", "Vista"),
            Group::Assistant => crate::lang::pick("Assistant", "Asistente"),
            Group::App => "IureDesk",
        }
    }
}

/// Definición de un comando.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandSpec {
    pub id: &'static str,
    pub en: &'static str,
    pub es: &'static str,
    /// Nombre del icono del ui-kit (`Icon::named`).
    pub icon: &'static str,
    pub group: Group,
    /// Palabras extra para la paleta (sinónimos en los dos idiomas).
    pub keywords: &'static str,
}

impl CommandSpec {
    /// Etiqueta en el idioma actual.
    pub fn label(&self) -> &'static str {
        crate::lang::pick(self.en, self.es)
    }
}

const fn c(
    id: &'static str,
    en: &'static str,
    es: &'static str,
    icon: &'static str,
    group: Group,
    keywords: &'static str,
) -> CommandSpec {
    CommandSpec { id, en, es, icon, group, keywords }
}

/// Todos los comandos.
pub const COMMANDS: &[CommandSpec] = &[
    c("mail.new", "New message", "Nuevo mensaje", "mail", Group::Mail, "compose write redactar escribir correo"),
    c("mail.reply", "Reply", "Responder", "reply", Group::Mail, "answer contestar"),
    c("mail.reply_all", "Reply all", "Responder a todos", "reply_all", Group::Mail, "answer all contestar todos"),
    c("mail.forward", "Forward", "Reenviar", "forward", Group::Mail, "fwd reenvio"),
    c("mail.archive", "Archive", "Archivar", "archive", Group::Mail, "archivo done listo"),
    c("mail.delete", "Delete", "Eliminar", "trash", Group::Mail, "trash remove borrar papelera"),
    c(
        "mail.toggle_read",
        "Mark as read / unread",
        "Marcar como leído / no leído",
        "check",
        Group::Mail,
        "read unread leido",
    ),
    // Explícitos (para varios mensajes a la vez, donde «alternar» no dice qué pasará).
    c("mail.mark_read", "Mark as read", "Marcar como leído", "check", Group::Mail, "read leido visto"),
    c("mail.mark_unread", "Mark as unread", "Marcar como no leído", "mail", Group::Mail, "unread no leido nuevo"),
    // UX-24: las personas (tarjeta flotante); con `:dirección`, de esa persona.
    c(
        "mail.from_sender",
        "Messages from this sender",
        "Correos de este remitente",
        "search",
        Group::Mail,
        "from sender person contact de remitente persona buscar",
    ),
    c(
        "mail.select_sender",
        "Select messages from this sender",
        "Seleccionar los correos de este remitente",
        "check",
        Group::Mail,
        "select sender person seleccionar remitente persona todos",
    ),
    // UX-28: pasos rápidos (`mail.quick_step:<n>`, del 1 en adelante; se arman en Ajustes → Correo).
    c(
        "mail.quick_step",
        "Quick step…",
        "Paso rápido…",
        "bolt",
        Group::Mail,
        "quick step steps several actions one click paso rapido pasos varias acciones un clic",
    ),
    // UX-28: silenciar una conversación, como en Gmail.
    c(
        "mail.mute",
        "Mute conversation",
        "Silenciar conversación",
        "bell",
        Group::Mail,
        "mute ignore silence thread conversation noisy silenciar ignorar conversacion hilo",
    ),
    c(
        "mail.unmute",
        "Unmute conversation",
        "Dejar de silenciar",
        "bell",
        Group::Mail,
        "unmute silence thread conversation quitar silencio conversacion hilo",
    ),
    // UX-28: «limpiar remitente», como el Barrido de Outlook.
    c(
        "mail.sweep_sender",
        "Clean up sender (archive all but the latest)",
        "Limpiar remitente (archivar todo menos el último)",
        "archive",
        Group::Mail,
        "sweep clean up sender newsletter archive old barrido limpiar remitente boletin archivar viejos",
    ),
    // UX-26: atajos de Gmail que faltaban.
    c("mail.next", "Next message", "Mensaje siguiente", "chevron-down", Group::Mail, "next down siguiente abajo j"),
    c("mail.prev", "Previous message", "Mensaje anterior", "chevron-up", Group::Mail, "previous up anterior arriba k"),
    c(
        "mail.back_to_list",
        "Back to the message list",
        "Volver a la lista de correos",
        "list",
        Group::Mail,
        "back list volver lista u",
    ),
    c(
        "mail.toggle_select",
        "Select / unselect this message",
        "Seleccionar / quitar este mensaje",
        "check",
        Group::Mail,
        "select toggle seleccionar marcar x",
    ),
    c("mail.spam", "Report spam", "Es spam", "junk", Group::Mail, "spam junk no deseado correo basura"),
    c("mail.go.inbox", "Go to Inbox", "Ir a Recibidos", "inbox", Group::Navigate, "go inbox ir entrada recibidos"),
    c(
        "mail.go.flagged",
        "Go to Flagged",
        "Ir a Marcados",
        "flag",
        Group::Navigate,
        "go starred flagged ir destacados marcados",
    ),
    c("mail.go.sent", "Go to Sent", "Ir a Enviados", "send", Group::Navigate, "go sent ir enviados"),
    c("mail.go.drafts", "Go to Drafts", "Ir a Borradores", "drafts", Group::Navigate, "go drafts ir borradores"),
    // P.9: cifrar los datos de este equipo (se aplica al volver a abrir).
    c(
        "app.encrypt_data",
        "Encrypt the data on this computer",
        "Cifrar los datos de este equipo",
        "lock",
        Group::App,
        "encrypt encryption local data privacy security cifrar cifrado datos privacidad seguridad",
    ),
    c(
        "app.decrypt_data",
        "Stop encrypting the data on this computer",
        "Dejar de cifrar los datos de este equipo",
        "lock",
        Group::App,
        "decrypt encryption local data privacy descifrar cifrado datos privacidad",
    ),
    c(
        "help.shortcuts",
        "Keyboard shortcuts",
        "Atajos de teclado",
        "info",
        Group::App,
        "shortcuts keys help atajos teclas ayuda",
    ),
    // UX-25: selección por criterio (el desplegable «Seleccionar» de la lista; `*a`, `*n`, `*u`).
    c("mail.select.all", "Select all", "Seleccionar todos", "check", Group::Mail, "select all seleccionar todo"),
    c(
        "mail.select.none",
        "Select none",
        "No seleccionar ninguno",
        "close",
        Group::Mail,
        "deselect clear quitar selección ninguno",
    ),
    c("mail.select.read", "Select read", "Seleccionar leídos", "check", Group::Mail, "select read seleccionar leidos"),
    c(
        "mail.select.unread",
        "Select unread",
        "Seleccionar no leídos",
        "mail",
        Group::Mail,
        "select unread seleccionar no leidos",
    ),
    c(
        "mail.select.flagged",
        "Select flagged",
        "Seleccionar con seguimiento",
        "flag",
        Group::Mail,
        "select starred flagged seleccionar destacados",
    ),
    c(
        "mail.select.unflagged",
        "Select unflagged",
        "Seleccionar sin seguimiento",
        "flag",
        Group::Mail,
        "select unstarred seleccionar sin destacar",
    ),
    c(
        "mail.toggle_flag",
        "Flag / unflag",
        "Marcar / quitar seguimiento",
        "flag",
        Group::Mail,
        "star follow up destacar bandera",
    ),
    c(
        "contacts.delete",
        "Delete contacts",
        "Eliminar contactos",
        "trash",
        Group::App,
        "contacts people remove borrar eliminar personas",
    ),
    // UX-10: crear y editar contactos (el editor lo abre la UI).
    c(
        "contacts.new",
        "New contact",
        "Nuevo contacto",
        "person",
        Group::App,
        "contact add person nuevo contacto persona",
    ),
    // F5.1: grupos de contactos (listas de distribución).
    c(
        "contacts.new_group",
        "New contact group",
        "Nuevo grupo de contactos",
        "contacts",
        Group::App,
        "group list distribution grupo lista distribución contactos",
    ),
    c(
        "contacts.edit",
        "Edit contact…",
        "Editar contacto…",
        "rename",
        Group::App,
        "contact edit person editar contacto",
    ),
    // P.11: contactos duplicados.
    c(
        "contacts.duplicates",
        "Find duplicate contacts…",
        "Buscar contactos duplicados…",
        "contacts",
        Group::App,
        "duplicate dedup merge clean repeated duplicados repetidos fusionar limpiar unificar",
    ),
    c(
        "contacts.merge",
        "Merge selected contacts",
        "Fusionar contactos seleccionados",
        "contacts",
        Group::App,
        "merge combine join duplicate fusionar combinar unir duplicado",
    ),
    c(
        "contacts.merge_duplicates",
        "Merge all duplicate contacts",
        "Fusionar todos los contactos duplicados",
        "contacts",
        Group::App,
        "merge all duplicates dedup fusionar todos duplicados repetidos",
    ),
    // F5.4: imprimir / PDF y correo seguro (los atiende la UI).
    c("print.message", "Print…", "Imprimir…", "print", Group::Mail, "print imprimir impresora"),
    c("print.message_pdf", "Save as PDF…", "Guardar como PDF…", "export", Group::Mail, "pdf export exportar guardar"),
    c(
        "print.agenda",
        "Print calendar…",
        "Imprimir calendario…",
        "print",
        Group::App,
        "print agenda week semana imprimir",
    ),
    c(
        "print.agenda_pdf",
        "Save calendar as PDF…",
        "Guardar calendario como PDF…",
        "export",
        Group::App,
        "pdf agenda week semana exportar",
    ),
    c(
        "security.keys",
        "Encryption keys…",
        "Claves de cifrado…",
        "lock",
        Group::App,
        "pgp openpgp smime s/mime key clave firma cifrado certificado autocrypt",
    ),
    c("mail.move", "Move to folder…", "Mover a carpeta…", "folder", Group::Mail, "move file mover carpeta"),
    c("mail.search", "Search mail", "Buscar en el correo", "search", Group::Mail, "find buscar encontrar"),
    // UX-28: enlace al mensaje para pegarlo en notas, tareas o en otra app.
    c(
        "mail.copy_link",
        "Copy link to message",
        "Copiar enlace al mensaje",
        "link",
        Group::Mail,
        "link url copy paste note task enlace liga copiar pegar nota tarea",
    ),
    // Adjuntos a la mano (dueño 2026-12-17): sin bajar por el mensaje para ver si trae.
    c(
        "mail.attachments",
        "Attachments of this message",
        "Adjuntos del mensaje",
        "attachment",
        Group::Mail,
        "attachments files open download jump adjuntos archivos abrir descargar ir",
    ),
    c(
        "mail.save_attachments",
        "Save all attachments…",
        "Guardar todos los adjuntos…",
        "save",
        Group::Mail,
        "attachments save download all folder adjuntos guardar descargar todos carpeta",
    ),
    // UX-3: leer cómodo (ventana propia, modo enfocado, zoom) y panel contextual plegable.
    c(
        "mail.open_window",
        "Open in window",
        "Abrir en ventana",
        "open",
        Group::Mail,
        "window separate pop out new ventana separada aparte abrir",
    ),
    c(
        "view.reading_focus",
        "Focused reading",
        "Lectura enfocada",
        "maximize",
        Group::View,
        "focus expand maximize reading full enfocar ampliar maximizar lectura",
    ),
    c(
        "view.toggle_folders",
        "Show / hide accounts and folders",
        "Mostrar / ocultar cuentas y carpetas",
        "folder",
        Group::View,
        "collapse sidebar column columna plegar ocultar cuentas carpetas panel",
    ),
    c(
        "view.toggle_list",
        "Show / hide the message list",
        "Mostrar / ocultar la lista de correos",
        "list",
        Group::View,
        "collapse column columna plegar ocultar lista correos",
    ),
    c(
        "view.toggle_reading",
        "Show / hide the reading pane",
        "Mostrar / ocultar el panel de lectura",
        "mail",
        Group::View,
        "collapse column columna plegar ocultar lectura vista correo",
    ),
    c(
        "mail.toggle_account_visible",
        "Show / hide an account",
        "Mostrar / ocultar una cuenta",
        "eye",
        Group::Mail,
        "account cuenta ocultar mostrar filtro ojo visible",
    ),
    // F9.6: con varias instancias de Iurefficient, cuál es la principal (la paleta las lista).
    c(
        "iure.switch_instance",
        "Switch Iurefficient instance…",
        "Cambiar instancia de Iurefficient…",
        "network",
        Group::View,
        "iurefficient instance instancia cambiar switch servidor despacho",
    ),
    // P.17: contestar con la base de conocimiento de tickets de Iurefficient.
    c(
        "iure.kb_reply",
        "Suggest a reply from the knowledge base",
        "Sugerir respuesta con la base de conocimiento",
        "sparkle",
        Group::Mail,
        "iurefficient ticket tickets kb knowledge base conocimiento soporte support solution solucion respuesta predefinida template plantilla",
    ),
    c(
        "view.context_panel",
        "Show / hide the context panel",
        "Mostrar / ocultar el panel contextual",
        "sparkle",
        Group::View,
        "iurefficient context sidebar collapse panel contexto plegar ocultar",
    ),
    // R4.1: tamaño del texto de toda la app (fuera del correo, Ctrl +/−/0) y paso entre paneles.
    c(
        "view.text_bigger",
        "Larger text",
        "Texto más grande",
        "zoom-in",
        Group::View,
        "text size bigger larger texto tamaño",
    ),
    c(
        "view.text_smaller",
        "Smaller text",
        "Texto más pequeño",
        "zoom-out",
        Group::View,
        "text size smaller texto tamaño",
    ),
    c(
        "view.text_reset",
        "Normal text size",
        "Tamaño de texto normal",
        "fit",
        Group::View,
        "text size reset texto tamaño",
    ),
    c("view.next_pane", "Next pane", "Panel siguiente", "chevron_right", Group::View, "pane focus f6 panel foco"),
    c("view.prev_pane", "Previous pane", "Panel anterior", "chevron_left", Group::View, "pane focus f6 panel foco"),
    c("view.zoom_in", "Zoom in message", "Acercar el mensaje", "zoom-in", Group::View, "zoom bigger larger text"),
    c("view.zoom_out", "Zoom out message", "Alejar el mensaje", "zoom-out", Group::View, "zoom smaller text"),
    c(
        "view.zoom_reset",
        "Reset message zoom",
        "Restablecer el zoom del mensaje",
        "fit",
        Group::View,
        "zoom reset 100 restablecer",
    ),
    // F7.1
    c(
        "mail.edit_draft",
        "Edit draft",
        "Editar borrador",
        "edit",
        Group::Mail,
        "draft edit reopen borrador editar abrir",
    ),
    c(
        "mail.new_folder",
        "New folder…",
        "Nueva carpeta…",
        "folder",
        Group::Mail,
        "folder label create carpeta etiqueta crear",
    ),
    c(
        "mail.rename_folder",
        "Rename folder…",
        "Renombrar carpeta…",
        "edit",
        Group::Mail,
        "folder rename carpeta renombrar",
    ),
    c(
        "mail.delete_folder",
        "Delete folder…",
        "Eliminar carpeta…",
        "trash",
        Group::Mail,
        "folder delete carpeta borrar eliminar",
    ),
    c(
        "mail.to_event",
        "Create appointment from email",
        "Crear cita a partir del correo",
        "calendar",
        Group::Mail,
        "appointment event meeting calendar cita evento reunion calendario correo",
    ),
    c(
        "mail.to_task",
        "Create task from email",
        "Crear tarea a partir del correo",
        "tasks",
        Group::Mail,
        "task todo tarea pendiente correo",
    ),
    c(
        "mail.to_note",
        "Create note from email",
        "Crear nota a partir del correo",
        "notes",
        Group::Mail,
        "note nota apunte correo",
    ),
    c(
        "mail.save_search",
        "Save search as smart folder…",
        "Guardar búsqueda como carpeta inteligente…",
        "folder",
        Group::Mail,
        "smart folder saved search carpeta inteligente busqueda guardada",
    ),
    c(
        "mail.rename_smart",
        "Rename smart folder…",
        "Renombrar carpeta inteligente…",
        "edit",
        Group::Mail,
        "smart folder rename carpeta inteligente renombrar",
    ),
    c(
        "mail.delete_smart",
        "Delete smart folder…",
        "Eliminar carpeta inteligente…",
        "trash",
        Group::Mail,
        "smart folder delete carpeta inteligente borrar eliminar",
    ),
    c("notes.new", "New note", "Nueva nota", "notes", Group::App, "note create nota crear apunte"),
    c("notes.delete", "Delete note", "Eliminar nota", "trash", Group::App, "note delete nota borrar eliminar"),
    c("tasks.edit", "Edit task…", "Editar tarea…", "edit", Group::App, "task todo edit tarea editar pendiente"),
    c(
        "tasks.open_iure",
        "Open task in Iurefficient",
        "Abrir tarea en Iurefficient",
        "cloud",
        Group::App,
        "task open web iurefficient tarea abrir pagina",
    ),
    c(
        "tasks.open_project",
        "Open task in IureProject",
        "Abrir tarea en IureProject",
        "gantt",
        Group::App,
        "task open plan project iureproject tarea abrir plan proyecto",
    ),
    c("tasks.view.list", "Tasks: list", "Tareas: lista", "list", Group::App, "tasks list tareas lista vista"),
    c(
        "tasks.view.board",
        "Tasks: board",
        "Tareas: tablero",
        "board",
        Group::App,
        "tasks board kanban tareas tablero columnas estado",
    ),
    c(
        "tasks.view.case",
        "Tasks: by project",
        "Tareas: por proyecto",
        "outline",
        Group::App,
        "tasks case project tareas caso proyecto plan agrupar",
    ),
    c(
        "notes.toggle_edit",
        "Edit note here / view it",
        "Editar la nota aquí / verla",
        "edit",
        Group::App,
        "note edit write markdown nota editar escribir ver",
    ),
    c(
        "notes.open_editor",
        "Edit note in IureEditor",
        "Editar nota en IureEditor",
        "edit",
        Group::App,
        "note editor iureeditor nota editor",
    ),
    // F5.3
    c("mail.snooze", "Snooze…", "Posponer…", "clock", Group::Mail, "snooze later remind posponer despues recordar"),
    c("mail.unsnooze", "Unsnooze", "Quitar posposición", "undo", Group::Mail, "unsnooze despertar"),
    c(
        "mail.followup",
        "Remind me if nobody replies…",
        "Recordarme si no responden…",
        "bell",
        Group::Mail,
        "follow up reminder seguimiento recordatorio respuesta",
    ),
    c(
        "mail.rule_from_message",
        "Create rule from this message…",
        "Crear regla a partir de este correo…",
        "filter",
        Group::Mail,
        "rule filter regla filtro",
    ),
    c(
        "mail.apply_rules",
        "Apply rules to this folder",
        "Aplicar reglas a esta carpeta",
        "filter",
        Group::Mail,
        "run rules ejecutar reglas filtros",
    ),
    c(
        "mail.unsubscribe",
        "Unsubscribe…",
        "Cancelar suscripción…",
        "close",
        Group::Mail,
        "unsubscribe baja newsletter boletin",
    ),
    c(
        "mail.category",
        "Inbox category…",
        "Categoría de la bandeja…",
        "inbox",
        Group::Mail,
        "category primary promotions social updates forums categoria principal promociones notificaciones foros",
    ),
    c("mail.label", "Label…", "Etiquetar…", "tag", Group::Mail, "label tag etiqueta etiquetar gmail"),
    c(
        "mail.always_category",
        "Always move sender to…",
        "Mover siempre al remitente a…",
        "inbox",
        Group::Mail,
        "always category siempre categoria",
    ),
    c(
        "mail.iure_only",
        "Only Iurefficient messages",
        "Solo mensajes de Iurefficient",
        "sparkle",
        Group::Mail,
        "iurefficient crm case lead filter caso filtro",
    ),
    c(
        "mail.tab.iurefficient",
        "Iurefficient tab",
        "Pestaña Iurefficient",
        "sparkle",
        Group::Mail,
        "iurefficient tab crm related pestaña relacionados casos oportunidades",
    ),
    c("app.labels", "Labels and colors…", "Etiquetas y colores…", "tag", Group::App, "labels colors etiquetas colores"),
    c("app.rules", "Rules…", "Reglas…", "filter", Group::App, "rules filters sieve reglas filtros"),
    c(
        "app.vacation",
        "Automatic reply…",
        "Respuesta automática…",
        "mail",
        Group::App,
        "vacation out of office away vacaciones ausente fuera oficina",
    ),
    c(
        "mail.toggle_conversations",
        "Group by conversation",
        "Agrupar por conversación",
        "list",
        Group::View,
        "threads conversation hilos",
    ),
    c("cal.new_event", "New event", "Nuevo evento", "plus", Group::Calendar, "appointment meeting cita reunion evento"),
    c("cal.today", "Go to today", "Ir a hoy", "calendar", Group::Calendar, "today hoy"),
    c("cal.prev", "Previous period", "Periodo anterior", "chevron_left", Group::Calendar, "back previous anterior"),
    c("cal.next", "Next period", "Periodo siguiente", "chevron_right", Group::Calendar, "forward next siguiente"),
    c("cal.view.day", "Calendar: day", "Calendario: día", "calendar", Group::Calendar, "day dia view vista"),
    c(
        "cal.view.work_week",
        "Calendar: work week",
        "Calendario: semana laboral",
        "calendar",
        Group::Calendar,
        "work week semana laboral",
    ),
    c("cal.view.week", "Calendar: week", "Calendario: semana", "calendar", Group::Calendar, "week semana"),
    c("cal.view.month", "Calendar: month", "Calendario: mes", "calendar", Group::Calendar, "month mes"),
    // P.10: un calendario junto a otro en día y semanas.
    c(
        "cal.side_by_side",
        "Calendars side by side",
        "Calendarios lado a lado",
        "calendar",
        Group::Calendar,
        "side by side split compare columns lado a lado juntos comparar columnas multi calendario",
    ),
    c(
        "cal.view.agenda",
        "Calendar: agenda",
        "Calendario: agenda",
        "list",
        Group::Calendar,
        "agenda list lista schedule",
    ),
    c("nav.today", "Go to My day", "Ir a Mi día", "sun", Group::Navigate, "today hoy home inicio resumen summary"),
    c("nav.mail", "Go to Mail", "Ir a Correo", "mail", Group::Navigate, "inbox bandeja"),
    c("nav.calendar", "Go to Calendar", "Ir a Calendario", "calendar", Group::Navigate, "agenda events citas"),
    c("nav.contacts", "Go to Contacts", "Ir a Contactos", "contacts", Group::Navigate, "people personas"),
    c("nav.notes", "Go to Notes", "Ir a Notas", "notes", Group::Navigate, "notes apuntes"),
    c("nav.tasks", "Go to Tasks", "Ir a Tareas", "tasks", Group::Navigate, "todo pendientes"),
    c("nav.assistant", "Go to Assistant", "Ir al Asistente", "sparkle", Group::Navigate, "ai ia assistant"),
    c("nav.files", "Go to Files", "Ir a Archivos", "folder", Group::Navigate, "files archivos iuredav drive unidad"),
    c("view.density.comfortable", "Density: comfortable", "Densidad: cómoda", "list", Group::View, "density"),
    c("view.density.compact", "Density: compact", "Densidad: compacta", "list", Group::View, "density"),
    c("view.density.dense", "Density: dense", "Densidad: densa", "list", Group::View, "density"),
    c(
        "view.theme.system",
        "Theme: system",
        "Tema: del sistema",
        "settings",
        Group::View,
        "theme appearance apariencia",
    ),
    c("view.theme.light", "Theme: light", "Tema: claro", "settings", Group::View, "theme light apariencia"),
    c("view.theme.dark", "Theme: dark", "Tema: oscuro", "settings", Group::View, "theme dark night noche"),
    c(
        "view.theme.high_contrast",
        "Theme: high contrast",
        "Tema: alto contraste",
        "settings",
        Group::View,
        "theme contrast accesibilidad",
    ),
    c("view.scheme.outlook", "Shortcuts: Outlook", "Atajos: Outlook", "settings", Group::View, "keyboard teclado"),
    c("view.scheme.gmail", "Shortcuts: Gmail", "Atajos: Gmail", "settings", Group::View, "keyboard teclado"),
    c(
        "view.scheme.apple_mail",
        "Shortcuts: Apple Mail",
        "Atajos: Apple Mail",
        "settings",
        Group::View,
        "keyboard teclado",
    ),
    c("app.palette", "Command palette", "Paleta de comandos", "search", Group::App, "commands comandos"),
    c("app.add_account", "Add account…", "Agregar cuenta…", "plus", Group::App, "account cuenta new nueva"),
    c("undo", "Undo", "Deshacer", "undo", Group::App, "undo revert deshacer"),
    // P.12: sincronizar ya.
    c(
        "app.sync",
        "Sync now",
        "Sincronizar ahora",
        "sync",
        Group::App,
        "sync refresh download check mail sincronizar actualizar descargar revisar correo",
    ),
    // R3.2 y R4.2 (los atiende la UI).
    c(
        "app.check_updates",
        "Check for updates",
        "Buscar actualizaciones",
        "sync",
        Group::App,
        "update version actualizar versión nueva",
    ),
    c("help.guide", "User guide", "Guía de uso", "info", Group::App, "help manual guide ayuda guía"),
    c(
        "news.play_pause",
        "News: listen / pause",
        "Noticias: escuchar / pausar",
        "sun",
        Group::App,
        "news noticias audio play pause escuchar pausar resumen podcast",
    ),
    c(
        "news.stop",
        "News: stop audio",
        "Noticias: detener el audio",
        "sun",
        Group::App,
        "news noticias audio stop detener",
    ),
    // F4.2: asistente ✦, suite e importación (los atiende la UI: `Outcome::Assist`).
    c(
        "ai.summarize",
        "Summarize conversation",
        "Resumir conversación",
        "sparkle",
        Group::Assistant,
        "ai ia summary resumen",
    ),
    c(
        "ai.replies",
        "Suggest replies",
        "Sugerir respuestas",
        "sparkle",
        Group::Assistant,
        "ai ia reply respuesta rápida",
    ),
    c(
        "ai.analyze",
        "Analyze message",
        "Analizar mensaje",
        "sparkle",
        Group::Assistant,
        "ai ia dates fechas tareas lead ticket",
    ),
    c(
        "ai.compose",
        "Assistant in the composer",
        "Asistente en el redactor",
        "sparkle",
        Group::Assistant,
        "ai ia rewrite reescribir redactar tono",
    ),
    c(
        "ai.triage",
        "What needs my attention today?",
        "¿Qué necesito atender hoy?",
        "sparkle",
        Group::Assistant,
        "ai ia triage hoy prioridad",
    ),
    c(
        "ai.minutes",
        "Meeting minutes from a transcript",
        "Minuta desde una transcripción",
        "sparkle",
        Group::Assistant,
        "ai ia minutes minuta reunión transcribe",
    ),
    c(
        "ai.document",
        "Create document from selected mail",
        "Crear documento con los correos seleccionados",
        "sparkle",
        Group::Assistant,
        "ai ia document documento iureeditor",
    ),
    c(
        "ai.chat",
        "Chat with the assistant",
        "Conversar con el asistente",
        "sparkle",
        Group::Assistant,
        "ai ia chat preguntar",
    ),
    c(
        "ai.panel",
        "Show / hide the assistant panel",
        "Mostrar / ocultar el panel del asistente",
        "sparkle",
        Group::Assistant,
        "ai ia chat panel lateral preguntar iurefficient",
    ),
    c(
        "app.import",
        "Import mail from Outlook, Thunderbird, Apple Mail…",
        "Importar correo de Outlook, Thunderbird, Apple Mail…",
        "plus",
        Group::App,
        "import importar migrar pst mbox",
    ),
    c(
        "suite.project_task",
        "Create a task in a project… (IureProject)",
        "Crear tarea en un proyecto… (IureProject)",
        "check",
        Group::App,
        "tarea task proyecto project plan iureproject gantt pendiente",
    ),
    c(
        "suite.voice",
        "Voice command (IureVoz)",
        "Comando de voz (IureVoz)",
        "comment",
        Group::App,
        "voz voice hablar decir orden escuchar microfono micrófono speak talk listen dictar",
    ),
    c(
        "suite.read_aloud",
        "Read message aloud (IureVoz)",
        "Leer el mensaje en voz alta (IureVoz)",
        "mail",
        Group::App,
        "voice voz leer speak",
    ),
    c(
        "suite.record",
        "Record meeting / stop recording (IureTranscribe)",
        "Grabar reunión / detener la grabación (IureTranscribe)",
        "video",
        Group::App,
        "grabar record reunión junta meeting minuta transcribir",
    ),
    c(
        "suite.connect_agents",
        "Use IureDesk from Claude / Copilot",
        "Usar IureDesk desde Claude / Copilot",
        "settings",
        Group::App,
        "mcp claude copilot vscode agentes",
    ),
];

/// Busca un comando por id. Acepta ids con argumento (`mail.move:12` → `mail.move`).
pub fn find(id: &str) -> Option<&'static CommandSpec> {
    let base = id.split_once(':').map_or(id, |(b, _)| b);
    COMMANDS.iter().find(|c| c.id == base)
}

/// Atajo de un comando en un esquema.
pub fn shortcut(id: &str, scheme: ShortcutScheme) -> Option<Chord> {
    use ShortcutScheme::*;
    // Comunes a todos los esquemas.
    let common = match id {
        "app.palette" => Some(Chord::cmd("K")),
        "help.guide" => Some(Chord::key("F1")),
        "view.next_pane" => Some(Chord::key("F6")),
        "view.prev_pane" => Some(Chord::shift("F6")),
        "ai.compose" => Some(Chord::cmd("J")),
        // «A» de asistente; Ctrl+Mayús+I ya es el panel de contexto del correo.
        "ai.panel" => Some(Chord::cmd_shift("A")),
        // «M» de micrófono: una orden por voz con IureVoz.
        "suite.voice" => Some(Chord::cmd_shift("M")),
        "nav.mail" => Some(Chord::cmd("Num1")),
        "nav.calendar" => Some(Chord::cmd("Num2")),
        "nav.contacts" => Some(Chord::cmd("Num3")),
        "nav.tasks" => Some(Chord::cmd("Num4")),
        "nav.notes" => Some(Chord::cmd("Num5")),
        "nav.assistant" => Some(Chord::cmd("Num6")),
        "nav.files" => Some(Chord::cmd("Num7")),
        "notes.toggle_edit" => Some(Chord::cmd_shift("E")),
        // UX-3: como Outlook, Mayús+Intro abre el mensaje en su ventana; Ctrl +/−/0 es el zoom del
        // cuerpo (solo en el correo: en lo demás queda el zoom de egui).
        "mail.open_window" => Some(Chord::shift("Enter")),
        "view.reading_focus" => Some(Chord::key("F11")),
        "view.context_panel" => Some(Chord::cmd_shift("I")),
        "view.zoom_in" => Some(Chord::cmd("Plus")),
        "view.zoom_out" => Some(Chord::cmd("Minus")),
        "view.zoom_reset" => Some(Chord::cmd("Num0")),
        // UX-5: Ctrl+Alt+I, «I» de Iurefficient.
        "mail.tab.iurefficient" => Some(Chord::cmd_alt("I")),
        // UX-8: «E» de editar; solo en Notas.
        _ => None,
    };
    if common.is_some() {
        return common;
    }
    // «Mi día»: Ctrl+0 lo usa egui para el zoom; «H» de «home».
    if id == "nav.today" {
        return Some(match scheme {
            Outlook | AppleMail => Chord::cmd_shift("H"),
            Gmail => Chord::shift("H"),
        });
    }
    // Calendario (solo se disparan en el módulo de calendario).
    let view = |n: &'static str| match scheme {
        Outlook => Chord { command: true, ctrl: false, shift: false, alt: true, key: n },
        Gmail | AppleMail => Chord::key(n),
    };
    let cal = match id {
        "cal.prev" => Some(Chord::key("ArrowLeft")),
        "cal.next" => Some(Chord::key("ArrowRight")),
        "cal.today" => Some(if scheme == AppleMail { Chord::cmd("T") } else { Chord::key("T") }),
        "cal.view.day" => Some(view("Num1")),
        "cal.view.work_week" => Some(view(if scheme == Outlook { "Num2" } else { "Num4" })),
        "cal.view.week" => Some(view(if scheme == Outlook { "Num3" } else { "Num2" })),
        "cal.view.month" => Some(view(if scheme == Outlook { "Num4" } else { "Num3" })),
        "cal.view.agenda" => Some(view("Num5")),
        // S1.34: las vistas de las tareas (Ctrl+Mayús+1/2/3; solo en el módulo de tareas).
        "tasks.view.list" => Some(Chord::cmd_shift("Num1")),
        "tasks.view.board" => Some(Chord::cmd_shift("Num2")),
        "tasks.view.case" => Some(Chord::cmd_shift("Num3")),
        _ => None,
    };
    if cal.is_some() {
        return cal;
    }
    match (scheme, id) {
        // Outlook para Windows.
        (Outlook, "mail.new") => Some(Chord::cmd("N")),
        (Outlook, "mail.reply") => Some(Chord::cmd("R")),
        (Outlook, "mail.reply_all") => Some(Chord::cmd_shift("R")),
        (Outlook, "mail.forward") => Some(Chord::cmd("F")),
        (Outlook, "mail.archive") => Some(Chord::key("Backspace")),
        (Outlook, "mail.delete") => Some(Chord::key("Delete")),
        (Outlook, "mail.toggle_read") => Some(Chord::cmd("Q")),
        (Outlook, "mail.toggle_flag") => Some(Chord::key("Insert")),
        (Outlook, "mail.move") => Some(Chord::cmd_shift("V")),
        (Outlook, "mail.search") => Some(Chord::cmd("E")),
        (Outlook, "undo") => Some(Chord::cmd("Z")),
        // Gmail (atajos de una tecla).
        (Gmail, "mail.new") => Some(Chord::key("C")),
        (Gmail, "mail.reply") => Some(Chord::key("R")),
        (Gmail, "mail.reply_all") => Some(Chord::key("A")),
        (Gmail, "mail.forward") => Some(Chord::key("F")),
        (Gmail, "mail.archive") => Some(Chord::key("E")),
        (Gmail, "mail.delete") => Some(Chord::shift("Num3")),
        (Gmail, "mail.toggle_read") => Some(Chord::shift("U")),
        (Gmail, "mail.toggle_flag") => Some(Chord::key("S")),
        (Gmail, "mail.move") => Some(Chord::key("V")),
        (Gmail, "mail.search") => Some(Chord::key("Slash")),
        (Gmail, "mail.snooze") => Some(Chord::key("B")),
        // UX-26.
        (Gmail, "mail.next") => Some(Chord::key("J")),
        (Gmail, "mail.prev") => Some(Chord::key("K")),
        (Gmail, "mail.open_window") => Some(Chord::key("O")),
        (Gmail, "mail.back_to_list") => Some(Chord::key("U")),
        (Gmail, "mail.toggle_select") => Some(Chord::key("X")),
        (Gmail, "mail.label") => Some(Chord::key("L")),
        (Gmail, "undo") => Some(Chord::key("Z")),
        // Apple Mail.
        (AppleMail, "mail.new") => Some(Chord::cmd("N")),
        (AppleMail, "mail.reply") => Some(Chord::cmd("R")),
        (AppleMail, "mail.reply_all") => Some(Chord::cmd_shift("R")),
        (AppleMail, "mail.forward") => Some(Chord::cmd_shift("F")),
        (AppleMail, "mail.archive") => Some(Chord::cmd_ctrl("A")),
        (AppleMail, "mail.delete") => Some(Chord::key("Backspace")),
        (AppleMail, "mail.toggle_read") => Some(Chord::cmd_shift("U")),
        (AppleMail, "mail.toggle_flag") => Some(Chord::cmd_shift("L")),
        (AppleMail, "mail.search") => Some(Chord::cmd_alt("F")),
        (AppleMail, "undo") => Some(Chord::cmd("Z")),
        _ => None,
    }
}

/// Todos los atajos de un esquema (comando, combinación).
/// UX-26: atajos que se escriben (Gmail): un carácter o dos seguidos («g i», «* a»), por el
/// carácter tecleado y no por la tecla física, así valen en cualquier distribución del teclado.
/// `?` (la hoja de atajos) vale en todos los esquemas.
pub fn typed(id: &str, scheme: ShortcutScheme) -> Option<&'static str> {
    if id == "help.shortcuts" {
        return Some("?");
    }
    if scheme != ShortcutScheme::Gmail {
        return None;
    }
    Some(match id {
        "mail.select.all" => "* a",
        "mail.select.none" => "* n",
        "mail.select.read" => "* r",
        "mail.select.unread" => "* u",
        "mail.select.flagged" => "* s",
        "mail.select.unflagged" => "* t",
        "mail.go.inbox" => "g i",
        "mail.go.flagged" => "g s",
        "mail.go.sent" => "g t",
        "mail.go.drafts" => "g d",
        "mail.spam" => "!",
        _ => return None,
    })
}

/// Atajos escritos del esquema: `(comando, secuencia)`.
pub fn typed_bindings(scheme: ShortcutScheme) -> Vec<(&'static str, &'static str)> {
    COMMANDS.iter().filter_map(|c| typed(c.id, scheme).map(|k| (c.id, k))).collect()
}

/// Qué hacer con lo escrito hasta ahora (`pending`, caracteres separados por espacio).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Typed {
    /// Completa este comando.
    Run(&'static str),
    /// Es el principio de alguno: esperar la siguiente tecla.
    Prefix,
    /// No es nada.
    None,
}

/// Busca `pending` («g», «g i») entre los atajos escritos del esquema.
pub fn match_typed(pending: &str, scheme: ShortcutScheme) -> Typed {
    let mut prefix = false;
    for (id, seq) in typed_bindings(scheme) {
        if seq.eq_ignore_ascii_case(pending) {
            return Typed::Run(id);
        }
        if seq.len() > pending.len()
            && seq.get(..pending.len()).is_some_and(|p| p.eq_ignore_ascii_case(pending))
            && seq.as_bytes().get(pending.len()) == Some(&b' ')
        {
            prefix = true;
        }
    }
    if prefix { Typed::Prefix } else { Typed::None }
}

pub fn bindings(scheme: ShortcutScheme) -> Vec<(&'static str, Chord)> {
    COMMANDS.iter().filter_map(|c| shortcut(c.id, scheme).map(|k| (c.id, k))).collect()
}

/// R4.2: tabla Markdown de los atajos de los tres esquemas (la guía de uso la incluye en
/// `docs/guia/<idioma>/` y una prueba comprueba que esté al día).
pub fn shortcuts_markdown(spanish: bool) -> String {
    let pick = |en: &'static str, es: &'static str| if spanish { es } else { en };
    let mut s = String::new();
    s.push_str(pick("# Keyboard shortcuts\n\n", "# Atajos de teclado\n\n"));
    s.push_str(pick(
        "Generated from IureDesk's commands; don't edit by hand. Choose the scheme in Settings → \
         General → Keyboard shortcuts. On macOS, Ctrl is ⌘. Every command is also in the command \
         palette (Ctrl+K), which shows its shortcut. With the mouse over a message that isn't \
         selected, Del (or the scheme's Delete key) deletes that one, after asking.\n\n",
        "Generado a partir de los comandos de IureDesk; no se edita a mano. El esquema se elige en \
         Ajustes → General → Atajos de teclado. En macOS, Ctrl es ⌘. Todos los comandos están \
         también en la paleta (Ctrl+K), que muestra su atajo. Con el ratón sobre un mensaje que no \
         está elegido, Supr (o la tecla de Eliminar del esquema) borra ese, después de preguntar.\n\n",
    ));
    let mut current: Option<Group> = None;
    for c in COMMANDS {
        let keys: Vec<Option<Chord>> = ShortcutScheme::ALL.iter().map(|sc| shortcut(c.id, *sc)).collect();
        let typed_keys: Vec<Option<&str>> = ShortcutScheme::ALL.iter().map(|sc| typed(c.id, *sc)).collect();
        if keys.iter().all(Option::is_none) && typed_keys.iter().all(Option::is_none) {
            continue;
        }
        if current != Some(c.group) {
            current = Some(c.group);
            let title = match c.group {
                Group::Mail => pick("Mail", "Correo"),
                Group::Calendar => pick("Calendar", "Calendario"),
                Group::Navigate => pick("Go to", "Ir a"),
                Group::View => pick("View", "Vista"),
                Group::Assistant => pick("Assistant", "Asistente"),
                Group::App => pick("App", "Aplicación"),
            };
            s.push_str(&format!(
                "\n## {title}\n\n| {} | Outlook | Gmail | Apple Mail |\n|---|---|---|---|\n",
                pick("Command", "Comando")
            ));
        }
        let cell = |k: &Option<Chord>| k.map(|k| format!("`{}`", k.label_in(false, spanish))).unwrap_or_default();
        let name = if spanish { c.es } else { c.en };
        let cells: Vec<String> = keys
            .iter()
            .zip(&typed_keys)
            .map(|(k, t)| match (k, t) {
                (Some(_), _) => cell(k),
                (None, Some(t)) => t.split(' ').map(|c| format!("`{c}`")).collect::<Vec<_>>().join(" "),
                (None, None) => String::new(),
            })
            .collect();
        s.push_str(&format!("| {} | {} |\n", name.replace('|', "\\|"), cells.join(" | ")));
    }
    s
}

/// El comando que dispara una combinación en un esquema.
pub fn command_for(chord: &Chord, scheme: ShortcutScheme) -> Option<&'static str> {
    COMMANDS.iter().find(|c| shortcut(c.id, scheme).as_ref() == Some(chord)).map(|c| c.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_have_both_labels() {
        let mut seen = std::collections::HashSet::new();
        for c in COMMANDS {
            assert!(seen.insert(c.id), "id repetido: {}", c.id);
            assert!(!c.en.is_empty() && !c.es.is_empty(), "{}", c.id);
        }
        for id in [
            "mail.new",
            "mail.reply",
            "mail.reply_all",
            "mail.forward",
            "mail.archive",
            "mail.delete",
            "mail.toggle_read",
            "mail.toggle_flag",
            "mail.move",
            "mail.search",
            "nav.today",
            "nav.mail",
            "nav.calendar",
            "nav.contacts",
            "nav.notes",
            "nav.tasks",
            "nav.assistant",
            "view.density.dense",
            "view.theme.dark",
            "app.palette",
            "app.add_account",
            "undo",
        ] {
            assert!(find(id).is_some(), "falta {id}");
        }
        assert_eq!(find("mail.move:12").map(|c| c.id), Some("mail.move"));
    }

    #[test]
    fn assistant_panel_has_a_free_shortcut() {
        for scheme in [ShortcutScheme::Outlook, ShortcutScheme::Gmail, ShortcutScheme::AppleMail] {
            let k = shortcut("ai.panel", scheme);
            assert_eq!(k, Some(Chord::cmd_shift("A")));
            let users: Vec<_> = bindings(scheme).into_iter().filter(|(_, c)| Some(c) == k.as_ref()).collect();
            assert_eq!(users.len(), 1, "{users:?}");
        }
    }

    #[test]
    fn schemes_map_the_familiar_keys() {
        use ShortcutScheme::*;
        assert_eq!(shortcut("mail.reply", Outlook), Some(Chord::cmd("R")));
        assert_eq!(shortcut("mail.reply", Gmail), Some(Chord::key("R")));
        assert_eq!(shortcut("mail.archive", Gmail), Some(Chord::key("E")));
        assert_eq!(shortcut("mail.archive", Outlook), Some(Chord::key("Backspace")));
        assert_eq!(shortcut("mail.archive", AppleMail), Some(Chord::cmd_ctrl("A")));
        assert_eq!(shortcut("mail.toggle_flag", Outlook), Some(Chord::key("Insert")));
        assert_eq!(shortcut("mail.toggle_flag", Gmail), Some(Chord::key("S")));
        assert_eq!(shortcut("mail.forward", AppleMail), Some(Chord::cmd_shift("F")));
        // La paleta es Ctrl+K en todos.
        for s in ShortcutScheme::ALL {
            assert_eq!(shortcut("app.palette", s), Some(Chord::cmd("K")));
        }
        assert_eq!(command_for(&Chord::key("E"), Gmail), Some("mail.archive"));
        assert_eq!(command_for(&Chord::key("E"), Outlook), None);
        assert_eq!(command_for(&Chord::cmd("E"), Outlook), Some("mail.search"));
    }

    #[test]
    fn no_scheme_binds_one_chord_twice() {
        for s in ShortcutScheme::ALL {
            let b = bindings(s);
            for (i, (id, k)) in b.iter().enumerate() {
                for (id2, k2) in b.iter().skip(i + 1) {
                    assert!(k != k2, "{s:?}: {id} y {id2} comparten atajo");
                }
            }
        }
    }

    #[test]
    fn labels() {
        assert_eq!(Chord::cmd_shift("R").label(false), "Ctrl+Shift+R");
        assert_eq!(Chord::cmd_shift("R").label(true), "⇧⌘R");
        assert_eq!(Chord::shift("Num3").label(false), "#");
        assert_eq!(Chord::cmd("Num1").label(false), "Ctrl+1");
        assert_eq!(Chord::key("Slash").label(false), "/");
    }
}
