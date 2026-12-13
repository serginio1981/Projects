# B · Sesión de ensayo (UC-10 a UC-19)

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

Casos de uso que ocurren en la mesa durante una sesión de ensayo: desde la verificación del
boleto y la identidad del caso hasta el cierre con el plan final. Todo este bloque corre en el
borde; **la nube no interviene** y la sesión transcurre igual sin conexión (RNF-05, RNF-40).

Catálogo y actores: [../01-casos-de-uso.md](../01-casos-de-uso.md). Reglas RC-xx:
[../03-consideraciones-clinicas.md](../03-consideraciones-clinicas.md). Requisitos RNF-xx:
[../02-requisitos-no-funcionales.md](../02-requisitos-no-funcionales.md).

La semántica exacta de órdenes, estados y motivos de rechazo está en `contracts/`
(especificación del protocolo WebSocket, del registro de sesión y de los documentos firmados).
Este documento describe el comportamiento desde el punto de vista de las personas y **no la
sustituye**: ante cualquier discrepancia gana `contracts/`.

**Límites de alcance de todo este archivo.** En v0.1 no hay pantalla de campo de luz ni sensor
de manos reales: la escena se ve en el simulador web y las manos son virtuales o proceden de un
guion. El tejido es una simulación con material no validado. Nada de lo que ocurre en una
sesión es apto para decisiones clínicas ni para uso intraoperatorio.

## Personas en la sala y papeles

| Papel | Quién | Cómo actúa |
|---|---|---|
| **Operador** | Uno de los usuarios autorizados del boleto, normalmente el cirujano responsable | Con las manos y los pedales. Solo hay uno a la vez. |
| **Facilitador** | Quien maneja la consola, normalmente el preparador de casos | Envía órdenes desde la conexión con control del runtime. En v0.1 la consola forma parte de `simulator/`. |
| **Observadores** | El resto del equipo | Miran y discuten. No actúan y no se registran. |

El papel de una conexión al runtime (con control o solo de observación) **no** es la identidad
del operador. Solo puede haber una conexión con control a la vez.

## Estados que condicionan toda la sesión

```mermaid
stateDiagram-v2
  [*] --> none
  none --> authorized: caso cargado y boleto válido
  authorized --> active: start_session (identidad confirmada y operador elegido)
  active --> authorized: end_session (el permiso sigue vigente)
  active --> none: end_session (el permiso ya no vale)
  authorized --> none: el boleto vence, se revoca o el caso se retira
```

Durante una sesión activa, el **supervisor de seguridad** está en uno de estos estados. Si
concurren varias condiciones, manda la más restrictiva, en este orden: falla, detenido, en
pausa, degradado, activo.

| Estado | Qué significa para quien está en la sala |
|---|---|
| `active` | Se puede interactuar. |
| `degraded` | Como `active`, con la calidad de simulación rebajada porque la latencia excedió el presupuesto de forma sostenida. |
| `paused` | Los gestos no actúan y los agarres se sueltan. La simulación y la reproducción siguen. |
| `stopped` | Parada activa o periférico perdido. Simulación, reproducción e interacción congeladas; agarres sueltos; herramienta desarmada. |
| `fault` | La simulación divergió, hubo un error interno o un incidente de integridad. Todo congelado hasta reiniciar el ensayo o cerrar la sesión. |

**Cuándo actúa un gesto.** Solo si hay sesión activa, el periférico está conectado, el embrague
está pisado, la parada no está activa y el supervisor está en `active` o `degraded`. Soltar el
embrague no es una pausa: simplemente los gestos dejan de actuar (RC-50).

## Excepciones comunes a todas las órdenes

Una orden bien formada que no puede aplicarse no produce un error de protocolo: produce un
resultado «rechazada» con un motivo, visible en la consola y guardado en el registro de sesión.
No se repiten en cada caso de uso:

| Id | Situación | Motivo de rechazo |
|---|---|---|
| ES-1 | La orden requiere una sesión activa y no la hay | `no_session` |
| ES-2 | El supervisor está en un estado que no admite la orden (por ejemplo, cambiar de herramienta con la parada activa) | `supervisor_blocked` |
| ES-3 | La orden viene de una conexión sin control | Error de protocolo «no permitido»; sin efecto |
| ES-4 | Mensaje mal formado, demasiado grande o de tipo desconocido | Error de protocolo; sin efecto. Un cliente que insiste es desconectado (RNF-19). |
| ES-5 | Error interno del runtime al aplicar la orden | `internal_error` |

---

### UC-10 · Iniciar una sesión de ensayo

- **Actor principal:** cirujano que va a operar la mesa (operador).
- **Actores secundarios:** facilitador; runtime; agente IoT (verifica el boleto); nodo
  periférico.
- **Disparador:** el equipo se reúne para un ensayo programado.
- **Precondiciones:**
  - El caso está sincronizado y verificado en la mesa (UC-24) y hay un boleto aceptado para él
    (UC-08).
  - La mesa arrancó y pasó su autoverificación (UC-21); el nodo periférico está conectado
    (UC-23).
  - No hay ninguna sesión activa.
- **Flujo principal:**
  1. El runtime verifica el paquete (hashes y firma) y lo carga.
  2. La mesa comprueba, con su propio reloj y sin consultar a la nube, que existe un boleto
     aceptado para ese caso, esa versión y ese hash de manifiesto, que está dentro de su ventana
     de validez, que no está revocado y que el caso no está retirado. Si es así hay **permiso de
     sesión** y la consola recibe del boleto los usuarios autorizados y la nota de alcance.
  3. La consola muestra la identidad del caso (título, versión, hash del manifiesto), su origen
     («fantoma sintético» o «caso de biblioteca desidentificado»), la plantilla, los límites
     declarados y la **nota de alcance** de la aprobación clínica.
  4. Una persona del equipo lee esos datos en voz alta y confirma que es el caso que se va a
     ensayar. La consola envía `confirm_case_identity` con los valores que mostró y el runtime
     los compara con el caso cargado.
  5. El facilitador elige al operador entre los usuarios autorizados (`set_operator`).
  6. El facilitador inicia la sesión (`start_session`). El runtime restablece la escena, abre el
     registro de sesión con su cabecera (caso, hash, operador, usuarios autorizados, boleto, nota
     de alcance, configuración) y deja el modo en función con la herramienta de navegación.
  7. La consola ofrece el formulario del **plan previo** (abordaje, profundidad, longitud y
     anchura previstas de la resección), que se puede omitir. Se envía con `submit_plan` y queda
     en el registro como `plan_baseline`. El equipo lo declara antes de empezar a explorar el
     modelo.
  8. La mesa emite el evento de sesión iniciada hacia la nube.
- **Flujos alternativos y de excepción:**
  - 1a. *Paquete corrupto o con firma inválida.* El paquete no se carga, no hay caso y no puede
    haber sesión. La mesa emite una alarma de verificación fallida.
  - 2a. *No hay boleto para este caso en esta mesa.* No hay permiso; `start_session` se rechaza
    (`not_authorized`) y la mesa emite la alarma de sesión denegada.
  - 2b. *Boleto vencido o todavía no vigente.* Igual que 2a. La consola indica que el boleto está
    fuera de su ventana de validez.
  - 2c. *El boleto es de otra versión del caso* (el paquete cambió después de emitirlo). Igual
    que 2a: el boleto autoriza un hash exacto.
  - 2d. *Boleto revocado o caso retirado* (si la mesa lo supo al conectarse). Igual que 2a.
  - 2e. *El reloj de la mesa no es fiable* (nunca se sincronizó, o retrocedió). Ningún boleto
    autoriza y la mesa emite la alarma de reloj no sincronizado.
  - 2f. *Configuración de desarrollo sin boleto.* Si el runtime está configurado para no exigir
    boleto, el permiso procede de la configuración local; la interfaz lo muestra y la sesión no
    lleva boleto ni nota de alcance. No es una configuración de uso con equipos clínicos.
  - 4a. *Caso equivocado: el equipo advierte que no es el caso previsto.* No confirma. No se
    puede iniciar la sesión (`identity_not_confirmed`). Hay que cargar el caso correcto; cada
    sesión corresponde a un solo caso.
  - 4b. *Lo confirmado no coincide con lo cargado* (la consola mostraba datos obsoletos). El
    runtime rechaza la confirmación (`case_mismatch`).
  - 4c. *El equipo quiere elegir entre varios casos en la mesa.* En v0.1 el caso de la sesión
    se fija en la configuración del runtime. Un selector de casos es posterior (RC-17).
  - 5a. *El operador elegido no figura en el boleto.* Rechazo (`unauthorized_user`).
  - 6a. *Falta la confirmación de identidad o el operador.* Rechazo (`identity_not_confirmed`,
    `no_operator`). *Ya hay una sesión activa:* rechazo (`session_active`).
  - 6b. *La parada está activa o el periférico no responde al iniciar.* La sesión se inicia, pero
    el supervisor queda detenido y no se puede interactuar hasta que la condición desaparezca
    (UC-17).
  - 6c. *No se puede abrir o escribir el registro de sesión.* La sesión no continúa sin registro:
    el runtime lo trata como incidente de integridad (UC-17) y emite una alarma.
  - 7a. *Plan previo omitido.* Queda registrado como omitido. *Segundo envío del plan previo:*
    rechazo (`already_submitted`).
  - 8a. *Mesa sin conexión.* Nada cambia para la sesión; el evento queda en la cola local y se
    envía al reconectar.
- **Postcondiciones:**
  - Éxito: hay una sesión activa con su registro abierto, un operador definido y el plan previo
    declarado u omitido de forma explícita.
  - Fallo: no hay sesión; no se ha escrito ningún registro de sesión; la denegación queda como
    alarma de la mesa.
- **Reglas de seguridad y de datos:** RC-01, RC-02, RC-10, RC-11, RC-12, RC-13, RC-15, RC-23,
  RC-40, RC-56. La mesa **no prueba la identidad** de la persona elegida como operador
  (credencial, PIN o biometría): es un límite declarado.
- **Requisitos no funcionales asociados:** RNF-11, RNF-16, RNF-40, RNF-45, RNF-53, RNF-74,
  RNF-77.
- **Componentes implicados:** `edge/crates/starkpel-runtime`, `edge/crates/starkpel-agent`,
  `edge/crates/starkpel-scene`, `simulator/`, `contracts/`.
- **Prioridad:** MVP v0.1.
- **Estado:** Planificado.

---

### UC-11 · Explorar la anatomía en modo función

- **Actor principal:** operador.
- **Actores secundarios:** facilitador; observadores; runtime.
- **Disparador:** la sesión acaba de iniciarse, o el equipo vuelve del modo ensayo para revisar
  el movimiento.
- **Precondiciones:** sesión activa en modo función.
- **Flujo principal:**
  1. La mesa muestra el modelo en movimiento: reproduce la secuencia de fases del ciclo,
     interpolando entre ellas, e indica la fase en cada momento.
  2. El operador pisa el embrague y, con la herramienta de navegación, mueve y gira el modelo
     con una mano y lo escala o lo gira con la pinza de dos manos. La escala se muestra siempre.
  3. El facilitador controla la reproducción a petición del equipo: pausa y reanuda, cambia la
     velocidad o salta a una fase (`playback`).
  4. El operador pasa a la herramienta de plano de corte (UC-13) y, con la mano plana, define un
     plano que oculta una parte del modelo para ver su interior. Al soltar el embrague el plano
     queda fijo.
  5. El equipo vuelve a la vista inicial cuando lo necesita (`reset` de alcance `view`).
- **Flujos alternativos y de excepción:**
  - 2a. *Embrague suelto.* Las manos se dibujan, pero no mueven nada.
  - 2b. *Se pierde el seguimiento de la mano que actúa.* Pausa de seguridad (UC-17).
  - 2c. *Se alcanza el límite de escala.* La escala se queda en el límite; el indicador lo
    muestra.
  - 3a. *Fase fuera de rango.* Rechazo (`out_of_range`). *Orden de reproducción en modo ensayo:*
    rechazo (`invalid_in_mode`).
  - 3b. *La fase mostrada cae entre dos fases del paquete.* La interfaz indica que es
    interpolada (RC-04).
  - 4a. *La plantilla no habilita el plano de corte.* Rechazo (`tool_not_enabled`).
  - 4b. *El plano de corte se confunde con una incisión.* El plano es solo de visualización: no
    modifica el tejido. La interfaz distingue ambas herramientas por su aspecto, además de por
    su nombre (RC-57).
  - 5a. *La latencia excede el presupuesto de forma sostenida.* El supervisor degrada la calidad
    y lo avisa (UC-17).
  - Además: ES-1 a ES-5.
- **Postcondiciones:**
  - Éxito: la vista, la fase y el plano de corte reflejan lo pedido. Los cambios quedan en el
    registro de sesión; el cambio del plano de corte se puede deshacer (UC-16).
  - Fallo: la escena no cambia.
- **Reglas de seguridad y de datos:** RC-01 a RC-06, RC-30, RC-47, RC-50. El modo función
  muestra movimiento grabado en un único estado; no permite inferir la gravedad de una
  obstrucción ni un gradiente.
- **Requisitos no funcionales asociados:** RNF-01, RNF-02, RNF-04, RNF-70, RNF-71, RNF-74.
- **Componentes implicados:** `edge/crates/starkpel-runtime`, `edge/crates/starkpel-gesture`,
  `edge/crates/starkpel-scene`, `edge/crates/starkpel-lightfield`, `simulator/`.
- **Prioridad:** MVP v0.1.
- **Estado:** Planificado.

---

### UC-12 · Medir y anotar

- **Actor principal:** operador.
- **Actores secundarios:** facilitador (introduce texto desde la consola); runtime.
- **Disparador:** el equipo quiere cuantificar o señalar algo del modelo.
- **Precondiciones:** sesión activa, en cualquiera de los dos modos; la plantilla habilita la
  herramienta de medida o la de anotación.
- **Flujo principal:**
  1. El operador selecciona la herramienta de medida (UC-13).
  2. Con el embrague pisado, el operador señala y confirma un punto. El sistema ayuda con una
     indicación de proximidad y ajusta el punto a la superficie.
  3. Según el tipo de medida: para una distancia, el operador confirma un segundo punto; para
     un grosor de pared basta el punto confirmado (el sistema mide desde él, a lo largo de la
     normal local hacia el interior, hasta la superficie opuesta); para la distancia a una
     marca, basta el punto y la marca la da la definición de la plantilla. Las definiciones de
     medida de la plantilla indican cuáles se esperan para el plan.
  4. El sistema crea la medida y la muestra con su unidad, su modo y su fase.
  5. Con la herramienta de anotación, el operador coloca un marcador, un hallazgo o una región;
     la etiqueta se elige del vocabulario de la plantilla y el facilitador puede añadir un texto
     breve desde la consola.
  6. Cada medida y cada anotación quedan en el registro de sesión con el modo, la fase y el
     instante en que se crearon. Se registran además muestras de error de puntería.
- **Flujos alternativos y de excepción:**
  - 2a. *El punto señalado está lejos de cualquier superficie o la mano tiene confianza baja.*
    No se crea el punto.
  - 3a. *Medida tomada con el ciclo en movimiento.* La medida conserva la posición de fase en
    que se tomó y la interfaz indica si es interpolada (RC-44). Se recomienda pausar antes.
  - 3b. *Medidas de fases distintas.* El sistema no las compara ni las combina; cada una muestra
    su fase (RC-42).
  - 4a. *El tejido de referencia cambia después* (por una resección, una restauración o un
    deshacer). La medida no se recalcula en silencio: queda marcada como desactualizada.
  - 4b. *El grosor residual queda por debajo del umbral de la plantilla.* Se muestra un aviso
    que nombra la medida. Si el umbral es un valor de demostración, se indica.
  - 5a. *Texto libre con datos de un paciente.* El software no puede impedirlo; el campo lo
    advierte y su longitud está acotada (RC-15).
  - 6a. *Deshacer.* La última medida o anotación desaparece de la escena; el registro conserva
    su creación y su eliminación (RC-23).
  - *Límite del contrato v1.* No existe una orden para elegir desde la consola qué definición
    de medida se está tomando, ni la clase, la etiqueta o el texto de una anotación. En v0.1 el
    runtime sigue el orden de las definiciones de la plantilla y crea anotaciones de clase
    marcador con una etiqueta por defecto
    ([07, sección 7.4](../07-borde-tiempo-real.md#74-embrague-y-máquina-de-interacción)); la
    elección desde la consola y el texto libre del paso 5 quedan como posteriores.
  - Además: ES-1 a ES-5; `tool_not_enabled` si la plantilla no habilita la herramienta.
- **Postcondiciones:**
  - Éxito: la medida o la anotación existe en la escena y en el registro, con su contexto.
  - Fallo: no se crea nada.
- **Reglas de seguridad y de datos:** RC-15, RC-22, RC-30, RC-42, RC-43, RC-44, RC-45, RC-48,
  RC-58. Las medidas son geometría sobre un modelo; no son medidas de un paciente.
- **Requisitos no funcionales asociados:** RNF-25, RNF-53, RNF-71, RNF-75.
- **Componentes implicados:** `edge/crates/starkpel-runtime`, `edge/crates/starkpel-gesture`,
  `edge/crates/starkpel-scene`, `simulator/`, `contracts/`.
- **Prioridad:** MVP v0.1.
- **Estado:** Planificado.

---

### UC-13 · Cambiar de modo y de herramienta, y armar una herramienta destructiva

- **Actor principal:** operador (con el pedal auxiliar) o facilitador (desde la consola).
- **Actores secundarios:** runtime; nodo periférico.
- **Disparador:** el equipo quiere pasar de explorar a ensayar, usar otra herramienta o
  habilitar una herramienta que elimina tejido.
- **Precondiciones:** sesión activa; para armar, supervisor en `active` o `degraded`.
- **Flujo principal:**
  1. *Cambio de modo.* El facilitador pide el modo ensayo (`set_mode`). El runtime detiene la
     reproducción, fija la fase en la fase de reposo de la malla y la región simulable pasa a ser
     deformable. La interfaz muestra de forma permanente que es una simulación no validada.
  2. *Cambio de herramienta.* El operador da una pulsación corta al pedal auxiliar y pasa a la
     herramienta siguiente; o el facilitador elige una concreta (`set_tool`). La acción en curso
     se cancela. El indicador de herramienta cambia para todos.
  3. *Armado.* Si la herramienta elegida es de resección o de incisión, queda **desarmada**. El
     operador la arma con una pulsación larga del pedal auxiliar, o el facilitador con
     `arm_tool`, nombrando la herramienta que quiere armar.
  4. El indicador de armado permanece visible mientras la herramienta está armada. El cambio
     queda en el registro con su causa.
  5. *Desarmado.* El facilitador desarma con `disarm_tool`, o la herramienta se desarma sola por
     cualquiera de las causas de RC-52.
- **Flujos alternativos y de excepción:**
  - 1a. *El caso no tiene región simulable, o la plantilla no permite ensayar.* Rechazo
    (`no_sim_region`, `rehearsal_not_allowed`).
  - 1b. *Vuelta al modo función.* Se sueltan los agarres, se desarma la herramienta y, si era de
    retracción, resección o incisión, se pasa a la de navegación. Las maniobras hechas **se
    conservan** y vuelven a verse al regresar al modo ensayo; el modo función sigue mostrando el
    movimiento grabado original (RC-47).
  - 2a. *Herramienta no habilitada por la plantilla.* Rechazo (`tool_not_enabled`).
  - 2b. *Retracción, resección o incisión en modo función.* Rechazo (`invalid_in_mode`).
  - 2c. *Volver a elegir la misma herramienta.* Queda desarmada igualmente.
  - 3a. *La consola pide armar una herramienta distinta de la activa.* Rechazo
    (`tool_mismatch`): una consola desactualizada no puede armar lo que el facilitador no está
    viendo.
  - 3b. *Se pide armar una herramienta que no es destructiva.* Rechazo (`tool_not_destructive`).
  - 3c. *Se pide armar con el supervisor en pausa, detenido o en falla.* Rechazo
    (`supervisor_blocked`).
  - 3d. *Pulsación del pedal de duración dudosa.* El runtime decide por el umbral: por debajo es
    corta y cambia de herramienta (lo que además desarma); por encima es larga y arma. El
    indicador hace visible el resultado. El umbral está por validar con usuarios.
  - 5a. *Embrague suelto demasiado tiempo con la herramienta armada.* Se desarma sola.
  - Además: ES-1 a ES-5.
- **Postcondiciones:**
  - Éxito: el modo, la herramienta y el armado son los pedidos, visibles para todos y
    registrados.
  - Fallo: nada cambia; el rechazo queda registrado con su motivo.
- **Reglas de seguridad y de datos:** RC-03, RC-05, RC-07, RC-47, RC-51, RC-52, RC-57.
- **Requisitos no funcionales asociados:** RNF-72, RNF-73, RNF-74, RNF-63.
- **Componentes implicados:** `edge/crates/starkpel-runtime`, `edge/crates/starkpel-gesture`,
  `edge/crates/starkpel-hid`, `firmware/pedal-node/`, `simulator/`.
- **Prioridad:** MVP v0.1. El cambio de herramienta por menú gestual o por voz es posterior.
- **Estado:** Planificado.

---

### UC-14 · Retraer tejido

- **Actor principal:** operador.
- **Actores secundarios:** runtime (modelo de tejido).
- **Disparador:** el operador quiere apartar tejido para ver o alcanzar una zona.
- **Precondiciones:** sesión activa en modo ensayo; herramienta de retracción seleccionada;
  supervisor en `active` o `degraded`.
- **Flujo principal:**
  1. El operador pisa el embrague y acerca la mano al tejido. El sistema indica la proximidad.
  2. El operador cierra la pinza sobre el tejido. El sistema une el punto agarrado a la mano.
  3. El operador mueve la mano y el tejido se deforma siguiéndola, con el movimiento escalado.
  4. El operador abre la pinza. El agarre se suelta y el tejido vuelve hacia su forma de reposo.
  5. Los gestos y los hashes periódicos del estado quedan en el registro de sesión.
- **Flujos alternativos y de excepción:**
  - 2a. *La pinza se cierra lejos del tejido.* No se crea ningún agarre.
  - 2b. *Segunda mano.* El estado de la escena informa cuántos agarres hay activos. Cada mano
    puede sostener un agarre independiente (propuesta de
    [07, sección 7.4](../07-borde-tiempo-real.md#74-embrague-y-máquina-de-interacción), por
    validar con usuarios).
  - 3a. *El operador suelta el embrague durante un agarre.* Los gestos dejan de actuar y, en la
    propuesta de v0.1, el agarre **se libera** en ese instante
    ([07, sección 7.4](../07-borde-tiempo-real.md#74-embrague-y-máquina-de-interacción)); si
    conviene una retracción sostenida con el embrague suelto es una pregunta abierta. En ningún
    caso queda un agarre activo tras una pausa, una parada, un cambio de herramienta, un
    traspaso o el cierre de la sesión.
  - 3b. *Se pierde el seguimiento de la mano que agarra.* El agarre se suelta y la interacción
    se pausa (UC-17).
  - 3c. *Se pulsa la parada.* Todo se congela y los agarres se sueltan (UC-17).
  - 3d. *El tejido se estira hasta que la simulación diverge.* El supervisor entra en falla y
    congela (UC-17).
  - 4a. *No se puede sostener una retracción mientras se reseca.* Solo hay una herramienta
    activa y cambiarla cancela la acción en curso. Es un límite de v0.1 respecto de la cirugía
    real.
  - Además: ES-1 a ES-5.
- **Postcondiciones:**
  - Éxito: el tejido se deformó mientras duró el agarre y no queda ningún agarre activo. La
    retracción no elimina tejido.
  - Fallo: no hay agarre; el tejido no se ve afectado.
- **Reglas de seguridad y de datos:** RC-07, RC-30 (no se muestran fuerzas ni tensiones como
  valores fisiológicos), RC-50, RC-54, RC-55. La deformación simulada **no predice** la del
  tejido real: el material es isótropo y no está validado.
- **Requisitos no funcionales asociados:** RNF-01, RNF-02, RNF-07, RNF-62, RNF-70, RNF-75.
- **Componentes implicados:** `edge/crates/starkpel-runtime`, `edge/crates/starkpel-sim`,
  `edge/crates/starkpel-gesture`, `simulator/`.
- **Prioridad:** MVP v0.1.
- **Estado:** Planificado.

---

### UC-15 · Resecar o incidir tejido

- **Actor principal:** operador.
- **Actores secundarios:** facilitador (reconoce los eventos de riesgo desde la consola);
  runtime (modelo de tejido).
- **Disparador:** el operador quiere ensayar la eliminación de un volumen de tejido o un corte
  a lo largo de un plano.
- **Precondiciones:** sesión activa en modo ensayo; herramienta de resección o de incisión
  seleccionada **y armada** (UC-13); supervisor en `active` o `degraded`; ningún evento de riesgo
  pendiente de reconocer.
- **Flujo principal:**
  1. El operador pisa el embrague.
  2. *Resección:* el operador recorre con la mano el volumen que quiere eliminar. *Incisión:* el
     operador barre con la mano plana a lo largo del plano de corte.
  3. El sistema elimina los elementos de la malla alcanzados, vuelve a extraer la superficie y
     la muestra.
  4. El sistema calcula e informa, sobre la configuración de reposo: el volumen eliminado, el
     grosor residual medido y la distancia mínima a cada marca. Los valores se muestran con su
     unidad y con el rótulo de simulación.
  5. Si la eliminación entra en el margen de una marca o el grosor residual baja del umbral de
     la plantilla, se muestra un aviso que nombra la marca o la medida.
  6. Los gestos, los cambios de armado y los hashes del estado quedan en el registro de sesión.
- **Flujos alternativos y de excepción:**
  - 1a. *La herramienta no está armada.* El gesto se reconoce pero **no elimina tejido**. El
    indicador muestra que está desarmada.
  - 2a. *El operador suelta el embrague a mitad.* La eliminación se detiene; si el embrague
    sigue suelto, la herramienta se desarma sola.
  - 2b. *Se pierde el seguimiento a mitad.* Pausa de seguridad; la herramienta se desarma
    (UC-17). Lo ya eliminado permanece y se puede deshacer (UC-16).
  - 2c. *Se pulsa la parada a mitad.* Todo se congela, no se elimina más tejido y la herramienta
    se desarma (UC-17).
  - 3a. *Perforación: la eliminación atraviesa la pared* (grosor residual nulo). La maniobra **no
    se bloquea**. Se emite un evento de riesgo de severidad alta, la zona se resalta y queda en
    el registro. **No se elimina más tejido** hasta que el facilitador lo reconoce
    (`acknowledge_risk`); el reconocimiento queda registrado con el operador vigente.
  - 3b. *La eliminación entra en la geometría de una marca de tipo límite duro.* Mismo
    tratamiento que 3a.
  - 3c. *Se reconoce un riesgo que no está pendiente.* Rechazo (`unknown_risk`).
  - 3d. *La simulación diverge tras la eliminación.* El supervisor entra en falla y congela
    (UC-17).
  - 4a. *El volumen eliminado no coincide con lo que el operador quiso marcar.* El corte elimina
    elementos enteros: tiene la resolución de la malla, y así se declara junto al valor (RC-46).
  - 5a. *No aparece ningún aviso.* No significa que la maniobra sea segura: solo se vigilan las
    estructuras marcadas, y el sistema nunca califica la maniobra (RC-30).
  - Además: ES-1 a ES-5.
- **Postcondiciones:**
  - Éxito: el tejido eliminado ya no forma parte del modelo simulado; sus métricas geométricas
    están disponibles; todo consta en el registro. La maniobra se puede deshacer (UC-16).
  - Fallo o interrupción: no se elimina más tejido que el ya eliminado antes de la interrupción;
    el estado es coherente y reproducible.
- **Reglas de seguridad y de datos:** RC-07, RC-30, RC-43, RC-45, RC-46, RC-50, RC-51, RC-52,
  RC-53, RC-58. El sistema **no predice** el resultado hemodinámico ni clínico de la resección,
  ni dice si es suficiente o adecuada. No hay sangre, sutura ni colisión detallada entre
  instrumento y tejido.
- **Requisitos no funcionales asociados:** RNF-01, RNF-02, RNF-07, RNF-62, RNF-72, RNF-73,
  RNF-75, RNF-79.
- **Componentes implicados:** `edge/crates/starkpel-runtime`, `edge/crates/starkpel-sim`,
  `edge/crates/starkpel-gesture`, `edge/crates/starkpel-scene`, `simulator/`.
- **Prioridad:** MVP v0.1.
- **Estado:** Planificado.

---

### UC-16 · Deshacer, reiniciar y comparar alternativas

- **Actor principal:** facilitador, a petición del operador.
- **Actores secundarios:** operador; observadores; runtime.
- **Disparador:** el equipo quiere corregir una maniobra o comparar dos formas de hacerla.
- **Precondiciones:** sesión activa; supervisor fuera de los estados detenido y en falla, con
  dos salvedades del contrato: reiniciar el ensayo se admite en falla, y marcar o cerrar una
  toma se admite en ambos.
- **Flujo principal:**
  1. *Deshacer.* El facilitador envía `undo`. Se deshace la última acción confirmada: una
     maniobra, una medida, una anotación o un cambio del plano de corte. Las medidas afectadas
     quedan marcadas como desactualizadas.
  2. *Guardar una alternativa.* El facilitador guarda el estado del ensayo en la ranura A
     (`snapshot`): estado de la simulación, vista, plano de corte, medidas y anotaciones.
  3. El operador ensaya otra variante (por ejemplo, tras deshacer o reiniciar) y el facilitador
     la guarda en la ranura B.
  4. *Comparar.* El facilitador restaura A o B alternativamente. El equipo compara las métricas
     geométricas de cada una. Al restaurar, la herramienta queda desarmada.
  5. *Reiniciar.* El facilitador reinicia la vista, el ensayo (la región simulable vuelve a su
     estado inicial y se descartan maniobras y riesgos pendientes) o todo (`reset`).
  6. Opcionalmente, el facilitador marca una **toma** con nombre para localizar después un tramo
     en el registro (`start_recording`, `stop_recording`).
- **Flujos alternativos y de excepción:**
  - 1a. *No hay nada que deshacer.* Rechazo (`nothing_to_undo`).
  - 1b. *No existe rehacer.* Una maniobra deshecha no se puede volver a aplicar; si se quiere
    conservar, hay que guardarla antes en una ranura.
  - 2a. *Solo hay dos ranuras.* Guardar en una ranura ocupada sustituye su contenido; el
    registro conserva ambas operaciones.
  - 4a. *Se restaura una ranura vacía.* Rechazo (`unknown_snapshot`).
  - 4b. *Comparación lado a lado.* No existe en v0.1: las alternativas se ven de una en una.
  - 4c. *El equipo pide al sistema cuál es mejor.* El sistema no ordena ni recomienda
    alternativas (RC-30).
  - 5a. *Reinicio en estado de falla.* Reiniciar el ensayo o todo es la forma de salir de la
    falla sin cerrar la sesión (UC-17).
  - 6a. *Ya hay una toma en curso, o no la hay al cerrarla.* Rechazo (`already_recording`,
    `not_recording`).
  - Además: ES-1 a ES-5.
- **Postcondiciones:**
  - Éxito: la escena refleja la operación pedida. El registro de sesión **no pierde nada**:
    deshacer, restaurar y reiniciar son registros nuevos.
  - Fallo: la escena no cambia.
- **Reglas de seguridad y de datos:** RC-23, RC-30, RC-42, RC-52.
- **Requisitos no funcionales asociados:** RNF-07, RNF-53, RNF-76.
- **Componentes implicados:** `edge/crates/starkpel-runtime`, `edge/crates/starkpel-sim`,
  `edge/crates/starkpel-scene`, `simulator/`.
- **Prioridad:** MVP v0.1. Las variantes con nombre, más de dos alternativas y la comparación
  lado a lado son posteriores.
- **Estado:** Planificado.

---

### UC-17 · Pausar, detener y reanudar por seguridad

- **Actor principal:** el supervisor de seguridad del runtime; para la parada, cualquier persona
  de la sala.
- **Actores secundarios:** operador; facilitador; nodo periférico.
- **Disparador:** durante una sesión activa aparece una condición que hace inseguro o imposible
  seguir interactuando.
- **Precondiciones:** sesión activa.
- **Flujo principal (pérdida de seguimiento, el caso más frecuente):**
  1. Se pierde el seguimiento de la mano que estaba actuando, o ninguna mano supera el umbral de
     confianza con el embrague pisado.
  2. El supervisor pasa a pausa: suelta los agarres, desarma la herramienta y los gestos dejan
     de actuar. La simulación y la reproducción siguen. La interfaz muestra el motivo.
  3. El seguimiento se recupera y la condición desaparece.
  4. Nada se reanuda solo: el operador vuelve a actuar de forma deliberada y, si quiere seguir
     eliminando tejido, vuelve a armar la herramienta.
  5. Cada transición queda en el registro de sesión con sus motivos.
- **Flujos alternativos y de excepción:**
  - A. *Parada.* Cualquiera pulsa el botón de parada. El supervisor pasa a detenido: congela la
    simulación, la reproducción y la interacción, suelta los agarres y desarma. Se sale cuando el
    botón se libera y el periférico está conectado. No se elimina tejido mientras dura.
  - B. *Periférico perdido* (cable desconectado, nodo bloqueado, tramas inválidas). Equivale a
    parada activa y embrague suelto. Se sale cuando vuelven las tramas válidas (UC-23).
  - C. *Alto por gesto.* El operador muestra la palma abierta con el embrague pisado. El
    supervisor pasa a pausa. Para volver a actuar hay que soltar y volver a pisar el embrague.
  - D. *Latencia fuera de presupuesto de forma sostenida.* El supervisor pasa a degradado: baja
    la calidad de simulación por debajo de la configurada y lo avisa. Cuando la latencia vuelve
    al presupuesto, recupera la calidad. El cambio queda en el registro para que la reproducción
    sea idéntica, y la mesa emite una alarma hacia la nube.
  - E. *Simulación inestable.* El supervisor pasa a falla y congela. Se sale reiniciando el
    ensayo (UC-16) o cerrando la sesión (UC-19).
  - F. *Incidente de integridad:* el paquete cargado deja de verificar o el registro de sesión no
    se puede escribir. Falla, como en E, y alarma. El registro sigue siendo verificable hasta su
    último registro completo.
  - G. *Varias condiciones a la vez.* Manda la más restrictiva; la interfaz lista todas las
    activas.
  - H. *Poco espacio de almacenamiento.* Aviso, sin cambio de estado.
  - I. *Se cierra la consola.* Con entradas simuladas (v0.1 sin hardware), el periférico simulado
    se considera perdido y se aplica B. Con un periférico real la sesión sigue, pero no hay
    órdenes de consola hasta que una conexión recupere el control.
  - J. *El proceso del runtime termina de forma anómala o se corta la energía.* El registro
    queda sin cierre pero verificable hasta su último registro completo. Al arrancar no hay
    sesión: se inicia una nueva (UC-10), con un archivo nuevo.
  - K. *La mesa pierde la conexión con la nube.* Sin efecto sobre la sesión.
  - L. *Reanudación tras una parada larga o una inactividad prolongada.* En v0.1 la sesión
    continúa sin repetir la confirmación de identidad del caso. Repetirla es una propuesta
    clínica por validar y queda como posterior (RC-16).
- **Postcondiciones:**
  - Éxito: el sistema está en un estado seguro, visible para todos, y nada vuelve a actuar sin
    una acción deliberada de una persona. Todas las transiciones constan en el registro.
  - Fallo: no aplica; si el supervisor no puede garantizar el estado, entra en falla.
- **Reglas de seguridad y de datos:** RC-03, RC-52, RC-54, RC-55, RC-59. La parada es una
  **pausa de interacción con falla segura**, no una parada de emergencia certificada. Con un
  solo contacto no se distingue el botón pulsado del cable cortado, y un cortocircuito de la
  línea no se detecta.
- **Requisitos no funcionales asociados:** RNF-08, RNF-09, RNF-10, RNF-20, RNF-36, RNF-42,
  RNF-56.
- **Componentes implicados:** `edge/crates/starkpel-runtime`, `edge/crates/starkpel-hid`,
  `edge/crates/starkpel-gesture`, `edge/crates/starkpel-sim`, `firmware/pedal-node/`,
  `simulator/`.
- **Prioridad:** MVP v0.1.
- **Estado:** Planificado.

---

### UC-18 · Traspasar el control a otro operador

- **Actor principal:** operador que cede el control.
- **Actores secundarios:** facilitador (ejecuta el traspaso); nuevo operador; runtime.
- **Disparador:** otro miembro del equipo va a operar la mesa.
- **Precondiciones:** sesión activa; el nuevo operador figura entre los usuarios autorizados del
  boleto.
- **Flujo principal:**
  1. El operador anuncia el traspaso y suelta el embrague.
  2. El facilitador elige al nuevo operador en la consola (`set_operator`).
  3. El runtime cancela las acciones en curso, suelta los agarres, desarma la herramienta y pone
     el supervisor en pausa por traspaso. El traspaso queda en el registro de sesión con el
     operador saliente y el entrante.
  4. La interfaz muestra al nuevo operador.
  5. El nuevo operador ocupa su lugar y pisa el embrague. Como la pausa por traspaso solo se
     levanta con el embrague suelto, hace falta soltar y volver a pisar para actuar.
- **Flujos alternativos y de excepción:**
  - 2a. *La persona elegida no figura en el boleto.* Rechazo (`unauthorized_user`); el operador
    no cambia.
  - 2b. *Se elige al mismo operador.* Sin efecto.
  - 2c. *Traspaso con la parada activa o en falla.* Se aplica; la interacción sigue bloqueada
    por la otra condición.
  - 3a. *Hay un evento de riesgo pendiente.* Sigue pendiente para el nuevo operador; su
    reconocimiento se registrará con el operador vigente en ese momento.
  - 5a. *Quien se pone a la mesa no es la persona elegida.* El sistema no puede detectarlo: no
    prueba la identidad de nadie. Es un límite declarado.
  - 5b. *Entra en el volumen la mano de un observador.* El sistema no distingue de quién es una
    mano. La barrera es de procedimiento: solo actúan gestos mientras el embrague está pisado, y
    el embrague lo pisa el operador. Reforzar esta barrera por software queda por estudiar con
    un sensor real.
  - Además: ES-1 a ES-5.
- **Postcondiciones:**
  - Éxito: hay un nuevo operador vigente, visible y registrado; no quedó ninguna acción en curso
    ni herramienta armada del operador anterior.
  - Fallo: el operador no cambia.
- **Reglas de seguridad y de datos:** RC-05, RC-52, RC-56. Los operadores figuran en el registro
  con identificadores opacos; no se registra quién observa.
- **Requisitos no funcionales asociados:** RNF-25, RNF-53, RNF-74.
- **Componentes implicados:** `edge/crates/starkpel-runtime`, `simulator/`, `contracts/`.
- **Prioridad:** MVP v0.1. El puntero de observador es posterior.
- **Estado:** Planificado.

---

### UC-19 · Cerrar la sesión y registrar el plan final

- **Actor principal:** operador.
- **Actores secundarios:** facilitador; runtime; agente IoT.
- **Disparador:** el equipo da por terminado el ensayo.
- **Precondiciones:** sesión activa.
- **Flujo principal:**
  1. La consola ofrece el formulario del **plan final**: abordaje, profundidad, longitud y
     anchura de la resección, y si el plan cambió respecto del previo. Se puede omitir.
  2. El formulario se envía con `submit_plan` y queda en el registro como `plan_final`.
  3. El facilitador cierra la sesión (`end_session`).
  4. El runtime suelta los agarres, desarma la herramienta, cierra la toma en curso si la hay y
     escribe el registro de cierre con el número de registros y el hash del estado final. La
     confirmación de identidad y el operador quedan anulados: una sesión nueva debe repetirlos.
  5. La mesa emite el evento de sesión terminada, con el número de registros y el hash del
     último, y deja el registro pendiente de subida.
  6. Cuando hay conexión, la mesa sube el registro al plano de control (UC-31).
- **Flujos alternativos y de excepción:**
  - 1a. *Plan final omitido.* Queda registrado como omitido. *Segundo envío:* rechazo
    (`already_submitted`).
  - 3a. *Se cierra la sesión sin enviar el plan final.* Se admite; la sesión no tendrá
    `plan_final` y no aporta a la medida de H5.
  - 3b. *Cierre con la parada activa o en falla.* Se admite; es una de las salidas de la falla.
  - 4a. *Apagado ordenado del runtime con la sesión activa.* El runtime cierra la sesión y el
    registro con motivo de apagado.
  - 4b. *Apagado abrupto.* El registro queda sin cierre («íntegro e incompleto»); se sube igual
    y el plano de control lo clasifica así (UC-31).
  - 5a. *Mesa sin conexión.* El evento y la referencia al registro quedan en la cola local, que
    nunca los descarta, y se envían al reconectar.
  - 6a. *La subida falla.* La mesa reintenta; solo marca el registro como subido tras una
    respuesta de éxito.
  - 6b. *El boleto venció, se revocó o el caso se retiró durante la sesión.* La sesión no se
    interrumpió; al cerrarla ya no hay permiso y no se puede iniciar otra. Si el caso dejó de
    estar asignado, su copia local se borra ahora.
- **Postcondiciones:**
  - Éxito: el registro está cerrado, su cadena verifica y contiene el plan final declarado u
    omitido; la mesa queda lista para otra sesión.
  - Fallo: si el cierre no pudo escribirse, el registro queda incompleto pero verificable hasta
    su último registro completo.
- **Reglas de seguridad y de datos:** RC-13, RC-14, RC-15, RC-23.
- **Requisitos no funcionales asociados:** RNF-40, RNF-41, RNF-42, RNF-53.
- **Componentes implicados:** `edge/crates/starkpel-runtime`, `edge/crates/starkpel-agent`,
  `simulator/`, `contracts/`.
- **Prioridad:** MVP v0.1.
- **Estado:** Planificado.
