//! «Mi día» (F6.1) en la sesión: el resumen se arma en segundo plano y sigue a los cambios; el
//! módulo de arranque obedece a la preferencia (Mi día / Donde lo dejé).

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use iuredesk_accounts::MemoryStore;
use iuredesk_engine::iuredesk_rules::Category;
use iuredesk_engine::{FolderSel, Module, OfflineTransport, Session, SessionConfig, StartPref, Zone};
use iuredesk_model::FolderRole;
use iuredesk_store::{Store, sample};

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 21, 11, 20, 0).unwrap()
}

fn open(store: Arc<Store>, prefs: Option<&Path>) -> Session {
    Session::new(SessionConfig {
        store,
        accounts: None,
        secrets: Arc::new(MemoryStore::default()),
        prefs_path: prefs.map(Path::to_path_buf),
        now: Some(now()),
        zone: Zone::utc(),
        sample: true,
        sync: None,
        transport: Some(Arc::new(OfflineTransport)),
    })
    .unwrap()
}

fn sample_store(dir: &Path) -> Arc<Store> {
    let store = Store::open(dir).unwrap();
    sample::populate(&store, sample::DEFAULT_SEED, now()).unwrap();
    Arc::new(store)
}

fn settle(s: &mut Session) {
    let start = Instant::now();
    loop {
        s.poll();
        if s.is_idle() {
            s.poll();
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(30), "los trabajos de fondo no terminan");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Pide el resumen y espera al trabajo de fondo.
fn summary(s: &mut Session) -> Arc<iuredesk_engine::today::DaySummary> {
    let _ = s.day_summary();
    settle(s);
    s.day_summary().expect("resumen listo")
}

#[test]
fn day_summary_is_built_in_the_background_and_follows_changes() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = open(sample_store(dir.path()), None);
    settle(&mut s);
    let day = summary(&mut s);
    assert!(!day.events.is_empty());
    assert!(day.events.iter().any(|e| e.iurefficient && e.join.as_ref().is_some_and(|j| j.provider == "Teams")));
    let all: Vec<_> = day.tasks.overdue.iter().chain(&day.tasks.today).chain(&day.tasks.upcoming).collect();
    assert!(all.iter().any(|t| t.badge == "Iurefficient"), "tareas de Iurefficient con su insignia");
    assert!(all.iter().any(|t| t.badge == "Despacho"), "y las locales con su lista");
    assert!(day.iure.is_some(), "el ejemplo tiene sesión de Iurefficient");
    assert_eq!(day.birthdays.first().map(|b| b.in_days), Some(0), "cumpleaños de hoy en el ejemplo");
    assert!(!day.needs_reply.is_empty());
    // Terminar una tarea de hoy: el resumen nuevo ya no la tiene.
    let t = day.tasks.today.iter().find(|t| t.badge != "Iurefficient").unwrap().task.id;
    let lists = s.task_lists();
    s.toggle_task(t, &lists).unwrap();
    let day2 = summary(&mut s);
    assert!(!day2.tasks.today.iter().any(|x| x.task.id == t));
    // Una de Iurefficient también se puede terminar en el ejemplo (sin red).
    assert!(s.iure_can_write());
}

#[test]
fn start_module_follows_the_preference() {
    let dir = tempfile::tempdir().unwrap();
    let prefs = dir.path().join("prefs.json");
    let store = sample_store(&dir.path().join("store"));
    // Usuario nuevo: «Mi día».
    let mut s = open(Arc::clone(&store), Some(&prefs));
    s.open_at_start();
    assert_eq!(s.module, Module::Today);
    // Va a «Marcados» y luego a Tareas; elige «Donde lo dejé».
    s.select_folder(FolderSel::Flagged);
    s.run("nav.tasks").unwrap();
    s.remember_place();
    s.prefs.start = StartPref::LastPlace;
    s.save_prefs();
    s.shutdown();
    drop(s);
    let mut s = open(Arc::clone(&store), Some(&prefs));
    s.open_at_start();
    assert_eq!(s.module, Module::Tasks);
    assert_eq!(s.folder_sel(), FolderSel::Flagged);
    // Con «Mi día» se ignora el último lugar.
    s.prefs.start = StartPref::Today;
    s.open_at_start();
    assert_eq!(s.module, Module::Today);
    // `nav.today` lleva a «Mi día».
    s.run("nav.mail").unwrap();
    s.run("nav.today").unwrap();
    assert_eq!(s.module, Module::Today);
    s.shutdown();
}

#[test]
fn a_damaged_last_place_falls_back_to_today() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = open(sample_store(dir.path()), None);
    s.prefs.start = StartPref::LastPlace;
    s.prefs.last_module = Some("nada".into());
    s.prefs.last_folder = Some("folder:999999".into());
    s.open_at_start();
    assert_eq!(s.module, Module::Today);
    assert_eq!(s.folder_sel(), FolderSel::default());
    s.shutdown();
}

/// BUG-DUP: la cuenta de Workspace tiene suscrito el calendario principal de la de Gmail; las dos
/// lo sincronizan. «Mi día» y las vistas lo muestran una sola vez, del calendario de la cuenta
/// dueña; el duplicado queda oculto (se puede mostrar) y no se ofrece para escribir.
#[test]
fn calendar_shared_by_two_accounts_shows_once() {
    use iuredesk_model::{AccountId, Calendar, Event, EventTime};
    use iuredesk_store::AccountLabel;

    let dir = tempfile::tempdir().unwrap();
    let store = sample_store(dir.path());
    let (work, gmail) = (AccountId(900), AccountId(901));
    for (id, email) in [(work, "eduardo@llaguno.com"), (gmail, "eduardo.llaguno@gmail.com")] {
        store.put_account_label(&AccountLabel { id, name: String::new(), email: email.into() }).unwrap();
    }
    let cal = |account, name: &str, path: &str| {
        let c = Calendar { account, name: name.into(), remote_path: path.into(), ..Default::default() };
        store.put_calendar(&c).unwrap()
    };
    let dup = cal(
        work,
        "eduardo.llaguno@gmail.com",
        "https://apidata.googleusercontent.com/caldav/v2/eduardo.llaguno%40gmail.com/events/",
    );
    let main =
        cal(gmail, "Eduardo", "https://apidata.googleusercontent.com/caldav/v2/eduardo.llaguno@gmail.com/events");
    let start = Utc.with_ymd_and_hms(2026, 10, 21, 17, 0, 0).unwrap();
    for c in [dup, main] {
        store
            .put_event(&Event {
                calendar: c,
                uid: "047d27cd72mhnajrmgegn11jjo@google.com".into(),
                summary: "Técnico de TotalPly".into(),
                start: EventTime::DateTime { utc: start, tzid: None },
                end: EventTime::DateTime { utc: start + chrono::Duration::hours(1), tzid: None },
                ..Default::default()
            })
            .unwrap();
    }
    let mut s = open(store, None);
    settle(&mut s);
    let count = |s: &mut Session| {
        let day = summary(s);
        day.events.iter().filter(|e| e.occ.summary == "Técnico de TotalPly").count()
    };
    assert_eq!(count(&mut s), 1, "una sola vez en «Mi día»");
    let from = Utc.with_ymd_and_hms(2026, 10, 21, 0, 0, 0).unwrap();
    let to = from + chrono::Duration::days(1);
    let vis: Vec<_> =
        s.visible_occurrences(from, to).into_iter().filter(|o| o.summary == "Técnico de TotalPly").collect();
    assert_eq!(vis.len(), 1, "una sola vez en las vistas");
    assert_eq!(vis[0].calendar, main, "del calendario de la cuenta dueña");
    assert!(s.calendar_hidden(dup) && !s.calendar_hidden(main));
    assert!(!s.writable_calendars().iter().any(|c| c.id == dup), "se edita por el primario");
    // Ocultar el primario y mostrar el duplicado a propósito: sigue apareciendo, una vez.
    s.set_calendar_hidden(main, true);
    s.set_calendar_hidden(dup, false);
    assert!(!s.calendar_hidden(dup) && s.calendar_hidden(main));
    let vis = s.visible_occurrences(from, to).into_iter().filter(|o| o.summary == "Técnico de TotalPly").count();
    assert_eq!(vis, 1);
    assert_eq!(count(&mut s), 1);
    s.shutdown();
}

/// S1.34: el tablero cambia el estado de una tarea (con deshacer), y las tareas de Iurefficient
/// guardan su caso para verlas «por caso».
#[test]
fn task_status_changes_and_task_cases() {
    use iuredesk_model::TaskStatus;
    let dir = tempfile::tempdir().unwrap();
    let mut s = open(sample_store(dir.path()), None);
    settle(&mut s);
    let lists = s.task_lists();
    let all: Vec<_> = lists.iter().flat_map(|l| s.tasks(l.id)).collect();
    // Los casos de las tareas de Iurefficient del ejemplo.
    let iure: Vec<_> = all.iter().filter(|t| t.remote_id.as_deref().is_some_and(|r| r.starts_with("iure:"))).collect();
    assert!(!iure.is_empty(), "el ejemplo trae tareas de Iurefficient");
    let with_case: Vec<_> = iure.iter().filter_map(|t| s.task_case(t).map(|c| c.title)).collect();
    assert!(
        with_case.iter().any(|c| c == "Amparo Ruiz Mendoza") && with_case.iter().any(|c| c == "Arrendamiento Altamira"),
        "{with_case:?}"
    );
    assert!(iure.iter().any(|t| s.task_case(t).is_none()), "una tarea sin caso");
    // Una tarea local: por hacer → en curso → terminada; deshacer la deja en curso.
    let local = all.iter().find(|t| !t.is_done() && t.remote_id.is_none()).unwrap().clone();
    s.set_task_status(local.id, TaskStatus::InProcess).unwrap();
    let t = s.task(local.id).unwrap();
    assert_eq!(t.status, TaskStatus::InProcess);
    assert!(!t.is_done());
    s.set_task_status(local.id, TaskStatus::Completed).unwrap();
    let t = s.task(local.id).unwrap();
    assert!(t.is_done() && t.percent_complete == 100);
    s.run("undo").unwrap();
    assert_eq!(s.task(local.id).unwrap().status, TaskStatus::InProcess);
    // S1.35: la página de una tarea de Iurefficient; una local no tiene.
    // F9.5: el id remoto lleva la instancia (`iure:<host>|<id>`).
    let it = iure.iter().find(|t| t.remote_id.as_deref() == Some("iure:demo.iurefficient.com|it-1")).unwrap();
    assert_eq!(
        s.iure_task_url(it).as_deref(),
        Some("https://demo.iurefficient.com/dashboard/tasks?taskId=it-1&view=list")
    );
    assert_eq!(s.iure_task_id(it).as_deref(), Some("it-1"));
    assert!(s.iure_task_url(&local).is_none());
    // De vuelta por hacer: sin fecha de terminada ni avance.
    s.set_task_status(local.id, TaskStatus::NeedsAction).unwrap();
    let t = s.task(local.id).unwrap();
    assert!(t.completed.is_none() && t.percent_complete == 0);
}

/// Un correo de «Hoy» abre su carpeta y queda seleccionado aunque la Entrada muestre otra pestaña
/// de categoría (antes la lista no lo tenía y la petición se perdía: se abría el correo sin él).
#[test]
fn today_mail_opens_the_message_from_another_category_tab() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = open(sample_store(dir.path()), None);
    settle(&mut s);
    let day = summary(&mut s);
    let items: Vec<_> = day.needs_reply.iter().chain(&day.flagged).cloned().collect();
    assert!(!items.is_empty());
    let mut in_inbox = 0;
    for m in items {
        let Some((c, _)) = s.category_of(m.id) else { continue };
        let other = Category::ALL.iter().copied().find(|x| *x != c).unwrap();
        s.module = Module::Today;
        s.select_folder(FolderSel::Unified(FolderRole::Inbox));
        s.set_category_tab(other);
        settle(&mut s);
        assert!(s.reveal_message(m.id));
        settle(&mut s);
        assert_eq!(s.module, Module::Mail);
        let (idx, row) = s.take_focus_request().unwrap_or_else(|| panic!("«{}» no está en la lista", m.subject));
        assert_eq!(s.rows().get(idx).map(|r| r.id), Some(row));
        if s.folder_sel() == FolderSel::Folder(m.folder) && s.category_tab() == c {
            in_inbox += 1;
        }
    }
    assert!(in_inbox > 0, "algún correo de la Entrada cambió de pestaña");
}
