# Ejemplos inválidos: `hand-frame`

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Cada archivo de esta carpeta **debe ser rechazado** por `jsonschema/hand-frame.schema.json`. Cada uno parte de un ejemplo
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
| `25-joints.json` | Una mano tiene exactamente 26 articulaciones; aquí hay 25. | `/hands/0/joints` | `minItems` |
| `two-right-hands.json` | Como máximo una mano por lateralidad; aquí hay dos manos derechas. | `/hands` | `maxContains` |
| `confidence-above-one.json` | `confidence` está en el intervalo [0, 1]. | `/hands/0/confidence` | `maximum` |
| `missing-t-capture.json` | Falta `t_capture_ns`. | `(raíz)` | `required` |
| `joint-with-two-coordinates.json` | Cada articulación es `[x, y, z]`. | `/hands/0/joints/3` | `minItems` |
