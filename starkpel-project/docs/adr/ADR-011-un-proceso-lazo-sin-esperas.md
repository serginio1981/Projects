# ADR-011 · Un solo proceso en el borde, con un lazo que no espera

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

- **Estado:** aceptada. Decisión de arquitectura, adoptada del análisis de borde.
- **Ámbito:** estructura de ejecución de `starkpel-edge`.
- **Detalle en:** [07, secciones 1 y 2](../07-borde-tiempo-real.md#1-proceso-e-hilos).
  Requisitos: RNF-01, RNF-05, RNF-06, RNF-08.

## Contexto

En la mesa conviven dos clases de trabajo. Una es periódica y estricta: el tick de 120 Hz, con un
presupuesto provisional de pocos milisegundos. La otra es irregular y puede tardar: red, disco,
criptografía, serialización, descarga de casos. Si la segunda puede retrasar a la primera, la
latencia deja de ser predecible. A la vez, las dos necesitan intercambiar datos de forma continua:
el agente decide si hay permiso de sesión y entrega ajustes; el runtime entrega métricas, eventos
y sesiones cerradas.

## Decisión

1. El borde es **un solo proceso**, `starkpel-edge`, que contiene el runtime y el agente IoT.
2. El lazo corre en **un hilo dedicado** con una regla: **no hace entrada ni salida y no espera
   a nadie**. No reserva memoria tras el calentamiento, no toma bloqueos que puedan esperar y no
   lee el reloj para decidir nada que afecte al estado simulado.
3. Todo lo demás (adaptadores de entrada, enlace serie, grabador, servidor WebSocket, telemetría,
   agente, vigilancia) corre en otros hilos y se comunica con el lazo por **colas acotadas y
   buzones de «último valor»**.
4. Cada cola declara qué ocurre cuando se llena. Las salidas hacia el visor descartan lo viejo;
   el registro de sesión **no puede perder nada**: si su cola se satura, el supervisor pasa a
   falla.
5. Un hilo de vigilancia comprueba que el contador de ticks avanza.

## Alternativas consideradas

| Alternativa | A favor | Por qué no |
|---|---|---|
| Dos procesos (runtime y agente) comunicados por un canal local | Aislamiento de fallos; el agente podría actualizarse aparte | Añade un protocolo interno más que especificar, versionar y probar; el permiso de sesión debe evaluarse en el instante de `start_session`, lo que es más simple y fiable en proceso |
| Un entorno asíncrono único para todo, incluido el lazo | Un solo modelo de concurrencia | El planificador decidiría cuándo corre el tick |
| Un hilo por cliente y bloqueos compartidos sobre la escena | Sencillo de escribir | Un cliente lento o un bloqueo disputado retrasarían el tick |
| Sistema operativo o núcleo de tiempo real | Garantías de planificación | Fuera del alcance del prototipo; no se puede evaluar sin el equipo final |

## Consecuencias

A favor:

- El tiempo del tick depende solo de su propio trabajo: se puede medir y presupuestar por etapas.
- El intercambio entre runtime y agente son llamadas e intercambios en memoria, sin
  serialización.
- Una sola unidad que instalar, arrancar y actualizar.

En contra:

- Un fallo grave del agente puede tumbar el proceso entero y, con él, la sesión. Lo mitigan el
  aislamiento por hilos, el tratamiento de errores sin pánico y que el nodo periférico detecta la
  ausencia de latido; no lo elimina.
- Las reglas del hilo del lazo **no las impone el compilador**: dependen de pruebas (por
  ejemplo, contar reservas durante un tick) y de revisión.
- No hay garantías de tiempo real del sistema operativo: prioridad del hilo y aislamiento de
  núcleos son ajustes de despliegue **sin verificar**. Los percentiles medidos en el entorno de
  construcción no predicen los del equipo final.
- Separar el agente en otro proceso sigue siendo posible: las interfaces entre ambos ya están
  delimitadas.
