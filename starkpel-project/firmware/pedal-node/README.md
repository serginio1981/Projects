# Nodo periférico: firmware C99

> Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

## Propósito

Firmware del nodo periférico de la mesa: pedal de embrague, botón de parada de
contacto normalmente cerrado, pedal auxiliar y LED de estado. Habla con el
equipo de borde por una línea serie con el protocolo v1 definido en
`contracts/specs/pedal-protocol.md`, que es la fuente de verdad; este
componente no la modifica.

Casos de uso y requisitos de `docs/` que cubre en parte (la parte del nodo):
UC-23 (conectar y supervisar el nodo periférico), UC-17 (pausar, detener y
reanudar por seguridad), UC-13 (pedal auxiliar); RNF-09 (pérdida del enlace),
RNF-10 (antirrebote), RNF-20 (falla segura), RNF-54 (contadores de descartes),
RNF-61 (hardware detrás de una interfaz propia) y RNF-64 (vectores compartidos
entre lenguajes). Corresponde a la prueba PT-FW-01 de `docs/11-trazabilidad.md`.

La parada es una pausa de la interacción con falla segura. No es una parada de
emergencia certificada.

## Estado

No hay placa ni toolchain de microcontrolador en este entorno. Lo que existe:

| Parte | Estado |
|---|---|
| Núcleo portable (`include/`, `src/`) | Implementado. Verificado solo en el *host* (x86-64), con gcc y clang, con y sin ASan/UBSan. |
| HAL simulada y `pedal-node-sim` (`ports/host/`) | Implementado. |
| Port a una placa real (`ports/template/`) | **No implementado: requiere placa y toolchain.** Solo hay un esqueleto documentado que se niega a compilar. |

Nada de este firmware se ha ejecutado en un microcontrolador.

## Estructura

```
include/  src/     núcleo portable
  pn_crc16         CRC-16/CCITT-FALSE, bit a bit, sin tablas
  pn_cobs          COBS, codificador y decodificador con búferes acotados
  pn_protocol      constantes, construcción y análisis de tramas, receptor de flujo
  pn_debounce      antirrebote por muestras consecutivas, asimétrico
  pn_node          máquina de estados y lazo cooperativo
  pn_hal.h         interfaz que cada port implementa (8 funciones)
ports/host/        HAL simulada para pruebas y ejecutable pedal-node-sim
ports/template/    esqueleto de port a placa; no implementado
tests/             arnés propio, pruebas y comprobaciones estáticas (CTest)
tools/             conversor de vectores, referencia de tramas, guion de verificación
```

El núcleo no usa memoria dinámica, recursión ni coma flotante, no tiene estado
global (todo vive en `pn_node_t`, que reserva quien llama) y solo incluye
`<stdint.h>`, `<stddef.h>`, `<stdbool.h>` y `<string.h>`. Dos pruebas lo
comprueban de forma automática: `core_source_constraints` (encabezados
permitidos, palabras prohibidas, literales de coma flotante) y
`core_external_symbols` (los únicos símbolos externos de la biblioteca son las
8 funciones de la HAL y `memcpy`/`memset`/`memmove`/`memcmp`, además de los que
añade el propio compilador para los sanitizadores o la protección de pila). La
ausencia de recursión se comprobó leyendo el código; no hay prueba automática
de eso.

Interfaz pública del nodo (`include/pn_node.h`):

```c
void pn_node_init(pn_node_t *node);              /* una vez, tras inicializar la placa */
void pn_node_tick(pn_node_t *node);              /* cada 1 ms */
void pn_node_rx_byte(pn_node_t *node, uint8_t byte); /* alternativa a pn_hal_serial_read */
uint8_t pn_node_inputs(const pn_node_t *node);
uint8_t pn_node_flags(const pn_node_t *node);
uint8_t pn_node_led_state(const pn_node_t *node);
const pn_node_stats_t *pn_node_stats(const pn_node_t *node);
bool pn_node_loop_progressed(uint8_t stages_done, bool fed_before, uint32_t now_ms,
                             uint32_t last_feed_ms, uint32_t last_status_ms);
```

HAL (`include/pn_hal.h`): `pn_hal_millis`, `pn_hal_read_inputs`,
`pn_hal_set_led`, `pn_hal_serial_write`, `pn_hal_serial_read` (ambas no
bloqueantes), `pn_hal_watchdog_feed`, `pn_hal_reset_cause`,
`pn_hal_get_identity`.

## Compilar y probar

Requisitos: CMake 3.16 o posterior, gcc o clang, un sistema POSIX (por el
simulador y su prueba TCP) y Python 3 solo para la prueba de vectores
compartidos. Las pruebas no usan Internet ni puertos fijos (el simulador pide
al sistema un puerto libre en 127.0.0.1).

Desde la raíz del repositorio:

```sh
cmake -S firmware/pedal-node -B build/pn-gcc -DCMAKE_C_COMPILER=gcc
cmake --build build/pn-gcc -j
(cd build/pn-gcc && ctest --output-on-failure)

# Con AddressSanitizer y UBSan (lo mismo con clang):
cmake -S firmware/pedal-node -B build/pn-gcc-san -DCMAKE_C_COMPILER=gcc -DPN_SANITIZE=ON
cmake --build build/pn-gcc-san -j
(cd build/pn-gcc-san && ctest --output-on-failure)
```

Las cuatro configuraciones (gcc y clang, con y sin sanitizadores) de una vez:

```sh
firmware/pedal-node/tools/run_all_checks.sh [directorio-de-compilación]
```

Todo se compila con `-std=c99 -Wall -Wextra -Werror -pedantic -Wconversion
-Wshadow`. Con `-DPN_SANITIZE=ON` se añade `-fsanitize=address,undefined
-fno-sanitize-recover=all`; si el compilador no puede enlazar con los
sanitizadores, la configuración falla en vez de seguir sin ellos.

Nota sobre este contenedor: clang 18 estaba instalado sin su biblioteca de
sanitizadores (`libclang-rt-18-dev`). Para la configuración clang + ASan/UBSan
se extrajo ese paquete en un directorio temporal, sin instalarlo, y se indicó a
clang con `PN_CLANG_CFLAGS="-resource-dir <dir>"`, variable que el guion pasa
solo a las compilaciones con clang. Donde el paquete esté instalado no hace
falta.

### Pruebas

| Prueba (CTest) | Qué comprueba |
|---|---|
| `test_crc16` | CRC contra una implementación de referencia independiente (división polinómica bit a bit). El valor de comprobación de `"123456789"` se calcula con las dos y se compara con `0x29B1`. Todos los bytes sueltos, búferes aleatorios, cálculo incremental, detección de cada error de un bit. |
| `test_cobs` | Vectores pequeños, fronteras de bloque (253, 254 y 255 bytes), ida y vuelta en todas las longitudes de 0 a 600, salida insuficiente, entrada mal formada. |
| `test_protocol` | Codificación byte a byte de cada tipo de trama contra bytes producidos por `tools/ref_frames.py` (CRC de la biblioteca estándar de Python y COBS propio). Rechazos por tamaño, CRC, versión, tipo, sentido y campos; orden de las comprobaciones; contadores; receptor de flujo: tramas vacías, resincronización, límite de 32 bytes, tramas partidas en cualquier punto. |
| `test_debounce` | Cambio en la muestra N, trenes de rebote, asimetría 1/50 de la parada, cuentas límite, y una propiedad contra un oráculo que guarda el historial. |
| `test_node` | Secuencia de arranque, EVENT por cada cambio y su orden, parada (primera muestra abierta, 50 muestras cerradas), LED, `host_timeout` y su recuperación, HELLO, tramas inválidas y sus contadores, resincronización, límite de trabajo por tick, cola de transmisión (transmisor lento, detenido, cola llena, trama cortada), intervalo ciego, política del watchdog. |
| `test_node_timing` | Cadencia de STATUS en 3 000 s de tiempo simulado (150 000 STATUS, más de dos vueltas de `seq`), contador de milisegundos cruzando 2^32, `host_timeout` a través del desborde y tras un silencio muy largo, ticks irregulares, lazo detenido. |
| `test_fuzz` | Semillas fijas. COBS, análisis de tramas y receptor de flujo con bytes aleatorios (2 000 000 de bytes por sentido) contra modelos de referencia escritos aparte; búferes de tamaño exacto en el montículo para que ASan vea cualquier acceso fuera de límites. Nodo completo durante 400 000 ticks con ruido en la línea, tramas dañadas y válidas, entradas con rebote y ticks irregulares, arrancando cerca del desborde de 2^32. |
| `test_sim_tcp` | Integración: lanza `pedal-node-sim`, se conecta por TCP, recibe HELLO, el EVENT de arranque y STATUS, envía HOST_HEARTBEAT, inyecta entradas por stdin y comprueba los EVENT; basura en la línea y HELLO_REQ; `host_timeout`; reinicio por watchdog; reconexión; continuidad de `seq`. |
| `test_shared_vectors` | Vectores de `contracts/vectors/` (ver abajo). |
| `core_source_constraints`, `core_external_symbols` | Restricciones del núcleo (ver «Estructura»). |
| `template_port_is_guarded`, `template_main_is_guarded` | El esqueleto del port no compila y el mensaje lo dice. |
| `template_port_matches_hal` | Sin sus `#error`, el esqueleto es C válido y define las 8 funciones de la HAL con los prototipos de `pn_hal.h`. |

Las pruebas propias no dependen de `contracts/vectors/`.

### Vectores compartidos

`tools/gen_vectors_header.py` (Python 3, solo biblioteca estándar) convierte
`crc16-ccitt-false.json`, `cobs.json` y `pedal-frames.json` en un encabezado C
que usa `test_shared_vectors`. CMake lo ejecuta al compilar. Si falta alguno
de los tres archivos, o Python 3, la prueba aparece en CTest como *Skipped* con
el motivo; no falla y no cuenta como superada. El directorio se cambia con
`-DPN_CONTRACT_VECTORS_DIR=<dir>`.

Con los vectores actuales la prueba comprueba 19 casos de CRC, 27 de COBS (más
2 entradas que el decodificador también acepta y 8 errores), 35 tramas
válidas, 32 inválidas y 10 flujos. No comprueba los 13 casos de `seq_tracking`
ni los 4 de `uptime_elapsed`: describen el comportamiento del lado receptor
(borde), que no forma parte de este firmware.

## Simulador `pedal-node-sim`

El mismo núcleo, con el reloj real del PC, un socket TCP en lugar de la línea
serie y órdenes de texto en lugar de pedales:

```sh
build/pn-gcc/pedal-node-sim <puerto> [--no-stdin] [--hw-rev N] [--serial N]
                            [--watchdog-ms N] [--uptime-offset-ms N]
```

- Escucha en `127.0.0.1:<puerto>` (0 = cualquier puerto libre) e imprime
  `LISTENING 127.0.0.1 <puerto>` en stdout cuando está listo.
- Un cliente a la vez. El nodo arranca cuando el cliente se conecta (envía
  HELLO y el EVENT de arranque) y se apaga cuando se va.
- Órdenes por stdin, una por línea, respondidas con `OK ...` o `ERR ...`:
  `clutch 0|1`, `aux 0|1`, `stop 0|1` (1 abre el lazo de parada),
  `stall <ms>` (el lazo deja de ejecutarse; sirve para probar el watchdog),
  `reset`, `stats` (imprime una línea `STATS` con los contadores) y `quit`.
- El watchdog simulado (1000 ms por defecto) reinicia el nodo si no se
  alimenta; el arranque siguiente lleva el indicador `watchdog_reset`.
- Si el proceso se retrasa más de 100 ms respecto del reloj real, no repite
  los ticks perdidos: el contador de milisegundos salta, como en una placa
  cuyo lazo estuvo bloqueado, y el nodo lo trata como un intervalo ciego (ver
  más abajo).

## Comportamiento y decisiones

Los valores numéricos de esta sección son objetivos de diseño provisionales,
tomados del contrato o elegidos aquí; ninguno está validado con hardware.

**Un tick, un instante.** `pn_node_tick` lee el reloj una vez y hace, en este
orden: descarte de tramas viejas de la cola, recepción (hasta 64 bytes),
`host_timeout`, entradas y sus EVENT, LED, STATUS si toca, HELLO si está
pedido, entrega de bytes al port y decisión sobre el watchdog. Así todas las
tramas de un tick describen el mismo estado: el STATUS que coincide con un
cambio sale después del EVENT y ya lo refleja.

**Arranque.** Estado inicial del lado seguro: parada activa, pedales sueltos,
`host_timeout` activo, LED en «parada o falla». Se envían HELLO (`seq` 0) y el
EVENT `boot` (`seq` 1, `inputs` = `0x02`). Con el lazo de parada cerrado,
`stop_released` sale en la muestra 50 (uptime 50 ms).

**Antirrebote.** Por muestras consecutivas, una por tick, como define el
contrato (sección 8.1): el estado cambia en la N-ésima muestra consecutiva con
el nivel nuevo. Embrague y auxiliar: 5 muestras en los dos sentidos. Parada:
se activa en la primera muestra con el lazo abierto y se libera en la muestra
50 con el lazo cerrado; cualquier muestra abierta reinicia la cuenta. La
cuenta es de muestras, no de tiempo: si el lazo va lento, el antirrebote dura
más, nunca menos. Una interrupción del lazo de 1 ms queda reportada como
parada activa durante al menos 50 ms, es decir, en al menos dos STATUS además
del EVENT.

**Intervalo ciego (decisión propia, no está en el contrato).** Si entre dos
ticks pasan más de 20 ms (`PN_MAX_SAMPLE_GAP_MS`, un periodo de STATUS), el
nodo no pudo ver las entradas durante ese tiempo: una pulsación de la parada
pudo empezar y terminar, y un pedal que figuraba pisado pudo soltarse. En el
primer tick tras el intervalo las entradas vuelven al lado seguro, igual que
tras un reinicio: parada activa, pedales sueltos, con un EVENT por cada
entrada que cambia, y cada una debe completar de nuevo su antirrebote. Coste:
una parada activa durante 50 ms y una interrupción del embrague de 5 ms
después de cada intervalo ciego. Se cuenta en `sample_gaps`.

**`host_timeout`.** Se activa cuando pasan 500 ms o más sin un HOST_HEARTBEAT
válido (diferencia de tiempos módulo 2^32) y queda retenido hasta el siguiente
latido válido. Mientras está activo, el último `host_state` recibido se
considera caducado y se trata como `idle`.

**LED.** «Parada o falla» si la parada está activa, hay `host_timeout` o el
borde informa de falla; si no, apagado mientras el borde informa `idle`;
«embragado» con el embrague pisado y sesión activa; «en reposo» en cualquier
otro caso. `pn_hal_set_led` se llama al iniciar y después solo cuando el
estado cambia.

**Recepción.** Límite de 32 bytes entre delimitadores. Una trama se descarta
entera y se cuenta por su causa (COBS mal formado, tamaño, CRC, versión, tipo,
campo), en el orden de comprobaciones del contrato; los contadores saturan.
Tras basura, el receptor se resincroniza en el siguiente delimitador. El
trabajo por tick está acotado a 64 bytes; lo demás espera en el port.

**Transmisión.** Cola circular de 128 bytes (8 tramas). Una trama entra entera
o no entra; si no cabe se descarta la nueva, se cuenta en `tx_frames_dropped`
y su `seq` se consume igualmente, de modo que el receptor ve el hueco.

**Frescura de la cola (decisión propia).** Las tramas llevan el estado de un
botón de parada: entregarlas tarde, como si fueran actuales, es peor que no
entregarlas. Si la cola lleva 60 ms o más sin vaciarse (`PN_TX_MAX_BACKLOG_MS`)
al empezar un tick, todo lo encolado se descarta (`tx_frames_stale`). Una trama
que ya estaba a medias en la línea no se puede retirar, así que se estropea a
propósito: si le quedaba algún byte codificado, se cierra con un delimitador
(el receptor recibe un prefijo demasiado corto para su tipo); si solo le
faltaba el delimitador, se envía antes un `0xFF`, que como código COBS anuncia
254 bytes que no existen. En los dos casos el receptor la rechaza y ve un hueco
en `seq`. Consecuencia: ninguna trama se entrega al port más de 60 ms después
de generarse. La regla es conservadora: con un transmisor cuyo caudal apenas
alcanza y que nunca vacía la cola, también descarta tramas que por sí solas
serían recientes.

**HELLO no compite con el estado.** La respuesta a HELLO_REQ sale después del
STATUS del tick y solo cuando el port ya había aceptado todo lo anterior. Las
peticiones que llegan mientras una respuesta está pendiente se contestan con
esa única HELLO. Una ráfaga de HELLO_REQ no retrasa STATUS ni EVENT más que
una trama (16 bytes).

**Watchdog.** `pn_node_loop_progressed` decide al final de cada tick. Solo se
alimenta si se completaron todas las etapas del tick, si el reloj avanzó desde
la última vez (una base de tiempos parada debe acabar en reinicio) y si se
generó un STATUS en los últimos 100 ms. `pn_node_init` no lo alimenta. Un
transmisor detenido no es un lazo detenido: el watchdog se sigue alimentando y
el borde detecta el silencio por su cuenta.

**Contadores.** `pn_node_stats_t`: tramas aceptadas, rechazos por causa,
tramas encoladas, descartadas por cola llena, descartadas por viejas e
intervalos ciegos. El protocolo v1 no tiene trama para transportarlos; quedan
a disposición del port y, en el simulador, de la orden `stats`.

### Interpretaciones del contrato

- «5 muestras (5 ms)»: cinco muestras consecutivas a 1 ms abarcan 4 ms entre la
  primera y la quinta. Se implementa el número de muestras, que es lo que el
  contrato define de forma operativa y lo que fija el EVENT `stop_released` a
  los 50 ms del arranque. Lo mismo para las 50 muestras de la parada.
- «HELLO en respuesta a cada HELLO_REQ»: se agrupan las peticiones que llegan
  antes de que salga la respuesta pendiente (ver arriba).
- El contrato no dice qué hacer con tramas que no se pudieron transmitir a
  tiempo ni con un lazo que estuvo detenido sin reiniciarse. Las dos decisiones
  de arriba (frescura de la cola e intervalo ciego) eligen el lado seguro.

## Cifras

Objetivos de diseño provisionales (ninguno medido en hardware): STATUS cada
20 ms; antirrebote de 5 muestras y de 1/50 muestras; `host_timeout` a 500 ms;
frescura de la cola de 60 ms; intervalo ciego de 20 ms; antigüedad máxima del
último STATUS para alimentar el watchdog de 100 ms; cola de 128 bytes;
64 bytes recibidos por tick; línea serie a 115200 baudios 8N1 (supuesto del
contrato, por validar con el hardware elegido).

Medido en este contenedor el 2026-12-11 (`nproc` = 4, «Intel(R) Xeon(R)
Processor», Linux x86-64, gcc 13.3.0, clang 18.1.3). No son cifras de un
microcontrolador:

| Qué | Valor | Comando |
|---|---|---|
| CTest, 4 configuraciones | 14 de 14 pruebas superadas en cada una; unos 2,9 s por configuración | `tools/run_all_checks.sh` |
| Comprobaciones por ejecutable (gcc, sin sanitizadores) | `test_crc16` 937, `test_cobs` 29 022, `test_protocol` 7 629, `test_debounce` 1 600 466, `test_node` 20 089, `test_node_timing` 69 074, `test_fuzz` 21 111 845, `test_shared_vectors` 1 982, `test_sim_tcp` 134 | última línea de cada ejecutable de prueba |
| Más de 3 000 000 de ticks simulados (`test_node_timing`, gcc sin sanitizadores) | 0,17 s | `time ./test_node_timing` |
| STATUS recibidos por TCP en 1 000 ms de reloj real | 50 | `test_sim_tcp` |
| `host_timeout` visto por TCP tras el último latido | 516 ms (nominal 500 más la espera hasta el STATUS siguiente) | `test_sim_tcp` |
| Silencio antes del reinicio por watchdog simulado de 1 000 ms | 999 ms | `test_sim_tcp` |
| Código del núcleo, x86-64, `gcc -std=c99 -Os` | 5 050 bytes de texto, 0 de datos y 0 de bss | `size` sobre los 5 objetos |
| `sizeof(pn_node_t)`, x86-64 | 292 bytes | programa de una línea con `sizeof` |
| Marcos de pila del núcleo, x86-64, `gcc -std=c99 -Os -fstack-usage` | las 33 funciones que quedan tras la optimización tienen marco estático; el mayor es de 128 bytes (`pn_node_tick`, sin contar las funciones que llama) | archivos `.su` |

## Límites / no implementado

- **No hay port a ninguna placa.** `ports/template/` es un esqueleto con cada
  función de la HAL documentada y rotulado «no implementado: requiere placa y
  toolchain»; lleva `#error` al principio y en cada función para que no pueda
  compilarse por accidente. Polaridad de las entradas, resistencias, UART,
  temporizador de 1 ms, watchdog y causa de reinicio están por hacer y por
  probar en hardware.
- Ningún tiempo de ejecución, consumo de pila o tamaño se ha medido en un
  microcontrolador. El tiempo de un tick está acotado por construcción (todos
  los lazos tienen cota fija) pero no medido en el peor caso.
- La ausencia de recursión se comprobó por lectura, no con una herramienta.
- El firmware supone un único contexto de ejecución: `pn_node_tick` y
  `pn_node_rx_byte` no son reentrantes y no deben llamarse desde una
  interrupción.
- El nodo no puede ver una pulsación de la parada más corta que el intervalo
  entre dos muestras (1 ms en funcionamiento normal). Para intervalos de más
  de 20 ms aplica la regla del intervalo ciego; entre 1 y 20 ms no hay
  mitigación en el nodo.
- Con un solo contacto de parada, un cortocircuito que mantenga el lazo
  cerrado no se detecta. El lazo abierto (cable cortado, conector suelto) sí
  equivale a parada activa.
- La regla de frescura cubre la cola del nodo. No cubre lo que un port, un
  adaptador USB-serie o, en el simulador, el búfer del socket del sistema
  retengan después de aceptar los bytes; `pn_hal.h` pide al port que su búfer
  de salida sea pequeño.
- Un reinicio (por watchdog, por ejemplo) puede cortar una trama a medias. El
  nodo no envía un delimitador antes del HELLO de arranque, así que ese HELLO
  puede llegar pegado al resto de la trama cortada y ser rechazado por el
  receptor. El EVENT `boot` y los STATUS siguientes llegan enteros, y el borde
  puede pedir la identidad con HELLO_REQ.
- Los contadores no viajan por el protocolo v1 (no hay trama para ello), así
  que el borde no puede leerlos de un nodo real; RNF-54 queda cubierto en el
  nodo solo hasta donde llega el port.
- El protocolo v1 no tiene un indicador para «intervalo ciego» ni para
  «tramas descartadas»: el borde los ve como un EVENT `stop_asserted` y como
  huecos en `seq`.
- El pedal auxiliar solo se reporta (EVENT y bit de `inputs`); la distinción
  entre pulsación corta y larga pertenece al borde.
- El LED tiene cuatro estados lógicos; cómo se muestran (color, parpadeo) es
  cosa del port.
- `pedal-node-sim` y `test_sim_tcp` necesitan POSIX (sockets, `poll`, `fork`).
  No se probó en Windows ni en macOS.
- `test_shared_vectors` no comprueba los casos `seq_tracking` ni
  `uptime_elapsed` de `pedal-frames.json` (comportamiento del receptor).
- No hay actualización de firmware, almacenamiento persistente ni
  configuración en tiempo de ejecución: `hw_rev` y el número de serie los da
  el port.
