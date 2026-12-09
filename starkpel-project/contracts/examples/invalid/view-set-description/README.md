# Ejemplos inválidos: `view-set-description`

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Cada archivo de esta carpeta **debe ser rechazado** por `jsonschema/view-set-description.schema.json`. Cada uno parte de un ejemplo
válido y viola **una** restricción concreta. La columna «Ubicación» es el puntero JSON de la instancia donde el
validador informa la violación (vacío = raíz del documento) y «Palabra clave» es la de JSON Schema que la detecta.
`tools/validate.py` comprueba ambas cosas con `expectations.json`. La palabra clave `false` indica un miembro prohibido
con un subesquema `false`; la biblioteca de referencia informa esa violación en el objeto que contiene el miembro.

«Ubicación» y «Palabra clave» son las que informa `python-jsonschema`. Otro validador puede atribuir el mismo fallo a
otra palabra clave o a otro puntero (ajv informa `maxContains` y `minContains` como `contains`, y un subesquema `false`
en el miembro prohibido). Lo vinculante para cualquier implementación es que el documento **se rechaza**.

Generado por `tools/gen_examples.py`; no editar a mano.

| Archivo | Restricción violada | Ubicación | Palabra clave |
|---|---|---|---|
| `matrix-with-15-elements.json` | Una matriz 4×4 son 16 números. | `/views/0/view` | `minItems` |
| `format-version-2.json` | `format_version` debe ser 1. | `/format_version` | `const` |
| `unknown-clip-depth.json` | `clip_depth` solo admite `negative_one_to_one` o `zero_to_one`. | `/clip_depth` | `enum` |
| `zero-columns.json` | Un mosaico tiene al menos una columna. | `/quilt/params/columns` | `minimum` |
| `zero-view-cone.json` | La apertura del cono de vistas es mayor que 0. | `/params/view_cone_rad` | `exclusiveMinimum` |
| `missing-quilt.json` | `quilt` es obligatorio (puede ser `null`, pero no faltar). | `(raíz)` | `required` |
