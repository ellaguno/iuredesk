//! P.9: abrir el almacén local con la llave del llavero del sistema, cifrándolo o descifrándolo
//! según la preferencia «Cifrar los datos de este equipo» (Ajustes → Privacidad).
//!
//! La conversión ocurre al abrir IureDesk, antes de la ventana (con el almacén cerrado). Reglas:
//! - La llave se genera y se guarda en el llavero (y se relee) **antes** de cifrar nada: sin
//!   llave guardada no se cifra.
//! - Llavero inaccesible (bloqueado tras iniciar sesión): con datos cifrados no se puede abrir y
//!   se dice por qué; sin cifrar, se abre como está y se cifra la próxima vez.
//! - Llave perdida o distinta: los datos no se pueden leer. Se apartan en una carpeta hermana
//!   (`store.locked-<fecha>`), nunca se borran, y se empieza de cero: las cuentas vuelven a
//!   descargar lo suyo. Si la llave vuelve al llavero, esa carpeta se puede recuperar.
//! - Si una conversión falla, el almacén queda como estaba y se abre así.

use std::path::{Path, PathBuf};

use iuredesk_accounts::{LOCAL_SECRETS_ID, SecretPurpose, SecretStore};
use iuredesk_store::{Store, StoreError, StoreKey};

use crate::lang::Text;

/// El almacén abierto y lo que conviene contarle al usuario.
#[derive(Debug)]
pub struct OpenedStore {
    pub store: Store,
    /// Avisos para mostrar al abrir (en el idioma de la interfaz).
    pub notices: Vec<Text>,
}

/// Lo que va a pasar al abrir (para avisar antes de una conversión larga).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingChange {
    None,
    Encrypt,
    Decrypt,
}

/// ¿Hay que convertir el almacén de `dir` para cumplir la preferencia `want`?
pub fn pending_change(dir: &Path, want: bool) -> PendingChange {
    let encrypted = Store::is_encrypted_at(dir);
    let has_data = dir.join("meta.redb").is_file();
    match (want, encrypted) {
        (true, false) if has_data => PendingChange::Encrypt,
        (false, true) => PendingChange::Decrypt,
        _ => PendingChange::None,
    }
}

fn read_key(secrets: &dyn SecretStore) -> Result<Option<StoreKey>, String> {
    match secrets.get(LOCAL_SECRETS_ID, SecretPurpose::StoreKey) {
        Ok(v) => Ok(v.as_deref().and_then(StoreKey::from_hex)),
        Err(e) => Err(e.to_string()),
    }
}

/// Genera una llave, la guarda y comprueba que el llavero la devuelve.
fn new_key(secrets: &dyn SecretStore) -> Result<StoreKey, String> {
    let key = StoreKey::generate().map_err(|e| e.to_string())?;
    secrets.set(LOCAL_SECRETS_ID, SecretPurpose::StoreKey, &key.to_hex()).map_err(|e| e.to_string())?;
    match read_key(secrets)? {
        Some(k) if k == key => Ok(key),
        _ => Err("el llavero no devolvió la llave guardada".into()),
    }
}

fn aside_path(dir: &Path) -> PathBuf {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let mut name = dir.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(format!(".locked-{stamp}"));
    dir.with_file_name(name)
}

fn open_err(e: StoreError) -> Text {
    Text::new(format!("IureDesk could not open your data: {e}"), format!("IureDesk no pudo abrir tus datos: {e}"))
}

/// Abre el almacén de `dir` aplicando la preferencia de cifrado `want`. `progress` recibe
/// (bytes hechos, total) durante una conversión.
pub fn open_store(
    dir: &Path,
    secrets: &dyn SecretStore,
    want: bool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<OpenedStore, Text> {
    let mut notices = Vec::new();
    let encrypted = Store::is_encrypted_at(dir);
    let mut key = match read_key(secrets) {
        Ok(k) => k,
        Err(e) if encrypted => {
            return Err(Text::new(
                format!(
                    "Your local data is encrypted and IureDesk could not read its key from the system keyring ({e}). \
                     Unlock the keyring and open IureDesk again."
                ),
                format!(
                    "Tus datos locales están cifrados y IureDesk no pudo leer su llave del llavero del sistema ({e}). \
                     Desbloquea el llavero y vuelve a abrir IureDesk."
                ),
            ));
        }
        Err(e) => {
            if want {
                notices.push(Text::new(
                    format!("Your local data will be encrypted next time: the system keyring is not available now ({e})."),
                    format!(
                        "Tus datos locales se cifrarán la próxima vez: el llavero del sistema no está disponible ahora ({e})."
                    ),
                ));
            }
            return Store::open(dir).map(|store| OpenedStore { store, notices }).map_err(open_err);
        }
    };

    // Cifrado y sin su llave (o con otra): apartar y empezar de cero.
    if encrypted {
        let usable = match &key {
            Some(k) => !matches!(Store::open_with_key(dir, Some(k)), Err(StoreError::WrongKey)),
            None => false,
        };
        if !usable {
            let aside = aside_path(dir);
            std::fs::rename(dir, &aside).map_err(|e| open_err(e.into()))?;
            let shown = aside.display();
            notices.push(Text::new(
                format!(
                    "The key of your local data is no longer in the system keyring, so IureDesk can't read it. It was \
                     set aside in «{shown}» and your accounts will download their mail and calendars again. Anything \
                     that only existed on this computer stays in that folder."
                ),
                format!(
                    "La llave de tus datos locales ya no está en el llavero del sistema y IureDesk no puede leerlos. Se \
                     apartaron en «{shown}» y tus cuentas volverán a descargar su correo y calendarios. Lo que solo \
                     estaba en este equipo sigue en esa carpeta."
                ),
            ));
            if !want {
                return Store::open(dir).map(|store| OpenedStore { store, notices }).map_err(open_err);
            }
        }
    }
    let encrypted = Store::is_encrypted_at(dir);

    if want && key.is_none() {
        match new_key(secrets) {
            Ok(k) => key = Some(k),
            Err(e) => {
                notices.push(Text::new(
                    format!(
                        "Your local data was not encrypted: the key could not be saved in the system keyring ({e})."
                    ),
                    format!(
                        "Tus datos locales no se cifraron: no se pudo guardar la llave en el llavero del sistema ({e})."
                    ),
                ));
                return Store::open(dir).map(|store| OpenedStore { store, notices }).map_err(open_err);
            }
        }
    }

    match pending_change(dir, want) {
        PendingChange::Encrypt => {
            if let Err(e) = Store::convert(dir, None, key.as_ref(), progress) {
                notices.push(Text::new(
                    format!("Your local data could not be encrypted and stays as it was: {e}"),
                    format!("No se pudieron cifrar tus datos locales y siguen como estaban: {e}"),
                ));
                return Store::open(dir).map(|store| OpenedStore { store, notices }).map_err(open_err);
            }
            notices.push(Text::new("Your local data is now encrypted.", "Tus datos locales ya están cifrados."));
        }
        PendingChange::Decrypt => {
            if let Err(e) = Store::convert(dir, key.as_ref(), None, progress) {
                notices.push(Text::new(
                    format!("Your local data could not be decrypted and stays encrypted: {e}"),
                    format!("No se pudieron descifrar tus datos locales y siguen cifrados: {e}"),
                ));
                return Store::open_with_key(dir, key.as_ref())
                    .map(|store| OpenedStore { store, notices })
                    .map_err(open_err);
            }
            // Ya no hace falta: que no quede una llave huérfana en el llavero.
            let _ = secrets.delete(LOCAL_SECRETS_ID, SecretPurpose::StoreKey);
            key = None;
            notices
                .push(Text::new("Your local data is no longer encrypted.", "Tus datos locales ya no están cifrados."));
        }
        PendingChange::None => {}
    }
    // Un almacén nuevo con la preferencia puesta nace cifrado; sin ella, se abre sin llave.
    let use_key = if want || encrypted { key.as_ref() } else { None };
    Store::open_with_key(dir, use_key).map(|store| OpenedStore { store, notices }).map_err(open_err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use iuredesk_accounts::MemoryStore;

    fn put(store: &Store) {
        let f = store
            .put_folder(&iuredesk_model::Folder {
                account: iuredesk_model::AccountId(1),
                name: "INBOX".into(),
                remote_path: "INBOX".into(),
                role: iuredesk_model::FolderRole::Inbox,
                ..Default::default()
            })
            .unwrap();
        let env = iuredesk_model::MessageEnvelope {
            folder: f,
            subject: "Hola".into(),
            date: chrono::Utc::now(),
            ..Default::default()
        };
        store.put_message(env, b"x").unwrap();
    }

    #[test]
    fn new_store_with_pref_is_born_encrypted() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        let secrets = MemoryStore::default();
        let o = open_store(&root, &secrets, true, &mut |_, _| {}).unwrap();
        assert!(o.store.is_encrypted() && o.notices.is_empty());
        assert!(secrets.get(LOCAL_SECRETS_ID, SecretPurpose::StoreKey).unwrap().is_some());
        drop(o);
        // Sin la preferencia: nada cambia en un almacén nuevo sin cifrar.
        let other = dir.path().join("other");
        assert!(!open_store(&other, &secrets, false, &mut |_, _| {}).unwrap().store.is_encrypted());
    }

    #[test]
    fn pref_on_encrypts_and_off_decrypts_existing_data() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        let secrets = MemoryStore::default();
        put(&open_store(&root, &secrets, false, &mut |_, _| {}).unwrap().store);
        assert_eq!(pending_change(&root, true), PendingChange::Encrypt);
        let o = open_store(&root, &secrets, true, &mut |_, _| {}).unwrap();
        assert!(o.store.is_encrypted());
        assert_eq!(o.store.stats().unwrap().messages, 1);
        assert_eq!(o.notices.len(), 1);
        drop(o);
        // Abrir otra vez: nada que convertir.
        assert_eq!(pending_change(&root, true), PendingChange::None);
        assert!(open_store(&root, &secrets, true, &mut |_, _| {}).unwrap().notices.is_empty());

        assert_eq!(pending_change(&root, false), PendingChange::Decrypt);
        let o = open_store(&root, &secrets, false, &mut |_, _| {}).unwrap();
        assert!(!o.store.is_encrypted());
        assert_eq!(o.store.stats().unwrap().messages, 1);
        assert!(secrets.get(LOCAL_SECRETS_ID, SecretPurpose::StoreKey).unwrap().is_none(), "llave huérfana");
    }

    #[test]
    fn lost_key_sets_data_aside_and_starts_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        let secrets = MemoryStore::default();
        put(&open_store(&root, &secrets, true, &mut |_, _| {}).unwrap().store);
        secrets.delete(LOCAL_SECRETS_ID, SecretPurpose::StoreKey).unwrap();
        let o = open_store(&root, &secrets, true, &mut |_, _| {}).unwrap();
        assert!(o.store.is_encrypted());
        assert_eq!(o.store.stats().unwrap().messages, 0);
        assert_eq!(o.notices.len(), 1);
        let aside: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("store.locked-"))
            .collect();
        assert_eq!(aside.len(), 1, "los datos se apartan, no se borran");
        assert!(aside[0].path().join("meta.redb").is_file());
    }

    /// Llavero que falla (bloqueado).
    struct Broken;
    impl SecretStore for Broken {
        fn get(&self, _: &str, _: SecretPurpose) -> Result<Option<String>, iuredesk_accounts::Error> {
            Err(iuredesk_accounts::Error::Keyring("bloqueado".into()))
        }
        fn set(&self, _: &str, _: SecretPurpose, _: &str) -> Result<(), iuredesk_accounts::Error> {
            Err(iuredesk_accounts::Error::Keyring("bloqueado".into()))
        }
        fn delete(&self, _: &str, _: SecretPurpose) -> Result<(), iuredesk_accounts::Error> {
            Ok(())
        }
    }

    #[test]
    fn locked_keyring_never_loses_data() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        // Sin cifrar: abre como está y avisa que cifrará después.
        put(&Store::open(&root).unwrap());
        let o = open_store(&root, &Broken, true, &mut |_, _| {}).unwrap();
        assert!(!o.store.is_encrypted() && o.notices.len() == 1);
        drop(o);
        // Cifrado: no abre, explica por qué y no aparta nada.
        let secrets = MemoryStore::default();
        drop(open_store(&root, &secrets, true, &mut |_, _| {}).unwrap());
        let err = open_store(&root, &Broken, true, &mut |_, _| {}).unwrap_err();
        assert!(err.es.contains("Desbloquea el llavero"), "{}", err.es);
        assert!(root.join("meta.redb").is_file());
    }
}
