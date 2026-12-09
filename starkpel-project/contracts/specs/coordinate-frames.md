# Marcos de coordenadas, unidades y orden de articulaciones (v1)

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Convenciones geométricas y de tiempo que comparten todos los contratos. Un componente que
produce o consume posiciones, rotaciones o tiempos debe seguir este documento.

Vectores asociados: `vectors/hand-poses.json`.

## 1. Unidades

| Magnitud | Unidad | Dónde |
|---|---|---|
| Posición, distancia | metro (m) | Todas las posiciones en JSON y en blobs. |
| Valor de una medida de longitud | milímetro (mm) | `measurement.value` con `unit` = `mm`; campos `*_mm`. |
| Volumen | milímetro cúbico (mm³) | `removed_volume_mm3`, `measurement.value` con `unit` = `mm3`. 1 m³ = 10⁹ mm³. |
| Ángulo | radián | `view-set-description`. Los parámetros del modelo de mano de los vectores están en grados y así se rotulan (`*_deg`). |
| Tiempo monótono | nanosegundo (entero) | `t_ns`, `t_capture_ns`. |
| Duración de latencia | microsegundo (entero) | `*_us`. |
| Duraciones de configuración | milisegundo o segundo, según el sufijo | `*_ms`, `*_s`. |
| Fecha y hora de pared | RFC 3339 en UTC con sufijo `Z` | `*_at`, `ts`, `not_before`, `not_after`. |

Los números JSON de posición se interpretan como IEEE-754 binary64 al analizar y se convierten a
binary32 (redondeo al más cercano) donde el consumidor trabaja en `f32`. Todos son finitos: JSON
no admite NaN ni infinito, y los blobs con valores no finitos se rechazan.

Fechas y horas de pared (`common.rfc3339_utc`):

- Se comparan como **instantes**, nunca como texto: `2026-01-15T14:30:00Z` y
  `2026-01-15T14:30:00.000Z` son el mismo instante, y el orden lexicográfico de las cadenas no
  es el orden temporal cuando solo una lleva fracción.
- Una fecha que cumple el patrón pero **no existe en el calendario** (30 de febrero, 31 de abril,
  29 de febrero de un año no bisiesto) es inválida: el mensaje o documento que la contiene se
  trata como si no validara contra su esquema. El patrón no puede expresarlo; el receptor debe
  comprobarlo al convertir, y no puede apoyarse en un analizador que la normalice en silencio
  (`Date.parse` de JavaScript convierte el 30 de febrero en el 2 de marzo).
- El patrón admite de 0 a 9 dígitos fraccionarios. Los emisores escriben **como máximo 6**
  (recomendado: ninguno o 3). Un receptor puede truncar a microsegundos los dígitos que excedan;
  por eso ningún límite de validez debe depender de una precisión mayor.
- No hay segundos intercalares (`:60`) ni desplazamientos distintos de `Z`.

## 2. Marco de la mesa

- Diestro (regla de la mano derecha): `x̂ × ŷ = ẑ`.
- Origen: centro de la superficie de la mesa.
- **+Y** hacia arriba (perpendicular a la superficie).
- **+Z** hacia el operador principal.
- **+X**, por tanto, hacia la derecha del operador principal cuando mira la mesa.
- Unidad: metro.

En este marco se expresan las manos (`hand-frame`, `scene_state.hands`), los gestos y las
cámaras del conjunto de vistas.

## 3. Marco del caso y transformación del modelo

- El **marco del caso** es el de los datos del paquete (`specs/case-bundle.md`): diestro, metros.
  En él están las superficies, la malla, las marcas, el plano de corte, las medidas, las
  anotaciones y las posiciones de partículas de las tramas binarias.
- `model_transform` lleva del marco del caso al de la mesa:

  `p_mesa = translation + rotate(rotation, scale × p_caso)`

  con `translation` en metros (marco de la mesa), `rotation` un cuaternión y `scale` un factor
  uniforme (> 0; 1 = tamaño real).
- Transformación por defecto (si la plantilla no define `default_view`): `translation` =
  `[0, 0.15, 0]`, rotación identidad, `scale` = 1.
- Inversa: `p_caso = rotate(conj(rotation), p_mesa − translation) / scale`.
- Las direcciones (normales) se transforman solo con la rotación.

## 4. Cuaterniones

- Orden de componentes: **`[x, y, z, w]`** (escalar al final).
- Rotación activa de un vector `v`: `v' = q · v · conj(q)`, en un marco diestro. Un giro positivo
  alrededor de un eje sigue la regla de la mano derecha.
- Identidad: `[0, 0, 0, 1]`. `q` y `−q` representan la misma rotación.
- Deben tener norma 1 con tolerancia 10⁻³. El receptor **renormaliza** antes de usar y rechaza
  cuaterniones de norma menor que 0,5.
- Excepción: `view-set-description.params.center_pose.orientation` puede no estar normalizado
  (nunca es el cuaternión nulo); el consumidor lo normaliza.

## 5. Planos

Un plano es un punto y una normal unitaria (tolerancia 10⁻³). Para el plano de corte
(`clip_plane`, marco del caso) se **oculta** el semiespacio `dot(p − point, normal) < 0`.

## 6. Tiempo

- `t_ns` y `t_capture_ns`: nanosegundos de reloj monótono desde el arranque del runtime de borde
  (salvo en los mensajes de cliente del protocolo WebSocket, que usan el reloj del cliente; véase
  `specs/ws-protocol.md`, sección 3).
- Todos los enteros de los contratos caben en 2^53 − 1 (9 007 199 254 740 991), para ser exactos
  como números de JavaScript. 2^53 ns equivalen a unos 104 días: un runtime debe reiniciarse
  antes de alcanzar ese tiempo de funcionamiento y nunca emite un valor mayor.
- `tick`: número de pasos fijos de simulación completados desde el arranque del runtime. Con
  `tick_rate_hz` = 120 (valor por defecto), un paso dura 1/120 s. A 120 Hz, 2^53 pasos no se
  alcanzan en la práctica.
- Los tiempos solo son comparables dentro de un mismo arranque (`runtime_boot_id`).

## 7. Posición de fase

`phase` es un número en `[0, phase_count)`: `floor(phase)` es el índice de la fase mostrada y la
parte fraccionaria es la mezcla lineal hacia la fase siguiente (cíclica). La fase `i` corresponde
al instante `i × cycle_duration_ms / phase_count` del ciclo.

## 8. Manos

### 8.1 Orden de las 26 articulaciones

Es el de la extensión de seguimiento de manos de OpenXR, usado aquí como nomenclatura neutral.
Cada adaptador de sensor convierte a este orden. Solo se transmiten **posiciones** (no
orientaciones ni radios).

| Índice | Nombre | Índice | Nombre |
|---|---|---|---|
| 0 | `palm` | 13 | `middle_intermediate` |
| 1 | `wrist` | 14 | `middle_distal` |
| 2 | `thumb_metacarpal` | 15 | `middle_tip` |
| 3 | `thumb_proximal` | 16 | `ring_metacarpal` |
| 4 | `thumb_distal` | 17 | `ring_proximal` |
| 5 | `thumb_tip` | 18 | `ring_intermediate` |
| 6 | `index_metacarpal` | 19 | `ring_distal` |
| 7 | `index_proximal` | 20 | `ring_tip` |
| 8 | `index_intermediate` | 21 | `little_metacarpal` |
| 9 | `index_distal` | 22 | `little_proximal` |
| 10 | `index_tip` | 23 | `little_intermediate` |
| 11 | `middle_metacarpal` | 24 | `little_distal` |
| 12 | `middle_proximal` | 25 | `little_tip` |

El pulgar tiene cuatro articulaciones (no tiene `intermediate`); los demás dedos, cinco.

### 8.2 Cuadro de manos

- Como máximo dos manos y como máximo una por lateralidad (`left`, `right`). `handedness` es la
  mano anatómica del operador.
- `hands` vacío es un cuadro válido: no se sigue ninguna mano.
- `confidence` en `[0, 1]` por mano.
- `frame_id` es estrictamente creciente dentro de una fuente.

### 8.3 Mano canónica sintética

`vectors/hand-poses.json` define una mano **derecha** sintética en cinco poses (`open`, `pinch`,
`fist`, `point`, `flat`). Es geometría plausible generada por un modelo paramétrico simple; **no**
es un dato anatómico ni se ajustó a ninguna persona.

Marco canónico de la mano:

- Origen en la articulación `palm` (índice 0).
- La palma mira a **−Y**; el dorso, a +Y.
- Los dedos extendidos apuntan a **−Z**.
- El pulgar de la mano derecha queda del lado **−X**.

Con orientación identidad, estos ejes coinciden con los de la mesa: palma hacia abajo y dedos
alejándose del operador.

**Mano izquierda por reflexión.** La mano izquierda canónica es la imagen especular de la derecha
respecto al plano YZ: `(x, y, z) → (−x, y, z)` para cada articulación, conservando los índices.
Para colocar una mano izquierda en la mesa: primero reflejar (en el marco canónico), después
rotar y por último trasladar. El miembro `left_check` del vector permite probar la regla.

**Colocación.** Dada una posición `p` (de la articulación `palm`) y una orientación `q`:
`articulación_mesa[i] = p + rotate(q, canónica[i])`.

**Normal de la palma.** Con `u = j[7] − j[1]` (`index_proximal − wrist`) y
`v = j[22] − j[1]` (`little_proximal − wrist`): mano derecha `n = normalize(u × v)`; mano
izquierda `n = normalize(v × u)`. `n` sale de la palma.

Rasgos que acompañan a cada pose en el vector (para probar reconocedores): apertura de pinza
(distancia entre `thumb_tip` e `index_tip`), distancia de cada punta a la palma y razón de
extensión de cada dedo.

## 9. Mallas

- **Triángulos**: sentido antihorario visto desde fuera (la normal `(b − a) × (c − a)` apunta
  hacia fuera).
- **Tetraedros**: orientación positiva, `dot(cross(b − a, c − a), d − a) > 0`.
- **Arreglos binarios**: *little-endian*, orden C.

## 10. Conjunto de vistas (campo de luz)

- Espacio del conjunto de cámaras: diestro, +X derecha, +Y arriba, dirección de vista **−Z**.
- Matrices 4×4: arreglo plano de 16 números por columnas (`[4 × columna + fila]`), vectores
  columna: `clip = projection × view × p_mesa`.
- Coordenadas normalizadas de dispositivo: +X derecha, +Y arriba; el rango de profundidad lo
  indica `clip_depth`.
- Detalle en `specs/ws-protocol.md`, sección 9.

## Decisiones del contrato

1. Cuaterniones `[x, y, z, w]`, tolerancia de norma 10⁻³ y renormalización en el receptor.
2. Semiespacio oculto por el plano de corte.
3. Transformación del modelo por defecto `[0, 0.15, 0]` (el modelo flota 15 cm sobre la mesa;
   valor provisional).
4. Marco canónico de la mano y regla de reflexión para la mano izquierda.
5. Solo posiciones de articulaciones: el contrato no transporta orientaciones ni radios de
   articulación.
6. Un runtime se reinicia antes de que su reloj monótono alcance 2^53 ns.

## Límites / no implementado

- La calibración entre el marco del sensor de manos y el marco de la mesa es responsabilidad de
  cada adaptador de sensor; este contrato solo fija el resultado.
- La mano sintética no modela variaciones de tamaño ni límites articulares reales.
