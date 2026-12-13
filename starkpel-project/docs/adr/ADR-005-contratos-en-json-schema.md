# ADR-005 · Contratos en JSON Schema, independientes del lenguaje

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

- **Estado:** aceptada. Decisión vinculante del proyecto (brief 5.3 y 8).
- **Ámbito:** `contracts/` y su relación con todos los componentes.
- **Detalle en:** `contracts/README.md`. Requisitos: RNF-60 a RNF-66.

## Contexto

El sistema está escrito en cuatro lenguajes (Rust, Python, TypeScript y C) y sus partes se
construyen por separado. Intercambian documentos que deben significar lo mismo en todas: el
manifiesto de un caso, un boleto, la sombra de una mesa, un registro de sesión, un mensaje del
WebSocket, una trama del nodo. Si cada componente definiera esos formatos en su propio código,
las diferencias aparecerían al integrar.

## Decisión

Los formatos y protocolos se definen **una sola vez**, fuera de todo componente, en `contracts/`:

- **JSON Schema** (borrador 2020-12) para todo documento JSON, con identificadores estables.
- **Especificaciones en prosa** para lo que un esquema no expresa: orden de verificación,
  máquinas de estado, disposición de bytes de las tramas binarias, casos límite.
- **Ejemplos** válidos e inválidos y **vectores de prueba** compartidos (CRC, COBS, tramas,
  sobres firmados, cadena del registro, `state_hash`).

Reglas: `contracts/` no depende de ningún componente; cada componente valida contra los esquemas
y ejecuta los vectores; ante una discrepancia entre un documento de diseño y un contrato, gana el
contrato; un cambio incompatible exige una versión mayor nueva del esquema.

## Alternativas consideradas

| Alternativa | A favor | Por qué no |
|---|---|---|
| Protocol Buffers u otro formato binario con generación de código | Compacto; tipos generados | Los documentos firmados y el registro de sesión deben poder leerse e inspeccionarse; la firma se hace sobre bytes exactos y no sobre una codificación regenerada; añade una herramienta a cuatro cadenas de construcción |
| Definir los tipos en un lenguaje y generar el resto | Una fuente | Convierte a un componente en dueño del contrato |
| Solo OpenAPI | Estándar para HTTP | No cubre MQTT, WebSocket, archivos ni tramas serie |
| Documentación en prosa sin esquemas | Sencillo | No es verificable por máquina |

## Consecuencias

A favor:

- Cada componente puede probarse solo, contra los mismos ejemplos y vectores.
- Los datos binarios voluminosos no pasan por JSON: van en blobs y en tramas con cabecera fija,
  descritos en las especificaciones.

En contra:

- JSON es verboso: el registro de sesión crece deprisa y su tamaño está **sin medir**
  ([07, sección 6.1](../07-borde-tiempo-real.md#61-registro-de-sesión)).
- Un esquema no expresa todo; hay reglas que solo viven en la prosa y en las pruebas.
- Los tipos de cada lenguaje se escriben a mano y pueden desviarse: lo detectan las pruebas
  contra ejemplos y vectores, no el compilador.
- La descripción OpenAPI de la nube es la excepción: la **exporta** el plano de control a
  `contracts/openapi.json`, con una prueba que detecta si queda desactualizada.
