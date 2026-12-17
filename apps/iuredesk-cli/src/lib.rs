//! P.12: `iuredesk-cli`, IureDesk desde la terminal (PLAN.md §4, `apps/iuredesk-cli`).
//!
//! - **Consultas y altas** (`buscar`, `leer`, `agenda`, `contactos`, `tareas`, `nota`,
//!   `borrador`, `evento`): son las herramientas del servidor MCP. Con la ventana abierta van por
//!   su puente (redb es de un solo proceso); con ella cerrada, sobre el almacén.
//! - **Comandos por id** (`comando contacts.merge_duplicates:yes`, `comandos` para verlos): con la
//!   ventana abierta los ejecuta ella (y se ve); cerrada, una sesión sin ventana. Lo que solo se
//!   usa en la ventana o pide confirmación lo dice (con el id que confirma).
//! - Salida legible o `--json`. Códigos: 0 hecho, 1 error, 2 uso, 3 pide confirmación, 4 necesita
//!   la ventana.
//!
//! - **sync, enviar, importar, exportar**: sincronizar ya, enviar un correo (por la bandeja de
//!   salida, con firma), importar como Archivo → Importar y exportar contactos (`.vcf`), calendario
//!   (`.ics`) o una carpeta (`.mbox`).
//!
//! `borrador` nunca envía (lo deja en Borradores); `enviar` sí, y solo cuando se lo piden.

#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unimplemented,
    clippy::todo,
    clippy::unreachable
)]

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use iuredesk_engine::command_report::{CommandReport, ReportStatus, report};
use iuredesk_engine::{OfflineTransport, Prefs, Session, SessionConfig, Text, Zone, pick};
use iuredesk_mcp::{BridgeClient, DeskMcp, ToolError, ToolOutput};
use serde_json::{Value, json};

/// Códigos de salida.
pub const EXIT_OK: u8 = 0;
pub const EXIT_ERROR: u8 = 1;
pub const EXIT_USAGE: u8 = 2;
pub const EXIT_CONFIRM: u8 = 3;
pub const EXIT_WINDOW: u8 = 4;

/// Tope de lo que se lee de la entrada estándar (texto de una nota o un borrador).
const MAX_STDIN: u64 = 512 * 1024;
/// Argumentos que se miran como mucho.
const MAX_ARGS: usize = 256;

/// Ayuda.
pub fn help() -> String {
    pick(
        "IureDesk from the terminal

Usage: iuredesk-cli [--sample] [--json] <command> …

  search <text…> [-n N]           search mail (from:, to:, subject:, has:attachment, is:unread)
  read <thread> | --message <id>  read a conversation
  calendar [--from D] [--to D]    events (YYYY-MM-DD; default the next 7 days)
  contacts <text…> [-n N]         find contacts
  tasks [--all]                   pending tasks (--all: also finished)
  note <title> [text | -]         create a note (Markdown; - reads standard input)
  draft [--to A] [--cc A] [--subject S] [--account A] [text | -]
                                  save a draft (never sent: review it in IureDesk)
  event <title> <start> [--end E] [--place P]
                                  create an event (start YYYY-MM-DDTHH:MM, or a date for all day)
  sync [--timeout S]              sync now (window closed: waits until up to date)
  send --to A [--cc A] [--bcc A] [--subject S] [--account A] [--attach F]… [text | -]
                                  send an email (window closed: waits until it goes out)
  import <path…> [--account name] import mail, contacts, calendars (Thunderbird, Apple Mail,
                                  Outlook .pst/.msg, mbox, .eml, .ics, .vcf…)
  export contacts|calendar|mail <file> [--from name] [--account email] [--overwrite]
                                  contacts to .vcf, calendar to .ics, a folder to .mbox
  run <command-id>                run a command (contacts.merge_duplicates:yes, view.theme.dark…)
  commands [filter]               list command ids

  --sample   the sample mailbox (doesn't touch your data)
  --json     JSON output
With IureDesk open, everything goes through the window. Exit codes: 0 done, 1 error, 2 usage,
3 needs confirmation (repeat with the id shown), 4 only works in the window.
Spanish names work too: buscar, leer, agenda, contactos, tareas, nota, borrador, evento, enviar,
importar, exportar, comando, comandos.
",
        "IureDesk desde la terminal

Uso: iuredesk-cli [--sample] [--json] <orden> …

  buscar <texto…> [-n N]          busca en el correo (de:, para:, asunto:, has:attachment, is:unread)
  leer <hilo> | --mensaje <id>    lee una conversación
  agenda [--desde F] [--hasta F]  eventos (AAAA-MM-DD; por omisión los próximos 7 días)
  contactos <texto…> [-n N]       busca contactos
  tareas [--todas]                tareas pendientes (--todas: también las terminadas)
  nota <título> [texto | -]       crea una nota (Markdown; - lee la entrada estándar)
  borrador [--para D] [--cc D] [--asunto A] [--cuenta C] [texto | -]
                                  guarda un borrador (nunca se envía: revísalo en IureDesk)
  evento <título> <inicio> [--fin F] [--lugar L]
                                  crea un evento (inicio AAAA-MM-DDTHH:MM, o una fecha para todo el día)
  sync [--tiempo S]               sincroniza ya (con la ventana cerrada, espera a estar al día)
  enviar --para D [--cc D] [--cco D] [--asunto A] [--cuenta C] [--adjunto F]… [texto | -]
                                  envía un correo (con la ventana cerrada, espera a que salga)
  importar <ruta…> [--cuenta nombre]
                                  importa correo, contactos y calendarios (Thunderbird, Apple Mail,
                                  Outlook .pst/.msg, mbox, .eml, .ics, .vcf…)
  exportar contactos|calendario|correo <archivo> [--de nombre] [--cuenta correo] [--sobrescribir]
                                  contactos a .vcf, calendario a .ics, una carpeta a .mbox
  comando <id>                    ejecuta un comando (contacts.merge_duplicates:yes, view.theme.dark…)
  comandos [filtro]               lista los ids de los comandos

  --sample   el buzón de ejemplo (no toca tus datos)
  --json     salida en JSON
Con IureDesk abierto, todo pasa por la ventana. Códigos de salida: 0 hecho, 1 error, 2 uso,
3 pide confirmación (repítelo con el id que se indica), 4 solo funciona en la ventana.
También en inglés: search, read, calendar, contacts, tasks, note, draft, event, send, import,
export, run, commands.
",
    )
    .to_string()
}

/// Dónde están los datos y cómo leer la entrada (las pruebas lo fijan).
pub struct Env {
    /// Carpeta de datos de IureDesk (`IUREDESK_DATA_DIR` o la del sistema).
    pub data_dir: PathBuf,
    /// Carpeta del puente (`None` = la del sistema).
    pub runtime_dir: Option<PathBuf>,
    /// Entrada estándar (para `-`).
    pub stdin: Box<dyn Read>,
    /// Buscar la llave del almacén cifrado (P.9) en el llavero del sistema (las pruebas no).
    pub keyring: bool,
    /// Preferencias de la sesión sin ventana (`None` = no se guardan).
    pub prefs_path: Option<PathBuf>,
    /// Archivo de cuentas (`None` = el del sistema).
    pub accounts_path: Option<PathBuf>,
    /// Carpeta de trabajo (las rutas relativas se resuelven aquí: la app abierta tiene otra).
    pub cwd: PathBuf,
}

impl Env {
    /// El de verdad.
    pub fn system() -> Self {
        let custom = std::env::var_os("IUREDESK_DATA_DIR").filter(|v| !v.is_empty()).map(PathBuf::from);
        let prefs_path = match &custom {
            Some(d) => Some(d.join("prefs.json")),
            None => Prefs::default_path(),
        };
        let accounts_path = custom.as_ref().map(|d| d.join("accounts.json"));
        let data_dir = custom.unwrap_or_else(|| dirs::data_dir().unwrap_or_else(std::env::temp_dir).join("iuredesk"));
        Self {
            data_dir,
            runtime_dir: None,
            stdin: Box::new(std::io::stdin()),
            keyring: true,
            prefs_path,
            accounts_path,
            cwd: std::env::current_dir().unwrap_or_default(),
        }
    }
}

/// Resultado: código de salida y lo que va a stdout y a stderr.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub code: u8,
    pub out: String,
    pub err: String,
}

impl Output {
    fn ok(out: String) -> Self {
        Self { code: EXIT_OK, out, err: String::new() }
    }

    fn fail(code: u8, err: String) -> Self {
        Self { code, out: String::new(), err }
    }
}

/// Opciones generales y el resto de los argumentos.
struct Parsed {
    sample: bool,
    json: bool,
    words: Vec<String>,
}

fn parse_global(args: &[String]) -> Parsed {
    let mut p = Parsed { sample: false, json: false, words: Vec::new() };
    for a in args.iter().take(MAX_ARGS) {
        match a.as_str() {
            "--sample" if p.words.is_empty() => p.sample = true,
            "--json" if p.words.is_empty() => p.json = true,
            // También después de la orden.
            "--json" => p.json = true,
            "--sample" => p.sample = true,
            _ => p.words.push(a.clone()),
        }
    }
    p
}

/// Opciones con valor (`--para x`) y palabras sueltas de una orden.
struct Opts {
    flags: Vec<(String, Option<String>)>,
    rest: Vec<String>,
}

impl Opts {
    /// `with_value`: las opciones que llevan valor.
    fn parse(words: &[String], with_value: &[&str]) -> Result<Self, String> {
        let mut o = Opts { flags: Vec::new(), rest: Vec::new() };
        let mut it = words.iter();
        while let Some(w) = it.next() {
            if w.starts_with("--") || (w.starts_with('-') && w.len() == 2 && w != "-") {
                if with_value.contains(&w.as_str()) {
                    let Some(v) = it.next() else {
                        return Err(format!("{}: {w}", pick("missing value for", "falta el valor de")));
                    };
                    o.flags.push((w.clone(), Some(v.clone())));
                } else {
                    o.flags.push((w.clone(), None));
                }
            } else {
                o.rest.push(w.clone());
            }
        }
        Ok(o)
    }

    fn get(&self, names: &[&str]) -> Option<&str> {
        self.flags.iter().rev().find(|(k, _)| names.contains(&k.as_str())).and_then(|(_, v)| v.as_deref())
    }

    fn has(&self, names: &[&str]) -> bool {
        self.flags.iter().any(|(k, _)| names.contains(&k.as_str()))
    }

    /// Opciones que la orden no conoce.
    fn unknown(&self, known: &[&str]) -> Option<&str> {
        self.flags.iter().map(|(k, _)| k.as_str()).find(|k| !known.contains(k))
    }
}

fn usage(msg: impl Into<String>) -> Output {
    let msg = msg.into();
    Output::fail(EXIT_USAGE, format!("{msg}\n{}\n", pick("See: iuredesk-cli --help", "Mira: iuredesk-cli --help")))
}

/// Punto de entrada (sin el nombre del programa).
pub fn run(args: &[String], mut env: Env) -> Output {
    let p = parse_global(args);
    let Some((cmd, rest)) = p.words.split_first() else {
        return Output::ok(help());
    };
    match cmd.as_str() {
        "--help" | "-h" | "help" | "ayuda" => return Output::ok(help()),
        "--version" | "-V" => return Output::ok(format!("iuredesk-cli {}\n", env!("CARGO_PKG_VERSION"))),
        "comandos" | "commands" => return list_commands(rest, p.json),
        _ => {}
    }
    let store_dir = env.data_dir.join(if p.sample { "sample" } else { "store" });
    match cmd.as_str() {
        "comando" | "run" => {
            let Some(id) = rest.first().filter(|_| rest.len() == 1) else {
                return usage(pick(
                    "Give one command id: iuredesk-cli run <id>",
                    "Da un id de comando: iuredesk-cli comando <id>",
                ));
            };
            run_command(id, &store_dir, &env, p.sample, p.json)
        }
        "sync" | "sincronizar" => run_sync(rest, &store_dir, &env, p.sample, p.json),
        "enviar" | "send" => run_send(rest, &store_dir, &mut env, p.sample, p.json),
        "importar" | "import" => run_import(rest, &store_dir, &env, p.json),
        "exportar" | "export" => run_export(rest, &store_dir, &env, p.json),
        other => match run_tool_cmd(other, rest, &mut env) {
            Ok(Some((tool, args))) => run_tool(&tool, &args, &store_dir, &env, p.json),
            Ok(None) => usage(format!("{}: {other}", pick("Unknown command", "Orden desconocida"))),
            Err(out) => out,
        },
    }
}

/// Texto de la orden: palabras sueltas, o la entrada estándar con `-`.
fn body(rest: &[String], env: &mut Env) -> Result<String, Output> {
    if rest.len() == 1 && rest.first().is_some_and(|r| r == "-") {
        let mut s = String::new();
        env.stdin.by_ref().take(MAX_STDIN).read_to_string(&mut s).map_err(|e| {
            Output::fail(
                EXIT_ERROR,
                format!("{}: {e}\n", pick("Could not read the input", "No se pudo leer la entrada")),
            )
        })?;
        return Ok(s);
    }
    Ok(rest.join(" "))
}

/// Traduce una orden a una herramienta del MCP. `Ok(None)` = orden desconocida.
fn tool_call(cmd: &str, words: &[String]) -> Result<Option<(String, Value)>, Output> {
    let limit = |o: &Opts| -> Result<Option<u64>, Output> {
        match o.get(&["-n", "--limit", "--limite"]) {
            None => Ok(None),
            Some(n) => n
                .parse::<u64>()
                .map(Some)
                .map_err(|_| usage(format!("{}: {n}", pick("not a number", "no es un número")))),
        }
    };
    let parse = |with: &[&str]| Opts::parse(words, with).map_err(usage);
    let check = |o: &Opts, known: &[&str]| match o.unknown(known) {
        Some(k) => Err(usage(format!("{}: {k}", pick("Unknown option", "Opción desconocida")))),
        None => Ok(()),
    };
    let call = match cmd {
        "buscar" | "search" => {
            let o = parse(&["-n", "--limit", "--limite"])?;
            check(&o, &["-n", "--limit", "--limite"])?;
            if o.rest.is_empty() {
                return Err(usage(pick("What should I search for?", "¿Qué busco?")));
            }
            let mut a = json!({"query": o.rest.join(" ")});
            if let Some(n) = limit(&o)? {
                a["limit"] = json!(n);
            }
            ("buscar_correo", a)
        }
        "leer" | "read" => {
            let o = parse(&["--mensaje", "--message"])?;
            check(&o, &["--mensaje", "--message"])?;
            match (o.get(&["--mensaje", "--message"]), o.rest.as_slice()) {
                (Some(m), []) => ("leer_hilo", json!({"message_id": m})),
                (None, [t]) => ("leer_hilo", json!({"thread_id": t})),
                _ => {
                    return Err(usage(pick(
                        "Give a thread id (or --message <id>).",
                        "Da un id de hilo (o --mensaje <id>).",
                    )));
                }
            }
        }
        "agenda" | "calendar" => {
            let keys = ["--desde", "--from", "--hasta", "--to", "--zona", "--zone"];
            let o = parse(&keys)?;
            check(&o, &keys)?;
            if !o.rest.is_empty() {
                return Err(usage(pick(
                    "Use --from and --to for the dates.",
                    "Usa --desde y --hasta para las fechas.",
                )));
            }
            let mut a = json!({});
            for (k, names) in
                [("desde", ["--desde", "--from"]), ("hasta", ["--hasta", "--to"]), ("zona", ["--zona", "--zone"])]
            {
                if let Some(v) = o.get(&names) {
                    a[k] = json!(v);
                }
            }
            ("agenda", a)
        }
        "contactos" | "contacts" => {
            let o = parse(&["-n", "--limit", "--limite"])?;
            check(&o, &["-n", "--limit", "--limite"])?;
            if o.rest.is_empty() {
                return Err(usage(pick("Who should I look for?", "¿A quién busco?")));
            }
            let mut a = json!({"q": o.rest.join(" ")});
            if let Some(n) = limit(&o)? {
                a["limit"] = json!(n);
            }
            ("buscar_contacto", a)
        }
        "tareas" | "tasks" => {
            let o = parse(&["-n", "--limit", "--limite"])?;
            check(&o, &["--todas", "--all", "-n", "--limit", "--limite"])?;
            let mut a = json!({"incluir_terminadas": o.has(&["--todas", "--all"])});
            if let Some(n) = limit(&o)? {
                a["limit"] = json!(n);
            }
            ("mis_tareas", a)
        }
        _ => return Ok(None),
    };
    Ok(Some((call.0.to_string(), call.1)))
}

/// Las órdenes que crean (necesitan leer la entrada estándar).
fn creating_call(cmd: &str, words: &[String], env: &mut Env) -> Result<Option<(String, Value)>, Output> {
    let parse = |with: &[&str]| Opts::parse(words, with).map_err(usage);
    let check = |o: &Opts, known: &[&str]| match o.unknown(known) {
        Some(k) => Err(usage(format!("{}: {k}", pick("Unknown option", "Opción desconocida")))),
        None => Ok(()),
    };
    match cmd {
        "nota" | "note" => {
            let o = parse(&[])?;
            check(&o, &[])?;
            let Some((title, rest)) = o.rest.split_first() else {
                return Err(usage(pick("Give the note a title.", "Dale un título a la nota.")));
            };
            let text = body(rest, env)?;
            Ok(Some(("crear_nota".into(), json!({"title": title, "markdown": text}))))
        }
        "borrador" | "draft" => {
            let keys = [
                "--para",
                "--to",
                "--cc",
                "--asunto",
                "--subject",
                "--cuenta",
                "--account",
                "--responde",
                "--reply-to",
            ];
            let o = parse(&keys)?;
            check(&o, &keys)?;
            let text = body(&o.rest, env)?;
            if text.trim().is_empty() {
                return Err(usage(pick("Write the body (or - to read it).", "Escribe el cuerpo (o - para leerlo).")));
            }
            let mut a = json!({"body_markdown": text});
            for (k, names) in [
                ("to", ["--para", "--to"]),
                ("cc", ["--cc", "--cc"]),
                ("subject", ["--asunto", "--subject"]),
                ("account", ["--cuenta", "--account"]),
                ("reply_to_message_id", ["--responde", "--reply-to"]),
            ] {
                if let Some(v) = o.get(&names) {
                    a[k] = json!(v);
                }
            }
            Ok(Some(("crear_borrador".into(), a)))
        }
        "evento" | "event" => {
            let keys = ["--fin", "--end", "--lugar", "--place", "--descripcion", "--description", "--zona", "--zone"];
            let o = parse(&keys)?;
            check(&o, &keys)?;
            let [title, start] = o.rest.as_slice() else {
                return Err(usage(pick(
                    "Give a title and a start: event \"Call\" 2026-12-18T10:00",
                    "Da título e inicio: evento \"Llamada\" 2026-12-18T10:00",
                )));
            };
            let mut a = json!({"titulo": title, "inicio": start});
            for (k, names) in [
                ("fin", ["--fin", "--end"]),
                ("lugar", ["--lugar", "--place"]),
                ("descripcion", ["--descripcion", "--description"]),
                ("zona", ["--zona", "--zone"]),
            ] {
                if let Some(v) = o.get(&names) {
                    a[k] = json!(v);
                }
            }
            Ok(Some(("crear_evento".into(), a)))
        }
        _ => Ok(None),
    }
}

/// `iuredesk-cli <orden>` sobre las herramientas del MCP.
fn run_tool_cmd(cmd: &str, words: &[String], env: &mut Env) -> Result<Option<(String, Value)>, Output> {
    match creating_call(cmd, words, env)? {
        Some(c) => Ok(Some(c)),
        None => tool_call(cmd, words),
    }
}

fn store_key(store_dir: &Path, env: &Env, sample: bool) -> Option<iuredesk_store::StoreKey> {
    if sample || !env.keyring || !iuredesk_store::Store::is_encrypted_at(store_dir) {
        return None;
    }
    use iuredesk_accounts::SecretStore;
    iuredesk_accounts::KeyringStore
        .get(iuredesk_accounts::LOCAL_SECRETS_ID, iuredesk_accounts::SecretPurpose::StoreKey)
        .ok()
        .flatten()
        .and_then(|h| iuredesk_store::StoreKey::from_hex(&h))
}

fn run_tool(tool: &str, args: &Value, store_dir: &Path, env: &Env, json_out: bool) -> Output {
    if let Err(out) = ensure_sample(store_dir, env) {
        return out;
    }
    let mcp = mcp_for(store_dir, env);
    match mcp.run(tool, args) {
        Ok(out) => Output::ok(if json_out { json_text(&out) } else { human(tool, &out) }),
        Err(ToolError::Params(m) | ToolError::Failed(m)) => {
            if json_out {
                Output { code: EXIT_ERROR, out: format!("{}\n", json!({"error": m})), err: String::new() }
            } else {
                Output::fail(EXIT_ERROR, format!("{m}\n"))
            }
        }
    }
}

fn json_text(out: &ToolOutput) -> String {
    let v = match out {
        ToolOutput::Data(v) => v.clone(),
        ToolOutput::Text(t) => json!({"text": t}),
    };
    format!("{}\n", serde_json::to_string_pretty(&v).unwrap_or_default())
}

// ------------------------------------------------------------------ salida legible

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

/// Fecha y hora cortas en la zona del equipo.
fn when(rfc: &str, tz: Tz) -> String {
    match DateTime::parse_from_rfc3339(rfc) {
        Ok(d) => d.with_timezone(&Utc).with_timezone(&tz).format("%Y-%m-%d %H:%M").to_string(),
        Err(_) => rfc.chars().take(16).collect::<String>().replace('T', " "),
    }
}

fn list<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v.get(k).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

/// Texto para leer en la terminal; lo que no se conoce, en JSON.
pub fn human(tool: &str, out: &ToolOutput) -> String {
    let v = match out {
        ToolOutput::Text(t) => return if t.ends_with('\n') { t.clone() } else { format!("{t}\n") },
        ToolOutput::Data(v) => v,
    };
    let tz = iuredesk_mcp::tools::system_zone();
    let mut o = String::new();
    match tool {
        "buscar_correo" => {
            for r in list(v, "results") {
                let mark = if r.get("unread").and_then(Value::as_bool) == Some(true) { "●" } else { " " };
                let clip = if r.get("has_attachments").and_then(Value::as_bool) == Some(true) { " 📎" } else { "" };
                let thread =
                    r.get("thread_id").and_then(Value::as_u64).map(|t| t.to_string()).unwrap_or_else(|| "-".into());
                o.push_str(&format!(
                    "{mark} {}  {}  {}{clip}\n    {} {thread} · {}\n",
                    when(s(r, "date"), tz),
                    s(r, "from"),
                    s(r, "subject"),
                    pick("thread", "hilo"),
                    s(r, "folder"),
                ));
            }
            if o.is_empty() {
                o.push_str(pick("Nothing found.\n", "No se encontró nada.\n"));
            }
        }
        "agenda" => {
            for e in list(v, "events") {
                let time = if e.get("all_day").and_then(Value::as_bool) == Some(true) {
                    format!(
                        "{}  {}",
                        s(e, "start").chars().take(10).collect::<String>(),
                        pick("all day   ", "todo el día")
                    )
                } else {
                    let st = s(e, "start").replace('T', " ");
                    let en = s(e, "end").split('T').nth(1).unwrap_or("").chars().take(5).collect::<String>();
                    format!("{}–{en}", st.chars().take(16).collect::<String>())
                };
                let place = s(e, "location");
                let place = if place.is_empty() { String::new() } else { format!(" · {place}") };
                o.push_str(&format!("{time}  {}{place}  ({})\n", s(e, "title"), s(e, "calendar")));
            }
            if o.is_empty() {
                o.push_str(pick("No events.\n", "Sin eventos.\n"));
            }
        }
        "buscar_contacto" => {
            for c in list(v, "contacts") {
                let mut parts: Vec<String> = Vec::new();
                parts.extend(list(c, "emails").iter().map(|e| s(e, "value").to_string()));
                parts.extend(list(c, "phones").iter().map(|e| s(e, "value").to_string()));
                if !s(c, "org").is_empty() {
                    parts.push(s(c, "org").to_string());
                }
                o.push_str(&format!("{}\n    {}\n", s(c, "name"), parts.join(" · ")));
            }
            if o.is_empty() {
                o.push_str(pick("No contacts found.\n", "No se encontraron contactos.\n"));
            }
        }
        "mis_tareas" => {
            for t in list(v, "tasks") {
                let late = if t.get("overdue").and_then(Value::as_bool) == Some(true) { "!" } else { " " };
                let due = s(t, "due").replace('T', " ").chars().take(16).collect::<String>();
                let due = if due.is_empty() { " ".repeat(10) } else { due };
                o.push_str(&format!("{late} {due}  {}  ({})\n", s(t, "title"), s(t, "list")));
            }
            if o.is_empty() {
                o.push_str(pick("No pending tasks.\n", "Sin tareas pendientes.\n"));
            }
        }
        "crear_nota" => o.push_str(&format!("{} «{}»\n", pick("Note created:", "Nota creada:"), s(v, "title"))),
        "crear_evento" => o.push_str(&format!(
            "{} «{}» {} ({})\n",
            pick("Event created:", "Evento creado:"),
            s(v, "title"),
            s(v, "start").replace('T', " "),
            s(v, "calendar")
        )),
        "crear_borrador" => o.push_str(&format!("{}\n", s(v, "note"))),
        _ => o = format!("{}\n", serde_json::to_string_pretty(v).unwrap_or_default()),
    }
    o
}

// ------------------------------------------------------------------ comandos

fn list_commands(rest: &[String], json_out: bool) -> Output {
    let filter = rest.join(" ").to_lowercase();
    let found: Vec<&iuredesk_engine::CommandSpec> = iuredesk_engine::COMMANDS
        .iter()
        .filter(|c| {
            filter.is_empty() || [c.id, c.en, c.es, c.keywords].iter().any(|t| t.to_lowercase().contains(&filter))
        })
        .collect();
    if json_out {
        let v: Vec<Value> = found.iter().map(|c| json!({"id": c.id, "en": c.en, "es": c.es})).collect();
        return Output::ok(format!("{}\n", serde_json::to_string_pretty(&v).unwrap_or_default()));
    }
    let w = found.iter().map(|c| c.id.len()).max().unwrap_or(0);
    let mut o = String::new();
    for c in found {
        o.push_str(&format!("{:w$}  {}\n", c.id, c.label()));
    }
    Output::ok(o)
}

/// Sesión sin ventana sobre el almacén (la ventana está cerrada).
fn headless(store_dir: &Path, env: &Env, sample: bool, network: bool) -> Result<Session, Text> {
    let prefs_path = env.prefs_path.clone();
    if sample {
        let store =
            iuredesk_store::sample::open_sample(store_dir).map_err(|e| Text::new(e.to_string(), e.to_string()))?;
        return Session::new(SessionConfig {
            store: Arc::new(store),
            accounts: None,
            secrets: Arc::new(iuredesk_accounts::MemoryStore::default()),
            prefs_path,
            now: None,
            zone: Zone::Local,
            sample: true,
            sync: None,
            transport: Some(Arc::new(OfflineTransport)),
        })
        .map_err(|e| e.text());
    }
    if !store_dir.join("meta.redb").is_file() {
        return Err(Text::new(
            "IureDesk has no data yet: open it and add an account.",
            "IureDesk aún no tiene datos: ábrelo y agrega una cuenta.",
        ));
    }
    let store = iuredesk_store::Store::open_with_key(store_dir, store_key(store_dir, env, false).as_ref())
        .map_err(|e| Text::new(e.to_string(), e.to_string()))?;
    let accounts = match &env.accounts_path {
        Some(p) => Some(iuredesk_accounts::AccountStore::at(p)),
        None => iuredesk_accounts::AccountStore::open_default().ok(),
    };
    Session::new(SessionConfig {
        store: Arc::new(store),
        accounts,
        secrets: Arc::new(iuredesk_accounts::KeyringStore),
        prefs_path,
        now: None,
        zone: Zone::Local,
        sample: false,
        // Sin red (salvo `sync` y `enviar`): lo que haga un comando queda en la cola y sale al
        // abrir IureDesk.
        sync: network.then(iuredesk_engine::iuredesk_sync::SyncOptions::default),
        transport: None,
    })
    .map_err(|e| e.text())
}

fn report_output(r: CommandReport, json_out: bool) -> Output {
    let code = match r.status {
        ReportStatus::Ok => EXIT_OK,
        ReportStatus::Error => EXIT_ERROR,
        ReportStatus::Confirm => EXIT_CONFIRM,
        ReportStatus::Window => EXIT_WINDOW,
    };
    if json_out {
        let mut v = json!({"status": r.status.as_str(), "text": r.text.get()});
        if let Some(c) = &r.confirm {
            v["confirm"] = json!(c);
        }
        return Output { code, out: format!("{v}\n"), err: String::new() };
    }
    let line = format!("{}\n", r.text.get());
    if code == EXIT_OK { Output { code, out: line, err: String::new() } } else { Output::fail(code, line) }
}

fn run_command(id: &str, store_dir: &Path, env: &Env, sample: bool, json_out: bool) -> Output {
    if iuredesk_engine::command::find(id).is_none() {
        return usage(format!(
            "{}: {id}. {}",
            pick("Unknown command id", "Id de comando desconocido"),
            pick("List them with: iuredesk-cli commands", "Lístalos con: iuredesk-cli comandos")
        ));
    }
    // Con la ventana abierta lo ejecuta ella.
    if let Some(client) = BridgeClient::discover(store_dir, env.runtime_dir.as_deref()) {
        match client.command(id) {
            Ok(v) => {
                let status = ReportStatus::parse(s(&v, "status"));
                let text = s(&v, "text").to_string();
                let confirm = v.get("confirm").and_then(Value::as_str).map(str::to_string);
                return report_output(CommandReport { status, text: Text::new(text.clone(), text), confirm }, json_out);
            }
            Err(iuredesk_mcp::bridge::BridgeCallError::Tool(e)) => {
                return Output::fail(EXIT_ERROR, format!("{e}\n"));
            }
            // Punto de acceso huérfano: se intenta sin ventana.
            Err(iuredesk_mcp::bridge::BridgeCallError::Unreachable(_)) => {}
        }
    }
    let mut session = match headless(store_dir, env, sample, false) {
        Ok(s) => s,
        Err(t) => return Output::fail(EXIT_ERROR, format!("{}\n", t.get())),
    };
    let r = match session.run(id) {
        Ok(out) => report(&out),
        Err(e) => CommandReport::error(e.text()),
    };
    session.shutdown();
    report_output(r, json_out)
}

// ------------------------------------------------------------------ sync, enviar, importar, exportar

/// Ruta absoluta (relativa a la carpeta de trabajo de la CLI).
fn absolute(env: &Env, p: &str) -> PathBuf {
    let p = PathBuf::from(p);
    if p.is_absolute() { p } else { env.cwd.join(p) }
}

/// Segundos de una opción (`--tiempo 120`).
fn secs(o: &Opts, names: &[&str], default: u64) -> Result<u64, Output> {
    match o.get(names) {
        None => Ok(default),
        Some(v) => v
            .parse::<u64>()
            .map(|n| n.clamp(1, 24 * 3600))
            .map_err(|_| usage(format!("{}: {v}", pick("not a number", "no es un número")))),
    }
}

fn plain(status: ReportStatus, en: impl Into<String>, es: impl Into<String>) -> CommandReport {
    CommandReport { status, text: Text::new(en, es), confirm: None }
}

/// `sync`: con la ventana abierta, se lo pide a ella; cerrada, sincroniza aquí y espera a que
/// todas las cuentas estén al día (o fallen), con tope.
fn run_sync(words: &[String], store_dir: &Path, env: &Env, sample: bool, json_out: bool) -> Output {
    let keys = ["--tiempo", "--timeout"];
    let o = match Opts::parse(words, &keys) {
        Ok(o) => o,
        Err(e) => return usage(e),
    };
    if let Some(k) = o.unknown(&keys) {
        return usage(format!("{}: {k}", pick("Unknown option", "Opción desconocida")));
    }
    let limit = match secs(&o, &keys, 600) {
        Ok(n) => n,
        Err(out) => return out,
    };
    if BridgeClient::discover(store_dir, env.runtime_dir.as_deref()).is_some() {
        return run_command("app.sync", store_dir, env, sample, json_out);
    }
    let mut session = match headless(store_dir, env, sample, true) {
        Ok(s) => s,
        Err(t) => return Output::fail(EXIT_ERROR, format!("{}\n", t.get())),
    };
    use iuredesk_engine::session::SyncStatus;
    let start = std::time::Instant::now();
    let r = loop {
        let _ = session.poll();
        match session.sync_status() {
            SyncStatus::Off => {
                break plain(ReportStatus::Ok, "There are no accounts to sync.", "No hay cuentas que sincronizar.");
            }
            SyncStatus::Idle => break plain(ReportStatus::Ok, "Up to date.", "Al día."),
            SyncStatus::Error { text, .. } => break CommandReport::error(Text::new(text.clone(), text)),
            SyncStatus::Offline(t) => break CommandReport::error(Text::new(t.clone(), t)),
            SyncStatus::Busy(_) if start.elapsed().as_secs() >= limit => {
                break plain(
                    ReportStatus::Error,
                    "Still syncing; it will continue the next time IureDesk opens.",
                    "Sigue sincronizando; continuará la próxima vez que abras IureDesk.",
                );
            }
            SyncStatus::Busy(_) => std::thread::sleep(std::time::Duration::from_millis(250)),
        }
    };
    session.shutdown();
    report_output(r, json_out)
}

/// `enviar`: arma el correo y lo manda por la bandeja de salida (la de la ventana si está
/// abierta; si no, espera aquí a que salga).
fn run_send(words: &[String], store_dir: &Path, env: &mut Env, sample: bool, json_out: bool) -> Output {
    let keys = [
        "--para",
        "--to",
        "--cc",
        "--cco",
        "--bcc",
        "--asunto",
        "--subject",
        "--cuenta",
        "--account",
        "--adjunto",
        "--attach",
        "--tiempo",
        "--timeout",
    ];
    let o = match Opts::parse(words, &keys) {
        Ok(o) => o,
        Err(e) => return usage(e),
    };
    if let Some(k) = o.unknown(&keys) {
        return usage(format!("{}: {k}", pick("Unknown option", "Opción desconocida")));
    }
    let limit = match secs(&o, &["--tiempo", "--timeout"], 120) {
        Ok(n) => n,
        Err(out) => return out,
    };
    let body = match body(&o.rest, env) {
        Ok(b) => b,
        Err(out) => return out,
    };
    let get = |n: &[&str]| o.get(n).unwrap_or("").to_string();
    let req = iuredesk_engine::session::SendRequest {
        to: get(&["--para", "--to"]),
        cc: get(&["--cc"]),
        bcc: get(&["--cco", "--bcc"]),
        subject: get(&["--asunto", "--subject"]),
        body,
        attachments: o
            .flags
            .iter()
            .filter(|(k, _)| k == "--adjunto" || k == "--attach")
            .filter_map(|(_, v)| v.as_deref())
            .map(|p| absolute(env, p))
            .collect(),
        account: o.get(&["--cuenta", "--account"]).map(str::to_string),
    };
    if req.to.trim().is_empty() && req.cc.trim().is_empty() && req.bcc.trim().is_empty() {
        return usage(pick("Who is it for? (--to)", "¿Para quién es? (--para)"));
    }
    if let Some(client) = BridgeClient::discover(store_dir, env.runtime_dir.as_deref()) {
        match client.send(&serde_json::to_value(&req).unwrap_or_default()) {
            Ok(v) => {
                let text = s(&v, "text").to_string();
                let r = CommandReport {
                    status: ReportStatus::parse(s(&v, "status")),
                    text: Text::new(text.clone(), text),
                    confirm: None,
                };
                return report_output(r, json_out);
            }
            Err(iuredesk_mcp::bridge::BridgeCallError::Tool(e)) => return Output::fail(EXIT_ERROR, format!("{e}\n")),
            Err(iuredesk_mcp::bridge::BridgeCallError::Unreachable(_)) => {}
        }
    }
    let mut session = match headless(store_dir, env, sample, true) {
        Ok(s) => s,
        Err(t) => return Output::fail(EXIT_ERROR, format!("{}\n", t.get())),
    };
    let queued = session.send_request(&req);
    let r = if queued.status != ReportStatus::Ok {
        queued
    } else {
        // La ventana para deshacer corre igual: se espera a que salga (o falle).
        let start = std::time::Instant::now();
        let window = u64::from(session.prefs.send_undo_secs.min(30));
        loop {
            let _ = session.poll();
            match session.outbox_pending() {
                None => {
                    break plain(
                        ReportStatus::Ok,
                        format!("Sent to {}.", req.to.trim()),
                        format!("Enviado a {}.", req.to.trim()),
                    );
                }
                Some(Err(why)) => break CommandReport::error(why),
                Some(Ok(_)) if start.elapsed().as_secs() >= limit.saturating_add(window) => {
                    break plain(
                        ReportStatus::Error,
                        "It hasn't gone out yet; it stays in the outbox and will go out when IureDesk opens.",
                        "Aún no sale; queda en la bandeja de salida y saldrá al abrir IureDesk.",
                    );
                }
                Some(Ok(_)) => std::thread::sleep(std::time::Duration::from_millis(250)),
            }
        }
    };
    session.shutdown();
    report_output(r, json_out)
}

fn op_output(r: Result<Value, ToolError>, json_out: bool, human: impl FnOnce(&Value) -> String) -> Output {
    match r {
        Ok(v) if json_out => Output::ok(format!("{}\n", serde_json::to_string_pretty(&v).unwrap_or_default())),
        Ok(v) => Output::ok(human(&v)),
        Err(ToolError::Params(m) | ToolError::Failed(m)) if json_out => {
            Output { code: EXIT_ERROR, out: format!("{}\n", json!({"error": m})), err: String::new() }
        }
        Err(ToolError::Params(m) | ToolError::Failed(m)) => Output::fail(EXIT_ERROR, format!("{m}\n")),
    }
}

/// El buzón de ejemplo se crea la primera vez (como `iuredesk --sample`).
fn ensure_sample(store_dir: &Path, env: &Env) -> Result<(), Output> {
    let sample = store_dir.file_name().is_some_and(|n| n == "sample");
    if sample
        && !store_dir.join("meta.redb").is_file()
        && BridgeClient::discover(store_dir, env.runtime_dir.as_deref()).is_none()
        && let Err(e) = iuredesk_store::sample::open_sample(store_dir)
    {
        return Err(Output::fail(EXIT_ERROR, format!("{e}\n")));
    }
    Ok(())
}

fn mcp_for(store_dir: &Path, env: &Env) -> DeskMcp {
    let sample = store_dir.file_name().is_some_and(|n| n == "sample");
    // Los mensajes de las herramientas, en el idioma de la CLI.
    let ctx = iuredesk_mcp::ToolContext {
        now: Utc::now(),
        spanish: iuredesk_engine::lang::spanish(),
        zone: iuredesk_mcp::tools::system_zone(),
    };
    let mut mcp = DeskMcp::new(store_dir).with_key(store_key(store_dir, env, sample)).with_context(ctx);
    if let Some(rt) = &env.runtime_dir {
        mcp = mcp.with_runtime_dir(rt);
    }
    mcp
}

/// `importar <ruta…> [--cuenta nombre]`: como Archivo → Importar (reanudable).
fn run_import(words: &[String], store_dir: &Path, env: &Env, json_out: bool) -> Output {
    let keys = ["--cuenta", "--account"];
    let o = match Opts::parse(words, &keys) {
        Ok(o) => o,
        Err(e) => return usage(e),
    };
    if let Some(k) = o.unknown(&keys) {
        return usage(format!("{}: {k}", pick("Unknown option", "Opción desconocida")));
    }
    if o.rest.is_empty() {
        return usage(pick("What should I import? (a file or folder)", "¿Qué importo? (un archivo o carpeta)"));
    }
    let rutas: Vec<String> = o.rest.iter().map(|p| absolute(env, p).display().to_string()).collect();
    let mut args = json!({"rutas": rutas});
    if let Some(c) = o.get(&keys) {
        args["cuenta"] = json!(c);
    }
    if let Err(out) = ensure_sample(store_dir, env) {
        return out;
    }
    op_output(mcp_for(store_dir, env).run_op("importar", &args), json_out, |v| {
        let n = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
        let mut out = format!(
            "{}: {} {}, {} {}, {} {}, {} {}, {} {}.\n",
            pick("Imported", "Importado"),
            n("mensajes"),
            pick("messages", "mensajes"),
            n("contactos"),
            pick("contacts", "contactos"),
            n("eventos"),
            pick("events", "eventos"),
            n("tareas"),
            pick("tasks", "tareas"),
            n("notas"),
            pick("notes", "notas"),
        );
        if n("duplicados") + n("omitidos") > 0 {
            out.push_str(&format!(
                "{} {}, {} {}.\n",
                n("duplicados"),
                pick("already there", "ya estaban"),
                n("omitidos"),
                pick("skipped", "omitidos")
            ));
        }
        for a in list(v, "avisos") {
            if let Some(t) = a.as_str() {
                out.push_str(&format!("· {t}\n"));
            }
        }
        out
    })
}

/// `exportar contactos|calendario|correo <archivo> [--de nombre] [--cuenta correo] [--sobrescribir]`.
fn run_export(words: &[String], store_dir: &Path, env: &Env, json_out: bool) -> Output {
    let keys = ["--de", "--from", "--cuenta", "--account"];
    let o = match Opts::parse(words, &keys) {
        Ok(o) => o,
        Err(e) => return usage(e),
    };
    if let Some(k) = o.unknown(&["--de", "--from", "--cuenta", "--account", "--sobrescribir", "--overwrite"]) {
        return usage(format!("{}: {k}", pick("Unknown option", "Opción desconocida")));
    }
    let [what, file] = o.rest.as_slice() else {
        return usage(pick(
            "Usage: export contacts|calendar|mail <file> [--from name]",
            "Uso: exportar contactos|calendario|correo <archivo> [--de nombre]",
        ));
    };
    let que = match what.as_str() {
        "contactos" | "contacts" => "contactos",
        "calendario" | "calendar" => "calendario",
        "correo" | "mail" => "correo",
        other => return usage(format!("{}: {other}", pick("Can't export", "No sé exportar"))),
    };
    let mut args = json!({
        "que": que,
        "archivo": absolute(env, file).display().to_string(),
        "sobrescribir": o.has(&["--sobrescribir", "--overwrite"]),
    });
    if let Some(d) = o.get(&["--de", "--from"]) {
        args["de"] = json!(d);
    }
    if let Some(c) = o.get(&["--cuenta", "--account"]) {
        args["cuenta"] = json!(c);
    }
    if let Err(out) = ensure_sample(store_dir, env) {
        return out;
    }
    op_output(mcp_for(store_dir, env).run_op("exportar", &args), json_out, |v| {
        format!(
            "{} {} → {}\n",
            pick("Exported:", "Exportado:"),
            v.get("cuantos").and_then(Value::as_u64).unwrap_or(0),
            s(v, "archivo")
        )
    })
}
