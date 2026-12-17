# Retroflux <system> — port handoff

<!-- Copy to the new repository's root as PLAN.md. Replace prompts with facts.
Mark missing evidence as unknown or blocked, not passed. Keep private paths,
credentials, content and save bytes out of this file. -->

## Scope and reference

- Target models, supported media and explicit exclusions:
- Upstream project, source revision, license, attribution and file notices:
- Reference binary hash, platform, build flags and reproduction command:
- Firmware or post-boot state, effective options, input mapping and storage:
- Host clock policy and any uncontrolled inputs:

## Machine contract

- Native entry point and host adapter:
- Master time unit, device clock ratios and interrupt observation points:
- One host step: input sampling, stop event, overshoot and duplicate output:
- Video format, audio rate, channel order and sample phase across steps:
- State identity, versioning, pending work and rejection without mutation:
- Host-owned persistent regions and reset, restore and cold-start behavior:

## First reproducible route

- Generated fixture, expected guest observation and source of that expectation:
- Reviewed route ID, content and movie hashes, reached event and step:
- Compared channels, unavailable observations and reason:
- Exact commands, prerequisites and storage isolation for each run:

| Check | Evidence to record | Result |
| --- | --- | --- |
| Repeatability | Replay each side twice from identical starting conditions | Not run |
| Native vs export | Input, output, memory layout and cross-restore | Not run |
| Port vs reference | First differing step and channel, or exact endpoint | Not run |
| Lifecycle | Checkpoints, replay length and memory regions; reset and full-context exercised counts vs required minimums | Not run |
| Persistence | First changed step, ownership and cold-transfer coverage, skip reasons and separate disk resume evidence | Not run |
| Clock (if applicable) | Effective source on each side, rollover observation, offline policy and uncontrolled inputs | Not run |
| Maintainability | Required lint command, complexity hotspots and reasons for local exceptions | Not run |
| Performance | Build, host, trial order, weighting, slow windows and output parity | Not run |

## Next investigation

- Last matching revision, input and observation:
- First difference: step, tick, location, expected and actual value:
- Smallest failing test and how to rerun it:
- Acceptance commands and remaining blockers:
