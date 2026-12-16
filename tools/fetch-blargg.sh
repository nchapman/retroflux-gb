#!/bin/sh
# Blargg's dmg_sound ROMs (public domain), pinned to retrio/gb-test-roms.
# Each file is hash-checked; a changed upstream copy is never used.
set -eu

commit=c240dd7d700e5c0b00a7bbba52b53e4ee67b5f15
url="https://raw.githubusercontent.com/retrio/gb-test-roms/$commit/dmg_sound/rom_singles"
mkdir -p target
cd target
dir=blargg
mkdir -p "$dir"
tmp=$(mktemp -d ./blargg.XXXXXXXX)
trap 'rm -rf "$tmp"' EXIT

while read -r sha256 name; do
    [ -n "$sha256" ] || continue
    if [ -f "$dir/$name" ] &&
        printf '%s  %s\n' "$sha256" "$dir/$name" | shasum -a 256 -c - >/dev/null 2>&1; then
        continue
    fi
    encoded=$(printf '%s' "$name" | sed 's/ /%20/g')
    curl -fLSs --connect-timeout 10 --max-time 60 "$url/$encoded" -o "$tmp/$name"
    printf '%s  %s\n' "$sha256" "$tmp/$name" | shasum -a 256 -c -
    mv "$tmp/$name" "$dir/$name"
done <<'ROMS'
c6b9fa4b9d9d26919b33ebe78a6ef19ad2df854186cf741ca2746179cc9fc3f1  01-registers.gb
745544125a5065729cab22494a79f65c3836e4426f89e4cc43d330afe711b413  02-len ctr.gb
bb11e7266a7143bafb8aa2a73ca70957c6011f36cd4e0b6aaf0678378294e75c  03-trigger.gb
58bc14541d91bb020c7761b423825b3432cfde7ee2fa4d1116126e4cb9573c7e  04-sweep.gb
f582ca3a0b2544b9510797d7d4dd56a17f53e000511b0ae88a6353200dcd9167  05-sweep details.gb
1a511e95e84ed6fe6077cabf451a98b4e01fdef59cadae3efbc178113eb064b1  06-overflow on trigger.gb
56bf5b0c18b996929c9b052ba5a02b450cb619bb6c24cc1d34ea20951c977bf7  07-len sweep period sync.gb
31cb41f7be106a708ec0bc94f2a9d0b506d247cd591e9d0a2a6a960dc3bf6595  08-len ctr during power.gb
378b86f6a25daa16855260d7ef0c24e48146ba05df434a0b5413983a1447e875  09-wave read while on.gb
fa63c8ed7473411e54285d318e33bf23ff6d637ed2caa7555ddeaf80578e3279  10-wave trigger while on.gb
d27dab46e8b881028723f1975328572d38e25d295289b974cd698916a0be5dab  11-regs after power.gb
2efbecd2c6d40928d44f45da4f634626bcd2790165b3949aedfe377c73913774  12-wave write while on.gb
ROMS

echo "blargg: $(ls "$dir" | wc -l | tr -d ' ') verified ROMs under target/$dir"
