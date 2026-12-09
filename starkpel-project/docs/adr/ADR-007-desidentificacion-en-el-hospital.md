# ADR-007 · Desidentificación dentro del hospital

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

- **Estado:** aceptada. Decisión vinculante del proyecto (brief 5.1 y 5.10).
- **Ámbito:** dónde corre la preparación de casos y qué recibe la nube.
- **Detalle en:** [09, sección 8](../09-nube.md#8-pipeline-de-preparación-y-paquete-de-caso),
  [10, sección 5](../10-seguridad-y-privacidad.md#5-privacidad-por-diseño).
  Requisitos: RNF-22 a RNF-29. Casos de uso: UC-02, UC-04.

## Contexto

Un caso de biblioteca nace de un estudio de imagen, que contiene datos identificadores en sus
atributos y, a veces, en la propia imagen. El sistema necesita de ese estudio **solo la
geometría**: superficies, una malla y una secuencia de movimiento. Cuanto antes se separe la
geometría de la identidad, menos sistemas quedan expuestos a datos personales.

## Decisión

1. El pipeline de preparación (`cloud/pipeline/`) es una herramienta de línea de órdenes que
   **se ejecuta en un equipo del hospital** y no envía nada a ninguna red.
2. La desidentificación ocurre allí, **antes de cualquier subida**, y produce una **constancia**
   que declara herramienta, perfil, acciones realizadas y límites.
3. La nube **no recibe imágenes**: no existe ninguna ruta que acepte archivos DICOM. Recibe el
   paquete de caso (geometría derivada) con la constancia dentro del manifiesto firmado.
4. Un paquete de origen `deidentified_study` sin constancia se rechaza, en la nube y en la mesa.
5. El MVP **no admite el estudio del propio paciente**: solo fantomas sintéticos y estudios de
   biblioteca desidentificados.
6. La clave privada que firma los paquetes se genera y se queda en el hospital.

## Alternativas consideradas

| Alternativa | Por qué no |
|---|---|
| Subir el estudio y desidentificarlo en la nube | La nube pasaría a custodiar datos identificables; amplía la superficie de riesgo y las obligaciones de todo el sistema |
| Desidentificar en la mesa | La mesa es el equipo más expuesto físicamente y no necesita las imágenes |
| Confiar en que el hospital entregue estudios ya anónimos, sin constancia | No deja rastro de qué se hizo ni con qué límites; la constancia hace el proceso examinable |
| Un servicio de preparación dentro del hospital en lugar de una herramienta | Más cómodo, pero añade un servidor que operar; puede venir después sin cambiar el contrato |

## Consecuencias

A favor:

- Ningún componente fuera del hospital ve datos identificadores por diseño.
- La correspondencia entre un caso y una persona no existe en STARKPEL.
- El origen de cada caso queda declarado y firmado.

En contra, y límites que hay que decir en voz alta:

- La nube **no puede comprobar** que la desidentificación se hizo bien: solo que la constancia
  existe y es válida. La responsabilidad queda en quien ejecuta el pipeline.
- La desidentificación implementada es un **subconjunto declarado** de un perfil de
  confidencialidad, sin validar. Las anotaciones quemadas se detectan solo por el atributo que
  las declara. La anatomía misma podría permitir reconocer a alguien. **No garantiza el
  anonimato.**
- El hospital necesita un equipo donde ejecutar la herramienta y custodiar la clave de firma y el
  secreto de derivación de identificadores.
- La etapa que convierte una imagen real en una malla (`segment`) **no está implementada**: en
  v0.1 el único camino completo es el del fantoma sintético.
