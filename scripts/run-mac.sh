#!/bin/bash
DIR="$(dirname "$0")"
if [ "$(uname -m)" = "arm64" ]; then
    BIN="$DIR/vitalite-macos-arm64"
else
    BIN="$DIR/vitalite-macos-x64"
fi
chmod +x "$BIN" 2>/dev/null || true
xattr -r -d com.apple.quarantine "$BIN" 2>/dev/null || true
exec "$BIN" "$@"
