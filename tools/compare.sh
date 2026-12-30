#!/bin/sh
# Pinned macOS ARM64 libretro oracle. No external game files required.
# Keep the movies for trace replay. Exit 1 for differences, 2 for setup errors.
set -eu
cd "$(dirname "$0")/.."
rf=${RETROFLUX_CLI:-../retroflux/target/release/retroflux}
lab=$(sh tools/lab.sh --path) || exit 2
ref=../retroflux/target/compatibility/gambatte/gambatte_libretro.dylib
port=target/release/libretroflux_gb_libretro.dylib
pin=fd398a8f88e35a5bc6a0e1067c4650e69dfbeeb0baf7a7b08ae0de07bb14cdb1
if ! test -x "$rf" || ! test -x "$lab" || ! printf '%s  %s\n' "$pin" "$ref" | shasum -a 256 -c -; then
    echo 'Build Retroflux and run mise run gambatte:fetch in ../retroflux first' >&2
    exit 2
fi
cargo build --locked --release --target-dir target -p retroflux-gb-libretro || exit 2
dir=$(mktemp -d target/comparison.XXXXXXXX) || exit 2
cargo run --locked --release --example oracle-probes -- "$dir" || exit 2
echo "Local cartridges and movies: $dir"
git describe --always --dirty
echo "Sibling source: $(git -C ../retroflux describe --always --dirty)"
shasum -a 256 "$rf" "$lab" "$port"

# The adapter uses Auto with no firmware. These presentation choices
# do not affect CPU execution. Raw colors keep every difference visible.
color=gambatte_gb_colorization=internal
palette='gambatte_gb_internal_palette=GB - DMG'
raw=gambatte_gbc_color_correction=disabled
audio=gambatte_audio_resampler=sinc
port_color=retroflux_gb_colorization=Manual
port_raw=retroflux_gb_color_correction=Disabled
upstream() {
    "$lab" diff --reference "$ref" --reference-option "$color" \
        --reference-option "$palette" --reference-option "$raw" --reference-option "$audio" \
        --replay-input "$movie" "$rom" "$@"
}
port_upstream() {
    upstream --candidate "$port" --candidate-option "$port_color" \
        --candidate-option "$port_raw" "$@"
}

result=0
for rom in "$dir/dmg.gb" "$dir/cgb.gbc" "$dir/battery.gb"; do
    channels=video,audio,av,system
    case $rom in */battery.gb) channels=$channels,save ;; esac
    movie=$dir/${rom##*/}.rfr
    "$rf" run --core "$ref" --headless --frames 300 --record-input "$movie" \
        --set-option "$color" --set-option "$palette" --set-option "$raw" --set-option "$audio" "$rom" || exit 2
    shasum -a 256 "$rom" "$movie"
    upstream --candidate "$ref" --compare "$channels" --candidate-option "$color" \
        --candidate-option "$palette" --candidate-option "$raw" --candidate-option "$audio" || exit 2
    "$lab" diff --reference "$port" --candidate "$port" --compare "$channels" --replay-input "$movie" "$rom" || exit 2
    # With no options set, both cores must also draw the same picture.
    "$lab" diff --reference "$ref" --candidate "$port" --compare video \
        --replay-input "$movie" "$rom" || { [ "$?" = 1 ] || exit 2; result=1; }
    # Always run the strict comparison. Split channels only to find what
    # the first difference masked; a partial match does not clear a failure.
    if port_upstream --compare "$channels"; then continue; else code=$?; fi
    [ "$code" = 1 ] || exit 2
    result=1
    for channel in $(printf '%s' "$channels" | tr ',' ' '); do
        port_upstream --compare "$channel" || [ "$?" = 1 ] || exit 2
    done
done
exit "$result"
