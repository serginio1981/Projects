# Arquitectura interna del plano de control (partes A y B)

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

## Estructura

Monolito modular: un paquete Python (`starkpel_cp`) con un módulo por agregado. Cada módulo
tiene `models.py` (tablas SQLAlchemy), `schemas.py` (pydantic), `service.py` (reglas) y
`router.py` (HTTP fino: leer la petición, llamar al servicio, responder, confirmar).

```
src/starkpel_cp/
  config.py          Settings (variables STARKPEL_CP_*)
  db.py              Base declarativa, tipos (UTCDateTime, PkType), motor y sesiones
  clock.py           Reloj inyectable (SystemClock, ManualClock), RFC 3339
  errors.py          ApiProblem (problem+json) y constructores por código
  contracts.py       JSON estricto y validadores de contracts/jsonschema (por $id)
  crypto.py          Ed25519 (verificación, claves débiles), base64url, sobres firmados
  container.py       Container: todo lo que vive una vez por aplicación
  context.py         TenantContext / PlatformContext: lo que recibe un servicio
  hooks.py           Puntos de extensión para la parte B
  models.py          Importa todas las tablas (Alembic, pruebas)
  main.py            create_app(), build_fastapi(), openapi_document()
  security/          jwt.py (verificación), roles.py, principal.py, permissions.py (matriz), users.py
  tenancy/           Tenant, guardián de ámbito (scope.py), TenantRepository, rutas de tenants
  audit/             AuditEvent + AuditChainHead, append/verify/list, rutas
  storage/           ObjectStore (base), LocalObjectStore, S3ObjectStore
  keys/              Claves públicas de firma de paquetes
  cases/             Case, transiciones, QC, aprobación; state.py = máquina de estados
  bundles/           archive.py (tar hostil), verify.py (contrato), service.py, rutas
  retention/         DeletionRecord, borrado lógico y físico
  api/               http.py (auth, cuerpos, ETag), problems.py, pagination.py, idempotency.py,
                     health.py, v1.py (ensamblado de routers)
  -- parte B --
  keys/provider.py   KeyProvider (custodia de claves privadas de la nube), LocalFileKeyProvider
  devices/           Device, EnrollmentToken, DeviceCertificate; pki.py (CA por tenant, CSR),
                     enrolamiento, token de mesa por aserción, revocación
  shadow/            DeviceShadow, CaseAssignment; cálculo de desired, publicación, hooks de casos
  outbox/            OutboxMessage: mensajes MQTT pendientes, escritos en la transacción del cambio
  commands/          Command: creación, respuesta de la mesa, caducidad
  tickets/           Ticket: emisión firmada, revocación, consulta
  sessions/          chain.py (verificador §7 en streaming), summary.py (resumen del plan),
                     SessionIndex, subida y descarga
  telemetry/         DeviceHealth, MetricsSample, LatencyWindow, DeviceEvent, Alert; reglas
  ota/               OtaRelease: manifiestos firmados por versión y canal
  bridge/            ingest.py (validación y aplicación), publisher.py (outbox → broker),
                     runner.py (cliente paho, hilo de trabajo, tarea periódica), __main__.py
migrations/          Alembic (0001: esquema inicial; 0002: parte B)
scripts/             export_openapi.py
```

## Recorrido de una petición

```mermaid
sequenceDiagram
  participant C as Cliente
  participant M as RequestContextMiddleware
  participant A as authorize (dependencia global)
  participant B as Cuerpo (json_body / tar_upload)
  participant R as Router
  participant S as Servicio
  participant DB as Sesión ligada al tenant
  C->>M: petición
  M->>A: X-Request-ID
  A->>A: regla de la ruta (falla cerrada)
  A->>A: token: alg asimétrico fijado por kid, exp, nbf, iss, aud
  A->>DB: tenant activo, bind_tenant(session, tenant del token)
  A->>A: tipo (persona/mesa) y rol
  A->>B: solo entonces se lee el cuerpo
  B->>R: modelo validado o archivo en área temporal
  R->>S: servicio(ctx, ...)
  S->>DB: repositorio del tenant + auditoría
  R->>DB: commit explícito
  R-->>C: respuesta (ETag)
  Note over A,R: cualquier ApiProblem: rollback, auditoría del rechazo en otra transacción, problem+json
```

## Cómo se impone el aislamiento de tenants

1. **Origen único del *tenant***: `authorize` toma `tenant_id` solo del token verificado,
   comprueba que el *tenant* existe y está activo y liga la sesión de la petición con
   `bind_tenant`. Ningún parámetro de ruta o cuerpo elige *tenant*.
2. **Guardián de sesión** (`tenancy/scope.py`, eventos `do_orm_execute` y `before_flush` del
   `sessionmaker`): toda sentencia ORM que toca una tabla con `TenantOwned` (consultas, `get`,
   cargas de relaciones, `UPDATE` y `DELETE` masivos) recibe
   `with_loader_criteria(TenantOwned, tenant_id == <ligado>)`; sin ámbito se lanza
   `TenantScopeError`. En el *flush*, una fila nueva, modificada o borrada de otro *tenant* se
   rechaza, y `tenant_id` es inmutable. Incluso una consulta que nombre otro *tenant* devuelve
   vacío (lo prueba `tests/test_isolation.py`).
3. **Repositorio** (`TenantRepository`): los servicios leen y escriben a través de él; añade
   `tenant_id` a cada consulta y a cada fila nueva.

Consecuencias: un recurso de otro *tenant* es indistinguible de uno inexistente (404). Un
`platform_admin` usa un `PlatformContext` sin ámbito: el guardián le impide leer tablas de
*tenant*. La única escritura de plataforma en datos de un *tenant* es su evento de auditoría
(alta o cambio del *tenant*), con el cambio explícito `tenant_scope(session, tenant_id)`.

La prueba genérica `test_every_endpoint_with_a_resource_answers_404_to_another_tenant` recorre la
matriz: cada ruta con `{case_id}`, `{key_id}`, `{manifest_sha256}`, `{device_id}`, `{cmd_id}`,
`{ticket_id}` o `{session_id}` se llama desde otro *tenant* con todos los roles, cuerpos válidos
e `If-Match: *`, y debe dar 404 sin cambiar nada (la única excepción es `PUT
/device/sessions/{session_id}/log`, que crea y no busca; su aislamiento lo prueban
`test_sessions.py` y la comprobación de la mesa del registro).

En la parte B las mesas tienen además: una CA por *tenant* (un certificado nunca encadena con la
CA de otro *tenant*), tokens de mesa con `tenant_id` y una comprobación de estado de la mesa en
cada petición, y en el puente la identidad del tema, la del sobre y el registro de la mesa deben
coincidir.

## Máquina de estados del caso

```mermaid
stateDiagram-v2
  [*] --> draft: crear (CE, IS)
  draft --> deidentified: registrar origen (CE, IS)
  deidentified --> modeled: paquete verificado (CE, IS)
  modeled --> modeled: paquete nuevo
  modeled --> qc_passed: QC aprobado (IS, CE, otra persona)
  qc_passed --> modeled: paquete nuevo
  qc_passed --> clinically_approved: aprobación (SU, scope_note)
  clinically_approved --> modeled: paquete nuevo
  clinically_approved --> published: primera asignación (parte B)
  clinically_approved --> withdrawn: retirar con motivo (SU, TA)
  published --> withdrawn: retirar con motivo (SU, TA)
  withdrawn --> modeled: paquete nuevo
  withdrawn --> archived: archivar (TA)
  published --> archived: archivar (TA)
```

La tabla está en `cases/state.py` como datos; los roles los impone la matriz por ruta. Los
rechazos de QC y de aprobación no cambian el estado y quedan registrados. El QC y la aprobación
que cuentan son los del `manifest_sha256` vigente: un paquete nuevo los invalida sin borrar el
historial. La eliminación (UC-35) se admite en cualquier estado salvo `published`.


## Parte B: flujos

### Enrolamiento de una mesa (UC-20)

```mermaid
sequenceDiagram
  participant TA as tenant_admin
  participant API as API
  participant KP as KeyProvider
  participant D as Mesa
  TA->>API: POST /devices {device_id}
  TA->>API: POST /devices/{id}/enrollment-tokens
  API-->>TA: spe1.<tenant>.<id>.<secreto> (una vez, se guarda su SHA-256)
  TA-->>D: token (fuera de banda)
  D->>D: genera su clave y una CSR CN=device_id, O=tenant_id
  D->>API: POST /device/enroll {token, csr}
  API->>API: token activo, no caducado, de una mesa no revocada (si no: 401 igual para todo)
  API->>API: CSR: firma, clave fuerte, sujeto y SAN exactos (si no: 422 sin consumir el token)
  API->>KP: firmar con la CA de mesas del tenant
  API->>API: token consumido, certificado anterior revocado, mesa activa, auditoría
  API-->>D: certificado, cadena de CA, almacén de confianza, prefijo MQTT, punto de token
  D->>API: POST /device/token {aserción JWT firmada con su clave, x5t#S256, jti}
  API->>API: certificado activo de esa mesa y tenant, firma, aud, vida ≤ 120 s, jti nuevo
  API->>KP: firmar token EdDSA (rol device, 600 s)
  API-->>D: access_token
```

### Publicación de un caso en una mesa (UC-07)

```mermaid
sequenceDiagram
  participant U as case_engineer / tenant_admin
  participant API as API
  participant DB as Base de datos
  participant BR as Puente MQTT
  participant MQ as Broker
  participant D as Mesa
  U->>API: POST /devices/{id}/cases {case_id}
  API->>DB: caso del tenant, clinically_approved o published, aprobación del paquete vigente
  API->>DB: asignación activa, caso → published (primera vez), desired.version + 1
  API->>DB: fila de outbox state/desired (misma transacción) + auditoría
  API-->>U: 201 asignación
  BR->>DB: outbox pendiente (orden de creación, versiones viejas → superseded)
  BR->>MQ: publish retenido QoS 1 starkpel/v1/{t}/devices/{id}/state/desired
  MQ-->>BR: PUBACK → fila published
  MQ-->>D: desired (también al reconectar: retenido)
  D->>API: GET /device/bundles/{sha}/... (token de mesa, solo lo asignado)
  D->>MQ: state/reported (casos sincronizados)
  MQ-->>BR: reported → sombra, GET /devices/{id}/shadow muestra lo pendiente
```

### Una sesión (UC-10, UC-31 a UC-33)

```mermaid
sequenceDiagram
  participant CE as case_engineer
  participant API as API
  participant BR as Puente MQTT
  participant D as Mesa
  participant ST as Almacenamiento
  CE->>API: POST /tickets {device, case, usuarios, ventana}
  API->>API: caso published y asignado, usuarios conocidos, ventana ≤ política
  API->>API: sobre firmado (clave de boletos del tenant) + desired.tickets + outbox
  BR-->>D: desired con el boleto
  D->>D: sesión: registro JSONL encadenado por hash
  D->>BR: events: session_ended {record_count, last_record_sha256} (ancla)
  BR->>API: índice: announced o comparación con el archivo
  D->>API: PUT /device/sessions/{id}/log (token de mesa)
  API->>API: verificación §7 en streaming, esquema, mesa del registro = mesa del token
  alt broken o invalid
    API-->>D: 422 (no se guarda, rechazo auditado)
  else complete o incomplete
    API->>ST: tenants/{t}/sessions/{id}/log.jsonl
    API->>API: índice, resumen del plan, estado (awaiting_anchor, verified, discrepant, verified_incomplete)
    API-->>D: 201
  end
  CE->>API: GET /sessions/{id}/plan-summary
```

### Estados de un registro de sesión

```mermaid
stateDiagram-v2
  [*] --> announced: ancla session_ended antes del archivo
  [*] --> awaiting_anchor: archivo complete sin ancla
  [*] --> verified_incomplete: archivo con cola truncada
  announced --> verified: archivo complete y ancla igual
  announced --> discrepant: archivo complete y ancla distinta
  announced --> verified_incomplete: archivo truncado
  awaiting_anchor --> verified: ancla igual
  awaiting_anchor --> discrepant: ancla distinta
```

### Puente MQTT

```mermaid
flowchart LR
  MQ[(Broker)] -- "5 filtros de la ACL del puente" --> NET[hilo de red paho: solo encola]
  NET --> Q[cola]
  Q --> W[hilo de trabajo]
  W --> V{"tema, JSON estricto, esquema,<br/>identidad sobre = tema,<br/>mesa activa, duplicado"}
  V -- descartado --> CNT[contadores + registro]
  V -- válido --> APP["presencia, reported, series,<br/>eventos, respuestas de comando"]
  APP --> DB[(Base de datos)]
  W -- conectado --> OB[drenar outbox]
  OB --> MQ
  W -- cada BRIDGE_MAINTENANCE_S --> MT["caducidad de comandos,<br/>alertas por tiempo, poda de desired"]
  MT --> DB
```

Garantías: un mensaje de mesa se aplica en una transacción propia; se recuerda como visto solo
si se aplicó; una fila de *outbox* pasa a `published` solo tras el acuse QoS 1 del broker, y si
el broker no responde el drenaje se detiene y se reintenta en el siguiente ciclo o al
reconectar. El puente publica solo cuando está conectado (paho, desconectado, encolaría el
mensaje por su cuenta y lo reenviaría después: la cola es el *outbox*).

## Auditoría

`audit_events` (solo adición) y `audit_chain_heads` (una fila por *tenant*, bloqueada con
`SELECT ... FOR UPDATE` al añadir). Cada evento guarda un contenido canónico (JSON con claves
ordenadas: versión, *tenant*, `seq`, instante, actor, roles, acción, recurso, resultado, código,
`request_id`, `prev`) y `record_hash = SHA-256(contenido)`. `verify_chain` recorre la cadena y
detecta eventos que faltan, contenido alterado, *hash* reescrito y cola truncada (comparando con
la cabeza). Los identificadores que no parecen identificadores se guardan como `<invalid>`.
Límite: quien pueda reescribir a la vez toda la cadena y la cabeza no es detectable sin un
ancla externa (no implementada).

Parte B: el registro de versiones OTA es de plataforma; se audita en una cadena propia con el
identificador `_platform`. Las alertas se auditan al abrir y al cerrar (`alert.open`,
`alert.close`, código = tipo); el puente actúa como `system`/`mqtt-bridge`.

## Almacenamiento

`ObjectStore` con dos implementaciones que pasan la misma batería de pruebas (`LocalObjectStore`
y `S3ObjectStore` con moto). Claves con gramática cerrada (segmentos `[A-Za-z0-9][A-Za-z0-9._-]*`,
sin `..`, sin `/` inicial, máximo 1024); escritura de solo creación e idempotente para bytes
iguales. Disposición: `tenants/{tenant_id}/bundles/{manifest_sha256}/{manifest.json,
manifest.sig, blobs/<nombre>.bin}` y `tenants/{tenant_id}/sessions/{session_id}/log.jsonl`
(parte B). En local, además, se comprueba que la ruta real queda bajo la
raíz (enlaces simbólicos incluidos).

## Matriz de permisos

SU `surgeon`, IS `imaging_specialist`, CE `case_engineer`, TA `tenant_admin`, DV `device`
(token de mesa), PA `platform_admin`. Todas las rutas están bajo la regla de
`security/permissions.py`; esta tabla se generó a partir de ella.

| Método | Ruta | Ámbito | SU | IS | CE | TA | DV | PA |
|---|---|---|---|---|---|---|---|---|
| GET | `/healthz` | public | público | público | público | público | público | público |
| GET | `/readyz` | public | público | público | público | público | público | público |
| POST | `/api/v1/tenants` | platform | — | — | — | — | — | sí |
| GET | `/api/v1/tenants` | platform | — | — | — | — | — | sí |
| GET | `/api/v1/tenants/{tenant_id}` | platform | — | — | — | — | — | sí |
| PATCH | `/api/v1/tenants/{tenant_id}` | platform | — | — | — | — | — | sí |
| GET | `/api/v1/tenant` | tenant | sí | sí | sí | sí | — | — |
| PATCH | `/api/v1/tenant/policy` | tenant | — | — | — | sí | — | — |
| GET | `/api/v1/signing-keys` | tenant | sí | sí | sí | sí | — | — |
| POST | `/api/v1/signing-keys` | tenant | — | — | — | sí | — | — |
| GET | `/api/v1/signing-keys/{key_id}` | tenant | sí | sí | sí | sí | — | — |
| POST | `/api/v1/signing-keys/{key_id}/revoke` | tenant | — | — | — | sí | — | — |
| POST | `/api/v1/cases` | tenant | — | sí | sí | — | — | — |
| GET | `/api/v1/cases` | tenant | sí | sí | sí | sí | — | — |
| GET | `/api/v1/cases/{case_id}` | tenant | sí | sí | sí | sí | — | — |
| PATCH | `/api/v1/cases/{case_id}` | tenant | — | sí | sí | — | — | — |
| DELETE | `/api/v1/cases/{case_id}` | tenant | — | — | — | sí | — | — |
| POST | `/api/v1/cases/{case_id}/source` | tenant | — | sí | sí | — | — | — |
| GET | `/api/v1/cases/{case_id}/transitions` | tenant | sí | sí | sí | sí | — | — |
| POST | `/api/v1/cases/{case_id}/qc-reviews` | tenant | — | sí | sí | — | — | — |
| GET | `/api/v1/cases/{case_id}/qc-reviews` | tenant | sí | sí | sí | sí | — | — |
| POST | `/api/v1/cases/{case_id}/approvals` | tenant | sí | — | — | — | — | — |
| GET | `/api/v1/cases/{case_id}/approvals` | tenant | sí | sí | sí | sí | — | — |
| POST | `/api/v1/cases/{case_id}/withdraw` | tenant | sí | — | — | sí | — | — |
| POST | `/api/v1/cases/{case_id}/archive` | tenant | — | — | — | sí | — | — |
| POST | `/api/v1/cases/{case_id}/bundles` | tenant | — | sí | sí | — | — | — |
| GET | `/api/v1/cases/{case_id}/bundles` | tenant | sí | sí | sí | sí | — | — |
| GET | `/api/v1/bundles/{manifest_sha256}` | tenant | sí | sí | sí | sí | — | — |
| GET | `/api/v1/bundles/{manifest_sha256}/manifest.json` | tenant | sí | sí | sí | sí | — | — |
| GET | `/api/v1/bundles/{manifest_sha256}/manifest.sig` | tenant | sí | sí | sí | sí | — | — |
| GET | `/api/v1/bundles/{manifest_sha256}/blobs/{blob_file}` | tenant | sí | sí | sí | sí | — | — |
| GET | `/api/v1/device/bundles/{manifest_sha256}/manifest.json` | device | — | — | — | — | sí | — |
| GET | `/api/v1/device/bundles/{manifest_sha256}/manifest.sig` | device | — | — | — | — | sí | — |
| GET | `/api/v1/device/bundles/{manifest_sha256}/blobs/{blob_file}` | device | — | — | — | — | sí | — |
| GET | `/api/v1/audit/events` | tenant | — | — | — | sí | — | — |
| GET | `/api/v1/audit/verify` | tenant | — | — | — | sí | — | — |
| GET | `/api/v1/deletions` | tenant | — | — | — | sí | — | — |
| GET | `/api/v1/alerts` | tenant | — | — | sí | sí | — | — |
| POST | `/api/v1/device/enroll` | public | público | público | público | público | público | público |
| PUT | `/api/v1/device/sessions/{session_id}/log` | device | — | — | — | — | sí | — |
| POST | `/api/v1/device/token` | public | público | público | público | público | público | público |
| GET | `/api/v1/devices` | tenant | — | — | sí | sí | — | — |
| POST | `/api/v1/devices` | tenant | — | — | — | sí | — | — |
| GET | `/api/v1/devices/{device_id}` | tenant | — | — | sí | sí | — | — |
| GET | `/api/v1/devices/{device_id}/cases` | tenant | — | — | sí | sí | — | — |
| POST | `/api/v1/devices/{device_id}/cases` | tenant | — | — | sí | sí | — | — |
| DELETE | `/api/v1/devices/{device_id}/cases/{case_id}` | tenant | — | — | sí | sí | — | — |
| GET | `/api/v1/devices/{device_id}/commands` | tenant | — | — | sí | sí | — | — |
| POST | `/api/v1/devices/{device_id}/commands` | tenant | — | — | — | sí | — | — |
| GET | `/api/v1/devices/{device_id}/commands/{cmd_id}` | tenant | — | — | sí | sí | — | — |
| POST | `/api/v1/devices/{device_id}/enrollment-tokens` | tenant | — | — | — | sí | — | — |
| GET | `/api/v1/devices/{device_id}/events` | tenant | — | — | sí | sí | — | — |
| POST | `/api/v1/devices/{device_id}/revoke` | tenant | — | — | — | sí | — | — |
| GET | `/api/v1/devices/{device_id}/shadow` | tenant | — | — | sí | sí | — | — |
| PATCH | `/api/v1/devices/{device_id}/shadow/desired` | tenant | — | — | — | sí | — | — |
| GET | `/api/v1/devices/{device_id}/telemetry/latency` | tenant | — | — | sí | sí | — | — |
| GET | `/api/v1/devices/{device_id}/telemetry/metrics` | tenant | — | — | sí | sí | — | — |
| GET | `/api/v1/ota-releases` | tenant | — | — | — | sí | — | — |
| POST | `/api/v1/ota-releases` | platform | — | — | — | — | — | sí |
| GET | `/api/v1/sessions` | tenant | sí | — | sí | sí | — | — |
| GET | `/api/v1/sessions/{session_id}` | tenant | sí | — | sí | sí | — | — |
| GET | `/api/v1/sessions/{session_id}/log` | tenant | sí | — | sí | sí | — | — |
| GET | `/api/v1/sessions/{session_id}/plan-summary` | tenant | sí | — | sí | sí | — | — |
| GET | `/api/v1/tickets` | tenant | sí | — | sí | sí | — | — |
| POST | `/api/v1/tickets` | tenant | — | — | sí | sí | — | — |
| GET | `/api/v1/tickets/{ticket_id}` | tenant | sí | — | sí | sí | — | — |
| POST | `/api/v1/tickets/{ticket_id}/revoke` | tenant | — | — | sí | sí | — | — |

Las filas de la parte B son las 30 últimas. `POST /device/enroll` y `POST /device/token` son
públicas porque la credencial va en el cuerpo (token de un solo uso o aserción firmada); se
validan en el servicio.

Además de la matriz: las rutas de *tenant* exigen un token de persona con `tenant_id` de un
*tenant* activo; las de mesa, un token del emisor de mesas; un rol que el emisor no puede
conceder (por ejemplo `device` en un token de persona) se ignora.

## Cómo añadir un módulo (guía para la parte B)

1. Crear `src/starkpel_cp/<modulo>/` con `models.py` (tablas que heredan `TenantOwned, Base` si
   son datos de un *tenant*; `row_version` con `version_id_col` si admiten escrituras
   concurrentes), `schemas.py`, `service.py` (funciones que reciben `TenantContext`) y
   `router.py`.
2. Importar las tablas en `starkpel_cp/models.py` y generar la migración:
   `STARKPEL_CP_DATABASE_URL=sqlite:///tmp.db alembic revision --autogenerate -m "..."`; revisar
   el archivo (tipos `sa.DateTime()` en lugar de `UTCDateTime`).
3. Añadir una fila por ruta en `PERMISSIONS` (con `action`, `resource` y `resource_param` para
   que los rechazos se auditen). Sin fila, la ruta responde 500 y la prueba de la matriz falla.
4. Montar el router: añadirlo a `api/v1.py` o pasarlo en `create_app(extra_routers=[...])`.
5. En los routers: `ctx: TenantContext = Depends(tenant_context)`, `uow: UnitOfWork =
   Depends(get_uow)`, cuerpo con `Depends(json_body(Modelo))` y `openapi_extra=
   json_request_doc(Modelo)`; `require_if_match` en escrituras; `idempotency_for` en creaciones;
   `uow.commit()` explícito al final.
6. Regenerar `contracts/openapi.json` (`python scripts/export_openapi.py`).

## Puntos de extensión para la parte B

La parte B los registra en `main.install_part_b`: `on_case_withdrawn`, `on_case_archived`,
`before_case_deleted`, `device_bundle_access` (regla «asignado a esta mesa») y
`device_checks` (mesa existente y activa), y añade el emisor de tokens de mesa al verificador.
`build_container()` crea lo mismo que la aplicación para el puente MQTT.

| Punto | Para qué |
|---|---|
| `Hooks.on_case_withdrawn`, `Hooks.on_case_archived` | Quitar el caso de `desired.cases`, revocar boletos, bloquear sesiones (misma transacción; una excepción aborta la operación). |
| `Hooks.before_case_deleted` | Rechazar la eliminación con boletos vigentes o asignaciones. |
| `Hooks.on_bundle_registered` | Reaccionar a un paquete vigente nuevo. |
| `Hooks.device_bundle_access` | Sustituir la regla provisional de descarga por «asignado a esta mesa». |
| `Hooks.device_checks` | Comprobar que la mesa existe y está activa antes de cualquier ruta de mesa. |
| `cases.service.mark_published(ctx, case)` | `clinically_approved → published` al asignar la primera mesa (exige aprobación del paquete vigente). |
| `cases.service.current_approval`, `current_bundle`, `get_case` | Lecturas para boletos y sombra. |
| `JwtVerifier.add_issuer(TrustedIssuer(..., kind="device"))` | Confiar en el emisor de tokens de mesa que la parte B controle (o configurarlo con `DEVICE_TOKEN_*`). |
| `crypto.seal_envelope` / `open_envelope` | Sobres firmados del contrato (boletos), probados con los vectores de `contracts/vectors`. |
| `security.users.known_user(repo, user_id)` | Saber si un `user_id` ha usado el *tenant* (para boletos dirigidos a personas). |
| `retention.service.retry_pending(...)` | Tarea periódica que termine borrados físicos pendientes. |
| `create_app(extra_routers=..., hooks=..., storage=..., clock=...)` | Montaje y pruebas. |
| `fastapi.routing.iter_route_contexts(app.routes)` | FastAPI 0.168 anida los routers incluidos; así se recorren las rutas efectivas (lo usa la prueba de la matriz). |
