# 04 · Glosario español–inglés

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

La documentación está en español; el código, los registros y los contratos, en inglés. Este
glosario fija la correspondencia para que un mismo concepto no tenga dos nombres.

Columna **Identificador**: el nombre que usa el código. La columna **Estado** dice si el
identificador ya figura en `contracts/` («contrato») o es una propuesta todavía no usada por
ningún contrato («propuesto»). Ante cualquier discrepancia, gana `contracts/`.

Los términos clínicos proceden de un análisis redactado por un modelo de IA y **deben validarse
con un cirujano cardíaco** (véase [03-consideraciones-clinicas.md](03-consideraciones-clinicas.md)).

## 1. Términos clínicos

### 1.1 Anatomía

| Español | Inglés | Identificador | Estado |
|---|---|---|---|
| Septo interventricular | Interventricular septum | `interventricular_septum` | propuesto |
| Septo basal | Basal septum | `basal_septum` | propuesto |
| Septo membranoso | Membranous septum | `membranous_septum` | propuesto |
| Ventrículo izquierdo / derecho | Left / right ventricle | `left_ventricle`, `right_ventricle` | propuesto |
| Tracto de salida del ventrículo izquierdo | Left ventricular outflow tract | `lvot` | propuesto |
| Endocardio / epicardio | Endocardium / epicardium | `endocardium`, `epicardium` | propuesto |
| Cara derecha del septo | Right ventricular septal surface | `rv_septal_surface` | propuesto |
| Pared libre | Free wall | `free_wall` | propuesto |
| Ápex / base | Apex / base | `apex`, `base` | propuesto |
| Raíz aórtica | Aortic root | `aortic_root` | propuesto |
| Anillo aórtico | Aortic annulus | `aortic_annulus` | propuesto |
| Velos (valvas) aórticos | Aortic leaflets (cusps) | `aortic_leaflets` | propuesto |
| Cúspide coronariana derecha | Right coronary cusp | `right_coronary_cusp` | propuesto |
| Cúspide no coronariana | Noncoronary cusp | `noncoronary_cusp` | propuesto |
| Comisura | Commissure | `commissure` | propuesto |
| Válvula mitral | Mitral valve | `mitral_valve` | propuesto |
| Valva anterior mitral | Anterior mitral leaflet | `anterior_mitral_leaflet` | propuesto |
| Músculo papilar | Papillary muscle | `papillary_muscle` | propuesto |
| Cuerdas tendinosas | Chordae tendineae | `chordae` | propuesto |
| Haz muscular anómalo | Abnormal muscle bundle | `abnormal_muscle_bundle` | propuesto |
| Sistema de conducción | Conduction system | `conduction_system` | propuesto |
| Haz de His | His bundle | `his_bundle` | propuesto |
| Rama izquierda | Left bundle branch | `left_bundle_branch` | propuesto |
| Zona de riesgo de conducción | Conduction risk zone | `conduction_risk_zone` | propuesto |
| Arterias perforantes septales | Septal perforator arteries | `septal_perforators` | propuesto |

### 1.2 Enfermedad, procedimiento y fisiología

| Español | Inglés | Identificador | Estado |
|---|---|---|---|
| Miectomía septal | Septal myectomy | `septal_myectomy` | contrato (ejemplo de `template_id`) |
| Miocardiopatía hipertrófica obstructiva | Hypertrophic obstructive cardiomyopathy | `hocm` (solo en nombres de plantilla) | propuesto |
| Movimiento sistólico anterior | Systolic anterior motion | `systolic_anterior_motion` | propuesto |
| Zona de contacto mitro-septal | Mitral–septal contact zone | `mitral_septal_contact_zone` | propuesto |
| Bloqueo auriculoventricular completo | Complete heart block | `complete_heart_block` | propuesto |
| Comunicación interventricular iatrogénica | Iatrogenic ventricular septal defect | `iatrogenic_vsd` | propuesto |
| Ciclo cardíaco | Cardiac cycle | `cycle` | contrato (`anatomy.cycle`) |
| Fase | Phase | `phase` | contrato |
| Telediástole | End-diastole | `end_diastole` | propuesto |
| Telesístole | End-systole | `end_systole` | propuesto |
| Corazón detenido | Arrested heart | `arrested_heart` | propuesto |
| Circulación extracorpórea | Cardiopulmonary bypass | `cardiopulmonary_bypass` | propuesto |
| Aortotomía | Aortotomy | `aortotomy` | propuesto |
| Abordaje transaórtico / transapical | Transaortic / transapical approach | `transaortic`, `transapical` | propuesto (valores posibles de `plan_approaches`) |
| Vista del cirujano | Surgeon's view | `surgeon_view` | propuesto (nombre de una vista de la plantilla) |
| Corredor de acceso | Access corridor | `access_corridor` | propuesto |

### 1.3 Planificación y ensayo

| Español | Inglés | Identificador | Estado |
|---|---|---|---|
| Ensayo | Rehearsal | `rehearsal` | contrato |
| Modo función | Function mode | `function` | contrato (`mode`) |
| Modo ensayo | Rehearsal mode | `rehearsal` | contrato (`mode`) |
| Maniobra | Maneuver | `maneuver` | propuesto |
| Retraer | Retract | `retract` | contrato (`tool`) |
| Resecar | Resect | `resect` | contrato (`tool`) |
| Incidir | Incise | `incise` | contrato (`tool`) |
| Plano de corte (de visualización; no corta tejido) | Clipping plane | `clip_plane` | contrato |
| Grosor septal / grosor de pared | Septal thickness / wall thickness | `wall_thickness` | contrato (tipo de medida) |
| Grosor residual | Residual thickness | `residual_thickness` | contrato (en `residual_thickness_below_threshold`) |
| Volumen eliminado (resecado) | Removed (resected) volume | `removed_volume_mm3` | contrato |
| Perforación | Perforation | `perforation` | contrato (tipo de evento de riesgo) |
| Estructura de riesgo | Risk structure | `risk_structure` | contrato (`landmark.role`) |
| Marca, referencia anatómica | Landmark | `landmark` | contrato |
| Marca de aviso / límite duro | Advisory / hard limit | `advisory`, `hard_limit` | contrato (`landmark.kind`) |
| Margen de incertidumbre | Uncertainty margin | `uncertainty_margin_m` | contrato |
| Clase de origen de una marca | Landmark origin | `origin`: `synthetic`, `imaged`, `inferred`, `derived` | contrato |
| Hallazgo | Finding | `finding` | contrato (tipo de anotación) |
| Fantoma | Phantom | `synthetic_phantom` | contrato (`source.kind`) |
| Caso de biblioteca desidentificado | De-identified library case | `deidentified_study` | contrato (`source.kind`) |
| Plantilla de procedimiento | Procedure template | `procedure_template` | contrato |
| Control de calidad | Quality control | `qc_passed` (estado del caso) | contrato |
| Aprobación clínica | Clinical approval | `clinically_approved` (estado del caso) | contrato |
| Nota de alcance de la aprobación | Scope note | `scope_note` | contrato |
| Retirada de un caso | Case withdrawal | `withdrawn` | contrato |
| Plan quirúrgico (formulario) | Surgical plan (form) | `plan` | contrato |
| Plan previo / plan final | Baseline plan / final plan | `plan_baseline`, `plan_final` | contrato |
| Resumen del plan | Plan summary | `plan_summary` | propuesto |
| Alternativa A / B | Snapshot slot A / B | `snapshot`, ranuras `a` y `b` | contrato |
| Operador | Operator | `operator` | contrato |
| Facilitador | Facilitator | cliente con `granted_role: controller` | contrato |
| Observador | Observer | `observer` | contrato (`granted_role`) |
| Traspaso de control | Control handover | `operator_handover`, `operator_change` | contrato |
| Confirmación de identidad del caso | Case identity confirmation (time-out) | `confirm_case_identity` | contrato |
| Evento de riesgo | Risk event | `risk_event` | contrato |
| Reconocimiento de un riesgo | Risk acknowledgement | `acknowledge_risk`, `risk_ack` | contrato |
| Error de puntería | Pointing error | `pointing.error_norm` | contrato (nombre de métrica de ejemplo) |

## 2. Términos técnicos

### 2.1 Mesa, pantalla e interacción

| Español | Inglés | Identificador | Nota |
|---|---|---|---|
| Mesa | Table (device) | `device` | El dispositivo de borde completo: computador, pantalla, sensores y nodo periférico. |
| Pantalla de campo de luz | Light-field display | `lightfield` | Pantalla 3D sin gafas. No hay controlador real en v0.1. |
| Conjunto de vistas | View set | `view_set` | Cámaras de las N vistas que alimentan la pantalla. |
| Mosaico multivista | Quilt | `quilt` | Imagen única con las N vistas en una cuadrícula. |
| Marco de la mesa | Table frame | — | Diestro, en metros, origen en el centro de la superficie de la mesa, +Y hacia arriba, +Z hacia el operador. |
| Cuadro de manos | Hand frame | `hand_frame` | Una muestra del seguimiento: hasta dos manos de 26 articulaciones. |
| Articulación | Joint | `joints` | Nomenclatura de la extensión de seguimiento de manos de OpenXR. |
| Lateralidad | Handedness | `handedness` | `left` o `right`. |
| Confianza del seguimiento | Tracking confidence | `confidence` | De 0 a 1 por mano. |
| Pérdida de seguimiento | Tracking loss | `tracking_lost` | Motivo de pausa del supervisor. |
| Gesto | Gesture | `gesture_event` | |
| Pinza | Pinch | `pinch` | |
| Agarre | Grab | `grab` | |
| Palma abierta (alto) | Open palm | `open_palm` | |
| Señalar | Point | `point` | |
| Mano plana («hoja») | Flat hand | `flat_hand` | Define un plano. |
| Pinza con dos manos | Two-hand pinch | `two_hand_pinch` | Escalar y rotar. |
| Toque de Midas | Midas touch | — | Problema de que todo movimiento se interprete como orden; se evita con el embrague. |
| Embrague | Clutch | `clutch_pressed` | Pedal que habilita la acción de los gestos mientras está pisado. |
| Pedal auxiliar | Auxiliary pedal | `aux_pressed` | Pulsación corta: herramienta siguiente. Pulsación larga: armar. |
| Parada | Stop | `stop_asserted` | Botón de contacto normalmente cerrado. Pausa de interacción con falla segura; no es una parada de emergencia certificada. |
| Nodo periférico | Peripheral node | `peripheral` | Microcontrolador con pedal de embrague, pedal auxiliar, botón de parada y LED. |
| Latido | Heartbeat | `STATUS`, `HOST_HEARTBEAT` | Tramas periódicas en ambos sentidos del enlace serie. |
| Falla segura | Fail-safe | — | Ante la duda, el sistema adopta el estado seguro. |
| Herramienta | Tool | `tool` | `navigate`, `clip`, `measure`, `annotate`, `retract`, `resect`, `incise`. |
| Herramienta destructiva | Destructive tool | `destructive_tool` | `resect` e `incise`: eliminan tejido simulado. |
| Armado / desarmado | Arming / disarming | `arm_tool`, `disarm_tool`, `tool_armed` | Paso explícito previo a eliminar tejido. |
| Medida | Measurement | `measurement` | `distance`, `wall_thickness`, `distance_to_landmark`, `volume`. |
| Anotación | Annotation | `annotation` | `marker`, `finding`, `region`. |
| Consola del facilitador | Facilitator console | — | Cliente con control del runtime; en v0.1, parte del simulador web. |
| Simulador | Simulator | `simulator/` | Visor web con manos virtuales que sustituye a la mesa. |
| Manos virtuales | Virtual hands | — | Manos generadas con ratón y teclado. |
| Guion de entrada | Input script | `input-script` | Secuencia grabada o escrita de entradas para pruebas y demostraciones. |

### 2.2 Tiempo real y simulación

| Español | Inglés | Identificador | Nota |
|---|---|---|---|
| Borde | Edge | `edge/` | Lo que se ejecuta en la mesa. |
| Runtime | Runtime | `starkpel-runtime`, `starkpel-edge` | Proceso de tiempo real de la mesa. |
| Lazo de paso fijo | Fixed-step loop | — | Bucle que avanza la simulación en pasos de duración constante. |
| Tick | Tick | `tick` | Índice de paso del lazo. |
| Cuadro de escena | Scene frame | `scene_state` | Estado completo que se envía a la salida a la tasa de la pantalla. |
| Estado de escena | Scene state | `scene_state` | |
| Supervisor de seguridad | Safety supervisor | `supervisor` | Máquina de estados que decide si la interacción puede continuar. |
| Estados del supervisor | Supervisor states | `idle`, `ready`, `active`, `degraded`, `paused`, `stopped`, `fault` | En pausa: los gestos no actúan. Detenido: todo congelado. En falla: congelado hasta reiniciar. |
| Motivo del supervisor | Supervisor reason | `supervisor_reason` | Por ejemplo `tracking_lost`, `stop_asserted`, `peripheral_lost`. |
| Sonda de latencia | Latency probe | `latency_stage` | Medición de tiempo de una etapa del lazo. |
| Presupuesto de latencia | Latency budget | `latency_targets` | Objetivo de diseño provisional contra el que se compara la medida. |
| Del movimiento al fotón | Motion-to-photon | — | Latencia de extremo a extremo; no medible sin hardware. |
| Calidad de simulación | Simulation quality | `quality`: `low`, `medium`, `high` | Nivel que el supervisor puede bajar. |
| Degradación | Degradation | `degraded`, `quality_degraded` | |
| Modelo de tejido | Tissue model | — | *Plugin* de simulación tras una interfaz. |
| XPBD | Extended position-based dynamics | — | Método de simulación del MVP, sobre malla tetraédrica. |
| *Compliance* | Compliance | `distance_compliance`, `volume_compliance` | Inversa de la rigidez de una restricción (de distancia o de volumen). Los valores del MVP no están validados. |
| Malla tetraédrica | Tetrahedral mesh | `sim_region` | |
| Región simulable | Simulation region | `sim_region` | Parte del modelo que se vuelve deformable en modo ensayo. |
| Fase de reposo | Rest phase | `rest_phase_index` | Fase única a la que corresponde la malla. |
| Eliminación de elementos | Element deletion | — | Técnica de corte: se eliminan los tetraedros alcanzados. |
| Versión de topología | Topology version | `topology_version` | Cambia cada vez que se elimina tejido. |
| Reproducción del ciclo | Playback | `playback` | Avance del movimiento grabado del órgano en modo función. |
| Reproducción de una sesión | Replay | `replay` | Reinyección de las entradas de un registro para verificar los hashes de estado. No confundir con la reproducción del ciclo. |
| Determinismo | Determinism | — | Mismas entradas, mismo binario y misma arquitectura dan los mismos hashes de estado. |
| Hash de estado | State hash | `state_hash` | SHA-256 de las posiciones de las partículas y del mapa de tetraedros eliminados. |
| Registro de sesión | Session log | `session-log-record` | Archivo JSON Lines solo-anexar con cadena de hashes. |
| Cadena de hashes | Hash chain | `prev` | Cada registro lleva el hash del anterior. |
| Toma | Recording (take) | `start_recording`, `stop_recording` | Tramo con nombre dentro del registro; el registro de sesión se escribe siempre. |
| Instantánea | Snapshot | `snapshot` | Estado guardado del ensayo en la ranura `a` o `b`. |
| Deshacer | Undo | `undo` | No existe rehacer. |
| Reiniciar | Reset | `reset` | Ámbitos `view`, `rehearsal` y `all`. |
| Aviso | Warning | `warning` | Condición que la interfaz muestra durante la sesión. |

### 2.3 Casos, paquetes y firma

| Español | Inglés | Identificador | Nota |
|---|---|---|---|
| Caso | Case | `case_id`, `case_version` | Unidad de preparación, aprobación y ensayo. |
| Paquete de caso | Case bundle | `bundle_format` | `manifest.json`, `manifest.sig` y blobs binarios. |
| Manifiesto | Manifest | `manifest.json` | Describe el contenido del paquete y lleva el SHA-256 de cada blob. |
| Hash del manifiesto | Manifest hash | `manifest_sha256` | Identifica de forma exacta una versión del paquete. |
| Blob | Blob | `blobs` | Arreglo binario *little-endian*. |
| Firma separada | Detached signature | `manifest.sig` | Firma Ed25519 sobre los bytes exactos del manifiesto. |
| Clave de firma de paquetes | Bundle signing key | `key_id` | La privada nunca llega a la nube. |
| Desidentificación | De-identification | `deidentify` | Se hace dentro del hospital. No garantiza la anonimización. |
| Constancia de desidentificación | De-identification attestation | `deid_attestation` | Documento que declara qué se hizo y sus límites. |
| Anotaciones quemadas | Burned-in annotations | `burned_in_annotations` | Texto incrustado en los píxeles de una imagen. |
| Estados del caso | Case states | `draft`, `deidentified`, `modeled`, `qc_passed`, `clinically_approved`, `published`, `archived`, `withdrawn` | |
| Cuatro ojos | Four-eyes principle | — | Quien sube el paquete no hace su control de calidad. |
| Publicar un caso | Publish a case | `published` | Asignarlo a mesas mediante la sombra deseada. |
| Boleto de ensayo | Rehearsal ticket | `rehearsal-ticket` | Autorización firmada, con vencimiento, para un dispositivo, un caso y unos usuarios; la mesa la verifica sin conexión. |
| Sobre firmado | Signed envelope | `signed-envelope` | `payload`, `sig`, `key_id`. |
| Usuarios autorizados | Authorized users | `authorized_users` | Identificadores opacos y rol. |
| Permiso de sesión | Session permit | `no_session_permit` (motivo cuando falta) | Resultado de verificar el boleto en la mesa. |

### 2.4 Nube, flota y mensajería

| Español | Inglés | Identificador | Nota |
|---|---|---|---|
| Plano de control | Control plane | `cloud/control-plane/` | Servicio de la nube. |
| *Tenant* (hospital) | Tenant | `tenant_id` | Unidad de aislamiento de datos. |
| Roles | Roles | `surgeon`, `imaging_specialist`, `case_engineer`, `tenant_admin`, `device`, `platform_admin` | |
| Alta de un dispositivo | Enrollment | — | Token de un solo uso y solicitud de firma de certificado. |
| Solicitud de firma de certificado | Certificate signing request | CSR | |
| Autoridad de certificación de dispositivos | Device certificate authority | — | Una por *tenant*. |
| Sombra del dispositivo | Device shadow | `state/desired`, `state/reported` | Documento de estado deseado y reportado, con versión. |
| Presencia | Presence | `presence` | `online` u `offline`, con *Last Will*. |
| Telemetría | Telemetry | `telemetry/metrics`, `telemetry/latency` | |
| Evento | Event | `events` | Sesión iniciada o terminada y alarmas. |
| Alarma | Alarm | `alarm` | Evento de la mesa con código, severidad y estado. |
| Alerta | Alert | — | Condición que la nube abre y cierra a partir de la telemetría. |
| Comando remoto | Remote command | `cmd/req`, `cmd/res` | `ping`, `sync_cases`, `run_self_test`, `collect_diagnostics`, `start_ota`. |
| Puente MQTT | MQTT bridge | — | Proceso de la nube que une el *broker* con el plano de control. |
| Tabla de salida | Outbox | — | Publicaciones pendientes hacia las mesas. |
| Almacenar y reenviar | Store and forward | — | Cola local persistente para cuando no hay conexión. |
| Almacén direccionado por contenido | Content-addressed store | — | Los paquetes se guardan bajo su hash. |
| Actualización remota | Over-the-air update (OTA) | `ota_state`, `ota-manifest` | Con instalador simulado en v0.1. |
| Reversión | Rollback | `rolled_back` | |
| Autoverificación | Self-test | `run_self_test` | |
| Auditoría | Audit log | — | Registro solo-anexar con cadena de hashes por *tenant*. |
| Retención | Retention | — | Plazo de conservación de los datos. |
| Idempotencia | Idempotency | `cmd_id` | Repetir una orden no repite su efecto. |

### 2.5 Abreviaturas

| Abreviatura | Significado |
|---|---|
| 4D | 3D más tiempo: movimiento grabado y respuesta simulada del tejido |
| ACL | Lista de control de acceso |
| CA | Autoridad de certificación |
| COBS | *Consistent Overhead Byte Stuffing*, entramado del enlace serie |
| CRC | Código de redundancia cíclica; el enlace usa CRC-16/CCITT-FALSE |
| CSR | Solicitud de firma de certificado |
| H1 … H6 | Hipótesis de riesgo del proyecto ([00, sección 6](00-contexto-y-alcance.md)) |
| HAL | Capa de abstracción de hardware |
| HUD | Indicadores superpuestos a la escena |
| JWT | Token web en formato JSON |
| LWT | *Last Will and Testament* de MQTT |
| mTLS | TLS con autenticación mutua |
| MVP | Producto mínimo viable; aquí, la versión v0.1 |
| OIDC | OpenID Connect |
| OTA | Actualización remota |
| QoS | Calidad de servicio de MQTT |
| RC-xx | Regla de seguridad clínica ([03, sección 7](03-consideraciones-clinicas.md)) |
| RM | Resonancia magnética |
| RNF-xx | Requisito no funcional ([02](02-requisitos-no-funcionales.md)) |
| SC-nn | Supuesto clínico por validar ([03, sección 9](03-consideraciones-clinicas.md)) |
| SDK | Kit de desarrollo de un fabricante |
| TC | Tomografía computarizada |
| UC-xx | Caso de uso ([01](01-casos-de-uso.md)) |
| VI | Ventrículo izquierdo |
