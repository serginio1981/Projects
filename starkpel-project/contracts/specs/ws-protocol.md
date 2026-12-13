# Protocolo WebSocket runtime ↔ visor (v1)

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Protocolo entre el runtime de borde (`starkpel-edge`, servidor) y sus clientes (el simulador web,
una consola de facilitador, arneses de prueba). Los mensajes de texto están definidos por
`jsonschema/ws-server-message.schema.json` y `jsonschema/ws-client-message.schema.json`; este
documento fija lo que un esquema no puede expresar: secuencia, relojes, semántica, tramas binarias
y la tabla de órdenes. Todos los tiempos y umbrales son **objetivos de diseño provisionales**.

Vectores asociados: `vectors/ws-binary-frames.json`.

## 1. Puntos de acceso HTTP

En el mismo puerto (por defecto el runtime escucha solo en `127.0.0.1`):

| Método y ruta | Respuesta |
|---|---|
| `GET /healthz` | `200` con cuerpo JSON `{"status":"ok"}` mientras el lazo de tiempo real está en marcha; `503` en otro caso. |
| `GET /api/v1/case/manifest` | `200`, `Content-Type: application/json`, cuerpo = **bytes exactos** de `manifest.json` del paquete cargado (su SHA-256 es `hello.case.manifest_sha256`). `404` si no hay caso cargado. |
| `GET /api/v1/case/blobs/{name}` | `200`, `Content-Type: application/octet-stream`, cuerpo = bytes exactos del blob cuya clave en `manifest.blobs` es `{name}`. `404` si no existe. `{name}` debe cumplir `^[a-z0-9][a-z0-9_.-]{0,63}$`; cualquier otro valor se responde con `404` sin tocar el sistema de archivos. |
| `GET /ws/v1` | Actualización a WebSocket. |

El visor no verifica la firma del paquete: la verifica el runtime antes de cargarlo
(`specs/case-bundle.md`) e informa el resultado en `hello.case.signature_verified`.

## 2. Tramas y sobre

- **Texto** (ambos sentidos): un objeto JSON UTF-8 por trama, con el sobre

  | Campo | Tipo | Descripción |
  |---|---|---|
  | `type` | string | Tipo de mensaje. |
  | `seq` | entero 0..2^53−1 | Contador de mensajes de texto del emisor **en esta conexión**: 0 en el primero, +1 por mensaje. |
  | `t_ns` | entero 0..2^53−1 | Instante de envío en el reloj del emisor (sección 3). |
  | `data` | objeto | Contenido, según `type`. |

- **Binario** (solo servidor → cliente): sección 8. Las tramas binarias no consumen `seq`.
- Los mensajes de texto son JSON estricto: UTF-8 sin BOM, sin claves duplicadas en ningún nivel
  y sin `NaN`/`Infinity`. Uno que no lo sea produce `error` `invalid_json`.
- El servidor **no valida la continuidad** del `seq` del cliente: lo usa solo como referencia
  (`ref_seq` en `command_result` y en `error`, `ping_seq` en `pong`). Un `seq` repetido o con
  saltos no es un error; si dos órdenes llevan el mismo `seq`, sus `command_result` llevan el
  mismo `ref_seq` y el cliente no puede distinguirlos. El `seq` del servidor no tiene huecos
  dentro de una conexión (sección 4.3); el cliente puede comprobarlo, pero no está obligado.
- El servidor no usa subprotocolos ni extensiones de WebSocket propias.
- Tamaño máximo de un mensaje de texto del cliente: 262 144 bytes. Uno mayor produce
  `error` `message_too_large` (fatal).

## 3. Relojes

| Reloj | Dónde aparece | Definición |
|---|---|---|
| Reloj del runtime | `t_ns` de los mensajes del servidor, `t_capture_ns` en `scene_state`, eventos y registro de sesión | Nanosegundos monótonos desde el arranque del runtime. Solo comparable dentro de un mismo `runtime_boot_id`. |
| Reloj del cliente | `t_ns` de los mensajes del cliente y `t_capture_ns` de sus `hand_frame` | Nanosegundos monótonos desde un origen arbitrario del cliente (por ejemplo, la carga de la página). |
| Contador de pasos (`tick`) | `scene_state.tick`, eventos, tramas binarias | Número de pasos fijos de simulación completados desde el arranque del runtime. |

Conversión de un `hand_frame` de cliente al reloj del runtime: sea `t_rx` el instante (reloj del
runtime) en que el servidor recibió el mensaje; entonces
`t_capture_runtime = max(0, t_rx − (t_ns − t_capture_ns))`, con `t_ns` y `t_capture_ns` del
mensaje. Es decir, se conserva la antigüedad de la muestra declarada por el cliente y **no** se
mide el retardo de red. Un `hand_frame` con `t_capture_ns > t_ns` se rechaza (`invalid_message`).

Límite de 2^53: 2^53 ns son unos 104 días. Un runtime no emite nunca valores iguales o mayores:
debe reiniciarse antes (véase `specs/coordinate-frames.md`, sección 6).

## 4. Secuencia de conexión

```mermaid
sequenceDiagram
    participant C as Cliente
    participant S as Runtime
    C->>S: hello (seq 0)
    S->>C: hello (seq 0)
    S-->>C: binario SURFACE_TOPOLOGY (si procede)
    S-->>C: binario PARTICLE_POSITIONS (si procede)
    loop a la tasa de cuadros
        S->>C: scene_state
    end
    S->>C: latency_report (1 Hz)
    C->>S: command / hand_frame / peripheral_state / ping
    S->>C: event / pong / error
```

1. El primer mensaje del cliente debe ser `hello`. Si llega otro tipo: `error` `hello_required`
   (fatal). Si no llega nada en 5 s: `error` `hello_timeout` (fatal).
2. Si `protocol_versions` no contiene 1: `error` `unsupported_version` (fatal).
3. El servidor responde con su `hello` (su primer mensaje, `seq` 0) y, a partir de ahí, emite
   `scene_state` a la tasa nominal `frame_rate_hz`.
4. Un segundo `hello` del cliente: `error` `duplicate_hello` (no fatal; se ignora).

### 4.1 Roles de conexión

- `controller`: puede enviar `command` y, si `hello.inputs` lo indica, `hand_frame` y
  `peripheral_state`. Hay **como máximo una** conexión `controller`.
- `observer`: solo recibe (y puede enviar `ping`).
- Si un cliente pide `controller` y el puesto está ocupado, se le concede `observer`
  (`hello.granted_role`). El puesto queda libre cuando esa conexión se cierra; no hay traspaso
  automático: el cliente que lo quiera debe reconectar.
- El rol de conexión **no** es la identidad del operador humano (`scene_state.session.operator`).
- Un mensaje `command`, `hand_frame` o `peripheral_state` de un `observer`: `error`
  `not_permitted` (no fatal).

### 4.2 Errores

`error.data.fatal` = true significa que el servidor cierra la conexión justo después.

| `code` | Causa | Fatal | Código de cierre |
|---|---|---|---|
| `invalid_json` | La trama de texto no es JSON estricto (sección 2: incluye claves duplicadas, `NaN`/`Infinity`, BOM y UTF-8 inválido). | no | — |
| `invalid_message` | El JSON no cumple el esquema (incluye tramas binarias enviadas por el cliente y `t_capture_ns > t_ns`). | no | — |
| `unknown_type` | `type` desconocido. | no | — |
| `unsupported_version` | El cliente no ofrece la versión 1. | sí | 1008 |
| `hello_required` | El primer mensaje no fue `hello`. | sí | 1008 |
| `hello_timeout` | No llegó `hello` en 5 s. | sí | 1008 |
| `duplicate_hello` | Segundo `hello`. | no | — |
| `not_permitted` | Mensaje reservado al `controller`. | no | — |
| `input_not_accepted` | `hand_frame` o `peripheral_state` cuando `hello.inputs` no lo acepta. | no | — |
| `message_too_large` | Mensaje de texto mayor que el límite. | sí | 1009 |
| `rate_limited` | Más de 16 errores no fatales en 10 s, o más de 240 `hand_frame` por segundo de forma sostenida. | sí | 1008 |
| `internal` | Error interno del servidor. | sí | 1011 |

Un mensaje que produce `error` no tiene ningún otro efecto. Las órdenes sintácticamente válidas
que no pueden aplicarse **no** producen `error`: producen un `event` `command_result` con
`status` = `rejected` (sección 7).

### 4.3 Contrapresión

El servidor nunca frena el lazo de tiempo real por un cliente lento. Para cada conexión puede
**descartar** `scene_state` y tramas `PARTICLE_POSITIONS` antiguas en favor de las más recientes
(cada `scene_state` es autocontenido). Los mensajes `event`, `error`, `pong`, `latency_report` y
las tramas `SURFACE_TOPOLOGY` no se descartan; si su cola (256 mensajes) se llena, el servidor
cierra la conexión con `error` `internal` (fatal). Por eso el cliente puede ver saltos en
`scene_state.frame`, pero nunca huecos en `seq`.

## 5. Mensajes del servidor

El contenido exacto de cada `data` está en el esquema. Aquí se indica la semántica.

### 5.1 `hello`

Lo que el cliente necesita para configurarse: versión del protocolo, `runtime_boot_id`, rol
concedido, `tick_rate_hz` (120 por defecto), `frame_rate_hz` (60 por defecto), política de
entradas (`inputs`), tipos de trama binaria que recibirá, política de sesión, resumen del caso
cargado (`case`, o `null`) y `display.view_set`.

- `case.title`, `case.case_version` y `case.manifest_sha256` son lo que la interfaz muestra para
  la confirmación explícita de la identidad del caso (`confirm_case_identity`).
- `case.has_sim_region` y `case.rest_phase_index` van juntos: con región simulable,
  `rest_phase_index` es un entero; sin ella, es `null` (el esquema lo impone).
- `inputs.aux_long_press_ms`: umbral con el que **el runtime** distingue la pulsación larga del
  pedal auxiliar (armar) de la corta (herramienta siguiente). El nodo periférico solo informa el
  nivel `aux_pressed`; véase `specs/pedal-protocol.md`, sección 9.3.
- `inputs.disarm_after_clutch_released_ms`: tiempo con el embrague suelto tras el cual una
  herramienta armada se desarma.
- `display.view_set`: descripción del conjunto de vistas que el visor debe dibujar (sección 9).
  En este mensaje `quilt` siempre está presente.

Si el caso cargado cambia mientras hay clientes conectados, el servidor cierra las conexiones
(código 1001) y los clientes reconectan: `hello` describe un único caso por conexión.

### 5.2 `scene_state`

Estado observable completo en un cuadro emitido. Grupos de campos:

| Campo | Contenido |
|---|---|
| `tick`, `frame` | Paso fijo tras el que se produjo el cuadro; contador de cuadros emitidos. |
| `mode` | `function` (reproducción 4D) o `rehearsal` (ensayo, tejido deformable). |
| `tool`, `tool_armed` | Herramienta activa y si está armada. `tool_armed` solo puede ser true con `resect` o `incise`. |
| `playback` | `playing`, `phase` (posición de fase continua), `speed`, `phase_count`. |
| `supervisor` | `state`, `reasons`, `quality`, `configured_quality`, `interaction_enabled` (sección 6). |
| `session` | Estado de la sesión, boleto, usuarios autorizados, `scope_note`, identidad confirmada, **operador actual**, planes enviados. |
| `peripheral` | Entradas efectivas: `connected`, `clutch_pressed`, `stop_asserted`, `aux_pressed`. |
| `hands` | Manos filtradas (filtro 1€ y compuerta de confianza), marco de la mesa. |
| `gestures` | Gestos activos: su evento `start` o `update` más reciente. |
| `model_transform` | Marco del caso → marco de la mesa: `p_mesa = translation + rotate(rotation, scale × p_caso)`. |
| `clip_plane` | Plano de corte en el marco del caso, o `null`. Se oculta el semiespacio `dot(p − point, normal) < 0`. |
| `measurements`, `annotations` | Todas las vigentes en la sesión. Una medida con `stale` = true no debe presentarse como actual. |
| `sim` | `active`, `particle_count`, `tet_count`, `removed_tet_count`, `topology_version`, `removed_volume_mm3`, `dt_ms`, `step_time_ms`, `substeps`, `grab_count`. |
| `warnings` | Avisos activos. Describen geometría o estado del sistema; nunca califican una maniobra. |
| `pending_risks` | Eventos de riesgo sin reconocer (`risk_id`, `kind`, `severity`, `tick`, herramienta, zona). Mientras no esté vacía, `resect` e `incise` no eliminan tejido. |
| `recording` | Toma con nombre en curso. |
| `history` | `can_undo` y alternativas A/B guardadas. |
| `input_ref` | Último cuadro de manos cuyo efecto está incluido. |

Invariantes que el esquema **sí** expresa: `hands` tiene como máximo una mano por lateralidad
(igual que `hand-frame`); `tool_armed` solo con `resect` o `incise`; la relación entre
`supervisor.state`, `supervisor.reasons` e `interaction_enabled` (sección 6); una sesión activa
tiene operador.

Invariantes que el esquema no expresa y el servidor garantiza:

- `playback.phase` < `playback.phase_count`.
- `sim.particle_count` coincide con `count` de las tramas `PARTICLE_POSITIONS` y
  `sim.topology_version` con el campo `version` de las tramas binarias válidas para ese `tick`.
- `pending_risks` está ordenada por `risk_id` creciente.
- `tick` y `frame` no disminuyen dentro de un `runtime_boot_id`.

### 5.3 `latency_report` (1 Hz)

Resumen por etapa (microsegundos enteros) sobre la última ventana. Etapas:

| `stage` | Intervalo |
|---|---|
| `capture_to_ingress` | Captura del sensor (`t_capture_ns`) → el cuadro de manos entra en el lazo. Con entrada simulada por WebSocket solo mide la antigüedad declarada por el cliente (sección 3). |
| `ingress_to_gesture` | Ingreso → fin del reconocimiento de gestos de ese cuadro. |
| `gesture_to_sim_step_end` | Fin del reconocimiento → fin del paso fijo que consumió el cuadro. |
| `sim_step_end_to_frame_emit` | Fin de ese paso → entrega del `scene_state` a la salida. |
| `ingress_to_frame_emit` | Tramo de software del runtime completo. Es el que se compara con `targets.runtime_p95_us`. |
| `capture_to_frame_emit` | Captura → entrega del cuadro. **No** incluye la pantalla. |
| `sim_step` | Duración de un paso fijo con sus subpasos. |

`targets` contiene los objetivos de diseño provisionales (10 000 µs p95 para el tramo del
runtime y 80 000 µs p95 extremo a extremo); son objetivos, no medidas. El runtime no puede medir
el tramo de pantalla: `end_to_end_p95_us` se informa solo como referencia. Una etapa sin muestras
en la ventana se omite.

### 5.4 `event`

| `kind` | Cuándo |
|---|---|
| `gesture` | Un gesto empieza, se actualiza o termina (`gesture-event`). |
| `supervisor_transition` | El supervisor cambia de estado. |
| `warning` | Se activa (`raised`) o se desactiva (`cleared`) un aviso. |
| `risk` | Se emite un evento de riesgo (`raised`) o se reconoce uno pendiente (`acknowledged`). |
| `session` | La sesión empieza o termina. |
| `operator_changed` | Elección inicial o traspaso del operador. |
| `tool_arming` | Una herramienta destructiva se arma o se desarma, con su causa. |
| `command_result` | Resultado de **cada** orden evaluada, sea cual sea su origen. |

`command_result` se envía a todas las conexiones. En la copia para la conexión que emitió la
orden por WebSocket, `ref_seq` es el `seq` del mensaje `command`; en las demás copias y para
otros orígenes es `null`.

### 5.5 `pong`

Respuesta a `ping`: devuelve `ping_seq` y `ping_t_ns` (reloj del cliente) sin cambios. El cliente
puede estimar la ida y vuelta como `t_recepción_cliente − ping_t_ns`.

## 6. Supervisor de seguridad

Estados (`common.supervisor_state`) y condiciones (`common.supervisor_reason`):

| Condición (`reason`) | Significado | Estado al que contribuye |
|---|---|---|
| `no_case_loaded` | No hay caso cargado. | `idle` |
| `no_session_permit` | No hay permiso de sesión para el caso cargado. | `idle` |
| `internal_error` | Error interno del runtime. | `fault` |
| `sim_unstable` | La simulación divergió (por ejemplo, posiciones no finitas). | `fault` |
| `integrity_incident` | El paquete cargado o el registro de sesión dejaron de ser fiables (fallo de verificación al releer, fallo de escritura del registro). | `fault` |
| `stop_asserted` | Parada activa. | `stopped` |
| `peripheral_lost` | Periférico perdido (equivale a parada activa). | `stopped` |
| `tracking_lost` | Se perdió el seguimiento de una mano que estaba actuando, o ninguna mano supera la compuerta de confianza con el embrague pisado. | `paused` |
| `user_request` | Gesto de palma abierta («alto») con el embrague pisado. | `paused` |
| `operator_handover` | Se acaba de aplicar un traspaso de operador. | `paused` |
| `latency_budget_exceeded` | Presupuesto de latencia excedido de forma sostenida. | `degraded` |

Reglas:

- Sin sesión activa el estado es `idle` (falta caso o permiso) o `ready` (caso y permiso), salvo
  `fault`. Con sesión activa, precedencia: `fault` > `stopped` > `paused` > `degraded` > `active`.
- `reasons` lista **todas** las condiciones activas, no solo la que decide el estado.
- Sin sesión activa las condiciones del periférico **siguen listándose**: con la parada activa y
  sin sesión, el estado es `idle` o `ready` y `reasons` contiene `stop_asserted`. Las condiciones
  que solo tienen sentido durante una sesión (`tracking_lost`, `user_request`,
  `operator_handover`, `latency_budget_exceeded`) no se activan sin sesión.
- Con sesión activa, `no_session_permit` puede aparecer en `reasons` (el boleto venció o se
  revocó: la sesión iniciada no se interrumpe, `specs/signed-documents.md`, sección 6.2) sin
  que el estado sea `idle`.
- Relación entre `state` y `reasons` que el esquema impone:

  | `state` | `reasons` |
  |---|---|
  | `active` | vacío |
  | `degraded` | contiene `latency_budget_exceeded` |
  | `paused` | contiene `tracking_lost`, `user_request` u `operator_handover` |
  | `stopped` | contiene `stop_asserted` o `peripheral_lost` |
  | `fault` | contiene `internal_error`, `sim_unstable` o `integrity_incident` |
  | `idle` | contiene `no_case_loaded` o `no_session_permit` |
  | `ready` | no contiene `no_case_loaded` ni `no_session_permit` |
- `user_request` y `operator_handover` son condiciones **con enclavamiento**: se desactivan en el
  primer paso en que el embrague está suelto. Así, para volver a actuar hay que soltar y volver a
  pisar el embrague.
- `stopped`: simulación, reproducción e interacción congeladas; se sueltan los agarres y se
  desarma la herramienta. Se sale cuando la parada se libera y el periférico está conectado.
- `paused`: los gestos no actúan y se sueltan los agarres; simulación y reproducción siguen.
- `fault`: congelado hasta una orden `reset` (alcance `rehearsal` o `all`) o `end_session`.
- `degraded`: como `active`, con `quality` por debajo de `configured_quality`.
- `interaction_enabled` = sesión activa ∧ periférico conectado ∧ embrague pisado ∧ parada inactiva
  ∧ estado `active` o `degraded`. El embrague suelto **no** es una pausa: solo inhibe las acciones.

### 6.1 Armado de herramientas destructivas

- `resect` e `incise` quedan **desarmadas** al seleccionarlas.
- Se arman con la pulsación larga del pedal auxiliar o con la orden `arm_tool`.
- Se desarman (causa en `tool_arming.cause`): orden `disarm_tool` (`command`), cambio de
  herramienta (`tool_changed`), cambio de modo (`mode_changed`), parada (`stop_asserted`),
  periférico perdido (`peripheral_lost`), pérdida de seguimiento (`tracking_lost`), embrague
  suelto durante `disarm_after_clutch_released_ms` (`clutch_released_timeout`), traspaso de
  operador (`operator_change`), `reset` de alcance `rehearsal` o `all` (`reset`) y fin de sesión
  (`session_end`).
- Una herramienta destructiva solo elimina tejido si está armada, `interaction_enabled` es true y
  `pending_risks` está vacía.

### 6.2 Eventos de riesgo

- `perforation`: una resección o incisión dejó grosor residual nulo (atravesó la pared). **No se
  bloquea** la maniobra que lo causó, pero se emite el evento con severidad `high`, queda en
  `pending_risks` y en el registro, y no se elimina más tejido hasta `acknowledge_risk`.
- `hard_limit_violated`: la eliminación entró en la geometría de una marca de tipo `hard_limit`.
  Mismo tratamiento.
- Los identificadores `risk_id` empiezan en 1 en cada sesión y no se reutilizan.

## 7. Mensajes del cliente

### 7.1 `hello`, `ping`

`hello`: protocolo, versiones admitidas, programa cliente, rol pedido y tipos de trama binaria
deseados. `ping`: `data` vacío; se responde con `pong`.

### 7.2 `hand_frame`

Solo se consume si `hello.inputs.hand_frames_accepted` es true y la conexión es `controller`.

- `data` es un `hand-frame`. `frame_id` debe ser estrictamente creciente dentro de la conexión;
  un cuadro con `frame_id` menor o igual que el último aceptado se descarta en silencio (se
  cuenta).
- Relojes: sección 3.
- Si no llega ningún `hand_frame`, el runtime considera que no hay manos (equivale a `hands`
  vacío).

### 7.3 `peripheral_state`

Solo se consume si `hello.inputs.peripheral_state_accepted` es true y la conexión es
`controller`. `data` es `peripheral-state#/$defs/inputs` (niveles, no flancos).

- El cliente lo envía en cada cambio y lo **repite** al menos cada
  `hello.inputs.peripheral_timeout_ms / 5` milisegundos.
- Antes del primer mensaje, y si pasan más de `peripheral_timeout_ms` sin ninguno, el periférico
  simulado se considera **perdido**: embrague suelto, parada activa, auxiliar suelto (falla
  segura). Lo mismo si se cierra la conexión `controller`.
- `connected` = false en el mensaje simula la pérdida del enlace.
- La distinción entre pulsación corta y larga de `aux_pressed` la hace el runtime, igual que con
  el nodo real.

### 7.4 `command`

`data` es un `runtime-command`: `{ "name": ..., "params": {...} }`. Toda orden válida se evalúa en
el siguiente paso fijo y produce exactamente un `event` `command_result` y, con sesión activa, un
registro `command` en el registro de sesión.

Estados de sesión (`scene_state.session.state`): `none` (sin permiso), `authorized` (permiso en
vigor, sin sesión), `active` (sesión en curso). El **permiso de sesión** procede de un boleto de
ensayo verificado (`specs/signed-documents.md`) o, si `hello.session.ticket_required` es false,
de la configuración local de desarrollo.

El primer incumplimiento da el motivo de rechazo. Toda orden se evalúa en **tres grupos**, en
este orden:

1. **Caso y sesión**: las precondiciones de la tabla cuyo motivo es `no_case_loaded`,
   `session_active`, `no_session` o `not_authorized`, en el orden en que aparecen.
2. **Supervisor**: «S/F» indica si la orden se acepta con el supervisor en `stopped` / `fault`.
   Si el estado es uno de esos dos y la columna dice «no», el motivo es `supervisor_blocked`.
   `arm_tool` es más estricta: solo se acepta en `active` o `degraded` (también se rechaza en
   `paused`).
3. **El resto** de las precondiciones de la tabla, en el orden en que aparecen.

Así, `arm_tool` con la parada activa y la herramienta `navigate` se rechaza con
`supervisor_blocked` (grupo 2), no con `tool_not_destructive` (grupo 3); y `start_session` con
el supervisor en `fault` y la identidad sin confirmar, con `supervisor_blocked`.

| Orden | Parámetros | Precondiciones → motivo de rechazo | Efecto si se aplica | `result` | S/F |
|---|---|---|---|---|---|
| `confirm_case_identity` | `case_id`, `case_version`, `manifest_sha256` | hay caso → `no_case_loaded`; no hay sesión activa → `session_active`; hay permiso → `not_authorized`; los tres valores coinciden con el caso cargado → `case_mismatch` | `session.case_identity_confirmed` = true | `null` | sí / sí |
| `set_operator` | `user_id` | hay caso → `no_case_loaded`; hay permiso → `not_authorized`; el usuario está en `authorized_users` → `unauthorized_user` | Antes de la sesión: fija el operador inicial. Durante la sesión, si cambia: **traspaso** (cancela acciones en curso, suelta agarres, desarma, activa `operator_handover`, registro `operator_change`, evento `operator_changed`). Mismo usuario: sin efecto. | `null` | sí / sí |
| `start_session` | — | hay caso → `no_case_loaded`; no hay sesión activa → `session_active`; hay permiso → `not_authorized`; identidad confirmada → `identity_not_confirmed`; hay operador → `no_operator` | Restablece la escena (como `reset all`), abre el registro (`session_start`), `session.state` = `active`, evento `session` `started` | `session_id` | sí / no |
| `end_session` | — | hay sesión activa → `no_session` | Suelta agarres, desarma, cierra la toma en curso, escribe `session_end` (`completed`), `session.state` = `authorized` o `none`; `case_identity_confirmed` = false y `operator` = `null`; evento `session` `ended` | `session_id`, `record_count`, `last_record_sha256` | sí / sí |
| `set_tool` | `tool` | sesión activa → `no_session`; herramienta en `tools_enabled` de la plantilla → `tool_not_enabled`; `retract`, `resect`, `incise` solo en `rehearsal` → `invalid_in_mode` | Cambia la herramienta; cancela la acción en curso; la herramienta queda desarmada (también si es la misma) | `null` | no / no |
| `set_mode` | `mode` | sesión activa → `no_session`; para `rehearsal`: el caso tiene región simulable → `no_sim_region`; la plantilla lo permite → `rehearsal_not_allowed` | A `rehearsal`: pausa la reproducción y fija la fase en `rest_phase_index`. A `function`: suelta agarres, desarma, y si la herramienta era `retract`, `resect` o `incise` pasa a `navigate`; las maniobras hechas se conservan. Mismo modo: sin efecto. | `null` | no / no |
| `playback` | `playing`?, `phase`?, `speed`? (al menos uno) | sesión activa → `no_session`; modo `function` → `invalid_in_mode`; `phase` < `phase_count` → `out_of_range` | Aplica juntos los parámetros presentes | `null` | no / no |
| `undo` | — | sesión activa → `no_session`; hay algo que deshacer → `nothing_to_undo` | Deshace la última acción confirmada (maniobra, medida, anotación o cambio del plano de corte). No borra nada del registro. Las medidas afectadas pasan a `stale`. | `null` | no / no |
| `reset` | `scope`: `view` \| `rehearsal` \| `all` | sesión activa → `no_session` | `view`: transformación por defecto y sin plano de corte. `rehearsal`: región simulable a su estado inicial, descarta maniobras y riesgos pendientes, desarma. `all`: ambos, más borrar medidas y anotaciones, herramienta `navigate`, modo `function`, reproducción en marcha en fase 0 y velocidad 1. | `null` | no / sí |
| `snapshot` | `action`: `save` \| `restore`; `slot`: `a` \| `b` | sesión activa → `no_session`; para `restore`: la ranura tiene contenido → `unknown_snapshot` | `save`: guarda estado de simulación, transformación, plano de corte, medidas y anotaciones. `restore`: lo hace vigente y desarma. | `save`: `state_sha256` (o `null` sin región simulable) | no / no |
| `start_recording` | `label` (o `null`) | sesión activa → `no_session`; no hay toma en curso → `already_recording` | Abre una toma con nombre (segmento marcado dentro del registro) | `take_id` | sí / sí |
| `stop_recording` | — | sesión activa → `no_session`; hay toma en curso → `not_recording` | Cierra la toma | `take_id` | sí / sí |
| `arm_tool` | `tool`: `resect` \| `incise` | sesión activa → `no_session`; supervisor en `active` o `degraded` → `supervisor_blocked`; la herramienta activa es destructiva → `tool_not_destructive`; `tool` coincide con la activa → `tool_mismatch` | `tool_armed` = true (sin efecto si ya lo estaba); evento y registro `tool_arming` con causa `command` (o `aux_long_press` si el origen es `pedal`) | `null` | no / no |
| `disarm_tool` | — | sesión activa → `no_session` | `tool_armed` = false; si estaba armada, evento y registro `tool_arming` | `null` | sí / sí |
| `acknowledge_risk` | `risk_id` | sesión activa → `no_session`; `risk_id` está en `pending_risks` → `unknown_risk` | Quita el riesgo de `pending_risks`; registro `risk_ack`; evento `risk` `acknowledged` con el operador vigente | `null` | sí / sí |
| `submit_plan` | `stage`: `baseline` \| `final`; `plan` | sesión activa → `no_session`; no se envió ya esa etapa en esta sesión → `already_submitted` | Registro `metric` con nombre `plan_baseline` o `plan_final`; marca `plan_*_submitted` | `null` | sí / sí |

Notas:

- `arm_tool` con el supervisor en `paused` también se rechaza con `supervisor_blocked`, y antes
  que por la herramienta (grupo 2).
- Las precondiciones se evalúan con el estado del paso en que se aplica la orden, después de las
  órdenes anteriores del mismo paso.
- `internal_error` puede acompañar a cualquier orden que falle por un error interno.
- El formulario de plan es omitible: `plan.skipped` = true con el resto de campos a `null`. En la
  etapa `baseline`, `plan.changed` es siempre `null`; en `final`, si no se omitió, es booleano.
- Órdenes desconocidas no validan contra el esquema y producen `error` `invalid_message`.
- Las órdenes con origen `pedal` (pedal auxiliar) y `script` (guion de entrada) siguen la misma
  tabla.

## 8. Tramas binarias (servidor → cliente)

Cabecera de 24 bytes, *little-endian*, seguida de la carga útil:

| Offset | Tamaño | Campo | Tipo | Descripción |
|---|---|---|---|---|
| 0 | 4 | `magic` | 4 bytes ASCII | `SPK1` (`53 50 4B 31`). |
| 4 | 2 | `msg_type` | u16 | 1 = `PARTICLE_POSITIONS`, 2 = `SURFACE_TOPOLOGY`. |
| 6 | 2 | `flags` | u16 | 0 en v1. |
| 8 | 8 | `tick` | u64 | Paso fijo al que corresponde la carga (< 2^53). |
| 16 | 4 | `count` | u32 | Número de elementos de la carga. |
| 20 | 4 | `version` | u32 | Versión de topología de superficie. |
| 24 | — | carga útil | — | Según `msg_type`. |

| `msg_type` | Carga útil | Tamaño | Significado |
|---|---|---|---|
| 1 `PARTICLE_POSITIONS` | `count` × 3 valores f32 (x, y, z) | 12 × `count` bytes | Posición de cada partícula, metros, **marco del caso**. El visor aplica `scene_state.model_transform`. `version` es la topología válida para estas posiciones. |
| 2 `SURFACE_TOPOLOGY` | `count` índices u32 | 4 × `count` bytes | Triángulos de la superficie extraída, tres índices de partícula por triángulo, antihorario visto desde fuera. `count` es múltiplo de 3. `version` es la versión que esta trama define. |

Envío:

- `SURFACE_TOPOLOGY`: al conectar un cliente (si el caso tiene región simulable y el cliente la
  pidió) y cada vez que cambia la superficie (`version` + 1).
- `PARTICLE_POSITIONS`: una por cuadro emitido mientras `scene_state.sim.active` es true, y una al
  conectar.
- En un mismo cuadro el orden es: `SURFACE_TOPOLOGY` (si cambió), `PARTICLE_POSITIONS`,
  `scene_state`; las tres con el mismo `tick`.
- El visor dibuja unas posiciones **solo** con la topología de su misma `version`. Si recibe
  posiciones cuya `version` aún no tiene, conserva el último par coherente.

Validación en el cliente, en este orden (campo `check_order` de los vectores):

| Orden | Motivo | Condición | Acción |
|---|---|---|---|
| 1 | `truncated_header` | Menos de 24 bytes. | descartar |
| 2 | `bad_magic` | `magic` ≠ `SPK1`. | descartar |
| 3 | `nonzero_flags` | `flags` ≠ 0. | descartar |
| 4 | `unknown_msg_type` | `msg_type` desconocido. | **ignorar** sin contar error (compatibilidad hacia delante) |
| 5 | `length_mismatch` | El tamaño de la carga no es 12 × `count` (tipo 1) o 4 × `count` (tipo 2). | descartar |
| 6 | `count_not_multiple_of_3` | Tipo 2 con `count` no múltiplo de 3. | descartar |
| 7 | `non_finite_position` | Tipo 1 con algún valor NaN o infinito. | descartar |
| 8 | `count_mismatch` | Tipo 1 con `count` ≠ `scene_state.sim.particle_count`. | descartar |
| 9 | `index_out_of_range` | Tipo 2 con algún índice ≥ número de partículas. | descartar |

«Descartar» significa no usar la trama y contar el error; la conexión sigue abierta. Una trama
con `count` = 0 es válida (solo cabecera).

Contexto de las comprobaciones 8 y 9: el número de partículas de referencia es
`sim.particle_count` del **último `scene_state` recibido en la conexión**. Las tramas binarias
llegan antes que el `scene_state` de su mismo `tick` y, al conectar, antes de cualquier
`scene_state`; mientras no se haya recibido ninguno, las comprobaciones 8 y 9 **se omiten**: el
visor retiene esas tramas sin dibujarlas y, al llegar el primer `scene_state`, les aplica 8 y 9
(una `PARTICLE_POSITIONS` cuyo `count` no coincida se descarta entonces como `count_mismatch`).
`sim.particle_count` no cambia durante una conexión: depende solo del caso cargado, y un cambio
de caso cierra la conexión (sección 5.1). En `vectors/ws-binary-frames.json` el dato va en
`context.particle_count`; un caso sin ese miembro significa que 8 y 9 no se evalúan.

El cliente no valida `tick`: un valor ≥ 2^53 es un error del servidor que el cliente no está
obligado a detectar.

## 9. `display.view_set`

Objeto `view-set-description` (forma JSON de `ViewSetDescription` del crate
`starkpel-lightfield`): cámaras de eje desplazado que comparten un plano focal y, opcionalmente,
la disposición en mosaico (*quilt*). Es solo geometría: no describe la óptica ni la calibración
de ninguna pantalla.

Convenciones:

- Espacio del conjunto de cámaras: diestro, +X derecha, +Y arriba, dirección de vista −Z.
- Matrices 4×4 como arreglo plano de 16 números en orden por columnas (elemento
  `[4 × columna + fila]`), vectores columna: `clip = projection × view × mundo`, donde «mundo» es
  el marco de la mesa.
- `clip_depth`: `negative_one_to_one` (plano cercano en −1, lejano en +1) o `zero_to_one`.
- La vista 0 es la de desplazamiento lateral más negativo.

Restricciones que el esquema no expresa (el productor las garantiza; un consumidor estricto las
comprueba):

1. `views` tiene exactamente `params.view_count` entradas y `views[i].index` = `i`.
2. `observer_zone_edges_rad` tiene `view_count + 1` valores no decrecientes, de
   `−view_cone_rad / 2` a `+view_cone_rad / 2`.
3. `near_m` < `far_m` y `near_m` ≤ `focal_distance_m` ≤ `far_m`.
4. Si hay `quilt`: `quilt.params.view_count` = `params.view_count` ≤ `columns × rows`;
   `width_px` es múltiplo de `columns` y `height_px` de `rows`;
   `tile_width_px` = `width_px / columns`; `tile_height_px` = `height_px / rows`;
   `view_rects` tiene `view_count` entradas, todas de tamaño `tile_width_px × tile_height_px`.
5. Rectángulo de la vista `i`, con `col = i mod columns` y `fila = floor(i / columns)`:
   `x = col × tile_width_px`; `y = fila × tile_height_px` si `order` y `pixel_origin` nombran la
   misma esquina vertical (`bottom_left` con `bottom_left`, o `top_left` con `top_left`), y
   `y = (rows − 1 − fila) × tile_height_px` en caso contrario.

Los ejemplos de `examples/valid/view-set-description/` se generaron con el propio crate.

## 10. Casos límite

| Caso | Comportamiento exigido |
|---|---|
| Versión de protocolo desconocida | `error` `unsupported_version` y cierre. No hay negociación a la baja. |
| `type` desconocido del servidor (cliente más antiguo) | El cliente lo ignora y sigue. |
| `kind` de `event` desconocido | El cliente lo ignora y sigue. |
| `msg_type` binario desconocido | Se ignora (sección 8). |
| Trama binaria con tamaño que no coincide | `length_mismatch`: se descarta; no se intenta interpretar parcialmente. |
| El cliente pierde cuadros | Usa siempre el `scene_state` más reciente; cada uno es autocontenido. |
| Reinicio del runtime | Cambia `runtime_boot_id`; `tick`, `frame`, `t_ns` y los identificadores de gesto vuelven a empezar. El cliente debe descartar su estado. |
| Se cierra la conexión `controller` con entradas simuladas | Periférico simulado perdido (parada activa) y manos ausentes. |
| Dos órdenes en el mismo paso | Se evalúan en orden de llegada; cada una ve el efecto de la anterior. |
| Trama binaria recibida antes del primer `scene_state` | Comprobaciones 1 a 7; las 8 y 9 se aplazan hasta el primer `scene_state` (sección 8). |
| `seq` del cliente repetido o con saltos | No es un error; el servidor no valida la continuidad (sección 2). |
| Parada activa sin sesión | Estado `idle` o `ready`; `reasons` contiene `stop_asserted`. |
| `arm_tool` con parada activa y herramienta no destructiva | `supervisor_blocked` (el supervisor se evalúa antes que la herramienta). |
| Mensaje de texto con claves duplicadas | `error` `invalid_json`. |

## Decisiones del contrato

El brief (secciones 8.3 y 9) no define los puntos siguientes; se fijan aquí:

1. Cuerpo de `GET /healthz` y códigos de estado de los puntos de acceso HTTP.
2. `seq` por conexión y por sentido, empezando en 0; las tramas binarias no lo consumen.
3. Roles de conexión `controller` / `observer` con un único `controller`.
4. Catálogo de errores, cuáles son fatales, límites de tamaño y de tasa.
5. Conversión de `t_capture_ns` del reloj del cliente al del runtime (sección 3).
6. Tabla de órdenes completa: parámetros, orden de las precondiciones, motivos de rechazo,
   resultado y comportamiento con el supervisor en `stopped` o `fault`.
7. Las órdenes aplicables no producen `error` sino `command_result`.
8. Estados y condiciones del supervisor, precedencia y enclavamiento de `user_request` y
   `operator_handover` (por validar con usuarios).
9. Riesgo `hard_limit_violated` además de `perforation`.
10. `end_session` borra la confirmación de identidad y el operador: cada sesión exige confirmarlos.
11. Orden de envío y regla de coherencia entre tramas binarias y `scene_state`; orden de
    validación de las tramas binarias.
12. Política de contrapresión (descartar cuadros, nunca eventos).
13. Órdenes de origen `pedal` para el pedal auxiliar.
14. **Evaluación de las órdenes en tres grupos** (caso y sesión, supervisor, resto) y, con ella,
    `supervisor_blocked` antes que `tool_not_destructive` y `tool_mismatch` en `arm_tool`. La
    redacción anterior admitía dos lecturas que daban motivos distintos.
15. **Relación `state` ↔ `reasons`** impuesta por el esquema, y condiciones del periférico
    listadas también sin sesión activa.
16. **Contexto de las comprobaciones 8 y 9** de las tramas binarias y aplazamiento hasta el
    primer `scene_state`.
17. El servidor **no valida la continuidad** del `seq` del cliente.

## Límites / no implementado

- Sin autenticación ni cifrado en el WebSocket: el runtime escucha por defecto en `127.0.0.1`. La
  exposición en red requiere un diseño de seguridad que este contrato no cubre.
- La prueba de identidad del operador en la mesa (credencial, PIN, biometría) queda fuera: el
  operador se elige en la consola entre los usuarios autorizados.
- No se registra quién observa (minimización de datos).
- Puntero de observador, menú gestual y voz: posteriores al MVP; no hay mensajes para ellos.
- El contrato no define compresión de las tramas binarias ni envío diferencial.
