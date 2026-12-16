//! Remitentes que se hacen pasar por otros (PLAN.md §9, «detección de phishing básica»).
//!
//! La lectura ya enseña el destino real de cada enlace; aquí se mira **quién escribe**. Se compara
//! el remitente con las personas y dominios con los que el usuario ya se escribe (el índice de
//! personas de UX-39) y se avisa, sin bloquear nada, en cuatro casos:
//!
//! - [`SenderRisk::NameShowsOtherAddress`]: el nombre visible trae una dirección de otro dominio
//!   («servicio@paypal.com» <x@otro.ru>); los clientes que solo enseñan el nombre lo esconden.
//! - [`SenderRisk::LookalikeDomain`]: el dominio imita a uno conocido sin serlo: letras de otro
//!   alfabeto o cifras que parecen letras (`paypa1.com`, `pаypal.com` con «а» cirílica, `rn` por
//!   `m`), una letra de más, de menos o cambiada (`bancomer-mx.com`, `amazom.com`), o el nombre
//!   conocido con algo pegado por guion (`paypal-seguridad.com`).
//! - [`SenderRisk::KnownNameOtherAddress`]: el nombre es el de alguien a quien el usuario le
//!   escribe, pero desde otro dominio (el clásico «soy tu jefe, escríbeme a este Gmail»).
//! - [`SenderRisk::MixedScripts`]: una parte del dominio mezcla alfabetos (latino con cirílico o
//!   griego) aunque no imite a nadie conocido.
//!
//! Lo que nunca avisa: un remitente de confianza (le escribiste, o te ha escrito varias veces), las
//! direcciones propias, ni un subdominio del mismo dominio (`avisos.banco.com` y `banco.com`).
//!
//! Todo es una función pura sobre datos hostiles: tamaños acotados y sin pánicos.

use std::collections::{HashMap, HashSet};

use iuredesk_model::Mailbox;

use crate::lang::Text;

/// Mensajes recibidos de una dirección para darla por conocida aunque nunca se le escribiera
/// (avisos del banco, de la tienda de siempre).
pub const TRUSTED_AFTER_RECEIVED: u32 = 3;
/// Dominios conocidos que se comparan como mucho.
const MAX_DOMAINS: usize = 20_000;
/// Nombres conocidos que se guardan como mucho.
const MAX_NAMES: usize = 20_000;
/// Longitud máxima de una dirección o un nombre que se analiza.
const MAX_LEN: usize = 320;
/// Un nombre de dominio más corto que esto no se compara por parecido (`hp.com`, `ups.com`:
/// a una letra de distancia hay demasiados dominios legítimos).
const MIN_BASE_LOOKALIKE: usize = 5;

/// Una dirección que el usuario conoce, con cuánto la usa.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KnownPerson {
    /// Dirección (cualquier caja).
    pub addr: String,
    /// Nombre con que aparece (puede estar vacío).
    pub name: String,
    /// Mensajes que el usuario le envió.
    pub sent: u32,
    /// Mensajes que el usuario recibió de ella.
    pub received_from: u32,
}

/// Qué se ve raro en el remitente.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SenderRisk {
    /// El nombre visible trae una dirección de otro dominio.
    NameShowsOtherAddress { shown: String, real: String },
    /// El dominio imita a uno conocido.
    LookalikeDomain { real: String, resembles: String },
    /// El nombre es el de alguien conocido, pero escribe desde otro dominio.
    KnownNameOtherAddress { name: String, known: String, real: String },
    /// El dominio mezcla letras de distintos alfabetos.
    MixedScripts { real: String },
}

impl SenderRisk {
    /// El aviso en lenguaje humano.
    pub fn text(&self) -> Text {
        match self {
            Self::NameShowsOtherAddress { shown, real } => Text::new(
                format!(
                    "Careful: the sender's name shows {shown}, but the message comes from {real}. Fake messages often disguise themselves this way."
                ),
                format!(
                    "Cuidado: el nombre del remitente muestra {shown}, pero el correo viene de {real}. Así suelen disfrazarse los correos falsos."
                ),
            ),
            Self::LookalikeDomain { real, resembles } => Text::new(
                format!(
                    "Careful: {real} looks like {resembles}, which you already deal with, but it isn't the same. Check before opening links or attachments."
                ),
                format!(
                    "Cuidado: {real} se parece a {resembles}, con quien ya te escribes, pero no es el mismo. Revisa antes de abrir enlaces o adjuntos."
                ),
            ),
            Self::KnownNameOtherAddress { name, known, real } => Text::new(
                format!(
                    "Careful: {name} usually writes to you from {known}; this message comes from {real}. If they ask for money or data, confirm another way."
                ),
                format!(
                    "Cuidado: {name} normalmente te escribe desde {known}; este correo viene de {real}. Si te pide dinero o datos, confírmalo por otra vía."
                ),
            ),
            Self::MixedScripts { real } => Text::new(
                format!(
                    "Careful: the address {real} mixes letters from different alphabets; it may be imitating another one."
                ),
                format!("Cuidado: la dirección {real} mezcla letras de distintos alfabetos; puede imitar a otra."),
            ),
        }
    }
}

/// Lo que el usuario conoce, listo para comparar (se arma una vez y se reutiliza).
#[derive(Debug, Default, PartialEq)]
pub struct KnownSenders {
    /// Direcciones de confianza, en minúsculas.
    trusted: HashSet<String>,
    /// Dominios registrables de confianza (en minúsculas, Unicode).
    domains: Vec<Domain>,
    /// Nombre normalizado → direcciones a las que el usuario le escribió con ese nombre.
    names: HashMap<String, Vec<String>>,
    /// Direcciones propias, en minúsculas.
    own: HashSet<String>,
}

#[derive(Debug, PartialEq)]
struct Domain {
    /// Dominio registrable (`banco.com.mx`).
    registrable: String,
    /// Su primera etiqueta (`banco`).
    base: String,
    /// Su forma sin parecidos (ver [`skeleton`]).
    skeleton: String,
}

impl Domain {
    fn new(domain: &str) -> Option<Self> {
        let registrable = registrable(domain)?;
        let base = registrable.split('.').next().unwrap_or("").to_string();
        let skeleton = skeleton(&registrable);
        Some(Self { registrable, base, skeleton })
    }
}

impl KnownSenders {
    /// Arma lo conocido a partir del uso de cada dirección y de las direcciones propias.
    pub fn build(people: impl IntoIterator<Item = KnownPerson>, own: &[String]) -> Self {
        let mut out = Self { own: own.iter().map(|o| o.trim().to_lowercase()).collect(), ..Default::default() };
        let mut seen_domains: HashSet<String> = HashSet::new();
        for p in people {
            let addr = p.addr.trim().to_lowercase();
            if addr.len() > MAX_LEN || !addr.contains('@') {
                continue;
            }
            let wrote = p.sent > 0;
            if !(wrote || p.received_from >= TRUSTED_AFTER_RECEIVED) {
                continue;
            }
            if wrote
                && out.names.len() < MAX_NAMES
                && let Some(name) = normalize_name(&p.name)
            {
                let list = out.names.entry(name).or_default();
                if list.len() < 8 {
                    list.push(addr.clone());
                }
            }
            if let Some(d) = domain_of(&addr).and_then(Domain::new)
                && out.domains.len() < MAX_DOMAINS
                && seen_domains.insert(d.registrable.clone())
            {
                out.domains.push(d);
            }
            out.trusted.insert(addr);
        }
        out
    }

    /// ¿Hay algo raro en este remitente? Devuelve lo más grave, o `None`.
    pub fn check(&self, from: &Mailbox) -> Option<SenderRisk> {
        let real = from.addr.trim().to_lowercase();
        if real.is_empty() || real.len() > MAX_LEN || self.own.contains(&real) || self.trusted.contains(&real) {
            return None;
        }
        let domain = domain_of(&real)?;
        let real_domain = Domain::new(domain)?;
        let name = from.name.as_deref().unwrap_or("").chars().take(MAX_LEN).collect::<String>();

        // 1. El nombre trae otra dirección.
        if let Some(shown) = address_in(&name)
            && let Some(shown_domain) = domain_of(&shown).and_then(Domain::new)
            && shown_domain.registrable != real_domain.registrable
        {
            return Some(SenderRisk::NameShowsOtherAddress { shown, real });
        }

        // 2. El nombre de alguien a quien le escribes, desde un dominio que no es el suyo (va antes
        // que la confianza por dominio: el impostor suele escribir desde Gmail, que también usan
        // muchos conocidos).
        if let Some(addrs) = normalize_name(&name).and_then(|n| self.names.get(&n)) {
            let theirs = addrs
                .iter()
                .any(|a| domain_of(a).and_then(registrable).as_deref() == Some(real_domain.registrable.as_str()));
            if let (false, Some(known)) = (theirs, addrs.first()) {
                return Some(SenderRisk::KnownNameOtherAddress {
                    name: name.trim().to_string(),
                    known: known.clone(),
                    real,
                });
            }
        }

        // De un dominio de confianza (otra persona de la misma empresa) no se sigue.
        if self.domains.iter().any(|d| d.registrable == real_domain.registrable) {
            return None;
        }

        // 3. El dominio imita a uno conocido.
        if let Some(known) = self.domains.iter().find(|d| resembles(&real_domain, d)) {
            return Some(SenderRisk::LookalikeDomain {
                real: real_domain.registrable.clone(),
                resembles: known.registrable.clone(),
            });
        }

        // 4. Alfabetos mezclados.
        if mixed_scripts(&real_domain.registrable) {
            return Some(SenderRisk::MixedScripts { real });
        }
        None
    }
}

/// ¿`real` imita a `known` sin ser él?
fn resembles(real: &Domain, known: &Domain) -> bool {
    if real.registrable == known.registrable {
        return false;
    }
    // Iguales una vez quitados los parecidos (`paypa1.com`, `pаypal.com`, `rnicrosoft.com`).
    if real.skeleton == known.skeleton {
        return true;
    }
    let known_len = known.base.chars().count();
    if known_len < MIN_BASE_LOOKALIKE {
        return false;
    }
    let (real_base, known_base) = (skeleton(&real.base), skeleton(&known.base));
    if real_base == known_base {
        // Mismo nombre con otra terminación (`banco.mx` y `banco.com`): suele ser la misma
        // empresa en otro país; no se avisa.
        return false;
    }
    // El nombre conocido con algo pegado por guion (`paypal-seguridad`, `seguridad-paypal`).
    if real_base.split('-').any(|part| part == known_base) {
        return true;
    }
    // Una letra de más, de menos, cambiada o dos vecinas intercambiadas.
    distance_at_most_one(&real_base, &known_base)
}

/// Dominio de una dirección (lo que va tras la última `@`), en minúsculas y en Unicode.
fn domain_of(addr: &str) -> Option<&str> {
    let (_, d) = addr.rsplit_once('@')?;
    let d = d.trim().trim_end_matches('.');
    (!d.is_empty() && d.contains('.')).then_some(d)
}

/// Dominio registrable aproximado: las dos últimas etiquetas, o tres con un segundo nivel
/// genérico bajo un país (`banco.com.mx`, `bbc.co.uk`). Las etiquetas `xn--` se pasan a Unicode
/// para ver lo que ve el usuario.
fn registrable(domain: &str) -> Option<String> {
    let lower = domain.trim().to_lowercase();
    if lower.is_empty() || lower.len() > 253 {
        return None;
    }
    let (unicode, result) = idna::domain_to_unicode(&lower);
    let shown = if result.is_ok() { unicode } else { lower };
    let labels: Vec<&str> = shown.split('.').filter(|l| !l.is_empty()).take(127).collect();
    let n = labels.len();
    if n < 2 {
        return None;
    }
    const SECOND_LEVEL: [&str; 9] = ["com", "net", "org", "gob", "gov", "edu", "co", "ac", "or"];
    let tld = labels.get(n - 1).copied().unwrap_or("");
    let second = labels.get(n - 2).copied().unwrap_or("");
    let take = if n >= 3 && tld.chars().count() == 2 && SECOND_LEVEL.contains(&second) { 3 } else { 2 };
    Some(labels.get(n - take..).unwrap_or(&[]).join("."))
}

/// La forma «sin parecidos» de un texto: letras de otros alfabetos y cifras que imitan letras
/// latinas pasan a esas letras, y `rn` → `m`, `vv` → `w`.
fn skeleton(s: &str) -> String {
    let mapped: String = s
        .chars()
        .take(MAX_LEN)
        .map(|c| match c {
            // Cirílico.
            'а' => 'a',
            'в' => 'b',
            'е' | 'ё' => 'e',
            'к' => 'k',
            'м' => 'm',
            'н' => 'h',
            'о' => 'o',
            'р' => 'p',
            'с' => 'c',
            'т' => 't',
            'у' => 'y',
            'х' => 'x',
            'і' | 'ї' => 'i',
            'ј' => 'j',
            'ѕ' => 's',
            'ԁ' => 'd',
            'һ' => 'h',
            'ӏ' => 'l',
            'ԛ' => 'q',
            'ԝ' => 'w',
            // Griego.
            'α' => 'a',
            'β' => 'b',
            'ε' => 'e',
            'ι' => 'i',
            'κ' => 'k',
            'ν' => 'v',
            'ο' => 'o',
            'ρ' => 'p',
            'τ' => 't',
            'υ' => 'u',
            'χ' => 'x',
            // Cifras.
            '0' => 'o',
            '1' => 'l',
            '3' => 'e',
            '5' => 's',
            // Latinas con adorno que pasan por la letra sola.
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            other => other,
        })
        .collect();
    mapped.replace("rn", "m").replace("vv", "w")
}

/// ¿Alguna etiqueta mezcla letras latinas con cirílicas o griegas?
fn mixed_scripts(domain: &str) -> bool {
    domain.split('.').take(127).any(|label| {
        let latin = label.chars().any(|c| c.is_ascii_alphabetic());
        let other = label.chars().any(|c| matches!(c, '\u{0370}'..='\u{03FF}' | '\u{0400}'..='\u{052F}'));
        latin && other
    })
}

/// ¿`a` y `b` difieren en a lo más una edición (insertar, borrar, cambiar o intercambiar dos
/// letras vecinas)? Sin tablas: recorre las dos cadenas una vez.
fn distance_at_most_one(a: &str, b: &str) -> bool {
    let a: Vec<char> = a.chars().take(64).collect();
    let b: Vec<char> = b.chars().take(64).collect();
    if a == b {
        return true;
    }
    let (la, lb) = (a.len(), b.len());
    if la.abs_diff(lb) > 1 {
        return false;
    }
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let rest = |s: &[char], from: usize| s.get(from..).map(<[char]>::to_vec).unwrap_or_default();
    if la == lb {
        // Una cambiada, o dos vecinas intercambiadas.
        let changed = rest(&a, prefix.saturating_add(1)) == rest(&b, prefix.saturating_add(1));
        let swapped = a.get(prefix) == b.get(prefix.saturating_add(1))
            && a.get(prefix.saturating_add(1)) == b.get(prefix)
            && rest(&a, prefix.saturating_add(2)) == rest(&b, prefix.saturating_add(2));
        changed || swapped
    } else if la > lb {
        rest(&a, prefix.saturating_add(1)) == rest(&b, prefix)
    } else {
        rest(&a, prefix) == rest(&b, prefix.saturating_add(1))
    }
}

/// Nombre comparable: minúsculas, sin adornos ni comillas, espacios simples. Solo nombres de al
/// menos dos palabras (un «Ana» o «Soporte» coincide con demasiada gente).
fn normalize_name(name: &str) -> Option<String> {
    let cleaned: String = skeleton(&name.chars().take(MAX_LEN).collect::<String>().to_lowercase())
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    let words: Vec<&str> = cleaned.split_whitespace().take(12).collect();
    (words.len() >= 2 && words.iter().map(|w| w.chars().count()).sum::<usize>() >= 6).then(|| words.join(" "))
}

/// La primera dirección de correo escrita dentro de un texto (el nombre visible).
fn address_in(text: &str) -> Option<String> {
    let at = text.find('@')?;
    let is_part = |c: char| c.is_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-');
    let before = text.get(..at)?;
    let start = before.char_indices().rev().take_while(|(_, c)| is_part(*c)).last().map(|(i, _)| i)?;
    let after = text.get(at.saturating_add(1)..)?;
    let len = after.char_indices().take_while(|(_, c)| is_part(*c)).last().map(|(i, c)| i + c.len_utf8())?;
    let local = text.get(start..at)?;
    let domain = after.get(..len)?.trim_end_matches(['.', '-']);
    (!local.is_empty() && domain.contains('.')).then(|| format!("{local}@{domain}").to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(addr: &str, name: &str, sent: u32, received: u32) -> KnownPerson {
        KnownPerson { addr: addr.into(), name: name.into(), sent, received_from: received }
    }

    fn known() -> KnownSenders {
        KnownSenders::build(
            [
                person("ana.lopez@despacho-lopez.mx", "Ana López", 12, 30),
                person("avisos@paypal.com", "PayPal", 0, 9),
                person("notificaciones@banorte.com.mx", "Banorte", 0, 4),
                person("pedidos@amazon.com", "Amazon", 0, 3),
                person("juan@microsoft.com", "Juan Pérez", 2, 1),
                person("tienda@unavez.com", "Tienda", 0, 1),
                person("yo.mismo@gmail.com", "", 3, 0),
            ],
            &["yo@iuredesk.mx".into()],
        )
    }

    fn check(name: &str, addr: &str) -> Option<SenderRisk> {
        known().check(&Mailbox::new(name, addr))
    }

    #[test]
    fn trusted_own_and_same_company_are_fine() {
        assert_eq!(check("Ana López", "ana.lopez@despacho-lopez.mx"), None);
        assert_eq!(check("Yo", "yo@iuredesk.mx"), None);
        // Otro remitente del mismo dominio de confianza, o un subdominio suyo.
        assert_eq!(check("Seguridad", "seguridad@paypal.com"), None);
        assert_eq!(check("PayPal", "service@mail.paypal.com"), None);
        assert_eq!(check("Banorte", "alertas@banorte.com.mx"), None);
        // El mismo nombre en otro país.
        assert_eq!(check("Amazon México", "pedidos@amazon.com.mx"), None);
        // Desconocido sin parecido a nada: sin aviso (no todo lo nuevo es sospechoso).
        assert_eq!(check("Carlos Ruiz", "carlos@otrodespacho.com"), None);
        // Solo una vez recibido: no cuenta como conocido, ni para comparar.
        assert_eq!(check("Tienda", "tienda@unaves.com"), None);
    }

    #[test]
    fn a_name_showing_another_address_is_flagged() {
        let r = check("servicio@paypal.com", "x9@cuentas-raras.ru");
        assert_eq!(
            r,
            Some(SenderRisk::NameShowsOtherAddress {
                shown: "servicio@paypal.com".into(),
                real: "x9@cuentas-raras.ru".into()
            })
        );
        // La misma empresa en el nombre y en la dirección no es sospechoso.
        assert_eq!(check("Soporte (soporte@paypal.com)", "soporte@paypal.com"), None);
        assert_eq!(check("ayuda@ayuda.paypal.com", "a@paypal.com"), None);
    }

    #[test]
    fn lookalike_domains_are_flagged() {
        for (addr, resembles) in [
            ("service@paypa1.com", "paypal.com"),
            ("service@pаypal.com", "paypal.com"), // «а» cirílica
            ("pedidos@amazom.com", "amazon.com"),
            ("pedidos@arnazon.com", "amazon.com"),
            ("pedidos@amaozn.com", "amazon.com"),
            ("seguridad@paypal-seguridad.com", "paypal.com"),
            ("alertas@banortes.com.mx", "banorte.com.mx"),
            ("juan@rnicrosoft.com", "microsoft.com"),
        ] {
            let punycode = idna::domain_to_ascii(addr.rsplit_once('@').map_or("", |(_, d)| d)).unwrap();
            for addr in [addr.to_string(), format!("x@{punycode}")] {
                match check("", &addr) {
                    Some(SenderRisk::LookalikeDomain { resembles: r, .. }) => assert_eq!(r, resembles, "{addr}"),
                    other => panic!("{addr}: {other:?}"),
                }
            }
            match check("", addr) {
                Some(SenderRisk::LookalikeDomain { resembles: r, .. }) => assert_eq!(r, resembles, "{addr}"),
                other => panic!("{addr}: {other:?}"),
            }
        }
    }

    #[test]
    fn a_known_name_from_elsewhere_is_flagged() {
        let r = check("Ana López", "ana.lopez.despacho@gmail.com");
        assert_eq!(
            r,
            Some(SenderRisk::KnownNameOtherAddress {
                name: "Ana López".into(),
                known: "ana.lopez@despacho-lopez.mx".into(),
                real: "ana.lopez.despacho@gmail.com".into(),
            })
        );
        // Sin acentos ni mayúsculas, el mismo nombre.
        assert!(matches!(check("ANA LOPEZ", "ana@otro.com"), Some(SenderRisk::KnownNameOtherAddress { .. })));
        // Un solo nombre de pila no basta.
        assert_eq!(check("Ana", "ana@otro.com"), None);
        // Desde el mismo dominio de esa persona (otra dirección suya): sin aviso.
        assert_eq!(check("Ana López", "ana@despacho-lopez.mx"), None);
    }

    #[test]
    fn mixed_scripts_are_flagged() {
        // «о» cirílica en un dominio que no imita a nada conocido.
        assert!(matches!(check("", "hola@cоsas.com"), Some(SenderRisk::MixedScripts { .. })));
        // Todo en cirílico (un dominio ruso de verdad) no mezcla.
        assert_eq!(check("", "почта@пример.рф"), None);
    }

    #[test]
    fn short_names_are_not_compared_by_distance() {
        let k = KnownSenders::build([person("a@ups.com", "", 1, 0)], &[]);
        assert_eq!(k.check(&Mailbox::addr("b@ups.mx".to_string())), None);
        assert_eq!(k.check(&Mailbox::addr("b@ufs.com".to_string())), None);
        // Pero imitar letra por letra sí se ve.
        assert!(k.check(&Mailbox::addr("b@up5.com".to_string())).is_some());
    }

    #[test]
    fn edit_distance() {
        assert!(distance_at_most_one("amazon", "amazon"));
        assert!(distance_at_most_one("amazon", "amazom"));
        assert!(distance_at_most_one("amazon", "amazonn"));
        assert!(distance_at_most_one("amazon", "amazn"));
        assert!(distance_at_most_one("amazon", "amaozn"));
        assert!(!distance_at_most_one("amazon", "amzaom"));
        assert!(!distance_at_most_one("amazon", "ama"));
        assert!(distance_at_most_one("", "a"));
    }

    #[test]
    fn addresses_inside_names() {
        assert_eq!(address_in("PayPal <servicio@PayPal.com>").as_deref(), Some("servicio@paypal.com"));
        assert_eq!(address_in("Soporte: ayuda@banco.com.mx."), Some("ayuda@banco.com.mx".into()));
        assert_eq!(address_in("Ana @ casa"), None);
        assert_eq!(address_in("@@@"), None);
        assert_eq!(address_in("a@b"), None);
    }

    #[test]
    fn registrable_domains() {
        assert_eq!(registrable("mail.paypal.com").as_deref(), Some("paypal.com"));
        assert_eq!(registrable("alertas.banorte.com.mx").as_deref(), Some("banorte.com.mx"));
        assert_eq!(registrable("news.bbc.co.uk").as_deref(), Some("bbc.co.uk"));
        assert_eq!(registrable("co.uk").as_deref(), Some("co.uk"));
        assert_eq!(registrable("localhost"), None);
        let ascii = idna::domain_to_ascii("pаypal.com").unwrap().to_uppercase();
        assert!(ascii.starts_with("XN--"));
        assert_eq!(registrable(&ascii).as_deref(), Some("pаypal.com"));
    }

    proptest::proptest! {
        /// Datos hostiles: nunca falla, con cualquier nombre y dirección.
        #[test]
        fn never_panics(name in ".{0,400}", local in ".{0,80}", domain in ".{0,300}") {
            let k = known();
            let _ = k.check(&Mailbox::new(name.clone(), format!("{local}@{domain}")));
            let _ = k.check(&Mailbox::new(name, domain.clone()));
            let _ = address_in(&domain);
            let _ = normalize_name(&local);
        }

        #[test]
        fn distance_is_symmetric(a in "[a-z0-9]{0,12}", b in "[a-z0-9]{0,12}") {
            proptest::prop_assert_eq!(distance_at_most_one(&a, &b), distance_at_most_one(&b, &a));
        }
    }
}
