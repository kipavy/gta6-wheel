//! Ini settings (tests first).
use crate::types::GearMode;

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn defaults_parse_cleanly() {
        let (s, w) = Settings::parse(Settings::DEFAULT_INI);
        assert!(w.is_empty());
        assert_eq!(s.steer_lock_deg, 225.0);
        assert_eq!(s.default_mode, GearMode::HPattern);
    }

    #[test]
    fn bad_values_keep_defaults_and_warn() {
        let (s, w) = Settings::parse("spring = 400\nsteer = Q\nnope = 1\nanti_deadzone = abc");
        assert_eq!(s.spring, 30);
        assert_eq!(s.axis_steer.axis, Axis::X);
        assert_eq!(w.len(), 4);
    }

    #[test]
    fn inverted_axis_and_lists() {
        let (s, _) = Settings::parse("brake = Rz-\nshifter = 13,8,9,10,11,12,14\nbuttons = 1=A,2=B");
        assert!(s.axis_brake.invert);
        assert_eq!(s.shifter, [13, 8, 9, 10, 11, 12, 14]);
        assert_eq!(s.buttons, vec![(1, 0x1000), (2, 0x2000)]);
    }

    #[test]
    fn watcher_writes_missing_file_and_reloads() {
        let dir = std::env::temp_dir().join(format!(
            "gta6wheel-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gta6_wheel.ini");
        let (mut w, s) = Watcher::new(path.clone());
        assert_eq!(s.spring, 30);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), Settings::DEFAULT_INI);
        std::thread::sleep(Duration::from_millis(600));
        assert!(w.poll().is_none());
        std::fs::write(&path, "spring = 70\n").unwrap();
        let f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_modified(std::time::SystemTime::now() + Duration::from_secs(10)).unwrap();
        drop(f);
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(w.poll().map(|s| s.spring), Some(70));
        std::thread::sleep(Duration::from_millis(600));
        assert!(w.poll().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
