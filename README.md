# Cokencio

Gestor nativo de aldeas para Linux, Windows y Android. Importa capturas JSON desde el portapapeles o una carpeta. SQLite conserva los datos localmente y Drive es opcional.

Cokencio es un proyecto comunitario independiente y sin aval de Supercell. Clash of Clans y sus marcas pertenecen a sus titulares. [Política de contenido de fans de Supercell](https://supercell.com/en/fan-content-policy/)

El código original de Cokencio se ofrece bajo la licencia MIT. Consulta [LICENSE](LICENSE) para el texto de la licencia y [NOTICE](NOTICE) para la procedencia de los datos del catálogo.

## Compilar

Usa Rust 1.92 o posterior. El script escribe los intermedios en `/tmp/cokencio-target` y copia los ejecutables finales a `dist/`. Para compilar en RAM, el sistema debe montar `/tmp` en `tmpfs`.

| Comando | Resultado |
| --- | --- |
| `./build.sh run` | Verifica, compila y abre Cokencio con el perfil persistente |
| `./build.sh linux` | `dist/cokencio` |
| `./build.sh linux-appimage` | AppImage de Linux y suma SHA-256 en `dist/` |
| `./build.sh launcher` | Instala el lanzador de Cokencio para el usuario de escritorio |
| `./build.sh windows` | Ejecutable, ZIP de distribución y suma SHA-256 en `dist/` |
| `./build.sh android-lib` | Bibliotecas nativas arm64 y x86_64 en el directorio de compilación |
| `./build.sh android` | `dist/cokencio.apk` |
| `./build.sh check` | Formato y Clippy |
| `./build.sh test` | Pruebas del workspace |

En Linux instala el compilador C, `pkg-config` y los encabezados de ALSA. La interfaz usa un controlador OpenGL y la bandeja requiere un escritorio con StatusNotifierItem. El almacén de credenciales usa el servicio Secret Service de la sesión. En Windows, para compilación cruzada desde Linux, instala el toolchain MinGW-w64 y añade `x86_64-pc-windows-gnu` a Rust. Para un toolchain MSVC local selecciona `COKENCIO_WINDOWS_TARGET=x86_64-pc-windows-msvc`.

### Distribución para Linux

Descarga `cokencio-linux-x86_64.AppImage` desde Releases, dale permiso de ejecución con `chmod +x cokencio-linux-x86_64.AppImage` y ábrelo. Contiene las plantillas y usa la carpeta habitual de datos de Cokencio. El sistema aporta ALSA, los controladores gráficos y el servicio de credenciales para Drive. La edición compilada en Fedora 45 requiere glibc 2.43 o posterior. Si FUSE no está disponible, inicia el AppImage con `--appimage-extract-and-run`. [Documentación de AppImage](https://docs.appimage.org/user-guide/troubleshooting/fuse.html)

Para generarlo localmente, instala ImageMagick y [appimagetool](https://github.com/AppImage/appimagetool). Ejecuta `./build.sh linux-appimage`. Puedes indicar un ejecutable con `APPIMAGETOOL` y un runtime local con `APPIMAGE_RUNTIME_FILE`.

### Distribución para Windows

Desde Fedora, instala MinGW-w64, la biblioteca estándar Rust del target de Windows y Python 3. Si usas Rust del sistema, instala `mingw64-gcc` y `rust-std-static-x86_64-pc-windows-gnu` de la misma versión que tu compilador Rust. Si usas Rustup, añade el target con `rustup target add x86_64-pc-windows-gnu`.

Ejecuta `./build.sh windows`. El script genera `dist/cokencio.exe`, `dist/cokencio-x86_64-pc-windows-gnu.zip` y su archivo `.sha256`. Publica el ZIP y su suma en GitHub Releases. El ZIP incluye la carpeta `defaults`, necesaria para iniciar un perfil nuevo, y los avisos de licencia. En Windows, extrae el ZIP completo y abre `cokencio.exe`. Puedes usar las funciones locales directamente. Para habilitar Drive, sigue la configuración de la sección correspondiente.

En Android instala el SDK, NDK, herramientas de compilación para API 35, `cargo-ndk` y `cargo-apk`. Añade los targets Rust `aarch64-linux-android` y `x86_64-linux-android`. La compilación de APK usa firma de depuración por defecto. Para distribuir, ejecuta con `COKENCIO_ANDROID_RELEASE=1` y configura externamente `CARGO_APK_RELEASE_KEYSTORE` y `CARGO_APK_RELEASE_KEYSTORE_PASSWORD`.

En escritorio, inicia el ejecutable desde el repositorio o configura `COKENCIO_DEFAULTS_DIR` para localizar las plantillas de instalación. `COKENCIO_DATA_DIR` permite elegir un directorio de datos diferente. Android carga las plantillas como recursos de la APK y guarda los datos en el directorio privado de la aplicación.

Después de cada cambio, ejecuta `./build.sh run` desde tu sesión gráfica de Linux. El script verifica el formato, ejecuta las pruebas y Clippy, actualiza `dist/cokencio`, cierra las instancias anteriores y abre esa compilación con el mismo perfil que usa el lanzador. Las cuentas importadas quedan en SQLite al cerrar Cokencio. En Linux, la ruta predeterminada es `${XDG_DATA_HOME:-$HOME/.local/share}/cokencio`. Cargo usa un trabajo a la vez por defecto, incluso al compilar para otras plataformas.

## Primer uso

1. Abre **Pegar**, revisa la captura en el editor desplazable y pulsa **Importar JSON**. En **Ajustes → Interfaz → Portapapeles** puedes activar la escucha automática y elegir **Mostrar siempre el botón Pegar**. El botón se oculta cuando la escucha funciona y vuelve si falla la lectura o la importación. La escucha requiere el prefijo `{"tag`. En **Datos y Drive** puedes seleccionar una carpeta para importar capturas.
2. Abre **Radar** para ver plazas disponibles y el siguiente vencimiento. Los vencimientos pendientes se apilan arriba, con el más reciente primero. Pulsa una cuenta para ver sus tareas, mejoras y temporizadores.
3. En **Ajustes → Datos y Drive → Archivos** puedes importar una captura JSON, migrar `cuentas_coc_web.json`, importar un diccionario, o restaurar y exportar respaldos. La migración se ejecuta una vez y fusiona los datos con las cuentas existentes.
4. Desde **Cuentas**, pulsa **Historial** para abrir o cerrar el panel. **Próximos avisos** muestra cuánto falta, la cuenta y el elemento de cada aviso. Ahí también puedes abrir el laboratorio para simular ráfagas con cuentas de prueba. Configura los preavisos en **Ajustes → Sonido y avisos** y pulsa **Probar** junto a un tono.
5. Usa **Ajustes → Interfaz → Pestañas visibles** para mostrar u ocultar Radar, Inventario, Catálogo y Auditoría. Pulsa **Guardar ajustes** para conservar la selección.

En **Ajustes → Sonido y avisos**, activa **Leer avisos individuales** y guarda. **Probar voz** reproduce un ejemplo. La voz anuncia la cuenta y la actividad cuando el aviso está separado de otros por más de la cadencia configurada. En **Voz neuronal Piper** puedes indicar el ejecutable y el modelo ONNX con su archivo `.onnx.json` contiguo. Cokencio también detecta `es_MX-claude-high.onnx` en el subdirectorio `voices` del perfil y busca allí `piper-env/bin/piper` en Linux o `piper-env/Scripts/piper.exe` en Windows. Sin un modelo configurado usa `espeak-ng` en Linux y la voz de escritorio en español en Windows. [Documentación de Piper](https://github.com/OHF-Voice/piper1-gpl/blob/main/docs/CLI.md) · [Modelo de español de México](https://huggingface.co/rhasspy/piper-voices/tree/main/es/es_MX/claude/high)

Para recordar la compra semanal del martillo de construcción, abre la cuenta y pulsa **Iniciar plazo de 7 días** en **Tienda de medallas**. Usa **Editar tiempo** para ingresar el plazo en formato `días:horas:minutos`, por ejemplo `01:03:27`. Al vencer aparece **Comprar martillo de construcción** en Actividades y en el historial. Marcar la compra inicia el siguiente plazo.

## Catálogo e inspección de capturas

La plantilla `defaults/catalogo_es_mx.json` incluye etiquetas descriptivas de Cokencio en español. Usa únicamente identificadores de elementos y sus categorías observadas en capturas, como edificios, tropas y mascotas. Las etiquetas genéricas distinguen elementos de una misma categoría, como «Mascota 007». El número forma parte de la etiqueta y el Catálogo muestra también el ID completo. El Catálogo separa las aldeas en bloques y agrupa cada bloque por tipo de elemento. Los edificios se agrupan además por función, tanto en Catálogo como en Inventario. El Catálogo oculta obstáculos, decoraciones, aspectos, paisajes, piezas de la Capital y gestos. En **Catálogo**, usa **Editar** para cambiar una etiqueta. Para añadir un ID, escríbelo en la búsqueda y pulsa **Nombrar ID**. Las instalaciones existentes conservan los nombres que ya tienen en su perfil. [Procedencia del catálogo](NOTICE)

Ejecuta `./dist/cokencio --inspeccionar archivo.json` o `wl-paste -n | ./dist/cokencio --inspeccionar`. La salida JSON incluye un índice de IDs y nombres por categoría y ordena las mejoras por vencimiento. Los IDs sin traducción tienen nombre `null`. Trata el informe como dato del perfil, ya que puede incluir nombres y otros campos de la captura.

## Archivos del repositorio

Git incluye el código de `crates/`, los manifiestos de Cargo, las plantillas de `defaults/`, el script de compilación y la documentación. Mantén las capturas, los respaldos, la configuración personal, las bases SQLite y las credenciales OAuth en el perfil local. Los ejecutables de `dist/` se generan al compilar y se distribuyen como archivos de cada versión.

## Máximos de la aldea nocturna

La detección consume el inventario de la captura y una lista completa y verificada de niveles y cantidades máximas en el `reglas_juego.json` del perfil. El catálogo de nombres sirve para identificar los IDs. La tabla de máximos se revisa cuando el juego cambia los niveles, las unidades o las cantidades disponibles.

En `groups.nightBuilders.maxima` registra `buildings2`, `traps2` y `heroes2`. En `groups.starLab.maxima` registra `units2`. Cada categoría contiene un mapa del ID de la captura a un objeto con `level` y `count`. Una categoría sin elementos se declara con `{}`. Una ficha válida exige el ID, nivel y número de copias de cada elemento. Reinicia Cokencio después de editar las reglas. El grupo muestra **Nada por mejorar** cuando la captura coincide con toda su tabla y sus mejoras activas han terminado. Si falta la tabla, una unidad o una copia, se sigue mostrando la disponibilidad de los puestos. Las plantillas incluyen los grupos y el detector, con las tablas pendientes de completar.

## Juegos del Clan y Capital

En **Cuentas** puedes marcar los puntos de **Juegos del Clan**, los asaltos de **Capital** y las **Recompensas** reclamadas durante sus ventanas. El bloque de eventos está debajo de los relojes. Aparece 12 horas antes y se oculta cuando marcas el último evento visible. Las marcas se guardan por ronda. El plazo de reclamación se muestra en las tarjetas pendientes. **Ajustes → Cierre de recompensas** acepta la fecha y hora local del juego. Con el campo vacío, la tarjeta muestra el plazo estimado durante la ventana de reclamación.

## Atajos de escritorio

| Atajo | Acción |
| --- | --- |
| Clic sobre un tiempo rápido | Escribir `HHMM` en la tarjeta y guardar con Enter |
| `Alt + clic` o clic sostenido sobre un tiempo rápido | Programar 23 horas |
| `Alt + E` | Copiar tabla de héroes compatible con hojas de cálculo |
| `Enter` | Confirmar formularios |
| `Esc` | Cerrar cuadros |
| `Ctrl + Q` | Salir completamente |

Reejecutar el programa avisa a la instancia del perfil actual. Para invocarla con `Super + 1`, configura ese acceso en el escritorio para iniciar el ejecutable. Cerrar o minimizar envía la ventana a la bandeja. Usa «Mostrar Cokencio» para restaurarla y «Salir completamente» o Ctrl + Q para salir. En Linux, la ventana usa X11 o XWayland si hay un servidor X disponible. En una sesión Wayland sin servidor X, cerrar minimiza en la barra de tareas.

## Google Drive

Para sincronizar entre equipos de escritorio, usa **Ajustes → Datos y Drive → Google Drive → Conectar con Google** y autoriza la misma cuenta de Google en cada equipo.

Cada instalación actualizada guarda sus cambios en su propio archivo de la carpeta privada de Drive. Al leer, Cokencio fusiona esos archivos con el respaldo anterior `cokencio_sync.json`. Actualiza Cokencio en todos tus equipos para que reciban los cambios escritos con este formato.

Drive sube los cambios pendientes, como nuevas capturas, ediciones y mejoras terminadas. En reposo consulta si hay cambios de otros equipos una vez por minuto y mantiene el indicador en **Conectado** mientras la conexión funcione.

El responsable de la distribución prepara el cliente OAuth una vez. Para distribuir el botón **Conectar con Google**, genera el servicio con `./build.sh auth-worker`. Este comando requiere el target de Rust `wasm32-unknown-unknown` y `wasm-bindgen` 0.2.130. Despliega con Wrangler desde `/tmp/cokencio-target/auth-worker` y configura `COKENCIO_OAUTH_CLIENT_ID` y `COKENCIO_OAUTH_CLIENT_SECRET` en el servicio. Para compilar los paquetes de escritorio, proporciona el ID público en `COKENCIO_LOGIN_CLIENT_ID` y la URL HTTPS de `/token` en `COKENCIO_LOGIN_TOKEN_ENDPOINT`. La credencial permanece en el servidor y el navegador hace la autorización en Google. La versión publicada 0.1.0 usa la configuración manual.

1. Crea un proyecto en Google Cloud y habilita la **API de Google Drive**. [API de Google Drive](https://console.cloud.google.com/apis/library/drive.googleapis.com)
2. Configura la pantalla de consentimiento. Usa audiencia **Externa** para cuentas personales y agrega tu cuenta como usuario de prueba mientras el proyecto esté en modo de prueba. Añade el permiso `https://www.googleapis.com/auth/drive.appdata` en **Acceso a datos**. [Guía de consentimiento](https://developers.google.com/workspace/guides/configure-oauth-consent) · [Carpeta privada de la aplicación](https://developers.google.com/workspace/drive/api/guides/appdata)
3. Crea un cliente de tipo **Aplicación de escritorio** y descarga su JSON. Para una prueba local, abre **Configuración avanzada → Cargar cliente OAuth de escritorio** e indica la ruta al JSON. Cokencio conserva la credencial importada en el almacén de credenciales del sistema y abre el navegador para autorizar la conexión. [Google OAuth para escritorio](https://developers.google.com/identity/protocols/oauth2/native-app)
4. Para una instalación local o administrada de escritorio, puedes colocar la configuración del cliente autorizado junto al ejecutable con el nombre `client_secret_cokencio.json`. Mantén ese archivo y los tokens fuera del repositorio y de las descargas públicas. Las instalaciones administradas también pueden usar `COKENCIO_OAUTH_CLIENT_ID` y `COKENCIO_OAUTH_CLIENT_SECRET`. [Buenas prácticas de credenciales OAuth](https://developers.google.com/identity/protocols/oauth2/resources/best-practices#handle-client-credentials-securely)

El modo **Prueba** con audiencia externa sirve para comprobar la conexión. Google caduca a los siete días los tokens de renovación emitidos en ese modo para Drive. Configura la audiencia para producción antes de ofrecer la sincronización a usuarios finales. [Vigencia de los tokens OAuth](https://developers.google.com/identity/protocols/oauth2#expiration)

En Android, `oauthClientId` y `oauthRedirect` se pueden configurar en **Ajustes** o en el JSON local. La APK recibe `mx.cokencio.app://oauth/callback` y entrega el enlace a la instancia vigente por el punto de entrada nativo. Usa un cliente que Google autorice para ese retorno. Si la distribución utiliza otro URI, adapta también el filtro de intents del paquete. El flujo valida estado y PKCE en Rust. Android Keystore protege la clave AES-GCM que cifra el token local. Si Android cierra el proceso mientras el navegador está abierto, vuelve a iniciar la vinculación.

## Antes de publicar

1. Revisa la lista final del commit con `git diff --cached --name-only`. Mantén los clientes OAuth, los tokens, las capturas, las bases SQLite y los respaldos fuera del repositorio. Usa capturas ficticias en cualquier ejemplo.
2. Ejecuta `cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings` y `cargo test --locked --workspace` con `CARGO_TARGET_DIR=/tmp/cokencio-target`. Revisa las dependencias de `Cargo.lock` con `cargo audit` antes de publicar una versión. [RustSec](https://rustsec.org/)
3. Comprueba primero una instalación con un perfil de prueba en cada plataforma que vayas a distribuir. Verifica el arranque, una importación y, si se incluye Drive, el primer enlace y una actualización desde dos dispositivos de prueba.
4. Activa las alertas de Dependabot y la protección contra el envío de secretos en GitHub. [Alertas de Dependabot](https://docs.github.com/en/code-security/concepts/supply-chain-security/dependabot-alerts) · [Protección contra el envío de secretos](https://docs.github.com/en/code-security/concepts/secret-security/push-protection)
