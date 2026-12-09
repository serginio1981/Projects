# ADR-009 · Hardware detrás de adaptadores propios

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

- **Estado:** aceptada. Decisión vinculante del proyecto (brief 5.1 y 5.4).
- **Ámbito:** pantalla, sensor de manos, periférico, almacén de claves e instalador de
  actualizaciones.
- **Detalle en:** [07, sección 11](../07-borde-tiempo-real.md#11-interfaces-adaptadoras-de-entrada-y-salida).
  Requisitos: RNF-61, RNF-78.

## Contexto

El producto imaginado depende de hardware que **este proyecto no tiene**: una pantalla de campo
de luz, un sensor de seguimiento de manos, la placa del nodo periférico. Tampoco se ha elegido
fabricante. Si el software se escribiera contra el SDK de un fabricante, no podría construirse ni
probarse en el entorno actual, y quedaría atado a una elección que nadie ha hecho.

## Decisión

1. Todo hardware entra por **interfaces propias** definidas en los crates del borde. Ningún
   crate llama a un SDK de fabricante.
2. Cada interfaz fija un **contrato de comportamiento** (qué entrega, en qué marco y unidades,
   qué ocurre cuando falla), no solo una firma.
3. Cada interfaz tiene al menos una **implementación simulada** con la que se ejecutan las
   pruebas y la demostración: manos por WebSocket, por guion o por reproducción; periférico en
   memoria o contra el firmware compilado en *host*; salida por WebSocket hacia el visor web;
   almacén de claves en archivo; instalador simulado con inyección de fallos.
4. Lo que el fabricante tendría que aportar se describe como dato: la geometría multivista se
   calcula a partir de una descripción (`view-set-description`) y no de constantes de un modelo
   de pantalla.
5. La ausencia o el fallo de un adaptador de entrada equivale al estado seguro: sin manos no hay
   acción; sin periférico hay parada.

## Alternativas consideradas

| Alternativa | Por qué no |
|---|---|
| Escribir contra el SDK de una pantalla o un sensor concretos | No hay hardware ni fabricante elegido; nada sería ejecutable ni verificable |
| Usar un estándar de realidad extendida como capa de abstracción | Útil como referencia (el modelo de mano adopta sus 26 articulaciones), pero no cubre el periférico, el instalador ni la pantalla multivista, y añadiría un entorno de ejecución que no se puede probar aquí |
| Esperar al hardware para empezar | El lazo, el supervisor, la simulación y los contratos pueden construirse y medirse antes |

## Consecuencias

A favor:

- Todo el sistema se ejecuta y se prueba **sin hardware**.
- Cambiar de fabricante es escribir un adaptador, no rehacer el runtime.
- El comportamiento ante fallos del hardware está definido antes de conocerlo.

En contra, y límites:

- **Ningún adaptador real existe.** Pantalla, sensor, puerto serie real, elemento seguro e
  instalador con particiones son puntos de extensión sin implementar.
- Las interfaces se diseñaron sin el hardware delante: pueden no encajar con lo que un
  dispositivo real ofrezca (tasa, latencia, marcas de tiempo, modelo de mano) y habrá que
  ajustarlas.
- La latencia del sensor y la de la pantalla **no se pueden medir**: el presupuesto de extremo a
  extremo es una suma de cotas supuestas.
- La pérdida de la pantalla real no tiene una condición propia en el supervisor del contrato v1.
