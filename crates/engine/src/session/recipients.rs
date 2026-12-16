//! Sugerencias de destinatarios ordenadas por uso (UX-39), como hace Gmail: al escribir en Para,
//! CC o CCO salen primero las personas a las que más (y más recientemente) se les escribe.
//!
//! De dónde salen los candidatos:
//! - los **contactos** guardados (siempre aparecen, tengan uso o no);
//! - el **índice de personas** del almacén (`Store::people_usage`): destinatarios de lo enviado y
//!   remitentes y destinatarios de lo recibido;
//! - la **libreta global** de la organización, cuando ya respondió (F8.4).
//!
//! El orden lo decide el uso: pesa mucho más haberle escrito (To/Cc/Bcc de lo enviado) que haber
//! recibido algo suyo, y eso más que haber coincidido como destinatarios; todo se atenúa con el
//! tiempo (vida media de 90 días, sin llegar a cero). Antes del uso van dos cosas: primero los
//! contactos y las personas a las que **ya se les escribió** (lo solo recibido está lleno de
//! tiendas y avisos), y luego la forma de coincidir: lo que **empieza** una palabra del nombre o
//! de la dirección va antes que lo que solo la contiene.
//!
//! Decisiones por omisión (dueño, 2026-12-11: «propón y sigue»):
//! - Se sugieren también direcciones a las que el usuario nunca escribió (alguien que le escribe
//!   o iba en copia), pero siempre después de las que sí usó.
//! - Las direcciones de máquina (`noreply`, avisos, boletines, cuentas de rol) no se sugieren,
//!   salvo que el usuario les haya escrito o las tenga como contacto.
//! - Las direcciones propias solo se sugieren por lo que uno se envía a sí mismo (aparecer como
//!   destinatario de todo lo recibido no cuenta).
//!
//! El índice se lee en segundo plano y queda en memoria; la interfaz nunca espera al disco. Se
//! vuelve a leer al escribir si pasó un rato o si se acaba de enviar algo, y al llegar sube
//! [`Session::directory_generation`] para que la lista abierta se reordene.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use iuredesk_model::Mailbox;
use iuredesk_model::MessageId;
use iuredesk_rules::category;
use iuredesk_store::PersonUse;

use crate::sender_check::{KnownPerson, KnownSenders, SenderRisk};

use super::{EngineJob, JobOutput, Session};

/// Tiempo tras el cual el índice en memoria se vuelve a leer (al escribir un destinatario).
const RELOAD_AFTER: Duration = Duration::from_secs(30);
/// Contactos que se piden a la libreta para ordenar.
const MAX_CONTACTS: usize = 500;
/// Contactos y nombres del directorio que se ordenan por tecla, como máximo.
const MAX_CANDIDATES: usize = 2_000;
/// Vida media del peso de un uso.
const HALF_LIFE_DAYS: f64 = 90.0;
/// Peso que conserva un uso por viejo que sea.
const FLOOR: f64 = 0.25;

/// Subdominios de envío automático que [`category::machine_sender`] no mira (vistos en una
/// cuenta real: `subscribed@noreply.github.com`, `info@eml.…`, `informacion@aviso.…`).
const MACHINE_LABELS: [&str; 14] = [
    "notificaciones",
    "notifications",
    "noreply",
    "no-reply",
    "donotreply",
    "reply",
    "eml",
    "aviso",
    "avisos",
    "mkt",
    "marketing",
    "bounce",
    "bounces",
    "correo",
];

/// ¿La dirección es de una máquina? La regla de las categorías más los subdominios de arriba.
fn machine(addr: &str) -> bool {
    if category::machine_sender(addr) {
        return true;
    }
    let (local, domain) = addr.rsplit_once('@').unwrap_or((addr, ""));
    // `do_not_reply@…`: con guiones bajos se le escapa a la regla de las categorías.
    if local.contains("not_reply") || local.contains("no_reply") {
        return true;
    }
    let labels: Vec<&str> = domain.split('.').take(16).collect();
    // Las dos últimas etiquetas son el dominio en sí (`github.com`), no un subdominio.
    labels.iter().take(labels.len().saturating_sub(2)).any(|l| MACHINE_LABELS.contains(l))
}

/// Una persona del índice, lista para buscar.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Entry {
    usage: PersonUse,
    name_lower: String,
    /// Dirección de máquina (no se sugiere si nunca se le escribió).
    machine: bool,
}

/// El índice de personas en memoria.
#[derive(Debug, Default, PartialEq)]
pub struct RecipientIndex {
    entries: Vec<Entry>,
    by_addr: HashMap<String, usize>,
    /// Lo mismo, preparado para reconocer remitentes que imitan a otro (PLAN.md §9).
    senders: KnownSenders,
}

impl RecipientIndex {
    /// Prepara lo leído del almacén (en segundo plano: clasifica cada dirección).
    #[cfg(test)]
    pub(crate) fn build(people: Vec<PersonUse>) -> Self {
        Self::build_with_own(people, &[])
    }

    /// Como [`RecipientIndex::build`], sabiendo cuáles direcciones son del usuario.
    pub(crate) fn build_with_own(people: Vec<PersonUse>, own: &[String]) -> Self {
        let senders = KnownSenders::build(
            people.iter().map(|u| KnownPerson {
                addr: u.addr.clone(),
                name: u.name.clone(),
                sent: u.sent,
                received_from: u.received_from,
            }),
            own,
        );
        let mut out = Self { senders, ..Default::default() };
        for usage in people {
            let i = out.entries.len();
            out.by_addr.insert(usage.addr.clone(), i);
            out.entries.push(Entry { name_lower: usage.name.to_lowercase(), machine: machine(&usage.addr), usage });
        }
        out
    }

    fn get(&self, addr_lower: &str) -> Option<&Entry> {
        self.by_addr.get(addr_lower).and_then(|i| self.entries.get(*i))
    }

    /// Personas indexadas.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// ¿Sin personas?
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Estado del índice en la sesión.
#[derive(Debug, Default)]
pub(crate) struct Recipients {
    index: Arc<RecipientIndex>,
    loaded: Option<Instant>,
    pending: bool,
    /// Algo cambió (se envió un mensaje): se relee en la siguiente tecla.
    pub(crate) stale: bool,
    /// Último remitente revisado: mensaje, índice con que se revisó y resultado.
    sender_cache: Option<(MessageId, usize, Option<SenderRisk>)>,
}

/// Peso de un uso según su antigüedad: 1 hoy, la mitad (hacia [`FLOOR`]) cada 90 días.
fn recency(now: i64, when: i64) -> f64 {
    // Una fecha futura (reloj mal puesto, cabecera hostil) cuenta como hoy.
    let age_days = now.saturating_sub(when).max(0) as f64 / 86_400.0;
    FLOOR + (1.0 - FLOOR) * 0.5_f64.powf(age_days / HALF_LIFE_DAYS)
}

/// Puntos de uso de una persona. `own`: es una dirección del usuario (lo recibido no cuenta).
fn score(u: &PersonUse, own: bool, now: i64) -> f64 {
    let sent = 3.0 * (8.0 * f64::from(u.sent)).ln_1p() * recency(now, u.sent_last);
    if own {
        return sent;
    }
    let received = (2.0 * f64::from(u.received_from) + f64::from(u.received_with)).ln_1p();
    sent + received * recency(now, u.received_last)
}

/// ¿`needle` empieza una palabra de `text`? (los dos en minúsculas)
fn starts_word(text: &str, needle: &str) -> bool {
    text.match_indices(needle)
        .take(64)
        .any(|(i, _)| text.get(..i).and_then(|before| before.chars().next_back()).is_none_or(|c| !c.is_alphanumeric()))
}

struct Candidate {
    mailbox: Mailbox,
    contact: bool,
    /// Contacto, nombre del directorio o alguien a quien ya se le escribió: va antes que quien
    /// solo aparece en lo recibido (ahí abundan tiendas y avisos que ninguna regla delata).
    known: bool,
    prefix: bool,
    score: f64,
}

/// Ordena las sugerencias para `needle` (en minúsculas, no vacío). Función pura.
pub(crate) fn rank(
    needle: &str,
    contacts: Vec<Mailbox>,
    directory: Vec<Mailbox>,
    index: &RecipientIndex,
    own: &[String],
    now: i64,
    limit: usize,
) -> Vec<Mailbox> {
    let is_own = |addr: &str| own.iter().any(|o| o.trim().eq_ignore_ascii_case(addr));
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<Candidate> = Vec::new();
    let add = |seen: &mut HashMap<String, usize>, out: &mut Vec<Candidate>, mailbox: Mailbox, contact: bool| {
        let key = mailbox.addr.trim().to_lowercase();
        if key.is_empty() || seen.contains_key(&key) || out.len() >= MAX_CANDIDATES {
            return;
        }
        let name = mailbox.name.as_deref().unwrap_or("").to_lowercase();
        let prefix = starts_word(&name, needle) || starts_word(&key, needle);
        let score = index.get(&key).map_or(0.0, |e| score(&e.usage, is_own(&key), now));
        let known = contact || index.get(&key).is_none_or(|e| e.usage.sent > 0);
        seen.insert(key, out.len());
        out.push(Candidate { mailbox, contact, known, prefix, score });
    };
    for m in contacts {
        add(&mut seen, &mut out, m, true);
    }
    // Del índice solo pueden llegar a la lista sus `limit` mejores: se eligen antes de armar
    // candidatos, para que el tope no deje fuera a nadie por su lugar en el almacén (con una
    // sola letra coinciden miles).
    let mut best: Vec<(bool, bool, f64, &Entry)> = Vec::new();
    for e in &index.entries {
        let u = &e.usage;
        if !(u.addr.contains(needle) || e.name_lower.contains(needle)) || seen.contains_key(u.addr.as_str()) {
            continue;
        }
        let mine = is_own(&u.addr);
        // Nunca se le escribió: fuera las máquinas y las direcciones propias.
        if u.sent == 0 && (e.machine || mine) {
            continue;
        }
        let prefix = starts_word(&e.name_lower, needle) || starts_word(&u.addr, needle);
        best.push((u.sent > 0, prefix, score(u, mine, now), e));
    }
    best.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| b.2.total_cmp(&a.2))
            .then_with(|| a.3.name_lower.cmp(&b.3.name_lower))
            .then_with(|| a.3.usage.addr.cmp(&b.3.usage.addr))
    });
    for (known, prefix, score, e) in best.into_iter().take(limit) {
        let u = &e.usage;
        let mailbox = if u.name.is_empty() {
            Mailbox::addr(u.addr.clone())
        } else {
            Mailbox::new(u.name.clone(), u.addr.clone())
        };
        seen.insert(u.addr.clone(), out.len());
        out.push(Candidate { mailbox, contact: false, known, prefix, score });
    }
    for m in directory {
        add(&mut seen, &mut out, m, false);
    }
    out.sort_by(|a, b| {
        b.known
            .cmp(&a.known)
            .then_with(|| b.prefix.cmp(&a.prefix))
            .then_with(|| b.score.total_cmp(&a.score))
            .then_with(|| b.contact.cmp(&a.contact))
            .then_with(|| a.mailbox.display().to_lowercase().cmp(&b.mailbox.display().to_lowercase()))
            .then_with(|| a.mailbox.addr.cmp(&b.mailbox.addr))
    });
    out.truncate(limit);
    out.into_iter().map(|c| c.mailbox).collect()
}

impl Session {
    /// Prepara las sugerencias para lo que se escribe en un campo de destinatarios: pregunta a la
    /// libreta global (F8.4) y pone al día el índice de personas, todo en segundo plano. Cuando
    /// algo llega sube [`Session::directory_generation`].
    pub fn suggest_prepare(&mut self, text: &str) {
        self.directory_lookup(text);
        self.refresh_recipients();
    }

    /// Lee el índice de personas del almacén en segundo plano si falta o ya es viejo.
    pub(crate) fn refresh_recipients(&mut self) {
        let r = &self.recipients;
        let fresh = r.loaded.is_some_and(|t| t.elapsed() < RELOAD_AFTER) && !r.stale;
        if r.pending || fresh {
            return;
        }
        self.recipients.pending = true;
        self.recipients.stale = false;
        let store = Arc::clone(&self.store);
        let own = self.my_addresses();
        self.bg.spawn_blocking(move || {
            // Si el almacén falla, se sugiere sin uso (contactos y directorio).
            let index = RecipientIndex::build_with_own(store.people_usage().unwrap_or_default(), &own);
            JobOutput::Engine(EngineJob::Recipients(Arc::new(index)))
        });
    }

    /// PLAN.md §9: aviso si el remitente de este mensaje imita a alguien con quien el usuario ya
    /// se escribe. Lee el índice en memoria (lo pide en segundo plano la primera vez; mientras
    /// llega, no avisa) y recuerda la respuesta del último mensaje mirado.
    pub fn sender_warning(&mut self, id: MessageId, from: &Mailbox) -> Option<SenderRisk> {
        self.refresh_recipients();
        let index = Arc::clone(&self.recipients.index);
        let generation = Arc::as_ptr(&index) as usize;
        if let Some((cid, cgen, risk)) = &self.recipients.sender_cache
            && *cid == id
            && *cgen == generation
        {
            return risk.clone();
        }
        let risk = index.senders.check(from);
        self.recipients.sender_cache = Some((id, generation, risk.clone()));
        risk
    }

    /// Uso de esta dirección (en minúsculas) según el índice en memoria.
    pub(crate) fn recipients_usage(&self, addr_lower: &str) -> Option<PersonUse> {
        self.recipients.index.get(addr_lower).map(|e| e.usage.clone())
    }

    pub(crate) fn on_recipients(&mut self, index: Arc<RecipientIndex>) {
        self.recipients.pending = false;
        self.recipients.loaded = Some(Instant::now());
        if *self.recipients.index != *index {
            self.recipients.index = index;
            self.bump_directory_generation();
        }
    }

    /// Direcciones sugeridas para lo que se está escribiendo, lo más usado primero: contactos,
    /// personas del correo y lo que ya haya dado la libreta global. Solo lee memoria y la libreta
    /// local; llama antes a [`Session::suggest_prepare`].
    pub fn suggest_addresses(&self, text: &str, limit: usize) -> Vec<Mailbox> {
        let needle = text.trim().to_lowercase();
        if needle.is_empty() || limit == 0 {
            return Vec::new();
        }
        let mut contacts: Vec<Mailbox> = Vec::new();
        for c in self.store.find_contacts(&needle, MAX_CONTACTS).unwrap_or_default() {
            let name_hit = c.full_name.to_lowercase().contains(&needle);
            for e in c.emails.iter().take(20) {
                if name_hit || e.value.to_lowercase().contains(&needle) {
                    contacts.push(if c.full_name.trim().is_empty() {
                        Mailbox::addr(e.value.clone())
                    } else {
                        Mailbox::new(c.full_name.clone(), e.value.clone())
                    });
                }
            }
        }
        let directory = self.directory_matches(&needle);
        let own = self.my_addresses();
        rank(&needle, contacts, directory, &self.recipients.index, &own, self.now().timestamp(), limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400;
    const NOW: i64 = 1_800_000_000;

    fn person(addr: &str, name: &str, sent: u32, from: u32, with: u32, days_ago: i64) -> PersonUse {
        let when = NOW - days_ago * DAY;
        PersonUse {
            addr: addr.into(),
            name: name.into(),
            sent,
            sent_last: if sent > 0 { when } else { 0 },
            received_from: from,
            received_with: with,
            received_last: if from > 0 || with > 0 { when } else { 0 },
        }
    }

    fn addrs(v: &[Mailbox]) -> Vec<&str> {
        v.iter().map(|m| m.addr.as_str()).collect()
    }

    fn run(needle: &str, contacts: Vec<Mailbox>, people: Vec<PersonUse>) -> Vec<Mailbox> {
        let index = RecipientIndex::build(people);
        rank(needle, contacts, Vec::new(), &index, &["yo@example.org".to_string()], NOW, 6)
    }

    /// Regresión (cuenta real): con «ama» salían primero Amazon Marketplace y compañía (cientos
    /// de recibidos, nunca escritos) antes que personas a las que sí se les escribe.
    #[test]
    fn someone_written_to_comes_before_a_sender_never_written_to() {
        let people = vec![
            person("ventas@amazon.example", "Amazon Marketplace", 0, 310, 0, 1),
            person("amariani@example.org", "Alejandro Mariani", 2, 5, 0, 900),
            person("pedro@example.org", "Pedro Camacho", 1, 0, 0, 900),
        ];
        assert_eq!(
            addrs(&run("ama", Vec::new(), people)),
            vec!["amariani@example.org", "pedro@example.org", "ventas@amazon.example"]
        );
    }

    /// Regresión (cuenta real): los avisos de GitHub y los boletines salían al escribir «no» o
    /// «info» porque la máquina se delata en el subdominio, no en la parte local.
    #[test]
    fn machines_given_away_by_their_subdomain_are_not_suggested() {
        let people = vec![
            person("subscribed@noreply.github.com", "Subscribed", 0, 0, 760, 1),
            person("info@eml.networksolutions.com", "Network Solutions", 0, 121, 0, 1),
            person("informacion@aviso.telmex.com", "TELMEX", 0, 94, 0, 1),
            person("info@despacho.com.mx", "Despacho", 0, 3, 0, 1),
            person("do_not_reply@smailer1.casa.example", "Casa de bolsa", 0, 34, 0, 1),
        ];
        assert_eq!(addrs(&run("no", Vec::new(), people.clone())), Vec::<&str>::new());
        assert_eq!(addrs(&run("casa", Vec::new(), people.clone())), Vec::<&str>::new());
        assert_eq!(addrs(&run("info", Vec::new(), people)), vec!["info@despacho.com.mx"]);
    }

    /// Regresión (cuenta real, 10 000 personas): con una letra coinciden miles y el tope de
    /// candidatos dejaba solo a las primeras por orden de dirección, no a las más usadas.
    #[test]
    fn the_most_used_person_survives_thousands_of_matches() {
        let mut people: Vec<PersonUse> =
            (0..5_000).map(|i| person(&format!("a{i:05}@example.org"), "Elena", 0, 1, 0, 400)).collect();
        people.push(person("zoe@example.org", "Eduardo Zeta", 50, 0, 0, 1));
        let out = run("e", Vec::new(), people);
        assert_eq!(out.len(), 6);
        assert_eq!(addrs(&out).first(), Some(&"zoe@example.org"));
    }

    #[test]
    fn people_i_write_to_come_before_people_who_write_to_me() {
        let got = run(
            "ana",
            Vec::new(),
            vec![
                person("ana.copia@example.com", "Ana Copia", 0, 0, 40, 1),
                person("ana.recibe@example.com", "Ana Recibe", 0, 40, 0, 1),
                person("ana.envio@example.com", "Ana Envío", 3, 0, 0, 1),
            ],
        );
        assert_eq!(addrs(&got), ["ana.envio@example.com", "ana.recibe@example.com", "ana.copia@example.com"]);
        assert_eq!(got.first().and_then(|m| m.name.as_deref()), Some("Ana Envío"));
    }

    #[test]
    fn frequency_and_recency_both_count() {
        // Más envíos gana a igual fecha…
        let got = run(
            "ana",
            Vec::new(),
            vec![person("ana.poco@example.com", "", 1, 0, 0, 3), person("ana.mucho@example.com", "", 30, 0, 0, 3)],
        );
        assert_eq!(addrs(&got), ["ana.mucho@example.com", "ana.poco@example.com"]);
        // …y, a igual número, lo reciente gana a lo de hace dos años.
        let got = run(
            "ana",
            Vec::new(),
            vec![person("ana.vieja@example.com", "", 5, 0, 0, 730), person("ana.nueva@example.com", "", 5, 0, 0, 2)],
        );
        assert_eq!(addrs(&got), ["ana.nueva@example.com", "ana.vieja@example.com"]);
        // Lo viejo no desaparece: sigue por delante de quien nunca recibió nada del usuario.
        assert!(
            score(&person("a@b.c", "", 5, 0, 0, 3_000), false, NOW)
                > score(&person("a@b.c", "", 0, 1, 0, 0), false, NOW)
        );
        // Fechas futuras u hostiles no rompen ni inflan el orden.
        assert!(recency(NOW, i64::MAX) <= 1.0 && recency(NOW, i64::MIN) >= FLOOR);
        assert!(score(&person("a@b.c", "", u32::MAX, u32::MAX, u32::MAX, 0), false, NOW).is_finite());
    }

    #[test]
    fn contacts_always_show_but_usage_decides_the_order() {
        let contacts = vec![
            Mailbox::new("Ana Agenda", "ana.agenda@example.com"),
            Mailbox::new("Ana Zeta", "ana.zeta@example.com"),
        ];
        // Sin uso: los contactos, por nombre (como antes de UX-39).
        assert_eq!(
            addrs(&run("ana", contacts.clone(), Vec::new())),
            ["ana.agenda@example.com", "ana.zeta@example.com"]
        );
        let people = vec![
            person("ana.zeta@example.com", "Zeta, Ana (correo)", 9, 0, 0, 1),
            person("ana.suelta@example.com", "Ana Suelta", 2, 0, 0, 1),
        ];
        let got = run("ana", contacts, people);
        assert_eq!(addrs(&got), ["ana.zeta@example.com", "ana.suelta@example.com", "ana.agenda@example.com"]);
        // El nombre de la libreta manda sobre el que traía el correo, y no hay repetidos.
        assert_eq!(got.first().and_then(|m| m.name.as_deref()), Some("Ana Zeta"));
    }

    #[test]
    fn machines_and_own_addresses_are_not_suggested_unless_written_to() {
        let people = vec![
            person("noreply@tienda.example.com", "Tienda", 0, 300, 0, 0),
            person("newsletter@example.com", "Boletín de Noelia", 0, 90, 0, 0),
            person("noelia@example.com", "Noelia Ruiz", 0, 2, 0, 5),
            // A esta dirección de rol sí se le escribió: se sugiere.
            person("no-reply@juzgado.example.com", "Juzgado", 1, 0, 0, 5),
            // Mi dirección aparece en todo lo recibido; no por eso se sugiere.
            person("yo@example.org", "Noé Yo", 0, 0, 5_000, 0),
        ];
        let got = run("no", Vec::new(), people.clone());
        assert_eq!(addrs(&got), ["no-reply@juzgado.example.com", "noelia@example.com"]);
        // Un contacto guardado aparece aunque su dirección parezca de máquina.
        let got = run("tienda", vec![Mailbox::new("Tienda", "noreply@tienda.example.com")], people);
        assert_eq!(addrs(&got), ["noreply@tienda.example.com"]);
        // Lo que me envío a mí mismo sí cuenta.
        let got = run("yo", Vec::new(), vec![person("yo@example.org", "Yo", 4, 0, 9_000, 0)]);
        assert_eq!(addrs(&got), ["yo@example.org"]);
    }

    #[test]
    fn a_word_start_beats_a_match_in_the_middle() {
        let people = vec![
            person("juan@example.com", "Juan Soto", 50, 0, 0, 0),
            person("ana@example.com", "Ana Paz", 1, 0, 0, 200),
            person("luz@anahuac.example.com", "Luz", 2, 0, 0, 100),
            person("maria.ana@example.com", "María", 3, 0, 0, 100),
        ];
        let got = run("an", Vec::new(), people);
        assert_eq!(
            addrs(&got),
            ["maria.ana@example.com", "luz@anahuac.example.com", "ana@example.com", "juan@example.com"]
        );
        assert!(starts_word("ana pérez", "pé") && starts_word("o'brien", "brien") && !starts_word("juan", "an"));
        assert!(!starts_word("", "a"));
    }

    #[test]
    fn the_list_is_bounded_and_deduplicated() {
        let people: Vec<PersonUse> =
            (0..5_000).map(|i| person(&format!("ana{i}@example.com"), "", 1, 0, 0, i)).collect();
        let index = RecipientIndex::build(people);
        let dir = vec![
            Mailbox::new("Ana Directorio", "ANA0@example.com"),
            Mailbox::new("Ana Global", "ana.global@example.com"),
        ];
        let got = rank("ana", vec![Mailbox::addr("Ana0@Example.com")], dir, &index, &[], NOW, 6);
        assert_eq!(got.len(), 6);
        assert_eq!(got.iter().filter(|m| m.addr.eq_ignore_ascii_case("ana0@example.com")).count(), 1);
        assert_eq!(
            got.first().map(|m| m.addr.as_str()),
            Some("Ana0@Example.com"),
            "el más reciente, con la forma del contacto"
        );
        assert!(rank("ana", Vec::new(), Vec::new(), &index, &[], NOW, 0).is_empty());
    }
}
