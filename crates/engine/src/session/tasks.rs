//! Tareas en vivo (F7.1): las ediciones van por `pim-sync` (local primero + cola), así llegan a
//! CalDAV `VTODO`, Microsoft To Do o Google Tasks. Las listas solo locales y la de Iurefficient
//! (que tiene su propio camino por `connect`) se escriben directo en el almacén.

use iuredesk_model::{EventTime, Task, TaskId, TaskList, TaskListId, TaskStatus};
use iuredesk_store::PimRef;

use super::{Inverse, Notice, NoticeKind, Outcome, Session, store_err};
use crate::lang::Text;
use crate::{EngineError, Result};

/// Largo máximo del título de una tarea nueva.
const MAX_TASK_TITLE: usize = 1_000;
/// Largo máximo de las notas de una tarea.
const MAX_TASK_NOTES: usize = 64 * 1024;

/// De dónde es una lista de tareas (UX-6: qué se puede editar).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TaskSource {
    /// Solo en este equipo.
    Local,
    /// CalDAV `VTODO` (iCloud, Fastmail, Nextcloud…).
    CalDav,
    /// Microsoft To Do (Graph).
    MicrosoftToDo,
    /// Google Tasks (`tasks/v1`).
    GoogleTasks,
    /// Tareas de Iurefficient (por `connect`).
    Iurefficient,
}

impl TaskSource {
    /// Nombre para los avisos («Google Tasks no guarda…»).
    pub fn label(self) -> &'static str {
        match self {
            TaskSource::Local => crate::lang::pick("This computer", "Este equipo"),
            TaskSource::CalDav => "CalDAV",
            TaskSource::MicrosoftToDo => "Microsoft To Do",
            TaskSource::GoogleTasks => "Google Tasks",
            TaskSource::Iurefficient => "Iurefficient",
        }
    }
}

/// Campos que la fuente de una lista sabe guardar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskCaps {
    pub source: TaskSource,
    /// Se puede cambiar desde aquí (Iurefficient: con sesión).
    pub editable: bool,
    /// Vencimiento con hora (si no, solo la fecha).
    pub due_time: bool,
    pub start: bool,
    pub priority: bool,
    pub reminder: bool,
    pub recurrence: bool,
    /// Mover a otra lista de la misma cuenta.
    pub move_list: bool,
    /// S1.34: estados «en curso» y «cancelada» (Google Tareas solo tiene pendiente y terminada).
    pub in_progress: bool,
}

impl Session {
    /// ¿La lista se sincroniza por `pim-sync`?
    fn task_list_synced(&self, list: TaskListId) -> bool {
        !self.is_iure_task(list) && self.store.get_task_list(list).ok().flatten().is_some_and(|l| l.account.is_some())
    }

    /// Guarda una tarea por el camino que le toca. Devuelve su id.
    pub(crate) fn write_task(&mut self, t: &Task) -> Result<TaskId> {
        if self.is_iure_task(t.list) {
            let old = self.store.get_task(t.id).map_err(store_err)?;
            let id = self.store.put_task(t).map_err(store_err)?;
            if let Some(old) = old {
                self.iure_task_changed(&old, t);
            }
            return Ok(id);
        }
        if !self.task_list_synced(t.list) {
            return self.store.put_task(t).map_err(store_err);
        }
        let r = match &self.pim.handle {
            Some(h) => h.save_task(t),
            None => iuredesk_pim_sync::ops::save_task(&self.store, t),
        };
        r.map_err(|e| EngineError::Store(e.to_string()))
    }

    /// Deshacer: deja la tarea como estaba.
    pub(crate) fn restore_task(&mut self, t: &Task) -> Result<()> {
        self.write_task(t).map(|_| ())
    }

    /// Tarea nueva en `list` (con deshacer).
    pub fn add_task(&mut self, list: TaskListId, summary: &str) -> Result<Outcome> {
        let summary: String = summary.trim().chars().take(MAX_TASK_TITLE).collect();
        if summary.is_empty() {
            return Ok(Outcome::Done);
        }
        if self.store.get_task_list(list).map_err(store_err)?.is_none() {
            return Err(EngineError::Invalid("lista inexistente".into()));
        }
        let t = Task { list, summary, created: Some(self.now()), ..Default::default() };
        let id = self.write_task(&t)?;
        self.data_gen = self.data_gen.wrapping_add(1);
        self.push_undo(Text::new("Task added", "Tarea agregada"), vec![(Inverse::TaskAdded(id), None)]);
        Ok(Outcome::Done)
    }

    /// Borra una tarea (con deshacer).
    pub fn delete_task(&mut self, id: TaskId) -> Result<Outcome> {
        let t = self.store.get_task(id).map_err(store_err)?.ok_or(EngineError::NoSelection)?;
        self.remove_task(&t)?;
        self.data_gen = self.data_gen.wrapping_add(1);
        let text = Text::new(format!("Task \"{}\" deleted", t.summary), format!("Tarea «{}» eliminada", t.summary));
        self.push_undo(text.clone(), vec![(Inverse::TaskDeleted(Box::new(t)), None)]);
        Ok(Outcome::Notice(Notice { kind: NoticeKind::Success, text, undo: true, secs: None }))
    }

    fn remove_task(&mut self, t: &Task) -> Result<()> {
        if !self.task_list_synced(t.list) {
            return self.store.delete_task(t.id).map_err(store_err);
        }
        let r = match &self.pim.handle {
            Some(h) => h.delete_task(t.id),
            None => iuredesk_pim_sync::ops::delete_task(&self.store, t.id),
        };
        r.map_err(|e| EngineError::Store(e.to_string()))
    }

    /// Deshacer un alta.
    pub(crate) fn undo_task_added(&mut self, id: TaskId) -> Result<()> {
        if let Some(t) = self.store.get_task(id).map_err(store_err)? {
            self.remove_task(&t)?;
        }
        self.data_gen = self.data_gen.wrapping_add(1);
        Ok(())
    }

    /// Deshacer un borrado: vuelve como tarea nueva (el servidor ya pudo borrarla).
    pub(crate) fn undo_task_deleted(&mut self, mut t: Task) -> Result<()> {
        let _ = self.store.delete_raw_object(PimRef::Task(t.id));
        t.remote_id = None;
        t.etag = None;
        self.write_task(&t)?;
        self.data_gen = self.data_gen.wrapping_add(1);
        Ok(())
    }

    /// Una tarea (UX-6: el editor la abre por id).
    pub fn task(&self, id: TaskId) -> Option<Task> {
        self.store.get_task(id).ok().flatten()
    }

    /// De dónde es una lista de tareas.
    pub fn task_source(&self, list: TaskListId) -> TaskSource {
        if self.is_iure_task(list) {
            return TaskSource::Iurefficient;
        }
        let Some(l) = self.store.get_task_list(list).ok().flatten() else { return TaskSource::Local };
        if l.account.is_none() || l.remote_path.is_empty() {
            return TaskSource::Local;
        }
        let p = l.remote_path.as_str();
        if p.starts_with(iuredesk_pim_sync::GOOGLE_TASKS_LIST_PREFIX) {
            TaskSource::GoogleTasks
        } else if p.starts_with('/') || p.contains("://") {
            TaskSource::CalDav
        } else {
            TaskSource::MicrosoftToDo
        }
    }

    /// Qué campos puede guardar la fuente de una lista (lo demás se ve deshabilitado, con el
    /// motivo).
    pub fn task_caps(&self, list: TaskListId) -> TaskCaps {
        let source = self.task_source(list);
        let all = TaskCaps {
            source,
            editable: true,
            due_time: true,
            start: true,
            priority: true,
            reminder: true,
            recurrence: true,
            move_list: true,
            in_progress: true,
        };
        match source {
            TaskSource::Local => all,
            TaskSource::CalDav => all,
            TaskSource::MicrosoftToDo => TaskCaps { due_time: false, ..all },
            TaskSource::GoogleTasks => TaskCaps {
                due_time: false,
                start: false,
                priority: false,
                reminder: false,
                recurrence: false,
                in_progress: false,
                ..all
            },
            TaskSource::Iurefficient => TaskCaps {
                editable: self.iure_can_write(),
                due_time: false,
                reminder: false,
                recurrence: false,
                move_list: false,
                ..all
            },
        }
    }

    /// Listas a las que se puede mover una tarea: las de la misma cuenta y el mismo tipo.
    pub fn task_move_targets(&self, list: TaskListId) -> Vec<TaskList> {
        let caps = self.task_caps(list);
        let Some(cur) = self.store.get_task_list(list).ok().flatten() else { return Vec::new() };
        if !caps.move_list {
            return vec![cur];
        }
        self.task_lists()
            .into_iter()
            .filter(|l| l.id == list || (l.account == cur.account && self.task_source(l.id) == caps.source))
            .collect()
    }

    /// Guarda lo editado en el editor de tareas (con deshacer). Lo que la fuente no admite se deja
    /// como estaba; cambiar de lista mueve la tarea (borrar + crear en la otra).
    pub fn save_task_edit(&mut self, edited: Task) -> Result<Outcome> {
        let old = self.store.get_task(edited.id).map_err(store_err)?.ok_or(EngineError::NoSelection)?;
        let caps = self.task_caps(old.list);
        if !caps.editable {
            return Ok(Outcome::Notice(Notice::error(Text::new(
                "Iurefficient is not connected: change this task there.",
                "Iurefficient no está conectado: cambia esta tarea allá.",
            ))));
        }
        let mut new = edited;
        new.summary = new.summary.trim().chars().take(MAX_TASK_TITLE).collect();
        if new.summary.is_empty() {
            return Ok(Outcome::Notice(Notice::error(Text::new(
                "A task needs a title.",
                "Una tarea necesita título.",
            ))));
        }
        new.description = new.description.chars().take(MAX_TASK_NOTES).collect();
        new.rrule = new.rrule.trim().trim_start_matches("RRULE:").chars().take(1_024).collect();
        let day = |d: &Option<EventTime>| d.as_ref().map(iuredesk_pim_sync::map::ical::date_of);
        if !caps.due_time {
            new.due = day(&new.due).map(EventTime::Date);
            if day(&old.due) == day(&new.due) {
                new.due = old.due.clone();
            }
        }
        if !caps.start {
            new.start = old.start.clone();
        }
        if !caps.priority {
            new.priority = old.priority;
        }
        if !caps.reminder {
            new.reminder = old.reminder;
        }
        if !caps.recurrence {
            new.rrule = old.rrule.clone();
        }
        let targets = self.task_move_targets(old.list);
        if !targets.iter().any(|l| l.id == new.list) {
            new.list = old.list;
        }
        // Terminada / pendiente.
        let done = new.status == TaskStatus::Completed || new.completed.is_some();
        if done && !old.is_done() {
            new.status = TaskStatus::Completed;
            new.completed = Some(self.now());
            new.percent_complete = 100;
        } else if !done && old.is_done() {
            new.status = TaskStatus::NeedsAction;
            new.completed = None;
            new.percent_complete = 0;
        }
        // Lo que no se edita aquí no cambia.
        new.uid = old.uid.clone();
        new.remote_id = old.remote_id.clone();
        new.etag = old.etag.clone();
        new.created = old.created;
        new.updated = old.updated;
        if new == old {
            return Ok(Outcome::Done);
        }
        if new.list != old.list {
            self.remove_task(&old)?;
            new.id = TaskId::UNASSIGNED;
            new.remote_id = None;
            new.etag = None;
            if matches!(caps.source, TaskSource::GoogleTasks | TaskSource::MicrosoftToDo) {
                // El `UID` de esas fuentes es el id remoto: la copia recibe el suyo.
                new.uid = String::new();
            }
            let id = self.write_task(&new)?;
            self.data_gen = self.data_gen.wrapping_add(1);
            let moved = Text::new(format!("Task \"{}\" moved", new.summary), format!("Tarea «{}» movida", new.summary));
            self.push_undo(
                moved.clone(),
                vec![(Inverse::TaskAdded(id), None), (Inverse::TaskDeleted(Box::new(old)), None)],
            );
            return Ok(Outcome::Notice(Notice { kind: NoticeKind::Success, text: moved, undo: true, secs: None }));
        }
        let text = Text::new(format!("Task \"{}\" saved", new.summary), format!("Tarea «{}» guardada", new.summary));
        self.write_task(&new)?;
        self.data_gen = self.data_gen.wrapping_add(1);
        self.push_undo(text.clone(), vec![(Inverse::Task(Box::new(old)), None)]);
        Ok(Outcome::Notice(Notice { kind: NoticeKind::Success, text, undo: true, secs: None }))
    }

    /// S1.34: cambia el estado de una tarea (el tablero: arrastrarla a otra columna), con deshacer.
    /// Pone también su avance y la fecha de terminada. Las listas sin «en curso» ni «cancelada»
    /// (Google Tareas) lo explican en vez de perder el estado al sincronizar.
    pub fn set_task_status(&mut self, id: TaskId, status: TaskStatus) -> Result<Outcome> {
        let old = self.store.get_task(id).map_err(store_err)?.ok_or(EngineError::NoSelection)?;
        if old.status == status && (status == TaskStatus::Completed) == old.is_done() {
            return Ok(Outcome::Done);
        }
        let caps = self.task_caps(old.list);
        if !caps.editable {
            return Ok(Outcome::Notice(Notice::error(Text::new(
                "Iurefficient is not connected: change this task there.",
                "Iurefficient no está conectado: cambia esta tarea allá.",
            ))));
        }
        if !caps.in_progress && matches!(status, TaskStatus::InProcess | TaskStatus::Cancelled) {
            return Ok(Outcome::Notice(Notice::error(Text::new(
                "Google Tasks only knows pending and done.",
                "Google Tareas solo distingue pendiente y terminada.",
            ))));
        }
        let mut new = old.clone();
        new.status = status.clone();
        match status {
            TaskStatus::Completed => {
                new.completed = old.completed.or(Some(self.now()));
                new.percent_complete = 100;
            }
            TaskStatus::NeedsAction => {
                new.completed = None;
                new.percent_complete = 0;
            }
            TaskStatus::InProcess => {
                new.completed = None;
                if new.percent_complete >= 100 || new.percent_complete == 0 {
                    new.percent_complete = 50;
                }
            }
            TaskStatus::Cancelled => {
                new.completed = None;
            }
        }
        self.write_task(&new)?;
        self.data_gen = self.data_gen.wrapping_add(1);
        let (en, es) = match status {
            TaskStatus::NeedsAction => ("to do", "por hacer"),
            TaskStatus::InProcess => ("in progress", "en curso"),
            TaskStatus::Completed => ("done", "terminada"),
            TaskStatus::Cancelled => ("cancelled", "cancelada"),
        };
        let text = Text::new(format!("\"{}\" is now {en}", new.summary), format!("«{}» ahora está {es}", new.summary));
        self.push_undo(text.clone(), vec![(Inverse::Task(Box::new(old)), None)]);
        Ok(Outcome::Notice(Notice { kind: NoticeKind::Success, text, undo: true, secs: None }))
    }

    /// S1.35: el id en Iurefficient de una tarea que viene de la instancia.
    pub fn iure_task_id(&self, t: &Task) -> Option<String> {
        if !self.is_iure_task(t.list) {
            return None;
        }
        let (_, id) = crate::iure::parse_remote_id(t.remote_id.as_deref()?)?;
        Some(id.to_string())
    }

    /// S1.35: la página de esa tarea en la web de Iurefficient (la lista de tareas, con ella
    /// marcada: la instancia no tiene una página por tarea).
    pub fn iure_task_url(&self, t: &Task) -> Option<String> {
        let id = self.iure_task_id(t)?;
        // F9.5: la web de la instancia de la tarea.
        let host = self
            .store
            .get_task_list(t.list)
            .ok()
            .flatten()
            .and_then(|l| crate::iure::path_instance(&l.remote_path).map(str::to_string));
        let base = self.iure_web_url_for(host.as_deref())?;
        Some(format!("{}/dashboard/tasks?taskId={}&view=list", base.trim_end_matches('/'), url_component(&id)))
    }

    /// UX-29: la página de un caso (proyecto) en la web de Iurefficient.
    pub fn iure_case_url(&self, case_id: &str) -> Option<String> {
        self.iure_case_url_in(case_id, None)
    }

    /// F9: el caso en la web de su instancia (`None` = la principal).
    pub fn iure_case_url_in(&self, case_id: &str, instance: Option<&str>) -> Option<String> {
        let id = case_id.trim();
        if id.is_empty() {
            return None;
        }
        let base = self.iure_web_url_for(instance)?;
        Some(format!("{}/dashboard/cases/{}", base.trim_end_matches('/'), url_component(id)))
    }

    /// S1.34: la vista de las tareas.
    pub fn task_view(&self) -> crate::tasks_view::TaskView {
        self.prefs.task_view
    }

    /// S1.34: la vista de las tareas (se recuerda).
    pub fn set_task_view(&mut self, v: crate::tasks_view::TaskView) {
        if self.prefs.task_view != v {
            self.prefs.task_view = v;
            self.save_prefs();
        }
    }

    /// S1.34: el caso de Iurefficient de una tarea (las que vienen de la instancia).
    pub fn task_case(&self, t: &Task) -> Option<iuredesk_store::TaskCase> {
        let rid = t.remote_id.as_deref()?;
        if !self.is_iure_task(t.list) {
            return None;
        }
        self.store.task_case(rid).ok().flatten()
    }

    /// S1.34: el caso de cada tarea de Iurefficient (id remoto → caso), de una lectura.
    pub fn task_cases(&self) -> std::collections::HashMap<String, iuredesk_store::TaskCase> {
        self.store.task_cases().unwrap_or_default().into_iter().collect()
    }

    /// Cambia solo el título (edición rápida en la lista, F2).
    pub fn rename_task(&mut self, id: TaskId, title: &str) -> Result<Outcome> {
        let Some(mut t) = self.store.get_task(id).map_err(store_err)? else { return Ok(Outcome::Done) };
        t.summary = title.to_string();
        self.save_task_edit(t)
    }

    /// Cuenta de una lista de tareas para la insignia («Google», el correo de la cuenta…).
    pub fn task_list_badge(&self, list: TaskListId) -> Option<String> {
        if self.is_iure_task(list) {
            return Some("Iurefficient".into());
        }
        let l = self.store.get_task_list(list).ok().flatten()?;
        let acct = l.account?;
        let label = self.labels.iter().find(|x| x.id == acct)?;
        let google = l.remote_path.starts_with(iuredesk_pim_sync::GOOGLE_TASKS_LIST_PREFIX);
        Some(if google { format!("Google · {}", label.email) } else { label.email.clone() })
    }
}

/// Un id como segmento o valor de una URL (lo que no es seguro va con `%XX`).
fn url_component(id: &str) -> String {
    id.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}
