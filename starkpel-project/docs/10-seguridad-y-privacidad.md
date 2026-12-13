# 10 · Seguridad y privacidad

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

Modelo de amenazas, controles, gestión de claves, privacidad por diseño, auditoría y retención de
STARKPEL.

## Cómo leer este documento

- **Estado: «Planificado».** Un control descrito aquí es un requisito de diseño, no una
  afirmación de que exista o funcione. Lo que cada componente implementa y prueba lo dice su
  README; lo que no se pudo verificar está en [12-supuestos-y-limites.md](12-supuestos-y-limites.md).
- Este documento **no es una evaluación de seguridad** ni un análisis de cumplimiento. No hubo
  prueba de penetración ni revisión externa.
- Las normas legales aplicables no se analizan: se mencionan solo como **marco por verificar con
  asesoría legal** (sección 8).
- Los requisitos que estos controles atienden son RNF-11 a RNF-29 de
  [02](02-requisitos-no-funcionales.md) y las reglas RC-10 a RC-25 de
  [03](03-consideraciones-clinicas.md).

## 1. Qué se protege y de quién

| ID | Activo | Propiedad que más importa | Por qué |
|---|---|---|---|
| A1 | Paquetes de caso | Integridad y autenticidad | Un modelo alterado puede inducir un plan erróneo |
| A2 | Aprobación clínica y su vínculo con el paquete | Integridad | Es lo que autoriza a ensayar sobre un modelo |
| A3 | Registros de sesión y resúmenes del plan | Integridad y confidencialidad | Son la evidencia de lo ensayado |
| A4 | Claves privadas de firma (paquetes, boletos, versiones) | Confidencialidad | Quien las tenga puede autorizar |
| A5 | CA de dispositivos y claves de las mesas | Confidencialidad | Identidad de la flota |
| A6 | Auditoría | Integridad | Rendición de cuentas |
| A7 | Canal de estado deseado y comandos | Integridad | Decide qué casos y boletos tiene una mesa |
| A8 | Correspondencia entre un caso y una persona | Confidencialidad | **Vive solo en el hospital, fuera de STARKPEL** |
| A9 | Disponibilidad del ensayo en la mesa | Disponibilidad | No debe depender de la nube |

Actores considerados: atacante externo en la red; usuario del *tenant* malintencionado o con la
cuenta comprometida; mesa comprometida o robada; usuario o mesa de otro *tenant*; persona con
acceso de operación a la plataforma; dependencia de software comprometida; persona de buena fe
que introduce datos identificables por error; persona con acceso físico a la mesa.

Fronteras de confianza: [05, sección 9](05-arquitectura.md#9-fronteras-de-confianza).

## 2. Modelo de amenazas

Clasificación STRIDE: **S** suplantación, **T** manipulación, **R** repudio, **I** divulgación,
**D** denegación de servicio, **E** elevación de privilegios. La columna «v0.1» dice si el
control está previsto en la primera versión (**sí**), depende del despliegue (**desp.**) o queda
fuera (**no**).

| ID | Tipo | Amenaza | Controles previstos | v0.1 | Riesgo residual |
|---|---|---|---|---|---|
| T-01 | S | Suplantar a un usuario con un token robado | Tokens de vida corta; validación de firma, emisor, audiencia y vigencia; algoritmos asimétricos fijados | sí | Compromiso del proveedor de identidad; no hay lista de tokens revocados |
| T-02 | S | Suplantar a una mesa copiando su clave | Clave generada en la mesa; TLS mutuo; revocación; token de dispositivo de vida corta | sí | Sin elemento seguro, quien lea el disco copia la clave |
| T-03 | S | Usar un token de alta robado | Un solo uso; vencimiento; ligado a una mesa; se guarda solo su *hash* | sí | Carrera con la mesa legítima; se detecta porque su alta falla |
| T-04 | T | Alterar un paquete en tránsito o en reposo | *Hash* por blob; firma del manifiesto verificada en la nube, al sincronizar y al cargar | sí | Compromiso de la clave de firma de paquetes |
| T-05 | T | Inyectar estado deseado o comandos | Solo el puente publica en esos tópicos (ACL); TLS; comandos con identificador y vencimiento; boletos y versiones firmados, que el *broker* no puede falsificar | desp. | Un *broker* comprometido puede quitar casos o reenviar un `desired` antiguo, pero no fabricar un boleto ni un paquete válidos |
| T-06 | T | Alterar la auditoría con acceso a la base de datos | Cadena de *hashes*; verificación a petición | sí | Quien controle la base puede reescribir la cadena completa: no hay puntos de control externos en v0.1 |
| T-07 | T | Alterar un registro de sesión | Cadena de *hashes* generada en la mesa; ancla enviada por otro canal; verificación al recibir | sí | Una mesa comprometida puede generar un registro falso pero coherente: la cadena no está firmada |
| T-08 | R | Negar haber aprobado un modelo | Aprobación ligada al usuario autenticado y al `manifest_sha256`; auditoría encadenada | sí | Su valor probatorio es un asunto por verificar con asesoría legal |
| T-09 | I | Fuga entre *tenants* por un error de consulta | Repositorio ligado al *tenant* como único acceso; 404 para lo ajeno; prueba genérica sobre todos los endpoints; prefijo de *tenant* en tópicos y claves de objeto | sí | Un acceso que eluda el repositorio en código nuevo sin prueba |
| T-10 | I | Subir datos identificables por error | Desidentificación en el hospital; constancia obligatoria; la nube no acepta DICOM; formato binario cerrado; textos libres pocos y acotados | sí | Texto libre mal usado; anotaciones quemadas no declaradas; geometría reconocible |
| T-11 | I | Mesa robada con casos y sesiones en disco | Revocación; boletos de vigencia corta; cifrado de disco del equipo | desp. | Sin borrado remoto; el cifrado de disco es un supuesto del equipo |
| T-12 | I | Fuga por registros de diagnóstico | Política de registro: sin tokens, sin cuerpos, sin contenido de casos; prueba en el pipeline | sí | Mensajes de error de bibliotecas de terceros |
| T-13 | I | Operación de la plataforma lee datos de un *tenant* | `platform_admin` sin permisos sobre casos, sesiones ni auditoría | sí | Acceso directo a la infraestructura por debajo de la aplicación |
| T-14 | D | Inundación de mensajes desde una mesa comprometida | Tamaño máximo de carga; descarte y conteo en el puente; cuotas en el *broker* | desp. | Degradación hasta que actúe la cuota |
| T-15 | D | Agotar recursos con subidas grandes | Límites de tamaño y de entradas; extracción en área temporal | sí | Costo transitorio |
| T-16 | D | Caída de la nube o de la red | La mesa ensaya sin conexión; almacenar y reenviar | sí | No se publican casos ni se emiten boletos durante la caída |
| T-17 | E | Escalada entre roles | Matriz única; ningún endpoint sin regla; prueba de cada rol contra cada endpoint | sí | Los roles vienen del proveedor de identidad: su administración queda fuera |
| T-18 | E | Una mesa accede a recursos de personas o de otra mesa | Rol `device` limitado a la API de dispositivo; identidad tomada del token | sí | — |
| T-19 | T | Dependencia o imagen comprometida | Versiones fijadas; dependencias mínimas | desp. | Sin lista de materiales ni firma de imágenes en v0.1 |
| T-20 | T | Manipular el reloj de una mesa para alargar un boleto | Marca de la mayor hora vista; retroceso ⇒ reloj no fiable | sí | Adelantar el reloj antes de `not_before` no se detecta sin conexión; atrasarlo menos que la tolerancia tampoco |
| T-21 | T | Repetir un comando antiguo | `cmd_id`, vencimiento, memoria de comandos en la mesa | sí | — |
| T-22 | I | Leer mensajes retenidos de otra mesa | ACL por mesa; los retenidos no llevan contenido clínico, pero sí boletos con identificadores opacos | desp. | Error de configuración del *broker* |
| T-23 | S, T | Cliente no autorizado en el WebSocket local | Escucha solo en la interfaz de bucle local; validación y límite de tamaño; entradas simuladas solo si la configuración las habilita | sí | **Sin autenticación**: cualquier proceso del equipo puede enviar órdenes |
| T-24 | S, T | Suplantar al nodo periférico en el enlace serie | CRC; falla segura ante silencio | sí | El enlace no está autenticado; un dispositivo intermedio podría ocultar una parada |
| T-25 | S | Una persona no autorizada opera la mesa | El boleto lista a los usuarios; el operador se elige entre ellos | sí | **No hay prueba de identidad en la mesa**: quien esté presente puede ser elegido |
| T-26 | E | Arrancar una mesa dada de alta en configuración de desarrollo para ensayar sin boleto o sin verificar la firma del paquete | Solo se activa con un ajuste explícito de la configuración local; queda declarada en `hello` (`session.ticket_required` falso, `case.signature_verified` falso), en la cabecera `session_start` (`ticket_id` nulo, `case_signature_verified` falso) y a la vista en el visor; la nube señala y audita las sesiones que llegan así (propuesta de [09, sección 4.3](09-nube.md#43-recepción-de-un-registro-de-sesión-uc-31)) | sí | Quien administre el equipo puede activarla; una sesión así que no se sube no deja rastro en la nube |

## 3. Controles

### 3.1 Autenticación

| Quién | Ante qué | Mecanismo |
|---|---|---|
| Personas | API | JWT *bearer* del proveedor OIDC del hospital; se validan firma, `exp`, `nbf`, `iss` y `aud`; el token lleva `tenant_id` y roles |
| Mesa | *Broker* | TLS mutuo con su certificado; identificador de cliente igual a `device_id` |
| Mesa | API | Token de dispositivo de vida corta obtenido con una prueba de posesión de su clave ([08, sección 2.3](08-iot-dispositivo-y-flota.md#23-autenticación-de-la-mesa-por-https)) |
| Mesa nueva | API | Token de alta de un solo uso |
| Puente | *Broker* | Credencial propia del puente (certificado o la que exija el producto) [S] |
| Consola | Runtime | Ninguno; solo interfaz de bucle local (T-23) |

La alternativa de autenticar a la mesa por HTTPS con TLS mutuo se descartó para v0.1 porque
depende de la entrada HTTPS de cada despliegue y no se puede probar en el entorno de
construcción. Es compatible con el diseño y puede añadirse.

### 3.2 Autorización y aislamiento

- **Matriz única** de permisos por endpoint y rol, declarada en un solo lugar y verificada por
  una prueba que recorre todos los endpoints registrados
  ([09, sección 3](09-nube.md#3-superficie-de-la-api)).
- **Separación de funciones:** quien sube un paquete no hace su control de calidad; solo un
  `surgeon` aprueba; la aprobación vale para un `manifest_sha256` exacto y caduca con cualquier
  paquete nuevo.
- **Aislamiento por *tenant*** en cuatro lugares: repositorios de datos, prefijo de las claves de
  objeto, niveles del tópico MQTT y claves criptográficas (una CA y una clave de boletos por
  *tenant*).
- **La mesa decide con documentos firmados**, no con el canal: un boleto o un paquete que no
  verifican no valen aunque lleguen por el canal correcto.

### 3.3 Documentos firmados

Ed25519 sobre la **secuencia exacta de bytes**, sin canonicalizar
([`signed-documents.md`](../contracts/specs/signed-documents.md),
[ADR-006](adr/ADR-006-firma-ed25519-separada.md)). Tres documentos: manifiesto del paquete
(firma separada), boleto de ensayo y manifiesto de actualización (sobre con `payload`, `sig`,
`key_id`). Cada clave del almacén de confianza tiene usos permitidos; una firma válida con una
clave sin el uso requerido se rechaza como clave desconocida.

### 3.4 Cifrado

| Tramo | Requisito | Estado |
|---|---|---|
| Mesa ↔ *broker* | TLS con autenticación mutua | Depende del *broker* y del despliegue; no verificado |
| Mesa y personas ↔ API | TLS con servidor autenticado | Depende del despliegue |
| API y puente ↔ base de datos, almacén, *broker* | TLS dentro de la instalación | Depende del despliegue |
| Datos en reposo en la nube | Cifrado del servicio de base de datos y del almacén | Depende del proveedor |
| Datos en reposo en la mesa | Cifrado de disco del equipo | Supuesto; no lo implementa el proyecto |
| Runtime ↔ consola | Sin cifrar, en la interfaz de bucle local | Decisión de v0.1 |

### 3.5 Validación de entradas

- Todo mensaje que cruza una frontera se valida contra su esquema de `contracts/` antes de
  usarse; lo que no valida se descarta y se cuenta.
- La subida de paquetes se extrae en un área temporal, rechaza rutas hostiles y limita tamaños.
- Los nombres de blob y los identificadores usados en rutas o claves de objeto cumplen patrones
  cerrados del contrato.
- El firmware limita el tamaño de trama recibida y no interpreta nada antes de comprobar el CRC.

### 3.6 Secretos y registros

- El repositorio no contiene secretos (RNF-21). Las claves y certificados de prueba se generan
  al ejecutar las pruebas; los vectores públicos de `contracts/` están rotulados como tales.
- Los secretos de un despliegue entran por variables o por el mecanismo de secretos del
  orquestador; los ejemplos solo traen marcadores.
- Los registros de diagnóstico no contienen tokens, claves, cuerpos de peticiones, contenido de
  casos ni valores de atributos identificadores (RNF-26).

## 4. Gestión de claves

| Clave | Algoritmo | Dónde nace | Dónde vive la privada | Quién verifica | Rotación en v0.1 |
|---|---|---|---|---|---|
| Firma de paquetes (uso `bundle`) | Ed25519 | En el hospital, con `starkpel-pipeline keys generate` | En el hospital, en un archivo protegido fuera de todo repositorio. **Nunca en la nube** | Nube al registrar; mesa al sincronizar y al cargar | Registrar la nueva, firmar con ella, revocar la anterior; las mesas la conocen repitiendo el alta |
| Firma de boletos (uso `ticket`) | Ed25519 | Proveedor de claves de la nube, una por *tenant* | Proveedor de claves | Mesa | Igual; los boletos vigentes firmados con la anterior dejan de aceptarse en mesas que la olviden |
| Firma de versiones (uso `ota`) | Ed25519 | Fuera de la nube, en el proceso de publicación de versiones | Custodia del equipo de publicación; fuera del alcance de v0.1 | Mesa | No definida |
| CA de dispositivos | ECDSA P-256 [S] | Proveedor de claves, una por *tenant* | Proveedor de claves | *Broker* y API | No definida; exigiría repetir el alta de la flota |
| Identidad de la mesa | ECDSA P-256 [S] | En la mesa, durante el alta | En la mesa; no se exporta | *Broker* y API | Repetir el alta |
| Firma de tokens de dispositivo | Asimétrico, por configuración | Proveedor de claves | Proveedor de claves | API | Por configuración |
| Tokens de personas | Del proveedor de identidad | Fuera de STARKPEL | Fuera de STARKPEL | API, con las claves públicas configuradas | La del proveedor |

Reglas:

- **Proveedor de claves** es una interfaz con una operación de firma; las claves no se leen. En
  desarrollo es un archivo con permisos restringidos. La implementación sobre un servicio de
  custodia es un punto de extensión **no implementado**.
- **Compromiso de la clave de paquetes:** revocarla en la nube impide registrar paquetes nuevos
  con ella. Los casos ya firmados deben retirarse y volver a empaquetarse; es una decisión del
  *tenant* (UC-36). Las mesas siguen confiando en la clave hasta que se repite su alta: es un
  límite de v0.1.
- **Compromiso de la clave de boletos:** quien la tenga puede autorizar sesiones sobre casos que
  la mesa ya tiene. Mitigación: sustituir la clave y repetir el alta de las mesas. No hay un
  mecanismo más rápido en v0.1.
- Un `key_id` desconocido es siempre un rechazo.

## 5. Privacidad por diseño

### 5.1 Principios

1. **La desidentificación ocurre en el hospital**, antes de que nada salga
   ([ADR-007](adr/ADR-007-desidentificacion-en-el-hospital.md)). La nube no tiene ninguna ruta
   que acepte archivos DICOM.
2. **El MVP no admite el estudio del propio paciente:** solo fantomas sintéticos y estudios de
   biblioteca desidentificados (`source.kind`).
3. **Minimización:** las personas figuran con identificadores opacos; no se registra quién
   observa; ningún campo está pensado para datos de pacientes.
4. **La correspondencia entre un caso y una persona no existe en STARKPEL.** Si el hospital la
   conserva, lo hace en sus propios sistemas.
5. **Honestidad sobre los límites:** ningún texto presenta la desidentificación como garantía de
   anonimato.

### 5.2 Inventario de datos

| Dato | Dónde está | ¿Puede contener datos personales? | Control |
|---|---|---|---|
| Estudio DICOM original | Solo en el hospital | Sí | Fuera de STARKPEL; el pipeline no escribe en el directorio de entrada |
| Secreto de derivación de identificadores | Solo en el hospital | Indirectamente | Archivo local; no se sube ni se registra |
| Serie desidentificada e informe | Solo en el hospital | Riesgo residual | No se suben |
| Constancia de desidentificación | Dentro del manifiesto firmado | No por diseño: herramienta, perfil, conteos, límites | Esquema cerrado |
| Geometría del caso | Nube y mesas | Riesgo residual de reconocimiento, no evaluado | Solo geometría derivada |
| Título del caso, `scope_note`, motivos, anotaciones | Nube, mesas, registros | Sí, si alguien escribe lo que no debe | Longitud acotada; advertencia en la interfaz; excluidos de los registros de diagnóstico |
| Identificadores de usuario | Boletos, auditoría, registros de sesión | Seudónimos: el proveedor de identidad los resuelve | Opacos; nunca nombre ni correo |
| Cuadros de manos | Registro de sesión | Movimiento de las manos del operador; su carácter biométrico es un punto por verificar con asesoría legal | Solo articulaciones; sin imagen; acceso por rol y auditado |
| Telemetría y eventos | Nube | No | Sin contenido de casos |
| Archivos de diagnóstico | Nube | No por diseño | Nunca incluyen registros de sesión ni datos de casos |

### 5.3 Límites declarados de la desidentificación

- Es un **subconjunto declarado** de un perfil de confidencialidad, no una implementación
  completa ni validada. El README del pipeline lista los atributos que trata.
- Las anotaciones quemadas en los píxeles se detectan **solo por el atributo que las declara**;
  no se analiza la imagen.
- Los atributos privados se eliminan; no se interpreta su semántica.
- La propia anatomía puede permitir reconocer a una persona; no se evalúa.
- La autorización para usar un estudio como caso de biblioteca se obtiene fuera del software.

## 6. Auditoría

| Aspecto | Diseño |
|---|---|
| Qué se audita | Toda escritura de dominio; toda lectura de datos de casos y de sesiones; rechazos por rol; alta, revocación y emisión de boletos; eliminaciones |
| Contenido | Quién (identificador opaco o mesa), qué acción, sobre qué recurso, cuándo, con qué resultado. **Sin contenido del caso** |
| Integridad | Cadena de *hashes* por *tenant*; solo inserción; la escritura va en la transacción de la operación |
| Verificación | A petición del `tenant_admin`; recorre la cadena e informa del primer eslabón roto |
| Acceso | `tenant_admin` de su *tenant*; `platform_admin` no la lee |
| En la mesa | El registro de sesión, con su propia cadena, es la auditoría de lo ocurrido en el ensayo |

Límites: la cadena detecta la alteración o eliminación de filas, pero no protege frente a quien
pueda reescribirla entera. Anclarla fuera de la base (puntos de control firmados) es una mejora
propuesta por el análisis de nube y no prevista en v0.1. Las lecturas que hace la operación de
la plataforma por debajo de la aplicación no pasan por esta auditoría.

## 7. Retención y eliminación

Este proyecto **no fija plazos de retención**: dependen de cada hospital y del marco legal
aplicable. El diseño los trata como parámetros del *tenant* sin valor por defecto.

| Dato | Mecanismo de eliminación | Notas |
|---|---|---|
| Caso y sus paquetes | A petición del `tenant_admin`; exige retirarlo o archivarlo antes si está publicado | Borrado lógico inmediato; físico en un plazo acotado [P] |
| Registro de sesión y su índice | A petición del `tenant_admin` | Se eliminan aparte del caso |
| Copias en las mesas | Al salir de `desired.cases`; las sesiones, tras confirmarse su subida y un plazo [P] | Una mesa sin conexión conserva su copia hasta reconectar |
| Telemetría | Purga por antigüedad, configurable | Sin contenido de casos |
| Auditoría | **No se elimina** con estas operaciones | Su retención es una decisión por tomar con asesoría legal |
| Copias de seguridad | Expiran por rotación | El plazo depende del despliegue; no verificable aquí |
| Constancia de eliminación | Permanece | Identificadores, quién, cuándo, motivo; sin contenido |

No están diseñados: la retención automática por plazo, el bloqueo de eliminación por obligación
de conservación y la baja completa de un *tenant* con borrado certificado. La eliminación en el
almacén depende de las garantías del servicio elegido.

## 8. Marco por verificar con asesoría legal

Este proyecto no contiene análisis jurídico. Los siguientes asuntos condicionan el uso del
sistema fuera de un entorno de investigación y deben resolverse con asesoría legal y con el
comité o la autoridad que corresponda en cada institución:

| Asunto | Qué aporta el diseño para examinarlo |
|---|---|
| Protección de datos personales y de datos de salud | Desidentificación en origen, minimización, inventario de datos (5.2), eliminación con constancia |
| Uso secundario de estudios de imagen como casos de biblioteca | El software no gestiona la autorización: la da por obtenida fuera |
| Calificación como dispositivo médico o como software sanitario | El sistema se declara prototipo de investigación, no afirma eficacia y rotula todo valor como ilustrativo |
| Valor probatorio de aprobaciones, registros y auditoría | Identidad autenticada, vínculo con el *hash* del paquete, cadenas de *hashes* |
| Tratamiento del movimiento de las manos del operador | Solo articulaciones, sin imagen; acceso restringido y auditado |
| Residencia y transferencia de datos | Una instalación por región |

## 9. Lo que no se hizo

- Ninguna prueba de penetración, revisión externa ni análisis de cumplimiento.
- Sin elemento seguro en la mesa, sin arranque verificado, sin borrado remoto.
- Sin autenticación en el WebSocket local ni en el enlace serie.
- Sin prueba de identidad del operador ante la mesa.
- Sin un control técnico que impida arrancar una mesa dada de alta en configuración de
  desarrollo (T-26): solo queda rotulada y, si la sesión se sube, señalada.
- Sin lista de tokens revocados, sin puntos de control externos de la auditoría, sin firma del
  registro de sesión por la mesa.
- Sin lista de materiales de software ni firma de imágenes.
- Las ACL del *broker* y el cifrado en tránsito y en reposo dependen de un despliegue que no se
  ejecutó.
