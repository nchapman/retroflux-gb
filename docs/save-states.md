# Save-state compatibility

## Current behavior

Use the same core build, exact cartridge image and resolved model (DMG or CGB) for replay. Record the build revision and host options alongside the checkpoint. The file does not identify the build. **Acceptance by the reader is not a promise of identical playback across revisions.** There is no general backwards or forwards compatibility guarantee, migration path or Gambatte binary-state support.

[`GameBoy::save_state` and `restore_state`](../src/machine.rs) and the [SDK serializer](../src/sdk.rs) use the same fixed-size image. Ask for `GameBoy::SAVE_STATE_BYTES` or the session's `state_bytes()` rather than hard-coding a size. Short and oversized buffers fail, including a valid image with trailing bytes.

The [current format](../src/state.rs) uses `retroflux-state` for fixed-width little-endian values and checked buffer access. GB still owns the v8 layout and device validation. The 40-byte header contains:

| Byte range (end exclusive) | Meaning |
| --- | --- |
| `0..4` | ASCII `RFGB` |
| `4..6` | Format version, currently 8 (`u16`) |
| `6..38` | BLAKE3 digest of the entire uncompressed ROM, not just its header |
| `38..40` | Remaining STOP wait in M-cycles (`u16`); zero outside a timed wait. Earlier v8 writers reserved this word. |

The v8 joypad section keeps its three-byte size. The unused bits around
P14/P15 and above the two four-button rows hold X/Y turbo phases. Earlier
images with zero spare bits start both at the beginning of the pulse.
The repeat period is a host choice, not part of the image. Display filters
also belong to the host: restoring clears blending history, so disable
blending for frame-exact video replay.

In v8, a DMG scroll write can now leave the tile fetcher with a latched map
entry (tag 5). Older readers accepted that tag only on CGB and can reject
such a mid-fetch image. Object fetches on both models can have up to eleven
dots remaining, including the wait for background tile reads. Older
readers can reject waits above six. On either model a late SCX write can preserve the
initial fine scroll in the high nibble of the discard count (1–8 for
scroll 0–7, zero for live SCX). Older readers reject that nonzero nibble.
A window match sampled ahead of pixel output, now on either model, stores
the effective WX in the high byte of the fetch delay (zero for live WX, 168
for WX 0). So does a CGB window whose WX changes while it is drawn.
Older readers can reject that latch, always on DMG. The high three bits of the
pushed-tile count hold extra passes of the initial fine-scroll comparison
(zero for the usual first pass). Older readers can reject those images too.
The window latch now records a WY match near the end of an earlier line
rather than at dot four, and at normal speed the first object is read before
a line starts. An older mid-frame image can therefore draw its first resumed
line or window differently. Completed VRAM DMA now retains its advanced source and
destination instead of clearing them. The destination keeps the full
16-bit counter; only the VRAM write address wraps at 8 KiB. The CPU
speed and LCD origin together determine the restored LCD sampling phase.
Older readers may reject high destination bits, a DMG STOP wait or a
presentation lead beyond the former four-frame limit.

After KEY0 `$04`, spare odd words in the v8 palette sections hold the
selectors and displayed shades separately from the source colors. A DMG
pixel word with high byte 1 marks black output after the switch, so earlier
pixels can still use the host palette. Older readers can reject these frames.
For older states with only the KEY0 lock, selectors are initialized from
palette RAM; missing write history cannot be reconstructed.

During pixel output, each started object fetch accounts for one complete
8-pixel tile in the object queue or the single fetch still in progress.
The reader checks these counts together: even an individually valid full
queue cannot accept another pending tile. The queue clears at LCD off and
after the last pixel. Restarting the LCD cancels any interrupted fetch;
older v8 images carrying an orphaned fetch into the new line can be rejected.

MBC2 bank byte zero retains the legacy startup mapping (bank 1).
An explicit selection of bank 0 now uses byte 16, which older readers
reject. This does not change the persistent RAM format.

HuC1's two spare values keep new controls: window byte 2 marks RAM as
read-only, ROM byte 64 an explicit bank 0, and bit 2 of the bank byte ROM
banking. Older images restore as they played: writable, RAM banking, and bank
0 meaning 1. Older readers reject the new values.

The window state byte now also holds a match carried from the previous line
and LCDC bits still on their way to the CGB's drawing circuit. Older images
leave them zero. Older readers can reject them.

Serial transfers count half-bit edges (256 CPU ticks, or 8 in CGB fast
mode, up to 16 edges). The reader still accepts older full-bit counts. Older readers
can reject the new periods. The size and layout are unchanged. As with earlier
timing corrections, an accepted older state may resume differently.

The WRAM bank byte stores RP bits 7, 6 and 0 in bits 7–5 and OPRI in
bit 4. Older images restore both controls as zero. Older readers reject
nonzero controls. The KEY1 arm byte now also stores the KEY0 lock in bits 7–6: `00`
(unlocked, including older images), `01` (`$04`) or `10` (`$80`). Older
readers reject a locked image. Auto now selects CGB for any header with
bit 7 of `$143` set. To resume an older DMG snapshot of a cartridge with
a nonstandard high-bit flag, force DMG before loading it.

The body includes the CPU, bus and device state (including the model), pending work and frame timing. The reader requires the exact size, magic, current version, ROM identity and model. It stages decoding and device validation on a copy; a returned `StateError` leaves the machine unchanged. A different-sized older image can fail the size check before the version is read. The digest identifies the cartridge, **not** the state payload. Some byte changes still describe valid states. Validation is not authentication or detection of every corruption.

## Upgrading from v0.1.0

1. Close the old session. Copy its battery RAM and RTC together to separate
   storage. Keep the original build and saves until you verify an in-game
   save, close and reopen. Don't share writable saves between builds.
2. Use the identical ROM and clock option. No conversion is needed for the
   core's v0.1.0 battery buffers. In real time, the first frame includes time
   away. For MBC3, exactly 511 days still reads day 511; **one second later**
   the day becomes zero and carry sets. v0.1.0 waited until day 512. An old
   day-511 reading after midnight rolls over on the next latch or tick. This
   follows [Gambatte c29be25, Rtc::doLatch](https://github.com/libretro/gambatte-libretro/blob/c29be25df4e65241cb91830f138e2ef93a4cbdbd/libgambatte/src/mem/rtc.cpp#L41-L63),
   not a claim about physical hardware. Previously lost carries can't be recovered.
3. Prefer an in-game save. For a v8 snapshot, match **resolved** hardware:
   DMG and CGB reject each other's images. Auto and GBA choose CGB if header
   byte `$143` has bit 7 set, DMG otherwise. GBA only changes the Color boot
   signature; loading restores the snapshot CPU, while reset uses the current
   option. Set options before loading. A rejected image leaves the core playable,
   though some frontends may require a fresh session.

[Migration tests](../tests/migration.rs) reconstruct two generated checkpoints
from tag `v0.1.0` (`22183bd`, SDK `75cb055`, Rust 1.99.0, macOS ARM64):
DMG/MBC3 and CGB/HuC3, 8 KiB RAM, Emulated, no input. The tests check BLAKE3
of state + RAM + RTC at frame 3, on fresh-host restore, and after two more
frames against uninterrupted release output. They retain digests, not files.
These two cases do not qualify older readers, frontend file naming, A/V
output or general cross-build replay.

## Cartridge clocks

SDK and libretro playback offer **Cartridge clock** (`retroflux_gb_rtc`):

- **Real time** (default): the GB adapter samples Unix seconds once per frame. It advances live registers before guest execution, without changing the game's latched reading. The next frame after a pause or restart includes the time away, provided the frontend kept the RTC bytes. Fast-forward doesn't speed up this clock. The MBC3 halt bit stops elapsed time, including offline. Moving the host clock backward adds nothing and establishes a new baseline.
- **Emulated**: count Game Boy dots, not seconds on the host. Pauses and offline intervals don't advance the clock. Use `--set-option retroflux_gb_rtc=Emulated` for both recording and replay. Input recordings don't select the option automatically. Raw `GameBoy::run_cycles` and instruction traces always use dots.

[Gambatte's `.rtc` files](gambatte-differences.md#saves-from-gambatte) are recognized and imported.

The option belongs to the session, not a machine snapshot. Old battery files start from the saved registers without guessing how long the game was closed. Changing modes keeps register values; entering emulated mode ignores any offline interval and starts a fresh fractional second when importing a real-time save.

The battery buffers stay 16 bytes (MBC3) and 264 bytes (HuC3). The adapter applies elapsed time only if the mapper accepted the clock image. Unlike snapshots, these buffers do not identify an individual ROM; the host must keep saves separate. Real-time saves reuse the dot phase for the low 32 bits of the timestamp, little-endian. The high bit of byte 15 (MBC3) or 261 (HuC3) marks this format. The upper seconds bits use bits 6–0 or 6–3 respectively; HuC3 keeps the command in bits 2–0. Older builds cannot apply offline time and may interpret the timestamp as a fractional second. The v8 snapshot layout is unchanged.

## Checkpoint versus persistent save

- **Load a snapshot without rolling back a game save:** leave host save RAM and RTC storage alone. Cartridge RAM is not in the image. Headless restore does restore the mapper's working clock, but the SDK imports current host RAM and clock data before running the next frame. `run_cycles` does not perform that synchronization.
- **Reproduce a checkpoint:** select Emulated from the start for clocked cartridges. Capture machine state and any host save RAM and RTC data at the same boundary. Restore the corresponding persistent data first, then the machine image. Use the same options, subsequent inputs and stepping schedule. Do this in separate storage if newer saves must be retained. [Tetris DX](investigations/cgb-parity.md#tetris-dx-what-does-restore-include) illustrates the difference.

A snapshot is not a host session archive. For example, host option selections and the diagnostic serial history are not rewound.

## Evidence and limits

Run `cargo test --locked --test state_properties` without game files. The [generated guest](../tests/state_properties.rs) checks irregular cycle partitions with instruction overshoot, repeated fresh-machine restore on both models, and rejection late in decoding followed by continued execution. Its CGB SDK checkpoint after three frames is pinned by a whole-image BLAKE3 digest from the `8819eab` core. The test re-encodes it through the native API and resumes in a fresh SDK host. This detects byte drift for that fixture; it does not preserve an independent historical file. The v7 rejection case changes a tag, not a real v7 image.

For historical evidence, `version_eight_restores_overlapping_dma_during_timer_reload` in the [machine tests](../src/machine/tests.rs) reconstructs one v8 image checked against a digest from `840d258` and tests continuation. That one case does not qualify every v8 writer or old readers loading new states. See also the [host persistence tests](../tests/headless.rs) and [native/export checks](../libretro/tests/parity.rs).

**Restore audit (SDK `5f0edbb`).** `GameBoy` opts into `Emulator::ATOMIC_RESTORE`.
`Emulator::unserialize` delegates to `GameBoy::restore_state`. Header checks
are read-only. Decode and validation run on a clone with owned mutable storage;
the shared ROM allocation is immutable. Video history reset and motor cache
invalidation occur after `reader.finish()` on that copy, before the sole
assignment to the live machine. No host buffer or callback participates.

The [clocked rejection test](../tests/headless.rs) checks a different ROM,
the wrong model and a malformed final field on both the adapter and a live
SDK session. The [libretro ABI test](../libretro/src/restore.rs) calls the
exported functions directly: after `retro_unserialize` returns false, machine
bytes, battery RAM and RTC are unchanged, and the guest still responds to
input and presents frames. The export stops motors only on successful restore.

This guarantee covers returned decoder errors, not panics or separate changes
to host persistence or options. Frontends can still end playback on failure:
the pinned generic Retroflux libretro loader does so because it cannot assume
arbitrary plugins restore atomically.

## Proposed release policy (not a current guarantee)

1. Treat snapshots as build-local until specific producer/reader pairs are qualified. Publish the supported direction, versions, platforms and exceptions. Do not imply that older readers accept newer images.
2. Bump the format version for layout changes or incompatible field meanings. Reject unsupported versions explicitly rather than guessing or relabeling bytes. Document playback changes separately even if the format stays readable.
3. Before claiming compatibility, retain generated checkpoints from the named producer, their digests, build details, matching persistence and an input script. Test the candidate reader on both models, including in-flight work and clock-backed cartridges. Compare continued video, audio, RAM and timing, check that newer persistent data survives state-only restore, and verify rejection without mutation on incompatible inputs.
4. Investigate fixture drift before changing expected hashes. Keep historical evidence separate from new baselines and document intentional differences or dropped support in release notes.
