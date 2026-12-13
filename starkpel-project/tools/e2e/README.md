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
| 11 | Registro de la sesión: cadena `complete` (verificador propio, `e2e_lib/sessionlog.py`); tipos de registro esperados; embrague procedente del nodo; volumen retirado > 0; el supervisor pasa a `stopped` por `stop_asserted`; ningún tetraedro se retira mientras la parada está activa. |
| 12 | `starkpel-edge replay` de la sesión en vivo reproduce todos los `state_hash`. |
| 13 | El plano de control recibe el registro: estado `verified`, con el ancla `session_ended` coincidente. El resumen del plan da el mismo volumen retirado y las mismas distancias que el registro, el boleto, el plan inicial y el final, y cuenta la parada. |
| 14 | La presencia (`online`) y la telemetría de latencia llegan al plano de control. |
| 15 | Opcional (`--screenshot`): el visor web construido (`vite preview`, que reenvía al runtime) se conecta. El lienzo no está vacío (colores y desviación de luminancia), los rótulos de prototipo y de fantoma sintético son visibles y se guarda la captura. |
| 16 | **Negativos:** un paquete con un byte alterado se rechaza en la nube (422 `hash_mismatch`) y en la mesa (`verify-bundle` termina con error, y el intacto pasa). La mesa de otro *tenant* no puede leer el paquete, y no se puede publicar el caso en ella. |
| 17 | El mismo guion con el adaptador de guion del runtime (`run --headless`): cadena completa, ninguna orden rechazada y nada retirado durante la parada. Las manos de `e2e_lib/hand.py` coinciden con las del runtime en cada cuadro (diferencia máxima ≤ 10⁻⁶ m, la tolerancia del contrato). |
| 18 | `starkpel-edge replay` de la ejecución sin cabeza reproduce todos los `state_hash`. |

Al final, y también si algo falla, se terminan todos los procesos (SIGTERM al grupo y luego
SIGKILL). Después se escribe `e2e-report.json` con los pasos, sus duraciones, sus detalles y las
cifras medidas. Si falla un paso de los obligatorios (1 a 10), los siguientes no se ejecutan. Los
pasos 11 a 18 se ejecutan aunque falle alguno de ellos.

## Guion de referencia

`scripts/reference-myectomy.input-script.json` (contrato `input-script`) se genera con
`scripts/gen_reference_script.py`, que convierte objetivos en el marco del caso en posiciones de
la palma. `--check` comprueba que el archivo está al día. Recorre estos pasos:

1. Abre la sesión y envía el plan inicial.
2. Reproduce el ciclo cardíaco en modo función.
3. Pasa a modo ensayo.
4. Retrae con pinza bajo el embrague.
5. Arma la resección y reseca un volumen septal basal.
6. Hace un segundo trazo, que la parada interrumpe: la herramienta se desarma con causa
   `stop_asserted` y el trazo no retira nada.
7. Suelta la parada.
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
6. **Verificador de la cadena propio.** `e2e_lib/sessionlog.py` implementa la sección 7 de
   `session-log.md` sin depender del runtime. Las pruebas lo comparan campo a campo con los
   vectores del contrato.

## Cifras

Cifras **medidas en este contenedor** en una sola ejecución de `make demo`: 4 CPU (`nproc` = 4),
«Intel(R) Xeon(R) Processor». Varían de una ejecución a otra.

| Medida | Valor | Fuente |
|---|---|---|
| Sincronización del caso (arranque del runtime → sombra `synced`) | ≈ 1,1 s | `measured.case_sync_s` del informe |
| Emisión del boleto → `accepted` en `reported` | ≈ 1,0 s | `measured.ticket_issue_to_reported_s` |
| Retraso máximo del envío de un cuadro de manos respecto a su hora | ≈ 1,2 ms | `measured.ws_max_frame_send_lateness_ms` |
| `ingress_to_frame_emit` p95 durante la sesión (ventana de 1 s) | ≈ 8,5 a 8,8 ms | `latency_report` del runtime y telemetría recibida en la nube |
| Volumen retirado en la sesión en vivo | 248,86 mm³ (igual en la ejecución sin cabeza) | registro de sesión y resumen del plan |
| Distancia medida a través del septo | 18,03 mm | ídem |

El objetivo de 10 ms de `ingress_to_frame_emit` es un **objetivo de diseño provisional**; que se
cumpla aquí no dice nada del equipo final.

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
- La captura del visor (`docs/img/simulador.png`) cambia en cada ejecución. Muestra el fantoma
  sintético, no un paciente.
