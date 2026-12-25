//! Orca's wall-clock RRULE presets and five-field cron dialect.
use crate::invalid;
use jiff::{
    Timestamp,
    civil::{Date, DateTime},
    tz::{AmbiguousOffset, TimeZone},
};
use std::{collections::BTreeMap, io};

const WEEKDAYS: [&str; 7] = ["SU", "MO", "TU", "WE", "TH", "FR", "SA"];
const MONTHS: [&str; 12] = [
    "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
];

#[derive(Clone, Copy, PartialEq)]
enum Field {
    Minute,
    Hour,
    Day,
    Month,
    Weekday,
}

impl Field {
    fn bounds(self) -> (u8, u8) {
        match self {
            Self::Minute => (0, 59),
            Self::Hour => (0, 23),
            Self::Day => (1, 31),
            Self::Month => (1, 12),
            Self::Weekday => (0, 7),
        }
    }

    fn number(self, value: &str) -> io::Result<u8> {
        let named = match self {
            Self::Month => MONTHS
                .iter()
                .position(|s| s.eq_ignore_ascii_case(value))
                .map(|i| i + 1),
            Self::Weekday => ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"]
                .iter()
                .position(|s| s.eq_ignore_ascii_case(value))
                .or_else(|| WEEKDAYS.iter().position(|s| s.eq_ignore_ascii_case(value))),
            _ => None,
        };
        let n = named.map(|i| i as u8).or_else(|| value.parse().ok());
        let (min, max) = self.bounds();
        n.filter(|n| (min..=max).contains(n))
            .ok_or_else(|| invalid("invalid cron field value"))
    }

    fn parse(self, field: &str) -> io::Result<u64> {
        let (min, max) = self.bounds();
        let domain = if self == Self::Weekday {
            7
        } else {
            max - min + 1
        };
        let mut mask = 0;
        for term in field.split(',') {
            let (range, step) = match term.split_once('/') {
                None => (term, None),
                Some((range, value)) => {
                    let step = value
                        .parse::<u8>()
                        .ok()
                        .filter(|n| (1..=domain).contains(n))
                        .ok_or_else(|| invalid("cron step is outside the field's range"))?;
                    (range, Some(step))
                }
            };
            let (start, end) = if range == "*" {
                (min, max)
            } else if let Some((a, b)) = range.split_once('-') {
                (self.number(a)?, self.number(b)?)
            } else {
                let v = self.number(range)?;
                (v, if step.is_some() { max } else { v })
            };
            if start > end {
                return Err(invalid("cron range is reversed"));
            }
            for v in (start..=end).step_by(usize::from(step.unwrap_or(1))) {
                let index = if self == Self::Weekday { v % 7 } else { v };
                mask |= 1u64 << index;
            }
        }
        Ok(mask)
    }
}

struct Rule {
    minutes: u64,
    hours: u64,
    days: u64,
    from_month_end: u64,
    months: u64,
    weekdays: u64,
    either_day: bool,
    // A fixed time of day, which a clock change neither skips nor repeats: in a gap it comes as
    // much later, in a fold it is the first of the two.
    wall_time: bool,
}

impl Rule {
    fn cron(text: &str) -> io::Result<Self> {
        let fields: Vec<_> = text.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = fields.as_slice() else {
            return Err(invalid(
                "expected five cron fields or a supported FREQ schedule",
            ));
        };
        let restricted = |s: &str| !s.split(',').any(|s| s.split('/').next() == Some("*"));
        Ok(Self {
            minutes: Field::Minute.parse(minute)?,
            hours: Field::Hour.parse(hour)?,
            days: Field::Day.parse(day)?,
            from_month_end: 0,
            months: Field::Month.parse(month)?,
            weekdays: Field::Weekday.parse(weekday)?,
            either_day: restricted(day) && restricted(weekday),
            wall_time: restricted(minute) && restricted(hour),
        })
    }

    fn rrule(text: &str) -> io::Result<Self> {
        let mut parts = BTreeMap::new();
        for part in text.split(';').filter(|s| !s.is_empty()) {
            let (key, value) = part
                .split_once('=')
                .ok_or_else(|| invalid("expected RRULE KEY=VALUE"))?;
            if value.is_empty()
                || value.contains('=')
                || parts.insert(key.to_ascii_uppercase(), value).is_some()
            {
                return Err(invalid("duplicate or malformed RRULE part"));
            }
        }
        let freq = parts
            .remove("FREQ")
            .ok_or_else(|| invalid("missing RRULE FREQ"))?;
        if !matches!(freq, "HOURLY" | "DAILY" | "WEEKLY" | "MONTHLY" | "YEARLY") {
            return Err(invalid(
                "RRULE supports HOURLY, DAILY, WEEKLY, MONTHLY and YEARLY",
            ));
        }
        if parts.remove("INTERVAL").is_some_and(|s| s != "1")
            || parts.remove("BYSECOND").is_some_and(|s| s != "0")
            || parts.remove("WKST").is_some_and(|s| !WEEKDAYS.contains(&s))
        {
            return Err(invalid("unsupported RRULE interval, seconds or week start"));
        }
        let list = |field: Field, raw: &str| -> io::Result<u64> {
            let mut mask = 0;
            for term in raw.split(',') {
                if term.is_empty() || !term.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(invalid("Expected a comma-separated list of RRULE numbers"));
                }
                mask |= 1u64 << field.number(term)?;
            }
            Ok(mask)
        };
        let minutes = list(Field::Minute, parts.remove("BYMINUTE").unwrap_or("0"))?;
        let hours = if freq == "HOURLY" {
            u64::MAX
        } else {
            list(Field::Hour, parts.remove("BYHOUR").unwrap_or("9"))?
        };
        let mut days = u64::MAX;
        let mut from_month_end = 0;
        let mut months = u64::MAX;
        if matches!(freq, "MONTHLY" | "YEARLY") {
            let raw = parts
                .remove("BYMONTHDAY")
                .ok_or_else(|| invalid("Monthly and yearly schedules require BYMONTHDAY"))?;
            days = 0;
            for term in raw.split(',') {
                if let Some(n) = term.strip_prefix('-') {
                    from_month_end |= list(Field::Day, n)?;
                } else {
                    days |= list(Field::Day, term)?;
                }
            }
            if freq == "YEARLY" {
                let raw = parts
                    .remove("BYMONTH")
                    .ok_or_else(|| invalid("Yearly schedules require BYMONTH"))?;
                months = list(Field::Month, raw)?;
            }
        }
        let weekdays = if freq == "WEEKLY" {
            let mut mask = 0;
            for day in parts.remove("BYDAY").unwrap_or("").split(',') {
                let day = WEEKDAYS
                    .iter()
                    .position(|s| *s == day)
                    .ok_or_else(|| invalid("weekly RRULE needs BYDAY with SU,MO,TU,WE,TH,FR,SA"))?;
                mask |= 1 << day;
            }
            mask
        } else {
            u64::MAX
        };
        if let Some(key) = parts.keys().next() {
            return Err(invalid(&format!("unsupported RRULE part {key:?}")));
        }
        Ok(Self {
            minutes,
            hours,
            days,
            from_month_end,
            months,
            weekdays,
            either_day: false,
            wall_time: freq != "HOURLY",
        })
    }

    fn matches_date(&self, date: Date) -> bool {
        let dom = self.days & (1 << date.day()) != 0
            || self.from_month_end & (1 << (date.days_in_month() - date.day() + 1)) != 0;
        let dow = self.weekdays & (1 << date.weekday().to_sunday_zero_offset()) != 0;
        self.months & (1 << date.month()) != 0
            && if self.either_day {
                dom || dow
            } else {
                dom && dow
            }
    }
}

pub(super) struct Calendar {
    rule: Rule,
    zone: TimeZone,
}

impl Calendar {
    pub(super) fn parse(text: &str, timezone: Option<&str>) -> io::Result<Self> {
        if text.len() > 2048 {
            return Err(invalid("calendar expression exceeds 2048 bytes"));
        }
        let text = text.trim();
        let rule = if text.contains('=') {
            Rule::rrule(text)?
        } else {
            Rule::cron(text)?
        };
        let zone = match timezone {
            Some(name) => TimeZone::get(name).map_err(|_| invalid("unknown IANA timezone"))?,
            None => TimeZone::try_system()
                .map_err(|_| invalid("cannot identify the local timezone; specify --timezone"))?,
        };
        if zone.iana_name().is_none() || zone.is_unknown() {
            return Err(invalid(
                "calendar requires an IANA timezone; specify --timezone",
            ));
        }
        Ok(Self { rule, zone })
    }

    pub(super) fn timezone(&self) -> &str {
        self.zone.iana_name().expect("validated IANA zone")
    }

    /// Whether it comes at fixed times of day, rather than every hour or few minutes.
    pub(super) fn fixed_time(&self) -> bool {
        self.rule.wall_time
    }

    pub(super) fn next(&self, after: u64) -> io::Result<u64> {
        self.occurrence(after, true)
    }
    pub(super) fn latest(&self, at: u64) -> io::Result<u64> {
        self.occurrence(at, false)
    }

    /// The time of day the rule names for its occurrence `at`: where a clock change skipped it, the
    /// occurrence comes later than that.
    pub(super) fn wall_time(&self, at: Timestamp) -> DateTime {
        let shown = self.zone.to_datetime(at);
        let named = |date: Date| {
            self.times(date).find(|wall| {
                let instant = self.zone.to_ambiguous_timestamp(*wall);
                instant.compatible().is_ok_and(|instant| instant == at)
            })
        };
        // A change at midnight moves it to the next day.
        named(shown.date())
            .or_else(|| named(shown.date().yesterday().ok()?))
            .unwrap_or(shown)
    }

    /// The rule's times of a day it matches.
    fn times(&self, date: Date) -> impl Iterator<Item = DateTime> {
        let (hours, minutes) = (self.rule.hours, self.rule.minutes);
        (0..24i8)
            .filter(move |hour| hours & (1 << hour) != 0)
            .flat_map(move |hour| {
                (0..60i8)
                    .filter(move |minute| minutes & (1 << minute) != 0)
                    .map(move |minute| date.at(hour, minute, 0, 0))
            })
    }

    fn occurrence(&self, anchor: u64, forward: bool) -> io::Result<u64> {
        let ms = i64::try_from(anchor).map_err(|_| invalid("calendar timestamp out of range"))?;
        let anchor = Timestamp::from_millisecond(ms).map_err(io::Error::other)?;
        let mut date = self.zone.to_datetime(anchor).date();
        // A Feb 29 schedule can span eight years across a non-leap century.
        for _ in 0..9 * 366 {
            if self.rule.matches_date(date) {
                let mut best: Option<Timestamp> = None;
                let mut consider = |candidate: Timestamp| {
                    if forward && candidate > anchor {
                        best = Some(best.map_or(candidate, |old| old.min(candidate)));
                    } else if !forward && candidate <= anchor {
                        best = Some(best.map_or(candidate, |old| old.max(candidate)));
                    }
                };
                for wall in self.times(date) {
                    let instant = self.zone.to_ambiguous_timestamp(wall);
                    if self.rule.wall_time {
                        let stamp = instant.compatible().map_err(io::Error::other)?;
                        // Entire civil dates may be skipped at an international date-line change.
                        if self.rule.matches_date(self.zone.to_datetime(stamp).date()) {
                            consider(stamp);
                        }
                    } else {
                        match instant.offset() {
                            AmbiguousOffset::Gap { .. } => {}
                            AmbiguousOffset::Unambiguous { offset } => {
                                consider(offset.to_timestamp(wall).map_err(io::Error::other)?)
                            }
                            AmbiguousOffset::Fold { before, after } => {
                                consider(before.to_timestamp(wall).map_err(io::Error::other)?);
                                consider(after.to_timestamp(wall).map_err(io::Error::other)?);
                            }
                        }
                    }
                }
                if let Some(stamp) = best {
                    return u64::try_from(stamp.as_millisecond())
                        .map_err(|_| invalid("calendar occurrence precedes the Unix epoch"));
                }
            }
            date = if forward {
                date.tomorrow()
            } else {
                date.yesterday()
            }
            .map_err(io::Error::other)?;
        }
        Err(invalid(
            "calendar expression has no occurrence within nine years",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(s: &str) -> u64 {
        s.parse::<Timestamp>().unwrap().as_millisecond() as u64
    }

    #[test]
    fn wall_rules_and_cron_resolve_both_clock_changes_like_upstream() {
        let zone = Some("America/New_York");
        let spring = ms("2025-03-09T05:00:00Z");
        let daily = Calendar::parse("FREQ=DAILY;BYHOUR=2;BYMINUTE=30", zone).unwrap();
        let cron = Calendar::parse("30 2 * * *", zone).unwrap();
        let open = Calendar::parse("30 * * * *", zone).unwrap();
        assert_eq!(daily.next(spring).unwrap(), ms("2025-03-09T07:30:00Z"));
        assert_eq!(cron.next(spring).unwrap(), ms("2025-03-09T07:30:00Z"));
        assert_eq!(
            open.next(ms("2025-03-09T06:30:00Z")).unwrap(),
            ms("2025-03-09T07:30:00Z")
        );

        let first = ms("2025-11-02T05:30:00Z");
        let second = ms("2025-11-02T06:30:00Z");
        for expression in ["FREQ=DAILY;BYHOUR=1;BYMINUTE=30", "30 1 * * *"] {
            let daily = Calendar::parse(expression, zone).unwrap();
            assert_eq!(daily.next(first - 1).unwrap(), first);
            assert_eq!(daily.latest(second).unwrap(), first);
            assert_eq!(daily.next(first).unwrap(), ms("2025-11-03T06:30:00Z"));
        }
        for expression in ["FREQ=HOURLY;BYMINUTE=30", "30 * * * SUN"] {
            let rule = Calendar::parse(expression, zone).unwrap();
            assert_eq!(rule.next(first - 1).unwrap(), first);
            assert_eq!(rule.next(first).unwrap(), second);
            assert_eq!(rule.latest(second).unwrap(), second);
        }
    }

    #[test]
    fn sparse_dates_named_fields_steps_and_weekly_rrules() {
        let zone = Some("UTC");
        let leap = Calendar::parse("0 0 29 FEB *", zone).unwrap();
        assert_eq!(
            leap.next(ms("2096-02-29T00:00Z")).unwrap(),
            ms("2104-02-29T00:00Z")
        );
        assert_eq!(
            leap.latest(ms("2104-02-28T23:59Z")).unwrap(),
            ms("2096-02-29T00:00Z")
        );
        let now = ms("2026-05-15T12:00Z");
        for (expr, next) in [
            ("0 9 */1 * MON", "2026-05-18T09:00Z"),
            ("0 9 1-31 * MON", "2026-05-16T09:00Z"),
            ("0 9 * * 7", "2026-05-17T09:00Z"),
            ("5/15 8-16/2 * MAY,SEP *", "2026-05-15T12:05Z"),
            (
                "FREQ=WEEKLY;BYDAY=TU,TH;BYHOUR=8;WKST=SU;BYSECOND=0;INTERVAL=1;",
                "2026-05-19T08:00Z",
            ),
        ] {
            assert_eq!(
                Calendar::parse(expr, zone).unwrap().next(now).unwrap(),
                ms(next),
                "{expr}"
            );
        }
        let k = Calendar::parse("FREQ=DAILY", Some("Asia/Kathmandu")).unwrap();
        assert_eq!(k.next(now).unwrap(), ms("2026-05-16T03:15Z"));
    }

    #[test]
    fn month_end_and_sparse_annual_rules_are_symmetric_in_both_directions() {
        let rule = Calendar::parse(
            "FREQ=MONTHLY;BYMONTHDAY=-1,31;BYHOUR=9,17;BYMINUTE=0,30",
            Some("Asia/Seoul"),
        )
        .unwrap();
        let leap = ms("2028-02-29T00:00Z");
        assert_eq!(rule.next(ms("2028-02-01T00:00Z")).unwrap(), leap);
        assert_eq!(rule.next(leap).unwrap(), ms("2028-02-29T00:30Z"));
        assert_eq!(
            rule.latest(ms("2028-03-10T00:00Z")).unwrap(),
            ms("2028-02-29T08:30Z")
        );
        let annual = Calendar::parse("FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=29", Some("UTC")).unwrap();
        assert_eq!(
            annual.next(ms("2096-03-01T00:00Z")).unwrap(),
            ms("2104-02-29T09:00Z")
        );
        let day31 = Calendar::parse("FREQ=MONTHLY;BYMONTHDAY=31", Some("UTC")).unwrap();
        assert_eq!(
            day31.next(ms("2026-01-31T09:00Z")).unwrap(),
            ms("2026-03-31T09:00Z")
        );
    }

    #[test]
    fn rejects_ignored_rrule_parts_unknown_zones_and_invalid_cron() {
        for expr in [
            "FREQ=MONTHLY",
            "FREQ=MONTHLY;BYMONTHDAY=0",
            "FREQ=MONTHLY;BYMONTHDAY=-32",
            "FREQ=YEARLY;BYMONTHDAY=1",
            "FREQ=YEARLY;BYMONTH=13;BYMONTHDAY=1",
            "FREQ=DAILY;BYHOUR=1-3",
            "FREQ=HOURLY;BYHOUR=9",
            "FREQ=DAILY;BYDAY=MO",
            "FREQ=WEEKLY",
            "FREQ=WEEKLY;BYDAY=WE;BYDAY=TH",
            "FREQ=DAILY;COUNT=1",
            "FREQ=DAILY;INTERVAL=2",
            "FREQ=DAILY;BYMINUTE=60",
            "RRULE:FREQ=DAILY",
            "0 */25 * * *",
            "*/90 * * * *",
            "0 0 * * */8",
            "* * 3-1 * *",
            "0 0 * FEB,SUN *",
            "*/0 * * * *",
            "*/1/2 * * * *",
            "* * * * * *",
        ] {
            assert!(Calendar::parse(expr, Some("UTC")).is_err(), "{expr}");
        }
        assert!(Calendar::parse("FREQ=DAILY", Some("Mars/Olympus")).is_err());
        assert!(
            Calendar::parse("0 0 31 FEB *", Some("UTC"))
                .unwrap()
                .next(ms("2026-01-01T00:00Z"))
                .is_err()
        );
    }
}
