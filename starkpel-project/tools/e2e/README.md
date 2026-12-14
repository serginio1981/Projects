# tools/e2e — demostración de extremo a extremo

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

## Propósito

`run_demo.py` arranca en una sola máquina los componentes reales de STARKPEL y lleva un caso
sintético desde el pipeline hasta una sesión de ensayo en la mesa y de vuelta a la nube. Cada paso
tiene aserciones explícitas con mensajes claros. Todo ocurre en un directorio temporal, con claves
efímeras, puertos efímeros (puerto 0) y sin acceso a Internet. Ninguna clave, certificado ni
paquete se escribe en el repositorio.

Lo que **no** es: una prueba con hardware, con un sensor de manos real ni con una pantalla de campo
de luz. Las manos son sintéticas y el periférico es el firmware compilado para el *host*.

## Cómo construir y ejecutar

Desde la raíz del repositorio:

```sh
make setup      # entornos de Python (uv) y dependencias del simulador (pnpm)
make demo       # equivale a: cd tools/e2e && .venv/bin/python run_demo.py --screenshot ../../docs/img/simulador.png
```

O a mano, con su propio entorno:

```sh
cd tools/e2e
uv venv .venv && uv pip install --python .venv/bin/python -e ".[dev]"
.venv/bin/python run_demo.py [--work-dir DIR] [--report FICHERO] [--skip-build] [--screenshot PNG]
.venv/bin/python -m pytest -q      # pruebas de las piezas de la demostración
.venv/bin/ruff check .
```

- `--work-dir`: directorio de trabajo, que debe estar fuera del repositorio. Por defecto se crea
  uno nuevo con `mktemp`. Se conserva al terminar, con los registros de cada proceso en `logs/`.
- `--report`: ruta del informe. Por defecto es `<work-dir>/e2e-report.json`.
- `--skip-build`: reutiliza `edge/target/release/starkpel-edge`. El paso 3 queda entonces como
  `skipped`, nunca como superado.
- `--screenshot`: hace además la captura del visor web contra el runtime en marcha (paso 15).

Requisitos: los entornos de `make setup` (`cloud/pipeline`, `cloud/control-plane`, `tools/e2e`),
`cargo`, `cmake` y `gcc`. Para el paso 15 también `node` y `simulator/node_modules`, con el
Chromium de Playwright ya instalado. El código de salida es 0 solo si ningún paso falló.

## Qué hace, paso a paso

```mermaid
flowchart LR
  subgraph Nube["Plano de control (local)"]
    API["API (uvicorn, SQLite temporal)"]
    BR["Puente MQTT"]
    MQ["Broker amqtt (puerto efímero)"]
  end
  subgraph Mesa["Mesa (local)"]
    RT["starkpel-edge run (agente IoT dentro)"]
    PN["pedal-node-sim (firmware en host, TCP)"]
  end
  DEMO["run_demo.py"] -->|HTTP| API
  DEMO -->|WebSocket: manos, órdenes| RT
  DEMO -->|stdin: clutch / stop| PN
  PN -->|tramas del pedal| RT
  RT <-->|MQTT| MQ
  BR <--> MQ
  RT -->|HTTP: paquetes, subida del registro| API
```

| Paso | Qué comprueba |
|---|---|
| 1 | `contracts/tools/validate.py` termina sin fallos. |
| 2 | El firmware compila con CMake y `pedal-node-sim` escucha en un puerto efímero. |
| 3 | `cargo build --release -p starkpel-runtime`. |
| 4 | *Broker* amqtt, `alembic upgrade head`, API con `uvicorn --port 0` y puente MQTT en marcha. |
| 5 | Dos *tenants* creados por `platform_admin` y usuarios con tokens ES256 de un emisor efímero (JWKS en un archivo temporal). |
| 6 | Pipeline: claves efímeras; registro de la clave pública; caso creado por API; fantoma con ese `case_id`; paquete firmado; `verify` con el `manifest_sha256` esperado. |
| 7 | Subida del paquete (tar), control de calidad por otra persona y aprobación clínica: el caso queda `clinically_approved`. |
| 8 | Alta de dos mesas (una por *tenant*) con la CSR de `starkpel-edge keys csr`; token de dispositivo obtenido con la aserción firmada por la clave de la mesa; publicación del caso en la mesa del *tenant* A. |
| 9 | `starkpel-edge run` con agente y sin caso: el agente descarga el paquete, verifica firma y *hashes*, y la sombra `reported` lo lista como `synced`. Se comprueba la copia del almacén y que el proceso termina limpio con SIGTERM. |
| 10 | `starkpel-edge run` con el paquete del almacén, `ticket_required = true`, periférico `tcp` y agente. **Negativo:** un boleto que vence en la mesa concede el permiso y lo retira al vencer, y `start_session` se rechaza. Después se emite un boleto válido, el agente lo informa como `accepted` y el controlador WebSocket reproduce en tiempo real `scripts/reference-myectomy.input-script.json`. Las manos van por WebSocket y el embrague y la parada se inyectan en `pedal-node-sim`. Ninguna orden se rechaza y la sesión empieza y termina. |
| 11 | Registro de la sesión: cadena `complete` (verificador propio, `e2e_lib/sessionlog.py`); ningún registro falla el esquema `session-log-record` (`schema_errors` vacío, condición de la reproducción en `session-log.md`, sección 6); tipos de registro esperados; embrague procedente del nodo; volumen retirado > 0; el supervisor pasa a `stopped` por `stop_asserted`. La parada llega con el embrague **pisado** y, entre la parada y el estado del que se reanuda la simulación, no se retira ningún tetraedro ni cambia ningún `state_hash`. |
| 12 | `starkpel-edge replay` de la sesión en vivo reproduce todos los `state_hash`. |
| 13 | El plano de control recibe el registro: estado `verified`, con el ancla `session_ended` coincidente. El resumen del plan da el mismo volumen retirado y las mismas distancias que el registro, el boleto, el plan inicial y el final, y cuenta la parada. |
| 14 | La presencia (`online`) y la telemetría de latencia llegan al plano de control. |
| 15 | Opcional (`--screenshot`): el visor web construido (`vite preview`, que reenvía al runtime) se conecta. El lienzo no está vacío (colores y desviación de luminancia), los rótulos de prototipo y de fantoma sintético son visibles y se guarda la captura. |
| 16 | **Negativos:** un paquete con un byte alterado se rechaza en la nube (422 `hash_mismatch`) y en la mesa (`verify-bundle` termina con error, y el intacto pasa). La mesa de otro *tenant* no puede leer el paquete, y no se puede publicar el caso en ella. |
| 17 | El mismo guion con el adaptador de guion del runtime (`run --headless`): cadena completa, esquema, ninguna orden rechazada y nada cambia durante la parada. **Contrafactual:** el mismo guion sin la parada (`script_without_stop`) retira tejido dentro de la ventana de la parada; si no lo hiciera, «nada retirado durante la parada» se cumpliría hiciera lo que hiciera la parada, y el paso falla. Las manos de `e2e_lib/hand.py` coinciden con las del runtime en cada cuadro (diferencia máxima ≤ 10⁻⁶ m, la tolerancia del contrato). |
| 18 | `starkpel-edge replay` de la ejecución sin cabeza reproduce todos los `state_hash`. |

Al final, y también si algo falla, se terminan todos los procesos (SIGTERM al grupo y luego
SIGKILL). Después se escribe `e2e-report.json` con los pasos, sus duraciones, sus detalles y las
cifras medidas. Si falla un paso de los obligatorios (1 a 10), los siguientes no se ejecutan y el
informe los lista como `skipped` con el motivo. Los pasos 11 a 18 se ejecutan aunque falle alguno
de ellos. Con Ctrl-C también se paran todos los procesos y se escribe el informe.

## Guion de referencia

`scripts/reference-myectomy.input-script.json` (contrato `input-script`) se genera con
`scripts/gen_reference_script.py`, que convierte objetivos en el marco del caso en posiciones de
la palma. `--check` comprueba que el archivo está al día. Recorre estos pasos:

1. Abre la sesión y envía el plan inicial.
2. Reproduce el ciclo cardíaco en modo función.
3. Pasa a modo ensayo.
4. Retrae con pinza bajo el embrague.
5. Arma la resección y reseca un volumen septal basal.
6. Hace un segundo trazo y pulsa la parada a mitad, **con el embrague todavía pisado**: la
   simulación se congela, la herramienta se desarma con causa `stop_asserted` y el trazo no retira
   nada. Sin la parada, ese mismo trazo retira tejido (lo comprueba el paso 17).
7. Suelta la parada después de terminar el trazo y luego el embrague.
8. Mide a través del septo por la zona resecada.
9. Envía el plan final y cierra la sesión.

Son valores de demostración sobre un fantoma sintético, **no** un plan quirúrgico.

## Decisiones

1. **Guion en vivo por WebSocket.** En modo en vivo el runtime solo acepta manos de un controlador
   WebSocket o ninguna. El adaptador de guion existe solo en `run --headless`. Por eso
   `e2e_lib/hand.py` reimplementa la mano sintética del contrato (secciones 2 y 3 de
   `input-script.md`) para reproducir el guion por WebSocket. Los pasos `peripheral` van a la
   entrada estándar de `pedal-node-sim`, que el runtime lee por TCP. El paso 17 comprueba que esta
   mano y la del runtime coinciden.
2. **Token de dispositivo acuñado por la demostración.** El agente no implementa el canje de la
   aserción por el token (`POST /device/token`). La demostración firma la aserción con
   `device.key.pem` y pasa el token al agente como `bearer_token_file` de `[agent.http]`.
3. **Alta por HTTP desde la demostración.** El cliente de alta del agente no es compatible con la
   API del plano de control (véase «Límites»). La demostración envía la CSR de
   `starkpel-edge keys csr` con los dos campos que acepta la API.
4. **Boleto vencido.** El plano de control no envía a la mesa boletos ya vencidos. El negativo usa
   un boleto válido durante unos segundos. Se comprueba en el registro del runtime que el permiso
   se concede, se retira al vencer y `start_session` se rechaza.
5. **Dos ejecuciones del runtime.** El runtime carga el caso solo al arrancar (`--bundle`). La
   primera ejecución, sin caso, deja que el agente sincronice el paquete. La segunda arranca con la
   copia verificada del almacén del agente.
6. **Un `state_hash` por tick en la sesión en vivo.** La configuración generada fija
   `[runtime.recording] state_hash_every_ticks = 1`, como `edge/config/headless.toml`, para que la
   reproducción compare cada tick y no solo unos pocos. El paso 12 exige más de 100 comparados.
7. **Verificador de la cadena propio.** `e2e_lib/sessionlog.py` implementa la sección 7 de
   `session-log.md` sin depender del runtime. Las pruebas lo comparan campo a campo con los
   vectores del contrato. La segunda capa (esquema de cada registro) se comprueba con
   `jsonschema` contra `contracts/jsonschema/session-log-record.schema.json`.
8. **Cómo se demuestra el congelado.** Una versión anterior de la demostración soltaba el embrague
   en el mismo instante en que pulsaba la parada y buscaba retiradas solo en los `state_hash`
   escritos *durante* la parada. El runtime congelado no escribe ninguno, y el embrague suelto ya
   termina el trazo, así que la comprobación no podía fallar: el mismo guion sin parada tampoco
   retiraba nada. Ahora (a) la parada llega con el embrague pisado; (b) se compara el estado en la
   parada con el primer `state_hash` posterior, que es el estado del que se reanuda la simulación;
   y (c) el paso 17 ejecuta el guion sin la parada y exige que ese trazo retire tejido dentro de la
   ventana de la parada. Supuesto: en el primer paso tras soltar la parada no puede retirarse nada
   legítimamente, porque la parada desarma la herramienta destructiva (decisión P-03) y el guion
   suelta la parada cuando el trazo ya terminó.
9. **Proxies.** Todo va por *loopback*. El cliente HTTP y el WebSocket de la demostración no usan
   los proxies del entorno, y `NO_PROXY` de los procesos hijos incluye `127.0.0.1` y `localhost`.

## Pruebas de la demostración

`make e2e-unit` (`pytest` y `ruff check`) ejecuta 27 pruebas sin red externa ni puertos fijos:

- `tests/test_lib.py`: la mano sintética contra los vectores `hand-poses.json` e interpolaciones
  del contrato, el guion de referencia contra los esquemas `input-script` y `hand-frame`, el
  verificador de la cadena contra todos los vectores de `session-log-chain.expected.json` y los
  tokens (JWKS y aserción con `x5t#S256`).
- `tests/test_demo.py`: el análisis del registro en el que se apoya «la parada congeló la
  simulación» (retirada aplicada con los pasos congelados, estado cambiado durante la parada,
  parada hasta el final del registro), que el guion pulsa la parada con el embrague pisado, el
  guion contrafactual, que el guion versionado es el que escribe `gen_reference_script.py`, el
  esquema del registro, el informe (un paso omitido nunca cuenta como superado), la limpieza de
  procesos también tras un fallo, la alteración de un solo byte, el `tar` de subida, el
  controlador WebSocket contra un servidor local (cada mensaje validado con `ws-client-message`)
  y el cliente HTTP con un `HTTP_PROXY` falso en el entorno.

Prueba de mutación manual (medida en este contenedor, una mutación cada vez sobre una copia, con
`pytest`): con las pruebas anteriores a esta revisión, 6 de 10 mutaciones plausibles pasaban
inadvertidas (entre ellas, invertir la detección de retiradas durante la parada, contar un paso
omitido como superado y no parar los procesos al salir). Con las pruebas actuales se detectan las
17 mutaciones probadas.

## Cifras

Cifras **medidas en este contenedor**: 4 CPU (`nproc` = 4), «Intel(R) Xeon(R) Processor»,
`make demo`. Donde hay un intervalo, son las tres ejecuciones de `make demo` de la revisión, con
las correcciones ya aplicadas. Varían entre ejecuciones.

| Medida | Valor | Fuente en `e2e-report.json` |
|---|---|---|
| `make demo` completo | 73 a 82 s, 18 de 18 pasos | `total_duration_s`, `counts` |
| Paso 11 / paso 17 (la mayor parte es la validación de esquema de cada registro; el 17 incluye dos ejecuciones sin cabeza de 2,5 y 2,7 s) | 4,7 a 4,9 s / 14,9 a 15,0 s | `steps[].duration_s` |
| Arranque del runtime → sombra `synced` | ≈ 1,1 s | `measured.case_sync_s` |
| Emisión del boleto → `accepted` en `reported` | 0,5 a 1,0 s | `measured.ticket_issue_to_reported_s` |
| Retraso máximo del envío de un cuadro de manos respecto a su hora | 1,2 a 2,1 ms | `measured.ws_max_frame_send_lateness_ms` |
| `ingress_to_frame_emit` p95 por ventana de 1 s | 4,2 a 10,1 ms; ventanas de 8 a 42 muestras, una por encima de 10 ms | `measured.runtime_latency_report_last` y tabla `telemetry_latency` del plano de control |
| `state_hash` comparados por la reproducción de la sesión en vivo | 1265, 0 divergencias | `measured.replay_live_log_hashes_compared` |
| Volumen retirado en la sesión en vivo | 248,86 mm³, igual que en la ejecución sin cabeza | registro de sesión y resumen del plan |
| Distancia medida a través del septo | 18,03 mm | ídem |
| Diferencia máxima entre la mano de `e2e_lib/hand.py` y la del runtime | 2,8 × 10⁻⁸ m en 852 cuadros | paso 17 |
| Parada con el embrague pisado | 0 tetraedros retirados y 0 cambios de estado durante la parada | paso 11 y paso 17 |
| El mismo guion sin la parada | 9 tetraedros más, retirados dentro de la ventana de la parada; 446,05 mm³ en total | `measured.without_stop_extra_tetrahedra` |
| `state_hash` comparados por la reproducción de la ejecución sin cabeza | 1272, 0 divergencias | `measured.replay_headless_log_hashes_compared` |

El objetivo de 10 ms de `ingress_to_frame_emit` es un **objetivo de diseño provisional**. Una
ventana de la sesión en vivo lo superó; ni cumplirlo ni superarlo aquí dice nada del equipo final.

## Límites / no implementado

- **El cliente de alta del agente no es compatible con la API.** `enroll()` envía `tenant_id` y
  `device_id`, que la API rechaza con 422 porque solo admite `enrollment_token` y `csr_pem`.
  Además espera `ca_pem` y `trust`, y la API devuelve `ca_certificates_pem` y `trust_store`. Por
  último, no está expuesto en la CLI de `starkpel-edge`. No se corrigió (no es un arreglo mínimo).
- **El agente no canjea la aserción por el token de dispositivo.** Lo hace la demostración, y el
  token vale como mucho 1 h (`STARKPEL_CP_DEVICE_ACCESS_TOKEN_TTL_S=3600`).
- El runtime **no emite `session_started`**. Sí emite `session_ended`, el ancla que el plano de
  control usa para verificar la subida.
- No se ejercitan aquí: revocación de boletos, retirada de casos, comandos remotos, OTA, operación
  sin conexión, deshacer y alternativas, traspaso de operador, pedal auxiliar, pausa por gesto,
  pérdida de seguimiento o del periférico, auditoría, eliminación ni alertas. Algunos tienen
  pruebas en las baterías de cada componente; véase `docs/11-trazabilidad.md`.
- *Broker* sin TLS y anónimo, HTTP sin TLS (`allow_http = true`), todo en *loopback*. No es la
  configuración de un despliegue.
- El rechazo en la mesa de un paquete con un byte alterado (paso 16) se prueba con
  `starkpel-edge verify-bundle`, que usa el cargador verificado de `starkpel-scene`; no pasa por la
  descarga del agente.
- El código de salida del runtime en vivo se anota en `measured.edge_live_exit_code` (0 en las
  ejecuciones de esta revisión), pero ninguna aserción lo comprueba.
- El runtime no escribe `state_hash` mientras está parado, así que la comprobación del congelado
  atribuye a la parada lo que cambie entre el último `state_hash` anterior y el primero posterior.
  Supone que en ese primer tick tras la parada no se retira nada legítimamente (decisión 8).
- La captura del visor (`docs/img/simulador.png`) cambia en cada ejecución. Muestra el fantoma
  sintético, no un paciente.
