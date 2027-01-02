//! Contactos (lista + ficha), notas (lista + texto con formato Markdown sencillo), tareas (listas
//! con casillas) y el asistente (llega en F3).

use egui::{Align, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};
use iuredesk_model::{ContactId, NoteId, Task, TaskListId};
use iurefficient_ui::list::{Column, ListState, ListView};
use iurefficient_ui::{
    BadgeKind, EmptyState, Icon, PaneKind, avatar, badge, fuzzy, icons, pick, section_label, sidebar_item, split, theme,
};

use crate::app::DeskApp;
use crate::widgets::{hairline, info_row, pane_title};
use iuredesk_engine::tasks_view::TaskView;

/// Estado de contactos, notas y tareas.
#[derive(Default)]
pub struct PimState {
    pub(crate) contact: Option<ContactId>,
    pub(crate) contact_filter: String,
    contact_list: ListState,
    contact_cols: Vec<Column>,
    pub(crate) note_search: String,
    /// UX-30: nombre de la carpeta nueva que se está escribiendo.
    new_folder: Option<String>,
    pub(crate) note_edit: Option<NoteEdit>,
    /// UX-41: la transcripción de la que sale la minuta de la nota que se ve (nota, transcripción):
    /// se busca una vez por nota, no en cada cuadro.
    minutes_source: Option<(NoteId, Option<NoteId>)>,
    /// S1.17: la grabación de una reunión, desde su transcripción.
    pub(crate) transcript_player: crate::transcript_ui::TranscriptPlayer,
    /// S1.12: corrector ortográfico de las notas (se crea al editar la primera; carga los
    /// diccionarios del sistema en otro hilo).
    pub(crate) speller: Option<std::sync::Arc<iure_doc_ui::Speller>>,
    /// Los idiomas con los que se creó (si cambian en Ajustes, se vuelve a crear).
    pub(crate) speller_langs: Vec<String>,
    /// S1.12: la nota se edita aquí (DocEditor) en lugar de verse.
    pub(crate) note_editing: bool,
    pub(crate) task_list: Option<TaskListId>,
    show_done: bool,
    /// S1.34: las canceladas del tablero, desplegadas.
    pub(crate) show_cancelled: bool,
    /// F7.1: tarea nueva que se está escribiendo.
    new_task: String,
    /// UX-6: tarea elegida en la lista, título en edición (F2) y editor abierto.
    pub(crate) task_sel: Option<iuredesk_model::TaskId>,
    pub(crate) task_rename: Option<TaskRename>,
    pub(crate) task_editor: Option<crate::task_editor::TaskEditor>,
    /// UX-10: editor de contactos y contacto que la lista debe seleccionar y mostrar.
    pub(crate) contact_editor: Option<crate::contact_editor::ContactEditor>,
    pub(crate) reveal_contact: Option<ContactId>,
    /// P.11: revisión de contactos duplicados abierta.
    pub(crate) dup_open: bool,
    /// S1.37: caso al que «Por caso» debe llevar la vista (desde la tarjeta «Proyectos»).
    pub(crate) reveal_case: Option<String>,
    /// P.3: carpeta de notas de una cuenta de correo (iCloud) abierta en Notas, y su nota elegida.
    pub(crate) mail_notes: Option<iuredesk_model::FolderId>,
    pub(crate) mail_note: Option<iuredesk_model::MessageId>,
}

// ---------------------------------------------------------------------------------------------
// Contactos

/// Nombre de la fila: el del contacto o, si no tiene ninguno, «(Sin nombre)» (en cursiva atenuada).
fn display_name(c: &iuredesk_model::Contact) -> (String, bool) {
    match iuredesk_engine::session::contact_display_name(c) {
        Some(n) => (n, true),
        None => (pick("(No name)", "(Sin nombre)").to_string(), false),
    }
}

pub fn contacts(app: &mut DeskApp, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let everyone = app.session.contacts().to_vec();
    let show_empty = app.session.prefs.show_empty_contacts;
    let empty_count = everyone.iter().filter(|c| iuredesk_engine::session::contact_is_empty(c)).count();
    let all: Vec<iuredesk_model::Contact> = if show_empty {
        everyone
    } else {
        everyone.into_iter().filter(|c| !iuredesk_engine::session::contact_is_empty(c)).collect()
    };
    let filter = app.pim.contact_filter.trim().to_string();
    let shown: Vec<usize> = if filter.is_empty() {
        (0..all.len()).collect()
    } else {
        let mut v: Vec<(i32, usize)> = all
            .iter()
            .enumerate()
            .filter_map(|(i, c)| {
                let extra = format!(
                    "{} {} {} {}",
                    c.org,
                    c.emails.first().map(|e| e.value.as_str()).unwrap_or(""),
                    c.title,
                    c.phones.first().map(|p| p.value.as_str()).unwrap_or("")
                );
                fuzzy::score_with_extra(&filter, &display_name(c).0, &extra).map(|s| (s, i))
            })
            .collect();
        v.sort_by_key(|(s, i)| (std::cmp::Reverse(*s), *i));
        v.into_iter().map(|(_, i)| i).collect()
    };
    let tint = app.session.prefs.sidebar_color;
    crate::widgets::side_left(ui, "contacts-list", PaneKind::Sidebar, 320.0, 240.0..=480.0, tint, |ui| {
        ui.add_space(4.0);
        let selected_n = app.pim.contact_list.selection.len();
        ui.horizontal(|ui| {
            pane_title(ui, pick("Contacts", "Contactos"), &all.len().to_string());
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                let tip = if selected_n > 1 {
                    format!("{} ({selected_n})", pick("Delete selected", "Eliminar seleccionados"))
                } else {
                    pick("Delete contact", "Eliminar contacto").to_string()
                };
                let r = icons::icon_button(ui, Icon::Trash, &tip, selected_n > 0);
                if r.clicked() {
                    app.run(&ctx, "contacts.delete");
                }
                if icons::icon_button(ui, Icon::Plus, pick("New contact", "Nuevo contacto"), true).clicked() {
                    app.run(&ctx, "contacts.new");
                }
                if icons::icon_button(ui, Icon::Contacts, pick("New group", "Nuevo grupo"), true).clicked() {
                    app.run(&ctx, "contacts.new_group");
                }
            });
        });
        // P.11: si hay duplicados, un aviso discreto que abre la revisión.
        let dups = app.session.contact_duplicates().len();
        if dups > 0 {
            let c = theme::colors(ui);
            let text = if dups == 1 {
                pick("1 possible duplicate · Review", "1 posible duplicado · Revisar").to_string()
            } else {
                format!("{dups} {}", pick("possible duplicates · Review", "posibles duplicados · Revisar"))
            };
            let r = ui.add(
                egui::Button::new(RichText::new(text).color(c.accent).size(theme::density(&ctx).small_size()))
                    .frame(false),
            );
            if r.clicked() {
                app.run(&ctx, "contacts.duplicates");
            }
        }
        ui.add_space(6.0);
        if app.pim.contact_cols.is_empty() {
            app.pim.contact_cols = vec![Column::new(pick("Name", "Nombre"), 200.0).grow()];
        }
        if shown.is_empty() {
            EmptyState::new(Icon::Contacts, pick("No contacts", "Sin contactos"))
                .body(pick(
                    "People you write to will appear here.",
                    "Las personas con quienes te escribes aparecerán aquí.",
                ))
                .show(ui);
            ui.vertical_centered(|ui| {
                if iurefficient_ui::primary_button(ui, pick("New contact", "Nuevo contacto")).clicked() {
                    app.run(&ctx, "contacts.new");
                }
            });
            return;
        }
        // UX-10: el contacto recién guardado queda elegido y a la vista.
        if let Some(id) = app.pim.reveal_contact.take()
            && let Some(i) = shown.iter().position(|&k| all.get(k).is_some_and(|c| c.id == id))
        {
            app.pim.contact_list.selection.select_only(i, id.get());
            app.pim.contact_list.scroll_to(i);
            app.pim.contact = Some(id);
        }
        if app.pim.contact_list.selection.is_empty()
            && let Some(ct) = shown.first().and_then(|&k| all.get(k))
        {
            app.pim.contact_list.selection.select_only(0, ct.id.get());
        }
        let selected = app.pim.contact;
        // UX-28: fotos de la libreta para los avatares (se piden fuera de la lista).
        let store = std::sync::Arc::clone(app.session.store());
        let avatars = &mut app.avatars;
        let shown_k = shown.clone();
        let all_k = all.clone();
        // Deja sitio al pie para «Mostrar contactos vacíos (N)».
        let footer = if empty_count > 0 { 30.0 } else { 0.0 };
        let list_h = (ui.available_height() - footer).max(60.0);
        let list_rect = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), list_h));
        let mut list_ui =
            ui.new_child(egui::UiBuilder::new().max_rect(list_rect).layout(egui::Layout::top_down(Align::Min)));
        let out = ListView::new("contacts", &mut app.pim.contact_cols, shown.len())
            .header(false)
            .row_height(46.0)
            .label(pick("Contacts", "Contactos"))
            .show(
                &mut list_ui,
                &mut app.pim.contact_list,
                move |i| shown_k.get(i).and_then(|&k| all_k.get(k)).map_or(u64::MAX, |c| c.id.get()),
                |row| {
                    let Some(ct) = shown.get(row.index).and_then(|&k| all.get(k)) else { return };
                    let col = *row.colors();
                    let r = row.rect;
                    let photo = ct.photo.and_then(|h| avatars.get(&ctx, &store, h));
                    crate::avatars::paint(
                        row.painter(),
                        pos2(r.left() + 24.0, r.center().y),
                        30.0,
                        &ct.full_name,
                        ct.primary_email().unwrap_or(""),
                        photo.as_ref(),
                    );
                    let x = r.left() + 48.0;
                    let l1 = Rect::from_min_max(pos2(x, r.top() + 4.0), pos2(r.right() - 8.0, r.center().y + 1.0));
                    let l2 = Rect::from_min_max(pos2(x, r.center().y - 1.0), pos2(r.right() - 8.0, r.bottom() - 4.0));
                    let (name, real) = display_name(ct);
                    if real {
                        let bold = theme::bold_font(&ctx, theme::density(&ctx).body_size());
                        row.text_in(l1, Align::Min, &name, bold, col.text);
                    } else {
                        let mut job = egui::text::LayoutJob::single_section(
                            name.clone(),
                            egui::TextFormat {
                                font_id: theme::body_font(&ctx),
                                color: col.text_muted,
                                italics: true,
                                ..Default::default()
                            },
                        );
                        job.wrap.max_width = l1.width();
                        job.wrap.max_rows = 1;
                        let g = row.painter().layout_job(job);
                        let y = l1.center().y - g.size().y / 2.0;
                        row.painter().galley(pos2(l1.left(), y), g, col.text_muted);
                        row.describe(&name);
                    }
                    // Segunda línea: empresa, correo o teléfono que no sea ya el nombre (un grupo:
                    // cuántos son).
                    let phone = ct.phones.first().map_or("", |p| p.value.as_str());
                    let sub = if ct.is_group() {
                        group_size(ct.members.len())
                    } else {
                        [ct.org.as_str(), ct.primary_email().unwrap_or(""), phone]
                            .into_iter()
                            .map(str::trim)
                            .find(|s| !s.is_empty() && *s != name)
                            .unwrap_or("")
                            .to_string()
                    };
                    row.text_in(l2, Align::Min, &sub, theme::small_font(&ctx), col.text_muted);
                    let _ = selected;
                },
            );
        app.pane(out.response.id);
        if out.selection_changed
            && let Some(i) = app.pim.contact_list.selection.cursor()
            && let Some(ct) = shown.get(i).and_then(|&k| all.get(k))
        {
            app.pim.contact = Some(ct.id);
        }
        // La selección (múltiple) va al motor: «Eliminar» y Supr actúan sobre ella.
        let ids: Vec<ContactId> = shown
            .iter()
            .filter_map(|&k| all.get(k))
            .filter(|c| app.pim.contact_list.selection.is_selected(c.id.get()))
            .map(|c| c.id)
            .collect();
        if ids.as_slice() != app.session.contact_selection() {
            app.session.set_contact_selection(ids);
        }
        if out.context.is_some() {
            contact_menu(app, &out.response);
        }
        // UX-10: doble clic o Intro abren el editor.
        if let Some(id) = out.activated.and_then(|i| shown.get(i)).and_then(|&k| all.get(k)).map(|c| c.id) {
            crate::contact_editor::open(app, id);
        }
        // Supr (o Retroceso) con la lista enfocada: la lista se queda con el teclado, así que los
        // atajos de una tecla de la aplicación no llegan; se atiende aquí.
        if out.response.has_focus()
            && ui.input_mut(|i| {
                i.consume_key(egui::Modifiers::NONE, egui::Key::Delete)
                    || i.consume_key(egui::Modifiers::NONE, egui::Key::Backspace)
            })
        {
            app.run(&ctx, "contacts.delete");
        }
        ui.advance_cursor_after_rect(list_rect);
        if empty_count > 0 {
            let c = theme::colors(ui);
            let label = if show_empty {
                format!("{} ({empty_count})", pick("Hide empty contacts", "Ocultar contactos vacíos"))
            } else {
                format!("{} ({empty_count})", pick("Show empty contacts", "Mostrar contactos vacíos"))
            };
            let r = ui.add(
                egui::Button::new(RichText::new(label).color(c.text_muted).size(theme::density(&ctx).small_size()))
                    .frame(false),
            );
            if r.clicked() {
                app.session.prefs.show_empty_contacts = !show_empty;
                app.session.save_prefs();
                app.pim.contact_list.selection.clear();
            }
        }
    });
    let current = app
        .pim
        .contact
        .and_then(|id| all.iter().find(|c| c.id == id))
        .or_else(|| shown.first().and_then(|&k| all.get(k)));
    split::center(ui, PaneKind::Detail, |ui| {
        let Some(ct) = current else {
            EmptyState::new(Icon::Person, pick("Select a contact", "Selecciona un contacto")).show(ui);
            return;
        };
        let c = theme::colors(ui);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.set_max_width(640.0);
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                avatar(ui, &ct.full_name, ct.primary_email().unwrap_or(""), 72.0);
                ui.vertical(|ui| {
                    ui.add_space(6.0);
                    let (name, real) = display_name(ct);
                    let title = RichText::new(name).font(theme::bold_font(ui.ctx(), 22.0));
                    ui.label(if real { title.color(c.text) } else { title.italics().color(c.text_muted) });
                    let role = [ct.title.as_str(), ct.org.as_str()]
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" · ");
                    if !role.is_empty() {
                        ui.label(RichText::new(role).color(c.text_muted));
                    }
                });
            });
            ui.add_space(14.0);
            if ct.is_group() {
                group_detail(app, ui, ct);
                return;
            }
            let email = ct.primary_email().map(str::to_string);
            ui.horizontal(|ui| {
                if let Some(e) = &email
                    && iurefficient_ui::primary_button(ui, pick("Write", "Escribir")).clicked()
                {
                    {
                        let mut d = app.session.compose_new(None);
                        d.draft.to = iuredesk_engine::compose::lenient_addresses(e);
                        app.open_composer(d);
                    }
                }
                if let Some(e) = &email
                    && ui.button(pick("Show messages", "Ver mensajes")).clicked()
                {
                    let q = format!("de:{e}");
                    app.mail.search = q.clone();
                    app.session.set_search(&q);
                }
                if app.session.contact_deletable(ct.id)
                    && ui
                        .button(pick("Edit", "Editar"))
                        .on_hover_text(pick("Edit this contact", "Editar este contacto"))
                        .clicked()
                {
                    crate::contact_editor::open(app, ct.id);
                }
                if app.session.contact_deletable(ct.id)
                    && ui
                        .button(pick("Delete", "Eliminar"))
                        .on_hover_text(pick("Delete this contact", "Eliminar este contacto"))
                        .clicked()
                {
                    app.session.set_contact_selection(vec![ct.id]);
                    let ctx = ui.ctx().clone();
                    app.run(&ctx, "contacts.delete");
                }
            });
            ui.add_space(14.0);
            hairline(ui);
            ui.add_space(10.0);
            for e in &ct.emails {
                info_row(ui, Icon::Mail, &label_kind(&e.label), &e.value);
                ui.add_space(6.0);
            }
            for p in &ct.phones {
                info_row(ui, Icon::Phone, &label_kind(&p.label), &p.value);
                ui.add_space(6.0);
            }
            for a in &ct.addresses {
                let text = [a.street.as_str(), a.city.as_str(), a.region.as_str(), a.country.as_str()]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(", ");
                info_row(ui, Icon::Pin, &label_kind(&a.label), &text);
                ui.add_space(6.0);
            }
            if let Some(b) = ct.birthday {
                info_row(ui, Icon::Calendar, pick("Birthday", "Cumpleaños"), &b.format("%d/%m/%Y").to_string());
                ui.add_space(6.0);
            }
            if !ct.notes.is_empty() {
                info_row(ui, Icon::Notes, pick("Notes", "Notas"), &ct.notes);
            }
            if !ct.emails.is_empty() {
                crate::local_files::contact(app, ui, ct);
                history_section(app, ui, ct);
            }
        });
    });
}

/// PLAN.md §6: historial de interacción en la ficha: cuánto y cuándo se han escrito y los
/// correos más recientes entre los dos (un clic los abre en Correo).
fn history_section(app: &mut DeskApp, ui: &mut Ui, ct: &iuredesk_model::Contact) {
    use iuredesk_engine::time::list_date;
    let h = app.session.contact_history(ct);
    let (now, zone) = (app.session.now(), app.session.zone());
    let c = theme::colors(ui);
    ui.add_space(10.0);
    hairline(ui);
    ui.add_space(10.0);
    ui.label(RichText::new(pick("History", "Historial")).strong().color(c.text));
    ui.add_space(4.0);
    let times =
        |n: u32| if n == 1 { pick("once", "una vez").to_string() } else { format!("{n} {}", pick("times", "veces")) };
    // «la última: hoy, 09:33» / «la última: ayer» / «la última: 10 oct».
    let last = |d: Option<chrono::DateTime<chrono::Utc>>| {
        d.map(|d| {
            let when = list_date(d, now, zone);
            let today = zone.local(d).date() == zone.local(now).date();
            let when = if today { format!("{}, {when}", pick("today", "hoy")) } else { when.to_lowercase() };
            format!(" · {}: {when}", pick("last", "la última"))
        })
        .unwrap_or_default()
    };
    let mut lines: Vec<String> = Vec::new();
    if h.sent > 0 {
        lines.push(format!("{} {}{}", pick("You wrote to them", "Le escribiste"), times(h.sent), last(h.sent_last)));
    }
    if h.received > 0 {
        lines.push(format!(
            "{} {}{}",
            pick("They wrote to you", "Te escribió"),
            times(h.received),
            last(h.received_last)
        ));
    }
    for l in &lines {
        ui.label(RichText::new(l).color(c.text_muted));
    }
    if h.recent.is_empty() {
        let note = if h.loading {
            pick("Looking for messages…", "Buscando correos…")
        } else if lines.is_empty() {
            pick("You haven't exchanged messages yet.", "Aún no se han escrito.")
        } else {
            ""
        };
        if !note.is_empty() {
            ui.label(RichText::new(note).italics().color(c.text_muted));
        }
        return;
    }
    ui.add_space(6.0);
    let mut open = None;
    for m in &h.recent {
        let (icon, tip) = if m.from_them {
            (Icon::Inbox, pick("They wrote to you", "Te escribió"))
        } else {
            (Icon::Send, pick("You wrote to them", "Le escribiste"))
        };
        let subject = if m.subject.trim().is_empty() { pick("(no subject)", "(sin asunto)") } else { m.subject.trim() };
        let r = ui
            .horizontal(|ui| {
                ui.set_width(ui.available_width());
                let (ir, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                icons::paint(ui.painter(), ir.shrink(1.0), icon, c.text_muted, c.text_muted);
                // Asunto a la izquierda (recortado) y la fecha en una columna fija a la derecha.
                let date_w = 72.0;
                let subject_w = (ui.available_width() - date_w).max(40.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(subject_w, ui.spacing().interact_size.y),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.add(egui::Label::new(RichText::new(subject).color(c.text)).truncate());
                    },
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(list_date(m.date, now, zone)).small().color(c.text_muted));
                });
            })
            .response
            .interact(egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{tip}: {subject}")));
        if r.clicked() {
            open = Some(m.id);
        }
    }
    if let Some(id) = open {
        app.session.reveal_message(id);
    }
}

/// «Grupo · N miembros».
fn group_size(n: usize) -> String {
    let (en, es) = if n == 1 { ("member", "miembro") } else { ("members", "miembros") };
    format!("{} · {n} {}", pick("Group", "Grupo"), pick(en, es))
}

/// F5.1: la ficha de un grupo: escribirle a todos, editar, eliminar y sus miembros.
fn group_detail(app: &mut DeskApp, ui: &mut Ui, ct: &iuredesk_model::Contact) {
    let c = theme::colors(ui);
    let members = app.session.group_members(ct);
    let to = app.session.group_mailboxes(ct);
    ui.label(RichText::new(group_size(members.len())).color(c.text_muted));
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if !to.is_empty()
            && iurefficient_ui::primary_button(ui, pick("Write to the group", "Escribir al grupo")).clicked()
        {
            let mut d = app.session.compose_new(None);
            d.draft.to = to.clone();
            app.open_composer(d);
        }
        if app.session.contact_deletable(ct.id) {
            if ui.button(pick("Edit", "Editar")).clicked() {
                crate::contact_editor::open(app, ct.id);
            }
            if ui
                .button(pick("Delete", "Eliminar"))
                .on_hover_text(pick("Delete this group (not its members)", "Eliminar este grupo (no a sus miembros)"))
                .clicked()
            {
                app.session.set_contact_selection(vec![ct.id]);
                let ctx = ui.ctx().clone();
                app.run(&ctx, "contacts.delete");
            }
        }
    });
    ui.add_space(14.0);
    hairline(ui);
    ui.add_space(10.0);
    if members.is_empty() {
        ui.label(
            RichText::new(pick("This group has no members yet.", "Este grupo aún no tiene miembros."))
                .color(c.text_muted),
        );
    }
    for m in members.iter().take(2_000) {
        let name = if m.name.trim().is_empty() { m.email.clone() } else { m.name.clone() };
        let addr =
            if m.email.trim().is_empty() { pick("(no email)", "(sin correo)").to_string() } else { m.email.clone() };
        info_row(ui, if m.uid.is_some() { Icon::Person } else { Icon::Mail }, &name, &addr);
        ui.add_space(4.0);
    }
    if !ct.notes.is_empty() {
        ui.add_space(6.0);
        info_row(ui, Icon::Notes, pick("Notes", "Notas"), &ct.notes);
    }
}

/// Menú contextual de la lista de contactos.
fn contact_menu(app: &mut DeskApp, resp: &egui::Response) {
    let ctx = resp.ctx.clone();
    let mut delete = false;
    let mut edit = false;
    let mut merge = false;
    let n = app.pim.contact_list.selection.len();
    egui::Popup::context_menu(resp).show(|ui| {
        if n == 1 && icons::menu_item(ui, Some(Icon::Rename), pick("Edit…", "Editar…")).clicked() {
            edit = true;
            ui.close();
        }
        if n > 1
            && icons::menu_item(ui, Some(Icon::Contacts), &format!("{} ({n})", pick("Merge", "Fusionar"))).clicked()
        {
            merge = true;
            ui.close();
        }
        let label = if n > 1 {
            format!("{} ({n})", pick("Delete", "Eliminar"))
        } else {
            pick("Delete", "Eliminar").to_string()
        };
        if icons::menu_item(ui, Some(Icon::Trash), &label).clicked() {
            delete = true;
            ui.close();
        }
    });
    if delete {
        app.run(&ctx, "contacts.delete");
    }
    if edit {
        app.run(&ctx, "contacts.edit");
    }
    if merge {
        app.run(&ctx, "contacts.merge");
        if let Some(&keep) = app.session.contact_selection().first() {
            app.pim.reveal_contact = Some(keep);
            app.pim.contact_list.selection.clear();
        }
    }
}

fn label_kind(l: &str) -> String {
    match l {
        "work" => pick("Work", "Trabajo").into(),
        "home" => pick("Home", "Casa").into(),
        "mobile" => pick("Mobile", "Móvil").into(),
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------------------------------------
// Notas

/// Nota abierta en el editor (F7.1).
#[derive(Clone, Debug)]
pub(crate) struct NoteEdit {
    id: NoteId,
    title: String,
    body: String,
    /// Momento (reloj de egui) del último cambio sin guardar.
    dirty_at: Option<f64>,
    /// UX-6: fecha de la nota al cargarla (si cambia por debajo, llegó algo de IureEditor).
    base: chrono::DateTime<chrono::Utc>,
}

impl NoteEdit {
    fn of(n: &iuredesk_model::Note) -> NoteEdit {
        NoteEdit { id: n.id, title: n.title.clone(), body: n.body.clone(), dirty_at: None, base: n.updated }
    }
}

/// Guarda la nota abierta si tiene cambios (al cambiar de nota o de módulo, o al cumplirse la
/// espera).
/// Espera tras teclear antes de guardar la nota (segundos).
const NOTE_SAVE_DELAY: f64 = 1.5;

/// UX-36: tope de lo que se teclea en el título de una nota (el motor recorta igual al guardar).
const NOTE_TITLE_CHARS: usize = 200;

/// S1.12: editar la nota aquí o volver a verla (guarda lo escrito al volver).
pub(crate) fn toggle_note_edit(app: &mut DeskApp) {
    flush_note(app);
    app.pim.note_editing = !app.pim.note_editing;
}

pub(crate) fn flush_note(app: &mut DeskApp) {
    let Some(e) = app.pim.note_edit.as_mut() else { return };
    if e.dirty_at.take().is_none() {
        return;
    }
    let (id, title, body, base) = (e.id, e.title.clone(), e.body.clone(), e.base);
    match app.session.save_note_from(id, &title, &body, Some(base)) {
        Ok(iuredesk_engine::session::NoteSaved::Saved(at)) => {
            if let Some(e) = app.pim.note_edit.as_mut().filter(|e| e.id == id) {
                e.base = at;
            }
        }
        Ok(iuredesk_engine::session::NoteSaved::Copied(_)) => {
            // Lo de aquí quedó en la copia en conflicto; el editor muestra lo de IureEditor.
            if let Some(n) = app.session.notes().into_iter().find(|n| n.id == id) {
                app.pim.note_edit = Some(NoteEdit::of(&n));
            }
            app.notice(iuredesk_engine::Notice::info(
                "This note changed in IureEditor while you were typing here: what you wrote is in the conflicting copy.",
                "Esta nota cambió en IureEditor mientras escribías aquí: lo que escribiste está en la copia en conflicto.",
            ));
        }
        Err(err) => app.notice(iuredesk_engine::Notice::error(err.text())),
    }
}

/// UX-6: «Editar en IureEditor»: abre el archivo `.md` de la nota (`iureditor://open?path=`); lo
/// que se guarde allá vuelve solo. Sin carpeta de notas (o sin texto aún), un documento nuevo.
pub(crate) fn open_note_in_editor(app: &mut DeskApp) {
    flush_note(app);
    let Some(id) = app.session.note_focus() else { return };
    let Some(n) = app.session.notes().into_iter().find(|n| n.id == id) else { return };
    if !app.suite.hub.installed(iuredesk_engine::iuredesk_integrations::SisterApp::Editor) {
        // La invitación a instalarla (la da el propio `run`).
        app.suite.hub.run(iuredesk_engine::suite::SuiteAction::OpenFile(std::path::PathBuf::new()));
        return;
    }
    if let Some(path) = app.session.note_path(id) {
        app.suite.hub.run(iuredesk_engine::suite::SuiteAction::OpenFile(path));
        return;
    }
    if n.title.trim().is_empty() && n.body.trim().is_empty() {
        app.notice(iuredesk_engine::Notice::info(
            "Write a title or some text first.",
            "Primero escribe un título o algo de texto.",
        ));
        return;
    }
    let title = iuredesk_engine::session::note_title(&n);
    let name = iuredesk_engine::notes_fs::file_stem(&title);
    let markdown = iuredesk_engine::notes_fs::render(&n.title, &n.body, &n.tags, n.pinned);
    app.suite.hub.run(iuredesk_engine::suite::SuiteAction::NewDocument { name: format!("{name}.md"), markdown });
}

pub fn notes(app: &mut DeskApp, ui: &mut Ui) {
    if let Some(folder) = app.pim.mail_notes {
        mail_notes_view(app, ui, folder);
        return;
    }
    let ctx = ui.ctx().clone();
    // UX-30: sin buscar se ven las notas de la carpeta abierta; buscando, las de todas.
    let view = app.session.notes_folder_view().to_string();
    let searching = !app.pim.note_search.trim().is_empty();
    let notes: Vec<iuredesk_model::Note> = app
        .session
        .notes_matching(&app.pim.note_search)
        .into_iter()
        .filter(|n| searching || app.session.note_folder(n) == view)
        .collect();
    let folders = app.session.note_folders();
    let total = app.session.notes().len();
    let zone = app.session.zone();
    let now = app.session.now();
    let focus = app.session.note_focus().filter(|id| notes.iter().any(|n| n.id == *id)).or(notes.first().map(|n| n.id));
    let mut pick_note: Option<NoteId> = None;
    let mut fire: Option<&'static str> = None;
    let mut move_to: Option<(NoteId, String)> = None;
    let editor_installed = app.suite.hub.installed(iuredesk_engine::iuredesk_integrations::SisterApp::Editor);
    let tint = app.session.prefs.sidebar_color;
    crate::widgets::side_left(ui, "notes-list", PaneKind::Sidebar, 300.0, 220.0..=460.0, tint, |ui| {
        let c = theme::colors(ui);
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            pane_title(ui, pick("Notes", "Notas"), &total.to_string());
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if icons::icon_button(ui, Icon::Plus, pick("New note", "Nueva nota"), true).clicked() {
                    fire = Some("notes.new");
                }
                if app.session.notes_dir().is_some()
                    && icons::icon_button(ui, Icon::Folder, pick("New folder", "Nueva carpeta"), true).clicked()
                {
                    app.pim.new_folder = Some(String::new());
                }
            });
        });
        ui.add_space(6.0);
        let r = ui.add(
            egui::TextEdit::singleline(&mut app.pim.note_search)
                .hint_text(pick("Search notes", "Buscar en las notas"))
                .desired_width(f32::INFINITY),
        );
        crate::widgets::text_label(&r, pick("Search notes", "Buscar en las notas"));
        ui.add_space(8.0);
        if !searching && let Some(f) = folder_nav(app, ui, &view, &folders) {
            app.session.set_notes_folder_view(&f);
        }
        if !searching && view.is_empty() {
            mail_notes_rows(app, ui);
        }
        if notes.is_empty() && !searching && !view.is_empty() {
            crate::today::muted(ui, pick("This folder has no notes yet.", "Esta carpeta aún no tiene notas."));
            return;
        }
        if notes.is_empty() {
            let (title, body) = if app.pim.note_search.trim().is_empty() {
                (
                    pick("No notes yet", "Aún no hay notas"),
                    pick("Write down ideas, minutes and checklists.", "Apunta ideas, minutas y listas."),
                )
            } else {
                (pick("Nothing found", "Sin resultados"), pick("Try other words.", "Prueba con otras palabras."))
            };
            EmptyState::new(Icon::Notes, title).body(body).show(ui);
            if app.pim.note_search.trim().is_empty() && ui.button(pick("New note", "Nueva nota")).clicked() {
                fire = Some("notes.new");
            }
            return;
        }
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for n in &notes {
                let selected = focus == Some(n.id);
                // Lo que se está escribiendo se ve ya en la lista.
                let shown = match &app.pim.note_edit {
                    Some(e) if e.id == n.id => {
                        iuredesk_model::Note { title: e.title.clone(), body: e.body.clone(), ..n.clone() }
                    }
                    _ => n.clone(),
                };
                let h = 64.0;
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
                if selected {
                    ui.painter().rect_filled(rect, 8.0, c.selection);
                } else if resp.hovered() {
                    ui.painter().rect_filled(rect, 8.0, c.hover);
                }
                let inner = rect.shrink2(vec2(10.0, 8.0));
                let title_font = theme::bold_font(ui.ctx(), theme::density(ui.ctx()).body_size());
                let date = iuredesk_engine::time::list_date(n.updated, now, zone);
                let gd = ui.painter().layout_no_wrap(date, theme::small_font(ui.ctx()), c.text_muted);
                let dw = gd.size().x;
                ui.painter().galley(pos2(inner.right() - dw, inner.top() + 1.0), gd, c.text_muted);
                let mut title = iuredesk_engine::session::note_title(&shown);
                if n.pinned {
                    title = format!("{title}  ·  {}", pick("pinned", "fijada"));
                }
                // Buscando, cada nota dice en qué carpeta está.
                let place = app.session.note_folder(n);
                if searching && !place.is_empty() {
                    title = format!("{title}  ·  {place}");
                }
                let gt =
                    iurefficient_ui::widgets::text::elided(ui, &title, title_font, c.text, inner.width() - dw - 8.0);
                ui.painter().galley(inner.min, gt, c.text);
                let snippet: String = shown
                    .body
                    .lines()
                    .map(|l| l.trim_start_matches(['#', '-', '*', ' ', '>']).replace('*', ""))
                    .filter(|l| !l.is_empty())
                    .take(6)
                    .collect::<Vec<_>>()
                    .join(" ");
                let gs = iurefficient_ui::widgets::text::elided(
                    ui,
                    &snippet,
                    theme::body_font(ui.ctx()),
                    c.text_muted,
                    inner.width(),
                );
                ui.painter().galley(pos2(inner.left(), inner.top() + 24.0), gs, c.text_muted);
                iurefficient_ui::a11y::toggle(&resp, &title, selected);
                if resp.clicked() {
                    pick_note = Some(n.id);
                }
                // UX-6: doble clic = editar en IureEditor (si está instalado).
                if resp.double_clicked() && editor_installed {
                    pick_note = Some(n.id);
                    fire = Some("notes.open_editor");
                }
                egui::Popup::context_menu(&resp).show(|ui| {
                    let pin = if n.pinned { pick("Unpin", "Soltar") } else { pick("Pin to top", "Fijar arriba") };
                    if icons::menu_item(ui, Some(Icon::Pin), pin).clicked() {
                        let _ = app.session.toggle_note_pin(n.id);
                        ui.close();
                    }
                    if !folders.is_empty() || !place.is_empty() {
                        ui.menu_button(pick("Move to folder", "Mover a carpeta"), |ui| {
                            let root = std::iter::once((
                                String::new(),
                                pick("Notes (top level)", "Notas (principal)").to_string(),
                            ));
                            let all = root.chain(folders.iter().map(|f| (f.clone(), f.clone())));
                            for (f, label) in all {
                                if ui.add_enabled(f != place, egui::Button::new(label)).clicked() {
                                    move_to = Some((n.id, f));
                                    ui.close();
                                }
                            }
                        });
                    }
                    if icons::menu_item(ui, Some(Icon::Trash), pick("Delete note", "Eliminar nota")).clicked() {
                        pick_note = Some(n.id);
                        fire = Some("notes.delete");
                        ui.close();
                    }
                });
                ui.add_space(2.0);
            }
        });
    });
    new_folder_dialog(app, &ctx, &view);
    if let Some((id, folder)) = move_to {
        flush_note(app);
        match app.session.move_note_to_folder(id, &folder) {
            Ok(iuredesk_engine::Outcome::Notice(n)) => app.notice(n),
            Ok(_) => {}
            Err(e) => app.notice(iuredesk_engine::Notice::error(e.text())),
        }
    }
    if let Some(id) = pick_note.or(focus)
        && app.pim.note_edit.as_ref().is_none_or(|e| e.id != id)
    {
        flush_note(app);
        app.session.set_note_focus(Some(id));
        app.pim.note_edit = notes.iter().find(|n| n.id == id).map(NoteEdit::of);
    }
    if focus.is_none() && pick_note.is_none() {
        flush_note(app);
        app.pim.note_edit = None;
    }
    if let Some(id) = fire {
        flush_note(app);
        app.run(&ctx, id);
        return;
    }
    // UX-6: la nota cambió por debajo (IureEditor, otra copia) y aquí no hay nada sin guardar:
    // se muestra lo nuevo.
    if let Some(e) = app.pim.note_edit.as_ref()
        && e.dirty_at.is_none()
        && let Some(n) = notes.iter().find(|n| n.id == e.id && n.updated != e.base)
    {
        app.pim.note_edit = Some(NoteEdit::of(n));
    }
    let updated = app.pim.note_edit.as_ref().and_then(|e| notes.iter().find(|n| n.id == e.id)).map(|n| n.updated);
    let file_name = app
        .pim
        .note_edit
        .as_ref()
        .and_then(|e| notes.iter().find(|n| n.id == e.id))
        .and_then(|n| n.file.as_ref().map(|f| f.name.clone()));
    let notes_dir = app.session.notes_dir();
    let dir_problem = app.session.notes_dir_problem().map(str::to_string);
    let editing = app.pim.note_editing;
    let can_upload = app.session.iure_can_write();
    let mut upload: Option<NoteId> = None;
    let mut minutes: Option<(NoteId, iuredesk_engine::iure::DocKind)> = None;
    let mut stop_waiting: Option<(NoteId, iuredesk_engine::iure::DocKind)> = None;
    let mut commitments: Option<(String, Option<String>)> = None;
    // UX-41: la minuta con Iurefficient sale de la transcripción de la reunión, se vea esa nota
    // o las que IureTranscribe deja a su lado (su resumen y su minuta, que es la que queda
    // abierta al terminar de transcribir).
    let minutes_from: Option<NoteId> = match app.pim.note_edit.as_ref() {
        Some(e) if e.body.contains(iuredesk_engine::transcript::PLAY_LINK) => Some(e.id),
        Some(e) => {
            let id = e.id;
            if app.pim.minutes_source.map(|(n, _)| n) != Some(id) {
                app.pim.minutes_source = Some((id, app.session.transcript_note_for(id)));
            }
            app.pim.minutes_source.and_then(|(_, t)| t)
        }
        None => None,
    };
    split::center(ui, PaneKind::Detail, |ui| {
        let c = theme::colors(ui);
        let Some(edit) = app.pim.note_edit.as_mut() else {
            EmptyState::new(Icon::Notes, pick("Select a note", "Selecciona una nota")).show(ui);
            return;
        };
        let mut act: Option<&'static str> = None;
        let mut save_now = false;
        // S1.12: al editar, más ancho (editor y vista lado a lado).
        let max = if editing { 1700.0 } else { 820.0 };
        ui.set_max_width(ui.available_width().min(max));
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            // UX-12: la nota se ve aquí y se escribe en IureEditor.
            if let Some(u) = updated {
                let state = format!("{} {}", pick("Saved", "Guardada"), iuredesk_engine::time::list_date(u, now, zone));
                ui.label(RichText::new(state).color(c.text_muted).size(theme::density(ui.ctx()).small_size()));
            }
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if icons::icon_button(ui, Icon::Trash, pick("Delete note", "Eliminar nota"), true).clicked() {
                    act = Some("notes.delete");
                }
                // UX-33: subir la nota a un proyecto u oportunidad de Iurefficient.
                if can_upload
                    && icons::icon_button(
                        ui,
                        Icon::CloudUp,
                        pick("Upload to Iurefficient", "Subir a Iurefficient"),
                        true,
                    )
                    .clicked()
                {
                    upload = Some(edit.id);
                }
                // La minuta de Iurefficient: sus compromisos como tareas.
                if can_upload
                    && let Some(doc) = iuredesk_engine::iure::commitments_ref_in(&edit.body)
                    && icons::icon_button(ui, Icon::Check, pick("Commitments to tasks", "Compromisos a tareas"), true)
                        .clicked()
                {
                    commitments = Some(doc);
                }
                // La minuta de una transcripción con el motor de Iurefficient.
                // Con su nombre (antes era solo un icono y no se veía).
                if let Some(src) = minutes_from {
                    use iuredesk_engine::iure::DocKind;
                    // Lo que ya se está redactando: cómo va, y dejar de esperar.
                    for kind in [DocKind::Summary, DocKind::Minutes] {
                        if let Some(st) = app.session.iure_doc_state(src, kind)
                            && doc_progress(ui, kind, st)
                        {
                            stop_waiting = Some((src, kind));
                        }
                    }
                    let free = |k| app.session.iure_doc_state(src, k).is_none();
                    let next = [DocKind::Minutes, DocKind::Summary].into_iter().find(|k| free(*k));
                    if let Some(kind) = next.filter(|_| can_upload)
                        && ui
                            .button(pick("Minutes or summary", "Minuta o resumen"))
                            .on_hover_text(pick(
                                "Iurefficient writes the minutes or a summary of this meeting from its transcript, in the project you choose.",
                                "Iurefficient redacta la minuta o un resumen de esta reunión con su transcripción, en el proyecto que elijas.",
                            ))
                            .clicked()
                    {
                        minutes = Some((src, kind));
                    }
                }
                // S1.12: escribir aquí (Markdown con estilo) o ver la nota.
                let toggle = if editing { pick("View", "Ver") } else { pick("Edit here", "Editar aquí") };
                if ui
                    .button(toggle)
                    .on_hover_text(pick(
                        "Write the note here as Markdown with live styling (Ctrl+Shift+E)",
                        "Escribe la nota aquí en Markdown con estilo al teclear (Ctrl+Mayús+E)",
                    ))
                    .clicked()
                {
                    act = Some("notes.toggle_edit");
                }
                let r = iurefficient_ui::primary_button(ui, pick("Edit in IureEditor", "Editar en IureEditor"))
                    .on_hover_text(pick(
                        "Opens the note's Markdown file in IureEditor. What you save there comes back here.",
                        "Abre el archivo Markdown de la nota en IureEditor. Lo que guardes allá vuelve aquí.",
                    ));
                if r.clicked() {
                    act = Some("notes.open_editor");
                }
            });
        });
        // UX-6: dónde vive la nota.
        // (texto, ruta completa para la ayuda, ¿problema?)
        let where_ = match (&notes_dir, &file_name, &dir_problem) {
            (Some(_), _, Some(p)) => Some((
                format!(
                    "{} ({p})",
                    pick(
                        "Notes folder not available; the note is safe here",
                        "La carpeta de notas no está disponible; la nota está a salvo aquí"
                    )
                ),
                String::new(),
                true,
            )),
            (Some(d), Some(f), None) => {
                let folder = d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                Some((format!("{} {folder}/{f}", pick("File:", "Archivo:")), d.join(f).display().to_string(), false))
            }
            _ => None,
        };
        if let Some((text, full, bad)) = where_ {
            let r = ui.label(
                RichText::new(text)
                    .color(if bad { c.danger } else { c.text_muted })
                    .size(theme::density(ui.ctx()).small_size()),
            );
            if !full.is_empty() {
                r.on_hover_text(full);
            }
        }
        ui.add_space(6.0);
        hairline(ui);
        ui.add_space(8.0);
        let shown_title = if edit.title.trim().is_empty() {
            pick("Untitled note", "Nota sin título").to_string()
        } else {
            edit.title.clone()
        };
        if editing {
            // UX-36: al editar aquí, el título también se escribe (antes era solo un rótulo y no
            // había forma de cambiarlo). Se guarda con el texto; el archivo sigue al título.
            let r = ui.add(
                egui::TextEdit::singleline(&mut edit.title)
                    .id(egui::Id::unique(("note-title", edit.id)))
                    .font(theme::bold_font(ui.ctx(), 24.0))
                    .text_color(c.text)
                    .hint_text(pick("Untitled note", "Nota sin título"))
                    .char_limit(NOTE_TITLE_CHARS)
                    .frame(egui::Frame::NONE)
                    .desired_width(f32::INFINITY),
            );
            crate::widgets::text_label(&r, pick("Note title", "Título de la nota"));
            if r.changed() {
                // Un título es una línea: lo pegado con saltos queda en una.
                if edit.title.contains(['\n', '\r']) {
                    edit.title = edit.title.replace(['\n', '\r'], " ");
                }
                edit.dirty_at = Some(ui.input(|i| i.time));
            }
            // Intro en el título pasa al texto.
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                let body_id = egui::Id::unique(("note-editor", edit.id));
                ui.memory_mut(|m| m.request_focus(body_id));
            }
        } else {
            let t = ui.label(RichText::new(&shown_title).font(theme::bold_font(ui.ctx(), 24.0)).color(c.text));
            crate::widgets::named(&t, egui::Role::Label, &shown_title);
        }
        ui.add_space(8.0);
        if editing {
            // S1.12: el editor; se guarda solo al dejar de teclear. Con ancho, a su lado la vista de
            // lo guardado (diagramas, mapas, tablas), que se pone al día al guardar.
            let now_t = ui.input(|i| i.time);
            let id = edit.id;
            let mut body = edit.body.clone();
            let mut changed = false;
            // Por bloques (con su propio desplazamiento): teclear en una nota larga rehace solo el
            // bloque editado.
            // Los diagramas (Mermaid y mapas mentales, con el motor de la vista) y las imágenes de la
            // carpeta de notas (como en la vista previa) se dibujan en su lugar.
            let mindmap_layout = crate::note_preview::layout_of(app.session.prefs.mindmap_layout);
            let notes_dir = app.session.note_dir_of(id); // UX-30: su carpeta (y su `img/`)
            let speller = speller(app);
            // `[[`: las demás notas por su título (y sus títulos internos).
            let index: std::sync::Arc<dyn iure_doc_ui::NoteIndex> =
                std::sync::Arc::new(crate::note_diagrams::NotesIndex(
                    app.session
                        .notes()
                        .iter()
                        .filter(|n| n.id != id)
                        .map(|n| (iuredesk_engine::session::note_title(n), n.body.clone()))
                        .collect(),
                ));
            let mut clicked_link: Option<String> = None;
            let mut editor = |ui: &mut egui::Ui, body: &mut String| {
                let diagrams: std::sync::Arc<dyn iure_doc_ui::DiagramRenderer> =
                    std::sync::Arc::new(iure_doc_ui::Renderers(vec![
                        std::sync::Arc::new(crate::note_diagrams::NoteDiagrams::new(ui, mindmap_layout)),
                        // Fórmulas en bloque (`$$…$$`), con Typst.
                        std::sync::Arc::new(crate::note_diagrams::NoteFormulas::new(ui, false)),
                        std::sync::Arc::new(iure_doc_ui::LocalImages::new(notes_dir.clone())),
                    ]));
                let note_images: std::sync::Arc<dyn iure_doc_ui::ImageStore> =
                    std::sync::Arc::new(iure_doc_ui::FolderImages::new(notes_dir.clone(), "img"));
                // Ctrl+V con una imagen sola en el portapapeles (egui la manda aparte).
                let editor_id = egui::Id::unique(("note-editor", id));
                if let Some(e) = crate::compose_images::route_pasted_images(ui, editor_id, body, note_images.as_ref()) {
                    app.notice(iuredesk_engine::Notice::error(iuredesk_engine::Text::new(e.clone(), e)));
                }
                // Pegar de la web, Word o Google Docs pega su Markdown (el HTML del portapapeles).
                let hooks = iure_doc_ui::Hooks {
                    diagrams: Some(diagrams),
                    paste: Some(std::sync::Arc::new(iure_doc_ui::SystemClipboard)),
                    // Subraya lo mal escrito; clic derecho: sugerencias, agregar, ignorar.
                    spell: speller.clone(),
                    // Imágenes pegadas o soltadas: en `img/` de la carpeta de la nota (donde la vista
                    // previa las busca).
                    images: Some(note_images.clone()),
                    // `[[` enlaza otras notas; Ctrl+clic las abre.
                    notes: Some(index.clone()),
                    // Fórmulas en línea (`$…$`).
                    math: Some(std::sync::Arc::new(crate::note_diagrams::NoteFormulas::new(ui, true))),
                    ..Default::default()
                };
                let out = iure_doc_ui::show_blocks_hooks(
                    ui,
                    egui::Id::unique(("note-editor", id)),
                    body,
                    pick("Write here… (# title, - list, **bold**)", "Escribe aquí… (# título, - lista, **negrita**)"),
                    hooks,
                );
                crate::widgets::named(
                    &out.response,
                    egui::Role::MultilineTextInput,
                    pick("Note text", "Texto de la nota"),
                );
                changed |= out.changed;
                if out.link.is_some() {
                    clicked_link = out.link;
                }
            };
            // La barra de formato de la suite (la de IureEditor 2.0, el correo y las tareas de
            // IureProject): cada botón actúa sobre la selección del editor.
            let mut bar_changed = false;
            ui.horizontal_wrapped(|ui| {
                use iure_doc_ui::toolbar::{self, Pressed, Tool};
                ui.spacing_mut().item_spacing.x = 1.0;
                const NOTES: &[Tool] = &[
                    Tool::Undo,
                    Tool::Redo,
                    Tool::Separator,
                    Tool::Headings,
                    Tool::Separator,
                    Tool::Bold,
                    Tool::Italic,
                    Tool::Strike,
                    Tool::Code,
                    Tool::TextColor,
                    Tool::Highlight,
                    Tool::Separator,
                    Tool::Bullet,
                    Tool::Ordered,
                    Tool::Task,
                    Tool::Quote,
                    Tool::Separator,
                    Tool::Link,
                    Tool::Table,
                    Tool::Diagram,
                ];
                if let Some(Pressed::Edit(e)) = toolbar::tools(ui, NOTES) {
                    let ctx = ui.ctx().clone();
                    let eid = egui::Id::unique(("note-editor", id));
                    if iure_doc_ui::apply_external(&ctx, eid, &mut body, e) {
                        bar_changed = true;
                        ui.memory_mut(|m| m.request_focus(eid));
                    }
                }
            });
            ui.add_space(4.0);
            // El editor ya muestra el formato al escribir (como IureEditor 2.0): sin vista previa al
            // lado.
            editor(ui, &mut body);
            changed |= bar_changed;
            if let Some(l) = clicked_link {
                follow_note_link(app, ui.ctx(), &l);
            }
            if let Some(e) = app.pim.note_edit.as_mut().filter(|e| e.id == id) {
                if changed {
                    e.body = body;
                    e.dirty_at = Some(now_t);
                }
                if let Some(t) = e.dirty_at {
                    if now_t - t >= NOTE_SAVE_DELAY {
                        save_now = true;
                    } else {
                        ui.ctx()
                            .request_repaint_after(std::time::Duration::from_secs_f64(NOTE_SAVE_DELAY - (now_t - t)));
                    }
                }
            }
        } else if edit.body.trim().is_empty() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(pick(
                        "This note is empty. Write it in IureEditor: what you save there shows up here.",
                        "Esta nota está vacía. Escríbela en IureEditor: lo que guardes allá aparece aquí.",
                    ))
                    .color(c.text_muted),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button(pick("Write here", "Escribir aquí")).clicked() {
                        act = Some("notes.toggle_edit");
                    }
                    if ui.button(pick("Write in IureEditor", "Escribir en IureEditor")).clicked() {
                        act = Some("notes.open_editor");
                    }
                });
            });
        } else {
            // «Ver»: el mismo editor, solo para leer (se ve igual que al editar: misma letra, mismos
            // saltos de línea, diagramas y fórmulas). Marcar una tarea sí se guarda; Ctrl+clic en un
            // enlace lo abre.
            let id = edit.id;
            let mut body = edit.body.clone();
            // S1.17: la barra de la grabación que suena, si es la de esta nota.
            app.pim.transcript_player.bar(ui, id);
            let notes_dir = app.session.note_dir_of(id);
            let mindmap_layout = crate::note_preview::layout_of(app.session.prefs.mindmap_layout);
            let diagrams: std::sync::Arc<dyn iure_doc_ui::DiagramRenderer> =
                std::sync::Arc::new(iure_doc_ui::Renderers(vec![
                    std::sync::Arc::new(crate::note_diagrams::NoteDiagrams::new(ui, mindmap_layout)),
                    std::sync::Arc::new(crate::note_diagrams::NoteFormulas::new(ui, false)),
                    std::sync::Arc::new(iure_doc_ui::LocalImages::new(notes_dir)),
                ]));
            let hooks = iure_doc_ui::Hooks {
                diagrams: Some(diagrams),
                math: Some(std::sync::Arc::new(crate::note_diagrams::NoteFormulas::new(ui, true))),
                read_only: true,
                ..Default::default()
            };
            let out = iure_doc_ui::show_blocks_hooks(ui, egui::Id::unique(("note-view", id)), &mut body, "", hooks);
            crate::widgets::named(&out.response, egui::Role::Document, pick("Note", "Nota"));
            if let Some(l) = out.link {
                follow_note_link(app, ui.ctx(), &l);
            }
            if out.changed
                && let Some(e) = app.pim.note_edit.as_mut().filter(|e| e.id == id)
            {
                e.body = body;
                e.dirty_at = Some(ui.input(|i| i.time));
                save_now = true;
            }
        }
        if let Some(id) = app.pim.note_edit.as_ref().map(|e| e.id) {
            crate::diagram_ui::show(app, ui, id);
        }
        if save_now {
            flush_note(app);
        }
        if let Some(id) = act {
            flush_note(app);
            app.run(&ctx, id);
        }
    });
    if let Some(note) = upload {
        flush_note(app);
        app.iure.dialog = Some(crate::iure::Dialog::Note { note, query: String::new(), picked: None });
    }
    if let Some((doc, instance)) = commitments {
        flush_note(app);
        crate::iure::open_commitments(app, &doc, instance.as_deref());
    }
    if let Some((note, kind)) = minutes {
        flush_note(app);
        app.iure.dialog =
            Some(crate::iure::Dialog::Minutes { note, kind, query: String::new(), picked: None, instance: None });
    }
    if let Some((note, kind)) = stop_waiting {
        app.session.iure_cancel_document(note, kind);
    }
}

/// UX-41: cómo va la minuta o el resumen que redacta Iurefficient. `true` = dejar de esperar.
fn doc_progress(ui: &mut Ui, kind: iuredesk_engine::iure::DocKind, state: iuredesk_engine::DocState) -> bool {
    use iuredesk_engine::DocState;
    use iuredesk_engine::iure::DocKind;
    let c = theme::colors(ui);
    let name = match kind {
        DocKind::Minutes => pick("Minutes", "Minuta"),
        DocKind::Summary => pick("Summary", "Resumen"),
    };
    let (text, more) = match state {
        DocState::Writing(Some((at, of))) => (
            format!("{name}: {} {at} {} {of}", pick("section", "sección"), pick("of", "de")),
            pick(
                "Iurefficient is writing it. You can close IureDesk: it continues when you open it again.",
                "Iurefficient lo está redactando. Puedes cerrar IureDesk: sigue al volver a abrirlo.",
            ),
        ),
        DocState::Writing(None) => (
            format!("{name}: {}", pick("writing…", "redactando…")),
            pick(
                "Iurefficient is writing it. You can close IureDesk: it continues when you open it again.",
                "Iurefficient lo está redactando. Puedes cerrar IureDesk: sigue al volver a abrirlo.",
            ),
        ),
        DocState::Waiting => (
            format!("{name}: {}", pick("on hold", "en espera")),
            pick(
                "It continues on its own when the connection with Iurefficient is back.",
                "Sigue solo cuando vuelva la conexión con Iurefficient.",
            ),
        ),
    };
    let stop =
        icons::icon_button(ui, Icon::Close, &format!("{}: {name}", pick("Stop waiting", "Dejar de esperar")), true)
            .clicked();
    ui.label(RichText::new(text).color(c.text_muted).size(theme::density(ui.ctx()).small_size())).on_hover_text(more);
    if matches!(state, DocState::Writing(_)) {
        ui.add(egui::Spinner::new().size(12.0));
    }
    stop
}

// ---------------------------------------------------------------------------------------------
// P.3: notas de las cuentas de correo (Apple Notas en iCloud), solo lectura

/// Una fila por cuenta con carpeta de notas, debajo de las carpetas propias.
fn mail_notes_rows(app: &mut DeskApp, ui: &mut Ui) {
    let folders = app.session.mail_notes_folders();
    if folders.is_empty() {
        return;
    }
    let c = theme::colors(ui);
    for f in folders {
        let name = format!("{} · {}", f.account_name, pick("Notes", "Notas"));
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(rect, 8.0, c.hover);
        }
        let icon = Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), vec2(16.0, 16.0));
        icons::paint(ui.painter(), icon, Icon::Cloud, c.text_muted, c.text_muted);
        let g =
            iurefficient_ui::widgets::text::elided(ui, &name, theme::body_font(ui.ctx()), c.text, rect.width() - 80.0);
        ui.painter().galley(pos2(rect.left() + 36.0, rect.center().y - g.size().y / 2.0), g, c.text);
        ui.painter().text(
            pos2(rect.right() - 10.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            f.count.to_string(),
            theme::small_font(ui.ctx()),
            c.text_muted,
        );
        iurefficient_ui::a11y::button(&resp, &name);
        let resp = resp.on_hover_text(pick(
            "Notes kept in this mail account (Apple Notes). Read only here; copy one to edit it.",
            "Notas guardadas en esta cuenta de correo (Apple Notas). Aquí solo se leen; copia una para editarla.",
        ));
        if resp.clicked() {
            flush_note(app);
            app.pim.mail_notes = Some(f.folder);
            app.pim.mail_note = None;
        }
    }
    ui.add_space(6.0);
    hairline(ui);
    ui.add_space(6.0);
}

/// La carpeta de notas de una cuenta: la lista a la izquierda y la nota elegida, para leer.
fn mail_notes_view(app: &mut DeskApp, ui: &mut Ui, folder: iuredesk_model::FolderId) {
    let Some(place) = app.session.mail_notes_folders().into_iter().find(|f| f.folder == folder) else {
        // La cuenta o la carpeta ya no está: de vuelta a las notas propias.
        app.pim.mail_notes = None;
        app.pim.mail_note = None;
        return;
    };
    let query = app.pim.note_search.clone();
    let notes: Vec<iuredesk_engine::session::MailNote> = app
        .session
        .mail_notes(folder)
        .into_iter()
        .filter(|n| {
            let probe = iuredesk_model::Note { title: n.title.clone(), body: n.preview.clone(), ..Default::default() };
            iuredesk_engine::session::note_matches(&probe, &query)
        })
        .collect();
    let zone = app.session.zone();
    let now = app.session.now();
    let focus = app.pim.mail_note.filter(|id| notes.iter().any(|n| n.id == *id)).or(notes.first().map(|n| n.id));
    app.pim.mail_note = focus;
    let title = format!("{} · {}", place.account_name, pick("Notes", "Notas"));
    let mut back = false;
    let tint = app.session.prefs.sidebar_color;
    crate::widgets::side_left(ui, "notes-list", PaneKind::Sidebar, 300.0, 220.0..=460.0, tint, |ui| {
        let c = theme::colors(ui);
        ui.add_space(4.0);
        if ui
            .add(
                egui::Button::new(RichText::new(format!("‹ {}", pick("My notes", "Mis notas"))).color(c.accent))
                    .frame(false),
            )
            .clicked()
        {
            back = true;
        }
        ui.horizontal(|ui| pane_title(ui, &title, &place.count.to_string()));
        ui.add_space(6.0);
        let r = ui.add(
            egui::TextEdit::singleline(&mut app.pim.note_search)
                .hint_text(pick("Search notes", "Buscar en las notas"))
                .desired_width(f32::INFINITY),
        );
        crate::widgets::text_label(&r, pick("Search notes", "Buscar en las notas"));
        ui.add_space(8.0);
        if notes.is_empty() {
            let (t, b) = if query.trim().is_empty() {
                (
                    pick("No notes in this account", "Esta cuenta no tiene notas"),
                    pick(
                        "Notes appear here after the account syncs.",
                        "Las notas aparecen aquí cuando la cuenta se sincroniza.",
                    ),
                )
            } else {
                (pick("Nothing found", "Sin resultados"), pick("Try other words.", "Prueba con otras palabras."))
            };
            EmptyState::new(Icon::Notes, t).body(b).show(ui);
            return;
        }
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for n in &notes {
                let selected = focus == Some(n.id);
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 64.0), Sense::click());
                if selected {
                    ui.painter().rect_filled(rect, 8.0, c.selection);
                } else if resp.hovered() {
                    ui.painter().rect_filled(rect, 8.0, c.hover);
                }
                let inner = rect.shrink2(vec2(10.0, 8.0));
                let date = iuredesk_engine::time::list_date(n.updated, now, zone);
                let gd = ui.painter().layout_no_wrap(date, theme::small_font(ui.ctx()), c.text_muted);
                let dw = gd.size().x;
                ui.painter().galley(pos2(inner.right() - dw, inner.top() + 1.0), gd, c.text_muted);
                let font = theme::bold_font(ui.ctx(), theme::density(ui.ctx()).body_size());
                let gt = iurefficient_ui::widgets::text::elided(ui, &n.title, font, c.text, inner.width() - dw - 8.0);
                ui.painter().galley(inner.min, gt, c.text);
                let gs = iurefficient_ui::widgets::text::elided(
                    ui,
                    &n.preview,
                    theme::body_font(ui.ctx()),
                    c.text_muted,
                    inner.width(),
                );
                ui.painter().galley(pos2(inner.left(), inner.top() + 24.0), gs, c.text_muted);
                iurefficient_ui::a11y::toggle(&resp, &n.title, selected);
                if resp.clicked() {
                    app.pim.mail_note = Some(n.id);
                }
            }
        });
    });
    if back {
        app.pim.mail_notes = None;
        app.pim.mail_note = None;
        return;
    }
    let mut copy = None;
    split::center(ui, PaneKind::Detail, |ui| {
        let c = theme::colors(ui);
        let Some(note) = focus.and_then(|id| notes.iter().find(|n| n.id == id)) else {
            EmptyState::new(Icon::Notes, pick("Select a note", "Selecciona una nota")).show(ui);
            return;
        };
        ui.set_max_width(ui.available_width().min(820.0));
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let state = format!(
                "{} · {}",
                pick("Read only", "Solo lectura"),
                iuredesk_engine::time::list_date(note.updated, now, zone)
            );
            ui.label(RichText::new(state).color(c.text_muted).size(theme::density(ui.ctx()).small_size()));
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                let r = iurefficient_ui::primary_button(ui, pick("Copy to my notes", "Copiar a mis notas"))
                    .on_hover_text(pick(
                        "Makes an editable copy in your notes. The original stays in the account.",
                        "Crea una copia editable en tus notas. La original se queda en la cuenta.",
                    ));
                if r.clicked() {
                    copy = Some(note.id);
                }
            });
        });
        ui.add_space(4.0);
        match app.session.mail_note_body(note.id) {
            Some(md) => {
                // Como en las notas propias: el título es el encabezado del documento.
                let mut body = format!("# {}\n\n{md}", note.title);
                let hooks = iure_doc_ui::Hooks { read_only: true, ..Default::default() };
                // Del ancho de lectura de una nota, pegado a la izquierda como el título.
                let size = vec2(ui.available_width().min(820.0), ui.available_height());
                ui.allocate_ui_with_layout(size, egui::Layout::top_down(Align::Min), |ui| {
                    let id = egui::Id::unique(("mail-note-view", note.id));
                    let out = iure_doc_ui::show_blocks_hooks(ui, id, &mut body, "", hooks);
                    crate::widgets::named(&out.response, egui::Role::Document, pick("Note", "Nota"));
                    if let Some(l) = out.link
                        && ["https://", "http://", "mailto:"].iter().any(|p| l.to_ascii_lowercase().starts_with(p))
                    {
                        crate::links::open(app, &l);
                    }
                });
            }
            None => {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
                crate::today::muted(ui, pick("Downloading the note…", "Descargando la nota…"));
            }
        }
    });
    if let Some(id) = copy {
        match app.session.copy_mail_note(id) {
            Ok(iuredesk_engine::Outcome::Notice(n)) => {
                let done = n.undo;
                app.notice(n);
                // Copiada: se abre la copia en las notas propias (el motor ya la enfocó).
                if done {
                    app.pim.mail_notes = None;
                    app.pim.mail_note = None;
                    app.pim.note_edit = None;
                    app.session.set_notes_folder_view("");
                }
            }
            Ok(_) => {}
            Err(e) => app.notice(iuredesk_engine::Notice::error(e.text())),
        }
    }
}

/// UX-12: «Nueva nota» desde la interfaz: se crea con un título (para que tenga su archivo) y se
/// abre en IureEditor, donde se escribe. Con deshacer (el de la creación).
/// Ctrl+clic en un enlace de una nota: `[[Título]]` abre esa nota (si no existe, la crea con ese
/// título); una dirección web, el navegador.
pub(crate) fn follow_note_link(app: &mut DeskApp, ctx: &egui::Context, link: &str) {
    let Some(inner) = link.strip_prefix("[[").and_then(|l| l.strip_suffix("]]")) else {
        let lower = link.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:") {
            crate::links::open(app, link);
        } else if lower.starts_with("iuretranscribe:") {
            // UX-31: la grabación de una reunión, en IureTranscribe.
            app.suite.hub.run(iuredesk_engine::suite::SuiteAction::OpenTranscribeLink(link.to_string()));
        } else if let Some(secs) = iuredesk_engine::transcript::play_secs(link) {
            // S1.17: la hora de una frase de la transcripción: la grabación desde ahí.
            if let Some(e) = app.pim.note_edit.as_ref() {
                let (id, body) = (e.id, e.body.clone());
                if let Some(n) = app.pim.transcript_player.play_at(id, &body, secs) {
                    app.notice(n);
                }
            }
        } else if let Some((doc, instance)) = iuredesk_engine::iure::commitments_ref(link) {
            // La minuta de Iurefficient: sus compromisos como tareas (en su instancia).
            crate::iure::open_commitments(app, &doc, instance.as_deref());
        } else if lower.starts_with("iuredesk:") {
            // UX-31: la cita de la reunión (`iuredesk://event/<UID>`) y demás enlaces propios.
            crate::opened::handle(app, ctx, &[link.to_string()]);
        }
        return;
    };
    let title = inner.split('#').next().unwrap_or(inner).trim().to_string();
    if title.is_empty() {
        return;
    }
    flush_note(app);
    let want = title.to_lowercase();
    let found = app
        .session
        .notes()
        .into_iter()
        .find(|n| iuredesk_engine::session::note_title(n).trim().to_lowercase() == want)
        .map(|n| n.id);
    let id = match found {
        Some(id) => id,
        None => {
            if let Err(e) = app.session.run("notes.new") {
                app.notice(iuredesk_engine::Notice::error(e.text()));
                return;
            }
            let Some(id) = app.session.note_focus() else { return };
            if let Err(e) = app.session.save_note(id, &title, "") {
                app.notice(iuredesk_engine::Notice::error(e.text()));
                return;
            }
            id
        }
    };
    // Que se vea en la lista aunque hubiera una búsqueda.
    app.pim.note_search.clear();
    app.session.set_note_focus(Some(id));
    app.pim.note_edit = app.session.notes().into_iter().find(|n| n.id == id).as_ref().map(NoteEdit::of);
}

pub(crate) fn new_note_in_editor(app: &mut DeskApp, ctx: &egui::Context) {
    flush_note(app);
    match app.session.run("notes.new") {
        Ok(out) => app.outcome(ctx, out),
        Err(e) => {
            app.notice(iuredesk_engine::Notice::error(e.text()));
            return;
        }
    }
    let Some(id) = app.session.note_focus() else { return };
    let title = format!(
        "{} {}",
        pick("Note", "Nota"),
        iuredesk_engine::time::list_date(app.session.now(), app.session.now(), app.session.zone())
    );
    if let Err(e) = app.session.save_note(id, &title, "") {
        app.notice(iuredesk_engine::Notice::error(e.text()));
        return;
    }
    app.pim.note_edit = app.session.notes().into_iter().find(|n| n.id == id).as_ref().map(NoteEdit::of);
    open_note_in_editor(app);
}

// ---------------------------------------------------------------------------------------------
// Tareas

/// Qué se hizo sobre una fila de tarea.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowAct {
    Toggle,
    Delete,
    Select,
    /// UX-6: abrir el editor (doble clic, Intro, «Editar…»).
    Edit,
    /// UX-6: cambiar el nombre en la lista (F2).
    Rename,
    /// S1.35: abrir en Iurefficient / en el plan de IureProject.
    OpenIure,
    OpenProject,
}

pub fn tasks(app: &mut DeskApp, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let lists = app.session.task_lists();
    let selected = app.pim.task_list.or(lists.first().map(|l| l.id));
    let tint = app.session.prefs.sidebar_color;
    crate::widgets::side_left(ui, "task-lists", PaneKind::Sidebar, 244.0, 190.0..=360.0, tint, |ui| {
        ui.add_space(6.0);
        section_label(ui, pick("Lists", "Listas"));
        ui.add_space(2.0);
        ui.spacing_mut().item_spacing.y = 1.0;
        for l in &lists {
            let open = app.session.tasks(l.id).iter().filter(|t| !t.is_done()).count();
            let r =
                sidebar_item(ui, Some(Icon::Tasks), &l.name, u32::try_from(open).unwrap_or(0), selected == Some(l.id));
            if r.clicked() {
                app.pim.task_list = Some(l.id);
            }
            // F7.1: de qué cuenta es (Google Tasks, To Do, CalDAV, Iurefficient).
            if let Some(b) = app.session.task_list_badge(l.id) {
                r.on_hover_text(&b);
                ui.horizontal(|ui| {
                    ui.add_space(34.0);
                    let c = theme::colors(ui);
                    ui.label(RichText::new(b).color(c.text_muted).size(theme::density(ui.ctx()).small_size()));
                });
            }
        }
    });
    split::center(ui, PaneKind::Detail, |ui| {
        let c = theme::colors(ui);
        // S1.34: Lista · Tablero · Por caso (comandos `tasks.view.*`, Ctrl+Mayús+1/2/3).
        let view = app.session.task_view();
        if view == TaskView::ByCase {
            view_header(
                app,
                ui,
                &ctx,
                &by_case_label(app),
                pick("pending tasks of all lists", "tareas pendientes de todas las listas"),
            );
            ui.add_space(8.0);
            let acts = crate::task_board::by_case(app, ui);
            apply_board_acts(app, &ctx, &lists, acts);
            return;
        }
        let Some(list_id) = selected else {
            EmptyState::new(Icon::Tasks, pick("No task lists", "No hay listas de tareas"))
                .body(pick("Tasks from your accounts will appear here.", "Las tareas de tus cuentas aparecerán aquí."))
                .show(ui);
            return;
        };
        let name = lists.iter().find(|l| l.id == list_id).map(|l| l.name.clone()).unwrap_or_default();
        let all = app.session.tasks(list_id);
        let (done, open): (Vec<Task>, Vec<Task>) = all.into_iter().partition(|t| t.is_done());
        view_header(app, ui, &ctx, &name, &format!("{} {}", open.len(), pick("pending", "pendientes")));
        if let Some(b) = app.session.task_list_badge(list_id) {
            badge(ui, &b, BadgeKind::Neutral);
        }
        ui.add_space(8.0);
        let mut acts: Vec<(iuredesk_model::TaskId, RowAct)> = Vec::new();
        let writable = app.session.iure_can_write() || !app.session.is_iure_task(list_id);
        // F7.1: alta rápida (Intro); se sube a la cuenta de la lista en segundo plano.
        if writable {
            ui.horizontal(|ui| {
                ui.set_max_width(760.0);
                let r = ui.add(
                    egui::TextEdit::singleline(&mut app.pim.new_task)
                        .hint_text(pick("Add a task and press Enter", "Agrega una tarea y pulsa Intro"))
                        .desired_width(f32::INFINITY),
                );
                crate::widgets::text_label(&r, pick("New task", "Tarea nueva"));
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    let text = std::mem::take(&mut app.pim.new_task);
                    match app.session.add_task(list_id, &text) {
                        Ok(out) => app.outcome(&ctx, out),
                        Err(e) => app.notice(iuredesk_engine::Notice::error(e.text())),
                    }
                    r.request_focus();
                }
            });
            ui.add_space(6.0);
        }
        // UX-6: teclado sobre la tarea elegida (sin un campo de texto con el foco).
        let sel = app.pim.task_sel.filter(|id| open.iter().chain(done.iter()).any(|t| t.id == *id));
        if let Some(id) = sel
            && !ctx.egui_wants_keyboard_input()
            && app.pim.task_editor.is_none()
            && app.pim.task_rename.is_none()
        {
            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                acts.push((id, RowAct::Edit));
            } else if writable && ui.input(|i| i.key_pressed(egui::Key::F2)) {
                acts.push((id, RowAct::Rename));
            }
        }
        if view == TaskView::Board {
            let in_progress = app.session.task_caps(list_id).in_progress;
            let all: Vec<Task> = open.into_iter().chain(done).collect();
            let mut board = crate::task_board::board(app, ui, all, writable, in_progress);
            board.extend(acts.into_iter().map(|(id, a)| crate::task_board::BoardAct::Row(id, a)));
            apply_board_acts(app, &ctx, &lists, board);
            return;
        }
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.set_max_width(760.0);
            if open.is_empty() {
                ui.add_space(20.0);
                EmptyState::new(Icon::Check, pick("All done", "Todo listo"))
                    .body(pick("Nothing pending in this list.", "No hay nada pendiente en esta lista."))
                    .show(ui);
            }
            for t in &open {
                if let Some(a) = task_row(app, ui, t, writable) {
                    acts.push((t.id, a));
                }
            }
            if !done.is_empty() {
                ui.add_space(10.0);
                let label = format!("{} ({})", pick("Completed", "Completadas"), done.len());
                let r = ui.add(egui::Button::new(RichText::new(label).color(c.text_muted)).frame(false));
                if r.clicked() {
                    app.pim.show_done = !app.pim.show_done;
                }
                if app.pim.show_done {
                    for t in &done {
                        if let Some(a) = task_row(app, ui, t, writable) {
                            acts.push((t.id, a));
                        }
                    }
                }
            }
        });
        let acts = acts.into_iter().map(|(id, a)| crate::task_board::BoardAct::Row(id, a)).collect();
        apply_board_acts(app, &ctx, &lists, acts);
    });
}

/// S1.34: la cabecera de las tareas con el selector de vista a la derecha.
fn view_header(app: &mut DeskApp, ui: &mut Ui, ctx: &egui::Context, title: &str, subtitle: &str) {
    ui.horizontal(|ui| {
        pane_title(ui, title, subtitle);
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            let view = app.session.task_view();
            let mut v = view;
            iurefficient_ui::segmented(ui, &mut v, &TaskView::ALL.map(|x| (x, x.label())));
            if v != view {
                app.run(ctx, &format!("tasks.view.{}", v.key()));
            }
        });
    });
}

/// Lo pedido en la lista, el tablero o la vista por caso.
fn apply_board_acts(
    app: &mut DeskApp,
    ctx: &egui::Context,
    lists: &[iuredesk_model::TaskList],
    acts: Vec<crate::task_board::BoardAct>,
) {
    use crate::task_board::BoardAct;
    for a in acts {
        match a {
            BoardAct::Status(id, s) => match app.session.set_task_status(id, s) {
                Ok(out) => app.outcome(ctx, out),
                Err(e) => app.notice(iuredesk_engine::Notice::error(e.text())),
            },
            BoardAct::OpenProject(file) => app.suite.hub.run(iuredesk_engine::suite::SuiteAction::OpenProject(file)),
            BoardAct::Row(id, a) => match a {
                RowAct::Toggle => match app.session.toggle_task(id, lists) {
                    Ok(out) => app.outcome(ctx, out),
                    Err(e) => app.notice(iuredesk_engine::Notice::error(e.text())),
                },
                RowAct::Delete => match app.session.delete_task(id) {
                    Ok(out) => app.outcome(ctx, out),
                    Err(e) => app.notice(iuredesk_engine::Notice::error(e.text())),
                },
                RowAct::Select => app.pim.task_sel = Some(id),
                RowAct::OpenIure => crate::task_board::open_origin(app, id, false),
                RowAct::OpenProject => crate::task_board::open_origin(app, id, true),
                RowAct::Edit => {
                    app.pim.task_sel = Some(id);
                    crate::task_editor::open(app, id);
                }
                RowAct::Rename => {
                    app.pim.task_sel = Some(id);
                    let title = app.session.task(id).map(|t| t.summary).unwrap_or_default();
                    app.pim.task_rename = Some(TaskRename { id, text: title, focused: false });
                }
            },
        }
    }
}

/// UX-6: título que se está cambiando en la lista (F2).
pub(crate) struct TaskRename {
    id: iuredesk_model::TaskId,
    text: String,
    focused: bool,
}

/// Una tarea con su casilla.
pub(crate) fn task_row(app: &mut DeskApp, ui: &mut Ui, t: &Task, writable: bool) -> Option<RowAct> {
    let c = theme::colors(ui);
    let zone = app.session.zone();
    let today = app.session.today();
    let d = theme::density(ui.ctx());
    let h = d.row_height().max(30.0) + 6.0;
    let (rect, row) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
    let mut act: Option<RowAct> = None;
    let selected = app.pim.task_sel == Some(t.id);
    // La fila (doble clic = editar) con su nombre; la casilla lleva el título solo.
    crate::widgets::named(&row, egui::Role::ListItem, &format!("{} {}", pick("Task", "Tarea"), t.summary));
    if selected {
        ui.painter().rect_filled(rect, 6.0, c.selection);
    } else if row.hovered() {
        ui.painter().rect_filled(rect, 6.0, c.hover);
    }
    egui::Popup::context_menu(&row).show(|ui| {
        if icons::menu_item(ui, Some(Icon::Rename), pick("Edit…", "Editar…")).clicked() {
            act = Some(RowAct::Edit);
            ui.close();
        }
        if let Some(a) = crate::task_board::origin_menu(app, ui, t) {
            act = Some(a);
        }
        if writable {
            if icons::menu_item(ui, None, pick("Rename (F2)", "Cambiar nombre (F2)")).clicked() {
                act = Some(RowAct::Rename);
                ui.close();
            }
            if icons::menu_item(ui, Some(Icon::Trash), pick("Delete task", "Eliminar tarea")).clicked() {
                act = Some(RowAct::Delete);
                ui.close();
            }
        }
    });
    let box_r = Rect::from_center_size(pos2(rect.left() + 14.0, rect.center().y), vec2(18.0, 18.0));
    let resp = ui.interact(box_r.expand(4.0), ui.scope_id().with(("task", t.id.get())), Sense::click());
    let done = t.is_done();
    let ring = if resp.hovered() { c.accent } else { c.text_muted };
    if done {
        ui.painter().circle_filled(box_r.center(), 9.0, c.accent);
        icons::paint(ui.painter(), box_r.shrink(3.0), Icon::Check, c.on_accent, c.on_accent);
    } else {
        ui.painter().circle_stroke(box_r.center(), 8.5, Stroke::new(1.5, ring));
    }
    iurefficient_ui::a11y::toggle(&resp, &t.summary, done);
    let x = box_r.right() + 12.0;
    let mut right = rect.right() - 8.0;
    if let Some(due) = &t.due {
        // P.13: la fecha de una tarea de día completo es la suya, no la de su medianoche UTC
        // pasada a la zona local (en México eso la corría un día atrás).
        let dd = iuredesk_engine::today::due_date(due, zone);
        let time = match due {
            iuredesk_model::EventTime::DateTime { utc, .. } => format!(" {}", zone.local(*utc).format("%H:%M")),
            iuredesk_model::EventTime::Date(_) => String::new(),
        };
        let (txt, col) = if done {
            (dd.format("%d/%m").to_string(), c.text_muted)
        } else if t.is_overdue(app.session.now(), today) {
            (format!("{} · {}", pick("Overdue", "Vencida"), dd.format("%d/%m")), c.danger)
        } else if dd == today {
            (format!("{}{time}", pick("Today", "Hoy")), c.accent)
        } else if Some(dd) == today.succ_opt() {
            (format!("{}{time}", pick("Tomorrow", "Mañana")), c.text_muted)
        } else {
            (format!("{} {}{time}", iuredesk_engine::time::weekday_short(dd), dd.format("%d/%m")), c.text_muted)
        };
        let g = ui.painter().layout_no_wrap(txt, theme::small_font(ui.ctx()), col);
        let w = g.size().x;
        ui.painter().galley(pos2(right - w, rect.center().y - g.size().y / 2.0), g, col);
        right -= w + 14.0;
    }
    if !t.rrule.is_empty() {
        let fr = Rect::from_center_size(pos2(right - 7.0, rect.center().y), vec2(14.0, 14.0));
        icons::paint(ui.painter(), fr, Icon::Sync, c.text_muted, c.text_muted);
        right -= 22.0;
    }
    if !done && (1..=4).contains(&t.priority) {
        let fr = Rect::from_center_size(pos2(right - 7.0, rect.center().y), vec2(14.0, 14.0));
        icons::paint(ui.painter(), fr, Icon::Flag, c.danger, c.danger);
        right -= 22.0;
    }
    let renaming = app.pim.task_rename.as_ref().is_some_and(|r| r.id == t.id);
    if renaming {
        // F2: el título se cambia en su sitio; Intro guarda, Esc deshace.
        let r_rect = Rect::from_min_max(pos2(x, rect.top() + 4.0), pos2(right.max(x + 80.0), rect.bottom() - 4.0));
        let mut save: Option<bool> = None;
        if let Some(rn) = app.pim.task_rename.as_mut() {
            let r = ui.put(r_rect, egui::TextEdit::singleline(&mut rn.text).desired_width(r_rect.width()));
            crate::widgets::text_label(&r, pick("Task title", "Título de la tarea"));
            if !rn.focused {
                rn.focused = true;
                r.request_focus();
            }
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                save = Some(false);
            } else if r.lost_focus() {
                save = Some(true);
            }
        }
        if let Some(keep) = save
            && let Some(rn) = app.pim.task_rename.take()
            && keep
            && rn.text.trim() != t.summary
        {
            let ctx = ui.ctx().clone();
            match app.session.rename_task(rn.id, &rn.text) {
                Ok(out) => app.outcome(&ctx, out),
                Err(e) => app.notice(iuredesk_engine::Notice::error(e.text())),
            }
        }
    } else {
        let font = theme::body_font(ui.ctx());
        let ink = if done { c.text_muted } else { c.text };
        let g = iurefficient_ui::widgets::text::elided(ui, &t.summary, font, ink, (right - x).max(0.0));
        let gy = rect.center().y - g.size().y / 2.0;
        let gw = g.size().x;
        ui.painter().galley(pos2(x, gy), g, ink);
        if done {
            ui.painter().hline(x..=(x + gw), rect.center().y, Stroke::new(1.0, c.text_muted));
        }
    }
    ui.painter().hline((rect.left() + 34.0)..=rect.right(), rect.bottom() - 0.5, Stroke::new(1.0, c.separator));
    if act.is_some() {
        return act;
    }
    if resp.clicked() {
        Some(RowAct::Toggle)
    } else if row.double_clicked() {
        Some(RowAct::Edit)
    } else if row.clicked() {
        Some(RowAct::Select)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------------------------
// Asistente

/// S1.12: diccionario personal del corrector (con `IUREDESK_DATA_DIR`, dentro de esa carpeta,
/// para no tocar la instalación normal).
/// S1.12: el corrector ortográfico de los editores, según Ajustes (apagado = `None`; con los
/// idiomas elegidos, que se cargan en otro hilo). Se comparte entre el redactor, las notas y los
/// eventos y se vuelve a crear si cambian los idiomas.
pub(crate) fn speller(app: &mut DeskApp) -> Option<std::sync::Arc<iure_doc_ui::Speller>> {
    if !app.session.prefs.spell_check {
        return None;
    }
    let langs = app.session.prefs.spell_languages.clone();
    if app.pim.speller.is_none() || app.pim.speller_langs != langs {
        let refs: Vec<&str> = langs.iter().map(String::as_str).collect();
        app.pim.speller =
            Some(iure_doc_ui::Speller::new(&refs, iure_doc_ui::spell::default_dirs(), personal_dictionary()));
        app.pim.speller_langs = langs;
    }
    app.pim.speller.clone()
}

/// S1.12: los diccionarios Hunspell que hay en el equipo, por idioma (`es` → `es_MX`, `es_ES`…).
pub(crate) fn installed_dictionaries() -> Vec<(String, Vec<String>)> {
    let mut by_lang: std::collections::BTreeMap<String, Vec<String>> = std::collections::BTreeMap::new();
    for dir in iure_doc_ui::spell::default_dirs() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten().take(2_000) {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(stem) = name.strip_suffix(".dic") else { continue };
            if !dir.join(format!("{stem}.aff")).is_file() || stem.len() > 32 {
                continue;
            }
            let lang = stem.split(['_', '-']).next().unwrap_or(stem).to_ascii_lowercase();
            let v = by_lang.entry(lang).or_default();
            if !v.iter().any(|x| x == stem) {
                v.push(stem.to_string());
            }
        }
    }
    by_lang.into_iter().take(100).collect()
}

pub(crate) fn personal_dictionary() -> Option<std::path::PathBuf> {
    match std::env::var_os("IUREDESK_DATA_DIR").filter(|v| !v.is_empty()) {
        Some(d) => Some(std::path::PathBuf::from(d).join("diccionario.txt")),
        None => iure_doc_ui::spell::personal_path("iuredesk"),
    }
}

/// UX-30: la ruta de la carpeta abierta («Notas › Reuniones») y sus subcarpetas, con cuántas notas
/// tiene cada una. Devuelve la carpeta a la que se entra.
fn folder_nav(app: &DeskApp, ui: &mut Ui, view: &str, folders: &[String]) -> Option<String> {
    let c = theme::colors(ui);
    let mut go = None;
    if !view.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let link = |ui: &mut Ui, text: &str| {
                ui.add(egui::Button::new(RichText::new(text).color(c.accent)).frame(false)).clicked()
            };
            if link(ui, pick("Notes", "Notas")) {
                go = Some(String::new());
            }
            let mut acc = String::new();
            let parts: Vec<&str> = view.split('/').collect();
            for (i, part) in parts.iter().enumerate() {
                acc = iuredesk_engine::notes_fs::in_folder(&acc, part);
                ui.label(RichText::new("›").color(c.text_muted));
                if i + 1 == parts.len() {
                    ui.label(RichText::new(*part).strong().color(c.text));
                } else if link(ui, part) {
                    go = Some(acc.clone());
                }
            }
        });
        ui.add_space(4.0);
    }
    let notes = app.session.notes();
    for f in folders.iter().filter(|f| iuredesk_engine::notes_fs::folder_of(f) == view) {
        let name = iuredesk_engine::notes_fs::base_name(f);
        let inside = f.clone() + "/";
        let count = notes
            .iter()
            .filter(|n| {
                let nf = app.session.note_folder(n);
                nf == *f || nf.starts_with(&inside)
            })
            .count();
        let h = 30.0;
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(rect, 8.0, c.hover);
        }
        let icon = egui::Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), vec2(16.0, 16.0));
        icons::paint(ui.painter(), icon, Icon::Folder, c.text_muted, c.text_muted);
        let font = theme::body_font(ui.ctx());
        let g = iurefficient_ui::widgets::text::elided(ui, name, font.clone(), c.text, rect.width() - 80.0);
        ui.painter().galley(pos2(rect.left() + 36.0, rect.center().y - g.size().y / 2.0), g, c.text);
        ui.painter().text(
            pos2(rect.right() - 10.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            count.to_string(),
            theme::small_font(ui.ctx()),
            c.text_muted,
        );
        iurefficient_ui::a11y::button(&resp, name);
        if resp.clicked() {
            go = Some(f.clone());
        }
    }
    if folders.iter().any(|f| iuredesk_engine::notes_fs::folder_of(f) == view) {
        ui.add_space(6.0);
    }
    go
}

/// UX-30: diálogo «Nueva carpeta» (dentro de la carpeta abierta).
fn new_folder_dialog(app: &mut DeskApp, ctx: &egui::Context, view: &str) {
    let Some(mut name) = app.pim.new_folder.take() else { return };
    let mut done = false;
    let mut cancel = false;
    let resp = egui::Modal::new(egui::Id::unique("notes-new-folder")).show(ctx, |ui| {
        ui.set_width(360.0);
        ui.heading(pick("New folder", "Nueva carpeta"));
        if !view.is_empty() {
            crate::today::muted(ui, &format!("{} {view}", pick("Inside", "Dentro de")));
        }
        ui.add_space(6.0);
        let r = ui.add(
            egui::TextEdit::singleline(&mut name)
                .hint_text(pick("Folder name", "Nombre de la carpeta"))
                .desired_width(f32::INFINITY),
        );
        crate::widgets::text_label(&r, pick("Folder name", "Nombre de la carpeta"));
        if !r.has_focus() && name.is_empty() {
            r.request_focus();
        }
        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            done = true;
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.add_enabled(!name.trim().is_empty(), egui::Button::new(pick("Create", "Crear"))).clicked() {
                done = true;
            }
            if ui.button(pick("Cancel", "Cancelar")).clicked() {
                cancel = true;
            }
        });
    });
    if resp.should_close() {
        cancel = true;
    }
    if done && !name.trim().is_empty() {
        if let Some(f) = app.session.create_note_folder(view, &name) {
            app.session.set_notes_folder_view(&f);
        }
    } else if !cancel {
        app.pim.new_folder = Some(name);
    }
}

/// UX-32: «Por proyecto» (o con el nombre que la instancia da a los casos).
pub(crate) fn by_case_label(app: &DeskApp) -> String {
    let one = app.session.case_terms().0.to_lowercase();
    format!("{} {one}", pick("By", "Por"))
}
