# 08 · IoT: dispositivo y flota

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

Cómo se identifica una mesa, cómo habla con la nube, qué guarda en disco para funcionar sin
conexión y qué ocurre cuando algo falla. Cubre el agente IoT (`edge/crates/starkpel-agent`), el
enlace con el nodo periférico (`edge/crates/starkpel-hid`, `firmware/pedal-node/`) y la
contraparte de la nube (puente MQTT y API de dispositivo).

## Cómo leer este documento

- **Estado: «Planificado».**
- **Los formatos no se repiten aquí.** Cada sección resume lo esencial y enlaza la
  especificación de `contracts/specs/`, que es la que manda. No se copian tablas de bytes ni
  esquemas.
- Marcas: **[P]** objetivo de diseño provisional, sin medir; **[S]** supuesto sobre hardware,
  *broker* o sistema operativo no verificado; «decisión de arquitectura» para lo que este
  documento fija por su cuenta.
- Las rutas HTTP son la propuesta de [09-nube.md](09-nube.md); las definitivas son las del
  OpenAPI que exporte el plano de control.

## 1. El agente y sus límites

```mermaid
flowchart LR
  subgraph EDGE["Proceso starkpel-edge"]
    rt["Runtime<br/>lazo de tiempo real"]
    subgraph AG["starkpel-agent"]
      conn["Conexión MQTT<br/>reconexión y Last Will"]
      shadow["Sombra<br/>aplicar desired, publicar reported"]
      cmd["Comandos<br/>memoria de cmd_id"]
      saf["Almacenar y reenviar"]
      sync["Sincronización de casos"]
      tick["Boletos y permiso de sesión"]
      up["Subida de sesiones y diagnósticos"]
      ota["OTA<br/>instalador como interfaz"]
      enr["Alta e identidad"]
    end
  end
  disk[("Disco local")]
  broker["Broker MQTT"]
  api["API del plano de control"]

  conn <--> broker
  shadow --> conn
  cmd --> conn
  saf --> conn
  sync --> api
  up --> api
  enr --> api
  ota --> api
  AG --- disk
  tick -. "permiso de sesión" .-> rt
  shadow -. "calidad, período" .-> rt
  rt -. "métricas, latencia, eventos, sesiones cerradas" .-> AG
```

Reglas que delimitan al agente:

1. **Nunca corre en el hilo del lazo.** Recibe datos del runtime por buzones y colas acotadas y
   le entrega decisiones ya calculadas ([07, sección 1](07-borde-tiempo-real.md#1-proceso-e-hilos)).
2. **Ningún mensaje de la nube actúa sobre la sesión.** No hay comando para mover el modelo,
   cambiar de herramienta, armar ni reanudar. La nube ajusta configuración, casos y boletos.
3. **La mesa funciona sin conexión.** Todo lo necesario para ensayar (casos verificados,
   boletos, listas de revocación y retirada, claves públicas, último estado deseado) está en
   disco. Sin red se puede iniciar, ejecutar y cerrar una sesión.
4. **Nada no verificado es visible para el runtime.** Un paquete entra en el almacén de casos
   solo después de verificarse entero.

## 2. Identidad y alta

### 2.1 Identidad

| Elemento | Decisión | Marca |
|---|---|---|
| Par de claves | Se genera en la mesa durante el alta; la privada no sale de ella | Brief |
| Algoritmo | ECDSA P-256 como referencia | [S]: que el *broker* y las bibliotecas TLS elegidas lo admitan; no verificado |
| Custodia de la clave privada | Interfaz de almacén de claves; en v0.1, archivo con permisos restringidos al usuario del servicio | Un elemento seguro de hardware es un punto de extensión no implementado |
| Certificado | X.509 de cliente firmado por la **CA de dispositivos del tenant** | Brief |
| Sujeto | `CN` = `device_id`, `O` = `tenant_id`; SAN de tipo URI `urn:starkpel:tenant:{tenant_id}:device:{device_id}` | Propuesta; el plano de control fija el sujeto, no la solicitud |
| Vigencia | Configurable; 180 días por defecto | [P]; sin validar |
| Renovación | No implementada en v0.1: se repite el alta | Límite (UC-29) |
| Identificador de cliente MQTT | Igual a `device_id` | Contrato |

### 2.2 Alta (UC-20)

```mermaid
sequenceDiagram
    autonumber
    actor TA as Administrador del tenant
    actor FT as Técnico de campo
    participant AG as Agente de la mesa
    participant API as API del plano de control
    participant KP as Proveedor de claves
    TA->>API: registrar la mesa y pedir token de alta
    API-->>TA: token de un solo uso, mostrado una vez, se guarda solo su hash
    TA-->>FT: entrega del token por un canal del hospital
    FT->>AG: iniciar el alta con el token
    AG->>AG: generar par de claves y solicitud de certificado
    AG->>API: token y solicitud, sobre TLS con servidor autenticado
    API->>API: token existente, sin usar y vigente, clave aceptable
    API->>KP: firmar el certificado con la CA de dispositivos del tenant
    API->>API: consumir el token y registrar el certificado, atómico y auditado
    API-->>AG: certificado, cadena de la CA, claves públicas vigentes con sus usos, datos de conexión
    AG->>AG: guardar identidad y almacén de confianza
    AG->>AG: conectar al broker con TLS mutuo, presencia y primera sombra reportada
```

- Una solicitud con clave débil o con datos que no corresponden **no consume el token**.
- Si la respuesta se pierde tras emitir el certificado, el administrador emite otro token y se
  repite el alta; el certificado huérfano queda revocado.
- **Almacén de confianza.** La respuesta trae las claves públicas vigentes con su uso (`bundle`
  y `ticket` del *tenant*; `ota` de la plataforma). En v0.1 el almacén solo cambia repitiendo el
  alta (UC-36). Propuesta posterior: un documento de confianza firmado por una clave raíz fuera
  de línea, distribuido como miembro nuevo del nivel superior de la sombra deseada, que el
  contrato ya admite como punto de extensión.

### 2.3 Autenticación de la mesa por HTTPS

**Decisión de arquitectura** (resuelve un punto abierto de UC-24 y UC-31). El contrato fija TLS
mutuo para MQTT, pero no cómo se autentica la mesa ante la API. Se adopta un **token de
dispositivo de vida corta** obtenido con una prueba de posesión de la clave del certificado:

1. El agente construye una aserción JWT firmada con su clave privada: emisor y sujeto
   `device_id`, `tenant_id`, audiencia del plano de control, emisión, vencimiento a 60 s [P] y
   un identificador único. La cabecera lleva la huella SHA-256 de su certificado.
2. `POST /api/v1/device/token` con la aserción. El plano de control localiza el certificado por
   su huella, comprueba que está activo y que la mesa no está revocada, verifica la firma con la
   clave pública del certificado, la audiencia, el vencimiento y que el identificador no se haya
   usado.
3. Devuelve un token de acceso con rol `device`, `tenant_id` y `device_id`, de 10 minutos [P].
4. El agente lo presenta como *bearer* en descargas y subidas, y pide otro cuando vence.

Por qué no TLS mutuo también en HTTPS: depende de cómo cada *ingress* o balanceador propague el
certificado de cliente, que no se puede verificar en el entorno de construcción; el token se
prueba con el cliente de pruebas de la API. La alternativa queda anotada en
[ADR-004](adr/ADR-004-mqtt-3-1-1.md) y en [10](10-seguridad-y-privacidad.md).

### 2.4 Revocación y baja (UC-29)

Revocar una mesa en la nube tiene efecto inmediato allí: su certificado deja de valer para pedir
tokens, sus boletos se revocan, sus mensajes MQTT se descartan y debe salir de las listas de
acceso del *broker* [S]. Una mesa sin conexión no se entera: conserva casos y boletos hasta que
vencen. Por eso la vigencia de los boletos debe ser corta (RNF-45; los valores por defecto están
por decidir, véase [12](12-supuestos-y-limites.md)). El borrado remoto de sus datos locales no
existe en v0.1.

## 3. MQTT

Especificación completa: [`contracts/specs/mqtt-topics.md`](../contracts/specs/mqtt-topics.md).

### 3.1 Transporte

MQTT 3.1.1 sobre TLS mutuo; QoS 1 en todo; *keep-alive* de 30 s [P]; carga máxima de 65 536
bytes [P]; *Last Will* retenido en `presence`. El diseño **no depende** de que el *broker*
conserve la sesión ni encole para clientes desconectados: la configuración llega por un mensaje
retenido y los comandos tienen vencimiento ([ADR-004](adr/ADR-004-mqtt-3-1-1.md)).

Secuencia en cada conexión: TLS mutuo; `CONNECT` con *Last Will*; `SUBSCRIBE` a `state/desired`
y `cmd/req/+`; tras el `SUBACK`, `presence` = `online`; `state/reported` completo; vaciado de la
cola local.

### 3.2 Árbol de tópicos

Prefijo `P` = `starkpel/v1/{tenant}/devices/{device}`.

| Tópico | Dirección | QoS | Retenido | Carga (`schema` del sobre) | Frecuencia |
|---|---|---|---|---|---|
| `P/presence` | Mesa → nube | 1 | Sí | `presence/1`: `online` u `offline` con motivo | Al conectar y al cerrar; el *broker* publica el *Last Will* si la conexión cae |
| `P/state/reported` | Mesa → nube | 1 | Sí | `shadow-reported/1`: estado completo | Al conectar y en cada cambio; como máximo una vez por segundo [P] |
| `P/state/desired` | Nube → mesa | 1 | Sí | `shadow-desired/1`: estado completo | En cada cambio del estado deseado |
| `P/telemetry/metrics` | Mesa → nube | 1 | No | `telemetry-metrics/1`: salud y contadores | Cada `telemetry.period_s` (10 s por defecto) |
| `P/telemetry/latency` | Mesa → nube | 1 | No | `telemetry-latency/1`: percentiles por etapa de una ventana | Cada `telemetry.period_s` |
| `P/events` | Mesa → nube | 1 | No | `device-event/1`: `session_started`, `session_ended`, `alarm` | Al ocurrir |
| `P/cmd/req/{cmd_id}` | Nube → mesa | 1 | **No** | `command-request/1` | A petición de un administrador |
| `P/cmd/res/{cmd_id}` | Mesa → nube | 1 | No | `command-response/1` | Una o dos por comando (`accepted` y la terminal) |

Los registros de sesión, los paquetes de caso, los diagnósticos y los artefactos de
actualización **no viajan por MQTT**: van por HTTPS.

### 3.3 Sobre y reglas del receptor

Toda carga lleva el sobre `schema`, `tenant_id`, `device_id`, `boot_id`, `seq`, `ts`, `data`. Un
receptor descarta y cuenta cualquier mensaje que no valide, cuyo `schema` no sea el del tópico o
cuyo `tenant_id` y `device_id` no coincidan con el tópico. La entrega es «al menos una vez»: cada
tipo tiene su clave de idempotencia (`version` en la sombra, `event_id` en eventos, `cmd_id` en
comandos) y el par (`boot_id`, `seq`) identifica el mensaje.

### 3.4 Control de acceso

| Identidad | Publica en | Se suscribe a |
|---|---|---|
| Mesa D del *tenant* T | `presence`, `state/reported`, `telemetry/#`, `events`, `cmd/res/+` bajo su propio prefijo | `state/desired` y `cmd/req/+` bajo su propio prefijo |
| Puente del plano de control | `state/desired` y `cmd/req/+` de cualquier mesa | Lo que publican las mesas |
| Cualquier otra | Nada | Nada |

La ACL es la primera barrera y depende del producto de *broker* [S]. La segunda es del puente:
comprueba que el sobre coincide con el tópico y con una mesa registrada y no revocada. Las
pruebas del proyecto ejercitan la segunda contra un *broker* embebido; la primera, en un *broker*
de producción, **no está verificada**.

## 4. Sombra del dispositivo

Dos documentos retenidos y **siempre completos**; no hay tópico de diferencias.

| Campo de `desired` | Qué provoca en la mesa |
|---|---|
| `version` | Se ignora todo `desired` con versión menor o igual que la aplicada |
| `sim.quality` | Se entrega al runtime; durante una sesión queda como registro `sim_config` con causa `shadow` |
| `telemetry.period_s` | Cambia el período de métricas y latencia |
| `cases[]` | Nueva lista deseada: descargar lo que falta, eliminar lo que sobra (sección 7) |
| `tickets[]` | Almacén completo de boletos: cada sobre se verifica sin conexión (sección 9) |
| `revoked_ticket_ids[]`, `withdrawn_cases[]` | Se guardan; bloquean sesiones nuevas |
| `software` | Informativo: la actualización la inicia `start_ota` |
| Miembros desconocidos | Se ignoran y se listan en `reported.desired_ignored_fields` |

Reglas de aplicación (detalle en la sección 6.2 de la especificación):

- Un `desired` que no valida no cambia nada: se informa en `reported.desired_error` y sigue en
  vigor el anterior.
- Uno válido se aplica **como un todo** y se guarda en disco antes de confirmarlo en
  `desired_version_applied`. «Aplicado» significa que las listas se tomaron, no que las descargas
  terminaron.
- Un caso que deja de estar deseado, o que se retira, **no interrumpe** una sesión en curso sobre
  él: se elimina al terminar.

`reported` informa lo que la mesa tiene de verdad: ajustes en vigor, estado de sincronización por
caso, resultado de cada boleto, software y estado de actualización, periférico, estado del
runtime y almacenamiento (incluidos los registros de sesión pendientes de subir).

## 5. Telemetría, eventos y alarmas

- **Métricas** (`telemetry/metrics`): carga del equipo, contadores del runtime (ticks,
  sobrepasos, cuadros), del seguimiento, del periférico, de la cola local y de la conexión.
- **Latencia** (`telemetry/latency`): percentiles por etapa sobre una ventana, con los objetivos
  de diseño vigentes. Los mide el runtime con su reloj monótono; **no incluyen el sensor ni la
  pantalla** ([07, sección 3](07-borde-tiempo-real.md#3-sondas-de-latencia-y-presupuesto)).
- **Eventos** (`events`): inicio y fin de sesión, y alarmas. El de fin de sesión lleva el
  **ancla** (`record_count`, `last_record_sha256`) con la que la nube comprueba el registro.

| Alarma (`code`) | Origen en la mesa | Tipo |
|---|---|---|
| `stop_asserted`, `peripheral_lost` | Supervisor | Con inicio y fin |
| `tracking_loss_sustained` | Supervisor: pérdida de seguimiento sostenida | Con inicio y fin |
| `latency_target_exceeded` | Política de presupuesto: acompaña a la condición `latency_budget_exceeded` ([07, sección 4](07-borde-tiempo-real.md#4-política-ante-el-exceso-de-presupuesto)) | Con inicio y fin |
| `sim_unstable` | Supervisor | Con inicio y fin |
| `storage_low` | Agente: espacio libre bajo el mínimo | Con inicio y fin |
| `queue_overflow` | Agente: se descartó telemetría | Con inicio y fin |
| `clock_unsynchronised` | Agente: reloj no fiable | Con inicio y fin |
| `case_verification_failed` | Sincronización de casos | Ocurrencia única |
| `ticket_rejected` | Verificación de un boleto | Ocurrencia única |
| `session_denied` | `start_session` sin permiso | Ocurrencia única |
| `ota_failed`, `self_test_failed` | Actualización; autoverificación | Ocurrencia única |
| `integrity_incident` | Supervisor: fallo del registro o del paquete cargado | Ocurrencia única |

Las alarmas de la mesa son hechos locales. Las **alertas** de la nube (latencia sostenida fuera
de presupuesto, mesa sin presencia, periférico desconectado) se derivan de ellas y de la
telemetría ([09, sección 6](09-nube.md)).

## 6. Comandos

| `name` | Qué hace | Restricción |
|---|---|---|
| `ping` | Responde de inmediato | — |
| `sync_cases` | Reevalúa la lista deseada; con `reverify`, vuelve a comprobar lo ya sincronizado | — |
| `run_self_test` | Comprueba periférico, almacenamiento, almacén de casos, reloj y runtime | No altera la sesión |
| `collect_diagnostics` | Construye un archivo de diagnóstico y lo sube por HTTPS | Nunca incluye registros de sesión ni datos de casos |
| `start_ota` | Inicia una actualización con un manifiesto firmado | Se rechaza con `session_active` si hay sesión |

Reglas (sección 9 de la especificación):

- Como máximo una respuesta `accepted` y exactamente una terminal.
- La mesa no ejecuta un comando en o después de `expires_at`; con el reloj no fiable lo rechaza.
- **Idempotencia por `cmd_id`:** la mesa recuerda en disco al menos los 256 últimos con su
  respuesta; una petición reentregada no se vuelve a ejecutar.
- Un comando nunca se retiene.
- Una mesa `offline` no recibe comandos: la nube los deja en cola hasta su vencimiento.

## 7. Sincronización de casos

1. La mesa compara `desired.cases` con su almacén.
2. Para cada caso que falta: obtiene un token de dispositivo y descarga `manifest.json`,
   `manifest.sig` y cada blob por HTTPS a un área temporal, con reanudación por rangos si la
   conexión se corta.
3. Verifica con `starkpel-scene` en el orden del contrato
   ([`case-bundle.md`, sección 6](../contracts/specs/case-bundle.md)): manifiesto bien formado,
   formato, clave conocida, firma, *hash* esperado, esquema, restricciones cruzadas, tamaño y
   SHA-256 de cada blob, contenido de los blobs.
4. Solo entonces mueve el paquete al almacén, de forma atómica, bajo su `manifest_sha256`.
5. Informa `synced`, o `failed` con el código del primer paso que falló y la alarma
   `case_verification_failed`.
6. Elimina los casos que ya no están deseados o que están retirados, salvo el que usa una sesión
   en curso.

Reintentos: con el siguiente cambio de `desired`, con `sync_cases` y con retroceso exponencial
ante fallos de descarga. Al cargar un caso para una sesión, el runtime **vuelve a verificarlo**.

## 8. Actualización de software (OTA)

Estados que informa `reported.software.ota_state`: `idle`, `downloading`, `verifying`, `staged`,
`applying`, `confirming`, `failed`, `rolled_back` (tabla de transiciones en la sección 10 de la
especificación).

- El manifiesto llega dentro de `start_ota` como sobre firmado con una clave de uso `ota`. Antes
  de aceptar se comprueban componente, plataforma, vencimiento, regla de no retroceso, versión
  mínima, que no haya sesión y que no haya otra actualización en curso
  ([`signed-documents.md`, sección 7](../contracts/specs/signed-documents.md)).
- Tras aceptar: descarga, comprobación de tamaño y SHA-256 de cada artefacto y entrega al
  **instalador**, que es una interfaz. `staged` espera a que no haya sesión activa.
- El comando termina `succeeded` cuando la versión nueva queda confirmada y `failed` si se
  aborta o se revierte.
- **Límite:** el instalador real (particiones A/B, gestor de arranque, confirmación tras el
  reinicio) **no está implementado**; v0.1 trae una implementación simulada. La distribución de
  artefactos desde la nube también queda como límite.

## 9. Boleto de ensayo y permiso de sesión

Especificación: [`signed-documents.md`, sección 6](../contracts/specs/signed-documents.md).

```mermaid
flowchart TB
  d["Llega desired.tickets"] --> v{"Clave conocida con uso ticket,<br/>firma, formato y esquema"}
  v -- "no" --> rej["rejected en reported.tickets<br/>alarma ticket_rejected"]
  v -- "sí" --> c{"tenant_id y device_id<br/>son los de esta mesa"}
  c -- "no" --> rej
  c -- "sí" --> acc["accepted: se guardan los bytes del sobre"]
  acc --> p{"Para el caso cargado:<br/>mismo case_id, case_version y manifest_sha256,<br/>no revocado, caso no retirado,<br/>dentro de la ventana, reloj fiable"}
  p -- "sí" --> ok["Permiso de sesión:<br/>ticket_id, authorized_users, scope_note"]
  p -- "no" --> no["Sin permiso:<br/>start_session se rechaza con not_authorized"]
```

- La aceptación ocurre al recibir la sombra; la validez en el tiempo, el caso y el usuario se
  evalúan después, de forma continua y, de manera obligatoria, al aplicar `start_session`.
- **Reloj.** Sin sincronización previa ni reloj con respaldo, o si la hora retrocede más de 5
  minutos [P] respecto de la mayor vista, el reloj no es fiable: ningún boleto autoriza y se
  emite `clock_unsynchronised`.
- Una sesión ya iniciada **no se interrumpe** si el boleto vence, se revoca o el caso se retira.
- La prueba de identidad de la persona ante la mesa (credencial, PIN, biometría) queda fuera: el
  facilitador elige al operador entre los usuarios del boleto.

## 10. Almacenar y reenviar

| Aspecto | Regla | Marca |
|---|---|---|
| Qué se encola | Telemetría, eventos y respuestas de comandos, siempre: hay un único camino de envío | Decisión de arquitectura, adoptada del análisis de borde |
| Qué no | `presence` y `state/reported` (solo vale el último; se republican al conectar) y los registros de sesión (HTTPS) | Contrato |
| Persistencia | Segmentos de solo-anexar en disco; una última línea truncada por un corte de energía se descarta al arrancar | Formato interno del agente |
| Orden | De creación; `ts` es siempre la hora de creación | Contrato |
| Entrega | Al menos una vez: un mensaje sale de la cola al recibir su confirmación | — |
| Cola llena | Se descarta **telemetría**, de la más antigua a la más nueva; se cuenta en `queue.dropped_total` y se emite `queue_overflow` | Contrato |
| Eventos y respuestas | **Nunca se descartan** | Contrato |
| Tamaño máximo | 64 MiB | [P] |
| Ritmo de vaciado | Limitado, para no competir con los mensajes nuevos tras una desconexión larga | [P] |
| Reconexión | Retroceso exponencial desde 1 s hasta un tope de 60 s, con fluctuación aleatoria | [P] |

El análisis de borde proponía descartar también eventos de severidad baja cuando la cola se
llena. **Gana el contrato:** los eventos no se descartan.

**Registros de sesión.** Cada sesión cerrada queda pendiente hasta que la nube confirma su
recepción. La subida es idempotente por `session_id`. Un registro no subido **no se borra para
hacer sitio**; si el espacio libre baja del mínimo configurado, la mesa emite `storage_low` y no
inicia sesiones nuevas (propuesta; el contrato no define un código de rechazo específico, ver
[12](12-supuestos-y-limites.md)). Tras la confirmación, la copia local se conserva 7 días [P].

## 11. Nodo periférico

Especificación: [`contracts/specs/pedal-protocol.md`](../contracts/specs/pedal-protocol.md).
Tramas binarias de tamaño fijo, codificadas con COBS, delimitadas por `0x00` y protegidas con
CRC-16/CCITT-FALSE.

| Trama | Sentido | Cuándo | Para qué |
|---|---|---|---|
| `STATUS` | Nodo → borde | Cada 20 ms, siempre | Nivel de embrague, auxiliar y parada; indicadores; es el latido del nodo |
| `EVENT` | Nodo → borde | En el milisegundo en que el antirrebote confirma un cambio | Reacción rápida; su pérdida la cubre el siguiente `STATUS` |
| `HELLO` | Nodo → borde | Al arrancar y ante `HELLO_REQ` | Versión de firmware, revisión de hardware, número de serie |
| `HOST_HEARTBEAT` | Borde → nodo | Al menos a 5 Hz | Latido del equipo de borde y estado para el LED |
| `HELLO_REQ` | Borde → nodo | Al abrir el enlace y cada segundo hasta recibir `HELLO` | Pedir la identidad |

Comportamiento que la arquitectura da por supuesto:

- **Falla segura en ambos extremos.** La parada es un contacto normalmente cerrado: línea
  abierta (botón pulsado o cable cortado) es parada. En el borde, más de 100 ms sin un `STATUS`
  válido es **periférico perdido**: embrague suelto y parada activa.
- **Antirrebote en el nodo:** 5 ms para embrague y auxiliar; la parada se activa en la primera
  muestra y se libera tras 50 ms estables.
- **Vigilancia mutua:** el nodo marca `host_timeout` tras 500 ms sin latido válido y lo muestra
  en el LED aunque la pantalla esté congelada.
- **El nodo no decide.** Informa niveles; la parada y el embrague los aplica el supervisor. La
  distinción entre pulsación corta y larga del auxiliar la hace el runtime contando ticks.
- **Límites:** no hay placa elegida; el firmware se prueba en *host* con una capa de hardware
  simulada. Los parámetros del puerto serie no los fija el contrato. El enlace no está
  autenticado [S: cable corto dentro del equipo].

## 12. Almacenamiento local

Disposición propuesta del directorio de datos; la definitiva es la del README del agente.

| Directorio | Contenido | Protección |
|---|---|---|
| `identity/` | Clave privada, certificado, cadena de la CA, almacén de confianza | Permisos restringidos; la clave no se copia ni se registra |
| `shadow/` | Último `desired` aplicado, boletos aceptados, listas de revocación y retirada, versión de `reported` | Escritura atómica |
| `cases/objects/<manifest_sha256>/` | Paquetes verificados | Solo lectura tras incorporarse |
| `cases/staging/` | Descargas en curso | Se vacía al arrancar |
| `sessions/` | Registros de sesión y su estado de subida | Solo-anexar; nunca se borran sin confirmación |
| `queue/` | Cola de almacenar-y-reenviar | Solo-anexar |
| `commands/` | Memoria de `cmd_id` y respuestas | — |
| `clock/` | Mayor hora vista | — |
| `ota/` | Artefactos verificados a la espera | — |

El cifrado del disco se da por supuesto en el equipo [S] y no lo implementa este proyecto.

## 13. Modos de falla y efectos

Los estados y causas son los del contrato. «Residual» es lo que el diseño no cubre.

| # | Falla | Detección | Reacción | Efecto y residual |
|---|---|---|---|---|
| F-01 | Pérdida de seguimiento de manos | Ticks sin cuadro válido | `paused` por `tracking_lost`: soltar agarres, cancelar, desarmar | Reanudar exige un gesto nuevo |
| F-02 | Seguimiento erróneo pero plausible | Compuerta de confianza y filtro de plausibilidad | Cuadro descartado y contado | Residual: un error plausible no se detecta; lo acotan el embrague, el armado y deshacer |
| F-03 | Cuadros de manos atrasados | Edad del cuadro al ingresar | Se tratan como inválidos; si persiste, F-01 | — |
| F-04 | Cable del nodo cortado, nodo sin alimentación o colgado | Más de 100 ms sin `STATUS` válido | `stopped` por `peripheral_lost`; alarma | Sin periférico no se actúa |
| F-05 | Parada pulsada | `EVENT` o `STATUS` | `stopped`: congelar, soltar, desarmar | Reanudar exige liberar la parada y un gesto nuevo |
| F-06 | Embrague atascado en «pisado» | No hay detección directa | Ninguna automática | Residual: gestos sin intención; mitigan la parada y el gesto de palma abierta |
| F-07 | Lazo de parada en cortocircuito | No detectable con un solo contacto | Ninguna automática | Residual: parada inoperante sin aviso. Propuesta: prueba funcional en `run_self_test` con intervención de una persona |
| F-08 | Reinicio del nodo | `HELLO`, evento de arranque, indicador de reinicio | Arranca con la parada activa: `stopped` | Como F-05 |
| F-09 | Ruido en el enlace serie | CRC, COBS, longitud; contadores | Trama rechazada; si faltan `STATUS`, F-04 | Una trama corrupta aceptada dura como mucho un período de `STATUS` |
| F-10 | *Broker* o red caídos | *Keep-alive*, error de E/S | Almacenar y reenviar; reconexión con retroceso; *Last Will* | El ensayo continúa |
| F-11 | API caída | Error de transporte o de estado | Reintentos; casos en `pending`; sesiones pendientes | Sin efecto en el ensayo |
| F-12 | Disco casi lleno | Umbral de espacio libre | `storage_low`; no se inician sesiones (propuesta) | No se ensaya sin espacio para registrar |
| F-13 | Error de escritura del registro o cola del grabador saturada | Error de E/S; ocupación | `fault` por `integrity_incident` | No se ensaya sin registro; el archivo queda íntegro e incompleto |
| F-14 | Salto del reloj de pared | Comparación con la mayor hora vista | Reloj no fiable: sin permiso de sesión; comandos rechazados | El lazo usa el reloj monótono: sin efecto en la sesión en curso |
| F-15 | Paquete corrupto o manipulado | Verificación al descargar | Caso `failed`; alarma | Nada no verificado llega al runtime |
| F-16 | Corrupción del almacén en reposo | Verificación al cargar; `sync_cases` con `reverify` | La sesión no empieza; redescarga | — |
| F-17 | Corte de energía durante una descarga o una actualización sin aplicar | Estado en disco al arrancar | Se retoma o se descarta el área temporal | La versión en uso no se tocó |
| F-18 | La versión nueva no arranca o no pasa su comprobación | Confirmación pendiente | Reversión; `rolled_back`; `ota_failed` | [S]: depende de un instalador real que no existe en v0.1 |
| F-19 | Sobrecarga de la simulación | Sondas y sobrepasos | Degradar calidad; `degraded`; alarma | La calidad efectiva se muestra y se informa |
| F-20 | Divergencia numérica | Valor no finito | `fault` por `sim_unstable` | Se sale con `reset` o cerrando la sesión |
| F-21 | El lazo se bloquea | Vigilancia de avance | LED de falla; el proceso termina para reiniciarse [S] | El nodo muestra la falla aunque la pantalla esté congelada |
| F-22 | El proceso muere o se corta la energía en sesión | Registro sin `session_end` al arrancar | El registro se acepta como íntegro e incompleto | Pérdida máxima: el intervalo de sincronización a disco |
| F-23 | Cliente WebSocket lento o caído | Cola de salida por cliente | Se descartan cuadros para ese cliente | El lazo no se frena |
| F-24 | Adaptador de pantalla real falla | — | **Sin condición en el contrato v1** | Límite declarado ([12](12-supuestos-y-limites.md)) |
| F-25 | Certificado de la mesa vencido o revocado | Rechazo en TLS o al pedir el token | Sin gestión remota; repetir el alta | El ensayo local sigue mientras haya boletos vigentes |
| F-26 | `desired` inválido o antiguo | Validación y versión | Se ignora; `desired_error` | Sigue en vigor el anterior |
| F-27 | Comando duplicado o tardío | Memoria de `cmd_id`; `expires_at` | Se repite la respuesta; `expired` | Ningún comando se ejecuta dos veces |
| F-28 | Boleto vencido, de otra mesa, de otro caso o de un caso retirado | Verificación local | Sin permiso; `ticket_rejected` o `session_denied` | Residual: una revocación emitida con la mesa sin conexión no se conoce hasta reconectar |
| F-29 | La maniobra atraviesa la pared | Grosor residual nulo | Evento de riesgo; bloqueo de más eliminación hasta `acknowledge_risk` | No se impide: el ensayo debe poder mostrar el error |
| F-30 | Mensaje MQTT con identidad falsificada | Sobre contra tópico y registro | Se descarta y se cuenta | Depende además de la ACL del *broker* [S] |

## 14. Límites

- Ningún *broker* de producción está elegido ni probado; las ACL por certificado son un supuesto.
- Instalador de actualizaciones, elemento seguro, puerto serie real y placa del nodo: interfaces
  con implementación simulada.
- Renovación de certificados, suspensión de mesas y borrado remoto: no existen en v0.1.
- Distribución de claves nuevas a mesas ya dadas de alta: repitiendo el alta.
- La lista completa está en [12-supuestos-y-limites.md](12-supuestos-y-limites.md).
