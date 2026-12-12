# starkpel-core

> Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Capa de tipos compartida del borde de STARKPEL. Los demás *crates* de `edge/` dependen de este
y no al revés. Contiene los DTO de los contratos de `contracts/`, los identificadores validados,
el tiempo, la matemática común y las primitivas de verificación (cadena de hashes del registro
de sesión, firmas Ed25519, boletos de ensayo, manifiestos). No abre archivos, no abre
conexiones y no habla con ningún sensor: todo son funciones sobre bytes y valores.

`contracts/` es la fuente de verdad (RNF-60). Este *crate* no define formatos: los implementa y
los comprueba en sus pruebas contra los esquemas, los ejemplos y los vectores (RNF-64).

## Construir y probar

Desde `edge/`:

```sh
cargo build -p starkpel-core --release
cargo test -p starkpel-core
cargo clippy -p starkpel-core --all-targets -- -D warnings
```

Las pruebas leen `contracts/` desde el árbol de fuentes (ruta relativa al *crate*). Si falta un
esquema, un ejemplo o un vector, la prueba **falla** con el nombre del archivo; nada se omite.
No usan red ni puertos, no dependen del orden y no dejan archivos. Las claves de firma de las
pruebas se generan al ejecutarlas con el generador del sistema; no hay ninguna clave privada en
el repositorio.

## Módulo → contrato que implementa

| Módulo | Contrato |
|---|---|
| `time` | `common.schema.json` (`rfc3339_utc`, `uint53`); reloj monótono y reloj de pared inyectables (`Clock`, `WallClock`) |
| `ids` | `common.schema.json` (`topic_id`, `user_id`, `key_id`, `uuid`, `semver`, `slug`); la tripleta de destino de `ota-manifest.schema.json` |
| `common` | `common.schema.json` (enumeraciones y objetos compartidos: transformaciones, planos, medidas, anotaciones, avisos, riesgos, plan) |
| `hand` | `hand-frame.schema.json`; `specs/coordinate-frames.md`, sección 8 |
| `synth_hand` | `vectors/hand-poses.json` (incrustado en el binario); `specs/coordinate-frames.md`, sección 8.3 |
| `peripheral` | `peripheral-state.schema.json` |
| `gesture_event` | `gesture-event.schema.json` |
| `command` | `runtime-command.schema.json` |
| `ws` | `ws-client-message.schema.json`, `ws-server-message.schema.json`; `specs/ws-protocol.md` |
| `ws::binary` | Tramas binarias `SPK1` de `specs/ws-protocol.md`, sección 8; `vectors/ws-binary-frames.json` |
| `session_log` | `session-log-record.schema.json`; `specs/session-log.md`; `vectors/session-log-chain.*`, `vectors/state-hash.json` |
| `mqtt` | `mqtt-envelope`, `presence`, `shadow-desired`, `shadow-reported`, `telemetry-metrics`, `telemetry-latency`, `device-event`, `command-request`, `command-response` (`.schema.json`); `specs/mqtt-topics.md` |
| `crypto` | `signed-envelope.schema.json`, `rehearsal-ticket.schema.json`, `ota-manifest.schema.json`; `specs/signed-documents.md`; `vectors/signed-envelope.json`, `vectors/ed25519-small-order-keys.json` |
| `manifest` | `case-manifest.schema.json`, `deid-attestation.schema.json`, `procedure-template.schema.json`; `specs/case-bundle.md` (pasos 1, 2, 6 y 7 de la carga) |
| `input_script` | `input-script.schema.json`; `specs/input-script.md` |
| `math` | `specs/coordinate-frames.md` (cuaterniones `[x, y, z, w]`, planos, segmentos, transformación de semejanza) |
| `strict_json`, `serde_util`, `error` | `contracts/README.md`, sección 2, «Reglas para que todos los validadores coincidan» (JSON estricto, enteros, fechas) |

`view-set-description.schema.json` no tiene DTO aquí: su modelo tipado es de
`starkpel-lightfield`. Este *crate* lo transporta como JSON en `ws::DisplayInfo::view_set` y solo
comprueba que tenga un objeto `quilt`.

## Cómo se decodifica un documento

Todo lo que llega de fuera pasa por `starkpel_core::decode` o por el decodificador de su canal
(`ws::decode_client_frame`, `ws::decode_server_frame`, `mqtt::receive`,
`session_log::parse_record`, `crypto::open_signed`, `manifest::decode_manifest`). Todos hacen lo
mismo, con el mapa de errores de su especificación:

1. **JSON estricto** (`strict_json::parse`): UTF-8 sin BOM, gramática de RFC 8259, sin claves
   duplicadas, profundidad máxima 128.
2. **Forma tipada** (serde): tipos, miembros obligatorios, objetos cerrados
   (`deny_unknown_fields`), enumeraciones, identificadores y fechas (una fecha que no existe en
   el calendario se rechaza).
3. **Tipos JSON del contrato** (`strict_json::check_types`): serde lee más documentos de los que
   el contrato permite. Lee una estructura escrita como la lista de sus miembros
   (`[true,false]` por `{"a":true,"b":false}`), la etiqueta de un enumerado anidado escrita como
   el índice de la variante (`"kind":0`) y una variante sin datos escrita como objeto. La
   comprobación vuelve a escribir el valor decodificado y compara los tipos JSON lugar por
   lugar con el documento recibido; cualquiera de esas formas se rechaza.
4. **Reglas del contrato** (`Validate`): rangos, longitudes, patrones y reglas entre miembros.

Deserializar un DTO directamente con `serde_json` se salta los pasos 1, 3 y 4. No debe hacerse
con datos recibidos.

## Diferencias con los esquemas JSON

`tests/contract_conformance.rs` mantiene estas tres listas; si dejan de ser exactas, la prueba
falla.

**Ejemplos inválidos que solo rechaza el esquema: ninguno.** Los 142 ejemplos de
`contracts/examples/invalid/` de los esquemas con DTO se rechazan también al decodificar (la
lista `SCHEMA_ONLY` de la prueba está vacía). Los 6 de `view-set-description` los comprueba
`starkpel-lightfield`.

**Lo que este *crate* acepta y el esquema rechaza:**

| Lugar | Motivo |
|---|---|
| `ws-server-message`, por debajo de `data.display.view_set` | Se transporta como JSON; el modelo tipado y su validación son de `starkpel-lightfield` |

**Lo que este *crate* rechaza y el esquema acepta:**

| Regla | Origen |
|---|---|
| Un miembro entero escrito con parte fraccionaria o exponente (`12.0`, `1.2e1`) | Límite de este *crate*, no del contrato: JSON Schema lo considera entero. `contracts/README.md` solo exige el literal entero en `seq` y `t_ns` del registro de sesión. Ver «Límites» |
| Fechas con forma correcta que no existen (`2026-02-30T08:00:00Z`) | `contracts/README.md`, sección 2, regla 4 |
| Cuaternión con norma menor que 0,5 | Descripción de `common.quaternion` |
| `hand_frame` de cliente con `t_capture_ns` posterior a `t_ns` | `specs/ws-protocol.md`, sección 3 |
| Pasos de un guion desordenados o posteriores a `duration_ms` | `specs/input-script.md` |
| Un caso listado dos veces en el estado deseado | Descripción de `shadow-desired.cases` |
| Las demás reglas entre miembros de cada `Validate` (por ejemplo, `reason` presente exactamente cuando una sesión termina) | Prosa de cada esquema o especificación |

La segunda capa del verificador del registro de sesión (`session_log::record_conforms`, la que
rellena `schema_errors`) usa los DTO, no un validador de JSON Schema. Por la tabla anterior
puede listar en `schema_errors` un registro que un validador de esquemas daría por bueno. El
veredicto de la cadena no depende de esa capa. Quien necesite el criterio exacto del esquema
puede inyectar su validador con `ChainVerifier::with_record_check`. Los 22 casos de
`vectors/session-log-chain.expected.json` coinciden con el informe de este *crate*, incluido
`schema_errors`.

## Decisiones y supuestos

- **Tiempo inyectado.** Nada lee el reloj por su cuenta. La vigencia de un boleto y la caducidad
  de un manifiesto OTA reciben el instante como dato (`ManualWallClock` en las pruebas).
  Los instantes RFC 3339 se comparan como instantes, no como texto, y conservan el texto
  original para volver a escribirlo igual.
- **Enteros.** Todo entero que viaja en JSON se comprueba contra 2^53 − 1. Los tiempos son
  números JSON, no cadenas.
- **Firmas sobre bytes exactos** (RNF-16). `open_signed` verifica primero y analiza después; el
  resultado conserva los bytes firmados para guardarlos o reenviarlos sin volver a serializar.
  Las claves de orden pequeño se rechazan al cargarlas. Este *crate* no firma nada: solo las
  pruebas firman, con claves generadas en el momento.
- **`ticket_format` y `ota_format`.** Solo el literal entero `1` es el formato 1. `1.0` o `"1"`
  dan `unsupported_format`. La especificación dice «vale 1» y no trata este caso: es un
  supuesto de esta implementación.
- **Guiones de entrada.** Los pasos y los cuadros se sitúan con aritmética entera, como pide la
  especificación. El `t_capture_ns` del cuadro `k` es `t0 + floor(k × 10^9 / hand_frame_rate_hz)`;
  la especificación no dice cómo redondear ese instante y aquí se redondea hacia abajo
  (supuesto). `open_session` con un `operator_index` que no existe en `authorized_users`
  devuelve un error a quien expande el guion (`OpenSessionError`); la especificación no define
  ese caso.
- **Mano sintética.** Las poses son datos del contrato incrustados al compilar.
  `SynthHand::embedded()` contiene el único `expect` del código de producción: el archivo es una
  constante de compilación y las pruebas lo analizan.
- **MQTT.** Una petición de orden rechazada se responde y no cuenta en `discarded_total`; la
  especificación solo habla de ese contador para los mensajes descartados y el estado deseado
  inválido (supuesto).
- **Registro de sesión.** `ChainWriter` escribe cada registro del vector del contrato byte a byte
  igual que el vector (comprobado en `tests/vectors.rs`). El contrato no lo exige: exige que el
  lector verifique los bytes que encuentre.
- **Cuaterniones al escribir.** `math::quat_to_contract` recorta cada componente a [−1, 1], el
  rango del contrato.

## Pruebas

| Archivo | Qué comprueba |
|---|---|
| `tests/contract_conformance.rs` | Cada esquema tiene DTO o dueño declarado. Cada ejemplo válido se decodifica, se vuelve a escribir, valida contra su esquema (`jsonschema`) y es el mismo documento. Cada ejemplo inválido se rechaza. Mutaciones de un solo nodo de cada ejemplo válido: lo que el esquema rechaza, el DTO lo rechaza; lo que solo rechaza el DTO está en la lista declarada |
| `tests/decoders_keep_json_types.rs` | El paso 3 en cada decodificador con mapa de errores propio (WebSocket, MQTT, registro de sesión, manifiesto) |
| `tests/vectors.rs` | `ws-binary-frames.json`, `session-log-chain.*` (22 casos, en una pasada y por trozos de 1, 7, 64 y 4096 bytes), `state-hash.json`, `signed-envelope.json`, `ed25519-small-order-keys.json`, `hand-poses.json` |
| `tests/signed_documents.rs` | Firma (carga alterada, firma alterada, `key_id` desconocido o sin uso, base64url mal formado), orden de los pasos, boleto (válido, aún no vigente, vencido, otro dispositivo, otro *tenant*, otro caso), elección del permiso de sesión, manifiesto OTA |
| `tests/properties.rs` | Con semilla fija: expansión determinista de guiones, tiempos monótonos, cota de continuidad de la interpolación; alteración, borrado, reordenación y truncado de registros; ida y vuelta de *topics* e identificadores hostiles |
| Pruebas unitarias de cada módulo | Reglas de cada DTO, cadena, tramas binarias, mano sintética (longitud de huesos, apertura de pinza, espejo), matemática |

La cota de continuidad de `tests/properties.rs`: entre dos fotogramas clave separados `T`
segundos, una articulación no se mueve entre cuadros consecutivos más de
`s × (|ΔP| + |Δc| + φ × r) / T × Δt`, con `ΔP` el desplazamiento de la palma, `Δc` el cambio de
la articulación en la pose canónica, `φ` el ángulo del arco más corto entre orientaciones, `r`
la mayor distancia de la articulación a la palma y `s` la pendiente máxima de la interpolación
(1 lineal, 1,5 `smoothstep`). La prueba añade un 1 % y 2 µm por el redondeo a `f32`, comprueba
que la cota se alcanza en una traslación pura y que un paso `step` la supera.

## Cifras

Medido en este contenedor: 4 CPU virtuales (`nproc` = 4), «Intel(R) Xeon(R) Processor» según
`lscpu`, 15,7 GiB de memoria, `rustc` 1.97.0. No son objetivos ni garantías.

| Cifra | Valor | Orden |
|---|---|---|
| Pruebas | 191 superadas, 1 ignorada (la de medidas) | `cargo test -p starkpel-core` |
| Mutantes de ejemplos juzgados | 82 422 | `cargo test -p starkpel-core --test contract_conformance -- --nocapture` |
| Verificación de un registro de 20 002 registros (8,2 MiB) | 0,24 a 0,26 s en 4 ejecuciones (unos 80 000 registros/s, 32 a 34 MiB/s) | `cargo test -p starkpel-core --release --test properties measurements -- --ignored --nocapture` |
| `decode_client_frame` del ejemplo `hand-frame.json` (2495 bytes) | 20 a 21 µs | la misma |
| Expansión de un guion | 0,28 a 0,29 µs por cuadro de manos | la misma |

Las tres últimas usan un solo hilo. El registro medido se construye con los registros del vector
del contrato repetidos; un registro real con cuadros de manos a tasa completa tendrá otra
proporción de tipos de registro y no se ha medido.

## Límites / no implementado

- **Enteros con parte fraccionaria.** Un miembro entero escrito `12.0` se rechaza aunque JSON
  Schema lo acepte. Los escritores de este repositorio en Rust no lo producen. Un escritor en
  otro lenguaje que calcule un entero con una división en coma flotante sí puede producirlo y
  su mensaje sería rechazado aquí aunque valide contra el esquema. No está resuelto.
- **`view_set` sin validar aquí.** Ver arriba.
- **Sin entrada ni salida.** `session_log` no abre archivos, no hace `fsync` ni rota registros;
  `mqtt` no tiene cliente; `ws` no tiene servidor. Eso pertenece a otros *crates*.
- **Sin sensores ni SDK propietarios.** `hand` y `peripheral` son los tipos; las fuentes de
  datos son de otros *crates*.
- **Carga del paquete de caso.** Solo los pasos sobre el manifiesto. La firma del manifiesto se
  verifica con `crypto::verify_detached` (o `KeyRing::verify` con el uso `Bundle`); el orden completo de la carga y la comprobación de los
  blobs (pasos 3 a 5, 8 y 9) son de quien carga el paquete.
- **`line_too_long`.** El contrato no trae un vector para esta causa; solo la cubre una prueba
  unitaria de este *crate*.
- **Expansión de guiones entre implementaciones.** No hay un vector del contrato con las
  posiciones esperadas de una expansión; la coincidencia con otra implementación dentro de la
  tolerancia que pide la especificación no está comprobada.
- **Sin *fuzzing* guiado por cobertura.** Las mutaciones y las propiedades usan semillas fijas.
- **Coste de decodificar.** Cada documento se recorre tres veces (análisis estricto,
  decodificación tipada, comparación de tipos). Solo se ha medido lo de la tabla.
- **Sin `no_std`.**
