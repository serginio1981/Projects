# Registro de sesión (v1)

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

El registro de sesión es el archivo solo-anexar que el runtime escribe durante una sesión de
ensayo: entradas, órdenes, eventos derivados y *hashes* periódicos del estado de la simulación,
encadenados con SHA-256. Sirve para reproducir la sesión de forma determinista, para auditar qué
ocurrió y para medir las hipótesis del proyecto (precisión sin háptica, cambio del plan).

Esquema de cada línea: `jsonschema/session-log-record.schema.json`.
Vectores: `vectors/session-log-chain.jsonl`, `vectors/session-log-chain.expected.json`,
`vectors/session-log-chain.truncated.jsonl`, `vectors/session-log-chain.tampered.jsonl`,
`vectors/state-hash.json`.

## 1. Formato del archivo

- JSON Lines: un objeto JSON por línea, codificado en UTF-8 **sin BOM**.
- Cada registro termina con un único byte de salto de línea `0x0A` (LF). No se usa `0x0D` (CR).
- Dentro de una línea no hay ningún byte `0x0A`: los saltos de línea dentro de cadenas van
  escapados (`\n`) como exige JSON.
- Longitud máxima de una línea: 1 048 576 bytes (sin el LF).
- Un archivo contiene **una** sesión. Nombre recomendado: `<session_id>.jsonl`.

Cada línea es un objeto con exactamente estos cinco miembros:

| Miembro | Tipo | Descripción |
|---|---|---|
| `seq` | entero 0..2^53−1 | Índice del registro: 0 en el primero, +1 por registro, sin huecos. |
| `t_ns` | entero 0..2^53−1 | Reloj monótono del runtime (ns desde su arranque) al producir el registro. No disminuye a lo largo del archivo. |
| `kind` | string | Tipo de registro (sección 3). |
| `data` | objeto | Contenido, según `kind`. |
| `prev` | 64 hex minúsculas | *Hash* del registro anterior (sección 2). |

El orden de los miembros y el espaciado no afectan a la validez, pero sí al *hash* (que se calcula
sobre bytes). Recomendación para los escritores: serialización compacta, miembros en el orden
`seq`, `t_ns`, `kind`, `data`, `prev`. Los lectores **no** deben suponerlo.

## 2. Cadena de *hashes*

- `prev` del registro 0 = 64 caracteres `0`.
- `h_n` = SHA-256 de los **bytes UTF-8 exactos de la línea n**, sin el LF final.
- `prev` del registro n+1 = `h_n` en hexadecimal minúscula.

El *hash* se calcula sobre los bytes tal como están en el archivo, nunca sobre una
reserialización del JSON. Una línea con caracteres no ASCII (por ejemplo, `scope_note` en
español) se resume con sus bytes UTF-8 tal como se escribieron, estén escapados o no.

Para referirse a un registro cerrado desde fuera (evento MQTT `session_ended`, resultado de
`end_session`) se usa `last_record_sha256` = `h` de la última línea, junto con `record_count`.

## 3. Tipos de registro

**Registro de entrada**: un reproductor lo vuelve a inyectar. **Registro derivado**: un
reproductor lo recalcula a partir de las entradas y lo compara con el registrado.

| `kind` | Clase | `data` (resumen; detalle en el esquema) |
|---|---|---|
| `session_start` | entrada | Cabecera: `log_format` = 1, `session_id`, `started_at`, programa y *target* de compilación, dispositivo, `tick_rate_hz`, `start_tick`, ajustes de simulación, modo y herramienta iniciales, referencia al caso (`case_id`, `case_version`, `manifest_sha256`), firma verificada, identidad confirmada, fuentes de entrada, **operador inicial**, usuarios autorizados, `ticket_id`, `scope_note`. |
| `input_hands` | entrada | `tick` + el `hand-frame` tal como se consumió (antes del filtrado), con `t_capture_ns` en el reloj del runtime. |
| `input_peripheral` | entrada | `tick` + entradas efectivas del periférico. Se escribe al inicio y en cada cambio. |
| `command` | entrada | `tick`, `origin` (`ws`, `script`, `replay`, `local`, `pedal`), la orden (`runtime-command`), `status` (`applied` / `rejected`) y `reason`. Se registran también las rechazadas. |
| `sim_config` | entrada | Cambio de ajustes de simulación durante la sesión (`quality`, `substeps`, `cause`). El reproductor aplica el cambio en `tick` en lugar de recalcular la decisión. |
| `gesture_event` | derivado | Un `gesture-event`. |
| `supervisor` | derivado | Transición del supervisor: `tick`, `from`, `to`, `reasons`. |
| `state_hash` | derivado | *Hash* del estado de simulación en `tick` (sección 4). |
| `metric` | derivado | Muestra numérica (`name`, `value`, `unit`, `attrs`) **o** formulario de plan con nombre `plan_baseline` o `plan_final` (sección 5). |
| `annotation` | derivado | Anotación creada, actualizada o borrada. |
| `measurement` | derivado | Medida creada, actualizada o borrada. |
| `operator_change` | derivado | Traspaso de operador durante la sesión: `tick`, `from`, `to`. |
| `tool_arming` | derivado | Armado o desarmado de una herramienta destructiva: `tick`, `tool`, `armed`, `cause`. |
| `risk_event` | derivado | Evento de riesgo emitido (por ejemplo `perforation`). |
| `risk_ack` | derivado | Reconocimiento de un riesgo: `tick`, `risk_id`, `acknowledged_by`. |
| `session_end` | — | Cierre ordenado: `tick`, `reason` (`completed`, `shutdown`, `fault`), `ended_at`, `record_count`, `final_state_sha256`. |

Reglas de estructura:

1. El registro 0 es siempre `session_start`, y es el único de ese tipo.
2. Justo después se escribe un `input_peripheral` con las entradas vigentes.
3. `session_end`, si existe, es el último registro; `record_count` = su `seq` + 1.
4. Las órdenes evaluadas **antes** de abrir el registro (`confirm_case_identity`, `set_operator`
   inicial, `start_session`) no aparecen como registros `command`: su efecto está en
   `session_start` (`case_identity_confirmed`, `operator`).
5. `end_session` sí aparece como registro `command`, seguido de `session_end`.
6. Las tomas con nombre quedan delimitadas por los registros `command` aplicados de
   `start_recording` y `stop_recording`.
7. Dentro de un mismo `tick`, las entradas se aplican en el orden de los registros.

Semántica de `tick` en los registros de entrada: es el valor del contador de pasos fijos
(pasos completados desde el arranque del runtime) en el momento en que se aplicó la entrada. En
la reproducción se aplica cuando el contador vale lo mismo, antes de ejecutar el paso siguiente.
El reproductor inicia su contador en `session_start.data.start_tick`.

## 4. `state_hash`

`sha256` = SHA-256 de la concatenación de:

1. Las posiciones de las partículas, en orden de partícula: `x`, `y`, `z` como f32 IEEE-754
   *little-endian* (12 bytes por partícula).
2. El mapa de bits de tetraedros eliminados: `ceil(tet_count / 8)` bytes; el tetraedro `i` es el
   bit `i mod 8` del byte `floor(i / 8)`, con el bit menos significativo primero; 1 = eliminado;
   los bits sobrantes del último byte valen 0.

Notas:

- El *hash* es sobre patrones de bits: `−0.0` y `0.0` producen *hashes* distintos (caso
  `nine_tetrahedra_last_removed` de `vectors/state-hash.json`).
- El *hash* cubre el estado tras exactamente `tick` pasos fijos completados.
- Periodicidad: configurable; valor por defecto cada 120 pasos (1 s a 120 Hz, objetivo de diseño
  provisional).
- Si el caso no tiene región simulable no se escriben registros `state_hash` y
  `session_end.final_state_sha256` es `null`.
- Los *hashes* solo son reproducibles con el **mismo binario y la misma arquitectura**
  (`session_start.data.runtime.target`). Entre arquitecturas o compiladores distintos la
  aritmética de coma flotante puede diferir; no es un fallo del registro.

## 5. Registros `metric`

Dos formas, distinguidas por `name`:

- **Muestra numérica** (`metric_sample`): `tick`, `name` (nombre con puntos en minúsculas, por
  ejemplo `pointing.error_norm`), `value`, `unit` y `attrs` (punto de extensión: atributos
  escalares libres, sin datos personales).
- **Formulario de plan** (`metric_plan`): `name` = `plan_baseline` (orden `submit_plan` con
  `stage` = `baseline`) o `plan_final` (`stage` = `final`), `tick`, `operator` y `plan`
  (`skipped`, `approach`, `depth_mm`, `length_mm`, `width_mm`, `changed`). Los nombres
  `plan_baseline` y `plan_final` están reservados para esta forma. Es lo que permite medir si el
  ensayo cambió el plan.

## 6. Reproducción

1. Verificar la cadena (sección 7).
2. Cargar el caso de `session_start.data.case` y comprobar `manifest_sha256`.
3. Configurar el runtime con `tick_rate_hz`, `sim`, `mode` y `tool` de `session_start`.
4. Reinyectar en su `tick` los registros de entrada: `input_hands`, `input_peripheral`,
   `command` (todos los orígenes) y `sim_config`.
5. Durante la reproducción el detector de pulsaciones del pedal auxiliar está **desactivado**:
   las órdenes de origen `pedal` se reinyectan desde el registro, igual que las demás, para no
   aplicarlas dos veces.
6. Comparar cada `state_hash` recalculado con el registrado. Una diferencia es un fallo de
   reproducción y se informa con el `tick` de la primera divergencia.
7. Los demás registros derivados pueden compararse por igualdad de `data`; es una comprobación
   adicional, no obligatoria.

Las órdenes rechazadas se reinyectan también: deben volver a rechazarse con el mismo motivo.

## 7. Verificación y veredictos

Procedimiento:

1. Dividir el archivo por bytes `0x0A`. Cada tramo terminado en LF es una línea completa.
2. Los bytes posteriores al último LF, si los hay, son una **cola truncada**: no forman parte de
   la cadena, aunque parezcan JSON completo.
3. Para cada línea completa `n`: analizar el JSON, comprobar `seq` = `n`, que `t_ns` no
   disminuye, y que `prev` es igual a `h_{n−1}` (o a 64 ceros si `n` = 0).
4. Validar cada línea contra el esquema.

| Veredicto | Condición |
|---|---|
| Íntegro y completo | Todas las comprobaciones pasan, sin cola truncada, y el último registro es `session_end`. |
| Íntegro e incompleto | La cadena es válida para las líneas completas, pero falta `session_end` o hay cola truncada (por ejemplo, tras un corte de energía). El registro es utilizable hasta su último registro completo. |
| Cadena rota en `seq` k | `prev` del registro k no coincide con `h_{k−1}`. Los registros 0..k−1 forman un prefijo coherente, pero **no** se puede afirmar que no fueron alterados: quien reescribe un registro puede recalcular todos los siguientes. |
| Inválido | Archivo vacío, primera línea que no es `session_start`, JSON no analizable en una línea completa, `seq` con huecos, `t_ns` decreciente, registros después de `session_end`. |

La cadena detecta alteraciones accidentales y ediciones que no recalculan la cadena. **No**
protege contra quien puede reescribir el archivo entero: para eso el anclaje externo es el
`last_record_sha256` que la mesa publica en el evento `session_ended` y que el plano de control
compara con el archivo subido.

Los vectores negativos ejercitan los dos casos principales: `session-log-chain.truncated.jsonl`
(cinco registros completos y media línea) y `session-log-chain.tampered.jsonl` (registro 3
editado sin recalcular: la rotura se detecta en el registro 4).

## 8. Escritura

- El runtime escribe cada registro como línea + LF en una sola operación de anexado.
- El archivo se sincroniza a disco como mínimo en `session_end` y periódicamente (valor por
  defecto: cada segundo, objetivo de diseño provisional).
- Un registro nunca se modifica ni se borra. `undo` no elimina registros.
- Tras un cierre anómalo el archivo queda sin `session_end`; el runtime **no** lo continúa: una
  sesión nueva abre un archivo nuevo.
- Los registros de sesión cerrados se suben por HTTPS al plano de control (no por MQTT).

## 9. Casos límite

| Caso | Comportamiento exigido |
|---|---|
| Última línea sin LF (registro truncado) | Se ignora como cola truncada; veredicto «íntegro e incompleto» si lo anterior es válido. |
| Archivo que termina justo tras un LF, sin `session_end` | «Íntegro e incompleto». |
| Línea con CR antes del LF | El CR forma parte de la línea y de su *hash*. Los escritores no deben emitirlo. |
| BOM al inicio | Inválido: la primera línea no es JSON estricto. |
| `log_format` distinto de 1 | El lector v1 puede verificar la cadena (no depende del formato) pero **no** interpreta ni reproduce el contenido. |
| `kind` desconocido en un registro `log_format` 1 | El lector lo cuenta, verifica la cadena con él y no lo interpreta. No puede garantizar la reproducción. Un tipo nuevo de **entrada** exige `log_format` 2. |
| `t_ns` igual en registros consecutivos | Válido. |
| `tick` de un registro menor que el de uno anterior | Inválido para la reproducción (los registros se escriben en orden de aplicación). |
| El contador `seq` o `t_ns` alcanzaría 2^53 | No ocurre en la práctica (104 días a nanosegundo); el runtime cierra la sesión con `reason` = `shutdown` antes de emitir un valor fuera de rango. |

## 10. Privacidad

- El registro no contiene nombres de personas: los usuarios son identificadores opacos
  (`user_id`).
- No se registra quién observa la sesión; solo el operador y sus traspasos.
- Los textos libres (`label`, `text`, `scope_note`, `approach`) no deben contener identificadores
  de pacientes. El contrato no puede imponerlo técnicamente: es una regla de uso.

## Decisiones del contrato

El brief (sección 8.5) lista once tipos de registro. Este contrato añade o precisa:

1. **Tipos añadidos**: `sim_config` (necesario para reproducir de forma determinista las
   degradaciones de calidad por latencia, que dependen de mediciones de tiempo real),
   `operator_change`, `tool_arming`, `risk_event` y `risk_ack` (sección 9 del brief: traspasos,
   armado y riesgos deben quedar registrados).
2. **`metric` con dos formas** (muestra numérica y formulario de plan).
3. **Origen `pedal`** en los registros `command` y regla de reproducción asociada.
4. **Cola truncada**: una línea solo cuenta si termina en LF.
5. **Sin región simulable** no hay registros `state_hash`.
6. **Las órdenes previas al inicio** no se registran como `command`.
7. Límite de 1 MiB por línea y periodicidad por defecto de `state_hash`.

## Límites / no implementado

- El formato no define compresión ni cifrado en reposo.
- La cadena no está firmada: la integridad frente a un atacante con acceso de escritura depende
  del anclaje externo descrito en la sección 7.
- La reproducción bit a bit solo se garantiza con el mismo binario y arquitectura.
