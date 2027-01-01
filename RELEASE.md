# Retroflux GB releases

[Download v0.4.0](https://github.com/nchapman/retroflux-gb/releases/tag/v0.4.0).
Choose the ZIP for Windows x86-64, Linux x86-64, Linux ARM64
(`linux-arm64` for glibc 2.28 or newer), Linux ARM 32-bit
(`linux-armv7` for hard-float hosts such as the Miyoo Mini), macOS ARM64
or Android ARM64. Verify its SHA-256 against `SHA256SUMS` before extracting. Keep
the license and notices with the library. In RetroArch, put the library
in the cores directory and the `.info` file in the core info directory.
Android packages are libraries, not APKs.

For complete corresponding source including locked dependencies, download
`retroflux-gb-0.4.0-source-vendored.tar.gz` and follow `REBUILD.txt`.
The [release workflow](.github/workflows/release.yml) builds from that archive.
GitHub's automatic source links don't include dependencies.

This product versions independently of Retroflux and other
cores. Keep the SDK and Lab at the same published Git commit; update all pin
references and the lockfile together. The current [snapshot format](src/state.rs)
is v8, independent of the product version and libretro API v1.

## Check the actual export

On macOS and Linux the launcher installs the pinned Lab on first use.
On Windows set `RETROFLUX_LAB` to the absolute path of the corresponding
trusted executable. These commands execute native code in process.
Run from the project root:

```sh
mise run conformance
# Or inspect a specific trusted host-native release artifact:
python3 -B tools/conformance.py --core /absolute/path/to/retroflux_gb_libretro.dylib
```

Unlike the native fixture tests in `mise run check`, this separate task executes
the compiled library. The default builds a locked release export for this host. The probe generates
an original `.gb` test cartridge in a temporary directory. It requires
software video, stereo samples, save RAM, state continuation, reset and reload.
It uses neutral input and no user data. It checks callback delivery, not
sound quality, reference accuracy or all hardware modes. On success review
`target/info/retroflux_gb_libretro.info` against the
[declarations](libretro/core-info.toml) and the actual build.

## Qualification gates

- Run `mise run release:check` on a clean checkout with authorized local
  inputs. Record the commit, SDK pin, toolchain, lock hashes, conformance,
  frozen replay and lifecycle results; report skips and first differences.
- The manual [export preflight](.github/workflows/export-builds.yml) checks
  architecture and symbols only: Windows x86-64, Linux x86-64, macOS ARM64
  and Android arm64-v8a. It does not upload or publish. Test the same packaged
  binary in Retroflux and RetroArch on each desktop, plus RetroArch on Android.
  Verify controls, audio, geometry, reset, saves and state reload.
- Use `retroflux_gb_libretro` plus `.dll`, `.so` or `.dylib` for desktop
  distribution and `retroflux_gb_libretro_android.so` for Android. Pair with
  reviewed metadata. Include checksums, notices, license and complete
  corresponding source with pinned dependencies and build instructions.
  Require explicit approval before tagging or publishing.

The core is GPL-2.0-only. Preserve the Gambatte attribution, Blipper MIT
notice and SDK and libretro notices. Recheck the shipped graph against
[the dependency policy](docs/dependencies.md); don't ship test tools.
