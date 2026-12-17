//! Ajustes: una lista de secciones a la izquierda («Cuentas» primero) y su contenido a la
//! derecha. Cuentas: cada una con su proveedor, estado y acciones (editar, volver a iniciar
//! sesión, sincronizar ahora, quitar); el editor cambia nombre, firma, identidades y, en las de
//! IMAP/SMTP, los servidores con «Probar conexión». Apariencia: tema, densidad y tipografía.

use egui::{Context, RichText, Ui};
use iuredesk_engine::session::{ConnectionTest, kind_label, servers_editable};
use iuredesk_engine::{AccountRow, DensityPref, ShortcutScheme, StartPref, Text, ThemePref};
use iuredesk_model::account::{Account, Identity, Protocol};
use iurefficient_ui::fonts::FontChoice;
use iurefficient_ui::{
    Banner, Icon, Severity, avatar, icons, lang, pick, section_label, segmented, sidebar_item, theme,
};

use crate::app::{DeskApp, set_language};

/// Secciones de los ajustes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Section {
    #[default]
    Accounts,
    General,
    Appearance,
    Mail,
    /// UX-5: imágenes remotas y rastreo.
    Privacy,
    /// Reglas, categorías y respuesta automática (F5.3).
    Rules,
    /// Etiquetas y sus colores (F5.3).
    Labels,
    Integrations,
    /// Rendimiento y diagnóstico (R2.1).
    Advanced,
}

impl Section {
    const ALL: [Section; 9] = [
        Section::Accounts,
        Section::General,
        Section::Appearance,
        Section::Mail,
        Section::Privacy,
        Section::Rules,
        Section::Labels,
        Section::Integrations,
        Section::Advanced,
    ];

    fn label(self) -> &'static str {
        match self {
            Section::Accounts => pick("Accounts", "Cuentas"),
            Section::General => pick("General", "General"),
            Section::Appearance => pick("Appearance", "Apariencia"),
            Section::Mail => pick("Mail", "Correo"),
            Section::Privacy => pick("Privacy", "Privacidad"),
            Section::Rules => pick("Rules", "Reglas"),
            Section::Labels => pick("Labels", "Etiquetas"),
            Section::Integrations => pick("Integrations", "Integraciones"),
            Section::Advanced => pick("Advanced", "Avanzado"),
        }
    }

    fn icon(self) -> Icon {
        match self {
            Section::Accounts => Icon::Person,
            Section::General => Icon::Settings,
            Section::Appearance => Icon::Sun,
            Section::Mail => Icon::Mail,
            Section::Privacy => Icon::Lock,
            Section::Rules => Icon::Filter,
            Section::Labels => Icon::Tag,
            Section::Integrations => Icon::Sparkle,
            Section::Advanced => Icon::Bolt,
        }
    }
}

/// Una cuenta en edición.
pub struct AccountEditor {
    pub(crate) account: Account,
    signature: String,
    /// Contraseña nueva (vacía: se conserva la del llavero).
    password: String,
}

/// Estado de los ajustes.
#[derive(Default)]
pub struct AccountsUi {
    pub(crate) section: Section,
    /// Firma en edición por dirección (cuentas sin editor: el buzón de ejemplo).
    signatures: std::collections::HashMap<String, String>,
    /// F1.2: imagen para la firma que se está eligiendo y preparando en segundo plano: dirección
    /// de la firma y resultado (nombre y bytes ya reducidos).
    sig_image: Option<(String, std::sync::mpsc::Receiver<Option<Result<(String, Vec<u8>), Text>>>)>,
    /// Cuenta pendiente de confirmar que se quita.
    pub(crate) confirm_remove: Option<String>,
    pub(crate) editor: Option<AccountEditor>,
    /// R1.2: «Abrir al iniciar sesión» leído del sistema (una vez por apertura de Ajustes).
    autostart: Option<iuredesk_desktop::autostart::State>,
    /// F8.1: Microsoft de la organización en edición (*client id*, inquilino); `None` = leer de
    /// las preferencias.
    ms_org: Option<(String, String)>,
    /// F8.1: cuenta en la que está abierto «Agregar buzón compartido» y la dirección escrita.
    shared_for: Option<String>,
    shared_addr: String,
}

/// Abre el editor de una cuenta.
pub(crate) fn open_editor(app: &mut DeskApp, id: &str) {
    let Some(account) = app.session.account(id).cloned() else { return };
    let signature = app.session.signature_markdown(&account.email);
    app.session.clear_connection_test();
    app.settings_ui.editor = Some(AccountEditor { account, signature, password: String::new() });
}

pub fn show(app: &mut DeskApp, ctx: &Context) {
    if !app.settings_open {
        app.settings_ui.autostart = None;
        return;
    }
    poll_signature_image(app);
    let mut open = true;
    let mut run: Option<String> = None;
    let max_h = (ctx.content_rect().height() - 150.0).clamp(200.0, 700.0);
    egui::Window::new(pick("Settings", "Ajustes"))
        .id(egui::Id::unique("settings"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_TOP, [0.0, 56.0])
        .default_width(760.0)
        .show(ctx, |ui| {
            ui.set_min_width(720.0);
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(170.0);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for s in Section::ALL {
                        let count = if s == Section::Accounts {
                            u32::try_from(app.session.accounts_overview().len()).unwrap_or(0)
                        } else {
                            0
                        };
                        if sidebar_item(ui, Some(s.icon()), s.label(), count, app.settings_ui.section == s).clicked() {
                            app.settings_ui.section = s;
                        }
                    }
                });
                ui.separator();
                ui.vertical(|ui| {
                    ui.set_width(520.0);
                    ui.set_min_height(max_h.min(620.0));
                    egui::ScrollArea::vertical().max_height(max_h).auto_shrink([false, false]).show(ui, |ui| match app
                        .settings_ui
                        .section
                    {
                        Section::Accounts => accounts(app, ui, &mut run),
                        Section::General => general(app, ui, &mut run),
                        Section::Appearance => appearance(app, ui, &mut run),
                        Section::Mail => mail(app, ui),
                        Section::Privacy => {
                            crate::remote_images_ui::settings_section(app, ui);
                            ui.add_space(14.0);
                            local_encryption(app, ui);
                        }
                        Section::Rules => crate::rules_ui::settings_section(app, ui),
                        Section::Labels => crate::rules_ui::labels_section(app, ui),
                        Section::Integrations => {
                            crate::iure::settings_section(app, ui);
                            crate::assistant::settings_section(app, ui);
                            crate::import_ui::settings_section(app, ui);
                            crate::suite_ui::settings_section(app, ui);
                        }
                        Section::Advanced => crate::diagnostics::section(app, ui),
                    });
                });
            });
        });
    editor_window(app, ctx);
    if !open {
        app.settings_open = false;
        app.settings_ui.editor = None;
    }
    if let Some(id) = run {
        if id == "app.add_account" {
            app.settings_open = false;
        }
        app.run(ctx, &id);
    }
}

fn muted(ui: &mut Ui, text: &str) {
    let c = theme::colors(ui);
    ui.add(
        egui::Label::new(RichText::new(text).color(c.text_muted).size(theme::density(ui.ctx()).small_size())).wrap(),
    );
}

// ------------------------------------------------------------------------------------ cuentas

/// Letra del proveedor para su avatar.
fn provider_mark(kind: iuredesk_model::account::AccountKind) -> &'static str {
    use iuredesk_model::account::AccountKind;
    match kind {
        AccountKind::Gmail => "G",
        AccountKind::Microsoft365 => "M",
        AccountKind::ICloud => "C",
        AccountKind::Iurefficient => "U",
        AccountKind::Exchange => "E",
        AccountKind::Generic => "@",
    }
}

/// Estado de una cuenta en palabras y su color.
fn status_of(r: &AccountRow, c: &iurefficient_ui::Palette) -> (String, egui::Color32) {
    match &r.status {
        Some(iuredesk_engine::AccountSync::Error { reauth: true, .. }) => {
            (pick("Needs you to sign in again", "Hay que volver a iniciar sesión").to_string(), c.warning)
        }
        Some(s @ iuredesk_engine::AccountSync::Error { .. }) => (s.label(), c.danger),
        Some(s @ iuredesk_engine::AccountSync::Offline(_)) => (s.label(), c.warning),
        Some(s @ iuredesk_engine::AccountSync::Ready { .. }) => (format!("OK · {}", s.label()), c.success),
        Some(s) => (s.label(), c.text_muted),
        None => (String::new(), c.text_muted),
    }
}

fn accounts(app: &mut DeskApp, ui: &mut Ui, run: &mut Option<String>) {
    let c = theme::colors(ui);
    let rows = app.session.accounts_overview();
    section_label(ui, pick("Accounts", "Cuentas"));
    muted(
        ui,
        pick(
            "Your mail, calendar and contacts accounts. Right-click an account in the folder list for the same options.",
            "Tus cuentas de correo, calendario y contactos. Con clic derecho sobre una cuenta en la lista de carpetas tienes las mismas opciones.",
        ),
    );
    ui.add_space(8.0);
    let mut edit: Option<String> = None;
    let mut remove: Option<String> = None;
    let mut reauth: Option<String> = None;
    let mut sync: Option<String> = None;
    let mut save_sig: Option<(String, String)> = None;
    let sig_images = signature_images(app);
    let mut pick_for: Option<String> = None;
    let mut shared_submit: Option<(String, String)> = None;
    let mut shared_close = false;
    let shared_add = app.session.shared_add.clone();
    for r in &rows {
        let shared_of = r.account.as_ref().and_then(|a| a.shared_of.clone());
        let owner_email = shared_of
            .as_ref()
            .and_then(|o| rows.iter().find(|x| &x.id == o))
            .map(|x| x.email.clone())
            .unwrap_or_default();
        let opens_shared = r.account.as_ref().is_some_and(iuredesk_engine::session::can_open_shared);
        egui::Frame::new()
            .fill(c.surface_alt)
            .stroke(egui::Stroke::new(1.0, c.separator))
            .corner_radius(8)
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let kind = kind_label(r.kind);
                    avatar(ui, provider_mark(r.kind), kind, 36.0);
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&r.email).strong().color(c.text));
                            iurefficient_ui::badge(ui, kind, iurefficient_ui::BadgeKind::Neutral);
                        });
                        let mut detail = r.name.clone();
                        if shared_of.is_some() {
                            detail = format!("{} {owner_email}", pick("Shared mailbox · opened with", "Buzón compartido · se abre con"));
                        } else if !r.server.is_empty() {
                            if !detail.is_empty() {
                                detail.push_str(" · ");
                            }
                            detail.push_str(&r.server);
                        }
                        if !detail.is_empty() {
                            ui.label(RichText::new(detail).color(c.text_muted));
                        }
                        let (st, ink) = status_of(r, &c);
                        if !st.is_empty() {
                            ui.add(egui::Label::new(RichText::new(st).color(ink)).wrap());
                        }
                    });
                });
                if r.id.is_empty() {
                    // Buzón de ejemplo: solo la firma.
                    ui.add_space(4.0);
                    ui.label(RichText::new(pick("Signature", "Firma")).color(c.text_muted));
                    let text =
                        app.settings_ui.signatures.entry(r.email.clone()).or_insert_with(|| r.signature.clone());
                    let (changed, insert) = signature_editor(ui, ("sig-sample", &r.email), text, &sig_images);
                    if changed && *text != r.signature {
                        save_sig = Some((r.email.clone(), text.clone()));
                    }
                    if insert {
                        pick_for = Some(r.email.clone());
                    }
                    return;
                }
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button(pick("Edit…", "Editar…")).clicked() {
                        edit = Some(r.id.clone());
                    }
                    let signin = pick("Sign in again…", "Volver a iniciar sesión…");
                    let b = if r.needs_signin() {
                        ui.add(egui::Button::new(RichText::new(signin).color(c.on_accent)).fill(c.accent))
                    } else {
                        ui.button(signin)
                    };
                    if b.clicked() {
                        reauth = Some(r.id.clone());
                    }
                    if ui.button(pick("Sync now", "Sincronizar ahora")).clicked() {
                        sync = Some(r.id.clone());
                    }
                    if opens_shared
                        && app.settings_ui.shared_for.as_deref() != Some(r.id.as_str())
                        && ui
                            .button(pick("Shared mailbox…", "Buzón compartido…"))
                            .on_hover_text(pick(
                                "Open a shared or delegated mailbox you have access to (sales@, reception@…).",
                                "Abre un buzón compartido o delegado al que tengas acceso (ventas@, recepción@…).",
                            ))
                            .clicked()
                    {
                        app.settings_ui.shared_for = Some(r.id.clone());
                        app.settings_ui.shared_addr.clear();
                        shared_close = true;
                    }
                    if ui.button(RichText::new(pick("Remove account…", "Eliminar cuenta…")).color(c.danger)).clicked() {
                        app.settings_ui.confirm_remove = Some(r.id.clone());
                    }
                });
                if app.settings_ui.shared_for.as_deref() == Some(r.id.as_str()) {
                    ui.add_space(6.0);
                    let running = shared_add.as_ref().is_some_and(|a| a.owner == r.id && a.running());
                    ui.horizontal_wrapped(|ui| {
                        let edit = ui.add_enabled(
                            !running,
                            egui::TextEdit::singleline(&mut app.settings_ui.shared_addr)
                                .desired_width(260.0)
                                .hint_text(pick("sales@contoso.com", "ventas@contoso.com")),
                        );
                        let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if running {
                            ui.spinner();
                            ui.label(RichText::new(pick("Checking access…", "Comprobando el acceso…")).color(c.text_muted));
                        } else {
                            let ready = !app.settings_ui.shared_addr.trim().is_empty();
                            if (ui.add_enabled(ready, egui::Button::new(pick("Add", "Agregar"))).clicked() || enter) && ready {
                                shared_submit = Some((r.id.clone(), app.settings_ui.shared_addr.clone()));
                            }
                        }
                        if ui.button(pick("Cancel", "Cancelar")).clicked() {
                            app.settings_ui.shared_for = None;
                            shared_close = true;
                        }
                    });
                    if let Some(f) = shared_add.as_ref().filter(|a| a.owner == r.id).and_then(|a| a.failure.as_ref()) {
                        ui.add_space(4.0);
                        Banner::new(Severity::Warning, f.text.get()).show(ui);
                        if f.reauth_owner && ui.button(pick("Sign in again…", "Volver a iniciar sesión…")).clicked() {
                            reauth = Some(r.id.clone());
                        }
                    }
                }
                if app.settings_ui.confirm_remove.as_deref() == Some(r.id.as_str()) {
                    ui.add_space(6.0);
                    egui::Frame::new()
                        .stroke(egui::Stroke::new(1.0, c.danger))
                        .corner_radius(6)
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!(
                                        "{} {}",
                                        pick("Remove", "¿Eliminar"),
                                        r.email
                                    ) + pick(" from IureDesk?", " de IureDesk?"))
                                    .strong()
                                    .color(c.text),
                                )
                                .wrap(),
                            );
                            muted(
                                ui,
                                pick(
                                    "Its mail, folders, calendars, contacts and tasks downloaded to this computer, and its passwords in the system keyring, are deleted. Nothing is deleted on the server: you can add it again at any time. This can't be undone.",
                                    "Se borran de este equipo sus correos, carpetas, calendarios, contactos y tareas descargados, y sus contraseñas del llavero del sistema. En el servidor no se borra nada: puedes volver a agregarla cuando quieras. Esto no se puede deshacer.",
                                ),
                            );
                            ui.horizontal(|ui| {
                                let yes = ui.add(
                                    egui::Button::new(
                                        RichText::new(pick("Yes, remove", "Sí, eliminar")).color(c.on_accent),
                                    )
                                    .fill(c.danger),
                                );
                                if yes.clicked() {
                                    remove = Some(r.id.clone());
                                }
                                if ui.button(pick("Cancel", "Cancelar")).clicked() {
                                    app.settings_ui.confirm_remove = None;
                                }
                            });
                        });
                }
            });
        ui.add_space(6.0);
    }
    if rows.is_empty() {
        muted(ui, pick("There are no accounts yet.", "Todavía no hay cuentas."));
    }
    if ui.button(pick("Add account…", "Agregar cuenta…")).clicked() {
        *run = Some("app.add_account".into());
    }
    ui.add_space(12.0);
    microsoft_org(app, ui);
    let ctx = ui.ctx().clone();
    if shared_close {
        app.session.close_shared_add();
    }
    if let Some((owner, addr)) = shared_submit
        && let Err(t) = app.session.add_shared_mailbox(&owner, &addr)
    {
        app.notice(iuredesk_engine::Notice::error(t));
    }
    // Agregado: se cierra el formulario.
    if shared_add.as_ref().is_some_and(|a| a.done()) {
        app.settings_ui.shared_for = None;
        app.session.close_shared_add();
    }
    if let Some((email, text)) = save_sig {
        app.session.set_signature_markdown(&email, &text);
    }
    if let Some(email) = pick_for {
        pick_signature_image(app, email);
    }
    if let Some(id) = edit {
        open_editor(app, &id);
    }
    if let Some(id) = sync {
        app.session.sync_account_now(&id);
        app.notice(iuredesk_engine::Notice::info("Syncing…", "Sincronizando…"));
    }
    if let Some(id) = remove {
        app.settings_ui.confirm_remove = None;
        if app.settings_ui.editor.as_ref().is_some_and(|e| e.account.id == id) {
            app.settings_ui.editor = None;
        }
        match app.session.remove_account(&id) {
            Ok(out) => app.outcome(&ctx, out),
            Err(e) => app.notice(iuredesk_engine::Notice::error(e.text())),
        }
    }
    if let Some(id) = reauth {
        app.settings_open = false;
        app.session.reauth_account(&id);
    }
}

/// F8.1: *client id* e inquilino de Microsoft de la organización (plegado: casi nadie lo necesita).
fn microsoft_org(app: &mut DeskApp, ui: &mut Ui) {
    let saved = app.session.prefs.microsoft_org.clone();
    egui::CollapsingHeader::new(pick("Microsoft 365 of your organization", "Microsoft 365 de tu organización"))
        .id_salt("settings_ms_org")
        .default_open(!saved.is_empty())
        .show(ui, |ui| {
            muted(
                ui,
                pick(
                    "Only if your IT department registered IureDesk in its own Microsoft Entra or asks you to sign in to its organization. Applies to new sign-ins; Microsoft accounts already added may ask you to sign in again.",
                    "Solo si tu área de TI registró IureDesk en su propio Microsoft Entra o te pide entrar con su organización. Vale para los inicios de sesión nuevos; las cuentas de Microsoft ya agregadas pueden pedirte volver a iniciar sesión.",
                ),
            );
            let (id, tenant) = app
                .settings_ui
                .ms_org
                .get_or_insert_with(|| (saved.client_id.clone(), saved.tenant.clone()));
            egui::Grid::new("ms_org_grid").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                ui.label(pick("Application (client) id", "Id. de aplicación (cliente)"));
                ui.add(
                    egui::TextEdit::singleline(id)
                        .desired_width(320.0)
                        .hint_text(pick("Empty: IureDesk's", "Vacío: el de IureDesk")),
                );
                ui.end_row();
                ui.label(pick("Organization", "Organización"));
                ui.add(
                    egui::TextEdit::singleline(tenant)
                        .desired_width(320.0)
                        .hint_text(pick("contoso.com or tenant id", "contoso.com o Id. de inquilino")),
                );
                ui.end_row();
            });
            let (id, tenant) = (id.clone(), tenant.clone());
            let changed = id.trim() != saved.client_id || tenant.trim().to_ascii_lowercase() != saved.tenant;
            ui.horizontal(|ui| {
                if ui.add_enabled(changed, egui::Button::new(pick("Save", "Guardar"))).clicked() {
                    match app.session.set_microsoft_org(&id, &tenant) {
                        Ok(()) => {
                            app.settings_ui.ms_org = None;
                            app.notice(iuredesk_engine::Notice::success("Saved.", "Guardado."));
                        }
                        Err(t) => app.notice(iuredesk_engine::Notice::error(t)),
                    }
                }
                if !saved.is_empty() && ui.button(pick("Use IureDesk's", "Usar los de IureDesk")).clicked() {
                    let _ = app.session.set_microsoft_org("", "");
                    app.settings_ui.ms_org = None;
                }
            });
        });
}

/// Ventana del editor de una cuenta.
fn editor_window(app: &mut DeskApp, ctx: &Context) {
    let Some(mut ed) = app.settings_ui.editor.take() else { return };
    let mut open = true;
    let mut close = false;
    let mut save = false;
    let mut test = false;
    let test_state = app.session.connection_test(&ed.account.id).cloned();
    let editable = servers_editable(&ed.account);
    let sig_images = signature_images(app);
    let mut pick_image = false;
    // Modal: siempre encima de los ajustes (una ventana normal podía quedar detrás).
    let modal = egui::Modal::new(egui::Id::unique("account-editor")).show(ctx, |ui| {
            ui.set_width(540.0);
            let c = theme::colors(ui);
            ui.heading(pick("Edit account", "Editar cuenta"));
            ui.separator();
            egui::ScrollArea::vertical().max_height((ctx.content_rect().height() - 240.0).max(200.0)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    avatar(ui, provider_mark(ed.account.kind), kind_label(ed.account.kind), 32.0);
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&ed.account.email).strong().color(c.text));
                        ui.label(RichText::new(kind_label(ed.account.kind)).color(c.text_muted));
                    });
                });
                ui.add_space(10.0);
                section_label(ui, pick("Name and signature", "Nombre y firma"));
                egui::Grid::new("acc-name").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                    let l = ui.label(pick("Your name", "Tu nombre"));
                    ui.add(egui::TextEdit::singleline(&mut ed.account.display_name).desired_width(300.0))
                        .labelled_by(l.id);
                    ui.end_row();
                });
                ui.label(RichText::new(pick("Signature", "Firma")).color(c.text_muted));
                if signature_editor(ui, ("sig-account", &ed.account.email), &mut ed.signature, &sig_images).1 {
                    pick_image = true;
                }
                ui.add_space(10.0);
                section_label(ui, pick("Identities (From:)", "Identidades (De:)"));
                muted(
                    ui,
                    pick(
                        "Other addresses you can send from with this account.",
                        "Otras direcciones desde las que puedes enviar con esta cuenta.",
                    ),
                );
                let mut drop: Option<usize> = None;
                for (i, idn) in ed.account.identities.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut idn.name)
                                .desired_width(150.0)
                                .hint_text(pick("Name", "Nombre")),
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut idn.email)
                                .desired_width(220.0)
                                .hint_text(pick("address@example.com", "direccion@ejemplo.com")),
                        );
                        if icons::icon_button(ui, Icon::Close, pick("Remove identity", "Quitar identidad"), true)
                            .clicked()
                        {
                            drop = Some(i);
                        }
                    });
                }
                if let Some(i) = drop
                    && i < ed.account.identities.len()
                {
                    ed.account.identities.remove(i);
                }
                if ui.button(pick("Add identity", "Agregar identidad")).clicked() && ed.account.identities.len() < 50 {
                    ed.account.identities.push(Identity {
                        name: ed.account.display_name.clone(),
                        email: String::new(),
                        signature: None,
                        reply_to: None,
                    });
                }
                ui.add_space(10.0);
                if editable {
                    let ews = ed.account.incoming.protocol == Protocol::Ews;
                    let proto = match ed.account.incoming.protocol {
                        Protocol::Pop3 => "POP3",
                        Protocol::Ews => "Exchange",
                        _ => "IMAP",
                    };
                    let label = if ews { pick("Exchange server", "Servidor de Exchange") } else { pick("Incoming mail", "Correo entrante") };
                    section_label(ui, &format!("{label} ({proto})"));
                    crate::server_form::server_fields(ui, "acc-in", &mut ed.account.incoming);
                    ui.add_space(8.0);
                    // Exchange envía por el mismo servicio: no hay servidor saliente aparte.
                    if !ews {
                        section_label(ui, &format!("{} (SMTP)", pick("Outgoing mail", "Correo saliente")));
                        crate::server_form::server_fields(ui, "acc-out", &mut ed.account.outgoing);
                        ui.add_space(8.0);
                    }
                    section_label(ui, pick("Calendar and contacts", "Calendario y contactos"));
                    egui::Grid::new("acc-dav").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                        for (label, url) in [
                            (pick("CalDAV address", "Dirección CalDAV"), &mut ed.account.caldav_url),
                            (pick("CardDAV address", "Dirección CardDAV"), &mut ed.account.carddav_url),
                        ] {
                            let l = ui.label(label);
                            let mut s = url.clone().unwrap_or_default();
                            if ui
                                .add(egui::TextEdit::singleline(&mut s).desired_width(300.0).hint_text("https://…"))
                                .labelled_by(l.id)
                                .changed()
                            {
                                *url = Some(s);
                            }
                            ui.end_row();
                        }
                    });
                    ui.add_space(8.0);
                    section_label(ui, pick("Password", "Contraseña"));
                    let pw_label = pick("New password", "Contraseña nueva");
                    ui.add(
                        egui::TextEdit::singleline(&mut ed.password)
                            .password(true)
                            .desired_width(300.0)
                            .hint_text(pick("Leave empty to keep the saved one", "Déjala vacía para conservar la guardada")),
                    )
                    .on_hover_text(pw_label);
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let running = matches!(test_state, Some(ConnectionTest::Running(_)));
                        if ui.add_enabled(!running, egui::Button::new(pick("Test connection", "Probar conexión"))).clicked()
                        {
                            test = true;
                        }
                        match &test_state {
                            Some(ConnectionTest::Running(_)) => {
                                ui.spinner();
                                ui.label(RichText::new(pick("Testing…", "Probando…")).color(c.text_muted));
                            }
                            Some(ConnectionTest::Ok) => {
                                ui.label(RichText::new(pick("Connection works", "La conexión funciona")).color(c.success));
                            }
                            _ => {}
                        }
                    });
                    if let Some(ConnectionTest::Failed(t)) = &test_state {
                        ui.add(egui::Label::new(RichText::new(t.get()).color(c.danger)).wrap());
                    }
                } else {
                    muted(
                        ui,
                        pick(
                            "The servers of this account are set by the provider. If it stopped working, use «Sign in again».",
                            "Los servidores de esta cuenta los fija el proveedor. Si dejó de funcionar, usa «Volver a iniciar sesión».",
                        ),
                    );
                }
            });
            // Guardar y Cancelar siempre a la vista, fuera del desplazamiento.
            ui.add_space(8.0);
            ui.separator();
            ui.horizontal(|ui| {
                if iurefficient_ui::primary_button(ui, pick("Save", "Guardar")).clicked() {
                    save = true;
                }
                if ui.button(pick("Cancel", "Cancelar")).clicked() {
                    close = true;
                }
            });
        });
    if modal.should_close() {
        open = false;
    }
    if pick_image {
        pick_signature_image(app, ed.account.email.clone());
    }
    if test {
        let pw = (!ed.password.is_empty()).then(|| ed.password.clone());
        app.session.test_account_connection(&ed.account, pw.as_deref());
    }
    if save {
        let pw = (!ed.password.is_empty()).then(|| ed.password.clone());
        let old_sig = app.session.signature_markdown(&ed.account.email);
        if ed.signature.trim() != old_sig.trim() {
            app.session.set_signature_markdown(&ed.account.email, &ed.signature);
        }
        match app.session.save_account(&ed.account, pw.as_deref()) {
            Ok(out) => {
                let ok = matches!(&out, iuredesk_engine::Outcome::Notice(n) if n.kind == iuredesk_engine::NoticeKind::Success);
                app.outcome(ctx, out);
                if ok {
                    close = true;
                }
            }
            Err(e) => app.notice(iuredesk_engine::Notice::error(e.text())),
        }
    }
    if open && !close {
        app.settings_ui.editor = Some(ed);
    } else {
        app.session.clear_connection_test();
    }
}

// ------------------------------------------------------------------------------------ general

fn general(app: &mut DeskApp, ui: &mut Ui, run: &mut Option<String>) {
    let c = theme::colors(ui);
    section_label(ui, pick("General", "General"));
    ui.label(RichText::new(pick("When IureDesk opens:", "Al abrir IureDesk:")).color(c.text));
    let mut st = app.session.prefs.start;
    if segmented(
        ui,
        &mut st,
        &[
            (StartPref::Today, pick("My day", "Mi día")),
            (StartPref::LastPlace, pick("Where I left off", "Donde lo dejé")),
        ],
    )
    .changed()
    {
        app.session.prefs.start = st;
        app.session.save_prefs();
    }
    ui.add_space(8.0);
    startup(app, ui);
    ui.add_space(14.0);
    section_label(ui, pick("Language", "Idioma"));
    let mut l = lang::lang();
    if segmented(ui, &mut l, &[(lang::Lang::Es, "Español"), (lang::Lang::En, "English")]).changed() {
        set_language(l);
        app.session.prefs.lang = Some(if l == lang::Lang::En { "en".into() } else { "es".into() });
        app.session.save_prefs();
    }
    ui.add_space(14.0);
    crate::update_ui::settings(app, ui);
    ui.add_space(14.0);
    notes_folder(app, ui);
    ui.add_space(8.0);
    mindmap_layout(app, ui);
    ui.add_space(14.0);
    section_label(ui, pick("Keyboard shortcuts", "Atajos de teclado"));
    muted(ui, pick("Use the keys you already know.", "Usa las teclas que ya conoces."));
    let mut s = app.session.prefs.scheme;
    if segmented(ui, &mut s, &ShortcutScheme::ALL.map(|s| (s, s.label()))).changed() {
        *run = Some(format!("view.scheme.{}", s.key()));
    }
}

/// S1.19: distribución de los mapas mentales que no piden una (cada mapa se cambia al pulsarlo).
fn mindmap_layout(app: &mut DeskApp, ui: &mut Ui) {
    let c = theme::colors(ui);
    ui.horizontal(|ui| {
        ui.label(RichText::new(pick("Mind maps", "Mapas mentales")).color(c.text));
        let cur = app.session.prefs.mindmap_layout;
        let combo = egui::ComboBox::from_id_salt("mindmap-layout").selected_text(cur.label()).show_ui(ui, |ui| {
            for l in iuredesk_engine::MindmapLayout::ALL {
                if ui.selectable_label(cur == l, l.label()).clicked() && cur != l {
                    app.session.prefs.mindmap_layout = l;
                    app.session.save_prefs();
                }
            }
        });
        crate::widgets::named(&combo.response, egui::Role::ComboBox, pick("Mind maps", "Mapas mentales"));
    });
    muted(
        ui,
        pick(
            "How mind maps in notes are drawn. Click a map to change only that one, or its node shape.",
            "Cómo se dibujan los mapas mentales de las notas. Pulsa un mapa para cambiar solo ese, o la forma de sus nodos.",
        ),
    );
}

/// UX-6: carpeta de las notas en Markdown (la que abre IureEditor). Puede ser una unidad de
/// IureDav para que las notas lleguen a Iurefficient. El selector corre en otro hilo (la
/// interfaz no espera al diálogo).
fn notes_folder(app: &mut DeskApp, ui: &mut Ui) {
    let c = theme::colors(ui);
    let picked_id = egui::Id::unique("ux6-notes-folder-picked");
    if let Some(p) = ui.ctx().data_mut(|d| d.remove_temp::<String>(picked_id)) {
        app.session.set_notes_dir(Some(p));
    }
    section_label(ui, pick("Notes folder", "Carpeta de notas"));
    muted(
        ui,
        pick(
            "Each note is also a Markdown file here, so you can edit it in IureEditor. Choose a folder on your IureDav drive to have your notes in Iurefficient too.",
            "Cada nota es también un archivo Markdown aquí, para editarla en IureEditor. Elige una carpeta de tu unidad de IureDav para tener tus notas también en Iurefficient.",
        ),
    );
    let current = app.session.notes_dir().map(|d| d.display().to_string());
    ui.horizontal(|ui| {
        let shown = current.clone().unwrap_or_else(|| pick("(not set)", "(sin carpeta)").to_string());
        ui.label(RichText::new(shown).color(c.text));
        if ui.button(pick("Choose…", "Elegir…")).clicked() {
            let ctx = ui.ctx().clone();
            let _ = std::thread::Builder::new().name("notes-folder-pick".into()).spawn(move || {
                if let Some(dir) =
                    rfd::FileDialog::new().set_title(pick("Notes folder", "Carpeta de notas")).pick_folder()
                {
                    ctx.data_mut(|d| d.insert_temp(picked_id, dir.to_string_lossy().into_owned()));
                    ctx.request_repaint();
                }
            });
        }
        if app.session.prefs.notes_dir.is_some() && ui.button(pick("Use the default", "Usar la de omisión")).clicked()
        {
            app.session.set_notes_dir(None);
        }
    });
    if let Some(p) = app.session.notes_dir_problem() {
        ui.label(
            RichText::new(format!(
                "{} ({p})",
                pick("The folder is not available right now", "La carpeta no está disponible ahora")
            ))
            .color(c.danger),
        );
    }
}

/// R1.2: «Abrir IureDesk al iniciar sesión» e «Iniciar minimizado» (XDG Autostart, `HKCU\…\Run`
/// o un `LaunchAgent`; el estado se lee del sistema, no de las preferencias).
fn startup(app: &mut DeskApp, ui: &mut Ui) {
    use iuredesk_desktop::autostart;
    let st = *app.settings_ui.autostart.get_or_insert_with(autostart::state);
    let (mut on, mut min) = (st.enabled, st.minimized);
    let a = ui.checkbox(&mut on, pick("Open IureDesk when I sign in", "Abrir IureDesk al iniciar sesión")).changed();
    let b = ui
        .add_enabled_ui(on, |ui| {
            ui.indent("autostart-min", |ui| {
                ui.checkbox(&mut min, pick("Start minimized", "Iniciar minimizado")).changed()
            })
            .inner
        })
        .inner;
    if a || b {
        match autostart::set(on, min) {
            Ok(()) => app.settings_ui.autostart = Some(autostart::State { enabled: on, minimized: min }),
            Err(e) => {
                let (en, es) = e.human();
                app.notice(iuredesk_engine::Notice::error(iuredesk_engine::Text::new(en, es)));
            }
        }
    }
}

// ------------------------------------------------------------------------------------ apariencia

/// Nombre de una tipografía para el menú.
fn font_label(choice: &FontChoice, desktop: Option<&str>) -> String {
    match choice {
        FontChoice::Bundled => pick("Inter (included, default)", "Inter (incluida, por defecto)").to_string(),
        FontChoice::Desktop => match desktop {
            Some(d) => format!("{} ({d})", pick("System font", "Fuente del sistema")),
            None => pick("System font", "Fuente del sistema").to_string(),
        },
        FontChoice::Family(f) => f.clone(),
    }
}

fn appearance(app: &mut DeskApp, ui: &mut Ui, run: &mut Option<String>) {
    section_label(ui, pick("Theme", "Tema"));
    let mut t = app.session.prefs.theme;
    if segmented(
        ui,
        &mut t,
        &[
            (ThemePref::System, pick("System", "Sistema")),
            (ThemePref::Light, pick("Light", "Claro")),
            (ThemePref::Dark, pick("Dark", "Oscuro")),
            (ThemePref::HighContrast, pick("High contrast", "Alto contraste")),
        ],
    )
    .changed()
    {
        *run = Some(format!("view.theme.{}", t.key()));
    }
    ui.add_space(8.0);
    section_label(ui, pick("Density", "Densidad"));
    let mut d = app.session.prefs.density;
    if segmented(
        ui,
        &mut d,
        &[
            (DensityPref::Comfortable, pick("Comfortable", "Cómoda")),
            (DensityPref::Compact, pick("Compact", "Compacta")),
            (DensityPref::Dense, pick("Dense", "Densa")),
        ],
    )
    .changed()
    {
        *run = Some(format!("view.density.{}", d.key()));
    }
    ui.add_space(14.0);
    typography(app, ui);
    ui.add_space(14.0);
    today_background(app, ui);
    ui.add_space(14.0);
    accent_color(app, ui);
    ui.add_space(8.0);
    bar_colors(app, ui);
    ui.add_space(14.0);
    section_label(ui, pick("Window", "Ventana"));
    let mut native = app.session.prefs.native_decorations;
    if ui.checkbox(&mut native, pick("System title bar", "Barra de título del sistema")).changed() {
        app.session.prefs.native_decorations = native;
        app.session.save_prefs();
    }
    muted(
        ui,
        pick(
            "Use the window frame of your desktop instead of the integrated bar. Takes effect when IureDesk restarts.",
            "Usa el marco de ventana de tu escritorio en lugar de la barra integrada. Se aplica al reiniciar IureDesk.",
        ),
    );
}

/// UX-13: fondo de «Mi día»: del tema, color, degradado, imagen o la imagen del día de Commons.
fn today_background(app: &mut DeskApp, ui: &mut Ui) {
    use iuredesk_engine::today_bg::TodayBackground as Bg;
    section_label(ui, pick("“My day” background", "Fondo de «Mi día»"));
    let c = theme::colors(ui);
    let picked_id = egui::Id::unique("today-bg-picked");
    if let Some(path) = ui.ctx().data_mut(|d| d.remove_temp::<String>(picked_id)) {
        app.session.prefs.today_background = Bg::Image { path };
        app.session.save_prefs();
    }
    let current = app.session.prefs.today_background.clone();
    let options = [
        Bg::None,
        Bg::Color { rgb: [0x1e, 0x40, 0xaf] },
        Bg::Gradient { from: [0x1e, 0x3a, 0x8a], to: [0x0f, 0x76, 0x6e] },
        Bg::Image { path: String::new() },
        Bg::Commons,
    ];
    let same_kind = |a: &Bg, b: &Bg| std::mem::discriminant(a) == std::mem::discriminant(b);
    let mut next: Option<Bg> = None;
    let combo =
        egui::ComboBox::from_id_salt("today-bg").width(300.0).selected_text(current.label()).show_ui(ui, |ui| {
            for o in &options {
                if ui.selectable_label(same_kind(o, &current), o.label()).clicked() && !same_kind(o, &current) {
                    next = Some(o.clone());
                }
            }
        });
    crate::widgets::named(&combo.response, egui::Role::ComboBox, pick("“My day” background", "Fondo de «Mi día»"));
    let set = |bg: Bg, app: &mut DeskApp| {
        app.session.prefs.today_background = bg;
        app.session.save_prefs();
    };
    if let Some(n) = next {
        // «Imagen» abre el selector; hasta elegir una no cambia nada.
        if matches!(n, Bg::Image { .. }) {
            pick_background_image(ui, picked_id);
        } else {
            set(n, app);
        }
    }
    match app.session.prefs.today_background.clone() {
        Bg::Color { rgb } => {
            let mut v = rgb;
            ui.horizontal(|ui| {
                ui.label(pick("Color", "Color"));
                if ui.color_edit_button_srgb(&mut v).changed() {
                    set(Bg::Color { rgb: v }, app);
                }
            });
        }
        Bg::Gradient { from, to } => {
            let (mut a, mut b) = (from, to);
            ui.horizontal(|ui| {
                ui.label(pick("From", "De"));
                let ra = ui.color_edit_button_srgb(&mut a).changed();
                ui.label(pick("to", "a"));
                let rb = ui.color_edit_button_srgb(&mut b).changed();
                if ra || rb {
                    set(Bg::Gradient { from: a, to: b }, app);
                }
            });
        }
        Bg::Image { path } => {
            ui.horizontal(|ui| {
                let name = std::path::Path::new(&path)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                ui.label(RichText::new(name).color(c.text)).on_hover_text(&path);
                if ui.button(pick("Choose another…", "Elegir otra…")).clicked() {
                    pick_background_image(ui, picked_id);
                }
            });
        }
        Bg::Commons => muted(
            ui,
            pick(
                "A different photo every day, chosen by the Wikimedia Commons community. It is downloaded once a day from commons.wikimedia.org; its author and license are shown in a corner.",
                "Una foto distinta cada día, elegida por la comunidad de Wikimedia Commons. Se descarga una vez al día de commons.wikimedia.org; su autor y su licencia se ven en una esquina.",
            ),
        ),
        Bg::None => {}
    }
    if let Some(e) = &app.today.bg.error {
        ui.label(RichText::new(e.get()).color(c.danger));
    }
}

/// F1.2: la firma con el editor de la suite (Markdown con formato al escribir: negrita, enlaces,
/// listas, imágenes dibujadas en su lugar) y «Insertar imagen…». Devuelve si cambió y si se pidió
/// una imagen.
fn signature_editor(
    ui: &mut Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    text: &mut String,
    images: &std::sync::Arc<dyn iure_doc_ui::DiagramRenderer>,
) -> (bool, bool) {
    let c = theme::colors(ui);
    let hooks = iure_doc_ui::Hooks {
        paste: Some(std::sync::Arc::new(iure_doc_ui::SystemClipboard)),
        diagrams: Some(images.clone()),
        ..Default::default()
    };
    let mut changed = false;
    // Más alto con imágenes, para que el logotipo se vea entero.
    let pictures = text.matches("](cid:").count().min(3) as f32;
    let height = 96.0 + 140.0 * pictures;
    egui::Frame::new().fill(c.surface_alt).corner_radius(6.0).inner_margin(6.0).show(ui, |ui| {
        ui.allocate_ui(egui::vec2(ui.available_width(), height), |ui| {
            ui.set_min_height(height);
            let out = iure_doc_ui::show_blocks_hooks(
                ui,
                egui::Id::unique(("settings-signature", salt)),
                text,
                pick(
                    "Name, title, phone… (**bold**, [link](https://…))",
                    "Nombre, cargo, teléfono… (**negrita**, [enlace](https://…))",
                ),
                hooks,
            );
            crate::widgets::named(&out.response, egui::Role::MultilineTextInput, pick("Signature", "Firma"));
            changed = out.changed;
        });
    });
    let insert = ui
        .button(pick("Insert image…", "Insertar imagen…"))
        .on_hover_text(pick(
            "A logo or photo (PNG, JPEG or GIF). It travels inside each message, so recipients see it without downloading anything.",
            "Un logotipo o foto (PNG, JPEG o GIF). Viaja dentro de cada mensaje: quien lo recibe la ve sin descargar nada.",
        ))
        .clicked();
    (changed, insert)
}

/// Imágenes de las firmas para dibujarlas en el editor.
fn signature_images(app: &DeskApp) -> std::sync::Arc<dyn iure_doc_ui::DiagramRenderer> {
    std::sync::Arc::new(
        crate::md_body::CidImages::new(app.session.store().clone(), &[]).with(&app.session.signature_image_sources()),
    )
}

/// Lado mayor de una imagen de firma (píxeles): de sobra para un logotipo, ligero para el correo.
const SIG_MAX_W: u32 = 600;
const SIG_MAX_H: u32 = 240;

/// Elige una imagen y la prepara en segundo plano para la firma de `email`.
fn pick_signature_image(app: &mut DeskApp, email: String) {
    if app.settings_ui.sig_image.is_some() {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    app.settings_ui.sig_image = Some((email, rx));
    let waker = app.session.waker();
    app.session.runtime().spawn_blocking(move || {
        let picked = rfd::FileDialog::new()
            .set_title(pick("Image for the signature", "Imagen para la firma"))
            .add_filter(pick("Images", "Imágenes"), &["png", "jpg", "jpeg", "gif", "webp", "bmp"])
            .pick_file();
        let _ = tx.send(picked.map(|p| prepare_signature_image(&p)));
        waker();
    });
}

/// Lee, reduce (a lo más [`SIG_MAX_W`]×[`SIG_MAX_H`]) y vuelve a codificar la imagen: PNG si
/// cabe; si no, JPEG sobre blanco.
pub(crate) fn prepare_signature_image(path: &std::path::Path) -> Result<(String, Vec<u8>), Text> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let unreadable = || {
        Text::new(format!("“{name}” couldn't be read as an image."), format!("No se pudo leer «{name}» como imagen."))
    };
    if std::fs::metadata(path).map(|m| m.len()).unwrap_or(0) > 30 * 1024 * 1024 {
        return Err(Text::new("The image is too big (over 30 MB).", "La imagen es muy grande (más de 30 MB)."));
    }
    let data = std::fs::read(path).map_err(|_| unreadable())?;
    let mut reader =
        image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format().map_err(|_| unreadable())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(12_000);
    limits.max_image_height = Some(12_000);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let img = reader.decode().map_err(|_| unreadable())?;
    let img = if img.width() > SIG_MAX_W || img.height() > SIG_MAX_H {
        img.resize(SIG_MAX_W, SIG_MAX_H, image::imageops::FilterType::Lanczos3)
    } else {
        img
    };
    let mut png = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).map_err(|_| unreadable())?;
    if png.len() <= iuredesk_engine::iuredesk_compose::signature::MAX_SIGNATURE_IMAGE {
        return Ok((name, png));
    }
    // Una foto: JPEG, con la transparencia sobre blanco.
    let rgba = img.to_rgba8();
    let mut rgb = image::RgbImage::new(rgba.width(), rgba.height());
    for (d, s) in rgb.pixels_mut().zip(rgba.pixels()) {
        let a = u16::from(s[3]);
        let mix = |v: u8| ((u16::from(v) * a + 255 * (255 - a)) / 255) as u8;
        *d = image::Rgb([mix(s[0]), mix(s[1]), mix(s[2])]);
    }
    let mut jpg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg, 85).encode_image(&rgb).map_err(|_| unreadable())?;
    Ok((name, jpg))
}

/// La imagen elegida, ya preparada: se guarda y se agrega al final de la firma.
fn poll_signature_image(app: &mut DeskApp) {
    let Some((email, rx)) = &app.settings_ui.sig_image else { return };
    let got = match rx.try_recv() {
        Ok(v) => v,
        Err(std::sync::mpsc::TryRecvError::Empty) => return,
        Err(std::sync::mpsc::TryRecvError::Disconnected) => None,
    };
    let email = email.clone();
    app.settings_ui.sig_image = None;
    let (name, bytes) = match got {
        None => return,
        Some(Err(t)) => return app.notice(iuredesk_engine::Notice::error(t)),
        Some(Ok(v)) => v,
    };
    let md = match app.session.add_signature_image(&name, &bytes) {
        Ok(md) => md,
        Err(t) => return app.notice(iuredesk_engine::Notice::error(t)),
    };
    let append = |text: &mut String| {
        let t = text.trim_end().to_string();
        *text = if t.is_empty() { format!("{md}\n") } else { format!("{t}\n\n{md}\n") };
    };
    match app.settings_ui.editor.as_mut().filter(|e| e.account.email == email) {
        // En el editor de la cuenta: se guarda con «Guardar».
        Some(ed) => append(&mut ed.signature),
        None => {
            let current = app.session.signature_markdown(&email);
            let text = app.settings_ui.signatures.entry(email.clone()).or_insert(current);
            append(text);
            let text = text.clone();
            app.session.set_signature_markdown(&email, &text);
        }
    }
}

/// UX-28: color de acento (botón principal, selección, enlaces, foco). El kit lo aclara u
/// oscurece en cada tema para que se lea; el alto contraste no cambia.
fn accent_color(app: &mut DeskApp, ui: &mut Ui) {
    section_label(ui, pick("Accent color", "Color de acento"));
    let current = app.session.prefs.accent_color;
    let mut next: Option<Option<[u8; 3]>> = None;
    ui.horizontal(|ui| {
        if ui.selectable_label(current.is_none(), pick("IureDesk blue", "Azul de IureDesk")).clicked() {
            next = Some(None);
        }
        for c in iuredesk_engine::Session::ACCOUNT_PALETTE {
            let [_, r, g, b] = c.to_be_bytes();
            let sw = [r, g, b];
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::click());
            ui.painter().circle_filled(rect.center(), 9.0, egui::Color32::from_rgb(r, g, b));
            if current == Some(sw) {
                ui.painter().circle_stroke(rect.center(), 10.5, egui::Stroke::new(2.0, theme::colors(ui).text));
            }
            let name = format!("{} #{r:02x}{g:02x}{b:02x}", pick("Accent color", "Color de acento"));
            crate::widgets::named(&resp, egui::Role::Button, &name);
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                next = Some(Some(sw));
            }
        }
        let mut v = current.unwrap_or([0x1d, 0x58, 0xd0]);
        let r = ui.color_edit_button_srgb(&mut v).on_hover_text(pick("Another color…", "Otro color…"));
        crate::widgets::named(&r, egui::Role::Button, pick("Another accent color", "Otro color de acento"));
        if r.changed() {
            next = Some(Some(v));
        }
    });
    if let Some(n) = next {
        app.session.prefs.accent_color = n;
        app.session.save_prefs();
        let ctx = ui.ctx().clone();
        app.apply_style(&ctx, false);
    }
    muted(
        ui,
        pick(
            "Buttons, selection, links and focus. It's lightened or darkened in each theme so it always reads well.",
            "Botones, selección, enlaces y foco. Se aclara u oscurece en cada tema para que siempre se lea.",
        ),
    );
}

/// UX-27: color de la barra lateral y de la barra de título (o los del tema). El texto de encima
/// se vuelve claro u oscuro solo, según el color.
fn bar_colors(app: &mut DeskApp, ui: &mut Ui) {
    section_label(ui, pick("Bar and pane colors", "Colores de barras y paneles"));
    // Tonos sugeridos (con buen contraste en los dos temas) y el que se elija a mano.
    const SWATCHES: [[u8; 3]; 6] = [
        [0x1f, 0x29, 0x37],
        [0x1e, 0x3a, 0x8a],
        [0x0f, 0x76, 0x6e],
        [0x6d, 0x28, 0xd9],
        [0xe0, 0xe7, 0xff],
        [0xf5, 0xf0, 0xe6],
    ];
    // 0 barra lateral, 1 barra de título, 2 lista de correos, 3 panel de lectura (UX-28).
    let rows: [(&str, &str, u8); 4] = [
        ("Left sidebar", "Barra lateral izquierda", 0),
        ("Title bar (with the search)", "Barra de título (la de la búsqueda)", 1),
        ("Message list", "Lista de correos", 2),
        ("Reading pane", "Panel de lectura", 3),
    ];
    let mut changes: Vec<(u8, Option<[u8; 3]>)> = Vec::new();
    egui::Grid::new("bar-colors").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
        for (en, es, which) in rows {
            let current = match which {
                0 => app.session.prefs.sidebar_color,
                1 => app.session.prefs.titlebar_color,
                2 => app.session.prefs.list_color,
                _ => app.session.prefs.reading_color,
            };
            let mut next: Option<Option<[u8; 3]>> = None;
            ui.label(pick(en, es));
            ui.horizontal(|ui| {
                if ui.selectable_label(current.is_none(), pick("Theme", "Del tema")).clicked() {
                    next = Some(None);
                }
                for sw in SWATCHES {
                    let (r, resp) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::click());
                    let fill = egui::Color32::from_rgb(sw[0], sw[1], sw[2]);
                    ui.painter().rect_filled(r, 4.0, fill);
                    let stroke = if current == Some(sw) {
                        egui::Stroke::new(2.0, theme::colors(ui).accent)
                    } else {
                        egui::Stroke::new(1.0, theme::colors(ui).separator)
                    };
                    ui.painter().rect_stroke(r.expand(1.0), 5.0, stroke, egui::StrokeKind::Outside);
                    let name = format!("{} #{:02x}{:02x}{:02x}", pick(en, es), sw[0], sw[1], sw[2]);
                    crate::widgets::named(&resp, egui::Role::Button, &name);
                    if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        next = Some(Some(sw));
                    }
                }
                let mut v = current.unwrap_or(SWATCHES[0]);
                let r = ui.color_edit_button_srgb(&mut v).on_hover_text(pick("Another color…", "Otro color…"));
                crate::widgets::named(&r, egui::Role::Button, &format!("{} {}", pick(en, es), pick("color", "color")));
                if r.changed() {
                    next = Some(Some(v));
                }
            });
            ui.end_row();
            if let Some(n) = next {
                changes.push((which, n));
            }
        }
    });
    for (which, n) in changes {
        let p = &mut app.session.prefs;
        match which {
            0 => p.sidebar_color = n,
            1 => p.titlebar_color = n,
            2 => p.list_color = n,
            _ => p.reading_color = n,
        }
        app.session.save_prefs();
    }
    muted(
        ui,
        pick(
            "The text on top turns light or dark by itself so it stays readable.",
            "El texto de encima se vuelve claro u oscuro solo, para que siempre se lea.",
        ),
    );
}

/// Selector de imagen (portal del escritorio) en su hilo; la ruta vuelve por `picked_id`.
fn pick_background_image(ui: &Ui, picked_id: egui::Id) {
    let ctx = ui.ctx().clone();
    let _ = std::thread::Builder::new().name("today-bg-pick".into()).spawn(move || {
        if let Some(f) = rfd::FileDialog::new()
            .set_title(pick("Background image", "Imagen de fondo"))
            .add_filter(pick("Images", "Imágenes"), &["jpg", "jpeg", "png", "webp", "gif"])
            .pick_file()
        {
            ctx.data_mut(|d| d.insert_temp(picked_id, f.to_string_lossy().into_owned()));
            ctx.request_repaint();
        }
    });
}

/// «Tipografía»: familia, tamaño del texto y nitidez. Se aplica en vivo.
fn typography(app: &mut DeskApp, ui: &mut Ui) {
    section_label(ui, pick("Typography", "Tipografía"));
    let desktop = iurefficient_ui::fonts::desktop_font().map(|(f, _)| f);
    let mut choices = vec![FontChoice::Bundled, FontChoice::Desktop];
    choices.extend(iurefficient_ui::fonts::available_families().into_iter().map(FontChoice::Family));
    let current = FontChoice::from_key(&app.session.prefs.font);
    if !choices.contains(&current) {
        choices.push(current.clone());
    }
    let mut chosen = current.clone();
    egui::Grid::new("typography").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
        ui.label(pick("Font", "Fuente"));
        let combo = egui::ComboBox::from_id_salt("font-choice")
            .width(280.0)
            .selected_text(font_label(&current, desktop.as_deref()))
            .show_ui(ui, |ui| {
                for ch in &choices {
                    ui.selectable_value(&mut chosen, ch.clone(), font_label(ch, desktop.as_deref()));
                }
            });
        crate::widgets::named(&combo.response, egui::Role::ComboBox, pick("Font", "Fuente"));
        ui.end_row();
        ui.label(pick("Text size", "Tamaño del texto"));
        // Se aplica al soltar: cambiar el zoom mientras se arrastra movería el control.
        let drag_id = egui::Id::unique("text-scale-drag");
        let saved = app.session.prefs.text_scale_pct.clamp(90, 130);
        let mut pct = ui.ctx().data(|d| d.get_temp::<u32>(drag_id)).unwrap_or(saved);
        ui.spacing_mut().slider_width = 200.0;
        // R4.1: sin el cuadro numérico del deslizador (no tiene nombre propio); el valor va en el
        // nombre del control y en una etiqueta.
        let r = ui
            .horizontal(|ui| {
                let r = ui.add(egui::Slider::new(&mut pct, 90..=130).step_by(5.0).show_value(false));
                ui.label(format!("{pct} %"));
                r
            })
            .inner;
        crate::widgets::named(&r, egui::Role::Slider, pick("Text size", "Tamaño del texto"));
        if r.dragged() {
            ui.ctx().data_mut(|d| d.insert_temp(drag_id, pct));
        } else if pct != saved || r.drag_stopped() {
            ui.ctx().data_mut(|d| d.remove::<u32>(drag_id));
            app.session.prefs.text_scale_pct = pct;
            app.session.save_prefs();
        }
        ui.end_row();
    });
    if chosen != current {
        app.session.prefs.font = chosen.key();
        app.session.save_prefs();
    }
    let mut crisp = app.session.prefs.crisp_text;
    if ui.checkbox(&mut crisp, pick("Sharper text", "Nitidez")).changed() {
        app.session.prefs.crisp_text = crisp;
        app.session.save_prefs();
    }
    muted(
        ui,
        pick(
            "Puts every letter on whole pixels and fits the strokes to the pixel grid: crisper text, especially with fractional scaling (125 %, 150 %), at the cost of slightly less even spacing.",
            "Coloca cada letra en píxeles enteros y ajusta los trazos a la rejilla de píxeles: texto más nítido, sobre todo con escalado fraccionario (125 %, 150 %), a cambio de un espaciado un poco menos uniforme.",
        ),
    );
    if let Some(name) = iurefficient_ui::system::installed_font(ui.ctx()) {
        muted(ui, &format!("{} {name}", pick("In use:", "En uso:")));
    }
}

// ------------------------------------------------------------------------------------ correo

fn mail(app: &mut DeskApp, ui: &mut Ui) {
    let c = theme::colors(ui);
    let mut send_prefs = false;
    section_label(ui, pick("Mail", "Correo"));
    let mut conv = app.session.prefs.conversations;
    if ui.checkbox(&mut conv, pick("Group by conversation", "Agrupar por conversación")).changed() {
        app.session.set_conversations(conv);
    }
    let mut mr = app.session.prefs.mark_read_on_open;
    ui.horizontal(|ui| {
        if ui.checkbox(&mut mr, pick("Mark as read when opened, after", "Marcar como leído al abrir, tras")).changed()
        {
            app.session.prefs.mark_read_on_open = mr;
            app.session.save_prefs();
        }
        let mut secs = app.session.prefs.mark_read_delay_ms as f32 / 1000.0;
        let r = ui.add_enabled(
            mr,
            egui::DragValue::new(&mut secs).range(0.0..=10.0).speed(0.1).fixed_decimals(1).suffix(" s"),
        );
        crate::widgets::named(
            &r,
            egui::Role::SpinButton,
            pick("Seconds before marking as read", "Segundos antes de marcar como leído"),
        );
        if r.changed() {
            app.session.prefs.mark_read_delay_ms = (secs * 1000.0).round().clamp(0.0, 10_000.0) as u32;
            app.session.save_prefs();
        }
    });
    ui.horizontal(|ui| {
        ui.label(RichText::new(pick("Undo send for", "Deshacer el envío durante")).color(c.text));
        let mut secs = app.session.prefs.send_undo_secs;
        let r = ui.add(egui::DragValue::new(&mut secs).range(0..=30).suffix(" s"));
        crate::widgets::named(
            &r,
            egui::Role::SpinButton,
            pick("Seconds to undo send", "Segundos para deshacer el envío"),
        );
        if r.changed() {
            app.session.prefs.send_undo_secs = secs;
            send_prefs = true;
        }
    });
    let mut nm = app.session.prefs.notify_new_mail;
    if ui
        .checkbox(&mut nm, pick("Desktop notification for new mail", "Notificación del escritorio con correo nuevo"))
        .changed()
    {
        app.session.prefs.notify_new_mail = nm;
        app.session.save_prefs();
    }
    // R1.2: bandeja del sistema.
    let mut tray = app.session.prefs.tray_icon;
    if ui.checkbox(&mut tray, pick("Icon in the system tray", "Icono en la bandeja del sistema")).changed() {
        app.session.prefs.tray_icon = tray;
        app.session.save_prefs();
    }
    let mut keep = app.session.prefs.close_to_tray;
    let r = ui.add_enabled(
        tray,
        egui::Checkbox::new(
            &mut keep,
            pick(
                "When closing the window, keep running in the tray (and notifying)",
                "Al cerrar la ventana, seguir en la bandeja (y avisando)",
            ),
        ),
    );
    if r.changed() {
        app.session.prefs.close_to_tray = keep;
        app.session.save_prefs();
    }
    let mut today = app.session.prefs.show_today;
    if ui.checkbox(&mut today, pick("Show the Today panel", "Mostrar el panel Hoy")).changed() {
        app.session.prefs.show_today = today;
        app.session.save_prefs();
    }
    // UX-3: dónde va el contexto (Iurefficient, contacto).
    ui.horizontal(|ui| {
        ui.label(RichText::new(pick("Context panel", "Panel contextual")).color(c.text));
        let cur = app.session.prefs.context_layout;
        let combo = egui::ComboBox::from_id_salt("context-layout").selected_text(cur.label()).show_ui(ui, |ui| {
            for l in iuredesk_engine::ContextLayout::ALL {
                if ui.selectable_label(cur == l, l.label()).clicked() && cur != l {
                    app.session.prefs.context_layout = l;
                    app.session.save_prefs();
                }
            }
        });
        crate::widgets::named(&combo.response, egui::Role::ComboBox, pick("Context panel", "Panel contextual"));
    });
    muted(
        ui,
        pick(
            "Automatic: a column on wide windows, a compact strip under the header below 1300 px.",
            "Automático: columna en ventanas anchas y franja compacta bajo la cabecera por debajo de 1300 px.",
        ),
    );
    let mut collapsed = app.session.prefs.context_collapsed;
    if ui.checkbox(&mut collapsed, pick("Collapse the context column", "Plegar la columna de contexto")).changed() {
        app.session.prefs.context_collapsed = collapsed;
        app.session.save_prefs();
    }
    if send_prefs {
        app.session.apply_send_prefs();
    }
    ui.add_space(12.0);
    spelling(app, ui);
    ui.add_space(12.0);
    quick_steps(app, ui);
}

/// Nombre de un idioma para la lista de diccionarios.
fn language_name(code: &str) -> String {
    let (en, es) = match code {
        "es" => ("Spanish", "Español"),
        "en" => ("English", "Inglés"),
        "fr" => ("French", "Francés"),
        "pt" => ("Portuguese", "Portugués"),
        "de" => ("German", "Alemán"),
        "it" => ("Italian", "Italiano"),
        "ca" => ("Catalan", "Catalán"),
        "gl" => ("Galician", "Gallego"),
        "eu" => ("Basque", "Euskera"),
        "nl" => ("Dutch", "Neerlandés"),
        _ => return code.to_string(),
    };
    pick(en, es).to_string()
}

/// S1.12: «Ortografía» (Ajustes → Correo): revisar al escribir y en qué idiomas, con los
/// diccionarios Hunspell que haya en el equipo.
fn spelling(app: &mut DeskApp, ui: &mut Ui) {
    let c = theme::colors(ui);
    section_label(ui, pick("Spelling", "Ortografía"));
    let mut on = app.session.prefs.spell_check;
    if ui
        .checkbox(
            &mut on,
            pick(
                "Check spelling as you type (messages, notes and events)",
                "Revisar la ortografía al escribir (correos, notas y eventos)",
            ),
        )
        .changed()
    {
        app.session.prefs.spell_check = on;
        app.session.save_prefs();
    }
    if !on {
        return;
    }
    let installed = crate::pim::installed_dictionaries();
    if installed.is_empty() {
        muted(
            ui,
            pick(
                "There are no spelling dictionaries on this computer. On Linux, install your distribution's Hunspell dictionaries (for example hunspell-es and hunspell-en-us); on Windows and macOS, copy the .dic and .aff files to ~/.local/share/hunspell or ~/Library/Spelling.",
                "No hay diccionarios de ortografía en este equipo. En Linux, instala los diccionarios Hunspell de tu distribución (por ejemplo hunspell-es y hunspell-en-us); en Windows y macOS, copia los archivos .dic y .aff a ~/.local/share/hunspell o ~/Library/Spelling.",
            ),
        );
        return;
    }
    ui.label(RichText::new(pick("Languages", "Idiomas")).color(c.text_muted));
    let mut langs = app.session.prefs.spell_languages.clone();
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        for (lang, variants) in &installed {
            let mut chosen = langs.iter().any(|l| l == lang || l.split(['_', '-']).next() == Some(lang.as_str()));
            let r = ui.checkbox(&mut chosen, language_name(lang)).on_hover_text(variants.join(", "));
            if r.changed() {
                langs.retain(|l| l != lang && l.split(['_', '-']).next() != Some(lang.as_str()));
                if chosen {
                    langs.push(lang.clone());
                }
                changed = true;
            }
        }
    });
    if changed {
        app.session.prefs.spell_languages = langs;
        app.session.save_prefs();
    }
    if app.session.prefs.spell_languages.is_empty() {
        muted(ui, pick("Choose at least one language.", "Elige al menos un idioma."));
    }
}

/// UX-28: pasos rápidos (varias acciones en un clic, en el menú del mensaje).
fn quick_steps(app: &mut DeskApp, ui: &mut Ui) {
    use iuredesk_engine::quick_steps::{MAX_STEPS, QuickStep, StepAction};
    section_label(ui, pick("Quick steps", "Pasos rápidos"));
    muted(
        ui,
        pick(
            "Several actions in one click, from the message menu (right click or «More actions»). One «Undo» reverts them all.",
            "Varias acciones en un clic, desde el menú del mensaje (clic derecho o «Más acciones»). Un solo «Deshacer» las revierte todas.",
        ),
    );
    let folders: Vec<(u64, String)> = app
        .session
        .account_labels()
        .to_vec()
        .iter()
        .flat_map(|l| {
            let acct = if l.email.is_empty() { l.name.clone() } else { l.email.clone() };
            app.session
                .folders_of(l.id)
                .into_iter()
                .map(|f| (f.id.get(), format!("{} · {acct}", f.name)))
                .collect::<Vec<_>>()
        })
        .collect();
    let mut steps = app.session.quick_steps().to_vec();
    let mut changed = false;
    let mut typing = false;
    let mut remove = None;
    for (k, s) in steps.iter_mut().enumerate() {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut s.name).desired_width(200.0));
                crate::widgets::named(&r, egui::Role::TextInput, pick("Quick step name", "Nombre del paso rápido"));
                // Mientras se escribe, tal cual; al salir del campo se limpia y se guarda.
                if r.changed() {
                    typing = true;
                }
                if r.lost_focus() {
                    changed = true;
                }
                if icons::icon_button(ui, Icon::Trash, &format!("{} {}", pick("Remove", "Quitar"), s.name), true)
                    .clicked()
                {
                    remove = Some(k);
                }
            });
            // Leído y seguimiento: sin cambio, o uno de los dos.
            let pairs = [
                (
                    pick("Read", "Leído"),
                    StepAction::MarkRead,
                    StepAction::MarkUnread,
                    pick("Mark read", "Marcar leído"),
                    pick("Mark unread", "Marcar no leído"),
                ),
                (
                    pick("Flag", "Seguimiento"),
                    StepAction::Flag,
                    StepAction::Unflag,
                    pick("Flag", "Marcar"),
                    pick("Clear", "Quitar"),
                ),
            ];
            for (label, yes, no, yes_l, no_l) in pairs {
                ui.horizontal(|ui| {
                    ui.label(label);
                    let cur = if s.actions.contains(&yes) {
                        1
                    } else if s.actions.contains(&no) {
                        2
                    } else {
                        0
                    };
                    for (v, text) in [(0, pick("Unchanged", "Sin cambio")), (1, yes_l), (2, no_l)] {
                        if ui.selectable_label(cur == v, text).clicked() && cur != v {
                            s.actions.retain(|a| *a != yes && *a != no);
                            match v {
                                1 => s.actions.insert(0, yes),
                                2 => s.actions.insert(0, no),
                                _ => {}
                            }
                            changed = true;
                        }
                    }
                });
            }
            // Al final: nada, archivar, eliminar, silenciar o mover.
            ui.horizontal(|ui| {
                ui.label(pick("Then", "Después"));
                let cur = s.actions.iter().copied().find(|a| a.removes());
                let name = |a: Option<StepAction>| match a {
                    None => pick("Leave it in the list", "Dejarlo en la lista").to_string(),
                    Some(StepAction::Move(f)) => format!(
                        "{} {}",
                        pick("Move to", "Mover a"),
                        folders.iter().find(|(id, _)| *id == f).map(|(_, n)| n.as_str()).unwrap_or("?")
                    ),
                    Some(a) => a.label().get().to_string(),
                };
                let combo = egui::ComboBox::from_id_salt(("quick-then", k))
                    .selected_text(name(cur))
                    .width(260.0)
                    .show_ui(ui, |ui| {
                        let mut opts: Vec<Option<StepAction>> =
                            vec![None, Some(StepAction::Archive), Some(StepAction::Delete), Some(StepAction::Mute)];
                        opts.extend(folders.iter().map(|(id, _)| Some(StepAction::Move(*id))));
                        for o in opts {
                            if ui.selectable_label(cur == o, name(o)).clicked() && cur != o {
                                s.actions.retain(|a| !a.removes());
                                s.actions.extend(o);
                                changed = true;
                            }
                        }
                    });
                crate::widgets::named(&combo.response, egui::Role::ComboBox, pick("Then", "Después"));
            });
        });
    }
    if let Some(k) = remove
        && k < steps.len()
    {
        steps.remove(k);
        changed = true;
    }
    if steps.len() < MAX_STEPS && ui.button(pick("+ New quick step", "+ Nuevo paso rápido")).clicked() {
        let n = steps.len() + 1;
        steps.push(QuickStep {
            name: format!("{} {n}", pick("Step", "Paso")),
            actions: vec![StepAction::MarkRead, StepAction::Archive],
        });
        changed = true;
    }
    if typing && !changed {
        app.session.prefs.quick_steps = steps;
        return;
    }
    if changed {
        // Un paso sin acciones se quitaría al guardar: mientras se edita, queda «Leído».
        for s in &mut steps {
            if s.actions.is_empty() {
                s.actions.push(StepAction::MarkRead);
            }
        }
        app.session.set_quick_steps(steps);
    }
}

/// P.9: «Cifrar los datos de este equipo» (se aplica al volver a abrir IureDesk).
fn local_encryption(app: &mut DeskApp, ui: &mut egui::Ui) {
    let c = theme::colors(ui);
    let small = theme::density(ui.ctx()).small_size();
    section_label(ui, pick("Data on this computer", "Datos de este equipo"));
    let sample = app.session.is_sample();
    let mut on = app.session.prefs.encrypt_store;
    let r = ui.add_enabled(
        !sample,
        egui::Checkbox::new(&mut on, pick("Encrypt the data on this computer", "Cifrar los datos de este equipo")),
    );
    if r.changed() {
        let n = app.session.set_encrypt_store(on);
        app.notice(n);
    }
    let now = app.session.store().is_encrypted();
    let state = match (app.session.prefs.encrypt_store, now) {
        (true, true) => pick("Encrypted.", "Cifrados."),
        (false, false) => pick("Not encrypted.", "Sin cifrar."),
        (true, false) => pick(
            "They will be encrypted the next time you open IureDesk.",
            "Se cifrarán la próxima vez que abras IureDesk.",
        ),
        (false, true) => pick(
            "They will be decrypted the next time you open IureDesk.",
            "Se descifrarán la próxima vez que abras IureDesk.",
        ),
    };
    ui.label(RichText::new(state).color(c.text));
    ui.add(
        egui::Label::new(
            RichText::new(pick(
                "Your mail, calendar, contacts, notes and search index are saved encrypted (AES-256) on this \
                 computer, so a copy of the data folder (a backup, a synced folder, a lost disk) can't be read. \
                 The key lives in the system keyring: if it's lost, IureDesk sets the old data aside and downloads \
                 your accounts again, and anything that only existed on this computer stays in that folder. It \
                 doesn't protect against someone using your session; for that, lock your screen and use the disk \
                 encryption of your system.",
                "Tu correo, calendario, contactos, notas e índice de búsqueda se guardan cifrados (AES-256) en este \
                 equipo: una copia de la carpeta de datos (un respaldo, una carpeta sincronizada, un disco perdido) no \
                 se puede leer. La llave vive en el llavero del sistema: si se pierde, IureDesk aparta los datos \
                 viejos y vuelve a descargar tus cuentas; lo que solo estaba en este equipo queda en esa carpeta. No \
                 protege de quien use tu sesión; para eso, bloquea la pantalla y usa el cifrado de disco del sistema.",
            ))
            .size(small)
            .color(c.text_muted),
        )
        .wrap(),
    );
}

#[cfg(test)]
mod tests {
    /// F1.2: una foto grande queda del tamaño de una firma y ligera; lo que no es imagen da un
    /// aviso en vez de fallar.
    #[test]
    fn signature_image_is_reduced() {
        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("logo.png");
        let img =
            image::RgbaImage::from_fn(2400, 1200, |x, y| image::Rgba([(x % 256) as u8, (y % 256) as u8, 90, 255]));
        img.save(&big).unwrap();
        let (name, bytes) = super::prepare_signature_image(&big).unwrap();
        assert_eq!(name, "logo.png");
        assert!(bytes.len() <= iuredesk_engine::iuredesk_compose::signature::MAX_SIGNATURE_IMAGE);
        assert!(iuredesk_engine::iuredesk_compose::signature::image_mime(&bytes).is_some());
        let back = image::load_from_memory(&bytes).unwrap();
        assert!(back.width() <= 600 && back.height() <= 240, "{}x{}", back.width(), back.height());
        assert_eq!(back.width(), 480, "conserva la proporción");
        let bad = dir.path().join("no.png");
        std::fs::write(&bad, b"no soy una imagen").unwrap();
        assert!(super::prepare_signature_image(&bad).unwrap_err().es.contains("No se pudo leer"));
    }
}
