# deploy: despliegue de referencia del lado nube

> Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

## Propósito

Despliegue de referencia, agnóstico de proveedor, del plano de control de la nube
(`cloud/control-plane`): la imagen de contenedor, una pila de desarrollo con Docker Compose, una
base de Kustomize para Kubernetes con servicios externos gestionados, la configuración del
*broker* MQTT en dos perfiles y la lista de lo que falta antes de producción.

Requisitos de `docs/02-requisitos-no-funcionales.md` que toca este componente:

| Requisito | Qué aporta este componente |
|---|---|
| RNF-15 (TLS mutuo y ACL por mesa) | Perfil endurecido del *broker*: certificado de cliente obligatorio, identidad tomada del certificado, ACL de `contracts/specs/mqtt-topics.md`, sección 4. Probado con el binario real de Mosquitto 2.1.4 (`tests/test_broker_acl.py`). |
| RNF-21 (sin secretos en el repositorio) | `.env.example` y los `Secret` de Kubernetes solo llevan marcadores; claves y certificados de las pruebas se generan en directorios temporales; una prueba busca patrones de secretos. |
| RNF-34 (comprobaciones de vida y disponibilidad) | Sondas `GET /healthz` y `GET /readyz` en Kubernetes y *healthcheck* en Compose. |
| RNF-68 (agnóstico de proveedor, almacenamiento abstracto) | Solo manifiestos estándar; PostgreSQL, objetos, *broker* e identidad como servicios externos. |
| RNF-17 (custodia de claves) | Solo la API monta el proveedor de claves de desarrollo; el puente no recibe ninguno. La custodia de producción sigue pendiente (ver «Límites»). |
| RNF-30 a RNF-32 (disponibilidad, recuperación, tiempos de respuesta) | No verificables aquí: quedan en la lista de comprobación previa a producción. |

## Contenido

```
cloud/control-plane/Dockerfile        imagen única: API (orden por defecto), puente y migraciones
deploy/
  image/constraints.txt                versiones fijadas de las dependencias que instala la imagen
  image/uvicorn-logging.json           configuración de logging de la API (registro de acceso propio)
  compose/docker-compose.yml           pila de desarrollo
  compose/docker-compose.hardened.yml  superposición con el perfil endurecido del broker
  compose/.env.example                 variables de .env, solo marcadores
  compose/mosquitto/dev/               perfil de desarrollo del broker
  compose/mosquitto/hardened/          perfil endurecido: mosquitto.conf, acl-bridge, acl-tenant-demo
  compose/scripts/create_bucket.py     crea el bucket en el emulador S3 (trabajo s3-init)
  compose/scripts/dev_identity.py      SOLO DESARROLLO: clave, JWKS y tokens de un IdP local
  k8s/base/                            base de Kustomize
  k8s/overlays/dev/                    superposición de ejemplo
  pyproject.toml, tests/               verificaciones de este componente
```

## Topología

```mermaid
flowchart TB
  subgraph HOSP["Hospital"]
    pipe["Pipeline de preparación<br/>(desidentifica y empaqueta)"]
    mesa["Mesas<br/>(runtime de borde y agente IoT)"]
    usr["Personas con navegador"]
  end
  subgraph CLOUD["Nube: una instalación por región"]
    ing["Entrada HTTPS<br/>terminación TLS (no incluida)"]
    api["API del plano de control<br/>Deployment, N réplicas, :8000"]
    br["Puente MQTT<br/>Deployment, 1 réplica"]
    job["Migraciones<br/>Job (alembic upgrade head)"]
    subgraph EXT["Servicios externos gestionados"]
      mq["Broker MQTT<br/>TLS mutuo y ACL<br/>:8883 mesas, :8884 puente"]
      pg[("PostgreSQL")]
      s3[("Almacén de objetos<br/>interfaz S3")]
      kms["Custodia de claves<br/>(pendiente: hoy archivo local)"]
    end
  end
  idp["Proveedor de identidad (OIDC)"]

  usr --> ing
  pipe --> ing
  mesa --> ing
  mesa -- "MQTT sobre TLS mutuo" --> mq
  ing --> api
  br -- "MQTT sobre TLS mutuo" --> mq
  api --> pg
  br --> pg
  job --> pg
  api --> s3
  api -.-> kms
  usr -.-> idp
  api -. "JWKS publicado como archivo" .-> idp
```

### Qué corre dónde

| Lugar | Proceso | Notas |
|---|---|---|
| Hospital | Pipeline de preparación | Desidentifica dentro del hospital y sube por HTTPS solo geometría derivada (RNF-22). No se despliega desde aquí. |
| Hospital | Mesa: runtime de borde y agente IoT | HTTPS al plano de control (alta, paquetes, tokens) y MQTT con TLS mutuo al *broker*. No se despliega desde aquí. |
| Nube | API del plano de control | Sin estado propio salvo el directorio de claves de desarrollo; N réplicas. |
| Nube | Puente MQTT | Una sola réplica (`docs/09-nube.md`, 5.3); no firma nada. |
| Nube | Migraciones | Trabajo de una vez por versión, antes de la API y del puente. |
| Nube, gestionado | *Broker* MQTT, PostgreSQL, objetos, custodia de claves, IdP | Fuera del clúster; el clúster solo recibe parámetros de conexión. En Compose, el *broker*, PostgreSQL y un emulador S3 corren como contenedores. |

## Imagen del plano de control

`cloud/control-plane/Dockerfile`, contexto de construcción en la raíz del proyecto (copia
`contracts/jsonschema` y `deploy/image/`):

```sh
docker build -f cloud/control-plane/Dockerfile -t starkpel-control-plane:dev .
```

- Dos etapas sobre `python:3.13.18-slim`. La primera crea un entorno virtual e instala
  `cloud/control-plane[server,postgres]` con las versiones de `deploy/image/constraints.txt`
  (generadas con `uv pip compile` porque el plano de control no tiene archivo de bloqueo) y
  ejecuta `pip check`. La segunda solo copia el entorno, `alembic.ini`, `migrations/` y los
  esquemas JSON.
- Usuario `starkpel` (uid y gid 10001), sin intérprete de órdenes de inicio de sesión. El
  directorio `/var/lib/starkpel/keys` es suyo con modo 0700. Sin secretos en la imagen.
- `STARKPEL_CP_CONTRACTS_DIR=/app/contracts`: el valor por defecto del plano de control apunta
  al árbol de fuentes y no existe dentro de la imagen.
- Órdenes reales, las de `cloud/control-plane/README.md`; a la de la API se le añaden aquí las
  opciones de registro de acceso y de logging:

| Proceso | Orden |
|---|---|
| API (por defecto) | `uvicorn --factory starkpel_cp.main:create_app --host 0.0.0.0 --port 8000 --no-access-log --no-server-header --log-config /app/uvicorn-logging.json` |
| Puente | `python -m starkpel_cp.bridge` |
| Migraciones | `alembic -c /app/alembic.ini upgrade head` |

- Sin `HEALTHCHECK` en la imagen: la comparten tres procesos y solo la API sirve HTTP. Las
  comprobaciones están en Compose y en Kubernetes.

## Docker Compose (desarrollo)

Servicios: `postgres` (17.12-alpine), `s3` (emulador S3 `motoserver/moto:5.2.7`, en memoria),
`s3-init` (crea el bucket), `mqtt` (`eclipse-mosquitto:2.1.4-alpine`, perfil de desarrollo),
`migrate`, `api` y `bridge`. Orden de arranque por `depends_on`: `migrate` espera a PostgreSQL
sano; la API espera a que `migrate` y `s3-init` terminen bien; el puente espera a `migrate` y a
que el *broker* haya arrancado.

```mermaid
flowchart LR
  postgres -- healthy --> migrate
  s3 -- healthy --> s3init["s3-init"]
  migrate -- completed --> api
  s3init -- completed --> api
  migrate -- completed --> bridge
  mqtt -- started --> bridge
```

Redes: `backend` es `internal` (sin salida fuera del anfitrión) y la usan todos; `frontend`
solo existe para publicar puertos: la API en `127.0.0.1:${CP_HTTP_PORT}` y, en el perfil
endurecido, el *broker* en el 8883. Los contenedores propios corren como uid 10001, con el sistema
de archivos raíz de solo lectura, `/tmp` en tmpfs, sin capacidades y con `no-new-privileges`.

Pasos (desde `deploy/compose/`):

1. `cp .env.example .env` y rellenar cada valor vacío. `POSTGRES_PASSWORD` se genera en local y
   va dentro de una URL: solo letras, dígitos, `-`, `_` o `~` (o codificar los demás con `%`).
   `docker compose` se niega a arrancar mientras falte un valor obligatorio.
2. Identidad de desarrollo: en un entorno de Python con `cryptography` y `PyJWT` (por ejemplo el
   de las pruebas, ver «Cómo probar»), `python scripts/dev_identity.py init` crea
   `local/dev-idp-key.pem` (0600, nunca sale de `local/`, ignorado por git) y `local/jwks.json`.
3. `docker compose up --build`.
4. Un token: `CP_JWT_ISSUER=<el de .env> python scripts/dev_identity.py token --sub ops-1 --roles platform_admin`
   y, por ejemplo, `curl -H "Authorization: Bearer <token>" http://127.0.0.1:8000/api/v1/tenants`.

El emulador S3 es el servidor de `moto` en la misma versión que usan las pruebas del plano de
control: guarda en memoria y no comprueba credenciales, así que los objetos se pierden al parar el
contenedor. Se eligió porque la imagen de MinIO no se pudo resolver desde este entorno (ver
«Decisiones»). Para probar contra un almacén S3 real basta con cambiar
`STARKPEL_CP_S3_ENDPOINT_URL` y las credenciales.

## *Broker* MQTT

### Perfil de desarrollo

`compose/mosquitto/dev/mosquitto.conf`: un *listener* 1883 sin TLS ni autenticación, solo en la
red `backend` (no se publica ningún puerto). Cualquier cliente de esa red puede publicar en los
tópicos de cualquier mesa, por eso no debe exponerse nunca fuera de ella.

### Perfil endurecido

`compose/mosquitto/hardened/` y `docker compose -f docker-compose.yml -f docker-compose.hardened.yml up --build`.

- `per_listener_settings true` y un *listener* por *tenant* (8883 para el *tenant* de ejemplo
  `demo`) cuyo `cafile` es la CA de dispositivos de ese *tenant*: solo un certificado emitido por
  el plano de control para ese *tenant* conecta en ese puerto.
- `require_certificate true`, `use_identity_as_username true` (el usuario MQTT es el CN del
  certificado, que el plano de control fija en `device_id`) y `use_username_as_clientid true` (el
  identificador de cliente se sustituye por el CN: una mesa no puede desplazar la conexión de otra
  del mismo *tenant*).
- ACL por patrón (`acl-tenant-demo`): el nivel de *tenant* va fijo en el archivo y el de
  dispositivo es `%u`. Implementa la fila «Mesa» de `mqtt-topics.md`, sección 4. Lo no listado se
  deniega.
- *Listener* 8884 para el puente, que confía solo en la CA de plataforma y aplica `acl-bridge`
  (usuario `starkpel-cp-bridge`, fila «Puente del plano de control»). Solo debe ser alcanzable
  desde la red del puente.

Archivos que hay que generar fuera del repositorio (directorio `compose/local/`, ignorado por
git):

| Ruta | Contenido |
|---|---|
| `local/certs/broker/platform-ca.pem` | CA de plataforma que firma el certificado del puente |
| `local/certs/broker/broker.pem`, `broker.key` | Certificado de servidor del *broker*; su SAN debe incluir `mqtt` (nombre interno de Compose) y el nombre por el que llegan las mesas |
| `local/certs/broker/tenants/demo/device-ca.pem` | CA de dispositivos del *tenant* `demo`: la columna `certificate_pem` de la tabla `device_cas` del plano de control, o `ca_certificates_pem` de la respuesta de alta de una mesa |
| `local/certs/bridge/server-ca.pem` | CA que firmó `broker.pem` |
| `local/certs/bridge/bridge.pem`, `bridge.key` | Certificado de cliente del puente, CN `starkpel-cp-bridge`, firmado por la CA de plataforma |

Permisos: los archivos del *broker* deben poder leerlos el uid 1883 (usuario `mosquitto` de la
imagen) y los del puente el uid 10001. Mosquitto 2.1 avisa de que versiones futuras rechazarán
archivos de ACL legibles por todos: en producción, ACL y claves sin permisos para «otros».
`tests/test_broker_acl.py` muestra cómo se emiten estos certificados con el propio código del plano
de control.

Añadir un *tenant*: copiar el bloque `# --- tables of tenant "demo"` de `mosquitto.conf` con otro
puerto y otra ruta de CA, copiar `acl-tenant-demo` sustituyendo `demo` en el nivel de *tenant*,
montar ambos en Compose y reiniciar el *broker*. La CA del *tenant* la crea el plano de control en
la primera alta de una mesa de ese *tenant*, de modo que el *listener* solo puede configurarse
después de esa alta.

Comportamiento comprobado con Mosquitto 2.1.4 (`tests/test_broker_acl.py`):

- Una mesa solo publica en sus tópicos ascendentes y solo recibe sus descendentes; no ve los de
  otra mesa ni los de otro *tenant*, tampoco los retenidos.
- Mosquitto concede el `SUBACK` de una suscripción prohibida y filtra en la entrega: no hay
  error visible para la mesa, simplemente no recibe nada.
- El puente alcanza exactamente la mesa destinataria y no puede publicar en tópicos ascendentes.
- Se rechazan: sin certificado de cliente (en el puerto de mesas y en el del puente), un
  certificado de la CA de otro *tenant*, el certificado de plataforma en el puerto de mesas y un
  certificado de mesa en el puerto del puente.
- El identificador de cliente lo impone el certificado aunque la mesa envíe otro.
- El *Last Will* de una mesa llega al puente.
- `per_listener_settings` está obsoleto en 2.1 (anuncia su retirada en 3.0) pero funciona; con él,
  `allow_anonymous` se escribe `listener_allow_anonymous`, que no existe en 2.0.

Pendiente, descrito en prosa y no configurado porque no se verificó la directiva o su efecto:

- Límite de carga: el contrato fija 65 536 bytes; no se configuró `max_packet_size` ni
  `message_size_limit`.
- Revocación: el plano de control no publica una CRL; sin ella, una mesa revocada conserva el
  acceso MQTT hasta que caduque su certificado (sí pierde el acceso HTTPS).
- Rotación de la CA de un *tenant* y de la CA de plataforma, y versión mínima de TLS (se usan los
  valores por defecto de Mosquitto).
- El identificador de cliente es global en el *broker*: dos *tenants* con el mismo `device_id`
  se desconectan mutuamente (probado como límite conocido). El contrato fija `client_id =
  device_id` y el plano de control solo garantiza unicidad dentro del *tenant*.
- Un *listener* por *tenant* no escala a muchos *tenants*; un *broker* con autenticación por
  *plugin* o un servicio gestionado podría resolverlo y debe evaluarse.
- La imagen 2.1 trae en su configuración por defecto un *listener* de administración; aquí se
  sustituye `mosquitto.conf` completo, así que no se abre.

## Kubernetes (referencia)

`k8s/base/` (21 objetos tras `kustomize build`):

| Objeto | Nombre | Notas |
|---|---|---|
| Namespace | `starkpel` | Pod Security Admission `restricted` (enforce, audit, warn) |
| ServiceAccount | `control-plane-api`, `control-plane-bridge`, `control-plane-migrate` | `automountServiceAccountToken: false` |
| ConfigMap | `control-plane-config`, `idp-jwks`, `database-ca` | Parámetros no secretos, JWKS del IdP y CA de PostgreSQL (marcadores) |
| Secret | `control-plane-secrets`, `mqtt-bridge-tls` | Solo marcadores `REPLACE_…` |
| PersistentVolumeClaim | `control-plane-keys` | `ReadWriteMany`, claves del proveedor de desarrollo compartidas entre réplicas de la API |
| Job | `control-plane-migrate` | `alembic upgrade head`, `backoffLimit: 3`, `activeDeadlineSeconds: 900` |
| Deployment | `control-plane-api` | 2 réplicas, `RollingUpdate` sin indisponibilidad, sondas, dispersión por nodo |
| Service | `control-plane-api` | ClusterIP 8000 |
| PodDisruptionBudget | `control-plane-api` | `minAvailable: 1` |
| Deployment | `control-plane-bridge` | 1 réplica, estrategia `Recreate`, sin PDB ni sondas (abajo) |
| NetworkPolicy | 6 | Denegación por defecto, DNS, entrada a la API solo desde el espacio de nombres de la entrada HTTPS, salidas mínimas |

Contexto de seguridad en todos los pods: `runAsNonRoot`, uid/gid 10001, `fsGroup: 10001` con
`fsGroupChangePolicy: OnRootMismatch`, `seccompProfile: RuntimeDefault`; en cada contenedor
`allowPrivilegeEscalation: false`, `readOnlyRootFilesystem: true`, `capabilities.drop: [ALL]` y
`/tmp` como `emptyDir`. Las peticiones y límites de CPU y memoria están rotulados en los manifiestos
como valores iniciales sin medir.

Por qué el puente no tiene sondas ni PDB: el proceso no sirve HTTP y no expone ninguna señal de
vida que pueda consultar una sonda; si pierde el *broker* reintenta, y si el proceso termina el
contenedor se reinicia. Un PDB con `minAvailable: 1` sobre una única réplica bloquearía el
vaciado de nodos, y con `maxUnavailable: 1` no protegería nada.

Antes de aplicar, reemplazar:

- `secret.yaml`: URL de PostgreSQL (`sslmode=verify-full` con la CA montada), credenciales S3,
  certificados TLS del puente. Mejor desde un gestor de secretos que editando el archivo.
- `configmap.yaml`: emisor, audiencia y JWKS del IdP, bucket, endpoint y región S3, CA de
  PostgreSQL. Los nombres `*.example.invalid` son marcadores.
- `networkpolicies.yaml`: los bloques `192.0.2.10/32` (PostgreSQL), `198.51.100.0/24` (objetos) y
  `203.0.113.10/32` (*broker*) son rangos de documentación (RFC 5737), y
  `replace-with-ingress-namespace` el espacio de nombres de la entrada HTTPS. Las NetworkPolicy
  solo filtran por IP: si un servicio gestionado no tiene IP estable hace falta otro mecanismo
  del clúster o del proveedor.
- La imagen: `registry.example.invalid/starkpel/control-plane`; mejor por *digest* que por
  etiqueta.

Orden de despliegue: las migraciones antes que la API y el puente, porque `GET /readyz` comprueba
la conexión con PostgreSQL pero no la versión del esquema. Aplicar primero Namespace,
ServiceAccount, ConfigMap, Secret, NetworkPolicy y el Job, esperar con
`kubectl wait --for=condition=complete job/control-plane-migrate -n starkpel --timeout=900s` y
después los Deployments. Un Job no admite cambiar su plantilla: antes de una versión nueva hay que
borrar el anterior.

No incluido: Ingress o Gateway (depende del controlador elegido), autoescalado, cuotas del
espacio de nombres. El volumen `ReadWriteMany` de claves exige una clase de almacenamiento que lo
admita, y no es custodia de producción (RNF-17): sustituye a la custodia de claves solo mientras no
exista un proveedor de claves de producción. `OnRootMismatch` evita que el kubelet añada permisos de
grupo a las claves ya creadas, que el proveedor rechazaría.

`k8s/overlays/dev/`: etiqueta de imagen `dev`, configuración de desarrollo y peticiones de
recursos menores.

## Opciones por proveedor a evaluar

Ninguna opción de esta tabla se ha evaluado ni probado en este proyecto; no se afirma ninguna
capacidad, límite ni precio. Son candidatos para empezar una evaluación, y la columna «Qué
verificar» (de `docs/09-nube.md`, 9.4) es lo que decide. `docs/09-nube.md` describe solo clases
de servicio sin nombrar productos; esta tabla añade nombres porque el encargo de este componente lo
pide.

| Servicio | Candidatos a evaluar | Qué verificar |
|---|---|---|
| Orquestación | Kubernetes gestionado de un proveedor de nube (por ejemplo EKS, GKE, AKS) o Kubernetes propio | Que las NetworkPolicy se apliquen de verdad; cifrado de Secrets; regiones; volúmenes `ReadWriteMany` si se mantiene el proveedor de claves de archivo |
| PostgreSQL | Servicio gestionado (por ejemplo Amazon RDS o Aurora PostgreSQL, Cloud SQL, Azure Database for PostgreSQL) o propio (por ejemplo con el operador CloudNativePG) | Recuperación a un punto en el tiempo; cifrado en reposo; TLS con verificación de CA; región |
| Almacén de objetos | Servicio de un proveedor (por ejemplo Amazon S3, Google Cloud Storage con su interfaz compatible, Azure Blob con una pasarela) o propio compatible con S3 (por ejemplo MinIO, Ceph RGW, SeaweedFS, Garage) | Compatibilidad real con las operaciones S3 que usa el adaptador (`boto3`, direccionamiento por ruta con endpoint propio), o necesidad de otro adaptador; versionado; borrado verificable |
| *Broker* MQTT | Propio (por ejemplo Eclipse Mosquitto, el de Compose; EMQX; VerneMQ; HiveMQ) o servicio gestionado de IoT (por ejemplo AWS IoT Core, Azure Event Grid con MQTT) | MQTT 3.1.1 con QoS 1, retenidos y *Last Will*; jerarquía de tópicos libre; identidad desde el certificado de cliente; ACL por patrón; revocación; carga de 64 KiB; identificador de cliente por *tenant* |
| Custodia de claves | Servicio de un proveedor (por ejemplo AWS KMS, Google Cloud KMS, Azure Key Vault) o gestor propio (por ejemplo HashiCorp Vault u OpenBao) | Firma Ed25519 para boletos y tokens; firma de certificados de la CA; claves no exportables; registro de uso |
| Identidad | El proveedor OIDC del hospital, uno propio (por ejemplo Keycloak) o uno gestionado (por ejemplo Microsoft Entra ID, Amazon Cognito) | `tenant_id` y `roles` como atributos del token; algoritmos asimétricos de la lista configurada; publicación de JWKS (el plano de control lo lee de un archivo al arrancar) |
| Observabilidad | Propia (por ejemplo Prometheus, Grafana, Loki, OpenTelemetry Collector) o del proveedor | Que no reciba datos de casos ni más identificadores de usuario que los opacos (RNF-25, RNF-26) |

## Lista de comprobación antes de producción

No es una lista de lo hecho, sino de lo que falta decidir y verificar:

- [ ] TLS en todos los enlaces con certificados de una autoridad real: entrada HTTPS, PostgreSQL
      (`sslmode=verify-full`), almacén de objetos, *broker* (mesas y puente).
- [ ] *Broker* elegido y sus ACL probadas con certificados de mesas reales; revocación (CRL u
      otro mecanismo) y límite de carga configurados; decisión sobre el identificador de cliente
      entre *tenants*.
- [ ] Custodia de claves fuera de archivos: proveedor de claves de producción implementado en el
      plano de control y servicio de custodia elegido; retirar el PVC de claves.
- [ ] Rotación de claves ensayada: claves de firma, CA de dispositivos y de plataforma, JWKS del
      IdP (el plano de control lo lee al arrancar: rotar implica reiniciar los pods), credenciales
      de PostgreSQL y S3.
- [ ] Secretos inyectados desde un gestor de secretos, no editando `secret.yaml`; cifrado de
      Secrets en el clúster.
- [ ] Copias de seguridad de PostgreSQL y del almacén de objetos y un ejercicio de restauración
      medido contra RNF-31 (objetivo de diseño provisional).
- [ ] Residencia de datos: una instalación por región; PostgreSQL, objetos, *broker*, copias y
      registros en la región acordada.
- [ ] Observabilidad: recolección de registros por la salida estándar, alertas sobre `/readyz` y
      sobre reinicios del puente; métricas si el plano de control llega a exponerlas.
- [ ] Imagen: archivo de bloqueo del plano de control, referencia por *digest*, escaneo de
      vulnerabilidades, imagen firmada.
- [ ] Entrada HTTPS: límites de tamaño y de frecuencia de peticiones, cabeceras de seguridad.
- [ ] Pruebas de carga contra RNF-30 a RNF-32 y medición de los recursos reales para sustituir
      los valores iniciales de los manifiestos.

## Observabilidad

Señales que el plano de control expone de verdad en esta versión:

| Señal | Dónde | Notas |
|---|---|---|
| Vida | `GET /healthz` | Sonda de arranque y de vida |
| Disponibilidad | `GET /readyz` | `SELECT 1` en la base de datos y comprobación del bucket; sonda de disponibilidad y *healthcheck* de Compose |
| Registro de acceso | Salida estándar, registrador `starkpel_cp.access` | Método, plantilla de ruta (no la ruta con identificadores), estado, duración en ms e identificador de petición. Sin `deploy/image/uvicorn-logging.json` el nivel raíz queda en WARNING y este registro se pierde; por eso la imagen lo carga |
| Registros del puente | Salida estándar | Conexión al *broker*, mensajes descartados con su motivo (nivel INFO) |
| Contadores del puente | Solo en memoria (`Ingestor.counters`) | No se exportan; no hay endpoint de métricas |
| Telemetría de la flota y alertas | API (`/api/v1/devices/{id}/telemetry/...`, `/api/v1/alerts`) | Dato de dominio, no del proceso |
| Auditoría | `GET /api/v1/audit/verify` | Cadena de hashes por *tenant* |

Los registros son líneas de texto con campos fijos (`fecha nivel registrador mensaje`), no JSON.
`docs/09-nube.md`, sección 10, los llama «estructurados»; para un recolector que espere JSON habría
que cambiar el formato en el plano de control. No hay endpoint `/metrics`.

## Cómo probar

Las pruebas viven en `deploy/tests` y no necesitan Docker ni un clúster. Entorno usado aquí: un
entorno virtual de Python 3.13 con las dependencias de `deploy/pyproject.toml` y el plano de
control instalado en modo editable:

```sh
cd deploy
uv venv .venv && . .venv/bin/activate
uv pip install -r pyproject.toml --extra dev
uv pip install -e "../cloud/control-plane[server,postgres]"
PYTHONDONTWRITEBYTECODE=1 python -m pytest -q -p no:cacheprovider tests
ruff check --no-cache .
```

| Archivo | Qué comprueba | Necesita |
|---|---|---|
| `test_static.py` | YAML sin claves duplicadas; estructura de Kubernetes (nombres, selectores, puertos, referencias a ConfigMap, Secret, PVC, ServiceAccount y volúmenes; contexto de seguridad; recursos); parches del overlay; variables `STARKPEL_CP_*` contra `Settings` del plano de control; órdenes reales; rutas del `Dockerfile`; ACL del puente contra las suscripciones del código; búsqueda de secretos | Nada |
| `test_create_bucket.py` | Trabajo `s3-init` contra `moto` en proceso | Nada |
| `test_run_commands.py` | La disposición `/app` de la imagen reproducida en un directorio temporal: `create_bucket.py` contra `moto_server`, `alembic upgrade head`, la API con la orden y la configuración de logging de la imagen (`/readyz`, token, registro de acceso) y el puente sin proveedor de claves contra el *broker* de desarrollo | Mosquitto para la segunda prueba |
| `test_broker_acl.py` | Perfiles del *broker* con certificados emitidos por el código del plano de control | Mosquitto |
| `test_postgres.py` | Migraciones arriba, abajo y arriba, `alembic check` contra los modelos, y la API leyendo y escribiendo sobre el esquema migrado | Binarios de PostgreSQL |
| `test_tools.py` | `kustomize build` de base y overlay validado con `kubernetes-validate --strict` (1.30, 1.33, 1.37), un control negativo, y `docker compose config` de ambos perfiles | `kustomize`, `docker compose` (sin demonio) |

Variables para las herramientas externas (sin ellas, esas pruebas se omiten con el motivo):
`STARKPEL_MOSQUITTO_CMD` (orden para lanzar `mosquitto`), `STARKPEL_POSTGRES_BIN` y
`STARKPEL_POSTGRES_LIB_PATH` (directorio de `initdb` y `postgres`, y bibliotecas adicionales),
`STARKPEL_KUSTOMIZE`. Las pruebas usan puertos libres asignados por el sistema, directorios
temporales y credenciales ficticias; no usan Internet.

En el entorno de construcción se obtuvieron así: Mosquitto 2.1.4 es el binario de la imagen
`eclipse-mosquitto:2.1.4-alpine`, descargada por capas desde Docker Hub con *digests* verificados
y ejecutada con su cargador musl (`<rootfs>/lib/ld-musl-x86_64.so.1 --library-path
<rootfs>/lib:<rootfs>/usr/lib <rootfs>/usr/sbin/mosquitto`); PostgreSQL 16.2 son los binarios
del paquete de PyPI `pgserver` (no 17.12 como en Compose); `kustomize` v5.7.1 se compiló con Go
1.24.7 desde el proxy de módulos de Go. Como root, las pruebas lanzan PostgreSQL como `nobody` y
Mosquitto baja privilegios por sí mismo.

## No ejecutado en el entorno de construcción

En el entorno de construcción no hay demonio Docker, ni `kubectl`, ni clúster. Por eso:

No validado:

- La imagen no se construyó: el `Dockerfile` se revisó a mano y una prueba comprueba que cada
  `COPY` existe y que la orden por defecto es la de la API.
- La pila de Compose no se levantó, ni con el perfil de desarrollo ni con el endurecido; los
  *healthchecks* no se ejecutaron dentro de contenedores.
- Los manifiestos de Kubernetes no se aplicaron a ningún clúster: ni las NetworkPolicy, ni Pod
  Security Admission, ni el comportamiento de `fsGroup` sobre el PVC, ni las sondas.
- Ningún servicio gestionado real: ni PostgreSQL gestionado, ni S3 real (solo el emulador `moto`),
  ni un *broker* de producción, ni un IdP real, ni custodia de claves.
- PostgreSQL 17.12 (el de Compose): las migraciones se probaron con 16.2.
- Rendimiento, consumo de recursos y disponibilidad.

Validado (salida en el informe de construcción):

- `docker compose config -q` (Docker Compose v5.6.1, sin demonio) de ambos perfiles con un
  `.env` ficticio: código 0; con `.env.example` tal cual se niega por los valores vacíos.
- `kustomize build` de base y overlay (21 objetos) y `kubernetes-validate --strict` contra los
  esquemas de Kubernetes 1.30.0, 1.33.0 y 1.37.0: 21 objetos válidos en cada versión; un campo
  mal escrito se rechaza.
- Análisis de todos los YAML sin claves duplicadas y comprobaciones estructurales propias.
- Perfiles del *broker* con el binario real de Mosquitto 2.1.4 y certificados emitidos por el
  plano de control.
- Los pasos de la etapa de construcción de la imagen repetidos fuera de Docker con el Python
  3.13.18 del sistema (no el de `python:3.13.18-slim`): construcción de la rueda del plano de
  control con solo `pyproject.toml` y `src/`, `pip install --constraint constraints.txt`,
  `pip check` sin problemas e importación de la API y del puente.
- Las órdenes de la imagen (API, puente, migraciones, creación del bucket) ejecutadas fuera de un
  contenedor con la misma disposición de archivos.
- Migraciones y API contra PostgreSQL 16.2 real.
- Búsqueda de secretos en `deploy/` y en el `Dockerfile`.

## Decisiones

- **Una imagen para tres procesos.** API, puente y migraciones comparten código y versión; la
  orden cambia por servicio. Así no pueden divergir.
- **Versiones fijadas sin archivo de bloqueo del plano de control.** `constraints.txt` fija lo que
  instala la imagen; el día que el plano de control tenga su archivo de bloqueo debería sustituirlo.
- **Emulador `moto` en lugar de MinIO.** La etiqueta de MinIO no se pudo resolver en Docker Hub
  desde este entorno y su registro alternativo estaba bloqueado por el proxy; `moto` está en la
  misma versión que las pruebas del plano de control y `botocore` usa direccionamiento por ruta con
  un endpoint propio, sin configuración extra.
- **Variables `S3_*` en `.env`, no `AWS_*`.** Compose no hereda por accidente credenciales reales
  de la sesión del usuario.
- **Interpolación `${VAR:?}`.** Un valor obligatorio vacío detiene `docker compose`.
- **Un *listener* por *tenant*.** Con Mosquitto es la forma, con directivas verificadas, de que el
  nivel de *tenant* del tópico no dependa de lo que diga el cliente: la CA del *listener* decide el
  *tenant* y el CN del certificado el dispositivo.
- **Solo la API tiene proveedor de claves.** El puente no firma nada (comprobado en el código y en
  la prueba que lo arranca sin él), así que no monta el volumen de claves.
- **El puente con una réplica y `Recreate`.** `docs/09-nube.md`, 5.3: dos puentes a la vez
  duplicarían publicaciones.
- **Rangos de documentación en las NetworkPolicy.** Un marcador con una IP real podría aplicarse
  sin querer.
- **Configuración de logging en la imagen.** Sin ella el registro de acceso del plano de control
  no aparece.

## Cifras medidas

Medido en este contenedor (`nproc` = 4, «Intel(R) Xeon(R) Processor», Python 3.13.18):

| Medida | Valor | Orden |
|---|---|---|
| Batería completa de `deploy/tests` con todas las herramientas | 104 pruebas, 65,8 s | `python -m pytest -q -p no:cacheprovider tests` con las cuatro variables de herramientas |
| Batería sin herramientas externas | 84 pruebas y 20 omitidas, 7,2 s | la misma orden sin esas variables |
| Objetos de Kubernetes de base y overlay | 21 cada uno | `kustomize build k8s/base`, `kustomize build k8s/overlays/dev` |

Las peticiones y límites de recursos de los manifiestos no son medidas: son valores iniciales a
sustituir tras pruebas de carga.

## Límites / no implementado

- Nada de este componente se ejecutó en contenedores ni en un clúster (ver la sección anterior).
- Sin proveedor de claves de producción: la API usa el proveedor de archivos de desarrollo del
  plano de control, en un volumen de Compose o en un PVC `ReadWriteMany`.
- Sin Ingress, Gateway, autoescalado ni cuotas.
- El perfil endurecido del *broker* deja pendientes el límite de carga, la revocación, la rotación
  de CA, la versión mínima de TLS y el identificador de cliente entre *tenants*; añadir un *tenant*
  exige editar archivos y reiniciar el *broker*.
- El plano de control no tiene una ruta para exportar la CA de dispositivos de un *tenant* al
  *broker*: hoy se toma de la base de datos o de una respuesta de alta.
- La respuesta de alta no da a la mesa la dirección ni la CA de servidor del *broker* (solo
  identificador de cliente y prefijo de tópicos): las recibe por su propia configuración, que debe
  incluir el puerto del *listener* de su *tenant*.
- El puente no tiene señal de vida consultable; sus contadores no se exportan.
- `Recreate` evita dos puentes a la vez durante un despliegue, no si un nodo queda aislado y su
  pod sigue vivo mientras se crea otro. En el perfil endurecido el *broker* desconecta la sesión
  repetida (mismo CN, mismo identificador de cliente), pero los dos procesos podrían leer la tabla
  de salida a la vez; no hay elección de líder (`docs/09-nube.md`, 5.3).
- `GET /readyz` no comprueba la versión del esquema: el orden migraciones-antes-que-API depende del
  procedimiento de despliegue.
- El emulador S3 de Compose guarda en memoria y no comprueba credenciales.
- Los registros no son JSON.
