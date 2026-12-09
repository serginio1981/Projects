# ADR-004 · MQTT 3.1.1 para la flota

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

- **Estado:** aceptada. Decisión vinculante del proyecto (brief 5.8 y 8.6).
- **Ámbito:** comunicación de gestión entre las mesas y la nube.
- **Detalle en:** [08](../08-iot-dispositivo-y-flota.md),
  [`contracts/specs/mqtt-topics.md`](../../contracts/specs/mqtt-topics.md).
  Requisitos: RNF-15, RNF-40 a RNF-47, RNF-50 a RNF-52.

## Contexto

Las mesas están detrás de la red de un hospital, se conectan y desconectan, y deben recibir su
configuración aunque hayan estado apagadas. La nube necesita saber si una mesa está presente,
qué tiene y cómo se comporta, sin abrir conexiones entrantes hacia el hospital. El producto de
*broker* no está elegido, así que el diseño debe apoyarse en lo que cualquier *broker* razonable
ofrece.

## Decisión

**MQTT 3.1.1 sobre TLS con autenticación mutua**, con un certificado por mesa. QoS 1 en todo.
Estado en mensajes **retenidos** y completos (presencia, sombra deseada, sombra reportada);
*Last Will* para detectar caídas; comandos sin retener, con identificador y vencimiento dentro
del mensaje.

El diseño **no depende** de sesiones persistentes del *broker*, ni de que encole para clientes
ausentes, ni de ninguna característica posterior a la versión 3.1.1.

MQTT lleva mensajes pequeños de gestión. Lo voluminoso (paquetes de caso, registros de sesión,
diagnósticos, artefactos de actualización) viaja por **HTTPS**, donde la mesa se autentica con un
token de dispositivo de vida corta obtenido con una prueba de posesión de su clave
([08, sección 2.3](../08-iot-dispositivo-y-flota.md#23-autenticación-de-la-mesa-por-https)).

## Alternativas consideradas

| Alternativa | A favor | Por qué no |
|---|---|---|
| MQTT 5 | Vencimiento de mensajes, suscripciones compartidas, propiedades de usuario | Reduce el conjunto de *brokers* y clientes utilizables [supuesto]; lo que se necesita de ella (vencimiento, correlación) ya va dentro de la carga |
| Sondeo por HTTPS desde la mesa | Un solo protocolo | Sin presencia ni *Last Will*; latencia de configuración ligada al período de sondeo |
| WebSocket propio | Control total | Habría que reinventar entrega, retención y detección de caídas |
| SDK de IoT de un proveedor | Funciones de flota ya hechas | Ata la mesa a un proveedor y contradice la neutralidad del despliegue |
| TLS mutuo también para HTTPS | Un solo mecanismo de identidad | Depende de cómo cada entrada HTTPS propague el certificado de cliente; no verificable en el entorno de construcción. Sigue siendo compatible |

## Consecuencias

A favor:

- Una mesa que reconecta obtiene su configuración vigente de un solo mensaje retenido.
- La nube no inicia conexiones hacia el hospital.
- Cualquier *broker* que cumpla la versión 3.1.1 debería servir [supuesto, sin verificar].

En contra:

- Entrega «al menos una vez»: todo receptor debe ser idempotente (`version`, `event_id`,
  `cmd_id`, y el par `boot_id` y `seq`).
- Sin suscripciones compartidas, el puente de la nube es una sola réplica.
- El aislamiento entre mesas depende de las listas de acceso del *broker*, que **no se han
  probado** con un producto real; el puente lo refuerza comprobando el sobre contra el tópico.
- Dos canales (MQTT y HTTPS) con dos formas de autenticarse.
