//! 某一刻在这台电脑的时区里是几月几号几点。
//!
//! 只给「要写给人看的钟点」用。算的那一步跟要显示的那一步分开：用的人接一个
//! `ToLocal`，测试塞一个固定时差进去，不看跑测试的机器在哪个时区。

/// 本地的日历时间。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Local {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
}

/// unix 秒 → 本地时间。算不出来是 `None`，调用方就不写，不猜。
pub type ToLocal<'a> = &'a dyn Fn(u64) -> Option<Local>;

impl Local {
    /// 从 1970-01-01 起的第几天。两个本地日期差几天，用它减——不能拿秒数除，
    /// 夏令时那两天一天不是 86400 秒。
    pub fn day_number(&self) -> i64 {
        days_from_civil(self.year, self.month, self.day)
    }

    /// 固定时差的换算（测试用；`offset` 是比 UTC 快多少秒）。
    pub fn at_offset(secs: u64, offset: i64) -> Option<Local> {
        let t = i64::try_from(secs).ok()?.checked_add(offset)?;
        let (year, month, day) = crate::journal::civil_from_days(t.div_euclid(86_400));
        let rem = t.rem_euclid(86_400) as u32;
        Some(Local {
            year,
            month,
            day,
            hour: rem / 3600,
            minute: rem % 3600 / 60,
        })
    }
}

/// `journal::civil_from_days` 反过来（同一份公开算法）。
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = i64::from((m + 9) % 12);
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// 此刻的 unix 秒。
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 用这台电脑的时区换算。
#[cfg(unix)]
pub fn local(secs: u64) -> Option<Local> {
    let t = libc::time_t::try_from(secs).ok()?;
    // SAFETY: `tm` 是纯数据结构，全零合法；`localtime_r` 只写它、不留指针。
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return None;
    }
    Some(Local {
        year: i64::from(tm.tm_year) + 1900,
        month: tm.tm_mon as u32 + 1,
        day: tm.tm_mday as u32,
        hour: tm.tm_hour as u32,
        minute: tm.tm_min as u32,
    })
}

#[cfg(windows)]
pub fn local(secs: u64) -> Option<Local> {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    // FILETIME 从 1601 年起、100 纳秒一格。
    let ticks = secs.checked_add(11_644_473_600)?.checked_mul(10_000_000)?;
    let ft = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    // SAFETY: 两个 SYSTEMTIME 都是纯数据，全零合法；空指针表示用当前时区。
    let (mut utc, mut lt): (SYSTEMTIME, SYSTEMTIME) = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        FileTimeToSystemTime(&ft, &mut utc) != 0
            && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut lt) != 0
    };
    ok.then(|| Local {
        year: i64::from(lt.wYear),
        month: u32::from(lt.wMonth),
        day: u32::from(lt.wDay),
        hour: u32::from(lt.wHour),
        minute: u32::from(lt.wMinute),
    })
}

/// 读 `2026-11-03T17:50:55.448Z` 这种 UTC 时间戳，秒以下扔掉。只认 `Z` 结尾：
/// 要读的那些文件都这么写，别的写法当读不懂。
pub fn parse_utc(s: &str) -> Option<u64> {
    let s = s.strip_suffix('Z')?;
    let b = s.as_bytes();
    if b.len() < 19 || !s.is_ascii() || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' {
        return None;
    }
    if b[13] != b':' || b[16] != b':' || (b.len() > 19 && b[19] != b'.') {
        return None;
    }
    let n = |a: usize, z: usize| -> Option<u32> {
        let p = &s[a..z];
        p.bytes().all(|c| c.is_ascii_digit()).then(|| p.parse().ok())?
    };
    let (y, mo, d) = (n(0, 4)?, n(5, 7)?, n(8, 10)?);
    let (h, mi, sec) = (n(11, 13)?, n(14, 16)?, n(17, 19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let days = days_from_civil(i64::from(y), mo, d);
    u64::try_from(days * 86_400 + i64::from(h * 3600 + mi * 60 + sec)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_days_round_trip() {
        for z in [-1, 0, 59, 60, 365, 11_016, 20_818, 20_819, 47_541] {
            let (y, m, d) = crate::journal::civil_from_days(z);
            assert_eq!(days_from_civil(y, m, d), z, "{y}-{m}-{d}");
        }
    }

    #[test]
    fn utc_stamps_parse_and_junk_does_not() {
        // 1_793_728_255 = 2026-11-03T17:50:55Z
        assert_eq!(parse_utc("2026-11-03T17:50:55.448Z"), Some(1_793_728_255));
        assert_eq!(parse_utc("2026-11-03T17:50:55Z"), Some(1_793_728_255));
        for bad in [
            "",
            "Z",
            "2026-11-03",
            "2026-11-03T17:50:55+08:00",
            "2026-13-03T17:50:55Z",
            "2026-11-03T17:50:+5Z",
            "二〇二六年十一月三日下午五点Z",
        ] {
            assert_eq!(parse_utc(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_fixed_offset_moves_the_date() {
        let t = parse_utc("2026-12-31T17:30:00Z").unwrap();
        let l = Local::at_offset(t, 8 * 3600).unwrap();
        assert_eq!((l.year, l.month, l.day, l.hour, l.minute), (2027, 1, 1, 1, 30));
    }

    #[test]
    fn this_machines_zone_answers_for_any_time_it_is_given() {
        let l = local(1_793_728_255).unwrap();
        assert_eq!((l.year, l.month), (2026, 11));
        let _ = local(u64::MAX); // 荒唐的数不许 panic
    }
}
