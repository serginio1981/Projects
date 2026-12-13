# Ejemplos inválidos: `input-script`

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Cada archivo de esta carpeta **debe ser rechazado** por `jsonschema/input-script.schema.json`. Cada uno parte de un ejemplo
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
| `unknown-action.json` | `wave` no es un tipo de paso. | `/steps/3/action` | `const` |
| `peripheral-step-without-change.json` | Un paso `peripheral` cambia al menos una entrada. | `/steps/5` | `minProperties` |
| `unknown-pose.json` | Las poses son `open`, `pinch`, `fist`, `point` y `flat`. | `/steps/3/pose` | `enum` |
| `frame-rate-too-low.json` | La tasa mínima es 10 Hz. | `/hand_frame_rate_hz` | `minimum` |
| `negative-time.json` | `t_ms` no es negativo. | `/steps/0/t_ms` | `minimum` |
