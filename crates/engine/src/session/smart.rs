//! P.7: carpetas inteligentes (PLAN.md §6: «búsqueda instantánea con carpetas inteligentes
//! (búsquedas guardadas)»).
//!
//! Una carpeta inteligente es una búsqueda con nombre (`de:ana tiene:adjunto`, `es:no-leído
//! en:entrada`…), guardada en las preferencias. Se ve en el panel de carpetas, con sus no leídos,
//! y al abrirla la lista es el resultado de esa búsqueda, siempre al día (se vuelve a buscar en
//! segundo plano). Guardar, renombrar y borrar se deshacen. Por comando, sin diálogos:
//! `mail.save_search:<nombre>`, `mail.rename_smart:<id>:<nombre>`, `mail.delete_smart:<id>`.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::{FolderSel, Inverse, JobOutput, Notice, Outcome, Session};
use crate::lang::Text;
use crate::{EngineError, Result};

/// Carpetas inteligentes como máximo.
pub const MAX_SMART: usize = 50;
/// Largo máximo del nombre y de la búsqueda.
pub const MAX_SMART_NAME: usize = 80;
pub const MAX_SMART_QUERY: usize = 1_000;
/// Cada cuánto se recuentan los no leídos aunque no haya cambiado nada.
const RECOUNT: Duration = Duration::from_secs(30);
/// Resultados que se cuentan como máximo (más se muestra como ese tope).
const COUNT_LIMIT: usize = 9_999;

/// Una búsqueda guardada.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmartFolder {
    /// Id estable (no se reutiliza mientras exista).
    pub id: u32,
    /// Nombre visible.
    pub name: String,
    /// Búsqueda, en el lenguaje de la barra (`de:`, `tiene:adjunto`, `in:inbox`…).
    pub query: String,
}

/// Deshacer de las carpetas inteligentes: vuelve la lista tal cual estaba.
#[derive(Clone, Debug)]
pub(crate) struct SmartUndo {
    pub(crate) before: Vec<SmartFolder>,
}

/// Recuento de no leídos en caché: (cuándo, generación de la lista, cifra).
#[derive(Default)]
pub(crate) struct SmartCounts {
    pub(crate) counts: std::collections::HashMap<u32, (Instant, u64, u64)>,
    pub(crate) pending: std::collections::HashSet<u32>,
}

fn clip(s: &str, max: usize) -> String {
    s.trim().chars().take(max).collect::<String>().trim().to_string()
}

impl Session {
    /// Las carpetas inteligentes, en su orden.
    pub fn smart_folders(&self) -> &[SmartFolder] {
        &self.prefs.smart_folders
    }

    /// Una carpeta inteligente.
    pub fn smart_folder(&self, id: u32) -> Option<&SmartFolder> {
        self.prefs.smart_folders.iter().find(|s| s.id == id)
    }

    /// La búsqueda que hace la lista ahora (con el alcance de la carpeta abierta); vacía si no se
    /// está buscando. Es lo que guarda [`Session::save_search`].
    pub fn effective_search(&self) -> String {
        let q = self.search.trim();
        if q.is_empty() {
            return String::new();
        }
        clip(&format!("{}{q}", self.search_scope()), MAX_SMART_QUERY)
    }

    fn smart_changed(&mut self, before: Vec<SmartFolder>, text: Text) {
        self.save_prefs();
        self.smart_counts.counts.clear();
        self.push_undo(text, vec![(Inverse::Smart(Box::new(SmartUndo { before })), None)]);
    }

    /// Guarda la búsqueda actual como carpeta inteligente con ese nombre y la abre.
    pub fn save_search(&mut self, name: &str) -> Result<Outcome> {
        let query = self.effective_search();
        if query.is_empty() {
            return Ok(Outcome::Notice(Notice::info(
                "Search for something first; then save it as a smart folder.",
                "Primero busca algo; luego guárdalo como carpeta inteligente.",
            )));
        }
        self.add_smart(name, &query)
    }

    /// Crea una carpeta inteligente con esa búsqueda y la abre (con deshacer).
    pub fn add_smart(&mut self, name: &str, query: &str) -> Result<Outcome> {
        let name = clip(name, MAX_SMART_NAME);
        let query = clip(query, MAX_SMART_QUERY);
        if name.is_empty() || query.is_empty() {
            return Ok(Outcome::Notice(Notice::info(
                "A smart folder needs a name and a search.",
                "Una carpeta inteligente necesita un nombre y una búsqueda.",
            )));
        }
        if self.prefs.smart_folders.len() >= MAX_SMART {
            return Ok(Outcome::Notice(Notice::info(
                format!("You can have up to {MAX_SMART} smart folders."),
                format!("Puedes tener hasta {MAX_SMART} carpetas inteligentes."),
            )));
        }
        let before = self.prefs.smart_folders.clone();
        let id = before.iter().map(|s| s.id).max().unwrap_or(0).saturating_add(1);
        self.prefs.smart_folders.push(SmartFolder { id, name: name.clone(), query });
        let text =
            Text::new(format!("Smart folder \"{name}\" saved"), format!("Carpeta inteligente «{name}» guardada"));
        self.smart_changed(before, text.clone());
        self.select_folder(FolderSel::Smart(id));
        Ok(Outcome::Notice(Notice { undo: true, ..Notice::success(text.en, text.es) }))
    }

    /// Cambia el nombre (con deshacer).
    pub fn rename_smart(&mut self, id: u32, name: &str) -> Result<Outcome> {
        let name = clip(name, MAX_SMART_NAME);
        if name.is_empty() {
            return Ok(Outcome::Notice(Notice::info("Type a name.", "Escribe un nombre.")));
        }
        let before = self.prefs.smart_folders.clone();
        let Some(s) = self.prefs.smart_folders.iter_mut().find(|s| s.id == id) else {
            return Err(EngineError::NoSelection);
        };
        if s.name == name {
            return Ok(Outcome::Done);
        }
        s.name = name.clone();
        let text = Text::new(format!("Renamed to \"{name}\""), format!("Renombrada a «{name}»"));
        self.smart_changed(before, text.clone());
        Ok(Outcome::Notice(Notice { undo: true, ..Notice::success(text.en, text.es) }))
    }

    /// Borra la carpeta inteligente (los correos no se tocan; con deshacer).
    pub fn delete_smart(&mut self, id: u32) -> Result<Outcome> {
        let before = self.prefs.smart_folders.clone();
        let Some(s) = before.iter().find(|s| s.id == id).cloned() else {
            return Err(EngineError::NoSelection);
        };
        self.prefs.smart_folders.retain(|x| x.id != id);
        let text = Text::new(
            format!("Smart folder \"{}\" deleted", s.name),
            format!("Carpeta inteligente «{}» eliminada", s.name),
        );
        self.smart_changed(before, text.clone());
        if self.folder == FolderSel::Smart(id) {
            self.select_folder(FolderSel::default());
        }
        Ok(Outcome::Notice(Notice { undo: true, ..Notice::success(text.en, text.es) }))
    }

    pub(crate) fn undo_smart(&mut self, u: SmartUndo) {
        self.prefs.smart_folders = u.before;
        self.smart_counts.counts.clear();
        self.save_prefs();
        if let FolderSel::Smart(id) = self.folder
            && self.smart_folder(id).is_none()
        {
            self.folder = FolderSel::default();
        }
    }

    /// No leídos de una carpeta inteligente (en caché; se recuentan en segundo plano cuando la
    /// lista cambió o pasaron [`RECOUNT`]). 0 mientras no hay cifra.
    pub fn smart_unread(&mut self, id: u32) -> u64 {
        let Some(query) = self.smart_folder(id).map(|s| s.query.clone()) else { return 0 };
        let generation = self.generation;
        let cached = self.smart_counts.counts.get(&id).copied();
        let fresh = cached.is_some_and(|(at, g, _)| g == generation && at.elapsed() < RECOUNT);
        if !fresh && !self.smart_counts.pending.contains(&id) {
            self.smart_counts.pending.insert(id);
            let store = std::sync::Arc::clone(&self.store);
            let hidden = self.prefs.hidden_accounts.clone();
            self.bg.spawn_blocking(move || {
                let q = format!("{query} is:unread");
                let count = store
                    .search(&q, COUNT_LIMIT)
                    .map(|v| v.iter().filter(|e| !hidden.contains(&e.account.0)).count())
                    .unwrap_or(0);
                JobOutput::Engine(super::EngineJob::SmartCount {
                    id,
                    generation,
                    count: u64::try_from(count).unwrap_or(u64::MAX),
                })
            });
        }
        cached.map_or(0, |(_, _, n)| n)
    }

    pub(crate) fn on_smart_count(&mut self, id: u32, generation: u64, count: u64) {
        self.smart_counts.pending.remove(&id);
        self.smart_counts.counts.insert(id, (Instant::now(), generation, count));
    }

    /// `mail.save_search:<nombre>`, `mail.rename_smart:<id>:<nombre>`, `mail.delete_smart:<id>`
    /// (paleta, CLI, MCP; sin diálogos).
    pub(crate) fn run_smart_command(&mut self, base: &str, arg: Option<&str>) -> Result<Outcome> {
        let (first, rest) = match arg.and_then(|a| a.split_once(':')) {
            Some((a, b)) => (a, Some(b)),
            None => (arg.unwrap_or_default(), None),
        };
        let id = first.trim().parse::<u32>().ok();
        match (base, arg, id, rest) {
            ("mail.save_search", Some(name), _, _) if !name.trim().is_empty() => self.save_search(name),
            ("mail.rename_smart", _, Some(id), Some(name)) => self.rename_smart(id, name),
            ("mail.delete_smart", _, Some(id), _) => self.delete_smart(id),
            _ => Ok(Outcome::Notice(Notice::info(
                "Search for something and choose «Save as smart folder»; right-click a smart folder to rename or delete it.",
                "Busca algo y elige «Guardar como carpeta inteligente»; con clic derecho en una carpeta inteligente la renombras o la borras.",
            ))),
        }
    }
}
