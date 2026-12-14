# simulator — visor web y manos virtuales de STARKPEL

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

## Propósito

Visor web (WebGL2 con Three.js) del runtime de borde de STARKPEL y generador de **manos
virtuales** controladas con ratón y teclado. Sirve para desarrollar y probar el runtime sin
sensor de manos ni pantalla de campo de luz:

- se conecta al runtime por el protocolo WebSocket v1 (`contracts/specs/ws-protocol.md`),
  descarga el manifiesto y los blobs del caso por HTTP y dibuja la escena;
- envía `hand_frame` (26 articulaciones por mano, metros, marco de la mesa) y
  `peripheral_state` (embrague, paro, auxiliar, enlace) simulados;
- ofrece la consola del facilitador, una paleta de órdenes, un reproductor de guiones de
  entrada y una vista previa geométrica del mosaico multivista;
- incluye un **runtime simulado** (`tools/mock-runtime`, Node) para desarrollo y pruebas.

El visor no decide nada clínico ni de seguridad: el runtime es la autoridad (supervisor,
armado, riesgos). El visor solo muestra su estado y envía entradas y órdenes.

## Arquitectura

```mermaid
flowchart LR
  subgraph Navegador
    UI[Paneles DOM<br/>HUD, consola, paleta, guion] --> APP[app.ts]
    IN[controls.ts<br/>teclado y ratón] --> VH[VirtualHands]
    VH --> APP
    SP[CompiledScript<br/>guion de entrada] --> APP
    APP --> CONN[RuntimeConnection<br/>WS, reconexión, ping]
    CONN --> STORE[SceneStore<br/>estados, SPK1]
    STORE --> VIEW[SceneView Three.js]
    APP --> LOADER[loadCase<br/>manifiesto y blobs]
    LOADER --> VIEW
    VIEW --> QUILT[QuiltPreview<br/>vistas del view_set]
  end
  CONN <-->|/ws/v1| RT[(runtime de borde<br/>o tools/mock-runtime)]
  LOADER -->|GET /api/v1/case/...| RT
```

| Carpeta | Contenido |
|---|---|
| `src/protocol/` | Tipos del protocolo, JSON estricto (claves duplicadas, BOM, UTF-8), decodificador binario SPK1, constructores de mensajes y órdenes, comprobaciones estructurales de `hello`, `scene_state` y `latency_report` (`guards.ts`). |
| `src/net/` | Cliente WebSocket: saludo, ping/pong y RTT, vigilancia de silencio, reconexión con espera exponencial y fluctuación. |
| `src/state/` | Almacén de escena: descarta estados atrasados y tramas binarias incoherentes (comprobaciones 1–9, con 8 y 9 diferidas hasta el primer `scene_state`). |
| `src/case/` | Lectura del manifiesto y blobs con comprobación de tamaños, forma, tipo y SHA-256; interpolación de fases. |
| `src/hands/` | Modelo de mano (de `contracts/vectors/hand-poses.json`), manos virtuales y reproductor de guiones (`input-script`). |
| `src/render/` | Escena Three.js y vista previa del mosaico. |
| `src/input/` | Mapeo de teclado y ratón. |
| `src/ui/` | Textos en español (por defecto) e inglés; filas del periférico e indicador de herramienta (`hud.ts`). |
| `tools/mock-runtime/` | Runtime simulado: HTTP, WebSocket, escena analítica mínima, paquete de caso en memoria. |
| `tools/contracts.ts` | Carga de los esquemas de `contracts/` en ajv (Draft 2020-12). |
| `tools/check-runtime.ts` | Comprobación de conformidad de un runtime en marcha (`pnpm check-runtime`). |

## Cómo construir y probar

Requisitos: Node 22 (≥ 22.18, ejecuta TypeScript sin compilar) y pnpm 10.

```sh
pnpm install --frozen-lockfile
pnpm test        # pruebas unitarias (Vitest)
pnpm e2e         # construye dist/ y ejecuta las pruebas de navegador contra el mock
pnpm build       # comprobación de tipos estricta + sitio estático en dist/
pnpm typecheck   # solo tipos
pnpm check-runtime --url http://127.0.0.1:8765      # conformidad de un runtime en marcha (ver abajo)
```

No hay linter configurado; `pnpm lint` no existe.

Las pruebas de navegador usan la biblioteca `playwright` (versión fijada 1.63.0) con Vitest como
ejecutor y Chromium con WebGL por software (`--use-gl=angle --use-angle=swiftshader
--enable-unsafe-swiftshader --ignore-gpu-blocklist`). No ejecute `playwright install`: el
navegador se toma de `PLAYWRIGHT_BROWSERS_PATH` o de `STARKPEL_CHROMIUM_PATH`. Las capturas
de pantalla quedan en `test-results/` (no versionado).

### Variables de entorno

| Variable | Uso | Por defecto |
|---|---|---|
| `STARKPEL_RUNTIME_URL` | Destino del proxy de `pnpm dev` y `pnpm preview` para `/ws/v1`, `/api/v1` y `/healthz`. | `http://127.0.0.1:8765` |
| `STARKPEL_CONTRACTS_DIR` | Carpeta de contratos para el mock y las pruebas. | `../contracts` |
| `STARKPEL_CHROMIUM_PATH` | Ejecutable de Chromium para `pnpm e2e` (por ejemplo `/opt/pw-browsers/chromium`). | el de Playwright |
| `PLAYWRIGHT_BROWSERS_PATH` | Variable estándar de Playwright con los navegadores ya instalados. | — |

Parámetros de URL del visor: `?hand_rate=60` (tasa de `hand_frame` en Hz, 1–200),
`?lang=en` (idioma inicial), `?role=observer` (pide el rol de observador).

## Arranque con el runtime simulado

```sh
pnpm demo                          # construye dist/ y sirve visor y mock en http://127.0.0.1:8765/
# o, con recarga en caliente:
pnpm mock                          # mock en 127.0.0.1:8765
pnpm dev                           # visor en http://localhost:5173 (proxy al mock)
```

Opciones del mock: `--port N` (0 = libre), `--host H`, `--static DIR`, `--view-set FICHERO`
(validado contra `view-set-description`), `--no-hand-frames` (el runtime no acepta manos y el
visor desactiva las manos virtuales).

## Arranque con el runtime real

El runtime real no envía cabeceras CORS, así que el visor usa siempre rutas del mismo origen
y el proxy de Vite las reenvía al runtime.

```sh
# 1. Paquete de referencia firmado (clave efímera), desde la raíz del repositorio:
cloud/pipeline/scripts/make_reference_bundle.sh /tmp/starkpel-ref
# 2. Runtime con la configuración de desarrollo para el simulador web:
cd edge && cargo build --release
target/release/starkpel-edge run --config config/dev-web-simulator.toml \
    --bundle /tmp/starkpel-ref/bundle --pubkey /tmp/starkpel-ref/public_key.json
# 3. Visor:
cd simulator && STARKPEL_RUNTIME_URL=http://127.0.0.1:8765 pnpm dev
# o el sitio construido: pnpm build && STARKPEL_RUNTIME_URL=http://127.0.0.1:8765 pnpm preview
```

Usuarios de desarrollo de esa configuración: `operator-1` y `operator-2` (sin permiso de ensayo).
Flujo típico: confirmar identidad del caso → fijar operador → iniciar sesión → modo ensayo →
herramienta → embrague (Espacio) mientras se mueve la mano.

Prueba manual **en este contenedor** (sitio construido con `vite preview`, Chromium sin cabeza
de Playwright con SwiftShader, binario real con la configuración anterior copiada con puerto
efímero): cero errores de consola; diálogo de identidad con firma verificada y «Fantoma
sintético»; la barra superior pasa de «Herramienta: resecar — desarmada» a «… — ARMADA»; el
HUD muestra el periférico que declara el runtime; el modelo se dibuja; 491 tramas binarias
aceptadas y 0 descartadas; tras `end_session` el diálogo de identidad vuelve a abrirse. Al
activar el mosaico, un bloqueo del hilo principal con SwiftShader superó los 100 ms de
`peripheral_timeout_ms`: el runtime declaró `peripheral_lost`, desarmó la herramienta y paró, y
la barra superior y el HUD lo mostraron (véase «Límites»).

### Comprobación de conformidad contra un runtime en marcha

`pnpm check-runtime --url http://HOST:PUERTO` (`tools/check-runtime.ts`) se conecta como
`controller` con los mismos constructores de mensajes y el mismo decodificador SPK1 que el visor:
envía `peripheral_state` y `hand_frame` como el visor, emite 36 órdenes que cubren los 16 nombres
de `runtime-command`, valida con ajv cada mensaje de texto del servidor contra
`ws-server-message` y el `view_set` contra `view-set-description`, y termina con código 1 ante
cualquier `error` del servidor, fallo de esquema, hueco de `seq`, trama binaria descartada u orden
sin su `command_result`. Inicia y cierra una sesión en ese runtime, así que solo debe usarse con
una configuración de desarrollo (sin boleto). No forma parte de `pnpm test` porque necesita el
binario de Rust en marcha.

Resultado **medido en este contenedor** contra el binario real
(`edge/target/release/starkpel-edge`, configuración `dev-web-simulator.toml` copiada con puerto
efímero y rutas temporales, paquete de referencia firmado generado por el pipeline): 36 órdenes
con su `command_result` (aplicadas o rechazadas con el motivo que fija la tabla del contrato,
p. ej. `acknowledge_risk` sin riesgos → `unknown_risk`), 0 errores del servidor, 0 fallos de
esquema en `hello`, `scene_state`, `event`, `pong` y `latency_report`, 0 huecos de `seq`,
entre 21 y 23 tramas binarias aceptadas según la ejecución y 0 descartadas; la parada enviada
aparece en `scene_state.peripheral` y, al dejar de enviar `peripheral_state`, el runtime declara
el periférico perdido. El mismo comando
contra `pnpm mock` también termina sin fallos.

## Controles

La vista 3D debe tener el foco (clic o Tab) para que el teclado actúe sobre las manos; las
teclas no actúan mientras el foco está en un botón, campo o diálogo. La única excepción es
**soltar** el embrague (`Espacio`/`C`) o el auxiliar (`A`): se atiende siempre, tenga el foco quien
lo tenga y con cualquier modificador pulsado, para que una entrada mantenida nunca quede pulsada
porque la tecla se soltó con el foco en otro sitio.

| Entrada | Acción |
|---|---|
| Ratón: mover | Mueve la mano activa sobre el plano horizontal de trabajo |
| Ratón: botón izquierdo (mantener) | Pinza |
| Ratón: rueda | Sube o baja el plano de trabajo (5 mm por paso) |
| Mayús + rueda | Zoom de la cámara |
| Ratón: botón derecho / central (arrastrar) | Orbitar / desplazar la cámara |
| `1` – `5` | Pose de la mano activa: abierta, pinza, puño, señalar, plana (transición suave de 150 ms) |
| `M` | Cambia la mano que mueve el ratón (derecha / izquierda) |
| `L` | Muestra u oculta la mano izquierda |
| `Espacio` o `C` (mantener) | Embrague |
| `S` | Paro (alterna) |
| `A` (mantener) | Pedal auxiliar (el runtime distingue pulsación corta y larga) |
| `K` | Simula pérdida o recuperación del enlace del periférico |
| Flechas (`Mayús`: 2 cm) | Mueve la mano activa 5 mm en el plano |
| `RePág` / `AvPág` | Sube o baja el plano de trabajo |
| `?` o `H` | Ayuda |

Al perder el foco la ventana o al ocultarse la pestaña, se sueltan embrague, auxiliar y pinza.
Un periférico con el enlace caído se envía como `stop_asserted = true` y el resto en `false`.

## Interfaz

- **Barra superior** (siempre visible, fuera del panel lateral desplazable): rótulo permanente
  «Prototipo de investigación — no usar para decisiones clínicas», «Fantoma sintético» si
  `hello.case.synthetic`, aviso de firma no verificada, **indicador permanente de herramienta y
  armado** (`#tool-indicator`: «Herramienta: resecar — desarmada» con borde ámbar, «… — ARMADA»
  en rojo con pulso; sin `scene_state` dice que no hay estado del runtime), estado de conexión e
  idioma. Herramienta y armado salen solo de `scene_state.tool` y `scene_state.tool_armed`.
- **Aviso de desconexión** visible mientras no hay conexión, con la cuenta atrás del siguiente
  reintento; la reconexión es automática (espera exponencial de 250 ms a 8 s con fluctuación
  del 20 %).
- **Confirmación de identidad del caso**: diálogo con título, identificador, versión, SHA-256 del
  manifiesto y estado de la firma; se abre sola antes de la sesión (una vez por arranque del
  runtime y caso, y **de nuevo tras cada fin de sesión**, porque `end_session` borra la
  confirmación) y puede reabrirse desde la consola. Envía `confirm_case_identity`.
- **Caso dibujado**: si el runtime anuncia otro caso (otro `manifest_sha256`), la geometría
  anterior se retira antes de descargar la nueva; si la descarga falla, no queda ningún caso
  dibujado (nunca la anatomía de un caso bajo la identidad de otro).
- **Estado (HUD)**: supervisor y motivos, modo, herramienta y armado, interacción, **periférico
  efectivo según el runtime** (`scene_state.peripheral`: enlace, embrague, parada, auxiliar, tras
  su regla de falla segura y su tiempo de espera) y, en una fila aparte, lo que envía esta página;
  RTT, latencias que informa el runtime (`latency_report`), tick y cuadro, fase, simulación,
  volumen retirado, contadores de estados recibidos y descartados, mensajes no procesados (si
  los hay), sesión, operador, grabación, avisos y riesgos pendientes (con botón de
  reconocimiento).
- **Consola del facilitador**: operador, iniciar y terminar sesión, armar y desarmar, formularios
  de plan inicial y final (con «Omitir»).
- **Órdenes**: herramienta, modo, reproducción (play/pausa, fase, velocidad), deshacer,
  restablecer (vista, ensayo, todo), instantáneas A/B, grabación con etiqueta.
- **Guion de entrada**: ejemplos de `contracts/examples/valid/input-script/` o un archivo JSON;
  mientras se reproduce, las entradas manuales quedan suspendidas.
- **Vista previa multivista**: mosaico con una vista por cámara de
  `hello.data.display.view_set` y selector de ángulo del observador. *Es una vista previa
  geométrica: no emula la óptica de ninguna pantalla.*
- **Escena 3D**: mesa y volumen de trabajo, superficies animadas por fase, malla de la región
  simulada (en modo ensayo con sesión activa, sustituye a las superficies de
  `replaces_surfaces`), marcas de riesgo con su margen, medidas y anotaciones con etiquetas,
  resaltado de la marca cuando el runtime avisa de proximidad o riesgo, plano de corte real,
  `model_transform`, manos que devuelve el runtime (sólidas) y manos virtuales locales
  (translúcidas).

## Decisiones

1. **Mismo origen y proxy**: el runtime real no emite CORS; `pnpm dev`/`pnpm preview` reenvían
   `/ws/v1`, `/api/v1` y `/healthz`. El mock sirve también `dist/`, así que las pruebas de
   navegador son de mismo origen.
2. **El runtime es la autoridad**: el visor no anticipa rechazos de órdenes; envía la orden y
   muestra el `command_result`. Solo desactiva los botones de órdenes sin rol de control, y
   armar/desarmar según la herramienta y el armado actuales.
3. **Interpolación de fases en CPU** (`src/case/phase.ts`): exacta en las fases clave y
   periódica. La fase se extrapola localmente entre `scene_state` (como máximo 200 ms).
4. **Malla simulada** solo con un par coherente posiciones/topología de la misma versión.
5. **Plano de corte** con `clippingPlanes` de Three.js: oculta `dot(p − point, normal) < 0`,
   el mismo convenio que el contrato.
6. **Manos**: la mano izquierda es el reflejo `x → −x` de la derecha canónica. En transiciones
   interactivas se mezclan direcciones de hueso (longitudes estables); el reproductor de guiones
   usa la mezcla lineal del contrato, con la misma semántica que `starkpel-core`
   (`input_script.rs`).
7. **Mosaico**: cámaras con las matrices exactas del `view_set`; una proyección `zero_to_one`
   se convierte a `−1..1` con `z' = 2z − w`. La zona del observador `i` corresponde a la vista
   `i` (la vista 0 es la de desplazamiento más negativo). El mosaico se dibuja reducido (como
   máximo 640 px de ancho).
8. **Temporizadores**: `hand_frame` a tasa fija configurable (60 Hz por defecto) con
   `frame_id` estrictamente creciente durante toda la vida de la página; `peripheral_state` al
   cambiar y repetido cada `peripheral_timeout_ms / 5`.
9. **Guiones y periférico** (`specs/input-script.md`, sección 4): al empezar un guion el periférico
   pasa al estado inicial del contrato (conectado, embrague, parada y auxiliar sueltos), como en
   el adaptador del runtime, aunque la parada local estuviera activa; al terminar, conserva su
   último estado.
10. **Aviso de tamaño de Vite**: `chunkSizeWarningLimit` está en 1200 kB porque Three.js ocupa
    la mayor parte de los 664 kB del único fragmento; no se divide el código.
11. **Comprobaciones estructurales de lo que llega del servidor** (`src/protocol/guards.ts`): el
    navegador no lleva ajv ni los esquemas; antes de usar un `hello`, `scene_state` o
    `latency_report` se comprueban exactamente los campos que el visor lee. Un `hello` inutilizable
    se trata como saludo fallido (reconexión); un `scene_state` o `latency_report` que no cumple se
    descarta, se cuenta en el HUD y se anota en «Eventos», y se sigue dibujando el último estado
    válido. Una excepción en un cuadro tampoco detiene el bucle de dibujo.
12. **Runtime simulado**: valida con ajv todo lo que recibe y guarda el resultado para las
    pruebas. Su escena es analítica (oscilación del bloque, arrastre gaussiano con retraer,
    retirada de tetraedros con resecar/incidir armadas, riesgo al tocar la esfera de límite
    duro). Las cifras de su `latency_report` miden el propio mock, no el runtime real.

## Pruebas

| Prueba | Qué cubre |
|---|---|
| `test/unit/binary.test.ts` | Decodificador SPK1 contra `contracts/vectors/ws-binary-frames.json` (válidos e inválidos, acción esperada). |
| `test/unit/messages.test.ts` | Validación ajv de `hello`, `ping`, las 16 órdenes y las variantes de `peripheral_state` contra `ws-client-message`. |
| `test/unit/hands.test.ts` | 26 articulaciones, metros, longitudes de hueso estables, mano izquierda por reflexión, mezclas, `hand_frame` válido, guiones válidos e inválidos, reglas de interpolación. |
| `test/unit/case.test.ts` | Manifiesto del mock contra `case-manifest`, blobs con tamaños, formas, tipos y hashes erróneos (errores controlados), interpolación de fases exacta y periódica. |
| `test/unit/connection.test.ts` | Reconexión con espera exponencial (temporizadores simulados), saludo y silencio, RTT, mensajes inválidos, almacén de escena. |
| `test/unit/strict-json.test.ts` | JSON estricto: claves duplicadas (incluidas las escapadas), BOM, UTF-8 inválido. |
| `test/unit/mock-runtime.test.ts` | Sesión completa contra el mock por WebSocket real; **todo mensaje enviado por el mock valida contra `ws-server-message`** y el `view_set` enviado valida contra `view-set-description`; errores de protocolo; HTTP. |
| `test/unit/quilt.test.ts` | Rectángulos del mosaico (regla 5 de la sección 9), conversión de profundidad, zonas del observador. |
| `test/unit/i18n.test.ts` | Mismas claves y marcadores en español e inglés; rótulos obligatorios. |
| `test/unit/hud.test.ts` | Las filas del periférico muestran `scene_state.peripheral` y no lo que envía la página; indicador de herramienta y armado (también sin estado y en inglés). |
| `test/unit/guards.test.ts` | Las comprobaciones estructurales aceptan todos los ejemplos válidos del contrato y rechazan mensajes rotos en los campos que el visor usa. |
| `test/unit/controls.test.ts` | Soltar embrague o auxiliar con el foco en un botón, con modificadores o con un guion en marcha libera la entrada; un botón enfocado no pulsa nada. |
| `test/e2e/viewer.test.ts` | Navegador contra el mock: conexión y estado, rótulo de prototipo, indicador de herramienta, «Fantoma sintético» y confirmación de identidad; lienzo no vacío **y modelo del caso dibujado** (los píxeles de su rectángulo cambian al ocultarlo; con solo mesa y rejilla la prueba falla); ratón con embrague → `hand_frame` y `peripheral_state` válidos; orden de la paleta recibida; guion de ejemplo reproducido; mosaico con N baldosas distintas que **dibujan el modelo** en cada una; flujo de consola (identidad, operador, sesión, ensayo, resecar desarmada → ARMADA en la barra superior → desarmada), HUD con el periférico perdido que declara el runtime aunque la página envíe «conectado», identidad otra vez tras `end_session`; plano de corte ya activo al terminar de cargar el caso (todos los materiales recortados y el dibujo cambia al quitarlo); caso anunciado distinto que no carga → no queda caso dibujado; `scene_state` malformado descartado y contado sin detener el dibujo; corte del servidor → aviso y recuperación; cero errores de consola. |

## Cifras

Todas **medidas en este contenedor** (`nproc` = 4, CPU «Intel(R) Xeon(R) Processor»), salvo
que se diga otra cosa:

| Cifra | Valor | Comando |
|---|---|---|
| Pruebas unitarias | 103 pruebas en 12 archivos, unos 1,5 s | `pnpm test` |
| Pruebas de navegador | 11 pruebas, unos 40 s (incluida la construcción previa, menos de 1 s) | `pnpm e2e` |
| Tamaño del JavaScript construido | 664 kB (172 kB con gzip) | `pnpm build` |
| Conformidad contra el runtime real | 36 órdenes, 0 errores, 0 fallos de esquema, 0 tramas descartadas, unos 2 s | `pnpm check-runtime --url …` con el binario arrancado como en «Comprobación de conformidad» |
| RTT WebSocket y `ingress_to_frame_emit` p95 contra el runtime real | 2,1 ms y 10,09 ms en una lectura del HUD (una lectura anterior dio 7,5 ms y 9,31 ms), visor en SwiftShader en el mismo contenedor; durante la prueba el runtime informó `degraded` con `latency_budget_exceeded` | prueba manual descrita en «Arranque con el runtime real» |

Los objetivos de latencia que muestra el mock en `latency_report.targets` (10 ms y 80 ms p95)
son **objetivos de diseño provisionales** del proyecto, no mediciones.

## Interpretaciones de contratos

- Antes del `hello`, un texto que no es JSON estricto recibe `invalid_json` (no fatal) en el mock
  y la conexión sigue esperando el saludo; un JSON válido de otro tipo recibe `hello_required`
  (fatal). El contrato solo nombra el segundo caso.
- La zona del observador `i` (`observer_zone_edges_rad[i]..[i+1]`) se asocia a la vista `i`; el
  contrato lo implica (vista 0 la más negativa, bordes no decrecientes) pero no lo dice.
- `scene_state.input_ref.t_capture_ns` está en el reloj del runtime, que el visor no puede
  comparar con el suyo: el HUD muestra el `frame_id` aplicado frente al último enviado en lugar
  de una latencia.
- «Más de 240 `hand_frame` por segundo de forma sostenida»: el mock lo aplica como más de 480 en
  una ventana deslizante de 1 s.

## Límites / no implementado

- **No hay seguimiento de manos por cámara**: las manos son virtuales (ratón, teclado o guion).
  La orientación de la mano virtual es fija (cuaternión identidad).
- **No se emula la óptica de ninguna pantalla de campo de luz**: el mosaico es una vista previa
  geométrica de las cámaras descritas por el runtime.
- El runtime simulado no simula tejido ni ejecuta la escena del runtime real; no firma el
  paquete (`signature_verified = false`) y no escribe registro de sesión: `record_count` y
  `last_record_sha256` de su `end_session` son valores de prueba, no un registro real.
- Los temporizadores del visor corren en el hilo principal (no hay Worker para los envíos
  periódicos). Con renderizado por software (SwiftShader) los bloqueos del hilo pueden superar
  `peripheral_timeout_ms` (100 ms en el runtime real); en la prueba manual contra el runtime real
  se observaron transiciones `peripheral_lost` → `stopped` con la herramienta desarmada por este
  motivo (el runtime actúa como debe, a prueba de fallos, y el HUD y la barra superior lo
  muestran). Las pruebas de navegador configuran el mock con 1000 ms.
- El navegador no valida los mensajes del servidor contra los esquemas JSON: solo comprueba la
  estructura de los campos que lee (`src/protocol/guards.ts`). La validación completa con ajv la
  hacen las pruebas, el runtime simulado y `pnpm check-runtime`.
- Las pruebas de píxeles que comprueban que el modelo del caso se dibuja usan ganchos de
  depuración de la página (`window.__starkpelDebug`: rectángulo proyectado del modelo y
  ocultarlo); no comparan con imágenes de referencia.
- `pnpm check-runtime` no forma parte de `pnpm test` (necesita el binario de Rust arrancado) y no
  comprueba las órdenes con boleto de confirmación ni la reproducción de guiones en el runtime.
- Mientras el runtime está caído, Chromium escribe en la consola «WebSocket connection to … failed»
  por cada reintento. Esos mensajes los genera el navegador y no pueden suprimirse desde la
  página; la prueba de corte solo los admite dentro de la ventana del corte y con ese texto.
- La reproducción de guiones en el navegador usa temporizadores del navegador: no es determinista
  como la ejecución sin cabeza del runtime.
- El visor no mide la latencia movimiento → fotón; solo muestra el RTT y lo que informa el runtime.
- El contenido del lienzo 3D no es accesible para lectores de pantalla más allá del HUD textual.
- Las pruebas de navegador solo usan Chromium.
