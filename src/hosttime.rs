//! Host wall clock in local time without external crates: the UTC offset
//! comes from the C library (`localtime_r`) on Unix and from the Win32 API
//! on Windows.

use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds since 1970-01-01 in UTC.
fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

#[cfg(unix)]
mod sys {
    #[repr(C)]
    struct Tm {
        tm_sec: i32,
        tm_min: i32,
        tm_hour: i32,
        tm_mday: i32,
        tm_mon: i32,
        tm_year: i32,
        tm_wday: i32,
        tm_yday: i32,
        tm_isdst: i32,
        tm_gmtoff: std::ffi::c_long,
        tm_zone: *const std::ffi::c_char,
    }
    unsafe extern "C" {
        fn localtime_r(t: *const i64, out: *mut Tm) -> *mut Tm;
    }
    pub fn utc_offset(t: i64) -> i64 {
        let mut tm = Tm { tm_sec: 0, tm_min: 0, tm_hour: 0, tm_mday: 0, tm_mon: 0, tm_year: 0, tm_wday: 0, tm_yday: 0, tm_isdst: 0, tm_gmtoff: 0, tm_zone: std::ptr::null() };
        // SAFETY: localtime_r only writes into the provided struct
        let r = unsafe { localtime_r(&t, &mut tm) };
        if r.is_null() { 0 } else { tm.tm_gmtoff as i64 }
    }
}

#[cfg(windows)]
mod sys {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        dow: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        ms: u16,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLocalTime(st: *mut SystemTime);
        fn GetSystemTime(st: *mut SystemTime);
    }
    pub fn utc_offset(_t: i64) -> i64 {
        let mut l = SystemTime::default();
        let mut u = SystemTime::default();
        // SAFETY: both calls only fill the given structs
        unsafe {
            GetLocalTime(&mut l);
            GetSystemTime(&mut u);
        }
        let secs = |s: &SystemTime| super::days_from_civil(s.year as i64, s.month as i64, s.day as i64) * 86400 + s.hour as i64 * 3600 + s.minute as i64 * 60 + s.second as i64;
        let d = secs(&l) - secs(&u);
        // round to a quarter of an hour
        (d + 450).div_euclid(900) * 900
    }
}

#[cfg(not(any(unix, windows)))]
mod sys {
    pub fn utc_offset(_t: i64) -> i64 {
        0
    }
}

/// Local time now, as seconds since 1970 in the local time zone.
pub fn local_now() -> i64 {
    let t = unix_now();
    t + sys::utc_offset(t)
}

/// Days since 1970-01-01 of a civil date.
#[cfg(windows)]
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Local time as the Mac counts it: seconds since 1904.
pub fn mac_now() -> u32 {
    (local_now() + 2_082_844_800) as u32
}
