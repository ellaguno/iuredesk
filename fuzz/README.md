# Fuzzing de IureDesk

Los analizadores de datos externos (IMAP, iCalendar, vCard, iTIP, correo MIME, Sieve, búsqueda,
HTML y mbox) nunca deben fallar con una entrada hostil (PLAN.md §9). Este paquete los prueba con
bytes arbitrarios. Está fuera del workspace: no entra en el producto ni en la comprobación de
pureza.

## Sin instalar nada (Rust estable)

```bash
cargo xtask fuzz
```

Reproduce las semillas de `seeds/<objetivo>/`, variaciones baratas de cada una y los casos de
`regressions/<objetivo>/`. Corre también dentro de `cargo xtask ci`.

## Fuzzing de verdad (herramienta de desarrollo)

Necesita Rust nightly y `cargo-fuzz` (que compila libFuzzer, en C++); nada de eso llega al
producto.

```bash
rustup toolchain install nightly
cargo install cargo-fuzz
cd fuzz
cargo +nightly fuzz run mime --features fuzz -- -max_total_time=600 -rss_limit_mb=2048
```

Objetivos: `imap_response`, `ical`, `vcard`, `itip`, `mime`, `sieve`, `search_query`, `html`,
`mbox`. Para recorrerlos todos un rato: `cargo xtask fuzz --run 300` (segundos por objetivo).

`corpus/` y `artifacts/` los escribe libFuzzer y no se versionan. Si aparece un fallo:

1. Copia el archivo de `artifacts/<objetivo>/` a `regressions/<objetivo>/` con un nombre que diga
   qué rompía.
2. Corrige el analizador (con su prueba en el crate, como pide CLAUDE.md).
3. `cargo xtask fuzz` debe pasar.
