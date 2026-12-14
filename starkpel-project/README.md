# STARKPEL

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

STARKPEL es un prototipo de investigación para ensayar cirugías complejas antes de operar. Combina
tres cosas: una mesa holográfica de campo de luz, el control por gestos en el aire y modelos 4D
(anatomía en 3D que cambia con el tiempo). Este repositorio contiene el diseño completo (`docs/`),
los contratos entre componentes (`contracts/`) y una construcción de cada componente. Todo se puede
probar en una sola máquina sin hardware: el sensor de manos y la pantalla los sustituye un
simulador web, y el pedal es el firmware compilado para el *host*.

Lo que hay es software de investigación probado en este contenedor. No hay ningún hardware real
(sensor, pantalla de campo de luz ni placa del pedal), ningún despliegue ejecutado ni ningún
estudio con usuarios. El único caso es un **fantoma sintético**, nunca datos de pacientes.

![Visor web conectado al runtime real durante `make demo`: fantoma sintético con el volumen retirado y una medida](docs/img/simulador.png)

## Estado por componente

Recuentos de `make test`, ejecutado en este contenedor (véase «Cifras medidas»). «Parcial» indica
lo que falta; el detalle está en el apartado «Límites» del README de cada componente.

| Componente | Qué es | Estado | Pruebas que pasan |
|---|---|---|---|
| `contracts/` | Esquemas JSON, especificaciones y vectores compartidos | Implementado | `validate.py`: 2450 comprobaciones, 0 fallos |
| `cloud/pipeline/` | Desidentificación, fantoma 4D, paquete firmado y verificación (CLI) | Parcial: `segment` (imagen real → malla) no implementado | 172 |
| `cloud/control-plane/` | API, auditoría, casos, mesas, sombra, boletos, sesiones, telemetría y puente MQTT | Implementado; sin despliegue real | 248 |
| `firmware/pedal-node/` | Firmware del pedal en C, compilado para *host*, y `pedal-node-sim` | Parcial: sin *port* a ninguna placa | 17 de 17 (CTest) con gcc, con gcc + ASan/UBSan y con clang; clang + ASan/UBSan no se ejecuta aquí (falta su biblioteca de sanitizadores) |
| `edge/crates/starkpel-core` | Tipos de los contratos, firma, cadena del registro, `state_hash` | Implementado | 216 (2 ignoradas) |
| `edge/crates/starkpel-gesture` | Reconocedores de gestos y máquina de interacción | Implementado | 64 (1 ignorada) |
| `edge/crates/starkpel-sim` | Tejido XPBD con eliminación de elementos | Implementado | 95 |
| `edge/crates/starkpel-scene` | Carga verificada del paquete, reproducción 4D, medidas | Implementado | 83 (1 ignorada), incluida la prueba cruzada con un paquete del pipeline |
| `edge/crates/starkpel-lightfield` | Geometría multivista del campo de luz | Parcial: sin render, sin óptica ni calibración de pantalla | 59 |
| `edge/crates/starkpel-hid` | Enlace serie con el pedal (COBS, CRC, latido) | Implementado | 76 |
| `edge/crates/starkpel-agent` | Agente IoT: sombra, casos, boletos, telemetría, subidas, OTA simulada | Parcial: no canjea la aserción por el token de dispositivo; su cliente de alta no es compatible con la API | 78 |
| `edge/crates/starkpel-runtime` | `starkpel-edge`: lazo de tiempo real, supervisor, WebSocket, registro, reproducción | Implementado; no emite `session_started` | 62 |
| `simulator/` | Visor web (three.js), manos virtuales y consola del facilitador | Implementado | 103 unitarias y 11 de navegador |
| `deploy/` | Imagen, Compose y Kubernetes de referencia | Parcial: nada ejecutado en contenedores ni en un clúster | 85 (20 omitidas: no hay Mosquitto, PostgreSQL ni kustomize) |
| `tools/e2e/` | Demostración de extremo a extremo con aserciones | Implementado | 27, y `make demo`: 18 de 18 pasos |

Las pruebas «ignoradas» están marcadas `#[ignore]` y `cargo test` no las ejecuta. Las «omitidas»
de `deploy/` necesitan herramientas que este contenedor no tiene.

### Qué ejecuta `make test`

Las mismas comprobaciones que declara el README de cada componente:

| Objetivo | Comprobaciones |
|---|---|
| `contracts` | `contracts/tools/validate.py` (esquemas, ejemplos, vectores y generadores `--check`) |
| `firmware` | CTest en cuatro configuraciones, las de `firmware/pedal-node/tools/run_all_checks.sh`: gcc, gcc + ASan/UBSan, clang y clang + ASan/UBSan. Una configuración cuyo compilador no puede enlazar los sanitizadores se anuncia como `NOT RUN`, nunca como superada |
| `edge` | `cargo build --release -p starkpel-runtime`; `cargo test --workspace` con la prueba cruzada de `starkpel-scene` sobre un paquete que escribe `cloud/pipeline` (en `build/pipeline-ref`, se escribe una vez); `cargo clippy --workspace --all-targets -- -D warnings`; `cargo fmt --check` de los crates cuyo README lo pide (todos menos `starkpel-agent` y `starkpel-lightfield`) |
| `pipeline` | `pytest`, `ruff check` y `mypy` |
| `control-plane`, `deploy` | `pytest` y `ruff check` |
| `simulator` | `pnpm build` (tipos estrictos y sitio), `pnpm test` (Vitest) y `pnpm e2e` (navegador) |
| `e2e-unit` | `pytest` y `ruff check` de `tools/e2e`, incluida la comprobación de que el guion de referencia es el que escribe su generador |

No hay integración continua configurada para esta carpeta: `make test` y `make demo` son las
verificaciones de referencia y se ejecutan a mano.

El estado de cada caso de uso está en [docs/11-trazabilidad.md](docs/11-trazabilidad.md), sección
2: 10 casos «Implementado y probado», 26 «Parcial» y 2 «Diseñado, no construido».

## Arquitectura

```mermaid
flowchart LR
  subgraph Hospital["Hospital"]
    PIPE["cloud/pipeline<br/>fantoma, paquete firmado"]
    subgraph Mesa["Mesa holográfica (borde)"]
      RT["starkpel-edge<br/>gestos, simulación, escena,<br/>supervisor, registro"]
      AG["agente IoT<br/>(dentro de starkpel-edge)"]
      PN["nodo periférico<br/>firmware/pedal-node"]
      SIM["simulator<br/>visor y consola"]
    end
  end
  subgraph Nube["Nube"]
    API["control-plane: API"]
    BR["control-plane: puente MQTT"]
    MQ["broker MQTT"]
    ST["almacén de objetos"]
  end
  PIPE -->|"subida del paquete (HTTPS)"| API
  API --- ST
  BR <--> MQ
  AG <-->|"sombra, boletos, telemetría, eventos (MQTT)"| MQ
  AG -->|"paquetes y registros de sesión (HTTPS)"| API
  RT --- AG
  PN -->|"pedal y parada (serie)"| RT
  SIM <-->|"WebSocket: manos, órdenes, escena"| RT
```

El lazo manos → gestos → simulación → cuadro corre entero en la mesa. La nube solo administra:
casos, aprobaciones, mesas, boletos, sesiones y auditoría. La vista completa está en
[docs/05-arquitectura.md](docs/05-arquitectura.md) y las decisiones en [docs/adr/](docs/adr/).

## Requisitos

Se usaron estas herramientas; las versiones son las de este contenedor:

- Rust 1.97 (`cargo`).
- Python 3.13 con [uv](https://docs.astral.sh/uv/).
- Node 22 con pnpm 10.
- CMake y gcc.
- Para las pruebas de navegador: Chromium de Playwright 1.63 ya instalado.

No hacen falta Docker, Kubernetes ni acceso a Internet durante las pruebas. `make setup` sí
descarga dependencias de Python y de Node.

## Inicio rápido

```sh
make setup      # entornos de Python (uv) y dependencias del simulador (pnpm)
make test       # todas las baterías, componente a componente
make demo       # demostración de extremo a extremo; actualiza docs/img/simulador.png
make bench      # medida del lazo del runtime con carga sintética (10 s)
make help       # lista de objetivos
```

`make demo` deja un directorio temporal con los registros de cada proceso y el informe
`e2e-report.json` (pasos, duraciones, resultados y cifras). Imprime la ruta al terminar. Qué
comprueba cada paso: [tools/e2e/README.md](tools/e2e/README.md).

Para abrir el simulador contra el runtime real (detalle en [simulator/README.md](simulator/README.md)):

```sh
cloud/pipeline/scripts/make_reference_bundle.sh /tmp/starkpel-ref    # paquete firmado con clave efímera
edge/target/release/starkpel-edge run --config edge/config/dev-web-simulator.toml \
    --bundle /tmp/starkpel-ref/bundle --pubkey /tmp/starkpel-ref/public_key.json
cd simulator && STARKPEL_RUNTIME_URL=http://127.0.0.1:8765 pnpm dev   # y abrir la URL que imprime
```

## Mapa del repositorio

| Ruta | Contenido |
|---|---|
| `docs/` | Diseño: contexto, casos de uso, requisitos, consideraciones clínicas, arquitectura, ADR, trazabilidad |
| `contracts/` | Fuente de verdad de formatos y protocolos (JSON Schema, especificaciones, vectores, OpenAPI) |
| `cloud/pipeline/` | Herramienta del hospital: desidentificación, fantoma, paquete y verificación |
| `cloud/control-plane/` | Plano de control (monolito modular): API y puente MQTT |
| `edge/` | *Workspace* de Rust de la mesa (`crates/`) y configuraciones de ejemplo (`config/`) |
| `firmware/pedal-node/` | Firmware del nodo periférico y su simulador en *host* |
| `simulator/` | Visor web, manos virtuales y consola |
| `deploy/` | Artefactos de despliegue de referencia (sin ejecutar) |
| `tools/e2e/` | Demostración de extremo a extremo |
| `Makefile` | Objetivos `setup`, `test`, `demo`, `bench`, por componente y `clean` |

## Cifras medidas en este contenedor

Entorno: 4 CPU (`nproc` = 4), «Intel(R) Xeon(R) Processor», Linux x86_64, Python 3.13.18. Cada
cifra viene de una ejecución, con la orden que la produjo. Varían entre ejecuciones y no dicen
nada del equipo final.

| Medida | Valor | Orden |
|---|---|---|
| Batería completa | 3 min 46 s de reloj; todas pasan, salvo la configuración clang + ASan/UBSan del firmware, que se anuncia `NOT RUN` | `time make test` |
| Demostración de extremo a extremo | 73 a 82 s (tres ejecuciones; `total_duration_s` del informe); 18 pasos superados, 0 fallidos, 0 omitidos | `time make demo` |
| Lazo con carga sintética, `ingress_to_frame_emit` | p50 5,4 ms; p95 9,0 ms; p99 9,3 ms; máx. 10,1 ms (554 muestras) | `make bench` |
| Lazo con carga sintética, `sim_step` | p50 1,06 ms; p95 1,10 ms; máx. 2,3 ms (1119 muestras) | `make bench` |
| Lazo con carga sintética, ticks | 1202 de 1200 esperados, 0 perdidos, 0 *overruns*. Una degradación de calidad: el estado final fue `degraded` | `make bench` |
| Sesión en vivo, `ingress_to_frame_emit` p95 (ventana de 1 s) | entre 4,2 y 10,1 ms según la ventana y la ejecución. Las ventanas tienen pocas muestras (8 a 42) y una superó los 10 ms | `make demo` (último `latency_report` del runtime y telemetría guardada en la nube) |
| Arranque del runtime → caso `synced` en la sombra | 1,1 s | `make demo` |
| Boleto emitido → `accepted` en la sombra | 0,5 a 1,0 s | `make demo` |
| Reproducción de la sesión en vivo | 1265 `state_hash` comparados, 0 divergencias | `make demo` (paso 12) |
| Volumen retirado / distancia medida en la sesión de referencia | 248,86 mm³ / 18,03 mm; mismos valores en vivo y sin cabeza | `make demo` |
| Parada con el embrague pisado en mitad del segundo corte | 0 tetraedros retirados y 0 cambios de estado durante la parada. El mismo guion sin la parada retira 9 tetraedros más en esa ventana (446,05 mm³ en total) | `make demo` (pasos 11 y 17) |
| Clon limpio (ficheros de `git ls-files -co --exclude-standard` copiados a un directorio temporal) | `make setup` en 2,7 s (con las cachés de `uv` y `pnpm` y el navegador de Playwright ya presentes en el contenedor); `make contracts firmware pipeline control-plane simulator deploy e2e-unit` pasa en 3 min 4 s; `run_demo.py --skip-build` con el binario ya compilado: 17 pasos superados y 1 omitido (el 3, la compilación). La compilación del borde no se repitió en el clon por falta de disco | las órdenes citadas, en el clon |

**Objetivos de diseño provisionales** (no son medidas): `ingress_to_frame_emit` p95 ≤ 10 ms en el
runtime (RNF-02) y p95 ≤ 80 ms de extremo a extremo, de la mano al fotón (RNF-03, no verificable
en v0.1). Están en [docs/02-requisitos-no-funcionales.md](docs/02-requisitos-no-funcionales.md). Que el primero se cumpla en `make bench` no demuestra nada sobre una mesa real (y en la sesión
en vivo una ventana de 1 s lo superó): no hay sensor ni pantalla, y la latencia de extremo a extremo con hardware no se ha medido.

## Integración: defectos encontrados

Defectos que aparecieron al ejecutar y revisar `make demo`:

| Defecto | Estado |
|---|---|
| El runtime no tenía configuración HTTP para su agente, así que nunca sincronizaba casos ni subía registros | Corregido: `[agent.http]` en `starkpel-runtime`, con pruebas |
| El resumen del plan leía `sim.removed_volume` y el runtime escribe `rehearsal.removed_volume` | Corregido en `control-plane` (acepta ambos), con prueba |
| El runtime no emitía el evento `session_ended`, el ancla con la que la nube verifica el registro subido, y las sesiones quedaban en `awaiting_anchor` | Corregido en `starkpel-runtime`, con prueba |
| El cliente de alta del agente no es compatible con `POST /device/enroll` (campos de petición y de respuesta) y no está en la CLI | Pendiente; la demostración hace el alta por HTTP |
| El agente no canjea la aserción por el token de dispositivo | Pendiente (límite declarado del agente); la demostración acuña el token |
| La demostración no podía detectar una parada que no congelase la simulación (el guion soltaba el embrague a la vez que pulsaba la parada y solo se miraban los `state_hash` escritos durante ella, que no existen) y no validaba el esquema de cada registro | Corregido en `tools/e2e` (pasos 11 y 17), con pruebas y prueba de mutación |

## Límites y supuestos

- **No es un dispositivo médico.** Ninguna cifra, umbral ni plantilla está validada
  clínicamente. Los umbrales del fantoma son de demostración.
- **Sin hardware.** No hay sensor de manos real ni pantalla de campo de luz (el crate de campo de
  luz no dibuja) ni *port* del pedal a una placa. La latencia de extremo a extremo con hardware
  queda sin medir.
- **Sin imagen real.** La segmentación no está implementada, así que solo existe el fantoma
  sintético.
- **Sin despliegue ejecutado.** Los artefactos de `deploy/` no se han ejecutado en contenedores ni
  en un clúster. La demostración usa SQLite, almacenamiento local, un *broker* anónimo sin TLS y
  HTTP sin TLS en *loopback*.
- **Identidad en la mesa.** El operador se elige entre los usuarios del boleto, sin prueba de
  identidad en la mesa (límite declarado en `docs/`).
- Los casos de uso que no se ejercitan de extremo a extremo y lo que falta en cada uno están en
  [docs/11-trazabilidad.md](docs/11-trazabilidad.md). Los supuestos de diseño están en
  [docs/12-supuestos-y-limites.md](docs/12-supuestos-y-limites.md).

## Documentación

- [docs/00-contexto-y-alcance.md](docs/00-contexto-y-alcance.md): qué problema aborda y qué
  queda fuera.
- [docs/01-casos-de-uso.md](docs/01-casos-de-uso.md): catálogo de casos de uso con su estado.
- [docs/02-requisitos-no-funcionales.md](docs/02-requisitos-no-funcionales.md) y
  [docs/03-consideraciones-clinicas.md](docs/03-consideraciones-clinicas.md).
- [docs/05-arquitectura.md](docs/05-arquitectura.md) a
  [docs/10-seguridad-y-privacidad.md](docs/10-seguridad-y-privacidad.md): arquitectura, dominio,
  borde, dispositivo y flota, nube, seguridad.
- [docs/11-trazabilidad.md](docs/11-trazabilidad.md): casos de uso → pruebas y estado.
- `README.md` de cada componente: cómo construirlo y probarlo, sus decisiones y sus límites.

## Licencia

`LICENSE`: todos los derechos reservados; esta carpeta no está cubierta por la GPL-3.0 del resto
del repositorio.
