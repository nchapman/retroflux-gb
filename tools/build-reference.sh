#!/bin/sh
# Test-only, separate executable. Do not link the reference into either Rust crate.
set -eu
upstream=../gambatte-libretro
revision=c29be25df4e65241cb91830f138e2ef93a4cbdbd
if [ "$(git -C "$upstream" rev-parse HEAD)" != "$revision" ]; then
    echo "Expected gambatte-libretro $revision next door" >&2
    exit 1
fi

# Build the pinned tree, not local edits, old .o files or the frontend wrapper.
mkdir -p target
tmp=$(mktemp -d target/gambatte.XXXXXXXX)
trap 'rm -rf "$tmp"' EXIT
git -C "$upstream" archive -o "$PWD/$tmp/src.tar" "$revision" common libgambatte
tar -xf "$tmp/src.tar" -C "$tmp"
gb=$tmp/libgambatte
# Expose the non-battery MBC1 RAM used for cgb_sound verdicts through
# savedata_ptr/size. Instrument only the observer, not the cartridge bytes.
patch -s "$gb/src/mem/cartridge_libretro.cpp" <<'PATCH'
@@ -11,6 +11,7 @@
    {
       switch (headerByte0x147)
       {
+         case 0x02:
          case 0x03:
          case 0x06:
          case 0x09:
PATCH
"${CXX:-c++}" -std=c++17 -O2 -D__LIBRETRO__ -DHAVE_NETWORK -DVIDEO_RGB565 \
    -DHAVE_STDINT_H -DHAVE_INTTYPES_H -I"$tmp/common" -I"$gb/include" \
    -I"$gb/src" -I"$gb/libretro" -I"$gb/libretro-common/include" \
    tools/reference.cpp "$gb"/src/*.cpp "$gb"/src/mem/*.cpp "$gb"/src/sound/*.cpp "$gb"/src/video/*.cpp \
    -o target/gambatte-reference
