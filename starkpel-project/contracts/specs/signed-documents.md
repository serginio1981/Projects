# Documentos firmados (v1)

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Tres cosas se firman en STARKPEL, siempre con Ed25519 y siempre sobre **bytes exactos**:

| Documento | Transporte | Quién verifica |
|---|---|---|
| Boleto de ensayo (`rehearsal-ticket`) | Sobre firmado (`signed-envelope`) dentro de la sombra deseada | La mesa, sin conexión |
| Manifiesto OTA (`ota-manifest`) | Sobre firmado, parámetro del comando `start_ota` | La mesa |
| Manifiesto del paquete de caso | Firma separada `manifest.sig` (`specs/case-bundle.md`) | La mesa y el pipeline |

Esquemas: `jsonschema/signed-envelope.schema.json`, `jsonschema/rehearsal-ticket.schema.json`,
`jsonschema/ota-manifest.schema.json`. Vectores: `vectors/signed-envelope.json`.

## 1. Principio: se firman bytes, no valores JSON

Para evitar problemas de canonicalización, la firma cubre la **secuencia exacta de bytes** del
documento JSON tal como lo serializó el emisor. Dos serializaciones distintas del mismo valor JSON
(otro espaciado, otro orden de claves, caracteres escapados o no) tienen firmas distintas.

Consecuencias obligatorias:

- El verificador comprueba la firma sobre los bytes recibidos y **después** los analiza.
- Nadie reserializa un documento firmado: se almacena y se reenvía como bytes (o en su sobre).
- Un salto de línea final forma parte de los bytes firmados.

## 2. Algoritmo

- Ed25519 puro (sin *pre-hash* y sin contexto): clave pública de 32 bytes, firma de 64 bytes.
- El mensaje firmado son los bytes del documento, sin prefijos ni sufijos.
- Las claves privadas nunca están en este repositorio. Los vectores contienen solo una clave
  **pública** de prueba, generada en memoria al crear el vector.

## 3. Sobre de transporte

```json
{ "payload": "<base64url de los bytes JSON>", "sig": "<base64url de la firma>", "key_id": "<id>" }
```

| Campo | Regla |
|---|---|
| `payload` | base64url (alfabeto `A–Z a–z 0–9 - _`), **sin relleno** `=`, en forma canónica (los bits sobrantes del último carácter son 0). Decodificado: como máximo 65 536 bytes. |
| `sig` | base64url sin relleno de los 64 bytes de la firma: exactamente 86 caracteres. |
| `key_id` | Identificador de la clave en el almacén de confianza del verificador. |

El sobre no declara el tipo del documento: el contexto lo fija (una entrada de `desired.tickets`
es un boleto; el parámetro `manifest` de `start_ota` es un manifiesto OTA).

## 4. Almacén de confianza

- La mesa recibe en su alta las claves públicas de firma de su *tenant* y las de la plataforma.
- Cada clave se guarda con su `key_id` y con los **usos permitidos**: `ticket`, `bundle`, `ota`.
  Una firma válida hecha con una clave que no tiene el uso requerido se trata como
  `unknown_key`.
- Puede haber varias claves vigentes por uso (rotación). Un `key_id` desconocido es un rechazo,
  nunca un motivo para aceptar sin verificar.
- **Claves degeneradas.** Al cargar una clave en el almacén se rechazan las claves públicas que
  no decodifican como punto de la curva y las de **orden pequeño** (los ocho puntos `P` con
  `[8]P` = identidad, en cualquiera de sus codificaciones). Una clave rechazada no entra en el
  almacén: su `key_id` es desconocido (`unknown_key`). Motivo: con una clave de orden pequeño
  hay firmas que algunas bibliotecas aceptan para **cualquier** mensaje y otras rechazan, de modo
  que dos verificadores correctos discreparían. `vectors/ed25519-small-order-keys.json` lista
  esas claves y una firma de ese tipo. Con bibliotecas que no hacen la comprobación al cargar
  (por ejemplo `cryptography` de Python) hay que hacerla explícitamente; en `ed25519-dalek` es
  `VerifyingKey::is_weak()`.

## 5. Verificación de un sobre

Pasos **en orden**; el primero que falla da el código (los mismos de
`shadow-reported.tickets[].error` y de `command-response.detail.code`):

| Paso | Comprobación | Código |
|---|---|---|
| 0 | El sobre valida contra `signed-envelope.schema.json` (tres miembros, alfabeto base64url, sin relleno, forma canónica, `sig` de 86 caracteres) | — (no hay código por documento: se invalida el mensaje que lo contiene) |
| 1 | `key_id` está en el almacén y tiene el uso requerido | `unknown_key` |
| 2 | `sig` decodifica a 64 bytes, `payload` decodifica, y la firma verifica sobre los bytes de `payload` | `signature_invalid` |
| 3 | Los bytes son UTF-8 (sin BOM) y JSON estricto: sin claves duplicadas en ningún nivel y sin `NaN`/`Infinity` | `payload_invalid` |
| 4 | El campo de formato (`ticket_format` u `ota_format`) vale 1 | `unsupported_format` |
| 5 | El documento valida contra su esquema | `payload_invalid` |
| 6 | Comprobaciones de contexto (secciones 6 y 7) | según el documento |

Paso 0: un sobre que no valida contra `signed-envelope.schema.json` invalida el mensaje que lo
contiene. En `desired.tickets`, el `desired` completo no valida y no se aplica
(`reported.desired_error`, `specs/mqtt-topics.md`, sección 6.2); en `start_ota`, la petición se
responde `rejected` con `invalid_params`. En ninguno de los dos casos hay un resultado por
documento (`reported.tickets[]` no lo lista).

Paso 2: `sig` y `payload` se decodifican con un decodificador **estricto**, que rechaza el
relleno `=`, los caracteres `+` y `/`, los espacios y saltos de línea, cualquier otro carácter
fuera del alfabeto, las longitudes imposibles (resto 1 al dividir entre 4) y los bits sobrantes
distintos de 0. Tras el paso 0 esos fallos ya no pueden darse; quien verifique un sobre sin
haber validado antes el esquema (una herramienta de línea de órdenes, una prueba) **no puede usar
un decodificador permisivo**, porque con él un sobre con relleno o con el alfabeto estándar
verificaría. Un fallo de decodificación en este paso da `signature_invalid`.

Ningún campo del documento se usa antes del paso 2.

Fechas (paso 5 y contexto): los campos RFC 3339 se interpretan como instantes
(`specs/coordinate-frames.md`, sección 1). Una fecha que cumple el patrón del esquema pero no
existe en el calendario (30 de febrero, 29 de febrero de un año no bisiesto) hace el documento
inválido: `payload_invalid`.

## 6. Boleto de ensayo

Autoriza a ensayar **una versión exacta de un caso en una mesa** durante una ventana de tiempo.
La mesa lo verifica localmente, sin conexión.

| Campo | Tipo | Descripción |
|---|---|---|
| `ticket_format` | 1 | Versión del formato. |
| `ticket_id` | UUID | Identificador del boleto. |
| `tenant_id` | string | *Tenant* emisor. |
| `device_id` | string | Única mesa en la que vale. |
| `case_id`, `case_version` | UUID, entero | Caso autorizado. |
| `manifest_sha256` | 64 hex | SHA-256 de los bytes exactos del `manifest.json` autorizado. |
| `authorized_users[]` | `{ user_id, role }` | Personas autorizadas; el operador se elige entre ellas. `role` ∈ `surgeon`, `imaging_specialist`, `case_engineer`, `tenant_admin`. `user_id` es opaco: nunca un nombre ni un correo. |
| `scope_note` | string (≤ 1000) | Alcance y restricciones declarados en la aprobación clínica del modelo, copiados al emitir el boleto. La mesa lo muestra al iniciar la sesión. Vacío si la aprobación no tiene nota. |
| `not_before` | RFC 3339 UTC | Inicio de validez (incluido). |
| `not_after` | RFC 3339 UTC | Fin de validez (excluido). Posterior a `not_before`. |
| `issued_at` | RFC 3339 UTC | Emisión. |

### 6.1 Aceptación (al recibir la sombra deseada)

Pasos 0 a 5 de la sección 5 y, como contexto:

| Comprobación | Código |
|---|---|
| `tenant_id` es el *tenant* de la mesa | `wrong_tenant` |
| `device_id` es esta mesa | `wrong_device` |
| `not_after` es posterior a `not_before`; los `user_id` no se repiten | `payload_invalid` |

Un boleto aceptado se guarda (los bytes del sobre). Un boleto rechazado no se guarda, se informa
en `reported.tickets[]` y produce la alarma `ticket_rejected`. La validez en el tiempo, el caso y
el usuario **no** se comprueban aquí.

### 6.2 Permiso de sesión

Hay **permiso de sesión** para el caso cargado (`scene_state.session.state` ≠ `none`) cuando
existe al menos un boleto aceptado tal que:

1. `case_id`, `case_version` y `manifest_sha256` son los del caso cargado;
2. `ticket_id` no está en `revoked_ticket_ids`;
3. la versión del caso no está en `withdrawn_cases`;
4. `not_before` ≤ ahora < `not_after`, con el reloj de pared de la mesa;
5. el reloj de la mesa es fiable (sección 6.3).

Si varios boletos cumplen, se usa el de `not_after` más tardío (a igualdad, el de `ticket_id`
menor en orden lexicográfico). De ese boleto salen `authorized_users`, `ticket_id` y `scope_note`.

Reglas:

- El permiso se evalúa de forma continua mientras no hay sesión, y de forma obligatoria al
  aplicar `start_session`. Si no lo hay, `start_session` se rechaza con `not_authorized` y se
  emite la alarma `session_denied`.
- Una sesión **ya iniciada no se interrumpe** si el boleto vence, se revoca o el caso se retira:
  esas condiciones bloquean sesiones nuevas. Al terminar la sesión, el estado refleja la pérdida
  del permiso.
- `set_operator` solo admite un `user_id` de `authorized_users`. La prueba de identidad de la
  persona en la mesa (credencial, PIN, biometría) queda fuera: es un límite declarado.
- Si `hello.session.ticket_required` es false (configuración de desarrollo), el permiso procede
  de la configuración local, `ticket_id` es `null` y `scope_note` es `null`.

### 6.3 Reloj

La validez depende del reloj de pared de la mesa, que funciona sin conexión:

- Si la mesa no ha sincronizado su reloj nunca y no tiene un reloj de tiempo real con respaldo,
  el reloj **no es fiable**: ningún boleto autoriza y se emite la alarma `clock_unsynchronised`.
- La mesa guarda en disco la hora más alta que ha visto. Si la hora actual es anterior a esa
  marca en más de 5 minutos (provisional), el reloj retrocedió: no es fiable hasta la siguiente
  sincronización.

### 6.4 Revocación y retirada

- La nube revoca un boleto añadiendo su `ticket_id` a `desired.revoked_ticket_ids`, y retira un
  caso añadiéndolo a `desired.withdrawn_cases` (además de quitarlo de `desired.cases` y de revocar
  sus boletos).
- Una mesa **sin conexión no se entera** de una revocación hasta que reconecta. Por eso la ventana
  de validez de un boleto debe ser corta; su duración es política del plano de control y no la
  fija este contrato.

## 7. Manifiesto OTA

Describe una versión de software para la mesa.

| Campo | Tipo | Descripción |
|---|---|---|
| `ota_format` | 1 | Versión del formato. |
| `release_id` | UUID | Identificador de la versión publicada. |
| `component` | `starkpel-edge` | Componente que sustituye. |
| `channel` | `stable` \| `beta` \| `dev` | Canal. |
| `version` | SemVer | Versión. |
| `target` | string | Triple de compilación de los artefactos. |
| `artifacts[]` | `name`, `url`, `size_bytes`, `sha256` | Archivos que descargar; nombres únicos. |
| `min_current_version` | SemVer o `null` | Versión instalada mínima desde la que se puede aplicar. |
| `allow_downgrade` | bool | Si es false, `version` debe ser mayor que la instalada. |
| `issued_at`, `not_after` | RFC 3339 UTC | Emisión; instante a partir del cual no debe iniciarse. |

Comprobaciones al recibir `start_ota`, tras los pasos 0 a 5 de la sección 5 (clave con uso `ota`);
el primer fallo responde `rejected` con el código indicado:

| Comprobación | Código |
|---|---|
| Todas las `artifacts[].url` usan `https://`, o la configuración local de desarrollo admite `http://` | `payload_invalid` |
| Los `artifacts[].name` no se repiten | `payload_invalid` |
| `component` es el de esta mesa | `wrong_component` |
| `target` es el triple de la mesa | `wrong_target` |
| ahora < `not_after` | `manifest_expired` |
| `allow_downgrade`, o `version` > versión instalada | `downgrade_not_allowed` |
| `min_current_version` es `null`, o versión instalada ≥ `min_current_version` | `version_too_old` |
| No hay sesión de ensayo activa | `session_active` |
| No hay otra actualización en curso | `busy` |

Las versiones se comparan con la precedencia de Semantic Versioning (los metadatos de
compilación tras `+` no cuentan).

`artifacts[].url`: el esquema admite `http://` para que las pruebas puedan usar un servidor
local. Una mesa con la configuración de producción **solo descarga por `https://`**; la
integridad de lo descargado no depende del transporte (cada artefacto se comprueba contra el
`sha256` del manifiesto firmado), pero el transporte sin cifrar expone qué versión se instala y
dónde. La URL solo contiene caracteres ASCII imprimibles sin espacios (`!` a `~`); los demás van
codificados con `%`.

Después de `accepted`: descarga de cada artefacto, comprobación de `size_bytes` y `sha256`
(`hash_mismatch` si no coinciden) y entrega al instalador. Estados en `specs/mqtt-topics.md`,
sección 10.

## 8. Firma separada del paquete de caso

`manifest.sig` contiene los 64 bytes crudos de la firma Ed25519 sobre los bytes exactos de
`manifest.json`. El `key_id` está dentro del manifiesto (`signing.key_id`) y debe tener el uso
`bundle`. Detalle en `specs/case-bundle.md`, secciones 5 y 6. El miembro `detached` de
`vectors/signed-envelope.json` es un vector de este mecanismo.

## 9. Vectores

`vectors/signed-envelope.json` contiene:

- `public_key_hex`: clave pública de prueba (32 bytes).
- `documents`: un boleto (serializado con sangría y con caracteres no ASCII en UTF-8 crudo) y un
  manifiesto OTA (serializado en forma compacta), con sus bytes, su firma y su sobre. La
  diferencia de formato es deliberada.
- `detached`: mensaje y firma separada.
- `must_fail`: sobres que **no** deben verificar (campo cambiado tras firmar, mismo JSON
  reserializado, un bit de la firma invertido, clave pública equivocada).

`vectors/ed25519-small-order-keys.json` (determinista, no necesita ninguna clave privada)
contiene las codificaciones de las claves públicas de orden pequeño que el almacén de confianza
debe rechazar al cargarlas (sección 4) y, para la clave identidad, una firma que un verificador
permisivo acepta para cualquier mensaje.

La clave privada se generó en memoria y se descartó. El archivo no es determinista: regenerarlo
con `tools/gen_vectors.py --renew-signature` produce otra clave y otras firmas, y obliga a
regenerar los ejemplos que incrustan esos sobres (`tools/gen_examples.py`).

## 10. Casos límite

| Caso | Comportamiento exigido |
|---|---|
| Mismo JSON reserializado | `signature_invalid` (vector `payload_reserialised`). |
| Relleno `=` o alfabeto base64 estándar (`+`, `/`) | El sobre no valida contra el esquema (paso 0); un decodificador estricto también lo rechaza. |
| base64url no canónico (bits sobrantes ≠ 0) | El sobre no valida contra el esquema (paso 0); un decodificador estricto también lo rechaza. |
| `payload` o `sig` con un salto de línea final | El sobre no valida: los patrones no admiten nada tras el último carácter. |
| Firma de longitud distinta de 64 bytes | El sobre no valida (86 caracteres exactos). |
| Clave pública de orden pequeño en el almacén | Se rechaza al cargarla; los sobres con ese `key_id` dan `unknown_key`. |
| Fecha que cumple el patrón pero no existe en el calendario | `payload_invalid`. |
| `not_before` y `not_after` con distinto número de dígitos fraccionarios | Se comparan como instantes, nunca como texto. |
| Manifiesto OTA con una URL `http://` en una mesa de producción | `payload_invalid`. |
| `key_id` desconocido | `unknown_key`; no se intenta con otras claves. |
| Carga con claves JSON duplicadas | `payload_invalid`. |
| `ticket_format` u `ota_format` desconocido | `unsupported_format`; no se interpreta el resto. |
| Campos desconocidos en un documento formato 1 | No valida (`payload_invalid`): los documentos firmados son cerrados. Añadir un campo exige un formato nuevo. |
| Boleto válido para otra mesa | `wrong_device`. |
| `not_before` = ahora | Válido (límite incluido). |
| `not_after` = ahora | No válido (límite excluido). |
| Reloj no fiable | Ningún boleto autoriza. |
| Boleto revocado que sigue listado | No autoriza. |
| Dos boletos válidos para el mismo caso | Se usa el de `not_after` más tardío. |

## Decisiones del contrato

El brief (sección 8.7) no define los puntos siguientes; se fijan aquí:

1. `scope_note` y `authorized_users[].role` en el boleto (derivados de la sección 9 del brief).
2. base64url sin relleno y canónico; tamaño máximo de la carga.
3. Orden de verificación y códigos de error.
4. Usos permitidos por clave en el almacén de confianza.
5. Límites de validez (`not_before` incluido, `not_after` excluido) y elección entre varios
   boletos válidos.
6. Reglas de reloj fiable y de retroceso del reloj.
7. Una sesión iniciada no se interrumpe por vencimiento, revocación o retirada.
8. Contenido completo del manifiesto OTA y sus comprobaciones (el brief solo lo nombra).
9. Los documentos firmados son cerrados: cualquier campo nuevo exige un formato nuevo.
10. **Paso 0 y decodificador estricto**: la validación del sobre contra su esquema precede a la
    verificación, y la decodificación base64url es estricta también para quien no valide el
    esquema.
11. **Rechazo de claves públicas de orden pequeño** al cargarlas en el almacén de confianza, para
    que la aceptación de una firma no dependa de la biblioteca.
12. **Fechas inexistentes** en un documento firmado: `payload_invalid`.
13. **Transporte de los artefactos OTA**: `https://` salvo configuración local de desarrollo; una
    URL `http://` en producción se rechaza con `payload_invalid`. Nombres de artefacto repetidos:
    `payload_invalid`.

## Límites / no implementado

- No hay comprobación de revocación en línea: la revocación llega por la sombra deseada.
- Las bibliotecas difieren en cómo tratan firmas no canónicas y claves de orden pequeño. El
  contrato cierra el caso de las claves de orden pequeño (sección 4) y los vectores cubren
  firmas honestas, manipulaciones simples y ese caso; el comportamiento ante otras firmas
  maliciosamente construidas (componente `R` de orden pequeño, `S` no reducido) no se ha
  evaluado. Se recomienda usar la verificación estricta de la biblioteca cuando exista.
- La distribución y rotación de claves, y la custodia de las claves privadas, son parte del
  plano de control y de la operación; no las cubre este contrato.
- La prueba de identidad del operador en la mesa queda fuera del MVP.
