# Genera las bases SQLite sintéticas de las pruebas (`abook.sqlite`, `wal.sqlite`, `wal.sqlite-wal`
# y el calendario local de Thunderbird `tb_local.sqlite`).
#
# Herramienta de desarrollo (no la usa el producto ni las pruebas): los archivos generados se
# versionan. Todos los datos son inventados. Uso: `python3 make_sqlite.py` desde este directorio.
import os
import shutil
import sqlite3

SCHEMA = [
    "CREATE TABLE properties (card TEXT, name TEXT, value TEXT)",
    "CREATE TABLE lists (uid TEXT PRIMARY KEY, name TEXT, nickName TEXT, description TEXT)",
    "CREATE TABLE list_cards (list TEXT, card TEXT, PRIMARY KEY(list, card))",
]


def fresh(path):
    for suffix in ("", "-wal", "-shm", "-journal"):
        if os.path.exists(path + suffix):
            os.remove(path + suffix)


def abook():
    path = "abook.sqlite"
    fresh(path)
    db = sqlite3.connect(path)
    db.execute("PRAGMA page_size=512")
    for s in SCHEMA:
        db.execute(s)
    rows = []
    for i in range(120):
        card = "card-%03d" % i
        rows += [
            (card, "DisplayName", "Persona %d Ejemplo" % i),
            (card, "FirstName", "Persona %d" % i),
            (card, "LastName", "Ejemplo"),
            (card, "PrimaryEmail", "persona%d@example.com" % i),
            (card, "WorkPhone", "+52 55 0000 %04d" % i),
        ]
    # Formato moderno (Thunderbird 102+): la tarjeta entera en `_vCard`.
    vcard = (
        "BEGIN:VCARD\r\nVERSION:4.0\r\nUID:card-vcard\r\nFN:Ana Sintética\r\n"
        "N:Sintética;Ana;;;\r\nEMAIL;TYPE=work:ana@example.org\r\nTEL;TYPE=cell:+34 600 000 000\r\n"
        "ORG:Ejemplo S.A.\r\nEND:VCARD\r\n"
    )
    rows.append(("card-vcard", "_vCard", vcard))
    rows.append(("card-vcard", "DisplayName", "Ana Sintética"))
    rows.append(("card-000", "Notes", "Nota larga " + "x" * 2990))
    db.executemany("INSERT INTO properties VALUES (?,?,?)", rows)
    db.execute("INSERT INTO lists VALUES ('list-1', 'Equipo', '', '')")
    db.execute("INSERT INTO list_cards VALUES ('list-1', 'card-001')")
    db.commit()
    db.close()


def wal():
    path = "wal.sqlite"
    fresh(path)
    db = sqlite3.connect(path)
    db.execute("PRAGMA page_size=1024")
    db.execute("PRAGMA journal_mode=WAL")
    for s in SCHEMA:
        db.execute(s)
    db.execute("INSERT INTO properties VALUES ('base-card', 'DisplayName', 'Base')")
    db.commit()
    db.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    db.execute("PRAGMA wal_autocheckpoint=0")
    db.execute("INSERT INTO properties VALUES ('wal-card', 'DisplayName', 'Solo en WAL')")
    db.execute("INSERT INTO properties VALUES ('wal-card', 'PrimaryEmail', 'wal@example.com')")
    db.commit()
    # Copia mientras la conexión sigue abierta (al cerrar, SQLite haría checkpoint y borraría el WAL).
    shutil.copy(path, path + ".tmp")
    shutil.copy(path + "-wal", path + "-wal.tmp")
    db.close()
    fresh(path)
    os.rename(path + ".tmp", path)
    os.rename(path + "-wal.tmp", path + "-wal")


# Esquema del calendario local de Thunderbird (calStorageModel, versión 23).
CAL_SCHEMA = [
    "CREATE TABLE cal_calendar_schema_version (version INTEGER)",
    "CREATE TABLE cal_events (cal_id TEXT, id TEXT, time_created INTEGER, last_modified INTEGER, title TEXT,"
    " priority INTEGER, privacy TEXT, ical_status TEXT, flags INTEGER, event_start INTEGER, event_end INTEGER,"
    " event_stamp INTEGER, event_start_tz TEXT, event_end_tz TEXT, recurrence_id INTEGER,"
    " recurrence_id_tz TEXT, alarm_last_ack INTEGER, offline_journal INTEGER)",
    "CREATE TABLE cal_todos (cal_id TEXT, id TEXT, time_created INTEGER, last_modified INTEGER, title TEXT,"
    " priority INTEGER, privacy TEXT, ical_status TEXT, flags INTEGER, todo_entry INTEGER, todo_due INTEGER,"
    " todo_completed INTEGER, todo_complete INTEGER, todo_entry_tz TEXT, todo_due_tz TEXT,"
    " todo_completed_tz TEXT, recurrence_id INTEGER, recurrence_id_tz TEXT, alarm_last_ack INTEGER,"
    " todo_stamp INTEGER, offline_journal INTEGER)",
    "CREATE TABLE cal_properties (item_id TEXT, key TEXT, value BLOB, recurrence_id INTEGER,"
    " recurrence_id_tz TEXT, cal_id TEXT)",
    "CREATE TABLE cal_attendees (item_id TEXT, icalString TEXT, recurrence_id INTEGER, recurrence_id_tz TEXT,"
    " cal_id TEXT)",
    "CREATE TABLE cal_recurrence (item_id TEXT, cal_id TEXT, icalString TEXT)",
    "CREATE TABLE cal_alarms (item_id TEXT, icalString TEXT, recurrence_id INTEGER, recurrence_id_tz TEXT,"
    " cal_id TEXT)",
]

CAL = "a1b2c3d4-0000-4000-8000-000000000001"
US = 1_000_000


def tb_local():
    path = "tb_local.sqlite"
    fresh(path)
    db = sqlite3.connect(path)
    db.execute("PRAGMA page_size=1024")
    for s in CAL_SCHEMA:
        db.execute(s)
    db.execute("INSERT INTO cal_calendar_schema_version VALUES (23)")
    # Lunes 2026-03-02 09:00 en Ciudad de México = 15:00 UTC (1772463600).
    mon = 1772463600
    ev = "INSERT INTO cal_events VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)"
    # Serie semanal con propiedades (16 = tiene repetición, 32 = excepciones, 4 = propiedades).
    db.execute(ev, (CAL, "serie-1", mon * US, mon * US, "Comité semanal", 0, None, "CONFIRMED", 4 | 16 | 32,
                    mon * US, (mon + 3600) * US, mon * US, "America/Mexico_City", "America/Mexico_City",
                    None, None, None, None))
    db.execute("INSERT INTO cal_recurrence VALUES ('serie-1', ?, 'RRULE:FREQ=WEEKLY;COUNT=4')", (CAL,))
    db.execute("INSERT INTO cal_properties VALUES ('serie-1', 'LOCATION', 'Sala 3', NULL, NULL, ?)", (CAL,))
    db.execute("INSERT INTO cal_properties VALUES ('serie-1', 'DESCRIPTION', 'Orden del día, punto 1', NULL, NULL, ?)", (CAL,))
    # La del 16 de marzo, movida al martes 17 a las 11:00 (17:00 UTC), con su descripción.
    rid = (mon + 14 * 86400) * US
    moved = mon + 15 * 86400 + 2 * 3600
    db.execute(ev, (CAL, "serie-1", mon * US, mon * US, "Comité (martes)", 0, None, "CONFIRMED", 4,
                    moved * US, (moved + 3600) * US, mon * US, "America/Mexico_City", "America/Mexico_City",
                    rid, "America/Mexico_City", None, None))
    db.execute("INSERT INTO cal_properties VALUES ('serie-1', 'DESCRIPTION', 'Solo esta vez', ?, 'America/Mexico_City', ?)", (rid, CAL))
    # Día completo con asistente y alarma (8 = todo el día, 2 = asistentes, 256 = alarmas).
    day = 1773187200  # 2026-03-11 00:00
    db.execute(ev, (CAL, "cumple-1", day * US, day * US, "Cumpleaños de Ana", 0, "PRIVATE", None, 8 | 2 | 256,
                    day * US, (day + 86400) * US, day * US, "floating", "floating", None, None, None, None))
    db.execute("INSERT INTO cal_attendees VALUES ('cumple-1', 'ATTENDEE;CN=Ana;PARTSTAT=ACCEPTED:mailto:ana@example.com', NULL, NULL, ?)", (CAL,))
    db.execute("INSERT INTO cal_alarms VALUES ('cumple-1', 'BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT15M\r\nDESCRIPTION:Aviso\r\nEND:VALARM', NULL, NULL, ?)", (CAL,))
    # Una tarea con vencimiento.
    db.execute("INSERT INTO cal_todos VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
               (CAL, "tarea-1", mon * US, mon * US, "Preparar informe", 1, None, "NEEDS-ACTION", 0,
                None, (mon + 86400) * US, None, 30, None, "UTC", None, None, None, None, None, None))
    db.commit()
    db.close()


if __name__ == "__main__":
    abook()
    wal()
    tb_local()
