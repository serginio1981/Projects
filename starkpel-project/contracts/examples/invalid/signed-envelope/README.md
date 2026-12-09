# Ejemplos inválidos: `signed-envelope`

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Cada archivo de esta carpeta **debe ser rechazado** por `jsonschema/signed-envelope.schema.json`. Cada uno parte de un ejemplo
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
| `signature-with-padding.json` | base64url sin relleno: la firma son exactamente 86 caracteres. | `/sig` | `pattern` |
| `standard-base64-alphabet.json` | El alfabeto es el de base64url (`-` y `_`), no el estándar (`+` y `/`). | `/payload` | `pattern` |
| `missing-key-id.json` | Falta `key_id`. | `(raíz)` | `required` |
| `extra-algorithm-member.json` | El sobre es cerrado: el algoritmo es siempre Ed25519 y no se declara. | `(raíz)` | `additionalProperties` |
