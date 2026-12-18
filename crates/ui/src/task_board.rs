//! S1.34: las tareas como tablero (columnas por estado; se arrastran entre ellas, con deshacer) y
//! agrupadas por su caso de Iurefficient (con el plan de IureProject de ese caso, si se sigue).
//!
//! El tablero muestra la lista elegida: «Por hacer», «En curso» y «Terminadas»; las canceladas van
//! plegadas debajo, como las terminadas en la lista. Con el teclado: Alt+← / Alt+→ mueve la tarea
//! elegida de columna; el menú contextual tiene «Mover a…».

use std::collections::HashMap;

use egui::{RichText, Sense, Ui, vec2};
use iuredesk_model::{Task, TaskId, TaskStatus};
use iurefficient_ui::{BadgeKind, EmptyState, Icon, badge, icons, pick, theme};

use crate::app::DeskApp;
use crate::pim::RowAct;

/// Lo que se pidió en el tablero.
pub(crate) enum BoardAct {
    Row(TaskId, RowAct),
    /// Pasar la tarea a otro estado (arrastrarla, «Mover a…», Alt+flecha).
    Status(TaskId, TaskStatus),
    OpenProject(std::path::PathBuf),
}

/// S1.35: dónde se puede abrir una tarea fuera de IureDesk: su página en Iurefficient y el plan de
/// IureProject de su caso (si se sigue), con su id en Iurefficient.
pub(crate) struct Origin {
    pub web: Option<String>,
    pub plan: Option<(std::path::PathBuf, String)>,
}

pub(crate) fn origin(app: &DeskApp, t: &Task) -> Origin {
    let web = app.session.iure_task_url(t);
    let plan = app.session.iure_task_id(t).and_then(|id| {
        let case = app.session.task_case(t)?;
        let (file, _) = crate::today_projects::plans_for_case(app, &case.id).into_iter().next()?;
        Some((file, id))
    });
    Origin { web, plan }
}

/// Las opciones «Abrir en Iurefficient» y «Abrir en IureProject» del menú de una tarea.
pub(crate) fn origin_menu(app: &DeskApp, ui: &mut Ui, t: &Task) -> Option<RowAct> {
    let o = origin(app, t);
    let mut act = None;
    if o.web.is_some()
        && icons::menu_item(ui, Some(Icon::Cloud), pick("Open in Iurefficient", "Abrir en Iurefficient")).clicked()
    {
        act = Some(RowAct::OpenIure);
        ui.close();
    }
    if o.plan.is_some()
        && icons::menu_item(ui, Some(Icon::Gantt), pick("Open in IureProject", "Abrir en IureProject")).clicked()
    {
        act = Some(RowAct::OpenProject);
        ui.close();
    }
    act
}

/// Abre la tarea en Iurefficient (`project` = false) o en su plan de IureProject; si no se puede,
/// lo explica.
pub(crate) fn open_origin(app: &mut DeskApp, id: TaskId, project: bool) {
    let Some(t) = app.session.task(id) else { return };
    let o = origin(app, &t);
    match (project, o.web, o.plan) {
        (false, Some(url), _) => {
            crate::open_url(&url);
        }
        (true, _, Some((file, task))) => {
            app.suite.hub.run(iuredesk_engine::suite::SuiteAction::OpenProjectTask { file, task });
        }
        (false, None, _) => app.notice(iuredesk_engine::Notice::info(
            "This task does not come from Iurefficient.",
            "Esta tarea no viene de Iurefficient.",
        )),
        (true, _, None) => app.notice(iuredesk_engine::Notice::info(
            "This task's case has no IureProject plan that you follow.",
            "El caso de esta tarea no tiene un plan de IureProject que sigas.",
        )),
    }
}

/// Las columnas del tablero de una lista (sin «En curso» si la lista no lo tiene).
fn columns(in_progress: bool) -> Vec<(TaskStatus, &'static str)> {
    let mut v = vec![(TaskStatus::NeedsAction, pick("To do", "Por hacer"))];
    if in_progress {
        v.push((TaskStatus::InProcess, pick("In progress", "En curso")));
    }
    v.push((TaskStatus::Completed, pick("Done", "Terminadas")));
    v
}

/// La columna de una tarea (las terminadas por fecha también cuentan como terminadas).
fn column_of(t: &Task) -> TaskStatus {
    if t.is_done() { TaskStatus::Completed } else { t.status.clone() }
}

fn status_name(s: &TaskStatus) -> &'static str {
    match s {
        TaskStatus::NeedsAction => pick("To do", "Por hacer"),
        TaskStatus::InProcess => pick("In progress", "En curso"),
        TaskStatus::Completed => pick("Done", "Terminada"),
        TaskStatus::Cancelled => pick("Cancelled", "Cancelada"),
    }
}

/// Fecha de vencimiento corta, con color si ya venció.
fn due_text(app: &DeskApp, ui: &Ui, t: &Task) -> Option<(String, egui::Color32)> {
    let c = theme::colors(ui);
    let due = t.due.as_ref()?;
    let day = app.session.zone().local(due.to_utc()).date();
    let today = app.session.today();
    let text = day.format("%d/%m").to_string();
    Some(if !t.is_done() && day < today {
        (format!("{} · {text}", pick("Overdue", "Vencida")), c.danger)
    } else if day == today {
        (pick("Today", "Hoy").to_string(), c.accent)
    } else {
        (text, c.text_muted)
    })
}

/// Una tarjeta del tablero (se arrastra con su id).
fn card(
    app: &mut DeskApp,
    ui: &mut Ui,
    t: &Task,
    writable: bool,
    cols: &[(TaskStatus, &str)],
    case: Option<&str>,
) -> Option<BoardAct> {
    let c = theme::colors(ui);
    let selected = app.pim.task_sel == Some(t.id);
    let mut act = None;
    let id = ui.scope_id().with(("tarjeta", t.id.0));
    let inner = |ui: &mut Ui| {
        let frame = egui::Frame::new()
            .fill(if selected { c.selection } else { c.surface })
            .stroke(egui::Stroke::new(1.0, c.separator))
            .corner_radius(6.0)
            .inner_margin(egui::Margin::symmetric(8, 6));
        frame
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add(egui::Label::new(RichText::new(&t.summary).color(c.text)).wrap().selectable(false));
                ui.horizontal_wrapped(|ui| {
                    if let Some((d, col)) = due_text(app, ui, t) {
                        ui.label(RichText::new(d).color(col).size(theme::density(ui.ctx()).small_size()));
                    }
                    if !t.is_done() && (1..=4).contains(&t.priority) {
                        let (r, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
                        icons::paint(ui.painter(), r, Icon::Flag, c.danger, c.danger);
                    }
                    if let Some(case) = case {
                        badge(ui, case, BadgeKind::Neutral);
                    }
                });
            })
            .response
    };
    let r = if writable { ui.dnd_drag_source(id, t.id, inner).response } else { inner(ui) };
    let r = ui.interact(r.rect, id.with("clic"), Sense::click());
    crate::widgets::named(
        &r,
        egui::Role::ListItem,
        &format!("{} {} · {}", pick("Task", "Tarea"), t.summary, status_name(&column_of(t))),
    );
    if r.clicked() {
        act = Some(BoardAct::Row(t.id, RowAct::Select));
    }
    if r.double_clicked() {
        act = Some(BoardAct::Row(t.id, RowAct::Edit));
    }
    egui::Popup::context_menu(&r).show(|ui| {
        if icons::menu_item(ui, Some(Icon::Rename), pick("Edit…", "Editar…")).clicked() {
            act = Some(BoardAct::Row(t.id, RowAct::Edit));
            ui.close();
        }
        if let Some(a) = origin_menu(app, ui, t) {
            act = Some(BoardAct::Row(t.id, a));
        }
        if writable {
            ui.menu_button(pick("Move to", "Mover a"), |ui| {
                let mut targets: Vec<(TaskStatus, &str)> = cols.to_vec();
                targets.push((TaskStatus::Cancelled, pick("Cancelled", "Canceladas")));
                for (s, name) in targets {
                    if s != column_of(t) && ui.button(name).clicked() {
                        act = Some(BoardAct::Status(t.id, s));
                        ui.close();
                    }
                }
            });
            ui.separator();
            if icons::menu_item(ui, Some(Icon::Trash), pick("Delete", "Eliminar")).clicked() {
                act = Some(BoardAct::Row(t.id, RowAct::Delete));
                ui.close();
            }
        }
    });
    act
}

/// El tablero de una lista.
pub(crate) fn board(
    app: &mut DeskApp,
    ui: &mut Ui,
    tasks: Vec<Task>,
    writable: bool,
    in_progress: bool,
) -> Vec<BoardAct> {
    let c = theme::colors(ui);
    let mut acts = Vec::new();
    let cols = columns(in_progress);
    let cases = app.session.task_cases();
    let primary = app.session.iure_instance();
    let known = known_cases(&cases, primary.as_deref());
    let case_of = |t: &Task| case_for(t, &cases, &known, primary.as_deref()).map(|c| c.case.title);
    let (cancelled, active): (Vec<Task>, Vec<Task>) =
        tasks.into_iter().partition(|t| t.status == TaskStatus::Cancelled && !t.is_done());
    // Teclado: Alt+← / Alt+→ mueve la tarea elegida de columna.
    if writable
        && let Some(sel) = app.pim.task_sel
        && let Some(t) = active.iter().find(|t| t.id == sel)
        && !ui.ctx().egui_wants_keyboard_input()
    {
        let step = ui.input(|i| {
            if i.modifiers.alt && i.key_pressed(egui::Key::ArrowRight) {
                1
            } else if i.modifiers.alt && i.key_pressed(egui::Key::ArrowLeft) {
                -1
            } else {
                0
            }
        });
        if step != 0
            && let Some(k) = cols.iter().position(|(s, _)| *s == column_of(t))
            && let Some((s, _)) = usize::try_from(k as i64 + step).ok().and_then(|n| cols.get(n))
        {
            acts.push(BoardAct::Status(t.id, s.clone()));
        }
    }
    egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
        ui.horizontal_top(|ui| {
            let width = ((ui.available_width() - 12.0 * cols.len() as f32) / cols.len() as f32).clamp(200.0, 320.0);
            for (status, name) in &cols {
                let here: Vec<&Task> = active.iter().filter(|t| column_of(t) == *status).collect();
                ui.vertical(|ui| {
                    ui.set_width(width);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(*name).strong().color(c.text));
                        ui.label(RichText::new(here.len().to_string()).color(c.text_muted));
                    });
                    ui.add_space(4.0);
                    let frame =
                        egui::Frame::new().fill(c.surface_alt).corner_radius(8.0).inner_margin(egui::Margin::same(6));
                    let (_, dropped) = ui.dnd_drop_zone::<TaskId, ()>(frame, |ui| {
                        ui.set_min_size(vec2(width - 12.0, 120.0));
                        ui.spacing_mut().item_spacing.y = 6.0;
                        for t in &here {
                            if let Some(a) = card(app, ui, t, writable, &cols, case_of(t).as_deref()) {
                                acts.push(a);
                            }
                        }
                        if here.is_empty() {
                            ui.label(
                                RichText::new(pick("Drag tasks here", "Arrastra tareas aquí")).color(c.text_muted),
                            );
                        }
                    });
                    if let Some(id) = dropped {
                        acts.push(BoardAct::Status(*id, status.clone()));
                    }
                });
                ui.add_space(12.0);
            }
        });
        // Las canceladas, plegadas (como las terminadas en la lista).
        if !cancelled.is_empty() {
            ui.add_space(12.0);
            let label = format!("{} ({})", pick("Cancelled", "Canceladas"), cancelled.len());
            if ui.add(egui::Button::new(RichText::new(label).color(c.text_muted)).frame(false)).clicked() {
                app.pim.show_cancelled = !app.pim.show_cancelled;
            }
            if app.pim.show_cancelled {
                ui.set_max_width(360.0);
                for t in &cancelled {
                    if let Some(a) = card(app, ui, t, writable, &cols, case_of(t).as_deref()) {
                        acts.push(a);
                    }
                }
            }
        }
    });
    acts
}

/// El número de un caso («241/2026» de «241/2026 · Arrendamiento»).
fn case_number(title: &str) -> &str {
    title.split(" · ").next().unwrap_or(title).trim()
}

/// ¿El texto nombra ese número (palabra completa)?
fn mentions(text: &str, number: &str) -> bool {
    if number.len() < 3 {
        return false;
    }
    text.match_indices(number).any(|(i, _)| {
        let before = text.get(..i).and_then(|b| b.chars().next_back());
        let after = text.get(i + number.len()..).and_then(|a| a.chars().next());
        !before.is_some_and(|c| c.is_alphanumeric() || c == '/')
            && !after.is_some_and(|c| c.is_alphanumeric() || c == '/')
    })
}

/// El caso de una tarea: el que trae de Iurefficient o, si no tiene, el caso conocido cuyo número
/// menciona su título o sus notas («Presentar escrito caso 241/2026»).
pub(crate) fn case_for(
    t: &Task,
    cases: &HashMap<String, iuredesk_store::TaskCase>,
    known: &[CaseRef],
    primary: Option<&str>,
) -> Option<CaseRef> {
    if let Some((rid, c)) = t.remote_id.as_ref().and_then(|r| cases.get_key_value(r)) {
        return Some(CaseRef { instance: case_instance(rid, primary), case: c.clone() });
    }
    known
        .iter()
        .find(|c| {
            mentions(&t.summary, case_number(&c.case.title)) || mentions(&t.description, case_number(&c.case.title))
        })
        .cloned()
}

/// F9: un caso y la instancia de Iurefficient de la que viene: dos instancias pueden repetir el
/// id de un caso, y no son el mismo.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct CaseRef {
    /// `host[:puerto]`; `None` solo sin ninguna instancia conocida.
    pub instance: Option<String>,
    pub case: iuredesk_store::TaskCase,
}

/// La instancia del id remoto de una tarea; los de antes de F9.5 (sin ella) son de la principal.
fn case_instance(remote_id: &str, primary: Option<&str>) -> Option<String> {
    iuredesk_engine::iure::parse_remote_id(remote_id).and_then(|(h, _)| h).or(primary).map(str::to_string)
}

/// Los casos conocidos (los de las tareas de Iurefficient), sin repetir el mismo caso de la misma
/// instancia.
pub(crate) fn known_cases(cases: &HashMap<String, iuredesk_store::TaskCase>, primary: Option<&str>) -> Vec<CaseRef> {
    let mut v: Vec<CaseRef> =
        cases.iter().map(|(rid, c)| CaseRef { instance: case_instance(rid, primary), case: c.clone() }).collect();
    v.sort_by(|a, b| a.case.id.cmp(&b.case.id).then_with(|| a.instance.cmp(&b.instance)));
    v.dedup_by(|a, b| a.case.id == b.case.id && a.instance == b.instance);
    v
}

/// S1.37: un caso de tus tareas con sus cifras (tarjeta «Proyectos» de «Mi día»).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CaseLine {
    pub case: iuredesk_store::TaskCase,
    /// F9: instancia del caso (`host[:puerto]`).
    pub instance: Option<String>,
    pub pending: usize,
    pub overdue: usize,
    pub next_due: Option<chrono::NaiveDate>,
}

/// S1.37: los casos que tienen tareas tuyas pendientes: primero los que tienen vencidas, luego por
/// la fecha más próxima y por nombre.
pub(crate) fn my_cases(app: &DeskApp) -> Vec<CaseLine> {
    let cases = app.session.task_cases();
    if cases.is_empty() {
        return Vec::new();
    }
    let primary = app.session.iure_instance();
    let known = known_cases(&cases, primary.as_deref());
    let today = app.session.today();
    let zone = app.session.zone();
    // F9: por caso **y** por instancia.
    let mut by: HashMap<(Option<String>, String), CaseLine> = HashMap::new();
    for l in app.session.task_lists() {
        for t in app.session.tasks(l.id).into_iter().filter(|t| !t.is_done() && t.status != TaskStatus::Cancelled) {
            let Some(CaseRef { instance, case }) = case_for(&t, &cases, &known, primary.as_deref()) else { continue };
            let due = t.due.as_ref().map(|d| match d {
                iuredesk_model::EventTime::Date(d) => *d,
                iuredesk_model::EventTime::DateTime { utc, .. } => zone.local(*utc).date(),
            });
            let line = by.entry((instance.clone(), case.id.clone())).or_insert(CaseLine {
                case,
                instance,
                pending: 0,
                overdue: 0,
                next_due: None,
            });
            line.pending += 1;
            if t.is_overdue(app.session.now(), today) {
                line.overdue += 1;
            }
            if let Some(d) = due.filter(|d| *d >= today) {
                line.next_due = Some(line.next_due.map_or(d, |n| n.min(d)));
            }
        }
    }
    let mut v: Vec<CaseLine> = by.into_values().collect();
    v.sort_by(|a, b| {
        b.overdue
            .cmp(&a.overdue)
            .then_with(|| match (a.next_due, b.next_due) {
                (Some(x), Some(y)) => x.cmp(&y),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            })
            .then_with(|| a.case.title.to_lowercase().cmp(&b.case.title.to_lowercase()))
    });
    v
}

/// S1.37: lleva a Tareas → «Por caso», a ese caso.
pub(crate) fn reveal_case(app: &mut DeskApp, case_id: &str) {
    app.session.set_task_view(iuredesk_engine::tasks_view::TaskView::ByCase);
    app.session.module = iuredesk_engine::Module::Tasks;
    app.pim.reveal_case = Some(case_id.to_string());
}

/// Las tareas pendientes de todas las listas, agrupadas por su caso (las de cada caso, con su plan
/// de IureProject si se sigue); al final, las que no tienen caso.
pub(crate) fn by_case(app: &mut DeskApp, ui: &mut Ui) -> Vec<BoardAct> {
    let c = theme::colors(ui);
    let mut acts = Vec::new();
    let lists = app.session.task_lists();
    let cases = app.session.task_cases();
    let primary = app.session.iure_instance();
    let known = known_cases(&cases, primary.as_deref());
    let labels = app.session.iure_instance_labels();
    let mut groups: HashMap<Option<CaseRef>, Vec<(Task, bool)>> = HashMap::new();
    for l in &lists {
        let writable = app.session.iure_can_write() || !app.session.is_iure_task(l.id);
        for t in app.session.tasks(l.id).into_iter().filter(|t| !t.is_done() && t.status != TaskStatus::Cancelled) {
            let case = case_for(&t, &cases, &known, primary.as_deref());
            groups.entry(case).or_default().push((t, writable));
        }
    }
    let mut keys: Vec<Option<CaseRef>> = groups.keys().cloned().collect();
    // Los casos por nombre; «Sin caso» al final.
    keys.sort_by(|a, b| match (a, b) {
        (Some(x), Some(y)) => {
            x.case.title.to_lowercase().cmp(&y.case.title.to_lowercase()).then_with(|| x.instance.cmp(&y.instance))
        }
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        ui.set_max_width(760.0);
        if keys.is_empty() {
            ui.add_space(20.0);
            EmptyState::new(Icon::Check, pick("All done", "Todo listo"))
                .body(pick("Nothing pending.", "No hay nada pendiente."))
                .show(ui);
        }
        let terms = app.session.case_terms();
        for key in keys {
            let Some(items) = groups.get(&key) else { continue };
            ui.add_space(10.0);
            let head = ui.horizontal(|ui| {
                match &key {
                    Some(r) => {
                        badge(ui, &terms.0, BadgeKind::Accent);
                        ui.label(RichText::new(&r.case.title).strong().color(c.text));
                        // F9: con varias instancias, de cuál es.
                        if let Some(name) = iuredesk_engine::iure::instance_label(&labels, None, r.instance.as_deref())
                        {
                            badge(ui, name, BadgeKind::Neutral);
                        }
                    }
                    None => {
                        ui.label(
                            RichText::new(format!("{} {}", pick("No", "Sin"), terms.0.to_lowercase()))
                                .strong()
                                .color(c.text),
                        );
                    }
                }
                ui.label(RichText::new(items.len().to_string()).color(c.text_muted));
            });
            // S1.37: venir desde «Mi día» a este caso: la vista llega hasta él.
            if let Some(r) = &key
                && app.pim.reveal_case.as_deref() == Some(r.case.id.as_str())
            {
                head.response.scroll_to_me(Some(egui::Align::TOP));
                app.pim.reveal_case = None;
            }
            // El plan de IureProject de este caso (si se sigue): su estado y abrirlo.
            if let Some(r) = &key {
                for (file, line) in crate::today_projects::plans_for_case(app, &r.case.id) {
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
                        icons::paint(ui.painter(), r, Icon::Gantt, c.text_muted, c.accent);
                        ui.add(
                            egui::Label::new(
                                RichText::new(line).color(c.text_muted).size(theme::density(ui.ctx()).small_size()),
                            )
                            .wrap(),
                        );
                        if ui.small_button(pick("Open in IureProject", "Abrir en IureProject")).clicked() {
                            acts.push(BoardAct::OpenProject(file.clone()));
                        }
                    });
                }
            }
            ui.add_space(2.0);
            for (t, writable) in items {
                if let Some(a) = crate::pim::task_row(app, ui, t, *writable) {
                    acts.push(BoardAct::Row(t.id, a));
                }
            }
        }
    });
    acts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_that_names_a_case_number_joins_it() {
        let c = iuredesk_store::TaskCase { id: "c-241".into(), title: "241/2026 · Arrendamiento".into() };
        let cases: HashMap<String, iuredesk_store::TaskCase> = [("iure:1".to_string(), c.clone())].into();
        let known = known_cases(&cases, Some("a.mx"));
        let t = |s: &str| Task { summary: s.into(), ..Default::default() };
        let found = CaseRef { instance: Some("a.mx".into()), case: c.clone() };
        assert_eq!(case_for(&t("Presentar escrito caso 241/2026"), &cases, &known, Some("a.mx")), Some(found));
        assert_eq!(case_for(&t("Ver 1241/2026"), &cases, &known, Some("a.mx")), None, "otro número");
        assert_eq!(case_for(&t("Ver 241/20267"), &cases, &known, Some("a.mx")), None);
        assert_eq!(case_for(&t("Comprar pan"), &cases, &known, Some("a.mx")), None);
    }

    /// F9: dos instancias con el mismo id de caso son dos casos (antes se juntaban en uno).
    #[test]
    fn the_same_case_id_in_two_instances_is_two_cases() {
        let a = iuredesk_store::TaskCase { id: "c1".into(), title: "Arrendamiento".into() };
        let b = iuredesk_store::TaskCase { id: "c1".into(), title: "Sucesión".into() };
        let cases: HashMap<String, iuredesk_store::TaskCase> = [
            (iuredesk_engine::iure::remote_id("a.mx", "t1"), a.clone()),
            (iuredesk_engine::iure::remote_id("b.mx", "t1"), b.clone()),
            // De antes de F9.5, sin instancia: de la principal.
            ("iure:t9".to_string(), a.clone()),
        ]
        .into();
        let known = known_cases(&cases, Some("a.mx"));
        assert_eq!(known.len(), 2, "{known:?}");
        let task =
            |host: &str| Task { remote_id: Some(iuredesk_engine::iure::remote_id(host, "t1")), ..Default::default() };
        let in_a = case_for(&task("a.mx"), &cases, &known, Some("a.mx"));
        let in_b = case_for(&task("b.mx"), &cases, &known, Some("a.mx"));
        assert_eq!(in_a, Some(CaseRef { instance: Some("a.mx".into()), case: a }));
        assert_eq!(in_b, Some(CaseRef { instance: Some("b.mx".into()), case: b }));
    }
}
