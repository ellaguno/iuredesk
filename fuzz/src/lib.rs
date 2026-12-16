//! Objetivos de fuzzing: cada función recibe bytes arbitrarios (lo que mandaría un servidor, un
//! archivo o un correo hostil) y los pasa por un analizador. La única regla es la de todo el
//! proyecto: nunca fallar (sin pánicos, sin bucles sin fin, sin memoria sin límite). El resultado
//! se descarta.
//!
//! Las mismas funciones las usan los binarios de libFuzzer (`fuzz_targets/`) y la reproducción
//! del corpus en Rust estable (`tests/replay.rs`).

#![forbid(unsafe_code)]

use std::io::Cursor;

use chrono::{TimeZone, Utc};
use iuredesk_model::{AccountId, FolderId};

/// Tamaño máximo de una entrada (los analizadores ya acotan; esto acota el tiempo por caso).
pub const MAX_INPUT: usize = 256 * 1024;

fn cap(data: &[u8]) -> &[u8] {
    data.get(..MAX_INPUT).unwrap_or(data)
}

fn text(data: &[u8]) -> String {
    String::from_utf8_lossy(cap(data)).into_owned()
}

/// Respuestas del servidor IMAP (líneas con literales, listas anidadas, códigos).
pub fn imap_response(data: &[u8]) {
    let data = cap(data);
    let _ = iuredesk_imap::codec::parse_response(data);
    let _ = iuredesk_imap::codec::parse_items(data);
    let _ = iuredesk_imap::codec::parse_code(data);
    let _ = iuredesk_imap::mutf7::decode(data);
    let _ = iuredesk_imap::codec::parse_internal_date(&text(data));
}

/// iCalendar (eventos, tareas, zonas horarias, recurrencias).
pub fn ical(data: &[u8]) {
    let data = cap(data);
    let _ = iuredesk_dav::ical::parse_bytes(data);
    let _ = iuredesk_dav::ICalendar::parse_bytes(data);
    if let Ok(all) = iuredesk_dav::ICalendar::parse_all(&text(data)) {
        for cal in all.iter().take(8) {
            let _ = cal.to_ics();
            for ev in cal.events().chain(cal.todos()).take(32) {
                let _ = (ev.uid(), ev.summary(), ev.dtstart(), ev.dtend(), ev.duration(), ev.rrules());
                if let Some(start) = ev.dtstart() {
                    let _ = cal.to_utc(&start, chrono_tz::Tz::UTC);
                }
            }
        }
    }
}

/// vCard 3 y 4.
pub fn vcard(data: &[u8]) {
    if let Ok(cards) = iuredesk_dav::VCard::parse_all(&text(data)) {
        for c in cards.iter().take(8) {
            let _ = (c.to_vcf(), c.display_name(), c.name(), c.organization(), c.emails(), c.phones(), c.note());
        }
    }
}

/// Invitaciones iTIP que llegan por correo.
pub fn itip(data: &[u8]) {
    let data = cap(data);
    for ct in [None, Some("text/calendar; method=REQUEST"), Some("application/ics")] {
        let _ = iuredesk_dav::ItipMessage::parse(data, ct);
    }
}

/// Correo crudo (RFC 5322 + MIME): sobre, cuerpo, adjuntos, extracto.
pub fn mime(data: &[u8]) {
    let data = cap(data);
    let received = Utc.timestamp_opt(1_800_000_000, 0).single().unwrap_or_default();
    let (env, _) = iuredesk_sync::parse::envelope_from_raw(data, FolderId::new(1), received);
    let _ = env.sender_display();
    let _ = iuredesk_sync::parse::parse_body(data);
    let half = data.len() / 2;
    let _ =
        iuredesk_sync::parse::preview_from_partial(data.get(..half).unwrap_or(&[]), data.get(half..).unwrap_or(&[]));
    let _ = iuredesk_sync::parse::decode_words(data);
}

/// Scripts Sieve del servidor (ManageSieve).
pub fn sieve(data: &[u8]) {
    let src = text(data);
    let _ = iuredesk_rules::sieve::check(&src);
    let resolve = |_: &str| None;
    let ctx =
        iuredesk_rules::sieve::ReadCtx { account: AccountId::new(1), trash_path: Some("Trash"), resolve: &resolve };
    let _ = iuredesk_rules::sieve::from_sieve(&src, &ctx);
}

/// El lenguaje de búsqueda (`de:`, `antes:`, comillas…), que también llega por MCP y la CLI.
pub fn search_query(data: &[u8]) {
    let q = iuredesk_store::parse_query(&text(data));
    let _ = q.is_empty();
}

/// Saneado del HTML de un correo antes de pintarlo.
pub fn html(data: &[u8]) {
    let _ = iuredesk_html_view::sanitize(&text(data));
}

/// Archivos mbox que se importan (Thunderbird, Takeout).
pub fn mbox(data: &[u8]) {
    let mut r = iuredesk_import::mbox::MboxReader::new(Cursor::new(cap(data)), 0, 64 * 1024);
    for _ in 0..1_000 {
        match r.next_message() {
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => break,
        }
    }
}

/// Los objetivos por nombre (la reproducción del corpus recorre esta lista).
pub const TARGETS: [(&str, fn(&[u8])); 9] = [
    ("imap_response", imap_response),
    ("ical", ical),
    ("vcard", vcard),
    ("itip", itip),
    ("mime", mime),
    ("sieve", sieve),
    ("search_query", search_query),
    ("html", html),
    ("mbox", mbox),
];
