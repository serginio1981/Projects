# Ejemplos inválidos: `telemetry-latency`

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Cada archivo de esta carpeta **debe ser rechazado** por `jsonschema/telemetry-latency.schema.json`. Cada uno parte de un ejemplo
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
| `unknown-stage.json` | El runtime no mide la pantalla: `display_scanout` no es una etapa del contrato. | `/stages/0/stage` | `enum` |
| `stage-without-samples.json` | Una etapa sin muestras se omite; `count` es al menos 1. | `/stages/1/count` | `minimum` |
| `fractional-microseconds.json` | Las duraciones son microsegundos enteros. | `/stages/0/p95_us` | `type` |
| `zero-window.json` | La ventana dura al menos 1 s. | `/window_s` | `minimum` |
