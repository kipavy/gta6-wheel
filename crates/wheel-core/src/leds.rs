//! Rev shift LEDs without their I/O (`shift_leds = 1`): which devices may be written to, how many LEDs are lit and
//! the bytes that light them. Pure.
//!
//! Where the protocols come from:
//! - Logitech G27 and G29: the Linux kernel's `drivers/hid/hid-lg4ff.c` (GPL-2.0-or-later), `lg4ff_set_leds`: the
//!   7-byte output report `f8 12 <mask> 00 00 00 00`, bit 0 = first LED of 5; ids from the kernel's `hid-ids.h`.
//! - Logitech G923 (PlayStation / PC model in its native mode, c266): the same command, from new-lg4ff
//!   (github.com/berarma/new-lg4ff, GPL-2.0-or-later). The Xbox G923 (c26e) and the G Pro speak HID++: not here.
//! - MOZA: ported from Wheel Bridge's `src/WheelBridge.cpp` (GPL-3.0-or-later), which credits Monocoque (Spacefreak18,
//!   GPL-3.0) and Boxflat (Lawstorant, GPL-3.0) for the message layout, checksum and LED bits. The wheel base ids are
//!   the Linux kernel's `hid-ids.h` (`USB_DEVICE_ID_MOZA_R*`).

/// The first LED lights at this share of the top revs...
pub const FROM: f32 = 0.70;
/// ...all are lit at this one, and from it they flash: shift.
pub const FULL: f32 = 0.94;
/// Half a flash (ms).
pub const FLASH_MS: u64 = 90;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A Logitech wheel taking the lg4ff LED report on its HID interface.
    Logitech(&'static str),
    /// A MOZA wheel base taking LED messages on its USB serial port.
    Moza(&'static str),
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Logitech(n) | Kind::Moza(n) => n,
        }
    }

    pub fn leds(self) -> u32 {
        match self {
            Kind::Logitech(_) => 5,
            Kind::Moza(_) => 10,
        }
    }
}

/// The supported device with this USB vendor and product id. Anything not listed is never written to.
pub fn identify(vid: u16, pid: u16) -> Option<Kind> {
    Some(match (vid, pid) {
        (0x046d, 0xc29b) => Kind::Logitech("Logitech G27"),
        (0x046d, 0xc24f) => Kind::Logitech("Logitech G29"),
        (0x046d, 0xc266) => Kind::Logitech("Logitech G923"),
        (0x346e, 0x0000 | 0x0010) => Kind::Moza("MOZA R16/R21"),
        (0x346e, 0x0002 | 0x0012) => Kind::Moza("MOZA R9"),
        (0x346e, 0x0004 | 0x0014) => Kind::Moza("MOZA R5"),
        (0x346e, 0x0005 | 0x0015) => Kind::Moza("MOZA R3"),
        (0x346e, 0x0006 | 0x0016) => Kind::Moza("MOZA R12"),
        _ => return None,
    })
}

fn hex_after(path: &str, tag: &str) -> Option<u16> {
    let at = path.find(tag)? + tag.len();
    let digits = path.get(at..at + 4)?;
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u16::from_str_radix(digits, 16).ok()
}

/// The vendor and product id in a Windows device interface path (`\\?\hid#vid_046d&pid_c24f#...`).
pub fn ids_in_path(path: &str) -> Option<(u16, u16)> {
    let p = path.to_ascii_lowercase();
    Some((hex_after(&p, "vid_")?, hex_after(&p, "pid_")?))
}

/// The LEDs lit (bit 0 = first) out of `count`, for `revs` as a share of the top revs (None: not driving) at
/// `now_ms`.
pub fn mask(revs: Option<f32>, count: u32, now_ms: u64) -> u16 {
    let Some(r) = revs.filter(|r| r.is_finite()) else { return 0 };
    let count = count.min(10);
    if r >= FULL {
        return if (now_ms / FLASH_MS) % 2 == 0 { (1u16 << count) - 1 } else { 0 };
    }
    if r < FROM {
        return 0;
    }
    // The first at FROM, one more every equal step below FULL.
    let lit = (((r - FROM) / (FULL - FROM) * count as f32) as u32 + 1).min(count);
    (1u16 << lit) - 1
}

/// The HID output report for a Logitech wheel: report id 0, then lg4ff's 7 bytes.
pub fn logitech_report(mask: u16) -> [u8; 8] {
    [0x00, 0xf8, 0x12, (mask & 0x1f) as u8, 0x00, 0x00, 0x00, 0x00]
}

fn checksummed(mut m: [u8; 11]) -> [u8; 11] {
    let [body @ .., last] = &mut m;
    *last = body.iter().fold(0x0d, |sum: u8, &b| sum.wrapping_add(b));
    m
}

/// The two serial messages for a MOZA wheel: older firmware (to the base), then newer firmware (to the wheel). Both
/// are sent, as Wheel Bridge does by default.
pub fn moza_messages(mask: u16) -> [[u8; 11]; 2] {
    let (lo, hi) = ((mask & 0xff) as u8, ((mask >> 8) & 0x03) as u8);
    [
        checksummed([0x7e, 0x06, 0x41, 0x13, 0xfd, 0xde, 0, 0, hi, lo, 0]),
        checksummed([0x7e, 0x06, 0x3f, 0x17, 0x1a, 0, lo, hi, 0, 0, 0]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_listed_ids_are_identified() {
        assert_eq!(identify(0x046d, 0xc24f), Some(Kind::Logitech("Logitech G29")));
        assert_eq!(identify(0x046d, 0xc29b), Some(Kind::Logitech("Logitech G27")));
        assert_eq!(identify(0x046d, 0xc266), Some(Kind::Logitech("Logitech G923")));
        assert_eq!(identify(0x346e, 0x0004), Some(Kind::Moza("MOZA R5")));
        for (v, p) in [(0x046d, 0xc26e), (0x046d, 0xc52b), (0x346e, 0x0003), (0x346e, 0xffff), (0x11ff, 0xc24f), (0, 0)] {
            assert_eq!(identify(v, p), None, "{v:04x}:{p:04x}");
        }
    }

    #[test]
    fn ids_are_read_from_device_paths() {
        let hid = r"\\?\HID#VID_046D&PID_C24F#7&1a2b&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        assert_eq!(ids_in_path(hid), Some((0x046d, 0xc24f)));
        let com = r"\\?\usb#vid_346e&pid_0004&mi_00#6&abc&0&0000#{86e0d1e0-8089-11d0-9ce4-08003e301f73}";
        assert_eq!(ids_in_path(com), Some((0x346e, 0x0004)));
        assert_eq!(ids_in_path(r"\\?\acpi#pnp0501#1#{86e0d1e0}"), None);
        assert_eq!(ids_in_path("vid_04"), None);
        assert_eq!(ids_in_path("vid_+46d&pid_c24f"), None);
    }

    #[test]
    fn leds_fill_with_the_revs_then_flash() {
        assert_eq!(mask(None, 5, 0), 0);
        assert_eq!(mask(Some(f32::NAN), 5, 0), 0);
        assert_eq!(mask(Some(0.5), 5, 0), 0);
        assert_eq!(mask(Some(FROM), 5, 0), 0b1);
        assert_eq!(mask(Some(0.80), 5, 0), 0b111);
        assert_eq!(mask(Some(0.935), 5, 0), 0b11111);
        assert_eq!(mask(Some(0.935), 10, 0), 0x3ff);
        assert_eq!(mask(Some(0.97), 5, 0), 0b11111);
        assert_eq!(mask(Some(0.97), 5, FLASH_MS), 0, "the dark half of the flash");
        assert_eq!(mask(Some(0.97), 10, 2 * FLASH_MS), 0x3ff);
    }

    #[test]
    fn logitech_report_is_lg4ffs() {
        assert_eq!(logitech_report(0), [0, 0xf8, 0x12, 0, 0, 0, 0, 0]);
        assert_eq!(logitech_report(0b00111), [0, 0xf8, 0x12, 7, 0, 0, 0, 0]);
        assert_eq!(logitech_report(0xffff)[3], 0x1f, "five LEDs only");
    }

    #[test]
    fn moza_messages_are_wheel_bridges() {
        assert_eq!(
            moza_messages(0),
            [
                [0x7e, 0x06, 0x41, 0x13, 0xfd, 0xde, 0, 0, 0, 0, 0xc0],
                [0x7e, 0x06, 0x3f, 0x17, 0x1a, 0, 0, 0, 0, 0, 0x01],
            ]
        );
        assert_eq!(
            moza_messages(0x3ff),
            [
                [0x7e, 0x06, 0x41, 0x13, 0xfd, 0xde, 0, 0, 0x03, 0xff, 0xc2],
                [0x7e, 0x06, 0x3f, 0x17, 0x1a, 0, 0xff, 0x03, 0, 0, 0x03],
            ]
        );
    }

    /// 0x7e starts a message: none of the masks sent produces one after the first byte.
    #[test]
    fn moza_messages_never_contain_the_start_byte_again() {
        for lit in 0..=10 {
            for m in moza_messages((1u16 << lit) - 1) {
                assert!(m.iter().skip(1).all(|&b| b != 0x7e), "{lit}: {m:02x?}");
            }
        }
    }
}
