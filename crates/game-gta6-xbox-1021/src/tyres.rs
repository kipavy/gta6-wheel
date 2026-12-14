//! Phase-2 research (`research = 1`): what the game computes for each road wheel, for tyre feel, surface feel and
//! damage. Logging spec: `.superpowers/sdd/2026-12-14-wheel-mod-phase15/research-phase2.md` §D (offsets in §B and
//! §C).

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// The raw blocks of a wheel W logged every second: name, start, end (W-relative, end excluded).
pub(crate) const BLOCKS: [(&str, u64, u64); 4] =
    [("T", 0x0000, 0x0080), ("R2", 0x0080, 0x0140), ("R1", 0x0ae0, 0x0bf0), ("cfg", 0x1160, 0x1320)];

/// One wheel's compact reading (§D, every 200 ms). `None`: unreadable.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct WheelSample {
    pub on: Option<u8>,
    pub omega: Option<f32>,
    pub load: Option<f32>,
    pub peak: Option<f32>,
    pub vlat: Option<f32>,
    pub vlong: Option<f32>,
    pub grip: Option<f32>,
    pub camber: Option<f32>,
    pub slipk: Option<f32>,
    pub depth: Option<f32>,
    pub hit: Option<u32>,
    pub ground: Option<u32>,
    pub mat: Option<Vec<u8>>,
    pub c134: Option<f32>,
    pub steer: Option<f32>,
    pub f1190: Option<u64>,
}

/// A line of the tyre log: process ms (the log's clock) and the vehicle, then the text.
pub(crate) fn file_line(ms: u64, veh: u64, text: &str) -> String {
    let _ = (ms, veh, text);
    String::new()
}

/// Bytes as contiguous lowercase hex, in memory order.
pub(crate) fn hex_bytes(b: &[u8]) -> String {
    let _ = b;
    String::new()
}

/// One raw block: `raw w0 R1 W+0x0ae0..0x0bf0: 3f800000 …` (little-endian u32 words), or `: unreadable`.
pub(crate) fn raw_line(i: usize, name: &str, start: u64, end: u64, bytes: Option<&[u8]>) -> String {
    let _ = (i, name, start, end, bytes);
    String::new()
}

/// The compact per-wheel line (§D).
pub(crate) fn compact_line(i: usize, s: &WheelSample) -> String {
    let _ = (i, s);
    String::new()
}

/// The slip angle (degrees) from the contact-patch velocities: atan2(vlat, |vlong|).
pub(crate) fn slip_deg(vlat: Option<f32>, vlong: Option<f32>) -> Option<f32> {
    let _ = (vlat, vlong);
    None
}

/// The main log's line every second.
pub(crate) fn summary_line(s: &[WheelSample]) -> String {
    let _ = s;
    String::new()
}

/// W+0x1190 per wheel, edge-triggered: a change against the last reading.
#[derive(Debug, Default)]
pub(crate) struct Edges {
    last: Vec<Option<u64>>,
}

impl Edges {
    /// Wheel `i` reads `v` (`None`: unreadable, the last reading kept): `(old, new)` when it changed.
    pub(crate) fn feed(&mut self, i: usize, v: Option<u64>) -> Option<(u64, u64)> {
        let _ = (i, v, &mut self.last);
        None
    }
}

/// The change line: old and new values, the bits set and cleared.
pub(crate) fn edge_line(i: usize, old: u64, new: u64) -> String {
    let _ = (i, old, new);
    String::new()
}

/// The next step marker's number: 1, 2, 3…
pub(crate) fn next_mark(counter: &AtomicU32) -> u32 {
    let _ = counter.load(Relaxed);
    0
}

/// `mark: <n>`.
pub(crate) fn mark_line(n: u32) -> String {
    let _ = n;
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> WheelSample {
        WheelSample {
            on: Some(1),
            omega: Some(25.5),
            load: Some(3870.0),
            peak: Some(4100.0),
            vlat: Some(-0.5),
            vlong: Some(11.0),
            grip: Some(1.0),
            camber: Some(0.0123),
            slipk: Some(0.03),
            depth: Some(0.08),
            hit: Some(1),
            ground: Some(0x00ab_cdef),
            mat: Some(vec![0x12, 0, 0, 0, 0, 0xff, 0, 0, 0, 0, 0, 0, 0, 0x20]),
            c134: Some(-1.0),
            steer: Some(0.25),
            f1190: Some(0x8000_0004),
        }
    }

    #[test]
    fn a_tyre_log_line_starts_with_the_process_ms_and_the_vehicle() {
        assert_eq!(file_line(12_345, 0x7ff6_1234_5670, "mark: 3"), "12345 veh=0x7ff612345670 mark: 3");
        assert_eq!(file_line(0, 0, "x"), "0 veh=0x0 x");
    }

    #[test]
    fn the_compact_line_has_every_field_of_the_spec_in_order() {
        assert_eq!(
            compact_line(2, &sample()),
            "w2: on=1 omega=25.500 load=3870.0 peak=4100.0 vlat=-0.500 vlong=11.000 grip=1.000 camber=0.0123 \
             slipk=0.0300 depth=0.0800 hit=1 ground=0xabcdef mat?=1200000000ff0000000000000020 c134=-1.000 \
             steer=0.2500 f1190=0x80000004"
        );
        let none = WheelSample::default();
        assert_eq!(
            compact_line(0, &none),
            "w0: on=? omega=? load=? peak=? vlat=? vlong=? grip=? camber=? slipk=? depth=? hit=? ground=? mat?=? \
             c134=? steer=? f1190=?"
        );
    }

    #[test]
    fn the_hex_block_is_little_endian_words_or_unreadable() {
        assert_eq!(hex_bytes(&[0x00, 0x0a, 0xff]), "000aff");
        assert_eq!(hex_bytes(&[]), "");
        let bytes = [0x00, 0x00, 0x80, 0x3f, 0x04, 0x00, 0x00, 0x80];
        assert_eq!(raw_line(1, "R1", 0xae0, 0xae8, Some(&bytes)), "raw w1 R1 W+0x0ae0..0x0ae8: 3f800000 80000004");
        assert_eq!(raw_line(3, "cfg", 0x1160, 0x1320, None), "raw w3 cfg W+0x1160..0x1320: unreadable");
        // A tail shorter than a word: its bytes as they are.
        assert_eq!(raw_line(0, "T", 0, 6, Some(&[1, 0, 0, 0, 0xab, 0xcd])), "raw w0 T W+0x0000..0x0006: 00000001 abcd");
        // The blocks of §D: 0x80 + 0xc0 + 0x110 + 0x1c0 bytes, words only.
        let total: u64 = BLOCKS.iter().map(|&(_, a, b)| b - a).sum();
        assert_eq!(total, 0x450);
        assert!(BLOCKS.iter().all(|&(_, a, b)| a < b && (b - a) % 4 == 0));
    }

    #[test]
    fn the_summary_line_lists_each_wheel() {
        let mut b = sample();
        b.on = Some(0);
        b.load = Some(0.0);
        b.vlat = Some(1.0);
        b.vlong = Some(-1.0);
        b.f1190 = Some(0);
        assert_eq!(
            summary_line(&[sample(), b, WheelSample::default()]),
            "tyres: on=[1,0,?] load(N)=[3870,0,?] slip=[-2.6,+45.0,?] grip=[1.00,1.00,?] \
             mat?=[1200000000ff0000000000000020,1200000000ff0000000000000020,?] f1190=[0x80000004,0x0,?]"
        );
        assert_eq!(summary_line(&[]), "tyres: on=[] load(N)=[] slip=[] grip=[] mat?=[] f1190=[]");
    }

    #[test]
    fn the_slip_angle_is_in_degrees_against_the_rolling_direction() {
        assert_eq!(slip_deg(Some(0.0), Some(10.0)), Some(0.0));
        assert!((slip_deg(Some(1.0), Some(1.0)).unwrap() - 45.0).abs() < 1e-4);
        assert!((slip_deg(Some(1.0), Some(-1.0)).unwrap() - 45.0).abs() < 1e-4, "reversing: same sign");
        assert!((slip_deg(Some(-1.0), Some(0.0)).unwrap() + 90.0).abs() < 1e-4);
        assert_eq!(slip_deg(None, Some(1.0)), None);
        assert_eq!(slip_deg(Some(f32::NAN), Some(1.0)), None);
    }

    #[test]
    fn the_f1190_edge_detector_fires_on_a_change_only() {
        let mut e = Edges::default();
        assert_eq!(e.feed(0, Some(0x20)), None, "the first reading is not a change");
        assert_eq!(e.feed(3, Some(0x0)), None, "another wheel, first reading");
        assert_eq!(e.feed(0, Some(0x20)), None);
        assert_eq!(e.feed(0, None), None, "unreadable: nothing, the last kept");
        assert_eq!(e.feed(0, Some(0x8000_0024)), Some((0x20, 0x8000_0024)));
        assert_eq!(e.feed(0, Some(0x8000_0024)), None, "once");
        assert_eq!(e.feed(3, Some(0x4)), Some((0, 0x4)));
        assert_eq!(e.feed(0, Some(0x20)), Some((0x8000_0024, 0x20)), "back again");
        assert_eq!(
            edge_line(1, 0x20, 0x8000_0004),
            "f1190 w1: 0x20 -> 0x80000004 (set 0x80000004, cleared 0x20)"
        );
    }

    #[test]
    fn markers_count_from_one() {
        let c = AtomicU32::new(0);
        assert_eq!([next_mark(&c), next_mark(&c), next_mark(&c)], [1, 2, 3]);
        assert_eq!(mark_line(1), "mark: 1");
        assert_eq!(mark_line(12), "mark: 12");
    }
}
