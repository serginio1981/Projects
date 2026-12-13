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
tools/             conversor de vectores, referencia de tramas, guion de verificación,
                   comprobación de conformidad del simulador por TCP
```

El núcleo no usa memoria dinámica, recursión ni coma flotante, no tiene estado
global (todo vive en `pn_node_t`, que reserva quien llama) y solo incluye
`<stdint.h>`, `<stddef.h>`, `<stdbool.h>` y `<string.h>`. Dos pruebas lo
comprueban de forma automática: `core_source_constraints` (encabezados
permitidos, palabras prohibidas, literales de coma flotante) y
`core_external_symbols` (los únicos símbolos externos de la biblioteca son las
8 funciones de la HAL y `memcpy`/`memset`/`memmove`/`memcmp`, además de los que
añade el propio compilador para los sanitizadores o la protección de pila). Una
tercera, `core_no_recursion`, compila cada archivo de `src/` con gcc y
`-fcallgraph-info`, reconstruye el grafo de llamadas y falla si hay un ciclo
(recursión directa o a través de varias funciones) o una llamada indirecta;
antes comprueba que detecta un ciclo de control escrito a propósito. Las
llamadas entre archivos se unen por el nombre de la función, y como la prueba
también rechaza las llamadas indirectas, el grafo así obtenido es completo.
Necesita gcc (clang no tiene esa
opción); en las configuraciones con clang usa el gcc del sistema si lo hay y,
si no, aparece como *Skipped*.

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
simulador, sus pruebas TCP y `sh`), Python 3 para la prueba de vectores
compartidos y la de conformidad del simulador, `nm` (binutils) para dos
comprobaciones estáticas y gcc para la comprobación de recursión. Las pruebas
no usan Internet ni puertos fijos (el simulador pide al sistema un puerto
libre en 127.0.0.1).

Lo que no se puede ejecutar no se da por superado: si falta Python 3 o algún
archivo de vectores, `test_shared_vectors` y `sim_contract_conformance`
aparecen en CTest como *Skipped* con el motivo; si falta `nm`, lo mismo ocurre
con `core_external_symbols` y `template_port_matches_hal`; sin gcc, con
`core_no_recursion`; sin `sh`, con `run_all_checks_reports_failures`. En un
sistema que no sea POSIX, `pedal-node-sim` y `test_sim_tcp` no se compilan ni
se registran, y CMake lo avisa al configurar.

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

El guion muestra el final del informe de CTest de cada configuración y guarda
el informe completo en `<directorio>/<configuración>/ctest.log`. Se detiene con
estado distinto de cero en la primera configuración que falle (al configurar,
compilar o probar) y solo imprime `==== all four configurations passed` si
pasan las cuatro. Una versión anterior pasaba la salida de CTest por una
tubería hacia `tail`, y `/bin/sh` no tiene `pipefail`: el fallo de CTest
quedaba oculto y el guion terminaba con éxito. `run_all_checks_reports_failures`
lo ejecuta ahora con compiladores y un `ctest` falsos para fijar ese
comportamiento.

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
| `test_node` | Secuencia y bytes de arranque (delimitador inicial incluido), pérdida de HELLO y del EVENT `boot` cuando el port no acepta nada durante 60 ms y recuperación con HELLO_REQ, reinicio que corta una trama en cada uno de sus puntos, EVENT por cada cambio y su orden, parada (primera muestra abierta, 50 muestras cerradas), ticks dentro del mismo milisegundo, entradas que el port deja sin escribir, LED, `host_timeout` y su recuperación, una HELLO por petición y su cota, orden STATUS/HELLO dentro de un tick, tramas inválidas y sus contadores, resincronización, límite de trabajo por tick, cola de transmisión (transmisor lento, detenido, cola llena, cola llena exacta, trama cortada, frescura a través del desborde del reloj), parada retenida hasta que una trama que la lleva sale entera (también con la cola llena, tras un intervalo ciego y en el arranque con un port lento; barrido de 2 100 combinaciones de pulsación y atasco del transmisor), port que informa de más bytes de los ofrecidos o pedidos, intervalo ciego, política del watchdog, recuperación de la cadencia de STATUS tras un salto del reloj. |
| `test_node_timing` | Cadencia de STATUS en 3 000 s de tiempo simulado (150 000 STATUS, más de dos vueltas de `seq`), contador de milisegundos cruzando 2^32, `host_timeout` a través del desborde y tras un silencio muy largo, ticks irregulares, lazo detenido. |
| `test_fuzz` | Semillas fijas. COBS, análisis de tramas y receptor de flujo con bytes aleatorios (2 000 000 de bytes por sentido) contra modelos de referencia escritos aparte; búferes de tamaño exacto en el montículo para que ASan vea cualquier acceso fuera de límites. Nodo completo durante 400 000 ticks con ruido en la línea, tramas dañadas y válidas, entradas con rebote y ticks irregulares, arrancando cerca del desborde de 2^32. |
| `test_sim_tcp` | Integración: lanza `pedal-node-sim`, se conecta por TCP, recibe el delimitador inicial, HELLO, el EVENT de arranque y STATUS, envía HOST_HEARTBEAT, inyecta entradas por stdin y comprueba los EVENT; basura en la línea y HELLO_REQ (tres peticiones, tres HELLO); `host_timeout`; reinicio por watchdog; reconexión; proceso del simulador detenido 300 ms con SIGSTOP (intervalo ciego); continuidad de `seq`. Decodifica con el receptor del propio componente. |
| `test_shared_vectors` | Vectores de `contracts/vectors/` (ver abajo). |
| `sim_contract_conformance` | Conformidad vista desde fuera: `tools/check_sim_conformance.py` (Python 3, solo biblioteca estándar) trae su propio COBS, un CRC bit a bit y un receptor escritos desde el contrato, sin código de este componente; primero los comprueba contra los vectores compartidos y después habla con `pedal-node-sim` por TCP. Compara byte a byte los bytes de arranque con `hello_fw_0_1_0` y `event_boot`; comprueba cadencia y `uptime_ms` de STATUS, `stop_released` a los 50 ms, la regla del LED para cada `host_state` con el embrague suelto y pisado, `host_timeout`, una HELLO por HELLO_REQ (1, 3 y 8), el orden y las entradas de los EVENT, `seq` sin huecos, bits reservados a cero, orden de bytes con un número de serie y un `uptime_ms` de cuatro bytes distintos y el paso por 2^32; y envía al nodo cada trama inválida y cada flujo de los vectores, comparando los contadores por causa del nodo (orden `stats`) con los que predice su propio receptor en el papel del nodo. Usa el reloj real; se ejecuta sola (`RUN_SERIAL`). |
| `core_source_constraints`, `core_external_symbols`, `core_no_recursion` | Restricciones del núcleo (ver «Estructura»). |
| `run_all_checks_reports_failures` | `tools/run_all_checks.sh` con `gcc`, `clang`, `cmake` y `ctest` falsos: termina con éxito y la línea final cuando todo pasa; termina con error, sin la línea final y sin seguir con la configuración siguiente cuando CTest falla en `gcc` o en `clang-san`. |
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

También compara los bytes que el nodo envía al arrancar con los vectores
`hello_fw_0_1_0` y `event_boot` (precedidos por el delimitador inicial). Si
esos dos vectores dejan de existir con ese nombre, o la versión de firmware
del vector ya no es la de este código, esa comparación no se hace y la prueba
lo dice con una línea `NOTE`; el resto de la prueba sigue valiendo.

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
  un delimitador `0x00`, HELLO y el EVENT de arranque) y se apaga cuando se
  va.
- Si el cliente no lee y el búfer del socket se llena, el port no acepta más
  bytes y el nodo aplica sus reglas de cola (ver «Frescura de la cola»).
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

**Cadencia de STATUS.** Cada 20 ms del reloj del nodo, sin deriva cuando un
tick llega tarde menos de un periodo. Si el instante previsto no queda dentro
del periodo siguiente (se perdió un periodo entero o el contador de
milisegundos dio un salto, hacia delante o hacia atrás), el STATUS sale en ese
tick y la cadencia vuelve a empezar desde ahí: ni ráfaga para recuperar, ni
silencio hasta un instante lejano.

**Arranque.** Estado inicial del lado seguro: parada activa, pedales sueltos,
`host_timeout` activo, LED en «parada o falla». Se envían, en este orden, un
delimitador `0x00`, HELLO (`seq` 0) y el EVENT `boot` (`seq` 1, `inputs` =
`0x02`): 33 bytes. Estas dos tramas no están exentas de la regla de frescura
(ver «Frescura de la cola»): si el port no acepta nada durante 60 ms desde
`pn_node_init` (por ejemplo, un USB que el equipo de borde aún no ha abierto),
se descartan con el resto de la cola; el borde obtiene la identidad con
HELLO_REQ (sección 9.1 del contrato) y el EVENT `boot` no se repite. El
delimitador es decisión propia: cierra lo que un
reinicio pudo dejar a medias en la línea para que HELLO no llegue pegado a
ello; el contrato (sección 3.3) manda al receptor ignorar un delimitador
inicial, así que para él la primera trama sigue siendo HELLO. Tiene un coste
que se describe en «Límites». Con el lazo de parada cerrado, `stop_released`
sale en la muestra 50 (uptime 50 ms) si el port aceptó las tramas de arranque
dentro de `pn_node_init`; si tarda más, se retrasa lo mismo (ver «La parada
no se libera sin haberse reportado»).

**Antirrebote.** Por muestras consecutivas, como define el contrato (sección
8.1): el estado cambia en la N-ésima muestra consecutiva con el nivel nuevo.
Embrague y auxiliar: 5 muestras en los dos sentidos. Parada: se activa en la
primera muestra con el lazo abierto y se libera en la muestra 50 con el lazo
cerrado; cualquier muestra abierta reinicia la cuenta. Hay una muestra por
milisegundo del reloj, no por llamada: un tick que encuentra el mismo
milisegundo que el anterior (un lazo que va más rápido que el reloj, una base
de tiempos parada) no cuenta como muestra, y lo único que hace con las
entradas es el sentido seguro (un lazo de parada abierto activa la parada en
el acto). Si el lazo va lento, el antirrebote dura más; nunca menos. Si el
port no escribe algún campo de las entradas, vale el lado seguro (lazo
abierto, pedales sueltos). Una interrupción del lazo de 1 ms queda reportada
como parada activa durante al menos 50 ms, es decir, en al menos dos STATUS
además del EVENT.

**La parada no se libera sin haberse reportado (decisión propia, no está en
el contrato).** Desde que la parada se activa (también en el arranque y tras
un intervalo ciego) hasta que el port acepta entera, delimitador incluido,
una trama que lleva el bit de parada, las muestras con el lazo cerrado no
cuentan para liberarla. Sin esta regla, un atasco del transmisor de algo más
de 60 ms que coincidiera con una pulsación corta podía hacer que el borde
nunca la viera: la regla de frescura descartaba las tramas que la llevaban y
el nodo la liberaba por su cuenta (`test_node` barre 2 100 combinaciones de
duración de la pulsación y del atasco). Consecuencias: `stop_released` puede salir más de
50 ms después de cerrarse el lazo (lo que tarde en salir la trama), y con un
transmisor que no acepta nada la parada queda activa indefinidamente. Una
trama descartada por cola llena no cuenta como reporte, ni lo hacen las
tramas anteriores que estuvieran en la cola.

**Intervalo ciego (decisión propia, no está en el contrato).** Si entre dos
ticks pasan más de 20 ms (`PN_MAX_SAMPLE_GAP_MS`, un periodo de STATUS), el
nodo no pudo ver las entradas durante ese tiempo: una pulsación de la parada
pudo empezar y terminar, y un pedal que figuraba pisado pudo soltarse. En el
primer tick tras el intervalo las entradas vuelven al lado seguro, igual que
tras un reinicio: parada activa, pedales sueltos, con un EVENT por cada
entrada que cambia, y cada una debe completar de nuevo su antirrebote. Coste:
una parada activa durante al menos 50 ms y una interrupción del embrague de
5 ms después de cada intervalo ciego. Se cuenta en `sample_gaps`.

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

**Ports que informan mal.** Si `pn_hal_serial_write` devuelve más bytes de
los ofrecidos o `pn_hal_serial_read` más de los pedidos, el nodo se queda con
lo ofrecido o lo pedido: un port defectuoso no lo lleva a indexar fuera de
sus búferes ni a trabajar sin cota.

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
serían recientes. No tiene excepciones: HELLO y el EVENT `boot` del arranque
también se descartan si el port no los acepta a tiempo. La regla acota la
antigüedad, pero no la anula: una trama puede salir con hasta 59 ms, y el borde
mantiene la última entrada conocida hasta dar por perdido el periférico a los
100 ms de silencio (sección 9.2). Con el transmisor atascado, un embrague ya
soltado puede seguir figurando pisado en el borde más de 100 ms, y una parada
pulsada puede tardar lo mismo en verse: el borde la ve cuando sale una trama
que la lleva o cuando da el periférico por perdido (ver «Límites»).

**HELLO no compite con el estado.** Cada HELLO_REQ válido se contesta con su
propia HELLO. Las respuestas salen de una en una: como mucho una por tick,
después del STATUS de ese tick y solo si al empezar el tick el port ya había
aceptado todo lo anterior. Puede haber hasta 8 respuestas debidas a la vez
(`PN_HELLO_MAX_PENDING`, las peticiones que caben en los 64 bytes de un
tick); una petición que llega con 8 ya debidas queda cubierta por ellas y no
añade otra. Una ráfaga de HELLO_REQ no retrasa STATUS ni EVENT más que una
trama (16 bytes).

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
- «HELLO en respuesta a cada HELLO_REQ»: una HELLO por petición, con la cota
  de 8 respuestas debidas a la vez descrita arriba. Con más de 8 peticiones
  válidas en un mismo tick, o acumuladas mientras el transmisor no acepta
  bytes, el número de HELLO es menor que el de peticiones.
- «Primera trama: HELLO»: el nodo envía antes un delimitador. Es una trama
  vacía, que el receptor ignora sin contarla (sección 3.3), pero es un byte
  que el texto de la sección 8.2 no menciona.
- «La primera trama es HELLO» y «EVENT `boot` al arrancar» (secciones 8.2 y
  8.3): se cumplen si el port acepta bytes en los primeros 60 ms. Si no, las
  dos tramas se descartan por viejas y la primera trama que recibe el borde es
  un STATUS con `seq` mayor que 1.
- «A los 50 ms se emite `stop_released`»: se cumple si el port acepta las
  tramas de arranque de una vez; si no, se retrasa (medido con la HAL
  simulada en «Cifras»). El retraso va siempre hacia el lado seguro.
- El contrato no dice qué hacer con tramas que no se pudieron transmitir a
  tiempo, con un lazo que estuvo detenido sin reiniciarse ni con una parada
  cuyas tramas no llegaron a salir. Las tres decisiones de arriba (frescura
  de la cola, intervalo ciego y parada retenida hasta reportarse) eligen el
  lado seguro.

## Cifras

Objetivos de diseño provisionales (ninguno medido en hardware): STATUS cada
20 ms; antirrebote de 5 muestras y de 1/50 muestras; `host_timeout` a 500 ms;
frescura de la cola de 60 ms; intervalo ciego de 20 ms; antigüedad máxima del
último STATUS para alimentar el watchdog de 100 ms; cola de 128 bytes;
64 bytes recibidos por tick; línea serie a 115200 baudios 8N1 (supuesto del
contrato, por validar con el hardware elegido).

Medido en este contenedor el 2026-12-12 (`nproc` = 4, «Intel(R) Xeon(R)
Processor», Linux x86-64, gcc 13.3.0, clang 18.1.3, CMake 3.28.3). No son
cifras de un microcontrolador. Los comandos se ejecutan desde
`firmware/pedal-node/` o desde el directorio de compilación de gcc sin
sanitizadores:

| Qué | Valor | Comando |
|---|---|---|
| CTest, 4 configuraciones | 17 de 17 pruebas superadas en cada una, en dos ejecuciones seguidas; entre 6,5 y 6,7 s de CTest por configuración (casi todo es `test_sim_tcp` y `sim_contract_conformance`, que usan el reloj real); 36,0 y 34,6 s el guion completo, compilación incluida | `PN_CLANG_CFLAGS="-resource-dir <dir>" tools/run_all_checks.sh` |
| Comprobaciones por ejecutable (gcc, sin sanitizadores) | `test_crc16` 937, `test_cobs` 29 022, `test_protocol` 7 629, `test_debounce` 1 600 466, `test_node` 30 542 (52 pruebas), `test_node_timing` 69 320, `test_fuzz` 21 105 278, `test_shared_vectors` 1 983, `test_sim_tcp` 158, `sim_contract_conformance` 323 (228 de ellas, de su propio COBS, CRC y receptor contra los vectores) | penúltima línea de cada ejecutable de prueba; para la última, `python3 -I tools/check_sim_conformance.py <compilación>/pedal-node-sim ../../contracts/vectors` |
| 3 000 000 de ticks simulados y el resto de `test_node_timing` (gcc sin sanitizadores) | entre 0,11 y 0,12 s en tres ejecuciones | `time ./test_node_timing` |
| STATUS recibidos por TCP en 1 000 ms de reloj real | 50 | `./test_sim_tcp ./pedal-node-sim` |
| `host_timeout` visto por TCP tras el último latido | 515 y 516 ms en dos ejecuciones (nominal 500 más la espera hasta el STATUS siguiente) | `./test_sim_tcp ./pedal-node-sim` |
| Silencio antes del reinicio por watchdog simulado de 1 000 ms | 999 ms | `./test_sim_tcp ./pedal-node-sim` |
| Salto del contador de milisegundos del nodo tras detener 300 ms el proceso del simulador | 311 ms desde el último STATUS | `./test_sim_tcp ./pedal-node-sim` |
| `stop_released` de arranque según los bytes que el port acepta por llamada (HAL simulada, lazo cerrado) | 50 ms con 32 bytes o más; 51 ms con 16; 53 ms con 8; 57 ms con 4 | `./test_node` (`test_boot_stop_release_follows_the_start_up_frames`) |
| Puntos de corte de una trama, seguidos de un reinicio, en los que el receptor acepta la trama vieja | 1 de 15 con al menos un byte en la línea (el corte con 15 bytes); HELLO y EVENT `boot` aceptados en los 15 | `./test_node` (`test_boot_hello_survives_a_frame_cut_by_the_reset`) |
| Código del núcleo, x86-64, `gcc -std=c99 -Os` | 5 253 bytes de texto, 0 de datos y 0 de bss | `size` sobre los 5 objetos de `src/` |
| `sizeof(pn_node_t)`, x86-64 | 296 bytes | programa de una línea con `sizeof` |
| Marcos de pila del núcleo, x86-64, `gcc -std=c99 -Os -fstack-usage` | las 33 funciones que quedan tras la optimización tienen marco estático; el mayor es de 128 bytes (`pn_node_tick`, sin contar las funciones que llama) | archivos `.su` |

Pruebas de mutación manuales (un defecto verosímil cada vez sobre una copia,
gcc, toda la batería de CTest): de 85 defectos aplicados en dos tandas (59 y
26), 79 hacían fallar alguna prueba y 6 no; para esos 6 se añadieron las
pruebas que ahora los detectan (parada pulsada con la cola llena, port que
informa de más en escritura, lectura y cierre de trama estropeada, orden
STATUS/HELLO, proceso del simulador detenido). Un defecto más de la primera
tanda no llegó a aplicarse (su patrón ya no coincidía con el código) y se
repitió en la segunda con otro texto. Los guiones de mutación son de trabajo
y no forman parte del repositorio, de modo que estas cuentas no se pueden
reproducir con un comando de este directorio.

Tercera revisión, con los mismos límites (guiones de trabajo fuera del
repositorio, mismo contenedor):

- Mutación: 32 defectos más, uno cada vez sobre una copia, gcc, toda la
  batería de CTest de entonces (14 pruebas): los 32 hacen fallar alguna prueba.
  Con los mismos 32 defectos y solo `sim_contract_conformance`, fallan 13: los
  que se ven en la línea (bytes de arranque, LED, cota de HELLO, receptor,
  orden de bytes, antirrebote de la parada); los demás son reglas internas de
  tiempo y de cola que cubren las pruebas unitarias.
- Arnés adversarial (`pn_node_tick` con la HAL simulada, `-O2`, y un borde que
  sigue la sección 9.2 del contrato): límites del port de 0 a sin límite por
  llamada, atascos de hasta 250 ms, ticks en el mismo milisegundo, saltos del
  reloj de 2 a 40 ms, reinicios por watchdog en mitad de una trama, latidos y
  basura en la línea, arrancando cerca de 2^32. Tres semillas de 5 000 000 de
  ticks: ninguna muestra con la parada abierta quedó sin verse en el borde
  (como parada o como periférico perdido) en 200 ms, la mayor latencia fue de
  122, 139 y 123 ms; el mayor tiempo con un embrague soltado figurando pisado,
  122, 127 y 128 ms; ninguna trama salió con más de 59 ms. Con ASan y UBSan,
  seis semillas de 1 500 000 ticks sin violaciones ni avisos.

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
- La ausencia de recursión la comprueba `core_no_recursion` con el grafo de
  llamadas de gcc. Es el grafo que gcc ve con `-O0`; no comprueba el código que
  genere otro compilador ni el de una placa.
- **Latencia con el transmisor atascado.** Si el port deja de aceptar bytes,
  el borde conserva la última entrada recibida hasta dar por perdido el
  periférico (100 ms sin STATUS, sección 9.2 del contrato), y la última trama
  que salió puede tener hasta 59 ms. Cota analítica: un embrague soltado puede
  figurar pisado en el borde unos 165 ms (5 de antirrebote, 59 de antigüedad,
  100 hasta la pérdida), y una parada pulsada puede tardar unos 160 ms en verse
  como parada activa o como periférico perdido. Medido con el arnés adversarial
  de la revisión (ver «Cifras»): como mucho 128 ms y 139 ms. El contrato no fija
  ninguna de las dos latencias.
- **Tramas de arranque.** Si el port no acepta nada en los 60 ms que siguen a
  `pn_node_init`, HELLO y el EVENT `boot` se descartan por viejos (ver
  «Arranque»). Un port USB que devuelve 0 mientras el equipo de borde no ha
  abierto el dispositivo, como pide `pn_hal.h`, lo hace en casi todos los
  arranques; el borde debe pedir la identidad con HELLO_REQ y no recibe el
  aviso de reinicio (`boot`), que solo se deduce del salto de `seq`.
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
- **Trama vieja aceptada tras un reinicio (riesgo residual conocido).** Un
  reinicio puede cortar una trama a medias. El delimitador que el nodo envía
  al arrancar la cierra: una trama de 16 bytes tiene 15 puntos de corte, y en
  14 de ellos queda un fragmento que el receptor rechaza; pero si el reinicio
  llegó justo cuando solo faltaba el delimitador, la trama queda completa y
  el receptor **acepta una trama anterior al reinicio** (por ejemplo un
  STATUS con la parada liberada y el embrague pisado) inmediatamente antes de
  HELLO y del EVENT `boot`. Según la sección 9.2 del contrato, un borde que hubiera dado
  el periférico por perdido vuelve a darlo por conectado con ese STATUS y usa
  sus entradas hasta que llega el EVENT `boot` (32 bytes después: unos 2,8 ms
  a 115200 baudios, objetivo de diseño provisional). Ningún preámbulo hecho
  solo de delimitadores lo evita, y cualquier otro preámbulo costaría al
  receptor un rechazo contado en cada arranque limpio. Sin el delimitador
  (versión anterior de este firmware) la trama vieja nunca se aceptaba, pero
  HELLO se perdía en todos los cortes. Quien puede cerrar el caso es el
  receptor (por ejemplo, no dando por reconectado el periférico con un único
  STATUS); está anotado como asunto para el contrato. La prueba
  `test_boot_hello_survives_a_frame_cut_by_the_reset` fija el comportamiento
  en los 15 puntos de corte.
- `stop_released` puede salir más de 50 ms después de cerrarse el lazo de
  parada, y nunca sale mientras el transmisor no acepte una trama entera (ver
  «La parada no se libera sin haberse reportado»).
- Como mucho 8 respuestas HELLO debidas a la vez; las peticiones que excedan
  esa cota no reciben una HELLO propia.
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
- `pedal-node-sim`, `test_sim_tcp` y `sim_contract_conformance` necesitan POSIX
  (sockets, `poll`, `fork`, `select` sobre tuberías). No se probó en Windows ni
  en macOS.
- `test_shared_vectors` no comprueba los casos `seq_tracking` ni
  `uptime_elapsed` de `pedal-frames.json` (comportamiento del receptor).
- No hay actualización de firmware, almacenamiento persistente ni
  configuración en tiempo de ejecución: `hw_rev` y el número de serie los da
  el port.
