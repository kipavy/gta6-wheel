//! The player's vehicle: whether the player is seated in one, which one, in which seat, and its type.
//!
//! Ported from VODKA (https://github.com/skuza-oss/vodka) `crates/larp-hle/src/vehicle.rs` (`seat()`,
//! `in_play()`, `vehicle_ped_is_in()`, `is_driver_of()`, `veh_seat_comp()`, `ped_from_pool_ref()`,
//! `ecs_slot_with_size()`, `veh_has_tag()`, `vehicle_model_type()`), upstream commit
//! ad61e45734ef790fe2de3f16e425eb566e48fc2d, by its authors. License: GPL-3.0 (this crate is GPL-3.0-or-later).
//! The chain is VODKA's, offset for offset and check for check (every `ptr_ok`, bound and type-byte check; one
//! bound relaxed: an entity index may use the whole 0x1ffff handle mask, as the game's own getters do);
//! what differs: every read goes through a reader that refuses memory that is not committed and readable
//! (`ReadProcessMemory` on our own process), so a freed entity gives "unknown" instead of a fault, and any failed
//! read means "not in a vehicle". VODKA's map-screen check (`mouselook::map_active`) is VODKA's own state and is
//! not ported.
//!
//! Memory reads only, no natives, no hook: [`start`] runs a poller on our own thread (every 50 ms, like VODKA's
//! pad thread) that publishes the result to atomics; [`player_vehicle`] reads them (cheap, from any thread,
//! the gearbox hook included). A change is published after 2 consecutive identical samples. While the game is
//! paused or in its frontend the last published value is kept.
//!
//! (RVAs from the preferred base 0x140000000; every address is the mapped base + RVA.)

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Acquire, Ordering::Release, Ordering::SeqCst};

const UI_FRONTEND_ACTIVE: u64 = 0x0984_8c01;
const USER_PAUSE: u64 = 0x0abb_e2e0;
const MENU_PAUSE: u64 = 0x0abb_e2e1;
const SYS_PAUSE: u64 = 0x0744_6278;
const LOCAL_PLAYER: u64 = 0x0ab5_6e38;

const ENTITY_TYPE_VEHICLE: u8 = 2;
const ENTITY_TYPE_PED: u8 = 3;
const INVALID_HANDLE_IDX: u32 = 0x0001_ffff;
/// Vehicle model info (`[veh + 0x20]`): `(u8 [+0x99] & 7) == 5` is a vehicle; `u32 [+0x1dc]` is `eVehicleType`.
const MODEL_TYPE_MASK: u8 = 0x07;
const MODEL_TYPE_VEHICLE: u8 = 5;
const VEH_MODEL_TYPE_OFF: u64 = 0x1dc;

const PED_COMP_STRIDE: u64 = 0x0abb_eecc;
const PED_COMP_MAP: u64 = 0x0abb_eed8;
const PED_COMP_POOLS: u64 = 0x0abb_eee8;
const PED_COMP_VEH_ALT: u64 = 0x46;
const PED_COMP_VEHICLE: u64 = 0x47;
const PED_IN_VEHICLE_BIT: u32 = 0x20;
const PED_POOL: u64 = 0x0abb_6918;
const ENTITY_POOL_PED: u64 = 0x0abb_e7d8;
const GLOBAL_COMP_REGISTRY: u64 = 0x0abb_f3b0;
const GLOBAL_COMP_REG_STRIDE: u64 = 0x238;
const VEH_SEAT_COMP_SLOT_OFF: u64 = 0x77;
const VEH_COMP_STRIDE: u64 = 0x0abb_dfe4;
const VEH_COMP_MAP: u64 = 0x0abb_dff0;
const VEH_COMP_POOLS: u64 = 0x0abb_e000;
const VEH_COMP_TAGS: u64 = 0x0d;
const VEH_TAGS_BITSET_OFF: u64 = 0x680;
const VEH_TAG_MGR: u64 = 0x0856_6280;
const VEH_TAG_WHEELCHAIR: u32 = 0xb9c8_d333;

/// The poller's period.
const POLL_MS: u64 = 50;
/// The speed sampling period while the player drives a car or a quad.
const SPEED_POLL_MS: u64 = 16;

/// `eVehicleType` of the player's vehicle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VehicleKind {
    /// Type 0: cars, and trucks, vans and buses too.
    Car,
    Quad,
    Bike,
    Bicycle,
    Boat,
    Plane,
    Heli,
    Blimp,
    Train,
    /// Any other type (`u32::MAX`: the model info could not be read).
    Other(u32),
}

impl VehicleKind {
    /// From `eVehicleType`: 0 car, 1 plane, 2 quad, 5 heli, 6 blimp, 7 bike, 8 bicycle, 9-11 boat, 12-13 train.
    pub fn from_type(t: u32) -> Self {
        match t {
            0 => VehicleKind::Car,
            1 => VehicleKind::Plane,
            2 => VehicleKind::Quad,
            5 => VehicleKind::Heli,
            6 => VehicleKind::Blimp,
            7 => VehicleKind::Bike,
            8 => VehicleKind::Bicycle,
            9..=11 => VehicleKind::Boat,
            12 | 13 => VehicleKind::Train,
            t => VehicleKind::Other(t),
        }
    }

    /// The kinds the wheel drives (a gearbox, four wheels).
    pub fn drivable(self) -> bool {
        matches!(self, VehicleKind::Car | VehicleKind::Quad)
    }

    /// `(code, raw)` for the atomics: code 0..=9, raw only for `Other`.
    fn code(self) -> (u8, u32) {
        match self {
            VehicleKind::Car => (0, 0),
            VehicleKind::Quad => (1, 0),
            VehicleKind::Bike => (2, 0),
            VehicleKind::Bicycle => (3, 0),
            VehicleKind::Boat => (4, 0),
            VehicleKind::Plane => (5, 0),
            VehicleKind::Heli => (6, 0),
            VehicleKind::Blimp => (7, 0),
            VehicleKind::Train => (8, 0),
            VehicleKind::Other(t) => (9, t),
        }
    }

    fn from_code(code: u8, raw: u32) -> Self {
        match code {
            0 => VehicleKind::Car,
            1 => VehicleKind::Quad,
            2 => VehicleKind::Bike,
            3 => VehicleKind::Bicycle,
            4 => VehicleKind::Boat,
            5 => VehicleKind::Plane,
            6 => VehicleKind::Heli,
            7 => VehicleKind::Blimp,
            8 => VehicleKind::Train,
            _ => VehicleKind::Other(raw),
        }
    }
}

/// The vehicle the player is seated in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlayerVehicle {
    /// The `CVehicle`.
    pub ptr: usize,
    /// Its ECS handle (`+0x9c`).
    pub handle: u32,
    /// In the driver's seat (a wheelchair counts as a passenger, as in VODKA).
    pub driver: bool,
    pub kind: VehicleKind,
}

impl PlayerVehicle {
    /// Whether the wheel drives it: the player is the driver of a car or a quad.
    pub fn wheel(&self) -> bool {
        self.driver && self.kind.drivable()
    }

    /// Whether the player rides it: seated, not its driver, in a car or a quad (the kinds the impact path follows
    /// for the driver). Only the impact jolts are felt then (`passenger_impacts`).
    pub fn riding(&self) -> bool {
        !self.driver && self.kind.drivable()
    }
}

/// A memory reader: `len` bytes at an address, `None` when they cannot be read.
pub(crate) type Read<'a> = &'a dyn Fn(u64, usize) -> Option<Vec<u8>>;

/// Little-endian reads through a [`Read`].
pub(crate) struct Mem<'a>(pub(crate) Read<'a>);

impl Mem<'_> {
    pub(crate) fn bytes<const N: usize>(&self, at: u64) -> Option<[u8; N]> {
        let v = (self.0)(at, N)?;
        v.get(..N)?.try_into().ok()
    }
    pub(crate) fn u8(&self, at: u64) -> Option<u8> {
        self.bytes::<1>(at).map(|b| b[0])
    }
    pub(crate) fn u16(&self, at: u64) -> Option<u16> {
        self.bytes(at).map(u16::from_le_bytes)
    }
    pub(crate) fn u32(&self, at: u64) -> Option<u32> {
        self.bytes(at).map(u32::from_le_bytes)
    }
    pub(crate) fn u64(&self, at: u64) -> Option<u64> {
        self.bytes(at).map(u64::from_le_bytes)
    }
    pub(crate) fn f32(&self, at: u64) -> Option<f32> {
        self.bytes(at).map(f32::from_le_bytes)
    }
}

pub(crate) fn ptr_ok(at: u64) -> bool {
    at >= 0x1_0000 && (at >> 47) == 0 && (at & 3) == 0
}

fn ptr_ok_u16(at: u64) -> bool {
    at >= 0x1_0000 && (at >> 47) == 0 && (at & 1) == 0
}

/// One look at the game.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sample {
    /// Paused or in the frontend: nothing to say (the last value is kept).
    NotInPlay,
    /// In play: the vehicle the player sits in, or none.
    Seen(Option<PlayerVehicle>),
}

/// VODKA's `in_play()` (without its map check): `None` when the globals cannot be read.
fn in_play(m: &Mem, base: u64) -> Option<bool> {
    Some(
        m.u8(base + UI_FRONTEND_ACTIVE)? == 0
            && m.u8(base + USER_PAUSE)? == 0
            && m.u8(base + MENU_PAUSE)? == 0
            && m.u8(base + SYS_PAUSE)? == 0,
    )
}

/// VODKA's `seat()`, through `read`, for the image at `base`.
pub(crate) fn walk(base: u64, read: Read) -> Sample {
    let m = Mem(read);
    match in_play(&m, base) {
        Some(false) => return Sample::NotInPlay,
        None => return Sample::Seen(None),
        Some(true) => {}
    }
    Sample::Seen(seated(&m, base))
}

/// The local player's ped, as the seat walk reads it: `None` when unreadable or not a pointer.
pub(crate) fn local_player(m: &Mem, base: u64) -> Option<u64> {
    m.u64(base + LOCAL_PLAYER).filter(|&p| ptr_ok(p))
}

fn seated(m: &Mem, base: u64) -> Option<PlayerVehicle> {
    let player = local_player(m, base)?;
    let handle = m.u32(player + 0x9c)?;
    let veh = vehicle_ped_is_in(m, base, player, handle)?;
    let veh_handle = m.u32(veh + 0x9c)?;
    let driver = is_driver_of(m, base, veh, player) && !is_wheelchair_veh(m, base, veh);
    let kind = vehicle_model_type(m, veh).map_or(VehicleKind::Other(u32::MAX), VehicleKind::from_type);
    Some(PlayerVehicle { ptr: usize::try_from(veh).ok()?, handle: veh_handle, driver, kind })
}

fn ecs_slot_with_size(m: &Mem, ent_idx: u64, stride: u64, map: u64, pools: u64, comp_id: u64) -> Option<(u64, u64)> {
    // The game's component getters (0x14515d910) only mask the index with 0x1ffff: so does this (VODKA stopped at
    // 0xffff, which would miss vehicles in the upper half of the pool).
    if ent_idx > u64::from(INVALID_HANDLE_IDX) || stride == 0 || stride > 0x400 || comp_id >= stride || !ptr_ok_u16(map) || !ptr_ok(pools)
    {
        return None;
    }
    let slot = m.u16(map.checked_add((ent_idx * stride + comp_id) * 2)?)?;
    if slot == 0xffff {
        return None;
    }
    let pool_base = m.u64(pools + comp_id * 16)?;
    let elem_size = m.u64(pools + comp_id * 16 + 8)?;
    if !ptr_ok(pool_base) || !(1..=0x4_0000).contains(&elem_size) {
        return None;
    }
    let comp = pool_base.checked_add(u64::from(slot).checked_mul(elem_size)?)?;
    ptr_ok(comp).then_some((comp, elem_size))
}

fn ped_comp(m: &Mem, base: u64, ped_handle: u32, comp_id: u64) -> Option<u64> {
    if (ped_handle & 0x003e_0000) != 0x0006_0000 {
        return None;
    }
    let stride = u64::from(m.u32(base + PED_COMP_STRIDE)?);
    let map = m.u64(base + PED_COMP_MAP)?;
    let pools = m.u64(base + PED_COMP_POOLS)?;
    ecs_slot_with_size(m, u64::from(ped_handle & INVALID_HANDLE_IDX), stride, map, pools, comp_id).map(|(c, _)| c)
}

fn ped_from_pool_ref(m: &Mem, base: u64, ped_ref: u32) -> Option<u64> {
    let idx = ped_ref & INVALID_HANDLE_IDX;
    if idx == INVALID_HANDLE_IDX {
        return None;
    }
    let mut pool = m.u64(base + PED_POOL)?;
    if !ptr_ok(pool) {
        pool = m.u64(base + ENTITY_POOL_PED)?;
    }
    if !ptr_ok(pool) {
        return None;
    }
    let storage = m.u64(pool)?;
    let elem_size = u64::from(m.u32(pool + 0x08)?);
    let flags_ptr = m.u64(pool + 0x28)?;
    let occ_mask = m.u32(pool + 0x30)?;
    if !ptr_ok(storage) || !ptr_ok(flags_ptr) || occ_mask == 0 || !(1..=0x4_0000).contains(&elem_size) {
        return None;
    }
    let flag = m.u32(flags_ptr + u64::from(idx) * 4)?;
    if (flag & occ_mask) != occ_mask || (flag & 0x07fe_0000) != (ped_ref & 0xfffe_0000) {
        return None;
    }
    let ped = storage.checked_add(u64::from(idx).checked_mul(elem_size)?)?;
    (ptr_ok(ped) && m.u8(ped + 0x30)? == ENTITY_TYPE_PED).then_some(ped)
}

fn vehicle_ped_is_in(m: &Mem, base: u64, player: u64, ped_handle: u32) -> Option<u64> {
    if m.u8(player + 0x30)? != ENTITY_TYPE_PED {
        return None;
    }
    if let Some(comp) = ped_comp(m, base, ped_handle, PED_COMP_VEHICLE) {
        let flags = m.u32(comp + 0x10);
        let veh = m.u64(comp + 0x898);
        if let (Some(flags), Some(veh)) = (flags, veh) {
            if flags & PED_IN_VEHICLE_BIT != 0 && ptr_ok(veh) && m.u8(veh + 0x30) == Some(ENTITY_TYPE_VEHICLE) {
                return Some(veh);
            }
        }
    }
    let comp = ped_comp(m, base, ped_handle, PED_COMP_VEH_ALT)?;
    if m.u8(comp + 0xdb2)? & 1 != 0 {
        let veh = m.u64(comp + 0xda0)?;
        if ptr_ok(veh) && m.u8(veh + 0x30)? == ENTITY_TYPE_VEHICLE {
            return Some(veh);
        }
    }
    None
}

fn veh_seat_comp(m: &Mem, base: u64, veh_handle: u32) -> Option<u64> {
    if (veh_handle & 0x003e_0000) != 0x0004_0000 {
        return None;
    }
    let ent_idx = u64::from(veh_handle & INVALID_HANDLE_IDX);
    let type_idx = u64::from((veh_handle >> 17) & 0x1f);
    let reg = base + GLOBAL_COMP_REGISTRY + type_idx * GLOBAL_COMP_REG_STRIDE;
    let stride = u64::from(m.u32(reg + 0x14)?);
    let comp_slot = m.u8(reg + VEH_SEAT_COMP_SLOT_OFF)?;
    if comp_slot == 0xff {
        return None;
    }
    let map = m.u64(reg + 0x20)?;
    let pools = m.u64(reg + 0x30)?;
    ecs_slot_with_size(m, ent_idx, stride, map, pools, u64::from(comp_slot)).map(|(c, _)| c)
}

fn is_driver_of(m: &Mem, base: u64, veh: u64, player: u64) -> bool {
    let driver = || -> Option<bool> {
        let veh_handle = m.u32(veh + 0x9c)?;
        let seat_mgr = veh_seat_comp(m, base, veh_handle)? + 0x40;
        let driver_seat = u64::from(m.u8(seat_mgr)?);
        if driver_seat > 0x0f {
            return Some(false);
        }
        let ped_ref = m.u32(seat_mgr + 0x44 + driver_seat * 4)?;
        Some(ped_from_pool_ref(m, base, ped_ref) == Some(player))
    };
    driver().unwrap_or(false)
}

fn veh_has_tag(m: &Mem, base: u64, veh_handle: u32, tag_hash: u32) -> Option<bool> {
    if (veh_handle & 0x003e_0000) != 0x0004_0000 {
        return Some(false);
    }
    let ent_idx = u64::from(veh_handle & INVALID_HANDLE_IDX);
    let stride = u64::from(m.u32(base + VEH_COMP_STRIDE)?);
    let map = m.u64(base + VEH_COMP_MAP)?;
    let pools = m.u64(base + VEH_COMP_POOLS)?;
    let (comp, elem_size) = ecs_slot_with_size(m, ent_idx, stride, map, pools, VEH_COMP_TAGS)?;
    let mgr = m.u64(base + VEH_TAG_MGR)?;
    if !ptr_ok(mgr) {
        return Some(false);
    }
    let table = m.u64(mgr + 0x10)?;
    let limit = m.u32(mgr + 0x3c)? as i32;
    if !ptr_ok(table) || limit <= 0 {
        return Some(false);
    }
    let count = m.u32(table + 0x14)?;
    let hashes = m.u64(table + 0x18)?;
    if count == 0 || count > 8192 || !ptr_ok(hashes) {
        return Some(false);
    }
    let max_bits = (limit as u32).min(4096);
    // The whole hash table in one read (at most 32 KB), not one read per entry.
    let table = (m.0)(hashes, count as usize * 4)?;
    let found = table.chunks_exact(4).position(|h| u32::from_le_bytes([h[0], h[1], h[2], h[3]]) == tag_hash);
    let Some(bit) = found.and_then(|i| u32::try_from(i).ok()) else { return Some(false) };
    if bit >= max_bits {
        return Some(false);
    }
    let word_off = VEH_TAGS_BITSET_OFF + u64::from(bit >> 5) * 4;
    if word_off + 4 > elem_size {
        return Some(false);
    }
    let word = m.u32(comp + word_off)?;
    Some((word >> (bit & 31)) & 1 != 0)
}

/// A vehicle's ECS component `comp_id` (the per-type vehicle tables, as for the tag component 0x0d and the
/// drivetrain component 0x32): its address and element size, `None` when it has none or a read fails.
pub(crate) fn veh_comp(m: &Mem, base: u64, veh_handle: u32, comp_id: u64) -> Option<(u64, u64)> {
    if (veh_handle & 0x003e_0000) != 0x0004_0000 {
        return None;
    }
    let ent_idx = u64::from(veh_handle & INVALID_HANDLE_IDX);
    let stride = u64::from(m.u32(base + VEH_COMP_STRIDE)?);
    let map = m.u64(base + VEH_COMP_MAP)?;
    let pools = m.u64(base + VEH_COMP_POOLS)?;
    ecs_slot_with_size(m, ent_idx, stride, map, pools, comp_id)
}

fn is_wheelchair_veh(m: &Mem, base: u64, veh: u64) -> bool {
    let veh = veh & !0x0f;
    if !ptr_ok(veh) {
        return false;
    }
    m.u32(veh + 0x9c).and_then(|h| veh_has_tag(m, base, h, VEH_TAG_WHEELCHAIR)).unwrap_or(false)
}

fn vehicle_model_type(m: &Mem, veh: u64) -> Option<u32> {
    let veh = veh & !0x0f;
    if !ptr_ok(veh) {
        return None;
    }
    let model_info = m.u64(veh + 0x20)?;
    if !ptr_ok(model_info) || m.u8(model_info + 0x99)? & MODEL_TYPE_MASK != MODEL_TYPE_VEHICLE {
        return None;
    }
    m.u32(model_info + VEH_MODEL_TYPE_OFF)
}

/// Publishes a value only once it was sampled twice in a row.
#[derive(Debug)]
pub(crate) struct Debounce<T> {
    published: T,
    pending: Option<T>,
}

impl<T: Copy + PartialEq> Debounce<T> {
    pub(crate) const fn new(initial: T) -> Self {
        Debounce { published: initial, pending: None }
    }

    /// One sample: the new value when the published one changes.
    pub(crate) fn feed(&mut self, sample: T) -> Option<T> {
        if sample == self.published {
            self.pending = None;
            return None;
        }
        if self.pending == Some(sample) {
            self.published = sample;
            self.pending = None;
            return Some(sample);
        }
        self.pending = Some(sample);
        None
    }
}

/// The published vehicle: bit 63 present, bit 56 driver, bits 48..56 the kind's code, bits 0..48 the pointer
/// (`ptr_ok` keeps it below 2^47).
static PUBLISHED: AtomicU64 = AtomicU64::new(0);
/// The handle (low 32 bits) and an `Other` kind's raw type (high 32 bits).
static PUBLISHED_EXTRA: AtomicU64 = AtomicU64::new(0);
/// Bumped before and after each publish (odd while writing), so the pair is read consistently.
static PUBLISH_SEQ: AtomicU64 = AtomicU64::new(0);

const PRESENT: u64 = 1 << 63;
const DRIVER: u64 = 1 << 56;
const PTR_MASK: u64 = (1 << 48) - 1;

fn pack(v: Option<PlayerVehicle>) -> (u64, u64) {
    match v {
        None => (0, 0),
        Some(v) => {
            let (code, raw) = v.kind.code();
            let driver = if v.driver { DRIVER } else { 0 };
            (
                PRESENT | driver | (u64::from(code) << 48) | (v.ptr as u64 & PTR_MASK),
                (u64::from(raw) << 32) | u64::from(v.handle),
            )
        }
    }
}

fn unpack(a: u64, b: u64) -> Option<PlayerVehicle> {
    (a & PRESENT != 0).then(|| PlayerVehicle {
        ptr: (a & PTR_MASK) as usize,
        handle: b as u32,
        driver: a & DRIVER != 0,
        kind: VehicleKind::from_code((a >> 48) as u8, (b >> 32) as u32),
    })
}

fn publish(v: Option<PlayerVehicle>) {
    let (a, b) = pack(v);
    // Odd while writing: a reader of the pair tries again.
    PUBLISH_SEQ.fetch_add(1, SeqCst);
    PUBLISHED_EXTRA.store(b, SeqCst);
    PUBLISHED.store(a, SeqCst);
    PUBLISH_SEQ.fetch_add(1, SeqCst);
}

/// The vehicle the player is seated in, as last published by the poller (`None` on foot, before the image is
/// found, or on another build). Cheap: callable from any thread.
pub fn player_vehicle() -> Option<PlayerVehicle> {
    let a = PUBLISHED.load(Acquire);
    unpack(a, PUBLISHED_EXTRA.load(Acquire))
}

/// The current seating: changes with every published seat change (getting out and back in is a new seating). The
/// publish sequence, rounded down to the last complete publish.
pub(crate) fn seating() -> u64 {
    PUBLISH_SEQ.load(SeqCst) & !1
}

/// Tests: publishes a vehicle as the poller does.
#[cfg(test)]
pub(crate) fn test_publish(v: Option<PlayerVehicle>) {
    PLAYER_GEARBOX.store(0, SeqCst);
    publish(v);
}

/// Tests: publishes a link as the poller does.
#[cfg(test)]
pub(crate) fn test_link(gearbox: u64, handling: u64) {
    PLAYER_HANDLING.store(handling, SeqCst);
    PLAYER_GEARBOX.store(gearbox, SeqCst);
}

/// The pointer of the vehicle the wheel drives (the player drives a car or a quad), or 0. One atomic load: for
/// the gearbox hook.
pub(crate) fn wheel_vehicle() -> u64 {
    wheel_ptr(PUBLISHED.load(Acquire))
}

/// The vehicle the wheel drives ([`wheel_vehicle`]) and its ECS handle, as one consistent pair (the handle tells a
/// vehicle from a later one at the same address): read under the publish sequence, at most 3 tries.
pub(crate) fn wheel_vehicle_and_handle() -> (u64, u32) {
    let mut pair = (0, 0);
    for _ in 0..3 {
        let s1 = PUBLISH_SEQ.load(SeqCst);
        pair = (wheel_ptr(PUBLISHED.load(SeqCst)), PUBLISHED_EXTRA.load(SeqCst) as u32);
        if s1 & 1 == 0 && PUBLISH_SEQ.load(SeqCst) == s1 {
            return pair;
        }
    }
    pair
}

/// Whether the game is in play (not paused, not in its frontend), as the seat walk last saw it. Cheap.
pub fn game_in_play() -> bool {
    IN_PLAY.load(Acquire)
}

/// The vehicle whose matrix the impact poll follows: the one the wheel drives, else, while the runtime says the
/// player rides as a passenger with impacts on ([`crate::impacts::riding`]), the car (or quad) the player sits in;
/// or 0. One atomic load.
pub(crate) fn impact_vehicle() -> u64 {
    impact_ptr(PUBLISHED.load(Acquire), crate::impacts::riding())
}

/// [`impact_vehicle`] from the packed word and the runtime's riding flag.
fn impact_ptr(a: u64, riding: bool) -> u64 {
    let wheel = helm_ptr(a);
    if wheel != 0 || !riding {
        return wheel;
    }
    let kind = VehicleKind::from_code((a >> 48) as u8, 0);
    if a & PRESENT != 0 && a & DRIVER == 0 && kind.drivable() {
        a & PTR_MASK
    } else {
        0
    }
}

/// What the speed thread does this turn: `driving` (the speed track samples the wheel vehicle, its speed published
/// for the pedals) and `impacts` (the impact vehicle's matrix polled every 4 ms). From one packed word, whether
/// the game is in play, the runtime's riding flag and whether it wants impacts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SpeedPlan {
    pub(crate) driving: bool,
    pub(crate) impacts: bool,
}

pub(crate) fn speed_plan(a: u64, in_play: bool, riding: bool, impacts_on: bool) -> SpeedPlan {
    let driving = in_play && helm_ptr(a) != 0;
    SpeedPlan { driving, impacts: in_play && impacts_on && impact_ptr(a, riding) != 0 }
}

/// [`wheel_vehicle`] from the packed word.
fn wheel_ptr(a: u64) -> u64 {
    let kind = VehicleKind::from_code((a >> 48) as u8, 0);
    if a & PRESENT != 0 && a & DRIVER != 0 && kind.drivable() {
        a & PTR_MASK
    } else {
        0
    }
}

/// The vehicle whose motion is sampled (speed, impacts) and that the wheel steers: [`wheel_ptr`], or the boat the
/// player drives. The car-only paths (gearbox, tyres, direct steering...) keep [`wheel_ptr`].
fn helm_ptr(a: u64) -> u64 {
    let kind = VehicleKind::from_code((a >> 48) as u8, 0);
    if a & PRESENT != 0 && a & DRIVER != 0 && kind == VehicleKind::Boat {
        a & PTR_MASK
    } else {
        wheel_ptr(a)
    }
}

/// [`helm_ptr`] of the published seat. One atomic load.
pub(crate) fn helm_vehicle() -> u64 {
    helm_ptr(PUBLISHED.load(Acquire))
}

/// Reads `len` bytes at `at` if they are committed and readable.
#[cfg(windows)]
pub(crate) fn read_guarded(at: u64, len: usize) -> Option<Vec<u8>> {
    let mut v = vec![0u8; len];
    crate::image::read_into(usize::try_from(at).ok()?, &mut v).then_some(v)
}

/// Whether the game is in play (not paused, not in its frontend), as the seat walk last saw it.
static IN_PLAY: AtomicBool = AtomicBool::new(false);

/// How long something takes, over its first [`TIMING_SAMPLES`] measurements while the player drives: told once.
#[derive(Debug, Default)]
pub(crate) struct Timing {
    n: u32,
    total_us: u64,
    max_us: u64,
    told: bool,
}

/// Measurements before [`Timing`] tells its average and maximum.
const TIMING_SAMPLES: u32 = 120;

impl Timing {
    /// One measurement (µs): `Some((average ms, max ms))` once, at the [`TIMING_SAMPLES`]th.
    pub(crate) fn add(&mut self, us: u64) -> Option<(f32, f32)> {
        if self.told {
            return None;
        }
        self.n += 1;
        self.total_us = self.total_us.saturating_add(us);
        self.max_us = self.max_us.max(us);
        if self.n < TIMING_SAMPLES {
            return None;
        }
        self.told = true;
        Some((self.total_us as f32 / self.n as f32 / 1000.0, self.max_us as f32 / 1000.0))
    }

    /// Out of the car or paused before it told: the count starts over.
    pub(crate) fn restart(&mut self) {
        if !self.told {
            *self = Timing::default();
        }
    }
}

/// Starts the player's threads for the image at `base` (once, after the image is found):
/// - the seat poller, every 50 ms: samples the player's vehicle, publishes debounced changes, and runs the gearbox
///   calibration scan when one is pending;
/// - the speed sampler, every 16 ms while the player drives: the vehicle's matrix speed. Its own thread, so the
///   seat walk (or a calibration scan) never delays it.
#[cfg(windows)]
pub(crate) fn start(base: usize) {
    use std::time::{Duration, Instant};
    // The time scale is read by the speed thread from this base (set before it starts).
    crate::slowmo::set_base(base);
    let seat = std::thread::Builder::new().name("gta6_wheel player".into()).spawn(move || {
        let mut debounce = Debounce::new(None);
        let mut walk_time = Timing::default();
        let mut link = LinkTrack::default();
        let mut lock = crate::vehicle::LockTrack::default();
        let mut mass = crate::vehicle::MassTrack::default();
        let mut research = crate::research::Research::default();
        let mut tyres = crate::tyres::Tyres::default();
        let mut feel = crate::tyres::Feel::default();
        let mut direct = crate::steering::News::default();
        let mut cabin = crate::wheel_anim::News::default();
        let mut autodrive = crate::autodrive::Detect::default();
        let mut next = Instant::now();
        loop {
            let started = Instant::now();
            match walk(base as u64, &read_guarded) {
                Sample::Seen(v) => {
                    IN_PLAY.store(true, Release);
                    if let Some(v) = debounce.feed(v) {
                        // The link goes first: the hook loads the vehicle, then the link, so it never pairs the
                        // new vehicle with the old one's gearbox.
                        PLAYER_GEARBOX.store(0, SeqCst);
                        // Direct steering stops at once on any seat change (republished below for a new O).
                        crate::steering::seat_changed();
                        // The cabin wheel too.
                        crate::wheel_anim::seat_changed();
                        // The game's auto-drive too: off at once.
                        if autodrive.seat_changed() {
                            crate::steering::set_autodrive(false);
                            wheel_core::log::line(crate::autodrive::line(false, 0));
                        }
                        publish(v);
                    }
                }
                Sample::NotInPlay => IN_PLAY.store(false, Release),
            }
            // The exact link for the vehicle the wheel drives, walked on every poll (a drivetrain the game
            // destroyed reads as none at once, never as a stale gearbox).
            let (veh, handle) = wheel_vehicle_and_handle();
            let mem = Mem(&read_guarded);
            // A link kept while the walk fails is re-checked by its gearbox's handling pointer (one guarded read).
            let (gearbox, electric, line) = link.feed(
                veh,
                handle,
                || drivetrain_of(&mem, base as u64, veh, handle),
                |gb| mem.u64(gb + GB_HANDLING),
            );
            LINK_ELECTRIC.store(electric, SeqCst);
            // Its handling pointer before the gearbox: a hook that loads the new gearbox sees the new handling.
            PLAYER_HANDLING.store(link.handling, SeqCst);
            PLAYER_GEARBOX.store(gearbox, SeqCst);
            if let Some(line) = line {
                wheel_core::log::line(line);
            }
            // The steering lock, read once per vehicle from the walked drivetrain (reads only).
            let (word, line) = lock.feed(&mem, veh, handle, link.sim);
            crate::vehicle::publish_lock(word);
            if let Some(line) = line {
                wheel_core::log::line(line);
            }
            // The mass, read once per vehicle from its physics instance (reads only).
            let (word, line) = mass.feed(&mem, veh, handle);
            crate::vehicle::publish_mass(word);
            if let Some(line) = line {
                wheel_core::log::line(line);
            }
            crate::gearbox::link_tick(gearbox, IN_PLAY.load(Acquire));
            // The game's auto-drive (C0C+0x9c and +0xa8, reads only), before direct steering is published (it stands
            // aside while auto-drive is on); while on, the game's steering for the wheel's follow.
            let flags = if veh != 0 { crate::autodrive::read_flags(&mem, base as u64, handle) } else { None };
            crate::autodrive::publish_flags(flags);
            let change = autodrive.feed(ms(), veh, handle, flags);
            for line in autodrive.take_lines() {
                wheel_core::log::line(line);
            }
            if let Some(on) = change {
                crate::steering::set_autodrive(on);
                wheel_core::log::line(crate::autodrive::line(on, veh));
            }
            let game_steer = if autodrive.on() { crate::autodrive::read_steer(&mem, link.sim) } else { None };
            crate::autodrive::publish_steer(handle, game_steer);
            // Direct steering (`steer_direct`): the O of the vehicle the wheel drives while the runtime wants it.
            for line in crate::steering::poll(&mut direct, veh, link.comp, ms()) {
                wheel_core::log::line(line);
            }
            // The cabin wheel (`wheel_anim`): the vehicle the wheel drives while the runtime sends its angle.
            for line in crate::wheel_anim::poll(&mut cabin, veh, autodrive.on(), ms()) {
                wheel_core::log::line(line);
            }
            // How long a walk takes (run 4: the loop took 250 ms), told once after 120 walks while driving.
            if wheel_vehicle() != 0 {
                if let Some((avg, max)) = walk_time.add(started.elapsed().as_micros() as u64) {
                    wheel_core::log::line(format!("player vehicle: a seat walk takes {avg:.2} ms (max {max:.2} ms)"));
                }
            } else {
                walk_time.restart();
            }
            // Phase 2 force feedback: the tyre signals of the vehicle the wheel drives (reads only), published with
            // their time for the runtime; nothing while paused (the walk reads the pause flags: NotInPlay) or while
            // the time scale reads 0.
            let (state, lines) = if IN_PLAY.load(Acquire) && !crate::slowmo::time_stopped() {
                {
                    let (mut st, lines) = feel.poll(&mem, veh, handle, link.comp, link.sim, ms());
                    if let Some(st) = st.as_mut() {
                        // How wet the roads are (the game's weather, 0..1).
                        st.wetness = mem.f32(base as u64 + 0xab4_6228).filter(|w| (0.0..=1.0).contains(w)).unwrap_or(0.0);
                    }
                    (st, lines)
                }
            } else {
                (None, Vec::new())
            };
            crate::tyres::publish_feel(veh, handle, ms(), state);
            // The road feel's wheel pointers (the runtime reads their suspension every tick), with a state only.
            crate::tyres::publish_road(veh, handle, ms(), state.and(feel.road_wheels()));
            for line in lines {
                wheel_core::log::line(line);
            }
            // Discovery build (`research = 1`): reads only, after the walk is timed; state kept while paused.
            if crate::research::on() {
                if IN_PLAY.load(Acquire) {
                    let kmh = vehicle_motion().map(|(v, _)| v);
                    for line in research.tick(&mem, base as u64, veh, handle, gearbox != 0, ms(), kmh) {
                        wheel_core::log::line(line);
                    }
                    // Phase 2: tyres, surface, damage (its own file; reads only).
                    let out = tyres.tick(&mem, base as u64, veh, handle, gearbox != 0, ms(), kmh.map(|v| v / 3.6));
                    crate::tyres::emit(veh, out);
                }
            } else {
                research = crate::research::Research::default();
                tyres = crate::tyres::Tyres::default();
                crate::tyres::drop_marks();
            }
            crate::gearbox::calibrate_pending();
            next += Duration::from_millis(POLL_MS);
            let now = Instant::now();
            if next > now {
                std::thread::sleep(next - now);
            } else {
                next = now;
            }
        }
    });
    if let Err(e) = seat {
        wheel_core::log::line(format!("player vehicle poller not started: {e} (the wheel stays idle)"));
        return;
    }
    let speed = std::thread::Builder::new().name("gta6_wheel speed".into()).spawn(move || {
        let mut track = SpeedTrack::default();
        let mut news = SpeedNews::default();
        let mut period = Timing::default();
        let mut last: Option<Instant> = None;
        let mut feed = crate::impacts::ImpactFeed::default();
        // The real impact poll period while driving, measured once over 120 polls (like the speed sampling).
        let mut impact_period = Timing::default();
        let mut impact_last: Option<Instant> = None;
        let mut impacts_were_on = false;
        // The game's time scale, read at each poll (with the matrix): slow motion mutes the impacts and scales the
        // speed.
        let mut gate = crate::slowmo::SlowGate::default();
        let mut slots = crate::slowmo::ScaleSlots::default();
        let mut scale_told = false;
        loop {
            let (scale, reads) = crate::slowmo::time_scale(&mut slots);
            // A pause reads 0 on the main scale: the tyre feel publishes nothing then.
            crate::slowmo::publish_stopped(&reads);
            let now_ms = ms();
            if !scale_told {
                scale_told = true;
                wheel_core::log::line(crate::slowmo::startup_line(&reads));
            }
            for line in slots.armed_lines() {
                wheel_core::log::line(line);
            }
            if let Some(edge) = gate.update(scale, slots.request_low(), now_ms) {
                // A step edge (weapon wheel, aim): the impact and speed histories start over (the scale is read a
                // little after the matrix changed). A ramp edge (crash camera): both go on in game time.
                if edge.step() {
                    feed.reset();
                    track.edge_reset();
                }
                // Only a step slow motion retracts the jolt just before it (a crash camera follows a real crash).
                if edge.cancel() {
                    crate::impacts::retract();
                }
                if let Some(line) = gate.line(&edge, now_ms) {
                    wheel_core::log::line(line);
                }
            }
            crate::slowmo::publish_gate(&gate);
            if let Some(line) = gate.long_line(now_ms, slots.lowest()) {
                wheel_core::log::line(line);
            }
            // Driving: the speed track (for the pedals). Impacts (real wheel, impacts = 1), driving or riding as a
            // passenger (passenger_impacts = 1): the matrix every 4 ms on top; off: exactly the old 16 ms loop.
            let SpeedPlan { driving, impacts } = speed_plan(
                PUBLISHED.load(Acquire),
                IN_PLAY.load(Acquire),
                crate::impacts::riding(),
                crate::impacts::enabled(),
            );
            if impacts {
                crate::impacts::sample(&mut feed, &mut gate);
                let now = Instant::now();
                if let Some(at) = impact_last {
                    if let Some((avg, max)) = impact_period.add(now.duration_since(at).as_micros() as u64) {
                        wheel_core::log::line(format!(
                            "impacts: matrix polled every {avg:.1} ms while driving (max {max:.1} ms, measured)"
                        ));
                    }
                }
                impact_last = Some(now);
            } else {
                impact_last = None;
                impact_period.restart();
                if impacts_were_on {
                    feed.reset();
                }
            }
            if impacts != impacts_were_on {
                impacts_were_on = impacts;
                if impacts {
                    wheel_core::log::line(format!(
                        "impacts: on (vehicle matrix polled every {} ms while driving)",
                        crate::impacts::IMPACT_POLL_MS
                    ));
                }
            }
            // With impacts the loop turns every 4 ms: the speed is still sampled about every 16 ms.
            let speed_due = !impacts
                || last.is_none_or(|at| at.elapsed() >= Duration::from_millis(SPEED_POLL_MS.saturating_sub(1)));
            if driving {
                if speed_due {
                    sample_speed(&mut track, &mut news, gate.factor());
                    // The real sampling period while driving, measured once over 120 samples.
                    let now = Instant::now();
                    if let Some(at) = last {
                        if let Some((avg, max)) = period.add(now.duration_since(at).as_micros() as u64) {
                            wheel_core::log::line(format!(
                                "speed: sampling every {avg:.1} ms while driving (max {max:.1} ms, measured)"
                            ));
                        }
                    }
                    last = Some(now);
                }
            } else {
                last = None;
                period.restart();
                // In play on foot: one sample with no vehicle resets the track. Paused: nothing (the track starts
                // over on the gap).
                if IN_PLAY.load(Acquire) {
                    sample_speed(&mut track, &mut news, gate.factor());
                }
            }
            let pause = if impacts {
                crate::impacts::IMPACT_POLL_MS
            } else if driving {
                SPEED_POLL_MS
            } else {
                POLL_MS
            };
            std::thread::sleep(Duration::from_millis(pause));
        }
    });
    // Discovery build only (idles unless `research = 1`): its own thread, reads only.
    crate::timescale::start(base);
    crate::autodrive_scan::start(base);
    match speed {
        Ok(_) => wheel_core::log::line(
            "player vehicle: polling every 50 ms (memory reads, after VODKA); its speed every 16 ms while driving \
             (own thread)",
        ),
        Err(e) => {
            wheel_core::log::line(format!("speed sampler not started: {e} (the pedals use the gearbox estimate)"))
        }
    }
}

// ---- The vehicle → gearbox link ----------------------------------------------------------------------------------
//
// Found by static analysis of the title image (`.superpowers/sdd/2026-12-13-wheel-mod-phase1/research-gearbox-link.md`):
// the vehicle's ECS component 0x32 (the per-type vehicle tables, as for the wheelchair tag) holds a tagged pointer
// back to the `CVehicle` at +0x08 and the drivetrain sim object S at +0xc0 (vtable base + 0x61fa1c0, created and
// destroyed by the game with the vehicle's parts). S + 0x30d8 is the gearbox, the gearbox update's rcx; S + 0x30d0
// the engine. The drivetrain update reads them as `[S+0x2e30+0x2a8]` and `[S+0x2e30+0x2a0]`.

const VEH_COMP_DRIVETRAIN: u64 = 0x32;
/// In component 0x32: a tagged pointer (`& !0xf`) back to the `CVehicle`; the drivetrain sim S.
const DT_OWNER: u64 = 0x08;
const DT_SIM: u64 = 0xc0;
/// S's vtable (RVA), stored by its factory 0x1666700.
const SIM_VTABLE_RVA: u64 = 0x061f_a1c0;
/// In S: the engine and the gearbox (`S + 0x2e30 + 0x2a0 / 0x2a8`).
const SIM_ENGINE: u64 = 0x30d0;
const SIM_GEARBOX: u64 = 0x30d8;
/// In the gearbox: its handling pointer, gear count (u32, 1..=16), first gear index, and the gearless flag (the
/// wrapper 0x1451998f0 sends a gearbox with `u8 [+0xf5] == 1` to the electric code, never to the hooked update).
const GB_HANDLING: u64 = 0x08;
pub(crate) const GB_GEARS: u64 = 0xd4;
const GB_FIRST: u64 = 0xe8;
const GB_ELECTRIC: u64 = 0xf5;

/// The player's vehicle's drivetrain, as linked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Drivetrain {
    /// Component 0x32, the drivetrain sim S, its engine and its gearbox.
    pub comp: u64,
    pub sim: u64,
    pub engine: u64,
    pub gearbox: u64,
    /// A gearless (electric) gearbox: the hook never sees it.
    pub electric: bool,
    /// The gearbox's handling pointer (`*(G+8)`): the hook checks it too, so a gearbox freed and reallocated at the
    /// same address within a poll is not taken for the player's.
    pub handling: u64,
}

/// Why a vehicle has no link: the first hop that failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LinkMiss {
    /// Not a vehicle handle.
    Handle(u32),
    /// A read failed at this address.
    Unreadable(u64),
    /// The vehicle has no component 0x32 (or one too small).
    NoComponent,
    /// The component's back-pointer (this value) is not the vehicle.
    Owner(u64),
    /// No drivetrain sim (or a bad pointer).
    Sim(u64),
    /// The drivetrain sim's vtable (this value) is not S's.
    Vtable(u64),
    /// No gearbox (or a bad pointer), or a bad handling pointer.
    Gearbox(u64),
    /// The gearbox's gear count and first gear do not look like a gearbox.
    Gears(u32, u32),
    /// The vehicle's handle now (this value) is not the one published: another vehicle at the same address.
    Stale(u32),
}

impl LinkMiss {
    pub(crate) fn reason(self) -> String {
        match self {
            LinkMiss::Handle(h) => format!("handle {h:#x} is not a vehicle's"),
            LinkMiss::Unreadable(at) => format!("unreadable at {at:#x}"),
            LinkMiss::NoComponent => "no drivetrain component 0x32".to_owned(),
            LinkMiss::Owner(o) => format!("component 0x32 belongs to {o:#x}"),
            LinkMiss::Sim(s) => format!("drivetrain {s:#x}"),
            LinkMiss::Vtable(v) => format!("drivetrain vtable {v:#x}"),
            LinkMiss::Gearbox(g) => format!("gearbox {g:#x}"),
            LinkMiss::Gears(n, first) => format!("gearbox with {n} gears, first {first}"),
            LinkMiss::Stale(h) => format!("the vehicle's handle is now {h:#x}"),
        }
    }
}

/// The drivetrain of `veh` (its ECS handle `handle`), every hop checked: the component's back-pointer, S's vtable,
/// the gearbox's and its handling's pointers, its gears (unless gearless). Reads only.
pub(crate) fn drivetrain_of(m: &Mem, base: u64, veh: u64, handle: u32) -> Result<Drivetrain, LinkMiss> {
    if handle & 0x003e_0000 != 0x0004_0000 {
        return Err(LinkMiss::Handle(handle));
    }
    let u64_at = |at: u64| m.u64(at).ok_or(LinkMiss::Unreadable(at));
    let stride = u64::from(m.u32(base + VEH_COMP_STRIDE).ok_or(LinkMiss::Unreadable(base + VEH_COMP_STRIDE))?);
    let (map, pools) = (u64_at(base + VEH_COMP_MAP)?, u64_at(base + VEH_COMP_POOLS)?);
    let idx = u64::from(handle & INVALID_HANDLE_IDX);
    let (comp, size) =
        ecs_slot_with_size(m, idx, stride, map, pools, VEH_COMP_DRIVETRAIN).ok_or(LinkMiss::NoComponent)?;
    if size < DT_SIM + 8 {
        return Err(LinkMiss::NoComponent);
    }
    // The full handle (generation bits included): a later vehicle at the same address is not this one.
    let now = m.u32(veh + 0x9c).ok_or(LinkMiss::Unreadable(veh + 0x9c))?;
    if now != handle {
        return Err(LinkMiss::Stale(now));
    }
    let owner = u64_at(comp + DT_OWNER)?;
    if owner & !0xf != veh {
        return Err(LinkMiss::Owner(owner));
    }
    let sim = u64_at(comp + DT_SIM)?;
    if !ptr_ok(sim) || sim & 7 != 0 {
        return Err(LinkMiss::Sim(sim));
    }
    let vtable = u64_at(sim)?;
    if vtable != base + SIM_VTABLE_RVA {
        return Err(LinkMiss::Vtable(vtable));
    }
    let gearbox = u64_at(sim + SIM_GEARBOX)?;
    let engine = u64_at(sim + SIM_ENGINE)?;
    // The hook takes only 8-aligned gearboxes.
    if !ptr_ok(gearbox) || gearbox & 7 != 0 {
        return Err(LinkMiss::Gearbox(gearbox));
    }
    let handling = u64_at(gearbox + GB_HANDLING)?;
    if !ptr_ok(handling) {
        return Err(LinkMiss::Gearbox(gearbox));
    }
    let electric = m.u8(gearbox + GB_ELECTRIC).ok_or(LinkMiss::Unreadable(gearbox + GB_ELECTRIC))? == 1;
    if !electric {
        let gears = m.u32(gearbox + GB_GEARS).ok_or(LinkMiss::Unreadable(gearbox + GB_GEARS))?;
        let first = m.u32(gearbox + GB_FIRST).ok_or(LinkMiss::Unreadable(gearbox + GB_FIRST))?;
        if !(1..=16).contains(&gears) || first >= gears {
            return Err(LinkMiss::Gears(gears, first));
        }
    }
    Ok(Drivetrain { comp, sim, engine, gearbox, electric, handling })
}

/// The link's state on the poller: what to publish for the vehicle the wheel drives, and what to log (once per
/// vehicle: the exact link, or why there is none; again if its gearbox changes or the link is lost).
///
/// Once walked, the link is kept for that vehicle (pointer and full handle) while the walk fails, as long as the
/// kept gearbox's handling pointer still reads the same (run 6: the drivetrain pointer S read null 0.45 s after
/// getting in while the same gearbox kept updating and being commanded). The hook checks that handling pointer
/// again at each update, so a gearbox freed and reused is never commanded. Dropped when the vehicle or its handle
/// changes (the seat poller publishes 0 off the driver's seat) or the handling no longer matches; a later walk
/// that yields another gearbox for the same vehicle replaces it.
#[derive(Debug, Default)]
pub(crate) struct LinkTrack {
    vehicle: u64,
    handle: u32,
    /// The gearbox last told (0: none yet).
    told: u64,
    told_none: bool,
    told_lost: bool,
    /// The link kept for this vehicle: gearbox, its handling pointer, gearless, its component 0x32.
    kept: Option<(u64, u64, bool, u64)>,
    /// The gearbox whose "kept while the walk fails" line was told.
    told_kept: u64,
    /// The published gearbox's handling pointer (0 with none).
    pub(crate) handling: u64,
    /// The drivetrain sim S walked by the last poll (0: the walk failed), for the per-vehicle reads.
    pub(crate) sim: u64,
    /// The published gearbox's component 0x32 (O, as walked or kept; 0 with none), for direct steering.
    pub(crate) comp: u64,
}

impl LinkTrack {
    /// One poll for the vehicle the wheel drives (0: none) and its handle; `look` walks the chain, `handling_of`
    /// reads a gearbox's handling pointer (guarded; only for a kept link while the walk fails). Returns the gearbox
    /// to publish (0: none), whether it is gearless, and a line to log.
    pub(crate) fn feed(
        &mut self,
        vehicle: u64,
        handle: u32,
        look: impl FnOnce() -> Result<Drivetrain, LinkMiss>,
        handling_of: impl FnOnce(u64) -> Option<u64>,
    ) -> (u64, bool, Option<String>) {
        if (vehicle, handle) != (self.vehicle, self.handle) {
            *self = LinkTrack { vehicle, handle, ..LinkTrack::default() };
        }
        self.sim = 0;
        self.comp = 0;
        if vehicle == 0 {
            return (0, false, None);
        }
        match look() {
            Ok(d) => {
                self.sim = d.sim;
                self.comp = d.comp;
                let switched = self.kept.filter(|k| k.0 != d.gearbox).map(|k| k.0);
                let line = if let Some(was) = switched {
                    self.told = d.gearbox;
                    Some(format!(
                        "link: vehicle {vehicle:#x} handle {handle:#x} now links to gearbox {:#x} (was {was:#x}): \
                         switched; drivetrain {:#x}{}",
                        d.gearbox,
                        d.sim,
                        if d.electric { ", electric (no gearbox)" } else { "" }
                    ))
                } else {
                    (self.told != d.gearbox).then(|| {
                        self.told = d.gearbox;
                        format!(
                            "link: vehicle {vehicle:#x} handle {handle:#x} → drivetrain {:#x} gearbox {:#x} (exact); \
                             engine {:#x}, component 0x32 at {:#x}{}",
                            d.sim,
                            d.gearbox,
                            d.engine,
                            d.comp,
                            if d.electric {
                                "; electric (no gearbox): steering and pedals only, no gears"
                            } else {
                                "; taken over at its first update"
                            }
                        )
                    })
                };
                self.kept = Some((d.gearbox, d.handling, d.electric, d.comp));
                self.handling = d.handling;
                (d.gearbox, d.electric, line)
            }
            Err(miss) => {
                // Kept only through the drivetrain-pointer hop (S null or unreadable): any other miss (another
                // handle, another owner, another vtable, a bad gearbox) says the chain itself changed: dropped.
                let s_hop = |comp: u64| miss == LinkMiss::Sim(0) || miss == LinkMiss::Unreadable(comp + DT_SIM);
                if self.kept.is_some_and(|k| !s_hop(k.3)) {
                    self.kept = None;
                }
                if let Some((gearbox, handling, electric, comp)) = self.kept {
                    let now = handling_of(gearbox);
                    if now == Some(handling) {
                        // Kept: the same gearbox, its handling unchanged (told once per gearbox).
                        let line = (std::mem::replace(&mut self.told_kept, gearbox) != gearbox).then(|| {
                            if miss == LinkMiss::Sim(0) {
                                format!(
                                    "link: drivetrain pointer cleared, keeping gearbox {gearbox:#x} (handling still \
                                     matches)"
                                )
                            } else {
                                format!(
                                    "link: the walk failed ({}), keeping gearbox {gearbox:#x} (handling still matches)",
                                    miss.reason()
                                )
                            }
                        });
                        self.handling = handling;
                        self.comp = comp;
                        return (gearbox, electric, line);
                    }
                    // The handling changed or is unreadable: the gearbox is not the vehicle's any more.
                    self.kept = None;
                    self.told_lost = true;
                    self.handling = 0;
                    return (
                        0,
                        false,
                        Some(format!(
                            "link: lost for this vehicle ({}; gearbox {gearbox:#x} handling now {}, was {handling:#x}); \
                             the throttle finder stands in until it is back",
                            miss.reason(),
                            now.map_or("unreadable".to_owned(), |h| format!("{h:#x}"))
                        )),
                    );
                }
                // Never a stale gearbox: nothing published until the walk succeeds again.
                let line = if self.told == 0 {
                    (!std::mem::replace(&mut self.told_none, true)).then(|| {
                        format!("link: none for this vehicle ({}); falling back to the throttle finder", miss.reason())
                    })
                } else {
                    (!std::mem::replace(&mut self.told_lost, true)).then(|| {
                        format!(
                            "link: lost for this vehicle ({}); the throttle finder stands in until it is back",
                            miss.reason()
                        )
                    })
                };
                self.handling = 0;
                (0, false, line)
            }
        }
    }
}

/// The player's gearbox by the link (0: none, or not the seated driver of a car or quad), and whether it is
/// gearless. Written by the poller: cleared before each change of the published vehicle, so a reader that loads
/// the vehicle first and this after never pairs a vehicle with another one's gearbox.
static PLAYER_GEARBOX: AtomicU64 = AtomicU64::new(0);
static LINK_ELECTRIC: AtomicBool = AtomicBool::new(false);
/// The linked gearbox's handling pointer (stored before the gearbox).
static PLAYER_HANDLING: AtomicU64 = AtomicU64::new(0);

/// The linked gearbox's handling pointer, as walked: load it after [`player_gearbox`].
pub(crate) fn player_handling() -> u64 {
    PLAYER_HANDLING.load(SeqCst)
}

/// The player's gearbox by the exact link, 0 when there is none (one atomic load: for the gearbox hook). Load the
/// vehicle ([`wheel_vehicle_and_handle`]) first.
pub(crate) fn player_gearbox() -> u64 {
    PLAYER_GEARBOX.load(SeqCst)
}

/// Whether the linked gearbox is gearless (an electric car).
pub(crate) fn link_electric() -> bool {
    LINK_ELECTRIC.load(SeqCst)
}

// ---- The vehicle's speed, from its entity matrix ----------------------------------------------------------------

/// The entity matrix: 4 rows of 4 f32 at `entity + 0x40` (Kerosene, `src/bodyshape.cpp`, for peds: "the ped's
/// entity matrix (+0x40)"); in GTA's layout row 0 right, row 1 forward, row 2 up, row 3 the position. Assumed the
/// same for vehicles (same entity header: `+0x20` model info, `+0x30` type, `+0x9c` handle) and checked at run
/// time ([`Matrix::plausible`]).
const ENTITY_MATRIX: u64 = 0x40;

/// An entity matrix's rows (x, y, z; the w column is not used).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Matrix {
    pub rows: [[f32; 3]; 4],
}

impl Matrix {
    /// Whether this looks like a rotation and a world position: rows 0..3 of unit length and at right angles,
    /// a finite position inside +-100 km.
    pub(crate) fn plausible(&self) -> bool {
        let finite = self.rows.iter().flatten().all(|v| v.is_finite());
        let unit = self.rows[..3].iter().all(|r| (dot(r, r) - 1.0).abs() < 0.05);
        let square = dot(&self.rows[0], &self.rows[1]).abs() < 0.05
            && dot(&self.rows[0], &self.rows[2]).abs() < 0.05
            && dot(&self.rows[1], &self.rows[2]).abs() < 0.05;
        let in_world = self.rows[3].iter().all(|v| v.abs() < MAX_COORD);
        finite && unit && square && in_world
    }
}

/// A position beyond this (m, any axis) is not a world position.
const MAX_COORD: f32 = 100_000.0;

fn dot(a: &[f32; 3], b: &[f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The entity matrix of `veh` (one 64-byte read).
pub(crate) fn read_matrix(read: Read, veh: u64) -> Option<Matrix> {
    let bytes = read(veh.checked_add(ENTITY_MATRIX)?, 64)?;
    let f = |i: usize| -> Option<f32> { Some(f32::from_le_bytes(bytes.get(i * 4..i * 4 + 4)?.try_into().ok()?)) };
    let row = |r: usize| -> Option<[f32; 3]> { Some([f(r * 4)?, f(r * 4 + 1)?, f(r * 4 + 2)?]) };
    Some(Matrix { rows: [row(0)?, row(1)?, row(2)?, row(3)?] })
}

/// A matrix read the game was not writing at the time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Stable {
    /// Two reads in a row agreed (`None`: unreadable).
    Read(Option<Matrix>),
    /// Every pair of reads differed: the game kept writing it (a torn copy would mix two frames); skip the sample.
    Torn,
}

/// Read pairs tried by [`read_matrix_stable`].
const STABLE_TRIES: usize = 3;

/// The entity matrix of `veh`, read until two reads in a row agree (at most [`STABLE_TRIES`] pairs): a 64-byte
/// copy is not atomic, and one taken while the physics writes the matrix mixes two frames (run 4's spikes).
pub(crate) fn read_matrix_stable(read: Read, veh: u64) -> Stable {
    let mut last = read_matrix(read, veh);
    for _ in 0..STABLE_TRIES {
        let again = read_matrix(read, veh);
        // Bit-for-bit (`PartialEq` on f32 would never call two NaNs equal).
        let same = match (last, again) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                a.rows.iter().flatten().zip(b.rows.iter().flatten()).all(|(x, y)| x.to_bits() == y.to_bits())
            }
            _ => false,
        };
        if same {
            return Stable::Read(again);
        }
        last = again;
    }
    Stable::Torn
}

/// The speed is the position change between physics frames: a sample whose position did not change since the
/// last one is no new frame (it waits), and each frame is timed when first seen. The speed is taken from the
/// newest frame at least [`SPEED_WINDOW_MS`] older, so the timing error (one poll at each end, about 16 ms) is a
/// small share of it. Run 5: over a fixed 48 ms window of polls the readings held 0, 1 or 2 frames (the emulator's
/// frame times vary), so they read 0 or double at speed: 90 dropped as outliers, and the restarts left the speed
/// stale (the pedal source flapped).
///
/// No new frame for [`STILL_MS`]: a frame at the same place (stopped; or a hitch, which then reads as outliers
/// first). A sample more than [`SPEED_GAP_MS`] after the last frame starts over (a pause). A speed above
/// [`SPEED_JUMP_KMH`] is a teleport. The acceleration is the speed change over at least [`ACCEL_WINDOW_MS`].
///
/// A reading further from the expected speed (the smoothed one, carried on at the present acceleration) than the
/// car can change speed in the time is an outlier: dropped (its position is not kept), the previous speed stays.
/// The limit is [`OUTLIER_FLOOR_KMH`] plus [`MAX_ACCEL_KMH_S`] for the time plus [`OUTLIER_SHARE`] of the speed
/// (the timing error). After [`OUTLIER_MAX`] in a row the car really did change speed (a crash): it starts over
/// from there. The first reading after a start is used once the next agrees. A reading that turns the forward
/// speed around (both beyond [`STOPPED_KMH`]) needs a second one agreeing.
const SPEED_WINDOW_MS: u64 = 96;
const STILL_MS: u64 = 100;
/// 12 m/s² in km/h per s (hard braking is about 10 m/s²; a crash is the 3-in-a-row rule).
const MAX_ACCEL_KMH_S: f32 = 43.2;
const OUTLIER_FLOOR_KMH: f32 = 8.0;
const OUTLIER_SHARE: f32 = 0.25;
const OUTLIER_MAX: u32 = 3;
const SPEED_MIN_DT_MS: u64 = 5;
const SPEED_GAP_MS: u64 = 500;
const SPEED_JUMP_KMH: f32 = 600.0;
const ACCEL_WINDOW_MS: u64 = 96;
/// The share of a new reading in the smoothed speed (light: the brake cut needs it fresh).
const SPEED_NEW: f32 = 0.7;
/// Under this forward speed (km/h, either way) the car counts as stopped (the pedals' threshold).
const STOPPED_KMH: f32 = wheel_core::pedals::STOPPED_KMH;
/// Frames kept (positions and speeds): 16 frames at 60 Hz is 256 ms, past both windows.
const HISTORY: usize = 16;

/// A small ring of timed values, newest last.
#[derive(Debug, Clone, Copy)]
struct Ring<T: Copy> {
    items: [(T, u64); HISTORY],
    len: usize,
    next: usize,
}

impl<T: Copy + Default> Default for Ring<T> {
    fn default() -> Self {
        Ring { items: [(T::default(), 0); HISTORY], len: 0, next: 0 }
    }
}

impl<T: Copy + Default> Ring<T> {
    fn push(&mut self, v: T, t: u64) {
        self.items[self.next] = (v, t);
        self.next = (self.next + 1) % HISTORY;
        self.len = (self.len + 1).min(HISTORY);
    }
    fn last(&self) -> Option<(T, u64)> {
        (self.len > 0).then(|| self.items[(self.next + HISTORY - 1) % HISTORY])
    }
    /// The newest value at least `age` ms older than `now`.
    fn at_least(&self, now: u64, age: u64) -> Option<(T, u64)> {
        (1..=self.len)
            .map(|k| self.items[(self.next + HISTORY - k) % HISTORY])
            .find(|&(_, t)| now.saturating_sub(t) >= age)
    }
}

/// The vehicle's velocity along its own axes, from the position change between matrices of the same vehicle.
#[derive(Debug, Default)]
pub(crate) struct SpeedTrack {
    veh: u64,
    /// Frames: positions with the game clock when first seen, timed (real ms) when first seen.
    pos: Ring<([f32; 3], f64)>,
    /// Smoothed forward speeds given.
    fwd: Ring<f32>,
    /// The smoothed speeds (km/h) along rows 0, 1, 2, and when.
    smoothed: Option<[f32; 3]>,
    smoothed_at: u64,
    /// The first reading since the start, waiting for the next one to agree.
    first: Option<[f32; 3]>,
    /// Outliers in a row.
    rejects: u32,
    /// A reading turned the forward speed around: the next must agree.
    flip_pending: bool,
    /// The last frame held back (an outlier, or a turn waiting for another frame): polled again, it says nothing
    /// new (run 5 review: a re-poll of the same frame confirmed its own turn, or counted twice as an outlier).
    held: Option<[f32; 3]>,
    /// The last call took a new frame (the published speed is fresh only then: a dead stop or a hitch goes stale
    /// after 250 ms and the pedals use the gearbox estimate).
    pub(crate) fresh: bool,
    /// Outliers dropped in this vehicle (for the log; kept across starts over).
    pub(crate) dropped: u32,
    /// The smoothed forward acceleration (km/h per s).
    accel: f32,
    /// The game clock (game ms: real ms times the time scale, integrated over the samples), the real time it was
    /// last advanced and the factor then (kept across starts over: the frames are stamped with it).
    clock: f64,
    clock_at: Option<u64>,
    clock_factor: f32,
}

/// The largest difference (any axis, km/h) between a reading over `dt_ms` and the expected speed `speed_kmh` (any
/// direction): see [`SPEED_WINDOW_MS`].
fn speed_change_limit(dt_ms: u64, speed_kmh: f32) -> f32 {
    OUTLIER_FLOOR_KMH + MAX_ACCEL_KMH_S * dt_ms as f32 / 1000.0 + OUTLIER_SHARE * speed_kmh.abs()
}

fn norm(v: &[f32; 3]) -> f32 {
    dot(v, v).sqrt()
}

fn far(a: &[f32; 3], b: &[f32; 3], limit: f32) -> bool {
    a.iter().zip(b).any(|(x, y)| (x - y).abs() > limit)
}

pub(crate) fn same_place(a: &[f32; 3], b: &[f32; 3]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

impl SpeedTrack {
    /// The forward acceleration (km/h per s, smoothed), 0 when unknown.
    pub(crate) fn accel_kmh_s(&self) -> f32 {
        self.accel
    }

    /// One sample at `now_ms`: the vehicle (0: none) and its matrix (None: unreadable). Returns the speed (km/h,
    /// smoothed) along the matrix's rows 0 (right), 1 (forward), 2 (up), or None (no vehicle, an implausible
    /// matrix, the first samples, a gap or a jump: it starts over). No new frame or an outlier: the previous speed.
    #[cfg(test)]
    pub(crate) fn sample(&mut self, veh: u64, m: Option<Matrix>, now_ms: u64) -> Option<[f32; 3]> {
        self.sample_scaled(veh, m, now_ms, 1.0)
    }

    /// A slow-motion edge: the history starts over (a window across the edge mixes two clocks), keeping the
    /// vehicle and its outlier count.
    pub(crate) fn edge_reset(&mut self) {
        *self = SpeedTrack {
            veh: self.veh,
            dropped: self.dropped,
            clock: self.clock,
            clock_at: self.clock_at,
            clock_factor: self.clock_factor,
            ..SpeedTrack::default()
        };
    }

    /// [`SpeedTrack::sample`] in game time: each frame is stamped with the game clock (advanced by the time scale
    /// `factor`, from [`crate::slowmo::speed_factor`]; 1.0 in normal play), and a reading is the displacement over
    /// the game time between its frames, so the smoothing and the outliers work on the game's speed, ramps included;
    /// the acceleration is that game-time speed's rate of change per real second. In slow motion a reading past
    /// ±400 km/h is an outlier.
    pub(crate) fn sample_scaled(&mut self, veh: u64, m: Option<Matrix>, now_ms: u64, factor: f32) -> Option<[f32; 3]> {
        self.fresh = false;
        let m = match m {
            Some(m) if veh != 0 && m.plausible() => m,
            _ => {
                *self = SpeedTrack::default();
                return None;
            }
        };
        // The game clock: the factor at both ends of the interval averaged (a ramp is linear between samples).
        let factor = crate::slowmo::speed_factor(Some(factor));
        if let Some(at) = self.clock_at {
            let dt = now_ms.saturating_sub(at) as f64;
            self.clock += 0.5 * f64::from(self.clock_factor + factor) * dt;
        }
        self.clock_at = Some(now_ms);
        self.clock_factor = factor;
        let pos = m.rows[3];
        let restart = |t: &mut SpeedTrack| {
            let dropped = if t.veh == veh { t.dropped } else { 0 };
            let (clock, clock_at, clock_factor) = (t.clock, t.clock_at, t.clock_factor);
            *t = SpeedTrack { veh, dropped, clock, clock_at, clock_factor, ..SpeedTrack::default() };
            t.pos.push((pos, t.clock), now_ms);
            None
        };
        let ((last_pos, _), last) = match self.pos.last() {
            Some(l) if self.veh == veh => l,
            _ => return restart(self),
        };
        let dt_last = now_ms.saturating_sub(last);
        if dt_last > SPEED_GAP_MS {
            return restart(self);
        }
        // No new physics frame yet (or one too close): nothing new to say.
        // A frame held back, polled again (not a still frame, which is timed): nothing new either.
        let held_again = self.held.is_some_and(|h| same_place(&h, &pos)) && !same_place(&pos, &last_pos);
        if (same_place(&pos, &last_pos) && dt_last < STILL_MS) || dt_last < SPEED_MIN_DT_MS || held_again {
            return self.smoothed;
        }
        let Some(((old, g_old), at)) = self.pos.at_least(now_ms, SPEED_WINDOW_MS) else {
            self.pos.push((pos, self.clock), now_ms);
            return self.smoothed;
        };
        let dt = now_ms.saturating_sub(at).max(1);
        let d = [pos[0] - old[0], pos[1] - old[1], pos[2] - old[2]];
        let per_s = 1000.0 / dt as f32;
        // Over the game time between the frames (equal to `dt` in normal play).
        let per_game_s = (1000.0 / (self.clock - g_old).max(0.01)) as f32;
        let kmh = |r: usize| dot(&d, &m.rows[r]) * per_game_s * 3.6;
        let raw = [kmh(0), kmh(1), kmh(2)];
        // The jump check stays on the matrix's own speed (a teleport, whatever the clock).
        if norm(&d) * per_s * 3.6 > SPEED_JUMP_KMH || raw.iter().any(|v| !v.is_finite()) {
            return restart(self);
        }
        if crate::slowmo::past_clamp(&raw, factor) {
            // Past 400 km/h in slow motion: the scale was misread for this window (never a fresh speed).
            self.rejects += 1;
            self.held = Some(pos);
            self.dropped = self.dropped.saturating_add(1);
            if self.rejects >= OUTLIER_MAX {
                return restart(self);
            }
            return self.smoothed;
        }
        let s = match (self.smoothed, self.first) {
            (Some(o), _) => {
                // Carried on at the present acceleration since it was computed.
                let ahead = now_ms.saturating_sub(self.smoothed_at) as f32 / 1000.0;
                let expect = [o[0], o[1] + self.accel * ahead, o[2]];
                if far(&raw, &expect, speed_change_limit(dt_last + dt, norm(&expect))) {
                    // Not physical: dropped, its position not kept (it would spoil the next readings too).
                    self.rejects += 1;
                    self.held = Some(pos);
                    self.dropped = self.dropped.saturating_add(1);
                    if self.rejects >= OUTLIER_MAX {
                        // That many in a row: the car really changed speed (a crash). Start over from here.
                        return restart(self);
                    }
                    return self.smoothed;
                }
                let turned = o[1].abs() > STOPPED_KMH && raw[1].abs() > STOPPED_KMH && (o[1] > 0.0) != (raw[1] > 0.0);
                if turned && !self.flip_pending {
                    // One reading never turns the car around (R11 would put the brake on RT): wait for the next.
                    self.flip_pending = true;
                    self.held = Some(pos);
                    return self.smoothed;
                }
                let mix = |i: usize| (1.0 - SPEED_NEW) * o[i] + SPEED_NEW * raw[i];
                [mix(0), mix(1), mix(2)]
            }
            (None, None) => {
                self.first = Some(raw);
                self.pos.push((pos, self.clock), now_ms);
                return None;
            }
            (None, Some(f)) => {
                if far(&raw, &f, speed_change_limit(dt_last + dt, norm(&f))) {
                    // The two first readings disagree: one is wrong; start over.
                    self.dropped = self.dropped.saturating_add(1);
                    return restart(self);
                }
                raw
            }
        };
        self.rejects = 0;
        self.flip_pending = false;
        self.held = None;
        self.fresh = true;
        self.pos.push((pos, self.clock), now_ms);
        if let Some((v0, t0)) = self.fwd.at_least(now_ms, ACCEL_WINDOW_MS) {
            let a = (s[1] - v0) * 1000.0 / now_ms.saturating_sub(t0).max(1) as f32;
            if a.is_finite() {
                self.accel = 0.5 * self.accel + 0.5 * a;
            }
        }
        self.fwd.push(s[1], now_ms);
        self.smoothed = Some(s);
        self.smoothed_at = now_ms;
        self.smoothed
    }
}

/// The player's vehicle's forward speed (km/h, f32 bits), the vehicle it is for, and when (ms since start).
static SPEED_KMH: AtomicU64 = AtomicU64::new(0);
static SPEED_VEH: AtomicU64 = AtomicU64::new(0);
static SPEED_AT: AtomicU64 = AtomicU64::new(0);
/// Its forward acceleration (km/h per s, f32 bits).
static SPEED_ACCEL: AtomicU64 = AtomicU64::new(0);
/// Older than this (ms), the published speed is not used.
const SPEED_STALE_MS: u64 = 250;

static START: std::sync::LazyLock<std::time::Instant> = std::sync::LazyLock::new(std::time::Instant::now);

pub(crate) fn ms() -> u64 {
    START.elapsed().as_millis() as u64
}

/// The longitudinal speed (km/h, + forward, - backward) and acceleration (km/h per real second) of the vehicle the
/// wheel drives, from its entity matrix (sampled every 16 ms while driving, lightly smoothed). In the game's slow
/// motion the speed is measured over game time (the game's speed, a reading past ±400 km/h dropped) and the
/// acceleration is that speed's rate of change per real second. `None` when not driving, the matrix is not
/// plausible, or the sample is stale. Cheap: from any thread.
pub fn vehicle_motion() -> Option<(f32, f32)> {
    let veh = helm_vehicle();
    if veh == 0 || SPEED_VEH.load(Acquire) != veh || ms().saturating_sub(SPEED_AT.load(Acquire)) > SPEED_STALE_MS {
        return None;
    }
    let v = f32::from_bits(SPEED_KMH.load(Acquire) as u32);
    let a = f32::from_bits(SPEED_ACCEL.load(Acquire) as u32);
    (v.is_finite() && a.is_finite()).then_some((v, a))
}

/// What the poller says about the matrix speed, each at most once per vehicle (the diagnostic every 5 s).
#[cfg(windows)]
#[derive(Default)]
struct SpeedNews {
    veh: u64,
    told_ok: bool,
    told_bad: bool,
    bad_samples: u32,
    /// Samples skipped because the game kept writing the matrix.
    torn: u32,
    next_diag: u64,
}

/// From the poller: samples the wheel vehicle's matrix, publishes its forward speed, logs what it finds.
#[cfg(windows)]
fn sample_speed(track: &mut SpeedTrack, news: &mut SpeedNews, factor: f32) {
    let veh = helm_vehicle();
    let m = if veh == 0 {
        None
    } else {
        match read_matrix_stable(&read_guarded, veh) {
            Stable::Read(m) => m,
            // The game kept writing it: skip this sample (the last speed stays published).
            Stable::Torn => {
                news.torn = news.torn.saturating_add(1);
                return;
            }
        }
    };
    let now = ms();
    if veh != news.veh {
        *news = SpeedNews { veh, ..SpeedNews::default() };
    }
    let speeds = track.sample_scaled(veh, m, now, factor);
    // Published only from a new frame: held or waiting readings do not keep it fresh.
    if let (Some(v), true) = (speeds, track.fresh) {
        SPEED_KMH.store(u64::from(v[1].to_bits()), Release);
        SPEED_ACCEL.store(u64::from(track.accel_kmh_s().to_bits()), Release);
        SPEED_AT.store(now, Release);
        SPEED_VEH.store(veh, Release);
    }
    if veh == 0 {
        return;
    }
    match m {
        Some(m) if m.plausible() => {
            news.bad_samples = 0;
            if !news.told_ok {
                news.told_ok = true;
                let [r, f, u, p] = m.rows;
                wheel_core::log::line(format!(
                    "speed: vehicle matrix at +{ENTITY_MATRIX:#x} plausible (right {r:.2?}, forward {f:.2?}, \
                     up {u:.2?}, position {p:.1?}); the pedals use its forward speed"
                ));
            }
        }
        _ => {
            news.bad_samples += 1;
            // About 1 s of bad samples (16 ms apart) in this vehicle: say so once.
            if news.bad_samples >= 60 && !news.told_bad {
                news.told_bad = true;
                wheel_core::log::line(format!(
                    "speed: vehicle matrix at +{ENTITY_MATRIX:#x} not plausible ({}); the pedals fall back to the \
                     gearbox estimate (no direction: reverse counts as backward)",
                    m.map_or("unreadable".to_owned(), |m| format!("{:.2?}", m.rows))
                ));
            }
        }
    }
    // Every 5 s while moving: the speed along each row (to check row 1 is forward and the sign).
    if let Some([a, b, c]) = speeds {
        if now >= news.next_diag && (a.abs() > 3.0 || b.abs() > 3.0) {
            news.next_diag = now + 5000;
            wheel_core::log::line(format!(
                "speed: {b:+.1} km/h forward (row 1); row 0 {a:+.1}, row 2 {c:+.1} ({} outlier(s) dropped, {} torn \
                 read(s) skipped in this vehicle)",
                track.dropped, news.torn
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    const BASE: u64 = 0x1_4000_0000;
    const PLAYER: u64 = 0x2000_0000;
    const VEH: u64 = 0x4000_0000;
    const MODEL: u64 = 0x5000_0000;
    const PED_HANDLE: u32 = 0x0006_0005;
    const VEH_HANDLE: u32 = 0x0004_0007;
    const PED_COMP: u64 = 0x3200_0000 + 2 * 0x1000;
    const SEAT_COMP: u64 = 0x6200_0000;
    const PLAYER_REF: u32 = 0x0002_0000;

    /// Sparse fake memory: any byte not written is unreadable.
    #[derive(Default)]
    struct World(BTreeMap<u64, u8>);

    impl World {
        fn put(&mut self, at: u64, bytes: &[u8]) {
            for (i, b) in bytes.iter().enumerate() {
                self.0.insert(at + i as u64, *b);
            }
        }
        fn u8(&mut self, at: u64, v: u8) {
            self.put(at, &[v]);
        }
        fn u16(&mut self, at: u64, v: u16) {
            self.put(at, &v.to_le_bytes());
        }
        fn u32(&mut self, at: u64, v: u32) {
            self.put(at, &v.to_le_bytes());
        }
        fn u64(&mut self, at: u64, v: u64) {
            self.put(at, &v.to_le_bytes());
        }
        fn read(&self, at: u64, len: usize) -> Option<Vec<u8>> {
            (0..len as u64).map(|i| self.0.get(&(at + i)).copied()).collect()
        }
        fn walk(&self) -> Sample {
            walk(BASE, &|at, len| self.read(at, len))
        }

        /// The player driving a vehicle of type `vtype`, as the game lays it out.
        fn driving(vtype: u32) -> World {
            let mut w = World::default();
            for g in [UI_FRONTEND_ACTIVE, USER_PAUSE, MENU_PAUSE, SYS_PAUSE] {
                w.u8(BASE + g, 0);
            }
            w.u64(BASE + LOCAL_PLAYER, PLAYER);
            w.u8(PLAYER + 0x30, ENTITY_TYPE_PED);
            w.u32(PLAYER + 0x9c, PED_HANDLE);
            // Ped components: stride 0x50, map entry (ped 5, comp 0x47) = slot 2, pool elements of 0x1000.
            w.u32(BASE + PED_COMP_STRIDE, 0x50);
            w.u64(BASE + PED_COMP_MAP, 0x3000_0000);
            w.u64(BASE + PED_COMP_POOLS, 0x3100_0000);
            w.u16(0x3000_0000 + (5 * 0x50 + PED_COMP_VEHICLE) * 2, 2);
            w.u16(0x3000_0000 + (5 * 0x50 + PED_COMP_VEH_ALT) * 2, 0xffff);
            w.u64(0x3100_0000 + PED_COMP_VEHICLE * 16, 0x3200_0000);
            w.u64(0x3100_0000 + PED_COMP_VEHICLE * 16 + 8, 0x1000);
            w.u32(PED_COMP + 0x10, PED_IN_VEHICLE_BIT);
            w.u64(PED_COMP + 0x898, VEH);
            // The vehicle and its model info.
            w.u8(VEH + 0x30, ENTITY_TYPE_VEHICLE);
            w.u32(VEH + 0x9c, VEH_HANDLE);
            w.u64(VEH + 0x20, MODEL);
            w.u8(MODEL + 0x99, MODEL_TYPE_VEHICLE);
            w.u32(MODEL + VEH_MODEL_TYPE_OFF, vtype);
            // Seat component: registry entry 2 (vehicle handles), vehicle 7, comp slot 3, driver seat 0.
            let reg = BASE + GLOBAL_COMP_REGISTRY + 2 * GLOBAL_COMP_REG_STRIDE;
            w.u32(reg + 0x14, 0x10);
            w.u8(reg + VEH_SEAT_COMP_SLOT_OFF, 3);
            w.u64(reg + 0x20, 0x6000_0000);
            w.u64(reg + 0x30, 0x6100_0000);
            w.u16(0x6000_0000 + (7 * 0x10 + 3) * 2, 0);
            w.u64(0x6100_0000 + 3 * 16, SEAT_COMP);
            w.u64(0x6100_0000 + 3 * 16 + 8, 0x200);
            w.u8(SEAT_COMP + 0x40, 0);
            w.u32(SEAT_COMP + 0x40 + 0x44, PLAYER_REF);
            // Ped pool: the player is element 0, its flag occupied with the ref's generation bits.
            w.u64(BASE + PED_POOL, 0x7000_0000);
            w.u64(0x7000_0000, PLAYER);
            w.u32(0x7000_0000 + 0x08, 0x1000);
            w.u64(0x7000_0000 + 0x28, 0x7100_0000);
            w.u32(0x7000_0000 + 0x30, 0x8000_0000);
            w.u32(0x7100_0000, 0x8000_0000 | PLAYER_REF);
            w
        }
    }

    fn car(driver: bool, kind: VehicleKind) -> Sample {
        Sample::Seen(Some(PlayerVehicle { ptr: VEH as usize, handle: VEH_HANDLE, driver, kind }))
    }

    #[test]
    fn driver_of_a_car() {
        assert_eq!(World::driving(0).walk(), car(true, VehicleKind::Car));
    }

    #[test]
    fn passenger_when_the_driver_seat_holds_another_ped() {
        let mut w = World::driving(0);
        // Another ped's ref (index 1, its pool flag not occupied).
        w.u32(SEAT_COMP + 0x40 + 0x44, 0x0002_0001);
        w.u32(0x7100_0000 + 4, 0);
        assert_eq!(w.walk(), car(false, VehicleKind::Car));
    }

    #[test]
    fn a_wheelchair_counts_as_a_passenger() {
        let mut w = World::driving(0);
        // Vehicle component 0x0d of vehicle 7 (slot 0), the tag manager with three hashes, the wheelchair third.
        w.u32(BASE + VEH_COMP_STRIDE, 0x20);
        w.u64(BASE + VEH_COMP_MAP, 0x8000_0000);
        w.u64(BASE + VEH_COMP_POOLS, 0x8100_0000);
        w.u16(0x8000_0000 + (7 * 0x20 + VEH_COMP_TAGS) * 2, 0);
        w.u64(0x8100_0000 + VEH_COMP_TAGS * 16, 0x8200_0000);
        w.u64(0x8100_0000 + VEH_COMP_TAGS * 16 + 8, 0x1000);
        w.u64(BASE + VEH_TAG_MGR, 0x8300_0000);
        w.u64(0x8300_0000 + 0x10, 0x8400_0000);
        w.u32(0x8300_0000 + 0x3c, 64);
        w.u32(0x8400_0000 + 0x14, 3);
        w.u64(0x8400_0000 + 0x18, 0x8500_0000);
        for (i, h) in [0x111, 0x222, VEH_TAG_WHEELCHAIR].into_iter().enumerate() {
            w.u32(0x8500_0000 + i as u64 * 4, h);
        }
        w.u32(0x8200_0000 + VEH_TAGS_BITSET_OFF, 0);
        assert_eq!(w.walk(), car(true, VehicleKind::Car), "tag bit clear: the driver");
        w.u32(0x8200_0000 + VEH_TAGS_BITSET_OFF, 1 << 2);
        assert_eq!(w.walk(), car(false, VehicleKind::Car), "wheelchair tag set");
    }

    #[test]
    fn on_foot_when_the_in_vehicle_bit_is_clear() {
        let mut w = World::driving(0);
        w.u32(PED_COMP + 0x10, 0);
        assert_eq!(w.walk(), Sample::Seen(None));
    }

    #[test]
    fn the_fallback_component_finds_the_vehicle() {
        let mut w = World::driving(7);
        w.u32(PED_COMP + 0x10, 0);
        // Comp 0x46 in slot 0 of its own pool, its in-vehicle bit set.
        w.u16(0x3000_0000 + (5 * 0x50 + PED_COMP_VEH_ALT) * 2, 0);
        w.u64(0x3100_0000 + PED_COMP_VEH_ALT * 16, 0x3800_0000);
        w.u64(0x3100_0000 + PED_COMP_VEH_ALT * 16 + 8, 0x1000);
        w.u8(0x3800_0000 + 0xdb2, 1);
        w.u64(0x3800_0000 + 0xda0, VEH);
        assert_eq!(w.walk(), car(true, VehicleKind::Bike));
    }

    #[test]
    fn bad_pointers_and_unreadable_memory_give_none() {
        let mut w = World::driving(0);
        w.u64(PED_COMP + 0x898, 0x10);
        assert_eq!(w.walk(), Sample::Seen(None), "vehicle pointer below 0x10000");
        let mut w = World::driving(0);
        w.u64(BASE + LOCAL_PLAYER, 0x2000_0002);
        assert_eq!(w.walk(), Sample::Seen(None), "misaligned player");
        let mut w = World::driving(0);
        w.u64(BASE + LOCAL_PLAYER, 0);
        assert_eq!(w.walk(), Sample::Seen(None), "no player");
        let mut w = World::driving(0);
        w.u8(VEH + 0x30, ENTITY_TYPE_PED);
        assert_eq!(w.walk(), Sample::Seen(None), "not a vehicle");
        let mut w = World::driving(0);
        w.0.remove(&(PLAYER + 0x9c));
        assert_eq!(w.walk(), Sample::Seen(None), "unreadable handle");
        assert_eq!(World::default().walk(), Sample::Seen(None), "nothing readable");
        // Unreadable model info: still in the vehicle, of an unknown kind (not driven by the wheel).
        let mut w = World::driving(0);
        w.0.remove(&(MODEL + 0x99));
        assert_eq!(w.walk(), car(true, VehicleKind::Other(u32::MAX)));
    }

    #[test]
    fn paused_is_not_in_play() {
        let mut w = World::driving(0);
        w.u8(BASE + USER_PAUSE, 1);
        assert_eq!(w.walk(), Sample::NotInPlay);
    }

    #[test]
    fn each_vehicle_type_maps_to_its_kind() {
        use VehicleKind::*;
        let table = [
            (0, Car),
            (1, Plane),
            (2, Quad),
            (3, Other(3)),
            (5, Heli),
            (6, Blimp),
            (7, Bike),
            (8, Bicycle),
            (9, Boat),
            (11, Boat),
            (12, Train),
            (13, Train),
            (14, Other(14)),
        ];
        for (t, kind) in table {
            assert_eq!(VehicleKind::from_type(t), kind, "type {t}");
            assert_eq!(World::driving(t).walk(), car(true, kind), "type {t} through the walk");
        }
        assert!(Car.drivable() && Quad.drivable());
        assert!(!Bike.drivable() && !Boat.drivable() && !Other(0).drivable());
        let word = |kind, driver| pack(Some(PlayerVehicle { ptr: 0x1234_5670, handle: 7, driver, kind })).0;
        assert_eq!(helm_ptr(word(Boat, true)), 0x1234_5670);
        assert_eq!(wheel_ptr(word(Boat, true)), 0, "no car path in a boat");
        assert_eq!(helm_ptr(word(Boat, false)), 0, "a boat passenger");
        assert_eq!(helm_ptr(word(Bike, true)), 0);
    }

    #[test]
    fn a_one_sample_flicker_is_not_published() {
        let mut d = Debounce::new(None);
        let v = Some(1);
        assert_eq!(d.feed(v), None, "first sample");
        assert_eq!(d.feed(None), None, "flicker back");
        assert_eq!(d.feed(v), None);
        assert_eq!(d.feed(v), Some(v), "two in a row");
        assert_eq!(d.feed(v), None, "published once");
        assert_eq!(d.feed(None), None);
        assert_eq!(d.feed(v), None, "one-sample drop ignored");
        assert_eq!(d.feed(None), None);
        assert_eq!(d.feed(None), Some(None));
    }

    #[test]
    fn the_published_vehicle_round_trips() {
        for kind in [VehicleKind::Car, VehicleKind::Quad, VehicleKind::Train, VehicleKind::Other(42)] {
            for driver in [true, false] {
                let v = Some(PlayerVehicle { ptr: 0x7ff6_1234_5670, handle: 0x0004_1234, driver, kind });
                let (a, b) = pack(v);
                assert_eq!(unpack(a, b), v);
                let wheel = if driver && kind.drivable() { 0x7ff6_1234_5670 } else { 0 };
                assert_eq!(wheel_ptr(a), wheel, "{kind:?} driver {driver}");
            }
        }
        assert_eq!(unpack(0, 0), None);
        assert_eq!(wheel_ptr(0), 0);
    }

    #[test]
    fn a_passenger_rides_a_car_or_a_quad_and_nothing_else() {
        let v = |kind, driver| PlayerVehicle { ptr: 0x7ff6_1234_5670, handle: 7, driver, kind };
        assert!(v(VehicleKind::Car, false).riding());
        assert!(v(VehicleKind::Quad, false).riding(), "a quad: the impact path follows it for the driver too");
        for kind in [VehicleKind::Bike, VehicleKind::Bicycle, VehicleKind::Boat, VehicleKind::Heli, VehicleKind::Train, VehicleKind::Other(42)] {
            assert!(!v(kind, false).riding(), "{kind:?}");
        }
        assert!(!v(VehicleKind::Car, true).riding(), "the driver drives, never rides");
        assert!(v(VehicleKind::Car, true).wheel() && !v(VehicleKind::Car, false).wheel());
    }

    #[test]
    fn the_impact_poll_follows_the_driven_car_or_the_ridden_one() {
        const P: u64 = 0x7ff6_1234_5670;
        let word = |kind, driver| pack(Some(PlayerVehicle { ptr: P as usize, handle: 7, driver, kind })).0;
        // The driver: the wheel vehicle, whatever the riding flag (exactly as before).
        for riding in [false, true] {
            assert_eq!(impact_ptr(word(VehicleKind::Car, true), riding), P);
            assert_eq!(impact_ptr(word(VehicleKind::Quad, true), riding), P);
            assert_eq!(impact_ptr(word(VehicleKind::Bike, true), riding), 0);
            assert_eq!(impact_ptr(0, riding), 0, "on foot");
        }
        // A passenger: only while the runtime says it rides (passenger_impacts = 1, impacts wanted).
        assert_eq!(impact_ptr(word(VehicleKind::Car, false), true), P);
        assert_eq!(impact_ptr(word(VehicleKind::Quad, false), true), P);
        assert_eq!(impact_ptr(word(VehicleKind::Car, false), false), 0, "passenger_impacts = 0: as before");
        for kind in [VehicleKind::Bike, VehicleKind::Boat, VehicleKind::Heli, VehicleKind::Other(42)] {
            assert_eq!(impact_ptr(word(kind, false), true), 0, "{kind:?}");
        }
    }

    #[test]
    fn the_speed_thread_tracks_the_speed_only_for_the_driver_and_polls_impacts_for_both() {
        let word = |driver| pack(Some(PlayerVehicle { ptr: 0x7ff6_1234_5670, handle: 7, driver, kind: VehicleKind::Car })).0;
        let plan = |driving, impacts| SpeedPlan { driving, impacts };
        // The driver: as before (the riding flag changes nothing).
        for riding in [false, true] {
            assert_eq!(speed_plan(word(true), true, riding, true), plan(true, true));
            assert_eq!(speed_plan(word(true), true, riding, false), plan(true, false));
            assert_eq!(speed_plan(word(true), false, riding, true), plan(false, false), "paused");
        }
        // Riding: the impact poll only; the speed track never runs for it (no speed for the pedals).
        assert_eq!(speed_plan(word(false), true, true, true), plan(false, true));
        assert_eq!(speed_plan(word(false), true, true, false), plan(false, false), "impacts not wanted");
        assert_eq!(speed_plan(word(false), false, true, true), plan(false, false), "paused");
        assert_eq!(speed_plan(word(false), true, false, true), plan(false, false), "passenger_impacts = 0");
        // On foot: nothing.
        assert_eq!(speed_plan(0, true, true, true), plan(false, false));
    }

    /// A matrix heading along `fwd` (unit, in the ground plane), up +z, at `pos`.
    fn heading(fwd: [f32; 2], pos: [f32; 3]) -> Matrix {
        Matrix { rows: [[fwd[1], -fwd[0], 0.0], [fwd[0], fwd[1], 0.0], [0.0, 0.0, 1.0], pos] }
    }

    fn put_matrix(w: &mut World, veh: u64, m: &Matrix) {
        for (r, row) in m.rows.iter().enumerate() {
            for (c, v) in row.iter().chain([&0.0f32]).enumerate() {
                w.put(veh + ENTITY_MATRIX + r as u64 * 16 + c as u64 * 4, &v.to_le_bytes());
            }
        }
    }

    #[test]
    fn the_matrix_is_read_at_0x40_and_checked() {
        let mut w = World::default();
        let m = heading([0.6, 0.8], [1200.5, -3400.25, 31.0]);
        put_matrix(&mut w, VEH, &m);
        let got = read_matrix(&|at, len| w.read(at, len), VEH).expect("readable");
        assert_eq!(got, m);
        assert!(got.plausible());
        assert_eq!(read_matrix(&|at, len| w.read(at, len), VEH + 0x1000), None, "unreadable");
        // Not a rotation: zeros, a stretched row, two rows alike, NaN; a position out of the world.
        let zero = Matrix { rows: [[0.0; 3]; 4] };
        assert!(!zero.plausible());
        let mut bad = m;
        bad.rows[1] = [1.3, 0.0, 0.0];
        assert!(!bad.plausible());
        let mut bad = m;
        bad.rows[0] = bad.rows[1];
        assert!(!bad.plausible());
        let mut bad = m;
        bad.rows[2][2] = f32::NAN;
        assert!(!bad.plausible());
        let mut bad = m;
        bad.rows[3][0] = 3.0e6;
        assert!(!bad.plausible());
        let mut bad = m;
        bad.rows[3][1] = f32::INFINITY;
        assert!(!bad.plausible());
    }

    /// Samples a matrix heading `fwd` moving by `step` (m) every 100 ms from `start`: the first two give nothing (a
    /// start, then a first reading waiting for the next to agree), the third the speed.
    fn steady(fwd: [f32; 2], start: [f32; 3], step: [f32; 3]) -> [Option<[f32; 3]>; 3] {
        let mut t = SpeedTrack::default();
        let mut out = [None; 3];
        for (k, o) in out.iter_mut().enumerate() {
            let p = [start[0] + step[0] * k as f32, start[1] + step[1] * k as f32, start[2] + step[2] * k as f32];
            *o = t.sample(VEH, Some(heading(fwd, p)), k as u64 * 100);
        }
        out
    }

    #[test]
    fn speed_along_the_vehicles_own_axes() {
        // Heading north (+y): 1 m every 100 ms along +y is 36 km/h forward.
        let [a, b, v] = steady([0.0, 1.0], [10.0, 20.0, 5.0], [0.0, 1.0, 0.0]);
        assert_eq!((a, b), (None, None), "a start, then a first reading waiting for the next");
        let v = v.expect("speed");
        assert!((v[1] - 36.0).abs() < 0.01 && v[0].abs() < 0.01 && v[2].abs() < 0.01, "{v:?}");
        // Heading east (+x), rolling back west: negative.
        let v = steady([1.0, 0.0], [10.0, 20.0, 5.0], [-0.5, 0.0, 0.0])[2].expect("speed");
        assert!((v[1] + 18.0).abs() < 0.01, "{v:?}");
        // Sliding sideways: nothing forward.
        let v = steady([1.0, 0.0], [0.0; 3], [0.0, 1.0, 0.0])[2].expect("speed");
        assert!(v[1].abs() < 0.01 && (v[0].abs() - 36.0).abs() < 0.01, "{v:?}");
        // Standing still: zero.
        let v = steady([0.0, 1.0], [5.0; 3], [0.0; 3])[2].expect("speed");
        assert_eq!(v, [0.0, 0.0, 0.0]);
    }

    #[test]
    fn slow_motion_speed_is_divided_by_the_scale() {
        // 0.1 m every 100 ms is 3.6 km/h on the matrix; at a time scale of 0.1 that is 36 km/h of game speed.
        let mut t = SpeedTrack::default();
        let mut out = None;
        for k in 0..4u64 {
            out = t.sample_scaled(VEH, Some(heading([0.0, 1.0], [0.0, 0.1 * k as f32, 0.0])), k * 100, 0.1);
        }
        let v = out.expect("speed");
        assert!((v[1] - 36.0).abs() < 0.05, "{v:?}");
        // Past 400 km/h in slow motion (540 here): an outlier, never fresh.
        let mut t = SpeedTrack::default();
        for k in 0..10u64 {
            out = t.sample_scaled(VEH, Some(heading([0.0, 1.0], [0.0, 1.5 * k as f32, 0.0])), k * 100, 0.1);
            assert!(!t.fresh && out.is_none(), "{k}: {out:?}");
        }
        assert!(t.dropped > 0);
        // Once a speed is known, such a reading keeps the previous speed (not fresh).
        let mut t = SpeedTrack::default();
        for k in 0..4u64 {
            out = t.sample_scaled(VEH, Some(heading([0.0, 1.0], [0.0, 0.1 * k as f32, 0.0])), k * 100, 0.1);
        }
        let before = out.expect("speed");
        // 0.3 + 1.2 m in 100 ms at 0.1: 432 km/h.
        out = t.sample_scaled(VEH, Some(heading([0.0, 1.0], [0.0, 1.5, 0.0])), 400, 0.1);
        assert_eq!(out, Some(before));
        assert!(!t.fresh);
        // Factor 1: as before.
        let mut t = SpeedTrack::default();
        for k in 0..4u64 {
            out = t.sample_scaled(VEH, Some(heading([0.0, 1.0], [0.0, 0.1 * k as f32, 0.0])), k * 100, 1.0);
        }
        assert!((out.expect("speed")[1] - 3.6).abs() < 0.01);
    }

    #[test]
    fn a_time_scale_ramp_reads_the_true_speed() {
        use crate::slowmo::SlowGate;
        // 100 km/h of game speed throughout; the scale 0.17 until 2000 ms, then a ramp to 1.0 over 600 ms (an aim
        // ending). The matrix moves by the game clock; a frame every 16 ms, sampled as it comes.
        let scale = |t: u64| {
            if t < 2000 {
                0.17
            } else if t < 2600 {
                0.17 + 0.83 * (t - 2000) as f64 / 600.0
            } else {
                1.0
            }
        };
        // The game clock (ms), integrated exactly.
        let game = |t: u64| {
            let t = t as f64;
            let a = t.min(2000.0);
            let r = (t - 2000.0).clamp(0.0, 600.0);
            let after = (t - 2600.0).max(0.0);
            0.17 * a + 0.17 * r + 0.83 * r * r / 1200.0 + after
        };
        let v = 100.0 / 3.6;
        let mut t = SpeedTrack::default();
        let mut gate = SlowGate::default();
        let mut seen = Vec::new();
        for now in (0..4000u64).step_by(4) {
            let s = scale(now) as f32;
            if let Some(e) = gate.update(Some(s), s < 0.98, now) {
                // As in production: only a step edge resets the speed track (this aim is one).
                if e.step() {
                    t.edge_reset();
                }
            }
            if now % 16 == 0 {
                let y = (v * game(now) / 1000.0) as f32;
                let out = t.sample_scaled(VEH, Some(heading([0.0, 1.0], [0.0, y, 0.0])), now, gate.factor());
                if let (Some(s), true) = (out, t.fresh) {
                    seen.push((now, s[1]));
                }
            }
        }
        assert!(seen.iter().all(|&(_, s)| (95.0..105.0).contains(&s)), "within 5%: {seen:?}");
        assert!(seen.iter().filter(|&&(at, _)| (2000..2600).contains(&at)).count() > 20, "fresh during the ramp");
    }

    #[test]
    fn an_edge_reset_starts_the_history_over_for_the_same_vehicle() {
        let mut t = SpeedTrack::default();
        for k in 0..6u64 {
            t.sample(VEH, Some(heading([0.0, 1.0], [0.0, k as f32, 0.0])), k * 100);
        }
        t.dropped = 2;
        assert!(t.smoothed.is_some());
        t.edge_reset();
        assert!(t.smoothed.is_none() && t.pos.len == 0 && t.accel_kmh_s() == 0.0);
        assert_eq!((t.veh, t.dropped), (VEH, 2), "the vehicle and its outlier count kept");
    }

    #[test]
    fn a_slow_motion_makes_no_speed_spike_at_either_edge() {
        use crate::slowmo::SlowGate;
        // 130 km/h; the game slows 10x from 2000 to 6000 ms (matrix time); frames every 17 ms, the loop every 4 ms,
        // the speed every 16 ms; the scale seen `lag` ms late.
        let pos = |t: u64| {
            let s = t as f32 / 1000.0;
            let game = if s < 2.0 {
                s
            } else if s < 6.0 {
                2.0 + (s - 2.0) * 0.1
            } else {
                2.4 + (s - 6.0)
            };
            [0.0, 36.1 * game, 5.0]
        };
        for lag in [0u64, 4, 20, 40] {
            let mut t = SpeedTrack::default();
            let mut gate = SlowGate::default();
            let mut seen = Vec::new();
            for now in (0..8000u64).step_by(4) {
                let scale = if (2000 + lag..6000 + lag).contains(&now) { 0.1 } else { 1.0 };
                // A weapon wheel (a step): as in production, its edges reset the speed track.
                if let Some(e) = gate.update(Some(scale), scale < 1.0, now) {
                    if e.step() {
                        t.edge_reset();
                    }
                }
                if now % 16 == 0 {
                    let m = heading([0.0, 1.0], pos(now / 17 * 17));
                    if let (Some(v), true) = (t.sample_scaled(VEH, Some(m), now, gate.factor()), t.fresh) {
                        seen.push((now, v[1]));
                    }
                }
            }
            assert!(seen.iter().all(|&(_, v)| (100.0..160.0).contains(&v)), "lag {lag}: {seen:?}");
            // Fresh speeds in the slow motion, and after it.
            assert!(seen.iter().any(|&(at, _)| (2400..6000).contains(&at)), "lag {lag}");
            assert!(seen.iter().any(|&(at, _)| (6400..8000).contains(&at)), "lag {lag}");
        }
    }

    /// The fresh forward speeds of a car at `kmh` (game speed) for `total` ms: the true scale `scale(t)` and the
    /// step slots `request(t)` read `lag` ms late; frames every 17 ms at the exact game clock; the loop every 4 ms,
    /// the speed every 16 ms, the speed track reset at step edges only (as in production).
    fn fresh_speeds(
        kmh: f32,
        total: u64,
        scale: impl Fn(u64) -> f32,
        request: impl Fn(u64) -> bool,
        lag: u64,
    ) -> Vec<(u64, f32)> {
        use crate::slowmo::SlowGate;
        let mut game = vec![0.0f64; total as usize + 1];
        for t in 1..=total as usize {
            game[t] = game[t - 1] + f64::from(scale(t as u64 - 1));
        }
        let mut t = SpeedTrack::default();
        let mut gate = SlowGate::default();
        let mut seen = Vec::new();
        for now in (0..total).step_by(4) {
            let read = now.saturating_sub(lag);
            if let Some(e) = gate.update(Some(scale(read)), request(read), now) {
                if e.step() {
                    t.edge_reset();
                }
            }
            if now % 16 == 0 {
                let y = (f64::from(kmh) / 3.6 * game[(now / 17 * 17) as usize] / 1000.0) as f32;
                let out = t.sample_scaled(VEH, Some(heading([0.0, 1.0], [0.0, y, 0.0])), now, gate.factor());
                if let (Some(v), true) = (out, t.fresh) {
                    seen.push((now, v[1]));
                }
            }
        }
        seen
    }

    #[test]
    fn a_ramp_path_edge_read_late_never_reads_a_moving_car_as_stopped() {
        // 15 km/h. The main scale steps 1.0 → 0.1 at 2000 ms with no step slot low (the ramp path: no reset), and a
        // crash camera's exit ramps 0.1 → 1.0 over 300 ms from 2000 ms; both read 40 ms late.
        let step = |t: u64| if t >= 2000 { 0.1 } else { 1.0 };
        let exit = |t: u64| if t < 2000 { 0.1 } else { (0.1 + 0.003 * (t - 2000) as f32).min(1.0) };
        for (what, seen) in [
            ("step", fresh_speeds(15.0, 5000, step, |_| false, 40)),
            ("exit", fresh_speeds(15.0, 5000, exit, |_| false, 40)),
        ] {
            assert!(seen.iter().all(|&(_, v)| v > STOPPED_KMH), "{what}: {seen:?}");
            assert!(seen.iter().any(|&(at, _)| at > 2500), "{what}: fresh again");
        }
    }

    #[test]
    fn speed_is_smoothed_and_starts_over_on_change() {
        let mut t = SpeedTrack::default();
        let at = |y: f32| Some(heading([0.0, 1.0], [0.0, y, 0.0]));
        // 36 km/h (1 m per 100 ms).
        t.sample(VEH, at(0.0), 0);
        t.sample(VEH, at(1.0), 100);
        assert!((t.sample(VEH, at(2.0), 200).expect("speed")[1] - 36.0).abs() < 0.01);
        // Then 18 km/h: 30% of the old speed left (light smoothing).
        let v = t.sample(VEH, at(2.5), 300).expect("speed")[1];
        assert!((v - 23.4).abs() < 0.01, "{v}");
        // Samples closer than 5 ms, or no new frame (the same place) within 100 ms: the last value.
        assert_eq!(t.sample(VEH, at(2.5), 302).map(|v| v[1]), Some(v));
        assert_eq!(t.sample(VEH, at(2.5), 350).map(|v| v[1]), Some(v));
        // Another vehicle: starts over (a start, a first reading, then the speed).
        assert_eq!(t.sample(VEH + 0x100, at(2.0), 400), None);
        assert_eq!(t.sample(VEH + 0x100, at(2.0), 500), None);
        assert!(t.sample(VEH + 0x100, at(2.0), 600).is_some());
        // No vehicle, an unreadable or implausible matrix: None and start over.
        assert_eq!(t.sample(0, at(2.0), 700), None);
        assert_eq!(t.sample(VEH, None, 800), None);
        assert_eq!(t.sample(VEH, at(2.0), 900), None);
        assert_eq!(t.sample(VEH, Some(Matrix { rows: [[0.0; 3]; 4] }), 1000), None);
        assert_eq!(t.sample(VEH, at(2.0), 1100), None);
        assert_eq!(t.sample(VEH, at(2.0), 1200), None);
        assert!(t.sample(VEH, at(2.0), 1300).is_some());
        // A gap (paused, a hitch over 500 ms): starts over.
        assert_eq!(t.sample(VEH, at(2.0), 1900), None);
        assert_eq!(t.sample(VEH, at(2.0), 1950), None);
        assert_eq!(t.sample(VEH, at(2.0), 2000), None);
        assert!(t.sample(VEH, at(2.0), 2100).is_some());
        // A jump (teleport: 100 m in 150 ms): starts over.
        assert_eq!(t.sample(VEH, at(102.0), 2150), None);
        assert_eq!(t.sample(VEH, at(102.0), 2250), None);
        assert!(t.sample(VEH, at(102.0), 2350).is_some());
    }

    /// Positions of a car heading north at 72 km/h (2 m per 100 ms), `dy` / `dx` m off its true place.
    fn north_72(ms: u64, dy: f32, dx: f32) -> Option<Matrix> {
        Some(heading([0.0, 1.0], [dx, ms as f32 * 0.02 + dy, 0.0]))
    }

    #[test]
    fn a_spike_is_dropped_and_the_speed_stays() {
        let mut t = SpeedTrack::default();
        let mut last = None;
        for k in 0..=30u64 {
            last = t.sample(VEH, north_72(k * 16, 0.0, 0.0), k * 16);
        }
        let before = last.expect("speed");
        assert!((before[1] - 72.0).abs() < 1.0, "{before:?}");
        // Run 4: one reading 4 m behind and 3 m to the side (about -78 km/h forward, -113 sideways): dropped, the
        // speed stays.
        assert_eq!(t.sample(VEH, north_72(31 * 16, -4.0, -3.0), 31 * 16), Some(before));
        assert_eq!(t.dropped, 1);
        // The next honest readings carry on (the spike's position was not kept).
        for k in 32..=40u64 {
            let v = t.sample(VEH, north_72(k * 16, 0.0, 0.0), k * 16).expect("speed");
            assert!((v[1] - 72.0).abs() < 1.0 && v[0].abs() < 1.0, "{k}: {v:?}");
        }
        assert_eq!(t.dropped, 1);
    }

    #[test]
    fn three_outliers_in_a_row_are_believed() {
        // The car really is elsewhere now (a crash, the game moving it): after 3 readings, it starts over and
        // reads the speed again from there.
        let mut t = SpeedTrack::default();
        for k in 0..=30u64 {
            t.sample(VEH, north_72(k * 16, 0.0, 0.0), k * 16);
        }
        let before = t.sample(VEH, north_72(31 * 16, 0.0, 0.0), 31 * 16).expect("speed");
        assert_eq!(t.sample(VEH, north_72(32 * 16, -6.0, 0.0), 32 * 16), Some(before));
        assert_eq!(t.sample(VEH, north_72(33 * 16, -6.0, 0.0), 33 * 16), Some(before));
        assert_eq!(t.sample(VEH, north_72(34 * 16, -6.0, 0.0), 34 * 16), None, "started over");
        let mut v = None;
        for k in 35..=45u64 {
            v = t.sample(VEH, north_72(k * 16, -6.0, 0.0), k * 16);
        }
        let v = v.expect("speed again");
        assert!((v[1] - 72.0).abs() < 1.0, "{v:?}");
        assert_eq!(t.dropped, 3);
    }

    #[test]
    fn a_first_reading_after_a_start_waits_for_the_next_to_agree() {
        let mut t = SpeedTrack::default();
        for k in 0..=5u64 {
            assert_eq!(t.sample(VEH, north_72(k * 16, 0.0, 0.0), k * 16), None);
        }
        // The first reading (96 ms) is a spike: 5 m ahead.
        assert_eq!(t.sample(VEH, north_72(96, 5.0, 0.0), 96), None);
        // The next disagrees: started over, nothing published from the spike.
        assert_eq!(t.sample(VEH, north_72(112, 0.0, 0.0), 112), None);
        let mut got = Vec::new();
        for k in 8..=20u64 {
            got.push(t.sample(VEH, north_72(k * 16, 0.0, 0.0), k * 16));
        }
        assert!(got.iter().flatten().all(|v| (v[1] - 72.0).abs() < 1.0), "{got:?}");
        assert!(got.last().is_some_and(|v| v.is_some()), "{got:?}");
    }

    /// Frame intervals (ms) like an emulator's: mostly 33, some short, some long (run 5).
    const FRAMES: [u64; 12] = [33, 25, 41, 60, 33, 28, 50, 33, 45, 17, 33, 52];
    /// Poll jitter (ms) around 16.
    const POLLS: [u64; 7] = [16, 19, 14, 16, 17, 13, 18];

    /// The frame shown at `ms`: the newest frame time at or before it, for frames from `FRAMES` from 0.
    fn frame_at(ms: u64) -> u64 {
        let (mut t, mut i) = (0u64, 0usize);
        loop {
            let next = t + FRAMES[i % FRAMES.len()];
            if next > ms {
                return t;
            }
            t = next;
            i += 1;
        }
    }

    #[test]
    fn at_100_kmh_with_irregular_frames_nothing_is_dropped_and_the_speed_never_lapses() {
        // Run 5: 90 readings dropped at speed and the pedal source flapping. 100 km/h (27.78 m/s) with a little
        // speed wobble, frames at irregular intervals, polled about every 16 ms.
        let y = |f: u64| {
            let s = f as f32 / 1000.0;
            27.78 * s + 0.3 * (s * 3.0).sin()
        };
        let mut t = SpeedTrack::default();
        let mut now = 0u64;
        for k in 0..400usize {
            let v = t.sample(VEH, Some(heading([0.0, 1.0], [0.0, y(frame_at(now)), 0.0])), now);
            if now >= 500 {
                let v = v.expect("never lapses (no restart, so no stale speed and no source change)")[1];
                assert!((v - 100.0).abs() < 25.0, "{now} ms: {v}");
            }
            now += POLLS[k % POLLS.len()];
        }
        assert_eq!(t.dropped, 0);
    }

    #[test]
    fn one_reading_never_turns_a_slow_car_around() {
        // Crawling forward at 5..15 km/h, one reading at about -4 km/h (inside the outlier limit at the lower
        // speeds): the forward speed keeps its sign.
        for kmh in [5.0f32, 8.0, 12.0, 15.0] {
            let v = kmh / 3.6 / 1000.0;
            // Off by `back` m so the reading over 96 ms is -4 km/h.
            let back = -(kmh + 4.0) / 3.6 * 0.096;
            let at = |ms: u64, dy: f32| Some(heading([0.0, 1.0], [0.0, ms as f32 * v + dy, 0.0]));
            let mut t = SpeedTrack::default();
            for k in 0..=30u64 {
                t.sample(VEH, at(k * 16, 0.0), k * 16);
            }
            let spiked = t.sample(VEH, at(31 * 16, back), 31 * 16).expect("speed")[1];
            assert!(spiked > STOPPED_KMH, "{kmh} km/h: {spiked}");
            let next = t.sample(VEH, at(32 * 16, 0.0), 32 * 16).expect("speed")[1];
            assert!((next - kmh).abs() < 1.0, "{kmh} km/h: {next}");
        }
        // Two readings in a row agreeing: believed.
        let v = 8.0 / 3.6 / 1000.0;
        let back = -12.0 / 3.6 * 0.096;
        let at = |ms: u64, dy: f32| Some(heading([0.0, 1.0], [0.0, ms as f32 * v + dy, 0.0]));
        let mut t = SpeedTrack::default();
        for k in 0..=30u64 {
            t.sample(VEH, at(k * 16, 0.0), k * 16);
        }
        assert!(t.sample(VEH, at(31 * 16, back), 31 * 16).expect("speed")[1] > STOPPED_KMH);
        assert!(t.sample(VEH, at(32 * 16, back), 32 * 16).expect("speed")[1] < 0.5, "turned by the second");
        assert_eq!(t.dropped, 0);
    }

    #[test]
    fn a_matrix_read_while_the_game_writes_it_is_read_again_or_skipped() {
        use std::cell::{Cell, RefCell};
        let m = heading([0.0, 1.0], [10.0, 20.0, 5.0]);
        let w = RefCell::new(World::default());
        put_matrix(&mut w.borrow_mut(), VEH, &m);
        let plain = |at: u64, len: usize| w.borrow().read(at, len);
        assert_eq!(read_matrix_stable(&plain, VEH), Stable::Read(Some(m)));
        assert_eq!(read_matrix_stable(&plain, VEH + 0x1000), Stable::Read(None), "unreadable both times");
        // The game moves the car between the first two reads: the next pair agrees on the new place.
        let moved = heading([0.0, 1.0], [10.0, 20.5, 5.0]);
        let reads = Cell::new(0);
        let once = |at: u64, len: usize| {
            reads.set(reads.get() + 1);
            if reads.get() == 2 {
                put_matrix(&mut w.borrow_mut(), VEH, &moved);
            }
            w.borrow().read(at, len)
        };
        assert_eq!(read_matrix_stable(&once, VEH), Stable::Read(Some(moved)));
        // Written before every read: skipped.
        let y = Cell::new(20.0f32);
        let always = |at: u64, len: usize| {
            y.set(y.get() + 0.1);
            put_matrix(&mut w.borrow_mut(), VEH, &heading([0.0, 1.0], [10.0, y.get(), 5.0]));
            w.borrow().read(at, len)
        };
        assert_eq!(read_matrix_stable(&always, VEH), Stable::Torn);
    }

    #[test]
    fn timing_tells_its_average_and_max_once() {
        let mut t = Timing::default();
        for _ in 0..50 {
            assert_eq!(t.add(250_000), None);
        }
        // Out of the car before it told: starts over.
        t.restart();
        for _ in 0..119 {
            assert_eq!(t.add(1_000), None);
        }
        assert_eq!(t.add(121_000), Some((2.0, 121.0)));
        assert_eq!(t.add(1_000), None, "told once");
        t.restart();
        assert_eq!(t.add(1_000), None, "not again after a restart");
    }

    #[test]
    fn a_held_frame_polled_again_says_nothing_new() {
        // Crawling at 8 km/h; one spiked frame (a reading of -4 km/h) polled twice before the next frame: no turn
        // (the re-poll is the same frame, not a second agreeing one).
        let v = 8.0 / 3.6 / 1000.0;
        let back = -12.0 / 3.6 * 0.096;
        let at = |ms: u64, dy: f32| Some(heading([0.0, 1.0], [0.0, ms as f32 * v + dy, 0.0]));
        let mut t = SpeedTrack::default();
        for k in 0..=30u64 {
            t.sample(VEH, at(k * 16, 0.0), k * 16);
        }
        let spike = at(31 * 16, back);
        assert!(t.sample(VEH, spike, 31 * 16).expect("speed")[1] > STOPPED_KMH);
        assert!(!t.fresh, "held: the published speed is not refreshed");
        assert!(t.sample(VEH, spike, 31 * 16 + 8).expect("speed")[1] > STOPPED_KMH, "re-polled: still no turn");
        let next = t.sample(VEH, at(32 * 16, 0.0), 32 * 16).expect("speed")[1];
        assert!((next - 8.0).abs() < 1.0 && t.fresh, "{next}");
        assert_eq!(t.dropped, 0);
    }

    #[test]
    fn one_bad_frame_at_20_fps_is_one_outlier() {
        // Frames every 50 ms (20 fps) at 72 km/h, polled every 16 ms: the bad frame (4 m behind) is polled 3 times
        // but counts once, so it never makes 3 in a row (no restart).
        let frame = |ms: u64| ms / 50 * 50;
        let at = |ms: u64| {
            let f = frame(ms);
            Some(heading([0.0, 1.0], [0.0, f as f32 * 0.02 - if f == 1000 { 4.0 } else { 0.0 }, 0.0]))
        };
        let mut t = SpeedTrack::default();
        for k in 0..=120u64 {
            let now = k * 16;
            let v = t.sample(VEH, at(now), now);
            if now >= 400 {
                let v = v.expect("never restarted")[1];
                assert!((v - 72.0).abs() < 20.0, "{now} ms: {v}");
            }
        }
        assert_eq!(t.dropped, 1);
    }

    #[test]
    fn sampled_every_16_ms_the_speed_settles_and_reads_a_stop() {
        // Physics at 30 Hz: the car moves 1/3 m every 33 ms (36 km/h) until 1008 ms, then stops dead (a wall);
        // sampled every 16 ms.
        let stop = 1008u64;
        let y = |ms: u64| (ms.min(stop) / 33) as f32 / 3.0;
        let at = |ms: u64| Some(heading([0.0, 1.0], [0.0, y(ms), 0.0]));
        let mut t = SpeedTrack::default();
        for k in 0..=63u64 {
            let now = k * 16;
            let v = t.sample(VEH, at(now), now);
            if now >= 300 {
                let v = v.expect("speed")[1];
                assert!((28.0..=44.0).contains(&v), "{now} ms: {v}");
            }
        }
        // Stopped dead: never more than before, then nothing (started over: the pedals use the gearbox), then
        // under 2 km/h within 400 ms.
        let mut last = None;
        for k in 1..=25u64 {
            let now = stop + k * 16;
            last = t.sample(VEH, at(now), now);
            assert!(last.map_or(true, |v| v[1] <= 44.0), "{now} ms: {last:?}");
        }
        assert!(last.is_some_and(|v| v[1].abs() < 2.0), "{last:?}");
    }

    #[test]
    fn braking_to_a_stop_reads_under_2_kmh_soon_after() {
        // 36 km/h braking at 8 m/s²: stops at 1250 ms; physics at 30 Hz, sampled every 16 ms.
        let x = |ms: u64| {
            let s = (ms.min(1250) / 33 * 33) as f32 / 1000.0;
            10.0 * s - 4.0 * s * s
        };
        let mut t = SpeedTrack::default();
        let mut under = None;
        for k in 0..=110u64 {
            let now = k * 16;
            let v = t.sample(VEH, Some(heading([0.0, 1.0], [0.0, x(now), 0.0])), now);
            if now > 300 && now < 1250 {
                assert!(v.is_some(), "{now} ms");
            }
            if under.is_none() && v.is_some_and(|v| v[1].abs() < 2.0) {
                under = Some(now);
            }
        }
        assert_eq!(t.dropped, 0);
        assert!(under.is_some_and(|ms| ms <= 1450), "{under:?}");
    }

    #[test]
    fn the_acceleration_follows_the_speed() {
        // 36 km/h braking at 36 km/h per s (10 m/s, -10 m/s^2), smooth positions every 16 ms.
        let at = |ms: u64| {
            let s = ms as f32 / 1000.0;
            Some(heading([0.0, 1.0], [0.0, 10.0 * s - 5.0 * s * s, 0.0]))
        };
        let mut t = SpeedTrack::default();
        for k in 0..=40u64 {
            t.sample(VEH, at(k * 16), k * 16);
        }
        let a = t.accel_kmh_s();
        assert!((a + 36.0).abs() < 8.0, "{a}");
        // Steady: about 0.
        let steady = |ms: u64| Some(heading([0.0, 1.0], [0.0, 10.0 * ms as f32 / 1000.0, 0.0]));
        let mut t = SpeedTrack::default();
        for k in 0..=40u64 {
            t.sample(VEH, steady(k * 16), k * 16);
        }
        assert!(t.accel_kmh_s().abs() < 3.0, "{}", t.accel_kmh_s());
        // Starting over: 0.
        t.sample(0, None, 1000);
        assert_eq!(t.accel_kmh_s(), 0.0);
    }

    // ---- The vehicle → gearbox link ----

    /// Vehicle component tables (stride 0x40), component 0x32's pool (elements of 0x200, vehicle 7 in slot 1).
    const VC_MAP: u64 = 0x8000_0000;
    const VC_POOLS: u64 = 0x8100_0000;
    const DT_POOL: u64 = 0x8600_0000;
    const DT_COMP: u64 = DT_POOL + 0x200;
    const SIM: u64 = 0x8700_0000;
    const GB: u64 = 0x8800_0000;
    const ENGINE: u64 = 0x8900_0000;
    const GB_HANDLING_PTR: u64 = 0x8a00_0000;

    /// The vehicle's drivetrain as the game lays it out: component 0x32 → S → gearbox (7 gear indices, first 1).
    fn linked() -> World {
        let mut w = World::default();
        w.u32(VEH + 0x9c, VEH_HANDLE);
        w.u32(BASE + VEH_COMP_STRIDE, 0x40);
        w.u64(BASE + VEH_COMP_MAP, VC_MAP);
        w.u64(BASE + VEH_COMP_POOLS, VC_POOLS);
        w.u16(VC_MAP + (7 * 0x40 + VEH_COMP_DRIVETRAIN) * 2, 1);
        w.u64(VC_POOLS + VEH_COMP_DRIVETRAIN * 16, DT_POOL);
        w.u64(VC_POOLS + VEH_COMP_DRIVETRAIN * 16 + 8, 0x200);
        // The back-pointer is tagged in its low bits.
        w.u64(DT_COMP + DT_OWNER, VEH | 0x5);
        w.u64(DT_COMP + DT_SIM, SIM);
        w.u64(SIM, BASE + SIM_VTABLE_RVA);
        w.u64(SIM + SIM_ENGINE, ENGINE);
        w.u64(SIM + SIM_GEARBOX, GB);
        w.u64(GB + GB_HANDLING, GB_HANDLING_PTR);
        w.u32(GB + GB_GEARS, 7);
        w.u32(GB + GB_FIRST, 1);
        w.u8(GB + GB_ELECTRIC, 0);
        w
    }

    fn link(w: &World) -> Result<Drivetrain, LinkMiss> {
        drivetrain_of(&Mem(&|at, len| w.read(at, len)), BASE, VEH, VEH_HANDLE)
    }

    fn dt(gearbox: u64, electric: bool) -> Result<Drivetrain, LinkMiss> {
        Ok(Drivetrain { comp: DT_COMP, sim: SIM, engine: ENGINE, gearbox, electric, handling: GB_HANDLING_PTR })
    }

    #[test]
    fn the_link_follows_the_vehicle_to_its_gearbox() {
        assert_eq!(link(&linked()), dt(GB, false));
    }

    #[test]
    fn a_later_vehicle_at_the_same_address_is_no_link() {
        let mut w = linked();
        w.u32(VEH + 0x9c, VEH_HANDLE + 0x80_0000);
        assert_eq!(link(&w), Err(LinkMiss::Stale(VEH_HANDLE + 0x80_0000)));
    }

    #[test]
    fn an_index_in_the_upper_half_of_the_pool_is_linked_as_the_game_does() {
        // Index 0x12345 (above VODKA's 0xffff bound, inside the game's 0x1ffff mask).
        let h = 0x0004_0000 | 0x1_2345;
        let mut w = linked();
        w.u32(VEH + 0x9c, h);
        w.u16(VC_MAP + (0x1_2345 * 0x40 + VEH_COMP_DRIVETRAIN) * 2, 1);
        let got = drivetrain_of(&Mem(&|at, len| w.read(at, len)), BASE, VEH, h);
        assert_eq!(got, dt(GB, false));
    }

    #[test]
    fn a_component_of_another_vehicle_is_no_link() {
        let mut w = linked();
        w.u64(DT_COMP + DT_OWNER, VEH + 0x1000);
        assert_eq!(link(&w), Err(LinkMiss::Owner(VEH + 0x1000)));
    }

    #[test]
    fn a_drivetrain_with_another_vtable_is_no_link() {
        let mut w = linked();
        w.u64(SIM, BASE + 0x1234);
        assert_eq!(link(&w), Err(LinkMiss::Vtable(BASE + 0x1234)));
    }

    #[test]
    fn no_drivetrain_is_no_link() {
        let mut w = linked();
        w.u64(DT_COMP + DT_SIM, 0);
        assert_eq!(link(&w), Err(LinkMiss::Sim(0)));
    }

    #[test]
    fn bad_pointers_and_unreadable_memory_are_no_link() {
        let mut w = linked();
        w.u64(SIM + SIM_GEARBOX, 0);
        assert_eq!(link(&w), Err(LinkMiss::Gearbox(0)), "no gearbox");
        let mut w = linked();
        w.u64(SIM + SIM_GEARBOX, GB + 4);
        assert_eq!(link(&w), Err(LinkMiss::Gearbox(GB + 4)), "misaligned gearbox");
        let mut w = linked();
        w.u64(GB + GB_HANDLING, 0x10);
        assert_eq!(link(&w), Err(LinkMiss::Gearbox(GB)), "bad handling pointer");
        let mut w = linked();
        w.u64(DT_COMP + DT_SIM, 0x7fff_ffff_0000_0000);
        assert_eq!(link(&w), Err(LinkMiss::Sim(0x7fff_ffff_0000_0000)), "not a user-space pointer");
        let mut w = linked();
        w.u16(VC_MAP + (7 * 0x40 + VEH_COMP_DRIVETRAIN) * 2, 0xffff);
        assert_eq!(link(&w), Err(LinkMiss::NoComponent), "no component");
        let mut w = linked();
        w.u64(VC_POOLS + VEH_COMP_DRIVETRAIN * 16 + 8, 0x40);
        assert_eq!(link(&w), Err(LinkMiss::NoComponent), "component too small for +0xc0");
        let mut w = linked();
        w.u32(GB + GB_GEARS, 40);
        assert_eq!(link(&w), Err(LinkMiss::Gears(40, 1)), "40 gears");
        let mut w = linked();
        w.u32(GB + GB_FIRST, 7);
        assert_eq!(link(&w), Err(LinkMiss::Gears(7, 7)), "first gear past the last");
        let mut w = linked();
        w.0.remove(&(SIM + SIM_GEARBOX));
        assert_eq!(link(&w), Err(LinkMiss::Unreadable(SIM + SIM_GEARBOX)), "unreadable");
        assert_eq!(link(&World::default()), Err(LinkMiss::Unreadable(BASE + VEH_COMP_STRIDE)), "nothing readable");
        let w = linked();
        let ped = drivetrain_of(&Mem(&|at, len| w.read(at, len)), BASE, VEH, PED_HANDLE);
        assert_eq!(ped, Err(LinkMiss::Handle(PED_HANDLE)), "a ped's handle");
    }

    #[test]
    fn a_gearless_gearbox_is_linked_and_flagged_electric() {
        let mut w = linked();
        w.u8(GB + GB_ELECTRIC, 1);
        // Its gear fields need not look like a gearbox's.
        w.u32(GB + GB_GEARS, 0);
        assert_eq!(link(&w), dt(GB, true));
    }

    #[test]
    fn the_link_is_told_once_per_vehicle_and_its_loss_falls_back() {
        let mut t = LinkTrack::default();
        let (g, e, line) = t.feed(VEH, VEH_HANDLE, || dt(GB, false), |_| None);
        assert_eq!((g, e, t.handling), (GB, false, GB_HANDLING_PTR));
        let line = line.expect("told");
        let head = format!("link: vehicle {VEH:#x} handle {VEH_HANDLE:#x} → drivetrain {SIM:#x} gearbox {GB:#x} (exact)");
        assert!(line.starts_with(&head), "{line}");
        assert_eq!(t.feed(VEH, VEH_HANDLE, || dt(GB, false), |_| None), (GB, false, None), "told once");
        // A failed walk: nothing published at once (never a stale gearbox), told once.
        let (g, _, lost) = t.feed(VEH, VEH_HANDLE, || Err(LinkMiss::Sim(0)), |_| None);
        assert_eq!((g, t.handling), (0, 0));
        assert!(lost.as_ref().is_some_and(|l| l.contains("drivetrain 0x0") && l.contains("finder")), "{lost:?}");
        assert_eq!(t.feed(VEH, VEH_HANDLE, || Err(LinkMiss::Sim(0)), |_| None), (0, false, None));
        // Back with the same gearbox: published, not told again.
        assert_eq!(t.feed(VEH, VEH_HANDLE, || dt(GB, false), |_| None), (GB, false, None));
        // A new drivetrain for the same vehicle: told.
        let (g, _, line) = t.feed(VEH, VEH_HANDLE, || dt(GB + 0x1000, false), |_| None);
        assert_eq!(g, GB + 0x1000);
        assert!(line.is_some());
        // Off the driver's seat: nothing, and the walk is not even tried.
        assert_eq!(t.feed(0, 0, || panic!("not walked"), |_| None), (0, false, None));
        // A vehicle with no link: told once, with the reason, falling back to the finder.
        let h2 = VEH_HANDLE + 0x2_0000;
        let (g, _, none) = t.feed(VEH, h2, || Err(LinkMiss::Owner(0x1234)), |_| None);
        assert_eq!(g, 0);
        assert_eq!(
            none.as_deref(),
            Some("link: none for this vehicle (component 0x32 belongs to 0x1234); falling back to the throttle finder")
        );
        assert_eq!(t.feed(VEH, h2, || Err(LinkMiss::Owner(0x1234)), |_| None), (0, false, None));
        // A gearless car: published, flagged, said at once.
        let mut t = LinkTrack::default();
        let (g, e, line) = t.feed(VEH, VEH_HANDLE, || dt(GB, true), |_| None);
        assert_eq!((g, e), (GB, true));
        assert!(line.is_some_and(|l| l.contains("electric (no gearbox)")));
    }

    #[test]
    fn a_link_is_kept_while_its_drivetrain_pointer_is_cleared_and_the_handling_matches() {
        // Run 6: S (component 0x32 + 0xc0) read null 0.45 s after getting in while the same gearbox kept updating.
        let same = |gb: u64| {
            assert_eq!(gb, GB, "the kept gearbox's handling is read");
            Some(GB_HANDLING_PTR)
        };
        let mut t = LinkTrack::default();
        assert_eq!(t.feed(VEH, VEH_HANDLE, || dt(GB, false), |_| None).0, GB);
        assert_eq!(t.comp, DT_COMP, "the walked link's component 0x32 (O)");
        let (g, e, line) = t.feed(VEH, VEH_HANDLE, || Err(LinkMiss::Sim(0)), same);
        assert_eq!((g, e, t.handling), (GB, false, GB_HANDLING_PTR), "kept");
        assert_eq!(t.comp, DT_COMP, "the kept link's component 0x32 (O) too");
        assert_eq!(
            line.as_deref(),
            Some(format!("link: drivetrain pointer cleared, keeping gearbox {GB:#x} (handling still matches)").as_str())
        );
        // Kept poll after poll (a parked car), told once.
        for _ in 0..100 {
            assert_eq!(t.feed(VEH, VEH_HANDLE, || Err(LinkMiss::Sim(0)), same), (GB, false, None));
        }
        // The walk back with the same gearbox: silent.
        assert_eq!(t.feed(VEH, VEH_HANDLE, || dt(GB, false), |_| None), (GB, false, None));
        // The walk now yields another gearbox for the same vehicle: switched, told.
        let g2 = GB + 0x1000;
        let (g, _, line) = t.feed(VEH, VEH_HANDLE, || dt(g2, false), |_| None);
        assert_eq!(g, g2);
        assert!(line.as_deref().is_some_and(|l| l.contains(&format!("{g2:#x}"))), "{line:?}");
        let (g, _, _) = t.feed(VEH, VEH_HANDLE, || Err(LinkMiss::Sim(0)), |gb| (gb == g2).then_some(GB_HANDLING_PTR));
        assert_eq!(g, g2, "the new one is the one kept");
        // The handling no longer matches (the gearbox freed and reused): dropped at once, told, never kept again.
        let (g, _, line) = t.feed(VEH, VEH_HANDLE, || Err(LinkMiss::Sim(0)), |_| Some(GB_HANDLING_PTR + 0x40));
        assert_eq!((g, t.handling, t.comp), (0, 0, 0), "no O for direct steering either");
        assert!(line.as_deref().is_some_and(|l| l.contains("handling")), "{line:?}");
        assert_eq!(t.feed(VEH, VEH_HANDLE, || Err(LinkMiss::Sim(0)), |_| panic!("nothing kept")), (0, false, None));
        // Unreadable handling: dropped too.
        let mut t = LinkTrack::default();
        t.feed(VEH, VEH_HANDLE, || dt(GB, false), |_| None);
        assert_eq!(t.feed(VEH, VEH_HANDLE, || Err(LinkMiss::Sim(0)), |_| None).0, 0);
        // Another handle (another vehicle at that address) or off the seat: nothing kept across.
        let mut t = LinkTrack::default();
        t.feed(VEH, VEH_HANDLE, || dt(GB, false), |_| None);
        let other = VEH_HANDLE + 0x2_0000;
        assert_eq!(t.feed(VEH, other, || Err(LinkMiss::Sim(0)), |_| panic!("not kept across vehicles")).0, 0);
        let mut t = LinkTrack::default();
        t.feed(VEH, VEH_HANDLE, || dt(GB, false), |_| None);
        assert_eq!(t.feed(0, 0, || panic!("not walked"), |_| panic!("not read")), (0, false, None));
        assert_eq!(t.feed(VEH, VEH_HANDLE, || Err(LinkMiss::Sim(0)), |_| panic!("not kept after leaving")).0, 0);
        // A gearless link is kept too (flag included).
        let mut t = LinkTrack::default();
        t.feed(VEH, VEH_HANDLE, || dt(GB, true), |_| None);
        let (g, e, _) = t.feed(VEH, VEH_HANDLE, || Err(LinkMiss::Sim(0)), same);
        assert_eq!((g, e), (GB, true));
    }

    #[test]
    fn only_a_cleared_drivetrain_pointer_keeps_the_link() {
        let same = |_| Some(GB_HANDLING_PTR);
        // S unreadable at its hop (component 0x32 + 0xc0): kept like a null S.
        let mut t = LinkTrack::default();
        t.feed(VEH, VEH_HANDLE, || dt(GB, false), |_| None);
        let (g, _, line) = t.feed(VEH, VEH_HANDLE, || Err(LinkMiss::Unreadable(DT_COMP + DT_SIM)), same);
        assert_eq!(g, GB);
        assert!(line.is_some_and(|l| l.contains("keeping gearbox")));
        // Any other miss: the chain changed, dropped at once (the handling is not even read), never kept again.
        let others = [
            LinkMiss::Stale(VEH_HANDLE + 0x2_0000),
            LinkMiss::Owner(0x1234),
            LinkMiss::Vtable(0x5678),
            LinkMiss::Gearbox(0),
            LinkMiss::Gears(40, 1),
            LinkMiss::Sim(0x7fff_ffff_0000_0000),
            LinkMiss::Unreadable(SIM + SIM_GEARBOX),
        ];
        for miss in others {
            let mut t = LinkTrack::default();
            t.feed(VEH, VEH_HANDLE, || dt(GB, false), |_| None);
            let (g, _, line) = t.feed(VEH, VEH_HANDLE, || Err(miss), |_| panic!("not read for {miss:?}"));
            assert_eq!((g, t.handling), (0, 0), "{miss:?}");
            assert!(line.is_some_and(|l| l.starts_with("link: lost for this vehicle")), "{miss:?}");
            assert_eq!(t.feed(VEH, VEH_HANDLE, || Err(LinkMiss::Sim(0)), |_| panic!("dropped")), (0, false, None));
        }
    }
}
