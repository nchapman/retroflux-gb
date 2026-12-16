// Test adapter for the pinned libgambatte C++ API, not part of the Rust core.
// Run one DMG cartridge per process. Only serial bytes go to stdout.
#include <array>
#include <cstdio>
#include <fstream>
#include <vector>
#include <unistd.h>

#include "gambatte.h"
#include "gambatte_log.h"
#include "serial_io.h"

// The upstream frontend normally supplies these. The tests don't use rumble.
void cartridge_set_rumble(unsigned) {}
extern "C" void gambatte_log(enum retro_log_level, const char *, ...) {}

class Cable final : public gambatte::SerialIO {
public:
    bool check(unsigned char, unsigned char &, bool &) override { return false; }

    unsigned char send(unsigned char byte, bool) override {
        std::putchar(byte);
        return 0xff; // No peer.
    }
};

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    alarm(15); // Fail the subprocess if the reference itself ever wedges.
    std::ifstream file(argv[1], std::ios::binary | std::ios::ate);
    const auto size = file.tellg();
    if (size < 0x4000 || size > 8 * 1024 * 1024) return 2;
    std::vector<char> rom(static_cast<std::size_t>(size));
    if (!file.seekg(0).read(rom.data(), size)) return 2;

    Cable cable;
    gambatte::GB gb;
    if (gb.load(rom.data(), rom.size(), gambatte::GB::FORCE_DMG)) return 3;
    gb.setSerialIO(&cable);

    // runFor can finish at a video boundary or overshoot the audio budget.
    // Bound calls even when the guest disables its LCD or never reports.
    std::array<gambatte::video_pixel_t, 160 * 144> pixels{};
    std::array<gambatte::uint_least32_t, 35112 + 2064> audio{};
    for (unsigned i = 0; i < 240; ++i) {
        unsigned samples = 35112;
        gb.runFor(pixels.data(), 160, audio.data(), audio.size(), samples);
    }
    return std::fflush(stdout) == 0 ? 0 : 4;
}
