# ADR-010 · Registro de sesión con cadena de *hashes*

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

- **Estado:** aceptada. Decisión vinculante del proyecto (brief 5.5 y 8.5).
- **Ámbito:** qué se graba de una sesión, cómo y para qué.
- **Detalle en:** [`contracts/specs/session-log.md`](../../contracts/specs/session-log.md),
  [07, sección 6](../07-borde-tiempo-real.md#6-determinismo-grabación-y-reproducción).
  Reglas: RC-22, RC-23. Requisitos: RNF-07, RNF-42, RNF-53. Casos de uso: UC-19, UC-31, UC-33.

## Contexto

De una sesión de ensayo interesa poder responder después a tres preguntas: qué se hizo, si lo
que se conserva es lo que ocurrió, y si se puede volver a ver. Guardar solo el resultado final no
responde a ninguna. Guardar vídeo responde a la tercera, pesa mucho y no permite recalcular
nada.

## Decisión

1. La sesión se registra como una secuencia de **registros JSON, uno por línea**, en un archivo
   de solo-anexar. Se graban las **entradas** (manos, periférico, órdenes, cambios de
   configuración) y los **hechos derivados** (gestos, transiciones del supervisor, armado,
   medidas, anotaciones, avisos, eventos de riesgo, métricas).
2. Cada registro lleva el **SHA-256 de los bytes exactos de la línea anterior**. Alterar,
   insertar, quitar o reordenar una línea rompe la cadena.
3. A intervalos se graba un **`state_hash`** del estado simulado. Reproducir las entradas debe
   producir los mismos valores en los mismos ticks.
4. Un solo hilo escribe el registro. Si no se puede escribir, **no se ensaya**: el supervisor
   pasa a falla.
5. Al cerrar, la mesa envía por MQTT un **ancla** (número de registros y *hash* del último) y
   sube el archivo por HTTPS. La nube verifica la cadena, la compara con el ancla, guarda el
   archivo sin modificarlo y deriva de él el resumen del plan.
6. Un registro sin cierre (apagado abrupto) se conserva y se clasifica como íntegro e
   incompleto; nunca se repara.

## Alternativas consideradas

| Alternativa | Por qué no |
|---|---|
| Guardar solo el estado final y las medidas | No permite reproducir ni explicar cómo se llegó a él |
| Grabar instantáneas del estado en cada tick | Mucho más voluminoso y no demuestra que el estado derive de las entradas |
| Vídeo de la sesión | No es recalculable; pesa más; puede captar a personas presentes |
| Formato binario propio | Más compacto, pero no inspeccionable sin herramientas; puede adoptarse como compresión sin cambiar el modelo |
| Firmar cada registro con la clave de la mesa | Autenticaría el origen, pero añade una operación de firma por registro; se deja como mejora sobre el último registro |
| Árbol de *hashes* en lugar de cadena | Permite pruebas parciales que hoy no se necesitan |

## Consecuencias

A favor:

- Un solo artefacto sirve para reproducir, para auditar y para derivar el resumen del plan.
- La integridad se comprueba con una pasada, sin claves.
- El determinismo deja de ser una afirmación: se verifica con cada reproducción.

En contra, y límites:

- La cadena detecta alteraciones, pero **no autentica el origen**: una mesa comprometida puede
  generar un registro falso y coherente. El ancla por otro canal lo dificulta sin impedirlo.
- El volumen es alto y está **sin medir**. Compresión y tasa de registro de las manos
  son preguntas abiertas ([12](../12-supuestos-y-limites.md)).
- La reproducción bit a bit se promete solo con el mismo binario, la misma arquitectura, el
  mismo paquete y la misma configuración.
- El registro contiene el movimiento de las manos del operador: su tratamiento es un asunto por
  verificar con asesoría legal ([10](../10-seguridad-y-privacidad.md)).
- Exige que ninguna decisión del lazo dependa del reloj: todo lo que dependa de él debe entrar
  antes como registro.
