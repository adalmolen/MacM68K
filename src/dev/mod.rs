//! Peripheral chips of the Macintosh IIci.
pub mod adb;
pub mod asc;
pub mod rbv;
pub mod rtc;
pub mod scc;
pub mod scsi;
pub mod via;

/// Frequency of the VIA clock; all device time is counted in these ticks.
pub const VIA_HZ: u64 = 783_360;
