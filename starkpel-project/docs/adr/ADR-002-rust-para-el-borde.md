# ADR-002 · Rust para el borde

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

- **Estado:** aceptada. Decisión vinculante del proyecto (brief 5.2).
- **Ámbito:** lenguaje de `edge/crates/*`.
- **Detalle en:** [07](../07-borde-tiempo-real.md). Requisitos: RNF-01, RNF-06, RNF-07, RNF-19.

## Contexto

El proceso de la mesa tiene tres exigencias que tiran en direcciones distintas:

1. Un lazo de 120 Hz que no puede detenerse por pausas del entorno de ejecución.
2. Reproducción determinista: las mismas entradas deben dar el mismo estado.
3. Procesa entradas que no controla (paquetes descargados, mensajes de un WebSocket, tramas de un
   puerto serie, mensajes MQTT) en el mismo proceso que el lazo.

## Decisión

Los componentes del borde se escriben en **Rust**, en un único espacio de trabajo de Cargo, con
la cadena de herramientas estable. El firmware del microcontrolador es la excepción y se escribe
en C99 (`firmware/pedal-node/`). El código `unsafe` se evita; donde haga falta, se aísla y se
justifica.

## Alternativas consideradas

| Alternativa | A favor | Por qué no |
|---|---|---|
| C++ | Ecosistema amplio de simulación y gráficos; los SDK de hardware suelen ofrecerse para C o C++ [supuesto] | La seguridad de memoria depende de la disciplina del equipo, y el proceso analiza entradas no confiables |
| Un motor de juegos con su lenguaje | Dibujo, física y herramientas integradas | Ata el producto a un entorno de terceros, dificulta controlar el orden de ejecución y el determinismo, y contradice la independencia de SDK de fabricantes |
| Lenguajes con recolector de basura | Productividad | Las pausas del recolector son un riesgo para un tick de pocos milisegundos |
| Python | Rapidez de desarrollo; ya se usa en la nube | No es adecuado para el lazo sin extensiones nativas, lo que llevaría de nuevo a otro lenguaje |

## Consecuencias

A favor:

- No hay recolector de basura. El modelo de propiedad ayuda a sostener las reglas del hilo del
  lazo (sin reservas, sin bloqueos que esperen), aunque **no las garantiza**: hacen falta pruebas
  y revisión.
- Una sola cadena de herramientas para compilar, probar y medir todos los crates.
- Los errores de análisis de entradas se expresan como resultados, no como excepciones.

En contra:

- Hay menos bibliotecas listas para cuerpos blandos y para pantallas de campo de luz: la
  simulación y la geometría multivista son código propio.
- Los adaptadores de una pantalla o un sensor reales necesitarán, previsiblemente, una interfaz
  con código C o C++ del fabricante. Es trabajo futuro y quedará confinado al adaptador
  ([ADR-009](ADR-009-adaptadores-de-hardware.md)).
- El lenguaje no garantiza el mismo resultado de coma flotante entre procesadores o
  compiladores: la reproducción bit a bit se promete solo con el mismo binario y la misma
  arquitectura.
