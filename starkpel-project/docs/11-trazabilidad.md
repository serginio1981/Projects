# 11 · Trazabilidad

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

Matriz que enlaza cada caso de uso con sus reglas clínicas y de datos (RC), sus requisitos no
funcionales (RNF), los componentes que lo realizan y las pruebas **planificadas** que deberán
demostrarlo.

## Cómo leer este documento

- **Toda la columna «Estado» dice «Planificado».** Esta matriz es un plan escrito en la etapa de
  diseño. No afirma que ninguna prueba exista, se haya ejecutado ni haya pasado. Quien integre y
  audite el proyecto debe actualizarla con el estado real, citando la orden ejecutada y su salida.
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
| PT-CON-01 | `contracts/` | Cada ejemplo válido valida y cada ejemplo inválido falla contra su esquema | Planificado |
| PT-CON-02 | `contracts/` | Los vectores compartidos (CRC, COBS, tramas, sobre firmado, cadena del registro, `state_hash`, tramas binarias) se reproducen en cada componente que los consume | Planificado |
| PT-PIP-01 | `cloud/pipeline/` | Fantoma: determinismo byte a byte; malla tetraédrica válida y conforme; topología constante entre fases; periodicidad; marcas dentro del modelo | Planificado |
| PT-PIP-02 | `cloud/pipeline/` | Paquete: el manifiesto valida contra el contrato; *hashes* y tamaños; verificación independiente; detección de manipulación de blob, manifiesto, firma y clave | Planificado |
| PT-PIP-03 | `cloud/pipeline/` | Desidentificación con DICOM generados en la prueba: atributos identificadores eliminados, identificadores remapeados de forma consistente, rechazo de anotaciones quemadas declaradas, constancia válida, entrada intacta, ningún valor identificador en la salida | Planificado |
| PT-PIP-04 | `cloud/pipeline/` | Plantilla de procedimiento: valida contra su esquema; `clinically_validated` distinto de falso no valida; umbrales rotulados como demostración | Planificado |
| PT-PIP-05 | `cloud/pipeline/` | Línea de órdenes: prueba de humo de cada subcomando; `segment` termina con error y su mensaje | Planificado |
| PT-CP-01 | `cloud/control-plane/` | Autenticación: token sin firma, algoritmo `none`, confusión de algoritmo, vencido, emisor o audiencia erróneos, clave desconocida | Planificado |
| PT-CP-02 | `cloud/control-plane/` | Aislamiento: para cada endpoint con recurso, un usuario de otro *tenant* obtiene 404 y no hay efecto | Planificado |
| PT-CP-03 | `cloud/control-plane/` | Matriz de permisos: cada rol contra cada endpoint; ningún endpoint sin regla | Planificado |
| PT-CP-04 | `cloud/control-plane/` | Máquina de estados del caso: transiciones válidas e inválidas; cuatro ojos por persona; un paquete nuevo invalida calidad y aprobación; retirada con motivo | Planificado |
| PT-CP-05 | `cloud/control-plane/` | Subida de paquete: aceptación; rechazo por firma, clave revocada o ajena, blob alterado, esquema, constancia ausente, rutas hostiles y tamaño | Planificado |
| PT-CP-06 | `cloud/control-plane/` | Almacenamiento: las dos implementaciones contra la misma batería | Planificado |
| PT-CP-07 | `cloud/control-plane/` | Auditoría: la cadena verifica; alterar una fila se detecta; las lecturas de casos y sesiones dejan fila | Planificado |
| PT-CP-08 | `cloud/control-plane/` | Idempotencia, paginación por cursor y bloqueo optimista | Planificado |
| PT-CP-09 | `cloud/control-plane/` | Alta: token de un solo uso; token vencido; clave débil o sujeto manipulado; el certificado encadena con la CA del *tenant* y no con otra; mesa revocada | Planificado |
| PT-CP-10 | `cloud/control-plane/` | Sombra y publicación: no se publica un caso sin aprobar ni ajeno; `desired.version` crece; retirar un caso lo quita de todas las sombras | Planificado |
| PT-CP-11 | `cloud/control-plane/` | Boletos: verificación con la clave pública según el contrato; ventana acotada; usuarios del *tenant*; revocación | Planificado |
| PT-CP-12 | `cloud/control-plane/` | Sesiones: registro válido, cadena rota, registro truncado, mesa de otro *tenant*, discrepancia con el ancla; el resumen del plan refleja lo registrado | Planificado |
| PT-CP-13 | `cloud/control-plane/` | Telemetría y alertas: apertura y cierre con secuencias simuladas y reloj inyectado | Planificado |
| PT-CP-14 | `cloud/control-plane/` | Puente con un *broker* embebido: presencia y *Last Will*, `reported`, telemetría, comando y respuesta, `desired` retenido, identidad falsificada descartada, duplicados, reenvío desde la tabla de salida | Planificado |
| PT-CP-15 | `cloud/control-plane/` | Comandos: ciclo de vida y vencimiento; registro de un manifiesto de actualización | Planificado |
| PT-CP-16 | `cloud/control-plane/` | Eliminación: borrado lógico inmediato y físico en el almacén; constancia sin contenido | Planificado |
| PT-CP-17 | `cloud/control-plane/` | Claves de firma: registro, revocación, rechazo de claves mal formadas; no existe ruta que acepte una clave privada | Planificado |
| PT-CP-18 | `cloud/control-plane/` | *Tenants*: alta por `platform_admin`; `platform_admin` no lee casos, sesiones ni auditoría | Planificado |
| PT-CP-19 | `cloud/control-plane/` | Migración sobre base vacía igual a los modelos; el OpenAPI exportado está al día; comprobaciones de vida y disponibilidad | Planificado |
| PT-COR-01 | `starkpel-core` | Primitivas: vectores de firma y sobre firmado, cadena del registro de sesión (íntegra, alterada, truncada) y `state_hash` | Planificado |
| PT-SCE-01 | `starkpel-scene` | Carga del paquete: los nueve pasos de verificación, cada uno con su código; prueba cruzada con el paquete de referencia del pipeline | Planificado |
| PT-SCE-02 | `starkpel-scene` | Reproducción 4D, plano de corte, medidas y anotaciones en coordenadas del caso | Planificado |
| PT-SIM-01 | `starkpel-sim` | XPBD: misma secuencia de llamadas, mismo `state_hash`; agarre; resección e incisión eliminan los elementos esperados; divergencia detectada y estado restaurado | Planificado |
| PT-SIM-02 | `starkpel-sim` | Medición del tiempo de paso por nivel de calidad, rotulada como medida en el entorno de construcción | Planificado |
| PT-GES-01 | `starkpel-gesture` | Reconocedores con los vectores de poses compartidos; compuerta de confianza; histéresis; filtro | Planificado |
| PT-GES-02 | `starkpel-gesture` | Máquina de interacción: embrague, cancelación al perder el seguimiento, inicio de gesto nuevo para reanudar, escala de movimiento | Planificado |
| PT-LF-01 | `starkpel-lightfield` | Geometría multivista: cámaras de eje desplazado y disposición del mosaico a partir de la descripción de vistas | Planificado |
| PT-HID-01 | `starkpel-hid` | Enlace: vectores de COBS, CRC y tramas; pérdida tras 100 ms lleva al estado seguro; contadores de rechazo | Planificado |
| PT-FW-01 | `firmware/pedal-node/` | Firmware en *host*: antirrebote, parada con falla segura, latido y `host_timeout`, LED, tramas contra los vectores; prueba cruzada con `starkpel-hid` | Planificado |
| PT-AGT-01 | `starkpel-agent` | Sombra: versión antigua ignorada; inválida no cambia nada e informa; miembros desconocidos listados; persistencia tras reinicio | Planificado |
| PT-AGT-02 | `starkpel-agent` | Sincronización de casos: descarga, verificación, incorporación atómica, códigos de fallo, eliminación, caso en uso | Planificado |
| PT-AGT-03 | `starkpel-agent` | Boletos y permiso de sesión: códigos de aceptación, ventana, revocación, caso retirado, reloj no fiable | Planificado |
| PT-AGT-04 | `starkpel-agent` | Almacenar y reenviar: orden, descarte de telemetría antigua, eventos nunca descartados, reconexión con retroceso, vaciado | Planificado |
| PT-AGT-05 | `starkpel-agent` | Comandos: idempotencia por `cmd_id`, vencimiento, nombre desconocido, autoverificación, diagnóstico sin datos de casos ni de sesiones | Planificado |
| PT-AGT-06 | `starkpel-agent` | Actualización: máquina de estados con instalador simulado e inyección de fallos; rechazo con sesión activa | Planificado |
| PT-AGT-07 | `starkpel-agent` | Alta en el lado de la mesa: generación de clave y solicitud, guardado de identidad, token de dispositivo | Planificado |
| PT-AGT-08 | `starkpel-agent` | Subida de sesiones: reintento, idempotencia, conservación hasta la confirmación | Planificado |
| PT-RT-01 | `starkpel-runtime` | Lazo de paso fijo y orden del tick; grabar y reproducir da los mismos `state_hash`; la sesión transcurre igual sin *broker* | Planificado |
| PT-RT-02 | `starkpel-runtime` | Supervisor: cada condición lleva a su estado; precedencia; nada se reanuda solo; desarmado; registro de cada transición | Planificado |
| PT-RT-03 | `starkpel-runtime` | Sondas: percentiles contra un cálculo exacto; política de degradación y recuperación de calidad | Planificado |
| PT-RT-04 | `starkpel-runtime` | WebSocket: saludo, precondiciones y códigos de rechazo de cada orden, tramas binarias contra los vectores, cliente lento que no frena el lazo, mensajes inválidos, escucha en bucle local | Planificado |
| PT-RT-05 | `starkpel-runtime` | Ciclo de la sesión: precondiciones de inicio, plan inicial y final, cierre, traspaso de operador | Planificado |
| PT-RT-06 | `starkpel-runtime` | Grabador: cadena correcta; fallo de escritura lleva a falla; registro íntegro e incompleto tras matar el proceso | Planificado |
| PT-RT-07 | `starkpel-runtime` | Pedal auxiliar: pulsación corta y larga; ciclo de herramientas; armado y desarmado con sus causas | Planificado |
| PT-RT-08 | `starkpel-runtime` | Grosor residual, avisos por umbral y eventos de riesgo; bloqueo hasta `acknowledge_risk` | Planificado |
| PT-RT-09 | `starkpel-runtime` | Deshacer, reiniciar e instantáneas para comparar alternativas | Planificado |
| PT-RT-10 | `starkpel-runtime` | El hilo del lazo no reserva memoria ni bloquea durante un tick | Planificado |
| PT-WEB-01 | `simulator/` | Decodificación del protocolo y de las tramas binarias; manos virtuales; claves de internacionalización completas en los dos idiomas | Planificado |
| PT-DEP-01 | `deploy/` | Los YAML se analizan sin error y sin claves duplicadas; validación estructural de los manifiestos; búsqueda de secretos. **Sin ejecución** | Planificado |
| PT-E2E-01 | `tools/e2e/` | Rebanada MVP de extremo a extremo con aserciones: fantoma, paquete, registro, aprobación, publicación, boleto, sesión por guion de entrada, subida, resumen del plan y reproducción verificada | Planificado |

## 2. Matriz por caso de uso

| Caso de uso | Prioridad | Reglas RC | Requisitos RNF | Componentes | Pruebas planificadas | Estado |
|---|---|---|---|---|---|---|
| UC-01 · Definir una plantilla de procedimiento | MVP v0.1 | RC-30, RC-40, RC-45 | RNF-60, RNF-63, RNF-66 | `contracts/`, `cloud/pipeline/`, `starkpel-scene`, `starkpel-runtime`, `simulator/` | PT-PIP-04, PT-CON-01, PT-SCE-01 | Planificado |
| UC-02 · Desidentificar un estudio dentro del hospital | MVP v0.1 | RC-15, RC-20, RC-40 | RNF-22, RNF-24, RNF-26, RNF-29 | `cloud/pipeline/`, `contracts/` | PT-PIP-03 | Planificado |
| UC-03 · Generar el fantoma sintético 4D | MVP v0.1 | RC-02, RC-20, RC-41, RC-45 | RNF-29, RNF-60, RNF-64 | `cloud/pipeline/`, `contracts/` | PT-PIP-01, PT-SCE-01 | Planificado |
| UC-04 · Empaquetar, firmar y registrar un paquete de caso | MVP v0.1 | RC-15, RC-20, RC-21, RC-25 | RNF-11, RNF-13, RNF-16, RNF-17, RNF-22, RNF-23, RNF-64, RNF-66 | `cloud/pipeline/`, `cloud/control-plane/`, `contracts/` | PT-PIP-02, PT-CP-05, PT-CP-04, PT-CP-07 | Planificado |
| UC-05 · Controlar la calidad del modelo | MVP v0.1 | RC-21, RC-25 | RNF-13, RNF-14, RNF-18, RNF-27 | `cloud/control-plane/`, `cloud/pipeline/`, `simulator/`, `starkpel-runtime` | PT-CP-04, PT-CP-03 | Planificado |
| UC-06 · Aprobar clínicamente el modelo | MVP v0.1 | RC-11, RC-21, RC-25, RC-30, RC-40, RC-45 | RNF-14, RNF-18, RNF-25, RNF-27 | `cloud/control-plane/`, `simulator/`, `starkpel-runtime` | PT-CP-04, PT-CP-03, PT-CP-07 | Planificado |
| UC-07 · Publicar el caso y asignarlo a mesas | MVP v0.1 | RC-10, RC-21, RC-24 | RNF-11, RNF-15, RNF-33, RNF-35, RNF-44 | `cloud/control-plane/`, `starkpel-agent`, `starkpel-scene`, `contracts/` | PT-CP-10, PT-CP-14, PT-AGT-02 | Planificado |
| UC-08 · Emitir y revocar boletos de ensayo | MVP v0.1 | RC-10, RC-24 | RNF-16 a RNF-18, RNF-25, RNF-45 | `cloud/control-plane/`, `starkpel-agent`, `contracts/` | PT-CP-11, PT-AGT-03 | Planificado |
| UC-09 · Retirar un caso aprobado o publicado | MVP v0.1 | RC-21, RC-24 | RNF-18, RNF-33, RNF-35, RNF-45 | `cloud/control-plane/`, `starkpel-agent`, `contracts/` | PT-CP-04, PT-CP-10, PT-AGT-03 | Planificado |
| UC-10 · Iniciar una sesión de ensayo | MVP v0.1 | RC-01, RC-02, RC-10 a RC-13, RC-15, RC-23, RC-40, RC-56 | RNF-11, RNF-16, RNF-40, RNF-45, RNF-53, RNF-74, RNF-77 | `starkpel-runtime`, `starkpel-agent`, `starkpel-scene`, `simulator/`, `contracts/` | PT-RT-05, PT-AGT-03, PT-RT-04 | Planificado |
| UC-11 · Explorar la anatomía en modo función | MVP v0.1 | RC-01 a RC-06, RC-30, RC-47, RC-50 | RNF-01, RNF-02, RNF-04, RNF-70, RNF-71, RNF-74 | `starkpel-runtime`, `starkpel-gesture`, `starkpel-scene`, `starkpel-lightfield`, `simulator/` | PT-SCE-02, PT-GES-01, PT-LF-01, PT-RT-01, PT-WEB-01 | Planificado |
| UC-12 · Medir y anotar | MVP v0.1 | RC-15, RC-22, RC-30, RC-42 a RC-45, RC-48, RC-58 | RNF-25, RNF-53, RNF-71, RNF-75 | `starkpel-runtime`, `starkpel-gesture`, `starkpel-scene`, `simulator/`, `contracts/` | PT-SCE-02, PT-RT-04 | Planificado |
| UC-13 · Cambiar de modo y de herramienta, y armar una herramienta destructiva | MVP v0.1 | RC-03, RC-05, RC-07, RC-47, RC-51, RC-52, RC-57 | RNF-63, RNF-72 a RNF-74 | `starkpel-runtime`, `starkpel-gesture`, `starkpel-hid`, `firmware/pedal-node/`, `simulator/` | PT-RT-07, PT-RT-02, PT-HID-01 | Planificado |
| UC-14 · Retraer tejido | MVP v0.1 | RC-07, RC-30, RC-50, RC-54, RC-55 | RNF-01, RNF-02, RNF-07, RNF-62, RNF-70, RNF-75 | `starkpel-runtime`, `starkpel-sim`, `starkpel-gesture`, `simulator/` | PT-SIM-01, PT-GES-02, PT-RT-01 | Planificado |
| UC-15 · Resecar o incidir tejido | MVP v0.1 | RC-07, RC-30, RC-43, RC-45, RC-46, RC-50 a RC-53, RC-58 | RNF-01, RNF-02, RNF-07, RNF-62, RNF-72, RNF-73, RNF-75, RNF-79 | `starkpel-runtime`, `starkpel-sim`, `starkpel-gesture`, `starkpel-scene`, `simulator/` | PT-SIM-01, PT-RT-08, PT-RT-07 | Planificado |
| UC-16 · Deshacer, reiniciar y comparar alternativas | MVP v0.1 | RC-23, RC-30, RC-42, RC-52 | RNF-07, RNF-53, RNF-76 | `starkpel-runtime`, `starkpel-sim`, `starkpel-scene`, `simulator/` | PT-RT-09, PT-SIM-01 | Planificado |
| UC-17 · Pausar, detener y reanudar por seguridad | MVP v0.1 | RC-03, RC-52, RC-54, RC-55, RC-59 | RNF-08 a RNF-10, RNF-20, RNF-36, RNF-42, RNF-56 | `starkpel-runtime`, `starkpel-hid`, `starkpel-gesture`, `starkpel-sim`, `firmware/pedal-node/`, `simulator/` | PT-RT-02, PT-HID-01, PT-FW-01, PT-GES-02 | Planificado |
| UC-18 · Traspasar el control a otro operador | MVP v0.1 | RC-05, RC-52, RC-56 | RNF-25, RNF-53, RNF-74 | `starkpel-runtime`, `simulator/`, `contracts/` | PT-RT-05, PT-RT-02 | Planificado |
| UC-19 · Cerrar la sesión y registrar el plan final | MVP v0.1 | RC-13 a RC-15, RC-23 | RNF-40 a RNF-42, RNF-53 | `starkpel-runtime`, `starkpel-agent`, `simulator/`, `contracts/` | PT-RT-05, PT-RT-06, PT-AGT-08 | Planificado |
| UC-20 · Dar de alta una mesa | MVP v0.1 | — | RNF-13, RNF-15, RNF-17, RNF-18, RNF-21 | `cloud/control-plane/`, `starkpel-agent`, `deploy/` | PT-CP-09, PT-AGT-07 | Planificado |
| UC-21 · Arrancar la mesa y autoverificarla | MVP v0.1 | RC-10, RC-55 | RNF-11, RNF-34, RNF-36, RNF-40, RNF-42, RNF-55, RNF-61 | `starkpel-runtime`, `starkpel-agent`, `starkpel-scene`, `starkpel-hid`, `firmware/pedal-node/` | PT-AGT-05, PT-RT-04, PT-SCE-01 | Planificado |
| UC-22 · Calibrar el sensor de manos y verificar la latencia de extremo a extremo | Posterior | RC-48 | RNF-03, RNF-61, RNF-75 | `starkpel-runtime`, `contracts/` | Ninguna en v0.1 | Planificado |
| UC-23 · Conectar y supervisar el nodo periférico | MVP v0.1 | RC-50, RC-55 | RNF-09, RNF-10, RNF-20, RNF-54, RNF-61, RNF-64 | `firmware/pedal-node/`, `starkpel-hid`, `starkpel-runtime`, `contracts/` | PT-FW-01, PT-HID-01, PT-CON-02 | Planificado |
| UC-24 · Sincronizar configuración, casos y boletos mediante la sombra | MVP v0.1 | RC-10, RC-21, RC-24 | RNF-11, RNF-15, RNF-16, RNF-42, RNF-44 a RNF-46, RNF-66 | `starkpel-agent`, `starkpel-scene`, `starkpel-runtime`, `cloud/control-plane/`, `contracts/` | PT-AGT-01, PT-AGT-02, PT-AGT-03, PT-CP-10, PT-CP-14 | Planificado |
| UC-25 · Operar sin conexión y reconciliar al reconectar | MVP v0.1 | RC-10, RC-23, RC-24 | RNF-05, RNF-40 a RNF-43, RNF-45, RNF-46 | `starkpel-agent`, `starkpel-runtime`, `cloud/control-plane/` | PT-AGT-04, PT-AGT-08, PT-CP-14, PT-RT-01 | Planificado |
| UC-26 · Supervisar la salud y la latencia de la flota | MVP v0.1 | — | RNF-02, RNF-04, RNF-13, RNF-15, RNF-33, RNF-50 a RNF-52, RNF-54 | `starkpel-agent`, `starkpel-runtime`, `cloud/control-plane/`, `contracts/` | PT-CP-13, PT-CP-14, PT-RT-03 | Planificado |
| UC-27 · Ejecutar un comando remoto | MVP v0.1 | — | RNF-15, RNF-18, RNF-26, RNF-46 | `cloud/control-plane/`, `starkpel-agent`, `starkpel-runtime`, `contracts/` | PT-CP-15, PT-AGT-05 | Planificado |
| UC-28 · Actualizar el software de la mesa | MVP v0.1 | — | RNF-16, RNF-46, RNF-47, RNF-66 | `starkpel-agent`, `cloud/control-plane/`, `contracts/` | PT-AGT-06, PT-CP-15 | Planificado |
| UC-29 · Renovar, suspender o dar de baja una mesa | MVP v0.1 | RC-24 | RNF-15, RNF-17, RNF-18, RNF-28, RNF-45 | `cloud/control-plane/`, `starkpel-agent`, `deploy/` | PT-CP-09, PT-CP-11 | Planificado |
| UC-30 · Administrar los roles de los usuarios del tenant | MVP v0.1 | RC-25 | RNF-12 a RNF-14, RNF-25 | `cloud/control-plane/`, `deploy/` | PT-CP-01, PT-CP-02, PT-CP-03 | Planificado |
| UC-31 · Recibir, verificar e indexar un registro de sesión | MVP v0.1 | RC-14, RC-15, RC-22 a RC-24 | RNF-13, RNF-15, RNF-18, RNF-27, RNF-42, RNF-53, RNF-64 | `cloud/control-plane/`, `starkpel-agent`, `contracts/` | PT-CP-12, PT-AGT-08 | Planificado |
| UC-32 · Consultar las sesiones y el resumen del plan | MVP v0.1 | RC-01, RC-02, RC-07, RC-14, RC-15, RC-30 | RNF-13, RNF-14, RNF-27, RNF-32 | `cloud/control-plane/`, `contracts/` | PT-CP-12, PT-CP-07 | Planificado |
| UC-33 · Reproducir y verificar una sesión grabada | MVP v0.1 | RC-22, RC-23 | RNF-07, RNF-42, RNF-53, RNF-62, RNF-64 | `starkpel-runtime`, `starkpel-core`, `starkpel-sim`, `starkpel-scene`, `tools/e2e/`, `contracts/` | PT-RT-01, PT-COR-01, PT-E2E-01 | Planificado |
| UC-34 · Consultar y verificar la auditoría | MVP v0.1 | RC-21, RC-25 | RNF-13, RNF-14, RNF-18, RNF-27 | `cloud/control-plane/` | PT-CP-07 | Planificado |
| UC-35 · Eliminar datos y aplicar la retención | MVP v0.1 | RC-15, RC-24 | RNF-13, RNF-18, RNF-25, RNF-28 | `cloud/control-plane/`, `starkpel-agent` | PT-CP-16, PT-AGT-02 | Planificado |
| UC-36 · Administrar las claves de firma del tenant | MVP v0.1 | RC-10, RC-21 | RNF-11, RNF-16 a RNF-18, RNF-21 | `cloud/pipeline/`, `cloud/control-plane/`, `starkpel-agent`, `contracts/` | PT-CP-17, PT-PIP-02 | Planificado |
| UC-37 · Dar de alta y de baja un tenant | MVP v0.1 | RC-15 | RNF-13, RNF-14, RNF-17, RNF-18 | `cloud/control-plane/` | PT-CP-18 | Planificado |
| UC-38 · Extraer los datos para evaluar las hipótesis | Posterior | RC-14, RC-15, RC-30, RC-48 | RNF-13, RNF-25, RNF-27, RNF-53 | `cloud/control-plane/`, `tools/e2e/` | PT-E2E-01 | Planificado |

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
| RNF-01 | UC-11, UC-14, UC-15 | Planificado |
| RNF-02 | UC-11, UC-14, UC-15, UC-26 | Planificado |
| RNF-03 | UC-22 | Planificado |
| RNF-04 | UC-11, UC-26 | Planificado |
| RNF-05 | UC-25 | Planificado |
| RNF-07 | UC-14, UC-15, UC-16, UC-33 | Planificado |
| RNF-08 | UC-17 | Planificado |
| RNF-09 | UC-17, UC-23 | Planificado |
| RNF-10 | UC-17, UC-23 | Planificado |
| RNF-11 | UC-04, UC-07, UC-10, UC-21, UC-24, UC-36 | Planificado |
| RNF-12 | UC-30 | Planificado |
| RNF-13 | UC-04, UC-05, UC-20, UC-26, UC-30, UC-31, UC-32, UC-34, UC-35, UC-37, UC-38 | Planificado |
| RNF-14 | UC-05, UC-06, UC-30, UC-32, UC-34, UC-37 | Planificado |
| RNF-15 | UC-07, UC-20, UC-24, UC-26, UC-27, UC-29, UC-31 | Planificado |
| RNF-16 | UC-04, UC-08, UC-10, UC-24, UC-28, UC-36 | Planificado |
| RNF-17 | UC-04, UC-08, UC-20, UC-29, UC-36, UC-37 | Planificado |
| RNF-18 | UC-05, UC-06, UC-08, UC-09, UC-20, UC-27, UC-29, UC-31, UC-34, UC-35, UC-36, UC-37 | Planificado |
| RNF-20 | UC-17, UC-23 | Planificado |
| RNF-21 | UC-20, UC-36 | Planificado |
| RNF-22 | UC-02, UC-04 | Planificado |
| RNF-23 | UC-04 | Planificado |
| RNF-24 | UC-02 | Planificado |
| RNF-25 | UC-06, UC-08, UC-12, UC-18, UC-30, UC-35, UC-38 | Planificado |
| RNF-26 | UC-02, UC-27 | Planificado |
| RNF-27 | UC-05, UC-06, UC-31, UC-32, UC-34, UC-38 | Planificado |
| RNF-28 | UC-29, UC-35 | Planificado |
| RNF-29 | UC-02, UC-03 | Planificado |
| RNF-32 | UC-32 | Planificado |
| RNF-33 | UC-07, UC-09, UC-26 | Planificado |
| RNF-34 | UC-21 | Planificado |
| RNF-35 | UC-07, UC-09 | Planificado |
| RNF-36 | UC-17, UC-21 | Planificado |
| RNF-40 | UC-10, UC-19, UC-21, UC-25 | Planificado |
| RNF-41 | UC-19, UC-25 | Planificado |
| RNF-42 | UC-17, UC-19, UC-21, UC-24, UC-25, UC-31, UC-33 | Planificado |
| RNF-43 | UC-25 | Planificado |
| RNF-44 | UC-07, UC-24 | Planificado |
| RNF-45 | UC-08, UC-09, UC-10, UC-24, UC-25, UC-29 | Planificado |
| RNF-46 | UC-24, UC-25, UC-27, UC-28 | Planificado |
| RNF-47 | UC-28 | Planificado |
| RNF-50 | UC-26 | Planificado |
| RNF-51 | UC-26 | Planificado |
| RNF-52 | UC-26 | Planificado |
| RNF-53 | UC-10, UC-12, UC-16, UC-18, UC-19, UC-31, UC-33, UC-38 | Planificado |
| RNF-54 | UC-23, UC-26 | Planificado |
| RNF-55 | UC-21 | Planificado |
| RNF-56 | UC-17 | Planificado |
| RNF-60 | UC-01, UC-03 | Planificado |
| RNF-61 | UC-21, UC-22, UC-23 | Planificado |
| RNF-62 | UC-14, UC-15, UC-33 | Planificado |
| RNF-63 | UC-01, UC-13 | Planificado |
| RNF-64 | UC-03, UC-04, UC-23, UC-31, UC-33 | Planificado |
| RNF-66 | UC-01, UC-04, UC-24, UC-28 | Planificado |
| RNF-70 | UC-11, UC-14 | Planificado |
| RNF-71 | UC-11, UC-12 | Planificado |
| RNF-72 | UC-13, UC-15 | Planificado |
| RNF-73 | UC-13, UC-15 | Planificado |
| RNF-74 | UC-10, UC-11, UC-13, UC-18 | Planificado |
| RNF-75 | UC-12, UC-14, UC-15, UC-22 | Planificado |
| RNF-76 | UC-16 | Planificado |
| RNF-77 | UC-10 | Planificado |
| RNF-79 | UC-15 | Planificado |

Requisitos que ninguna ficha cita de forma directa:

| Requisito | Dónde aplica | Verificación prevista | Estado |
|---|---|---|---|
| RNF-06 | Todo el bloque B | PT-RT-04, PT-RT-10 | Planificado |
| RNF-19 | Todo uso del servidor local del runtime | PT-RT-04 | Planificado |
| RNF-30 | Bloques A, C y D | No verificable en v0.1 | Planificado |
| RNF-31 | Bloques A, C y D | No verificable en v0.1 | Planificado |
| RNF-65 | Construcción de todos los componentes | Inspección de cada README | Planificado |
| RNF-67 | Construcción de todos los componentes | Ejecución de la batería de cada componente | Planificado |
| RNF-68 | Estructura del plano de control | PT-CP-06, PT-CP-19 | Planificado |
| RNF-78 | Bloques B y C | PT-E2E-01, PT-WEB-01 | Planificado |

**No verificables en v0.1** según [02](02-requisitos-no-funcionales.md): RNF-03, RNF-30, RNF-31, RNF-32, RNF-33. Necesitan hardware o un despliegue real; ninguna prueba de este catálogo los demuestra.

## 4. Índice inverso: regla RC → casos de uso

| Regla | Casos de uso que la citan | Estado |
|---|---|---|
| RC-01 | UC-10, UC-11, UC-32 | Planificado |
| RC-02 | UC-03, UC-10, UC-11, UC-32 | Planificado |
| RC-03 | UC-11, UC-13, UC-17 | Planificado |
| RC-04 | UC-11 | Planificado |
| RC-05 | UC-11, UC-13, UC-18 | Planificado |
| RC-06 | UC-11 | Planificado |
| RC-07 | UC-13, UC-14, UC-15, UC-32 | Planificado |
| RC-10 | UC-07, UC-08, UC-10, UC-21, UC-24, UC-25, UC-36 | Planificado |
| RC-11 | UC-06, UC-10 | Planificado |
| RC-12 | UC-10 | Planificado |
| RC-13 | UC-10, UC-19 | Planificado |
| RC-14 | UC-19, UC-31, UC-32, UC-38 | Planificado |
| RC-15 | UC-02, UC-04, UC-10, UC-12, UC-19, UC-31, UC-32, UC-35, UC-37, UC-38 | Planificado |
| RC-20 | UC-02, UC-03, UC-04 | Planificado |
| RC-21 | UC-04, UC-05, UC-06, UC-07, UC-09, UC-24, UC-34, UC-36 | Planificado |
| RC-22 | UC-12, UC-31, UC-33 | Planificado |
| RC-23 | UC-10, UC-16, UC-19, UC-25, UC-31, UC-33 | Planificado |
| RC-24 | UC-07, UC-08, UC-09, UC-24, UC-25, UC-29, UC-31, UC-35 | Planificado |
| RC-25 | UC-04, UC-05, UC-06, UC-30, UC-34 | Planificado |
| RC-30 | UC-01, UC-06, UC-11, UC-12, UC-14, UC-15, UC-16, UC-32, UC-38 | Planificado |
| RC-40 | UC-01, UC-02, UC-06, UC-10 | Planificado |
| RC-41 | UC-03 | Planificado |
| RC-42 | UC-12, UC-16 | Planificado |
| RC-43 | UC-12, UC-15 | Planificado |
| RC-44 | UC-12 | Planificado |
| RC-45 | UC-01, UC-03, UC-06, UC-12, UC-15 | Planificado |
| RC-46 | UC-15 | Planificado |
| RC-47 | UC-11, UC-13 | Planificado |
| RC-48 | UC-12, UC-22, UC-38 | Planificado |
| RC-50 | UC-11, UC-14, UC-15, UC-23 | Planificado |
| RC-51 | UC-13, UC-15 | Planificado |
| RC-52 | UC-13, UC-15, UC-16, UC-17, UC-18 | Planificado |
| RC-53 | UC-15 | Planificado |
| RC-54 | UC-14, UC-17 | Planificado |
| RC-55 | UC-14, UC-17, UC-21, UC-23 | Planificado |
| RC-56 | UC-10, UC-18 | Planificado |
| RC-57 | UC-13 | Planificado |
| RC-58 | UC-12, UC-15 | Planificado |
| RC-59 | UC-17 | Planificado |

RC-16 y RC-17 no figuran en la línea de reglas de ninguna ficha: son reglas **posteriores**
que [01](01-casos-de-uso.md) y las fichas de UC-17 y UC-10 mencionan como ampliaciones
(repetir la confirmación de identidad tras una parada; selector de casos en la mesa). No
tienen prueba en v0.1.

## 5. Pruebas que no nacen de una ficha

| Prueba | Qué respalda | Estado |
|---|---|---|
| PT-CP-08 | Excepciones comunes EC-4 y EC-6 de los bloques A y D (bloqueo optimista, idempotencia) | Planificado |
| PT-PIP-05 | Uso del pipeline por línea de órdenes en UC-02 a UC-04; el límite declarado de `segment` | Planificado |
| PT-SIM-02 | Hipótesis H2: aporta la única cifra medible en v0.1 del costo del paso de simulación; no demuestra RNF-01 en el equipo final | Planificado |
| PT-DEP-01 | Despliegue de referencia de UC-20, UC-29 y UC-30; solo forma, sin ejecución | Planificado |

## 6. Invariantes del modelo de dominio → pruebas

Invariantes de [06, sección 5](06-modelo-de-dominio.md#5-invariantes).

| Invariantes | Pruebas planificadas | Estado |
|---|---|---|
| INV-01, INV-02 | PT-CP-02 | Planificado |
| INV-03 | PT-CP-14 | Planificado |
| INV-04, INV-05, INV-06 | PT-CP-05, PT-PIP-02, PT-SCE-01 | Planificado |
| INV-07, INV-08 | PT-CP-04 | Planificado |
| INV-09, INV-10 | PT-CP-10 | Planificado |
| INV-11 | PT-CP-09 | Planificado |
| INV-12 | PT-CP-17, PT-AGT-07 | Planificado |
| INV-13 | PT-CP-10, PT-AGT-01 | Planificado |
| INV-14, INV-15 | PT-CP-11 | Planificado |
| INV-16 | PT-AGT-05, PT-CP-15 | Planificado |
| INV-17, INV-18 | PT-RT-05, PT-AGT-03 | Planificado |
| INV-19 | PT-RT-07, PT-RT-08 | Planificado |
| INV-20 | PT-RT-02 | Planificado |
| INV-21 | PT-SCE-01, PT-RT-09 | Planificado |
| INV-22 | PT-RT-01, PT-SIM-01 | Planificado |
| INV-23 | PT-COR-01, PT-RT-06 | Planificado |
| INV-24 | PT-RT-05 | Planificado |
| INV-25, INV-26 | PT-CP-07 | Planificado |
| INV-27 | PT-CON-01, PT-PIP-03 | Planificado |
| INV-28 | PT-CP-18, PT-CP-03 | Planificado |
| INV-29 | PT-CP-16 | Planificado |
| INV-30 | PT-CP-12 | Planificado |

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

- Es un plan: no sustituye a la salida real de las pruebas de cada componente.
- Agrupa comprobaciones; una fila «Planificado» puede acabar cubierta solo en parte.
- No mide cobertura de código.
- Las reglas RC que son afirmaciones sobre lo que el sistema **no** debe decir (RC-30) se
  verifican por inspección de textos e interfaz, no con una prueba automática.
- Los requisitos de usabilidad con gestos (RNF-70 a RNF-79) tienen pruebas de mecanismo; su
  validación con usuarios queda fuera de v0.1.
