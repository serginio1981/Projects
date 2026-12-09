# 00 · Contexto y alcance

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

Este documento dice qué es STARKPEL, para quién se construye, qué entra y qué no entra en la
versión v0.1, bajo qué supuestos se trabaja y cómo el software permite medir las hipótesis de
riesgo del proyecto. Es la puerta de entrada al resto de `docs/`.

Convenciones de todo el conjunto documental:

- Lo que no es seguro se rotula como **supuesto**, **por validar** o **no verificado**.
- Toda cifra es un **objetivo de diseño provisional** (y se rotula así) o una **medida en este
  entorno** (con entorno y comando). Estos documentos de diseño no contienen medidas.
- Los formatos y protocolos viven en `contracts/`, que es la fuente de verdad. Estos documentos
  los referencian y no los repiten; si hay discrepancia, gana `contracts/`.
- Documentación en español; identificadores, nombres de campos y valores de los contratos en
  inglés.

## 1. Qué es

STARKPEL es una plataforma para **ensayar cirugías complejas antes de operar**. La forman:

1. Una **mesa holográfica**: una pantalla de campo de luz (*light-field*), sin gafas, que
   muestra la anatomía del caso como un volumen 3D sobre la mesa, visible para todo el equipo.
2. **Control por gestos en el aire**: seguimiento de manos, sin tocar pantallas ni usar mandos,
   con un pedal de embrague y un botón de parada.
3. **4D**, es decir, 3D más tiempo, en dos sentidos:
   - el *movimiento grabado* del órgano (por ejemplo, el ciclo cardíaco de una imagen
     multifase), y
   - la *respuesta simulada del tejido* cuando el cirujano ensaya una maniobra (retraer, incidir,
     resecar).
4. Una **nube** que prepara y distribuye los casos, administra la flota de mesas y guarda las
   sesiones de ensayo.

El uso previsto es la **planificación preoperatoria** en una sala de reuniones o de
planificación. No es para uso intraoperatorio ni diagnóstico.

## 2. Para quién

| Quién | Qué necesita del sistema |
|---|---|
| Cirujano responsable y su equipo quirúrgico | Entender la anatomía del caso en 3D y en movimiento, ensayar la maniobra, comparar alternativas y dejar constancia del plan. |
| Especialista en imagen y preparador de casos | Convertir un estudio (o un fantoma) en un paquete de caso verificable, controlar su calidad y publicarlo. |
| Administrador del hospital (*tenant*) | Gestionar usuarios, mesas, claves, retención de datos y auditoría. |
| Técnico de campo y operador de la plataforma | Dar de alta, vigilar, actualizar y dar de baja mesas sin acceder a datos clínicos. |
| Quien evalúe el prototipo | Datos registrados que permitan contrastar las hipótesis H1 a H6. |
| Equipo de ingeniería | Un sistema que se compila, se prueba y se demuestra sin el hardware. |

La tabla completa de actores, con sus roles en el sistema, está en
[01-casos-de-uso.md](01-casos-de-uso.md).

## 3. El sistema de un vistazo

```mermaid
flowchart LR
  subgraph Hospital["Dentro del hospital"]
    PIPE["Preparación de casos<br/>(cloud/pipeline)"]
    subgraph Mesa["Mesa (dispositivo de borde)"]
      RT["Runtime de tiempo real<br/>(edge/crates/starkpel-runtime)"]
      AG["Agente IoT<br/>(edge/crates/starkpel-agent)"]
      PN["Nodo periférico: pedal y parada<br/>(firmware/pedal-node)"]
      SIM["Simulador web y consola<br/>(simulator)"]
    end
  end
  subgraph Nube["Nube"]
    CP["Plano de control<br/>(cloud/control-plane)"]
    BR["Broker MQTT"]
  end
  PIPE -- "paquete firmado (HTTPS)" --> CP
  CP -- "sombra deseada, comandos" --> BR
  BR <--> AG
  AG -- "descarga de paquetes, subida de sesiones (HTTPS)" --> CP
  AG <--> RT
  PN -- "serie: COBS + CRC" --> RT
  RT -- "WebSocket local" --> SIM
```

- El **lazo de tiempo real** (manos → gestos → simulación → cuadro) corre entero en la mesa. La
  nube nunca está en ese lazo y la mesa funciona sin conexión con los casos ya sincronizados.
- La **desidentificación** ocurre dentro del hospital, antes de subir nada.
- En v0.1 el **simulador web** sustituye a la pantalla y a los sensores, y hace de consola del
  facilitador.

La arquitectura detallada está en los documentos [05](05-arquitectura.md) a
[12](12-supuestos-y-limites.md) y en las decisiones registradas en `docs/adr/` (véase el mapa de
la sección 9).

## 4. Alcance

### 4.1 Dentro del alcance de v0.1

| Área | Qué incluye | Carpetas |
|---|---|---|
| Contratos | JSON Schema, especificaciones y vectores de prueba de todos los formatos y protocolos | `contracts/` |
| Preparación de casos | Generación del fantoma sintético 4D, empaquetado, firma y verificación; desidentificación DICOM con un subconjunto declarado y no validado del perfil básico de confidencialidad | `cloud/pipeline/` |
| Plano de control | Casos y su máquina de estados, paquetes, claves, dispositivos, sombra, comandos, boletos de ensayo, sesiones, telemetría y alertas, auditoría, retención y eliminación, multi-*tenant* | `cloud/control-plane/` |
| Borde | Lazo de paso fijo, gestos, simulación de tejido XPBD con resección e incisión por eliminación de elementos, escena 4D, medidas y anotaciones, supervisor de seguridad, grabación y reproducción deterministas, sondas de latencia, geometría multivista, agente IoT | `edge/crates/starkpel-core`, `edge/crates/starkpel-gesture`, `edge/crates/starkpel-sim`, `edge/crates/starkpel-scene`, `edge/crates/starkpel-lightfield`, `edge/crates/starkpel-hid`, `edge/crates/starkpel-agent`, `edge/crates/starkpel-runtime` |
| Nodo periférico | Firmware C99 del pedal de embrague, el pedal auxiliar y el botón de parada, con pruebas en *host* | `firmware/pedal-node/` |
| Simulador | Visor web, manos virtuales con ratón y teclado, consola del facilitador, vista previa geométrica del mosaico multivista | `simulator/` |
| Despliegue | Docker Compose y manifiestos Kubernetes de referencia (no ejecutados en el entorno de construcción) | `deploy/compose/`, `deploy/k8s/` |
| Demostración | Recorrido extremo a extremo del escenario de referencia | `tools/e2e/` |

### 4.2 Fuera del alcance de v0.1

Ningún caso de uso promete lo que sigue. Donde un caso de uso roza uno de estos límites, lo
declara.

| Fuera de alcance | Qué se entrega en su lugar |
|---|---|
| Uso intraoperatorio, diagnóstico o cualquier decisión clínica | Avisos permanentes; uso solo de planificación con casos sintéticos o de biblioteca |
| Casos con el estudio del propio paciente | El MVP usa fantomas sintéticos; los casos de biblioteca desidentificados quedan previstos en el modelo de datos (hipótesis H6) |
| **Segmentación de imagen real a malla** | Solo la interfaz de la etapa en el pipeline, documentada; el subcomando existe y termina con error explicando por qué |
| **Controlador de una pantalla de campo de luz real** | Interfaz adaptadora definida, geometría de cámaras multivista y vista previa en el simulador; el adaptador real requiere hardware y SDK del fabricante |
| Adaptador de un sensor real de seguimiento de manos | Contrato neutral de 26 articulaciones por mano y adaptadores simulados (guion, reproducción, WebSocket) |
| Puerto serie real del nodo periférico y firmware en una placa concreta | Capa de abstracción de hardware propia, ejecutable del firmware en *host* y transporte simulado |
| Instalación real de actualizaciones (particiones A/B) | Máquina de estados OTA completa con instalador simulado |
| Biomecánica validada del tejido | Material isótropo con parámetros no validados; sin sangre, sin sutura, sin colisión detallada entre instrumento y tejido |
| Predicción del resultado hemodinámico o clínico | Solo geometría: volumen eliminado, grosor residual, distancias |
| Prueba de identidad del operador en la mesa (credencial, PIN, biometría) | El operador se elige en la consola entre los usuarios autorizados del boleto; es un límite declarado |
| Registro de quién observa; puntero de observador; menú gestual; órdenes por voz | Posteriores al MVP |
| Consola web de administración de la nube | API documentada con OpenAPI en `contracts/` |
| Certificación, validación clínica y evaluación con usuarios | El software deja los datos para hacerla; no la sustituye |

## 5. La rebanada MVP v0.1: el escenario de referencia

**Especialidad:** cirugía cardíaca. **Escenario:** ensayo de una miectomía septal (resección de
músculo del septo interventricular basal en miocardiopatía hipertrófica obstructiva) sobre un
**fantoma sintético** del ventrículo izquierdo. La elección del escenario es una decisión del
proyecto **por validar con un cirujano**. El fantoma es geometría generada por código: no es
anatomía real ni proviene de ningún paciente, y sus parámetros son ilustrativos.

El software es **agnóstico del procedimiento**: lo específico de la miectomía vive en una
plantilla de procedimiento que viaja como datos dentro del paquete de caso.

Recorrido de la rebanada y casos de uso que lo componen:

| Paso | Qué ocurre | Casos de uso |
|---|---|---|
| 1 | Un preparador genera el fantoma 4D (superficies por fase, malla tetraédrica de la pared, tres marcas, plantilla), lo empaqueta y lo firma. | UC-01, UC-03, UC-04 |
| 2 | El paquete se registra en el plano de control, que verifica esquema, hashes y firma. | UC-04 |
| 3 | Una segunda persona hace el control de calidad; un cirujano aprueba clínicamente el modelo con una nota de alcance. | UC-05, UC-06 |
| 4 | Se da de alta una mesa, se le publica el caso y se emite un boleto de ensayo. | UC-20, UC-07, UC-08 |
| 5 | La mesa sincroniza el caso y el boleto, verifica firma y hashes, y lo informa en su sombra. | UC-24 |
| 6 | En la mesa se confirma la identidad del caso, se elige el operador, se declara el plan previo y se inicia la sesión. | UC-10 |
| 7 | **Modo función (4D):** el ventrículo late; el equipo navega, corta con un plano, mide y anota. | UC-11, UC-12 |
| 8 | **Modo ensayo (corazón detenido):** el tejido de la fase de reposo pasa a ser deformable; el operador retrae con gesto de pinza, arma la herramienta y reseca un volumen o incide a lo largo de un plano. El sistema informa volumen eliminado, grosor residual y distancias a las marcas. | UC-13, UC-14, UC-15 |
| 9 | Se deshace, se compara una alternativa A con una B, y ante una pérdida de seguimiento o una parada el sistema pausa o congela. | UC-16, UC-17 |
| 10 | Se declara el plan final y se cierra la sesión. El registro se sube al plano de control, que lo verifica y deriva el resumen del plan. | UC-19, UC-31, UC-32 |
| 11 | La sesión grabada se reproduce y da los mismos hashes de estado. | UC-33 |

**Criterio de aceptación de la rebanada.** La demostración de `tools/e2e/` ejecuta este
recorrido sin hardware (firmware en *host*, entradas por guion, *broker* embebido) y comprueba
con aserciones, entre otras cosas, que el caso llegó a la mesa por el camino completo, que el
registro de sesión verifica y contiene un volumen eliminado mayor que cero, que la parada
congeló la simulación, que la reproducción coincide y que los intentos negativos (paquete
alterado, boleto vencido, dispositivo de otro *tenant*) fallan como deben. Los pasos que no
puedan ejecutarse en el entorno de construcción se informan como omitidos, nunca como
aprobados.

## 6. Hipótesis de riesgo y cómo el software permite medirlas

El software no demuestra estas hipótesis: debe **permitir medirlas**. La tabla distingue lo que
el software registra de lo que queda fuera de su alcance.

| Id | Hipótesis | Qué deja medir el software | Qué no puede medir el software |
|---|---|---|---|
| H1 | La pantalla de campo de luz da profundidad y resolución útiles para varios observadores. | La geometría de cámaras multivista y la disposición en mosaico (`edge/crates/starkpel-lightfield`), una vista previa geométrica en `simulator/` y la interfaz para un controlador de pantalla real. | Todo lo perceptivo. Requiere la pantalla real y observadores; se evalúa con cuestionarios y pruebas fuera del software. La vista previa no emula la óptica de ninguna pantalla. |
| H2 | La simulación de tejido corre en tiempo real con fidelidad suficiente para ensayar. | **Tiempo real:** sondas por etapa con percentiles p50, p95 y p99, duración del paso de simulación, ticks perdidos, evaluación del objetivo de latencia en la mesa y en la nube (RNF-02 a RNF-08, UC-26). **Fidelidad:** el modelo de tejido es un *plugin* sustituible y la sesión es reproducible, de modo que dos modelos pueden compararse con las mismas entradas. | La fidelidad frente al tejido real. El material del MVP no está validado; compararlo con mediciones físicas queda fuera. La latencia hasta el fotón requiere hardware. |
| H3 | Se logra precisión suficiente con gestos en el aire, sin retorno háptico. | Muestras de error de puntería, geometría de cada maniobra, eventos de riesgo, órdenes de deshacer, uso del embrague, pérdidas de seguimiento y latencia durante la sesión, todo en el registro de sesión ([03, sección 8.1](03-consideraciones-clinicas.md)). | Qué precisión es «suficiente»: lo decide una evaluación con cirujanos. Con manos virtuales de ratón y teclado las cifras no dicen nada sobre gestos reales. |
| H4 | Preparar un caso (imagen → modelo 4D) cabe en el tiempo disponible antes de la cirugía. | Marca de tiempo y autor de cada transición del caso (`draft` … `published`) en la auditoría del plano de control, de donde sale la duración de cada etapa y el número de devoluciones (UC-04 a UC-07, UC-38). | La etapa dominante, de imagen real a malla, no está implementada. Los tiempos del fantoma no son representativos de un caso real. |
| H5 | El ensayo cambia o mejora el plan quirúrgico. | Plan previo y plan final (`plan_baseline`, `plan_final`), si el plan cambió, hallazgos anotados, alternativas ensayadas, tiempos y traspasos ([03, sección 8.2](03-consideraciones-clinicas.md); UC-10, UC-19, UC-32). | Si el cambio es una mejora. El valor clínico requiere casos reales, comparación con la planificación habitual y desenlaces. |
| H6 | El encaje regulatorio y de privacidad es abordable. | No es una magnitud medible por software. El diseño lo hace examinable: desidentificación dentro del hospital con constancia y límites declarados, rótulo de origen sintético, aprobación clínica obligatoria, auditoría con cadena de hashes, retención y eliminación (UC-02, UC-06, UC-34, UC-35). | El encaje en sí. Usar el estudio del propio paciente probablemente convertiría el sistema en un dispositivo médico (supuesto, no verificado); por eso el MVP se limita a casos sintéticos o de biblioteca. Este repositorio no contiene análisis legal. |

## 7. El supuesto de «hardware disponible» y qué implica

El proyecto parte de **suponer que toda la tecnología física existe y está disponible**:
pantalla de campo de luz, sensores de seguimiento de manos, computador de borde con GPU, pedal y
red. Por eso el software se diseña como el del producto real. Pero en el entorno de
construcción no hay ni el hardware ni los SDK de los fabricantes, y de ahí se siguen cuatro
reglas:

1. **Ningún código llama a funciones de SDK de fabricantes** que no se puedan compilar y probar
   en el entorno de construcción.
2. Todo equipo físico se integra detrás de una **interfaz adaptadora propia**.
3. Cada interfaz se entrega con al menos un **adaptador simulado que sí se prueba**.
4. El adaptador para el equipo real es un **punto de extensión documentado**, no una promesa.

| Equipo físico supuesto | Interfaz propia | Lo que se entrega y se prueba | Punto de extensión (no implementado) |
|---|---|---|---|
| Sensor de seguimiento de manos | Cuadro de manos neutral: 26 articulaciones por mano, metros, marco de la mesa (`contracts/`, `hand-frame`) | Entrada por guion, por reproducción de un registro y por WebSocket desde el simulador | Adaptador de cada sensor real y su calibración espacial (UC-22) |
| Pantalla de campo de luz | Interfaz de salida de cuadros del runtime, con la descripción del conjunto de vistas | Salida por WebSocket al simulador, salida en memoria y salida nula; geometría multivista | Controlador de la pantalla real |
| Pedal de embrague, pedal auxiliar y botón de parada | Protocolo serie v1 (`contracts/`) y capa de abstracción de hardware del firmware | Firmware ejecutado en *host*, nodo simulado y transporte simulado | Placa concreta y puerto serie real |
| Computador de borde con GPU | Ninguna específica: el runtime es un binario portable | Ejecución y medidas en el contenedor de construcción, rotuladas como tales | Dimensionamiento y medidas en el equipo real |
| Red y *broker* MQTT | MQTT 3.1.1 y HTTPS | *Broker* embebido en las pruebas | *Broker* gestionado y despliegue real |
| Mecanismo de actualización | Interfaz del instalador | Instalador simulado | Particiones A/B reales |

Consecuencias que el lector debe tener presentes:

- Las cifras de latencia de extremo a extremo (del movimiento al fotón) **no se pueden medir**
  sin hardware. Lo que se mide en v0.1 es el tramo de software.
- Los parámetros de los gestos, del filtrado y del supervisor son valores iniciales
  configurables, **por validar con hardware y con usuarios**.
- H1 y la parte perceptiva de H3 quedan sin evidencia hasta disponer del hardware.

## 8. Avisos y límites generales

- **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**
  Este aviso figura en cada README, en la interfaz y en todo lo que el sistema exporta (RC-01).
- El contenido clínico de la documentación lo redactó un modelo de IA y **debe validarlo un
  cirujano cardíaco** ([03-consideraciones-clinicas.md](03-consideraciones-clinicas.md)).
- La simulación de tejido usa un material isótropo sin parámetros biomecánicos validados; el
  miocardio real es anisótropo y no lineal. El corte por eliminación de elementos tiene la
  resolución de la malla.
- La desidentificación implementa un subconjunto declarado del perfil básico de confidencialidad
  de DICOM. No es una implementación completa ni validada y **no garantiza la anonimización**.
- El botón de parada es una pausa de interacción con falla segura; no es una parada de
  emergencia certificada.
- Los despliegues con Docker Compose y Kubernetes son de referencia y no se ejecutaron en el
  entorno de construcción.
- El repositorio no contiene datos personales, datos de pacientes ni archivos DICOM reales. Las
  claves y los certificados de prueba se generan al ejecutar las pruebas.

## 9. Mapa de estos documentos

| Documento | Contenido |
|---|---|
| [00-contexto-y-alcance.md](00-contexto-y-alcance.md) | Este documento |
| [01-casos-de-uso.md](01-casos-de-uso.md) | Actores, diagrama, catálogo de casos de uso y decisiones de conciliación |
| [casos-de-uso/A-preparacion-de-casos.md](casos-de-uso/A-preparacion-de-casos.md) | UC-01 a UC-09 |
| [casos-de-uso/B-sesion-de-ensayo.md](casos-de-uso/B-sesion-de-ensayo.md) | UC-10 a UC-19 |
| [casos-de-uso/C-dispositivo-y-flota.md](casos-de-uso/C-dispositivo-y-flota.md) | UC-20 a UC-29 |
| [casos-de-uso/D-gobierno-y-datos.md](casos-de-uso/D-gobierno-y-datos.md) | UC-30 a UC-38 |
| [02-requisitos-no-funcionales.md](02-requisitos-no-funcionales.md) | Requisitos RNF-xx con método de verificación |
| [03-consideraciones-clinicas.md](03-consideraciones-clinicas.md) | Escenario clínico, reglas RC-xx, métricas, supuestos y referencias |
| [04-glosario.md](04-glosario.md) | Términos español–inglés |
| [05-arquitectura.md](05-arquitectura.md) | Vista de conjunto: contexto, contenedores, componentes, flujos de datos y secuencias de los casos de uso clave |
| [06-modelo-de-dominio.md](06-modelo-de-dominio.md) | Entidades, máquinas de estado e invariantes INV-xx |
| [07-borde-tiempo-real.md](07-borde-tiempo-real.md) | Lazo de tiempo real, sondas de latencia, supervisor, gestos, simulación de tejido y adaptadores |
| [08-iot-dispositivo-y-flota.md](08-iot-dispositivo-y-flota.md) | Identidad y alta de la mesa, MQTT, sombra, comandos, operación sin conexión, nodo periférico y modos de falla |
| [09-nube.md](09-nube.md) | Plano de control, puente MQTT, pipeline de preparación y despliegue de referencia |
| [10-seguridad-y-privacidad.md](10-seguridad-y-privacidad.md) | Modelo de amenazas, controles, gestión de claves, privacidad, auditoría y retención |
| [11-trazabilidad.md](11-trazabilidad.md) | Matriz caso de uso → reglas, requisitos, componentes y pruebas planificadas |
| [12-supuestos-y-limites.md](12-supuestos-y-limites.md) | Lista única de supuestos, límites, cifras provisionales y preguntas abiertas |
| [adr/](adr/) | Registros de decisiones de arquitectura ADR-001 a ADR-011 |
