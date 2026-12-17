//! P.11: revisar contactos duplicados. Una ventana con cada grupo (quién se queda, qué datos tiene
//! cada uno y por qué parecen la misma persona) y, por grupo, «Fusionar» o «No son duplicados»;
//! arriba, «Fusionar todos». Todo con deshacer (lo hace el motor).

use egui::{Context, RichText};
use iuredesk_engine::contacts_dedup::{DupGroup, merge};
use iuredesk_engine::lang::pick;
use iuredesk_model::{Contact, ContactId};
use iurefficient_ui::theme;

use crate::app::DeskApp;

/// Abre la revisión (en Contactos).
pub(crate) fn open(app: &mut DeskApp) {
    app.session.module = iuredesk_engine::Module::Contacts;
    app.pim.dup_open = true;
}

/// ¿Está abierta? (pruebas y bloqueo de atajos)
pub(crate) fn is_open(app: &DeskApp) -> bool {
    app.pim.dup_open
}

enum Act {
    Merge(Vec<ContactId>),
    Ignore(Vec<ContactId>),
    MergeAll,
    Close,
}

fn lines(c: &Contact) -> String {
    let mut v: Vec<&str> = Vec::new();
    v.extend(c.emails.iter().map(|e| e.value.as_str()));
    v.extend(c.phones.iter().map(|p| p.value.as_str()));
    if !c.org.trim().is_empty() {
        v.push(c.org.as_str());
    }
    v.into_iter().filter(|s| !s.trim().is_empty()).take(6).collect::<Vec<_>>().join(" · ")
}

/// La ventana, si está abierta.
pub(crate) fn show(app: &mut DeskApp, ctx: &Context) {
    if !app.pim.dup_open {
        return;
    }
    let groups: Vec<DupGroup> = app.session.contact_duplicates();
    let contacts: Vec<Vec<Contact>> =
        groups.iter().map(|g| g.ids.iter().filter_map(|&id| app.session.contact(id)).collect()).collect();
    let mut act: Option<Act> = None;
    let modal = egui::Modal::new(egui::Id::unique("contact-duplicates")).show(ctx, |ui| {
        ui.set_width(560.0);
        let c = theme::colors(ui);
        ui.horizontal(|ui| {
            ui.label(RichText::new(pick("Duplicate contacts", "Contactos duplicados")).font(theme::bold_font(ctx, 18.0)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if groups.len() > 1
                    && iurefficient_ui::primary_button(ui, &format!("{} ({})", pick("Merge all", "Fusionar todos"), groups.len()))
                        .clicked()
                {
                    act = Some(Act::MergeAll);
                }
            });
        });
        ui.add_space(4.0);
        if groups.is_empty() {
            ui.add_space(12.0);
            ui.label(RichText::new(pick(
                "No duplicates: every contact looks like a different person.",
                "Sin duplicados: cada contacto parece una persona distinta.",
            ))
            .color(c.text_muted));
        } else {
            ui.label(
                RichText::new(pick(
                    "Merging keeps the most complete contact and adds what the others have. Nothing is lost, and you can undo it.",
                    "Fusionar conserva el contacto más completo y le agrega lo que tienen los demás. No se pierde nada y se puede deshacer.",
                ))
                .color(c.text_muted),
            );
        }
        ui.add_space(8.0);
        egui::ScrollArea::vertical().max_height(460.0).auto_shrink([false, true]).show(ui, |ui| {
            for (gi, (g, cs)) in groups.iter().zip(&contacts).enumerate() {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let why = g.reasons.iter().map(|r| r.label()).collect::<Vec<_>>().join(", ");
                    let mut chars = why.chars();
                    let why = chars.next().map(|f| f.to_uppercase().chain(chars).collect()).unwrap_or(why);
                    // Cómo se llamará el que quede (puede tomar el nombre completo de otro).
                    let result = cs.split_first().map(|(k, rest)| merge(k, rest));
                    let name = result.as_ref().and_then(iuredesk_engine::session::contact_display_name);
                    let why = match name {
                        Some(n) => format!("{why} → {} «{n}»", pick("result:", "quedará:")),
                        None => why,
                    };
                    ui.label(RichText::new(why).color(c.text_muted).size(theme::density(ctx).small_size()));
                    for (i, ct) in cs.iter().enumerate() {
                        ui.horizontal(|ui| {
                            let name = iuredesk_engine::session::contact_display_name(ct)
                                .unwrap_or_else(|| pick("(No name)", "(Sin nombre)").to_string());
                            let label = RichText::new(name).color(c.text);
                            ui.label(if i == 0 { label.strong() } else { label });
                            if i == 0 {
                                ui.label(RichText::new(pick("· stays", "· se queda")).color(c.accent));
                            }
                        });
                        let sub = lines(ct);
                        if !sub.is_empty() {
                            ui.label(RichText::new(sub).color(c.text_muted).size(theme::density(ctx).small_size()));
                        }
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let n = cs.len();
                        if ui
                            .button(format!("{} ({n})", pick("Merge", "Fusionar")))
                            .on_hover_text(pick("Combine into one contact", "Juntar en un solo contacto"))
                            .clicked()
                        {
                            act = Some(Act::Merge(g.ids.clone()));
                        }
                        if ui
                            .button(pick("Not duplicates", "No son duplicados"))
                            .on_hover_text(pick("Don't suggest this group again", "No volver a proponer este grupo"))
                            .clicked()
                        {
                            act = Some(Act::Ignore(g.ids.clone()));
                        }
                    });
                });
                if gi + 1 < groups.len() {
                    ui.add_space(6.0);
                }
            }
        });
        ui.add_space(10.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button(pick("Close", "Cerrar")).clicked() {
                act = Some(Act::Close);
            }
        });
    });
    if modal.should_close() && act.is_none() {
        act = Some(Act::Close);
    }
    match act {
        Some(Act::Merge(ids)) => {
            app.session.set_contact_selection(ids);
            app.run(ctx, "contacts.merge");
            if let Some(&keep) = app.session.contact_selection().first() {
                app.pim.reveal_contact = Some(keep);
            }
        }
        Some(Act::Ignore(ids)) => {
            let out = app.session.ignore_duplicates(&ids);
            app.outcome(ctx, out);
        }
        Some(Act::MergeAll) => app.run(ctx, "contacts.merge_duplicates:yes"),
        Some(Act::Close) => app.pim.dup_open = false,
        None => {}
    }
}
