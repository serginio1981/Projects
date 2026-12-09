# A · Preparación de casos (UC-01 a UC-09)

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

Casos de uso que llevan un caso desde su origen (un fantoma generado por código o un estudio de
biblioteca desidentificado) hasta que está aprobado, publicado en una mesa y autorizado para una
sesión. Ocurren en el hospital (`cloud/pipeline/`) y en la nube (`cloud/control-plane/`).

Catálogo y actores: [../01-casos-de-uso.md](../01-casos-de-uso.md). Reglas RC-xx:
[../03-consideraciones-clinicas.md](../03-consideraciones-clinicas.md). Requisitos RNF-xx:
[../02-requisitos-no-funcionales.md](../02-requisitos-no-funcionales.md). Los nombres de campos
y valores son los de `contracts/`, que prevalece sobre este documento.

**Límite de alcance de todo este archivo.** La conversión de una imagen real en una malla
(segmentación) **no está implementada** en v0.1. El único camino completo de extremo a extremo es
el del fantoma sintético (UC-03). El camino de un estudio de biblioteca llega hasta la serie
desidentificada con su constancia (UC-02); el modelo tendría que venir de una herramienta
externa que este proyecto no entrega.

## Máquina de estados del caso

```mermaid
stateDiagram-v2
  [*] --> draft: crear caso
  draft --> deidentified: registrar origen (constancia o declaración de sintético)
  deidentified --> modeled: subir paquete verificado (UC-04)
  modeled --> qc_passed: control de calidad por otra persona (UC-05)
  qc_passed --> clinically_approved: aprobación de un cirujano (UC-06)
  clinically_approved --> published: publicar a una mesa (UC-07)
  qc_passed --> modeled: paquete nuevo
  clinically_approved --> modeled: paquete nuevo
  clinically_approved --> withdrawn: retirar con motivo (UC-09)
  published --> withdrawn: retirar con motivo (UC-09)
  withdrawn --> modeled: paquete nuevo
  withdrawn --> archived
  published --> archived
  archived --> [*]
```

| Transición | Quién | Condición |
|---|---|---|
| crear → `draft` | `case_engineer`, `imaging_specialist` | — |
| `draft → deidentified` | `case_engineer`, `imaging_specialist` | Origen sintético declarado, o constancia de desidentificación válida |
| `deidentified → modeled` | `case_engineer`, `imaging_specialist` | Paquete verificado; queda registrado quién lo subió |
| `modeled → qc_passed` | `imaging_specialist`, `case_engineer` | **Nunca** quien hizo `deidentified → modeled` |
| `qc_passed → clinically_approved` | `surgeon` | Nota de alcance; ligada al hash exacto del paquete |
| `clinically_approved → published` | `case_engineer`, `tenant_admin` | Primera asignación a una mesa |
| `clinically_approved`, `published → withdrawn` | `surgeon`, `tenant_admin` | Motivo obligatorio |
| `withdrawn → modeled` | `case_engineer`, `imaging_specialist` | Paquete nuevo verificado |
| `withdrawn`, `published → archived` | `tenant_admin` | — |

Los roles de las transiciones de control de calidad, aprobación y retirada son vinculantes. Los
de las demás filas son la propuesta de este documento; la matriz de permisos del plano de
control es la referencia definitiva. Que un caso `published` no admita un paquete nuevo sin
retirarlo antes es también un supuesto de este documento, por confirmar en esa matriz.

## Excepciones comunes a las operaciones sobre el plano de control

Valen para todo paso en que un actor llama a la API del plano de control y no se repiten en cada
caso de uso.

| Id | Situación | Comportamiento |
|---|---|---|
| EC-1 | Token ausente, vencido, con firma o algoritmo inválidos, o con emisor o audiencia erróneos | Se rechaza la petición sin efecto alguno (RNF-12). |
| EC-2 | El recurso pertenece a otro *tenant* | Se responde como si no existiera, sin efecto y sin revelar su existencia (RNF-13). |
| EC-3 | El rol del usuario no permite la operación | Se rechaza sin efecto; el intento queda auditado (RNF-14). |
| EC-4 | El recurso cambió desde que el actor lo leyó (bloqueo optimista) | Se rechaza por conflicto; el actor debe releer y decidir de nuevo. |
| EC-5 | La transición pedida no es válida desde el estado actual | Se rechaza con un error que nombra el estado actual; el estado no cambia. |
| EC-6 | Se repite una creación con la misma clave de idempotencia | Se devuelve el resultado original sin crear un duplicado. |

---

### UC-01 · Definir una plantilla de procedimiento

- **Actor principal:** preparador de casos (`case_engineer`).
- **Actores secundarios:** cirujano (`surgeon`), que asesora el contenido clínico y confirma los
  umbrales al aprobar (UC-06); pipeline.
- **Disparador:** se va a preparar un caso de un procedimiento sin plantilla, o hay que cambiar
  la de un procedimiento existente.
- **Precondiciones:** el preparador dispone del esquema `procedure-template` de `contracts/` y
  del pipeline instalado.
- **Flujo principal:**
  1. El preparador redacta la plantilla como datos: identificador y versión, título,
     herramientas habilitadas (`tools_enabled`), si se permite el modo ensayo y con qué fase
     recomendada (`rehearsal`), vistas y vista por defecto, pasos, definiciones de medidas
     (`measurement_definitions`, con las que son necesarias para el plan), vocabulario de
     anotaciones, abordajes que ofrecerá el formulario del plan (`plan_approaches`) y umbrales de
     aviso (`warning_thresholds`).
  2. El pipeline valida la plantilla contra el esquema del contrato.
  3. La plantilla se incorpora al directorio del paquete sin firmar. Para el escenario de
     referencia, el generador del fantoma escribe la plantilla de la miectomía septal (UC-03).
  4. Al empaquetar, la plantilla queda dentro del manifiesto firmado (UC-04).
- **Flujos alternativos y de excepción:**
  - 1a. *Umbrales sin respaldo clínico.* El software no trae valores clínicos por defecto. Si los
    umbrales son ilustrativos, la plantilla los marca como valores de demostración
    (`demo_values`) y la interfaz los muestra como tales.
  - 1b. *Plantilla que se declara validada.* El contrato fija `clinically_validated` en `false`;
    una plantilla que diga otra cosa no valida.
  - 1c. *Procedimiento que necesita herramientas que no existen.* El catálogo de herramientas es
    cerrado (`navigate`, `clip`, `measure`, `annotate`, `retract`, `resect`, `incise`). Una
    plantilla que requiera otra no se puede expresar en v0.1; el caso queda fuera de alcance.
  - 2a. *La plantilla no valida.* El pipeline informa la ruta del campo y el motivo, y no produce
    nada.
  - 4a. *Cambio de plantilla en un caso ya empaquetado.* Como la plantilla va dentro del
    manifiesto firmado, cambiarla exige un paquete nuevo, que invalida el control de calidad y la
    aprobación (RC-21).
- **Postcondiciones:**
  - Éxito: existe una plantilla válida lista para empaquetarse.
  - Fallo: no hay plantilla; nada se ha modificado.
- **Reglas de seguridad y de datos:** RC-30 (la plantilla no puede contener textos que
  califiquen la adecuación clínica), RC-40, RC-45.
- **Requisitos no funcionales asociados:** RNF-60, RNF-63, RNF-66.
- **Componentes implicados:** `contracts/`, `cloud/pipeline/`; la consumen
  `edge/crates/starkpel-scene`, `edge/crates/starkpel-runtime` y `simulator/`.
- **Prioridad:** MVP v0.1 (plantilla embebida en el paquete). Un registro de plantillas con
  versiones en el plano de control es posterior.
- **Estado:** Planificado.

---

### UC-02 · Desidentificar un estudio dentro del hospital

- **Actor principal:** especialista en imagen (`imaging_specialist`).
- **Actores secundarios:** preparador de casos; pipeline (subcomando `deidentify`).
- **Disparador:** se ha elegido un estudio de imagen para incorporarlo a la biblioteca de casos.
- **Precondiciones:**
  - El estudio está en un directorio accesible desde un equipo del hospital. El pipeline se
    ejecuta en ese equipo; no envía nada a ninguna red.
  - Existe un archivo de secreto local para derivar los identificadores sustitutos.
  - La autorización para usar el estudio como caso de biblioteca se obtiene fuera del software
    (supuesto; este sistema no la gestiona).
- **Flujo principal:**
  1. El especialista ejecuta la desidentificación indicando el directorio de entrada, uno de
     salida distinto y el archivo de secreto.
  2. El pipeline examina cada objeto. Rechaza los que declaran anotaciones quemadas y los de
     modalidades o clases de objeto que no están en la lista permitida.
  3. En los objetos aceptados, el pipeline elimina los atributos privados; elimina o vacía los
     identificadores directos de paciente, de personal, de institución y de equipo; sustituye los
     identificadores únicos de estudio, serie e instancia por otros derivados de forma
     consistente del secreto local; desplaza de forma consistente o elimina las fechas; y marca
     el objeto como desidentificado.
  4. El pipeline escribe las copias desidentificadas en el directorio de salida.
  5. El pipeline produce un informe (conteos por acción, archivos rechazados con su motivo,
     versión de la herramienta) y la **constancia de desidentificación** conforme a su esquema.
  6. El especialista revisa el informe y **examina visualmente** las imágenes en busca de texto
     incrustado en los píxeles, que la herramienta no detecta.
  7. La constancia queda disponible para acompañar al paquete del caso (UC-04).
- **Flujos alternativos y de excepción:**
  - 1a. *Falta el secreto o no se puede leer.* El pipeline termina con error antes de leer
    ningún objeto.
  - 1b. *El directorio de salida coincide con el de entrada o está dentro de él.* El pipeline
    termina con error. Nunca escribe en el directorio de entrada.
  - 2a. *Objeto con anotaciones quemadas declaradas.* Se rechaza y figura en el informe con su
    motivo. Si se rechazan todos los objetos, no se emite constancia.
  - 2b. *Archivo ilegible o que no es DICOM.* Se rechaza y se cuenta; el proceso continúa con el
    resto.
  - 6a. *El especialista encuentra texto identificador en los píxeles de un objeto que no lo
    declaraba.* Descarta el estudio o los objetos afectados. La constancia declara este límite
    (`burned_in_annotations.check = declared_attribute_only`).
  - 7a. *Continuación hacia el modelo.* En v0.1 no hay etapa de segmentación: el subcomando
    correspondiente existe solo como interfaz y termina con un error que explica por qué. El caso
    de uso acaba aquí.
- **Postcondiciones:**
  - Éxito: existen, dentro del hospital, una copia desidentificada del estudio, el informe y la
    constancia. El estudio original no se ha modificado y nada ha salido del hospital.
  - Fallo: no se emite constancia; los archivos de entrada quedan intactos.
- **Reglas de seguridad y de datos:** RC-15, RC-20, RC-40. La desidentificación es un
  **subconjunto declarado y no validado** del perfil básico de confidencialidad de DICOM:
  **no garantiza la anonimización** (texto en píxeles, atributos privados de semántica
  desconocida, reidentificación por la propia anatomía). Los valores de los atributos
  identificadores no se escriben nunca en los registros de diagnóstico.
- **Requisitos no funcionales asociados:** RNF-22, RNF-24, RNF-26, RNF-29.
- **Componentes implicados:** `cloud/pipeline/`, `contracts/`.
- **Prioridad:** MVP v0.1 para la herramienta y la constancia. La continuación hasta un modelo a
  partir de imagen real es posterior.
- **Estado:** Planificado.

---

### UC-03 · Generar el fantoma sintético 4D

- **Actor principal:** preparador de casos (`case_engineer`).
- **Actores secundarios:** pipeline (subcomando `phantom`).
- **Disparador:** se necesita un caso para desarrollar, demostrar o evaluar el sistema.
- **Precondiciones:** pipeline instalado. No interviene ningún dato de paciente.
- **Flujo principal:**
  1. El preparador ejecuta la generación con los parámetros por defecto o con los suyos
     (dimensiones, grosor de pared, tamaño y posición del engrosamiento septal, acortamiento,
     número de fases, duración del ciclo, resolución).
  2. El pipeline genera la geometría paramétrica del ventrículo izquierdo con un engrosamiento
     localizado en el sector septal basal.
  3. El pipeline genera el ciclo: una secuencia periódica de fases con topología constante, para
     la superficie endocárdica izquierda y para la superficie externa de la pared.
  4. El pipeline genera la malla tetraédrica de la pared en la fase de reposo, con sus nodos
     fijos, y declara esa fase (`rest_phase_index`).
  5. El pipeline genera las tres marcas del escenario (anillo aórtico de referencia, zona de
     riesgo del tejido de conducción, región del aparato mitral) con `origin: "synthetic"` y
     `demo_value: true`, y la plantilla de procedimiento de referencia (UC-01).
  6. El pipeline escribe un directorio de paquete sin firmar con `synthetic: true`,
     `source.kind: "synthetic_phantom"` y `deid_attestation: null`.
- **Flujos alternativos y de excepción:**
  - 1a. *Parámetros fuera de rango o incoherentes.* El pipeline termina con un error que nombra
    el parámetro; no escribe nada.
  - 4a. *La malla generada no supera la validación interna* (algún tetraedro invertido o
    degenerado). El pipeline termina con error; no escribe un paquete inválido.
  - 6a. *Repetición.* Con los mismos parámetros, el pipeline produce exactamente los mismos
    bytes; un paquete regenerado tiene los mismos hashes.
- **Postcondiciones:**
  - Éxito: existe un directorio de paquete sin firmar, listo para UC-04.
  - Fallo: no se ha escrito ningún paquete.
- **Reglas de seguridad y de datos:** RC-02, RC-20, RC-41, RC-45. Todos los parámetros por
  defecto son **ilustrativos y sin fuente clínica**. En el sector septal, la superficie externa
  representa la cara derecha del septo (simplificación declarada). El fantoma no es anatomía
  real.
- **Requisitos no funcionales asociados:** RNF-29, RNF-60, RNF-64.
- **Componentes implicados:** `cloud/pipeline/`, `contracts/`.
- **Prioridad:** MVP v0.1.
- **Estado:** Planificado.

---

### UC-04 · Empaquetar, firmar y registrar un paquete de caso

- **Actor principal:** preparador de casos (`case_engineer`) o especialista en imagen
  (`imaging_specialist`).
- **Actores secundarios:** pipeline (subcomandos `bundle` y `verify`); plano de control;
  administrador del *tenant*, que registró antes la clave pública de firma (UC-36).
- **Disparador:** hay un directorio de paquete sin firmar (de UC-03 o de una herramienta
  externa de modelado).
- **Precondiciones:**
  - Existe un par de claves de firma de paquetes. La clave privada está bajo custodia del
    hospital, fuera de cualquier repositorio; la pública está registrada y activa en el *tenant*.
  - Si el origen es un estudio desidentificado, existe su constancia (UC-02).
- **Flujo principal:**
  1. El actor ejecuta el empaquetado. El pipeline calcula el tamaño y el SHA-256 de cada blob,
     escribe `manifest.json`, lo valida contra el esquema, firma sus bytes exactos con la clave
     privada y escribe `manifest.sig`.
  2. El actor ejecuta la verificación independiente del paquete con la clave pública: firma,
     esquema, hashes, tamaños, formas, índices en rango, valores finitos y volúmenes de
     tetraedros positivos.
  3. El actor crea el caso en el plano de control, que queda en `draft`.
  4. El actor registra el origen del caso: la declaración de origen sintético o la constancia de
     desidentificación. El caso pasa a `deidentified`.
  5. El actor sube el paquete.
  6. El plano de control valida el manifiesto contra el esquema, verifica la firma con una clave
     **activa** del *tenant*, verifica el SHA-256 y el tamaño de cada blob, exige la constancia
     si `source.kind` es `deidentified_study` y almacena el paquete direccionado por el hash de
     su manifiesto.
  7. El caso pasa a `modeled`. Queda registrado quién subió el paquete, y la operación queda en
     la auditoría.
- **Flujos alternativos y de excepción:**
  - 1a. *El manifiesto no valida contra el esquema.* El pipeline no firma y termina con error.
  - 2a. *La verificación local falla.* El paquete no se sube.
  - 5a. *La subida se interrumpe.* No se almacena nada parcial; el actor repite la subida (EC-6).
  - 6a. *Firma inválida, clave desconocida, clave revocada o clave de otro tenant.* Rechazo con
    un error específico para cada causa; no se almacena nada.
  - 6b. *Paquete corrupto:* un blob cuyo hash o tamaño no coincide con el manifiesto, o un
    manifiesto editado después de firmar. Rechazo con error específico.
  - 6c. *Falta la constancia en un paquete de estudio desidentificado.* Rechazo (RNF-23).
  - 6d. *Contenido hostil:* rutas con `..`, rutas absolutas, enlaces, archivos que no declara el
    manifiesto o tamaño excesivo. Rechazo sin extraer nada fuera del área temporal.
  - 6e. *Versión de formato desconocida (`bundle_format`).* Rechazo (RNF-66).
  - 6f. *El manifiesto no corresponde a este caso* (`case_id` distinto). Rechazo.
  - 7a. *Paquete nuevo para un caso en `qc_passed` o `clinically_approved`.* Se acepta; el caso
    vuelve a `modeled` y el control de calidad y la aprobación anteriores quedan invalidados
    (RC-21).
  - 7b. *Paquete nuevo para un caso `withdrawn`.* Se acepta; el caso vuelve a `modeled`.
  - 7c. *Paquete nuevo para un caso `published` o `archived`.* Rechazo (EC-5); un caso publicado
    debe retirarse antes (UC-09).
  - Además: EC-1 a EC-6.
- **Postcondiciones:**
  - Éxito: el paquete está almacenado y es inmutable bajo su hash; el caso está en `modeled`;
    hay constancia en la auditoría de quién lo subió.
  - Fallo: no se almacenó nada y el estado del caso no cambió; el rechazo queda auditado.
- **Reglas de seguridad y de datos:** RC-15, RC-20, RC-21, RC-25. La clave privada de firma no
  sale del hospital. La nube no recibe imágenes: solo geometría derivada y la constancia.
- **Requisitos no funcionales asociados:** RNF-11, RNF-13, RNF-16, RNF-17, RNF-22, RNF-23,
  RNF-64, RNF-66.
- **Componentes implicados:** `cloud/pipeline/`, `cloud/control-plane/`, `contracts/`.
- **Prioridad:** MVP v0.1.
- **Estado:** Planificado.

---

### UC-05 · Controlar la calidad del modelo

- **Actor principal:** especialista en imagen (`imaging_specialist`) o preparador de casos
  (`case_engineer`), **distinto** de quien subió el paquete.
- **Actores secundarios:** plano de control; pipeline (`verify`); simulador.
- **Disparador:** un caso llega a `modeled`.
- **Precondiciones:** el revisor tiene uno de los dos roles en el *tenant* del caso.
- **Flujo principal:**
  1. El revisor consulta el caso y descarga su paquete. La lectura queda auditada.
  2. El revisor ejecuta la verificación completa del paquete (la misma de UC-04, paso 2).
  3. El revisor inspecciona el modelo: superficies por fase, continuidad del movimiento, malla,
     marcas y plantilla. Para verlo usa el simulador con un runtime en configuración de
     desarrollo, fuera de una sesión de ensayo (supuesto de este documento: v0.1 no define un
     visor propio de revisión).
  4. El revisor contrasta el modelo con su origen: los parámetros del generador para un fantoma;
     la serie desidentificada, dentro del hospital, para un caso de biblioteca.
  5. El revisor registra el resultado conforme con sus observaciones. El plano de control liga el
     resultado al hash exacto del paquete y pasa el caso a `qc_passed`.
- **Flujos alternativos y de excepción:**
  - 1a. *El revisor es quien subió el paquete.* El plano de control rechaza la transición por el
    principio de cuatro ojos; el intento queda auditado y el estado no cambia.
  - 2a. *La verificación falla.* El revisor registra el rechazo; el caso sigue en `modeled`.
  - 5a. *El modelo tiene defectos.* El revisor registra el rechazo con sus observaciones. El caso
    sigue en `modeled`; corregirlo exige un paquete nuevo (UC-04).
  - 5b. *El paquete cambió durante la revisión.* El resultado se refiere a un hash que ya no es
    el vigente: el plano de control lo rechaza por conflicto (EC-4).
  - Además: EC-1 a EC-5.
- **Postcondiciones:**
  - Éxito: el caso está en `qc_passed`, con el revisor, la fecha, las observaciones y el hash
    registrados.
  - Fallo: el caso sigue en `modeled`.
- **Reglas de seguridad y de datos:** RC-21, RC-25. El control de calidad comprueba la forma y
  la coherencia del modelo; no valida su fidelidad clínica, que es objeto de UC-06.
- **Requisitos no funcionales asociados:** RNF-13, RNF-14, RNF-18, RNF-27.
- **Componentes implicados:** `cloud/control-plane/`, `cloud/pipeline/`, `simulator/`,
  `edge/crates/starkpel-runtime`.
- **Prioridad:** MVP v0.1.
- **Estado:** Planificado.

---

### UC-06 · Aprobar clínicamente el modelo

- **Actor principal:** cirujano (`surgeon`).
- **Actores secundarios:** plano de control; simulador.
- **Disparador:** un caso llega a `qc_passed`.
- **Precondiciones:** el cirujano tiene el rol `surgeon` en el *tenant* del caso.
- **Flujo principal:**
  1. El cirujano revisa el modelo con los mismos medios que en UC-05, paso 3, siguiendo la lista
     de comprobación propuesta en
     [03, sección 6](../03-consideraciones-clinicas.md#6-qué-debe-comprobar-la-aprobación-clínica-del-modelo).
  2. El cirujano confirma los umbrales de aviso de la plantilla embebida en el paquete.
  3. El cirujano redacta la **nota de alcance** (`scope_note`): para qué sirve este modelo y con
     qué restricciones. Para un fantoma, indica que se aprueba un escenario sintético.
  4. El cirujano aprueba. El plano de control registra su identidad, la fecha, la nota de alcance
     y el hash exacto del paquete aprobado, y pasa el caso a `clinically_approved`.
- **Flujos alternativos y de excepción:**
  - 1a. *El cirujano es quien preparó el modelo.* El software de v0.1 no lo impide; se desaconseja
    (RC-25) y queda visible en la auditoría.
  - 2a. *Los umbrales no son adecuados.* Como van dentro del paquete firmado, el cirujano rechaza
    y pide un paquete nuevo con la plantilla corregida.
  - 3a. *Texto con datos de un paciente.* El software no puede detectarlo; el campo lo advierte y
    tiene longitud acotada (RC-15).
  - 4a. *Rechazo.* El cirujano rechaza con motivo. El caso sigue en `qc_passed` con el rechazo
    registrado; corregirlo exige un paquete nuevo, que lo devuelve a `modeled`.
  - 4b. *El paquete cambió durante la revisión.* La aprobación se refiere a un hash que ya no es
    el vigente: rechazo por conflicto (EC-4).
  - 4c. *Un usuario sin rol `surgeon` intenta aprobar.* Rechazo (EC-3).
  - Además: EC-1, EC-2, EC-5.
- **Postcondiciones:**
  - Éxito: el caso está en `clinically_approved`; la aprobación está ligada a un hash concreto y
    cualquier paquete nuevo la invalida. Es condición obligatoria para publicar.
  - Fallo: el caso no cambia de estado.
- **Reglas de seguridad y de datos:** RC-11 (la nota de alcance se mostrará al iniciar cada
  sesión), RC-21, RC-25, RC-30, RC-40, RC-45. La aprobación significa que el cirujano considera
  que el modelo representa el caso para ensayar; **no** valida la mecánica del tejido ni
  convierte el sistema en apto para decisiones clínicas.
- **Requisitos no funcionales asociados:** RNF-14, RNF-18, RNF-25, RNF-27.
- **Componentes implicados:** `cloud/control-plane/`, `simulator/`,
  `edge/crates/starkpel-runtime`.
- **Prioridad:** MVP v0.1. Registrar las respuestas de la lista de comprobación punto por punto
  es posterior.
- **Estado:** Planificado.

---

### UC-07 · Publicar el caso y asignarlo a mesas

- **Actor principal:** preparador de casos (`case_engineer`) o administrador del *tenant*
  (`tenant_admin`).
- **Actores secundarios:** plano de control; puente MQTT; mesa (agente IoT).
- **Disparador:** un caso aprobado debe estar disponible en una mesa para una sesión prevista.
- **Precondiciones:** el caso está en `clinically_approved` o en `published`; la mesa está dada
  de alta y no está revocada (UC-20).
- **Flujo principal:**
  1. El actor elige el caso y una o más mesas del *tenant*.
  2. El plano de control comprueba el estado del caso y que el paquete vigente es el aprobado.
  3. El plano de control añade el caso (`case_id`, `case_version`, `manifest_sha256`) a la lista
     de casos de la sombra deseada de cada mesa, incrementa la versión de la sombra y, si es la
     primera asignación, pasa el caso a `published`.
  4. El puente publica la sombra deseada, retenida.
  5. La mesa sincroniza y verifica el paquete (UC-24) e informa el progreso en su sombra
     reportada.
  6. El actor consulta el estado de sincronización por mesa hasta ver `synced`.
- **Flujos alternativos y de excepción:**
  - 2a. *El caso no está aprobado, o está retirado o archivado.* Rechazo (EC-5). **No se puede
    publicar un modelo no aprobado.**
  - 2b. *La mesa está suspendida o revocada.* Rechazo.
  - 4a. *El broker no está disponible.* La publicación queda en la tabla de salida y se envía
    cuando vuelve (RNF-35).
  - 5a. *La mesa no tiene conexión.* La asignación queda pendiente; el actor la ve como tal. La
    mesa la recibirá al reconectar, porque el mensaje es retenido.
  - 5b. *La mesa informa `failed`* (descarga fallida, hash que no coincide, firma inválida, clave
    desconocida, manifiesto inválido, formato no soportado o almacenamiento lleno). El actor ve
    el motivo; la mesa emite además una alarma. El caso **no** queda disponible en esa mesa.
  - 6a. *Desasignar.* El actor quita el caso de una mesa; la mesa lo elimina de su almacén cuando
    ninguna sesión activa lo usa.
  - Además: EC-1 a EC-5.
- **Postcondiciones:**
  - Éxito: el caso está en `published` y figura como `synced` en cada mesa elegida.
  - Fallo: la sombra deseada no cambia, o la mesa informa el fallo y no dispone del caso.
- **Reglas de seguridad y de datos:** RC-10, RC-21, RC-24. Publicar no autoriza a ensayar: hace
  falta además un boleto (UC-08).
- **Requisitos no funcionales asociados:** RNF-11, RNF-15, RNF-33, RNF-35, RNF-44.
- **Componentes implicados:** `cloud/control-plane/`, `edge/crates/starkpel-agent`,
  `edge/crates/starkpel-scene`, `contracts/`.
- **Prioridad:** MVP v0.1.
- **Estado:** Planificado.

---

### UC-08 · Emitir y revocar boletos de ensayo

- **Actor principal:** administrador del *tenant* (`tenant_admin`) o preparador de casos
  (`case_engineer`). Quién puede emitir lo fija la matriz de permisos del plano de control.
- **Actores secundarios:** plano de control (con su proveedor de claves); puente MQTT; mesa.
- **Disparador:** se ha programado una sesión de ensayo (emisión), o una autorización ya emitida
  debe dejar de valer (revocación).
- **Precondiciones:** el caso está `published` y asignado a la mesa; los usuarios que se van a
  autorizar pertenecen al *tenant*.
- **Flujo principal (emisión):**
  1. El actor indica el caso, la mesa, los usuarios autorizados y la ventana de validez.
  2. El plano de control comprueba que el caso está publicado, que está asignado a esa mesa, que
     los usuarios existen en el *tenant* y que la ventana no supera el máximo configurado.
  3. El plano de control compone el boleto según el contrato `rehearsal-ticket`: un solo
     dispositivo, caso, versión y hash del manifiesto, usuarios autorizados (identificador opaco
     y rol), nota de alcance copiada de la aprobación y ventana de validez. Lo firma con la clave
     de boletos del *tenant* y lo envuelve en un sobre firmado.
  4. El plano de control añade el sobre a la lista de boletos de la sombra deseada de la mesa.
  5. La mesa verifica el boleto y lo informa como `accepted` en su sombra reportada (UC-24).
- **Flujo principal (revocación):**
  6. El actor revoca un boleto, con motivo.
  7. El plano de control lo retira de la lista de boletos de la sombra deseada y añade su
     identificador a la lista de revocados.
  8. Al recibir la sombra, la mesa deja de aceptar ese boleto y lo informa.
- **Flujos alternativos y de excepción:**
  - 2a. *El caso no está publicado o no está asignado a esa mesa.* Rechazo.
  - 2b. *Ventana inválida:* ya vencida, con inicio posterior al fin o más larga que el máximo.
    Rechazo.
  - 2c. *Un usuario no pertenece al tenant.* Rechazo, sin indicar si existe en otro (EC-2).
  - 5a. *La mesa informa `rejected`* (firma inválida, clave desconocida, carga inválida, formato
    no soportado, *tenant* o dispositivo equivocados). El actor ve el motivo y la mesa emite una
    alarma. Ese boleto no autoriza nada.
  - 8a. *La mesa no tiene conexión.* **No conoce la revocación** hasta reconectar: mientras
    tanto, un boleto revocado pero todavía vigente sigue autorizando sesiones. Es un riesgo
    residual declarado; se acota con vigencias cortas (RNF-45).
  - 8b. *Hay una sesión en curso con el boleto revocado.* La sesión no se interrumpe: así lo
    fija el contrato de documentos firmados. No se podrá iniciar otra con ese boleto.
  - Además: EC-1 a EC-6.
- **Postcondiciones:**
  - Éxito (emisión): la mesa tiene un boleto válido para ese caso y esos usuarios.
  - Éxito (revocación): el boleto figura como revocado en el plano de control y, en cuanto la
    mesa se conecta, en la mesa.
  - Fallo: no se emite ningún boleto; la sombra no cambia.
- **Reglas de seguridad y de datos:** RC-10, RC-24. El boleto no contiene nombres: los usuarios
  figuran con identificadores opacos. La clave privada de boletos no sale del proveedor de
  claves.
- **Requisitos no funcionales asociados:** RNF-16, RNF-17, RNF-18, RNF-25, RNF-45.
- **Componentes implicados:** `cloud/control-plane/`, `edge/crates/starkpel-agent`,
  `contracts/`.
- **Prioridad:** MVP v0.1.
- **Estado:** Planificado.

---

### UC-09 · Retirar un caso aprobado o publicado

- **Actor principal:** cirujano (`surgeon`) o administrador del *tenant* (`tenant_admin`).
- **Actores secundarios:** plano de control; puente MQTT; mesas.
- **Disparador:** se descubre un defecto en un modelo ya aprobado, o la aprobación fue un error.
- **Precondiciones:** el caso está en `clinically_approved` o en `published`.
- **Flujo principal:**
  1. El actor pide la retirada e indica el motivo.
  2. El plano de control pasa el caso a `withdrawn` y registra quién, cuándo y por qué.
  3. El plano de control quita el caso de la lista de casos de la sombra deseada de todas las
     mesas y lo añade a la lista de casos retirados.
  4. El plano de control revoca todos los boletos del caso (como en UC-08, pasos 7 y 8).
  5. El plano de control bloquea nuevas asignaciones y nuevos boletos para el caso.
  6. Cada mesa, al recibir la sombra, deja de ofrecer el caso, rechaza iniciar sesiones con él y
     lo elimina de su almacén cuando ninguna sesión activa lo usa.
  7. Las sesiones ya subidas que usaron ese paquete se conservan y siguen identificables por el
     hash del manifiesto.
- **Flujos alternativos y de excepción:**
  - 1a. *Falta el motivo.* Rechazo.
  - 1b. *El caso no está en un estado retirable.* Rechazo (EC-5).
  - 6a. *Una mesa no tiene conexión.* Conserva el caso y sus boletos hasta reconectar o hasta que
    venzan. Es el mismo riesgo residual que en UC-08, 8a.
  - 6b. *Hay una sesión en curso sobre el caso retirado.* La nube no interviene en el lazo de la
    mesa y, según el contrato, una sesión ya iniciada no se interrumpe. La copia local del caso
    queda marcada para borrarse y se elimina al terminar la sesión (UC-24). Avisar al operador
    en ese momento es deseable y está por definir.
  - Después de la retirada: el caso solo puede archivarse o recibir un paquete nuevo, que lo
    devuelve a `modeled` y exige de nuevo control de calidad y aprobación.
  - Además: EC-1 a EC-4.
- **Postcondiciones:**
  - Éxito: el caso está en `withdrawn`; ninguna mesa conectada lo ofrece; sus boletos están
    revocados; no se pueden iniciar sesiones nuevas.
  - Fallo: el estado del caso no cambia.
- **Reglas de seguridad y de datos:** RC-21, RC-24.
- **Requisitos no funcionales asociados:** RNF-18, RNF-33, RNF-35, RNF-45.
- **Componentes implicados:** `cloud/control-plane/`, `edge/crates/starkpel-agent`,
  `contracts/`.
- **Prioridad:** MVP v0.1.
- **Estado:** Planificado.
