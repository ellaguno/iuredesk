//! Redactor: De (identidad), Para/CC/CCO con burbujas y autocompletado de contactos, asunto,
//! el editor de la suite (S1.27: `iure-doc-ui`, lo de IureEditor 2.0; [`crate::md_body`]), adjuntos (selector de archivos del portal
//! y arrastrar y soltar), firma, envío con «Deshacer», envío programado y guardado automático en
//! «Borradores».

use std::path::PathBuf;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use egui::{Align, Context, Key, Layout, Modifiers, RichText, Sense, Stroke, Ui, vec2};
use iuredesk_engine::compose::{ComposeKind, SendWarning, parse_schedule, schedule_presets, send_warnings};
use iuredesk_engine::iuredesk_compose::{Attachment, parse_address, signature, split_addresses};
use iuredesk_engine::{ComposeDraft, JobOutput, Notice, Outcome, Text};
use iuredesk_model::account::Identity;
use iuredesk_model::{AccountId, Mailbox};
use iurefficient_ui::{Icon, icons, pick, primary_button, theme};

use crate::app::DeskApp;
use crate::md_body::MdBody;
use crate::widgets::human_size;

/// Guardado automático tras este tiempo sin escribir.
const AUTOSAVE_AFTER: Duration = Duration::from_secs(4);
/// Sugerencias de contactos que se muestran.
const SUGGESTIONS: usize = 6;

/// Archivos elegidos en el selector (resultado de fondo).
pub(crate) struct PickedFiles {
    pub window: u64,
    pub paths: Vec<PathBuf>,
}

/// «Insertar imagen…»: la imagen elegida, ya preparada (o por qué no se pudo).
pub(crate) struct PickedImage {
    pub window: u64,
    pub image: Option<Result<crate::compose_images::Prepared, String>>,
}

/// UX-28: destinatario que se arrastra entre Para, CC y CCO (de una misma ventana).
#[derive(Clone, Debug)]
struct DragRecipient {
    window: u64,
    from: Field,
    addr: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    To,
    Cc,
    Bcc,
}

#[derive(Default)]
struct Suggest {
    field: Option<Field>,
    /// F5.1: grupos (nombre y sus direcciones), antes de las personas.
    groups: Vec<(String, Vec<Mailbox>)>,
    items: Vec<Mailbox>,
    idx: usize,
    /// Texto de la sugerencia y generación de la libreta global con la que se calculó (si llega
    /// algo nuevo del directorio, se recalcula).
    query: String,
    generation: u64,
}

impl Suggest {
    /// Sugerencias en total (grupos y personas).
    fn len(&self) -> usize {
        self.groups.len().saturating_add(self.items.len())
    }

    /// Las direcciones de la sugerencia `k` (un grupo da todas las suyas).
    fn take(&self, k: usize) -> Option<Vec<Mailbox>> {
        match self.groups.get(k) {
            Some((_, members)) => Some(members.clone()),
            None => self.items.get(k.checked_sub(self.groups.len())?).cloned().map(|m| vec![m]),
        }
    }
}

/// Una ventana de redacción.
pub struct ComposeWindow {
    pub id: u64,
    pub cd: ComposeDraft,
    pub(crate) editor: MdBody,
    /// Panel ✦ (F4.2).
    pub(crate) ai: crate::assistant::ComposeAi,
    inputs: [String; 3],
    show_cc: bool,
    /// Tab en el asunto: el foco pasa al mensaje en el cuadro siguiente (cuando egui ya movió el
    /// suyo).
    focus_body_next: bool,
    link_url: Option<String>,
    sched: Option<(String, String)>,
    dirty_since: Option<Instant>,
    pub open: bool,
    suggest: Suggest,
    want_suggest: Option<(Field, String)>,
    error: Option<String>,
    /// Avisos antes de enviar (adjunto olvidado, «Responder a todos» a muchos) y el envío que
    /// esperan; cualquier cambio los quita.
    warn: Option<(Vec<SendWarning>, Act)>,
    /// «Enviar de todos modos»: el próximo envío no vuelve a avisar.
    warn_ok: bool,
    /// Cuadros desde que se abrió: en los primeros se pone el foco donde se escribe (el mensaje
    /// al responder o reenviar; «Para» en uno nuevo) mientras nada lo tenga. Una sola petición
    /// se perdía en el pase de medida de la ventana recién creada (dueño 2026-11-26).
    cursor_init: u8,
    /// Plantillas (F5.3).
    pub(crate) templates: crate::rules_ui::ComposeTemplates,
    /// F5.4: «Firmar» / «Cifrar».
    pub(crate) security: crate::security_ui::ComposeSecurity,
    /// En su propia ventana del sistema, maximizada (para escribir a sus anchas, fuera de los
    /// límites de IureDesk).
    pub(crate) own_window: bool,
    /// Imágenes pegadas o soltadas en el cuerpo, hasta pasar al borrador.
    images: std::sync::Arc<crate::compose_images::ComposeImages>,
    /// Markdown que se inserta en el cursor en el siguiente cuadro («Insertar imagen…»).
    pending_insert: Option<String>,
}

/// Cuadros en que se insiste en poner el foco al abrir el redactor.
const FOCUS_FRAMES: u8 = 6;

#[derive(Clone)]
enum Act {
    Send,
    Schedule(DateTime<Utc>),
    SaveDraft,
    Close,
    Discard,
    Attach,
    InsertImage,
    Signature,
    Identity(AccountId, Identity),
}

impl ComposeWindow {
    pub fn new(id: u64, cd: ComposeDraft) -> Self {
        let doc = MdBody::from_rich(&cd.draft.body);
        let show_cc = !cd.draft.cc.is_empty() || !cd.draft.bcc.is_empty();
        ComposeWindow {
            id,
            cd,
            editor: doc,
            ai: Default::default(),
            inputs: Default::default(),
            show_cc,
            focus_body_next: false,
            link_url: None,
            images: Default::default(),
            pending_insert: None,
            sched: None,
            dirty_since: None,
            open: true,
            suggest: Suggest::default(),
            want_suggest: None,
            error: None,
            warn: None,
            warn_ok: false,
            cursor_init: 0,
            templates: Default::default(),
            security: Default::default(),
            own_window: false,
        }
    }

    fn title(&self) -> String {
        let base = match self.cd.kind {
            ComposeKind::New => pick("New message", "Nuevo mensaje"),
            ComposeKind::Reply => pick("Reply", "Responder"),
            ComposeKind::ReplyAll => pick("Reply all", "Responder a todos"),
            ComposeKind::Forward => pick("Forward", "Reenviar"),
        };
        let s = self.cd.draft.subject.trim();
        if s.is_empty() { base.to_string() } else { format!("{base}: {s}") }
    }

    fn list(&mut self, f: Field) -> &mut Vec<Mailbox> {
        match f {
            Field::To => &mut self.cd.draft.to,
            Field::Cc => &mut self.cd.draft.cc,
            Field::Bcc => &mut self.cd.draft.bcc,
        }
    }

    /// UX-28: lleva un destinatario de un campo a otro (si ya estaba en el destino, solo se
    /// quita del origen). `false` si no estaba en el origen o es el mismo campo.
    fn move_recipient(&mut self, from: Field, to: Field, addr: &str) -> bool {
        if from == to {
            return false;
        }
        let src = self.list(from);
        let Some(pos) = src.iter().position(|m| m.addr.eq_ignore_ascii_case(addr)) else { return false };
        let m = src.remove(pos);
        let dst = self.list(to);
        if !dst.iter().any(|x| x.addr.eq_ignore_ascii_case(&m.addr)) {
            dst.push(m);
        }
        true
    }

    fn input(&mut self, f: Field) -> &mut String {
        let [to, cc, bcc] = &mut self.inputs;
        match f {
            Field::To => to,
            Field::Cc => cc,
            Field::Bcc => bcc,
        }
    }

    /// Abre los avisos de envío como al pulsar «Enviar» (capturas).
    pub(crate) fn demo_warn(&mut self) {
        let ws = send_warnings(&self.cd);
        if !ws.is_empty() {
            self.warn = Some((ws, Act::Send));
        }
    }

    pub(crate) fn touch(&mut self) {
        self.dirty_since = Some(Instant::now());
        self.error = None;
        self.warn = None;
    }

    /// Pasa a burbujas lo escrito en un campo de direcciones.
    fn commit_field(&mut self, f: Field) {
        let text = std::mem::take(self.input(f));
        for t in split_addresses(&text) {
            let m = parse_address(&t).unwrap_or_else(|_| Mailbox::addr(t.as_str()));
            let list = self.list(f);
            if !list.iter().any(|x| x.addr.eq_ignore_ascii_case(&m.addr)) && list.len() < iuredesk_model::MAX_RECIPIENTS
            {
                list.push(m);
            }
        }
    }

    /// Lleva lo que hay en pantalla al borrador (destinatarios a medio escribir y el cuerpo).
    pub(crate) fn commit(&mut self) {
        for f in [Field::To, Field::Cc, Field::Bcc] {
            self.commit_field(f);
        }
        self.cd.draft.body = self.editor.to_rich();
        // Los dibujos de un envío anterior (si falló o se deshizo) no se quedan como adjuntos, ni
        // las imágenes del cuerpo que se borraron del texto.
        let used = self.cd.draft.body.content_ids();
        self.cd.draft.attachments.retain(|a| match &a.kind {
            iuredesk_engine::iuredesk_compose::AttachmentKind::Inline { content_id } => {
                !content_id.starts_with(crate::md_body::DRAW_CID)
                    && (!content_id.starts_with(crate::compose_images::BODY_CID)
                        || used.iter().any(|u| u.eq_ignore_ascii_case(content_id)))
            }
            _ => true,
        });
    }

    /// Al enviar: los diagramas y fórmulas como imágenes en línea (el borrador guarda su código).
    fn embed_drawings(&mut self) {
        let (md, drawings) = crate::md_body::drawings_to_images(&self.editor.text);
        if drawings.is_empty() {
            return;
        }
        let sizes: std::collections::HashMap<String, (u32, u32)> =
            drawings.iter().map(|d| (d.cid.clone(), d.size)).collect();
        let mut body = crate::md_body::md_to_rich(&md);
        crate::md_body::size_drawings(&mut body.blocks, &sizes);
        self.cd.draft.body = body;
        for d in drawings {
            self.cd.draft.attachments.push(Attachment::inline_image(
                format!("{}.png", d.cid.split('@').next().unwrap_or("dibujo")),
                "image/png",
                d.cid,
                d.png,
            ));
        }
    }

    /// Añade archivos como adjuntos.
    pub fn attach(&mut self, paths: &[PathBuf]) {
        for p in paths.iter().take(100) {
            if p.is_file()
                && !self
                    .cd
                    .draft
                    .attachments
                    .iter()
                    .any(|a| a.source == iuredesk_engine::iuredesk_compose::AttachmentSource::Path(p.clone()))
            {
                self.cd.draft.attachments.push(Attachment::file(p.clone()));
            }
        }
        self.touch();
    }
}

fn is_valid(m: &Mailbox) -> bool {
    iuredesk_engine::iuredesk_compose::address::validate_address(&m.addr).is_ok()
}

/// Dibuja todas las ventanas de redacción abiertas y atiende lo que pidan.
pub fn show_all(app: &mut DeskApp, ctx: &Context) {
    if app.composers.is_empty() {
        return;
    }
    let identities = app.session.identities();
    let presets: Vec<(Text, DateTime<Utc>)> = schedule_presets(app.session.now(), app.session.zone());
    let mut acts: Vec<(usize, Act)> = Vec::new();
    crate::assistant::compose_sync(app);
    let env = BodyEnv {
        store: app.session.store().clone(),
        speller: crate::pim::speller(app),
        layout: crate::note_preview::layout_of(app.session.prefs.mindmap_layout),
        signature_images: app.session.signature_image_sources(),
    };
    for (i, w) in app.composers.iter_mut().enumerate() {
        let mut open = w.open;
        let mut mine = Vec::new();
        if w.own_window {
            // Ventana propia del sistema: se abre maximizada y se mueve, cambia de tamaño o va a
            // otra pantalla como cualquier ventana. Cerrarla es cerrar el redactor (guarda el
            // borrador).
            let builder = egui::ViewportBuilder::default()
                .with_title(format!("{} — IureDesk", w.title()))
                .with_app_id(iuredesk_desktop::launch::window_app_id())
                .with_inner_size([1000.0, 760.0])
                .with_min_inner_size([520.0, 420.0])
                .with_maximized(true)
                .with_resizable(true);
            let vid = egui::ViewportId::from_hash_of(("iuredesk-compose", w.id));
            ctx.show_viewport_immediate(vid, builder, |ui, class| {
                if class == egui::ViewportClass::EmbeddedWindow {
                    // Sin ventanas del sistema (pruebas): dentro de IureDesk.
                    ui.set_min_size(vec2(720.0, 560.0));
                    header(ui, w, true, &mut mine);
                    form(ui, w, &identities, &presets, &env, &mut mine);
                    return;
                }
                if ui.ctx().input(|i| i.viewport().close_requested()) {
                    open = false;
                }
                // Lo soltado sobre esta ventana es para este mensaje (cada ventana del sistema
                // recibe lo suyo: la principal no lo ve).
                let dropped = take_dropped(ui.ctx());
                if !dropped.is_empty() {
                    w.attach(&dropped);
                }
                egui::CentralPanel::default().show(ui, |ui| {
                    header(ui, w, false, &mut mine);
                    form(ui, w, &identities, &presets, &env, &mut mine);
                });
            });
        } else {
            // Barra de título propia: el título, maximizar y cerrar juntos (la de egui no admite
            // más botones).
            egui::Window::new(w.title())
                .id(egui::Id::unique(("compose", w.id)))
                .title_bar(false)
                .min_size([420.0, 340.0])
                .collapsible(false)
                // En pantallas anchas no crece a todo lo ancho: los campos piden ancho infinito.
                .default_size([720.0, 600.0])
                .max_width(compose_max_width(ctx))
                .show(ctx, |ui| {
                    header(ui, w, true, &mut mine);
                    form(ui, w, &identities, &presets, &env, &mut mine);
                });
        }
        if !open {
            mine.push(Act::Close);
        }
        acts.extend(mine.into_iter().map(|a| (i, a)));
    }
    // Sugerencias pedidas en este cuadro (se ven en el siguiente).
    for w in &mut app.composers {
        if let Some((f, q)) = w.want_suggest.take() {
            app.session.suggest_prepare(&q);
            w.suggest = Suggest {
                field: Some(f),
                groups: app.session.suggest_groups(&q, 3),
                items: app.session.suggest_addresses(&q, SUGGESTIONS),
                idx: 0,
                generation: app.session.directory_generation(),
                query: q,
            };
            ctx.request_repaint();
        } else if w.suggest.field.is_some() && w.suggest.generation != app.session.directory_generation() {
            // Llegó la libreta global: se suman sus nombres sin mover la selección.
            w.suggest.items = app.session.suggest_addresses(&w.suggest.query, SUGGESTIONS);
            w.suggest.idx = w.suggest.idx.min(w.suggest.items.len().saturating_sub(1));
            w.suggest.generation = app.session.directory_generation();
            ctx.request_repaint();
        }
    }
    for (i, act) in acts {
        run_act(app, ctx, i, act);
    }
    crate::assistant::compose_pump(app);
    crate::rules_ui::template_pump(app);
    // Guardado automático (solo local) tras unos segundos sin escribir.
    let mut autosave = Vec::new();
    for (i, w) in app.composers.iter().enumerate() {
        if let Some(t) = w.dirty_since {
            if t.elapsed() >= AUTOSAVE_AFTER {
                autosave.push(i);
            } else {
                ctx.request_repaint_after(AUTOSAVE_AFTER.saturating_sub(t.elapsed()));
            }
        }
    }
    for i in autosave {
        if let Some(w) = app.composers.get_mut(i) {
            w.dirty_since = None;
            w.commit();
            if !w.cd.is_blank() {
                let _ = app.session.save_draft(&mut w.cd, false);
            }
        }
    }
    app.composers.retain(|w| w.open);
}

fn run_act(app: &mut DeskApp, ctx: &Context, i: usize, act: Act) {
    let Some(w) = app.composers.get_mut(i) else { return };
    match act {
        Act::Send | Act::Schedule(_) => {
            w.commit();
            w.embed_drawings();
            w.cd.draft.send_at = match act {
                Act::Schedule(t) => Some(t),
                _ => None,
            };
            if let Some(bad) = w.cd.draft.all_recipients().into_iter().find(|m| !is_valid(m)) {
                w.error = Some(format!(
                    "{} «{}»",
                    pick("This address doesn't look right:", "Esta dirección no parece correcta:"),
                    bad.addr
                ));
                return;
            }
            if !std::mem::take(&mut w.warn_ok) {
                let ws = send_warnings(&w.cd);
                if !ws.is_empty() {
                    w.warn = Some((ws, act.clone()));
                    return;
                }
            }
            w.warn = None;
            let cd = w.cd.clone();
            match app.session.send(&cd) {
                Ok(out) => {
                    w.open = false;
                    app.outcome(ctx, out);
                }
                Err(e) => {
                    if let Some(w) = app.composers.get_mut(i) {
                        w.error = Some(e.text().get().to_string());
                    }
                }
            }
        }
        Act::SaveDraft | Act::Close => {
            w.commit();
            let explicit = matches!(act, Act::SaveDraft);
            if w.cd.is_blank() {
                if let Some(saved) = w.cd.saved.take() {
                    app.session.discard_message(saved);
                }
                w.open = false;
                return;
            }
            let mut cd = w.cd.clone();
            match app.session.save_draft(&mut cd, true) {
                Ok(_) => {
                    w.open = false;
                    app.notice(Notice::success("Draft saved in Drafts", "Borrador guardado en Borradores"));
                }
                Err(e) => {
                    if explicit {
                        w.error = Some(e.text().get().to_string());
                    } else {
                        w.open = false;
                        app.notice(Notice::error(e.text()));
                    }
                }
            }
        }
        Act::Discard => {
            if let Some(saved) = w.cd.saved.take() {
                app.session.discard_message(saved);
            }
            w.open = false;
            app.notice(Notice::info("Message discarded", "Mensaje descartado"));
        }
        Act::InsertImage => {
            let window = w.id;
            app.session.spawn_blocking(move || {
                let path = rfd::FileDialog::new()
                    .set_title(pick("Insert image", "Insertar imagen"))
                    .add_filter(pick("Images", "Imágenes"), &["png", "jpg", "jpeg", "gif", "webp", "bmp"])
                    .pick_file();
                let image = path.map(|p| crate::compose_images::prepare_file(&p));
                JobOutput::Custom(Box::new(PickedImage { window, image }))
            });
        }
        Act::Attach => {
            let window = w.id;
            app.session.spawn_blocking(move || {
                let paths = rfd::FileDialog::new()
                    .set_title(pick("Attach files", "Adjuntar archivos"))
                    .pick_files()
                    .unwrap_or_default();
                JobOutput::Custom(Box::new(PickedFiles { window, paths }))
            });
        }
        Act::Signature => {
            w.commit();
            let reply = w.cd.kind != ComposeKind::New;
            let sig = app.session.signature_for(&w.cd.draft.identity, reply);
            if sig.is_none() {
                app.notice(Notice::info(
                    "This identity has no signature yet. Add one in Settings → Accounts.",
                    "Esta identidad aún no tiene firma. Agrégala en Ajustes → Cuentas.",
                ));
                return;
            }
            signature::apply(&mut w.cd.draft.body, sig.as_ref(), app.session.signature_placement());
            w.editor.set_rich(&w.cd.draft.body);
            w.touch();
        }
        Act::Identity(aid, ident) => {
            w.commit();
            let mut cd = w.cd.clone();
            app.session.switch_identity(&mut cd, aid, ident);
            if let Some(w) = app.composers.get_mut(i) {
                w.cd = cd;
                w.editor.set_rich(&w.cd.draft.body);
                w.touch();
            }
        }
    }
}

/// Archivos soltados en este cuadro sobre la ventana de `ctx` (la principal o la de un redactor);
/// mientras se arrastran por encima, la oscurece con «Suelta para adjuntar». Los retira de la
/// entrada: el editor del cuerpo también atiende lo soltado (lo inserta como imagen) y daba error
/// con un PDF o ponía la foto dos veces.
pub(crate) fn take_dropped(ctx: &Context) -> Vec<PathBuf> {
    let (hovering, dropped) = ctx.input(|i| {
        (
            !i.raw.hovered_files.is_empty(),
            i.raw
                .dropped_files
                .iter()
                .take(100)
                .map(|f| f.path().to_path_buf())
                .filter(|p| !p.as_os_str().is_empty())
                .collect::<Vec<_>>(),
        )
    });
    if hovering {
        let rect = ctx.content_rect();
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop-overlay")));
        painter.rect_filled(rect, 0.0, egui::Color32::from_black_alpha(110));
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            pick("Drop to attach", "Suelta para adjuntar"),
            egui::FontId::proportional(22.0),
            egui::Color32::WHITE,
        );
    }
    if !dropped.is_empty() {
        ctx.input_mut(|i| i.raw.dropped_files.clear());
    }
    dropped
}

/// Abre el redactor (o lo enfoca) con archivos soltados sobre la ventana.
pub fn on_dropped(app: &mut DeskApp, paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    if app.composers.is_empty()
        && let Ok(Outcome::Compose(d)) = app.session.run("mail.new")
    {
        app.open_composer(*d);
    }
    if let Some(w) = app.composers.last_mut() {
        w.attach(&paths);
    }
}

/// «Insertar imagen…»: adjunto en línea y su Markdown en el cursor del cuerpo.
pub(crate) fn on_picked_image(app: &mut DeskApp, picked: PickedImage) {
    let Some(w) = app.composers.iter_mut().find(|w| w.id == picked.window) else { return };
    match picked.image {
        None => {}
        Some(Err(e)) => w.error = Some(e),
        Some(Ok(p)) => {
            let (att, md) = crate::compose_images::inline(p);
            add_inline(w, att);
            w.pending_insert = Some(format!("\n\n{md}\n\n"));
            w.touch();
        }
    }
}

/// Suma una imagen en línea al borrador (una sola vez por `Content-ID`).
fn add_inline(w: &mut ComposeWindow, att: iuredesk_engine::iuredesk_compose::Attachment) {
    use iuredesk_engine::iuredesk_compose::AttachmentKind;
    let cid = match &att.kind {
        AttachmentKind::Inline { content_id } => content_id.clone(),
        _ => return,
    };
    let present =
        w.cd.draft
            .attachments
            .iter()
            .any(|a| matches!(&a.kind, AttachmentKind::Inline { content_id } if content_id.eq_ignore_ascii_case(&cid)));
    if !present {
        w.cd.draft.attachments.push(att);
    }
}

/// Un botón de la barra con el dibujo de una imagen (marco, montaña y sol).
fn image_button(ui: &mut Ui, tip: &str) -> bool {
    let c = theme::colors(ui);
    let (rect, resp) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, 5.0, c.hover);
    }
    let r = egui::Rect::from_center_size(rect.center(), vec2(16.0, 13.0));
    let stroke = Stroke::new(1.4, c.text);
    let p = ui.painter();
    p.rect_stroke(r, 2.0, stroke, egui::StrokeKind::Middle);
    p.circle_stroke(r.left_top() + vec2(5.0, 4.0), 1.6, stroke);
    p.line(
        vec![
            r.left_bottom() + vec2(1.0, -1.0),
            r.left_bottom() + vec2(6.0, -6.5),
            r.left_bottom() + vec2(9.0, -3.5),
            r.left_bottom() + vec2(11.5, -6.0),
            r.right_bottom() + vec2(-1.0, -1.0),
        ],
        stroke,
    );
    let resp = resp.on_hover_text(tip);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
    resp.clicked()
}

/// Archivos elegidos en el selector.
pub fn on_picked(app: &mut DeskApp, picked: PickedFiles) {
    if let Some(w) = app.composers.iter_mut().find(|w| w.id == picked.window) {
        w.attach(&picked.paths);
    }
}

fn field_label(ui: &mut Ui, text: &str) -> egui::Response {
    field_label_h(ui, text, FIELD_H)
}

/// Etiqueta de un campo con el alto de su fila: el texto queda centrado en ese alto, igual que lo
/// que va a su derecha (UX-38).
fn field_label_h(ui: &mut Ui, text: &str, height: f32) -> egui::Response {
    let c = theme::colors(ui);
    ui.add_sized(vec2(52.0, height), egui::Label::new(RichText::new(text).color(c.text_muted)))
}

/// Alto de una fila de campo sin burbujas.
const FIELD_H: f32 = 22.0;

/// Alto de una burbuja de destinatario, medido en el cuadro anterior (depende de la densidad: la
/// X es un icono). Mientras no se ha dibujado ninguna, un valor razonable.
fn chip_height(ui: &Ui) -> f32 {
    ui.data(|d| d.get_temp::<f32>(chip_height_id())).unwrap_or(28.0).clamp(FIELD_H, 64.0)
}

fn chip_height_id() -> egui::Id {
    egui::Id::unique("compose-chip-height")
}

/// Lo que una burbuja mide de más sobre su nombre (márgenes y la X), medido en el cuadro anterior.
fn chip_extra(ui: &Ui) -> f32 {
    ui.data(|d| d.get_temp::<f32>(chip_extra_id())).unwrap_or(34.0).clamp(0.0, 120.0)
}

fn chip_extra_id() -> egui::Id {
    egui::Id::unique("compose-chip-extra")
}

/// Una burbuja: si se pidió quitarla (su X) y el rectángulo del nombre (lo que se arrastra; la X
/// queda fuera para que su clic llegue).
fn chip(ui: &mut Ui, m: &Mailbox) -> (bool, egui::Rect) {
    let c = theme::colors(ui);
    let ok = is_valid(m);
    let mut remove = false;
    let mut name_rect = egui::Rect::NOTHING;
    let label = m.name.as_deref().filter(|n| !n.trim().is_empty()).unwrap_or(&m.addr);
    let text = RichText::new(label).color(if ok { c.text } else { c.danger });
    // Un `Frame` no se acomoda solo en `horizontal_wrapped` (se pone donde va el cursor, quepa o
    // no): se mide antes y, si no cabe en lo que queda del renglón, se baja al siguiente. Un nombre
    // más ancho que el renglón entero se corta con «…» (el completo, al pasar el ratón).
    let extra = chip_extra(ui);
    let full_w = egui::WidgetText::from(text.clone())
        .into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body)
        .size()
        .x;
    let line_w = ui.max_rect().width();
    let name_w = full_w.min((line_w - extra).max(40.0));
    let at_line_start = ui.cursor().min.x <= ui.max_rect().min.x + 0.5;
    if !at_line_start && name_w + extra > ui.available_size_before_wrap().x {
        ui.end_row();
    }
    let frame = egui::Frame::new()
        .fill(if ok { c.surface_alt } else { iurefficient_ui::theme::colors(ui).danger.gamma_multiply(0.12) })
        .stroke(Stroke::new(1.0, if ok { c.separator } else { c.danger }))
        .corner_radius(10)
        .inner_margin(egui::Margin { left: 8, right: 4, top: 2, bottom: 2 })
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.horizontal(|ui| {
                let r = ui
                    .allocate_ui(vec2(name_w, ui.spacing().interact_size.y), |ui| {
                        ui.add(egui::Label::new(text).truncate())
                    })
                    .inner;
                name_rect = r.rect;
                let who =
                    if name_w < full_w && label != m.addr { format!("{label} <{}>", m.addr) } else { m.addr.clone() };
                let tip = if ok {
                    who
                } else {
                    format!("{who} — {}", pick("not a valid address", "no es una dirección válida"))
                };
                r.on_hover_text(tip);
                if icons::icon_button(ui, Icon::Close, &format!("{} {}", pick("Remove", "Quitar"), m.addr), true)
                    .clicked()
                {
                    remove = true;
                }
            });
        });
    // UX-38: la fila toma este alto para que etiqueta, burbujas y campo compartan línea base.
    let h = frame.response.rect.height();
    if h.is_finite() && (chip_height(ui) - h).abs() > 0.25 {
        ui.data_mut(|d| d.insert_temp(chip_height_id(), h));
        ui.ctx().request_repaint();
    }
    let x = frame.response.rect.width() - name_rect.width();
    if x.is_finite() && name_rect.is_positive() && (chip_extra(ui) - x).abs() > 0.25 {
        ui.data_mut(|d| d.insert_temp(chip_extra_id(), x));
        ui.ctx().request_repaint();
    }
    (remove, name_rect)
}

/// ¿Se presionó sobre la sugerencia? Se elige al presionar y no al soltar: al presionar, el campo
/// pierde el foco y en el cuadro siguiente la lista ya no se dibuja, así que el clic «completo»
/// nunca llegaba y lo escrito a medias quedaba como destinatario (regresión del dueño 2026-12-02).
fn pressed(r: &egui::Response) -> bool {
    r.clicked() || (r.is_pointer_button_down_on() && r.ctx.input(|i| i.pointer.primary_pressed()))
}

/// Fila de destinatarios con burbujas, campo de texto y sugerencias.
fn address_row(ui: &mut Ui, w: &mut ComposeWindow, f: Field, label: &str) {
    let id = egui::Id::unique(("compose-addr", w.id, f as u8));
    let has_focus = ui.memory(|m| m.has_focus(id));
    let open_suggest = has_focus && w.suggest.field == Some(f) && w.suggest.len() > 0 && !w.input(f).trim().is_empty();
    // Teclas de la lista de sugerencias (antes de que el campo las use).
    let mut pick_idx: Option<usize> = None;
    if open_suggest {
        let n = w.suggest.len();
        ui.input_mut(|i| {
            if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                w.suggest.idx = (w.suggest.idx + 1) % n.max(1);
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                w.suggest.idx = (w.suggest.idx + n.max(1) - 1) % n.max(1);
            }
            if i.consume_key(Modifiers::NONE, Key::Enter) || i.consume_key(Modifiers::NONE, Key::Tab) {
                pick_idx = Some(w.suggest.idx);
            }
        });
    }
    let backspace_on_empty = has_focus && w.input(f).is_empty() && ui.input(|i| i.key_pressed(Key::Backspace));
    let mut text_rect = None;
    // UX-38: todo en la fila mide lo mismo (lo que una burbuja, o un campo si no hay ninguna) y
    // centra su texto: la etiqueta, las burbujas y lo que se escribe comparten línea base. Antes
    // el campo quedaba pegado arriba y la etiqueta a media altura.
    let field_h = ui.spacing().interact_size.y.max(FIELD_H);
    let row_h = if w.list(f).is_empty() { field_h } else { chip_height(ui).max(field_h) };
    // Alineado arriba y no al centro: `horizontal` centra en el alto *inicial* de la fila, así que
    // lo más alto que ese alto se salía hacia arriba y lo demás no.
    let row_size = vec2(ui.available_width(), row_h);
    let row = ui.allocate_ui_with_layout(row_size, Layout::left_to_right(Align::Min), |ui| {
        let lr = field_label_h(ui, label, row_h);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
            let mut remove = None;
            for (k, m) in w.list(f).clone().iter().enumerate() {
                let (x, name_rect) = chip(ui, m);
                if x {
                    remove = Some(k);
                }
                // UX-28: la burbuja se arrastra (por su nombre) a otro campo (Para, CC, CCO).
                let drag = ui
                    .interact(name_rect, egui::Id::unique(("compose-chip", w.id, f as u8, k)), Sense::drag())
                    .on_hover_cursor(egui::CursorIcon::Grab);
                if drag.drag_started() {
                    drag.dnd_set_drag_payload(DragRecipient { window: w.id, from: f, addr: m.addr.clone() });
                }
            }
            if let Some(k) = remove {
                if k < w.list(f).len() {
                    w.list(f).remove(k);
                }
                w.touch();
            }
            let hint = if w.list(f).is_empty() { pick("Name or address", "Nombre o dirección") } else { "" };
            let width = (ui.available_size_before_wrap().x - 2.0).max(120.0);
            // UX-28: lo pegado (una lista de direcciones) se vuelve burbujas de una vez.
            let pasted = has_focus && ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Paste(_))));
            let input = w.input(f);
            let r = ui.add(
                egui::TextEdit::singleline(input)
                    .id(id)
                    .hint_text(hint)
                    .frame(egui::Frame::NONE)
                    .desired_width(width)
                    .min_size(vec2(0.0, row_h))
                    .align(egui::Align2::LEFT_CENTER),
            );
            let r = r.labelled_by(lr.id);
            text_rect = Some(r.rect);
            if r.changed() {
                let now = w.input(f).clone();
                if now.contains([',', ';']) || (pasted && now.contains('@')) {
                    w.commit_field(f);
                } else if now.trim().chars().count() >= 1 {
                    w.want_suggest = Some((f, now.trim().to_string()));
                }
                w.touch();
            }
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if (enter || (r.lost_focus() && pick_idx.is_none())) && !w.input(f).trim().is_empty() && !open_suggest {
                w.commit_field(f);
                w.touch();
            }
        });
    });
    // UX-28: soltar aquí una burbuja de otro campo de esta ventana.
    let zone = ui.interact(row.response.rect, egui::Id::unique(("compose-drop", w.id, f as u8)), Sense::hover());
    if let Some(p) = zone.dnd_hover_payload::<DragRecipient>()
        && p.window == w.id
        && p.from != f
    {
        let c = theme::colors(ui);
        ui.painter().rect_stroke(
            row.response.rect.expand(2.0),
            6.0,
            Stroke::new(1.5, c.accent),
            egui::StrokeKind::Outside,
        );
    }
    if let Some(p) = zone.dnd_release_payload::<DragRecipient>()
        && p.window == w.id
        && w.move_recipient(p.from, f, &p.addr)
    {
        w.touch();
    }
    if backspace_on_empty && !w.list(f).is_empty() {
        w.list(f).pop();
        w.touch();
    }
    if let Some(k) = pick_idx
        && let Some(picked) = w.suggest.take(k)
    {
        w.input(f).clear();
        for m in picked {
            if !w.list(f).iter().any(|x| x.addr.eq_ignore_ascii_case(&m.addr)) {
                w.list(f).push(m);
            }
        }
        w.suggest = Suggest::default();
        ui.memory_mut(|mem| mem.request_focus(id));
        w.touch();
        return;
    }
    if open_suggest && let Some(rect) = text_rect {
        let c = theme::colors(ui);
        let mut chosen = None;
        egui::Area::new(id.with("suggest"))
            .order(egui::Order::Foreground)
            .fixed_pos(rect.left_bottom() + vec2(0.0, 2.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_min_width(rect.width().clamp(220.0, 420.0));
                    let g = w.suggest.groups.len();
                    for (k, (name, members)) in w.suggest.groups.iter().enumerate() {
                        let (en, es) = if members.len() == 1 { ("person", "persona") } else { ("people", "personas") };
                        let text = format!("{name}  ·  {} {}", members.len(), pick(en, es));
                        let r = ui.add(egui::Button::selectable(
                            k == w.suggest.idx,
                            RichText::new(text).color(c.text).strong(),
                        ));
                        let r =
                            r.on_hover_text(pick("Group: adds all its members", "Grupo: agrega a todos sus miembros"));
                        if pressed(&r) {
                            chosen = Some(k);
                        }
                    }
                    for (k, m) in w.suggest.items.iter().enumerate() {
                        let text = match &m.name {
                            Some(n) if !n.is_empty() => format!("{n}  <{}>", m.addr),
                            _ => m.addr.clone(),
                        };
                        let r =
                            ui.add(egui::Button::selectable(k + g == w.suggest.idx, RichText::new(text).color(c.text)));
                        if pressed(&r) {
                            chosen = Some(k + g);
                        }
                    }
                });
            });
        if let Some(k) = chosen
            && let Some(picked) = w.suggest.take(k)
        {
            w.input(f).clear();
            for m in picked {
                if !w.list(f).iter().any(|x| x.addr.eq_ignore_ascii_case(&m.addr)) {
                    w.list(f).push(m);
                }
            }
            w.suggest = Suggest::default();
            // Se sigue escribiendo en el mismo campo.
            ui.memory_mut(|mem| mem.request_focus(id));
            w.touch();
        }
    }
}

/// Lo que el editor del cuerpo toma de la app: el almacén (imágenes en línea) y el corrector.
struct BodyEnv {
    store: std::sync::Arc<iuredesk_store::Store>,
    /// `None`: la revisión de ortografía está apagada (Ajustes → Correo).
    speller: Option<std::sync::Arc<iure_doc_ui::Speller>>,
    /// Distribución de los mapas mentales (Preferencias).
    layout: iuredesk_html_view::mindmap::Layout,
    /// Imágenes de las firmas (F1.2), que aún no son adjuntos del borrador.
    signature_images: Vec<(String, iuredesk_engine::iuredesk_compose::AttachmentSource)>,
}

/// Barra de título del redactor: el título y, a la derecha, maximizar (en ventana propia) o volver,
/// y cerrar (`close`: no en la ventana del sistema, que trae el suyo).
fn header(ui: &mut Ui, w: &mut ComposeWindow, close: bool, acts: &mut Vec<Act>) {
    let c = theme::colors(ui);
    ui.horizontal(|ui| {
        ui.set_min_height(26.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if close
                && icons::icon_button(
                    ui,
                    Icon::Close,
                    pick("Close (saves the draft)", "Cerrar (guarda el borrador)"),
                    true,
                )
                .clicked()
            {
                acts.push(Act::Close);
            }
            let (icon, tip) = if w.own_window {
                (Icon::Restore, pick("Back into the IureDesk window", "Volver a la ventana de IureDesk"))
            } else {
                (Icon::Maximize, pick("Open in its own maximized window", "Abrir en ventana propia maximizada"))
            };
            if icons::icon_button(ui, icon, tip, true).clicked() {
                w.own_window = !w.own_window;
            }
            ui.with_layout(Layout::centered_and_justified(egui::Direction::LeftToRight), |ui| {
                ui.add(egui::Label::new(RichText::new(w.title()).strong().color(c.text)).truncate().selectable(false));
            });
        });
    });
    crate::widgets::hairline(ui);
}

fn form(
    ui: &mut Ui,
    w: &mut ComposeWindow,
    identities: &[(AccountId, Identity)],
    presets: &[(Text, DateTime<Utc>)],
    env: &BodyEnv,
    acts: &mut Vec<Act>,
) {
    let ctx = ui.ctx().clone();
    let c = theme::colors(ui);
    ui.spacing_mut().item_spacing.y = 4.0;
    // Ctrl+Intro envía si el foco está en este redactor (destinatarios, asunto o cualquier bloque
    // del mensaje), antes de que el editor vea la tecla. Antes solo se miraba un id del cuerpo que
    // el editor por bloques nunca tiene, y no enviaba (dueño 2026-11-24).
    let area = ui.max_rect();
    let mine =
        ui.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)).is_some_and(|r| area.contains(r.rect.center()));
    if mine && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter)) {
        acts.push(Act::Send);
    }
    if std::mem::take(&mut w.focus_body_next) {
        iure_doc_ui::focus_offset(&ctx, egui::Id::unique(("compose-body", w.id)), &w.editor.text, 0);
    }
    // De:
    if identities.len() > 1 {
        ui.horizontal(|ui| {
            let lr = field_label(ui, pick("From", "De"));
            let cur = format!("{} <{}>", w.cd.draft.identity.name, w.cd.draft.identity.email);
            let r = egui::ComboBox::from_id_salt(("compose-from", w.id))
                .selected_text(cur)
                .width(ui.available_width().min(420.0))
                .show_ui(ui, |ui| {
                    for (aid, ident) in identities {
                        let label = format!("{} <{}>", ident.name, ident.email);
                        let on = ident.email.eq_ignore_ascii_case(&w.cd.draft.identity.email);
                        if ui.selectable_label(on, label).clicked() && !on {
                            acts.push(Act::Identity(*aid, ident.clone()));
                        }
                    }
                });
            r.response.labelled_by(lr.id);
        });
    }
    address_row(ui, w, Field::To, pick("To", "Para"));
    if w.show_cc {
        address_row(ui, w, Field::Cc, "CC");
        address_row(ui, w, Field::Bcc, pick("Bcc", "CCO"));
    }
    ui.horizontal(|ui| {
        let lr = field_label(ui, pick("Subject", "Asunto"));
        // Lo que ocupa el botón CC/CCO, medido: si se calcula de menos, la ventana se ensancha un
        // poco en cada cuadro (se veía como una animación al abrir).
        let cc_width = if w.show_cc {
            0.0
        } else {
            let font = egui::TextStyle::Button.resolve(ui.style());
            let text = ui.fonts_mut(|f| f.layout_no_wrap(pick("Cc/Bcc", "CC/CCO").into(), font, c.text).size().x);
            text + 2.0 * ui.spacing().button_padding.x + ui.spacing().item_spacing.x + 2.0
        };
        let r = ui.add(
            egui::TextEdit::singleline(&mut w.cd.draft.subject)
                .id(egui::Id::unique(("compose-subject", w.id)))
                .hint_text(pick("Subject", "Asunto"))
                .desired_width((ui.available_width() - cc_width).max(80.0)),
        );
        let r = r.labelled_by(lr.id);
        if r.changed() {
            w.touch();
        }
        // Tab en el asunto: al mensaje (no a los botones de la barra de formato, donde el foco
        // se perdía de vista; dueño 2026-11-24).
        if (r.has_focus() || r.lost_focus()) && ui.input(|i| i.key_pressed(Key::Tab) && !i.modifiers.shift) {
            w.focus_body_next = true;
            ctx.request_repaint();
        }
        if !w.show_cc && ui.small_button(pick("Cc/Bcc", "CC/CCO")).clicked() {
            w.show_cc = true;
        }
    });
    ui.add_space(2.0);
    crate::widgets::hairline(ui);
    // Barra de formato: acciones del editor sobre la selección (Markdown).
    let body_id = egui::Id::unique(("compose-body", w.id));
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 1.0;
        use iure_doc_ui::ExternalEdit as E;
        use iure_doc_ui::toolbar::{self, Fmt, Glyph, Pressed, Tool};
        // La misma barra que IureEditor (iconos de la suite), con lo que un correo necesita.
        const MAIL: &[Tool] = &[
            Tool::Undo,
            Tool::Redo,
            Tool::Separator,
            Tool::Bold,
            Tool::Italic,
            Tool::Underline,
            Tool::Strike,
            Tool::TextColor,
            Tool::Highlight,
            Tool::Separator,
            Tool::Bullet,
            Tool::Ordered,
            Tool::Quote,
            Tool::Separator,
            Tool::Link,
            Tool::Diagram,
        ];
        let edit = match toolbar::tools(ui, MAIL) {
            // Enlace: se pide la dirección en la barra de abajo.
            Some(Pressed::Edit(E::Link)) => {
                w.link_url = Some("https://".into());
                None
            }
            Some(Pressed::Edit(e)) => Some(e),
            // Subrayado: `<u>…</u>` (Markdown no lo tiene; el correo sí).
            Some(Pressed::Other(Tool::Underline)) => {
                let (a, b) = (w.editor.sel.0.min(w.editor.sel.1), w.editor.sel.0.max(w.editor.sel.1));
                let sel: String = w.editor.text.chars().skip(a).take(b - a).collect();
                (!sel.is_empty()).then(|| E::Replace(format!("<u>{sel}</u>")))
            }
            Some(Pressed::Other(_)) | None => None,
        };
        if let Some(e) = edit
            && iure_doc_ui::apply_external(&ctx, body_id, &mut w.editor.text, e)
        {
            w.editor.changed = true;
            w.touch();
            ui.memory_mut(|m| m.request_focus(body_id));
        }
        ui.add_space(4.0);
        ui.separator();
        ui.add_space(4.0);
        if toolbar::fmt_button(ui, Fmt::Icon(Icon::Attachment), pick("Attach files", "Adjuntar archivos")) {
            acts.push(Act::Attach);
        }
        if image_button(
            ui,
            pick(
                "Insert image… (you can also paste one with Ctrl+V)",
                "Insertar imagen… (también puedes pegarla con Ctrl+V)",
            ),
        ) {
            acts.push(Act::InsertImage);
        }
        if toolbar::fmt_button(ui, Fmt::Draw(Glyph::Signature), pick("Insert my signature", "Insertar mi firma")) {
            acts.push(Act::Signature);
        }
        crate::assistant::compose_buttons(ui, &mut w.ai, w.id);
    });
    if let Some(url) = w.link_url.as_mut() {
        let mut done = None;
        let mut cancel = false;
        ui.horizontal(|ui| {
            let lr = field_label(ui, pick("Link", "Enlace"));
            let r = ui.add(egui::TextEdit::singleline(url).desired_width(260.0).hint_text("https://…"));
            let r = r.labelled_by(lr.id);
            if ui.button(pick("Apply", "Aplicar")).clicked()
                || (r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)))
            {
                done = Some(true);
            }
            if ui.button(pick("Remove link", "Quitar enlace")).clicked() {
                done = Some(false);
            }
            if ui.button(pick("Cancel", "Cancelar")).clicked() {
                cancel = true;
            }
        });
        if cancel {
            w.link_url = None;
        }
        match done {
            Some(true) => {
                let href = w.link_url.take().unwrap_or_default();
                if let Some(safe) = iuredesk_engine::iuredesk_compose::rich::html::safe_href(href.trim()) {
                    let (a, b) = (w.editor.sel.0.min(w.editor.sel.1), w.editor.sel.0.max(w.editor.sel.1));
                    let sel: String = w.editor.text.chars().skip(a).take(b - a).collect();
                    let label = if sel.trim().is_empty() { safe.clone() } else { sel };
                    let md = format!("[{label}]({safe})");
                    if iure_doc_ui::apply_external(
                        &ctx,
                        body_id,
                        &mut w.editor.text,
                        iure_doc_ui::ExternalEdit::Replace(md),
                    ) {
                        w.editor.changed = true;
                    }
                    w.touch();
                } else {
                    w.error = Some(pick("That link isn't valid.", "Ese enlace no es válido.").to_string());
                }
            }
            Some(false) => {
                // Quitar el enlace: queda su texto.
                w.link_url = None;
                let (a, b) = (w.editor.sel.0.min(w.editor.sel.1), w.editor.sel.0.max(w.editor.sel.1));
                let sel: String = w.editor.text.chars().skip(a).take(b - a).collect();
                if let Some(label) = sel.strip_prefix('[').and_then(|r| r.split_once("](")).map(|(l, _)| l.to_string())
                    && iure_doc_ui::apply_external(
                        &ctx,
                        body_id,
                        &mut w.editor.text,
                        iure_doc_ui::ExternalEdit::Replace(label),
                    )
                {
                    w.editor.changed = true;
                }
                w.touch();
            }
            None => {}
        }
    }
    crate::assistant::compose_panel(ui, &mut w.ai, &w.editor);
    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
        ui.add_space(2.0);
        bottom_bar(ui, w, presets, acts);
        send_warning_bar(ui, w, acts);
        if let Some(e) = &w.error {
            ui.label(RichText::new(e).color(c.danger));
        }
        // Las imágenes que se ven en el texto no van en la barra de adjuntos: se quitan
        // borrándolas del texto (quitarlas aquí dejaría una imagen rota).
        let in_body = |a: &iuredesk_engine::iuredesk_compose::Attachment| {
            matches!(&a.kind, iuredesk_engine::iuredesk_compose::AttachmentKind::Inline { content_id }
                if w.editor.text.contains(&format!("cid:{content_id}")))
        };
        if w.cd.draft.attachments.iter().any(|a| !in_body(a)) {
            let mut remove = None;
            ui.horizontal_wrapped(|ui| {
                for (k, a) in w.cd.draft.attachments.iter().enumerate() {
                    if in_body(a) {
                        continue;
                    }
                    egui::Frame::new()
                        .fill(c.surface_alt)
                        .stroke(Stroke::new(1.0, c.separator))
                        .corner_radius(6)
                        .inner_margin(egui::Margin::symmetric(8, 3))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                let (r, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
                                icons::paint(ui.painter(), r, Icon::Attachment, c.text_muted, c.accent);
                                ui.label(RichText::new(&a.filename).color(c.text));
                                ui.label(
                                    RichText::new(human_size(usize::try_from(a.size).unwrap_or(usize::MAX)))
                                        .color(c.text_muted)
                                        .size(theme::density(ui.ctx()).small_size()),
                                );
                                if icons::icon_button(
                                    ui,
                                    Icon::Close,
                                    &format!("{} {}", pick("Remove", "Quitar"), a.filename),
                                    true,
                                )
                                .clicked()
                                {
                                    remove = Some(k);
                                }
                            });
                        });
                }
            });
            if let Some(k) = remove {
                if k < w.cd.draft.attachments.len() {
                    w.cd.draft.attachments.remove(k);
                }
                w.touch();
            }
        }
        ui.add_space(4.0);
        ui.with_layout(Layout::top_down(Align::Min), |ui| {
            if w.cursor_init < FOCUS_FRAMES {
                w.cursor_init = w.cursor_init.saturating_add(1);
                // Mientras el foco no esté en este redactor (puede seguir en la lista de correos).
                let nothing = !mine;
                if nothing && w.cd.kind == ComposeKind::New && w.cd.draft.to.is_empty() {
                    // Uno nuevo sin destinatario: a «Para», como en Gmail y Outlook.
                    ui.memory_mut(|m| m.request_focus(egui::Id::unique(("compose-addr", w.id, Field::To as u8))));
                } else if nothing || w.cursor_init == 1 {
                    // Al responder o reenviar, el cursor va al principio del mensaje (encima de la
                    // cita y la firma).
                    iure_doc_ui::focus_offset(ui.ctx(), body_id, &w.editor.text, 0);
                }
            }
            // Imágenes en línea, diagramas y fórmulas dibujados en su lugar (al enviar van como
            // imágenes).
            let images: std::sync::Arc<dyn iure_doc_ui::DiagramRenderer> =
                std::sync::Arc::new(iure_doc_ui::Renderers(vec![
                    std::sync::Arc::new(
                        crate::md_body::CidImages::new(env.store.clone(), &w.cd.draft.attachments)
                            .with(&env.signature_images),
                    ),
                    std::sync::Arc::new(crate::note_diagrams::NoteDiagrams::new(ui, env.layout)),
                    std::sync::Arc::new(crate::note_diagrams::NoteFormulas::new(ui, false)),
                ]));
            let hooks = iure_doc_ui::Hooks {
                diagrams: Some(images),
                math: Some(std::sync::Arc::new(crate::note_diagrams::NoteFormulas::new(ui, true))),
                paste: Some(std::sync::Arc::new(iure_doc_ui::SystemClipboard)),
                spell: env.speller.clone(),
                images: Some(w.images.clone()),
                ..Default::default()
            };
            // «Insertar imagen…»: en el cursor (sin cursor, al final).
            if let Some(md) = w.pending_insert.take() {
                if !iure_doc_ui::apply_external(
                    ui.ctx(),
                    body_id,
                    &mut w.editor.text,
                    iure_doc_ui::ExternalEdit::Replace(md.clone()),
                ) {
                    w.editor.text.push_str(&md);
                }
                w.editor.changed = true;
            }
            // Ctrl+V con una imagen sola en el portapapeles.
            if let Some(e) = crate::compose_images::route_pasted_images(ui, body_id, &w.editor.text, w.images.as_ref())
            {
                w.error = Some(e);
            }
            // Por bloques (con su propio desplazamiento): formato al escribir, `/`, buscar…
            let out = iure_doc_ui::show_blocks_hooks(
                ui,
                body_id,
                &mut w.editor.text,
                pick("Write your message", "Escribe tu mensaje"),
                hooks,
            );
            out.response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::MultilineTextInput, true, pick("Message", "Mensaje"))
            });
            if out.changed {
                w.editor.changed = true;
            }
            // Imágenes pegadas (Ctrl+V) o soltadas: al borrador, como adjuntos en línea.
            for att in w.images.drain() {
                add_inline(w, att);
                w.editor.changed = true;
            }
            if let Some(l) = out.link {
                let lower = l.to_ascii_lowercase();
                if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:") {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(l));
                }
            }
            // Lo seleccionado (o el cursor), para la barra, el asistente y el dictado.
            w.editor.sel = iure_doc_ui::selection(ui.ctx(), body_id, &w.editor.text).unwrap_or_else(|| {
                let c = iure_doc_ui::caret_offset(ui.ctx(), body_id, &w.editor.text).unwrap_or(0);
                (c, c)
            });
            if std::mem::take(&mut w.editor.changed) {
                w.touch();
            }
        });
    });
}

/// Barra de avisos antes de enviar: «Enviar de todos modos», «Adjuntar archivos» (si falta el
/// adjunto) o seguir editando.
fn send_warning_bar(ui: &mut Ui, w: &mut ComposeWindow, acts: &mut Vec<Act>) {
    let Some((ws, act)) = w.warn.clone() else { return };
    let c = theme::colors(ui);
    // Dentro del layout de abajo hacia arriba: primero la fila de botones y encima el mensaje
    // (una fila que se parte invadiría la barra de «Enviar»).
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if ws.contains(&SendWarning::MissingAttachment)
            && ui.button(pick("Attach files", "Adjuntar archivos")).clicked()
        {
            w.warn = None;
            acts.push(Act::Attach);
        }
        if ui.button(pick("Send anyway", "Enviar de todos modos")).clicked() {
            w.warn = None;
            w.warn_ok = true;
            acts.push(act.clone());
        }
        if ui.button(pick("Keep editing", "Seguir editando")).clicked() {
            w.warn = None;
        }
    });
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (r, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
        icons::paint(ui.painter(), r, Icon::Warning, c.warning, c.accent);
        let text: Vec<String> = ws.iter().map(|x| x.text()).collect();
        ui.add(egui::Label::new(RichText::new(text.join(" ")).color(c.text)).truncate());
    });
}

fn bottom_bar(ui: &mut Ui, w: &mut ComposeWindow, presets: &[(Text, DateTime<Utc>)], acts: &mut Vec<Act>) {
    if let Some((date, time)) = w.sched.as_mut() {
        let mut close = false;
        ui.horizontal(|ui| {
            let lr = field_label(ui, pick("Send on", "Enviar el"));
            let r = ui
                .add(egui::TextEdit::singleline(date).desired_width(96.0).hint_text(pick("YYYY-MM-DD", "AAAA-MM-DD")));
            r.labelled_by(lr.id);
            let rt = ui.add(egui::TextEdit::singleline(time).desired_width(54.0).hint_text("HH:MM"));
            rt.on_hover_text(pick("Time (24 h)", "Hora (24 h)"));
            if ui.button(pick("Schedule", "Programar")).clicked() {
                match parse_schedule(date, time, Utc::now(), iuredesk_engine::Zone::Local) {
                    Some(t) => {
                        acts.push(Act::Schedule(t));
                        close = true;
                    }
                    None => {
                        w.error = Some(
                            pick(
                                "Write a future date and time, like 2026-10-27 and 09:30.",
                                "Escribe una fecha y hora futuras, como 2026-10-27 y 09:30.",
                            )
                            .to_string(),
                        );
                    }
                }
            }
            if ui.button(pick("Cancel", "Cancelar")).clicked() {
                close = true;
            }
        });
        if close {
            w.sched = None;
        }
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if primary_button(ui, pick("Send", "Enviar"))
            .on_hover_text(pick("Send (Ctrl+Enter)", "Enviar (Ctrl+Intro)"))
            .clicked()
        {
            acts.push(Act::Send);
        }
        let more = icons::icon_button(ui, Icon::Clock, pick("Schedule send", "Programar envío"), true);
        egui::Popup::menu(&more).show(|ui| {
            for (label, at) in presets {
                if icons::menu_item(ui, Some(Icon::Clock), label.get()).clicked() {
                    acts.push(Act::Schedule(*at));
                    ui.close();
                }
            }
            if icons::menu_item(ui, Some(Icon::Calendar), pick("Pick date and time…", "Elegir fecha y hora…")).clicked()
            {
                let tomorrow = chrono::Local::now().date_naive() + chrono::Duration::days(1);
                w.sched = Some((tomorrow.format("%Y-%m-%d").to_string(), "09:00".into()));
                ui.close();
            }
        });
        if ui.button(pick("Save draft", "Guardar borrador")).clicked() {
            acts.push(Act::SaveDraft);
        }
        crate::rules_ui::template_button(ui, &mut w.templates);
        crate::security_ui::compose_toggles(ui, &mut w.cd, &mut w.security);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button(pick("Discard", "Descartar")).clicked() {
                acts.push(Act::Discard);
            }
            if w.cd.saved.is_some() && w.dirty_since.is_none() {
                ui.label(
                    RichText::new(pick("Draft saved", "Borrador guardado"))
                        .color(theme::colors(ui).text_muted)
                        .size(theme::density(ui.ctx()).small_size()),
                );
            }
        });
    });
}
/// Ancho máximo del redactor: en pantallas anchas no crece a todo lo ancho (los campos piden
/// ancho infinito). Sin pantalla conocida (pruebas), un valor fijo.
fn compose_max_width(ctx: &egui::Context) -> f32 {
    let w = ctx.content_rect().width();
    if w.is_finite() && w > 0.0 { (w * 0.7).clamp(560.0, 960.0) } else { 900.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipients_move_between_fields() {
        let ident = Identity { name: "Yo".into(), email: "yo@x.mx".into(), signature: None, reply_to: None };
        let mut cd = ComposeDraft::new(None, ident);
        cd.draft.to = vec![Mailbox::addr("ana@x.mx"), Mailbox::addr("bob@x.mx")];
        cd.draft.cc = vec![Mailbox::addr("BOB@x.mx")];
        let mut w = ComposeWindow::new(1, cd);
        assert!(w.move_recipient(Field::To, Field::Bcc, "ANA@x.mx"));
        assert_eq!(w.cd.draft.to.len(), 1);
        assert_eq!(w.cd.draft.bcc[0].addr, "ana@x.mx");
        // Ya estaba en CC: solo sale de Para.
        assert!(w.move_recipient(Field::To, Field::Cc, "bob@x.mx"));
        assert!(w.cd.draft.to.is_empty());
        assert_eq!(w.cd.draft.cc.len(), 1);
        // Mismo campo o dirección que no está: nada.
        assert!(!w.move_recipient(Field::Cc, Field::Cc, "bob@x.mx"));
        assert!(!w.move_recipient(Field::To, Field::Cc, "nadie@x.mx"));
    }
}
