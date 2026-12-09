# Contratos de STARKPEL (v1)

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Esta carpeta contiene las interfaces independientes del lenguaje que comparten el firmware del
periférico (C99), los *crates* del equipo de borde (Rust), los servicios (Python) y el visor
(TypeScript). Es la única fuente de verdad sobre formatos de datos, protocolos y convenciones:
si el código y un contrato discrepan, el error está en el código o hay que cambiar el contrato
aquí, con sus ejemplos y vectores, antes de cambiar el código.

Todos los identificadores, títulos, claves y datos de los ejemplos y vectores son ficticios y se
generan con código. No hay datos de personas ni de pacientes.

## 1. Qué hay aquí

| Carpeta | Contenido |
|---|---|
| `jsonschema/` | 25 esquemas JSON Schema Draft 2020-12, estrictos (objetos cerrados), con descripciones en inglés. |
| `specs/` | Especificaciones en español: tablas de bytes, tipos, unidades, comportamiento exigido y casos límite. |
| `examples/valid/<esquema>/` | Documentos que deben validar contra `jsonschema/<esquema>.schema.json`. |
| `examples/invalid/<esquema>/` | Documentos que deben ser rechazados, con `README.md` (qué restricción viola cada uno) y `expectations.json` (lo mismo, legible por máquina). |
| `vectors/` | Vectores de prueba generados con código: CRC, COBS, tramas del periférico, tramas binarias del WebSocket, poses de mano, *hash* de estado, cadena y veredictos del registro de sesión, firmas y claves públicas que deben rechazarse. |
| `tools/` | `gen_vectors.py`, `gen_examples.py`, `validate.py` y `requirements.txt`. |

### Especificaciones

| Archivo | Tema | Vectores asociados |
|---|---|---|
| `specs/coordinate-frames.md` | Marco de la mesa, unidades, cuaterniones, tiempo, orden de las 26 articulaciones, mano sintética canónica. | `hand-poses.json` |
| `specs/pedal-protocol.md` | Protocolo serie del periférico de pedales: trama, CRC, COBS, cargas, orden de comprobaciones, `seq`, `uptime_ms`, comportamiento del nodo y del equipo de borde. | `crc16-ccitt-false.json`, `cobs.json`, `pedal-frames.json` |
| `specs/ws-protocol.md` | WebSocket `/ws/v1` entre el runtime de borde y el visor: sobre JSON, mensajes, órdenes, supervisor, armado de herramientas, tramas binarias `SPK1`. | `ws-binary-frames.json` |
| `specs/case-bundle.md` | Paquete de caso: `manifest.json`, `manifest.sig`, blobs, verificación al cargar. | `signed-envelope.json` (firma separada) |
| `specs/session-log.md` | Registro de sesión en JSON Lines con cadena de *hashes*, tipos de registro, `state_hash`, reproducción y veredictos. | `session-log-chain.*`, `state-hash.json` |
| `specs/mqtt-topics.md` | Tópicos MQTT, sobre, reglas de ACL, presencia, sombra del dispositivo, telemetría, eventos, comandos y OTA. | — |
| `specs/signed-documents.md` | Documentos firmados con Ed25519: sobre, almacén de confianza, boleto de ensayo, manifiesto OTA, firma separada. | `signed-envelope.json`, `ed25519-small-order-keys.json` |
| `specs/input-script.md` | Guion de entradas sintéticas para pruebas deterministas del runtime. | `hand-poses.json` |

Cada especificación termina con dos secciones: «Decisiones del contrato» (lo que el encargo no
definía y se fijó aquí) y «Límites / no implementado».

### Esquemas

| Esquema | Describe | Especificación |
|---|---|---|
| `common` | Definiciones compartidas (`$defs`): identificadores, tiempos, vectores, enumeraciones, medidas, anotaciones, avisos, riesgos, plan. No tiene restricciones en la raíz. | varias |
| `hand-frame` | Cuadro de manos (hasta dos manos, 26 articulaciones). | `coordinate-frames.md` |
| `peripheral-state` | Estado del periférico visto por el equipo de borde, con contadores. | `pedal-protocol.md` |
| `gesture-event` | Evento de gesto con sus parámetros. | `ws-protocol.md` |
| `runtime-command` | Las 16 órdenes del runtime (`name` + `params`). | `ws-protocol.md` |
| `view-set-description` | Conjunto de vistas del campo de luz y mosaico. | `ws-protocol.md`, `coordinate-frames.md` |
| `ws-server-message`, `ws-client-message` | Mensajes JSON del WebSocket en cada sentido. | `ws-protocol.md` |
| `case-manifest`, `procedure-template`, `deid-attestation` | `manifest.json` del paquete de caso y sus partes. | `case-bundle.md` |
| `session-log-record` | Una línea del registro de sesión. | `session-log.md` |
| `mqtt-envelope` | Sobre común de todos los mensajes MQTT (valida también `data` según `schema`). | `mqtt-topics.md` |
| `presence`, `shadow-desired`, `shadow-reported`, `telemetry-metrics`, `telemetry-latency`, `device-event`, `command-request`, `command-response` | Contenido (`data`) de cada tópico. | `mqtt-topics.md` |
| `signed-envelope`, `rehearsal-ticket`, `ota-manifest` | Sobre firmado y los dos documentos que transporta. | `signed-documents.md` |
| `input-script` | Guion de entradas. | `input-script.md` |

## 2. Cómo se resuelven las referencias entre esquemas

Cada esquema tiene `$id` = `urn:starkpel:contracts:v1:<nombre>` y vive en
`jsonschema/<nombre>.schema.json`. Una URN no puede ser la base de una referencia relativa, así
que las referencias entre archivos son **absolutas**
(`"$ref": "urn:starkpel:contracts:v1:common#/$defs/vec3"`). Un validador debe cargar los 25
archivos y registrarlos por su `$id` antes de validar; no hay nada que descargar. En Python
(comprobado en este entorno con `jsonschema` 4.26 y `referencing` 0.37):

```python
import json, pathlib
from jsonschema import Draft202012Validator
from referencing import Registry, Resource

docs = [json.loads(p.read_text(encoding="utf-8")) for p in pathlib.Path("jsonschema").glob("*.schema.json")]
registry = Registry().with_resources([(d["$id"], Resource.from_contents(d)) for d in docs])
schema = next(d for d in docs if d["$id"] == "urn:starkpel:contracts:v1:hand-frame")
Draft202012Validator(schema, registry=registry).validate(instance)
```

En otros lenguajes el procedimiento es el mismo: registrar todos los documentos por `$id` y
compilar después el esquema deseado. En JavaScript, con ajv (comprobado en este entorno con ajv
8.20.0 y Node 22):

```js
import Ajv2020 from "ajv/dist/2020.js";
const ajv = new Ajv2020({ strict: true, strictTypes: false, strictRequired: false, allowUnionTypes: true });
for (const doc of docs) ajv.addSchema(doc);              // los 25 documentos, registrados por su $id
const validate = ajv.getSchema("urn:starkpel:contracts:v1:hand-frame");
```

Los esquemas no usan `format`, así que no hace falta `ajv-formats`. Con `strict: true` sin más
opciones ajv solo compila 14 de los 25 esquemas: varios subesquemas de `if` / `then` / `else`
usan `required`, `properties`, `maxItems` o `contains` sin repetir `type`, y un `metric` admite
un tipo unión. Son esquemas válidos según el metaesquema 2020-12; las tres opciones indicadas
desactivan solo esos avisos de estilo.

### Reglas para que todos los validadores coincidan

1. **Patrones.** Todos los `pattern` terminan en `(?!\n)$` en lugar de `$`. En el motor `re` de
   Python, `$` también coincide justo antes de un salto de línea final, de modo que con `$` una
   cadena como `<sha256>\n` validaba en Python y no en JavaScript ni en Rust. Con el sufijo
   actual los tres motores rechazan cualquier carácter tras el último. Un patrón nuevo debe
   terminar igual y no usar clases cuyo significado cambia entre motores (`\s`, `\w`, `\d`): se
   escriben los rangos (`[0-9]`, `[!-~]`).
2. **JSON estricto.** Todo documento JSON de estos contratos (mensajes, líneas del registro de
   sesión, manifiestos, cargas firmadas) es UTF-8 **sin BOM**, **sin claves duplicadas** en ningún
   nivel y sin `NaN` ni `Infinity`. Los analizadores habituales aceptan parte de eso por defecto
   y lo resuelven de forma distinta, así que el receptor debe configurarlo: en Python,
   `json.loads(texto, object_pairs_hook=…, parse_constant=…)` rechazando duplicados y constantes
   (función `strict_json_loads` de `tools/validate.py`); en Rust, un visitante de `serde` que
   detecte claves repetidas; en JavaScript, `JSON.parse` ya rechaza `NaN` y el BOM (si los bytes
   se decodifican con `TextDecoder`, hay que crearlo con `ignoreBOM: true` y `fatal: true` para
   que no elimine el BOM ni sustituya los bytes inválidos antes de analizar), pero **conserva la
   última** clave duplicada sin avisar, por lo que hace falta un analizador que las detecte.
3. **Enteros.** Los enteros de 64 bits no viajan en JSON: todo entero está en 0..2^53−1 (o en un
   rango menor). Donde un contrato exige un *literal* entero (`seq` y `t_ns` del registro de
   sesión), `12.0` y `1.2e1` no lo son aunque JSON Schema los considere enteros.
4. **Fechas.** Se comparan como instantes y se rechazan las que no existen en el calendario
   (`specs/coordinate-frames.md`, sección 1).
5. **base64url.** Se decodifica con un decodificador estricto (`specs/signed-documents.md`,
   sección 5).

Lo que un esquema no puede expresar (coherencia entre campos, tamaños de blobs, orden temporal)
está en la sección «Restricciones que el esquema no expresa» de la especificación correspondiente
y también es obligatorio.

## 3. Cómo validar

Hace falta Python 3 y `uv` (probado con Python 3.13.18 y uv 0.11.32 en Linux x86_64; no se ha
probado con otras versiones). Desde esta carpeta:

```sh
uv venv .venv
uv pip install --python .venv/bin/python -r tools/requirements.txt
.venv/bin/python tools/validate.py
```

`validate.py` termina con código distinto de cero si cualquier comprobación falla. Comprueba:

1. **Esquemas**: son Draft 2020-12 válidos, tienen el `$id` esperado, todas las referencias se
   resuelven y los objetos son cerrados.
2. **Ejemplos**: los válidos validan; cada inválido se rechaza por la restricción que declara
   `expectations.json` (puntero JSON y palabra clave) y aparece en el `README.md` de su carpeta;
   hay al menos dos válidos y dos inválidos por esquema.
3. **Coherencia de los ejemplos** más allá del esquema: tamaños y nombres de blobs en los
   manifiestos, la fórmula de los rectángulos del mosaico en los conjuntos de vistas, y que el
   valor de cada medida es la distancia entre sus dos puntos (una `distance_to_landmark` termina
   en el punto más cercano de la geometría de la marca).
4. **Vectores**: se recalculan todos con implementaciones de referencia escritas en `validate.py`
   de forma independiente de `gen_vectors.py` (CRC bit a bit, COBS byte a byte, receptor de tramas
   en flujo, cinemática de la mano, *hash* de estado, verificador del registro de sesión con sus
   veredictos y motivos, aritmética de la curva para las claves de orden pequeño).
5. **Firmas**: las firmas Ed25519 de prueba verifican con la clave pública de prueba, los casos
   que deben fallar fallan, el decodificador base64url estricto rechaza las variantes no
   canónicas, y los sobres firmados incrustados en los ejemplos verifican.
6. **Generadores**: `gen_vectors.py --check` y `gen_examples.py --check` no encuentran diferencias
   con lo que hay en disco.

Resultado medido en este entorno (Linux x86_64, Python 3.13.18, `jsonschema` 4.26.0,
`referencing` 0.37.0, `cryptography` 51.0.1) con `tools/validate.py` y un entorno virtual creado
fuera del repositorio:

```text
section                             passed  failed
schemas                                844       0
examples                              1215       0
example-consistency                     55       0
vectors/crc16-ccitt-false               25       0
vectors/cobs                            38       0
vectors/pedal-frames                   101       0
vectors/ws-binary-frames                20       0
vectors/hand-poses                      18       0
vectors/state-hash                       5       0
vectors/session-log-chain               48       0
vectors/signed-envelope                 34       0
vectors/ed25519-small-order-keys        35       0
examples/embedded-signatures             8       0
generators                               4       0
TOTAL                                 2450       0
CRC-16/CCITT-FALSE check value for ASCII '123456789': 0x29B1
NOTE: lenient_signature with the installed 'cryptography' library, key not rejected first: accepted for 3 of 3 messages (informative; the contract rejects the key at load)
RESULT: OK
```

El valor de comprobación del CRC-16/CCITT-FALSE (polinomio 0x1021, valor inicial 0xFFFF, sin
reflexión, sin XOR final) para la cadena ASCII `123456789` es **0x29B1**. Se obtuvo en este entorno
con tres implementaciones: la de tabla de `gen_vectors.py`, la de bit a bit de `validate.py` y
`binascii.crc_hqx` de la biblioteca estándar de Python.

La línea `NOTE` no es una comprobación: informa de lo que hace la biblioteca instalada con una
clave de orden pequeño si no se rechaza antes (`specs/signed-documents.md`, sección 4).

Opciones: `--skip-generators` omite el punto 6; `-v` imprime cada comprobación.

## 4. Ejemplos

- `examples/valid/<esquema>/<caso>.json` y `examples/invalid/<esquema>/<caso>.json`.
- En la carpeta `common` el nombre del archivo indica la definición que se valida:
  `<definición>.<caso>.json` se valida contra `common#/$defs/<definición>`.
- Cada inválido es un ejemplo válido con **un** cambio. `expectations.json` dice dónde y por qué
  palabra clave debe fallar según la biblioteca de referencia (`python-jsonschema`); otras
  bibliotecas pueden informar el mismo fallo con otro puntero u otra palabra clave, así que para
  una implementación en otro lenguaje lo exigible es que el documento **se rechace**. Medido en
  este entorno con ajv 8.20.0: los 150 válidos se aceptan, los 148 inválidos se rechazan y 145
  de las 148 parejas (puntero, palabra clave) coinciden; las 3 restantes son solo de atribución
  (ajv informa `maxContains` como `contains`, y un subesquema `false` en el miembro prohibido en
  lugar de en el objeto que lo contiene).
- Los ejemplos se generan con `tools/gen_examples.py`; no se editan a mano. Las articulaciones de
  las manos, los sobres firmados y los registros de sesión que aparecen en ellos se toman de
  `vectors/`, de modo que ejemplos y vectores describen la misma sesión ficticia.
- Excepción: los tres archivos de `examples/valid/view-set-description/` son la salida del propio
  *crate* `starkpel-lightfield` (`ViewRig::describe` y `with_quilt`, serializados con
  `serde_json`) para estos parámetros, y `gen_examples.py` los trata como entradas:

  | Archivo | Vistas | Cono | Distancia focal | FOV vertical | Aspecto | Cerca / lejos | Espaciado, colocación | Mosaico | Profundidad |
  |---|---|---|---|---|---|---|---|---|---|
  | `rig-8-views-quilt-4x2.json` | 8 | 40° | ≈ 0,695 m (del ojo en `[0, 0.45, 0.60]` al punto `[0, 0.10, 0]`) | 20° | 16:9 | 0,2 / 2,0 m | ángulo igual, alineado al borde | 4 × 2, 2048 × 1024 px, origen abajo-izquierda | −1..1 |
  | `rig-5-views-quilt-3x2.json` | 5 | 30° | 0,75 m | 25° | 4:3 | 0,25 / 1,5 m | desplazamiento igual, centrado en zona | 3 × 2, 1536 × 768 px, origen arriba-izquierda | 0..1 |
  | `rig-1-view-no-quilt.json` | 1 | 10° | 0,5 m | 30° | 1:1 | 0,1 / 1,0 m | ángulo igual, alineado al borde | sin mosaico | −1..1 |

  Los valores son ilustrativos y no describen ninguna pantalla concreta. El programa que los
  produjo no está en el repositorio; el *crate* incluye un ejemplo que imprime un documento del
  mismo tipo con otros parámetros (`cargo run -p starkpel-lightfield --example view_set_json`).

## 5. Vectores

| Archivo | Contenido |
|---|---|
| `crc16-ccitt-false.json` | CRC de entradas conocidas, incluido el valor de comprobación. |
| `cobs.json` | Codificación y decodificación COBS, con casos de error (incluida la precedencia cuando una entrada tiene dos defectos). |
| `pedal-frames.json` | Tramas del periférico válidas e inválidas, en crudo y codificadas, con el motivo de rechazo esperado; flujos con tramas truncadas, ruido con y sin delimitador (`overflow`), seguimiento de `seq` (vueltas, pérdidas, anomalías y continuación tras una anomalía) y vueltas de `uptime_ms`. |
| `ws-binary-frames.json` | Tramas binarias `SPK1` válidas e inválidas, con el orden de validación. |
| `hand-poses.json` | Las 26 articulaciones de cada pose de la mano sintética canónica. |
| `state-hash.json` | Preimagen y SHA-256 del *hash* de estado de la simulación. |
| `session-log-chain.jsonl` y `.expected.json` | Registro de sesión mínimo, los *hashes* esperados de cada línea y el resultado completo de la verificación (`expected`). `cases` contiene 22 archivos pequeños (en `content_hex`) con su resultado: los cuatro veredictos, los ocho motivos de `invalid` y los casos en que el esquema falla sin cambiar el veredicto. |
| `session-log-chain.truncated.jsonl`, `session-log-chain.tampered.jsonl` | El mismo registro truncado y alterado; el resultado esperado de cada uno está en `negative.*.expected` de `session-log-chain.expected.json`. |
| `signed-envelope.json` | Boleto de ensayo y manifiesto OTA firmados, firma separada, clave **pública** de prueba y casos que deben fallar. |
| `ed25519-small-order-keys.json` | Las 14 codificaciones de las 8 claves públicas de orden pequeño, que el almacén de confianza rechaza al cargarlas, una codificación que no es un punto de la curva, una clave que sí debe aceptarse y una firma que un verificador permisivo acepta para cualquier mensaje. Determinista; no interviene ninguna clave privada. |

`tools/gen_vectors.py` genera todos los vectores. Es determinista salvo en la firma: la clave
privada de prueba se crea en memoria, se usa y se descarta; **no está en el repositorio**. Por
eso `signed-envelope.json` solo se escribe si falta o si se pide con `--renew-signature`, lo que
produce un par de claves nuevo; después hay que ejecutar `tools/gen_examples.py`, porque algunos
ejemplos incrustan esos sobres. La clave de prueba se llama
`test-vector-key-not-for-production` y no debe figurar en el almacén de confianza de ningún
despliegue.

```sh
.venv/bin/python tools/gen_vectors.py            # escribe los vectores deterministas
.venv/bin/python tools/gen_vectors.py --check    # compara con el disco sin escribir
.venv/bin/python tools/gen_examples.py           # escribe los ejemplos
.venv/bin/python tools/gen_examples.py --check   # compara con el disco sin escribir
```

## 6. Política de versiones

Esta es la versión 1 de los contratos. El número aparece en varios sitios; un receptor que
encuentra otro valor hace lo que indica la tabla y nunca intenta interpretar el contenido:

| Ámbito | Dónde está la versión | Valor | Ante otro valor |
|---|---|---|---|
| Esquemas | `$id` (`urn:starkpel:contracts:v1:…`) | v1 | — |
| Protocolo del periférico | `proto_version` (primer byte de la trama) | 1 | Trama rechazada y contada (`unknown_version`); sin tramas válidas, el periférico se considera perdido (parada activa). |
| WebSocket | ruta `/ws/v1`; `protocol_version` | 1 | `error` `unsupported_version` y cierre. |
| Tramas binarias del WebSocket | `magic` `SPK1` | — | Trama descartada (`bad_magic`). |
| Paquete de caso | `bundle_format` | 1 | `unsupported_format`; el caso no se carga. |
| Registro de sesión | `log_format` en `session_start` | 1 | La cadena se puede verificar; el contenido no se interpreta ni se reproduce. |
| MQTT | prefijo `starkpel/v1/`; `schema` = `<nombre>/1` | 1 | Mensaje descartado y contado. |
| Documentos firmados | `ticket_format`, `ota_format` | 1 | `unsupported_format`. |
| Guion de entradas, conjunto de vistas, plantilla, constancia | `script_format`, `format_version`, `template_format`, `attestation_format` | 1 | El documento no valida. |

Los esquemas son estrictos: un objeto no admite miembros que el esquema no nombra. Por eso
conviene precisar qué significa «aditivo».

**Cambios aditivos (se hacen dentro de v1).** Todo documento que era válido sigue siéndolo y
significa lo mismo:

- añadir un miembro **opcional** a un objeto que no sea un documento firmado;
- añadir un valor en los puntos de extensión que las especificaciones declaran abiertos (lista
  siguiente);
- añadir esquemas, tópicos, vectores o ejemplos nuevos;
- aclarar una especificación sin cambiar el comportamiento exigido.

Un cambio aditivo no rompe a quien produce, pero un consumidor que valida con una copia anterior
del esquema rechazará los documentos que usen lo añadido. En este repositorio todos los
componentes se construyen con la misma revisión de `contracts/`; cuando dos partes pueden estar en
revisiones distintas (mesa y nube, registros de sesión antiguos) el orden es **primero los
consumidores, después los productores**, y solo se puede contar con la tolerancia de estos puntos
de extensión:

| Punto de extensión | Comportamiento del receptor v1 |
|---|---|
| `type` de un mensaje del servidor WebSocket, `kind` de un `event` | El cliente lo ignora y sigue. |
| `msg_type` de una trama binaria | Se ignora sin contar error. |
| `kind` de un registro de sesión | El lector verifica la cadena con él, lo lista en `schema_errors` y no lo interpreta. Un tipo nuevo de **entrada** exige `log_format` 2. |
| Miembros de nivel superior de la sombra `desired` | La mesa aplica lo que conoce y lista el resto en `desired_ignored_fields`. |
| `name` de un comando MQTT | La mesa responde `rejected` con `unknown_command`. |
| `detail.code` de una respuesta de comando | Un código desconocido se trata como error genérico. |

**Cambios que rompen la compatibilidad (exigen versión nueva del ámbito afectado).**

- quitar o renombrar un miembro, o cambiar su tipo, su unidad o su significado;
- añadir un miembro obligatorio, o hacer obligatorio uno opcional;
- estrechar una restricción (rango, patrón, longitud) o quitar un valor de una enumeración;
- añadir un valor a una enumeración que no sea un punto de extensión (herramientas, modos,
  estados y motivos del supervisor, órdenes del runtime, gestos, tipos de trama del periférico);
- cualquier cambio en un formato binario o en un cálculo: tramas del periférico, CRC, COBS,
  cabecera `SPK1`, disposición de los blobs, preimagen de `state_hash`, cadena de *hashes*,
  codificación de las firmas;
- cualquier cambio en un documento firmado (boleto, manifiesto OTA): son cerrados y añadir un
  campo exige un formato nuevo;
- cambiar el marco de coordenadas, el orden de las articulaciones o la base de tiempo.

Una versión nueva usa identificadores nuevos (`urn:starkpel:contracts:v2:…`, `/ws/v2`,
`starkpel/v2/…`, `<nombre>/2`, el campo de formato correspondiente) y convive con la anterior en
archivos distintos; los archivos de v1 no se modifican de forma incompatible.

Todo cambio, aditivo o no, se hace en este orden: esquema o especificación, ejemplos y vectores
(con los generadores), `tools/validate.py` en verde, y después el código.

## 7. Decisiones del contrato

El encargo dejaba puntos sin definir o con más de una lectura posible. Se resolvieron con la
interpretación más segura y cada especificación los enumera en su sección «Decisiones del
contrato». Las que afectan a varios componentes:

1. Las referencias entre esquemas son URN absolutas resueltas con un registro (sección 2).
2. `common` no tiene restricciones en la raíz; sus ejemplos se validan contra una definición
   concreta según el nombre del archivo.
3. El registro de sesión tiene tipos adicionales (`sim_config`, `operator_change`, `tool_arming`,
   `risk_event`, `risk_ack`) y dos formas de `metric` (muestra numérica y formulario de plan).
4. Las órdenes tienen un origen `pedal`: la pulsación corta del pedal auxiliar cambia de
   herramienta y la larga arma la herramienta destructiva; durante una reproducción ese detector
   está desactivado y las órdenes se toman del registro.
5. El paquete de caso es un directorio; la versión 1 no define una forma de archivo único.
6. La sombra `desired` transporta boletos firmados, revocaciones y retiradas de casos, y su nivel
   superior es un punto de extensión.
7. El boleto de ensayo incluye `scope_note` y el rol de cada usuario autorizado; el contenido del
   manifiesto OTA se define aquí.
8. El protocolo del periférico fija el límite de 32 bytes por trama recibida, el orden de las
   comprobaciones, que solo `STATUS` renueva la vigencia de 100 ms y que `HELLO` reinicia el
   seguimiento de `seq`.
9. El WebSocket fija los roles `controller` y `observer`, el catálogo de errores, el orden de las
   precondiciones de cada orden (caso y sesión, supervisor, resto) y la semántica del supervisor,
   incluida la relación entre `state` y `reasons`.
10. La verificación del registro de sesión es una función de los bytes del archivo con cuatro
    veredictos (`complete`, `incomplete`, `broken`, `invalid`), ocho motivos de `invalid` y un
    orden de comprobación fijo; el esquema no participa en el veredicto.
11. JSON estricto en todos los contratos, patrones terminados en `(?!\n)$` y decodificación
    base64url estricta (sección 2).
12. El almacén de confianza rechaza las claves públicas Ed25519 de orden pequeño al cargarlas.
13. Una marca `hard_limit` es una esfera; la distancia a una marca y la condición de violación
    están definidas en `specs/case-bundle.md`, sección 4.
14. El rechazo `overflow` del periférico se cuenta al llegar el delimitador; `último_seq` se
    actualiza con toda trama aceptada; el primer defecto en orden de bytes decide el error COBS.
15. Una petición de comando MQTT malformada se responde (`unknown_command`, `invalid_params`) si
    su `cmd_id` es legible; la nube poda la sombra `desired` para que quepa en una carga MQTT.

## 8. Límites / no implementado

- La descripción OpenAPI del plano de control (`contracts/openapi.json`) la genera y exporta el
  propio plano de control; todavía no está en esta carpeta y `tools/validate.py` no la comprueba.
- No hay enlaces generados para ningún lenguaje: cada componente escribe sus tipos a partir de los
  esquemas y los comprueba con los ejemplos y vectores.
- `tools/validate.py` usa una sola biblioteca de validación (Python). La comparación con ajv de
  la sección 4 se hizo una vez, a mano, y no forma parte de `validate.py`; que otra biblioteca
  acepte y rechace los mismos documentos debe comprobarse en las pruebas de cada componente.
- Las restricciones que los esquemas no expresan solo se comprueban aquí para los ejemplos de
  manifiesto, de conjunto de vistas y de medida; el resto corresponde a las pruebas de cada
  componente.
- No hay vectores para las reglas de fechas (fechas inexistentes, comparación como instantes) ni
  para el orden de evaluación de las órdenes del runtime: están solo en las especificaciones.
- Los parámetros de la UART del periférico no están fijados por el contrato (se asume 115200 8N1).
- Los archivos de `jsonschema/` son la fuente y se editan directamente; no hay generador de
  esquemas en el repositorio.
- Ningún contrato ha sido validado con usuarios ni con hardware real: los tiempos y umbrales que
  aparecen en las especificaciones son objetivos de diseño provisionales.
