//! Iurefficient en la interfaz (F3.1): tarjetas del panel contextual (persona/cliente,
//! lead/oportunidad, caso, ticket, actividades, «Vinculado a…»), acciones con confirmación
//! («la IA propone, el usuario confirma»), diálogos (vincular, crear lead/ticket/tarea), campana
//! de avisos del riel y la sección de Ajustes con el inicio de sesión (y TOTP).

use chrono::{Datelike, Duration, NaiveDate, Weekday};
use egui::{Context, RichText, Stroke, Ui, vec2};
use iuredesk_engine::iure::{
    Commitment, DealCard, IureStatus, LeadForm, LinkOptions, LinkTarget, PersonKind, TargetKind, TaskForm, TicketForm,
};
use iuredesk_engine::{CommitmentsState, IurePanel, KbPick, KbState, LeadSuggestions, Notice};
use iuredesk_model::MessageId;
use iurefficient_ui::{BadgeKind, Banner, Icon, Severity, avatar, badge, pick, section_label, theme};

use crate::app::DeskApp;

/// Diálogo abierto.
pub enum Dialog {
    Link {
        msg: MessageId,
        query: String,
        picked: Option<LinkTarget>,
        opts: LinkOptions,
    },
    Lead {
        msg: MessageId,
        form: Option<LeadForm>,
        picked: usize,
    },
    Ticket {
        msg: MessageId,
        form: TicketForm,
    },
    Task {
        msg: MessageId,
        form: TaskForm,
        due_text: String,
    },
    /// UX-33: subir una nota a un proyecto u oportunidad.
    Note {
        note: iuredesk_model::NoteId,
        query: String,
        picked: Option<LinkTarget>,
    },
    /// Minuta o resumen de una transcripción con Iurefficient (en un proyecto o sin él).
    Minutes {
        note: iuredesk_model::NoteId,
        kind: iuredesk_engine::iure::DocKind,
        query: String,
        picked: Option<LinkTarget>,
        /// F9: sin proyecto, la instancia que la redacta (`None` = la principal).
        instance: Option<String>,
    },
    /// Los compromisos de una minuta de Iurefficient, para convertirlos en tareas.
    Commitments {
        /// Id del documento de la minuta en la instancia.
        doc: String,
        /// Lo que se edita (se llena al llegar los compromisos).
        rows: Option<Vec<CommitRow>>,
        /// Proyecto elegido si la minuta no tiene.
        query: String,
        picked: Option<LinkTarget>,
        /// F9: instancia de la minuta (`None` = la principal).
        instance: Option<String>,
    },
}

/// Un compromiso en el diálogo: se incluye o no, y su fecha como texto.
#[derive(Clone, Debug)]
pub struct CommitRow {
    include: bool,
    item: Commitment,
    due_text: String,
}

/// Abre los compromisos de la minuta `doc` de la instancia `instance` (desde su nota).
pub fn open_commitments(app: &mut DeskApp, doc: &str, instance: Option<&str>) {
    match app.session.iure_load_commitments(doc, instance) {
        Ok(()) => {
            app.iure.dialog = Some(Dialog::Commitments {
                doc: doc.to_string(),
                rows: None,
                query: String::new(),
                picked: None,
                instance: instance.map(str::to_string),
            })
        }
        Err(e) => app.notice(Notice::error(e)),
    }
}

/// F9: « — alias» de la instancia de un destino cuando hay dos o más conectadas (si no, nada).
fn at_instance(labels: &[(String, String)], primary: Option<&str>, t: &LinkTarget) -> String {
    iuredesk_engine::iure::instance_label(labels, primary, t.instance.as_deref())
        .map(|l| format!(" — {l}"))
        .unwrap_or_default()
}

/// F9: el mismo destino (dos instancias pueden repetir ids).
fn same_target(a: &LinkTarget, b: &LinkTarget) -> bool {
    a.id == b.id && a.kind == b.kind && a.instance == b.instance
}

/// Estado de la interfaz de Iurefficient.
#[derive(Default)]
pub struct IureUi {
    pub dialog: Option<Dialog>,
    pub bell_open: bool,
    login_open: bool,
    /// F9.6: el formulario agrega otra instancia (la principal sigue conectada).
    adding: bool,
    /// F9.6: alias que se está escribiendo (host, texto).
    alias_edit: Option<(String, String)>,
    /// F9.6: instancia por quitar, a la espera del segundo clic.
    forget: Option<String>,
    domain: String,
    email: String,
    password: String,
    totp: String,
}

/// Lo que pide el panel.
enum Act {
    Link,
    Lead,
    Ticket,
    Task,
    ReplyVia(String),
    Unlink(String, String),
    Retry,
    OpenWeb,
    /// El plan de IureProject del caso.
    OpenProject(std::path::PathBuf),
    /// P.17: pedir respuestas a la base de conocimiento, usar una o cerrarlas.
    Kb,
    KbUse(KbPick),
    KbClose,
}

/// Hasta cuántos caracteres de una solución se ven en la tarjeta (completa al pasar el ratón).
const KB_PREVIEW: usize = 240;

fn preview(s: &str) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= KB_PREVIEW {
        return flat;
    }
    let mut out: String = flat.chars().take(KB_PREVIEW).collect();
    out.push('…');
    out
}

/// P.17: respuestas de la base de conocimiento de tickets (soluciones de tickets resueltos
/// parecidos y respuestas predefinidas). «Usar» abre la respuesta con el texto; nada se envía.
fn kb_card(ui: &mut Ui, id: MessageId, state: &KbState, act: &mut Option<Act>) {
    let c = theme::colors(ui);
    card(ui, |ui| {
        ui.horizontal(|ui| {
            let title =
                ui.label(RichText::new(pick("Suggested replies", "Respuestas sugeridas")).strong().color(c.text));
            // La tarjeta queda al final del panel: al pedirla, el panel baja hasta ella una vez.
            let key = egui::Id::unique(("iure-kb-shown", id));
            if !ui.ctx().data(|d| d.get_temp::<bool>(key).unwrap_or(false)) {
                ui.ctx().data_mut(|d| d.insert_temp(key, true));
                title.scroll_to_me(Some(egui::Align::TOP));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let r = ui.small_button("×").on_hover_text(pick("Close", "Cerrar"));
                iurefficient_ui::a11y::button(&r, pick("Close suggested replies", "Cerrar respuestas sugeridas"));
                if r.clicked() {
                    *act = Some(Act::KbClose);
                }
            });
        });
        let a = match state {
            KbState::Loading => {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(12.0));
                    ui.label(small(ui, pick("Looking in the knowledge base…", "Buscando en la base de conocimiento…")));
                });
                return;
            }
            KbState::Failed(t) => {
                ui.label(small(ui, t.get()));
                if ui.small_button(pick("Retry", "Reintentar")).clicked() {
                    *act = Some(Act::Kb);
                }
                return;
            }
            KbState::Ready(a) => a,
        };
        if a.disabled && a.suggestions.is_empty() {
            ui.label(small(
                ui,
                pick(
                    "Suggested solutions are turned off on this instance.",
                    "Las soluciones sugeridas están apagadas en esta instancia.",
                ),
            ));
        } else if a.is_empty() {
            ui.label(small(
                ui,
                pick(
                    "No similar resolved tickets or saved replies yet.",
                    "Aún no hay tickets resueltos parecidos ni respuestas predefinidas.",
                ),
            ));
        }
        for (i, s) in a.suggestions.iter().enumerate() {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                badge(ui, &s.number, BadgeKind::Neutral);
                ui.add(egui::Label::new(RichText::new(&s.title).strong().color(c.text)).truncate());
            });
            let pct = (s.similarity.clamp(0.0, 1.0) * 100.0).round() as u32;
            let mut meta = vec![format!("{pct} % {}", pick("similar", "parecido"))];
            if let Some(w) = &s.resolved_by {
                meta.push(format!("{} {w}", pick("solved by", "lo resolvió")));
            }
            if s.use_count > 0 {
                meta.push(format!("{} {}", pick("used", "usada"), s.use_count))
            }
            ui.label(small(ui, meta.join(" · ")));
            ui.add(egui::Label::new(RichText::new(preview(&s.solution)).color(c.text)).wrap())
                .on_hover_text(s.solution.as_str());
            let r = ui.small_button(pick("Use in reply", "Usar en la respuesta"));
            iurefficient_ui::a11y::button(
                &r,
                &format!(
                    "{} {}",
                    pick("Use in reply the solution of", "Usar en la respuesta la solución de"),
                    s.number
                ),
            );
            if r.clicked() {
                *act = Some(Act::KbUse(KbPick::Solution(i)));
            }
        }
        if !a.templates.is_empty() {
            ui.add_space(6.0);
            ui.label(small(ui, pick("Saved replies", "Respuestas predefinidas")));
            for (i, t) in a.templates.iter().enumerate() {
                let r = ui
                    .add(egui::Button::new(RichText::new(&t.title).color(c.text)).truncate())
                    .on_hover_text(preview(&t.content));
                iurefficient_ui::a11y::button(
                    &r,
                    &format!(
                        "{} {}",
                        pick("Use in reply the saved reply", "Usar en la respuesta la respuesta predefinida"),
                        t.title
                    ),
                );
                if r.clicked() {
                    *act = Some(Act::KbUse(KbPick::Template(i)));
                }
            }
        }
    });
}

pub(crate) fn card(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let c = theme::colors(ui);
    egui::Frame::new()
        .fill(c.surface)
        .stroke(Stroke::new(1.0, c.separator))
        .corner_radius(8)
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
    ui.add_space(6.0);
}

pub(crate) fn small(ui: &Ui, s: impl Into<String>) -> RichText {
    let c = theme::colors(ui);
    RichText::new(s.into()).size(theme::density(ui.ctx()).small_size()).color(c.text_muted)
}

/// Importe con separador de miles (sin moneda: la instancia no la da).
pub fn money(a: f64) -> String {
    let n = a.abs().round().min(1e15) as u64;
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    format!("{}${out}", if a < 0.0 { "-" } else { "" })
}

fn status_label(s: &str) -> (&'static str, BadgeKind) {
    match s {
        "open" => (pick("Open", "Abierto"), BadgeKind::Accent),
        "in_progress" => (pick("In progress", "En curso"), BadgeKind::Accent),
        "waiting" => (pick("Waiting", "En espera"), BadgeKind::Warning),
        "resolved" => (pick("Resolved", "Resuelto"), BadgeKind::Success),
        "closed" => (pick("Closed", "Cerrado"), BadgeKind::Neutral),
        _ => ("—", BadgeKind::Neutral),
    }
}

fn activity_label(k: &str) -> &'static str {
    match k {
        "call" => pick("Call", "Llamada"),
        "meeting" => pick("Meeting", "Reunión"),
        "email" => pick("Email", "Correo"),
        "whatsapp" => "WhatsApp",
        "sms" => "SMS",
        "note" => pick("Note", "Nota"),
        "task" => pick("Task", "Tarea"),
        _ => pick("Activity", "Actividad"),
    }
}

fn kind_label(k: &str) -> String {
    TargetKind::from_key(k).map(|t| t.label().get().to_string()).unwrap_or_else(|| k.to_string())
}

fn deal_line(d: &DealCard) -> String {
    let mut parts = Vec::new();
    if let Some(s) = &d.stage {
        parts.push(s.clone());
    }
    if let Some(a) = d.amount {
        parts.push(money(a));
    }
    if parts.is_empty()
        && let Some(o) = &d.organization
    {
        parts.push(o.clone());
    }
    parts.join(" · ")
}

/// Tarjetas de Iurefficient del mensaje (dentro del panel contextual o en línea).
pub fn panel(app: &mut DeskApp, ui: &mut Ui, id: MessageId, p: &IurePanel) {
    // Los planes de IureProject que se siguen (para la tarjeta del caso).
    crate::today_projects::ensure(app);
    let c = theme::colors(ui);
    let mut act: Option<Act> = None;
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(12.0, 12.0), egui::Sense::hover());
        ui.painter().circle_filled(r.center(), 5.0, c.brand);
        ui.label(RichText::new("Iurefficient").font(theme::bold_font(ui.ctx(), 13.0)).color(c.text));
        if p.loading {
            ui.add(egui::Spinner::new().size(12.0));
        }
    });
    // F9.6: con varias instancias conectadas, a cuál van el panel y sus acciones (se recuerda
    // para la cuenta de correo del mensaje).
    if p.instances.len() > 1 {
        let current = p.instance.clone().unwrap_or_default();
        let name = |h: &str| p.instances.iter().find(|(x, _)| x == h).map_or(h, |(_, n)| n.as_str()).to_string();
        let mut chosen = current.clone();
        let l = ui.label(small(ui, pick("Instance", "Instancia")));
        egui::ComboBox::from_id_salt("iure-panel-instance")
            .selected_text(name(&current))
            .width(ui.available_width().min(220.0))
            .show_ui(ui, |ui| {
                for (h, n) in &p.instances {
                    ui.selectable_value(&mut chosen, h.clone(), n.as_str()).on_hover_text(h.as_str());
                }
            })
            .response
            .labelled_by(l.id);
        if chosen != current {
            let primary = p.instances.first().map(|(h, _)| h.as_str()) == Some(chosen.as_str());
            app.session.iure_choose_instance(id, (!primary).then_some(chosen.as_str()));
        }
        ui.add_space(2.0);
    }
    ui.add_space(4.0);
    match &p.status {
        IureStatus::TermsRequired { .. } => {
            let t = p.status.label();
            if Banner::new(Severity::Warning, t.get())
                .action(pick("Open Iurefficient", "Abrir Iurefficient"))
                .show(ui)
                .action
            {
                act = Some(Act::OpenWeb);
            }
        }
        IureStatus::Expired { .. } | IureStatus::Offline { .. } => {
            let t = p.status.label();
            if Banner::new(Severity::Info, t.get()).action(pick("Retry", "Reintentar")).show(ui).action {
                act = Some(Act::Retry);
            }
        }
        _ => {
            if let Some(e) = &p.error {
                ui.label(small(ui, e.get()));
            }
        }
    }
    // Vinculado a…
    if !p.links.is_empty() {
        card(ui, |ui| {
            ui.label(RichText::new(pick("Linked to", "Vinculado a")).strong().color(c.text));
            for l in p.links.iter().rev().take(6) {
                ui.horizontal(|ui| {
                    badge(ui, &kind_label(&l.kind), BadgeKind::Success);
                    ui.add(egui::Label::new(RichText::new(&l.label).color(c.text)).truncate());
                });
                let how = match l.how.as_str() {
                    "document" => pick("copy saved as document", "copia guardada como documento"),
                    "activity" => pick("logged as activity", "registrado como actividad"),
                    "comment" => pick("added as comment", "agregado como comentario"),
                    _ => pick("created from this email", "creado desde este correo"),
                };
                ui.horizontal(|ui| {
                    ui.label(small(ui, format!("{how} · {}", l.created.format("%d/%m %H:%M"))));
                    let r =
                        ui.small_button("×").on_hover_text(pick("Forget this link here", "Olvidar este vínculo aquí"));
                    iurefficient_ui::a11y::button(&r, pick("Forget link", "Olvidar vínculo"));
                    if r.clicked() {
                        act = Some(Act::Unlink(l.kind.clone(), l.id.clone()));
                    }
                });
            }
        });
    }
    if let Some(ctx) = &p.context {
        for person in ctx.people.iter().take(2) {
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    avatar(ui, &person.name, &person.email, 32.0);
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            let k = match person.kind {
                                PersonKind::Lead => pick("Person", "Persona"),
                                PersonKind::Client => pick("Client", "Cliente"),
                            };
                            badge(ui, k, BadgeKind::Neutral);
                            ui.add(egui::Label::new(RichText::new(&person.name).strong().color(c.text)).truncate());
                        });
                        if !person.subtitle.is_empty() {
                            ui.add(egui::Label::new(small(ui, &person.subtitle)).truncate());
                        }
                    });
                });
                if let Some(ph) = &person.phone {
                    crate::widgets::info_row(ui, Icon::Phone, "", ph);
                }
            });
        }
        for d in ctx.deals.iter().take(3) {
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    let (k, kind) = match d.kind {
                        TargetKind::Opportunity => (pick("Opportunity", "Oportunidad"), BadgeKind::Success),
                        _ => ("Lead", BadgeKind::Accent),
                    };
                    badge(ui, k, kind);
                    ui.add(egui::Label::new(RichText::new(&d.name).strong().color(c.text)).truncate());
                });
                let line = deal_line(d);
                if !line.is_empty() {
                    ui.label(small(ui, line));
                }
                if d.kind == TargetKind::Opportunity {
                    let r = ui
                        .small_button(pick("Reply via the opportunity's address", "Responder vía la dirección de la oportunidad"))
                        .on_hover_text(pick(
                            "Reply with the CRM sales mailbox in Reply-To and Bcc so Iurefficient files the thread in the opportunity.",
                            "Responde con el buzón de ventas del CRM en Reply-To y CCO para que Iurefficient archive el hilo en la oportunidad.",
                        ));
                    if r.clicked() {
                        act = Some(Act::ReplyVia(d.id.clone()));
                    }
                }
            });
        }
        for case in ctx.cases.iter().take(3) {
            // S1.6: los planes de IureProject de este expediente (de los que se siguen).
            let plans = crate::today_projects::plans_for_case(app, &case.id);
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    badge(ui, &app.session.case_terms().0, BadgeKind::Accent);
                    ui.add(egui::Label::new(RichText::new(&case.title).strong().color(c.text)).truncate());
                });
                if let Some(s) = &case.subtitle {
                    ui.label(small(ui, s));
                }
                for (file, line) in &plans {
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(14.0, 14.0), egui::Sense::hover());
                        iurefficient_ui::icons::paint(ui.painter(), r, Icon::Gantt, c.text_muted, c.accent);
                        ui.add(egui::Label::new(small(ui, line)).wrap());
                    });
                    if ui.small_button(pick("Open in IureProject", "Abrir en IureProject")).clicked() {
                        act = Some(Act::OpenProject(file.clone()));
                    }
                }
            });
        }
        for t in ctx.tickets.iter().take(3) {
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    let (s, k) = status_label(&t.status);
                    badge(ui, "Ticket", BadgeKind::Neutral);
                    ui.label(RichText::new(&t.number).strong().color(c.text));
                    badge(ui, s, k);
                });
                ui.add(egui::Label::new(small(ui, &t.title)).truncate());
            });
        }
        if !ctx.activities.is_empty() {
            card(ui, |ui| {
                ui.label(
                    RichText::new(pick("Recent CRM activity", "Actividad reciente del CRM")).strong().color(c.text),
                );
                for a in ctx.activities.iter().take(4) {
                    let when = a.when.as_deref().and_then(|w| w.get(..10)).unwrap_or("");
                    ui.add(
                        egui::Label::new(small(ui, format!("{} · {} · {when}", activity_label(&a.kind), a.subject)))
                            .truncate(),
                    );
                }
            });
        }
        if ctx.is_empty() && p.links.is_empty() && !p.loading {
            ui.label(small(
                ui,
                pick("Iurefficient doesn't know this sender yet.", "Iurefficient aún no conoce a este remitente."),
            ));
            ui.add_space(4.0);
        }
    }
    if let Some(st) = app.session.iure_kb_state(id).cloned() {
        kb_card(ui, id, &st, &mut act);
    }
    // Acciones: todas abren un diálogo para confirmar.
    let ready = p.status.is_ready() && p.linkable;
    ui.add_space(2.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        let mut b = |ui: &mut Ui, label: &str, a: Act| {
            if ui.add_enabled(ready, egui::Button::new(label)).clicked() {
                act = Some(a);
            }
        };
        b(ui, pick("Link to…", "Vincular a…"), Act::Link);
        b(ui, pick("Create lead", "Crear lead"), Act::Lead);
        b(ui, pick("Create ticket", "Crear ticket"), Act::Ticket);
        b(ui, pick("Create task", "Crear tarea"), Act::Task);
        // P.17: con la base de conocimiento de tickets (no hace falta Message-ID).
        if app.session.iure_kb_state(id).is_none()
            && ui
                .add_enabled(p.status.is_ready(), egui::Button::new(pick("Suggest reply", "Sugerir respuesta")))
                .on_hover_text(pick(
                    "Solutions from similar resolved tickets and saved replies of the help desk",
                    "Soluciones de tickets resueltos parecidos y respuestas predefinidas de la mesa de ayuda",
                ))
                .clicked()
        {
            act = Some(Act::Kb);
        }
    });
    if app.session.iure_busy() {
        ui.horizontal(|ui| {
            ui.add(egui::Spinner::new().size(12.0));
            ui.label(small(ui, pick("Sending to Iurefficient…", "Enviando a Iurefficient…")));
        });
    }
    let Some(a) = act else { return };
    match a {
        Act::Link => {
            app.iure.dialog =
                Some(Dialog::Link { msg: id, query: String::new(), picked: None, opts: LinkOptions::default() })
        }
        Act::Lead => {
            app.session.iure_suggest_leads(id);
            app.iure.dialog = Some(Dialog::Lead { msg: id, form: None, picked: 0 });
        }
        Act::Ticket => {
            let form = app.session.iure_ticket_form(id);
            app.iure.dialog = Some(Dialog::Ticket { msg: id, form });
        }
        Act::Task => {
            let form = app.session.iure_task_form(id);
            let due_text = form.due.map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_default();
            app.iure.dialog = Some(Dialog::Task { msg: id, form, due_text });
        }
        Act::ReplyVia(opp) => app.session.iure_reply_via(id, &opp),
        Act::Unlink(k, t) => app.session.iure_unlink(id, &k, &t),
        Act::Retry => app.session.iure_retry(),
        Act::OpenWeb => {
            let host = app.session.iure_focus_host();
            if let Some(u) = app.session.iure_web_url_for(host.as_deref()) {
                crate::open_url(&u);
            }
        }
        Act::OpenProject(file) => app.suite.hub.run(iuredesk_engine::suite::SuiteAction::OpenProject(file)),
        Act::Kb => app.session.iure_kb(id),
        Act::KbClose => {
            app.session.iure_kb_close();
            ui.ctx().data_mut(|d| d.remove::<bool>(egui::Id::unique(("iure-kb-shown", id))));
        }
        Act::KbUse(k) => match app.session.iure_kb_use(id, k) {
            Ok(out) => {
                let ctx = ui.ctx().clone();
                app.outcome(&ctx, out);
            }
            Err(t) => app.notice(Notice::error(t)),
        },
    }
}

fn field(ui: &mut Ui, label: &str, value: &mut String) {
    let c = theme::colors(ui);
    let l = ui.label(RichText::new(label).color(c.text_muted));
    ui.add(egui::TextEdit::singleline(value).desired_width(f32::INFINITY)).labelled_by(l.id);
}

fn next_monday(d: NaiveDate) -> NaiveDate {
    let mut x = d + Duration::days(1);
    for _ in 0..7 {
        if x.weekday() == Weekday::Mon {
            break;
        }
        x += Duration::days(1);
    }
    x
}

/// Diálogos de Iurefficient (uno a la vez).
pub fn dialogs(app: &mut DeskApp, ctx: &Context) {
    let Some(mut d) = app.iure.dialog.take() else { return };
    let mut open = true;
    let mut close = false;
    let mut err: Option<iuredesk_engine::Text> = None;
    let today = app.session.today();
    let title = match &d {
        Dialog::Link { .. } => pick("Link to…", "Vincular a…"),
        Dialog::Lead { .. } => pick("Create lead", "Crear lead"),
        Dialog::Ticket { .. } => pick("Create ticket", "Crear ticket"),
        Dialog::Task { .. } => pick("Create task", "Crear tarea"),
        Dialog::Note { .. } => pick("Upload to Iurefficient", "Subir a Iurefficient"),
        Dialog::Minutes { .. } => pick("Minutes or summary with Iurefficient", "Minuta o resumen con Iurefficient"),
        Dialog::Commitments { .. } => pick("Commitments to tasks", "Compromisos a tareas"),
    };
    egui::Window::new(title)
        .id(egui::Id::unique("iure-dialog"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(440.0)
        .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .show(ctx, |ui| {
            let c = theme::colors(ui);
            match &mut d {
                Dialog::Link { msg, query, picked, opts } => {
                    let l = ui.label(RichText::new(pick("Search a project, client, lead, opportunity or ticket", "Busca un proyecto, cliente, lead, oportunidad o ticket")).color(c.text_muted));
                    let r = ui.add(egui::TextEdit::singleline(query).desired_width(f32::INFINITY).hint_text("241/2026, Acme, TK-…")).labelled_by(l.id);
                    if r.changed() {
                        app.session.iure_search_targets(query);
                    }
                    let (_, found, busy) = app.session.iure_targets();
                    let found = found.to_vec();
                    if busy {
                        ui.add(egui::Spinner::new());
                    }
                    egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                        for t in &found {
                            let sel = picked.as_ref().is_some_and(|p| p.id == t.id && p.kind == t.kind);
                            let text = format!("{} · {}", t.kind.label().get(), t.label);
                            let r = ui.selectable_label(sel, text);
                            if let Some(dt) = &t.detail {
                                ui.label(small(ui, dt));
                            }
                            if r.clicked() {
                                *picked = Some(t.clone());
                            }
                        }
                        if found.is_empty() && query.trim().chars().count() >= 2 && !busy {
                            ui.label(small(ui, pick("Nothing found.", "No se encontró nada.")));
                        }
                    });
                    if let Some(t) = picked.clone() {
                        ui.separator();
                        ui.label(RichText::new(t.kind.link_effect().get()).color(c.text));
                        match t.kind {
                            TargetKind::Ticket => {
                                ui.checkbox(&mut opts.ticket_public, pick("Public comment", "Comentario público"));
                                if opts.ticket_public {
                                    Banner::new(
                                        Severity::Warning,
                                        pick(
                                            "A public comment is emailed by Iurefficient to the ticket's requester.",
                                            "Un comentario público hace que Iurefficient lo envíe por correo al solicitante del ticket.",
                                        ),
                                    )
                                    .show(ui);
                                } else {
                                    ui.label(small(ui, pick("Internal: only your team sees it.", "Interno: solo lo ve tu equipo.")));
                                }
                                ui.checkbox(&mut opts.attach_copy, pick("Also attach a text copy", "Adjuntar también una copia en texto"));
                            }
                            TargetKind::Lead | TargetKind::Opportunity => {
                                ui.checkbox(&mut opts.attach_copy, pick("Also attach a text copy", "Adjuntar también una copia en texto"));
                            }
                            _ => {}
                        }
                        ui.label(small(ui, pick(
                            "Sent to your Iurefficient instance: sender, recipients, date, subject and the text of the message.",
                            "Se envía a tu instancia de Iurefficient: remitente, destinatarios, fecha, asunto y el texto del mensaje.",
                        )));
                        ui.horizontal(|ui| {
                            if ui.button(pick("Link", "Vincular")).clicked() {
                                match app.session.iure_link(*msg, t.clone(), *opts) {
                                    Ok(()) => close = true,
                                    Err(e) => err = Some(e),
                                }
                            }
                            if ui.button(pick("Cancel", "Cancelar")).clicked() {
                                close = true;
                            }
                        });
                    }
                }
                Dialog::Lead { msg, form, picked } => {
                    let sugg = app.session.iure_lead_suggestions(*msg).cloned();
                    match (&sugg, form.is_none()) {
                        (Some(LeadSuggestions::Loading) | None, true) => {
                            ui.horizontal(|ui| {
                                ui.add(egui::Spinner::new());
                                ui.label(pick("Iurefficient is reading the signature…", "Iurefficient está leyendo la firma…"));
                            });
                        }
                        (Some(LeadSuggestions::Failed(t)), true) => {
                            ui.label(RichText::new(t.get()).color(c.danger));
                            *form = Some(app.session.iure_sender_lead(*msg));
                        }
                        (Some(LeadSuggestions::Ready(v)), true) => {
                            *form = v.first().cloned().or_else(|| Some(app.session.iure_sender_lead(*msg)));
                        }
                        _ => {}
                    }
                    if let (Some(LeadSuggestions::Ready(v)), Some(f)) = (&sugg, form.as_mut())
                        && v.len() > 1
                    {
                        ui.label(small(ui, pick("Proposals (AI proposes, you confirm):", "Propuestas (la IA propone, tú confirmas):")));
                        for (i, s) in v.iter().enumerate() {
                            if ui.radio(*picked == i, format!("{} — {}", s.name, s.email)).clicked() {
                                *picked = i;
                                *f = s.clone();
                            }
                        }
                    }
                    if let Some(f) = form.as_mut() {
                        field(ui, pick("Name", "Nombre"), &mut f.name);
                        field(ui, pick("Company", "Empresa"), &mut f.company);
                        field(ui, pick("Email", "Correo"), &mut f.email);
                        field(ui, pick("Phone", "Teléfono"), &mut f.phone);
                        field(ui, pick("Position", "Puesto"), &mut f.position);
                        field(ui, pick("Notes", "Notas"), &mut f.notes);
                        ui.horizontal(|ui| {
                            if ui.button(pick("Create lead", "Crear lead")).clicked() {
                                match app.session.iure_create_lead(*msg, f.clone()) {
                                    Ok(()) => close = true,
                                    Err(e) => err = Some(e),
                                }
                            }
                            if ui.button(pick("Cancel", "Cancelar")).clicked() {
                                close = true;
                            }
                        });
                    }
                }
                Dialog::Ticket { msg, form } => {
                    field(ui, pick("Title", "Título"), &mut form.title);
                    let l = ui.label(RichText::new(pick("Description", "Descripción")).color(c.text_muted));
                    ui.add(egui::TextEdit::multiline(&mut form.description).desired_rows(5).desired_width(f32::INFINITY)).labelled_by(l.id);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(pick("Priority", "Prioridad")).color(c.text_muted));
                        for (k, en, es) in [("low", "Low", "Baja"), ("medium", "Medium", "Media"), ("high", "High", "Alta"), ("urgent", "Urgent", "Urgente")] {
                            if ui.radio(form.priority == k, pick(en, es)).clicked() {
                                form.priority = k.into();
                            }
                        }
                    });
                    ui.label(small(ui, format!("{} {} <{}>", pick("Requester:", "Solicitante:"), form.requester_name, form.requester_email)));
                    ui.horizontal(|ui| {
                        if ui.button(pick("Create ticket", "Crear ticket")).clicked() {
                            match app.session.iure_create_ticket(*msg, form.clone()) {
                                Ok(()) => close = true,
                                Err(e) => err = Some(e),
                            }
                        }
                        if ui.button(pick("Cancel", "Cancelar")).clicked() {
                            close = true;
                        }
                    });
                }
                Dialog::Note { note, query, picked } => {
                    let (one, _) = app.session.case_terms();
                    let (labels, primary) = (app.session.iure_instance_labels(), app.session.iure_instance());
                    let l = ui.label(
                        RichText::new(format!(
                            "{} {} {}",
                            pick("Search a", "Busca un"),
                            one.to_lowercase(),
                            pick("or an opportunity", "o una oportunidad")
                        ))
                        .color(c.text_muted),
                    );
                    let r = ui
                        .add(egui::TextEdit::singleline(query).desired_width(f32::INFINITY).hint_text("241/2026, Acme…"))
                        .labelled_by(l.id);
                    // F9: en todas las instancias conectadas; cada resultado dice de cuál es.
                    if r.changed() {
                        app.session.iure_search_targets_all(query);
                    }
                    let (_, found, busy) = app.session.iure_targets();
                    let found: Vec<LinkTarget> = found
                        .iter()
                        .filter(|t| matches!(t.kind, TargetKind::Case | TargetKind::Opportunity))
                        .cloned()
                        .collect();
                    if busy {
                        ui.add(egui::Spinner::new());
                    }
                    egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                        for t in &found {
                            let sel = picked.as_ref().is_some_and(|p| same_target(p, t));
                            let kind = if t.kind == TargetKind::Case { one.clone() } else { t.kind.label().get().to_string() };
                            let at = at_instance(&labels, primary.as_deref(), t);
                            let r = ui.selectable_label(sel, format!("{kind} · {}{at}", t.label));
                            if let Some(dt) = &t.detail {
                                ui.label(small(ui, dt));
                            }
                            if r.clicked() {
                                *picked = Some(t.clone());
                            }
                        }
                        if found.is_empty() && query.trim().chars().count() >= 2 && !busy {
                            ui.label(small(ui, pick("Nothing found.", "No se encontró nada.")));
                        }
                    });
                    if let Some(t) = picked.clone() {
                        ui.separator();
                        let effect = if t.kind == TargetKind::Case {
                            format!(
                                "{} {}.",
                                pick("Uploads the note (Markdown) as a document of the", "Sube la nota (Markdown) como documento del"),
                                one.to_lowercase()
                            )
                        } else {
                            pick(
                                "Attaches the note (Markdown) to the opportunity.",
                                "Adjunta la nota (Markdown) a la oportunidad.",
                            )
                            .to_string()
                        };
                        ui.label(RichText::new(effect).color(c.text));
                        let at = at_instance(&labels, primary.as_deref(), &t);
                        ui.label(small(
                            ui,
                            format!(
                                "{}{at}: {}",
                                pick("Sent to your Iurefficient instance", "Se envía a tu instancia de Iurefficient"),
                                pick("the title and text of the note.", "el título y el texto de la nota.")
                            ),
                        ));
                        ui.horizontal(|ui| {
                            if ui.button(pick("Upload", "Subir")).clicked() {
                                match app.session.iure_upload_note(*note, t.clone()) {
                                    Ok(()) => close = true,
                                    Err(e) => err = Some(e),
                                }
                            }
                            if ui.button(pick("Cancel", "Cancelar")).clicked() {
                                close = true;
                            }
                        });
                    }
                }
                Dialog::Minutes { note, kind, query, picked, instance } => {
                    use iuredesk_engine::iure::DocKind;
                    let (one, _) = app.session.case_terms();
                    let (labels, primary) = (app.session.iure_instance_labels(), app.session.iure_instance());
                    ui.horizontal(|ui| {
                        ui.radio_value(kind, DocKind::Minutes, pick("Minutes", "Minuta"));
                        ui.radio_value(kind, DocKind::Summary, pick("Summary", "Resumen"));
                    });
                    ui.label(RichText::new(match kind {
                        DocKind::Minutes => pick(
                            "Iurefficient writes the minutes of this transcript with its minutes format. They come back as a new note in this folder, with their commitments.",
                            "Iurefficient redacta la minuta de esta transcripción con su formato de minuta. Vuelve como nota nueva en esta carpeta, con sus compromisos.",
                        ),
                        DocKind::Summary => pick(
                            "Iurefficient's AI writes a short summary of this transcript. It comes back as a new note in this folder.",
                            "La IA de Iurefficient redacta un resumen breve de esta transcripción. Vuelve como nota nueva en esta carpeta.",
                        ),
                    }).color(c.text));
                    let l = ui.label(
                        RichText::new(format!(
                            "{} {} {}",
                            match kind {
                                DocKind::Minutes => pick("Save it in a", "Guardarla en un"),
                                // Del resumen solo queda en la instancia la transcripción.
                                DocKind::Summary => pick("Save the transcript in a", "Guardar la transcripción en un"),
                            },
                            one.to_lowercase(),
                            pick("(optional)", "(opcional)")
                        ))
                        .color(c.text_muted),
                    );
                    let r = ui
                        .add(egui::TextEdit::singleline(query).desired_width(f32::INFINITY).hint_text("241/2026, Acme…"))
                        .labelled_by(l.id);
                    // F9: en todas las instancias conectadas; la minuta la redacta la del proyecto.
                    if r.changed() {
                        app.session.iure_search_targets_all(query);
                    }
                    let (_, found, busy) = app.session.iure_targets();
                    let found: Vec<LinkTarget> = found.iter().filter(|t| t.kind == TargetKind::Case).cloned().collect();
                    if busy {
                        ui.add(egui::Spinner::new());
                    }
                    egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                        if ui.selectable_label(picked.is_none(), format!("{} {}", pick("No", "Sin"), one.to_lowercase())).clicked() {
                            *picked = None;
                        }
                        for t in &found {
                            let sel = picked.as_ref().is_some_and(|p| same_target(p, t));
                            let at = at_instance(&labels, primary.as_deref(), t);
                            let r = ui.selectable_label(sel, format!("{one} · {}{at}", t.label));
                            if let Some(dt) = &t.detail {
                                ui.label(small(ui, dt));
                            }
                            if r.clicked() {
                                *picked = Some(t.clone());
                            }
                        }
                        if found.is_empty() && query.trim().chars().count() >= 2 && !busy {
                            ui.label(small(ui, pick("Nothing found.", "No se encontró nada.")));
                        }
                    });
                    ui.separator();
                    // F9: con dos o más instancias, cuál la redacta: la del proyecto o, sin
                    // proyecto, la que se elija aquí.
                    let mut at = String::new();
                    if !labels.is_empty() {
                        match picked.as_ref() {
                            Some(t) => at = at_instance(&labels, primary.as_deref(), t),
                            None => {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(RichText::new(pick("Written by", "Redacta")).color(c.text_muted));
                                    let current = instance.clone().or_else(|| primary.clone());
                                    for (host, label) in &labels {
                                        if ui.radio(current.as_deref() == Some(host.as_str()), label).clicked() {
                                            *instance = Some(host.clone());
                                        }
                                    }
                                });
                            }
                        }
                    }
                    ui.label(small(
                        ui,
                        format!(
                            "{}{at}: {}",
                            pick("Sent to your Iurefficient instance", "Se envía a tu instancia de Iurefficient"),
                            pick(
                                "the sentences of the transcript and the participants (not the recording). It uses your plan's AI.",
                                "las frases de la transcripción y los participantes (no la grabación). Usa la IA de tu plan.",
                            )
                        ),
                    ));
                    ui.horizontal(|ui| {
                        if iurefficient_ui::primary_button(ui, match kind {
                            DocKind::Minutes => pick("Write minutes", "Redactar minuta"),
                            DocKind::Summary => pick("Write summary", "Redactar resumen"),
                        }).clicked() {
                            match app.session.iure_write_document(*kind, *note, picked.clone(), instance.as_deref()) {
                                Ok(()) => close = true,
                                Err(e) => err = Some(e),
                            }
                        }
                        if ui.button(pick("Cancel", "Cancelar")).clicked() {
                            close = true;
                        }
                    });
                }
                Dialog::Commitments { doc, rows, query, picked, instance } => {
                    let (one, _) = app.session.case_terms();
                    let state = app.session.iure_commitments().filter(|(d, _)| *d == doc.as_str()).map(|(_, s)| s.clone());
                    match state {
                        None | Some(CommitmentsState::Loading) => {
                            ui.horizontal(|ui| {
                                ui.add(egui::Spinner::new());
                                ui.label(pick("Reading the minutes…", "Leyendo la minuta…"));
                            });
                        }
                        Some(CommitmentsState::Failed(t)) => {
                            ui.label(RichText::new(t.get()).color(c.danger));
                            if ui.button(pick("Close", "Cerrar")).clicked() {
                                close = true;
                            }
                        }
                        Some(CommitmentsState::Applying) => {
                            ui.horizontal(|ui| {
                                ui.add(egui::Spinner::new());
                                ui.label(pick("Creating the tasks…", "Creando las tareas…"));
                            });
                        }
                        Some(CommitmentsState::Applied(n)) => {
                            ui.label(RichText::new(format!(
                                "{n} {}",
                                pick("tasks created in Iurefficient.", "tareas creadas en Iurefficient.")
                            )).color(c.text));
                            if ui.button(pick("Close", "Cerrar")).clicked() {
                                close = true;
                            }
                        }
                        Some(CommitmentsState::Ready { items, case_id }) => {
                            let rows = rows.get_or_insert_with(|| {
                                items
                                    .iter()
                                    .map(|i| CommitRow {
                                        include: true,
                                        due_text: i.due_date.as_deref().and_then(|d| d.get(..10)).unwrap_or("").to_string(),
                                        item: i.clone(),
                                    })
                                    .collect()
                            });
                            if rows.is_empty() {
                                ui.label(pick(
                                    "Iurefficient found no commitments in these minutes.",
                                    "Iurefficient no encontró compromisos en esta minuta.",
                                ));
                                if ui.button(pick("Close", "Cerrar")).clicked() {
                                    close = true;
                                }
                            } else {
                                ui.label(RichText::new(pick(
                                    "Commitments found in the minutes. Check the ones to turn into tasks and fix the title or date if needed.",
                                    "Compromisos encontrados en la minuta. Marca los que se vuelven tareas y corrige el título o la fecha si hace falta.",
                                )).color(c.text));
                                let mut bad_date = false;
                                egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                                    for (i, r) in rows.iter_mut().enumerate() {
                                        ui.push_id(i, |ui| {
                                            ui.horizontal(|ui| {
                                                ui.checkbox(&mut r.include, "")
                                                    .on_hover_text(pick("Create this task", "Crear esta tarea"));
                                                ui.add_enabled(
                                                    r.include,
                                                    egui::TextEdit::singleline(&mut r.item.title)
                                                        .desired_width(260.0)
                                                        .hint_text(pick("Task title", "Título de la tarea")),
                                                );
                                                ui.add_enabled(
                                                    r.include,
                                                    egui::TextEdit::singleline(&mut r.due_text)
                                                        .desired_width(96.0)
                                                        .hint_text(pick("YYYY-MM-DD", "AAAA-MM-DD")),
                                                )
                                                .on_hover_text(r.item.due_hint.clone().unwrap_or_else(|| {
                                                    pick("Due date (optional)", "Fecha límite (opcional)").to_string()
                                                }));
                                            });
                                            if let Some(who) = r.item.assignee_name.as_deref().filter(|w| !w.is_empty()) {
                                                let note = if r.item.assigned_to_id.is_some() {
                                                    pick("assigned in Iurefficient", "asignada en Iurefficient")
                                                } else {
                                                    pick("not a user of the instance: unassigned", "no es usuario de la instancia: sin asignar")
                                                };
                                                ui.label(small(ui, format!("{} {who} · {note}", pick("For", "Para"))));
                                            }
                                            let d = r.due_text.trim();
                                            if r.include && !d.is_empty() && NaiveDate::parse_from_str(d, "%Y-%m-%d").is_err() {
                                                bad_date = true;
                                                ui.label(small(ui, pick("That date is not valid.", "Esa fecha no es válida.")).color(c.danger));
                                            }
                                        });
                                    }
                                });
                                let mut case = case_id.clone();
                                if case.is_none() {
                                    ui.separator();
                                    let l = ui.label(
                                        RichText::new(format!(
                                            "{} {}",
                                            pick("The tasks go in a", "Las tareas van en un"),
                                            one.to_lowercase()
                                        ))
                                        .color(c.text_muted),
                                    );
                                    let r = ui
                                        .add(egui::TextEdit::singleline(query).desired_width(f32::INFINITY).hint_text("241/2026, Acme…"))
                                        .labelled_by(l.id);
                                    // F9: las tareas van donde vive la minuta: solo se busca ahí.
                                    if r.changed() {
                                        app.session.iure_search_targets_in(query, instance.as_deref());
                                    }
                                    let (_, found, busy) = app.session.iure_targets();
                                    let found: Vec<LinkTarget> =
                                        found.iter().filter(|t| t.kind == TargetKind::Case).cloned().collect();
                                    if busy {
                                        ui.add(egui::Spinner::new());
                                    }
                                    egui::ScrollArea::vertical().id_salt("commit-cases").max_height(140.0).show(ui, |ui| {
                                        for t in &found {
                                            let sel = picked.as_ref().is_some_and(|p| p.id == t.id);
                                            if ui.selectable_label(sel, format!("{one} · {}", t.label)).clicked() {
                                                *picked = Some(t.clone());
                                            }
                                        }
                                    });
                                    case = picked.as_ref().map(|p| p.id.clone());
                                }
                                let chosen: Vec<Commitment> = rows
                                    .iter()
                                    .filter(|r| r.include && !r.item.title.trim().is_empty())
                                    .map(|r| {
                                        let d = r.due_text.trim();
                                        Commitment {
                                            title: r.item.title.trim().to_string(),
                                            due_date: NaiveDate::parse_from_str(d, "%Y-%m-%d").ok().map(|x| x.to_string()),
                                            ..r.item.clone()
                                        }
                                    })
                                    .collect();
                                ui.label(small(
                                    ui,
                                    pick(
                                        "Sent to your Iurefficient instance: the chosen commitments.",
                                        "Se envía a tu instancia de Iurefficient: los compromisos elegidos.",
                                    ),
                                ));
                                ui.horizontal(|ui| {
                                    let label = format!("{} ({})", pick("Create tasks", "Crear tareas"), chosen.len());
                                    let can = !chosen.is_empty() && case.is_some() && !bad_date;
                                    let clicked =
                                        ui.add_enabled_ui(can, |ui| iurefficient_ui::primary_button(ui, &label)).inner.clicked();
                                    if clicked {
                                        match app.session.iure_apply_commitments(doc, chosen.clone(), case.clone()) {
                                            Ok(()) => {}
                                            Err(e) => err = Some(e),
                                        }
                                    }
                                    if ui.button(pick("Cancel", "Cancelar")).clicked() {
                                        close = true;
                                    }
                                });
                            }
                        }
                    }
                }
                Dialog::Task { msg, form, due_text } => {
                    field(ui, pick("Title", "Título"), &mut form.title);
                    let l = ui.label(RichText::new(pick("Notes", "Notas")).color(c.text_muted));
                    ui.add(egui::TextEdit::multiline(&mut form.notes).desired_rows(3).desired_width(f32::INFINITY)).labelled_by(l.id);
                    ui.label(RichText::new(pick("Due", "Vence")).color(c.text_muted));
                    ui.horizontal_wrapped(|ui| {
                        let opts = [
                            (pick("Today", "Hoy"), Some(today)),
                            (pick("Tomorrow", "Mañana"), Some(today + Duration::days(1))),
                            (pick("In 2 days", "En 2 días"), Some(today + Duration::days(2))),
                            (pick("Next Monday", "El lunes"), Some(next_monday(today))),
                            (pick("In a week", "En una semana"), Some(today + Duration::days(7))),
                            (pick("No date", "Sin fecha"), None),
                        ];
                        for (label, day) in opts {
                            if ui.selectable_label(form.due == day, label).clicked() {
                                form.due = day;
                                *due_text = day.map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_default();
                            }
                        }
                    });
                    let l = ui.label(small(ui, pick("Or a date (YYYY-MM-DD)", "O una fecha (AAAA-MM-DD)")));
                    let r = ui.add(egui::TextEdit::singleline(due_text).desired_width(120.0)).labelled_by(l.id);
                    if r.changed() {
                        form.due = NaiveDate::parse_from_str(due_text.trim(), "%Y-%m-%d").ok();
                    }
                    if !due_text.trim().is_empty() && form.due.is_none() {
                        ui.label(RichText::new(pick("That date is not valid.", "Esa fecha no es válida.")).color(c.danger));
                    }
                    if form.case_id.is_some() {
                        let mut keep = true;
                        ui.checkbox(&mut keep, pick("In the project of this email", "En el proyecto de este correo"));
                        if !keep {
                            form.case_id = None;
                        }
                    }
                    ui.horizontal(|ui| {
                        if ui.button(pick("Create task", "Crear tarea")).clicked() {
                            match app.session.iure_create_task(*msg, form.clone()) {
                                Ok(()) => close = true,
                                Err(e) => err = Some(e),
                            }
                        }
                        if ui.button(pick("Cancel", "Cancelar")).clicked() {
                            close = true;
                        }
                    });
                }
            }
        });
    if let Some(e) = err {
        app.notice(Notice::error(e));
    }
    if open && !close {
        app.iure.dialog = Some(d);
    } else if matches!(d, Dialog::Commitments { .. }) {
        app.session.iure_close_commitments();
    }
}

/// Campana de avisos del riel.
pub fn bell(app: &mut DeskApp, ctx: &Context) {
    if !app.iure.bell_open {
        return;
    }
    let mut open = true;
    let mut mark: Option<(bool, String, Option<String>, Option<String>)> = None;
    let mut all = false;
    let feed = app.session.iure_feed().clone();
    egui::Window::new(pick("Iurefficient notifications", "Avisos de Iurefficient"))
        .id(egui::Id::unique("iure-bell"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(340.0)
        .anchor(egui::Align2::RIGHT_TOP, vec2(-12.0, crate::header::height(ctx) + 6.0))
        .show(ctx, |ui| {
            let c = theme::colors(ui);
            if feed.items.is_empty() {
                ui.label(RichText::new(pick("Nothing new.", "Nada nuevo.")).color(c.text_muted));
            }
            egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                for i in &feed.items {
                    let r = ui
                        .horizontal(|ui| {
                            let (dot, _) = ui.allocate_exact_size(vec2(8.0, 8.0), egui::Sense::hover());
                            if !i.read {
                                ui.painter().circle_filled(dot.center(), 3.5, c.accent);
                            }
                            ui.vertical(|ui| {
                                let t = RichText::new(&i.title).color(c.text);
                                ui.label(if i.read { t } else { t.strong() });
                                if let Some(m) = &i.message {
                                    ui.add(egui::Label::new(small(ui, m)).wrap());
                                }
                            });
                        })
                        .response
                        .interact(egui::Sense::click());
                    iurefficient_ui::a11y::button(&r, &i.title);
                    if r.clicked() {
                        mark = Some((i.mention, i.id.clone(), i.link.clone(), i.instance.clone()));
                    }
                    ui.add_space(4.0);
                }
            });
            if feed.unread > 0 && ui.button(pick("Mark all as read", "Marcar todo como leído")).clicked() {
                all = true;
            }
        });
    if let Some((mention, id, link, host)) = mark {
        app.session.iure_mark_read(mention, &id);
        // F9.6: la web de la instancia del aviso.
        if let (Some(l), Some(base)) = (link, app.session.iure_web_url_for(host.as_deref())) {
            let url = if l.starts_with("https://") { l } else { format!("{}{}", base.trim_end_matches('/'), l) };
            crate::open_url(&url);
        }
    }
    if all {
        app.session.iure_mark_all_read();
    }
    if !open {
        app.iure.bell_open = false;
    }
}

/// Avisos sin leer en el panel «Hoy» (hasta dos).
pub fn today_items(app: &mut DeskApp, ui: &mut Ui) {
    let items: Vec<_> = app.session.iure_feed().items.iter().filter(|i| !i.read).take(2).cloned().collect();
    if items.is_empty() {
        return;
    }
    let c = theme::colors(ui);
    ui.add_space(4.0);
    for i in items {
        let r = ui
            .horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (r, _) = ui.allocate_exact_size(vec2(14.0, 14.0), egui::Sense::hover());
                iurefficient_ui::icons::paint(ui.painter(), r, Icon::Bell, c.accent, c.accent);
                let w = ui.available_width();
                let g = iurefficient_ui::widgets::text::elided(ui, &i.title, theme::body_font(ui.ctx()), c.text, w);
                ui.label(egui::WidgetText::Galley(g));
            })
            .response
            .interact(egui::Sense::click());
        iurefficient_ui::a11y::button(&r, &i.title);
        if r.clicked() {
            app.iure.bell_open = true;
        }
    }
}

/// F9.6: las instancias de Iurefficient (solo con más de una o alguna registrada sin conectar):
/// estado, cuál es la principal, alias y quitar.
fn instances(app: &mut DeskApp, ui: &mut Ui) {
    let list = app.session.iure_instance_list();
    if list.len() < 2 {
        return;
    }
    let c = theme::colors(ui);
    ui.label(RichText::new(pick("Instances", "Instancias")).color(c.text_muted));
    let mut act: Option<(u8, String)> = None;
    for i in &list {
        egui::Frame::new()
            .fill(c.surface_alt)
            .stroke(Stroke::new(1.0, c.separator))
            .corner_radius(6)
            .inner_margin(egui::Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let editing = app.iure.alias_edit.as_ref().is_some_and(|(h, _)| *h == i.host);
                    if editing {
                        if let Some((_, text)) = app.iure.alias_edit.as_mut() {
                            let r = ui.add(
                                egui::TextEdit::singleline(text)
                                    .desired_width(160.0)
                                    .hint_text(pick("Short name", "Nombre corto")),
                            );
                            iurefficient_ui::a11y::label(&r, pick("Instance name", "Nombre de la instancia"));
                            r.request_focus();
                            if r.lost_focus() {
                                act = Some((
                                    if ui.input(|k| k.key_pressed(egui::Key::Escape)) { 4 } else { 3 },
                                    i.host.clone(),
                                ));
                            }
                        }
                    } else {
                        ui.label(RichText::new(i.label()).strong().color(c.text));
                    }
                    let who =
                        if i.alias.trim().is_empty() { i.email.clone() } else { format!("{} · {}", i.host, i.email) };
                    ui.label(small(ui, &who));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let sure = app.iure.forget.as_deref() == Some(i.host.as_str());
                        let forget = if sure {
                            pick("Remove? Click again", "¿Quitar? Otro clic")
                        } else {
                            pick("Remove", "Quitar")
                        };
                        if ui.small_button(forget).clicked() {
                            act = Some((if sure { 1 } else { 5 }, i.host.clone()));
                        }
                        if !editing && ui.small_button(pick("Rename", "Renombrar")).clicked() {
                            app.iure.alias_edit = Some((i.host.clone(), i.alias.clone()));
                        }
                        if i.primary {
                            ui.label(RichText::new(format!("✓ {}", pick("Main", "Principal"))).color(c.accent));
                        } else if ui.small_button(pick("Make main", "Hacer principal")).clicked() {
                            act = Some((2, i.host.clone()));
                        }
                        let (txt, col) = if i.status.is_ready() {
                            (pick("Connected", "Conectada").to_string(), c.success)
                        } else {
                            (i.status.label().get().to_string(), c.text_muted)
                        };
                        ui.label(RichText::new(txt).color(col).small());
                    });
                });
            });
        ui.add_space(3.0);
    }
    ui.label(small(ui, pick(
        "The main instance is the one the side panel, linking and creating use; the others bring their agenda, tasks and notifications. The list is shared with the other Iurefficient apps.",
        "La principal es la que usan el panel, vincular y crear; las demás traen su agenda, tareas y avisos. La lista se comparte con las demás apps de Iurefficient.",
    )));
    ui.add_space(6.0);
    let Some((what, host)) = act else { return };
    let r = match what {
        1 => {
            app.iure.forget = None;
            app.session.iure_forget(&host)
        }
        2 => app.session.iure_make_primary(&host),
        3 => {
            let text = app.iure.alias_edit.take().map(|(_, t)| t).unwrap_or_default();
            app.session.iure_set_alias(&host, &text)
        }
        4 => {
            app.iure.alias_edit = None;
            Ok(())
        }
        _ => {
            app.iure.forget = Some(host);
            Ok(())
        }
    };
    if let Err(t) = r {
        app.notice(iuredesk_engine::Notice::error(t));
    }
}

/// Sección «Iurefficient» de Ajustes.
pub fn settings_section(app: &mut DeskApp, ui: &mut Ui) {
    let c = theme::colors(ui);
    section_label(ui, "Iurefficient");
    let st = app.session.iure_status().clone();
    let (sev, show_login) = match &st {
        IureStatus::Ready { .. } => (Severity::Success, false),
        IureStatus::TermsRequired { .. } => (Severity::Warning, false),
        IureStatus::Offline { .. } | IureStatus::Connecting => (Severity::Info, false),
        IureStatus::Expired { .. } | IureStatus::NotConfigured | IureStatus::Disabled => (Severity::Info, true),
    };
    let label = st.label();
    let mut b = Banner::new(sev, label.get());
    if matches!(st, IureStatus::TermsRequired { .. }) {
        b = b.action(pick("Open Iurefficient", "Abrir Iurefficient"));
    } else if matches!(st, IureStatus::Offline { .. }) {
        b = b.action(pick("Retry", "Reintentar"));
    }
    if b.show(ui).action {
        if matches!(st, IureStatus::TermsRequired { .. }) {
            if let Some(u) = app.session.iure_web_url() {
                crate::open_url(&u);
            }
        } else {
            app.session.iure_retry();
        }
    }
    if matches!(st, IureStatus::TermsRequired { .. })
        && ui.button(pick("I accepted them, retry", "Ya los acepté, reintentar")).clicked()
    {
        app.session.iure_retry();
    }
    ui.add_space(4.0);
    instances(app, ui);
    if show_login && !app.iure.login_open && ui.button(pick("Sign in…", "Iniciar sesión…")).clicked() {
        app.iure.login_open = true;
        let (d, e) = app.session.iure_login_hint();
        app.iure.domain = d;
        app.iure.email = e;
        app.session.iure_login_reset();
    }
    let ready = matches!(st, IureStatus::Ready { .. });
    if ready && !app.iure.login_open && ui.button(pick("Add another instance…", "Agregar otra instancia…")).clicked()
    {
        app.iure.login_open = true;
        app.iure.adding = true;
        app.iure.domain.clear();
        app.iure.email = app.session.iure_login_hint().1;
        app.session.iure_login_reset();
    }
    if app.iure.login_open && app.session.iure_login_state().done {
        app.iure.login_open = false;
        app.iure.adding = false;
        app.session.iure_login_reset();
    }
    if app.iure.login_open && (!ready || app.iure.adding) {
        let ls = app.session.iure_login_state().clone();
        egui::Frame::new()
            .fill(c.surface_alt)
            .stroke(Stroke::new(1.0, c.separator))
            .corner_radius(8)
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if ls.needs_totp {
                    let l = ui.label(pick("Two-step verification code", "Código de verificación en dos pasos"));
                    let r = ui.add(egui::TextEdit::singleline(&mut app.iure.totp).desired_width(140.0)).labelled_by(l.id);
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if (ui.add_enabled(!ls.busy, egui::Button::new(pick("Verify", "Verificar"))).clicked() || enter)
                        && !app.iure.totp.trim().is_empty()
                    {
                        let code = std::mem::take(&mut app.iure.totp);
                        app.session.iure_verify_totp(&code);
                    }
                } else {
                    field(ui, pick("Instance", "Instancia"), &mut app.iure.domain);
                    field(ui, pick("Email", "Correo"), &mut app.iure.email);
                    let l = ui.label(RichText::new(pick("Password", "Contraseña")).color(c.text_muted));
                    crate::widgets::secret_field(ui, &mut app.iure.password, "iure-password", "", f32::INFINITY).labelled_by(l.id);
                    ui.label(small(ui, pick(
                        "The session (never the password) is kept in the system keyring and shared with the other Iurefficient apps.",
                        "La sesión (nunca la contraseña) se guarda en el llavero del sistema y se comparte con las demás apps de Iurefficient.",
                    )));
                    let ok = !ls.busy && !app.iure.domain.trim().is_empty() && !app.iure.email.trim().is_empty() && !app.iure.password.is_empty();
                    ui.horizontal(|ui| {
                        if ui.add_enabled(ok, egui::Button::new(pick("Sign in", "Iniciar sesión"))).clicked() {
                            let pw = std::mem::take(&mut app.iure.password);
                            let (d, e) = (app.iure.domain.clone(), app.iure.email.clone());
                            app.session.iure_login(&d, &e, &pw);
                        }
                        if ui.button(pick("Cancel", "Cancelar")).clicked() {
                            app.iure.login_open = false;
                            app.iure.adding = false;
                            app.iure.password.clear();
                            app.session.iure_login_reset();
                        }
                    });
                }
                if ls.busy {
                    ui.add(egui::Spinner::new());
                }
                if let Some(e) = &ls.error {
                    ui.label(RichText::new(e.get()).color(c.danger));
                }
            });
    }
    if ready {
        if !app.iure.adding {
            app.iure.login_open = false;
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new(pick("Check notifications every", "Consultar avisos cada")).color(c.text));
            let mut mins = app.session.prefs.iure_poll_secs / 60;
            if ui.add(egui::DragValue::new(&mut mins).range(1..=60).suffix(" min")).changed() {
                app.session.prefs.iure_poll_secs = mins.clamp(1, 60) * 60;
                app.session.save_prefs();
            }
        });
    }
    ui.add_space(14.0);
}
