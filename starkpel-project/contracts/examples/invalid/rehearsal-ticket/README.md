# Ejemplos inválidos: `rehearsal-ticket`

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Cada archivo de esta carpeta **debe ser rechazado** por `jsonschema/rehearsal-ticket.schema.json`. Cada uno parte de un ejemplo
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
| `no-authorized-users.json` | Un boleto autoriza al menos a un usuario. | `/authorized_users` | `minItems` |
| `device-role.json` | Solo los roles humanos de un *tenant* pueden autorizarse. | `/authorized_users/0/role` | `enum` |
| `missing-scope-note.json` | Falta `scope_note` (puede estar vacío, pero no faltar). | `(raíz)` | `required` |
| `ticket-format-2.json` | Formato de boleto desconocido. | `/ticket_format` | `const` |
| `local-time-without-zone.json` | Las horas van en UTC con sufijo `Z`. | `/not_before` | `pattern` |
