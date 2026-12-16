//! Reproduce en Rust estable las semillas (`fuzz/seeds/<objetivo>/`) y los casos que alguna vez
//! hicieron fallar a un analizador (`fuzz/regressions/<objetivo>/`), más variaciones baratas de
//! cada semilla (cortes y bytes cambiados). Corre en `cargo xtask fuzz` sin nightly ni libFuzzer.

use std::path::Path;

fn files(dir: &Path) -> Vec<Vec<u8>> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut paths: Vec<_> = rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_file()).collect();
    paths.sort();
    paths.into_iter().filter_map(|p| std::fs::read(p).ok()).collect()
}

/// Variaciones de una entrada: cada corte por la mitad y por cuartos, y bytes cambiados por
/// valores que suelen romper analizadores.
fn mutations(seed: &[u8]) -> Vec<Vec<u8>> {
    let mut out = vec![seed.to_vec()];
    let n = seed.len();
    for k in [n / 4, n / 2, (3 * n) / 4] {
        out.push(seed.get(..k).unwrap_or(&[]).to_vec());
        out.push(seed.get(k..).unwrap_or(&[]).to_vec());
    }
    let step = (n / 64).max(1);
    for (i, b) in [0u8, b'\r', b'\n', b'{', b'(', b'"', b'\\', b':', b'=', 0xFF].into_iter().enumerate() {
        let mut m = seed.to_vec();
        let mut at = i.saturating_mul(7) % n.max(1);
        while at < n {
            if let Some(x) = m.get_mut(at) {
                *x = b;
            }
            at = at.saturating_add(step.saturating_mul(5));
        }
        out.push(m);
    }
    // Repetida: anidación y longitudes grandes.
    out.push(seed.repeat(8));
    out
}

/// Generador pseudoaleatorio determinista (xorshift64*): mismas mutaciones en cada corrida.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        if n == 0 { 0 } else { (self.next() % n as u64) as usize }
    }
}

/// Bytes que suelen romper analizadores de texto de correo y calendario.
const INTERESTING: &[&[u8]] = &[
    b"\r\n",
    b"\n ",
    b"{4294967295}\r\n",
    b"{0}\r\n",
    b"((((((((",
    b"))))",
    b"\"",
    b"\\",
    b"=?UTF-8?B?",
    b"=?utf-8?q?=FF=",
    b"?=",
    b"--",
    b"boundary=\"\"",
    b"BEGIN:VEVENT\r\n",
    b"END:VCALENDAR\r\n",
    b";",
    b":",
    b"=",
    b"\xF0\x9F",
    b"\xFF\xFE",
    b"\0",
    b"<",
    b">",
    b"&#x",
    b"<!--",
    b"<script>",
    b"From ",
    b"\n>From ",
    b"RRULE:FREQ=SECONDLY;INTERVAL=0\r\n",
    b"99999999999999999999",
    b"-1",
    b"T",
    b"Z",
    b"+9999",
];

/// Una mutación aleatoria al estilo de libFuzzer: borrar, insertar, cambiar, duplicar o cruzar.
fn mutate(rng: &mut Rng, seed: &[u8], other: &[u8]) -> Vec<u8> {
    let mut m = seed.to_vec();
    for _ in 0..=rng.below(6) {
        let n = m.len();
        match rng.below(7) {
            0 if n > 0 => {
                let a = rng.below(n);
                let b = (a + 1 + rng.below(32)).min(n);
                m.drain(a..b);
            }
            1 => {
                let at = rng.below(n + 1);
                let tok = INTERESTING.get(rng.below(INTERESTING.len())).copied().unwrap_or(b"");
                m.splice(at..at, tok.iter().copied());
            }
            2 if n > 0 => {
                let at = rng.below(n);
                if let Some(x) = m.get_mut(at) {
                    *x = rng.next() as u8;
                }
            }
            3 if n > 0 => {
                let a = rng.below(n);
                let b = (a + 1 + rng.below(256)).min(n);
                let chunk: Vec<u8> = m.get(a..b).unwrap_or(&[]).to_vec();
                let at = rng.below(m.len() + 1);
                m.splice(at..at, chunk);
            }
            4 if !other.is_empty() => {
                let a = rng.below(other.len());
                let b = (a + 1 + rng.below(512)).min(other.len());
                let at = rng.below(n + 1);
                m.splice(at..at, other.get(a..b).unwrap_or(&[]).iter().copied());
            }
            5 if n > 0 => m.truncate(rng.below(n)),
            _ => {
                let at = rng.below(n + 1);
                let b = rng.next() as u8;
                m.insert(at, b);
            }
        }
        m.truncate(iuredesk_fuzz::MAX_INPUT);
    }
    m
}

/// Mutaciones aleatorias por semilla: pocas en `ci`; `IUREDESK_FUZZ_ITERS=N` para una corrida larga
/// (`IUREDESK_FUZZ_SEED` cambia la serie). Si algo falla, el caso queda en
/// `target/fuzz/failing-<objetivo>.bin` para copiarlo a `regressions/`.
#[test]
fn random_mutations_never_panic() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let iters: usize = std::env::var("IUREDESK_FUZZ_ITERS").ok().and_then(|v| v.parse().ok()).unwrap_or(300);
    let start: u64 = std::env::var("IUREDESK_FUZZ_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(0x1DE5_C0DE);
    let out = root.join("../target/fuzz");
    for (name, run) in iuredesk_fuzz::TARGETS {
        let seeds = files(&root.join("seeds").join(name));
        let mut corpus: Vec<Vec<u8>> = seeds.clone();
        corpus.extend(files(&root.join("regressions").join(name)));
        let mut rng = Rng(start ^ (name.len() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        for i in 0..iters {
            let base = corpus.get(rng.below(corpus.len())).cloned().unwrap_or_default();
            let other = corpus.get(rng.below(corpus.len())).cloned().unwrap_or_default();
            let input = mutate(&mut rng, &base, &other);
            let _ = std::fs::create_dir_all(&out);
            let _ = std::fs::write(out.join(format!("failing-{name}.bin")), &input);
            run(&input);
            // Una de cada 50 se queda como base: las mutaciones se apilan, como en libFuzzer.
            if i % 50 == 0 && corpus.len() < 200 {
                corpus.push(input);
            }
        }
        let _ = std::fs::remove_file(out.join(format!("failing-{name}.bin")));
    }
}

#[test]
fn seeds_and_regressions_never_panic() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut total = 0usize;
    for (name, run) in iuredesk_fuzz::TARGETS {
        let seeds = files(&root.join("seeds").join(name));
        assert!(!seeds.is_empty(), "el objetivo {name} no tiene semillas en fuzz/seeds/{name}/");
        for seed in &seeds {
            for input in mutations(seed) {
                run(&input);
                total += 1;
            }
        }
        for case in files(&root.join("regressions").join(name)) {
            run(&case);
            total += 1;
        }
        run(&[]);
    }
    assert!(total > 100);
}
