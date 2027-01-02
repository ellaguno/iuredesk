//! `Session`: el estado de la aplicación sin egui (módulo actual, carpeta, selección, búsqueda,
//! preferencias, deshacer) sobre el almacén local. La UI lee de aquí y despacha comandos por id.
//!
//! Las mutaciones (archivar, eliminar, mover, banderas) se aplican **primero** al almacén y se
//! encolan en la cola de operaciones (offline-first, PLAN.md §4); cada una deja una entrada de
//! deshacer con su inversa. Deshacer cancela la operación si aún no salió de la máquina o encola
//! la inversa si ya se replicó.

mod accounts;
mod assist_glue;
mod cal;
mod cli_send;
mod contacts;
mod directory;
mod folders;
mod history;
mod images;
mod invites;
mod iure;
mod keys;
mod live;
mod mail_notes;
mod mail_to;
mod mailops;
mod notes;
mod notes_files;
mod opened;
mod outbox;
mod people;
mod pim;
mod quick;
mod recipients;
mod rules_glue;
mod shared;
mod smart;
mod tasks;
mod today;
mod voice_glue;
mod wizard;
mod wks;

pub use accounts::{ConnectionTest, kind_label, servers_editable, validate_account};
pub use cal::{CalState, MAX_SIDE_BY_SIDE, PimBackend, occurrence_start};
pub use cli_send::{MAX_CLI_ATTACHMENTS, SendRequest};
pub use contacts::{contact_display_name, contact_is_empty};
pub use history::{ContactHistory, HISTORY_MESSAGES, HistoryMessage};
pub use invites::{InviteDelivery, InviteSummary};
pub use iure::DocState;
pub use iure::{
    CommitmentsState, IURE_CALENDAR_PATH, IURE_TASKS_PATH, IureInstance, IurePanel, IureSetup, KbPick, KbState,
    LeadSuggestions, LoginState,
};
pub use iuredesk_pim_sync::CalendarCaps;
pub use live::{AccountSync, SyncStatus};
pub use mail_notes::{MailNote, MailNotesFolder, is_notes_folder, mail_note_text};
pub use mail_to::MAX_MAIL_TO;
pub use mailops::AccountRow;
pub use notes::{note_matches, note_title};
pub use notes_files::NoteSaved;
pub use opened::FileOpened;
pub use outbox::OfflineTransport;
pub(crate) use rules_glue::FOCUS_KEY;
pub use rules_glue::{IureBadge, IureKind, RulePlace, SieveRow};
pub use shared::{SharedMailboxAdd, SharedMailboxFailure, can_open_shared};
pub use smart::{MAX_SMART, MAX_SMART_NAME, MAX_SMART_QUERY, SmartFolder};
pub use tasks::{TaskCaps, TaskSource};
pub use today::{folder_from_key, folder_key};
pub use voice_glue::VoiceReply;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use chrono::{DateTime, Duration, NaiveDate, Utc};
use iuredesk_accounts::{AccountStore, SecretPurpose, SecretStore};
use iuredesk_model::account::{Account, AuthMethod, OAuthProvider};
use iuredesk_model::{
    AccountId, Calendar, Contact, Event as CalEvent, Flags, Folder, FolderId, FolderRole, MessageEnvelope, MessageId,
    Note, Task, TaskId, TaskList, TaskStatus,
};
use iuredesk_store::{AccountLabel, FolderCount, Store};

use crate::background::{Background, Done, JobId, JobOutput, Waker};
use crate::body::MessageBody;
use crate::calendar::Occurrence;
use crate::command;
use crate::compose::ComposeDraft;
use crate::context::ContextCard;
use crate::lang::Text;
use crate::onboarding::{Flow, Wizard, WizardStep};
use crate::prefs::{DensityPref, Prefs, ShortcutScheme, ThemePref};
use crate::time::Zone;
use crate::{EngineError, Result};
use iuredesk_compose::{OutboxId, SignatureBook, Transport};

/// Sobres en caché antes de vaciarla.
const ENVELOPE_CACHE: usize = 8_192;
/// Cuerpos en caché.
const BODY_CACHE: usize = 64;
/// Entradas de deshacer que se conservan.
const UNDO_DEPTH: usize = 50;
/// Mensajes que una sola acción puede tocar.
const MAX_BATCH: usize = 10_000;

/// Módulo del riel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Module {
    /// «Mi día» (F6.1): el resumen del día.
    Today,
    #[default]
    Mail,
    Calendar,
    Contacts,
    Notes,
    Tasks,
    Assistant,
    /// S1.5: archivos de las unidades de IureDav (solo con IureDav).
    Files,
}

impl Module {
    pub const ALL: [Module; 8] = [
        Module::Today,
        Module::Mail,
        Module::Calendar,
        Module::Contacts,
        Module::Notes,
        Module::Tasks,
        Module::Assistant,
        Module::Files,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Module::Today => "today",
            Module::Mail => "mail",
            Module::Calendar => "calendar",
            Module::Contacts => "contacts",
            Module::Notes => "notes",
            Module::Tasks => "tasks",
            Module::Assistant => "assistant",
            Module::Files => "files",
        }
    }

    pub fn from_key(s: &str) -> Option<Module> {
        Module::ALL.into_iter().find(|m| m.key() == s)
    }

    pub fn label(self) -> &'static str {
        match self {
            Module::Today => crate::lang::pick("Today", "Hoy"),
            Module::Mail => crate::lang::pick("Mail", "Correo"),
            Module::Calendar => crate::lang::pick("Calendar", "Calendario"),
            Module::Contacts => crate::lang::pick("Contacts", "Contactos"),
            Module::Notes => crate::lang::pick("Notes", "Notas"),
            Module::Tasks => crate::lang::pick("Tasks", "Tareas"),
            Module::Assistant => crate::lang::pick("Assistant", "Asistente"),
            Module::Files => crate::lang::pick("Files", "Archivos"),
        }
    }
}

/// Qué muestra la lista de mensajes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FolderSel {
    /// Favoritos: la carpeta de ese papel en todas las cuentas (bandeja unificada…).
    Unified(FolderRole),
    /// Marcados para seguimiento, en todas las cuentas.
    Flagged,
    /// Una carpeta concreta.
    Folder(FolderId),
    /// Bandeja de salida (lo que espera para enviarse).
    Outbox,
    /// P.7: carpeta inteligente (búsqueda guardada), por su id.
    Smart(u32),
}

impl Default for FolderSel {
    fn default() -> Self {
        FolderSel::Unified(FolderRole::Inbox)
    }
}

/// Una fila de la lista: el mensaje que la representa y cuántos tiene su conversación.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListRow {
    pub id: MessageId,
    pub count: u32,
}

/// Tipo de aviso.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum NoticeKind {
    #[default]
    Info,
    Success,
    Error,
}

/// Aviso para el usuario (la UI lo muestra como notificación pasajera).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Notice {
    pub kind: NoticeKind,
    pub text: Text,
    /// Ofrece «Deshacer».
    pub undo: bool,
    /// Segundos a la vista (`None` = lo de siempre).
    pub secs: Option<u32>,
}

impl Notice {
    pub fn info(en: impl Into<String>, es: impl Into<String>) -> Notice {
        Notice { kind: NoticeKind::Info, text: Text::new(en, es), undo: false, secs: None }
    }
    pub fn success(en: impl Into<String>, es: impl Into<String>) -> Notice {
        Notice { kind: NoticeKind::Success, text: Text::new(en, es), undo: false, secs: None }
    }
    pub fn error(text: Text) -> Notice {
        Notice { kind: NoticeKind::Error, text, undo: false, secs: None }
    }
}

/// Lo que la UI debe hacer tras un comando.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Nada más (la vista se actualiza sola).
    Done,
    /// Mostrar un aviso.
    Notice(Notice),
    /// Abrir el redactor.
    Compose(Box<ComposeDraft>),
    /// Elegir la carpeta destino de «Mover» (la UI abre la paleta con `mail.move:<id>`).
    PickFolder,
    /// Abrir la paleta de comandos.
    OpenPalette,
    /// Abrir el asistente de alta.
    AddAccount,
    /// Llevar el foco al campo de búsqueda.
    FocusSearch,
    /// Cambió el tema o la densidad: volver a aplicar el estilo.
    Restyle,
    /// Comando del asistente, la suite o la importación (`ai.*`, `suite.*`, `app.import`): lo
    /// atiende la UI con sus ventanas.
    Assist(String),
    /// Abrir el editor de eventos con este formulario.
    EditEvent(Box<crate::calendar::draft::EventDraft>),
    /// Pedir confirmación: si el usuario dice que sí, ejecutar `command`.
    Confirm {
        text: Text,
        /// Texto del botón que confirma («Eliminar 3»).
        yes: Text,
        command: String,
    },
    /// Reglas, posponer, seguimiento, baja de listas (F5.3): lo atiende la UI con sus menús y
    /// ventanas (`rules`, `vacation`, `snooze`, `followup`, `rule_from_message`, `unsubscribe`,
    /// `open_url:<url>`).
    Rules(String),
    /// UX-3: cambio de la vista que solo la UI sabe hacer (`mail.open_window`,
    /// `view.reading_focus`, `view.context_panel`).
    View(String),
}

/// Resultados de trabajos de fondo que interpreta la sesión.
pub enum EngineJob {
    Rows {
        generation: u64,
        rows: Vec<ListRow>,
    },
    Search {
        generation: u64,
        result: std::result::Result<Vec<MessageEnvelope>, Text>,
    },
    Body {
        id: MessageId,
        body: MessageBody,
    },
    Discovery(std::result::Result<Box<iuredesk_autoconfig::Discovery>, Text>),
    /// Prueba de conexión (y secreto ya guardado) de la cuenta en curso.
    Probe(std::result::Result<(), Text>),
    /// Resultados de la libreta global para un texto (F8.4).
    Directory {
        query: String,
        result: Vec<iuredesk_model::Mailbox>,
    },
    /// Índice de personas por uso, leído del almacén (UX-39).
    Recipients(Arc<recipients::RecipientIndex>),
    /// Correos entre el usuario y un contacto (historial de su ficha).
    /// P.7: no leídos de una carpeta inteligente.
    SmartCount {
        id: u32,
        generation: u64,
        count: u64,
    },
    ContactHistory {
        contact: iuredesk_model::ContactId,
        addrs: Vec<String>,
        found: Arc<Vec<history::HistoryMessage>>,
    },
    /// Exchange de la organización por Autodiscover (F8.3): la cuenta con el servidor que
    /// funcionó, o el fallo y si conviene pasar a «Configurar manualmente».
    ExchangeProbe(std::result::Result<Box<Account>, (Text, bool)>),
    OAuth(std::result::Result<(), crate::onboarding::OAuthFailure>),
    /// «Probar conexión» de «Configurar manualmente»: cada servidor por separado y, si los dos
    /// funcionan, el guardado de la contraseña.
    ManualProbe {
        incoming: std::result::Result<(), Text>,
        outgoing: std::result::Result<(), Text>,
        saved: std::result::Result<(), Text>,
    },
    /// «Probar conexión» del editor de cuentas.
    AccountTest(std::result::Result<(), Text>),
    /// Resumen de «Mi día» (F6.1).
    Day(Box<crate::today::DaySummary>),
    /// Comprobación de acceso a un buzón compartido (F8.1).
    SharedMailbox(std::result::Result<(), shared::SharedMailboxFailure>),
    /// «Publicar en WKD» (F5.4): la dirección del servicio de publicación del dominio.
    WksSubmit {
        account: AccountId,
        identity: iuredesk_model::account::Identity,
        found: wks::WksFound,
    },
    Failed(Text),
}

/// Eventos para la UI tras [`Session::poll`].
pub enum Event {
    Notice(Notice),
    /// Correo nuevo (aviso y notificación del escritorio).
    NewMail {
        summary: Text,
        /// Hasta tres «Remitente — Asunto».
        detail: String,
        /// Cuenta que lo recibió.
        account: String,
        /// R1.2: `iuredesk://message/…` del mensaje si es uno solo (clic en la notificación).
        link: Option<String>,
    },
    /// Abrir el redactor con este borrador (p. ej. «Responder vía la dirección de la
    /// oportunidad», que primero consulta la instancia).
    Compose(Box<ComposeDraft>),
    /// Resultado de un trabajo encolado por la UI.
    Custom {
        id: JobId,
        value: Box<dyn std::any::Any + Send>,
    },
}

/// Recursos remotos descargados por [`Session::fetch_remote`].
#[derive(Debug, Clone, Default)]
pub struct Fetched {
    pub tag: u64,
    pub items: Vec<(String, Vec<u8>)>,
    /// UX-5: imágenes de rastreo que no se pidieron o se descartaron.
    pub blocked: usize,
}

/// Paso inverso de una acción.
#[derive(Clone, Debug)]
enum Inverse {
    Flags {
        id: MessageId,
        account: AccountId,
        flags: Flags,
    },
    /// Volver a `folder`, donde el mensaje tenía el id remoto `remote`.
    Move {
        id: MessageId,
        account: AccountId,
        folder: FolderId,
        remote: Option<String>,
    },
    Task(Box<Task>),
    /// Sacar el mensaje de la bandeja de salida.
    Send(OutboxId),
    /// Edición de calendario.
    Calendar(Box<cal::CalUndo>),
    /// Contactos borrados.
    Contacts(Vec<contacts::ContactSnap>),
    /// Contactos agregados desde un `.vcf` o el editor (se borran) (R1.2, UX-10).
    ContactsAdded(Vec<iuredesk_model::ContactId>),
    /// Contacto editado: vuelve a como estaba (UX-10).
    ContactEdit(Box<iuredesk_model::Contact>),
    /// Reglas, posponer, seguimientos (F5.3).
    Rules(Box<rules_glue::RulesUndo>),
    /// Notas (F7.1).
    Note(Box<notes::NoteUndo>),
    /// P.7: carpetas inteligentes (vuelve la lista anterior).
    Smart(Box<smart::SmartUndo>),
    /// Tarea agregada (se borra) o borrada (vuelve) (F7.1).
    TaskAdded(TaskId),
    TaskDeleted(Box<Task>),
}

#[derive(Clone, Debug)]
struct UndoEntry {
    text: Text,
    steps: Vec<(Inverse, Option<u64>)>,
}

/// Configuración de una sesión.
pub struct SessionConfig {
    pub store: Arc<Store>,
    /// Lista de cuentas (`accounts.json`); `None` en el buzón de ejemplo y en pruebas.
    pub accounts: Option<AccountStore>,
    pub secrets: Arc<dyn SecretStore>,
    /// Dónde se guardan las preferencias; `None` = no se guardan.
    pub prefs_path: Option<PathBuf>,
    /// «Ahora» fijo (capturas y pruebas deterministas).
    pub now: Option<DateTime<Utc>>,
    pub zone: Zone,
    /// Es el buzón de ejemplo (`--sample`).
    pub sample: bool,
    /// Sincronizar las cuentas con sus servidores (`None` = sin red: buzón de ejemplo y pruebas).
    pub sync: Option<iuredesk_sync::SyncOptions>,
    /// Transporte para todas las cuentas en lugar de SMTP (buzón de ejemplo y pruebas).
    pub transport: Option<Arc<dyn Transport>>,
}

impl SessionConfig {
    /// Sesión sin red sobre un almacén (pruebas y capturas): sin cuentas, sin preferencias en
    /// disco, zona UTC.
    pub fn offline(store: Arc<Store>) -> SessionConfig {
        SessionConfig {
            store,
            accounts: None,
            secrets: Arc::new(iuredesk_accounts::MemoryStore::default()),
            prefs_path: None,
            now: None,
            zone: Zone::utc(),
            sample: false,
            sync: None,
            transport: None,
        }
    }
}

/// La sesión.
pub struct Session {
    store: Arc<Store>,
    account_store: Option<AccountStore>,
    secrets: Arc<dyn SecretStore>,
    accounts: Vec<Account>,
    labels: Vec<AccountLabel>,
    folders: Vec<Folder>,
    counts: HashMap<FolderId, FolderCount>,
    pub prefs: Prefs,
    prefs_path: Option<PathBuf>,
    pub module: Module,
    folder: FolderSel,
    rows: Arc<Vec<ListRow>>,
    generation: u64,
    rows_job: Option<JobId>,
    loading: bool,
    /// Llegaron datos nuevos mientras se calculaban las filas: recalcular al terminar.
    rows_rerun: bool,
    /// El recálculo en curso es un refresco de la misma vista: se conservan las filas agrupadas
    /// hasta que lleguen las nuevas (sin parpadeo a mensajes sueltos).
    keep_rows: bool,
    envelopes: HashMap<MessageId, MessageEnvelope>,
    bodies: HashMap<MessageId, MessageBody>,
    body_jobs: HashSet<MessageId>,
    selection: Vec<MessageId>,
    focused: Option<MessageId>,
    focus_request: Option<MessageId>,
    /// UX-24: filas que la UI debe marcar (seleccionar los correos de una persona).
    select_request: Option<Vec<MessageId>>,
    /// UX-26: la petición de foco viene de `j`/`k` (con filas marcadas solo mueve el cursor).
    step_request: bool,
    /// UX-26: abierto cuando se dio el último paso y la fila a la que se llegó.
    step_cursor: Option<(Option<MessageId>, MessageId)>,
    search: String,
    undo: Vec<UndoEntry>,
    now: Option<DateTime<Utc>>,
    zone: Zone,
    sample: bool,
    bg: Background,
    pub wizard: Option<Wizard>,
    /// «Agregar buzón compartido» en curso o con su último fallo (F8.1).
    pub shared_add: Option<shared::SharedMailboxAdd>,
    contacts_cache: Option<Vec<Contact>>,
    /// UX-28: dirección (minúsculas) → foto del contacto; se rehace con `contacts_cache`.
    photo_index: HashMap<String, iuredesk_model::BlobHash>,
    /// P.11: grupos de duplicados (se borra cuando cambian los contactos).
    dup_cache: Option<Vec<crate::contacts_dedup::DupGroup>>,
    /// Contactos seleccionados en la lista.
    contact_selection: Vec<iuredesk_model::ContactId>,
    /// Nota enfocada (F7.1).
    note_focus: Option<iuredesk_model::NoteId>,
    /// UX-12: las notas se escriben en IureEditor; sin él, Notas no aparece (lo fija la UI).
    notes_available: bool,
    /// S1.5: hay IureDav (unidades de archivos); sin él, Archivos no aparece (lo fija la UI).
    files_available: bool,
    /// UX-15: hay un asistente configurado (Iurefficient con sesión u otro proveedor); sin él,
    /// `nav.assistant` y `ai.*` quedan apagados y la IA no se muestra (lo fija la UI).
    ai_available: bool,
    /// UX-6: carpeta de notas en Markdown.
    notes_fs: notes_files::NotesFs,
    /// Última «Probar conexión» del editor de cuentas (id de la cuenta y estado).
    connection_test: Option<(String, accounts::ConnectionTest)>,
    calendars: Vec<Calendar>,
    events_cache: Option<((DateTime<Utc>, DateTime<Utc>), Vec<Occurrence>)>,
    data_gen: u64,
    /// UX-5: caché de imágenes remotas (se crea al primer uso).
    image_cache: Option<Arc<crate::remote_images::ImageCache>>,
    /// `Account::id` → id local.
    account_ids: HashMap<String, AccountId>,
    live: live::Live,
    sync_options: Option<iuredesk_sync::SyncOptions>,
    sender: Option<outbox::Sender>,
    transport_override: Option<Arc<dyn Transport>>,
    signatures: SignatureBook,
    /// Mensaje que se marcará como leído cuando pase el retraso.
    pending_read: Option<(MessageId, Instant)>,
    /// Avisos para la UI que no salen de un comando.
    notices: Vec<Notice>,
    pim: pim::Pim,
    /// Libreta global de la organización (F8.4).
    directory: directory::Directory,
    /// Índice de personas por uso para las sugerencias de destinatarios (UX-39).
    recipients: recipients::Recipients,
    histories: history::Histories,
    smart_counts: smart::SmartCounts,
    /// Último error de calendario/contactos avisado (no se repite en cada pasada).
    pim_last_error: Option<Text>,
    /// Iurefficient (F3.1).
    iure: iure::Iure,
    /// Calendario: día de referencia, invitaciones, disponibilidad, recordatorios.
    pub cal: cal::CalState,
    /// «Mi día» (F6.1).
    day: today::DayState,
    /// Reglas, posponer, seguimientos, Enfocados/Otros (F5.3).
    rules: rules_glue::RulesState,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session").field("module", &self.module).field("folder", &self.folder).finish_non_exhaustive()
    }
}

fn store_err(e: iuredesk_store::StoreError) -> EngineError {
    EngineError::Store(e.to_string())
}

impl Session {
    /// Abre la sesión. Si hay un archivo de preferencias, se cargan.
    pub fn new(cfg: SessionConfig) -> Result<Session> {
        let prefs = cfg.prefs_path.as_deref().map(Prefs::load).unwrap_or_default();
        // F5.4: claves OpenPGP / S/MIME junto a las preferencias.
        let crypto_dir = cfg.prefs_path.as_deref().and_then(|p| p.parent()).map(|d| d.join("crypto"));
        crate::security::init(crypto_dir.as_deref(), Arc::clone(&cfg.secrets));
        let bg = Background::new()?;
        let mut s = Session {
            store: cfg.store,
            account_store: cfg.accounts,
            secrets: cfg.secrets,
            accounts: Vec::new(),
            labels: Vec::new(),
            folders: Vec::new(),
            counts: HashMap::new(),
            prefs,
            prefs_path: cfg.prefs_path,
            module: Module::Mail,
            folder: FolderSel::default(),
            rows: Arc::new(Vec::new()),
            generation: 0,
            rows_job: None,
            loading: false,
            rows_rerun: false,
            keep_rows: false,
            envelopes: HashMap::new(),
            bodies: HashMap::new(),
            body_jobs: HashSet::new(),
            selection: Vec::new(),
            focused: None,
            focus_request: None,
            select_request: None,
            step_request: false,
            step_cursor: None,
            search: String::new(),
            undo: Vec::new(),
            now: cfg.now,
            zone: cfg.zone,
            sample: cfg.sample,
            bg,
            wizard: None,
            shared_add: None,
            contacts_cache: None,
            photo_index: HashMap::new(),
            dup_cache: None,
            contact_selection: Vec::new(),
            note_focus: None,
            notes_available: true,
            files_available: false,
            ai_available: true,
            notes_fs: notes_files::NotesFs::default(),
            connection_test: None,
            calendars: Vec::new(),
            events_cache: None,
            data_gen: 0,
            image_cache: None,
            account_ids: HashMap::new(),
            live: live::Live::default(),
            sync_options: cfg.sync,
            sender: None,
            transport_override: cfg.transport,
            signatures: SignatureBook::default(),
            pending_read: None,
            notices: Vec::new(),
            pim: pim::Pim::default(),
            directory: directory::Directory::default(),
            recipients: recipients::Recipients::default(),
            histories: history::Histories::default(),
            smart_counts: smart::SmartCounts::default(),
            pim_last_error: None,
            iure: iure::Iure::default(),
            cal: cal::CalState::default(),
            day: today::DayState::default(),
            rules: rules_glue::RulesState::default(),
        };
        s.signatures = SignatureBook::load(&s.store).unwrap_or_default();
        s.reload_accounts()?;
        s.rebuild_rows();
        s.start_outbox();
        s.restart_sync();
        s.start_notes_fs();
        if s.sample {
            s.iure_start(IureSetup::Sample);
        } else if s.sync_options.is_some() {
            // App real: usar la sesión compartida de la suite (cuenta activa + llavero de
            // iurefficient-connect, la que deja iureapps o cualquier app). Antes solo se conectaba
            // al iniciar sesión a mano, y al reabrir IureDesk parecía desconectado.
            s.iure_start(IureSetup::System);
        }
        Ok(s)
    }

    /// Fija la función que pide un cuadro a la UI cuando termina un trabajo de fondo.
    pub fn set_waker(&self, waker: Waker) {
        self.bg.set_waker(waker);
    }

    /// El almacén.
    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }

    /// Ahora (fijo en capturas y pruebas).
    pub fn now(&self) -> DateTime<Utc> {
        self.now.unwrap_or_else(Utc::now)
    }

    /// Zona de la vista.
    pub fn zone(&self) -> Zone {
        self.zone
    }

    /// Hoy, en la zona de la vista.
    pub fn today(&self) -> NaiveDate {
        self.zone.local(self.now()).date()
    }

    /// Es el buzón de ejemplo.
    pub fn is_sample(&self) -> bool {
        self.sample
    }

    /// P.9: pide cifrar (o dejar de cifrar) los datos de este equipo. Se aplica al volver a abrir
    /// IureDesk (la conversión necesita el almacén cerrado; ver [`crate::store_open`]).
    pub fn set_encrypt_store(&mut self, on: bool) -> Notice {
        if self.sample {
            return Notice::info("The sample mailbox is never encrypted.", "El buzón de ejemplo nunca se cifra.");
        }
        self.prefs.encrypt_store = on;
        self.save_prefs();
        match (on, self.store.is_encrypted()) {
            (true, false) => Notice::info(
                "Your local data will be encrypted the next time you open IureDesk.",
                "Tus datos locales se cifrarán la próxima vez que abras IureDesk.",
            ),
            (false, true) => Notice::info(
                "Your local data will be decrypted the next time you open IureDesk.",
                "Tus datos locales se descifrarán la próxima vez que abras IureDesk.",
            ),
            (true, true) => {
                Notice::info("Your local data is already encrypted.", "Tus datos locales ya están cifrados.")
            }
            (false, false) => Notice::info("Your local data is not encrypted.", "Tus datos locales no están cifrados."),
        }
    }

    /// No hay ninguna cuenta: la UI muestra la bienvenida.
    pub fn needs_onboarding(&self) -> bool {
        self.labels.is_empty() && self.accounts.is_empty()
    }

    /// Vuelve a leer cuentas y carpetas.
    pub fn reload_accounts(&mut self) -> Result<()> {
        self.accounts = match &self.account_store {
            Some(a) => a.load().unwrap_or_default(),
            None => Vec::new(),
        };
        self.account_ids.clear();
        for i in 0..self.accounts.len() {
            if let Some(a) = self.accounts.get(i).cloned()
                && let Some(aid) = self.local_account_id(&a)
            {
                self.account_ids.insert(a.id.clone(), aid);
            }
        }
        self.labels = self.store.account_labels().map_err(store_err)?;
        self.folders = self.store.all_folders().map_err(store_err)?;
        self.calendars = self.store.calendars().map_err(store_err)?;
        self.counts.clear();
        self.data_gen = self.data_gen.wrapping_add(1);
        Ok(())
    }

    /// Id local de una cuenta: el ya asociado; el que reservó el asistente de alta en versiones
    /// anteriores (`acct<N>` con la misma dirección); o uno nuevo.
    fn local_account_id(&self, a: &Account) -> Option<AccountId> {
        if let Some(aid) = iuredesk_sync::state::lookup_account(&self.store, &a.id) {
            return Some(aid);
        }
        let reserved =
            a.id.strip_prefix("acct")
                .and_then(|r| r.split('-').next())
                .and_then(|n| n.parse::<u64>().ok())
                .map(AccountId);
        let labels = self.store.account_labels().unwrap_or_default();
        if let Some(aid) = reserved
            && labels.iter().any(|l| l.id == aid && l.email.eq_ignore_ascii_case(&a.email))
        {
            let _ = iuredesk_sync::state::bind_account(&self.store, &a.id, aid);
            return Some(aid);
        }
        iuredesk_sync::state::account_id(&self.store, a).ok()
    }

    /// Cuentas para la barra lateral.
    pub fn account_labels(&self) -> &[AccountLabel] {
        &self.labels
    }

    /// Carpetas de una cuenta (bandeja primero).
    pub fn folders_of(&self, account: AccountId) -> Vec<&Folder> {
        let mut v: Vec<&Folder> = self.folders.iter().filter(|f| f.account == account).collect();
        v.sort_by(|a, b| role_rank(a.role).cmp(&role_rank(b.role)).then_with(|| a.name.cmp(&b.name)));
        v
    }

    /// Una carpeta.
    pub fn folder(&self, id: FolderId) -> Option<&Folder> {
        self.folders.iter().find(|f| f.id == id)
    }

    fn role_folder(&self, account: AccountId, role: FolderRole) -> Option<FolderId> {
        self.folders.iter().find(|f| f.account == account && f.role == role).map(|f| f.id)
    }

    /// Recuento (total, no leídos) de una carpeta, con caché.
    pub fn count(&mut self, f: FolderId) -> FolderCount {
        if let Some(c) = self.counts.get(&f) {
            return *c;
        }
        let c = self.store.count(f).unwrap_or_default();
        self.counts.insert(f, c);
        c
    }

    /// UX-17: ¿la cuenta se ve (ojo abierto)?
    pub fn account_visible(&self, a: AccountId) -> bool {
        !self.prefs.hidden_accounts.contains(&a.0)
    }

    /// UX-28: colores para distinguir las cuentas (claros y oscuros los leen bien).
    pub const ACCOUNT_PALETTE: [u32; 8] =
        [0x3B82F6, 0x10B981, 0xF59E0B, 0xEF4444, 0x8B5CF6, 0xEC4899, 0x14B8A6, 0xF97316];

    /// UX-28: color de la cuenta (`0xRRGGBB`): el elegido o el de la paleta según su orden.
    pub fn account_color(&self, a: AccountId) -> u32 {
        if let Some(c) = self.prefs.account_colors.get(&a.0) {
            return c & 0xFF_FFFF;
        }
        let i = self.labels.iter().position(|l| l.id == a).unwrap_or(0);
        Self::ACCOUNT_PALETTE.get(i % Self::ACCOUNT_PALETTE.len()).copied().unwrap_or(0x3B82F6)
    }

    /// UX-28: elige el color de una cuenta (`None` = el de la paleta).
    pub fn set_account_color(&mut self, a: AccountId, color: Option<u32>) {
        match color {
            Some(c) => {
                self.prefs.account_colors.insert(a.0, c & 0xFF_FFFF);
            }
            None => {
                self.prefs.account_colors.remove(&a.0);
            }
        }
        self.save_prefs();
    }

    /// UX-28: ¿la vista actual mezcla correos de varias cuentas (y conviene el color de cada una)?
    pub fn view_mixes_accounts(&self) -> bool {
        let visible = self.labels.iter().filter(|l| self.account_visible(l.id)).count();
        visible > 1 && (!matches!(self.folder, FolderSel::Folder(_)) || !self.search.is_empty())
    }

    /// UX-17: abre o cierra el ojo de una cuenta. Si la carpeta abierta era suya, se vuelve a la
    /// bandeja de todas las cuentas.
    pub fn toggle_account_visible(&mut self, a: AccountId) {
        if self.account_visible(a) {
            self.prefs.hidden_accounts.push(a.0);
            if let FolderSel::Folder(f) = self.folder
                && self.folder(f).is_some_and(|f| f.account == a)
            {
                self.folder = FolderSel::Unified(FolderRole::Inbox);
            }
        } else {
            self.prefs.hidden_accounts.retain(|x| *x != a.0);
        }
        self.save_prefs();
        self.rebuild_rows();
    }

    /// No leídos de un favorito (las cuentas que se ven).
    pub fn unified_unread(&mut self, role: FolderRole) -> u64 {
        let hidden = self.prefs.hidden_accounts.clone();
        let ids: Vec<FolderId> =
            self.folders.iter().filter(|f| f.role == role && !hidden.contains(&f.account.0)).map(|f| f.id).collect();
        ids.into_iter().map(|f| self.count(f).unread).sum()
    }

    /// Mis direcciones (para no incluirme al responder).
    pub fn my_addresses(&self) -> Vec<String> {
        let mut v: Vec<String> = self.labels.iter().map(|l| l.email.clone()).collect();
        v.extend(self.accounts.iter().map(|a| a.email.clone()));
        v
    }

    // ------------------------------------------------------------------ lista

    /// Lo que muestra la lista.
    pub fn folder_sel(&self) -> FolderSel {
        self.folder
    }

    /// Cambia de carpeta (limpia la búsqueda y la selección).
    pub fn select_folder(&mut self, f: FolderSel) {
        if self.folder != f || !self.search.is_empty() {
            self.folder = f;
            self.search.clear();
            self.selection.clear();
            self.focused = None;
            self.rebuild_rows();
        }
        self.module = Module::Mail;
    }

    /// Nombre de lo que muestra la lista («Entrada», «Destacados», «Clientes»).
    pub fn folder_title(&self) -> String {
        if !self.search.trim().is_empty() {
            return crate::lang::pick("Search results", "Resultados de la búsqueda").to_string();
        }
        match self.folder {
            FolderSel::Unified(r) => role_label(r).to_string(),
            FolderSel::Flagged => crate::lang::pick("Flagged", "Marcados").to_string(),
            FolderSel::Folder(id) => self.folder(id).map(|f| f.name.clone()).unwrap_or_default(),
            FolderSel::Outbox => crate::lang::pick("Outbox", "Bandeja de salida").to_string(),
            FolderSel::Smart(id) => self.smart_folder(id).map(|s| s.name.clone()).unwrap_or_default(),
        }
    }

    /// Filas de la lista.
    pub fn rows(&self) -> &[ListRow] {
        &self.rows
    }

    /// Filas compartidas (la UI las guarda sin copiar mientras pinta la lista).
    pub fn rows_shared(&self) -> Arc<Vec<ListRow>> {
        Arc::clone(&self.rows)
    }

    /// Cambia cada vez que se recalculan las filas (clave de caché para la UI).
    pub fn list_generation(&self) -> u64 {
        self.generation
    }

    /// Se está calculando la lista (búsqueda o conversaciones).
    pub fn is_loading(&self) -> bool {
        self.loading
    }

    /// Carpetas que forman la vista actual.
    fn view_folders(&self) -> Vec<FolderId> {
        match self.folder {
            FolderSel::Unified(role) => self
                .folders
                .iter()
                .filter(|f| f.role == role && self.account_visible(f.account))
                .map(|f| f.id)
                .collect(),
            FolderSel::Folder(id) => vec![id],
            FolderSel::Flagged => {
                self.folders.iter().filter(|f| self.account_visible(f.account)).map(|f| f.id).collect()
            }
            FolderSel::Outbox => Vec::new(),
            FolderSel::Smart(_) => {
                self.folders.iter().filter(|f| self.account_visible(f.account)).map(|f| f.id).collect()
            }
        }
    }

    /// Recalcula las filas: al instante en plano; conversaciones y búsquedas en segundo plano.
    pub fn rebuild_rows(&mut self) {
        self.rows_rerun = false;
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.counts.clear();
        let query = self.search.trim().to_string();
        if !query.is_empty() {
            let store = Arc::clone(&self.store);
            let scope = self.search_scope();
            self.loading = true;
            self.rows_job = Some(self.bg.spawn_blocking(move || {
                let q = format!("{scope}{query}");
                let result = store
                    .search(&q, 1_000)
                    .map_err(|e| Text::new(format!("Search failed: {e}"), format!("La búsqueda falló: {e}")));
                JobOutput::Engine(EngineJob::Search { generation, result })
            }));
            return;
        }
        // P.7: una carpeta inteligente es su búsqueda (sin búsqueda guardada, nada).
        let fixed = match self.folder {
            FolderSel::Flagged => Some("is:flagged".to_string()),
            FolderSel::Smart(id) => Some(self.smart_folder(id).map(|s| s.query.clone()).unwrap_or_default()),
            _ => None,
        };
        if let Some(fixed) = fixed {
            let store = Arc::clone(&self.store);
            let hidden = self.prefs.hidden_accounts.clone();
            self.loading = true;
            self.rows_job = Some(self.bg.spawn_blocking(move || {
                if fixed.trim().is_empty() {
                    return JobOutput::Engine(EngineJob::Rows { generation, rows: Vec::new() });
                }
                let rows = store
                    .search(&fixed, 1_000)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|e| !hidden.contains(&e.account.0))
                    .map(|e| ListRow { id: e.id, count: 1 })
                    .collect();
                JobOutput::Engine(EngineJob::Rows { generation, rows })
            }));
            return;
        }
        let order = self.merged_order();
        if self.rules_warming(&order) {
            // R1.2: las categorías se calculan en segundo plano; la lista espera «cargando».
            self.loading = true;
            self.rows_job = None;
            if !self.keep_rows {
                self.rows = Arc::new(Vec::new());
            }
            return;
        }
        let order = self.rules_filter_order(order);
        let grouping = self.prefs.conversations && !order.is_empty();
        if !(grouping && self.keep_rows && !self.rows.is_empty()) {
            self.rows = Arc::new(order.iter().map(|&id| ListRow { id, count: 1 }).collect());
        }
        if grouping {
            let store = Arc::clone(&self.store);
            self.loading = true;
            self.rows_job = Some(self.bg.spawn_blocking(move || {
                JobOutput::Engine(EngineJob::Rows { generation, rows: group_conversations(&store, &order) })
            }));
        } else {
            self.loading = false;
            self.rows_job = None;
        }
    }

    /// Recalcula las filas porque cambiaron los datos, no la vista (sincronización): si ya hay un
    /// cálculo en curso se repite al terminar, en vez de apilar trabajos que recorren todo el
    /// buzón; mientras tanto la lista conserva las filas agrupadas que tenía.
    pub(crate) fn refresh_rows(&mut self) {
        if self.loading && self.rows_job.is_some() {
            self.rows_rerun = true;
            return;
        }
        self.keep_rows = true;
        self.rebuild_rows();
        self.keep_rows = false;
    }

    /// Terminó el trabajo de filas `id`: si mientras tanto llegaron datos, se recalcula.
    fn rows_job_done(&mut self, id: JobId) {
        if self.rows_job == Some(id) {
            self.rows_job = None;
            self.loading = false;
            if self.rows_rerun {
                self.refresh_rows();
            }
        }
    }

    /// `in:` para limitar la búsqueda a la vista actual (vacío = todo).
    fn search_scope(&self) -> String {
        match self.folder {
            FolderSel::Folder(id) => match self.folder(id) {
                Some(f) if f.role != FolderRole::Custom => format!("in:{} ", f.role.slug()),
                Some(f) if !f.name.contains(' ') => format!("in:{} ", f.name),
                _ => String::new(),
            },
            FolderSel::Unified(r) => format!("in:{} ", r.slug()),
            FolderSel::Flagged => "is:flagged ".into(),
            FolderSel::Outbox => String::new(),
            FolderSel::Smart(id) => self.smart_folder(id).map(|s| format!("{} ", s.query)).unwrap_or_default(),
        }
    }

    /// Ids de la vista ordenados por fecha (mezcla las carpetas sin leer sobres).
    fn merged_order(&self) -> Vec<MessageId> {
        let lists: Vec<Arc<Vec<(u64, u64)>>> =
            self.view_folders().into_iter().filter_map(|f| self.store.list_order(f).ok()).collect();
        if let [one] = lists.as_slice() {
            return one.iter().map(|&(_, id)| MessageId(id)).collect();
        }
        let total: usize = lists.iter().map(|l| l.len()).sum();
        let mut out = Vec::with_capacity(total);
        let mut pos = vec![0usize; lists.len()];
        loop {
            let mut best: Option<(usize, (u64, u64))> = None;
            for (i, l) in lists.iter().enumerate() {
                if let Some(&k) = pos.get(i).and_then(|&p| l.get(p))
                    && best.is_none_or(|(_, b)| k < b)
                {
                    best = Some((i, k));
                }
            }
            let Some((i, (_, id))) = best else { break };
            out.push(MessageId(id));
            if let Some(p) = pos.get_mut(i) {
                *p += 1;
            }
        }
        out
    }

    /// UX-28: `iuredesk://message/<Message-ID>` del mensaje abierto (sin Message-ID no hay enlace
    /// que sobreviva a una nueva sincronización).
    pub fn focused_link(&self) -> Option<String> {
        let id = self.focused?;
        let e = match self.envelopes.get(&id) {
            Some(e) => e.message_id.clone(),
            None => self.store.get_envelope(id).ok().flatten().and_then(|e| e.message_id),
        };
        e.filter(|m| !m.trim().is_empty()).map(|m| crate::open::message_link(&m))
    }

    /// Sobre de un mensaje (caché; lee del almacén si falta).
    pub fn envelope(&mut self, id: MessageId) -> Option<&MessageEnvelope> {
        if !self.envelopes.contains_key(&id) {
            if self.envelopes.len() >= ENVELOPE_CACHE {
                self.envelopes.clear();
            }
            let e = self.store.get_envelope(id).ok().flatten()?;
            self.envelopes.insert(id, e);
        }
        self.envelopes.get(&id)
    }

    /// Texto de búsqueda actual.
    pub fn search_query(&self) -> &str {
        &self.search
    }

    /// Cambia la búsqueda (la ejecuta en segundo plano con el lenguaje `de:`, `tiene:adjunto`…).
    pub fn set_search(&mut self, q: &str) {
        if q != self.search {
            self.search = q.chars().take(1_000).collect();
            self.selection.clear();
            self.focused = None;
            self.module = Module::Mail;
            self.rebuild_rows();
        }
    }

    /// Activa o desactiva el agrupado por conversación.
    pub fn set_conversations(&mut self, on: bool) {
        if self.prefs.conversations != on {
            self.prefs.conversations = on;
            self.save_prefs();
            self.rebuild_rows();
        }
    }

    // ------------------------------------------------------------------ selección

    /// La UI informa de la selección de la lista (claves = ids) y de la fila del cursor.
    pub fn set_selection(&mut self, ids: Vec<MessageId>, cursor: Option<MessageId>) {
        self.selection = ids;
        let focus = if self.selection.len() == 1 { self.selection.first().copied() } else { cursor };
        let focus = focus.filter(|f| self.selection.contains(f)).or(if self.selection.len() == 1 {
            self.selection.first().copied()
        } else {
            None
        });
        if focus != self.focused {
            self.focused = focus;
            if let Some(id) = focus {
                self.on_open(id);
            }
        }
    }

    /// Selección actual.
    pub fn selection(&self) -> &[MessageId] {
        &self.selection
    }

    /// El mensaje del panel de lectura.
    pub fn focused(&self) -> Option<MessageId> {
        self.focused
    }

    /// Pide a la UI que seleccione y muestre este mensaje (atajos, capturas, enlaces).
    pub fn request_focus(&mut self, id: MessageId) {
        self.step_request = false;
        self.focus_request = Some(id);
    }

    /// Fila que la UI debe seleccionar (tras archivar, deshacer…). Se consume al leerla.
    pub fn take_focus_request(&mut self) -> Option<(usize, MessageId)> {
        let id = self.focus_request?;
        match self.rows.iter().position(|r| r.id == id) {
            Some(idx) => {
                self.focus_request = None;
                Some((idx, id))
            }
            None => {
                // Mientras se recalculan las filas, la petición espera.
                if self.loading {
                    return None;
                }
                self.focus_request = None;
                // Agrupado por conversación: la fila que representa su hilo (triage, enlaces).
                let thread = self.envelope(id).and_then(|e| e.thread)?;
                let rows = Arc::clone(&self.rows);
                rows.iter()
                    .take(MAX_BATCH)
                    .position(|r| self.envelope(r.id).is_some_and(|e| e.thread == Some(thread)))
                    .and_then(|idx| rows.get(idx).map(|r| (idx, r.id)))
            }
        }
    }

    fn on_open(&mut self, id: MessageId) {
        self.request_body(id);
        self.pending_read = None;
        if !self.prefs.mark_read_on_open {
            return;
        }
        if self.prefs.mark_read_delay_ms == 0 {
            self.mark_read_now(id);
        } else {
            self.pending_read = Some((id, Instant::now()));
        }
    }

    /// Marca como leído (local al instante; el servidor se entera por la cola).
    fn mark_read_now(&mut self, id: MessageId) {
        let Some(env) = self.envelope(id).cloned() else { return };
        if !env.flags.seen {
            let flags = Flags { seen: true, ..env.flags };
            if self.apply_flags(id, env.account, flags).is_ok() {
                self.refresh_envelope(id);
                self.counts.clear();
            }
        }
    }

    /// Marca como leído el mensaje abierto cuando pasa el retraso (desde `poll`).
    fn poll_pending_read(&mut self) {
        let Some((id, since)) = self.pending_read else { return };
        let delay = std::time::Duration::from_millis(self.prefs.mark_read_delay_ms.into());
        if since.elapsed() < delay {
            return;
        }
        self.pending_read = None;
        if self.focused == Some(id) {
            self.mark_read_now(id);
        }
    }

    /// Cuándo debe la UI volver a llamar a `poll` aunque no pase nada (retraso de «leído»,
    /// refresco pendiente de la sincronización).
    pub fn next_deadline(&self) -> Option<std::time::Duration> {
        let read = self.pending_read.map(|(_, since)| {
            std::time::Duration::from_millis(self.prefs.mark_read_delay_ms.into()).saturating_sub(since.elapsed())
        });
        [read, self.sync_deadline(), self.iure_deadline(), self.rules_deadline()].into_iter().flatten().min()
    }

    /// Cambia banderas por la API local-primero de `sync` y la despierta.
    fn apply_flags(&mut self, id: MessageId, account: AccountId, flags: Flags) -> Result<Option<u64>> {
        let seq =
            iuredesk_sync::ops::set_flags(&self.store, id, flags).map_err(|e| EngineError::Store(e.to_string()))?;
        if seq.is_some() {
            self.kick(account);
        }
        Ok(seq)
    }

    /// Mueve por la API local-primero de `sync` y la despierta.
    fn apply_move(&mut self, id: MessageId, account: AccountId, to: FolderId) -> Result<Option<u64>> {
        let seq =
            iuredesk_sync::ops::move_message(&self.store, id, to).map_err(|e| EngineError::Store(e.to_string()))?;
        if seq.is_some() {
            self.kick(account);
        }
        Ok(seq)
    }

    fn refresh_envelope(&mut self, id: MessageId) {
        self.envelopes.remove(&id);
        let _ = self.envelope(id);
    }

    /// Mensajes de la conversación del mensaje enfocado (o solo él), en orden cronológico.
    pub fn conversation(&mut self, id: MessageId) -> Vec<MessageEnvelope> {
        let Some(env) = self.envelope(id).cloned() else { return Vec::new() };
        if !self.prefs.conversations {
            return vec![env];
        }
        match env.thread {
            Some(t) => {
                let mut v = self.store.thread_envelopes(t).unwrap_or_default();
                v.truncate(200);
                if v.is_empty() { vec![env] } else { v }
            }
            None => vec![env],
        }
    }

    /// Cuerpo de un mensaje si ya se leyó; si no, lo pide en segundo plano y devuelve `None`.
    pub fn body(&mut self, id: MessageId) -> Option<&MessageBody> {
        if !self.bodies.contains_key(&id) {
            self.request_body(id);
            return None;
        }
        self.bodies.get(&id)
    }

    /// Pide el cuerpo en segundo plano (no hace nada si ya está o ya se pidió).
    pub fn request_body(&mut self, id: MessageId) {
        if self.bodies.contains_key(&id) || self.body_jobs.contains(&id) {
            return;
        }
        self.body_jobs.insert(id);
        let store = Arc::clone(&self.store);
        let downloaded = store.get_envelope(id).ok().flatten().is_some_and(|e| e.blob.is_some());
        match (&self.live.handle, downloaded) {
            // El cuerpo aún está en el servidor: se baja y luego se lee.
            (Some(h), false) => {
                let h = h.clone();
                self.bg.spawn(async move {
                    let fetched = h.fetch_body(id).await;
                    let body = match (fetched, store.get_raw(id)) {
                        (_, Ok(raw)) => crate::body::parse(&raw),
                        (r, Err(_)) => {
                            let preview = store.get_envelope(id).ok().flatten().map(|e| e.preview).unwrap_or_default();
                            let why = match r {
                                Err(e) => Text::new(e.message(false), e.message(true)),
                                Ok(()) => Text::new("The message is empty.", "El mensaje está vacío."),
                            };
                            MessageBody {
                                text: preview,
                                note: Some(Text::new(
                                    format!("Only the preview is available: {}", why.en),
                                    format!("Solo está el extracto: {}", why.es),
                                )),
                                ..Default::default()
                            }
                        }
                    };
                    JobOutput::Engine(EngineJob::Body { id, body })
                });
            }
            _ => {
                self.bg.spawn_blocking(move || {
                    let body = match store.get_raw(id) {
                        Ok(raw) => crate::body::parse(&raw),
                        Err(_) => {
                            let preview = store.get_envelope(id).ok().flatten().map(|e| e.preview).unwrap_or_default();
                            MessageBody { text: preview, ..Default::default() }
                        }
                    };
                    JobOutput::Engine(EngineJob::Body { id, body })
                });
            }
        }
    }

    /// Vuelve a pedir el cuerpo (tras un fallo de descarga).
    pub fn retry_body(&mut self, id: MessageId) {
        self.bodies.remove(&id);
        self.body_jobs.remove(&id);
        self.request_body(id);
    }

    /// La otra persona del mensaje: quien lo mandó o, si es propio, a quien se le mandó.
    pub fn counterpart(&mut self, id: MessageId) -> Option<iuredesk_model::Mailbox> {
        let env = self.envelope(id).cloned()?;
        let mine = self.my_addresses();
        env.from.into_iter().chain(env.to).find(|m| !mine.iter().any(|a| a.eq_ignore_ascii_case(&m.addr)))
    }

    /// Panel contextual del mensaje.
    pub fn context_card(&mut self, id: MessageId) -> ContextCard {
        let Some(env) = self.envelope(id).cloned() else { return ContextCard::default() };
        let other = self.counterpart(id);
        let contact = other.as_ref().and_then(|m| self.contact_by_email(&m.addr));
        let links = crate::context::detect_links(&env, contact.as_ref());
        ContextCard { contact, links, history: 0 }
    }

    // ------------------------------------------------------------------ comandos

    /// Mensajes a los que se aplica una acción: la selección, o el enfocado. En modo
    /// conversación, incluye los mensajes de cada conversación que están en la vista actual.
    pub(crate) fn targets(&mut self) -> Vec<MessageId> {
        let base: Vec<MessageId> =
            if self.selection.is_empty() { self.focused.into_iter().collect() } else { self.selection.clone() };
        if !self.prefs.conversations || !self.search.is_empty() || self.folder == FolderSel::Flagged {
            return base;
        }
        let view: HashSet<FolderId> = self.view_folders().into_iter().collect();
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for id in base.into_iter().take(MAX_BATCH) {
            let thread = self.envelope(id).and_then(|e| e.thread);
            let members = match thread {
                Some(t) => self.store.thread_envelopes(t).unwrap_or_default(),
                None => Vec::new(),
            };
            let mut any = false;
            for m in members.into_iter().filter(|m| view.contains(&m.folder)) {
                any = true;
                if seen.insert(m.id) {
                    out.push(m.id);
                }
            }
            if !any && seen.insert(id) {
                out.push(id);
            }
        }
        out
    }

    fn has_target(&self) -> bool {
        self.focused.is_some() || !self.selection.is_empty()
    }

    /// ¿Se puede ejecutar el comando ahora?
    pub fn is_enabled(&self, id: &str) -> bool {
        let base = id.split_once(':').map_or(id, |(b, _)| b);
        match base {
            "mail.reply" | "mail.reply_all" | "mail.forward" | "mail.open_window" | "view.reading_focus" => {
                self.focused.is_some()
            }
            "mail.copy_link" | "mail.attachments" | "mail.save_attachments" => self.focused.is_some(),
            "iure.kb_reply" => self.focused.is_some() && self.iure_visible(),
            "mail.to_event" | "mail.to_task" | "mail.to_note" => self.has_target(),
            "app.encrypt_data" => !self.sample && !self.prefs.encrypt_store,
            "app.decrypt_data" => !self.sample && self.prefs.encrypt_store,
            "mail.quick_step" => self.has_target() && !self.prefs.quick_steps.is_empty(),
            "mail.unmute" => self.focused.is_some(),

            "mail.edit_draft" => self.focused.is_some_and(|m| self.is_draft(m)),
            "mail.from_sender" | "mail.select_sender" | "mail.sweep_sender" => {
                id.contains(':') || self.focused.is_some()
            }
            "mail.spam" => self.has_target(),
            b if (b == "nav.notes" || b.starts_with("notes.")) && !self.notes_available => false,
            "nav.files" if !self.files_available => false,
            b if (b == "nav.assistant" || b.starts_with("ai.")) && !self.ai_available => false,
            "notes.delete" | "notes.open_editor" | "notes.toggle_edit" => self.note_focus.is_some(),
            "tasks.edit" => self.module == Module::Tasks || self.module == Module::Today,
            b if b.starts_with("tasks.view.") => self.module == Module::Tasks,
            "tasks.open_iure" | "tasks.open_project" => self.module == Module::Tasks,
            "contacts.edit" => self.contact_selection.len() == 1,
            "contacts.merge" => self.contact_selection.len() >= 2,
            "mail.delete" | "contacts.delete" if self.module == Module::Contacts || base == "contacts.delete" => {
                !self.contact_selection.is_empty()
            }
            "mail.archive" | "mail.delete" | "mail.toggle_read" | "mail.mark_read" | "mail.mark_unread"
            | "mail.toggle_flag" | "mail.move" => self.has_target(),
            "undo" => !self.undo.is_empty(),
            b if rules_glue::needs_target(b) => self.has_target(),
            _ => command::find(base).is_some(),
        }
    }

    /// Texto de lo que desharía «Deshacer».
    pub fn undo_label(&self) -> Option<&Text> {
        self.undo.last().map(|u| &u.text)
    }

    /// Ejecuta un comando por id (`mail.archive`, `mail.move:12`, `view.density.dense`…).
    pub fn run(&mut self, id: &str) -> Result<Outcome> {
        let (base, arg) = match id.split_once(':') {
            Some((b, a)) => (b, Some(a)),
            None => (id, None),
        };
        if command::find(base).is_none() {
            return Err(EngineError::UnknownCommand(id.to_string()));
        }
        if !self.is_enabled(id) {
            return Ok(Outcome::Notice(match base {
                "undo" => Notice::info("Nothing to undo.", "No hay nada que deshacer."),
                b if (b == "nav.notes" || b.starts_with("notes.")) && !self.notes_available => Notice::info(
                    "Notes are written in IureEditor: install it to use them here.",
                    "Las notas se escriben en IureEditor: instálalo para usarlas aquí.",
                ),
                "nav.files" => Notice::info(
                    "Files come from your IureDav drives: install IureDav to see them here.",
                    "Los archivos vienen de tus unidades de IureDav: instálalo para verlos aquí.",
                ),
                b if (b == "nav.assistant" || b.starts_with("ai.")) && !self.ai_available => Notice::info(
                    "Connect Iurefficient or choose an AI provider in Settings → Assistant.",
                    "Conecta Iurefficient o elige un proveedor de IA en Ajustes → Asistente.",
                ),
                "contacts.delete" | "contacts.edit" => {
                    Notice::info("Select a contact first.", "Primero selecciona un contacto.")
                }
                "contacts.merge" => Notice::info(
                    "Select the contacts to merge (two or more).",
                    "Selecciona los contactos que quieres fusionar (dos o más).",
                ),
                "mail.delete" if self.module == Module::Contacts => {
                    Notice::info("Select a contact first.", "Primero selecciona un contacto.")
                }
                _ => Notice::info("Select a message first.", "Primero selecciona un mensaje."),
            }));
        }
        match base {
            // «Nuevo» en el calendario es un evento (como en Outlook).
            "mail.new" | "cal.new_event" if self.module == Module::Calendar || base == "cal.new_event" => {
                self.run_calendar("cal.new_event")
            }
            b if b.starts_with("cal.") => self.run_calendar(b),
            // F5.4: la UI renderiza el PDF y abre las ventanas de claves.
            "print.message" | "print.message_pdf" if self.focused.is_none() => {
                Ok(Outcome::Notice(Notice::info("Select a message first.", "Primero selecciona un mensaje.")))
            }
            b if b.starts_with("print.") || b.starts_with("security.") => Ok(Outcome::Assist(b.to_string())),
            b if b.starts_with("ai.") || b.starts_with("suite.") || b == "app.import" => self.run_assist(b),
            b if rules_glue::handles(b) => self.run_rules(b, arg),
            // UX-10: «Nuevo» en Contactos es un contacto; el editor lo abre la UI.
            "mail.new" | "contacts.new" if self.module == Module::Contacts || base == "contacts.new" => {
                Ok(Outcome::Assist("contacts.new".into()))
            }
            "contacts.edit" => Ok(Outcome::Assist("contacts.edit".into())),
            // P.11: duplicados (la revisión la abre la UI; fusionar va por aquí).
            "contacts.duplicates" => Ok(Outcome::Assist("contacts.duplicates".into())),
            "contacts.merge" => {
                let ids = self.contact_selection.clone();
                self.merge_contacts(&ids)
            }
            "contacts.merge_duplicates" => self.run_merge_duplicates(arg),
            // F5.1: grupo nuevo (lista de distribución); el editor lo abre la UI.
            "contacts.new_group" => Ok(Outcome::Assist("contacts.new_group".into())),
            // «Nuevo» en Notas es una nota.
            "mail.new" | "notes.new" if self.module == Module::Notes || base == "notes.new" => {
                let folder = self.notes_folder_view().to_string();
                self.new_note_in(&folder)
            }
            "mail.new" => {
                let account = match self.folder {
                    FolderSel::Folder(f) => self.folder(f).map(|f| f.account),
                    _ => None,
                };
                Ok(Outcome::Compose(Box::new(self.compose_new(account))))
            }
            // «Eliminar» (Supr) en Contactos borra los contactos seleccionados.
            "mail.delete" | "contacts.delete" if self.module == Module::Contacts || base == "contacts.delete" => {
                self.run_delete_contacts(arg)
            }
            "mail.reply" | "mail.reply_all" | "mail.forward" => self.reply_like(base),
            "mail.edit_draft" => self.edit_draft_focused(),
            "mail.from_sender" => self.run_from_sender(arg),
            // UX-26: atajos de Gmail que faltaban.
            "mail.next" => self.run_step(true),
            "mail.prev" => self.run_step(false),
            b if b.starts_with("mail.go.") => self.run_go(b.trim_start_matches("mail.go.")),
            "mail.spam" => self.run_spam(),
            "mail.back_to_list" | "mail.toggle_select" | "help.shortcuts" => Ok(Outcome::View(base.to_string())),
            b if b.starts_with("mail.select.") => self.run_select_where(b.trim_start_matches("mail.select.")),
            "mail.select_sender" => self.run_select_sender(arg),
            "mail.sweep_sender" => self.run_sweep_sender(arg),
            "mail.quick_step" => self.run_quick_step(arg),
            "mail.new_folder" | "mail.rename_folder" | "mail.delete_folder" => self.run_folder_command(base, arg),
            "mail.save_search" | "mail.rename_smart" | "mail.delete_smart" => self.run_smart_command(base, arg),
            "mail.to_event" | "mail.to_task" | "mail.to_note" => self.run_mail_to(base, arg),
            "app.encrypt_data" => Ok(Outcome::Notice(self.set_encrypt_store(true))),
            "app.decrypt_data" => Ok(Outcome::Notice(self.set_encrypt_store(false))),
            "mail.toggle_account_visible" => {
                let Some(a) = arg.and_then(|a| a.trim_start_matches("acct:").parse::<u64>().ok()).map(AccountId) else {
                    return Ok(Outcome::Notice(Notice::info(
                        "Use the eye next to the account in the folder pane.",
                        "Usa el ojo junto a la cuenta en el panel de carpetas.",
                    )));
                };
                if !self.folders.iter().any(|f| f.account == a) {
                    return Err(EngineError::Invalid(format!("cuenta desconocida: {}", a.0)));
                }
                self.toggle_account_visible(a);
                Ok(Outcome::Done)
            }
            "view.toggle_folders" | "view.toggle_list" | "view.toggle_reading" => Ok(Outcome::View(base.to_string())),
            "notes.delete" => self.run_delete_note(arg),
            "notes.open_editor" => Ok(Outcome::Assist("notes.open_editor".into())),
            "notes.toggle_edit" => Ok(Outcome::Assist("notes.toggle_edit".into())),
            "tasks.edit" => Ok(Outcome::Assist("tasks.edit".into())),
            "tasks.open_iure" | "tasks.open_project" => Ok(Outcome::Assist(base.to_string())),
            // F9.6: sin instancia elegida, la UI las lista en la paleta.
            // P.17: se piden las respuestas y la UI muestra el panel contextual con ellas.
            "iure.kb_reply" => {
                let Some(id) = self.focused else { return Ok(Outcome::Done) };
                self.iure_kb(id);
                Ok(Outcome::View(base.to_string()))
            }
            "iure.switch_instance" => match arg.map(str::trim).filter(|a| !a.is_empty()) {
                None => Ok(Outcome::Assist(base.to_string())),
                Some(host) => Ok(Outcome::Notice(match self.iure_make_primary(host) {
                    Ok(()) => Notice::success(format!("Switching to {host}…"), format!("Cambiando a {host}…")),
                    Err(t) => Notice::error(t),
                })),
            },
            b if b.starts_with("tasks.view.") => {
                if let Some(v) = b.strip_prefix("tasks.view.").and_then(crate::tasks_view::TaskView::from_key) {
                    self.set_task_view(v);
                }
                Ok(Outcome::Done)
            }
            "mail.archive" => self.archive(),
            "mail.delete" => self.delete(),
            "mail.toggle_read" => self.toggle_read(),
            "mail.mark_read" => self.mark_read(true),
            "mail.mark_unread" => self.mark_read(false),
            "mail.toggle_flag" => self.toggle_flag(),
            "mail.move" => match arg.and_then(|a| a.parse::<u64>().ok()) {
                Some(f) => self.move_to(FolderId(f)),
                None => Ok(Outcome::PickFolder),
            },
            "mail.search" => {
                self.module = Module::Mail;
                Ok(Outcome::FocusSearch)
            }
            "mail.toggle_conversations" => {
                let on = !self.prefs.conversations;
                self.set_conversations(on);
                Ok(Outcome::Done)
            }
            "nav.today" | "nav.mail" | "nav.calendar" | "nav.contacts" | "nav.notes" | "nav.tasks"
            | "nav.assistant" | "nav.files" => {
                if let Some(m) = Module::from_key(base.trim_start_matches("nav.")) {
                    self.module = m;
                }
                Ok(Outcome::Done)
            }
            "view.density.comfortable" | "view.density.compact" | "view.density.dense" => {
                if let Some(d) = DensityPref::from_key(base.trim_start_matches("view.density.")) {
                    self.prefs.density = d;
                    self.save_prefs();
                }
                Ok(Outcome::Restyle)
            }
            "view.theme.system" | "view.theme.light" | "view.theme.dark" | "view.theme.high_contrast" => {
                if let Some(t) = ThemePref::from_key(base.trim_start_matches("view.theme.")) {
                    self.prefs.theme = t;
                    self.save_prefs();
                }
                Ok(Outcome::Restyle)
            }
            "view.scheme.outlook" | "view.scheme.gmail" | "view.scheme.apple_mail" => {
                if let Some(s) = ShortcutScheme::from_key(base.trim_start_matches("view.scheme.")) {
                    self.prefs.scheme = s;
                    self.save_prefs();
                    return Ok(Outcome::Notice(Notice::success(
                        format!("Keyboard shortcuts: {}", s.label()),
                        format!("Atajos de teclado: {}", s.label()),
                    )));
                }
                Ok(Outcome::Done)
            }
            "mail.open_window"
            | "mail.copy_link"
            | "mail.attachments"
            | "mail.save_attachments"
            | "view.reading_focus"
            | "view.context_panel"
            | "view.next_pane"
            | "view.prev_pane" => Ok(Outcome::View(base.to_string())),
            "view.text_bigger" | "view.text_smaller" | "view.text_reset" => {
                let dir = match base {
                    "view.text_bigger" => 1,
                    "view.text_smaller" => -1,
                    _ => 0,
                };
                let pct = self.prefs.step_text_scale(dir);
                self.save_prefs();
                Ok(Outcome::Notice(Notice::info(format!("Text size: {pct} %"), format!("Tamaño del texto: {pct} %"))))
            }
            "view.zoom_in" | "view.zoom_out" | "view.zoom_reset" => {
                let dir = match base {
                    "view.zoom_in" => 1,
                    "view.zoom_out" => -1,
                    _ => 0,
                };
                let pct = self.prefs.step_reading_zoom(dir);
                self.save_prefs();
                Ok(Outcome::Notice(Notice::info(
                    format!("Message zoom: {pct} %"),
                    format!("Zoom del mensaje: {pct} %"),
                )))
            }
            "app.palette" => Ok(Outcome::OpenPalette),
            // R3.2 y R4.2: los atiende la UI (consulta en segundo plano, abrir la guía).
            // P.12: sincronizar ya (botón del riel, paleta, `iuredesk-cli sync` con la ventana abierta).
            "app.sync" => {
                if !self.is_live() {
                    return Ok(Outcome::Notice(Notice::info(
                        "There are no accounts to sync.",
                        "No hay cuentas que sincronizar.",
                    )));
                }
                self.sync_now();
                Ok(Outcome::Notice(Notice::info("Syncing your accounts…", "Sincronizando tus cuentas…")))
            }
            "app.check_updates" | "help.guide" | "news.play_pause" | "news.stop" => Ok(Outcome::Assist(id.to_string())),
            "app.add_account" => {
                self.wizard_begin();
                Ok(Outcome::AddAccount)
            }
            "undo" => self.undo_last(),
            _ => Err(EngineError::UnknownCommand(id.to_string())),
        }
    }

    fn push_undo(&mut self, text: Text, steps: Vec<(Inverse, Option<u64>)>) {
        if steps.is_empty() {
            return;
        }
        self.undo.push(UndoEntry { text, steps });
        if self.undo.len() > UNDO_DEPTH {
            self.undo.remove(0);
        }
    }

    /// La fila que queda a la vista tras quitar `gone` (la siguiente, o la anterior al final).
    fn next_focus_after(&self, gone: &HashSet<MessageId>) -> Option<MessageId> {
        let last = self.rows.iter().rposition(|r| gone.contains(&r.id))?;
        self.rows
            .iter()
            .skip(last + 1)
            .find(|r| !gone.contains(&r.id))
            .or_else(|| self.rows.iter().take(last).rev().find(|r| !gone.contains(&r.id)))
            .map(|r| r.id)
    }

    /// Mueve `ids` a la carpeta que da `dest(cuenta)`; devuelve cuántos se movieron.
    fn move_with(
        &mut self,
        ids: &[MessageId],
        dest: impl Fn(&Session, AccountId) -> Option<FolderId>,
    ) -> Result<(usize, Vec<(Inverse, Option<u64>)>)> {
        let mut steps = Vec::new();
        let mut moved = 0usize;
        for &id in ids.iter().take(MAX_BATCH) {
            let Some(env) = self.envelope(id).cloned() else { continue };
            let Some(to) = dest(self, env.account) else { continue };
            if to == env.folder {
                continue;
            }
            let seq = self.apply_move(id, env.account, to)?;
            steps.push((
                Inverse::Move { id, account: env.account, folder: env.folder, remote: env.remote_id.clone() },
                seq,
            ));
            self.envelopes.remove(&id);
            moved += 1;
        }
        Ok((moved, steps))
    }

    fn after_removal(&mut self, ids: &[MessageId]) {
        let gone: HashSet<MessageId> = ids.iter().copied().collect();
        // Las filas pueden representar una conversación: lo que se va es la fila entera.
        let gone_rows: HashSet<MessageId> =
            self.rows.iter().filter(|r| gone.contains(&r.id) || self.selection.contains(&r.id)).map(|r| r.id).collect();
        self.focus_request = self.next_focus_after(&gone_rows);
        self.selection.clear();
        self.focused = None;
        self.rebuild_rows();
    }

    fn plural(n: usize, en1: &str, enn: &str, es1: &str, esn: &str) -> Text {
        if n == 1 { Text::new(en1, es1) } else { Text::new(format!("{n} {enn}"), format!("{n} {esn}")) }
    }

    fn archive(&mut self) -> Result<Outcome> {
        let ids = self.targets();
        let (n, steps) = self.move_with(&ids, |s, acc| s.role_folder(acc, FolderRole::Archive))?;
        if n == 0 {
            return Ok(Outcome::Notice(Notice::error(Text::new(
                "This account has no archive folder.",
                "Esta cuenta no tiene carpeta de archivo.",
            ))));
        }
        let text = Self::plural(n, "Message archived", "messages archived", "Mensaje archivado", "mensajes archivados");
        self.push_undo(text.clone(), steps);
        self.after_removal(&ids);
        Ok(Outcome::Notice(Notice { kind: NoticeKind::Success, text, undo: true, secs: None }))
    }

    /// UX-23: ¿el mensaje está en una papelera (borrarlo sería definitivo)?
    pub fn in_trash(&mut self, id: MessageId) -> bool {
        let folder = self.envelope(id).map(|e| e.folder);
        folder.and_then(|f| self.folder(f)).is_some_and(|f| f.role == FolderRole::Trash)
    }

    /// UX-23: borra un mensaje que no es el elegido (Supr con el ratón encima de su fila): va a la
    /// papelera (o se elimina si ya estaba en ella) con deshacer, y la selección y el mensaje
    /// abierto se quedan como estaban.
    pub fn delete_message(&mut self, id: MessageId) -> Result<Outcome> {
        let (selection, focused) = (self.selection.clone(), self.focused);
        self.selection = vec![id];
        let out = self.delete();
        self.selection = selection.into_iter().filter(|m| *m != id).collect();
        self.focused = focused.filter(|f| *f != id);
        // La lista conserva su propia selección (por clave): no se mueve a «el siguiente».
        self.focus_request = None;
        out
    }

    /// UX-25: ejecuta un comando sobre un mensaje concreto (los iconos al pasar sobre su fila) sin
    /// tocar la selección ni el mensaje abierto; si el mensaje se va de la lista (archivar,
    /// eliminar, posponer), deja de contar en ellos. Solo acciones sin diálogo.
    pub fn run_on(&mut self, id: MessageId, command: &str) -> Result<Outcome> {
        let (base, arg) = command.split_once(':').map_or((command, None), |(b, a)| (b, Some(a)));
        let leaves = match base {
            "mail.archive" | "mail.delete" => true,
            "mail.snooze" if arg.is_some() => true,
            "mail.toggle_read" | "mail.mark_read" | "mail.mark_unread" | "mail.toggle_flag" => false,
            _ => return Err(EngineError::Invalid(format!("no se ejecuta sobre una fila: {command}"))),
        };
        if base == "mail.delete" {
            return self.delete_message(id);
        }
        let (selection, focused) = (self.selection.clone(), self.focused);
        self.selection = vec![id];
        let out = self.run(command);
        self.selection = if leaves { selection.into_iter().filter(|m| *m != id).collect() } else { selection };
        self.focused = if leaves { focused.filter(|f| *f != id) } else { focused };
        self.focus_request = None;
        out
    }

    fn delete(&mut self) -> Result<Outcome> {
        let ids = self.targets();
        // Lo que ya está en la papelera se elimina de verdad (sin deshacer); lo demás va a ella.
        let mut in_trash = Vec::new();
        let mut rest = Vec::new();
        for id in ids.iter().copied() {
            let folder = self.envelope(id).map(|e| e.folder);
            let trash = folder.and_then(|f| self.folder(f)).is_some_and(|f| f.role == FolderRole::Trash);
            if trash { in_trash.push(id) } else { rest.push(id) }
        }
        let (n, steps) = self.move_with(&rest, |s, acc| s.role_folder(acc, FolderRole::Trash))?;
        for id in &in_trash {
            if self.envelope(*id).is_some() {
                self.discard_message(*id);
            }
        }
        self.after_removal(&ids);
        if !in_trash.is_empty() && n == 0 {
            return Ok(Outcome::Notice(Notice::info(
                if in_trash.len() == 1 {
                    "Deleted permanently".to_string()
                } else {
                    format!("{} deleted permanently", in_trash.len())
                },
                if in_trash.len() == 1 {
                    "Eliminado definitivamente".to_string()
                } else {
                    format!("{} eliminados definitivamente", in_trash.len())
                },
            )));
        }
        let text = Self::plural(
            n,
            "Moved to Trash",
            "messages moved to Trash",
            "Enviado a la papelera",
            "mensajes enviados a la papelera",
        );
        self.push_undo(text.clone(), steps);
        Ok(Outcome::Notice(Notice { kind: NoticeKind::Success, text, undo: true, secs: None }))
    }

    fn move_to(&mut self, folder: FolderId) -> Result<Outcome> {
        let Some(dest) = self.folder(folder).cloned() else {
            return Ok(Outcome::Notice(Notice::error(Text::new(
                "That folder no longer exists.",
                "Esa carpeta ya no existe.",
            ))));
        };
        let ids = self.targets();
        let (n, steps) = self.move_with(&ids, |_, acc| (acc == dest.account).then_some(dest.id))?;
        if n == 0 {
            return Ok(Outcome::Notice(Notice::error(Text::new(
                "Messages can only be moved within the same account.",
                "Los mensajes solo se pueden mover dentro de la misma cuenta.",
            ))));
        }
        let text = Text::new(
            if n == 1 { format!("Moved to {}", dest.name) } else { format!("{n} messages moved to {}", dest.name) },
            if n == 1 { format!("Movido a {}", dest.name) } else { format!("{n} mensajes movidos a {}", dest.name) },
        );
        self.push_undo(text.clone(), steps);
        self.after_removal(&ids);
        Ok(Outcome::Notice(Notice { kind: NoticeKind::Success, text, undo: true, secs: None }))
    }

    /// Cambia las banderas de `ids` con `f` y deja la entrada de deshacer.
    fn set_flags_with(&mut self, ids: &[MessageId], text: Text, f: impl Fn(Flags) -> Flags) -> Result<Outcome> {
        let mut steps = Vec::new();
        for &id in ids.iter().take(MAX_BATCH) {
            let Some(env) = self.envelope(id).cloned() else { continue };
            let new = f(env.flags);
            if new == env.flags {
                continue;
            }
            let seq = self.apply_flags(id, env.account, new)?;
            steps.push((Inverse::Flags { id, account: env.account, flags: env.flags }, seq));
            self.refresh_envelope(id);
        }
        self.counts.clear();
        if steps.is_empty() {
            return Ok(Outcome::Done);
        }
        self.push_undo(text.clone(), steps);
        if self.folder == FolderSel::Flagged {
            self.rebuild_rows();
        }
        Ok(Outcome::Notice(Notice { kind: NoticeKind::Success, text, undo: true, secs: None }))
    }

    fn toggle_read(&mut self) -> Result<Outcome> {
        let ids = self.targets();
        let any_unread = ids.iter().any(|&id| self.envelope(id).is_some_and(|e| !e.flags.seen));
        let text = if any_unread {
            Text::new("Marked as read", "Marcado como leído")
        } else {
            Text::new("Marked as unread", "Marcado como no leído")
        };
        // Al marcar como no leído, el mensaje no debe volver a leerse solo al seguir enfocado.
        self.set_flags_with(&ids, text, |f| Flags { seen: any_unread, ..f })
    }

    /// Marca los mensajes como leídos (`true`) o no leídos.
    fn mark_read(&mut self, seen: bool) -> Result<Outcome> {
        let ids = self.targets();
        let text = if seen {
            Text::new("Marked as read", "Marcado como leído")
        } else {
            Text::new("Marked as unread", "Marcado como no leído")
        };
        self.set_flags_with(&ids, text, |f| Flags { seen, ..f })
    }

    fn toggle_flag(&mut self) -> Result<Outcome> {
        let ids = self.targets();
        let any_unflagged = ids.iter().any(|&id| self.envelope(id).is_some_and(|e| !e.flags.flagged));
        let text = if any_unflagged {
            Text::new("Flagged for follow-up", "Marcado para seguimiento")
        } else {
            Text::new("Flag removed", "Seguimiento quitado")
        };
        self.set_flags_with(&ids, text, |f| Flags { flagged: any_unflagged, ..f })
    }

    /// Deshace la última acción.
    pub fn undo_last(&mut self) -> Result<Outcome> {
        let Some(entry) = self.undo.pop() else {
            return Ok(Outcome::Notice(Notice::info("Nothing to undo.", "No hay nada que deshacer.")));
        };
        let pending: HashSet<u64> =
            self.store.peek_ops(10_000).unwrap_or_default().into_iter().map(|o| o.seq).collect();
        let mut restored = None;
        for (inv, seq) in entry.steps.into_iter().rev() {
            // Si la operación no salió todavía de la máquina, se cancela; si ya se replicó, se
            // encola la inversa.
            let cancel = seq.filter(|s| pending.contains(s));
            match inv {
                Inverse::Flags { id, account, flags } => {
                    match cancel {
                        // Aún no salió: se cancela y se restauran las banderas solo en local.
                        Some(s) => {
                            self.store.ack_op(s).map_err(store_err)?;
                            self.store.set_flags(id, flags).map_err(store_err)?;
                        }
                        None => {
                            self.apply_flags(id, account, flags)?;
                        }
                    }
                    self.refresh_envelope(id);
                    restored = Some(id);
                }
                Inverse::Move { id, account, folder, remote } => {
                    match cancel {
                        Some(s) => iuredesk_sync::ops::cancel_move(&self.store, s, id, folder, remote)
                            .map_err(|e| EngineError::Store(e.to_string()))?,
                        None if seq.is_none() => {
                            // Nunca se encoló (mensaje solo local): se devuelve tal cual.
                            self.store.move_message(id, folder).map_err(store_err)?;
                            self.store.set_remote_id(id, remote).map_err(store_err)?;
                        }
                        None => {
                            self.apply_move(id, account, folder)?;
                        }
                    }
                    self.envelopes.remove(&id);
                    restored = Some(id);
                }
                Inverse::Send(outbox_id) => {
                    return Ok(self.undo_send(outbox_id));
                }
                Inverse::Calendar(u) => self.undo_calendar(*u)?,
                Inverse::Contacts(s) => self.undo_contacts(s)?,
                Inverse::ContactsAdded(ids) => self.undo_contacts_added(&ids)?,
                Inverse::ContactEdit(c) => self.undo_contact_edit(*c)?,
                Inverse::Rules(u) => self.undo_rules(*u)?,
                Inverse::Note(u) => self.undo_note(*u)?,
                Inverse::Smart(u) => self.undo_smart(*u),
                Inverse::TaskAdded(id) => self.undo_task_added(id)?,
                Inverse::TaskDeleted(t) => self.undo_task_deleted(*t)?,
                Inverse::Task(t) => {
                    self.restore_task(&t)?;
                    self.data_gen = self.data_gen.wrapping_add(1);
                }
            }
        }
        self.counts.clear();
        self.rebuild_rows();
        if let Some(id) = restored {
            // En modo conversación la fila es la del mensaje más reciente; se busca por hilo
            // cuando lleguen las filas.
            self.focus_request = Some(id);
        }
        Ok(Outcome::Notice(Notice::success(
            format!("Undone: {}", entry.text.en),
            format!("Deshecho: {}", entry.text.es),
        )))
    }

    // ------------------------------------------------------------------ preferencias

    /// Ajustes OAuth en uso: los de la organización (Ajustes → Cuentas) sobre el entorno y la
    /// compilación.
    pub fn oauth_settings(&self) -> iuredesk_oauth::OAuthSettings {
        self.prefs.microsoft_org.oauth_settings()
    }

    /// F8.1: guarda el *client id* y el inquilino de Microsoft de la organización. Vale para los
    /// inicios de sesión nuevos; la sincronización en curso sigue con lo de antes hasta que se
    /// reinicie (la próxima vez que arranque).
    pub fn set_microsoft_org(&mut self, client_id: &str, tenant: &str) -> std::result::Result<(), Text> {
        let org = crate::prefs::MicrosoftOrg::validated(client_id, tenant)?;
        if org != self.prefs.microsoft_org {
            self.prefs.microsoft_org = org;
            self.live.tokens = None;
            self.save_prefs();
        }
        Ok(())
    }

    /// Guarda las preferencias (sin ruta, no hace nada). Un fallo no interrumpe la sesión.
    pub fn save_prefs(&self) {
        if let Some(p) = &self.prefs_path {
            let _ = self.prefs.save(p);
        }
    }

    /// Esquema de atajos activo.
    pub fn scheme(&self) -> ShortcutScheme {
        self.prefs.scheme
    }

    // ------------------------------------------------------------------ fondo

    /// UX-13: trae en segundo plano la imagen del fondo de «Mi día» (la del día de Commons o la
    /// elegida). Responde con [`Event::Custom`] y un [`crate::today_bg::TodayImage`]. `None` si
    /// el fondo elegido no lleva imagen.
    pub fn request_today_image(&mut self) -> Option<JobId> {
        use crate::today_bg::{TodayBackground, TodayImage};
        let bg = self.prefs.today_background.clone();
        let today = self.today();
        match bg.clone() {
            TodayBackground::Commons => {
                let dir = crate::today_bg::cache_dir();
                Some(self.bg.spawn(async move {
                    let result = crate::today_bg::fetch_potd(crate::today_bg::COMMONS_API, today, &dir)
                        .await
                        .map(|(b, p)| (b, Some(p)));
                    JobOutput::Custom(Box::new(TodayImage { for_bg: bg, result }))
                }))
            }
            TodayBackground::Image { path } => Some(self.bg.spawn_blocking(move || {
                let result = crate::today_bg::read_local_image(&path).map(|b| (b, None));
                JobOutput::Custom(Box::new(TodayImage { for_bg: bg, result }))
            })),
            _ => None,
        }
    }

    /// UX-15: pide el clima de hoy del lugar elegido. Responde con [`Event::Custom`] y un
    /// [`crate::weather::WeatherResult`]. `None` si el clima está apagado o no hay lugar.
    pub fn request_weather(&mut self) -> Option<JobId> {
        let w = &self.prefs.weather;
        let place = w.place.clone().filter(|_| w.enabled)?;
        let tz = crate::time::user_tz(self.zone);
        let now = self.now();
        Some(self.bg.spawn(async move {
            let result = crate::weather::fetch_today(crate::weather::MET_API, &place, tz, now).await;
            JobOutput::Custom(Box::new(crate::weather::WeatherResult { for_place: place, result }))
        }))
    }

    /// S1.36: pide las noticias de las fuentes elegidas. Responde con [`Event::Custom`] y un
    /// [`crate::news::NewsResult`]. `None` si están apagadas. En el buzón de ejemplo, noticias
    /// fijas (sin red).
    pub fn request_news(&mut self) -> Option<JobId> {
        let n = &self.prefs.news;
        if !n.enabled || n.sources.is_empty() {
            return None;
        }
        if self.sample {
            let now = self.now();
            return Some(self.bg.spawn_blocking(move || JobOutput::Custom(Box::new(crate::news::sample(now)))));
        }
        let sources = n.sources.clone();
        Some(self.bg.spawn(async move { JobOutput::Custom(Box::new(crate::news::fetch_all(sources).await)) }))
    }

    /// S1.36: trae el audio de un artículo (de la caché si ya está). Responde con
    /// [`Event::Custom`] y un [`crate::news::NewsAudio`].
    pub fn request_news_audio(&mut self, item: &crate::news::NewsItem) -> JobId {
        let link = item.link.clone();
        let audio = item.audio.clone();
        if self.sample {
            return self.bg.spawn_blocking(move || {
                let result = Err(Text::new(
                    "The sample mailbox doesn't download audio.",
                    "El buzón de ejemplo no descarga audio.",
                ));
                JobOutput::Custom(Box::new(crate::news::NewsAudio { link, result }))
            });
        }
        self.bg.spawn(async move {
            let result = crate::news::fetch_audio(&link, &audio, &crate::news::cache_dir()).await;
            JobOutput::Custom(Box::new(crate::news::NewsAudio { link, result }))
        })
    }

    /// R3.2: busca una versión nueva de IureDesk. Responde con [`Event::Custom`] y un
    /// [`crate::update::UpdateResult`]. `None` si está apagado en Ajustes (salvo que lo pida el
    /// usuario), en el buzón de ejemplo (sin red) o instalada desde Microsoft Store (la actualiza
    /// la Store).
    pub fn request_update_check(&mut self, manual: bool) -> Option<JobId> {
        if self.sample || crate::update::store_managed() || !(manual || self.prefs.update_check) {
            return None;
        }
        Some(self.bg.spawn(async move {
            let result = crate::update::check(crate::update::RELEASES_API, crate::update::CURRENT).await;
            JobOutput::Custom(Box::new(crate::update::UpdateResult { result, manual }))
        }))
    }

    /// UX-15: busca ciudades para el clima. Responde con [`Event::Custom`] y un
    /// [`crate::weather::PlaceResults`].
    pub fn search_places(&mut self, query: &str) -> JobId {
        let query = query.trim().chars().take(80).collect::<String>();
        let lang = if crate::lang::spanish() { "es" } else { "en" };
        self.bg.spawn(async move {
            let result = crate::weather::search_places(crate::weather::GEO_API, &query, lang).await;
            JobOutput::Custom(Box::new(crate::weather::PlaceResults { query, result }))
        })
    }

    /// UX-15: ciudad que sugiere la zona horaria del sistema (para el clima).
    pub fn guess_city(&self) -> Option<String> {
        crate::weather::guess_city(crate::time::user_tz(self.zone).name())
    }

    /// Encola trabajo de la UI (p. ej. el render de HTML) en el runtime de fondo.
    pub fn spawn_blocking(&mut self, f: impl FnOnce() -> JobOutput + Send + 'static) -> JobId {
        self.bg.spawn_blocking(f)
    }

    /// Descarga en segundo plano los recursos remotos que el usuario decidió ver (imágenes de un
    /// correo). Responde con [`Event::Custom`] y un [`Fetched`] con la misma `tag`. Acotado: 60
    /// recursos, 5 MB cada uno, 10 s por petición, solo `http`/`https`. UX-5: sin rastreadores
    /// ni píxeles (con `html`, también los declarados de 1×1) y con caché en memoria y disco.
    pub fn fetch_remote(&mut self, tag: u64, urls: Vec<String>, html: Option<&str>) -> JobId {
        use crate::remote_images::{FETCH_TIMEOUT, MAX_IMAGE_BYTES, filter_urls, is_pixel_image, is_tracker};
        // UX-5: rastreadores conocidos y píxeles declarados no se piden nunca.
        let (urls, mut blocked) = filter_urls(urls, html);
        let cache = self.image_cache();
        self.bg.spawn(async move {
            let mut items = Vec::new();
            let mut missing = Vec::new();
            for url in urls {
                match cache.get(&url) {
                    Some(b) => items.push((url, b)),
                    None => missing.push(url),
                }
            }
            let client = reqwest::Client::builder()
                .timeout(FETCH_TIMEOUT)
                .redirect(reqwest::redirect::Policy::limited(5))
                .user_agent(concat!("IureDesk/", env!("CARGO_PKG_VERSION")))
                .build();
            if let (Ok(client), false) = (client, missing.is_empty()) {
                for url in missing {
                    let Ok(resp) = client.get(&url).send().await else { continue };
                    // Una redirección hacia un rastreador tampoco se sigue mostrando.
                    if is_tracker(resp.url().as_str()) {
                        blocked = blocked.saturating_add(1);
                        continue;
                    }
                    if !resp.status().is_success() || resp.content_length().is_some_and(|l| l > MAX_IMAGE_BYTES as u64)
                    {
                        continue;
                    }
                    let Ok(bytes) = resp.bytes().await else { continue };
                    if bytes.len() > MAX_IMAGE_BYTES {
                        continue;
                    }
                    if is_pixel_image(&bytes) {
                        blocked = blocked.saturating_add(1);
                        continue;
                    }
                    cache.put(&url, &bytes);
                    items.push((url, bytes.to_vec()));
                }
            }
            JobOutput::Custom(Box::new(Fetched { tag, items, blocked }))
        })
    }

    /// R1.2: enlace al mensaje de un aviso de correo nuevo, si es uno solo y tiene `Message-ID`.
    pub(crate) fn newmail_link(&self, sample: &[iuredesk_sync::NewMailSample]) -> Option<String> {
        let [one] = sample else { return None };
        let env = self.store.get_envelope(one.message).ok().flatten()?;
        env.message_id.as_deref().filter(|m| !m.trim().is_empty()).map(crate::open::message_link)
    }

    /// R1.2: enlace `iuredesk://event/…` del evento de un recordatorio.
    pub fn reminder_link(&self, event: iuredesk_model::EventId) -> Option<String> {
        let ev = self.store.get_event(event).ok().flatten()?;
        (!ev.uid.trim().is_empty()).then(|| crate::open::event_link(&ev.uid))
    }

    /// No hay trabajos en curso (capturas deterministas).
    pub fn is_idle(&self) -> bool {
        self.bg.pending() == 0
    }

    /// Procesa los resultados de fondo; devuelve lo que la UI debe atender.
    pub fn poll(&mut self) -> Vec<Event> {
        let done: Vec<Done> = self.bg.poll();
        let mut events = Vec::new();
        self.poll_sync(&mut events);
        self.poll_pim();
        self.poll_imip_replies();
        self.poll_outbox();
        self.poll_pending_read();
        self.poll_iure(&mut events);
        self.poll_rules(&mut events);
        self.poll_notes_fs();
        events.extend(self.notices.drain(..).map(Event::Notice));
        for d in done {
            match d.output {
                JobOutput::Custom(value) => events.push(Event::Custom { id: d.id, value }),
                JobOutput::Engine(job) => {
                    if let Some(n) = self.handle_job(d.id, job) {
                        events.push(Event::Notice(n));
                    }
                }
            }
        }
        events
    }

    fn handle_job(&mut self, id: JobId, job: EngineJob) -> Option<Notice> {
        match job {
            EngineJob::Rows { generation, rows } => {
                if generation == self.generation {
                    self.rows = Arc::new(rows);
                    self.loading = false;
                    self.fix_focus_request();
                }
                self.rows_job_done(id);
                None
            }
            EngineJob::Search { generation, result } => {
                if generation != self.generation {
                    return None;
                }
                self.loading = false;
                // UX-17: las cuentas ocultas tampoco salen al buscar (salvo dentro de su carpeta).
                let result = result.map(|mut envs| {
                    if !matches!(self.folder, FolderSel::Folder(_)) {
                        envs.retain(|e| self.account_visible(e.account));
                    }
                    envs
                });
                match result {
                    Ok(envs) => {
                        self.rows = Arc::new(envs.iter().map(|e| ListRow { id: e.id, count: 1 }).collect());
                        for e in envs {
                            self.envelopes.insert(e.id, e);
                        }
                        None
                    }
                    Err(t) => {
                        self.rows = Arc::new(Vec::new());
                        Some(Notice::error(t))
                    }
                }
            }
            EngineJob::Body { id, body } => {
                self.body_jobs.remove(&id);
                if self.bodies.len() >= BODY_CACHE {
                    self.bodies.clear();
                }
                // F5.4: el asunto protegido de un cifrado (por fuera solo dice «...»), en la lista.
                if let Some(subject) = body.security.as_ref().and_then(|r| r.protected_subject.clone())
                    && self.store.set_subject(id, &subject).unwrap_or(false)
                {
                    self.refresh_envelope(id);
                    self.rebuild_rows();
                }
                // F5.4: la confirmación cifrada de una publicación en WKD pedida desde aquí.
                let wks = body.security.as_ref().and_then(|r| r.wks_request.clone());
                self.bodies.insert(id, body);
                wks.and_then(|r| self.answer_wks(&r))
            }
            EngineJob::Discovery(r) => self.wizard_on_discovery(id, r),
            EngineJob::Probe(r) => self.wizard_on_probe(id, r, false),
            EngineJob::Directory { query, result } => {
                self.on_directory(query, result);
                None
            }
            EngineJob::Recipients(index) => {
                self.on_recipients(index);
                None
            }
            EngineJob::SmartCount { id, generation, count } => {
                self.on_smart_count(id, generation, count);
                None
            }
            EngineJob::ContactHistory { contact, addrs, found } => {
                self.on_contact_history(contact, addrs, found);
                None
            }
            EngineJob::ExchangeProbe(r) => self.wizard_on_exchange(id, r),
            EngineJob::OAuth(r) => self.wizard_on_oauth(id, r),
            EngineJob::ManualProbe { incoming, outgoing, saved } => {
                self.wizard_on_manual(id, incoming, outgoing, saved)
            }
            EngineJob::AccountTest(r) => {
                self.on_account_test(id, r);
                None
            }
            EngineJob::Day(s) => {
                self.on_day(id, *s);
                None
            }
            EngineJob::SharedMailbox(r) => self.on_shared_mailbox(id, r),
            EngineJob::WksSubmit { account, identity, found } => self.on_wks_submit(account, identity, found),
            EngineJob::Failed(t) => {
                self.day_job_failed(id);
                self.rows_job_done(id);
                if let Some(w) = self.wizard.as_mut()
                    && w.job == Some(id)
                {
                    w.job = None;
                    w.cancel = None;
                    // Del formulario manual no se sale (UX-4): se corrige y se vuelve a probar.
                    w.step = if w.step == WizardStep::Manual { WizardStep::Manual } else { WizardStep::Provider };
                    if let Some(m) = w.manual.as_mut() {
                        m.incoming_test = None;
                        m.outgoing_test = None;
                    }
                }
                Some(Notice::error(t))
            }
        }
    }

    /// Si la fila pedida ya no existe (p. ej. la conversación ahora la encabeza otro mensaje),
    /// busca la fila de su hilo.
    fn fix_focus_request(&mut self) {
        let Some(want) = self.focus_request else { return };
        if self.rows.iter().any(|r| r.id == want) {
            return;
        }
        let thread = self.envelope(want).and_then(|e| e.thread);
        let Some(t) = thread else { return };
        let ids: Vec<MessageId> = self.rows.iter().map(|r| r.id).take(5_000).collect();
        for rid in ids {
            if self.envelope(rid).and_then(|e| e.thread) == Some(t) {
                self.focus_request = Some(rid);
                return;
            }
        }
    }

    // ------------------------------------------------------------------ calendario, contactos…

    /// Calendarios.
    pub fn calendars(&self) -> &[Calendar] {
        &self.calendars
    }

    /// Apariciones de eventos en `[from, to)` (con caché por ventana).
    pub fn occurrences(&mut self, from: DateTime<Utc>, to: DateTime<Utc>) -> &[Occurrence] {
        let fresh = self.events_cache.as_ref().is_some_and(|(k, _)| *k == (from, to));
        if !fresh {
            let occ = self.occurrences_uncached(from, to);
            self.events_cache = Some(((from, to), occ));
        }
        self.events_cache.as_ref().map(|(_, v)| v.as_slice()).unwrap_or(&[])
    }

    /// Eventos de hoy (panel «Hoy»).
    pub fn today_events(&mut self) -> Vec<Occurrence> {
        let today = self.today();
        let from = self.zone.day_start(today);
        let to = self.zone.day_start(today + Duration::days(1));
        self.occurrences_uncached(from, to)
    }

    /// Expansión completa de RFC 5545 de `iuredesk-pim-sync` (excepciones, `RECURRENCE-ID`,
    /// zonas); si fallara, la expansión sencilla de [`crate::calendar::occurrences`].
    fn occurrences_uncached(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> Vec<Occurrence> {
        let color = |cal: iuredesk_model::CalendarId| {
            self.calendars.iter().find(|c| c.id == cal).and_then(|c| c.color).unwrap_or(0x3B82F6)
        };
        let tz = crate::time::user_tz(self.zone);
        match iuredesk_pim_sync::occurrences_between(&self.store, &[], from, to, tz) {
            Ok(list) => {
                let mut v: Vec<Occurrence> =
                    list.iter().map(|o| crate::calendar::from_pim(o, color(o.calendar), tz)).collect();
                v.sort_by_key(|o| o.start);
                crate::calendar::hide_mirrored(&mut v, &self.iure_calendars());
                v
            }
            Err(_) => {
                let events: Vec<CalEvent> = self.store.events_between(&[], from, to).unwrap_or_default();
                crate::calendar::occurrences(&events, from, to, |e| color(e.calendar))
            }
        }
    }

    /// Contactos de todas las libretas, por nombre.
    pub fn contacts(&mut self) -> &[Contact] {
        if self.contacts_cache.is_none() {
            let mut all = Vec::new();
            for b in self.store.address_books().unwrap_or_default() {
                all.extend(self.store.contacts(b.id).unwrap_or_default());
            }
            all.sort_by_key(|c| crate::sort_key(&c.full_name));
            self.photo_index = all
                .iter()
                .filter_map(|c| c.photo.map(|p| (c, p)))
                .flat_map(|(c, p)| c.emails.iter().map(move |e| (e.value.trim().to_lowercase(), p)))
                .filter(|(e, _)| !e.is_empty())
                .collect();
            self.contacts_cache = Some(all);
            self.dup_cache = None;
        }
        self.contacts_cache.as_deref().unwrap_or(&[])
    }

    /// Notas: fijadas primero, luego las más recientes.
    pub fn notes(&self) -> Vec<Note> {
        let mut n = self.store.notes().unwrap_or_default();
        n.sort_by(|a, b| b.pinned.cmp(&a.pinned).then(b.updated.cmp(&a.updated)));
        n
    }

    /// Listas de tareas.
    pub fn task_lists(&self) -> Vec<TaskList> {
        self.store.task_lists().unwrap_or_default()
    }

    /// Tareas de una lista: pendientes por vencimiento, luego las terminadas.
    pub fn tasks(&self, list: iuredesk_model::TaskListId) -> Vec<Task> {
        let mut t = self.store.tasks(list).unwrap_or_default();
        t.sort_by_key(|t| (t.is_done(), t.due.as_ref().map(|d| d.to_utc()), t.priority == 0, t.priority));
        t
    }

    /// Tareas pendientes que vencen hoy o antes (panel «Hoy»).
    pub fn due_tasks(&self) -> Vec<Task> {
        // P.13: por fecha local (la de una tarea de día completo es la suya, no su medianoche UTC).
        let today = self.today();
        let mut out: Vec<Task> = self
            .task_lists()
            .into_iter()
            .flat_map(|l| self.store.tasks(l.id).unwrap_or_default())
            .filter(|t| !t.is_done() && t.due.as_ref().is_some_and(|d| crate::today::due_date(d, self.zone) <= today))
            .collect();
        out.sort_by_key(|t| t.due.as_ref().map(|d| d.to_utc()));
        out
    }

    /// Marca o desmarca una tarea como terminada (con deshacer).
    pub fn toggle_task(&mut self, id: TaskId, lists: &[TaskList]) -> Result<Outcome> {
        let task = lists
            .iter()
            .flat_map(|l| self.store.tasks(l.id).unwrap_or_default())
            .find(|t| t.id == id)
            .ok_or_else(|| EngineError::Invalid("tarea inexistente".into()))?;
        let mut new = task.clone();
        if task.is_done() {
            new.status = TaskStatus::NeedsAction;
            new.completed = None;
            new.percent_complete = 0;
        } else {
            new.status = TaskStatus::Completed;
            new.completed = Some(self.now());
            new.percent_complete = 100;
        }
        self.write_task(&new)?;
        self.data_gen = self.data_gen.wrapping_add(1);
        let text = if new.is_done() {
            Text::new("Task completed", "Tarea terminada")
        } else {
            Text::new("Task reopened", "Tarea reabierta")
        };
        self.push_undo(text.clone(), vec![(Inverse::Task(Box::new(task)), None)]);
        Ok(Outcome::Notice(Notice { kind: NoticeKind::Success, text, undo: true, secs: None }))
    }

    /// Generación de los datos de PIM (cambia al editar tareas o cuentas): sirve de clave de caché.
    pub fn data_generation(&self) -> u64 {
        self.data_gen
    }

    // ------------------------------------------------------------------ asistente de alta

    /// Abre el asistente de alta.
    pub fn wizard_begin(&mut self) {
        if self.wizard.as_ref().is_none_or(|w| w.step == WizardStep::Done) {
            self.wizard = Some(Wizard::default());
        }
    }

    /// Cierra el asistente (cancela el inicio de sesión en curso).
    pub fn wizard_close(&mut self) {
        if let Some(w) = self.wizard.take()
            && let Some(c) = w.cancel
        {
            c.cancel();
        }
    }

    /// Vuelve al paso del correo.
    pub fn wizard_back(&mut self) {
        if let Some(w) = self.wizard.as_mut() {
            if let Some(c) = w.cancel.take() {
                c.cancel();
            }
            w.step = WizardStep::Email;
            w.flow = None;
            w.discovery = None;
            w.message = None;
            w.job = None;
            w.existing = None;
            w.oauth_issue = None;
            // UX-4: lo escrito (formulario manual, contraseña) se conserva para esta dirección;
            // `wizard_forget_other_email` lo descarta si se cambia la dirección.
            if let Some(m) = w.manual.as_mut() {
                m.incoming_test = None;
                m.outgoing_test = None;
            }
            if w.typed_for.is_none() {
                w.manual = None;
                w.password.clear();
            }
        }
    }

    /// Descarta el formulario manual y la contraseña si se escribieron para otra dirección, y
    /// recuerda la dirección actual como dueña de lo que se escriba ahora.
    pub(crate) fn wizard_forget_other_email(&mut self) {
        let Some(w) = self.wizard.as_mut() else { return };
        let email = w.email.trim().to_lowercase();
        if w.typed_for.as_ref().is_some_and(|e| *e != email) {
            w.manual = None;
            w.password.clear();
        }
        w.typed_for = Some(email);
    }

    /// Busca el proveedor del correo escrito (en segundo plano).
    pub fn wizard_detect(&mut self) {
        let Some(email) = self.wizard.as_ref().map(|w| w.email.trim().to_string()) else { return };
        if let Err(e) = iuredesk_autoconfig::EmailAddress::parse(&email) {
            if let Some(w) = self.wizard.as_mut() {
                w.message = Some(Notice::error(Text::new(
                    format!("That doesn't look like an email address ({e})."),
                    "Eso no parece una dirección de correo. Revisa que tenga la forma nombre@dominio.com.",
                )));
            }
            return;
        }
        if self.wizard_check_existing() {
            return;
        }
        self.wizard_forget_other_email();
        let job = self.bg.spawn(async move {
            let r = iuredesk_autoconfig::discover(&email).await.map(Box::new).map_err(|e| {
                Text::new(
                    format!("We couldn't look up your provider ({e}). Check your internet connection."),
                    format!("No pudimos consultar tu proveedor ({e}). Revisa tu conexión a internet."),
                )
            });
            JobOutput::Engine(EngineJob::Discovery(r))
        });
        if let Some(w) = self.wizard.as_mut() {
            w.step = WizardStep::Detecting;
            w.message = None;
            w.job = Some(job);
        }
    }

    fn wizard_on_discovery(
        &mut self,
        id: JobId,
        r: std::result::Result<Box<iuredesk_autoconfig::Discovery>, Text>,
    ) -> Option<Notice> {
        let w = self.wizard.as_mut().filter(|w| w.job == Some(id))?;
        w.job = None;
        match r {
            Ok(d) if !crate::onboarding::needs_manual(&d) => {
                self.wizard_apply_discovery(*d);
            }
            // Nada o solo suposiciones: al formulario manual, con lo que se haya encontrado.
            Ok(d) => {
                let found = d.best().is_some();
                w.discovery = Some(*d);
                self.wizard_manual();
                if let Some(w) = self.wizard.as_mut() {
                    w.message = Some(Notice::info(
                        if found {
                            "We couldn't confirm the mail servers for that address. Check the proposed ones and test the connection."
                        } else {
                            "We couldn't find the mail servers for that address. Enter them below (your provider has them) and test the connection."
                        },
                        if found {
                            "No pudimos confirmar los servidores de correo de esa dirección. Revisa los propuestos y prueba la conexión."
                        } else {
                            "No encontramos los servidores de correo de esa dirección. Escríbelos abajo (tu proveedor te los da) y prueba la conexión."
                        },
                    ));
                }
            }
            Err(t) => {
                self.wizard_manual();
                if let Some(w) = self.wizard.as_mut() {
                    w.message = Some(Notice::error(t));
                }
            }
        }
        None
    }

    /// Usa un descubrimiento ya hecho (p. ej. [`crate::onboarding::known_provider_discovery`]) y
    /// pasa a la tarjeta del proveedor.
    pub fn wizard_apply_discovery(&mut self, d: iuredesk_autoconfig::Discovery) {
        let settings = self.oauth_settings();
        let w = self.wizard.get_or_insert_with(Wizard::default);
        let flow = crate::onboarding::flow_for(d.kind);
        w.oauth_ready = match &flow {
            Flow::OAuth(p) => crate::onboarding::oauth_available(&settings, *p),
            _ => false,
        };
        if w.email.trim().is_empty() {
            w.email = d.email.clone();
        }
        w.flow = Some(flow);
        w.discovery = Some(d);
        w.step = WizardStep::Provider;
        w.message = None;
        w.oauth_issue = None;
    }

    /// Cambia a contraseña de app (cuando el OAuth no está disponible).
    pub fn wizard_use_app_password(&mut self) {
        if let Some(w) = self.wizard.as_mut() {
            w.flow = Some(Flow::AppPassword {
                help_url: match w.discovery.as_ref().map(|d| d.kind) {
                    Some(iuredesk_model::account::AccountKind::Gmail) => "https://myaccount.google.com/apppasswords",
                    _ => "https://account.microsoft.com/security",
                },
                steps: Text::new(
                    "1. Turn on two-step verification in your account.\n2. Create an app password named «IureDesk».\n3. Paste it below.",
                    "1. Activa la verificación en dos pasos en tu cuenta.\n2. Crea una contraseña de app llamada «IureDesk».\n3. Pégala aquí abajo.",
                ),
            });
            w.message = None;
        }
    }

    /// Prueba la conexión con la contraseña escrita y, si funciona, guarda la cuenta.
    pub fn wizard_test_and_save(&mut self) {
        let Some(w) = self.wizard.as_ref() else { return };
        if w.reauth.is_none()
            && let Some(d) = w.discovery.as_ref().filter(|d| d.kind == iuredesk_model::account::AccountKind::Exchange)
        {
            let d = d.clone();
            self.wizard_exchange(&d);
            return;
        }
        let reauth = w.reauth.clone();
        let cand = w.discovery.as_ref().and_then(|d| d.best()).cloned();
        if cand.is_none() && reauth.is_none() {
            return;
        }
        let auth = match w.flow {
            Some(Flow::AppPassword { .. }) => AuthMethod::AppPassword,
            _ => AuthMethod::Password,
        };
        let aid = match w.reserved {
            Some(a) => a,
            None => match self.store.new_account_id() {
                Ok(a) => a,
                Err(e) => {
                    if let Some(w) = self.wizard.as_mut() {
                        w.message = Some(Notice::error(Text::new(
                            format!("Could not prepare the account: {e}"),
                            format!("No se pudo preparar la cuenta: {e}"),
                        )));
                    }
                    return;
                }
            },
        };
        let account = match (reauth, cand) {
            (Some(a), _) => a,
            (None, Some(cand)) => {
                crate::onboarding::build_account(new_account_key(aid), &w.name, w.email.trim(), &cand, auth)
            }
            (None, None) => return,
        };
        let password = w.password.clone();
        let secrets = Arc::clone(&self.secrets);
        let acc = account.clone();
        let job = self.bg.spawn(async move {
            let r = async {
                iuredesk_accounts::test_incoming(&acc.incoming, &password)
                    .await
                    .map_err(|e| crate::onboarding::probe_text(&e))?;
                iuredesk_accounts::test_outgoing(&acc.outgoing, &password)
                    .await
                    .map_err(|e| crate::onboarding::probe_text(&e))?;
                let (id, pw) = (acc.id.clone(), password.clone());
                tokio::task::spawn_blocking(move || secrets.set(&id, SecretPurpose::Incoming, &pw))
                    .await
                    .map_err(|e| Text::new(e.to_string(), e.to_string()))?
                    .map_err(|e| {
                        Text::new(
                            format!("The connection works, but the password could not be saved in the system keyring: {e}"),
                            format!("La conexión funciona, pero no se pudo guardar la contraseña en el llavero del sistema: {e}"),
                        )
                    })?;
                Ok(())
            }
            .await;
            JobOutput::Engine(EngineJob::Probe(r))
        });
        if let Some(w) = self.wizard.as_mut() {
            w.reserved = Some(aid);
            w.saved = Some(account);
            w.step = WizardStep::Working;
            w.message = None;
            w.job = Some(job);
        }
    }

    /// «Exchange de tu empresa» (F8.3): con el correo y la contraseña, la URL de EWS conocida o la
    /// que dé Autodiscover; la primera que funciona se guarda con la contraseña.
    fn wizard_exchange(&mut self, d: &iuredesk_autoconfig::Discovery) {
        let Some(w) = self.wizard.as_ref() else { return };
        let aid = match w.reserved.map(Ok).unwrap_or_else(|| self.store.new_account_id()) {
            Ok(a) => a,
            Err(e) => {
                if let Some(w) = self.wizard.as_mut() {
                    w.message = Some(Notice::error(Text::new(
                        format!("Could not prepare the account: {e}"),
                        format!("No se pudo preparar la cuenta: {e}"),
                    )));
                }
                return;
            }
        };
        let (email, name, password) = (w.email.trim().to_string(), w.name.clone(), w.password.clone());
        let autodiscover = d.exchange.as_ref().map(|h| h.autodiscover.clone()).unwrap_or_default();
        let hint = crate::onboarding::exchange_candidate(d)
            .map(|c| c.incoming.host.clone())
            .or_else(|| d.exchange.as_ref().and_then(|h| h.ews_url.clone()));
        let secrets = Arc::clone(&self.secrets);
        let key = new_account_key(aid);
        let job = self.bg.spawn(async move {
            let r = async {
                let opts = iuredesk_accounts::ProbeOptions::default();
                let found = tokio::time::timeout(
                    std::time::Duration::from_secs(90),
                    iuredesk_accounts::discover_exchange(&email, &email, &password, &autodiscover, hint.as_deref(), opts),
                )
                .await
                .unwrap_or(Err(iuredesk_accounts::ProbeError::Timeout));
                let server = found.map_err(|e| {
                    // Lo que no es la contraseña se arregla con el servidor o el usuario a mano.
                    let manual = !matches!(e, iuredesk_accounts::ProbeError::AuthFailed(_));
                    let mut t = crate::onboarding::probe_text(&e);
                    if !manual {
                        t = Text::new(
                            format!("{} If your organization uses DOMAIN\\user, use “Set up manually”.", t.en),
                            format!("{} Si tu organización usa DOMINIO\\usuario, usa «Configurar manualmente».", t.es),
                        );
                    }
                    (t, manual)
                })?;
                let account = crate::onboarding::exchange_account(key, &name, &email, server);
                let (id, pw) = (account.id.clone(), password.clone());
                tokio::task::spawn_blocking(move || secrets.set(&id, SecretPurpose::Incoming, &pw))
                    .await
                    .map_err(|e| (Text::new(e.to_string(), e.to_string()), false))?
                    .map_err(|e| {
                        (
                            Text::new(
                                format!("The connection works, but the password could not be saved in the system keyring: {e}"),
                                format!("La conexión funciona, pero no se pudo guardar la contraseña en el llavero del sistema: {e}"),
                            ),
                            false,
                        )
                    })?;
                Ok(Box::new(account))
            }
            .await;
            JobOutput::Engine(EngineJob::ExchangeProbe(r))
        });
        if let Some(w) = self.wizard.as_mut() {
            w.reserved = Some(aid);
            w.saved = None;
            w.step = WizardStep::Working;
            w.message = None;
            w.job = Some(job);
        }
    }

    /// F8.3: ¿el Exchange de la organización que se encontró acepta su inicio de sesión de
    /// Microsoft (autenticación moderna híbrida)? Entonces el asistente lo ofrece.
    pub fn wizard_exchange_modern(&self) -> bool {
        self.wizard
            .as_ref()
            .filter(|w| w.reauth.is_none())
            .and_then(|w| w.discovery.as_ref())
            .and_then(|d| d.exchange.as_ref())
            .is_some_and(|h| h.modern_auth)
    }

    /// F8.3: «Iniciar sesión con Microsoft» para el Exchange local (híbrido) de la organización.
    pub fn wizard_exchange_oauth(&mut self) {
        let mut settings = self.oauth_settings();
        let tenant = self
            .wizard
            .as_ref()
            .and_then(|w| w.discovery.as_ref())
            .and_then(|d| d.exchange.as_ref())
            .and_then(|h| h.tenant.clone());
        // Una cuenta de trabajo: su inquilino si se conoce; si no, «organizaciones».
        if matches!(
            settings.microsoft_tenant,
            iuredesk_oauth::MicrosoftTenant::Common | iuredesk_oauth::MicrosoftTenant::Consumers
        ) {
            settings.microsoft_tenant = match tenant {
                Some(t) => iuredesk_oauth::MicrosoftTenant::Id(t),
                None => iuredesk_oauth::MicrosoftTenant::Organizations,
            };
        }
        self.wizard_exchange_oauth_with(settings.microsoft(), None, iuredesk_oauth::DEFAULT_LOGIN_TIMEOUT);
    }

    /// [`Session::wizard_exchange_oauth`] con la configuración, el «navegador» y el tiempo de
    /// espera dados (pruebas contra un Entra y un Exchange falsos).
    #[doc(hidden)]
    pub fn wizard_exchange_oauth_with(
        &mut self,
        cfg: std::result::Result<iuredesk_oauth::ProviderConfig, iuredesk_oauth::Error>,
        open: Option<Arc<dyn Fn(&str) + Send + Sync>>,
        timeout: std::time::Duration,
    ) {
        let Some(w) = self.wizard.as_ref() else { return };
        let Some(d) = w.discovery.clone() else { return };
        let url = crate::onboarding::exchange_candidate(&d)
            .map(|c| c.incoming.host.clone())
            .or_else(|| d.exchange.as_ref().and_then(|h| h.ews_url.clone()));
        let Some(url) = url else {
            if let Some(w) = self.wizard.as_mut() {
                w.message = Some(Notice::error(Text::new(
                    "Your organization's Exchange didn't say its address. Use “Set up manually” with the server your IT gives you.",
                    "El Exchange de tu organización no dijo su dirección. Usa «Configurar manualmente» con el servidor que te dé TI.",
                )));
            }
            return;
        };
        let aid = match w.reserved.map(Ok).unwrap_or_else(|| self.store.new_account_id()) {
            Ok(a) => a,
            Err(_) => return,
        };
        let (email, name) = (w.email.trim().to_string(), w.name.clone());
        let server = iuredesk_model::account::ServerConfig {
            protocol: iuredesk_model::account::Protocol::Ews,
            host: url.clone(),
            port: 443,
            security: iuredesk_model::account::Security::Tls,
            auth: AuthMethod::OAuth2 { provider: OAuthProvider::Microsoft },
            username: email.clone(),
        };
        let mut account = crate::onboarding::exchange_account(new_account_key(aid), &name, &email, server);
        account.incoming.auth = AuthMethod::OAuth2 { provider: OAuthProvider::Microsoft };
        account.outgoing.auth = AuthMethod::OAuth2 { provider: OAuthProvider::Microsoft };
        let secrets = Arc::clone(&self.secrets);
        let cancel = iuredesk_oauth::CancellationToken::new();
        let token = cancel.clone();
        let link = Arc::clone(&w.oauth_link);
        if let Ok(mut g) = link.lock() {
            *g = None;
        }
        let job = self.bg.spawn(async move {
            let r = async {
                let fail = |e: iuredesk_oauth::Error| (crate::onboarding::oauth_failure(&e, OAuthProvider::Microsoft).text, false);
                let cfg = cfg.and_then(|c| c.for_exchange(&url)).map_err(fail)?;
                let http = iuredesk_oauth::http_client().map_err(fail)?;
                let pending = iuredesk_oauth::start_login(&cfg, Some(&email)).await.map_err(fail)?;
                if let Ok(mut g) = link.lock() {
                    *g = Some(pending.authorize_url().to_string());
                }
                match &open {
                    Some(f) => f(pending.authorize_url()),
                    None => pending.open_browser().map_err(fail)?,
                }
                let tokens = pending.finish(&http, timeout, &token).await.map_err(fail)?;
                // Que el Exchange acepte el token antes de guardar nada.
                iuredesk_accounts::probe_ews_token(&url, &tokens.access_token, iuredesk_accounts::ProbeOptions::default())
                    .await
                    .map_err(|e| {
                        let t = crate::onboarding::probe_text(&e);
                        (
                            Text::new(
                                format!("{} Your organization's Exchange didn't accept the Microsoft sign-in; your IT may need to enable modern authentication for it.", t.en),
                                format!("{} El Exchange de tu organización no aceptó el inicio de sesión de Microsoft; quizá TI tenga que activarle la autenticación moderna.", t.es),
                            ),
                            false,
                        )
                    })?;
                iuredesk_oauth::TokenManager::new(http, secrets)
                    .store_login_for(&account.id, &tokens, iuredesk_oauth::TokenAudience::Ews)
                    .await
                    .map_err(fail)?;
                Ok(Box::new(account))
            }
            .await;
            JobOutput::Engine(EngineJob::ExchangeProbe(r))
        });
        if let Some(w) = self.wizard.as_mut() {
            w.reserved = Some(aid);
            w.saved = None;
            w.cancel = Some(cancel);
            w.step = WizardStep::Working;
            w.message = None;
            w.job = Some(job);
        }
    }

    fn wizard_on_exchange(&mut self, id: JobId, r: std::result::Result<Box<Account>, (Text, bool)>) -> Option<Notice> {
        let w = self.wizard.as_mut().filter(|w| w.job == Some(id))?;
        match r {
            Ok(account) => {
                w.saved = Some(*account);
                self.wizard_on_probe(id, Ok(()), false)
            }
            Err((t, true)) => {
                // Al formulario manual con Exchange ya elegido: falta el servidor o el usuario.
                self.wizard_manual();
                if let Some(w) = self.wizard.as_mut() {
                    w.message = Some(Notice::error(t));
                }
                None
            }
            Err((t, false)) => self.wizard_on_probe(id, Err(t), false),
        }
    }

    /// «Continuar con Google/Microsoft»: abre el navegador y espera el permiso.
    pub fn wizard_oauth(&mut self) {
        let Some(Flow::OAuth(provider)) = self.wizard.as_ref().and_then(|w| w.flow.clone()) else { return };
        let settings = self.oauth_settings();
        let cfg = match provider {
            OAuthProvider::Google => settings.google(),
            OAuthProvider::Microsoft => settings.microsoft(),
        };
        self.wizard_oauth_with(cfg, None, iuredesk_oauth::DEFAULT_LOGIN_TIMEOUT);
    }

    /// [`Session::wizard_oauth`] con la configuración, el «navegador» y el tiempo de espera dados
    /// (pruebas contra un proveedor falso). `open` recibe la URL de autorización; `None` abre el
    /// navegador del sistema.
    #[doc(hidden)]
    pub fn wizard_oauth_with(
        &mut self,
        cfg: std::result::Result<iuredesk_oauth::ProviderConfig, iuredesk_oauth::Error>,
        open: Option<Arc<dyn Fn(&str) + Send + Sync>>,
        timeout: std::time::Duration,
    ) {
        let Some(w) = self.wizard.as_ref() else { return };
        let Some(Flow::OAuth(provider)) = w.flow.clone() else { return };
        let reauth = w.reauth.clone();
        let cand = w.discovery.as_ref().and_then(|d| d.best()).cloned();
        let aid = match w.reserved.map(Ok).unwrap_or_else(|| self.store.new_account_id()) {
            Ok(a) => a,
            Err(_) => return,
        };
        let account = match (reauth, cand) {
            (Some(a), _) => a,
            (None, Some(cand)) => crate::onboarding::build_account(
                new_account_key(aid),
                &w.name,
                w.email.trim(),
                &cand,
                AuthMethod::OAuth2 { provider },
            ),
            (None, None) => return,
        };
        let hint = w.email.trim().to_string();
        let secrets = Arc::clone(&self.secrets);
        let cancel = iuredesk_oauth::CancellationToken::new();
        let token = cancel.clone();
        let id = account.id.clone();
        let link = Arc::clone(&w.oauth_link);
        if let Ok(mut g) = link.lock() {
            *g = None;
        }
        // F8.3: volver a entrar en un Exchange local híbrido pide el permiso de *su* servidor y el
        // token es de EWS.
        let exchange = account.incoming.protocol == iuredesk_model::account::Protocol::Ews;
        let cfg =
            if exchange { cfg.and_then(|c| c.for_exchange(&iuredesk_oauth::exchange_server(&account))) } else { cfg };
        let audience = if exchange { iuredesk_oauth::TokenAudience::Ews } else { iuredesk_oauth::TokenAudience::Mail };
        let admin_link = cfg.as_ref().ok().and_then(iuredesk_oauth::ProviderConfig::admin_consent_url);
        let job = self.bg.spawn(async move {
            let r = async {
                let cfg = cfg?;
                let http = iuredesk_oauth::http_client()?;
                let pending = iuredesk_oauth::start_login(&cfg, Some(&hint)).await?;
                if let Ok(mut g) = link.lock() {
                    *g = Some(pending.authorize_url().to_string());
                }
                match &open {
                    Some(f) => f(pending.authorize_url()),
                    None => pending.open_browser()?,
                }
                let tokens = pending.finish(&http, timeout, &token).await?;
                iuredesk_oauth::TokenManager::new(http, secrets).store_login_for(&id, &tokens, audience).await?;
                Ok(())
            }
            .await
            .map_err(|e: iuredesk_oauth::Error| {
                let mut f = crate::onboarding::oauth_failure(&e, provider);
                if f.issue == crate::onboarding::OAuthIssue::AdminBlocked {
                    f.admin_link = admin_link;
                }
                f
            });
            JobOutput::Engine(EngineJob::OAuth(r))
        });
        if let Some(w) = self.wizard.as_mut() {
            w.reserved = Some(aid);
            w.saved = Some(account);
            w.cancel = Some(cancel);
            w.step = WizardStep::Working;
            w.message = None;
            w.oauth_issue = None;
            w.oauth_admin_link = None;
            w.job = Some(job);
        }
    }

    pub(crate) fn wizard_on_probe(
        &mut self,
        id: JobId,
        r: std::result::Result<(), Text>,
        oauth: bool,
    ) -> Option<Notice> {
        let w = self.wizard.as_mut().filter(|w| w.job == Some(id))?;
        w.job = None;
        w.cancel = None;
        match r {
            Ok(()) => {
                let account = w.saved.clone()?;
                let aid = w.reserved?;
                w.password.clear();
                // Tras volver a iniciar sesión con OAuth, el token de acceso en memoria es el
                // anterior (quizá sin el permiso nuevo, p. ej. contactos): se descarta para que la
                // sincronización pida uno con los permisos recién otorgados.
                if oauth && let Some(t) = &self.live.tokens {
                    t.invalidate(&account.id);
                }
                match self.finish_account(&account, aid) {
                    Ok(()) => {
                        if let Some(w) = self.wizard.as_mut() {
                            w.step = WizardStep::Done;
                        }
                        Some(Notice::success(
                            format!("{} is ready", account.email),
                            format!("{} está lista", account.email),
                        ))
                    }
                    Err(e) => {
                        if let Some(w) = self.wizard.as_mut() {
                            w.step = WizardStep::Provider;
                            w.message = Some(Notice::error(e.text()));
                        }
                        None
                    }
                }
            }
            Err(t) => {
                w.step = WizardStep::Provider;
                w.message = Some(Notice::error(t));
                None
            }
        }
    }

    /// Guarda la cuenta (lista de cuentas + etiqueta y carpetas estándar en el almacén).
    fn finish_account(&mut self, account: &Account, aid: AccountId) -> Result<()> {
        if let Some(st) = &self.account_store {
            st.upsert(account.clone()).map_err(|e| EngineError::Io(e.to_string()))?;
        }
        // La sincronización usará este mismo id local (etiqueta y carpetas de abajo).
        iuredesk_sync::state::bind_account(&self.store, &account.id, aid)
            .map_err(|e| EngineError::Store(e.to_string()))?;
        self.store
            .put_account_label(&AccountLabel {
                id: aid,
                name: account.display_name.clone(),
                email: account.email.clone(),
            })
            .map_err(store_err)?;
        let es = crate::lang::spanish();
        for (role, en, esn, path) in [
            (FolderRole::Inbox, "Inbox", "Bandeja de entrada", "INBOX"),
            (FolderRole::Sent, "Sent", "Enviados", "Sent"),
            (FolderRole::Drafts, "Drafts", "Borradores", "Drafts"),
            (FolderRole::Archive, "Archive", "Archivo", "Archive"),
            (FolderRole::Junk, "Junk", "No deseado", "Junk"),
            (FolderRole::Trash, "Trash", "Papelera", "Trash"),
        ] {
            if self.role_folder(aid, role).is_none() {
                self.store
                    .put_folder(&Folder {
                        account: aid,
                        name: if es { esn.into() } else { en.into() },
                        remote_path: path.into(),
                        role,
                        ..Default::default()
                    })
                    .map_err(store_err)?;
            }
        }
        self.reload_accounts()?;
        self.rebuild_rows();
        // Empieza a sincronizar ya (y a poder enviar desde ella).
        if let Some(st) = self.live.status.get_mut(&aid) {
            *st = AccountSync::Starting;
        }
        self.restart_sync();
        self.refresh_transports();
        Ok(())
    }

    /// La cuenta que acaba de dar de alta el asistente (para mostrar su avance).
    pub fn wizard_account(&self) -> Option<AccountId> {
        self.wizard.as_ref().and_then(|w| w.reserved)
    }
}

/// Identificador único de una cuenta nueva (`acct<N>-<marca>`): el número es su id local y la
/// marca evita que dos carpetas de datos distintas (`IUREDESK_DATA_DIR`) compartan entradas del
/// llavero.
fn new_account_key(aid: AccountId) -> String {
    let nanos =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or_default();
    let mix = (nanos as u64) ^ u64::from(std::process::id()).rotate_left(32);
    format!("acct{}-{:08x}", aid.get(), mix & 0xffff_ffff)
}

/// Agrupa por conversación: la primera aparición (la más reciente) de cada hilo representa a la
/// conversación; `count` es el total de mensajes del hilo.
/// Si el almacén falla, la lista queda sin agrupar (mejor que vacía).
pub fn group_conversations(store: &Store, order: &[MessageId]) -> Vec<ListRow> {
    match store.group_by_thread(order) {
        Ok(v) => v.into_iter().map(|(id, count)| ListRow { id, count }).collect(),
        Err(_) => order.iter().map(|&id| ListRow { id, count: 1 }).collect(),
    }
}

/// Orden de las carpetas en la barra lateral.
pub fn role_rank(r: FolderRole) -> u8 {
    match r {
        FolderRole::Inbox => 0,
        FolderRole::Drafts => 1,
        FolderRole::Sent => 2,
        FolderRole::Archive => 3,
        FolderRole::Junk => 4,
        FolderRole::Trash => 5,
        FolderRole::Custom => 6,
    }
}

/// Nombre de un favorito.
pub fn role_label(r: FolderRole) -> &'static str {
    match r {
        FolderRole::Inbox => crate::lang::pick("Inbox", "Entrada"),
        FolderRole::Sent => crate::lang::pick("Sent", "Enviados"),
        FolderRole::Drafts => crate::lang::pick("Drafts", "Borradores"),
        FolderRole::Trash => crate::lang::pick("Trash", "Papelera"),
        FolderRole::Junk => crate::lang::pick("Junk", "No deseado"),
        FolderRole::Archive => crate::lang::pick("Archive", "Archivo"),
        FolderRole::Custom => crate::lang::pick("Folder", "Carpeta"),
    }
}
