# Ejemplos inválidos: `session-log-record`

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Cada archivo de esta carpeta **debe ser rechazado** por `jsonschema/session-log-record.schema.json`. Cada uno parte de un ejemplo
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
| `prev-too-short.json` | `prev` son 64 caracteres hexadecimales en minúsculas. | `/prev` | `pattern` |
| `unknown-kind.json` | `tool_changed` no es un tipo de registro del contrato. | `/kind` | `const` |
| `applied-command-with-reason.json` | Una orden aplicada lleva `reason` = `null`. | `/data/reason` | `type` |
| `session-end-count-one.json` | Un registro cerrado tiene al menos dos registros (`session_start` y `session_end`). | `/data/record_count` | `minimum` |
| `session-start-identity-not-confirmed.json` | No hay sesión sin confirmación de la identidad del caso. | `/data/case_identity_confirmed` | `const` |
| `numeric-sample-with-reserved-name.json` | `plan_final` está reservado para el formulario de plan. | `/data/name` | `not` |
| `baseline-plan-with-changed.json` | En `plan_baseline`, `plan.changed` es siempre `null`. | `/data/plan/changed` | `type` |
| `missing-prev.json` | Falta `prev`. | `(raíz)` | `required` |
