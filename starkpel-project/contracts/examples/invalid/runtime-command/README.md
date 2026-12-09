# Ejemplos inválidos: `runtime-command`

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Cada archivo de esta carpeta **debe ser rechazado** por `jsonschema/runtime-command.schema.json`. Cada uno parte de un ejemplo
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
| `unknown-command.json` | `pause` no es una orden del contrato. | `/name` | `const` |
| `playback-without-params.json` | `playback` necesita al menos un parámetro. | `/params` | `minProperties` |
| `arm-non-destructive-tool.json` | Solo `resect` e `incise` se pueden armar. | `/params/tool` | `enum` |
| `baseline-plan-with-changed.json` | En la etapa `baseline`, `plan.changed` es siempre `null`. | `/params/plan/changed` | `type` |
| `final-plan-without-changed.json` | En la etapa `final`, si el formulario no se omitió, `plan.changed` es booleano. | `/params/plan/changed` | `type` |
| `operator-as-email.json` | `user_id` es un identificador opaco, nunca un correo. | `/params/user_id` | `pattern` |
| `acknowledge-risk-zero.json` | `risk_id` empieza en 1. | `/params/risk_id` | `minimum` |
| `start-session-with-params.json` | `start_session` no tiene parámetros. | `/params` | `additionalProperties` |
