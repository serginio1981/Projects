# starkpel-runtime (motor determinista y runtime de borde)

> Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

## Propósito

Este crate contiene el **motor** del runtime de borde, que es la parte pura y determinista:
convierte las entradas de cada paso fijo (cuadros de manos, estado del periférico, órdenes,
decisiones externas) en el estado de escena, los eventos y los registros del registro de sesión.
Junto al motor incluye:

- el supervisor de seguridad;
- el grabador y la reproducción del registro de sesión;
- las sondas de latencia;
- los traits de adaptadores, con implementaciones de prueba;
- un `Runner` síncrono de un solo hilo.

La envoltura de E/S es la **parte B** (módulo `edge`, binario `starkpel-edge`): hilo de tiempo
real, servidor HTTP y WebSocket, adaptadores de manos y periférico, agente IoT y línea de
órdenes. Está descrita en «Parte B: runtime de borde» y se construye sobre la API de
«Frontera con la parte B».

Especificaciones seguidas:

- `docs/07-borde-tiempo-real.md`;
- `docs/casos-de-uso/B-sesion-de-ensayo.md`;
- `contracts/specs/ws-protocol.md` y `contracts/specs/session-log.md`;
- los esquemas `ws-server-message`, `session-log-record` e `input-script`.

## Principio rector

`Engine::tick(TickInputs) -> TickOutputs` cumple estas reglas:

- No lee relojes, no hace E/S, no usa hilos ni aleatoriedad.
- Todo dato no determinista entra como dato en `TickInputs`: el instante del tick, la hora de
  pared y las mediciones de latencia (`LatencyObservation`).
- El identificador de sesión se deriva de forma determinista:
  `sha256(boot_id, tick, contador)`, salvo que `TickInputs.session_id` lo fije.

Por eso la misma secuencia de entradas reproduce los mismos `state_hash`. Lo comprueban las
pruebas de determinismo y de reproducción.

## Cómo construir y probar

Desde `edge/`:

```sh
cargo build -p starkpel-runtime --release      # incluye el binario target/release/starkpel-edge
cargo test -p starkpel-runtime
cargo clippy -p starkpel-runtime --all-targets -- -D warnings
cargo fmt -p starkpel-runtime -- --check
```

Organización de las pruebas:

- Las pruebas de integración forman **un único binario**, `tests/suite/`, con los módulos
  `end_to_end`, `safety` y `records` (parte A) y `edge_ws`, `edge_io`, `edge_cli` y
  `edge_support` (parte B). Así se limita el espacio en disco de `target/`.
- Las pruebas de la parte B usan el puerto 0 en `127.0.0.1`, un broker MQTT embebido
  (`rumqttd`) en un puerto libre y el ejecutable del firmware si se puede compilar (véase
  «Pruebas de la parte B»).
- Los ayudantes comunes están en `tests/common/mod.rs`.
- Revisión independiente:
  - Se aplicaron 11 mutaciones manuales en una copia (supervisor, gobernador, buzón del
    periférico, reproducción, roles WebSocket, tabla S/F). Solo una pasó inadvertida
    (`start_session` aceptada en `fault`), y ahora la detecta
    `safety::start_session_in_fault_is_supervisor_blocked`.
  - Después se deshizo por separado cada corrección de la revisión (10 mutaciones). Todas las
    detecta alguna prueba, salvo la comprobación de un segundo `session_start` en `replay`, que
    es redundante: `starkpel-core` ya rechaza ese registro al leerlo.
  - Dos correcciones no tienen prueba propia. La primera es la vía de respaldo cuando falta el
    puente del agente, porque exige simular su caída. La segunda es el orden de comprobaciones
    en `acknowledge_risk`, que en sesión siempre tiene operador.
  - La suite completa pasó dos veces con la CPU ocupada por cuatro bucles activos.
- Las claves, los paquetes de prueba (malla de bloque de 12 × 12 × 2 celdas, 1728 tetraedros)
  y los archivos de registro se generan en tiempo de ejecución en directorios temporales.
- No se usa la red ni hay puertos fijos.

## Módulos

| Módulo | Contenido |
|---|---|
| `config` | `RuntimeConfig` en TOML: tasas, simulación, gestos, política de degradación, latencia, grabación, sesión, entradas, rutas, firma de paquetes. Incluye valores por defecto, validación (`ConfigError` con la ruta del campo) y huella `fingerprint()`. |
| `inputs` | `TickInputs`, `TickOutputs`, `IngressFrame`, `CommandInput`, `SimConfigChange`, `LatencyObservation` y `Frame`. |
| `engine` | `Engine`, la máquina de estados pura. Las órdenes (ws-protocol §7.4) están en `engine/commands.rs`. |
| `supervisor` | Condiciones, estado como función de las condiciones, motivos y gobernador de calidad por latencia. |
| `thickness` | Grosor de pared en la configuración de reposo, usado para la perforación y el grosor residual. |
| `tissue` | `TissueFactory` (por defecto XPBD de `starkpel-sim`) y la consulta de proximidad para `starkpel-gesture`. |
| `recorder` | `SessionRecorder`, `LogSink` / `SinkFactory`, `FileSink`, `DirSinkFactory` y `MemorySinkFactory`. |
| `replay` | `replay()` y `ReplayReport`. |
| `latency` | `LogHistogram`, `SlidingHistogram` y `LatencyProbes`. |
| `adapters` | Traits de entrada y salida, entrada por guion y por reproducción, salida nula y en memoria, y trait de pantalla de campo de luz (solo definido). |
| `runner` | `Runner` síncrono con reloj inyectado. |

## Flujo de un tick

El orden dentro del tick **es el orden del registro**. La reproducción reinyecta los registros
de cada tick y obtiene la misma secuencia.

```mermaid
flowchart TD
    A[TickInputs] --> B[1. Periférico: nivel efectivo con falla segura.<br/>Registro input_peripheral solo si cambió]
    B --> C[2. Órdenes: primero las del pedal del tick anterior,<br/>luego las de entrada. Registro command y derivados]
    C --> D[3. sim_config externos y, en sesión,<br/>decisión del gobernador de latencia]
    D --> E[4. Supervisor previo: compuerta de interacción]
    E --> F[5. Cuadros de manos: frescura, validación, tope por tick.<br/>Registros input_hands, paso de gestos]
    F --> G[6. Acciones: navegar, medir, recortar, retraer,<br/>resecar, incidir, riesgos y métricas]
    G --> H[7. Enclavamientos y publicación del supervisor:<br/>registro supervisor, evento, soltar agarres, cancelar]
    H --> I{¿El estado avanza?}
    I -- sí, ensayo --> J[8. Paso de simulación XPBD]
    I -- sí, función --> K[8. Paso de reproducción 4D]
    I -- no --> L
    J --> L[9. Avisos, state_hash cada N ticks,<br/>cuadro de escena cada tick_rate/frame_rate ticks]
    K --> L
    L --> M[TickOutputs]
```

Detalles de cada paso:

1. **Periférico.** `PeripheralInputs::fail_safe()` da el nivel efectivo. Por ejemplo, un
   periférico desconectado equivale a parada y embrague suelto. Si `TickInputs.peripheral` es
   `None`, se conserva el último nivel. Antes del primer mensaje el periférico está perdido.
2. **Órdenes.** Se evalúan en tres grupos (ws-protocol §7.4) y cada una produce un
   `command_result`.
   - Con sesión, el registro `command` va **antes** que sus registros derivados (`tool_arming`,
     `operator`, `risk_ack`, `metric`, etc.). Los derivados se difieren dentro de la evaluación.
   - `end_session` es la excepción: sus derivados van primero, y después siguen `command` y
     `session_end`.
   - Las órdenes que no cumplen el esquema no se evalúan ni se registran (por ejemplo, una
     `phase` NaN que llega desde una fuente interna). Se rechazan con `out_of_range`. La capa WS
     responde antes con `error invalid_message`.
   - Las pulsaciones del pedal auxiliar se traducen en órdenes con origen `pedal` (siguiente
     herramienta, armado por pulsación larga). Se evalúan **al principio del tick siguiente**,
     para que la reproducción las vea en el mismo orden.
3. **Calidad.** Un `SimConfigChange` externo (sombra o local) fija la calidad configurada y
   reinicia el gobernador. Se registra como `sim_config` si cambia la calidad vigente **o** la
   configurada. Un cambio solo de la configurada (la sombra pide la calidad a la que el
   gobernador ya había bajado) también despeja `latency_budget_exceeded`, así que la
   reproducción lo necesita. El gobernador solo decide en sesión, en modo `Live` y con
   `degrade.enabled`.
4. **Supervisor previo.** Calcula el estado con las condiciones de entrada. De él sale la
   compuerta de interacción (`active` o `degraded`, con sesión y sin riesgos pendientes).
5. **Manos.**
   - Se rechazan sin registrarse los cuadros:
     - no válidos (NaN, fuera de rango);
     - más viejos que `gesture.tracking.max_frame_age_ms`;
     - con captura en el futuro.
   - De los válidos se conservan como mucho `inputs.max_hand_frames_per_tick` (los más
     recientes).
   - Se registra `input_hands` y se ejecuta el paso de gestos.
   - En ensayo, la consulta de proximidad usa el modelo de tejido.
6. **Acciones.**
   - La resección se aplica al confirmar el trazo.
   - La incisión se aplica por cada cuadrilátero barrido.
   - El agarre usa `grab_begin`, `grab_move` y `grab_end`.
   - Tras cada eliminación se comprueban la perforación y los límites duros, y se recalculan el
     volumen eliminado y los grosores.
7. **Publicación.**
   - Soltar el embrague limpia `user_request`, `operator_handover` y `tracking_lost`. Recuperar
     el seguimiento limpia `tracking_lost`.
   - Cada cambio de estado produce un registro `supervisor` y un evento `supervisor_transition`.
   - Si el estado no es `active` ni `degraded`, se sueltan los agarres.
   - En `stopped` y en `fault` se cancelan las acciones en curso.
   - La parada y la pérdida del periférico desarman la herramienta (lo hace `starkpel-gesture`).
   - En `fault` la compuerta impide eliminar tejido, y el `reset` que sale de `fault` desarma.
8. **Avance.** Avanza en todos los estados salvo `stopped` y `fault`. La interacción, en
   cambio, solo está permitida en `active` y `degraded`.
   - Si el paso de simulación diverge, se activa `sim_unstable`, se sueltan los agarres y se
     republica el estado (`fault`).
   - `stopped` y `fault` congelan simulación y reproducción. Las entradas se siguen leyendo y
     registrando.
9. **Salidas.**
   - `state_hash` (tick = ticks completados) cada `recording.state_hash_every_ticks` ticks, con
     sesión y simulación avanzada.
   - El cuadro lleva el DTO `scene_state` validado, las partículas si la simulación está activa
     y la topología solo cuando cambia su versión.
   - Si el DTO no valida, no se emite el cuadro y se activa `internal_error`.

Para las sondas, `Engine::tick_observed` informa los límites de fase al llamador:
`GesturesDone`, `SimStepStart` y `SimStepEnd`. El llamador les pone la hora con su propio reloj.
El motor no lee lo que hace el observador.

## Supervisor de seguridad

Los estados y los motivos son los del contrato (`common.supervisor_state` y
`common.supervisor_reason`).

- Con sesión activa, el estado **es una función de las condiciones**, con la precedencia
  `fault` > `stopped` > `paused` > `degraded` > `active` (`supervisor::state_for`).
- Las pruebas recorren la tabla completa: las 2^11 combinaciones de condiciones, con y sin
  sesión. En cada una se comprueba la precedencia y el invariante del contrato
  (`SupervisorStatus::validate`).

```mermaid
stateDiagram-v2
    [*] --> idle
    idle --> ready: caso cargado y permiso de sesión
    ready --> idle: se pierde el caso o el permiso
    ready --> active: start_session (identidad confirmada, operador fijado)
    active --> degraded: gobernador baja la calidad (latency_budget_exceeded)
    degraded --> active: calidad configurada recuperada
    active --> paused: tracking_lost, user_request u operator_handover
    degraded --> paused: tracking_lost, user_request u operator_handover
    paused --> active: condiciones despejadas (enclavadas: embrague suelto)
    active --> stopped: stop_asserted o peripheral_lost
    degraded --> stopped: stop_asserted o peripheral_lost
    paused --> stopped: stop_asserted o peripheral_lost
    stopped --> active: parada liberada y periférico conectado
    active --> fault: sim_unstable, integrity_incident o internal_error
    degraded --> fault: sim_unstable, integrity_incident o internal_error
    paused --> fault: sim_unstable, integrity_incident o internal_error
    stopped --> fault: sim_unstable, integrity_incident o internal_error
    fault --> active: reset rehearsal o all
    active --> ready: end_session
    fault --> ready: end_session
```

| Condición | Se activa | Se desactiva | Efecto |
|---|---|---|---|
| `stop_asserted` | nivel de parada del periférico | parada liberada | congelar, soltar agarres, cancelar, desarmar |
| `peripheral_lost` | `connected` = false o sin datos (lo decide el adaptador) | vuelve a estar conectado | igual que la parada |
| `tracking_lost` | se pierde una mano que actuaba, o ninguna mano seguida con el embrague pisado | seguimiento recuperado o embrague suelto | soltar agarres, cancelar la acción no confirmada |
| `user_request` | palma abierta con el embrague pisado | primer tick con el embrague suelto | soltar, cancelar |
| `operator_handover` | `set_operator` aplicado durante la sesión | primer tick con el embrague suelto | cancelar, soltar, desarmar |
| `latency_budget_exceeded` | calidad actual por debajo de la configurada | calidad recuperada | bajar un nivel la calidad |
| `sim_unstable` | el paso de simulación informa divergencia | `reset` (`rehearsal` o `all`) o `end_session` | congelar |
| `integrity_incident` | fallo de escritura del registro (lo informa el `Runner`) | `reset` o `end_session` | congelar |
| `internal_error` | registro no representable, DTO no válido, restauración fallida | `reset` o `end_session` | congelar |

Reglas que cumple la implementación y que verifican las pruebas:

- Perder el seguimiento a mitad de un agarre lo suelta.
- Una parada a mitad de una resección congela la simulación y no elimina más tejido.
- La pérdida del periférico lleva al estado seguro (`stopped`).
- Sin embrague, la escena no cambia.
- Ninguna transición deja un agarre huérfano: los agarres se sueltan al salir de
  `active`/`degraded`.
- Tras `stopped` o `paused` nada se reanuda solo. La herramienta queda desarmada y los gestos
  exigen un inicio nuevo.

**Gobernador de calidad**

Usa `LatencyObservation`, que entra como dato y que el `Runner` calcula con
`LatencyProbes::observation`. Tiene dos criterios de degradación:

- **A**: el p95 de ingreso→emisión supera el objetivo del runtime.
- **B**: el p95 del cómputo del tick supera `degrade.tick_compute_p95_limit_us`, o hay al menos
  `tick_compute_over_limit_count` ticks por encima de ese límite.

Reglas de cambio:

- Baja un nivel por decisión, con al menos `min_change_interval_ms` entre cambios.
- Restaura un nivel tras `recovery_hold_ms` sanos (p95 del tick por debajo de
  `recovery_tick_p95_below_us`) y sin agarres activos.
- Cada cambio es un registro `sim_config` con causa `latency_degrade` o `latency_restore`.
- En la reproducción el gobernador está apagado. La calidad sigue los `sim_config` registrados,
  de modo que un cambio a mitad de sesión se reproduce igual.

## Decisiones de la sección 9 del brief

- **Armado.**
  - Resecar e incidir no eliminan tejido sin `tool_armed`. El armado se hace con `arm_tool`
    (con origen `pedal`, causa `aux_long_press`).
  - Se desarma en estos casos:
    - al cambiar de herramienta o de modo;
    - con `disarm_tool`;
    - con la parada o la pérdida del periférico;
    - al perder el seguimiento;
    - con el traspaso de operador;
    - con `reset`;
    - al restaurar una instantánea;
    - al terminar la sesión.
- **Perforación.**
  - Para cada tetraedro recién eliminado se toma una recta por su centroide de reposo. La recta
    sigue la normal exterior de la cara **original** de frontera más próxima y se recorta contra
    todos los tetraedros.
  - Si la longitud viva en esa recta es ≤ `sim.perforation_epsilon_m` (1e-6 m), hay
    perforación.
  - También es perforación tocar un límite duro de las marcas (`hard_limits_hit`).
  - En ambos casos se emite un evento de riesgo de severidad alta, que queda pendiente, con
    registro `risk_event`.
  - Mientras haya un riesgo pendiente, la compuerta bloquea nuevas eliminaciones hasta
    `acknowledge_risk` (registro `risk_ack`). `risk_id` empieza en 1 en cada sesión.
- **Grosor residual.**
  - Se mide a lo largo del eje de la última medida de distancia en ensayo: el segmento de la
    medida en la configuración de reposo.
  - Se publica como métrica `rehearsal.axis_residual_thickness` y como aviso
    `residual_thickness_below_threshold` (umbral de la plantilla).
  - Además se registra `rehearsal.residual_thickness`, que es el mínimo de las sondas de las
    eliminaciones.
- **Operador.**
  - `set_operator` solo acepta usuarios del permiso (`not_authorized` en otro caso).
  - El traspaso se registra (`operator`), cancela las acciones, suelta los agarres, desarma y
    enclava `operator_handover`.
- **Plan.** `submit_plan` produce los registros `metric` `plan_baseline` y `plan_final`. Si el
  plan no es válido para la etapa, la orden no cumple el esquema y se rechaza con
  `out_of_range` sin registro.
- **Identidad y permiso.**
  - `case_identity()` expone el título, el `CaseRef` (id, versión, hash del manifiesto), si la
    firma se verificó y el `scope_note` del permiso.
  - `start_session` exige permiso, `confirm_case_identity` con ese `CaseRef` exacto y operador.
    La confirmación queda en `session_start`.

## Grabación y reproducción

**Grabación**

- El motor posee el `ChainWriter`, que es puro. `SessionRecorder` solo escribe los bytes de
  cada `WrittenRecord`.
- `SessionRecorder` abre un archivo por sesión (`<session_id>.jsonl`, `create_new`) al ver
  `session_started`.
- Vacía cada `recording.flush_interval_ms` y hace `sync_data` cada
  `recording.sync_interval_ms`. Al cerrar la sesión hace `sync` y cierra.
- Un apagado abrupto deja un archivo cuya cadena verifica hasta el último registro completo
  (veredicto `incomplete`). Una prueba lo comprueba soltando el `Runner` sin cerrar.
- Un error de escritura lo informa el `Runner` como `integrity_incident` en el tick siguiente,
  y se mantiene hasta el fin de la sesión.
- Tras el primer `append` fallido, el grabador **deja de escribir** esa sesión
  (`RecorderError::Stopped` en las llamadas siguientes). Si siguiera escribiendo, la línea
  perdida rompería la cadena de todas las posteriores (veredicto `broken`, no reproducible). Al
  parar, el archivo sigue siendo un prefijo que verifica (`incomplete`) y se puede reproducir.
  Prueba: `records::file_recorder_survives_an_abrupt_stop_and_failures_raise_integrity`.

**Reproducción**

`replay(log, case, config)` sigue estos pasos:

1. Verifica la cadena completa. Un registro roto no se reproduce.
2. Comprueba las reglas de estructura de session-log §3 de las que depende (§6.1). Si alguna
   falla, devuelve `ReplayError::NotReplayable`:
   - un único `session_start` (registro 0);
   - `input_peripheral` justo después;
   - `session_end` el último, con `record_count` = `seq` + 1;
   - un `end_session` aplicado va seguido de `session_end`, y un `session_end` de motivo
     `completed` va precedido de él;
   - los `tick` de los registros nunca bajan ni son menores que `start_tick`. Así, aplicar las
     entradas tick a tick las aplica en el orden de los registros (regla 7);
   - en un cierre fuera de banda (`shutdown`), ningún registro de entrada tiene el `tick` del
     cierre o uno posterior.
3. Comprueba el hash del manifiesto.
4. Reconstruye el motor en modo `Replay`. En ese modo el detector del pedal auxiliar y el
   gobernador están apagados.
5. Reinyecta por tick los registros `input_peripheral`, `input_hands`, `command` y
   `sim_config`.
6. Compara cada `state_hash` y el resultado de cada orden, y da el primer tick divergente.
7. Compara el hash final de `session_end`:
   - si la sesión se cerró con `end_session`, el motor reproducido evalúa la misma orden en el
     mismo tick y escribe su propio `session_end`;
   - si se cerró fuera de banda (`shutdown`, entre dos ticks), la reproducción se detiene en el
     `tick` del cierre, sin ejecutar ese paso, y cierra la sesión allí con el mismo motivo;
   - si el registro trae `session_end` y el motor reproducido no cierra la sesión,
     `final_hash_matches` es `false`.
8. Informa `config_matches`: si la huella de la configuración recibida coincide con la de la
   métrica `runtime.config` del registro. Es solo informativo y no cuenta en `matches()`, porque
   la huella cubre ajustes que no afectan al estado simulado (rutas, tasa de cuadros, objetivos
   de latencia). Sirve para saber, ante una divergencia, si la configuración era otra.

Un registro truncado a mitad de línea se reproduce hasta el último registro completo.

Correcciones hechas en la revisión independiente: antes, la reproducción no comprobaba las
reglas de estructura. Un registro reencadenado con un `tick` decreciente o con un segundo
`session_start` se reproducía como válido. Además, en una sesión cerrada por `shutdown` se
ejecutaba un tick de más y nunca se comparaba el hash final, así que un `final_state_sha256`
falsificado pasaba. Pruebas: `records::replay_refuses_logs_that_break_the_structure_rules` y
`records::replay_of_a_shutdown_session_checks_the_final_hash`.

## Sondas de latencia

`LogHistogram` agrupa los valores en cubetas logarítmicas de 32 subcubetas por potencia de dos.

- El percentil devuelve el punto medio de la cubeta. El error es ≤ valor exacto / 64. Una prueba
  lo comprueba frente al cálculo exacto con datos de semilla fija.
- `SlidingHistogram` mantiene una ventana deslizante de `window_slots` ranuras.

`LatencyProbes` registra las etapas del contrato:

- `capture_to_ingress`;
- `ingress_to_gesture`;
- `gesture_to_sim_step_end`;
- `sim_step_end_to_frame_emit`;
- `ingress_to_frame_emit`;
- `capture_to_frame_emit`;
- `sim_step`.

Con esas etapas produce el DTO `latency_report`, la telemetría del agente (`telemetry`) y la
observación para el gobernador.

Los cuadros de manos y los cuadros de escena no tienen por qué coincidir en el mismo tick. Por
eso los tiempos de ingreso de los cuadros de manos se arrastran hasta el siguiente cuadro
emitido, que es el primero que los muestra.

## Frontera con la parte B (resumen de la API)

- `Engine::new(config, identity)` o `Engine::with_factory(config, identity, factory, mode)`.
- Preparación: `load_case(Arc<CaseData>)` (rechazado en sesión), `set_permit(Option<SessionPermit>)`
  y `case_identity()`.
- Ejecución: `tick(TickInputs) -> TickOutputs`, `tick_observed(inputs, &mut |TickPhase| ..)` y
  `end_session(t_ns, reason)` para el cierre por apagado.
- Consultas: `supervisor_state`, `supervisor_reasons`, `quality`, `session_id`, `state_hash`,
  `removed_volume_mm3`, `residual_thickness_mm`, `pending_risks` y `scene_state(tick)`.
- Traits de entrada: `HandInput`, `PeripheralInput`, `CommandSource` y `TickSource`.
  `SplitInputs` combina las tres primeras en un `TickSource`.
- Trait de salida: `FrameOutput`.
- `LightFieldDisplay` recibe el DTO `scene_state` y la `ViewSetDescription` de
  `starkpel-lightfield`. Solo está definido.
- `Runner::new(engine, input, output, recorder, clock)` y `step()`. `step()` rellena `t_ns`, la
  observación de latencia, el incidente de integridad y el tiempo del último paso de
  simulación; graba, emite y mide.

Lo que debe aportar la parte B:

- el lazo de periodo fijo;
- los adaptadores de red;
- el temporizador de pérdida del periférico (`inputs.peripheral_timeout_ms`), que entrega
  `connected` = false;
- el tope de `inputs.max_commands_per_tick` al vaciar la cola de órdenes.

## Cifras

Objetivos de diseño provisionales (valores por defecto de `RuntimeConfig`):

| Parámetro | Valor | Etiqueta |
|---|---|---|
| Tasa de simulación / cuadros | 120 Hz / 60 Hz | objetivo de diseño provisional |
| Objetivo p95 del runtime (ingreso→emisión) | 10 ms | objetivo de diseño provisional |
| Objetivo p95 de extremo a extremo | 80 ms (solo referencia) | objetivo de diseño provisional |
| Límite p95 del cómputo del tick (criterio B) | 6 ms; 12 ticks en la ventana | objetivo de diseño provisional |
| Ventana de la política | 240 ticks (2 s) | objetivo de diseño provisional |
| Separación mínima entre cambios / retención de recuperación | 5 s / 30 s | objetivo de diseño provisional |
| `state_hash` | cada 120 ticks | objetivo de diseño provisional |
| Vaciado / `sync` del registro | 100 ms / 1 s | objetivo de diseño provisional |
| Umbral de perforación | 1e-6 m | objetivo de diseño provisional |

Medido en este contenedor:

- Entorno:
  - `nproc` = 4;
  - CPU «Intel(R) Xeon(R) Processor»;
  - rustc 1.97.0;
  - perfil `dev` del espacio de trabajo: opt-level 1 para el crate y 2 para las dependencias.
- Comando: `cargo test -p starkpel-runtime --test suite -- --nocapture --test-threads=1 tick_compute`,
  tres ejecuciones.
- Escenario de referencia: 1080 ticks, malla de 1728 tetraedros, calidad media.

| Medida | Valor | Etiqueta |
|---|---|---|
| Cómputo de `Engine::tick`, p50 | 405 µs | medido en este contenedor |
| Cómputo de `Engine::tick`, p95 | 438–471 µs | medido en este contenedor |
| Cómputo de `Engine::tick`, p99 | 496–631 µs | medido en este contenedor |
| Cómputo de `Engine::tick`, máximo | 1,2–2,2 ms | medido en este contenedor |
| Prueba de extremo a extremo completa (escenario + validación + reproducción) | 1,19 s | medido en este contenedor |

Repetido en la revisión independiente con el mismo comando, dos ejecuciones y una carga media
de la máquina de 1,5 a 2,5 por otros procesos: p50 405,5 µs, p95 430–438 µs, p99 463 µs y
máximo 1,3–2,2 ms (medido en este contenedor).

Estas cifras no dicen nada sobre el hardware de destino ni sobre la latencia de extremo a
extremo, que en v0.1 no es medible.

## Interpretaciones de contrato

- **`active` y `no_session_permit`.** El contrato exige que `active` no tenga motivos, pero
  también admite `no_session_permit` durante una sesión (permiso caducado o revocado). Las dos
  reglas solo coinciden en `active`. Allí se publica la lista vacía (`supervisor::reasons_for`).
- **`peripheral_lost`.** Con el periférico perdido, los niveles efectivos incluyen la parada. Se
  publica solo `peripheral_lost`, no `stop_asserted`, para que el motivo sea el que se puede
  actuar.
- **`latency_budget_exceeded`.** Equivale a «calidad actual inferior a la configurada». Por eso
  no puede ocurrir si la calidad configurada ya es la más baja. En ese caso el exceso solo se ve
  en `latency_report`.
- **Estado inicial del periférico en un guion.** `input-script` dice que el periférico empieza
  conectado, con el embrague suelto y la parada inactiva. `ScriptInput` entrega esos niveles
  (`PeripheralInputs::INITIAL`) en el primer tick si el guion no trae un paso `peripheral` en
  `t_ms` 0; un paso explícito en 0 manda. Corrección hecha durante la parte B: antes el motor
  arrancaba con el periférico perdido hasta el primer paso `peripheral`, y el ejemplo del
  contrato `pinch-and-retract.json` veía rechazados `set_mode` y `set_tool` con
  `supervisor_blocked`. Prueba: `end_to_end::script_without_an_initial_peripheral_step_starts_connected`.

- **`fault` sin sesión.** Las condiciones de `fault` (`sim_unstable`, `integrity_incident`,
  `internal_error`) solo se despejan con `reset` o al cerrar la sesión. Si aparecen sin sesión
  (por ejemplo, un DTO no válido en `idle`, o una divergencia del tejido en modo ensayo después
  de cerrar una sesión), el contrato no ofrece salida: `reset` exige sesión (`no_session`) y
  `start_session` está bloqueada en `fault` (`supervisor_blocked`, que una prueba comprueba con
  el ejemplo de ws-protocol §7.4). El motor se queda en `fault` hasta reiniciar el proceso. Se
  informa como cuestión de contrato.

## Parte B: runtime de borde (`starkpel-edge`)

La parte B está en `src/edge/` y en el binario `src/bin/starkpel-edge.rs`. Ejecuta el motor de la
parte A en un hilo de tiempo real, lo conecta con la red, el periférico y el agente IoT, y ofrece
la línea de órdenes. Especificaciones seguidas: `docs/07-borde-tiempo-real.md`,
`docs/08-iot-dispositivo-y-flota.md`, `contracts/specs/ws-protocol.md`,
`contracts/specs/case-bundle.md` y los esquemas `ws-server-message`, `ws-client-message`,
`session-log-record` y `view-set-description`.

| Módulo (`src/edge/`) | Contenido |
|---|---|
| `config` | `EdgeConfig` (TOML) y su validación. |
| `bundle` | Lectura de la clave pública y carga verificada del paquete. |
| `rt` | Hilo `rt-loop`: lazo de paso fijo, política de retraso, entradas de las colas, salida al fan-out. |
| `queues` | Q1 (manos), S2 (buzón del periférico) y contadores del lazo (`RtStats`). |
| `recorder_thread` | Hilo `recorder`, único escritor de los archivos de sesión. |
| `hub` | Fan-out: colas fiables, ranura de cuadro por conexión, serialización única por cuadro. |
| `server` | Rutas HTTP y WebSocket: lectura y validación, escritor único por conexión, límites. |
| `peripheral` | Hilo `hid-io`: nodo simulado en Rust o TCP con `starkpel-hid`. |
| `agent_bridge` | Integración con `starkpel-agent` (sombra, telemetría, comandos, sesiones, billetes). |
| `app` | `Edge::start` y `Edge::shutdown`: arranque y cierre ordenado de todo lo anterior. |
| `headless` | `run --headless`, `replay` y `verify-bundle`. |
| `bench`, `selftest`, `sysinfo` | Medida del lazo, autocomprobación y datos del sistema para la telemetría. |

### Arranque con el simulador web

1. Genera un paquete de caso firmado **fuera del repositorio** con el componente del pipeline
   (fantoma sintético; requiere el entorno Python descrito en `cloud/pipeline/README.md`):

   ```sh
   cloud/pipeline/scripts/make_reference_bundle.sh /tmp/starkpel-ref
   ```

2. Arranca el runtime desde `edge/` con la configuración de desarrollo:

   ```sh
   cargo build -p starkpel-runtime --release
   target/release/starkpel-edge run --config config/dev-web-simulator.toml \
       --bundle /tmp/starkpel-ref/bundle --pubkey /tmp/starkpel-ref/public_key.json
   ```

   El registro de arranque termina con `ready address=127.0.0.1:8765`.
   `curl http://127.0.0.1:8765/healthz` responde `{"status":"ok"}`.

3. El simulador web (componente `simulator/`) o cualquier cliente del protocolo WebSocket v1 se
   conecta a `ws://127.0.0.1:8765/ws/v1` y envía `hello` con `role: "controller"` para mandar
   manos (`hand_frame`), pedal (`peripheral_state`) y órdenes (`command`). Los demás clientes
   entran como `observer`. El primer `controller` lo es hasta que se desconecta; los siguientes
   reciben `observer`.

4. Ctrl-C (o SIGTERM) cierra de forma ordenada: los clientes reciben el cierre `1001`, la sesión
   activa termina con `session_end` de motivo `shutdown`, el registro se escribe y sincroniza en
   `/tmp/starkpel-edge-dev/sessions/` y el proceso sale con código 0.

`config/dev-web-simulator.toml` no exige billete de ensayo: concede un permiso local de
desarrollo a `operator-1` y `operator-2`. Con `peripheral = "sim_node"`, los `peripheral_state`
del controlador mueven los interruptores de un nodo simulado en Rust y el runtime los lee por el
protocolo serie de `starkpel-hid`, el mismo camino que un pedal real (salvo el puerto serie).

### Línea de órdenes

| Orden | Qué hace | Salida y código |
|---|---|---|
| `starkpel-edge run --config <toml> [--bundle <dir>] [--pubkey <archivo>]` | Sirve HTTP y WebSocket y ejecuta el lazo de tiempo real hasta Ctrl-C o SIGTERM. `--bundle` y `--pubkey` sustituyen a `[case]`. | 0 tras un cierre limpio; 2 en error |
| `starkpel-edge run --headless --script <json> --bundle <dir> [--pubkey <archivo>] --session-out <jsonl> [--config <toml>] [--max-ticks N]` | Ejecuta un `input-script` sobre un reloj simulado, tan rápido como se pueda, y escribe el registro de sesión (el archivo no debe existir). Si el guion deja la sesión abierta, la cierra con una orden `end_session` de origen `local` en un tick más (registro `command` seguido de `session_end` `completed`, session-log §3 regla 5). | Resumen JSON: `ticks`, `removed_volume_mm3`, `measurements`, `final_state_hash`, veredicto del registro…; 0 o 2 |
| `starkpel-edge replay --session <jsonl> --bundle <dir> [--pubkey <archivo>] [--config <toml>]` | Reproduce el registro y compara cada `state_hash` y cada resultado de orden. | Resumen JSON; 0 si coincide, 1 si diverge, 2 en error |
| `starkpel-edge verify-bundle --bundle <dir> --pubkey <archivo>` | Verifica la firma del manifiesto y cada blob. | Resumen JSON; 0 si es válido, 2 si no |
| `starkpel-edge bench --bundle <dir> [--pubkey <archivo>] [--seconds N] [--config <toml>] [--markdown]` | Mide el lazo real con carga sintética durante N s (1 a 60; 10 por defecto). | JSON o tabla Markdown |
| `starkpel-edge selftest [--config <toml>]` | Comprueba configuración, paquete, `hello`, reloj, directorio de sesiones, lazo (0,5 s) y protocolo del periférico. | JSON; 0 si todo pasa, 1 si algo falla |
| `starkpel-edge keys csr --tenant <id> --device <id> --out-dir <dir>` | Genera la clave del dispositivo (ECDSA P-256, `device.key.pem` con modo 0600) y su CSR (`device.csr.pem`) con `starkpel-agent`. No sobrescribe archivos. | 0 o 2 |

Opción global: `--log-level error|warn|info|debug|trace` (`info` por defecto). El registro de
texto va a la salida de error con `tracing` y no contiene datos del caso: ni título, ni
identificadores clínicos, ni contenido de blobs. Solo direcciones, contadores, nombres de
adaptador y nombres de blob.

`--pubkey` acepta el archivo `<nombre>.pub.json` del pipeline (`algorithm` = `ed25519`, uso
`bundle`) o 64 caracteres hexadecimales. Es obligatorio salvo con
`runtime.bundle_signature = "allow_unsigned"`.

### Rutas HTTP y WebSocket

Dirección por defecto: `127.0.0.1:8765` (`server.bind`). El protocolo no tiene autenticación, por
eso solo se escucha en la interfaz local salvo que la configuración diga otra cosa.

| Ruta | Respuesta |
|---|---|
| `GET /healthz` | 200 `{"status":"ok"}` si el lazo corre y su último tick tiene menos de 1 s; si no, 503 `{"status":"unavailable"}`. El servidor no empieza a escuchar hasta el primer tick del lazo (espera de 2 s como máximo; si se agota, arranca igual y responde 503 hasta que el lazo avance). |
| `GET /api/v1/case/manifest` | Los bytes exactos de `manifest.json` del caso cargado (`application/json`); 404 sin caso. |
| `GET /api/v1/case/blobs/{name}` | El blob del manifiesto con ese nombre (`application/octet-stream`). El nombre debe cumplir `^[a-z0-9][a-z0-9_.-]{0,63}$` y figurar en el manifiesto verificado; la ruta en disco sale del manifiesto, nunca de la petición. Antes de servirlo se comprueban longitud y SHA-256 (500 si el archivo ya no coincide). Cualquier otro nombre, incluidos `..` y rutas codificadas, da 404. |
| `GET /ws/v1` | WebSocket del protocolo v1. 503 si se supera `server.max_connections` (16) o durante el cierre. |

Comportamiento del WebSocket:

- `hello` lleva versión del runtime, `runtime_boot_id`, capacidades, tasas (120/60 Hz), política
  de entradas, resumen del caso (`case` con `manifest_sha256` y `signature_verified`) y
  `display.view_set` (descripción del conjunto de vistas de `starkpel-lightfield`, validada contra
  `view-set-description`).
- Por cuadro (60 Hz): `SURFACE_TOPOLOGY` si cambió, `PARTICLE_POSITIONS` mientras
  `sim.active`, y `scene_state`, todos con el mismo `tick`. Las tramas binarias se codifican con
  el `tick` del `scene_state` al que acompañan, y `TickOutputs.tick` es el contador después del
  tick, igual que `scene_state.tick`. Al conectar: la topología vigente y unas posiciones, aunque
  la simulación aún no esté activa.
  - Corrección hecha en la revisión: antes las tramas binarias llevaban siempre el `tick` del
    `scene_state` menos uno. La prueba de extremo a extremo solo comparaba los pares con el
    mismo `tick`, que nunca se daban, así que no lo detectaba. Ahora exige, en más de 300
    cuadros, que cada binaria tenga el `tick` y la versión del `scene_state` siguiente.
- `latency_report` a 1 Hz; `event` con cada evento del motor (el `command_result` lleva
  `ref_seq` solo para la conexión que mandó la orden); `pong`; `error`.
- Validación de entrada: `hello` en 5 s. Antes del `hello`, cualquier trama que no sea un
  `hello` válido (JSON inválido, tipo desconocido, binario, `hello` fuera de esquema) da
  `hello_required` fatal y cierre 1008: el primer mensaje del servidor es siempre su `hello`
  (`seq` 0) o un error fatal (ws-protocol §4). Después del `hello`, JSON inválido, tipo
  desconocido, binario o datos fuera de contrato dan `error` no fatal; más de 16 errores en
  10 s dan `rate_limited` y cierre 1008;
  texto de más de 256 KiB da `message_too_large` y cierre 1009; un `hand_frame` con
  `t_capture_ns` > `t_ns` se rechaza, y uno con `frame_id` no creciente se descarta en silencio
  y se cuenta.
- `hand_frame` y `peripheral_state` solo se aceptan del `controller` y solo si el adaptador
  configurado es el WebSocket (o `sim_node` para el periférico); si no, `input_not_accepted` o
  `not_permitted`. Un `observer` no puede mandar órdenes.

### Modelo de hilos

```mermaid
flowchart LR
    subgraph tokio["runtime tokio «edge-io» (multihilo)"]
        RD["lector por conexión<br/>valida y limita"]
        WR["escritor por conexión<br/>único escritor, asigna seq"]
        FO["fan-out (Hub)"]
        HT["HTTP: healthz, manifiesto, blobs"]
        AG["agente IoT (MQTT)<br/>y tareas puente"]
        MO["monitor (1 s)"]
    end
    subgraph rt["hilo «rt-loop» (sin red ni archivos)"]
        LP["lazo de paso fijo 120 Hz<br/>Runner: Engine + cadena del registro + sondas"]
    end
    subgraph hid["hilo «hid-io»"]
        HI["starkpel-hid: protocolo serie<br/>nodo Rust o TCP a pedal-node-sim"]
    end
    subgraph rec["hilo «recorder»"]
        RE["único escritor de sesiones/*.jsonl<br/>flush y sync"]
    end
    RD -- "Q1 manos: 8, descarta la más antigua" --> LP
    RD -- "Q3 órdenes: 64, llena = rate_limited" --> LP
    RD -- "S2 buzón del periférico: último valor y caducidad" --> LP
    HI -- "S2" --> LP
    AG -- "Qx decisiones: 16" --> LP
    LP -- "Q7 salidas: 1024, try_send" --> FO
    LP -- "líneas del registro: 8192, try_send" --> RE
    LP -. "host_state atómico" .-> HI
    FO -- "cola fiable 256 + ranura de cuadro" --> WR
    FO -. "estado 1 Hz" .-> AG
```

Reglas que cumple el hilo `rt-loop`:

- Duerme hasta el instante del tick siguiente según el reloj monotónico y no espera a nadie más.
  Todas sus colas de entrada se leen con `try_recv` o un `Mutex` sin contención prolongada, y
  todas las de salida con `try_send`.
- No hace E/S de red ni de archivos. Las líneas del registro de sesión (con `seq` y `prev` ya
  calculados) van al hilo `recorder`. Si esa cola se llena, la sesión deja de escribirse y el
  motor recibe el incidente de integridad; el archivo verifica hasta su última línea.
- Política de retraso: si un paso termina después del instante del siguiente, se ejecutan hasta
  `rt.max_catchup_steps` (2) pasos seguidos. Si aún va tarde, el calendario se desplaza y los
  ticks abandonados se cuentan en `ticks_lost`. Los ticks perdidos se escriben en el registro de
  texto (`warn`) y llegan a la telemetría del agente. El estado simulado depende del número de
  pasos y de las entradas registradas, no del reloj, así que desplazar no rompe el determinismo.
- Las latencias reales (instantes de ingreso, fases del tick, emisión) se miden en este hilo y
  entran al motor como datos (`LatencyObservation`), como exige la parte A.

Contrapresión de las salidas:

- Cada conexión tiene una cola fiable de 256 mensajes (eventos, topología, `latency_report`,
  errores) y una sola ranura de cuadro. Un cuadro nuevo reemplaza al no enviado (se cuenta como
  descartado), así que un cliente lento recibe menos cuadros pero nunca frena el lazo.
- Si la cola fiable se llena, la conexión se cierra con `error` `internal`.
- `server.send_buffer_bytes` (256 KiB por defecto) acota el búfer de envío del núcleo de cada
  conexión, para que un cliente que no lee pierda cuadros en lugar de recibirlos segundos tarde.
- Si un evento no cabe en Q7, el monitor cierra todas las conexiones para que los clientes se
  resincronicen al reconectar.

#### Instantánea por tick y cuadros a 60 Hz

`docs/07` §2.3 pide una instantánea por tick y que cada salida tome la más reciente. Por eso la
parte B configura el motor con `frame_rate_hz` = `tick_rate_hz`, sin cambiar la parte A, y
entrega al fan-out un cuadro cada `tick_rate_hz / frame_rate_hz` ticks. Si una instantánea que no
se envía trae topología, la topología viaja con el cuadro siguiente. `scene_state.frame` cuenta
los cuadros enviados.

Sin este cambio, `ingress_to_frame_emit` incluiría la espera hasta el tick de cuadro (p95 de
unos 15,8 ms) y el criterio A de la política de degradación se cumpliría siempre. Los cuadros
no forman parte del estado simulado ni del registro, así que `replay` no se ve afectado.

### Adaptadores

| Sección | Valor | Comportamiento |
|---|---|---|
| `io.hands` | `websocket` | `hand_frame` del `controller`, con el instante convertido al reloj del runtime (`t_rx − (t_ns − t_capture_ns)`) y `t_ingress` al entrar en Q1. Se registran como `sim.ws`. |
| `io.hands` | `none` | Sin manos (solo observadores). |
| `io.peripheral` | `websocket` | `peripheral_state` del `controller` al buzón S2. Sin mensajes durante `inputs.peripheral_timeout_ms` (100 ms), el periférico pasa a perdido (parada afirmada). Al irse el controlador, también. |
| `io.peripheral` | `sim_node` | Los `peripheral_state` mueven los interruptores de `starkpel_hid::SimNode`. El hilo `hid-io` lo lee con el protocolo serie (COBS, CRC, `STATUS`, latido del anfitrión con `host_state`). `connected: false` corta la línea del nodo, y también la cortan la ausencia de mensajes durante `inputs.peripheral_timeout_ms`, el tiempo anterior al primer mensaje y la salida del controlador (`ws-protocol` §7.3). Tras el primer mensaje el enlace tarda unos milisegundos en establecerse: el cliente debe esperar a ver `scene_state.peripheral.connected` antes de mandar órdenes que lo exigen, como `set_mode`. |
| `io.peripheral` | `tcp` | El protocolo serie sobre TCP con el ejecutable `pedal-node-sim` del firmware (`io.peripheral_tcp_addr`). Se reconecta solo; mientras no hay enlace, el periférico está perdido. |
| `io.peripheral` | `none` | Sin periférico: perdido siempre, así que la interacción nunca se habilita. |
| salida | WebSocket | `scene_state`, binarios y eventos (sección anterior). |

### Agente IoT

Opcional (`[agent]` con `enabled = true`). Sin broker, el runtime arranca y funciona igual: el
agente reintenta en segundo plano. La parte B implementa los cuatro traits de integración de
`starkpel-agent`:

- **ShadowApplier**: la calidad deseada (`low`, `medium` o `high`) entra al lazo como
  `sim_config` de causa `shadow`, una sola vez por cambio, y queda en el registro de sesión. El
  período de telemetría se guarda para el agente.
- **TelemetrySource**: salud (estado del supervisor, ticks perdidos, carga, memoria, disco con
  `df -P`, estado del enlace del periférico, conexiones) y latencias por etapa de las sondas.
- **CommandHandler**: autopruebas `clock`, `storage`, `case_store` (hash del manifiesto),
  `peripheral` y `runtime`; diagnóstico en JSON con versiones, contadores y adaptadores, sin
  datos del caso.
- **SessionSource**: los registros cerrados pendientes de subir (nunca el de la sesión activa).
- **Fin de sesión** (corrección de la integración extremo a extremo): al cerrarse una sesión, el
  puente lee el registro cerrado y emite el evento `session_ended` con `record_count` y
  `last_record_sha256`, el ancla con la que el plano de control verifica la subida. Después avisa
  al agente para que suba el registro. `session_started` no se emite.

Billetes de ensayo. Con `runtime.session.ticket_required = true` y agente, cada `start_session`
espera (como mucho 3 s) a `authorize_session` del agente con el operador nombrado por
`set_operator`. El permiso resultante (o su ausencia) se fija en el motor justo antes de evaluar
la orden. Además, una tarea refresca el permiso cada `agent.permit_refresh_ms`.

- Orden: el lector de la conexión espera a la comprobación antes de leer más mensajes, y el lazo
  pone ese `start_session` detrás de las órdenes de Q3 que ya esperaban
  (`rt::queue_control_command`). Así no adelanta a `confirm_case_identity` ni a `set_operator`
  enviados antes. Corrección hecha en la revisión: antes, la decisión del agente se evaluaba
  antes que las órdenes que aún estaban en Q3.
- Si el puente del agente no está, el `start_session` pasa a Q3 tal cual y el motor lo responde
  con el permiso que tenga, en vez de perderse sin `command_result`. Si el canal de decisiones
  está lleno, el puente reintenta durante unos 250 ms. Con
`ticket_required = false` el agente no autoriza nada y vale el permiso local de desarrollo.

### Configuración

`EdgeConfig` (TOML, campos desconocidos rechazados) tiene estas secciones:

- `[runtime]`: `RuntimeConfig` de la parte A.
- `[server]`: `bind`, `max_connections`, `send_buffer_bytes`.
- `[rt]`: `max_catchup_steps`, capacidades de Q1, Q3 y Q7.
- `[io]`: adaptadores, `peripheral_tcp_addr`, `hid_poll_ms`.
- `[case]`: `bundle_dir`, `pubkey`.
- `[display]`: rig de vistas y quilt anunciados en `hello`.
- `[agent]`: inquilino, dispositivo, broker, TLS, claves de confianza, `clock_rtc_backed`.
- `[agent.http]` (opcional; corrección de la integración extremo a extremo): `base_url` de la
  API del plano de control (`https://`, o `http://` solo con `allow_http = true`), `ca_pem`,
  `bearer_token_file` (token de dispositivo en un archivo) y `request_timeout_s` (1 a 600; 60 por
  defecto). Sin esta sección el agente no sincroniza casos ni sube registros de sesión.

Las rutas relativas se resuelven contra el directorio del archivo.

Ejemplos en `edge/config/` (una prueba comprueba que se cargan):

| Archivo | Uso |
|---|---|
| `dev-web-simulator.toml` | Desarrollo con el simulador web: `127.0.0.1:8765`, manos por WebSocket, nodo simulado en Rust, permiso local. |
| `headless.toml` | Sección `[runtime]` para `run --headless`, `replay` y `bench`. |
| `agent-dev.toml` | Agente contra un broker local sin TLS (solo en la misma máquina), con billetes obligatorios. |

### Pruebas de la parte B

| Prueba | Qué comprueba |
|---|---|
| `edge_ws::websocket_end_to_end_grab_and_resection` | Puerto efímero y paquete de prueba; un observador y un controlador; **cada** mensaje de texto validado contra `ws-server-message`; cada binario decodificado con `starkpel_core::ws`; `display.view_set` validado contra `view-set-description`; topología inicial; guion de 7,3 s por WebSocket (manos, pedal, órdenes). El agarre mueve partículas (> 1 mm); la resección sube `removed_volume_mm3` y cambia la versión de topología; recuentos de posiciones coherentes con `particle_count`; `command_result` con `ref_seq` solo para el emisor; ≥ 5 `latency_report`; `ping` y `pong`; `/healthz`. |
| `edge_ws::slow_client_loses_frames_without_delaying_the_loop` | Un cliente que no lee (búfer de recepción de 4 KiB): ticks ≥ 90 % de los esperados, ticks perdidos ≤ 1 %, cuadros descartados para él > 0, el cliente normal recibe ≥ 180 cuadros en 4 s y nadie se cierra. |
| `edge_ws::hostile_clients_get_errors_and_are_disconnected` | Sin `hello` (1008); JSON inválido o binario como primer mensaje (`hello_required`, 1008); tras el `hello`, JSON inválido, binario, tipo desconocido, `hello` duplicado, segundo controlador degradado a observador y `not_permitted` para `hand_frame` y órdenes, mensaje de 300 KB (`message_too_large`, 1009), basura persistente (`rate_limited`, 1008). |
| `edge_ws::http_serves_the_manifest_and_blobs_and_refuses_traversal` | Manifiesto y blobs byte a byte; `..`, rutas codificadas y nombres ajenos al manifiesto dan 404. |
| `edge_io::peripheral_rust_sim_node_clutch_stop_and_cut` y `..._websocket_mailbox_...` | Embrague: la sesión pasa a un estado interactivo (`active`, o `degraded` si la carga de la máquina hace bajar la calidad; antes la prueba exigía `active` y fallaba con la CPU cargada); parada: `stopped` y ningún agarre aunque se pellizque; corte de la línea del nodo y, en los dos adaptadores, silencio del controlador: `connected` false, parada afirmada, motivo `peripheral_lost`. |
| `edge_io::peripheral_firmware_executable_over_tcp` | Lo mismo con el ejecutable `pedal-node-sim` del firmware por TCP: `PEDAL_NODE_SIM` o compilación con CMake de `firmware/pedal-node`. Sin CMake ni compilador, la prueba imprime `IGNORED …` con el motivo y no falla. |
| `edge_io::agent_publishes_and_applies_the_shadow_with_an_embedded_broker` | Broker `rumqttd` embebido: presencia `online` y `offline`, sombra `reported`, telemetría de latencia y métricas válidas contra `mqtt-envelope`; la calidad deseada `low` llega al motor (`substeps` = 4); `start_session` rechazado sin billete; autopruebas y diagnóstico sin datos del caso. |
| `edge_io::agent_without_broker_the_runtime_still_works` | Con el agente apuntando a un puerto sin broker, el runtime arranca, abre sesión y para. |
| `edge_io::shutdown_ends_the_session_and_closes_a_valid_log` | Cierre ordenado: los clientes reciben 1001, el registro termina en `session_end` (`shutdown`), la cadena verifica (`complete`) y cada línea es válida contra `session-log-record`. |
| `edge_cli::headless_run_produces_a_log_that_replay_accepts_and_tampering_fails` | `run --headless` y su resumen; una segunda ejecución al mismo archivo se rechaza; `replay` coincide; un `state_hash` alterado hace fallar `replay`. |
| `edge_cli::headless_closes_an_open_session_with_an_end_session_command` | Un guion que deja la sesión abierta: el registro termina en `command` `end_session` (origen `local`, aplicada) y `session_end` `completed` del mismo tick, con el hash final del resumen; `replay` coincide y compara el hash final. |
| `edge_cli::verify_bundle_accepts_a_valid_bundle_and_rejects_a_tampered_one` | Paquete válido aceptado; blob alterado, manifiesto modificado y clave equivocada rechazados. |
| `edge_cli::selftest_and_bench_run_here` | `selftest` pasa; `bench --seconds 2` mide las etapas esperadas; `--seconds 0` falla. |
| `edge_cli::run_with_config_stops_cleanly_on_sigterm` | El binario con `--config`: sesión por WebSocket, SIGTERM, código 0 y registro completo terminado en `session_end`. |
| `edge_cli::example_configurations_parse_and_keep_the_loopback_default` | Los tres archivos de `edge/config/` se cargan y escuchan en la interfaz local. |
| `edge_cli::keys_csr_writes_a_private_key_once` | `keys csr` crea la clave con modo 0600 y la CSR, y una segunda ejecución no sobrescribe nada (código 2). |
| `edge::recorder_thread` (unitaria) | El hilo `recorder` escribe las líneas, y un fallo de creación llega al grabador en una llamada posterior. |
| `edge::rt::tests` (unitaria) | Una orden del canal de decisiones (`start_session` tras el billete) queda detrás de las órdenes de Q3 enviadas antes. |
| `edge::agent_bridge::tests` (unitaria) | El diagnóstico es siempre JSON completo dentro de `max_bytes` (con formato, compacto o error), nunca un documento cortado. |

### Medidas (`bench`)

Medido en este contenedor:

- Entorno:
  - `nproc` = 4;
  - CPU «Intel(R) Xeon(R) Processor»;
  - Linux 6.18;
  - rustc 1.97.0;
  - perfil `release` del espacio de trabajo (LTO thin, `codegen-units` = 1).
- Caso: paquete de referencia de `cloud/pipeline/scripts/make_reference_bundle.sh` (fantoma
  sintético por defecto, 1925 partículas y 8832 tetraedros de región simulable).
- Comando (desde `edge/`):
  `target/release/starkpel-edge bench --bundle /tmp/starkpel-ref/bundle --pubkey /tmp/starkpel-ref/public_key.json --seconds 10 --markdown`
  (configuración por defecto: 120 Hz, calidad configurada `medium`).
- Carga sintética:
  - sesión en modo ensayo con la herramienta de retracción;
  - una mano que alterna pellizco y apuntar a 59,5 Hz, sin sincronizar con el tick: su fase
    recorre el período del tick cada segundo, como un sensor no sincronizado;
  - pedal con el embrague pisado;
  - registro de sesión escrito por el hilo `recorder` en un directorio temporal.
- `capture_to_ingress` es 0 por construcción: no hay sensor.

Medida repetida en la revisión independiente, con el código corregido: dos ejecuciones
seguidas. El paquete de referencia se generó en un directorio de trabajo temporal y se pasó con
`--bundle` y `--pubkey`. Durante las medidas, otros procesos del contenedor mantenían una carga
media de 1,5 a 2,5 (`uptime`). La tabla es la segunda ejecución:

| etapa | n | p50 (µs) | p95 (µs) | p99 (µs) | máx (µs) |
|---|---:|---:|---:|---:|---:|
| capture_to_ingress | 554 | 0 | 0 | 0 | 0 |
| ingress_to_gesture | 554 | 4390 | 7929 | 8323 | 8373 |
| gesture_to_sim_step_end | 1119 | 1064 | 1359 | 1916 | 2351 |
| sim_step_end_to_frame_emit | 1119 | 32 | 61 | 97 | 269 |
| ingress_to_frame_emit | 554 | 5439 | 9043 | 9568 | 10215 |
| capture_to_frame_emit | 554 | 5439 | 9043 | 9568 | 10215 |
| sim_step | 1119 | 1064 | 1359 | 1916 | 2349 |

Resultado de esa ejecución: 1202 ticks de 1200 esperados; 0 ticks perdidos; 0 pasos de
recuperación; 0 overruns; cómputo máximo de un tick 2980 µs; 601 cuadros; 1 degradación de
calidad; estado final `degraded`. La primera ejecución dio el mismo p95 de
`ingress_to_frame_emit` (9043 µs), 0 ticks perdidos y un cómputo máximo de 5198 µs. Los p50
coinciden entre ejecuciones porque el histograma devuelve el punto medio de la cubeta.

La medida anterior de la construcción, con tres ejecuciones, dio un p95 de
`ingress_to_frame_emit` de 9306 µs, 0 ticks perdidos y estado final `degraded`.

Lectura de estas medidas:

- La espera de alineación con el tick (`ingress_to_gesture`, p95 ≈ 7,9 ms) consume casi todo el
  objetivo provisional de 10 ms, como prevé `docs/07` §3.3.
- El p95 de `ingress_to_frame_emit` queda a menos de 1 ms del objetivo. En alguna ventana de 2 s
  lo supera y la política baja la calidad un nivel (de ahí `degraded`), así que la tabla mezcla
  pasos en calidad media y baja.
- Estas cifras no dicen nada del hardware de destino ni de la latencia de extremo a extremo.

### Decisiones e interpretaciones de la parte B

- **Errores antes del `hello`.** El contrato dice que el `hello` del servidor es su primer
  mensaje (`seq` 0) y que un primer mensaje de otro tipo da `hello_required` fatal, pero no dice
  qué hacer con un primer mensaje que no es JSON, es binario o es un `hello` fuera de esquema.
  Se tratan todos como `hello_required` fatal. Así, el servidor nunca envía un `error` no fatal
  antes de su `hello`. Corrección hecha en la revisión: antes enviaba `invalid_json` con `seq` 0
  y luego el `hello` con `seq` 1.
- **Ritmo sostenido de `hand_frame`.** «Más de 240 por segundo de forma sostenida» se interpreta
  como más de 480 en una ventana de 2 s (valor provisional).
- **Tamaño de mensaje.** Los textos de más de 262 144 bytes y hasta 1 MiB reciben
  `message_too_large` y cierre 1009. Por encima de 1 MiB, la capa WebSocket corta la conexión
  sin mensaje `error`.
- **Posiciones al conectar con la simulación inactiva.** Se envían las posiciones de reposo del
  caso (las del tick de carga) con la versión de topología vigente, para cumplir «una al
  conectar».
- **Periférico `none`.** El contrato no tiene una fuente «sin periférico». Se registra como
  `sim_ws` con el periférico perdido todo el tiempo. El nodo por TCP se registra como `link_sim`.
- **Reloj y billetes.** El agente no detecta la sincronización NTP. Con
  `agent.clock_rtc_backed = false` (por defecto), los billetes no autorizan nada hasta que algo
  marque el reloj como sincronizado. En una placa con reloj de batería se pone a `true`.
- **Disco en la telemetría.** Se obtiene con `df -P -k`. Si la orden no está, se informa 0/0.

## Límites / no implementado

### Parte A

- **Una instantánea cada dos ticks.** El motor emite un cuadro cada `tick_rate_hz /
  frame_rate_hz` ticks (cada 2 por defecto). `docs/07` §2.3 pide una instantánea por tick y que
  cada salida tome la más reciente. Para tenerla, configurar `frame_rate_hz` = `tick_rate_hz`.
  La topología solo viaja cuando cambia, así que una salida que descarte cuadros debe guardar la
  última topología. La parte B hace exactamente eso (véase «Instantánea por tick y cuadros a
  60 Hz»); `run --headless` y `replay` usan el motor tal cual.
- **Retraso de las órdenes del pedal.** Las órdenes que genera el pedal auxiliar se evalúan un
  tick después de la pulsación (unos 8,3 ms).
- **Proximidad en modo función.** No se calcula: la consulta de proximidad solo existe en ensayo,
  con el modelo de tejido. Los avisos de distancia a marcas se calculan sobre las sondas de las
  acciones.
- **Límite de sondas de grosor.** Hay como mucho 256 sondas por eliminación (muestreo uniforme),
  así que en resecciones muy grandes la detección de perforación es por muestreo.
- **Tomas con nombre.** `start_recording` y `stop_recording` solo delimitan tomas mediante
  órdenes registradas. No hay archivos separados por toma.
- **Tope de órdenes por tick.** El motor no aplica `inputs.max_commands_per_tick`: evalúa todas
  las órdenes que recibe. El tope corresponde a quien vacía la cola (parte B).
- **Pantalla de campo de luz.** `LightFieldDisplay` solo está definido, sin implementación.
- **Sin pruebas de rendimiento con aserciones.** Las cifras se imprimen, no se comprueban.
- **Fallo del grabador.** Tras un fallo de escritura, el registro de esa sesión se queda en el
  prefijo escrito hasta entonces (`incomplete`, reproducible hasta ahí) y la sesión pasa a
  `fault`. No hay reintento ni registro alternativo.
- **`fault` sin sesión.** No tiene salida sin reiniciar el proceso (véase «Interpretaciones de
  contrato»).
- **`config_matches` es orientativo.** La huella de la configuración incluye ajustes que no
  afectan al estado simulado. En particular, la parte B graba con `frame_rate_hz` =
  `tick_rate_hz`, así que reproducir un registro del servidor con la configuración de origen da
  `config_matches` = `false` aunque los `state_hash` coincidan.

### Parte B

- **Sin controlador de pantalla real.** No hay salida `out-lightfield`: la única salida es el
  WebSocket y `LightFieldDisplay` sigue sin implementación. `hello.display.view_set` describe la
  geometría configurada, no una pantalla medida.
- **Sin sensor de manos real.** Las manos llegan solo por WebSocket (simulador web) o por guion
  (`--headless`).
- **Sin puerto serie real.** El protocolo del periférico se ejercita con el nodo simulado en Rust
  y con el ejecutable `pedal-node-sim` por TCP. No hay transporte de puerto serie (`/dev/tty*`).
- **Sin autenticación ni TLS en HTTP y WebSocket.** El protocolo v1 no los define. Por eso la
  dirección por defecto es `127.0.0.1`.
- **Sincronización del reloj.** El runtime no detecta NTP. Los billetes dependen de
  `agent.clock_rtc_backed` (véase «Decisiones e interpretaciones de la parte B»).
- **Memoria en el lazo.** `docs/07` pide no reservar memoria tras el calentamiento. El motor de la
  parte A y la entrega de cuadros (copia de posiciones, vectores de eventos) sí reservan en cada
  tick. No se ha medido su efecto aparte del de `bench`.
- **Sin watchdog que actúe.** `/healthz` y el monitor informan de un lazo parado o atrasado, pero
  nada reinicia el proceso.
- **Una sesión por ejecución `--headless`.** El registro va a un único archivo. Un guion que abra
  una segunda sesión la verá fallar en el grabador, con el incidente de integridad.
- **Sin carga de caso en caliente.** El caso se carga al arrancar. Cambiarlo exige reiniciar el
  proceso, y no hay sincronización de casos desde el agente hacia el motor.
- **El margen frente al objetivo de 10 ms es pequeño** en este contenedor (véase «Medidas»): con
  la configuración por defecto, la política de latencia baja la calidad durante un `bench` de
  10 s.
