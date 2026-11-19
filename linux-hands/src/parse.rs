//! Pure parsers for the text that desktop tools print, and for the times and
//! durations people say. No I/O here, so all of it is unit-tested directly.

use chrono::{Duration as ChronoDuration, NaiveDate, NaiveDateTime, NaiveTime};

/// `wpctl get-volume` prints `Volume: 0.64` or `Volume: 0.64 [MUTED]`.
/// Returns (percent, muted).
#[must_use]
pub fn wpctl_volume(s: &str) -> Option<(u32, bool)> {
    let rest = s.trim().strip_prefix("Volume:")?.trim();
    let num = rest.split_whitespace().next()?;
    let v: f64 = num.parse().ok()?;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let pct = (v * 100.0).round().max(0.0) as u32;
    Some((pct, rest.contains("[MUTED]")))
}

/// `brightnessctl -m` prints `intel_backlight,backlight,120000,100%,120000`.
#[must_use]
pub fn brightnessctl_percent(s: &str) -> Option<u32> {
    let line = s.lines().next()?;
    let field = line.split(',').nth(3)?;
    field.trim().trim_end_matches('%').parse().ok()
}

/// Split one line of `nmcli -t` output. Fields are `:`-separated, and a literal
/// `:` or `\` inside a value is escaped with a backslash.
#[must_use]
pub fn nmcli_fields(line: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(n) = chars.next() {
                    out.last_mut().unwrap().push(n);
                }
            }
            ':' => out.push(String::new()),
            _ => out.last_mut().unwrap().push(c),
        }
    }
    out
}

/// One Wi-Fi network from `nmcli -t -f IN-USE,SSID,SIGNAL,SECURITY dev wifi`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiNetwork {
    pub in_use: bool,
    pub ssid: String,
    pub signal: u32,
    pub secured: bool,
}

/// Parse the scan list, dropping hidden networks and keeping the strongest
/// entry per SSID (one network often shows up once per access point/band).
#[must_use]
pub fn nmcli_wifi_list(s: &str) -> Vec<WifiNetwork> {
    let mut nets: Vec<WifiNetwork> = Vec::new();
    for line in s.lines().filter(|l| !l.trim().is_empty()) {
        let f = nmcli_fields(line);
        if f.len() < 4 || f[1].is_empty() {
            continue;
        }
        let net = WifiNetwork {
            in_use: f[0].trim() == "*",
            ssid: f[1].clone(),
            signal: f[2].trim().parse().unwrap_or(0),
            secured: !f[3].trim().is_empty() && f[3].trim() != "--",
        };
        match nets.iter_mut().find(|n| n.ssid == net.ssid) {
            Some(existing) => {
                existing.in_use |= net.in_use;
                existing.signal = existing.signal.max(net.signal);
            }
            None => nets.push(net),
        }
    }
    nets.sort_by(|a, b| b.in_use.cmp(&a.in_use).then(b.signal.cmp(&a.signal)));
    nets
}

/// `bluetoothctl devices Paired` prints `Device AA:BB:CC:DD:EE:FF Name with spaces`.
#[must_use]
pub fn bluetooth_devices(s: &str) -> Vec<(String, String)> {
    s.lines()
        .filter_map(|l| {
            let rest = l.trim().strip_prefix("Device ")?;
            let (mac, name) = rest.split_once(' ')?;
            let looks_like_mac = mac.len() == 17 && mac.split(':').count() == 6;
            looks_like_mac.then(|| (mac.to_owned(), name.trim().to_owned()))
        })
        .collect()
}

/// Pull `key: value` pairs out of `upower -i` (or `bluetoothctl show`) output.
#[must_use]
pub fn colon_value<'a>(s: &'a str, key: &str) -> Option<&'a str> {
    s.lines().find_map(|l| {
        let (k, v) = l.trim().split_once(':')?;
        (k.trim().eq_ignore_ascii_case(key)).then(|| v.trim())
    })
}

/// Words a person uses for small numbers in a spoken duration.
fn word_number(w: &str) -> Option<f64> {
    Some(match w {
        "a" | "an" | "one" => 1.0,
        "two" => 2.0,
        "three" => 3.0,
        "four" => 4.0,
        "five" => 5.0,
        "six" => 6.0,
        "seven" => 7.0,
        "eight" => 8.0,
        "nine" => 9.0,
        "ten" => 10.0,
        "fifteen" => 15.0,
        "twenty" => 20.0,
        "thirty" => 30.0,
        "forty" | "fourty" => 40.0,
        "fifty" => 50.0,
        "sixty" => 60.0,
        "half" => 0.5,
        _ => return None,
    })
}

fn unit_seconds(w: &str) -> Option<f64> {
    Some(match w {
        "s" | "sec" | "secs" | "second" | "seconds" => 1.0,
        "m" | "min" | "mins" | "minute" | "minutes" => 60.0,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3600.0,
        "d" | "day" | "days" => 86_400.0,
        _ => return None,
    })
}

/// Longest timer or reminder accepted, so a mis-heard number cannot schedule
/// something a year out.
pub const MAX_DELAY_SECS: u64 = 30 * 86_400;

/// Parse a spoken or typed duration: `10 minutes`, `10min`, `1h 30m`,
/// `an hour and a half`, `half an hour`, `90 seconds`, `1.5 hours`.
pub fn duration(input: &str) -> Result<u64, String> {
    let lower = input.trim().to_lowercase();
    // Split "10min" into "10 min", and drop filler words and punctuation.
    let mut spaced = String::new();
    let mut prev: Option<char> = None;
    for c in lower.chars() {
        if let Some(p) = prev {
            let boundary = (p.is_ascii_digit() && c.is_alphabetic())
                || (p.is_alphabetic() && c.is_ascii_digit());
            if boundary {
                spaced.push(' ');
            }
        }
        spaced.push(if c == ',' { ' ' } else { c });
        prev = Some(c);
    }
    let tokens: Vec<&str> = spaced
        .split_whitespace()
        .filter(|t| !matches!(*t, "and" | "for" | "in"))
        .collect();
    if tokens.is_empty() {
        return Err("no duration given".into());
    }
    let mut total = 0.0;
    let mut i = 0;
    let mut last_unit: Option<f64> = None;
    while i < tokens.len() {
        let t = tokens[i];
        // "and a half" / "and half" after a unit: half of that unit.
        let half_at = if matches!(t, "a" | "an") { i + 1 } else { i };
        if let Some(unit) = last_unit
            && tokens.get(half_at) == Some(&"half")
            && tokens
                .get(half_at + 1)
                .is_none_or(|n| unit_seconds(n).is_none() && !matches!(*n, "a" | "an"))
        {
            total += 0.5 * unit;
            i = half_at + 1;
            continue;
        }
        let n = t
            .parse::<f64>()
            .ok()
            .or_else(|| word_number(t))
            .ok_or_else(|| format!("did not understand '{t}' in '{input}'"))?;
        // "half an hour": skip the article.
        let mut j = i + 1;
        if tokens.get(j).is_some_and(|w| matches!(*w, "a" | "an")) && n == 0.5 {
            j += 1;
        }
        let unit = tokens
            .get(j)
            .and_then(|w| unit_seconds(w))
            .ok_or_else(|| format!("'{input}' needs a unit such as minutes or hours"))?;
        total += n * unit;
        last_unit = Some(unit);
        i = j + 1;
    }
    if !total.is_finite() || total < 1.0 {
        return Err(format!("'{input}' is too short"));
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let secs = total.round() as u64;
    if secs > MAX_DELAY_SECS {
        return Err(format!("'{input}' is longer than 30 days"));
    }
    Ok(secs)
}

/// Parse a clock time: `17:30`, `5:30 pm`, `5pm`, `9 am`, `noon`, `midnight`.
fn clock(s: &str) -> Option<NaiveTime> {
    let s = s.trim().to_lowercase().replace('.', "");
    match s.as_str() {
        "noon" | "midday" => return NaiveTime::from_hms_opt(12, 0, 0),
        "midnight" => return NaiveTime::from_hms_opt(0, 0, 0),
        _ => {}
    }
    let (body, meridiem) = if let Some(b) = s.strip_suffix("am") {
        (b.trim(), Some(false))
    } else if let Some(b) = s.strip_suffix("pm") {
        (b.trim(), Some(true))
    } else {
        (s.as_str(), None)
    };
    let (h, m) = match body.split_once(':') {
        Some((h, m)) => (h.trim().parse::<u32>().ok()?, m.trim().parse::<u32>().ok()?),
        None => (body.parse::<u32>().ok()?, 0),
    };
    let h = match meridiem {
        Some(pm) => {
            if !(1..=12).contains(&h) {
                return None;
            }
            match (h, pm) {
                (12, false) => 0,
                (12, true) => 12,
                (h, true) => h + 12,
                (h, false) => h,
            }
        }
        None => h,
    };
    NaiveTime::from_hms_opt(h, m, 0)
}

/// Parse when a reminder should fire, relative to `now` (local time):
/// `17:30`, `5:30 pm`, `tomorrow 9am`, `2026-11-20 09:00`.
/// A bare clock time that has already passed today means tomorrow.
pub fn when(input: &str, now: NaiveDateTime) -> Result<NaiveDateTime, String> {
    let s = input.trim().to_lowercase();
    let s = s.strip_prefix("at ").unwrap_or(&s).trim().to_owned();
    if let Ok(dt) = NaiveDateTime::parse_from_str(&s, "%Y-%m-%d %H:%M") {
        return future(dt, now, input);
    }
    if let Some((date, time)) = s.split_once(' ')
        && let Ok(d) = NaiveDate::parse_from_str(date, "%Y-%m-%d")
    {
        let t = clock(time).ok_or_else(|| format!("did not understand the time in '{input}'"))?;
        return future(d.and_time(t), now, input);
    }
    for (word, days) in [("tomorrow", 1), ("today", 0)] {
        let rest = s
            .strip_prefix(word)
            .map(str::trim)
            .or_else(|| s.strip_suffix(word).map(str::trim));
        if let Some(rest) = rest {
            let rest = rest.strip_prefix("at ").unwrap_or(rest);
            let t =
                clock(rest).ok_or_else(|| format!("did not understand the time in '{input}'"))?;
            let dt = (now.date() + ChronoDuration::days(days)).and_time(t);
            return future(dt, now, input);
        }
    }
    let t = clock(&s).ok_or_else(|| {
        format!("did not understand the time '{input}'; say it like 17:30 or 5:30 pm")
    })?;
    let mut dt = now.date().and_time(t);
    if dt <= now {
        dt += ChronoDuration::days(1);
    }
    Ok(dt)
}

fn future(dt: NaiveDateTime, now: NaiveDateTime, input: &str) -> Result<NaiveDateTime, String> {
    if dt <= now {
        return Err(format!("'{input}' is in the past"));
    }
    if (dt - now).num_seconds() > i64::try_from(MAX_DELAY_SECS).unwrap_or(i64::MAX) {
        return Err(format!("'{input}' is more than 30 days away"));
    }
    Ok(dt)
}

/// Say a number of seconds the way a person would.
#[must_use]
pub fn human_duration(secs: u64) -> String {
    let (d, h, m, s) = (
        secs / 86_400,
        secs % 86_400 / 3600,
        secs % 3600 / 60,
        secs % 60,
    );
    let mut parts = Vec::new();
    for (n, unit) in [(d, "day"), (h, "hour"), (m, "minute"), (s, "second")] {
        if n > 0 {
            parts.push(format!("{n} {unit}{}", if n == 1 { "" } else { "s" }));
        }
    }
    if parts.is_empty() {
        "0 seconds".into()
    } else {
        parts.join(" ")
    }
}

/// WMO weather interpretation codes, as used by Open-Meteo.
#[must_use]
pub fn weather_code(code: i64) -> &'static str {
    match code {
        0 => "clear sky",
        1 => "mainly clear",
        2 => "partly cloudy",
        3 => "overcast",
        45 | 48 => "fog",
        51 | 53 | 55 => "drizzle",
        56 | 57 => "freezing drizzle",
        61 => "light rain",
        63 => "rain",
        65 => "heavy rain",
        66 | 67 => "freezing rain",
        71 | 73 | 75 | 77 => "snow",
        80 | 81 => "rain showers",
        82 => "violent rain showers",
        85 | 86 => "snow showers",
        95 => "thunderstorm",
        96 | 99 => "thunderstorm with hail",
        _ => "unknown conditions",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap()
    }

    #[test]
    fn volume_from_real_wpctl_output() {
        assert_eq!(wpctl_volume("Volume: 0.64\n"), Some((64, false)));
        assert_eq!(wpctl_volume("Volume: 1.00 [MUTED]"), Some((100, true)));
        assert_eq!(wpctl_volume("Volume: 0.005"), Some((1, false)));
        assert_eq!(wpctl_volume("garbage"), None);
    }

    #[test]
    fn brightness_from_real_brightnessctl_output() {
        assert_eq!(
            brightnessctl_percent("intel_backlight,backlight,120000,100%,120000\n"),
            Some(100)
        );
        assert_eq!(
            brightnessctl_percent("acpi_video0,backlight,3,30%,10"),
            Some(30)
        );
        assert_eq!(brightnessctl_percent(""), None);
    }

    #[test]
    fn nmcli_handles_escaped_colons_and_backslashes() {
        assert_eq!(
            nmcli_fields("*:Cafe\\:Guest:72:WPA2"),
            vec!["*", "Cafe:Guest", "72", "WPA2"]
        );
        assert_eq!(nmcli_fields("a\\\\b:c"), vec!["a\\b", "c"]);
        assert_eq!(nmcli_fields(":::"), vec!["", "", "", ""]);
    }

    #[test]
    fn wifi_list_dedupes_drops_hidden_and_puts_current_first() {
        let raw = " :Neighbour:80:WPA2\n*:Shimie:55:WPA2\n :Shimie:60:WPA2\n ::90:WPA2\n :Open Cafe:40:\n";
        let nets = nmcli_wifi_list(raw);
        assert_eq!(nets.len(), 3);
        assert_eq!(
            nets[0],
            WifiNetwork {
                in_use: true,
                ssid: "Shimie".into(),
                signal: 60,
                secured: true
            }
        );
        assert_eq!(nets[1].ssid, "Neighbour");
        assert!(!nets[2].secured);
    }

    #[test]
    fn bluetooth_devices_parse_names_with_spaces() {
        let raw =
            "Device 41:42:43:44:45:46 boAt Rockerz 450\nDevice nonsense\nController 00:11 x\n";
        assert_eq!(
            bluetooth_devices(raw),
            vec![("41:42:43:44:45:46".into(), "boAt Rockerz 450".into())]
        );
    }

    #[test]
    fn upower_key_values() {
        let raw = "  native-path:          BAT0\n    state:               discharging\n    percentage:          87%\n";
        assert_eq!(colon_value(raw, "percentage"), Some("87%"));
        assert_eq!(colon_value(raw, "State"), Some("discharging"));
        assert_eq!(colon_value(raw, "missing"), None);
    }

    #[test]
    fn spoken_durations() {
        assert_eq!(duration("10 minutes"), Ok(600));
        assert_eq!(duration("10min"), Ok(600));
        assert_eq!(duration("1h 30m"), Ok(5400));
        assert_eq!(duration("1 hour and 30 minutes"), Ok(5400));
        assert_eq!(duration("an hour and a half"), Ok(5400));
        assert_eq!(duration("half an hour"), Ok(1800));
        assert_eq!(duration("90 seconds"), Ok(90));
        assert_eq!(duration("1.5 hours"), Ok(5400));
        assert_eq!(duration("five minutes"), Ok(300));
        assert_eq!(duration("2 days"), Ok(172_800));
        assert!(duration("ten").is_err());
        assert!(duration("banana").is_err());
        assert!(duration("").is_err());
        assert!(duration("0 seconds").is_err());
        assert!(duration("400 days").is_err());
    }

    #[test]
    fn spoken_clock_times() {
        let now = at("2026-11-19 22:30");
        assert_eq!(when("23:00", now), Ok(at("2026-11-19 23:00")));
        assert_eq!(
            when("9:00", now),
            Ok(at("2026-11-20 09:00")),
            "passed today means tomorrow"
        );
        assert_eq!(when("5:30 pm", now), Ok(at("2026-11-20 17:30")));
        assert_eq!(when("5pm", now), Ok(at("2026-11-20 17:00")));
        assert_eq!(when("12 am", now), Ok(at("2026-11-20 00:00")));
        assert_eq!(when("12 pm", now), Ok(at("2026-11-20 12:00")));
        assert_eq!(when("tomorrow 9am", now), Ok(at("2026-11-20 09:00")));
        assert_eq!(
            when("tomorrow at 7:15 a.m.", now),
            Ok(at("2026-11-20 07:15"))
        );
        assert_eq!(when("at noon", now), Ok(at("2026-11-20 12:00")));
        assert_eq!(when("2026-11-21 08:05", now), Ok(at("2026-11-21 08:05")));
        assert_eq!(when("2026-11-21 8am", now), Ok(at("2026-11-21 08:00")));
        assert!(
            when("today 9am", now).is_err(),
            "explicit today in the past is refused"
        );
        assert!(when("2025-01-01 09:00", now).is_err());
        assert!(
            when("2027-06-01 09:00", now).is_err(),
            "more than 30 days out"
        );
        assert!(when("13 pm", now).is_err());
        assert!(when("25:00", now).is_err());
        assert!(when("whenever", now).is_err());
    }

    #[test]
    fn human_durations() {
        assert_eq!(human_duration(5400), "1 hour 30 minutes");
        assert_eq!(human_duration(61), "1 minute 1 second");
        assert_eq!(human_duration(0), "0 seconds");
    }

    #[test]
    fn weather_codes() {
        assert_eq!(weather_code(3), "overcast");
        assert_eq!(weather_code(95), "thunderstorm");
        assert_eq!(weather_code(1234), "unknown conditions");
    }
}
