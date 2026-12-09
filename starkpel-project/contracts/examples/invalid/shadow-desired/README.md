# Ejemplos inválidos: `shadow-desired`

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Cada archivo de esta carpeta **debe ser rechazado** por `jsonschema/shadow-desired.schema.json`. Cada uno parte de un ejemplo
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
| `version-zero.json` | `version` empieza en 1. | `/version` | `minimum` |
| `unknown-quality.json` | `quality` es `low`, `medium` o `high`. | `/sim/quality` | `enum` |
| `nested-unknown-member.json` | El punto de extensión es solo el nivel superior; los objetos anidados son cerrados. | `/sim` | `additionalProperties` |
| `ticket-with-padding.json` | base64url sin relleno: la firma son 86 caracteres. | `/tickets/0/sig` | `pattern` |
| `uppercase-extension-member.json` | Los nombres de los miembros de nivel superior van en minúsculas con guiones bajos. | `(raíz)` | `pattern` |
| `missing-withdrawn-cases.json` | Falta `withdrawn_cases` (puede estar vacío, pero no faltar). | `(raíz)` | `required` |
