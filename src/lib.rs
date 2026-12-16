//! Native Retroflux GB scaffold. Loads ROM-only cartridges, but does not
//! execute instructions yet. White frames and silence exercise the SDK.

use retroflux_sdk::{
    AvInfo, Content, CoreError, CoreInfo, Emulator, FrameContext, Geometry, Pixels, Step,
    StereoSample,
};

const WIDTH: usize = 160;
const HEIGHT: usize = 144;
const DOTS_PER_SECOND: usize = 4_194_304;
const DOTS_PER_FRAME: usize = 70_224;
const SAMPLE_RATE: usize = 32_768;
const DOTS_PER_SAMPLE: usize = DOTS_PER_SECOND / SAMPLE_RATE;

pub struct GameBoy {
    // Content is only borrowed for load. Keep both 16 KiB banks for the future bus.
    _rom: Box<[u8]>,
    audio_remainder: usize,
}

impl Emulator for GameBoy {
    const INFO: CoreInfo = CoreInfo {
        name: "Retroflux GB (scaffold)",
        version: env!("CARGO_PKG_VERSION"),
        extensions: &["gb", "gbc"],
        supports_no_content: false,
    };

    fn load(content: Content<'_>) -> Result<Self, CoreError> {
        let Content::Bytes(bytes) = content else {
            return Err("expected Game Boy cartridge bytes".into());
        };
        if bytes.len() != 32 * 1024 {
            return Err("expected a 32 KiB ROM-only cartridge".into());
        }
        // Cartridge type, ROM size code and external RAM size code.
        if bytes[0x147..=0x149] != [0, 0, 0] {
            return Err("only unbanked ROM without cartridge RAM is supported".into());
        }
        Ok(Self {
            _rom: bytes.into(),
            audio_remainder: 0,
        })
    }

    fn av_info(&self) -> AvInfo {
        AvInfo {
            geometry: Geometry {
                width: WIDTH as u32,
                height: HEIGHT as u32,
                aspect_ratio: None,
            },
            frames_per_second: DOTS_PER_SECOND as f64 / DOTS_PER_FRAME as f64,
            sample_rate_hz: SAMPLE_RATE as f64,
        }
    }

    fn run_frame(&mut self, frame: &mut FrameContext<'_>) -> Result<Step, CoreError> {
        static BLANK: [[u16; WIDTH]; HEIGHT] = [[0xffff; WIDTH]; HEIGHT];
        const SILENCE: [StereoSample; DOTS_PER_FRAME.div_ceil(DOTS_PER_SAMPLE)] =
            [StereoSample { left: 0, right: 0 }; DOTS_PER_FRAME.div_ceil(DOTS_PER_SAMPLE)];

        frame.present(Pixels::Rgb565(&BLANK));
        // There are 548 5/8 output samples per frame. Don't round each frame.
        let dots = DOTS_PER_FRAME + self.audio_remainder;
        frame.write_audio(&SILENCE[..dots / DOTS_PER_SAMPLE])?;
        self.audio_remainder = dots % DOTS_PER_SAMPLE;
        Ok(Step::Continue)
    }

    fn reset(&mut self) {
        self.audio_remainder = 0;
    }
}
