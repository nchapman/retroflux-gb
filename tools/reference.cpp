// Test adapter for the pinned libgambatte C++ API, not part of the Rust core.
// Run one DMG cartridge per process. Only serial bytes go to stdout; a
// Blargg-style result block in cartridge RAM ($A000 status, $A001-$A003
// signature DE B0 61, text from $A004) is reported on stderr.
#include <array>
#include <cstdlib>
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

// Blargg's test ROMs write a status block to $A000 once the signature is
// present. Returns -1 while the test is still running (status $80) or has
// not begun, else the final result code.
static int blargg_status(gambatte::GB &gb) {
    const unsigned char *ram = static_cast<const unsigned char *>(gb.savedata_ptr());
    if (!ram || gb.savedata_size() < 0x100) return -1;
    if (ram[1] != 0xDE || ram[2] != 0xB0 || ram[3] != 0x61 || ram[0] == 0x80) return -1;
    return ram[0];
}

static void report_blargg(gambatte::GB &gb) {
    const unsigned char *ram = static_cast<const unsigned char *>(gb.savedata_ptr());
    if (!ram) return;
    std::fprintf(stderr, "blargg-status: %d\n", ram[0]);
    std::fprintf(stderr, "blargg-text: ");
    for (unsigned i = 4; i < gb.savedata_size() && ram[i]; ++i) std::fputc(ram[i], stderr);
    std::fputc('\n', stderr);
}

int main(int argc, char **argv) {
    if (argc != 2 && argc != 3) return 2;
    const unsigned max_frames = argc == 3 ? std::atoi(argv[2]) : 240;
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
    bool reported = false;
    for (unsigned i = 0; i < max_frames; ++i) {
        unsigned samples = 35112;
        gb.runFor(pixels.data(), 160, audio.data(), audio.size(), samples);
        if (blargg_status(gb) >= 0) {
            report_blargg(gb);
            reported = true;
            break;
        }
    }
    if (!reported && gb.savedata_size() >= 0x100) {
        const unsigned char *ram = static_cast<const unsigned char *>(gb.savedata_ptr());
        if (ram && ram[1] == 0xDE && ram[2] == 0xB0 && ram[3] == 0x61)
            std::fprintf(stderr, "blargg-status: running\n");
    }
    return std::fflush(stdout) == 0 && std::fflush(stderr) == 0 ? 0 : 4;
}
