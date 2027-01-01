//! P.12: operaciones de `iuredesk-cli` sobre el almacén que no son herramientas para modelos:
//! **exportar** (contactos a `.vcf`, calendario a `.ics`, una carpeta a `.mbox`) e **importar**
//! (lo mismo que Archivo → Importar: Thunderbird, Apple Mail, Outlook, mbox, `.eml`, `.ics`,
//! `.vcf`…). Corren donde está el almacén: dentro de la app abierta (por el puente, en su hilo,
//! sin tocar la interfaz) o directo con ella cerrada.
//!
//! Escribe sin pisar: si el archivo existe falla, salvo `"sobrescribir": true`; escribe a un
//! temporal y lo renombra (un corte no deja un archivo a medias).

use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::Utc;
use iuredesk_dav::ICalendar;
use iuredesk_store::{PimRef, Store};
use serde_json::{Value, json};

use crate::tools::{ToolContext, ToolError};

/// Archivos que se importan de una vez como mucho.
const MAX_IMPORT_PATHS: usize = 64;
/// Mensajes de una carpeta que se exportan como mucho.
const MAX_EXPORT_MESSAGES: usize = 500_000;
/// Contactos o eventos que se exportan como mucho.
const MAX_EXPORT_OBJECTS: usize = 200_000;

fn failed(ctx: &ToolContext, en: impl Into<String>, es: impl Into<String>) -> ToolError {
    ToolError::Failed(if ctx.spanish { es.into() } else { en.into() })
}

fn path_arg(a: &Value, k: &str, ctx: &ToolContext) -> Result<PathBuf, ToolError> {
    let p = a.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let p = p.ok_or_else(|| failed(ctx, format!("Missing «{k}»."), format!("Falta «{k}».")))?;
    let p = PathBuf::from(p);
    // Las rutas llegan resueltas por la CLI (la app tiene otra carpeta de trabajo).
    if !p.is_absolute() {
        return Err(failed(ctx, "The path must be absolute.", "La ruta debe ser absoluta."));
    }
    Ok(p)
}

/// Escribe `parts` en `path` por un temporal (sin pisar, salvo `overwrite`).
fn write_file(
    path: &Path,
    overwrite: bool,
    ctx: &ToolContext,
    fill: impl FnOnce(&mut dyn Write) -> std::io::Result<()>,
) -> Result<(), ToolError> {
    if path.exists() && !overwrite {
        return Err(failed(
            ctx,
            format!("{} already exists (use --overwrite to replace it).", path.display()),
            format!("{} ya existe (usa --sobrescribir para reemplazarlo).", path.display()),
        ));
    }
    let io = |e: std::io::Error| {
        failed(
            ctx,
            format!("Could not write {}: {e}", path.display()),
            format!("No se pudo escribir {}: {e}", path.display()),
        )
    };
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.iuredesk-tmp"));
    let run = (|| {
        let f = std::fs::File::create(&tmp)?;
        let mut w = std::io::BufWriter::new(f);
        fill(&mut w)?;
        w.flush()?;
        drop(w);
        std::fs::rename(&tmp, path)
    })();
    if let Err(e) = run {
        let _ = std::fs::remove_file(&tmp);
        return Err(io(e));
    }
    Ok(())
}

/// Ejecuta una operación (`exportar`, `importar`, y para IureFiles `buzones` y `anexos`).
pub fn run_op(store: &Store, op: &str, a: &Value, ctx: &ToolContext) -> Result<Value, ToolError> {
    match op {
        "exportar" => export(store, a, ctx),
        "importar" => import(store, a, ctx),
        "buzones" => crate::mail_files::mailboxes(store, ctx),
        "anexos" => crate::mail_files::list(store, a, ctx),
        other => Err(ToolError::Params(format!("op: {other}"))),
    }
}

fn export(store: &Store, a: &Value, ctx: &ToolContext) -> Result<Value, ToolError> {
    let path = path_arg(a, "archivo", ctx)?;
    let overwrite = a.get("sobrescribir").and_then(Value::as_bool).unwrap_or(false);
    let filter = a.get("de").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_lowercase);
    let st = |e: iuredesk_store::StoreError| {
        failed(
            ctx,
            format!("Could not read the local data: {e}"),
            format!("No se pudieron leer los datos locales: {e}"),
        )
    };
    let what = a.get("que").and_then(Value::as_str).unwrap_or("");
    let count = match what {
        "contactos" => {
            let mut cards = Vec::new();
            let books = store.address_books().map_err(st)?;
            for b in books.iter().filter(|b| filter.as_ref().is_none_or(|f| b.name.to_lowercase() == *f)) {
                for c in store.contacts(b.id).map_err(st)? {
                    if cards.len() >= MAX_EXPORT_OBJECTS {
                        break;
                    }
                    // La tarjeta original del servidor (no se pierde nada); si no hay, se arma.
                    let raw = store
                        .raw_object_data(PimRef::Contact(c.id))
                        .ok()
                        .flatten()
                        .map(|(_, d)| String::from_utf8_lossy(&d).to_string());
                    let card = match raw.filter(|r| r.contains("BEGIN:VCARD")) {
                        Some(r) => r,
                        None => {
                            let photo = c.photo.and_then(|h| store.blobs().get(&h).ok());
                            iuredesk_pim_sync::map::vcard::new_vcard(&c, photo.as_deref(), Utc::now()).to_vcf()
                        }
                    };
                    cards.push(card);
                }
            }
            if filter.is_some() && books.iter().all(|b| Some(b.name.to_lowercase()) != filter) {
                return Err(failed(
                    ctx,
                    "There is no address book with that name.",
                    "No hay una libreta con ese nombre.",
                ));
            }
            write_file(&path, overwrite, ctx, |w| {
                for c in &cards {
                    w.write_all(c.trim_end().as_bytes())?;
                    w.write_all(b"\r\n")?;
                }
                Ok(())
            })?;
            cards.len()
        }
        "calendario" => {
            let mut out = ICalendar::new();
            let mut tzids: Vec<String> = Vec::new();
            let mut n = 0usize;
            let cals = store.calendars().map_err(st)?;
            if filter.is_some() && cals.iter().all(|c| Some(c.name.to_lowercase()) != filter) {
                return Err(failed(
                    ctx,
                    "There is no calendar with that name.",
                    "No hay un calendario con ese nombre.",
                ));
            }
            for cal in cals.iter().filter(|c| filter.as_ref().is_none_or(|f| c.name.to_lowercase() == *f)) {
                for ev in store.events_in_calendar(cal.id).map_err(st)? {
                    if n >= MAX_EXPORT_OBJECTS {
                        break;
                    }
                    let raw = store
                        .raw_object_data(PimRef::Event(ev.id))
                        .ok()
                        .flatten()
                        .and_then(|(_, d)| ICalendar::parse_bytes(&d).ok());
                    let one = raw.unwrap_or_else(|| iuredesk_pim_sync::map::ical::new_event_ics(&ev, Utc::now()));
                    for comp in one.root.components {
                        if comp.name == "VTIMEZONE" {
                            let id = comp.text("TZID").unwrap_or_default();
                            if tzids.contains(&id) {
                                continue;
                            }
                            tzids.push(id);
                        }
                        out.root.components.push(comp);
                    }
                    n += 1;
                }
            }
            // Las zonas primero (algunos lectores lo esperan así).
            out.root.components.sort_by_key(|c| c.name != "VTIMEZONE");
            let text = out.to_ics();
            write_file(&path, overwrite, ctx, |w| w.write_all(text.as_bytes()))?;
            n
        }
        "correo" => {
            let Some(name) = filter else {
                return Err(failed(ctx, "Say which folder (--from).", "Di qué carpeta (--de)."));
            };
            let folders = store.all_folders().map_err(st)?;
            // Con varias cuentas, `cuenta` (su correo) dice de cuál.
            let account = a.get("cuenta").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
            let labels = store.account_labels().map_err(st)?;
            let account =
                match account {
                    None => None,
                    Some(e) => Some(labels.iter().find(|l| l.email.eq_ignore_ascii_case(e)).map(|l| l.id).ok_or_else(
                        || failed(ctx, format!("There is no account «{e}»."), format!("No hay una cuenta «{e}».")),
                    )?),
                };
            let found: Vec<_> = folders
                .iter()
                .filter(|f| account.is_none_or(|a| f.account == a))
                .filter(|f| f.name.to_lowercase() == name || f.remote_path.to_lowercase() == name)
                .collect();
            let folder = match found.as_slice() {
                [f] => *f,
                [] => {
                    return Err(failed(
                        ctx,
                        format!("There is no folder «{name}»."),
                        format!("No hay una carpeta «{name}»."),
                    ));
                }
                _ => {
                    return Err(failed(
                        ctx,
                        format!("Several accounts have a folder «{name}»: say which with --account."),
                        format!("Varias cuentas tienen una carpeta «{name}»: di de cuál con --cuenta."),
                    ));
                }
            };
            let ids = store.list_ids(folder.id).map_err(st)?;
            let mut n = 0usize;
            write_file(&path, overwrite, ctx, |w| {
                for id in ids.iter().take(MAX_EXPORT_MESSAGES) {
                    let Ok(raw) = store.get_raw(*id) else { continue };
                    write_mbox(w, &raw, store.get_envelope(*id).ok().flatten().map(|e| e.date))?;
                    n += 1;
                }
                Ok(())
            })?;
            n
        }
        // Uno de los de `anexos`; no está en la CLI.
        "anexo" => {
            let bytes = crate::mail_files::content(store, a, ctx)?;
            write_file(&path, overwrite, ctx, |w| w.write_all(&bytes))?;
            1
        }
        _ => {
            return Err(failed(
                ctx,
                "Export what? contacts, calendar or mail.",
                "¿Exportar qué? contactos, calendario o correo.",
            ));
        }
    };
    Ok(json!({"que": what, "archivo": path.display().to_string(), "cuantos": count}))
}

/// Un mensaje en formato mbox (mboxrd: las líneas `From ` del cuerpo se citan con `>`).
fn write_mbox(w: &mut dyn Write, raw: &[u8], date: Option<chrono::DateTime<Utc>>) -> std::io::Result<()> {
    let when = date.unwrap_or_else(Utc::now).format("%a %b %e %H:%M:%S %Y");
    writeln!(w, "From MAILER-DAEMON {when}")?;
    for line in raw.split(|b| *b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let body = line.iter().position(|b| *b != b'>').and_then(|i| line.get(i..));
        if body.is_some_and(|b| b.starts_with(b"From ")) {
            w.write_all(b">")?;
        }
        w.write_all(line)?;
        w.write_all(b"\n")?;
    }
    w.write_all(b"\n")
}

fn import(store: &Store, a: &Value, ctx: &ToolContext) -> Result<Value, ToolError> {
    let paths: Vec<PathBuf> = a
        .get("rutas")
        .and_then(Value::as_array)
        .map(|l| l.iter().take(MAX_IMPORT_PATHS).filter_map(Value::as_str).map(PathBuf::from).collect())
        .unwrap_or_default();
    if paths.is_empty() {
        return Err(failed(ctx, "Say what to import.", "Di qué importar."));
    }
    if let Some(p) = paths.iter().find(|p| !p.is_absolute() || !p.exists()) {
        return Err(failed(ctx, format!("Not found: {}", p.display()), format!("No existe: {}", p.display())));
    }
    let opts = iuredesk_import::ImportOptions {
        account_name: a.get("cuenta").and_then(Value::as_str).map(str::to_string).filter(|s| !s.trim().is_empty()),
        lang: if ctx.spanish { "es".into() } else { "en".into() },
        time_zone: ctx.zone,
        resume: true,
        ..Default::default()
    };
    let rep = iuredesk_import::Importer::new(store).options(opts).run(&paths, |_| {}).map_err(|e| {
        failed(
            ctx,
            format!("The import stopped: {e}. Run it again to continue where it left off."),
            format!("La importación se detuvo: {e}. Vuelve a lanzarla para seguir donde quedó."),
        )
    })?;
    let c = &rep.counts;
    Ok(json!({
        "mensajes": c.messages,
        "duplicados": c.duplicates,
        "carpetas": c.folders,
        "contactos": c.contacts,
        "eventos": c.events,
        "tareas": c.tasks,
        "notas": c.notes,
        "omitidos": c.skipped,
        "cuentas": rep.accounts,
        "avisos": rep.notices.iter().take(20).map(|n| n.human(if ctx.spanish { "es" } else { "en" })).collect::<Vec<_>>(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mbox_quotes_from_lines() {
        let mut out = Vec::new();
        write_mbox(&mut out, b"Subject: x\r\n\r\nFrom here\r\n>From there\r\nok", None).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s.starts_with("From MAILER-DAEMON "));
        assert!(s.contains("\n>From here\n"));
        assert!(s.contains("\n>>From there\n"));
        assert!(s.ends_with("ok\n\n"));
    }
}
