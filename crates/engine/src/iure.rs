//! Iurefficient desde IureDesk (F3.1): lo que se consulta y se hace en la instancia, sin estado
//! de la sesión ni egui. Todo pasa por `iurefficient-connect` (`connect::pim`, `connect::api`).
//!
//! - [`lookup`]: contexto de un correo (personas y leads del CRM por remitente y dominio,
//!   oportunidades, clientes, casos por número en el asunto, tickets del solicitante y actividades
//!   recientes) para el panel contextual.
//! - [`search_targets`] y [`link`]: «Vincular a…» con lo que la instancia permite **hoy**
//!   (`docs/iurefficient-api.md` §3.1): actividad `email` en el lead u oportunidad, documento
//!   `.txt` en el caso o cliente (`.eml` no se admite), comentario **interno** en el ticket.
//! - [`create_lead`], [`create_ticket`], [`create_task`], [`reply_address`]: acciones del panel.
//! - [`fetch_feed`], [`fetch_agenda`]: avisos/menciones y agenda/tareas propias.
//!
//! Los datos de la instancia son hostiles: textos acotados, listas con tope y tiempo máximo por
//! llamada. Una sección que falla con un error del servidor (p. ej. plugin no instalado: 404) se
//! deja vacía; sin red, sesión caducada o términos sin aceptar cortan la consulta.
//!
//! [`sample`] da las mismas respuestas sin red para el buzón de ejemplo y las capturas.

use std::future::Future;
use std::time::Duration;

use chrono::{DateTime, NaiveDate, Utc};
use iuredesk_store::EmailLink;
/// Un compromiso detectado en una minuta (lo que la interfaz edita antes de crear la tarea).
pub use iurefficient_connect::api::Commitment;
use iurefficient_connect::api::{self, CrmKind, UploadOptions};
use iurefficient_connect::pim;
use iurefficient_connect::rest::{ApiError, Session};
use serde::{Deserialize, Serialize};

use crate::lang::Text;

/// Tiempo máximo de cada llamada a la instancia.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(15);
/// Texto máximo del correo que sale hacia la instancia (actividad, documento, comentario).
pub const MAX_EMAIL_TEXT: usize = 20_000;
/// Elementos máximos por sección de la tarjeta.
const MAX_ITEMS: usize = 5;

/// Dominios de correo gratuito: no identifican a una organización.
const FREE_MAIL: &[&str] = &[
    "gmail.com",
    "googlemail.com",
    "hotmail.com",
    "outlook.com",
    "live.com",
    "yahoo.com",
    "yahoo.com.mx",
    "icloud.com",
    "me.com",
    "aol.com",
    "proton.me",
    "protonmail.com",
    "gmx.com",
    "msn.com",
    "prodigy.net.mx",
];

/// Estado de la conexión con Iurefficient tal como lo ve la interfaz.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum IureStatus {
    /// Iurefficient no se usa en esta sesión (pruebas, sin arrancar).
    #[default]
    Disabled,
    /// Restaurando la sesión compartida de la suite.
    Connecting,
    /// Ninguna app de la suite inició sesión: hay que iniciarla.
    NotConfigured,
    /// Lista.
    Ready { host: String, email: String, name: Option<String> },
    /// La sesión caducó: volver a iniciar sesión.
    Expired { host: String, email: String },
    /// Sin conexión con la instancia (se reintenta).
    Offline { host: String, email: String, reason: String },
    /// Hay que aceptar los términos vigentes en la web.
    TermsRequired { host: String, email: String },
}

// ------------------------------------------------------------------ fuente «Iurefficient» por instancia

// F9.4: las rutas de lo copiado de cada instancia viven en el almacén (también las lee el
// servidor MCP, que no depende del motor).
pub use iuredesk_store::iure_paths::{
    LEGACY_CALENDAR_PATH, LEGACY_TASKS_PATH, calendar_path, is_calendar_path, is_tasks_path, iure_source,
    path_instance, tasks_path,
};

/// F9: nombre para mostrar de la instancia `host` (`None` = lo de antes de F9.4, que es de la
/// principal) entre `labels` (`(host, nombre)`, de `Session::iure_instance_labels`). `None` si
/// no está, y siempre con una sola instancia conectada (`labels` vacío): no hace falta decirlo.
pub fn instance_label<'a>(
    labels: &'a [(String, String)],
    primary: Option<&str>,
    host: Option<&str>,
) -> Option<&'a str> {
    let host = host.or(primary)?;
    labels.iter().find(|(h, _)| h == host).map(|(_, l)| l.as_str())
}

/// F9.5: id remoto de lo copiado de una instancia (cita o tarea): `iure:<host>|<id>`. Antes de
/// F9.5 era `iure:<id>`, sin instancia; [`parse_remote_id`] lee los dos.
pub fn remote_id(host: &str, id: &str) -> String {
    format!("{REMOTE_ID_PREFIX}{host}{REMOTE_ID_SEP}{}", clip(id, 100))
}

/// `(instancia, id)` de un id remoto de [`remote_id`]; instancia `None` en los de antes de F9.5.
pub fn parse_remote_id(rid: &str) -> Option<(Option<&str>, &str)> {
    let rest = rid.strip_prefix(REMOTE_ID_PREFIX)?;
    let (host, id) = match rest.split_once(REMOTE_ID_SEP) {
        Some((h, id)) => (Some(h).filter(|h| !h.is_empty()), id),
        None => (None, rest),
    };
    let id = id.trim();
    (!id.is_empty()).then_some((host, id))
}

const REMOTE_ID_PREFIX: &str = "iure:";
const REMOTE_ID_SEP: char = '|';

impl IureStatus {
    /// `true` si se puede consultar la instancia.
    pub fn is_ready(&self) -> bool {
        matches!(self, IureStatus::Ready { .. })
    }

    /// Instancia (dominio) si se conoce.
    pub fn host(&self) -> Option<&str> {
        match self {
            IureStatus::Ready { host, .. }
            | IureStatus::Expired { host, .. }
            | IureStatus::Offline { host, .. }
            | IureStatus::TermsRequired { host, .. } => Some(host),
            _ => None,
        }
    }

    /// Correo del usuario si se conoce.
    pub fn email(&self) -> Option<&str> {
        match self {
            IureStatus::Ready { email, .. }
            | IureStatus::Expired { email, .. }
            | IureStatus::Offline { email, .. }
            | IureStatus::TermsRequired { email, .. } => Some(email),
            _ => None,
        }
    }

    /// Texto del estado en lenguaje humano.
    pub fn label(&self) -> Text {
        match self {
            IureStatus::Disabled => Text::new("Not in use", "Sin usar"),
            IureStatus::Connecting => Text::new("Connecting…", "Conectando…"),
            IureStatus::NotConfigured => Text::new(
                "Not signed in. Sign in once and every Iurefficient app on this computer uses it.",
                "Sin iniciar sesión. Inicia sesión una vez y todas las apps de Iurefficient de este equipo la usan.",
            ),
            IureStatus::Ready { host, email, name } => {
                let who = name.clone().unwrap_or_else(|| email.clone());
                Text::new(format!("Connected as {who} · {host}"), format!("Conectado como {who} · {host}"))
            }
            IureStatus::Expired { host, .. } => Text::new(
                format!("The session on {host} expired. Sign in again."),
                format!("La sesión en {host} caducó. Vuelve a iniciar sesión."),
            ),
            IureStatus::Offline { host, .. } => Text::new(
                format!("Could not reach {host}. Check your internet; it will retry by itself."),
                format!("No se pudo conectar con {host}. Revisa tu internet; se reintentará solo."),
            ),
            IureStatus::TermsRequired { host, .. } => Text::new(
                format!(
                    "{host} asks you to accept its updated terms. Open Iurefficient in your browser, accept them and come back."
                ),
                format!(
                    "{host} te pide aceptar sus términos actualizados. Abre Iurefficient en el navegador, acéptalos y vuelve."
                ),
            ),
        }
    }
}

/// Por qué falló una llamada.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IureError {
    /// Sin red o la instancia no responde.
    Offline(String),
    /// La sesión ya no vale.
    Expired,
    /// Términos sin aceptar (403 `terms_acceptance_required`).
    Terms,
    /// El servidor respondió con un error (permiso, dato no válido, plugin ausente…).
    Server(Text),
}

impl IureError {
    /// Mensaje para el usuario.
    pub fn text(&self) -> Text {
        match self {
            IureError::Offline(_) => Text::new(
                "Iurefficient could not be reached. Check your internet and try again.",
                "No se pudo conectar con Iurefficient. Revisa tu internet e inténtalo de nuevo.",
            ),
            IureError::Expired => Text::new(
                "Your Iurefficient session expired. Sign in again in Settings → Iurefficient.",
                "Tu sesión de Iurefficient caducó. Vuelve a iniciarla en Ajustes → Iurefficient.",
            ),
            IureError::Terms => Text::new(
                "Iurefficient asks you to accept its updated terms. Open it in your browser and accept them.",
                "Iurefficient te pide aceptar sus términos actualizados. Ábrelo en el navegador y acéptalos.",
            ),
            IureError::Server(t) => Text::new(
                format!("Iurefficient could not do it: {}", t.en),
                format!("Iurefficient no pudo hacerlo: {}", t.es),
            ),
        }
    }

    /// `true` si cambia el estado de la conexión (y no solo esta acción).
    pub fn affects_status(&self) -> bool {
        !matches!(self, IureError::Server(_))
    }
}

/// Clasifica un error de `connect`.
pub fn classify(e: &anyhow::Error) -> IureError {
    if iuredesk_accounts::iurefficient::is_terms(e) {
        return IureError::Terms;
    }
    for c in e.chain() {
        if let Some(a) = c.downcast_ref::<ApiError>() {
            if a.status == 401 {
                return IureError::Expired;
            }
            let m = clip(&a.message, 300);
            return IureError::Server(Text::new(m.clone(), m));
        }
        if let Some(r) = c.downcast_ref::<reqwest::Error>()
            && (r.is_connect() || r.is_timeout() || r.is_request())
        {
            return IureError::Offline(clip(&r.to_string(), 300));
        }
    }
    let m = clip(&format!("{e:#}"), 300);
    if m.contains("sesión caducó") || m.contains("session expired") || m.contains("Sesión no válida") {
        return IureError::Expired;
    }
    IureError::Server(Text::new(m.clone(), m))
}

/// Ejecuta una llamada con tiempo máximo y clasifica su error.
pub async fn call<T>(f: impl Future<Output = anyhow::Result<T>>) -> Result<T, IureError> {
    call_within(CALL_TIMEOUT, f).await
}

/// Como [`call`], con otro tiempo máximo (subir una transcripción, esperar un resumen).
async fn call_within<T>(max: Duration, f: impl Future<Output = anyhow::Result<T>>) -> Result<T, IureError> {
    match tokio::time::timeout(max, f).await {
        Err(_) => Err(IureError::Offline("tiempo de espera agotado".into())),
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(classify(&e)),
    }
}

/// Como [`call`], pero un error del servidor deja la sección vacía (`None`).
async fn soft<T>(f: impl Future<Output = anyhow::Result<T>>) -> Result<Option<T>, IureError> {
    match call(f).await {
        Ok(v) => Ok(Some(v)),
        Err(IureError::Server(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Recorta a `max` caracteres (no bytes) y quita espacios de los extremos.
pub fn clip(s: &str, max: usize) -> String {
    let t = s.trim();
    if t.chars().count() <= max {
        return t.to_string();
    }
    let mut out: String = t.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

// ---------------------------------------------------------------------------------------------
// Contexto de un correo

/// Lo que se busca para un correo.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContextQuery {
    /// Dirección del remitente (o del otro participante si el correo es mío).
    pub email: String,
    /// Nombre visible.
    pub name: String,
    /// Organización del contacto local, si la hay.
    pub org: Option<String>,
    /// Asunto.
    pub subject: String,
    /// Números de caso del asunto («241/2026»).
    pub case_refs: Vec<String>,
}

impl ContextQuery {
    /// Clave de caché.
    pub fn key(&self) -> String {
        format!("{}|{}", self.email.to_lowercase(), self.case_refs.join(","))
    }

    /// Dominio del remitente si identifica a una organización (no correo gratuito).
    pub fn org_domain(&self) -> Option<String> {
        let d = self.email.rsplit_once('@')?.1.trim().to_lowercase();
        if d.is_empty() || !d.contains('.') || FREE_MAIL.contains(&d.as_str()) {
            return None;
        }
        Some(d)
    }
}

/// Tipo de persona.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PersonKind {
    /// Lead del CRM.
    Lead,
    /// Cliente.
    Client,
}

/// Persona o cliente de la instancia.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PersonCard {
    pub kind: PersonKind,
    pub id: String,
    pub name: String,
    /// Puesto · empresa.
    pub subtitle: String,
    pub email: String,
    pub phone: Option<String>,
}

/// Lead u oportunidad.
#[derive(Clone, Debug, PartialEq)]
pub struct DealCard {
    pub kind: TargetKind,
    pub id: String,
    pub name: String,
    pub organization: Option<String>,
    pub stage: Option<String>,
    pub status: Option<String>,
    pub amount: Option<f64>,
}

/// Caso (expediente).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaseCard {
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
}

/// Ticket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TicketCard {
    pub id: String,
    pub number: String,
    pub title: String,
    /// open | in_progress | waiting | resolved | closed
    pub status: String,
    pub priority: String,
}

/// Actividad reciente del CRM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityCard {
    /// call | meeting | email | whatsapp | sms | note | task
    pub kind: String,
    pub subject: String,
    /// Fecha ISO (`completed_at`, `scheduled_at` o `created_at`).
    pub when: Option<String>,
}

/// Lo que la instancia sabe de un correo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct IureContext {
    pub people: Vec<PersonCard>,
    pub deals: Vec<DealCard>,
    pub cases: Vec<CaseCard>,
    pub tickets: Vec<TicketCard>,
    pub activities: Vec<ActivityCard>,
}

impl IureContext {
    /// `true` si la instancia no sabe nada.
    pub fn is_empty(&self) -> bool {
        self.people.is_empty()
            && self.deals.is_empty()
            && self.cases.is_empty()
            && self.tickets.is_empty()
            && self.activities.is_empty()
    }
}

fn person_from_lead(p: &pim::CrmPerson) -> PersonCard {
    let company = p.organization_name.clone().or_else(|| p.company_name.clone()).unwrap_or_default();
    let subtitle = [p.position.clone().unwrap_or_default(), company]
        .into_iter()
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    PersonCard {
        kind: PersonKind::Lead,
        id: p.id.clone(),
        name: clip(if p.name.trim().is_empty() { p.company_name.as_deref().unwrap_or("") } else { &p.name }, 120),
        subtitle: clip(&subtitle, 160),
        email: p.emails.first().map(|e| clip(e, 200)).unwrap_or_default(),
        phone: p.phones.first().map(|x| clip(x, 60)),
    }
}

fn deal_from_lead(p: &pim::CrmPerson) -> DealCard {
    DealCard {
        kind: TargetKind::Lead,
        id: p.id.clone(),
        name: clip(if p.name.trim().is_empty() { p.company_name.as_deref().unwrap_or("") } else { &p.name }, 120),
        organization: p.organization_name.clone().or_else(|| p.company_name.clone()).map(|s| clip(&s, 120)),
        stage: None,
        status: Some(clip(&p.status, 40)).filter(|s| !s.is_empty()),
        amount: None,
    }
}

fn deal_from_item(i: &api::CrmItem) -> DealCard {
    DealCard {
        kind: if i.kind == CrmKind::Lead { TargetKind::Lead } else { TargetKind::Opportunity },
        id: i.id.clone(),
        name: clip(&i.name, 120),
        organization: i.organization.as_deref().map(|s| clip(s, 120)),
        stage: i.stage.as_deref().map(|s| clip(s, 60)),
        status: i.status.as_deref().map(|s| clip(s, 40)),
        amount: i.amount.filter(|a| a.is_finite()),
    }
}

fn activity_from(a: &pim::CrmActivity) -> ActivityCard {
    ActivityCard {
        kind: clip(&a.activity_type, 20),
        subject: clip(a.subject.as_deref().or(a.description.as_deref()).unwrap_or(""), 140),
        when: a.completed_at.clone().or_else(|| a.scheduled_at.clone()).or_else(|| a.created_at.clone()),
    }
}

/// Consulta el contexto de un correo.
pub async fn lookup(sess: &Session, q: &ContextQuery) -> Result<IureContext, IureError> {
    let email = q.email.trim().to_lowercase();
    let mut ctx = IureContext::default();
    if email.is_empty() && q.case_refs.is_empty() {
        return Ok(ctx);
    }
    let tq = pim::TicketQuery { search: Some(email.clone()), page: 1, per_page: 10, ..Default::default() };
    let (people, hits, tickets) = tokio::join!(
        soft(pim::crm_people(sess, Some(&email), 10, 0)),
        soft(pim::search(sess, &email)),
        soft(pim::tickets(sess, &tq)),
    );
    // Leads con esa dirección exacta; si no hay, los del mismo dominio de empresa.
    let mut leads: Vec<pim::CrmPerson> = people?
        .map(|p| p.items)
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.emails.iter().any(|e| e.trim().eq_ignore_ascii_case(&email)))
        .take(MAX_ITEMS)
        .collect();
    if leads.is_empty()
        && let Some(d) = q.org_domain()
    {
        let suffix = format!("@{d}");
        leads = soft(pim::crm_people(sess, Some(&d), 10, 0))
            .await?
            .map(|p| p.items)
            .unwrap_or_default()
            .into_iter()
            .filter(|p| p.emails.iter().any(|e| e.trim().to_lowercase().ends_with(&suffix)))
            .take(3)
            .collect();
    }
    for l in &leads {
        if l.emails.iter().any(|e| e.trim().eq_ignore_ascii_case(&email)) {
            ctx.people.push(person_from_lead(l));
        }
        ctx.deals.push(deal_from_lead(l));
    }
    for h in hits?.unwrap_or_default().into_iter().take(40) {
        match h.kind.as_str() {
            "client" if ctx.people.len() < MAX_ITEMS => ctx.people.push(PersonCard {
                kind: PersonKind::Client,
                id: h.id.clone(),
                name: clip(&h.title, 120),
                subtitle: String::new(),
                email: h.subtitle.as_deref().map(|s| clip(s, 200)).unwrap_or_default(),
                phone: None,
            }),
            "case" if ctx.cases.len() < MAX_ITEMS => {
                ctx.cases.push(CaseCard { id: h.id, title: clip(&h.title, 160), subtitle: h.subtitle })
            }
            _ => {}
        }
    }
    for t in tickets?.map(|p| p.items).unwrap_or_default() {
        if ctx.tickets.len() >= MAX_ITEMS {
            break;
        }
        if t.requester_email.as_deref().is_some_and(|r| r.trim().eq_ignore_ascii_case(&email)) {
            ctx.tickets.push(TicketCard {
                id: t.id,
                number: clip(&t.ticket_number, 40),
                title: clip(&t.title, 160),
                status: clip(&t.status, 30),
                priority: clip(&t.priority, 30),
            });
        }
    }
    // Oportunidades abiertas de la organización del lead (o del contacto local).
    let org = leads
        .iter()
        .find_map(|l| l.organization_name.clone().or_else(|| l.company_name.clone()))
        .or_else(|| q.org.clone())
        .filter(|o| !o.trim().is_empty());
    if let Some(org) = org {
        let opps = soft(api::crm_list(sess, CrmKind::Opportunity, Some(&org), MAX_ITEMS as u32)).await?;
        ctx.deals.extend(opps.unwrap_or_default().iter().take(MAX_ITEMS).map(deal_from_item));
    }
    // Casos citados en el asunto.
    for r in q.case_refs.iter().take(3) {
        for h in soft(pim::search(sess, r)).await?.unwrap_or_default().into_iter().filter(|h| h.kind == "case") {
            if ctx.cases.len() < MAX_ITEMS && !ctx.cases.iter().any(|c| c.id == h.id) {
                ctx.cases.push(CaseCard { id: h.id, title: clip(&h.title, 160), subtitle: h.subtitle });
            }
        }
    }
    // Actividades recientes del primer lead y de la primera oportunidad.
    let firsts: Vec<(CrmKind, String)> = [
        ctx.deals.iter().find(|d| d.kind == TargetKind::Lead).map(|d| (CrmKind::Lead, d.id.clone())),
        ctx.deals.iter().find(|d| d.kind == TargetKind::Opportunity).map(|d| (CrmKind::Opportunity, d.id.clone())),
    ]
    .into_iter()
    .flatten()
    .collect();
    for (kind, id) in firsts {
        let acts = soft(pim::crm_activities(sess, kind, &id, MAX_ITEMS as u32)).await?.unwrap_or_default();
        ctx.activities.extend(acts.iter().map(activity_from));
    }
    ctx.activities.sort_by(|a, b| b.when.cmp(&a.when));
    ctx.activities.truncate(MAX_ITEMS);
    ctx.deals.truncate(MAX_ITEMS * 2);
    Ok(ctx)
}

// ---------------------------------------------------------------------------------------------
// Vincular

/// Tipo de entidad a la que se vincula un correo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TargetKind {
    Case,
    Client,
    Lead,
    Opportunity,
    Ticket,
    Task,
}

impl TargetKind {
    /// Clave estable (la de [`EmailLink::kind`]).
    pub fn key(self) -> &'static str {
        match self {
            TargetKind::Case => "case",
            TargetKind::Client => "client",
            TargetKind::Lead => "lead",
            TargetKind::Opportunity => "opportunity",
            TargetKind::Ticket => "ticket",
            TargetKind::Task => "task",
        }
    }

    /// De la clave.
    pub fn from_key(k: &str) -> Option<TargetKind> {
        Some(match k {
            "case" => TargetKind::Case,
            "client" => TargetKind::Client,
            "lead" => TargetKind::Lead,
            "opportunity" => TargetKind::Opportunity,
            "ticket" => TargetKind::Ticket,
            "task" => TargetKind::Task,
            _ => return None,
        })
    }

    /// Nombre para la interfaz.
    pub fn label(self) -> Text {
        match self {
            TargetKind::Case => Text::new("Project", "Proyecto"),
            TargetKind::Client => Text::new("Client", "Cliente"),
            TargetKind::Lead => Text::new("Lead", "Lead"),
            TargetKind::Opportunity => Text::new("Opportunity", "Oportunidad"),
            TargetKind::Ticket => Text::new("Ticket", "Ticket"),
            TargetKind::Task => Text::new("Task", "Tarea"),
        }
    }

    /// Qué hará «Vincular» con este destino (se muestra antes de confirmar).
    pub fn link_effect(self) -> Text {
        match self {
            TargetKind::Case => Text::new(
                "Saves a copy of the email (text) as a document of the project.",
                "Guarda una copia del correo (texto) como documento del proyecto.",
            ),
            TargetKind::Client => Text::new(
                "Saves a copy of the email (text) as a document of the client.",
                "Guarda una copia del correo (texto) como documento del cliente.",
            ),
            TargetKind::Lead | TargetKind::Opportunity => Text::new(
                "Logs an «email» activity with the summary of the message.",
                "Registra una actividad «correo» con el resumen del mensaje.",
            ),
            TargetKind::Ticket => {
                Text::new("Adds the email to the ticket as a comment.", "Agrega el correo al ticket como comentario.")
            }
            TargetKind::Task => Text::new("Links the email to the task.", "Vincula el correo con la tarea."),
        }
    }
}

/// Un destino posible de «Vincular a…».
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkTarget {
    pub kind: TargetKind,
    pub id: String,
    pub label: String,
    pub detail: Option<String>,
    /// F9: instancia (`host[:puerto]`) donde vive el destino. `None` = la del panel (lo que se
    /// buscó para un correo) o, sin panel, la principal.
    pub instance: Option<String>,
}

/// Busca casos, clientes, leads, oportunidades y tickets para el selector.
pub async fn search_targets(sess: &Session, q: &str) -> Result<Vec<LinkTarget>, IureError> {
    let q = q.trim();
    if q.chars().count() < 2 {
        return Ok(Vec::new());
    }
    let tq = pim::TicketQuery { search: Some(q.to_string()), page: 1, per_page: 8, ..Default::default() };
    let (hits, leads, opps, tickets) = tokio::join!(
        soft(pim::search(sess, q)),
        soft(api::crm_list(sess, CrmKind::Lead, Some(q), 8)),
        soft(api::crm_list(sess, CrmKind::Opportunity, Some(q), 8)),
        soft(pim::tickets(sess, &tq)),
    );
    let mut out = Vec::new();
    for h in hits?.unwrap_or_default() {
        let kind = match h.kind.as_str() {
            "case" => TargetKind::Case,
            "client" => TargetKind::Client,
            _ => continue,
        };
        out.push(LinkTarget {
            kind,
            id: h.id,
            label: clip(&h.title, 160),
            detail: h.subtitle.map(|s| clip(&s, 160)),
            instance: None,
        });
    }
    for i in opps?.unwrap_or_default().iter().chain(leads?.unwrap_or_default().iter()) {
        let d = deal_from_item(i);
        let detail = [d.organization.clone(), d.stage.clone()].into_iter().flatten().collect::<Vec<_>>().join(" · ");
        out.push(LinkTarget {
            kind: d.kind,
            id: d.id,
            label: d.name,
            detail: Some(detail).filter(|s| !s.is_empty()),
            instance: None,
        });
    }
    for t in tickets?.map(|p| p.items).unwrap_or_default() {
        out.push(LinkTarget {
            kind: TargetKind::Ticket,
            label: clip(&format!("{} · {}", t.ticket_number, t.title), 160),
            id: t.id,
            detail: t.requester_email.map(|s| clip(&s, 160)),
            instance: None,
        });
    }
    out.truncate(40);
    Ok(out)
}

/// El correo que se vincula, ya en texto.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EmailDigest {
    pub message_id: String,
    pub from: String,
    pub to: String,
    pub date: DateTime<Utc>,
    pub subject: String,
    /// Texto del cuerpo (acotado a [`MAX_EMAIL_TEXT`]).
    pub text: String,
}

impl EmailDigest {
    /// Cabeceras en texto.
    pub fn headers(&self) -> String {
        format!(
            "De / From: {}\nPara / To: {}\nFecha / Date: {}\nAsunto / Subject: {}\nMessage-ID: <{}>",
            self.from,
            self.to,
            self.date.format("%Y-%m-%d %H:%M UTC"),
            self.subject,
            self.message_id
        )
    }

    /// Copia del correo en texto (lo que se sube como documento).
    pub fn as_text(&self) -> String {
        format!("{}\n\n{}\n", self.headers(), clip(&self.text, MAX_EMAIL_TEXT))
    }

    /// Resumen corto (actividad, comentario).
    pub fn summary(&self, max: usize) -> String {
        format!("{}\n\n{}", self.headers(), clip(&self.text, max))
    }

    /// Nombre del archivo `.txt` (sin caracteres raros).
    pub fn file_name(&self) -> String {
        let base: String = self
            .subject
            .chars()
            .map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' { c } else { '_' })
            .take(80)
            .collect();
        let base = base.trim();
        format!("{} {}.txt", self.date.format("%Y-%m-%d"), if base.is_empty() { "correo" } else { base })
    }
}

/// Opciones de «Vincular».
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinkOptions {
    /// Ticket: comentario público (la instancia lo reenvía por correo al solicitante).
    pub ticket_public: bool,
    /// Lead, oportunidad o ticket: también subir la copia en texto.
    pub attach_copy: bool,
}

fn upload_opts(e: &EmailDigest) -> UploadOptions {
    UploadOptions {
        title: Some(clip(&format!("Correo: {}", e.subject), 200)),
        document_type: Some("other".into()),
        description: Some(clip(&e.headers(), 900)),
        tags: vec!["email".into()],
        ..Default::default()
    }
}

/// Vincula el correo con un destino haciendo lo que la instancia admite hoy (§3.1). Devuelve los
/// vínculos que hay que recordar localmente.
pub async fn link(
    sess: &Session,
    target: &LinkTarget,
    e: &EmailDigest,
    opts: LinkOptions,
    now: DateTime<Utc>,
) -> Result<Vec<EmailLink>, IureError> {
    let mk = |how: &str, remote: Option<String>| EmailLink {
        kind: target.kind.key().into(),
        id: target.id.clone(),
        label: target.label.clone(),
        how: how.into(),
        remote_ref: remote,
        created: now,
        instance: Some(sess.account().host()),
    };
    let mut out = Vec::new();
    match target.kind {
        TargetKind::Case | TargetKind::Client => {
            let mut o = upload_opts(e);
            if target.kind == TargetKind::Case {
                o.case_id = Some(target.id.clone());
            } else {
                o.client_id = Some(target.id.clone());
            }
            let doc = call(api::upload_document_bytes(sess, e.as_text().into_bytes(), &e.file_name(), &o)).await?;
            out.push(mk("document", Some(doc.id)));
        }
        TargetKind::Lead | TargetKind::Opportunity => {
            let kind = if target.kind == TargetKind::Lead { CrmKind::Lead } else { CrmKind::Opportunity };
            let subject = clip(&e.subject, 200);
            let desc = e.summary(4_000);
            let when = e.date.to_rfc3339();
            let id = call(api::crm_activity(sess, kind, &target.id, "email", &subject, Some(&desc), None, Some(&when)))
                .await?;
            out.push(mk("activity", Some(id).filter(|i| !i.is_empty())));
            if opts.attach_copy {
                let doc = call(api::crm_attach_bytes(sess, kind, &target.id, e.as_text().into_bytes(), &e.file_name()))
                    .await?;
                out.push(mk("document", Some(doc.id)));
            }
        }
        TargetKind::Ticket => {
            let c = call(pim::ticket_comment(sess, &target.id, &e.summary(6_000), !opts.ticket_public)).await?;
            out.push(mk("comment", Some(c.id).filter(|i| !i.is_empty())));
            if opts.attach_copy {
                let doc =
                    call(api::upload_document_bytes(sess, e.as_text().into_bytes(), &e.file_name(), &upload_opts(e)))
                        .await?;
                call(pim::ticket_attach_document(sess, &target.id, &doc.id, Some("Correo"))).await?;
                out.push(mk("document", Some(doc.id)));
            }
        }
        TargetKind::Task => out.push(mk("created", None)),
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Crear desde el correo

/// Datos editables de un lead nuevo.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LeadForm {
    pub name: String,
    pub company: String,
    pub email: String,
    pub phone: String,
    pub position: String,
    pub notes: String,
}

impl LeadForm {
    fn from_person(p: &pim::CrmPerson) -> LeadForm {
        LeadForm {
            name: clip(&p.name, 200),
            company: clip(p.company_name.as_deref().or(p.organization_name.as_deref()).unwrap_or(""), 200),
            email: p.emails.first().map(|e| clip(e, 200)).unwrap_or_default(),
            phone: p.phones.first().map(|e| clip(e, 60)).unwrap_or_default(),
            position: clip(p.position.as_deref().unwrap_or(""), 120),
            notes: String::new(),
        }
    }
}

/// Propuestas de lead para el correo (`/extract` con `persist:false`): la IA propone y el usuario
/// confirma. Si la IA no da nada, el remitente.
pub async fn suggest_leads(sess: &Session, e: &EmailDigest, sender: &LeadForm) -> Result<Vec<LeadForm>, IureError> {
    let text = clip(&format!("{}\n\n{}", e.headers(), e.text), 8_000);
    let mut out: Vec<LeadForm> = match call(pim::crm_extract_leads(sess, &text)).await {
        Ok(v) => v.iter().take(5).map(LeadForm::from_person).collect(),
        // Sin IA (cuota, plugin): basta con el remitente.
        Err(IureError::Server(_)) => Vec::new(),
        Err(err) => return Err(err),
    };
    for f in &mut out {
        if f.notes.is_empty() {
            f.notes = clip(&format!("Desde el correo «{}»", e.subject), 300);
        }
    }
    if !out.iter().any(|f| f.email.eq_ignore_ascii_case(&sender.email)) {
        out.push(sender.clone());
    }
    Ok(out)
}

/// Crea el lead y registra el correo como su primera actividad.
pub async fn create_lead(
    sess: &Session,
    f: &LeadForm,
    e: &EmailDigest,
    now: DateTime<Utc>,
) -> Result<Vec<EmailLink>, IureError> {
    let some = |s: &str| Some(clip(s, 300)).filter(|x| !x.is_empty());
    let lead = call(pim::crm_create_lead(
        sess,
        &pim::NewLead {
            name: clip(&f.name, 200),
            company_name: some(&f.company),
            email: some(&f.email),
            phone: some(&f.phone),
            position: some(&f.position),
            notes: some(&f.notes),
            ..Default::default()
        },
    ))
    .await?;
    let target = LinkTarget {
        kind: TargetKind::Lead,
        id: lead.id.clone(),
        label: clip(&f.name, 200),
        detail: None,
        instance: None,
    };
    let mut links = vec![EmailLink {
        kind: "lead".into(),
        id: lead.id,
        label: target.label.clone(),
        how: "created".into(),
        remote_ref: None,
        created: now,
        instance: Some(sess.account().host()),
    }];
    // La actividad es un extra: si falla, el lead ya existe.
    if let Ok(mut more) = link(sess, &target, e, LinkOptions::default(), now).await {
        links.append(&mut more);
    }
    Ok(links)
}

/// Datos de un ticket nuevo.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TicketForm {
    pub title: String,
    pub description: String,
    /// low | medium | high | urgent
    pub priority: String,
    pub requester_name: String,
    pub requester_email: String,
}

/// Crea un ticket desde el correo.
pub async fn create_ticket(sess: &Session, f: &TicketForm, now: DateTime<Utc>) -> Result<Vec<EmailLink>, IureError> {
    let some = |s: &str| Some(clip(s, 300)).filter(|x| !x.is_empty());
    let t = call(pim::create_ticket(
        sess,
        &pim::NewTicket {
            title: clip(&f.title, 200),
            description: Some(clip(&f.description, MAX_EMAIL_TEXT)).filter(|x| !x.is_empty()),
            priority: some(&f.priority),
            requester_name: some(&f.requester_name),
            requester_email: some(&f.requester_email),
            tags: vec!["email".into()],
            ..Default::default()
        },
    ))
    .await?;
    let label =
        if t.ticket_number.is_empty() { clip(&f.title, 200) } else { format!("{} · {}", t.ticket_number, f.title) };
    Ok(vec![EmailLink {
        kind: "ticket".into(),
        id: t.id,
        label: clip(&label, 200),
        how: "created".into(),
        remote_ref: None,
        created: now,
        instance: Some(sess.account().host()),
    }])
}

/// Datos de una tarea nueva.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskForm {
    pub title: String,
    pub notes: String,
    pub due: Option<NaiveDate>,
    /// Caso al que pertenece (vacío = tarea personal).
    pub case_id: Option<String>,
}

/// Crea una tarea (personal o del caso) desde el correo.
pub async fn create_task(sess: &Session, f: &TaskForm, now: DateTime<Utc>) -> Result<Vec<EmailLink>, IureError> {
    let t = call(pim::create_task(
        sess,
        &pim::TaskInput {
            title: Some(clip(&f.title, 200)),
            description: Some(clip(&f.notes, MAX_EMAIL_TEXT)).filter(|x| !x.is_empty()),
            case_id: f.case_id.clone().filter(|c| !c.is_empty()),
            due_date: f.due.map(|d| d.format("%Y-%m-%d").to_string()),
            ..Default::default()
        },
    ))
    .await?;
    Ok(vec![EmailLink {
        kind: "task".into(),
        id: t.id,
        label: clip(&f.title, 200),
        how: "created".into(),
        remote_ref: None,
        created: now,
        instance: Some(sess.account().host()),
    }])
}

/// Dirección de respuesta de una oportunidad (`Reply-To` + `Bcc` del buzón de ventas).
pub async fn reply_address(sess: &Session, opportunity: &str) -> Result<Option<pim::CrmReplyAddress>, IureError> {
    call(pim::crm_reply_address(sess, opportunity)).await
}

// ---------------------------------------------------------------------------------------------
// Avisos y menciones

/// Un aviso o una mención.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedItem {
    /// `true` = mención (`/mentions`), `false` = aviso (`/notifications`).
    pub mention: bool,
    pub id: String,
    pub title: String,
    pub message: Option<String>,
    /// Ruta en la web (`/cases/…`), si la hay.
    pub link: Option<String>,
    pub read: bool,
    pub created_at: Option<String>,
    /// F9.5: instancia (`host[:puerto]`) del aviso, con varias conectadas. `None` = la principal.
    pub instance: Option<String>,
}

/// Avisos y menciones.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Feed {
    pub items: Vec<FeedItem>,
    pub unread: u64,
}

/// Avisos (los 30 últimos) y menciones sin leer.
pub async fn fetch_feed(sess: &Session) -> Result<Feed, IureError> {
    let (notes, unread) = call(pim::notifications(sess, false, 30)).await?;
    // El plugin de colaboración puede no estar: sin menciones.
    let mentions = soft(pim::mentions(sess, true, 20)).await?.unwrap_or_default();
    let mut items: Vec<FeedItem> = mentions
        .iter()
        .map(|m| FeedItem {
            mention: true,
            id: m.id.clone(),
            title: clip(
                &format!(
                    "{} {}",
                    m.mentioned_by_name.as_deref().unwrap_or("?"),
                    crate::lang::pick("mentioned you", "te mencionó")
                ),
                160,
            ),
            message: Some(clip(&format!("{} {}", m.target_type, m.target_id), 160)),
            link: None,
            read: m.is_read,
            created_at: m.created_at.clone(),
            instance: None,
        })
        .collect();
    items.extend(notes.iter().map(|n| FeedItem {
        mention: false,
        id: n.id.clone(),
        title: clip(&n.title, 160),
        message: n.message.as_deref().map(|m| clip(m, 300)),
        link: n.link.clone().filter(|l| l.starts_with('/') || l.starts_with("https://")),
        read: n.is_read,
        created_at: n.created_at.clone(),
        instance: None,
    }));
    items.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    items.truncate(50);
    let unread_mentions = items.iter().filter(|i| i.mention && !i.read).count() as u64;
    Ok(Feed { items, unread: unread.min(9_999).saturating_add(unread_mentions) })
}

/// Marca leído un aviso o una mención.
/// UX-33: sube una nota (Markdown) a un proyecto (documento) o a una oportunidad (adjunto).
pub async fn upload_note(
    sess: &Session,
    target: &LinkTarget,
    title: &str,
    file_name: &str,
    bytes: Vec<u8>,
) -> Result<(), IureError> {
    match target.kind {
        TargetKind::Case => {
            let o = UploadOptions {
                title: Some(clip(title, 200)),
                document_type: Some("other".into()),
                tags: vec!["nota".into()],
                case_id: Some(target.id.clone()),
                ..Default::default()
            };
            call(api::upload_document_bytes(sess, bytes, file_name, &o)).await?;
        }
        TargetKind::Opportunity => {
            call(api::crm_attach_bytes(sess, CrmKind::Opportunity, &target.id, bytes, file_name)).await?;
        }
        _ => {
            return Err(IureError::Server(Text::new(
                "A note can only be uploaded to a project or an opportunity.",
                "Una nota solo se puede subir a un proyecto o a una oportunidad.",
            )));
        }
    }
    Ok(())
}

/// UX-32: cómo llama la instancia a los casos (singular, plural), acotado y sin vacíos.
pub async fn case_terms(sess: &Session) -> Result<(String, String), IureError> {
    let t = call(api::terminology(sess)).await?;
    let clean = |s: &str, d: &str| {
        let s: String = s.trim().chars().filter(|c| !c.is_control()).take(40).collect();
        if s.is_empty() { d.to_string() } else { s }
    };
    Ok((clean(&t.case, "proyecto"), clean(&t.cases, "proyectos")))
}

pub async fn mark_read(sess: &Session, mention: bool, id: &str) -> Result<(), IureError> {
    if mention {
        call(pim::mark_mention_read(sess, id)).await
    } else {
        call(pim::mark_notification_read(sess, id)).await
    }
}

// ---------------------------------------------------------------------------------------------
// Agenda y tareas propias

/// Eventos y tareas abiertas del usuario en la instancia.
#[derive(Clone, Debug, Default)]
pub struct Agenda {
    pub events: Vec<pim::CalendarEvent>,
    pub tasks: Vec<pim::Task>,
}

/// Agenda del rango y tareas abiertas (necesita el id del usuario: `GET /api/auth/me`).
pub async fn fetch_agenda(
    sess: &Session,
    user_id: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<Agenda, IureError> {
    let (f, t) = (from.to_rfc3339(), to.to_rfc3339());
    let mut events = call(pim::events(sess, Some(&f), Some(&t), None)).await?;
    events.truncate(2_000);
    let mut tasks = soft(pim::my_open_tasks(sess, user_id, 500)).await?.unwrap_or_default();
    tasks.truncate(500);
    Ok(Agenda { events, tasks })
}

/// Id del usuario de la sesión.
pub async fn user_id(sess: &Session) -> Result<String, IureError> {
    let u = call(sess.me()).await?;
    let id = match &u.id {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Number(n) => n.to_string(),
        _ => String::new(),
    };
    if id.is_empty() {
        return Err(IureError::Server(Text::new("unknown user", "usuario desconocido")));
    }
    Ok(id)
}

// ---------------------------------------------------------------------------------------------
// Minuta de una reunión con el motor de Iurefficient

/// Espera entre consultas mientras la instancia extrae el texto o compone la minuta.
pub const MINUTES_POLL: Duration = Duration::from_secs(3);
/// Consultas como mucho a que la instancia tenga el texto de la transcripción (~1 min).
const MINUTES_TEXT_TRIES: usize = 20;
/// Consultas como mucho al estado de la composición (~30 min, como IureTranscribe).
const MINUTES_COMPOSE_TRIES: usize = 600;
/// Fallos seguidos de una consulta que se toleran, con espera creciente (~1.5 min en total).
const MINUTES_PATIENCE: u32 = 8;
/// Si la instancia sigue sin saber de una composición pedida hace más de esto, ya no la tiene.
const MINUTES_FORGOTTEN_MIN: i64 = 30;
/// Tiempo máximo de la subida de la transcripción y de la descarga de la minuta.
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(120);
/// Tiempo máximo del resumen: la instancia lo redacta dentro de la misma petición.
const SUMMARY_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// Tamaño máximo de la minuta que se descarga para mostrarla como nota.
const MAX_MINUTES_BYTES: usize = 4 * 1024 * 1024;
/// Compromisos como mucho por minuta.
const MAX_COMMITMENTS: usize = 100;
/// Texto máximo de la transcripción que se sube (unas 10 h de reunión).
pub const MAX_TRANSCRIPT_UPLOAD: usize = 2_000_000;

/// Qué redacta la instancia a partir de una transcripción.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DocKind {
    /// Con el formato de minuta de la instancia (deja un documento en ella, con compromisos).
    #[default]
    Minutes,
    /// Con la IA de la instancia, como el resumen de IureTranscribe (solo vuelve el texto).
    Summary,
}

/// Hasta dónde llegó un trabajo; se guarda para retomarlo sin repetir lo hecho.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DocStage {
    /// La transcripción aún no está en la instancia.
    #[default]
    Upload,
    /// La transcripción ya es el documento `doc`.
    Uploaded { doc: String },
    /// La instancia está componiendo la minuta (`task`).
    Composing { task: String, blueprint: String, since: DateTime<Utc> },
}

/// Lo que avisa un trabajo mientras corre.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocStep {
    Stage(DocStage),
    /// Sección en curso y total.
    Progress(u64, u64),
}

/// Por qué un trabajo no dio resultado.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocError {
    /// Falta conexión, sesión o términos: se puede retomar desde la última etapa.
    Paused(IureError),
    /// No va a salir.
    Failed(IureError),
}

/// Error de una consulta que se puede repetir sin consecuencias: sin conexión, se retoma luego.
fn resumable(e: IureError) -> DocError {
    if e.affects_status() { DocError::Paused(e) } else { DocError::Failed(e) }
}

/// Error de una petición que crea algo: sin respuesta no se sabe si se hizo, así que no se
/// repite sola; sin sesión o con términos pendientes seguro no se hizo, y se retoma.
fn once(e: IureError) -> DocError {
    if matches!(e, IureError::Offline(_)) { DocError::Failed(e) } else { resumable(e) }
}

/// Lo que hace falta para redactar (o seguir redactando) un documento de una transcripción.
#[derive(Clone, Debug)]
pub struct DocRequest {
    pub kind: DocKind,
    pub case_id: Option<String>,
    pub title: String,
    /// Texto `[HH:MM:SS] Hablante: …` (solo se usa si falta subirlo).
    pub transcript: String,
    pub attendees: Vec<String>,
    pub stage: DocStage,
    /// Espera entre consultas ([`MINUTES_POLL`]; las pruebas usan otra).
    pub poll: Duration,
}

/// La minuta o el resumen que redactó la instancia.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MinutesDoc {
    /// Formato con que se redactó («Minuta de reunión»…).
    pub blueprint: String,
    /// El texto, si la instancia la dio en Markdown o texto (no en .docx o .pdf).
    pub content: Option<String>,
    /// Dónde verla en la instancia (absoluta, `https://…`).
    pub link: Option<String>,
    /// Nombre del archivo en la instancia.
    pub file_name: String,
    /// Id del documento en la instancia (para sus compromisos).
    pub document_id: Option<String>,
}

/// Enlace de la nota de la minuta que abre sus compromisos (`iuredesk://iure-commitments/<id>`).
pub const COMMITMENTS_LINK: &str = "iuredesk://iure-commitments/";

/// ¿Es un id de documento que se puede poner en una ruta de la API? (viene de una nota: hostil).
pub fn valid_doc_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 80 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// F9: ¿es un `host[:puerto]` que se puede comparar con las instancias conectadas? (viene de una
/// nota: hostil).
pub fn valid_instance(host: &str) -> bool {
    !host.is_empty() && host.len() <= 260 && host.chars().all(|c| c.is_ascii_alphanumeric() || ".-:_".contains(c))
}

/// El id del documento de un enlace de compromisos, si es válido.
pub fn commitments_doc(link: &str) -> Option<String> {
    commitments_ref(link).map(|(d, _)| d)
}

/// F9: documento e instancia de un enlace de compromisos
/// (`iuredesk://iure-commitments/<id>?instance=<host>`; sin instancia en las minutas de antes de
/// F9, que son de la principal). Una instancia mal escrita invalida el enlace: no se manda a otra.
pub fn commitments_ref(link: &str) -> Option<(String, Option<String>)> {
    let rest = link.trim().strip_prefix(COMMITMENTS_LINK)?;
    let (id, query) = match rest.split_once('?') {
        Some((id, q)) => (id, Some(q)),
        None => (rest, None),
    };
    let id = id.trim_end_matches('/');
    if !valid_doc_id(id) {
        return None;
    }
    let instance = match query {
        None => None,
        Some(q) => {
            let h = q.split('&').take(8).find_map(|kv| kv.strip_prefix("instance="))?;
            if !valid_instance(h) {
                return None;
            }
            Some(h.to_string())
        }
    };
    Some((id.to_string(), instance))
}

/// El enlace de compromisos de la minuta `doc` de la instancia `instance`.
pub fn commitments_link(doc: &str, instance: Option<&str>) -> String {
    match instance.filter(|h| valid_instance(h)) {
        Some(h) => format!("{COMMITMENTS_LINK}{doc}?instance={h}"),
        None => format!("{COMMITMENTS_LINK}{doc}"),
    }
}

/// El primer enlace de compromisos de una nota (la de la minuta).
pub fn commitments_doc_in(md: &str) -> Option<String> {
    commitments_ref_in(md).map(|(d, _)| d)
}

/// F9: documento e instancia del primer enlace de compromisos de una nota.
pub fn commitments_ref_in(md: &str) -> Option<(String, Option<String>)> {
    let start = md.find(COMMITMENTS_LINK)?;
    let rest = md.get(start..)?;
    let end = rest.find([')', ' ', '\n']).unwrap_or(rest.len());
    commitments_ref(rest.get(..end)?)
}

/// Compromisos que la instancia detectó en una minuta y el proyecto de la minuta, si lo tiene.
pub async fn commitments(sess: &Session, doc_id: &str) -> Result<(Vec<api::Commitment>, Option<String>), IureError> {
    if !valid_doc_id(doc_id) {
        return Err(IureError::Server(Text::new("Unknown document.", "Documento desconocido.")));
    }
    let (mut list, case) = call(api::commitments(sess, doc_id)).await?;
    list.truncate(MAX_COMMITMENTS);
    let list = list
        .into_iter()
        .map(|c| api::Commitment {
            title: clip(&c.title, 300),
            description: c.description.map(|d| clip(&d, 2_000)),
            assignee_name: c.assignee_name.map(|n| clip(&n, 120)),
            assigned_to_id: c.assigned_to_id.map(|n| clip(&n, 80)),
            due_date: c.due_date.map(|d| clip(&d, 30)),
            due_hint: c.due_hint.map(|d| clip(&d, 120)),
        })
        .collect();
    Ok((list, case.map(|c| clip(&c, 80))))
}

/// Convierte compromisos en tareas del proyecto `case_id`. Devuelve cuántas se crearon.
pub async fn apply_commitments(
    sess: &Session,
    doc_id: &str,
    items: Vec<api::Commitment>,
    case_id: Option<String>,
) -> Result<u64, IureError> {
    if !valid_doc_id(doc_id) {
        return Err(IureError::Server(Text::new("Unknown document.", "Documento desconocido.")));
    }
    let items: Vec<api::Commitment> =
        items.into_iter().filter(|c| !c.title.trim().is_empty()).take(MAX_COMMITMENTS).collect();
    if items.is_empty() {
        return Ok(0);
    }
    call(api::apply_commitments(sess, doc_id, &items, case_id.as_deref())).await
}

/// El formato de minuta que se usa: el sugerido que sea minuta o acta, si no cualquier minuta o
/// acta, si no el sugerido (lo mismo que IureTranscribe).
pub fn pick_minutes_blueprint(options: &[api::BlueprintOption]) -> Option<&api::BlueprintOption> {
    let is_minutes = |b: &&api::BlueprintOption| {
        let t = format!("{} {}", b.genre, b.name).to_lowercase();
        t.contains("minuta") || t.contains("minute") || t.contains("acta")
    };
    options
        .iter()
        .find(|b| b.suggested && is_minutes(b))
        .or_else(|| options.iter().find(is_minutes))
        .or_else(|| options.iter().find(|b| b.suggested))
}

/// Enlace de la instancia hecho absoluto (`/documents/…` → `https://host/documents/…`). Solo
/// rutas propias o `https://`.
fn absolute_link(base: &str, link: &str) -> Option<String> {
    let l = link.trim();
    if l.starts_with("https://") {
        Some(clip(l, 2_000))
    } else if l.starts_with('/') && !l.starts_with("//") {
        Some(clip(&format!("{}{l}", base.trim_end_matches('/')), 2_000))
    } else {
        None
    }
}

/// Descarga el documento como texto (acotado).
async fn download_text(sess: &Session, doc_id: &str) -> Result<String, IureError> {
    let path = format!("/api/documents/{doc_id}/download?download=true");
    let fetch = async {
        let resp = sess.request(reqwest::Method::GET, &path).await?.send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("{}", crate::lang::pick("Could not download the minutes", "No se pudo descargar la minuta"));
        }
        let mut resp = resp;
        let mut bytes = Vec::new();
        while let Some(chunk) = resp.chunk().await? {
            if bytes.len().saturating_add(chunk.len()) > MAX_MINUTES_BYTES {
                anyhow::bail!("{}", crate::lang::pick("The minutes are too large", "La minuta es demasiado grande"));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    };
    call_within(TRANSFER_TIMEOUT, fetch).await
}

/// Repite una consulta (solo lectura) mientras falle por la red o el servidor, con espera
/// creciente: un corte de unos segundos no debe perder una redacción que sigue en la instancia.
async fn patient<T, F>(poll: Duration, mut ask: impl FnMut() -> F) -> Result<T, IureError>
where
    F: Future<Output = anyhow::Result<T>>,
{
    let mut fails = 0u32;
    loop {
        match call(ask()).await {
            Ok(v) => return Ok(v),
            Err(e @ (IureError::Expired | IureError::Terms)) => return Err(e),
            Err(e) => {
                fails = fails.saturating_add(1);
                if fails >= MINUTES_PATIENCE {
                    return Err(e);
                }
                tokio::time::sleep(poll.saturating_mul(fails)).await;
            }
        }
    }
}

fn failed(en: impl Into<String>, es: impl Into<String>) -> DocError {
    DocError::Failed(IureError::Server(Text::new(en, es)))
}

/// Redacta la minuta o el resumen de una reunión en la instancia, como los botones de
/// IureTranscribe, desde la etapa `req.stage`: sube la transcripción como documento de tipo
/// transcripción (en el proyecto, o sin él), espera a que la instancia tenga su texto y pide el
/// resumen a su IA, o compone la minuta con su formato y la descarga si es texto. `step` recibe
/// cada etapa terminada (para retomar) y el avance. Puede tardar minutos; todo tiene tope.
pub async fn write_document(
    sess: &Session,
    req: DocRequest,
    step: impl Fn(DocStep) + Send + Sync,
) -> Result<MinutesDoc, DocError> {
    let poll = req.poll;
    let title = clip(&req.title, 160);
    let doc = match req.stage {
        DocStage::Composing { task, blueprint, since } => {
            return wait_minutes(sess, &task, &blueprint, since, poll, &step).await;
        }
        DocStage::Uploaded { doc } => doc,
        DocStage::Upload => {
            if req.transcript.trim().is_empty() {
                return Err(failed(
                    "The note has no transcript to write from.",
                    "La nota no tiene transcripción de la cual redactar.",
                ));
            }
            let mut bytes = req.transcript.into_bytes();
            bytes.truncate(MAX_TRANSCRIPT_UPLOAD);
            let file_name = format!("{}.txt", crate::notes_fs::file_stem(&title));
            let opts = UploadOptions {
                title: Some(clip(&format!("{} — {title}", crate::lang::pick("Transcript", "Transcripción")), 200)),
                document_type: Some("transcript".into()),
                tags: vec!["iuredesk".into(), "transcripcion".into()],
                case_id: req.case_id.clone(),
                ..Default::default()
            };
            let up = api::upload_document_bytes(sess, bytes, &file_name, &opts);
            let doc = call_within(TRANSFER_TIMEOUT, up).await.map_err(once)?.id;
            step(DocStep::Stage(DocStage::Uploaded { doc: doc.clone() }));
            doc
        }
    };
    // La instancia extrae el texto en segundo plano.
    let mut options = patient(poll, || api::ai_options(sess, &doc)).await.map_err(resumable)?;
    for _ in 1..MINUTES_TEXT_TRIES {
        if options.can_generate || options.reason.as_deref() != Some("no_text") {
            break;
        }
        tokio::time::sleep(poll).await;
        options = patient(poll, || api::ai_options(sess, &doc)).await.map_err(resumable)?;
    }
    let no_text = !options.can_generate && options.reason.as_deref() == Some("no_text");
    // El resumen va por el chat: no necesita formatos ni que la instancia pueda componer.
    if no_text || (req.kind == DocKind::Minutes && !options.can_generate) {
        return Err(failed(
            "Iurefficient can't write documents from this transcript yet (no text or no AI in your plan). Try again in a moment.",
            "Iurefficient todavía no puede redactar documentos con esta transcripción (sin texto o sin IA en tu plan). Inténtalo en un momento.",
        ));
    }
    if req.kind == DocKind::Summary {
        let ids = [doc];
        let ask = api::global_chat(sess, summary_message(), Some(summary_prompt()), &ids);
        let text = call_within(SUMMARY_TIMEOUT, ask).await.map_err(once)?;
        return Ok(MinutesDoc { content: Some(clip(&text, MAX_MINUTES_BYTES / 4)), ..Default::default() });
    }
    let Some(bp) = pick_minutes_blueprint(&options.blueprints).cloned() else {
        return Err(failed(
            "Your Iurefficient instance has no minutes format. Add one in Iurefficient.",
            "Tu instancia de Iurefficient no tiene un formato de minuta. Agrégalo en Iurefficient.",
        ));
    };
    let compose = api::ComposeRequest {
        case_id: req.case_id,
        source_document_ids: vec![doc],
        title: Some(clip(&format!("{} · {title}", bp.name), 200)),
        attendees: req.attendees.into_iter().take(50).collect(),
        ..Default::default()
    };
    let task = call(api::compose(sess, &bp.id, &compose)).await.map_err(once)?;
    let (blueprint, since) = (clip(&bp.name, 120), Utc::now());
    step(DocStep::Stage(DocStage::Composing { task: task.clone(), blueprint: blueprint.clone(), since }));
    wait_minutes(sess, &task, &blueprint, since, poll, &step).await
}

/// Espera a que la instancia termine la composición `task` y trae la minuta.
async fn wait_minutes(
    sess: &Session,
    task: &str,
    blueprint: &str,
    since: DateTime<Utc>,
    poll: Duration,
    step: &(impl Fn(DocStep) + Send + Sync),
) -> Result<MinutesDoc, DocError> {
    let old = Utc::now().signed_duration_since(since) > chrono::Duration::minutes(MINUTES_FORGOTTEN_MIN);
    let mut status = None;
    let mut shown = (0, 0);
    for i in 0..MINUTES_COMPOSE_TRIES {
        let st = patient(poll, || api::compose_status(sess, task)).await.map_err(resumable)?;
        if st.finished() {
            status = Some(st);
            break;
        }
        // Una tarea que la instancia ya olvidó responde «pendiente» para siempre.
        if old && st.state == "PENDING" && i >= MINUTES_TEXT_TRIES {
            break;
        }
        let now = (st.current.min(st.total), st.total);
        if now != shown && st.total > 0 {
            shown = now;
            step(DocStep::Progress(now.0, now.1));
        }
        tokio::time::sleep(poll).await;
    }
    let Some(st) = status else {
        return Err(failed(
            "Iurefficient took too long to write the minutes. Look for them later in Iurefficient.",
            "Iurefficient tardó demasiado en redactar la minuta. Búscala más tarde en Iurefficient.",
        ));
    };
    if st.state != "SUCCESS" {
        let why = clip(st.error.as_deref().unwrap_or(""), 300);
        return Err(failed(
            format!("Iurefficient could not write the minutes. {why}").trim(),
            format!("Iurefficient no pudo redactar la minuta. {why}").trim(),
        ));
    }
    let link = st.link.as_deref().and_then(|l| absolute_link(&sess.account().web_url(), l));
    let mut out = MinutesDoc { blueprint: clip(blueprint, 120), link, ..Default::default() };
    let Some(doc_id) = st.document_id.filter(|d| valid_doc_id(d)) else { return Ok(out) };
    out.document_id = Some(doc_id.clone());
    // La minuta ya existe: si la instancia no la deja leer, vuelve la nota con su enlace.
    let info = match patient(poll, || api::document(sess, &doc_id)).await {
        Ok(i) => i,
        Err(e) if e.affects_status() => return Err(DocError::Paused(e)),
        Err(_) => return Ok(out),
    };
    out.file_name = clip(&info.file_name, 200);
    let lower = out.file_name.to_lowercase();
    let textual = lower.ends_with(".md")
        || lower.ends_with(".markdown")
        || lower.ends_with(".txt")
        || matches!(info.mime_type.as_deref(), Some("text/markdown" | "text/plain"));
    if textual {
        out.content = match download_text(sess, &doc_id).await {
            Ok(t) => Some(t),
            Err(e) if e.affects_status() => return Err(DocError::Paused(e)),
            Err(_) => None,
        };
    }
    Ok(out)
}

/// Lo que se le pide al chat de la instancia para el resumen (lo mismo que IureTranscribe).
fn summary_message() -> &'static str {
    crate::lang::pick(
        "Summarize the transcription in the attached document following your instructions. Reply only with the summary in Markdown.",
        "Resume la transcripción del documento adjunto siguiendo tus instrucciones. Responde sólo con el resumen en Markdown.",
    )
}

/// Instrucciones del resumen (las predeterminadas de IureTranscribe).
fn summary_prompt() -> &'static str {
    crate::lang::pick(
        "You are an assistant that summarizes audio transcriptions. Respond in Markdown, clearly and concisely, in the same language as the transcription. Do not make up information that is not in the transcription.",
        "Eres un asistente que resume transcripciones de audio. Responde en Markdown, de forma clara y concisa, en el mismo idioma que la transcripción. No inventes información que no esté en la transcripción.",
    )
}

// ---------------------------------------------------------------------------------------------
// Base de conocimiento de tickets (P.17)

/// Cuántas soluciones parecidas se piden.
pub const KB_LIMIT: u32 = 5;

/// Cómo se resolvió antes un ticket parecido.
#[derive(Clone, Debug, PartialEq)]
pub struct KbCard {
    /// Id del ticket resuelto (para registrar el uso).
    pub source_id: String,
    pub number: String,
    pub title: String,
    /// 0–1.
    pub similarity: f32,
    /// Solo comentarios públicos de agentes (la instancia nunca manda notas internas).
    pub solution: String,
    pub resolved_by: Option<String>,
    pub use_count: u32,
}

/// Respuesta predefinida de la mesa de ayuda.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyTemplate {
    pub id: String,
    pub title: String,
    pub content: String,
}

/// Respuestas que la base de conocimiento propone para un correo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KbAnswers {
    /// Ticket al que se comparó (el vinculado o el abierto del remitente); sin él, se comparó
    /// el texto del correo.
    pub ticket: Option<String>,
    pub suggestions: Vec<KbCard>,
    pub templates: Vec<ReplyTemplate>,
    /// La instancia tiene apagadas las soluciones sugeridas.
    pub disabled: bool,
}

impl KbAnswers {
    pub fn is_empty(&self) -> bool {
        self.suggestions.is_empty() && self.templates.is_empty()
    }
}

/// Lo que se recorta de lo que manda la instancia (hostil: tamaños acotados).
const KB_TEXT: usize = 4_000;

fn kb_from(r: pim::TicketSuggestions, ticket: Option<String>) -> KbAnswers {
    KbAnswers {
        ticket,
        disabled: r.disabled,
        templates: Vec::new(),
        suggestions: r
            .items
            .into_iter()
            .filter(|t| !t.solution.trim().is_empty())
            .take(KB_LIMIT as usize)
            .map(|t| KbCard {
                source_id: clip(&t.ticket_id, 80),
                number: clip(&t.ticket_number, 40),
                title: clip(&t.title, 200),
                similarity: (t.similarity.clamp(0.0, 1.0)) as f32,
                solution: clip(&t.solution, KB_TEXT),
                resolved_by: t.resolved_by.map(|w| clip(&w, 120)).filter(|w| !w.is_empty()),
                use_count: t.use_count,
            })
            .collect(),
    }
}

/// Soluciones de tickets parecidos y respuestas predefinidas para contestar un correo. Con
/// `ticket`, la instancia compara ese ticket; sin él, el asunto y el texto del correo. Quien no es
/// agente (403) o una instancia sin el módulo de tickets deja la sección vacía, no es un error.
pub async fn kb_answers(sess: &Session, d: &EmailDigest, ticket: Option<&str>) -> Result<KbAnswers, IureError> {
    let suggest = async {
        match ticket {
            Some(t) => soft(pim::ticket_suggestions(sess, t, KB_LIMIT)).await,
            None => soft(pim::ticket_kb_suggest(sess, &d.subject, &d.text, KB_LIMIT)).await,
        }
    };
    let (found, templates) = tokio::join!(suggest, soft(pim::ticket_response_templates(sess)));
    let mut out = kb_from(found?.unwrap_or_default(), ticket.map(str::to_string));
    out.templates = templates?
        .unwrap_or_default()
        .into_iter()
        .take(30)
        .map(|t| ReplyTemplate { id: clip(&t.id, 80), title: clip(&t.title, 160), content: clip(&t.content, KB_TEXT) })
        .collect();
    Ok(out)
}

/// Registra en la instancia que se usó una solución en `ticket` (estadísticas de la mesa).
pub async fn kb_used(sess: &Session, ticket: &str, source: &str) -> Result<(), IureError> {
    call(pim::ticket_suggestion_used(sess, ticket, source)).await
}

// ---------------------------------------------------------------------------------------------
// Buzón de ejemplo

/// Respuestas sin red para el buzón de ejemplo y las capturas (deterministas).
pub mod sample {
    use super::*;

    /// Organizaciones del buzón de ejemplo con oportunidad abierta.
    const DEALS: &[(&str, &str, f64)] = &[
        ("Acme Corp.", "Propuesta", 120_000.0),
        ("Northwind Ltd.", "Negociación", 48_500.0),
        ("Constructora Altamira", "Calificado", 310_000.0),
    ];

    fn hash(s: &str) -> u64 {
        s.bytes().fold(1469598103934665603u64, |h, b| (h ^ u64::from(b)).wrapping_mul(1099511628211))
    }

    /// Respuestas de ejemplo de la base de conocimiento.
    pub fn kb(_: &EmailDigest) -> KbAnswers {
        KbAnswers {
            ticket: None,
            disabled: false,
            suggestions: vec![
                KbCard {
                    source_id: "t-ej-1".into(),
                    number: "TK-1042".into(),
                    title: "No puedo entrar al portal".into(),
                    similarity: 0.82,
                    solution: "Gracias por escribirnos. Ya restablecimos su acceso: entre a portal.ejemplo.mx, \
                               elija «Olvidé mi contraseña» y siga el enlace que le llegará en unos minutos.\n\n\
                               Si el enlace no llega, revise la carpeta de correo no deseado."
                        .into(),
                    resolved_by: Some("Ana Torres".into()),
                    use_count: 7,
                },
                KbCard {
                    source_id: "t-ej-2".into(),
                    number: "TK-0981".into(),
                    title: "Factura con datos fiscales incorrectos".into(),
                    similarity: 0.41,
                    solution: "Corregimos sus datos fiscales y le enviamos la factura nueva; la anterior quedó cancelada."
                        .into(),
                    resolved_by: Some("Luis Méndez".into()),
                    use_count: 2,
                },
            ],
            templates: vec![
                ReplyTemplate {
                    id: "r1".into(),
                    title: "Acuse de recibo".into(),
                    content: "Recibimos su solicitud y ya la estamos atendiendo. Le escribiremos en cuanto tengamos novedades."
                        .into(),
                },
                ReplyTemplate {
                    id: "r2".into(),
                    title: "Pedir más datos".into(),
                    content: "Para ayudarle mejor, ¿podría enviarnos una captura de pantalla del error y la hora aproximada en que ocurrió?"
                        .into(),
                },
            ],
        }
    }

    /// Contexto de ejemplo para un correo.
    pub fn context(q: &ContextQuery) -> IureContext {
        let mut ctx = IureContext::default();
        if q.email.is_empty() {
            return ctx;
        }
        let h = hash(&q.email.to_lowercase());
        let deal = q.org.as_deref().and_then(|o| DEALS.iter().find(|(n, _, _)| *n == o));
        let known = deal.is_some() || !q.case_refs.is_empty() || h.is_multiple_of(3);
        if known {
            let subtitle = match &q.org {
                Some(o) if !o.is_empty() => format!("Directora jurídica · {o}"),
                _ => "Cliente".to_string(),
            };
            ctx.people.push(PersonCard {
                kind: if deal.is_some() { PersonKind::Lead } else { PersonKind::Client },
                id: format!("p-{}", h % 1000),
                name: q.name.clone(),
                subtitle,
                email: q.email.clone(),
                phone: Some(format!("+52 55 5{:03} {:04}", h % 1000, (h / 1000) % 10_000)),
            });
        }
        if let Some((org, stage, amount)) = deal {
            ctx.deals.push(DealCard {
                kind: TargetKind::Opportunity,
                id: format!("o-{}", hash(org) % 1000),
                name: format!("{org} — servicios 2027"),
                organization: Some((*org).to_string()),
                stage: Some((*stage).to_string()),
                status: Some("open".into()),
                amount: Some(*amount),
            });
            ctx.activities.push(ActivityCard {
                kind: "call".into(),
                subject: "Llamada de seguimiento de la propuesta".into(),
                when: Some("2026-10-19T16:00:00Z".into()),
            });
            ctx.activities.push(ActivityCard {
                kind: "email".into(),
                subject: "Envío de la propuesta económica".into(),
                when: Some("2026-10-14T10:30:00Z".into()),
            });
        }
        for r in q.case_refs.iter().take(3) {
            ctx.cases.push(CaseCard {
                id: format!("c-{r}"),
                title: format!("{r} · Arrendamiento local comercial"),
                subtitle: q.org.clone().or_else(|| Some(q.name.clone())),
            });
        }
        if h % 4 == 1 || (deal.is_none() && known && q.case_refs.is_empty()) {
            ctx.tickets.push(TicketCard {
                id: format!("t-{}", h % 1000),
                number: format!("TK-{}", 1000 + h % 900),
                title: "Acceso al portal de clientes".into(),
                status: if h.is_multiple_of(2) { "open".into() } else { "waiting".into() },
                priority: "medium".into(),
            });
        }
        ctx
    }

    /// Destinos de ejemplo para «Vincular a…».
    pub fn targets(q: &str) -> Vec<LinkTarget> {
        let q = q.trim().to_lowercase();
        if q.chars().count() < 2 {
            return Vec::new();
        }
        let all = [
            (TargetKind::Case, "c-241/2026", "241/2026 · Arrendamiento local comercial", "Constructora Altamira"),
            (TargetKind::Case, "c-1452/2026", "1452/2026 · Juicio ejecutivo mercantil", "Northwind Ltd."),
            (TargetKind::Client, "cl-7", "Constructora Altamira S.A. de C.V.", "contacto@altamira.example.mx"),
            (TargetKind::Opportunity, "o-1", "Acme Corp. — servicios 2027", "Acme Corp. · Propuesta"),
            (TargetKind::Lead, "l-3", "Carmen Brown", "Northwind Ltd."),
            (TargetKind::Ticket, "t-12", "TK-1012 · Acceso al portal de clientes", "carmen.brown@example.net"),
        ];
        all.iter()
            .filter(|(_, _, l, d)| l.to_lowercase().contains(&q) || d.to_lowercase().contains(&q))
            .map(|(k, id, l, d)| LinkTarget {
                kind: *k,
                id: (*id).into(),
                label: (*l).into(),
                detail: Some((*d).into()),
                instance: None,
            })
            .collect()
    }

    /// F9: lo que solo existe en la segunda instancia de ejemplo (capturas y pruebas): un
    /// proyecto que la principal no tiene.
    pub fn targets_second(q: &str) -> Vec<LinkTarget> {
        let q = q.trim().to_lowercase();
        let (label, detail) = ("77/2026 · Venta de Iurefficient", "Despacho Ruiz y Asociados");
        if q.chars().count() < 2 || !(label.to_lowercase().contains(&q) || detail.to_lowercase().contains(&q)) {
            return Vec::new();
        }
        vec![LinkTarget {
            kind: TargetKind::Case,
            id: "c-77/2026".into(),
            label: label.into(),
            detail: Some(detail.into()),
            instance: None,
        }]
    }

    /// Avisos de ejemplo.
    pub fn feed() -> Feed {
        let items = vec![
            FeedItem {
                mention: true,
                id: "m1".into(),
                title: "Pablo Ruiz te mencionó".into(),
                message: Some("«@Laura ¿revisas el escrito del caso 241/2026?»".into()),
                link: None,
                read: false,
                created_at: Some("2026-10-21T10:05:00Z".into()),
                instance: None,
            },
            FeedItem {
                mention: false,
                id: "n1".into(),
                title: "Nuevo plazo: contestación de demanda".into(),
                message: Some("Caso 1452/2026 · vence el 28 de octubre".into()),
                link: Some("/cases/1452".into()),
                read: false,
                created_at: Some("2026-10-21T09:12:00Z".into()),
                instance: None,
            },
            FeedItem {
                mention: false,
                id: "n2".into(),
                title: "Ticket TK-1012 en espera".into(),
                message: Some("El solicitante respondió".into()),
                link: None,
                read: true,
                created_at: Some("2026-10-20T17:40:00Z".into()),
                instance: None,
            },
        ];
        let unread = items.iter().filter(|i| !i.read).count() as u64;
        Feed { items, unread }
    }

    /// Agenda de ejemplo alrededor de `now`.
    pub fn agenda(now: DateTime<Utc>) -> Agenda {
        let day = |d: i64, h: u32| {
            let date = now.date_naive() + chrono::Duration::days(d);
            date.and_hms_opt(h, 0, 0).map(|t| t.and_utc().to_rfc3339()).unwrap_or_default()
        };
        let ev = |id: &str, title: &str, d: i64, h: u32, kind: &str| pim::CalendarEvent {
            id: id.into(),
            title: title.into(),
            start: day(d, h),
            end: day(d, h + 1),
            event_type: kind.into(),
            location: Some("Iurefficient".into()),
            case_title: Some("Arrendamiento Altamira".into()),
            ..Default::default()
        };
        let due = |d: i64| (now.date_naive() + chrono::Duration::days(d)).format("%Y-%m-%d").to_string();
        Agenda {
            events: vec![
                pim::CalendarEvent {
                    meeting_url: Some("https://teams.microsoft.com/l/meetup-join/19%3ameeting_demo241".into()),
                    location: Some("Videollamada".into()),
                    ..ev("ie-3", "Videollamada con Constructora Altamira", 0, 16, "meeting")
                },
                ev("ie-1", "Audiencia de pruebas (Iurefficient)", 1, 15, "court"),
                ev("ie-2", "Reunión con Altamira (Iurefficient)", 2, 17, "meeting"),
            ],
            tasks: vec![
                pim::Task {
                    id: "it-1".into(),
                    title: "Revisar escrito de contestación".into(),
                    status: "pending".into(),
                    due_date: Some(due(2)),
                    case_id: Some("c-1452/2026".into()),
                    case_title: Some("Amparo Ruiz Mendoza".into()),
                    ..Default::default()
                },
                pim::Task {
                    id: "it-3".into(),
                    title: "Presentar ofrecimiento de pruebas".into(),
                    status: "pending".into(),
                    priority: Some("high".into()),
                    due_date: Some(due(0)),
                    case_id: Some("c-241/2026".into()),
                    case_title: Some("Arrendamiento Altamira".into()),
                    ..Default::default()
                },
                pim::Task {
                    id: "it-4".into(),
                    title: "Llamar a la contraparte".into(),
                    status: "pending".into(),
                    due_date: Some(due(-1)),
                    case_id: Some("c-1452/2026".into()),
                    case_title: Some("Amparo Ruiz Mendoza".into()),
                    ..Default::default()
                },
                pim::Task {
                    id: "it-2".into(),
                    title: "Enviar cotización a Acme".into(),
                    status: "in_progress".into(),
                    due_date: Some(due(5)),
                    ..Default::default()
                },
            ],
        }
    }

    /// Minuta de ejemplo (sin red).
    pub fn minutes(title: &str, attendees: &[String]) -> MinutesDoc {
        let who = if attendees.is_empty() { "—".to_string() } else { attendees.join(", ") };
        MinutesDoc {
            blueprint: "Minuta de reunión".into(),
            content: Some(format!(
                "# Minuta · {title}\n\n**Asistentes:** {who}\n\n## Acuerdos\n\n- Revisar la cláusula 4 del contrato.\n\n## Compromisos\n\n- [ ] Enviar la propuesta revisada.\n"
            )),
            link: Some("https://demo.iurefficient.com/documents/d-minuta".into()),
            file_name: "minuta.md".into(),
            document_id: Some("d-minuta".into()),
        }
    }

    /// Resumen de ejemplo (sin red).
    pub fn summary(title: &str) -> MinutesDoc {
        MinutesDoc {
            content: Some(format!("Resumen de {title}: se acordó revisar la cláusula 4 y enviar la propuesta.\n")),
            ..Default::default()
        }
    }

    /// Compromisos de ejemplo de una minuta (sin proyecto: hay que elegirlo).
    pub fn commitments() -> (Vec<api::Commitment>, Option<String>) {
        let c = |title: &str, who: Option<&str>, due: Option<&str>| api::Commitment {
            title: title.into(),
            description: None,
            assignee_name: who.map(str::to_string),
            assigned_to_id: None,
            due_date: due.map(str::to_string),
            due_hint: None,
        };
        (
            vec![
                c("Enviar la propuesta revisada", Some("Ana"), Some("2026-10-24")),
                c("Revisar la cláusula 4 del contrato", Some("Luis"), None),
            ],
            None,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// F9.5: el id remoto lleva la instancia; los de antes, sin ella, se siguen leyendo.
    #[test]
    fn remote_ids_carry_their_instance() {
        let r = remote_id("2.ds.iurefficient.com", "t-9");
        assert_eq!(r, "iure:2.ds.iurefficient.com|t-9");
        assert_eq!(parse_remote_id(&r), Some((Some("2.ds.iurefficient.com"), "t-9")));
        assert_eq!(parse_remote_id("iure:t-9"), Some((None, "t-9")));
        assert_eq!(parse_remote_id("iure:127.0.0.1:8099|x"), Some((Some("127.0.0.1:8099"), "x")));
        assert_eq!(parse_remote_id("iure:h|  "), None);
        assert_eq!(parse_remote_id("caldav:/x"), None);
        assert_eq!(parse_remote_id("iure:|x"), Some((None, "x")));
        assert!(is_calendar_path(&calendar_path("127.0.0.1:8099")));
        assert_eq!(path_instance(&tasks_path("127.0.0.1:8099")), Some("127.0.0.1:8099"));
        assert_eq!(path_instance(LEGACY_TASKS_PATH), None);
        assert!(is_tasks_path(LEGACY_TASKS_PATH) && !is_tasks_path("iurefficient: x :tasks"));
    }

    fn bp(name: &str, genre: &str, suggested: bool) -> api::BlueprintOption {
        api::BlueprintOption {
            id: name.into(),
            name: name.into(),
            description: String::new(),
            genre: genre.into(),
            section_count: 0,
            has_design: false,
            suggested,
        }
    }

    /// La minuta se redacta con el formato de minuta (sugerido primero), como en IureTranscribe.
    #[test]
    fn picks_the_minutes_blueprint() {
        let v = vec![bp("Resumen", "summary", true), bp("Acta de junta", "acta", false), bp("Minuta", "minutes", true)];
        assert_eq!(pick_minutes_blueprint(&v).map(|b| b.id.as_str()), Some("Minuta"));
        let v = vec![bp("Resumen", "summary", true), bp("Acta de junta", "otro", false)];
        assert_eq!(pick_minutes_blueprint(&v).map(|b| b.id.as_str()), Some("Acta de junta"));
        let v = vec![bp("Escrito", "x", false), bp("Resumen", "summary", true)];
        assert_eq!(pick_minutes_blueprint(&v).map(|b| b.id.as_str()), Some("Resumen"));
        assert!(pick_minutes_blueprint(&[bp("Escrito", "x", false)]).is_none());
    }

    /// El id del documento sale de una nota (hostil): solo ids que caben en una ruta.
    #[test]
    fn commitments_link_only_takes_safe_ids() {
        assert_eq!(commitments_doc("iuredesk://iure-commitments/d-12_ab").as_deref(), Some("d-12_ab"));
        assert_eq!(commitments_doc("iuredesk://iure-commitments/d-12/").as_deref(), Some("d-12"));
        assert_eq!(commitments_doc("iuredesk://iure-commitments/../../api/x"), None);
        assert_eq!(commitments_doc("iuredesk://iure-commitments/a?b=1"), None);
        assert_eq!(commitments_doc("iuredesk://iure-commitments/"), None);
        assert_eq!(commitments_doc(&format!("{COMMITMENTS_LINK}{}", "a".repeat(81))), None);
        assert_eq!(commitments_doc("https://x/d-1"), None);
        let note =
            "**Grabación:** `/a.wav`\n\n[Abrir](https://x) · [Convertir](iuredesk://iure-commitments/d-9)\n\n# Minuta";
        assert_eq!(commitments_doc_in(note).as_deref(), Some("d-9"));
        assert_eq!(commitments_doc_in("sin enlace"), None);
        // F9: el enlace dice de qué instancia es la minuta; una instancia rara lo invalida.
        let l = commitments_link("d-9", Some("b.example.mx:8443"));
        assert_eq!(l, "iuredesk://iure-commitments/d-9?instance=b.example.mx:8443");
        assert_eq!(commitments_ref(&l), Some(("d-9".into(), Some("b.example.mx:8443".into()))));
        assert_eq!(commitments_ref("iuredesk://iure-commitments/d-9"), Some(("d-9".into(), None)));
        assert_eq!(commitments_ref("iuredesk://iure-commitments/d-9?instance=a/b"), None);
        assert_eq!(commitments_ref("iuredesk://iure-commitments/d-9?otra=1"), None);
        assert_eq!(commitments_link("d-9", Some("a b")), "iuredesk://iure-commitments/d-9");
        let note = format!("[Convertir]({l})\n\n# Minuta");
        assert_eq!(commitments_ref_in(&note), Some(("d-9".into(), Some("b.example.mx:8443".into()))));
    }

    /// Solo enlaces propios de la instancia o `https://`.
    #[test]
    fn minutes_link_is_absolute_and_safe() {
        let base = "https://acme.iurefficient.com/";
        assert_eq!(absolute_link(base, "/documents/7").as_deref(), Some("https://acme.iurefficient.com/documents/7"));
        assert_eq!(absolute_link(base, "https://x.mx/d").as_deref(), Some("https://x.mx/d"));
        assert_eq!(absolute_link(base, "//evil.com/x"), None);
        assert_eq!(absolute_link(base, "javascript:alert(1)"), None);
        assert_eq!(absolute_link(base, "file:///etc/passwd"), None);
    }

    #[test]
    fn free_mail_is_not_an_organization() {
        let q = |e: &str| ContextQuery { email: e.into(), ..Default::default() };
        assert_eq!(q("ana@gmail.com").org_domain(), None);
        assert_eq!(q("ana@Altamira.example.MX").org_domain().as_deref(), Some("altamira.example.mx"));
        assert_eq!(q("sin-arroba").org_domain(), None);
        assert_eq!(q("x@localhost").org_domain(), None);
    }

    #[test]
    fn digest_text_is_bounded_and_named() {
        let e = EmailDigest {
            message_id: "abc@x".into(),
            from: "Ana <ana@x.mx>".into(),
            to: "yo@x.mx".into(),
            date: DateTime::<Utc>::default(),
            subject: "Re: Contrato/arrendamiento: v2?".into(),
            text: "a".repeat(MAX_EMAIL_TEXT * 2),
        };
        assert!(e.as_text().chars().count() < MAX_EMAIL_TEXT + 400);
        assert!(e.as_text().contains("Message-ID: <abc@x>"));
        let n = e.file_name();
        assert!(n.ends_with(".txt") && !n.contains('/') && !n.contains(':'), "{n}");
    }

    #[test]
    fn clip_counts_chars() {
        assert_eq!(clip("  ñandú  ", 10), "ñandú");
        assert_eq!(clip("ñandú", 3), "ña…");
        assert_eq!(clip("", 0), "");
    }

    #[test]
    fn errors_are_classified() {
        let terms: anyhow::Error = ApiError::new(403, Some("terms_acceptance_required"), "x").into();
        assert_eq!(classify(&terms), IureError::Terms);
        let expired: anyhow::Error = ApiError::new(401, None, "x").into();
        assert_eq!(classify(&expired), IureError::Expired);
        let other: anyhow::Error = ApiError::new(404, Some("no_plugin"), "x").into();
        assert!(matches!(classify(&other), IureError::Server(_)));
    }

    #[test]
    fn sample_is_deterministic_and_bounded() {
        let q = ContextQuery {
            email: "carmen.brown@example.net".into(),
            name: "Carmen Brown".into(),
            org: Some("Acme Corp.".into()),
            subject: "caso 241/2026".into(),
            case_refs: vec!["241/2026".into()],
        };
        let a = sample::context(&q);
        assert_eq!(a, sample::context(&q));
        assert!(!a.people.is_empty() && !a.deals.is_empty() && !a.cases.is_empty());
        assert!(sample::targets("x").is_empty());
        assert!(!sample::targets("altamira").is_empty());
        assert!(sample::feed().unread >= 1);
    }
}
