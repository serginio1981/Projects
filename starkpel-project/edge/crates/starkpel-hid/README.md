# starkpel-hid

> Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Lado del equipo de borde del enlace con el nodo periférico (pedal de embrague, parada y
auxiliar). Implementa `contracts/specs/pedal-protocol.md` (versión 1 del protocolo): CRC,
COBS, tramas en los dos sentidos, decodificador de flujo, la máquina de estados del enlace con
la regla de falla segura, transportes (memoria y TCP hacia `pedal-node-sim`) y un nodo
simulado en Rust. Produce `PeripheralState` de `starkpel-core` (`peripheral-state.schema.json`).

`contracts/` es la fuente de verdad. Este *crate* no define formatos: los implementa y los
comprueba contra los vectores compartidos con el firmware en C (RNF-64). El firmware de
`firmware/pedal-node/` no se modifica desde aquí; solo se compila y se ejecuta en una prueba.

Requisitos y casos de uso que cubre: RNF-09 (pérdida del enlace y estado seguro), RNF-10
(el antirrebote lo hace el nodo; el nodo simulado lo reproduce), RNF-20 (falla segura),
RNF-54 (contadores de rechazo y pérdida), RNF-61 (hardware detrás de un adaptador propio, con
adaptadores simulados probados), RNF-64 (vectores compartidos C ↔ Rust); UC-13, UC-17, UC-21 y
UC-23; plan de pruebas PT-HID-01; ADR-009.

## Construir y probar

Desde `edge/`:

```sh
cargo build -p starkpel-hid --release
cargo test -p starkpel-hid
cargo clippy -p starkpel-hid --all-targets -- -D warnings
cargo fmt -p starkpel-hid -- --check
```

Las pruebas no usan Internet, no dependen del orden y no usan puertos fijos (el simulador del
firmware escucha en el puerto 0, que asigna el sistema). Los generadores aleatorios usan
semillas fijas. Los vectores se leen de `contracts/vectors/` con una ruta relativa al *crate*;
si falta un archivo, la prueba falla con su ruta.

### Prueba con el firmware real (`tests/firmware_sim.rs`)

Arranca `pedal-node-sim` (el firmware en C compilado para el *host*, que sirve su línea serie
por TCP) y le habla con `TcpTransport` + `LinkDriver` y el reloj del sistema. El ejecutable se
obtiene así:

1. si la variable `PEDAL_NODE_SIM` está definida, se usa esa ruta (si no existe, la prueba
   **falla**);
2. si no, CMake compila el firmware en `target/tmp/pedal-node-sim-build/`
   (`CARGO_TARGET_TMPDIR`), sin tocar `firmware/pedal-node/`;
3. si tampoco es posible (sin `cmake`, sin compilador de C o con error de compilación), la
   prueba se informa como **ignorada** con el motivo, nunca como superada.

Como `libtest` no permite decidir en tiempo de ejecución que una prueba se ignora, este
archivo usa un arnés propio (`harness = false`) que imprime el mismo formato de resumen y
entiende los argumentos habituales: filtros por nombre, `--exact`, `--skip`, `--list`,
`--ignored` (no ejecuta ninguna, porque ninguna está marcada como ignorada) y las opciones con
valor como `--test-threads 1`, que se aceptan y no filtran nada. Las cinco pruebas se ejecutan
una tras otra, cada una con su propio simulador. Para ver sus mensajes:

```sh
cargo test -p starkpel-hid --test firmware_sim -- --nocapture
PEDAL_NODE_SIM=/ruta/a/pedal-node-sim cargo test -p starkpel-hid --test firmware_sim
```

Pruebas:

- `pedal_node_sim_end_to_end`: identidad de `HELLO` (número de serie y revisión pasados por
  línea de órdenes), secuencia de arranque (`HELLO`, `EVENT boot` con la parada activa
  informado y no aplicado, después el primer `STATUS`), liberación de la parada tras el
  antirrebote del nodo, `host_timeout` borrado por los latidos, cadencia de `STATUS`, eventos
  de embrague, parada y auxiliar inyectados por la entrada estándar del simulador, pestillos,
  LED, aparición de `host_timeout` (y LED de parada) al dejar de enviar latidos, contadores de
  rechazo a cero y, al terminar el simulador, `TransportError::Closed` con el estado seguro.
- `silent_node_is_lost_after_100_ms_and_recovers`: el bucle del firmware se detiene 300 ms
  (`stall`) con el embrague pisado. El enlace declara la pérdida con más de 100 ms y como
  mucho 160 ms de silencio desde el último `STATUS`, con las entradas de `DISCONNECTED`
  aunque el pedal sigue pisado; al reanudarse, el primer `STATUS` llega con la parada activa
  (intervalo ciego del nodo) y la parada se libera después. Una sola pérdida, sin tramas
  perdidas ni anomalías de `seq`.
- `watchdog_reset_is_seen_as_a_node_restart`: el bucle se detiene 1500 ms, más que el
  watchdog simulado (1000 ms). El nodo se reinicia; el enlace ve la pérdida, `HELLO`,
  `EVENT boot` con `watchdog_reset` y `STATUS` con la bandera, sin contar anomalías de `seq`.
- `reconnection_after_the_host_closes_the_line`: el borde cierra la línea
  (`LinkDriver::into_parts`) y vuelve a conectar con el mismo enlace; el nodo arranca de nuevo,
  el enlace vuelve a pedir `HELLO`, reconecta y conserva sus contadores.
- `garbage_and_lost_frames_on_the_line`: el sentido nodo → borde pierde tramas enteras (una de
  cada siete) y lleva basura aleatoria entre tramas (antes de una de cada tres). Cada trama
  perdida se cuenta por `seq` (`frames_lost` igual a las descartadas), la basura se rechaza y
  se cuenta exactamente como la cuenta un `StreamDecoder` independiente, no hay pérdida del
  enlace ni anomalías de `seq` y las entradas inyectadas llegan.

Los tiempos se miden con el reloj del sistema; los márgenes están en «Límites».

## Módulos

| Módulo | Contenido | Contrato |
|---|---|---|
| `crc16` | CRC-16/CCITT-FALSE con tabla calculada en compilación; incremental (`Crc16`) | Sección 3.1; `vectors/crc16-ccitt-false.json` |
| `cobs` | COBS canónico sobre búferes del llamador (sin asignación); errores `empty`, `zero_in_data`, `truncated_block` | Sección 3.2; `vectors/cobs.json` |
| `frame` | Tipos de trama de los dos sentidos, `Inputs`, `Flags`, `EventCode`, `HostState`; `Frame<M>` con codificación y decodificación; `FrameError` y `RejectReason` con el orden de comprobaciones | Secciones 2, 3.3, 4, 5 y 7; `vectors/pedal-frames.json` (`valid`, `invalid`, `uptime_elapsed`) |
| `stream` | `StreamDecoder<M>`: búfer fijo de 32 bytes, resincronización en cada `0x00`, desbordamiento contado una vez | Secciones 3.3, 5 y 10; `vectors/pedal-frames.json` (`streams`) |
| `link` | `PeripheralLink`: máquina de estados pura (sin E/S ni reloj) | Secciones 6, 7, 9.1, 9.2 y 10; `vectors/pedal-frames.json` (`seq_tracking`) |
| `transport` | Rasgo `Transport` no bloqueante; `MemoryTransport`; `TcpTransport` | Punto de extensión para el puerto serie |
| `driver` | `LinkDriver<T>`: une un `Transport` y un `PeripheralLink` | — |
| `sim_node` | `SimNode` (nodo simulado, determinista) y `SimNodeTransport<C>` (el nodo como transporte, con un reloj inyectable) | Sección 8; `firmware/pedal-node/README.md` |

## API pública

### `PeripheralLink` (máquina de estados)

No lee el reloj ni hace E/S: cada llamada recibe `now: MonoNs` y los bytes recibidos, y deja
en un `LinkOutput { tx, events }` reutilizable los bytes a enviar y los eventos.

- `PeripheralLink::new(LinkConfig) -> Result<_, ConfigError>`. `LinkConfig::new(source)` da
  latido cada 100 ms y `HELLO_REQ` cada 1 s; se rechaza un periodo de latido 0 o mayor de
  200 ms y un `source` que no sea `serial` o `link_sim`.
- `open(now, &mut out)`: transporte abierto. Olvida la trama a medias, el seguimiento de
  `seq`, la identidad y los últimos valores; conserva los contadores; pone en cola
  `HELLO_REQ` y `HOST_HEARTBEAT`.
- `close(now, &mut out)`: transporte cerrado. Pérdida inmediata (sin esperar los 100 ms).
- `step(now, rx, &mut out) -> PeripheralState`: comprueba el plazo, procesa `rx` (cualquier
  troceado) y pone en cola lo que toque.
- `next_deadline() -> Option<MonoNs>`: último instante en que hay que volver a llamar a
  `step` aunque no lleguen bytes (latido, `HELLO_REQ` o declaración de pérdida).
- `set_host_state(HostState)` / `host_state()`; `HostState::from_supervisor(SupervisorState)`
  aplica la tabla de la sección 9.1 (`idle`/`ready` → 0, `active`/`degraded` → 1,
  `paused`/`stopped` → 2, `fault` → 3).
- `state()`, `inputs()` (siempre cumplen la regla de falla segura), `is_connected()`,
  `firmware()`, `counters()`, `is_open()`, `config()`.
- `take_latches() -> InputLatches { stop, aux }`: si la parada estuvo activa o el auxiliar
  pulsado en algún momento desde la lectura anterior (buzón S2 de
  `docs/07-borde-tiempo-real.md`).
- Eventos (`LinkEvent`): `Connected`, `Lost(LossCause)`, `InputsChanged`, `NodeEvent { event,
  applied }`, `Hello`, `Rejected(FrameError)`, `FramesLost { count, seq }`,
  `SeqAnomaly { previous, received }`.

### Transportes

- `trait Transport { fn read(&mut self, &mut [u8]) -> Result<usize, TransportError>;
  fn write(&mut self, &[u8]) -> Result<usize, TransportError>; }`. Contrato: ninguna de las dos
  bloquea; `Ok(0)` significa «nada ahora»; `Err(TransportError::Closed)` es definitivo.
- `MemoryTransport::pair(capacity)`: dos extremos conectados con colas acotadas; `close()`.
  Soltar (`drop`) un extremo equivale a desenchufarlo: el otro recibe `Closed`.
- `TcpTransport::connect(addr, timeout)` y `TcpTransport::from_stream(stream)`: `std::net`, no
  bloqueante, `TCP_NODELAY`; fin de flujo o desconexión → `Closed`.
- `SimNodeTransport<C: Clock>`: el nodo simulado visto como transporte.

### `LinkDriver<T: Transport>`

- `LinkDriver::new(transport, link, now)` abre el enlace. Los eventos de la apertura (por
  ejemplo `Lost(TransportClosed)` si el enlace recibido seguía conectado) quedan en `events()`
  hasta el primer `pump`.
- `pump(now) -> Result<PeripheralState, TransportError>`: lee por bloques de `READ_CHUNK`
  (4096 bytes) hasta que el transporte no tiene más o se alcanzan `MAX_READ_PER_PUMP`
  (64 KiB, unos 5,7 s de línea a 115200 baudios), pasa cada bloque por el enlace con el mismo
  `now`, escribe y guarda lo que el transporte no aceptó. El estado devuelto corresponde a los
  bytes más recientes leídos, no a los primeros 4096. Si se alcanza el límite con el
  transporte aún entregando, se cuenta en `stats().read_budget_hits` y el resto queda para la
  siguiente llamada. Un transporte que informa más bytes de los que caben en el búfer no
  provoca pánico: se ignora el exceso. Ante un error del transporte cierra el enlace (estado
  seguro) y devuelve el error una vez; las llamadas siguientes devuelven el estado seguro sin
  tocar el transporte.
- `into_parts(now, &mut out) -> (T, PeripheralLink)`: cierra el enlace (si estaba conectado,
  `Lost(TransportClosed)` en `out`) y devuelve el transporte y el enlace. Para reconectar se
  crea otro `LinkDriver` con un transporte nuevo y ese enlace: los contadores se conservan y el
  enlace vuelve a pedir `HELLO`.
- `events()` (los de la última llamada), `set_host_state`, `take_latches`, `next_deadline`,
  `link()`, `transport()`, `transport_mut()`, `is_closed()`, `tx_backlog_len()`, `stats()`
  (`DriverStats`: bytes leídos y escritos, tramas descartadas de la cola, `read_budget_hits`).

Uso previsto en el hilo `hid-io` del *runtime*:

```rust
let link = PeripheralLink::new(LinkConfig::new(PeripheralSource::Serial))?;
let mut driver = LinkDriver::new(open_serial()?, link, clock.now());
loop {
    driver.set_host_state(HostState::from_supervisor(supervisor_state));
    match driver.pump(clock.now()) {
        Ok(state) => { /* publicar `state` y `driver.take_latches()` */ }
        Err(_) => {
            // Estado seguro ya publicado por el enlace; reconectar con el mismo enlace.
            let mut out = LinkOutput::new();
            let (_old, link) = driver.into_parts(clock.now(), &mut out);
            driver = LinkDriver::new(open_serial()?, link, clock.now());
        }
    }
    // dormir hasta `driver.next_deadline()` o unos pocos milisegundos
}
```

### Nodo simulado

- `SimNode::boot(SimNodeConfig)`: delimitador, `HELLO` (`seq` 0), `EVENT boot` (`seq` 1).
- Entradas: `set_clutch`, `set_aux`, `set_stop_pressed` (nivel crudo antes del antirrebote).
- `tick()`: un milisegundo del bucle del nodo. `stall(ms)`: el bucle se detiene `ms` ms
  (intervalo ciego). `reset(watchdog)`: reinicio.
- `receive(bytes)`, `take_tx()`, `pending_tx()`; observación: `inputs()`, `flags()`,
  `led_state()`, `host_state()`, `uptime_ms()`, `stats()`.
- `SimNodeTransport::new(config, clock)`: arranca el nodo y ejecuta los *ticks* que el reloj
  marque en cada lectura o escritura (`advance()`); `set_node_to_host_cut` y
  `set_host_to_node_cut` cortan cada sentido.

## Decisiones

- **Orden en `step`**: primero se comprueba el plazo de 100 ms con `now` y después se procesan
  los bytes. Los bytes se marcan con el `now` de la llamada que los entrega (sección 7: el
  borde marca cada trama con su propio reloj al recibirla). Un `STATUS` que llega 150 ms
  después del anterior produce primero `Lost` y después `Connected`. Quien llama debe invocar
  `step` en cuanto llegan bytes y como tarde en `next_deadline()`.
- **Umbral exacto**: conectado mientras el último `STATUS` aceptado tiene 100 ms o menos;
  pérdida con más de 100 ms (100 ms + 1 ns ya es pérdida). Probado con 99 ms, 100 ms,
  100 ms + 1 ns y 101 ms.
- **Solo `STATUS` renueva el plazo**. `EVENT` y `HELLO` no; una trama rechazada tampoco.
- **`EVENT` con el enlace caído**: se cuenta como trama válida y se informa
  (`NodeEvent { applied: false }`), pero no cambia las entradas efectivas. Con el enlace vivo
  cambia las entradas en la misma llamada.
- **`flags`**: se actualizan con `STATUS` y con `EVENT` (las dos tramas los llevan);
  `led_state` solo con `STATUS`.
- **Estado de partida y tras `open`**: el estado seguro (desconectado, parada activa, embrague
  y auxiliar sueltos), sin identidad, `last_seq` ni `last_uptime_ms`, hasta el primer
  `STATUS`. Los contadores se conservan entre aperturas, porque describen la vida del
  adaptador.
- **`HELLO_REQ`** se envía al abrir y cada segundo mientras no se haya aceptado un `HELLO`.
  Un `HELLO` posterior (reinicio del nodo) reinicia el seguimiento de `seq` y actualiza la
  identidad.
- **Latido**: al abrir, cada `heartbeat_period` manteniendo la cadencia (si una llamada llega
  tarde no se envían ráfagas para recuperar) y en la siguiente llamada cuando cambia el
  `host_state` anunciado, reiniciando el periodo.
- **`uptime_ms` que retrocede** no se interpreta como reinicio (sección 7); se informa tal cual
  en `last_uptime_ms`. El reinicio lo anuncian `HELLO` y `EVENT boot`.
- **Contadores** saturan en 2^53 − 1 (`uint53` del esquema). Asignación según la sección 5:
  `overflow`, `too_short` y `bad_length` → `length_errors`; el resto, a su contador.
- **Pestillos**: `take_latches()` devuelve si la parada estuvo activa o el auxiliar pulsado
  desde la lectura anterior y reinicia ambos con los niveles actuales. Al crear el enlace el
  pestillo de parada empieza activo, porque el estado inicial es el seguro.
- **Lectura del `LinkDriver`**: cada `pump` vacía el transporte (hasta 64 KiB) antes de
  devolver el estado. Con una sola lectura de 4096 bytes, tras una parada del hilo que
  llama el estado devuelto era el de bytes de hace segundos (por ejemplo, embrague pisado y
  parada suelta cuando la última trama ya decía parada activa) y se tardaba varias llamadas
  en alcanzar el presente. Todos los bloques de una llamada se marcan con el mismo `now`.
- **Cola de salida del `LinkDriver`**: hasta 256 bytes. Si el transporte no acepta y una trama
  nueva no cabe, se descartan las tramas que aún no empezaron a salir (y se cuentan en
  `tx_frames_dropped`); nunca se corta una trama a medias. Un latido viejo vale menos que uno
  nuevo.
- **Sin asignaciones en el camino de recepción**: `cobs` y `StreamDecoder` trabajan sobre
  búferes fijos. `LinkOutput` y el búfer de lectura del `LinkDriver` se reutilizan entre
  llamadas.
- **Nodo simulado**: reproduce el comportamiento observable del firmware (antirrebote,
  `STATUS` cada 20 ms, `HELLO` por `HELLO_REQ`, `host_timeout` a los 500 ms, regla del LED,
  intervalo ciego, límite de 64 bytes recibidos por *tick*). Se ejecuta *tick* a *tick* con un
  reloj inyectado (`ManualClock` en las pruebas), así que las pruebas de extremo a extremo son
  deterministas. `uptime_offset_ms` permite reproducir los vectores de arranque
  (`event_boot` usa `uptime_ms` = 1).

## Interpretaciones del contrato

No se encontraron contradicciones en el contrato ni entre el contrato y el firmware. Donde
las decisiones de la sección anterior van más allá del texto (orden plazo-bytes dentro de una
llamada, contadores conservados entre aperturas, `HELLO_REQ` no repetido tras un reinicio del
nodo con identidad ya conocida), se eligió la lectura que nunca retrasa el estado seguro.

## Cifras

Objetivos de diseño provisionales (del contrato y de RNF-09): pérdida del enlace con más de
100 ms sin `STATUS`; latido del equipo de borde cada 100 ms (máximo 200 ms, al menos 5 Hz);
`HELLO_REQ` cada 1 s hasta recibir `HELLO`; `STATUS` del nodo cada 20 ms (50 Hz);
`host_timeout` del nodo a los 500 ms sin latido; liberación de la parada tras 50 ms estables.

Medido en este contenedor (nproc = 4, CPU «Intel(R) Xeon(R) Processor», rustc 1.97.0,
cmake 3.28.3, cc 13.3.0) con
`cargo test -p starkpel-hid --test firmware_sim -- --nocapture` (dentro de
`cargo test -p starkpel-hid -- --nocapture` en tres de ellas) contra el firmware real
compilado para el *host*, reloj del sistema, cinco ejecuciones:

| Medida | Valor |
|---|---|
| `STATUS` recibidos en 1 s de tiempo real | 50 en las cinco |
| Del primer `STATUS` a la parada liberada (el antirrebote de 50 ms empieza en el arranque del nodo, antes del primer `STATUS`) | 30,0 a 30,2 ms |
| Del último latido a ver `host_timeout` en un `STATUS` | 512,8 a 514,2 ms (nominal 500 ms; incluye hasta 20 ms hasta el siguiente `STATUS`) |
| Nodo en silencio (`stall 300`): del último `STATUS` a la pérdida declarada | 100,03 a 100,59 ms (regla: más de 100 ms) |
| Nodo en silencio: de la pérdida a la reconexión | 214,5 a 216,1 ms |
| Watchdog (`stall 1500`): de la orden a la reconexión tras el reinicio | 1019,9 a 1020,9 ms (watchdog de 1000 ms) |
| Prueba de extremo a extremo: tramas aceptadas / rechazadas / perdidas | 97 / 0 / 0 en cada una |
| Línea sucia: tramas del nodo / descartadas / rachas de basura | 74 / 9 / 18 en cada una; contadores `frames_ok` 65, `cobs_errors` 41, `length_errors` 4, `frames_lost` 9, `seq_anomalies` 0, `link_losses` 0 |

Son medidas de cinco ejecuciones en un contenedor compartido, no garantías de tiempo real.
Las cifras de la línea sucia se repiten porque la alteración usa una semilla fija y se
aplica trama a trama.

## Límites / no implementado

- **Puerto serie real**: no implementado. El punto de extensión es el rasgo `Transport`
  (lectura y escritura no bloqueantes); un adaptador serie debe configurar 115200 8N1 y
  devolver `Closed` cuando el dispositivo desaparece. Nada de este *crate* se ha probado con
  hardware.
- **El nodo simulado en Rust no tiene cola de transmisión ni watchdog**: el «puerto» acepta
  todos los bytes al instante, así que la regla de frescura de la cola del firmware y la de «no
  liberar la parada antes de haberla informado» no se ejercitan con él. El firmware real sí las
  tiene; las pruebas de integración ejercitan su watchdog y su intervalo ciego (`stall`), pero
  no saturan la línea, así que su cola de transmisión no descarta nada (se comprueba que
  `tx_frames_dropped` y `tx_frames_stale` del simulador quedan a 0 con la línea sucia).
- **Las pruebas con el firmware real dependen del reloj del sistema** y de la planificación del
  contenedor; sus márgenes son anchos a propósito: 45 a 55 `STATUS` por segundo,
  `host_timeout` entre 480 y 800 ms, pérdida declarada con más de 100 ms y como mucho 160 ms
  de silencio, reconexión tras el watchdog no antes de 900 ms. En una máquina muy cargada el
  límite de 160 ms podría fallar sin que el enlace tenga un defecto: el enlace declara la
  pérdida en la primera llamada posterior a los 100 ms, y la prueba llama a `pump` en bucle
  con pausas de 1 ms.
- **Límite de lectura por llamada**: si el transporte acumula más de 64 KiB (más de 5 s de
  línea a 115200 baudios) entre dos llamadas, el estado devuelto por esa llamada no es el de
  los bytes más recientes; queda contado en `read_budget_hits` y la siguiente llamada sigue
  leyendo. Con `TcpTransport` el límite real lo pone también el búfer del sistema operativo.
- **Pérdida de tramas en la línea**: las tramas perdidas se cuentan por saltos de `seq`; una
  racha de 32767 o más tramas perdidas seguidas se ve como anomalía de `seq`, no como
  pérdida (regla del contrato). Las pruebas cubren pérdidas sueltas y basura entre tramas, no
  bytes cambiados dentro de una trama en la línea real (eso lo cubren las pruebas de robustez
  con inversiones de bits, sin el firmware).
- **Antigüedad del estado**: el enlace solo sabe el tiempo cuando lo llaman. Si el hilo que lo
  ejecuta se detiene, el último `PeripheralState` publicado sigue diciendo «conectado». El
  *runtime* debe juzgar la antigüedad por `t_ns` o llamar a `step` en `next_deadline()`.
- **Reinicio del nodo con `HELLO` perdido**: si el nodo se reinicia y su `HELLO` se pierde, el
  enlace no vuelve a pedir `HELLO_REQ` (ya tenía identidad); la identidad mostrada puede ser la
  anterior hasta el siguiente `HELLO`. El reinicio se ve igualmente por el `EVENT boot`.
- **Pulsación corta y larga del auxiliar** (sección 9.3 del contrato): es del *runtime*. Este
  *crate* entrega el nivel `aux_pressed`, los eventos `aux_down`/`aux_up` y los pestillos.
- **Robustez**: pruebas con bytes aleatorios y semillas fijas, y todas las inversiones de un
  bit de las tramas nodo → borde de los vectores y de 300 tramas `STATUS` aleatorias; no hay
  *fuzzing* guiado por cobertura.
