//! Iurefficient en la sesión (F3.1): conexión con la sesión compartida de la suite (o inicio de
//! sesión con TOTP), panel contextual del mensaje (consulta en segundo plano, con espera y
//! caché), acciones del panel (vincular, crear lead/ticket/tarea, responder por la dirección de la
//! oportunidad), avisos y menciones con consulta periódica y espera creciente, y la agenda y las
//! tareas propias de la instancia copiadas en el almacén como calendario y lista «Iurefficient».
//!
//! Nada bloquea la interfaz: la red corre en el runtime de fondo y avisa por un canal propio que
//! [`Session::poll`] atiende. Sin instancia o sin red, el panel muestra lo que se recuerda
//! localmente (vínculos en el almacén y la última consulta).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use chrono::{DateTime, NaiveDate, Utc};
use iuredesk_accounts::iurefficient::{
    IurefficientStatus, KeyringVault, SharedVault, iurefficient_session_with, shared_entry_user,
};
use iuredesk_model::account::Identity;
use iuredesk_model::{
    AccountId, Calendar, Event as CalEvent, EventId, EventTime, FolderRole, Mailbox, MessageEnvelope, MessageId, Task,
    TaskId, TaskList, TaskListId, TaskStatus,
};
use iuredesk_store::EmailLink;
use iurefficient_connect::Account;
use iurefficient_connect::pim::CrmReplyAddress;
use iurefficient_connect::rest::{Login, Session as Remote};

use super::{Event, Notice, Outcome, Session};
use crate::iure::{
    self, Agenda, ContextQuery, EmailDigest, Feed, IureContext, IureError, IureStatus, LeadForm, LinkOptions,
    LinkTarget, TaskForm, TicketForm,
};
use crate::lang::Text;

/// Espera antes de consultar el contexto del mensaje enfocado (recorrer la lista no consulta).
const DEBOUNCE: Duration = Duration::from_millis(350);
/// Vigencia del contexto en caché.
const CONTEXT_TTL: Duration = Duration::from_secs(300);
/// Tras un fallo, cuándo se vuelve a consultar el mismo mensaje.
const CONTEXT_RETRY: Duration = Duration::from_secs(60);
/// Entradas de caché de contexto.
const CONTEXT_CACHE: usize = 256;
/// F7.1: consulta previa de remitentes de la bandeja de entrada: una cada tanto, nunca dos a la
/// vez, de los mensajes más recientes, y tras un fallo se espera bastante.
const PREFETCH_EVERY: Duration = Duration::from_secs(4);
const PREFETCH_AFTER_ERROR: Duration = Duration::from_secs(10 * 60);
/// Mensajes recientes (de todas las bandejas de entrada) que se miran.
const PREFETCH_RECENT: usize = 40;
/// Remitentes distintos consultados como mucho por sesión de Iurefficient.
const PREFETCH_MAX: usize = 150;
/// Cada cuánto se copia la agenda de la instancia.
const AGENDA_EVERY: Duration = Duration::from_secs(15 * 60);
/// Espera máxima entre consultas de avisos tras fallos seguidos.
const MAX_BACKOFF: Duration = Duration::from_secs(30 * 60);
/// Ventana de la agenda que se copia (días antes y después de hoy).
const AGENDA_PAST_DAYS: i64 = 30;
const AGENDA_FUTURE_DAYS: i64 = 180;
/// Ruta remota del calendario y de la lista de tareas de la instancia de antes de F9.4 (fuente
/// propia, distinta de las de `pim-sync`). Desde F9.4 cada instancia tiene las suyas
/// ([`iure::calendar_path`], [`iure::tasks_path`]); para reconocer cualquiera se usan
/// [`iure::is_calendar_path`] e [`iure::is_tasks_path`].
pub const IURE_CALENDAR_PATH: &str = iure::LEGACY_CALENDAR_PATH;
pub const IURE_TASKS_PATH: &str = iure::LEGACY_TASKS_PATH;
/// Clave del almacén con el id de cuenta reservado para la fuente «Iurefficient» de antes de F9.4;
/// desde F9.4, una por instancia ([`account_key`]).
const ACCOUNT_KEY: &str = "iurefficient:account";
/// F9.4: instancia que adoptó lo de antes de F9.4 (vínculos, calendario, lista y cuenta). Sin esta
/// marca, la primera instancia que se conecta lo adopta.
const LEGACY_OWNER_KEY: &str = "iurefficient:legacy-owner";
/// Color del calendario «Iurefficient».
const IURE_COLOR: u32 = 0x0F766E;
const APP: &str = "IureDesk";

/// Cómo conectar con Iurefficient.
#[derive(Clone)]
pub enum IureSetup {
    /// Sesión compartida de la suite (cuenta activa + llavero del sistema).
    System,
    /// Una cuenta y un llavero dados (pruebas).
    With { account: Account, vault: Arc<dyn SharedVault> },
    /// Respuestas de ejemplo sin red (`--sample`, capturas).
    Sample,
    /// F9.5: varias cuentas y un llavero dados (pruebas): la primera es la principal.
    Several { accounts: Vec<Account>, vault: Arc<dyn SharedVault> },
}

impl std::fmt::Debug for IureSetup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IureSetup::System => f.write_str("System"),
            IureSetup::With { account, .. } => write!(f, "With({})", account.host()),
            IureSetup::Sample => f.write_str("Sample"),
            IureSetup::Several { accounts, .. } => {
                write!(f, "Several({})", accounts.iter().map(Account::host).collect::<Vec<_>>().join(", "))
            }
        }
    }
}

/// Clave del almacén con el id de cuenta de la fuente «Iurefficient» de una instancia.
fn account_key(host: &str) -> String {
    format!("{ACCOUNT_KEY}:{host}")
}

#[derive(Clone)]
enum Backend {
    None,
    Sample,
    Live(Arc<Remote>),
}

/// Estado del inicio de sesión (diálogo de Ajustes → Iurefficient).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoginState {
    pub busy: bool,
    /// Falta el código de verificación en dos pasos.
    pub needs_totp: bool,
    pub error: Option<Text>,
    /// F9.6: el último inicio de sesión terminó bien (la UI cierra el formulario).
    pub done: bool,
}

/// F9.6: una instancia de Iurefficient de las conectadas o registradas, para Ajustes y la paleta.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IureInstance {
    /// `host[:puerto]`.
    pub host: String,
    pub email: String,
    /// Alias que eligió el usuario; vacío = se muestra el host.
    pub alias: String,
    /// La principal: el panel, vincular y crear van a ella.
    pub primary: bool,
    pub status: IureStatus,
}

impl IureInstance {
    /// Nombre para mostrar: el alias o, sin él, el host.
    pub fn label(&self) -> &str {
        if self.alias.trim().is_empty() { &self.host } else { self.alias.trim() }
    }
}

/// Propuestas de lead en curso para un mensaje.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeadSuggestions {
    Loading,
    Ready(Vec<LeadForm>),
    Failed(Text),
}

/// P.17: respuestas de la base de conocimiento para un mensaje.
#[derive(Clone, Debug, PartialEq)]
pub enum KbState {
    Loading,
    Ready(iure::KbAnswers),
    Failed(Text),
}

/// Qué respuesta de la base de conocimiento se usa.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KbPick {
    /// Solución de un ticket parecido (índice en `suggestions`).
    Solution(usize),
    /// Respuesta predefinida (índice en `templates`).
    Template(usize),
}

/// Lo que el panel contextual muestra de un mensaje.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct IurePanel {
    pub status: IureStatus,
    /// Lo que sabe la instancia (o lo último que supo).
    pub context: Option<IureContext>,
    /// Consulta en curso.
    pub loading: bool,
    /// Por qué no hay contexto fresco.
    pub error: Option<Text>,
    /// Vínculos recordados localmente.
    pub links: Vec<EmailLink>,
    /// El mensaje tiene `Message-ID` (sin él no se puede vincular).
    pub linkable: bool,
    /// F9.6: instancia a la que van el panel y sus acciones (`host`), con varias conectadas.
    pub instance: Option<String>,
    /// F9.6: instancias conectadas entre las que elegir (`host`, nombre); vacío con una sola.
    pub instances: Vec<(String, String)>,
}

impl IurePanel {
    /// `false` = sin sesión de Iurefficient: el panel no se muestra.
    pub fn visible(&self) -> bool {
        matches!(
            self.status,
            IureStatus::Ready { .. }
                | IureStatus::Offline { .. }
                | IureStatus::TermsRequired { .. }
                | IureStatus::Expired { .. }
        )
    }
}

enum CtxEntry {
    Ready(IureContext, Instant),
    Failed(Option<IureContext>, Text, Instant),
}

enum LoginMsg {
    Done { session: Arc<Remote>, name: Option<String>, email: String },
    NeedsTotp { session: Arc<Remote>, token: String },
    Failed(Text),
}

enum Msg {
    Connected {
        status: IurefficientStatus,
        session: Option<Arc<Remote>>,
    },
    Context {
        key: String,
        result: Result<IureContext, IureError>,
    },
    Targets {
        query: String,
        /// F9: de qué búsqueda es (la del panel, todas las instancias o una).
        scope: String,
        /// F9: instancia que contesta (`None` = la del panel).
        host: Option<String>,
        result: Result<Vec<LinkTarget>, IureError>,
    },
    Feed(Result<Feed, IureError>),
    Agenda {
        result: Result<Agenda, IureError>,
        user: Option<String>,
    },
    Done {
        message_id: String,
        result: Result<Vec<EmailLink>, IureError>,
        done: Text,
    },
    Leads {
        message: MessageId,
        result: Result<Vec<LeadForm>, IureError>,
    },
    /// P.17: soluciones y respuestas predefinidas para contestar un mensaje.
    Kb {
        message: MessageId,
        result: Result<iure::KbAnswers, IureError>,
    },
    /// P.17: el registro de uso de una solución (solo importa si falla la conexión).
    KbUsed(Result<(), IureError>),
    Login(LoginMsg),
    Reply {
        message: MessageId,
        result: Result<Option<CrmReplyAddress>, IureError>,
    },
    Plain(Result<Text, IureError>),
    /// F9: como `Plain`, de algo que se pidió a la instancia `host` (`None` = la principal).
    PlainOf {
        host: Option<String>,
        result: Result<Text, IureError>,
    },
    /// UX-32: cómo llama la instancia a los casos («proyecto», «expediente»…).
    Terms(Result<(String, String), IureError>),
    /// Compromisos de una minuta.
    Commitments {
        doc: String,
        result: Result<(Vec<iurefficient_connect::api::Commitment>, Option<String>), IureError>,
    },
    /// Tareas creadas con los compromisos.
    CommitmentsApplied {
        doc: String,
        result: Result<u64, IureError>,
    },
    /// F9.5: otra instancia (no la principal) restauró su sesión, o no pudo.
    ExtraConnected {
        host: String,
        status: IurefficientStatus,
        session: Option<Arc<Remote>>,
    },
    /// F9.5: avisos de otra instancia.
    ExtraFeed {
        host: String,
        result: Result<Feed, IureError>,
    },
    /// F9.5: agenda y tareas de otra instancia.
    ExtraAgenda {
        host: String,
        result: Result<Agenda, IureError>,
        user: Option<String>,
    },
    /// La minuta de una transcripción, redactada por la instancia.
    Minutes {
        note: iuredesk_model::NoteId,
        job: MinutesJob,
        result: Result<iure::MinutesDoc, IureError>,
    },
}

/// Lo que hace falta para guardar la minuta junto a su transcripción.
#[derive(Clone, Debug)]
struct MinutesJob {
    /// Carpeta de la transcripción (ahí va la minuta).
    folder: String,
    /// Título de la reunión.
    title: String,
    /// Encabezado de la transcripción (grabación, cita, participantes), si lo tiene.
    header: Option<String>,
    /// F9: instancia que redacta la minuta (ahí quedan el documento y sus compromisos).
    instance: Option<String>,
}

/// F9: destinos que se guardan de una búsqueda en varias instancias como mucho.
const MAX_TARGETS: usize = 120;
/// F9: búsqueda de destinos del panel de un correo (la instancia elegida para su cuenta).
const SCOPE_FOCUS: &str = "focus";
/// F9: búsqueda de destinos en todas las instancias conectadas.
const SCOPE_ALL: &str = "all";

/// F9.5: otras instancias conectadas a la vez como mucho (además de la principal).
const MAX_EXTRAS: usize = 8;

/// F9.7: cada cuánto se relee el registro compartido de cuentas (lo cambian otras apps).
const REGISTRY_TTL: Duration = Duration::from_secs(5);

/// F9.6: separa el host de la clave de contexto de otra instancia (`host#correo|casos`).
const CTX_HOST_SEP: char = '#';

/// F9.6: instancias que se listan en Ajustes como mucho (las del registro incluidas).
const MAX_ACCOUNTS_SHOWN: usize = 32;

/// F9.5: una instancia conectada además de la principal. El panel y las acciones van a la
/// principal; de estas se copian la agenda y las tareas y se leen los avisos, cada una con su
/// propia espera tras fallos.
struct Extra {
    host: String,
    status: IureStatus,
    session: Option<Arc<Remote>>,
    feed: Feed,
    feed_next: Option<Instant>,
    feed_busy: bool,
    feed_failures: u32,
    agenda_next: Option<Instant>,
    agenda_busy: bool,
    user_id: Option<String>,
}

impl Extra {
    fn new(host: String, status: IureStatus, session: Option<Arc<Remote>>) -> Self {
        let now = session.as_ref().map(|_| Instant::now());
        Extra {
            host,
            status,
            session,
            feed: Feed::default(),
            feed_next: now,
            feed_busy: false,
            feed_failures: 0,
            agenda_next: now,
            agenda_busy: false,
            user_id: None,
        }
    }

    fn live(&self) -> Option<Arc<Remote>> {
        self.session.as_ref().filter(|_| self.status.is_ready()).map(Arc::clone)
    }

    /// Espera tras `failures` fallos seguidos (doble cada vez, con tope).
    fn backoff(every: Duration, failures: u32) -> Duration {
        every.saturating_mul(1u32 << failures.min(5)).min(MAX_BACKOFF)
    }

    /// Un error de esta instancia: sin red o con la sesión vencida deja de consultarse hasta
    /// volver a conectar (la principal no se entera).
    fn on_error(&mut self, e: &IureError) {
        let email = self.status.email().unwrap_or_default().to_string();
        match e {
            IureError::Expired => {
                self.status = IureStatus::Expired { host: self.host.clone(), email };
                self.session = None;
            }
            IureError::Terms => self.status = IureStatus::TermsRequired { host: self.host.clone(), email },
            IureError::Offline(_) | IureError::Server(_) => {}
        }
    }
}

/// Parte Iurefficient de la sesión.
pub(crate) struct Iure {
    setup: Option<IureSetup>,
    backend: Backend,
    status: IureStatus,
    who: Option<(String, String, Option<String>)>,
    generation: u64,
    tx: Sender<(u64, Msg)>,
    rx: Receiver<(u64, Msg)>,
    contexts: HashMap<String, CtxEntry>,
    want: Option<(String, ContextQuery, Instant)>,
    inflight: HashSet<String>,
    links_gen: u64,
    links_cache: Option<(String, u64, Vec<EmailLink>)>,
    targets: (String, Vec<LinkTarget>, bool),
    leads: Option<(MessageId, LeadSuggestions)>,
    kb: Option<(MessageId, KbState)>,
    feed: Feed,
    feed_next: Option<Instant>,
    feed_busy: bool,
    feed_failures: u32,
    agenda_next: Option<Instant>,
    agenda_busy: bool,
    user_id: Option<String>,
    login: LoginState,
    pending_totp: Option<(Arc<Remote>, String)>,
    busy: usize,
    pending_compose: Vec<crate::compose::ComposeDraft>,
    prefetch: Prefetch,
    /// UX-5: tareas abiertas de la lista «Iurefficient» (título, texto en minúsculas) por
    /// generación de datos, para la cápsula de los correos que mencionan.
    task_refs: Option<(u64, Vec<(String, String)>)>,
    /// UX-32: el nombre de los casos en la instancia (singular, plural), si ya se leyó.
    terms: Option<(String, String)>,
    /// Notas de transcripción cuya minuta está redactando la instancia.
    minutes_busy: HashSet<iuredesk_model::NoteId>,
    /// Compromisos de la minuta que se están revisando (id del documento, estado).
    commitments: Option<(String, CommitmentsState)>,
    /// F9: instancia de la minuta cuyos compromisos se revisan (`None` = la principal).
    commitments_host: Option<String>,
    /// F9: de qué búsqueda son los destinos ([`SCOPE_FOCUS`], [`SCOPE_ALL`] o `host:<h>`).
    targets_scope: String,
    /// F9: instancias que aún no contestan la búsqueda de destinos.
    targets_left: usize,
    /// F9.5: las otras instancias conectadas.
    extras: Vec<Extra>,
    /// F9.6: instancia elegida para el panel y sus acciones (`None` = la principal).
    focus: Option<String>,
    /// F9.7: el registro compartido leído hace poco (la UI pregunta en cada cuadro y leerlo del
    /// disco cada vez bloquearía).
    reg_cache: std::sync::Mutex<Option<(Instant, iurefficient_connect::registry::Registry)>>,
    /// F9.5: avisos de todas las instancias juntos (los de la principal primero).
    merged: Feed,
}

/// Los compromisos de una minuta, para convertirlos en tareas.
#[derive(Clone, Debug)]
pub enum CommitmentsState {
    Loading,
    /// Lo que detectó la instancia y el proyecto de la minuta (sin él hay que elegir uno).
    Ready {
        items: Vec<iurefficient_connect::api::Commitment>,
        case_id: Option<String>,
    },
    Failed(Text),
    Applying,
    /// Tareas creadas.
    Applied(u64),
}

/// F7.1: ritmo de la consulta previa de contexto (sin red; probado aparte).
#[derive(Debug, Default)]
pub(crate) struct Prefetch {
    /// Clave en vuelo.
    inflight: Option<String>,
    /// No antes de.
    next: Option<Instant>,
    /// Claves ya pedidas (aciertos o fallos) en esta sesión.
    tried: HashSet<String>,
}

impl Prefetch {
    /// ¿Toca pedir otra?
    fn due(&self, now: Instant) -> bool {
        self.inflight.is_none() && self.tried.len() < PREFETCH_MAX && self.next.is_none_or(|t| now >= t)
    }

    /// La primera candidata sin consultar (ni en caché, ni pedida antes).
    fn pick<'a>(&self, keys: impl IntoIterator<Item = &'a str>, known: impl Fn(&str) -> bool) -> Option<String> {
        keys.into_iter().find(|k| !k.starts_with('|') && !self.tried.contains(*k) && !known(k)).map(str::to_string)
    }

    fn start(&mut self, key: String, now: Instant) {
        self.tried.insert(key.clone());
        self.inflight = Some(key);
        self.next = Some(now + PREFETCH_EVERY);
    }

    /// Terminó la consulta `key`; `true` si era una previa.
    fn finish(&mut self, key: &str, ok: bool, now: Instant) -> bool {
        if self.inflight.as_deref() != Some(key) {
            return false;
        }
        self.inflight = None;
        let wait = if ok { PREFETCH_EVERY } else { PREFETCH_AFTER_ERROR };
        self.next = Some(now + wait);
        true
    }

    fn reset(&mut self) {
        *self = Prefetch::default();
    }
}

impl Default for Iure {
    fn default() -> Self {
        let (tx, rx) = channel();
        Iure {
            setup: None,
            backend: Backend::None,
            status: IureStatus::Disabled,
            who: None,
            generation: 0,
            tx,
            rx,
            contexts: HashMap::new(),
            want: None,
            inflight: HashSet::new(),
            links_gen: 0,
            links_cache: None,
            targets: (String::new(), Vec::new(), false),
            leads: None,
            kb: None,
            feed: Feed::default(),
            feed_next: None,
            feed_busy: false,
            feed_failures: 0,
            agenda_next: None,
            agenda_busy: false,
            user_id: None,
            login: LoginState::default(),
            pending_totp: None,
            busy: 0,
            pending_compose: Vec::new(),
            prefetch: Prefetch::default(),
            task_refs: None,
            terms: None,
            minutes_busy: HashSet::new(),
            commitments: None,
            commitments_host: None,
            targets_scope: String::new(),
            targets_left: 0,
            extras: Vec::new(),
            focus: None,
            reg_cache: std::sync::Mutex::new(None),
            merged: Feed::default(),
        }
    }
}

fn user_agent() -> String {
    iurefficient_connect::user_agent(APP, env!("CARGO_PKG_VERSION"))
}

fn mailbox_text(m: &[Mailbox]) -> String {
    m.iter()
        .take(20)
        .map(|b| match b.name.as_deref().filter(|n| !n.is_empty()) {
            None => b.addr.clone(),
            Some(n) => format!("{n} <{}>", b.addr),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

impl Session {
    // ------------------------------------------------------------------ conexión

    /// Empieza a usar Iurefficient (la app llama con [`IureSetup::System`]; el buzón de ejemplo lo
    /// hace solo con [`IureSetup::Sample`]).
    pub fn iure_start(&mut self, setup: IureSetup) {
        self.iure.setup = Some(setup);
        self.iure_connect();
    }

    /// Estado de la conexión.
    pub fn iure_status(&self) -> &IureStatus {
        &self.iure.status
    }

    /// Estado del inicio de sesión.
    pub fn iure_login_state(&self) -> &LoginState {
        &self.iure.login
    }

    /// Instancia y correo para prellenar el inicio de sesión.
    pub fn iure_login_hint(&self) -> (String, String) {
        if let Some((h, e, _)) = &self.iure.who {
            return (h.clone(), e.clone());
        }
        if matches!(self.iure.setup, Some(IureSetup::System))
            && let Some(a) = iurefficient_connect::account::active()
        {
            return (a.domain.clone(), a.email.clone());
        }
        (String::new(), self.my_addresses().into_iter().next().unwrap_or_default())
    }

    /// Página web de la instancia (aceptar términos, abrir un aviso).
    pub fn iure_web_url(&self) -> Option<String> {
        match &self.iure.backend {
            Backend::Live(s) => Some(s.account().web_url()),
            Backend::Sample => Some("https://demo.iurefficient.com/".into()),
            Backend::None => match &self.iure.setup {
                Some(IureSetup::With { account, .. }) => Some(account.web_url()),
                _ => self.iure.who.as_ref().map(|(h, _, _)| format!("https://{h}/")),
            },
        }
    }

    /// Reintenta: vuelve a restaurar la sesión, o consulta de nuevo si ya había una.
    pub fn iure_retry(&mut self) {
        match self.iure.backend {
            Backend::Live(_) => {
                self.iure.contexts.retain(|_, e| matches!(e, CtxEntry::Ready(..)));
                self.iure.feed_next = Some(Instant::now());
                self.iure.agenda_next = Some(Instant::now());
                self.iure.feed_failures = 0;
            }
            Backend::Sample => {}
            Backend::None => self.iure_connect(),
        }
    }

    fn iure_connect(&mut self) {
        self.iure_registry_changed();
        let iu = &mut self.iure;
        iu.generation = iu.generation.wrapping_add(1);
        iu.backend = Backend::None;
        iu.contexts.clear();
        iu.inflight.clear();
        iu.want = None;
        iu.user_id = None;
        iu.feed_busy = false;
        iu.agenda_busy = false;
        iu.extras.clear();
        match iu.setup.clone() {
            None => iu.status = IureStatus::Disabled,
            Some(IureSetup::Sample) => {
                iu.backend = Backend::Sample;
                iu.status = IureStatus::Ready {
                    host: "demo.iurefficient.com".into(),
                    email: "laura@despacho.example.org".into(),
                    name: Some("Laura Méndez".into()),
                };
                iu.feed = iure::sample::feed();
                self.iure_merge_feed();
                let agenda = iure::sample::agenda(self.now());
                self.iure_apply_agenda(&agenda);
            }
            Some(IureSetup::System) => {
                iu.status = IureStatus::Connecting;
                // F9.5: la predeterminada del registro es la principal; las demás registradas se
                // conectan aparte, en segundo plano.
                let reg = iurefficient_connect::registry::load();
                let primary = reg.default_account();
                let others: Vec<Account> = reg
                    .accounts
                    .iter()
                    .filter_map(|e| e.account().ok())
                    .filter(|a| primary.as_ref().is_none_or(|p| p.host() != a.host()))
                    .take(MAX_EXTRAS)
                    .collect();
                self.iure_spawn(async move {
                    let s = iurefficient_session_with(primary, &KeyringVault).await;
                    Msg::Connected { status: s.status, session: s.session.map(Arc::new) }
                });
                self.iure_connect_extras(others, Arc::new(KeyringVault));
            }
            Some(IureSetup::Several { accounts, vault }) => {
                iu.status = IureStatus::Connecting;
                let mut it = accounts.into_iter();
                let primary = it.next();
                let others: Vec<Account> = it.take(MAX_EXTRAS).collect();
                let v = Arc::clone(&vault);
                self.iure_spawn(async move {
                    let s = iurefficient_session_with(primary, &*v).await;
                    Msg::Connected { status: s.status, session: s.session.map(Arc::new) }
                });
                self.iure_connect_extras(others, vault);
            }
            Some(IureSetup::With { account, vault }) => {
                iu.status = IureStatus::Connecting;
                self.iure_spawn(async move {
                    let s = iurefficient_session_with(Some(account), &*vault).await;
                    Msg::Connected { status: s.status, session: s.session.map(Arc::new) }
                });
            }
        }
    }

    /// F9.5: restaura en segundo plano la sesión de cada una de las otras instancias.
    fn iure_connect_extras(&mut self, accounts: Vec<Account>, vault: Arc<dyn SharedVault>) {
        for acc in accounts {
            let host = acc.host();
            self.iure.extras.push(Extra::new(host.clone(), IureStatus::Connecting, None));
            let v = Arc::clone(&vault);
            self.iure_spawn(async move {
                let s = iurefficient_session_with(Some(acc), &*v).await;
                Msg::ExtraConnected { host, status: s.status, session: s.session.map(Arc::new) }
            });
        }
    }

    /// F9.7: el registro compartido (solo en la app), releído como mucho cada pocos segundos.
    fn iure_registry(&self) -> Option<iurefficient_connect::registry::Registry> {
        if !matches!(self.iure.setup, Some(IureSetup::System)) {
            return None;
        }
        let Ok(mut c) = self.iure.reg_cache.lock() else { return Some(iurefficient_connect::registry::load()) };
        match c.as_ref() {
            Some((at, r)) if at.elapsed() < REGISTRY_TTL => Some(r.clone()),
            _ => {
                let r = iurefficient_connect::registry::load();
                *c = Some((Instant::now(), r.clone()));
                Some(r)
            }
        }
    }

    /// Tras cambiar el registro desde aquí: la próxima lectura va al disco.
    fn iure_registry_changed(&self) {
        if let Ok(mut c) = self.iure.reg_cache.lock() {
            *c = None;
        }
    }

    /// F9.6: otra instancia con sesión iniciada mientras la principal sigue conectada.
    fn iure_add_other(&mut self, acc: Account, session: Arc<Remote>, email: String, name: Option<String>) {
        let host = acc.host();
        match &mut self.iure.setup {
            Some(IureSetup::System) => {
                if let Err(e) = iurefficient_connect::registry::add(&acc, APP) {
                    self.notices.push(Notice::error(Text::new(
                        format!("Signed in, but the instance could not be added to the list ({e})."),
                        format!("Sesión iniciada, pero la instancia no se pudo agregar a la lista ({e})."),
                    )));
                }
            }
            Some(IureSetup::Several { accounts, .. }) => {
                accounts.retain(|a| a.host() != host);
                accounts.push(acc);
            }
            _ => {}
        }
        self.iure_registry_changed();
        self.iure.extras.retain(|e| e.host != host);
        if self.iure.extras.len() >= MAX_EXTRAS {
            self.notices.push(Notice::error(Text::new(
                format!("Signed in, but IureDesk follows at most {} instances at once.", MAX_EXTRAS + 1),
                format!("Sesión iniciada, pero IureDesk sigue como mucho {} instancias a la vez.", MAX_EXTRAS + 1),
            )));
            return;
        }
        let status = IureStatus::Ready { host: host.clone(), email, name };
        self.iure.extras.push(Extra::new(host.clone(), status, Some(session)));
        self.data_gen = self.data_gen.wrapping_add(1);
        self.notices.push(Notice::success(format!("Connected to {host} too"), format!("También conectado a {host}")));
    }

    /// F9: el nombre (alias o host) de cada instancia conectada, `(host, nombre)`, para decir en
    /// «Mi día» y en «Por caso» de cuál viene cada cosa. Vacío con menos de dos conectadas.
    pub fn iure_instance_labels(&self) -> Vec<(String, String)> {
        let ready: Vec<IureInstance> = self.iure_instance_list().into_iter().filter(|i| i.status.is_ready()).collect();
        if ready.len() < 2 {
            return Vec::new();
        }
        ready
            .into_iter()
            .map(|i| {
                let label = iure::clip(i.label(), 40);
                (i.host, label)
            })
            .collect()
    }

    /// F9.6: las instancias que IureDesk conoce (la principal primero): las conectadas y, en la
    /// app, las del registro compartido aunque no se hayan podido conectar.
    pub fn iure_instance_list(&self) -> Vec<IureInstance> {
        let reg = self.iure_registry();
        let alias = |h: &str| reg.as_ref().and_then(|r| r.find(h)).map(|e| e.alias.clone()).unwrap_or_default();
        let mut v: Vec<IureInstance> = self
            .iure_instances()
            .into_iter()
            .enumerate()
            .map(|(i, (host, status))| IureInstance {
                email: status.email().map(str::to_string).unwrap_or_default(),
                alias: alias(&host),
                primary: i == 0,
                host,
                status,
            })
            .collect();
        if let Some(r) = &reg {
            let missing: Vec<_> = r.accounts.iter().filter(|e| !v.iter().any(|i| i.host == e.domain)).collect();
            for e in missing {
                v.push(IureInstance {
                    host: e.domain.clone(),
                    email: e.email.clone(),
                    alias: e.alias.clone(),
                    primary: false,
                    status: IureStatus::NotConfigured,
                });
            }
        }
        // Con «Iurefficient» del correo de ejemplo o de las pruebas, el correo del estado.
        if let Some(first) = v.first_mut()
            && first.email.is_empty()
            && let Some((_, e, _)) = &self.iure.who
        {
            first.email.clone_from(e);
        }
        v.truncate(MAX_ACCOUNTS_SHOWN);
        v
    }

    fn iure_registered(&self, host: &str) -> Option<Account> {
        match &self.iure.setup {
            Some(IureSetup::System) => iurefficient_connect::registry::find(host),
            Some(IureSetup::Several { accounts, .. }) => accounts.iter().find(|a| a.host() == host).cloned(),
            Some(IureSetup::With { account, .. }) => (account.host() == host).then(|| account.clone()),
            _ => None,
        }
    }

    /// F9.6: hace de `host` la instancia principal (también para las demás apps de la suite) y
    /// vuelve a conectar todas.
    pub fn iure_make_primary(&mut self, host: &str) -> Result<(), Text> {
        if self.iure_instance().as_deref() == Some(host) {
            return Ok(());
        }
        let Some(acc) = self.iure_registered(host) else {
            return Err(Text::new(
                format!("{host} is not among your Iurefficient instances."),
                format!("{host} no está entre tus instancias de Iurefficient."),
            ));
        };
        match &mut self.iure.setup {
            Some(IureSetup::System) => iurefficient_connect::registry::set_default(&acc).map_err(|e| {
                Text::new(
                    format!("The instance could not be changed ({e})."),
                    format!("No se pudo cambiar la instancia ({e})."),
                )
            })?,
            Some(IureSetup::Several { accounts, .. }) => {
                accounts.retain(|a| a.host() != host);
                accounts.insert(0, acc);
            }
            _ => return Err(Text::new("There is only one instance.", "Solo hay una instancia.")),
        }
        self.iure.who = None;
        self.iure_connect();
        self.data_gen = self.data_gen.wrapping_add(1);
        Ok(())
    }

    /// F9.6: deja de usar la instancia `host` en IureDesk y en las demás apps de la suite. Lo ya
    /// copiado (citas, tareas) se queda hasta borrarlo; la sesión guardada en el llavero también.
    pub fn iure_forget(&mut self, host: &str) -> Result<(), Text> {
        let Some(acc) = self.iure_registered(host) else { return Ok(()) };
        let primary = self.iure_instance().as_deref() == Some(host);
        match &mut self.iure.setup {
            Some(IureSetup::System) => iurefficient_connect::registry::remove(&acc).map_err(|e| {
                Text::new(
                    format!("The instance could not be removed ({e})."),
                    format!("No se pudo quitar la instancia ({e})."),
                )
            })?,
            Some(IureSetup::Several { accounts, .. }) => accounts.retain(|a| a.host() != host),
            _ => {
                return Err(Text::new(
                    "Sign out from Iurefficient instead.",
                    "Mejor cierra la sesión de Iurefficient.",
                ));
            }
        }
        self.iure_registry_changed();
        if primary {
            self.iure.who = None;
            self.iure_connect();
        } else {
            self.iure.extras.retain(|e| e.host != host);
            self.iure_merge_feed();
        }
        self.data_gen = self.data_gen.wrapping_add(1);
        Ok(())
    }

    /// F9.6: alias de la instancia (vacío = el host). También renombra su calendario y su lista.
    pub fn iure_set_alias(&mut self, host: &str, alias: &str) -> Result<(), Text> {
        let alias: String = alias.trim().chars().filter(|c| !c.is_control()).take(40).collect();
        if matches!(self.iure.setup, Some(IureSetup::System)) {
            let Some(acc) = self.iure_registered(host) else {
                return Err(Text::new(
                    format!("{host} is not among your Iurefficient instances."),
                    format!("{host} no está entre tus instancias de Iurefficient."),
                ));
            };
            let color = self.iure_registry().and_then(|r| r.get(&acc).and_then(|e| e.color.clone()));
            iurefficient_connect::registry::set_label(&acc, &alias, color.as_deref()).map_err(|e| {
                Text::new(format!("The name could not be saved ({e})."), format!("No se pudo guardar el nombre ({e})."))
            })?;
        }
        self.iure_registry_changed();
        self.iure_rename_sources(host, &alias);
        Ok(())
    }

    /// Nombre de calendario y lista de tareas de `host`: «Iurefficient · alias» (o el host).
    fn iure_rename_sources(&mut self, host: &str, alias: &str) {
        let name = format!("Iurefficient · {}", if alias.is_empty() { host } else { alias });
        if let Ok(cals) = self.store.calendars() {
            for mut c in cals.into_iter().filter(|c| c.remote_path == iure::calendar_path(host) && c.name != name) {
                c.name.clone_from(&name);
                let _ = self.store.put_calendar(&c);
            }
        }
        if let Ok(lists) = self.store.task_lists() {
            for mut l in lists.into_iter().filter(|l| l.remote_path == iure::tasks_path(host) && l.name != name) {
                l.name.clone_from(&name);
                let _ = self.store.put_task_list(&l);
            }
        }
        self.iure_refresh_calendars();
    }

    /// F9.5: las instancias conectadas (la principal primero) y su estado.
    pub fn iure_instances(&self) -> Vec<(String, IureStatus)> {
        let mut v = Vec::new();
        if let Some(h) = self.iure_instance() {
            v.push((h, self.iure.status.clone()));
        }
        v.extend(self.iure.extras.iter().map(|e| (e.host.clone(), e.status.clone())));
        v
    }

    /// F9.5: sesión con la instancia `host` (`None` = la principal).
    pub(crate) fn iure_remote_for(&self, host: Option<&str>) -> Option<Arc<Remote>> {
        match host {
            Some(h) if self.iure_instance().as_deref() != Some(h) => {
                self.iure.extras.iter().find(|e| e.host == h).and_then(Extra::live)
            }
            _ => self.iure_remote(),
        }
    }

    /// F9: conexión de la instancia `host` (`None` o la principal = la principal) para lo que no
    /// sale del panel de un correo (subir una nota, la minuta, los compromisos). Si no está
    /// conectada, el porqué en palabras: nunca se manda a otra instancia.
    fn iure_backend_of(&self, host: Option<&str>) -> Result<Backend, Text> {
        let Some(h) = host.filter(|h| self.iure_instance().as_deref() != Some(*h)) else {
            return match self.iure.backend.clone() {
                Backend::None => Err(self.iure.status.label()),
                b => Ok(b),
            };
        };
        let not_connected = || {
            Text::new(
                format!("{h} is not connected on this computer. Sign in to it in Settings → Iurefficient."),
                format!("{h} no está conectada en este equipo. Inicia sesión en ella en Ajustes → Iurefficient."),
            )
        };
        match self.iure.extras.iter().find(|e| e.host == h) {
            Some(e) if e.status.is_ready() => match e.live() {
                Some(s) => Ok(Backend::Live(s)),
                // La segunda instancia del buzón de ejemplo no tiene sesión.
                None if matches!(self.iure.backend, Backend::Sample) => Ok(Backend::Sample),
                None => Err(not_connected()),
            },
            Some(e) => Err(e.status.label()),
            None => Err(not_connected()),
        }
    }

    /// F9: nombre (alias o host) de la instancia `host` si hay dos o más conectadas.
    pub fn iure_instance_name(&self, host: Option<&str>) -> Option<String> {
        let labels = self.iure_instance_labels();
        iure::instance_label(&labels, self.iure_instance().as_deref(), host).map(str::to_string)
    }

    /// F9: ¿`host` es otra instancia (no la principal)?
    fn iure_is_other(&self, host: Option<&str>) -> bool {
        host.is_some_and(|h| self.iure_instance().as_deref() != Some(h))
    }

    /// F9: un error de algo que se pidió a la instancia `host` (`None` = la principal).
    fn iure_on_error_at(&mut self, host: Option<&str>, e: &IureError) {
        match host.filter(|h| self.iure_is_other(Some(*h))) {
            Some(h) => self.iure_on_error_of(h, e),
            None => self.iure_on_error_primary(e),
        }
    }

    /// F9: algo que se pidió a la instancia `host` salió bien.
    fn iure_on_success_at(&mut self, host: Option<&str>) {
        if !self.iure_is_other(host) {
            self.iure_on_success();
        }
    }

    /// F9.5: página web de la instancia `host` (`None` = la principal).
    pub fn iure_web_url_for(&self, host: Option<&str>) -> Option<String> {
        match host {
            Some(h) if self.iure_instance().as_deref() != Some(h) => {
                Some(self.iure_remote_for(Some(h)).map_or_else(|| format!("https://{h}/"), |s| s.account().web_url()))
            }
            _ => self.iure_web_url(),
        }
    }

    /// F9.6: la otra instancia elegida para el panel, si sigue conectada (`None` = la principal).
    fn iure_focus_extra(&self) -> Option<&Extra> {
        let h = self.iure.focus.as_deref()?;
        self.iure.extras.iter().find(|e| e.host == h && e.session.is_some())
    }

    /// F9.6: instancia a la que van el panel y sus acciones.
    pub fn iure_focus_host(&self) -> Option<String> {
        self.iure_focus_extra().map(|e| e.host.clone()).or_else(|| self.iure_instance())
    }

    /// F9.6: conexión de la instancia elegida para el panel (la principal si no hay otra).
    fn iure_target(&self) -> Backend {
        match self.iure_focus_extra().and_then(Extra::live) {
            Some(s) => Backend::Live(s),
            None => self.iure.backend.clone(),
        }
    }

    /// F9.6: estado de la instancia elegida para el panel.
    fn iure_target_status(&self) -> IureStatus {
        self.iure_focus_extra().map_or_else(|| self.iure.status.clone(), |e| e.status.clone())
    }

    /// Clave del contexto en la caché: la de la principal sin más; la de otra, con su host.
    fn iure_ctx_key(&self, q: &ContextQuery) -> String {
        match self.iure_focus_extra() {
            Some(e) => format!("{}{CTX_HOST_SEP}{}", e.host, q.key()),
            None => q.key(),
        }
    }

    /// F9.6: la instancia de un correo: la que se eligió para su cuenta de correo (si sigue
    /// conectada) o la principal.
    fn iure_focus_for(&mut self, env: &MessageEnvelope) {
        let email = self.labels.iter().find(|l| l.id == env.account).map(|l| l.email.to_lowercase());
        let chosen = email.and_then(|e| self.prefs.iure_instance_by_account.get(&e).cloned());
        if chosen != self.iure.focus {
            self.iure.focus = chosen;
            self.iure.links_cache = None;
            self.iure.targets = Default::default();
        }
    }

    /// F9.6: elige la instancia del panel para el correo `id` y la recuerda para su cuenta de
    /// correo (la principal o `None` olvida la elección).
    pub fn iure_choose_instance(&mut self, id: MessageId, host: Option<&str>) {
        let Some(env) = self.envelope(id).cloned() else { return };
        let Some(email) = self.labels.iter().find(|l| l.id == env.account).map(|l| l.email.to_lowercase()) else {
            return;
        };
        let primary = self.iure_instance();
        match host.filter(|h| Some(*h) != primary.as_deref()) {
            Some(h) if self.iure.extras.iter().any(|e| e.host == h) => {
                self.prefs.iure_instance_by_account.insert(email, h.to_string());
            }
            Some(_) => return,
            None => {
                self.prefs.iure_instance_by_account.remove(&email);
            }
        }
        self.save_prefs();
        self.iure_focus_for(&env);
        self.data_gen = self.data_gen.wrapping_add(1);
    }

    fn iure_spawn(&self, fut: impl Future<Output = Msg> + Send + 'static) {
        let (tx, generation, wake) = (self.iure.tx.clone(), self.iure.generation, self.bg.waker());
        self.bg.handle().spawn(async move {
            let m = fut.await;
            if tx.send((generation, m)).is_ok() {
                wake();
            }
        });
    }

    pub(crate) fn iure_remote(&self) -> Option<Arc<Remote>> {
        match &self.iure.backend {
            Backend::Live(s) => Some(Arc::clone(s)),
            _ => None,
        }
    }

    /// Inicia sesión en una instancia (después puede pedir el código TOTP).
    pub fn iure_login(&mut self, domain: &str, email: &str, password: &str) {
        let acc = match Account::new(domain.trim(), email.trim()) {
            Ok(a) => a,
            Err(e) => {
                let m = e.to_string();
                self.iure.login.error = Some(Text::new(m.clone(), m));
                return;
            }
        };
        if password.is_empty() {
            self.iure.login.error = Some(Text::new("Type your password.", "Escribe tu contraseña."));
            return;
        }
        self.iure.login = LoginState { busy: true, ..Default::default() };
        self.iure.pending_totp = None;
        let password = password.to_string();
        self.iure_spawn(async move {
            let s = match Remote::new(acc, &user_agent()) {
                Ok(s) => Arc::new(s),
                Err(e) => return Msg::Login(LoginMsg::Failed(login_error(&e))),
            };
            match tokio::time::timeout(iure::CALL_TIMEOUT, s.login(&password)).await {
                Err(_) => Msg::Login(LoginMsg::Failed(IureError::Offline(String::new()).text())),
                Ok(Err(e)) => Msg::Login(LoginMsg::Failed(login_error(&e))),
                Ok(Ok(Login::TotpRequired { totp_token })) => {
                    Msg::Login(LoginMsg::NeedsTotp { session: s, token: totp_token })
                }
                Ok(Ok(Login::Ok(user))) => {
                    let email = if user.email.trim().is_empty() { s.account().email.clone() } else { user.email };
                    Msg::Login(LoginMsg::Done { session: s, name: user.name, email })
                }
            }
        });
    }

    /// Segundo paso del inicio de sesión: el código de la app de autenticación.
    pub fn iure_verify_totp(&mut self, code: &str) {
        let Some((s, token)) = self.iure.pending_totp.clone() else {
            self.iure.login = LoginState {
                error: Some(Text::new("Sign in again.", "Vuelve a iniciar sesión.")),
                ..Default::default()
            };
            return;
        };
        self.iure.login.busy = true;
        self.iure.login.error = None;
        let code = code.trim().to_string();
        self.iure_spawn(async move {
            match tokio::time::timeout(iure::CALL_TIMEOUT, s.verify_totp(&token, &code)).await {
                Err(_) => Msg::Login(LoginMsg::Failed(IureError::Offline(String::new()).text())),
                Ok(Err(e)) => Msg::Login(LoginMsg::Failed(login_error(&e))),
                Ok(Ok(user)) => {
                    let email = if user.email.trim().is_empty() { s.account().email.clone() } else { user.email };
                    Msg::Login(LoginMsg::Done { session: s, name: user.name, email })
                }
            }
        });
    }

    /// Cancela el inicio de sesión a medias.
    pub fn iure_login_reset(&mut self) {
        self.iure.login = LoginState::default();
        self.iure.pending_totp = None;
    }

    fn iure_vault(&self) -> Option<Arc<dyn SharedVault>> {
        match &self.iure.setup {
            Some(IureSetup::System) => Some(Arc::new(KeyringVault)),
            Some(IureSetup::With { vault, .. } | IureSetup::Several { vault, .. }) => Some(Arc::clone(vault)),
            _ => None,
        }
    }

    fn iure_set_ready(&mut self, s: Arc<Remote>, email: String, name: Option<String>) {
        let host = s.account().host();
        // F9.5: otra instancia como principal: lo consultado de la anterior no vale para esta.
        if self.iure.who.as_ref().is_some_and(|(h, _, _)| *h != host) {
            self.iure.contexts.clear();
            self.iure.terms = None;
            self.iure.user_id = None;
            self.iure.feed = Feed::default();
        }
        // Si era una de las otras, deja de serlo (no se consulta dos veces).
        self.iure.extras.retain(|e| e.host != host);
        self.iure.who = Some((host.clone(), email.clone(), name.clone()));
        self.iure_adopt_legacy(&host);
        self.iure.links_gen = self.iure.links_gen.wrapping_add(1);
        self.iure.status = IureStatus::Ready { host, email, name };
        self.iure.backend = Backend::Live(s);
        self.iure.feed_next = Some(Instant::now());
        self.iure.agenda_next = Some(Instant::now());
        self.iure.feed_failures = 0;
        self.iure.contexts.retain(|_, e| matches!(e, CtxEntry::Ready(..)));
        self.iure.prefetch.reset();
        if let Backend::Live(s) = &self.iure.backend {
            let s = Arc::clone(s);
            self.iure_spawn(async move { Msg::Terms(iure::case_terms(&s).await) });
        }
    }

    /// UX-33: sube una nota a un proyecto o a una oportunidad de Iurefficient (como archivo
    /// Markdown). El resultado llega como aviso.
    pub fn iure_upload_note(&mut self, id: iuredesk_model::NoteId, target: LinkTarget) -> Result<(), Text> {
        if !matches!(target.kind, iure::TargetKind::Case | iure::TargetKind::Opportunity) {
            return Err(Text::new(
                "A note can only be uploaded to a project or an opportunity.",
                "Una nota solo se puede subir a un proyecto o a una oportunidad.",
            ));
        }
        let Some(n) = self.store.get_note(id).ok().flatten() else {
            return Err(Text::new("The note no longer exists.", "La nota ya no existe."));
        };
        let title = super::notes::note_title(&n);
        let file_name = format!("{}.md", crate::notes_fs::file_stem(&title));
        let bytes = format!("# {title}\n\n{}\n", n.body.trim_end()).into_bytes();
        let kind = target.kind.label();
        // F9: la nota va a la instancia del destino elegido, y el aviso lo dice.
        let host = target.instance.clone();
        let at = self.iure_instance_name(host.as_deref()).map(|n| format!(" ({n})")).unwrap_or_default();
        let done = Text::new(
            format!("Note uploaded to {} {}{at}", kind.en.to_lowercase(), target.label),
            format!("Nota subida a {} {}{at}", kind.es.to_lowercase(), target.label),
        );
        match self.iure_backend_of(host.as_deref())? {
            Backend::Sample => {
                self.notices.push(Notice { kind: super::NoticeKind::Success, text: done, undo: false, secs: None });
                Ok(())
            }
            Backend::Live(s) => {
                self.iure_spawn(async move {
                    let result = iure::upload_note(&s, &target, &title, &file_name, bytes).await.map(|()| done);
                    Msg::PlainOf { host, result }
                });
                Ok(())
            }
            Backend::None => Err(self.iure.status.label()),
        }
    }

    /// Redacta con el motor de Iurefficient la minuta de una nota de transcripción (en el proyecto
    /// `case`, o sin proyecto), como el botón de IureTranscribe. Tarda minutos: al terminar, la
    /// minuta queda como nota nueva en la carpeta de la transcripción y llega un aviso.
    /// F9: la redacta la instancia del proyecto elegido; sin proyecto, `instance` (`None` = la
    /// principal).
    pub fn iure_compose_minutes(
        &mut self,
        id: iuredesk_model::NoteId,
        case: Option<LinkTarget>,
        instance: Option<&str>,
    ) -> Result<(), Text> {
        if case.as_ref().is_some_and(|c| c.kind != iure::TargetKind::Case) {
            return Err(Text::new("The minutes can only go to a project.", "La minuta solo puede ir a un proyecto."));
        }
        if self.iure.minutes_busy.contains(&id) {
            return Err(Text::new(
                "Iurefficient is already writing the minutes of this transcript.",
                "Iurefficient ya está redactando la minuta de esta transcripción.",
            ));
        }
        let Some(n) = self.store.get_note(id).ok().flatten() else {
            return Err(Text::new("The note no longer exists.", "La nota ya no existe."));
        };
        let segments = crate::transcript::from_markdown(&n.body);
        if segments.is_empty() {
            return Err(Text::new(
                "This note is not a meeting transcript.",
                "Esta nota no es la transcripción de una reunión.",
            ));
        }
        let transcript = crate::transcript::to_plain(&segments);
        let attendees = crate::transcript::participants(&n.body);
        let note_title = super::notes::note_title(&n);
        let title = ["Transcripción — ", "Transcript — "]
            .iter()
            .find_map(|p| note_title.strip_prefix(p))
            .unwrap_or(&note_title)
            .trim()
            .to_string();
        let header = n
            .body
            .split("\n\n")
            .next()
            .filter(|p| p.contains("**Grabación:**") || p.contains("**Recording:**"))
            .map(|p| p.trim().to_string());
        let host = case.as_ref().and_then(|c| c.instance.clone()).or_else(|| instance.map(str::to_string));
        let backend = self.iure_backend_of(host.as_deref())?;
        let job = MinutesJob {
            folder: self.note_folder(&n),
            title: title.clone(),
            header,
            instance: host.or_else(|| self.iure_instance()),
        };
        let case_id = case.map(|c| c.id);
        match backend {
            Backend::Sample => {
                let doc = iure::sample::minutes(&title, &attendees);
                self.iure.minutes_busy.insert(id);
                self.iure_spawn(async move { Msg::Minutes { note: id, job, result: Ok(doc) } });
            }
            Backend::Live(s) => {
                self.iure.minutes_busy.insert(id);
                self.iure_spawn(async move {
                    let result = iure::compose_minutes(&s, case_id, &title, transcript, attendees).await;
                    Msg::Minutes { note: id, job, result }
                });
            }
            Backend::None => return Err(self.iure.status.label()),
        }
        self.notices.push(Notice::info(
            "Iurefficient is writing the minutes. It takes a few minutes; you'll get a notice.",
            "Iurefficient está redactando la minuta. Tarda unos minutos; te avisaremos.",
        ));
        Ok(())
    }

    /// Pide a la instancia los compromisos de la minuta `doc` (se ven en el diálogo de
    /// compromisos con [`Session::iure_commitments`]). F9: `instance` es la de la minuta (la dice
    /// su enlace; `None` = la principal).
    pub fn iure_load_commitments(&mut self, doc: &str, instance: Option<&str>) -> Result<(), Text> {
        if !iure::valid_doc_id(doc) {
            return Err(Text::new("Unknown document.", "Documento desconocido."));
        }
        let doc = doc.to_string();
        let backend = self.iure_backend_of(instance)?;
        self.iure.commitments_host = instance.map(str::to_string);
        match backend {
            Backend::Sample => {
                self.iure.commitments = Some((doc.clone(), CommitmentsState::Loading));
                self.iure_spawn(async move { Msg::Commitments { doc, result: Ok(iure::sample::commitments()) } });
            }
            Backend::Live(s) => {
                self.iure.commitments = Some((doc.clone(), CommitmentsState::Loading));
                self.iure_spawn(async move {
                    let result = iure::commitments(&s, &doc).await;
                    Msg::Commitments { doc, result }
                });
            }
            Backend::None => return Err(self.iure.status.label()),
        }
        Ok(())
    }

    /// Los compromisos que se revisan, si hay.
    pub fn iure_commitments(&self) -> Option<(&str, &CommitmentsState)> {
        self.iure.commitments.as_ref().map(|(d, s)| (d.as_str(), s))
    }

    /// F9: instancia de la minuta cuyos compromisos se revisan (`None` = la principal): ahí se
    /// busca el proyecto y se crean las tareas.
    pub fn iure_commitments_instance(&self) -> Option<&str> {
        self.iure.commitments_host.as_deref()
    }

    /// Cierra la revisión de compromisos.
    pub fn iure_close_commitments(&mut self) {
        self.iure.commitments = None;
        self.iure.commitments_host = None;
    }

    /// Crea en el proyecto `case_id` una tarea por compromiso elegido.
    pub fn iure_apply_commitments(
        &mut self,
        doc: &str,
        items: Vec<iurefficient_connect::api::Commitment>,
        case_id: Option<String>,
    ) -> Result<(), Text> {
        if !iure::valid_doc_id(doc) {
            return Err(Text::new("Unknown document.", "Documento desconocido."));
        }
        let items: Vec<_> = items.into_iter().filter(|c| !c.title.trim().is_empty()).collect();
        if items.is_empty() {
            return Err(Text::new("Choose at least one commitment.", "Elige al menos un compromiso."));
        }
        if case_id.as_deref().is_none_or(|c| c.trim().is_empty()) {
            let (one, _) = self.case_terms();
            return Err(Text::new(
                format!("Tasks go in a {}: choose one.", one.to_lowercase()),
                format!("Las tareas van en un {}: elige uno.", one.to_lowercase()),
            ));
        }
        let doc = doc.to_string();
        let host = self.iure.commitments_host.clone();
        match self.iure_backend_of(host.as_deref())? {
            Backend::Sample => {
                let n = items.len() as u64;
                self.iure.commitments = Some((doc.clone(), CommitmentsState::Applying));
                self.iure_spawn(async move { Msg::CommitmentsApplied { doc, result: Ok(n) } });
            }
            Backend::Live(s) => {
                self.iure.commitments = Some((doc.clone(), CommitmentsState::Applying));
                self.iure_spawn(async move {
                    let result = iure::apply_commitments(&s, &doc, items, case_id).await;
                    Msg::CommitmentsApplied { doc, result }
                });
            }
            Backend::None => return Err(self.iure.status.label()),
        }
        Ok(())
    }

    /// UX-41: la transcripción de la que sale la minuta de la nota `id`: ella misma si lo es o,
    /// si no, la de su carpeta (la de la reunión, donde IureTranscribe deja también su resumen y
    /// su minuta: al terminar de transcribir queda abierta una de esas, no la transcripción).
    pub fn transcript_note_for(&self, id: iuredesk_model::NoteId) -> Option<iuredesk_model::NoteId> {
        let n = self.store.get_note(id).ok().flatten()?;
        if n.body.contains(crate::transcript::PLAY_LINK) {
            return Some(id);
        }
        let folder = self.note_folder(&n);
        if folder.is_empty() {
            return None;
        }
        let all = self.store.notes().ok()?;
        all.iter()
            .take(10_000)
            .find(|o| self.note_folder(o) == folder && o.body.contains(crate::transcript::PLAY_LINK))
            .map(|o| o.id)
    }

    /// ¿La instancia está redactando la minuta de esta nota?
    pub fn iure_minutes_busy(&self, id: iuredesk_model::NoteId) -> bool {
        self.iure.minutes_busy.contains(&id)
    }

    /// Guarda la minuta como nota nueva junto a su transcripción, sin cambiar lo que se ve.
    fn iure_save_minutes(&mut self, job: &MinutesJob, doc: &iure::MinutesDoc) -> Result<(), Text> {
        let mut parts: Vec<String> = Vec::new();
        if let Some(h) = &job.header {
            parts.push(h.clone());
        }
        let mut links = Vec::new();
        if let Some(l) = &doc.link {
            links.push(format!("[{}]({l})", crate::lang::pick("Open in Iurefficient", "Abrir en Iurefficient")));
        }
        if let Some(d) = doc.document_id.as_deref().filter(|d| iure::valid_doc_id(d)) {
            links.push(format!(
                "[{}]({})",
                crate::lang::pick("Turn commitments into tasks", "Convertir compromisos en tareas"),
                iure::commitments_link(d, job.instance.as_deref())
            ));
        }
        if !links.is_empty() {
            parts.push(links.join(" · "));
        }
        match doc.content.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
            Some(c) => parts.push(c.to_string()),
            None => parts.push(format!(
                "_{} {}_",
                crate::lang::pick("The minutes are in Iurefficient as", "La minuta está en Iurefficient como"),
                if doc.file_name.is_empty() { doc.blueprint.clone() } else { doc.file_name.clone() }
            )),
        }
        let body = format!("{}\n", parts.join("\n\n"));
        let title = format!("{} — {}", crate::lang::pick("Minutes (Iurefficient)", "Minuta (Iurefficient)"), job.title);
        let (module, focus) = (self.module, self.note_focus());
        let saved = self.new_note_in(&job.folder).is_ok()
            && self.note_focus().is_some_and(|id| self.save_note(id, &title, &body).is_ok());
        self.module = module;
        self.set_note_focus(focus);
        if saved {
            Ok(())
        } else {
            Err(Text::new("The minutes could not be saved as a note.", "No se pudo guardar la minuta como nota."))
        }
    }

    /// UX-32: cómo se llaman los casos (singular, plural), con mayúscula inicial: lo que usa la
    /// instancia de Iurefficient si se sabe; si no, «Proyecto/Proyectos» («Project/Projects»).
    pub fn case_terms(&self) -> (String, String) {
        let cap = |s: &str| {
            let mut c = s.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect::<String>()).unwrap_or_default()
        };
        match &self.iure.terms {
            Some((one, many)) if crate::lang::spanish() => (cap(one), cap(many)),
            _ => (
                crate::lang::pick("Project", "Proyecto").to_string(),
                crate::lang::pick("Projects", "Proyectos").to_string(),
            ),
        }
    }

    // ------------------------------------------------------------------ panel contextual

    fn iure_query(&mut self, env: &MessageEnvelope) -> ContextQuery {
        let mine = self.my_addresses();
        let other = env
            .from
            .iter()
            .chain(env.to.iter())
            .chain(env.cc.iter())
            .find(|m| !mine.iter().any(|a| a.eq_ignore_ascii_case(&m.addr)))
            .or_else(|| env.from.first())
            .cloned()
            .unwrap_or_default();
        let org = self
            .contacts()
            .iter()
            .find(|c| c.emails.iter().any(|e| e.value.eq_ignore_ascii_case(&other.addr)))
            .map(|c| c.org.clone())
            .filter(|o| !o.trim().is_empty());
        ContextQuery {
            email: iure::clip(&other.addr, 254),
            name: iure::clip(other.name.as_deref().filter(|n| !n.is_empty()).unwrap_or(&other.addr), 200),
            org,
            subject: iure::clip(&env.subject, 300),
            case_refs: crate::context::case_refs(&env.subject).into_iter().take(3).collect(),
        }
    }

    fn iure_links(&mut self, message_id: &str) -> Vec<EmailLink> {
        let key = iuredesk_store::link_key(message_id);
        if let Some((k, g, v)) = &self.iure.links_cache
            && *k == key
            && *g == self.iure.links_gen
        {
            return v.clone();
        }
        // Solo los de la instancia del panel (y los de antes de F9.4, aún sin asignar).
        let instance = self.iure_focus_host();
        let mut v = self.store.email_links(&key).unwrap_or_default();
        v.retain(|l| l.is_from(instance.as_deref()));
        self.iure.links_cache = Some((key, self.iure.links_gen, v.clone()));
        v
    }

    /// F5.3: contexto ya conocido de un correo (sin red), para la insignia de la lista.
    pub(crate) fn iure_known_context(&mut self, env: &MessageEnvelope) -> Option<IureContext> {
        if !matches!(self.iure.backend, Backend::Sample) && self.iure.contexts.is_empty() {
            return None;
        }
        let q = self.iure_query(env);
        match &self.iure.backend {
            Backend::Sample => Some(iure::sample::context(&q)).filter(|c| !c.is_empty()),
            _ => match self.iure.contexts.get(&q.key()) {
                Some(CtxEntry::Ready(c, _) | CtxEntry::Failed(Some(c), _, _)) if !c.is_empty() => Some(c.clone()),
                _ => None,
            },
        }
    }

    /// UX-5: anfitrión de la instancia configurada (con sesión, o la última conocida).
    pub(crate) fn iure_host(&self) -> Option<String> {
        if let Some(h) = self.iure.status.host() {
            return Some(h.to_string());
        }
        if let Some((h, _, _)) = &self.iure.who {
            return Some(h.clone());
        }
        matches!(self.iure.backend, Backend::Sample).then(|| "demo.iurefficient.com".to_string())
    }

    /// UX-5: título de una tarea abierta de la lista «Iurefficient» que se refiere a este correo
    /// (su `Message-ID` o su asunto en el título o las notas: «Responder: …», «Correo de … — «…»»).
    /// Sin red; el índice se rehace cuando cambian los datos.
    pub(crate) fn iure_task_for(&mut self, env: &MessageEnvelope) -> Option<String> {
        let gen_now = self.data_gen;
        if self.iure.task_refs.as_ref().is_none_or(|(g, _)| *g != gen_now) {
            let mut refs = Vec::new();
            if let Ok(lists) = self.store.task_lists() {
                for l in lists.into_iter().filter(|l| iure::is_tasks_path(&l.remote_path)) {
                    for t in self.store.tasks(l.id).unwrap_or_default().into_iter().filter(|t| !t.is_done()).take(2_000)
                    {
                        let text: String = format!("{}\n{}", t.summary, t.description)
                            .chars()
                            .take(4_000)
                            .collect::<String>()
                            .to_lowercase();
                        refs.push((t.summary.chars().take(200).collect::<String>(), text));
                    }
                }
            }
            self.iure.task_refs = Some((gen_now, refs));
        }
        let refs = &self.iure.task_refs.as_ref()?.1;
        if refs.is_empty() {
            return None;
        }
        let mid = env
            .message_id
            .as_deref()
            .map(|m| m.trim().trim_start_matches('<').trim_end_matches('>').to_lowercase())
            .filter(|m| m.len() >= 6);
        let (base, _) = iuredesk_model::normalize_subject(&env.subject);
        let base = base.trim().to_lowercase();
        // Un asunto corto («Hola», «Factura») daría falsos positivos.
        let base = (base.chars().count() >= 12).then_some(base);
        refs.iter()
            .find(|(_, text)| {
                mid.as_deref().is_some_and(|m| text.contains(m)) || base.as_deref().is_some_and(|b| text.contains(b))
            })
            .map(|(title, _)| title.clone())
    }

    /// F5.3: cambia cuando hay vínculos o contextos nuevos (para rehacer las insignias).
    pub(crate) fn iure_badge_gen(&self) -> (u64, u64, usize) {
        (self.iure.links_gen, self.data_gen, self.iure.contexts.len())
    }

    /// F5.3: hay sesión de Iurefficient (o el ejemplo).
    pub(crate) fn iure_visible(&self) -> bool {
        IurePanel { status: self.iure.status.clone(), ..Default::default() }.visible()
    }

    /// Lo que el panel contextual muestra del mensaje (barato: se puede llamar en cada cuadro).
    /// Si hace falta, pide la consulta en segundo plano tras una breve espera.
    pub fn iure_panel(&mut self, id: MessageId) -> IurePanel {
        let mut p = IurePanel { status: self.iure.status.clone(), ..Default::default() };
        if !p.visible() {
            return p;
        }
        let Some(env) = self.envelope(id).cloned() else { return p };
        // F9.6: con varias conectadas, la instancia de la cuenta de correo (o la principal).
        self.iure_focus_for(&env);
        p.status = self.iure_target_status();
        p.instance = self.iure_focus_host();
        let live: Vec<String> =
            self.iure.extras.iter().filter(|e| e.session.is_some()).map(|e| e.host.clone()).collect();
        if !live.is_empty() {
            let reg = self.iure_registry();
            let name = |h: &str| {
                reg.as_ref().and_then(|r| r.find(h)).map(|e| e.label().to_string()).unwrap_or_else(|| h.to_string())
            };
            p.instances =
                self.iure_instance().into_iter().chain(live).map(|h| (name(&h), h)).map(|(n, h)| (h, n)).collect();
        }
        if let Some(mid) = env.message_id.as_deref().filter(|m| !m.trim().is_empty()) {
            p.linkable = true;
            p.links = self.iure_links(mid);
        }
        let q = self.iure_query(&env);
        let ckey = self.iure_ctx_key(&q);
        match self.iure_target() {
            Backend::Sample => p.context = Some(iure::sample::context(&q)),
            Backend::None => {
                if let Some(CtxEntry::Ready(c, _) | CtxEntry::Failed(Some(c), _, _)) = self.iure.contexts.get(&ckey) {
                    p.context = Some(c.clone());
                }
            }
            Backend::Live(_) => {
                let key = ckey;
                let mut stale = true;
                match self.iure.contexts.get(&key) {
                    Some(CtxEntry::Ready(c, at)) => {
                        p.context = Some(c.clone());
                        stale = at.elapsed() > CONTEXT_TTL;
                    }
                    Some(CtxEntry::Failed(c, why, at)) => {
                        p.context = c.clone();
                        p.error = Some(why.clone());
                        stale = at.elapsed() > CONTEXT_RETRY;
                    }
                    None => {}
                }
                let ready = p.status.is_ready();
                if stale && ready {
                    p.loading = true;
                    if !self.iure.inflight.contains(&key) && self.iure.want.as_ref().is_none_or(|(k, _, _)| *k != key) {
                        self.iure.want = Some((key, q, Instant::now()));
                    }
                } else if !ready {
                    p.error.get_or_insert_with(|| p.status.label());
                }
            }
        }
        p
    }

    /// F7.1: consulta en segundo plano el contexto del remitente de un mensaje reciente de las
    /// bandejas de entrada que aún no se conoce, para que la insignia de la lista aparezca sin
    /// abrir cada correo. Una a la vez, con pausa entre consultas y mucha más tras un fallo (sin
    /// red, 403 de términos o sesión caducada: el estado deja de estar listo y no se pide nada).
    fn iure_prefetch(&mut self, now: Instant) {
        let Some(s) = self.iure_remote() else { return };
        let inboxes: Vec<_> = self.folders.iter().filter(|f| f.role == FolderRole::Inbox).map(|f| f.id).collect();
        let mut recent: Vec<MessageEnvelope> = Vec::new();
        for f in inboxes.into_iter().take(32) {
            recent.extend(self.store.list_envelopes(f, 0, PREFETCH_RECENT).unwrap_or_default());
        }
        recent.sort_by_key(|e| std::cmp::Reverse(e.date));
        recent.truncate(PREFETCH_RECENT);
        let queries: Vec<ContextQuery> = recent.iter().map(|e| self.iure_query(e)).collect();
        let keys: Vec<String> = queries.iter().map(ContextQuery::key).collect();
        let known = |k: &str| self.iure.contexts.contains_key(k) || self.iure.inflight.contains(k);
        let Some(key) = self.iure.prefetch.pick(keys.iter().map(String::as_str), known) else {
            // Nada nuevo: se vuelve a mirar más tarde (llega correo).
            self.iure.prefetch.next = Some(now + PREFETCH_EVERY.saturating_mul(15));
            return;
        };
        let Some(q) = queries.into_iter().find(|q| q.key() == key) else { return };
        self.iure.prefetch.start(key.clone(), now);
        self.iure.inflight.insert(key.clone());
        self.iure_spawn(async move {
            let result = iure::lookup(&s, &q).await;
            Msg::Context { key, result }
        });
    }

    /// Cuándo hay que volver a llamar a `poll` por Iurefficient (espera del panel, avisos).
    pub(crate) fn iure_deadline(&self) -> Option<Duration> {
        let now = Instant::now();
        let want = self.iure.want.as_ref().map(|(_, _, at)| DEBOUNCE.saturating_sub(at.elapsed()));
        let feed = self.iure.feed_next.filter(|_| !self.iure.feed_busy).map(|t| t.saturating_duration_since(now));
        let agenda = self.iure.agenda_next.filter(|_| !self.iure.agenda_busy).map(|t| t.saturating_duration_since(now));
        // La consulta previa solo corre con una instancia de verdad (no en el ejemplo).
        let prefetching = matches!(self.iure.backend, Backend::Live(_))
            && self.iure.status.is_ready()
            && self.iure.prefetch.inflight.is_none()
            && self.iure.prefetch.tried.len() < PREFETCH_MAX;
        let prefetch =
            prefetching.then(|| self.iure.prefetch.next.map_or(Duration::ZERO, |t| t.saturating_duration_since(now)));
        let extras = self
            .iure
            .extras
            .iter()
            .filter(|e| e.live().is_some())
            .flat_map(|e| {
                [e.feed_next.filter(|_| !e.feed_busy), e.agenda_next.filter(|_| !e.agenda_busy)]
                    .into_iter()
                    .flatten()
                    .map(|t| t.saturating_duration_since(now))
            })
            .min();
        [want, feed, agenda, prefetch, extras].into_iter().flatten().min()
    }

    // ------------------------------------------------------------------ avisos

    /// Avisos y menciones de Iurefficient.
    pub fn iure_feed(&self) -> &Feed {
        &self.iure.merged
    }

    /// F9.5: junta los avisos de la principal y de las otras instancias (cada uno con la suya).
    fn iure_merge_feed(&mut self) {
        let primary = self.iure_instance();
        let mut items: Vec<iure::FeedItem> = self
            .iure
            .feed
            .items
            .iter()
            .cloned()
            .map(|mut i| {
                i.instance.clone_from(&primary);
                i
            })
            .collect();
        let mut unread = self.iure.feed.unread;
        for e in self.iure.extras.iter().filter(|e| e.session.is_some()) {
            items.extend(e.feed.items.iter().cloned().map(|mut i| {
                i.instance = Some(e.host.clone());
                i
            }));
            unread = unread.saturating_add(e.feed.unread);
        }
        items.truncate(500);
        self.iure.merged = Feed { items, unread };
    }

    /// Marca un aviso (o mención) como leído.
    pub fn iure_mark_read(&mut self, mention: bool, id: &str) {
        // F9.5: el aviso es de la instancia que lo trajo (el primero sin leer con ese id).
        let host = self
            .iure
            .merged
            .items
            .iter()
            .find(|i| i.id == id && i.mention == mention && !i.read)
            .and_then(|i| i.instance.clone())
            .filter(|h| self.iure_instance().as_deref() != Some(h.as_str()));
        let feed = match host.as_deref() {
            Some(h) => match self.iure.extras.iter_mut().find(|e| e.host == h) {
                Some(e) => &mut e.feed,
                None => return,
            },
            None => &mut self.iure.feed,
        };
        let mut changed = false;
        for i in feed.items.iter_mut().filter(|i| i.id == id && i.mention == mention && !i.read) {
            i.read = true;
            changed = true;
        }
        if changed {
            feed.unread = feed.unread.saturating_sub(1);
        }
        self.iure_merge_feed();
        let Some(s) = self.iure_remote_for(host.as_deref()) else { return };
        let id = id.to_string();
        let other = host.is_some();
        self.iure_spawn(async move {
            let r = iure::mark_read(&s, mention, &id).await.map(|_| Text::default());
            // El de otra instancia no toca a la principal: la próxima consulta lo corrige.
            Msg::Plain(if other { Ok(Text::default()) } else { r })
        });
    }

    /// Marca todos los avisos como leídos.
    pub fn iure_mark_all_read(&mut self) {
        let unread: Vec<(bool, String)> =
            self.iure.feed.items.iter().filter(|i| !i.read).map(|i| (i.mention, i.id.clone())).take(100).collect();
        for i in &mut self.iure.feed.items {
            i.read = true;
        }
        self.iure.feed.unread = 0;
        // F9.5: también las otras instancias.
        let mut others = Vec::new();
        for e in &mut self.iure.extras {
            let ids: Vec<String> =
                e.feed.items.iter().filter(|i| !i.read && i.mention).map(|i| i.id.clone()).take(100).collect();
            for i in &mut e.feed.items {
                i.read = true;
            }
            e.feed.unread = 0;
            if let Some(s) = e.live() {
                others.push((s, ids));
            }
            // Un fallo aquí no es de la principal: la próxima consulta de avisos lo corrige.
        }
        self.iure_merge_feed();
        for (s, ids) in others {
            self.iure_spawn(async move {
                let _ = iure::call(iurefficient_connect::pim::mark_all_notifications_read(&s)).await;
                for id in &ids {
                    let _ = iure::mark_read(&s, true, id).await;
                }
                Msg::Plain(Ok(Text::default()))
            });
        }
        let Some(s) = self.iure_remote() else { return };
        self.iure_spawn(async move {
            let r = iure::call(iurefficient_connect::pim::mark_all_notifications_read(&s)).await;
            for (_, id) in unread.iter().filter(|(m, _)| *m) {
                let _ = iure::mark_read(&s, true, id).await;
            }
            Msg::Plain(r.map(|_| Text::default()))
        });
    }

    // ------------------------------------------------------------------ vincular y crear

    /// Busca destinos para «Vincular a…» (resultado en [`Session::iure_targets`]) en la instancia
    /// del panel del correo.
    pub fn iure_search_targets(&mut self, q: &str) {
        let b = self.iure_target();
        self.iure_search(q, SCOPE_FOCUS.to_string(), vec![(None, b)]);
    }

    /// F9: busca destinos en **todas** las instancias conectadas (subir una nota, la minuta: no
    /// hay correo que diga cuál). Cada resultado dice de cuál es (`LinkTarget::instance`).
    pub fn iure_search_targets_all(&mut self, q: &str) {
        let sample = matches!(self.iure.backend, Backend::Sample);
        let mut v = Vec::new();
        if !matches!(self.iure.backend, Backend::None) {
            v.push((self.iure_instance(), self.iure.backend.clone()));
        }
        for e in self.iure.extras.iter().filter(|e| e.status.is_ready()) {
            match e.live() {
                Some(s) => v.push((Some(e.host.clone()), Backend::Live(s))),
                None if sample => v.push((Some(e.host.clone()), Backend::Sample)),
                None => {}
            }
        }
        self.iure_search(q, SCOPE_ALL.to_string(), v);
    }

    /// F9: busca destinos solo en la instancia `host` (`None` = la principal): lo que tiene que
    /// quedar donde ya vive otra cosa (las tareas de una minuta).
    pub fn iure_search_targets_in(&mut self, q: &str, host: Option<&str>) {
        let b = self.iure_backend_of(host).unwrap_or(Backend::None);
        let h = host.map(str::to_string).or_else(|| self.iure_instance());
        let scope = format!("host:{}", h.as_deref().unwrap_or_default());
        self.iure_search(q, scope, vec![(h, b)]);
    }

    fn iure_search(&mut self, q: &str, scope: String, backends: Vec<(Option<String>, Backend)>) {
        let q = q.trim().to_string();
        if q == self.iure.targets.0 && scope == self.iure.targets_scope && !self.iure.targets.1.is_empty() {
            return;
        }
        self.iure.targets = (q.clone(), Vec::new(), false);
        self.iure.targets_scope.clone_from(&scope);
        self.iure.targets_left = 0;
        let primary = self.iure_instance();
        for (host, b) in backends.into_iter().take(MAX_EXTRAS.saturating_add(1)) {
            match b {
                Backend::Sample => {
                    let mut v = if host.is_some() && host != primary {
                        iure::sample::targets_second(&q)
                    } else {
                        iure::sample::targets(&q)
                    };
                    for t in &mut v {
                        t.instance.clone_from(&host);
                    }
                    self.iure.targets.1.extend(v);
                }
                Backend::Live(s) => {
                    self.iure.targets_left = self.iure.targets_left.saturating_add(1);
                    self.iure.targets.2 = true;
                    let (q, scope) = (q.clone(), scope.clone());
                    self.iure_spawn(async move {
                        let result = iure::search_targets(&s, &q).await;
                        Msg::Targets { query: q, scope, host, result }
                    });
                }
                Backend::None => {}
            }
        }
    }

    /// Último resultado de búsqueda de destinos: (consulta, destinos, buscando).
    pub fn iure_targets(&self) -> (&str, &[LinkTarget], bool) {
        (&self.iure.targets.0, &self.iure.targets.1, self.iure.targets.2)
    }

    /// Hay acciones de Iurefficient en curso.
    pub fn iure_busy(&self) -> bool {
        self.iure.busy > 0
    }

    /// El correo en texto para mandarlo a la instancia.
    pub fn iure_digest(&mut self, id: MessageId) -> Option<EmailDigest> {
        let env = self.envelope(id).cloned()?;
        let message_id = env.message_id.clone().filter(|m| !m.trim().is_empty())?;
        let text = match self.bodies.get(&id) {
            Some(b) => b.text.clone(),
            None => match self.store.get_raw(id) {
                Ok(raw) => crate::body::parse(&raw).text,
                Err(_) => env.preview.clone(),
            },
        };
        Some(EmailDigest {
            message_id: iuredesk_store::link_key(&message_id),
            from: mailbox_text(&env.from),
            to: mailbox_text(&env.to),
            date: env.date,
            subject: iure::clip(&env.subject, 300),
            text: iure::clip(&text, iure::MAX_EMAIL_TEXT),
        })
    }

    fn iure_action(
        &mut self,
        id: MessageId,
        done: Text,
        run: impl FnOnce(
            Arc<Remote>,
            EmailDigest,
            DateTime<Utc>,
        ) -> std::pin::Pin<Box<dyn Future<Output = Result<Vec<EmailLink>, IureError>> + Send>>,
        sample: impl FnOnce(&EmailDigest, DateTime<Utc>) -> Vec<EmailLink>,
    ) -> Result<(), Text> {
        let Some(digest) = self.iure_digest(id) else {
            return Err(Text::new(
                "This message has no Message-ID; it cannot be linked.",
                "Este mensaje no tiene Message-ID; no se puede vincular.",
            ));
        };
        let now = self.now();
        match self.iure_target() {
            Backend::Sample => {
                let links = sample(&digest, now);
                self.iure_remember(&digest.message_id, &links);
                self.notices.push(Notice { kind: super::NoticeKind::Success, text: done, undo: false, secs: None });
                Ok(())
            }
            Backend::Live(s) => {
                self.iure.busy = self.iure.busy.saturating_add(1);
                let mid = digest.message_id.clone();
                let fut = run(s, digest, now);
                self.iure_spawn(async move { Msg::Done { message_id: mid, result: fut.await, done } });
                Ok(())
            }
            Backend::None => Err(self.iure.status.label()),
        }
    }

    fn iure_remember(&mut self, message_id: &str, links: &[EmailLink]) {
        let instance = self.iure_focus_host();
        for l in links.iter().take(10) {
            let mut l = l.clone();
            if l.instance.is_none() {
                l.instance.clone_from(&instance);
            }
            if let Err(e) = self.store.add_email_link(message_id, &l) {
                self.notices.push(Notice::error(Text::new(
                    format!("The link could not be saved on this computer ({e})."),
                    format!("No se pudo guardar el vínculo en este equipo ({e})."),
                )));
            }
        }
        self.iure.links_gen = self.iure.links_gen.wrapping_add(1);
    }

    /// «Vincular a…»: hace en la instancia lo que admite hoy y lo recuerda localmente.
    pub fn iure_link(&mut self, id: MessageId, target: LinkTarget, opts: LinkOptions) -> Result<(), Text> {
        let done = Text::new(
            format!("Linked to {} {}", target.kind.label().en.to_lowercase(), target.label),
            format!("Vinculado a {} {}", target.kind.label().es.to_lowercase(), target.label),
        );
        let t2 = target.clone();
        self.iure_action(
            id,
            done,
            move |s, d, now| Box::pin(async move { iure::link(&s, &target, &d, opts, now).await }),
            move |_, now| {
                vec![EmailLink {
                    kind: t2.kind.key().into(),
                    id: t2.id.clone(),
                    label: t2.label.clone(),
                    how: match t2.kind {
                        iure::TargetKind::Case | iure::TargetKind::Client => "document",
                        iure::TargetKind::Ticket => "comment",
                        _ => "activity",
                    }
                    .into(),
                    remote_ref: None,
                    created: now,
                    instance: None,
                }]
            },
        )
    }

    /// Olvida un vínculo local (no borra nada en la instancia).
    pub fn iure_unlink(&mut self, id: MessageId, kind: &str, target: &str) {
        let Some(mid) = self.envelope(id).and_then(|e| e.message_id.clone()) else { return };
        let instance = self.iure_focus_host();
        let _ = self.store.remove_email_link(&mid, instance.as_deref(), kind, target);
        self.iure.links_gen = self.iure.links_gen.wrapping_add(1);
    }

    /// El remitente como lead (prellenado del formulario).
    pub fn iure_sender_lead(&mut self, id: MessageId) -> LeadForm {
        let Some(env) = self.envelope(id).cloned() else { return LeadForm::default() };
        let q = self.iure_query(&env);
        LeadForm {
            name: q.name.clone(),
            company: q.org.clone().unwrap_or_default(),
            email: q.email.clone(),
            notes: iure::clip(&format!("Desde el correo «{}»", env.subject), 300),
            ..Default::default()
        }
    }

    /// Pide a la IA de la instancia propuestas de lead para el correo (`persist:false`).
    pub fn iure_suggest_leads(&mut self, id: MessageId) {
        let sender = self.iure_sender_lead(id);
        let Some(d) = self.iure_digest(id) else {
            self.iure.leads = Some((id, LeadSuggestions::Ready(vec![sender])));
            return;
        };
        match self.iure_target() {
            Backend::Live(s) => {
                self.iure.leads = Some((id, LeadSuggestions::Loading));
                self.iure_spawn(async move {
                    let result = iure::suggest_leads(&s, &d, &sender).await;
                    Msg::Leads { message: id, result }
                });
            }
            _ => self.iure.leads = Some((id, LeadSuggestions::Ready(vec![sender]))),
        }
    }

    /// P.17: ticket con el que comparar un mensaje: el vinculado a él o, si no, el abierto del
    /// remitente que ya conoce el panel.
    fn iure_kb_ticket(&mut self, id: MessageId) -> Option<String> {
        let env = self.envelope(id).cloned()?;
        if let Some(mid) = env.message_id.as_deref().filter(|m| !m.trim().is_empty()) {
            let linked = self.iure_links(mid).into_iter().rev().find(|l| l.kind == "ticket" && l.id != "t-new");
            if let Some(l) = linked {
                return Some(l.id);
            }
        }
        let q = self.iure_query(&env);
        let key = self.iure_ctx_key(&q);
        let ctx = match self.iure.contexts.get(&key) {
            Some(CtxEntry::Ready(c, _) | CtxEntry::Failed(Some(c), _, _)) => c,
            _ => return None,
        };
        ctx.tickets.iter().find(|t| !matches!(t.status.as_str(), "resolved" | "closed")).map(|t| t.id.clone())
    }

    /// P.17: pide a la base de conocimiento de tickets cómo contestar un mensaje (soluciones de
    /// tickets resueltos parecidos y respuestas predefinidas). No envía ni crea nada.
    pub fn iure_kb(&mut self, id: MessageId) {
        let digest = self.iure_digest(id).or_else(|| {
            let env = self.envelope(id)?;
            Some(EmailDigest {
                message_id: String::new(),
                from: mailbox_text(&env.from),
                to: mailbox_text(&env.to),
                date: env.date,
                subject: iure::clip(&env.subject, 300),
                text: iure::clip(&env.preview, iure::MAX_EMAIL_TEXT),
            })
        });
        let Some(d) = digest else { return };
        match self.iure_target() {
            Backend::Sample => self.iure.kb = Some((id, KbState::Ready(iure::sample::kb(&d)))),
            Backend::Live(s) => {
                let ticket = self.iure_kb_ticket(id);
                self.iure.kb = Some((id, KbState::Loading));
                self.iure_spawn(async move {
                    let result = iure::kb_answers(&s, &d, ticket.as_deref()).await;
                    Msg::Kb { message: id, result }
                });
            }
            Backend::None => self.iure.kb = Some((id, KbState::Failed(self.iure.status.label()))),
        }
    }

    /// Respuestas de la base de conocimiento pedidas para el mensaje.
    pub fn iure_kb_state(&self, id: MessageId) -> Option<&KbState> {
        self.iure.kb.as_ref().filter(|(m, _)| *m == id).map(|(_, s)| s)
    }

    /// Cierra las respuestas de la base de conocimiento.
    pub fn iure_kb_close(&mut self) {
        self.iure.kb = None;
    }

    /// P.17: abre la respuesta al mensaje con la solución o la respuesta predefinida elegida
    /// arriba del texto citado. Nada se envía: el usuario la revisa en el redactor. Si se comparó
    /// con un ticket, se le avisa a la instancia que la solución se usó.
    pub fn iure_kb_use(&mut self, id: MessageId, pick: KbPick) -> Result<Outcome, Text> {
        let Some((_, KbState::Ready(answers))) = self.iure.kb.as_ref().filter(|(m, _)| *m == id) else {
            return Err(Text::new(
                "Those answers are no longer available.",
                "Esas respuestas ya no están disponibles.",
            ));
        };
        let (text, used) = match &pick {
            KbPick::Solution(i) => {
                let Some(c) = answers.suggestions.get(*i) else {
                    return Err(Text::new(
                        "That solution is no longer available.",
                        "Esa solución ya no está disponible.",
                    ));
                };
                (c.solution.clone(), answers.ticket.clone().map(|t| (t, c.source_id.clone())))
            }
            KbPick::Template(i) => {
                let Some(t) = answers.templates.get(*i) else {
                    return Err(Text::new(
                        "That reply is no longer available.",
                        "Esa respuesta ya no está disponible.",
                    ));
                };
                (t.content.clone(), None)
            }
        };
        let before = self.focused;
        self.focused = Some(id);
        let built = self.reply_like("mail.reply");
        self.focused = before;
        let mut cd = match built {
            Ok(Outcome::Compose(cd)) => cd,
            Ok(_) => {
                return Err(Text::new(
                    "The reply could not be opened for this message.",
                    "No se pudo abrir la respuesta a este mensaje.",
                ));
            }
            Err(e) => return Err(e.text()),
        };
        let paragraphs: Vec<&str> = text.split("\n\n").map(str::trim).filter(|p| !p.is_empty()).take(40).collect();
        for (i, p) in paragraphs.into_iter().enumerate() {
            cd.draft.body.blocks.insert(i, iuredesk_compose::rich::Block::paragraph(p));
        }
        self.request_focus(id);
        if let (Some((ticket, source)), Backend::Live(s)) = (used, self.iure_target()) {
            self.iure_spawn(async move { Msg::KbUsed(iure::kb_used(&s, &ticket, &source).await) });
        }
        Ok(Outcome::Compose(cd))
    }

    /// Propuestas de lead del mensaje.
    pub fn iure_lead_suggestions(&self, id: MessageId) -> Option<&LeadSuggestions> {
        self.iure.leads.as_ref().filter(|(m, _)| *m == id).map(|(_, s)| s)
    }

    /// Crea el lead (tras confirmarlo el usuario) y registra el correo como actividad.
    pub fn iure_create_lead(&mut self, id: MessageId, form: LeadForm) -> Result<(), Text> {
        if form.name.trim().is_empty() {
            return Err(Text::new("The lead needs a name.", "El lead necesita nombre."));
        }
        let done = Text::new(format!("Lead created: {}", form.name), format!("Lead creado: {}", form.name));
        let f2 = form.clone();
        self.iure_action(
            id,
            done,
            move |s, d, now| Box::pin(async move { iure::create_lead(&s, &form, &d, now).await }),
            move |_, now| {
                vec![EmailLink {
                    kind: "lead".into(),
                    id: "l-new".into(),
                    label: f2.name.clone(),
                    how: "created".into(),
                    remote_ref: None,
                    created: now,
                    instance: None,
                }]
            },
        )
    }

    /// Ticket prellenado desde el correo.
    pub fn iure_ticket_form(&mut self, id: MessageId) -> TicketForm {
        let Some(env) = self.envelope(id).cloned() else { return TicketForm::default() };
        let q = self.iure_query(&env);
        let text = self.iure_digest(id).map(|d| d.text).unwrap_or_else(|| env.preview.clone());
        TicketForm {
            title: iure::clip(iuredesk_model::normalize_subject(&env.subject).0.as_str(), 200),
            description: iure::clip(&text, 4_000),
            priority: "medium".into(),
            requester_name: q.name,
            requester_email: q.email,
        }
    }

    /// Crea un ticket desde el correo.
    pub fn iure_create_ticket(&mut self, id: MessageId, form: TicketForm) -> Result<(), Text> {
        if form.title.trim().is_empty() {
            return Err(Text::new("The ticket needs a title.", "El ticket necesita título."));
        }
        let done = Text::new(format!("Ticket created: {}", form.title), format!("Ticket creado: {}", form.title));
        let f2 = form.clone();
        self.iure_action(
            id,
            done,
            move |s, _, now| Box::pin(async move { iure::create_ticket(&s, &form, now).await }),
            move |_, now| {
                vec![EmailLink {
                    kind: "ticket".into(),
                    id: "t-new".into(),
                    label: format!("TK-1099 · {}", f2.title),
                    how: "created".into(),
                    remote_ref: None,
                    created: now,
                    instance: None,
                }]
            },
        )
    }

    /// Tarea prellenada desde el correo (vence en dos días; del primer caso si hay uno).
    pub fn iure_task_form(&mut self, id: MessageId) -> TaskForm {
        let Some(env) = self.envelope(id).cloned() else { return TaskForm::default() };
        let (base, _) = iuredesk_model::normalize_subject(&env.subject);
        let who = env.from.first().map(|m| m.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| m.addr.clone()));
        let case_id = self
            .iure_panel(id)
            .context
            .and_then(|c| c.cases.first().map(|c| c.id.clone()))
            .filter(|c| !c.starts_with("c-") || self.is_sample());
        TaskForm {
            title: iure::clip(&format!("Responder: {base}"), 200),
            notes: iure::clip(&format!("Correo de {} — «{}»", who.unwrap_or_default(), env.subject), 1_000),
            due: Some(self.today() + chrono::Duration::days(2)),
            case_id,
        }
    }

    /// Crea una tarea en Iurefficient desde el correo.
    pub fn iure_create_task(&mut self, id: MessageId, form: TaskForm) -> Result<(), Text> {
        if form.title.trim().is_empty() {
            return Err(Text::new("The task needs a title.", "La tarea necesita título."));
        }
        let done = Text::new(format!("Task created: {}", form.title), format!("Tarea creada: {}", form.title));
        let f2 = form.clone();
        self.iure_action(
            id,
            done,
            move |s, _, now| Box::pin(async move { iure::create_task(&s, &form, now).await }),
            move |_, now| {
                vec![EmailLink {
                    kind: "task".into(),
                    id: "it-new".into(),
                    label: f2.title.clone(),
                    how: "created".into(),
                    remote_ref: None,
                    created: now,
                    instance: None,
                }]
            },
        )
    }

    /// «Responder vía la dirección de la oportunidad»: abre una respuesta con `Reply-To` y `Bcc`
    /// del buzón de ventas para que la instancia archive el envío y la contestación.
    pub fn iure_reply_via(&mut self, id: MessageId, opportunity: &str) {
        match self.iure_target() {
            Backend::Sample => {
                let addr = CrmReplyAddress {
                    reply_to: format!("ventas+opp-{opportunity}@demo.iurefficient.com"),
                    bcc: Some("ventas@demo.iurefficient.com".into()),
                };
                self.iure_open_reply(id, Ok(Some(addr)));
            }
            Backend::Live(s) => {
                self.iure.busy = self.iure.busy.saturating_add(1);
                let opp = opportunity.to_string();
                self.iure_spawn(async move {
                    let result = iure::reply_address(&s, &opp).await;
                    Msg::Reply { message: id, result }
                });
            }
            Backend::None => self.notices.push(Notice::error(self.iure.status.label())),
        }
    }

    fn iure_open_reply(&mut self, id: MessageId, result: Result<Option<CrmReplyAddress>, IureError>) {
        let addr = match result {
            Ok(Some(a)) => a,
            Ok(None) => {
                self.notices.push(Notice::info(
                    "This opportunity has no sales mailbox set up on the instance. Reply normally.",
                    "Esta oportunidad no tiene buzón de ventas configurado en la instancia. Responde normalmente.",
                ));
                return;
            }
            Err(e) => {
                self.iure_on_error(&e);
                self.notices.push(Notice::error(e.text()));
                return;
            }
        };
        if self.focused != Some(id) {
            self.request_focus(id);
            self.focused = Some(id);
        }
        match self.reply_like("mail.reply") {
            Ok(Outcome::Compose(mut cd)) => {
                let ident: &mut Identity = &mut cd.draft.identity;
                ident.reply_to = Some(iure::clip(&addr.reply_to, 254));
                if let Some(b) = addr.bcc.filter(|b| b.contains('@')) {
                    cd.draft.bcc.push(Mailbox::new("", iure::clip(&b, 254)));
                }
                self.iure.pending_compose.push(*cd);
            }
            Ok(_) => {}
            Err(e) => self.notices.push(Notice::error(e.text())),
        }
    }

    // ------------------------------------------------------------------ fondo

    /// Un error de lo que pidió el panel: va a su instancia (la principal u otra elegida).
    fn iure_on_error(&mut self, e: &IureError) {
        let h = self.iure_focus_extra().map(|x| x.host.clone());
        match h {
            Some(h) => self.iure_on_error_of(&h, e),
            None => self.iure_on_error_primary(e),
        }
    }

    /// Un error de otra instancia: la apaga a ella sola.
    fn iure_on_error_of(&mut self, host: &str, e: &IureError) {
        if let Some(x) = self.iure.extras.iter_mut().find(|x| x.host == host) {
            x.on_error(e);
        }
    }

    fn iure_on_error_primary(&mut self, e: &IureError) {
        if !e.affects_status() {
            return;
        }
        let (host, email, _) = self.iure.who.clone().unwrap_or_default();
        match e {
            IureError::Offline(why) => {
                if matches!(self.iure.status, IureStatus::Ready { .. }) {
                    self.iure.status = IureStatus::Offline { host, email, reason: why.clone() };
                }
            }
            IureError::Expired => {
                self.iure.status = IureStatus::Expired { host, email };
                self.iure.backend = Backend::None;
            }
            IureError::Terms => self.iure.status = IureStatus::TermsRequired { host, email },
            IureError::Server(_) => {}
        }
    }

    fn iure_on_success(&mut self) {
        if matches!(self.iure.status, IureStatus::Offline { .. } | IureStatus::TermsRequired { .. })
            && let Some((host, email, name)) = self.iure.who.clone()
        {
            self.iure.status = IureStatus::Ready { host, email, name };
        }
    }

    /// Atiende Iurefficient (desde `poll`).
    pub(crate) fn poll_iure(&mut self, events: &mut Vec<Event>) {
        let current = self.iure.generation;
        let mut n = 0usize;
        while let Ok((generation, msg)) = self.iure.rx.try_recv() {
            n += 1;
            if n > 1_000 {
                break;
            }
            // Las respuestas del inicio de sesión valen aunque haya cambiado la generación.
            if generation != current && !matches!(msg, Msg::Login(_)) {
                continue;
            }
            self.iure_handle(msg);
        }
        events.extend(self.iure.pending_compose.drain(..).map(|cd| Event::Compose(Box::new(cd))));
        self.poll_iure_extras();
        if !matches!(self.iure.backend, Backend::Live(_)) {
            return;
        }
        let now = Instant::now();
        // Consulta del panel tras la espera.
        if let Some((key, q, at)) = self.iure.want.take() {
            if at.elapsed() < DEBOUNCE {
                self.iure.want = Some((key, q, at));
            } else if self.iure.inflight.insert(key.clone())
                && let Some(s) = self.iure_remote_for(key.split_once(CTX_HOST_SEP).map(|(h, _)| h))
            {
                self.iure_spawn(async move {
                    let result = iure::lookup(&s, &q).await;
                    Msg::Context { key, result }
                });
            }
        }
        if self.iure.status.is_ready() && self.iure.prefetch.due(now) {
            self.iure_prefetch(now);
        }
        // Con los términos pendientes los avisos también sondean: así «Reintentar» (o aceptar los
        // términos en la web) vuelve a «Listo» aunque no haya consulta del panel pendiente.
        let live = matches!(
            self.iure.status,
            IureStatus::Ready { .. } | IureStatus::Offline { .. } | IureStatus::TermsRequired { .. }
        );
        if live
            && !self.iure.feed_busy
            && self.iure.feed_next.is_some_and(|t| now >= t)
            && let Some(s) = self.iure_remote()
        {
            self.iure.feed_busy = true;
            self.iure_spawn(async move { Msg::Feed(iure::fetch_feed(&s).await) });
        }
        if self.iure.status.is_ready()
            && !self.iure.agenda_busy
            && self.iure.agenda_next.is_some_and(|t| now >= t)
            && let Some(s) = self.iure_remote()
        {
            self.iure.agenda_busy = true;
            let user = self.iure.user_id.clone();
            let today = self.today();
            let (from, to) = (
                self.zone.day_start(today - chrono::Duration::days(AGENDA_PAST_DAYS)),
                self.zone.day_start(today + chrono::Duration::days(AGENDA_FUTURE_DAYS)),
            );
            self.iure_spawn(async move {
                let uid = match user {
                    Some(u) => u,
                    None => match iure::user_id(&s).await {
                        Ok(u) => u,
                        Err(e) => return Msg::Agenda { result: Err(e), user: None },
                    },
                };
                let result = iure::fetch_agenda(&s, &uid, from, to).await;
                Msg::Agenda { result, user: Some(uid) }
            });
        }
    }

    /// F9.5: avisos y agenda de las otras instancias, cada una a su ritmo.
    fn poll_iure_extras(&mut self) {
        let now = Instant::now();
        let today = self.today();
        let (from, to) = (
            self.zone.day_start(today - chrono::Duration::days(AGENDA_PAST_DAYS)),
            self.zone.day_start(today + chrono::Duration::days(AGENDA_FUTURE_DAYS)),
        );
        let mut spawn: Vec<std::pin::Pin<Box<dyn Future<Output = Msg> + Send>>> = Vec::new();
        for e in &mut self.iure.extras {
            let Some(s) = e.live() else { continue };
            if !e.feed_busy && e.feed_next.is_some_and(|t| now >= t) {
                e.feed_busy = true;
                let (s, host) = (Arc::clone(&s), e.host.clone());
                spawn.push(Box::pin(async move { Msg::ExtraFeed { host, result: iure::fetch_feed(&s).await } }));
            }
            if !e.agenda_busy && e.agenda_next.is_some_and(|t| now >= t) {
                e.agenda_busy = true;
                let (user, host) = (e.user_id.clone(), e.host.clone());
                spawn.push(Box::pin(async move {
                    let uid = match user {
                        Some(u) => u,
                        None => match iure::user_id(&s).await {
                            Ok(u) => u,
                            Err(e) => return Msg::ExtraAgenda { host, result: Err(e), user: None },
                        },
                    };
                    let result = iure::fetch_agenda(&s, &uid, from, to).await;
                    Msg::ExtraAgenda { host, result, user: Some(uid) }
                }));
            }
        }
        for f in spawn {
            self.iure_spawn(f);
        }
    }

    /// F9.5: respuesta de una de las otras instancias.
    fn iure_handle_extra(&mut self, msg: Msg) {
        let every = self.iure_poll_every();
        match msg {
            Msg::ExtraConnected { host, status, session } => {
                let Some(e) = self.iure.extras.iter_mut().find(|e| e.host == host) else { return };
                let (st, sess) = match (status, session) {
                    (IurefficientStatus::Ready { host, email, name }, Some(s)) => {
                        (IureStatus::Ready { host, email, name }, Some(s))
                    }
                    (IurefficientStatus::Ready { host, email, .. }, None) => {
                        (IureStatus::Offline { host, email, reason: String::new() }, None)
                    }
                    (IurefficientStatus::NotConfigured, _) => (IureStatus::NotConfigured, None),
                    (IurefficientStatus::Expired { host, email }, _) => (IureStatus::Expired { host, email }, None),
                    (IurefficientStatus::Offline { host, email, reason }, _) => {
                        (IureStatus::Offline { host, email, reason }, None)
                    }
                    (IurefficientStatus::TermsRequired { host, email }, _) => {
                        (IureStatus::TermsRequired { host, email }, None)
                    }
                };
                *e = Extra::new(host, st, sess);
            }
            Msg::ExtraFeed { host, result } => {
                let Some(e) = self.iure.extras.iter_mut().find(|e| e.host == host) else { return };
                e.feed_busy = false;
                match result {
                    Ok(f) => {
                        e.feed = f;
                        e.feed_failures = 0;
                        e.feed_next = Some(Instant::now() + every);
                    }
                    Err(err) => {
                        e.on_error(&err);
                        e.feed_failures = e.feed_failures.saturating_add(1).min(6);
                        e.feed_next = Some(Instant::now() + Extra::backoff(every, e.feed_failures));
                    }
                }
                self.iure_merge_feed();
            }
            Msg::ExtraAgenda { host, result, user } => {
                let Some(e) = self.iure.extras.iter_mut().find(|e| e.host == host) else { return };
                e.agenda_busy = false;
                e.agenda_next = Some(Instant::now() + AGENDA_EVERY);
                if user.is_some() {
                    e.user_id = user;
                }
                match result {
                    Ok(a) => self.iure_apply_agenda_for(&host, &a),
                    Err(err) => e.on_error(&err),
                }
            }
            _ => {}
        }
    }

    fn iure_poll_every(&self) -> Duration {
        Duration::from_secs(u64::from(self.prefs.iure_poll_secs.clamp(60, 3_600)))
    }

    fn iure_handle(&mut self, msg: Msg) {
        if matches!(msg, Msg::ExtraConnected { .. } | Msg::ExtraFeed { .. } | Msg::ExtraAgenda { .. }) {
            self.iure_handle_extra(msg);
            return;
        }
        match msg {
            Msg::Connected { status, session } => {
                let st = match status {
                    IurefficientStatus::Ready { host, email, name } => {
                        if let Some(s) = session {
                            self.iure_set_ready(s, email, name);
                            return;
                        }
                        IureStatus::Offline { host, email, reason: String::new() }
                    }
                    IurefficientStatus::NotConfigured => IureStatus::NotConfigured,
                    IurefficientStatus::Expired { host, email } => IureStatus::Expired { host, email },
                    IurefficientStatus::Offline { host, email, reason } => IureStatus::Offline { host, email, reason },
                    IurefficientStatus::TermsRequired { host, email } => IureStatus::TermsRequired { host, email },
                };
                if let Some(h) = st.host() {
                    self.iure.who = Some((h.to_string(), st.email().unwrap_or_default().to_string(), None));
                }
                self.iure.status = st;
            }
            Msg::Context { key, result } => {
                self.iure.inflight.remove(&key);
                self.iure.prefetch.finish(&key, result.is_ok(), Instant::now());
                if self.iure.contexts.len() >= CONTEXT_CACHE {
                    self.iure.contexts.retain(|_, e| match e {
                        CtxEntry::Ready(_, at) => at.elapsed() < CONTEXT_TTL,
                        CtxEntry::Failed(..) => false,
                    });
                    if self.iure.contexts.len() >= CONTEXT_CACHE {
                        self.iure.contexts.clear();
                    }
                }
                let primary = !key.contains(CTX_HOST_SEP);
                match result {
                    Ok(c) => {
                        if primary {
                            self.iure_on_success();
                        }
                        let related = !c.is_empty();
                        self.iure.contexts.insert(key, CtxEntry::Ready(c, Instant::now()));
                        // UX-5: una relación nueva cambia la pestaña «Iurefficient» y su contador.
                        if related {
                            self.iure_relations_changed();
                        }
                    }
                    Err(e) => {
                        match key.split_once(CTX_HOST_SEP) {
                            Some((h, _)) => {
                                let h = h.to_string();
                                self.iure_on_error_of(&h, &e);
                            }
                            None => self.iure_on_error_primary(&e),
                        }
                        let old = match self.iure.contexts.remove(&key) {
                            Some(CtxEntry::Ready(c, _) | CtxEntry::Failed(Some(c), _, _)) => Some(c),
                            _ => None,
                        };
                        self.iure.contexts.insert(key, CtxEntry::Failed(old, e.text(), Instant::now()));
                    }
                }
            }
            Msg::Targets { query, scope, host, result } => {
                if query != self.iure.targets.0 || scope != self.iure.targets_scope {
                    return;
                }
                self.iure.targets_left = self.iure.targets_left.saturating_sub(1);
                self.iure.targets.2 = self.iure.targets_left > 0;
                match result {
                    Ok(mut v) => {
                        for t in &mut v {
                            t.instance.clone_from(&host);
                        }
                        // La principal primero; las demás, juntas por instancia.
                        let primary = self.iure_instance();
                        self.iure.targets.1.extend(v);
                        self.iure
                            .targets
                            .1
                            .sort_by_key(|t| (t.instance.is_some() && t.instance != primary, t.instance.clone()));
                        self.iure.targets.1.truncate(MAX_TARGETS);
                    }
                    // Una instancia que falla no esconde lo que encontraron las demás.
                    Err(e) => {
                        if scope == SCOPE_FOCUS {
                            self.iure_on_error(&e);
                        } else {
                            self.iure_on_error_at(host.as_deref(), &e);
                        }
                        let t = e.text();
                        let text = match self.iure_instance_name(host.as_deref()).filter(|_| scope != SCOPE_FOCUS) {
                            Some(n) => Text::new(format!("{n}: {}", t.en), format!("{n}: {}", t.es)),
                            None => t,
                        };
                        self.notices.push(Notice::error(text));
                    }
                }
            }
            Msg::Feed(r) => {
                self.iure.feed_busy = false;
                match r {
                    Ok(f) => {
                        self.iure_on_success();
                        self.iure.feed = f;
                        self.iure_merge_feed();
                        self.iure.feed_failures = 0;
                        self.iure.feed_next = Some(Instant::now() + self.iure_poll_every());
                    }
                    Err(e) => {
                        self.iure_on_error_primary(&e);
                        self.iure.feed_failures = self.iure.feed_failures.saturating_add(1).min(6);
                        let wait = self
                            .iure_poll_every()
                            .saturating_mul(1u32 << self.iure.feed_failures.min(5))
                            .min(MAX_BACKOFF);
                        self.iure.feed_next = Some(Instant::now() + wait);
                    }
                }
            }
            Msg::Agenda { result, user } => {
                self.iure.agenda_busy = false;
                if user.is_some() {
                    self.iure.user_id = user;
                }
                match result {
                    Ok(a) => {
                        self.iure_on_success();
                        self.iure_apply_agenda(&a);
                        self.iure.agenda_next = Some(Instant::now() + AGENDA_EVERY);
                    }
                    Err(e) => {
                        self.iure_on_error_primary(&e);
                        self.iure.agenda_next = Some(Instant::now() + AGENDA_EVERY);
                    }
                }
            }
            Msg::Done { message_id, result, done } => {
                self.iure.busy = self.iure.busy.saturating_sub(1);
                match result {
                    Ok(links) => {
                        self.iure_on_success();
                        self.iure_remember(&message_id, &links);
                        self.notices.push(Notice {
                            kind: super::NoticeKind::Success,
                            text: done,
                            undo: false,
                            secs: None,
                        });
                        // Lo nuevo aparece en la próxima consulta.
                        self.iure.contexts.clear();
                    }
                    Err(e) => {
                        self.iure_on_error(&e);
                        self.notices.push(Notice::error(e.text()));
                    }
                }
            }
            Msg::Leads { message, result } => {
                let st = match result {
                    Ok(v) => LeadSuggestions::Ready(v),
                    Err(e) => {
                        self.iure_on_error(&e);
                        LeadSuggestions::Failed(e.text())
                    }
                };
                if self.iure.leads.as_ref().is_some_and(|(m, _)| *m == message) {
                    self.iure.leads = Some((message, st));
                }
            }
            Msg::Kb { message, result } => {
                let st = match result {
                    Ok(a) => {
                        self.iure_on_success();
                        KbState::Ready(a)
                    }
                    Err(e) => {
                        self.iure_on_error(&e);
                        KbState::Failed(e.text())
                    }
                };
                if self.iure.kb.as_ref().is_some_and(|(m, _)| *m == message) {
                    self.iure.kb = Some((message, st));
                }
            }
            Msg::KbUsed(r) => {
                if let Err(e) = r {
                    self.iure_on_error(&e);
                }
            }
            Msg::Login(LoginMsg::NeedsTotp { session, token }) => {
                self.iure.pending_totp = Some((session, token));
                self.iure.login = LoginState { busy: false, needs_totp: true, error: None, done: false };
            }
            Msg::Login(LoginMsg::Failed(t)) => {
                let needs_totp = self.iure.pending_totp.is_some();
                self.iure.login = LoginState { busy: false, needs_totp, error: Some(t), done: false };
            }
            Msg::Login(LoginMsg::Done { session, name, email }) => {
                self.iure.pending_totp = None;
                self.iure.login = LoginState { done: true, ..Default::default() };
                // Se recuerda la sesión (nunca la contraseña) para las demás apps de la suite.
                let acc = session.account().clone();
                if let Some(v) = self.iure_vault()
                    && let Ok(json) = serde_json::to_string(&session.export())
                    && let Err(e) = v.write(&acc, &json)
                {
                    self.notices.push(Notice::error(Text::new(
                        format!("Signed in, but the session could not be remembered ({e})."),
                        format!("Sesión iniciada, pero no se pudo recordar ({e})."),
                    )));
                }
                let _ = shared_entry_user(&acc);
                // F9.6: con la principal ya conectada a otra instancia, esta se agrega aparte.
                let host = acc.host();
                let other = self.iure.status.is_ready() && self.iure_instance().is_some_and(|h| h != host);
                if other {
                    self.iure_add_other(acc, session, email, name);
                    return;
                }
                match &mut self.iure.setup {
                    Some(IureSetup::System) => {
                        let _ = iurefficient_connect::account::set_active(&acc, APP);
                        self.iure_registry_changed();
                    }
                    Some(IureSetup::Several { accounts, .. }) => {
                        accounts.retain(|a| a.host() != host);
                        accounts.insert(0, acc);
                    }
                    _ => {}
                }
                self.iure.generation = self.iure.generation.wrapping_add(1);
                self.iure_set_ready(session, email, name);
                self.notices.push(Notice::success("Connected to Iurefficient", "Conectado a Iurefficient"));
            }
            Msg::Reply { message, result } => {
                self.iure.busy = self.iure.busy.saturating_sub(1);
                if result.is_ok() {
                    self.iure_on_success();
                }
                self.iure_open_reply(message, result);
            }
            Msg::Terms(r) => {
                if let Ok(t) = r
                    && self.iure.terms.as_ref() != Some(&t)
                {
                    self.iure.terms = Some(t);
                    self.data_gen = self.data_gen.wrapping_add(1);
                }
            }
            Msg::Commitments { doc, result } => {
                if self.iure.commitments.as_ref().is_some_and(|(d, _)| *d == doc) {
                    let host = self.iure.commitments_host.clone();
                    let st = match result {
                        Ok((items, case_id)) => {
                            self.iure_on_success_at(host.as_deref());
                            CommitmentsState::Ready { items, case_id }
                        }
                        Err(e) => {
                            self.iure_on_error_at(host.as_deref(), &e);
                            CommitmentsState::Failed(e.text())
                        }
                    };
                    self.iure.commitments = Some((doc, st));
                }
            }
            Msg::CommitmentsApplied { doc, result } => match result {
                Ok(n) => {
                    let host = self.iure.commitments_host.clone();
                    self.iure_on_success_at(host.as_deref());
                    if self.iure.commitments.as_ref().is_some_and(|(d, _)| *d == doc) {
                        self.iure.commitments = Some((doc, CommitmentsState::Applied(n)));
                    }
                    // Las tareas nuevas llegan con la agenda (la de su instancia).
                    match host.filter(|h| self.iure_is_other(Some(h.as_str()))) {
                        Some(h) => {
                            if let Some(x) = self.iure.extras.iter_mut().find(|x| x.host == h) {
                                x.agenda_next = Some(Instant::now());
                            }
                        }
                        None => self.iure.agenda_next = Some(Instant::now()),
                    }
                    self.notices.push(Notice::success(
                        format!("{n} tasks created in Iurefficient from the minutes."),
                        format!("{n} tareas creadas en Iurefficient con la minuta."),
                    ));
                }
                Err(e) => {
                    let host = self.iure.commitments_host.clone();
                    self.iure_on_error_at(host.as_deref(), &e);
                    let t = e.text();
                    if self.iure.commitments.as_ref().is_some_and(|(d, _)| *d == doc) {
                        self.iure.commitments = Some((doc, CommitmentsState::Failed(t.clone())));
                    }
                    self.notices.push(Notice::error(Text::new(
                        format!("No tasks were created: {}", t.en),
                        format!("No se crearon las tareas: {}", t.es),
                    )));
                }
            },
            Msg::ExtraConnected { .. } | Msg::ExtraFeed { .. } | Msg::ExtraAgenda { .. } => {}
            Msg::Minutes { note, job, result } => {
                self.iure.minutes_busy.remove(&note);
                match result {
                    Ok(doc) => {
                        self.iure_on_success_at(job.instance.as_deref());
                        match self.iure_save_minutes(&job, &doc) {
                            Ok(()) => {
                                let where_ =
                                    if job.folder.is_empty() { String::new() } else { format!(" ({})", job.folder) };
                                self.notices.push(Notice::success(
                                    format!("Minutes from Iurefficient saved next to the transcript{where_}."),
                                    format!("Minuta de Iurefficient guardada junto a la transcripción{where_}."),
                                ));
                            }
                            Err(t) => self.notices.push(Notice::error(t)),
                        }
                    }
                    Err(e) => {
                        self.iure_on_error_at(job.instance.as_deref(), &e);
                        let t = e.text();
                        self.notices.push(Notice::error(Text::new(
                            format!("No minutes: {}", t.en),
                            format!("Sin minuta: {}", t.es),
                        )));
                    }
                }
            }
            Msg::PlainOf { host, result } => match result {
                Ok(t) => {
                    self.iure_on_success_at(host.as_deref());
                    if !t.en.is_empty() {
                        self.notices.push(Notice::success(t.en, t.es));
                    }
                }
                Err(e) => {
                    self.iure_on_error_at(host.as_deref(), &e);
                    self.notices.push(Notice::error(e.text()));
                }
            },
            Msg::Plain(r) => match r {
                Ok(t) => {
                    self.iure_on_success();
                    if !t.en.is_empty() {
                        self.notices.push(Notice::success(t.en, t.es));
                    }
                }
                Err(e) => {
                    self.iure_on_error(&e);
                    self.notices.push(Notice::error(e.text()));
                }
            },
        }
    }

    // ------------------------------------------------------------------ agenda en el almacén

    /// Instancia conectada (`host[:puerto]`): la de la sesión o, sin ella, la del estado.
    pub fn iure_instance(&self) -> Option<String> {
        match &self.iure.backend {
            Backend::Live(s) => Some(s.account().host()),
            _ => self.iure.status.host().map(str::to_string),
        }
    }

    /// F9.4: lo de antes de F9.4, cuando había una sola instancia y nada decía cuál (vínculos de
    /// correo, calendario y lista «Iurefficient», id de cuenta), pasa a `host` la primera vez que
    /// una instancia se conecta. Una sola vez: después, cada instancia tiene lo suyo. Devuelve si
    /// cambió algún calendario o lista. Si algo falla no se pone la marca y se reintenta.
    fn iure_adopt_legacy(&mut self, host: &str) -> bool {
        if host.trim().is_empty() || self.store.sync_state(LEGACY_OWNER_KEY).ok().flatten().is_some() {
            return false;
        }
        let mut ok = self.store.claim_email_links(host).is_ok();
        if let Ok(Some(id)) = self.store.sync_state(ACCOUNT_KEY)
            && self.store.sync_state(&account_key(host)).ok().flatten().is_none()
        {
            ok &= self.store.put_sync_state(&account_key(host), &id).is_ok();
        }
        let mut changed = false;
        match self.store.calendars() {
            Ok(cals) if !cals.iter().any(|c| c.remote_path == iure::calendar_path(host)) => {
                if let Some(mut c) = cals.into_iter().find(|c| c.remote_path == IURE_CALENDAR_PATH) {
                    c.remote_path = iure::calendar_path(host);
                    ok &= self.store.put_calendar(&c).is_ok();
                    changed = true;
                }
            }
            Ok(_) => {}
            Err(_) => ok = false,
        }
        match self.store.task_lists() {
            Ok(lists) if !lists.iter().any(|l| l.remote_path == iure::tasks_path(host)) => {
                if let Some(mut l) = lists.into_iter().find(|l| l.remote_path == IURE_TASKS_PATH) {
                    l.remote_path = iure::tasks_path(host);
                    ok &= self.store.put_task_list(&l).is_ok();
                    changed = true;
                }
            }
            Ok(_) => {}
            Err(_) => ok = false,
        }
        if ok {
            let _ = self.store.put_sync_state(LEGACY_OWNER_KEY, host.as_bytes());
        }
        self.iure.links_gen = self.iure.links_gen.wrapping_add(1);
        changed
    }

    /// Id de cuenta de la fuente «Iurefficient» de `host` (lo reserva si falta).
    fn iure_account(&self, host: &str) -> Option<AccountId> {
        let key = account_key(host);
        if let Ok(Some(b)) = self.store.sync_state(&key)
            && let Ok(arr) = <[u8; 8]>::try_from(b.as_slice())
        {
            let id = u64::from_le_bytes(arr);
            if id != 0 {
                return Some(AccountId(id));
            }
        }
        let id = self.store.new_account_id().ok()?;
        self.store.put_sync_state(&key, &id.get().to_le_bytes()).ok()?;
        Some(id)
    }

    /// Calendarios que copian la agenda de alguna instancia (para no repetir las citas del usuario).
    pub(crate) fn iure_calendars(&self) -> Vec<iuredesk_model::CalendarId> {
        self.calendars.iter().filter(|c| iure::is_calendar_path(&c.remote_path)).map(|c| c.id).collect()
    }

    /// Nombre de la fuente de `host`: «Iurefficient» si es la única; con varias, con su instancia.
    fn iure_source_name(&self, host: &str, others: bool) -> String {
        // F9.6: con alias en el registro, ese nombre (aunque sea la única).
        let alias = self
            .iure_registry()
            .and_then(|r| r.find(host).map(|e| e.alias.trim().to_string()))
            .filter(|a| !a.is_empty());
        match alias {
            Some(a) => format!("Iurefficient · {a}"),
            None if others => format!("Iurefficient · {host}"),
            None => "Iurefficient".into(),
        }
    }

    /// Calendario «Iurefficient» de `host` en el almacén (lo crea si falta).
    fn iure_calendar(&self, host: &str, account: AccountId) -> Option<Calendar> {
        let path = iure::calendar_path(host);
        let cals = self.store.calendars().ok()?;
        if let Some(c) = cals.iter().find(|c| c.remote_path == path) {
            return Some(c.clone());
        }
        let others = cals.iter().any(|c| iure::is_calendar_path(&c.remote_path));
        let mut c = Calendar {
            id: iuredesk_model::CalendarId::UNASSIGNED,
            account,
            name: self.iure_source_name(host, others),
            color: Some(IURE_COLOR),
            remote_path: path,
            read_only: true,
            sync_token: None,
        };
        c.id = self.store.put_calendar(&c).ok()?;
        Some(c)
    }

    /// Lista «Iurefficient» de `host` en el almacén (la crea si falta).
    fn iure_task_list(&self, host: &str, account: AccountId) -> Option<TaskList> {
        let path = iure::tasks_path(host);
        let lists = self.store.task_lists().ok()?;
        if let Some(l) = lists.iter().find(|l| l.remote_path == path) {
            return Some(l.clone());
        }
        let others = lists.iter().any(|l| iure::is_tasks_path(&l.remote_path));
        let mut l = TaskList {
            id: TaskListId::UNASSIGNED,
            account: Some(account),
            name: self.iure_source_name(host, others),
            remote_path: path,
            sync_token: None,
        };
        l.id = self.store.put_task_list(&l).ok()?;
        Some(l)
    }

    /// Copia la agenda y las tareas abiertas de la instancia al almacén (fuente propia: no la
    /// toca `pim-sync`). Lo que ya no está en la instancia se quita.
    fn iure_apply_agenda(&mut self, a: &Agenda) {
        let Some(host) = self.iure_instance() else { return };
        // Solo la principal adopta lo de antes de F9.4.
        if self.iure_adopt_legacy(&host) {
            self.iure_refresh_calendars();
        }
        self.iure_apply_agenda_for(&host, a);
    }

    fn iure_refresh_calendars(&mut self) {
        if let Ok(c) = self.store.calendars() {
            self.calendars = c;
        }
        self.events_cache = None;
        self.data_gen = self.data_gen.wrapping_add(1);
    }

    /// Copia la agenda y las tareas abiertas de la instancia `host` a su calendario y su lista.
    fn iure_apply_agenda_for(&mut self, host: &str, a: &Agenda) {
        let host = host.to_string();
        let mut changed = false;
        let Some(account) = self.iure_account(&host) else { return };
        // F9.5: se empareja por el id en la instancia, no por el id remoto entero: lo copiado antes
        // (`iure:<id>`) se actualiza en su sitio con el id nuevo (`iure:<host>|<id>`) y conserva
        // su id local (y lo que apunte a él).
        let key = |rid: &str| iure::parse_remote_id(rid).map_or_else(|| rid.to_string(), |(_, id)| id.to_string());
        // BUG-IURECAL (2026-11-25): antes se leía con `events_between(MIN_UTC, MAX_UTC)`, que pasa
        // del rango máximo y daba error; el error se tomaba como «calendario vacío» y cada vez se
        // volvía a insertar toda la agenda (13 copias de una cita). Ahora se lee el calendario
        // entero y, si no se puede leer, no se toca; las copias que ya hubiera se quitan.
        if let Some(cal) = self.iure_calendar(&host, account)
            && let Ok(old) = self.store.events_in_calendar(cal.id)
        {
            let mut by_remote: HashMap<String, CalEvent> = HashMap::new();
            for e in old {
                let Some(rid) = e.remote_id.as_deref().map(key) else { continue };
                match by_remote.get(&rid) {
                    // Copia repetida de la misma cita: se borra y queda una.
                    Some(_) => {
                        if self.store.delete_event(e.id).is_ok() {
                            changed = true;
                        }
                    }
                    None => {
                        by_remote.insert(rid, e);
                    }
                }
            }
            let mut seen = HashSet::new();
            for e in a.events.iter().take(2_000) {
                let Some(new) = event_from_remote(e, cal.id, &host) else { continue };
                let rid = key(new.remote_id.as_deref().unwrap_or_default());
                seen.insert(rid.clone());
                let mut new = new;
                if let Some(cur) = by_remote.get(&rid) {
                    new.id = cur.id;
                    if *cur == new {
                        continue;
                    }
                }
                if self.store.put_event(&new).is_ok() {
                    changed = true;
                }
            }
            for (rid, e) in &by_remote {
                if !seen.contains(rid) && self.store.delete_event(e.id).is_ok() {
                    changed = true;
                }
            }
        }
        if let Some(list) = self.iure_task_list(&host, account) {
            let old = self.store.tasks(list.id).unwrap_or_default();
            let by_remote: HashMap<String, Task> =
                old.into_iter().filter_map(|t| t.remote_id.as_deref().map(key).map(|r| (r, t))).collect();
            let mut seen = HashSet::new();
            // S1.34: el caso de cada tarea (para verlas «por caso»), aparte de la tarea.
            let cases = self.task_cases();
            for t in a.tasks.iter().take(500) {
                let Some(mut new) = task_from_remote(t, list.id, &host) else { continue };
                let full = new.remote_id.clone().unwrap_or_default();
                let rid = key(&full);
                seen.insert(rid.clone());
                let case = t.case_id.as_deref().filter(|c| !c.trim().is_empty()).map(|id| iuredesk_store::TaskCase {
                    id: id.to_string(),
                    title: t.case_title.clone().filter(|c| !c.trim().is_empty()).unwrap_or_else(|| id.to_string()),
                });
                if cases.get(&full) != case.as_ref() && self.store.set_task_case(&full, case.as_ref()).is_ok() {
                    changed = true;
                }
                if let Some(cur) = by_remote.get(&rid) {
                    new.id = cur.id;
                    new.created = cur.created;
                    if *cur == new {
                        continue;
                    }
                }
                if self.store.put_task(&new).is_ok() {
                    changed = true;
                }
            }
            for (rid, t) in &by_remote {
                // Terminada aquí y aún sin confirmar en la instancia: se deja hasta la próxima.
                if !seen.contains(rid) && !t.is_done() && self.store.delete_task(t.id).is_ok() {
                    let _ = self.store.set_task_case(t.remote_id.as_deref().unwrap_or(rid), None);
                    changed = true;
                }
            }
        }
        if changed {
            if let Ok(c) = self.store.calendars() {
                self.calendars = c;
            }
            self.events_cache = None;
            self.data_gen = self.data_gen.wrapping_add(1);
        }
    }

    /// Una tarea de la lista «Iurefficient» cambió aquí (terminada, reabierta o editada en el
    /// editor de UX-6): se lleva a la instancia solo lo que cambió.
    pub(crate) fn iure_task_changed(&mut self, old: &Task, t: &Task) {
        let Some((_, rid)) = t.remote_id.as_deref().and_then(iure::parse_remote_id) else { return };
        let Some(list) = self.store.get_task_list(t.list).ok().flatten() else { return };
        if !iure::is_tasks_path(&list.remote_path) {
            return;
        }
        // F9.5: a la instancia de su lista (la de antes de F9.4, sin instancia, es la principal).
        let host = iure::path_instance(&list.remote_path).map(str::to_string);
        let input = iure_task_input(old, t);
        if input.is_none() {
            return;
        }
        let Some(s) = self.iure_remote_for(host.as_deref()) else {
            // Nunca en silencio: sin conexión, la instancia no se entera (el ejemplo no tiene red).
            if matches!(self.iure.backend, Backend::None) {
                self.notices.push(Notice::error(Text::new(
                    "Iurefficient is not connected: the task changed only on this computer and will go back on the next sync. Change it in Iurefficient.",
                    "Iurefficient no está conectado: la tarea cambió solo en este equipo y volverá a como estaba en la próxima sincronización. Cámbiala en Iurefficient.",
                )));
            }
            return;
        };
        let rid = rid.to_string();
        let input = input.unwrap_or_default();
        self.iure_spawn(async move {
            let r = iure::call(iurefficient_connect::pim::update_task(&s, &rid, &input)).await;
            Msg::Plain(r.map(|_| Text::default()))
        });
    }

    /// ¿Se puede cambiar una tarea de la lista «Iurefficient» desde aquí? (sesión lista o el
    /// ejemplo sin red). Si no, la interfaz ofrece abrirla en la web.
    pub fn iure_can_write(&self) -> bool {
        self.iure.status.is_ready() && !matches!(self.iure.backend, Backend::None)
    }

    /// ¿La tarea es de la lista «Iurefficient»?
    pub fn is_iure_task(&self, list: TaskListId) -> bool {
        self.store.get_task_list(list).ok().flatten().is_some_and(|l| iure::is_tasks_path(&l.remote_path))
    }

    /// Captura y pruebas: con el Iurefficient de ejemplo, una segunda instancia «conectada» con la
    /// agenda y los avisos de ejemplo (mismos ids de caso que la principal, a propósito).
    #[doc(hidden)]
    pub fn iure_demo_second_instance(&mut self, host: &str, email: &str) {
        let status = IureStatus::Ready { host: host.to_string(), email: email.to_string(), name: None };
        let mut extra = Extra::new(host.to_string(), status, None);
        extra.feed = iure::sample::feed();
        let items: Vec<iure::FeedItem> = extra
            .feed
            .items
            .iter()
            .take(2)
            .cloned()
            .map(|mut i| {
                i.id = format!("{host}-{}", i.id);
                i.instance = Some(host.to_string());
                i
            })
            .collect();
        let unread = items.iter().filter(|i| !i.read).count() as u64;
        self.iure.extras.push(extra);
        self.iure_apply_agenda_for(host, &iure::sample::agenda(self.now()));
        let mut merged = self.iure.merged.items.clone();
        for (n, i) in items.into_iter().enumerate() {
            merged.insert(n.saturating_mul(2).min(merged.len()), i);
        }
        self.iure.merged = Feed { items: merged, unread: self.iure.merged.unread.saturating_add(unread) };
        self.data_gen = self.data_gen.wrapping_add(1);
    }

    /// Mensaje de prueba: ¿hay consulta del panel esperando? (pruebas).
    #[doc(hidden)]
    pub fn iure_pending(&self) -> bool {
        self.iure.want.is_some() || !self.iure.inflight.is_empty() || self.iure.busy > 0 || self.iure.feed_busy
    }
}

fn login_error(e: &anyhow::Error) -> Text {
    match iure::classify(e) {
        IureError::Server(t) => t,
        other => other.text(),
    }
}

fn parse_instant(s: &str) -> Option<DateTime<Utc>> {
    let s = s.trim();
    if let Ok(d) = DateTime::parse_from_rfc3339(s) {
        return Some(d.with_timezone(&Utc));
    }
    // Sin zona: la instancia lo toma como UTC.
    chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f").ok().map(|n| n.and_utc())
}

fn parse_day(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s.trim().get(..10)?, "%Y-%m-%d").ok()
}

fn event_from_remote(
    e: &iurefficient_connect::pim::CalendarEvent,
    cal: iuredesk_model::CalendarId,
    host: &str,
) -> Option<CalEvent> {
    if e.id.trim().is_empty() {
        return None;
    }
    let (start, end) = if e.all_day {
        let s = parse_day(&e.start)?;
        let mut en = parse_day(&e.end).unwrap_or(s);
        if en <= s {
            en = s.succ_opt().unwrap_or(s);
        }
        (EventTime::Date(s), EventTime::Date(en))
    } else {
        let s = parse_instant(&e.start)?;
        let mut en = parse_instant(&e.end).unwrap_or(s);
        if en < s {
            en = s;
        }
        (EventTime::DateTime { utc: s, tzid: None }, EventTime::DateTime { utc: en, tzid: None })
    };
    let mut description = iure::clip(e.description.as_deref().unwrap_or(""), 4_000);
    if let Some(c) = e.case_title.as_deref().filter(|c| !c.is_empty()) {
        description = format!("{}\n\nCaso: {}", description, iure::clip(c, 200)).trim().to_string();
    }
    if let Some(u) = e.meeting_url.as_deref().filter(|u| u.starts_with("https://")) {
        description = format!("{description}\n{}", iure::clip(u, 500)).trim().to_string();
    }
    Some(CalEvent {
        id: EventId::UNASSIGNED,
        calendar: cal,
        uid: format!("iurefficient-event-{}@iuredesk", iure::clip(&e.id, 100)),
        summary: iure::clip(&e.title, 300),
        location: iure::clip(e.location.as_deref().unwrap_or(""), 300),
        description,
        start,
        end,
        rrule: e.recurrence_rule.as_deref().map(|r| iure::clip(r, 500)).filter(|r| !r.is_empty()),
        reminders: e
            .reminder_minutes
            .filter(|m| (0..=40_320).contains(m))
            .map(|m| vec![iuredesk_model::Reminder { minutes_before: m }])
            .unwrap_or_default(),
        remote_id: Some(iure::remote_id(host, &e.id)),
        updated: e.updated_at.as_deref().and_then(parse_instant),
        ..Default::default()
    })
}

/// Lo que cambió de una tarea de Iurefficient, como `TaskInput` (`None` si nada que la instancia
/// guarde). La instancia no tiene recordatorio, repetición editable ni hora de vencimiento.
pub(crate) fn iure_task_input(old: &Task, t: &Task) -> Option<iurefficient_connect::pim::TaskInput> {
    let mut i = iurefficient_connect::pim::TaskInput::default();
    let mut any = false;
    if old.summary != t.summary {
        i.title = Some(t.summary.clone());
        any = true;
    }
    if old.description != t.description {
        // La línea «Caso: …» la agrega IureDesk al leer; no se devuelve.
        let d = t.description.rsplit_once("\n\nCaso: ").map_or(t.description.as_str(), |(a, _)| a);
        i.description = Some(d.trim().to_string());
        any = true;
    }
    if old.is_done() != t.is_done() || old.status != t.status {
        i.status = Some(
            match t.status {
                _ if t.is_done() => "completed",
                TaskStatus::InProcess => "in_progress",
                TaskStatus::Cancelled => "cancelled",
                _ => "pending",
            }
            .into(),
        );
        any = true;
    }
    if old.priority != t.priority {
        i.priority = match t.priority {
            1 => Some("urgent".into()),
            2..=4 => Some("high".into()),
            5 => Some("medium".into()),
            6..=9 => Some("low".into()),
            _ => None,
        };
        any |= i.priority.is_some();
    }
    let day = |e: &Option<EventTime>| {
        e.as_ref().map(|d| iuredesk_pim_sync::map::ical::date_of(d).format("%Y-%m-%d").to_string())
    };
    if day(&old.due) != day(&t.due) {
        // Sin fecha: cadena vacía (la instancia la borra).
        i.due_date = Some(day(&t.due).unwrap_or_default());
        any = true;
    }
    if day(&old.start) != day(&t.start) {
        i.start_date = Some(day(&t.start).unwrap_or_default());
        any = true;
    }
    any.then_some(i)
}

fn task_from_remote(t: &iurefficient_connect::pim::Task, list: TaskListId, host: &str) -> Option<Task> {
    if t.id.trim().is_empty() {
        return None;
    }
    let status = match t.status.as_str() {
        "completed" => TaskStatus::Completed,
        "in_progress" => TaskStatus::InProcess,
        "cancelled" => TaskStatus::Cancelled,
        _ => TaskStatus::NeedsAction,
    };
    let mut description = iure::clip(t.description.as_deref().unwrap_or(""), 4_000);
    if let Some(c) = t.case_title.as_deref().filter(|c| !c.is_empty()) {
        description = format!("{description}\n\nCaso: {}", iure::clip(c, 200)).trim().to_string();
    }
    Some(Task {
        id: TaskId::UNASSIGNED,
        list,
        uid: format!("iurefficient-task-{}@iuredesk", iure::clip(&t.id, 100)),
        summary: iure::clip(&t.title, 300),
        description,
        due: t.due_date.as_deref().and_then(parse_day).map(EventTime::Date),
        start: t.start_date.as_deref().and_then(parse_day).map(EventTime::Date),
        rrule: t
            .recurrence_rule
            .as_deref()
            .unwrap_or("")
            .trim()
            .trim_start_matches("RRULE:")
            .chars()
            .take(1_024)
            .collect(),
        priority: match t.priority.as_deref() {
            Some("urgent" | "high") => 1,
            Some("medium") => 5,
            Some("low") => 9,
            _ => 0,
        },
        percent_complete: if status == TaskStatus::Completed { 100 } else { 0 },
        status,
        remote_id: Some(iure::remote_id(host, &t.id)),
        updated: t.updated_at.as_deref().and_then(parse_instant),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready(host: &str) -> IureStatus {
        IureStatus::Ready { host: host.into(), email: "ana@despacho.mx".into(), name: None }
    }

    fn test_session(dir: &std::path::Path, now: DateTime<Utc>) -> Session {
        let store = Arc::new(iuredesk_store::Store::open(dir).unwrap_or_else(|e| panic!("{e}")));
        Session::new(crate::SessionConfig {
            store,
            accounts: None,
            secrets: Arc::new(iuredesk_accounts::MemoryStore::default()),
            prefs_path: None,
            now: Some(now),
            zone: crate::Zone::utc(),
            sample: false,
            sync: None,
            transport: None,
        })
        .unwrap_or_else(|e| panic!("{e:?}"))
    }

    fn remote(host: &str) -> Arc<Remote> {
        let acc = Account::new(host, "ana@despacho.mx").unwrap_or_else(|e| panic!("{e}"));
        Arc::new(Remote::new(acc, "IureDesk/prueba").unwrap_or_else(|e| panic!("{e}")))
    }

    struct NoVault;

    impl SharedVault for NoVault {
        fn read(&self, _: &Account) -> Result<Option<String>, iuredesk_accounts::Error> {
            Ok(None)
        }
        fn write(&self, _: &Account, _: &str) -> Result<(), iuredesk_accounts::Error> {
            Ok(())
        }
    }

    /// F9.6: iniciar sesión en otra instancia con la principal conectada la agrega aparte; se
    /// renombra (su calendario también), se quita, y la paleta cambia la principal.
    #[test]
    fn instances_are_added_renamed_removed_and_switched() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let now = chrono::Utc::now();
        let mut s = test_session(dir.path(), now);
        let (a, b, c) = ("2.ds.iurefficient.com", "5.ds.iurefficient.com", "7.ds.iurefficient.com");
        let acc = |h: &str| Account::new(h, "ana@despacho.mx").unwrap_or_else(|e| panic!("{e}"));
        s.iure.setup = Some(IureSetup::Several { accounts: vec![acc(a), acc(b)], vault: Arc::new(NoVault) });
        s.iure.status = ready(a);
        s.iure.who = Some((a.into(), "ana@despacho.mx".into(), None));

        s.iure_handle(Msg::Login(LoginMsg::Done { session: remote(c), name: None, email: "ana@despacho.mx".into() }));
        assert!(s.iure_login_state().done, "la UI cierra el formulario");
        assert_eq!(s.iure_instance().as_deref(), Some(a), "la principal no cambia");
        let list = s.iure_instance_list();
        assert_eq!(list.iter().map(|i| (i.host.as_str(), i.primary)).collect::<Vec<_>>(), [(a, true), (c, false)]);
        assert!(list.iter().all(|i| i.email == "ana@despacho.mx"));
        assert!(matches!(&s.iure.setup, Some(IureSetup::Several { accounts, .. }) if accounts.len() == 3));

        // Alias: el calendario de c pasa a «Iurefficient · Cliente 7».
        s.iure_handle(Msg::ExtraAgenda { host: c.into(), result: Ok(iure::sample::agenda(now)), user: None });
        s.iure_set_alias(c, "  Cliente 7\n").unwrap_or_else(|e| panic!("{}", e.get()));
        let cal = s.store.calendars().unwrap_or_default().into_iter().find(|x| x.remote_path == iure::calendar_path(c));
        assert_eq!(cal.map(|x| x.name).as_deref(), Some("Iurefficient · Cliente 7"));

        // Quitar c: deja de seguirse.
        s.iure_forget(c).unwrap_or_else(|e| panic!("{}", e.get()));
        assert_eq!(s.iure_instance_list().len(), 1);
        assert!(matches!(&s.iure.setup, Some(IureSetup::Several { accounts, .. }) if accounts.len() == 2));

        // La paleta: sin instancia la UI las lista; con una que no existe, un aviso de error.
        assert!(matches!(s.run("iure.switch_instance"), Ok(Outcome::Assist(ref id)) if id == "iure.switch_instance"));
        assert!(matches!(
            s.run("iure.switch_instance:otra.example.org"),
            Ok(Outcome::Notice(ref n)) if n.kind == super::super::NoticeKind::Error
        ));
        // Hacer principal a b: queda primera y se vuelve a conectar.
        s.iure_make_primary(b).unwrap_or_else(|e| panic!("{}", e.get()));
        assert!(
            matches!(&s.iure.setup, Some(IureSetup::Several { accounts, .. }) if accounts.first().map(Account::host).as_deref() == Some(b))
        );
        assert!(matches!(s.iure.status, IureStatus::Connecting));
        assert!(s.iure.extras.iter().any(|e| e.host == a), "la anterior sigue, como otra");
    }

    /// F9.6: con varias conectadas, el panel ofrece elegir la instancia; la elección se recuerda
    /// para la cuenta de correo, los vínculos y la consulta son de esa instancia, y un error suyo
    /// no apaga a la principal.
    #[test]
    fn panel_instance_is_chosen_per_mail_account() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let now = chrono::Utc::now();
        {
            let store = iuredesk_store::Store::open(dir.path()).unwrap_or_else(|e| panic!("{e}"));
            iuredesk_store::sample::populate(&store, iuredesk_store::sample::DEFAULT_SEED, now)
                .unwrap_or_else(|e| panic!("{e}"));
        }
        let mut s = test_session(dir.path(), now);
        let (a, c) = ("2.ds.iurefficient.com", "7.ds.iurefficient.com");
        s.iure.status = ready(a);
        s.iure.who = Some((a.into(), "ana@despacho.mx".into(), None));
        s.iure.extras.push(Extra::new(c.into(), ready(c), Some(remote(c))));
        let inbox =
            s.folders.iter().find(|f| f.role == FolderRole::Inbox).map(|f| f.id).unwrap_or_else(|| panic!("bandeja"));
        let env = s
            .store
            .list_envelopes(inbox, 0, 50)
            .unwrap_or_default()
            .into_iter()
            .find(|e| e.message_id.is_some())
            .unwrap_or_else(|| panic!("correo con Message-ID"));
        let mid = env.message_id.clone().unwrap_or_default();
        let link = |h: &str, id: &str| EmailLink {
            kind: "case".into(),
            id: id.into(),
            label: id.into(),
            how: "linked".into(),
            remote_ref: None,
            created: now,
            instance: Some(h.into()),
        };
        s.store.add_email_link(&mid, &link(a, "caso-a")).unwrap_or_else(|e| panic!("{e}"));
        s.store.add_email_link(&mid, &link(c, "caso-c")).unwrap_or_else(|e| panic!("{e}"));
        s.iure.links_gen = s.iure.links_gen.wrapping_add(1);

        let p = s.iure_panel(env.id);
        assert_eq!(p.instances.iter().map(|(h, _)| h.as_str()).collect::<Vec<_>>(), [a, c]);
        assert_eq!(p.instance.as_deref(), Some(a));
        assert_eq!(p.links.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), ["caso-a"]);

        s.iure_choose_instance(env.id, Some(c));
        assert_eq!(s.prefs.iure_instance_by_account.values().collect::<Vec<_>>(), [&c.to_string()]);
        let p = s.iure_panel(env.id);
        assert_eq!(p.instance.as_deref(), Some(c));
        assert!(p.status.is_ready() && p.loading);
        assert_eq!(p.links.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), ["caso-c"]);
        assert!(s.iure.want.as_ref().is_some_and(|(k, _, _)| k.starts_with(&format!("{c}#"))), "consulta a c");
        assert!(matches!(s.iure_target(), Backend::Live(ref r) if r.account().host() == c));

        // Un error de lo pedido a c la apaga a ella sola.
        s.iure_on_error(&IureError::Expired);
        assert!(s.iure.status.is_ready());
        assert!(s.iure.extras.iter().any(|e| e.host == c && matches!(e.status, IureStatus::Expired { .. })));
        // Sin sesión con c, el panel vuelve a la principal.
        let p = s.iure_panel(env.id);
        assert_eq!(p.instance.as_deref(), Some(a));

        // Elegir la principal olvida la elección.
        s.iure_choose_instance(env.id, None);
        assert!(s.prefs.iure_instance_by_account.is_empty());
    }

    /// F9.7: el asistente usa la instancia elegida mientras siga conectada; si no, la principal.
    #[test]
    fn assistant_uses_its_chosen_instance() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let mut s = test_session(dir.path(), chrono::Utc::now());
        let (a, c) = ("2.ds.iurefficient.com", "7.ds.iurefficient.com");
        s.iure.status = ready(a);
        s.iure.backend = Backend::Live(remote(a));
        s.iure.extras.push(Extra::new(c.into(), ready(c), Some(remote(c))));
        let host = |s: &Session| s.ai_provider_context().iurefficient.map(|r| r.account().host());
        assert_eq!(host(&s).as_deref(), Some(a));
        s.prefs.ai_iure_instance = Some(c.into());
        assert_eq!(host(&s).as_deref(), Some(c));
        s.iure.extras.clear();
        assert_eq!(host(&s).as_deref(), Some(a), "sin c, la principal");
    }

    /// F9.5: otra instancia conectada copia su agenda a su propio calendario y lista (ids con su
    /// instancia), sus avisos se juntan con los de la principal marcados con la suya, y marcar uno
    /// leído toca solo a la que lo trajo. Una sesión vencida de otra instancia no afecta a la
    /// principal.
    #[test]
    fn other_instances_mirror_their_agenda_and_merge_their_feed() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let now = chrono::Utc::now();
        let mut s = test_session(dir.path(), now);
        let (a, b, c) = ("2.ds.iurefficient.com", "5.ds.iurefficient.com", "7.ds.iurefficient.com");
        s.iure.status = ready(a);
        s.iure.extras.push(Extra::new(b.into(), IureStatus::Connecting, None));
        s.iure.extras.push(Extra::new(c.into(), IureStatus::Connecting, None));
        s.iure_handle(Msg::ExtraConnected {
            host: b.into(),
            status: IurefficientStatus::Ready { host: b.into(), email: "ana@despacho.mx".into(), name: None },
            session: Some(remote(b)),
        });
        s.iure_handle(Msg::ExtraConnected {
            host: c.into(),
            status: IurefficientStatus::Expired { host: c.into(), email: "ana@despacho.mx".into() },
            session: None,
        });
        let inst = s.iure_instances();
        assert_eq!(inst.iter().map(|(h, _)| h.as_str()).collect::<Vec<_>>(), [a, b, c]);
        assert!(inst[1].1.is_ready());
        assert!(matches!(inst[2].1, IureStatus::Expired { .. }));
        assert!(s.iure_remote_for(Some(b)).is_some());
        assert!(s.iure_remote_for(Some(c)).is_none(), "vencida: no se le habla");
        assert!(s.iure_deadline().is_some(), "la de b tiene consultas pendientes");

        // Agenda de b: su calendario y su lista, sin tocar la principal.
        let agenda = iure::sample::agenda(now);
        s.iure_handle(Msg::ExtraAgenda { host: b.into(), result: Ok(agenda.clone()), user: Some("u1".into()) });
        let cals = s.store.calendars().unwrap_or_default();
        let cb = cals.iter().find(|x| x.remote_path == iure::calendar_path(b)).unwrap_or_else(|| panic!("cal b"));
        let evs = s.store.events_in_calendar(cb.id).unwrap_or_default();
        assert_eq!(evs.len(), agenda.events.len());
        assert!(
            evs.iter().all(|e| e
                .remote_id
                .as_deref()
                .and_then(iure::parse_remote_id)
                .is_some_and(|(h, _)| h == Some(b)))
        );
        assert!(!cals.iter().any(|x| x.remote_path == iure::calendar_path(a)));
        let lb = s
            .store
            .task_lists()
            .unwrap_or_default()
            .into_iter()
            .find(|l| l.remote_path == iure::tasks_path(b))
            .unwrap_or_else(|| panic!("lista b"));
        let tb = s.store.tasks(lb.id).unwrap_or_default();
        assert!(!tb.is_empty());
        let t0 = tb.first().cloned().unwrap_or_else(|| panic!("tarea"));
        assert!(s.iure_task_id(&t0).is_some_and(|id| !id.contains('|')));
        assert!(s.iure_task_url(&t0).is_some_and(|u| u.starts_with(&format!("https://{b}/"))));
        assert!(s.iure.extras.iter().any(|e| e.host == b && e.user_id.as_deref() == Some("u1")));

        // Avisos: los de la principal y los de b juntos, cada uno con su instancia.
        s.iure.feed = iure::sample::feed();
        s.iure_merge_feed();
        let own = s.iure.feed.items.len();
        let own_unread = s.iure.feed.unread;
        s.iure_handle(Msg::ExtraFeed { host: b.into(), result: Ok(iure::sample::feed()) });
        let f = s.iure_feed().clone();
        assert_eq!(f.items.len(), own * 2);
        assert_eq!(f.unread, own_unread * 2);
        assert!(f.items.iter().take(own).all(|i| i.instance.as_deref() == Some(a)));
        assert!(f.items.iter().skip(own).all(|i| i.instance.as_deref() == Some(b)));
        // Mismo id en las dos: se marca la primera sin leer (la de la principal), luego la de b.
        let first = f.items.iter().find(|i| !i.read).cloned().unwrap_or_else(|| panic!("sin leer"));
        s.iure_mark_read(first.mention, &first.id);
        s.iure_mark_read(first.mention, &first.id);
        let read_in = |s: &Session, host: &str| {
            s.iure_feed().items.iter().any(|i| i.id == first.id && i.instance.as_deref() == Some(host) && i.read)
        };
        assert!(read_in(&s, a) && read_in(&s, b));
        assert_eq!(s.iure_feed().unread, own_unread * 2 - 2);

        // Un error de sesión en b la apaga a ella sola.
        s.iure_handle(Msg::ExtraFeed { host: b.into(), result: Err(IureError::Expired) });
        assert!(s.iure_remote_for(Some(b)).is_none());
        assert!(s.iure.status.is_ready());
        // Sus avisos dejan de contarse (ya no hay sesión con ella).
        assert_eq!(s.iure_feed().items.len(), own);
    }

    /// F9.5: las tareas copiadas antes (id `iure:<id>`, sin instancia) pasan al id con instancia en
    /// su sitio: sin copias y con su id local, y la de antes sigue sabiendo su id en la instancia.
    #[test]
    fn legacy_remote_ids_are_replaced_without_duplicates() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let now = chrono::Utc::now();
        let mut s = test_session(dir.path(), now);
        let a = "2.ds.iurefficient.com";
        s.iure.status = ready(a);
        let agenda = iure::sample::agenda(now);
        s.iure_apply_agenda(&agenda);
        let list = s
            .store
            .task_lists()
            .unwrap_or_default()
            .into_iter()
            .find(|l| l.remote_path == iure::tasks_path(a))
            .unwrap_or_else(|| panic!("lista"));
        // Se vuelven «de antes»: id sin instancia.
        for mut t in s.store.tasks(list.id).unwrap_or_default() {
            let id = t.remote_id.as_deref().and_then(iure::parse_remote_id).map(|(_, id)| id.to_string());
            t.remote_id = id.map(|id| format!("iure:{id}"));
            assert!(s.iure_task_id(&t).is_some(), "el id de antes también se lee");
            s.store.put_task(&t).unwrap_or_else(|e| panic!("{e}"));
        }
        let before: HashSet<TaskId> = s.store.tasks(list.id).unwrap_or_default().iter().map(|t| t.id).collect();
        s.iure_apply_agenda(&agenda);
        let tasks = s.store.tasks(list.id).unwrap_or_default();
        assert_eq!(tasks.len(), agenda.tasks.len(), "sin copias");
        assert_eq!(tasks.iter().map(|t| t.id).collect::<HashSet<_>>(), before, "conservan su id local");
        assert!(tasks.iter().all(|t| t.remote_id.as_deref().is_some_and(|r| r.starts_with(&format!("iure:{a}|")))));
    }

    /// F9.4: lo de antes (una sola instancia, sin decir cuál) pasa entero a la primera que se
    /// conecta: el calendario y la lista conservan su id y sus datos, los vínculos y el id de cuenta
    /// quedan a su nombre. Otra instancia después tiene su propio calendario y lista.
    #[test]
    fn legacy_iurefficient_source_is_adopted_by_the_first_instance() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let now = chrono::Utc::now();
        let mut s = test_session(dir.path(), now);
        let (a, b) = ("2.ds.iurefficient.com", "7.ds.iurefficient.com");
        // Estado de antes de F9.4.
        let legacy_account = s.store.new_account_id().unwrap_or_else(|e| panic!("{e}"));
        s.store.put_sync_state(ACCOUNT_KEY, &legacy_account.get().to_le_bytes()).unwrap_or_else(|e| panic!("{e}"));
        let cal_id = s
            .store
            .put_calendar(&Calendar {
                id: iuredesk_model::CalendarId::UNASSIGNED,
                account: legacy_account,
                name: "Iurefficient".into(),
                color: Some(IURE_COLOR),
                remote_path: IURE_CALENDAR_PATH.into(),
                read_only: true,
                sync_token: None,
            })
            .unwrap_or_else(|e| panic!("{e}"));
        let list_id = s
            .store
            .put_task_list(&TaskList {
                id: TaskListId::UNASSIGNED,
                account: Some(legacy_account),
                name: "Iurefficient".into(),
                remote_path: IURE_TASKS_PATH.into(),
                sync_token: None,
            })
            .unwrap_or_else(|e| panic!("{e}"));
        let link = EmailLink {
            kind: "case".into(),
            id: "241".into(),
            label: "241/2026".into(),
            how: "document".into(),
            remote_ref: None,
            created: now,
            instance: None,
        };
        s.store.add_email_link("m@x", &link).unwrap_or_else(|e| panic!("{e}"));
        let agenda = iure::sample::agenda(now);

        // Se conecta la primera instancia.
        s.iure.status = ready(a);
        s.iure_apply_agenda(&agenda);
        let cals = s.store.calendars().unwrap_or_default();
        let ca = cals.iter().find(|c| c.remote_path == iure::calendar_path(a)).unwrap_or_else(|| panic!("cal a"));
        assert_eq!(ca.id, cal_id, "el calendario de antes se conserva, no se crea otro");
        assert_eq!(ca.name, "Iurefficient");
        assert!(!cals.iter().any(|c| c.remote_path == IURE_CALENDAR_PATH));
        assert_eq!(s.store.events_in_calendar(cal_id).unwrap_or_default().len(), agenda.events.len());
        let lists = s.store.task_lists().unwrap_or_default();
        assert!(lists.iter().any(|l| l.id == list_id && l.remote_path == iure::tasks_path(a)));
        assert_eq!(s.iure_account(a), Some(legacy_account));
        let links = s.store.email_links("m@x").unwrap_or_default();
        assert_eq!(links.first().and_then(|l| l.instance.as_deref()), Some(a));

        // Otra instancia: lo suyo aparte, sin tocar lo de la primera.
        s.iure.status = ready(b);
        s.iure_apply_agenda(&agenda);
        let cals = s.store.calendars().unwrap_or_default();
        let cb = cals.iter().find(|c| c.remote_path == iure::calendar_path(b)).unwrap_or_else(|| panic!("cal b"));
        assert_ne!(cb.id, cal_id);
        assert_eq!(cb.name, format!("Iurefficient · {b}"));
        assert_ne!(cb.account, legacy_account);
        assert_eq!(s.store.events_in_calendar(cal_id).unwrap_or_default().len(), agenda.events.len());
        assert_eq!(s.store.email_links("m@x").unwrap_or_default().first().and_then(|l| l.instance.as_deref()), Some(a));
        // El panel de la instancia b no muestra el vínculo de la a.
        assert!(s.iure_links("m@x").is_empty());
        s.iure.status = ready(a);
        s.iure.links_gen = s.iure.links_gen.wrapping_add(1);
        assert_eq!(s.iure_links("m@x").len(), 1);
        let ids = s.iure_calendars();
        assert!(ids.contains(&cal_id) && ids.contains(&cb.id));
    }

    /// BUG-IURECAL: aplicar la agenda de la instancia una y otra vez no repite citas, y las copias
    /// que ya hubiera (de versiones con el fallo) se quitan dejando una de cada una.
    #[test]
    fn applying_the_agenda_again_does_not_duplicate_and_cleans_old_copies() {
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let store = Arc::new(iuredesk_store::Store::open(dir.path()).unwrap_or_else(|e| panic!("{e}")));
        let now = chrono::Utc::now();
        let mut s = Session::new(crate::SessionConfig {
            store,
            accounts: None,
            secrets: Arc::new(iuredesk_accounts::MemoryStore::default()),
            prefs_path: None,
            now: Some(now),
            zone: crate::Zone::utc(),
            sample: false,
            sync: None,
            transport: None,
        })
        .unwrap_or_else(|e| panic!("{e:?}"));
        s.iure.status = ready("2.ds.iurefficient.com");
        let agenda = iure::sample::agenda(now);
        let want = agenda.events.len();
        assert!(want > 0);
        let count = |s: &Session| {
            let cal =
                s.store.calendars().unwrap_or_default().into_iter().find(|c| iure::is_calendar_path(&c.remote_path));
            cal.map_or(0, |c| s.store.events_in_calendar(c.id).unwrap_or_default().len())
        };
        for _ in 0..3 {
            s.iure_apply_agenda(&agenda);
        }
        assert_eq!(count(&s), want, "tres veces la misma agenda: una copia de cada cita");
        // Copias viejas (como las que dejó el fallo): se quitan al aplicar otra vez.
        let cal = s.store.calendars().unwrap_or_default().into_iter().find(|c| iure::is_calendar_path(&c.remote_path));
        let cal = cal.unwrap_or_else(|| panic!("calendario"));
        let first = s.store.events_in_calendar(cal.id).unwrap_or_default().remove(0);
        for _ in 0..5 {
            let mut dup = first.clone();
            dup.id = EventId::UNASSIGNED;
            s.store.put_event(&dup).unwrap_or_else(|e| panic!("{e}"));
        }
        assert_eq!(count(&s), want + 5);
        s.iure_apply_agenda(&agenda);
        assert_eq!(count(&s), want, "las copias repetidas se borran");
    }

    /// F7.1: la consulta previa va de una en una, con pausa, no repite remitentes ni lo ya
    /// conocido, espera mucho tras un fallo y tiene tope por sesión.
    #[test]
    fn prefetch_is_rate_limited_and_cached() {
        let mut p = Prefetch::default();
        let t0 = Instant::now();
        assert!(p.due(t0));
        let keys = ["|", "ana@x.mx|", "bob@y.mx|", "ana@x.mx|"];
        let known = |k: &str| k == "bob@y.mx|";
        let k = p.pick(keys, known).unwrap();
        assert_eq!(k, "ana@x.mx|", "sin correo no se consulta; lo conocido tampoco");
        p.start(k.clone(), t0);
        assert!(!p.due(t0 + PREFETCH_EVERY * 10), "nunca dos a la vez");
        assert!(!p.finish("otra|", true, t0), "una consulta del panel no es la previa");
        assert!(p.finish(&k, true, t0));
        assert!(!p.due(t0), "pausa entre consultas");
        assert!(p.due(t0 + PREFETCH_EVERY));
        assert_eq!(p.pick(keys, known), None, "ya pedida en esta sesión");
        p.start("c@z.mx|".into(), t0);
        p.finish("c@z.mx|", false, t0);
        assert!(!p.due(t0 + PREFETCH_EVERY * 2), "tras un fallo se espera mucho más");
        assert!(p.due(t0 + PREFETCH_AFTER_ERROR));
        for i in 0..PREFETCH_MAX {
            p.tried.insert(format!("{i}@x|"));
        }
        assert!(!p.due(t0 + PREFETCH_AFTER_ERROR), "tope por sesión");
        p.reset();
        assert!(p.due(t0));
    }

    #[test]
    fn remote_dates_are_parsed_without_panicking() {
        assert!(parse_instant("2026-10-27T16:00:00Z").is_some());
        assert!(parse_instant("2026-10-27T16:00:00").is_some());
        assert!(parse_instant("basura").is_none());
        assert_eq!(parse_day("2026-10-27"), NaiveDate::from_ymd_opt(2026, 10, 27));
        assert_eq!(parse_day("2026-10-27T00:00:00"), NaiveDate::from_ymd_opt(2026, 10, 27));
        assert!(parse_day("2").is_none());
        let e = iurefficient_connect::pim::CalendarEvent {
            id: "e1".into(),
            title: "Audiencia".into(),
            start: "2026-10-27T16:00:00Z".into(),
            end: "2026-10-27T15:00:00Z".into(),
            ..Default::default()
        };
        let ev = event_from_remote(&e, iuredesk_model::CalendarId(3), "h.test").unwrap();
        assert!(ev.end.to_utc() >= ev.start.to_utc());
        assert!(
            event_from_remote(&iurefficient_connect::pim::CalendarEvent::default(), ev.calendar, "h.test").is_none()
        );
        let all = iurefficient_connect::pim::CalendarEvent {
            id: "e2".into(),
            all_day: true,
            start: "2026-10-27".into(),
            end: "2026-10-27".into(),
            ..Default::default()
        };
        let ev = event_from_remote(&all, ev.calendar, "h.test").unwrap();
        assert!(ev.start.is_all_day() && ev.end.to_utc() > ev.start.to_utc());
    }

    /// UX-6: a la instancia va solo lo que cambió, sin la línea «Caso:» que se agrega al leer.
    #[test]
    fn iure_task_input_sends_only_changes() {
        let d = |m, day| EventTime::Date(NaiveDate::from_ymd_opt(2026, m, day).unwrap());
        let old = Task {
            summary: "Contestar demanda".into(),
            description: "Revisar anexos\n\nCaso: Pérez".into(),
            due: Some(d(11, 3)),
            ..Default::default()
        };
        assert!(iure_task_input(&old, &old).is_none());
        let mut new = old.clone();
        new.description = "Revisar anexos y pruebas\n\nCaso: Pérez".into();
        new.priority = 1;
        new.start = Some(d(11, 1));
        new.due = None;
        let i = iure_task_input(&old, &new).unwrap();
        assert_eq!(i.description.as_deref(), Some("Revisar anexos y pruebas"));
        assert_eq!(i.priority.as_deref(), Some("urgent"));
        assert_eq!(i.start_date.as_deref(), Some("2026-11-01"));
        assert_eq!(i.due_date.as_deref(), Some(""));
        assert!(i.title.is_none() && i.status.is_none());
        new.status = TaskStatus::Completed;
        assert_eq!(iure_task_input(&old, &new).unwrap().status.as_deref(), Some("completed"));
    }
}
