//! P.8: arrastrar correos de la lista a Calendario (cita), Tareas (tarea) o Notas (nota) del riel,
//! o a una carpeta del panel (mover). Lo que pasa al soltar lo hace el motor (`mail.to_event`,
//! `mail.to_task`, `mail.to_note`, `mail.move`); aquí solo el gesto.

use egui::{Context, Id, Order, Rect, RichText, Stroke, pos2, vec2};
use iuredesk_model::MessageId;
use iurefficient_ui::{pick, theme};

/// Lo que se arrastra: los correos (ya seleccionados en el motor).
#[derive(Clone, Debug)]
pub(crate) struct MailDrag {
    pub ids: Vec<MessageId>,
    /// Asunto del primero (para la etiqueta que sigue al puntero).
    pub subject: String,
}

/// Destinos del riel que aceptan correos, por id de módulo.
const RAIL_TARGETS: [&str; 3] = ["calendar", "tasks", "notes"];

fn hint_id() -> Id {
    Id::unique("mail-drag-hint")
}

/// ¿Se están arrastrando correos?
pub(crate) fn active(ctx: &Context) -> bool {
    egui::DragAndDrop::has_payload_of_type::<MailDrag>(ctx)
}

/// Lo que pasará al soltar aquí (lo dice la etiqueta que sigue al puntero).
pub(crate) fn set_hint(ctx: &Context, hint: &str) {
    ctx.data_mut(|d| d.insert_temp(hint_id(), hint.to_string()));
}

/// Etiqueta junto al puntero mientras se arrastra: cuántos correos y qué pasará al soltar.
pub(crate) fn chip(ctx: &Context) {
    let Some(p) = egui::DragAndDrop::payload::<MailDrag>(ctx) else { return };
    let Some(at) = ctx.pointer_latest_pos() else { return };
    let hint: Option<String> = ctx.data_mut(|d| d.remove_temp(hint_id()));
    let what = if p.ids.len() > 1 {
        format!("{} {}", p.ids.len(), pick("emails", "correos"))
    } else {
        p.subject.chars().take(60).collect()
    };
    egui::Area::new(Id::unique("mail-drag-chip"))
        .order(Order::Tooltip)
        .fixed_pos(at + vec2(14.0, 12.0))
        .interactable(false)
        .show(ctx, |ui| {
            let c = theme::colors(ui);
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_max_width(320.0);
                ui.label(RichText::new(what).color(c.text).strong());
                let hint = hint.unwrap_or_else(|| {
                    pick(
                        "Drop on Calendar, Tasks, Notes or a folder",
                        "Suelta en Calendario, Tareas, Notas o una carpeta",
                    )
                    .to_string()
                });
                ui.label(RichText::new(hint).color(c.text_muted));
            });
        });
    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
}

/// Destino en el riel: `items` son los ids de los módulos de arriba en su orden, `full` el
/// rectángulo del riel y `side` el lado de cada botón (la geometría de `nav_rail`: 6 px arriba y
/// 4 px entre botones). Resalta el destino y, si se soltaron los correos ahí, devuelve el comando.
pub(crate) fn target(ui: &egui::Ui, items: &[&str], full: Rect, side: f32) -> Option<&'static str> {
    let ctx = ui.ctx();
    if !active(ctx) {
        return None;
    }
    let p = ctx.pointer_latest_pos()?;
    let (id, r) = items.iter().enumerate().find_map(|(i, id)| {
        let top = full.top() + 6.0 + i as f32 * (side + 4.0);
        let r = Rect::from_min_size(pos2(full.center().x - side / 2.0, top), vec2(side, side));
        (RAIL_TARGETS.contains(id) && r.expand(2.0).contains(p)).then_some((*id, r))
    })?;
    let c = theme::colors(ui);
    ui.painter().rect_stroke(r, 8.0, Stroke::new(2.0, c.accent), egui::StrokeKind::Inside);
    let (cmd, hint) = match id {
        "calendar" => ("mail.to_event", pick("Create an appointment", "Crear una cita")),
        "tasks" => ("mail.to_task", pick("Create a task", "Crear una tarea")),
        _ => ("mail.to_note", pick("Create a note", "Crear una nota")),
    };
    set_hint(ctx, hint);
    (ctx.input(|i| i.pointer.any_released()) && egui::DragAndDrop::take_payload::<MailDrag>(ctx).is_some())
        .then_some(cmd)
}

/// Una carpeta del panel como destino: la resalta y dice si se soltaron correos en ella (quien
/// llama mueve, fuera del recorrido de las carpetas).
pub(crate) fn folder(ui: &egui::Ui, r: &egui::Response, name: &str) -> bool {
    if r.dnd_hover_payload::<MailDrag>().is_none() {
        return false;
    }
    let c = theme::colors(ui);
    ui.painter().rect_stroke(r.rect, 6.0, Stroke::new(2.0, c.accent), egui::StrokeKind::Inside);
    set_hint(ui.ctx(), &format!("{} «{name}»", pick("Move to", "Mover a")));
    r.dnd_release_payload::<MailDrag>().is_some()
}
