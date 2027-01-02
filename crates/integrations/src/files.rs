//! IureFiles: los archivos de este equipo ligados a una persona, un cliente o un caso (S1.39).
//!
//! Con su ventana abierta, IureFiles contesta por un socket dentro de la carpeta de su índice
//! (`puente.sock`; en Windows, un puerto de `127.0.0.1`), con una clave que deja en `puente.json`:
//! un renglón de JSON de ida y otro de vuelta. El permiso lo da el usuario en IureFiles. Lo que
//! llega se trata como ajeno: acotado en tamaño, tiempo, filas y texto.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::error::{IntegrationError, Result};
use crate::suite::{Outcome, SisterApp, Suite, Text};

const MAX_KEY_FILE: u64 = 64 * 1024;
const MAX_ANSWER: u64 = 1 << 20;
const MAX_GROUPS: usize = 6;
const MAX_FILES: usize = 20;
const MAX_TEXT: usize = 300;
const CONNECT: Duration = Duration::from_secs(2);
const TIMEOUT: Duration = Duration::from_secs(10);

/// Un cliente o un caso de Iurefficient.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileCard {
    /// Caso (si no, cliente).
    pub is_case: bool,
    /// `host[:puerto]` de su instancia.
    pub instance: String,
    pub id: String,
    pub name: String,
}

/// De quién se buscan archivos.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FilesQuery {
    pub emails: Vec<String>,
    pub cards: Vec<FileCard>,
}

impl FilesQuery {
    /// `true` si no hay por quién preguntar.
    pub fn is_empty(&self) -> bool {
        self.emails.is_empty() && self.cards.is_empty()
    }
}

/// Un archivo de este equipo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalFile {
    pub path: PathBuf,
    pub name: String,
    /// Nombre de la carpeta donde está.
    pub folder: String,
    /// Última modificación (milisegundos desde 1970).
    pub modified: i64,
    pub bytes: u64,
}

/// Los archivos de un cliente, caso o contacto de IureFiles, del más nuevo al más viejo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileGroup {
    /// Su número en IureFiles.
    pub id: u64,
    pub name: String,
    /// Cuántos hay en total (`files` trae los primeros).
    pub total: u64,
    pub files: Vec<LocalFile>,
}

/// Lo que contestó IureFiles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalFiles {
    Found(Vec<FileGroup>),
    /// El usuario no ha dado permiso en IureFiles.
    Off,
    /// IureFiles no está abierto.
    Closed,
    /// Es una versión que todavía no sabe contestar esto.
    Old,
}

/// Qué mostrar en la ventana de IureFiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilesShow {
    /// Todo lo de un grupo ([`FileGroup::id`]).
    Group(u64),
    /// El ajuste del permiso.
    Permission,
}

#[derive(Deserialize)]
struct RawFile {
    ruta: PathBuf,
    nombre: String,
    #[serde(default)]
    carpeta: String,
    #[serde(default)]
    modificado: i64,
    #[serde(default)]
    bytes: u64,
}

#[derive(Deserialize)]
struct RawGroup {
    id: u64,
    nombre: String,
    #[serde(default)]
    total: u64,
    #[serde(default)]
    archivos: Vec<RawFile>,
}

#[derive(Deserialize)]
struct RawAnswer {
    #[serde(default)]
    apagado: bool,
    #[serde(default)]
    grupos: Vec<RawGroup>,
}

enum Fail {
    Closed,
    Old,
    Other(String),
}

fn clean(s: &str) -> String {
    // Los caracteres que voltean el texto disfrazan la extensión («fdp.exe»).
    let odd = |c: char| c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    s.chars().filter(|c| !odd(*c)).take(MAX_TEXT).collect()
}

impl RawGroup {
    fn clean(self) -> FileGroup {
        let files = self.archivos.into_iter().filter(|f| f.ruta.is_absolute()).take(MAX_FILES);
        let files: Vec<LocalFile> = files
            .map(|f| LocalFile {
                name: clean(&f.nombre),
                folder: clean(&f.carpeta),
                path: f.ruta,
                modified: f.modificado,
                bytes: f.bytes,
            })
            .collect();
        FileGroup { id: self.id, name: clean(&self.nombre), total: self.total.max(files.len() as u64), files }
    }
}

/// Dónde deja IureFiles la clave de su ventana abierta.
pub(crate) fn default_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("IUREFILES_DATOS") {
        return Some(PathBuf::from(d));
    }
    let base = dirs::data_local_dir()?;
    let own = if cfg!(target_os = "macos") {
        base.join("com.Iurefficient.IureFiles")
    } else if cfg!(windows) {
        base.join("Iurefficient").join("IureFiles").join("data")
    } else {
        base.join("iurefiles")
    };
    Some(own.join("indice"))
}

trait Conn: Read + Write {}
impl<T: Read + Write> Conn for T {}

fn connect(dir: &Path, at: &str) -> Option<Box<dyn Conn>> {
    #[cfg(unix)]
    {
        let _ = at;
        let s = std::os::unix::net::UnixStream::connect(dir.join("puente.sock")).ok()?;
        s.set_read_timeout(Some(TIMEOUT)).and(s.set_write_timeout(Some(TIMEOUT))).ok()?;
        Some(Box::new(s))
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        tcp(at).map(|s| Box::new(s) as Box<dyn Conn>)
    }
}

/// Nunca fuera de este equipo, diga lo que diga el archivo.
#[cfg_attr(unix, allow(dead_code))]
fn tcp(at: &str) -> Option<TcpStream> {
    let at: SocketAddr = at.parse().ok().filter(|a: &SocketAddr| a.ip().is_loopback())?;
    let s = TcpStream::connect_timeout(&at, CONNECT).ok()?;
    s.set_read_timeout(Some(TIMEOUT)).and(s.set_write_timeout(Some(TIMEOUT))).ok()?;
    Some(s)
}

fn ask<T: DeserializeOwned>(dir: &Path, op: &str, args: Value) -> std::result::Result<T, Fail> {
    let mut key = String::new();
    let file = std::fs::File::open(dir.join("puente.json")).map_err(|_| Fail::Closed)?;
    file.take(MAX_KEY_FILE).read_to_string(&mut key).map_err(|_| Fail::Closed)?;
    let key: Value = serde_json::from_str(&key).map_err(|_| Fail::Closed)?;
    let at = key.get("en").and_then(Value::as_str).unwrap_or_default();
    let mut conn = connect(dir, at).ok_or(Fail::Closed)?;
    let ask = json!({"clave": key.get("clave"), "app": "iuredesk", "herramienta": op, "args": args});
    let mut line = String::new();
    writeln!(conn, "{ask}")
        .and_then(|()| conn.flush())
        .and_then(|()| BufReader::new(conn.take(MAX_ANSWER)).read_line(&mut line))
        .map_err(|_| Fail::Closed)?;
    if line.is_empty() {
        return Err(Fail::Closed);
    }
    let bad = |e: serde_json::Error| Fail::Other(e.to_string());
    let mut v: Value = serde_json::from_str(&line).map_err(bad)?;
    if let Some(ok) = v.get_mut("bien") {
        return serde_json::from_value(ok.take()).map_err(bad);
    }
    // Lo que se pregunta está bien preguntado: si no lo entiende, es que no lo conoce.
    Err(match v.get("falla").and_then(Value::as_str) {
        Some(e) => Fail::Other(clean(e)),
        None => Fail::Old,
    })
}

impl Suite {
    /// Cambia dónde se busca la ventana abierta de IureFiles.
    pub fn with_files_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.files_dir = Some(dir.into());
        self
    }

    /// Los archivos que el usuario ligó en IureFiles a esta persona, cliente o caso.
    pub fn local_files(&self, q: &FilesQuery) -> Result<LocalFiles> {
        let Some(dir) = &self.files_dir else { return Ok(LocalFiles::Closed) };
        let cards: Vec<Value> = q
            .cards
            .iter()
            .map(|c| {
                let kind = if c.is_case { "proyecto" } else { "cliente" };
                json!({"tipo": kind, "instancia": c.instance, "id": c.id, "nombre": c.name})
            })
            .collect();
        match ask::<RawAnswer>(dir, "archivos", json!({"correos": q.emails, "fichas": cards})) {
            Ok(a) if a.apagado => Ok(LocalFiles::Off),
            Ok(a) => {
                let all = a.grupos.into_iter().take(MAX_GROUPS).map(RawGroup::clean);
                Ok(LocalFiles::Found(all.filter(|g| !g.files.is_empty()).collect()))
            }
            Err(Fail::Closed) => Ok(LocalFiles::Closed),
            Err(Fail::Old) => Ok(LocalFiles::Old),
            Err(Fail::Other(e)) => Err(IntegrationError::Protocol(e)),
        }
    }

    /// Muestra algo en la ventana de IureFiles; si está cerrada, la abre.
    pub fn show_in_iurefiles(&self, what: FilesShow) -> Result<Outcome<()>> {
        let (op, args) = match what {
            FilesShow::Group(id) => ("mostrar", json!({"id": id})),
            FilesShow::Permission => ("permiso", json!({})),
        };
        let r = self.files_dir.as_ref().map_or(Err(Fail::Closed), |d| ask::<Value>(d, op, args));
        match r {
            Ok(_) => Ok(Outcome::Ready(())),
            Err(Fail::Closed) => self.launch(SisterApp::Files),
            Err(Fail::Old) => Ok(Outcome::NotAvailable(Text::new(
                "Update IureFiles to see its files here.",
                "Actualiza IureFiles para ver aquí sus archivos.",
            ))),
            Err(Fail::Other(e)) => Err(IntegrationError::Tool(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un IureFiles de mentira que contesta `answers`, uno por conexión, y devuelve lo que le
    /// preguntaron.
    #[cfg(unix)]
    fn fake(dir: &Path, answers: Vec<String>) -> std::thread::JoinHandle<Vec<Value>> {
        let l = std::os::unix::net::UnixListener::bind(dir.join("puente.sock")).unwrap();
        std::fs::write(dir.join("puente.json"), r#"{"en":"x","clave":"abc"}"#).unwrap();
        std::thread::spawn(move || {
            let mut asked = Vec::new();
            for a in answers {
                let (s, _) = l.accept().unwrap();
                let mut line = String::new();
                BufReader::new(&s).read_line(&mut line).unwrap();
                asked.push(serde_json::from_str(&line).unwrap());
                let _ = (&s).write_all(a.as_bytes());
            }
            asked
        })
    }

    #[test]
    #[cfg(unix)]
    fn pregunta_y_desconfia_de_la_respuesta() {
        let dir = tempfile::tempdir().unwrap();
        let file = |p: &str| json!({"ruta": p, "nombre": "a\u{202e}fdp.exe\n", "carpeta": "Acme", "modificado": 5, "bytes": 9});
        let many: Vec<Value> = (0..50).map(|i| file(&format!("/d/{i}.pdf"))).collect();
        let good = json!({"bien": {"grupos": [
            {"id": 7, "tipo": "cliente", "nombre": "Acme", "total": 90, "archivos": many},
            {"id": 8, "tipo": "cliente", "nombre": "Nadie", "total": 1, "archivos": [file("relativa.pdf")]},
        ]}});
        let h = fake(
            dir.path(),
            vec![
                format!("{good}\n"),
                "{\"bien\":{\"apagado\":true}}\n".into(),
                "{\"mal\":\"unknown tool\"}\n".into(),
                "basura\n".into(),
                String::new(),
                "{\"bien\":{}}\n".into(),
            ],
        );
        let s = Suite::empty().with_files_dir(dir.path());
        let card = FileCard { is_case: true, instance: "uno.example".into(), id: "77".into(), name: "Caso".into() };
        let q = FilesQuery { emails: vec!["ana@acme.example".into()], cards: vec![card] };
        let LocalFiles::Found(g) = s.local_files(&q).unwrap() else { panic!("sin grupos") };
        assert_eq!((g.len(), g[0].total, g[0].files.len()), (1, 90, MAX_FILES));
        assert_eq!(g[0].files[0].name, "afdp.exe");
        assert_eq!(s.local_files(&q).unwrap(), LocalFiles::Off);
        assert_eq!(s.local_files(&q).unwrap(), LocalFiles::Old);
        assert!(s.local_files(&q).is_err());
        assert_eq!(s.local_files(&q).unwrap(), LocalFiles::Closed);
        assert!(s.show_in_iurefiles(FilesShow::Group(7)).unwrap().is_ready());
        let asked = h.join().unwrap();
        assert_eq!((&asked[0]["clave"], &asked[0]["app"]), (&json!("abc"), &json!("iuredesk")));
        assert_eq!(asked[0]["args"]["fichas"][0]["tipo"], "proyecto");
        assert_eq!((&asked[5]["herramienta"], &asked[5]["args"]["id"]), (&json!("mostrar"), &json!(7)));
    }

    #[test]
    fn cerrado_o_sin_instalar() {
        let dir = tempfile::tempdir().unwrap();
        let s = Suite::empty().with_files_dir(dir.path());
        let q = FilesQuery::default();
        assert!(q.is_empty());
        assert_eq!(s.local_files(&q).unwrap(), LocalFiles::Closed);
        assert!(matches!(s.show_in_iurefiles(FilesShow::Permission), Ok(Outcome::NotInstalled(_))));
        let s = s.with_app(SisterApp::Files, "/x/iurefiles");
        assert!(s.show_in_iurefiles(FilesShow::Permission).unwrap().is_ready(), "la abre");
        std::fs::write(dir.path().join("puente.json"), "{").unwrap();
        assert_eq!(s.local_files(&q).unwrap(), LocalFiles::Closed);
        // Un archivo alterado no puede mandarnos a otra máquina.
        assert!(tcp("192.0.2.1:80").is_none() && tcp("basura").is_none());
    }
}
