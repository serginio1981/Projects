# 11 · Trazabilidad

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

Matriz que enlaza cada caso de uso con sus reglas clínicas y de datos (RC), sus requisitos no
funcionales (RNF), los componentes que lo realizan y las pruebas **planificadas** que deberán
demostrarlo.

## Cómo leer este documento

- **Estado tras la integración** (sección 2, una celda por caso de uso). Valores:
  «Implementado y probado» cita el paso de `make demo` (`tools/e2e/run_demo.py`) que lo
  demuestra con aserciones explícitas; «Parcial» dice qué falta; «Diseñado, no construido» marca
  lo que no tiene código en v0.1. Ante la duda se eligió «Parcial». Los pasos de `make demo` son
  los de `tools/e2e/README.md`; su salida real está en el informe `e2e-report.json` que la
  demostración escribe fuera del repositorio.
- **Las demás tablas dicen «No auditado».** Las pruebas `PT-` siguen siendo un plan de la etapa
  de diseño: cada componente tiene su batería (véase el README de la raíz y `make test`), pero la
  integración no comprobó prueba por prueba que esas baterías cubren lo que cada `PT-` describe.
  Lo mismo vale para los índices de RNF, RC e invariantes. Solo PT-E2E-01 se marca como probada.
- Los identificadores UC, RNF y RC son los de [01](01-casos-de-uso.md),
  [02](02-requisitos-no-funcionales.md) y [03](03-consideraciones-clinicas.md). Las columnas RC y
  RNF de la sección 2 reproducen las de cada ficha de `casos-de-uso/`; un guion comprobó la
  coincidencia al generar este archivo.
- Las pruebas llevan un identificador `PT-` (prueba planificada) propio de este documento. Cada una
  agrupa varias comprobaciones de un componente; el nombre real de cada prueba lo fija el
  componente.
- Los nombres de crate abrevian `edge/crates/<nombre>`.

## 1. Catálogo de pruebas planificadas

| Id | Componente | Qué deberá comprobar | Estado |
|---|---|---|---|
| PT-CON-01 | `contracts/` | Cada ejemplo válido valida y cada ejemplo inválido falla contra su esquema | No auditado |
| PT-CON-02 | `contracts/` | Los vectores compartidos (CRC, COBS, tramas, sobre firmado, cadena del registro, `state_hash`, tramas binarias) se reproducen en cada componente que los consume | No auditado |
| PT-PIP-01 | `cloud/pipeline/` | Fantoma: determinismo byte a byte; malla tetraédrica válida y conforme; topología constante entre fases; periodicidad; marcas dentro del modelo | No auditado |
| PT-PIP-02 | `cloud/pipeline/` | Paquete: el manifiesto valida contra el contrato; *hashes* y tamaños; verificación independiente; detección de manipulación de blob, manifiesto, firma y clave | No auditado |
| PT-PIP-03 | `cloud/pipeline/` | Desidentificación con DICOM generados en la prueba: atributos identificadores eliminados, identificadores remapeados de forma consistente, rechazo de anotaciones quemadas declaradas, constancia válida, entrada intacta, ningún valor identificador en la salida | No auditado |
| PT-PIP-04 | `cloud/pipeline/` | Plantilla de procedimiento: valida contra su esquema; `clinically_validated` distinto de falso no valida; umbrales rotulados como demostración | No auditado |
| PT-PIP-05 | `cloud/pipeline/` | Línea de órdenes: prueba de humo de cada subcomando; `segment` termina con error y su mensaje | No auditado |
| PT-CP-01 | `cloud/control-plane/` | Autenticación: token sin firma, algoritmo `none`, confusión de algoritmo, vencido, emisor o audiencia erróneos, clave desconocida | No auditado |
| PT-CP-02 | `cloud/control-plane/` | Aislamiento: para cada endpoint con recurso, un usuario de otro *tenant* obtiene 404 y no hay efecto | No auditado |
| PT-CP-03 | `cloud/control-plane/` | Matriz de permisos: cada rol contra cada endpoint; ningún endpoint sin regla | No auditado |
| PT-CP-04 | `cloud/control-plane/` | Máquina de estados del caso: transiciones válidas e inválidas; cuatro ojos por persona; un paquete nuevo invalida calidad y aprobación; retirada con motivo | No auditado |
| PT-CP-05 | `cloud/control-plane/` | Subida de paquete: aceptación; rechazo por firma, clave revocada o ajena, blob alterado, esquema, constancia ausente, rutas hostiles y tamaño | No auditado |
| PT-CP-06 | `cloud/control-plane/` | Almacenamiento: las dos implementaciones contra la misma batería | No auditado |
| PT-CP-07 | `cloud/control-plane/` | Auditoría: la cadena verifica; alterar una fila se detecta; las lecturas de casos y sesiones dejan fila | No auditado |
| PT-CP-08 | `cloud/control-plane/` | Idempotencia, paginación por cursor y bloqueo optimista | No auditado |
| PT-CP-09 | `cloud/control-plane/` | Alta: token de un solo uso; token vencido; clave débil o sujeto manipulado; el certificado encadena con la CA del *tenant* y no con otra; mesa revocada | No auditado |
| PT-CP-10 | `cloud/control-plane/` | Sombra y publicación: no se publica un caso sin aprobar ni ajeno; `desired.version` crece; retirar un caso lo quita de todas las sombras | No auditado |
| PT-CP-11 | `cloud/control-plane/` | Boletos: verificación con la clave pública según el contrato; ventana acotada; usuarios del *tenant*; revocación | No auditado |
| PT-CP-12 | `cloud/control-plane/` | Sesiones: registro válido, cadena rota, registro truncado, mesa de otro *tenant*, discrepancia con el ancla; el resumen del plan refleja lo registrado | No auditado |
| PT-CP-13 | `cloud/control-plane/` | Telemetría y alertas: apertura y cierre con secuencias simuladas y reloj inyectado | No auditado |
| PT-CP-14 | `cloud/control-plane/` | Puente con un *broker* embebido: presencia y *Last Will*, `reported`, telemetría, comando y respuesta, `desired` retenido, identidad falsificada descartada, duplicados, reenvío desde la tabla de salida | No auditado |
| PT-CP-15 | `cloud/control-plane/` | Comandos: ciclo de vida y vencimiento; registro de un manifiesto de actualización | No auditado |
| PT-CP-16 | `cloud/control-plane/` | Eliminación: borrado lógico inmediato y físico en el almacén; constancia sin contenido | No auditado |
| PT-CP-17 | `cloud/control-plane/` | Claves de firma: registro, revocación, rechazo de claves mal formadas; no existe ruta que acepte una clave privada | No auditado |
| PT-CP-18 | `cloud/control-plane/` | *Tenants*: alta por `platform_admin`; `platform_admin` no lee casos, sesiones ni auditoría | No auditado |
| PT-CP-19 | `cloud/control-plane/` | Migración sobre base vacía igual a los modelos; el OpenAPI exportado está al día; comprobaciones de vida y disponibilidad | No auditado |
| PT-COR-01 | `starkpel-core` | Primitivas: vectores de firma y sobre firmado, cadena del registro de sesión (íntegra, alterada, truncada) y `state_hash` | No auditado |
| PT-SCE-01 | `starkpel-scene` | Carga del paquete: los nueve pasos de verificación, cada uno con su código; prueba cruzada con el paquete de referencia del pipeline | No auditado |
| PT-SCE-02 | `starkpel-scene` | Reproducción 4D, plano de corte, medidas y anotaciones en coordenadas del caso | No auditado |
| PT-SIM-01 | `starkpel-sim` | XPBD: misma secuencia de llamadas, mismo `state_hash`; agarre; resección e incisión eliminan los elementos esperados; divergencia detectada y estado restaurado | No auditado |
| PT-SIM-02 | `starkpel-sim` | Medición del tiempo de paso por nivel de calidad, rotulada como medida en el entorno de construcción | No auditado |
| PT-GES-01 | `starkpel-gesture` | Reconocedores con los vectores de poses compartidos; compuerta de confianza; histéresis; filtro | No auditado |
| PT-GES-02 | `starkpel-gesture` | Máquina de interacción: embrague, cancelación al perder el seguimiento, inicio de gesto nuevo para reanudar, escala de movimiento | No auditado |
| PT-LF-01 | `starkpel-lightfield` | Geometría multivista: cámaras de eje desplazado y disposición del mosaico a partir de la descripción de vistas | No auditado |
| PT-HID-01 | `starkpel-hid` | Enlace: vectores de COBS, CRC y tramas; pérdida tras 100 ms lleva al estado seguro; contadores de rechazo | No auditado |
| PT-FW-01 | `firmware/pedal-node/` | Firmware en *host*: antirrebote, parada con falla segura, latido y `host_timeout`, LED, tramas contra los vectores; prueba cruzada con `starkpel-hid` | No auditado |
| PT-AGT-01 | `starkpel-agent` | Sombra: versión antigua ignorada; inválida no cambia nada e informa; miembros desconocidos listados; persistencia tras reinicio | No auditado |
| PT-AGT-02 | `starkpel-agent` | Sincronización de casos: descarga, verificación, incorporación atómica, códigos de fallo, eliminación, caso en uso | No auditado |
| PT-AGT-03 | `starkpel-agent` | Boletos y permiso de sesión: códigos de aceptación, ventana, revocación, caso retirado, reloj no fiable | No auditado |
| PT-AGT-04 | `starkpel-agent` | Almacenar y reenviar: orden, descarte de telemetría antigua, eventos nunca descartados, reconexión con retroceso, vaciado | No auditado |
| PT-AGT-05 | `starkpel-agent` | Comandos: idempotencia por `cmd_id`, vencimiento, nombre desconocido, autoverificación, diagnóstico sin datos de casos ni de sesiones | No auditado |
| PT-AGT-06 | `starkpel-agent` | Actualización: máquina de estados con instalador simulado e inyección de fallos; rechazo con sesión activa | No auditado |
| PT-AGT-07 | `starkpel-agent` | Alta en el lado de la mesa: generación de clave y solicitud, guardado de identidad, token de dispositivo | No auditado |
| PT-AGT-08 | `starkpel-agent` | Subida de sesiones: reintento, idempotencia, conservación hasta la confirmación | No auditado |
| PT-RT-01 | `starkpel-runtime` | Lazo de paso fijo y orden del tick; grabar y reproducir da los mismos `state_hash`; la sesión transcurre igual sin *broker* | No auditado |
| PT-RT-02 | `starkpel-runtime` | Supervisor: cada condición lleva a su estado; precedencia; nada se reanuda solo; desarmado; registro de cada transición | No auditado |
| PT-RT-03 | `starkpel-runtime` | Sondas: percentiles contra un cálculo exacto; política de degradación y recuperación de calidad | No auditado |
| PT-RT-04 | `starkpel-runtime` | WebSocket: saludo, precondiciones y códigos de rechazo de cada orden, tramas binarias contra los vectores, cliente lento que no frena el lazo, mensajes inválidos, escucha en bucle local | No auditado |
| PT-RT-05 | `starkpel-runtime` | Ciclo de la sesión: precondiciones de inicio, plan inicial y final, cierre, traspaso de operador | No auditado |
| PT-RT-06 | `starkpel-runtime` | Grabador: cadena correcta; fallo de escritura lleva a falla; registro íntegro e incompleto tras matar el proceso | No auditado |
| PT-RT-07 | `starkpel-runtime` | Pedal auxiliar: pulsación corta y larga; ciclo de herramientas; armado y desarmado con sus causas | No auditado |
| PT-RT-08 | `starkpel-runtime` | Grosor residual, avisos por umbral y eventos de riesgo; bloqueo hasta `acknowledge_risk` | No auditado |
| PT-RT-09 | `starkpel-runtime` | Deshacer, reiniciar e instantáneas para comparar alternativas | No auditado |
| PT-RT-10 | `starkpel-runtime` | El hilo del lazo no reserva memoria ni bloquea durante un tick | No auditado |
| PT-WEB-01 | `simulator/` | Decodificación del protocolo y de las tramas binarias; manos virtuales; claves de internacionalización completas en los dos idiomas | No auditado |
| PT-DEP-01 | `deploy/` | Los YAML se analizan sin error y sin claves duplicadas; validación estructural de los manifiestos; búsqueda de secretos. **Sin ejecución** | No auditado |
| PT-E2E-01 | `tools/e2e/` | Rebanada MVP de extremo a extremo con aserciones: fantoma, paquete, registro, aprobación, publicación, boleto, sesión por guion de entrada, subida, resumen del plan y reproducción verificada | Implementado y probado (`make demo`) |

## 2. Matriz por caso de uso

| Caso de uso | Prioridad | Reglas RC | Requisitos RNF | Componentes | Pruebas planificadas | Estado |
|---|---|---|---|---|---|---|
| UC-01 · Definir una plantilla de procedimiento | MVP v0.1 | RC-30, RC-40, RC-45 | RNF-60, RNF-63, RNF-66 | `contracts/`, `cloud/pipeline/`, `starkpel-scene`, `starkpel-runtime`, `simulator/` | PT-PIP-04, PT-CON-01, PT-SCE-01 | Parcial: la plantilla viaja embebida en el paquete del fantoma; solo baterías de componente, no auditadas para este caso; no se ejercita en `make demo` |
| UC-02 · Desidentificar un estudio dentro del hospital | MVP v0.1 | RC-15, RC-20, RC-40 | RNF-22, RNF-24, RNF-26, RNF-29 | `cloud/pipeline/`, `contracts/` | PT-PIP-03 | Parcial: herramienta del pipeline sin modelo a partir de imagen real; solo baterías de componente, no auditadas para este caso; no se ejercita en `make demo` |
| UC-03 · Generar el fantoma sintético 4D | MVP v0.1 | RC-02, RC-20, RC-41, RC-45 | RNF-29, RNF-60, RNF-64 | `cloud/pipeline/`, `contracts/` | PT-PIP-01, PT-SCE-01 | Implementado y probado (`make demo` paso 6 (fantoma con el `case_id` del registro, paquete y verificación); batería de `cloud/pipeline`) |
| UC-04 · Empaquetar, firmar y registrar un paquete de caso | MVP v0.1 | RC-15, RC-20, RC-21, RC-25 | RNF-11, RNF-13, RNF-16, RNF-17, RNF-22, RNF-23, RNF-64, RNF-66 | `cloud/pipeline/`, `cloud/control-plane/`, `contracts/` | PT-PIP-02, PT-CP-05, PT-CP-04, PT-CP-07 | Implementado y probado (`make demo` pasos 6, 7 y 16 (firma, subida, rechazo de un byte alterado en la nube y en la mesa)) |
| UC-05 · Controlar la calidad del modelo | MVP v0.1 | RC-21, RC-25 | RNF-13, RNF-14, RNF-18, RNF-27 | `cloud/control-plane/`, `cloud/pipeline/`, `simulator/`, `starkpel-runtime` | PT-CP-04, PT-CP-03 | Parcial: la demostración registra el resultado del control por API con otra persona; la revisión visual del modelo no se ejercita |
| UC-06 · Aprobar clínicamente el modelo | MVP v0.1 | RC-11, RC-21, RC-25, RC-30, RC-40, RC-45 | RNF-14, RNF-18, RNF-25, RNF-27 | `cloud/control-plane/`, `simulator/`, `starkpel-runtime` | PT-CP-04, PT-CP-03, PT-CP-07 | Parcial: la demostración registra la aprobación por API; la revisión del modelo por el cirujano no se ejercita |
| UC-07 · Publicar el caso y asignarlo a mesas | MVP v0.1 | RC-10, RC-21, RC-24 | RNF-11, RNF-15, RNF-33, RNF-35, RNF-44 | `cloud/control-plane/`, `starkpel-agent`, `starkpel-scene`, `contracts/` | PT-CP-10, PT-CP-14, PT-AGT-02 | Implementado y probado (`make demo` pasos 8 y 9 (publicación, descarga y verificación por el agente, sombra `synced`)) |
| UC-08 · Emitir y revocar boletos de ensayo | MVP v0.1 | RC-10, RC-24 | RNF-16 a RNF-18, RNF-25, RNF-45 | `cloud/control-plane/`, `starkpel-agent`, `contracts/` | PT-CP-11, PT-AGT-03 | Parcial: emisión probada en `make demo` paso 10 (boleto válido y boleto que vence en la mesa); revocación: solo baterías de componente, no auditadas para este caso; no se ejercita en `make demo` |
| UC-09 · Retirar un caso aprobado o publicado | MVP v0.1 | RC-21, RC-24 | RNF-18, RNF-33, RNF-35, RNF-45 | `cloud/control-plane/`, `starkpel-agent`, `contracts/` | PT-CP-04, PT-CP-10, PT-AGT-03 | Parcial: solo baterías de componente, no auditadas para este caso; no se ejercita en `make demo` |
| UC-10 · Iniciar una sesión de ensayo | MVP v0.1 | RC-01, RC-02, RC-10 a RC-13, RC-15, RC-23, RC-40, RC-56 | RNF-11, RNF-16, RNF-40, RNF-45, RNF-53, RNF-74, RNF-77 | `starkpel-runtime`, `starkpel-agent`, `starkpel-scene`, `simulator/`, `contracts/` | PT-RT-05, PT-AGT-03, PT-RT-04 | Implementado y probado (`make demo` paso 10 (permiso por boleto, confirmación de identidad, operador, inicio; boleto vencido rechazado)) |
| UC-11 · Explorar la anatomía en modo función | MVP v0.1 | RC-01 a RC-06, RC-30, RC-47, RC-50 | RNF-01, RNF-02, RNF-04, RNF-70, RNF-71, RNF-74 | `starkpel-runtime`, `starkpel-gesture`, `starkpel-scene`, `starkpel-lightfield`, `simulator/` | PT-SCE-02, PT-GES-01, PT-LF-01, PT-RT-01, PT-WEB-01 | Parcial: modo función y reproducción 4D en `make demo` paso 10 con manos sintéticas y visor web (paso 15); sin pantalla de campo de luz ni sensor real |
| UC-12 · Medir y anotar | MVP v0.1 | RC-15, RC-22, RC-30, RC-42 a RC-45, RC-48, RC-58 | RNF-25, RNF-53, RNF-71, RNF-75 | `starkpel-runtime`, `starkpel-gesture`, `starkpel-scene`, `simulator/`, `contracts/` | PT-SCE-02, PT-RT-04 | Parcial: medida de distancia y grosor residual en `make demo` pasos 10, 11 y 13; anotaciones no se ejercitan |
| UC-13 · Cambiar de modo y de herramienta, y armar una herramienta destructiva | MVP v0.1 | RC-03, RC-05, RC-07, RC-47, RC-51, RC-52, RC-57 | RNF-63, RNF-72 a RNF-74 | `starkpel-runtime`, `starkpel-gesture`, `starkpel-hid`, `firmware/pedal-node/`, `simulator/` | PT-RT-07, PT-RT-02, PT-HID-01 | Parcial: modo, herramienta y armado por orden en `make demo` paso 10, embrague desde el nodo simulado; ciclo de herramientas con el pedal auxiliar no se ejercita |
| UC-14 · Retraer tejido | MVP v0.1 | RC-07, RC-30, RC-50, RC-54, RC-55 | RNF-01, RNF-02, RNF-07, RNF-62, RNF-70, RNF-75 | `starkpel-runtime`, `starkpel-sim`, `starkpel-gesture`, `simulator/` | PT-SIM-01, PT-GES-02, PT-RT-01 | Parcial: el guion de `make demo` hace la retracción con pinza, pero ninguna aserción comprueba el desplazamiento del tejido |
| UC-15 · Resecar o incidir tejido | MVP v0.1 | RC-07, RC-30, RC-43, RC-45, RC-46, RC-50 a RC-53, RC-58 | RNF-01, RNF-02, RNF-07, RNF-62, RNF-72, RNF-73, RNF-75, RNF-79 | `starkpel-runtime`, `starkpel-sim`, `starkpel-gesture`, `starkpel-scene`, `simulator/` | PT-SIM-01, PT-RT-08, PT-RT-07 | Parcial: resección comprobada en `make demo` pasos 11 y 13 (volumen retirado en registro y resumen); incisión no se ejercita |
| UC-16 · Deshacer, reiniciar y comparar alternativas | MVP v0.1 | RC-23, RC-30, RC-42, RC-52 | RNF-07, RNF-53, RNF-76 | `starkpel-runtime`, `starkpel-sim`, `starkpel-scene`, `simulator/` | PT-RT-09, PT-SIM-01 | Parcial: solo baterías de componente, no auditadas para este caso; no se ejercita en `make demo` |
| UC-17 · Pausar, detener y reanudar por seguridad | MVP v0.1 | RC-03, RC-52, RC-54, RC-55, RC-59 | RNF-08 a RNF-10, RNF-20, RNF-36, RNF-42, RNF-56 | `starkpel-runtime`, `starkpel-hid`, `starkpel-gesture`, `starkpel-sim`, `firmware/pedal-node/`, `simulator/` | PT-RT-02, PT-HID-01, PT-FW-01, PT-GES-02 | Parcial: parada desde el nodo simulado, pulsada con el embrague aún pisado en mitad de un corte, que congela la simulación (sin tetraedros retirados ni cambios de estado durante la parada) y reanudación en `make demo` paso 11; el paso 17 ejecuta el mismo guion sin la parada y comprueba que entonces sí se retira tejido en esa ventana; pausa por gesto, pérdida de seguimiento y pérdida del periférico: solo baterías de componente, no auditadas para este caso; no se ejercita en `make demo` |
| UC-18 · Traspasar el control a otro operador | MVP v0.1 | RC-05, RC-52, RC-56 | RNF-25, RNF-53, RNF-74 | `starkpel-runtime`, `simulator/`, `contracts/` | PT-RT-05, PT-RT-02 | Parcial: solo baterías de componente, no auditadas para este caso; no se ejercita en `make demo` |
| UC-19 · Cerrar la sesión y registrar el plan final | MVP v0.1 | RC-13 a RC-15, RC-23 | RNF-40 a RNF-42, RNF-53 | `starkpel-runtime`, `starkpel-agent`, `simulator/`, `contracts/` | PT-RT-05, PT-RT-06, PT-AGT-08 | Implementado y probado (`make demo` pasos 10, 11 y 13 (`end_session`, plan inicial y final, registro completo, resumen del plan)) |
| UC-20 · Dar de alta una mesa | MVP v0.1 | — | RNF-13, RNF-15, RNF-17, RNF-18, RNF-21 | `cloud/control-plane/`, `starkpel-agent`, `deploy/` | PT-CP-09, PT-AGT-07 | Parcial: alta probada en `make demo` paso 8 con la CSR de `starkpel-edge keys csr`, pero hecha por la demostración: el cliente de alta del agente no es compatible con la API y el agente no canjea la aserción por el token de dispositivo |
| UC-21 · Arrancar la mesa y autoverificarla | MVP v0.1 | RC-10, RC-55 | RNF-11, RNF-34, RNF-36, RNF-40, RNF-42, RNF-55, RNF-61 | `starkpel-runtime`, `starkpel-agent`, `starkpel-scene`, `starkpel-hid`, `firmware/pedal-node/` | PT-AGT-05, PT-RT-04, PT-SCE-01 | Parcial: la demostración arranca la mesa y espera `ready`; `selftest` no se ejecuta en `make demo` |
| UC-22 · Calibrar el sensor de manos y verificar la latencia de extremo a extremo | Posterior | RC-48 | RNF-03, RNF-61, RNF-75 | `starkpel-runtime`, `contracts/` | Ninguna en v0.1 | Diseñado, no construido: requiere hardware; no hay prueba en v0.1 |
| UC-23 · Conectar y supervisar el nodo periférico | MVP v0.1 | RC-50, RC-55 | RNF-09, RNF-10, RNF-20, RNF-54, RNF-61, RNF-64 | `firmware/pedal-node/`, `starkpel-hid`, `starkpel-runtime`, `contracts/` | PT-FW-01, PT-HID-01, PT-CON-02 | Parcial: firmware en *host* (`pedal-node-sim`) por TCP con embrague y parada en el registro en `make demo` pasos 10 y 11; la pérdida del enlace: solo baterías de componente, no auditadas para este caso; no se ejercita en `make demo` |
| UC-24 · Sincronizar configuración, casos y boletos mediante la sombra | MVP v0.1 | RC-10, RC-21, RC-24 | RNF-11, RNF-15, RNF-16, RNF-42, RNF-44 a RNF-46, RNF-66 | `starkpel-agent`, `starkpel-scene`, `starkpel-runtime`, `cloud/control-plane/`, `contracts/` | PT-AGT-01, PT-AGT-02, PT-AGT-03, PT-CP-10, PT-CP-14 | Implementado y probado (`make demo` pasos 9 y 10 (caso `synced`, boletos `accepted` en `reported`, `desired` aplicado)) |
| UC-25 · Operar sin conexión y reconciliar al reconectar | MVP v0.1 | RC-10, RC-23, RC-24 | RNF-05, RNF-40 a RNF-43, RNF-45, RNF-46 | `starkpel-agent`, `starkpel-runtime`, `cloud/control-plane/` | PT-AGT-04, PT-AGT-08, PT-CP-14, PT-RT-01 | Parcial: solo baterías de componente, no auditadas para este caso; no se ejercita en `make demo` |
| UC-26 · Supervisar la salud y la latencia de la flota | MVP v0.1 | — | RNF-02, RNF-04, RNF-13, RNF-15, RNF-33, RNF-50 a RNF-52, RNF-54 | `starkpel-agent`, `starkpel-runtime`, `cloud/control-plane/`, `contracts/` | PT-CP-13, PT-CP-14, PT-RT-03 | Parcial: presencia y telemetría de latencia en el plano de control en `make demo` paso 14; alertas: solo baterías de componente, no auditadas para este caso; no se ejercita en `make demo` |
| UC-27 · Ejecutar un comando remoto | MVP v0.1 | — | RNF-15, RNF-18, RNF-26, RNF-46 | `cloud/control-plane/`, `starkpel-agent`, `starkpel-runtime`, `contracts/` | PT-CP-15, PT-AGT-05 | Parcial: solo baterías de componente, no auditadas para este caso; no se ejercita en `make demo` |
| UC-28 · Actualizar el software de la mesa | MVP v0.1 | — | RNF-16, RNF-46, RNF-47, RNF-66 | `starkpel-agent`, `cloud/control-plane/`, `contracts/` | PT-AGT-06, PT-CP-15 | Parcial: instalador simulado; solo baterías de componente, no auditadas para este caso; no se ejercita en `make demo` |
| UC-29 · Renovar, suspender o dar de baja una mesa | MVP v0.1 | RC-24 | RNF-15, RNF-17, RNF-18, RNF-28, RNF-45 | `cloud/control-plane/`, `starkpel-agent`, `deploy/` | PT-CP-09, PT-CP-11 | Parcial: solo baterías de componente, no auditadas para este caso; no se ejercita en `make demo` |
| UC-30 · Administrar los roles de los usuarios del tenant | MVP v0.1 | RC-25 | RNF-12 a RNF-14, RNF-25 | `cloud/control-plane/`, `deploy/` | PT-CP-01, PT-CP-02, PT-CP-03 | Parcial: los roles vienen del token; la demostración comprueba los cuatro ojos y la negativa entre *tenants*, no la administración de roles |
| UC-31 · Recibir, verificar e indexar un registro de sesión | MVP v0.1 | RC-14, RC-15, RC-22 a RC-24 | RNF-13, RNF-15, RNF-18, RNF-27, RNF-42, RNF-53, RNF-64 | `cloud/control-plane/`, `starkpel-agent`, `contracts/` | PT-CP-12, PT-AGT-08 | Implementado y probado (`make demo` paso 13 (subida, cadena `complete`, estado `verified` con el ancla `session_ended` coincidente)) |
| UC-32 · Consultar las sesiones y el resumen del plan | MVP v0.1 | RC-01, RC-02, RC-07, RC-14, RC-15, RC-30 | RNF-13, RNF-14, RNF-27, RNF-32 | `cloud/control-plane/`, `contracts/` | PT-CP-12, PT-CP-07 | Implementado y probado (`make demo` paso 13 (resumen del plan con volumen retirado, medidas, plan inicial y final, parada contada)) |
| UC-33 · Reproducir y verificar una sesión grabada | MVP v0.1 | RC-22, RC-23 | RNF-07, RNF-42, RNF-53, RNF-62, RNF-64 | `starkpel-runtime`, `starkpel-core`, `starkpel-sim`, `starkpel-scene`, `tools/e2e/`, `contracts/` | PT-RT-01, PT-COR-01, PT-E2E-01 | Implementado y probado (`make demo` pasos 12 y 18 (`starkpel-edge replay` reproduce todos los `state_hash` de la sesión en vivo y de la ejecución sin cabeza)) |
| UC-34 · Consultar y verificar la auditoría | MVP v0.1 | RC-21, RC-25 | RNF-13, RNF-14, RNF-18, RNF-27 | `cloud/control-plane/` | PT-CP-07 | Parcial: solo baterías de componente, no auditadas para este caso; no se ejercita en `make demo` |
| UC-35 · Eliminar datos y aplicar la retención | MVP v0.1 | RC-15, RC-24 | RNF-13, RNF-18, RNF-25, RNF-28 | `cloud/control-plane/`, `starkpel-agent` | PT-CP-16, PT-AGT-02 | Parcial: solo baterías de componente, no auditadas para este caso; no se ejercita en `make demo` |
| UC-36 · Administrar las claves de firma del tenant | MVP v0.1 | RC-10, RC-21 | RNF-11, RNF-16 a RNF-18, RNF-21 | `cloud/pipeline/`, `cloud/control-plane/`, `starkpel-agent`, `contracts/` | PT-CP-17, PT-PIP-02 | Parcial: registro de la clave en `make demo` paso 6 y rechazo de lo alterado (paso 16); revocación: solo baterías de componente, no auditadas para este caso; no se ejercita en `make demo` |
| UC-37 · Dar de alta y de baja un tenant | MVP v0.1 | RC-15 | RNF-13, RNF-14, RNF-17, RNF-18 | `cloud/control-plane/` | PT-CP-18 | Implementado y probado (`make demo` paso 5 (alta de dos *tenants* por `platform_admin`); la baja no es de v0.1) |
| UC-38 · Extraer los datos para evaluar las hipótesis | Posterior | RC-14, RC-15, RC-30, RC-48 | RNF-13, RNF-25, RNF-27, RNF-53 | `cloud/control-plane/`, `tools/e2e/` | PT-E2E-01 | Diseñado, no construido: exportación posterior; los datos existen en los registros de sesión |

Notas:

- **UC-22** requiere hardware: no tiene prueba en v0.1. PT-RT-03 cubre solo el tramo de software
  de la latencia.
- **UC-38** es posterior como exportación consolidada; PT-E2E-01 solo demuestra que los datos
  existen en los registros.
- Varias fichas matizan su prioridad (por ejemplo, UC-28 con instalador simulado, UC-29 solo
  revocación y baja, UC-37 solo alta): el detalle está en cada ficha.

## 3. Índice inverso: requisito no funcional → casos de uso

| Requisito | Casos de uso que lo citan | Estado |
|---|---|---|
| RNF-01 | UC-11, UC-14, UC-15 | No auditado |
| RNF-02 | UC-11, UC-14, UC-15, UC-26 | No auditado |
| RNF-03 | UC-22 | No auditado |
| RNF-04 | UC-11, UC-26 | No auditado |
| RNF-05 | UC-25 | No auditado |
| RNF-07 | UC-14, UC-15, UC-16, UC-33 | No auditado |
| RNF-08 | UC-17 | No auditado |
| RNF-09 | UC-17, UC-23 | No auditado |
| RNF-10 | UC-17, UC-23 | No auditado |
| RNF-11 | UC-04, UC-07, UC-10, UC-21, UC-24, UC-36 | No auditado |
| RNF-12 | UC-30 | No auditado |
| RNF-13 | UC-04, UC-05, UC-20, UC-26, UC-30, UC-31, UC-32, UC-34, UC-35, UC-37, UC-38 | No auditado |
| RNF-14 | UC-05, UC-06, UC-30, UC-32, UC-34, UC-37 | No auditado |
| RNF-15 | UC-07, UC-20, UC-24, UC-26, UC-27, UC-29, UC-31 | No auditado |
| RNF-16 | UC-04, UC-08, UC-10, UC-24, UC-28, UC-36 | No auditado |
| RNF-17 | UC-04, UC-08, UC-20, UC-29, UC-36, UC-37 | No auditado |
| RNF-18 | UC-05, UC-06, UC-08, UC-09, UC-20, UC-27, UC-29, UC-31, UC-34, UC-35, UC-36, UC-37 | No auditado |
| RNF-20 | UC-17, UC-23 | No auditado |
| RNF-21 | UC-20, UC-36 | No auditado |
| RNF-22 | UC-02, UC-04 | No auditado |
| RNF-23 | UC-04 | No auditado |
| RNF-24 | UC-02 | No auditado |
| RNF-25 | UC-06, UC-08, UC-12, UC-18, UC-30, UC-35, UC-38 | No auditado |
| RNF-26 | UC-02, UC-27 | No auditado |
| RNF-27 | UC-05, UC-06, UC-31, UC-32, UC-34, UC-38 | No auditado |
| RNF-28 | UC-29, UC-35 | No auditado |
| RNF-29 | UC-02, UC-03 | No auditado |
| RNF-32 | UC-32 | No auditado |
| RNF-33 | UC-07, UC-09, UC-26 | No auditado |
| RNF-34 | UC-21 | No auditado |
| RNF-35 | UC-07, UC-09 | No auditado |
| RNF-36 | UC-17, UC-21 | No auditado |
| RNF-40 | UC-10, UC-19, UC-21, UC-25 | No auditado |
| RNF-41 | UC-19, UC-25 | No auditado |
| RNF-42 | UC-17, UC-19, UC-21, UC-24, UC-25, UC-31, UC-33 | No auditado |
| RNF-43 | UC-25 | No auditado |
| RNF-44 | UC-07, UC-24 | No auditado |
| RNF-45 | UC-08, UC-09, UC-10, UC-24, UC-25, UC-29 | No auditado |
| RNF-46 | UC-24, UC-25, UC-27, UC-28 | No auditado |
| RNF-47 | UC-28 | No auditado |
| RNF-50 | UC-26 | No auditado |
| RNF-51 | UC-26 | No auditado |
| RNF-52 | UC-26 | No auditado |
| RNF-53 | UC-10, UC-12, UC-16, UC-18, UC-19, UC-31, UC-33, UC-38 | No auditado |
| RNF-54 | UC-23, UC-26 | No auditado |
| RNF-55 | UC-21 | No auditado |
| RNF-56 | UC-17 | No auditado |
| RNF-60 | UC-01, UC-03 | No auditado |
| RNF-61 | UC-21, UC-22, UC-23 | No auditado |
| RNF-62 | UC-14, UC-15, UC-33 | No auditado |
| RNF-63 | UC-01, UC-13 | No auditado |
| RNF-64 | UC-03, UC-04, UC-23, UC-31, UC-33 | No auditado |
| RNF-66 | UC-01, UC-04, UC-24, UC-28 | No auditado |
| RNF-70 | UC-11, UC-14 | No auditado |
| RNF-71 | UC-11, UC-12 | No auditado |
| RNF-72 | UC-13, UC-15 | No auditado |
| RNF-73 | UC-13, UC-15 | No auditado |
| RNF-74 | UC-10, UC-11, UC-13, UC-18 | No auditado |
| RNF-75 | UC-12, UC-14, UC-15, UC-22 | No auditado |
| RNF-76 | UC-16 | No auditado |
| RNF-77 | UC-10 | No auditado |
| RNF-79 | UC-15 | No auditado |

Requisitos que ninguna ficha cita de forma directa:

| Requisito | Dónde aplica | Verificación prevista | Estado |
|---|---|---|---|
| RNF-06 | Todo el bloque B | PT-RT-04, PT-RT-10 | No auditado |
| RNF-19 | Todo uso del servidor local del runtime | PT-RT-04 | No auditado |
| RNF-30 | Bloques A, C y D | No verificable en v0.1 | No auditado |
| RNF-31 | Bloques A, C y D | No verificable en v0.1 | No auditado |
| RNF-65 | Construcción de todos los componentes | Inspección de cada README | No auditado |
| RNF-67 | Construcción de todos los componentes | Ejecución de la batería de cada componente | No auditado |
| RNF-68 | Estructura del plano de control | PT-CP-06, PT-CP-19 | No auditado |
| RNF-78 | Bloques B y C | PT-E2E-01, PT-WEB-01 | No auditado |

**No verificables en v0.1** según [02](02-requisitos-no-funcionales.md): RNF-03, RNF-30, RNF-31, RNF-32, RNF-33. Necesitan hardware o un despliegue real; ninguna prueba de este catálogo los demuestra.

## 4. Índice inverso: regla RC → casos de uso

| Regla | Casos de uso que la citan | Estado |
|---|---|---|
| RC-01 | UC-10, UC-11, UC-32 | No auditado |
| RC-02 | UC-03, UC-10, UC-11, UC-32 | No auditado |
| RC-03 | UC-11, UC-13, UC-17 | No auditado |
| RC-04 | UC-11 | No auditado |
| RC-05 | UC-11, UC-13, UC-18 | No auditado |
| RC-06 | UC-11 | No auditado |
| RC-07 | UC-13, UC-14, UC-15, UC-32 | No auditado |
| RC-10 | UC-07, UC-08, UC-10, UC-21, UC-24, UC-25, UC-36 | No auditado |
| RC-11 | UC-06, UC-10 | No auditado |
| RC-12 | UC-10 | No auditado |
| RC-13 | UC-10, UC-19 | No auditado |
| RC-14 | UC-19, UC-31, UC-32, UC-38 | No auditado |
| RC-15 | UC-02, UC-04, UC-10, UC-12, UC-19, UC-31, UC-32, UC-35, UC-37, UC-38 | No auditado |
| RC-20 | UC-02, UC-03, UC-04 | No auditado |
| RC-21 | UC-04, UC-05, UC-06, UC-07, UC-09, UC-24, UC-34, UC-36 | No auditado |
| RC-22 | UC-12, UC-31, UC-33 | No auditado |
| RC-23 | UC-10, UC-16, UC-19, UC-25, UC-31, UC-33 | No auditado |
| RC-24 | UC-07, UC-08, UC-09, UC-24, UC-25, UC-29, UC-31, UC-35 | No auditado |
| RC-25 | UC-04, UC-05, UC-06, UC-30, UC-34 | No auditado |
| RC-30 | UC-01, UC-06, UC-11, UC-12, UC-14, UC-15, UC-16, UC-32, UC-38 | No auditado |
| RC-40 | UC-01, UC-02, UC-06, UC-10 | No auditado |
| RC-41 | UC-03 | No auditado |
| RC-42 | UC-12, UC-16 | No auditado |
| RC-43 | UC-12, UC-15 | No auditado |
| RC-44 | UC-12 | No auditado |
| RC-45 | UC-01, UC-03, UC-06, UC-12, UC-15 | No auditado |
| RC-46 | UC-15 | No auditado |
| RC-47 | UC-11, UC-13 | No auditado |
| RC-48 | UC-12, UC-22, UC-38 | No auditado |
| RC-50 | UC-11, UC-14, UC-15, UC-23 | No auditado |
| RC-51 | UC-13, UC-15 | No auditado |
| RC-52 | UC-13, UC-15, UC-16, UC-17, UC-18 | No auditado |
| RC-53 | UC-15 | No auditado |
| RC-54 | UC-14, UC-17 | No auditado |
| RC-55 | UC-14, UC-17, UC-21, UC-23 | No auditado |
| RC-56 | UC-10, UC-18 | No auditado |
| RC-57 | UC-13 | No auditado |
| RC-58 | UC-12, UC-15 | No auditado |
| RC-59 | UC-17 | No auditado |

RC-16 y RC-17 no figuran en la línea de reglas de ninguna ficha: son reglas **posteriores**
que [01](01-casos-de-uso.md) y las fichas de UC-17 y UC-10 mencionan como ampliaciones
(repetir la confirmación de identidad tras una parada; selector de casos en la mesa). No
tienen prueba en v0.1.

## 5. Pruebas que no nacen de una ficha

| Prueba | Qué respalda | Estado |
|---|---|---|
| PT-CP-08 | Excepciones comunes EC-4 y EC-6 de los bloques A y D (bloqueo optimista, idempotencia) | No auditado |
| PT-PIP-05 | Uso del pipeline por línea de órdenes en UC-02 a UC-04; el límite declarado de `segment` | No auditado |
| PT-SIM-02 | Hipótesis H2: aporta la única cifra medible en v0.1 del costo del paso de simulación; no demuestra RNF-01 en el equipo final | No auditado |
| PT-DEP-01 | Despliegue de referencia de UC-20, UC-29 y UC-30; solo forma, sin ejecución | No auditado |

## 6. Invariantes del modelo de dominio → pruebas

Invariantes de [06, sección 5](06-modelo-de-dominio.md#5-invariantes).

| Invariantes | Pruebas planificadas | Estado |
|---|---|---|
| INV-01, INV-02 | PT-CP-02 | No auditado |
| INV-03 | PT-CP-14 | No auditado |
| INV-04, INV-05, INV-06 | PT-CP-05, PT-PIP-02, PT-SCE-01 | No auditado |
| INV-07, INV-08 | PT-CP-04 | No auditado |
| INV-09, INV-10 | PT-CP-10 | No auditado |
| INV-11 | PT-CP-09 | No auditado |
| INV-12 | PT-CP-17, PT-AGT-07 | No auditado |
| INV-13 | PT-CP-10, PT-AGT-01 | No auditado |
| INV-14, INV-15 | PT-CP-11 | No auditado |
| INV-16 | PT-AGT-05, PT-CP-15 | No auditado |
| INV-17, INV-18 | PT-RT-05, PT-AGT-03 | No auditado |
| INV-19 | PT-RT-07, PT-RT-08 | No auditado |
| INV-20 | PT-RT-02 | No auditado |
| INV-21 | PT-SCE-01, PT-RT-09 | No auditado |
| INV-22 | PT-RT-01, PT-SIM-01 | No auditado |
| INV-23 | PT-COR-01, PT-RT-06 | No auditado |
| INV-24 | PT-RT-05 | No auditado |
| INV-25, INV-26 | PT-CP-07 | No auditado |
| INV-27 | PT-CON-01, PT-PIP-03 | No auditado |
| INV-28 | PT-CP-18, PT-CP-03 | No auditado |
| INV-29 | PT-CP-16 | No auditado |
| INV-30 | PT-CP-12 | No auditado |

## 7. Componentes → casos de uso

| Componente | Casos de uso en los que participa |
|---|---|
| `contracts/` | UC-01, UC-02, UC-03, UC-04, UC-07, UC-08, UC-09, UC-10, UC-12, UC-18, UC-19, UC-22, UC-23, UC-24, UC-26, UC-27, UC-28, UC-31, UC-32, UC-33, UC-36 |
| `cloud/pipeline/` | UC-01, UC-02, UC-03, UC-04, UC-05, UC-36 |
| `cloud/control-plane/` | UC-04, UC-05, UC-06, UC-07, UC-08, UC-09, UC-20, UC-24, UC-25, UC-26, UC-27, UC-28, UC-29, UC-30, UC-31, UC-32, UC-34, UC-35, UC-36, UC-37, UC-38 |
| `starkpel-core` | UC-33 |
| `starkpel-gesture` | UC-11, UC-12, UC-13, UC-14, UC-15, UC-17 |
| `starkpel-sim` | UC-14, UC-15, UC-16, UC-17, UC-33 |
| `starkpel-scene` | UC-01, UC-07, UC-10, UC-11, UC-12, UC-15, UC-16, UC-21, UC-24, UC-33 |
| `starkpel-lightfield` | UC-11 |
| `starkpel-hid` | UC-13, UC-17, UC-21, UC-23 |
| `starkpel-agent` | UC-07, UC-08, UC-09, UC-10, UC-19, UC-20, UC-21, UC-24, UC-25, UC-26, UC-27, UC-28, UC-29, UC-31, UC-35, UC-36 |
| `starkpel-runtime` | UC-01, UC-05, UC-06, UC-10, UC-11, UC-12, UC-13, UC-14, UC-15, UC-16, UC-17, UC-18, UC-19, UC-21, UC-22, UC-23, UC-24, UC-25, UC-26, UC-27, UC-33 |
| `firmware/pedal-node/` | UC-13, UC-17, UC-21, UC-23 |
| `simulator/` | UC-01, UC-05, UC-06, UC-10, UC-11, UC-12, UC-13, UC-14, UC-15, UC-16, UC-17, UC-18, UC-19 |
| `deploy/` | UC-20, UC-29, UC-30 |
| `tools/e2e/` | UC-33, UC-38 |

## 8. Límites de esta matriz

- Las celdas «No auditado» siguen siendo un plan: no sustituyen a la salida real de las pruebas
  de cada componente.
- Agrupa comprobaciones; una fila «No auditado» puede estar cubierta solo en parte por las baterías.
- No mide cobertura de código.
- Las reglas RC que son afirmaciones sobre lo que el sistema **no** debe decir (RC-30) se
  verifican por inspección de textos e interfaz, no con una prueba automática.
- Los requisitos de usabilidad con gestos (RNF-70 a RNF-79) tienen pruebas de mecanismo; su
  validación con usuarios queda fuera de v0.1.
