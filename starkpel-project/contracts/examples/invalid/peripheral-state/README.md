# Ejemplos inválidos: `peripheral-state`

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Cada archivo de esta carpeta **debe ser rechazado** por `jsonschema/peripheral-state.schema.json`. Cada uno parte de un ejemplo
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
| `lost-but-stop-not-asserted.json` | Con `connected` = false la parada debe estar activa (falla segura). | `/stop_asserted` | `const` |
| `lost-but-clutch-pressed.json` | Con `connected` = false el embrague se trata como suelto. | `/clutch_pressed` | `const` |
| `negative-counter.json` | Los contadores no son negativos. | `/counters/crc_errors` | `minimum` |
| `unknown-led-state.json` | `led_state` solo admite `off`, `idle`, `engaged`, `stopped_or_fault` o `null`. | `/led_state` | `enum` |
| `missing-counters.json` | Falta `counters`. | `(raíz)` | `required` |
