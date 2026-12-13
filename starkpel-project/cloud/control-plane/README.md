# Plano de control (partes A y B)

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

## Propósito

Servicio HTTP (FastAPI) y puente MQTT del plano de control descrito en
[`docs/09-nube.md`](../../docs/09-nube.md).

- **Parte A** (base, casos y paquetes): configuración, base de datos, autenticación, aislamiento
  de *tenants*, auditoría encadenada por *hash*, almacenamiento, claves de firma de paquetes,
  casos, paquetes y retención. Casos de uso UC-04, UC-05, UC-06, UC-09, UC-34, UC-35, UC-36 y
  UC-37.
- **Parte B** (flota y sesiones): registro y enrolamiento de mesas con su CA por *tenant*
  (UC-20), credencial de mesa por prueba de posesión, revocación (UC-29), sombra
  `desired`/`reported` y publicación de casos en mesas (UC-07, UC-09 completo), comandos,
  boletos de ensayo firmados (UC-10, UC-11), recepción y verificación de registros de sesión
  (UC-31 a UC-33), telemetría y alertas (UC-28, UC-30), puente MQTT y OTA mínima (UC-27).

La estructura interna, los flujos (Mermaid) y la matriz de permisos completa están en
[ARCHITECTURE.md](ARCHITECTURE.md).

## Construir y probar

Requisitos: Python 3.13 y `uv`.

```bash
cd cloud/control-plane
uv venv .venv
uv pip install --python .venv/bin/python -e ".[dev]"
.venv/bin/python -m pytest          # pruebas (sin red, sin puertos fijos)
.venv/bin/ruff check .              # estilo y reglas de seguridad
```

Extras opcionales: `server` (uvicorn) y `postgres` (psycopg).

Migraciones y arranque (desarrollo):

```bash
export STARKPEL_CP_DATABASE_URL=sqlite:///./cp.db
.venv/bin/alembic upgrade head
# variables obligatorias: emisor, audiencia y JWKS del proveedor de identidad, almacenamiento
export STARKPEL_CP_JWT_ISSUER=https://idp.example.invalid/realms/demo
export STARKPEL_CP_JWT_AUDIENCE=starkpel-control-plane
export STARKPEL_CP_JWT_JWKS_FILE=./jwks.json
export STARKPEL_CP_STORAGE_LOCAL_ROOT=./objects
# parte B: proveedor de claves de desarrollo (CA de mesas, boletos, tokens de mesa, OTA)
export STARKPEL_CP_KEY_PROVIDER_LOCAL_DIR=./keys     # se crea con permisos 0700, claves 0600
.venv/bin/uvicorn --factory starkpel_cp.main:create_app
```

Puente MQTT (proceso aparte, mismas variables y misma base de datos):

```bash
export STARKPEL_CP_MQTT_HOST=127.0.0.1 STARKPEL_CP_MQTT_PORT=1883
# broker de desarrollo: cualquier broker MQTT 3.1.1 en local, por ejemplo el de amqtt (extra
# dev): .venv/bin/amqtt -c broker.yaml  (configuración: documentación de amqtt; sin TLS ni ACL)
.venv/bin/python -m starkpel_cp.bridge
```

El puente se suscribe exactamente a los cinco filtros que la ACL del contrato le concede
(`contracts/specs/mqtt-topics.md`, sección 4: `presence`, `state/reported`, `telemetry/#`,
`events` y `cmd/res/+` bajo `starkpel/v1/+/devices/+/`), aplica lo que llega y publica la cola de
salida (*outbox*). Si el broker rechaza alguna suscripción, lo registra como error y no se da por
suscrito. Se detiene de forma ordenada con `SIGTERM` o `Ctrl+C`. En producción el broker
debe exigir TLS mutuo con el certificado de mesa y una ACL por mesa (ver Límites).

OpenAPI: `python scripts/export_openapi.py` escribe `contracts/openapi.json` (el único archivo
de `contracts/` que escribe este componente); `--check` falla si está desactualizado, y la
prueba `tests/test_openapi.py` hace lo mismo. Cada operación lleva su regla de permisos
(`x-starkpel-scope`, `x-starkpel-roles`). La aplicación no publica el esquema ni `/docs` sin
autenticación.

## Configuración

Variables de entorno con prefijo `STARKPEL_CP_` (`starkpel_cp/config.py`). Las principales:

| Variable | Uso |
|---|---|
| `DATABASE_URL` | URL de SQLAlchemy. SQLite en pruebas y desarrollo, PostgreSQL en producción. Sin funciones propias de un motor. |
| `JWT_ISSUER`, `JWT_AUDIENCE` | Emisor y audiencia exigidos en los tokens de personas. |
| `JWT_JWKS` o `JWT_JWKS_FILE` | Claves públicas del proveedor de identidad. Cada JWK necesita `kid` y `alg`; se rechazan JWK simétricas (`oct`) y con material privado. |
| `JWT_ALGORITHMS` | Algoritmos permitidos; solo asimétricos (`RS*`, `PS*`, `ES*`, `EdDSA`). `none` y `HS*` se rechazan al arrancar. |
| `JWT_LEEWAY_S` | Tolerancia de reloj para `exp`/`nbf` (30 s por defecto). |
| `DEVICE_TOKEN_ISSUER`, `DEVICE_TOKEN_AUDIENCE`, `DEVICE_TOKEN_JWKS[_FILE]` | Emisor de los tokens de mesa (lo provee la parte B). Opcional. |
| `STORAGE_BACKEND` | `local` (`STORAGE_LOCAL_ROOT`) o `s3` (`S3_BUCKET`, `S3_PREFIX`, `S3_ENDPOINT_URL`, `S3_REGION`). |
| `BUNDLE_MAX_UPLOAD_BYTES`, `BUNDLE_MAX_ENTRIES`, `BUNDLE_MAX_MANIFEST_BYTES` | Límites de subida. |
| `TEMP_DIR` | Área temporal privada para las subidas. |
| `KEY_PROVIDER_LOCAL_DIR` | Parte B. Directorio del proveedor de claves de desarrollo (`keys/provider.py`). Sin él, enrolamiento, boletos, tokens de mesa y OTA responden `503`. |
| `DEVICE_ACCESS_TOKEN_TTL_S`, `DEVICE_ASSERTION_MAX_LIFETIME_S` | Vida del token de acceso de mesa (600 s) y de la aserción de la mesa (120 s como máximo). |
| `DEVICE_CERTIFICATE_VALIDITY_DAYS`, `DEVICE_CA_VALIDITY_DAYS`, `ENROLLMENT_TOKEN_TTL_S` | Certificado de mesa (180 días), CA de mesas (10 años), token de enrolamiento (24 h). |
| `COMMAND_DEFAULT_TTL_S`, `COMMAND_MAX_TTL_S`, `COMMAND_NO_RESPONSE_GRACE_S` | Caducidad de comandos (300 s, máximo 1 día) y margen antes de `no_response` (60 s). |
| `SESSION_LOG_MAX_BYTES` | Tamaño máximo de un registro de sesión (64 MiB). |
| `LATENCY_TARGET_P95_US`, `LATENCY_ALERT_WINDOWS` | Umbral del p95 de `ingress_to_frame_emit` (10 000 µs) y ventanas seguidas para abrir o cerrar la alerta (3). |
| `PRESENCE_ALERT_AFTER_S`, `PERIPHERAL_ALERT_AFTER_S` | Desconexión inesperada (900 s) y periférico caído (60 s) antes de abrir la alerta. |
| `MQTT_HOST`, `MQTT_PORT`, `MQTT_CLIENT_ID`, `MQTT_KEEPALIVE_S`, `MQTT_TLS_CA_FILE`, `MQTT_TLS_CERT_FILE`, `MQTT_TLS_KEY_FILE` | Conexión del puente al broker (TLS si se da la CA). |
| `BRIDGE_TICK_S`, `BRIDGE_MAINTENANCE_S` | Ciclo del hilo de trabajo del puente (1 s) y de la tarea periódica (caducidad de comandos, alertas, poda de `desired`; 5 s). |

Límites por defecto, todos **objetivo de diseño provisional** (no medidos): subida de paquete
256 MiB, 300 entradas por archivo tar, `manifest.json` de 4 MiB, cuerpo JSON de 256 KiB,
validez de boleto 72 h por defecto y 7 días como máximo (RNF-45). Todos los valores de la parte B
de la tabla anterior son también **objetivo de diseño provisional**.

## API (resumen)

Todas las rutas de negocio están bajo `/api/v1`; las sondas `GET /healthz` y `GET /readyz`
(base de datos y almacenamiento) son públicas. El contrato completo es `contracts/openapi.json`
y la matriz de permisos está en [ARCHITECTURE.md](ARCHITECTURE.md#matriz-de-permisos).

| Grupo | Rutas |
|---|---|
| *Tenants* (`platform_admin`) | `POST/GET /tenants`, `GET/PATCH /tenants/{tenant_id}` |
| *Tenant* propio | `GET /tenant`, `PATCH /tenant/policy` |
| Claves de firma | `GET/POST /signing-keys`, `GET /signing-keys/{key_id}`, `POST /signing-keys/{key_id}/revoke` |
| Casos | `POST/GET /cases`, `GET/PATCH/DELETE /cases/{case_id}`, `POST /cases/{case_id}/source`, `GET /cases/{case_id}/transitions`, `POST/GET /cases/{case_id}/qc-reviews`, `POST/GET /cases/{case_id}/approvals`, `POST /cases/{case_id}/withdraw`, `POST /cases/{case_id}/archive` |
| Paquetes | `POST/GET /cases/{case_id}/bundles`, `GET /bundles/{sha}`, `GET /bundles/{sha}/manifest.json`, `.../manifest.sig`, `.../blobs/{name}.bin` |
| Mesas (token de mesa) | `GET /device/bundles/{sha}/manifest.json`, `.../manifest.sig`, `.../blobs/{name}.bin`, `PUT /device/sessions/{session_id}/log` |
| Mesas (públicas) | `POST /device/enroll` (token de un solo uso + CSR), `POST /device/token` (aserción firmada → token de acceso) |
| Flota | `POST/GET /devices`, `GET /devices/{device_id}`, `POST /devices/{device_id}/enrollment-tokens`, `POST /devices/{device_id}/revoke` |
| Sombra y publicación | `GET /devices/{device_id}/shadow`, `PATCH /devices/{device_id}/shadow/desired`, `GET/POST /devices/{device_id}/cases`, `DELETE /devices/{device_id}/cases/{case_id}` |
| Comandos | `POST/GET /devices/{device_id}/commands`, `GET /devices/{device_id}/commands/{cmd_id}` |
| Boletos | `POST/GET /tickets`, `GET /tickets/{ticket_id}`, `POST /tickets/{ticket_id}/revoke` |
| Sesiones | `GET /sessions`, `GET /sessions/{session_id}`, `GET /sessions/{session_id}/plan-summary`, `GET /sessions/{session_id}/log` |
| Telemetría y alertas | `GET /devices/{device_id}/telemetry/metrics`, `.../telemetry/latency`, `GET /devices/{device_id}/events`, `GET /alerts` |
| OTA | `POST /ota-releases` (`platform_admin`), `GET /ota-releases` (`tenant_admin`) |
| Auditoría y retención | `GET /audit/events`, `GET /audit/verify`, `GET /deletions` |

Convenciones comunes:

- **Errores** en `application/problem+json`: `type` = `urn:starkpel:problem:<code>`, `title`,
  `status`, `code` estable, `detail`, `request_id` y extensiones (`current_state` en una
  transición inválida, `pointer` en una constancia inválida). Los valores enviados por el
  cliente no se repiten en los errores.
- **Recurso de otro *tenant*** → `404 not_found`, idéntico a un recurso inexistente.
- **Bloqueo optimista**: las lecturas devuelven `ETag: "<row_version>"`; toda escritura sobre un
  recurso existente exige `If-Match` (`428` sin cabecera, `412` si cambió). Dos escrituras
  concurrentes que superan la comprobación se resuelven con la versión de fila (`409
  concurrent_modification`).
- **Idempotencia**: las creaciones (`POST` que devuelven `201`) aceptan `Idempotency-Key`; la
  misma clave con el mismo cuerpo devuelve la primera respuesta (`Idempotent-Replayed: true`),
  con otro cuerpo da `422 idempotency_key_reused`. La clave pertenece a quien llama.
- **Paginación por cursor**: `limit` (1–200, 50 por defecto) y `cursor` opaco; la respuesta trae
  `next_cursor` (`null` en la última página). Un cursor de otra lista da `400 invalid_cursor`.
- **Cuerpos JSON estrictos**: sin claves duplicadas, sin `NaN`, sin BOM (`400 malformed_json`);
  campos desconocidos → `422`.

## Subida de paquetes

Formato elegido (la propuesta de `docs/09-nube.md`, sección 4.1): **un tar POSIX sin comprimir**
enviado como cuerpo con `Content-Type: application/x-tar`, con `manifest.json`, `manifest.sig` y
`blobs/<nombre>.bin`. Se aceptan un prefijo `./` y una entrada de directorio `blobs/`. El cuerpo
se escribe en un área temporal privada con límite de tamaño; ningún miembro se extrae con
`tarfile.extract`: cada archivo regular se copia, con un nombre que pone el servidor, después de
validar su ruta.

Orden de verificación y códigos (se detiene en el primero que falla; `422` salvo indicación):

| # | Comprobación | Código |
|---|---|---|
| 0 | Estado del caso admite un paquete (`deidentified`, `modeled`, `qc_passed`, `clinically_approved`, `withdrawn`) | `409 invalid_transition` |
| 1 | Tar legible, sin comprimir, completo (con marca de fin) | `archive_invalid` |
| 1 | Rutas absolutas, `\`, `..`, `.` o segmentos vacíos | `archive_path_rejected` |
| 1 | Enlaces simbólicos o duros | `archive_link_rejected` |
| 1 | Dispositivos, FIFO, archivos dispersos | `archive_entry_type_rejected` |
| 1 | Entradas que no son `manifest.json`, `manifest.sig` o `blobs/*.bin`; otros directorios | `archive_unexpected_entry` |
| 1 | Entrada repetida | `archive_duplicate_entry` |
| 1 | Demasiadas entradas / demasiados bytes | `archive_too_many_entries` / `413 archive_too_large` |
| 2 | `manifest.json` presente, JSON estricto, objeto | `manifest_invalid` |
| 3 | `bundle_format` = 1 | `unsupported_format` |
| 4 | `signing.key_id` registrada **en el *tenant* de quien sube** | `unknown_key` |
| 4 | La clave está revocada | `key_revoked` |
| 5 | `manifest.sig` de 64 bytes que verifica sobre los bytes exactos | `signature_invalid` |
| 6 | Constancia presente si `source.kind` = `deidentified_study` | `deid_attestation_missing` |
| 7 | Esquema `case-manifest` | `manifest_invalid` |
| 8 | Restricciones cruzadas, grupo A del contrato | `manifest_invalid` |
| 9 | Ningún blob sin declarar en el tar | `archive_unexpected_entry` |
| 9 | Cada blob existe, con `byte_length` y `sha256` | `hash_mismatch` |
| 10 | Contenido de los blobs, grupo B (finitos, índices, tetraedros positivos...) | `manifest_invalid` |
| 11 | `case_id` del manifiesto = el del caso | `case_mismatch` |
| 11 | `source.kind` y constancia iguales a los registrados en el caso | `source_mismatch` / `attestation_mismatch` |
| 11 | El paquete ya existe / `case_version` no supera a las anteriores | `409 bundle_exists` / `409 case_version_not_increasing` |

Si todo pasa, los objetos se guardan bajo `tenants/{tenant_id}/bundles/{manifest_sha256}/` y,
en la misma transacción, el paquete pasa a ser el vigente, el caso vuelve a `modeled` y el control
de calidad y la aprobación anteriores dejan de contar (RC-21). Si la transacción no se confirma,
se borran los objetos que esta subida creó. Cada rechazo queda auditado con su código.

## Parte B: mesas, sombra, comandos, boletos, sesiones y telemetría

Los flujos de enrolamiento, publicación de un caso y una sesión, en Mermaid, están en
[ARCHITECTURE.md](ARCHITECTURE.md#parte-b-flujos).

### Enrolamiento y credencial de mesa

1. Un `tenant_admin` registra la mesa (`POST /devices`, `device_id` válido como nivel de tema
   MQTT) y pide un token de enrolamiento (`POST /devices/{id}/enrollment-tokens`). El token
   (`spe1.<tenant>.<id>.<secreto>`) se muestra una vez (`Cache-Control: no-store`); se guarda
   solo su SHA-256.
2. La mesa genera su clave y envía `POST /device/enroll` con el token y una CSR. Un token
   desconocido, usado, caducado, de otro *tenant* o de una mesa revocada responde siempre el
   mismo `401 invalid_enrollment_token` (el motivo queda en la auditoría). Con token válido, la
   CSR se rechaza con `422` sin consumir el token: `csr_invalid` (ilegible o firma inválida),
   `weak_key` (solo ECDSA P-256/P-384, Ed25519 o RSA ≥ 3072) y `csr_subject_mismatch` (sujeto
   distinto de `CN=<device_id>, O=<tenant_id>` o un SAN distinto del de la mesa). El token se
   consume en el primer enrolamiento correcto.
3. La CA de mesas **de ese *tenant*** (ECDSA P-256, `pathlen=0`, clave en el proveedor de claves)
   firma un certificado con sujeto fijado por el servidor, SAN URI
   `urn:starkpel:tenant:<tenant>:device:<device>`, `clientAuth` y validez de 180 días. La
   respuesta trae el certificado, la cadena de CA, el almacén de confianza (claves de paquetes,
   de boletos y de OTA con su uso), el prefijo de temas MQTT y los datos del punto de token.
   Un reenrolamiento revoca el certificado anterior.
4. Para HTTP la mesa firma una aserción JWT corta (≤ 120 s, `x5t#S256` del certificado, `jti` de
   un solo uso) y la cambia en `POST /device/token` por un token `EdDSA` de 600 s con rol
   `device`. Una mesa revocada no obtiene token y sus tokens vigentes dejan de servir (se
   comprueba el estado de la mesa en cada petición).

### Sombra, publicación y OTA

- `desired` (`shadow-desired/1`) se recalcula en el servidor y su `version` solo crece: casos
  asignados (`POST /devices/{id}/cases` exige caso `clinically_approved` o `published` con el
  paquete vigente aprobado; el primer caso asignado pasa a `published`), boletos vigentes,
  boletos revocados aún no caducados, casos retirados, calidad de simulación, periodo de
  telemetría y versión de software objetivo.
- `reported` lo escribe solo el puente; `GET /devices/{id}/shadow` devuelve ambos y la lista de
  diferencias pendientes.
- Cada versión de `desired` se publica retenida por el *outbox*; la retirada o el archivo de un
  caso lo quitan de las mesas y revocan sus boletos en la misma transacción.
- OTA: `POST /ota-releases` firma con la clave de plataforma un `ota-manifest` por versión y canal
  (artefactos solo `https`). `PATCH .../shadow/desired` con `software_target_version` exige una
  versión registrada del canal; el comando `start_ota` acepta `{"release_id"}` y envía el sobre
  firmado.

### Comandos

`POST /devices/{id}/commands` (`tenant_admin`) crea un `cmd_id`, valida contra
`command-request`, fija `expires_at` y deja el mensaje en el *outbox* (`cmd/req/{cmd_id}`, no
retenido). Estados: `pending` → `accepted` → `succeeded`/`failed`, o `rejected`/`expired` según
la mesa; la nube añade `no_response` (sin respuesta terminal pasado `expires_at` + margen) y
`cancelled` (mesa revocada). Una respuesta fuera de orden se ignora y se cuenta.

### Boletos de ensayo

`POST /tickets` (`case_engineer`, `tenant_admin`) emite un sobre firmado (`rehearsal-ticket`) con
la clave Ed25519 del *tenant* custodiada en el proveedor de claves. Exige caso `published`
asignado a la mesa y usuarios que existen en el *tenant*; la ventana es de 72 h por defecto y 7
días como máximo (política del *tenant*), con `not_before` como mucho 5 min en el pasado. La
revocación es definitiva y llega a la mesa por `desired.revoked_ticket_ids` hasta la caducidad
del boleto.

### Registros de sesión

La mesa sube el archivo con `PUT /device/sessions/{session_id}/log` (`application/x-ndjson`),
leído en streaming con límite de tamaño. La cadena se verifica exactamente como
`contracts/specs/session-log.md` §7 (los 25 casos de los vectores pasan):

| Veredicto | Respuesta | Estado guardado |
|---|---|---|
| `broken` | `422 log_broken` (con `first_broken_seq`), no se guarda | — |
| `invalid` | `422 log_invalid` (con `reason` y `line`), no se guarda | — |
| `incomplete` (cola truncada) | `201` | `verified_incomplete` (marcado) |
| `complete` | `201` | `awaiting_anchor`, `verified` si coincide con el ancla `session_ended`, `discrepant` si no |

Además: el registro debe ser de la mesa del token (`session_start.data.device` igual a su
*tenant* y mesa; si no, `422 log_device_mismatch`); el mismo `session_id` con los mismos bytes
devuelve `200` con el resultado original y con otros bytes `409 session_conflict`. Los registros
con errores de esquema (incluida una fecha que no existe, como el 30 de febrero) se guardan sin
interpretar (sin resumen ni campos de índice derivados), con la marca `schema_errors`; nunca
provocan un error 500. Una sesión sin boleto, con
`case_signature_verified` distinto de `true` o con un boleto que este *tenant* no emitió para esa
mesa y ese paquete (mismo `case_id`, `case_version` y `manifest_sha256` que declara el registro;
marca `ticket_unrecognised`) es de desarrollo y queda marcada y auditada. Todas las lecturas de
datos de sesiones se auditan: listado (`session.list`), ficha (`session.read`), resumen
(`session.read_summary`) y descarga (`session.download`).
El resumen del plan (`/plan-summary`) contiene
herramientas, herramientas destructivas armadas, acciones aplicadas, rechazadas y deshechas,
plan inicial y final, medidas y anotaciones finales, avisos del supervisor, riesgos con su
reconocimiento, operadores y lo extirpado (`removed_tet_count` de `state_hash` y la métrica
`sim.removed_volume` en mm³, si existe).

### Telemetría y alertas

Las métricas, las ventanas de latencia y los eventos se guardan en tablas relacionales con clave
única `(mesa, boot_id, seq)`. Reglas de alerta (todas **objetivo de diseño provisional**,
configurables):

| Alerta | Abre | Cierra |
|---|---|---|
| `presence` | `offline` por `connection_lost` durante más de 900 s | `online` o apagado ordenado |
| `peripheral` | `peripheral.connected = false` o alarma `peripheral_lost` activa durante más de 60 s | periférico conectado y alarma despejada |
| `latency` | 3 ventanas seguidas **en sesión** con p95 de `ingress_to_frame_emit` > 10 000 µs | 3 ventanas seguidas dentro del umbral (o fuera de sesión) |

Las aperturas y cierres se auditan (`alert.open`, `alert.close`); la evaluación por tiempo la
hace la tarea periódica del puente. Revocar una mesa cierra sus alertas abiertas y la evaluación
periódica ya no la considera.

### Puente MQTT (`starkpel_cp.bridge`)

- Valida tema, JSON estricto, esquema del sobre y del dato, y que `tenant_id`/`device_id` del
  sobre coincidan con el tema; la mesa debe existir, estar activa y su *tenant* activo. Lo que no
  pasa se descarta y se cuenta (`Ingestor.counters`, motivo en el registro).
- Duplicados por `(tenant, mesa, boot_id, seq)` en memoria y por clave única en las tablas.
- Publica `state/desired` (retenido) y `cmd/req/{cmd_id}` desde el *outbox*; una fila pasa a
  `published` solo tras el acuse QoS 1. Sin broker, las filas esperan y se reenvían al
  reconectar (reconexión de paho, 1 a 30 s).
- Un hilo de red que solo encola y un hilo de trabajo que hace todo el trabajo de base de datos
  y las publicaciones.

## Decisiones

- **Monolito modular** con un módulo por agregado (`tenancy`, `keys`, `cases`, `bundles`,
  `retention`, `audit`) y un router fino por módulo; reglas en los servicios. Ver
  [ARCHITECTURE.md](ARCHITECTURE.md).
- **Aislamiento en tres capas**: el *tenant* sale solo del token; la sesión de base de datos queda
  ligada a ese *tenant* y un guardián de SQLAlchemy añade el filtro a toda consulta, carga,
  `UPDATE` y `DELETE` de tablas del *tenant* y rechaza escrituras de otro *tenant* o sin ámbito;
  los servicios usan un repositorio ligado al *tenant*. Un `platform_admin` gestiona *tenants*
  pero no tiene ámbito de *tenant*, así que no puede leer datos clínicos.
- **Matriz de permisos en un solo lugar** (`security/permissions.py`), aplicada por una
  dependencia global antes de leer el cuerpo; una ruta sin regla se rechaza (falla cerrada) y una
  prueba recorre todas las rutas. Las denegaciones por rol se auditan (EC-3, RNF-14).
- **Cuatro ojos** (`modeled → qc_passed`): compara personas (`sub` del token), no roles; quien
  subió el paquete vigente no puede aprobar su control de calidad, aunque tenga los dos roles.
- **Auditoría** solo de adición, con una cadena SHA-256 por *tenant* (`seq`, `prev_hash`,
  `record_hash` sobre un contenido canónico). Registra quién, qué acción, qué recurso, cuándo y
  resultado; nunca títulos, motivos libres ni cuerpos. Se auditan escrituras y lecturas de datos
  de casos y paquetes, y los rechazos (403, 404, 409, 422...) de rutas de *tenant*.
- **Motivo de eliminación** (UC-35) de una lista cerrada (`retention_period_ended`,
  `consent_withdrawn`, `created_in_error`, `data_minimisation`, `other`) para que la auditoría no
  guarde texto libre.
- **Claves de firma**: se registran con el mismo formato que el `.pub.json` del pipeline; se
  rechazan claves de orden pequeño o no canónicas, y un `key_id` de la forma `ed25519-<hex>` debe
  derivar de la clave. La revocación es definitiva. Las claves privadas nunca llegan a la nube.
- **Fechas** siempre en UTC con zona; los identificadores de usuario son el `sub` opaco del token.
- **Parte B**: las claves privadas de la nube (CA de mesas, boletos, token de mesa, OTA) solo
  se usan a través de `KeyProvider` (`keys/provider.py`); la implementación local es de
  desarrollo (archivos 0600 en un directorio 0700, se niega a usar claves con permisos más
  abiertos). Un KMS se conecta implementando la misma interfaz.
- **Outbox transaccional**: toda publicación MQTT nace como fila en la misma transacción que el
  cambio que la causa; el puente la publica después. Así no hay cambios sin mensaje ni mensajes
  sin cambio.
- **Rechazos auditados**: los rechazos de rutas de mesa (registros de sesión) los audita el
  manejador genérico con el código del problema; el detalle (por ejemplo, el `seq` roto) va al
  registro del servicio. Los rechazos de las rutas públicas (`/device/enroll`, `/device/token`)
  se auditan en una transacción propia en el *tenant* indicado por el token o la aserción.

## Interpretaciones de contrato (la opción más segura)

- **Clave de otro *tenant***: `docs/09-nube.md` pide «un error propio». Se responde
  `unknown_key` («no está registrada en este *tenant*»), igual que una clave que nadie registró,
  para no revelar el almacén de confianza de otro *tenant*. Una clave revocada sí tiene código
  propio (`key_revoked`).
- **Constancia ausente**: el contrato la reporta como `manifest_invalid` en el paso de esquema;
  aquí se comprueba justo después de la firma con el código `deid_attestation_missing`, que pide
  el caso de uso (6c, RNF-23).
- El paso 5 del contrato (un `manifest_sha256` esperado) no se aplica a una subida.
- Archivos de `blobs/` que el manifiesto no declara: el runtime los ignora, la nube los rechaza
  (`docs/09-nube.md`, sección 4.1).
- **Volumen extirpado**: el registro de sesión no tiene un campo para él. El resumen usa la
  métrica `sim.removed_volume` (unidad `mm3`) si la mesa la registra; si no, `volume_mm3` es
  `null`. `removed_tet_count` sale del último `state_hash`.
- **Estado `awaiting_anchor`**: el contrato no nombra el estado de un registro completo cuya ancla
  (`session_ended`) aún no ha llegado; no se presenta como verificado hasta que coincide.
- **Estados de comando de la nube**: `no_response` y `cancelled` no son respuestas de la mesa;
  solo existen en la API.
- **`start_ota`**: la API acepta `{"release_id"}` y el servidor construye `{"manifest": sobre}`,
  para que nadie envíe a una mesa un manifiesto que la plataforma no firmó.
- **Suscripciones del puente**: el encargo de la parte B describía una suscripción
  `starkpel/v1/+/devices/+/#`; la ACL del contrato no la concede (un broker que la aplique la
  rechaza), así que el puente usa los cinco filtros de su fila. Si un broker entrega aun así un
  `state/desired` o un `cmd/req`, se cuenta como `echo` y se ignora.
- **Fechas inexistentes**: el patrón `rfc3339_utc` de los esquemas admite, por ejemplo, el 30 de
  febrero. Toda validación contra un esquema del contrato comprueba además que cada cadena con
  forma de marca de tiempo sea una fecha del calendario (palabra clave `calendar_date`): un
  mensaje MQTT así se descarta (`discarded:schema`), un documento firmado es `payload_invalid` y
  un registro de sesión así cuenta en `schema_errors` (se guarda, no se interpreta).
- **Registros de sesión que no validan**: solo se interpretan los registros que validan contra
  `session-log-record`; de los demás solo se lee la cabecera `session_start` para las
  comprobaciones de identidad, sin suponer sus tipos (un `ticket_id` que no es cadena cuenta como
  boleto no reconocido).
- **Canal y versión objetivo**: un cambio de `software_channel` que deja una
  `software_target_version` sin release en el canal nuevo se rechaza (`unknown_release`); hay que
  enviar en la misma petición la versión del canal nuevo o `null`.

## Números

- Pruebas: 247 pasan; dos ejecuciones seguidas tardaron 77,4 s y 84,8 s (**medido en este
  contenedor**: `nproc` = 4, «Intel(R) Xeon(R) Processor», Python 3.13.18, SQLite en disco
  temporal; orden: `.venv/bin/python -m pytest -q -p no:cacheprovider`). Las 4 pruebas del puente
  con broker embebido (de las 5 de `tests/test_bridge.py`) tardan en conjunto 4,4 s
  (`.venv/bin/python -m pytest -q tests/test_bridge.py`). Es el tiempo de la batería, no un
  rendimiento del servicio; varía entre ejecuciones.
- Ningún otro número de este documento es una medida: los umbrales y duraciones son **objetivo de
  diseño provisional**.

## Límites / no implementado

- **Broker**: las pruebas usan amqtt sin TLS ni ACL. No se ha probado un broker de producción ni
  la ACL por mesa (cada certificado solo puede publicar en sus temas). El puente no conoce la
  identidad de quien publica: sin TLS mutuo y sin esa ACL, **cualquier cliente que alcance el
  broker** (no solo una mesa enrolada, y de cualquier *tenant*) puede publicar en los temas de
  cualquier mesa activa con un sobre coherente con el tema, y el puente lo aplica como si viniera
  de ella. El puente solo descarta sobres que no coinciden con el tema y mesas o *tenants* no
  registrados, revocados o suspendidos. La ACL y el TLS mutuo del broker son requisito de
  cualquier despliegue fuera de pruebas.
- amqtt 0.12.2 entrega a un cliente que conecta los mensajes retenidos que casan con las
  suscripciones **de cualquier cliente** del broker: en las pruebas una mesa puede recibir el
  `desired` retenido de otra. Un broker con ACL no lo hace; la
  mesa debe comprobar la identidad del sobre.
- Un solo puente (sin réplicas ni elección de líder). La deduplicación en memoria se pierde al
  reiniciar (queda la clave única de las tablas para series y eventos). Lo que una mesa publica
  con QoS 0 o mientras el puente está caído y el broker no lo guarda, se pierde.
- Si el broker pierde sus mensajes retenidos (reinicio sin persistencia), las mesas no reciben
  `desired` hasta que cambie; el broker de producción debe persistirlos.
- Proveedor de claves: solo la implementación local de desarrollo; KMS sin implementar (solo la
  interfaz). No hay rotación de la CA de mesas ni lista de revocación (CRL/OCSP) para el broker:
  la revocación se impone en la API y en el puente.
- Eliminar un caso borra sus paquetes, revisiones, aprobaciones y transiciones, pero **no** sus
  boletos (el sobre firmado guardado incluye `scope_note` y los usuarios autorizados; siguen
  apareciendo en `GET /tickets`), sus asignaciones y versiones retiradas, ni el índice y el resumen
  de sus sesiones. Borrar un boleto aún no caducado quitaría su identificador de
  `desired.revoked_ticket_ids`; la purga de estos datos queda pendiente de diseño.
- No implementado: `DELETE /sessions/{id}` y el borrado de registros de sesión al eliminar un
  caso (UC-35 los deja en el almacenamiento); la subida de diagnósticos del comando
  `collect_diagnostics` (`PUT /device/diagnostics/{cmd_id}` de `docs/09-nube.md`); la
  distribución de artefactos OTA (solo se registran y firman manifiestos con URL `https`).
- El estado de sesión `deleted` existe en el modelo pero nada lo asigna todavía.
- El primer dispositivo que nombra un `session_id` (con su ancla `session_ended` o con su archivo)
  se queda con él dentro del *tenant*: otra mesa que suba después un registro con ese
  identificador recibe `409 session_conflict`. Los identificadores son UUID aleatorios de la mesa;
  no hay recuperación si uno se filtra.
- El archivo de un registro se escribe en el almacenamiento antes de confirmar la transacción; si
  la confirmación falla, el objeto queda sin índice. Un reintento con los mismos bytes lo reutiliza
  (escritura idempotente); uno con bytes distintos para el mismo `session_id` falla.
- La subida de paquetes es síncrona y verifica en memoria los blobs uno a uno (numpy); no hay
  subida reanudable ni por partes.
- El borrado físico pendiente (almacenamiento caído) se reintenta con
  `retention.service.retry_pending`, pero ninguna tarea periódica lo llama. Las copias de
  seguridad no se purgan (UC-35, 4b).
- En S3 la escritura «solo si no existe» es `HEAD` + `PUT` (no atómica). Si una subida falla
  después de guardar objetos y antes de confirmar, los borra; si el borrado también falla, quedan
  objetos huérfanos (se registra un aviso).
- No hay límite de peticiones, ni rotación automática de JWKS (se leen al arrancar).
- Solo se ha probado con SQLite; PostgreSQL no se ha probado en este contenedor. El almacenamiento
  S3 solo se ha probado contra el simulador en proceso `moto`, no contra un servicio S3 real.
- `HEAD` y `OPTIONS` no están soportados (405).
