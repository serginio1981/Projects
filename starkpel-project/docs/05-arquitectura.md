# 05 · Arquitectura

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

Este documento da la vista de conjunto de STARKPEL: qué partes tiene, dónde corre cada una, qué
hace cada carpeta del repositorio, qué datos circulan entre ellas y cómo colaboran en los casos
de uso principales. El detalle de cada parte está en los documentos 06 a 10 y en `docs/adr/`.

## Cómo leer este documento

- **Estado de todo lo descrito: «Planificado».** Es el diseño que guía la construcción; no
  afirma que algo esté implementado ni probado. Lo que cada componente hace de verdad lo dice su
  README.
- **Fuente de verdad de formatos y protocolos:** `contracts/`. Los nombres de campos, tópicos,
  órdenes y estados que aparecen aquí son los de los contratos; si hay discrepancia, gana
  `contracts/`.
- **Los diagramas siguen el modelo C4** (contexto, contenedores, componentes) dibujado con
  diagramas de flujo de Mermaid: rectángulos para personas y sistemas, subgrafos para fronteras.
- Las cifras son **objetivos de diseño provisionales**; ninguna es una medida.
- «Brief» designa las decisiones vinculantes del proyecto. Las decisiones propias de este
  documento se rotulan «decisión de arquitectura» y, cuando resuelven un punto que los documentos
  01 y 02 dejaron abierto, se dice.

## 1. Principios y dónde se justifican

| Principio (brief 5.1) | Consecuencia estructural | Decisión registrada |
|---|---|---|
| Tiempo real en el borde | Todo el lazo manos → gestos → simulación → cuadro corre en la mesa; la nube solo administra | [ADR-001](adr/ADR-001-tiempo-real-en-el-borde.md), [ADR-011](adr/ADR-011-un-proceso-lazo-sin-esperas.md) |
| Independencia del hardware | Sensor, pantalla, periférico, almacén de claves e instalador entran por interfaces propias, con adaptadores simulados | [ADR-009](adr/ADR-009-adaptadores-de-hardware.md) |
| Latencia medida, no supuesta | Sondas por etapa y supervisor que degrada | [07](07-borde-tiempo-real.md), secciones 3 a 5 |
| Simulación enchufable | Interfaz `TissueModel`; XPBD es una implementación | [ADR-008](adr/ADR-008-xpbd-con-eliminacion-de-elementos.md) |
| Determinismo y reproducibilidad | Paso fijo, entradas registradas, cadena de *hashes* | [ADR-010](adr/ADR-010-registro-de-sesion-con-cadena-de-hashes.md) |
| Privacidad por diseño | La desidentificación ocurre en el hospital; la nube no recibe imágenes | [ADR-007](adr/ADR-007-desidentificacion-en-el-hospital.md) |
| Monolito modular | Un solo código de dominio en la nube, con dos procesos (API y puente MQTT) | [ADR-003](adr/ADR-003-monolito-modular.md) |
| Contratos independientes del lenguaje | `contracts/` con JSON Schema, especificaciones y vectores compartidos | [ADR-005](adr/ADR-005-contratos-en-json-schema.md) |

Las demás decisiones (lenguaje del borde, MQTT 3.1.1, firma separada) están en
[ADR-002](adr/ADR-002-rust-para-el-borde.md), [ADR-004](adr/ADR-004-mqtt-3-1-1.md) y
[ADR-006](adr/ADR-006-firma-ed25519-separada.md).

## 2. Nivel 1: contexto

```mermaid
flowchart TB
  su["Cirujano<br/>aprueba modelos, opera la mesa"]
  prep["Especialista en imagen y<br/>preparador de casos"]
  adm["Administrador del tenant"]
  padm["Administrador de la plataforma"]
  tec["Técnico de campo"]

  subgraph SK["STARKPEL"]
    core["Plataforma de ensayo:<br/>preparación de casos, mesa, nube"]
  end

  idp["Proveedor de identidad OIDC<br/>del hospital (externo)"]
  hw["Hardware supuesto (externo):<br/>pantalla de campo de luz,<br/>sensor de manos"]
  kms["Servicio de custodia de claves<br/>(externo, opcional)"]
  pacs["Archivo de imagen del hospital<br/>(externo; solo lo lee el pipeline)"]

  su --> core
  prep --> core
  adm --> core
  padm --> core
  tec --> core
  core --> idp
  core -.-> hw
  core -.-> kms
  pacs -.-> core
```

- Las líneas de puntos son integraciones **no implementadas en v0.1**: el hardware entra por
  adaptadores simulados, el servicio de custodia de claves se sustituye por un proveedor local
  de desarrollo y el pipeline solo procesa archivos DICOM generados por sus propias pruebas.
- El proveedor de identidad autentica a las personas. En las pruebas lo sustituyen claves
  generadas al ejecutarlas.
- Ningún sistema externo recibe datos de pacientes desde STARKPEL.

## 3. Nivel 2: contenedores

```mermaid
flowchart LR
  subgraph H["Hospital (frontera de privacidad)"]
    pipe["Pipeline de preparación<br/>CLI Python<br/>cloud/pipeline"]
    subgraph M["Mesa (equipo de borde)"]
      edge["starkpel-edge<br/>proceso Rust: runtime + agente IoT"]
      node["Nodo periférico<br/>firmware C99"]
      sim["Simulador y consola<br/>TypeScript en navegador"]
      disk[("Almacenamiento local:<br/>casos, boletos, sesiones,<br/>cola, clave del dispositivo")]
    end
  end
  subgraph N["Nube (una instalación por región)"]
    api["API del plano de control<br/>FastAPI"]
    bridge["Puente MQTT<br/>mismo código de dominio"]
    broker["Broker MQTT 3.1.1<br/>producto por elegir"]
    db[("PostgreSQL<br/>SQLite en pruebas")]
    obj[("Almacén de objetos<br/>local o compatible con S3")]
    keys["Proveedor de claves<br/>abstracción"]
  end
  idp["Proveedor de identidad"]

  pipe -- "HTTPS: paquete firmado" --> api
  node -- "serie: COBS + CRC-16" --> edge
  edge -- "WebSocket local /ws/v1" --> sim
  edge --- disk
  edge -- "MQTT sobre TLS mutuo" --> broker
  edge -- "HTTPS: alta, paquetes, sesiones" --> api
  bridge -- "MQTT" --> broker
  api --- db
  bridge --- db
  api --- obj
  api --- keys
  api -. "valida tokens" .-> idp
```

| Contenedor | Tecnología | Responsabilidad | Estado que guarda |
|---|---|---|---|
| Pipeline de preparación | Python 3.13, CLI | Desidentificar, generar el fantoma, empaquetar, firmar, verificar. **Corre dentro del hospital** | Claves privadas de firma de paquetes (custodia del hospital, fuera del repositorio) |
| `starkpel-edge` | Rust, un proceso | Lazo de tiempo real, supervisor, grabación y reproducción, servidor HTTP y WebSocket local, y agente IoT | Ninguno propio fuera del almacenamiento local |
| Nodo periférico | C99, microcontrolador | Embrague, auxiliar, parada con falla segura, LED, latido | Ninguno persistente |
| Simulador y consola | TypeScript, Vite, Three.js | En v0.1 sustituye a la pantalla y al sensor; es la consola del facilitador | Ninguno (preferencias de interfaz) |
| Almacenamiento local de la mesa | Sistema de archivos | Almacén de casos direccionado por contenido, boletos y última sombra aplicada, registros de sesión, cola de almacenar-y-reenviar, memoria de comandos, clave y certificado del dispositivo | Todo lo que permite operar sin conexión |
| API del plano de control | Python 3.13, FastAPI, SQLAlchemy 2 | Casos y su máquina de estados, paquetes, claves públicas, dispositivos, sombra, comandos, boletos, sesiones, telemetría y alertas, auditoría, eliminación | Sin estado propio; todo en base de datos y almacén |
| Puente MQTT | El mismo paquete Python, otro proceso | Ingerir lo que publican las mesas y publicar sombra deseada y comandos desde una tabla de salida | Sin estado propio |
| *Broker* MQTT | Producto de terceros, **no elegido** | Transporte, mensajes retenidos, *Last Will*, ACL por identidad de certificado | Mensajes retenidos |
| Base de datos | PostgreSQL en producción; SQLite en pruebas | Datos de dominio, auditoría encadenada, tabla de salida, series de telemetría | — |
| Almacén de objetos | Sistema de archivos local o compatible con S3 | Paquetes de caso, registros de sesión originales, archivos de diagnóstico | — |
| Proveedor de claves | Interfaz del plano de control | Firmar con la CA de dispositivos del *tenant* y con la clave de boletos | Claves privadas (archivo local en desarrollo; servicio de custodia como punto de extensión) |

Decisiones de arquitectura sobre los contenedores:

1. **Un solo proceso en la mesa.** El runtime y el agente comparten proceso y se comunican por
   interfaces de Rust y colas; el agente nunca corre en el hilo del lazo
   ([07, sección 1](07-borde-tiempo-real.md#1-proceso-e-hilos)).
2. **Dos procesos en la nube, un solo código.** La API y el puente son dos formas de arrancar
   el mismo paquete. En v0.1 no hay un tercer proceso de trabajos diferidos: la verificación de
   un registro de sesión ocurre al recibirlo y la evaluación de alertas al ingerir telemetría y
   en un temporizador del puente. Separar un proceso de trabajos es una opción posterior
   ([09, sección 1](09-nube.md)).
3. **El simulador no es un contenedor de producción.** En el producto real su lugar lo ocupan el
   controlador de la pantalla y el adaptador del sensor (no implementados). La consola del
   facilitador sí es parte del producto y en v0.1 vive en `simulator/`.

## 4. Nivel 3: componentes del runtime de borde

```mermaid
flowchart TB
  subgraph EDGE["Proceso starkpel-edge"]
    subgraph RT["starkpel-runtime"]
      loop["rt-loop<br/>tick de 120 Hz"]
      sup["Supervisor de seguridad"]
      rec["recorder<br/>registro de sesión"]
      ws["out-ws<br/>HTTP y WebSocket"]
      tel["telemetry<br/>sondas y percentiles"]
      ada["Adaptadores:<br/>manos, periférico, salida"]
    end
    ges["starkpel-gesture<br/>filtros, rasgos, reconocedores,<br/>máquina de interacción"]
    simc["starkpel-sim<br/>TissueModel, XPBD,<br/>resección e incisión"]
    sce["starkpel-scene<br/>paquete: carga y verificación,<br/>4D, plano de corte, medidas"]
    lf["starkpel-lightfield<br/>cámaras multivista y mosaico"]
    hid["starkpel-hid<br/>COBS, CRC, tramas, enlace"]
    agt["starkpel-agent<br/>MQTT, sombra, comandos, cola,<br/>casos, boletos, OTA, subida"]
    cor["starkpel-core<br/>tipos, tiempo, ids, cripto,<br/>modelos de los contratos"]
  end

  ada --> loop
  loop --> sup
  loop --> ges
  loop --> simc
  loop --> sce
  loop --> rec
  loop --> ws
  loop --> tel
  hid --> ada
  ws --> lf
  agt --> sce
  agt -. "permiso de sesión, calidad" .-> loop
  tel -. "métricas y latencia" .-> agt
  rec -. "sesiones cerradas" .-> agt
  ges --> cor
  simc --> cor
  sce --> cor
  hid --> cor
  agt --> cor
```

| Componente | Qué decide | Qué no hace |
|---|---|---|
| `rt-loop` | Orden fijo del tick: entradas, registro, supervisor, gestos, un paso de simulación, posproceso, sondas | Entrada o salida, reserva de memoria, lectura del reloj para decidir |
| Supervisor | Estado (`idle` … `fault`) como función de las condiciones activas; armado; riesgos pendientes | Decisiones a partir del reloj: las recibe como registros |
| `recorder` | Único escritor del registro; asigna `seq` y `prev` | Interpretar los registros |
| `out-ws` | Sirve `/healthz`, el manifiesto y los blobs del caso, y `/ws/v1`; valida mensajes entrantes | Frenar al lazo por un cliente lento |
| `starkpel-agent` | Cuándo hay permiso de sesión; qué casos y boletos tiene la mesa; qué se reenvía | Actuar sobre la sesión: ningún comando remoto mueve el modelo |
| `starkpel-scene` | Si un paquete se puede cargar (nueve pasos de verificación del contrato) | Descargar: recibe archivos ya en disco |

La integración entre agente y runtime usa cuatro interfaces que define el agente e implementa el
runtime: aplicar ajustes de la sombra, entregar métricas y resúmenes de latencia, ejecutar los
comandos que tocan al runtime (`run_self_test`, `collect_diagnostics`) y listar los registros de
sesión pendientes de subir. Los nombres exactos son los del código del crate.

Hilos, colas, presupuesto y supervisor: [07-borde-tiempo-real.md](07-borde-tiempo-real.md).

## 5. Nivel 3: componentes del plano de control

```mermaid
flowchart TB
  subgraph CP["cloud/control-plane (un paquete Python)"]
    subgraph TR["Capa transversal"]
      sec["Seguridad:<br/>JWT, roles, matriz de permisos"]
      ten["Aislamiento por tenant:<br/>repositorios ligados al tenant"]
      aud["Auditoría:<br/>solo-anexar, cadena de hashes"]
      sto["Almacenamiento abstracto"]
      kp["Proveedor de claves"]
      out["Tabla de salida"]
    end
    cas["Casos:<br/>máquina de estados, aprobaciones"]
    bun["Paquetes:<br/>subida, verificación, descarga"]
    key["Claves públicas de firma"]
    dev["Dispositivos:<br/>alta con CSR, sombra, comandos"]
    tic["Boletos de ensayo"]
    ses["Sesiones:<br/>verificación, índice, resumen del plan"]
    tlm["Telemetría y alertas"]
    ret["Retención y eliminación"]
    httpapi["Rutas HTTP /api/v1"]
    brg["Puente MQTT"]
  end

  httpapi --> cas
  httpapi --> bun
  httpapi --> key
  httpapi --> dev
  httpapi --> tic
  httpapi --> ses
  httpapi --> tlm
  httpapi --> ret
  brg --> dev
  brg --> tlm
  brg --> ses
  brg --> out
  cas --> bun
  dev --> cas
  tic --> cas
  tic --> dev
  tic --> kp
  dev --> kp
  bun --> key
  bun --> sto
  ses --> sto
  ret --> sto
```

Reglas de dependencia (decisión de arquitectura, adoptada del análisis de nube):

- Las rutas HTTP son delgadas: validan, autorizan con la matriz única y llaman al servicio del
  módulo. Un módulo llama a otro solo por su servicio, nunca por sus tablas.
- El puente no contiene reglas de dominio propias: valida el sobre y el tópico y llama a los
  mismos servicios que la API.
- Todo acceso a datos pasa por un repositorio ligado al `tenant_id` del solicitante. Toda
  escritura de dominio escribe su fila de auditoría **en la misma transacción**.
- Un cambio que deba llegar a una mesa (sombra deseada, comando) se escribe en la tabla de salida
  en la misma transacción; el puente lo publica después.

Módulos, API, almacenamiento y despliegue: [09-nube.md](09-nube.md).

## 6. Responsabilidades de cada carpeta

| Carpeta | Responsabilidad | Depende de | No debe |
|---|---|---|---|
| `docs/` | Diseño: casos de uso, requisitos, arquitectura, ADR, trazabilidad | — | Redefinir formatos: los referencia |
| `contracts/` | Esquemas JSON, especificaciones, ejemplos y vectores; `openapi.json` exportado por el plano de control | — | Depender de ningún componente |
| `edge/crates/starkpel-core` | Tipos, matemática, tiempo, identificadores, primitivas criptográficas (SHA-256, Ed25519, base64url), modelos `serde` de los contratos, cadena del registro de sesión | `contracts/` | Hacer entrada o salida |
| `edge/crates/starkpel-gesture` | Compuerta, filtro 1€, rasgos de la mano, reconocedores, máquina de interacción | `starkpel-core` | Conocer la simulación concreta: consulta la geometría por una interfaz |
| `edge/crates/starkpel-sim` | `TissueModel`; XPBD; agarre; resección e incisión por eliminación de elementos; superficie; `state_hash` | `starkpel-core` | Leer el reloj, usar hilos o aleatoriedad |
| `edge/crates/starkpel-scene` | Carga y verificación del paquete; almacén de casos; reproducción 4D; plano de corte; medidas; anotaciones | `starkpel-core` | Descargar de la red |
| `edge/crates/starkpel-lightfield` | Cámaras de eje desplazado y mosaico; descripción `view-set-description` | — | Dibujar ni contener datos de un fabricante |
| `edge/crates/starkpel-hid` | Enlace con el nodo: COBS, CRC, tramas, vigencia de 100 ms, contadores; transporte simulado | `starkpel-core` | Decidir sobre la sesión: entrega niveles |
| `edge/crates/starkpel-agent` | MQTT, sombra, telemetría, eventos, comandos, almacenar-y-reenviar, sincronización de casos, boletos, OTA, alta, subida de sesiones | `starkpel-core`, `starkpel-scene` | Entrar en el lazo de tiempo real |
| `edge/crates/starkpel-runtime` | Motor determinista, supervisor, adaptadores, grabador y reproductor, sondas, servidor WebSocket; binario `starkpel-edge` | Todos los anteriores | Llamar a SDK de fabricantes |
| `firmware/pedal-node/` | Firmware C99 del nodo, capa de abstracción de hardware, pruebas en *host* | `contracts/` (vectores) | Tomar decisiones de seguridad a partir de `host_state` |
| `cloud/control-plane/` | Plano de control: API y puente MQTT | `contracts/` | Recibir imágenes médicas ni claves privadas de firma de paquetes |
| `cloud/pipeline/` | CLI de preparación de casos (`keys`, `deidentify`, `phantom`, `segment` sin implementar, `bundle`, `verify`) | `contracts/` | Subir nada sin desidentificar; registrar valores identificadores |
| `simulator/` | Visor web, manos virtuales, consola del facilitador, vista previa del mosaico | `contracts/`; el runtime por WebSocket | Verificar firmas (lo hace el runtime) ni decidir estados |
| `deploy/compose/`, `deploy/k8s/` | Despliegue de referencia del lado de la nube; **no ejecutado en el entorno de construcción** | `cloud/control-plane/` | Contener secretos |
| `tools/e2e/` | Demostración de extremo a extremo de la rebanada MVP con aserciones | Todos | Declarar aprobado un paso que no pudo ejecutar |

## 7. Flujos de datos

| # | Dato | De → a | Transporte | Contrato | Cuándo |
|---|---|---|---|---|---|
| 1 | Paquete de caso firmado | Pipeline → API | HTTPS | `contracts/specs/case-bundle.md` | Al registrar un caso (UC-04) |
| 2 | Sombra deseada (ajustes, casos, boletos, revocaciones, retiradas) | Puente → mesa | MQTT retenido | `contracts/specs/mqtt-topics.md` | En cada cambio |
| 3 | Paquete de caso | API → agente | HTTPS | `case-bundle.md` | Tras recibir la sombra (UC-24) |
| 4 | Sombra reportada, presencia | Agente → puente | MQTT retenido | `mqtt-topics.md` | Al conectar y en cada cambio |
| 5 | Métricas, latencia, eventos | Agente → puente | MQTT; cola local sin conexión | `mqtt-topics.md` | Periódico; eventos al ocurrir |
| 6 | Comando y respuesta | Puente ↔ agente | MQTT no retenido | `mqtt-topics.md` | A petición (UC-27) |
| 7 | Registro de sesión | Agente → API | HTTPS | `contracts/specs/session-log.md` | Al cerrar la sesión o al reconectar |
| 8 | Tramas del periférico | Nodo ↔ `starkpel-hid` | Serie | `contracts/specs/pedal-protocol.md` | 50 Hz y ante cambios |
| 9 | Cuadros de manos | Adaptador → lazo | Interfaz en proceso; WebSocket si es simulado | `contracts/specs/coordinate-frames.md` | A la tasa del sensor |
| 10 | Estado de escena, eventos, tramas `SPK1` | Runtime → visor | WebSocket local | `contracts/specs/ws-protocol.md` | A la tasa de cuadros |
| 11 | Órdenes | Consola → runtime | WebSocket local | `ws-protocol.md` | A petición |
| 12 | Permiso de sesión, calidad | Agente → runtime | En proceso | — | Continuo |

Datos que **no** circulan: ninguna imagen médica sale del hospital; ninguna clave privada cruza
una frontera; la nube no envía nada al lazo de tiempo real; el registro de sesión no viaja por
MQTT.

## 8. Secuencias de los casos de uso clave

### 8.1 Publicar un caso a una mesa (UC-07, UC-24)

```mermaid
sequenceDiagram
    autonumber
    actor CE as Preparador de casos
    participant API as API del plano de control
    participant DB as Base de datos
    participant BR as Puente MQTT
    participant MQ as Broker
    participant AG as Agente de la mesa
    participant ST as Almacén de casos de la mesa
    CE->>API: asignar el caso a la mesa
    API->>API: caso aprobado, paquete vigente igual al aprobado, mesa no revocada
    API->>DB: una transacción: desired.cases, desired.version + 1, caso a published, tabla de salida, auditoría
    API-->>CE: aceptado, pendiente de sincronizar
    BR->>DB: leer la tabla de salida
    BR->>MQ: PUBLISH state/desired retenido, QoS 1
    MQ->>AG: state/desired
    AG->>AG: validar sobre y esquema, versión mayor que la aplicada, guardar en disco
    AG->>MQ: PUBLISH state/reported con desired_version_applied y el caso en pending
    AG->>API: HTTPS con token de dispositivo: manifest.json, manifest.sig y blobs
    AG->>ST: verificar en el orden del contrato y solo entonces incorporar
    AG->>MQ: PUBLISH state/reported con el caso en synced
    MQ->>BR: state/reported
    BR->>DB: guardar reported
    CE->>API: consultar la sombra de la mesa
    API-->>CE: caso en synced
```

Si la verificación falla, el paquete no entra en el almacén, el caso se informa `failed` con su
código y la mesa emite la alarma `case_verification_failed`. Publicar no autoriza a ensayar:
hace falta un boleto (UC-08), que llega por el mismo camino dentro de `desired.tickets`.

### 8.2 Iniciar una sesión con boleto (UC-10)

```mermaid
sequenceDiagram
    autonumber
    actor FA as Facilitador en la consola
    participant RT as Runtime
    participant AG as Agente
    participant RE as Grabador
    participant MQ as Broker
    AG->>AG: buscar un boleto aceptado para el caso cargado, no revocado, caso no retirado, en ventana, reloj fiable
    AG->>RT: permiso de sesión con ticket_id, authorized_users y scope_note
    RT-->>FA: scene_state con session.state authorized y supervisor ready
    FA->>RT: command confirm_case_identity con case_id, case_version y manifest_sha256
    RT-->>FA: command_result applied
    FA->>RT: command set_operator con un user_id del boleto
    RT-->>FA: command_result applied y evento operator_changed
    FA->>RT: command start_session
    RT->>AG: reevaluar el permiso en este instante
    AG-->>RT: permiso vigente
    RT->>RE: session_start y primer input_peripheral
    RT-->>FA: evento session started, session.state active
    FA->>RT: command submit_plan con stage baseline
    RT->>RE: metric plan_baseline
    AG->>MQ: PUBLISH events session_started, o a la cola si no hay conexión
```

Todo ocurre en la mesa: no hay ninguna llamada a la nube. Sin permiso, `start_session` se rechaza
con `not_authorized` y se emite la alarma `session_denied`. El formulario de plan es omitible
(`plan.skipped`). Para revisar un modelo antes de aprobarlo (UC-05, UC-06) se usa un runtime en
configuración de desarrollo (`hello.session.ticket_required` = false) en un equipo que no es una
mesa dada de alta: carga el paquete desde un directorio local, verifica su firma con la clave
pública del *tenant*, lo rotula como desarrollo y no sube nada (decisión de arquitectura que
concreta el supuesto D6 de [01](01-casos-de-uso.md)). Una mesa dada de alta no debe arrancar en
esa configuración: el riesgo y sus controles están en
[10, amenaza T-26](10-seguridad-y-privacidad.md#2-modelo-de-amenazas).

### 8.3 Lazo de ensayo: retracción y resección (UC-13, UC-14, UC-15)

```mermaid
sequenceDiagram
    autonumber
    actor OP as Operador
    participant IN as Adaptadores de manos y periférico
    participant LP as Lazo de 120 Hz
    participant TM as Modelo de tejido
    participant RE as Grabador
    participant OUT as Salidas hacia el visor
    Note over OP,OUT: modo rehearsal, herramienta retract
    OP->>IN: pisa el embrague
    IN->>LP: niveles del periférico
    LP->>RE: input_peripheral
    OP->>IN: cierra la pinza sobre el tejido
    IN->>LP: cuadros de manos con t_capture_ns
    LP->>RE: input_hands
    LP->>LP: filtro, reconocedor pinch, inicio nuevo con interaction_enabled
    LP->>TM: iniciar agarre en el radio
    loop cada tick mientras dura el gesto
        LP->>TM: mover el objetivo con motion_scale y avanzar un paso
        LP->>OUT: instantánea, luego PARTICLE_POSITIONS y scene_state
    end
    OP->>IN: abre la pinza
    LP->>TM: soltar agarre, acción confirmada en la pila de undo
    OP->>IN: pulsación corta del pedal auxiliar
    LP->>RE: command set_tool resect con origen pedal, queda desarmada
    OP->>IN: pulsación larga del pedal auxiliar
    LP->>RE: command arm_tool con origen pedal y tool_arming
    OP->>IN: pinza, arrastre y suelta
    LP->>TM: resecar la región marcada al soltar
    TM-->>LP: tetraedros eliminados, volumen, superficie nueva
    LP->>LP: grosor residual y márgenes sobre la configuración de reposo
    LP->>OUT: SURFACE_TOPOLOGY con version + 1, posiciones y scene_state
    alt grosor residual nulo o marca hard_limit invadida
        LP->>RE: risk_event
        LP->>OUT: evento risk raised, pending_risks no vacía
        Note over LP,TM: no se elimina más tejido hasta acknowledge_risk
    end
    LP->>RE: state_hash cada 120 ticks
```

La herramienta destructiva solo elimina tejido si está armada, `interaction_enabled` es verdadero
y `pending_risks` está vacía. El detalle de gestos, umbrales y cálculo del grosor residual está
en [07, secciones 7 y 8](07-borde-tiempo-real.md#7-modelo-de-interacción-por-gestos).

### 8.4 Pérdida de seguimiento durante un agarre (UC-17)

```mermaid
sequenceDiagram
    autonumber
    participant IN as Adaptador de manos
    participant LP as Lazo y supervisor
    participant TM as Modelo de tejido
    participant RE as Grabador
    participant OUT as Salidas
    participant AG as Agente
    Note over IN,LP: agarre activo con el embrague pisado
    IN--xLP: dejan de llegar cuadros válidos de la mano que actúa
    LP->>LP: 12 ticks sin cuadro válido, condición tracking_lost
    LP->>TM: soltar todos los agarres
    LP->>LP: cancelar la acción no confirmada y desarmar la herramienta
    LP->>RE: gesture_event end con tracking_lost, supervisor a paused, tool_arming si estaba armada
    LP->>OUT: evento supervisor_transition y aviso tracking_lost
    LP-->>AG: si la pérdida se sostiene, alarma tracking_loss_sustained
    Note over LP,TM: en paused la simulación sigue y el tejido se relaja sin entradas
    IN->>LP: vuelven los cuadros válidos
    LP->>LP: 36 ticks válidos, condición despejada, supervisor a active
    Note over LP,OUT: ninguna acción se reanuda sola, hace falta un inicio de gesto nuevo
```

La parada (`stop_asserted`) y la pérdida del periférico (`peripheral_lost`) siguen el mismo
patrón con una diferencia: llevan a `stopped`, donde también se congelan la simulación y la
reproducción.

### 8.5 Subir la sesión al reconectar (UC-19, UC-25, UC-31)

```mermaid
sequenceDiagram
    autonumber
    participant RT as Runtime
    participant AG as Agente
    participant Q as Cola local persistente
    participant MQ as Broker
    participant BR as Puente MQTT
    participant API as API del plano de control
    participant OB as Almacén de objetos
    RT->>RT: end_session, session_end, sincronización a disco
    RT->>AG: sesión cerrada con record_count y last_record_sha256
    Note over AG,MQ: sin conexión
    AG->>Q: evento session_ended y referencia al registro, nunca se descartan
    AG->>AG: reintentos con retroceso exponencial, tope y fluctuación
    AG->>MQ: CONNECT con Last Will, SUBSCRIBE, presence online, state/reported
    AG->>MQ: vaciar la cola en orden de creación
    MQ->>BR: events session_ended
    BR->>API: guardar el ancla, record_count y last_record_sha256
    AG->>API: HTTPS con token de dispositivo, subir el registro
    API->>API: mesa del tenant y no revocada, cadena de hashes, numeración, esquema, comparación con el ancla
    API->>OB: guardar el archivo original sin modificarlo
    API->>API: indexar la sesión, derivar el resumen del plan, auditar
    API-->>AG: aceptado con su veredicto
    AG->>AG: marcar el registro como subido
    AG->>MQ: PUBLISH state/reported con pending_session_logs actualizado
```

Una cadena rota se rechaza y la mesa conserva su copia. Un registro íntegro pero incompleto
(apagado abrupto) se acepta marcado como tal. Si el archivo no coincide con el ancla, queda
marcado como discrepante y no se da por verificado.

## 9. Fronteras de confianza

| Frontera | Qué la cruza | Control principal |
|---|---|---|
| Hospital → nube | Paquetes firmados y registros de sesión | Desidentificación previa, firma Ed25519, constancia obligatoria |
| Mesa ↔ *broker* | Sombra, telemetría, comandos | TLS mutuo, ACL por dispositivo, comprobación del sobre contra el tópico |
| Mesa → API | Alta, descargas, subidas | Token de alta de un solo uso; después, token de dispositivo de vida corta obtenido con una prueba de posesión de la clave |
| Persona → API | Todas las operaciones de gestión | JWT del proveedor de identidad, matriz de permisos, aislamiento por *tenant* |
| Red local → runtime | WebSocket local | Escucha solo en la interfaz de bucle local; sin autenticación (límite declarado) |
| Nodo ↔ equipo de borde | Tramas serie | CRC y falla segura; sin autenticación (enlace cableado, supuesto) |
| *Tenant* ↔ *tenant* | Nada | `tenant_id` forzado en la capa de datos, en los tópicos y en las claves |

Modelo de amenazas y controles: [10-seguridad-y-privacidad.md](10-seguridad-y-privacidad.md).

## 10. Límites de esta arquitectura

- No hay hardware: pantalla, sensor, placa del nodo, puerto serie real y particiones de
  actualización son puntos de extensión no implementados.
- La segmentación de imagen real a malla no existe: el único camino completo es el del fantoma
  sintético.
- El *broker* de producción no está elegido ni verificado; las pruebas usan uno embebido.
- El despliegue de referencia no se ejecutó en el entorno de construcción.
- La lista completa está en [12-supuestos-y-limites.md](12-supuestos-y-limites.md).
