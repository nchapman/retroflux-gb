# Correctness vs performance: Color replay

**Decision: keep LCD batching and bus deadlines.** Neither slower build changed any of the six observed channels on the five frozen Color routes. Neither experiment establishes hardware accuracy. No experimental switch is retained in the core.

## What changed

Start from `128ab81` on macOS ARM64. Build each variant independently with `cargo build --locked --release -p retroflux-gb-libretro`. Copy `target/release/libretroflux_gb_libretro.dylib` to a distinct ignored path after each build. The production rebuild compared byte-for-byte equal to the original library.

- **Base:** unchanged production code.
- **Dot:** in `Ppu::advance` after the LCD-enabled check, call `self.tick(interrupts)` once per requested dot and return before any batching. Keep bus deadlines unchanged.
- **Cycle:** instead of the dot change, cap `dots` at `self.m_cycle_dots().0` in the final expression of `Bus::next_deadline`. Leave the existing OAM DMA path intact. This also shortens HALT spans and limits opportunities to batch LCD work; it does not replace the APU's own scheduler.

The sibling source checkout was dirty at `88ade7d`; the existing release Lab binary's SHA-256 was `1d4ae2e020cfe0916c610071a295a211cf9dd53a994f1c8ab5fced33852147d0`. Use the [pinned oracle](PLAN.md#pin-the-experiment) and [private inputs](suites/gameplay/README.md#install-the-private-corpus). Lab reported these candidate BLAKE3 hashes:

```text
base  da0aedeada915e4986b41b032b05be1d087d10dd1de437d549c99a6d81647e8a
dot   61cab5a52c815441feb914bfca502f70cb95817a5a5749372dc3f0aa9b9021ca
cycle a1e274d6c82ce4aa76e177b09387f8ff770449d38687b00bbc9590095d44c3ab
```

## Same output, different cost

For each route, Lab `diff` compared base with dot, then base with cycle, from power-on through the end of the movie. Both comparisons matched **18,944/18,944 frames** for `video,audio,av,system,vram,save`. These are port-to-port comparisons, not snapshot or bus trace comparisons. The strict cycle vs Gambatte run still failed all five cases at the [same first differences](suites/gameplay/README.md#cgb-baseline).

Separate `suite bench` runs paired each build with Gambatte for three trials (56,832 frames per core per run). Values are pooled µs/frame. The ratios are descriptive, not a controlled estimate of tiny differences; baseline and experiments were timed in separate runs.

| Build | Mean | p95 | Paired Gambatte mean | Time vs base |
| --- | ---: | ---: | ---: | ---: |
| Base | 67.68 | 140.38 | 69.65 | 1.00× |
| Dot | 408.57 | 482.00 | 69.95 | 6.04× |
| Cycle | 598.46 | 875.58 | 68.18 | 8.84× |

## Tetris DX: what does restore include?

Both base and dot failed the **state-only** test at frame 1,794 (video) after restoring the 106,540-byte checkpoint at 1,792. Both passed all 60 replay steps with `--full-context` (114,732 bytes). The extra 8,192 bytes are battery RAM; this cartridge has no RTC. Reset and cold RAM transfer passed in both runs. The overall transition result remains **failed**.

The snapshot intentionally leaves newer persistent data in place. The result points to a dependence on that data, not a reason to put battery bytes into the snapshot. Next, identify the first changed RAM byte read after restore and reduce it to a synthetic guest. Test both policies: identical context reproduces execution; state-only restore preserves newer saves. Keep the strict failure visible pending review. This is separate from Tetris DX's upstream audio difference at frame 899.

## Reproduce

From the repository root, after preparing the three builds above:

```sh
lab=../retroflux/target/release/retroflux-lab
ref=../retroflux/target/compatibility/gambatte/gambatte_libretro.dylib
dir=.retroflux/gameplay/cgb-v1
shasum -a 256 -c suites/gameplay/cgb-v1.sha256
# Run once for each variant. The state-only failure makes transitions exit 1.
for v in base dot; do
  "$lab" suite transitions "$dir/lock.json" --reference "$ref" \
    --candidate "target/spike/$v.dylib" --case tetris-dx --full-context
done
# Use each case's content and movie paths, not a newly recorded playthrough.
jq -r '.plan.cases[] | [.content,.movie] | @tsv' "$dir/lock.json" |
while IFS="$(printf '\t')" read -r zip movie; do
  for v in dot cycle; do
    "$lab" diff --reference target/spike/base.dylib --candidate "target/spike/$v.dylib" \
      --replay-input "$dir/$movie" --compare video,audio,av,system,vram,save \
      --first-per-channel "$dir/$zip"
  done
done
for v in base dot cycle; do
  "$lab" suite bench "$dir/lock.json" --reference "$ref" \
    --candidate "target/spike/$v.dylib" --trials 3
done
```

For the next upstream experiment, start with Zelda DX's frame 2 sample count (567 vs 566). Compare presentation and interrupt timestamps before changing filtering or scheduling. The two experiments above leave shared timing rules and the audio implementation untested against independent models.
