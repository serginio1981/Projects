# starkpel-sim

> Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

## Propósito

Este crate simula el tejido blando de la región simulable de un caso: una malla tetraédrica que
se deforma al agarrarla y de la que se eliminan elementos al incidir o resecar. Lo usa el runtime
de borde a través de una interfaz (`TissueModel`), de modo que el modelo pueda sustituirse sin
tocar el resto del sistema.

Contiene una implementación, `XpbdTissue`: dinámica basada en posiciones con *compliance* (XPBD)
de pasos pequeños, con restricciones de distancia y de volumen. Es un modelo geométrico elegido
por su costo acotado y su comportamiento estable; **no es un modelo validado de ningún tejido**
(ver «Límites / no implementado»).

Depende de `glam`, `serde`, `sha2` y `thiserror`. No usa hilos, reloj, números aleatorios ni
código `unsafe`. Unidades: metros, kilogramos y segundos. El estado simulado es `f32`.

## Qué contiene

| Elemento | Función |
|---|---|
| `TetMesh` | Malla tetraédrica validada en reposo, con adyacencia por caras. `TetMesh::block` genera un bloque estructurado para pruebas. `fingerprint()` da un SHA-256 de la malla. |
| `TissueModel` | Interfaz del modelo: paso fijo, calidad, agarre, resección, incisión, superficie y su versión, instantánea y restauración, volumen eliminado, consultas geométricas y `state_hash`. Es segura como objeto (`dyn TissueModel`). |
| `XpbdTissue` | Implementación XPBD. Además de la interfaz ofrece nodos fijos (`fix_nodes`, `set_fixed_position`), gravedad, número de subpasos y lectura de masas, velocidades y volúmenes. |
| `Material`, `SimConfig`, `Quality` | Parámetros del material (densidad, *compliances*, amortiguamiento) y del integrador (paso, subpasos, gravedad, *compliance* del agarre, límite de estiramiento). |
| `Region`, `BladeSweep` | Región de resección (esfera, cápsula o unión) y superficie barrida por la hoja entre dos instantes. |
| `Snapshot`, `GrabState`, `GrabNode` | Estado dinámico completo para deshacer. Sus campos son públicos para que un modelo definido fuera del crate pueda producirlos y consumirlos. |
| `StepStats`, `RemovalReport`, `RayInterval`, `NearestNode`, `SurfaceProximity` | Resultados de un paso, de una eliminación y de las consultas. |
| `state_hash_of`, `pack_bits`, `unpack_bits`, `total_thickness` | Funciones auxiliares compartidas por cualquier implementación de la interfaz. |
| `MeshError`, `SimError` | Errores tipados. |

## Modelo físico y ecuaciones

### Estado y masas

Cada nodo tiene posición `x`, velocidad `v` y masa concentrada: un cuarto de `densidad × volumen
en reposo` de cada tetraedro vivo que lo contiene. Los nodos fijos y los que se quedan sin
tetraedros vivos tienen masa inversa `w = 0` y no se mueven.

### Un subpaso

Un paso de `dt` (1/120 s por defecto) se divide en `n` subpasos de longitud `h = dt / n`. Cada
subpaso hace **una sola pasada** de Gauss-Seidel sobre todas las restricciones:

1. Predicción: `v ← v + g h`, desplazamiento `d ← v h`.
2. Para cada restricción `C(x) = 0` con *compliance* `α`, evaluada en `x + d`:
   `Δλ = −C / (Σ_k w_k |∇_k C|² + α / h²)` y `d_k ← d_k + w_k Δλ ∇_k C`.
3. Actualización: `x ← x + d`, `v ← d / h` y amortiguamiento `v ← v · max(0, 1 − c h)`, con `c`
   la tasa de amortiguamiento del material en 1/s.

El multiplicador no se acumula entre subpasos; la rigidez de una restricción es `1 / α`
(`α = 0` la hace rígida e infinito la desactiva).

Restricciones:

- **Distancia**, una por arista única de los tetraedros vivos: `C = |x_i − x_j| − L0`,
  *compliance* en m/N.
- **Volumen**, una por tetraedro vivo: `C = V − V0` con
  `V = ((x_1 − x_0) × (x_2 − x_0)) · (x_3 − x_0) / 6`. Gradientes: `∇_1 = e_2 × e_3 / 6`,
  `∇_2 = e_3 × e_1 / 6`, `∇_3 = e_1 × e_2 / 6` con `e_k = x_k − x_0`, y `∇_0 = −(∇_1 + ∇_2 + ∇_3)`.
  *Compliance* en m⁵/N.
- **Unión** (agarre), una por nodo agarrado: `C = |x − objetivo|`, *compliance* en m/N.

Orden dentro del subpaso: distancias, volúmenes, uniones. Dentro de cada tipo, las restricciones
se ordenan por un coloreado voraz (dos restricciones del mismo color no comparten nodo) y luego
por índice. El orden es una decisión de modelado: con una sola pasada, lo que se resuelve al
final es lo que mejor se cumple. Las uniones van al final para que el nodo agarrado alcance su
objetivo, y los volúmenes después de las distancias para conservar mejor el volumen que las
longitudes.

### Formulación en desplazamientos

Durante el subpaso las posiciones no se tocan: se acumula el desplazamiento `d` y las
restricciones se evalúan sobre `(x_i − x_j) + (d_i − d_j)`. Es algebraicamente el esquema
habitual `v = (x_nueva − x_vieja) / h`, pero conserva la parte del desplazamiento menor que la
separación entre valores `f32` de la coordenada. Con posiciones redondeadas, una aceleración por
debajo de `ulp(x) / (2 h²)` se perdería en cada subpaso (prueba
`velocity_keeps_sub_ulp_displacements`).

### Sesgo de la pasada única

Una pasada por subpaso no converge: en equilibrio queda un sesgo proporcional a `h²` que no
depende de la *compliance*. Para una cadena colgante de `n` eslabones el alargamiento simulado
es el analítico `α m g n (n + 1) / 2` más `h² g n (n − 1) / 2`; la prueba
`hanging_chain_matches_analytic_elongation` comprueba ambas expresiones y que el error cae unas
16 veces al dividir `h` entre 4. La consecuencia práctica es que la rigidez aparente depende del
número de subpasos, además de la malla.

### Calidad

`Quality::Low`, `Medium` y `High` fijan 4, 8 y 16 subpasos. `set_substeps` acepta de 1 a 1024,
el mismo intervalo que el campo `substeps` de los contratos del registro de sesión y del
WebSocket.

## Agarre

`grab_begin(centro, radio)` toma los nodos dinámicos a menos de `radio` del centro. Cada uno
guarda su desplazamiento respecto del centro y un peso `p = 1 − distancia / radio`. Su objetivo
es `centro del agarre + desplazamiento` y su unión tiene *compliance* `grab_compliance / p`: los
nodos del borde del agarre se sujetan con menos fuerza. `grab_move` desplaza el centro y
`grab_end` o `release_all_grabs` sueltan. Un agarre sin nodos no se crea. Si una eliminación
deja huérfano un nodo agarrado, el agarre lo suelta.

`StepStats` informa la distancia máxima entre un nodo agarrado y su objetivo y marca
`overstretch` cuando alguna arista supera `stretch_limit` veces su longitud en reposo (1.5 por
defecto). Es solo un aviso: el tejido no se rasga.

## Incisión y resección

Las dos operaciones eliminan tetraedros enteros; ninguna divide elementos ni renumera nodos o
tetraedros.

- `resect(&Region)` elimina los tetraedros vivos cuyo **centroide**, en la configuración actual,
  está dentro de la región (el borde cuenta como dentro).
- `incise(&BladeSweep)` elimina los tetraedros vivos que tienen una **arista** que cruza la
  superficie barrida por la hoja, también en la configuración actual. El cuadrilátero barrido
  `(a0, b0, b1, a1)` se trata como los triángulos `(a0, b0, b1)` y `(a0, b1, a1)`. El segmento y
  los triángulos son cerrados: tocar en un extremo cuenta como cruzar.

Tras cada eliminación se recalculan desde cero masas, nodos activos, restricciones activas,
superficie y volumen eliminado (suma de volúmenes en reposo). Regiones o barridos con valores no
finitos no eliminan nada.

## Superficie

`surface_triangles()` devuelve las caras de los tetraedros vivos cuyo vecino no existe o está
eliminado, orientadas hacia fuera (antihorario vistas desde fuera), en orden de (tetraedro, cara
local). Los índices son los de los nodos de la malla. `surface_version()` aumenta en uno con cada
cambio de topología, incluida una restauración que cambia el conjunto de eliminados.

## Consultas

- `ray_thickness(origen, dirección)`: intervalos del rayo dentro de tejido vivo, en metros desde
  el origen. Es la unión de los tetraedros cruzados; intervalos contiguos se fusionan.
- `nearest_node(punto)`: nodo activo más cercano.
- `distance_to_surface(punto)`: distancia sin signo al triángulo de superficie más cercano.

Las tres recorren todos los elementos (ver límites) y usan la configuración actual.

## Determinismo, `state_hash` e instantáneas

- `state_hash` es SHA-256 de las posiciones (`x`, `y`, `z` de cada nodo en `f32` *little-endian*,
  en orden de nodo) seguidas del mapa de bits de tetraedros eliminados (bit `i % 8` del byte
  `i / 8`, bit menos significativo primero). Es la definición de
  `contracts/specs/session-log.md`, sección 4; la prueba `state_hash_matches_the_contract_vectors`
  lee `contracts/vectors/state-hash.json`.
- El código itera siempre en el mismo orden y no usa tablas hash, hilos ni reloj. La misma
  secuencia de llamadas da los mismos hashes con el mismo binario y la misma arquitectura,
  también en procesos distintos (prueba `hashes_are_identical_across_processes`). Durante la
  revisión se comparó además, a mano y en este contenedor, una sesión de 240 pasos entre el
  perfil de desarrollo, el perfil `release` y `release` con `-C target-cpu=native`: el mismo
  resumen en los tres. Esa comparación no está automatizada y no dice nada de otras máquinas.
- La configuración de reposo es un punto fijo exacto: sin fuerzas externas el hash no cambia
  nunca. Para eso las longitudes y volúmenes en reposo de las restricciones son los valores `f32`
  que el propio solver calcula.
- `snapshot()` guarda posiciones, velocidades, eliminados, nodos fijos, agarres, contador de
  agarres, contador de pasos y la huella de la malla. `restore()` valida todo antes de tocar el
  modelo y rechaza la instantánea entera si algo no cuadra, incluida una instantánea de otra
  malla con el mismo número de nodos y tetraedros. Restaurar y repetir las mismas entradas
  reproduce la trayectoria bit a bit. La configuración (material, calidad, gravedad) no forma
  parte de la instantánea.

## Errores y robustez

- `TetMesh::new` rechaza: coordenadas no finitas, índices fuera de rango o repetidos, tetraedros
  degenerados (`6 |V| / L_max³ < 1e-6`), tetraedros duplicados, caras compartidas por más de dos
  tetraedros y tetraedros vecinos del mismo lado de su cara. Reorienta los de volumen negativo.
- `Material::validate` y `SimConfig::validate` comprueban los intervalos documentados.
- `step` devuelve `SimError::Diverged` si alguna posición, velocidad o medida deja de ser finita.
  En ese caso restaura el estado anterior al paso y no avanza el contador.
- Las entradas no finitas en agarres, regiones, barridos y consultas se rechazan o no tienen
  efecto; nunca entran en el estado.
- `step` no reserva memoria (ver «Cifras medidas»). Las eliminaciones, las instantáneas, las
  consultas por rayo y `state_hash` sí reservan memoria temporal.

## Cómo compilar, probar y medir

Desde `edge/`:

```sh
cargo build -p starkpel-sim --release
cargo test -p starkpel-sim
cargo test -p starkpel-sim -- --nocapture     # imprime además las cifras de las pruebas
cargo clippy -p starkpel-sim --all-targets -- -D warnings
cargo fmt -p starkpel-sim -- --check
cargo run --release -p starkpel-sim --example bench            # 300 pasos medidos por fila
cargo run --release -p starkpel-sim --example bench -- 1000    # otro número de pasos
```

Las pruebas no usan red, puertos ni archivos temporales. Una de ellas vuelve a lanzar el propio
binario de pruebas dos veces para comparar hashes entre procesos.

## Pruebas

| Qué se comprueba | Prueba | Archivo |
|---|---|---|
| Solución estática analítica (cadena colgante; nodo suspendido de tres resortes) | `hanging_chain_matches_analytic_elongation`, `suspended_node_matches_the_analytic_equilibrium` | `src/kernel.rs`, `tests/statics.rs` |
| Bloque colgante: converge y es simétrico | `hanging_block_converges_and_is_symmetric` | `tests/statics.rs` |
| Volumen bajo compresión con restricción rígida | `rigid_volume_constraint_conserves_volume_under_compression` | `tests/statics.rs` |
| Mismas entradas, mismos hashes (en el proceso y entre procesos) | `two_runs_with_the_same_inputs_produce_the_same_hashes`, `hashes_are_identical_across_processes` | `tests/determinism.rs` |
| Instantánea y restauración bit a bit | `snapshot_and_restore_are_bit_exact` | `tests/determinism.rs` |
| Volumen resecado con una esfera converge al analítico | `resected_sphere_volume_converges_to_the_analytic_value` | `tests/topology.rs` |
| Incisión plana: dos componentes desconectadas | `incision_through_the_block_leaves_two_components` | `tests/topology.rs` |
| Superficie cerrada y orientada hacia fuera | `surface_is_closed_and_oriented_outwards` | `tests/topology.rs` |
| Grosor por rayo en bloque y tras resecar una capa | `ray_thickness_in_a_block_and_after_removing_a_layer` | `tests/topology.rs` |
| Agarre: acerca, los fijos no se mueven, vuelve al soltar, marca el sobreestiramiento | `grab_pulls_towards_the_target_and_releases_back_to_rest`, `overstretch_is_flagged` | `tests/interaction.rs` |
| Operaciones aleatorias con semilla fija | `random_operation_sequences_keep_every_invariant` | `tests/properties.rs` |

Además de esas once: proyección de volumen contra gradientes numéricos, punto fijo exacto en
reposo, conservación del momento, energía cinética en caída libre, pesos del agarre contra la
solución analítica, incisión contra una formulación independiente por orientaciones, rayos por
nodos de la malla contra la caja, incisión y consultas en la configuración deformada, rechazo de
instantáneas ajenas o corruptas, entradas hostiles, y un segundo modelo de tejido definido fuera
del crate que pasa las mismas comprobaciones de interfaz que XPBD (`tests/plugin.rs`).

Durante la revisión se aplicaron a mano 58 mutaciones al código sobre una copia de trabajo
(signos, factores, orden, configuración de reposo en lugar de la actual, validaciones omitidas):
49 sobre el código original y 9 sobre el añadido al corregirlo. De las 49, el conjunto de pruebas
original no detectaba diez; cada una tiene ahora una prueba que falla con ella. Otra es
equivalente (no cambia el comportamiento observable). Las 9 restantes se detectan. Ese ejercicio
no está automatizado en el repositorio.

## Cifras medidas

Todo lo que sigue está **medido en este contenedor; no es el hardware objetivo**. Entorno:
`nproc` = 4, modelo de CPU según `/proc/cpuinfo` «Intel(R) Xeon(R) Processor», Linux,
`rustc 1.97.0`. El contenedor es compartido: había otros procesos de construcción activos
durante las mediciones.

### Tiempo por paso

Comando: `cargo run --release -p starkpel-sim --example bench` (perfil `release` del workspace:
`opt-level = 3`, LTO *thin*, una unidad de generación de código). Escenario: bloque de 6 cm con
la base fija, gravedad y un agarre en movimiento; 30 pasos de calentamiento y 300 medidos por
fila. El solver usa un solo hilo. La última columna divide el percentil 95 entre el periodo de
un paso de 1/120 s (8.333 ms).

| Celdas | Nodos | Tetraedros | Aristas | Calidad | Subpasos | Media (ms) | p95 (ms) | Máx (ms) | p95 / periodo |
|---|---|---|---|---|---|---|---|---|---|
| 6×6×6 | 343 | 1296 | 1854 | low | 4 | 0.135 | 0.145 | 0.171 | 0.02 |
| 6×6×6 | 343 | 1296 | 1854 | medium | 8 | 0.257 | 0.267 | 0.278 | 0.03 |
| 6×6×6 | 343 | 1296 | 1854 | high | 16 | 0.503 | 0.516 | 0.528 | 0.06 |
| 10×10×10 | 1331 | 6000 | 7930 | low | 4 | 0.607 | 0.621 | 0.660 | 0.07 |
| 10×10×10 | 1331 | 6000 | 7930 | medium | 8 | 1.172 | 1.188 | 2.682 | 0.14 |
| 10×10×10 | 1331 | 6000 | 7930 | high | 16 | 2.287 | 2.314 | 2.872 | 0.28 |
| 16×16×16 | 4913 | 24576 | 31024 | low | 4 | 2.549 | 2.563 | 4.567 | 0.31 |
| 16×16×16 | 4913 | 24576 | 31024 | medium | 8 | 4.849 | 4.906 | 5.201 | 0.59 |
| 16×16×16 | 4913 | 24576 | 31024 | high | 16 | 9.448 | 9.610 | 10.609 | 1.15 |
| 24×24×24 | 15625 | 82944 | 102024 | low | 4 | 8.677 | 8.785 | 9.649 | 1.05 |
| 24×24×24 | 15625 | 82944 | 102024 | medium | 8 | 16.553 | 16.719 | 17.591 | 2.01 |
| 24×24×24 | 15625 | 82944 | 102024 | high | 16 | 32.661 | 33.239 | 59.047 | 3.99 |

Lectura, sin extrapolar:

- El tiempo crece en proporción al número de tetraedros y al de subpasos.
- En esta máquina un paso cabe en su periodo de 8.333 ms hasta 24576 tetraedros con 8 subpasos;
  con 16 subpasos, o con 82944 tetraedros a cualquier calidad, **no cabe**.
- Una segunda ejecución inmediata dio medias dentro del 7 % de estas y un p95 de 3.20 ms en la
  fila 10×10×10 con 16 subpasos (2.31 ms aquí). Los máximos varían más (hasta 59 ms en una
  fila).
- El tiempo de un paso es solo una parte del presupuesto del lazo del runtime, que este crate no
  mide. No se afirma el cumplimiento de ningún objetivo de tiempo real.

### Precisión y conservación

Comando: `cargo test -p starkpel-sim -- --nocapture` (perfil de pruebas del workspace). Las
pruebas imprimen estos valores y afirman cotas más holgadas.

| Magnitud | Valor medido |
|---|---|
| Nodo suspendido de tres resortes: error relativo frente al descenso analítico (3.0537e-4 m) con 8 / 16 / 32 / 64 subpasos | 9.1e-3 / 2.3e-3 / 5.7e-4 / 1.3e-4 |
| Cadena colgante: error relativo frente al alargamiento analítico | menor que 1 % con 8 subpasos y que 0.1 % con 32 (cotas afirmadas) |
| Bloque colgante de 4 cm: descenso con 8 / 32 subpasos | 5.327e-4 m / 4.916e-4 m |
| Bloque colgante: defecto de simetría con 8 / 32 subpasos | 2.5e-5 m / 1.8e-6 m |
| Compresión del 15 %: cambio de volumen sin restricción de volumen | −12.4 % |
| Compresión del 15 %: cambio de volumen con restricción rígida, 16 / 32 subpasos | −0.48 % / −0.11 % |
| Resección con esfera: error relativo medio del volumen con 8 / 16 / 32 celdas por lado | 1.8e-2 / 3.5e-3 / 1.1e-3 |
| Pesos del agarre: descenso de un nodo sujeto frente a `grab_compliance · m · g / p` | 3.924003e-3 m frente a 3.924000e-3 m |
| Caída libre 0.5 s: energía cinética informada frente a `M v² / 2` | 3.247962e-1 J frente a 3.247968e-1 J |
| Bloque libre sin amortiguamiento, 1 s: deriva relativa del momento lineal con 4 / 8 / 32 subpasos | 2.3e-6 / 6.8e-6 / 3.0e-5 |
| Ídem, momento angular | 2.2e-3 / 2.2e-3 / 8.7e-4 |
| Rayos por pares de nodos de un bloque intacto (2325 rayos): error máximo del grosor | 2.0e-8 m |
| Bloque en reposo, 240 pasos, cuatro mallas: pasos en los que cambia el hash | 0 |

### Reservas de memoria por llamada

Medidas con un asignador contador en una copia de trabajo (ese arnés necesita `unsafe` y no está
en el repositorio), sobre un bloque de 6×6×6 celdas:

| Llamada | Reservas |
|---|---|
| `step` (en reposo, tras un agarre nuevo, tras resecar, incidir, restaurar o cambiar la calidad) | 0 |
| `grab_begin` | 4 a 6 |
| `resect` / `incise` | 6 / 10 |
| `snapshot` / `restore` | 7 / 7 |
| `state_hash` | 2 |
| `ray_thickness` | 6 |
| `nearest_node`, `distance_to_surface` | 0 |

La prueba `the_attachment_buffer_is_sized_when_the_grabs_change` comprueba dentro del repositorio
que el paso no reasigna el búfer de uniones.

## Decisiones

- **Una pasada por subpaso y multiplicador sin acumular** (XPBD de pasos pequeños): costo fijo
  por paso y calidad regulable con un solo número. El precio es el sesgo `h²` descrito arriba.
- **Formulación en desplazamientos**, para no perder aceleraciones pequeñas en `f32`.
- **Valores en reposo calculados como los calcula el solver.** La longitud y el volumen en
  reposo de cada restricción son el resultado `f32` de la misma función que evalúa la
  restricción. Un volumen en reposo calculado en `f64` y redondeado difiere en la última cifra
  y deja al cuerpo moviéndose para siempre (unos 1e-6 m/s) y cambiando de hash en cada paso. Los
  volúmenes exactos en `f64` se conservan para las masas y el volumen eliminado.
- **Geometría de decisión en `f64`.** Qué tetraedros se eliminan y las consultas se calculan en
  `f64` a partir del estado `f32`.
- **Derivados recalculados desde cero** tras cada cambio de topología o restauración: el
  resultado no depende de la historia y una restauración deja el modelo igual que la ejecución
  original.
- **Eliminación de elementos sin remallado**: índices estables toda la sesión y un estado que
  cabe en posiciones más un mapa de bits
  ([ADR-008](../../../docs/adr/ADR-008-xpbd-con-eliminacion-de-elementos.md)).
- **Segmento y triángulo cerrados en la incisión**, con un margen de 1e-12 en coordenadas
  baricéntricas: una arista que pasa justo por la diagonal del cuadrilátero no se pierde entre
  los dos triángulos. Un segmento paralelo al plano del triángulo no cuenta como cruce.
- **Huella de la malla en la instantánea.** Dos mallas distintas pueden tener los mismos
  recuentos (un bloque de 4×3×4 celdas y otro de 3×4×4 tienen 100 nodos y 288 tetraedros);
  restaurar el estado de una sobre la otra daría un estado sin sentido. La huella es SHA-256 de
  recuentos, coordenadas y tetraedros; es interna de este crate y no forma parte de ningún
  contrato.
- **`Snapshot` con campos públicos**, para que un modelo alternativo pueda implementar la
  interfaz desde fuera. Por eso una instantánea es entrada no confiable y `restore` la valida
  entera.
- **Divergencia con vuelta atrás**: el paso copia posiciones y velocidades antes de empezar y
  las repone si el resultado no es finito.

## Casos de uso y requisitos que cubre

Según `docs/11-trazabilidad.md`, este crate participa en:

- UC-14 (retraer tejido): agarre, aviso de sobreestiramiento, divergencia informada.
- UC-15 (resecar o incidir tejido): `resect`, `incise`, volumen eliminado, superficie y versión.
- UC-16 (deshacer, reiniciar y comparar): `snapshot` y `restore`.
- UC-17 (pausar, detener y reanudar): `release_all_grabs`; el modelo no avanza si no se llama a
  `step`.
- UC-33 (reproducir y verificar una sesión): `state_hash` y determinismo.

Requisitos: RNF-01 (el modelo solo avanza con paso fijo), RNF-07 (determinismo) y RNF-62 (modelo
de tejido detrás de una interfaz, con un modelo alternativo de prueba). Pruebas de la matriz:
PT-SIM-01 y PT-SIM-02. El crate aporta la parte de simulación de esos casos; el flujo completo
depende del runtime y de los demás componentes que cita la matriz.

## Límites / no implementado

Del modelo:

- **Material isótropo y homogéneo, sin parámetros biomecánicos validados.** El miocardio real es
  anisótropo y no lineal. Los valores por defecto de `Material` son marcadores para mallas de
  prueba con aristas de pocos milímetros.
- **La rigidez aparente depende de la malla y del número de subpasos.** Las *compliances* no se
  normalizan por longitud de arista ni por volumen, y la pasada única añade un sesgo `h²`.
  Cambiar la calidad cambia la respuesta del tejido.
- **El corte tiene la resolución de la malla**: se eliminan tetraedros enteros, los bordes
  quedan escalonados y el volumen retirado avanza a saltos de un elemento.
- **Sin sangre, sin sutura y sin colisión instrumento-tejido detallada.** Tampoco hay contacto
  del tejido consigo mismo ni con otras estructuras: dos partes pueden atravesarse.
- **Sin rasgado**: el sobreestiramiento solo levanta un aviso.
- Sin viscoelasticidad, sin plasticidad, sin presión interna ni contracción activa. El
  amortiguamiento es un factor uniforme sobre la velocidad, no un modelo de disipación del
  tejido.

Del esquema numérico:

- **Estabilidad.** El esquema se mantuvo estable en las combinaciones probadas (valores extremos
  del manifiesto de caso, restricciones rígidas con 4 subpasos; prueba
  `supported_settings_stay_stable_under_gravity`), pero no hay garantía general. Requiere que la
  caída libre de un subpaso, `g h²`, sea mucho menor que el tamaño del elemento. Durante la
  revisión, un bloque de celdas de 5 mm colgado de su cara superior, con un solo subpaso de
  1/30 s (`g h²` = 1.1 cm), terminó con 412 de 1296 tetraedros invertidos sin que el paso
  informara error (medido en este contenedor con un experimento que no está en el repositorio).
- **`Diverged` solo detecta valores no finitos.** Tetraedros invertidos o deformaciones enormes
  pero finitas no se informan como error; `StepStats` da las medidas para que quien llama decida.
- **Restricciones rígidas no se cumplen exactamente.** Con *compliance* cero queda el residuo de
  la pasada única (ver la fila de compresión en «Cifras medidas»).
- **El momento angular se conserva solo de forma aproximada**, con un error de primer orden en
  `h` (ver tabla). El momento lineal deriva únicamente por redondeo.
- **Precisión `f32`.** Lejos del origen se pierde resolución: a 1 m, una unidad en la última
  cifra son 1.2e-7 m, que dividida entre un subpaso de 1 ms es un ruido de velocidad de unos
  1e-4 m/s. La malla debe estar cerca del origen de coordenadas.
- **Determinismo acotado al mismo binario y la misma arquitectura.** No se ha comprobado que los
  hashes coincidan entre arquitecturas ni entre versiones del compilador.

De la incisión y la resección:

- La resección usa solo el centroide: un tetraedro parcialmente dentro de la región se elimina
  entero o no se elimina.
- La incisión usa solo las aristas: una hoja más pequeña que un elemento que atraviesa una cara
  sin tocar ninguna arista no elimina nada.
- El cuadrilátero barrido se aproxima con dos triángulos. Es exacto si es plano y convexo. Si
  las dos posiciones de la hoja se cruzan (giro alrededor de un punto de la propia hoja), los
  triángulos cubren más superficie que la realmente barrida; si la hoja se tuerce fuera del
  plano, se desvían de la superficie reglada real. El error disminuye con el movimiento entre
  muestras, así que quien llama debe muestrear la hoja con suficiente frecuencia.
- Los elementos eliminados no se pueden recuperar salvo restaurando una instantánea.
- Tras una eliminación pueden quedar fragmentos sueltos, que siguen simulándose, y nodos
  huérfanos, que quedan inmóviles en su última posición.

De la interfaz y la ingeniería:

- Las consultas son por fuerza bruta, de costo proporcional al número de tetraedros, nodos o
  triángulos. No hay estructura de aceleración espacial.
- `distance_to_surface` no tiene signo: no distingue dentro de fuera.
- `Snapshot` solo puede llevar el estado descrito arriba. Un modelo con estado interno adicional
  (por ejemplo, un material con historia) no cabe en ese tipo.
- La instantánea no incluye la configuración: quien restaura debe reponer material, calidad y
  gravedad por su cuenta.
- `TetMesh::new` no detecta intersecciones entre tetraedros que no comparten cara ni exige que
  la malla sea conexa.
- Un solo hilo, sin SIMD explícito ni GPU.
- El modelo no lee paquetes de caso: recibe la malla y el material ya cargados. La conversión
  desde `sim_region` del manifiesto corresponde a quien lo construye.
- El material no tiene campo de amortiguamiento en el contrato del manifiesto de caso
  (`contracts/jsonschema/case-manifest.schema.json`); quien construye el modelo debe elegirlo.
