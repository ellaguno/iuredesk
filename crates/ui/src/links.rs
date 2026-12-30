//! UX-40: los enlaces se abren y se copian igual en toda la aplicación. [`menu_items`] son las
//! opciones del clic derecho («Abrir enlace», «Copiar enlace» o «Copiar dirección»), [`label`]
//! pinta un texto cualquiera (correo en texto plano, lugar de una cita, notas de un contacto…) con
//! sus direcciones pulsables, y [`open`] las abre: `mailto:` en el redactor propio, el resto en el
//! navegador.

use std::ops::Range;

use egui::text::{ByteIndex, LayoutJob, LayoutSection};
use egui::text_selection::LabelSelectionState;
use egui::{Context, Id, Response, Stroke, Ui};
use iurefficient_ui::{pick, theme};

use crate::app::DeskApp;

/// Enlaces que se buscan en un texto, como mucho.
const MAX_LINKS: usize = 1_000;
/// Largo máximo de un enlace (bytes).
const MAX_LINK: usize = 8_192;

/// Un enlace dentro de un texto: dónde está (bytes) y a dónde lleva.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Found {
    pub range: Range<usize>,
    pub href: String,
}

/// Direcciones web (`https://…`, `http://…`, `www.…`) y de correo de un texto, en orden y sin la
/// puntuación que las rodea.
pub(crate) fn find(text: &str) -> Vec<Found> {
    let mut out: Vec<Found> = Vec::new();
    let mut end = 0usize;
    for (i, c) in text.char_indices() {
        if out.len() >= MAX_LINKS {
            break;
        }
        if i < end {
            continue;
        }
        let found = match c {
            'h' | 'H' | 'w' | 'W' => web_at(text, i),
            '@' => mail_at(text, i, end),
            _ => None,
        };
        if let Some(f) = found {
            end = f.range.end;
            out.push(f);
        }
    }
    out
}

fn web_at(text: &str, at: usize) -> Option<Found> {
    let rest = text.get(at..)?;
    let starts = |p: &&str| rest.get(..p.len()).is_some_and(|x| x.eq_ignore_ascii_case(p));
    let scheme = ["https://", "http://", "www."].into_iter().find(starts)?;
    if text.get(..at)?.chars().next_back().is_some_and(|p| p.is_alphanumeric() || p == '/' || p == '@') {
        return None;
    }
    let stop =
        |c: char| c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | '"' | '`' | '«' | '»' | '“' | '”');
    // Acotado antes de contar paréntesis: el texto llega de fuera.
    let len = rest.char_indices().find(|(k, c)| *k > MAX_LINK || stop(*c)).map_or(rest.len(), |(k, _)| k);
    let mut url = rest.get(..len)?;
    if url.len() > MAX_LINK {
        return None;
    }
    let count = |c: char| url.matches(c).count();
    let (mut round, mut square) = (count(')').saturating_sub(count('(')), count(']').saturating_sub(count('[')));
    while let Some(last) = url.chars().next_back() {
        let extra = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' | '…' => true,
            ')' if round > 0 => {
                round -= 1;
                true
            }
            ']' if square > 0 => {
                square -= 1;
                true
            }
            _ => false,
        };
        if !extra {
            break;
        }
        url = url.get(..url.len() - last.len_utf8())?;
    }
    if url.len() <= scheme.len() {
        return None;
    }
    let href = if scheme == "www." { format!("https://{url}") } else { url.to_string() };
    Some(Found { range: at..at + url.len(), href })
}

/// La dirección de correo alrededor de la `@` de `at`; `from` = fin del enlace anterior.
fn mail_at(text: &str, at: usize, from: usize) -> Option<Found> {
    let local = |c: &char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+' | '%');
    let before: usize = text.get(from..at)?.chars().rev().take(64).take_while(local).map(char::len_utf8).sum();
    let start = at - before;
    let start = start + text.get(start..at)?.find(|c: char| c != '.')?;
    let after = text.get(at + 1..)?;
    let domain = |c: &char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-');
    let n: usize = after.chars().take(253).take_while(domain).map(char::len_utf8).sum();
    let host = after.get(..n)?.trim_end_matches(['.', '-']);
    let (name, tld) = host.rsplit_once('.')?;
    if name.is_empty() || tld.len() < 2 || host.contains("..") {
        return None;
    }
    let end = at + 1 + host.len();
    Some(Found { range: start..end, href: format!("mailto:{}", text.get(start..end)?) })
}

/// La dirección de un `mailto:` (sin asunto ni demás datos).
fn mail_address(href: &str) -> Option<&str> {
    let h = href.trim();
    h.get(..7).filter(|p| p.eq_ignore_ascii_case("mailto:"))?;
    h.get(7..).map(|a| a.split('?').next().unwrap_or(a))
}

/// «Abrir enlace» y «Copiar enlace» (o «Copiar dirección») en un menú contextual. `true` si se
/// eligió abrir.
pub(crate) fn menu_items(ui: &mut Ui, href: &str) -> bool {
    let mail = mail_address(href);
    let (open, copy) = if mail.is_some() {
        (pick("Write to this address", "Escribir a esta dirección"), pick("Copy address", "Copiar dirección"))
    } else {
        (pick("Open link", "Abrir enlace"), pick("Copy link", "Copiar enlace"))
    };
    let opened = ui.button(open).clicked();
    if opened {
        ui.close();
    }
    if ui.button(copy).clicked() {
        ui.ctx().copy_text(mail.unwrap_or(href).to_string());
        ui.close();
    }
    opened
}

/// El enlace que había bajo el clic derecho en `resp`, mientras su menú siga abierto: al ir hacia
/// las opciones el puntero ya no está sobre el enlace. `here` es el que hay ahora bajo el puntero.
pub(crate) fn remembered(resp: &Response, here: Option<String>) -> Option<String> {
    let id = resp.id.with("menu-link");
    if resp.secondary_clicked() {
        resp.ctx.data_mut(|d| d.insert_temp(id, here));
    }
    resp.ctx.data(|d| d.get_temp::<Option<String>>(id)).flatten()
}

/// El destino del enlace junto al puntero, salvo con el menú de `resp` abierto (lo taparía).
pub(crate) fn tooltip(ui: &Ui, resp: &Response, text: &str) {
    if egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(resp)) {
        return;
    }
    egui::Tooltip::always_open(ui.ctx().clone(), ui.layer_id(), resp.id.with("link"), egui::PopupAnchor::Pointer)
        .show(|ui| ui.label(text));
}

fn request_id() -> Id {
    Id::unique("ux40-open-link")
}

/// Pide abrir un enlace desde donde no hay acceso a la aplicación; lo atiende [`frame`].
pub(crate) fn request_open(ctx: &Context, href: &str) {
    ctx.data_mut(|d| d.insert_temp(request_id(), href.to_string()));
    ctx.request_repaint_of(egui::ViewportId::ROOT);
}

/// Abre lo pedido con [`request_open`].
pub(crate) fn frame(app: &mut DeskApp, ctx: &Context) {
    if let Some(href) = ctx.data_mut(|d| d.remove_temp::<String>(request_id())) {
        open(app, &href);
    }
}

/// Abre un enlace: `mailto:` en el redactor, lo demás en el navegador; si no se puede, lo dice.
pub(crate) fn open(app: &mut DeskApp, href: &str) {
    if mail_address(href).is_some() {
        if let Some(d) = app.session.compose_mailto(href) {
            app.open_composer(d);
        }
    } else if !crate::open_url(href) {
        app.notice(iuredesk_engine::Notice::error(iuredesk_engine::Text::new(
            "Could not open the link.",
            "No se pudo abrir el enlace.",
        )));
    }
}

/// El mismo texto con los tramos de `links` en el color y subrayado de un enlace.
fn paint_links(job: &mut LayoutJob, links: &[Found], color: egui::Color32) {
    let mut sections = Vec::with_capacity(job.sections.len() + links.len() * 2);
    let mut next = links.iter().peekable();
    for s in std::mem::take(&mut job.sections) {
        let (mut at, end) = (s.byte_range.start.0, s.byte_range.end.0);
        let mut space = s.leading_space;
        let mut push = |r: Range<usize>, link: bool| {
            if r.is_empty() {
                return;
            }
            let mut format = s.format.clone();
            if link {
                format.color = color;
                format.underline = Stroke::new(1.0, color);
            }
            let byte_range = ByteIndex(r.start)..ByteIndex(r.end);
            sections.push(LayoutSection { leading_space: std::mem::take(&mut space), byte_range, format });
        };
        while let Some(l) = next.peek() {
            if l.range.start >= end {
                break;
            }
            let (a, b) = (l.range.start.max(at), l.range.end.min(end));
            push(at..a, false);
            push(a..b.max(a), true);
            at = b.max(a);
            if l.range.end > end {
                break;
            }
            next.next();
        }
        push(at..end, false);
    }
    job.sections = sections;
}

/// Texto seleccionable con sus direcciones como enlaces: un clic las abre y el clic derecho las
/// copia. Sin enlaces, un texto normal cuyo menú copia todo.
pub(crate) fn label(ui: &mut Ui, mut job: LayoutJob) -> Response {
    let links = find(&job.text);
    paint_links(&mut job, &links, theme::colors(ui).accent);
    let (pos, galley, resp) = egui::Label::new(job).selectable(true).wrap().layout_in_ui(ui);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, galley.text()));
    if !ui.is_rect_visible(resp.rect) {
        return resp;
    }
    let here = resp.hover_pos().or(resp.interact_pointer_pos()).filter(|_| !links.is_empty()).and_then(|p| {
        let p = p - pos;
        let cursor = galley.cursor_from_pos(p);
        // El hueco a la derecha de una línea que acaba en un enlace no es el enlace.
        let caret = galley.pos_from_cursor(cursor);
        if !caret.expand2(egui::vec2(caret.height(), 3.0)).contains(p.to_pos2()) {
            return None;
        }
        let at = galley.text().char_indices().nth(cursor.index.0).map_or(galley.text().len(), |(b, _)| b);
        links.iter().find(|l| l.range.start <= at && at <= l.range.end).map(|l| l.href.clone())
    });
    LabelSelectionState::label_text_selection(ui, &resp, pos, galley.clone(), ui.visuals().text_color(), Stroke::NONE);
    if here.is_some() && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if resp.clicked()
        && let Some(href) = &here
    {
        request_open(ui.ctx(), href);
    }
    let link = remembered(&resp, here);
    resp.context_menu(|ui| {
        if let Some(href) = &link {
            if menu_items(ui, href) {
                request_open(ui.ctx(), href);
            }
            ui.separator();
        }
        if ui.button(pick("Copy all the text", "Copiar todo el texto")).clicked() {
            ui.ctx().copy_text(galley.text().trim_end().to_string());
            ui.close();
        }
    });
    resp
}

/// [`label`] con el tamaño de letra normal y ese color.
pub(crate) fn text(ui: &mut Ui, text: &str, color: egui::Color32) -> Response {
    let font = egui::TextStyle::Body.resolve(ui.style());
    label(ui, LayoutJob::simple(text.to_string(), font, color, f32::INFINITY))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hrefs(t: &str) -> Vec<String> {
        find(t).into_iter().map(|f| f.href).collect()
    }

    #[test]
    fn finds_addresses_without_the_punctuation_around_them() {
        assert_eq!(
            hrefs("Ve a https://x.mx/a_(b), (http://y.mx/?q=1) o www.z.mx. Escribe a <ana.p+1@x.com.mx>."),
            ["https://x.mx/a_(b)", "http://y.mx/?q=1", "https://www.z.mx", "mailto:ana.p+1@x.com.mx"]
        );
        assert_eq!(hrefs("HTTPS://X.MX/é [https://x.mx/b]"), ["HTTPS://X.MX/é", "https://x.mx/b"]);
        assert_eq!(hrefs("https://u@x.mx/c y mailto:a@b.mx"), ["https://u@x.mx/c", "mailto:a@b.mx"]);
        for none in ["https://", "http://.", "www.", "a@b", "@x.mx", "...@x.mx", "awww.x.mx", "a@b..mx", "é@"] {
            assert!(hrefs(none).is_empty(), "{none}");
        }
    }

    #[test]
    fn hostile_text_is_bounded() {
        assert!(hrefs(&format!("https://{}", "a".repeat(100_000))).is_empty());
        assert_eq!(find(&"https://x.mx ".repeat(5_000)).len(), MAX_LINKS);
        assert_eq!(hrefs(&format!("https://x.mx/{}", ")".repeat(5_000))), ["https://x.mx/"]);
    }

    #[test]
    fn painting_keeps_the_whole_text() {
        let t = "é https://x.mx/ñ fin\na@b.mx";
        let mut job = LayoutJob::default();
        // Un cambio de formato a mitad del enlace.
        for part in [&t[..10], &t[10..]] {
            let size = part.len() as f32;
            job.append(part, 0.0, egui::TextFormat::simple(egui::FontId::proportional(size), egui::Color32::RED));
        }
        paint_links(&mut job, &find(t), egui::Color32::BLUE);
        let mut at = 0;
        let mut blue = String::new();
        for s in &job.sections {
            assert_eq!(s.byte_range.start.0, at, "sin huecos");
            at = s.byte_range.end.0;
            if s.format.color == egui::Color32::BLUE {
                blue.push_str(&t[s.byte_range.start.0..at]);
            }
        }
        assert_eq!(at, t.len());
        assert_eq!(blue, "https://x.mx/ña@b.mx");
    }
}
