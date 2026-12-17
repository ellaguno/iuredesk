//! F9.4: rutas remotas de lo que IureDesk copia de cada instancia de Iurefficient (su calendario
//! y su lista de tareas). Las usan el motor y el servidor MCP.

/// F9.4: ruta remota del calendario que copia la agenda de una instancia, y de su lista de tareas.
/// Antes de F9.4 había una sola instancia y las rutas no la nombraban ([`LEGACY_CALENDAR_PATH`],
/// [`LEGACY_TASKS_PATH`]); la primera instancia que se conecta las adopta.
pub fn calendar_path(host: &str) -> String {
    format!("{PATH_PREFIX}{host}{CALENDAR_SUFFIX}")
}

/// Ver [`calendar_path`].
pub fn tasks_path(host: &str) -> String {
    format!("{PATH_PREFIX}{host}{TASKS_SUFFIX}")
}

/// Ruta del calendario «Iurefficient» de antes de F9.4.
pub const LEGACY_CALENDAR_PATH: &str = "iurefficient:calendar-events";
/// Ruta de la lista «Iurefficient» de antes de F9.4.
pub const LEGACY_TASKS_PATH: &str = "iurefficient:tasks";
const PATH_PREFIX: &str = "iurefficient:";
const CALENDAR_SUFFIX: &str = ":calendar-events";
const TASKS_SUFFIX: &str = ":tasks";

/// ¿Es un calendario copiado de una instancia (de cualquiera, o el de antes de F9.4)?
pub fn is_calendar_path(path: &str) -> bool {
    path == LEGACY_CALENDAR_PATH || path_host(path, CALENDAR_SUFFIX).is_some()
}

/// ¿Es una lista de tareas copiada de una instancia (de cualquiera, o la de antes de F9.4)?
pub fn is_tasks_path(path: &str) -> bool {
    path == LEGACY_TASKS_PATH || path_host(path, TASKS_SUFFIX).is_some()
}

/// Instancia (`host[:puerto]`) de un calendario o lista copiados; `None` para los de antes de
/// F9.4 (sin instancia) y para lo que no es de Iurefficient.
pub fn path_instance(path: &str) -> Option<&str> {
    path_host(path, CALENDAR_SUFFIX).or_else(|| path_host(path, TASKS_SUFFIX))
}

fn path_host<'a>(path: &'a str, suffix: &str) -> Option<&'a str> {
    let host = path.strip_prefix(PATH_PREFIX)?.strip_suffix(suffix)?;
    (!host.is_empty() && !host.contains(char::is_whitespace)).then_some(host)
}

/// F9.7: si `path` es de Iurefficient, su instancia (`Some(None)` = de antes de F9.4, sin ella).
pub fn iure_source(path: &str) -> Option<Option<&str>> {
    if path == LEGACY_CALENDAR_PATH || path == LEGACY_TASKS_PATH {
        return Some(None);
    }
    path_instance(path).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_name_their_instance() {
        assert!(is_calendar_path(&calendar_path("127.0.0.1:8099")));
        assert_eq!(path_instance(&tasks_path("127.0.0.1:8099")), Some("127.0.0.1:8099"));
        assert_eq!(path_instance(LEGACY_TASKS_PATH), None);
        assert!(is_tasks_path(LEGACY_TASKS_PATH) && !is_tasks_path("iurefficient: x :tasks"));
        assert_eq!(iure_source(&calendar_path("a.mx")), Some(Some("a.mx")));
        assert_eq!(iure_source(LEGACY_CALENDAR_PATH), Some(None));
        assert_eq!(iure_source("caldav:/x/"), None);
    }
}
