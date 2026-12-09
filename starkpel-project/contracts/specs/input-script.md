# Guion de entrada sintética (v1)

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Un guion de entrada describe, como datos, una secuencia de manos, cambios del periférico y
órdenes. El adaptador de entrada por guion del runtime lo convierte en cuadros de manos (con el
modelo de mano sintética de `vectors/hand-poses.json`), en cambios del periférico simulado y en
órdenes de origen `script`. Sirve para demostraciones y pruebas reproducibles sin hardware.

Esquema: `jsonschema/input-script.schema.json`.

## 1. Estructura

| Campo | Descripción |
|---|---|
| `script_format` | 1. |
| `name`, `description` | Identificador y propósito. |
| `hand_frame_rate_hz` | Tasa de generación de cuadros de manos (10 a 240). |
| `duration_ms` | Duración del guion. Ningún paso es posterior. |
| `steps[]` | Pasos, en orden no decreciente de `t_ms`. Los de igual `t_ms` se aplican en el orden de la lista. |

Tipos de paso (`action`):

| `action` | Campos | Efecto |
|---|---|---|
| `hand_pose` | `hand`, `pose` (`open`, `pinch`, `fist`, `point`, `flat`), `position`, `orientation`?, `interpolation` (`step`, `linear`, `smoothstep`), `confidence`? | Fotograma clave de una mano. |
| `hand_remove` | `hand` | La mano desaparece desde ese instante hasta su siguiente `hand_pose` (simula pérdida de seguimiento). |
| `peripheral` | `clutch`?, `stop`?, `aux`?, `connected`? (al menos uno) | Cambio del periférico simulado; los miembros ausentes conservan su valor. |
| `command` | `command` (`runtime-command`) | Orden emitida en ese instante. |
| `open_session` | `operator_index` | Atajo: emite `confirm_case_identity` (con los identificadores del caso cargado), `set_operator` (con el usuario en esa posición de `authorized_users`) y `start_session`, como órdenes normales. |

## 2. Tiempo

- `t_ms` cuenta desde el inicio del guion. El inicio corresponde al valor del contador de pasos
  fijos en el momento en que el runtime arranca el guion (`tick_0`).
- Un paso con tiempo `t_ms` se aplica en el paso fijo
  `tick_0 + ceil(t_ms × tick_rate_hz / 1000)`.
- El cuadro de manos número `k` (`k` = 0, 1, 2…) corresponde al tiempo
  `t_k = k × 1000 / hand_frame_rate_hz` ms y se genera mientras `t_k` ≤ `duration_ms`. Se aplica
  en `tick_0 + ceil(k × tick_rate_hz / hand_frame_rate_hz)`. Estas divisiones se hacen con
  aritmética entera exacta.
- Cada cuadro lleva `frame_id` = `k`, `source` = `sim.script` y `t_capture_ns` = instante del
  runtime correspondiente a `t_k`.
- Se genera un cuadro en cada `t_k` aunque no haya manos (`hands` vacío).

## 3. Manos

Cada mano (`left`, `right`) tiene su propia pista de fotogramas clave.

- Antes de su primer `hand_pose`, y entre un `hand_remove` y el siguiente `hand_pose`, la mano
  está **ausente**.
- El primer `hand_pose` de una pista (o el primero tras un `hand_remove`) hace aparecer la mano
  en `t_ms` con esa pose; su `interpolation` no se usa.
- Entre un fotograma clave `A` (en `t_A`) y el siguiente `B` (en `t_B`) de la misma mano, con
  `u = (t − t_A) / (t_B − t_A)`:

| `interpolation` de `B` | Estado en `t_A ≤ t < t_B` |
|---|---|
| `step` | El de `A`; en `t_B` salta a `B`. |
| `linear` | Mezcla con peso `u`. |
| `smoothstep` | Mezcla con peso `3u² − 2u³`. |

- La mezcla con peso `w` se hace sobre tres cosas por separado:
  - articulaciones **canónicas** de la pose: interpolación lineal articulación por articulación
    entre las de `A` y las de `B` (para la mano izquierda, tras reflejar; véase
    `specs/coordinate-frames.md`, sección 8.3);
  - `position`: interpolación lineal;
  - `orientation`: interpolación esférica por el arco más corto (si el producto escalar de los
    cuaterniones es negativo se cambia el signo de uno), con el resultado normalizado.
- Posición final de cada articulación: `p + rotate(q, canónica[i])`.
- `orientation` por defecto: identidad `[0, 0, 0, 1]` (palma hacia abajo, dedos hacia −Z).
- `confidence` se aplica desde su fotograma clave en adelante, sin interpolar; por defecto 1.
- Después del último fotograma clave de una mano, esta conserva ese estado hasta el final del
  guion o hasta un `hand_remove`.
- Dos fotogramas clave de la misma mano con el mismo `t_ms`: vale el último de la lista.
- En cada cuadro, las manos presentes se listan con `left` antes que `right`.

## 4. Periférico

- Estado inicial: conectado, embrague suelto, parada inactiva, auxiliar suelto.
- Cada paso `peripheral` cambia los miembros que nombra (`clutch` → `clutch_pressed`, `stop` →
  `stop_asserted`, `aux` → `aux_pressed`, `connected`). El runtime aplica después la regla de
  falla segura: con `connected` = false, embrague y auxiliar sueltos y parada activa.
- El runtime distingue la pulsación corta y la larga del auxiliar igual que con el nodo real
  (`specs/pedal-protocol.md`, sección 9.3): una pulsación larga se guioniza como `aux` = true
  seguido de `aux` = false al menos `aux_long_press_ms` después.
- Si el runtime no usa el periférico por guion (por ejemplo, usa un nodo real o simulado por el
  enlace serie), los pasos `peripheral` se ignoran con un aviso en el registro del runtime.
- Al terminar el guion, el periférico conserva su último estado. Un guion bien formado termina
  con el embrague suelto.

## 5. Órdenes

- Un paso `command` emite la orden con origen `script`; se evalúa, se responde y se registra como
  cualquier otra (`specs/ws-protocol.md`, sección 7.4).
- `open_session` existe para ejecuciones desatendidas en las que el caso y el permiso solo se
  conocen al ejecutar. Si una de sus tres órdenes se rechaza, las siguientes se emiten igual y se
  rechazan a su vez.

## 6. Restricciones que el esquema no expresa

1. `steps` está en orden no decreciente de `t_ms`.
2. Ningún `t_ms` supera `duration_ms`.
3. Un guion que no cumple 1 o 2 se rechaza entero antes de empezar.

## 7. Determinismo

Con el mismo guion, el mismo binario y la misma arquitectura, los cuadros generados son
idénticos. Entre implementaciones distintas (por ejemplo, el runtime en Rust y un generador en
TypeScript) las posiciones pueden diferir en el último bit; una comparación entre ellas debe
usar una tolerancia (10⁻⁶ m).

## Decisiones del contrato

1. Regla de conversión de `t_ms` y de los cuadros a pasos fijos (redondeo hacia arriba, con
   aritmética entera).
2. Interpolación por separado de pose canónica, posición y orientación.
3. Paso `hand_remove` y paso `open_session`, que el encargo original no nombraba.
4. El periférico conserva su último estado al terminar el guion.

## Límites / no implementado

- La mano sintética es un modelo paramétrico simple: no reproduce el temblor ni la cinemática
  real de una mano. Un guion no sustituye a las pruebas con usuarios.
- El guion no modela ruido del sensor; el ruido, si se quiere, lo añade el arnés de pruebas.
