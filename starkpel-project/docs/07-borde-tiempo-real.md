# 07 · Borde: lazo de tiempo real, interacción y simulación

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

Este documento describe cómo se construye el runtime de la mesa (`starkpel-edge`): hilos, lazo de
paso fijo, sondas de latencia, supervisor de seguridad, determinismo, grabación y reproducción,
modelo de interacción por gestos, simulación de tejido, geometría multivista y adaptadores de
entrada y salida.

## Cómo leer este documento

- **Nada de lo descrito aquí está medido.** No existe todavía el runtime y no hay hardware en el
  entorno de construcción. Las cifras llevan una de estas marcas:
  - **[P]** objetivo de diseño provisional: valor de partida, configurable, por validar con
    hardware y con usuarios.
  - **[E]** aritmética: se deduce de otras cifras del documento y se muestra la operación.
  - **[S]** supuesto sobre hardware o plataforma que nadie ha verificado.
- **Fuente de verdad de los formatos:** `contracts/`. Este documento explica y decide; no redefine
  campos. Si algo de aquí contradice a `contracts/`, gana `contracts/`.
- **Origen de las decisiones.** «Brief» es una decisión vinculante del proyecto. «Análisis de
  borde» es una propuesta del análisis experto de borde e IoT que este documento adopta; se dice
  expresamente cuando se adopta y cuando se descarta por contradecir al brief o a `contracts/`.
- Estado de todo lo descrito: **Planificado**, salvo los crates `starkpel-sim` y
  `starkpel-lightfield`, que ya existen en el repositorio. La referencia de su comportamiento
  real es su código y, cuando lo tengan, su README (al revisar este documento,
  `starkpel-lightfield` lo tenía y `starkpel-sim` aún no).

## 1. Proceso e hilos

El borde es **un solo proceso** (`starkpel-edge`) que contiene el lazo de tiempo real y el agente
IoT (decisión adoptada del análisis de borde; véase
[ADR-011](adr/ADR-011-un-proceso-lazo-sin-esperas.md)). La regla que ordena todo lo demás es:

> **El hilo del lazo no hace entrada ni salida y no espera a nadie.**

| Hilo o tarea | Crate | Función | Puede bloquear |
|---|---|---|---|
| `rt-loop` | `starkpel-runtime` | Hilo dedicado del sistema operativo. Ejecuta el tick de 120 Hz: entradas, supervisor, gestos, simulación, instantánea de escena, sondas | No |
| `hands-in` | `starkpel-runtime` (adaptadores) | Recibe cuadros de manos del adaptador activo (sensor, WebSocket o reproducción), los valida, les pone `t_ingress` y los encola | Sí |
| `hid-io` | `starkpel-hid` | Lee y escribe el transporte serie: COBS, CRC, tramas del nodo, `HOST_HEARTBEAT` | Sí |
| `recorder` | `starkpel-runtime` | Único escritor del registro de sesión: asigna `seq`, calcula `prev`, escribe y sincroniza a disco | Sí |
| `out-ws` | `starkpel-runtime` | Servidor HTTP y WebSocket: serializa y envía `scene_state` y tramas binarias, recibe órdenes y entradas simuladas | Sí |
| `out-lightfield` | `starkpel-runtime` | Punto de extensión para el controlador de la pantalla real. **No implementado** (requiere hardware y SDK del fabricante) | Sí |
| `telemetry` | `starkpel-runtime` | Agrega las muestras de las sondas, calcula percentiles, emite `latency_report` cada segundo | Sí |
| `agent` | `starkpel-agent` | MQTT, sombra, comandos, almacenar y reenviar, sincronización de casos, OTA, subida de sesiones | Sí |
| `watchdog` | `starkpel-runtime` | Vigila que el contador de ticks avance | Sí |

Reglas del hilo `rt-loop`:

1. No reserva memoria después del calentamiento inicial (búferes dimensionados al cargar el caso).
2. No llama a archivos, red ni registro de texto.
3. No toma bloqueos que puedan esperar: usa colas de un productor y un consumidor, valores
   atómicos e intentos de bloqueo que no esperan.
4. No lee el reloj para decidir nada que afecte al estado simulado (sección 6). Solo lo lee para
   dormir hasta el siguiente tick y para las sondas.

### 1.1 Colas y buzones

Todas las capacidades son **[P]**.

| Id | De → a | Tipo | Capacidad | Si se llena |
|---|---|---|---|---|
| Q1 | `hands-in` → `rt-loop` | cola 1 productor / 1 consumidor | 8 cuadros | Se descarta el más antiguo y se cuenta (`hands_frames_dropped`) |
| S2 | `hid-io` → `rt-loop` | buzón de último valor (niveles) más indicadores retentivos `stop_latched` y `aux_latched`, leídos y borrados de forma atómica en cada tick | 1 | No aplica: solo vale el último nivel; los indicadores retentivos garantizan que una parada o una pulsación más corta que un tick no se pierdan |
| Q3 | `out-ws`, `agent`, guion → `rt-loop` | cola de varios productores | 64 órdenes | Se rechaza al emisor (error `rate_limited` por WebSocket) |
| Qx | `watchdog`, `telemetry`, `recorder` → `rt-loop` | cola de decisiones que dependen del reloj | 16 | Se rechaza al emisor y se cuenta |
| Q4 | `rt-loop` → `recorder` | cola 1 productor / 1 consumidor | 8192 registros | Condición `integrity_incident` (sección 5): no se ensaya sin registro |
| S5 | `rt-loop` → salidas | instantánea de escena de último valor (triple búfer) | 1 | No aplica: cada salida toma la más reciente |
| Q6 | `rt-loop` → `telemetry` | anillo de muestras de sondas | 16 384 | Se pierde la muestra y se cuenta (`probe_samples_dropped`) |
| Q7 | `rt-loop` → `out-ws`, `agent` | difusión de eventos | 1024 | Un consumidor lento pierde `scene_state` antiguos, nunca eventos (regla de contrapresión de `contracts/specs/ws-protocol.md`, sección 4.3) |

Con unos 720 registros por segundo en el peor caso previsto (120 `input_hands` + 120
`input_peripheral` como cota + órdenes y derivados) **[E]**, Q4 da un margen de unos 11 s
**[E: 8192 / 720]** antes de saturarse.

## 2. Lazo de paso fijo

### 2.1 Instante de cada tick

- Tasa: `tick_rate_hz` = 120 **[P, brief 5.5]**. `dt` = 1/120 s, constante. Nunca hay paso
  variable (RNF-01).
- El instante previsto del tick `n` es `t0 + (n × 1 000 000 000) / 120` nanosegundos, con
  aritmética entera: no se acumula error de redondeo.
- **Política de atraso (decisión adoptada del análisis de borde).** Si al terminar un tick ya
  pasó el instante del siguiente, el lazo **no ejecuta ticks de recuperación en ráfaga**: desplaza
  `t0`, incrementa `ticks_slipped` y sigue. El estado simulado depende del número de tick y de las
  entradas registradas, no de la hora, de modo que el determinismo no se ve afectado. El tiempo
  simulado queda retrasado respecto del reloj y se informa (RNF-06).

### 2.2 Orden dentro de un tick

1. **Entradas, sin esperar**: instantánea del periférico (S2), hasta 4 cuadros de manos (Q1),
   hasta 8 órdenes (Q3), decisiones externas (Qx).
2. **Registro de entradas**, en orden fijo: `input_peripheral` (solo si cambió), `input_hands`,
   `command`, decisiones externas (`sim_config`).
3. **Supervisor** (sección 5).
4. Si el estado no congela la simulación: filtros → reconocedores → máquina de interacción → **un
   paso de simulación** con sus subpasos.
5. **Posproceso**: medidas, avisos y registros derivados; `state_hash` si `n mod 120 = 0`;
   publicación de la instantánea de escena en S5.
6. **Sondas**: se escriben enteros en Q6.

Con el supervisor en `stopped` o `fault` (congelado) se ejecutan los pasos 1, 2, 3, 5 y 6: el
lazo sigue leyendo entradas y registrándolas, pero no avanza la simulación ni la reproducción.

### 2.3 Cuadros de escena y salidas

- El lazo **publica una instantánea en cada tick** (120 Hz). Cada salida toma la más reciente a
  su propia tasa: `frame_rate_hz` = 60 por defecto **[P, brief 5.5]** para el servidor WebSocket;
  la de la pantalla, la que fije su controlador.
- Esta es una decisión adoptada del análisis de borde, y es compatible con el brief («producción
  de cuadros de escena a la tasa de la pantalla»): los cuadros se **emiten** a la tasa de la
  pantalla; lo que ocurre en cada tick es solo el intercambio de un búfer.
- Motivo: si el lazo solo produjera una instantánea cada dos ticks, la espera estructural hasta
  el siguiente cuadro tendría por sí sola un percentil 95 de 15,83 ms **[E: 0,95 × 16,67 ms]**,
  incompatible con el objetivo de 10 ms de RNF-02.
- Orden de envío por cuadro en el WebSocket (contrato): `SURFACE_TOPOLOGY` si cambió,
  `PARTICLE_POSITIONS`, `scene_state`, todos con el mismo `tick`.

## 3. Sondas de latencia y presupuesto

### 3.1 Instantes y etapas

Los nombres de etapa son los del contrato (`common.latency_stage`). Este documento fija qué
instante abre y cierra cada una (decisión de arquitectura que resuelve el punto pendiente de
`02-requisitos-no-funcionales.md`, sección 9):

| Instante | Quién lo toma | Definición |
|---|---|---|
| `t_capture` | adaptador de manos | `t_capture_ns` del cuadro, referido al reloj monótono del runtime. Con entrada por WebSocket se convierte como indica `contracts/specs/ws-protocol.md`, sección 3 |
| `t_ingress` | `hands-in` | Instante en que el adaptador entrega el cuadro validado a la cola Q1 |
| `t_gesture_done` | `rt-loop` | Fin del reconocimiento de gestos en el tick que consumió el cuadro |
| `t_sim_done` | `rt-loop` | Fin del paso fijo de ese tick |
| `t_emit` | `rt-loop` | **Publicación en S5 de la instantánea de ese tick** (entrega al canal de salida). No es la escritura en el *socket* ni el dibujo en la pantalla |

| Etapa (`stage`) | Intervalo |
|---|---|
| `capture_to_ingress` | `t_capture` → `t_ingress` |
| `ingress_to_gesture` | `t_ingress` → `t_gesture_done`. **Incluye la espera de alineación** hasta el tick siguiente |
| `gesture_to_sim_step_end` | `t_gesture_done` → `t_sim_done` |
| `sim_step_end_to_frame_emit` | `t_sim_done` → `t_emit` |
| `ingress_to_frame_emit` | `t_ingress` → `t_emit`. Es la que se compara con `targets.runtime_p95_us` (RNF-02) |
| `capture_to_frame_emit` | `t_capture` → `t_emit`. No incluye sensor ni pantalla |
| `sim_step` | Duración del paso fijo con sus subpasos |

Consecuencias que deben quedar a la vista:

- El retardo entre `t_emit` y el envío efectivo por cada salida (hasta un período de cuadro)
  **no está dentro de `ingress_to_frame_emit`** y el contrato v1 no tiene una etapa para él. Es
  un límite declarado de la medición; véase [12-supuestos-y-limites.md](12-supuestos-y-limites.md).
- El tramo de pantalla no se puede medir desde el runtime (RNF-03 no es verificable en v0.1).

### 3.2 Cálculo

- `rt-loop` solo escribe enteros (nanosegundos) en el anillo Q6. La tarea `telemetry` calcula.
- Percentiles por **rango más cercano**: el percentil `p` de `N` muestras ordenadas es la muestra
  de posición `ceil(p × N / 100)`, contando desde 1. Esta definición es la **referencia exacta**.
  El runtime puede obtener los percentiles de un histograma de cubetas en lugar de ordenar las
  muestras, siempre que declare el error máximo de cubeta y que una prueba compare su resultado
  con el cálculo exacto dentro de ese error (RNF-04).
- Ventana local de 1 s para `latency_report` **[P]**; ventana de `telemetry.period_s` para
  `telemetry/latency`.
- Las cubetas de histograma propuestas por el análisis de borde (para reagregar ventanas en la
  nube) **no se adoptan en v1** porque el contrato `telemetry-latency` transporta el resumen por
  etapa sin cubetas. Consecuencia: la nube no puede combinar percentiles de ventanas distintas;
  solo puede contarlas y compararlas con el objetivo.

### 3.3 Desglose del presupuesto del tramo de software (provisional)

Ninguna fila es una medida. La suma de percentiles 95 es una cota conservadora del percentil 95
de la suma.

| Tramo | Cifra p95 | Clase |
|---|---|---|
| Espera de alineación de un sensor no sincronizado con el tick (uniforme en [0, 8,33) ms) | 7,92 ms | **[E: 0,95 × 8,333]** |
| Filtros y reconocimiento de gestos | 0,30 ms | **[P]** |
| Paso de simulación (`sim_step`) | 1,50 ms | **[P]** |
| Posproceso y publicación de la instantánea | 0,20 ms | **[P]** |
| **Total frente al objetivo de 10 ms (RNF-02)** | **9,92 ms** | **[E]** |

La espera de alineación consume casi todo el objetivo. De ahí salen dos consecuencias de diseño:
el presupuesto de cómputo por tick es de unos 2 ms **[E]**, y sincronizar la captura del sensor
con el tick (si el hardware lo permite, **[S]**) es la mejora con más efecto.

### 3.4 Cotas de extremo a extremo (provisionales, no medibles en v0.1)

| Tramo | Cota | Clase |
|---|---|---|
| Sensor de manos: movimiento → cuadro entregado | 25,00 ms | **[P][S]** |
| Alineación con el tick | 8,33 ms | **[E]** |
| Cómputo del tick | 2,00 ms | **[P]** |
| Antigüedad de la instantánea cuando la toma la salida | 8,33 ms | **[E]** |
| Dibujo multivista | 16,67 ms | **[P][S]** |
| Barrido de la pantalla | 16,67 ms | **[P][S]** |
| **Total frente al objetivo de 80 ms (RNF-03)** | **77,00 ms** | **[E]** |

### 3.5 Reacción a las entradas del periférico (cotas, [E])

| Suceso | Cota | Composición |
|---|---|---|
| Embrague pisado → efecto en el lazo | ≈ 16,3 ms | antirrebote 5 ms + ciclo del nodo 1 ms + transporte 2 ms **[P]** + un tick 8,33 ms |
| Parada con `EVENT` recibido | ≈ 11,3 ms | 1 ms + 2 ms + 8,33 ms |
| Parada con el `EVENT` perdido | ≈ 31,3 ms | espera al siguiente `STATUS` (20 ms) + lo anterior |
| Cable cortado | ≈ 108,3 ms | 100 ms sin `STATUS` + un tick |

## 4. Política ante el exceso de presupuesto

Decisión adoptada del análisis de borde, recortada a lo que el brief y el contrato permiten:

| Parámetro | Valor |
|---|---|
| Ventana de evaluación | deslizante, de 240 ticks (2 s) **[P]** |
| Criterio A: presupuesto de latencia (RNF-02, RNF-08) | el p95 de `ingress_to_frame_emit` en la ventana supera `targets.runtime_p95_us` |
| Criterio B: protección del tick | el p95 del cómputo del tick en la ventana supera 6,0 ms, o al menos 12 ticks de la ventana lo superan **[P]** |
| Condición de degradación | se cumple A o B |
| Acción | bajar un nivel de calidad (`high` → `medium` → `low`); condición `latency_budget_exceeded`; estado `degraded`; alarma `latency_target_exceeded` (`raised`) |
| Separación mínima entre cambios | 5 s **[P]** |
| Recuperación | tras 30 s seguidos sin cumplirse A ni B, con el p95 del cómputo del tick por debajo de 3,0 ms y sin ningún agarre activo, subir un nivel **[P]**. La condición se desactiva, y la alarma pasa a `cleared`, cuando la calidad vuelve a `configured_quality` |

Por qué dos criterios: el objetivo de RNF-02 se mide sobre `ingress_to_frame_emit`, que incluye
la espera de alineación (sección 3.3) y puede excederse con un cómputo de solo 2 o 3 ms; el
criterio B protege además contra el atraso del propio lazo, que el criterio A no ve cuando no
llegan cuadros de manos. El criterio A solo se evalúa en ventanas con muestras.

- La evaluación la hace la tarea `telemetry` (depende del reloj). Su decisión entra al lazo por
  Qx y se convierte en un registro **`sim_config`** antes de tener efecto, de modo que la
  reproducción la reinyecta en el mismo tick (RNF-07, RNF-08).
- **La degradación no pausa** (RNF-08): `degraded` admite gestos igual que `active`.
- El análisis de borde proponía además pausar por sobrecarga y deshabilitar el ensayo tras varias
  pausas. **No se adopta**: el contrato no tiene esa condición de supervisor y RNF-08 la excluye.
  Si el nivel `low` tampoco cabe en el presupuesto, el runtime permanece en `degraded` y lo
  informa; qué hacer entonces es una pregunta abierta (documento 12).
- Niveles de calidad en `starkpel-sim` (existente): `low` = 4, `medium` = 8, `high` = 16 subpasos
  por paso **[P]**.

## 5. Supervisor de seguridad

Los estados y condiciones son los del contrato (`common.supervisor_state`,
`common.supervisor_reason`; semántica en `contracts/specs/ws-protocol.md`, sección 6). El
supervisor se evalúa **dentro del tick** (paso 3), en orden fijo, a partir de las entradas
registradas en ese tick, de contadores de ticks y de decisiones externas ya convertidas en
registros. No lee el reloj.

```mermaid
stateDiagram-v2
    [*] --> idle
    idle --> ready: caso cargado y permiso de sesion
    ready --> idle: se pierde caso o permiso
    ready --> active: start_session aplicado
    active --> degraded: latency_budget_exceeded
    degraded --> active: presupuesto recuperado
    active --> paused: tracking_lost, user_request u operator_handover
    degraded --> paused: tracking_lost, user_request u operator_handover
    paused --> active: condiciones despejadas
    active --> stopped: stop_asserted o peripheral_lost
    degraded --> stopped: stop_asserted o peripheral_lost
    paused --> stopped: stop_asserted o peripheral_lost
    stopped --> active: parada liberada y periferico conectado
    active --> fault: sim_unstable, integrity_incident o internal_error
    degraded --> fault: sim_unstable, integrity_incident o internal_error
    paused --> fault: sim_unstable, integrity_incident o internal_error
    stopped --> fault: sim_unstable, integrity_incident o internal_error
    fault --> active: reset de alcance rehearsal o all
    active --> ready: end_session
    fault --> ready: end_session
```

El diagrama simplifica: con sesión activa el estado **no es una transición sino una función** de
las condiciones activas, con la precedencia `fault` > `stopped` > `paused` > `degraded` >
`active`. `reasons` lista todas las condiciones activas.

| Condición | La activa | La desactiva | Efecto de entrada |
|---|---|---|---|
| `stop_asserted` | nivel `stop_asserted` del periférico o indicador `stop_latched` | parada liberada (el nodo exige 50 ms estables) | congelar simulación y reproducción, soltar agarres, desarmar |
| `peripheral_lost` | más de 100 ms sin `STATUS` válido (o el equivalente simulado) | vuelve a haber `STATUS` válidos | igual que `stop_asserted` |
| `tracking_lost` | se pierde el seguimiento de una mano que estaba actuando, o ninguna mano supera la compuerta de confianza con el embrague pisado (sección 7.2) | seguimiento válido recuperado | soltar agarres, cancelar la acción no confirmada, desarmar |
| `user_request` | gesto `open_palm` con el embrague pisado | **enclavada**: primer tick con el embrague suelto | soltar agarres, cancelar la acción no confirmada |
| `operator_handover` | `set_operator` con un usuario distinto durante la sesión | **enclavada**: primer tick con el embrague suelto | cancelar, soltar, desarmar |
| `latency_budget_exceeded` | registro `sim_config` de degradación (sección 4) | registro `sim_config` de recuperación | bajar calidad |
| `sim_unstable` | el paso de simulación informa divergencia (posiciones no finitas) | `reset` (`rehearsal` o `all`) o `end_session` | congelar |
| `integrity_incident` | fallo al releer el paquete cargado; error de escritura del registro o saturación de Q4 | `reset` o `end_session`, si la causa desapareció | congelar |
| `internal_error` | error interno no clasificado | `reset` o `end_session` | congelar |

Reglas adicionales:

1. **Volver a actuar exige un gesto deliberado** (RC-54). Tras `stopped` o `paused`, ninguna
   acción se reanuda sola: los agarres se soltaron, la herramienta quedó desarmada y los
   reconocedores exigen un inicio de gesto nuevo (sección 7.3). Las condiciones enclavadas exigen
   además soltar el embrague.
2. **El embrague suelto no es una pausa**: solo hace falso `interaction_enabled`.
3. **Vigilancia de avance.** Si el contador de ticks no avanza durante 250 ms **[P]**, `hid-io`
   anuncia `host_state` = `fault` al nodo (el LED lo muestra aunque la pantalla esté congelada);
   si la situación dura 5 s **[P]**, el proceso termina para que el gestor de servicios lo
   reinicie **[S]**. Si el proceso entero muere, los latidos cesan y el nodo activa
   `host_timeout` a los 500 ms.
4. **Anuncio al nodo**: `idle`/`ready` → 0; `active`/`degraded` → 1; `paused`/`stopped` → 2;
   `fault` → 3 (`contracts/specs/pedal-protocol.md`).
5. **Fuera del lazo**: cada transición produce un registro `supervisor`, un `event`
   `supervisor_transition` y, cuando corresponde, una alarma por MQTT (`stop_asserted`,
   `peripheral_lost`, `tracking_loss_sustained`, `latency_target_exceeded`, `sim_unstable`,
   `integrity_incident`).

El análisis de borde proponía siete estados internos (`Ready`, `Engaged`, `TrackingHold`…) y
causas de pausa que el contrato no tiene (`overload`, `recorder_backpressure`, `output_lost`).
**Gana el contrato**: los estados públicos son los siete de `common.supervisor_state`; la
saturación del grabador se expresa como `integrity_incident`. La pérdida del adaptador de
pantalla real no tiene condición propia en v1 (documento 12).

### 5.1 Armado de herramientas destructivas y eventos de riesgo

Semántica completa en `contracts/specs/ws-protocol.md`, secciones 6.1 y 6.2. Lo que añade este
documento es dónde vive cada cosa:

- `tool_armed` y `pending_risks` son **estado del lazo**: se evalúan dentro del tick, viajan en
  `scene_state` y quedan en el registro (`tool_arming`, `risk_event`, `risk_ack`). No son una
  decisión de la interfaz.
- La pulsación corta o larga del pedal auxiliar se decide en el lazo, contando ticks sobre los
  registros `input_peripheral`: umbral `ceil(aux_long_press_ms × tick_rate_hz / 1000)` = 72 ticks
  con los valores por defecto **[E: 0,6 s × 120]**. La corta actúa al soltar; la larga, al cruzar
  el umbral. El firmware solo informa niveles.
- Una herramienta destructiva solo elimina tejido si está armada, `interaction_enabled` es
  verdadero y `pending_risks` está vacía.
- **Perforación** (`perforation`) y **violación de límite** (`hard_limit_violated`) no se
  bloquean (brief 9.3, RC-53): se emite el evento de severidad `high` y no se elimina más tejido
  hasta `acknowledge_risk`. Cómo se detectan: sección 8.4.

## 6. Determinismo, grabación y reproducción

**Qué se garantiza** (RNF-07): con el mismo binario, la misma arquitectura, el mismo paquete de
caso (`manifest_sha256`) y la misma configuración, reproducir un registro produce los mismos
`state_hash` en los mismos ticks. **No se promete entre procesadores o compiladores distintos.**

Reglas:

1. El estado simulado es función del estado inicial, del número de tick y de la secuencia de
   registros de entrada (`session_start`, `input_hands`, `input_peripheral`, `command`,
   `sim_config`).
2. Ninguna lectura de reloj influye en el estado simulado. Los tiempos de permanencia de los
   gestos, el umbral del pedal auxiliar y los plazos del supervisor se cuentan **en ticks**. El
   filtro 1€ usa las diferencias de `t_capture_ns`, que están en el registro.
3. Toda decisión que dependa del reloj (cambio de calidad, pérdida del enlace periférico) se
   convierte en un registro con número de tick antes de tener efecto.
4. La simulación corre en un solo hilo, con orden fijo de restricciones (así lo implementa
   `starkpel-sim`). No se itera sobre colecciones de orden no determinista ni se eligen rutas de
   código en tiempo de ejecución según las capacidades del procesador.
5. Cualquier fuente pseudoaleatoria usa una semilla registrada. En el MVP no hay ninguna.
6. **Entradas idénticas al reproducir.** El lazo debe consumir exactamente los valores que quedan
   escritos. El análisis de borde proponía cuantizar las manos al ingresar (micrómetros enteros y
   milésimas de confianza). Se adopta como **requisito** la propiedad («el valor consumido es el
   valor que se vuelve a leer del registro») y se deja a `starkpel-core` el medio: cuantización
   al ingresar o escritura de números con ida y vuelta exacta. Debe existir una prueba que lo
   demuestre con el registro real.

### 6.1 Registro de sesión

Formato, tipos de registro, cadena de *hashes*, preimagen de `state_hash` y veredictos:
`contracts/specs/session-log.md`. Decisiones de este documento:

- Archivo `<session_id>.jsonl` en el directorio de sesiones de la mesa; solo-anexar.
- El hilo `recorder` es el único escritor. Entrega los datos al sistema operativo en cada lote y
  fuerza la sincronización a disco cada segundo **[P]** y en `session_end`. Un corte de energía
  pierde como máximo ese intervalo.
- `state_hash` cada 120 ticks **[P]**, tras cada `snapshot` `save` y en `session_end`.
- **Fallo de escritura o saturación de Q4** ⇒ condición `integrity_incident` ⇒ `fault`. No se
  ensaya sin registro (RC-23).
- **Recuperación tras una caída**: al arrancar, un registro sin `session_end` se conserva tal
  cual; su veredicto será «íntegro e incompleto» o «cadena rota», según el contrato. No se
  reescribe ni se trunca dentro del archivo original.
- **Volumen: sin medir.** Lo único comprobado es el tamaño de un registro de ejemplo: en
  `contracts/vectors/session-log-chain.jsonl`, el registro `input_hands` con una mano de 26
  articulaciones ocupa 908 bytes (medido en este entorno sobre ese archivo). A 120 cuadros por
  segundo eso serían unos 0,39 GB por hora y por mano seguida **[E: 908 × 120 × 3600]**, y del
  orden del doble con dos manos. El vector usa pocos decimales, así que un registro real puede
  ocupar más. Es una orden de magnitud para dimensionar disco y subida, no una medida del
  runtime (RNF-55); véase la pregunta abierta sobre compresión y tasa de registro (documento 12).

### 6.2 Reproducción

`starkpel-edge replay` sustituye los adaptadores de manos y periférico y las colas Q3 y Qx por
lectores del registro, que entregan cada registro en el tick que indica. Dos modos:

- **Verificación**: sin esperas; comprueba primero la cadena completa, después compara cada
  `state_hash` y devuelve el primer tick divergente (UC-33).
- **Visualización**: al ritmo original o acelerado, con las salidas activas.

Antes de reproducir se comprueba que el binario, `manifest_sha256` y la configuración coinciden
con los de `session_start`. Si no coinciden, solo se permite la visualización y se rotula «no
verificable». Durante la reproducción el detector de pulsaciones del pedal auxiliar está
desactivado: sus efectos ya figuran como órdenes con origen `pedal` (contrato).

## 7. Modelo de interacción por gestos

### 7.1 Tubería

```mermaid
flowchart LR
    HF[hand-frame<br/>26 articulaciones por mano] --> CG[Compuerta de confianza<br/>y plausibilidad]
    CG --> F1[Filtro 1 euro<br/>por articulación]
    F1 --> FE[Rasgos de la mano]
    FE --> RC[Reconocedores<br/>máquinas de estados]
    RC --> IM[Máquina de interacción<br/>herramienta + modo + embrague]
    PE[Periférico: embrague,<br/>parada, auxiliar] --> IM
    CMD[Órdenes] --> IM
    IM --> SC[Escena: transformación,<br/>plano de corte, medidas]
    IM --> SIM[Simulación: agarre,<br/>resección, incisión]
    IM --> EV[gesture_event,<br/>registros derivados]
```

Todo vive en `starkpel-gesture` (filtros, rasgos, reconocedores, máquina de interacción) y se
ejecuta dentro del tick. Marco de coordenadas, orden de articulaciones y regla de la normal de la
palma: `contracts/specs/coordinate-frames.md`.

### 7.2 Compuerta y filtro

Todos los valores son **[P]** y configurables (RNF-71).

| Elemento | Regla | Valor por defecto |
|---|---|---|
| Compuerta de confianza | Una mano actúa si su confianza supera el umbral de entrada y deja de actuar por debajo del de salida (histéresis) | entrada ≥ 0,70; salida < 0,50 |
| Antigüedad del cuadro | Un cuadro con `t_ingress − t_capture` mayor que el límite se trata como inválido | 50 ms |
| Plausibilidad | Un cuadro en el que alguna articulación se desplaza a más velocidad que el límite respecto del cuadro anterior se descarta y se cuenta | 8 m/s |
| Seguimiento perdido | Ticks consecutivos sin cuadro válido de la mano | 12 ticks (100 ms) **[E]** |
| Seguimiento recuperado | Ticks consecutivos con cuadro válido antes de admitir un gesto nuevo | 36 ticks (300 ms) **[E]** |
| Filtro 1€ | Uno por coordenada de cada articulación; frecuencia de corte adaptativa. Parámetros `min_cutoff_hz`, `beta`, `d_cutoff_hz` | 1,0 Hz; 0,05; 1,0 Hz |

El filtro 1€ es el filtro paso bajo de corte adaptativo conocido por ese nombre; aquí se usa su
formulación habitual (suavizado exponencial de la posición con una frecuencia de corte que crece
con la velocidad filtrada). El intervalo entre muestras se toma de `t_capture_ns`, no del reloj.

### 7.3 Rasgos y reconocedores

Los rasgos usan las definiciones de `contracts/vectors/hand-poses.json` (`feature_definitions`):

| Rasgo | Definición |
|---|---|
| `pinch_aperture_m` | Distancia entre `thumb_tip` e `index_tip` |
| `extension_ratio` (por dedo) | Distancia recta del nudillo (articulación proximal) a la punta, dividida por la suma de las longitudes de los huesos entre ambos; 1 = dedo recto |
| `tip_to_palm_m` (por dedo) | Distancia de la punta a la articulación `palm` |
| Normal de la palma | Regla `palm_normal_rule` del contrato |
| Posición del gesto | Pinza: punto medio entre `thumb_tip` e `index_tip`. Agarre y mano plana: `palm`. Señalar: `index_tip` |

Cada reconocedor es una máquina `inactive → candidate → active → inactive`. Pasa a `active` tras
cumplir la condición de entrada durante el tiempo de permanencia y vuelve a `inactive` al cumplir
la de salida durante el suyo. Emite `gesture-event` con fase `start`, `update` y `end`
(`end_reason`: `released`, `tracking_lost`, `superseded`, `cancelled`).

Umbrales por defecto **[P]**. Se eligieron para separar las cinco poses canónicas de
`hand-poses.json` (`open`, `pinch`, `fist`, `point`, `flat`) y **deben calibrarse con usuarios**
(hipótesis H3):

| Gesto | Condición de entrada | Condición de salida | Permanencia entrada / salida |
|---|---|---|---|
| `pinch` | `pinch_aperture_m` ≤ 0,015 | `pinch_aperture_m` ≥ 0,030 | 4 / 2 ticks |
| `grab` | `extension_ratio` de índice, medio, anular y meñique ≤ 0,50 | alguno ≥ 0,65 | 4 / 2 ticks |
| `point` | índice ≥ 0,90 y medio, anular y meñique ≤ 0,50 | índice < 0,80 o alguno de los otros ≥ 0,65 | 4 / 2 ticks |
| `flat_hand` | los cinco dedos ≥ 0,90 y `pinch_aperture_m` ≤ 0,080 (dedos juntos) | algún dedo < 0,80 o `pinch_aperture_m` > 0,095 | 12 / 4 ticks |
| `open_palm` | los cinco dedos ≥ 0,90 y `pinch_aperture_m` ≥ 0,095 (dedos separados) | algún dedo < 0,80 o `pinch_aperture_m` < 0,080 | 24 / 4 ticks |
| `two_hand_pinch` | `pinch` activo en las dos manos | deja de estar activo en alguna | 2 / 2 ticks |

Reglas comunes:

- Un gesto por mano a la vez. Prioridad cuando varios cumplen: `pinch` > `point` > `grab` >
  `flat_hand` > `open_palm`.
- `two_hand_pinch` solo se reconoce con la herramienta `navigate` (decisión de arquitectura
  provisional): al empezar, los dos `pinch` terminan con `superseded`. Con cualquier otra
  herramienta, dos pinzas simultáneas son dos gestos `pinch` independientes; de otro modo, pinzar
  con las dos manos en `retract` soltaría los dos agarres.
- **Inicio nuevo obligatorio.** Un gesto que ya estaba activo cuando `interaction_enabled` pasa a
  verdadero **no produce ninguna acción** hasta que termina y vuelve a empezar. Así, pisar el
  embrague con la mano ya cerrada no agarra nada, y recuperar el seguimiento no reanuda una
  acción (RC-54). Es una condición de la máquina de interacción, igual que el armado: el campo
  `acting` del contrato `gesture-event` refleja solo `interaction_enabled` y no la incluye.
- `open_palm` con el embrague pisado activa `user_request` («alto»).

### 7.4 Embrague y máquina de interacción

- Los gestos solo actúan con `interaction_enabled` verdadero (RC-50, RNF-70): sesión activa,
  periférico conectado, embrague pisado, parada inactiva y supervisor en `active` o `degraded`.
- El «embrague equivalente configurable» del brief es, en v0.1, el periférico simulado por
  WebSocket (`peripheral_state`). No se define ningún embrague por gesto o por voz.
- Un único operador: las manos se atribuyen al operador vigente; no se distingue a observadores
  por sensor (límite declarado, documento 12).

Acción de cada gesto según la herramienta (decisión de arquitectura; detalle fino por validar con
usuarios):

| Herramienta | Modo | Gesto → acción | Se confirma |
|---|---|---|---|
| `navigate` | ambos | `grab`: traslada y rota `model_transform` con la mano. `two_hand_pinch`: escala (razón de distancias entre pinzas) y rota (giro del segmento que las une) | al terminar el gesto |
| `clip` | ambos | `flat_hand`: el plano de corte sigue la palma (punto = `palm`, normal = normal de la palma), expresado en el marco del caso | al terminar el gesto |
| `measure` | ambos | `point`: cursor con ajuste a superficie. `pinch` (inicio): fija un punto. Según la clase de la medida en curso: `distance`, dos puntos; `wall_thickness`, un punto (segmento desde él, a lo largo de la normal local hacia el interior, hasta la superficie opuesta); `distance_to_landmark`, un punto (la marca la da la definición) | al completar los puntos de la medida |
| `annotate` | ambos | `point`: cursor. `pinch` (inicio): crea una anotación de clase `marker` en el cursor | en cada `pinch` |
| `retract` | `rehearsal` | `grab` o `pinch`: agarre de los nodos dentro de un radio; el objetivo sigue a la mano con `motion_scale`. Cada mano puede sostener un agarre (como máximo dos; `sim.grab_count`) | al soltar (el agarre termina) |
| `resect` | `rehearsal`, armada | `pinch`: el inicio fija el centro; el arrastre fija el radio de una esfera; al soltar se eliminan los tetraedros cuyo centroide queda dentro | al soltar (`released`) |
| `incise` | `rehearsal`, armada | `flat_hand`: el borde cubital de la mano es la hoja; el cuadrilátero que barre entre dos ticks consecutivos elimina los tetraedros con una arista que lo cruza | en cada tick mientras actúa |

- Un gesto que termina por `tracking_lost` o `cancelled` **no confirma**: la acción en curso se
  descarta (para `resect`, no se elimina nada).
- **Embrague suelto a mitad de una acción** (decisión de arquitectura provisional; UC-14 la
  dejaba abierta). En el tick en que `interaction_enabled` pasa a falso con un gesto actuando:
  los agarres de `retract` **se sueltan** y cuentan como acción terminada; la región que `resect`
  estaba marcando **se descarta** sin eliminar nada; `incise` deja de eliminar y conserva lo ya
  eliminado; `navigate` y `clip` conservan la última posición aplicada. El gesto sigue
  reconociéndose, pero no vuelve a actuar hasta un inicio nuevo. Si conviene, en cambio, una
  retracción sostenida mientras la mano se recoloca con el embrague suelto es una pregunta
  abierta para validar con cirujanos (documento 12).
- Cada acción confirmada es una entrada de la pila de `undo`.
- `motion_scale` procede de la plantilla (`rehearsal.motion_scale`).
- **Qué medida y qué etiqueta (límite del contrato v1).** El contrato define las clases de
  medida y de anotación y sus campos (`definition_id`, `label`, `text`), pero no tiene ninguna
  orden para elegir desde la consola la definición de medida en curso ni la clase, la etiqueta
  o el texto de una anotación. Propuesta para v0.1, que no exige cambiar el contrato: el runtime
  recorre en orden las `measurement_definitions` de la plantilla que aún no tienen una medida
  vigente (salvo las de clase `volume`, que no se toman con gestos) y, agotadas, crea medidas
  `distance` libres con `definition_id` nulo; las anotaciones se crean de clase `marker`, con la
  primera entrada de esa clase de `annotation_vocabulary` como `label` (o `marker` si no hay
  ninguna) y sin `text`. Elegir definición, clase, etiqueta o texto desde la consola necesita
  una orden nueva en una versión posterior del contrato (documento 12).

### 7.5 Ayudas de precisión y métricas de puntería

- Ayudas (RNF-75), todas configurables y **[P]**: escalado de movimiento (`motion_scale`),
  filtrado de temblor (el filtro 1€), ajuste del cursor a la superficie más cercana dentro de una
  distancia de captura, y avisos visuales de proximidad derivados de las marcas del paquete.
- **Muestra de error de puntería** (definición que `03-consideraciones-clinicas.md`, sección 8.1,
  delega en este documento). Se registra un `metric` cuando se confirma un punto con `measure` o
  `annotate`. Los nombres siguen el estilo del contrato (minúsculas separadas por puntos; la
  unidad va en `unit`, no en el nombre), con `unit` = `m` y el contexto en `attrs`:
  - `pointing.snap_distance`: distancia entre la posición filtrada de la punta del índice y el
    punto ajustado a la superficie en el tick de la confirmación.
  - `pointing.confirm_jitter`: desviación típica de la posición filtrada de la punta en los 12
    ticks anteriores a la confirmación **[P]**.
  - `pointing.error_norm` (nombre que da de ejemplo el contrato y que usa
    `03-consideraciones-clinicas.md`): distancia entre el punto confirmado y un objetivo
    conocido. Solo tiene sentido con una tarea guiada de calibración de puntería, que es
    posterior a v0.1 (`01-casos-de-uso.md`, sección 5).

  El contrato no tiene una lista cerrada de nombres de `metric`; los dos primeros son una
  propuesta de este documento.

## 8. Simulación de tejido

### 8.1 Interfaz enchufable

El runtime habla con el modelo de tejido solo a través de la interfaz `TissueModel` del crate
`starkpel-sim` (existente). `XpbdTissue` es la implementación del MVP. La interfaz cubre: avance
de un paso fijo, selección de calidad, agarre (iniciar, mover, soltar), resección por región,
incisión por barrido de hoja, triángulos de la superficie y su contador de versión, instantánea y
restauración, volumen eliminado, consultas geométricas (grosor a lo largo de un rayo, nodo más
cercano, distancia a la superficie) y `state_hash`. La referencia exacta es el código del crate
(y su README, cuando lo tenga).

### 8.2 XPBD con pasos pequeños

- Malla tetraédrica de la región simulable del paquete (`sim_region`): nodos en reposo,
  tetraedros con orientación positiva, nodos fijos (anclajes).
- Restricciones: **distancia** por arista (`C = |x_i − x_j| − L0`) y **volumen** por tetraedro
  (`C = V − V0`), cada una con su *compliance* (`distance_compliance` en m/N, `volume_compliance`
  en m⁵/N, tomadas de `sim_region.material`).
- Cada paso fijo de `dt` = 1/120 s se divide en `substeps` subpasos; cada subpaso hace una pasada
  sobre todas las restricciones en orden fijo.
- **Agarre**: restricción de unión con *compliance* entre cada nodo agarrado y su objetivo
  (objetivo = centro del agarre desplazado + el desplazamiento que tenía el nodo al agarrarlo).
- **Resección**: elimina los tetraedros vivos cuyo centroide, en la configuración actual, está
  dentro de la región (esfera, cápsula o unión).
- **Incisión**: elimina los tetraedros vivos con una arista que cruza el cuadrilátero barrido por
  la hoja.
- Eliminar elementos **no renumera** nodos ni tetraedros: los índices son estables toda la sesión,
  los búferes se reservan una vez y `state_hash` es posiciones más mapa de bits de eliminados.
- Tras cada eliminación se reextrae la superficie (caras de contorno de los tetraedros vivos) y
  aumenta su versión (`sim.topology_version`), lo que provoca una trama `SURFACE_TOPOLOGY`.
- Divergencia: si un paso produce valores no finitos, el modelo restaura el estado anterior e
  informa el error; el supervisor activa `sim_unstable`.

Decisión y alternativas: [ADR-008](adr/ADR-008-xpbd-con-eliminacion-de-elementos.md).

### 8.3 Límites declarados

1. Material **isótropo y homogéneo, sin parámetros biomecánicos validados**. El miocardio real es
   anisótropo y no lineal. Las *compliances* son marcadores elegidos para la malla del fantoma.
2. Las *compliances* no se normalizan por longitud de arista ni por volumen: la rigidez aparente
   **depende de la resolución de la malla**.
3. El corte tiene la **resolución de la malla**: se eliminan tetraedros enteros y el volumen
   eliminado avanza en saltos de un elemento (RC-46).
4. Sin sangre, sin sutura, sin desgarro, sin colisión detallada instrumento-tejido ni
   tejido-tejido.
5. No se recalcula el movimiento cardíaco tras una maniobra: el modo función muestra siempre el
   movimiento grabado (RC-47). El ensayo ocurre sobre una sola fase (`rest_phase_index`).
6. La retracción simulada no predice la retracción real (RC-07).
7. Que una malla útil quepa en el presupuesto del tick es la hipótesis H2: **no hay ninguna
   medición todavía**.

### 8.4 Grosor residual, avisos y eventos de riesgo

Decisión de arquitectura **provisional**; es el punto de este documento con más incertidumbre.

- RC-43 exige calcular el grosor residual y las distancias a estructuras de riesgo sobre la
  **configuración de reposo**. El runtime mantiene para ello una copia inmutable de las
  posiciones de reposo de la región simulable y aplica sobre ella el mismo conjunto de
  tetraedros eliminados.
- **Grosor residual** en un punto de la superficie: suma de los tramos de tejido vivo que
  atraviesa un rayo trazado desde ese punto a lo largo de la normal de la pared hacia el
  interior, en reposo.
- Tras cada eliminación el runtime evalúa ese grosor en los vértices de la superficie afectados:
  - mínimo por debajo de `warning_thresholds.min_residual_thickness_mm` ⇒ aviso
    `residual_thickness_below_threshold`;
  - algún rayo que antes atravesaba tejido y ahora no atraviesa ninguno (grosor nulo) ⇒ evento de
    riesgo `perforation`;
  - algún tetraedro eliminado cuyo centroide en reposo cae dentro de la geometría de una marca
    `hard_limit` (ampliada con su `uncertainty_margin_m`) ⇒ `hard_limit_violated`;
  - dentro del margen de una marca `advisory` ⇒ aviso `landmark_margin_violated`.
- La interfaz `TissueModel` actual ofrece la consulta de grosor en la configuración **actual**,
  no en reposo. Hace falta decidir si se añade una consulta en reposo al crate o si el runtime
  mantiene su propia estructura. Figura como pregunta abierta en el documento 12.
- Los avisos describen geometría; **nunca califican una maniobra** (RC-30, RNF-79).

## 9. Escena y reproducción 4D

`starkpel-scene` carga y verifica el paquete (orden de verificación y códigos:
`contracts/specs/case-bundle.md`, sección 6) y mantiene el estado no simulado:

- **Reproducción 4D** (modo `function`): las superficies por fase se interpolan linealmente entre
  fases consecutivas, con cierre cíclico. La interpolación la hace quien dibuja (visor o
  controlador de pantalla) a partir de `playback.phase`; el runtime solo avanza la posición de
  fase, contada en ticks.
- **Transformación del modelo**: `p_mesa = translation + rotate(rotation, scale × p_caso)`.
- **Plano de corte**, **medidas** (con modo, fase, herramienta y tick; marca `stale` cuando su
  tejido de referencia cambió) y **anotaciones**.
- El lazo no lee del disco: los blobs se copian a memoria al cargar el caso.

## 10. Geometría multivista para campo de luz

`starkpel-lightfield` (existente) calcula, sin dibujar nada y sin datos de ningún fabricante:

- Un conjunto de `N` cámaras de **eje desplazado**: todas con la misma orientación, cada una
  trasladada a lo largo del eje derecho, con un frusto asimétrico que encuadra la misma ventana
  del plano focal. No hay convergencia por rotación.
- El **mosaico** (*quilt*): columnas, filas y rectángulo en píxeles de cada vista, con el orden de
  llenado y el origen de píxeles explícitos.
- Una descripción serializable (`view-set-description`) que el runtime envía en
  `hello.display.view_set` para que el visor dibuje la vista previa (convenciones:
  `contracts/specs/ws-protocol.md`, sección 9).

Límites: paralaje solo horizontal; ningún valor de calibración de ninguna pantalla; qué orden de
mosaico, qué reparto de vistas y qué convención de recorte usa un equipo concreto lo fija quien
integra. El coste de dibujar `N` vistas es parte de la hipótesis H2 y no está medido.

## 11. Interfaces adaptadoras de entrada y salida

Todo el hardware entra por *traits* propios (brief 5.1; [ADR-009](adr/ADR-009-adaptadores-de-hardware.md)).
Ninguno llama a un SDK de fabricante. La forma exacta la fija el código de `starkpel-core` y
`starkpel-runtime`; aquí se fija el **contrato de comportamiento** de cada interfaz. El análisis
de borde aportó un esbozo de estas interfaces que compiló como biblioteca en su entorno; se toma
como punto de partida, no como firma definitiva.

| Interfaz | Responsabilidad | Reglas | Implementaciones del MVP |
|---|---|---|---|
| Reloj monótono | Nanosegundos desde el arranque del runtime; nunca retrocede | Inyectable para que las pruebas gobiernen el tiempo | Reloj del sistema; reloj manual de pruebas |
| Entrada de manos | Entregar cuadros `hand-frame` en el marco de la mesa, con `t_capture_ns` referido al reloj del runtime | Sondeo sin bloqueo; del más antiguo al más nuevo; `frame_id` creciente | WebSocket (`hand_frame`), guion de entrada, reproducción. **Sensor real: no implementado** |
| Transporte de bytes del periférico | Leer y escribir bytes hacia el nodo | Lectura sin bloqueo (cero bytes = nada disponible) | Transporte en memoria, TCP de prueba hacia el firmware en *host*. **Puerto serie real: por integrar** |
| Estado del periférico | Niveles `connected`, `clutch_pressed`, `stop_asserted`, `aux_pressed` | Lo no conectado equivale a embrague suelto, parada activa y auxiliar suelto | Enlace `starkpel-hid`; periférico simulado por WebSocket |
| Salida de escena | Recibir la instantánea más reciente | Nunca frena al lazo; puede saltarse instantáneas | Servidor WebSocket; salida nula. **Pantalla de campo de luz: no implementada** |
| Almacén de claves del dispositivo | Clave pública, firmar, destruir. **Sin exportación** | La clave privada no sale de la implementación | Archivo con permisos restrictivos. **Módulo de hardware: no implementado** |
| Instalador OTA | Preparar, activar, confirmar, revertir, informar la imagen en ejecución | Estados de `contracts/specs/mqtt-topics.md`, sección 10 | Instalador simulado con inyección de fallos. **Particiones A/B reales: fuera de alcance** |
| Modelo de tejido | `TissueModel` (sección 8.1) | Determinista para la misma secuencia de llamadas | `XpbdTissue` |

Calibración espacial del sensor respecto de la mesa (UC-22, posterior): el adaptador de un sensor
real aplicará una transformación rígida `mesa ← sensor` obtenida por ajuste sobre puntos de
referencia. En v0.1 no hay sensor y la transformación es la identidad.

## 12. Relación con los requisitos

| Tema | Requisitos y reglas |
|---|---|
| Paso fijo y salidas | RNF-01, RNF-05, RNF-06 |
| Sondas y presupuesto | RNF-02, RNF-03, RNF-04 |
| Degradación | RNF-08, RC-59 |
| Supervisor y periférico | RNF-09, RNF-10, RC-03, RC-54, RC-55 |
| Determinismo y registro | RNF-07, RC-22, RC-23 |
| Gestos y embrague | RNF-70 a RNF-76, RC-50 a RC-58 |
| Simulación y avisos | RC-07, RC-43, RC-46, RC-47, RC-53, RNF-79 |
| Uso sin hardware | RNF-78 |
