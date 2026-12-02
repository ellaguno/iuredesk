//! Lector de Mork (`.mab`): el formato de las libretas de Thunderbird hasta la versión 68.
//!
//! Mork es texto: diccionarios `< (id=valor) … >` (el de columnas lleva la marca `<(a=c)>`),
//! tablas `{ id:^ámbito … }` con filas `[ id:^ámbito (^col^átomo)(^col=literal) … ]` y grupos de
//! transacción `@$${n{@ … @$$}n}@`. Los valores escapan `)`, `\` y `$` con `\`, los bytes con
//! `$XX` y una barra al final de línea la continúa. Una fila puede reaparecer después
//! (actualización): sus celdas se suman; `[-id …]` la vacía antes.
//!
//! Para una libreta importan dos ámbitos de fila: `…:row:scope:card:all` (contactos, con las
//! mismas columnas que `abook.sqlite`: `DisplayName`, `PrimaryEmail`…) y `…:row:scope:list:all`
//! (listas, con `ListName` y `Address1…N` = id de la fila de la tarjeta).
//!
//! El archivo es hostil: tamaño acotado por quien llama, filas, celdas y valores con tope, sin
//! recursión y sin pánicos (todo con `get`).

use std::collections::HashMap;

/// Filas como mucho.
const MAX_ROWS: usize = 500_000;
/// Celdas por fila como mucho.
const MAX_CELLS: usize = 1_000;
/// Largo de un valor (bytes).
const MAX_VALUE: usize = 1024 * 1024;

/// Una fila: su ámbito (nombre ya resuelto, p. ej. `ns:addrbk:db:row:scope:card:all`; vacío si no
/// se supo), su id (hexadecimal en minúsculas) y sus celdas por nombre de columna.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MorkRow {
    pub scope: String,
    pub id: String,
    pub cells: HashMap<String, String>,
}

impl MorkRow {
    /// ¿Es una lista de correo?
    pub fn is_list(&self) -> bool {
        self.scope.contains(":list:") || (self.scope.is_empty() && self.cells.contains_key("ListName"))
    }
}

struct Parser<'a> {
    b: &'a [u8],
    at: usize,
    cols: HashMap<String, String>,
    atoms: HashMap<String, String>,
    rows: Vec<MorkRow>,
    index: HashMap<(String, String), usize>,
}

fn is_space(c: u8) -> bool {
    c.is_ascii_whitespace()
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.at).copied()
    }

    fn starts(&self, s: &[u8]) -> bool {
        self.b.get(self.at..).is_some_and(|r| r.starts_with(s))
    }

    fn bump(&mut self) {
        self.at = self.at.saturating_add(1);
    }

    /// Salta espacios y comentarios `// …`.
    fn skip_space(&mut self) {
        while let Some(c) = self.peek() {
            if is_space(c) {
                self.bump();
            } else if self.starts(b"//") {
                while let Some(c) = self.peek() {
                    if c == b'\n' || c == b'\r' {
                        break;
                    }
                    self.bump();
                }
            } else {
                break;
            }
        }
    }

    /// Avanza hasta después de `end` (o al final).
    fn skip_past(&mut self, end: &[u8]) {
        while self.at < self.b.len() && !self.starts(end) {
            self.bump();
        }
        self.at = self.at.saturating_add(end.len()).min(self.b.len());
    }

    /// Un nombre o id hasta un delimitador.
    fn token(&mut self, stops: &[u8]) -> String {
        let start = self.at;
        while let Some(c) = self.peek() {
            if is_space(c) || stops.contains(&c) || self.at.saturating_sub(start) > 4096 {
                break;
            }
            self.bump();
        }
        String::from_utf8_lossy(self.b.get(start..self.at).unwrap_or(&[])).into_owned()
    }

    /// Un valor literal hasta `)` (sin consumirlo), con sus escapes.
    fn value(&mut self) -> String {
        let mut out: Vec<u8> = Vec::new();
        while let Some(c) = self.peek() {
            match c {
                b')' => break,
                b'\\' => {
                    self.bump();
                    match self.peek() {
                        // Continuación de línea.
                        Some(b'\r') => {
                            self.bump();
                            if self.peek() == Some(b'\n') {
                                self.bump();
                            }
                        }
                        Some(b'\n') => self.bump(),
                        Some(n) => {
                            out.push(n);
                            self.bump();
                        }
                        None => break,
                    }
                }
                b'$' => {
                    let hex = self.b.get(self.at.saturating_add(1)..self.at.saturating_add(3));
                    match hex.and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                        Some(byte) => {
                            out.push(byte);
                            self.at = self.at.saturating_add(3);
                        }
                        None => {
                            out.push(b'$');
                            self.bump();
                        }
                    }
                }
                _ => {
                    out.push(c);
                    self.bump();
                }
            }
            if out.len() > MAX_VALUE {
                // Demasiado largo: se descarta el resto del valor.
                while self.peek().is_some_and(|c| c != b')') {
                    self.bump();
                }
                break;
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    /// `< … >`: celdas `(id=valor)`; con la marca `<(a=c)>`, son nombres de columna.
    fn dict(&mut self) {
        self.bump();
        let mut is_col = false;
        loop {
            self.skip_space();
            match self.peek() {
                None => return,
                Some(b'>') => {
                    self.bump();
                    return;
                }
                Some(b'<') => {
                    // Meta del diccionario: `<(a=c)>`.
                    let start = self.at;
                    self.skip_past(b">");
                    let meta = String::from_utf8_lossy(self.b.get(start..self.at).unwrap_or(&[])).replace(' ', "");
                    if meta.contains("(a=c)") {
                        is_col = true;
                    }
                }
                Some(b'(') => {
                    self.bump();
                    let key = self.token(b"=)").to_ascii_lowercase();
                    let value = if self.peek() == Some(b'=') {
                        self.bump();
                        self.value()
                    } else {
                        String::new()
                    };
                    if self.peek() == Some(b')') {
                        self.bump();
                    }
                    if !key.is_empty() {
                        if is_col {
                            self.cols.insert(key, value);
                        } else {
                            self.atoms.insert(key, value);
                        }
                    }
                }
                Some(_) => self.bump(),
            }
        }
    }

    /// `^80` → el nombre de la columna (o el texto tal cual si no es una referencia).
    fn col_name(&self, raw: &str) -> String {
        match raw.strip_prefix('^') {
            Some(id) => self.cols.get(&id.to_ascii_lowercase()).cloned().unwrap_or_default(),
            None => raw.to_string(),
        }
    }

    /// `[ id:^ámbito (celdas) … ]`.
    fn row(&mut self, default_scope: &str) {
        self.bump();
        self.skip_space();
        let cut = self.peek() == Some(b'-');
        if cut {
            self.bump();
        }
        let raw = self.token(b"()[]");
        let (id, scope) = match raw.split_once(':') {
            Some((i, s)) => (i.to_ascii_lowercase(), self.col_name(s)),
            None => (raw.to_ascii_lowercase(), default_scope.to_string()),
        };
        let mut cells: Vec<(String, String)> = Vec::new();
        loop {
            self.skip_space();
            match self.peek() {
                None => break,
                Some(b']') => {
                    self.bump();
                    break;
                }
                Some(b'(') => {
                    self.bump();
                    let col = if self.peek() == Some(b'^') {
                        self.bump();
                        let id = self.token(b"^=)");
                        self.col_name(&format!("^{id}"))
                    } else {
                        self.token(b"^=)")
                    };
                    let value = match self.peek() {
                        Some(b'^') => {
                            self.bump();
                            let a = self.token(b")").to_ascii_lowercase();
                            self.atoms.get(&a).cloned().unwrap_or_default()
                        }
                        Some(b'=') => {
                            self.bump();
                            self.value()
                        }
                        _ => String::new(),
                    };
                    if self.peek() == Some(b')') {
                        self.bump();
                    }
                    if !col.is_empty() && cells.len() < MAX_CELLS {
                        cells.push((col, value));
                    }
                }
                Some(b'[') => {
                    // Meta de fila: se salta.
                    self.skip_past(b"]");
                }
                Some(_) => self.bump(),
            }
        }
        if id.is_empty() {
            return;
        }
        let key = (scope.clone(), id.clone());
        let i = match self.index.get(&key) {
            Some(&i) => i,
            None => {
                if self.rows.len() >= MAX_ROWS {
                    return;
                }
                self.rows.push(MorkRow { scope, id, cells: HashMap::new() });
                let i = self.rows.len().saturating_sub(1);
                self.index.insert(key, i);
                i
            }
        };
        if let Some(r) = self.rows.get_mut(i) {
            if cut {
                r.cells.clear();
            }
            for (c, v) in cells {
                if r.cells.len() < MAX_CELLS || r.cells.contains_key(&c) {
                    r.cells.insert(c, v);
                }
            }
        }
    }

    /// `{ id:^ámbito {meta} [filas] … }`.
    fn table(&mut self) {
        self.bump();
        self.skip_space();
        let raw = self.token(b"{}[]");
        let scope = raw.split_once(':').map(|(_, s)| self.col_name(s)).unwrap_or_default();
        loop {
            self.skip_space();
            match self.peek() {
                None => return,
                Some(b'}') => {
                    self.bump();
                    return;
                }
                Some(b'{') => self.skip_past(b"}"),
                Some(b'[') => self.row(&scope),
                Some(b'(') => self.skip_past(b")"),
                Some(_) => self.bump(),
            }
        }
    }

    fn run(&mut self) {
        while self.at < self.b.len() {
            self.skip_space();
            match self.peek() {
                None => break,
                Some(b'<') => self.dict(),
                Some(b'{') => self.table(),
                Some(b'[') => self.row(""),
                Some(b'@') if self.starts(b"@$${") => self.skip_past(b"{@"),
                Some(b'@') if self.starts(b"@$$}") => self.skip_past(b"}@"),
                Some(_) => self.bump(),
            }
        }
    }
}

/// ¿Parece Mork? (la cabecera `<mdb:mork`).
pub fn is_mork(head: &[u8]) -> bool {
    String::from_utf8_lossy(head.get(..head.len().min(200)).unwrap_or(&[])).contains("mdb:mork")
}

/// Lee todas las filas de un archivo Mork.
pub fn parse(data: &[u8]) -> Vec<MorkRow> {
    let mut p =
        Parser { b: data, at: 0, cols: HashMap::new(), atoms: HashMap::new(), rows: Vec::new(), index: HashMap::new() };
    p.run();
    p.rows
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Libreta de prueba con la forma de las de Thunderbird: diccionario de columnas, de átomos,
    /// la tabla de tarjetas con una lista dentro (otro ámbito, mismo id que una tarjeta), escapes,
    /// continuación de línea, una fila vaciada y una actualización dentro de un grupo.
    pub(crate) const SAMPLE: &str = r#"// <!-- <mdb:mork:z v="1.4"/> -->
< <(a=c)> // (f=iso-8859-1)
  (80=ns:addrbk:db:row:scope:card:all)
  (81=ns:addrbk:db:row:scope:list:all)
  (83=FirstName)(84=LastName)(87=DisplayName)(89=PrimaryEmail)
  (90=WorkPhone)(BA=Notes)(BF=ns:addrbk:db:table:kind:pab)
  (C0=ListName)(C3=ListTotalAddresses)(C6=Address1)(C7=Address2)>

<(A0=Ana)(A1=ana@example.com)(A2=Ana P$C3$A9rez)(A3=1)>

{1:^80 {(k^BF:c)(s=9)}
  [1(^83^A0)(^84=P$C3$A9rez)(^87^A2)(^89^A1)(^BA=Primera (l\)nea\
 sigue)]
  [2(^83=Luis)(^87=Luis Gil)(^89=luis@example.com)]
  [1:^81(^C0=Equipo)(^C3=2)(^C6^A3)(^C7=2)]
  [3(^87=Viejo)]
  [-3(^87=Nuevo)]}

@$${3{@
[2:^80(^90=+52 55 1111 2222)]
@$$}3}@
"#;

    #[test]
    fn reads_thunderbird_address_book() {
        assert!(is_mork(SAMPLE.as_bytes()));
        let rows = parse(SAMPLE.as_bytes());
        let card = |id: &str| rows.iter().find(|r| r.id == id && !r.is_list()).unwrap();
        let ana = card("1");
        assert_eq!(ana.scope, "ns:addrbk:db:row:scope:card:all");
        assert_eq!(ana.cells.get("DisplayName").map(String::as_str), Some("Ana Pérez"));
        assert_eq!(ana.cells.get("LastName").map(String::as_str), Some("Pérez"));
        assert_eq!(ana.cells.get("PrimaryEmail").map(String::as_str), Some("ana@example.com"));
        assert_eq!(ana.cells.get("Notes").map(String::as_str), Some("Primera (l)nea sigue"));
        let luis = card("2");
        assert_eq!(luis.cells.get("WorkPhone").map(String::as_str), Some("+52 55 1111 2222"), "actualizada");
        assert_eq!(luis.cells.get("PrimaryEmail").map(String::as_str), Some("luis@example.com"));
        assert_eq!(card("3").cells.get("DisplayName").map(String::as_str), Some("Nuevo"));
        let list = rows.iter().find(|r| r.is_list()).unwrap();
        assert_eq!(list.id, "1");
        assert_eq!(list.cells.get("ListName").map(String::as_str), Some("Equipo"));
        assert_eq!(list.cells.get("Address1").map(String::as_str), Some("1"));
        assert_eq!(list.cells.get("Address2").map(String::as_str), Some("2"));
    }

    proptest::proptest! {
        #[test]
        fn never_panics(s in "\\PC{0,400}") {
            let _ = parse(s.as_bytes());
        }

        #[test]
        fn cut_samples_never_panic(cut in 0usize..700) {
            let b = SAMPLE.as_bytes();
            let _ = parse(b.get(..cut.min(b.len())).unwrap_or(&[]));
        }
    }
}
