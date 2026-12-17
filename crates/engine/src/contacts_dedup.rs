//! P.11: contactos duplicados (PLAN.md §6, «contactos unificados con deduplicación»). Sin E/S:
//! la sesión le pasa los contactos y las libretas.
//!
//! **Cuándo dos contactos son el mismo:** comparten un correo (sin distinguir mayúsculas), un
//! teléfono (los últimos 10 dígitos, si tiene al menos 8) o el nombre completo (sin acentos ni
//! mayúsculas, en cualquier orden de palabras, y de al menos dos palabras: «Ana» sola coincide con
//! demasiada gente). Se agrupan por transitividad (A≈B y B≈C ⇒ un grupo). Los grupos de contactos
//! y los contactos de libretas de solo lectura no entran (no se pueden fusionar ni borrar), ni los
//! grupos que el usuario marcó como «no son duplicados».
//!
//! **Fusionar:** se queda el contacto más completo (a igualdad, el modificado más recientemente) y
//! recibe lo que le falte de los demás: correos, teléfonos y direcciones que no tenga, los campos
//! vacíos (nombre, empresa, cargo, cumpleaños, foto) y las notas distintas, una tras otra. Nada se
//! pierde.

use std::collections::{BTreeMap, HashMap};

use iuredesk_model::{AddressBookId, Contact, ContactId, ContactKind};

/// Contactos que se revisan como mucho (todo dato es hostil; una libreta normal tiene miles).
pub const MAX_DEDUP_CONTACTS: usize = 50_000;
/// Contactos que se fusionan de una vez como mucho.
pub const MAX_MERGE: usize = 20;
/// Notas fusionadas como mucho (bytes).
const MAX_NOTES: usize = 64 * 1024;

/// Por qué se agruparon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DupReason {
    Email,
    Phone,
    Name,
}

impl DupReason {
    /// Texto (en minúsculas: se juntan varios en una frase).
    pub fn label(self) -> &'static str {
        match self {
            DupReason::Email => crate::lang::pick("same email", "mismo correo"),
            DupReason::Phone => crate::lang::pick("same phone", "mismo teléfono"),
            DupReason::Name => crate::lang::pick("same name", "mismo nombre"),
        }
    }
}

/// Un grupo de contactos que parecen la misma persona. El primero de `ids` es el que se queda.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DupGroup {
    pub ids: Vec<ContactId>,
    /// Razones (sin repetir), la más fuerte primero.
    pub reasons: Vec<DupReason>,
}

/// Correo comparable.
pub fn email_key(s: &str) -> Option<String> {
    let s = s.trim().trim_start_matches("mailto:").to_lowercase();
    (s.contains('@') && s.len() <= 320).then_some(s)
}

/// Teléfono comparable: los últimos 10 dígitos (así «+52 55 1234 5678» y «55-1234-5678» son el
/// mismo), si tiene al menos 8.
pub fn phone_key(s: &str) -> Option<String> {
    let digits: Vec<char> = s.chars().take(64).filter(char::is_ascii_digit).collect();
    if digits.len() < 8 {
        return None;
    }
    let start = digits.len().saturating_sub(10);
    Some(digits.get(start..).unwrap_or(&[]).iter().collect())
}

/// Letra sin acento (latinas comunes).
fn fold(c: char) -> char {
    match c {
        'á' | 'à' | 'ä' | 'â' | 'ã' | 'å' => 'a',
        'é' | 'è' | 'ë' | 'ê' => 'e',
        'í' | 'ì' | 'ï' | 'î' => 'i',
        'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
        'ú' | 'ù' | 'ü' | 'û' => 'u',
        'ñ' => 'n',
        'ç' => 'c',
        other => other,
    }
}

/// Nombre comparable: sin acentos ni mayúsculas ni signos, palabras ordenadas; al menos dos
/// palabras y seis letras.
pub fn name_key(s: &str) -> Option<String> {
    let cleaned: String = s
        .chars()
        .take(200)
        .flat_map(char::to_lowercase)
        .map(fold)
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    let mut words: Vec<&str> = cleaned.split_whitespace().take(12).collect();
    words.sort_unstable();
    words.dedup();
    (words.len() >= 2 && words.iter().map(|w| w.chars().count()).sum::<usize>() >= 6).then(|| words.join(" "))
}

fn contact_name(c: &Contact) -> String {
    if !c.full_name.trim().is_empty() {
        return c.full_name.clone();
    }
    format!("{} {}", c.given_name, c.family_name)
}

/// ¿Tiene nombre de verdad? (Un contacto sin nombre recibe como nombre su empresa, correo o
/// teléfono.)
fn real_name(c: &Contact) -> bool {
    let s = c.full_name.trim();
    !s.is_empty() && !s.contains('@') && s.chars().any(char::is_alphabetic) && s != c.org.trim()
}

/// ¿El nombre lleva iniciales («R. Barragán», «A Pérez»)?
fn has_initial(name: &str) -> bool {
    name.split_whitespace().take(12).any(|w| w.trim_end_matches('.').chars().count() == 1)
}

/// Cuántos datos tiene (para elegir el que se queda).
fn richness(c: &Contact) -> usize {
    let filled = |s: &str| usize::from(!s.trim().is_empty());
    c.emails.len()
        + c.phones.len()
        + c.addresses.len()
        + usize::from(real_name(c)) * 2
        + filled(&c.given_name)
        + filled(&c.family_name)
        + filled(&c.org)
        + filled(&c.title)
        + filled(&c.notes)
        + usize::from(c.birthday.is_some())
        + usize::from(c.photo.is_some()) * 2
}

/// Orden para elegir el que se queda: el más completo primero; a igualdad, el más reciente; luego
/// el id (estable).
pub fn keeper_cmp(a: &Contact, b: &Contact) -> std::cmp::Ordering {
    richness(b).cmp(&richness(a)).then(b.updated.cmp(&a.updated)).then(a.id.get().cmp(&b.id.get()))
}

/// Clave de un grupo para recordar «no son duplicados»: los UID ordenados.
pub fn group_key<'a>(contacts: impl IntoIterator<Item = &'a Contact>) -> Vec<String> {
    let mut uids: Vec<String> = contacts.into_iter().map(|c| c.uid.clone()).collect();
    uids.sort();
    uids
}

struct Dsu(Vec<usize>);

impl Dsu {
    fn find(&mut self, mut x: usize) -> usize {
        let mut guard = 0usize;
        while let Some(&p) = self.0.get(x) {
            if p == x || guard > self.0.len() {
                break;
            }
            // Compresión a la mitad.
            let gp = self.0.get(p).copied().unwrap_or(p);
            if let Some(slot) = self.0.get_mut(x) {
                *slot = gp;
            }
            x = gp;
            guard += 1;
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb
            && let Some(slot) = self.0.get_mut(ra.max(rb))
        {
            *slot = ra.min(rb);
        }
    }
}

/// Grupos de duplicados. `writable(book)` dice si la libreta admite cambios; `ignored` son los
/// grupos que el usuario dijo que no son duplicados (ver [`group_key`]).
pub fn find_duplicates(
    contacts: &[Contact],
    writable: impl Fn(AddressBookId) -> bool,
    ignored: &[Vec<String>],
) -> Vec<DupGroup> {
    let people: Vec<&Contact> = contacts
        .iter()
        .take(MAX_DEDUP_CONTACTS)
        .filter(|c| c.kind != ContactKind::Group && writable(c.address_book))
        .collect();
    let mut dsu = Dsu((0..people.len()).collect());
    // Por clave, el primero que la tuvo; las uniones guardan su razón.
    let mut seen: HashMap<(DupReason, String), usize> = HashMap::new();
    let mut links: Vec<(usize, usize, DupReason)> = Vec::new();
    for (i, c) in people.iter().enumerate() {
        let mut keys: Vec<(DupReason, String)> = Vec::new();
        keys.extend(c.emails.iter().filter_map(|e| email_key(&e.value)).map(|k| (DupReason::Email, k)));
        keys.extend(c.phones.iter().filter_map(|p| phone_key(&p.value)).map(|k| (DupReason::Phone, k)));
        keys.extend(name_key(&contact_name(c)).map(|k| (DupReason::Name, k)));
        for k in keys.into_iter().take(64) {
            match seen.get(&k) {
                Some(&j) if j != i => {
                    dsu.union(i, j);
                    links.push((i, j, k.0));
                }
                Some(_) => {}
                None => {
                    seen.insert(k, i);
                }
            }
        }
    }
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in 0..people.len() {
        let r = dsu.find(i);
        groups.entry(r).or_default().push(i);
    }
    let mut reasons: HashMap<usize, Vec<DupReason>> = HashMap::new();
    for (i, _, why) in links {
        let r = dsu.find(i);
        let v = reasons.entry(r).or_default();
        if !v.contains(&why) {
            v.push(why);
        }
    }
    let mut out = Vec::new();
    for (root, members) in groups {
        if members.len() < 2 {
            continue;
        }
        let mut cs: Vec<&Contact> = members.iter().filter_map(|&i| people.get(i).copied()).collect();
        if ignored.contains(&group_key(cs.iter().copied())) {
            continue;
        }
        // El más completo primero; a igualdad, el más reciente; luego el id (estable).
        cs.sort_by(|a, b| keeper_cmp(a, b));
        let mut why = reasons.remove(&root).unwrap_or_default();
        why.sort();
        out.push(DupGroup { ids: cs.iter().map(|c| c.id).collect(), reasons: why });
    }
    out
}

/// Funde `others` en `keep` (que conserva su id, libreta, UID y datos remotos).
pub fn merge(keep: &Contact, others: &[Contact]) -> Contact {
    let mut m = keep.clone();
    for o in others.iter().take(MAX_MERGE) {
        for e in &o.emails {
            let k = email_key(&e.value);
            if k.is_some() && !m.emails.iter().any(|x| email_key(&x.value) == k) {
                m.emails.push(e.clone());
            }
        }
        for p in &o.phones {
            let k = phone_key(&p.value);
            let dup = match &k {
                Some(_) => m.phones.iter().any(|x| phone_key(&x.value) == k),
                None => m.phones.iter().any(|x| x.value.trim() == p.value.trim()),
            };
            if !dup && !p.value.trim().is_empty() {
                m.phones.push(p.clone());
            }
        }
        for a in &o.addresses {
            if !m.addresses.contains(a) {
                m.addresses.push(a.clone());
            }
        }
        // Un nombre de verdad gana a ninguno, y uno completo a uno con iniciales.
        // Mismo nombre salvo acentos: el que los lleva (se escribió con cuidado).
        let accents = |n: &str| n.chars().filter(|c| !c.is_ascii()).count();
        let better = real_name(o)
            && (!real_name(&m)
                || (has_initial(&m.full_name) && !has_initial(&o.full_name))
                || (name_key(&m.full_name).is_some()
                    && name_key(&m.full_name) == name_key(&o.full_name)
                    && accents(&o.full_name) > accents(&m.full_name)));
        if better {
            m.full_name.clone_from(&o.full_name);
            if !o.given_name.trim().is_empty() || !o.family_name.trim().is_empty() {
                m.given_name.clone_from(&o.given_name);
                m.family_name.clone_from(&o.family_name);
            }
        }
        for (dst, src) in [
            (&mut m.given_name, &o.given_name),
            (&mut m.family_name, &o.family_name),
            (&mut m.nickname, &o.nickname),
            (&mut m.org, &o.org),
            (&mut m.title, &o.title),
        ] {
            if dst.trim().is_empty() && !src.trim().is_empty() {
                dst.clone_from(src);
            }
        }
        if m.birthday.is_none() {
            m.birthday = o.birthday;
        }
        if m.photo.is_none() {
            m.photo = o.photo;
        }
        let note = o.notes.trim();
        if !note.is_empty() && !m.notes.contains(note) && m.notes.len().saturating_add(note.len()) < MAX_NOTES {
            if !m.notes.trim().is_empty() {
                m.notes.push_str("\n\n");
            }
            m.notes.push_str(note);
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use iuredesk_model::Labeled;

    use super::*;

    fn c(id: u64, name: &str, emails: &[&str], phones: &[&str]) -> Contact {
        Contact {
            id: ContactId(id),
            address_book: AddressBookId(1),
            uid: format!("u{id}"),
            full_name: name.into(),
            emails: emails.iter().map(|e| Labeled { label: "work".into(), value: (*e).into() }).collect(),
            phones: phones.iter().map(|p| Labeled { label: "cell".into(), value: (*p).into() }).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn keys_normalize() {
        assert_eq!(email_key(" Ana@Example.COM "), Some("ana@example.com".into()));
        assert_eq!(email_key("no es correo"), None);
        assert_eq!(phone_key("+52 (55) 1234-5678"), phone_key("55 1234 5678"));
        assert_eq!(phone_key("123"), None);
        assert_eq!(name_key("Pérez, Ana María"), name_key("ana maria PEREZ"));
        assert_eq!(name_key("Ana"), None, "una palabra no basta");
        assert_eq!(name_key("Al Bo"), None, "muy corto");
    }

    #[test]
    fn groups_by_email_phone_and_name_transitively() {
        let all = vec![
            c(1, "Ana Pérez", &["ana@example.com"], &[]),
            c(2, "A. Pérez", &["ANA@example.com"], &["+52 55 1234 5678"]),
            c(3, "Anita", &[], &["55-1234-5678"]),
            c(4, "Luis Gómez", &["luis@example.com"], &[]),
            c(5, "Gómez Luis", &["lgomez@otra.com"], &[]),
            c(6, "Ana", &[], &[]),
            c(7, "Ana", &[], &[]),
        ];
        let g = find_duplicates(&all, |_| true, &[]);
        assert_eq!(g.len(), 2, "{g:?}");
        let mut ids: Vec<u64> = g[0].ids.iter().map(|i| i.get()).collect();
        ids.sort();
        assert_eq!(ids, [1, 2, 3]);
        assert_eq!(g[0].reasons, [DupReason::Email, DupReason::Phone]);
        assert_eq!(g[0].ids[0], ContactId(2), "el más completo se queda");
        assert_eq!(g[1].reasons, [DupReason::Name]);
        // Marcado como «no son duplicados»: ya no sale.
        let ignored = vec![vec!["u4".to_string(), "u5".to_string()]];
        assert_eq!(find_duplicates(&all, |_| true, &ignored).len(), 1);
    }

    #[test]
    fn read_only_books_and_groups_are_left_out() {
        let mut a = c(1, "Ana Pérez", &["ana@example.com"], &[]);
        let mut b = c(2, "Ana Pérez", &["ana@example.com"], &[]);
        b.address_book = AddressBookId(2);
        assert!(find_duplicates(&[a.clone(), b.clone()], |bk| bk != AddressBookId(2), &[]).is_empty());
        a.kind = ContactKind::Group;
        assert!(find_duplicates(&[a, b], |_| true, &[]).is_empty());
    }

    #[test]
    fn merge_keeps_everything_once() {
        let mut keep = c(1, "Ana Pérez", &["ana@example.com"], &["55 1234 5678"]);
        keep.notes = "Clienta desde 2020".into();
        let mut other = c(2, "", &["ANA@example.com", "ana@casa.mx"], &["+52 55 1234 5678", "800 555 0101"]);
        other.org = "Despacho Pérez".into();
        other.notes = "Prefiere correo".into();
        other.birthday = chrono::NaiveDate::from_ymd_opt(1990, 3, 4);
        let m = merge(&keep, &[other]);
        assert_eq!(m.id, ContactId(1));
        assert_eq!(m.full_name, "Ana Pérez");
        let emails: Vec<&str> = m.emails.iter().map(|e| e.value.as_str()).collect();
        assert_eq!(emails, ["ana@example.com", "ana@casa.mx"]);
        assert_eq!(m.phones.len(), 2);
        assert_eq!(m.org, "Despacho Pérez");
        assert_eq!(m.notes, "Clienta desde 2020\n\nPrefiere correo");
        assert!(m.birthday.is_some());
        // Un nombre completo gana a uno con iniciales.
        let short = c(3, "A. Pérez", &["ana@example.com"], &[]);
        assert_eq!(merge(&short, std::slice::from_ref(&keep)).full_name, "Ana Pérez");
        assert_eq!(merge(&keep, &[short]).full_name, "Ana Pérez");
        // Mismo nombre salvo acentos: gana el acentuado, venga de donde venga.
        let plain = c(4, "Ana Perez", &[], &[]);
        assert_eq!(merge(&plain, std::slice::from_ref(&keep)).full_name, "Ana Pérez");
        assert_eq!(merge(&keep, &[plain]).full_name, "Ana Pérez");
        // Fusionar dos veces no repite nada.
        assert_eq!(merge(&m, std::slice::from_ref(&m)), m);
    }

    proptest::proptest! {
        #[test]
        fn keys_never_panic(s in ".{0,400}") {
            let _ = (email_key(&s), phone_key(&s), name_key(&s));
        }
    }
}
