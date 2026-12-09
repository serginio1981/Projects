# ADR-001 · Tiempo real en el borde

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

- **Estado:** aceptada. Decisión vinculante del proyecto (brief 5.1).
- **Ámbito:** reparto de responsabilidades entre la mesa y la nube.
- **Detalle en:** [05](../05-arquitectura.md), [07](../07-borde-tiempo-real.md),
  [08](../08-iot-dispositivo-y-flota.md). Requisitos: RNF-01, RNF-02, RNF-40 a RNF-42.

## Contexto

El ensayo es un lazo cerrado: una mano se mueve, el sistema la interpreta, el tejido simulado
responde y la imagen cambia. Para que la manipulación sea utilizable, el retardo de ese lazo debe
caber en un presupuesto pequeño y, sobre todo, estable. Los objetivos del proyecto son
provisionales y **no están medidos**: 10 ms en el percentil 95 para el tramo de software y 80 ms
de extremo a extremo.

La red entre un hospital y una nube añade un retardo variable que el sistema no controla. Las
redes hospitalarias suelen estar restringidas y pueden caer [supuesto]. Además, la parada y el
embrague son funciones de seguridad que no pueden depender de un enlace remoto.

## Decisión

Todo el lazo **manos → gestos → simulación → cuadro de salida** corre en el equipo de la mesa.
La nube **nunca** está dentro del lazo. Una mesa con casos y boletos ya sincronizados puede
iniciar, ejecutar y cerrar una sesión sin conexión. La nube administra: casos, aprobaciones,
flota, boletos, telemetría, auditoría.

## Alternativas consideradas

| Alternativa | Por qué no |
|---|---|
| Simular y dibujar en la nube y transmitir la imagen | El retardo y su variación dependen de la red; un corte detiene el ensayo; la escena de un caso viajaría de forma continua |
| Simular en la nube y dibujar en la mesa | Mismo problema para el tramo que más importa: la respuesta del tejido a la mano |
| Un servidor de cómputo en el hospital compartido por varias mesas | Reduce el retardo de red pero añade un punto único de falla y una red local en el lazo; puede reconsiderarse si el cómputo por mesa resulta insuficiente |

## Consecuencias

A favor:

- El retardo del lazo no depende de la red, y el ensayo no depende de la disponibilidad de la
  nube.
- Los datos de un caso solo están en las mesas a las que se publicó.
- Las funciones de seguridad son locales.

En contra, y lo que obliga a construir:

- Cada mesa necesita cómputo suficiente para simular dentro del presupuesto. Que eso sea posible
  con una malla útil es una hipótesis (H2) **sin medir**.
- Hace falta distribuir casos, boletos y software a equipos que pueden estar desconectados:
  sombra de dispositivo, almacenar-y-reenviar, actualización remota.
- Una revocación o una retirada no alcanzan a una mesa sin conexión hasta que reconecta. Se acota
  con boletos de vigencia corta; es un riesgo residual declarado.
- La nube solo conoce lo que la mesa le cuenta: el registro de sesión y la telemetría llegan
  después, no en vivo.
