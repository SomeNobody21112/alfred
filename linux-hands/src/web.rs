//! Free, keyless web lookups: weather from Open-Meteo, short encyclopedia
//! answers from Wikipedia, and news headlines from Google News's RSS. Only the
//! place, topic or search the user asked about is sent. Fetching and formatting are split so formatting is tested offline.

use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use serde_json::Value;

use crate::parse::weather_code;

const TIMEOUT: Duration = Duration::from_secs(8);
/// Wikipedia asks API clients to identify themselves; deliberately generic,
/// so nothing about the user or their repositories is sent.
const USER_AGENT: &str = concat!(
    "linux-hands/",
    env!("CARGO_PKG_VERSION"),
    " (personal voice assistant)"
);

fn client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(TIMEOUT)
        .build()
        .context("building HTTP client")
}

async fn get_json(url: &str, query: &[(&str, &str)]) -> Result<Value> {
    let resp = client()?
        .get(url)
        .query(query)
        .send()
        .await
        .with_context(|| format!("could not reach {url}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(anyhow!("{url} answered {status}"));
    }
    resp.json().await.context("reading the reply")
}

/// Current conditions plus today and tomorrow, as one spoken paragraph.
pub async fn weather(place: &str) -> Result<String> {
    let geo = get_json(
        "https://geocoding-api.open-meteo.com/v1/search",
        &[
            ("name", place),
            ("count", "1"),
            ("language", "en"),
            ("format", "json"),
        ],
    )
    .await?;
    let hit = geo["results"]
        .get(0)
        .ok_or_else(|| anyhow!("I could not find a place called '{place}'"))?;
    let (lat, lon) = (hit["latitude"].to_string(), hit["longitude"].to_string());
    let forecast = get_json(
        "https://api.open-meteo.com/v1/forecast",
        &[
            ("latitude", lat.as_str()),
            ("longitude", lon.as_str()),
            ("current", "temperature_2m,apparent_temperature,relative_humidity_2m,weather_code,wind_speed_10m"),
            ("daily", "temperature_2m_max,temperature_2m_min,precipitation_probability_max,weather_code"),
            ("forecast_days", "2"),
            ("timezone", "auto"),
        ],
    )
    .await?;
    format_weather(hit, &forecast)
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64()
}

/// Format an Open-Meteo geocoding hit and forecast into one short paragraph.
pub fn format_weather(place: &Value, f: &Value) -> Result<String> {
    let name = place["name"].as_str().unwrap_or("there");
    let region = place["admin1"]
        .as_str()
        .or_else(|| place["country"].as_str());
    let label = region.map_or_else(|| name.to_owned(), |r| format!("{name}, {r}"));
    let c = &f["current"];
    let temp =
        num(&c["temperature_2m"]).ok_or_else(|| anyhow!("the forecast had no temperature"))?;
    let mut s = format!("{label}: {temp:.0}°C");
    if let Some(feels) = num(&c["apparent_temperature"])
        && (feels - temp).abs() >= 2.0
    {
        s += &format!(" (feels like {feels:.0}°C)");
    }
    if let Some(code) = c["weather_code"].as_i64() {
        s += &format!(", {}", weather_code(code));
    }
    if let Some(h) = num(&c["relative_humidity_2m"]) {
        s += &format!(", humidity {h:.0}%");
    }
    if let Some(w) = num(&c["wind_speed_10m"]) {
        s += &format!(", wind {w:.0} km/h");
    }
    s.push('.');
    let d = &f["daily"];
    for (i, day) in ["Today", "Tomorrow"].iter().enumerate() {
        let (Some(lo), Some(hi)) = (
            num(&d["temperature_2m_min"][i]),
            num(&d["temperature_2m_max"][i]),
        ) else {
            continue;
        };
        s += &format!(" {day} {lo:.0} to {hi:.0}°C");
        if let Some(code) = d["weather_code"][i].as_i64() {
            s += &format!(", {}", weather_code(code));
        }
        if let Some(p) = num(&d["precipitation_probability_max"][i]) {
            s += &format!(", {p:.0}% chance of rain");
        }
        s.push('.');
    }
    Ok(s)
}

/// A Wikipedia language code is 2–3 lowercase letters (en, ta, hi…).
#[must_use]
pub fn valid_lang(lang: &str) -> bool {
    (2..=3).contains(&lang.len()) && lang.chars().all(|c| c.is_ascii_lowercase())
}

/// The lead of the best-matching Wikipedia article, in the given language.
pub async fn lookup(topic: &str, lang: &str) -> Result<String> {
    if !valid_lang(lang) {
        return Err(anyhow!("'{lang}' is not a Wikipedia language code"));
    }
    let (lang, title) = match search(topic, lang).await? {
        Some(t) => (lang, t),
        // People say "Chennai", not "சென்னை": find the English article and
        // follow its interlanguage link, or settle for English.
        None if lang != "en" => {
            let en = search(topic, "en")
                .await?
                .ok_or_else(|| anyhow!("Wikipedia has no article about '{topic}'"))?;
            match translated_title(&en, lang).await? {
                Some(t) => (lang, t),
                None => ("en", en),
            }
        }
        None => return Err(anyhow!("Wikipedia has no article about '{topic}'")),
    };
    let base = format!("https://{lang}.wikipedia.org");
    let mut url = reqwest::Url::parse(&format!("{base}/api/rest_v1/page/summary/"))?;
    // Push the title as one path segment so a '/' or '?' in it is escaped, not interpreted.
    url.path_segments_mut()
        .map_err(|()| anyhow!("bad base URL"))?
        .pop_if_empty()
        .push(&title.replace(' ', "_"));
    let summary = get_json(url.as_str(), &[]).await?;
    format_summary(&summary)
}

/// The title of the best-matching article in one language's Wikipedia.
async fn search(topic: &str, lang: &str) -> Result<Option<String>> {
    let found = get_json(
        &format!("https://{lang}.wikipedia.org/w/api.php"),
        &[
            ("action", "opensearch"),
            ("search", topic),
            ("limit", "1"),
            ("namespace", "0"),
            ("format", "json"),
        ],
    )
    .await?;
    Ok(found[1][0].as_str().map(str::to_owned))
}

/// The same article's title in another language, via English Wikipedia's langlinks.
async fn translated_title(en_title: &str, lang: &str) -> Result<Option<String>> {
    let r = get_json(
        "https://en.wikipedia.org/w/api.php",
        &[
            ("action", "query"),
            ("titles", en_title),
            ("prop", "langlinks"),
            ("lllang", lang),
            ("redirects", "1"),
            ("format", "json"),
            ("formatversion", "2"),
        ],
    )
    .await?;
    Ok(langlink(&r))
}

fn langlink(r: &Value) -> Option<String> {
    r["query"]["pages"][0]["langlinks"][0]["title"]
        .as_str()
        .map(str::to_owned)
}

/// Keep the lead short enough to speak: whole sentences, at most ~600 chars.
pub fn format_summary(summary: &Value) -> Result<String> {
    if summary["type"].as_str() == Some("disambiguation") {
        let title = summary["title"].as_str().unwrap_or("That");
        return Err(anyhow!(
            "'{title}' could mean several things; ask about something more specific"
        ));
    }
    let extract = summary["extract"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| anyhow!("that article has no summary"))?;
    let title = summary["title"].as_str().unwrap_or_default();
    let mut out = String::new();
    for sentence in extract.split_inclusive(". ") {
        if !out.is_empty() && out.len() + sentence.len() > 600 {
            break;
        }
        out.push_str(sentence);
    }
    let out = out.trim();
    Ok(if title.is_empty() {
        out.to_owned()
    } else {
        format!("{title}: {out} (Source: Wikipedia)")
    })
}

/// Top stories, or the newest stories matching `query`, from Google News's RSS.
/// Its terms allow personal feed readers, which this is; a product would need a
/// licensed news API instead.
/// shortcut: India English edition only; take the edition from config if Alfred
/// ever runs elsewhere.
pub async fn news(query: Option<&str>) -> Result<String> {
    const EDITION: [(&str, &str); 3] = [("hl", "en-IN"), ("gl", "IN"), ("ceid", "IN:en")];
    let (url, heading) = match query {
        Some(q) => (
            "https://news.google.com/rss/search",
            format!("Latest on {q}"),
        ),
        None => ("https://news.google.com/rss", "Top stories".to_owned()),
    };
    let mut params: Vec<(&str, &str)> = EDITION.to_vec();
    if let Some(q) = query {
        params.push(("q", q));
    }
    let resp = client()?
        .get(url)
        .query(&params)
        .send()
        .await
        .context("could not reach Google News")?;
    let status = resp.status();
    if !status.is_success() {
        return Err(anyhow!("Google News answered {status}"));
    }
    format_news(
        &resp.text().await.context("reading the news feed")?,
        &heading,
        6,
    )
}

/// The first `n` headlines of an RSS feed as one numbered paragraph.
pub fn format_news(xml: &str, heading: &str, n: usize) -> Result<String> {
    let titles: Vec<String> = xml
        .split("<item>")
        .skip(1)
        .filter_map(|item| {
            let start = item.find("<title>")? + "<title>".len();
            let end = start + item[start..].find("</title>")?;
            let t = unescape_xml(
                item[start..end]
                    .trim_start_matches("<![CDATA[")
                    .trim_end_matches("]]>"),
            );
            (!t.trim().is_empty()).then(|| t.trim().to_owned())
        })
        .take(n)
        .collect();
    if titles.is_empty() {
        return Err(anyhow!("No news found for that."));
    }
    let list: Vec<String> = titles
        .iter()
        .enumerate()
        .map(|(i, t)| format!("{}. {t}", i + 1))
        .collect();
    Ok(format!("{heading}: {}", list.join(" ")))
}

fn unescape_xml(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&") // last, so "&amp;lt;" stays "&lt;"
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn news_lists_headlines_and_unescapes() {
        let xml = "<rss><channel><title>Top stories - Google News</title>\
            <item><title>India beat Australia by 5 wickets - ESPNcricinfo</title><link>x</link></item>\
            <item><title>Tom &amp; Jerry&#39;s &quot;return&quot; - Variety</title></item>\
            <item><title><![CDATA[Rain in Chennai - The Hindu]]></title></item>\
            <item><title>   </title></item></channel></rss>";
        let out = format_news(xml, "Top stories", 6).unwrap();
        assert_eq!(
            out,
            "Top stories: 1. India beat Australia by 5 wickets - ESPNcricinfo \
             2. Tom & Jerry's \"return\" - Variety 3. Rain in Chennai - The Hindu"
        );
        assert!(format_news(xml, "x", 1).unwrap().ends_with("ESPNcricinfo"));
        // The channel's own <title> is not a headline; an empty feed is an error.
        assert!(
            format_news(
                "<rss><channel><title>Google News</title></channel></rss>",
                "x",
                5
            )
            .is_err()
        );
    }

    #[test]
    fn weather_reads_like_a_sentence() {
        // Shapes taken from real Open-Meteo replies.
        let place = json!({"name":"Chennai","country":"India","admin1":"Tamil Nadu","latitude":13.08784,"longitude":80.27847});
        let f = json!({
            "current": {"temperature_2m":26.0,"apparent_temperature":29.9,"relative_humidity_2m":74,"weather_code":3,"wind_speed_10m":3.2},
            "daily": {"temperature_2m_max":[31.9,32.1],"temperature_2m_min":[24.0,21.4],"precipitation_probability_max":[4,0],"weather_code":[3,61]}
        });
        assert_eq!(
            format_weather(&place, &f).unwrap(),
            "Chennai, Tamil Nadu: 26°C (feels like 30°C), overcast, humidity 74%, wind 3 km/h. \
             Today 24 to 32°C, overcast, 4% chance of rain. Tomorrow 21 to 32°C, light rain, 0% chance of rain."
        );
        assert!(format_weather(&place, &json!({})).is_err());
    }

    #[test]
    fn summaries_are_trimmed_to_whole_sentences() {
        let long = "First sentence here. ".repeat(60);
        let s =
            format_summary(&json!({"type":"standard","title":"Thing","extract": long})).unwrap();
        assert!(s.starts_with("Thing: First sentence here."));
        assert!(s.ends_with("here. (Source: Wikipedia)"), "{s}");
        assert!(s.len() < 700, "{}", s.len());
        let d = format_summary(&json!({"type":"disambiguation","title":"Mercury","extract":"x"}))
            .unwrap_err();
        assert!(d.to_string().contains("several things"));
        assert!(format_summary(&json!({"type":"standard","extract":""})).is_err());
    }

    #[test]
    fn langlinks_reply_yields_the_translated_title() {
        // Real shape of en.wikipedia's prop=langlinks reply (formatversion=2).
        let r = json!({"query":{"pages":[{"pageid":1,"title":"Chennai","langlinks":[{"lang":"ta","title":"சென்னை"}]}]}});
        assert_eq!(langlink(&r).as_deref(), Some("சென்னை"));
        let none = json!({"query":{"pages":[{"pageid":1,"title":"Obscure"}]}});
        assert_eq!(langlink(&none), None);
    }

    #[test]
    fn language_codes_are_validated() {
        assert!(valid_lang("en"));
        assert!(valid_lang("ta"));
        assert!(!valid_lang("evil.com/"));
        assert!(!valid_lang("EN"));
    }
}
