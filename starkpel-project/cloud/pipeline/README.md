# starkpel-pipeline

> **Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.**

Herramienta de línea de órdenes (`starkpel-pipeline`, paquete Python `starkpel_pipeline`) que
produce los paquetes de caso que consumen el borde y la nube:

- **`phantom`**: genera el fantoma sintético 4D de un ventrículo izquierdo con hipertrofia septal
  basal (UC-03; el MVP solo admite casos sintéticos o de biblioteca, RNF-29). Todos sus valores
  por defecto son **ilustrativos y sin fuente clínica**.
- **`deidentify`**: desidentifica objetos DICOM dentro de la institución con un **subconjunto
  declarado** del perfil básico de confidencialidad de DICOM y emite el informe y la constancia
  (UC-02, RNF-22, RNF-24, RNF-26). **No garantiza la anonimización.**
- **`segment`**: **no implementado** (véase «Límites / no implementado»).
- **`bundle`**: firma un borrador en un paquete de caso v1 (UC-04).
- **`verify`**: verificación independiente y completa de un paquete (los nueve pasos de
  `contracts/specs/case-bundle.md`).
- **`keys generate`**: par de claves Ed25519 para firmar paquetes.

Los contratos de `contracts/` son la fuente de verdad (esquema `case-manifest`, `deid-attestation`,
`procedure-template`; especificaciones `case-bundle.md`, `signed-documents.md`,
`coordinate-frames.md`). Este componente no los modifica: los lee en tiempo de ejecución.

## Flujo

```mermaid
flowchart LR
    subgraph Institucion["Dentro de la institución"]
        S[(Serie DICOM)] --> D[deidentify]
        D --> R[deid-report.json<br/>se queda dentro]
        D --> A[deid-attestation.json]
        D --> O[(DICOM desidentificados)]
        O -. no implementado .-> G[segment]
    end
    P[phantom] --> B[borrador sin firmar<br/>bundle-draft.json + blobs/]
    G -. no implementado .-> B
    K[keys generate] --> KP[clave privada 0600<br/>fuera del repositorio]
    B --> BU[bundle]
    KP --> BU
    BU --> PB[paquete firmado<br/>manifest.json + manifest.sig + blobs/]
    PB --> V[verify]
    PB --> E[borde: starkpel-scene]
```

## Construir y probar

Requisitos: Python 3.13 y `uv`. Desde `cloud/pipeline/`:

```sh
uv venv .venv
uv pip install --python .venv/bin/python -e ".[dev]"
.venv/bin/python -m pytest          # pruebas (sin red, sin puertos, datos en directorios temporales)
.venv/bin/ruff check .              # lint
.venv/bin/mypy                      # tipos (modo estricto sobre src/)
```

Las claves, los borradores, los paquetes y los objetos DICOM de las pruebas se generan al
ejecutarlas, en directorios temporales. El repositorio no contiene claves privadas ni archivos
DICOM.

Los contratos se localizan buscando `contracts/jsonschema/case-manifest.schema.json` en los
directorios superiores al paquete instalado (instalación editable dentro del repositorio). Fuera
del repositorio hay que indicar el directorio con la variable `STARKPEL_CONTRACTS_DIR`.

### Paquete de referencia y prueba cruzada con Rust

```sh
scripts/make_reference_bundle.sh /ruta/fuera/del/repo/ref
```

Genera `ref/bundle/` (fantoma con parámetros por defecto, `created_at` fijo
`2026-01-15T14:30:00Z`), `ref/public_key.json` y `ref/public_key.hex`. La clave de firma es
efímera: se crea en un directorio temporal (`mktemp -d`) y se borra al terminar. Usa
`$PYTHON` si está definido; si no, `.venv/bin/python`. Entre dos ejecuciones el manifiesto solo
difiere en `signing.key_id` (clave nueva cada vez). El script imprime la orden de la prueba
cruzada del borde (RNF-64), que se ejecuta desde `edge/`:

```sh
STARKPEL_PIPELINE_BUNDLE=/ruta/ref/bundle \
STARKPEL_PIPELINE_PUBLIC_KEY_HEX=$(cat /ruta/ref/public_key.hex) \
cargo test -p starkpel-scene --test pipeline_bundle
```

## Uso

```sh
# Claves (se niega a escribir dentro de un árbol de trabajo git; nunca sobrescribe)
starkpel-pipeline keys generate --out ~/.local/share/starkpel/keys

# Fantoma -> borrador sin firmar -> paquete firmado -> verificación
starkpel-pipeline phantom --out /tmp/caso/draft
starkpel-pipeline bundle --in /tmp/caso/draft --key ~/.local/share/starkpel/keys/bundle_signing.key \
    --out /tmp/caso/bundle
starkpel-pipeline verify --bundle /tmp/caso/bundle \
    --pubkey ~/.local/share/starkpel/keys/bundle_signing.pub.json [--expect-manifest-sha256 HEX] [--json]

# Desidentificación (dentro de la institución)
starkpel-pipeline deidentify --in /datos/serie --out /datos/salida --secret-file /secreto/local.bin \
    [--dates shift|remove] [--require-burned-in-attribute] [--allow-sop-class UID] [--allow-modality CÓDIGO]

starkpel-pipeline phantom --list-parameters     # tabla de parámetros (la de este README)
starkpel-pipeline deidentify --list-rules       # tabla de atributos (la de este README)
```

Códigos de salida: `0` correcto; `1` fallo (verificación fallida, entrada rechazada, ningún objeto
aceptado en `deidentify`, error de E/S); `2` uso incorrecto; `3` etapa no implementada
(`segment`). Los errores esperados se imprimen como `error: ...` sin traza.

Los directorios de salida no deben existir o deben estar vacíos. `phantom`, `deidentify` y
`bundle` escriben primero en un directorio temporal hermano (`.<nombre>.partial-<hex>`) y lo
renombran al terminar: si algo falla no queda salida parcial. `keys generate` no usa ese
mecanismo: crea cada archivo con creación exclusiva (nunca sobrescribe) y, si falla a mitad,
puede dejar los archivos ya creados.

## Fantoma sintético (`phantom`)

### Modelo

- Superficie de referencia: elipsoide de revolución alrededor del eje largo (+Y, del ápex a la
  base) truncado por el plano basal. El endocardio es la referencia desplazada hacia la cavidad
  por el abultamiento septal (coseno elevado en acimut y a lo largo del eje, centrado bajo la
  base); la superficie externa es la referencia desplazada hacia fuera el grosor de pared. En el
  septo, la superficie externa representa la cara derecha del septo (simplificación declarada,
  brief 9.10): no hay ventrículo derecho.
- Movimiento: la superficie media de la pared se deforma con una transformación afín
  `diag(r, l, r)` respecto al plano basal (que no se mueve). La activación es un coseno elevado
  periódico con máximo en `end_systole_fraction`. `l = 1 − longitudinal_shortening · a(t)` y `r`
  se resuelve por bisección (64 iteraciones fijas) para que el volumen de la cavidad sea
  exactamente `V_td · (1 − ejection_fraction · a(t))`.
- Engrosamiento: el grosor local se divide por la razón de áreas de la superficie media
  (fórmula de Nanson), lo que conserva el volumen de pared a primer orden (grosor × área). Queda
  el término de curvatura de la fórmula de superficies paralelas (∫K·h³/12) y la discretización.
- Topología constante en todas las fases: anillos estructurados con un vértice de ápex. Malla
  tetraédrica en reposo (una sola fase, `rest_phase_index = 0`, telediástole; supuesto a validar,
  brief 9.6) en una rejilla circunferencial × longitudinal × transmural: cada hexaedro en 6
  tetraedros (descomposición de Kuhn con diagonales coincidentes, también en la costura
  circunferencial) y cada prisma del ápex en 3. Nodos fijos: el anillo basal completo.
- Hitos (sintéticos e ilustrativos, `origin: synthetic`, `demo_value: true`):
  `aortic_annulus_ref` (polilínea cerrada en el plano basal, `reference`/`advisory`),
  `conduction_zone` (polilínea 1 mm bajo el endocardio septal, `risk_structure`/`advisory`,
  margen 3 mm) y `mitral_apparatus` (esfera de 8 mm, `risk_structure`/`hard_limit`, margen 2 mm).
  Las posiciones y el radio de la esfera se dan para los valores por defecto (radio de cavidad
  24 mm, semieje largo 60 mm) y se escalan con esos dos parámetros (radial y longitudinal), de
  modo que con otra geometría los hitos siguen dentro de la caja del modelo y la esfera mitral
  dentro de la cavidad (comprobado en las pruebas con geometrías pequeña y grande).
- Validez geométrica: una fase se rechaza si algún vértice del endocardio queda a menos del 5 %
  del radio de su anillo en el elipsoide de referencia (medido hacia el eje largo en su propio
  acimut) o si algún triángulo se invierte o degenera respecto a la fase de reposo; el mensaje
  de error nombra la fase. El umbral es relativo para no rechazar geometrías pequeñas válidas
  (los anillos junto al ápex están cerca del eje por construcción).
- Plantilla de procedimiento `septal_myectomy` con vistas, pasos y medidas (incluida la distancia
  a `conduction_zone` y a `mitral_apparatus`); `min_residual_thickness_mm = 8.0` con
  `demo_values: true`.
- Material: marcador sin validar (`validated: false`), derivado de la densidad y dos rigideces
  ilustrativas.
- Manifiesto: `synthetic: true`, `source.kind: synthetic_phantom`, `deid_attestation: null`,
  unidades en metros, marco del modelo de `coordinate-frames.md`, caja aproximadamente centrada
  en el origen.
- Determinismo: mismos parámetros ⇒ mismos bytes del borrador (incluido `case_id`, derivado por
  SHA-256 de los parámetros como UUID versión 8). `created_at` lo fija `bundle`, no `phantom`.

El borrador (`bundle-draft.json` + `blobs/`) es un formato interno de este componente: el
manifiesto sin `created_at`, `blobs` ni `signing`, la forma y el tipo de cada blob, y los
parámetros del generador con un resumen medido. `phantom` lo valida contra el esquema y las
restricciones cruzadas antes de escribirlo.

### Parámetros (todos ilustrativos, sin fuente clínica)

Tabla generada por `starkpel-pipeline phantom --list-parameters` (una prueba comprueba que
coincide):

<!-- BEGIN generated: phantom --list-parameters -->
| Parámetro (`--opción`) | Unidad | Valor por defecto (ilustrativo, sin fuente clínica) | Rango admitido | Descripción |
|---|---|---|---|---|
| `--cavity-radius-m` | m | 0.024 | 0.01 – 0.05 | Radio ecuatorial del endocardio en telediástole, sin hipertrofia. |
| `--cavity-long-semiaxis-m` | m | 0.06 | 0.02 – 0.12 | Semieje largo del elipsoide endocárdico (del ecuador al ápex). |
| `--base-height-m` | m | 0.012 | 0.0 – 0.06 | Altura del plano basal de truncamiento sobre el ecuador del elipsoide. |
| `--wall-thickness-m` | m | 0.01 | 0.003 – 0.025 | Grosor de pared fuera de la zona hipertrófica. |
| `--septal-extra-thickness-m` | m | 0.01 | 0.0 – 0.03 | Engrosamiento máximo del abultamiento septal basal (hacia la cavidad). |
| `--septal-azimuth-deg` | deg | 0.0 | -180.0 – 180.0 | Acimut del centro del septo, desde +X hacia +Z. |
| `--septal-half-width-deg` | deg | 50.0 | 5.0 – 90.0 | Semiancho angular del abultamiento (coseno elevado). |
| `--septal-center-below-base-m` | m | 0.015 | 0.0 – 0.1 | Distancia del centro del abultamiento por debajo del plano basal. |
| `--septal-half-length-m` | m | 0.02 | 0.002 – 0.08 | Semilongitud longitudinal del abultamiento (coseno elevado). |
| `--phase-count` | - | 20 | 1 – 200 | Número de fases registradas en un ciclo. |
| `--cycle-duration-ms` | ms | 1000 | 200 – 5000 | Duración de un ciclo. |
| `--end-systole-fraction` | - | 0.35 | 0.1 – 0.9 | Fracción del ciclo en la que la contracción es máxima (telesístole). |
| `--ejection-fraction` | - | 0.55 | 0.0 – 0.85 | Fracción del volumen telediastólico de la cavidad expulsada en telesístole. |
| `--longitudinal-shortening` | - | 0.1 | 0.0 – 0.3 | Acortamiento fraccional del eje largo en telesístole (plano basal fijo). |
| `--surface-circumferential` | - | 64 | 8 – 512 | Vértices por anillo de las superficies (resolución circunferencial). |
| `--surface-longitudinal` | - | 32 | 3 – 256 | Anillos de las superficies del ápex a la base (resolución longitudinal). |
| `--mesh-circumferential` | - | 32 | 8 – 256 | Malla tetraédrica: celdas en la circunferencia. |
| `--mesh-longitudinal` | - | 12 | 3 – 128 | Malla tetraédrica: celdas del ápex a la base. |
| `--mesh-transmural` | - | 4 | 1 – 16 | Malla tetraédrica: celdas a través de la pared. |
| `--density-kg-m3` | kg/m^3 | 1060.0 | 1.0 – 100000.0 | Densidad escrita en `sim_region.material` (marcador). |
| `--young-modulus-pa` | Pa | 20000.0 | 1.0 – 1000000000.0 | Rigidez para derivar `distance_compliance` = 1 / (E × longitud media de arista) (marcador). |
| `--bulk-modulus-pa` | Pa | 200000.0 | 1.0 – 1000000000000.0 | Rigidez para derivar `volume_compliance` = volumen medio de tetraedro / K (marcador). |
| `--case-version` | - | 1 | 1 – 2147483647 | `case_version` del manifiesto. |
<!-- END generated: phantom --list-parameters -->

Además: `--case-id UUID` (por defecto, derivado de los parámetros) y `--title`.

## Desidentificación (`deidentify`)

**Advertencia.** Es un **subconjunto declarado** del perfil básico de confidencialidad a nivel de
aplicación de DICOM; no es una implementación completa ni validada y **no garantiza la
anonimización**:

- el texto incrustado en los píxeles solo se detecta por el atributo que lo declara (Burned In
  Annotation); los píxeles no se analizan, y la salida debe revisarse visualmente antes de salir
  de la institución;
- los atributos privados se eliminan sin interpretarlos; puede quedar información identificativa
  en atributos que las reglas no enumeran;
- la propia anatomía puede permitir la reidentificación; ese riesgo no se evalúa.

Se ejecuta dentro de la institución. Nunca escribe en el directorio de entrada (ni acepta una
salida dentro de la entrada o que la contenga) y nunca registra ni informa valores de atributos
identificativos: solo recuentos, nombres de reglas, motivos, índices y referencias con clave. Los
nombres de los archivos de salida se derivan de los UID nuevos (`dicom/<estudio>/<serie>/<instancia>.dcm`),
nunca de los nombres de entrada. El secreto local (al menos 32 bytes) se lee antes que cualquier
objeto y no puede estar dentro de la salida.

### Orden de las acciones (en cada objeto aceptado, también dentro de cada secuencia anidada)

1. Se eliminan todos los atributos privados.
2. Se eliminan todos los atributos de los grupos repetidos 50xx (curvas) y 60xx (superposiciones).
3. Se aplican las reglas de la tabla siguiente (eliminar, vaciar, sustituir).
4. Se elimina cualquier otro atributo con VR PN (nombre de persona) que ninguna regla haya
   tratado.
5. Todo UID que no esté definido por DICOM (prefijo `1.2.840.10008.`) se sustituye por
   `2.25.<entero>` derivado con HMAC-SHA256 del secreto local (UUID con bits de versión 8). Mismo
   UID y mismo secreto dan el mismo resultado en cualquier ejecución, así que las referencias
   entre objetos (por ejemplo, Referenced SOP Instance UID) siguen siendo coherentes; con otro
   secreto cambian todos.
6. Fechas: cada fecha (VR DA) y la parte de fecha de cada fecha-hora (VR DT) se desplaza hacia
   atrás un número entero de días entre 365 y 3650, derivado del secreto y del paciente (Patient
   ID; si falta, el Study Instance UID), lo que conserva los intervalos dentro de un paciente; o
   se vacía con `--dates remove`. Los valores que no se pueden interpretar se vacían. Las horas
   del día (VR TM) se conservan.
7. Se marca el objeto: Patient Identity Removed = `YES`, De-identification Method =
   `starkpel-pipeline <versión>` y `declared subset; not validated`, Longitudinal Temporal
   Information Modified = `MODIFIED` (desplazamiento) o `REMOVED`. Se reconstruye la
   meta-información del archivo y el preámbulo de 128 bytes se escribe con ceros: el preámbulo
   de entrada es libre y puede contener texto identificativo, así que nunca se copia.

### Atributos tratados por las reglas (paso 3)

Tabla generada por `starkpel-pipeline deidentify --list-rules` (una prueba comprueba que coincide).
«Eliminar» quita el atributo; «vaciar» lo deja presente con valor vacío; «sustituir» pone el valor
indicado. El Patient ID sustituto es `SPK-` seguido de 16 hexadecimales de HMAC-SHA256(secreto,
Patient ID).

<!-- BEGIN generated: deidentify --list-rules -->
| Atributo (palabra clave) | Etiqueta | VR | Categoría | Acción | Valor nuevo |
|---|---|---|---|---|---|
| `PatientName` | (0010,0010) | PN | paciente | sustituir | texto fijo `ANONYMIZED` |
| `PatientID` | (0010,0020) | LO | paciente | sustituir | seudónimo `SPK-<16 hex>` (HMAC con el secreto local) |
| `IssuerOfPatientID` | (0010,0021) | LO | paciente | eliminar | — |
| `IssuerOfPatientIDQualifiersSequence` | (0010,0024) | SQ | paciente | eliminar | — |
| `TypeOfPatientID` | (0010,0022) | CS | paciente | eliminar | — |
| `OtherPatientIDs` | (0010,1000) | LO | paciente | eliminar | — |
| `OtherPatientNames` | (0010,1001) | PN | paciente | eliminar | — |
| `OtherPatientIDsSequence` | (0010,1002) | SQ | paciente | eliminar | — |
| `PatientBirthName` | (0010,1005) | PN | paciente | eliminar | — |
| `PatientMotherBirthName` | (0010,1060) | PN | paciente | eliminar | — |
| `PatientBirthDate` | (0010,0030) | DA | paciente | vaciar | — |
| `PatientBirthTime` | (0010,0032) | TM | paciente | eliminar | — |
| `PatientSex` | (0010,0040) | CS | paciente | vaciar | — |
| `PatientAge` | (0010,1010) | AS | paciente | eliminar | — |
| `PatientSize` | (0010,1020) | DS | paciente | eliminar | — |
| `PatientWeight` | (0010,1030) | DS | paciente | eliminar | — |
| `PatientAddress` | (0010,1040) | LO | paciente | eliminar | — |
| `PatientTelephoneNumbers` | (0010,2154) | SH | paciente | eliminar | — |
| `PatientTelecomInformation` | (0010,2155) | LT | paciente | eliminar | — |
| `MedicalRecordLocator` | (0010,1090) | LO | paciente | eliminar | — |
| `EthnicGroup` | (0010,2160) | SH | paciente | eliminar | — |
| `Occupation` | (0010,2180) | SH | paciente | eliminar | — |
| `AdditionalPatientHistory` | (0010,21B0) | LT | paciente | eliminar | — |
| `PatientComments` | (0010,4000) | LT | paciente | eliminar | — |
| `PatientReligiousPreference` | (0010,21F0) | LO | paciente | eliminar | — |
| `MilitaryRank` | (0010,1080) | LO | paciente | eliminar | — |
| `BranchOfService` | (0010,1081) | LO | paciente | eliminar | — |
| `CountryOfResidence` | (0010,2150) | LO | paciente | eliminar | — |
| `RegionOfResidence` | (0010,2152) | LO | paciente | eliminar | — |
| `ResponsiblePerson` | (0010,2297) | PN | paciente | eliminar | — |
| `ResponsibleOrganization` | (0010,2299) | LO | paciente | eliminar | — |
| `PatientInsurancePlanCodeSequence` | (0010,0050) | SQ | paciente | eliminar | — |
| `ReferencedPatientSequence` | (0008,1120) | SQ | paciente | eliminar | — |
| `ReferencedPatientPhotoSequence` | (0010,1100) | SQ | paciente | eliminar | — |
| `PatientBirthDateInAlternativeCalendar` | (0010,0033) | LO | paciente | eliminar | — |
| `PatientDeathDateInAlternativeCalendar` | (0010,0034) | LO | paciente | eliminar | — |
| `MedicalAlerts` | (0010,2000) | LO | paciente | eliminar | — |
| `Allergies` | (0010,2110) | LO | paciente | eliminar | — |
| `SpecialNeeds` | (0038,0050) | LO | paciente | eliminar | — |
| `PatientState` | (0038,0500) | LO | paciente | eliminar | — |
| `PatientTransportArrangements` | (0040,1004) | LO | paciente | eliminar | — |
| `CurrentPatientLocation` | (0038,0300) | LO | paciente | eliminar | — |
| `PatientInstitutionResidence` | (0038,0400) | LO | paciente | eliminar | — |
| `VisitComments` | (0038,4000) | LT | paciente | eliminar | — |
| `ServiceEpisodeID` | (0038,0060) | LO | paciente | eliminar | — |
| `ServiceEpisodeDescription` | (0038,0062) | LO | paciente | eliminar | — |
| `IssuerOfAdmissionIDSequence` | (0038,0014) | SQ | paciente | eliminar | — |
| `ClinicalTrialSubjectID` | (0012,0040) | LO | paciente | eliminar | — |
| `ClinicalTrialSubjectReadingID` | (0012,0042) | LO | paciente | eliminar | — |
| `PersonIdentificationCodeSequence` | (0040,1101) | SQ | paciente | eliminar | — |
| `PersonAddress` | (0040,1102) | ST | paciente | eliminar | — |
| `PersonTelephoneNumbers` | (0040,1103) | LO | paciente | eliminar | — |
| `PersonTelecomInformation` | (0040,1104) | LT | paciente | eliminar | — |
| `ReferringPhysicianName` | (0008,0090) | PN | personal | vaciar | — |
| `ReferringPhysicianAddress` | (0008,0092) | ST | personal | eliminar | — |
| `ReferringPhysicianTelephoneNumbers` | (0008,0094) | SH | personal | eliminar | — |
| `ReferringPhysicianIdentificationSequence` | (0008,0096) | SQ | personal | eliminar | — |
| `PhysiciansOfRecord` | (0008,1048) | PN | personal | eliminar | — |
| `PhysiciansOfRecordIdentificationSequence` | (0008,1049) | SQ | personal | eliminar | — |
| `PerformingPhysicianName` | (0008,1050) | PN | personal | eliminar | — |
| `PerformingPhysicianIdentificationSequence` | (0008,1052) | SQ | personal | eliminar | — |
| `NameOfPhysiciansReadingStudy` | (0008,1060) | PN | personal | eliminar | — |
| `PhysiciansReadingStudyIdentificationSequence` | (0008,1062) | SQ | personal | eliminar | — |
| `OperatorsName` | (0008,1070) | PN | personal | eliminar | — |
| `OperatorIdentificationSequence` | (0008,1072) | SQ | personal | eliminar | — |
| `RequestingPhysician` | (0032,1032) | PN | personal | eliminar | — |
| `ScheduledPerformingPhysicianName` | (0040,0006) | PN | personal | eliminar | — |
| `ScheduledPerformingPhysicianIdentificationSequence` | (0040,000B) | SQ | personal | eliminar | — |
| `ConsultingPhysicianName` | (0008,009C) | PN | personal | eliminar | — |
| `ConsultingPhysicianIdentificationSequence` | (0008,009D) | SQ | personal | eliminar | — |
| `OrderEnteredBy` | (0040,2008) | PN | personal | eliminar | — |
| `OrderEntererLocation` | (0040,2009) | SH | personal | eliminar | — |
| `OrderCallbackPhoneNumber` | (0040,2010) | SH | personal | eliminar | — |
| `HumanPerformerOrganization` | (0040,4036) | LO | personal | eliminar | — |
| `VerifyingOrganization` | (0040,A027) | LO | personal | eliminar | — |
| `ContentCreatorIdentificationCodeSequence` | (0070,0086) | SQ | personal | eliminar | — |
| `RequestingService` | (0032,1033) | LO | personal | eliminar | — |
| `RequestingServiceCodeSequence` | (0032,1034) | SQ | personal | eliminar | — |
| `InstitutionName` | (0008,0080) | LO | institución | eliminar | — |
| `InstitutionAddress` | (0008,0081) | ST | institución | eliminar | — |
| `InstitutionalDepartmentName` | (0008,1040) | LO | institución | eliminar | — |
| `InstitutionCodeSequence` | (0008,0082) | SQ | institución | eliminar | — |
| `ClinicalTrialSponsorName` | (0012,0010) | LO | institución | eliminar | — |
| `ClinicalTrialSiteID` | (0012,0030) | LO | institución | eliminar | — |
| `ClinicalTrialSiteName` | (0012,0031) | LO | institución | eliminar | — |
| `StationName` | (0008,1010) | SH | equipo | eliminar | — |
| `DeviceSerialNumber` | (0018,1000) | LO | equipo | eliminar | — |
| `DeviceUID` | (0018,1002) | UI | equipo | eliminar | — |
| `DetectorID` | (0018,700A) | SH | equipo | eliminar | — |
| `SourceApplicationEntityTitle` | (0002,0016) | AE | equipo | eliminar | — |
| `StationAETitle` | (0008,0055) | AE | equipo | eliminar | — |
| `RetrieveAETitle` | (0008,0054) | AE | equipo | eliminar | — |
| `ScheduledStationAETitle` | (0040,0001) | AE | equipo | eliminar | — |
| `ScheduledStationName` | (0040,0010) | SH | equipo | eliminar | — |
| `PerformedStationAETitle` | (0040,0241) | AE | equipo | eliminar | — |
| `PerformedStationName` | (0040,0242) | SH | equipo | eliminar | — |
| `PerformedLocation` | (0040,0243) | SH | equipo | eliminar | — |
| `ScheduledProcedureStepLocation` | (0040,0011) | SH | equipo | eliminar | — |
| `ScheduledStudyLocation` | (0032,1020) | LO | equipo | eliminar | — |
| `ScheduledStudyLocationAETitle` | (0032,1021) | AE | equipo | eliminar | — |
| `GantryID` | (0018,1008) | LO | equipo | eliminar | — |
| `GeneratorID` | (0018,1005) | LO | equipo | eliminar | — |
| `CassetteID` | (0018,1007) | LO | equipo | eliminar | — |
| `PlateID` | (0018,1004) | LO | equipo | eliminar | — |
| `UniqueDeviceIdentifier` | (0018,1009) | UT | equipo | eliminar | — |
| `UDISequence` | (0018,100A) | SQ | equipo | eliminar | — |
| `AccessionNumber` | (0008,0050) | SH | solicitud y estudio | vaciar | — |
| `StudyID` | (0020,0010) | SH | solicitud y estudio | vaciar | — |
| `StudyDescription` | (0008,1030) | LO | solicitud y estudio | eliminar | — |
| `SeriesDescription` | (0008,103E) | LO | solicitud y estudio | eliminar | — |
| `ProtocolName` | (0018,1030) | LO | solicitud y estudio | eliminar | — |
| `ImageComments` | (0020,4000) | LT | solicitud y estudio | eliminar | — |
| `AcquisitionComments` | (0018,4000) | LT | solicitud y estudio | eliminar | — |
| `DerivationDescription` | (0008,2111) | ST | solicitud y estudio | eliminar | — |
| `RequestAttributesSequence` | (0040,0275) | SQ | solicitud y estudio | eliminar | — |
| `RequestedProcedureDescription` | (0032,1060) | LO | solicitud y estudio | eliminar | — |
| `RequestedProcedureID` | (0040,1001) | SH | solicitud y estudio | eliminar | — |
| `ScheduledProcedureStepDescription` | (0040,0007) | LO | solicitud y estudio | eliminar | — |
| `ScheduledProcedureStepID` | (0040,0009) | SH | solicitud y estudio | eliminar | — |
| `PerformedProcedureStepDescription` | (0040,0254) | LO | solicitud y estudio | eliminar | — |
| `PerformedProcedureStepID` | (0040,0253) | SH | solicitud y estudio | eliminar | — |
| `ReferencedStudySequence` | (0008,1110) | SQ | solicitud y estudio | eliminar | — |
| `ReferencedPerformedProcedureStepSequence` | (0008,1111) | SQ | solicitud y estudio | eliminar | — |
| `AdmissionID` | (0038,0010) | LO | solicitud y estudio | eliminar | — |
| `AdmittingDiagnosesDescription` | (0008,1080) | LO | solicitud y estudio | eliminar | — |
| `ReasonForTheRequestedProcedure` | (0040,1002) | LO | solicitud y estudio | eliminar | — |
| `ReasonForStudy` | (0032,1030) | LO | solicitud y estudio | eliminar | — |
| `IssuerOfAccessionNumberSequence` | (0008,0051) | SQ | solicitud y estudio | eliminar | — |
| `PlacerOrderNumberImagingServiceRequest` | (0040,2016) | LO | solicitud y estudio | eliminar | — |
| `FillerOrderNumberImagingServiceRequest` | (0040,2017) | LO | solicitud y estudio | eliminar | — |
| `StudyComments` | (0032,4000) | LT | solicitud y estudio | eliminar | — |
| `RequestedProcedureComments` | (0040,1400) | LT | solicitud y estudio | eliminar | — |
| `ImagingServiceRequestComments` | (0040,2400) | LT | solicitud y estudio | eliminar | — |
| `CommentsOnThePerformedProcedureStep` | (0040,0280) | ST | solicitud y estudio | eliminar | — |
| `OriginalAttributesSequence` | (0400,0561) | SQ | otros | eliminar | — |
| `IconImageSequence` | (0088,0200) | SQ | otros | eliminar | — |
| `DigitalSignaturesSequence` | (FFFA,FFFA) | SQ | otros | eliminar | — |
| `FrameComments` | (0020,9158) | LT | otros | eliminar | — |
| `EncryptedAttributesSequence` | (0400,0500) | SQ | otros | eliminar | — |
| `TextComments` | (4000,4000) | LT | otros | eliminar | — |
| `Arbitrary` | (4000,0010) | LT | otros | eliminar | — |
| `DataSetTrailingPadding` | (FFFC,FFFC) | OB | otros | eliminar | — |
<!-- END generated: deidentify --list-rules -->

Además de la tabla: todos los atributos privados, los grupos 50xx y 60xx, los demás PN, los UID y
las fechas según los pasos 1, 2, 4, 5 y 6.

### Objetos rechazados (no se escriben)

| Motivo en el informe | Cuándo |
|---|---|
| `not_a_regular_file` | Enlace simbólico (no se sigue) u otra entrada que no es un archivo regular. |
| `unreadable_directory` | Directorio de la entrada que no se puede listar (por ejemplo, sin permiso de lectura); no se omite en silencio. |
| `unreadable_or_not_dicom` | pydicom no puede leerlo como DICOM con preámbulo. |
| `burned_in_annotation_declared` | Burned In Annotation = `YES`. |
| `burned_in_annotation_not_declared_no` | Con `--require-burned-in-attribute`: el atributo falta o no es `NO`. |
| `recognizable_visual_features_declared` | Recognizable Visual Features = `YES`. |
| `sop_class_not_allowed` | Clase SOP fuera de la lista (por defecto: CT, Enhanced CT, Legacy Converted Enhanced CT, MR, Enhanced MR, Legacy Converted Enhanced MR; así quedan fuera, por ejemplo, la captura secundaria y los documentos encapsulados). `--allow-sop-class UID` la amplía. |
| `modality_not_allowed` | Modalidad distinta de `CT` y `MR` (ampliable con `--allow-modality`). |
| `missing_required_uid` | Falta Study, Series o SOP Instance UID. |
| `duplicate_sop_instance` | Otra entrada ya produjo la misma instancia. |
| `write_failed` | No se pudo escribir el objeto. |

Por defecto, un objeto sin el atributo Burned In Annotation se acepta y se cuenta en
`input.accepted_without_burned_in_attribute` del informe; `--require-burned-in-attribute` lo
rechaza.

### Informe y constancia

- `deid-report.json` (se queda en la institución): versión de la herramienta, perfil, opciones,
  recuentos por acción y por regla, objetos rechazados por motivo y uno a uno (índice en la lista
  ordenada de entradas, referencia con clave de 16 hexadecimales y motivo; **nunca la ruta**,
  porque los nombres de archivo pueden contener identificadores), salidas y limitaciones. Los
  recuentos solo incluyen objetos aceptados. Los avisos de pydicom durante la ejecución se
  suprimen y solo se cuentan (`input.library_warnings_suppressed`), porque citan valores de
  atributos (por ejemplo, una fecha o un UID inválidos).
- `deid-attestation.json` (esquema `deid-attestation` del contrato; se valida antes de
  escribirla): perfil `starkpel-dicom-basic-subset` versión `1` con `validated: false`, recuentos
  de acciones, `burned_in_annotations.check = declared_attribute_only`, el SHA-256 exacto del
  informe y las limitaciones. Solo se emite si se aceptó al menos un objeto; si no, la orden
  termina con código 1.

## Paquete (`bundle`) y verificación (`verify`)

- `bundle` lee el borrador, calcula tamaño y SHA-256 de cada blob, compone `manifest.json` con
  `created_at` (ahora, o `--created-at` en RFC 3339 UTC con `Z` y como mucho 6 decimales de
  segundo, `coordinate-frames.md` sección 1) y `signing.key_id`, y antes de firmar lo
  valida contra el esquema `case-manifest`, las restricciones del grupo A y las del grupo B sobre
  el contenido real de los blobs (valores finitos, índices en rango, nodos fijos crecientes,
  tetraedros con volumen positivo, triángulos sin vértices repetidos). Después firma los bytes
  exactos del manifiesto con Ed25519 y escribe `manifest.sig` (64 bytes).
- `verify` aplica los nueve pasos de `case-bundle.md` en orden y se detiene en el primero que
  falla, con el código del contrato (`manifest_invalid`, `unsupported_format`, `unknown_key`,
  `signature_invalid`, `hash_mismatch`); un `bundle_format` distinto de 1 se rechaza (RNF-66).
  El paso 5 solo se aplica con `--expect-manifest-sha256`. Rechaza enlaces simbólicos y archivos
  no regulares, y avisa (sin fallar) de archivos no listados.
- JSON estricto (paso 1): sin BOM, sin claves duplicadas, sin `NaN`/`Infinity`, sin sustitutos
  UTF-16 sueltos (`\ud800`), con anidamiento de 64 niveles como máximo y enteros de 40 cifras
  como máximo. Un manifiesto hostil que supere esos límites da `manifest_invalid`, nunca una
  traza. Los límites de anidamiento y de cifras son decisión de este componente (el
  contrato no los fija); los contratos actuales anidan 13 niveles como máximo.
- Uso de la clave (paso 3): la clave de `signing.key_id` debe tener el uso `bundle` en el almacén
  de confianza (`signed-documents.md`, sección 4). Con una clave pública en JSON, los usos son su
  lista `usage` (valores permitidos `ticket`, `bundle`, `ota`, sin repetir; otra cosa es un error
  de la clave); una clave en hexadecimal se toma con uso `bundle`. Una firma válida con una clave
  sin ese uso da `unknown_key`.
- Claves: `keys generate` escribe `<nombre>.key` (PKCS#8 PEM sin cifrar, modo 0600, creación
  exclusiva), `<nombre>.pub.json` (`key_id`, algoritmo, clave en hexadecimal, uso `bundle`) y
  `<nombre>.pub.hex`. Se niega a escribir dentro de un árbol de trabajo git. `bundle` rechaza
  claves privadas con permisos de grupo u otros, o accesibles por enlace. `verify` acepta los dos
  formatos de clave pública y rechaza claves de orden pequeño, no canónicas o fuera de la curva
  (`signed-documents.md`, sección 4), con aritmética propia de edwards25519 porque `cryptography`
  no hace esa comprobación.

## Decisiones y supuestos

- **Orientación del endocardio.** El contrato pide triángulos en sentido antihorario «vistos desde
  fuera», ambiguo para una superficie interior. Se eligió que ambas superficies tengan la normal
  hacia fuera de la cavidad (el endocardio cerrado en la base encierra un volumen positivo).
  Comunicado como posible ambigüedad del contrato.
- **Zona de conducción como polilínea `advisory`.** El contrato solo admite `hard_limit` en
  esferas; el límite duro del fantoma es la esfera mitral.
- **Desplazamiento de fechas por paciente.** El esquema de la constancia habla de desplazamiento
  por estudio; aquí es por paciente, así que también es constante dentro de cada estudio y además
  conserva los intervalos entre estudios del mismo paciente.
- **Atributos vaciados** se cuentan en `attributes_replaced` de la constancia (el esquema solo
  distingue eliminados y sustituidos). `--dates remove` vacía las fechas en lugar de eliminar los
  atributos (algunos son obligatorios de tipo 2).
- **No hay esquema para el informe** en `contracts/`: el informe se comprueba por estructura y por
  su SHA-256 en la constancia.
- **`key_id`** = `ed25519-` + los 32 primeros hexadecimales del SHA-256 de la clave pública.
- **Usos de la clave en el almacén de confianza.** El contrato exige que la clave tenga el uso
  requerido, pero no fija el formato del archivo de clave pública. Aquí el uso se lee de la
  lista `usage` del `.pub.json`; un archivo hexadecimal (que no puede llevar usos) se toma con
  uso `bundle` porque se pasa explícitamente para verificar paquetes.
- **Límites del JSON estricto** (64 niveles, enteros de 40 cifras): decisión de este componente
  para que un manifiesto hostil sea un fallo del paso 1 y no un fallo del intérprete. El
  contrato no fija límites; si los fijara, este valor debería coincidir con el del borde.
- **`created_at`**: `bundle` emite como mucho 6 decimales (regla de los emisores de
  `coordinate-frames.md`, sección 1); `verify`, como receptor, acepta los 9 que admite el
  patrón del esquema.
- **Hitos con otra geometría.** Las posiciones se escalan con el radio de la cavidad (dirección
  radial) y con el semieje largo (dirección longitudinal); el radio de la esfera mitral, con el
  menor de los dos factores. Con los valores por defecto ambos factores valen 1 y los bytes del
  borrador no cambian.
- **`created_at`** lo fija `bundle` (no `phantom`) para que el borrador sea determinista.
- **Determinismo** comprobado en esta plataforma y con estas versiones de numpy; otra plataforma o
  versión podría redondear distinto los float32.
- **Tolerancia del volumen de pared: 2 %.** El modelo conserva el volumen de pared a primer orden;
  el resto medido es +0,53 % (cierre por abanico de la prueba) o +0,74 % (cierre por franja del
  resumen). La misma prueba calcula el contrafactual con grosor constante: −25,3 % en
  telesístole, de modo que el 2 % separa con holgura el modelo correcto de ese fallo.

## Cifras

Todas medidas en este contenedor (`nproc` = 4, CPU «Intel(R) Xeon(R) Processor», Python 3.13.18,
numpy 2.5.5, pydicom 3.0.2, cryptography 51.0.1). No son objetivos ni garantías.

| Cifra | Valor | Orden |
|---|---|---|
| Fantoma por defecto: superficies | 2049 vértices, 4032 triángulos, 20 fases | `starkpel-pipeline phantom --out D` |
| Fantoma por defecto: malla | 1925 nodos, 8832 tetraedros, 160 nodos fijos | ídem |
| Volumen de cavidad | 90,007 ml (telediástole) → 40,503 ml (fase 7); fracción medida 0,5500 | ídem (`generator_parameters.summary`) |
| Volumen de pared (cierre por franja) | 127,244 → 128,186 ml (+0,74 % máximo) | ídem |
| Volumen de pared con grosor constante (contrafactual) | −25,3 % en telesístole | mismo cálculo que `test_wall_volume_is_conserved_within_tolerance`, impreso aparte |
| Caja del modelo en telediástole | 68,0 × 82,8 × 68,0 mm | ídem (`bounding_box_end_diastole_m`) |
| Tiempo de `phantom` (por defecto) | 1,19–1,24 s de reloj (3 ejecuciones) | `phantom --out D` |
| Tiempo de `bundle` / `verify` | 0,25–0,26 s / 0,25–0,26 s de reloj (3 ejecuciones) | `bundle ...`, `verify ...` |
| Tamaño del paquete por defecto | 1 257 678 bytes | `du -sb bundle` |
| Paquete de referencia | verificado (pasos 1–4 y 6–9; el 5 se omite sin `--expect-manifest-sha256`), 1,9 s de reloj el script completo | `scripts/make_reference_bundle.sh DIR` |
| Prueba cruzada con Rust | 1 prueba superada: «2 surfaces, sim region: true, 3 landmarks, signature verified: true» | orden impresa por el script, desde `edge/` (`cargo test --offline -p starkpel-scene --test pipeline_bundle`) |
| Pruebas del componente | 172 superadas, 12,8–13,8 s de reloj (4 ejecuciones) | `.venv/bin/python -m pytest` |

Los tiempos se midieron con `date +%s.%N` antes y después de cada orden (no hay `/usr/bin/time`
en el contenedor); incluyen el arranque del intérprete.

## Límites / no implementado

- **`segment` no está implementado.** Convertir una serie real en superficies por fase y malla
  tetraédrica requiere modelos de segmentación y datos validados para ese fin, que este prototipo
  no tiene. La orden existe con su interfaz (`SegmentationStage`, `SegmentationRequest`), no lee
  ni escribe nada y termina con código 3 y el motivo. Por tanto, hoy no se puede producir un
  paquete con `source.kind = deidentified_study`.
- **La desidentificación no es completa ni está validada** (véase la advertencia): sin análisis de
  píxeles, comprobación de texto incrustado solo por el atributo declarado, sin tratamiento de
  atributos de texto libre no enumerados, sin evaluación del riesgo anatómico, sin perfiles
  opcionales (conservar UID, descripciones limpias, etc.), sin soporte de DICOMDIR ni de objetos
  sin preámbulo.
- **Claves sin cifrar.** La clave privada es PKCS#8 sin frase de paso, protegida solo por
  permisos 0600; no hay HSM, rotación ni revocación en este componente.
- **El paquete no se registra en la nube** (parte de UC-04 que corresponde al plano de control).
- **Contratos por ruta.** El paquete instalado fuera del repositorio necesita
  `STARKPEL_CONTRACTS_DIR`.
- **Fantoma**: geometría de un solo ventrículo, sin ventrículo derecho, sin válvulas ni músculos
  papilares (el aparato mitral es una esfera), sin torsión; material marcador sin validar; todos
  los valores ilustrativos.
- **Rangos por parámetro, no por combinación.** Los rangos de la tabla se comprueban uno a uno;
  muchas combinaciones dentro de esos rangos son incoherentes y se rechazan con un mensaje que
  nombra la causa (plano basal por encima de la mitad del semieje largo, cavidad no prolata,
  abultamiento por debajo del ápex, endocardio que alcanza el eje en alguna fase, fracción de
  eyección inalcanzable con esa geometría). No hay un validador que proponga valores
  coherentes.
- **JSON estricto en Python puro.** La comprobación de anidamiento y de sustitutos añade coste
  a `json.loads`; es irrelevante para los manifiestos de este componente (unos 20 KB), pero
  crece con el tamaño (hasta el límite de 64 MiB del manifiesto).
- **Determinismo** solo comprobado en esta plataforma.
