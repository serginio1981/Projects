# 06 · Modelo de dominio

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

Entidades, relaciones, máquinas de estado e invariantes de STARKPEL. Este documento es la
referencia de **reglas**; los formatos exactos (campos, tipos, patrones) son los de `contracts/`.

## Cómo leer este documento

- **Estado: «Planificado».** Describe el diseño que deben cumplir los componentes.
- Los nombres de campos y valores entre comillas invertidas que también existen en `contracts/`
  son los del contrato. Los nombres de tablas y de estados internos de la nube son la
  **propuesta** de este documento; los definitivos son los del código y sus migraciones, y
  deben conservar el significado y las invariantes de aquí.
- «Decisión de arquitectura» marca lo que este documento fija por su cuenta. Las decisiones de
  los documentos 00 a 04 se citan por su identificador (UC, RNF, RC, D).

## 1. Dos contextos y lo que comparten

El dominio se divide en dos contextos que solo se comunican por documentos de contrato:

| Contexto | Dónde vive | De qué responde | Lo que **no** sabe |
|---|---|---|---|
| **Gobierno** | Plano de control (nube) | Quién puede hacer qué: casos y su aprobación, mesas, boletos, auditoría, retención | Nada de lo que ocurre dentro de un tick; no ve imágenes |
| **Sesión** | Mesa (runtime y agente) | Qué pasó en un ensayo: estado del tejido, gestos, acciones, medidas, avisos, registro | Roles, aprobaciones ni otros *tenants*: solo verifica documentos firmados |

Lo que cruza de un contexto al otro:

| Documento | Sentido | Contrato |
|---|---|---|
| Paquete de caso (`manifest.json`, `manifest.sig`, blobs) | Hospital → nube → mesa | `contracts/specs/case-bundle.md` |
| Boleto de ensayo (sobre firmado) | Nube → mesa | `contracts/specs/signed-documents.md` |
| Sombra deseada y reportada | Nube ↔ mesa | `contracts/specs/mqtt-topics.md` |
| Registro de sesión y su ancla | Mesa → nube | `contracts/specs/session-log.md` |

Identificadores compartidos (formatos en `contracts/jsonschema/common.schema.json`):

| Identificador | Quién lo crea | Forma | Nota |
|---|---|---|---|
| `tenant_id` | Plano de control | Nivel de tópico seguro, hasta 64 caracteres | Inmutable |
| `device_id` | Plano de control, al registrar la mesa | Igual que `tenant_id` | Es el sujeto del certificado |
| `case_id` | Quien crea el caso (el pipeline puede generarlo antes de empaquetar) | UUID en minúsculas | Único en el *tenant*; el del manifiesto debe coincidir |
| `case_version` | Pipeline, al empaquetar | Entero ≥ 1 | Estrictamente creciente por caso |
| `manifest_sha256` | Derivado | SHA-256 de los bytes exactos de `manifest.json` | **Identidad de contenido** del paquete |
| `key_id` | Quien genera la clave | Cadena corta | Único por *tenant* y uso |
| `ticket_id`, `cmd_id` | Plano de control | UUID | — |
| `session_id`, `boot_id` | Mesa | UUID | La nube no los elige |
| `user_id` | Proveedor de identidad | Identificador opaco | Nunca un nombre ni un correo |

## 2. Entidades del contexto de gobierno

```mermaid
erDiagram
  TENANT ||--o{ USER_REF : "conoce"
  TENANT ||--o{ SIGNING_KEY : "registra"
  TENANT ||--|| DEVICE_CA : "posee"
  TENANT ||--o{ CASE : "posee"
  TENANT ||--o{ DEVICE : "posee"
  TENANT ||--o{ AUDIT_EVENT : "encadena"
  CASE ||--o{ BUNDLE : "tiene versiones"
  CASE ||--o{ CASE_TRANSITION : "historial"
  BUNDLE ||--|{ BUNDLE_BLOB : "contiene"
  BUNDLE ||--o| QC_REVIEW : "revisado en"
  BUNDLE ||--o| CLINICAL_APPROVAL : "aprobado en"
  SIGNING_KEY ||--o{ BUNDLE : "firma"
  DEVICE ||--o{ ENROLLMENT_TOKEN : "alta con"
  DEVICE ||--o{ DEVICE_CERTIFICATE : "identificada por"
  DEVICE ||--|| DEVICE_SHADOW : "tiene"
  DEVICE ||--o{ DEVICE_COMMAND : "recibe"
  DEVICE ||--o{ DEVICE_EVENT : "emite"
  DEVICE ||--o{ TELEMETRY_SAMPLE : "informa"
  DEVICE ||--o{ LATENCY_SUMMARY : "informa"
  DEVICE ||--o{ ALERT : "origina"
  DEVICE ||--o{ CASE_ASSIGNMENT : "recibe"
  BUNDLE ||--o{ CASE_ASSIGNMENT : "asignado como"
  BUNDLE ||--o{ REHEARSAL_TICKET : "autoriza"
  DEVICE ||--o{ REHEARSAL_TICKET : "vale en"
  DEVICE ||--o{ SESSION : "graba"
  BUNDLE ||--o{ SESSION : "ensayado en"
  REHEARSAL_TICKET ||--o{ SESSION : "ampara"
  SESSION ||--o| PLAN_SUMMARY : "deriva"
  TENANT ||--o{ DELETION_RECORD : "deja constancia"
```

| Entidad | Módulo dueño | Atributos esenciales | Mutabilidad |
|---|---|---|---|
| `Tenant` | `tenancy` | `tenant_id`, nombre visible (ficticio en los datos de prueba), emisor y audiencia de su proveedor de identidad, política (vigencia por defecto y máxima de los boletos según RNF-45, retención) | Editable por `platform_admin`; la política, por `tenant_admin` |
| `UserRef` | `security` | `user_id`, roles vistos por última vez, primera y última vez visto | Se crea sola al presentar un token válido; sin nombre ni correo |
| `SigningKey` | `keys` | `key_id`, uso (`bundle`), clave pública Ed25519, estado (`active`, `revoked`), fechas, quién la registró | Solo cambia el estado |
| `DeviceCa` | `devices` | Certificado de la CA del *tenant*, referencia a la clave privada en el proveedor de claves | Una activa por *tenant* |
| `Case` | `cases` | `case_id`, título sin identificadores, `source.kind`, estado, paquete vigente, versión de fila para bloqueo optimista | Solo por transiciones |
| `CaseTransition` | `cases` | Estado origen y destino, actor, instante, motivo cuando es obligatorio | Solo inserción |
| `Bundle` | `bundles` | `manifest_sha256`, `case_version`, `key_id` de la firma, bytes del manifiesto y de la firma, quién lo subió, tamaño | **Inmutable** |
| `BundleBlob` | `bundles` | Nombre, SHA-256, tamaño, clave en el almacén | Inmutable |
| `QcReview` | `cases` | `manifest_sha256` revisado, revisor, instante, resultado, lista de comprobación | Solo inserción |
| `ClinicalApproval` | `cases` | `manifest_sha256` aprobado, cirujano, instante, `scope_note` | Solo inserción |
| `Device` | `devices` | `device_id`, etiqueta, estado del ciclo de vida, presencia, último contacto | Por transiciones |
| `EnrollmentToken` | `devices` | Hash del token, vencimiento, instante de consumo | Un solo uso |
| `DeviceCertificate` | `devices` | Número de serie, huella, vigencia, estado | Solo cambia el estado |
| `DeviceShadow` | `shadow` | `desired` y su `version`; último `reported` y `desired_version_applied` | `desired`: solo la nube. `reported`: solo la mesa |
| `CaseAssignment` | `shadow` | Mesa, `case_id`, `case_version`, `manifest_sha256`, quién, cuándo, estado informado por la mesa | De ella se deriva `desired.cases` |
| `DeviceCommand` | `commands` | `cmd_id`, nombre, parámetros, caducidad, estado, respuesta | Por transiciones |
| `DeviceEvent` | `telemetry` | Tipo, datos, (`boot_id`, `seq`) | Solo inserción |
| `RehearsalTicket` | `tickets` | `ticket_id`, sobre firmado completo, mesa, paquete, usuarios, ventana, estado | Sobre inmutable; solo cambia el estado |
| `Session` | `sessions` | `session_id`, mesa, paquete, boleto, operadores, duración, veredicto, ancla, clave del archivo original | Índice derivado; el archivo es inmutable |
| `PlanSummary` | `sessions` | JSON derivado del registro: plan inicial y final, medidas, volumen retirado, avisos, eventos de riesgo | Se recalcula desde el archivo |
| `TelemetrySample`, `LatencySummary` | `telemetry` | Serie por mesa: nombre o etapa, valor o percentiles, instante | Solo inserción; se purgan por retención |
| `Alert` | `telemetry` | Regla, mesa, estado, apertura y cierre | Abrir y cerrar |
| `AuditEvent` | `audit` | Actor, acción, recurso, resultado, instante, `prev_hash`, `record_hash` | Solo inserción; nunca se edita ni se borra |
| `DeletionRecord` | `retention` | Qué se eliminó (tipos e identificadores, sin contenido), quién, cuándo | Solo inserción |
| `OutboxMessage` | `outbox` | Tópico, bytes, QoS, retenido, instante de publicación | Lo consume el puente |
| `OtaRelease` | `devices` | Manifiesto OTA firmado, canal, versión | Inmutable |

**Decisión de arquitectura: directorio mínimo de usuarios.** El plano de control no gestiona
cuentas ni credenciales, pero guarda una referencia (`UserRef`) de cada `user_id` que haya
presentado un token válido del *tenant*. Sirve para tres cosas: comprobar que los usuarios de un
boleto pertenecen al *tenant* (UC-08), aplicar la regla de cuatro ojos comparando personas
(UC-05) y resolver identificadores en la auditoría. No contiene nombres ni correos. Consecuencia:
una persona debe haber iniciado sesión al menos una vez antes de figurar en un boleto. Resuelve
el punto abierto de UC-08 y UC-30.

## 3. Entidades del contexto de sesión

```mermaid
flowchart LR
  subgraph PKG["Paquete de caso cargado (inmutable)"]
    man["Manifiesto"]
    tpl["Plantilla de procedimiento"]
    lmk["Marcas anatómicas"]
    geo["Mallas y secuencia 4D"]
    reg["Región simulable"]
  end
  subgraph SES["Sesión"]
    per["Permiso de sesión"]
    opr["Operador"]
    tool["Herramienta y armado"]
    act["Pila de acciones"]
    mea["Medidas"]
    ann["Anotaciones"]
    plan["Plan inicial y final"]
    wrn["Avisos"]
    rsk["Eventos de riesgo"]
    log["Registro de sesión"]
  end
  tm["Estado del tejido"]
  sup["Estado del supervisor"]

  man --> tpl
  man --> lmk
  man --> geo
  man --> reg
  per --> opr
  reg --> tm
  tool --> act
  act --> tm
  tm --> mea
  lmk --> wrn
  tm --> rsk
  sup --> tool
  SES --> log
```

| Entidad | Qué es | Regla principal |
|---|---|---|
| Paquete cargado | El contenido verificado de un `manifest_sha256` | No se modifica nunca; toda edición vive en la sesión |
| Plantilla de procedimiento | Herramientas habilitadas, pasos, medidas, umbrales de aviso | Va dentro del manifiesto firmado; `clinically_validated` es siempre falso |
| Marca anatómica | Punto o región con `role`, `kind` (`advisory`, `hard_limit`) y `origin` | Las `hard_limit` generan evento de riesgo, no bloqueo (RC-52) |
| Permiso de sesión | Resultado de evaluar boleto, revocaciones, retiradas y reloj | Lo calcula el agente; el runtime no interpreta boletos |
| Operador | El `user_id` que actúa, elegido entre `authorized_users` | Los observadores no se registran |
| Herramienta y armado | Herramienta activa; las destructivas (`resect`, `incise`) tienen estado de armado | Sin armado no se elimina tejido |
| Acción | Unidad de deshacer: un agarre terminado, una resección, una incisión | Solo las acciones confirmadas entran en la pila |
| Medida, anotación | Objetos con identificador, en coordenadas del caso | Cada alta, cambio o baja es un registro |
| Plan | Formulario mínimo en dos momentos (`plan_baseline`, `plan_final`) | Omitible; es intención del cirujano, no una medida |
| Aviso | Condición informativa con código del contrato | No requiere reconocimiento |
| Evento de riesgo | `perforation` o `hard_limit_violated` | Bloquea más eliminación hasta `acknowledge_risk` |
| Registro de sesión | JSON Lines con cadena de *hashes* | Es la única fuente para reproducir y para el resumen del plan |

El estado del tejido, los gestos y el supervisor se detallan en
[07-borde-tiempo-real.md](07-borde-tiempo-real.md).

## 4. Máquinas de estado

### 4.1 Caso

Es la de [casos-de-uso/A-preparacion-de-casos.md](casos-de-uso/A-preparacion-de-casos.md), que
aquí se adopta sin cambios y se completa con guardas y efectos.

```mermaid
stateDiagram-v2
  [*] --> draft
  draft --> deidentified: registrar origen
  deidentified --> modeled: paquete verificado
  modeled --> modeled: paquete nuevo
  modeled --> qc_passed: control de calidad
  qc_passed --> clinically_approved: aprobación clínica
  qc_passed --> modeled: paquete nuevo
  clinically_approved --> modeled: paquete nuevo
  clinically_approved --> published: primera asignación a una mesa
  clinically_approved --> withdrawn: retirada con motivo
  published --> withdrawn: retirada con motivo
  withdrawn --> modeled: paquete nuevo
  withdrawn --> archived: archivar
  published --> archived: archivar
  archived --> [*]
```

| Transición | Rol | Guardas | Efectos en la misma transacción |
|---|---|---|---|
| crear → `draft` | `case_engineer`, `imaging_specialist` | `case_id` único en el *tenant* | Auditoría |
| `draft → deidentified` | `case_engineer`, `imaging_specialist` | Declaración de origen sintético, o constancia de desidentificación que valida contra su esquema | Auditoría |
| `→ modeled` (paquete) | `case_engineer`, `imaging_specialist` | Manifiesto válido; firma de una clave `active` del *tenant*; *hashes* y tamaños; `case_id` igual; `case_version` mayor que las anteriores; constancia presente si `deidentified_study`; origen coherente con el registrado | Paquete almacenado; pasa a ser el vigente; se anota quién lo subió; revisión de calidad y aprobación anteriores dejan de valer |
| `modeled → qc_passed` | `imaging_specialist`, `case_engineer` | El revisor **no** es quien subió el paquete vigente (se comparan `user_id`) | `QcReview` ligado al `manifest_sha256` |
| `qc_passed → clinically_approved` | `surgeon` | El `manifest_sha256` enviado es el vigente | `ClinicalApproval` con `scope_note` |
| `clinically_approved → published` | `case_engineer`, `tenant_admin` | Mesa `active` del mismo *tenant*; paquete vigente igual al aprobado | `CaseAssignment`; `desired.cases` y `desired.version`; tabla de salida |
| `→ withdrawn` | `surgeon`, `tenant_admin` | Motivo obligatorio | Se quita de `desired.cases` de todas las mesas y se añade a `withdrawn_cases`; sus boletos vigentes se revocan |
| `→ archived` | `tenant_admin` | — | Si venía de `published`: se quita de `desired.cases` y se revocan sus boletos |

Reglas que no caben en la tabla:

- Un caso `published` o `archived` **no admite un paquete nuevo**; hay que retirarlo antes
  (supuesto D20 de [01](01-casos-de-uso.md), que este documento confirma).
- Asignar un caso `published` a otra mesa no cambia su estado.
- Rechazar en el control de calidad o en la aprobación no cambia el estado: queda un registro
  del rechazo y el caso sigue donde estaba hasta que llegue un paquete nuevo.
- No hay transición de salida de `archived`.

### 4.2 Paquete

Un paquete no tiene máquina de estados: se almacena completo y verificado en una sola operación
o no se almacena. Después es inmutable. Su relación con el caso es un dato derivado: **vigente**
(el último del caso) o **reemplazado**. La eliminación (UC-35) borra sus objetos y deja una
constancia con su `manifest_sha256`.

### 4.3 Mesa y certificado

```mermaid
stateDiagram-v2
  [*] --> pending_enrollment: registrar la mesa
  pending_enrollment --> pending_enrollment: token nuevo
  pending_enrollment --> active: alta con CSR
  pending_enrollment --> revoked: cancelar
  active --> active: repetir el alta
  active --> revoked: revocar con motivo
  revoked --> [*]
```

- **Repetir el alta** de una mesa `active` (token nuevo, par de claves nuevo) revoca su
  certificado anterior y emite otro en la misma operación; la mesa conserva su `device_id`, su
  sombra y su historial, y recibe de nuevo las claves públicas vigentes. Es el mecanismo de v0.1
  para que una mesa conozca una clave de firma nueva (UC-36).
- `revoked` es terminal para ese `device_id`. Reincorporar un equipo dado de baja es registrar
  una mesa nueva, con otro `device_id` y otra clave (decisión de arquitectura: una identidad
  revocada no vuelve a ser válida, lo que simplifica las listas de acceso del *broker*).
- Revocar una mesa revoca su certificado y sus boletos, vacía su sombra deseada de casos y la
  quita de las listas de control de acceso del *broker* (UC-29).
- La presencia (`online`, `offline`) es un atributo derivado del tópico `presence`, no un estado
  del ciclo de vida.
- Certificado: `active` → `revoked`; el vencimiento se deriva de su fecha. La renovación sin
  intervención no existe en v0.1.

### 4.4 Sincronización de un caso en la mesa

Estados que la mesa informa por caso en `reported.cases` (valores del contrato):

```mermaid
stateDiagram-v2
  [*] --> pending: aparece en desired.cases
  pending --> downloading
  downloading --> verifying
  verifying --> synced: verificación completa
  downloading --> failed: download_failed, storage_full
  verifying --> failed: código de verificación
  failed --> downloading: reintento
  synced --> removing: deja de estar en desired.cases o está retirado
  removing --> [*]: copia local eliminada
```

Un caso en uso por una sesión no se elimina hasta que la sesión termina.

### 4.5 Boleto

| Vista | Estados | Quién decide |
|---|---|---|
| Nube | `issued` → `revoked`; «vencido» se deriva de `not_after` | Informativo: sirve para listar y revocar |
| Mesa | `accepted` o `rejected` (con código) en `reported.tickets` | Resultado de verificar firma, formato, *tenant* y dispositivo |
| Permiso de sesión | Concedido o no, en cada instante | El agente: boleto `accepted`, no revocado, caso no retirado, dentro de la ventana y con reloj fiable |

Revocar no cambia el documento firmado: añade su `ticket_id` a `desired.revoked_ticket_ids`.
Un boleto ampara todas las sesiones que empiecen dentro de su ventana; no se «gasta».

### 4.6 Comando

```mermaid
stateDiagram-v2
  [*] --> queued: creado y en la tabla de salida
  queued --> sent: publicado en cmd/req
  queued --> expired: venció sin publicarse
  sent --> accepted
  sent --> rejected
  sent --> succeeded
  sent --> failed
  sent --> expired: venció sin respuesta
  accepted --> succeeded
  accepted --> failed
  accepted --> expired
  succeeded --> [*]
  failed --> [*]
  rejected --> [*]
  expired --> [*]
```

`accepted`, `rejected`, `succeeded`, `failed` y `expired` son los valores de `status` de la
respuesta del contrato; `queued` y `sent` son internos de la nube. Una respuesta para un comando
ya terminal se registra y no cambia el estado.

### 4.7 Sesión

En la mesa, `session.state` toma los valores del contrato:

```mermaid
stateDiagram-v2
  [*] --> none
  none --> authorized: caso cargado y permiso de sesión
  authorized --> none: se pierde el permiso o se descarga el caso
  authorized --> active: start_session aplicado
  active --> authorized: end_session y el permiso sigue vigente
  active --> none: end_session sin permiso vigente, apagado o falla
```

`start_session` exige, en este orden, caso cargado, permiso, identidad del caso confirmada y
operador elegido (códigos de rechazo en `contracts/specs/ws-protocol.md`). **Decisión de
arquitectura para un punto abierto de UC-08 y UC-09:** que el boleto venza o el caso se retire
*durante* una sesión activa no la interrumpe; el permiso se evalúa al iniciar. La sesión termina
con normalidad, no se puede iniciar otra y la copia local del caso se elimina al terminar. El
contrato v1 no tiene un código de aviso para esta situación; mostrarla al operador queda como
límite ([12](12-supuestos-y-limites.md)).

En la nube, el índice de una sesión pasa por:

| Estado | Significado |
|---|---|
| `announced` | Llegó el evento `session_ended` con su ancla; el archivo aún no |
| `verified` | Archivo recibido, veredicto «íntegro y completo», coincide con el ancla |
| `verified_incomplete` | Veredicto «íntegro e incompleto» (sin `session_end`); se acepta marcado |
| `discrepant` | Cadena íntegra, pero no coincide con el ancla; no se da por verificado |
| `deleted` | Eliminado por retención o por solicitud; queda la constancia |

Un archivo con veredicto «cadena rota» o «inválido» **no se almacena**: se rechaza, se audita y
la mesa conserva su copia.

### 4.8 Armado de la herramienta destructiva

```mermaid
stateDiagram-v2
  [*] --> disarmed
  disarmed --> armed: aux_long_press o command
  armed --> disarmed: command, tool_changed, mode_changed, operator_change
  armed --> disarmed: stop_asserted, peripheral_lost, tracking_lost
  armed --> disarmed: clutch_released_timeout, reset, session_end
```

Las causas son los valores de `arming_cause` del contrato; `command` es la orden `arm_tool` al
armar y `disarm_tool` al desarmar. Cada cambio produce un registro `tool_arming`.

### 4.9 Otras máquinas

- **Supervisor de seguridad** (`idle`, `ready`, `active`, `degraded`, `paused`, `stopped`,
  `fault`): [07, sección 5](07-borde-tiempo-real.md#5-supervisor-de-seguridad).
- **Actualización OTA** (`idle` … `rolled_back`): [08, sección 8](08-iot-dispositivo-y-flota.md).
- **Alerta:** `open` → `closed`; como máximo una abierta por mesa y regla.

## 5. Invariantes

Cada invariante debe tener al menos una prueba que intente violarla
([11-trazabilidad.md](11-trazabilidad.md)).

**Aislamiento**

| ID | Invariante |
|---|---|
| INV-01 | Todo registro de dominio pertenece a un único *tenant* y su `tenant_id` no cambia |
| INV-02 | Ninguna relación cruza *tenants*; un recurso de otro *tenant* se comporta como inexistente |
| INV-03 | Un mensaje MQTT solo tiene efecto si el `tenant_id` y el `device_id` de su sobre coinciden con los del tópico y con una mesa `active` |

**Casos, paquetes y aprobación**

| ID | Invariante |
|---|---|
| INV-04 | Un paquete almacenado tiene firma válida de una clave que estaba `active` en su *tenant* al registrarlo, y todos sus blobs coinciden con el manifiesto |
| INV-05 | Un paquete almacenado no cambia; `manifest_sha256` es único en el *tenant* |
| INV-06 | Un paquete con `source.kind = deidentified_study` lleva su constancia de desidentificación |
| INV-07 | Un caso está en `qc_passed` solo si existe una revisión aprobada del paquete vigente hecha por una persona distinta de quien lo subió |
| INV-08 | Un caso está en `clinically_approved` o `published` solo si existe una aprobación de un `surgeon` cuyo `manifest_sha256` es el del paquete vigente |
| INV-09 | `desired.cases` de una mesa contiene solo casos `published` con su paquete aprobado, y nunca una versión que figure en `withdrawn_cases` |
| INV-10 | Retirar o archivar un caso lo quita de todas las sombras deseadas y revoca sus boletos vigentes en la misma transacción |

**Mesas, sombra y boletos**

| ID | Invariante |
|---|---|
| INV-11 | Un token de alta se consume una sola vez; consumirlo y emitir el certificado es atómico |
| INV-12 | La nube no almacena claves privadas de mesas ni claves privadas de firma de paquetes |
| INV-13 | `desired.version` es estrictamente creciente por mesa; solo la nube escribe `desired` y solo la mesa escribe `reported` |
| INV-14 | Un boleto solo se emite para un caso `published` asignado a esa mesa, con el `manifest_sha256` aprobado, usuarios del *tenant* y una ventana que no supera el máximo configurado |
| INV-15 | El sobre de un boleto es inmutable; su `scope_note` es copia de la nota de la aprobación |
| INV-16 | Ningún comando remoto actúa sobre el modelo, la herramienta ni el estado del supervisor |

**Sesión**

| ID | Invariante |
|---|---|
| INV-17 | No hay sesión activa sin permiso de sesión evaluado en el instante de iniciarla (salvo la configuración de desarrollo, que queda rotulada en el registro) |
| INV-18 | El caso de la sesión es exactamente el `manifest_sha256` del boleto y el confirmado por el facilitador |
| INV-19 | Solo se elimina tejido con herramienta destructiva armada, `interaction_enabled` verdadero y sin riesgos pendientes |
| INV-20 | Con el supervisor en `paused`, `stopped` o `fault` no se inicia ni continúa ninguna acción sobre el tejido |
| INV-21 | El paquete cargado no se modifica; toda edición es estado de la sesión |
| INV-22 | El estado del motor en el tick *n* es función solo del estado en *n* − 1 y de las entradas registradas del tick *n* |
| INV-23 | Cada registro del archivo de sesión enlaza con el anterior por SHA-256 de sus bytes exactos; `seq` es consecutivo desde 0 |
| INV-24 | Los observadores no aparecen en el registro; solo el operador y sus cambios |

**Auditoría y privacidad**

| ID | Invariante |
|---|---|
| INV-25 | Toda escritura de dominio y toda lectura de datos de casos y sesiones produce un evento de auditoría; las escrituras, en la misma transacción |
| INV-26 | La cadena de auditoría de un *tenant* es consecutiva y cada evento enlaza con el anterior; no admite edición ni borrado |
| INV-27 | Ningún campo de la nube ni del registro de sesión está destinado a identificadores de paciente; los textos libres son pocos y de longitud acotada |
| INV-28 | `platform_admin` no lee casos, paquetes ni sesiones de ningún *tenant* |
| INV-29 | Una eliminación deja constancia de qué se eliminó sin conservar su contenido |
| INV-30 | Una sesión indexada pertenece al *tenant* de la mesa que la subió |

## 6. Puntos que este modelo deja abiertos

| Punto | Estado |
|---|---|
| Versionado de plantillas de procedimiento como recurso propio de la nube | Posterior; en v0.1 la plantilla vive dentro del paquete (UC-01) |
| Suspensión temporal de una mesa y renovación de su certificado | Posterior (UC-29) |
| Retención legal (bloqueo de eliminación) | No modelada; requiere definición con asesoría legal |
| Segundo aprobador para eliminaciones | No modelado; propuesta del análisis de nube, por decidir |
| Aviso al operador cuando el permiso deja de valer con la sesión en curso | Límite de v0.1 (ver 4.7) |
| Estados internos de la nube (`queued`, `sent`, `announced`, …) | Propuesta; el código puede renombrarlos conservando el significado |
