//! Korean time formatting without a timezone database: views get a
//! [`Clock`] (now + UTC offset), so fixtures render the same on any machine.

use rabbit_protocol::Timestamp;

/// "Now" and the local UTC offset, fixed for one frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clock {
    pub now: Timestamp,
    pub utc_offset_secs: i32,
}

impl Clock {
    /// The machine's clock and UTC offset (in a browser, the browser's).
    pub fn system() -> Self {
        let now = web_time::SystemTime::now()
            .duration_since(web_time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        #[cfg(not(target_arch = "wasm32"))]
        let utc_offset_secs = chrono::Local::now().offset().local_minus_utc();
        #[cfg(target_arch = "wasm32")]
        // Minutes behind UTC, so negated.
        let utc_offset_secs = -(js_sys::Date::new_0().get_timezone_offset() as i32) * 60;
        Self {
            now,
            utc_offset_secs,
        }
    }

    /// Local (day since epoch, minute of day).
    fn local(&self, ts: Timestamp) -> (i64, u32) {
        let secs = (ts / 1000) as i64 + i64::from(self.utc_offset_secs);
        (
            secs.div_euclid(86_400),
            (secs.rem_euclid(86_400) / 60) as u32,
        )
    }

    /// "오후 2:32".
    pub fn time_of_day(&self, ts: Timestamp) -> String {
        let (_, minutes) = self.local(ts);
        let (h, m) = (minutes / 60, minutes % 60);
        let half = if h < 12 { "오전" } else { "오후" };
        let h12 = match h % 12 {
            0 => 12,
            h => h,
        };
        format!("{half} {h12}:{m:02}")
    }

    /// Sidebar meta for an idle session: "오후 2:32" today, "어제", else "12월 21일".
    pub fn day(&self, ts: Timestamp) -> String {
        let (day, _) = self.local(ts);
        let (today, _) = self.local(self.now);
        match today - day {
            0 => self.time_of_day(ts),
            1 => "어제".into(),
            _ => {
                let (_, month, d) = civil(day);
                format!("{month}월 {d}일")
            }
        }
    }

    /// Elapsed time as in "2분 14초", "58초", "1시간 3분".
    pub fn elapsed(&self, from: Timestamp, to: Timestamp) -> String {
        let s = to.saturating_sub(from) / 1000;
        match s {
            0..60 => format!("{s}초"),
            60..3600 => format!("{}분 {}초", s / 60, s % 60),
            _ => format!("{}시간 {}분", s / 3600, s % 3600 / 60),
        }
    }

    /// Waiting time as in "방금", "4분째 대기".
    pub fn waiting(&self, since: Timestamp) -> String {
        let m = self.now.saturating_sub(since) / 60_000;
        if m == 0 {
            "방금".into()
        } else {
            format!("{m}분째 대기")
        }
    }
}

/// Days since 1970-01-01 → (year, month, day). Howard Hinnant's algorithm.
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn korean_times() {
        // 2026-12-30 14:36 KST = 05:36 UTC.
        let now = 1_798_608_960_000;
        let clock = Clock {
            now,
            utc_offset_secs: 9 * 3600,
        };
        assert_eq!(clock.time_of_day(now - 4 * 60_000), "오후 2:32");
        assert_eq!(clock.day(now - 86_400_000), "어제");
        assert_eq!(clock.day(now - 9 * 86_400_000), "12월 21일");
        assert_eq!(clock.elapsed(0, 134_000), "2분 14초");
        assert_eq!(clock.waiting(now - 4 * 60_000), "4분째 대기");
        assert_eq!(civil(0), (1970, 1, 1));
    }
}
