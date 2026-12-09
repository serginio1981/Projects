# 02 · Requisitos no funcionales

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

Este documento fija los requisitos no funcionales (RNF-xx) que los casos de uso referencian.

## Cómo leer este documento

- **Toda cifra es un objetivo de diseño provisional.** No es una medida ni una garantía; está
  por validar con hardware y con usuarios. Cada fila lo rotula de forma explícita. Las medidas
  reales, cuando existan, figuran en el README del componente que las produce, con su entorno y
  su comando.
- **Origen** indica de dónde sale el requisito: «brief» (decisión vinculante del proyecto, con
  su sección), «análisis de nube», «análisis de borde e IoT» o «análisis clínico» (propuestas de
  los expertos, aceptadas aquí como objetivos provisionales).
- **Método de verificación** dice cómo se comprueba. Se distinguen cuatro clases:
  - *Prueba automatizada*: la ejecuta la batería del componente indicado.
  - *Medición*: se mide con la herramienta indicada y se informa con entorno y comando.
  - *Inspección*: revisión de código, de configuración o de documentos.
  - *No verificable en v0.1*: requiere hardware o un despliegue real que el entorno de
    construcción no tiene; se dice cómo se verificaría.
- **Estado de todos los requisitos: «Planificado».** Se actualizará tras la construcción.
- Los valores exactos de formatos, tópicos y protocolos están en `contracts/`; aquí no se
  repiten.

## 1. Tiempo real

| Id | Requisito | Cifra | Origen | Método de verificación |
|---|---|---|---|---|
| RNF-01 | El lazo del runtime avanza con paso fijo de simulación y produce cuadros de escena a la tasa de la pantalla. Nunca usa un paso variable. | 120 Hz de simulación y 60 Hz de cuadros por defecto — objetivos de diseño provisionales | Brief 5.5 | Prueba automatizada en `edge/crates/starkpel-runtime` con reloj inyectado (número de pasos por cuadro); medición con `starkpel-edge bench` |
| RNF-02 | Latencia del tramo de software del runtime, desde el ingreso del cuadro de manos hasta la emisión del estado de escena (etapa `ingress_to_frame_emit`). | ≤ 10 ms en el percentil 95 — objetivo de diseño provisional | Brief 5.5 | Medición con las sondas del runtime (`latency_report`, `starkpel-edge bench`), informada con entorno y comando; evaluación continua con `runtime_target_met` en la telemetría |
| RNF-03 | Latencia de extremo a extremo, del movimiento de la mano al fotón. | ≤ 80 ms en el percentil 95 — objetivo de diseño provisional | Brief 5.5 | No verificable en v0.1: requiere sensor y pantalla reales y un instrumento externo (por ejemplo, cámara de alta velocidad). En v0.1 solo se mide hasta la emisión del cuadro (`capture_to_frame_emit`) |
| RNF-04 | Cada etapa del lazo tiene una sonda de tiempo con histograma y percentiles p50, p95 y p99: captura → ingreso → gesto → fin del paso de simulación → emisión del cuadro. El informe se publica al cliente local y, resumido, a la nube. | Informe local cada 1 s — objetivo de diseño provisional | Brief 5.1, 5.5, 8.3 | Prueba automatizada del histograma contra un cálculo exacto con datos de semilla fija; validación del mensaje contra `contracts/jsonschema/` |
| RNF-05 | La nube nunca está en el lazo de tiempo real: ninguna etapa del lazo espera una respuesta de red. | Sin cifra | Brief 5.1 | Prueba automatizada: la sesión transcurre igual sin *broker* configurado; inspección del modelo de hilos |
| RNF-06 | Un consumidor lento (cliente WebSocket, agente, disco) no frena el lazo: se le descartan cuadros antiguos. Los ticks perdidos por retraso del propio lazo se cuentan y se informan. | Sin cifra | Análisis de borde e IoT | Prueba automatizada con un cliente que no lee: los ticks perdidos no aumentan |
| RNF-07 | Determinismo: la misma secuencia de entradas produce los mismos hashes de estado con el mismo binario y la misma arquitectura. Las decisiones que dependen del reloj entran al motor como datos registrados. | Sin cifra | Brief 5.1, 5.5 | Prueba automatizada: dos ejecuciones y una reproducción dan los mismos `state_hash`; `starkpel-edge replay` |
| RNF-08 | El supervisor degrada la calidad de simulación cuando el presupuesto de latencia se excede de forma sostenida, lo avisa y se recupera cuando la latencia vuelve al presupuesto. La degradación no pausa la interacción: el estado `degraded` sigue admitiendo gestos. | Umbral y ventana configurables; sus valores por defecto son objetivos de diseño provisionales | Brief 5.1, 5.5 | Prueba automatizada con latencias inyectadas como dato |
| RNF-09 | El enlace con el nodo periférico detecta su pérdida y lleva al estado seguro. | Latido del nodo a 50 Hz; pérdida tras más de 100 ms sin estado válido; el nodo declara pérdida del equipo de borde tras 500 ms sin latido — objetivos de diseño provisionales | Brief 5.8, 8.2 | Prueba automatizada en `firmware/pedal-node/` (en *host*) y en `edge/crates/starkpel-hid` con los vectores compartidos de `contracts/` |
| RNF-10 | Antirrebote del nodo periférico: la parada se activa sin espera y solo se libera tras un tiempo estable. | Embrague y auxiliar: 5 ms estables; parada: primera muestra abierta para activar y 50 ms estables para liberar; muestreo cada 1 ms — objetivos de diseño provisionales | Brief 8.2 | Prueba automatizada en *host* con secuencias de entrada sintéticas |

## 2. Seguridad

| Id | Requisito | Cifra | Origen | Método de verificación |
|---|---|---|---|---|
| RNF-11 | Ningún paquete de caso se carga, se almacena en la mesa ni se registra en la nube sin verificar antes el esquema del manifiesto, el SHA-256 y el tamaño de cada blob y la firma Ed25519 con una clave activa del *tenant*. Cada causa de rechazo tiene un error específico. | Sin cifra | Brief 5.7, 8.4 | Prueba automatizada de manipulación en `edge/crates/starkpel-scene`, `cloud/pipeline/` y `cloud/control-plane/`; prueba cruzada entre el escritor en Python y el lector en Rust |
| RNF-12 | Los usuarios se autentican con un JWT firmado con un algoritmo asimétrico de una lista fijada por configuración; se validan vencimiento, emisor y audiencia. | Sin cifra | Brief 5.9 | Prueba automatizada: token sin firma, algoritmo `none`, confusión de algoritmo, vencido, emisor o audiencia erróneos e identificador de clave desconocido son rechazados |
| RNF-13 | Aislamiento entre *tenants* forzado en la capa de datos: toda consulta pasa por un repositorio ligado al `tenant_id` del solicitante. Un recurso de otro *tenant* responde como inexistente. | Sin cifra | Brief 5.9; análisis de nube | Prueba automatizada genérica que recorre todos los *endpoints* con recurso |
| RNF-14 | La autorización por rol se declara en una única matriz; ningún *endpoint* queda sin regla explícita. `platform_admin` gestiona *tenants* y no lee datos clínicos. | Sin cifra | Análisis de nube | Prueba automatizada que recorre todos los *endpoints* registrados contra todos los roles |
| RNF-15 | Cada mesa tiene identidad propia (certificado X.509) y se conecta al *broker* con TLS mutuo. Solo publica en sus tópicos y solo se suscribe a los suyos. Un mensaje cuyo sobre no coincide con el tópico o con un dispositivo registrado y no revocado se descarta y se cuenta. | Sin cifra | Brief 5.8, 8.6 | Prueba automatizada del puente con identidad falsificada; inspección de la configuración de ACL en `deploy/`. El TLS mutuo contra un *broker* real no se ejecuta en el entorno de construcción |
| RNF-16 | Los documentos firmados (boleto de ensayo, manifiesto OTA, manifiesto del paquete) se verifican sobre la secuencia exacta de bytes firmada, sin canonicalizar. | Sin cifra | Brief 5.7, 8.7 | Prueba automatizada con los vectores de `contracts/`; verificación independiente en cada lenguaje |
| RNF-17 | Custodia de claves: la clave privada de firma de paquetes no llega nunca a la nube; las claves privadas de la CA de dispositivos y de firma de boletos se obtienen de un proveedor de claves abstracto; la clave privada del dispositivo se genera en la mesa y no sale de ella. | Sin cifra | Brief 5.8; análisis de nube | Inspección de la API (no existe ruta que reciba claves privadas); prueba automatizada del alta con CSR |
| RNF-18 | La auditoría del plano de control es solo-anexar y encadena hashes por *tenant*. Alterar o eliminar una fila se detecta. | Sin cifra | Brief 5.9 | Prueba automatizada de verificación de la cadena con una fila alterada |
| RNF-19 | El servidor local del runtime escucha por defecto solo en la interfaz de bucle local, valida todo mensaje entrante, limita su tamaño y desconecta al cliente que insiste en enviar mensajes inválidos. Las entradas simuladas de manos y de periférico solo se aceptan si la configuración lo habilita. | Sin cifra | Análisis de borde e IoT | Prueba automatizada con cliente hostil; inspección de la configuración por defecto |
| RNF-20 | Falla segura del periférico: el contacto de parada es normalmente cerrado; línea abierta, trama inválida persistente o enlace caído equivalen a parada activa y embrague suelto. | Sin cifra | Brief 5.4, 8.2 | Prueba automatizada: cortar el enlace lleva al estado seguro |
| RNF-21 | El repositorio no contiene secretos. Las claves y los certificados de prueba se generan al ejecutar las pruebas. | Sin cifra | Brief 3 | Inspección; los vectores públicos de `contracts/` están rotulados como tales |

## 3. Privacidad

| Id | Requisito | Cifra | Origen | Método de verificación |
|---|---|---|---|---|
| RNF-22 | La desidentificación ocurre dentro del hospital, antes de subir nada. La nube no recibe archivos DICOM: recibe geometría derivada y la constancia de desidentificación. | Sin cifra | Brief 5.1; análisis de nube | Inspección de la API (no hay ruta de subida de imagen); prueba automatizada de la lista blanca de contenidos del paquete |
| RNF-23 | La nube rechaza todo paquete con `source.kind = deidentified_study` que no traiga su constancia de desidentificación. | Sin cifra | Brief 5.1, 8.4 | Prueba automatizada en `cloud/control-plane/` y en `edge/crates/starkpel-scene` |
| RNF-24 | La constancia declara sus límites: perfil no validado, comprobación de anotaciones quemadas solo por el atributo declarado. Ningún texto del sistema presenta la desidentificación como garantía de anonimización. | Sin cifra | Brief 5.10 | Validación de la constancia contra `contracts/jsonschema/`; inspección del README de `cloud/pipeline/` |
| RNF-25 | Minimización de datos: los usuarios figuran en boletos y registros con identificadores opacos; no se registra quién observa; ningún campo del sistema está pensado para datos de pacientes; los campos de texto libre tienen longitud acotada y advierten de ello. | Sin cifra | Brief 9.4, 9.8; análisis clínico | Validación de esquemas (campos y longitudes); inspección de la interfaz |
| RNF-26 | Los registros de diagnóstico (*logs*) del borde y de la nube no contienen datos del caso ni valores de atributos identificadores. | Sin cifra | Análisis de nube; análisis de borde e IoT | Inspección; prueba automatizada del pipeline de que no registra valores de atributos identificadores |
| RNF-27 | Las lecturas de datos de casos y de sesiones quedan auditadas, además de las escrituras. | Sin cifra | Análisis de nube | Prueba automatizada: una lectura produce una fila de auditoría |
| RNF-28 | Eliminación: al eliminar un caso o una sesión, el borrado lógico es inmediato y el físico en el almacenamiento se completa en un plazo acotado; queda constancia en la auditoría sin datos del caso. | Borrado físico en un máximo de 30 días — objetivo de diseño provisional | Análisis de nube | Prueba automatizada del borrado lógico y físico con el almacenamiento local y con el compatible con S3 simulado. El plazo sobre copias de seguridad no es verificable sin un despliegue real |
| RNF-29 | El MVP solo admite casos sintéticos o de biblioteca desidentificados; no admite el estudio del propio paciente. | Sin cifra | Brief 6 (H6) | Inspección de los valores admitidos de `source.kind` en el contrato |

## 4. Disponibilidad

Los requisitos de esta sección describen un despliegue de producción que no existe todavía. Se
anotan como objetivos provisionales para orientar el diseño; ninguno se verifica en v0.1.

| Id | Requisito | Cifra | Origen | Método de verificación |
|---|---|---|---|---|
| RNF-30 | Disponibilidad del plano de control. Su caída no impide ensayar con casos y boletos ya sincronizados (RNF-40). | 99,5 % mensual — objetivo de diseño provisional | Análisis de nube | No verificable en v0.1: sondas externas sobre un despliegue real |
| RNF-31 | Recuperación ante desastre del plano de control. | Pérdida máxima de datos de 15 minutos y restablecimiento en 4 horas — objetivos de diseño provisionales | Análisis de nube | No verificable en v0.1: ejercicio de restauración sobre un despliegue real |
| RNF-32 | Tiempo de respuesta de la API del plano de control, sin contar la transferencia de blobs. | Percentil 95 de 300 ms en lecturas y 500 ms en escrituras — objetivos de diseño provisionales | Análisis de nube | No verificable en v0.1: prueba de carga sobre un despliegue real |
| RNF-33 | Propagación de un cambio de sombra deseada hasta una mesa conectada. | Percentil 95 de 5 s — objetivo de diseño provisional | Análisis de nube | No verificable en v0.1 con un *broker* real; la ruta funcional se prueba con un *broker* embebido |
| RNF-34 | El plano de control y el runtime exponen comprobaciones de vida y de disponibilidad para el orquestador de despliegue. | Sin cifra | Brief 8.3; análisis de nube | Prueba automatizada de las rutas de salud |
| RNF-35 | Las publicaciones pendientes hacia las mesas sobreviven a una caída del *broker*: se toman de una tabla de salida y se reenvían. | Sin cifra | Análisis de nube | Prueba automatizada del puente con caída y vuelta del *broker* embebido |
| RNF-36 | Una caída del proceso del runtime o un apagado abrupto no corrompen el almacén de casos ni el registro de sesión (RNF-42). | Sin cifra | Análisis de borde e IoT | Prueba automatizada de escritura interrumpida simulada |

## 5. Operación sin conexión

| Id | Requisito | Cifra | Origen | Método de verificación |
|---|---|---|---|---|
| RNF-40 | Con el caso y el boleto ya sincronizados, la mesa inicia, desarrolla y cierra una sesión completa sin conexión a la nube. | Sin cifra | Brief 5.1, 5.8 | Prueba automatizada: sesión completa sin *broker*; `starkpel-edge run --headless` |
| RNF-41 | Cola persistente de almacenar y reenviar para telemetría, eventos y referencias a registros de sesión, con tamaño máximo configurable. Al llenarse se descarta primero la telemetría más antigua; nunca se descartan eventos ni referencias a registros de sesión. Al reconectar se reenvía en orden. | Tamaño máximo configurable; su valor por defecto es un objetivo de diseño provisional | Brief 5.8; análisis de borde e IoT | Prueba automatizada de la cola (orden, descarte, tamaño máximo) y de corte y vuelta del *broker* embebido |
| RNF-42 | Tolerancia a apagados abruptos: el registro de sesión verifica hasta el último registro completo; la cola ignora un último registro corrupto; un paquete a medio descargar no entra en el almacén. | Sin cifra | Análisis de borde e IoT | Prueba automatizada con archivos truncados; vectores `session-log-chain` de `contracts/` |
| RNF-43 | Reconexión al *broker* con retroceso exponencial con tope y fluctuación. | Tope configurable; su valor por defecto es un objetivo de diseño provisional | Análisis de borde e IoT | Prueba automatizada con reloj manual y semilla inyectada |
| RNF-44 | La sincronización de casos es reanudable, usa un almacén direccionado por contenido y nunca elimina un caso que una sesión activa está usando. | Sin cifra | Brief 5.8 | Prueba automatizada contra un servidor HTTP local |
| RNF-45 | El boleto de ensayo se verifica localmente con el reloj de la mesa (firma, vigencia, dispositivo, caso, versión y hash). Su vigencia se acota porque sin conexión la mesa no conoce revocaciones ni retiradas. | Vigencia por defecto de 72 horas, configurable por *tenant* con un máximo de 7 días — objetivos de diseño provisionales | Brief 5.8, 8.7; análisis de nube | Prueba automatizada con reloj inyectado de todas las causas de rechazo; prueba de la ventana máxima al emitir |
| RNF-46 | Los comandos remotos son idempotentes por `cmd_id` y caducan; los mensajes de la mesa se deduplican por arranque y número de secuencia. | Sin cifra | Brief 8.6 | Prueba automatizada: un comando duplicado se ejecuta una sola vez; duplicados ignorados en el puente |
| RNF-47 | Una actualización de software nunca se inicia ni se aplica con una sesión de ensayo activa, y un fallo o un reinicio a mitad de la aplicación termina en la versión anterior. | Sin cifra | Brief 5.8 | Prueba automatizada de la máquina OTA con instalador simulado |

## 6. Observabilidad

| Id | Requisito | Cifra | Origen | Método de verificación |
|---|---|---|---|---|
| RNF-50 | La mesa publica métricas de salud de forma periódica, con el período tomado de la sombra. | Período por defecto de 10 s — objetivo de diseño provisional | Brief 8.6 | Prueba automatizada: las cargas publicadas validan contra `contracts/jsonschema/` |
| RNF-51 | La mesa publica resúmenes de los histogramas de latencia por etapa; la nube evalúa el objetivo de latencia y abre y cierra alertas por latencia sostenida fuera de presupuesto, mesa sin presencia y periférico desconectado. | Umbrales y ventanas configurables; sus valores por defecto son objetivos de diseño provisionales | Brief 5.9 | Prueba automatizada con secuencias temporales simuladas y reloj inyectado |
| RNF-52 | Los eventos y las alarmas de la mesa llevan código, severidad y estado (activada o despejada) según el contrato, y no se pierden sin conexión (RNF-41). | Sin cifra | Brief 8.6 | Validación contra `contracts/jsonschema/device-event.schema.json` |
| RNF-53 | El registro de sesión contiene todas las entradas, órdenes, eventos de gestos, transiciones del supervisor, hashes de estado periódicos, métricas, medidas, anotaciones, traspasos, cambios de armado y eventos de riesgo necesarios para reproducir y analizar la sesión. | Período del hash de estado configurable; su valor por defecto es un objetivo de diseño provisional | Brief 5.5, 8.5 | Prueba automatizada: cada línea valida contra el esquema y la reproducción coincide |
| RNF-54 | Contadores visibles de lo que se descarta: tramas del periférico inválidas, ticks perdidos, cuadros descartados a clientes lentos, mensajes MQTT rechazados, telemetría descartada por la cola. | Sin cifra | Brief 8.2; análisis de borde e IoT | Prueba automatizada de cada contador; inspección de la telemetría |
| RNF-55 | La mesa informa su almacenamiento y avisa antes de quedarse sin espacio para el registro de sesión. El tamaño del registro por hora de sesión está por medir. | Umbral de aviso configurable; su valor por defecto es un objetivo de diseño provisional | Análisis de borde e IoT | Prueba automatizada de la alarma `storage_low`; medición pendiente del tamaño del registro con `starkpel-edge` |
| RNF-56 | Toda decisión del supervisor (pausa, parada, degradación, falla) queda registrada con su motivo y es visible en la interfaz. | Sin cifra | Brief 5.5 | Prueba automatizada de la tabla de transiciones |

## 7. Mantenibilidad

| Id | Requisito | Cifra | Origen | Método de verificación |
|---|---|---|---|---|
| RNF-60 | `contracts/` es la fuente de verdad de formatos y protocolos. Cada componente valida en sus pruebas lo que emite y lo que recibe contra esos esquemas, y ninguno los cambia de forma unilateral. | Sin cifra | Brief 7, 8 | Prueba automatizada de validación en cada componente; validación de los propios contratos |
| RNF-61 | El hardware se integra detrás de interfaces adaptadoras propias, con adaptadores simulados probados. Ningún código llama a SDK de fabricantes. | Sin cifra | Brief 1, 5.1 | Inspección de dependencias; toda la batería se ejecuta sin hardware |
| RNF-62 | El modelo de tejido es un *plugin* detrás de una interfaz; el runtime no depende de la implementación XPBD. | Sin cifra | Brief 5.1 | Inspección; prueba con un modelo de tejido alternativo de prueba |
| RNF-63 | El software es agnóstico del procedimiento: herramientas habilitadas, vistas, pasos, medidas, vocabulario de anotaciones, abordajes y umbrales vienen de la plantilla de procedimiento del paquete. | Sin cifra | Brief 1 | Prueba automatizada con una plantilla distinta de la de referencia |
| RNF-64 | Lo que escribe un lenguaje y lee otro tiene prueba cruzada o vectores compartidos: paquete de caso (Python ↔ Rust), tramas del periférico (C ↔ Rust), documentos firmados, cadena del registro de sesión, tramas binarias del WebSocket (Rust ↔ TypeScript). | Sin cifra | Brief 5.7, 5.8 | Prueba automatizada con los vectores de `contracts/`; demostración de `tools/e2e/` |
| RNF-65 | La especificación OpenAPI del plano de control se genera del código, se versiona en `contracts/` y una prueba detecta si quedó desactualizada. | Sin cifra | Brief 5.9 | Prueba automatizada de deriva |
| RNF-66 | Todo formato lleva versión (`bundle_format`, `ticket_format`, versión del protocolo serie, `schema` de los mensajes). Una versión desconocida se rechaza con un error específico; nunca se interpreta a ciegas. | Sin cifra | Brief 8 | Prueba automatizada con versiones desconocidas |
| RNF-67 | Cada componente compila sin advertencias relevantes y pasa sus pruebas en el entorno de construcción; lo que no se puede ejecutar allí se declara en su README como no ejecutado. Nada no implementado se presenta como hecho. | Sin cifra | Brief 2, 7 | Ejecución de la batería completa; inspección de la sección «Límites / no implementado» de cada README |
| RNF-68 | El plano de control es un monolito modular con almacenamiento abstracto (sistema de archivos local y compatible con S3) y base de datos portable entre el motor de pruebas y el de producción. El despliegue de referencia es agnóstico de proveedor. | Sin cifra | Brief 5.1, 5.2, 5.9 | Prueba automatizada de ambas implementaciones de almacenamiento con la misma batería; los manifiestos de `deploy/` no se ejecutan en el entorno de construcción |

## 8. Usabilidad con gestos

Los parámetros de esta sección son valores iniciales. Ninguno se ha probado con personas ni con
un sensor real: todos están por validar (hipótesis H3).

| Id | Requisito | Cifra | Origen | Método de verificación |
|---|---|---|---|---|
| RNF-70 | Embrague contra activaciones involuntarias: los gestos solo actúan con el pedal de embrague pisado o con un embrague equivalente configurable. | Sin cifra | Brief 5.4 | Prueba automatizada: sin embrague la escena no cambia |
| RNF-71 | Los reconocedores de gestos son máquinas de estados con histéresis y tiempo de permanencia; las posiciones se filtran por articulación con un filtro 1€ y las manos con confianza baja no actúan. | Umbrales, tiempos de permanencia y parámetros del filtro configurables; sus valores por defecto son objetivos de diseño provisionales | Brief 5.4 | Prueba automatizada con las poses de `contracts/` y con trazas con ruido de semilla fija |
| RNF-72 | La herramienta se cambia sin tocar una pantalla: una pulsación corta del pedal auxiliar pasa a la siguiente; una pulsación larga arma una herramienta destructiva. Un facilitador puede hacer lo mismo desde la consola. | Pulsación larga de al menos 600 ms — objetivo de diseño provisional | Brief 9.3 | Prueba automatizada de la distinción entre pulsación corta y larga con entradas de periférico sintéticas |
| RNF-73 | Una herramienta armada se desarma sola tras un tiempo con el embrague suelto. | Tiempo configurable; su valor por defecto es un objetivo de diseño provisional | Brief 9.3 | Prueba automatizada con reloj inyectado |
| RNF-74 | Indicadores permanentes, legibles por todo el equipo: herramienta, armado, embrague, modo, estado del supervisor, operador, fase, escala y origen del caso. Los estados se distinguen por algo más que el color. | Sin cifra | Brief 9.3; análisis clínico | Prueba de interfaz en `simulator/`; inspección |
| RNF-75 | Ayudas de precisión sin háptica: escalado de movimiento, filtrado de temblor, ayudas visuales de proximidad y ajuste a superficie; con registro de métricas de error de puntería. | Factores de escala y distancias de ajuste configurables; sus valores por defecto son objetivos de diseño provisionales | Brief 5.4 | Prueba automatizada de cada ayuda; que las ayudas basten es la hipótesis H3 y no se verifica con software |
| RNF-76 | Recuperación de errores: toda maniobra del modo ensayo se puede deshacer, el ensayo se puede reiniciar y hay dos ranuras de instantánea (A y B) para comparar alternativas. | Sin cifra | Contratos (`runtime-command`) | Prueba automatizada de `undo`, `reset` y `snapshot` |
| RNF-77 | Los rótulos de la interfaz están en español por defecto, se definen con claves de internacionalización y existe un segundo idioma (inglés). | Sin cifra | Brief 9.7 | Prueba de interfaz que cambia de idioma; inspección de que no hay rótulos fijos en el código |
| RNF-78 | Todo el sistema se puede usar y demostrar sin hardware: manos virtuales con ratón y teclado, pedal y parada con teclas, y reproducción de guiones de entrada. | Sin cifra | Brief 5.1, 5.11 | Prueba de interfaz en `simulator/`; demostración de `tools/e2e/` |
| RNF-79 | Los avisos durante el ensayo son pocos y específicos, y cada uno dice a qué estructura o medida se refiere. No se usan indicadores que califiquen la adecuación clínica (RC-30). | Sin cifra | Análisis clínico | Inspección de los códigos de aviso del contrato y de la interfaz |

## 9. Requisitos sin cifra pendientes de decisión

Estos puntos necesitaban una decisión que este documento no toma. La columna de la derecha indica
dónde quedó cada uno; lo resuelto son **propuestas de diseño** sin validar, reunidas en
[12-supuestos-y-limites.md](12-supuestos-y-limites.md).

| Tema | Qué faltaba decidir | Dónde quedó |
|---|---|---|
| Instante exacto que cierra el tramo de RNF-02 | Si «estado de escena emitido» es la entrega al canal de salida o la escritura en el socket. La sonda del contrato es `ingress_to_frame_emit`. | Propuesta: la entrega de la instantánea al canal de salida ([07, sección 3.1](07-borde-tiempo-real.md#31-instantes-y-etapas)). El retardo posterior hasta el envío no se mide en v1 (límite declarado). |
| Vigencia del certificado de dispositivo y política de renovación | Los análisis de nube y de borde proponían plazos distintos; ninguno está validado (UC-29). | Propuesta: valor configurable, sin renovación automática en v0.1 ([08, sección 2.1](08-iot-dispositivo-y-flota.md#21-identidad)). |
| Mecanismo de autenticación HTTPS de la mesa | Certificado de cliente o credencial de corta duración a cambio de una prueba de posesión de la clave (UC-24, UC-31). | Propuesta: token de dispositivo de vida corta ([08, sección 2.3](08-iot-dispositivo-y-flota.md#23-autenticación-de-la-mesa-por-https)). |
| Aviso al operador cuando el boleto vence, se revoca o el caso se retira durante una sesión en curso | El contrato de documentos firmados ya fija que la sesión iniciada no se interrumpe. Falta decidir si la mesa lo avisa en ese momento y cómo (UC-08, UC-09). | **Sigue abierto** ([12, sección 11](12-supuestos-y-limites.md#11-preguntas-abiertas)). |
| Vigencia por defecto y máxima del boleto (RNF-45) | Los valores de RNF-45 son provisionales; el análisis de arquitectura sugería una ventana más corta. | **Sigue abierto**: por decidir con cirujanos y con quien opere la flota ([12, sección 11](12-supuestos-y-limites.md#11-preguntas-abiertas)). |
| Dimensionamiento de un despliegue | No hay datos de uso. Cualquier cifra de *tenants*, mesas o sesiones sería un supuesto de dimensionamiento para pruebas de carga, no un dato. | **Sigue abierto**. |
