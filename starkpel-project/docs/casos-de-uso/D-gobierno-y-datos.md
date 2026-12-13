# D · Gobierno y datos (UC-30 a UC-38)

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

Casos de uso sobre quién puede hacer qué, qué queda registrado, cuánto se conserva y cómo se
obtienen los datos que permiten evaluar las hipótesis del proyecto.

Catálogo y actores: [../01-casos-de-uso.md](../01-casos-de-uso.md). Requisitos RNF-xx:
[../02-requisitos-no-funcionales.md](../02-requisitos-no-funcionales.md). Reglas RC-xx:
[../03-consideraciones-clinicas.md](../03-consideraciones-clinicas.md). Las excepciones comunes
de las operaciones sobre la API del plano de control (EC-1 a EC-6) están definidas en
[A-preparacion-de-casos.md](A-preparacion-de-casos.md) y valen también aquí.

**Límites de alcance de todo este archivo.** El plano de control de v0.1 se usa por su API; no
hay consola web de administración. Las identidades de las personas las gestiona un proveedor de
identidad externo: el plano de control confía en los roles que trae el token. Este repositorio
no contiene análisis legal ni fija plazos de conservación: los que aparecen son parámetros
configurables.

**Datos que el sistema guarda sobre personas.** Identificadores opacos de usuario y su rol, en
boletos, registros de sesión y auditoría. No se guardan nombres en esos documentos, no se
registra quién observa una sesión y ningún campo está pensado para datos de pacientes.

---

### UC-30 · Administrar los roles de los usuarios del tenant

- **Actor principal:** administrador del *tenant* (`tenant_admin`).
- **Actores secundarios:** proveedor de identidad del hospital; plano de control.
- **Disparador:** una persona se incorpora, cambia de función o deja de participar.
- **Precondiciones:** el *tenant* existe (UC-37) y tiene un proveedor de identidad cuyas claves
  públicas conoce el plano de control.
- **Flujo principal:**
  1. El administrador asigna a la persona, en el proveedor de identidad, uno o más roles del
     *tenant*: `surgeon`, `imaging_specialist`, `case_engineer` o `tenant_admin`.
  2. La persona se autentica y obtiene un token que lleva su identificador, su *tenant* y sus
     roles.
  3. En cada petición, el plano de control verifica el token y aplica la matriz de permisos y el
     aislamiento por *tenant*.
  4. Para retirar un rol, el administrador lo quita en el proveedor de identidad; deja de valer
     cuando vence el token vigente.
- **Flujos alternativos y de excepción:**
  - 1a. *Una persona con dos roles* (por ejemplo, `case_engineer` e `imaging_specialist`). Se
    admite; el principio de cuatro ojos compara **personas**, no roles: quien subió un paquete no
    puede hacer su control de calidad con ningún rol (UC-05).
  - 3a. *Token inválido, vencido o de otro emisor.* Rechazo (EC-1).
  - 3b. *El token trae un rol que no existe.* Se ignora ese rol.
  - 4a. *La persona que pierde el rol figura en boletos vigentes.* Los boletos siguen valiendo en
    las mesas hasta que venzan o se revoquen: el administrador debe revocarlos (UC-08).
  - 4b. *Se necesita retirar el acceso de inmediato.* Depende de la duración del token, que fija
    el proveedor de identidad; el plano de control de v0.1 no mantiene una lista de tokens
    revocados.
  - *Directorio de usuarios.* La propuesta de diseño es una referencia mínima por `user_id`,
    sin nombres ni correos, creada cuando la persona presenta por primera vez un token válido
    ([06, sección 2](../06-modelo-de-dominio.md#2-entidades-del-contexto-de-gobierno)).
    Consecuencia: una persona debe haberse autenticado una vez antes de figurar en un boleto.
- **Postcondiciones:**
  - Éxito: la persona puede hacer exactamente lo que sus roles permiten, dentro de su *tenant*.
  - Fallo: los permisos no cambian.
- **Reglas de seguridad y de datos:** RC-25. El rol `platform_admin` gestiona *tenants* y **no
  lee datos clínicos**. El rol `device` es de las mesas, no de personas.
- **Requisitos no funcionales asociados:** RNF-12, RNF-13, RNF-14, RNF-25.
- **Componentes implicados:** `cloud/control-plane/`, `deploy/compose/`, `deploy/k8s/`.
- **Prioridad:** MVP v0.1 para la autorización por roles del token (con claves locales en las
  pruebas). La integración con un proveedor de identidad real no se ejecuta en el entorno de
  construcción.
- **Estado:** Planificado.

---

### UC-31 · Recibir, verificar e indexar un registro de sesión

- **Actor principal:** la mesa (agente IoT, rol `device`).
- **Actores secundarios:** plano de control; puente MQTT.
- **Disparador:** una sesión se cerró (UC-19), o quedó interrumpida, y la mesa tiene conexión.
- **Precondiciones:** la mesa está dada de alta y no está revocada.
- **Flujo principal:**
  1. La mesa publica el evento de sesión terminada, que incluye el número de registros y el hash
     del último registro.
  2. La mesa sube por HTTPS el archivo del registro de sesión.
  3. El plano de control comprueba que la mesa pertenece al *tenant* y no está revocada.
  4. El plano de control verifica el archivo según el contrato: cadena de hashes, numeración,
     tiempos no decrecientes y validez de cada registro contra el esquema.
  5. El plano de control compara el número de registros y el hash del último con los del evento
     de sesión terminada, que actúa como ancla externa. El contrato define el ancla; cómo trata
     el plano de control una discrepancia (5a) es una propuesta de este documento.
  6. El plano de control guarda el archivo original sin modificarlo e indexa la sesión: caso,
     versión y hash del manifiesto, mesa, boleto, operadores, duración, herramientas usadas,
     volumen eliminado, medidas y eventos de riesgo.
  7. El plano de control deriva de los registros el **resumen del plan**: plan previo y plan
     final, si cambió, medidas, hallazgos anotados, eventos de riesgo y su reconocimiento. El
     resumen lleva los identificadores de caso, versión, hash y sesión, y los rótulos de
     prototipo y de origen del caso.
  8. El plano de control responde con éxito y lo audita. La mesa marca el registro como subido.
- **Flujos alternativos y de excepción:**
  - 2a. *La subida se interrumpe.* No se guarda nada parcial; la mesa reintenta.
  - 2b. *El mismo registro se sube dos veces.* El resultado es el mismo; no hay duplicados.
  - 3a. *La mesa es de otro tenant o está revocada.* Rechazo.
  - 4a. *Cadena rota.* El plano de control rechaza el registro: no lo indexa ni lo resume. El
    rechazo se audita con el veredicto y el punto de la rotura. La mesa conserva su copia, que
    es la evidencia para investigar.
  - 4b. *Registro íntegro pero incompleto* (sin cierre, o con una última línea truncada, por un
    apagado abrupto). Se acepta marcado como incompleto; se indexa y se resume hasta su último
    registro completo.
  - 4c. *Archivo inválido* (vacío, sin cabecera de sesión, con huecos de numeración). Rechazo.
  - 4d. *Formato de registro desconocido.* Se puede verificar la cadena, pero no se interpreta ni
    se resume.
  - 5a. *El archivo no coincide con el ancla del evento.* La cadena interna puede ser válida y
    aun así el archivo haber sido reescrito entero: se marca como discrepante y no se da por
    verificado.
  - 5b. *El evento de sesión terminada todavía no llegó.* La comparación se hace cuando ambos
    datos están disponibles; mientras tanto el registro figura como pendiente de ancla.
  - 6a. *La sesión es de un caso que después fue retirado.* Se acepta y queda señalada (RC-24).
- **Postcondiciones:**
  - Éxito: el registro original está guardado, su veredicto de verificación consta, y la sesión
    y su resumen son consultables (UC-32).
  - Fallo: el registro no se indexa; el motivo consta; la mesa lo conserva.
- **Reglas de seguridad y de datos:** RC-14, RC-15, RC-22, RC-23, RC-24. La cadena de hashes
  detecta alteraciones accidentales y ediciones que no recalculan la cadena; no protege por sí
  sola contra quien reescribe el archivo entero, y por eso existe el ancla del paso 5.
- **Requisitos no funcionales asociados:** RNF-13, RNF-15, RNF-18, RNF-27, RNF-42, RNF-53,
  RNF-64.
- **Componentes implicados:** `cloud/control-plane/`, `edge/crates/starkpel-agent`,
  `contracts/`.
- **Prioridad:** MVP v0.1.
- **Estado:** Planificado.

---

### UC-32 · Consultar las sesiones y el resumen del plan

- **Actor principal:** cirujano (`surgeon`).
- **Actores secundarios:** otros roles del *tenant* con permiso de lectura de sesiones, según la
  matriz de permisos; plano de control.
- **Disparador:** el equipo quiere revisar lo ensayado, o el cirujano quiere el resumen del plan
  antes de la cirugía.
- **Precondiciones:** la sesión se subió e indexó (UC-31).
- **Flujo principal:**
  1. El actor lista las sesiones de su *tenant*, filtrando por caso, mesa o fecha.
  2. El actor abre una sesión y ve sus datos de índice y su veredicto de verificación.
  3. El actor consulta el resumen del plan: plan previo y plan final, si cambió, medidas,
     hallazgos, eventos de riesgo y métricas geométricas de las maniobras.
  4. Si lo necesita, el actor descarga el archivo original del registro.
  5. Cada lectura queda auditada.
- **Flujos alternativos y de excepción:**
  - 2a. *La sesión está incompleta o discrepante.* Se muestra con ese estado; un resumen de un
    registro incompleto lo indica.
  - 2b. *El caso de la sesión fue retirado después.* Se muestra señalada.
  - 3a. *No se declaró el plan previo o el final.* El resumen dice que no se declaró; no lo
    infiere.
  - 3b. *El lector busca una valoración.* El resumen describe geometría y lo declarado por el
    equipo. **No califica** el plan ni predice resultados (RC-30).
  - 4a. *La sesión fue eliminada* (UC-35). No se encuentra; la auditoría conserva el hecho de la
    eliminación.
  - *Formato del resumen.* En v0.1 es un documento JSON. Una versión imprimible es posterior.
  - Además: EC-1 a EC-3.
- **Postcondiciones:**
  - Éxito: el actor obtuvo los datos pedidos y la lectura consta en la auditoría.
  - Fallo: no se entrega nada.
- **Reglas de seguridad y de datos:** RC-01, RC-02, RC-07, RC-14, RC-15, RC-30. El resumen del
  plan es un registro de un ensayo sobre un modelo; **no es un documento clínico** ni forma
  parte de ninguna historia clínica.
- **Requisitos no funcionales asociados:** RNF-13, RNF-14, RNF-27, RNF-32.
- **Componentes implicados:** `cloud/control-plane/`, `contracts/`.
- **Prioridad:** MVP v0.1.
- **Estado:** Planificado.

---

### UC-33 · Reproducir y verificar una sesión grabada

- **Actor principal:** preparador de casos o ingeniero que investiga una sesión
  (`case_engineer`).
- **Actores secundarios:** runtime, en modo de reproducción.
- **Disparador:** se quiere comprobar que un registro corresponde a lo que ocurrió, investigar
  un comportamiento o comparar dos versiones del software o del modelo de tejido.
- **Precondiciones:** el actor tiene el archivo del registro y el mismo paquete de caso (mismo
  hash de manifiesto), y un binario del runtime. La reproducción se hace en un equipo de borde o
  de desarrollo, no en la nube.
- **Flujo principal:**
  1. El actor ejecuta la reproducción indicando el registro y el paquete.
  2. El runtime verifica la cadena del registro.
  3. El runtime carga el caso y comprueba que su hash es el que consta en la cabecera de la
     sesión.
  4. El runtime se configura como indica la cabecera y reinyecta, cada uno en su instante, los
     registros de entrada: cuadros de manos, entradas del periférico, órdenes (también las
     rechazadas) y cambios de configuración de la simulación.
  5. El runtime compara cada hash de estado recalculado con el registrado.
  6. El runtime informa que la reproducción coincide, o el primer instante en que diverge, y
     termina con un código de salida acorde.
- **Flujos alternativos y de excepción:**
  - 2a. *Cadena rota o archivo inválido.* No se reproduce; se informa el veredicto.
  - 2b. *Registro incompleto.* Se reproduce hasta su último registro completo.
  - 3a. *El paquete no es el de la sesión.* No se reproduce.
  - 4a. *Tipo de registro o formato desconocidos.* No se puede garantizar la reproducción; se
    informa.
  - 5a. *Divergencia.* Se informa el instante. Causas posibles: binario o arquitectura distintos
    de los de la grabación (el determinismo solo se exige con el mismo binario y la misma
    arquitectura), un registro alterado o un defecto.
  - 5b. *Comparar dos modelos de tejido.* Con las mismas entradas y otro modelo, los hashes de
    estado difieren por definición; lo comparable son las métricas geométricas resultantes.
  - *Ver la sesión reproducida.* Con el adaptador de reproducción, la sesión se puede ver en el
    simulador. Verla en una pantalla de campo de luz real es posterior.
- **Postcondiciones:**
  - Éxito: consta si la sesión es reproducible bit a bit en ese binario.
  - Fallo: consta por qué no se pudo reproducir o dónde divergió.
- **Reglas de seguridad y de datos:** RC-22, RC-23.
- **Requisitos no funcionales asociados:** RNF-07, RNF-42, RNF-53, RNF-62, RNF-64.
- **Componentes implicados:** `edge/crates/starkpel-runtime`, `edge/crates/starkpel-core`,
  `edge/crates/starkpel-sim`, `edge/crates/starkpel-scene`, `tools/e2e/`, `contracts/`.
- **Prioridad:** MVP v0.1.
- **Estado:** Planificado.

---

### UC-34 · Consultar y verificar la auditoría

- **Actor principal:** administrador del *tenant* (`tenant_admin`).
- **Actores secundarios:** plano de control.
- **Disparador:** una revisión periódica, la investigación de un incidente o la necesidad de
  reconstruir quién hizo qué sobre un caso.
- **Precondiciones:** el actor tiene el rol `tenant_admin` en el *tenant*.
- **Flujo principal:**
  1. El actor consulta los registros de auditoría de su *tenant*, filtrando por recurso, por
     actor o por fecha.
  2. Cada registro dice quién (identificador opaco y rol), qué operación, sobre qué recurso,
     cuándo y con qué resultado. Incluye las lecturas de datos de casos y de sesiones y los
     intentos rechazados.
  3. El actor pide verificar la cadena de hashes de la auditoría.
  4. El plano de control recalcula la cadena e informa que es íntegra.
- **Flujos alternativos y de excepción:**
  - 1a. *Un usuario sin el rol, o de otro tenant, consulta.* Rechazo (EC-2, EC-3).
  - 2a. *El actor busca datos del caso en la auditoría.* No los hay: la auditoría guarda
    identificadores, no contenido.
  - 4a. *La cadena no verifica.* Se informa la primera fila que no encaja. Es un incidente: hay
    que investigar el almacenamiento.
  - *Verificación periódica automática.* Es posterior; en v0.1 la verificación se hace a
    petición.
  - *Límite.* La cadena detecta la alteración o el borrado de filas; no protege contra quien
    puede reescribir la tabla entera. Un anclaje externo de la cadena es posterior.
- **Postcondiciones:**
  - Éxito: el actor tiene la traza pedida y el resultado de la verificación.
  - Fallo: no se entrega nada.
- **Reglas de seguridad y de datos:** RC-21, RC-25 (la auditoría es donde se comprueba quién
  subió, revisó y aprobó cada paquete).
- **Requisitos no funcionales asociados:** RNF-13, RNF-14, RNF-18, RNF-27.
- **Componentes implicados:** `cloud/control-plane/`.
- **Prioridad:** MVP v0.1.
- **Estado:** Planificado.

---

### UC-35 · Eliminar datos y aplicar la retención

- **Actor principal:** administrador del *tenant* (`tenant_admin`).
- **Actores secundarios:** plano de control (con su almacenamiento); mesas.
- **Disparador:** un caso o una sesión ya no debe conservarse.
- **Precondiciones:** el actor tiene el rol `tenant_admin`. Si el caso está publicado, primero
  se retira o se archiva (UC-09).
- **Flujo principal:**
  1. El actor pide eliminar un caso, con todos sus paquetes, o una sesión, e indica el motivo.
  2. El plano de control comprueba que el recurso se puede eliminar.
  3. **Borrado lógico inmediato:** el recurso deja de listarse y de poder descargarse.
  4. **Borrado físico:** el plano de control elimina del almacenamiento los paquetes o el archivo
     del registro.
  5. Queda una constancia en la auditoría, sin datos del caso: identificadores, quién, cuándo y
     motivo.
  6. Si el caso estaba asignado a alguna mesa, sale de su sombra deseada y la mesa borra su
     copia al sincronizar (UC-24).
- **Flujos alternativos y de excepción:**
  - 2a. *El caso está publicado o tiene boletos vigentes.* Rechazo: primero hay que retirarlo.
    (Supuesto de este documento; la regla exacta la fija el plano de control.)
  - 4a. *El almacenamiento no responde.* El recurso sigue lógicamente eliminado; el borrado
    físico queda pendiente, es visible como tal y se reintenta.
  - 4b. *Copias de seguridad.* No se purgan al instante; desaparecen al rotar las copias. El
    plazo depende del despliegue y no se puede verificar en v0.1.
  - 6a. *Una mesa sin conexión conserva su copia.* La borrará al reconectar.
  - 6b. *Las sesiones de un caso eliminado.* Se eliminan por separado. Si se conservan, siguen
    refiriéndose al caso por su identificador y su hash, sin acceso a su contenido.
  - *Retención automática por plazo.* Es posterior: en v0.1 la eliminación es a petición. Los
    plazos serían parámetros del *tenant*; este proyecto no los fija.
  - *La auditoría.* No se elimina con este caso de uso.
  - Además: EC-1 a EC-5.
- **Postcondiciones:**
  - Éxito: el recurso no es accesible ni existe en el almacenamiento primario, y consta su
    eliminación.
  - Fallo: el recurso sigue existiendo, o está lógicamente eliminado con el borrado físico
    pendiente.
- **Reglas de seguridad y de datos:** RC-15, RC-24.
- **Requisitos no funcionales asociados:** RNF-13, RNF-18, RNF-25, RNF-28.
- **Componentes implicados:** `cloud/control-plane/`, `edge/crates/starkpel-agent`.
- **Prioridad:** MVP v0.1 para la eliminación a petición. La retención automática es posterior.
- **Estado:** Planificado.

---

### UC-36 · Administrar las claves de firma del tenant

- **Actor principal:** administrador del *tenant* (`tenant_admin`).
- **Actores secundarios:** preparador de casos (genera y custodia el par de claves de firma de
  paquetes); pipeline; plano de control (con su proveedor de claves).
- **Disparador:** se va a firmar el primer paquete del *tenant*, toca rotar una clave o se
  sospecha que una clave privada se ha visto comprometida.
- **Precondiciones:** el *tenant* existe (UC-37).
- **Flujo principal (registro):**
  1. El preparador genera, dentro del hospital, un par de claves de firma de paquetes con el
     pipeline. La clave privada queda en un archivo protegido, fuera de cualquier repositorio.
  2. El administrador registra en el plano de control la clave pública y su identificador. Queda
     activa.
  3. A partir de ese momento el plano de control acepta paquetes firmados con esa clave (UC-04).
- **Flujo principal (rotación):**
  4. Se genera y se registra una clave nueva (pasos 1 y 2). Durante la transición conviven dos
     claves activas.
  5. Los paquetes nuevos se firman con la clave nueva.
  6. El administrador revoca la clave anterior. Desde entonces el plano de control rechaza los
     paquetes que se suban firmados con ella.
- **Flujos alternativos y de excepción:**
  - 2a. *Clave mal formada, de otro algoritmo o ya registrada.* Rechazo.
  - 2b. *Alguien intenta registrar una clave privada.* No existe ninguna ruta que la acepte.
  - 4a. *Las mesas ya dadas de alta no conocen la clave nueva.* Una mesa recibe las claves
    públicas de su *tenant* en el alta; cómo recibe después una clave nueva o la revocación de
    una antigua **no está definido en v0.1**. Hasta definirlo, una mesa rechazará un paquete
    firmado con una clave que no conoce (lo informará como clave desconocida), y la solución es
    repetir su alta (UC-20).
  - 6a. *Se revoca la única clave activa.* Se admite, con aviso: no se podrán registrar paquetes
    hasta registrar otra.
  - 6b. *Clave comprometida.* Se revoca de inmediato. Los casos firmados con ella deben
    revisarse: retirarlos (UC-09) y volver a empaquetarlos con otra clave es una decisión del
    *tenant*.
  - *Clave de firma de boletos y clave de la autoridad de certificación de dispositivos.* Las
    crea y custodia el plano de control mediante su proveedor de claves; su rotación tiene el
    mismo problema de distribución descrito en 4a.
  - Además: EC-1 a EC-6.
- **Postcondiciones:**
  - Éxito: el conjunto de claves públicas activas del *tenant* es el deseado y cada cambio está
    auditado.
  - Fallo: el conjunto de claves no cambia.
- **Reglas de seguridad y de datos:** RC-10, RC-21. Las claves privadas de firma de paquetes
  **no llegan nunca a la nube**. Un identificador de clave desconocido es siempre un rechazo, nunca
  un motivo para aceptar sin verificar.
- **Requisitos no funcionales asociados:** RNF-11, RNF-16, RNF-17, RNF-18, RNF-21.
- **Componentes implicados:** `cloud/pipeline/`, `cloud/control-plane/`,
  `edge/crates/starkpel-agent`, `contracts/`.
- **Prioridad:** MVP v0.1 para el registro y la revocación en el plano de control. La
  distribución de claves nuevas a mesas ya dadas de alta es posterior.
- **Estado:** Planificado.

---

### UC-37 · Dar de alta y de baja un tenant

- **Actor principal:** administrador de la plataforma (`platform_admin`).
- **Actores secundarios:** plano de control (con su proveedor de claves); primer administrador
  del *tenant*.
- **Disparador:** un hospital empieza a usar la plataforma, o deja de usarla.
- **Precondiciones:** el actor tiene el rol `platform_admin`.
- **Flujo principal (alta):**
  1. El actor crea el *tenant* con un identificador.
  2. El plano de control dispone, para ese *tenant*, de una autoridad de certificación de
     dispositivos y de una clave de firma de boletos propias (las claves privadas, en el
     proveedor de claves) y de su propia cadena de auditoría. Si las crea en el alta o en su
     primer uso lo fija la documentación del plano de control.
  3. El actor comunica al hospital los datos para configurar su proveedor de identidad y
     designar a su primer `tenant_admin`.
  4. El administrador del *tenant* continúa con UC-30, UC-36 y UC-20.
- **Flujos alternativos y de excepción:**
  - 1a. *Identificador ya usado.* Rechazo por conflicto.
  - 2a. *Falla la creación de las claves.* El *tenant* no se crea a medias.
  - *El administrador de la plataforma intenta leer casos, sesiones o auditoría clínica de un
    tenant.* Rechazo: su rol no lo permite (RNF-14).
  - *Baja de un tenant.* Posterior. Exigiría revocar todas sus mesas (UC-29), eliminar todos sus
    datos (UC-35) y destruir sus claves; v0.1 no lo automatiza.
  - Además: EC-1, EC-3, EC-6.
- **Postcondiciones:**
  - Éxito: existe un *tenant* aislado, con su autoridad de certificación y sus claves, sin datos.
  - Fallo: no existe el *tenant*.
- **Reglas de seguridad y de datos:** RC-15. Ninguna otra regla RC aplica de forma directa. Los
  identificadores y nombres de *tenant* de los datos de prueba son ficticios; el repositorio no
  contiene nombres de instituciones reales.
- **Requisitos no funcionales asociados:** RNF-13, RNF-14, RNF-17, RNF-18.
- **Componentes implicados:** `cloud/control-plane/`.
- **Prioridad:** MVP v0.1 para el alta. La baja es posterior.
- **Estado:** Planificado.

---

### UC-38 · Extraer los datos para evaluar las hipótesis

- **Actor principal:** quien evalúa el prototipo, con un rol del *tenant* que permita leer
  sesiones y auditoría.
- **Actores secundarios:** plano de control.
- **Disparador:** termina una serie de sesiones de evaluación y hay que analizar H2 a H5.
- **Precondiciones:** las sesiones se subieron e indexaron (UC-31).
- **Flujo principal (previsto):**
  1. El actor selecciona un conjunto de sesiones por caso, mesa y fechas.
  2. El sistema entrega, en un formato tabular y sin nombres: por sesión, el plan previo y el
     final, si cambió, las métricas geométricas, los eventos de riesgo, los traspasos, las
     muestras de puntería y los tiempos; por mesa, las series de latencia; por caso, la duración
     de cada etapa de su preparación, tomada de la auditoría.
  3. El actor analiza los datos fuera del sistema.
- **Flujos alternativos y de excepción (previstos):**
  - 2a. *Sesiones hechas con manos virtuales o con un guion.* La cabecera de cada sesión declara
    sus fuentes de entrada: esas sesiones se distinguen y no sirven para H3.
  - 2b. *Sesiones incompletas o discrepantes.* Se entregan señaladas.
  - 2c. *Sesiones con versiones de software, calidades de simulación o modelos de tejido
    distintos.* Cada sesión lleva esos datos en su cabecera; mezclarlas sin distinguirlas
    invalida la comparación.
  - 2d. *Sesiones sin plan declarado.* No aportan a H5.
  - 3a. *El actor espera que el sistema concluya algo.* El sistema entrega datos; no contrasta
    hipótesis, no fija umbrales y no califica nada.
- **Postcondiciones:**
  - Éxito: el actor tiene los datos del conjunto pedido.
  - Fallo: no se entrega nada.
- **Reglas de seguridad y de datos:** RC-14, RC-15, RC-30, RC-48. Lo que un fantoma permite
  evaluar y lo que no está en
  [03, sección 8.3](../03-consideraciones-clinicas.md#83-lo-que-un-fantoma-permite-evaluar-y-lo-que-no).
  El protocolo de evaluación, el consentimiento de los participantes y los cuestionarios quedan
  fuera del software.
- **Requisitos no funcionales asociados:** RNF-13, RNF-25, RNF-27, RNF-53.
- **Componentes implicados:** `cloud/control-plane/`, `tools/e2e/`.
- **Prioridad:** Posterior como exportación consolidada. En v0.1 los mismos datos se obtienen
  sesión por sesión con UC-32 y UC-33, las latencias con UC-26 y las duraciones de las etapas con
  UC-34.
- **Estado:** Planificado (no se implementa en v0.1).
