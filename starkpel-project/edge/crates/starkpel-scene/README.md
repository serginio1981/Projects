# starkpel-scene

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

Crate dueño del **caso cargado en la mesa**: verifica el paquete de caso antes de usarlo, lo
guarda en un almacén local direccionado por contenido, reproduce el movimiento grabado (4D) y
mantiene el estado de escena que no es simulación (transformación del modelo, plano de corte,
medidas, anotaciones, modo y herramienta, consultas de marcas de riesgo y alternativas A/B).

Es puro y determinista salvo la E/S de archivos del cargador y del almacén. No toma decisiones
clínicas: las distancias y márgenes son geometría; ningún umbral de este crate tiene valor
clínico.

## Compilar y probar

Desde `edge/`:

```sh
cargo test   -p starkpel-scene
cargo clippy -p starkpel-scene --all-targets -- -D warnings
cargo build  -p starkpel-scene --release
cargo fmt    -p starkpel-scene -- --check
```

Las pruebas generan en tiempo de ejecución sus claves Ed25519 (efímeras, solo en memoria) y sus
paquetes, en directorios temporales únicos que se borran al terminar. No usan red ni puertos y no
dependen del orden.

Prueba cruzada con un paquete escrito por el pipeline en Python (`cloud/pipeline`):

```sh
STARKPEL_PIPELINE_BUNDLE=/ruta/al/paquete \
STARKPEL_PIPELINE_PUBLIC_KEY_HEX=<clave pública Ed25519 en hex> \
    cargo test -p starkpel-scene --test pipeline_bundle -- --nocapture
```

Sin `STARKPEL_PIPELINE_BUNDLE` la prueba aparece como `ignored` con el motivo. Sin
`STARKPEL_PIPELINE_PUBLIC_KEY_HEX` carga con la política de desarrollo `AllowUnsigned` y lo
escribe en la salida (la firma **no** se comprueba en esa ejecución). `build.rs` activa el `cfg`
`starkpel_pipeline_bundle` cuando la variable está definida al compilar.

El escritor de paquetes de prueba está detrás de la *feature* `test-support`, que solo activan
las pruebas (autodependencia en `[dev-dependencies]`); no forma parte de la API de producción.

## Módulos

| Módulo | Contenido | Contrato |
|---|---|---|
| `loader` | `load_bundle`, `LoadPolicy`, `SignaturePolicy` | `specs/case-bundle.md` §6, `case-manifest.schema.json` |
| `error` | `BundleError` (una variante por causa), `step()`, `code()` | tabla de §6, `case_sync_error` |
| `case` | `CaseData` inmutable, `SurfaceData`, `SimRegionData`, `case_summary()` | `ws.CaseSummary` |
| `store` | `CaseStore` (añadir, listar, obtener, eliminar) | `case-bundle.md` §6 (paso 5 con la clave del directorio), `case_sync_error` |
| `playback` | `CyclePlayer`, `interpolate_phase` | `ws.PlaybackState` |
| `scene` | `SceneState`, `ModelTransform`, `ClipPlane`, medidas, anotaciones, modo y herramienta, `ScenePieces` | `specs/coordinate-frames.md`, `ws-protocol.md` §7.4, `common.measurement`, `common.annotation` |
| `landmarks` | `LandmarkSet`, `Probe` (punto, esfera, cápsula), `Margin` | `case-bundle.md` §4 |
| `alternatives` | `Alternatives<S>` (ranuras A y B), `AlternativeSummary`, `Comparison` | `ws.SnapshotInfo`, UC-16 |
| `test_support` | `TestSigner`, `BundleBuilder`, `TempDir` (solo `test-support`) | — |

## Verificación del paquete

`load_bundle(dir, &KeyRing, &LoadPolicy)` sigue el orden de la tabla de
`contracts/specs/case-bundle.md` §6. Antes de la firma solo se usa `signing.key_id`.

| Paso | Comprobación | Variantes de `BundleError` | `case_sync_error` |
|---|---|---|---|
| 1 | `manifest.json` existe, es archivo normal, UTF-8 sin BOM, JSON sin claves repetidas, objeto | `BundleDirectory`, `ManifestMissing`, `ManifestTooLarge`, `ManifestMalformed` | `manifest_invalid` |
| 2 | `bundle_format = 1` | `UnsupportedFormat` | `unsupported_format` |
| 3 | `key_id` en el `KeyRing` con uso `bundle` | `UnknownKey` | `unknown_key` |
| 4 | `manifest.sig` existe, 64 bytes, verifica | `SignatureMissing`, `SignatureLength`, `SignatureMismatch` | `signature_invalid` |
| 5 | `manifest_sha256` esperado (si la política lo da) | `ManifestHashMismatch` | `hash_mismatch` |
| 6 | esquema (incluye ruta de blob segura y constancia de desidentificación) | `UnsafeBlobPath`, `MissingDeidAttestation`, `ManifestSchema` | `manifest_invalid` |
| 7 | restricciones cruzadas (grupo A: `byte_length = 4·prod(shape)`, fases, superficies…) | `ManifestConstraint` | `manifest_invalid` |
| 8 | cada blob existe, tamaño y SHA-256; límites de tamaño | `BlobMissing`, `BlobSizeMismatch`, `BlobHashMismatch`, `BlobTooLarge`, `BundleTooLarge` | `hash_mismatch` (límites: `manifest_invalid`) |
| 9 | contenido (grupo B): finitos, índices en rango, `fixed_nodes` estrictamente creciente, tetraedros sin nodo repetido y con orientación positiva, triángulos sin vértice repetido | `NonFiniteValue`, `IndexOutOfRange`, `FixedNodesNotIncreasing`, `RepeatedTetrahedronNode`, `TetrahedronNotPositive`, `RepeatedTriangleVertex` | `manifest_invalid` |

`UnsafeFile` (enlace simbólico, entrada que no es archivo normal o que cambia al abrirla) e `Io`
toman el paso del archivo afectado: manifiesto → 1, firma → 4, blobs → 8.

Con `SignaturePolicy::AllowUnsigned` (solo desarrollo, se activa explícitamente) se saltan los
pasos 3 y 4 y el caso queda marcado: `CaseData::signature_verified() == false`,
`SignatureStatus::NotVerified` y `case_summary().signature_verified == false`. Una firma presente
no se mira en ese modo.

Un tamaño de blob distinto de `byte_length` es `hash_mismatch` y el contenido no se lee. Un blob
de 0 bytes es válido (por ejemplo `fixed_nodes` vacío). `phase_count = 1` es un caso estático.

## Decisiones

- **Orden de comprobación.** Se sigue la tabla del contrato (analizar → formato → clave → firma →
  hash → esquema → restricciones → blobs → contenido), no el orden que enumera el encargo (firma
  antes de analizar). La firma se sigue comprobando sobre los bytes exactos antes de usar ningún
  campo salvo `bundle_format` y `signing.key_id`.
- **Enlaces simbólicos.** Se rechaza todo enlace simbólico dentro del paquete (`manifest.json`,
  `manifest.sig`, `blobs/` y cada blob), apunte dentro o fuera; el error dice cuál de los dos
  casos es. El directorio raíz sí puede ser un enlace. Cada archivo se abre tras un `lstat` y se
  comprueba con `fstat` que es la misma entrada (dispositivo e inodo).
- **Errores específicos de esquema.** Antes del esquema completo se comprueban aparte la ruta de
  cada blob (absoluta, `..`, componente no normal) y la constancia de desidentificación, para
  que esas dos causas tengan su propia variante (RNF-11, RNF-23).
- **`CaseData`** guarda los bytes exactos del manifiesto y su SHA-256, las posiciones por fase
  como `Vec<glam::Vec3>` (fase mayor), los tetraedros como `Vec<[u32; 4]>` (la misma forma que
  `TetMesh::new` de `starkpel-sim`) y las marcas en un `LandmarkSet`. No tiene métodos que lo
  modifiquen.
- **Almacén.** Disposición `cases/<manifest_sha256>/` y `tmp/`. `add` verifica el origen, escribe
  los bytes verificados del manifiesto y copia solo los archivos listados a `tmp/<único>`, hace
  `fsync`, vuelve a verificar la copia contra el mismo `manifest_sha256` y la renombra a
  `cases/` (renombrado atómico en el mismo sistema de archivos). Si el caso ya está y verifica,
  devuelve `AlreadyPresent`; si está dañado, lo sustituye (`Replaced`). `open` vacía `tmp/`.
  `get` vuelve a verificar siempre. `remove` es idempotente. Se asume **un solo escritor**.
- **Reproducción.** El estado maestro es la posición de fase del contrato en `[0, phase_count)`
  (`playback.phase`); la fracción de ciclo en `[0, 1)` se deriva (`cycle_fraction`,
  `seek_fraction`). Así las fases grabadas se reproducen exactamente (peso 0 copia los valores).
  La interpolación se hace en `f64` y es periódica (la fase `phase_count` es la 0).
  `surface_at(phase, &mut out)` escribe en el búfer del llamador y no reserva memoria. El avance
  es por paso fijo: `speed · phase_count · 1000 / (cycle_duration_ms · tick_rate_hz)` por tick.
  El reproductor acepta velocidades en `[-4, 4]` (cero y negativas incluidas); el DTO solo
  transporta `[0.05, 4]` y `playback_state()` devuelve error fuera de ese rango, sin recortar.
- **Marcos.** La transformación del modelo lleva del marco del caso al de la mesa. Plano de
  corte, medidas y anotaciones se guardan en el **marco del caso** (el esquema `ws` así lo
  define); `set_clip_plane_table` convierte el punto con la inversa completa y la normal solo
  con la rotación. Los límites de escala por defecto `[0.1, 10]` son **objetivo de diseño
  provisional**, configurables con `ScaleLimits::new` dentro de `(0, 1000]` (rango del
  contrato).
- **Todo estado es publicable.** Cada operación que cambia la transformación (`set`,
  `translate`, `rotate_about`, `scale_about`, `compose`) o el plano de corte comprueba el
  resultado contra el contrato (`common.vec3`: ±1e6 m por componente) y, si no cabe, devuelve
  `SceneError::Contract` sin cambiar nada; así `to_pieces()` no falla por ellos. `restore`
  rechaza instantáneas que no se podrían publicar (más de 256 medidas o anotaciones,
  identificadores no estrictamente crecientes, valores fuera de contrato). La única excepción
  documentada es la velocidad de reproducción (ver límites).
- **Medidas.** Distancia punto a punto en mm (aritmética `f64`), `distance_to_landmark` con los
  puntos `[p, punto más cercano]` y valor `1000·d`. `wall_thickness` es, según
  `common.measurement.kind`, el segmento que cruza la pared desde el punto elegido a lo largo de
  la normal interior hasta la superficie opuesta: `add_wall_thickness(entrada, salida, …)` toma
  los dos extremos (encontrar la salida exige la superficie y es del runtime) y el valor es
  **siempre** la longitud de ese segmento en mm, como en el ejemplo
  `examples/valid/common/measurement.wall_thickness.json`. El volumen lo calcula el runtime.
  Identificadores crecientes desde 1, nunca reutilizados (ni tras restaurar una alternativa).
  Máximo 256 medidas y 256 anotaciones (límites del contrato).
- **Marcas.** Punto: `|p − pos|`; polilínea: mínimo sobre segmentos, con el de cierre si
  `closed`; esfera **sólida**: `max(0, |p − c| − r)`. Una esfera o cápsula sonda resta su radio
  (mínimo 0). `within` es inclusivo (`d ≤ margen`) y el margen lo elige el llamador (fijo, el
  `uncertainty_margin_m` de cada marca o este más un extra). `hard_limits_hit` aplica la regla
  del contrato: un punto viola un `hard_limit` si `|c − centro| ≤ radio_m`; el margen **no**
  amplía el límite.
- **Alternativas A/B.** Dos ranuras (`a`, `b`, como el contrato). Cada una guarda la instantánea
  de escena (transformación, plano, medidas, anotaciones), la instantánea de simulación del
  runtime (tipo genérico `S`) y un resumen que rellena el runtime. `compare()` pone A y B lado a
  lado con su diferencia `b − a`; no ordena ni recomienda (RC-30). `None` significa «no medido».
- **Modo y herramienta.** `set_mode`/`set_tool`/`arm` aplican las precondiciones que dependen del
  caso y de la escena (`tool_not_enabled`, `invalid_in_mode`, `no_sim_region`,
  `rehearsal_not_allowed`, `tool_not_destructive`, `tool_mismatch`); las de sesión y supervisor
  son del runtime. Pasar a `rehearsal` pausa en la fase de reposo; pasar a `function` desarma y
  cambia `retract`/`resect`/`incise` por `navigate`.

## Requisitos y casos de uso cubiertos

- RNF-11: verificación de esquema, tamaño, SHA-256 y firma antes de cargar o almacenar; un error
  específico por causa (`tests/tampering.rs`, `tests/store.rs`).
- RNF-23: rechazo de `deidentified_study` sin constancia (`tests/tampering.rs`).
- PT-SCE-01: los nueve pasos con su código (`tests/tampering.rs`, `tests/load.rs`); la prueba
  cruzada con el pipeline existe (`tests/pipeline_bundle.rs`) pero no se ha ejecutado con un
  paquete real del pipeline (ver límites).
- PT-SCE-02: reproducción 4D, plano de corte, medidas y anotaciones en coordenadas del caso
  (`tests/playback.rs`, `tests/scene.rs`).
- Casos de uso en los que participa (según `docs/11-trazabilidad.md`; el flujo completo es del
  runtime, del agente o de la nube):
  - UC-01 (definir una plantilla): lee y aplica la plantilla incluida en el paquete
    (herramientas habilitadas, ensayo permitido, transformación por defecto).
  - UC-07 (publicar el caso y asignarlo a mesas) y UC-24 (sincronizar casos mediante la
    sombra): verificación en la mesa de los nueve pasos con sus códigos `case_sync_error` y
    almacén local direccionado por contenido (`load_bundle`, `CaseStore`).
  - UC-10 (iniciar una sesión) y UC-21 (arrancar la mesa y autoverificarla): obtener y volver a
    verificar el caso guardado (`CaseStore::get`) y su resumen (`case_summary()`).
  - UC-11 (explorar en modo función): transformación del modelo, plano de corte y
    reproducción 4D.
  - UC-12 (medir y anotar): medidas y anotaciones en el marco del caso.
  - UC-15 (resecar o incidir): reglas de modo y herramienta, distancias a marcas de riesgo y
    regla de `hard_limit` (`hard_limits_hit`).
  - UC-16 (deshacer, reiniciar y comparar alternativas): `reset_view`, `reset_all`,
    instantáneas y alternativas A/B.
  - UC-33 (reproducir una sesión grabada): el estado de escena es determinista y se puede
    reconstruir aplicando los mismos comandos; la reproducción en sí es del runtime.

## Pruebas

| Archivo | Qué cubre |
|---|---|
| `tests/load.rs` | fantoma con todas las formas de blob, estudio de solo visualización, `fixed_nodes` vacío, `AllowUnsigned`, paso 5, manifiestos del escritor validados con el JSON Schema del contrato, ejemplos válidos e inválidos de `contracts/examples` firmados con una clave de prueba |
| `tests/tampering.rs` | byte cambiado, manifiesto editado tras firmar, firma de otra clave, `key_id` desconocido, firma ausente o de longitud errónea, blob truncado, con bytes de más o ausente, `shape` incoherente, índice fuera de rango, NaN/±inf, ruta con `..` o absoluta, enlaces simbólicos (blob, `blobs/`, firma), falta de constancia, `bundle_format` desconocido, reglas de tetraedros y triángulos, miembro desconocido |
| `tests/policy.rs` | límites de tamaño de manifiesto, blob (antes de abrirlo) y paquete, justo en el límite y un byte por debajo; paso 5 con firma obligatoria y con `AllowUnsigned`; clave sin uso `bundle`; orden de los pasos con varios fallos a la vez (2 antes de 3–5, 3 y 4 antes de 5, 5 antes de 6 y 8, 6 antes de 8) |
| `tests/store.rs` | idempotencia, rechazo de paquetes inválidos, recuperación tras escritura interrumpida, sustitución de copia dañada, eliminación, entradas ajenas, directorio de caso enlazado, directorios de dos casos válidos intercambiados (`get` comprueba el contenido contra su clave) |
| `tests/playback.rs` | exactitud en fases grabadas, periodicidad, continuidad, avance con velocidad positiva, negativa y cero, pausa, caso estático |
| `tests/scene.rs` | ida y vuelta mesa↔caso, transformación calculada a mano, límites de escala, pivote fijo con escala recortada, composición, rango del contrato en transformación y plano, distancias y longitudes a mano, medidas y anotaciones del contrato, grosor de pared contra el ejemplo del contrato, plano de corte (también desde la mesa con modelo girado y escalado), modo y herramienta (`retract` solo en ensayo), distancias a marcas calculadas a mano, márgenes, alternativas, `restore` de instantáneas no publicables, piezas de `scene_state` |
| pruebas unitarias (`src/`) | reglas de contenido de superficies y región, decodificación, rutas inseguras, lectura exacta, límites inclusivos de `within` y de `hard_limit` con valores exactos, copia preparada dañada que el almacén no confirma |
| `tests/hostile.rs` | 400 paquetes dañados al azar (semilla fija) cargados con ambas políticas, y 5000 iteraciones de valores hostiles (NaN, ±inf, extremos) contra la API de escena: sin pánicos |
| `tests/pipeline_bundle.rs` | prueba cruzada con el pipeline (ignorada sin `STARKPEL_PIPELINE_BUNDLE`) |

## Cifras

- `surface_at` con 2562 vértices y 20 fases (tamaño del ejemplo del contrato): **5,5 µs por
  llamada** (5,51 a 5,55 µs en cuatro ejecuciones), *medido en este contenedor* (`nproc` = 4,
  «Intel(R) Xeon(R) Processor», rustc 1.97.0) con
  `cargo test -p starkpel-scene --release --test playback -- --ignored --nocapture`. Sin control
  de la carga de la máquina; orientativa.
- Límites de carga por defecto: manifiesto 64 MiB, blob 1 GiB, suma de blobs 4 GiB. **Objetivo
  de diseño provisional**, configurable en `LoadPolicy`.
- Límites de escala por defecto `[0.1, 10]`: **objetivo de diseño provisional**.

## Límites / no implementado

- **Prueba cruzada con el pipeline no ejecutada con un paquete real**: `cloud/pipeline` no existe
  todavía en este repositorio. La ruta de la prueba se ha ejercitado con un paquete mínimo sin
  firmar escrito con un guion Python ad hoc (fuera del repositorio), cargado con
  `AllowUnsigned`; eso no sustituye a la prueba con el pipeline.
- **TOCTOU residual**: la comparación `lstat`/`fstat` detecta la sustitución de un archivo entre
  la comprobación y la apertura, pero un componente intermedio puede cambiar entre llamadas; no
  se usa `openat`/`O_NOFOLLOW` (requeriría `unsafe` o dependencias nuevas). El almacén reduce el
  riesgo porque guarda copias verificadas y las vuelve a verificar al leerlas.
- **Orientación de tetraedros casi degenerados**: se decide con el signo de un volumen calculado
  en `f64` a partir de coordenadas `f32`; no se usan predicados exactos. Un volumen ≤ 0 se
  rechaza.
- **Longitud de polilínea**: se calcula (`polyline_length_mm`) pero el contrato v1 no tiene un
  tipo de medida para ella (las medidas de longitud llevan exactamente dos puntos), así que no
  viaja en `scene_state.measurements`.
- **Almacén de un solo escritor**: abrir el almacén mientras otro proceso añade un caso borra su
  directorio de preparación. No hay bloqueo entre procesos. No se gestiona cuota de disco; solo
  se traduce `StorageFull`/`QuotaExceeded` a `storage_full`.
- **Sin formato de archivo comprimido**: se carga un directorio; la descarga y extracción son del
  agente.
- **`AllowUnsigned` no mira la firma** aunque exista; el caso queda marcado como no verificado.
- **Asignación de memoria**: que `surface_at` no reserva memoria se sostiene por lectura del
  código; no hay prueba con un asignador contador (el lint del workspace prohíbe `unsafe`, que
  exigiría `GlobalAlloc`).
- **Velocidad cero o negativa**: el reproductor las admite, pero no se pueden publicar en
  `scene_state.playback` (el contrato exige `[0.05, 4]`); `to_pieces()` devuelve error.
- `bundle_format` que no es un entero (por ejemplo `"1"`) se clasifica como `manifest_invalid`,
  no como `unsupported_format`.
- **`signing.key_id` ausente o mal formado**: no se puede hacer el paso 3 sin él, así que se
  informa como `manifest_invalid` (paso 1/6) antes que un hash esperado distinto (paso 5). El
  contrato no fija este caso.
- **`wall_thickness`**: este crate no busca la superficie opuesta (necesita la malla actual, que
  tiene el runtime); solo garantiza que valor y puntos concuerdan.
- **Memoria al cargar**: los bytes de los blobs de superficie se conservan hasta construir todas
  las superficies, así que el pico ronda dos veces su tamaño (bytes más vectores
  decodificados); se ha visto leyendo el código, no medido.
- **`advance_ticks(n)`** cuesta O(n); el runtime avanza de tick en tick.
