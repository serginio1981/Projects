# starkpel-lightfield

> Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

## Propósito

Este crate calcula la **geometría de cámaras multivista** y la **disposición en mosaico**
(*quilt*) que necesita quien dibuje la escena para una pantalla de campo de luz de paralaje
horizontal: un controlador de pantalla o el simulador web. Es matemática pura y neutral respecto
del fabricante: **no dibuja nada**, no usa GPU y no contiene ningún dato de calibración.

Depende solo de `glam`, `serde` y `thiserror` (las pruebas usan además `serde_json`, `jsonschema`,
`rand` y `rand_chacha`). No usa hilos ni código `unsafe`, y con un mismo binario los mismos
parámetros dan siempre las mismas salidas (entre plataformas pueden diferir en el último bit; ver
«Límites / no implementado»).

La forma JSON de la descripción del conjunto de vistas es el contrato `view-set-description`
(`contracts/jsonschema/view-set-description.schema.json` y sección 9 de
`contracts/specs/ws-protocol.md`). En el diseño, este crate aparece en el caso de uso UC-11
(`docs/casos-de-uso/B-sesion-de-ensayo.md`), en la prueba planificada PT-LF-01
(`docs/11-trazabilidad.md`) y bajo el supuesto HW-01 (`docs/12-supuestos-y-limites.md`).

```mermaid
flowchart LR
    P[ViewRigParams] -->|ViewRig::new valida| R[ViewRig]
    R -->|views / view| C["ViewCamera por vista:<br/>índice, desplazamiento,<br/>matriz de vista y de proyección"]
    R -->|view_for_observer_angle| O[índice de vista del observador]
    Q[QuiltParams] -->|QuiltLayout::new valida| L[QuiltLayout]
    L -->|view_rect| T[rectángulo en píxeles de cada vista]
    R -->|describe| D[ViewSetDescription]
    L -->|with_quilt| D
    D -->|serde| J[JSON para otros componentes]
```

## Qué contiene

| Elemento | Función |
|---|---|
| `ViewRigParams`, `RigPose` | Parámetros del conjunto de cámaras: número de vistas, apertura horizontal del cono de vistas, distancia al plano focal, campo de visión vertical, relación de aspecto, planos cercano y lejano y pose central. `RigPose::look_at` construye la pose a partir de una posición y un punto al que mirar. |
| `ViewSpacing`, `ViewPlacement` | Cómo se reparten las vistas dentro del cono (ver «Distribución de las vistas»). |
| `ViewRig` | Conjunto validado. `views(clip)` y `view(i, clip)` devuelven una `ViewCamera` por vista; `focal_plane_center()` y `focal_plane_half_size_m()` describen la ventana del plano focal; `view_for_observer_angle(ángulo)` y `observer_zone_edges_rad()` sirven al simulador. |
| `ClipDepthRange` | Convención de profundidad del espacio de recorte: `NegativeOneToOne` (profundidad normalizada en [-1, 1]) o `ZeroToOne` (en [0, 1]). |
| `QuiltParams`, `QuiltLayout`, `QuiltOrder`, `PixelOrigin`, `TileRect` | Mosaico: columnas, filas, tamaño en píxeles, rectángulo de cada vista y orden de llenado. |
| `ViewSetDescription`, `QuiltDescription` | Descripción serializable del conjunto de vistas para enviarla a otros componentes. `ViewSetDescription::validate()` comprueba una descripción contra el contrato; deserializarla la valida. |
| `RigError`, `QuiltError`, `DescriptionError` | Errores tipados de validación. |
| `MAX_VIEW_COUNT`, `MAX_COORDINATE_M` | Cotas de entrada: 1024 vistas y ±1 000 000 m por coordenada (las del contrato). |

## Convenciones

- **Unidades**: metros, radianes y píxeles enteros.
- **Ejes**: sistema diestro. En el espacio del conjunto de cámaras y en el espacio de ojo de cada
  vista, `+X` es la derecha, `+Y` es arriba y la cámara mira hacia `-Z`.
- **Pose central**: `position` es el centro del conjunto de cámaras en el mundo; `orientation` es
  el cuaternión que rota del espacio del conjunto al mundo. No hace falta que esté normalizado
  (se normaliza al validar), pero no puede ser nulo. El centro del plano focal queda en
  `position + orientation * (0, 0, -focal_distance_m)`. Cada coordenada de la posición y del
  centro del plano focal debe estar en ±`MAX_COORDINATE_M` (1 000 000 m), la cota del tipo `vec3`
  del contrato.
- **Matrices**: `glam::Mat4`, almacenamiento por columnas y vectores columna. Un punto del mundo
  `p` pasa al espacio de recorte como `clip = projection * view * (p, 1)`. Serializadas, son 16
  números en orden de columnas: el elemento de la fila `r` y la columna `c` ocupa la posición
  `4c + r`.
- **Espacio de recorte**: `w_clip` es la profundidad del punto delante del ojo (positiva). En
  coordenadas normalizadas (`clip.xyz / clip.w`), `x` crece hacia la derecha e `y` hacia arriba,
  ambas en [-1, 1] dentro de la imagen. La profundidad normalizada crece con la distancia: el
  plano cercano va a -1 (`NegativeOneToOne`) o a 0 (`ZeroToOne`) y el plano lejano a +1 o a 1.
  Quien dibuje con una API cuyo eje vertical de recorte apunte hacia abajo debe invertir `y` por
  su cuenta.
- **Índice de vista**: la vista 0 es el ojo con el desplazamiento más negativo a lo largo del eje
  derecho del conjunto (el de más a la izquierda al mirar hacia el plano focal); el índice crece
  hacia la derecha.
- **Ángulo del observador**: se mide en el centro del plano focal, respecto del eje que une ese
  centro con el centro del conjunto de cámaras, y es positivo hacia el eje derecho del conjunto.
  Un observador situado donde está el ojo de la vista `i` tiene el ángulo
  `atan(desplazamiento_i / distancia_focal)`.
- **Mosaico**: las vistas llenan las celdas por filas, de izquierda a derecha. `QuiltOrder` indica
  si la vista 0 ocupa la celda inferior izquierda (`BottomLeft`, las filas suben) o la superior
  izquierda (`TopLeft`, las filas bajan). `PixelOrigin` indica dónde está el píxel (0, 0) de los
  rectángulos que se piden: arriba a la izquierda (`y` hacia abajo) o abajo a la izquierda (`y`
  hacia arriba). Son dos decisiones independientes.

Este crate **no afirma** qué orden de mosaico, qué reparto de vistas ni qué convención de recorte
usa ningún fabricante ni ningún equipo: todas esas opciones son explícitas y las fija quien
integra.

## Derivación del modelo de cámaras

El modelo es el de **eje desplazado** (*off-axis*): todas las cámaras tienen la misma orientación,
cada una se traslada a lo largo del eje derecho y su frusto se vuelve asimétrico para seguir
encuadrando la misma ventana del plano focal. No hay convergencia por rotación.

### Geometría

Se trabaja en el espacio del conjunto: origen en el centro del conjunto, `+X` derecha, `+Y`
arriba, mirando hacia `-Z`. Con `d` la distancia focal, `φ` el campo de visión vertical y `a` la
relación de aspecto:

```
plano focal:           z = -d
ventana del plano:     |x| <= w,  |y| <= h,   h = d·tan(φ/2),   w = a·h
ojo de la vista i:     E_i = (s_i, 0, 0)      (s_i: desplazamiento lateral con signo)
```

La condición de diseño es que la imagen de cada vista sea exactamente **la ventana vista desde su
ojo**: la imagen de un punto es el lugar donde el rayo ojo → punto corta el plano focal, expresado
en coordenadas de ventana.

Sea `P = (x, y, z)` un punto con profundidad `D = -z > 0`. El rayo `E_i + t·(P - E_i)` llega al
plano focal cuando `t = d / D`, en el punto

```
x_f = s + (x - s)·d/D        y_f = y·d/D
```

y sus coordenadas normalizadas de ventana son `x_n = x_f / w`, `y_n = y_f / h`.

### Matriz de vista

Sea `R = [r u b]` la matriz cuyas columnas son los ejes derecho, arriba y atrás del conjunto en el
mundo, y `C` su centro. El ojo de la vista `i` está en `C + s_i·r`, y todas las vistas comparten
`R`, así que

```
p_ojo = Rᵀ·(p - C - s_i·r) = Rᵀ·(p - C) - (s_i, 0, 0)

V_i = T(-s_i, 0, 0) · V_0        V_0 = [ Rᵀ | -Rᵀ·C ]
```

Solo cambia la componente `x` de la traslación. En espacio de ojo, `x_e = x - s`, `y_e = y`,
`z_e = z = -D`.

### Matriz de proyección

Para que la división de perspectiva produzca `x_n` e `y_n`, se toma `w_clip = D = -z_e` y se
multiplica por `D`:

```
x_clip = x_n·D = ( s·D + (x - s)·d ) / w = (d/w)·x_e - (s/w)·z_e
y_clip = y_n·D = (d/h)·y_e
w_clip = -z_e
```

con `d/h = 1/tan(φ/2)` y `d/w = 1/(a·tan(φ/2))`. La profundidad se completa con una fila
`z_clip = A·z_e + B`, de modo que la profundidad normalizada es `z_n = -A + B/D`. Imponiendo los
valores de los planos cercano (`D = n`) y lejano (`D = f`):

```
[-1, 1]:   -A + B/n = -1,  -A + B/f = 1   =>   A = -(f + n)/(f - n),   B = -2·f·n/(f - n)
[ 0, 1]:   -A + B/n =  0,  -A + B/f = 1   =>   A = -f/(f - n),         B = -f·n/(f - n)
```

La matriz resultante (filas, vectores columna) es

```
        | d/w    0    -s/w    0 |
P_i  =  |  0    d/h     0     0 |
        |  0     0      A     B |
        |  0     0     -1     0 |
```

Es la perspectiva simétrica convencional compuesta con la cizalla `x' = x_e - (s/d)·z_e`, que
lleva la ventana del plano focal de vuelta al frente del ojo desplazado. Con `s = 0` el término de
cizalla se anula y queda la perspectiva simétrica.

### Consecuencias

- **Plano focal fijo**: si `D = d`, entonces `x_f = x` e `y_f = y`, sin `s`: un punto del plano
  focal tiene las mismas coordenadas normalizadas en todas las vistas, y las esquinas de la
  ventana `(±w, ±h, -d)` caen en `(±1, ±1)` en todas ellas.
- **Paralaje**: `x_n = x·d/(w·D) + (s/w)·(1 - d/D)`. Entre dos vistas con desplazamientos
  `s_a < s_b`, la imagen de un punto se desplaza `(s_b - s_a)·(1 - d/D)/w`: positivo detrás del
  plano focal (`D > d`), negativo delante (`D < d`) y nulo sobre él. Como `s` crece con el índice,
  la posición de la imagen es monótona con el índice, creciente detrás y decreciente delante.
- **Solo paralaje horizontal**: `y_n` no depende de `s`.
- **Profundidad común**: `z_n` y `w_clip` dependen solo de `D`. Todos los ojos están en el plano
  `z = 0` del conjunto, así que los planos cercano y lejano son los mismos planos del mundo para
  todas las vistas.

Si en lugar de desplazar el eje se rotaran las cámaras hacia el centro del plano focal, los planos
de imagen dejarían de ser paralelos al plano focal: solo el centro quedaría fijo y el resto de la
ventana se proyectaría como un trapecio distinto en cada vista. Por eso no se usa. Las pruebas
comparan las matrices con la intersección rayo-plano descrita arriba y comprueban que la parte de
rotación de la matriz de vista es idéntica bit a bit en todas las vistas.

## Distribución de las vistas en el cono

La apertura `Θ` (`view_cone_rad`) es el ángulo horizontal total, medido en el centro del plano
focal, dentro del cual se reparten los ojos. La posición normalizada `u_i` de la vista `i` de `n`
la fija `ViewPlacement`, y `ViewSpacing` la convierte en desplazamiento:

```
EdgeAligned  (por defecto):  u_i = (2i - (n - 1)) / (n - 1)     (u_0 = 0 si n = 1)
ZoneCentered:                u_i = (2i - (n - 1)) / n

EqualAngle   (por defecto):  s_i = d·tan(u_i·Θ/2)       ángulos iguales entre vistas consecutivas
EqualOffset:                 s_i = u_i·d·tan(Θ/2)       desplazamientos iguales
```

Con `EdgeAligned` la primera y la última vista están exactamente en los bordes del cono; con
`ZoneCentered` el cono se divide en `n` zonas iguales y cada vista está en el centro de la suya
(las extremas quedan medio paso dentro del borde). Una sola vista queda siempre en el centro, con
frusto simétrico. Los valores por defecto son los de `Default` en Rust; son una elección de este
crate, no la convención de ningún equipo. En JSON no hay valores por defecto: el contrato exige
escribir `spacing` y `placement`.

## Observador → vista

`view_for_observer_angle(θ)` devuelve la vista cuyo ojo está más cerca del observador, medido en
la magnitud que `ViewSpacing` reparte por igual (el ángulo o su tangente). Devuelve `None` si `θ`
no es un número o cae fuera del cono cerrado `[-Θ/2, +Θ/2]`. Un empate exacto entre dos vistas se
resuelve hacia el índice mayor. `observer_zone_edges_rad()` da los `n + 1` ángulos que delimitan
las zonas; con `EdgeAligned` las dos zonas extremas miden la mitad que las demás.

La vista se decide comparando de forma exacta con las fronteras de la zona, no solo redondeando:
un ángulo estrictamente interior a una zona recibe siempre la vista de esa zona, aunque esté a un
solo valor `f32` de la frontera (por ejemplo, `-1e-30` rad con un número par de vistas queda a la
izquierda del eje).

Es una utilidad geométrica para el simulador. No modela la repetición del cono fuera de la
apertura ni la mezcla entre vistas vecinas.

## Mosaico

`QuiltLayout` divide una imagen de `width_px × height_px` en `columns × rows` celdas idénticas.
El ancho debe ser múltiplo exacto de las columnas y el alto de las filas: así las celdas cubren
la imagen sin huecos ni solapes y todas las vistas tienen la misma resolución. Las vistas ocupan
las primeras `view_count` celdas en el orden de llenado; si sobran celdas, son las últimas de la
última fila y quedan sin usar. Toda la aritmética es entera.

## Descripción serializable

`ViewRig::describe(clip)` produce una `ViewSetDescription` y `with_quilt(&layout, origen)` le
añade el mosaico. Con `serde_json` tiene esta forma (salida real, abreviada, de
`cargo run -p starkpel-lightfield --example view_set_json`):

```json
{
  "format_version": 1,
  "clip_depth": "zero_to_one",
  "params": {
    "view_count": 2, "view_cone_rad": 0.5, "focal_distance_m": 1.0, "vertical_fov_rad": 0.5,
    "aspect_ratio": 1.5, "near_m": 0.5, "far_m": 2.0,
    "center_pose": { "position": [0.0, 0.0, 1.0], "orientation": [0.0, 0.0, 0.0, 1.0] },
    "spacing": "equal_angle", "placement": "edge_aligned"
  },
  "focal_plane_center": [0.0, 0.0, 0.0],
  "focal_plane_half_size_m": [0.3830129, 0.25534192],
  "observer_zone_edges_rad": [-0.25, 0.0, 0.25],
  "views": [
    {
      "index": 0, "offset_m": -0.25534192, "angle_rad": -0.25,
      "view": [1.0, 0.0, 0.0, 0.0,  0.0, 1.0, 0.0, 0.0,  0.0, 0.0, 1.0, 0.0,  0.25534192, 0.0, -1.0, 1.0],
      "projection": [2.6108782, 0.0, 0.0, 0.0,  0.0, 3.9163175, 0.0, 0.0,  0.6666667, 0.0, -1.3333334, -1.0,  0.0, 0.0, -0.6666667, 0.0]
    }
  ],
  "quilt": {
    "params": { "columns": 2, "rows": 1, "width_px": 1200, "height_px": 400, "view_count": 2, "order": "bottom_left" },
    "pixel_origin": "top_left",
    "tile_width_px": 600, "tile_height_px": 400,
    "view_rects": [ { "x": 0, "y": 0, "width": 600, "height": 400 }, { "x": 600, "y": 0, "width": 600, "height": 400 } ]
  }
}
```

(En la salida completa `views` tiene una entrada por vista; aquí se muestra solo la primera.)
Los vectores son `[x, y, z]`, el cuaternión `[x, y, z, w]` y `quilt` se escribe siempre: vale
`null` si no se añadió un mosaico. Los enumerados se escriben en `snake_case`.

### Conformidad con el contrato

- **Lo que el crate produce es válido.** Lo que devuelven `describe` y `with_quilt` valida contra
  el esquema: `ViewRig::new` rechaza los conjuntos que el contrato no puede describir (posición o
  centro del plano focal fuera de ±1 000 000 m) y los que degeneran en `f32`. La prueba
  `contract` lo comprueba con el validador `jsonschema` sobre 1106 documentos (una rejilla de
  configuraciones con y sin mosaico, casos en los extremos de lo que acepta `ViewRig::new` y 300
  conjuntos aleatorios con semilla fija) y reconstruye a partir de sus parámetros los tres
  ejemplos válidos de `contracts/examples/valid/view-set-description/`, con una tolerancia de
  cuatro épsilon de `f32` en los números no enteros.
- **Deserializar es estricto y valida.** `serde` rechaza miembros desconocidos o ausentes en
  todos los objetos (`quilt` puede ser `null`, pero no faltar; `spacing` y `placement` son
  obligatorios) y, antes de devolver la descripción, se ejecuta `validate()`.
- **`ViewSetDescription::validate()`** comprueba los rangos del esquema y las restricciones que
  el esquema no puede expresar (sección 9 de `contracts/specs/ws-protocol.md`): versión de
  formato; parámetros aceptados por `ViewRig::new` (incluye `near < far` y
  `near ≤ distancia focal ≤ far`); ventana del plano focal finita, no vacía y dentro de la cota;
  `view_count + 1` bordes de zona no decrecientes de `-Θ/2` a `+Θ/2`; `view_count` vistas con
  `index` igual a su posición, desplazamiento y matrices finitos y ángulo en `[-π/2, π/2]`; y, si
  hay mosaico, parámetros aceptados por `QuiltLayout::new`, mismo número de vistas, tamaño de
  celda y rectángulos iguales a los de esa disposición. Los campos son públicos: una descripción
  montada o editada a mano debe pasar por `validate()` antes de usarla o enviarla.
- `validate()` comprueba que el documento está bien formado, **no** que las matrices sean las que
  corresponden a `params`. Quien necesite esa garantía reconstruye la geometría con
  `ViewRig::new(params)` y `QuiltLayout::new(params)`.
- `ViewRigParams` y `QuiltParams` sueltos siguen siendo datos planos: se validan en
  `ViewRig::new` y `QuiltLayout::new`.

Diferencias conocidas respecto del esquema (cada una fijada por una prueba de `contract` o de
`description`):

- **El crate rechaza más.** Las restricciones de la sección 9 de la especificación y el
  cuaternión nulo, que el esquema admite. Un entero escrito como número con decimales (`1.0`),
  que es un entero para JSON Schema y un error de tipo para este crate. Un miembro repetido en
  un mismo objeto.
- **Decimales a menos de medio paso `f32` de una cota, en los dos sentidos.** El modelo guarda
  `f32`, así que cada decimal se redondea al `f32` más cercano y se juzga ese valor. El cono
  `3.14159265`, que el esquema admite por ser menor que su cota `3.1415927`, se rechaza porque
  se convierte en el valor `f32` de π. A la inversa, una coordenada `1000000.01`, que el esquema
  rechaza, se acepta como `1000000` (el paso `f32` ahí es 0,0625), y al volver a serializarla
  queda dentro de la cota. El crate nunca escribe decimales así: escribe la forma decimal más
  corta de cada `f32`. Quien necesite el veredicto exacto del esquema sobre un texto recibido
  debe validarlo además con un validador de JSON Schema.

## Precisión numérica

Los parámetros y las salidas son `f32` (el tipo de `glam::Mat4`). Todos los cálculos intermedios
se hacen en `f64` y cada valor se redondea una sola vez a `f32`, de modo que cada elemento de las
matrices tiene un error relativo de como mucho `2^-24` (más el ruido de `f64`, del orden de
`1e-16`). Propagado a primer orden, el error en
coordenadas de ojo de un punto `p` está acotado por `2^-24·(|p| + |C| + |s|)`: la precisión se
degrada si la escena o el conjunto de cámaras están lejos del origen del mundo. Las tolerancias de
las pruebas geométricas salen de esa cota, evaluada para cada punto, con un factor de seguridad 4
para los términos de segundo orden (la derivación está en `tests/common/mod.rs`).

En coordenadas normalizadas ese error se divide por el semitamaño de la ventana del plano focal
(`w`, `h`), y la cizalla `s/w` se resta de un término de su mismo tamaño. Por eso la invariancia
del plano focal pierde precisión cuando la ventana es mucho más pequeña que los desplazamientos
de los ojos (campo de visión muy estrecho con un cono ancho). Medido en este contenedor con
`cargo test -p starkpel-lightfield --test rig_geometry a_narrow -- --nocapture`: con un campo de
visión vertical de `1e-4` rad, cono de 0,6 rad, 5 vistas y distancia focal de 1 m (ventana de
0,1 mm de alto, ojos hasta 0,31 m fuera del eje), el mayor error en el plano focal fue `1,333e-4`
de la semiventana, con una cota de primer orden de `1,565e-3`.

`ViewRig::new` rechaza con `RigError::NotRepresentable` los parámetros que, siendo válidos uno a
uno, producen algún valor que desborda o se anula al guardarlo en `f32`. También rechaza los
conos tan estrechos que dos ojos vecinos quedarían con el mismo desplazamiento `f32`
(`"view offset"`) y los conos subnormales cuya mitad no es exacta (`"view cone half angle"`): en
ambos casos la descripción no cumpliría sus propias invariantes.

## Compilar y probar

Desde la carpeta `edge/` del repositorio:

```
cargo test -p starkpel-lightfield
cargo clippy -p starkpel-lightfield --all-targets -- -D warnings
cargo build -p starkpel-lightfield --release
cargo run -p starkpel-lightfield --example view_set_json
```

Entorno de las medidas de este documento: contenedor de construcción Linux x86_64, `nproc` = 4,
CPU «Intel(R) Xeon(R) Processor» (según `/proc/cpuinfo`), rustc 1.97.0. Las cifras son
resultados de pruebas deterministas (semillas fijas), no medidas de rendimiento.

Medido en este contenedor con `cargo test -p starkpel-lightfield`: 59 pruebas superadas (58 de
integración y 1 de documentación), ninguna fallida ni omitida; `cargo clippy` termina sin
advertencias.

| Archivo | Pruebas |
|---|---|
| `tests/contract.rs` | 9 |
| `tests/description.rs` | 8 |
| `tests/observer.rs` | 7 |
| `tests/property.rs` | 1 |
| `tests/quilt_layout.rs` | 6 |
| `tests/rig_geometry.rs` | 13 |
| `tests/validation.rs` | 14 |
| Ejemplo de documentación de `src/lib.rs` | 1 |

La prueba de propiedad imprime su resumen con
`cargo test -p starkpel-lightfield --test property -- --nocapture`. Medido en ese mismo entorno:
500 casos (49 de una sola vista), 128628 pares de vistas adyacentes; el mayor cociente entre el
error observado en el plano focal y su tolerancia fue 0,121 y el menor cociente entre un paso de
paralaje y su tolerancia fue 124,5.

La prueba de contrato imprime cuántos documentos valida con
`cargo test -p starkpel-lightfield --test contract -- --nocapture`: 1106 en ese mismo entorno.
Lee los esquemas y los ejemplos de `contracts/` por ruta relativa al crate
(`../../../contracts`), sin red; fuera del repositorio completo no puede ejecutarse.

La biblioteca también compila para `wasm32-unknown-unknown`
(`cargo build -p starkpel-lightfield --target wasm32-unknown-unknown`, comprobado en el mismo
entorno); no se han ejecutado las pruebas en ese destino ni se entregan enlaces para JavaScript.

### Qué comprueba cada prueba

Los valores esperados se construyen sin usar las matrices del crate: en `f64` a partir de los
parámetros (intersección rayo-plano, `tests/common/mod.rs`) o con los constructores
convencionales de `glam`.

| Propiedad | Prueba |
|---|---|
| Los puntos del plano focal proyectan a las mismas coordenadas normalizadas en todas las vistas | `rig_geometry::focal_plane_points_project_identically_in_every_view` |
| El paralaje delante y detrás del plano focal tiene sentidos opuestos y es monótono con el índice, con la magnitud esperada | `rig_geometry::parallax_is_opposite_in_front_and_behind_and_monotonic_with_index` |
| Cada vista es la imagen estenopeica sobre la ventana del plano focal | `rig_geometry::every_view_is_a_pinhole_image_on_the_focal_plane_window` |
| `projection * view` coincide con el frusto asimétrico de libro (`l`, `r`, `b`, `t`, `n`, `f`) de la ventana del plano focal vista desde cada ojo | `rig_geometry::every_view_matches_the_projection_of_the_focal_window_seen_from_its_eye` |
| Un caso con números redondos calculado a mano: posiciones, profundidades y elementos de las matrices | `rig_geometry::points_worked_out_by_hand` |
| Con número impar de vistas, la central coincide con `Mat4::perspective_rh_gl` / `Mat4::perspective_rh` y `Mat4::look_at_rh` de `glam` | `rig_geometry::central_view_of_an_odd_count_is_a_conventional_symmetric_camera` |
| Los planos cercano y lejano van a los extremos del rango de profundidad en ambas convenciones | `rig_geometry::near_and_far_planes_map_to_the_bounds_of_the_depth_range` |
| Las esquinas del frusto en el plano focal coinciden entre vistas | `rig_geometry::frustum_corners_on_the_focal_plane_coincide_between_views` |
| Las vistas se trasladan y no se rotan; los desplazamientos siguen el reparto documentado; ejes y signos | `rig_geometry::views_are_translated_not_rotated`, `offsets_follow_the_documented_distribution`, `view_matrix_is_the_inverse_of_the_eye_pose`, `axes_follow_the_documented_conventions` |
| Con una ventana mucho menor que los desplazamientos, el error sigue dentro de la cota de redondeo | `rig_geometry::a_narrow_field_of_view_stays_within_the_rounding_bound` |
| Las celdas cubren el mosaico sin huecos ni solapes en ambos órdenes y con ambos orígenes de píxel, también con celdas sobrantes | `quilt_layout::cells_tile_the_quilt_without_gaps_or_overlaps` y el resto de `quilt_layout` |
| Una sola vista funciona; se rechazan cero vistas, ángulos fuera de rango, `near >= far`, valores no finitos, coordenadas fuera de la cota, conos indistinguibles y salidas no representables | `validation` |
| Parámetros aleatorios con semilla fija: salidas finitas, plano focal fijo, paralaje y descripción válida | `property::random_rigs_are_finite_and_keep_the_focal_plane_and_parallax_invariants` |
| La correspondencia ángulo → vista es coherente con los desplazamientos de las cámaras; los empates van al índice mayor y un ángulo interior a una zona recibe la vista de esa zona | `observer` |
| Contenido, forma JSON, ida y vuelta, `validate()` ante descripciones editadas, miembros obligatorios, desconocidos y repetidos | `description` |
| Lo que el crate produce valida contra el esquema; reproduce los ejemplos válidos y rechaza los inválidos del contrato; rechaza lo que el esquema rechaza (salvo la franja de redondeo `f32` documentada) y las restricciones de la sección 9 de `ws-protocol.md` | `contract` |

## Decisiones y supuestos

- **Supuesto (por validar con un equipo real)**: el plano focal coincide con el plano de la
  pantalla, y la apertura del cono de vistas se mide en su centro.
- **Supuesto**: al observador le corresponde la vista del ojo más cercano. Es un modelo
  geométrico sencillo para el simulador, no el comportamiento óptico medido de ninguna pantalla.
- Los planos cercano y lejano se miden a lo largo del eje de visión desde el plano que contiene a
  todos los ojos, y son comunes a todas las vistas.
- El plano focal debe estar dentro de `[near_m, far_m]`, extremos incluidos (como en la sección
  9 de `contracts/specs/ws-protocol.md`); si no, ningún punto visible tendría paralaje nulo y se
  rechaza como error de configuración.
- Los ángulos (`view_cone_rad`, `vertical_fov_rad`) deben estar en el intervalo abierto `(0, π)`.
- El número de vistas se limita a `MAX_VIEW_COUNT` = 1024. Es una guarda de implementación para
  parámetros que pueden llegar de un archivo o de la red, no una propiedad de ninguna pantalla.
- Las coordenadas de la posición y del centro del plano focal se limitan a ±`MAX_COORDINATE_M`
  porque el contrato no puede describir valores mayores.
- El tamaño del mosaico debe ser múltiplo exacto de la rejilla (no se reparten píxeles sobrantes).
- Las salidas no contienen ceros negativos, para que la serialización sea estable.
- `ViewRigParams` y `QuiltParams` son datos planos; se validan en `ViewRig::new` y
  `QuiltLayout::new`. Una `ViewSetDescription` se valida al deserializarla y con `validate()`.
- Ante una diferencia entre este crate y el contrato manda el contrato: la deserialización es
  estricta aunque eso rechace documentos que versiones anteriores del crate aceptaban (miembros
  desconocidos, `spacing` o `placement` ausentes).

## Límites / no implementado

- **Sin calibración ni óptica de ninguna pantalla**: no hay paso ni inclinación de lentes, ni
  barrera de paralaje, ni mapa de subpíxeles. El **entrelazado de subpíxeles** que convierte el
  mosaico en la imagen nativa de un panel es propio de cada fabricante y no está implementado.
- **Sin render**: el crate no dibuja, no compone el mosaico y no contiene código de GPU ni
  sombreadores. Solo entrega matrices y rectángulos.
- **Sin seguimiento del observador**: `view_for_observer_angle` es una función geométrica; no hay
  entrada de sensores ni ajuste dinámico de las vistas.
- **Solo paralaje horizontal**: los ojos se reparten a lo largo de un eje. No hay paralaje
  vertical.
- No se modela la repetición del cono de vistas fuera de la apertura, la mezcla entre vistas
  vecinas ni el rango de profundidad útil de una pantalla.
- No hay proyección ortográfica, profundidad invertida, plano lejano infinito ni distorsión de
  lente.
- No hay adaptador para ninguna pantalla real ni se ha probado con ninguna: no hay hardware ni SDK
  de fabricantes en este entorno. El orden del mosaico, el reparto de vistas y la convención de
  recorte que espere un equipo concreto debe configurarlos su adaptador; aquí no están
  verificados para ningún equipo.
- **Validación de una descripción recibida**: `validate()` no recalcula las matrices, los
  desplazamientos ni los bordes de zona a partir de `params`, así que no detecta una descripción
  bien formada cuyos números no correspondan a sus parámetros. Tampoco comprueba que la relación
  de aspecto de las celdas del mosaico coincida con `aspect_ratio`.
- **Diferencias con el esquema**: el veredicto del crate sobre un documento recibido no es
  idéntico al del esquema (ver «Conformidad con el contrato»): rechaza algunos documentos que el
  esquema admite y, en una franja de medio paso `f32` alrededor de cada cota numérica, puede
  aceptar un decimal que el esquema rechaza. La conformidad se ha comprobado con el validador
  `jsonschema` de Rust; no se ha contrastado con validadores de otros lenguajes.
- Las pruebas se ejecutan en `x86_64-unknown-linux-gnu`. Los valores exactos de las matrices
  dependen de las funciones trigonométricas de la plataforma (`tan`, `atan`); las pruebas usan
  tolerancias derivadas del redondeo, no igualdad bit a bit entre plataformas. La reconstrucción
  de los ejemplos del contrato solo está comprobada en este destino.
