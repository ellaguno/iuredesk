//! Calendario local de Thunderbird (`calendar-data/local.sqlite`, el «almacén» de Lightning).
//!
//! Thunderbird no guarda iCalendar sino tablas propias: `cal_events` / `cal_todos` (una fila por
//! cita o tarea y otra por cada repetición cambiada, con `recurrence_id`), y aparte sus
//! propiedades (`cal_properties`: `DESCRIPTION`, `LOCATION`, `CATEGORIES`…), repetición
//! (`cal_recurrence`: líneas `RRULE`/`EXDATE`/`RDATE` ya en iCalendar), asistentes
//! (`cal_attendees`) y alarmas (`cal_alarms`). Las horas son `PRTime` (microsegundos desde 1970,
//! UTC) con su zona aparte (`*_tz`: IANA, `UTC` o `floating`).
//!
//! Aquí se rearma cada elemento como un `VEVENT`/`VTODO` y se entrega al mismo camino que un
//! `.ics` ([`crate::pim::import_components`]); el nombre de cada calendario sale de `prefs.js`
//! (`calendar.registry.<id>.name`).

use std::collections::HashMap;
use std::path::Path;

use chrono::{DateTime, Utc};
use iuredesk_dav::value::escape_text;
use iuredesk_model::AccountId;

use crate::error::Result;
use crate::report::SkipReason;
use crate::sink::Sink;
use crate::sqlite::{SqliteDb, Value};

/// Filas leídas por tabla, como mucho.
const MAX_ROWS: usize = 2_000_000;
/// Componentes por tanda al importar.
const CHUNK: usize = 300;

/// `CAL_ITEM_FLAG` de Thunderbird.
const FLAG_PRIVATE: i64 = 1;
const FLAG_ALLDAY: i64 = 8;
const FLAG_RECURRENCE_ID_ALLDAY: i64 = 512;

/// Una tabla leída como filas de columnas con nombre.
struct Table {
    cols: Vec<String>,
    rows: Vec<Vec<Value>>,
}

impl Table {
    fn read(db: &SqliteDb, name: &str) -> Table {
        match db.rows(name, MAX_ROWS) {
            Ok((cols, rows)) => Table { cols, rows },
            Err(_) => Table { cols: Vec::new(), rows: Vec::new() },
        }
    }

    fn col(&self, name: &str) -> Option<usize> {
        self.cols.iter().position(|c| c.eq_ignore_ascii_case(name))
    }
}

/// Lector de una fila por nombre de columna.
struct Row<'a> {
    t: &'a Table,
    r: &'a [Value],
}

impl Row<'_> {
    fn text(&self, name: &str) -> Option<String> {
        self.t.col(name).and_then(|i| self.r.get(i)).and_then(Value::as_text).filter(|s| !s.is_empty())
    }

    fn int(&self, name: &str) -> Option<i64> {
        match self.t.col(name).and_then(|i| self.r.get(i)) {
            Some(Value::Int(i)) => Some(*i),
            Some(Value::Real(f)) if f.is_finite() => Some(*f as i64),
            Some(Value::Text(t)) => t.trim().parse().ok(),
            _ => None,
        }
    }
}

/// Clave de un elemento o de una repetición cambiada: (calendario, id, recurrence_id).
type Key = (String, String, Option<i64>);

fn key_of(r: &Row<'_>) -> Option<Key> {
    Some((r.text("cal_id").unwrap_or_default(), r.text("id").or_else(|| r.text("item_id"))?, r.int("recurrence_id")))
}

/// `PRTime` (µs desde 1970, UTC) → instante.
fn prtime(us: i64) -> Option<DateTime<Utc>> {
    DateTime::<Utc>::from_timestamp_micros(us)
}

/// Una hora de Thunderbird como propiedad iCalendar (`NAME;TZID=…:valor`).
fn time_prop(name: &str, us: i64, tz: Option<&str>, all_day: bool) -> Option<String> {
    let t = prtime(us)?;
    if all_day {
        return Some(format!("{name};VALUE=DATE:{}", t.format("%Y%m%d")));
    }
    match tz.map(str::trim) {
        Some("floating") => Some(format!("{name}:{}", t.format("%Y%m%dT%H%M%S"))),
        Some(z) if !z.is_empty() && !z.eq_ignore_ascii_case("UTC") => match z.parse::<chrono_tz::Tz>() {
            Ok(zone) => Some(format!("{name};TZID={z}:{}", t.with_timezone(&zone).format("%Y%m%dT%H%M%S"))),
            Err(_) => Some(format!("{name}:{}", t.format("%Y%m%dT%H%M%SZ"))),
        },
        _ => Some(format!("{name}:{}", t.format("%Y%m%dT%H%M%SZ"))),
    }
}

/// Líneas extra de un elemento (propiedades, repetición, asistentes, alarmas) por clave.
#[derive(Default)]
struct Extras {
    props: HashMap<Key, Vec<String>>,
    /// La repetición es de la serie (sin `recurrence_id`).
    recur: HashMap<(String, String), Vec<String>>,
    attendees: HashMap<Key, Vec<String>>,
    alarms: HashMap<Key, Vec<String>>,
}

/// Propiedades que llegan como texto y hay que escapar (las demás van tal cual).
const TEXT_PROPS: &[&str] = &["DESCRIPTION", "LOCATION", "COMMENT", "CONTACT", "RESOURCES"];

fn read_extras(db: &SqliteDb) -> Extras {
    let mut ex = Extras::default();
    let props = Table::read(db, "cal_properties");
    for r in &props.rows {
        let row = Row { t: &props, r };
        let (Some(k), Some(key), Some(value)) = (key_of(&row), row.text("key"), row.text("value")) else { continue };
        let key = key.trim().to_ascii_uppercase();
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            continue;
        }
        let value =
            if TEXT_PROPS.contains(&key.as_str()) { escape_text(&value) } else { value.replace(['\r', '\n'], " ") };
        ex.props.entry(k).or_default().push(format!("{key}:{value}"));
    }
    let recur = Table::read(db, "cal_recurrence");
    for r in &recur.rows {
        let row = Row { t: &recur, r };
        let (Some(id), Some(ical)) = (row.text("item_id"), row.text("icalString")) else { continue };
        let cal = row.text("cal_id").unwrap_or_default();
        ex.recur.entry((cal, id)).or_default().push(ical.trim().to_string());
    }
    for (table, map) in [("cal_attendees", &mut ex.attendees), ("cal_alarms", &mut ex.alarms)] {
        let t = Table::read(db, table);
        for r in &t.rows {
            let row = Row { t: &t, r };
            let (Some(k), Some(ical)) = (key_of(&row), row.text("icalString")) else { continue };
            map.entry(k).or_default().push(ical.trim().to_string());
        }
    }
    ex
}

/// Un elemento como componente iCalendar (`VEVENT` o `VTODO`).
fn component(kind: &str, row: &Row<'_>, ex: &Extras) -> Option<(String, String)> {
    let (cal, id, rid) = key_of(row)?;
    let flags = row.int("flags").unwrap_or(0);
    let all_day = flags & FLAG_ALLDAY != 0;
    let mut l: Vec<String> = vec![format!("BEGIN:{kind}"), format!("UID:{}", escape_text(&id))];
    if let Some(t) = row.text("title") {
        l.push(format!("SUMMARY:{}", escape_text(&t)));
    }
    if let Some(r) = rid {
        let rid_all_day = flags & FLAG_RECURRENCE_ID_ALLDAY != 0;
        l.extend(time_prop("RECURRENCE-ID", r, row.text("recurrence_id_tz").as_deref(), rid_all_day));
    }
    if kind == "VEVENT" {
        if let Some(s) = row.int("event_start") {
            l.extend(time_prop("DTSTART", s, row.text("event_start_tz").as_deref(), all_day));
        }
        if let Some(e) = row.int("event_end") {
            l.extend(time_prop("DTEND", e, row.text("event_end_tz").as_deref(), all_day));
        }
    } else {
        if let Some(s) = row.int("todo_entry") {
            l.extend(time_prop("DTSTART", s, row.text("todo_entry_tz").as_deref(), all_day));
        }
        if let Some(d) = row.int("todo_due") {
            l.extend(time_prop("DUE", d, row.text("todo_due_tz").as_deref(), all_day));
        }
        if let Some(c) = row.int("todo_completed") {
            l.extend(time_prop("COMPLETED", c, Some("UTC"), false));
        }
        if let Some(p) = row.int("todo_complete").filter(|p| (0..=100).contains(p)) {
            l.push(format!("PERCENT-COMPLETE:{p}"));
        }
    }
    for (name, col) in [("CREATED", "time_created"), ("LAST-MODIFIED", "last_modified")] {
        if let Some(t) = row.int(col) {
            l.extend(time_prop(name, t, Some("UTC"), false));
        }
    }
    if let Some(p) = row.int("priority").filter(|p| (1..=9).contains(p)) {
        l.push(format!("PRIORITY:{p}"));
    }
    if let Some(s) = row.text("ical_status").filter(|s| s.chars().all(|c| c.is_ascii_alphabetic() || c == '-')) {
        l.push(format!("STATUS:{}", s.to_ascii_uppercase()));
    }
    match row.text("privacy") {
        Some(p) if p.chars().all(|c| c.is_ascii_alphabetic() || c == '-') => {
            l.push(format!("CLASS:{}", p.to_ascii_uppercase()));
        }
        _ if flags & FLAG_PRIVATE != 0 => l.push("CLASS:PRIVATE".into()),
        _ => {}
    }
    let k = (cal.clone(), id.clone(), rid);
    l.extend(ex.props.get(&k).into_iter().flatten().cloned());
    if rid.is_none() {
        l.extend(ex.recur.get(&(cal, id)).into_iter().flatten().cloned());
    }
    l.extend(ex.attendees.get(&k).into_iter().flatten().cloned());
    l.extend(ex.alarms.get(&k).into_iter().flatten().cloned());
    l.push(format!("END:{kind}"));
    let mut text = String::new();
    for line in l {
        for part in line.lines().filter(|p| !p.trim().is_empty()) {
            text.push_str(part.trim_end_matches('\r'));
            text.push_str("\r\n");
        }
    }
    Some((k.1, text))
}

/// Nombres de los calendarios (`calendar.registry.<id>.name` de `prefs.js`).
pub(crate) fn calendar_names(prefs: &HashMap<String, String>) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for (k, v) in prefs {
        if let Some(id) = k.strip_prefix("calendar.registry.").and_then(|r| r.strip_suffix(".name")) {
            out.insert(id.to_string(), v.trim().chars().take(200).collect());
        }
    }
    out
}

/// Importa los calendarios de `local.sqlite` en la cuenta `account`. `names` da el nombre de cada
/// calendario por su id; uno sin nombre se llama `fallback`.
pub(crate) fn import_local_calendar(
    sink: &mut Sink<'_>,
    path: &Path,
    account: AccountId,
    names: &HashMap<String, String>,
    fallback: &str,
) -> Result<()> {
    let db = match SqliteDb::open(path, sink.opts.max_message_bytes.saturating_mul(4)) {
        Ok(db) => db,
        Err(e) => {
            sink.skip(path.display().to_string(), SkipReason::Malformed { detail: e.to_string() });
            return Ok(());
        }
    };
    let ex = read_extras(&db);
    // Por calendario, los componentes agrupados por UID (la serie junto a sus excepciones).
    let mut by_cal: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for kind in ["VEVENT", "VTODO"] {
        let t = Table::read(&db, if kind == "VEVENT" { "cal_events" } else { "cal_todos" });
        for r in &t.rows {
            let row = Row { t: &t, r };
            let Some(comp) = component(kind, &row, &ex) else { continue };
            let cal = row.text("cal_id").unwrap_or_default();
            match by_cal.iter_mut().find(|(c, _)| *c == cal) {
                Some((_, v)) => v.push(comp),
                None => by_cal.push((cal, vec![comp])),
            }
        }
    }
    if by_cal.is_empty() {
        return Ok(());
    }
    for (cal, mut comps) in by_cal {
        sink.check_cancel()?;
        comps.sort_by(|a, b| a.0.cmp(&b.0));
        let name = names.get(&cal).filter(|n| !n.is_empty()).cloned().unwrap_or_else(|| fallback.to_string());
        sink.set_current(name.clone());
        let mut chunk: Vec<String> = Vec::new();
        let mut last_uid = String::new();
        for (uid, text) in comps {
            if chunk.len() >= CHUNK && uid != last_uid {
                crate::pim::import_components(sink, path, account, &name, std::mem::take(&mut chunk))?;
            }
            last_uid = uid;
            chunk.push(text);
        }
        crate::pim::import_components(sink, path, account, &name, chunk)?;
    }
    sink.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        // 2026-03-02 15:00 UTC.
        let us = 1_772_463_600_000_000;
        assert_eq!(time_prop("DTSTART", us, Some("UTC"), false).unwrap(), "DTSTART:20260302T150000Z");
        assert_eq!(
            time_prop("DTSTART", us, Some("America/Mexico_City"), false).unwrap(),
            "DTSTART;TZID=America/Mexico_City:20260302T090000"
        );
        assert_eq!(time_prop("DTSTART", us, Some("floating"), false).unwrap(), "DTSTART:20260302T150000");
        assert_eq!(time_prop("DTSTART", us, Some("floating"), true).unwrap(), "DTSTART;VALUE=DATE:20260302");
        assert_eq!(time_prop("DTSTART", us, Some("Marte/Olimpo"), false).unwrap(), "DTSTART:20260302T150000Z");
        assert!(time_prop("DTSTART", i64::MAX, None, false).is_none());
    }
}
