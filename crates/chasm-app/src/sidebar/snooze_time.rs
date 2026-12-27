//! The time a snooze is typed as, such as `30m`, `thu 14` or `5 jan 10:00`:
//! what it means, and how the app words that.
//!
//! A text that could mean two times is refused rather than guessed at. No
//! date order is assumed, so `5.1.` and `1/5` are such texts, and `31.12.`,
//! which only one order can read, isn't.

use chrono::{
    DateTime, Datelike, Days, Duration, LocalResult, NaiveDate, NaiveTime, TimeZone, Timelike,
};

/// The hour a day named without a time means.
const MORNING: u32 = 9;

/// How many years ahead a date is looked for: 29 February can be eight
/// years off.
const YEARS: i32 = 8;

/// Why a text gives no time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unread {
    Unknown,
    /// It could be either of these, each worded so that it reads as one.
    Either(String, String),
    Past,
}

/// A text's day, before the time of day picks which one.
#[derive(Clone, Copy)]
enum Day {
    /// Today, or tomorrow once the time has passed.
    Next,
    Tomorrow,
    /// Days since Monday.
    Weekday(u32),
    Date {
        day: u32,
        month: u32,
    },
}

/// The time `text` means at `now`, in `now`'s time zone. It is always ahead.
///
/// A named day or date is the next one whose time is still ahead, today
/// included. A time the clocks skip is the first moment after the gap; one
/// they repeat is the first still ahead.
pub fn parse<Tz: TimeZone>(text: &str, now: &DateTime<Tz>) -> Result<DateTime<Tz>, Unread> {
    let text = text.to_lowercase().replace(',', " ");
    let words: Vec<&str> = text.split_whitespace().collect();
    if let Some((n, unit)) = span(&words) {
        return after(n, unit, now);
    }
    if let Some(time) = clock(&words, false) {
        // `14.10` is also how some write 14 October.
        if let Some((day, month)) = numbers(words[0], '.')
            && words.len() == 1
            && is_date(day, month)
        {
            let other = date_words(day, month);
            return Err(Unread::Either(time.format("%-H:%M").to_string(), other));
        }
        return next(Day::Next, time, now);
    }
    let (day, rest) = day(&words)?;
    let time = match rest {
        [] => NaiveTime::from_hms_opt(MORNING, 0, 0),
        rest => clock(rest, true),
    };
    next(day, time.ok_or(Unread::Unknown)?, now)
}

/// How the app words a time a snooze was typed as: its day in full, and
/// the year unless it is this one.
pub fn words<Tz: TimeZone>(at: &DateTime<Tz>, now: &DateTime<Tz>) -> String {
    let format = match at.year() == now.year() {
        true => "%A %-d %B, %-H:%M",
        false => "%A %-d %B %Y, %-H:%M",
    };
    at.naive_local().format(format).to_string()
}

#[derive(Clone, Copy)]
enum Unit {
    Minutes,
    Hours,
    Days,
}

/// `30m`, `2h` or `3d`, their units also in full.
fn span(words: &[&str]) -> Option<(u32, Unit)> {
    let (n, unit) = match *words {
        [text] => text.split_at(text.find(|c: char| !c.is_ascii_digit())?),
        [n, unit] => (n, unit),
        _ => return None,
    };
    let unit = match unit {
        "m" | "min" | "mins" | "minute" | "minutes" => Unit::Minutes,
        "h" | "hr" | "hrs" | "hour" | "hours" => Unit::Hours,
        "d" | "day" | "days" => Unit::Days,
        _ => return None,
    };
    Some((number(n, 5)?, unit))
}

fn after<Tz: TimeZone>(n: u32, unit: Unit, now: &DateTime<Tz>) -> Result<DateTime<Tz>, Unread> {
    if n == 0 {
        return Err(Unread::Past);
    }
    let at = match unit {
        Unit::Minutes => now.clone().checked_add_signed(Duration::minutes(n.into())),
        Unit::Hours => now.clone().checked_add_signed(Duration::hours(n.into())),
        // The same time of day, across a clock change too.
        Unit::Days => (now.date_naive().checked_add_days(Days::new(n.into())))
            .and_then(|date| moment(date, now.time(), now)),
    };
    at.ok_or(Unread::Unknown)
}

/// The day `words` start with, and the words after it.
fn day<'a, 'b>(words: &'a [&'b str]) -> Result<(Day, &'a [&'b str]), Unread> {
    let (first, rest) = words.split_first().ok_or(Unread::Unknown)?;
    let name = first.strip_suffix('.').unwrap_or(first);
    if name == "tomorrow" {
        return Ok((Day::Tomorrow, rest));
    }
    if let Some(weekday) = weekday(name) {
        return Ok((Day::Weekday(weekday), rest));
    }
    // `5 jan`, or `jan 5`.
    if let Some((second, rest)) = rest.split_first() {
        let second = second.strip_suffix('.').unwrap_or(second);
        let named = (number(name, 2).zip(month(second))).or(number(second, 2).zip(month(name)));
        if let Some((day, month)) = named {
            return match is_date(day, month) {
                true => Ok((Day::Date { day, month }, rest)),
                false => Err(Unread::Unknown),
            };
        }
    }
    let (a, b) = (numbers(name, '.').or_else(|| numbers(first, '/'))).ok_or(Unread::Unknown)?;
    let (day, month) = match (is_date(a, b), is_date(b, a)) {
        (true, true) if a != b => {
            return Err(Unread::Either(date_words(a, b), date_words(b, a)));
        }
        (true, _) => (a, b),
        (_, true) => (b, a),
        _ => return Err(Unread::Unknown),
    };
    Ok((Day::Date { day, month }, rest))
}

/// `14:00`, `14.00`, `2pm` or `2:30pm`, and, where `hour_alone`, `14`.
fn clock(words: &[&str], hour_alone: bool) -> Option<NaiveTime> {
    let (text, half) = match *words {
        [text] => match (text.strip_suffix("am"), text.strip_suffix("pm")) {
            (Some(text), _) => (text, Some(0)),
            (_, Some(text)) => (text, Some(12)),
            _ => (text, None),
        },
        [text, "am"] => (text, Some(0)),
        [text, "pm"] => (text, Some(12)),
        _ => return None,
    };
    let (hour, minute) = match text.split_once([':', '.']) {
        Some((hour, minute)) if minute.len() == 2 => (hour, number(minute, 2)?),
        Some(_) => return None,
        None if hour_alone || half.is_some() => (text, 0),
        None => return None,
    };
    let hour = match (number(hour, 2)?, half) {
        (hour, None) => hour,
        (hour @ 1..=12, Some(half)) => hour % 12 + half,
        _ => return None,
    };
    NaiveTime::from_hms_opt(hour, minute, 0)
}

/// A number of at most `digits` digits and nothing else.
fn number(text: &str, digits: usize) -> Option<u32> {
    let plain = text.len() <= digits && text.bytes().all(|b| b.is_ascii_digit());
    plain.then(|| text.parse().ok())?
}

/// The two numbers of `31.12` or `31/12`.
fn numbers(text: &str, between: char) -> Option<(u32, u32)> {
    let (a, b) = text.split_once(between)?;
    Some((number(a, 2)?, number(b, 2)?))
}

fn weekday(name: &str) -> Option<u32> {
    Some(match name {
        "mon" | "monday" => 0,
        "tue" | "tues" | "tuesday" => 1,
        "wed" | "wednesday" => 2,
        "thu" | "thur" | "thurs" | "thursday" => 3,
        "fri" | "friday" => 4,
        "sat" | "saturday" => 5,
        "sun" | "sunday" => 6,
        _ => return None,
    })
}

const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

fn month(name: &str) -> Option<u32> {
    let name = if name == "sept" { "sep" } else { name };
    let at = (MONTHS.iter()).position(|month| *month == name || month[..3] == *name)?;
    Some(at as u32 + 1)
}

/// Whether some year has that date.
fn is_date(day: u32, month: u32) -> bool {
    NaiveDate::from_ymd_opt(2000, month, day).is_some()
}

/// A date as it can be typed, `5 jan`.
fn date_words(day: u32, month: u32) -> String {
    format!("{day} {}", &MONTHS[month as usize - 1][..3])
}

/// The next `time` on `day` that is after `now`.
fn next<Tz: TimeZone>(
    day: Day,
    time: NaiveTime,
    now: &DateTime<Tz>,
) -> Result<DateTime<Tz>, Unread> {
    let today = now.date_naive();
    let on = |days: u32| today.checked_add_days(Days::new(days.into()));
    let dates: Vec<Option<NaiveDate>> = match day {
        Day::Next => vec![on(0), on(1)],
        Day::Tomorrow => vec![on(1)],
        Day::Weekday(weekday) => {
            let days = (weekday + 7 - today.weekday().num_days_from_monday()) % 7;
            vec![on(days), on(days + 7)]
        }
        Day::Date { day, month } => (0..=YEARS)
            .map(|years| NaiveDate::from_ymd_opt(today.year() + years, month, day))
            .collect(),
    };
    (dates.into_iter().flatten())
        .filter_map(|date| moment(date, time, now))
        .find(|at| at > now)
        .ok_or(Unread::Unknown)
}

/// When it is `time` on `date` in `now`'s time zone.
fn moment<Tz: TimeZone>(
    date: NaiveDate,
    time: NaiveTime,
    now: &DateTime<Tz>,
) -> Option<DateTime<Tz>> {
    let zone = now.timezone();
    let wall = date.and_time(time);
    match zone.from_local_datetime(&wall) {
        LocalResult::Single(at) => Some(at),
        LocalResult::Ambiguous(a, b) => {
            let (first, last) = if a < b { (a, b) } else { (b, a) };
            Some(if first > *now { first } else { last })
        }
        // Gaps start and end on whole minutes, and the longest, where a
        // zone moved across the date line, is a day.
        LocalResult::None => {
            let time = NaiveTime::from_hms_opt(time.hour(), time.minute(), 0)?;
            let wall = date.and_time(time);
            (1..=24 * 60).find_map(|n| {
                zone.from_local_datetime(&(wall + Duration::minutes(n)))
                    .earliest()
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::{FixedOffset, NaiveDateTime};

    use super::*;

    /// New York around its clock changes of 2026: 2:00 to 3:00 is skipped
    /// on 8 March, 1:00 to 2:00 repeated on 1 November.
    #[derive(Clone, Copy, Debug)]
    struct NewYork;

    fn hours_west(hours: i32) -> FixedOffset {
        FixedOffset::west_opt(hours * 3600).unwrap()
    }

    fn wall(text: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap()
    }

    impl TimeZone for NewYork {
        type Offset = FixedOffset;

        fn from_offset(_: &FixedOffset) -> Self {
            Self
        }

        fn offset_from_local_date(&self, date: &NaiveDate) -> LocalResult<FixedOffset> {
            self.offset_from_local_datetime(&date.and_time(NaiveTime::MIN))
        }

        fn offset_from_local_datetime(&self, at: &NaiveDateTime) -> LocalResult<FixedOffset> {
            let (standard, daylight) = (hours_west(5), hours_west(4));
            let within = |from: &str, to: &str| (wall(from)..wall(to)).contains(at);
            if within("2026-03-08 02:00", "2026-03-08 03:00") {
                LocalResult::None
            } else if within("2026-11-01 01:00", "2026-11-01 02:00") {
                LocalResult::Ambiguous(daylight, standard)
            } else if within("2026-03-08 03:00", "2026-11-01 01:00") {
                LocalResult::Single(daylight)
            } else {
                LocalResult::Single(standard)
            }
        }

        fn offset_from_utc_date(&self, date: &NaiveDate) -> FixedOffset {
            self.offset_from_utc_datetime(&date.and_time(NaiveTime::MIN))
        }

        fn offset_from_utc_datetime(&self, at: &NaiveDateTime) -> FixedOffset {
            match (wall("2026-03-08 07:00")..wall("2026-11-01 06:00")).contains(at) {
                true => hours_west(4),
                false => hours_west(5),
            }
        }
    }

    fn helsinki(text: &str) -> DateTime<FixedOffset> {
        let zone = FixedOffset::east_opt(2 * 3600).unwrap();
        zone.from_local_datetime(&wall(text)).unwrap()
    }

    fn read<Tz: TimeZone>(text: &str, now: &DateTime<Tz>) -> String {
        match parse(text, now) {
            Ok(at) => at.naive_local().format("%Y-%m-%d %H:%M").to_string(),
            Err(Unread::Unknown) => "unknown".into(),
            Err(Unread::Past) => "past".into(),
            Err(Unread::Either(a, b)) => format!("{a} or {b}"),
        }
    }

    #[test]
    fn what_can_be_typed() {
        // A Tuesday.
        let now = helsinki("2026-12-29 10:20");
        for (text, means) in [
            ("30m", "2026-12-29 10:50"),
            ("30 min", "2026-12-29 10:50"),
            ("2h", "2026-12-29 12:20"),
            ("2 h", "2026-12-29 12:20"),
            ("  2  Hours ", "2026-12-29 12:20"),
            ("3d", "2027-01-01 10:20"),
            ("1 day", "2026-12-30 10:20"),
            ("0m", "past"),
            ("14:00", "2026-12-29 14:00"),
            ("14.00", "2026-12-29 14:00"),
            ("9.30", "2026-12-30 09:30"),
            ("9:00", "2026-12-30 09:00"),
            ("10:20", "2026-12-30 10:20"),
            ("0:00", "2026-12-30 00:00"),
            ("2pm", "2026-12-29 14:00"),
            ("2 PM", "2026-12-29 14:00"),
            ("2:30pm", "2026-12-29 14:30"),
            ("12am", "2026-12-30 00:00"),
            ("12pm", "2026-12-29 12:00"),
            ("tomorrow", "2026-12-30 09:00"),
            ("tomorrow 14", "2026-12-30 14:00"),
            ("Tomorrow 2pm", "2026-12-30 14:00"),
            ("thu", "2026-12-31 09:00"),
            ("thu 14", "2026-12-31 14:00"),
            ("Thu 14.00", "2026-12-31 14:00"),
            ("thu, 14:10", "2026-12-31 14:10"),
            ("thu 14.10", "2026-12-31 14:10"),
            ("THURSDAY  2 pm", "2026-12-31 14:00"),
            ("mon", "2027-01-04 09:00"),
            ("5 jan", "2027-01-05 09:00"),
            ("5 jan 10:00", "2027-01-05 10:00"),
            ("5. January 10", "2027-01-05 10:00"),
            ("jan 5", "2027-01-05 09:00"),
            ("31 dec", "2026-12-31 09:00"),
            ("28 dec", "2027-12-28 09:00"),
            ("31.12.", "2026-12-31 09:00"),
            ("31.12", "2026-12-31 09:00"),
            ("31.12. 14.00", "2026-12-31 14:00"),
            ("31/12", "2026-12-31 09:00"),
            ("12/31", "2026-12-31 09:00"),
            ("5.5.", "2027-05-05 09:00"),
        ] {
            assert_eq!(read(text, &now), means, "{text}");
        }
    }

    #[test]
    fn what_could_mean_two_times_is_not_guessed_at() {
        let now = helsinki("2026-12-29 10:20");
        for (text, means) in [
            ("5.1.", "5 jan or 1 may"),
            ("5.1", "5 jan or 1 may"),
            ("1/5", "1 may or 5 jan"),
            ("5.1. 14:00", "5 jan or 1 may"),
            ("14.10", "14:10 or 14 oct"),
        ] {
            assert_eq!(read(text, &now), means, "{text}");
        }
        // Either way out can be typed.
        for text in ["5 jan", "1 may", "14:10", "14 oct"] {
            assert!(parse(text, &now).is_ok(), "{text}");
        }
    }

    #[test]
    fn anything_else_is_not_understood() {
        let now = helsinki("2026-12-29 10:20");
        for text in [
            "",
            " ",
            "14",
            "m",
            "-5m",
            "99999999m",
            "24:00",
            "14:60",
            "14:0",
            "14:000",
            "13pm",
            "0pm",
            "pm",
            "tom",
            "tomorrow x",
            "thu 25",
            "thu 14 15",
            "thu 1 4",
            "1 4:00",
            "2 30m",
            "1,5h",
            "next week",
            "30 feb",
            "32 dec",
            "5 foo",
            "0 jan",
            "jan",
            "13/13",
            "5/",
            ".",
            "1.",
            "/",
            "5 jan 2028",
            "٣m",
            "é",
            "ß jan",
        ] {
            assert_eq!(read(text, &now), "unknown", "{text:?}");
        }
    }

    #[test]
    fn todays_own_weekday_and_date_are_today_until_their_time_has_passed() {
        let now = helsinki("2026-12-31 10:20");
        for (text, means) in [
            ("thu 14", "2026-12-31 14:00"),
            ("thu", "2027-01-07 09:00"),
            ("thu 10:20", "2027-01-07 10:20"),
            ("31 dec 14", "2026-12-31 14:00"),
            ("31 dec", "2027-12-31 09:00"),
            // And the turn of the year.
            ("tomorrow", "2027-01-01 09:00"),
            ("8:00", "2027-01-01 08:00"),
            ("1 jan", "2027-01-01 09:00"),
            ("14h", "2027-01-01 00:20"),
        ] {
            assert_eq!(read(text, &now), means, "{text}");
        }
    }

    #[test]
    fn the_29th_of_february_waits_for_a_year_that_has_it() {
        for (now, means) in [
            ("2026-12-29 10:20", "2028-02-29 09:00"),
            ("2028-02-29 08:00", "2028-02-29 09:00"),
            ("2028-02-29 10:00", "2032-02-29 09:00"),
            ("2096-03-01 10:00", "2104-02-29 09:00"),
        ] {
            assert_eq!(read("29 feb", &helsinki(now)), means, "{now}");
        }
        assert_eq!(
            read("1d", &helsinki("2028-02-28 10:00")),
            "2028-02-29 10:00"
        );
    }

    #[test]
    fn a_time_the_clocks_skip_is_the_first_after_the_gap() {
        let at = |text: &str| NewYork.from_local_datetime(&wall(text)).earliest().unwrap();
        for (now, text, means) in [
            ("2026-03-07 12:00", "2:30", "2026-03-08 03:00"),
            ("2026-03-08 00:30", "2:30", "2026-03-08 03:00"),
            ("2026-03-08 05:00", "2:30", "2026-03-09 02:30"),
            ("2026-03-07 02:30", "1d", "2026-03-08 03:00"),
            // Days keep the time of day, hours are as long as ever.
            ("2026-03-07 12:00", "1d", "2026-03-08 12:00"),
            ("2026-03-07 12:00", "24h", "2026-03-08 13:00"),
            ("2026-03-07 12:00", "sun", "2026-03-08 09:00"),
        ] {
            assert_eq!(read(text, &at(now)), means, "{text} at {now}");
        }
    }

    #[test]
    fn a_time_the_clocks_repeat_is_the_first_still_ahead() {
        let zone = NewYork;
        let twice = zone.from_local_datetime(&wall("2026-11-01 01:30"));
        let (first, last) = (twice.earliest().unwrap(), twice.latest().unwrap());
        assert_eq!(last - first, Duration::hours(1));
        let minutes = |n| Duration::minutes(n);
        assert_eq!(parse("1:30", &(first - minutes(10))), Ok(first));
        assert_eq!(parse("1:30", &(first + minutes(10))), Ok(last));
        let day_on = parse("1:30", &(last + minutes(10))).unwrap();
        assert_eq!(day_on.naive_local(), wall("2026-11-02 01:30"));
    }

    #[test]
    fn its_words_name_the_year_only_when_it_is_another() {
        let now = helsinki("2026-12-29 10:20");
        let words = |text| words(&parse(text, &now).unwrap(), &now);
        assert_eq!(words("thu 14"), "Thursday 31 December, 14:00");
        assert_eq!(words("5 jan"), "Tuesday 5 January 2027, 9:00");
    }
}
