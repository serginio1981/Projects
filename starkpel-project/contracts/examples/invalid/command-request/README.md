# Ejemplos inválidos: `command-request`

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Cada archivo de esta carpeta **debe ser rechazado** por `jsonschema/command-request.schema.json`. Cada uno parte de un ejemplo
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
| `unknown-name.json` | `reboot` no es un comando del MVP; la mesa responde `rejected` con `unknown_command`. | `/name` | `enum` |
| `self-test-without-tests.json` | `run_self_test` necesita al menos una comprobación. | `/params/tests` | `minItems` |
| `ping-with-params.json` | `ping` no tiene parámetros. | `/params` | `additionalProperties` |
| `ota-manifest-without-signature.json` | El manifiesto OTA viaja en un sobre firmado completo. | `/params/manifest` | `required` |
| `uppercase-cmd-id.json` | `cmd_id` es un UUID en minúsculas. | `/cmd_id` | `pattern` |
