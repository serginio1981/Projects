# Mensajería MQTT mesa ↔ nube (v1)

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Especifica los tópicos, las cargas, las reglas de autorización y la semántica de la sombra del
dispositivo y de los comandos entre una mesa (agente IoT, crate `starkpel-agent`) y el plano de
control (puente MQTT). La nube **nunca** está en el lazo de tiempo real: todo lo que aquí viaja es
configuración, estado, telemetría y órdenes administrativas. Los valores de tiempo son
**objetivos de diseño provisionales**.

Esquemas: `mqtt-envelope`, `presence`, `shadow-desired`, `shadow-reported`, `telemetry-metrics`,
`telemetry-latency`, `device-event`, `command-request`, `command-response` (carpeta
`jsonschema/`).

## 1. Transporte

| Parámetro | Valor |
|---|---|
| Protocolo | MQTT 3.1.1 sobre TLS con autenticación mutua (certificado X.509 por dispositivo). |
| QoS | 1 en todas las publicaciones y suscripciones. |
| Identificador de cliente | Igual a `device_id` (supuesto: el *broker* admite la longitud y los caracteres de `device_id`). |
| *Keep-alive* | 30 s (provisional). |
| Tamaño máximo de una carga | 65 536 bytes (provisional; el *broker* debe admitirlo). |
| *Last Will* | Tópico `P/presence`, QoS 1, retenido, carga `offline` (sección 5). |

El diseño **no depende** de que el *broker* conserve la sesión ni encole mensajes para un cliente
desconectado: la configuración llega por un mensaje retenido y los comandos tienen vencimiento.

Secuencia en cada conexión: (1) TLS mutuo; (2) `CONNECT` con el *Last Will*; (3) `SUBSCRIBE` a
`P/state/desired` y `P/cmd/req/+`; (4) tras el `SUBACK`, publicar `P/presence` con `online`;
(5) publicar `P/state/reported` completo; (6) vaciar la cola de almacenar-y-reenviar.

## 2. Tópicos

Prefijo `P` = `starkpel/v1/{tenant}/devices/{device}`.

- `{tenant}` y `{device}` cumplen `^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$` (`common.topic_id`): no
  contienen `/`, `+`, `#` ni espacios.
- `{cmd_id}` es un UUID canónico en minúsculas.

| Tópico | Dirección | QoS | Retenido | `schema` del sobre | Contenido |
|---|---|---|---|---|---|
| `P/presence` | mesa → nube | 1 | sí | `presence/1` | `online` / `offline`; *Last Will* = `offline`. |
| `P/state/reported` | mesa → nube | 1 | sí | `shadow-reported/1` | Sombra reportada (estado completo). |
| `P/state/desired` | nube → mesa | 1 | sí | `shadow-desired/1` | Sombra deseada (estado completo). |
| `P/telemetry/metrics` | mesa → nube | 1 | no | `telemetry-metrics/1` | Salud (período por defecto 10 s). |
| `P/telemetry/latency` | mesa → nube | 1 | no | `telemetry-latency/1` | Resumen de histogramas de latencia por etapa. |
| `P/events` | mesa → nube | 1 | no | `device-event/1` | Sesión iniciada o terminada, alarmas. |
| `P/cmd/req/{cmd_id}` | nube → mesa | 1 | **no** | `command-request/1` | Comando. |
| `P/cmd/res/{cmd_id}` | mesa → nube | 1 | no | `command-response/1` | Respuesta. |

Un comando no se retiene nunca: un comando retenido se volvería a entregar en cada reconexión.

Los registros de sesión **no** viajan por MQTT: se suben por HTTPS al plano de control.

## 3. Sobre

Toda carga es un objeto JSON UTF-8 con este sobre (`mqtt-envelope`):

| Campo | Tipo | Descripción |
|---|---|---|
| `schema` | string | `<nombre>/<versión mayor>`; el valor permitido en cada tópico es el de la tabla anterior. |
| `tenant_id` | string | Debe ser igual al nivel `{tenant}` del tópico. |
| `device_id` | string | Mesa de la que procede o a la que va el mensaje; igual al nivel `{device}`. |
| `boot_id` | UUID | Identificador aleatorio del arranque actual del proceso que publica (el agente de la mesa, o el puente en los mensajes nube → mesa). |
| `seq` | entero 0..2^53−1 | Contador de mensajes construidos por ese proceso desde su arranque, común a todos los tópicos: 0, 1, 2… |
| `ts` | RFC 3339 UTC | Hora de reloj en que se construyó el mensaje. |
| `data` | objeto | Contenido; su forma la fija `schema`. |

Reglas del receptor, en orden; un mensaje que incumple cualquiera se **descarta y se cuenta**
(`telemetry-metrics.mqtt.discarded_total` en la mesa), con las dos excepciones indicadas debajo:

1. La carga es JSON estricto (UTF-8 sin BOM, sin claves duplicadas, sin `NaN`/`Infinity`) y
   valida contra `mqtt-envelope` (que incluye la validación de `data`).
2. `schema` es el esperado para el tópico. Un `schema` desconocido (por ejemplo una versión mayor
   futura, `shadow-desired/2`) se descarta: no se intenta interpretar.
3. `tenant_id` y `device_id` coinciden con el tópico (defensa en profundidad además de la ACL).
4. En comandos, `data.cmd_id` coincide con el nivel `{cmd_id}` del tópico.

Excepciones a «se descarta» (el mensaje no se aplica, pero **sí** produce una respuesta):

- **Peticiones de comando** (`cmd/req/{cmd_id}`). Si la carga es un objeto JSON cuyos miembros
  del sobre distintos de `data` son válidos, cumple las reglas 2 y 3, y `data.cmd_id` es un UUID
  igual al nivel `{cmd_id}` del tópico, pero `data` no valida contra `command-request`, la mesa
  responde `rejected`: con `unknown_command` si `data.name` no es un nombre definido en v1, y con
  `invalid_params` en cualquier otro caso (parámetros que no validan, miembros que faltan). La
  comprobación `expires_at` > `issued_at`, que el esquema no expresa, da también `invalid_params`.
  Si no se puede obtener ese `cmd_id`, no hay a quién responder: se descarta y se cuenta.
- **Estado deseado** (`state/desired`). Un `desired` que no valida no se aplica y se informa en
  `reported.desired_error` (sección 6.2, paso 2), además de contarse.

Duplicados y orden: QoS 1 entrega «al menos una vez». El par (`boot_id`, `seq`) identifica un
mensaje; un receptor debe tolerar repeticiones y desorden. Cada tipo de mensaje tiene además su
propia clave de idempotencia: `version` (sombra), `event_id` (eventos), `cmd_id` (comandos). Un
salto en `seq` no es un error (puede haber mensajes en otros tópicos o en la cola local).

Una carga vacía en un tópico retenido es la forma de MQTT de borrar el mensaje retenido: se
ignora sin contarla como error.

## 4. Reglas de ACL

La identidad MQTT es la del certificado de cliente. Todo lo no listado se deniega.

| Identidad | Puede publicar en | Puede suscribirse a |
|---|---|---|
| Mesa (`tenant` T, `device` D) | `starkpel/v1/T/devices/D/presence`, `…/state/reported`, `…/telemetry/#`, `…/events`, `…/cmd/res/+` | `starkpel/v1/T/devices/D/state/desired`, `…/cmd/req/+` |
| Puente del plano de control | `starkpel/v1/+/devices/+/state/desired`, `starkpel/v1/+/devices/+/cmd/req/+` | `starkpel/v1/+/devices/+/presence`, `…/state/reported`, `…/telemetry/#`, `…/events`, `…/cmd/res/+` |
| Cualquier otra | nada | nada |

- La fila de la mesa es la que fija el brief. La del puente es su contraparte (supuesto de este
  contrato; el producto de *broker* no está decidido).
- Una mesa no puede suscribirse con comodines fuera de su prefijo ni publicar en tópicos de otra
  mesa o de otro *tenant*.
- El identificador de cliente debe corresponder al certificado, para que una mesa no pueda
  desplazar la conexión de otra (supuesto sobre la capacidad del *broker*).
- Las pruebas de ACL de este proyecto se ejecutan contra un *broker* embebido en el arnés de
  pruebas; el comportamiento de un *broker* de producción no se ha verificado.

## 5. Presencia

`data`: `status` (`online` \| `offline`), `reason`, `connected_at`, `agent_version`.

| Situación | `status` | `reason` | Quién publica |
|---|---|---|---|
| Conexión establecida | `online` | `connected` | La mesa, tras el `SUBACK`. |
| Cierre ordenado | `offline` | `graceful_shutdown` | La mesa, antes del `DISCONNECT`. |
| Caída de la conexión | `offline` | `connection_lost` | El *broker* (*Last Will*). |

El *Last Will* se construye en el `CONNECT`: su `ts` es la hora de la conexión, no la de la caída.
La nube fecha la desconexión con su propia hora de recepción. `connected_at` y `boot_id`
identifican la conexión: un `offline` cuyo `connected_at` es anterior al del último `online`
recibido es un mensaje atrasado de una conexión anterior y no debe marcar la mesa como
desconectada.

## 6. Sombra del dispositivo

Dos documentos retenidos, **siempre completos** (nunca parciales):

- `state/desired` (nube → mesa): lo que la mesa debe tener.
- `state/reported` (mesa → nube): lo que la mesa tiene.

No hay tópico de diferencias: la nube compara `desired` con `reported`.

### 6.1 Estado deseado

| Campo | Significado |
|---|---|
| `version` | Entero creciente; la nube lo aumenta al menos en 1 en cada cambio y no reutiliza valores. |
| `sim.quality` | `low` \| `medium` \| `high`. |
| `telemetry.period_s` | Período de `telemetry/metrics` y `telemetry/latency`. |
| `cases[]` | Casos que deben estar disponibles: `case_id`, `case_version`, `manifest_sha256`. Como máximo una entrada por `case_id`. Un caso no listado se elimina de la mesa y no se puede ensayar. |
| `software` | `channel` y `target_version` (o `null`). Cambiar `target_version` **no** inicia una actualización; la inicia el comando `start_ota`. |
| `tickets[]` | Boletos de ensayo emitidos para esta mesa (sobres firmados). Es el almacén completo: un boleto que deja de estar listado se borra de la mesa. |
| `revoked_ticket_ids[]` | Boletos revocados. Un boleto revocado nunca autoriza una sesión, siga o no en `tickets`. |
| `withdrawn_cases[]` | Versiones de caso **retiradas** tras su aprobación clínica (`case_id`, `case_version`, `withdrawn_at`). La mesa no inicia sesiones sobre ellas, aunque tenga un boleto por lo demás válido, y borra su copia local. Una versión retirada nunca aparece en `cases`. |

**Punto de extensión.** El nivel superior de `desired` admite miembros desconocidos: la mesa los
ignora y lista sus nombres en `reported.desired_ignored_fields`. Los objetos anidados son
cerrados.

**Tamaño.** El mensaje `desired` completo, con su sobre, debe caber en la carga máxima de la
sección 1 (65 536 bytes). Los máximos del esquema (64 casos, 32 boletos, 1024 revocaciones, 256
retiradas) son límites **por lista** y no garantizan que el documento quepa: con todas las listas
llenas ocupa más de 100 000 bytes (unos 40 bytes por revocación, unos 110 por retirada, unos 150
por caso y más de 1000 por boleto). Mantenerlo dentro del límite es responsabilidad de la nube,
que poda así:

- quita de `tickets` los boletos cuyo `not_after` ya pasó;
- quita de `revoked_ticket_ids` un identificador cuando pasó el `not_after` de ese boleto (un
  boleto vencido no autoriza aunque deje de figurar como revocado);
- quita de `withdrawn_cases` una versión cuando ya no queda ningún boleto sin vencer emitido para
  ella en esta mesa (sin boleto no hay permiso de sesión, y la versión tampoco está en `cases`).

Si aun así no cabe, la nube no publica el documento: reduce la emisión de boletos para esa mesa.
La mesa nunca recibe un `desired` partido en varios mensajes.

### 6.2 Aplicación en la mesa

Al recibir un `desired` con versión `v`:

1. Si `v` ≤ `desired_version_applied`: se ignora (duplicado o mensaje retenido antiguo).
2. Si no valida: no se aplica nada; `reported.desired_error` = `{ version: v (o 0 si no se pudo
   leer), code: "invalid_message", message }`. El estado aplicado anterior sigue en vigor.
3. Si valida, se aplica **como un todo**:
   - `sim.quality` y `telemetry.period_s` pasan a estar en vigor. Un cambio de calidad durante
     una sesión queda en el registro de sesión como `sim_config` con causa `shadow`.
   - La lista de casos se toma como nueva lista deseada; la descarga y verificación son
     asíncronas (`cases[].sync_state`).
   - Cada sobre de `tickets` se verifica sin conexión (`specs/signed-documents.md`); los aceptados
     forman el nuevo almacén de boletos.
   - Se guardan `revoked_ticket_ids` y `withdrawn_cases`.
4. Si el runtime rechaza los ajustes: `desired_error.code` = `apply_failed` y no cambia
   `desired_version_applied`.
5. Si se aplicó: `desired_version_applied` = `v`, `desired_error` = `null`, y se publica
   `reported`.

«Aplicado» significa que los ajustes están en vigor y que las listas se tomaron; **no** que las
descargas hayan terminado.

Casos y sesiones en curso: un caso que deja de estar deseado, o que se retira, mientras hay una
sesión activa sobre él **no interrumpe esa sesión** (la retirada bloquea sesiones nuevas); su
`sync_state` pasa a `removing` y se borra al terminar la sesión.

La mesa guarda en disco el último `desired` aplicado, sus boletos y sus listas de revocación y
retirada, para funcionar **sin conexión** tras un reinicio.

### 6.3 Estado reportado

| Campo | Significado |
|---|---|
| `version` | Entero creciente; +1 (al menos) en cada publicación; se conserva entre reinicios. |
| `desired_version_applied` | Última versión deseada aplicada; 0 si ninguna. |
| `desired_ignored_fields` | Miembros de nivel superior desconocidos que se ignoraron, en orden ascendente. |
| `desired_error` | Último `desired` más nuevo que no se pudo aplicar, o `null`. |
| `sim`, `telemetry` | Valores en vigor. |
| `cases[]` | Estado de sincronización por caso: `pending`, `downloading`, `verifying`, `synced`, `failed` (con `error`), `removing`; bytes descargados y totales. |
| `tickets[]` | Resultado de la verificación de cada entrada de `desired.tickets`, en el mismo orden: `accepted` o `rejected` (con `error`), `revoked`. |
| `software` | `channel`, `version` en ejecución, `ota_state`, `ota_target_version`, `ota_error`. |
| `peripheral` | Enlace con el nodo periférico: `connected`, `stop_asserted`, versión de firmware, indicadores. |
| `runtime` | `state` (`idle`, `session_active`, `paused`, `fault`), versión, sesión en curso, caso cargado. |
| `storage` | Espacio total y libre, almacén de casos, cola de almacenar-y-reenviar, registros de sesión pendientes de subir. |

La mesa publica `reported` al conectar y cada vez que cambia algún campo, agrupando cambios para
no publicar más de una vez por segundo (provisional).

Errores de sincronización de un caso (`cases[].error`): `download_failed`, `hash_mismatch`,
`signature_invalid`, `unknown_key`, `manifest_invalid`, `unsupported_format`, `storage_full`
(definidos en `specs/case-bundle.md`, sección 6). La mesa reintenta con `sync_cases` y con el
siguiente cambio de `desired`.

## 7. Telemetría y almacenar-y-reenviar

- `telemetry/metrics`: salud del equipo, contadores del runtime, del seguimiento, del periférico,
  de la cola y de la conexión. Los campos acabados en `_total` son contadores desde el arranque
  identificado por `boot_id`.
- `telemetry/latency`: resumen por etapa sobre una ventana (`window_start`, `window_s`), con los
  objetivos de diseño y `runtime_target_met`. Las etapas son las de `specs/ws-protocol.md`,
  sección 5.3. Los valores los mide el runtime con su reloj; no incluyen sensor ni pantalla.
- Sin conexión, la mesa guarda telemetría y eventos en una cola local y los reenvía al reconectar,
  en orden de creación. `ts` es siempre la hora de creación, de modo que la nube distingue un
  mensaje atrasado.
- Si la cola se llena, se descarta **telemetría** empezando por la más antigua
  (`queue.dropped_total`). Los **eventos nunca se descartan**.

## 8. Eventos

`data` se discrimina por `event`; todos llevan `event_id` (UUID; un mensaje reentregado lleva el
mismo) y `occurred_at`.

| `event` | Campos | Cuándo |
|---|---|---|
| `session_started` | `session_id`, `case`, `ticket_id`, `operator` | Se aplicó `start_session`. |
| `session_ended` | `session_id`, `reason`, `duration_s`, `record_count`, `last_record_sha256` | Se cerró el registro de sesión. `record_count` y `last_record_sha256` permiten a la nube comprobar el registro subido. |
| `alarm` | `code`, `severity`, `state` (`raised` \| `cleared`), `message`, `session_id` | Una condición de alarma empieza o termina. |

Códigos de alarma: `latency_target_exceeded`, `tracking_loss_sustained`, `peripheral_lost`,
`stop_asserted`, `sim_unstable`, `storage_low`, `queue_overflow`, `case_verification_failed`,
`ticket_rejected`, `session_denied`, `ota_failed`, `clock_unsynchronised`, `integrity_incident`,
`self_test_failed`. Las alarmas de ocurrencia única (`ticket_rejected`, `session_denied`,
`ota_failed`, `case_verification_failed`, `self_test_failed`, `integrity_incident`) solo se
emiten con `raised`.

Los eventos identifican al operador con un `user_id` opaco. No se informa quién observa.

## 9. Comandos

Petición (`cmd/req/{cmd_id}`): `cmd_id`, `name`, `params`, `issued_at`, `expires_at`.
Respuesta (`cmd/res/{cmd_id}`): `cmd_id`, `status`, `detail` (`code`, `message`, `result`
opcional), `finished_at`.

### 9.1 Ciclo de vida

```mermaid
stateDiagram-v2
    [*] --> recibido
    recibido --> expired: ahora >= expires_at
    recibido --> rejected: nombre desconocido, parámetros inválidos, ocupado
    recibido --> accepted: se va a ejecutar
    recibido --> succeeded: ejecución inmediata
    accepted --> succeeded
    accepted --> failed
```

- Un comando recibe como máximo una respuesta `accepted` (no terminal, `finished_at` = `null`)
  seguida de **exactamente una** respuesta terminal: `rejected`, `succeeded`, `failed` o
  `expired`. `rejected` y `expired` nunca van precedidas de `accepted`.
- **Vencimiento**: la mesa no empieza a ejecutar un comando en o después de `expires_at`; responde
  `expired`. Si el reloj de la mesa no está sincronizado no puede evaluarlo: responde `rejected`
  con código `clock_unsynchronised`.
- **Idempotencia por `cmd_id`**: la mesa recuerda los `cmd_id` recientes (al menos los 256
  últimos, en disco) con sus respuestas. Una petición reentregada con un `cmd_id` conocido **no se
  vuelve a ejecutar**: se republica la última respuesta. La nube puede reemitir una petición con
  el mismo `cmd_id` antes de `expires_at` si no obtuvo respuesta terminal.
- **Nombre desconocido o parámetros inválidos**: la petición no valida contra el esquema, así que
  la mesa debe leer `cmd_id` antes de validar el resto y responder `rejected` con código
  `unknown_command` o `invalid_params` (excepción de la sección 3).
- Una actualización que reinicia el agente responde con el `boot_id` nuevo; por eso las respuestas
  se correlacionan por `cmd_id`, no por el sobre.

### 9.2 Comandos del MVP

| `name` | `params` | Comportamiento | `detail.result` al terminar bien |
|---|---|---|---|
| `ping` | `{}` | Responde `succeeded` de inmediato (sin `accepted`). | — |
| `sync_cases` | `reverify` (bool) | Reevalúa el `desired` retenido: descarga y verifica los casos que faltan, reintenta los fallidos, borra los no deseados; con `reverify`, vuelve a comprobar *hashes* y firma de los ya sincronizados. `succeeded` cuando todos los deseados están `synced`; `failed` si alguno queda `failed`. | `synced` (entero), `failed` (entero) |
| `run_self_test` | `tests[]`: `peripheral`, `storage`, `case_store`, `clock`, `runtime` | Ejecuta las comprobaciones. `failed` con código `self_test_failed` si alguna falla. | `tests`: mapa nombre → `pass` \| `fail` |
| `collect_diagnostics` | `include_logs` (bool), `max_bytes` | Construye un archivo de diagnóstico y lo sube por HTTPS. Nunca incluye registros de sesión ni datos de casos. | `archive_sha256`, `size_bytes` |
| `start_ota` | `manifest`: sobre firmado con un `ota-manifest` | Inicia la actualización (sección 10). Se rechaza con `session_active` si hay una sesión en curso. | `version` |

### 9.3 Códigos de `detail.code`

`ok`, `expired`, `unknown_command`, `invalid_params`, `busy`, `session_active`,
`clock_unsynchronised`, `signature_invalid`, `unknown_key`, `payload_invalid`,
`unsupported_format`, `wrong_target`, `wrong_component`, `downgrade_not_allowed`,
`version_too_old`, `manifest_expired`, `download_failed`, `hash_mismatch`, `storage_full`,
`self_test_failed`, `rolled_back`, `internal_error`.

Se pueden añadir códigos sin cambiar de versión: un receptor debe aceptar cualquier valor que
cumpla el patrón del esquema y tratar los desconocidos como error genérico.

## 10. Actualización de software (OTA)

Estados de `reported.software.ota_state`:

| Estado | Significado | Siguiente |
|---|---|---|
| `idle` | Sin actualización en curso. | `downloading` (al aceptar `start_ota`) |
| `downloading` | Descargando los artefactos del manifiesto. | `verifying`, `failed` |
| `verifying` | Comprobando tamaño y SHA-256 de cada artefacto. | `staged`, `failed` |
| `staged` | Verificado y entregado al instalador; espera un momento sin sesión activa. | `applying` |
| `applying` | El instalador activa la versión nueva. | `confirming`, `rolled_back` |
| `confirming` | La versión nueva está en marcha y su comprobación de salud está pendiente. | `idle` (éxito), `rolled_back` |
| `failed` | Abortada antes de aplicar; la versión anterior nunca se sustituyó. | `downloading` (nueva actualización) |
| `rolled_back` | Aplicada y revertida. | `downloading` (nueva actualización) |

Antes de `accepted`, la mesa verifica el sobre firmado y el manifiesto (`specs/signed-documents.md`,
secciones 5 y 7). El comando termina `succeeded` cuando la versión nueva queda confirmada (`idle`), y
`failed` en `failed` o `rolled_back`.

El mecanismo real de particiones A/B queda fuera: el instalador es una interfaz con una
implementación simulada.

## 11. Casos límite

| Caso | Comportamiento exigido |
|---|---|
| `schema` con versión desconocida | Descartar y contar; no interpretar. |
| `desired` retenido más antiguo que el aplicado | Ignorar (regla 1 de 6.2). |
| `desired` con miembros de nivel superior desconocidos | Aplicar lo conocido y listar el resto en `desired_ignored_fields`. |
| Mensaje duplicado (QoS 1) | Idempotente por `version`, `event_id` o `cmd_id`. |
| `tenant_id` / `device_id` no coinciden con el tópico | Descartar y contar. |
| Comando recibido tras `expires_at` | `expired`, sin ejecutar. |
| Comando con `expires_at` ≤ `issued_at` | `rejected` con `invalid_params`. |
| Comando con `name` desconocido | `rejected` con `unknown_command` (no se descarta en silencio: excepción de la sección 3). |
| Comando con `params` que no validan | `rejected` con `invalid_params`. |
| Petición de comando sin un `cmd_id` legible, o distinto del nivel del tópico | Descartar y contar; no hay respuesta. |
| `desired` que con sus listas no cabe en 65 536 bytes | La nube poda (sección 6.1) y, si no basta, no lo publica. |
| Comando reentregado tras reiniciar la mesa | Se republica la respuesta guardada; no se reejecuta. |
| Carga mayor de 65 536 bytes | El emisor no la envía; el receptor la descarta. |
| `boot_id` nuevo con `seq` 0 | Reinicio del emisor: los contadores `_total` vuelven a 0. |
| `offline` atrasado de una conexión anterior | Se ignora si su `connected_at` es anterior al del último `online`. |
| Reloj de la mesa sin sincronizar | Alarma `clock_unsynchronised`; los comandos se rechazan; los boletos no autorizan (véase `specs/signed-documents.md`). |

## Decisiones del contrato

El brief (sección 8.6) no define los puntos siguientes; se fijan aquí:

1. Valor de `schema` por tópico y descarte de valores desconocidos.
2. `boot_id` y `seq` del puente en los mensajes nube → mesa.
3. Contenido de `presence` (`reason`, `connected_at`, `agent_version`) y regla para mensajes
   `offline` atrasados.
4. La sombra deseada transporta también los **boletos de ensayo**, las revocaciones y los casos
   retirados (sección 9 del brief: retirar un caso lo quita de la sombra, revoca boletos y bloquea
   sesiones nuevas). Es el único canal nube → mesa retenido, y permite operar sin conexión.
5. Punto de extensión del nivel superior de `desired` y `desired_ignored_fields`.
6. Algoritmo de aplicación de `desired` y `desired_error`.
7. Ciclo de vida de los comandos, memoria de `cmd_id`, códigos de `detail.code` y parámetros de
   cada comando.
8. Estados de OTA y su correspondencia con el resultado de `start_ota`.
9. Fila de ACL del puente del plano de control.
10. Una sesión en curso no se interrumpe al retirar su caso (la retirada bloquea sesiones nuevas).
11. **Las peticiones de comando malformadas se responden** (`unknown_command`, `invalid_params`)
    en lugar de descartarse, siempre que se pueda leer un `cmd_id` que coincida con el tópico. Sin
    esta excepción la regla general de descarte de la sección 3 contradecía a la sección 9.1.
12. **Reglas de poda de `desired`** para que quepa en la carga máxima (sección 6.1).

## Límites / no implementado

- El alta del dispositivo (token de un solo uso, CSR, emisión del certificado) se hace por HTTPS
  contra el plano de control y no forma parte de este documento.
- No se ha verificado ningún *broker* de producción. Las pruebas usan un *broker* embebido.
- MQTT 3.1.1 no tiene propiedades de mensaje ni códigos de motivo: toda la semántica va en la
  carga.
