//! Tareas (modelo cercano a `VTODO`, RFC 5545).

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

use crate::calendar::EventTime;
use crate::ids::{AccountId, TaskId, TaskListId};

/// Lista de tareas (colección CalDAV con VTODO, lista de Microsoft To Do / Google Tasks, o local).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskList {
    /// Id local.
    pub id: TaskListId,
    /// Cuenta; `None` = solo local.
    pub account: Option<AccountId>,
    /// Nombre visible.
    pub name: String,
    /// Ruta o id remoto, opaco.
    pub remote_path: String,
    /// Estado de sincronización opaco.
    pub sync_token: Option<String>,
}

/// Estado de una tarea (`STATUS` de VTODO).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TaskStatus {
    /// Pendiente.
    #[default]
    NeedsAction,
    /// En curso.
    InProcess,
    /// Terminada.
    Completed,
    /// Cancelada.
    Cancelled,
}

/// Tarea.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    /// Id local.
    pub id: TaskId,
    /// Lista.
    pub list: TaskListId,
    /// `UID` de iCalendar.
    pub uid: String,
    /// Título.
    pub summary: String,
    /// Descripción.
    pub description: String,
    /// Vencimiento.
    pub due: Option<EventTime>,
    /// Prioridad iCalendar: 0 = sin definir, 1 = máxima … 9 = mínima.
    pub priority: u8,
    /// Estado.
    pub status: TaskStatus,
    /// Porcentaje completado (0–100).
    pub percent_complete: u8,
    /// Momento en que se completó.
    pub completed: Option<DateTime<Utc>>,
    /// Creación.
    pub created: Option<DateTime<Utc>>,
    /// Última modificación.
    pub updated: Option<DateTime<Utc>>,
    /// Id o `href` remoto, opaco.
    pub remote_id: Option<String>,
    /// `ETag` remoto, opaco.
    pub etag: Option<String>,
    /// Inicio (`DTSTART` de VTODO, `startDateTime` de To Do, `start_date` de Iurefficient).
    pub start: Option<EventTime>,
    /// Recordatorio (`VALARM` con disparador absoluto, `reminderDateTime` de To Do).
    pub reminder: Option<DateTime<Utc>>,
    /// Repetición: `RRULE` de RFC 5545 sin el prefijo (vacía = no se repite).
    pub rrule: String,
}

impl Task {
    /// `true` si está terminada.
    pub fn is_done(&self) -> bool {
        self.status == TaskStatus::Completed || self.completed.is_some()
    }

    /// P.13: regla única de «vencida». `now` es el instante actual y `today` la fecha local del
    /// usuario en ese instante. Una tarea con solo fecha vence al empezar el día local
    /// siguiente (no a la medianoche UTC: en México eso la marcaba vencida un día antes); una con
    /// hora, a esa hora. Las terminadas y las que no tienen fecha nunca están vencidas.
    pub fn is_overdue(&self, now: DateTime<Utc>, today: NaiveDate) -> bool {
        if self.is_done() {
            return false;
        }
        match &self.due {
            None => false,
            Some(EventTime::Date(d)) => *d < today,
            Some(EventTime::DateTime { utc, .. }) => *utc < now,
        }
    }
}

#[cfg(test)]
mod overdue_tests {
    use super::*;
    use chrono::{FixedOffset, TimeZone};

    fn task(due: Option<EventTime>) -> Task {
        Task { due, ..Task::default() }
    }

    /// Ahora y hoy en UTC-6 a las 21:00 del 17 de diciembre (en UTC ya es el 18).
    fn mexico_evening() -> (DateTime<Utc>, NaiveDate) {
        let tz = FixedOffset::west_opt(6 * 3600).unwrap();
        let local = tz.with_ymd_and_hms(2026, 12, 17, 21, 0, 0).unwrap();
        let now = local.with_timezone(&Utc);
        assert_eq!(now.date_naive(), NaiveDate::from_ymd_opt(2026, 12, 18).unwrap());
        (now, local.date_naive())
    }

    #[test]
    fn date_only_task_is_not_overdue_on_its_local_day() {
        let (now, today) = mexico_evening();
        let d = |n| EventTime::Date(NaiveDate::from_ymd_opt(2026, 12, n).unwrap());
        assert!(!task(Some(d(17))).is_overdue(now, today), "vence hoy: aún no está vencida");
        assert!(!task(Some(d(18))).is_overdue(now, today));
        assert!(task(Some(d(16))).is_overdue(now, today), "la de ayer sí");
    }

    #[test]
    fn timed_task_is_overdue_from_its_time() {
        let (now, today) = mexico_evening();
        let at = |utc| EventTime::DateTime { utc, tzid: None };
        assert!(task(Some(at(now - chrono::Duration::minutes(1)))).is_overdue(now, today));
        assert!(!task(Some(at(now + chrono::Duration::minutes(1)))).is_overdue(now, today));
    }

    #[test]
    fn done_or_undated_is_never_overdue() {
        let (now, today) = mexico_evening();
        assert!(!task(None).is_overdue(now, today));
        let mut t = task(Some(EventTime::Date(NaiveDate::from_ymd_opt(2026, 1, 1).unwrap())));
        t.status = TaskStatus::Completed;
        assert!(!t.is_overdue(now, today));
    }
}
