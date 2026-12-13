# Protocolo serie del nodo periférico (v1)

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Este documento especifica el protocolo entre el **nodo periférico** (pedal de embrague, botón de
pausa/parada de contacto normalmente cerrado, pedal auxiliar y LED de estado) y el **equipo de
borde**. Lo implementan el firmware en C99 (`firmware/pedal-node`) y el crate `starkpel-hid`. Basta
con este documento y con los vectores de `vectors/` para implementar cualquiera de los dos extremos.

Todos los tiempos y umbrales son **objetivos de diseño provisionales**, por validar con hardware.

Vectores asociados: `vectors/crc16-ccitt-false.json`, `vectors/cobs.json`, `vectors/pedal-frames.json`.
Esquema del estado decodificado: `jsonschema/peripheral-state.schema.json`.

## 1. Transporte

- Flujo de bytes bidireccional sobre UART o USB-CDC. El protocolo no depende de la velocidad.
- Cada trama se codifica con COBS y termina con un byte delimitador `0x00`. Dentro de una trama
  codificada nunca aparece `0x00`.
- Campos multibyte en *little-endian*.
- Los dos sentidos son independientes: cada emisor lleva su propio contador `seq`.

## 2. Trama cruda (antes de COBS)

| Offset | Tamaño | Campo | Tipo | Descripción |
|---|---|---|---|---|
| 0 | 1 | `proto_version` | u8 | `0x01` en esta versión. |
| 1 | 1 | `frame_type` | u8 | Tipo de trama (sección 4). |
| 2 | 2 | `seq` | u16 LE | Contador del emisor (sección 6). |
| 4 | N | carga útil | — | Tamaño fijo por tipo. |
| 4+N | 2 | `crc16` | u16 LE | CRC de los bytes 0 a 4+N−1 (todo salvo el propio CRC). |

Tamaños:

| Tipo | Código | Sentido | N | Trama cruda | Bytes en el cable (COBS + delimitador) |
|---|---|---|---|---|---|
| `STATUS` | `0x01` | nodo → borde | 8 | 14 | 16 |
| `EVENT` | `0x02` | nodo → borde | 8 | 14 | 16 |
| `HELLO` | `0x03` | nodo → borde | 8 | 14 | 16 |
| `HOST_HEARTBEAT` | `0x10` | borde → nodo | 2 | 8 | 10 |
| `HELLO_REQ` | `0x11` | borde → nodo | 0 | 6 | 8 |

La codificación COBS de una trama de menos de 254 bytes añade exactamente un byte.

## 3. CRC y entramado

### 3.1 CRC-16/CCITT-FALSE

| Parámetro | Valor |
|---|---|
| Ancho | 16 bits |
| Polinomio | `0x1021` |
| Valor inicial | `0xFFFF` |
| Reflexión de entrada / salida | no / no |
| XOR final | `0x0000` |
| Valor de comprobación (ASCII `123456789`) | `0x29B1` |

El valor de comprobación `0x29B1` se **calculó en este entorno** con tres implementaciones
independientes (por tabla en `tools/gen_vectors.py`; bit a bit y `binascii.crc_hqx` de la
biblioteca estándar de Python en `tools/validate.py`) y está registrado en
`vectors/crc16-ccitt-false.json`.

Algoritmo de referencia (bit a bit):

```
reg = 0xFFFF
for each byte b:
    reg = reg XOR (b << 8)
    repeat 8 times:
        if reg AND 0x8000: reg = ((reg << 1) XOR 0x1021) AND 0xFFFF
        else:              reg = (reg << 1) AND 0xFFFF
result = reg
```

El CRC se guarda con el **byte bajo primero**: para `123456789` los dos bytes serían `B1 29`.
El CRC de la entrada vacía es `0xFFFF`.

### 3.2 COBS

Codificación (resultado sin bytes `0x00`):

1. Se recorre la entrada en bloques. Cada bloque empieza con un byte de código `c` (1 a 255)
   seguido de `c − 1` bytes de datos distintos de cero.
2. Un código `c < 0xFF` significa: «siguen `c − 1` bytes de datos y después había un `0x00` en la
   entrada» (ese cero no se transmite), salvo que el bloque sea el último de la trama, en cuyo
   caso no hay cero implícito.
3. Un código `0xFF` significa: «siguen 254 bytes de datos **sin** cero implícito detrás».
4. La entrada vacía se codifica como `01`.

Forma canónica: si la entrada termina exactamente al completar un bloque de 254 bytes, el
codificador **no** añade un `01` final. Los codificadores de este proyecto producen solo la forma
canónica; los decodificadores **deben aceptar** también la variante con `01` final
(`decode_also_accepts` en `vectors/cobs.json`). Con las tramas de este protocolo (como máximo 14
bytes) esa situación no se da; los vectores la cubren porque el mismo código COBS puede
reutilizarse.

Errores de decodificación (`decode_errors` en `vectors/cobs.json`): entrada vacía (`empty`), byte
`0x00` dentro de la trama (`zero_in_data`), bloque que anuncia más bytes de los que quedan
(`truncated_block`).

Si una entrada tiene más de un defecto, el identificador es el del **primer defecto en orden de
bytes**: el decodificador recorre los bloques de izquierda a derecha y, dentro de un bloque,
examina los bytes disponibles antes de comprobar si faltan. Por eso `05 11 00` y `FF 11 22 00 33`
dan `zero_in_data` y no `truncated_block` (vectores `zero_inside_truncated_block` y
`zero_inside_truncated_full_block`). En el enlace serie este caso no puede darse (el delimitador
`0x00` ya partió la trama) y ambos identificadores acaban en el mismo rechazo `cobs_error`; la
regla existe para que dos decodificadores COBS independientes den el mismo resultado con los
vectores.

### 3.3 Delimitación

- El emisor envía `COBS(trama cruda)` seguido de un `0x00`.
- El receptor acumula bytes hasta un `0x00`. Lo acumulado es una trama codificada.
- Una trama codificada **vacía** (dos delimitadores seguidos, o un delimitador inicial) se ignora
  y **no** se cuenta como error.
- Límite de recepción: como máximo **32 bytes** entre dos delimitadores. Si llegan más, el
  receptor descarta lo acumulado, sigue descartando hasta el siguiente delimitador y cuenta **un**
  rechazo `overflow`. El límite es deliberadamente mayor que cualquier trama válida para que una
  trama demasiado larga pero íntegra se clasifique por su contenido.
- El rechazo `overflow` se **informa y se cuenta cuando llega el delimitador** que cierra el
  tramo demasiado largo, no al recibir el byte 33: es un rechazo por tramo, sea cual sea su
  longitud (33 bytes o 300). Exactamente 32 bytes entre delimitadores **no** es `overflow`: ese
  tramo se clasifica por su contenido.
- Los bytes posteriores al último delimitador recibido son una trama inacabada: no se informa
  nada hasta que llegue su delimitador. Esto vale también para un tramo que ya superó los 32
  bytes: si el flujo termina sin delimitador, no se informa ni se cuenta ningún rechazo
  (vectores `overflow_without_delimiter`, `overflow_exactly_33_bytes_then_delimiter` y
  `long_overflow_counts_once` en `streams`).

## 4. Cargas útiles

Offsets absolutos dentro de la trama cruda.

### 4.1 `0x01 STATUS` (nodo → borde, latido cada 20 ms)

| Offset | Tamaño | Campo | Tipo | Descripción |
|---|---|---|---|---|
| 4 | 4 | `uptime_ms` | u32 LE | Milisegundos desde el arranque del nodo (sección 7). |
| 8 | 1 | `inputs` | u8 | Entradas tras el antirrebote (sección 4.6). |
| 9 | 1 | `flags` | u8 | Indicadores (sección 4.7). |
| 10 | 1 | `led_state` | u8 | 0 `off`, 1 `idle`, 2 `engaged`, 3 `stopped_or_fault`. |
| 11 | 1 | `reserved` | u8 | Debe ser 0. |

### 4.2 `0x02 EVENT` (nodo → borde, inmediato ante un cambio)

| Offset | Tamaño | Campo | Tipo | Descripción |
|---|---|---|---|---|
| 4 | 4 | `uptime_ms` | u32 LE | Instante del cambio. |
| 8 | 1 | `event_code` | u8 | Sección 4.8. |
| 9 | 1 | `inputs` | u8 | Entradas **después** del evento. |
| 10 | 1 | `flags` | u8 | Indicadores. |
| 11 | 1 | `reserved` | u8 | Debe ser 0. |

### 4.3 `0x03 HELLO` (nodo → borde, al arrancar y ante `HELLO_REQ`)

| Offset | Tamaño | Campo | Tipo | Descripción |
|---|---|---|---|---|
| 4 | 1 | `fw_major` | u8 | Versión de firmware. |
| 5 | 1 | `fw_minor` | u8 | |
| 6 | 1 | `fw_patch` | u8 | |
| 7 | 1 | `hw_rev` | u8 | Revisión de hardware. |
| 8 | 4 | `device_serial` | u32 LE | Número de serie del nodo. |

Todos los valores de `HELLO` son válidos (no hay campos reservados).

### 4.4 `0x10 HOST_HEARTBEAT` (borde → nodo, al menos a 5 Hz)

| Offset | Tamaño | Campo | Tipo | Descripción |
|---|---|---|---|---|
| 4 | 1 | `host_state` | u8 | 0 `idle`, 1 `session_active`, 2 `paused`, 3 `fault`. |
| 5 | 1 | `reserved` | u8 | Debe ser 0. |

### 4.5 `0x11 HELLO_REQ` (borde → nodo)

Sin carga útil. El nodo responde con una trama `HELLO`.

### 4.6 `inputs`

| Bit | Nombre | Significado |
|---|---|---|
| 0 | `clutch_pressed` | Pedal de embrague pisado. |
| 1 | `stop_asserted` | Parada activa (línea de parada abierta). |
| 2 | `aux_pressed` | Pedal auxiliar pisado (nivel, no flanco). |
| 3–7 | reservados | Deben ser 0. |

### 4.7 `flags`

| Bit | Nombre | Significado |
|---|---|---|
| 0 | `watchdog_reset` | El último reinicio del nodo lo causó su watchdog. Se mantiene hasta el siguiente reinicio. |
| 1 | `host_timeout` | El nodo lleva 500 ms o más sin recibir un `HOST_HEARTBEAT` válido. Está activo desde el arranque hasta el primer latido válido. |
| 2–7 | reservados | Deben ser 0. |

### 4.8 `event_code`

| Código | Nombre | Cuándo |
|---|---|---|
| `0x01` | `clutch_down` | El embrague pasa a pisado. |
| `0x02` | `clutch_up` | El embrague pasa a suelto. |
| `0x03` | `stop_asserted` | La parada pasa a activa. |
| `0x04` | `stop_released` | La parada pasa a inactiva. |
| `0x05` | `aux_down` | El auxiliar pasa a pisado. |
| `0x06` | `aux_up` | El auxiliar pasa a suelto. |
| `0x07` | `boot` | Arranque del nodo. |

## 5. Procedimiento de recepción y motivos de rechazo

Para cada trama codificada (bytes entre dos delimitadores, no vacía) el receptor aplica las
comprobaciones **en este orden** y se detiene en la primera que falla. La trama rechazada se
descarta entera y se incrementa un contador; nunca se usa parcialmente.

| Orden | Motivo | Condición | Contador (`peripheral-state.counters`) |
|---|---|---|---|
| 1 | `overflow` | Más de 32 bytes entre delimitadores. | `length_errors` |
| 2 | `cobs_error` | La decodificación COBS falla. | `cobs_errors` |
| 3 | `too_short` | Menos de 6 bytes decodificados (cabecera + CRC). | `length_errors` |
| 4 | `crc_mismatch` | El CRC calculado difiere del almacenado. | `crc_errors` |
| 5 | `unknown_version` | `proto_version` ≠ `0x01`. | `version_errors` |
| 6 | `unknown_type` | `frame_type` no definido **para este receptor** (el borde acepta `0x01`–`0x03`; el nodo, `0x10`–`0x11`). | `type_errors` |
| 7 | `bad_length` | El tamaño de la carga útil no es el del tipo. | `length_errors` |
| 8 | `invalid_field` | Un campo reservado no es 0 o un campo enumerado está fuera de rango (`led_state` > 3, `event_code` fuera de 1–7, `host_state` > 3, bits reservados de `inputs` o `flags`). | `field_errors` |

El CRC se comprueba **antes** que la versión y el tipo para que un byte corrompido en la cabecera
se cuente como error de CRC y no como versión o tipo desconocidos. Una trama del sentido contrario
(por ejemplo, un eco) se rechaza como `unknown_type`.

Los contadores saturan en su valor máximo; no desbordan.

`vectors/pedal-frames.json` contiene, para cada caso de `invalid`, los bytes en el cable, el
motivo esperado y el contador; y en `streams`, secuencias de bytes con la lista esperada de tramas
aceptadas y rechazos (resincronización tras empezar a mitad de trama, ruido, cola inacabada).

## 6. Número de secuencia `seq`

- Un contador u16 por emisor, **compartido por todos los tipos de trama** de ese emisor.
- Tras un reinicio empieza en 0 y aumenta en 1 por trama emitida. De 65535 pasa a 0 (desborde
  normal: **no** indica pérdida).
- Seguimiento en el receptor, con `delta = (seq − último_seq) mod 2^16`:

| Situación | Efecto |
|---|---|
| Primera trama aceptada desde que se abrió el enlace | Inicializa el seguimiento. |
| Trama `HELLO` | Reinicia el seguimiento con su `seq` (anuncia un posible reinicio del nodo); no cuenta pérdida ni anomalía. |
| `delta` = 1 | Normal. |
| 2 ≤ `delta` ≤ 32767 | `frames_lost` += `delta` − 1. |
| `delta` = 0 o `delta` ≥ 32768 | `seq_anomalies` += 1 (repetición o salto hacia atrás). |

En todos los casos la trama **se procesa**: `seq` solo alimenta contadores.

`último_seq` pasa a valer el `seq` de **cada trama aceptada**, también cuando esa trama se contó
como anomalía. Tras un salto atrás, el seguimiento continúa desde el nuevo valor: la secuencia
100, 50, 51, 52 cuenta una anomalía y ninguna pérdida; 100, 50, 53 cuenta una anomalía y dos
tramas perdidas. Las tramas rechazadas (sección 5) no tocan el seguimiento.

Casos de prueba en `seq_tracking` de `vectors/pedal-frames.json` (desborde sin pérdida, pérdida a
través del desborde, repetición, salto atrás, reinicio anunciado por `HELLO`, el mayor salto
adelante, el menor salto atrás, y continuación tras una anomalía: `anomaly_then_consecutive`,
`repeated_then_next`, `loss_after_anomaly`).

El nodo no está obligado a seguir el `seq` del borde.

## 7. `uptime_ms`

- u32, milisegundos desde el arranque del nodo. Desborda cada 2^32 ms (unos 49,7 días) y vuelve
  a 0.
- El tiempo transcurrido entre dos tramas es `(actual − anterior) mod 2^32`. Casos en
  `uptime_elapsed` de los vectores (incluye `0xFFFFFFFF → 0`).
- El equipo de borde **no** usa `uptime_ms` como hora absoluta ni para ordenar: marca cada trama
  con su propio reloj monótono al recibirla. Una disminución de `uptime_ms` no se interpreta por
  sí sola como reinicio; el reinicio lo anuncian `HELLO` y `EVENT boot`.

## 8. Comportamiento del nodo (normativo para el firmware)

### 8.1 Muestreo y antirrebote

Las tres entradas se muestrean cada 1 ms.

| Entrada | Activación | Liberación |
|---|---|---|
| Embrague | tras 5 muestras consecutivas pisado (5 ms) | tras 5 muestras consecutivas suelto (5 ms) |
| Auxiliar | tras 5 muestras consecutivas pisado (5 ms) | tras 5 muestras consecutivas suelto (5 ms) |
| Parada | en la **primera** muestra con la línea abierta | tras 50 muestras consecutivas con la línea cerrada (50 ms) |

**Falla segura.** El botón de parada es de contacto normalmente cerrado. Línea abierta (botón
pulsado o cable cortado; con un solo contacto no se pueden distinguir) ⇒ `stop_asserted`.

### 8.2 Arranque

1. Estado inicial: `stop_asserted` = 1 (la parada debe «ganarse» la liberación con 50 ms de línea
   cerrada), embrague y auxiliar sueltos, `host_timeout` = 1, `watchdog_reset` según la causa del
   reinicio.
2. Primera trama: `HELLO` con `seq` = 0.
3. Segunda trama: `EVENT` con `event_code` = `boot`, `seq` = 1 e `inputs` = `0x02`.
4. A partir de ahí, `STATUS` cada 20 ms (50 Hz).
5. Si la línea de parada está cerrada, a los 50 ms se emite `EVENT stop_released`.

### 8.3 Emisión

- `STATUS`: cada 20 ms nominales, siempre, pase lo que pase con el enlace de vuelta.
- `EVENT`: en el mismo milisegundo en que el antirrebote confirma un cambio. Si varias entradas
  cambian en el mismo milisegundo se emite un `EVENT` por cada una, en el orden parada, embrague,
  auxiliar; el campo `inputs` de cada uno refleja el estado tras **ese** evento.
- `HELLO`: al arrancar y en respuesta a cada `HELLO_REQ` válido.
- Una pérdida de un `EVENT` no deja al borde con un estado erróneo: el siguiente `STATUS` (como
  máximo 20 ms después) lleva el nivel de todas las entradas.

### 8.4 Latido del equipo de borde y LED

- El nodo activa `host_timeout` cuando pasan 500 ms sin un `HOST_HEARTBEAT` válido y lo desactiva
  al recibir el siguiente válido. Mientras `host_timeout` está activo, el nodo trata el
  `host_state` como `idle` a efectos del LED.
- Regla del LED (se evalúa en este orden):

| Condición | `led_state` |
|---|---|
| `stop_asserted`, o `host_timeout`, o `host_state` = `fault` | 3 `stopped_or_fault` |
| `host_state` = `idle` | 0 `off` |
| `clutch_pressed` y `host_state` = `session_active` | 2 `engaged` |
| en otro caso (`session_active` con el embrague suelto, o `paused`) | 1 `idle` |

El nodo **no** toma decisiones de seguridad a partir del `host_state`: solo gobierna el LED. La
parada y el embrague los aplica el equipo de borde.

## 9. Comportamiento del equipo de borde (normativo para `starkpel-hid` y el runtime)

### 9.1 Latido y saludo

- Envía `HOST_HEARTBEAT` al menos a 5 Hz (valor por defecto recomendado: cada 100 ms) con el
  `host_state` derivado del estado del supervisor:

| Estado del supervisor | `host_state` |
|---|---|
| `idle`, `ready` | 0 `idle` |
| `active`, `degraded` | 1 `session_active` |
| `paused`, `stopped` | 2 `paused` |
| `fault` | 3 `fault` |

- Envía `HELLO_REQ` al abrir el enlace y, mientras no tenga un `HELLO` aceptado, lo repite cada
  segundo.

### 9.2 Periférico perdido

- El periférico está **conectado** si se aceptó un `STATUS` en los últimos 100 ms. Solo `STATUS`
  renueva ese plazo; `EVENT` y `HELLO` no.
- Sin `STATUS` válido durante más de 100 ms ⇒ **periférico perdido** ⇒ las entradas efectivas
  pasan a: `connected` = false, `clutch_pressed` = false, `stop_asserted` = true,
  `aux_pressed` = false. Es el mismo estado que al abrir el enlace, antes del primer `STATUS`.
- El periférico vuelve a estar conectado con el siguiente `STATUS` aceptado; las entradas
  efectivas son las de esa trama.
- Mientras está conectado, un `EVENT` aceptado actualiza de inmediato las entradas efectivas con
  su campo `inputs`. Mientras está perdido, un `EVENT` se cuenta pero no cambia las entradas
  efectivas.
- Una trama rechazada nunca cambia las entradas efectivas ni renueva el plazo. En particular, un
  nodo con una versión de protocolo desconocida equivale a un periférico perdido (parada activa).

El estado resultante es el objeto `peripheral-state` (esquema homónimo): entradas efectivas,
`flags` y `led_state` de la última trama aceptada, `last_seq`, `last_uptime_ms`, identidad de
`HELLO` y contadores.

### 9.3 Pedal auxiliar: pulsación corta y pulsación larga

El firmware **solo informa el nivel** `aux_pressed` (y los eventos `aux_down` / `aux_up`).
Distinguir la pulsación corta de la larga es responsabilidad del **runtime**, que mide la
duración con su contador de pasos fijos (no con `uptime_ms`):

- Umbral: `aux_long_press_ms` = 600 ms por defecto (objetivo de diseño provisional; el valor en
  vigor se anuncia en `hello.inputs.aux_long_press_ms` del protocolo WebSocket). En pasos:
  `ceil(aux_long_press_ms × tick_rate_hz / 1000)` (72 pasos a 120 Hz).
- **Pulsación corta**: `aux_pressed` vuelve a falso antes de alcanzar el umbral. Al soltar, el
  runtime genera la orden `set_tool` con la herramienta siguiente de `tools_enabled` de la
  plantilla (orden canónico `navigate, clip, measure, annotate, retract, resect, incise`, cíclico).
- **Pulsación larga**: `aux_pressed` se mantiene hasta alcanzar el umbral. En ese paso, sin
  esperar a que se suelte, el runtime genera la orden `arm_tool` con la herramienta activa si es
  destructiva (`resect` o `incise`) y está desarmada; en otro caso la pulsación larga no tiene
  efecto. Al soltar después no ocurre nada más.
- La pulsación se **cancela** (no genera ninguna orden) si mientras dura se pierde el periférico
  o se activa la parada.
- Las órdenes generadas tienen origen `pedal`, se evalúan con las mismas precondiciones que
  cualquier otra orden (`specs/ws-protocol.md`, sección 7) y quedan en el registro de sesión.
- El embrague no interviene: el auxiliar actúa con el embrague pisado o suelto.

La misma regla se aplica cuando el periférico es simulado (mensajes `peripheral_state` por
WebSocket o guion de entrada).

## 10. Casos límite

| Caso | Comportamiento exigido |
|---|---|
| `seq` pasa de 65535 a 0 | Normal; no se cuenta pérdida. |
| `uptime_ms` pasa de `0xFFFFFFFF` a 0 | Normal; el tiempo transcurrido se calcula módulo 2^32. |
| Trama truncada (se pierde la cola y el delimitador de la siguiente la cierra) | Rechazo `cobs_error`, `too_short` o `crc_mismatch` según los bytes; la siguiente trama completa se acepta. |
| El receptor empieza a escuchar a mitad de trama | El fragmento se rechaza; se resincroniza en el siguiente delimitador. |
| Ruido sin delimitador | Mientras no llegue un delimitador no se informa nada. Al llegar, un único rechazo `overflow` si el tramo superó 32 bytes (sea cual sea su longitud); se resincroniza ahí. |
| Exactamente 32 bytes entre delimitadores | No es `overflow`; se clasifica por su contenido (vector `garbage_32_bytes`: `crc_mismatch`). |
| Trama COBS con un `0x00` y además un bloque incompleto | Solo fuera del enlace serie (el delimitador parte la trama): `zero_in_data`, el primer defecto en orden de bytes. |
| Trama aceptada tras una anomalía de `seq` | El seguimiento continúa desde el `seq` de la trama que causó la anomalía. |
| Un byte del CRC vale `0x00` | Caso normal: COBS lo elimina del cable (vectores `status_crc_low_byte_zero` y `status_crc_high_byte_zero`). |
| CRC en orden *big-endian* o calculado con valor inicial 0 | `crc_mismatch` (vectores `status_crc_stored_big_endian`, `status_crc_computed_with_zero_init`). |
| Versión desconocida con CRC válido | `unknown_version`; el contenido no se interpreta. |
| Tipo desconocido | `unknown_type`, aunque el tamaño tampoco coincida con ningún tipo. |
| Bits o bytes reservados distintos de 0 | `invalid_field`; la trama se descarta entera. |
| Delimitadores repetidos | Se ignoran; no cuentan como error. |
| Reinicio del nodo durante una sesión | `HELLO` + `EVENT boot` con `stop_asserted`; el supervisor pasa a `stopped` hasta `stop_released`. |

## 11. Versiones

- `proto_version` identifica el formato completo de la trama. Cualquier cambio de formato (campos,
  tamaños, significado de bits reservados, tipos nuevos que un receptor v1 deba entender) exige un
  valor nuevo.
- Un receptor v1 descarta y cuenta las tramas de otra versión; no intenta interpretarlas.
- La versión de firmware (`HELLO`) es independiente de la versión de protocolo.

## Decisiones del contrato

El brief (sección 8.2) deja sin definir los puntos siguientes. Se eligió la interpretación más
segura y se registran aquí para que firmware y borde coincidan:

1. **Límite de recepción de 32 bytes** entre delimitadores y rechazo único `overflow`.
2. **Orden de las comprobaciones** de la sección 5 (CRC antes que versión y tipo; tipo antes que
   tamaño).
3. **Rechazo `invalid_field`**: bits y bytes reservados distintos de cero, o enumerados fuera de
   rango, hacen descartar la trama. Consecuencia buscada: un nodo que use bits reservados sin
   cambiar `proto_version` se trata como periférico perdido (parada activa).
4. **Solo `STATUS` renueva el plazo de 100 ms**; un `EVENT` no reconecta un periférico perdido.
5. **`HELLO` reinicia el seguimiento de `seq`**; los saltos de 32768 o más se cuentan como
   anomalía, no como pérdida.
6. **Secuencia de arranque** `HELLO` (`seq` 0), `EVENT boot` (`seq` 1) y parada activa hasta 50 ms
   de línea cerrada.
7. **Regla del LED** y tratamiento de `host_state` como `idle` durante `host_timeout`.
8. **Correspondencia supervisor → `host_state`** de la sección 9.1.
9. **Pulsación corta/larga del auxiliar en el runtime**, disparo de la larga al cruzar el umbral,
   cancelación por parada o pérdida, y origen `pedal` de las órdenes generadas.
10. **Parámetros de UART**: el contrato no los fija. Supuesto para el puerto de referencia:
    115200 baudios, 8N1, sin control de flujo (por validar con el hardware elegido).
11. **El rechazo `overflow` se cuenta al llegar el delimitador** que cierra el tramo, una vez por
    tramo; un tramo sin delimitador no produce ningún rechazo (sección 3.3). Un receptor que
    contara al recibir el byte 33 daría otro resultado con un flujo que termina sin delimitador.
12. **Precedencia de errores COBS**: primer defecto en orden de bytes (sección 3.2).
13. **`último_seq` se actualiza con toda trama aceptada**, incluida la que causó una anomalía
    (sección 6).

## Límites / no implementado

- No hay acuse de recibo ni retransmisión: la redundancia la da el `STATUS` periódico.
- No hay autenticación ni cifrado del enlace serie (enlace local cableado; supuesto por validar).
- El protocolo no transporta los contadores internos del nodo.
- Un botón de parada con un solo contacto no distingue pulsación de cable cortado.
