//! Correo: carpetas (favoritos, cuentas y panel «Hoy»), lista virtual densa, lectura y panel
//! contextual.

use std::collections::{HashMap, HashSet};

use egui::{Align, Color32, Layout, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};
use iuredesk_engine::IurePanel;
use iuredesk_engine::context::ContextCard;
use iuredesk_engine::time::{list_date, long_date};
use iuredesk_engine::{DensityPref, FolderSel, ListRow};
use iuredesk_model::{AccountId, FolderRole, MessageEnvelope, MessageId};
use iurefficient_ui::list::{Column, ListState, ListView, RowStyle};
use iurefficient_ui::{
    BadgeKind, Banner, EmptyState, Icon, PaneKind, Severity, avatar, badge, icons, pick, section_label, sidebar_item,
    split, theme,
};

use crate::app::DeskApp;
use crate::html::{HtmlCache, HtmlKey, HtmlState};
use crate::widgets::{hairline, pane_title, tool_button, wide_primary};

/// UX-22: selección de texto sobre la imagen de un cuerpo HTML, una por lugar (panel de lectura,
/// ventana propia) y mensaje: el mismo correo abierto a la vez en el panel y en su ventana se pinta
/// con dos anchos y cada uno borraba la selección del otro. Los cursores son posiciones de glifo en
/// orden de lectura: si el render cambia de ancho o zoom con el mismo texto, siguen valiendo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BodySel {
    pub key: HtmlKey,
    /// Dónde se pinta (ventana y capa).
    pub place: (egui::ViewportId, egui::LayerId),
    pub anchor: usize,
    pub focus: usize,
    /// Glifos del render en que se eligió (para saber si los cursores siguen valiendo).
    pub glyphs: usize,
}

/// Selecciones que se recuerdan a la vez (lugares × mensajes visibles).
const MAX_BODY_SELS: usize = 8;

/// Estado de la vista de correo.
pub struct MailState {
    pub list: ListState,
    pub columns: Vec<Column>,
    /// Vista para la que vale `list` (al cambiar de carpeta se reinicia).
    list_for: Option<(FolderSel, String)>,
    pub search: String,
    pub focus_search: bool,
    expanded_accounts: HashSet<AccountId>,
    accounts_init: bool,
    /// Mensajes desplegados en la conversación.
    pub(crate) expanded: HashSet<MessageId>,
    /// UX-40: el mensaje que la lectura tiene a la vista y cuántos cuadros le quedan de llevar la
    /// vista hasta él (al elegir otro, la conversación brinca a ese mensaje).
    jump: Option<(MessageId, u8)>,
    /// «Ver en el mensaje» desde el botón de adjuntos: la lectura baja a los de este mensaje.
    pub(crate) jump_attach: Option<MessageId>,
    conv: Option<(MessageId, u64, Vec<MessageEnvelope>)>,
    card: Option<(MessageId, u64, ContextCard)>,
    /// Mensajes con la historia citada desplegada.
    show_quoted: HashSet<MessageId>,
    /// UX-22: texto elegido en el cuerpo HTML de un mensaje (cursores del mapa de su render).
    pub(crate) body_sel: Vec<BodySel>,
    /// UX-23: fila bajo el ratón y en qué pasada se vio (Supr la borra aunque no esté elegida).
    pub(crate) hover_row: Option<(MessageId, u64)>,
    /// UX-25: «Posponer» abierto desde el icono de una fila (mensaje y rectángulo del icono).
    pub(crate) row_snooze: Option<(MessageId, Rect)>,
    /// UX-26: `x` marca o desmarca la fila del cursor en el próximo cuadro.
    pub(crate) toggle_check: bool,
    /// UX-26: id de la lista (para que `u` le devuelva el foco del teclado).
    pub(crate) list_id: Option<egui::Id>,
    /// P.8: pulsación (hora de inicio) que ya empezó un arrastre de correos (una por pulsación).
    drag_press: Option<f64>,
    /// F7.1: «Nueva carpeta…» / «Renombrar…» abierto.
    pub(crate) folder_dialog: Option<FolderDialog>,
    /// UX-3: lectura enfocada (sin carpetas ni lista; Esc vuelve).
    pub(crate) focus: bool,
    /// UX-3: franja contextual desplegada (con las tarjetas completas).
    pub(crate) strip_open: bool,
    /// UX-3: ventanas de lectura propias.
    pub(crate) readers: Vec<crate::reader::ReaderWindow>,
    pub(crate) next_reader: u64,
    /// UX-3: ancho del panel de lectura en el cuadro anterior y si el usuario lo está arrastrando.
    reading_w: Option<f32>,
    reading_dragging: bool,
}

/// Qué pide el diálogo de carpeta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FolderDialogKind {
    New {
        account: AccountId,
        parent: Option<iuredesk_model::FolderId>,
    },
    Rename {
        folder: iuredesk_model::FolderId,
    },
    /// P.7: guardar la búsqueda actual como carpeta inteligente.
    SaveSearch,
    /// P.7: renombrar una carpeta inteligente.
    RenameSmart {
        id: u32,
    },
}

/// Diálogo de nombre de carpeta.
#[derive(Clone, Debug)]
pub(crate) struct FolderDialog {
    pub kind: FolderDialogKind,
    pub name: String,
    pub error: Option<String>,
}

/// Lo que se eligió en el menú de una carpeta.
enum FolderAct {
    New(AccountId, Option<iuredesk_model::FolderId>),
    Rename(iuredesk_model::FolderId, String),
    Delete(iuredesk_model::FolderId),
}

impl Default for MailState {
    fn default() -> Self {
        MailState {
            list: ListState::default(),
            columns: vec![
                Column::new("", 26.0).fixed().not_sortable(),
                Column::new(pick("From", "De"), 190.0).min_width(90.0).not_sortable(),
                Column::new(pick("Subject", "Asunto"), 320.0).grow().min_width(140.0).not_sortable(),
                Column::new("", 24.0).fixed().not_sortable(),
                Column::new(pick("Received", "Recibido"), 92.0).right().min_width(64.0).not_sortable(),
            ],
            list_for: None,
            folder_dialog: None,
            search: String::new(),
            focus_search: false,
            expanded_accounts: HashSet::new(),
            accounts_init: false,
            expanded: HashSet::new(),
            jump: None,
            jump_attach: None,
            conv: None,
            card: None,
            show_quoted: HashSet::new(),
            body_sel: Vec::new(),
            hover_row: None,
            row_snooze: None,
            toggle_check: false,
            list_id: None,
            drag_press: None,
            focus: false,
            strip_open: false,
            readers: Vec::new(),
            next_reader: 0,
            reading_w: None,
            reading_dragging: false,
        }
    }
}

/// Icono de una carpeta según su papel.
pub fn folder_icon(r: FolderRole) -> Icon {
    match r {
        FolderRole::Inbox => Icon::Inbox,
        FolderRole::Sent => Icon::Send,
        FolderRole::Drafts => Icon::Drafts,
        FolderRole::Trash => Icon::Trash,
        FolderRole::Junk => Icon::Junk,
        FolderRole::Archive => Icon::Archive,
        FolderRole::Custom => Icon::Folder,
    }
}

/// Ancho del riel del panel contextual plegado.
const CONTEXT_RAIL: f32 = 40.0;

/// La vista de correo completa.
pub fn show(app: &mut DeskApp, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    // UX-3: lectura enfocada sin mensaje no tiene sentido; Esc vuelve a la vista normal.
    if app.mail.focus && app.session.focused().is_none() {
        app.mail.focus = false;
    }
    if app.mail.focus
        && !ctx.egui_wants_keyboard_input()
        && !egui::Popup::is_any_open(&ctx)
        && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        app.mail.focus = false;
    }
    let focus = app.mail.focus;
    if !focus {
        if app.session.prefs.folders_collapsed {
            let tip = pick("Show accounts and folders", "Mostrar cuentas y carpetas");
            pane_rail(app, ui, "folders-rail", false, Icon::Folder, tip, "view.toggle_folders");
        } else {
            let tint = app.session.prefs.sidebar_color;
            crate::widgets::side_left(ui, "folders", PaneKind::Sidebar, 244.0, 190.0..=380.0, tint, |ui| {
                folders(app, ui)
            });
        }
    }
    folder_dialog(app, &ctx);

    let focused = app.session.focused();
    let card = focused.map(|id| context_card(app, id)).unwrap_or_default();
    let iure = focused.map(|id| (id, app.session.iure_panel(id))).filter(|(_, p)| p.visible());
    if let Some(id) = focused {
        crate::local_files::update(app, &ctx, id, &card, iure.as_ref().map(|(_, p)| p));
    }
    // Sin sesión de Iurefficient, datos del contacto ni archivos suyos, el panel no aparece.
    let has_context = !card.is_empty() || iure.is_some() || app.local_files.count() > 0;
    // Ancho mínimo de la lista: la densa lleva columnas (De, Asunto, Recibido).
    let dense = app.session.prefs.density == DensityPref::Dense;
    let list_min = if dense { 560.0 } else { 400.0 };
    let avail = ui.available_width();
    let collapsed = app.session.prefs.context_collapsed;
    let strip = app.session.prefs.context_layout.strip_at(ctx.content_rect().width());
    // La columna solo si deja sitio a la lista (salvo en lectura enfocada) y a la lectura.
    let side_w = if collapsed { CONTEXT_RAIL } else { 264.0 };
    let fits = avail - side_w >= if focus { 460.0 } else { list_min + 460.0 };
    let side = has_context && !strip && fits;
    if side {
        if collapsed {
            context_rail(app, ui, &card, iure.as_ref());
        } else {
            split::right(ui, "context", PaneKind::Detail, 264.0, 220.0..=380.0, |ui| {
                context_panel(app, ui, &card, iure.as_ref())
            });
        }
    }
    let inline = if has_context && !side { Some((&card, iure.as_ref())) } else { None };
    if focus {
        {
            let tint = app.session.prefs.reading_color;
            crate::widgets::center_tinted(ui, PaneKind::Detail, tint, |ui| reading_pane(app, ui, inline));
        }
        return;
    }
    // UX-18: la lista o la lectura plegadas: la otra ocupa todo.
    if app.session.prefs.reading_collapsed {
        let tip = pick("Show the reading pane", "Mostrar el panel de lectura");
        pane_rail(app, ui, "reading-rail", true, Icon::Mail, tip, "view.toggle_reading");
        {
            let tint = app.session.prefs.list_color;
            crate::widgets::center_tinted(ui, PaneKind::Content, tint, |ui| message_list(app, ui));
        }
        return;
    }
    if app.session.prefs.list_collapsed {
        let tip = pick("Show the message list", "Mostrar la lista de correos");
        pane_rail(app, ui, "list-rail", false, Icon::List, tip, "view.toggle_list");
        {
            let tint = app.session.prefs.reading_color;
            crate::widgets::center_tinted(ui, PaneKind::Detail, tint, |ui| reading_pane(app, ui, inline));
        }
        return;
    }
    let avail = ui.available_width();
    let reading_w = avail - list_min;
    // La lista conserva siempre su mínimo: el panel de lectura no puede comérsela aunque su
    // contenido pida más ancho.
    let max_reading = (avail - list_min).max(340.0);
    // UX-3: el ancho que dejó el usuario (si cabe).
    let start_w = app.session.prefs.reading_width.map(|w| w as f32).unwrap_or(reading_w);
    // UX-28: fondo propio del panel de lectura (el texto encima, claro u oscuro según el color).
    let tint = crate::widgets::tint(app.session.prefs.reading_color);
    let mut frame = split::frame(ui, PaneKind::Detail);
    if let Some((fill, _)) = tint {
        frame = frame.fill(fill);
    }
    let resp = egui::Panel::right("reading")
        .frame(frame)
        .resizable(true)
        .default_size(start_w.clamp(340.0, max_reading))
        .size_range(340.0..=max_reading)
        .show(ui, |ui| {
            if let Some((_, dark)) = tint {
                crate::widgets::tint_style(ui, dark);
            }
            ui.set_max_width(ui.available_width());
            reading_pane(app, ui, inline)
        });
    remember_reading_width(app, &ctx, resp.response.rect.width());
    {
        let tint = app.session.prefs.list_color;
        crate::widgets::center_tinted(ui, PaneKind::Content, tint, |ui| message_list(app, ui));
    }
}

/// UX-3: guarda el ancho del panel de lectura cuando el usuario termina de arrastrar su borde
/// (no cuando cambia por el tamaño de la ventana).
fn remember_reading_width(app: &mut DeskApp, ctx: &egui::Context, w: f32) {
    let (down, released) = ctx.input(|i| (i.pointer.primary_down(), i.pointer.primary_released()));
    if down && app.mail.reading_w.is_some_and(|prev| (prev - w).abs() > 0.5) {
        app.mail.reading_dragging = true;
    }
    if released && std::mem::take(&mut app.mail.reading_dragging) {
        let v = w.round().max(1.0) as u32;
        if app.session.prefs.reading_width != Some(v) {
            app.session.prefs.reading_width = Some(v);
            app.session.save_prefs();
        }
    }
    app.mail.reading_w = Some(w);
}

/// UX-18: pliega o despliega una columna del correo. La lista y la lectura nunca se pliegan las
/// dos: plegar una despliega la otra.
fn toggle_pane(app: &mut DeskApp, id: &str) {
    let p = &mut app.session.prefs;
    match id {
        "view.toggle_folders" => p.folders_collapsed = !p.folders_collapsed,
        "view.toggle_list" => {
            p.list_collapsed = !p.list_collapsed;
            if p.list_collapsed {
                p.reading_collapsed = false;
            }
        }
        "view.toggle_reading" => {
            p.reading_collapsed = !p.reading_collapsed;
            if p.reading_collapsed {
                p.list_collapsed = false;
            }
        }
        _ => return,
    }
    app.session.save_prefs();
}

/// Ancho del riel de una columna plegada.
const PANE_RAIL: f32 = 30.0;

/// El riel de una columna plegada: un botón para desplegarla (y su nombre en la ayuda).
fn pane_rail(app: &mut DeskApp, ui: &mut Ui, id: &str, right: bool, ic: Icon, tip: &str, cmd: &'static str) {
    let ctx = ui.ctx().clone();
    let mut frame = split::frame(ui, PaneKind::Sidebar).inner_margin(egui::Margin::symmetric(2, 8));
    // UX-27: el riel de las carpetas plegadas lleva el color de la barra lateral.
    let tint = if id == "folders-rail" { crate::widgets::tint(app.session.prefs.sidebar_color) } else { None };
    if let Some((fill, _)) = tint {
        frame = frame.fill(fill);
    }
    let panel = if right { egui::Panel::right(id.to_string()) } else { egui::Panel::left(id.to_string()) };
    let mut go = false;
    panel.frame(frame).resizable(false).exact_size(PANE_RAIL).show(ui, |ui| {
        if let Some((_, dark)) = tint {
            crate::widgets::tint_style(ui, dark);
        }
        ui.vertical_centered(|ui| {
            if icons::icon_button(ui, if right { Icon::ChevronLeft } else { Icon::ChevronRight }, tip, true).clicked() {
                go = true;
            }
            ui.add_space(4.0);
            let r = icons::icon_button(ui, ic, tip, true);
            if r.clicked() {
                go = true;
            }
        });
    });
    if go {
        app.run(&ctx, cmd);
    }
}

/// UX-3: comandos de la vista que solo sabe hacer la UI.
pub(crate) fn view_command(app: &mut DeskApp, ctx: &egui::Context, id: &str) {
    match id {
        "mail.open_window" => {
            if let Some(m) = app.session.focused() {
                crate::reader::open(app, m);
            }
        }
        "mail.copy_link" => match app.session.focused_link() {
            Some(link) => {
                ctx.copy_text(link);
                app.notice(iuredesk_engine::Notice::success(
                    "Link copied: paste it in a note or task to come back to this message",
                    "Enlace copiado: pégalo en una nota o tarea para volver a este mensaje",
                ));
            }
            None => app.notice(iuredesk_engine::Notice::info(
                "This message has no Message-ID, so it can't be linked.",
                "Este mensaje no tiene Message-ID; no se puede enlazar.",
            )),
        },
        "view.toggle_folders" | "view.toggle_list" | "view.toggle_reading" => {
            app.session.module = iuredesk_engine::Module::Mail;
            app.mail.focus = false;
            toggle_pane(app, id);
        }
        "view.reading_focus" => {
            app.session.module = iuredesk_engine::Module::Mail;
            app.mail.focus = !app.mail.focus && app.session.focused().is_some();
        }
        // Adjuntos sin bajar por el mensaje.
        "mail.attachments" | "mail.save_attachments" => {
            let groups = conversation_attachments(app);
            let Some(g) = groups.iter().find(|g| Some(g.msg) == app.session.focused()).or(groups.first()) else {
                app.notice(iuredesk_engine::Notice::info(
                    "This conversation has no attachments.",
                    "Esta conversación no tiene adjuntos.",
                ));
                return;
            };
            let msg = g.msg;
            if id == "mail.save_attachments" {
                crate::attach_ui::save_all(app, msg);
            } else {
                crate::attach_ui::bar_action(app, crate::attach_ui::BarPick::Jump(msg));
            }
        }
        // UX-26 (`u`): sale de la lectura enfocada y lleva el teclado a la lista.
        "mail.back_to_list" => {
            app.session.module = iuredesk_engine::Module::Mail;
            app.mail.focus = false;
            if let Some(id) = app.mail.list_id {
                ctx.memory_mut(|m| m.request_focus(id));
            }
        }
        // UX-26 (`x`): marca o desmarca el mensaje del cursor (como su casilla).
        "mail.toggle_select" => {
            app.session.module = iuredesk_engine::Module::Mail;
            app.mail.toggle_check = true;
        }
        "help.shortcuts" => app.show_shortcuts = true,
        // P.17: las respuestas sugeridas se ven en el panel contextual: se despliega si está plegado.
        "iure.kb_reply" => {
            if app.session.prefs.context_layout.strip_at(ctx.content_rect().width()) {
                app.mail.strip_open = true;
            } else if app.session.prefs.context_collapsed {
                app.session.prefs.context_collapsed = false;
                app.session.save_prefs();
            }
        }
        "view.context_panel" => {
            // En franja se despliega o pliega la franja; en columna, la columna ↔ riel.
            if app.session.prefs.context_layout.strip_at(ctx.content_rect().width()) {
                app.mail.strip_open = !app.mail.strip_open;
            } else {
                app.session.prefs.context_collapsed = !app.session.prefs.context_collapsed;
                app.session.save_prefs();
            }
        }
        _ => {}
    }
}
fn context_card(app: &mut DeskApp, id: MessageId) -> ContextCard {
    let generation = app.session.list_generation();
    if let Some((cid, g, card)) = &app.mail.card
        && *cid == id
        && *g == generation
    {
        return card.clone();
    }
    let card = app.session.context_card(id);
    app.mail.card = Some((id, generation, card.clone()));
    card
}

// ---------------------------------------------------------------------------------------------
// Carpetas

fn folders(app: &mut DeskApp, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    ui.add_space(6.0);
    // «Nuevo mensaje» y, a su derecha, el botón para plegar la columna (UX-18). Con medidas
    // exactas: pedir más ancho que el disponible hacía crecer la columna en cada cuadro.
    let h = theme::density(ui.ctx()).control_height() + 6.0;
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    let left = Rect::from_min_max(row.min, pos2((row.right() - 32.0).max(row.left()), row.bottom()));
    let right = Rect::from_min_max(pos2(row.right() - 28.0, row.top()), row.max);
    let new = ui.scope_builder(egui::UiBuilder::new().max_rect(left), |ui| {
        wide_primary(ui, Icon::Plus, pick("New message", "Nuevo mensaje"))
    });
    if new.inner.clicked() {
        app.run(&ctx, "mail.new");
    }
    let collapse = {
        let c = theme::colors(ui);
        let b = Rect::from_center_size(right.center(), vec2(24.0, 24.0));
        let r = ui.interact(b, ui.scope_id().with("hide-folders"), Sense::click());
        if r.hovered() {
            ui.painter().rect_filled(b, 5.0, c.hover);
        }
        icons::paint(ui.painter(), b.shrink(5.0), Icon::ChevronLeft, c.text_muted, c.accent);
        let label = pick("Hide accounts and folders", "Ocultar cuentas y carpetas");
        iurefficient_ui::a11y::button(&r, label);
        r.on_hover_text(label).clicked()
    };
    if collapse {
        app.run(&ctx, "view.toggle_folders");
    }
    ui.add_space(6.0);
    if app.session.prefs.show_today {
        egui::Panel::bottom("today").frame(egui::Frame::new()).resizable(false).show(ui, |ui| today_panel(app, ui));
    }
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.add_space(6.0);
        section_label(ui, pick("Favorites", "Favoritos"));
        ui.add_space(2.0);
        let current = app.session.folder_sel();
        let searching = !app.session.search_query().is_empty();
        let favs = [
            (FolderSel::Unified(FolderRole::Inbox), Icon::Inbox, pick("Inbox", "Entrada")),
            (FolderSel::Flagged, Icon::Flag, pick("Flagged", "Marcados")),
            (FolderSel::Unified(FolderRole::Sent), Icon::Send, pick("Sent", "Enviados")),
            (FolderSel::Unified(FolderRole::Drafts), Icon::Drafts, pick("Drafts", "Borradores")),
            (FolderSel::Unified(FolderRole::Archive), Icon::Archive, pick("Archive", "Archivo")),
            (FolderSel::Unified(FolderRole::Junk), Icon::Junk, pick("Junk", "No deseado")),
            (FolderSel::Unified(FolderRole::Trash), Icon::Trash, pick("Trash", "Papelera")),
        ];
        let outbox = app.session.outbox_entries().len();
        if outbox > 0 || current == FolderSel::Outbox {
            let on = !searching && current == FolderSel::Outbox;
            if sidebar_item(
                ui,
                Some(Icon::Send),
                pick("Outbox", "Bandeja de salida"),
                u32::try_from(outbox).unwrap_or(u32::MAX),
                on,
            )
            .clicked()
            {
                app.session.select_folder(FolderSel::Outbox);
                app.mail.search.clear();
            }
        }
        for (sel, ic, label) in favs {
            let count = match sel {
                FolderSel::Unified(r @ (FolderRole::Inbox | FolderRole::Junk)) => app.session.unified_unread(r),
                FolderSel::Unified(FolderRole::Drafts) => {
                    let ids: Vec<_> = app
                        .session
                        .account_labels()
                        .iter()
                        .flat_map(|l| {
                            app.session
                                .folders_of(l.id)
                                .into_iter()
                                .filter(|f| f.role == FolderRole::Drafts)
                                .map(|f| f.id)
                                .collect::<Vec<_>>()
                        })
                        .collect();
                    ids.into_iter().map(|f| app.session.count(f).total).sum()
                }
                _ => 0,
            };
            let on = !searching && current == sel;
            if sidebar_item(ui, Some(ic), label, u32::try_from(count).unwrap_or(u32::MAX), on).clicked() {
                app.session.select_folder(sel);
                app.mail.search.clear();
            }
        }
        smart_section(app, ui, current, searching);
        ui.add_space(12.0);
        section_label(ui, pick("Accounts", "Cuentas"));
        ui.add_space(2.0);
        let labels = app.session.account_labels().to_vec();
        if !app.mail.accounts_init {
            app.mail.accounts_init = true;
            if let Some(first) = labels.first() {
                app.mail.expanded_accounts.insert(first.id);
            }
        }
        let rows = app.session.accounts_overview();
        for l in labels {
            // UX-17: el ojo cerrado oculta la cuenta (sus carpetas y sus correos en las vistas de
            // todas las cuentas).
            let visible = app.session.account_visible(l.id);
            let open = visible && app.mail.expanded_accounts.contains(&l.id);
            let color = rgb_u32(app.session.account_color(l.id));
            let (head, eye) = account_header(ui, &l.name, &l.email, open, visible, color);
            if eye {
                app.session.toggle_account_visible(l.id);
            } else if head.clicked() && visible {
                if open {
                    app.mail.expanded_accounts.remove(&l.id);
                } else {
                    app.mail.expanded_accounts.insert(l.id);
                }
            }
            // Clic derecho: configurar o quitar la cuenta (Ajustes → Cuentas).
            let key = rows.iter().find(|r| r.aid == Some(l.id)).map(|r| r.id.clone()).unwrap_or_default();
            let mut action: Option<bool> = None;
            let manage = app.session.can_manage_folders(l.id);
            let mut folder_act: Option<FolderAct> = None;
            let mut drop_to: Option<iuredesk_model::FolderId> = None;
            let mut recolor: Option<Option<u32>> = None;
            egui::Popup::context_menu(&head).show(|ui| {
                // UX-28: color de la cuenta.
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(RichText::new(pick("Color", "Color")).color(theme::colors(ui).text_muted));
                    for c in iuredesk_engine::Session::ACCOUNT_PALETTE {
                        let (r, resp) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::click());
                        let on = rgb_u32(c) == color;
                        ui.painter().circle_filled(r.center(), if on { 7.5 } else { 6.0 }, rgb_u32(c));
                        if on {
                            ui.painter().circle_stroke(r.center(), 7.5, Stroke::new(1.5, theme::colors(ui).text));
                        }
                        let resp = resp.on_hover_text(format!("#{c:06X}"));
                        iurefficient_ui::a11y::toggle(&resp, &format!("{} #{c:06X}", pick("Color", "Color")), on);
                        if resp.clicked() {
                            recolor = Some(Some(c));
                            ui.close();
                        }
                    }
                });
                if app.session.prefs.account_colors.contains_key(&l.id.0)
                    && icons::menu_item(ui, Some(Icon::Undo), pick("Default color", "Color predeterminado")).clicked()
                {
                    recolor = Some(None);
                    ui.close();
                }
                ui.separator();
                if manage && icons::menu_item(ui, Some(Icon::Folder), pick("New folder…", "Nueva carpeta…")).clicked()
                {
                    folder_act = Some(FolderAct::New(l.id, None));
                    ui.close();
                }
                if icons::menu_item(ui, Some(Icon::Settings), pick("Account settings…", "Configurar cuenta…")).clicked()
                {
                    action = Some(false);
                    ui.close();
                }
                if !key.is_empty()
                    && icons::menu_item(ui, Some(Icon::Trash), pick("Remove account…", "Eliminar cuenta…")).clicked()
                {
                    action = Some(true);
                    ui.close();
                }
            });
            if let Some(c) = recolor {
                app.session.set_account_color(l.id, c);
            }
            match action {
                Some(false) => {
                    let edit = (!key.is_empty()).then(|| key.clone());
                    app.open_settings(crate::settings::Section::Accounts, edit, None);
                }
                Some(true) => app.open_settings(crate::settings::Section::Accounts, None, Some(key.clone())),
                None => {}
            }
            if open {
                let folders: Vec<(iuredesk_model::FolderId, FolderRole, String)> =
                    app.session.folders_of(l.id).into_iter().map(|f| (f.id, f.role, f.name.clone())).collect();
                for (fid, role, name) in folders {
                    let unread = if matches!(role, FolderRole::Sent | FolderRole::Drafts | FolderRole::Trash) {
                        0
                    } else {
                        app.session.count(fid).unread
                    };
                    let custom = manage && role == FolderRole::Custom;
                    ui.horizontal(|ui| {
                        ui.add_space(14.0);
                        let on = !searching && current == FolderSel::Folder(fid);
                        let r = sidebar_item(
                            ui,
                            Some(folder_icon(role)),
                            &name,
                            u32::try_from(unread).unwrap_or(u32::MAX),
                            on,
                        );
                        if r.clicked() {
                            app.session.select_folder(FolderSel::Folder(fid));
                            app.mail.search.clear();
                        }
                        // P.8: soltar correos aquí los mueve a esta carpeta.
                        if crate::mail_drag::folder(ui, &r, &name) {
                            drop_to = Some(fid);
                        }
                        // F7.1: clic derecho → nueva (sub)carpeta, renombrar, eliminar.
                        if manage {
                            egui::Popup::context_menu(&r).show(|ui| {
                                if icons::menu_item(ui, Some(Icon::Folder), pick("New folder…", "Nueva carpeta…"))
                                    .clicked()
                                {
                                    folder_act = Some(FolderAct::New(l.id, None));
                                    ui.close();
                                }
                                if custom {
                                    if icons::menu_item(
                                        ui,
                                        Some(Icon::Plus),
                                        pick("New subfolder…", "Nueva subcarpeta…"),
                                    )
                                    .clicked()
                                    {
                                        folder_act = Some(FolderAct::New(l.id, Some(fid)));
                                        ui.close();
                                    }
                                    if icons::menu_item(ui, Some(Icon::Rename), pick("Rename…", "Renombrar…")).clicked()
                                    {
                                        folder_act = Some(FolderAct::Rename(fid, name.clone()));
                                        ui.close();
                                    }
                                    if icons::menu_item(
                                        ui,
                                        Some(Icon::Trash),
                                        pick("Delete folder…", "Eliminar carpeta…"),
                                    )
                                    .clicked()
                                    {
                                        folder_act = Some(FolderAct::Delete(fid));
                                        ui.close();
                                    }
                                }
                            });
                        }
                    });
                }
            }
            if let Some(f) = drop_to.take() {
                app.run(&ctx, &format!("mail.move:{}", f.get()));
            }
            match folder_act {
                Some(FolderAct::New(account, parent)) => {
                    app.mail.folder_dialog = Some(FolderDialog {
                        kind: FolderDialogKind::New { account, parent },
                        name: String::new(),
                        error: None,
                    });
                }
                Some(FolderAct::Rename(folder, name)) => {
                    app.mail.folder_dialog =
                        Some(FolderDialog { kind: FolderDialogKind::Rename { folder }, name, error: None });
                }
                Some(FolderAct::Delete(f)) => app.run(&ctx, &format!("mail.delete_folder:{}", f.get())),
                None => {}
            }
            ui.add_space(2.0);
        }
        ui.add_space(8.0);
        if ui
            .add(
                egui::Button::new(
                    RichText::new(pick("+ Add account", "+ Agregar cuenta")).color(theme::colors(ui).accent),
                )
                .frame(false),
            )
            .clicked()
        {
            app.run(&ctx, "app.add_account");
        }
    });
}

/// P.7: las carpetas inteligentes, con sus no leídos; clic derecho para renombrar o borrar.
fn smart_section(app: &mut DeskApp, ui: &mut Ui, current: FolderSel, searching: bool) {
    let smart: Vec<(u32, String)> = app.session.smart_folders().iter().map(|s| (s.id, s.name.clone())).collect();
    if smart.is_empty() {
        return;
    }
    ui.add_space(12.0);
    section_label(ui, pick("Smart folders", "Carpetas inteligentes"));
    ui.add_space(2.0);
    let mut act: Option<(u32, String, bool)> = None;
    for (id, name) in smart {
        let unread = app.session.smart_unread(id);
        let on = !searching && current == FolderSel::Smart(id);
        let r = sidebar_item(ui, Some(Icon::Search), &name, u32::try_from(unread).unwrap_or(u32::MAX), on);
        if r.clicked() {
            app.session.select_folder(FolderSel::Smart(id));
            app.mail.search.clear();
        }
        let query = app.session.smart_folder(id).map(|s| s.query.clone()).unwrap_or_default();
        let r = r.on_hover_text(format!("{} {query}", pick("Search:", "Búsqueda:")));
        egui::Popup::context_menu(&r).show(|ui| {
            if icons::menu_item(ui, Some(Icon::Rename), pick("Rename…", "Renombrar…")).clicked() {
                act = Some((id, name.clone(), false));
                ui.close();
            }
            if icons::menu_item(ui, Some(Icon::Trash), pick("Delete smart folder", "Eliminar carpeta inteligente"))
                .clicked()
            {
                act = Some((id, name.clone(), true));
                ui.close();
            }
        });
    }
    match act {
        Some((id, _, true)) => {
            let ctx = ui.ctx().clone();
            app.run(&ctx, &format!("mail.delete_smart:{id}"));
        }
        Some((id, name, false)) => {
            app.mail.folder_dialog =
                Some(FolderDialog { kind: FolderDialogKind::RenameSmart { id }, name, error: None });
        }
        None => {}
    }
}

/// Encabezado plegable de una cuenta, con su ojo (UX-17). Devuelve el encabezado y si se pulsó el
/// ojo.
fn account_header(
    ui: &mut Ui,
    name: &str,
    email: &str,
    open: bool,
    visible: bool,
    color: Color32,
) -> (egui::Response, bool) {
    let c = theme::colors(ui);
    let d = theme::density(ui.ctx());
    let h = d.row_height().max(26.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, 6.0, c.hover);
    }
    // El ojo, a la derecha (como en Blender): abierto se ve, cerrado se oculta.
    let eye_rect = Rect::from_center_size(pos2(rect.right() - 14.0, rect.center().y), vec2(22.0, 22.0));
    let eye = ui.interact(eye_rect, resp.id.with("eye"), Sense::click());
    if eye.hovered() {
        ui.painter().rect_filled(eye_rect, 4.0, c.hover);
    }
    icons::paint(
        ui.painter(),
        eye_rect.shrink(4.0),
        if visible { Icon::Eye } else { Icon::EyeOff },
        if visible { c.text_muted } else { c.text_muted.gamma_multiply(0.7) },
        c.accent,
    );
    let tip = if visible {
        pick(
            "Hide this account (its folders and its mail in «all accounts» views)",
            "Ocultar esta cuenta (sus carpetas y sus correos en las vistas de todas las cuentas)",
        )
    } else {
        pick("Show this account", "Mostrar esta cuenta")
    };
    let eye = eye.on_hover_text(tip);
    iurefficient_ui::a11y::toggle(
        &eye,
        &format!("{} {}", pick("Visible:", "Visible:"), if email.is_empty() { name } else { email }),
        visible,
    );
    let ir = Rect::from_center_size(pos2(rect.left() + 12.0, rect.center().y), vec2(12.0, 12.0));
    icons::paint(
        ui.painter(),
        ir,
        if open { Icon::ChevronDown } else { Icon::ChevronRight },
        c.text_muted,
        c.text_muted,
    );
    let font = theme::bold_font(ui.ctx(), d.small_size() + 0.5);
    let label = if email.is_empty() { name } else { email };
    let ink = if visible { c.text } else { c.text_muted };
    // UX-28: el color de la cuenta (el mismo de la franja en las vistas de varias cuentas).
    let dot = if visible { color } else { color.gamma_multiply(0.45) };
    ui.painter().circle_filled(pos2(rect.left() + 28.0, rect.center().y), 4.0, dot);
    let g = iurefficient_ui::widgets::text::elided(ui, label, font, ink, rect.width() - 66.0);
    ui.painter().galley(pos2(rect.left() + 38.0, rect.center().y - g.size().y / 2.0), g, ink);
    iurefficient_ui::a11y::toggle(&resp, &format!("{name} <{email}>"), open);
    (resp, eye.clicked())
}

fn today_panel(app: &mut DeskApp, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let c = theme::colors(ui);
    let zone = app.session.zone();
    let now = app.session.now();
    let today = app.session.today();
    ui.add_space(4.0);
    hairline(ui);
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        section_label(ui, pick("Today", "Hoy"));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let d = format!("{} {}", iuredesk_engine::time::weekday_short(today), today.format("%d"));
            ui.label(RichText::new(d).size(theme::density(ui.ctx()).small_size()).color(c.text_muted));
        });
    });
    ui.add_space(4.0);
    let events: Vec<_> = app.session.today_events().into_iter().filter(|o| o.all_day || o.end > now).take(4).collect();
    if events.is_empty() {
        ui.label(RichText::new(pick("No more events today", "No tienes más citas hoy")).color(c.text_muted));
    }
    for o in &events {
        let time = if o.all_day {
            pick("All day", "Todo el día").to_string()
        } else {
            zone.local(o.start).format("%H:%M").to_string()
        };
        let resp = ui
            .horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (bar, _) = ui.allocate_exact_size(vec2(3.0, 16.0), Sense::hover());
                ui.painter().rect_filled(bar, 1.5, crate::widgets::rgb(o.color));
                ui.add_sized(
                    vec2(if o.all_day { 70.0 } else { 38.0 }, 16.0),
                    egui::Label::new(RichText::new(time).color(c.accent).strong()),
                );
                let w = ui.available_width();
                let g = iurefficient_ui::widgets::text::elided(ui, &o.summary, theme::body_font(ui.ctx()), c.text, w);
                ui.label(egui::WidgetText::Galley(g));
            })
            .response
            .interact(Sense::click());
        iurefficient_ui::a11y::button(&resp, &o.summary);
        if resp.clicked() {
            app.session.module = iuredesk_engine::Module::Calendar;
        }
    }
    crate::iure::today_items(app, ui);
    crate::rules_ui::today_followups(app, ui);
    let tasks = app.session.due_tasks();
    if !tasks.is_empty() {
        ui.add_space(4.0);
        for t in tasks.iter().take(3) {
            let overdue = t.is_overdue(app.session.now(), today);
            let resp = ui
                .horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let (r, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
                    ui.painter().rect_stroke(
                        r.shrink(1.0),
                        3.0,
                        Stroke::new(1.3, if overdue { c.danger } else { c.text_muted }),
                        egui::StrokeKind::Inside,
                    );
                    let w = ui.available_width();
                    let g = iurefficient_ui::widgets::text::elided(
                        ui,
                        &t.summary,
                        theme::body_font(ui.ctx()),
                        if overdue { c.danger } else { c.text },
                        w,
                    );
                    ui.label(egui::WidgetText::Galley(g));
                })
                .response
                .interact(Sense::click());
            iurefficient_ui::a11y::button(&resp, &t.summary);
            if resp.clicked() {
                app.session.module = iuredesk_engine::Module::Tasks;
            }
        }
        if tasks.len() > 3 {
            ui.label(
                RichText::new(format!("+{} {}", tasks.len() - 3, pick("more tasks", "tareas más")))
                    .color(c.text_muted)
                    .size(theme::density(&ctx).small_size()),
            );
        }
    }
    ui.add_space(6.0);
}

// ---------------------------------------------------------------------------------------------
// Lista

/// La bandeja de salida: lo que espera su hora (deshacer, programado, reintento) o falló.
fn outbox_view(app: &mut DeskApp, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let c = theme::colors(ui);
    let entries = app.session.outbox_entries();
    egui::Frame::new().inner_margin(egui::Margin { left: 14, right: 10, top: 10, bottom: 8 }).show(ui, |ui| {
        pane_title(
            ui,
            pick("Outbox", "Bandeja de salida"),
            &format!("{} {}", entries.len(), pick("messages", "mensajes")),
        );
    });
    hairline(ui);
    if entries.is_empty() {
        EmptyState::new(Icon::Send, pick("Nothing waiting to be sent", "No hay nada esperando para enviarse"))
            .body(pick(
                "Messages wait here during the undo window, until their scheduled time, or while offline.",
                "Aquí esperan los mensajes durante la ventana para deshacer, hasta su hora programada o mientras no hay conexión.",
            ))
            .show(ui);
        // Mientras haya algo, se vuelve a mirar cada segundo.
        return;
    }
    ctx.request_repaint_after(std::time::Duration::from_secs(1));
    let now = chrono::Utc::now();
    let zone = app.session.zone();
    let mut cancel = None;
    let mut retry = None;
    egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt("outbox-scroll").show(ui, |ui| {
        for e in &entries {
            egui::Frame::new().inner_margin(egui::Margin::symmetric(14, 8)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        let subject =
                            if e.subject.trim().is_empty() { pick("(no subject)", "(sin asunto)") } else { &e.subject };
                        ui.label(RichText::new(subject).strong().color(c.text));
                        ui.label(RichText::new(format!("{} {}", pick("To:", "Para:"), e.to)).color(c.text_muted));
                        let state = match e.state {
                            iuredesk_engine::iuredesk_compose::OutboxState::Failed => e
                                .last_error
                                .as_ref()
                                .map(|er| {
                                    er.message(if iuredesk_engine::lang::spanish() {
                                        iuredesk_engine::iuredesk_compose::Lang::Es
                                    } else {
                                        iuredesk_engine::iuredesk_compose::Lang::En
                                    })
                                })
                                .unwrap_or_else(|| pick("Failed", "Falló").to_string()),
                            iuredesk_engine::iuredesk_compose::OutboxState::Sending => {
                                pick("Sending…", "Enviando…").to_string()
                            }
                            iuredesk_engine::iuredesk_compose::OutboxState::Waiting if e.scheduled => format!(
                                "{} {}",
                                pick("Scheduled for", "Programado para"),
                                iuredesk_engine::compose::schedule_label(e.not_before, now, zone)
                            ),
                            iuredesk_engine::iuredesk_compose::OutboxState::Waiting if e.attempts > 0 => format!(
                                "{} {}",
                                pick("Will retry", "Se reintentará"),
                                iuredesk_engine::compose::schedule_label(e.not_before, now, zone)
                            ),
                            iuredesk_engine::iuredesk_compose::OutboxState::Waiting => {
                                let secs = (e.not_before - now).num_seconds().max(0);
                                format!("{} {secs} s", pick("Sending in", "Se envía en"))
                            }
                        };
                        let failed = e.state == iuredesk_engine::iuredesk_compose::OutboxState::Failed;
                        ui.add(
                            egui::Label::new(RichText::new(state).color(if failed { c.danger } else { c.text_muted }))
                                .wrap(),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .button(pick("Edit", "Editar"))
                            .on_hover_text(pick("Stop sending and reopen", "Detener el envío y reabrir"))
                            .clicked()
                        {
                            cancel = Some(e.id);
                        }
                        if e.state != iuredesk_engine::iuredesk_compose::OutboxState::Sending
                            && ui.button(pick("Send now", "Enviar ya")).clicked()
                        {
                            retry = Some(e.id);
                        }
                    });
                });
            });
            hairline(ui);
        }
    });
    if let Some(id) = cancel {
        match app.session.outbox_cancel(id) {
            Ok(out) => app.outcome(&ctx, out),
            Err(e) => app.notice(iuredesk_engine::Notice::error(e.text())),
        }
    }
    if let Some(id) = retry {
        app.session.outbox_retry(id);
    }
}

/// Barra de acciones con varios mensajes seleccionados: cuántos, seleccionar todo o nada, y lo que
/// se hace con todos a la vez (marcar leídos o no leídos, archivar, eliminar, mover y más).
/// Ancho que ocupan las acciones de la barra de selección (seis botones y separación).
const ACTIONS_WIDTH: f32 = 6.0 * 26.0 + 16.0;

fn bulk_bar(app: &mut DeskApp, ui: &mut Ui, rows: &[ListRow]) {
    let ctx = ui.ctx().clone();
    let c = theme::colors(ui);
    let n = app.mail.list.selection.len();
    let key_of = |i: usize| rows.get(i).map_or(u64::MAX - i as u64, |r| r.id.get());
    let mut select_all = false;
    let mut clear = false;
    let mut cmd: Option<&str> = None;
    // Una línea, como una barra de herramientas: a la izquierda cuántos (con ✕ para quitar la
    // selección y «Seleccionar todos»), a la derecha las acciones con icono y su nombre al pasar.
    egui::Frame::new()
        .fill(c.selection_inactive)
        .stroke(egui::Stroke::new(1.0, c.separator))
        .corner_radius(8)
        .inner_margin(egui::Margin::symmetric(8, 4))
        .outer_margin(egui::Margin::symmetric(6, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if icons::icon_button(ui, Icon::Close, pick("Clear selection (Esc)", "Quitar selección (Esc)"), true)
                    .clicked()
                {
                    clear = true;
                }
                ui.label(RichText::new(format!("{n} {}", pick("selected", "seleccionados"))).strong().color(c.text));
                let all = format!("{} ({})", pick("Select all", "Seleccionar todos"), rows.len());
                // El enlace solo si cabe junto a las acciones; si no, queda en «Más acciones».
                let room = ui.available_width() - ACTIONS_WIDTH;
                let fits = ui.fonts_mut(|f| {
                    f.layout_no_wrap(all.clone(), egui::TextStyle::Small.resolve(ui.style()), c.text).size().x
                }) <= room;
                if n < rows.len() && fits && ui.link(RichText::new(&all).small()).on_hover_text("Ctrl+A").clicked() {
                    select_all = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    // De derecha a izquierda: «Más» al final.
                    let more = ui.add(
                        egui::Button::new(egui::Atom::custom(egui::IdSalt::new("mas"), egui::vec2(18.0, 18.0)))
                            .frame_when_inactive(false),
                    );
                    let side = egui::Rect::from_center_size(more.rect.center(), egui::vec2(18.0, 18.0));
                    icons::paint(ui.painter(), side, Icon::MoreHorizontal, c.text, c.accent);
                    let more = more.on_hover_text(pick("More actions", "Más acciones"));
                    crate::widgets::named(
                        &more,
                        egui::Role::Button,
                        pick("More actions for the selection", "Más acciones para la selección"),
                    );
                    egui::Popup::menu(&more).show(|ui| {
                        if n < rows.len() && icons::menu_item(ui, Some(Icon::List), &all).clicked() {
                            select_all = true;
                            ui.close();
                        }
                        for (id, icon, en, es) in [
                            ("mail.toggle_flag", Icon::Flag, "Flag / unflag", "Marcar / quitar seguimiento"),
                            ("mail.snooze", Icon::Clock, "Snooze…", "Posponer…"),
                            ("mail.label", Icon::Tag, "Label…", "Etiquetar…"),
                            ("mail.category", Icon::Tag, "Category…", "Categoría…"),
                        ] {
                            if icons::menu_item(ui, Some(icon), pick(en, es)).clicked() {
                                cmd = Some(id);
                                ui.close();
                            }
                        }
                    });
                    ui.add_space(4.0);
                    for (id, icon, en, es) in [
                        ("mail.delete", Icon::Trash, "Delete", "Eliminar"),
                        ("mail.move", Icon::Folder, "Move to…", "Mover a…"),
                        ("mail.archive", Icon::Archive, "Archive", "Archivar"),
                        ("mail.mark_unread", Icon::Mail, "Mark as unread", "Marcar como no leídos"),
                        ("mail.mark_read", Icon::Check, "Mark as read", "Marcar como leídos"),
                    ] {
                        if icons::icon_button(ui, icon, pick(en, es), true).clicked() {
                            cmd = Some(id);
                        }
                    }
                });
            });
        });
    if select_all {
        app.mail.list.selection.select_all(rows.len(), &key_of);
    }
    // Esc quita la selección (si no se está escribiendo en un campo).
    let esc = ui.input(|i| i.key_pressed(egui::Key::Escape)) && !ctx.egui_wants_keyboard_input();
    if clear || esc {
        app.mail.list.selection.clear();
    }
    if select_all || clear || esc {
        let ids: Vec<MessageId> = app.mail.list.selection.keys().map(MessageId).collect();
        app.session.set_selection(ids, None);
    }
    if let Some(id) = cmd {
        app.run(&ctx, id);
    }
}

fn message_list(app: &mut DeskApp, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let c = theme::colors(ui);
    if app.session.folder_sel() == FolderSel::Outbox && app.session.search_query().is_empty() {
        outbox_view(app, ui);
        return;
    }
    let view = (app.session.folder_sel(), app.session.search_query().to_string());
    if app.mail.list_for.as_ref() != Some(&view) {
        app.mail.list = ListState::default();
        app.mail.list_for = Some(view);
    }
    if let Some((idx, id)) = app.session.take_focus_request() {
        let step = app.session.take_step_request();
        if step && app.mail.list.selection.checking() {
            // UX-26: con filas marcadas, `j`/`k` solo mueven el cursor (como en Gmail).
            let rows = app.session.rows_shared();
            let key_of = |i: usize| rows.get(i).map_or(u64::MAX - i as u64, |r| r.id.get());
            app.mail.list.selection.move_to(idx, false, true, &key_of);
        } else {
            app.mail.list.selection.select_only(idx, id.get());
            app.session.set_selection(vec![id], Some(id));
        }
        app.mail.list.scroll_to(idx);
    }
    let rows = app.session.rows_shared();
    // UX-26: `x` marca o desmarca la fila del cursor (o la del abierto).
    if std::mem::take(&mut app.mail.toggle_check) {
        let key_of = |i: usize| rows.get(i).map_or(u64::MAX - i as u64, |r| r.id.get());
        let at = app.mail.list.selection.cursor().or_else(|| {
            let f = app.session.focused()?;
            rows.iter().position(|r| r.id == f)
        });
        if let Some(i) = at.filter(|i| *i < rows.len()) {
            app.mail.list.selection.check(i, &key_of);
            let sel: Vec<MessageId> = app.mail.list.selection.keys().map(MessageId).collect();
            let keep = app.session.focused().filter(|f| sel.contains(f));
            app.session.set_selection(sel, keep);
        }
    }
    // UX-24: «Seleccionar sus correos» marca esas filas como con las casillas.
    if let Some(ids) = app.session.take_select_request() {
        let key_of = |i: usize| rows.get(i).map_or(u64::MAX - i as u64, |r| r.id.get());
        let want: HashSet<MessageId> = ids.into_iter().collect();
        app.mail.list.selection.clear();
        let mut first = None;
        for (i, _) in rows.iter().enumerate().filter(|(_, r)| want.contains(&r.id)) {
            app.mail.list.selection.check(i, &key_of);
            first.get_or_insert(i);
        }
        if let Some(i) = first {
            app.mail.list.scroll_to(i);
        }
        let sel: Vec<MessageId> = app.mail.list.selection.keys().map(MessageId).collect();
        app.session.set_selection(sel, None);
    }
    let conversations = app.session.prefs.conversations && app.session.search_query().is_empty();

    // Encabezado: carpeta, total, conversaciones y densidad.
    let mut collapse_list = false;
    egui::Frame::new().inner_margin(egui::Margin { left: 14, right: 10, top: 10, bottom: 8 }).show(ui, |ui| {
        ui.horizontal(|ui| {
            let n = rows.len();
            let detail = if conversations {
                format!("{n} {}", pick("conversations", "conversaciones"))
            } else {
                format!("{n} {}", pick("messages", "mensajes"))
            };
            pane_title(ui, &app.session.folder_title(), &detail);
            if app.session.is_loading() {
                ui.add(egui::Spinner::new().size(12.0));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                // UX-18: plegar la lista (la lectura ocupa su lugar).
                if icons::icon_button(
                    ui,
                    Icon::ChevronLeft,
                    pick("Hide the message list", "Ocultar la lista de correos"),
                    true,
                )
                .clicked()
                {
                    collapse_list = true;
                }
                crate::rules_ui::iure_filter_button(app, ui);
                // P.7: la búsqueda en curso se guarda como carpeta inteligente.
                if !app.session.search_query().trim().is_empty()
                    && icons::icon_button(
                        ui,
                        Icon::Folder,
                        pick("Save as smart folder", "Guardar como carpeta inteligente"),
                        true,
                    )
                    .clicked()
                {
                    app.mail.folder_dialog =
                        Some(FolderDialog { kind: FolderDialogKind::SaveSearch, name: String::new(), error: None });
                }
                let conv_on = app.session.prefs.conversations;
                let r = icons::icon_button(
                    ui,
                    Icon::List,
                    if conv_on {
                        pick("Show individual messages", "Ver mensajes sueltos")
                    } else {
                        pick("Group by conversation", "Agrupar por conversación")
                    },
                    true,
                );
                if conv_on {
                    ui.painter().rect_stroke(
                        r.rect.shrink(1.0),
                        5.0,
                        Stroke::new(1.0, c.accent),
                        egui::StrokeKind::Inside,
                    );
                }
                if r.clicked() {
                    app.run(&ctx, "mail.toggle_conversations");
                }
                select_menu(app, ui);
            });
        });
    });
    if collapse_list {
        app.run(&ctx, "view.toggle_list");
    }
    // Varios mensajes seleccionados: sus acciones, a la vista.
    if app.mail.list.selection.len() >= 2 {
        bulk_bar(app, ui, &rows);
    }
    crate::rules_ui::category_tabs(app, ui);
    hairline(ui);

    if rows.is_empty() {
        if app.session.is_loading() {
            return;
        }
        let searching = !app.session.search_query().is_empty();
        let (title, body) = if searching {
            (
                pick("No results", "Sin resultados"),
                pick(
                    "Try other words, or operators like from:, has:attachment, before:2026-01-01.",
                    "Prueba otras palabras u operadores como de:, tiene:adjunto, antes:2026-01-01.",
                ),
            )
        } else {
            (
                pick("Nothing here", "Nada por aquí"),
                pick(
                    "Messages that arrive in this folder will show up here.",
                    "Los mensajes que lleguen a esta carpeta aparecerán aquí.",
                ),
            )
        };
        EmptyState::new(if searching { Icon::Search } else { Icon::Inbox }, title).body(body).show(ui);
        return;
    }

    let density = app.session.prefs.density;
    let now = app.session.now();
    let zone = app.session.zone();
    let body_font = theme::body_font(&ctx);
    let small_font = theme::small_font(&ctx);
    let bold_font = theme::bold_font(&ctx, body_font.size);
    let sent_like: HashSet<iuredesk_model::FolderId> = app
        .session
        .account_labels()
        .to_vec()
        .iter()
        .flat_map(|l| {
            app.session
                .folders_of(l.id)
                .into_iter()
                .filter(|f| matches!(f.role, FolderRole::Sent | FolderRole::Drafts))
                .map(|f| f.id)
                .collect::<Vec<_>>()
        })
        .collect();
    let list_label = format!("{} {}", pick("Messages in", "Mensajes de"), app.session.folder_title());
    let hover = ctx.pointer_hover_pos();
    let mut badge_tip: Option<String> = None;
    // UX-28: en las vistas de varias cuentas, una franja con el color de la cuenta de cada fila.
    let account_ink: HashMap<iuredesk_model::AccountId, Color32> = if app.session.view_mixes_accounts() {
        app.session.account_labels().iter().map(|l| (l.id, rgb_u32(app.session.account_color(l.id)))).collect()
    } else {
        HashMap::new()
    };
    let DeskApp { session, mail, panes, avatars, .. } = app;
    let rows_for_key = std::sync::Arc::clone(&rows);
    let key_of = move |i: usize| rows_for_key.get(i).map_or(u64::MAX - i as u64, |r| r.id.get());
    // Casillas: seleccionar varios sin teclas (Ctrl/Mayús+clic y Ctrl+A también sirven).
    let mut lv = ListView::new("mail-list", &mut mail.columns, rows.len()).label(list_label).checkboxes(true);
    if density != DensityPref::Dense {
        let h = if density == DensityPref::Comfortable { 62.0 } else { 48.0 };
        lv = lv.row_height(h).header(false);
    }
    let mut hovered_row: Option<MessageId> = None;
    // P.8: dónde empezó la pulsación (para saber qué fila se arrastra).
    let press = ui.input(|i| i.pointer.press_origin().filter(|_| i.pointer.primary_down()));
    let mut press_row: Option<MessageId> = None;
    // UX-25: iconos de la fila bajo el ratón (en lugar de la fecha) y su estado.
    let mut row_tools: Option<(MessageId, Rect, bool)> = None;
    let out = lv.show(ui, &mut mail.list, key_of, |row| {
        let Some(&ListRow { id, count }) = rows.get(row.index) else { return };
        // Toda la franja de la fila (también la casilla, que queda fuera de `row.rect`).
        let row_hovered = hover.is_some_and(|p| p.y >= row.rect.top() && p.y < row.rect.bottom());
        if row_hovered {
            hovered_row = Some(id);
        }
        if press.is_some_and(|p| p.y >= row.rect.top() && p.y < row.rect.bottom()) {
            press_row = Some(id);
        }
        let Some(env) = session.envelope(id).cloned() else { return };
        let unread = !env.flags.seen;
        let labels = session.message_labels(&env);
        let badge = session.iure_badge(id);
        if let Some(b) = &badge {
            row.describe(b.tip.get());
        }
        row.style(RowStyle { unread, flagged: env.flags.flagged, muted: false });
        if let Some(ink) = account_ink.get(&env.account) {
            let r = row.rect;
            let bar = Rect::from_min_max(pos2(r.left() + 1.0, r.top() + 4.0), pos2(r.left() + 4.0, r.bottom() - 4.0));
            row.painter().rect_filled(bar, 1.5, *ink);
        }
        let col = *row.colors();
        let dark = col.dark;
        let who = if sent_like.contains(&env.folder) {
            let to = env.to.first().map(|m| m.display().to_string()).unwrap_or_default();
            format!("{} {to}", pick("To:", "Para:"))
        } else {
            env.sender_display().to_string()
        };
        let date = list_date(env.date, now, zone);
        // UX-5: con la cápsula, la etiqueta «[Iurefficient]» del asunto sobra.
        let shown = if badge.is_some() {
            iuredesk_engine::iuredesk_rules::iure_mail::display_subject(&env.subject)
        } else {
            env.subject.as_str()
        };
        let subject =
            if shown.trim().is_empty() { pick("(no subject)", "(sin asunto)").to_string() } else { shown.to_string() };
        if unread {
            row.describe(pick("unread", "no leído"));
        }
        if env.flags.flagged {
            row.describe(pick("flagged", "marcado"));
        }
        if env.has_attachments {
            row.describe(pick("attachment", "adjunto"));
        }
        if density == DensityPref::Dense {
            if env.flags.flagged {
                row.icon_colored(0, Icon::Flag, col.warning, col.warning);
            } else if env.flags.answered {
                row.icon_colored(0, Icon::Reply, col.text_muted, col.text_muted);
            }
            let who_text = if count > 1 { format!("{who}  ({count})") } else { who };
            row.text(1, &who_text);
            // F5.3: insignia Iurefficient y etiquetas como puntos de color antes del asunto.
            let cell = row.cell(2);
            let mut x = cell.left();
            if let Some(b) = &badge {
                // UX-5: en densa, solo el símbolo de Iurefficient en el color de la marca.
                let br = Rect::from_min_size(pos2(x, cell.center().y - 6.0), vec2(11.0, 12.0));
                crate::iure_badge::paint_dot(row.painter(), br, dark);
                if hover.is_some_and(|h| br.expand(3.0).contains(h)) {
                    badge_tip = Some(b.tip.get().to_string());
                }
                x += 17.0;
            }
            x += crate::rules_ui::paint_label_chips(row.painter(), &ctx, pos2(x, cell.center().y), 40.0, &labels, true);
            if x > cell.left() {
                x += 2.0;
            }
            let subj_font = if unread { bold_font.clone() } else { body_font.clone() };
            row.text_in(Rect::from_min_max(pos2(x, cell.top()), cell.max), Align::Min, &subject, subj_font, col.text);
            if row_hovered {
                let date_cell = row.cell(4);
                let strip = Rect::from_min_max(
                    pos2(date_cell.right() - ROW_TOOLS_W, date_cell.top()),
                    pos2(date_cell.right(), date_cell.bottom()),
                );
                paint_row_tools(row.painter(), strip, env.flags.seen, hover, &col);
                row_tools = Some((id, strip, env.flags.seen));
                return;
            }
            if env.has_attachments {
                row.icon_colored(3, Icon::Attachment, col.text_muted, col.text_muted);
            }
            row.text_muted(4, &date);
            return;
        }
        // Dos líneas (cómoda con avatar).
        let r = row.rect;
        let mut left = r.left() + 14.0;
        if density == DensityPref::Comfortable {
            let center = pos2(left + 17.0, r.center().y);
            let addr = env.from.first().map(|m| m.addr.as_str()).unwrap_or("");
            // UX-28: la foto del contacto si la libreta la trae.
            let photo = session.photo_for(addr).and_then(|h| avatars.get(&ctx, session.store(), h));
            crate::avatars::paint(
                row.painter(),
                center,
                34.0,
                env.from.first().and_then(|m| m.name.as_deref()).unwrap_or(""),
                addr,
                photo.as_ref(),
            );
            left += 46.0;
        }
        let right = r.right() - 12.0;
        let mid = r.center().y;
        let line1 = Rect::from_min_max(pos2(left, r.top() + 4.0), pos2(right, mid + 1.0));
        let line2 = Rect::from_min_max(pos2(left, mid - 1.0), pos2(right, r.bottom() - 4.0));
        // Línea 1: remitente y fecha.
        let date_font = if unread { bold_font.clone() } else { small_font.clone() };
        let date_color = if unread { col.accent } else { col.text_muted };
        let date_w = if row_hovered { ROW_TOOLS_W } else { 76.0 };
        let date_rect = Rect::from_min_max(pos2(line1.right() - date_w, line1.top()), line1.max);
        if row_hovered {
            paint_row_tools(row.painter(), date_rect, env.flags.seen, hover, &col);
            row_tools = Some((id, date_rect, env.flags.seen));
        } else {
            row.text_in(date_rect, Align::Max, &date, date_font, date_color);
        }
        let who_font = if unread { bold_font.clone() } else { body_font.clone() };
        let count_w = if count > 1 { 30.0 } else { 0.0 };
        let who_rect = Rect::from_min_max(line1.min, pos2(line1.right() - date_w - 8.0 - count_w, line1.bottom()));
        // F5.3: insignia Iurefficient a la izquierda de la fecha.
        let who_rect = if let Some(b) = &badge {
            // UX-5: cápsula (símbolo + tipo) a la izquierda de la fecha.
            let size = crate::iure_badge::capsule_size(17.0);
            let br = Rect::from_min_size(pos2(who_rect.right() - size.x + 2.0, line1.center().y - size.y / 2.0), size);
            crate::iure_badge::paint_capsule(row.painter(), br, b.kind, dark);
            if hover.is_some_and(|h| br.contains(h)) {
                badge_tip = Some(b.tip.get().to_string());
            }
            Rect::from_min_max(who_rect.min, pos2(br.left() - 6.0, who_rect.bottom()))
        } else {
            who_rect
        };
        row.text_in(who_rect, Align::Min, &who, who_font.clone(), col.text);
        if count > 1 {
            let g = row.painter().layout_no_wrap(who.clone(), who_font, col.text);
            let x = (who_rect.left() + g.size().x + 6.0).min(who_rect.right() + 4.0);
            let cr = Rect::from_min_max(pos2(x, line1.top()), pos2(x + count_w, line1.bottom()));
            row.text_in(cr, Align::Min, &count.to_string(), small_font.clone(), col.text_muted);
        }
        // Línea 2: asunto, extracto e iconos.
        let mut icons_w = 0.0;
        let icon_side = 14.0;
        let mut ix = line2.right();
        // UX-28: los adjuntos como burbuja (el primero y «+N», como Gmail); las imágenes en línea
        // (logotipos de firmas) no cuentan. Sin nombres conocidos queda el clip.
        let files: Vec<&str> = env
            .attachments
            .iter()
            .filter(|a| !a.inline && !a.filename.trim().is_empty())
            .map(|a| a.filename.as_str())
            .take(64)
            .collect();
        if let Some(first) = files.first() {
            let more = files.len().saturating_sub(1);
            let label = if more > 0 { format!("{first}  +{more}") } else { (*first).to_string() };
            let g = row.painter().layout_no_wrap(label.clone(), small_font.clone(), col.text);
            let w = (g.size().x + icon_side + 14.0).min(line2.width() * 0.4).max(icon_side + 8.0);
            let cr = Rect::from_min_max(pos2(ix - w, line2.center().y - 9.0), pos2(ix, line2.center().y + 9.0));
            row.painter().rect(cr, 9.0, col.surface_alt, Stroke::new(1.0, col.separator), egui::StrokeKind::Inside);
            let ir =
                Rect::from_center_size(pos2(cr.left() + 4.0 + icon_side / 2.0 - 1.0, cr.center().y), vec2(12.0, 12.0));
            icons::paint(row.painter(), ir, Icon::Attachment, col.text_muted, col.text_muted);
            let tr = Rect::from_min_max(pos2(ir.right() + 3.0, cr.top()), pos2(cr.right() - 6.0, cr.bottom()));
            row.text_in(tr, Align::Min, &label, small_font.clone(), col.text);
            if hover.is_some_and(|h| cr.contains(h)) {
                badge_tip = Some(files.join("\n"));
            }
            ix -= w + 6.0;
            icons_w += w + 6.0;
        }
        for (on, ic, ink) in [
            (env.flags.flagged, Icon::Flag, col.warning),
            (env.has_attachments && files.is_empty(), Icon::Attachment, col.text_muted),
        ] {
            if on {
                let ir =
                    Rect::from_center_size(pos2(ix - icon_side / 2.0, line2.center().y), vec2(icon_side, icon_side));
                icons::paint(row.painter(), ir, ic, ink, ink);
                ix -= icon_side + 6.0;
                icons_w += icon_side + 6.0;
            }
        }
        let mut text_rect = Rect::from_min_max(line2.min, pos2(line2.right() - icons_w, line2.bottom()));
        // F5.3: chips de etiquetas y categoría antes del asunto.
        if !labels.is_empty() {
            let used = crate::rules_ui::paint_label_chips(
                row.painter(),
                &ctx,
                pos2(text_rect.left(), text_rect.center().y),
                text_rect.width() * 0.45,
                &labels,
                false,
            );
            if used > 0.0 {
                text_rect.min.x += used + 2.0;
            }
        }
        let subj_font = if unread { bold_font.clone() } else { body_font.clone() };
        let g = row.painter().layout_no_wrap(subject.clone(), subj_font.clone(), col.text);
        let subj_w = g.size().x.min(text_rect.width() * 0.7);
        row.text_in(
            Rect::from_min_max(text_rect.min, pos2(text_rect.left() + subj_w, text_rect.bottom())),
            Align::Min,
            &subject,
            subj_font,
            col.text,
        );
        let prev_rect = Rect::from_min_max(pos2(text_rect.left() + subj_w + 8.0, text_rect.top()), text_rect.max);
        if prev_rect.width() > 24.0 && !env.preview.is_empty() {
            let p = painter_safe_preview(&env.preview);
            row.text_in(prev_rect, Align::Min, &p, body_font.clone(), col.text_muted);
        }
    });
    if let Some(tip) = badge_tip {
        out.response.clone().on_hover_text_at_pointer(tip);
    }
    // UX-23: la fila bajo el ratón (solo si el puntero está sobre la lista, no sobre un menú).
    let pass = ui.ctx().cumulative_pass_nr();
    let on_list = hover
        .is_some_and(|p| out.response.rect.contains(p) && ui.ctx().layer_id_at(p).is_none_or(|l| l == ui.layer_id()));
    mail.hover_row = hovered_row.filter(|_| on_list).map(|id| (id, pass));
    let tool = row_tools.filter(|_| on_list).and_then(|(id, strip, seen)| row_tools_ui(ui, id, strip, seen));
    mail.list_id = Some(out.response.id);
    // P.8: arrastrar correos (al riel o a una carpeta). Se lee del puntero, sin otro widget
    // encima de la lista (taparla le quitaría el foco y el teclado): apretar en una fila y mover
    // unos píxeles empieza el arrastre, uno por pulsación.
    let started = ui.input(|i| {
        let moved = match (i.pointer.press_origin(), i.pointer.latest_pos()) {
            (Some(a), Some(b)) => a.distance(b) > 6.0,
            _ => false,
        };
        i.pointer.primary_down().then(|| i.pointer.press_start_time()).flatten().filter(|_| moved)
    });
    let on_body = press.is_some_and(|p| {
        out.response.rect.with_max_x(out.response.rect.right() - 14.0).contains(p)
            && ui.ctx().layer_id_at(p).is_none_or(|l| l == ui.layer_id())
    });
    if let (Some(t), Some(id), true) = (started, press_row, on_body)
        && mail.drag_press != Some(t)
        && !crate::mail_drag::active(ui.ctx())
    {
        mail.drag_press = Some(t);
        let selected: Vec<MessageId> = mail.list.selection.keys().map(MessageId).collect();
        // Como en Outlook: arrastrar una fila sin seleccionar arrastra solo esa (y la selecciona).
        let ids = if selected.contains(&id) {
            selected
        } else {
            if let Some(i) = rows.iter().position(|r| r.id == id) {
                mail.list.selection.select_only(i, id.get());
            }
            vec![id]
        };
        session.set_selection(ids.clone(), Some(id));
        let subject = session.envelope(id).map(|e| e.subject.clone()).unwrap_or_default();
        egui::DragAndDrop::set_payload(ui.ctx(), crate::mail_drag::MailDrag { ids, subject });
        // La lista no se desplaza mientras se arrastran correos.
        ui.ctx().stop_dragging();
    }
    crate::mail_drag::chip(ui.ctx());
    // R4.1: la lista es un panel de F6.
    if !panes.contains(&out.response.id) {
        panes.push(out.response.id);
    }
    if out.selection_changed {
        let ids: Vec<MessageId> = mail.list.selection.keys().map(MessageId).collect();
        let cursor = mail.list.selection.cursor().and_then(|i| rows.get(i)).map(|r| r.id);
        session.set_selection(ids, cursor);
        mail.expanded.clear();
    }
    let mut edit_draft = false;
    let mut open_window = None;
    if let Some(i) = out.activated
        && let Some(r) = rows.get(i)
    {
        session.set_selection(vec![r.id], Some(r.id));
        // F7.1: doble clic / Intro en un borrador lo reabre en el redactor.
        edit_draft = session.is_draft(r.id);
        // UX-3: en lo demás, como en Outlook, abre el mensaje en su propia ventana.
        if !edit_draft {
            open_window = Some(r.id);
        }
    }
    if let Some(i) = out.context {
        let _ = i;
        let resp = out.response.clone();
        message_menu(app, &resp);
    }
    if edit_draft {
        app.run(&ctx, "mail.edit_draft");
    }
    if let Some(id) = open_window {
        crate::reader::open(app, id);
    }
    match tool {
        Some((id, RowTool::Run(cmd))) => match app.session.run_on(id, cmd) {
            Ok(out) => app.outcome(&ctx, out),
            Err(e) => app.notice(iuredesk_engine::Notice::error(e.text())),
        },
        Some((id, RowTool::Snooze(r))) => app.mail.row_snooze = Some((id, r)),
        None => {}
    }
    row_snooze_menu(app, ui);
}

/// UX-25: «Seleccionar ▾» de la cabecera de la lista, como el desplegable de Gmail.
fn select_menu(app: &mut DeskApp, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let r = icons::icon_button(ui, Icon::Check, pick("Select…", "Seleccionar…"), true);
    let mut chosen: Option<&str> = None;
    egui::Popup::menu(&r).show(|ui| {
        for (id, en, es) in [
            ("mail.select.all", "All", "Todos"),
            ("mail.select.none", "None", "Ninguno"),
            ("mail.select.read", "Read", "Leídos"),
            ("mail.select.unread", "Unread", "No leídos"),
            ("mail.select.flagged", "Flagged", "Con seguimiento"),
            ("mail.select.unflagged", "Unflagged", "Sin seguimiento"),
        ] {
            let hint = iuredesk_engine::command::shortcut(id, app.session.scheme())
                .map(|k| format!("   {}", k.label(cfg!(target_os = "macos"))))
                .unwrap_or_default();
            if ui.button(format!("{}{hint}", pick(en, es))).clicked() {
                chosen = Some(id);
                ui.close();
            }
        }
    });
    if let Some(id) = chosen {
        app.run(&ctx, id);
    }
}

/// UX-25: ancho de los iconos de la fila bajo el ratón (cuatro de 22 px).
const ROW_TOOLS_W: f32 = 88.0;

/// Lo que se pidió con los iconos de una fila.
enum RowTool {
    Run(&'static str),
    /// Abrir «Posponer» junto a este icono.
    Snooze(Rect),
}

/// Los iconos de la fila (de izquierda a derecha): archivar, eliminar, leído/no leído, posponer.
fn row_tool_items(seen: bool) -> [(Icon, &'static str, &'static str, &'static str); 4] {
    [
        (Icon::Archive, "mail.archive", "Archive", "Archivar"),
        (Icon::Trash, "mail.delete", "Delete", "Eliminar"),
        if seen {
            (Icon::Mail, "mail.mark_unread", "Mark as unread", "Marcar como no leído")
        } else {
            (Icon::Check, "mail.mark_read", "Mark as read", "Marcar como leído")
        },
        (Icon::Clock, "mail.snooze", "Snooze", "Posponer"),
    ]
}

fn row_tool_rects(strip: Rect) -> [Rect; 4] {
    let w = strip.width() / 4.0;
    std::array::from_fn(|i| {
        let x = strip.left() + w * i as f32;
        Rect::from_center_size(pos2(x + w / 2.0, strip.center().y), vec2(w.min(24.0), w.min(24.0)))
    })
}

/// Pinta los iconos (el que está bajo el ratón, resaltado).
fn paint_row_tools(
    p: &egui::Painter,
    strip: Rect,
    seen: bool,
    hover: Option<egui::Pos2>,
    col: &iurefficient_ui::Palette,
) {
    for ((ic, ..), r) in row_tool_items(seen).into_iter().zip(row_tool_rects(strip)) {
        let over = hover.is_some_and(|h| r.contains(h));
        if over {
            p.rect_filled(r, 5.0, col.pressed);
        }
        icons::paint(p, r.shrink(4.0), ic, if over { col.text } else { col.text_muted }, col.accent);
    }
}

/// Clics en los iconos (registrados después de la lista, así ganan al clic de la fila).
fn row_tools_ui(ui: &mut Ui, id: MessageId, strip: Rect, seen: bool) -> Option<(MessageId, RowTool)> {
    let mut out = None;
    for ((_, cmd, en, es), r) in row_tool_items(seen).into_iter().zip(row_tool_rects(strip)) {
        let resp = ui.interact(r, ui.scope_id().with(("fila-icono", cmd)), Sense::click());
        let resp = resp.on_hover_text(pick(en, es));
        crate::widgets::named(&resp, egui::Role::Button, pick(en, es));
        if resp.clicked() {
            out = Some((id, if cmd == "mail.snooze" { RowTool::Snooze(r) } else { RowTool::Run(cmd) }));
        }
    }
    out
}

/// «Posponer» de una fila: las opciones rápidas, aunque el ratón ya no esté sobre ella.
fn row_snooze_menu(app: &mut DeskApp, ui: &mut Ui) {
    let Some((id, r)) = app.mail.row_snooze else { return };
    let ctx = ui.ctx().clone();
    let pid = egui::Id::unique("fila-posponer");
    let menu = app.session.snooze_menu();
    let mut chosen: Option<String> = None;
    let mut open = true;
    egui::Popup::new(pid, ctx.clone(), r, ui.layer_id())
        .kind(egui::PopupKind::Menu)
        .open_bool(&mut open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            for (key, label, when) in &menu {
                if icons::menu_item(ui, Some(Icon::Clock), &format!("{} — {when}", label.get())).clicked() {
                    chosen = Some(format!("mail.snooze:{key}"));
                }
            }
        });
    if !open {
        app.mail.row_snooze = None;
    }
    if let Some(cmd) = chosen {
        app.mail.row_snooze = None;
        match app.session.run_on(id, &cmd) {
            Ok(out) => app.outcome(&ctx, out),
            Err(e) => app.notice(iuredesk_engine::Notice::error(e.text())),
        }
    }
}

/// F7.1: diálogo «Nueva carpeta» / «Renombrar carpeta».
pub(crate) fn folder_dialog(app: &mut DeskApp, ctx: &egui::Context) {
    let Some(mut d) = app.mail.folder_dialog.clone() else { return };
    let (title, ok_label) = match d.kind {
        FolderDialogKind::New { parent: Some(_), .. } => {
            (pick("New subfolder", "Nueva subcarpeta"), pick("Create", "Crear"))
        }
        FolderDialogKind::New { .. } => (pick("New folder", "Nueva carpeta"), pick("Create", "Crear")),
        FolderDialogKind::Rename { .. } => (pick("Rename folder", "Renombrar carpeta"), pick("Rename", "Renombrar")),
        FolderDialogKind::SaveSearch => {
            (pick("Save as smart folder", "Guardar como carpeta inteligente"), pick("Save", "Guardar"))
        }
        FolderDialogKind::RenameSmart { .. } => {
            (pick("Rename smart folder", "Renombrar carpeta inteligente"), pick("Rename", "Renombrar"))
        }
    };
    let query = match d.kind {
        FolderDialogKind::SaveSearch => Some(app.session.effective_search()),
        FolderDialogKind::RenameSmart { id } => app.session.smart_folder(id).map(|s| s.query.clone()),
        _ => None,
    };
    let mut answer: Option<bool> = None;
    let modal = egui::Modal::new(egui::Id::unique("folder-dialog")).show(ctx, |ui| {
        ui.set_width(340.0);
        let c = theme::colors(ui);
        ui.label(RichText::new(title).font(theme::bold_font(ui.ctx(), 16.0)).color(c.text));
        // P.7: qué busca la carpeta inteligente (siempre al día: se vuelve a buscar al abrirla).
        if let Some(q) = &query {
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(RichText::new(format!("{} {q}", pick("Search:", "Búsqueda:"))).color(c.text_muted))
                    .wrap(),
            );
        }
        ui.add_space(8.0);
        let r = ui.add(
            egui::TextEdit::singleline(&mut d.name)
                .hint_text(pick("Folder name", "Nombre de la carpeta"))
                .desired_width(f32::INFINITY),
        );
        crate::widgets::text_label(&r, pick("Folder name", "Nombre de la carpeta"));
        if !r.has_focus() && d.error.is_none() && d.name.is_empty() {
            r.request_focus();
        }
        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            answer = Some(true);
        }
        if let Some(e) = &d.error {
            ui.add_space(4.0);
            ui.add(egui::Label::new(RichText::new(e).color(c.danger)).wrap());
        }
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            let ok = ui.add_enabled(
                !d.name.trim().is_empty(),
                egui::Button::new(RichText::new(ok_label).color(c.on_accent)).fill(c.accent),
            );
            if ok.clicked() {
                answer = Some(true);
            }
            if ui.button(pick("Cancel", "Cancelar")).clicked() {
                answer = Some(false);
            }
        });
    });
    if modal.should_close() && answer.is_none() {
        answer = Some(false);
    }
    match answer {
        Some(true) => {
            let r = match d.kind {
                FolderDialogKind::New { account, parent } => {
                    app.session.create_folder(account, parent, &d.name).map(|f| {
                        app.session.select_folder(FolderSel::Folder(f));
                        iuredesk_engine::Outcome::Notice(iuredesk_engine::Notice::success(
                            format!("Folder \"{}\" created", d.name.trim()),
                            format!("Carpeta «{}» creada", d.name.trim()),
                        ))
                    })
                }
                FolderDialogKind::Rename { folder } => app.session.rename_folder(folder, &d.name),
                FolderDialogKind::SaveSearch => {
                    let out = app.session.save_search(&d.name);
                    if out.is_ok() {
                        app.mail.search.clear();
                    }
                    out
                }
                FolderDialogKind::RenameSmart { id } => app.session.rename_smart(id, &d.name),
            };
            match r {
                Ok(out) => {
                    app.mail.folder_dialog = None;
                    app.outcome(ctx, out);
                }
                Err(e) => {
                    d.error = Some(e.text().get().to_string());
                    app.mail.folder_dialog = Some(d);
                }
            }
        }
        Some(false) => app.mail.folder_dialog = None,
        None => app.mail.folder_dialog = Some(d),
    }
}

/// UX-28: submenú «Pasos rápidos» (cada uno es `mail.quick_step:<n>`) y «Configurar…».
fn quick_steps_menu(ui: &mut Ui, steps: &[String], extra: &mut Option<String>, edit: &mut bool) {
    ui.menu_button(pick("Quick steps", "Pasos rápidos"), |ui| {
        for (i, name) in steps.iter().enumerate() {
            if icons::menu_item(ui, Some(Icon::Bolt), name).clicked() {
                *extra = Some(format!("mail.quick_step:{}", i + 1));
                ui.close();
            }
        }
        if !steps.is_empty() {
            ui.separator();
        }
        let label = if steps.is_empty() {
            pick("Set up quick steps…", "Crear pasos rápidos…")
        } else {
            pick("Edit quick steps…", "Editar pasos rápidos…")
        };
        if icons::menu_item(ui, Some(Icon::Settings), label).clicked() {
            *edit = true;
            ui.close();
        }
    });
}

/// `0xRRGGBB` → color de egui.
fn rgb_u32(c: u32) -> Color32 {
    let [_, r, g, b] = c.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

/// Extracto en una línea.
fn painter_safe_preview(p: &str) -> String {
    p.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn message_menu(app: &mut DeskApp, resp: &egui::Response) {
    let ctx = resp.ctx.clone();
    let mut chosen: Option<&'static str> = None;
    let snooze = app.session.snooze_menu();
    // UX-28: pasos rápidos (submenú) y «Silenciar» o «Dejar de silenciar».
    let steps: Vec<String> = app.session.quick_steps().iter().map(|q| q.name.clone()).collect();
    let mut edit_steps = false;
    let mute = match app.session.focused() {
        Some(m) if app.session.is_muted(m) => ("mail.unmute", "Unmute conversation", "Dejar de silenciar"),
        _ => ("mail.mute", "Mute conversation", "Silenciar conversación"),
    };
    let snoozed = app.session.focused().is_some_and(|m| app.session.is_snoozed(m));
    let mut extra: Option<String> = None;
    let notes = app.session.notes_available();
    let project = app.suite.hub.installed(iuredesk_engine::iuredesk_integrations::SisterApp::Project);
    // UX-24: lo que se hace con el remitente (sus correos, seleccionarlos, copiar su dirección).
    let sender = app.session.focused().and_then(|id| app.session.envelope(id)).and_then(|e| e.from.first().cloned());
    let mut person: Option<crate::person::Action> = None;
    egui::Popup::context_menu(resp).show(|ui| {
        for (id, ic, en, es) in [
            ("mail.reply", Icon::Reply, "Reply", "Responder"),
            ("mail.reply_all", Icon::ReplyAll, "Reply all", "Responder a todos"),
            ("mail.forward", Icon::Forward, "Forward", "Reenviar"),
            ("mail.archive", Icon::Archive, "Archive", "Archivar"),
            ("mail.delete", Icon::Trash, "Delete", "Eliminar"),
            ("mail.toggle_read", Icon::Check, "Mark read / unread", "Marcar leído / no leído"),
            ("mail.toggle_flag", Icon::Flag, "Flag / unflag", "Marcar / quitar seguimiento"),
            ("mail.move", Icon::Folder, "Move to…", "Mover a…"),
            ("mail.open_window", Icon::Open, "Open in window", "Abrir en ventana"),
            ("mail.copy_link", Icon::Link, "Copy link to message", "Copiar enlace al mensaje"),
        ] {
            if icons::menu_item(ui, Some(ic), pick(en, es)).clicked() {
                chosen = Some(id);
                ui.close();
            }
        }
        if icons::menu_item(ui, Some(Icon::Bell), pick(mute.1, mute.2)).clicked() {
            chosen = Some(mute.0);
            ui.close();
        }
        // P.8: lo mismo que arrastrar el correo al riel.
        ui.menu_button(pick("Create from email", "Crear a partir del correo"), |ui| {
            let mut to = vec![
                ("mail.to_event", Icon::Calendar, "Appointment", "Cita"),
                ("mail.to_task", Icon::Tasks, "Task", "Tarea"),
            ];
            if notes {
                to.push(("mail.to_note", Icon::Notes, "Note", "Nota"));
            }
            for (id, ic, en, es) in to {
                if icons::menu_item(ui, Some(ic), pick(en, es)).clicked() {
                    chosen = Some(id);
                    ui.close();
                }
            }
        });
        quick_steps_menu(ui, &steps, &mut extra, &mut edit_steps);
        if project
            && icons::menu_item(ui, Some(Icon::Gantt), pick("Task in a project…", "Tarea en un proyecto…")).clicked()
        {
            chosen = Some("suite.project_task");
            ui.close();
        }
        if let Some(m) = &sender {
            ui.separator();
            crate::person::sender_items(ui, m, &mut person);
        }
        crate::rules_ui::context_items(ui, &snooze, snoozed, &mut extra);
    });
    if let Some(id) = chosen {
        app.run(&ctx, id);
    }
    if let Some(id) = extra {
        app.run(&ctx, &id);
    }
    if edit_steps {
        app.open_settings(crate::settings::Section::Mail, None, None);
    }
    if let Some(a) = person {
        crate::person::apply(app, &ctx, a);
    }
}

// ---------------------------------------------------------------------------------------------
// Lectura

fn reading_pane(app: &mut DeskApp, ui: &mut Ui, inline_card: Option<(&ContextCard, Option<&(MessageId, IurePanel)>)>) {
    let ctx = ui.ctx().clone();
    let c = theme::colors(ui);
    let Some(id) = app.session.focused() else {
        // UX-18: sin mensaje también se puede plegar la lectura.
        if !app.mail.focus {
            let mut hide = false;
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    hide = icons::icon_button(
                        ui,
                        Icon::ChevronRight,
                        pick("Hide the reading pane", "Ocultar el panel de lectura"),
                        true,
                    )
                    .clicked();
                });
            });
            if hide {
                app.run(&ctx, "view.toggle_reading");
                return;
            }
        }
        let n = app.session.selection().len();
        if n > 1 {
            EmptyState::new(Icon::Mail, &format!("{n} {}", pick("messages selected", "mensajes seleccionados")))
                .body(pick(
                    "Mark them read, archive, delete or move them all at once from the bar above the list, or with Ctrl+K.",
                    "Márcalos como leídos, archívalos, elimínalos o muévelos juntos desde la barra sobre la lista, o con Ctrl+K.",
                ))
                .show(ui);
        } else {
            EmptyState::new(Icon::Mail, pick("Select a message", "Selecciona un mensaje"))
                .body(pick(
                    "Pick a message from the list to read it here.",
                    "Elige un mensaje de la lista para leerlo aquí.",
                ))
                .show(ui);
        }
        return;
    };
    // Conversación (con caché por generación de la lista).
    let generation = app.session.list_generation();
    let conv = match &app.mail.conv {
        Some((cid, g, v)) if *cid == id && *g == generation => v.clone(),
        _ => {
            let v = app.session.conversation(id);
            app.mail.conv = Some((id, generation, v.clone()));
            v
        }
    };
    let Some(subject) =
        conv.last().map(|e| e.subject.clone()).or_else(|| app.session.envelope(id).map(|e| e.subject.clone()))
    else {
        return;
    };
    // R4.1: el panel de lectura es un punto de F6 con nombre para el lector de pantalla y anillo
    // de foco (los controles de dentro siguen recibiendo los clics: este área no los toma).
    let pane_id = ui.scope_id().with("reading-pane");
    let pane = ui.interact(ui.max_rect(), pane_id, egui::Sense::focusable_noninteractive());
    let pane_name = format!("{} {subject}", pick("Message:", "Mensaje:"));
    pane.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Document, true, pane_name.clone()));
    if pane.has_focus() {
        ui.painter().rect_stroke(pane.rect.shrink(1.0), 4.0, egui::Stroke::new(2.0, c.focus), egui::StrokeKind::Inside);
    }
    app.pane(pane_id);
    let (base, _) = iuredesk_model::normalize_subject(&subject);
    let mut view_cmd: Option<&'static str> = None;
    ui.horizontal_top(|ui| {
        let w = (ui.available_width() - 64.0).max(120.0);
        ui.allocate_ui_with_layout(vec2(w, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(w);
            ui.add(
                egui::Label::new(
                    RichText::new(if base.is_empty() { subject.clone() } else { base })
                        .font(theme::bold_font(&ctx, 19.0))
                        .color(c.text),
                )
                .wrap(),
            );
        });
        // UX-3: leer en grande (Esc vuelve) o en una ventana propia.
        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let mac = cfg!(target_os = "macos");
            let scheme = app.session.scheme();
            let tip = |label: &str, id: &str| match iuredesk_engine::command::shortcut(id, scheme) {
                Some(k) => format!("{label}  ({})", k.label(mac)),
                None => label.to_string(),
            };
            let open_tip = tip(pick("Open in window", "Abrir en ventana"), "mail.open_window");
            if icons::icon_button(ui, Icon::Open, &open_tip, true).clicked() {
                view_cmd = Some("mail.open_window");
            }
            let (ic, label) = if app.mail.focus {
                (Icon::Restore, pick("Back to the list (Esc)", "Volver a la lista (Esc)"))
            } else {
                (Icon::Maximize, pick("Focused reading", "Lectura enfocada"))
            };
            if icons::icon_button(ui, ic, &tip(label, "view.reading_focus"), true).clicked() {
                view_cmd = Some("view.reading_focus");
            }
            // UX-18: plegar la lectura (la lista ocupa su lugar).
            if !app.mail.focus
                && icons::icon_button(
                    ui,
                    Icon::ChevronRight,
                    pick("Hide the reading pane", "Ocultar el panel de lectura"),
                    true,
                )
                .clicked()
            {
                view_cmd = Some("view.toggle_reading");
            }
        });
    });
    if let Some(cmd) = view_cmd {
        app.run(&ctx, cmd);
    }
    if conv.len() > 1 {
        ui.label(
            RichText::new(format!(
                "{} {}",
                conv.len(),
                pick("messages in this conversation", "mensajes en esta conversación")
            ))
            .color(c.text_muted),
        );
    }
    ui.add_space(6.0);
    action_bar(app, ui);
    if let Some(env) = conv.iter().find(|e| e.id == id).or(conv.last()).cloned() {
        crate::rules_ui::reading_chips(app, ui, &env);
    }
    crate::assistant::reading_bar(app, ui, id);
    // UX-3: con poco ancho, el contexto va en una franja compacta bajo la cabecera.
    if let Some((card, iure)) = inline_card {
        ui.add_space(4.0);
        context_strip(app, ui, card, iure);
    }
    ui.add_space(4.0);
    hairline(ui);

    let last = conv.last().map(|e| e.id);
    // UX-40 (dueño 2026-12-11): al elegir un mensaje, la conversación brinca a él (antes la vista
    // se quedaba donde estaba, en mensajes viejos, y no se entendía cuál se había abierto).
    if app.mail.jump.is_none_or(|(m, _)| m != id) {
        app.mail.jump = Some((id, JUMP_FRAMES));
    }
    let jump = app.mail.jump.is_some_and(|(_, left)| left > 0);
    if let Some((_, left)) = app.mail.jump.as_mut() {
        *left = left.saturating_sub(1);
    }
    egui::ScrollArea::both().auto_shrink([false, false]).id_salt("reading-scroll").show(ui, |ui| {
        let top = ui.cursor().min;
        ui.add_space(8.0);
        crate::assistant::reading_cards(app, ui, id);
        let n = conv.len();
        for (k, env) in conv.iter().enumerate() {
            if jump && env.id == id {
                jump_to_message(ui, if k == 0 { top } else { ui.cursor().min });
            }
            let expanded = env.id == id || Some(env.id) == last || app.mail.expanded.contains(&env.id) || n == 1;
            if message_card(app, ui, env, expanded) && !app.mail.expanded.remove(&env.id) {
                app.mail.expanded.insert(env.id);
            }
            if k + 1 < n {
                ui.add_space(6.0);
                hairline(ui);
                ui.add_space(6.0);
            }
        }
        crate::assistant::reply_chips(app, ui, id);
        ui.add_space(24.0);
    });
}

fn action_bar(app: &mut DeskApp, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let scheme = app.session.scheme();
    let mac = cfg!(target_os = "macos");
    let tip = |label: &str, id: &str| match iuredesk_engine::command::shortcut(id, scheme) {
        Some(k) => format!("{label}  ({})", k.label(mac)),
        None => label.to_string(),
    };
    let mut fire: Option<&'static str> = None;
    let snooze = app.session.snooze_menu();
    // UX-28: pasos rápidos (submenú) y «Silenciar» o «Dejar de silenciar».
    let steps: Vec<String> = app.session.quick_steps().iter().map(|q| q.name.clone()).collect();
    let mut edit_steps = false;
    let mute = match app.session.focused() {
        Some(m) if app.session.is_muted(m) => ("mail.unmute", "Unmute conversation", "Dejar de silenciar"),
        _ => ("mail.mute", "Mute conversation", "Silenciar conversación"),
    };
    let snoozed = app.session.focused().is_some_and(|m| app.session.is_snoozed(m));
    let draft = app.session.focused().is_some_and(|m| app.session.is_draft(m));
    let mut extra: Option<String> = None;
    let project = app.suite.hub.installed(iuredesk_engine::iuredesk_integrations::SisterApp::Project);
    // Adjuntos de la conversación, a la mano sin bajar por el mensaje.
    let attach = conversation_attachments(app);
    let mut attach_pick: Option<crate::attach_ui::BarPick> = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let narrow = ui.available_width() < 520.0;
        // F7.1: un borrador se reabre en el redactor (también con doble clic o Intro).
        if draft {
            let label = pick("Edit draft", "Editar borrador");
            if tool_button(ui, Icon::Rename, label, &tip(label, "mail.edit_draft"), true).clicked() {
                fire = Some("mail.edit_draft");
            }
            ui.add_space(6.0);
        }
        for (id, ic, en, es) in [
            ("mail.reply", Icon::Reply, "Reply", "Responder"),
            ("mail.reply_all", Icon::ReplyAll, "Reply all", "Responder a todos"),
            ("mail.forward", Icon::Forward, "Forward", "Reenviar"),
        ] {
            let label = pick(en, es);
            let r = if narrow {
                icons::icon_button(ui, ic, &tip(label, id), true)
            } else {
                tool_button(ui, ic, label, &tip(label, id), true)
            };
            if r.clicked() {
                fire = Some(id);
            }
        }
        ui.add_space(6.0);
        for (id, ic, en, es) in [
            ("mail.archive", Icon::Archive, "Archive", "Archivar"),
            ("mail.delete", Icon::Trash, "Delete", "Eliminar"),
            ("mail.toggle_flag", Icon::Flag, "Flag", "Marcar para seguimiento"),
        ] {
            if icons::icon_button(ui, ic, &tip(pick(en, es), id), true).clicked() {
                fire = Some(id);
            }
        }
        crate::rules_ui::snooze_button(ui, &snooze, &mut extra);
        if !attach.is_empty() {
            ui.add_space(6.0);
            attach_pick = crate::attach_ui::bar_menu(ui, &attach, narrow, &tip);
        }
        let more = icons::icon_button(ui, Icon::MoreHorizontal, pick("More actions", "Más acciones"), true);
        egui::Popup::menu(&more).show(|ui| {
            for (id, ic, en, es) in [
                ("mail.toggle_read", Icon::Check, "Mark as read / unread", "Marcar como leído / no leído"),
                ("mail.move", Icon::Folder, "Move to folder…", "Mover a carpeta…"),
                ("mail.toggle_conversations", Icon::List, "Group by conversation", "Agrupar por conversación"),
                ("mail.open_window", Icon::Open, "Open in window", "Abrir en ventana"),
                ("mail.copy_link", Icon::Link, "Copy link to message", "Copiar enlace al mensaje"),
                ("view.reading_focus", Icon::Maximize, "Focused reading", "Lectura enfocada"),
                ("view.zoom_in", Icon::ZoomIn, "Zoom in message", "Acercar el mensaje"),
                ("view.zoom_out", Icon::ZoomOut, "Zoom out message", "Alejar el mensaje"),
                ("view.zoom_reset", Icon::Fit, "Reset message zoom", "Restablecer el zoom del mensaje"),
                ("view.context_panel", Icon::Sparkle, "Show / hide context", "Mostrar / ocultar el contexto"),
                ("app.palette", Icon::Search, "All commands…", "Todos los comandos…"),
            ] {
                if icons::menu_item(ui, Some(ic), pick(en, es)).clicked() {
                    fire = Some(id);
                    ui.close();
                }
            }
            if icons::menu_item(ui, Some(Icon::Bell), pick(mute.1, mute.2)).clicked() {
                fire = Some(mute.0);
                ui.close();
            }
            quick_steps_menu(ui, &steps, &mut extra, &mut edit_steps);
            if project
                && icons::menu_item(ui, Some(Icon::Gantt), pick("Task in a project…", "Tarea en un proyecto…"))
                    .clicked()
            {
                fire = Some("suite.project_task");
                ui.close();
            }
            crate::rules_ui::more_items(ui, snoozed, &mut extra);
        });
    });
    if let Some(id) = fire {
        app.run(&ctx, id);
    }
    if let Some(id) = extra {
        app.run(&ctx, &id);
    }
    if let Some(pick) = attach_pick {
        crate::attach_ui::bar_action(app, pick);
    }
    if edit_steps {
        app.open_settings(crate::settings::Section::Mail, None, None);
    }
}

/// Cuadros durante los que la lectura lleva la vista al mensaje elegido. Uno solo: cada cuadro de
/// más pide otro repintado y la interfaz tarda en asentarse (lo notó
/// `list_scrolling_over_100k_rows_stays_cheap`); lo de arriba del mensaje va plegado y no cambia.
pub(crate) const JUMP_FRAMES: u8 = 1;

/// UX-40: deja la parte de arriba de la lectura en `at` (el principio del mensaje elegido), sin
/// animación.
pub(crate) fn jump_to_message(ui: &Ui, at: egui::Pos2) {
    ui.scroll_to_rect_animation(
        Rect::from_min_size(at, vec2(1.0, 1.0)),
        Some(Align::TOP),
        egui::style::ScrollAnimation::none(),
    );
}

/// Un mensaje de la conversación (plegado: cabecera y extracto). Devuelve `true` si se pulsó la
/// cabecera: quien llama lo despliega o pliega en su propio estado (panel o ventana de lectura).
pub(crate) fn message_card(app: &mut DeskApp, ui: &mut Ui, env: &MessageEnvelope, expanded: bool) -> bool {
    let ctx = ui.ctx().clone();
    let c = theme::colors(ui);
    let zone = app.session.zone();
    let from_name = env.from.first().and_then(|m| m.name.clone()).unwrap_or_default();
    let from_addr = env.from.first().map(|m| m.addr.clone()).unwrap_or_default();
    let sender = env.from.first().cloned();
    // UX-24: la franja de la cabecera se registra antes que los nombres (con su rectángulo del
    // cuadro anterior) para que el clic en un nombre abra su tarjeta y no pliegue el mensaje.
    let head_id = ui.scope_id().with(("msg-head", env.id));
    let prev: Option<Rect> = ctx.data(|d| d.get_temp(head_id));
    let early = prev.map(|r| ui.interact(r, head_id, Sense::click()));
    let inner = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        let av = avatar(ui, &from_name, &from_addr, if expanded { 36.0 } else { 28.0 });
        if expanded && let Some(m) = &sender {
            crate::person::attach(app, &av.interact(Sense::click()), m);
        }
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.horizontal(|ui| {
                match &sender {
                    Some(m) if expanded => {
                        crate::person::name(app, ui, m, true);
                    }
                    _ => {
                        let name = if from_name.is_empty() { from_addr.clone() } else { from_name.clone() };
                        ui.label(
                            RichText::new(name)
                                .font(theme::bold_font(&ctx, theme::density(&ctx).body_size()))
                                .color(c.text),
                        );
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(long_date(env.date, zone))
                            .color(c.text_muted)
                            .size(theme::density(&ctx).small_size()),
                    );
                    if env.flags.flagged {
                        badge(ui, pick("Flagged", "Seguimiento"), BadgeKind::Warning);
                    }
                });
            });
            if expanded {
                recipients(app, ui, env, head_id);
            } else {
                let p = painter_safe_preview(&env.preview);
                ui.add(egui::Label::new(RichText::new(p).color(c.text_muted)).truncate());
            }
        });
    });
    let rect = inner.response.rect;
    ctx.data_mut(|d| d.insert_temp(head_id, rect));
    let header = early.unwrap_or_else(|| ui.interact(rect, head_id, Sense::click()));
    iurefficient_ui::a11y::button(
        &header,
        &format!(
            "{} {}",
            pick("Message from", "Mensaje de"),
            if from_name.is_empty() { &from_addr } else { &from_name }
        ),
    );
    let clicked = header.clicked();
    if !expanded {
        return clicked;
    }
    ui.add_space(10.0);
    message_body(app, ui, env);
    clicked
}

/// UX-24: dirección del remitente y destinatarios (Para, Cc) como nombres con su tarjeta; con
/// muchos, los primeros y «+N» para ver el resto.
fn recipients(app: &mut DeskApp, ui: &mut Ui, env: &MessageEnvelope, head_id: egui::Id) {
    let ctx = ui.ctx().clone();
    let c = theme::colors(ui);
    let small = theme::density(&ctx).small_size();
    let all_id = head_id.with("todos");
    let show_all: bool = ctx.data(|d| d.get_temp(all_id)).unwrap_or(false);
    let mut more = false;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(4.0, 3.0);
        if let Some(m) = env.from.first() {
            let r =
                ui.add(egui::Label::new(RichText::new(&m.addr).color(c.text_muted).size(small)).sense(Sense::click()));
            crate::person::attach(app, &r, m);
        }
        let mut shown = 0usize;
        for (label, list) in [(pick("To:", "Para:"), &env.to), ("Cc:", &env.cc)] {
            if list.is_empty() {
                continue;
            }
            ui.add_space(6.0);
            ui.label(RichText::new(label).color(c.text_muted).size(small));
            for m in list.iter().take(500) {
                if !show_all && shown >= crate::person::MAX_CHIPS {
                    break;
                }
                crate::person::name(app, ui, m, false);
                shown += 1;
            }
        }
        let total = env.to.len() + env.cc.len();
        if !show_all && total > shown {
            let r = ui.link(RichText::new(format!("+{}", total - shown)).size(small));
            if r.on_hover_text(pick("Show everyone", "Ver a todos")).clicked() {
                more = true;
            }
        }
    });
    if more {
        ctx.data_mut(|d| d.insert_temp(all_id, true));
    }
}

fn message_body(app: &mut DeskApp, ui: &mut Ui, env: &MessageEnvelope) {
    let ctx = ui.ctx().clone();
    let c = theme::colors(ui);
    let Some(body) = app.session.body(env.id).cloned() else {
        // Mientras llega (o se descarga del servidor): el extracto y un esqueleto.
        ui.horizontal(|ui| {
            ui.add(egui::Spinner::new().size(12.0));
            ui.label(
                RichText::new(if env.blob.is_some() {
                    pick("Opening…", "Abriendo…")
                } else {
                    pick("Downloading the message…", "Descargando el mensaje…")
                })
                .color(c.text_muted),
            );
        });
        ui.add_space(6.0);
        if !env.preview.trim().is_empty() {
            ui.add(egui::Label::new(RichText::new(&env.preview).color(c.text)).wrap());
            ui.add_space(6.0);
        }
        let w = ui.available_width().min(560.0);
        for k in 0..4 {
            let (r, _) = ui.allocate_exact_size(vec2(w * [0.92, 0.78, 0.85, 0.5][k], 10.0), Sense::hover());
            ui.painter().rect_filled(r, 4.0, c.surface_alt);
            ui.add_space(6.0);
        }
        return;
    };
    if let Some(note) = &body.note {
        let r = Banner::new(Severity::Warning, note.get()).action(pick("Retry", "Reintentar")).show(ui);
        if r.action {
            app.session.retry_body(env.id);
        }
        ui.add_space(8.0);
    }
    // PLAN.md §9: remitente que imita a alguien con quien ya te escribes (aviso, no bloqueo).
    if let Some(from) = env.from.first()
        && let Some(risk) = app.session.sender_warning(env.id, from)
    {
        Banner::new(Severity::Warning, risk.text().get()).show(ui);
        ui.add_space(8.0);
    }
    crate::security_ui::badge(ui, env.id, body.security.as_deref());
    crate::invitation::card(app, ui, env.id);
    let full = app.mail.show_quoted.contains(&env.id);
    let html_cut = body.html.as_deref().and_then(iuredesk_engine::body::strip_quoted_html);
    let html_view = if full { body.html.clone() } else { html_cut.clone().or_else(|| body.html.clone()) };
    // UX-3: zoom del cuerpo (Ctrl +/−/0): el HTML se pinta con menos ancho CSS y más escala.
    let zoom = app.session.prefs.reading_zoom();
    if let Some(html) = &html_view {
        // Los boletines suelen medir 600 px: por debajo se pinta a 600 y se reduce al mostrar.
        let width = HtmlCache::width_for((ui.available_width() / zoom).max(600.0));
        let key = HtmlKey {
            id: env.id,
            width,
            ppp_x100: (ctx.pixels_per_point() * zoom * 100.0).round() as u32,
            dark: ui.visuals().dark_mode,
            remote: app.html.remote_ready(env.id),
            full: full || html_cut.is_none(),
        };
        app.html.set_max_texture_side(ctx.input(|i| i.max_texture_side));
        let state = app.html.get(&mut app.session, key, html, &body.inline);
        match state {
            Some(HtmlState::Ready { tiles, size_px, links, blocked, text, scale }) => {
                let (tiles, size_px, links, blocked, text, scale) =
                    (tiles.clone(), *size_px, links.clone(), blocked.clone(), text.clone(), *scale);
                // UX-5: aviso con «Mostrar siempre de este remitente / dominio», o carga sola
                // según Ajustes → Privacidad.
                crate::remote_images_ui::banner(app, ui, env.id, html, blocked);
                // `scale` = píxeles por px CSS; en pantalla, cada px CSS mide `zoom` puntos.
                let natural = vec2(size_px[0] as f32 / scale, size_px[1] as f32 / scale) * zoom;
                // Acercado, lo ancho se desplaza en horizontal en vez de reducirse otra vez.
                let fit = if zoom > 1.0 { 1.0 } else { (ui.available_width() / natural.x).clamp(0.3, 1.0) };
                let size = natural * fit;
                let scale = size_px[0].max(1) as f32 / size.x.max(1.0);
                let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
                // Franjas de arriba abajo (un boletín largo no cabe en una sola textura).
                let full_h = size_px[1].max(1) as f32;
                let mut y = 0usize;
                for (tex, h) in &tiles {
                    let top = rect.top() + rect.height() * (y as f32 / full_h);
                    let bottom = rect.top() + rect.height() * ((y + h) as f32 / full_h);
                    let r = Rect::from_min_max(pos2(rect.left(), top), pos2(rect.right(), bottom));
                    ui.painter().image(tex.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                    y += h;
                }
                iurefficient_ui::a11y::label(&resp, &body.text.chars().take(400).collect::<String>());
                // UX-22: seleccionar texto (arrastrar, doble y triple clic) y copiarlo.
                let link_hit = body_selection(app, ui, &resp, rect, scale, key, &text, &links);
                if let Some(p) = resp.hover_pos().filter(|_| !link_hit) {
                    let px = (p - rect.min) * scale;
                    if let Some(l) = links.iter().rev().find(|l| l.rect.contains(px.x, px.y)) {
                        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                        // Se muestra el destino real del enlace (protección contra phishing).
                        crate::links::tooltip(ui, &resp, &l.href);
                        if resp.clicked() {
                            crate::links::open(app, &l.href);
                        }
                    }
                }
            }
            Some(HtmlState::Pending) | Some(HtmlState::Failed) | None => {
                quoted_text(app, ui, env.id, &body.text);
            }
        }
        if html_cut.is_some() {
            quoted_toggle(app, ui, env.id);
        }
    } else {
        quoted_text(app, ui, env.id, &body.text);
    }
    // UX-3: clic abre con la app del sistema; clic derecho, el resto. Si el cuerpo aún no está en
    // el equipo (solo los datos del índice), se descarga al pedirlo.
    let (items, downloaded) = attachment_items(app, env);
    if !items.is_empty() {
        ui.add_space(10.0);
        // Desde el botón de adjuntos de la barra: la vista baja hasta aquí.
        if app.mail.jump_attach == Some(env.id) {
            app.mail.jump_attach = None;
            ui.scroll_to_cursor(Some(Align::Center));
        }
        crate::attach_ui::show(app, ui, env.id, &items, downloaded);
    }
}

/// Adjuntos de la conversación abierta, por mensaje (el elegido primero; luego del más nuevo al
/// más viejo). Usa la conversación que ya armó la lectura.
pub(crate) fn conversation_attachments(app: &mut DeskApp) -> Vec<crate::attach_ui::AttachGroup> {
    let Some(focused) = app.session.focused() else { return Vec::new() };
    let mut conv: Vec<MessageEnvelope> = match &app.mail.conv {
        Some((cid, _, v)) if *cid == focused => v.clone(),
        _ => app.session.envelope(focused).cloned().into_iter().collect(),
    };
    conv.reverse();
    if let Some(i) = conv.iter().position(|e| e.id == focused) {
        let e = conv.remove(i);
        conv.insert(0, e);
    }
    let zone = app.session.zone();
    let mut out = Vec::new();
    for env in conv.iter().take(100) {
        let (items, downloaded) = attachment_items(app, env);
        if items.is_empty() {
            continue;
        }
        let from = env.from.first().map(|m| m.display().to_string()).unwrap_or_default();
        let when = zone.local(env.date).format("%d/%m %H:%M").to_string();
        out.push(crate::attach_ui::AttachGroup { msg: env.id, from, when, items, downloaded });
    }
    out
}

/// Adjuntos de un mensaje: los del cuerpo si ya está en el equipo (y si de verdad se descargó),
/// si no los del sobre (lo que dijo el servidor).
pub(crate) fn attachment_items(app: &mut DeskApp, env: &MessageEnvelope) -> (Vec<crate::attach_ui::Item>, bool) {
    use crate::attach_ui::Item;
    if let Some(body) = app.session.body(env.id)
        && !body.attachments.is_empty()
    {
        let items = body
            .attachments
            .iter()
            .map(|a| Item { name: a.name.clone(), size: a.size, mime: a.mime.clone() })
            .collect();
        return (items, body.note.is_none());
    }
    if !env.has_attachments {
        return (Vec::new(), false);
    }
    let items = env
        .attachments
        .iter()
        .filter(|a| a.is_listed())
        .map(|a| Item {
            name: a.filename.clone(),
            size: usize::try_from(a.size).unwrap_or(usize::MAX),
            mime: a.mime_type.clone(),
        })
        .collect();
    (items, false)
}

/// UX-22: selección de texto sobre la imagen de un cuerpo HTML (el mapa de texto del render):
/// arrastrar elige, doble clic una palabra, triple clic la línea; Ctrl+C o el menú copian. Un
/// clic sencillo (sin arrastrar) sigue abriendo los enlaces. Devuelve `true` si este cuadro el
/// puntero está seleccionando (para no tratarlo como clic en un enlace).
#[allow(clippy::too_many_arguments)]
fn body_selection(
    app: &mut DeskApp,
    ui: &mut Ui,
    resp: &egui::Response,
    rect: Rect,
    scale: f32,
    key: HtmlKey,
    text: &iuredesk_html_view::textmap::TextMap,
    links: &[iuredesk_html_view::LinkRect],
) -> bool {
    let ctx = ui.ctx().clone();
    let to_px = |p: egui::Pos2| (p - rect.min) * scale;
    let caret = |p: egui::Pos2| {
        let px = to_px(p);
        text.caret_at(px.x, px.y)
    };
    let place = (ctx.viewport_id(), ui.layer_id());
    let glyphs = text.len();
    // La de este lugar y mensaje: con otro render (ancho, zoom) sigue si el texto es el mismo.
    if let Some(i) = app.mail.body_sel.iter().position(|s| s.place == place && s.key.id == key.id)
        && let Some(s) = app.mail.body_sel.get_mut(i)
        && s.key != key
    {
        if s.glyphs == glyphs && s.key.full == key.full {
            s.key = key;
        } else {
            app.mail.body_sel.remove(i);
        }
    }
    let mine = |app: &DeskApp| app.mail.body_sel.iter().copied().find(|s| s.key == key && s.place == place);
    let set = |app: &mut DeskApp, sel: Option<(usize, usize)>| {
        app.mail.body_sel.retain(|s| !(s.place == place && s.key.id == key.id));
        if let Some((anchor, focus)) = sel {
            app.mail.body_sel.push(BodySel { key, place, anchor, focus, glyphs });
            if app.mail.body_sel.len() > MAX_BODY_SELS {
                app.mail.body_sel.remove(0);
            }
        }
    };
    let mut selecting = false;
    // Cursor de texto sobre las líneas (salvo en un enlace, que lleva la mano).
    if let Some(p) = resp.hover_pos() {
        let px = to_px(p);
        let on_link = links.iter().any(|l| l.rect.contains(px.x, px.y));
        let on_text = text.lines.iter().any(|l| l.rect.contains(px.x, px.y));
        if on_text && !on_link {
            ctx.set_cursor_icon(egui::CursorIcon::Text);
        }
    }
    // Solo con el botón principal: el clic derecho no toca lo elegido (es para copiarlo).
    if resp.drag_started_by(egui::PointerButton::Primary)
        && let Some(c) = ctx.input(|i| i.pointer.press_origin()).and_then(caret)
    {
        set(app, Some((c, c)));
    }
    if resp.dragged_by(egui::PointerButton::Primary) {
        selecting = true;
        if let (Some(p), Some(s)) = (ctx.pointer_latest_pos(), mine(app))
            && let Some(c) = caret(p)
        {
            set(app, Some((s.anchor, c)));
            // Arrastrar fuera del panel lo desplaza.
            ui.scroll_to_rect(Rect::from_center_size(p, vec2(1.0, 48.0)), None);
        }
        ctx.set_cursor_icon(egui::CursorIcon::Text);
    }
    if resp.triple_clicked() {
        if let Some(c) = resp.interact_pointer_pos().and_then(caret) {
            let (a, b) = text.line_at(c);
            set(app, Some((a, b)));
        }
        selecting = true;
    } else if resp.double_clicked() {
        if let Some(c) = resp.interact_pointer_pos().and_then(caret) {
            let (a, b) = text.word_at(c);
            set(app, Some((a, b)));
        }
        selecting = true;
    } else if resp.clicked() && mine(app).is_some() {
        // Un clic suelto quita la selección (y abre el enlace si cae en uno).
        set(app, None);
    }
    // Resaltado encima de la imagen.
    let sel = mine(app).filter(|s| s.anchor != s.focus);
    if let Some(s) = sel {
        let fill = theme::colors(ui).accent.gamma_multiply(0.32);
        for r in text.selection_rects(s.anchor, s.focus) {
            let min = rect.min + vec2(r.x, r.y) / scale;
            let sr = Rect::from_min_size(min, vec2(r.width, r.height) / scale);
            ui.painter().rect_filled(sr.intersect(rect), 2.0, fill);
        }
    }
    // Copiar: Ctrl+C (si no se está escribiendo en otro sitio) o el menú contextual.
    let copy = |app: &DeskApp| mine(app).map(|s| text.text_between(s.anchor, s.focus)).filter(|t| !t.is_empty());
    if sel.is_some()
        && !ctx.egui_wants_keyboard_input()
        && ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy)))
        && let Some(t) = copy(app)
    {
        ctx.copy_text(t);
    }
    let link_here = resp
        .interact_pointer_pos()
        .or(resp.hover_pos())
        .map(to_px)
        .and_then(|px| links.iter().rev().find(|l| l.rect.contains(px.x, px.y)).map(|l| l.href.clone()));
    let link = crate::links::remembered(resp, link_here);
    resp.context_menu(|ui| {
        if let Some(href) = &link {
            if crate::links::menu_items(ui, href) {
                crate::links::request_open(ui.ctx(), href);
            }
            ui.separator();
        }
        if ui.add_enabled(sel.is_some(), egui::Button::new(pick("Copy", "Copiar")).shortcut_text("Ctrl+C")).clicked() {
            if let Some(t) = copy(app) {
                ui.ctx().copy_text(t);
            }
            ui.close();
        }
        if ui.button(pick("Select all", "Seleccionar todo")).clicked() {
            set(app, Some((0, text.len())));
            ui.close();
        }
    });
    selecting
}

/// Texto plano con la historia citada plegada tras «… mostrar texto citado» (como Gmail).
fn quoted_text(app: &mut DeskApp, ui: &mut Ui, id: MessageId, text: &str) {
    let zoom = app.session.prefs.reading_zoom();
    let (visible, quoted) = iuredesk_engine::body::split_quoted(text);
    match quoted {
        None => plain_text(ui, text, zoom),
        Some(q) => {
            plain_text(ui, &visible, zoom);
            quoted_toggle(app, ui, id);
            if app.mail.show_quoted.contains(&id) {
                plain_text(ui, &q, zoom);
            }
        }
    }
}

fn quoted_toggle(app: &mut DeskApp, ui: &mut Ui, id: MessageId) {
    let c = theme::colors(ui);
    let open = app.mail.show_quoted.contains(&id);
    let label = if open {
        pick("Hide quoted text", "Ocultar texto citado")
    } else {
        pick("… show quoted text", "… mostrar texto citado")
    };
    let r = ui.add(
        egui::Button::new(RichText::new(label).color(c.text_muted).size(theme::density(ui.ctx()).small_size()))
            .fill(c.surface_alt)
            .corner_radius(8),
    );
    if r.clicked() {
        if open {
            app.mail.show_quoted.remove(&id);
        } else {
            app.mail.show_quoted.insert(id);
        }
    }
    ui.add_space(4.0);
}

fn plain_text(ui: &mut Ui, text: &str, zoom: f32) {
    let c = theme::colors(ui);
    let size = (theme::density(ui.ctx()).body_size() + 0.5) * zoom;
    // Las líneas citadas («> …») se atenúan, como en los clientes de escritorio.
    let mut job = egui::text::LayoutJob::default();
    for line in text.lines().take(5_000) {
        let quoted = line.trim_start().starts_with('>');
        let fmt = egui::TextFormat {
            font_id: egui::FontId::proportional(size),
            color: if quoted { c.text_muted } else { c.text },
            line_height: Some(size * 1.45),
            ..Default::default()
        };
        job.append(line, 0.0, fmt.clone());
        job.append("\n", 0.0, fmt);
    }
    crate::links::label(ui, job);
}

// ---------------------------------------------------------------------------------------------
// Panel contextual

/// Atajo de un comando como texto («Ctrl+Shift+I»), para las ayudas.
fn shortcut_hint(app: &DeskApp, id: &str) -> String {
    iuredesk_engine::command::shortcut(id, app.session.scheme())
        .map(|k| format!("  ({})", k.label(cfg!(target_os = "macos"))))
        .unwrap_or_default()
}

/// Resumen del contexto en pocas palabras (riel y franja).
fn iure_summary(p: &IurePanel) -> String {
    if !matches!(p.status, iuredesk_engine::iure::IureStatus::Ready { .. }) {
        return p.status.label().get().to_string();
    }
    let mut parts: Vec<String> = Vec::new();
    let n = |k: usize, en: &str, ens: &str, es: &str, ess: &str| {
        format!("{k} {}", if k == 1 { pick(en, es) } else { pick(ens, ess) })
    };
    if !p.links.is_empty() {
        parts.push(n(p.links.len(), "link", "links", "vínculo", "vínculos"));
    }
    if let Some(c) = &p.context {
        if !c.deals.is_empty() {
            parts.push(n(c.deals.len(), "deal", "deals", "oportunidad", "oportunidades"));
        }
        if !c.cases.is_empty() {
            parts.push(n(c.cases.len(), "case", "cases", "caso", "casos"));
        }
        if !c.tickets.is_empty() {
            parts.push(n(c.tickets.len(), "ticket", "tickets", "ticket", "tickets"));
        }
        if parts.is_empty() && !c.people.is_empty() {
            parts.push(n(c.people.len(), "person", "people", "persona", "personas"));
        }
    }
    if parts.is_empty() { pick("Nothing linked yet", "Nada vinculado aún").to_string() } else { parts.join(" · ") }
}

/// Elementos del contexto (insignia del riel).
fn iure_count(p: &IurePanel) -> usize {
    let c = p.context.as_ref().map_or(0, |c| c.deals.len() + c.cases.len() + c.tickets.len());
    p.links.len().saturating_add(c)
}

/// Columna completa, con su botón para plegarla al riel.
fn context_panel(app: &mut DeskApp, ui: &mut Ui, card: &ContextCard, iure: Option<&(MessageId, IurePanel)>) {
    let ctx = ui.ctx().clone();
    let c = theme::colors(ui);
    let mut collapse = false;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(pick("Context", "Contexto")).color(c.text_muted).size(theme::density(&ctx).small_size()),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let tip =
                format!("{}{}", pick("Collapse panel", "Plegar el panel"), shortcut_hint(app, "view.context_panel"));
            if icons::icon_button(ui, Icon::ChevronRight, &tip, true).clicked() {
                collapse = true;
            }
        });
    });
    ui.add_space(4.0);
    egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt("context-scroll").show(ui, |ui| {
        context_inline(ui, card);
        if let Some((id, p)) = iure {
            crate::iure::panel(app, ui, *id, p);
            ui.add_space(8.0);
        }
        crate::local_files::section(app, ui, None);
    });
    if collapse {
        app.run(&ctx, "view.context_panel");
    }
}

/// Riel delgado del panel plegado: iconos con insignias; cualquier clic lo despliega.
fn context_rail(app: &mut DeskApp, ui: &mut Ui, card: &ContextCard, iure: Option<&(MessageId, IurePanel)>) {
    let ctx = ui.ctx().clone();
    let frame = split::frame(ui, PaneKind::Sidebar).inner_margin(egui::Margin::symmetric(4, 8));
    let mut expand = false;
    egui::Panel::right("context-rail").frame(frame).exact_size(CONTEXT_RAIL).resizable(false).show(ui, |ui| {
        let c = theme::colors(ui);
        ui.vertical_centered(|ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            let tip = format!(
                "{}{}",
                pick("Show context panel", "Mostrar el panel contextual"),
                shortcut_hint(app, "view.context_panel")
            );
            if icons::icon_button(ui, Icon::ChevronLeft, &tip, true).clicked() {
                expand = true;
            }
            if let Some(p) = &card.contact {
                let role = [p.title.as_str(), p.org.as_str()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>();
                let tip = if role.is_empty() {
                    p.full_name.clone()
                } else {
                    format!("{} — {}", p.full_name, role.join(" · "))
                };
                let r = icons::icon_button(ui, Icon::Person, &tip, true);
                if r.clicked() {
                    expand = true;
                }
            }
            if let Some((_, p)) = iure {
                let tip = format!("Iurefficient — {}", iure_summary(p));
                let r = icons::icon_button(ui, Icon::Sparkle, &tip, true);
                let n = iure_count(p);
                if n > 0 {
                    let center = r.rect.right_top() + vec2(-3.0, 4.0);
                    ui.painter().circle_filled(center, 7.0, c.brand);
                    ui.painter().text(
                        center,
                        egui::Align2::CENTER_CENTER,
                        if n > 9 { "9+".to_string() } else { n.to_string() },
                        egui::FontId::proportional(9.0),
                        c.on_accent,
                    );
                }
                if r.clicked() {
                    expand = true;
                }
            }
            let n = app.local_files.count();
            if n > 0 {
                let t = crate::local_files::count_text(n);
                let tip = format!("{} — {t}", pick("Files on this computer", "Archivos en este equipo"));
                if icons::icon_button(ui, Icon::Folder, &tip, true).clicked() {
                    expand = true;
                }
            }
        });
    });
    if expand {
        app.run(&ctx, "view.context_panel");
    }
}

/// Franja compacta bajo la cabecera del mensaje: el contacto y el resumen de Iurefficient en una
/// línea; desplegada, las tarjetas completas.
fn context_strip(app: &mut DeskApp, ui: &mut Ui, card: &ContextCard, iure: Option<&(MessageId, IurePanel)>) {
    let ctx = ui.ctx().clone();
    let c = theme::colors(ui);
    let open = app.mail.strip_open;
    let mut toggle = false;
    egui::Frame::new()
        .fill(c.surface_alt)
        .stroke(Stroke::new(1.0, c.separator))
        .corner_radius(8)
        .inner_margin(egui::Margin::symmetric(10, 5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let row = ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let w = (ui.available_width() - 30.0).max(80.0);
                ui.allocate_ui_with_layout(vec2(w, 22.0), Layout::left_to_right(Align::Center), |ui| {
                    ui.set_width(w);
                    if let Some(p) = &card.contact {
                        avatar(ui, &p.full_name, p.primary_email().unwrap_or(""), 20.0);
                        ui.add(egui::Label::new(RichText::new(&p.full_name).strong().color(c.text)).selectable(false));
                        if !p.org.is_empty() {
                            ui.add(
                                egui::Label::new(RichText::new(&p.org).color(c.text_muted))
                                    .truncate()
                                    .selectable(false),
                            );
                        }
                    }
                    if let Some((_, p)) = iure {
                        if card.contact.is_some() {
                            ui.label(RichText::new("·").color(c.text_muted));
                        }
                        let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                        ui.painter().circle_filled(r.center(), 4.5, c.brand);
                        ui.add(
                            egui::Label::new(RichText::new("Iurefficient").strong().color(c.text)).selectable(false),
                        );
                        ui.add(
                            egui::Label::new(RichText::new(iure_summary(p)).color(c.text_muted))
                                .truncate()
                                .selectable(false),
                        );
                    }
                    let n = app.local_files.count();
                    if n > 0 {
                        if card.contact.is_some() || iure.is_some() {
                            ui.label(RichText::new("·").color(c.text_muted));
                        }
                        let t = RichText::new(crate::local_files::count_text(n)).color(c.text_muted);
                        ui.add(egui::Label::new(t).truncate().selectable(false));
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let tip = format!(
                        "{}{}",
                        if open {
                            pick("Hide details", "Ocultar detalles")
                        } else {
                            pick("Show details", "Ver detalles")
                        },
                        shortcut_hint(app, "view.context_panel")
                    );
                    if icons::icon_button(ui, if open { Icon::ChevronUp } else { Icon::ChevronDown }, &tip, true)
                        .clicked()
                    {
                        toggle = true;
                    }
                });
            });
            let r = row.response.interact(Sense::click());
            iurefficient_ui::a11y::button(&r, pick("Context of the message", "Contexto del mensaje"));
            if r.clicked() {
                toggle = true;
            }
            if open {
                ui.add_space(6.0);
                egui::ScrollArea::vertical().max_height(300.0).id_salt("context-strip-scroll").show(ui, |ui| {
                    context_inline(ui, card);
                    if let Some((id, p)) = iure {
                        crate::iure::panel(app, ui, *id, p);
                        ui.add_space(8.0);
                    }
                    crate::local_files::section(app, ui, None);
                });
            }
        });
    if toggle {
        let _ = &ctx;
        app.mail.strip_open = !app.mail.strip_open;
    }
}

fn context_inline(ui: &mut Ui, card: &ContextCard) {
    let c = theme::colors(ui);
    if let Some(p) = &card.contact {
        egui::Frame::new()
            .fill(c.surface_alt)
            .stroke(Stroke::new(1.0, c.separator))
            .corner_radius(8)
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    avatar(ui, &p.full_name, p.primary_email().unwrap_or(""), 40.0);
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&p.full_name).font(theme::bold_font(ui.ctx(), 15.0)).color(c.text));
                        let role = [p.title.as_str(), p.org.as_str()]
                            .into_iter()
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join(" · ");
                        if !role.is_empty() {
                            ui.label(RichText::new(role).color(c.text_muted));
                        }
                    });
                });
                ui.add_space(6.0);
                if let Some(e) = p.primary_email() {
                    crate::widgets::info_row(ui, Icon::Mail, "", e);
                }
                if let Some(ph) = p.phones.first() {
                    crate::widgets::info_row(ui, Icon::Phone, "", &ph.value);
                }
            });
        ui.add_space(8.0);
    }
}

impl DeskApp {
    /// UX-23: la fila de la lista bajo el ratón en la última pasada (pruebas).
    pub fn hovered_message(&self) -> Option<MessageId> {
        self.mail.hover_row.map(|(id, _)| id)
    }
}
