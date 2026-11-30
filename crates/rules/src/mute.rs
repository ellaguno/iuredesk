//! UX-28: conversaciones silenciadas («Silenciar», como en Gmail). Lo que llega después a una
//! conversación silenciada se marca como leído, se archiva y no avisa. La conversación se
//! reconoce por los `Message-ID` de sus mensajes: un correo nuevo la continúa si su
//! `In-Reply-To` o alguna de sus `References` está entre ellos (los `ThreadId` locales cambian
//! al reconstruir el almacén; los `Message-ID` no).

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use iuredesk_model::MessageEnvelope;
use iuredesk_store::Store;
use serde::{Deserialize, Serialize};

use crate::book;
use crate::error::Result;

/// Clave de las conversaciones silenciadas.
pub const MUTE_KEY: &str = "rules/muted";
/// Conversaciones silenciadas como mucho (se olvidan las más viejas).
pub const MAX_MUTED: usize = 2_000;
/// `Message-ID` recordados por conversación (los más recientes).
pub const MAX_IDS: usize = 200;
/// Largo máximo de un `Message-ID` que se guarda.
const MAX_ID_LEN: usize = 998;

/// Una conversación silenciada.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Muted {
    /// `Message-ID` de sus mensajes, sin `<>`.
    pub ids: Vec<String>,
    /// Asunto (para mostrarla).
    pub subject: String,
    /// Desde cuándo.
    pub since: DateTime<Utc>,
}

/// Conversaciones silenciadas.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MuteBook {
    /// Entradas, de la más vieja a la más reciente.
    pub items: Vec<Muted>,
}

/// `Message-ID` sin `<>` ni espacios; vacío o demasiado largo → `None`.
fn clean(id: &str) -> Option<String> {
    let t = id.trim().trim_start_matches('<').trim_end_matches('>').trim();
    (!t.is_empty() && t.len() <= MAX_ID_LEN).then(|| t.to_string())
}

/// Los `Message-ID` que unen un mensaje a su conversación: el propio, `In-Reply-To` y `References`.
fn links(env: &MessageEnvelope) -> impl Iterator<Item = String> + '_ {
    env.message_id
        .iter()
        .chain(env.in_reply_to.iter())
        .chain(env.references.iter())
        .take(MAX_IDS)
        .filter_map(|s| clean(s))
}

impl MuteBook {
    /// Lee.
    pub fn load(store: &Store) -> MuteBook {
        book::load(store, MUTE_KEY).unwrap_or_default()
    }

    /// Guarda.
    pub fn save(&self, store: &Store) -> Result<()> {
        book::save(store, MUTE_KEY, self)
    }

    /// `true` si no hay ninguna.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Posición de la conversación a la que pertenece el mensaje, si está silenciada.
    pub fn find(&self, env: &MessageEnvelope) -> Option<usize> {
        let mine: HashSet<String> = links(env).collect();
        if mine.is_empty() {
            return None;
        }
        self.items.iter().position(|m| m.ids.iter().any(|i| mine.contains(i)))
    }

    /// Silencia la conversación de estos mensajes (los de una misma conversación). Si ya lo
    /// estaba, suma lo que falte. `false` si ninguno tiene `Message-ID` (no se podría reconocer).
    pub fn mute(&mut self, envs: &[MessageEnvelope], now: DateTime<Utc>) -> bool {
        let mut ids: Vec<String> = Vec::new();
        for e in envs {
            for i in links(e) {
                if !ids.contains(&i) {
                    ids.push(i);
                }
            }
        }
        if ids.is_empty() {
            return false;
        }
        let pos = envs.iter().find_map(|e| self.find(e));
        let subject = envs.first().map(|e| e.subject.clone()).unwrap_or_default();
        let entry = match pos {
            Some(p) => self.items.remove(p),
            None => Muted { ids: Vec::new(), subject, since: now },
        };
        let mut entry = entry;
        for i in ids {
            if !entry.ids.contains(&i) {
                entry.ids.push(i);
            }
        }
        let extra = entry.ids.len().saturating_sub(MAX_IDS);
        entry.ids.drain(..extra);
        self.items.push(entry);
        let extra = self.items.len().saturating_sub(MAX_MUTED);
        self.items.drain(..extra);
        true
    }

    /// Recuerda un mensaje que llegó a una conversación silenciada (para reconocer lo que siga
    /// aunque las `References` vengan recortadas).
    pub fn extend(&mut self, pos: usize, env: &MessageEnvelope) {
        if let Some(m) = self.items.get_mut(pos) {
            for i in links(env) {
                if !m.ids.contains(&i) {
                    m.ids.push(i);
                }
            }
            let extra = m.ids.len().saturating_sub(MAX_IDS);
            m.ids.drain(..extra);
        }
    }

    /// Quita el silencio de la conversación de este mensaje; devuelve la entrada quitada.
    pub fn unmute(&mut self, env: &MessageEnvelope) -> Option<Muted> {
        let p = self.find(env)?;
        Some(self.items.remove(p))
    }

    /// Vuelve a poner una entrada quitada (deshacer).
    pub fn restore(&mut self, m: Muted) {
        self.items.retain(|x| x.ids != m.ids);
        self.items.push(m);
        let extra = self.items.len().saturating_sub(MAX_MUTED);
        self.items.drain(..extra);
    }

    /// Quita la entrada con exactamente estos `Message-ID` (deshacer «Silenciar»).
    pub fn remove_ids(&mut self, ids: &[String]) {
        self.items.retain(|x| x.ids != ids);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iuredesk_model::MessageId;

    fn env(id: u64, msgid: &str, reply_to: Option<&str>, refs: &[&str]) -> MessageEnvelope {
        MessageEnvelope {
            id: MessageId(id),
            message_id: Some(format!("<{msgid}>")),
            in_reply_to: reply_to.map(|r| format!("<{r}>")),
            references: refs.iter().map(|r| format!("<{r}>")).collect(),
            subject: "Hilo ruidoso".into(),
            ..Default::default()
        }
    }

    #[test]
    fn mute_recognizes_followups_and_unmutes() {
        let mut b = MuteBook::default();
        let a = env(1, "a@x", None, &[]);
        let r = env(2, "b@x", Some("a@x"), &["a@x"]);
        assert!(b.mute(&[a.clone(), r], Utc::now()));
        assert_eq!(b.items.len(), 1);
        // Una respuesta que solo cita al primero, otra que solo trae In-Reply-To.
        let c = env(3, "c@y", None, &["a@x"]);
        assert_eq!(b.find(&c), Some(0));
        b.extend(0, &c);
        let d = env(4, "d@z", Some("c@y"), &[]);
        assert_eq!(b.find(&d), Some(0), "se reconoce por lo que llegó después");
        // Otra conversación no.
        assert_eq!(b.find(&env(5, "e@w", Some("otro@w"), &["otro@w"])), None);
        // Volver a silenciar no duplica.
        assert!(b.mute(std::slice::from_ref(&a), Utc::now()));
        assert_eq!(b.items.len(), 1);
        let m = b.unmute(&d).unwrap();
        assert!(b.is_empty());
        b.restore(m.clone());
        assert_eq!(b.find(&a), Some(0));
        b.remove_ids(&m.ids);
        assert!(b.is_empty());
    }

    #[test]
    fn without_message_id_nothing_is_muted() {
        let mut b = MuteBook::default();
        let mut e = env(1, "a@x", None, &[]);
        e.message_id = Some("  <>  ".into());
        assert!(!b.mute(std::slice::from_ref(&e), Utc::now()));
        assert_eq!(b.find(&e), None);
    }

    #[test]
    fn bounded() {
        let mut b = MuteBook::default();
        for k in 0..MAX_MUTED + 5 {
            assert!(b.mute(&[env(k as u64, &format!("m{k}@x"), None, &[])], Utc::now()));
        }
        assert_eq!(b.items.len(), MAX_MUTED);
        let refs: Vec<String> = (0..MAX_IDS + 50).map(|k| format!("r{k}@x")).collect();
        let refs: Vec<&str> = refs.iter().map(String::as_str).collect();
        let mut b = MuteBook::default();
        assert!(b.mute(&[env(1, "a@x", None, &refs)], Utc::now()));
        assert!(b.items[0].ids.len() <= MAX_IDS);
    }

    proptest::proptest! {
        #[test]
        fn hostile_ids_never_panic(ids in proptest::collection::vec("\\PC{0,40}", 0..30)) {
            let mut e = env(1, "a@x", None, &[]);
            e.references = ids.clone();
            e.in_reply_to = ids.first().cloned();
            let mut b = MuteBook::default();
            let _ = b.mute(std::slice::from_ref(&e), Utc::now());
            let _ = b.find(&e);
            b.extend(0, &e);
            proptest::prop_assert!(b.items.iter().all(|m| m.ids.len() <= MAX_IDS));
        }
    }
}
