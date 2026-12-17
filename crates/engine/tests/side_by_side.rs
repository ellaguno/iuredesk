//! P.10: calendarios lado a lado. Las franjas son los calendarios visibles, el comando pasa del
//! mes o la agenda al día y crear en una franja usa su calendario.

use std::sync::Arc;

use chrono::{NaiveDate, TimeZone, Utc};
use iuredesk_accounts::MemoryStore;
use iuredesk_engine::calendar::nav::CalView;
use iuredesk_engine::{OfflineTransport, Outcome, Session, SessionConfig, Zone};
use iuredesk_store::{Store, sample};

fn session() -> (tempfile::TempDir, Session) {
    iuredesk_engine::lang::set_lang(iuredesk_engine::lang::Lang::Es);
    let dir = tempfile::tempdir().unwrap();
    let now = Utc.with_ymd_and_hms(2026, 10, 21, 11, 20, 0).unwrap();
    let st = Store::open(dir.path()).unwrap();
    sample::populate(&st, sample::DEFAULT_SEED, now).unwrap();
    let s = Session::new(SessionConfig {
        store: Arc::new(st),
        accounts: None,
        secrets: Arc::new(MemoryStore::default()),
        prefs_path: None,
        now: Some(now),
        zone: Zone::utc(),
        sample: true,
        sync: None,
        transport: Some(Arc::new(OfflineTransport)),
    })
    .unwrap();
    (dir, s)
}

fn names(s: &Session) -> Vec<String> {
    s.side_by_side_calendars().into_iter().map(|c| c.name).collect()
}

#[test]
fn lanes_follow_visible_calendars_and_the_command_opens_the_day() {
    let (_d, mut s) = session();
    assert!(names(&s).is_empty(), "apagado por omisión");
    s.set_cal_view(CalView::Month);
    s.run("cal.side_by_side").unwrap();
    assert!(s.prefs.cal_side_by_side);
    assert_eq!(s.cal_view(), CalView::Day, "lado a lado es de las rejillas de horas");
    assert_eq!(names(&s), ["Trabajo", "Personal", "Iurefficient"]);

    // Desde el mes con el modo puesto: vuelve al día sin apagarlo.
    s.set_cal_view(CalView::Agenda);
    s.run("cal.side_by_side").unwrap();
    assert!(s.prefs.cal_side_by_side && s.cal_view() == CalView::Day);

    // Ocultar uno lo quita; con menos de dos, la rejilla de siempre.
    let id = |s: &Session, n: &str| s.calendars().iter().find(|c| c.name == n).unwrap().id;
    let (personal, iure) = (id(&s, "Personal"), id(&s, "Iurefficient"));
    s.set_calendar_hidden(personal, true);
    assert_eq!(names(&s), ["Trabajo", "Iurefficient"]);
    s.set_calendar_hidden(iure, true);
    assert!(names(&s).is_empty());
    s.set_calendar_hidden(personal, false);
    s.set_calendar_hidden(iure, false);
    assert_eq!(names(&s).len(), 3);

    // En el día, el comando lo apaga.
    s.run("cal.side_by_side").unwrap();
    assert!(!s.prefs.cal_side_by_side && names(&s).is_empty());
}

#[test]
fn turning_it_on_with_one_calendar_explains_why_nothing_changes() {
    let (_d, mut s) = session();
    let others: Vec<_> = s.calendars().iter().filter(|c| c.name != "Trabajo").map(|c| c.id).collect();
    for c in others {
        s.set_calendar_hidden(c, true);
    }
    s.set_cal_view(CalView::Week);
    match s.run("cal.side_by_side").unwrap() {
        Outcome::Notice(n) => assert!(n.text.es.contains("al menos dos"), "{}", n.text.es),
        other => panic!("{other:?}"),
    }
}

#[test]
fn new_events_go_to_the_lane_calendar_if_writable() {
    let (_d, s) = session();
    let personal = s.calendars().iter().find(|c| c.name == "Personal").unwrap().id;
    let day = NaiveDate::from_ymd_opt(2026, 10, 22).unwrap();
    let (a, b) = (day.and_hms_opt(10, 0, 0).unwrap(), day.and_hms_opt(10, 30, 0).unwrap());
    assert_eq!(s.new_event_draft_in(Some(personal), a, b, false).unwrap().calendar, personal);
    // Sin franja o con un calendario que no existe: el de omisión.
    let default = s.default_calendar().unwrap();
    assert_eq!(s.new_event_draft_in(None, a, b, false).unwrap().calendar, default);
    let bogus = iuredesk_model::CalendarId(9_999);
    assert_eq!(s.new_event_draft_in(Some(bogus), a, b, false).unwrap().calendar, default);
}
