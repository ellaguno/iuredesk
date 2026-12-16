# Varias instancias de Iurefficient

Pedido del dueño 2026-12-15: que IureDesk y las demás apps de la suite vean a la vez varias
instancias (p. ej. `2.ds.iurefficient.com`, `5.ds.iurefficient.com` y `7.ds.iurefficient.com`).
Tareas en [`gaps.md`](gaps.md) §F9. Análisis hecho leyendo el código (connect v0.10.1, IureDesk
0.1.0-beta.23, IureEditor 2.0, IureTranscribe, IureDav 0.9.1); sin cambios todavía.

## Lo que ya sirve

- `Account` (connect, `account.rs`) es instancia + correo; `host()` es un identificador estable.
- El llavero ya separa por cuenta: servicio `iurefficient`, usuario `host:correo:{webdav|mcp|session}`.
  Tres instancias, incluso con el mismo correo, conviven sin chocar.
- `rest::Session` tiene su propio jar y su sesión compartida entre apps es por cuenta.
- El servidor no cambia: cada instancia pone sus cookies y su TOTP.

## Lo que es singular

| Dónde | Qué | Riesgo |
|---|---|---|
| connect `account.rs` | `cuenta-activa.json` guarda **una** cuenta; la última que inicia sesión pisa a la anterior | Las apps «saltan» de instancia |
| IureDesk `store/links.rs` | `EmailLink` tiene `kind` + `id` **sin instancia** | El caso 241 de la 2.ds y el de la 7.ds se confunden |
| IureDesk `engine/session/iure.rs` | una `Backend::Live`, constantes `IURE_CALENDAR_PATH`, `IURE_TASKS_PATH`, `ACCOUNT_KEY` | Una sola agenda y lista de tareas copiadas |
| IureEditor `egui/src/iure.rs` | réplica en `base/iurefficient/<caso>/…` **sin host**; un `Worker` con una sesión | Un documento podría guardarse en la instancia equivocada |
| IureTranscribe `settings.rs` | un `iure_domain` / `iure_email` | La minuta va a la instancia configurada, no a la del evento |
| IureDav `cuenta.rs` | ya tiene varios perfiles; solo el flujo «conectar con mi cuenta» ofrece la cuenta activa | Bajo |
| Contratos entre apps (MCP, enlaces profundos) | ids de caso/documento sin instancia | Igual que `EmailLink` |

IureProject (`crates/connect`) e IureOCR usan el mismo esquema de cuenta activa: con el registro
siguen con la predeterminada; volverlos multi-instancia es trabajo aparte.

## Diseño propuesto

1. **Registro en connect** (`<config>/iurefficient/cuentas.json`): lista de cuentas (host, correo,
   alias, color, predeterminada, app que la agregó). `cuenta-activa.json` se sigue escribiendo con la
   predeterminada para las apps viejas; al primer arranque la cuenta activa pasa al registro.
2. **Referencia con instancia** en todo contrato entre apps: `{instance, kind, id}`. Sin `instance` =
   la predeterminada (compatibilidad).
3. **IureDesk**: una cuenta de correo tiene una instancia predeterminada; el panel puede consultar
   todas las conectadas y agrupa por instancia; las acciones muestran un selector de instancia que
   propone la de la cuenta de correo.
4. Migraciones que asignan lo existente (vínculos, calendario y tareas copiados, réplicas) a la
   cuenta activa actual. Son las únicas con riesgo real de mezclar datos: van con pruebas de
   regresión y sin borrar nada hasta validar.

Orden: connect → IureDav e IureTranscribe (poco riesgo, validan el registro) → IureDesk →
IureEditor.
