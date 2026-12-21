//! C ABI mirror of plugin/rfo_plugin.h. Both sides must stay byte-identical.

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct RfoVec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct RfoLocalState {
    pub pos: RfoVec3,
    pub heading: f32,
    pub health: f32,
    pub in_vehicle: u8,
    pub aiming: u8,
    pub on_foot: u8,
    pub reserved: u8,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct RfoRemoteState {
    pub net_id: u64,
    pub pos: RfoVec3,
    pub heading: f32,
    pub health: f32,
    pub in_vehicle: u8,
    pub aiming: u8,
    pub on_foot: u8,
    pub reserved: u8,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct RfoEntityView {
    pub net_id: u64,
    pub kind: u8,
    pub reserved: [u8; 7],
    pub pos: RfoVec3,
    pub heading: f32,
    pub health: f32,
}

pub const RFO_PLUGIN_ABI_VERSION: u32 = 1;
