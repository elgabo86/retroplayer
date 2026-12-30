#!/usr/bin/bash
# Lance la GUI. La lib zxtune est cherchée via $RETROPLAYER_ZXTUNE_LIB,
# ~/.cache/retroplayer/bin/libretrozxtune.so puis /usr/lib64 (dlopen).
set -euo pipefail
cd "$(dirname "$0")"

TARGET="$(cargo metadata --format-version 1 --no-deps | sed -E 's/.*"target_directory":"([^"]*)".*/\1/')"
exec "$TARGET/release/retroplayer" "$@"
