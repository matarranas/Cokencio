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
  local architecture package staging appdir tool temporary=""
  architecture="$(uname -m)"
  package="cokencio-linux-$architecture.AppImage"
  tool="${APPIMAGETOOL:-appimagetool}"
  local -a runtime_options=()
  if [[ -n "${APPIMAGE_RUNTIME_FILE:-}" ]]; then
    runtime_options=(--runtime-file "$APPIMAGE_RUNTIME_FILE")
  fi
  staging="$(mktemp -d "$CARGO_TARGET_DIR/cokencio-appdir.XXXXXX")"
  appdir="$staging/AppDir"
  trap 'rm -rf -- "$staging"; [[ -z "$temporary" ]] || rm -- "$temporary"' EXIT
  mkdir -m 755 "$appdir"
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
    "${runtime_options[@]}" "$appdir" "$staging/$package"
  temporary="$(mktemp "dist/.$package.XXXXXX")"
  install -m755 "$staging/$package" "$temporary"
  mv -f -- "$temporary" "dist/$package"
  temporary=""
  (cd dist && sha256sum "$package" > "$package.sha256")
)

auth_image() (
  local context tool image
  cargo build --locked --release -p cokencio-storage --features auth-service --bin cokencio-auth
  context="$(mktemp -d "$CARGO_TARGET_DIR/cokencio-auth-image.XXXXXX")"
  trap 'rm -rf -- "$context"' EXIT
  tool="${COKENCIO_CONTAINER_TOOL:-podman}"
  image="${COKENCIO_AUTH_IMAGE:-cokencio-auth:local}"
  install -m755 "$CARGO_TARGET_DIR/release/cokencio-auth" "$context/cokencio-auth"
  "$tool" build --tag "$image" --file - "$context" <<'EOF'
FROM registry.fedoraproject.org/fedora-minimal:45
COPY cokencio-auth /usr/local/bin/cokencio-auth
USER 65532:65532
ENV COKENCIO_AUTH_BIND=0.0.0.0
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/cokencio-auth"]
EOF
)

auth_worker() {
  local staging bindgen
  staging="$CARGO_TARGET_DIR/auth-worker"
  bindgen="${COKENCIO_WASM_BINDGEN:-wasm-bindgen}"
  mkdir -p "$staging/src"
  install -m644 crates/cokencio-storage/src/drive/cloudflare.rs "$staging/src/lib.rs"
  install -m644 crates/cokencio-storage/src/drive/relay.rs "$staging/src/relay.rs"
  cat > "$staging/Cargo.toml" <<'EOF'
[package]
name = "cokencio-auth-worker"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["cdylib"]

[dependencies]
futures-util = "0.3"
serde = { version = "1", features = ["derive"] }
serde_urlencoded = "0.7"
url = "2"
wasm-bindgen = "=0.2.130"
worker = "=0.9.0"
zeroize = "1"
EOF
  if [[ ! -f "$staging/Cargo.lock" ]]; then
    cargo generate-lockfile --manifest-path "$staging/Cargo.toml"
  fi
  cargo build --locked --release --target wasm32-unknown-unknown --manifest-path "$staging/Cargo.toml"
  "$bindgen" --target web --out-dir "$staging/pkg" \
    "$CARGO_TARGET_DIR/wasm32-unknown-unknown/release/cokencio_auth_worker.wasm"
  cat > "$staging/index.mjs" <<'EOF'
import module from "./pkg/cokencio_auth_worker_bg.wasm";
import { fetch as handle, initSync } from "./pkg/cokencio_auth_worker.js";

initSync({ module });
export default { fetch: handle };
EOF
  cat > "$staging/wrangler.toml" <<'EOF'
name = "cokencio-auth"
main = "index.mjs"
compatibility_date = "2026-12-22"
workers_dev = true
preview_urls = false

[observability]
enabled = false
EOF
}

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
  auth-image)
    auth_image
    ;;
  auth-worker)
    auth_worker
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
    printf '%s\n' 'Uso: build.sh [run|test|check|linux|linux-appimage|auth-image|auth-worker|launcher|windows|android-lib|android]' >&2
    exit 2
    ;;
esac
