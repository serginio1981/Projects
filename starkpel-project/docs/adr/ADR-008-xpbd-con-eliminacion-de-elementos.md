# ADR-008 · XPBD con eliminación de elementos

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

- **Estado:** aceptada para el MVP. Decisión vinculante del proyecto (brief 5.6), detrás de una
  interfaz que permite sustituirla.
- **Ámbito:** `edge/crates/starkpel-sim`.
- **Detalle en:** [07, sección 8](../07-borde-tiempo-real.md#8-simulación-de-tejido).
  Reglas: RC-07, RC-43, RC-46, RC-47. Requisitos: RNF-01, RNF-07, RNF-79.

## Contexto

El ensayo necesita que el tejido responda a la mano (retraer) y que se pueda retirar o cortar
(resecar, incidir), dentro de un tick de duración fija y de forma reproducible. No hay parámetros
biomecánicos validados para el caso de referencia, ni datos con los que validar un modelo. Lo
que se busca en esta etapa es un comportamiento **estable, acotado en costo y determinista**, no
una predicción.

## Decisión

1. El runtime habla con el tejido solo a través de la interfaz **`TissueModel`**.
2. La implementación del MVP es **XPBD con pasos pequeños** sobre una malla tetraédrica:
   restricciones de distancia por arista y de volumen por tetraedro, cada una con su
   *compliance*; un número fijo de subpasos por tick según la calidad; orden fijo de
   restricciones; un solo hilo.
3. El agarre es una restricción de unión con *compliance* hacia un objetivo móvil.
4. Resecar e incidir **eliminan tetraedros enteros**. No se remalla: los índices de nodos y
   tetraedros son estables durante toda la sesión y un mapa de bits marca los eliminados.
5. Tras cada eliminación se reextrae la superficie y aumenta su versión.

## Alternativas consideradas

| Alternativa | A favor | Por qué no ahora |
|---|---|---|
| Elementos finitos con un modelo de material | Base física; parámetros con significado | Costo por paso mayor y menos predecible; exige parámetros de material que no hay; el corte obliga a reensamblar |
| Masas y resortes | Muy simple | No conserva volumen; rigidez difícil de controlar |
| Dinámica basada en posiciones sin *compliance* | Simple y estable | La rigidez depende del número de iteraciones y del paso |
| Corte con remallado | Bordes de corte lisos | Cambia la topología y los índices, complica el determinismo, la reserva previa de memoria y el `state_hash` |
| Modelo reducido o aprendido | Potencialmente rápido | Requiere datos y validación que no existen |

## Consecuencias

A favor:

- El costo de un paso es proporcional al número de restricciones y de subpasos: acotado y fácil
  de degradar bajando la calidad.
- Sin reservas de memoria durante la sesión; estado compacto (posiciones y mapa de eliminados),
  lo que simplifica instantáneas, deshacer y `state_hash`.
- La interfaz permite cambiar de modelo sin tocar el resto del runtime.

En contra, y límites declarados:

- **No es un modelo validado del miocardio**: material isótropo y homogéneo, con *compliances*
  que son marcadores elegidos para la malla del fantoma.
- La rigidez aparente **depende de la resolución de la malla**.
- El corte tiene la resolución de la malla: bordes escalonados y volumen retirado en saltos de un
  elemento.
- Sin sangre, sutura, desgarro ni colisiones detalladas.
- La retracción simulada **no predice** la retracción real, y el movimiento cardíaco no se
  recalcula tras una maniobra.
- Que una malla útil quepa en el presupuesto del tick **no está medido** (hipótesis H2).
