//! Call the generated ABI directly: a general-purpose plugin loader may
//! discard a session on rejection without knowing the core's guarantees.
#![expect(unsafe_code, reason = "Exercise the exported libretro C ABI")]

use retroflux_libretro_export::sys;
use std::{cell::Cell, ffi::c_void, ptr};

// SAFETY: signatures match the export_core! invocation in this crate.
unsafe extern "C" {
    fn retro_set_environment(cb: sys::retro_environment_t);
    fn retro_set_video_refresh(cb: sys::retro_video_refresh_t);
    fn retro_set_audio_sample_batch(cb: sys::retro_audio_sample_batch_t);
    fn retro_set_input_poll(cb: sys::retro_input_poll_t);
    fn retro_set_input_state(cb: sys::retro_input_state_t);
    fn retro_init();
    fn retro_load_game(game: *const sys::retro_game_info) -> bool;
    fn retro_run();
    fn retro_serialize_size() -> usize;
    fn retro_serialize(data: *mut c_void, len: usize) -> bool;
    fn retro_unserialize(data: *const c_void, len: usize) -> bool;
    fn retro_get_memory_size(id: u32) -> usize;
    fn retro_get_memory_data(id: u32) -> *mut c_void;
    fn retro_unload_game();
    fn retro_deinit();
}

extern "C" fn environment(cmd: u32, _: *mut c_void) -> bool {
    cmd == sys::RETRO_ENVIRONMENT_SET_PIXEL_FORMAT
}

extern "C" fn video(_: *const c_void, _: u32, _: u32, _: usize) {
    FRAMES.set(FRAMES.get() + 1);
}

extern "C" fn audio(_: *const i16, frames: usize) -> usize {
    frames
}

extern "C" fn poll() {}

thread_local! {
    static FRAMES: Cell<usize> = const { Cell::new(0) };
    static PRESS_A: Cell<bool> = const { Cell::new(false) };
}

extern "C" fn input(_: u32, _: u32, _: u32, id: u32) -> i16 {
    const JOYPAD_A: u32 = 8;
    i16::from(id == JOYPAD_A && PRESS_A.get())
}

#[test]
fn rejected_snapshots_keep_the_export_playable() {
    let mut rom = vec![0u8; 32768];
    rom[0x147] = 0x10; // MBC3, RTC, battery RAM
    rom[0x149] = 2;
    rom[0x14d] = 0xe7 - 0x10 - 2;
    let program = [
        0x3e, 10, 0xea, 0, 0, // enable RAM
        0x3e, 0x10, 0xe0, 0, // select action buttons
        0xf0, 0, 0xea, 0, 0xa0, 0x18, 0xf9, // copy JOYP to battery RAM forever
    ];
    rom[0x100..0x100 + program.len()].copy_from_slice(&program);
    let game = sys::retro_game_info {
        path: ptr::null(),
        data: rom.as_ptr().cast(),
        size: rom.len(),
        meta: ptr::null(),
    };
    // SAFETY: single owner, static callbacks and live ROM. State buffers are
    // disjoint from the core. Copy memory views before any further ABI call.
    unsafe {
        retro_set_environment(Some(environment));
        retro_set_video_refresh(Some(video));
        retro_set_audio_sample_batch(Some(audio));
        retro_set_input_poll(Some(poll));
        retro_set_input_state(Some(input));
        retro_init();
        assert!(retro_load_game(&game));
        let capture = || {
            let mut bytes = vec![0; retroflux_gb::GameBoy::SAVE_STATE_BYTES];
            assert_eq!(retro_serialize_size(), bytes.len());
            assert!(retro_serialize(bytes.as_mut_ptr().cast(), bytes.len()));
            bytes
        };
        let memory = |id, size| {
            assert_eq!(retro_get_memory_size(id), size);
            let data = retro_get_memory_data(id).cast::<u8>();
            assert!(!data.is_null());
            std::slice::from_raw_parts(data, size).to_vec()
        };
        let ram = || memory(sys::RETRO_MEMORY_SAVE_RAM, 8192);
        let rtc = || memory(sys::RETRO_MEMORY_RTC, 16);
        let mut malformed = capture();
        let lead = malformed.len() - 8;
        malformed[lead..].copy_from_slice(&i64::MAX.to_le_bytes());
        let mut foreign = capture();
        foreign[6] ^= 1; // ROM digest
        retro_run();
        assert_eq!(ram()[0], 0xdf);
        let valid = capture();
        for invalid in [malformed, foreign] {
            let before = capture();
            let save = ram();
            let clock = rtc();
            assert_ne!(clock[15] & 0x80, 0);
            assert!(!retro_unserialize(invalid.as_ptr().cast(), invalid.len()));
            assert!(capture() == before);
            assert_eq!(ram(), save);
            assert_eq!(rtc(), clock);
            let frames = FRAMES.get();
            PRESS_A.set(!PRESS_A.get());
            retro_run();
            assert_eq!(FRAMES.get(), frames + 1);
            assert_eq!(ram()[0], if PRESS_A.get() { 0xde } else { 0xdf });
            assert!(capture() != before);
        }
        // A valid retry on this same session still restores the machine alone.
        let save = ram();
        let clock = rtc();
        assert!(retro_unserialize(valid.as_ptr().cast(), valid.len()));
        assert!(capture() == valid);
        assert_eq!(ram(), save);
        assert_eq!(rtc(), clock);
        retro_unload_game();
        retro_deinit();
    }
}
