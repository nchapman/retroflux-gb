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
  defaults to `GB - DMG`. For example, pass
  `--set-option 'retroflux_gb_palette=GBC - Blue'` to `retroflux run`.
  Choose from Gambatte's 3 GB, 12 GBC, 32 SGB and 4 Special presets.
  These colorize DMG games only; they don't change the model, emulate
  Super Game Boy hardware or override native CGB colors. Background and
  both sprite palettes are distinct. Reset and restore keep the selection.
- **Game-specific colors.** `retroflux_gb_colorization` defaults to `Manual`
  (the palette above). Pass `--set-option retroflux_gb_colorization=Auto`
  to use Gambatte's title preferences, falling back to your manual palette.
  For example, Auto picks GBC Orange for `TETRIS` and SGB 1E for `ZELDA`.
  `GBC` and `SGB` restrict lookup to one table and fall back to GBC Dark
  Green and SGB 1A respectively. Matching uses the original cartridge
  title, not the filename: up to 16 bytes from `$0134`, stopping at NUL,
  with case and spaces preserved. The 38 additional GBC palettes are
  title-only; the manual menu still has 51 choices.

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
  VBlank entry and exit interrupts from the readable mode changes. Keep
  the DMG line-144 OAM pulse with the VBlank and mode-1 STAT requests.
  CGB skips that pulse. Regular OAM requests lead the readable mode on
  both models. CGB selects the interrupt before spending an extra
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
  known gap, not proof of parity. Reduce it against the oracle before changing it.
- **MBC2.** Decode registers using `address & 0x6100`. Power on in bank 1
  but honor explicit bank 0, including the [blank boot tradeoff](investigations/library-sweep.md#native-liveness-tradeoff).
- **MBC1.** The two-bit register feeds ROM bits 5–6 in both modes; RAM and
  `$0000-$3FFF` follow the mode and re-evaluate immediately.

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
- **Save states.** Version 8 stores the DMG palette source and shade of each
  pixel, not the selected display colors. It retains the resampler and noise
  divider alongside the next blit, blanking flag, signed pacing carry,
  CGB memory at `$FEA0–$FEFF` and pending stereo samples. It identifies the
  cartridge by the BLAKE3 digest of the entire ROM. The fixed-size image
  must match the console model; older snapshots are incompatible.
  Battery RAM is excluded because the SDK owns it as a separate channel.
  A rejected image never touches the machine.
  This is deliberate: unlike Gambatte, loading a snapshot must not roll back
  newer battery saves. Test with fresh, isolated storage.
