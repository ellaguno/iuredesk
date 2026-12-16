//! Vínculos locales de correos con Iurefficient (F3.1): «este correo se registró en el lead X»,
//! «se subió al caso Y», «se comentó en el ticket Z». La instancia aún no tiene un recurso de
//! vínculos (`docs/iurefficient-api.md` §3.2), así que IureDesk recuerda lo que hizo para que el
//! panel contextual muestre «Vinculado a …» al instante y sin conexión.
//!
//! Tabla `email_links`: `Message-ID` normalizado → lista de [`EmailLink`]. Desde el esquema 8
//! (F9.4) cada vínculo dice de qué instancia es; los de antes quedan sin instancia hasta que el
//! motor los asigna a la que estaba conectada ([`Store::claim_email_links`]).

use chrono::{DateTime, Utc};
use redb::{ReadableDatabase, ReadableTable};
use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::tables::EMAIL_LINKS;
use crate::{Store, codec};

/// Vínculos que se guardan por mensaje como máximo (los más viejos se descartan).
pub const MAX_LINKS_PER_MESSAGE: usize = 50;
/// Longitud máxima de la clave (`Message-ID`) y de los textos guardados.
const MAX_KEY: usize = 998;
const MAX_TEXT: usize = 500;
/// Longitud máxima de la instancia (`host[:puerto]`).
const MAX_INSTANCE: usize = 260;
/// Mensajes que se revisan como mucho al asignar los vínculos viejos a una instancia.
const MAX_CLAIM: usize = 200_000;

/// Un vínculo de un correo con una entidad de Iurefficient.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailLink {
    /// Tipo de la entidad: `case`, `client`, `lead`, `opportunity`, `ticket`, `task`.
    pub kind: String,
    /// Id de la entidad en la instancia.
    pub id: String,
    /// Nombre visible («241/2026 · Arrendamiento», «Acme Corp.»).
    pub label: String,
    /// Qué se hizo: `activity`, `document`, `comment`, `created`.
    pub how: String,
    /// Id de lo creado en la instancia (actividad, documento, comentario), si lo hay.
    pub remote_ref: Option<String>,
    /// Cuándo.
    pub created: DateTime<Utc>,
    /// Instancia de Iurefficient (`host[:puerto]`) donde vive la entidad. `None` = vínculo de antes
    /// del esquema 8, de la única instancia que había; el motor lo asigna al conectar.
    /// Va al final: postcard lee los campos por posición.
    pub instance: Option<String>,
}

impl EmailLink {
    /// ¿Es de la instancia `instance`? (uno sin instancia es de cualquiera: el de antes).
    pub fn is_from(&self, instance: Option<&str>) -> bool {
        self.instance.is_none() || self.instance.as_deref() == instance
    }
}

/// Clave normalizada de un `Message-ID`: sin `<>` ni espacios, en minúsculas, acotada.
pub fn link_key(message_id: &str) -> String {
    let k = message_id.trim().trim_start_matches('<').trim_end_matches('>').trim().to_lowercase();
    codec::clip(&k, MAX_KEY).to_string()
}

fn clip_link(l: &EmailLink) -> EmailLink {
    EmailLink {
        kind: codec::clip(&l.kind, 32).to_string(),
        id: codec::clip(&l.id, 200).to_string(),
        label: codec::clip(&l.label, MAX_TEXT).to_string(),
        how: codec::clip(&l.how, 32).to_string(),
        remote_ref: l.remote_ref.as_deref().map(|r| codec::clip(r, 200).to_string()),
        created: l.created,
        instance: l.instance.as_deref().map(|i| codec::clip(i, MAX_INSTANCE).to_string()),
    }
}

impl Store {
    /// Vínculos de un mensaje (por `Message-ID`), del más viejo al más nuevo.
    pub fn email_links(&self, message_id: &str) -> Result<Vec<EmailLink>> {
        let key = link_key(message_id);
        if key.is_empty() {
            return Ok(Vec::new());
        }
        let tx = self.db.begin_read()?;
        let t = tx.open_table(EMAIL_LINKS)?;
        match t.get(key.as_str())? {
            Some(g) => codec::decode(g.value()),
            None => Ok(Vec::new()),
        }
    }

    /// Añade un vínculo (si ya había uno con el mismo tipo, id y acción, lo reemplaza).
    pub fn add_email_link(&self, message_id: &str, link: &EmailLink) -> Result<()> {
        let key = link_key(message_id);
        if key.is_empty() {
            return Err(crate::StoreError::Invalid("vínculo sin Message-ID".into()));
        }
        let link = clip_link(link);
        self.write(|tx, _| {
            let mut t = tx.open_table(EMAIL_LINKS)?;
            let mut list: Vec<EmailLink> = match t.get(key.as_str())? {
                Some(g) => codec::decode(g.value()).unwrap_or_default(),
                None => Vec::new(),
            };
            list.retain(|l| {
                !(l.kind == link.kind && l.id == link.id && l.how == link.how && l.instance == link.instance)
            });
            list.push(link);
            let extra = list.len().saturating_sub(MAX_LINKS_PER_MESSAGE);
            list.drain(..extra);
            let bytes = codec::encode(&list)?;
            t.insert(key.as_str(), bytes.as_slice())?;
            Ok(())
        })
    }

    /// Quita los vínculos de un mensaje con una entidad de `instance` (y los de antes, sin
    /// instancia, con ese tipo e id).
    pub fn remove_email_link(&self, message_id: &str, instance: Option<&str>, kind: &str, id: &str) -> Result<()> {
        let key = link_key(message_id);
        self.write(|tx, _| {
            let mut t = tx.open_table(EMAIL_LINKS)?;
            let list: Vec<EmailLink> = match t.get(key.as_str())? {
                Some(g) => codec::decode(g.value()).unwrap_or_default(),
                None => return Ok(()),
            };
            let list: Vec<EmailLink> =
                list.into_iter().filter(|l| !(l.kind == kind && l.id == id && l.is_from(instance))).collect();
            if list.is_empty() {
                t.remove(key.as_str())?;
            } else {
                let bytes = codec::encode(&list)?;
                t.insert(key.as_str(), bytes.as_slice())?;
            }
            Ok(())
        })
    }
}

impl Store {
    /// Asigna a `instance` los vínculos sin instancia (los de antes del esquema 8). Devuelve
    /// cuántos mensajes cambiaron. Idempotente: los que ya tienen instancia no se tocan.
    pub fn claim_email_links(&self, instance: &str) -> Result<usize> {
        let instance = codec::clip(instance.trim(), MAX_INSTANCE).to_string();
        if instance.is_empty() {
            return Err(crate::StoreError::Invalid("instancia vacía".into()));
        }
        self.write(|tx, _| {
            let mut t = tx.open_table(EMAIL_LINKS)?;
            let mut changed = Vec::new();
            for row in t.iter()?.take(MAX_CLAIM) {
                let (k, v) = row?;
                // Un registro ilegible se deja como está.
                let Ok(mut list) = codec::decode::<Vec<EmailLink>>(v.value()) else { continue };
                if list.iter().all(|l| l.instance.is_some()) {
                    continue;
                }
                for l in &mut list {
                    if l.instance.is_none() {
                        l.instance = Some(instance.clone());
                    }
                }
                changed.push((k.value().to_string(), codec::encode(&list)?));
            }
            for (k, bytes) in &changed {
                t.insert(k.as_str(), bytes.as_slice())?;
            }
            Ok(changed.len())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn link(kind: &str, id: &str, how: &str) -> EmailLink {
        EmailLink {
            kind: kind.into(),
            id: id.into(),
            label: format!("{kind} {id}"),
            how: how.into(),
            remote_ref: None,
            created: Utc.with_ymd_and_hms(2026, 10, 26, 10, 0, 0).single().unwrap(),
            instance: Some("2.ds.iurefficient.com".into()),
        }
    }

    fn link_in(instance: Option<&str>, kind: &str, id: &str, how: &str) -> EmailLink {
        EmailLink { instance: instance.map(str::to_string), ..link(kind, id, how) }
    }

    /// F9.4: el mismo caso «241» en dos instancias son dos vínculos; quitar uno no toca el otro.
    #[test]
    fn links_are_per_instance() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(dir.path()).unwrap();
        let (a, b) = (Some("2.ds.iurefficient.com"), Some("7.ds.iurefficient.com"));
        s.add_email_link("m@x", &link_in(a, "case", "241", "document")).unwrap();
        s.add_email_link("m@x", &link_in(b, "case", "241", "document")).unwrap();
        assert_eq!(s.email_links("m@x").unwrap().len(), 2);
        s.remove_email_link("m@x", b, "case", "241").unwrap();
        let l = s.email_links("m@x").unwrap();
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].instance.as_deref(), a);
    }

    /// F9.4: los vínculos de antes (sin instancia) pasan a la instancia conectada, una vez.
    #[test]
    fn legacy_links_are_claimed() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(dir.path()).unwrap();
        s.add_email_link("a@x", &link_in(None, "lead", "7", "activity")).unwrap();
        s.add_email_link("a@x", &link_in(Some("7.ds.iurefficient.com"), "case", "1", "document")).unwrap();
        s.add_email_link("b@x", &link_in(None, "ticket", "9", "comment")).unwrap();
        // Uno viejo se puede quitar desde cualquier instancia.
        s.add_email_link("c@x", &link_in(None, "case", "3", "document")).unwrap();
        s.remove_email_link("c@x", Some("5.ds.iurefficient.com"), "case", "3").unwrap();
        assert!(s.email_links("c@x").unwrap().is_empty());

        assert_eq!(s.claim_email_links("2.ds.iurefficient.com").unwrap(), 2);
        assert_eq!(s.claim_email_links("5.ds.iurefficient.com").unwrap(), 0, "ya no hay sin instancia");
        let a = s.email_links("a@x").unwrap();
        assert_eq!(a[0].instance.as_deref(), Some("2.ds.iurefficient.com"));
        assert_eq!(a[1].instance.as_deref(), Some("7.ds.iurefficient.com"));
        assert_eq!(s.email_links("b@x").unwrap()[0].instance.as_deref(), Some("2.ds.iurefficient.com"));
        assert!(s.claim_email_links("  ").is_err());
    }

    #[test]
    fn links_round_trip_dedupe_and_survive_reopen() {
        let dir = tempfile::tempdir().unwrap();
        {
            let s = Store::open(dir.path()).unwrap();
            assert!(s.email_links("<a@b>").unwrap().is_empty());
            s.add_email_link("<A@B>", &link("lead", "7", "activity")).unwrap();
            s.add_email_link(" a@b ", &link("lead", "7", "activity")).unwrap();
            s.add_email_link("a@b", &link("case", "c1", "document")).unwrap();
            assert_eq!(s.email_links("<a@b>").unwrap().len(), 2);
        }
        let s = Store::open(dir.path()).unwrap();
        let l = s.email_links("a@b").unwrap();
        assert_eq!(l.iter().map(|l| l.kind.as_str()).collect::<Vec<_>>(), ["lead", "case"]);
        let i = Some("2.ds.iurefficient.com");
        s.remove_email_link("a@b", i, "lead", "7").unwrap();
        assert_eq!(s.email_links("a@b").unwrap().len(), 1);
        s.remove_email_link("a@b", i, "case", "c1").unwrap();
        assert!(s.email_links("a@b").unwrap().is_empty());
        assert!(s.add_email_link("  <> ", &link("case", "1", "document")).is_err());
    }

    #[test]
    fn links_are_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(dir.path()).unwrap();
        for i in 0..(MAX_LINKS_PER_MESSAGE + 10) {
            s.add_email_link("x@y", &link("task", &i.to_string(), "created")).unwrap();
        }
        let l = s.email_links("x@y").unwrap();
        assert_eq!(l.len(), MAX_LINKS_PER_MESSAGE);
        assert_eq!(l.last().map(|l| l.id.as_str()), Some("59"));
        let long = "z".repeat(5_000);
        s.add_email_link(&long, &link("case", &long, "document")).unwrap();
        assert_eq!(s.email_links(&long).unwrap().first().map(|l| l.id.len()), Some(200));
    }
}
