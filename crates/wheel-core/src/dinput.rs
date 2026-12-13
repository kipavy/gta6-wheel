//! DirectInput wheel: device discovery, polling, force-feedback effects, probe logging.
//!
//! `pick` and `probe_diff` are pure and platform-independent; the device itself
//! (`Wheel`) only exists on Windows.

use crate::types::RawWheel;

/// One attached game controller, as seen by discovery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dev {
    /// Product name.
    pub name: String,
    /// Reports force feedback.
    pub ffb: bool,
    /// USB vendor and product ids.
    pub vidpid: (u16, u16),
}

/// The device to open: `wanted` as `VID_xxxx&PID_xxxx` or a product-name substring
/// (case-insensitive); empty → the first force-feedback device that is not an Xbox pad.
pub fn pick(_devs: &[Dev], _wanted: &str) -> Option<usize> {
    None
}

/// One `probe:` line per axis, button or hat that differs between `a` and `b`.
pub fn probe_diff(_a: &RawWheel, _b: &RawWheel) -> Vec<String> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(name: &str, ffb: bool, vidpid: (u16, u16)) -> Dev {
        Dev { name: name.into(), ffb, vidpid }
    }

    #[test]
    fn picks_by_name_or_vidpid() {
        let devs = [dev("Xbox Controller", true, (0x045e, 0x02ff)), dev("PXN-V99", true, (0x11ff, 0x1211))];
        assert_eq!(pick(&devs, ""), Some(1));
        assert_eq!(pick(&devs, "VID_11FF&PID_1211"), Some(1));
        assert_eq!(pick(&devs, "vid_045e&pid_02ff"), Some(0));
        assert_eq!(pick(&devs, "pxn"), Some(1));
        assert_eq!(pick(&devs, "nomatch"), None);
        assert_eq!(pick(&devs, "VID_1234&PID_5678"), None);
        // No force feedback, or only an XInput pad: nothing picked by default.
        assert_eq!(pick(&[dev("PXN-V99", false, (0x11ff, 0x1211))], ""), None);
        assert_eq!(pick(&[dev("Controller (XInput)", true, (0x1234, 0x0001))], ""), None);
        assert_eq!(pick(&[], ""), None);
    }

    #[test]
    fn probe_diff_lists_only_changes() {
        let a = RawWheel { axes: [32768; 8], buttons: 0, pov: None };
        let mut b = a;
        b.axes[2] = 1000;
        b.buttons |= 1 << 4; // button 5
        let d = probe_diff(&a, &b);
        assert_eq!(d.len(), 2, "{d:?}");
        assert!(d[0].contains("Z") && d[0].contains("32768") && d[0].contains("1000"), "{d:?}");
        assert!(d[1].contains("button 5") && d[1].contains("on"), "{d:?}");
        assert!(probe_diff(&a, &a).is_empty());
        let mut c = a;
        c.pov = Some(9000);
        assert_eq!(probe_diff(&a, &c).len(), 1);
    }
}
