//! S1.39: «Archivos en este equipo»: junto a un correo o un contacto, los archivos que el usuario ligó en
//! IureFiles a esa persona, su cliente o su caso. Un clic los abre y el clip los adjunta a la
//! respuesta. IureFiles contesta por un socket local y solo con permiso; nada sale del equipo.
//!
//! Se pregunta en segundo plano y por persona: recorrer sus correos no vuelve a preguntar. Sin
//! archivos no se dibuja nada.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use egui::{Context, RichText, Sense, Ui, vec2};
use iuredesk_engine::IurePanel;
use iuredesk_engine::context::ContextCard;
use iuredesk_engine::iuredesk_integrations::{
    FileCard, FileGroup, FilesQuery, FilesShow, LocalFile, LocalFiles, SisterApp,
};
use iuredesk_engine::suite::SuiteAction;
use iuredesk_engine::{Notice, iure::PersonKind, iure::TargetKind, lang::Text};
use iuredesk_model::MessageId;
use iurefficient_ui::{Icon, icons, pick, theme};

use crate::app::DeskApp;

/// Cuánto vale una respuesta.
const FRESH: Duration = Duration::from_secs(30);
/// Cuándo se vuelve a intentar si IureFiles estaba cerrado o sin permiso.
const RETRY: Duration = Duration::from_secs(5);
/// Tras pedir que se abra IureFiles, se mira más seguido durante un rato.
const HURRY: Duration = Duration::from_secs(90);
const HURRY_EVERY: Duration = Duration::from_secs(2);
/// Archivos a la vista del primer grupo y de los demás.
const ROWS: usize = 5;
const ROWS_MORE: usize = 3;
/// Correos y fichas por los que se pregunta.
const MAX_ASKED: usize = 10;

/// Lo que se sabe de la persona del correo a la vista.
#[derive(Default)]
pub(crate) struct LocalFilesUi {
    query: FilesQuery,
    got: Option<LocalFiles>,
    at: Option<Instant>,
    asking: Option<(FilesQuery, Receiver<Option<LocalFiles>>)>,
    hurry: Option<Instant>,
}

impl LocalFilesUi {
    /// Los grupos con archivos de la persona a la vista.
    pub(crate) fn groups(&self) -> &[FileGroup] {
        match &self.got {
            Some(LocalFiles::Found(g)) => g,
            _ => &[],
        }
    }

    /// Cuántos hay a la vista (un archivo no se repite entre grupos).
    pub(crate) fn count(&self) -> usize {
        self.groups().iter().map(|g| g.files.len()).sum()
    }
}

/// «3 archivos».
pub(crate) fn count_text(n: usize) -> String {
    format!("{n} {}", if n == 1 { pick("file", "archivo") } else { pick("files", "archivos") })
}

/// Por quién se pregunta: la otra persona del correo y lo que Iurefficient dice de ella. El nombre
/// del remitente no se usa, porque lo escribe quien manda el correo.
fn query(app: &mut DeskApp, id: MessageId, card: &ContextCard, iure: Option<&IurePanel>) -> FilesQuery {
    let mut q = FilesQuery::default();
    if let Some(m) = app.session.counterpart(id) {
        q.emails.push(m.addr.trim().to_lowercase());
    }
    for e in card.contact.iter().flat_map(|c| &c.emails) {
        let e = e.value.trim().to_lowercase();
        if !e.is_empty() && !q.emails.contains(&e) {
            q.emails.push(e);
        }
    }
    q.emails.truncate(MAX_ASKED);
    let Some(p) = iure else { return q };
    let here = p.instance.clone().unwrap_or_default();
    let mut add = |is_case: bool, instance: &str, id: &str, name: &str| {
        let c = FileCard { is_case, instance: instance.into(), id: id.into(), name: name.into() };
        if q.cards.len() < MAX_ASKED && !q.cards.contains(&c) {
            q.cards.push(c);
        }
    };
    for l in &p.links {
        let is_case = match TargetKind::from_key(&l.kind) {
            Some(TargetKind::Case) => true,
            Some(TargetKind::Client) => false,
            _ => continue,
        };
        add(is_case, l.instance.as_deref().unwrap_or(&here), &l.id, &l.label);
    }
    if let Some(c) = &p.context {
        for c in &c.cases {
            add(true, &here, &c.id, &c.title);
        }
        for c in c.people.iter().filter(|c| c.kind == PersonKind::Client) {
            add(false, &here, &c.id, &c.name);
        }
    }
    q
}

/// La ficha de un contacto.
pub(crate) fn contact(app: &mut DeskApp, ui: &mut Ui, ct: &iuredesk_model::Contact) {
    let emails = ct.emails.iter().map(|e| e.value.trim().to_lowercase()).filter(|e| !e.is_empty());
    let q = FilesQuery { emails: emails.take(MAX_ASKED).collect(), cards: Vec::new() };
    let to = q.emails.first().cloned();
    let ctx = ui.ctx().clone();
    ask(app, &ctx, q);
    if app.local_files.count() > 0 {
        ui.add_space(10.0);
        crate::widgets::hairline(ui);
        ui.add_space(8.0);
        section(app, ui, to.as_deref());
    }
}

/// Cada cuadro, con el correo a la vista: recoge lo que llegó y pregunta si hace falta.
pub(crate) fn update(app: &mut DeskApp, ctx: &Context, id: MessageId, card: &ContextCard, iure: Option<&IurePanel>) {
    let q = query(app, id, card, iure);
    ask(app, ctx, q);
}

fn ask(app: &mut DeskApp, ctx: &Context, q: FilesQuery) {
    if !app.session.prefs.local_files {
        app.local_files = LocalFilesUi::default();
        return;
    }
    let s = &mut app.local_files;
    if s.query != q {
        // Nunca los de otra persona mientras llega la respuesta.
        (s.query, s.got, s.at) = (q, None, None);
    }
    if let Some((asked, rx)) = &s.asking {
        use std::sync::mpsc::TryRecvError;
        match rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(Some(got)) if *asked == s.query => {
                if matches!(got, LocalFiles::Found(_)) {
                    s.hurry = None;
                }
                (s.got, s.at) = (Some(got), Some(Instant::now()));
            }
            // No se entendió la respuesta: más tarde se vuelve a intentar.
            Ok(None) if *asked == s.query => s.at = Some(Instant::now()),
            _ => {}
        }
        s.asking = None;
    }
    let hurry = s.hurry.is_some_and(|t| t.elapsed() < HURRY);
    let wait = match &s.got {
        _ if hurry => HURRY_EVERY,
        Some(LocalFiles::Found(_)) => FRESH,
        _ => RETRY,
    };
    if hurry {
        ctx.request_repaint_after(HURRY_EVERY);
    }
    if s.query.is_empty() || s.at.is_some_and(|t| t.elapsed() < wait) {
        return;
    }
    let Some(suite) = app.suite.hub.suite().cloned() else { return };
    let (tx, rx) = channel();
    let (q, waker) = (s.query.clone(), app.session.waker());
    s.asking = Some((q.clone(), rx));
    app.session.runtime().spawn_blocking(move || {
        let _ = tx.send(suite.local_files(&q).ok());
        waker();
    });
}

/// Lo pedido sobre un archivo.
enum Act {
    Open(LocalFile),
    Attach(PathBuf),
    Reveal(PathBuf),
    Copy(PathBuf),
    Show(FilesShow),
    Hide,
}

/// La sección del panel. Sin nada que mostrar, no ocupa lugar. Con `to`, el clip escribe un correo
/// nuevo a esa dirección; si no, contesta el que se lee.
pub(crate) fn section(app: &mut DeskApp, ui: &mut Ui, to: Option<&str>) {
    let Some(got) = app.local_files.got.clone() else { return };
    let clip = match (app.composers.is_empty(), to) {
        (false, _) => pick("Attach to the open message", "Adjuntar al correo abierto"),
        (true, Some(_)) => pick("Send by email", "Enviar por correo"),
        (true, None) => pick("Attach to the reply", "Adjuntar a la respuesta"),
    };
    let mut act = None;
    match &got {
        LocalFiles::Found(g) if g.is_empty() => return,
        LocalFiles::Found(g) => {
            title(ui);
            let (now, zone) = (app.session.now(), app.session.zone());
            for (i, g) in g.iter().enumerate() {
                let date = |f: &LocalFile| {
                    chrono::DateTime::from_timestamp_millis(f.modified)
                        .map(|t| iuredesk_engine::time::list_date(t, now, zone))
                        .unwrap_or_default()
                };
                group(ui, g, if i == 0 { ROWS } else { ROWS_MORE }, &date, clip, &mut act);
            }
        }
        LocalFiles::Off => {
            title(ui);
            let t = pick(
                "See here the files you linked to this person.",
                "Mira aquí los archivos que ligaste a esta persona.",
            );
            offer(ui, t, pick("Turn on in IureFiles", "Encender en IureFiles"), FilesShow::Permission, &mut act);
        }
        // Solo se ofrece a quien tiene IureFiles.
        LocalFiles::Closed if app.suite.hub.installed(SisterApp::Files) => {
            title(ui);
            let t = pick(
                "Open IureFiles to see this person's files here.",
                "Abre IureFiles para ver aquí los archivos de esta persona.",
            );
            offer(ui, t, pick("Open IureFiles", "Abrir IureFiles"), FilesShow::Permission, &mut act);
        }
        LocalFiles::Closed | LocalFiles::Old => return,
    }
    if let Some(a) = act {
        let ctx = ui.ctx().clone();
        // Cerrado, basta con abrirlo.
        let closed = got == LocalFiles::Closed;
        apply(app, &ctx, a, closed, to);
    }
}

fn title(ui: &mut Ui) {
    let c = theme::colors(ui);
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (r, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
        icons::paint(ui.painter(), r, Icon::Folder, c.text_muted, c.accent);
        let t = pick("Files on this computer", "Archivos en este equipo");
        ui.label(RichText::new(t).font(theme::bold_font(ui.ctx(), 13.0)).color(c.text));
    });
    ui.add_space(4.0);
}

fn offer(ui: &mut Ui, text: &str, button: &str, show: FilesShow, act: &mut Option<Act>) {
    ui.label(crate::iure::small(ui, text));
    ui.add_space(2.0);
    ui.horizontal_wrapped(|ui| {
        if ui.button(button).clicked() {
            *act = Some(Act::Show(show));
        }
        let tip = pick("You can turn it back on in Settings → Suite", "Se vuelve a encender en Ajustes → Suite");
        if ui.button(pick("Don't show this", "No mostrar esto")).on_hover_text(tip).clicked() {
            *act = Some(Act::Hide);
        }
    });
    ui.add_space(8.0);
}

fn group(
    ui: &mut Ui,
    g: &FileGroup,
    rows: usize,
    date: &dyn Fn(&LocalFile) -> String,
    clip: &str,
    act: &mut Option<Act>,
) {
    let c = theme::colors(ui);
    crate::iure::card(ui, |ui| {
        ui.add(egui::Label::new(RichText::new(&g.name).strong().color(c.text)).truncate());
        ui.add_space(2.0);
        for f in g.files.iter().take(rows) {
            row(ui, f, &date(f), clip, act);
        }
        if g.total > g.files.len().min(rows) as u64 {
            let t = format!("{} {} {}", pick("See all", "Ver los"), g.total, pick("in IureFiles", "en IureFiles"));
            if ui.add(egui::Button::new(RichText::new(t).small().color(c.accent)).frame(false)).clicked() {
                *act = Some(Act::Show(FilesShow::Group(g.id)));
            }
        }
    });
}

fn row(ui: &mut Ui, f: &LocalFile, date: &str, clip: &str, act: &mut Option<Act>) {
    let (c, d) = (theme::colors(ui), theme::density(ui.ctx()));
    let h = d.body_size() + d.small_size() + 12.0;
    // El renglón mide justo lo que hay: si pidiera más, el panel se ensancharía solo.
    let (all, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    let (r, side) = all.split_left_right_at_x(all.right() - 32.0);
    let resp = ui.interact(r, ui.scope_id().with(("local_file", &f.path)), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    iurefficient_ui::a11y::button(&resp, &f.name);
    if resp.hovered() || resp.has_focus() {
        ui.painter().rect_filled(r, 5.0, c.hover);
    }
    let lines = egui::UiBuilder::new().max_rect(r.shrink2(vec2(5.0, 3.0)));
    let t = &mut ui.new_child(lines.layout(egui::Layout::top_down(egui::Align::Min)));
    t.spacing_mut().item_spacing.y = 1.0;
    let text = |t: RichText| egui::Label::new(t).truncate().selectable(false).sense(Sense::empty());
    t.add(text(RichText::new(&f.name).color(c.text)));
    let parts = [f.folder.as_str(), date, &crate::widgets::human_size(usize::try_from(f.bytes).unwrap_or(0))];
    let line = parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" · ");
    t.add(text(crate::iure::small(t, line)));
    if resp.clicked() {
        *act = Some(Act::Open(f.clone()));
    }
    resp.context_menu(|ui| {
        let items = [
            (Icon::Open, pick("Open", "Abrir"), Act::Open(f.clone())),
            (Icon::Attachment, clip, Act::Attach(f.path.clone())),
            (Icon::Folder, pick("Show in its folder", "Mostrar en su carpeta"), Act::Reveal(f.path.clone())),
            (Icon::Link, pick("Copy path", "Copiar ruta"), Act::Copy(f.path.clone())),
        ];
        for (ic, label, a) in items {
            if icons::menu_item(ui, Some(ic), label).clicked() {
                *act = Some(a);
                ui.close();
            }
        }
    });
    resp.on_hover_text(f.path.display().to_string());
    let end = egui::Layout::right_to_left(egui::Align::Center);
    let b = &mut ui.new_child(egui::UiBuilder::new().max_rect(side).layout(end));
    if icons::icon_button(b, Icon::Attachment, &format!("{clip}: {}", f.name), true).clicked() {
        *act = Some(Act::Attach(f.path.clone()));
    }
}

fn gone(app: &mut DeskApp, p: &Path) -> bool {
    let gone = !p.is_file();
    if gone {
        app.local_files.at = None;
        app.notice(Notice::info(
            "That file is no longer there. IureFiles will find it again if it was moved.",
            "Ese archivo ya no está ahí. Si se movió, IureFiles lo volverá a encontrar.",
        ));
    }
    gone
}

fn apply(app: &mut DeskApp, ctx: &Context, a: Act, closed: bool, to: Option<&str>) {
    match a {
        Act::Open(f) => {
            if gone(app, &f.path) {
            } else if iuredesk_engine::attachments::is_dangerous(&f.path.to_string_lossy(), "") {
                // Un programa no se abre de un clic junto a un correo.
                if crate::capture(format!("reveal:{}", f.path.display())) || crate::attach_ui::reveal(&f.path) {
                    app.notice(Notice::info(
                        "It can run code, so it was shown in its folder instead of opening it.",
                        "Puede ejecutar código: en vez de abrirlo, se mostró en su carpeta.",
                    ));
                }
            } else {
                crate::files::open_path(app, &f.path);
            }
        }
        Act::Reveal(p) => {
            if !gone(app, &p) && !crate::capture(format!("reveal:{}", p.display())) && !crate::attach_ui::reveal(&p) {
                app.notice(Notice::error(Text::new("Could not open it.", "No se pudo abrir.")));
            }
        }
        Act::Copy(p) => {
            ctx.copy_text(p.display().to_string());
            app.notice(Notice::success("Path copied", "Ruta copiada"));
        }
        Act::Attach(p) => attach(app, ctx, &p, to),
        Act::Show(w) => {
            app.local_files.hurry = Some(Instant::now());
            let a = if closed { SuiteAction::Launch(SisterApp::Files) } else { SuiteAction::ShowInFiles(w) };
            app.suite.hub.run(a);
        }
        Act::Hide => {
            app.session.prefs.local_files = false;
            app.session.save_prefs();
            app.notice(Notice::info(
                "You can turn it back on in Settings → Suite.",
                "Puedes volver a encenderlo en Ajustes → Suite.",
            ));
        }
    }
}

/// Lo agrega al correo que se está escribiendo o, si no hay ninguno, a uno nuevo.
fn attach(app: &mut DeskApp, ctx: &Context, p: &Path, to: Option<&str>) {
    if gone(app, p) {
        return;
    }
    if app.composers.is_empty() {
        if let Some(to) = to {
            let mut d = app.session.compose_new(None);
            d.draft.to = iuredesk_engine::compose::lenient_addresses(to);
            app.open_composer(d);
        } else {
            app.run(ctx, "mail.reply");
        }
    }
    if let Some(w) = app.composers.last_mut() {
        w.attach(&[p.to_path_buf()]);
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        app.notice(Notice::success(format!("Attached: {name}"), format!("Adjuntado: {name}")));
    }
}

/// Ajustes → Suite.
pub(crate) fn settings(app: &mut DeskApp, ui: &mut Ui) {
    if !app.suite.hub.installed(SisterApp::Files) && app.local_files.got.is_none() {
        return;
    }
    let mut on = app.session.prefs.local_files;
    let t = pick(
        "Show next to each email the files I linked in IureFiles",
        "Mostrar junto a cada correo los archivos que ligué en IureFiles",
    );
    if ui.checkbox(&mut on, t).changed() {
        app.session.prefs.local_files = on;
        app.session.save_prefs();
    }
}
