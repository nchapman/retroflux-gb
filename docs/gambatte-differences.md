# Differences from Gambatte

Gambatte decides what a game sees and hears. Where the pinned build and this
core disagree, we change this core unless the difference is listed here. Each
entry says what differs, why we keep it and what it could affect.

Measurements compare generated cartridges on both cores on macOS ARM64. They
sample behavior; they don't prove there are no other differences.

## Deliberate

| Area | Gambatte | Here | Why |
| --- | --- | --- | --- |
| MBC1 mode register | Changing the mode doesn't move the banks until the next bank write, and mode 1 never maps a high bank at `$0000`. | Both regions follow the mode at once, as on hardware. | Gambatte's source says this "should take effect immediately" and keeps the old behavior only for lack of a test. Affects games that change mode after choosing a bank, mainly 1 MiB and larger. |
| MBC2 RAM | A whole 8 KiB bank of 8-bit bytes. | The chip's 512 four-bit cells. The upper half reads as ones. | Games mask the upper half because hardware requires it. The save is the 512 bytes the chip holds. |
| RAM size code 5 | 128 KiB | 64 KiB, the size of the real board. | A game sees a difference only by selecting banks 8–15, which that board doesn't have. Saves stay the usual size. |
| Type `$00` with RAM in the header | RAM behind an enable register. | No RAM, open bus. | A board without a mapper has no enable register. Some headers name RAM the board lacks. |
| HuC3 mailbox | Commands complete with no handshake. | Status, echoed command and ready bit follow MAME's documented protocol. | Robopon waits for the handshake at boot. Clock digits agree. |
| HuC1 infrared | Reads of the infrared register return cartridge RAM. | `$C0`, meaning no light. | Infrared is out of scope, and a game shouldn't mistake save data for a signal. |
| Cartridge clock on reset | Restarts from the host clock. | Keeps running. | The clock has its own battery. Resetting the console doesn't change it. |
| Sound after loading a state | The resampler continues from the audio before the load. | Its history is part of the state. | Replaying a state then gives the same samples every time. |

## Known gaps

These are races between a register write and the exact dot the display uses it.
Closing them would mean copying Gambatte's event scheduler rather than its
behavior. In adversarial fuzzing, at most 2% of writes aimed at the drawing
part of a line differed, usually by a few pixels on one line.

- Turning objects off on a DMG inside an object's six-dot fetch. Gambatte
  moves that object; we finish or drop it.
- Turning the window off inside its six-dot first fetch.
- Changing object size, scroll or tile data while several objects on the line
  are being fetched.
- Writing WY or WX on the dot that compares it (about 0.3% of such writes).
  This one can shift the window's later rows.
- WX 165 or 166 on a DMG with a fine scroll of 3.
- Switching CPU speed with HBlank DMA armed, with a block due within one cycle
  of the switch: 21 of 5,000 generated cases. The copied bytes agree.

No recorded route or library boot has shown one of these. A game that does is
a bug: please report it.

## Not included

Link play, the Game Boy Printer, infrared, Super Game Boy hardware, boot ROMs,
Sachen cartridges, the MMM01, MBC4, MBC6, MBC7, Pocket Camera and TAMA5
boards, Gambatte's cosine resampler, its custom and extra palettes, its
palette-switching and fast-forward buttons, and its save states.

Cheats and RetroAchievements are planned. Both need SDK support first.

## Saves from Gambatte

Battery files work in both directions. An MBC2 file from Gambatte is longer;
only its first 512 bytes are real.

A Gambatte `.rtc` file holds one number: the Unix time when the clock read
zero. This core recognizes it and carries on from there in real-time mode;
in emulated mode the clock starts at zero. Going the other way isn't
supported, because Gambatte can't read our clock registers. Keep a copy before
switching back.
