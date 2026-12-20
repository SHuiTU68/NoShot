#!/usr/bin/env bash
# Build every Android ABI (Rust + freestanding C), the React WebUI and the
# flashable module zip.
#
#   ./scripts/build.sh            # native + web + zip
#   SKIP_WEB=1 ./scripts/build.sh # reuse the existing web/dist
#   ./scripts/build.sh --test     # also run the Rust unit tests
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

CARGO="${CARGO:-cargo}"
CC="${CC:-clang}"

if ! command -v "$CARGO" >/dev/null 2>&1; then
    echo "!! cargo not found (install Rust via https://rustup.rs)" >&2
    exit 1
fi
if ! command -v "$CC" >/dev/null 2>&1; then
    echo "!! C compiler ($CC) not found; clang is required to build c/runtime.c" >&2
    exit 1
fi

TARGETS=(
    "aarch64-linux-android:arm64-v8a"
    "armv7-linux-androideabi:armeabi-v7a"
    "x86_64-linux-android:x86_64"
    "i686-linux-android:x86"
)

# Check the installed targets up front for a clearer error than cargo's.
installed="$(rustup target list --installed 2>/dev/null || true)"
for pair in "${TARGETS[@]}"; do
    triple="${pair%%:*}"
    if [ -n "$installed" ] && ! printf '%s\n' "$installed" | grep -qx "$triple"; then
        echo "!! Rust target $triple is missing; run:" >&2
        echo "   rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android i686-linux-android" >&2
        exit 1
    fi
done

VERSION="$(sed -n 's/^version=//p' module/module.prop | head -1 | tr -d '\r')"
VERSION="${VERSION#v}"
ZIP_NAME="noshot_zygisk_v${VERSION}.zip"

run_tests=0
for arg in "$@"; do
    [ "$arg" = "--test" ] && run_tests=1
done

echo "==> Rust + C native libraries"
rm -rf build/zygisk
mkdir -p build/zygisk
for pair in "${TARGETS[@]}"; do
    triple="${pair%%:*}"
    abi="${pair##*:}"
    echo "  - $triple -> build/zygisk/$abi.so"
    "$CARGO" build --release --target "$triple"
    cp "target/$triple/release/libnoshot.so" "build/zygisk/$abi.so"
done

if command -v readelf >/dev/null 2>&1; then
    for so in build/zygisk/*.so; do
        if readelf -d "$so" | grep -q '(NEEDED)'; then
            echo "!! $so has DT_NEEDED entries (expected a freestanding library)" >&2
            exit 1
        fi
    done
fi
if command -v llvm-nm >/dev/null 2>&1; then
    for so in build/zygisk/*.so; do
        if [ -n "$(llvm-nm -D --undefined-only "$so")" ]; then
            echo "!! $so has unresolved dynamic symbols" >&2
            exit 1
        fi
    done
fi

if [ "$run_tests" = "1" ]; then
    echo "==> Unit tests"
    "$CARGO" test --lib
fi

if [ "${SKIP_WEB:-0}" != "1" ]; then
    echo "==> WebUI (React + Mantine M3E)"
    cd web
    if [ ! -d node_modules ]; then
        npm install --no-audit --no-fund
    fi
    npm run build
    cd "$ROOT"
fi

if [ ! -f web/dist/index.html ]; then
    echo "!! web/dist/index.html missing (run without SKIP_WEB or build web/ first)" >&2
    exit 1
fi

echo "==> Stage module"
STAGE="$ROOT/build/noshot_zygisk"
rm -rf "$STAGE"
mkdir -p "$STAGE/zygisk" "$STAGE/webroot"
cp -R module/. "$STAGE/"
cp build/zygisk/*.so "$STAGE/zygisk/"
cp -R web/dist/. "$STAGE/webroot/"

# Mark the reworked WebUI as such; harmless for the manager.
cat > "$STAGE/webroot/version.json" <<EOF
{"name":"NoShot WebUI","version":"$VERSION","native":"rust+c","ui":"react+mantine-m3e"}
EOF

chmod 755 "$STAGE/customize.sh" "$STAGE/post-fs-data.sh" "$STAGE/service.sh" "$STAGE/plan.sh"
chmod 644 "$STAGE/module.prop" "$STAGE"/webroot/* 2>/dev/null || true
chmod 755 "$STAGE/webroot" "$STAGE/zygisk"
chmod 644 "$STAGE/zygisk/"*.so "$STAGE"/config/* 2>/dev/null || true

echo "==> Package"
rm -f "$ROOT/build/$ZIP_NAME"
if command -v zip >/dev/null; then
    ( cd "$STAGE" && zip -qr "$ROOT/build/$ZIP_NAME" . -x '.*' -x '*/.*' )
else
    ( cd "$STAGE" && python3 - "$ROOT/build/$ZIP_NAME" <<'PY'
import os, sys, zipfile

with zipfile.ZipFile(sys.argv[1], "w", zipfile.ZIP_DEFLATED) as z:
    for root, dirs, files in os.walk("."):
        dirs[:] = [d for d in dirs if not d.startswith(".")]
        for f in files:
            if f.startswith("."):
                continue
            p = os.path.join(root, f)
            z.write(p, os.path.relpath(p, "."))
PY
    )
fi

echo "built: build/$ZIP_NAME"
du -h "$ROOT/build/$ZIP_NAME"
