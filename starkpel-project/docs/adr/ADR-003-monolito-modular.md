# ADR-003 · Monolito modular en la nube

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

- **Estado:** aceptada. Decisión vinculante del proyecto (brief 5.1 y 5.9).
- **Ámbito:** estructura de `cloud/control-plane/`.
- **Detalle en:** [09](../09-nube.md). Requisitos: RNF-13, RNF-14, RNF-18, RNF-27.

## Contexto

El plano de control reúne dominios distintos (casos, flota, boletos, sesiones, telemetría,
auditoría) que comparten tres reglas transversales: aislamiento por *tenant*, una matriz de
permisos única y una auditoría que debe escribirse en la misma transacción que el cambio que
registra. Varias operaciones clave tocan a la vez varios dominios: publicar un caso cambia el
caso, la sombra de la mesa, la tabla de salida y la auditoría, y debe ocurrir todo o nada.

El proyecto es un prototipo construido por un equipo pequeño, sin tráfico real que justifique
escalar cada dominio por separado.

## Decisión

Un **monolito modular**: un solo paquete Python, una sola base de datos y módulos con fronteras
explícitas (cada uno con modelos, servicio y enrutador; un módulo usa a otro solo por su
servicio). El mismo código arranca de dos formas: la **API** y el **puente MQTT**, que es un
proceso aparte porque mantiene una conexión de larga duración con el *broker*.

## Alternativas consideradas

| Alternativa | Por qué no |
|---|---|
| Microservicios por dominio | Las operaciones que hoy son una transacción pasarían a ser coordinación distribuida; la auditoría dejaría de ser atómica; multiplica el despliegue y la observabilidad sin una necesidad medida |
| Un solo proceso que también atienda MQTT | Acopla el ciclo de vida de la API al de la conexión con el *broker* y complica tener varias réplicas de la API |
| Funciones sin servidor por operación | Ata el diseño a un proveedor y dificulta la conexión persistente del puente |
| Tres procesos (API, puente y trabajos diferidos), como proponía el análisis de nube | Razonable, pero en v0.1 no hay trabajo diferido que lo justifique; queda como evolución |

## Consecuencias

A favor:

- Las invariantes que cruzan dominios se sostienen con transacciones locales.
- Un solo lugar para el aislamiento por *tenant*, la matriz de permisos y la auditoría, y una
  sola batería de pruebas que los recorre.
- Despliegue sencillo: una imagen, dos órdenes de arranque.

En contra:

- Las fronteras entre módulos dependen de la disciplina y de la revisión; el lenguaje no las
  impone.
- Todo escala junto. La API puede tener varias réplicas; el puente, una sola en v0.1
  ([09, sección 5.3](../09-nube.md#53-una-sola-réplica)).
- Una tarea pesada (por ejemplo, verificar un registro de sesión grande) se ejecuta dentro de la
  petición que la origina. Si el volumen lo exige, se extrae un proceso de trabajos sin cambiar
  el modelo.
