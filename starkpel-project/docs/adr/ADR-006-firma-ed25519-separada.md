# ADR-006 · Firma Ed25519 separada, sobre bytes exactos

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

- **Estado:** aceptada. Decisión vinculante del proyecto (brief 5.7 y 8.7).
- **Ámbito:** paquete de caso, boleto de ensayo y manifiesto de actualización.
- **Detalle en:** [`contracts/specs/signed-documents.md`](../../contracts/specs/signed-documents.md),
  [`contracts/specs/case-bundle.md`](../../contracts/specs/case-bundle.md),
  [10](../10-seguridad-y-privacidad.md). Requisitos: RNF-11, RNF-16, RNF-17.

## Contexto

Una mesa debe poder decidir **sin conexión** si un modelo es el que alguien aprobó y si una
sesión está autorizada. Esa decisión no puede descansar en el canal por el que llegaron los
datos. Además, quien firma y quien verifica usan lenguajes y bibliotecas distintos: cualquier
paso que transforme el documento antes de verificarlo es una oportunidad de discrepancia.

## Decisión

1. **Algoritmo:** Ed25519.
2. **Se firman bytes, no valores.** La firma cubre la secuencia exacta de bytes del documento. El
   verificador comprueba la firma sobre esos mismos bytes y solo después los interpreta. No hay
   canonicalización de JSON.
3. **Paquete de caso:** firma **separada**. `manifest.sig` contiene los 64 bytes de la firma de
   `manifest.json`. El manifiesto lista el SHA-256 y el tamaño de cada blob, de modo que una
   firma fija todo el paquete, y el SHA-256 del manifiesto sirve de identidad de contenido.
4. **Boleto y manifiesto de actualización:** sobre de transporte con `payload` (los bytes
   firmados, en base64url), `sig` y `key_id`.
5. **Almacén de confianza con usos:** cada clave pública tiene usos permitidos (`bundle`,
   `ticket`, `ota`). Una clave desconocida, o sin el uso requerido, es un rechazo.

## Alternativas consideradas

| Alternativa | Por qué no |
|---|---|
| Canonicalizar el JSON y firmar el resultado | Cada lenguaje tendría que implementar la misma canonicalización, bit a bit; es una fuente conocida de errores |
| Un formato estándar de firma de objetos JSON | Trae más opciones de las necesarias (negociación de algoritmos, cabeceras) y más superficie que revisar; el sobre propio tiene tres campos |
| Firmar cada blob por separado | Más firmas y más estado; el *hash* dentro del manifiesto firmado da la misma garantía |
| Firma incrustada en el manifiesto | Obliga a definir qué bytes cubre la firma dentro de un documento que la contiene |
| Código de autenticación con clave compartida | Quien verifica podría también firmar: una mesa comprometida podría fabricar boletos |
| RSA o ECDSA | Válidos; Ed25519 tiene claves y firmas pequeñas y una firma determinista, sin parámetros que elegir |

## Consecuencias

A favor:

- Verificar es comparar bytes: no hay ambigüedad sobre qué se firmó.
- La mesa verifica paquetes y boletos sin red.
- La clave privada de paquetes puede quedarse en el hospital: la nube solo necesita la pública.

En contra:

- Quien retransmite un documento firmado debe conservar sus bytes: no se puede volver a
  serializar un manifiesto y esperar que la firma siga valiendo.
- No hay revocación incorporada: la revocación de boletos y la retirada de casos viajan por la
  sombra, y la de claves exige actualizar el almacén de confianza de cada mesa (en v0.1,
  repitiendo su alta).
- La compatibilidad de Ed25519 con el servicio de custodia de claves que se elija está **por
  verificar**.
