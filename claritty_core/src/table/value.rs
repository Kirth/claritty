//! What the text in a cell stands for, to compare it.

use std::cmp::Ordering;
use std::net::IpAddr;

/// What the values of a column are.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Kind {
    /// `12`, `0.5`, `1,234`, and the restarts of a pod: `3 (5h ago)`.
    Number,
    /// `12%`.
    Percent,
    /// Bytes: `4K`, `512Mi`, `1.2GB`.
    Size,
    /// How long or how long ago: `5d3h`, `12:45`, `2 days ago`, `Up 3 hours`.
    Duration,
    /// `2/3`, by the fraction and then the total.
    Ratio,
    /// A point in time: `2026-01-02T03:04:05Z`, `Jan  2 03:04`.
    Time,
    /// An IP address, also with a port or a prefix length.
    Address,
    /// `v1.28.3`, `1.2.0-rc1`.
    Version,
    /// Case does not matter, and `web-2` is before `web-10`.
    #[default]
    Text,
}

/// A day, for dates without a year.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Date {
    pub year: i64,
    pub month: u32,
    pub day: u32,
}

/// Something that can be compared with others of the same kind.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Value {
    Number(f64),
    Pair(f64, f64),
    /// Version 4 comes before version 6.
    Address(bool, u128, u32),
    /// The numbers, and what is behind them if it is not a release.
    Version(Vec<u64>, Option<String>),
}

impl Value {
    pub fn compare(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Number(a), Self::Number(b)) => a.total_cmp(b),
            (Self::Pair(a, x), Self::Pair(b, y)) => a.total_cmp(b).then(x.total_cmp(y)),
            (Self::Address(a, b, c), Self::Address(x, y, z)) => (a, b, c).cmp(&(x, y, z)),
            (Self::Version(a, suffix), Self::Version(b, other)) => {
                let length = a.len().max(b.len());
                let part = |parts: &[u64], index: usize| parts.get(index).copied().unwrap_or(0);
                let numbers = (0..length)
                    .map(|index| part(a, index).cmp(&part(b, index)))
                    .find(|ordering| ordering.is_ne());
                numbers.unwrap_or_else(|| match (suffix, other) {
                    (None, None) => Ordering::Equal,
                    (None, Some(_)) => Ordering::Greater,
                    (Some(_), None) => Ordering::Less,
                    (Some(a), Some(b)) => natural_cmp(a, b),
                })
            },
            // Values of a column are all of the same kind.
            _ => Ordering::Equal,
        }
    }
}

impl Kind {
    /// All but text. Where several fit a column equally well the first one is right.
    const TYPED: [Self; 8] = [
        Self::Number,
        Self::Percent,
        Self::Size,
        Self::Duration,
        Self::Ratio,
        Self::Time,
        Self::Address,
        Self::Version,
    ];

    /// The kind that most of the values are of, and the share of them that is, from 0 to 1.
    pub(super) fn of_values<'a>(values: impl Iterator<Item = &'a str>) -> (Self, f32) {
        let values: Vec<_> = values.filter(|value| !is_placeholder(value)).collect();
        if values.is_empty() {
            return (Self::Text, 0.);
        }
        let mut best = (Self::Text, 0);
        for kind in Self::TYPED {
            let count = values.iter().filter(|value| kind.parse(value, None).is_some()).count();
            if count > best.1 {
                best = (kind, count);
            }
        }
        let share = best.1 as f32 / values.len() as f32;
        if share > 0.5 { (best.0, share) } else { (Self::Text, 0.) }
    }

    /// Whether any kind but text fits.
    pub(super) fn is_typed(text: &str) -> bool {
        Self::TYPED.into_iter().any(|kind| kind.parse(text, None).is_some())
    }

    /// Whether it is common to compare values of this kind digit by digit.
    pub fn is_numeric(self) -> bool {
        matches!(self, Self::Number | Self::Percent | Self::Size)
    }

    pub(super) fn parse(self, text: &str, today: Option<Date>) -> Option<Value> {
        let text = text.trim();
        // No value is that long, and this keeps lines of any length cheap.
        if text.is_empty() || text.len() > 64 {
            return None;
        }
        match self {
            Self::Number => restarts(text).or_else(|| number(text)).map(Value::Number),
            Self::Percent => {
                number(text.strip_suffix('%').unwrap_or(text).trim_end()).map(Value::Number)
            },
            Self::Size => size(text).map(Value::Number),
            Self::Duration => duration(text).map(Value::Number),
            Self::Ratio => ratio(text),
            Self::Time => time(text, today).map(Value::Number),
            Self::Address => address(text),
            Self::Version => version(text),
            Self::Text => None,
        }
    }
}

/// Whether it stands for no value at all.
pub(super) fn is_placeholder(text: &str) -> bool {
    matches!(
        text,
        "-" | "--" | "—" | "<none>" | "<unknown>" | "<unset>" | "<nil>" | "n/a" | "N/A" | "?"
    )
}

fn number(text: &str) -> Option<f64> {
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    let plain = |c: char| c.is_ascii_digit() || c == '.';
    if !digits.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
        return None;
    }
    if digits.chars().all(plain) {
        return text.parse().ok();
    }
    // Groups of three digits.
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let mut groups = whole.split(',');
    let is_digits = |text: &str| text.chars().all(|c| c.is_ascii_digit());
    let first = groups.next().filter(|first| (1..=3).contains(&first.len()) && is_digits(first));
    let is_grouped = first.is_some()
        && groups.all(|group| group.len() == 3 && is_digits(group))
        && is_digits(fraction);
    is_grouped.then(|| text.replace(',', "").parse().ok())?
}

/// The number in front of `(5h ago)`.
fn restarts(text: &str) -> Option<f64> {
    let (count, rest) = text.split_once(" (")?;
    rest.strip_suffix(" ago)")?;
    number(count)
}

fn size(text: &str) -> Option<f64> {
    let split = text.find(|c: char| !matches!(c, '0'..='9' | '.' | ',' | '-' | '+'));
    let (digits, unit) = text.split_at(split.unwrap_or(text.len()));
    let count = number(digits)?;
    let unit = unit.trim_start();
    // Docker: `1.1kB (virtual 120MB)`.
    let unit = unit.split_once(" (").map_or(unit, |(unit, _)| unit);
    if matches!(unit, "" | "B" | "b" | "bytes" | "byte") {
        return Some(count);
    }
    let mut chars = unit.chars();
    let exponent = match chars.next()? {
        'k' | 'K' => 1,
        'M' => 2,
        'G' => 3,
        'T' => 4,
        'P' => 5,
        'E' => 6,
        _ => return None,
    };
    let base = match chars.as_str() {
        // Without more, programs like `df` mean those of 1024.
        "" | "i" | "iB" => 1024f64,
        "B" => 1000.,
        _ => return None,
    };
    Some(count * base.powi(exponent))
}

const MINUTE: f64 = 60.;
const HOUR: f64 = 60. * MINUTE;
const DAY: f64 = 24. * HOUR;
const YEAR: f64 = 365. * DAY;

fn duration(text: &str) -> Option<f64> {
    clock(text).or_else(|| compact_duration(text)).or_else(|| spoken_duration(text))
}

/// `1:02`, `12:45:03` and `2-03:04:05`.
fn clock(text: &str) -> Option<f64> {
    let (days, clock) = match text.split_once('-') {
        Some((days, clock)) => (whole(days)?, clock),
        None => (0., text),
    };
    let parts: Vec<_> = clock.split(':').collect();
    if !(2..=3).contains(&parts.len()) || parts[1..].iter().any(|part| part.len() < 2) {
        return None;
    }
    let (last, rest) = parts.split_last()?;
    let mut total = 0.;
    for part in rest {
        total = total * 60. + whole(part)?;
    }
    let seconds = number(last).filter(|seconds| (0. ..60.).contains(seconds))?;
    Some(days * DAY + total * 60. + seconds)
}

fn whole(digits: &str) -> Option<f64> {
    let is_whole = !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit());
    is_whole.then(|| digits.parse().ok())?
}

/// `5d3h`, `3h45m`, `1.5s` and `250ms`.
fn compact_duration(text: &str) -> Option<f64> {
    let mut total = 0.;
    let mut rest = text;
    let mut largest = f64::INFINITY;
    while !rest.is_empty() {
        let split = rest.find(|c: char| !(c.is_ascii_digit() || c == '.'))?;
        let count: f64 = rest[..split].parse().ok()?;
        rest = &rest[split..];
        let end = rest.find(|c: char| c.is_ascii_digit()).unwrap_or(rest.len());
        let unit = match rest[..end].trim_end() {
            "y" => YEAR,
            "mo" => 30. * DAY,
            "w" => 7. * DAY,
            "d" => DAY,
            "h" => HOUR,
            "m" | "min" => MINUTE,
            "s" => 1.,
            "ms" => 1e-3,
            "us" | "µs" | "μs" => 1e-6,
            "ns" => 1e-9,
            _ => return None,
        };
        // From large to small, or else it is something like a name.
        if unit >= largest {
            return None;
        }
        largest = unit;
        total += count * unit;
        rest = &rest[end..];
    }
    (!text.is_empty()).then_some(total)
}

/// `2 days ago`, `Up 3 hours (healthy)`, `About an hour ago` and `Less than a second ago`.
fn spoken_duration(text: &str) -> Option<f64> {
    let text = text.strip_prefix("Up ").unwrap_or(text);
    // `(healthy)`, `(Paused)`.
    let text = text.split_once(" (").filter(|(_, rest)| rest.ends_with(')')).map_or(text, |t| t.0);
    let text = text.strip_suffix(" ago").unwrap_or(text);
    let (text, factor) = match text.strip_prefix("Less than ") {
        Some(rest) => (rest, 0.5),
        None => (text, 1.),
    };
    let text = text.strip_prefix("About ").or(text.strip_prefix("about ")).unwrap_or(text);

    let mut words = text.split_whitespace();
    let mut total = None;
    while let Some(count) = words.next() {
        let count = match count {
            "a" | "an" => 1.,
            count => number(count)?,
        };
        let unit = words.next()?.trim_end_matches(',');
        let unit = match unit.strip_suffix('s').unwrap_or(unit) {
            "year" => YEAR,
            "month" => 30. * DAY,
            "week" => 7. * DAY,
            "day" => DAY,
            "hour" => HOUR,
            "minute" | "min" => MINUTE,
            "second" | "sec" => 1.,
            _ => return None,
        };
        *total.get_or_insert(0.) += count * unit * factor;
    }
    total
}

fn ratio(text: &str) -> Option<Value> {
    let (part, total) = text.split_once('/')?;
    let (part, total) = (whole(part)?, whole(total)?);
    let fraction = if total == 0. { 0. } else { part / total };
    Some(Value::Pair(fraction, total))
}

fn address(text: &str) -> Option<Value> {
    let value = |address: IpAddr, rest: u32| match address {
        IpAddr::V4(address) => Value::Address(false, u32::from(address).into(), rest),
        IpAddr::V6(address) => Value::Address(true, address.into(), rest),
    };
    if let Ok(address) = text.parse() {
        return Some(value(address, 0));
    }
    if let Some((address, prefix)) = text.split_once('/') {
        return Some(value(address.parse().ok()?, prefix.parse().ok()?));
    }
    let (address, port) = text.rsplit_once(':')?;
    let port = if port == "*" { 0 } else { u32::from(port.parse::<u16>().ok()?) };
    if address == "*" {
        return Some(Value::Address(false, 0, port));
    }
    let inner = address.strip_prefix('[').and_then(|address| address.strip_suffix(']'));
    // Without brackets the end of a version 6 address looks like a port.
    let address = inner.or(Some(address).filter(|address| !address.contains(':')))?;
    // `127.0.0.53%lo`.
    let address = address.split_once('%').map_or(address, |(address, _)| address);
    Some(value(address.parse().ok()?, port))
}

fn version(text: &str) -> Option<Value> {
    let (is_marked, rest) = match text.strip_prefix(['v', 'V']) {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(rest.len());
    let (numbers, suffix) = rest.split_at(end);
    let parts: Option<Vec<u64>> = numbers.split('.').map(|part| part.parse().ok()).collect();
    let parts = parts.filter(|parts| is_marked || parts.len() >= 3)?;
    if suffix.contains(char::is_whitespace) {
        return None;
    }
    // What is built from it is the same version.
    let suffix = suffix.split_once('+').map_or(suffix, |(suffix, _)| suffix);
    Some(Value::Version(parts, (!suffix.is_empty()).then(|| suffix.to_owned())))
}

/// Seconds since 1970. Clocks without a date are today.
fn time(text: &str, today: Option<Date>) -> Option<f64> {
    let today = today.unwrap_or(Date { year: 1970, month: 12, day: 31 });
    let words: Vec<_> = text.split_whitespace().collect();
    let words = match &words[..] {
        // The day of the week.
        [day, rest @ ..] if !rest.is_empty() && is_weekday(day) => rest,
        words => words,
    };
    let start_of = |date: Date| days(date) as f64 * DAY;
    match words {
        [word] if word.contains('-') && word.len() > 10 && word.is_ascii() => {
            let (date, clock) = word.split_at(10);
            Some(start_of(iso_date(date)?) + clock_of_day(clock.strip_prefix('T')?)?)
        },
        [date] if date.contains('-') => Some(start_of(iso_date(date)?)),
        [clock] if clock.contains(':') => Some(start_of(today) + clock_of_day(clock)?),
        // `ps`: `Jan02`.
        [word] if word.len() == 5 && word.is_ascii() => {
            let (name, day) = word.split_at(3);
            Some(start_of(recent(name, day, today)?))
        },
        [year] => this_year(year).map(|year| start_of(Date { year, month: 1, day: 1 })),
        [date, clock, rest @ ..] if date.contains('-') => {
            let offset = match rest {
                [] => 0.,
                [zone, ..] => zone_offset(zone).unwrap_or(0.),
            };
            Some(start_of(iso_date(date)?) + clock_of_day(clock)? - offset)
        },
        [name, day] => Some(start_of(recent(name, day, today)?)),
        [name, day, last] => {
            // `Jan 2 03:04`, `Jan 2 2025` or `2 Jan 2025`.
            if let Some(month) = month(day) {
                let (year, day) = (this_year(last)?, name.parse().ok()?);
                return Some(start_of(checked(Date { year, month, day })?));
            }
            if last.contains(':') {
                return Some(start_of(recent(name, day, today)?) + clock_of_day(last)?);
            }
            let day = day.trim_end_matches(',').parse().ok()?;
            let date = Date { year: this_year(last)?, month: month(name)?, day };
            Some(start_of(checked(date)?))
        },
        [name, day, clock, .., year] => {
            let (year, day) = (this_year(year)?, day.parse().ok()?);
            let date = checked(Date { year, month: month(name)?, day })?;
            Some(start_of(date) + clock_of_day(clock)?)
        },
        _ => None,
    }
}

/// `2026-01-02`.
fn iso_date(text: &str) -> Option<Date> {
    let mut parts = text.split('-');
    let (year, month, day) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || year.len() != 4 || month.len() != 2 || day.len() != 2 {
        return None;
    }
    let (month, day) = (month.parse().ok()?, day.parse().ok()?);
    checked(Date { year: year.parse().ok()?, month, day })
}

/// `03:04:05.123Z`, also with an offset.
fn clock_of_day(text: &str) -> Option<f64> {
    let end = text.find(['Z', '+', '-']).unwrap_or(text.len());
    let (clock, zone) = text.split_at(end);
    let mut parts = clock.split(':');
    let hours = whole(parts.next()?).filter(|hours| *hours < 24.)?;
    let minutes = whole(parts.next()?).filter(|minutes| *minutes < 60.)?;
    let seconds = parts.next().map_or(Some(0.), number).filter(|seconds| *seconds < 61.)?;
    let offset = if zone.is_empty() { 0. } else { zone_offset(zone)? };
    parts.next().is_none().then_some(hours * HOUR + minutes * MINUTE + seconds - offset)
}

/// `Z`, `+0100` or `-05:30`, in seconds.
fn zone_offset(zone: &str) -> Option<f64> {
    if matches!(zone, "Z" | "UTC" | "GMT") {
        return Some(0.);
    }
    let sign = if zone.starts_with('-') { -1. } else { 1. };
    let digits = zone.strip_prefix(['+', '-'])?.replace(':', "");
    let value = whole(&digits).filter(|_| digits.len() == 4)?;
    Some(sign * ((value / 100.).floor() * HOUR + value % 100. * MINUTE))
}

fn is_weekday(text: &str) -> bool {
    matches!(text.trim_end_matches(','), "Mon" | "Tue" | "Wed" | "Thu" | "Fri" | "Sat" | "Sun")
}

fn month(name: &str) -> Option<u32> {
    const NAMES: [&str; 12] =
        ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let index = NAMES.iter().position(|month| month.eq_ignore_ascii_case(name))?;
    Some(index as u32 + 1)
}

fn this_year(text: &str) -> Option<i64> {
    whole(text).filter(|year| text.len() == 4 && (1970. ..2200.).contains(year)).map(|y| y as i64)
}

/// A day of the last year: one that is still to come this year was in the one before.
fn recent(name: &str, day: &str, today: Date) -> Option<Date> {
    let (month, day) = (month(name)?, whole(day)? as u32);
    let is_ahead = (month, day) > (today.month, today.day);
    checked(Date { year: today.year - i64::from(is_ahead), month, day })
}

fn checked(date: Date) -> Option<Date> {
    ((1..=12).contains(&date.month) && (1..=31).contains(&date.day)).then_some(date)
}

/// Days since 1970 in the Gregorian calendar.
fn days(Date { year, month, day }: Date) -> i64 {
    // Counting from March puts the day that is not always there at the end.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let of_year = i64::from((153 * ((month + 9) % 12) + 2) / 5 + day - 1);
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

impl Date {
    /// The day some seconds after the start of 1970, in UTC.
    pub fn from_unix(seconds: u64) -> Self {
        let days = (seconds / 86_400) as i64;
        let year = 1970 + days / 366;
        let first = |year| self::days(Self { year, month: 1, day: 1 });
        let year = (year..).take_while(|year| first(*year) <= days).last().unwrap_or(year);
        let starts = (1..=12).map(|month| (month, self::days(Self { year, month, day: 1 })));
        let (month, start) =
            starts.take_while(|(_, start)| *start <= days).last().unwrap_or((1, 0));
        Self { year, month, day: (days - start + 1) as u32 }
    }
}

/// Compare like a person would: case does not matter, and numbers count as numbers.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut left, mut right) = (a, b);
    loop {
        let (Some(x), Some(y)) = (left.chars().next(), right.chars().next()) else {
            return left.len().cmp(&right.len());
        };
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let digits =
                |text: &str| text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
            let (x, y) = (digits(left), digits(right));
            let (n, m) = (left[..x].trim_start_matches('0'), right[..y].trim_start_matches('0'));
            let ordering = n.len().cmp(&m.len()).then_with(|| n.cmp(m));
            if ordering.is_ne() {
                return ordering;
            }
            (left, right) = (&left[x..], &right[y..]);
            continue;
        }
        let ordering =
            if x == y { Ordering::Equal } else { x.to_lowercase().cmp(y.to_lowercase()) };
        if ordering.is_ne() {
            return ordering;
        }
        (left, right) = (&left[x.len_utf8()..], &right[y.len_utf8()..]);
    }
}
