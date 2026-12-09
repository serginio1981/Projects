# Ejemplos inválidos: `gesture-event`

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Cada archivo de esta carpeta **debe ser rechazado** por `jsonschema/gesture-event.schema.json`. Cada uno parte de un ejemplo
válido y viola **una** restricción concreta. La columna «Ubicación» es el puntero JSON de la instancia donde el
validador informa la violación (vacío = raíz del documento) y «Palabra clave» es la de JSON Schema que la detecta.
`tools/validate.py` comprueba ambas cosas con `expectations.json`. La palabra clave `false` indica un miembro prohibido
con un subesquema `false`; la biblioteca de referencia informa esa violación en el objeto que contiene el miembro.

Generado por `tools/gen_examples.py`; no editar a mano.

| Archivo | Restricción violada | Ubicación | Palabra clave |
|---|---|---|---|
| `end-without-reason.json` | Un evento con `phase` = `end` debe llevar `end_reason`. | `(raíz)` | `required` |
| `start-with-end-reason.json` | `end_reason` solo puede aparecer con `phase` = `end` (el miembro prohibido es `/end_reason`). | `(raíz)` | `false` |
| `two-hand-pinch-with-one-hand.json` | `two_hand_pinch` exige `hand` = `both`. | `/hand` | `const` |
| `pinch-with-unknown-param.json` | `params` de `pinch` es un objeto cerrado. | `/params` | `additionalProperties` |
| `gesture-id-zero.json` | `gesture_id` empieza en 1. | `/gesture_id` | `minimum` |
