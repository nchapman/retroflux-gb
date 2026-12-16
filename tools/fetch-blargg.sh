#!/bin/sh
# Blargg's Game Boy hardware test ROMs from the retrio mirror, pinned to one
# revision. The ROMs and the mirror state no licence; Blargg published them
# for emulator testing and they are widely redistributed as such. They are
# fetched for testing only and never committed. Each file is hash-checked; a
# changed upstream copy is refused and a verified file is not fetched again.
set -eu

commit=c240dd7d700e5c0b00a7bbba52b53e4ee67b5f15
url="https://raw.githubusercontent.com/retrio/gb-test-roms/$commit"
mkdir -p target
cd target
dir=blargg
tmp=$(mktemp -d ./blargg.XXXXXXXX)
trap 'rm -rf "$tmp"' EXIT

# sha256  path in the mirror; locally every suite is a directory
while read -r sha256 name; do
    [ -n "$sha256" ] || continue
    local_name=$(printf '%s' "$name" | sed 's|/rom_singles/|/|; s|/individual/|/|')
    case $local_name in
        */*) ;;
        *) local_name="${local_name%.gb}/$local_name" ;; # a suite that is one ROM
    esac
    mkdir -p "$dir/$(dirname "$local_name")"
    if [ -f "$dir/$local_name" ] &&
        printf '%s  %s\n' "$sha256" "$dir/$local_name" | shasum -a 256 -c - >/dev/null 2>&1; then
        continue
    fi
    encoded=$(printf '%s' "$name" | sed 's/ /%20/g; s/,/%2C/g')
    curl -fLSs --connect-timeout 10 --max-time 60 "$url/$encoded" -o "$tmp/rom.gb"
    printf '%s  %s\n' "$sha256" "$tmp/rom.gb" | shasum -a 256 -c -
    mv "$tmp/rom.gb" "$dir/$local_name"
done <<'ROMS'
8415d6c69f7954e9365a586bac235f5ce39270ece32c09cb8ebbbff043b9852c  cgb_sound/rom_singles/01-registers.gb
a1ccf47375a2bede3077ac85a4903cb037dd8a4c7c85fc5d0c176af52915271f  cgb_sound/rom_singles/02-len ctr.gb
70173be396d14ac955c47aededcee90ba994206cc403273d0bb49ba163ae23ef  cgb_sound/rom_singles/03-trigger.gb
abfd1f6fa9e6701e46135ac9f5bb5b10a46cde22d0fc34922636aa09a5647483  cgb_sound/rom_singles/04-sweep.gb
f51a80c5538fe4b3afbc5c9af0e689a67869b1e2bbb73d4c60a8874826d056cb  cgb_sound/rom_singles/05-sweep details.gb
5701414d13ba55d25b59d13076e2e9cb59a9da6890595b41464f957605e317c0  cgb_sound/rom_singles/06-overflow on trigger.gb
47d57ba87c3a93050ee340cf49b9d276e62e9573542b92b1de5fa2f17e3716c1  cgb_sound/rom_singles/07-len sweep period sync.gb
be7948c70946e0b81c178b8778ef1907231e734650062f8fa8cdb1ceb5ac8c65  cgb_sound/rom_singles/08-len ctr during power.gb
9b101c68b2de1930df74c19aaf22cce74d37dd5aade93855c805ecb2e1e83fd3  cgb_sound/rom_singles/09-wave read while on.gb
cbea1771a5384f4d8f8a249056224a750ad5ee4671297836e4ba87e689af2a23  cgb_sound/rom_singles/10-wave trigger while on.gb
d347dd195a78c2d0f665b94da493a857218f032b014654b84ddb01f7b8e9befc  cgb_sound/rom_singles/11-regs after power.gb
7bbd2e78e159de4297f567fec7851f9b90c3076d18d1043af5f30e14bd66cd0a  cgb_sound/rom_singles/12-wave.gb
fe61349cbaee10cc384b50f356e541c90d1bc380185716706b5d8c465a03cf89  cpu_instrs/individual/01-special.gb
fb90b0d2b9501910c49709abda1d8e70f757dc12020ebf8409a7779bbfd12229  cpu_instrs/individual/02-interrupts.gb
ca553e606d9b9c86fbd318f1b916c6f0b9df0cf1774825d4361a3fdff2e5a136  cpu_instrs/individual/03-op sp,hl.gb
7686aa7a39ef3d2520ec1037371b5f94dc283fbbfd0f5051d1f64d987bdd6671  cpu_instrs/individual/04-op r,imm.gb
d504adfa0a4c4793436a154f14492f044d38b3c6db9efc44138f3c9ad138b775  cpu_instrs/individual/05-op rp.gb
17ada54b0b9c1a33cd5429fce5b765e42392189ca36da96312222ffe309e7ed1  cpu_instrs/individual/06-ld r,r.gb
ab31d3daaaa3a98bdbd9395b64f48c1bdaa889aba5b19dd5aaff4ec2a7d228a3  cpu_instrs/individual/07-jr,jp,call,ret,rst.gb
974a71fe4c67f70f5cc6e98d4dc8c096057ff8a028b7bfa9f7a4330038cf8b7e  cpu_instrs/individual/08-misc instrs.gb
b28e1be5cd95f22bd1ecacdd33c6f03e607d68870e31a47b15a0229033d5ba2a  cpu_instrs/individual/09-op r,r.gb
7f5b8e488c6988b5aaba8c2a74529b7c180c55a58449d5ee89d606a07c53514a  cpu_instrs/individual/10-bit ops.gb
0ec0cf9fda3f00becaefa476df6fb526c434abd9d4a4beac237c2c2692dac5d3  cpu_instrs/individual/11-op a,(hl).gb
c6b9fa4b9d9d26919b33ebe78a6ef19ad2df854186cf741ca2746179cc9fc3f1  dmg_sound/rom_singles/01-registers.gb
745544125a5065729cab22494a79f65c3836e4426f89e4cc43d330afe711b413  dmg_sound/rom_singles/02-len ctr.gb
bb11e7266a7143bafb8aa2a73ca70957c6011f36cd4e0b6aaf0678378294e75c  dmg_sound/rom_singles/03-trigger.gb
58bc14541d91bb020c7761b423825b3432cfde7ee2fa4d1116126e4cb9573c7e  dmg_sound/rom_singles/04-sweep.gb
f582ca3a0b2544b9510797d7d4dd56a17f53e000511b0ae88a6353200dcd9167  dmg_sound/rom_singles/05-sweep details.gb
1a511e95e84ed6fe6077cabf451a98b4e01fdef59cadae3efbc178113eb064b1  dmg_sound/rom_singles/06-overflow on trigger.gb
56bf5b0c18b996929c9b052ba5a02b450cb619bb6c24cc1d34ea20951c977bf7  dmg_sound/rom_singles/07-len sweep period sync.gb
31cb41f7be106a708ec0bc94f2a9d0b506d247cd591e9d0a2a6a960dc3bf6595  dmg_sound/rom_singles/08-len ctr during power.gb
378b86f6a25daa16855260d7ef0c24e48146ba05df434a0b5413983a1447e875  dmg_sound/rom_singles/09-wave read while on.gb
fa63c8ed7473411e54285d318e33bf23ff6d637ed2caa7555ddeaf80578e3279  dmg_sound/rom_singles/10-wave trigger while on.gb
d27dab46e8b881028723f1975328572d38e25d295289b974cd698916a0be5dab  dmg_sound/rom_singles/11-regs after power.gb
2efbecd2c6d40928d44f45da4f634626bcd2790165b3949aedfe377c73913774  dmg_sound/rom_singles/12-wave write while on.gb
ddebfb81f992132954a5580e16cfb97346a4e061c762634d7701328e23fea7c6  halt_bug.gb
646067b3d6c79fda810e9c3f1cb7c0efd5abb0a7ac06437c54e65720c15d9925  instr_timing/instr_timing.gb
1a8f8f3bc609a92a5838214c00906c81e7cc77b3b9a63be5a1ec6d513f234929  interrupt_time/interrupt_time.gb
52724532c5709e38e947eb429337c124c38bc68f373874435a7460548098b617  mem_timing/individual/01-read_timing.gb
eea92d3f4e95aab5910e0f7080916a3c42a2b8deae1ee5d45d1e3751d648f3f6  mem_timing/individual/02-write_timing.gb
2e9067c670ff8b45916bf321677ad04a6896d06a057dbcb82ae9f208a1ae9c34  mem_timing/individual/03-modify_timing.gb
d9c6e86b7008fdaec2d4345c59192af4cea98b812e9b7b07239d16ad6770b576  mem_timing-2/rom_singles/01-read_timing.gb
9188e5d9cf9dfc9e25f7b7c5d67e5c8e36e1b25e5ef4be0089dad1ddb526706a  mem_timing-2/rom_singles/02-write_timing.gb
818256ab477bb8fbb0709d28e3ec932a55c0ecd044292e760838efbb2b7fc09b  mem_timing-2/rom_singles/03-modify_timing.gb
abc303a2c644528cbcf36e83f8020cad17fdb6abdf42940533c4f6c8830c530a  oam_bug/rom_singles/1-lcd_sync.gb
3f9c0db75222aae7c47382fe814b3806735b9ef76c791c6c26985b55c82235b9  oam_bug/rom_singles/2-causes.gb
33e474075def3c025ff7990af82f1effb31e83617fb88aa1ee401976c35b8978  oam_bug/rom_singles/3-non_causes.gb
5527c97665c3ad5474e5bda53a7e8e629bb1d0cb8ec54e6a1b42946dc9835ec7  oam_bug/rom_singles/4-scanline_timing.gb
ca3500d92e77883a09e5bc560046ed3471ab362eca550689cd38a944dc558e4f  oam_bug/rom_singles/5-timing_bug.gb
e5ea594ddc7ad9a0e3063c3d6b050a2a10239cd43a23012551d4985c3712ea70  oam_bug/rom_singles/6-timing_no_bug.gb
b4bb86462a5701155d92ea7dafe826cbffae6faec2c48c10feef0a5f78154d6c  oam_bug/rom_singles/7-timing_effect.gb
11b372a91f65dd3bd2570aafc6f26e201fc0f05955ba3bb57f4c17cd642f7b2d  oam_bug/rom_singles/8-instr_effect.gb
ROMS

echo "blargg: $(find "$dir" -name '*.gb' | wc -l | tr -d ' ') verified ROMs under target/$dir"
