//! Points in time and durations of the search language.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::{Context, Problem};
use crate::query::TimeRange;

const DAY: i64 = 86_400;

/// Units of a duration, in milliseconds.
type Units = [(&'static str, f64)];

/// How long ago something was.
const AGE_UNITS: [(&str, f64); 4] =
    [("m", 60e3), ("h", 3600e3), ("d", 86_400e3), ("w", 7. * 86_400e3)];

/// How long something ran.
pub const RUN_UNITS: [(&str, f64); 4] = [("ms", 1.), ("s", 1e3), ("m", 60e3), ("h", 3600e3)];

/// `90s` or `1.5h`.
pub fn duration(text: &str, units: &Units) -> Option<Duration> {
    let split = text.find(|c: char| !c.is_ascii_digit() && c != '.')?;
    let (number, unit) = text.split_at(split);
    let (_, factor) = units.iter().find(|(name, _)| *name == unit)?;
    let number: f64 = number.parse().ok()?;
    Duration::try_from_secs_f64((number * factor).round() / 1e3).ok()
}

/// A point in time: an age like `2d`, `today`, `yesterday`, a date or a date and time.
pub fn point(text: &str, context: &Context) -> Result<SystemTime, Problem> {
    if let Some(age) = duration(text, &AGE_UNITS) {
        return Ok(context.now.checked_sub(age).unwrap_or(UNIX_EPOCH).max(UNIX_EPOCH));
    }

    let now = context.now.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs() as i64);
    let today = (now + (context.utc_offset)(now)).div_euclid(DAY);
    let local = match text.to_lowercase().as_str() {
        "today" => today * DAY,
        "yesterday" => (today - 1) * DAY,
        text => date_time(text).ok_or(Problem::Unknown)?,
    };

    Ok(from_local(local, context))
}

/// A range of time: up to now from an age like `7d` or `today` on, a day, or the days from one to
/// another like `2026-12-01..2026-12-24`, both of them included.
pub fn range(text: &str, context: &Context) -> Result<TimeRange, Problem> {
    let text = text.to_lowercase();
    if text == "today" || duration(&text, &AGE_UNITS).is_some() {
        return Ok(TimeRange { from: point(&text, context)?, to: None });
    }
    let (first, last) = match text.split_once("..") {
        // Still being typed.
        Some((_, "")) => return Err(Problem::Missing),
        Some(days) => days,
        None => (&*text, &*text),
    };
    let day = |text: &str| date_time(text).filter(|_| !text.contains('t')).ok_or(Problem::Unknown);
    let (first, last) = (day(first)?, day(last)?);
    if last < first {
        return Err("the range ends before it starts".into());
    }
    // Days are not all equally long.
    Ok(TimeRange { from: from_local(first, context), to: Some(from_local(last + DAY, context)) })
}

/// The time at which clocks here show `local`, in seconds since 1970 as if it was UTC.
fn from_local(local: i64, context: &Context) -> SystemTime {
    // The offset depends on the result; around a change of the clocks the second guess is right.
    let guess = local - (context.utc_offset)(local);
    let seconds = local - (context.utc_offset)(guess);
    UNIX_EPOCH + Duration::from_secs(seconds.max(0) as u64)
}

/// `YYYY-MM-DD`, optionally with `THH:MM`, as seconds since 1970 as if it was UTC. Lowercase.
fn date_time(text: &str) -> Option<i64> {
    let (date, time) = match text.split_once('t') {
        Some((date, time)) => (date, Some(time)),
        None => (text, None),
    };
    let number = |text: &str, digits: usize| -> Option<i64> {
        let valid = text.len() == digits && text.bytes().all(|byte| byte.is_ascii_digit());
        text.parse().ok().filter(|_| valid)
    };
    let mut parts = date.split('-');
    let year = number(parts.next()?, 4)?;
    let month = number(parts.next()?, 2).filter(|month| (1..=12).contains(month))?;
    let day = number(parts.next()?, 2)?;
    if parts.next().is_some() || !(1..=days_in_month(year, month)).contains(&day) {
        return None;
    }
    let seconds = match time {
        Some(time) => {
            let (hour, minute) = time.split_once(':')?;
            let hour = number(hour, 2).filter(|hour| *hour < 24)?;
            let minute = number(minute, 2).filter(|minute| *minute < 60)?;
            hour * 3600 + minute * 60
        },
        None => 0,
    };
    Some(day_number(year, month, day) * DAY + seconds)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 (Howard Hinnant's algorithm).
fn day_number(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seconds(text: &str, context: &Context) -> Option<u64> {
        let time = point(text, context).ok()?;
        Some(time.duration_since(UNIX_EPOCH).unwrap().as_secs())
    }

    #[test]
    fn durations() {
        let run = |text| duration(text, &RUN_UNITS).map(|duration| duration.as_millis());
        assert_eq!(run("250ms"), Some(250));
        assert_eq!(run("1.5s"), Some(1500));
        assert_eq!(run("2m"), Some(120_000));
        assert_eq!(run("1h"), Some(3_600_000));
        for wrong in ["", "5", "s", "1d", "1.2.3s", "-1s", "1 s", "9999999999999999999999h", "1S"] {
            assert_eq!(run(wrong), None, "{wrong}");
        }
        assert_eq!(duration("2w", &AGE_UNITS), Some(Duration::from_secs(14 * 86_400)));
        assert_eq!(duration("30s", &AGE_UNITS), None);
    }

    #[test]
    fn points_in_time() {
        // 2023-11-14T22:13:20Z, where it is already the 15th.
        let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let context = Context { now, utc_offset: |_| 2 * 3600, ..Context::default() };
        assert_eq!(seconds("2h", &context), Some(1_700_000_000 - 7200));
        let midnight = 1_700_006_400 - 7200;
        assert_eq!(seconds("today", &context), Some(midnight));
        assert_eq!(seconds("Yesterday", &context), Some(midnight - 86_400));
        assert_eq!(seconds("2023-11-15", &context), Some(midnight));
        assert_eq!(seconds("2023-11-15T01:30", &context), Some(midnight + 5400));
        assert_eq!(seconds("99999w", &context), Some(0));
        assert_eq!(seconds("1960-01-01", &context), Some(0));
        assert_eq!(seconds("2024-02-29", &Context::default()), Some(1_709_164_800));
        for wrong in [
            "banana",
            "2023-02-29",
            "2023-13-01",
            "2023-1-1",
            "2023-11-15T24:00",
            "2023-11-15T1:00",
            "2023-11-15-1",
            "2023-11-15T",
            "+023-11-15",
            "1.5",
            "2023",
        ] {
            assert_eq!(seconds(wrong, &context), None, "{wrong}");
        }
    }

    #[test]
    fn ranges() {
        // 2023-11-14T22:13:20Z, where it is already the 15th.
        let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let context = Context { now, utc_offset: |_| 2 * 3600, ..Context::default() };
        let seconds = |time: SystemTime| time.duration_since(UNIX_EPOCH).unwrap().as_secs();
        let read = |text: &str| {
            let range = range(text, &context).ok()?;
            Some((seconds(range.from), range.to.map(seconds)))
        };
        let day = 86_400;
        let midnight = 1_700_006_400 - 7200;
        assert_eq!(read("1h"), Some((1_700_000_000 - 3600, None)));
        assert_eq!(read("7d"), Some((1_700_000_000 - 7 * day, None)));
        assert_eq!(read("Today"), Some((midnight, None)));
        assert_eq!(read("2023-11-15"), Some((midnight, Some(midnight + day))));
        assert_eq!(read("2023-11-14..2023-11-15"), Some((midnight - day, Some(midnight + day))));
        assert_eq!(read("2023-11-15..2023-11-15"), read("2023-11-15"));
        for wrong in [
            "banana",
            "1h..2h",
            "..2023-11-15",
            "2023-11-15..x",
            "2023-11-15..2023-11-14",
            "2023-11-15T10:00",
            "2023-11-15...2023-11-16",
            "2023-02-29",
        ] {
            assert_eq!(read(wrong), None, "{wrong}");
        }
        assert!(matches!(range("2023-11-15..", &context), Err(Problem::Missing)));
    }

    #[test]
    fn clock_changes() {
        // One hour more from 1970-01-11 on.
        fn offset(time: i64) -> i64 {
            if time >= 10 * DAY { 7200 } else { 3600 }
        }
        let context = Context { utc_offset: offset, ..Context::default() };
        assert_eq!(seconds("1970-01-05", &context), Some(4 * 86_400 - 3600));
        assert_eq!(seconds("1970-01-20", &context), Some(19 * 86_400 - 7200));

        // The day on which that happens has 23 hours.
        let range = range("1970-01-10..1970-01-11", &context).unwrap();
        let length = range.to.unwrap().duration_since(range.from).unwrap();
        assert_eq!(length.as_secs(), 47 * 3600);
    }
}
