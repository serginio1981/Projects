# 01 · Casos de uso: actores, diagrama y catálogo

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

Este documento es el índice de los casos de uso de STARKPEL: quién interviene, qué casos hay,
cómo se relacionan y dónde está el detalle de cada uno. El contexto y el alcance están en
[00-contexto-y-alcance.md](00-contexto-y-alcance.md); los requisitos no funcionales (RNF-xx),
en [02-requisitos-no-funcionales.md](02-requisitos-no-funcionales.md); las reglas de seguridad
clínica (RC-xx), en [03-consideraciones-clinicas.md](03-consideraciones-clinicas.md); los
términos, en [04-glosario.md](04-glosario.md).

## 1. Convenciones

- **Numeración por área.** UC-01 a UC-09, preparación de casos (hospital y nube); UC-10 a UC-19,
  sesión de ensayo (mesa); UC-20 a UC-29, dispositivo y flota (IoT); UC-30 en adelante, gobierno
  y datos. Los identificadores son estables: un caso nuevo toma un número libre de su área y
  ningún caso se renumera.
- **Plantilla única.** Todos los casos tienen los mismos apartados: actores, disparador,
  precondiciones, flujo principal, flujos alternativos y de excepción (referidos al número de
  paso), postcondiciones de éxito y de fallo, reglas RC, requisitos RNF, componentes, prioridad
  y estado.
- **Prioridad.** «MVP v0.1» significa que el caso forma parte de la primera versión. Cuando solo
  entra una parte, el catálogo lo dice entre paréntesis y el detalle lo explica. «Posterior»
  significa que el caso está descrito para fijar su lugar en el diseño, pero no se implementa en
  v0.1.
- **Estado.** La columna «Estado» del catálogo refleja la integración extremo a extremo
  (`make demo`): «Implementado y probado», «Parcial» o «Diseñado, no construido». La evidencia y
  lo que falta están en [11-trazabilidad.md](11-trazabilidad.md), sección 2. Las fichas de
  `casos-de-uso/` conservan el estado de la etapa de diseño.
- **Fuente de verdad.** Los nombres de campos, órdenes, estados y motivos de rechazo son los de
  `contracts/`. Ante cualquier discrepancia entre un caso de uso y `contracts/`, gana
  `contracts/`.
- **Carpetas.** El apartado «Componentes implicados» de cada caso usa las rutas del repositorio.

## 2. Actores

### 2.1 Personas con cuenta y rol

Los roles son los del plano de control. Una persona puede tener más de uno; las reglas de
separación de funciones comparan personas, no roles (RC-25).

| Actor | Rol | Qué hace | Casos en que es actor principal |
|---|---|---|---|
| Cirujano | `surgeon` | Aprueba clínicamente el modelo y fija su alcance; retira casos; opera la mesa durante el ensayo; consulta las sesiones y el resumen del plan. | UC-06, UC-09, UC-32; como operador, UC-10 a UC-19 |
| Especialista en imagen | `imaging_specialist` | Desidentifica estudios dentro del hospital; controla la calidad de los modelos que no subió. | UC-02, UC-05 |
| Preparador de casos | `case_engineer` | Define plantillas, genera el fantoma, empaqueta, firma y registra paquetes; publica casos; reproduce sesiones grabadas. | UC-01, UC-03, UC-04, UC-07, UC-33 |
| Administrador del *tenant* | `tenant_admin` | Gestiona roles, mesas, boletos, claves de firma, auditoría y eliminación de datos del hospital. | UC-08, UC-20, UC-26 a UC-30, UC-34 a UC-36 |
| Administrador de la plataforma | `platform_admin` | Da de alta *tenants*. No lee datos clínicos de ninguno. | UC-37 |

### 2.2 Papeles en la sala de ensayo

No son roles de cuenta: son papeles que alguien desempeña durante una sesión.

| Papel | Quién suele ser | Cómo queda identificado |
|---|---|---|
| Operador | El cirujano responsable; tras un traspaso, otro usuario autorizado | Se elige en la consola entre los usuarios autorizados del boleto. Solo hay uno a la vez y cada traspaso queda registrado. No hay prueba de identidad en la mesa: es un límite declarado. |
| Facilitador | El preparador de casos | Maneja la consola, que es la única conexión con control del runtime. |
| Observadores | El resto del equipo | No actúan y **no se registran**. |

### 2.3 Personas sin rol propio

| Actor | Qué hace | Cómo actúa en v0.1 |
|---|---|---|
| Técnico de campo | Instala, enciende y revisa la mesa y su nodo periférico. | Con acceso físico a la mesa. Cuando hace falta la API, la usa un administrador del *tenant* (supuesto de estos documentos). |
| Evaluador | Analiza los datos de las sesiones para contrastar las hipótesis del proyecto. | Con un rol del *tenant* que permita leer sesiones y auditoría. El protocolo de evaluación queda fuera del software. |

### 2.4 Sistemas

| Actor | Dónde vive | Papel |
|---|---|---|
| Pipeline de preparación | `cloud/pipeline/` | Herramienta de línea de órdenes que se ejecuta dentro del hospital: desidentifica, genera el fantoma, empaqueta, firma y verifica. |
| Plano de control | `cloud/control-plane/` | Registro de casos y aprobaciones, mesas, boletos, sesiones, auditoría y claves públicas. Incluye el puente MQTT. Se usa por su API. |
| *Broker* MQTT | Despliegue | Transporta sombra, comandos, telemetría y eventos entre el plano de control y las mesas. |
| Proveedor de identidad | Externo (del hospital) | Autentica a las personas y emite el token con su *tenant* y sus roles. |
| Proveedor de claves | Abstracción del plano de control | Custodia las claves privadas de la autoridad de certificación de dispositivos y de la firma de boletos. |
| Runtime de la mesa | `edge/crates/starkpel-runtime` y las bibliotecas de `edge/crates/` | Lazo de tiempo real: gestos, simulación, escena, supervisor de seguridad y registro de sesión. |
| Agente IoT de la mesa | `edge/crates/starkpel-agent` | Identidad de la mesa (rol `device`), sombra, sincronización de casos y boletos, telemetría, comandos y actualización. |
| Nodo periférico | `firmware/pedal-node/` | Pedal de embrague, pedal auxiliar, botón de parada y LED de estado. |
| Simulador y consola | `simulator/` | Sustituye a la pantalla y al sensor de manos; contiene la consola del facilitador. |

## 3. Diagramas de casos de uso

Mermaid no tiene un tipo de diagrama de casos de uso; se usan diagramas de flujo con la
convención habitual: rectángulos para los actores y óvalos para los casos. Una línea une un
actor con los casos en que participa.

### 3.1 Vista general

```mermaid
flowchart LR
  su["Cirujano"]
  is["Especialista en imagen"]
  ce["Preparador de casos"]
  ta["Administrador del tenant"]
  pa["Administrador de la plataforma"]
  tc["Técnico de campo"]
  ev["Evaluador"]

  subgraph S["STARKPEL"]
    a(["A · Preparación de casos<br/>UC-01 a UC-09"])
    b(["B · Sesión de ensayo<br/>UC-10 a UC-19"])
    c(["C · Dispositivo y flota<br/>UC-20 a UC-29"])
    d(["D · Gobierno y datos<br/>UC-30 a UC-38"])
  end

  idp["Proveedor de identidad"]
  pn["Nodo periférico"]

  su --- a
  is --- a
  ce --- a
  ta --- a
  su --- b
  ce --- b
  ta --- c
  tc --- c
  su --- d
  ce --- d
  ta --- d
  pa --- d
  ev --- d
  b --- pn
  c --- pn
  d --- idp
```

### 3.2 A · Preparación de casos

```mermaid
flowchart LR
  ce["Preparador de casos"]
  is["Especialista en imagen"]
  su["Cirujano"]
  ta["Administrador del tenant"]

  subgraph A["A · Preparación de casos"]
    uc01(["UC-01 Definir una plantilla"])
    uc02(["UC-02 Desidentificar un estudio"])
    uc03(["UC-03 Generar el fantoma 4D"])
    uc04(["UC-04 Empaquetar, firmar y registrar"])
    uc05(["UC-05 Controlar la calidad"])
    uc06(["UC-06 Aprobar clínicamente"])
    uc07(["UC-07 Publicar y asignar a mesas"])
    uc08(["UC-08 Emitir y revocar boletos"])
    uc09(["UC-09 Retirar un caso"])
  end

  pl["Pipeline"]
  cp["Plano de control"]
  mesa["Mesa (agente IoT)"]

  ce --- uc01
  su --- uc01
  is --- uc02
  ce --- uc03
  ce --- uc04
  is --- uc04
  is --- uc05
  ce --- uc05
  su --- uc06
  ce --- uc07
  ta --- uc07
  ta --- uc08
  ce --- uc08
  su --- uc09
  ta --- uc09
  uc01 --- pl
  uc02 --- pl
  uc03 --- pl
  uc04 --- pl
  uc04 --- cp
  uc05 --- cp
  uc06 --- cp
  uc07 --- cp
  uc08 --- cp
  uc09 --- cp
  uc07 --- mesa
  uc08 --- mesa
  uc09 --- mesa
```

### 3.3 B · Sesión de ensayo

```mermaid
flowchart LR
  op["Operador"]
  fa["Facilitador"]
  ob["Observadores"]
  cu["Cualquier persona de la sala"]

  subgraph B["B · Sesión de ensayo"]
    uc10(["UC-10 Iniciar una sesión"])
    uc11(["UC-11 Explorar en modo función"])
    uc12(["UC-12 Medir y anotar"])
    uc13(["UC-13 Cambiar de modo y herramienta, y armar"])
    uc14(["UC-14 Retraer tejido"])
    uc15(["UC-15 Resecar o incidir"])
    uc16(["UC-16 Deshacer, reiniciar y comparar"])
    uc17(["UC-17 Pausar, detener y reanudar"])
    uc18(["UC-18 Traspasar el control"])
    uc19(["UC-19 Cerrar y registrar el plan final"])
  end

  rt["Runtime (supervisor de seguridad)"]
  pn["Nodo periférico"]
  ag["Agente IoT"]

  op --- uc10
  fa --- uc10
  op --- uc11
  ob --- uc11
  op --- uc12
  fa --- uc12
  op --- uc13
  fa --- uc13
  op --- uc14
  op --- uc15
  fa --- uc15
  fa --- uc16
  op --- uc16
  cu --- uc17
  op --- uc18
  fa --- uc18
  op --- uc19
  fa --- uc19
  uc10 --- ag
  uc19 --- ag
  uc10 --- pn
  uc13 --- pn
  uc17 --- pn
  uc17 --- rt
```

El runtime participa en todos los casos de este bloque; en el diagrama solo se dibuja su
vínculo con UC-17, donde su supervisor de seguridad es el actor principal.

### 3.4 C · Dispositivo y flota

```mermaid
flowchart LR
  ta["Administrador del tenant"]
  tc["Técnico de campo"]

  subgraph C["C · Dispositivo y flota"]
    uc20(["UC-20 Dar de alta una mesa"])
    uc21(["UC-21 Arrancar y autoverificar"])
    uc22(["UC-22 Calibrar y verificar la latencia (posterior)"])
    uc23(["UC-23 Conectar y supervisar el nodo periférico"])
    uc24(["UC-24 Sincronizar mediante la sombra"])
    uc25(["UC-25 Operar sin conexión y reconciliar"])
    uc26(["UC-26 Supervisar salud y latencia"])
    uc27(["UC-27 Ejecutar un comando remoto"])
    uc28(["UC-28 Actualizar el software"])
    uc29(["UC-29 Renovar, suspender o dar de baja"])
  end

  ag["Agente IoT"]
  rt["Runtime"]
  pn["Nodo periférico"]
  cp["Plano de control y broker"]

  ta --- uc20
  tc --- uc20
  tc --- uc21
  tc --- uc22
  tc --- uc23
  ta --- uc26
  ta --- uc27
  ta --- uc28
  ta --- uc29
  uc20 --- ag
  uc21 --- rt
  uc21 --- ag
  uc22 --- rt
  uc23 --- pn
  uc23 --- rt
  uc24 --- ag
  uc24 --- cp
  uc25 --- ag
  uc25 --- cp
  uc26 --- cp
  uc27 --- cp
  uc27 --- ag
  uc28 --- cp
  uc28 --- ag
  uc29 --- cp
  uc20 --- cp
```

### 3.5 D · Gobierno y datos

```mermaid
flowchart LR
  ta["Administrador del tenant"]
  su["Cirujano"]
  ce["Preparador de casos"]
  pa["Administrador de la plataforma"]
  ev["Evaluador"]

  subgraph D["D · Gobierno y datos"]
    uc30(["UC-30 Administrar roles"])
    uc31(["UC-31 Recibir y verificar un registro de sesión"])
    uc32(["UC-32 Consultar sesiones y resumen del plan"])
    uc33(["UC-33 Reproducir y verificar una sesión"])
    uc34(["UC-34 Consultar y verificar la auditoría"])
    uc35(["UC-35 Eliminar datos y aplicar la retención"])
    uc36(["UC-36 Administrar claves de firma"])
    uc37(["UC-37 Dar de alta y de baja un tenant"])
    uc38(["UC-38 Extraer datos para las hipótesis (posterior)"])
  end

  idp["Proveedor de identidad"]
  cp["Plano de control"]
  ag["Agente IoT"]
  rt["Runtime en modo de reproducción"]

  ta --- uc30
  su --- uc32
  ce --- uc33
  ta --- uc34
  ta --- uc35
  ta --- uc36
  ce --- uc36
  pa --- uc37
  ev --- uc38
  uc30 --- idp
  ag --- uc31
  uc31 --- cp
  uc32 --- cp
  uc33 --- rt
  uc34 --- cp
  uc35 --- cp
  uc36 --- cp
  uc37 --- cp
  uc38 --- cp
```

### 3.6 Dependencias entre casos

Una flecha significa «debe haber ocurrido antes». Solo se dibuja el camino de la rebanada MVP.

```mermaid
flowchart LR
  uc37(["UC-37 Alta del tenant"]) --> uc30(["UC-30 Roles"])
  uc37 --> uc36(["UC-36 Claves de firma"])
  uc37 --> uc20(["UC-20 Alta de la mesa"])
  uc01(["UC-01 Plantilla"]) --> uc03(["UC-03 Fantoma"])
  uc03 --> uc04(["UC-04 Paquete registrado"])
  uc36 --> uc04
  uc04 --> uc05(["UC-05 Control de calidad"])
  uc05 --> uc06(["UC-06 Aprobación clínica"])
  uc06 --> uc07(["UC-07 Publicación"])
  uc20 --> uc07
  uc07 --> uc08(["UC-08 Boleto"])
  uc07 --> uc24(["UC-24 Sincronización"])
  uc08 --> uc24
  uc24 --> uc10(["UC-10 Inicio de sesión"])
  uc21(["UC-21 Arranque"]) --> uc10
  uc23(["UC-23 Nodo periférico"]) --> uc10
  uc10 --> uc1x(["UC-11 a UC-18 Ensayo"])
  uc1x --> uc19(["UC-19 Cierre"])
  uc19 --> uc31(["UC-31 Registro recibido"])
  uc31 --> uc32(["UC-32 Consulta y resumen"])
  uc19 --> uc33(["UC-33 Reproducción"])
```

## 4. Catálogo

Estado tras la integración: «Implementado y probado», «Parcial» o «Diseñado, no construido». La evidencia de cada caso, y lo que falta en los parciales, está en la sección 2 de [11-trazabilidad.md](11-trazabilidad.md).

### A · Preparación de casos (hospital y nube)

Detalle: [casos-de-uso/A-preparacion-de-casos.md](casos-de-uso/A-preparacion-de-casos.md).

| ID | Nombre | Actor principal | Área | Prioridad | Estado |
|---|---|---|---|---|---|
| [UC-01](casos-de-uso/A-preparacion-de-casos.md#uc-01--definir-una-plantilla-de-procedimiento) | Definir una plantilla de procedimiento | Preparador de casos | A · Preparación | MVP v0.1 (plantilla embebida en el paquete) | Parcial |
| [UC-02](casos-de-uso/A-preparacion-de-casos.md#uc-02--desidentificar-un-estudio-dentro-del-hospital) | Desidentificar un estudio dentro del hospital | Especialista en imagen | A · Preparación | MVP v0.1 (herramienta y constancia; sin modelo a partir de imagen real) | Parcial |
| [UC-03](casos-de-uso/A-preparacion-de-casos.md#uc-03--generar-el-fantoma-sintético-4d) | Generar el fantoma sintético 4D | Preparador de casos | A · Preparación | MVP v0.1 | Implementado y probado |
| [UC-04](casos-de-uso/A-preparacion-de-casos.md#uc-04--empaquetar-firmar-y-registrar-un-paquete-de-caso) | Empaquetar, firmar y registrar un paquete de caso | Preparador de casos o especialista en imagen | A · Preparación | MVP v0.1 | Implementado y probado |
| [UC-05](casos-de-uso/A-preparacion-de-casos.md#uc-05--controlar-la-calidad-del-modelo) | Controlar la calidad del modelo | Especialista en imagen o preparador de casos, distinto de quien subió el paquete | A · Preparación | MVP v0.1 | Parcial |
| [UC-06](casos-de-uso/A-preparacion-de-casos.md#uc-06--aprobar-clínicamente-el-modelo) | Aprobar clínicamente el modelo | Cirujano | A · Preparación | MVP v0.1 | Parcial |
| [UC-07](casos-de-uso/A-preparacion-de-casos.md#uc-07--publicar-el-caso-y-asignarlo-a-mesas) | Publicar el caso y asignarlo a mesas | Preparador de casos o administrador del *tenant* | A · Preparación | MVP v0.1 | Implementado y probado |
| [UC-08](casos-de-uso/A-preparacion-de-casos.md#uc-08--emitir-y-revocar-boletos-de-ensayo) | Emitir y revocar boletos de ensayo | Administrador del *tenant* o preparador de casos | A · Preparación | MVP v0.1 | Parcial |
| [UC-09](casos-de-uso/A-preparacion-de-casos.md#uc-09--retirar-un-caso-aprobado-o-publicado) | Retirar un caso aprobado o publicado | Cirujano o administrador del *tenant* | A · Preparación | MVP v0.1 | Parcial |

### B · Sesión de ensayo (mesa)

Detalle: [casos-de-uso/B-sesion-de-ensayo.md](casos-de-uso/B-sesion-de-ensayo.md).

| ID | Nombre | Actor principal | Área | Prioridad | Estado |
|---|---|---|---|---|---|
| [UC-10](casos-de-uso/B-sesion-de-ensayo.md#uc-10--iniciar-una-sesión-de-ensayo) | Iniciar una sesión de ensayo | Operador | B · Sesión | MVP v0.1 | Implementado y probado |
| [UC-11](casos-de-uso/B-sesion-de-ensayo.md#uc-11--explorar-la-anatomía-en-modo-función) | Explorar la anatomía en modo función | Operador | B · Sesión | MVP v0.1 | Parcial |
| [UC-12](casos-de-uso/B-sesion-de-ensayo.md#uc-12--medir-y-anotar) | Medir y anotar | Operador | B · Sesión | MVP v0.1 | Parcial |
| [UC-13](casos-de-uso/B-sesion-de-ensayo.md#uc-13--cambiar-de-modo-y-de-herramienta-y-armar-una-herramienta-destructiva) | Cambiar de modo y de herramienta, y armar una herramienta destructiva | Operador o facilitador | B · Sesión | MVP v0.1 | Parcial |
| [UC-14](casos-de-uso/B-sesion-de-ensayo.md#uc-14--retraer-tejido) | Retraer tejido | Operador | B · Sesión | MVP v0.1 | Parcial |
| [UC-15](casos-de-uso/B-sesion-de-ensayo.md#uc-15--resecar-o-incidir-tejido) | Resecar o incidir tejido | Operador | B · Sesión | MVP v0.1 | Parcial |
| [UC-16](casos-de-uso/B-sesion-de-ensayo.md#uc-16--deshacer-reiniciar-y-comparar-alternativas) | Deshacer, reiniciar y comparar alternativas | Facilitador, a petición del operador | B · Sesión | MVP v0.1 (dos alternativas) | Parcial |
| [UC-17](casos-de-uso/B-sesion-de-ensayo.md#uc-17--pausar-detener-y-reanudar-por-seguridad) | Pausar, detener y reanudar por seguridad | Supervisor de seguridad del runtime; para la parada, cualquier persona de la sala | B · Sesión | MVP v0.1 | Parcial |
| [UC-18](casos-de-uso/B-sesion-de-ensayo.md#uc-18--traspasar-el-control-a-otro-operador) | Traspasar el control a otro operador | Operador que cede el control | B · Sesión | MVP v0.1 | Parcial |
| [UC-19](casos-de-uso/B-sesion-de-ensayo.md#uc-19--cerrar-la-sesión-y-registrar-el-plan-final) | Cerrar la sesión y registrar el plan final | Operador | B · Sesión | MVP v0.1 | Implementado y probado |

### C · Dispositivo y flota (IoT)

Detalle: [casos-de-uso/C-dispositivo-y-flota.md](casos-de-uso/C-dispositivo-y-flota.md).

| ID | Nombre | Actor principal | Área | Prioridad | Estado |
|---|---|---|---|---|---|
| [UC-20](casos-de-uso/C-dispositivo-y-flota.md#uc-20--dar-de-alta-una-mesa) | Dar de alta una mesa | Administrador del *tenant* | C · Dispositivo | MVP v0.1 | Parcial |
| [UC-21](casos-de-uso/C-dispositivo-y-flota.md#uc-21--arrancar-la-mesa-y-autoverificarla) | Arrancar la mesa y autoverificarla | Quien enciende la mesa | C · Dispositivo | MVP v0.1 | Parcial |
| [UC-22](casos-de-uso/C-dispositivo-y-flota.md#uc-22--calibrar-el-sensor-de-manos-y-verificar-la-latencia-de-extremo-a-extremo) | Calibrar el sensor de manos y verificar la latencia de extremo a extremo | Técnico de campo | C · Dispositivo | Posterior (requiere hardware) | Diseñado, no construido |
| [UC-23](casos-de-uso/C-dispositivo-y-flota.md#uc-23--conectar-y-supervisar-el-nodo-periférico) | Conectar y supervisar el nodo periférico | Nodo periférico | C · Dispositivo | MVP v0.1 (firmware en *host* y nodo simulado) | Parcial |
| [UC-24](casos-de-uso/C-dispositivo-y-flota.md#uc-24--sincronizar-configuración-casos-y-boletos-mediante-la-sombra) | Sincronizar configuración, casos y boletos mediante la sombra | Agente IoT | C · Dispositivo | MVP v0.1 | Implementado y probado |
| [UC-25](casos-de-uso/C-dispositivo-y-flota.md#uc-25--operar-sin-conexión-y-reconciliar-al-reconectar) | Operar sin conexión y reconciliar al reconectar | Agente IoT | C · Dispositivo | MVP v0.1 | Parcial |
| [UC-26](casos-de-uso/C-dispositivo-y-flota.md#uc-26--supervisar-la-salud-y-la-latencia-de-la-flota) | Supervisar la salud y la latencia de la flota | Administrador del *tenant* | C · Dispositivo | MVP v0.1 | Parcial |
| [UC-27](casos-de-uso/C-dispositivo-y-flota.md#uc-27--ejecutar-un-comando-remoto) | Ejecutar un comando remoto | Administrador del *tenant* | C · Dispositivo | MVP v0.1 | Parcial |
| [UC-28](casos-de-uso/C-dispositivo-y-flota.md#uc-28--actualizar-el-software-de-la-mesa) | Actualizar el software de la mesa | Administrador del *tenant* | C · Dispositivo | MVP v0.1 (instalador simulado) | Parcial |
| [UC-29](casos-de-uso/C-dispositivo-y-flota.md#uc-29--renovar-suspender-o-dar-de-baja-una-mesa) | Renovar, suspender o dar de baja una mesa | Administrador del *tenant* | C · Dispositivo | MVP v0.1 (revocación y baja) | Parcial |

### D · Gobierno y datos

Detalle: [casos-de-uso/D-gobierno-y-datos.md](casos-de-uso/D-gobierno-y-datos.md).

| ID | Nombre | Actor principal | Área | Prioridad | Estado |
|---|---|---|---|---|---|
| [UC-30](casos-de-uso/D-gobierno-y-datos.md#uc-30--administrar-los-roles-de-los-usuarios-del-tenant) | Administrar los roles de los usuarios del *tenant* | Administrador del *tenant* | D · Gobierno | MVP v0.1 (autorización por los roles del token) | Parcial |
| [UC-31](casos-de-uso/D-gobierno-y-datos.md#uc-31--recibir-verificar-e-indexar-un-registro-de-sesión) | Recibir, verificar e indexar un registro de sesión | Mesa (agente IoT) | D · Gobierno | MVP v0.1 | Implementado y probado |
| [UC-32](casos-de-uso/D-gobierno-y-datos.md#uc-32--consultar-las-sesiones-y-el-resumen-del-plan) | Consultar las sesiones y el resumen del plan | Cirujano | D · Gobierno | MVP v0.1 | Implementado y probado |
| [UC-33](casos-de-uso/D-gobierno-y-datos.md#uc-33--reproducir-y-verificar-una-sesión-grabada) | Reproducir y verificar una sesión grabada | Preparador de casos | D · Gobierno | MVP v0.1 | Implementado y probado |
| [UC-34](casos-de-uso/D-gobierno-y-datos.md#uc-34--consultar-y-verificar-la-auditoría) | Consultar y verificar la auditoría | Administrador del *tenant* | D · Gobierno | MVP v0.1 | Parcial |
| [UC-35](casos-de-uso/D-gobierno-y-datos.md#uc-35--eliminar-datos-y-aplicar-la-retención) | Eliminar datos y aplicar la retención | Administrador del *tenant* | D · Gobierno | MVP v0.1 (eliminación a petición) | Parcial |
| [UC-36](casos-de-uso/D-gobierno-y-datos.md#uc-36--administrar-las-claves-de-firma-del-tenant) | Administrar las claves de firma del *tenant* | Administrador del *tenant* | D · Gobierno | MVP v0.1 (registro y revocación) | Parcial |
| [UC-37](casos-de-uso/D-gobierno-y-datos.md#uc-37--dar-de-alta-y-de-baja-un-tenant) | Dar de alta y de baja un *tenant* | Administrador de la plataforma | D · Gobierno | MVP v0.1 (alta) | Implementado y probado |
| [UC-38](casos-de-uso/D-gobierno-y-datos.md#uc-38--extraer-los-datos-para-evaluar-las-hipótesis) | Extraer los datos para evaluar las hipótesis | Evaluador | D · Gobierno | Posterior (exportación consolidada) | Diseñado, no construido |

## 5. Funciones posteriores sin caso de uso propio

Estas funciones aparecieron en el análisis y quedan fuera de v0.1. No tienen identificador
porque todavía no están especificadas; se anotan para que no se den por incluidas.

| Función | Dónde se menciona | Por qué queda fuera |
|---|---|---|
| Segmentación de una imagen real en una malla | UC-02, UC-04 | Fuera de alcance de v0.1; el pipeline solo define la interfaz de la etapa |
| Controlador de una pantalla de campo de luz real y adaptador de un sensor de manos real | Bloque B, UC-22 | Requieren hardware y SDK de fabricantes |
| Uso intraoperatorio o con el estudio del propio paciente | — | Fuera de alcance del proyecto en esta etapa |
| Tarea guiada de puntería con dianas | UC-12, UC-38 | El contrato solo define las muestras de error de puntería como registros `metric`; la tarea guiada no está especificada |
| Cambio de herramienta por menú gestual o por voz | UC-13 | Decisión vinculante del proyecto: posterior |
| Puntero de observador | UC-18 | Decisión vinculante del proyecto: posterior |
| Más de dos alternativas, alternativas con nombre y comparación lado a lado | UC-16 | El contrato define dos ranuras de instantánea |
| Rehacer | UC-16 | El contrato solo define deshacer |
| Prueba de identidad del operador en la mesa | UC-10, UC-18 | Límite declarado del MVP |
| Repetir la confirmación de identidad del caso tras una parada o una inactividad prolongada | UC-17 (RC-16) | Propuesta clínica por validar |
| Selector de casos en la mesa | UC-10 (RC-17) | En v0.1 el caso de la sesión se fija en la configuración del runtime |
| Registro punto por punto de la lista de comprobación de la aprobación | UC-06 | En v0.1 se registra la decisión y la nota de alcance |
| Registro de plantillas con versiones en el plano de control | UC-01 | En v0.1 la plantilla viaja dentro del paquete |
| Renovación del certificado, suspensión temporal y borrado remoto de una mesa | UC-29 | No especificados en el contrato de v0.1 |
| Distribución de claves nuevas a mesas ya dadas de alta | UC-36 | El contrato no la cubre |
| Baja de un *tenant* | UC-37 | No automatizada |
| Retención automática por plazo; verificación periódica y anclaje externo de la auditoría | UC-34, UC-35 | En v0.1 son operaciones a petición |
| Resumen del plan en formato imprimible | UC-32 | En v0.1 es un documento JSON |
| Consola web de administración de la nube | Bloques A, C y D | En v0.1 el plano de control se usa por su API |

## 6. Trazabilidad

### 6.1 Rebanada MVP

El recorrido de la rebanada, paso a paso y con sus casos de uso, está en
[00, sección 5](00-contexto-y-alcance.md#5-la-rebanada-mvp-v01-el-escenario-de-referencia).
El diagrama de la sección 3.6 muestra el mismo camino como dependencias.

### 6.2 Hipótesis de riesgo

| Hipótesis | Casos de uso que producen o entregan los datos |
|---|---|
| H1 · Pantalla de campo de luz | Ninguno la mide. En v0.1 la escena se ve en el simulador (UC-11), con la geometría de cámaras multivista de `edge/crates/starkpel-lightfield`; la evaluación perceptiva exige la pantalla real y queda fuera del software. |
| H2 · Simulación en tiempo real con fidelidad suficiente | UC-14, UC-15 (carga de simulación); UC-17 (degradación por latencia); UC-26 (latencia por etapa de la flota); UC-33 (comparar modelos de tejido con las mismas entradas); UC-22, posterior (latencia hasta el fotón). |
| H3 · Precisión con gestos sin retorno háptico | UC-12, UC-14, UC-15, UC-16, UC-17 (lo que queda en el registro de sesión); UC-31 a UC-33 y UC-38 (cómo se obtiene). |
| H4 · Tiempo de preparación de un caso | UC-02 a UC-07 (cada transición queda fechada en la auditoría); UC-34 y UC-38 (cómo se obtiene). |
| H5 · El ensayo cambia el plan | UC-10 (plan previo), UC-12 (hallazgos), UC-16 (alternativas), UC-19 (plan final), UC-32 (resumen del plan). |
| H6 · Encaje regulatorio y de privacidad | No es medible por software. Lo hacen examinable UC-02, UC-06, UC-09, UC-30, UC-34 y UC-35. |

### 6.3 Flujos de excepción y de seguridad

Dónde está descrito cada uno de los fallos que el sistema debe tratar bien.

| Situación | Caso de uso |
|---|---|
| Paquete corrupto, firma inválida o clave desconocida | UC-04 (al registrar), UC-24 (al sincronizar), UC-21 (al arrancar) |
| Modelo no aprobado o aprobación invalidada por un paquete nuevo | UC-06, UC-07, UC-08 |
| La misma persona intenta subir y controlar la calidad | UC-05 |
| Boleto vencido, revocado, de otra mesa o de otro caso | UC-08, UC-10 |
| Reloj de la mesa no fiable | UC-10, UC-21, UC-25 |
| Caso equivocado | UC-10 |
| Caso retirado con sesiones o boletos en curso | UC-09, UC-24 |
| Pérdida de seguimiento de las manos | UC-17 (y sus efectos en UC-14 y UC-15) |
| Parada activada y periférico perdido | UC-17, UC-23 |
| Latencia fuera de presupuesto | UC-17 (en la mesa), UC-26 (en la flota) |
| Simulación inestable o incidente de integridad | UC-17 |
| Perforación o violación de un límite duro | UC-15 |
| Herramienta destructiva sin armar | UC-13, UC-15 |
| Mesa sin conexión | UC-25 (y UC-08, UC-09 para el riesgo residual de la revocación) |
| Apagado abrupto durante una sesión | UC-19, UC-25, UC-31 |
| Registro de sesión alterado o incompleto | UC-31, UC-33 |
| Actualización con sesión activa o actualización fallida | UC-28 |
| Mesa revocada o de otro *tenant* | UC-20, UC-29, UC-31 |
| Acceso entre *tenants* o con rol insuficiente | Excepciones comunes EC-1 a EC-3 (bloque A) |

### 6.4 Requisitos transversales

Algunos requisitos no pertenecen a un caso de uso concreto, sino a todos los de un componente o
de un bloque, y por eso no figuran en la lista de ningún caso:

| Requisito | A qué aplica |
|---|---|
| RNF-06 (un consumidor lento no frena el lazo) | Todo el bloque B |
| RNF-30, RNF-31 (disponibilidad y recuperación del plano de control) | Bloques A, C y D |
| RNF-78 (todo el sistema se puede usar y demostrar sin hardware) | Bloques B y C |
| RNF-65, RNF-67, RNF-68 (especificación de la API, compilación y pruebas, estructura del plano de control) | Construcción de todos los componentes |

## 7. Decisiones de conciliación

Estos documentos se redactaron a partir de tres análisis independientes (clínico, de nube, y de
borde e IoT) y de las decisiones vinculantes del proyecto (el «brief»). Donde los análisis se
contradecían entre sí o con el brief, se decidió como sigue. La regla fue siempre la misma:
gana el brief y, en formatos y protocolos, gana `contracts/`.

| Id | Tema | Decisión | Fundamento |
|---|---|---|---|
| D1 | Quién controla la calidad del modelo | Existe el rol `imaging_specialist`. El control de calidad lo hace un especialista en imagen o un preparador de casos, nunca la persona que subió el paquete. | El análisis clínico señalaba que el especialista en imagen no tenía rol. Lo resuelve el brief (9.1). |
| D2 | Retirada de un caso | Estado propio `withdrawn`, alcanzable desde `clinically_approved` y `published`, con motivo obligatorio. | El análisis de nube proponía archivar con un código de motivo. Gana el brief (9.2). |
| D3 | Nota de alcance de la aprobación | La nota (`scope_note`) se copia al boleto al emitirlo y la mesa la muestra al iniciar la sesión. Es texto informativo; lo que el software hace cumplir es la plantilla (`tools_enabled`, `rehearsal.allowed`). | El análisis de borde advirtió que la nota no tenía por dónde llegar a la mesa. Lo fija el contrato de documentos firmados. |
| D4 | Protección de las maniobras destructivas | Armado explícito de la herramienta, con desarmado automático. No hay confirmación en dos pasos por maniobra. Una perforación no se bloquea: produce un evento de riesgo que exige reconocimiento. | El análisis clínico proponía vista previa y confirmación en dos pasos. Gana el brief (9.3). |
| D5 | Formato del boleto de ensayo | Un boleto por mesa, con ventana de validez, caso, versión, hash y usuarios autorizados, dentro de un sobre firmado. No hay boletos «de revisión». | El análisis de nube proponía boletos con propósito y con varias mesas. Gana el contrato. |
| D6 | Revisión del modelo antes de aprobarlo | El control de calidad y la aprobación revisan el modelo en el simulador con un runtime en configuración de desarrollo, sin boleto. | Consecuencia de D5. **Supuesto**: el mecanismo propuesto está en [05, sección 8.2](05-arquitectura.md#82-iniciar-una-sesión-con-boleto-uc-10). |
| D7 | Catálogo de comandos remotos | Los cinco del MVP: `ping`, `sync_cases`, `run_self_test`, `collect_diagnostics` y `start_ota`. Ningún comando actúa sobre la sesión. | El análisis de nube incluía además reinicio remoto del runtime y purga de casos. Gana el brief (8.6). |
| D8 | Nombres de estados, etapas, eventos y motivos | Los de `contracts/`, sin sinónimos. | Los análisis no usaban siempre los mismos nombres para lo mismo. |
| D9 | Cómo llegan boletos y revocaciones a la mesa | Por la sombra deseada, como almacén completo. Una mesa sin conexión no conoce una revocación hasta reconectar: riesgo residual declarado, acotado con vigencias cortas. | Contrato de mensajería. |
| D10 | Deshacer, rehacer y alternativas | Solo deshacer; dos ranuras de instantánea (A y B). | El análisis clínico proponía rehacer, alternativas con nombre y comparación lado a lado. Gana el contrato; el resto es posterior. |
| D11 | Fase de la malla deformable | Una sola fase declarada (`rest_phase_index`). El modo función muestra siempre el movimiento grabado; no se recalcula tras una maniobra. | Brief (9.6). |
| D12 | Plan previo, plan final y resumen del plan | Formulario mínimo y omitible, con los campos del contrato. El resumen del plan lo deriva el plano de control a partir del registro de sesión subido; la mesa no lo calcula. | Brief (9.9) y diseño del plano de control. |
| D13 | Marcas del fantoma | Tres: anillo aórtico de referencia, zona de riesgo del tejido de conducción y región del aparato mitral. | El análisis clínico enumeraba más estructuras deseables. Gana el brief (9.10). |
| D14 | Observadores e identidad del operador | No se registra quién observa. El operador se elige en la consola entre los usuarios autorizados del boleto; no hay prueba de identidad. El puntero de observador es posterior. | Brief (9.4, 9.5 y 9.8). |
| D15 | Consolas | El plano de control no tiene consola web en v0.1: se usa por su API. La consola del facilitador pertenece a `simulator/`. | Estructura del repositorio fijada por el brief (5.3). |
| D16 | Naturaleza de la parada | Es una pausa de la interacción con falla segura. **No** es una parada de emergencia certificada. | Coinciden el análisis de borde y el brief; se anota para que ningún texto la presente de otro modo. |
| D17 | Sesión en curso cuando el boleto vence, se revoca o el caso se retira | La sesión ya iniciada no se interrumpe; no se puede iniciar otra. La copia local de un caso retirado se borra al terminar la sesión. | Contrato de documentos firmados y de mensajería. |
| D18 | Cifras de los análisis | Se conservan como «objetivo de diseño provisional» solo las que tienen método de verificación. Se omitieron las cifras de dimensionamiento (número de *tenants*, mesas o sesiones) y una estimación del tamaño del registro de sesión, por no tener entorno ni comando reproducibles. | Regla de veracidad del proyecto. |
| D19 | Técnico de campo | No tiene rol propio en v0.1. | Los roles los fija el brief (9.1). **Supuesto** de estos documentos sobre cómo actúa. |
| D20 | Paquete nuevo sobre un caso publicado | Un caso `published` no admite un paquete nuevo sin retirarlo antes. | **Supuesto** de estos documentos; el brief solo fija el camino desde `withdrawn`. [06, sección 4.1](06-modelo-de-dominio.md#41-caso) lo adopta; por confirmar en la matriz de permisos del plano de control. |

## 8. Puntos abiertos que estos documentos no resuelven

Los resuelve la documentación de arquitectura o una validación con usuarios. La columna de la
derecha indica dónde quedó cada uno; las resoluciones son **propuestas de diseño**, reunidas en
[12-supuestos-y-limites.md, sección 9](12-supuestos-y-limites.md#9-puntos-abiertos-de-los-documentos-01-y-02-que-esta-arquitectura-resuelve).

| Punto | Casos afectados | Dónde quedó |
|---|---|---|
| Mecanismo de autenticación de la mesa en sus peticiones HTTPS (descarga de paquetes y subida de registros) | UC-24, UC-31 | Propuesta: token de dispositivo de vida corta ([08, sección 2.3](08-iot-dispositivo-y-flota.md#23-autenticación-de-la-mesa-por-https)) |
| Vigencia del certificado de dispositivo y su renovación | UC-20, UC-29 | Propuesta: vigencia configurable, sin renovación automática en v0.1 ([08, sección 2.1](08-iot-dispositivo-y-flota.md#21-identidad)) |
| Distribución a las mesas de claves públicas nuevas o revocadas | UC-36 | En v0.1, repitiendo el alta ([08, sección 2.2](08-iot-dispositivo-y-flota.md#22-alta-uc-20)) |
| Aviso al operador cuando el boleto deja de valer o el caso se retira durante la sesión | UC-08, UC-09 | **Sigue abierto**: el contrato v1 no tiene un código de aviso para ello ([12, sección 11](12-supuestos-y-limites.md#11-preguntas-abiertas)) |
| Quién puede emitir boletos y quién puede publicar: matriz de permisos definitiva | UC-07, UC-08 | Propuesta de matriz en [09, sección 3](09-nube.md#3-superficie-de-la-api); la definitiva es la declarada en el código del plano de control |
| Si el plano de control mantiene un directorio de usuarios propio | UC-08, UC-30 | Propuesta: referencia mínima por `user_id`, sin nombres ([06, sección 2](06-modelo-de-dominio.md#2-entidades-del-contexto-de-gobierno)) |
| Validación clínica de todo el contenido clínico, de los supuestos SC-xx y de las reglas RC-xx | Todos los del bloque B; UC-05, UC-06 | **Sigue abierto**: requiere sesiones con cirujanos |
