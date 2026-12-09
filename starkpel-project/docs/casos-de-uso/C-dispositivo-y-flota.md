# C · Dispositivo y flota (UC-20 a UC-29)

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

Casos de uso de la mesa como dispositivo gestionado: su identidad, su arranque, su nodo
periférico, su sincronización con la nube, su funcionamiento sin conexión, su vigilancia, sus
comandos remotos, su actualización y su baja.

Catálogo y actores: [../01-casos-de-uso.md](../01-casos-de-uso.md). Requisitos RNF-xx:
[../02-requisitos-no-funcionales.md](../02-requisitos-no-funcionales.md). Reglas RC-xx:
[../03-consideraciones-clinicas.md](../03-consideraciones-clinicas.md). Las excepciones comunes
de las operaciones sobre la API del plano de control (EC-1 a EC-6) están definidas en
[A-preparacion-de-casos.md](A-preparacion-de-casos.md) y valen también aquí.

La semántica exacta de tópicos, sombra, comandos, actualización, protocolo serie y documentos
firmados está en `contracts/`, que prevalece sobre este documento.

**Principio que atraviesa todo este archivo.** La nube administra la mesa pero **no participa en
el lazo de interacción**. Ningún caso de uso de este bloque permite, desde la nube, iniciar o
detener una sesión, mover el modelo, cambiar o armar una herramienta ni eliminar tejido.

**Límites de alcance de todo este archivo.** En v0.1 no hay hardware: el nodo periférico es el
firmware ejecutado en un equipo de desarrollo o un nodo simulado, el *broker* de las pruebas es
embebido, el instalador de actualizaciones es simulado y el TLS mutuo contra un *broker* real no
se ejecuta en el entorno de construcción.

**Técnico de campo.** Varios casos nombran a un técnico de campo. En v0.1 no existe un rol
propio para él: actúa sobre la mesa con acceso físico y, cuando necesita la API, lo hace un
administrador del *tenant* (supuesto de este documento).

---

### UC-20 · Dar de alta una mesa

- **Actor principal:** administrador del *tenant* (`tenant_admin`).
- **Actores secundarios:** técnico de campo; agente IoT de la mesa; plano de control (con la
  autoridad de certificación de dispositivos del *tenant*).
- **Disparador:** una mesa nueva, o una que fue dada de baja, debe incorporarse a la flota del
  *tenant*.
- **Precondiciones:** la mesa tiene el software instalado y acceso por HTTPS al plano de
  control. El aprovisionamiento de fábrica (número de serie, software inicial) es anterior y
  queda fuera de v0.1.
- **Flujo principal:**
  1. El administrador registra la mesa en su *tenant* y pide un **token de alta** de un solo uso
     y con vencimiento. El plano de control lo muestra una vez y guarda solo su hash.
  2. El administrador entrega el token al técnico por un canal propio del hospital.
  3. En la mesa, el técnico inicia el alta con el token. El agente genera localmente un par de
     claves y una solicitud de firma de certificado.
  4. El agente envía el token y la solicitud al plano de control.
  5. El plano de control comprueba que el token existe, no se usó y no venció; valida la
     solicitud (fortaleza de la clave, sujeto); emite un certificado de cliente firmado por la
     autoridad de certificación de dispositivos del *tenant*, que identifica a la mesa y al
     *tenant*; marca el token como usado y lo audita.
  6. El plano de control devuelve el certificado, la cadena de la autoridad y las **claves
     públicas vigentes del tenant** para verificar paquetes y boletos.
  7. El agente guarda el certificado y las claves públicas, se conecta al *broker* con TLS mutuo
     y publica su presencia y su primera sombra reportada.
  8. El administrador ve la mesa conectada.
- **Flujos alternativos y de excepción:**
  - 4a. *Token desconocido, ya usado o vencido.* Rechazo; no se emite nada; queda auditado.
  - 4b. *Token de otro tenant.* Rechazo, sin revelar que existe.
  - 5a. *Solicitud con clave débil o con un sujeto que no corresponde.* Rechazo; el token **no**
    se consume.
  - 6a. *La respuesta se pierde después de emitir el certificado.* El token ya está consumido y
    la mesa no tiene certificado: el administrador revoca esa alta y emite otro token.
  - 7a. *El broker no está accesible.* El alta está completa; el agente reintenta la conexión
    con retroceso (UC-25).
  - 7b. *El reloj de la mesa es incorrecto.* La validación de certificados puede fallar y ningún
    boleto autorizará sesiones hasta sincronizarlo (UC-21).
  - Además: EC-1 a EC-6 en las llamadas del administrador.
- **Postcondiciones:**
  - Éxito: la mesa tiene una identidad propia e intransferible, conoce las claves públicas de su
    *tenant* y figura en la flota. Todavía no tiene casos ni boletos.
  - Fallo: no se emitió ningún certificado, o el emitido queda revocado.
- **Reglas de seguridad y de datos:** la clave privada de la mesa se genera en la mesa y no sale
  de ella. La clave privada de la autoridad de certificación no sale del proveedor de claves.
  Una mesa solo puede pertenecer a un *tenant*.
- **Requisitos no funcionales asociados:** RNF-13, RNF-15, RNF-17, RNF-18, RNF-21.
- **Componentes implicados:** `cloud/control-plane/`, `edge/crates/starkpel-agent`,
  `deploy/compose/`, `deploy/k8s/`.
- **Prioridad:** MVP v0.1. El aprovisionamiento de fábrica es posterior.
- **Estado:** Planificado.

---

### UC-21 · Arrancar la mesa y autoverificarla

- **Actor principal:** quien enciende la mesa (técnico de campo o facilitador).
- **Actores secundarios:** runtime; agente IoT; nodo periférico.
- **Disparador:** se enciende la mesa o se reinicia su software.
- **Precondiciones:** la mesa está dada de alta (UC-20) o se ejecuta en configuración de
  desarrollo.
- **Flujo principal:**
  1. El runtime arranca, lee su configuración y la valida.
  2. La mesa ejecuta su autoverificación: reloj (¿es fiable?), almacenamiento (espacio y
     escritura), almacén de casos (los paquetes guardados siguen verificando), enlace con el
     nodo periférico y lazo de tiempo real.
  3. El agente carga de disco la última sombra deseada aplicada, los boletos y las listas de
     revocación y de retirada, de modo que la mesa puede funcionar sin conexión.
  4. El runtime pone en marcha el lazo de paso fijo y expone su comprobación de salud.
  5. El agente se conecta al *broker*, publica su presencia y su sombra reportada (versión de
     software, periférico, almacenamiento, estado del runtime).
  6. La consola se conecta y muestra el estado: sin caso o sin permiso, o lista para iniciar una
     sesión.
- **Flujos alternativos y de excepción:**
  - 1a. *Configuración inválida.* El runtime no arranca y dice qué valor es incorrecto.
  - 2a. *Reloj no fiable* (nunca sincronizado, o retrocedió). Alarma; ningún boleto autoriza
    sesiones y los comandos remotos se rechazan hasta sincronizarlo.
  - 2b. *Poco espacio de almacenamiento.* Alarma; la sombra reportada muestra el espacio libre.
  - 2c. *Un paquete guardado ya no verifica.* Ese caso no se puede cargar; se informa como
    fallido y se emite una alarma. Se volverá a descargar al sincronizar (UC-24).
  - 2d. *El nodo periférico no responde.* El runtime arranca, pero trata el periférico como
    perdido: no se puede interactuar (UC-23, UC-17).
  - 2e. *Falla otra comprobación.* La mesa lo informa con una alarma de autoverificación.
  - 4a. *La ejecución anterior terminó de forma anómala con una sesión abierta.* El registro de
    aquella sesión quedó incompleto; no se reanuda. Se subirá tal como está (UC-31).
  - 5a. *No hay red.* La mesa arranca y funciona sin conexión (UC-25).
- **Postcondiciones:**
  - Éxito: la mesa está en marcha, con su estado visible en la consola y, si hay conexión, en la
    nube.
  - Fallo: el runtime no arranca, o arranca informando qué le impide iniciar sesiones.
- **Reglas de seguridad y de datos:** RC-10 (un paquete que no verifica no se carga nunca),
  RC-55.
- **Requisitos no funcionales asociados:** RNF-11, RNF-34, RNF-36, RNF-40, RNF-42, RNF-55,
  RNF-61.
- **Componentes implicados:** `edge/crates/starkpel-runtime`, `edge/crates/starkpel-agent`,
  `edge/crates/starkpel-scene`, `edge/crates/starkpel-hid`, `firmware/pedal-node/`.
- **Prioridad:** MVP v0.1.
- **Estado:** Planificado.

---

### UC-22 · Calibrar el sensor de manos y verificar la latencia de extremo a extremo

- **Actor principal:** técnico de campo.
- **Actores secundarios:** runtime (adaptador del sensor); un instrumento de medida externo.
- **Disparador:** se instala la mesa, se mueve o se sustituye un sensor, o vence la calibración.
- **Precondiciones:** existen el sensor de seguimiento de manos y la pantalla reales, con sus
  adaptadores. **Ninguna de las dos cosas existe en v0.1.**
- **Flujo principal (previsto):**
  1. El técnico coloca una referencia de calibración en posiciones conocidas del marco de la
     mesa.
  2. El adaptador del sensor calcula la transformación del marco del sensor al marco de la mesa.
  3. El sistema muestra el error residual de la calibración.
  4. El técnico acepta la calibración; queda guardada en la mesa con su fecha.
  5. El técnico mide la latencia del movimiento al fotón con el instrumento externo y registra
     el resultado.
- **Flujos alternativos y de excepción (previstos):**
  - 3a. *Error residual excesivo.* La calibración no se acepta y se repite.
  - 4a. *Calibración ausente o vencida al iniciar una sesión.* Se avisa al equipo.
  - 5a. *La latencia medida excede el objetivo.* Se informa; es un dato para evaluar H1 y H2, no
    un bloqueo automático.
- **Postcondiciones:**
  - Éxito: la mesa tiene una calibración espacial vigente y una medida de latencia de extremo a
    extremo.
  - Fallo: la mesa sigue con la calibración anterior o sin ella.
- **Reglas de seguridad y de datos:** RC-48.
- **Requisitos no funcionales asociados:** RNF-03, RNF-61, RNF-75.
- **Componentes implicados:** `edge/crates/starkpel-runtime`, `contracts/` (especificación de
  marcos de coordenadas).
- **Prioridad:** Posterior. Requiere hardware. En v0.1 los adaptadores simulados entregan los
  cuadros de manos ya en el marco de la mesa, no se calibra nada y solo se mide la latencia
  hasta la emisión del cuadro.
- **Estado:** Planificado (no se implementa en v0.1).

---

### UC-23 · Conectar y supervisar el nodo periférico

- **Actor principal:** el nodo periférico (pedal de embrague, pedal auxiliar, botón de parada y
  LED).
- **Actores secundarios:** runtime, a través del enlace con el periférico; técnico de campo.
- **Disparador:** el nodo se enciende o se conecta al equipo de borde.
- **Precondiciones:** el nodo y el equipo de borde hablan la misma versión del protocolo serie.
- **Flujo principal:**
  1. El nodo arranca, se identifica (versión de firmware, revisión de hardware, número de serie)
     y empieza a enviar su estado de forma periódica.
  2. El equipo de borde decodifica cada trama, comprueba su integridad y su versión, y acepta
     las válidas. Envía a su vez su latido, con el estado del runtime.
  3. El nodo filtra los rebotes de sus entradas e informa de inmediato cada cambio: embrague
     pisado o suelto, parada activa o liberada, auxiliar pisado o suelto.
  4. El runtime usa esas entradas: el embrague habilita los gestos, la parada congela, y el
     pedal auxiliar cambia de herramienta o arma según la duración de la pulsación (UC-13).
  5. El LED del nodo refleja el estado: en reposo, embragado, o detenido o en falla.
  6. La mesa informa en su sombra reportada el estado del enlace y la versión de firmware, y
     cuenta las tramas aceptadas y las rechazadas.
- **Flujos alternativos y de excepción:**
  - 2a. *Trama con suma de comprobación inválida, versión desconocida o tamaño incorrecto.* Se
    descarta y se cuenta; no produce ningún efecto.
  - 2b. *Dejan de llegar tramas válidas.* El equipo de borde declara el periférico perdido: lo
    trata como embrague suelto y parada activa, el supervisor detiene la interacción (UC-17) y
    la mesa emite una alarma. Al volver las tramas válidas, la condición desaparece.
  - 2c. *Versión de protocolo incompatible.* Todas las tramas se descartan: equivale a 2b y no
    hay interacción posible.
  - 3a. *La línea de parada se abre* (botón pulsado o cable cortado: no se distinguen con un
    solo contacto). La parada se activa de inmediato y solo se libera cuando la línea lleva un
    tiempo estable cerrada.
  - 3b. *Faltan tramas en la secuencia.* Se cuentan como pérdidas.
  - 5a. *El nodo deja de recibir el latido del equipo de borde.* Lo señala en su estado y con el
    LED; sigue informando sus entradas.
  - 5b. *El nodo se reinicia por su vigilante interno.* Lo indica al volver a arrancar; el
    equipo de borde lo registra.
- **Postcondiciones:**
  - Éxito: el runtime dispone de entradas fiables de embrague, parada y auxiliar.
  - Fallo: el periférico se considera perdido y el sistema queda en su estado seguro.
- **Reglas de seguridad y de datos:** RC-50, RC-55. El botón de parada es una pausa de
  interacción con falla segura, **no una parada de emergencia certificada**. Un cortocircuito de
  la línea de parada no es detectable con un solo contacto.
- **Requisitos no funcionales asociados:** RNF-09, RNF-10, RNF-20, RNF-54, RNF-61, RNF-64.
- **Componentes implicados:** `firmware/pedal-node/`, `edge/crates/starkpel-hid`,
  `edge/crates/starkpel-runtime`, `contracts/`.
- **Prioridad:** MVP v0.1 con el firmware ejecutado en *host* y un nodo simulado. La placa real
  y el puerto serie real son posteriores.
- **Estado:** Planificado.

---

### UC-24 · Sincronizar configuración, casos y boletos mediante la sombra

- **Actor principal:** agente IoT de la mesa.
- **Actores secundarios:** plano de control y puente MQTT; quien cambió el estado deseado
  (UC-07, UC-08, UC-09, UC-28).
- **Disparador:** cambia la sombra deseada de la mesa, o la mesa se conecta y recibe la sombra
  retenida.
- **Precondiciones:** la mesa está dada de alta y conectada al *broker*.
- **Flujo principal:**
  1. El agente recibe la sombra deseada, que es siempre un documento completo con un número de
     versión.
  2. El agente la valida y comprueba que su versión es mayor que la última aplicada.
  3. El agente la aplica **como un todo**: la calidad de simulación y el período de telemetría
     entran en vigor; la lista de casos pasa a ser la deseada; cada boleto se verifica sin
     conexión y los aceptados forman el nuevo almacén de boletos; se guardan las listas de
     boletos revocados y de casos retirados.
  4. El agente guarda en disco lo aplicado y publica su sombra reportada con la versión
     aplicada.
  5. Para cada caso deseado que falta, el agente descarga el paquete por HTTPS y lo verifica en
     el orden que fija el contrato (manifiesto, formato, clave conocida, firma, hash esperado,
     esquema, blobs). Solo entonces lo incorpora al almacén direccionado por contenido. El
     progreso se informa por caso.
  6. El agente elimina del almacén los casos que ya no están deseados.
- **Flujos alternativos y de excepción:**
  - 2a. *Versión igual o menor que la aplicada* (duplicado o mensaje retenido antiguo). Se
    ignora.
  - 2b. *La sombra deseada no valida.* No se aplica nada; el error se informa en la sombra
    reportada y sigue en vigor el estado anterior.
  - 2c. *Trae campos de nivel superior desconocidos.* Se aplica lo conocido y se listan los
    ignorados.
  - 3a. *El runtime rechaza los ajustes.* Se informa el fallo; la versión aplicada no cambia.
  - 3b. *Un boleto no verifica* (firma inválida, clave desconocida, carga inválida, formato no
    soportado, *tenant* o dispositivo equivocados). No se guarda, se informa como rechazado y se
    emite una alarma.
  - 3c. *La calidad cambia durante una sesión.* El cambio queda en el registro de sesión para
    que la reproducción sea idéntica.
  - 5a. *La descarga se interrumpe.* Se reanuda; si no se consigue, el caso queda como fallido y
    se reintenta con el siguiente cambio de la sombra o con el comando de sincronización
    (UC-27).
  - 5b. *Paquete corrupto o no confiable:* el hash no coincide, la firma es inválida, la clave es
    desconocida, el manifiesto es inválido o el formato no está soportado. El paquete **no entra
    en el almacén**; el caso se informa como fallido con su causa y se emite una alarma.
  - 5c. *Almacenamiento lleno.* El caso queda como fallido por esa causa.
  - 6a. *Un caso que deja de estar deseado, o que se retira, está en uso por una sesión activa.*
    La sesión no se interrumpe; el caso se marca para eliminar y se borra al terminar la sesión.
  - 6b. *Caso retirado.* La mesa borra su copia local y no inicia sesiones sobre él, aunque
    tenga un boleto por lo demás válido.
- **Postcondiciones:**
  - Éxito: la mesa tiene exactamente los casos, los boletos y los ajustes deseados, y la nube lo
    ve en la sombra reportada.
  - Fallo: la mesa conserva su estado anterior o informa qué no pudo aplicar; nunca tiene en su
    almacén un paquete sin verificar.
- **Reglas de seguridad y de datos:** RC-10, RC-21, RC-24.
- **Requisitos no funcionales asociados:** RNF-11, RNF-15, RNF-16, RNF-42, RNF-44, RNF-45,
  RNF-46, RNF-66.
- **Componentes implicados:** `edge/crates/starkpel-agent`, `edge/crates/starkpel-scene`,
  `edge/crates/starkpel-runtime`, `cloud/control-plane/`, `contracts/`.
- **Prioridad:** MVP v0.1.
- **Estado:** Planificado.

---

### UC-25 · Operar sin conexión y reconciliar al reconectar

- **Actor principal:** agente IoT de la mesa.
- **Actores secundarios:** runtime; plano de control y puente MQTT.
- **Disparador:** la mesa pierde la conexión con el *broker* o con el plano de control.
- **Precondiciones:** la mesa tiene en disco la última sombra aplicada, sus casos y sus boletos.
- **Flujo principal:**
  1. El enlace cae. El *broker* publica la última voluntad de la mesa y la nube la ve
     desconectada.
  2. La mesa sigue funcionando con lo que tiene: se pueden iniciar, desarrollar y cerrar
     sesiones (UC-10 a UC-19).
  3. La telemetría, los eventos y las referencias a los registros de sesión se guardan en la
     cola local persistente, en orden de creación.
  4. El agente reintenta la conexión con retroceso exponencial con tope y fluctuación.
  5. Al reconectar, el agente publica su presencia y su sombra reportada, recibe la sombra
     deseada retenida (y la aplica si es más nueva, UC-24), reenvía la cola en orden y sube los
     registros de sesión pendientes.
  6. La nube reconoce los mensajes atrasados por su hora de creación e ignora los duplicados.
- **Flujos alternativos y de excepción:**
  - 2a. *Un boleto vence mientras la mesa está sin conexión.* No se pueden iniciar sesiones
    nuevas con él; hace falta conexión para recibir otro.
  - 2b. *La nube revoca un boleto o retira un caso mientras la mesa está sin conexión.* La mesa
    **no lo sabe** hasta reconectar: un boleto todavía vigente sigue autorizando sesiones. Es un
    riesgo residual declarado, acotado por la vigencia corta de los boletos (RNF-45).
  - 2c. *El reloj de la mesa deja de ser fiable.* Ningún boleto autoriza (UC-21, 2a).
  - 3a. *La cola se llena.* Se descarta telemetría, empezando por la más antigua, y se cuenta.
    Los eventos y las referencias a registros de sesión **no se descartan nunca**.
  - 3b. *Apagado abrupto mientras se escribe en la cola.* Al arrancar, el último registro
    corrupto se ignora y el resto se conserva.
  - 3c. *El disco se llena de registros de sesión sin subir.* La mesa avisa de almacenamiento
    bajo. La propuesta de [08, sección 10](../08-iot-dispositivo-y-flota.md#10-almacenar-y-reenviar)
    es no iniciar sesiones nuevas por debajo de un mínimo de espacio libre; con qué código se
    rechaza sigue abierto. En ningún caso borra un registro que no se ha subido.
  - 5a. *Llegan comandos emitidos durante la desconexión.* Los vencidos no se ejecutan (UC-27).
  - 5b. *El plano de control rechaza un registro de sesión subido.* La mesa conserva el archivo
    y lo informa; no lo da por subido (UC-31).
- **Postcondiciones:**
  - Éxito: tras reconectar, la nube tiene todos los eventos y registros de sesión generados sin
    conexión, y la mesa tiene el estado deseado vigente.
  - Fallo: lo no enviado sigue en la cola y se reintentará.
- **Reglas de seguridad y de datos:** RC-10, RC-23, RC-24.
- **Requisitos no funcionales asociados:** RNF-05, RNF-40, RNF-41, RNF-42, RNF-43, RNF-45,
  RNF-46.
- **Componentes implicados:** `edge/crates/starkpel-agent`, `edge/crates/starkpel-runtime`,
  `cloud/control-plane/`.
- **Prioridad:** MVP v0.1.
- **Estado:** Planificado.

---

### UC-26 · Supervisar la salud y la latencia de la flota

- **Actor principal:** administrador del *tenant* (`tenant_admin`).
- **Actores secundarios:** mesas; puente MQTT; plano de control; técnico de campo.
- **Disparador:** las mesas publican telemetría y eventos de forma continua; el administrador
  consulta el estado o atiende una alerta.
- **Precondiciones:** las mesas están dadas de alta.
- **Flujo principal:**
  1. Cada mesa publica de forma periódica sus métricas de salud y el resumen de sus histogramas
     de latencia por etapa, con los objetivos de diseño y si el tramo del runtime los cumple.
     Publica además eventos y alarmas cuando ocurren.
  2. El puente valida cada mensaje contra su esquema y contra la identidad del tópico, y lo
     entrega al plano de control, que lo almacena como serie temporal.
  3. El plano de control evalúa el objetivo de latencia y abre una **alerta** cuando una mesa
     lleva la latencia fuera de presupuesto de forma sostenida, cuando no tiene presencia o
     cuando su periférico está desconectado.
  4. El administrador consulta, por mesa: presencia, sombra reportada, alarmas, alertas abiertas
     y series de latencia.
  5. Cuando la condición desaparece, la alerta se cierra y queda en el historial.
- **Flujos alternativos y de excepción:**
  - 2a. *El sobre del mensaje no coincide con el tópico, o la mesa es desconocida o está
    revocada.* El mensaje se descarta y se cuenta. Una mesa no puede informar en nombre de otra.
  - 2b. *El mensaje no valida o trae una versión de esquema desconocida.* Se descarta y se
    cuenta; no se interpreta.
  - 2c. *Mensaje duplicado.* Se ignora.
  - 2d. *Mensajes atrasados tras una desconexión.* Se almacenan con su hora de creación. Cómo
    afectan a alertas ya cerradas lo fija la documentación del plano de control.
  - 3a. *La mesa tiene presencia pero deja de enviar telemetría.* El administrador lo ve por la
    antigüedad del último dato.
  - 4a. *Un administrador de otro tenant consulta la mesa.* Se responde como si no existiera
    (EC-2).
  - Además: EC-1 a EC-3.
- **Postcondiciones:**
  - Éxito: el estado y el historial de salud y latencia de cada mesa son consultables, y las
    condiciones anómalas sostenidas tienen una alerta.
  - Fallo: los mensajes inválidos no alteran el estado; quedan contados.
- **Reglas de seguridad y de datos:** la telemetría no contiene datos de casos ni nombres; el
  operador figura en los eventos con un identificador opaco. Las latencias informadas son las
  del tramo de software del runtime: **no incluyen el sensor ni la pantalla**.
- **Requisitos no funcionales asociados:** RNF-02, RNF-04, RNF-13, RNF-15, RNF-33, RNF-50,
  RNF-51, RNF-52, RNF-54.
- **Componentes implicados:** `edge/crates/starkpel-agent`, `edge/crates/starkpel-runtime`,
  `cloud/control-plane/`, `contracts/`.
- **Prioridad:** MVP v0.1.
- **Estado:** Planificado.

---

### UC-27 · Ejecutar un comando remoto

- **Actor principal:** administrador del *tenant* (`tenant_admin`).
- **Actores secundarios:** plano de control y puente MQTT; agente IoT de la mesa.
- **Disparador:** el administrador necesita comprobar una mesa, forzar una sincronización,
  lanzar su autoverificación, recoger diagnósticos o iniciar una actualización.
- **Precondiciones:** la mesa está dada de alta. Comandos de v0.1: `ping`, `sync_cases`,
  `run_self_test`, `collect_diagnostics` y `start_ota` (este último se detalla en UC-28).
- **Flujo principal:**
  1. El administrador crea el comando para una mesa, con sus parámetros y su caducidad.
  2. El plano de control le asigna un identificador, lo audita y publica la petición.
  3. El agente valida la petición y su caducidad. Si la ejecución lleva tiempo, responde primero
     que la acepta.
  4. El agente ejecuta el comando y publica **una** respuesta final: éxito o fallo, con su
     detalle.
  5. El administrador consulta el resultado.
- **Flujos alternativos y de excepción:**
  - 3a. *El comando llegó vencido.* No se ejecuta; la respuesta es «vencido».
  - 3b. *Nombre desconocido, parámetros inválidos o mesa ocupada.* Rechazo con su código.
  - 3c. *La petición se entrega dos veces o la nube la reemite.* No se vuelve a ejecutar: se
    republica la respuesta guardada, también tras reiniciar la mesa.
  - 3d. *El reloj de la mesa no está sincronizado.* No puede evaluar la caducidad: rechazo.
  - 3e. *La mesa está sin conexión.* El comando espera; si vence antes de entregarse, no se
    ejecuta.
  - 4a. *La autoverificación falla.* Respuesta de fallo con el resultado por prueba, y alarma.
  - 4b. *La sincronización deja algún caso fallido.* Respuesta de fallo con los recuentos.
  - 4c. *Diagnósticos.* El archivo de diagnóstico **nunca incluye registros de sesión ni datos
    de casos**.
  - Además: EC-1 a EC-6.
- **Postcondiciones:**
  - Éxito: el comando tiene exactamente una respuesta final, consultable y auditada.
  - Fallo: el comando queda rechazado, vencido o fallido, con su motivo; no hubo efectos
    repetidos.
- **Reglas de seguridad y de datos:** ningún comando actúa sobre el lazo de interacción ni sobre
  una sesión en curso.
- **Requisitos no funcionales asociados:** RNF-15, RNF-18, RNF-26, RNF-46.
- **Componentes implicados:** `cloud/control-plane/`, `edge/crates/starkpel-agent`,
  `edge/crates/starkpel-runtime`, `contracts/`.
- **Prioridad:** MVP v0.1.
- **Estado:** Planificado.

---

### UC-28 · Actualizar el software de la mesa

- **Actor principal:** administrador del *tenant* (`tenant_admin`).
- **Actores secundarios:** plano de control; agente IoT de la mesa (con su instalador).
- **Disparador:** hay una versión nueva del software de la mesa publicada en un canal.
- **Precondiciones:** existe un manifiesto de actualización firmado para esa versión y ese
  canal, registrado en el plano de control; la mesa conoce la clave pública con que se verifica.
- **Flujo principal:**
  1. El administrador fija en la sombra deseada de la mesa el canal y la versión objetivo. Esto
     **no inicia** la actualización.
  2. El administrador envía el comando de actualización con el manifiesto firmado. Hacen falta
     las dos cosas.
  3. La mesa verifica la firma y el contenido del manifiesto (destino, componente, vigencia y
     reglas de versión) y comprueba que no hay ninguna sesión activa. Acepta el comando.
  4. La mesa descarga los artefactos, verifica su tamaño y su hash y los entrega al instalador.
  5. En un momento sin sesión activa, el instalador activa la versión nueva.
  6. La versión nueva arranca y pasa su comprobación de salud. La actualización queda
     confirmada.
  7. La mesa informa cada fase en su sombra reportada y responde al comando con éxito.
- **Flujos alternativos y de excepción:**
  - 3a. *Hay una sesión activa.* El comando se rechaza. **Nunca se actualiza durante un ensayo.**
  - 3b. *El manifiesto no es válido:* firma inválida, clave desconocida, formato no soportado,
    destino o componente equivocados, vencido, versión anterior a la permitida o degradación no
    autorizada. Rechazo con su código; nada se descarga.
  - 4a. *La descarga falla, un hash no coincide o falta espacio.* La actualización se aborta; la
    versión en ejecución no se tocó. Alarma.
  - 5a. *Se inicia una sesión mientras la actualización espera.* La activación sigue esperando.
  - 5b. *La mesa se reinicia a mitad de la activación, o la versión nueva no supera su
    comprobación de salud.* Se revierte a la versión anterior; el comando termina en fallo.
    Alarma.
  - 7a. *La mesa pierde la conexión durante la actualización.* El proceso sigue localmente y se
    informa al reconectar.
  - Además: EC-1 a EC-6 y las excepciones de UC-27.
- **Postcondiciones:**
  - Éxito: la mesa ejecuta la versión nueva, confirmada.
  - Fallo: la mesa ejecuta la versión anterior; el estado dice si la actualización se abortó
    antes de aplicarse o se revirtió.
- **Reglas de seguridad y de datos:** una actualización no modifica casos, boletos ni registros
  de sesión.
- **Requisitos no funcionales asociados:** RNF-16, RNF-46, RNF-47, RNF-66.
- **Componentes implicados:** `edge/crates/starkpel-agent`, `cloud/control-plane/`,
  `contracts/`.
- **Prioridad:** MVP v0.1 con **instalador simulado**. El mecanismo real de particiones A/B y la
  distribución real de artefactos son posteriores.
- **Estado:** Planificado.

---

### UC-29 · Renovar, suspender o dar de baja una mesa

- **Actor principal:** administrador del *tenant* (`tenant_admin`).
- **Actores secundarios:** plano de control; puente MQTT; técnico de campo.
- **Disparador:** una mesa se retira del servicio, se pierde, se sospecha comprometida o su
  certificado va a vencer.
- **Precondiciones:** la mesa está dada de alta.
- **Flujo principal (baja o revocación):**
  1. El administrador comprueba en la sombra reportada si la mesa tiene registros de sesión
     pendientes de subir y, si puede, espera a que los suba.
  2. El administrador revoca la mesa, con motivo.
  3. El plano de control la marca como revocada, lo audita, revoca sus boletos y la quita de las
     asignaciones de casos. Desde ese momento el puente descarta sus mensajes y la API le niega
     el acceso.
  4. El *broker* deja de aceptar su certificado, según el mecanismo del despliegue.
  5. El técnico borra de la mesa los casos, los boletos, los registros y las claves, siguiendo
     un procedimiento manual.
- **Flujos alternativos y de excepción:**
  - 1a. *La mesa tiene registros sin subir y no se puede conectar.* El administrador decide; si
    revoca, esos registros solo se pueden recuperar con acceso físico.
  - 3a. *La mesa está sin conexión.* La revocación vale de inmediato en la nube. La mesa
    conserva sus datos locales, y sus boletos todavía vigentes siguen verificando localmente
    hasta vencer: es un riesgo residual declarado (RNF-45).
  - 3b. *Una mesa revocada intenta conectarse o darse de alta con su identidad anterior.*
    Rechazo. Para volver necesita un alta nueva (UC-20).
  - *Renovación del certificado antes de vencer.* Posterior. En v0.1 una mesa cuyo certificado
    venció se da de alta de nuevo con un token (UC-20). La vigencia del certificado está por
    decidir.
  - *Suspensión temporal y reactivación.* Posterior. En v0.1 solo existe la revocación.
  - *Borrado remoto de la mesa.* Posterior: no figura entre los comandos de v0.1.
  - Además: EC-1 a EC-5.
- **Postcondiciones:**
  - Éxito: la mesa no puede publicar, descargar ni subir nada, no recibe casos ni boletos y, si
    se hizo el borrado manual, no conserva datos.
  - Fallo: la mesa sigue en la flota.
- **Reglas de seguridad y de datos:** RC-24. La baja no elimina de la nube las sesiones que la
  mesa subió; su eliminación sigue la política de retención (UC-35).
- **Requisitos no funcionales asociados:** RNF-15, RNF-17, RNF-18, RNF-28, RNF-45.
- **Componentes implicados:** `cloud/control-plane/`, `edge/crates/starkpel-agent`,
  `deploy/compose/`, `deploy/k8s/`.
- **Prioridad:** MVP v0.1 para la revocación y la baja. Renovación, suspensión y borrado remoto
  son posteriores.
- **Estado:** Planificado.
