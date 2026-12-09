# Ejemplos inválidos: `shadow-reported`

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Cada archivo de esta carpeta **debe ser rechazado** por `jsonschema/shadow-reported.schema.json`. Cada uno parte de un ejemplo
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
| `failed-case-without-error.json` | Un caso en `failed` lleva código de error. | `/cases/0/error` | `type` |
| `accepted-ticket-with-error.json` | Un boleto aceptado lleva `error` = `null`. | `/tickets/0/error` | `type` |
| `peripheral-lost-without-stop.json` | Sin enlace con el periférico, la parada efectiva es activa. | `/peripheral/stop_asserted` | `const` |
| `missing-ignored-fields.json` | Falta `desired_ignored_fields`. | `(raíz)` | `required` |
| `unknown-ota-state.json` | `installing` no es un estado de OTA del contrato. | `/software/ota_state` | `enum` |
