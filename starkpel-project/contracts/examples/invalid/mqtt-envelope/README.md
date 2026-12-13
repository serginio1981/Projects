# Ejemplos inválidos: `mqtt-envelope`

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Cada archivo de esta carpeta **debe ser rechazado** por `jsonschema/mqtt-envelope.schema.json`. Cada uno parte de un ejemplo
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
| `unknown-schema-version.json` | Versión de esquema desconocida: el receptor descarta el mensaje. | `/schema` | `enum` |
| `data-does-not-match-schema.json` | `data` no tiene la forma que anuncia `schema`. | `/data` | `required` |
| `tenant-with-slash.json` | `tenant_id` debe ser un único nivel de tópico. | `/tenant_id` | `pattern` |
| `missing-boot-id.json` | Falta `boot_id`. | `(raíz)` | `required` |
| `timestamp-with-offset.json` | `ts` va en UTC con sufijo `Z`. | `/ts` | `pattern` |
| `extra-member.json` | El sobre es cerrado. | `(raíz)` | `additionalProperties` |
