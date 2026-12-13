//! XInput import hooks: virtual pad slot, hidden slot, rumble capture.

use wheel_core::types::PadOut;

/// First slot the original reports empty.
pub(crate) fn pick_virtual(_connected: [bool; 4]) -> Option<u32> {
    None
}

/// `dwPacketNumber` for the virtual pad: changes only when the reported state changes.
#[derive(Default)]
pub(crate) struct Packet {
    last: Option<PadOut>,
    n: u32,
}

impl Packet {
    pub(crate) fn next(&mut self, _pad: PadOut) -> u32 {
        let _ = self.last;
        self.n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_slot_picks_first_empty() {
        assert_eq!(pick_virtual([true, false, false, false]), Some(1));
        assert_eq!(pick_virtual([false, false, false, false]), Some(0));
        assert_eq!(pick_virtual([true, true, false, true]), Some(2));
        assert_eq!(pick_virtual([true, true, true, true]), None);
    }

    #[test]
    fn packet_number_increments_only_on_change() {
        let mut p = Packet::default();
        let a = PadOut { buttons: 0, lt: 0, rt: 10, lx: 0 };
        let first = p.next(a);
        assert_eq!(p.next(a), first);
        let b = PadOut { rt: 11, ..a };
        assert_eq!(p.next(b), first.wrapping_add(1));
        assert_eq!(p.next(b), first.wrapping_add(1));
    }
}
