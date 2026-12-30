# Game Boy architecture

The native [`GameBoy`](../src/machine.rs) owns the emulated machine. The
[SDK adapter](../src/sdk.rs) translates host input, output and persistence.
The [libretro crate](../libretro/src/lib.rs) exports that same implementation;
it does not run a second scheduler or own a second set of devices.

| If you're changing… | Start here | Check against |
| --- | --- | --- |
| CPU execution and memory access | [CPU](../src/cpu/mod.rs), [bus](../src/bus.rs) | [Bus timing tests](../src/bus/tests/timing.rs) |
| Device deadlines and presentation | [Timing](timing.md), [blit scheduling](../src/bus/blit.rs) | [Machine tests](../src/machine/tests.rs) |
| Display and color | [PPU](../src/ppu/mod.rs), [registers](../src/ppu/registers.rs), [batching](../src/ppu/timing/batching.rs), [palettes](../src/ppu/palette.rs) | [Raster tests](../src/ppu/tests/raster.rs), [palette tests](../tests/palettes.rs) |
| Audio | [APU](../src/apu.rs), [playback](../src/apu/playback.rs), [mixer](../src/apu/mixer.rs) | [Differential tests](../src/apu/differential.rs), [audio state tests](../tests/audio_state.rs) |
| Cartridge mapping and persistence | [Cartridge](../src/cartridge/mod.rs), [state format](../src/state.rs) | [Headless tests](../tests/headless.rs), [export parity](../libretro/tests/parity.rs) |

The decisions below are specific to the [pinned Gambatte configuration](../PLAN.md#upstream-gambatte).
For another system, reuse the [verification approach](porting.md), not these constants.

## Startup and color

- **Model handoff.** No firmware. We model the LCD phase at cartridge entry
  from `initstate.cpp`, accounting for the bus advancing before an access.
  Use Gambatte's no-firmware CPU registers, not another CGB boot revision.
  Initialize WRAM, VRAM, OAM, HRAM, wave RAM and CGB palettes from the pinned
  `initstate.cpp` on load and soft reset. No boot firmware is required.
- **Game Boy palette.** The live SDK/libretro option `retroflux_gb_palette`
  applies when colorization is `Manual`. For example, pass
  `--set-option retroflux_gb_colorization=Manual` and
  `--set-option 'retroflux_gb_palette=GBC - Blue'` to `retroflux run`.
  Choose from Gambatte's 3 GB, 12 GBC, 32 SGB and 4 Special presets.
  These colorize DMG games only; they don't change the model, emulate
  Super Game Boy hardware or override native CGB colors. Background and
  both sprite palettes are distinct. Reset and restore keep the selection.
- **Game-specific colors.** `retroflux_gb_colorization` defaults to
  `Disabled`, plain gray, like Gambatte. Pass `--set-option retroflux_gb_colorization=Auto`
  to use Gambatte's title preferences, falling back to your manual palette.
  For example, Auto picks GBC Orange for `TETRIS` and SGB 1E for `ZELDA`.
  `GBC` and `SGB` restrict lookup to one table and fall back to GBC Dark
  Green and SGB 1A respectively. Matching uses the original cartridge
  title, not the filename: up to 16 bytes from `$0134`, stopping at NUL,
  with case and spaces preserved. The 38 additional GBC palettes are
  title-only; the manual menu still has 51 choices.

## SDK and libretro options

Use these case-sensitive keys with `--set-option 'key=value'`. The same
[definitions](../src/sdk.rs) drive native SDK and libretro sessions.
For native playback, pass `Load::content(Content::Bytes(rom)).options(&choices)`
to `NativeSession::<GameBoy>::load`. The core selects the model before exposing
RAM and applies the other resolved choices before the first frame. All options
also support live changes through `session.set_option(key, value)`.

| Key | Default | Other choices and behavior |
| --- | --- | --- |
| `retroflux_gb_model` | Auto | DMG or CGB forces a model. GBA follows the header and starts Color games with B=1 to unlock Advance extras. It doesn't emulate GBA cartridges. Changing the resolved hardware or signature restarts the game, resetting mapper banking but keeping cartridge RAM and clock registers. |
| `retroflux_gb_colorization` | Disabled | Gray by default. Auto, GBC and SGB pick by title (see above). Manual uses the palette below. |
| `retroflux_gb_palette` | GB - DMG | The [51 presets](../src/ppu/palette.rs). |
| `retroflux_gb_color_correction` | GBC only | Corrects Color games and GBC palettes. Always corrects everything; Disabled shows raw colors, which the frozen comparisons use. |
| `retroflux_gb_correction_mode` | Accurate | Fast uses integer color mixing instead of simulating the LCD. |
| `retroflux_gb_frontlight` | Central | Above Screen or Below Screen, for Accurate correction. |
| `retroflux_gb_dark_filter` | 0 | 5–50 in steps of 5. Darkens bright colors even with correction off. |
| `retroflux_gb_mix_frames` | Disabled | Simple averages adjacent frames for flicker transparency. LCD Ghosting uses four past frames; LCD Ghosting (Fast) uses a running average. |
| `retroflux_gb_turbo_period` | 4 | 4–120 frontend steps per X (turbo A) or Y (turbo B) cycle, or Disabled. Each press starts independently, on for half the period rounded down, capped at 15 steps. |
| `retroflux_gb_opposing_directions` | Disabled | Enabled passes through left+right and up+down. By default each pair cancels. |
| `retroflux_gb_rumble_level` | 10 | Controller strength 0–10 for rumble MBC5 cartridges. Zero disables feedback. |
| `retroflux_gb_rtc` | Real time | Emulated for [deterministic recordings](save-states.md#cartridge-clocks). |

For old recordings that relied on raw input, disable turbo and enable
opposing directions. Direct `GameBoy::set_buttons` still takes the two raw
button rows and ignores bits above the low nibble of each. Color correction, darkening and blending affect only presented
frames, not `GameBoy::frame()` or emulated memory. For exact video replay
from checkpoints, disable blending: display history clears on reset and
restore. See [snapshot policy](save-states.md).

Cartridge types $1C–1E use bit 3 of writes to $4000–4FFF for the motor;
$5000–5FFF still selects all four RAM bank bits, matching the pinned core.
On each non-duplicate step, both motors on port 0 receive the fraction of
motor writes that were on, scaled by the selected strength. No writes means
off. Feedback is optional, independent of RAM enable, and excluded from
snapshots and battery saves. Unsupported hosts still see the same banking.
The export stops active motors on reset, successful restore and unload. Native
reset and restore have no output callback until the next frame. A native
host must stop motors itself when pausing or ending playback without a
further step. [Callback tests](../libretro/tests/parity.rs) use simulated
controllers, not physical hardware.

The [mapper decoder](../src/cartridge/mod.rs) accepts header `$0147` values
`00`, `01–03`, `05–06`, `08–09`, `0F–13`, `19–1E`, `EA`, `FE` and `FF` (hex). Unsupported
mapper errors name known hardware and include the byte and offset. Like
[Gambatte c29be25](https://github.com/libretro/gambatte-libretro/blob/c29be25df4e65241cb91830f138e2ef93a4cbdbd/libgambatte/src/mem/cartridge.cpp#L882-L916),
we bank plain RAM types `08–09` like MBC2 and `EA` like MBC1. A wrong checksum,
size code or file length doesn't stop a game: missing banks read `$FF`, and an
incomplete last bank is dropped.

Compared with [the pinned Gambatte options](https://github.com/libretro/gambatte-libretro/blob/c29be25df4e65241cb91830f138e2ef93a4cbdbd/libgambatte/libretro/libretro_core_options.h),
audio is fixed to sinc, and boot ROMs, link networking,
custom palette files and the TWB64 and PixelShift packs aren't supported.
See [every known difference](gambatte-differences.md).

## SM83 execution

The [SM83](../src/cpu/mod.rs) uses checked instruction families for its entire
instruction set. A compile-time check covers 245 defined base bytes (including
the CB prefix) and all 256 CB bytes. The other 11 base bytes take one
machine cycle, as in the pinned Gambatte build.

The CB prefix fetches its second byte at execution time, reads the operand
once and skips writeback only for BIT. The toolkit specializes a whole step,
including retirement. For example, `IncDec("00 dst:b3 10 dec:bool")` in the
[decoder](../src/cpu/decode.rs) supplies a byte and a boolean directly to the
handler. Recording is not part of frame execution.

## Step boundaries and interrupts

- **Frontend steps.** Playback and movie tracing stop at the first instruction
  boundary at or after a blit. The initial deadlines are T=65724 (DMG) and
  T=70060 (CGB). After four lines off, the next scan is blank; a quicker
  off/on skips a scan instead. Advance from the scheduled dot, not the
  instruction's end. A CGB speed switch replaces the deadline with the
  next mode-1 edge, or a frame of old-speed CPU ticks if the LCD is off.
  Carry elapsed base dots against 70,224 per step.
  A full frame ahead means consume the next controller snapshot but repeat
  the picture without guest execution or audio. Raw `run_cycles` still
  advances an explicit budget. A guest that prevents all blits by constantly
  toggling LCDC gets a bounded return after 32 frame budgets rather than
  hanging the host; this is a safety limit, not an observed Gambatte match.
- **Interrupt entry at presentation.** The LCDC write cycle separates
  VBlank entry and exit interrupts from the readable mode changes. Neither
  model requests an OAM interrupt at line 144. DMG hardware does, but
  pinned Gambatte schedules line zero after line 143. OAM requests for lines
  1–143 lead the line clock by another four CPU ticks at either speed. CGB selects the interrupt before spending an extra
  M-cycle waking from HALT. A VBlank dispatch due at presentation must
  push the return address in this step, before the next handler fetch.
- **Double speed.** The PPU and HDMA stay on the base clock (the bus steps in
  4-dot units normally, 2 at double speed) while the CPU, timer, serial and
  OAM DMA run at the CPU rate.
- **OAM DMA.** During the copy the LCD sees disabled memory, not
  partially updated objects. DMG cartridge and WRAM transfers contend
  on the same bus from the CPU's perspective. CGB separates them.
- **HDMA.** 32 dots per block plus one CPU M-cycle per request.
  HBlank DMA runs one block per visible line through a PPU request flag.
  A request during an instruction waits until it retires, before interrupt
  arbitration. Keep the full destination counter but mask each VRAM write
  to 13 bits. Further LCD-off and speed-transition phases need probes.

## Cartridges

- **HuC3.** Modelled from MAME's mailbox protocol (also in Pandocs), including
  the handshake Robopon waits for at boot; Gambatte's HuC3 lacks it. This is a
  [deliberate difference](gambatte-differences.md#deliberate).
- **MBC2.** Decode registers using `address & 0x6100`. Power on in bank 1
  but honor explicit bank 0, including the [blank boot tradeoff](investigations/library-sweep.md#native-liveness-tradeoff).
- **MBC1.** The two-bit register feeds ROM bits 5–6 in both modes; RAM and
  `$0000-$3FFF` follow the mode and re-evaluate immediately.
- **HuC1.** The mode bit moves the two-bit register between ROM bits 6–7 and
  the RAM bank. RAM always reads but accepts writes only after `$xA`.
- **Bank zero.** MBC3 and HuC3 turn it into one after wrapping to the fitted
  ROM; MBC2, MBC5 and HuC1 can map it in the upper window.

## Audio and snapshots

- **Audio.** The APU translates Gambatte's `src/sound/` onto a register file
  in two-dot ticks: the eight-step frame sequencer, the DMG's length-counter
  and trigger quirks (a length write during the channel's length clock, the
  envelope clock skipped after a trigger in step 6, the sequencer phase after
  power-on), the sweep's shadow register and overflow disable, and the wave
  RAM read/write rules while playing. A register access reaches the APU at
  the start of its M-cycle and the APU ticks after it, Gambatte's convention,
  so its hardware-measured delays carry over unchanged. Reads return each
  register with its mask, and `$FF` where hardware has nothing. The APU
  ticks on the base clock like the LCD, so it keeps its pitch at double
  speed. A powered DAC contributes a signed level even at digital zero
  (−7680 per terminal at handoff). Mix before clocking each two-dot tick.
  Apply changes through the pinned 64-phase, 32-tap integer Blipper sinc
  bank and leaky integrator. The host drains newly available stereo samples
  at each blit: ceil(total ticks / 64) cumulatively, not per step. No
  padding or trimming. Phase, DAC history and filter tail cross steps.

  The [kernel tests](../src/apu/sinc/reference.rs) complement the APU
  differential tests, which share the production filter. Run
  `cargo test --locked --lib apu::sinc`. The scalar reference checks the
  bank against the little-endian i16 coefficients from Gambatte `c29be25`
  (`libgambatte/libretro/blipper_filter_bank.h`), then uses absolute output
  positions and Euclidean division to check deposits, feedback and PCM.
  Signed single-tick impulses exercise all 64 phases on each side, together
  and in opposition. A second stream takes mid-sample edges and reloads
  live tails after each change. Held DC tests leakage; near-rail initial
  feedback forces clipping without exceeding the DAC input range.

  **SDK batch count.** A release `NativeSession` probe counted each
  `AudioSink::write_samples` length, accepting every pair, for the first
  120 neutral steps of each [synthetic benchmark](../examples/bench.rs).
  All 600 steps made one write. In a separate 120-step run of the
  [long LCD restart fixture](../tests/headless.rs), the first step wrote
  2,195 then 1,367 pairs, five duplicates wrote nothing and the remaining
  114 steps each wrote once. The first batch is the prefix collected after
  four frame budgets without a blit. The final queue supplies its head
  and, only if wrapped, its tail. These runs saw no wrapped tail. There is
  no ordinary-case batch saving here to justify copying or changing where
  a short write stops submission.
- **Save states.** Version 8 stores the DMG palette source and shade of each
  pixel, not the selected display colors. It retains the resampler and noise
  divider alongside the next blit, blanking flag, signed pacing carry,
  CGB memory at `$FEA0–$FEFF` and pending stereo samples. It identifies the
  cartridge by the BLAKE3 digest of the entire ROM. The fixed-size image
  must match the console model; pre-v8 snapshots are incompatible.
  Battery RAM is excluded because the SDK owns it as a separate channel.
  A rejected image never touches the machine.
  This is deliberate: unlike Gambatte, loading a snapshot must not roll back
  newer battery saves. Test with fresh, isolated storage.
