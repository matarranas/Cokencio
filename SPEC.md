# Especificación Funcional: Cokencio (Arquitectura Nativa)

## 1. Entidades y Datos

**Alcance.** El producto, llamado **Cokencio**, es una aplicación nativa multiplataforma (**Windows, Linux y Android**) diseñada para el seguimiento y planificación de aldeas de Clash of Clans. Debe admitir **16 cuentas simultáneas**, identificadas individualmente. Los campos y reglas descritos son comunes a todas las cuentas y no dependen de nombres, etiquetas ni credenciales concretas. El producto integra en un solo sistema el tablero detallado, la vista resumida de disponibilidad, el inventario agrupado, la auditoría de desfases y la sincronización automática en la nube.

**Identidad visual e icono de aplicación.** **Cokencio** debe contar con un icono de aplicación propio y distintivo (en ventana, barra de tareas, bandeja del sistema y lanzador de Android), completamente diferente al logotipo oficial de Clash of Clans, para evitar cualquier confusión visual al alternar entre el gestor y el juego.

**Principio de Configuración Externa (Cero Hardcoding).** Queda estrictamente prohibido incrustar datos del juego, tablas de niveles máximos por Ayuntamiento, IDs de objetos, multiplicadores de aceleración, textos sujetos a catálogo, rutas de sistema o credenciales dentro del código fuente compilado. Toda regla o tabla de dominio debe cargarse desde archivos externos (`config.json`, `catalogo_es_mx.json`, `reglas_juego.json`), generando una plantilla inicial válida desde `defaults/` si aún no existen en el directorio de datos del usuario, de modo que cualquier actualización futura del juego (TH19+) se resuelva editando o importando un archivo JSON sin recompilar el binario.

**Registro de cuenta.** La base de cuentas se indexa por etiqueta de aldea (`tag`). Cada cuenta contiene:

| Campo de intercambio | Tipo y contenido |
| :--- | :--- |
| `tag` | Etiqueta estable de la aldea. Admite un prefijo opcional `#` seguido de uno o más caracteres ASCII alfanuméricos. Identifica la cuenta incluso tras renombrarla. |
| `timestamp` | Fecha de captura como entero positivo de segundos Unix en UTC. Normaliza representaciones numéricas textuales a entero. |
| Categorías del juego | Listas de estructuras del juego descritas abajo. Se conservan los campos adicionales que traiga una captura para evitar perder información de futuras versiones (TH19+). |
| `customName`, `order` | Nombre visible de la cuenta en el tablero (inicialmente vacío, usando como respaldo el nombre del juego o la etiqueta) y orden numérico de presentación. Una cuenta importada sin orden previo recibe `999`. |
| `hideBB`, `hidePets` | Banderas booleanas independientes para ocultar la aldea nocturna y mascotas en el tablero. Predeterminado: `false`. |
| `muteAlerts` | Bandera booleana por cuenta para silenciar sus alertas sonoras sin afectar el seguimiento visual. Predeterminado: `false`. |
| `tasks` | Lista ordenada de textos de tareas pendientes. Completar una tarea la retira de la lista. |
| `events` | Tres banderas booleanas por cuenta, inicialmente falsas: `raid_done` (asaltos realizados), `cg_done` (puntos de Juegos del Clan completados) y `cg_claimed` (recompensas reclamadas). |
| `trackers` | Mapa de vencimientos absolutos en milisegundos Unix: `forge` (Forja), `star` (Bonus Estelar) y `clock` (disponibilidad de Torre del Reloj). Ausente equivale a «sin programar». |
| `buildingInventory` | Inventario manual separado de la captura. Registra cantidad total y distribución por nivel por categoría e ID, incluso cuando el nivel está ausente. |
| `upgradeHistory` | Hasta 200 transiciones por cuenta. Incluye estado, ID, nivel reportado, categoría, ruta de componentes y fecha de observación en milisegundos. Según el estado incluye cantidad, anteriores sin identificar, candidatas nuevas y cantidades confirmadas manualmente. |
| `completedSlots` | Últimas finalizaciones observadas por grupo (ID, nivel y hora observada). Cada grupo conserva como máximo su capacidad nominal. |
| `syncVersions` | Marcas de versión por campo sincronizable. Un campo sin marca equivale a versión `0`. |

**Grupos de mejoras por cuenta.** Los puestos se derivan de la captura (capacidades cargadas desde `reglas_juego.json`). No existe asignación nominal persistida a un constructor A–F.

| Grupo funcional | Capacidad nominal | Categorías de origen |
| :--- | :---: | :--- |
| Constructores de la aldea principal | 6 | `buildings`, `traps`, `heroes` |
| Laboratorio de la aldea principal | 1 | `units`, `spells`, `siege_machines` |
| Mascotas | 1 | `pets` |
| Constructores de la aldea nocturna | 2 | `buildings2`, `traps2`, `heroes2` |
| Laboratorio estelar | 1 | `units2` |

Un registro de juego puede contener `data` (ID numérico), `lvl` (nivel reportado), `cnt` (cantidad entera positiva, `1` si se omite), `timer` (segundos nominales restantes en la captura), `instance_id` (identidad opcional), `helper_timer` o `timer_helper` (segundos de turno activo) y `helper_recurrent` (indicador de asignación recurrente). Conservar también `gear_up`, `supercharge` y las jerarquías `types` y `modules`. Para el inventario, conservar el recuento de padres sin contar módulos como edificios independientes. Para los relojes, revisar temporizadores positivos tanto en padres como en tipos y módulos. La identidad de una mejora combina cuenta, categoría, ruta completa de IDs, nivel e instancia si existe.

Conservar, cuando existan, colecciones adicionales (decoraciones, obstáculos, variantes de edificios, aspectos, paisajes, emotes, partes de casa, equipamiento y guardianes) como datos de captura sin ocupar puestos de mejora.

**Ayudantes y aceleraciones.** `helpers` contiene ID, nivel `lvl`, recuperación restante (`helper_cooldown` o `cooldown`) y turno activo (`helper_timer`, `timer` o `active_timer`). Los IDs y roles de ayudantes (ej. `93000000` constructor, `93000001` laboratorio, `93000002` recursos) se definen en `reglas_juego.json`. `boosts` conserva duraciones restantes en segundos y distingue `builder_boost`, `lab_boost`, `pet_boost`, `clocktower_boost`, `clocktower_cooldown`, `builder_consumable` (`snack_builder`) y `lab_consumable` (`snack_lab`). Aceleración activa y recuperación de Torre del Reloj son datos distintos.

**Datos globales independientes de la captura.**

* **Catálogo único oficial (`catalogo_es_mx.json`):** Archivo maestro único que mapea cada ID numérico del juego a su nombre oficial en español de México. No existen diccionarios divididos ni capas "personalizadas" paralelas. Prioridad de presentación: nombre registrado en `catalogo_es_mx.json` y, si un ID nuevo (ej. TH19+) aún no está registrado, mostrar el número de ID crudo como respaldo temporal.
* **Reglas externas del juego (`reglas_juego.json`):** Define capacidades de puestos, multiplicadores de pociones/refrigerios, IDs de ayudantes y la tabla de niveles máximos de héroes por Ayuntamiento.
* **Preferencias locales (`config.json`):** Carpeta de importación, escucha automática activada por defecto, modo de vista inicial (`Resumida` o `Detallada`), columnas en vista detallada (`2` a `5`, `4` por defecto), volumen de `80 %` al inicio, tres tonos seleccionables por tipo de alarma, **umbrales de preaviso configurables en minutos**, **intervalo mínimo configurable entre disparos de audio (`1` a `5` segundos, `2 s` por defecto)**, **paleta de colores semánticos personalizable** para cada estado visual y configuración de sincronización.
* **Auditoría local:** Hasta 50 registros con etiqueta, nombre de cuenta, nombre de mejora, nivel, grupo, fechas de captura anterior y actual, fecha legible, tiempo nominal esperado, observado y diferencia en milisegundos.
* **Mantenimientos e historial:** Intervalos locales de mantenimiento (inicio y fin absolutos) e historial de sesión de hasta 50 notificaciones de finalización principal con contador de no leídas.
* **Correcciones de inventario agrupado:** Guardadas por separado de las capturas por etiqueta, aldea, ID y fecha de captura. Se aplican únicamente sobre la captura correspondiente.

## 2. Fórmulas y Reglas de Negocio

**Reloj y unidades.** Convertir los segundos enteros de entrada a milisegundos antes de operar. Todas las fechas absolutas son instantes Unix UTC. Usar zona horaria local solo para presentación y calendario de eventos. Nunca decrementar contadores en memoria; calcular siempre respecto a la fecha de captura $T$ y el reloj del sistema.

| Símbolo | Significado |
| :--- | :--- |
| $T$ | Instante de la captura (ms Unix). |
| $R$ | Trabajo nominal restante reportado para una mejora en $T$. |
| $x$ | Tiempo real transcurrido desde $T$: $\max(0, \text{ahora} - T)$. |
| $P, S$ | Tiempo restante de poción/Torre del Reloj y refrigerio en $T$ (`0` si ausente). |
| $p, s, h$ | Aportes extra por unidad de tiempo real para poción, refrigerio y ayudante (la velocidad base aporta `1`). |
| $H, C$ | Tiempo restante de turno activo del ayudante y recuperación restante al capturar. |
| $B, D$ | $1\text{ hora}$ ($3\,600\,000\text{ ms}$) por turno recurrente y ciclo de $23\text{ horas}$ ($82\,800\,000\text{ ms}$). |

* **Trabajo acumulado del ayudante ($W_h$):**
  * Sin recurrencia: $W_h = \min(x, H)$.
  * Con recurrencia y primer turno conocido: sea $z = \max(0, x - \max(H, C))$. Entonces:
    $$W_h = \min(x, H) + \left\lfloor \frac{z}{D} \right\rfloor \cdot B + \min(z \bmod D, B)$$
  * La recurrencia deja de generar trabajo para otras mejoras al terminar la mejora objetivo.
* **Trabajo nominal consumido ($W_{\text{total}}$):**
  $$W_{\text{total}}(x) = x + p \cdot \min(x, P) + s \cdot \min(x, S) + h \cdot W_h(x)$$
  Las contribuciones simultáneas se suman sobre la velocidad base (ej. poción $\times 10$ [$p=9$] + refrigerio $\times 2$ [$s=1$] = avance de $11$ unidades nominales por unidad real durante la superposición).
* **Tiempo nominal esperado y hora de término:**
  * Saldo nominal esperado: $R - W_{\text{total}}(x)$.
  * Hora estimada de término: $T + x^*$, donde $x^* \ge 0$ es el menor instante real en que $W_{\text{total}}(x^*) \ge R$, redondeado al segundo/milisegundo superior según precisión.
* **Presentación en tablero:** $\text{restante real} = \text{término} - \text{ahora}$. Si es positivo, mostrar máximo dos unidades truncadas (`días y horas`, `horas y minutos`, `minutos y segundos` o `segundos`). Al cruzar cero, registrar el vencimiento estimado una sola vez y contar inactividad desde ese instante (o mostrar «Por confirmar» en inventario agrupado).

**Aceleraciones aplicables (valores por defecto cargados desde `reglas_juego.json`).**

| Grupo | Poción o Torre del Reloj | Refrigerio | Ayudante |
| :--- | :--- | :--- | :--- |
| Constructores principales | Poción constructor $\times 10$ ($p=9$) | Refrigerio constructor $\times 2$ ($s=1$) | Ayudante de constructor ($h = \text{lvl}$) |
| Laboratorio principal | Investigación $\times 24$ ($p=23$) | Refrigerio laboratorio $\times 4$ ($s=3$) | Ayudante de laboratorio ($h = \text{lvl}$) |
| Mascotas | Poción mascotas $\times 24$ ($p=23$) | Refrigerio laboratorio $\times 4$ ($s=3$) | Sin ayudante |
| Constructores nocturnos y lab. estelar | Torre del Reloj $\times 10$ ($p=9$) | Sin refrigerio | Sin ayudante |
| Ayudante de recursos | Estado independiente | — | No reduce tiempos de mejora |

La recuperación de la Torre del Reloj no activa aceleración. Si falta el nivel del ayudante asignado, aplicar la regla conservadora ($h=0$) e indicar aporte desconocido. Una asignación recurrente válida muestra `Trabajando` durante la hora activa (minutos redondeados arriba) y `Descansando` el resto del ciclo (horas y minutos truncados). Sin turno ni recuperación muestra `Libre`.

**Puestos e inventario.** $\text{Puestos libres} = \max(0, \text{capacidad} - \text{mejoras activas observadas})$. Agrupar edificios de múltiples copias por aldea e ID con distribución por nivel. Una corrección de nivel mueve una cantidad entera positiva entre niveles conservando el total, afectando únicamente copias no reservadas por mejoras activas en la captura.

**Temporizadores rápidos.** Entrada numérica de hasta 4 dígitos y una duración máxima de 23 h para Forja y Reloj. Bonus admite hasta 23 h 59 min y acepta también `HH.MM`. Los últimos dos dígitos son minutos acumulables y los anteriores son horas (`130` = $1\text{ h }30\text{ m}$; `0090` = $90\text{ m}$): $\text{ahora} + \text{horas} \cdot 3\,600\,000 + \text{minutos} \cdot 60\,000$. Entrada vacía cancela. El atajo de 23 h fija $\text{ahora} + 82\,800\,000\text{ ms}$. En la Torre del Reloj, una edición manual se aplica desde el momento del cambio. Una captura posterior con recuperación positiva vuelve a fijar el temporizador.

**Auditoría de desfases y transiciones de mejora.**

1. Comparar dos capturas válidas de la misma cuenta con fecha estrictamente creciente, separando cohortes por grupo, categoría, ruta de IDs, nivel e instancia.
2. Proyectar saldos nominales antiguos a la fecha nueva usando las aceleraciones conocidas en la captura antigua. Ordenar saldos esperados positivos y observados nuevos de menor a mayor; emparejar uno a uno si $|\text{esperado} - \text{observado}| < 120\,000\text{ ms}$.
3. Registrar desfase solo si no hubo emparejamiento, no hay evidencia de finalización, la identidad es unívoca (sin múltiples copias indistinguibles del mismo nivel sin `instance_id`), transcurrieron $> 30\,000\text{ ms}$ y $|\text{diferencia}| \ge 120\,000\text{ ms}$ ($\text{diferencia} = \text{esperado} - \text{observado}$; positiva = adelanto, negativa = retraso).
4. Para edificios de primer nivel jerárquico de nivel $L$, un incremento en copias de nivel $L+1$ confirma finalizaciones (limitado a mejoras antiguas sin pareja). Si todas las antiguas sin pareja se confirman, las nuevas sin pareja se marcan como «iniciadas»; de lo contrario se registra incertidumbre.
5. Excluir mediciones si un intervalo de mantenimiento cumple $\text{inicio} < T_{\text{nueva}}$ y $\text{fin} > T_{\text{anterior}}$. Aplicar ventana antirrepetición de $5\text{ minutos}$ por cuenta e ID exacto.

**Calendario y eventos.** Recordatorios locales (no multiplicadores): Asaltos (viernes a lunes a las 07:00 UTC), Juegos del Clan (del 22 al 28 a las 08:00 UTC, horario estimado) y cobro de recompensas durante los siete días siguientes o hasta el cierre indicado en Ajustes. El bloque de eventos aparece 12 horas antes de cada actividad y se oculta al completar la última que esté visible. Las marcas pertenecen a su ronda. **Martillomanía:** No aplica multiplicadores ni fórmulas extra en el software; los tiempos recibidos en el JSON ya incluyen cualquier reducción aplicada por el juego.

**Notificaciones, planeación humana y protección anti-saturación.**

* **Umbrales de preaviso configurables:** Dado que el usuario utiliza los temporizadores para planificar con antelación qué farmear o mejorar antes de cambiar entre sus 16 cuentas, los preavisos sonoros no son fijos. En **Opciones del Sistema**, el usuario define exactamente cuántos minutos antes desea recibir preaviso (ej. `15 min`, `10 min`, `5 min`, `2 min`, `1 min` o personalizado en minutos, pudiendo activar varios o desactivarlos) tanto para mejoras aceleradas como normales.
* **Disparo de vencimiento:** Al llegar a `00:00` (detectado dentro de los primeros 10 s para mejoras o 15 s para Forja/Reloj), emite tono principal (aldea principal), tono auxiliar (aldea nocturna, Forja, Reloj) o tono de ayudante (al quedar libre). Bonus Estelar no emite sonido.
* **Protección anti-saturación configurable (Rate Limiting):** Durante sesiones con múltiples cuentas aceleradas, el motor de audio aplica una cadencia mínima global configurable por el usuario (**`1`, `2`, `3`, `4` o `5` segundos** entre disparos sonoros, con `2 s` por defecto) y agrupa vencimientos simultáneos dentro de esa ventana en una sola alerta consolidada, evitando colapsos de audio o saturación de interfaz.
* **Avisos transitorios:** Mensajes de estado (importación, guardado, errores, copiado) visibles durante ~4 segundos sin bloquear la interacción.

## 3. Flujo de Carga Automática y Sincronización Multiplataforma ($0 Costo)

**Origen y almacenamiento.** La aplicación lee capturas JSON UTF-8 desde el portapapeles o desde archivos de primer nivel en una carpeta configurada por el usuario. No se conecta directamente a los servidores del juego ni automatiza acciones dentro del juego.

| Archivo / Fuente | Contenido y función |
| :--- | :--- |
| Portapapeles / Carpeta vigilada | Objeto JSON individual por captura (`tag` y `timestamp` obligatorios). Sondeo de portapapeles cada `0.5 s` en Windows y `1 s` en Linux (más eventos del sistema); sondeo de carpeta cada `10 s` (primer nivel, sin subdirectorios). |
| Base local (SQLite en modo WAL) | Almacenamiento transaccional principal para las 16 cuentas, historiales, auditoría, mantenimientos y cola de sincronización pendiente. |
| `catalogo_es_mx.json` | Único archivo maestro de nombres oficiales en español de México por ID numérico. |
| `reglas_juego.json` | Reglas externas de capacidades, aceleraciones, ayudantes y máximos por Ayuntamiento. |
| `config.json` | Preferencias locales, ruta de carpeta de importación, configuración de alertas, paleta de colores semánticos y estado de vinculación de nube. |

**Validación y atomicidad.**

1. Exigir objeto JSON válido, `tag` válido y `timestamp` entero positivo dentro de rango interoperable (`1` a `9 007 199 254 740 991` s).
2. Rechazar capturas con `timestamp <= timestamp_actual` de esa etiqueta (duplicadas o antiguas). Archivos incompletos o corruptos se omiten sin detener el resto ni alterar el estado previo.
3. Preservar metadatos del usuario (`customName`, `order`, `tasks`, `hideBB`, `hidePets`, `muteAlerts`, `syncVersions`, inventario e historial) al aplicar una captura nueva.
4. Ejecutar escrituras locales mediante transacciones atómicas (SQLite WAL o sustitución atómica de archivo temporal) protegiendo contra sobrescrituras vacías.

**Sincronización automática entre dispositivos (Google Drive `appDataFolder` + OAuth 2.0 PKCE).**

Para permitir que el desarrollador y miles de usuarios públicos sincronicen sus cuentas automáticamente entre múltiples PC (Windows/Linux) y celulares (Android) **sin costo de servidores ni bases de datos centrales**, la sincronización utiliza la propia cuenta de Google Drive de cada usuario:

* **Vinculación en 1 clic:** En **Opciones del Sistema**, el usuario pulsa **"Conectar con Google Drive"**, completa el inicio de sesión estándar de Google en el navegador del sistema (flujo OAuth 2.0 con PKCE, sin necesidad de crear proyectos de desarrollador ni configurar claves) y autoriza únicamente el alcance `drive.appdata`.
* **Almacenamiento privado oculto:** **Cokencio** lee y escribe automáticamente un archivo de estado (`cokencio_sync.json`) dentro de la carpeta oculta de aplicaciones (`appDataFolder`) del Google Drive personal del usuario, sin ensuciar sus carpetas visibles ni requerir pasos manuales de exportación o descarga.
* **Fusión sin conflictos (*Field-Level Merge*):**
  * Los datos de juego de cada cuenta provienen de la captura con mayor `timestamp`.
  * Los metadatos editables (`customName`, `order`, `tasks`, `events`, `trackers`, `hideBB`, `hidePets`, `muteAlerts`, inventario e historiales) se fusionan campo por campo mediante marca de tiempo de edición (`ms`) y versión incremental (`syncVersions`), con desempate determinista por representación canónica ordenada si las marcas son iguales.
  * Los cambios locales pendientes se guardan en SQLite y se suben automáticamente en segundo plano al recuperar conexión.
* **Modo Offline / Alternativo:** Si el usuario no conecta Google Drive, **Cokencio** funciona al 100 % en modo local y ofrece además exportación/importación de respaldo completo en archivo `.json`.

## 4. Acciones del Usuario y Exportación

| Área | Operaciones |
| :--- | :--- |
| **Modos de vista** | Alternar en 1 clic entre **Vista Resumida (Radar de Disponibilidad)** y **Vista Detallada**, filtrar cuentas por disponibilidad de puestos y ordenar por urgencia o por orden manual. |
| **Cuentas y tablero** | Renombrar cuenta, reordenar posición (`Subir`/`Bajar`), configurar `2` a `5` columnas en vista detallada, ocultar/mostrar mascotas o aldea nocturna, silenciar alertas por cuenta, gestionar tareas y marcar recordatorios de eventos. |
| **Importación** | Pegar captura manual desde portapapeles, activar/desactivar escucha automática, seleccionar carpeta monitorizada y consultar estado de escucha. |
| **Tiempos rápidos** | Configurar duración (`HHMM`) o asignar `23 h` en Forja, Bonus Estelar y Torre del Reloj. |
| **Inventario** | Buscar por nombre o ID, filtrar por aldea o mejoras activas, ver distribución por nivel, añadir/editar/quitar copias en inventario manual, mover cantidades entre niveles sin alterar el total y resolver coincidencias inciertas del historial. |
| **Catálogo (`es-MX`)** | Buscar por ID o nombre, registrar o corregir directamente el nombre oficial en español de México de cualquier ID (incluyendo edición directa al hacer clic sobre un ID desconocido de TH19+), importar actualización de `catalogo_es_mx.json` y copiar IDs. |
| **Opciones, alertas y colores** | Conectar/desconectar Google Drive en 1 clic, configurar los minutos exactos de preaviso, la cadencia anti-saturación de audio (`1` a `5` s), los tonos de alarma y la **paleta de colores semánticos**; abrir el **Panel de Control de Alertas** para inspeccionar todas las alarmas programadas de las 16 cuentas, silenciar cuentas y validar la cola de audio. |
| **Auditoría y exportación** | Consultar desfases, registrar/quitar intervalos de mantenimiento, copiar reporte en Markdown, limpiar historial y exportar tabla de progreso de héroes (formato enriquecido y tabulado). |

**Exportación de héroes.** Ayuntamiento y héroes leídos desde `reglas_juego.json` (por defecto: Ayuntamiento `1000001`, Rey `28000000`, Reina `28000001`, Príncipe `28000006`, Centinela `28000002`, Luchadora `28000004` y Duke `28000007`). $\text{Diferencia} = \max(0, \text{máximo configurado} - \text{nivel actual})$. Destacar máximo cumplido en verde, TH18 en dorado y TH17 en azul (TH19+ editable directamente en `reglas_juego.json` sin recompilar).

| Ayuntamiento (plantilla inicial) | Rey | Reina | Príncipe | Centinela | Luchadora | Duke |
| :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| 18 | 110 | 110 | 95 | 85 | 55 | 25 |
| 17 | 110 | 110 | 95 | 85 | 55 | 25 |
| 16 | 95 | 95 | 80 | 70 | 45 | 20 |
| 15 | 90 | 90 | 70 | 65 | 40 | 10 |
| 14 | 80 | 80 | 60 | 55 | 30 | 0 |
| 13 | 75 | 75 | 50 | 50 | 25 | 0 |
| 12 | 65 | 65 | 40 | 40 | 0 | 0 |
| 11 | 50 | 50 | 0 | 20 | 0 | 0 |

## 5. Requisitos de Rendimiento

* **Capacidad nominal:** Soportar **16 cuentas simultáneas** (176 puestos de seguimiento, 48 temporizadores rápidos, ayudantes e inventarios agrupados) sin descartar datos excedentes ni bloquear la interfaz.
* **Renderizado eficiente:** Actualizar relojes visibles cada `1 s` recalculando solo los valores visibles que cambien, con renderizado virtualizado para evitar saturación gráfica.
* **Concurrencia aislada:** Ejecutar vigilancia de portapapeles, escaneo de carpeta, validación JSON, persistencia SQLite y sincronización Google Drive en hilos secundarios fuera del hilo de interfaz. Los errores en una cuenta, red o archivo nunca paralizan las demás.
* **Caché de proyecciones:** Calcular el instante de término una sola vez por mejora al importar o cambiar configuración, reutilizándolo en cada fotograma hasta la siguiente modificación.

## 6. Especificación de Interfaz, Estética y Flujos de Usuario

### 6.1. Principios Visuales y Paleta Semántica Configurable

* **Estética tipográfica sin iconos:** La interfaz prescinde de iconos decorativos (sin dibujos de rayos, pociones, martillos, lunas ni altavoces). Toda la información se comunica mediante **tipografía monoespaciada tabular** para cifras y relojes (`05h 53m`), **etiquetas textuales breves y nítidas** (`LIBRE`, `x10`, `x24`, `ACTIVO`, `DESCANSANDO`, `SILENCIADA`) y acentos de color controlados.
* **Jerarquía semántica de 4 estados (personalizable en Opciones del Sistema):** Cada tarjeta o fila adopta un único color dominante según su mayor urgencia. El usuario puede elegir o personalizar en **Opciones del Sistema** los colores asociados a cada uno de estos 4 estados (con opción de restaurar los valores predeterminados):
  1. **Acción requerida (Libre / Vencido) — Predeterminado: Verde esmeralda (`#10B981`):** Borde iluminado y etiqueta `LIBRE` o `+Xh inactivo` de alto contraste. Indica disponibilidad inmediata para gastar recursos.
  2. **Inminente (dentro de ventana de preaviso) — Predeterminado: Ámbar (`#F59E0B`):** Barra de progreso y reloj resaltados para preparar el cambio de cuenta.
  3. **Acelerado activo (Poción / Refrigerio / Ayudante) — Predeterminado: Cian (`#06B6D4`) o Violeta (`#8B5CF6`):** Indica qué cuentas están consumiendo potenciadores actualmente.
  4. **En curso normal — Predeterminado: Neutro / Pizarra (`#64748B` sobre fondo oscuro):** Texto legible sin bordes brillantes para no distraer la atención de las cuentas accionables.

### 6.2. Barra Superior y Menú Lateral

**Barra superior (izquierda a derecha):**

1. Botón **`MENU`** (abre/cierra el panel lateral izquierdo; clic fuera o `Escape` lo cierra).
2. Identidad **Cokencio** + indicador textual de escucha (`ESCUCHA ACTIVA` en verde / `ESCUCHA INACTIVA` en ámbar; conmuta con `Alt + clic` en escritorio o pulsación directa sobre el indicador).
3. Selector de modo de tablero: **`[Vista Resumida]`** | **`[Vista Detallada]`**.
4. Barra de filtros rápidos por disponibilidad: **`[Todas (16)]`** · **`[Constructores libres]`** · **`[Lab libre]`** · **`[Mascotas libres]`** · **`[Ayudantes libres]`** · **`[Aceleradas]`** + botón **`[Ordenar: Urgencia / Manual]`**.
5. Accesos directos: **`Inventario`**, indicador interactivo de nube (**`Drive Conectado`** / **`Sincronizando...`** / **`Modo Offline`** / **`Reconectar Drive`**) y **`Alertas [N]`** (abre historial de notificaciones de sesión y limpia el contador de no leídas).

**Opciones del Menú Lateral:**

* **Cargar Portapapeles:** Importa manualmente el JSON actual del portapapeles.
* **Exportar a Excel (`Alt + E`):** Copia la tabla de progreso de héroes al portapapeles.
* **Columnas (Vista Detallada):** Selector `2`, `3`, `4` (predeterminado), `5`.
* **Control y Validación de Alertas:** Abre el panel consolidado de alarmas de las 16 cuentas.
* **Opciones del Sistema:** Volumen general (`10–100 %`), selección y prueba de los 3 tonos (`Principal`, `Auxiliar`, `Ayudante`), **configuración de tiempos de preaviso en minutos**, **cadencia anti-saturación de audio (`1`, `2`, `3`, `4` o `5` segundos entre sonidos)**, **personalización de colores de los 4 estados semánticos**, vinculación con **Google Drive** y ruta de carpeta JSON.
* **Gestor de Cuentas:** Renombrar cuentas, reordenar (`Subir` / `Bajar`) y alternar silencio individual.
* **Catálogo Oficial (es-MX):** Gestión del archivo único `catalogo_es_mx.json` (buscar, registrar/corregir IDs nuevos como TH19+ e importar actualizaciones).
* **Auditoría de Desfases:** Revisión de desfases detectados y gestión de intervalos de mantenimiento excluidos.

### 6.3. Vista Resumida (Radar de Disponibilidad de 16 Cuentas)

Diseñada para visualizar **las 16 cuentas simultáneamente en una sola pantalla** sin desplazamiento excesivo:

* Muestra una cuadrícula compacta o tabla densa de 16 filas/tarjetas mínimas.
* Cada elemento presenta únicamente:
  * **Nombre de cuenta** y etiqueta de estado dominante (`LIBRE`, `ACELERADA x10`, `EN CURSO`, `SILENCIADA`).
  * **Contadores de disponibilidad:** `Const: X/6 libres` · `Lab: Libre / Ocupado` · `Masc: Libre / Ocupado` · `Ayud: X libres` · `Noct: X/2`.
  * **Próximo vencimiento:** El temporizador más cercano a terminar de toda esa cuenta y qué elemento es.
* Al hacer clic sobre cualquier cuenta en la Vista Resumida, se abre su ficha completa (o navega a ella en Android).

### 6.4. Vista Detallada (Tarjeta de Cuenta)

Cada tarjeta muestra en orden vertical (con bloques colapsables si no tienen pendientes):

1. **Encabezado:** Nombre visible, etiqueta `#TAG`, botones **`Inventario`**, **`Silenciar`**, y casillas **`Ocultar Mascotas`** y **`Ocultar Nocturna`**.
2. **Banner de preaviso activo:** Visible solo cuando una mejora entra en la ventana de preaviso configurada por el usuario, mostrando elemento, cuenta regresiva y estado de poción.
3. **Recordatorios de eventos:** Casillas activas según calendario (`Hacer Asaltos`, `Completar Puntos`, `Reclamar Recompensas`).
4. **Tareas:** Contador, campo `Nueva tarea...` (`Enter` para añadir) y lista con casillas para completar y retirar.
5. **Tiempos Rápidos:** Tres celdas (`Forja`, `Bonus`, `Reloj`). Clic normal edita `HHMM` directamente en la tarjeta. En escritorio, `Alt + clic` o mantener pulsado el botón del ratón programa 23 h. En pantalla táctil, la pulsación larga ofrece el mismo atajo. Sin plazo vigente, la celda muestra **Libre**.
6. **Ayudantes:** Estado textual (`Trabajando Xm`, `Descansando Xh Ym`, `LIBRE`) y marca de recurrencia si aplica.
7. **Grupos de mejoras:** `Constructores`, `Laboratorio`, `Mascotas`, `Constructores Nocturnos` y `Lab. Estelar`. Cada fila muestra nombre oficial (desde `catalogo_es_mx.json`), etiquetas de aceleración/ayudante (`x10`, `Ayud. Nv.8`), progresión de nivel (`12 -> 13`), barra proporcional de progreso y tiempo restante. Clic sobre una fila copia su ID (y si el ID es desconocido, permite asignarle su nombre en `catalogo_es_mx.json` al instante).

### 6.5. Panel de Control y Validación de Alertas (en Menú)

Panel dedicado para auditar y controlar el comportamiento sonoro de las 16 cuentas antes y durante sesiones intensivas:

* **Cola cronológica global:** Lista unificada de todas las alertas próximas (preavisos y vencimientos) de las 16 cuentas ordenadas de más cercana a más lejana, mostrando `Hora exacta`, `Cuenta`, `Elemento` y `Tipo de tono`.
* **Interruptores rápidos:** Botón maestro **`Silenciar Todo (Solo Visual)`**, interruptor **`Pausar Preavisos (Solo Vencimientos)`** y casilla de silencio individual por cada una de las 16 cuentas.
* **Validador de audio:** Control de prueba para disparar individualmente los tonos `Principal`, `Auxiliar` y `Ayudante`, además de un botón **`Simular Ráfaga (Validar Anti-Saturación)`** que verifica el correcto funcionamiento de la cadencia configurada (`1–5 s`) antes de acelerar cuentas.

### 6.6. Ciclo de Vida de Ventana, Instancia Única y Multiplataforma

* **Instancia única estricta (Escritorio Windows y Linux):** **Cokencio** garantiza mediante un mecanismo IPC local (socket Unix / Named Pipe) que **nunca se abran múltiples instancias** del programa. Si el usuario ejecuta nuevamente el binario o presiona su acceso rápido global del escritorio (por ejemplo, `Super + 1`), la segunda ejecución detecta la instancia activa, le envía una señal de activación y termina inmediatamente sin abrir otra ventana.
* **Comportamiento al minimizar, cerrar e invocar (`Super + 1`):**
  * **Al pulsar el botón de cerrar (`×`) o minimizar:** La ventana principal se oculta a la bandeja del sistema (*System Tray*) manteniendo activos en segundo plano el seguimiento de las 16 cuentas, la vigilancia de portapapeles/carpeta, la sincronización con Google Drive y las alertas sonoras.
  * **Al invocar la aplicación (desde `Super + 1`, lanzador o clic en bandeja):** La instancia existente restaura su ventana desde la bandeja, la desminimiza, la trae al primer plano y le otorga el foco del sistema operativo.
  * **Salida definitiva:** La aplicación solo finaliza su proceso por completo mediante la opción explícita **`Salir Completamente`** del menú de bandeja del sistema (o combinación `Ctrl + Q` con la ventana enfocada).
* **Atajos de teclado (Escritorio):** `Alt + E` exporta héroes, `Enter` confirma formularios, `Escape` cierra cuadros modales activos.
* **Android (Móvil táctil):** Reutiliza el 100 % del núcleo de cálculo, almacenamiento SQLite, sincronización Google Drive y catálogo `catalogo_es_mx.json`. Adapta la interfaz a disposición vertical con navegación inferior entre **Radar (16 cuentas)**, **Detalle de Cuenta**, **Inventario** y **Alertas**, reemplazando cualquier atajo de teclado (`Alt + clic`) por acciones táctiles explícitas (pulsación larga o botones directos en pantalla).

## 7. Estándares de Ingeniería, Higiene del Repositorio y Compilación Local

* **Estructura del proyecto.** Las rutas siguientes son relativas a la raíz del repositorio.
  ```text
  Cokencio/
  ├── crates/
  │   ├── cokencio-domain/    # Lógica pura, fórmulas UTC, auditoría y tests unitarios
  │   ├── cokencio-storage/   # SQLite (WAL), Google Drive API (appDataFolder) y cola de carga
  │   └── cokencio-ui/        # Interfaz nativa en Rust (sin iconos decorativos) + IPC instancia única
  ├── defaults/               # Plantillas limpias de ejemplo (versionadas en Git)
  │   ├── config.example.json
  │   ├── catalogo_es_mx.json
  │   └── reglas_juego.json
  ├── dist/                   # Ejecutables finales compilados localmente (excluido de Git)
  ├── build.sh                # Script local de compilación para Linux, Windows y Android
  ├── .gitignore
  ├── Cargo.toml              # Workspace raíz
  ├── README.md               # Instalación, atajos y uso rápido
  ├── SPEC.md                 # Especificación funcional definitiva
  └── CHANGELOG.md            # Registro breve por versión
  ```
* **Control estricto de archivos (Cero basura generada):** La IA tiene terminantemente prohibido crear archivos auxiliares de notas, resúmenes temporales (`RESUMEN.md`, `CAMBIOS.md`), respaldos duplicados o scripts sueltos fuera de la estructura oficial del workspace.
* **Compilación local en RAM (`tmpfs`) para proteger el SSD:** No se utilizan colas remotas de GitHub Actions para compilar; todo se compila localmente aprovechando el procesador multinúcleo y los 32 GB de RAM mediante `CARGO_TARGET_DIR=/tmp/cokencio-target` (evitando escritura masiva en el SSD y lentitud en HDD), copiando únicamente los artefactos finales (`cokencio` para Linux, `cokencio.exe` para Windows y `cokencio.apk` para Android) hacia `dist/`.
* **Higiene Git y `.gitignore`:** El repositorio excluye desde su creación `target/`, `dist/`, bases de datos SQLite locales (`*.db`, `*.sqlite*`), archivos de datos reales de cuentas, configuraciones locales de usuario (`config.json`), tokens OAuth y artefactos compilados. No subir datos reales de aldeas al repositorio.
* **Estándar de calidad Rust:** Todo código entregado debe compilar sin advertencias bajo `cargo clippy -- -D warnings`, respetar el formato estándar (`cargo fmt`), evitar `.unwrap()`/`.expect()` en rutas de ejecución real (usando `thiserror` para errores tipados) y contar con pruebas unitarias (`cargo test`) para toda fórmula matemática, regla de auditoría y fusión de sincronización.
