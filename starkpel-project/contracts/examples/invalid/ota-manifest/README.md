# Ejemplos inválidos: `ota-manifest`

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Cada archivo de esta carpeta **debe ser rechazado** por `jsonschema/ota-manifest.schema.json`. Cada uno parte de un ejemplo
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
| `unknown-component.json` | La versión 1 solo actualiza `starkpel-edge`. | `/component` | `enum` |
| `no-artifacts.json` | Un manifiesto tiene al menos un artefacto. | `/artifacts` | `minItems` |
| `ftp-url.json` | Solo se admiten URL `http` o `https`. | `/artifacts/0/url` | `pattern` |
| `empty-artifact.json` | Un artefacto no puede estar vacío. | `/artifacts/0/size_bytes` | `minimum` |
| `two-part-version.json` | La versión sigue el formato MAJOR.MINOR.PATCH. | `/version` | `pattern` |
