# starkpel-agent

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

Agente IoT de la mesa. Convierte la mesa en un **dispositivo gestionado**: presencia, sombra del
dispositivo, telemetría, comandos remotos, sincronización de casos, cola persistente de
almacenar y reenviar, subida de registros de sesión, actualización de software (OTA) con
instalador simulado, boletos de ensayo verificados sin conexión y alta del dispositivo.

El agente **nunca** está en el lazo de tiempo real ni actúa sobre una sesión: ajusta
configuración, casos y boletos, y entrega al runtime decisiones ya calculadas (por ejemplo, el
permiso de sesión). La mesa funciona sin conexión con lo que el agente dejó en disco.

Contratos que implementa (fuente de verdad): `contracts/specs/mqtt-topics.md`,
`contracts/specs/signed-documents.md`, `contracts/specs/case-bundle.md` (sección 6, vía
`starkpel-scene`) y los esquemas `mqtt-envelope`, `presence`, `shadow-desired`,
`shadow-reported`, `telemetry-metrics`, `telemetry-latency`, `device-event`,
`command-request`, `command-response`, `signed-envelope`, `rehearsal-ticket` y `ota-manifest`.
Los tipos y validadores de esos contratos vienen de `starkpel-core` (módulos `mqtt`, `crypto`,
`ids`, `time`); el paquete de caso y el almacén, de `starkpel-scene` (`load_bundle`,
`CaseStore`).

## Compilar y probar

Desde `edge/`:

```sh
cargo test -p starkpel-agent
cargo clippy -p starkpel-agent --all-targets -- -D warnings
cargo build -p starkpel-agent --release
```

Las pruebas no usan Internet ni puertos fijos: el *broker* `rumqttd`, el servidor HTTP de
prueba, el terminador TLS y el proxy TCP escuchan en `127.0.0.1` con puertos efímeros. Como
`rumqttd` no acepta el puerto 0, el arnés reserva un puerto libre, lo suelta y comprueba que el
*broker* que responde allí es el suyo (un mensaje de sondeo publicado por TCP llega a su enlace
local); si otro proceso ocupó el puerto, reintenta con otro. Claves,
certificados, paquetes de caso y manifiestos se generan al ejecutar las pruebas en directorios
temporales.

## Arquitectura interna

Lógica pura (sin red, probada con relojes y semillas inyectados) separada de la E/S:

| Módulo | Tipo | Contenido |
|---|---|---|
| `shadow` | Lógica + persistencia | Reconciliación de la sombra (`mqtt-topics.md`, 6.2): versiones viejas, repetidas y saltos; `desired_error`; campos desconocidos; aplicación «como un todo»; versión de `reported` que nunca se repite entre reinicios. |
| `commands` | Lógica + persistencia | Admisión (reloj, vencimiento, `ping`) e idempotencia por `cmd_id` con memoria en disco (≥ 256 entradas). |
| `queue` | Lógica + archivos | Cola persistente de almacenar y reenviar (`mqtt-topics.md`, 7; formato y política abajo). |
| `ota` | Lógica + persistencia | Máquina de estados OTA, admisión del manifiesto firmado, verificación de artefactos, trait `Installer` y `SimInstaller`. |
| `tickets` | Lógica | Almacén de boletos, aceptación y permiso de sesión (`signed-documents.md`, 6.1 y 6.2) con motivo tipado. |
| `clock` | Lógica + persistencia | Fiabilidad del reloj de pared (`signed-documents.md`, 6.3): nunca sincronizado, retroceso > 5 min, marca persistente. |
| `backoff` | Lógica | Retroceso exponencial con tope y fluctuación determinista (SplitMix64, semilla inyectable). |
| `casesync` | E/S | Descarga HTTP(S) con reanudación, verificación con `starkpel-scene`, alta en el almacén, borrado de casos no deseados. |
| `transfer` | E/S | Subida de registros de sesión y de diagnósticos; descarga de artefactos OTA. |
| `enroll` | E/S | Par de claves ECDSA P-256 y CSR locales (`rcgen`), intercambio con el plano de control. |
| `persist` | E/S | Escritura atómica (temporal, `fsync`, renombrado, `fsync` del directorio). |
| `agent` | E/S | Actor único dueño de todo el estado: tarea MQTT (`rumqttc`), temporizadores y trabajos en segundo plano. |
| `traits`, `config` | Integración | Traits del runtime con implementaciones simuladas; configuración y cliente HTTP. |

Un único actor (`agent`) posee el estado; la tarea de `rumqttc` solo reenvía eventos de la
conexión. Descargas, subidas, autopruebas y verificaciones corren en tareas aparte y devuelven
su resultado al actor por un canal, así que nada lento bloquea la conexión.

### Secuencia de conexión

`CONNECT` (cliente = `device_id`, *clean session*, *Last Will* retenido `offline` /
`connection_lost` en `P/presence`, QoS 1) → `SUBSCRIBE` a `P/state/desired` y `P/cmd/req/+`
(QoS 1) → tras el `SUBACK`: `online` retenido en `P/presence`, `reported` completo retenido y
vaciado de la cola en orden. Un cierre ordenado publica `offline` / `graceful_shutdown` retenido
y envía `DISCONNECT` (el *broker* descarta entonces el *Last Will*). Ante una caída se reconecta
con retroceso exponencial con tope y fluctuación; sin semilla inyectada, la semilla sale del
`boot_id` aleatorio para que una flota no reconecte al unísono.

## API pública

### Traits de integración (los implementa el runtime)

| Trait | Métodos | Simulación para pruebas |
|---|---|---|
| `ShadowApplier` | `apply(&ShadowSim, &ShadowTelemetry) -> Result<(), ApplyRejected>`: pone en vigor calidad de simulación y período de telemetría, o los rechaza en bloque (`desired_error.code = apply_failed`). | `SimRuntime` |
| `TelemetrySource` | `health() -> HealthSnapshot` (métricas, `reported.peripheral`, `reported.runtime`, disco); `latency() -> Option<TelemetryLatency>`. | `SimRuntime` |
| `CommandHandler` | `run_self_test(&[SelfTest]) -> Vec<SelfTestOutcome>`; `collect_diagnostics(include_logs, max_bytes) -> Result<Vec<u8>, String>` (nunca registros de sesión ni datos de casos). | `SimRuntime` |
| `SessionSource` | `pending() -> Vec<PendingSessionLog>`; `mark_uploaded(&SessionId)`. El agente nunca borra un registro. | `DirSessionSource` (archivos `<session_id>.jsonl` y marca `<session_id>.uploaded`) |
| `Installer` (módulo `ota`) | `installed_version`, `stage`, `activate`, `health_check`, `commit`, `rollback`. | `SimInstaller` |
| `WallClock` (de `starkpel-core`) | Reloj de pared inyectable. | `ManualWallClock` |

### Configuración (`config::AgentConfig`)

`AgentConfig::new(tenant_id, device_id, data_dir, agent_version, target, mqtt)` con valores por
defecto para lo demás. Campos principales: `mqtt: MqttConfig` (`host`, `port`, `tls:
Option<TlsFiles>` con CA y, para mTLS, certificado y clave del dispositivo, `keep_alive`,
`backoff`, `backoff_seed: Option<u64>`, `max_incoming_packet`, `inflight_window`);
`http: Option<HttpConfig>` (`base_url`, `ca_pem` —el cliente confía **solo** en estas raíces—,
`auth`: ninguna, *bearer* estático o certificado de cliente, `request_timeout`, `allow_http`
solo para desarrollo y pruebas); `queue: QueueConfig`; `clock: ClockConfig` (`rtc_backed`,
`max_rollback`); `shadow_defaults`; `trust: TrustStore` (claves públicas con sus usos
`ticket`, `bundle`, `ota`; una clave degenerada o un `key_id` repetido impiden arrancar);
`reported_min_interval`; `session_upload_interval`; `command_memory`; `ota_allow_http`.

Estado en disco bajo `data_dir`: `queue/` (segmentos de la cola), `shadow/` (último `desired`
aplicado como bytes exactos y estado), `commands/` (memoria de `cmd_id`), `clock/` (marca de
reloj), `ota/` (estado OTA y descargas), `cases/store/` y `cases/downloads/`.

### Arrancar y detener

```rust,ignore
let integrations = Integrations { applier, telemetry, commands, sessions, installer, wall_clock };
let handle = starkpel_agent::agent::start(config, integrations).await?; // dentro de Tokio
handle.emit_event(event).await?;                       // session_started, session_ended, alarmas
handle.emit_event_nowait(event)?;                      // lo mismo sin esperar (lazo de tiempo real)
let decision = handle.authorize_session(case, user).await?; // Ok(SessionPermit) o Err(SessionDenial)
let preview = handle.session_permit(case).await?;      // consulta sin usuario y sin alarma
handle.session_ended().await?;  // reconsidera borrados aplazados, OTA preparada y subidas
handle.mark_clock_synchronised().await?;
let status = handle.status();   // AgentStatus: conexión, cola, versiones, OTA, reloj, casos
handle.shutdown().await?;       // offline ordenado + DISCONNECT
handle.abort().await;           // como un fallo: sin DISCONNECT, el broker publica el Last Will
```

`start` abre el estado persistente, resuelve lo que dejó a medias una ejecución anterior
(comandos aceptados sin respuesta terminal, OTA interrumpida) y lanza el actor.
`tickets::TicketBook::authorize_session(case, user, now, clock)` es la misma verificación como
función pura, con reloj inyectado.

### Integración con el lazo de tiempo real

El actor escribe en disco con `fsync` (cola, sombra, memoria de comandos) y llama a los traits
de integración **de forma síncrona** dentro de su bucle (`health()` en cada ciclo de telemetría,
evento y fin de sesión; `apply()` al aplicar un `desired`; el `Installer` durante la OTA). Por
eso:

1. El lazo de tiempo real **no espera nunca** al agente: no hace `await` sobre ningún método
   del `AgentHandle`. Para emitir eventos usa `emit_event_nowait`, que no bloquea ni espera:
   deja el evento en un búfer de `NOWAIT_EVENT_CAPACITY` (1024) entradas y devuelve
   `AgentError::Busy` si está lleno (el evento no se tomó; el llamador decide) o
   `AgentError::Stopped` si el agente terminó. El agente encola esos eventos en el orden en que
   llegaron y antes de cualquier petición posterior del mismo llamador.
2. Las implementaciones de `TelemetrySource`, `ShadowApplier`, `CommandHandler` e `Installer`
   devuelven en poco tiempo a partir de un estado ya preparado y **nunca esperan al lazo de
   tiempo real** (por ejemplo, `health()` lee una instantánea que el runtime publica, no le
   pide una al lazo). Si lo hicieran, el lazo que espera al agente y el agente que espera al
   lazo se bloquearían mutuamente.
3. El agente corre en sus propios hilos de `tokio`, nunca en el del lazo de tiempo real.

La prueba `emit_event_nowait_does_not_wait_for_a_busy_agent` mantiene el actor bloqueado dentro
de `health()` y comprueba que `emit_event_nowait` vuelve en menos de 50 ms mientras
`emit_event` sigue esperando, y que los dos eventos llegan después en orden.

## Sombra del dispositivo

Al recibir `desired` con versión `v` (sección 6.2 del contrato): `v` ≤ aplicada ⇒ se ignora;
no valida ⇒ `desired_error` = `invalid_message` (versión 0 si no se pudo leer) y sigue lo
anterior; el runtime rechaza los ajustes ⇒ `apply_failed` sin cambiar la versión aplicada;
aplicado ⇒ ajustes en vigor, nueva lista de casos, almacén de boletos reconstruido (cada sobre
verificado sin conexión), revocaciones y retiradas guardadas, `desired_version_applied` = `v`.
Un sobre de boleto mal formado (paso 0) invalida el `desired` entero. Los miembros desconocidos
del nivel superior se ignoran y se listan en `desired_ignored_fields` (orden ascendente). Un
`desired` que no valida se informa en `desired_error` **y además** se cuenta en
`mqtt.discarded_total` (sección 6.1, excepciones).
`reported` se publica al conectar y en cada cambio, como máximo una vez por
`reported_min_interval` (1 s por defecto). Los cambios propios del agente (sombra, casos,
boletos, OTA) lo marcan al producirse; `peripheral` y `runtime`, que vienen del
`TelemetrySource`, se comparan con lo último publicado en cada ciclo de telemetría, en cada
evento y en cada fin de sesión, y una diferencia lo republica. Las cifras de `storage` se
refrescan en cada publicación pero no provocan una por sí solas (cambian con cada mensaje
encolado).

## Comandos

Validación con `starkpel-core` (`Topics::receive`): una petición mal formada con `cmd_id`
legible se responde `rejected` (`unknown_command` o `invalid_params`); sin `cmd_id` legible o
distinto del tópico, se descarta y se cuenta. Orden de admisión: duplicado (se republica la
última respuesta, sin ejecutar) → reloj no fiable (`rejected` / `clock_unsynchronised`) →
vencido (`expired`, también con `ahora` = `expires_at`) → `ping` (`succeeded` inmediato) →
comprobaciones propias del comando → `accepted` → terminal. La memoria de `cmd_id` está en
disco; un comando que quedó `accepted` al reiniciarse el agente se cierra con `failed` /
`internal_error` (salvo el `start_ota` en curso, que resuelve la máquina OTA).

## Cola de almacenar y reenviar

Telemetría, eventos y respuestas de comandos pasan **siempre** por la cola persistente, también
con conexión (una sola ruta de envío). Un registro sale de la cola solo con el `PUBACK` (QoS 1);
al reconectar se reenvía desde el más antiguo, en orden de creación (entrega «al menos una
vez»: puede haber duplicados, que el receptor resuelve por `event_id` o `cmd_id`). Cada
`PUBACK` se asocia a la publicación más antigua escrita con ese identificador de paquete (una
cola por identificador): cuando un *broker* acusa fuera de orden y `rumqttc` reutiliza un
identificador aún en vuelo, notifica la publicación retenida **antes** que el `PUBACK` de la
anterior, y un simple mapa identificador → registro daría por entregado el registro nuevo.
`presence` y `reported` no se encolan: se republican completos en cada conexión.

### Política

| Tipo de registro | ¿Se descarta con la cola llena? | Notas |
|---|---|---|
| Telemetría (`telemetry/metrics`, `telemetry/latency`) | Sí, primero la más antigua; si no queda telemetría más antigua, la nueva | Cuenta en `queue.dropped_total`; alarma `queue_overflow` (se despeja al vaciarse) |
| Eventos (`events`: sesión iniciada o terminada, alarmas) | **Nunca** | Se guardan aunque superen `max_bytes`; solo los detiene el disco lleno (error de E/S) |
| Respuestas de comandos (`cmd/res/{cmd_id}`) | **Nunca** | Igual que los eventos |
| Registros de sesión | No están en esta cola | Los conserva el `SessionSource` hasta una subida confirmada (2xx); el agente nunca los borra |

Valores por defecto (objetivos de diseño provisionales): `max_bytes` 64 MiB, segmentos de
4 MiB, `fsync` tras cada anexado y cada acuse.

### Formato en disco y recuperación

Segmentos solo-anexar `<primer id>.seg`. Cada registro: `SQ`, versión 1, tipo, id u64 LE,
longitud del tópico y de la carga (u32 LE), los 8 primeros bytes del SHA-256 de cabecera,
tópico y carga, y después tópico y carga. Los acuses se anexan a `<primer id>.ack` (id y 4
bytes de comprobación); un segmento sin registros vivos se borra (primero el `.seg`, después el
`.ack`). Al abrir, cada segmento se lee hasta el primer registro que no decodifica (cabecera
corta, magia o versión, longitud imposible o suma que no cuadra): ese registro y lo que le sigue
se ignoran y el archivo se trunca ahí, que es lo que deja un apagado a mitad de escritura. Un
acuse final roto se corta del archivo, para que los acuses siguientes queden alineados (el
registro que nombraba se reenvía). Un `.ack` sin su `.seg` (corte entre los dos borrados) se
elimina al abrir: los identificadores vuelven a empezar en 1 cuando la cola queda vacía, y ese
archivo ocultaría los registros nuevos del segmento del mismo nombre.

Cada anexado comprueba antes que el archivo mide exactamente lo que la cola escribió y corta lo
que sobre; un anexado que falla (disco lleno, por ejemplo) se recorta en el acto. Así nunca
queda un registro a medias delante de otros completos, que la recuperación descartaría con él.

## Sincronización de casos

Para cada caso deseado que falte en el almacén: descarga `manifest.json` y `manifest.sig`,
verifica los pasos 1 a 7 de `case-bundle.md` (un manifiesto sin firma válida o con otro hash
no provoca ninguna descarga de blobs), descarga los blobs, verifica el paquete completo con
`starkpel-scene` y **solo entonces** lo añade al `CaseStore`. Se informa por caso `pending`,
`downloading` (bytes), `verifying`, `synced`, `failed` (con `error` del contrato) o `removing`.
Un paquete que no verifica se borra y produce la alarma `case_verification_failed`; un fallo de
red conserva lo descargado y la pasada siguiente reanuda cada blob con `Range: bytes=N-`. Los
casos que dejan de estar deseados (o se retiran) se borran salvo el que usa una sesión activa,
que queda `removing` hasta `session_ended`. `sync_cases` reevalúa la lista (con `reverify`,
vuelve a comprobar los ya almacenados) y responde `succeeded` o `failed` con `synced` y
`failed`.

## OTA

```mermaid
stateDiagram-v2
    [*] --> idle
    idle --> downloading: start_ota aceptado (firma, manifiesto, sin sesión, sin otra OTA)
    downloading --> verifying: artefactos descargados
    downloading --> failed: error de descarga o reinicio
    verifying --> staged: tamaño y SHA-256 correctos, entregado al instalador
    verifying --> failed: hash_mismatch o reinicio
    staged --> applying: sin sesión de ensayo activa
    applying --> confirming: versión nueva activada
    applying --> rolled_back: fallo al activar o reinicio a mitad
    confirming --> idle: comprobación de salud y confirmación correctas
    confirming --> rolled_back: comprobación de salud fallida
    failed --> downloading: nueva actualización
    rolled_back --> downloading: nueva actualización
```

Antes de `accepted` se verifica el sobre firmado (clave con uso `ota`) y el manifiesto
(`https://` salvo `ota_allow_http`, nombres únicos, componente, triple, vigencia, versión
mayor salvo `allow_downgrade`, versión mínima), que no haya sesión activa (`session_active`) ni
otra actualización (`busy`). El estado y el comando se persisten en cada transición. Tras un
reinicio: en `downloading` o `verifying` termina en `failed` (la versión anterior nunca se
sustituyó); en `staged` continúa la instalación (el instalador real conserva la ranura
preparada; si la perdió, la activación falla y termina en `rolled_back`); en `applying` termina
en `rolled_back`; en `confirming` decide la comprobación de salud. `start_ota` termina
`succeeded` con `version` en `idle`, y `failed` en `failed` o `rolled_back` (alarma
`ota_failed`).

## Boletos de ensayo

El almacén son los boletos aceptados del último `desired` aplicado; se reconstruye al arrancar
verificando de nuevo los bytes guardados, sin conexión. `authorize_session(case, user, now)`
devuelve `SessionPermit` (boleto elegido, `scope_note`, usuarios autorizados, fin de vigencia)
o un `SessionDenial` tipado: `ClockUnreliable`, `CaseWithdrawn`, `NoTicketForCase` (otro caso,
otra versión u otro hash de manifiesto), `Revoked`, `NotYetValid`, `Expired`,
`UserNotAuthorized`. Entre varios boletos válidos gana el de `not_after` más tardío (a igualdad,
el `ticket_id` menor). `AgentHandle::authorize_session` es la comprobación de `start_session`:
un rechazo emite la alarma `session_denied`. `AgentHandle::session_permit(case)` es la misma
evaluación sin usuario y **sin alarma**, para que la consola pueda consultar a menudo qué casos
se pueden ensayar sin llenar la cola de eventos (que nunca se descartan).

## Alta del dispositivo

`enroll::enroll(client, http, tenant, device, token, dir)` genera en la mesa un par ECDSA P-256
y un CSR (`CN` = `device_id`, `O` = `tenant_id`, SAN URI
`urn:starkpel:tenant:{tenant}:device:{device}`), envía `POST {base}/device/enroll` con el token
de un solo uso y el CSR, y guarda certificado, CA de servidores y almacén de confianza. La clave
privada no sale de la mesa y se crea con modo 0600 desde el primer byte. Si el plano de control
rechaza, no se escribe nada. Los cuerpos JSON son una **propuesta de este crate** (ver
Decisiones).

## Decisiones

1. **Un actor dueño del estado.** Evita cerrojos entre la conexión, la sombra, la cola y las
   máquinas de estado; todo lo lento corre fuera y vuelve por canal.
2. **Todo lo saliente salvo presencia y sombra va por la cola**, también con conexión: una única
   ruta de envío y un único punto de acuse.
3. **Registros de sesión fuera de la cola MQTT.** El contrato los sube por HTTPS; los guarda el
   runtime (`SessionSource`) y el agente solo informa la subida tras un 2xx. Así «nunca se
   descartan referencias a registros de sesión» (RNF-41) se cumple sin límite de tamaño.
4. **Reloj no fiable.** Un retroceso del reloj de más de 5 minutos (provisional) bloquea
   comandos y boletos hasta `mark_clock_synchronised`; las pruebas lo verifican.
5. **Rutas HTTP del dispositivo** (`docs/09-nube.md`, sección 3, propuesta; `{base}` incluye el
   prefijo de la API, por ejemplo `/api/v1`):
   `GET {base}/device/bundles/{manifest_sha256}/manifest.json|manifest.sig|blobs/{name}.bin`,
   `PUT {base}/device/sessions/{session_id}/log`, `PUT {base}/device/diagnostics/{cmd_id}`,
   `POST {base}/device/enroll`. Toda subida lleva `X-Content-SHA256`.
6. **Cuerpos del alta (supuesto):** petición `{ enrollment_token, tenant_id, device_id,
   csr_pem }`; respuesta `{ certificate_pem, ca_pem, trust: { keys: [ { key_id,
   public_key_hex, usages } ] } }`. No hay contrato que los fije.
7. **Cliente HTTP** `reqwest` con `rustls` y raíces explícitas (`tls_built_in_root_certs(false)`,
   sin proxy del sistema): la mesa solo confía en la CA que recibe en el alta.
8. **Memoria de comandos ilegible** (archivo JSON corrupto): se registra un aviso y se empieza
   vacía para no dejar la mesa inutilizada; el archivo se escribe siempre de forma atómica, así
   que solo un fallo del disco puede corromperlo.
9. **SUBACK con rechazo** (ACL del *broker*): se registra en el log y se mantiene la conexión
   para que la telemetría y los eventos sigan saliendo.
10. **Cuándo se republica `reported`**: por cambios del agente y por cambios de `peripheral` o
    `runtime` observados (ver «Sombra del dispositivo»); no por las cifras de `storage`.
11. **Eventos sin espera con búfer acotado** (1024) y error `Busy` en vez de un canal sin
    límite: la memoria queda acotada aunque el actor se atasque, y el llamador sabe que el
    evento no se tomó.
12. **Dos consultas de boletos**: `session_permit` (sin alarma) para mostrar y
    `authorize_session` (con alarma `session_denied`) para iniciar.
13. **Duraciones configuradas absurdas** (por ejemplo `Duration::MAX` como tope de retroceso):
    se saturan (retroceso al tope configurado, plazos a un año) en vez de provocar un pánico
    del actor.

## Requisitos y casos de uso cubiertos

Casos de uso (`docs/casos-de-uso/`): UC-20 (alta: CSR y canje del token), UC-24 (sombra, casos
y boletos), UC-25 (sin conexión y reconciliación), UC-26 (telemetría de salud y latencia),
UC-27 (comandos remotos), UC-28 (actualización de software con instalador simulado). En parte:
UC-10 (el permiso de sesión que consulta el runtime al iniciar) y UC-31 (lado de la mesa: la
subida del registro de sesión; recibirlo e indexarlo es del plano de control).

Requisitos (`docs/02-requisitos-no-funcionales.md`): RNF-16 (bytes exactos firmados, vía
`starkpel-core`), RNF-17 (clave del dispositivo generada en la mesa; prueba del alta con CSR),
RNF-40 (lo necesario para ensayar queda en disco), RNF-41 (cola y política; las referencias a
registros de sesión las conserva el `SessionSource`, ver la decisión 3), RNF-42 (último
registro corrupto de la cola; paquete a medio descargar fuera del almacén), RNF-43 (retroceso
con semilla inyectada), RNF-45 (boletos con reloj inyectado, todas las causas de rechazo),
RNF-47 (OTA nunca con sesión activa; reinicio a mitad ⇒ versión anterior), RNF-50 y RNF-52
(telemetría y eventos validados contra los esquemas), RNF-54 (contadores
`mqtt.discarded_total` y `queue.dropped_total`).

## Pruebas

| Archivo | Qué prueba |
|---|---|
| `src/*` (unitarias, 56) | Retroceso (semilla, banda, tope, límites enormes sin pánico); reconciliación de sombra (vieja, repetida, salto, inválida, rechazada, campos desconocidos, persistencia); comandos (vencimiento en el límite, reloj, idempotencia, ≥ 256 recordados tras reinicio); cola (orden tras reapertura, descarte, tamaño máximo, registro final cortado o corrupto, acuse cortado, acuses posteriores a uno cortado, `.ack` huérfano con identificadores reiniciados, anexado parcial seguido de más registros, basura); asociación `PUBACK` → registro con un identificador reutilizado en el orden de eventos de `rumqttc`; **vectores del contrato** (`contracts/vectors/signed-envelope.json`: boleto aceptado y permiso para sus usuarios, cada `must_fail` ⇒ `signature_invalid`, clave sin el uso ⇒ `unknown_key`, manifiesto OTA admitido solo con clave `ota`; `ed25519-small-order-keys.json`: claves de orden pequeño y fuera de la curva rechazadas, punto base aceptado); OTA (camino feliz, firma inválida y clave desconocida, comprobaciones del manifiesto, sesión activa, OTA en curso, hash y tamaño, reinicio en `applying` y en los demás estados, salud fallida, nombres de artefacto); boletos (todas las causas de rechazo y de denegación, límites de vigencia, elección entre varios); reloj; CSR P-256. |
| `tests/mqtt.rs` | *Broker* `rumqttd` embebido: presencia `online` retenida y *Last Will* `offline` ante un corte abrupto (proxy TCP), reconexión y cierre ordenado sin *Last Will*; ida y vuelta de la sombra; comando duplicado ejecutado una vez (también tras reiniciar), vencido, inválido, desconocido y autoprueba fallida; **todas las cargas publicadas validan contra los JSON Schema** con `jsonschema`; corte del *broker*, reinicio sin conexión y reenvío en orden; **registros en vuelo con el enlace mudo** (el proxy descarta todo sin cerrar: sin `PUBACK`, siguen en la cola) entregados exactamente una vez y en orden tras el corte; `desired` inválido contado; cargas hostiles sin pánico con recuento exacto (12); `reported` republicado al cambiar `runtime` y `peripheral`, y no sin cambios; `emit_event_nowait` con el actor bloqueado en `health()` (vuelve en < 50 ms; `emit_event` espera; orden conservado); `session_permit` repetido sin alarma y `authorize_session` con una. |
| `tests/casesync.rs` | Servidor HTTP local: caso válido; blob alterado (no entra al almacén, `failed` / `hash_mismatch`); manifiesto con firma ajena o hash inesperado (sin descargar blobs); reanudación con `Range`; borrado aplazado por sesión activa; flujo completo por la sombra y `sync_cases`. |
| `tests/enroll_tls.rs` | Alta contra un plano de control de prueba (CA efímera firma el CSR; token de un solo uso; nada escrito si se rechaza; clave 0600); **conexión MQTT real con TLS mutuo** con la identidad emitida, a través de un terminador TLS que exige certificado de cliente; sin certificado, el *handshake* se rechaza. |
| `tests/uploads_ota.rs` | Subida de registros de sesión con reintentos y marca solo tras 2xx; `collect_diagnostics` (archivo subido, `archive_sha256` y `size_bytes` de lo enviado; servidor que rechaza ⇒ `failed`; `max_bytes` bajo el mínimo ⇒ `invalid_params`); `start_ota` de extremo a extremo: sesión activa, clave desconocida, artefacto alterado (`failed` / `hash_mismatch` y alarma), camino feliz (`succeeded`, versión nueva en `reported`), misma versión otra vez (`downgrade_not_allowed`); **sesión iniciada después de `accepted`**: la actualización queda `staged` (ni los ciclos de telemetría la instalan) hasta `session_ended`, y entonces `succeeded`. |

## Cifras

Medido en este contenedor (`nproc` = 4, CPU «Intel(R) Xeon(R) Processor», `rustc 1.97.0`,
perfil de pruebas del workspace), con `cargo test -p starkpel-agent` ya compilado, en dos
ejecuciones seguidas: 78 pruebas en verde (56 unitarias, 6 `casesync`, 2 `enroll_tls`, 10
`mqtt`, 4 `uploads_ota`); tiempos por binario 0,11–0,13 s (unitarias), 0,24 s (`casesync`),
0,38 s (`enroll_tls`), 1,31–1,32 s (`mqtt`) y 0,85 s (`uploads_ota`); la orden completa tardó
3,3 s. Son tiempos de las pruebas, no del rendimiento del agente.

Estabilidad, medido en este contenedor: 15 rondas con seis binarios ejecutándose a la vez (dos
instancias de `mqtt`, más las unitarias, `casesync`, `enroll_tls` y `uploads_ota`): 90 de 90
ejecuciones en verde; además, 12 ejecuciones seguidas de `mqtt` y 15 de `uploads_ota`, todas en
verde. Una primera versión de la prueba OTA con sesión tras `accepted` falló 5 de 12 veces: su
servidor retenía la respuesta bloqueando un hilo del *runtime* de la prueba, lo que retrasó las
demás tareas hasta que la descarga agotó su plazo (`operation timed out`); el arnés retiene
ahora la respuesta de forma asíncrona (`Hold`). Antes de que el arnés comprobara la identidad
del *broker* y el observador se suscribiera en cada conexión, en 6 ejecuciones completas de la
suite una prueba de `mqtt` falló una vez esperando la suscripción del observador; no se
reprodujo después y la causa exacta no quedó aislada.

Mutaciones manuales, medido en este contenedor (cada una aplicada sola al código, ejecutando la
prueba indicada y restaurando el archivo): acusar un registro al escribirlo en vez de con el
`PUBACK`, instalar la OTA con sesión activa, no observar `peripheral`/`runtime`, no contar un
`desired` inválido, asociar el `PUBACK` al registro más reciente del identificador, no cortar
un anexado parcial, conservar un `.ack` huérfano y emitir `session_denied` en `session_permit`:
las 8 hacen fallar alguna prueba.

Todos los valores por defecto de configuración (tamaños de la cola, retroceso 1 s a 60 s con
fluctuación 0,5, intervalo de `reported` de 1 s, subida de sesiones cada 30 s, tolerancia de
retroceso del reloj de 5 min, tiempo de espera HTTP de 60 s) son **objetivos de diseño
provisionales**.

## Límites / no implementado

- **Token de dispositivo para HTTPS** (`docs/08-iot-dispositivo-y-flota.md`, sección 2.3: aserción
  firmada con la clave del dispositivo y `POST /api/v1/device/token`): **no implementado**. El
  cliente HTTP admite sin credenciales, *bearer* estático o certificado de cliente; ninguna de
  las dos últimas se ha probado contra un servidor HTTPS en este entorno (las pruebas HTTP usan
  `http://` local con `allow_http`).
- **mTLS probado solo contra un terminador TLS de prueba** (tokio-rustls) delante de `rumqttd`,
  no contra un *broker* de producción ni contra el TLS propio de `rumqttd` (que con verificación
  de cliente reescribe los tópicos bajo `/tenants/{O}/`). Las ACL del *broker* no se prueban aquí.
- **Plano de control inexistente**: las rutas HTTP y los cuerpos del alta son propuestas; se
  probaron contra servidores de prueba escritos en las propias pruebas.
- **Renovación del certificado** y rotación del almacén de confianza: no implementadas (se
  repite el alta, como dice el diseño v0.1).
- **Instalador OTA simulado**: el mecanismo real de particiones A/B, el reinicio y la
  comprobación de salud real quedan fuera. La descarga de artefactos OTA no se reanuda tras un
  corte (se repite entera); la de paquetes de caso sí.
- **Sincronización del reloj** (NTP u otro servicio) fuera del agente: el runtime debe llamar a
  `mark_clock_synchronised`.
- La **subida de registros de sesión** lee el archivo entero en memoria (registros del MVP
  pequeños); no hay subida por partes ni reanudación.
- La cola guarda en memoria una copia de los registros vivos además del disco; con el límite de
  64 MiB por defecto para telemetría, más eventos y respuestas sin límite, la memoria crece con
  una desconexión muy larga. Un registro dañado **en medio** de un segmento (no un apagado)
  descarta también los registros siguientes de ese segmento.
- La **ACL del *broker*** y su comportamiento con identificadores de cliente: no verificados.
- El **reporte de `peripheral` y `runtime`** sale tal cual del `TelemetrySource`; su contenido es
  responsabilidad del runtime.
- **Diagnósticos**: el agente sube lo que construye el `CommandHandler`; el contenido real del
  archivo (sin registros de sesión ni datos de casos) es responsabilidad del runtime. La subida de
  diagnósticos es un único `PUT` sin reintentos: si falla, el comando termina `failed`.
- **Tiempo real**: el agente usa `tokio` y E/S de disco síncrona dentro de su actor (cola,
  estado) y llama a los traits de integración de forma síncrona; no debe compartir hilo con el
  lazo de tiempo real del runtime, y las reglas de «Integración con el lazo de tiempo real» son
  responsabilidad del runtime (el agente no puede imponerlas). `emit_event_nowait` no garantiza
  que el evento esté en disco al volver: un corte de corriente inmediato puede perderlo, como
  cualquier dato aún no escrito.
- Los cambios de `peripheral` y `runtime` se detectan solo al observarlos (ciclo de telemetría,
  eventos, fin de sesión): sin eventos, `reported` puede tardar hasta `telemetry.period_s` en
  reflejarlos. No hay notificación de cambio desde el runtime.
- La asociación `PUBACK` → registro con identificadores reutilizados se prueba como lógica
  unitaria con el orden de eventos de `rumqttc` 0.24 (leído en su código fuente), no contra un
  *broker* que acuse fuera de orden: `rumqttd` acusa en orden.
