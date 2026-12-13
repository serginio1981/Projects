# 03 · Consideraciones clínicas

> **Aviso de autoría.** El contenido clínico de este documento lo redactó un modelo de
> inteligencia artificial a partir de literatura consultada solo en sus metadatos y resúmenes.
> **No lo ha revisado ningún profesional sanitario y debe validarlo un cirujano cardíaco** antes
> de usarse para cualquier decisión de diseño con consecuencias clínicas. Donde el texto dice
> «supuesto» o «por validar», es literal.
>
> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

Este documento reúne lo que el software necesita saber del dominio clínico: el escenario de
referencia, la distancia entre ese escenario y la cirugía real, las reglas de seguridad clínica
(RC-xx) que los casos de uso referencian, las métricas que permiten evaluar las hipótesis H3 y
H5, los supuestos pendientes de validación y las referencias verificadas.

## 1. Convenciones de certeza

| Marca | Significado |
|---|---|
| `[R n]` | Afirmación apoyada en la referencia n de la sección 10, verificada con PubMed (metadatos y resumen; no el texto completo). |
| `[S: SC-nn]` | Supuesto clínico no verificado contra una fuente; figura en la sección 9. |
| `[D]` | Decisión o propuesta de diseño de software; no es una afirmación clínica. |
| `[B 9.n]` | Decisión vinculante del brief maestro del proyecto (sección 9, punto n). |

Este documento no contiene estadísticas clínicas propias ni umbrales clínicos. Las cifras que
aparecen dentro de la sección 10 describen estudios publicados y se reproducen tal como figuran
en sus resúmenes.

## 2. Dónde encaja el ensayo

Se supone `[S: SC-01]` que la planificación de una cirugía cardíaca compleja sigue la secuencia
diagnóstico, imagen, discusión multidisciplinaria, decisión y cirugía, y que el ensayo encaja
después de la decisión de operar y antes del día de la intervención. Se supone también
`[S: SC-02]` que existe una duración de sesión compatible con la agenda clínica; no se conoce
cuál es, y el software se limita a registrar los tiempos para poder estudiarla (hipótesis H4 y
H5).

Actores clínicos y lo que cada uno hace en el sistema:

| Actor | Rol en el sistema | Qué hace |
|---|---|---|
| Cirujano responsable | `surgeon` | Aprueba clínicamente el modelo, dirige el ensayo como operador, declara el plan previo y el plan final, puede retirar un caso. |
| Otros cirujanos del equipo | `surgeon` | Pueden recibir el control por traspaso si figuran en el boleto de ensayo. |
| Especialista en imagen | `imaging_specialist` | Hace el control de calidad del modelo `[B 9.1]`. |
| Preparador de casos | `case_engineer` | Genera el modelo, empaqueta y firma el paquete, actúa de facilitador en la consola. |
| Observadores (anestesia, perfusión, enfermería, residentes) | Sin rol ni cuenta | Miran y discuten. No actúan sobre el modelo y el sistema no registra quiénes son `[B 9.8]`. Lo que cada uno espera obtener de la sesión es un supuesto `[S: SC-16]`. |

## 3. Escenario de referencia: miectomía septal sobre fantoma sintético

El fantoma es geometría generada por código. No es anatomía real ni proviene de un paciente.
Lo que sigue describe qué querría encontrar un cirujano para que el ensayo sea verosímil; la
sección 3.3 dice qué parte de ello contiene el fantoma del MVP.

### 3.1 Qué querría ver un cirujano

| Qué | Para qué | Certeza |
|---|---|---|
| Distribución del grosor del septo, punto de grosor máximo y extensión hacia el ápex | Decidir dónde empieza, hasta dónde llega y qué profundidad tiene la resección | La distribución y el grado de la hipertrofia son variables; la hipertrofia subaórtica es el fenotipo obstructivo más frecuente y puede coexistir con obstrucción medioventricular o hipertrofia apical `[R 12]` |
| Geometría del tracto de salida a lo largo del ciclo | Entender el estrechamiento dinámico | `[R 14]` para el carácter dinámico; la relación entre geometría y gradiente no es directa `[S: SC-08]` |
| Zona de contacto entre la valva anterior mitral y el septo en sístole | Orientar la localización de la resección | `[S: SC-08]` |
| Aparato mitral: valva anterior, músculos papilares, haces musculares anómalos | Anticipar maniobras adicionales | La TC ayuda a identificar anomalías mitrales o de músculos papilares `[R 8]`; en una serie, los haces musculares anómalos fueron frecuentes y se detectaron mejor con modelos 3D de TC o RM que con ecocardiografía 2D `[R 6]` |
| Anillo y velos aórticos | Es la puerta de entrada y una estructura que no debe dañarse | `[S: SC-05]` `[S: SC-12]` |
| Septo membranoso y zona probable del sistema de conducción | Límite que no se debe invadir | El bloqueo cardíaco es una complicación grave descrita `[R 5]`; el tejido de conducción no se ve directamente en la imagen `[S: SC-07]` |
| Cara derecha del septo | Referencia para el grosor residual | La comunicación interventricular iatrogénica es una complicación descrita `[R 5]` `[R 8]` |

### 3.2 Qué querría medir y ensayar

**Medir** `[S: SC-24]` (toda medida con su fase):

1. Grosor septal máximo y su posición respecto del anillo aórtico.
2. Grosor septal en niveles sucesivos desde la base hacia el ápex.
3. Distancia del anillo aórtico al inicio previsto de la resección y a su límite apical.
4. Largo, ancho y profundidad de la resección prevista; volumen.
5. Grosor residual mínimo tras la resección y dónde se localiza.
6. Distancia mínima del borde de la resección a cada estructura de riesgo marcada.

**Ensayar:**

1. Dónde empieza la resección respecto del anillo aórtico `[S: SC-06]`.
2. Hasta dónde se extiende hacia el ápex. Una extensión apical insuficiente se considera causa
   frecuente de obstrucción residual `[S: SC-09]`; la obstrucción residual figura entre las
   complicaciones descritas `[R 8]`.
3. Cuánto se profundiza sin comprometer el grosor residual `[S: SC-10]`.
4. Hasta dónde se puede ir hacia la derecha sin entrar en la zona de conducción `[S: SC-06]`.
5. Si el límite distal previsto es alcanzable por vía transaórtica o conviene otro abordaje.
   Hay descritos un abordaje combinado transaórtico y transapical en un caso complejo `[R 9]` y
   una vía toracoscópica `[R 7]`.
6. La secuencia: incisiones que delimitan y resección del tejido delimitado `[S: SC-14]`.

Antecedentes publicados de ensayo de miectomía sobre modelos físicos: reportes de dos pacientes
con modelos de hidrogel resecables, con volúmenes de resección congruentes entre modelo y
paciente `[R 4]`; modelos impresos con la porción a resecar recortada `[R 3]`; modelos con el
volumen planificado sustituido por silicona en cinco pacientes `[R 5]`; y un método para
fabricar modelos con un material de gel que sus autores consideran, de forma subjetiva, más
parecido al tejido, aunque su fuerza de corte y su firmeza medidas difirieron de las del tejido
porcino de comparación `[R 10]`. En una serie retrospectiva, las
dimensiones de una «miectomía virtual» se correlacionaron con las de la resección real `[R 7]`.
Todos son estudios pequeños o descriptivos, y ninguno evalúa una mesa de campo de luz con gestos
(véase la sección 10.4).

### 3.3 Qué contiene el fantoma del MVP

Decisión vinculante `[B 9.10]`:

- Dos superficies por fase: la **endocárdica izquierda** y la **superficie externa de la pared**.
  En el sector septal la superficie externa **representa la cara derecha del septo**. Es una
  simplificación declarada: el fantoma no modela el ventrículo derecho.
- Una malla tetraédrica de la pared en una única fase declarada (`sim_region.rest_phase_index`),
  que en el fantoma de referencia es telediástole `[B 9.6]` (supuesto por validar con un
  cirujano; `[R 8]` apoya la telediástole para la vista transaórtica, véase 4.1).
- Tres marcas (`landmarks`), todas con `origin: "synthetic"` y `demo_value: true`:

| Marca | Papel (`role`) | Por qué importa | Clase de origen en un caso real | Certeza |
|---|---|---|---|---|
| Anillo aórtico de referencia | `reference` | Corredor de acceso y referencia de inicio de la resección | Visible en imagen | `[S: SC-06]` |
| Zona de riesgo del tejido de conducción | `risk_structure` | Bloqueo cardíaco y trastornos de conducción `[R 5]` `[R 16]` | **Inferida** a partir de referencias anatómicas; no visible | `[S: SC-07]` |
| Región del aparato mitral | `risk_structure` | Vecina del límite de la resección; posibles anomalías `[R 8]` | Visible en imagen | `[S: SC-26]` |

- El **grosor residual** se mide entre el fondo de la resección y la superficie externa.
- Todos los parámetros geométricos del generador (dimensiones, grosores, tamaño y posición del
  engrosamiento, acortamiento, número de fases, duración del ciclo) son **valores ilustrativos
  sin fuente clínica**. La posición y los márgenes de las marcas no tienen significado clínico.

Lo que el fantoma del MVP **no** contiene y un caso real o una plantilla futura podría necesitar
(propuesta del análisis clínico, por validar): velos aórticos, septo membranoso como región
propia, punto más bajo de la cúspide coronariana derecha, valva anterior mitral y músculos
papilares como superficies, zona de contacto mitro-septal derivada del movimiento, arterias
perforantes septales `[S: SC-11]`, trabéculas del lado derecho `[S: SC-13]`.

## 4. La realidad quirúrgica y sus implicancias para el software

### 4.1 Realidad quirúrgica

Todo lo que sigue es `[S: SC-05]` salvo donde se cita:

- Según una revisión, en muchos centros especializados la miectomía transaórtica es el método
  preferido de reducción septal `[R 12]`. Se trabaja a través de la válvula aórtica, con el
  corazón detenido y vacío.
- El campo es estrecho y profundo. El cirujano ve el septo desde arriba y de frente; la parte
  basal se ve directamente y la distal con dificultad.
- La profundidad de la resección se juzga con la vista y el tacto; no hay una medida directa
  del grosor residual durante la maniobra `[S: SC-14]`.
- El resultado hemodinámico se comprueba después, con ecocardiografía intraoperatoria
  `[S: SC-15]` (su uso tras la resección aparece descrito en `[R 4]`).
- Una revisión de planificación con TC afirma que la vista transaórtica del cirujano en
  imágenes de telediástole representa con precisión el campo quirúrgico `[R 8]`.

### 4.2 Implicancias para los dos modos `[D]`

| Aspecto | Modo función (`function`) | Modo ensayo (`rehearsal`) |
|---|---|---|
| Qué representa | Movimiento grabado del ciclo en un único estado hemodinámico | Una fase congelada con tejido deformable simulado |
| Equivalente quirúrgico | Ninguno: en quirófano el cirujano no ve latir el ventrículo abierto. Equivale a lo que muestran la ecocardiografía o la TC en cine | Aproximación a lo que el cirujano tiene delante, con diferencias importantes |
| Para qué sirve | Entender anatomía, mecanismo y relación entre estructuras | Ensayar la geometría de la maniobra y discutir alternativas |
| Fase | Todas | La fase declarada de la malla (`rest_phase_index`); telediástole en el fantoma `[B 9.6]`. El corazón detenido está además vacío y sin carga, y su forma difiere de la telediástole de la imagen `[S: SC-03]` |
| Medidas | Permitidas, con rótulo de fase | Permitidas; el grosor residual se informa en la configuración de reposo |
| Lo que no debe sugerir | Gravedad de la obstrucción ni gradientes | Resultado hemodinámico ni comportamiento real del tejido |

### 4.3 Consecuencias derivadas

1. **No mezclar fases.** Un grosor medido en sístole no es comparable con el grosor residual
   informado en telediástole `[S: SC-04]`. Toda medida lleva su modo y su fase (RC-42).
2. **Vista del cirujano.** La plantilla de procedimiento define vistas (`views`) y una vista por
   defecto (`default_view`); para la miectomía se propone una cámara que mira desde la raíz
   aórtica a lo largo del tracto de salida `[D]`, por validar.
3. **Exploración libre frente a exposición realista.** La mesa permite ver el septo desde
   cualquier ángulo y cortarlo con planos. Eso enseña, pero el cirujano podría ensayar algo que
   no es alcanzable a través de la válvula aórtica `[S: SC-19]`. En el MVP el anillo aórtico de
   referencia está siempre disponible como marca; informar si la zona resecada es visible desde
   el corredor de acceso queda como extensión posterior, por validar.
4. **Sin tacto.** La falta de retorno háptico es una diferencia mayor respecto de la cirugía
   (H3). El software la compensa solo en parte con ayudas visuales y debe medir el error
   resultante (sección 7.1).
5. **Sin verificación funcional.** No existe en la mesa un equivalente del control
   ecocardiográfico. El ensayo termina en geometría (RC-30, RC-47).
6. **Material no validado.** El miocardio hipertrófico se comporta de forma distinta a un
   material isótropo simple `[S: SC-22]` (la desorganización de fibras y la fibrosis están
   citadas en `[R 8]`). El modelo XPBD del MVP es isótropo y sus parámetros no están validados;
   la retracción simulada no predice la retracción real (RC-07).
7. **Perforación permitida y señalada.** Se considera preferible que el simulador permita
   atravesar el septo y lo señale, en lugar de impedirlo, por su valor formativo `[S: SC-25]`;
   así lo fija `[B 9.3]` (RC-53).

## 5. Umbrales

Este documento no propone ningún umbral clínico. Como contexto: un grupo planteó como objetivo
un grosor septal «ideal» de 10 a 11 mm `[R 2]` y otro resaltó en su modelo las zonas con grosor
de pared superior a 15 mm `[R 5]`. Son parámetros de esos estudios, no recomendaciones, y
difieren entre sí. Por eso los umbrales de aviso se definen en la plantilla de procedimiento
(`warning_thresholds`), los fija o confirma el cirujano aprobador para cada caso (RC-45)
`[S: SC-10]`, y los del fantoma llevan la marca `demo_values`.

## 6. Qué debe comprobar la aprobación clínica del modelo

Lista de comprobación propuesta `[D]` para el caso de uso UC-06. Cada punto se responde «sí»,
«no» o «no aplica», con comentario. En el MVP la lista es una guía para el aprobador; el plano
de control registra la decisión, la identidad del aprobador, el hash exacto del paquete y la
nota de alcance (`scope_note`), no las respuestas punto por punto (extensión posterior).

**A. Identidad y procedencia**
1. El caso, la plantilla y el origen (sintético o de biblioteca) son los esperados.
2. Constan el generador o la herramienta de origen y su versión, y el número de fases.
3. Consta quién subió el paquete y quién hizo el control de calidad (identificadores opacos).
4. El hash del paquete revisado es el que se va a aprobar.

**B. Completitud**
5. Están todas las estructuras que exige la plantilla, o su ausencia está justificada.
6. Las fases están completas y ordenadas; la fase de la malla está identificada.
7. La región simulable cubre toda la zona donde se piensa ensayar.

**C. Fidelidad al origen**
8. El contorno del modelo coincide con el origen en los planos revisados. Para un fantoma, este
   punto se sustituye por la conformidad con los parámetros del generador.
9. Las discrepancias detectadas en el control de calidad están anotadas y son aceptables.
10. Las regiones suavizadas, interpoladas o extrapoladas están señaladas y son aceptables.

**D. Estructuras de riesgo**
11. Cada marca está donde el aprobador espera, y la orientación y la lateralidad del modelo son
    las del origen: el modelo no aparece invertido en espejo.
12. La clase de origen (vista, inferida, sintética) y el margen de cada una son razonables.
13. Los umbrales de aviso de la plantilla están fijados o confirmados para este caso.

**E. Movimiento**
14. El movimiento es continuo y plausible; no hay saltos entre fases.

**F. Límites reconocidos**
15. El aprobador reconoce que la mecánica del tejido no está validada.
16. El aprobador reconoce que la zona de conducción es inferida.
17. El aprobador conoce la resolución de la malla y lo que implica para la resección.
18. El aprobador conoce lo que el modelo no incluye (sangre, sutura, instrumental, colisiones).

**G. Decisión**
19. Aprobado (con la nota de alcance y restricciones que corresponda) o rechazado (con motivo).
    Al aprobar un fantoma, la nota de alcance indica que se aprueba un escenario sintético.

Se propone `[S: SC-20]` que apruebe el modelo el cirujano que dirigirá el ensayo y que no sea
quien lo preparó.

## 7. Reglas de seguridad clínica (RC-xx)

Son reglas de comportamiento del software derivadas del análisis clínico y de las decisiones
vinculantes del brief. Los casos de uso las citan por su identificador. La columna «Alcance»
indica si la regla es exigible en el MVP v0.1 o es posterior. Los textos de los rótulos son
provisionales; la interfaz usa español por defecto con claves de internacionalización e inglés
como segundo idioma `[B 9.7]`.

### 7.1 Rótulos permanentes

| Id | Regla | Alcance |
|---|---|---|
| RC-01 | El aviso de prototipo de investigación (no es un dispositivo médico; no usar para decisiones clínicas) es visible en todo momento en la salida de la mesa, en la consola y en todo lo que se exporte, incluidas las capturas y el resumen del plan. | MVP v0.1 |
| RC-02 | El origen del caso es visible en todo momento: «fantoma sintético» o «caso de biblioteca desidentificado», según `synthetic` y `source.kind` del manifiesto. | MVP v0.1 |
| RC-03 | El modo (función o ensayo) y el estado del supervisor (activo, degradado, en pausa, detenido, en falla) son visibles en todo momento y se distinguen sin leer (color o forma además de texto). | MVP v0.1 |
| RC-04 | La fase mostrada es visible en todo momento, con indicación de si coincide con una fase adquirida o es interpolada. | MVP v0.1 |
| RC-05 | Son visibles en todo momento la herramienta activa, si está armada, el estado del embrague y quién es el operador `[B 9.3]`. | MVP v0.1 |
| RC-06 | La escala del modelo es visible en todo momento y hay una acción directa para volver a la vista y la escala iniciales. | MVP v0.1 |
| RC-07 | En modo ensayo, y en todo dato derivado del estado simulado, consta que es una simulación no validada que no predice el comportamiento del tejido ni el resultado. | MVP v0.1 |

### 7.2 Prevención de caso equivocado

| Id | Regla | Alcance |
|---|---|---|
| RC-10 | La mesa solo inicia una sesión con un paquete verificado (hashes y firma) y un boleto de ensayo vigente para ese dispositivo, ese caso, esa versión, ese hash de manifiesto y con el operador entre sus usuarios autorizados. | MVP v0.1 |
| RC-11 | Toda sesión empieza con una confirmación activa de la identidad del caso: la consola muestra título, versión y hash del manifiesto, una persona los confirma (`confirm_case_identity`) y el runtime compara lo confirmado con lo cargado. En ese momento se muestra la nota de alcance de la aprobación (`scope_note`) `[B 9.2]`. La pausa de identidad se inspira en las listas de verificación quirúrgica `[R 34]`; que prevenga el error de caso equivocado en este contexto es un supuesto `[S: SC-17]`. | MVP v0.1 |
| RC-12 | La identidad del caso (título, versión) y la plantilla permanecen visibles durante toda la sesión. | MVP v0.1 |
| RC-13 | Una sesión corresponde a un solo caso. Cambiar de caso exige cerrar la sesión. | MVP v0.1 |
| RC-14 | El resumen del plan y toda exportación llevan identificador del caso, versión, hash del manifiesto e identificador de sesión. | MVP v0.1 |
| RC-15 | Ni la mesa, ni la consola, ni el registro, ni las anotaciones contienen datos que identifiquen a un paciente. Los campos de texto libre lo advierten y están acotados en longitud. | MVP v0.1 |
| RC-16 | Tras una parada o una inactividad prolongada (duración configurable) se repite la confirmación de identidad. Propuesta clínica por validar. | Posterior |
| RC-17 | La selección de caso en la mesa muestra solo los casos con boleto vigente y presenta cada uno con datos suficientes para no confundir casos parecidos. En el MVP el caso de la sesión se fija en la configuración del runtime. | Posterior |

### 7.3 Trazabilidad al origen

| Id | Regla | Alcance |
|---|---|---|
| RC-20 | El paquete declara su procedencia: `source.kind`, generador y versión, y la clase de origen de cada marca (`origin`: `synthetic`, `imaged`, `inferred`, `derived`). | MVP v0.1 |
| RC-21 | El control de calidad y la aprobación clínica se ligan al hash exacto del paquete. Cualquier paquete nuevo los invalida. | MVP v0.1 |
| RC-22 | Cada medida, anotación y maniobra queda en el registro de sesión con el modo, la fase, la herramienta y el instante (`tick`) en que se creó. | MVP v0.1 |
| RC-23 | La grabación de la sesión está siempre activa, es solo-anexar y encadena hashes. Deshacer y reiniciar son eventos; nada se borra del registro. | MVP v0.1 |
| RC-24 | La retirada de un caso se propaga: sale de la sombra deseada de las mesas, se revocan sus boletos y se bloquean nuevas sesiones `[B 9.2]`. Las sesiones ya realizadas sobre ese caso se conservan y quedan identificables por el hash del paquete. | MVP v0.1 |
| RC-25 | Separación de funciones: quien sube el paquete (transición `deidentified → modeled`) nunca hace su control de calidad `[B 9.1]`. Se recomienda además que el cirujano aprobador no sea quien preparó el modelo `[S: SC-20]` (no exigido por software en el MVP). | MVP v0.1 |

### 7.4 Lo que el sistema nunca debe afirmar

**RC-30** (MVP v0.1). El sistema no debe, ni en texto, ni en color, ni en iconos:

1. Predecir el resultado hemodinámico o clínico (gradiente, desaparición del movimiento
   sistólico anterior, insuficiencia mitral, necesidad de marcapasos).
2. Calificar una resección como segura, suficiente, adecuada u óptima. No hay indicadores de
   tipo semáforo sobre la adecuación clínica.
3. Recomendar la extensión o la profundidad de una resección ni ordenar alternativas.
4. Presentar como conocida la posición del sistema de conducción.
5. Presentar la deformación simulada como predicción del comportamiento del tejido real, ni
   mostrar fuerzas o tensiones como valores fisiológicos.
6. Presentarse como validado, aprobado para uso clínico o diagnóstico.
7. Dar a entender que la ausencia de avisos significa ausencia de riesgo: solo se vigilan las
   estructuras marcadas.
8. Mostrar valores fisiológicos que no estén en los datos (frecuencia cardíaca, presiones).
9. Presentar un fantoma como si fuera un paciente.

Formulación permitida: descripciones geométricas sobre el modelo, con unidad, modo y fase.

### 7.5 Manejo de la incertidumbre del modelo

| Fuente de incertidumbre | Cómo la trata el software |
|---|---|
| Segmentación (depende del operador `[R 17]`); no implementada en el MVP | Control de calidad por una segunda persona (RC-25) |
| Resolución de la malla tetraédrica | El corte elimina tetraedros enteros; el volumen eliminado tiene la resolución de la malla (RC-46) |
| Interpolación entre fases | La fase de cada medida queda registrada (RC-44) |
| Estructuras inferidas, no vistas | Clase de origen y margen por marca (RC-41) |
| Material de la simulación no validado | Rótulo de simulación (RC-07); grosor residual y distancias calculados en la configuración de reposo (RC-43) |
| Percepción de profundidad en la pantalla (H1) y error de puntería (H3) | Métricas de puntería registradas en la sesión (RC-48) |
| Estado hemodinámico único del movimiento grabado | Sin inferencias sobre la obstrucción (RC-30) |

| Id | Regla | Alcance |
|---|---|---|
| RC-40 | El paquete declara sus límites de forma estructurada (material no validado, `clinically_validated: false` en la plantilla, `limitations` de la constancia de desidentificación) y la interfaz los hace accesibles al iniciar la sesión. | MVP v0.1 |
| RC-41 | Toda marca lleva clase de origen (`origin`), tipo (`advisory` o `hard_limit`) y margen de incertidumbre (`uncertainty_margin_m`); en el fantoma, además, `demo_value: true`. | MVP v0.1 |
| RC-42 | Toda medida muestra unidad, modo y fase. No se muestran más cifras decimales que las que la resolución justifica. Una medida cuyo tejido de referencia cambió después de tomarla queda marcada como desactualizada (`stale`). | MVP v0.1 |
| RC-43 | El grosor residual y las distancias a estructuras de riesgo se calculan sobre la configuración de reposo de la malla, no sobre el estado deformado. | MVP v0.1 |
| RC-44 | Una medida tomada en modo función conserva la posición de fase en que se tomó; la interfaz indica si esa posición coincide con una fase adquirida o es interpolada. | MVP v0.1 |
| RC-45 | Los umbrales de aviso provienen de la plantilla y los fija o confirma el cirujano aprobador. El software no trae valores clínicos por defecto; los del fantoma llevan la marca de valor de demostración. | MVP v0.1 |
| RC-46 | En toda resección o incisión se informa el volumen eliminado por la malla y se declara que tiene la resolución de la malla. Informar por separado el volumen marcado por el usuario es una extensión posterior. | MVP v0.1 |
| RC-47 | No se anima el ciclo cardíaco con la resección aplicada ni se recalcula el movimiento tras una maniobra. El modo función muestra siempre el movimiento grabado original. | MVP v0.1 |
| RC-48 | Las muestras de error de puntería se guardan en el registro de sesión como registros `metric`, de modo que quien analice las medidas de esa sesión pueda considerarlas. | MVP v0.1 |

Antecedente de cautela: en un estudio de ensayo específico de paciente para procedimientos
carotídeos, los autores señalaron que ciertas propiedades biomecánicas se reproducían peor que
la anatomía `[R 32]`.

### 7.6 Seguridad de la interacción

| Id | Regla | Alcance |
|---|---|---|
| RC-50 | Los gestos solo actúan sobre el modelo mientras el embrague está pisado. Con el embrague suelto la escena no cambia por gestos. | MVP v0.1 |
| RC-51 | Las herramientas destructivas (`Resect`, `Incise`) requieren armado explícito: al seleccionarlas quedan desarmadas y solo eliminan tejido tras una pulsación larga del pedal auxiliar o la orden `arm_tool` `[B 9.3]`. Un único gesto nunca elimina tejido con la herramienta desarmada. | MVP v0.1 |
| RC-52 | Una herramienta armada se desarma sola al cambiar de herramienta o de modo, con la parada, con la pérdida del periférico, con la pérdida de seguimiento, tras un tiempo configurable con el embrague suelto, al cambiar de operador, al reiniciar y al cerrar la sesión; y a petición con `disarm_tool`. Cada cambio de armado queda registrado con su causa. | MVP v0.1 |
| RC-53 | La perforación (grosor residual nulo) y la violación de una marca de tipo `hard_limit` **no se bloquean**, pero generan un evento de riesgo de severidad alta, se resalta la zona, queda en el registro y no se puede seguir eliminando tejido hasta un reconocimiento explícito (`acknowledge_risk`) `[B 9.3]`. | MVP v0.1 |
| RC-54 | La pérdida de seguimiento suelta los agarres activos y pausa la interacción. Al recuperarse, ninguna acción se reanuda sola: el operador debe volver a actuar deliberadamente. | MVP v0.1 |
| RC-55 | El botón de parada funciona en todos los estados y congela la simulación y la reproducción. Su contacto es normalmente cerrado: línea abierta significa parada. Un periférico que deja de responder se trata como embrague suelto y parada activa. | MVP v0.1 |
| RC-56 | Hay un único operador a la vez, elegido entre los usuarios autorizados del boleto. El traspaso es explícito (`set_operator`), cancela las acciones en curso, desarma la herramienta y queda registrado `[B 9.4]`. Las manos de los observadores nunca actúan sobre el modelo. | MVP v0.1 |
| RC-57 | Todo cambio de herramienta es deliberado (pulsación corta del pedal auxiliar u orden desde la consola), queda registrado y se anuncia de forma visible para todos. | MVP v0.1 |
| RC-58 | Los avisos de proximidad son geométricos, pocos y específicos, para evitar la fatiga de alarmas. La ausencia de avisos no significa ausencia de riesgo (RC-30, punto 7). | MVP v0.1 |
| RC-59 | Si la latencia medida excede el presupuesto de forma sostenida, el sistema degrada la calidad y lo avisa; si la simulación se vuelve inestable, entra en falla y congela. En ningún caso continúa en silencio. | MVP v0.1 |

Contexto: una revisión sistemática sobre dispositivos comerciales de detección de gestos en
cirugía concluyó que el campo estaba en fase exploratoria, con predominio de pruebas de
concepto `[R 33]`. La hipótesis H3 sigue abierta. Se supone además `[S: SC-18]` que la
interacción prolongada con los brazos en el aire produce fatiga que afecta a la precisión; por
eso se registran el tiempo de sesión y el uso del embrague (un recordatorio de descanso
configurable queda como extensión posterior).

**Límite declarado sobre la parada.** El botón de parada del nodo periférico es una **pausa de
interacción con falla segura**, no una parada de emergencia certificada. Con un solo contacto no
se distingue el botón pulsado del cable cortado (ambos detienen) y un cortocircuito de la línea
no es detectable.

## 8. Métricas que el software registra para evaluar H3 y H5

Principios:

- El software **registra**; no juzga. Este documento no fija umbrales de aceptación.
- Las unidades de las entradas son metros y nanosegundos; las medidas y los volúmenes se
  presentan en milímetros y milímetros cúbicos según el contrato.
- Todo queda en el registro de sesión (`contracts/jsonschema/session-log-record.schema.json`),
  ligado a la sesión, al operador (identificador opaco), al caso y al hash de su manifiesto.

### 8.1 H3 — Precisión con gestos en el aire, sin retorno háptico

Lo que el MVP v0.1 registra:

| Métrica | De dónde sale | Registro |
|---|---|---|
| Error de puntería | Muestras numéricas; el nombre de referencia del contrato es `pointing.error_norm`, con atributos libres (mano, ayudas en uso, identificador de diana si la hay) | `metric` |
| Geometría de cada maniobra | Volumen eliminado, grosor residual medido, distancias mínimas a marcas | `measurement`; el volumen eliminado se reconstruye además al reproducir la sesión |
| Eventos de riesgo | Perforación y violación de un límite duro, con su reconocimiento. Los demás avisos (margen de una marca, grosor residual por debajo del umbral) se reconstruyen al reproducir la sesión | `risk_event`, `risk_ack` |
| Activaciones no deseadas (indicador indirecto) | Órdenes `undo` y `reset` y su cercanía temporal a la acción deshecha | `command` |
| Uso del embrague | Pisadas y tiempo activo | `input_peripheral` |
| Seguimiento | Pérdidas, duración y agarres soltados | `supervisor`, `gesture_event` |
| Armado | Armados, desarmados y su causa | `tool_arming` |
| Latencia durante la sesión | Percentiles por etapa | Telemetría `telemetry/latency` y sondas del runtime |

La definición exacta de la muestra de puntería (qué posición se toma como objetivo) la fija la
documentación del runtime; este documento solo exige que el registro exista y sea interpretable.

Extensiones posteriores, propuestas por el análisis clínico y **no** incluidas en el contrato
v1:

- **Tarea guiada de puntería** con dianas de posición conocida definidas en la plantilla, con un
  registro por diana que separe la posición del dedo sin ayudas de la posición ajustada (para
  distinguir el error humano del efecto de las ayudas), componentes lateral y en profundidad,
  tiempo de adquisición y desplazamiento causado por el propio gesto de confirmar.
- **Tareas con verdad conocida** sobre el fantoma: ángulo y desplazamiento entre un plano
  colocado y un plano objetivo; solapamiento entre el volumen resecado y un volumen objetivo.
- **Percepción del usuario**: cuestionario de carga de trabajo y de confianza en la precisión,
  fuera del software; el instrumento está por elegir con quien evalúe.

### 8.2 H5 — El ensayo cambia o mejora el plan

Decisión vinculante `[B 9.9]`: la consola ofrece un formulario mínimo y omitible al inicio (plan
previo) y al cierre (plan final). Se guardan como registros `metric` con nombres `plan_baseline`
y `plan_final`. Campos del formulario (`plan` en el contrato): `skipped`, `approach` (abordaje,
de la lista `plan_approaches` de la plantilla), `depth_mm`, `length_mm`, `width_mm` (profundidad,
longitud y anchura previstas de la resección) y, solo en el plan final, `changed` (si el plan
cambió).

| Métrica | De dónde sale |
|---|---|
| Plan previo y plan final | Registros `metric` `plan_baseline` y `plan_final` |
| Si el plan cambió y en qué campos | Declaración `changed` y diferencia entre ambos formularios |
| Hallazgos | Anotaciones de tipo `finding` |
| Alternativas ensayadas | Uso de las instantáneas A y B, deshacer y reiniciar |
| Tiempos | Duración de la sesión; tiempo en cada modo; tiempo hasta la primera maniobra |
| Traspasos de control | Registros `operator_change` |

«Cambio» no equivale a «mejora»: el software registra el cambio declarado, no su valor.

Extensiones posteriores (no incluidas en el contrato v1): un plan más rico (criterio de
profundidad, maniobras adicionales, dificultades previstas, confianza), el motivo declarado de
cada cambio, cuestionarios por rol y, con pacientes reales y un protocolo aprobado, la
comparación del plan ensayado con lo ejecutado. La literatura ofrece ejemplos de esa
comparación: volumen o dimensiones de la resección planificada frente a la pieza resecada
`[R 4]` `[R 7]`, y una serie en la que el volumen planificado como «ideal» fue mayor que el
realmente resecado `[R 6]`. La modificación del plan se usa como desenlace en estudios y
metaanálisis de modelos 3D `[R 20]` `[R 21]` y en un ensayo de procedimientos endovasculares
`[R 31]`.

### 8.3 Lo que un fantoma permite evaluar y lo que no

- **Sí:** error de puntería y de maniobra (H3); variabilidad entre cirujanos ante un mismo
  escenario; frecuencia y tipo de cambios de plan en un escenario simulado; utilidad percibida.
- **No:** valor clínico (H5 en sentido estricto). Requiere casos reales, comparación con la
  planificación habitual y desenlaces; queda fuera del MVP.

## 9. Supuestos clínicos por validar con un cirujano

Ninguno de estos puntos se verificó contra una fuente, salvo en la parte que se indica. Los
identificadores SC-nn son los del análisis clínico original y se conservan para la trazabilidad.

| Id | Supuesto | Dónde se usa |
|---|---|---|
| SC-01 | La secuencia general de planificación (diagnóstico, imagen, discusión multidisciplinaria, decisión, cirugía) y que el ensayo encaja después de la decisión de operar y antes del día de la cirugía. | Sección 2 |
| SC-02 | Existe una duración de sesión compatible con la agenda clínica; no se conoce cuál es. | Sección 2 |
| SC-03 | El corazón detenido está relajado, vacío y sin carga; la fase de imagen más parecida es la telediástole, pero su forma no es idéntica. (La equivalencia de la vista transaórtica con la telediástole sí está citada en `[R 8]`.) | 4.2; UC-13 |
| SC-04 | El grosor de la pared depende de la fase (engrosamiento sistólico), por lo que no se comparan medidas de fases distintas. | 4.3; UC-12 |
| SC-05 | La exposición transaórtica es estrecha y profunda; solo la parte basal del septo se ve directamente y el alcance distal es limitado. | 3.1; 4.1 |
| SC-06 | Las referencias habituales de la resección: inicio por debajo del anillo aórtico en relación con la cúspide coronariana derecha, límite derecho condicionado por el septo membranoso y la zona de conducción, límite izquierdo próximo a la valva anterior mitral, extensión apical hacia la base de los músculos papilares. | 3.2; 3.3; UC-15 |
| SC-07 | El tejido de conducción no se ve directamente en TC, RM ni ecocardiografía; su posición se infiere de referencias anatómicas. | 3.1; 3.3 |
| SC-08 | El mecanismo habitual de la obstrucción incluye el movimiento sistólico anterior de la válvula mitral con contacto septal; la zona de contacto orienta la resección; la geometría sola no determina el gradiente. (El carácter dinámico y provocable está citado en `[R 14]`.) | 3.1 |
| SC-09 | Una extensión apical insuficiente de la resección es causa frecuente de obstrucción residual. | 3.2 |
| SC-10 | El grosor residual es la principal referencia del cirujano para evitar la perforación del septo, y el valor que se considera aceptable varía entre cirujanos y centros. | 3.2; sección 5 |
| SC-11 | Las arterias perforantes septales se seccionan durante la resección, por lo general sin consecuencias; marcarlas es opcional. | 3.3 |
| SC-12 | Los velos aórticos pueden lesionarse por la retracción o el instrumental. | 3.1 |
| SC-13 | Las trabéculas del lado derecho del septo pueden hacer sobrestimar el grosor si no se define bien la superficie derecha. | 3.3 |
| SC-14 | La resección se hace en pasadas sucesivas, a menudo tras incisiones que la delimitan, y la profundidad se juzga con vista y tacto. | 3.2; 4.1; UC-15 |
| SC-15 | El resultado se comprueba con ecocardiografía intraoperatoria al salir de la circulación extracorpórea. | 4.1 |
| SC-16 | Lo que cada miembro del equipo observador querría obtener de la sesión. | Sección 2 |
| SC-17 | El error de caso equivocado es plausible en una biblioteca con varios casos, y una pausa de identidad ayuda a prevenirlo. | RC-11; UC-10 |
| SC-18 | La interacción prolongada con los brazos en el aire produce fatiga que afecta a la precisión. | 7.6 |
| SC-19 | Ensayar con vistas sin restricción o con un tejido poco realista puede generar una confianza infundada. | 4.3 |
| SC-20 | Conviene que apruebe el modelo el cirujano que dirigirá el ensayo, y que no sea quien lo preparó. | Sección 6; RC-25; UC-06 |
| SC-21 | La antigüedad del estudio de origen importa; el plazo de aviso lo define cada centro. | UC-06 (casos de biblioteca; posterior) |
| SC-22 | El miocardio hipertrófico se comporta mecánicamente de forma distinta a un material isótropo simple, lo que limita el realismo de la retracción. (La desorganización de fibras y la fibrosis están citadas en `[R 8]`.) | 4.3; UC-14 |
| SC-23 | Otras plantillas (por ejemplo, cardiopatías congénitas) necesitarían herramientas que el MVP no tiene. | UC-01 |
| SC-24 | El conjunto de medidas útil para planificar una miectomía es el de la sección 3.2. | 3.2; UC-12 |
| SC-25 | Es preferible que el simulador permita una perforación del septo y la señale, en lugar de impedirla, por su valor formativo. | 4.3; RC-53; UC-15 |
| SC-26 | La valva anterior mitral y los músculos papilares deben estar representados y marcados para que el ensayo sea verosímil. | 3.3 |

## 10. Referencias verificadas

Las referencias de esta sección las verificó el análisis clínico con la herramienta PubMed el
9 de diciembre de 2026. Se consultaron los metadatos y el resumen; **no** el texto completo.
Título, revista y año figuran tal como los devolvió la herramienta. Se omiten autores y
afiliaciones por las reglas del repositorio. Las descripciones son deliberadamente prudentes.
Las tablas proceden del análisis clínico; no se añadió ninguna referencia. La numeración R n es
la original (R 35 figura en la segunda tabla).

La revisión final de estos documentos repitió la verificación ese mismo día, de forma
independiente y con la misma herramienta: los 35 identificadores existen en PubMed y su título,
revista, año y DOI coinciden con los de las tablas. El uso de cada cita en el texto se contrastó
con el resumen; se ajustaron dos descripciones (R 1 y R 10) para no decir más de lo que dice el
resumen. Sigue sin haberse leído el texto completo de ninguna.

### 10.1 Miectomía septal y miocardiopatía hipertrófica

| N.º | PMID | Título | Revista, año | Tipo de estudio y hallazgo |
|---|---|---|---|---|
| R 1 | 39226213 | Impact of three-dimensional imaging and printing on septal myectomy results-single centre's experience. | Interdisciplinary cardiovascular and thoracic surgery, 2024 | Comparación no aleatorizada de un solo centro (268 pacientes consecutivos; miectomía convencional frente a miectomía con modelado 3D) con emparejamiento por puntaje de propensión (77 frente a 77). El grupo con modelos 3D tuvo mayor masa resecada, ningún caso de comunicación interventricular iatrogénica y menos complicaciones mayores. Observacional. [DOI](https://doi.org/10.1093/icvts/ivae151) |
| R 2 | 31410094 | Early results of optimal septal myectomy using 3-dimensional printed models. | Kardiochirurgia i torakochirurgia polska = Polish journal of cardio-thoracic surgery, 2019 | Serie de 30 pacientes sin grupo de control. Miectomía virtual y modelos impresos para guiar la resección. [DOI](https://doi.org/10.5114/kitp.2019.86359) |
| R 3 | 29281016 | Virtual and real septal myectomy using 3-dimensional printed models. | Interactive cardiovascular and thoracic surgery, 2018 | Reporte de 2 casos. [DOI](https://doi.org/10.1093/icvts/ivx410) |
| R 4 | 27650000 | Scan, plan, print, practice, perform: Development and use of a patient-specific 3-dimensional printed model in adult cardiac surgery. | The Journal of thoracic and cardiovascular surgery, 2017 | Reporte de 2 pacientes. Modelos de hidrogel sobre los que se ensayó la miectomía; volúmenes de resección congruentes entre modelo y paciente. [DOI](https://doi.org/10.1016/j.jtcvs.2016.08.007) |
| R 5 | 39219341 | Three-Dimensional Heart Modeling of Hypertrophic Obstructive Cardiomyopathy for In Situ Patient-Specific Simulation to Optimize Septal Myectomy. | Innovations (Philadelphia, Pa.), 2024 | Descripción de 5 pacientes. Evaluación descriptiva; los autores piden estudios mayores. [DOI](https://doi.org/10.1177/15569845241273538) |
| R 6 | 34999797 | Analysis of 3-dimensional interventricular septum and abnormal muscle bundles models for septal myectomy. | Interactive cardiovascular and thoracic surgery, 2022 | Serie de 103 pacientes. Compara ecocardiografía 2D con modelos 3D de TC o RM para grosor septal y haces musculares anómalos. [DOI](https://doi.org/10.1093/icvts/ivab213) |
| R 7 | 41050746 | Use of the novel virtual myectomy in guiding thoracoscopic myectomy for patients with hypertrophic obstructive cardiomyopathy. | International journal of cardiology. Heart & vasculature, 2025 | Análisis retrospectivo de 37 pacientes. Correlación entre dimensiones de la resección virtual y la real. [DOI](https://doi.org/10.1016/j.ijcha.2025.101795) |
| R 8 | 38060425 | Tailored Planning of Surgical Myectomy in Obstructive Hypertrophic Cardiomyopathy. | Radiographics : a review publication of the Radiological Society of North America, Inc, 2024 | Revisión. TC multifase para planificar; vista transaórtica en telediástole; complicaciones a evitar. [DOI](https://doi.org/10.1148/rg.230050) |
| R 9 | 41817303 | Diagnosis and Treatment Guided by 3D Imaging and Modeling: A W-shaped Interventricular Septal Phenotype in Hypertrophic Obstructive Cardiomyopathy. | Radiology. Cardiothoracic imaging, 2026 | Reporte de un caso. Modelado 3D y miectomía virtual; abordaje combinado. [DOI](https://doi.org/10.1148/ryct.250471) |
| R 10 | 42000983 | A novel method for the creation of a patient-specific realistic model of hypertrophic cardiomyopathy for surgical myectomy simulation. | 3D printing in medicine, 2026 | Informe metodológico de fabricación de un modelo para ensayo. La mejora de textura es una valoración subjetiva; la fuerza de corte y la firmeza medidas difirieron de las del tejido porcino. [DOI](https://doi.org/10.1186/s41205-026-00321-1) |
| R 11 | 43078730 | Radiology-led 3D printing in adult cardiothoracic care: a narrative review and implementation roadmap. | Current problems in diagnostic radiology, 2026 | Revisión narrativa. Para la miectomía septal, evidencia mayormente retrospectiva y de un solo centro. [DOI](https://doi.org/10.1067/j.cpradiol.2026.11.013) |
| R 12 | 37914148 | Contemporary Surgical Management of Hypertrophic Cardiomyopathy. | The Annals of thoracic surgery, 2024 | Revisión. Fenotipos de obstrucción y manejo quirúrgico. [DOI](https://doi.org/10.1016/j.athoracsur.2023.10.026) |
| R 13 | 28944183 | Transaortic septal myectomy: techniques and pitfalls. | Annals of cardiothoracic surgery, 2017 | Revisión de técnica. Se cita como lectura para validar los supuestos SC-05, SC-06 y SC-14; su resumen no los detalla. [DOI](https://doi.org/10.21037/acs.2017.07.08) |
| R 14 | 38428652 | Obstruction in Hypertrophic Cardiomyopathy: Many Faces. | Journal of the American Society of Echocardiography : official publication of the American Society of Echocardiography, 2024 | Revisión. Obstrucción dinámica, en reposo o con provocación; papel de la ecocardiografía Doppler. [DOI](https://doi.org/10.1016/j.echo.2024.02.010) |
| R 15 | 38718139 | 2024 AHA/ACC/AMSSM/HRS/PACES/SCMR Guideline for the Management of Hypertrophic Cardiomyopathy: A Report of the American Heart Association/American College of Cardiology Joint Committee on Clinical Practice Guidelines. | Circulation, 2024 | Guía de práctica clínica. Se cita solo como existencia de la guía; este documento no reproduce sus recomendaciones. [DOI](https://doi.org/10.1161/CIR.0000000000001250) |
| R 16 | 38185664 | In-hospital outcomes of septal myectomy vs. alcohol septal ablation for hypertrophic cardiomyopathy with outflow tract obstruction: An update and insights from the national inpatient sample from 2011 to 2019. | Journal of investigative medicine : the official publication of the American Federation for Clinical Research, 2024 | Análisis de una base administrativa. Se cita solo porque documenta trastornos de conducción y comunicación interventricular como complicaciones registradas. [DOI](https://doi.org/10.1177/10815589241226959) |

### 10.2 Modelos 3D y realidad extendida en cardiopatías congénitas y estructurales

| N.º | PMID | Título | Revista, año | Tipo de estudio y hallazgo |
|---|---|---|---|---|
| R 17 | 30805324 | 3D-Printed Models for Surgical Planning in Complex Congenital Heart Diseases: A Systematic Review. | Frontiers in pediatrics, 2019 | Revisión sistemática. Buena correlación anatómica, limitada por la subjetividad del operador al modelar; falta evidencia de impacto en resultados. [DOI](https://doi.org/10.3389/fped.2019.00023) |
| R 18 | 31540421 | Dimensional Accuracy and Clinical Value of 3D Printed Models in Congenital Heart Disease: A Systematic Review and Meta-Analysis. | Journal of clinical medicine, 2019 | Revisión sistemática y metaanálisis (24 artículos; 7 en el metaanálisis). Exactitud dimensional alta; valor clínico aún debatible. [DOI](https://doi.org/10.3390/jcm8091483) |
| R 19 | 29453808 | Three-dimensional printing in congenital heart disease: A systematic review. | Journal of medical radiation sciences, 2018 | Revisión sistemática de 28 estudios, la mayoría reportes de casos. Señala costo y tiempo adicionales como limitaciones. [DOI](https://doi.org/10.1002/jmrs.268) |
| R 20 | 39968976 | Impact of 3D Printing on Cardiac Surgery in Congenital Heart Diseases: A Systematic Review and Meta-Analysis. | Arquivos brasileiros de cardiologia, 2024 | Revisión sistemática y metaanálisis (21 estudios). Proporción combinada de cambio de decisión quirúrgica del 51,8 % (IC 95 %: 26,6–77,0 %) con heterogeneidad alta; reducción del tiempo operatorio sin significación estadística. [DOI](https://doi.org/10.36660/abc.20240430) |
| R 21 | 42185024 | Impact of three-dimensional heart models on surgical planning and outcomes in congenital heart disease: a systematic review and meta-analysis. | Open heart, 2026 | Revisión sistemática y metaanálisis (32 estudios comparativos). Modificación del plan más frecuente con modelos 3D (RR 1,42; IC 95 %: 1,21–1,67). El resumen indica confianza limitada en la evidencia por el predominio de estudios observacionales y la heterogeneidad. [DOI](https://doi.org/10.1136/openhrt-2026-004011) |
| R 22 | 42793625 | Computer-Based Simulation Technologies in Pediatric Cardiovascular Diseases: A Systematic Review of Applications and Outcomes. | Healthcare (Basel, Switzerland), 2026 | Revisión sistemática (36 estudios, sin metaanálisis por heterogeneidad). Evidencia de estudios pequeños de un solo centro; herramientas complementarias, no sustitutas. [DOI](https://doi.org/10.3390/healthcare14183086) |
| R 23 | 37103667 | Extended reality for procedural planning and guidance in structural heart disease - a review of the state-of-the-art. | The international journal of cardiovascular imaging, 2023 | Revisión sistemática. Al menos 33 sistemas descritos; validación limitada y beneficio clínico difícil de medir. [DOI](https://doi.org/10.1007/s10554-023-02823-z) |
| R 24 | 42092499 | Virtual reality in planning complex heart surgery. | The Journal of thoracic and cardiovascular surgery, 2026 | Serie prospectiva de 20 casos. Planificación de túneles intraventriculares en realidad virtual y plantillas físicas derivadas. [DOI](https://doi.org/10.1016/j.jtcvs.2026.03.616) |
| R 25 | 37932525 | "From Vision to Reality: Virtual Reality's Impact on Baffle Planning in Congenital Heart Disease". | Pediatric cardiology, 2024 | Estudio de viabilidad. [DOI](https://doi.org/10.1007/s00246-023-03323-6) |
| R 26 | 29399969 | Role of virtual reality in congenital heart disease. | Congenital heart disease, 2018 | Descripción de 2 casos. Señala el potencial para la discusión colaborativa en grupo. [DOI](https://doi.org/10.1111/chd.12587) |
| R 27 | 33760302 | Fast-track virtual reality for cardiac imaging in congenital heart disease. | Journal of cardiac surgery, 2021 | Comparación en 3 pacientes. Tiempos de posprocesamiento mucho menores sin segmentación. [DOI](https://doi.org/10.1111/jocs.15508) |
| R 28 | 33634174 | Cinematic Rendering in Mixed-Reality Holograms: A New 3D Preoperative Planning Tool in Pediatric Heart Surgery. | Frontiers in cardiovascular medicine, 2021 | Estudio de 26 pacientes con valoración por cuestionario de los cirujanos. [DOI](https://doi.org/10.3389/fcvm.2021.633611) |
| R 29 | 34827702 | Three-Dimensional Virtual and Printed Prototypes in Complex Congenital and Pediatric Cardiac Surgery-A Multidisciplinary Team-Learning Experience. | Biomolecules, 2021 | Serie de 15 casos de un solo centro. Ensayo en equipo sobre modelos; según el resumen, los modelos contribuyeron a un plan operatorio mejorado o alternativo en 13 de 15. [DOI](https://doi.org/10.3390/biom11111703) |
| R 35 | 38964558 | Holographic mixed reality for planning transcatheter aortic valve replacement. | International journal of cardiology, 2024 | Estudio observacional retrospectivo de 100 pacientes en dos centros. Mayor concordancia entre programas en medidas lineales que en áreas y perímetros. [DOI](https://doi.org/10.1016/j.ijcard.2024.132330) |

### 10.3 Ensayo específico de paciente, gestos y seguridad

| N.º | PMID | Título | Revista, año | Tipo de estudio y hallazgo |
|---|---|---|---|---|
| R 30 | 27429036 | Patient-specific Rehearsal Before EVAR: Influence on Technical and Nontechnical Operative Performance. A Randomized Controlled Trial. | Annals of surgery, 2016 | Ensayo aleatorizado multicéntrico (100 pacientes) en reparación endovascular de aneurisma. Menos errores con ensayo previo. No es cirugía cardíaca abierta. [DOI](https://doi.org/10.1097/SLA.0000000000001871) |
| R 31 | 28117241 | A Multicentre Trial of Patient specific Rehearsal Prior to EVAR: Impact on Procedural Planning and Team Performance. | European journal of vascular and endovascular surgery : the official journal of the European Society for Vascular Surgery, 2017 | Ensayo multicéntrico aleatorizado. Al menos un parámetro del plan cambió en 44 de 50 casos tras el ensayo. [DOI](https://doi.org/10.1016/j.ejvs.2016.12.018) |
| R 32 | 22864891 | Role of patient-specific virtual reality rehearsal in carotid artery stenting. | The British journal of surgery, 2012 | Estudio de evaluación (15 pacientes analizados). Buena réplica de acceso e imagen; propiedades biomecánicas peor reproducidas. [DOI](https://doi.org/10.1002/bjs.8858) |
| R 33 | 31066679 | Use of Commercial Off-The-Shelf Devices for the Detection of Manual Gestures in Surgery: Systematic Literature Review. | Journal of medical Internet research, 2019 | Revisión sistemática (86 estudios). Campo en fase exploratoria; predominio de pruebas de concepto. [DOI](https://doi.org/10.2196/11925) |
| R 34 | 19144931 | A surgical safety checklist to reduce morbidity and mortality in a global population. | The New England journal of medicine, 2009 | Estudio prospectivo antes y después en 8 hospitales, cirugía no cardíaca. Menos muertes y complicaciones tras implantar la lista. Se cita solo como inspiración de la pausa de identidad del caso. [DOI](https://doi.org/10.1056/NEJMsa0810119) |

### 10.4 Lo que se buscó y no se encontró

Las búsquedas fueron dirigidas, no exhaustivas ni sistemáticas.

- No se localizó en PubMed ningún estudio sobre pantallas de campo de luz usadas para
  planificación quirúrgica cardíaca en equipo; los resultados revisados de esa búsqueda eran de
  óptica o ajenos al tema y no se citan.
- En las búsquedas realizadas no apareció ningún ensayo aleatorizado de ensayo preoperatorio
  específico de paciente en miectomía septal. Eso no demuestra que no exista.
- No se buscó literatura que respalde cada uno de los supuestos SC-01 a SC-26; por eso figuran
  como supuestos.
