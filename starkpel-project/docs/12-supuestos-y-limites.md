# 12 · Supuestos y límites

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

Lista única de lo que la arquitectura **da por supuesto**, de lo que **no se ha verificado**, de
lo que **no está implementado** y de lo que queda **fuera de alcance**. Si otro documento parece
afirmar más de lo que aquí consta, vale este.

## Cómo leer este documento

- Reúne los límites dispersos en los documentos 05 a 11 y en los ADR, y añade los que solo
  aparecen aquí. Los supuestos clínicos (SC-xx) y las hipótesis (H1 a H6) están en
  [00](00-contexto-y-alcance.md) y [03](03-consideraciones-clinicas.md) y no se repiten: aquí
  solo figura lo que la arquitectura necesita de ellos.
- «Sin verificar» significa que nadie lo comprobó en el entorno de construcción, no que sea
  falso.
- Este documento se escribió en la etapa de diseño. El estado real de cada componente lo dice su
  README, y la auditoría final del proyecto puede añadir límites que aquí no se previeron.

## 1. Estado general

| Afirmación | Estado |
|---|---|
| Los documentos 05 a 11 describen un diseño | Cierto; todo en ellos está «Planificado» |
| El sistema es un dispositivo médico o apto para uso clínico | **Falso.** Es un prototipo de investigación |
| Alguna cifra de latencia de estos documentos es una medida | **Falso.** Todas son objetivos de diseño provisionales o cotas supuestas |
| El comportamiento del tejido simulado predice el del tejido real | **Falso.** No hay validación biomecánica |
| La desidentificación garantiza el anonimato | **Falso.** Es un subconjunto declarado y sin validar |
| El despliegue de referencia funciona | **Sin verificar.** No se ejecutó |

## 2. Supuestos sobre hardware (ninguno verificado)

| # | Supuesto | Si no se cumple |
|---|---|---|
| HW-01 | Existirá una pantalla de campo de luz que acepte un mosaico de vistas descrito por parámetros geométricos | La geometría multivista habría que rehacerla para el formato que exija el fabricante |
| HW-02 | Existirá un sensor de manos que entregue 26 articulaciones por mano, con confianza y marca de tiempo de captura referible al reloj del runtime | Cambian el modelo de mano, los reconocedores y la sonda de captura |
| HW-03 | La latencia del sensor y la de la pantalla caben, sumadas al tramo de software, en el objetivo de extremo a extremo | El objetivo de 80 ms no sería alcanzable con ese hardware |
| HW-04 | El equipo de la mesa puede simular una malla útil dentro del tick (hipótesis H2) | Mallas más gruesas, menos calidad o un modelo distinto |
| HW-05 | El nodo periférico será un microcontrolador con un puerto serie o USB-CDC y temporizadores de milisegundo | Hay que adaptar la capa de hardware del firmware |
| HW-06 | El enlace entre el nodo y el equipo es un cable corto dentro del mueble | Un enlace expuesto necesitaría autenticación |
| HW-07 | El equipo tiene reloj de tiempo real con respaldo o sincroniza la hora antes de la primera sesión | Sin reloj fiable ningún boleto autoriza |
| HW-08 | El equipo cifra su disco y arranca solo software autorizado | Los casos y sesiones de una mesa robada quedarían legibles |
| HW-09 | El sistema operativo reinicia el proceso cuando termina y permite dar prioridad al hilo del lazo | La vigilancia de avance pierde su segunda mitad; los percentiles empeoran |

## 3. Supuestos sobre software e infraestructura de terceros

| # | Supuesto | Estado |
|---|---|---|
| I-01 | Un *broker* MQTT 3.1.1 admite QoS 1, mensajes retenidos, *Last Will*, cargas de 64 KiB e identificadores de cliente con la forma de `device_id` | Sin verificar con un producto real; las pruebas usan un *broker* embebido |
| I-02 | El *broker* puede tomar la identidad del certificado de cliente y aplicar ACL por patrón de tópico | Sin verificar |
| I-03 | El *broker* puede dejar de aceptar una mesa revocada | Sin verificar; por eso una identidad revocada no se reutiliza |
| I-04 | El *broker* y las bibliotecas TLS admiten certificados ECDSA P-256 | Sin verificar |
| I-05 | El proveedor de identidad del hospital emite `tenant_id` y roles como atributos del token, con un algoritmo asimétrico | Sin verificar; las pruebas emiten sus propios tokens |
| I-06 | Un servicio de custodia de claves puede firmar con Ed25519 y actuar como CA sin exportar las claves | Sin verificar; solo existe el proveedor local de desarrollo |
| I-07 | El almacén de objetos elegido es compatible con la interfaz S3 que usa el adaptador | Sin verificar más allá de las pruebas con un simulacro |
| I-08 | La base de datos de producción se comporta como la de pruebas para el SQL que se usa | El código evita funciones específicas; la portabilidad completa no está demostrada |
| I-09 | La entrada HTTPS del despliegue termina TLS y conserva las cabeceras de autenticación | Sin verificar |
| I-10 | Las redes del hospital permiten conexiones salientes de la mesa a la nube | Supuesto de despliegue |

## 4. Lo que la arquitectura toma de los supuestos clínicos

| Tema | Supuesto | Dónde pesa |
|---|---|---|
| Utilidad | Ensayar sobre un modelo 4D cambia o afina el plan (H1) | No lo demuestra ningún software; el diseño solo deja datos para evaluarlo (plan inicial y final) |
| Escenario | La miectomía septal sobre un fantoma sintético es un caso de referencia razonable | Plantilla, marcas y umbrales son **ilustrativos** |
| Avisos | El grosor residual y la distancia a marcas son señales útiles | Los umbrales no tienen respaldo clínico; el sistema no califica maniobras |
| Perforación | Debe poder ocurrir y quedar registrada, no impedirse | Decisión del brief; por validar con cirujanos |
| Gestos | Pinza, agarre, palma abierta y un pedal de embrague bastan para el escenario | Sin estudio con usuarios |
| Operador | Un solo operador a la vez; el facilitador elige quién | No hay prueba de identidad en la mesa |

## 5. Cifras provisionales, sin medir

Todas son **objetivos de diseño provisionales** o valores por defecto propuestos.

| Cifra | Valor | Dónde |
|---|---|---|
| Tramo de software del lazo, percentil 95 | 10 ms | RNF-02; [07](07-borde-tiempo-real.md) |
| Extremo a extremo, percentil 95 | 80 ms | RNF-03; no verificable en v0.1 |
| Frecuencia del tick | 120 Hz | [07](07-borde-tiempo-real.md) |
| Ticks sin cuadro válido para declarar pérdida de seguimiento; ticks válidos para recuperarla | 12; 36 | [07](07-borde-tiempo-real.md) |
| Pulsación larga del pedal auxiliar | 600 ms | RNF-72; contrato del periférico; el valor en vigor lo anuncia `hello.inputs.aux_long_press_ms` del contrato del WebSocket |
| Degradación de calidad: ventana; cómputo del tick que la provoca; cómputo que permite recuperar; espera | 240 ticks; 6,0 ms; 3,0 ms; 30 s | [07, sección 4](07-borde-tiempo-real.md#4-política-ante-el-exceso-de-presupuesto) |
| Vigilancia de avance del lazo; reinicio | 250 ms; 5 s | [07](07-borde-tiempo-real.md) |
| Sincronización a disco del registro de sesión | 1 s | [07](07-borde-tiempo-real.md) |
| Volumen del registro de sesión | **Sin medir.** Único dato medido: 908 bytes ocupa el registro `input_hands` de una mano en el vector del contrato; a 120 Hz eso da unos 0,39 GB por hora y mano (aritmética, no medida) | [07, sección 6.1](07-borde-tiempo-real.md#61-registro-de-sesión) |
| *Keep-alive* MQTT; carga máxima | 30 s; 65 536 bytes | Contrato MQTT |
| Período de telemetría | 10 s | Contrato MQTT |
| Reconexión: retroceso | De 1 s a 60 s | [08](08-iot-dispositivo-y-flota.md) |
| Cola de almacenar-y-reenviar | 64 MiB | [08](08-iot-dispositivo-y-flota.md) |
| Tolerancia de retroceso del reloj | 5 minutos | Contrato de documentos firmados |
| Vigencia del certificado de dispositivo | 180 días | [08](08-iot-dispositivo-y-flota.md); los análisis proponían plazos distintos |
| Aserción de dispositivo; token de dispositivo | 60 s; 10 minutos | [08](08-iot-dispositivo-y-flota.md) |
| Vigencia de un boleto: por defecto; máxima | 72 horas; 7 días | RNF-45; [09](09-nube.md). El análisis de arquitectura sugería 24 horas (pregunta Q-16) |
| Conservación local de un registro ya subido | 7 días | [08](08-iot-dispositivo-y-flota.md) |
| Alertas: ventanas de latencia; mesa sin presencia; periférico | 3 ventanas; 15 minutos; 60 s | [09](09-nube.md) |
| Borrado físico tras una eliminación | 30 días como máximo | RNF-28 |
| Disponibilidad, recuperación y tiempos de respuesta de la nube | RNF-30 a RNF-33 | No verificables en v0.1 |

No hay cifras de dimensionamiento (número de *tenants*, mesas o sesiones): no existen datos de
uso.

## 6. No implementado en v0.1

Son puntos de extensión con interfaz definida y, como mucho, una implementación simulada.

| Qué | Lo que hay en su lugar |
|---|---|
| Controlador de la pantalla de campo de luz | Visor web y cálculo de cámaras y mosaico |
| Adaptador del sensor de manos | Manos por WebSocket, por guion de entrada o por reproducción |
| Calibración espacial del sensor y medición de la latencia de extremo a extremo (UC-22) | Transformación identidad; sondas del tramo de software |
| Placa del nodo periférico y puerto serie real | Firmware compilado y probado en *host*; transporte simulado |
| Segmentación de imagen a malla (`segment`) | Interfaz de la etapa y un mensaje de error; el camino completo es el del fantoma |
| Instalador de actualizaciones con particiones y gestor de arranque | Instalador simulado |
| Distribución de artefactos de actualización desde la nube | Registro del manifiesto firmado y su referencia en la sombra |
| Elemento seguro para la clave de la mesa | Archivo con permisos restringidos |
| Proveedor de claves sobre un servicio de custodia | Proveedor local de desarrollo |
| Integración con un proveedor de identidad real | Tokens emitidos por las pruebas |
| Consola web de administración | La API |
| Renovación de certificados, suspensión de mesas, borrado remoto | Repetir el alta; revocar |
| Distribución de claves públicas nuevas a mesas ya dadas de alta | Repetir el alta |
| Retención automática por plazo; bloqueo de eliminación; baja completa de un *tenant* | Eliminación a petición |
| Registro de plantillas de procedimiento como recurso de la nube | La plantilla va dentro del paquete |
| Proceso de trabajos diferidos; métricas de la nube en un endpoint | Trabajo dentro de la petición; contadores en los registros |
| Exportación consolidada para evaluar hipótesis (UC-38) | Los datos están en los registros de sesión |
| Tarea guiada de puntería con dianas | Solo la muestra de error como registro `metric` |

## 7. Fuera de alcance

- Uso con pacientes o con el estudio del propio paciente.
- Cualquier afirmación de eficacia, seguridad clínica o adecuación de un plan.
- Certificación de la parada: es una pausa con falla segura, **no** una parada de emergencia
  certificada.
- Háptica, sangre, sutura, desgarro, colisiones detalladas y recálculo del movimiento cardíaco
  tras una maniobra.
- Varios operadores simultáneos, puntero de observador, cambio de herramienta por voz o por
  menú gestual.
- Análisis jurídico, de cumplimiento o regulatorio: se mencionan solo como marco por verificar
  con asesoría legal.
- Pruebas de carga, de penetración y de recuperación ante desastre.

## 8. Riesgos residuales aceptados en el diseño

| Riesgo | Por qué se acepta en v0.1 | Mitigación parcial |
|---|---|---|
| Una revocación o una retirada no alcanzan a una mesa sin conexión | La mesa debe poder ensayar sin red | Boletos de vigencia corta |
| Una sesión en curso no se interrumpe si su boleto deja de valer | Lo fija el contrato; interrumpir un ensayo es peor | No se puede iniciar otra |
| Cualquier proceso del equipo puede enviar órdenes al runtime | El WebSocket local no se autentica | Escucha solo en bucle local |
| Quien esté presente puede ser elegido operador | No hay prueba de identidad en la mesa | El boleto limita la lista |
| Una mesa comprometida puede fabricar un registro coherente | La cadena no está firmada | Ancla por otro canal |
| Quien controle la base de datos puede reescribir la auditoría | No hay puntos de control externos | La cadena detecta cambios parciales |
| Un embrague atascado o un lazo de parada en cortocircuito no se detectan | Un solo contacto por entrada | Parada independiente; gesto de pausa; prueba funcional propuesta |
| Un error de seguimiento plausible se interpreta como gesto | No hay forma de distinguirlo | Embrague, armado, deshacer, evento de riesgo |
| Un fallo del agente puede tumbar el proceso del lazo | Un solo proceso | El nodo detecta la ausencia de latido |
| La telemetría publicada mientras el puente está caído se pierde | Una sola réplica; el *broker* no guarda para ausentes | Los estados retenidos y los eventos encolados no se pierden |
| La geometría de un caso podría permitir reconocer a una persona | No se evalúa | Solo casos de biblioteca; decisión del hospital |
| Una mesa dada de alta puede arrancarse en configuración de desarrollo y ensayar sin boleto | El contrato admite esa configuración y no hay arranque verificado que la impida | Queda rotulada en el visor y en el registro; la nube señala la sesión si se sube (T-26 de [10](10-seguridad-y-privacidad.md)) |
| El modelo no lleva ejes anatómicos: una orientación o lateralidad equivocada solo la detecta quien aprueba | El contrato v1 del paquete define un marco en metros, sin ejes anatómicos | Punto 11 de la lista de aprobación de [03](03-consideraciones-clinicas.md); pregunta Q-17 |

## 9. Puntos abiertos de los documentos 01 y 02 que esta arquitectura resuelve

Son **propuestas** de la etapa de diseño; quien construya puede refinarlas y debe documentarlo.

| Punto abierto | Decisión de arquitectura | Dónde |
|---|---|---|
| Autenticación HTTPS de la mesa | Token de dispositivo de vida corta con prueba de posesión de la clave del certificado | [08, 2.3](08-iot-dispositivo-y-flota.md#23-autenticación-de-la-mesa-por-https) |
| Vigencia y renovación del certificado | 180 días por defecto, configurable; sin renovación automática: se repite el alta | [08, 2.1](08-iot-dispositivo-y-flota.md#21-identidad) |
| Distribución de claves nuevas o revocadas a las mesas | En v0.1, repitiendo el alta; después, un documento de confianza firmado | [08, 2.2](08-iot-dispositivo-y-flota.md#22-alta-uc-20) |
| Aviso al operador si el permiso deja de valer durante la sesión | No se interrumpe; **el aviso queda sin definir** porque el contrato v1 no tiene un código para ello | [06, 4.7](06-modelo-de-dominio.md#47-sesión) |
| Quién emite boletos y quién publica | `case_engineer` y `tenant_admin` para ambas | [09, 3](09-nube.md#3-superficie-de-la-api) |
| Directorio de usuarios del plano de control | Referencia mínima por `user_id`, creada al presentar un token válido; sin nombres | [06, 2](06-modelo-de-dominio.md#2-entidades-del-contexto-de-gobierno) |
| Revisión del modelo antes de aprobarlo (D6) | Runtime en configuración de desarrollo, sin boleto, en un equipo que no es una mesa dada de alta | [05, 8.2](05-arquitectura.md#82-iniciar-una-sesión-con-boleto-uc-10) |
| Paquete nuevo sobre un caso publicado (D20) | No se admite sin retirarlo antes | [06, 4.1](06-modelo-de-dominio.md#41-caso) |
| Instante que cierra el tramo de RNF-02 | La publicación de la instantánea por el lazo, no la escritura en el socket | [07, 3.1](07-borde-tiempo-real.md#31-instantes-y-etapas) |
| Mesa revocada que vuelve a la flota | Se registra como mesa nueva, con otro `device_id` | [06, 4.3](06-modelo-de-dominio.md#43-mesa-y-certificado) |

La revisión final de la documentación añadió estas decisiones, también **provisionales**, donde
los documentos dejaban adivinar al constructor:

| Punto que quedaba ambiguo | Decisión provisional | Dónde |
|---|---|---|
| Cuándo se degrada la calidad | Si el tramo de software supera su objetivo (RNF-02) o si el cómputo del tick supera un umbral, en una ventana de 240 ticks; la alarma `latency_target_exceeded` acompaña a la condición | [07, 4](07-borde-tiempo-real.md#4-política-ante-el-exceso-de-presupuesto) |
| Embrague suelto a mitad de una acción | La retracción se suelta, la selección de resección se descarta, la incisión se detiene y conserva lo retirado | [07, 7.4](07-borde-tiempo-real.md#74-embrague-y-máquina-de-interacción) |
| `two_hand_pinch` mientras se usan las dos manos | Solo se reconoce con la herramienta `navigate` | [07, 7.3](07-borde-tiempo-real.md#73-rasgos-y-reconocedores) |
| Qué medida se toma y con qué etiqueta se anota | El contrato v1 no tiene comando para elegirlo: se sigue el orden de la plantilla y la primera etiqueta del vocabulario | [07, 7.4](07-borde-tiempo-real.md#74-embrague-y-máquina-de-interacción) |
| Nombres de las métricas de puntería | `pointing.snap_distance`, `pointing.confirm_jitter`, `pointing.error_norm`, en metros | [07, 7.5](07-borde-tiempo-real.md#75-ayudas-de-precisión-y-métricas-de-puntería) |
| Sesión subida desde una configuración de desarrollo | Se indexa señalada y se audita | [09, 4.3](09-nube.md#43-recepción-de-un-registro-de-sesión-uc-31) |

## 10. Dónde los análisis previos y los contratos no coincidían

En todos los casos prevalecen los contratos y las decisiones vinculantes del proyecto.

| Tema | Lo que proponía un análisis | Lo que vale |
|---|---|---|
| Entrega de boletos a la mesa | Descarga por HTTPS | Dentro de la sombra deseada (`tickets`) |
| Retirada de un caso | Archivarlo | Estado propio `withdrawn` y lista `withdrawn_cases` |
| Constancia de desidentificación | Documento firmado aparte, con su propia clave | Dentro del manifiesto firmado del paquete |
| Origen de un caso | Tres clases, incluida la del propio paciente | `synthetic_phantom` o `deidentified_study` |
| Estados del supervisor | Estados internos y causas adicionales (sobrecarga, contrapresión del grabador, pérdida de salida) | Los siete estados y las once causas del contrato |
| Cola de almacenar-y-reenviar llena | Descartar también eventos de severidad baja | Los eventos nunca se descartan |
| Percentiles de latencia en la nube | Cubetas de histograma para reagregar ventanas | Resumen por etapa sin cubetas |
| Procesos de la nube | API, puente y trabajos diferidos | API y puente |
| Roles de usuario | Guardados en la base de datos del plano de control | En el token del proveedor de identidad |
| Autenticación HTTPS de la mesa | Los dos análisis diferían (certificado de cliente o token) | Token de dispositivo (propuesta de este diseño) |
| Vigencia del certificado | 90 o 180 días | 180 por defecto, configurable, sin validar |

## 11. Preguntas abiertas

| # | Pregunta | Por qué importa |
|---|---|---|
| Q-01 | El retardo entre la publicación de una instantánea y su envío efectivo por cada salida no pertenece a ninguna etapa del contrato v1. ¿Se añade una etapa? | Es parte del retardo que percibe el usuario y hoy no se mide |
| Q-02 | Si la calidad `low` tampoco cabe en el presupuesto, el runtime sigue en `degraded` e informa. ¿Debe impedir el modo ensayo? | El contrato no tiene esa condición y RNF-08 excluye pausar por degradación |
| Q-03 | La pérdida del adaptador de la pantalla real no tiene condición en el supervisor. ¿Se añade en la versión 2 del contrato? | El equipo no vería la escena y podría seguir modificándola |
| Q-04 | El grosor residual se calcula sobre la configuración de reposo, pero `TissueModel` solo ofrece la consulta en la configuración actual. ¿Se amplía la interfaz o el runtime mantiene su estructura? | Es el punto con más incertidumbre de [07, sección 8.4](07-borde-tiempo-real.md#84-grosor-residual-avisos-y-eventos-de-riesgo) |
| Q-05 | Los observadores no se distinguen por sensor. ¿Qué ocurre si la mano de un observador entra en el volumen? | Podría interpretarse como gesto del operador |
| Q-06 | Volumen del registro: ¿compresión, cuantización o menor tasa de registro de las manos? | El tamaño está sin medir y condiciona disco y subida |
| Q-07 | ¿Cómo se avisa al operador de que el boleto venció o el caso se retiró durante la sesión? | Sin código de aviso en el contrato v1 |
| Q-08 | Con el disco casi lleno, ¿con qué código se rechaza `start_session`? | El contrato tiene el aviso `storage_low` pero no un motivo de rechazo |
| Q-09 | ¿Qué *broker* se usa y cómo se le comunican altas y revocaciones? | Las ACL son la primera barrera entre mesas y no están probadas |
| Q-10 | ¿Quién custodia y cómo se rota la clave de firma de versiones de software? | No está definido |
| Q-11 | ¿Qué plazos de retención aplican a casos, sesiones, telemetría y auditoría? | Dependen de cada hospital y del marco legal |
| Q-12 | El campo `acting` del evento de gesto solo refleja si la interacción está habilitada; no dice si el gesto se ignoró por la regla de inicio nuevo (RC-54) o por falta de armado. ¿Se añade un campo en la versión 2 del contrato? | Hoy el visor no puede explicar por qué un gesto visible no hizo nada |
| Q-13 | ¿Debe la mesa firmar el último registro de la sesión? | Autenticaría el origen del registro |
| Q-14 | ¿Es aceptable que una persona deba haber iniciado sesión una vez para figurar en un boleto? | Consecuencia del directorio mínimo de usuarios |
| Q-15 | ¿Conviene que el puente tenga más de una réplica? | Hoy la telemetría publicada durante su caída se pierde |
| Q-16 | ¿Cuál debe ser la vigencia por defecto y la máxima de un boleto? RNF-45 fija 72 horas y 7 días; el análisis de arquitectura sugería 24 horas | Una vigencia larga alarga el tiempo en que una revocación no alcanza a una mesa sin conexión; una corta complica la logística. Lo deciden el responsable del proyecto y cada hospital |
| Q-17 | ¿Hace falta un indicador permanente de orientación anatómica y una protección contra la imagen en espejo? El contrato v1 del paquete no define ejes anatómicos | Ensayar sobre un modelo invertido enseñaría un abordaje equivocado. Requiere el criterio de un cirujano y, probablemente, la versión 2 del contrato |
| Q-18 | Al soltar el embrague, ¿debe mantenerse la retracción (como un separador que se deja puesto) en lugar de soltarse? | La propuesta de v0.1 la suelta por sencillez; un cirujano puede preferir lo contrario |
| Q-19 | ¿Se añade al contrato un comando para elegir desde la consola la definición de medida y la clase, la etiqueta y el texto de una anotación? | En v0.1 se sigue el orden de la plantilla; no se puede repetir una medida concreta ni escribir una nota |

## 12. Lo que el entorno de construcción no permite comprobar

- Nada que requiera hardware: pantalla, sensor, placa, puerto serie, latencia de extremo a
  extremo.
- Nada que requiera contenedores o un clúster: Compose, Kubernetes, políticas de red, sondas.
- Ningún *broker* MQTT de producción ni sus ACL por certificado.
- Ningún proveedor de identidad, servicio de custodia de claves ni almacén de objetos reales.
- El comportamiento con datos reales: no hay ni debe haber estudios de pacientes en el proyecto.
- La usabilidad: no hubo sesiones con cirujanos.

Lo que sí se comprobó al escribir estos documentos, y se repitió en la revisión final sobre
todos los documentos de `docs/`, es su forma: que cada diagrama Mermaid se analiza sin error, que
los enlaces relativos y sus anclas apuntan a archivos y secciones existentes, que las rutas de
`contracts/` citadas existen (salvo `contracts/openapi.json`, que exporta el plano de control) y
que los identificadores UC, RNF, RC, INV, PT y ADR citados están definidos. Eso no dice nada
sobre si el diseño es correcto.
