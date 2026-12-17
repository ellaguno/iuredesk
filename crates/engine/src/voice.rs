//! Comandos de voz (PLAN.md §5, IureVoz: «Léeme mis correos de hoy»; «responde que sí a Ana»).
//!
//! IureVoz oye y convierte a texto; aquí se entiende **sin IA ni red**, con reglas en español e
//! inglés: lo oído se pasa a minúsculas y sin acentos para comparar, y lo que se copia al correo o
//! a la tarea sale del texto original (con sus acentos). Lo que no encaja en ninguna frase se
//! busca entre los nombres de los comandos («archivar», «modo oscuro»…): todo es un comando.
//!
//! Lo oído es dato externo: se acota (caracteres y palabras) y nada aquí falla.

use crate::command::CommandSpec;

/// Caracteres que se leen de lo oído.
const MAX_HEARD_CHARS: usize = 600;
/// Palabras que se miran.
const MAX_WORDS: usize = 80;

/// Lo que se pidió.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoiceIntent {
    /// «Léeme mis correos (de hoy)»: los no leídos, en voz alta.
    ReadMail,
    /// «¿Qué tengo hoy?»: citas y tareas del día.
    Agenda,
    /// «Responde que sí a Ana» / «responde a Ana que nos vemos el jueves»: respuesta al último
    /// correo de esa persona, lista en el redactor (no se envía sola).
    Reply { who: String, text: String },
    /// «Escríbele a Ana que…» / «nuevo correo a Ana»: correo nuevo para esa persona.
    Write { who: String, text: String },
    /// «Busca factura de Northwind».
    Search(String),
    /// «Crea una tarea llamar al notario para mañana». `due`: días desde hoy.
    Task { title: String, due: Option<i64> },
    /// Un comando de la paleta por su nombre.
    Command(&'static str),
    /// No se entendió (lo oído, tal cual).
    Unknown(String),
}

/// Minúsculas, sin acentos ni signos (para comparar).
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars().flat_map(char::to_lowercase) {
        let c = match ch {
            'á' | 'à' | 'ä' | 'â' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            c if c.is_alphanumeric() || c == '@' || c == '.' || c == '-' || c == '_' => c,
            _ => ' ',
        };
        out.push(c);
    }
    out
}

/// Palabras de lo oído: (original sin signos alrededor, comparable).
fn words(heard: &str) -> Vec<(String, String)> {
    let heard: String = heard.chars().take(MAX_HEARD_CHARS).collect();
    heard
        .split_whitespace()
        .filter_map(|w| {
            let orig = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '@');
            let key = fold(orig).trim_matches(|c: char| c == '.' || c == '-' || c == '_').to_string();
            (!key.is_empty()).then(|| (orig.to_string(), key))
        })
        .take(MAX_WORDS)
        .collect()
}

/// Cortesías y el nombre de la app, al principio o al final.
const FILLER: &[&str] =
    &["por", "favor", "porfa", "oye", "hey", "ok", "okay", "please", "iuredesk", "iure", "desk", "y", "and"];

fn trim_filler(w: &[(String, String)]) -> &[(String, String)] {
    let mut a = 0;
    let mut b = w.len();
    while a < b && w.get(a).is_some_and(|(_, k)| FILLER.contains(&k.as_str())) {
        a += 1;
    }
    while b > a && w.get(b.saturating_sub(1)).is_some_and(|(_, k)| FILLER.contains(&k.as_str())) {
        b -= 1;
    }
    w.get(a..b).unwrap_or_default()
}

fn keys(w: &[(String, String)]) -> Vec<&str> {
    w.iter().map(|(_, k)| k.as_str()).collect()
}

fn original(w: &[(String, String)]) -> String {
    w.iter().map(|(o, _)| o.as_str()).collect::<Vec<_>>().join(" ")
}

/// ¿Empieza con alguna de estas frases? Devuelve cuántas palabras ocupa.
fn starts(k: &[&str], phrases: &[&str]) -> Option<usize> {
    phrases.iter().find_map(|p| {
        let pw: Vec<&str> = p.split(' ').collect();
        (k.len() >= pw.len() && k.iter().zip(&pw).all(|(a, b)| a == b)).then_some(pw.len())
    })
}

fn has_any(k: &[&str], set: &[&str]) -> bool {
    k.iter().any(|w| set.contains(w))
}

/// Primera letra en mayúscula y punto final (lo que se escribe en el correo).
fn sentence(s: &str) -> String {
    let s = s.trim();
    let mut c = s.chars();
    let Some(first) = c.next() else { return String::new() };
    let mut out: String = first.to_uppercase().chain(c).collect();
    if !out.ends_with(['.', '!', '?', '…']) {
        out.push('.');
    }
    out
}

/// «sí» / «no» / «yes» como respuesta completa.
fn short_answer(k: &str) -> Option<String> {
    Some(
        match k {
            "si" => crate::lang::pick("Yes.", "Sí."),
            "no" => "No.",
            "yes" => "Yes.",
            "claro" => "Claro.",
            "ok" | "okay" | "vale" => "De acuerdo.",
            _ => return None,
        }
        .to_string(),
    )
}

/// Entiende lo oído. `commands`: los de la paleta (para «archivar», «modo oscuro»…).
pub fn parse(heard: &str, commands: &[CommandSpec]) -> VoiceIntent {
    let all = words(heard);
    let w = trim_filler(&all);
    let k = keys(w);
    if k.is_empty() {
        return VoiceIntent::Unknown(heard.trim().chars().take(MAX_HEARD_CHARS).collect());
    }

    // «Léeme mis correos», «¿qué correos tengo?», «read my mail».
    let mail_words = ["correo", "correos", "mail", "mails", "email", "emails", "mensajes", "inbox", "bandeja"];
    if has_any(&k, &mail_words)
        && (has_any(&k, &["leeme", "lee", "leer", "read", "leas"])
            || starts(&k, &["que correos", "tengo correos", "tengo correo", "any mail", "do i have"]).is_some())
    {
        return VoiceIntent::ReadMail;
    }

    // «¿Qué tengo hoy?», «mi agenda», «what's on today».
    if starts(&k, &["que tengo", "what do i have", "whats on", "what is on", "what s on"]).is_some()
        || has_any(&k, &["agenda", "calendario", "schedule", "calendar"])
            && !has_any(&k, &["abre", "abrir", "open", "ve", "ir", "go"])
        || k == ["mi", "dia"]
        || k == ["my", "day"]
    {
        return VoiceIntent::Agenda;
    }

    // «Responde que sí a Ana», «responde a Ana que…», «reply yes to Ana», «reply to Ana that…».
    if let Some(n) = starts(&k, &["responde", "respondele", "responder", "contesta", "contestale", "reply", "answer"]) {
        let rest = w.get(n..).unwrap_or_default();
        if let Some((who, text)) = who_and_text(rest) {
            return VoiceIntent::Reply { who, text };
        }
    }

    // «Escríbele a Ana que…», «manda un correo a Ana», «write to Ana», «email Ana».
    if let Some(n) = starts(
        &k,
        &[
            "escribele",
            "escribe",
            "manda un correo",
            "mandale un correo",
            "envia un correo",
            "enviale un correo",
            "nuevo correo",
            "un correo",
            "write",
            "email",
            "send an email",
            "new email",
        ],
    ) {
        let rest = w.get(n..).unwrap_or_default();
        if let Some((who, text)) = who_and_text(rest) {
            return VoiceIntent::Write { who, text };
        }
    }

    // «Busca factura de Northwind», «search for…».
    if let Some(n) = starts(&k, &["buscame", "busca", "buscar", "search for", "search", "find", "look for"]) {
        let q = original(w.get(n..).unwrap_or_default());
        if !q.trim().is_empty() {
            return VoiceIntent::Search(q);
        }
    }

    // «Crea una tarea…», «recuérdame…», «add a task…», «remind me to…».
    if let Some(n) = starts(
        &k,
        &[
            "crea una tarea",
            "crear una tarea",
            "agrega una tarea",
            "anade una tarea",
            "nueva tarea",
            "una tarea",
            "recuerdame",
            "add a task",
            "new task",
            "create a task",
            "remind me to",
            "remind me",
        ],
    ) {
        let mut rest = w.get(n..).unwrap_or_default();
        // «… para mañana», «… hoy», «… tomorrow».
        let mut due = None;
        for (tail, days) in [
            (&["para", "manana"][..], 1),
            (&["para", "hoy"][..], 0),
            (&["manana"][..], 1),
            (&["hoy"][..], 0),
            (&["tomorrow"][..], 1),
            (&["today"][..], 0),
            (&["for", "tomorrow"][..], 1),
            (&["for", "today"][..], 0),
        ] {
            let rk = keys(rest);
            if rk.len() > tail.len() && rk.ends_with(tail) {
                rest = rest.get(..rest.len().saturating_sub(tail.len())).unwrap_or_default();
                due = Some(days);
                break;
            }
        }
        // «… que llame al notario» → «llame al notario».
        if keys(rest).first().is_some_and(|f| *f == "que" || *f == "to" || *f == "de") {
            rest = rest.get(1..).unwrap_or_default();
        }
        let title = original(rest);
        if !title.trim().is_empty() {
            return VoiceIntent::Task { title: sentence(&title).trim_end_matches('.').to_string(), due };
        }
    }

    // Un comando por su nombre: «archivar», «abre el calendario», «modo oscuro».
    let verb = starts(&k, &["ejecuta", "abre", "abrir", "ve a", "ir a", "pon", "run", "open", "go to"]).unwrap_or(0);
    let rest = keys(w.get(verb..).unwrap_or_default()).join(" ");
    if let Some(id) = best_command(&rest, commands) {
        return VoiceIntent::Command(id);
    }
    VoiceIntent::Unknown(heard.trim().chars().take(MAX_HEARD_CHARS).collect())
}

/// «a Ana que sí», «que sí a Ana», «a Ana», «yes to Ana», «to Ana that…» → (persona, texto).
fn who_and_text(rest: &[(String, String)]) -> Option<(String, String)> {
    let k = keys(rest);
    let to = |w: &str| w == "a" || w == "al" || w == "to";
    // «que sí a Ana» / «sí a Ana» / «yes to Ana».
    let starts_with_text = k.first().is_some_and(|f| *f == "que" || *f == "that" || short_answer(f).is_some());
    if starts_with_text && let Some(at) = k.iter().rposition(|w| to(w)) {
        let from = usize::from(k.first().is_some_and(|f| *f == "que" || *f == "that"));
        let text_w = rest.get(from..at).unwrap_or_default();
        let who = original(rest.get(at.saturating_add(1)..).unwrap_or_default());
        let text = match keys(text_w).as_slice() {
            [one] => short_answer(one).unwrap_or_else(|| sentence(&original(text_w))),
            _ => sentence(&original(text_w)),
        };
        return (!who.trim().is_empty()).then_some((who, text));
    }
    // «a Ana que nos vemos el jueves» / «to Ana that…» / «Ana».
    let start = usize::from(k.first().is_some_and(|f| to(f)));
    let split = k.iter().skip(start).position(|w| *w == "que" || *w == "that" || *w == "diciendo" || *w == "saying");
    let (who_w, text_w) = match split {
        Some(p) => {
            let p = p.saturating_add(start);
            (rest.get(start..p).unwrap_or_default(), rest.get(p.saturating_add(1)..).unwrap_or_default())
        }
        None => (rest.get(start..).unwrap_or_default(), &[][..]),
    };
    let who = original(who_w);
    if who.trim().is_empty() {
        return None;
    }
    let text = match keys(text_w).as_slice() {
        [] => String::new(),
        [one] => short_answer(one).unwrap_or_else(|| sentence(&original(text_w))),
        _ => sentence(&original(text_w)),
    };
    Some((who, text))
}

/// El comando cuyo nombre (es o en) coincide con lo oído: igual, o el más largo contenido entero.
fn best_command(heard: &str, commands: &[CommandSpec]) -> Option<&'static str> {
    let heard = heard.trim();
    if heard.chars().count() < 3 {
        return None;
    }
    let padded = format!(" {heard} ");
    let mut best: Option<(usize, &'static str)> = None;
    for c in commands {
        for label in [c.es, c.en] {
            let l = fold(label).split_whitespace().collect::<Vec<_>>().join(" ");
            if l.chars().count() < 4 {
                continue;
            }
            let score = if l == heard {
                usize::MAX
            } else if padded.contains(&format!(" {l} ")) {
                l.len()
            } else {
                continue;
            };
            if best.is_none_or(|(s, _)| score > s) {
                best = Some((score, c.id));
            }
        }
    }
    best.map(|(_, id)| id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::COMMANDS;

    fn p(s: &str) -> VoiceIntent {
        crate::lang::set_lang(crate::lang::Lang::Es);
        parse(s, COMMANDS)
    }

    #[test]
    fn reads_mail_and_agenda() {
        assert_eq!(p("Léeme mis correos de hoy"), VoiceIntent::ReadMail);
        assert_eq!(p("oye, ¿qué correos tengo?"), VoiceIntent::ReadMail);
        assert_eq!(p("Read my email please"), VoiceIntent::ReadMail);
        assert_eq!(p("¿Qué tengo hoy?"), VoiceIntent::Agenda);
        assert_eq!(p("mi agenda"), VoiceIntent::Agenda);
        assert_eq!(p("What do I have today"), VoiceIntent::Agenda);
    }

    #[test]
    fn replies_to_a_person() {
        assert_eq!(p("Responde que sí a Ana"), VoiceIntent::Reply { who: "Ana".into(), text: "Sí.".into() });
        assert_eq!(
            p("contesta que no a Pablo García"),
            VoiceIntent::Reply { who: "Pablo García".into(), text: "No.".into() }
        );
        assert_eq!(
            p("Responde a Ana que nos vemos el jueves a las diez"),
            VoiceIntent::Reply { who: "Ana".into(), text: "Nos vemos el jueves a las diez.".into() }
        );
        assert_eq!(p("reply yes to Grace"), VoiceIntent::Reply { who: "Grace".into(), text: "Yes.".into() });
        assert_eq!(p("respóndele a Carmen"), VoiceIntent::Reply { who: "Carmen".into(), text: String::new() });
    }

    #[test]
    fn writes_searches_and_tasks() {
        assert_eq!(
            p("Escríbele a Laura que ya firmé el contrato"),
            VoiceIntent::Write { who: "Laura".into(), text: "Ya firmé el contrato.".into() }
        );
        assert_eq!(p("manda un correo a Diego"), VoiceIntent::Write { who: "Diego".into(), text: String::new() });
        assert_eq!(p("Busca factura de Northwind"), VoiceIntent::Search("factura de Northwind".into()));
        assert_eq!(
            p("Crea una tarea llamar al notario para mañana"),
            VoiceIntent::Task { title: "Llamar al notario".into(), due: Some(1) }
        );
        assert_eq!(
            p("recuérdame que revise el contrato"),
            VoiceIntent::Task { title: "Revise el contrato".into(), due: None }
        );
        assert_eq!(
            p("add a task send the invoice today"),
            VoiceIntent::Task { title: "Send the invoice".into(), due: Some(0) }
        );
    }

    #[test]
    fn falls_back_to_a_command_by_name() {
        assert_eq!(p("Archivar"), VoiceIntent::Command("mail.archive"));
        assert_eq!(p("ejecuta sincronizar ahora"), VoiceIntent::Command("app.sync"));
        assert!(matches!(p("hmm"), VoiceIntent::Unknown(_)));
        assert!(matches!(p(""), VoiceIntent::Unknown(_)));
        assert!(matches!(p("   ¿¡!?  "), VoiceIntent::Unknown(_)));
    }

    #[test]
    fn hostile_input_is_bounded() {
        let long = "responde que sí a ".repeat(10_000);
        let _ = p(&long);
        let weird = "\u{0}\u{202e}ñ\u{1F600}".repeat(5_000);
        let _ = p(&weird);
        assert_eq!(fold("ÁÉÍÓÚÜÑ ¿Qué?"), "aeiouun  que ");
    }

    proptest::proptest! {
        #[test]
        fn parse_never_panics(s in ".{0,400}") {
            let _ = parse(&s, COMMANDS);
        }
    }
}
