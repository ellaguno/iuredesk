//! S1.17: la transcripción de una reunión como nota editable.
//!
//! IureTranscribe da una línea por frase: `[HH:MM:SS] Hablante: texto` (el hablante, si lo
//! distinguió). En la nota, cada frase es un párrafo que empieza con su hora como enlace
//! (`[00:01:23](iuredesk://play?t=83)`) y, si lo hay, el hablante en negritas:
//!
//! ```text
//! [00:01:23](iuredesk://play?t=83) **Ana:** Empecemos por el contrato.
//! ```
//!
//! Así cada frase lleva su propio tiempo: corregir el texto, borrar frases o juntar párrafos no
//! desalinea las demás. Un clic en la hora reproduce la grabación desde ahí (la ruta del audio va
//! en el encabezado de la nota, ver [`audio_path`]).

use std::path::PathBuf;

/// Prefijo de los enlaces de tiempo.
pub const PLAY_LINK: &str = "iuredesk://play?t=";
/// Frases como mucho.
const MAX_SEGMENTS: usize = 50_000;
/// Largo máximo del nombre de un hablante.
const MAX_SPEAKER: usize = 40;

/// Una frase con su hora de inicio.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    /// Segundos desde el inicio de la grabación.
    pub start: u32,
    pub speaker: Option<String>,
    pub text: String,
}

/// `HH:MM:SS` (o `MM:SS`) → segundos.
fn parse_clock(s: &str) -> Option<u32> {
    let parts: Vec<&str> = s.trim().split(':').collect();
    let n = |p: &str| p.trim().parse::<u32>().ok();
    let (h, m, sec) = match parts.as_slice() {
        [h, m, s] => (n(h)?, n(m)?, n(s.split('.').next().unwrap_or(s))?),
        [m, s] => (0, n(m)?, n(s.split('.').next().unwrap_or(s))?),
        _ => return None,
    };
    if m >= 60 || sec >= 60 || h > 999 {
        return None;
    }
    h.checked_mul(3600)?.checked_add(m * 60)?.checked_add(sec)
}

/// Segundos → `HH:MM:SS`.
pub fn clock(secs: u32) -> String {
    format!("{:02}:{:02}:{:02}", secs / 3600, (secs / 60) % 60, secs % 60)
}

/// `Hablante: texto` → (hablante, texto), si el comienzo parece un nombre (corto, sin puntos ni
/// signos de frase). «Nota: …» o una hora «10:30» no se toman por hablante si no lo parecen.
fn split_speaker(line: &str) -> (Option<String>, String) {
    if let Some((who, rest)) = line.split_once(": ") {
        let w = who.trim();
        let plausible = !w.is_empty()
            && w.chars().count() <= MAX_SPEAKER
            && w.split_whitespace().count() <= 4
            && !w.chars().any(|c| matches!(c, '.' | '?' | '!' | ',' | ';' | '[' | ']' | '*' | '`' | '(' | ')'))
            && !w.chars().all(|c| c.is_ascii_digit());
        if plausible {
            return (Some(w.to_string()), rest.trim().to_string());
        }
    }
    (None, line.trim().to_string())
}

/// Lee el texto de IureTranscribe (`[HH:MM:SS] …` por línea). Una línea sin hora se suma a la
/// frase anterior (o empieza una en 0 si es la primera).
pub fn parse_timestamped(text: &str) -> Vec<Segment> {
    let mut out: Vec<Segment> = Vec::new();
    for line in text.lines().take(MAX_SEGMENTS * 2) {
        let l = line.trim();
        if l.is_empty() {
            continue;
        }
        let stamped =
            l.strip_prefix('[').and_then(|r| r.split_once(']')).and_then(|(t, rest)| Some((parse_clock(t)?, rest)));
        match stamped {
            Some((start, rest)) => {
                if out.len() >= MAX_SEGMENTS {
                    break;
                }
                let (speaker, text) = split_speaker(rest.trim());
                out.push(Segment { start, speaker, text });
            }
            None => match out.last_mut() {
                Some(s) => {
                    s.text.push(' ');
                    s.text.push_str(l);
                }
                None => out.push(Segment { start: 0, speaker: None, text: l.to_string() }),
            },
        }
    }
    out
}

/// Escapa lo que Markdown tomaría como formato al inicio o dentro del texto de una frase.
fn md_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\\' | '*' | '_' | '[' | ']' | '`' | '<' | '>' | '#') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn md_unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(n) = chars.next() {
                out.push(n);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// La nota: un párrafo por frase con su hora como enlace (ver el módulo).
pub fn to_markdown(segments: &[Segment]) -> String {
    let mut out = String::new();
    for s in segments.iter().take(MAX_SEGMENTS) {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&format!("[{}]({PLAY_LINK}{})", clock(s.start), s.start));
        if let Some(w) = &s.speaker {
            out.push_str(&format!(" **{}:**", md_escape(w)));
        }
        out.push(' ');
        out.push_str(&md_escape(&s.text));
    }
    out
}

/// Lee de vuelta las frases de una nota (las que empiezan con su enlace de tiempo; el resto del
/// texto de la nota, como el encabezado, se ignora). Lo que se editó a mano se respeta.
pub fn from_markdown(md: &str) -> Vec<Segment> {
    let mut out = Vec::new();
    for para in md.split("\n\n").take(MAX_SEGMENTS * 2) {
        let p = para.trim();
        let Some(rest) = p.strip_prefix('[') else { continue };
        let Some((clock_txt, rest)) = rest.split_once("](") else { continue };
        let Some(rest) = rest.strip_prefix(PLAY_LINK) else { continue };
        let Some((secs, rest)) = rest.split_once(')') else { continue };
        let Some(start) = secs.trim().parse::<u32>().ok().or_else(|| parse_clock(clock_txt)) else { continue };
        let rest = rest.trim_start();
        let (speaker, text) = match rest.strip_prefix("**").and_then(|r| r.split_once(":**")) {
            Some((who, t)) => (Some(md_unescape(who.trim())), t.trim()),
            None => (None, rest),
        };
        // Un salto dentro del párrafo (editado a mano) cuenta como espacio.
        let text = md_unescape(&text.split_whitespace().collect::<Vec<_>>().join(" "));
        out.push(Segment { start, speaker, text });
        if out.len() >= MAX_SEGMENTS {
            break;
        }
    }
    out
}

/// Segundos de un enlace de tiempo (`iuredesk://play?t=83`).
pub fn play_secs(link: &str) -> Option<u32> {
    link.trim().strip_prefix(PLAY_LINK).and_then(|t| t.split(['&', '#']).next()).and_then(|t| t.parse().ok())
}

/// Las frases como las da IureTranscribe (`[HH:MM:SS] Hablante: texto`, una por línea): lo que se
/// sube a Iurefficient para redactar la minuta (sin el encabezado de la nota, que lleva rutas
/// locales).
pub fn to_plain(segments: &[Segment]) -> String {
    let mut out = String::new();
    for s in segments.iter().take(MAX_SEGMENTS) {
        out.push_str(&format!("[{}] ", clock(s.start)));
        if let Some(w) = &s.speaker {
            out.push_str(w);
            out.push_str(": ");
        }
        out.push_str(s.text.trim());
        out.push('\n');
    }
    out
}

/// Participantes del encabezado de la nota (`**Participantes:** Ana, Luis`), como mucho 50.
pub fn participants(md: &str) -> Vec<String> {
    md.lines()
        .take(40)
        .find_map(|l| {
            let l = l.trim();
            l.strip_prefix("**Participantes:**").or_else(|| l.strip_prefix("**Participants:**")).map(str::to_string)
        })
        .map(|rest| {
            rest.split([',', ';'])
                .map(|p| p.trim().chars().take(MAX_SPEAKER * 3).collect::<String>())
                .filter(|p| !p.is_empty())
                .take(50)
                .collect()
        })
        .unwrap_or_default()
}

/// La ruta de la grabación que lleva el encabezado de la nota (`**Grabación:** \`/ruta.wav\``).
pub fn audio_path(md: &str) -> Option<PathBuf> {
    md.lines().take(40).find_map(|l| {
        let l = l.trim();
        let rest = l.strip_prefix("**Grabación:**").or_else(|| l.strip_prefix("**Recording:**"))?;
        let path = rest.trim().strip_prefix('`')?.strip_suffix('`')?;
        (!path.is_empty()).then(|| PathBuf::from(path))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FROM_IURETRANSCRIBE: &str = "[00:00:03] Ana: Empecemos por el contrato.\n\
[00:01:23] Luis Pérez: De acuerdo, revisé la cláusula 4.\n\
y también la 5.\n\
[01:02:07] Nota: esto no es un hablante, es texto con dos puntos al inicio? No.\n\
[00:59] Sin hablante y con *asteriscos* y [corchetes].\n";

    #[test]
    fn reads_iuretranscribe_lines() {
        let s = parse_timestamped(FROM_IURETRANSCRIBE);
        assert_eq!(s.len(), 4);
        assert_eq!((s[0].start, s[0].speaker.as_deref()), (3, Some("Ana")));
        assert_eq!(s[1].start, 83);
        assert_eq!(s[1].text, "De acuerdo, revisé la cláusula 4. y también la 5.", "la línea sin hora se suma");
        assert_eq!(s[2].start, 3727);
        assert_eq!(s[2].speaker.as_deref(), Some("Nota"), "un nombre corto pasa por hablante");
        assert_eq!((s[3].start, s[3].speaker.as_deref()), (59, None));
    }

    /// Ida y vuelta: la nota se lee igual, y editar o borrar frases no mueve los tiempos de las
    /// demás.
    #[test]
    fn round_trip_and_edits_keep_times() {
        let segs = parse_timestamped(FROM_IURETRANSCRIBE);
        let md = to_markdown(&segs);
        assert!(md.starts_with("[00:00:03](iuredesk://play?t=3) **Ana:** Empecemos"));
        assert_eq!(from_markdown(&md), segs);
        // Con encabezado (como la nota real) también.
        let note = format!("**Grabación:** `/home/ana/junta.wav`\n\n{md}\n");
        assert_eq!(from_markdown(&note), segs);
        assert_eq!(audio_path(&note), Some(PathBuf::from("/home/ana/junta.wav")));
        // Corregir una frase y borrar otra.
        let edited = md.replace("Empecemos por el contrato.", "Empecemos por el contrato de arrendamiento.");
        let edited: Vec<&str> = edited.split("\n\n").filter(|p| !p.contains("Sin hablante")).collect();
        let back = from_markdown(&edited.join("\n\n"));
        assert_eq!(back.iter().map(|s| s.start).collect::<Vec<_>>(), vec![3, 83, 3727]);
        assert!(back[0].text.ends_with("de arrendamiento."));
        assert_eq!(play_secs("iuredesk://play?t=83"), Some(83));
        assert_eq!(play_secs("https://x"), None);
        assert_eq!(clock(3727), "01:02:07");
    }

    /// Lo que se sube para la minuta: las frases sin el encabezado (rutas locales) y los
    /// participantes del encabezado.
    #[test]
    fn plain_text_and_participants_for_minutes() {
        let segs = parse_timestamped(FROM_IURETRANSCRIBE);
        let note = format!(
            "**Grabación:** `/home/ana/junta.wav`  \n**Participantes:** Ana, Luis Pérez;  , Eva\n\n{}\n",
            to_markdown(&segs)
        );
        let plain = to_plain(&from_markdown(&note));
        assert!(plain.starts_with("[00:00:03] Ana: Empecemos por el contrato.\n"));
        assert!(plain.contains("[00:00:59] Sin hablante"));
        assert!(!plain.contains("junta.wav"), "sin la ruta local");
        assert_eq!(parse_timestamped(&plain), segs, "IureTranscribe y la instancia lo leen igual");
        assert_eq!(participants(&note), vec!["Ana", "Luis Pérez", "Eva"]);
        assert!(participants("sin encabezado").is_empty());
    }

    proptest::proptest! {
        #[test]
        fn hostile_text_never_panics_and_round_trips(lines in proptest::collection::vec(("[0-9]{0,4}", "\\PC{0,60}"), 0..20)) {
            let text: String = lines.iter().map(|(t, l)| format!("[00:00:{t}] {l}\n")).collect();
            let segs = parse_timestamped(&text);
            let norm = |v: &[Segment]| -> Vec<Segment> {
                v.iter()
                    .map(|s| Segment { text: s.text.split_whitespace().collect::<Vec<_>>().join(" "), ..s.clone() })
                    .collect()
            };
            let back = from_markdown(&to_markdown(&segs));
            proptest::prop_assert_eq!(norm(&back), norm(&segs));
            let _ = from_markdown(&text);
            let _ = audio_path(&text);
        }
    }
}
