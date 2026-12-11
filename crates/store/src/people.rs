//! Índice de personas por uso (UX-39): quién aparece en los encabezados del correo y cuánto.
//!
//! Por cada dirección se cuenta en cuántos mensajes **enviados** por el usuario fue destinataria
//! (`To`/`Cc`/`Bcc`), en cuántos **recibidos** fue remitente y en cuántos acompañó al usuario como
//! destinataria, con la fecha del último de cada clase. Con eso el motor ordena las sugerencias
//! del redactor (lo más usado y reciente primero), como hace Gmail.
//!
//! El índice se mantiene dentro de la misma transacción que guarda, mueve o borra el mensaje
//! (`MailTx`), así que está al día al sincronizar y al enviar (lo enviado se guarda en
//! «Enviados») sin que nadie tenga que acordarse de actualizarlo. Las cuentas son exactas respecto
//! de los mensajes que hay: mover un mensaje resta y vuelve a sumar; borrarlo resta. Borradores,
//! papelera y no deseado no cuentan.
//!
//! Aquí no se decide qué se sugiere (máquinas, listas, direcciones propias): eso es del motor.

use std::collections::HashMap;

use iuredesk_model::{AccountId, Folder, FolderRole, Mailbox, MessageEnvelope};
use redb::{ReadableDatabase, ReadableTable, Table, WriteTransaction};
use serde::{Deserialize, Serialize};

use crate::codec;
use crate::error::Result;
use crate::mail::AccountLabel;
use crate::tables::{ACCOUNTS, ENVELOPES, FOLDERS, PEOPLE};
use crate::{Store, get_rec};

/// Direcciones de un mensaje que entran al índice (un envío masivo con cientos de destinatarios no
/// dice a quién le escribe el usuario).
pub const MAX_PEOPLE_PER_MESSAGE: usize = 64;
/// Personas máximas que devuelve [`Store::people_usage`].
pub const MAX_PEOPLE: usize = 200_000;
/// Longitud máxima de una dirección indexada (RFC 5321: 254 útiles; algo de holgura).
const MAX_ADDR: usize = 320;
/// Longitud máxima del nombre guardado.
const MAX_NAME: usize = 200;

/// Uso de una dirección en el correo del usuario.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PersonUse {
    /// Dirección, en minúsculas.
    pub addr: String,
    /// Nombre más reciente con que apareció (vacío si nunca trajo uno).
    pub name: String,
    /// Mensajes enviados por el usuario en los que fue destinataria.
    pub sent: u32,
    /// Fecha (segundos Unix) del último de esos envíos.
    pub sent_last: i64,
    /// Mensajes recibidos de los que fue remitente.
    pub received_from: u32,
    /// Mensajes recibidos en los que fue otra destinataria.
    pub received_with: u32,
    /// Fecha (segundos Unix) del último mensaje recibido en que apareció.
    pub received_last: i64,
}

/// Registro de la tabla (la dirección es la clave).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct PersonRec {
    name: String,
    name_date: i64,
    sent: u32,
    sent_last: i64,
    received_from: u32,
    received_with: u32,
    received_last: i64,
}

impl PersonRec {
    fn is_empty(&self) -> bool {
        self.sent == 0 && self.received_from == 0 && self.received_with == 0
    }

    fn apply(&mut self, hit: &Hit, date: i64, add: bool) {
        let bump = |n: &mut u32| *n = if add { n.saturating_add(1) } else { n.saturating_sub(1) };
        match hit.role {
            Role::SentTo => {
                bump(&mut self.sent);
                if add {
                    self.sent_last = self.sent_last.max(date);
                }
            }
            Role::From => {
                bump(&mut self.received_from);
                if add {
                    self.received_last = self.received_last.max(date);
                }
            }
            Role::With => {
                bump(&mut self.received_with);
                if add {
                    self.received_last = self.received_last.max(date);
                }
            }
        }
        if add && !hit.name.is_empty() && (self.name.is_empty() || date >= self.name_date) {
            self.name = hit.name.clone();
            self.name_date = date;
        }
    }
}

/// Papel de una dirección en un mensaje.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    /// Destinataria de algo que envió el usuario.
    SentTo,
    /// Remitente de algo recibido.
    From,
    /// Otra destinataria de algo recibido.
    With,
}

/// Una dirección de un mensaje con su papel.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Hit {
    addr: String,
    name: String,
    role: Role,
}

/// Dirección en minúsculas si es razonable (dato externo: cabeceras de cualquiera).
fn clean_addr(raw: &str) -> Option<String> {
    let a = raw.trim().trim_start_matches('<').trim_end_matches('>').trim();
    let ok = a.len() <= MAX_ADDR
        && a.split_once('@').is_some_and(|(l, d)| !l.is_empty() && !d.is_empty())
        && !a.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '<' | '>' | ',' | ';'));
    ok.then(|| a.to_lowercase())
}

/// Nombre limpio: sin comillas ni espacios de más, y vacío si solo repite la dirección.
fn clean_name(m: &Mailbox, addr: &str) -> String {
    let n = m.name.as_deref().unwrap_or("").trim().trim_matches(|c| c == '"' || c == '\'').trim();
    if n.is_empty() || n.eq_ignore_ascii_case(addr) || n.chars().any(char::is_control) {
        return String::new();
    }
    codec::clip(n, MAX_NAME).to_string()
}

/// Lo que un mensaje aporta al índice según la carpeta en que está y la dirección de su cuenta.
/// Función pura y determinista: restar un mensaje deshace exactamente lo que sumó.
fn hits(env: &MessageEnvelope, role: &FolderRole, own: &str) -> Vec<Hit> {
    if matches!(role, FolderRole::Drafts | FolderRole::Trash | FolderRole::Junk) {
        return Vec::new();
    }
    // Enviado: está en «Enviados» o lo firma la dirección de la cuenta (Gmail deja lo enviado
    // en «Todos», y una copia a uno mismo llega a la bandeja de entrada).
    let own = own.trim();
    let sent = *role == FolderRole::Sent
        || (!own.is_empty() && env.from.iter().any(|m| m.addr.trim().eq_ignore_ascii_case(own)));
    let mut out: Vec<Hit> = Vec::new();
    let mut push = |m: &Mailbox, role: Role| {
        if out.len() >= MAX_PEOPLE_PER_MESSAGE {
            return;
        }
        let Some(addr) = clean_addr(&m.addr) else { return };
        if out.iter().any(|h| h.addr == addr) {
            return;
        }
        let name = clean_name(m, &addr);
        out.push(Hit { addr, name, role });
    };
    if sent {
        for m in env.to.iter().chain(&env.cc).chain(&env.bcc) {
            push(m, Role::SentTo);
        }
    } else {
        for m in &env.from {
            push(m, Role::From);
        }
        for m in env.to.iter().chain(&env.cc) {
            push(m, Role::With);
        }
    }
    out
}

fn read_rec(t: &impl ReadableTable<&'static str, &'static [u8]>, addr: &str) -> Result<PersonRec> {
    Ok(match t.get(addr)? {
        // Un registro ilegible se trata como vacío: el índice es derivado y se rehace solo.
        Some(g) => codec::decode(g.value()).unwrap_or_default(),
        None => PersonRec::default(),
    })
}

/// Suma (`add`) o resta lo que `env` aporta al índice.
pub(crate) fn apply(
    people: &mut Table<'_, &'static str, &'static [u8]>,
    env: &MessageEnvelope,
    role: &FolderRole,
    own: &str,
    add: bool,
) -> Result<()> {
    let date = env.date.timestamp();
    for hit in hits(env, role, own) {
        let mut rec = read_rec(people, &hit.addr)?;
        rec.apply(&hit, date, add);
        if rec.is_empty() {
            people.remove(hit.addr.as_str())?;
        } else {
            let bytes = codec::encode(&rec)?;
            people.insert(hit.addr.as_str(), bytes.as_slice())?;
        }
    }
    Ok(())
}

/// Rehace el índice entero desde los sobres guardados (migración 6 → 7 y
/// [`Store::rebuild_people`]). Un sobre ilegible se salta.
pub(crate) fn rebuild(tx: &WriteTransaction) -> Result<usize> {
    let mut roles: HashMap<u64, (FolderRole, AccountId)> = HashMap::new();
    {
        let t = tx.open_table(FOLDERS)?;
        for row in t.iter()? {
            let (k, v) = row?;
            if let Ok(f) = codec::decode::<Folder>(v.value()) {
                roles.insert(k.value(), (f.role, f.account));
            }
        }
    }
    let mut own: HashMap<u64, String> = HashMap::new();
    {
        let t = tx.open_table(ACCOUNTS)?;
        for row in t.iter()? {
            let (k, v) = row?;
            if let Ok(l) = codec::decode::<AccountLabel>(v.value()) {
                own.insert(k.value(), l.email);
            }
        }
    }
    let mut all: HashMap<String, PersonRec> = HashMap::new();
    {
        let t = tx.open_table(ENVELOPES)?;
        for row in t.iter()? {
            let (_, v) = row?;
            let Ok(env) = codec::decode::<MessageEnvelope>(v.value()) else { continue };
            let Some((role, account)) = roles.get(&env.folder.get()) else { continue };
            let me = own.get(&account.get()).map_or("", String::as_str);
            let date = env.date.timestamp();
            for hit in hits(&env, role, me) {
                all.entry(hit.addr.clone()).or_default().apply(&hit, date, true);
            }
        }
    }
    let mut people = tx.open_table(PEOPLE)?;
    people.retain(|_, _| false)?;
    let n = all.len();
    for (addr, rec) in all {
        let bytes = codec::encode(&rec)?;
        people.insert(addr.as_str(), bytes.as_slice())?;
    }
    Ok(n)
}

/// Dirección de la cuenta `account` (vacía si no tiene etiqueta).
pub(crate) fn own_address(accounts: &impl ReadableTable<u64, &'static [u8]>, account: AccountId) -> Result<String> {
    Ok(get_rec::<AccountLabel>(accounts, account.get()).ok().flatten().map(|l| l.email).unwrap_or_default())
}

impl Store {
    /// Todas las personas del índice con su uso (hasta [`MAX_PEOPLE`]), sin orden definido.
    /// Recorrido lineal: pensado para leerse en segundo plano y guardarse en memoria.
    pub fn people_usage(&self) -> Result<Vec<PersonUse>> {
        let tx = self.db.begin_read()?;
        let t = tx.open_table(PEOPLE)?;
        let mut out = Vec::new();
        for row in t.iter()?.take(MAX_PEOPLE) {
            let (k, v) = row?;
            let Ok(r) = codec::decode::<PersonRec>(v.value()) else { continue };
            out.push(PersonUse {
                addr: k.value().to_string(),
                name: r.name,
                sent: r.sent,
                sent_last: r.sent_last,
                received_from: r.received_from,
                received_with: r.received_with,
                received_last: r.received_last,
            });
        }
        Ok(out)
    }

    /// Rehace el índice de personas desde los mensajes guardados; devuelve cuántas quedaron.
    pub fn rebuild_people(&self) -> Result<usize> {
        self.write(|tx, _| rebuild(tx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(from: &str, to: &[&str]) -> MessageEnvelope {
        MessageEnvelope {
            from: vec![Mailbox::new("Quien Envía", from)],
            to: to.iter().map(|a| Mailbox::addr(*a)).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn roles_depend_on_folder_and_sender() {
        let e = env("ana@example.com", &["yo@example.org", "Beto@Example.com"]);
        let h = hits(&e, &FolderRole::Inbox, "yo@example.org");
        assert_eq!(h.first().map(|h| (h.addr.as_str(), h.role)), Some(("ana@example.com", Role::From)));
        assert!(h.iter().any(|h| h.addr == "beto@example.com" && h.role == Role::With));
        // En «Enviados», o firmado por la cuenta, cuentan los destinatarios y no el remitente.
        let h = hits(&e, &FolderRole::Sent, "");
        assert!(h.iter().all(|h| h.role == Role::SentTo) && h.len() == 2);
        let mine = env("YO@example.org", &["ana@example.com"]);
        let h = hits(&mine, &FolderRole::Archive, "yo@example.org");
        assert_eq!(h, vec![Hit { addr: "ana@example.com".into(), name: String::new(), role: Role::SentTo }]);
        for role in [FolderRole::Drafts, FolderRole::Trash, FolderRole::Junk] {
            assert!(hits(&e, &role, "").is_empty());
        }
    }

    #[test]
    fn hostile_headers_are_bounded_and_cleaned() {
        let mut e = env("no es una dirección", &["a@b.c", "A@B.C", "<c@d.e>", "@sin.local", "sin.dominio@"]);
        e.to.extend((0..500).map(|i| Mailbox::addr(format!("p{i}@example.com"))));
        e.to.push(Mailbox::addr(format!("{}@example.com", "x".repeat(400))));
        let h = hits(&e, &FolderRole::Inbox, "");
        assert_eq!(h.len(), MAX_PEOPLE_PER_MESSAGE);
        assert_eq!(h.iter().filter(|h| h.addr == "a@b.c").count(), 1, "sin repetidos");
        assert!(h.iter().any(|h| h.addr == "c@d.e"));
        assert!(h.iter().all(|h| h.addr.contains('@') && !h.addr.starts_with('@') && !h.addr.ends_with('@')));
        // El nombre que solo repite la dirección no es un nombre.
        let m = Mailbox::new("ANA@example.com", "ana@example.com");
        assert_eq!(clean_name(&m, "ana@example.com"), "");
        assert_eq!(clean_name(&Mailbox::new("  \"Ana Pérez\" ", "ana@example.com"), "ana@example.com"), "Ana Pérez");
    }

    #[test]
    fn counters_never_underflow_and_keep_the_newest_name() {
        let mut r = PersonRec::default();
        let old = Hit { addr: "a@b.c".into(), name: "Ana Vieja".into(), role: Role::From };
        let new = Hit { addr: "a@b.c".into(), name: "Ana Nueva".into(), role: Role::SentTo };
        r.apply(&new, 200, true);
        r.apply(&old, 100, true);
        assert_eq!((r.sent, r.received_from, r.name.as_str()), (1, 1, "Ana Nueva"));
        assert_eq!((r.sent_last, r.received_last), (200, 100));
        r.apply(&old, 100, false);
        r.apply(&old, 100, false);
        r.apply(&new, 200, false);
        assert!(r.is_empty());
    }

    /// Un almacén del esquema 6 (sin índice) lo gana al abrirse, con los mensajes que ya tenía.
    #[test]
    fn schema_6_store_gets_its_index_on_open() {
        let dir = tempfile::tempdir().unwrap();
        {
            let s = Store::open(dir.path()).unwrap();
            let sent = s
                .put_folder(&Folder {
                    account: AccountId(1),
                    name: "Sent".into(),
                    role: FolderRole::Sent,
                    ..Default::default()
                })
                .unwrap();
            let mut e = env("yo@example.org", &["ana@example.com"]);
            e.folder = sent;
            s.put_message(e, b"x").unwrap();
            // Como estaba antes de UX-39: sin filas en la tabla y con el esquema anterior.
            s.write(|tx, _| {
                tx.open_table(PEOPLE)?.retain(|_, _| false)?;
                Ok(())
            })
            .unwrap();
            assert!(s.people_usage().unwrap().is_empty());
            s.set_meta("schema_version", &6u32.to_le_bytes()).unwrap();
        }
        let s = Store::open(dir.path()).unwrap();
        let people = s.people_usage().unwrap();
        assert_eq!(people.iter().map(|p| (p.addr.as_str(), p.sent)).collect::<Vec<_>>(), [("ana@example.com", 1)]);
    }
}
