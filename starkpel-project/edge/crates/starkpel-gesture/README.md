# starkpel-gesture

> Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Filtrado de manos, rasgos de la mano, reconocedores de gestos y máquina de interacción del
runtime de borde. Corresponde a `edge/crates/starkpel-gesture` en `docs/05-arquitectura.md` y a
las secciones 7.1 a 7.5 de `docs/07-borde-tiempo-real.md`.

## Propósito

Convertir los `hand_frame` del contrato (26 articulaciones por mano) y el estado del periférico
(embrague, parada, auxiliar) en:

- eventos `gesture_event` del contrato (`start`, `update` y exactamente un `end` por gesto);
- acciones de alto nivel tipadas para el runtime (mover el modelo, plano de corte, agarre de
  tejido, trazo de resección, barrido de hoja, punto de medida, anotación, peticiones del
  pedal auxiliar, cambios de armado, parada por palma abierta, pérdida de seguimiento);
- registros de puntería para la hipótesis H3 (solo registra; no cambia el comportamiento).

El crate es puro y determinista: no tiene reloj propio, hilos ni E/S. El tiempo llega por
`t_capture_ns` de las tramas (filtro 1€) y por el número de tick de cada paso (permanencias,
temporizadores y umbral del pedal se cuentan en ticks). Las mismas entradas en el mismo orden
producen las mismas salidas (probado en `tests/robustness.rs`).

Relación con la documentación: RNF-71 y RNF-75 (`docs/02-requisitos-no-funcionales.md`),
RC-54 (`docs/03-consideraciones-clinicas.md`), casos de uso UC-11 a UC-15 y UC-17 y pruebas
PT-GES-01 y PT-GES-02 (`docs/11-trazabilidad.md`).

## Cómo compilar y probar

Desde `edge/`:

```sh
cargo build -p starkpel-gesture --release
cargo test -p starkpel-gesture
cargo clippy -p starkpel-gesture --all-targets -- -D warnings
cargo fmt -p starkpel-gesture -- --check
# Medidas bajo demanda (imprimen cifras):
cargo test -p starkpel-gesture --test filter lag -- --nocapture
cargo test -p starkpel-gesture --release --test timing -- --ignored --nocapture
```

Las pruebas no usan red ni puertos, usan semillas fijas (`ChaCha8Rng`) y las poses compartidas de
`contracts/vectors/hand-poses.json` (a través de `starkpel_core::synth_hand`). Los eventos se
validan con `Validate` y con `contracts/jsonschema/gesture-event.schema.json`.

| Archivo de pruebas | Qué comprueba |
|---|---|
| `tests/filter.rs` | Escalón, ruido constante con semilla (reducción de varianza, sesgo), intervalos irregulares contra una implementación de referencia independiente, `dt` cero y negativo, retardo con `beta` 0,05 y 10 |
| `tests/features.rs` | Poses canónicas a cada lado de cada umbral; invariancia a traslación y rotación rígidas y a la reflexión izquierda/derecha |
| `tests/recognizers.rs` | Transiciones interpoladas con ruido sin parpadeo (inicios = transiciones reales), permanencia de entrada y de salida exacta, emparejamiento `start`/`end` en secuencias aleatorias con pérdidas de seguimiento, pinza a dos manos |
| `tests/arming.rs` | Herramientas destructivas sin armar no actúan; pulsación corta y larga exactamente en el umbral; todas las causas de desarme |
| `tests/engine.rs` | Sin embrague no hay acciones; soltar el embrague termina el agarre; la parada cancela; palma abierta pide parada; pinza a dos manos reproduce escala y rotación; geometría de resección y de barrido; escalado de movimiento exacto; medida con ajuste a superficie y métricas; pérdida de seguimiento sin reanudación |
| `tests/robustness.rs` | Determinismo; tramas hostiles (NaN, cero, tres o manos repetidas, tiempo hacia atrás, ticks hacia atrás, coordenadas enormes, confianza fuera de rango, tramas del futuro o viejas, identificadores fuera de 53 bits) sin pánico y con eventos válidos y emparejados |
| `tests/safety.rs` | Seguridad de la interacción: una pinza sostenida floja (en la banda de histéresis) no vuelve a empezar tras `cancel_all` ni tras readquirir la mano; un neutro visto antes de una pérdida no cuenta después; desarme por pérdida de seguimiento; compuerta del supervisor; riesgo pendiente; `set_tool` con la misma herramienta; estado inicial del periférico; secuencias aleatorias (12 semillas) con órdenes, compuerta, periférico y poses que comprueban los invariantes (ninguna acción sin `acting`, ninguna destructiva sin armar o con riesgo pendiente, nada abierto tras desarmar, determinismo) |
| `tests/timing.rs` | Coste de un paso (ignorada por defecto) |

## API pública (resumen)

- `InteractionEngine::new(GestureConfig) -> Result<_, ConfigError>`; herramienta inicial
  `navigate`, todas las herramientas habilitadas.
- `InteractionEngine::step(&StepInput) -> StepOutput`, una vez por tick.
  `StepInput { tick, frames: &[TimedFrame { frame, t_ingress_ns }], peripheral, gate:
  RuntimeGate { session_active, supervisor_allows, risk_pending }, proximity:
  Option<&dyn ProximityQuery> }`. `StepOutput { gesture_events, actions, targeting }`.
- Órdenes aceptadas por el runtime (devuelven `StepOutput`): `set_tool` (termina las acciones
  con `tool_changed` y desarma, también si la herramienta es la misma, como pide la tabla de
  órdenes de `ws-protocol`), `arm(tool, cause)` (`Result`, con `ArmError::NotActiveTool` y
  `ArmError::PeripheralNotReady`; antes del primer `step` el periférico se considera perdido y
  `arm` se rechaza), `disarm(cause)`, `cancel_all`. Ajustes: `set_tools_enabled`, `set_rehearsal_motion_scale`, `set_target`.
- Consultas: `tool`, `armed`, `interaction_enabled`, `tracking_state`, `tracker` (estado y
  contadores de rechazos), `features`, `filtered_hands`, `active_gestures`, `cursor`,
  `metrics`, `active_action_count`, `last_tick`.
- `Action`: `ModelManipulation { id, phase, source, pivot, transform }` (`transform` es el cambio
  desde `begin`, `Similarity` de `starkpel_core::math`), `ClipPlane`, `TissueGrab { anchor,
  target }`, `ResectStroke { capsule: Capsule { a, b, radius_m } }`, `BladeSweep { blade, swept:
  Option<BladeQuad> }`, `PlaceMeasurePoint`, `PlaceAnnotation`, `NextTool { current, next }`,
  `ArmActiveTool { tool }`, `Arming(ToolArming)`, `Halt { hand }`, `TrackingLost { hand }`,
  `CancelAll { reason }`. Las continuas pasan por `ActionPhase::Begin`, `Update` y un único
  `End { reason: ActionEndReason, outcome: ActionOutcome }`.
- `ProximityQuery` (lo implementa el runtime sobre la escena):
  `fn closest_point(&self, p: Vec3) -> Option<SurfaceHit { point, distance_m }>`. Se incluyen
  implementaciones para `Plane3` y `SphereSurface` (pruebas y calibración).
- `TargetingRecord::to_metric_samples()` produce `metric_sample` válidos con los nombres de
  `docs/07` 7.5 y `docs/12`: `pointing.time_to_confirm` (s), `pointing.cancellations` (count),
  `pointing.snap_distance`, `pointing.error_norm`, `pointing.tremor_rms` y
  `pointing.confirm_jitter` (m).
- Piezas sueltas: `OneEuroFilter` (escalar y vectorial), `HandFeatures::compute`,
  `RecognizerConfig::{enters, holds}`, `AuxPressDetector`, `next_tool`.

## Decisiones

1. **Filtro 1€** (Casiez, Roussel y Vogel, CHI 2012): `alpha = r / (r + 1)` con
   `r = 2π·fc·dt`; la derivada se calcula contra el valor filtrado anterior y se filtra a
   `d_cutoff`. Muestras no finitas, con el mismo instante o anteriores se ignoran (no hay NaN con
   `dt` cero o negativo). Se filtra cada articulación por separado.
2. **`beta` por defecto = 10 (Hz por m/s), no 0,05** como propone `docs/07` (sección 7.1). Con
   posiciones en metros y velocidades de mano de 0,05 a 0,5 m/s, `beta = 0,05` apenas sube la
   frecuencia de corte y el retardo es grande (cifras medidas abajo). Es un valor inicial por
   calibrar; se informa a quien mantiene `docs/07`.
3. **Seguimiento por mano**: validación (finitud, rango de coordenadas, escala de mano
   plausible), frescura (`t_ingress − t_capture` ≤ 50 ms; tampoco se aceptan tramas del futuro
   más allá de ese margen), orden (`t_capture` estrictamente creciente), compuerta de confianza
   con histéresis (entrada 0,70, salida 0,50), plausibilidad (≤ 8 m/s por articulación), y
   estados `lost` (12 ticks sin observación válida), `recovering` y `tracked` (36 ticks tras la
   recuperación). Si una trama trae dos manos con la misma lateralidad, esa mano se ignora en
   esa trama (rechazo `duplicate`).
4. **Rasgos normalizados por la escala de la mano** (media de las distancias muñeca–nudillos;
   0,0925 m en la mano canónica). Las aperturas se comparan en unidades relativas, así los
   umbrales sirven para manos de distinto tamaño. Los umbrales de `docs/07` en metros se han
   convertido dividiendo por 0,0925 m (0,015 m → 0,16; 0,030 m → 0,32; 0,080 m → 0,86;
   0,095 m → 1,03). `flat_hand` añade una condición de planitud (desviación típica de las
   articulaciones de los dedos largos respecto al plano de la palma, relativa a la escala), que
   separa la mano plana de una mano a medio cerrar.
5. **Permanencia en ticks entre observaciones frescas**: un reconocedor solo se evalúa en los
   ticks en que su mano tiene una observación nueva aceptada. «Permanencia de entrada N» significa
   que la condición se observa en el tick T y sigue cumpliéndose en el tick T+N (el `start` sale en
   T+N); igual para la salida. Prioridad `pinch > point > grab > flat_hand > open_palm`; un gesto
   por mano. Mientras la mano está en `recovering` no empieza ningún gesto.
6. **Pinza a dos manos** solo con la herramienta `navigate` (si no, son dos pinzas
   independientes) y con los puntos de pinza separados al menos 2 cm. Al empezar termina las dos
   pinzas con `superseded`. Escala = separación / separación inicial (1 en el `start`), rotación
   = arco más corto entre el eje inicial (izquierda → derecha) y el actual, traslación =
   desplazamiento del punto medio. Si se cambia de herramienta termina con `cancelled`.
7. **Inicio deliberado** (RC-54 y regla de `docs/07` 7.5): una acción solo empieza en el `start`
   de un gesto observado con la interacción habilitada y formado por un movimiento observado. Un
   gesto ya sostenido al (re)adquirir la mano, al pulsar el embrague o tras `cancel_all` no actúa
   hasta que se suelta y se vuelve a formar. «Soltar» significa salir de la condición de
   mantenimiento (pasar el umbral de salida), no solo de la de entrada: una pose sostenida floja
   dentro de la banda de histéresis sigue siendo la misma pose. Recuperar el seguimiento nunca
   reanuda nada.
8. **Midas touch**: `acting` = sesión activa ∧ supervisor en `active`/`degraded` ∧ periférico
   conectado ∧ embrague ∧ ¬parada (igual que el campo `acting` del contrato). Los gestos se
   reconocen siempre; las acciones no. Cada tick sin `acting` termina todas las acciones en curso
   con la causa de mayor prioridad: `peripheral_lost` > `stop_asserted` > `clutch_released` >
   `gate_closed`. La parada y la pérdida del periférico emiten además `CancelAll`. Hasta el
   primer `step` el motor toma como estado del periférico el de pérdida
   (`PeripheralInputs::DISCONNECTED`), como pide `pedal-protocol` 9.2 para el estado anterior
   al primer `STATUS`.
9. **Resultado al terminar**: `released` confirma; `clutch_released` confirma salvo el trazo de
   resección (se descarta); `superseded` confirma la navegación; cualquier otra causa descarta.
   «Descartar» se refiere al efecto pendiente (el trazo de resección no se aplica, el objetivo de
   retracción vuelve a reposo); lo ya aplicado tick a tick (pose del modelo, plano de corte,
   cuadriláteros de incisión) se queda y deshacerlo es una orden del runtime.
10. **Herramientas** (tabla de `docs/07` 7.5): `navigate` agarre → traslación y rotación del
    modelo alrededor de la palma, pinza a dos manos → escala, rotación y traslación alrededor del
    punto medio inicial; `clip` mano plana → plano por la palma con la normal de la palma;
    `measure` y `annotate` señalar apunta (cursor = punta del índice escalada y ajustada a la
    superficie), la pinza coloca; `retract` agarre o pinza, una por mano, objetivo = ancla +
    `motion_scale` × desplazamiento; `resect` pinza → cápsula entre el punto de pinza inicial y el
    actual escalado, aplicada solo al soltar; `incise` mano plana → hoja en el borde cubital
    (metacarpiano–punta del meñique) y un cuadrilátero barrido cada vez que la hoja se mueve al
    menos 0,5 mm. `docs/07` describe la resección como una esfera en la pinza; el encargo pide una
    cápsula entre dos posiciones y se ha seguido el encargo (la cápsula de longitud cero es la
    esfera).
11. **Colocar al apuntar**: mover la mano de señalar a pinzar arrastra la punta del índice, así
    que el punto colocado es el cursor de 12 ticks antes de que terminara el gesto de señalar
    (`aim_lookback_ticks`), si ese gesto terminó como mucho 24 ticks antes (`aim_link_ticks`); si
    no, se usa el punto de pinza ajustado. Supuesto por validar con usuarios.
12. **Armado repartido con el runtime**: el contrato (`pedal-protocol` 9.3 y `ws-protocol` 6.1)
    dice que las órdenes del pedal tienen origen `pedal` y que el runtime las evalúa con las mismas
    precondiciones que las de los clientes. Por eso el motor solo pide (`NextTool`,
    `ArmActiveTool`) y el runtime confirma con `set_tool` y `arm`. `set_tool` siempre cancela
    y desarma, aunque la herramienta pedida sea la activa. Los desarmes que detecta el
    propio motor (parada, periférico perdido, pérdida de seguimiento, embrague suelto durante
    `disarm_after_clutch_released_ms`) y los que causa una orden (`set_tool`, `disarm`) salen como
    `Action::Arming`. El temporizador del embrague cuenta desde el más tardío de soltar el
    embrague y armar.
13. **Umbral del pedal auxiliar**: `N = ceil(aux_long_press_ms × tick_rate_hz / 1000)` (72 a
    600 ms y 120 Hz). Una pulsación observada por primera vez en el tick `t0` es larga si el pedal
    sigue pulsado en `t0 + N` (se informa en ese tick, sin esperar a soltar); si en `t0 + N` ya se
    observa suelto, es corta. El contrato no dice de qué lado cae el umbral exacto; esta es la
    lectura elegida. Al arrancar, o tras una cancelación por parada o desconexión, hay que observar
    el pedal suelto antes de que cuente una pulsación.
14. **Pérdida de seguimiento**: una mano perdida termina sus acciones con `tracking_lost`
    (descartadas) y, si actuaba, emite `TrackingLost { hand: Some(..) }` y desarma. Con el embrague
    pulsado y ninguna mano seguida se emite `TrackingLost { hand: None }` una vez (por flanco) y se
    desarma.
15. **Palma abierta con embrague** (`user_request`): `Halt` una vez por gesto y pulsación del
    embrague; termina las acciones en curso con `user_halt`. No exige el inicio deliberado: pedir
    una parada es siempre del lado seguro.
16. **Ticks y tiempos** fuera de 53 bits: el tick se limita a 2^53 − 1 y las tramas con
    `frame_id` o `t_capture_ns` mayores se rechazan (`out_of_range`), para que todo evento emitido
    sea válido según el contrato. Un tick menor que el anterior se trata como el anterior.

## Valores por defecto

Todos son **valores iniciales por calibrar con usuarios** (objetivos de diseño provisionales,
RNF-71 y RNF-75) y configurables con `GestureConfig` (serializable; los campos no nombrados
toman su valor por defecto y los desconocidos se rechazan).

| Parámetro | Valor | Origen |
|---|---|---|
| 1€ `min_cutoff_hz` / `beta` / `d_cutoff_hz` | 1,0 Hz / 10 Hz·s/m / 1,0 Hz | `docs/07` 7.1, salvo `beta` (decisión 2) |
| Confianza entrada / salida | 0,70 / 0,50 | `docs/07` 7.1 |
| Edad máxima de trama | 50 ms | `docs/07` 7.1 |
| Velocidad máxima por articulación | 8 m/s | `docs/07` 7.1 |
| Mano perdida / recuperada | 12 / 36 ticks | `docs/07` 7.1 |
| Escala de mano admitida | 0,04 a 0,25 m | este crate |
| `pinch` entrada / salida (apertura relativa) | ≤ 0,16 / ≥ 0,32 | `docs/07` 7.3 convertido |
| `grab` (extensión de los cuatro dedos largos) | ≤ 0,50 / alguno ≥ 0,65 | `docs/07` 7.3 |
| `point` índice / resto | índice ≥ 0,90 y resto ≤ 0,50 / índice < 0,80 o alguno ≥ 0,65 | `docs/07` 7.3 |
| Dedos extendidos (`flat_hand`, `open_palm`) | ≥ 0,90 / alguno < 0,80 | `docs/07` 7.3 |
| `flat_hand` apertura relativa | ≤ 0,86 / > 1,03 | `docs/07` 7.3 convertido |
| `flat_hand` planitud relativa | ≤ 0,08 / > 0,12 | este crate |
| `open_palm` apertura relativa | ≥ 1,03 / < 0,86 | `docs/07` 7.3 convertido |
| Permanencia entrada / salida | `pinch`, `grab`, `point` 4 / 2; `flat_hand` 12 / 4; `open_palm` 24 / 4; `two_hand_pinch` 2 / 2 ticks | `docs/07` 7.3 |
| Separación mínima de la pinza a dos manos | 0,02 m | este crate |
| Fuerza de pinza 0 / 1 | apertura relativa 0,32 / 0,06 | este crate |
| Fuerza de agarre 0 / 1 | extensión de cada dedo largo 1,0 / 0,36 (media de los cuatro) | este crate |
| Paso | 120 Hz | `docs/07` (lazo de 120 Hz) |
| Pulsación larga del auxiliar | 600 ms (72 ticks) | `hello.inputs.aux_long_press_ms` |
| Desarme con el embrague suelto | 10 000 ms | ejemplo de `hello.inputs` |
| `motion_scale` navigate, clip, measure, annotate | 1,0 | este crate |
| `motion_scale` retract, resect, incise | 0,5 hasta que la plantilla fije `rehearsal.motion_scale` | este crate |
| Ajuste a superficie | 5 mm; activo en measure, annotate, retract | este crate |
| Radio de la cápsula de resección | 3 mm | este crate |
| Paso mínimo de la hoja | 0,5 mm | este crate |
| Enlace apuntar → colocar / retroceso del cursor | 24 / 12 ticks | este crate |
| Ventana de temblor y fluctuación | 12 ticks | `docs/07` 7.5 (`pointing.confirm_jitter`) |

## Cifras

Medido en este contenedor: 4 CPU (`nproc`), «Intel(R) Xeon(R) Processor» (`/proc/cpuinfo`),
`rustc 1.97.0`.

- Retardo en régimen de una rampa de velocidad constante, 120 Hz, `min_cutoff` 1 Hz,
  `d_cutoff` 1 Hz (`cargo test -p starkpel-gesture --test filter lag -- --nocapture`; cálculo
  determinista, no depende de la máquina):

  | Velocidad | `beta` = 0,05 | `beta` = 10 |
  |---|---|---|
  | 0,05 m/s | 7,6 mm | 2,0 mm |
  | 0,1 m/s | 14,6 mm | 2,9 mm |
  | 0,5 m/s | 58,0 mm | 6,0 mm |

- Con ruido gaussiano de 1 mm por eje sobre una posición fija, la varianza filtrada es menor del
  10 % de la de entrada (umbral comprobado en `tests/filter.rs`).
- Coste de un paso con dos manos (filtrado de 52 articulaciones, rasgos, reconocedores e
  interacción), compilación `release`, 20 000 pasos: 1,83 µs por paso en las tres ejecuciones
  de la revisión del 2026-12-12 (`cargo test -p starkpel-gesture --release --test timing --
  --ignored --nocapture`; la construcción anterior midió de 1,91 a 1,99 µs). Es una cifra de
  este contenedor, compartido con otros procesos, no del hardware objetivo.
- Pruebas de mutación manuales (revisión del 2026-12-12, en una copia del crate): 8 mutaciones
  de las comprobaciones de seguridad (quitar `acting` al empezar, quitar `supervisor_allows`,
  desarmar por pérdida de seguimiento solo con acción en curso, no reiniciar el inicio
  deliberado al readquirir, quitar el riesgo pendiente del armado, invertir la regla del
  embrague, cambiar `>=` por `>` en el pedal auxiliar, no terminar acciones con riesgo
  pendiente). Las pruebas anteriores detectaban 4 de 8; con `tests/safety.rs` se detectan las
  8, y también la reversión de cada una de las tres correcciones de seguridad de la revisión.

## Límites / no implementado

- Los umbrales y tiempos no se han calibrado con personas: solo con la mano sintética de
  `contracts/vectors/hand-poses.json` y ruido gaussiano. Las manos reales (oclusiones, tamaños,
  temblor real) pueden necesitar otros valores; validarlo es parte de la hipótesis H3.
- No hay simulación, escena ni consulta de superficie real: la resección, la incisión, la
  retracción y el plano de corte son peticiones; aplicarlas (y deshacerlas) es del runtime y de
  `starkpel-sim`/`starkpel-scene`. La consulta de proximidad la implementa el runtime.
- El motor no evalúa precondiciones de sesión ni de modo (plantilla, `tools_enabled` real,
  `rehearsal.allowed`): las recibe hechas por `RuntimeGate`, `set_tools_enabled` y
  `set_rehearsal_motion_scale`. No conoce los modos; el desarme por cambio de modo llega con
  `disarm(ArmingCause::ModeChanged)`.
- No se miden latencias extremo a extremo ni se usa reloj: la cifra de coste por paso es de este
  contenedor.
- Las métricas de puntería solo se registran; no hay ayuda visual de proximidad (es de la
  escena/cliente) ni análisis estadístico.
- `TrackingLost { hand: None }` se emite cuando ninguna mano está en estado distinto de `lost`
  con el embrague pulsado; la frase del contrato («ninguna mano supera la compuerta») se ha
  interpretado así.
- La orientación usada para rotar el modelo con una mano es la base palma/dedos de los rasgos;
  no se ha comparado con manos reales.
- El inicio deliberado exige salir de la condición de mantenimiento. Una mano abierta relajada
  puede quedar dentro de la banda de mantenimiento de `flat_hand` (en la mano sintética, la
  mezcla al 50 % entre mano abierta y mano plana ya la cumple). Tras `cancel_all`, al pulsar el
  embrague o al readquirir la mano, hay que salir de esa banda (abrir el pulgar o cerrar algún
  dedo) antes de que una mano plana cuente como nueva. Es más estricto a propósito; la
  comodidad está por medir con usuarios.
- El motor no conoce el estado del periférico hasta el primer `step`; el runtime debe dar al
  menos un paso antes de armar, y llamar a `set_tool` también cuando la herramienta no cambia
  si quiere cancelar y desarmar.
