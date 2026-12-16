//! OAM DMA ($FF46). Writing a source page starts a 160-byte copy into OAM
//! that takes one M-cycle per byte. While it runs the CPU is locked out of
//! everything except high RAM, and $FF46 reads back the source page.

pub const LENGTH: u8 = 0xA0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OamDma {
    source_page: u8,
    /// Bytes left to copy; zero when idle.
    remaining: u8,
}

impl OamDma {
    pub fn is_active(&self) -> bool {
        self.remaining != 0
    }

    pub fn read_register(&self) -> u8 {
        if self.is_active() {
            self.source_page
        } else {
            0xFF
        }
    }

    pub fn start(&mut self, page: u8) {
        self.source_page = page;
        self.remaining = LENGTH;
    }

    /// Source address of the next byte to copy.
    pub fn next_source(&self) -> u16 {
        (self.source_page as u16) << 8 | (LENGTH - self.remaining) as u16
    }

    /// Consume one M-cycle of the transfer: the source address and OAM
    /// index of the byte to copy, or None when idle.
    pub fn step(&mut self) -> Option<(u16, usize)> {
        if !self.is_active() {
            return None;
        }
        let index = (LENGTH - self.remaining) as usize;
        let source = self.next_source();
        self.remaining -= 1;
        Some((source, index))
    }

    pub fn cancel(&mut self) {
        self.remaining = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_160_bytes_one_per_cycle_then_reports_idle() {
        let mut dma = OamDma::default();
        let mut oam = [0u8; 0xA0];
        assert_eq!(dma.read_register(), 0xFF);
        dma.start(0xC0);
        assert_eq!(dma.read_register(), 0xC0);
        let source = |address: u16| (address & 0xFF) as u8 ^ 0x5A;
        for i in 0..LENGTH {
            assert!(dma.is_active());
            let (address, index) = dma.step().unwrap();
            assert_eq!(index, i as usize);
            oam[index] = source(address);
            assert_eq!(oam[i as usize], i ^ 0x5A);
        }
        assert!(!dma.is_active());
        assert_eq!(dma.read_register(), 0xFF);
    }
}
