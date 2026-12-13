//! Shared types.

/// How gears are selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GearMode {
    Automatic,
    Sequential,
    HPattern,
}
