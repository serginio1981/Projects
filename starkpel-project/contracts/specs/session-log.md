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
- Cada línea es **JSON estricto** (RFC 8259): bytes UTF-8 válidos, sin claves duplicadas en
  ningún nivel de anidamiento y sin los literales `NaN`, `Infinity` ni `-Infinity`. Muchos
  analizadores aceptan esas variantes por defecto y las resuelven de forma distinta (con claves
  duplicadas, unos se quedan con la primera y otros con la última); una línea que las contenga
  **no es analizable** a efectos de este contrato.
- `seq` y `t_ns` se escriben como **literales enteros decimales**, sin fracción ni exponente
  (`12`; no `12.0` ni `1.2e1`). El verificador lo exige (sección 7) aunque JSON Schema considere
  entero el valor `12.0`: unos analizadores entregan ahí un entero y otros un número de coma
  flotante, y dos verificadores no deben discrepar.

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

1. Verificar la cadena (sección 7). Solo se reproduce un registro con veredicto `complete` o
   `incomplete`, con `schema_errors` vacío y que cumple las reglas de estructura de la sección 3.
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

La verificación es una función de los **bytes del archivo**: no depende del esquema ni del
contenido de `data`. Dos verificadores conformes dan el mismo resultado, campo por campo, para
el mismo archivo.

### 7.1 Procedimiento

1. Archivo de 0 bytes → `invalid`, motivo `empty_file`.
2. Dividir el archivo por bytes `0x0A`. Cada tramo terminado en LF es una **línea completa**
   (índice `n` desde 0). Los bytes posteriores al último LF, si los hay, son una **cola
   truncada**: no forman parte de la cadena, aunque parezcan JSON completo.
3. Ninguna línea completa → `invalid`, motivo `no_complete_record`.
4. Recorrer las líneas completas **en orden de archivo**. Para cada línea `n` se aplican las
   comprobaciones de la tabla **en este orden**; la primera que falla decide el veredicto y
   **detiene** la verificación (no se examina ninguna línea posterior).

| Orden | Comprobación sobre la línea `n` | Si falla |
|---|---|---|
| 1 | Ningún registro verificado anterior es `session_end`. | `invalid`, `record_after_session_end` |
| 2 | La línea mide como máximo 1 048 576 bytes. | `invalid`, `line_too_long` |
| 3 | La línea es JSON estricto (sección 1: UTF-8 válido, sin BOM, sin claves duplicadas, sin `NaN`/`Infinity`) y su valor es un objeto. | `invalid`, `not_json` |
| 4 | `seq` existe, es un literal entero y vale `n`. | `invalid`, `seq` |
| 5 | `t_ns` existe, es un literal entero en 0..2^53−1 y no es menor que el `t_ns` de la línea `n−1`. | `invalid`, `t_ns` |
| 6 | Si `n` = 0: `kind` es `session_start`. | `invalid`, `first_not_session_start` |
| 7 | `prev` es exactamente la cadena de 64 caracteres hexadecimales **en minúsculas** de `h_{n−1}` (64 ceros si `n` = 0). Se compara como texto: una `prev` en mayúsculas, ausente o de otro tipo no coincide. | `broken`, `first_broken_seq` = `n` |

5. Una línea que pasa las siete comprobaciones es un **registro verificado**; `h_n` es el SHA-256
   de sus bytes.
6. Si se recorrieron todas las líneas: `complete` si el último registro verificado es
   `session_end` **y** no hay cola truncada; `incomplete` en cualquier otro caso.

### 7.2 Resultado

| Campo | Contenido |
|---|---|
| `verdict` | `complete`, `incomplete`, `broken` o `invalid`. |
| `records` | Número de registros verificados (líneas iniciales que pasaron todas las comprobaciones). |
| `last_record_sha256` | `h` del último registro verificado; `null` si `records` = 0. |
| `truncated_tail_bytes` | Bytes posteriores al último LF (0 si el archivo termina en LF). |
| `first_broken_seq` | Solo con `broken`: índice de la línea cuya `prev` no coincide; `null` en otro caso. |
| `line` | Solo con `invalid`: índice de la línea que falló; `null` con `empty_file` y `no_complete_record`, y con los demás veredictos. |
| `reason` | Solo con `invalid`: uno de `empty_file`, `no_complete_record`, `record_after_session_end`, `line_too_long`, `not_json`, `seq`, `t_ns`, `first_not_session_start`; `null` en otro caso. |
| `schema_errors` | Lista de `seq` de los registros verificados que no validan contra `session-log-record.schema.json`. **Nunca cambia el veredicto.** |

Los identificadores de veredicto y de motivo son los de `vectors/session-log-chain.expected.json`
(`result_fields`, `expected`, `negative.*.expected` y los 22 archivos de `cases`, cada uno con su
contenido en `content_hex` y el resultado esperado completo).

| Veredicto | Nombre en la documentación | Significado |
|---|---|---|
| `complete` | Íntegro y completo | Todas las comprobaciones pasan, sin cola truncada, y el último registro es `session_end`. |
| `incomplete` | Íntegro e incompleto | La cadena es válida para las líneas completas, pero falta `session_end` o hay cola truncada (por ejemplo, tras un corte de energía). El registro es utilizable hasta su último registro verificado. Una cola tras un `session_end` también da `incomplete`. |
| `broken` | Cadena rota en `seq` k | `prev` del registro k no coincide con `h_{k−1}`. Los registros 0..k−1 forman un prefijo coherente, pero **no** se puede afirmar que no fueron alterados: quien reescribe un registro puede recalcular todos los siguientes. |
| `invalid` | Inválido | El archivo no tiene la forma de un registro de sesión; `reason` y `line` dicen por qué y dónde. |

Consecuencias de «la primera comprobación que falla decide»:

- Un archivo con un registro editado sin recalcular (rotura en la línea 2) **y** una línea 3 que
  no es JSON es `broken` en 2, no `invalid` (caso `tampered_then_not_json`).
- Un archivo convertido a CR LF es `broken` en 1: el CR forma parte de la línea 0 y de su *hash*
  (caso `crlf_line_endings`).
- Un BOM inicial es `invalid`, `not_json`, línea 0.

### 7.3 Esquema y reglas de estructura

La validación contra el esquema es una **segunda capa**, separada del veredicto:

- Un registro verificado que no valida (por ejemplo, un `kind` que `log_format` 1 no define, o un
  `session_start` con `log_format` ≠ 1) aparece en `schema_errors`. El veredicto de la cadena no
  cambia (caso `unknown_kind_valid_chain`: `complete` con `schema_errors` = `[2]`).
- Un registro con `schema_errors` no vacío **no se reproduce** (sección 6). Qué más hace el
  consumidor con él (aceptarlo marcado, rechazarlo) queda fuera de este contrato.
- Las reglas de estructura de la sección 3 que el procedimiento no comprueba (regla 2, el valor de
  `record_count`, `session_start` único, orden de `tick`) son **precondiciones de la
  reproducción y de la interpretación**, no de la verificación de la cadena: un `session_end` con
  `record_count` distinto de `seq` + 1 da `complete` (caso `record_count_mismatch_valid_chain`) y
  quien interpreta el registro (reproductor, plano de control) debe informar la discrepancia.

La cadena detecta alteraciones accidentales y ediciones que no recalculan la cadena. **No**
protege contra quien puede reescribir el archivo entero: para eso el anclaje externo es el
`last_record_sha256` que la mesa publica en el evento `session_ended` y que el plano de control
compara con el archivo subido.

Los vectores negativos en archivo ejercitan los dos casos principales:
`session-log-chain.truncated.jsonl` (cinco registros completos y media línea) y
`session-log-chain.tampered.jsonl` (registro 3 editado sin recalcular: la rotura se detecta en el
registro 4). Los demás casos (22, sobre un registro mínimo de cuatro líneas) están en `cases` de
`session-log-chain.expected.json`.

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
| Solo una cola sin LF (ninguna línea completa) | `invalid`, `no_complete_record`: no hay ningún registro verificado. |
| Bytes sin LF después de `session_end` | `incomplete` (la cola no forma parte de la cadena, pero su presencia impide `complete`). |
| BOM al inicio | `invalid`, `not_json`, línea 0: la primera línea no es JSON estricto. |
| Clave duplicada, `NaN`/`Infinity` o UTF-8 inválido en una línea | `invalid`, `not_json` en esa línea (casos `duplicate_key`, `nan_literal`, `invalid_utf8`). |
| Línea que es JSON válido pero no un objeto | `invalid`, `not_json`. |
| `seq` o `t_ns` escritos con fracción o exponente (`1.0`, `1e0`) | `invalid`, `seq` o `t_ns` (caso `seq_written_as_float`). |
| Línea de más de 1 048 576 bytes | `invalid`, `line_too_long`. Se comprueba antes de analizar el JSON, de modo que un verificador puede rechazarla sin cargarla entera en el analizador. |
| `prev` correcta pero en mayúsculas | `broken` en ese registro (caso `prev_in_uppercase_hex`). |
| Registro editado y, más adelante, una línea inválida | El primer fallo en orden de archivo decide (caso `tampered_then_not_json`). |
| `log_format` distinto de 1 | El lector v1 verifica la cadena (no depende del formato); el `session_start` aparece en `schema_errors` y el lector **no** interpreta ni reproduce el contenido. |
| `kind` desconocido en un registro `log_format` 1 | El lector verifica la cadena con él, lo lista en `schema_errors` y no lo interpreta. No puede garantizar la reproducción. Un tipo nuevo de **entrada** exige `log_format` 2. |
| `session_end.record_count` ≠ `seq` + 1 | No cambia el veredicto de la cadena; es un incumplimiento de la regla 3 de la sección 3 que informa quien interpreta el registro. |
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
8. **Identificadores y orden del procedimiento de verificación** (sección 7): veredictos
   `complete` / `incomplete` / `broken` / `invalid`, los ocho motivos de `invalid`, los campos
   del resultado y la regla «primer fallo en orden de archivo; dentro de una línea, el orden de
   la tabla». El brief (sección 8.5) solo pide que la manipulación y el truncado se detecten.
9. **JSON estricto por línea**: claves duplicadas, `NaN`/`Infinity`, BOM y UTF-8 inválido hacen
   la línea no analizable; `seq` y `t_ns` deben ser literales enteros.
10. **Una línea de más de 1 MiB invalida el archivo** (`line_too_long`) en lugar de tratarse como
    un registro más: un escritor conforme nunca la produce, y un verificador no debe verse
    obligado a analizar una línea de tamaño arbitrario para pronunciarse.
11. **El esquema no participa en el veredicto** (`schema_errors` va aparte), para que un lector v1
    pueda verificar la cadena de un archivo con tipos que no conoce.
12. **Un archivo sin ninguna línea completa** es `invalid` (`no_complete_record`), no
    `incomplete`: no contiene ningún registro verificado al que referirse.

## Límites / no implementado

- El formato no define compresión ni cifrado en reposo.
- La cadena no está firmada: la integridad frente a un atacante con acceso de escritura depende
  del anclaje externo descrito en la sección 7.
- La reproducción bit a bit solo se garantiza con el mismo binario y arquitectura.
