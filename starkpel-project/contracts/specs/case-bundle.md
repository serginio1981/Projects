# Paquete de caso (v1)

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Un paquete de caso (*case bundle*) contiene todo lo que la mesa necesita para mostrar y ensayar
un caso: anatomía por fases, región simulable, marcas de estructuras de riesgo, plantilla de
procedimiento y, si procede, constancia de desidentificación. Lo escribe el pipeline de
preparación (Python) y lo leen el runtime de borde (Rust) y el visor (TypeScript, a través del
runtime).

Esquemas: `jsonschema/case-manifest.schema.json`, `jsonschema/procedure-template.schema.json`,
`jsonschema/deid-attestation.schema.json`. Vector de firma separada:
`vectors/signed-envelope.json` (miembro `detached`).

## 1. Estructura

```
manifest.json       JSON UTF-8 sin BOM; describe todo lo demás
manifest.sig        firma Ed25519: 64 bytes crudos sobre los bytes exactos de manifest.json
blobs/<name>.bin    arreglos crudos little-endian en orden C, sin cabecera ni relleno
```

- `<name>` es la clave del blob en `manifest.blobs` y cumple `^[a-z0-9][a-z0-9_.-]{0,63}$`.
- `path` de cada blob es exactamente `blobs/<name>.bin`. No hay subdirectorios ni rutas relativas
  con `..`.
- **Identidad del paquete**: `manifest_sha256` = SHA-256 de los bytes exactos de `manifest.json`.
  Ese valor, junto con `case_id` y `case_version`, identifica el paquete en la sombra del
  dispositivo, en el boleto de ensayo y en el registro de sesión.

## 2. `manifest.json`

| Campo | Tipo | Descripción |
|---|---|---|
| `bundle_format` | 1 | Versión del formato del paquete. |
| `case_id` | UUID | Identificador del caso. |
| `case_version` | entero ≥ 1 | Un paquete nuevo del mismo caso tiene una versión mayor. |
| `title` | string | Título; sin identificadores de pacientes. |
| `created_at` | RFC 3339 UTC | Fecha de construcción. |
| `synthetic` | bool | true si y solo si `source.kind` = `synthetic_phantom`. |
| `source` | objeto | `kind` (`synthetic_phantom` \| `deidentified_study`), `generator`, `generator_version`. |
| `deid_attestation` | objeto o `null` | Obligatoria (objeto) si `deidentified_study`; `null` si es sintético. |
| `units` | `"m"` | Todas las posiciones están en metros. |
| `anatomy` | objeto | `cycle` (`phase_count`, `cycle_duration_ms`, `phase_labels`) y `surfaces`. |
| `sim_region` | objeto o `null` | Malla tetraédrica de la región simulable; `null` si el caso no se puede ensayar. |
| `landmarks` | lista | Estructuras de riesgo y referencias. |
| `procedure_template` | objeto | Plantilla de procedimiento (datos, no código). |
| `blobs` | mapa | nombre → `path`, `dtype`, `shape`, `byte_length`, `sha256`. |
| `signing` | objeto | `key_id` y `algorithm` = `ed25519`. |

El manifiesto se firma **antes** de la aprobación clínica del modelo; por eso no contiene la
aprobación ni su `scope_note`, que viajan en el boleto de ensayo (`specs/signed-documents.md`).
La retirada de un caso (`withdrawn`) tampoco está en el manifiesto: llega por la sombra deseada
(`specs/mqtt-topics.md`).

## 3. Blobs

Cada blob es un arreglo de elementos de 4 bytes, *little-endian*, en orden C (el último índice
varía más rápido):

| `dtype` | Elemento |
|---|---|
| `f32` | IEEE-754 binary32 |
| `u32` | entero sin signo de 32 bits |

`byte_length` = 4 × producto de `shape` = tamaño exacto del archivo. `sha256` = SHA-256 del
archivo.

Blobs que el manifiesto referencia:

| Referencia | `dtype` | `shape` | Contenido |
|---|---|---|---|
| `anatomy.surfaces[].positions` | `f32` | `[phase_count, vertex_count, 3]` | Posición de cada vértice en cada fase, marco del caso, metros. La topología no cambia entre fases. |
| `anatomy.surfaces[].indices` | `u32` | `[triangle_count, 3]` | Triángulos; índices de vértice; sentido antihorario visto desde fuera. |
| `sim_region.nodes` | `f32` | `[node_count, 3]` | Nodos de la malla tetraédrica en la fase de reposo. |
| `sim_region.tetrahedra` | `u32` | `[tet_count, 4]` | Tetraedros; índices de nodo; orientación positiva. |
| `sim_region.fixed_nodes` | `u32` | `[fixed_count]` | Índices de nodos anclados, estrictamente crecientes. `fixed_count` puede ser 0 (archivo vacío). |

**Orientación positiva** de un tetraedro `(a, b, c, d)` con posiciones de reposo `p`:
`dot(cross(p_b − p_a, p_c − p_a), p_d − p_a) > 0`. Su volumen de reposo es ese valor dividido
por 6.

**Fases.** Las fases están equiespaciadas en el tiempo: la fase `i` corresponde al instante
`i × cycle_duration_ms / phase_count`. El ciclo es cíclico: tras la última fase viene la primera.
Una posición de fase continua `φ` (campo `phase` de los contratos) muestra la interpolación
lineal entre la fase `floor(φ)` y la fase `(floor(φ) + 1) mod phase_count` con peso `φ − floor(φ)`.

**Fase de la malla.** La malla tetraédrica corresponde a una única fase, `rest_phase_index`. La
plantilla indica la fase recomendada para el ensayo (`rehearsal.recommended_phase_index`), que
debe coincidir con ella. En el fantoma de referencia es telediástole (supuesto por validar con un
cirujano).

## 4. Marcas (`landmarks`)

Cada marca tiene `id`, `label`, `role` (`risk_structure` \| `reference`), `kind` (`advisory` \|
`hard_limit`), `geometry` (`point`, `polyline` o `sphere`, en el marco del caso y en la fase de
reposo), `uncertainty_margin_m`, `origin` (`synthetic`, `imaged`, `inferred`, `derived`) y
`demo_value`.

- `advisory`: entrar en su margen activa un aviso.
- `hard_limit`: además, eliminar tejido dentro de su geometría emite un evento de riesgo
  `hard_limit_violated` que exige reconocimiento.
- En un fantoma sintético, posiciones y márgenes no tienen significado clínico (`demo_value` =
  true, `origin` = `synthetic`).

Distancia de un punto `p` (marco del caso, metros) a la geometría de una marca, y punto más
cercano de la geometría:

| `geometry.type` | Distancia `d(p)` | Punto más cercano |
|---|---|---|
| `point` | \|p − `position`\| | `position` |
| `polyline` | La menor distancia a sus segmentos (incluido el que une el último punto con el primero si `closed` es true) | El punto de ese segmento |
| `sphere` | max(0, \|p − `center`\| − `radius_m`): la esfera es **sólida** | El punto de la superficie sobre el segmento de `p` a `center`; el propio `p` si está dentro |

Reglas de evaluación (el brief no las define; decisión del contrato, por validar con usuarios):

- **Medida `distance_to_landmark`**: `points` = [punto elegido, punto más cercano de la
  geometría] y `value` = 1000 × `d(p)`. Para una esfera el segundo punto está en su superficie,
  no en su centro.
- **Aviso `landmark_margin_violated`** (marcas `advisory` y `hard_limit`): activo mientras
  `d(a)` ≤ `uncertainty_margin_m`, donde `a` es el punto de acción de la herramienta activa
  llevado al marco del caso en la fase de reposo; `warning.subject` es el `id` de la marca. Con
  margen 0 el aviso solo se activa sobre la geometría misma. Cómo se obtiene `a` a partir de la
  mano es asunto del runtime (`docs/07-borde-tiempo-real.md`), no de este contrato.
- **Riesgo `hard_limit_violated`**: una marca `hard_limit` es siempre una **esfera** (el esquema
  lo impone): un punto o una polilínea no tienen interior, y «dentro de su geometría» no
  significaría nada. Una eliminación viola el límite cuando el centroide, **en posiciones de
  reposo** (`sim_region.nodes`), de al menos uno de los tetraedros eliminados en ese paso cumple
  \|c − `center`\| ≤ `radius_m`. Se emite un evento por marca y por paso, con `landmark_id` = `id`
  de la marca. El margen `uncertainty_margin_m` **no** amplía el límite: solo adelanta el aviso.
  Evaluar en posiciones de reposo hace que el resultado no dependa de la deformación del tejido
  en ese instante y sea el mismo al reproducir el registro.

## 5. Firma

- Algoritmo: Ed25519 puro (sin *pre-hash* ni contexto) sobre los **bytes exactos** de
  `manifest.json`, incluido cualquier salto de línea final.
- `manifest.sig`: los 64 bytes crudos de la firma, sin codificar.
- `signing.key_id` selecciona la clave pública en el almacén de confianza del verificador. Las
  claves públicas se distribuyen fuera del paquete (la mesa las recibe en su alta).
- Antes de verificar la firma, el único valor del manifiesto que se usa es `signing.key_id`, y
  solo para elegir una clave del almacén local.

## 6. Verificación al cargar

El lector (runtime de borde, o `verify` del pipeline) aplica estos pasos **en orden** y se detiene
en el primero que falla. Los códigos son los de `shadow-reported.cases[].error`.

| Paso | Comprobación | Código si falla |
|---|---|---|
| 1 | `manifest.json` existe, es UTF-8 sin BOM, es JSON y no tiene claves duplicadas | `manifest_invalid` |
| 2 | `bundle_format` = 1 | `unsupported_format` |
| 3 | `signing.key_id` está en el almacén de confianza | `unknown_key` |
| 4 | `manifest.sig` existe, mide 64 bytes y la firma verifica sobre los bytes de `manifest.json` | `signature_invalid` |
| 5 | Si se espera un `manifest_sha256` concreto (sombra deseada, boleto): coincide | `hash_mismatch` |
| 6 | El manifiesto valida contra `case-manifest.schema.json` | `manifest_invalid` |
| 7 | Restricciones cruzadas del manifiesto (sección 7, grupo A) | `manifest_invalid` |
| 8 | Cada blob existe, su tamaño es `byte_length` y su SHA-256 es `sha256` | `hash_mismatch` |
| 9 | Restricciones sobre el contenido de los blobs (sección 7, grupo B) | `manifest_invalid` |

Un paquete que no supera todos los pasos **no se carga**. La única excepción es la política de
desarrollo, que debe activarse de forma explícita en la configuración del runtime: permite omitir
los pasos 3 y 4, y entonces `hello.case.signature_verified` y
`session_start.data.case_signature_verified` valen false y el visor lo muestra.

## 7. Restricciones que el esquema no expresa

Grupo A (solo manifiesto):

1. Todo blob nombrado en `anatomy` o `sim_region` existe en `blobs`, y toda entrada de `blobs`
   está nombrada en algún sitio.
2. `blobs[name].path` = `blobs/` + `name` + `.bin`.
3. `byte_length` = 4 × producto de `shape`.
4. `dtype` y `shape` de cada blob son los de la tabla de la sección 3 (número de dimensiones,
   última dimensión 3 o 4, primera dimensión de `positions` = `phase_count`).
5. Las dos referencias de una superficie son coherentes: los índices caben en `vertex_count`
   (se comprueba en el grupo B).
6. Identificadores únicos dentro de su lista: superficies, marcas, vistas, pasos, definiciones de
   medida, vocabulario de anotación, enfoques del plan.
7. `phase_labels[].phase_index` < `phase_count`, sin repetidos.
8. `sim_region.rest_phase_index` < `phase_count`;
   `procedure_template.rehearsal.recommended_phase_index` < `phase_count` y, si hay
   `sim_region`, igual a `rest_phase_index`.
9. `sim_region.replaces_surfaces` nombra superficies existentes.
10. `procedure_template.default_view`, si no es `null`, nombra una vista existente.
11. `measurement_definitions[].landmark_id` no es `null` si y solo si `kind` =
    `distance_to_landmark`, y nombra una marca existente.
12. `procedure_template.steps[].tool` pertenece a `tools_enabled`.

El esquema sí expresa (y por tanto dan `manifest_invalid` en el paso de validación): una marca
`hard_limit` con geometría distinta de `sphere`; `synthetic` incoherente con `source.kind`;
`deid_attestation` ausente en un estudio desidentificado.

Grupo B (contenido de los blobs):

1. Todos los valores `f32` son finitos.
2. Todo índice de triángulo es < `vertex_count`; todo índice de tetraedro y de nodo fijo es <
   `node_count`.
3. `fixed_nodes` es estrictamente creciente.
4. Ningún tetraedro repite un nodo y todos tienen orientación positiva.
5. Ningún triángulo repite un vértice.

## 8. Casos límite

| Caso | Comportamiento exigido |
|---|---|
| Blob con tamaño distinto de `byte_length` | `hash_mismatch`; no se lee su contenido. |
| `byte_length` distinto de 4 × producto de `shape` | `manifest_invalid` (paso 7), aunque el archivo tenga ese tamaño. |
| Archivos en `blobs/` no listados en el manifiesto | El runtime los ignora; `verify` del pipeline los señala. |
| Blob listado que falta | `hash_mismatch`. |
| `phase_count` = 1 | Caso estático; `cycle_duration_ms` se ignora y la reproducción no avanza. |
| `sim_region` = `null` | El caso se puede ver pero no ensayar (`set_mode rehearsal` se rechaza con `no_sim_region`). |
| `fixed_count` = 0 | Válido; archivo de 0 bytes cuyo SHA-256 es el de la entrada vacía. |
| Claves JSON duplicadas en el manifiesto | `manifest_invalid`: los analizadores de distintos lenguajes las resuelven de forma diferente. |
| `bundle_format` desconocido | `unsupported_format`; no se intenta interpretar nada más. |
| Marca `hard_limit` con geometría `point` o `polyline` | `manifest_invalid`: el manifiesto no valida contra el esquema. |
| Marca con `uncertainty_margin_m` = 0 | Válida; el aviso solo se activa sobre la geometría. |
| Punto de medida dentro de una esfera | `distance_to_landmark` vale 0 y los dos puntos coinciden. |
| `manifest.sig` con longitud distinta de 64 | `signature_invalid`. |
| Mismo `case_id` y `case_version` con otro `manifest_sha256` | Son paquetes distintos; manda el *hash*. El plano de control no debe reutilizar una versión. |

## 9. Constancia de desidentificación y plantilla

- `deid_attestation` declara que el estudio de origen pasó por el paso de desidentificación del
  pipeline **dentro de la institución**. Ese paso implementa un subconjunto declarado del perfil
  básico de confidencialidad de DICOM; no es una implementación completa ni validada, y la
  constancia **no garantiza anonimato**. No contiene datos del paciente ni nombres: solo recuentos,
  la herramienta, el conjunto de reglas y el *hash* del informe detallado que se queda en la
  institución.
- `procedure_template` lleva herramientas habilitadas, ajustes de ensayo, vistas, pasos sugeridos,
  definiciones de medida, vocabulario de anotación, enfoques del formulario de plan y umbrales de
  aviso. Su contenido clínico **no está validado** (`clinically_validated` = false); los umbrales
  son disparadores de aviso, no recomendaciones clínicas.

## Decisiones del contrato

1. **Solo se define la forma de directorio.** El brief (5.7) menciona «directorio (o archivo)»,
   pero la sección 8.4 solo define el directorio. Un contenedor de archivo único queda fuera de
   la versión 1; la distribución descarga `manifest.json`, `manifest.sig` y cada blob por
   separado.
2. **Orden de verificación** de la sección 6 y correspondencia con los códigos de error.
3. **Orientación de tetraedros y triángulos** (sección 3).
4. **Claves duplicadas** en el manifiesto se rechazan.
5. **`kind` de marca** (`advisory` \| `hard_limit`) y campos `origin`, `demo_value`,
   `uncertainty_margin_m`, que el brief no detalla.
6. El manifiesto **no** lleva la aprobación clínica ni la retirada (se firman antes).
7. **Distancia a una marca** (esfera sólida, polilínea por segmentos), punto final de
   `distance_to_landmark` y condición del aviso de margen (sección 4).
8. **Una marca `hard_limit` es una esfera**, y la violación se evalúa con los centroides en
   reposo de los tetraedros eliminados (sección 4). Por validar con usuarios clínicos; un volumen
   de otra forma exigiría un tipo de geometría nuevo y, con él, `bundle_format` 2.

## Límites / no implementado

- No hay cifrado del paquete en reposo ni en tránsito en este contrato (el transporte usa HTTPS).
- No hay compresión de blobs.
- La segmentación de imagen real a malla no forma parte del proyecto en esta etapa: los paquetes
  de prueba son fantomas sintéticos generados por código.
- Los parámetros de material (`sim_region.material`) son marcadores sin validación biomecánica.
