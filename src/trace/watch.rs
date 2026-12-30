//! Inspect actual hardware WRAM, not the potentially frozen libretro view.
use crate::GameBoy;
use retroflux_sdk::{
    CoreError, Emulator, FrameContext, InspectMemory, Location, LogicalAddress, MemoryRegion,
    ObservedEmulator, Step,
};
use retroflux_trace::watch::Watch;

impl InspectMemory for GameBoy {
    fn regions(&self) -> &[MemoryRegion] {
        if self.model().is_cgb() {
            &[MemoryRegion {
                name: "wram",
                len: 0x8000,
            }]
        } else {
            &[MemoryRegion {
                name: "wram",
                len: 0x2000,
            }]
        }
    }

    fn resolve(&self, address: LogicalAddress<'_>) -> Option<Location> {
        if address.space != "cpu" || !(0xc000..=0xfdff).contains(&address.address) {
            return None;
        }
        self.regions()[0].location(self.bus.wram_offset(address.address as u16) as u64)
    }

    fn peek(&self, location: Location) -> Option<u8> {
        if location.region != "wram" {
            return None;
        }
        self.bus
            .work_ram(self.model())
            .get(usize::try_from(location.offset).ok()?)
            .copied()
    }
}

impl ObservedEmulator<Watch> for GameBoy {
    fn run_observed(
        &mut self,
        frame: &mut FrameContext<'_>,
        observer: &mut Watch,
    ) -> Result<Step, CoreError> {
        if InspectMemory::peek(self, observer.target()).is_none() {
            return Err("expected a physical WRAM offset".into());
        }
        observer.begin_frame();
        self.bus.watch = Some(*observer);
        let result = self.run_frame(frame);
        *observer = self.bus.watch.take().ok_or("WRAM watch detached")?;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use retroflux_sdk::{Content, Load};

    #[test]
    fn contention_redirects_writes_and_interrupt_pushes_have_no_instruction_pc() {
        let mut rom = vec![0; 32768];
        rom[0x14d] = 0xe7;
        let mut gb = Load::content(Content::Bytes(&rom))
            .build::<GameBoy>()
            .unwrap();
        let mut watch = Watch::new(gb.regions()[0].location(5).unwrap());
        watch.begin_frame();
        gb.bus.watch = Some(watch);
        gb.bus.write(0xff46, 0xc0);
        gb.bus.idle();
        gb.bus.idle();
        gb.bus.write(0xc005, 0x73);
        assert_eq!(gb.bus.watch.unwrap().last_store(), None);
        for _ in 0..165 {
            gb.bus.idle();
        }
        gb.cpu.step(&mut gb.bus);
        gb.cpu.sp = 0xc007;
        gb.cpu.service_interrupt(&mut gb.bus, 0x40);
        let store = gb.bus.watch.unwrap().last_store().unwrap();
        assert_eq!((store.index, store.pc, store.after), (1, None, 1));
    }
}
