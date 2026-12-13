# Ejemplos inválidos: `procedure-template`

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Cada archivo de esta carpeta **debe ser rechazado** por `jsonschema/procedure-template.schema.json`. Cada uno parte de un ejemplo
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
| `without-navigate.json` | `tools_enabled` debe incluir `navigate`. | `/tools_enabled` | `contains` |
| `claims-clinical-validation.json` | Las plantillas del prototipo no están validadas clínicamente. | `/clinically_validated` | `const` |
| `motion-scale-above-one.json` | `motion_scale` está en [0.05, 1]. | `/rehearsal/motion_scale` | `maximum` |
| `duplicate-tool.json` | Las herramientas no se repiten. | `/tools_enabled` | `uniqueItems` |
| `step-with-unknown-tool.json` | `suture` no es una herramienta del contrato. | `/steps/0/tool` | `enum` |
