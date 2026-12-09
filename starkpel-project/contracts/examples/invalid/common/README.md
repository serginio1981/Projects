# Ejemplos inválidos: `common`

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Cada archivo de esta carpeta **debe ser rechazado** por `jsonschema/common.schema.json`. Cada uno parte de un ejemplo
válido y viola **una** restricción concreta. La columna «Ubicación» es el puntero JSON de la instancia donde el
validador informa la violación (vacío = raíz del documento) y «Palabra clave» es la de JSON Schema que la detecta.
`tools/validate.py` comprueba ambas cosas con `expectations.json`. La palabra clave `false` indica un miembro prohibido
con un subesquema `false`; la biblioteca de referencia informa esa violación en el objeto que contiene el miembro.

En esta carpeta el nombre del archivo indica la definición que se valida: `<definición>.<caso>.json` se valida contra
`common#/$defs/<definición>`.

Generado por `tools/gen_examples.py`; no editar a mano.

| Archivo | Restricción violada | Ubicación | Palabra clave |
|---|---|---|---|
| `uuid.uppercase.json` | El UUID está en mayúsculas; el contrato solo admite la forma canónica en minúsculas. | `(raíz)` | `pattern` |
| `rfc3339_utc.numeric_offset.json` | La hora usa el desplazamiento `+00:00` en lugar del sufijo `Z`. | `(raíz)` | `pattern` |
| `quaternion.three_components.json` | Un cuaternión tiene cuatro componentes `[x, y, z, w]`. | `(raíz)` | `minItems` |
| `uint53.two_to_the_53.json` | 2^53 ya no es exacto como número de JavaScript; el máximo es 2^53 − 1. | `(raíz)` | `maximum` |
| `measurement.volume_with_points.json` | Una medida de volumen no lleva puntos. | `/points` | `maxItems` |
| `measurement.length_in_mm3.json` | Una medida de longitud se expresa en `mm`. | `/unit` | `const` |
| `risk_event.perforation_with_landmark.json` | `landmark_id` debe ser `null` en una perforación. | `/landmark_id` | `type` |
| `plan.skipped_with_values.json` | Un formulario omitido (`skipped` = true) no lleva valores. | `/depth_mm` | `type` |
| `session_user.device_role.json` | El rol `device` no es una persona: no puede autorizarse para una sesión. | `/role` | `enum` |
