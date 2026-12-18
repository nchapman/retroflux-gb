#!/bin/sh
# Pinned macOS ARM64 libretro oracle. No external game files required.
# Keep the movies for trace replay. Exit 1 for differences, 2 for setup errors.
set -eu
cd "$(dirname "$0")/.."
rf=${RETROFLUX_CLI:-../retroflux/target/release/retroflux}
lab=${RETROFLUX_LAB:-../retroflux/target/release/retroflux-lab}
ref=../retroflux/target/compatibility/gambatte/gambatte_libretro.dylib
port=target/release/libretroflux_gb_libretro.dylib
pin=89cb74e747d7e6a13aaa4fe5e08af46227a3543348282358449b1e58de0bd1b7
if ! test -x "$rf" || ! test -x "$lab" || ! printf '%s  %s\n' "$pin" "$ref" | shasum -a 256 -c -; then
    echo 'Build Retroflux and run mise run gambatte:fetch in ../retroflux first' >&2
    exit 2
fi
cargo build --locked --release -p retroflux-gb-libretro || exit 2
dir=$(mktemp -d target/comparison.XXXXXXXX) || exit 2
cargo run --locked --release --example oracle-probes -- "$dir" || exit 2
echo "Local cartridges and movies: $dir"
git describe --always --dirty
echo "Sibling source: $(git -C ../retroflux describe --always --dirty)"
shasum -a 256 "$rf" "$lab" "$port"

# The adapter uses Auto with no firmware. These presentation choices
# do not affect CPU execution. The port uses them by default.
color=gambatte_gb_colorization=internal
palette='gambatte_gb_internal_palette=GB - DMG'
raw=gambatte_gbc_color_correction=disabled
audio=gambatte_audio_resampler=sinc
upstream() {
    "$lab" diff --reference "$ref" --reference-option "$color" \
        --reference-option "$palette" --reference-option "$raw" --reference-option "$audio" \
        --replay-input "$movie" "$rom" "$@"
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
    # Always run the strict comparison. Split channels only to find what
    # the first difference masked; a partial match does not clear a failure.
    if upstream --candidate "$port" --compare "$channels"; then continue; else code=$?; fi
    [ "$code" = 1 ] || exit 2
    result=1
    for channel in $(printf '%s' "$channels" | tr ',' ' '); do
        upstream --candidate "$port" --compare "$channel" || [ "$?" = 1 ] || exit 2
    done
done
exit "$result"
