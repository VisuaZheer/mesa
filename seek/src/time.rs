#[repr(C)]
#[derive(Default)]
pub struct SystemTime {
    year: u16,
    month: u16,
    weekday: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn TzSpecificLocalTimeToSystemTime(
        zone: *const (),
        local: *const SystemTime,
        utc: *mut SystemTime,
    ) -> i32;
    fn SystemTimeToTzSpecificLocalTime(
        zone: *const (),
        utc: *const SystemTime,
        local: *mut SystemTime,
    ) -> i32;
    fn SystemTimeToFileTime(time: *const SystemTime, file: *mut [u32; 2]) -> i32;
    fn FileTimeToSystemTime(file: *const [u32; 2], time: *mut SystemTime) -> i32;
}

#[cfg(windows)]
const EPOCH: i64 = 11_644_473_600_000;

#[cfg(windows)]
pub fn local_midnight(year: u16, month: u16, day: u16) -> Option<i64> {
    let local = SystemTime {
        year,
        month,
        day,
        ..SystemTime::default()
    };
    let mut utc = SystemTime::default();
    let mut file = [0; 2];
    unsafe {
        if TzSpecificLocalTimeToSystemTime(std::ptr::null(), &local, &mut utc) == 0
            || SystemTimeToFileTime(&utc, &mut file) == 0
        {
            return None;
        }
    }
    Some(((u64::from(file[1]) << 32 | u64::from(file[0])) / 10_000) as i64 - EPOCH)
}

#[cfg(not(windows))]
pub fn local_midnight(year: u16, month: u16, day: u16) -> Option<i64> {
    // Gregorian calendar converted to Unix days.
    let year = i64::from(year) - i64::from(month <= 2);
    let month = i64::from(month) + if month <= 2 { 9 } else { -3 };
    let days =
        365 * year + year / 4 - year / 100 + year / 400 + (153 * month + 2) / 5 + i64::from(day)
            - 719_469;
    Some(days * 86_400_000)
}

#[cfg(windows)]
pub fn local_label(ms: i64) -> Option<String> {
    let ticks = u64::try_from(ms.checked_add(EPOCH)?)
        .ok()?
        .checked_mul(10_000)?;
    let file = [ticks as u32, (ticks >> 32) as u32];
    let mut utc = SystemTime::default();
    let mut local = SystemTime::default();
    unsafe {
        if FileTimeToSystemTime(&file, &mut utc) == 0
            || SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) == 0
        {
            return None;
        }
    }
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        local.year, local.month, local.day, local.hour, local.minute
    ))
}
