//! La aplicación: arranque del estilo, riel de módulos, atajos por esquema, paleta de comandos,
//! avisos con «Deshacer» y las ventanas (redactor, ajustes, alta de cuenta).

use std::sync::Arc;

use egui::{Context, Key, Modifiers, Ui};
use iuredesk_engine::command::{self, Chord};
use iuredesk_engine::{Event, Module, Notice, NoticeKind, Outcome, Session, SyncStatus};
use iurefficient_ui::palette::{CommandPalette, PaletteItem};
use iurefficient_ui::widgets::nav_rail::rail_width;
use iurefficient_ui::{NavItem, PaneKind, Severity, Toasts, lang, nav_rail, pick, system, theme};

use crate::calendar::CalendarState;
use crate::compose::ComposeWindow;
use crate::html::HtmlCache;
use crate::mail::MailState;
use crate::pim::PimState;
use crate::widgets::{kit_density, kit_theme};

/// UX-23: «comando» interno del aviso de borrar el mensaje bajo el ratón (no está en la paleta).
const HOVER_DELETE: &str = "mail.delete_hovered";

/// Notificación del escritorio: (título, texto, enlace `iuredesk://` que abre el clic). La pone la
/// app (Linux: D-Bus con zbus; Windows: avisos de WinRT; macOS: UserNotifications).
pub type Notifier = Arc<dyn Fn(&str, &str, Option<&str>) + Send + Sync>;

/// R1.2: argumentos que llegan con la app abierta (otra instancia, clic en una notificación).
/// Cada lote es una petición; un lote vacío solo trae la ventana al frente.
pub type Incoming = Arc<std::sync::Mutex<Vec<Vec<String>>>>;

/// Opciones de arranque.
#[derive(Clone, Default)]
pub struct Options {
    /// Usar las fuentes del sistema (las capturas sin pantalla también las usan si existen).
    pub system_fonts: bool,
    /// No seguir el tema del escritorio (capturas y pruebas).
    pub no_theme_watch: bool,
    /// Enlace `mailto:` con el que se abrió la aplicación.
    pub mailto: Option<String>,
    /// Notificaciones del escritorio para el correo nuevo (`None` = solo avisos en la ventana).
    pub notifier: Option<Notifier>,
    /// Bandera que el puente MCP marca cuando escribe en el almacén (recargar la vista).
    pub external_change: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// Barra de título integrada (sin decoraciones del sistema). `None` = la del sistema: la
    /// barra de la app se dibuja igual, sin botones de ventana ni arrastre.
    pub chrome: Option<crate::header::WindowChrome>,
    /// R1.2: archivos y enlaces con los que se abrió (rutas ya absolutas).
    pub open: Vec<String>,
    /// R1.2: lo que llega después (ver [`Incoming`]).
    pub incoming: Option<Incoming>,
    /// R3.3: carpeta de los informes de fallos (al arrancar se ofrecen los que no se han visto).
    pub crash_dir: Option<std::path::PathBuf>,
}

impl std::fmt::Debug for Options {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Options")
            .field("system_fonts", &self.system_fonts)
            .field("no_theme_watch", &self.no_theme_watch)
            .field("mailto", &self.mailto)
            .field("notifier", &self.notifier.is_some())
            .field("chrome", &self.chrome)
            .field("open", &self.open)
            .field("crash_dir", &self.crash_dir)
            .finish_non_exhaustive()
    }
}

/// Qué hace el botón de un aviso.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToastAction {
    Retry,
    /// R3.2: ver la versión nueva.
    OpenUpdate,
}

/// Qué lista la paleta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PaletteMode {
    Commands,
    MoveTo,
    /// R4.5: «Etiquetar…».
    Label,
}

/// La aplicación de escritorio.
pub struct DeskApp {
    pub session: Session,
    pub(crate) options: Options,
    started: bool,
    pub(crate) mail: MailState,
    pub(crate) calendar: CalendarState,
    pub(crate) pim: PimState,
    pub(crate) html: HtmlCache,
    /// UX-8: vistas previas de notas.
    pub(crate) note_preview: crate::note_preview::NotePreviewCache,
    /// UX-15: respuestas del asistente con su Markdown pintado.
    pub(crate) chat_preview: crate::note_preview::NotePreviewCache,
    pub palette: CommandPalette,
    palette_mode: PaletteMode,
    palette_items: Vec<PaletteItem>,
    toasts: Toasts,
    /// Notificación que ofrece «Deshacer».
    undo_toast: Option<u64>,
    /// Botones de los avisos (id del aviso → acción).
    toast_actions: Vec<(u64, ToastAction)>,
    /// Ventana del estado de la sincronización.
    pub sync_open: bool,
    /// Último error de sincronización avisado (para no repetirlo en cada cuadro).
    last_sync_error: Option<String>,
    /// R3.3: informes de fallos sin ver (se ofrecen una vez al arrancar).
    pub(crate) crash: Vec<iuredesk_engine::crash::CrashReport>,
    /// R3.2: versión nueva.
    pub(crate) update: crate::update_ui::UpdateState,
    /// R4.1: puntos de foco de cada panel en el orden de la pantalla (F6 / Mayús+F6). Los del
    /// cuadro anterior: los atajos se leen antes de dibujar.
    pub(crate) panes: Vec<egui::Id>,
    panes_prev: Vec<egui::Id>,
    pub(crate) composers: Vec<ComposeWindow>,
    next_composer: u64,
    pub settings_open: bool,
    pub(crate) settings_ui: crate::settings::AccountsUi,
    pub(crate) iure: crate::iure::IureUi,
    /// F4.2: asistente ✦, apps hermanas e importación.
    pub(crate) ai: crate::assistant::AiUi,
    pub(crate) suite: crate::suite_ui::SuiteUi,
    /// S1.39: los archivos de este equipo de la persona a la vista.
    pub(crate) local_files: crate::local_files::LocalFilesUi,
    pub(crate) import: crate::import_ui::ImportUi,
    /// F6.1: «Mi día».
    pub(crate) today: crate::today::TodayState,
    /// S1.5: Archivos (unidades de IureDav).
    pub(crate) files: crate::files::FilesState,
    /// Último lugar recordado (módulo y carpeta) para «Donde lo dejé».
    place: Option<(Module, iuredesk_engine::FolderSel)>,
    /// F5.3: reglas, posponer, seguimiento, baja de listas.
    pub(crate) rules: crate::rules_ui::RulesUi,
    applied: Option<(iuredesk_engine::ThemePref, iuredesk_engine::DensityPref)>,
    /// Tipografía aplicada (clave, tamaño %, nítido).
    applied_fonts: Option<(String, u32, bool)>,
    /// Confirmación pendiente (`Outcome::Confirm`): texto, botón y comando a ejecutar.
    pub(crate) confirm: Option<(iuredesk_engine::lang::Text, iuredesk_engine::lang::Text, String)>,
    /// UX-23: mensaje que se borrará si se confirma (Supr con el ratón sobre su fila).
    pub(crate) hover_delete: Option<iuredesk_model::MessageId>,
    /// UX-26: hoja de atajos (`?`) abierta.
    pub(crate) show_shortcuts: bool,
    /// UX-26: lo escrito de un atajo de dos teclas («g», «*») y cuándo.
    typed: (String, f64),
    /// R2.1: tiempo por cuadro, memoria y estado para Ajustes → Avanzado.
    pub(crate) diag: crate::diagnostics::DiagState,
    /// R1.2: archivos abiertos desde el sistema.
    pub(crate) opened: crate::opened::OpenedUi,
    /// UX-3: adjuntos (abrir con el sistema, guardar, miniaturas).
    pub(crate) attach: crate::attach_ui::AttachUi,
    /// UX-28: fotos de los contactos para los avatares.
    pub(crate) avatars: crate::avatars::Avatars,
}

impl DeskApp {
    /// Sigue un enlace de una nota (Ctrl+clic en el editor): `[[Título]]` abre esa nota o la crea;
    /// una dirección web va al navegador.
    pub fn follow_note_link(&mut self, ctx: &egui::Context, link: &str) {
        crate::pim::follow_note_link(self, ctx, link);
    }

    pub fn new(session: Session, options: Options) -> Self {
        let attach = crate::attach_ui::AttachUi::new(&session);
        let (ai, suite, import) = (
            crate::assistant::AiUi::new(&session),
            crate::suite_ui::SuiteUi::new(&session),
            crate::import_ui::ImportUi::new(&session),
        );
        let mut app = DeskApp {
            session,
            options,
            started: false,
            mail: MailState::default(),
            calendar: CalendarState::default(),
            pim: PimState::default(),
            html: HtmlCache::default(),
            note_preview: Default::default(),
            chat_preview: crate::note_preview::NotePreviewCache::with_capacity(crate::note_preview::CHAT_ENTRIES),
            palette: CommandPalette::default(),
            palette_mode: PaletteMode::Commands,
            palette_items: Vec::new(),
            toasts: Toasts::default(),
            undo_toast: None,
            toast_actions: Vec::new(),
            sync_open: false,
            last_sync_error: None,
            crash: Vec::new(),
            update: Default::default(),
            panes: Vec::new(),
            panes_prev: Vec::new(),
            composers: Vec::new(),
            next_composer: 0,
            settings_open: false,
            settings_ui: Default::default(),
            iure: Default::default(),
            ai,
            suite,
            local_files: Default::default(),
            import,
            today: Default::default(),
            files: Default::default(),
            place: None,
            rules: Default::default(),
            applied: None,
            applied_fonts: None,
            confirm: None,
            hover_delete: None,
            show_shortcuts: false,
            typed: (String::new(), 0.0),
            diag: Default::default(),
            opened: Default::default(),
            attach,
            avatars: Default::default(),
        };
        if let Some(m) = app.options.mailto.clone()
            && let Some(d) = app.session.compose_mailto(&m)
        {
            app.open_composer(d);
        }
        app
    }

    /// Notificaciones del escritorio, si las hay (recordatorios).
    pub(crate) fn notifier(&self) -> Option<Notifier> {
        self.options.notifier.clone()
    }

    /// Descarta los recordatorios que tocan ahora (capturas deterministas).
    pub fn dismiss_reminders(&mut self) {
        for r in self.session.due_reminders() {
            self.session.dismiss_reminder(r.key);
        }
    }

    /// Al cerrar: detiene la sincronización y la bandeja de salida (lo pendiente se conserva).
    pub fn shutdown(&mut self) {
        self.session.shutdown();
    }

    /// Redactor con un mensaje de ejemplo (capturas).
    pub fn demo_compose(&mut self) {
        use iuredesk_engine::iuredesk_compose::{Attachment, RichBody, SignaturePlacement, signature};
        use iuredesk_model::Mailbox;
        let mut cd = self.session.compose_new(None);
        cd.draft.to = vec![Mailbox::new("Carmen Brown", "carmen.brown@example.net")];
        cd.draft.cc = vec![Mailbox::new("Pablo Ruiz", "pablo@despacho.example.org")];
        cd.draft.subject = "Propuesta de honorarios — caso 241/2026".into();
        let mut body = RichBody::from_markdown(
            "Hola Carmen,\n\nTe envío la **propuesta de honorarios** para el caso 241/2026. Los puntos principales:\n\n- Honorarios fijos por etapa\n- Gastos de juzgado *aparte*\n- Revisión mensual del avance\n\nEl detalle está en el [portal del despacho](https://despacho.example.org/casos/241).\n\nSaludos,",
        );
        // Con una firma con logotipo (F1.2, `ui_shot --sig-logo`), esa.
        let sig = self
            .session
            .signature_for(&cd.draft.identity, false)
            .filter(|s| !s.content_ids().is_empty())
            .unwrap_or_else(|| RichBody::from_plain("Laura Méndez\nDespacho Méndez · Abogados\n+52 55 5555 0100"));
        signature::apply(&mut body, Some(&sig), SignaturePlacement::AboveQuote);
        cd.draft.body = body;
        cd.draft.attachments.push(Attachment::bytes("propuesta_honorarios.pdf", "application/pdf", vec![0; 184_320]));
        self.open_composer(cd);
    }

    /// UX-28: la redacción de ejemplo sin el adjunto que menciona, con el aviso abierto como al
    /// pulsar «Enviar» (capturas).
    pub fn demo_send_warning(&mut self) {
        self.demo_compose();
        if let Some(w) = self.composers.last_mut() {
            w.cd.draft.attachments.clear();
            w.cd.draft.body = iuredesk_engine::iuredesk_compose::RichBody::from_plain(
                "Hola Carmen,\n\nTe envío adjunta la propuesta de honorarios.\n\nSaludos,",
            );
            w.editor = crate::md_body::MdBody::from_rich(&w.cd.draft.body);
            w.demo_warn();
        }
    }

    /// F7.1: guarda la redacción de ejemplo en «Borradores», la cierra y la reabre desde allí
    /// como lo haría el usuario («Editar borrador» / doble clic) (capturas y pruebas).
    pub fn demo_reopen_draft(&mut self) {
        self.demo_compose();
        let Some(mut w) = self.composers.pop() else { return };
        let Ok(id) = self.session.save_draft(&mut w.cd, true) else { return };
        self.session.module = Module::Mail;
        self.session.select_folder(iuredesk_engine::FolderSel::Unified(iuredesk_model::FolderRole::Drafts));
        self.session.set_selection(vec![id], Some(id));
        let ctx = egui::Context::default();
        self.run(&ctx, "mail.edit_draft");
    }

    /// UX-8: lo mismo que pulsar la casilla `n` de la vista previa de la nota enfocada (pruebas).
    pub fn toggle_note_task(&mut self, n: usize) {
        if let Some(id) = self.session.note_focus() {
            crate::note_preview::toggle_task(self, id, n);
        }
    }

    /// S1.19: lo mismo que pulsar el mapa mental `n` de la vista previa de la nota enfocada
    /// (pruebas): abre su menú.
    pub fn click_note_mindmap(&mut self, n: usize) {
        if let Some(id) = self.session.note_focus() {
            let act = crate::note_preview::PreviewAct::Mindmap(n, egui::pos2(300.0, 200.0));
            crate::note_preview::handle(self, id, act);
        }
    }

    /// S1.20: lo mismo que pulsar el bloque Mermaid `k` de la vista previa (pruebas).
    pub fn click_note_mermaid(&mut self, k: usize) {
        if let Some(id) = self.session.note_focus() {
            let act = crate::note_preview::PreviewAct::Mermaid(k, egui::pos2(300.0, 200.0));
            crate::note_preview::handle(self, id, act);
        }
    }

    /// S1.20: escribe en el editor de diagramas abierto (pruebas).
    pub fn set_diagram_code(&mut self, code: &str) {
        crate::diagram_ui::set_editor_code(self, code);
    }

    /// S1.20: elige un color (por su variable de Mermaid, p. ej. `primaryColor`) en la ventana de
    /// colores abierta (pruebas).
    pub fn set_diagram_color(&mut self, key: &str, c: Option<[u8; 3]>) {
        if let Some(role) = iuredesk_html_view::diagram::ColorRole::ALL.into_iter().find(|r| r.key() == key) {
            crate::diagram_ui::set_color(self, role, c);
        }
    }

    /// S1.6: sigue estos planes y usa este estado como si hubiera llegado de IureProject (pruebas).
    pub fn set_projects_for_tests(
        &mut self,
        files: Vec<String>,
        statuses: Vec<iuredesk_engine::iuredesk_integrations::ProjectStatus>,
    ) {
        self.session.prefs.projects = files;
        crate::today_projects::set_for_tests(self, statuses);
    }

    /// S1.5: entrar a la carpeta `name` en Archivos (pruebas).
    pub fn files_enter(&mut self, name: &str) {
        crate::files::enter_for_tests(self, name);
    }

    /// S1.4: como si se estuviera grabando la reunión `title` (pruebas y capturas).
    pub fn set_recording_for_tests(&mut self, title: &str, secs: f64) {
        self.suite.hub.set_recording_for_tests(Some(iuredesk_engine::suite::RecordingState {
            title: title.to_string(),
            elapsed_secs: secs,
            mic_level: 0.5,
            ..Default::default()
        }));
    }

    /// S1.4: ¿se está grabando? (pruebas)
    pub fn is_recording(&self) -> bool {
        self.suite.hub.recording().is_some()
    }

    /// S1.4/UX-31: llegó la reunión grabada (pruebas).
    pub fn meeting_transcript_for_tests(&mut self, m: &iuredesk_engine::suite::MeetingResult) {
        crate::recording_ui::on_transcript(self, m);
    }

    /// UX-31: los datos de reunión de una cita, como al pulsar «Grabar» en ella (pruebas).
    pub fn meeting_for_tests(
        &self,
        occ: &iuredesk_engine::calendar::Occurrence,
    ) -> iuredesk_engine::suite::MeetingInfo {
        crate::recording_ui::meeting_for(self, occ)
    }

    /// S1.24: lo mismo que pulsar un nodo con enlace de un diagrama (pruebas).
    pub fn click_note_node_link(&mut self, href: &str) {
        if let Some(id) = self.session.note_focus() {
            crate::note_preview::handle(self, id, crate::note_preview::PreviewAct::NodeLink(href.to_string()));
        }
    }

    /// S1.24: el enlace de nodo que espera confirmación (pruebas).
    pub fn pending_node_link(&self) -> Option<String> {
        crate::diagram_ui::pending_link(self)
    }

    /// S1.20: el error que muestra el editor de diagramas y si tiene un dibujo válido (pruebas).
    pub fn diagram_editor_state(&self) -> (Option<String>, bool) {
        (crate::diagram_ui::editor_error(self), crate::diagram_ui::editor_has_drawing(self))
    }

    /// Ventanas de redacción abiertas (pruebas).
    /// Como si IureVoz hubiera oído `text` tras «Comando de voz» (pruebas y capturas).
    pub fn voice_heard(&mut self, ctx: &egui::Context, text: &str) {
        crate::suite_ui::heard(self, ctx, text);
    }

    pub fn composer_count(&self) -> usize {
        self.composers.len()
    }

    /// El redactor `i` va en su propia ventana del sistema (pruebas).
    pub fn composer_own_window(&self, i: usize) -> Option<bool> {
        self.composers.get(i).map(|w| w.own_window)
    }

    /// Asunto de la primera ventana de redacción (pruebas).
    pub fn composer_subject(&self) -> Option<String> {
        self.composers.first().map(|w| w.cd.draft.subject.clone())
    }

    /// «Insertar imagen…» en la primera ventana de redacción con este archivo (pruebas y capturas).
    pub fn composer_insert_image(&mut self, path: &std::path::Path) {
        let Some(window) = self.composers.first().map(|w| w.id) else { return };
        let image = Some(crate::compose_images::prepare_file(path));
        crate::compose::on_picked_image(self, crate::compose::PickedImage { window, image });
    }

    /// Nombres de los adjuntos de la ventana de redacción `i` (pruebas).
    pub fn composer_attachments(&self, i: usize) -> Vec<String> {
        self.composers
            .get(i)
            .map(|w| w.cd.draft.attachments.iter().map(|a| a.filename.clone()).collect())
            .unwrap_or_default()
    }

    /// Adjuntos en línea de la primera ventana de redacción (pruebas).
    pub fn composer_inline_images(&self) -> usize {
        self.composers
            .first()
            .map(|w| {
                w.cd.draft
                    .attachments
                    .iter()
                    .filter(|a| matches!(a.kind, iuredesk_engine::iuredesk_compose::AttachmentKind::Inline { .. }))
                    .count()
            })
            .unwrap_or(0)
    }

    /// S1.12: idiomas del corrector de los editores (`None` = apagado), según Ajustes (pruebas).
    pub fn spell_languages_in_use(&mut self) -> Option<Vec<String>> {
        crate::pim::speller(self).map(|_| self.pim.speller_langs.clone())
    }

    /// Destinatarios «Para» de la primera ventana de redacción (pruebas).
    pub fn composer_to(&self) -> Vec<String> {
        self.composers.first().map(|w| w.cd.draft.to.iter().map(|m| m.addr.clone()).collect()).unwrap_or_default()
    }

    /// Lo escrito en el cuerpo de la primera ventana de redacción, en Markdown (pruebas).
    pub fn composer_body(&self) -> Option<String> {
        self.composers.first().map(|w| w.editor.text.clone())
    }

    /// Un cuadro completo. `ui` ocupa la ventana.
    /// Entrada cruda antes de cada cuadro (`eframe::App::raw_input_hook`).
    pub fn raw_input_hook(&mut self, ctx: &Context, raw: &mut egui::RawInput) {
        crate::header::release_after_os_drag(ctx, raw);
    }

    pub fn ui(&mut self, ui: &mut Ui) {
        let frame_start = std::time::Instant::now();
        self.frame(ui);
        self.diag.frames.record(frame_start, frame_start.elapsed());
    }

    /// Tiempo de los últimos cuadros (p50, p99, máx., fps) para diagnóstico y bancos de prueba.
    pub fn frame_summary(&self) -> crate::diagnostics::FrameSummary {
        self.diag.frames.summary()
    }

    fn frame(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.panes_prev = std::mem::take(&mut self.panes);
        self.start(&ctx);
        theme::refresh(&ctx);
        self.apply_style(&ctx, false);
        self.poll(&ctx);
        crate::links::frame(self, &ctx);

        if self.session.needs_onboarding() {
            if self.session.wizard.is_none() {
                self.session.wizard_begin();
            }
            crate::header::show(self, ui, false);
            crate::onboarding::page(self, ui);
            crate::opened::frame(self, &ctx);
            crate::import_ui::frame(self, &ctx);
            self.toasts.show(&ctx);
            crate::header::window_frame(self, ui);
            return;
        }

        let modal = self.palette.is_open()
            || self.session.wizard.is_some()
            || self.confirm.is_some()
            || self.settings_open
            || self.iure.dialog.is_some()
            || self.ai.modal()
            || self.suite.modal()
            || self.import.modal()
            || self.rules.modal()
            || self.attach.modal()
            || crate::dedup_ui::is_open(self)
            || self.today.weather.setup_open
            || self.show_shortcuts
            || !self.crash.is_empty();
        // Escribiendo en el redactor, los atajos de la aplicación no se disparan.
        let composing = !self.composers.is_empty() && ctx.egui_wants_keyboard_input();
        if !modal && !composing {
            self.shortcuts(&ctx);
        }
        self.dropped_files(&ctx);
        if self.palette.handle_shortcut(&ctx) {
            self.palette_mode = PaletteMode::Commands;
        }

        // UX-12: Notas solo con IureEditor (cuando ya se sabe qué hay instalado).
        if self.suite.hub.suite().is_some() {
            let yes = self.suite.hub.installed(iuredesk_engine::iuredesk_integrations::SisterApp::Editor);
            if yes != self.session.notes_available() {
                self.session.set_notes_available(yes);
            }
            // S1.5: Archivos solo con IureDav.
            let dav = self.suite.hub.installed(iuredesk_engine::iuredesk_integrations::SisterApp::Dav);
            if dav != self.session.files_available() {
                self.session.set_files_available(dav);
            }
        }
        crate::update_ui::tick(self);
        crate::header::show(self, ui, true);
        self.rail(ui);
        // El panel del asistente encoge el módulo en vez de taparlo.
        crate::assistant::side_panel(self, ui);
        // F7.1: lo escrito en una nota se guarda al salir de Notas.
        if self.session.module != Module::Notes {
            crate::pim::flush_note(self);
        }
        match self.session.module {
            Module::Today => crate::today::show(self, ui),
            Module::Mail => crate::mail::show(self, ui),
            Module::Calendar => crate::calendar::show(self, ui),
            Module::Contacts => crate::pim::contacts(self, ui),
            Module::Notes => crate::pim::notes(self, ui),
            Module::Tasks => crate::pim::tasks(self, ui),
            Module::Assistant => crate::assistant::page(self, ui),
            Module::Files => crate::files::show(self, ui),
        }

        crate::event_editor::show(self, &ctx);
        crate::task_editor::show(self, &ctx);
        crate::contact_editor::show(self, &ctx);
        crate::dedup_ui::show(self, &ctx);
        crate::shortcuts_ui::show(self, &ctx);
        crate::opened::frame(self, &ctx);
        crate::reminders::show(self, &ctx);
        crate::compose::show_all(self, &ctx);
        crate::reader::show_all(self, &ctx);
        crate::attach_ui::frame(self, &ctx);
        crate::settings::show(self, &ctx);
        self.confirm_dialog(&ctx);
        crate::rules_ui::show(self, &ctx);
        crate::iure::dialogs(self, &ctx);
        crate::iure::bell(self, &ctx);
        crate::assistant::frame(self, &ctx);
        crate::assistant::bubble(self, &ctx);
        crate::today_weather::setup_dialog(self, &ctx);
        crate::today_news::setup_dialog(self, &ctx);
        crate::suite_ui::frame(self, &ctx);
        crate::import_ui::frame(self, &ctx);
        crate::security_ui::frame(self, &ctx);
        self.sync_window(&ctx);
        if self.session.wizard.is_some() {
            crate::onboarding::modal(self, &ctx);
        }
        self.show_palette(&ctx);
        crate::crash_ui::frame(self, &ctx);
        self.show_toasts(&ctx);
        if let Some(d) = self.session.next_deadline() {
            ctx.request_repaint_after(d.max(std::time::Duration::from_millis(16)));
        }
        crate::header::window_frame(self, ui);
        self.remember_place();
    }

    /// Recuerda dónde está el usuario (para abrir ahí la próxima vez, si lo eligió).
    fn remember_place(&mut self) {
        let now = (self.session.module, self.session.folder_sel());
        if self.place != Some(now) {
            self.place = Some(now);
            self.session.remember_place();
        }
    }

    /// La barra de título integrada, si la ventana no lleva la del sistema.
    pub(crate) fn chrome(&self) -> Option<&crate::header::WindowChrome> {
        self.options.chrome.as_ref()
    }

    /// Título de la barra: la carpeta y su total en el correo; el módulo en los demás.
    pub(crate) fn header_title(&self) -> String {
        match self.session.module {
            Module::Mail => format!("{} · {}", self.session.folder_title(), self.session.rows().len()),
            Module::Today => {
                format!("{} · {}", Module::Today.label(), iuredesk_engine::today::long_day(self.session.today()))
            }
            m => m.label().to_string(),
        }
    }

    /// Icono y texto del estado de la sincronización.
    pub(crate) fn sync_label(&self, status: &SyncStatus) -> (iurefficient_ui::Icon, String) {
        match status {
            SyncStatus::Off if self.session.is_sample() => (
                iurefficient_ui::Icon::Sync,
                pick("Sample mailbox (offline)", "Buzón de ejemplo (sin conexión)").to_string(),
            ),
            SyncStatus::Off => {
                (iurefficient_ui::Icon::Sync, pick("No accounts to sync", "No hay cuentas que sincronizar").to_string())
            }
            SyncStatus::Idle => {
                (iurefficient_ui::Icon::Sync, pick("Mail is up to date", "El correo está al día").to_string())
            }
            SyncStatus::Busy(t) => (iurefficient_ui::Icon::Sync, t.clone()),
            SyncStatus::Offline(t) => {
                (iurefficient_ui::Icon::Offline, format!("{} — {t}", pick("Offline", "Sin conexión")))
            }
            SyncStatus::Error { text, .. } => (iurefficient_ui::Icon::Alert, text.clone()),
        }
    }

    /// Clic en el estado de la sincronización (riel o barra).
    pub(crate) fn sync_clicked(&mut self, ctx: &Context) {
        if self.session.is_live() {
            self.sync_open = !self.sync_open;
        } else if self.session.is_sample() {
            self.notice(Notice::info(
                "This is the sample mailbox: nothing is synced. Add your account to use real mail.",
                "Este es el buzón de ejemplo: no se sincroniza nada. Agrega tu cuenta para usar tu correo.",
            ));
        } else {
            self.run(ctx, "app.add_account");
        }
    }

    fn show_toasts(&mut self, ctx: &Context) {
        let Some(id) = self.toasts.show(ctx) else { return };
        if Some(id) == self.undo_toast {
            self.undo_toast = None;
            self.run(ctx, "undo");
            return;
        }
        if let Some(pos) = self.toast_actions.iter().position(|(t, _)| *t == id) {
            let (_, act) = self.toast_actions.remove(pos);
            match act {
                ToastAction::Retry => self.session.sync_now(),
                ToastAction::OpenUpdate => crate::update_ui::open_release(self),
            }
        }
    }

    /// Archivos soltados sobre la ventana: se adjuntan al redactor (o abren uno nuevo).
    /// En Notas, sin un redactor encima, son del editor de la nota (inserta las imágenes).
    fn dropped_files(&mut self, ctx: &Context) {
        if self.session.module == Module::Notes && self.composers.iter().all(|w| w.own_window) {
            return;
        }
        let dropped = crate::compose::take_dropped(ctx);
        if !dropped.is_empty() && !self.session.needs_onboarding() {
            crate::compose::on_dropped(self, dropped);
        }
    }

    /// R1.2: abre archivos y enlaces como si los pasara el sistema (se atienden en el próximo
    /// cuadro; pruebas y capturas).
    pub fn open_args(&mut self, args: Vec<String>) {
        self.options.open.extend(args);
    }

    /// R1.2: ventanas de archivos abiertos (pruebas).
    pub fn opened_windows(&self) -> usize {
        self.opened.count()
    }

    /// No queda trabajo de fondo ni renders pendientes (capturas y pruebas deterministas).
    pub fn is_settled(&self) -> bool {
        self.options.open.is_empty()
            && self.opened.pending() == 0
            && self.session.is_idle()
            && !self.html.pending()
            && !self.avatars.busy()
            && !self.note_preview.pending()
            && !self.note_preview.diagrams.busy()
            && !self.chat_preview.pending()
            && self.ai.hub.is_idle()
            && self.import.hub.is_idle()
            && !self.suite.hub.busy()
            && !self.attach.is_busy()
    }

    /// UX-6: ¿está abierto el editor de tareas? (pruebas)
    pub fn task_editor_open(&self) -> bool {
        crate::task_editor::is_open(self)
    }

    /// Id de la lista de correos (pruebas: darle el foco del teclado).
    pub fn mail_list_id(&self) -> Option<egui::Id> {
        self.mail.list_id
    }

    /// UX-24: texto del campo de búsqueda del correo (pruebas).
    pub fn mail_search(&self) -> &str {
        &self.mail.search
    }

    /// P.12: un comando por id que llega de fuera (la CLI por el puente). Nunca abre diálogos: lo
    /// que pide una ventana o una confirmación vuelve contado; un aviso o un cambio de tema se
    /// aplica aquí también, para que se vea en la ventana.
    pub fn run_external(&mut self, ctx: &Context, id: &str) -> iuredesk_engine::command_report::CommandReport {
        use iuredesk_engine::command_report::{CommandReport, applies_without_window, report};
        match self.session.run(id) {
            Ok(out) => {
                let r = report(&out);
                if applies_without_window(&out) {
                    self.outcome(ctx, out);
                }
                ctx.request_repaint();
                r
            }
            Err(e) => CommandReport::error(e.text()),
        }
    }

    /// P.12: enviar un correo que pide la CLI (sale por la bandeja de salida de esta ventana, y
    /// aquí se ve el aviso).
    pub fn send_external(
        &mut self,
        ctx: &Context,
        req: &iuredesk_engine::session::SendRequest,
    ) -> iuredesk_engine::command_report::CommandReport {
        use iuredesk_engine::command_report::ReportStatus;
        let r = self.session.send_request(req);
        let n = if r.status == ReportStatus::Ok {
            Notice::info(r.text.en.clone(), r.text.es.clone())
        } else {
            Notice::error(r.text.clone())
        };
        self.notice(n);
        ctx.request_repaint();
        r
    }

    /// P.11: ¿está abierta la revisión de duplicados? (pruebas)
    pub fn duplicates_open(&self) -> bool {
        crate::dedup_ui::is_open(self)
    }

    /// UX-10: ¿está abierto el editor de contactos? (pruebas)
    pub fn contact_editor_open(&self) -> bool {
        crate::contact_editor::is_open(self)
    }

    /// UX-10: abre el editor de un contacto en Contactos (capturas); `None` = contacto nuevo.
    pub fn demo_contact_editor(&mut self, id: Option<iuredesk_model::ContactId>) {
        self.session.module = iuredesk_engine::Module::Contacts;
        match id {
            Some(id) => {
                self.pim.reveal_contact = Some(id);
                crate::contact_editor::open(self, id);
            }
            None => crate::contact_editor::open_new(self),
        }
    }

    /// F5.1: un grupo de ejemplo con los tres primeros contactos con correo, a la vista en
    /// Contactos y, con `edit`, en su editor (capturas).
    pub fn demo_contact_group(&mut self, edit: bool) {
        self.session.module = iuredesk_engine::Module::Contacts;
        let people: Vec<iuredesk_model::Contact> = self
            .session
            .contacts()
            .iter()
            .filter(|c| !c.is_group() && c.primary_email().is_some())
            .take(3)
            .cloned()
            .collect();
        let Some(book) = people.first().map(|c| c.address_book) else { return };
        let mut members: Vec<iuredesk_model::GroupMember> = people
            .iter()
            .filter_map(|c| self.session.group_member_from(book, c.primary_email().unwrap_or("")))
            .collect();
        members.push(iuredesk_model::GroupMember {
            uid: None,
            name: "Despacho Ruiz".into(),
            email: "contacto@despachoruiz.example.com".into(),
        });
        let group = iuredesk_model::Contact {
            address_book: book,
            kind: iuredesk_model::ContactKind::Group,
            full_name: "Equipo del caso 241/2026".into(),
            members,
            ..Default::default()
        };
        let _ = self.session.save_contact_edit(group);
        if let Some(id) = self.session.contacts().iter().find(|c| c.is_group()).map(|c| c.id) {
            self.pim.reveal_contact = Some(id);
            if edit {
                crate::contact_editor::open(self, id);
            }
        }
    }

    /// UX-6: abre el editor de una tarea (capturas).
    pub fn demo_task_editor(&mut self, id: iuredesk_model::TaskId) {
        self.session.module = iuredesk_engine::Module::Tasks;
        if let Some(t) = self.session.task(id) {
            self.pim.task_list = Some(t.list);
        }
        self.pim.task_sel = Some(id);
        crate::task_editor::open(self, id);
    }

    /// UX-3: mensajes abiertos en ventanas propias (pruebas).
    pub fn reader_windows(&self) -> Vec<iuredesk_model::MessageId> {
        crate::reader::open_messages(self)
    }

    /// UX-3: abre el mensaje enfocado en su ventana (capturas).
    pub fn demo_reader_window(&mut self) {
        if let Some(m) = self.session.focused() {
            crate::reader::open(self, m);
        }
    }

    /// UX-3: lectura enfocada (capturas y pruebas).
    pub fn reading_focus(&self) -> bool {
        self.mail.focus
    }

    /// UX-3: carpeta de la caché de adjuntos (pruebas).
    pub fn set_attachment_cache(&mut self, root: std::path::PathBuf) {
        self.attach.set_cache_root(root);
    }

    /// UX-3: hay una confirmación de adjunto peligroso abierta (pruebas).
    pub fn attachment_confirm_open(&self) -> bool {
        self.attach.modal()
    }

    /// «Ver en el mensaje» pendiente (pruebas: la lectura aún no bajó a los adjuntos).
    pub fn attachment_jump_pending(&self) -> bool {
        self.mail.jump_attach.is_some()
    }

    /// Asistente en el paso del correo con datos escritos (capturas).
    pub fn demo_email_step(&mut self, email: &str, name: &str) {
        self.session.wizard_begin();
        if let Some(w) = self.session.wizard.as_mut() {
            w.email = email.to_string();
            w.name = name.to_string();
        }
    }

    /// Asistente en la tarjeta del proveedor, sin red (capturas).
    pub fn demo_provider_step(&mut self, email: &str) {
        self.session.wizard_begin();
        if let Some(w) = self.session.wizard.as_mut() {
            w.email = email.to_string();
        }
        if let Some(d) = iuredesk_engine::onboarding::known_provider_discovery(email) {
            self.session.wizard_apply_discovery(d);
        }
    }

    /// Asistente en «Configurar manualmente» como queda cuando no se encontró nada (capturas).
    pub fn demo_manual_step(&mut self, email: &str) {
        self.session.wizard_begin();
        if let Some(w) = self.session.wizard.as_mut() {
            w.email = email.to_string();
        }
        self.session.wizard_manual();
        if let Some(w) = self.session.wizard.as_mut() {
            w.message = Some(iuredesk_engine::Notice::info(
                "We couldn't find the mail servers for that address. Enter them below (your provider has them) and test the connection.",
                "No encontramos los servidores de correo de esa dirección. Escríbelos abajo (tu proveedor te los da) y prueba la conexión.",
            ));
        }
    }

    /// Asistente con una dirección que ya es de una cuenta (capturas).
    pub fn demo_duplicate_step(&mut self, email: &str) {
        self.session.wizard_begin();
        if let Some(w) = self.session.wizard.as_mut() {
            w.email = email.to_string();
        }
        self.session.wizard_check_existing();
    }

    /// Ajustes abiertos en una sección (`accounts`, `appearance`…) y, con `edit`, el editor de
    /// esa cuenta (capturas).
    pub fn demo_settings(&mut self, section: &str, edit: Option<&str>) {
        let s = match section {
            "general" => crate::settings::Section::General,
            "appearance" => crate::settings::Section::Appearance,
            "mail" => crate::settings::Section::Mail,
            "privacy" => crate::settings::Section::Privacy,
            "integrations" => crate::settings::Section::Integrations,
            "rules" => crate::settings::Section::Rules,
            "labels" => crate::settings::Section::Labels,
            "advanced" => crate::settings::Section::Advanced,
            _ => crate::settings::Section::Accounts,
        };
        self.open_settings(s, edit.map(str::to_string), None);
    }

    /// Desplaza la lista de correo hasta la fila `row` en el próximo cuadro (banco de pruebas).
    pub fn demo_scroll_mail(&mut self, row: usize) {
        self.mail.list.scroll_to(row);
    }

    /// Fila del cursor de la lista de correo (pruebas).
    pub fn mail_cursor(&self) -> Option<usize> {
        self.mail.list.selection.cursor()
    }

    /// Calendario en vista de mes.
    pub fn set_calendar_month(&mut self) {
        self.session.set_cal_view(iuredesk_engine::calendar::nav::CalView::Month);
    }

    fn start(&mut self, ctx: &Context) {
        if self.started {
            return;
        }
        self.started = true;
        if !self.options.no_theme_watch {
            system::watch_system_theme(ctx);
        }
        // El idioma: el de las preferencias o el del sistema; el motor y el ui-kit, sincronizados.
        let l = match self.session.prefs.lang.as_deref() {
            Some(tag) => lang::from_tag(tag),
            None => lang::lang(),
        };
        set_language(l);
        let waker_ctx = ctx.clone();
        self.session.set_waker(Arc::new(move || waker_ctx.request_repaint()));
        // Escanear fuentes del render HTML tarda ~1 s: se hace ya, en segundo plano.
        self.session.spawn_blocking(|| {
            iuredesk_html_view::warm_up();
            iuredesk_engine::JobOutput::Custom(Box::new(()))
        });
        self.apply_style(ctx, true);
        // R4.1: Ctrl +/−/0 es el tamaño del texto de IureDesk (guardado), no el zoom de egui.
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        if let Some(dir) = &self.options.crash_dir {
            self.crash = iuredesk_engine::crash::pending(dir);
        }
    }

    /// Aplica la tipografía (familia, tamaño del texto y nitidez) si cambió en las preferencias.
    /// En vivo: no hace falta reiniciar.
    pub(crate) fn apply_fonts(&mut self, ctx: &Context, force: bool) {
        let p = &self.session.prefs;
        let want = (p.font.clone(), p.text_scale_pct, p.crisp_text);
        if !force && self.applied_fonts.as_ref() == Some(&want) {
            return;
        }
        let font_changed = self.applied_fonts.as_ref().is_none_or(|a| a.0 != want.0 || a.2 != want.2);
        iurefficient_ui::fonts::set_crisp_text(ctx, want.2);
        if force || font_changed {
            match iurefficient_ui::fonts::FontChoice::from_key(&want.0) {
                iurefficient_ui::fonts::FontChoice::Bundled => {
                    system::install_fonts(ctx, self.options.system_fonts);
                }
                choice => {
                    iurefficient_ui::fonts::install_choice(ctx, &choice);
                }
            }
        }
        system::set_text_scale(ctx, self.session.prefs.text_scale());
        self.applied_fonts = Some(want);
    }

    /// UX-23: pregunta antes de borrar el mensaje bajo el ratón (no es el elegido: el aviso dice
    /// cuál es).
    fn ask_hover_delete(&mut self, id: iuredesk_model::MessageId) {
        let Some(env) = self.session.envelope(id).cloned() else { return };
        let subject = if env.subject.trim().is_empty() {
            pick("(no subject)", "(sin asunto)").to_string()
        } else {
            env.subject.chars().take(80).collect()
        };
        let who = env.sender_display().chars().take(60).collect::<String>();
        let (text, yes) = if self.session.in_trash(id) {
            (
                iuredesk_engine::lang::Text::new(
                    format!("Delete «{subject}» from {who} permanently? It can't be undone."),
                    format!("¿Eliminar definitivamente «{subject}» de {who}? No se puede deshacer."),
                ),
                iuredesk_engine::lang::Text::new("Delete permanently", "Eliminar definitivamente"),
            )
        } else {
            (
                iuredesk_engine::lang::Text::new(
                    format!("Move «{subject}» from {who} to the trash?"),
                    format!("¿Enviar a la papelera «{subject}» de {who}?"),
                ),
                iuredesk_engine::lang::Text::new("Delete", "Eliminar"),
            )
        };
        self.hover_delete = Some(id);
        self.confirm = Some((text, yes, HOVER_DELETE.to_string()));
    }

    /// Diálogo de confirmación de `Outcome::Confirm` («¿Eliminar 3 contactos?»).
    fn confirm_dialog(&mut self, ctx: &Context) {
        let Some((text, yes, command)) = self.confirm.clone() else { return };
        let mut answer: Option<bool> = None;
        let modal = egui::Modal::new(egui::Id::unique("confirm")).show(ctx, |ui| {
            ui.set_max_width(380.0);
            let c = theme::colors(ui);
            ui.add(egui::Label::new(egui::RichText::new(text.get()).color(c.text)).wrap());
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                let y = ui.add(egui::Button::new(egui::RichText::new(yes.get()).color(c.on_accent)).fill(c.danger));
                if y.clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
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
                self.confirm = None;
                if command == HOVER_DELETE {
                    if let Some(id) = self.hover_delete.take() {
                        match self.session.delete_message(id) {
                            Ok(out) => self.outcome(ctx, out),
                            Err(e) => self.notice(Notice::error(e.text())),
                        }
                    }
                } else {
                    self.run(ctx, &command);
                }
            }
            Some(false) => self.confirm = None,
            None => {}
        }
    }

    /// Abre los ajustes en una sección (y, si se da, el editor de esa cuenta o la confirmación de
    /// quitarla).
    pub(crate) fn open_settings(
        &mut self,
        section: crate::settings::Section,
        edit: Option<String>,
        remove: Option<String>,
    ) {
        self.settings_open = true;
        self.settings_ui.section = section;
        if let Some(id) = edit {
            crate::settings::open_editor(self, &id);
        }
        if remove.is_some() {
            self.settings_ui.confirm_remove = remove;
        }
    }

    /// Aplica tema y densidad si cambiaron en las preferencias.
    pub(crate) fn apply_style(&mut self, ctx: &Context, force: bool) {
        // UX-28: acento propio (el kit lo ajusta a cada tema para que se lea). Si cambia, el tema
        // se vuelve a aplicar y con él las fuentes (el tema reinicia los estilos de texto).
        let accent = self.session.prefs.accent_color.map(|[r, g, b]| egui::Color32::from_rgb(r, g, b));
        let force = force || theme::accent(ctx) != accent;
        theme::set_accent(ctx, accent);
        let want = (self.session.prefs.theme, self.session.prefs.density);
        if force || self.applied != Some(want) {
            theme::apply(ctx, kit_theme(want.0), kit_density(want.1));
            self.applied = Some(want);
        }
        self.apply_fonts(ctx, force);
    }

    fn poll(&mut self, ctx: &Context) {
        // El puente MCP escribió en el almacén (borrador, evento, nota): recargar.
        if let Some(f) = &self.options.external_change
            && f.swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            self.session.reload_external();
        }
        // R1.2: archivos y enlaces del arranque y de otras instancias.
        if !self.options.open.is_empty() {
            let args = std::mem::take(&mut self.options.open);
            crate::opened::handle(self, ctx, &args);
        }
        let batches: Vec<Vec<String>> = match &self.options.incoming {
            Some(q) => q.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default(),
            None => Vec::new(),
        };
        for args in batches {
            crate::opened::handle(self, ctx, &args);
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            // Wayland no deja robar el foco: al menos que la ventana pida atención.
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
        }
        for ev in self.session.poll() {
            match ev {
                Event::Notice(n) => self.notice(n),
                Event::NewMail { summary, detail, account, link } => {
                    let first = detail.lines().next().unwrap_or("").to_string();
                    let text = if first.is_empty() {
                        summary.get().to_string()
                    } else {
                        format!("{}: {first}", summary.get())
                    };
                    self.toasts.push(Severity::Info, text, None, 6.0);
                    if self.session.prefs.notify_new_mail
                        && let Some(n) = &self.options.notifier
                    {
                        let title = if account.is_empty() {
                            summary.get().to_string()
                        } else {
                            format!("{} — {account}", summary.get())
                        };
                        n(&title, &detail, link.as_deref());
                    }
                }
                Event::Compose(d) => self.open_composer(*d),
                Event::Custom { id, value } => {
                    if let Some(f) = value.downcast_ref::<iuredesk_engine::Fetched>() {
                        if f.tag & crate::note_preview::NOTE_TAG != 0 {
                            self.note_preview.on_fetched(f.clone());
                        } else {
                            self.html.on_fetched(f.clone());
                        }
                    } else if value.is::<crate::note_preview::NoteDone>() {
                        if let Ok(done) = value.downcast::<crate::note_preview::NoteDone>() {
                            if done.is_chat() {
                                self.chat_preview.on_done(ctx, *done);
                            } else {
                                self.note_preview.on_done(ctx, *done);
                            }
                        }
                    } else if value.is::<crate::compose::PickedImage>() {
                        if let Ok(p) = value.downcast::<crate::compose::PickedImage>() {
                            crate::compose::on_picked_image(self, *p);
                        }
                    } else if value.is::<crate::compose::PickedFiles>() {
                        if let Ok(p) = value.downcast::<crate::compose::PickedFiles>() {
                            crate::compose::on_picked(self, *p);
                        }
                    } else if value.is::<iuredesk_engine::session::FileOpened>() {
                        if let Ok(f) = value.downcast::<iuredesk_engine::session::FileOpened>() {
                            crate::opened::on_loaded(self, id, *f);
                        }
                    } else if value.is::<iuredesk_engine::update::UpdateResult>() {
                        if let Ok(r) = value.downcast::<iuredesk_engine::update::UpdateResult>() {
                            crate::update_ui::on_result(self, *r);
                        }
                    } else if value.is::<iuredesk_engine::weather::WeatherResult>() {
                        if let Ok(r) = value.downcast::<iuredesk_engine::weather::WeatherResult>() {
                            crate::today_weather::on_weather(self, *r);
                        }
                    } else if value.is::<iuredesk_engine::news::NewsResult>() {
                        if let Ok(r) = value.downcast::<iuredesk_engine::news::NewsResult>() {
                            crate::today_news::on_news(self, *r);
                        }
                    } else if value.is::<iuredesk_engine::news::NewsAudio>() {
                        if let Ok(r) = value.downcast::<iuredesk_engine::news::NewsAudio>() {
                            crate::today_news::on_audio(self, *r);
                        }
                    } else if value.is::<iuredesk_engine::weather::PlaceResults>() {
                        if let Ok(r) = value.downcast::<iuredesk_engine::weather::PlaceResults>() {
                            crate::today_weather::on_places(self, *r);
                        }
                    } else if value.is::<iuredesk_engine::today_bg::TodayImage>() {
                        if let Ok(i) = value.downcast::<iuredesk_engine::today_bg::TodayImage>() {
                            crate::today_bg::on_image(self, *i);
                        }
                    } else if value.is::<crate::today_bg::BgDecoded>() {
                        if let Ok(d) = value.downcast::<crate::today_bg::BgDecoded>() {
                            crate::today_bg::on_decoded(self, ctx, *d);
                        }
                    } else if value.is::<crate::diagnostics::StoreReport>() {
                        if let Ok(r) = value.downcast::<crate::diagnostics::StoreReport>() {
                            self.diag.on_store(id, *r);
                        }
                    } else if let Ok(done) = value.downcast::<crate::html::HtmlDone>() {
                        self.html.on_done(ctx, id, *done);
                    }
                }
            }
        }
    }

    /// Muestra un aviso (con «Deshacer» si corresponde).
    /// R4.1: registra el punto de foco de un panel (en el orden en que se ven).
    pub(crate) fn pane(&mut self, id: egui::Id) {
        if !self.panes.contains(&id) && self.panes.len() < 16 {
            self.panes.push(id);
        }
    }

    /// R4.1: F6 / Mayús+F6 lleva el foco del teclado al panel siguiente o anterior.
    fn cycle_pane(&mut self, ctx: &Context, forward: bool) {
        let panes = if self.panes_prev.is_empty() { &self.panes } else { &self.panes_prev };
        let n = panes.len();
        if n == 0 {
            return;
        }
        let cur = ctx.memory(|m| m.focused()).and_then(|f| panes.iter().position(|p| *p == f));
        let next = match (cur, forward) {
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
            (None, true) => 0,
            (None, false) => n - 1,
        };
        if let Some(id) = panes.get(next).copied() {
            ctx.memory_mut(|m| m.request_focus(id));
        }
    }

    /// Paneles registrados en el último cuadro (pruebas).
    pub fn pane_count(&self) -> usize {
        self.panes.len().max(self.panes_prev.len())
    }

    /// R3.2: aviso de versión nueva con «Ver».
    pub(crate) fn push_update_toast(&mut self, sev: Severity, text: String) {
        let id = self.toasts.push(sev, text, Some(pick("See", "Ver")), 20.0);
        self.toast_actions.push((id, ToastAction::OpenUpdate));
    }

    /// Muestra un aviso (p. ej. lo que pasó al abrir el almacén, P.9).
    pub fn show_notice(&mut self, n: Notice) {
        self.notice(n);
    }

    pub(crate) fn notice(&mut self, n: Notice) {
        let sev = match n.kind {
            NoticeKind::Info => Severity::Info,
            NoticeKind::Success => Severity::Success,
            NoticeKind::Error => Severity::Error,
        };
        if n.undo {
            if let Some(old) = self.undo_toast.take() {
                self.toasts.dismiss(old);
            }
            let secs = n.secs.map_or(10.0, |s| s as f32);
            let id = self.toasts.push(sev, n.text.get(), Some(pick("Undo", "Deshacer")), secs);
            self.undo_toast = Some(id);
        } else {
            self.toasts.push(sev, n.text.get(), None, if n.kind == NoticeKind::Error { 8.0 } else { 4.0 });
        }
    }

    /// Ejecuta un comando y atiende lo que pida.
    pub fn run(&mut self, ctx: &Context, id: &str) {
        // UX-12: una nota nueva se escribe en IureEditor (la CLI y MCP solo la crean).
        let in_notes = self.session.module == Module::Notes;
        if (id == "notes.new" || (id == "mail.new" && in_notes)) && self.session.notes_available() {
            crate::pim::new_note_in_editor(self, ctx);
            return;
        }
        // P.7: desde la paleta o un atajo, «Guardar búsqueda…» pregunta el nombre.
        if id == "mail.save_search" && !self.session.search_query().trim().is_empty() {
            self.mail.folder_dialog = Some(crate::mail::FolderDialog {
                kind: crate::mail::FolderDialogKind::SaveSearch,
                name: String::new(),
                error: None,
            });
            return;
        }
        match self.session.run(id) {
            Ok(out) => self.outcome(ctx, out),
            Err(e) => self.notice(Notice::error(e.text())),
        }
    }

    pub(crate) fn outcome(&mut self, ctx: &Context, out: Outcome) {
        match out {
            Outcome::Done => {}
            Outcome::Notice(n) => self.notice(n),
            Outcome::Compose(d) => self.open_composer(*d),
            Outcome::PickFolder => self.open_move_palette(),
            Outcome::OpenPalette => {
                self.palette_mode = PaletteMode::Commands;
                self.palette.placeholder = None;
                self.palette.open();
            }
            Outcome::AddAccount => {}
            Outcome::FocusSearch => self.mail.focus_search = true,
            Outcome::Restyle => self.apply_style(ctx, false),
            Outcome::EditEvent(d) => crate::event_editor::open(self, *d),
            Outcome::Assist(id) if id == "app.check_updates" => crate::update_ui::check_now(self),
            Outcome::Assist(id) if id == "mail.label" => self.open_label_palette(),
            Outcome::Assist(id) if id == "iure.switch_instance" => self.open_instance_palette(),
            Outcome::Assist(id) if id == "help.guide" => {
                if !crate::open_url(&iuredesk_engine::update::guide_url(lang::lang() == lang::Lang::Es)) {
                    self.notice(Notice::error(iuredesk_engine::Text::new(
                        "Couldn't open the guide in your browser.",
                        "No se pudo abrir la guía en el navegador.",
                    )));
                }
            }
            Outcome::Assist(id) if id.starts_with("news.") => crate::today_news::command(self, &id),
            Outcome::Assist(id) if id.starts_with("print.") || id.starts_with("security.") => {
                crate::security_ui::command(self, ctx, &id)
            }
            Outcome::Assist(id) => crate::assistant::command(self, ctx, &id),
            Outcome::Confirm { text, yes, command } => self.confirm = Some((text, yes, command)),
            Outcome::Rules(id) => crate::rules_ui::command(self, ctx, &id),
            Outcome::View(id) if id == "view.next_pane" => self.cycle_pane(ctx, true),
            Outcome::View(id) if id == "view.prev_pane" => self.cycle_pane(ctx, false),
            Outcome::View(id) => crate::mail::view_command(self, ctx, &id),
        }
    }

    pub(crate) fn open_composer(&mut self, d: iuredesk_engine::ComposeDraft) {
        self.next_composer += 1;
        self.composers.push(ComposeWindow::new(self.next_composer, d));
    }

    /// Atajos del esquema elegido. Los de una tecla (Gmail) no se disparan mientras se escribe.
    fn shortcuts(&mut self, ctx: &Context) {
        let scheme = self.session.scheme();
        // Con el foco en un panel que no es de texto (la lista, la lectura) los atajos de una
        // tecla valen (UX-26: tras un clic en una fila la lista se queda con el foco).
        let focus = ctx.memory(|m| m.focused());
        let typing = focus
            .is_some_and(|f| ctx.text_edit_focused() || !(self.panes.contains(&f) || self.panes_prev.contains(&f)));
        let in_calendar = self.session.module == Module::Calendar;
        let in_mail = self.session.module == Module::Mail;
        let in_tasks = self.session.module == Module::Tasks;
        // UX-36: con el cursor en un campo de texto (el editor de una nota, una búsqueda), Ctrl+Z
        // deshace lo tecleado ahí. Antes lo tomaba la aplicación y deshacía su última acción
        // («nota movida a carpeta», «nota creada»…): la nota que se estaba escribiendo desaparecía.
        let editing_text = ctx.text_edit_focused();
        let mut fire: Option<&'static str> = None;
        // UX-23: Supr (o el atajo de borrar del esquema) con el ratón sobre una fila que no es la
        // elegida la borra a ella, con aviso; sobre la elegida, lo de siempre.
        let pass = ctx.cumulative_pass_nr();
        let hovered = self
            .mail
            .hover_row
            .filter(|(_, p)| in_mail && !typing && p.saturating_add(1) >= pass)
            .map(|(id, _)| id)
            .filter(|id| !self.session.selection().contains(id) && self.session.focused() != Some(*id));
        let delete_chord = command::shortcut("mail.delete", scheme);
        let mut hover_delete = None;
        if let Some(id) = hovered {
            ctx.input_mut(|i| {
                let hit = i.events.iter().position(|e| {
                    matches!(e, egui::Event::Key { key, pressed: true, modifiers, .. }
                        if (*key == Key::Delete && modifiers.is_none())
                            || delete_chord.as_ref().is_some_and(|c| chord_matches(c, *key, *modifiers)))
                });
                if let Some(idx) = hit {
                    i.events.remove(idx);
                    hover_delete = Some(id);
                }
            });
        }
        if let Some(id) = hover_delete {
            self.ask_hover_delete(id);
            return;
        }
        // UX-26: atajos escritos («g i», «* a», «?», «!»), por el carácter y no por la tecla.
        if !typing && let Some(id) = self.typed_shortcut(ctx, scheme) {
            if !mail_only(id) || in_mail {
                self.run(ctx, id);
            }
            return;
        }
        ctx.input_mut(|i| {
            let mut consumed = None;
            for (idx, e) in i.events.iter().enumerate() {
                let egui::Event::Key { key, pressed: true, modifiers, .. } = e else { continue };
                // UX-3: Ctrl+= también acerca (teclados donde «+» lleva Mayús).
                let key = if *key == Key::Equals { Key::Plus } else { *key };
                for (cmd, chord) in command::bindings(scheme) {
                    if cmd == "app.palette"
                        || (cmd == "undo" && editing_text)
                        // Las teclas de función (F1, F6, F11) valen también escribiendo.
                        || (typing && !chord.has_modifier() && !is_function_key(chord.key))
                        || (cmd.starts_with("cal.") && !in_calendar)
                        || (cmd.starts_with("tasks.view.") && !in_tasks)
                        || ((cmd == "mail.open_window" || cmd == "view.reading_focus") && !in_mail)
                        || (mail_only(cmd) && !in_mail)
                    {
                        continue;
                    }
                    if chord_matches(&chord, key, *modifiers) {
                        // El zoom del mensaje solo en el correo; en lo demás, el tamaño del texto.
                        let cmd = match cmd {
                            "view.zoom_in" if !in_mail => "view.text_bigger",
                            "view.zoom_out" if !in_mail => "view.text_smaller",
                            "view.zoom_reset" if !in_mail => "view.text_reset",
                            c => c,
                        };
                        fire = Some(cmd);
                        consumed = Some(idx);
                        break;
                    }
                }
                if fire.is_some() {
                    break;
                }
            }
            if let Some(idx) = consumed {
                i.events.remove(idx);
            }
        });
        if let Some(cmd) = fire {
            self.run(ctx, cmd);
        }
    }

    /// UX-26: sigue lo escrito fuera de un campo. Devuelve el comando si se completó un atajo; con
    /// uno a medias (o recién completado) las teclas de este cuadro no disparan otros atajos.
    fn typed_shortcut(&mut self, ctx: &Context, scheme: iuredesk_engine::ShortcutScheme) -> Option<&'static str> {
        let now = ctx.input(|i| i.time);
        if now - self.typed.1 > 1.5 {
            self.typed.0.clear();
        }
        let texts: Vec<String> = ctx.input(|i| {
            i.events.iter().filter_map(|e| if let egui::Event::Text(t) = e { Some(t.clone()) } else { None }).collect()
        });
        let mut swallow = !self.typed.0.is_empty() && !texts.is_empty();
        let mut fire = None;
        for ch in texts.iter().flat_map(|t| t.chars()).take(8) {
            let candidate = if self.typed.0.is_empty() { ch.to_string() } else { format!("{} {ch}", self.typed.0) };
            match command::match_typed(&candidate, scheme) {
                command::Typed::Run(id) => {
                    fire = Some(id);
                    self.typed.0.clear();
                    swallow = true;
                }
                command::Typed::Prefix => {
                    self.typed = (candidate, now);
                    swallow = true;
                }
                command::Typed::None => self.typed.0.clear(),
            }
        }
        if swallow {
            ctx.input_mut(|i| {
                i.events.retain(|e| {
                    !matches!(e, egui::Event::Key { modifiers, .. } if !modifiers.command && !modifiers.ctrl && !modifiers.alt)
                });
            });
        }
        fire
    }

    fn rail(&mut self, ui: &mut Ui) {
        let unread = self.session.unified_unread(iuredesk_model::FolderRole::Inbox);
        let due = self.session.due_tasks().len();
        let scheme = self.session.scheme();
        let sc = |id: &str| command::shortcut(id, scheme).map(|c| c.label(cfg!(target_os = "macos")));
        let labels = [
            ("today", sc("nav.today")),
            ("mail", sc("nav.mail")),
            ("calendar", sc("nav.calendar")),
            ("contacts", sc("nav.contacts")),
            ("notes", sc("nav.notes")),
            ("tasks", sc("nav.tasks")),
            ("assistant", sc("nav.assistant")),
            ("files", sc("nav.files")),
        ];
        let short = |k: &str| labels.iter().find(|(id, _)| *id == k).and_then(|(_, s)| s.clone()).unwrap_or_default();
        let s_today = short("today");
        let s_files = short("files");
        let (s_mail, s_cal, s_con, s_not, s_tas, s_ai) =
            (short("mail"), short("calendar"), short("contacts"), short("notes"), short("tasks"), short("assistant"));
        let status = self.session.sync_status();
        let (sync_icon, sync_label) = self.sync_label(&status);
        // Un error nuevo se avisa una vez, con «Reintentar».
        if let SyncStatus::Error { text, .. } = &status {
            if self.last_sync_error.as_deref() != Some(text.as_str()) {
                self.last_sync_error = Some(text.clone());
                let id = self.toasts.push(Severity::Error, text.clone(), Some(pick("Retry", "Reintentar")), 12.0);
                self.toast_actions.push((id, ToastAction::Retry));
            }
        } else {
            self.last_sync_error = None;
        }
        let mut items = vec![
            NavItem::new("today", iurefficient_ui::Icon::Sun, Module::Today.label()).shortcut(&s_today),
            NavItem::new("mail", iurefficient_ui::Icon::Mail, Module::Mail.label())
                .badge(u32::try_from(unread).unwrap_or(u32::MAX))
                .shortcut(&s_mail),
            NavItem::new("calendar", iurefficient_ui::Icon::Calendar, Module::Calendar.label()).shortcut(&s_cal),
            NavItem::new("contacts", iurefficient_ui::Icon::Contacts, Module::Contacts.label()).shortcut(&s_con),
            NavItem::new("notes", iurefficient_ui::Icon::Notes, Module::Notes.label()).shortcut(&s_not),
            NavItem::new("tasks", iurefficient_ui::Icon::Tasks, Module::Tasks.label())
                .badge(u32::try_from(due).unwrap_or(u32::MAX))
                .shortcut(&s_tas),
            NavItem::new("assistant", iurefficient_ui::Icon::Sparkle, Module::Assistant.label()).shortcut(&s_ai),
            NavItem::new("files", iurefficient_ui::Icon::Folder, Module::Files.label()).shortcut(&s_files),
            NavItem::new("settings", iurefficient_ui::Icon::Settings, pick("Settings", "Ajustes")).bottom(),
            NavItem::new("sync", sync_icon, &sync_label).bottom(),
        ];
        // UX-12: sin IureEditor no hay Notas.
        if !self.session.notes_available() {
            items.retain(|it| it.id != "notes");
        }
        // UX-15: sin asistente configurado no hay módulo de IA.
        if !self.session.ai_available() {
            items.retain(|it| it.id != "assistant");
        }
        // S1.5: sin IureDav no hay Archivos.
        if !self.session.files_available() {
            items.retain(|it| it.id != "files");
        }
        // La campana de Iurefficient está en la barra de título (UI-HEADER).
        let w = rail_width(ui.ctx());
        let current = self.session.module.key();
        let mut clicked: Option<String> = None;
        let mut drop_rail: Option<&'static str> = None;
        let tint = self.session.prefs.sidebar_color;
        crate::widgets::side_left(ui, "rail", PaneKind::Rail, w, w..=w, tint, |ui| {
            let full = ui.max_rect();
            if let Some(id) = nav_rail(ui, &items, current) {
                clicked = Some(id.to_string());
            }
            // P.8: soltar correos sobre Calendario, Tareas o Notas.
            let top: Vec<&str> = items.iter().filter(|i| !i.bottom).map(|i| i.id).collect();
            drop_rail = crate::mail_drag::target(ui, &top, full, w - 12.0);
            // Estado sobre el botón de sincronización (el último del pie del riel).
            let side = w - 12.0;
            let center = egui::pos2(full.center().x, full.bottom() - 6.0 - side / 2.0);
            let c = theme::colors(ui);
            match &status {
                SyncStatus::Busy(_) => {
                    let t = ui.input(|i| i.time) as f32;
                    let r = side * 0.36;
                    let a0 = t * 4.0;
                    let pts: Vec<egui::Pos2> = (0..=20)
                        .map(|k| {
                            let a = a0 + (k as f32 / 20.0) * std::f32::consts::PI * 1.4;
                            center + egui::vec2(a.cos(), a.sin()) * r
                        })
                        .collect();
                    ui.painter().add(egui::Shape::line(pts, egui::Stroke::new(2.0, c.accent)));
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
                }
                SyncStatus::Error { .. } => {
                    ui.painter().circle_filled(center + egui::vec2(side * 0.28, -side * 0.28), 4.5, c.danger);
                }
                SyncStatus::Offline(_) => {
                    ui.painter().circle_filled(center + egui::vec2(side * 0.28, -side * 0.28), 4.0, c.warning);
                }
                _ => {}
            }
        });
        if let Some(cmd) = drop_rail {
            let ctx = ui.ctx().clone();
            self.run(&ctx, cmd);
        }
        match clicked.as_deref() {
            Some("settings") => self.open_settings(crate::settings::Section::Accounts, None, None),
            Some("sync") => self.sync_clicked(&ui.ctx().clone()),
            Some(k) => {
                if let Some(m) = Module::from_key(k) {
                    self.session.module = m;
                }
            }
            None => {}
        }
    }

    /// Ventana con el estado de cada cuenta, «Reintentar» y «Volver a iniciar sesión».
    fn sync_window(&mut self, ctx: &Context) {
        if !self.sync_open {
            return;
        }
        let mut open = true;
        let mut retry = false;
        let mut reauth: Option<String> = None;
        let mut configure: Option<String> = None;
        let rows = self.session.accounts_overview();
        egui::Window::new(pick("Sync", "Sincronización"))
            .id(egui::Id::unique("sync-window"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(420.0)
            .show(ctx, |ui| {
                let c = theme::colors(ui);
                for r in &rows {
                    ui.horizontal(|ui| {
                        let (ink, label) = match &r.status {
                            Some(iuredesk_engine::AccountSync::Error { .. }) => {
                                (c.danger, r.status.as_ref().map(|s| s.label()).unwrap_or_default())
                            }
                            Some(iuredesk_engine::AccountSync::Offline(_)) => {
                                (c.warning, r.status.as_ref().map(|s| s.label()).unwrap_or_default())
                            }
                            Some(s) => (c.success, s.label()),
                            None => (c.text_muted, String::new()),
                        };
                        let (dot, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                        ui.painter().circle_filled(dot.center(), 4.0, ink);
                        ui.vertical(|ui| {
                            ui.label(egui::RichText::new(&r.email).strong().color(c.text));
                            if !label.is_empty() {
                                ui.add(egui::Label::new(egui::RichText::new(label).color(c.text_muted)).wrap());
                            }
                        });
                    });
                    ui.horizontal(|ui| {
                        ui.add_space(14.0);
                        if r.needs_signin() && ui.button(pick("Sign in again…", "Volver a iniciar sesión…")).clicked()
                        {
                            reauth = Some(r.id.clone());
                        }
                        if !r.id.is_empty() && ui.link(pick("Account settings…", "Configurar cuenta…")).clicked() {
                            configure = Some(r.id.clone());
                        }
                    });
                    ui.add_space(6.0);
                }
                if iurefficient_ui::primary_button(ui, pick("Retry now", "Reintentar ahora")).clicked() {
                    retry = true;
                }
            });
        if retry {
            self.session.sync_now();
        }
        if let Some(id) = reauth {
            self.sync_open = false;
            self.session.reauth_account(&id);
        }
        if let Some(id) = configure {
            self.sync_open = false;
            self.open_settings(crate::settings::Section::Accounts, Some(id), None);
        }
        if !open {
            self.sync_open = false;
        }
    }

    fn command_items(&self) -> Vec<PaletteItem> {
        let scheme = self.session.scheme();
        let mac = cfg!(target_os = "macos");
        command::COMMANDS
            .iter()
            .map(|c| {
                let other = if iuredesk_engine::lang::spanish() { c.en } else { c.es };
                let mut it = PaletteItem::new(c.id, c.label())
                    .hint(c.group.label())
                    .icon(crate::widgets::icon(c.icon))
                    .keywords(format!("{} {other}", c.keywords))
                    .enabled(self.session.is_enabled(c.id));
                if let Some(k) = command::shortcut(c.id, scheme) {
                    it = it.shortcut(k.label(mac));
                }
                it
            })
            .collect()
    }

    fn open_move_palette(&mut self) {
        let accounts: std::collections::HashSet<iuredesk_model::AccountId> = self
            .session
            .selection()
            .to_vec()
            .into_iter()
            .chain(self.session.focused())
            .filter_map(|id| self.session.envelope(id).map(|e| e.account))
            .collect();
        let mut items = Vec::new();
        for l in self.session.account_labels().to_vec() {
            if !accounts.contains(&l.id) {
                continue;
            }
            for f in self.session.folders_of(l.id) {
                items.push(
                    PaletteItem::new(format!("mail.move:{}", f.id.get()), f.name.clone())
                        .hint(l.email.clone())
                        .icon(crate::mail::folder_icon(f.role)),
                );
            }
        }
        self.palette_items = items;
        self.palette_mode = PaletteMode::MoveTo;
        self.palette.placeholder = Some(pick("Move to folder…", "Mover a la carpeta…").to_string());
        self.palette.open();
    }

    /// F9.6: la paleta con las instancias de Iurefficient (elegir una la hace la principal).
    fn open_instance_palette(&mut self) {
        let list = self.session.iure_instance_list();
        if list.is_empty() {
            self.notice(iuredesk_engine::Notice::info(
                "Sign in to Iurefficient first (Settings → Iurefficient).",
                "Primero inicia sesión en Iurefficient (Ajustes → Iurefficient).",
            ));
            return;
        }
        self.palette_items = list
            .iter()
            .map(|i| {
                let hint = if i.primary {
                    format!("✓ {}", pick("main", "principal"))
                } else {
                    i.status.label().get().to_string()
                };
                PaletteItem::new(format!("iure.switch_instance:{}", i.host), i.label().to_string())
                    .hint(hint)
                    .keywords(format!("{} {}", i.host, i.email))
                    .icon(iurefficient_ui::Icon::Network)
            })
            .collect();
        self.palette_mode = PaletteMode::MoveTo;
        self.palette.placeholder = Some(pick("Switch to instance…", "Cambiar a la instancia…").to_string());
        self.palette.open();
    }

    /// R4.5: la paleta con las etiquetas (✓ las que ya llevan todos los elegidos: elegirla la
    /// quita). Escribir un nombre nuevo ofrece crearla.
    fn open_label_palette(&mut self) {
        let items = self
            .session
            .label_choices()
            .into_iter()
            .map(|(name, on)| {
                let hint = if on { pick("✓ remove", "✓ quitar") } else { "" };
                PaletteItem::new(format!("mail.label:{name}"), name).hint(hint).icon(iurefficient_ui::Icon::Tag)
            })
            .collect();
        self.palette_items = items;
        self.palette_mode = PaletteMode::Label;
        self.palette.placeholder = Some(pick("Label with…", "Etiquetar con…").to_string());
        self.palette.open();
    }

    fn show_palette(&mut self, ctx: &Context) {
        if !self.palette.is_open() {
            if self.palette_mode != PaletteMode::Commands {
                self.palette_mode = PaletteMode::Commands;
                self.palette.placeholder = None;
            }
            return;
        }
        let items = match self.palette_mode {
            PaletteMode::Commands => self.command_items(),
            PaletteMode::MoveTo => self.palette_items.clone(),
            PaletteMode::Label => {
                let mut items = self.palette_items.clone();
                let q: String = self.palette.query().trim().chars().take(120).collect();
                if !q.is_empty() && !items.iter().any(|i| i.label.eq_ignore_ascii_case(&q)) {
                    items.push(
                        PaletteItem::new(
                            format!("mail.label:{q}"),
                            format!("{} «{q}»", pick("New label", "Etiqueta nueva")),
                        )
                        .keywords(q.clone())
                        .icon(iurefficient_ui::Icon::Plus),
                    );
                }
                items
            }
        };
        if let Some(id) = self.palette.show(ctx, &items) {
            self.palette_mode = PaletteMode::Commands;
            self.palette.placeholder = None;
            self.run(ctx, &id);
        }
    }
}

/// `F1`…`F12`: no escriben nada, así que sus atajos no estorban en un campo de texto.
/// UX-26: atajos que solo tienen sentido en el correo (fuera de él no hacen nada).
fn mail_only(cmd: &str) -> bool {
    matches!(cmd, "mail.next" | "mail.prev" | "mail.toggle_select" | "mail.back_to_list" | "mail.spam")
        || cmd.starts_with("mail.select.")
}

fn is_function_key(key: &str) -> bool {
    key.strip_prefix('F').is_some_and(|n| !n.is_empty() && n.len() <= 2 && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Cambia el idioma del ui-kit y del motor a la vez.
pub fn set_language(l: lang::Lang) {
    lang::set_lang(l);
    iuredesk_engine::lang::set_lang(if l == lang::Lang::En {
        iuredesk_engine::lang::Lang::En
    } else {
        iuredesk_engine::lang::Lang::Es
    });
}

/// La combinación como atajo de egui (solo si lleva modificadores: los de una tecla no se
/// muestran ni se consumen en un campo).
pub(crate) fn keyboard_shortcut(c: &Chord) -> Option<egui::KeyboardShortcut> {
    if !c.has_modifier() {
        return None;
    }
    let name = match c.key.strip_prefix("Num") {
        Some(d) if d.len() == 1 => format!("Digit{d}"),
        _ => c.key.to_string(),
    };
    let key = Key::from_name(&name)?;
    let mut m = Modifiers::NONE;
    if c.command || (c.ctrl && !cfg!(target_os = "macos")) {
        m |= Modifiers::COMMAND;
    }
    if c.ctrl && cfg!(target_os = "macos") {
        m |= Modifiers::CTRL;
    }
    if c.shift {
        m |= Modifiers::SHIFT;
    }
    if c.alt {
        m |= Modifiers::ALT;
    }
    Some(egui::KeyboardShortcut::new(m, key))
}

/// ¿La tecla y los modificadores son exactamente la combinación?
pub(crate) fn chord_matches(c: &Chord, key: Key, m: Modifiers) -> bool {
    // Los dígitos se nombran «Num1» en el motor; egui los reconoce como «Digit1».
    let name = match c.key.strip_prefix("Num") {
        Some(d) if d.len() == 1 => format!("Digit{d}"),
        _ => c.key.to_string(),
    };
    let Some(want) = Key::from_name(&name) else { return false };
    if want != key {
        return false;
    }
    let ctrl_ok = if cfg!(target_os = "macos") { m.ctrl == c.ctrl } else { true };
    m.command == (c.command || c.ctrl) && m.shift == c.shift && m.alt == c.alt && ctrl_ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chords_match_exactly() {
        assert!(chord_matches(&Chord::cmd("R"), Key::R, Modifiers::COMMAND));
        assert!(!chord_matches(&Chord::cmd("R"), Key::R, Modifiers::COMMAND | Modifiers::SHIFT));
        assert!(chord_matches(&Chord::cmd_shift("R"), Key::R, Modifiers::COMMAND | Modifiers::SHIFT));
        assert!(chord_matches(&Chord::key("E"), Key::E, Modifiers::NONE));
        assert!(!chord_matches(&Chord::key("E"), Key::E, Modifiers::COMMAND));
        assert!(chord_matches(&Chord::cmd("Num1"), Key::Num1, Modifiers::COMMAND));
    }
}
