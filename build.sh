#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")"
export CARGO_TARGET_DIR=/tmp/cokencio-target
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}"

linux_build() {
  cargo build --locked --release -p cokencio-ui --bin cokencio
  install -Dm755 "$CARGO_TARGET_DIR/release/cokencio" dist/cokencio
}

linux_appimage() (
  local architecture package appdir tool
  architecture="$(uname -m)"
  package="cokencio-linux-$architecture.AppImage"
  tool="${APPIMAGETOOL:-appimagetool}"
  local -a runtime_options=()
  if [[ -n "${APPIMAGE_RUNTIME_FILE:-}" ]]; then
    runtime_options=(--runtime-file "$APPIMAGE_RUNTIME_FILE")
  fi
  appdir="$(mktemp -d "$CARGO_TARGET_DIR/cokencio-appdir.XXXXXX")"
  trap 'rm -rf -- "$appdir"' EXIT
  chmod 755 "$appdir"
  install -Dm755 dist/cokencio "$appdir/usr/bin/cokencio"
  install -Dm644 -t "$appdir/defaults" \
    defaults/config.example.json defaults/catalogo_es_mx.json defaults/reglas_juego.json
  install -Dm644 -t "$appdir/usr/share/doc/cokencio" README.md LICENSE NOTICE
  cat > "$appdir/AppRun" <<'EOF'
#!/usr/bin/env sh
set -eu
appdir="${APPDIR:-$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)}"
export COKENCIO_DEFAULTS_DIR="${COKENCIO_DEFAULTS_DIR:-$appdir/defaults}"
exec "$appdir/usr/bin/cokencio" "$@"
EOF
  chmod 755 "$appdir/AppRun"
  cat > "$appdir/mx.cokencio.app.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Cokencio
Comment=Gestor de aldeas
Exec=cokencio
Icon=mx.cokencio.app
Terminal=false
Categories=Game;
StartupWMClass=mx.cokencio.app
EOF
  magick -size 48x48 xc:'#162827' -fill '#55E2AD' \
    -draw 'polygon 14,9 34,9 34,16 20,16 20,32 34,32 34,39 14,39' \
    "PNG32:$appdir/mx.cokencio.app.png"
  ARCH="$architecture" "$tool" --no-appstream \
    --mksquashfs-opt=-processors --mksquashfs-opt="$CARGO_BUILD_JOBS" \
    "${runtime_options[@]}" "$appdir" "dist/$package"
  (cd dist && sha256sum "$package" > "$package.sha256")
)

install_launcher() {
  local applications="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
  local exe="$PWD/dist/cokencio" escaped
  if [[ ! -x "$exe" ]]; then
    printf '%s\n' 'Compila primero con ./build.sh linux.' >&2
    return 1
  fi
  # Exec is a quoted Desktop Entry argument, with percent codes escaped separately.
  escaped="$(printf '%s' "$exe" | sed -e 's/\\/\\\\\\\\/g' -e 's/["$`]/\\\\&/g' -e 's/%/%%/g')"
  mkdir -p -- "$applications"
  cat > "$applications/mx.cokencio.app.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Cokencio
Comment=Gestor de aldeas
Exec="$escaped"
Icon=applications-games
Terminal=false
Categories=Game;
StartupWMClass=mx.cokencio.app
EOF
}

close_cokencio() {
  local -a running=()
  mapfile -t running < <(pgrep -u "$EUID" -r D,R,S,T,t,I -x cokencio)
  if (( ${#running[@]} == 0 )); then
    return
  fi
  printf 'Cerrando instancias de Cokencio (%s)\n' "${running[*]}"
  kill -TERM "${running[@]}" 2>/dev/null || true
  local attempt
  for ((attempt = 0; attempt < 50; attempt++)); do
    if ! pgrep -u "$EUID" -r D,R,S,T,t,I -x cokencio >/dev/null; then
      return
    fi
    sleep 0.1
  done
  printf '%s\n' 'Cokencio sigue abierto después de solicitar el cierre.' >&2
  return 1
}

case "${1:-test}" in
  test)
    cargo test --workspace
    ;;
  check)
    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets -- -D warnings
    ;;
  linux)
    linux_build
    ;;
  linux-appimage)
    linux_build
    linux_appimage
    ;;
  run)
    cargo fmt --all -- --check
    cargo test --release --workspace
    cargo clippy --release --workspace --all-targets -- -D warnings
    linux_build
    close_cokencio
    ./dist/cokencio
    ;;
  launcher)
    install_launcher
    ;;
  windows)
    windows_target="${COKENCIO_WINDOWS_TARGET:-x86_64-pc-windows-gnu}"
    cargo build --locked --release -p cokencio-ui --bin cokencio --target "$windows_target"
    install -Dm755 "$CARGO_TARGET_DIR/$windows_target/release/cokencio.exe" dist/cokencio.exe
    windows_zip="cokencio-$windows_target.zip"
    python3 - "dist/$windows_zip" <<'PY'
import sys
from zipfile import ZIP_DEFLATED, ZipFile

with ZipFile(sys.argv[1], "w", compression=ZIP_DEFLATED) as archive:
    archive.write("dist/cokencio.exe", "cokencio.exe")
    for path in (
        "defaults/config.example.json",
        "defaults/catalogo_es_mx.json",
        "defaults/reglas_juego.json",
        "LICENSE",
        "NOTICE",
        "README.md",
    ):
        archive.write(path)
PY
    (cd dist && sha256sum "$windows_zip" > "$windows_zip.sha256")
    ;;
  android-lib)
    cargo ndk -p 26 -t arm64-v8a -t x86_64 build --release -p cokencio-ui --lib
    ;;
  android)
    if [[ "${COKENCIO_ANDROID_RELEASE:-0}" == "1" ]]; then
      cargo apk build --release -p cokencio-ui --lib
      apk_profile=release
    else
      cargo apk build -p cokencio-ui --lib
      apk_profile=debug
    fi
    install -Dm644 "$CARGO_TARGET_DIR/$apk_profile/apk/cokencio.apk" dist/cokencio.apk
    ;;
  *)
    printf '%s\n' 'Uso: build.sh [run|test|check|linux|linux-appimage|launcher|windows|android-lib|android]' >&2
    exit 2
    ;;
esac
