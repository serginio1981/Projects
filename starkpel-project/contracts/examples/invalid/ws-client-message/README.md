# Ejemplos inválidos: `ws-client-message`

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Cada archivo de esta carpeta **debe ser rechazado** por `jsonschema/ws-client-message.schema.json`. Cada uno parte de un ejemplo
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
| `ping-with-payload.json` | `ping` lleva `data` vacío. | `/data` | `additionalProperties` |
| `hello-without-versions.json` | El cliente debe ofrecer al menos una versión. | `/data/protocol_versions` | `minItems` |
| `unknown-type.json` | `subscribe` no es un tipo de mensaje de cliente. | `/type` | `const` |
| `peripheral-lost-with-clutch.json` | Con `connected` = false el embrague debe ser false. | `/data/clutch_pressed` | `const` |
| `command-with-unknown-name.json` | `shutdown` no es una orden del contrato. | `/data/name` | `const` |
| `missing-seq.json` | Falta `seq` en el sobre. | `(raíz)` | `required` |
