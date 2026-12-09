# Ejemplos inválidos: `deid-attestation`

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Cada archivo de esta carpeta **debe ser rechazado** por `jsonschema/deid-attestation.schema.json`. Cada uno parte de un ejemplo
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
| `performed-off-premises.json` | La desidentificación debe haberse hecho dentro de la institución. | `/performed_on_premises` | `const` |
| `profile-claims-validated.json` | El conjunto de reglas no está validado; no puede declararse como tal. | `/profile/validated` | `const` |
| `no-limitations.json` | Hay que declarar al menos una limitación. | `/limitations` | `minItems` |
| `with-patient-field.json` | La constancia es cerrada y no admite campos sobre el paciente. | `(raíz)` | `additionalProperties` |
