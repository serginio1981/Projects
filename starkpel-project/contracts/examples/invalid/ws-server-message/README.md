# Ejemplos inválidos: `ws-server-message`

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Cada archivo de esta carpeta **debe ser rechazado** por `jsonschema/ws-server-message.schema.json`. Cada uno parte de un ejemplo
válido y viola **una** restricción concreta. La columna «Ubicación» es el puntero JSON de la instancia donde el
validador informa la violación (vacío = raíz del documento) y «Palabra clave» es la de JSON Schema que la detecta.
`tools/validate.py` comprueba ambas cosas con `expectations.json`. La palabra clave `false` indica un miembro prohibido
con un subesquema `false`; la biblioteca de referencia informa esa violación en el objeto que contiene el miembro.

Generado por `tools/gen_examples.py`; no editar a mano.

| Archivo | Restricción violada | Ubicación | Palabra clave |
|---|---|---|---|
| `armed-navigate-tool.json` | `tool_armed` = true solo es posible con `resect` o `incise`. | `/data/tool` | `enum` |
| `scene-state-without-pending-risks.json` | Falta `pending_risks` en `scene_state`. | `/data` | `required` |
| `active-supervisor-with-reasons.json` | Con el supervisor en `active`, `reasons` está vacío. | `/data/supervisor/reasons` | `maxItems` |
| `stopped-with-interaction-enabled.json` | En `stopped`, `interaction_enabled` es false. | `/data/supervisor/interaction_enabled` | `const` |
| `active-session-without-operator.json` | Una sesión activa siempre tiene operador. | `/data/session/operator` | `type` |
| `hello-with-null-quilt.json` | En `hello`, `display.view_set.quilt` siempre está presente. | `/data/display/view_set/quilt` | `type` |
| `event-with-unknown-kind.json` | `tool_changed` no es un tipo de evento del contrato. | `/data/kind` | `const` |
| `rejected-command-without-reason.json` | Una orden rechazada lleva `reason`. | `/data/reason` | `type` |
| `negative-seq.json` | `seq` no es negativo. | `/seq` | `minimum` |
| `risk-raised-with-acknowledger.json` | Un riesgo recién emitido aún no tiene quien lo reconozca. | `/data/acknowledged_by` | `type` |
