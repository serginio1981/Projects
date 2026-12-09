# Ejemplos inválidos: `command-response`

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Cada archivo de esta carpeta **debe ser rechazado** por `jsonschema/command-response.schema.json`. Cada uno parte de un ejemplo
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
| `accepted-with-finish-time.json` | `accepted` no es terminal: `finished_at` = `null`. | `/finished_at` | `type` |
| `succeeded-without-finish-time.json` | Una respuesta terminal lleva `finished_at`. | `/finished_at` | `type` |
| `unknown-status.json` | `done` no es un estado del contrato. | `/status` | `enum` |
| `code-with-spaces.json` | `code` es un identificador en minúsculas con guiones bajos. | `/detail/code` | `pattern` |
