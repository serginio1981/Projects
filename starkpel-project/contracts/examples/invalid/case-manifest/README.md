# Ejemplos inválidos: `case-manifest`

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Cada archivo de esta carpeta **debe ser rechazado** por `jsonschema/case-manifest.schema.json`. Cada uno parte de un ejemplo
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
| `synthetic-with-attestation.json` | Un fantoma sintético lleva `deid_attestation` = `null`. | `/deid_attestation` | `type` |
| `study-without-attestation.json` | Un caso derivado de un estudio exige la constancia de desidentificación. | `/deid_attestation` | `type` |
| `study-flagged-synthetic.json` | `synthetic` es true solo si `source.kind` = `synthetic_phantom`. | `/synthetic` | `const` |
| `units-in-millimetres.json` | La unidad del paquete es siempre el metro. | `/units` | `const` |
| `blob-path-traversal.json` | `path` debe tener la forma `blobs/<name>.bin`. | `/blobs/sim_nodes/path` | `pattern` |
| `bundle-format-2.json` | Formato de paquete desconocido. | `/bundle_format` | `const` |
| `material-claims-validated.json` | Los parámetros de material no están validados. | `/sim_region/material/validated` | `const` |
| `blob-dtype-f64.json` | Solo existen los tipos `f32` y `u32`. | `/blobs/sim_nodes/dtype` | `enum` |
| `hard-limit-landmark-not-a-sphere.json` | Una marca `hard_limit` necesita un volumen: su geometría es una esfera, no un punto ni una polilínea. | `/landmarks/2/geometry/type` | `const` |
