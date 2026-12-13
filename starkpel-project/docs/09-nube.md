# 09 · Nube

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

El lado de la nube de STARKPEL: el plano de control (`cloud/control-plane/`), su puente MQTT, el
pipeline de preparación de casos (`cloud/pipeline/`, que **corre en el hospital**) y el
despliegue de referencia (`deploy/`).

## Cómo leer este documento

- **Estado: «Planificado».** Nada de lo descrito se afirma como implementado.
- La nube **administra**; no participa en el lazo de tiempo real
  ([ADR-001](adr/ADR-001-tiempo-real-en-el-borde.md)). Una caída de la nube no impide ensayar
  con casos y boletos ya sincronizados.
- Las rutas HTTP y los nombres de módulos son la **propuesta** de este documento. La referencia
  definitiva de la API es el OpenAPI que el plano de control exporta a `contracts/openapi.json`
  (lo genera ese componente; no existía al escribir este documento), y la de la matriz de
  permisos es su única declaración en el código.
- Las cifras son objetivos de diseño provisionales **[P]**. El despliegue **no se ejecutó en el
  entorno de construcción**: allí no hay Docker, `kubectl` ni un clúster.
- No se copian esquemas: se enlaza `contracts/`.

## 1. Procesos

| Proceso | Arranque | Qué hace | Réplicas en v0.1 |
|---|---|---|---|
| **API** | Aplicación FastAPI del paquete `starkpel_cp` | Atiende HTTP: personas (JWT del proveedor de identidad) y mesas (token de dispositivo) | Varias; no guarda estado en memoria |
| **Puente MQTT** | `starkpel_cp.bridge`, mismo código de dominio | Ingiere lo que publican las mesas; publica sombra deseada y comandos desde la tabla de salida; evalúa alertas en un temporizador | **Una** (ver 5.3) |
| Migraciones | Alembic | Crea y actualiza el esquema | Trabajo puntual antes de arrancar |

No hay un tercer proceso de trabajos diferidos en v0.1: el registro de sesión se verifica al
recibirlo y el borrado físico pendiente se reintenta desde el temporizador del puente. El
análisis de nube proponía un proceso `worker` aparte; se deja como evolución cuando el volumen lo
justifique ([ADR-003](adr/ADR-003-monolito-modular.md)).

## 2. Módulos del plano de control

Cada módulo tiene modelos, esquemas de entrada y salida, un servicio con las reglas y un
enrutador HTTP delgado. Un módulo usa a otro solo a través de su servicio.

| Módulo | Responsabilidad | Reglas que custodia |
|---|---|---|
| `config` | Configuración por variables de entorno | Ningún secreto con valor por defecto |
| `db` | Motor, sesión, base declarativa, migraciones | Nada específico de un motor: SQLite en pruebas, PostgreSQL en producción |
| `security` | Verificación de JWT, roles, matriz de permisos, token de dispositivo, referencia de usuarios | Algoritmos asimétricos fijados por configuración; nunca `none`; se validan `exp`, `nbf`, `iss`, `aud`; ningún endpoint sin regla explícita |
| `tenancy` | Repositorios ligados al *tenant* | Ninguna consulta de datos de *tenant* sin su filtro; recurso ajeno = 404 |
| `audit` | Registro solo-anexar con cadena de *hashes* por *tenant* | Escrituras auditadas en la misma transacción; lecturas de casos y sesiones auditadas |
| `storage` | Interfaz de almacén de objetos: sistema de archivos local y compatible con S3 | Claves derivadas de identificadores validados; sin recorrido de rutas |
| `keys` | Claves públicas de firma de paquetes; proveedor de claves para la CA de dispositivos y la firma de boletos | Las claves privadas de paquetes no llegan nunca; las de la nube no salen del proveedor |
| `cases` | Casos, transiciones, control de calidad, aprobación, retirada | Máquina de estados de [06, sección 4.1](06-modelo-de-dominio.md#41-caso) |
| `bundles` | Subida, verificación, almacenamiento y descarga de paquetes | Verificación completa antes de almacenar; inmutabilidad |
| `devices` | Registro, alta con CSR, certificados, revocación | Token de un solo uso; sujeto fijado por la nube |
| `shadow` | Estado deseado y reportado; asignación de casos | `desired.version` creciente; `desired.cases` derivado de las asignaciones |
| `commands` | Creación, caducidad y seguimiento de comandos | Catálogo cerrado del contrato |
| `tickets` | Emisión, listado y revocación de boletos | Solo para casos publicados y asignados; ventana acotada |
| `sessions` | Recepción, verificación, índice y resumen del plan | Cadena íntegra o rechazo; el archivo original no se modifica |
| `telemetry` | Series de métricas y latencia; eventos; alertas | Umbrales configurables y rotulados como provisionales |
| `retention` | Eliminación a petición y su constancia | Borrado lógico inmediato; físico acotado; constancia sin contenido |
| `outbox` | Tabla de salida hacia MQTT | Se escribe en la transacción que origina el cambio |
| `bridge` | Cliente MQTT | Sin reglas propias: valida y llama a los servicios |

Convenciones de la API:

- Prefijo `/api/v1`. `GET /healthz` (vivo) y `GET /readyz` (base de datos y almacén accesibles),
  fuera del prefijo y sin autenticación.
- Errores uniformes como `application/problem+json`, con un código estable legible por máquina.
- Paginación por cursor. Creaciones idempotentes con cabecera de clave de idempotencia (EC-6).
- Bloqueo optimista en las escrituras: versión de fila expuesta como `ETag` (EC-4).
- Un recurso de otro *tenant* responde 404, no 403 (EC-2).

## 3. Superficie de la API

Roles: `SU` `surgeon`, `IS` `imaging_specialist`, `CE` `case_engineer`, `TA` `tenant_admin`,
`PA` `platform_admin`, `DV` `device`. «Tenant» abrevia `SU`, `IS`, `CE`, `TA`.

**Decisión de arquitectura.** Esta tabla es la propuesta de matriz de permisos que
[01](01-casos-de-uso.md) dejó pendiente (UC-07, UC-08). Las filas de control de calidad,
aprobación y retirada son vinculantes; las demás pueden ajustarse en el código, que es donde se
declara y se prueba la matriz.

| Recurso | Operación (ruta bajo `/api/v1`) | Roles | Caso de uso |
|---|---|---|---|
| *Tenants* | `POST /tenants`, `GET /tenants`, `PATCH /tenants/{id}` (la baja de un *tenant* es posterior a v0.1) | `PA` | UC-37 |
| Claves de firma | `POST /signing-keys`, `POST /signing-keys/{key_id}/revoke` | `TA` | UC-36 |
| | `GET /signing-keys` | Tenant | UC-36 |
| Casos | `POST /cases`, `POST /cases/{id}/source` | `CE`, `IS` | UC-04 |
| | `GET /cases`, `GET /cases/{id}`, `GET /cases/{id}/transitions` | Tenant | UC-05, UC-06 |
| Paquetes | `POST /cases/{id}/bundles` (subida) | `CE`, `IS` | UC-04 |
| | `GET /cases/{id}/bundles`, `GET /bundles/{manifest_sha256}` y su contenido | Tenant | UC-05, UC-06 |
| Control de calidad | `POST /cases/{id}/qc-reviews` | `IS`, `CE`; nunca quien subió el paquete | UC-05 |
| Aprobación | `POST /cases/{id}/approvals` | `SU` | UC-06 |
| Retirada | `POST /cases/{id}/withdraw` | `SU`, `TA` | UC-09 |
| Archivo | `POST /cases/{id}/archive` | `TA` | UC-09 |
| Eliminación | `DELETE /cases/{id}`, `DELETE /sessions/{id}` | `TA` | UC-35 |
| Mesas | `POST /devices`, `POST /devices/{id}/enrollment-tokens`, `POST /devices/{id}/revoke` | `TA` | UC-20, UC-29 |
| | `GET /devices`, `GET /devices/{id}`, `GET /devices/{id}/shadow` | `TA`, `CE` | UC-26 |
| Sombra | `PATCH /devices/{id}/shadow/desired` (calidad, período, software) | `TA` | UC-24 |
| Asignación | `POST /devices/{id}/cases`, `DELETE /devices/{id}/cases/{case_id}` | `CE`, `TA` | UC-07 |
| Comandos | `POST /devices/{id}/commands` | `TA` | UC-27, UC-28 |
| | `GET /devices/{id}/commands`, `GET /devices/{id}/commands/{cmd_id}` | `TA`, `CE` | UC-27 |
| Boletos | `POST /tickets`, `POST /tickets/{id}/revoke` | `TA`, `CE` | UC-08 |
| | `GET /tickets`, `GET /tickets/{id}` | `TA`, `CE`, `SU` | UC-08 |
| Sesiones | `GET /sessions`, `GET /sessions/{id}`, `GET /sessions/{id}/plan-summary`, `GET /sessions/{id}/log` | `SU`, `CE`, `TA` | UC-32, UC-33 |
| Telemetría | `GET /devices/{id}/telemetry/metrics`, `…/latency`, `GET /devices/{id}/events` | `TA`, `CE` | UC-26 |
| Alertas | `GET /alerts` | `TA`, `CE` | UC-26 |
| Auditoría | `GET /audit/events`, `GET /audit/verify` | `TA` | UC-34 |
| Versiones de software | `POST /ota-releases`, `GET /ota-releases` | `PA` registra; `TA` lee | UC-28 |
| **API de dispositivo** | `POST /device/enroll` (token de alta y CSR) | Sin *bearer*: el token de alta | UC-20 |
| | `POST /device/token` (aserción firmada) | Prueba de posesión | UC-24, UC-31 |
| | `GET /device/bundles/{manifest_sha256}/…` | `DV`; solo paquetes asignados a esa mesa | UC-24 |
| | `PUT /device/sessions/{session_id}/log` | `DV` | UC-31 |
| | `PUT /device/diagnostics/{cmd_id}` | `DV` | UC-27 |

Reglas transversales de la tabla:

- `PA` gestiona *tenants* y versiones de software de la plataforma, y **no tiene acceso** a
  casos, paquetes, sesiones ni auditoría de ningún *tenant* (INV-28).
- `DV` solo actúa sobre sus propios recursos: su `device_id` y su `tenant_id` salen del token, no
  de la ruta ni del cuerpo.
- Un rol desconocido en el token se ignora. Un usuario con varios roles tiene la unión de sus
  permisos, salvo la regla de cuatro ojos, que compara personas.

## 4. Flujos principales en la nube

### 4.1 Subida de un paquete (UC-04)

Formato de subida propuesto: **un archivo tar sin comprimir** con `manifest.json`,
`manifest.sig` y `blobs/`. El definitivo lo fija el README del plano de control.

1. Se recibe en un área temporal con límite de tamaño y de número de entradas [P].
2. Se rechazan rutas absolutas, rutas con `..`, enlaces, dispositivos y entradas que el
   manifiesto no declara.
3. Se verifica con los mismos pasos y en el mismo orden que el lector del contrato
   ([`case-bundle.md`, sección 6](../contracts/specs/case-bundle.md)), con una diferencia: la
   clave debe estar **activa en el *tenant* del solicitante**; una clave revocada o de otro
   *tenant* se rechaza con un error propio.
4. Se exige la constancia de desidentificación cuando `source.kind` es `deidentified_study`.
5. Se comprueba que `case_id` es el del caso y que `case_version` supera a las anteriores.
6. Se almacena bajo `manifest_sha256` y el caso pasa a `modeled`, todo o nada.

La nube **no** comprueba la calidad geométrica más allá del contrato ni reabre la
desidentificación: no recibe imágenes.

### 4.2 Publicación y boletos (UC-07, UC-08)

Asignar un caso a una mesa, emitir o revocar un boleto y retirar un caso son la misma clase de
operación: en **una transacción** se actualiza el dominio, se recalcula `desired` de cada mesa
afectada, se incrementa su `version`, se escribe la fila de la tabla de salida y se audita. El
puente publica después. Secuencia completa en
[05, sección 8.1](05-arquitectura.md#81-publicar-un-caso-a-una-mesa-uc-07-uc-24).

El boleto se compone según `rehearsal-ticket`, con `scope_note` copiada de la aprobación, y se
firma con la clave de boletos del *tenant* a través del proveedor de claves. La vigencia la fija
RNF-45: 72 horas por defecto y un máximo de 7 días, configurable por *tenant* [P]; una petición
con una ventana mayor que el máximo se rechaza. La política recomendada es la más corta que
permita la logística de la sesión, porque una revocación no alcanza a una mesa sin conexión. El
análisis de arquitectura sugería acortar el valor por defecto a 24 horas: queda como pregunta
abierta ([12](12-supuestos-y-limites.md)).

### 4.3 Recepción de un registro de sesión (UC-31)

1. Token de dispositivo válido; mesa `active`.
2. Se recibe el archivo completo en un área temporal, con límite de tamaño [P].
3. Verificación según [`session-log.md`, sección 7](../contracts/specs/session-log.md): cada
   línea valida contra el esquema, `seq` es consecutivo, la cadena de *hashes* enlaza.
4. El `tenant_id` y el `device_id` del registro son los del token.
5. Comparación con el ancla del evento `session_ended`, si ya llegó.
6. Resultado, según [06, sección 4.7](06-modelo-de-dominio.md#47-sesión): se almacena el
   archivo original **sin modificarlo** y se indexa, o se rechaza sin almacenar.
7. Se deriva el **resumen del plan**.
8. Si la cabecera `session_start` declara que no hubo boleto (`ticket_id` nulo) o que la firma
   del paquete no se verificó (`case_signature_verified` falso), la sesión procede de una
   configuración de desarrollo. Una mesa dada de alta no debería producirla: se indexa
   **señalada como tal** y el hecho se audita (propuesta; amenaza T-26 de
   [10](10-seguridad-y-privacidad.md#2-modelo-de-amenazas)).

La subida es idempotente por `session_id`: repetir un archivo idéntico devuelve el resultado
original; uno distinto para el mismo `session_id` se rechaza.

**Resumen del plan.** JSON derivado solo de los registros: caso y `manifest_sha256`, boleto,
operadores y sus cambios, duración, plan inicial y final, herramientas usadas, número de acciones
y de deshacer, volumen retirado, medidas y anotaciones finales, avisos por código y eventos de
riesgo con su reconocimiento. No contiene valoraciones: el sistema no afirma que un plan sea
adecuado (RC-30). Se puede recalcular en cualquier momento desde el archivo.

## 5. Puente MQTT

### 5.1 Ingesta

Se suscribe a `starkpel/v1/+/devices/+/#`. Para cada mensaje, en orden:

1. El tópico tiene la forma esperada y la carga valida contra el sobre y contra el esquema del
   tópico.
2. `tenant_id` y `device_id` del sobre coinciden con el tópico.
3. La mesa existe en ese *tenant* y está `active`.
4. No es un duplicado: (`boot_id`, `seq`) y la clave propia del tipo (`event_id`, `cmd_id`,
   `version`).

Lo que no pasa se **descarta y se cuenta**; nunca detiene al puente. Lo que pasa se entrega al
servicio del módulo: presencia (ignorando un `offline` atrasado de una conexión anterior),
`reported`, telemetría, eventos (incluida el ancla de sesión) y respuestas de comandos.

### 5.2 Publicación

El puente lee la tabla de salida en orden, publica con QoS 1 (`state/desired` retenido,
`cmd/req` sin retener) y marca cada fila al recibir la confirmación del *broker*. Si el *broker*
no está, las filas esperan. De `desired` solo importa la versión más reciente de cada mesa: las
anteriores sin publicar se omiten. Un comando vencido no se publica.

### 5.3 Una sola réplica

MQTT 3.1.1 no tiene suscripciones compartidas. Dos puentes recibirían cada mensaje dos veces; la
deduplicación lo haría correcto pero costoso, y la publicación desde la tabla de salida exigiría
coordinación. **Decisión de arquitectura:** una réplica, reiniciada por el orquestador. Mientras
está caída no se pierde nada que importe: las mesas retienen `presence` y `reported`, encolan
telemetría y eventos solo si pierden su propia conexión, y la tabla de salida conserva lo
pendiente. Lo que sí se pierde es la telemetría publicada durante la caída, que el *broker* no
guarda para un cliente ausente. Es un límite declarado ([12](12-supuestos-y-limites.md)).

## 6. Telemetría y alertas

Las series se guardan en tablas relacionales indexadas por *tenant*, mesa e instante; no hay una
base de series temporales dedicada en v0.1.

| Alerta | Se abre cuando | Se cierra cuando | Valores por defecto [P] |
|---|---|---|---|
| Latencia sostenida fuera de presupuesto | El percentil 95 de la etapa de software supera su objetivo en varias ventanas consecutivas con sesión activa | El mismo número de ventanas consecutivas dentro del objetivo | 3 ventanas |
| Mesa sin presencia | `offline` por pérdida de conexión durante más de un plazo | Vuelve `online` | 15 minutos |
| Periférico desconectado | `reported.peripheral.connected` falso, o alarma `peripheral_lost` sin despejar, durante más de un plazo | Vuelve a estar conectado | 60 segundos |

- Un apagado ordenado (`graceful_shutdown`) no abre la alerta de presencia.
- Los objetivos de latencia son los que la propia mesa declara en `telemetry/latency`; la nube
  no afirma nada sobre la latencia de extremo a extremo, que no incluye sensor ni pantalla.
- La evaluación usa un reloj inyectable, para probar aperturas y cierres con secuencias
  simuladas.

## 7. Almacenamiento

| Dato | Dónde | Clave o índice | Notas |
|---|---|---|---|
| Dominio, auditoría, tabla de salida, series | Base relacional | `tenant_id` en toda tabla de *tenant* | Sin funciones específicas de un motor |
| Paquetes de caso | Almacén de objetos | `tenants/{tenant_id}/bundles/{manifest_sha256}/…` | Inmutables |
| Registros de sesión originales | Almacén de objetos | `tenants/{tenant_id}/sessions/{session_id}/log.jsonl` | Inmutables; se guardan tal como llegaron |
| Archivos de diagnóstico | Almacén de objetos | `tenants/{tenant_id}/diagnostics/{device_id}/{cmd_id}` | Sin datos de casos ni de sesiones |
| Claves privadas de la nube | Proveedor de claves | Por *tenant* y uso | Archivo local solo en desarrollo |

- **Auditoría.** Una cadena por *tenant*. Cada evento guarda los bytes exactos de su contenido,
  el *hash* del anterior y el suyo; la verificación recorre la cadena. La cabecera de la cadena
  se bloquea dentro de la transacción para que la numeración sea consecutiva.
- **Aislamiento.** Compartido por diseño lógico: una base y un almacén por instalación, con
  `tenant_id` forzado en la capa de datos y como prefijo de las claves de objeto. Una base o un
  almacén por *tenant* es una opción de despliegue que el código no impide.
- **Residencia.** Una instalación por región; los datos de un *tenant* no salen de la suya.
- **Eliminación.** Borrado lógico inmediato y físico en un plazo acotado (RNF-28); las copias de
  seguridad expiran por rotación, con un plazo que depende del despliegue y no se puede
  verificar aquí.
- **Retención por defecto.** No hay plazos fijados: son parámetros del *tenant* por definir
  ([10, sección 7](10-seguridad-y-privacidad.md)).

## 8. Pipeline de preparación y paquete de caso

El pipeline es una herramienta de línea de órdenes que **se ejecuta dentro del hospital**
([ADR-007](adr/ADR-007-desidentificacion-en-el-hospital.md)). No tiene servicio en la nube.

```mermaid
flowchart LR
  subgraph HOSP["Dentro del hospital"]
    dcm["Estudio DICOM"] --> deid["deidentify"]
    deid --> rep["Serie desidentificada,<br/>informe y constancia"]
    rep -.-> seg["segment<br/>no implementado"]
    seg -.-> dir["Directorio de paquete sin firmar"]
    ph["phantom<br/>fantoma sintético 4D"] --> dir
    dir --> bun["bundle<br/>manifiesto y firma"]
    key["keys generate<br/>la clave privada se queda aquí"] --> bun
    bun --> ver["verify"]
  end
  ver --> up["Subida al plano de control"]
```

| Etapa | Entrada → salida | Estado en v0.1 |
|---|---|---|
| `keys generate` | → par Ed25519 y su `key_id` | Planificado |
| `deidentify` | Directorio DICOM → copia desidentificada, informe y constancia | Planificado como **subconjunto declarado** de un perfil de confidencialidad; no garantiza el anonimato |
| `segment` | Serie → superficies por fase y malla | **No implementado**: solo la interfaz de la etapa |
| `phantom` | Parámetros → directorio de paquete del ventrículo izquierdo sintético | Planificado; determinista |
| `bundle` | Directorio → `manifest.json` y `manifest.sig` | Planificado |
| `verify` | Paquete y clave pública → veredicto | Planificado |

**Paquete de caso.** Especificación:
[`contracts/specs/case-bundle.md`](../contracts/specs/case-bundle.md).

| Parte | Contenido |
|---|---|
| `manifest.json` | Identidad (`case_id`, `case_version`), origen (`source`, `synthetic`), constancia de desidentificación o `null`, unidades, anatomía y secuencia 4D, región simulable, marcas, plantilla de procedimiento, lista de blobs con tamaño y SHA-256, datos de la firma |
| `manifest.sig` | 64 bytes: firma Ed25519 de los bytes exactos de `manifest.json` |
| `blobs/<nombre>.bin` | Vectores binarios *little-endian* de `f32` o `u32`: posiciones por fase, índices de triángulos y de tetraedros, nodos fijos |

La identidad de contenido es el SHA-256 de `manifest.json`: como el manifiesto lista el *hash*
de cada blob, ese único valor fija todo el paquete ([ADR-006](adr/ADR-006-firma-ed25519-separada.md)).

## 9. Despliegue

### 9.1 Topología de referencia

```mermaid
flowchart TB
  subgraph HOSP["Hospital"]
    pipe["Pipeline"]
    mesa["Mesas"]
    usr["Personas con navegador"]
  end
  subgraph CLOUD["Nube: una instalación por región"]
    ing["Entrada HTTPS<br/>terminación TLS"]
    api["API<br/>N réplicas"]
    br["Puente MQTT<br/>1 réplica"]
    mq["Broker MQTT<br/>TLS mutuo y ACL"]
    pg[("PostgreSQL")]
    s3[("Almacén de objetos")]
    kms["Custodia de claves"]
  end
  idp["Proveedor de identidad"]

  usr --> ing
  pipe --> ing
  mesa --> ing
  mesa --> mq
  ing --> api
  br --> mq
  api --> pg
  br --> pg
  api --> s3
  api --> kms
  usr -.-> idp
  api -.-> idp
```

### 9.2 Docker Compose (desarrollo)

`deploy/compose/`: PostgreSQL, un almacén de objetos compatible con S3, un *broker* MQTT, el
trabajo de migraciones, la API y el puente. Los secretos entran por un archivo de variables cuyo
ejemplo solo trae marcadores. El *broker* tiene dos perfiles documentados: desarrollo (sin TLS,
solo en la red interna) y endurecido (certificado de cliente obligatorio, identidad tomada del
certificado, ACL por dispositivo).

### 9.3 Kubernetes (referencia)

`deploy/k8s/`: base de Kustomize con manifiestos estándar (espacio de nombres, despliegues de la
API y del puente, servicio, configuración, secretos con marcadores, trabajo de migraciones,
política de red, presupuesto de interrupciones, sondas, contexto de seguridad sin privilegios).
PostgreSQL, el almacén de objetos, el *broker* y la custodia de claves se tratan como
**servicios externos**: el clúster solo recibe sus parámetros de conexión.

### 9.4 Servicios que cada despliegue debe elegir

El despliegue de referencia es **agnóstico de proveedor**: este proyecto no recomienda ni ha
evaluado ningún producto ni servicio comercial, y por eso la tabla no nombra ninguno. Describe la
clase de servicio que hace falta y lo que habría que comprobar antes de elegir uno.

| Servicio | Clase de alternativa | Qué verificar |
|---|---|---|
| Orquestación | Kubernetes gestionado por un proveedor de nube, o Kubernetes propio | Políticas de red efectivas; cifrado de secretos; regiones disponibles |
| Base de datos | PostgreSQL gestionado o propio | Recuperación a un punto en el tiempo; cifrado en reposo; región |
| Almacén de objetos | Servicio de objetos de un proveedor de nube, o un almacén propio compatible con la interfaz S3 | Compatibilidad real con la interfaz S3 que usa el adaptador, o necesidad de otro adaptador; versionado; borrado verificable |
| *Broker* MQTT | *Broker* propio de código abierto o comercial, o un servicio gestionado de IoT | MQTT 3.1.1 con QoS 1, mensajes retenidos y *Last Will*; tópicos libres con la jerarquía del contrato; identidad tomada del certificado de cliente; ACL por patrón; revocación de certificados; carga de 64 KiB |
| Custodia de claves | Servicio de gestión de claves de un proveedor de nube, o un gestor de secretos propio | Firma Ed25519 para boletos; firma de certificados para la CA; claves no exportables; registro de uso |
| Identidad | El proveedor OIDC del hospital, uno propio o un servicio gestionado | Emisión de `tenant_id` y roles como atributos del token; duración del token; algoritmos asimétricos |
| Observabilidad | Recolección de métricas y trazas propia o del proveedor | Que no reciba datos de casos ni identificadores de usuarios más allá de los opacos |

### 9.5 Antes de producción

No es una lista de lo hecho, sino de lo que falta decidir y verificar: TLS en todos los enlaces
con certificados de una autoridad real; *broker* elegido y sus ACL probadas con certificados de
mesas reales; custodia de claves fuera de archivos; copias de seguridad y un ejercicio de
restauración; residencia de datos; rotación de claves ensayada; pruebas de carga contra los
objetivos de RNF-30 a RNF-32, que en v0.1 no son verificables.

## 10. Observabilidad

| Señal | Disponible en v0.1 | Nota |
|---|---|---|
| Salud | `GET /healthz`, `GET /readyz` | Para las sondas del orquestador |
| Registros de aplicación | Estructurados, por la salida estándar, con identificador de petición | Sin contenido de casos, sin tokens, sin claves; los usuarios, por su identificador opaco |
| Contadores del puente | Mensajes aceptados, descartados por motivo, duplicados, filas pendientes en la tabla de salida | En los registros; un endpoint de métricas es una propuesta posterior, no un compromiso de v0.1 |
| Salud de la flota | Telemetría y alertas de la sección 6 | Es dato de dominio, consultable por la API |
| Auditoría | `GET /audit/verify` | Verifica la cadena del *tenant* |

## 11. Límites

- Nada del despliegue se ejecutó en el entorno de construcción.
- No hay *broker* elegido; las pruebas del puente usan uno embebido en el arnés de pruebas.
- El proveedor de claves de producción es una interfaz sin implementación.
- La integración con un proveedor de identidad real no se probó: las pruebas emiten sus tokens.
- No hay consola web de administración: la API es la interfaz.
- La lista completa está en [12-supuestos-y-limites.md](12-supuestos-y-limites.md).
