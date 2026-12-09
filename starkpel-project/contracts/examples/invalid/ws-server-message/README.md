# Ejemplos inválidos: `ws-server-message`

Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.

Cada archivo de esta carpeta **debe ser rechazado** por `jsonschema/ws-server-message.schema.json`. Cada uno parte de un ejemplo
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
| `paused-without-pausing-condition.json` | En `paused`, `reasons` contiene al menos una de `tracking_lost`, `user_request` u `operator_handover`. | `/data/supervisor/reasons` | `contains` |
| `ready-with-no-case-loaded.json` | `ready` significa caso y permiso presentes: `reasons` no puede contener `no_case_loaded` ni `no_session_permit`. | `/data/supervisor/reasons` | `not` |
| `idle-without-missing-case-or-permit.json` | En `idle`, `reasons` contiene `no_case_loaded` o `no_session_permit`. | `/data/supervisor/reasons` | `contains` |
| `scene-state-two-right-hands.json` | Como máximo una mano por lateralidad también en `scene_state.hands`. | `/data/hands` | `maxContains` |
| `hello-sim-region-without-rest-phase.json` | Con `has_sim_region` = true, `rest_phase_index` es un entero. | `/data/case/rest_phase_index` | `type` |
| `hello-rest-phase-without-sim-region.json` | Sin región simulable, `rest_phase_index` es `null`. | `/data/case/rest_phase_index` | `type` |
