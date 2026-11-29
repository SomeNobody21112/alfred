//! Reaching sir on his phone through CallMeBot (free, personal use only): a
//! WhatsApp message, or a Telegram voice call that reads the text aloud. It
//! only ever contacts sir himself; the keys live in
//! ~/.config/alfred/notify.env, shared with the Claude hook in alfred/notify:
//!     WHATSAPP_PHONE=+91XXXXXXXXXX  WHATSAPP_APIKEY=123456  TELEGRAM_USER=@name

use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use serde::Deserialize;

const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, Deserialize, schemars::JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PhoneOp {
    /// A WhatsApp message to sir.
    #[serde(alias = "message", alias = "text", alias = "chat", alias = "whats_app")]
    Whatsapp,
    /// A voice call (Telegram) that reads the text out to sir.
    #[serde(alias = "ring", alias = "phone", alias = "voice_call")]
    Call,
}

impl PhoneOp {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Whatsapp => "whatsapp",
            Self::Call => "call",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "whatsapp" => Some(Self::Whatsapp),
            "call" => Some(Self::Call),
            _ => None,
        }
    }
}

pub fn env_file() -> std::path::PathBuf {
    crate::home().join(".config/alfred/notify.env")
}

/// `KEY=value` lines; `#` comments and surrounding quotes ignored.
pub fn parse_env(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|line| {
            let (k, v) = line.split_once('=')?;
            let k = k.trim();
            (!k.is_empty() && !k.starts_with('#'))
                .then(|| (k.to_owned(), v.trim().trim_matches('"').to_owned()))
        })
        .collect()
}

/// The CallMeBot request for this channel, or why it can't be sent.
pub fn request(env: &HashMap<String, String>, op: PhoneOp, text: &str) -> Result<reqwest::Url> {
    let key = |k: &str| env.get(k).map(String::as_str).filter(|v| !v.is_empty());
    let missing = |what: &str| {
        anyhow!(
            "Sir's phone isn't set up for {what} yet: {} needs {what} keys from CallMeBot.",
            env_file().display()
        )
    };
    let url = match op {
        PhoneOp::Whatsapp => match (
            key("WHATSAPP_PHONE").zip(key("WHATSAPP_APIKEY")),
            key("TELEGRAM_USER"),
        ) {
            (Some((phone, apikey)), _) => reqwest::Url::parse_with_params(
                "https://api.callmebot.com/whatsapp.php",
                [("phone", phone), ("text", text), ("apikey", apikey)],
            ),
            // CallMeBot's free WhatsApp bot has been full since 2026-11-22: a Telegram text instead.
            (None, Some(user)) => reqwest::Url::parse_with_params(
                "https://api.callmebot.com/text.php",
                [("user", user), ("text", text)],
            ),
            (None, None) => return Err(missing("WhatsApp")),
        },
        PhoneOp::Call => {
            let user = key("TELEGRAM_USER").ok_or_else(|| missing("call"))?;
            reqwest::Url::parse_with_params(
                "https://api.callmebot.com/start.php",
                [
                    ("user", user),
                    ("text", text),
                    ("lang", "en-GB-Standard-B"),
                    ("rpt", "2"),
                ],
            )
        }
    };
    Ok(url?)
}

/// CallMeBot answers 200 with an HTML/text page even when it refuses.
/// shortcut: keyword check on that page, since CallMeBot has no error codes; tighten if a
/// refusal ever slips through as "sent".
pub fn refused(reply: &str) -> Option<String> {
    let plain: String = reply
        .split('<')
        .map(|s| s.split_once('>').map_or(s, |(_, t)| t))
        .collect::<Vec<_>>()
        .join(" ");
    let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    let low = plain.to_lowercase();
    [
        "invalid",
        "error",
        "not allowed",
        "not authorized",
        "unauthorized",
        "denied",
        "blocked",
    ]
    .iter()
    .filter_map(|w| low.find(w))
    .min()
    .map(|at| {
        // start at the sentence with the reason, not CallMeBot's "Checking Authorization..." preamble
        let start = plain
            .get(..at)
            .and_then(|h| h.rfind(". "))
            .map_or(0, |i| i + 2);
        plain
            .get(start..)
            .unwrap_or(&plain)
            .chars()
            .take(160)
            .collect()
    })
}

/// Send it; the reply says what was done.
pub async fn send(op: PhoneOp, text: &str) -> Result<String> {
    let text = text.trim();
    if text.is_empty() {
        return Err(anyhow!("Say what to send."));
    }
    let env = std::fs::read_to_string(env_file())
        .map(|t| parse_env(&t))
        .unwrap_or_default();
    let url = request(&env, op, text)?;
    let telegram_text = url.path() == "/text.php";
    let resp = reqwest::Client::builder()
        .timeout(TIMEOUT)
        .build()
        .context("building HTTP client")?
        .get(url)
        .send()
        .await
        .context("could not reach CallMeBot")?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(anyhow!("CallMeBot answered {status}"));
    }
    if let Some(why) = refused(&body) {
        return Err(anyhow!("CallMeBot refused: {why}"));
    }
    Ok(match op {
        PhoneOp::Whatsapp if telegram_text => {
            "Sent to sir on Telegram (WhatsApp isn't set up).".to_owned()
        }
        PhoneOp::Whatsapp => "WhatsApp message sent to sir.".to_owned(),
        PhoneOp::Call => "Calling sir now.".to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_and_requests() {
        let env = parse_env(
            "# keys\nWHATSAPP_PHONE=+911234567890\nWHATSAPP_APIKEY=\"42\"\nTELEGRAM_USER=@sir\n",
        );
        let wa = request(&env, PhoneOp::Whatsapp, "Tea & toast?").unwrap();
        assert_eq!(wa.host_str(), Some("api.callmebot.com"));
        assert_eq!(wa.path(), "/whatsapp.php");
        let q: HashMap<_, _> = wa.query_pairs().into_owned().collect();
        assert_eq!(
            (
                q["phone"].as_str(),
                q["apikey"].as_str(),
                q["text"].as_str()
            ),
            ("+911234567890", "42", "Tea & toast?")
        );
        let call = request(&env, PhoneOp::Call, "Wake up").unwrap();
        assert_eq!(call.path(), "/start.php");
        assert!(call.query().unwrap().contains("user=%40sir"));
        let tg = request(&parse_env("TELEGRAM_USER=@sir\n"), PhoneOp::Whatsapp, "Hi").unwrap();
        assert_eq!(tg.path(), "/text.php");
        assert!(
            tg.query().unwrap().contains("user=%40sir") && tg.query().unwrap().contains("text=Hi")
        );
        let none = parse_env("WHATSAPP_PHONE=+91\n");
        assert!(
            request(&none, PhoneOp::Whatsapp, "x")
                .unwrap_err()
                .to_string()
                .contains("WhatsApp keys")
        );
        assert!(request(&none, PhoneOp::Call, "x").is_err());
        assert_eq!(PhoneOp::parse(PhoneOp::Call.as_str()), Some(PhoneOp::Call));
    }

    #[test]
    fn refusals_are_errors_and_success_is_not() {
        assert!(refused("<p>Message queued. You will receive it in a few seconds.</p>").is_none());
        assert!(
            refused("<b>APIKey is invalid.</b> Please check")
                .unwrap()
                .starts_with("APIKey is invalid")
        );
        assert!(refused("You need to authorize CallMeBot ... not authorized").is_some());
        // a real call reply: the reason comes after a long preamble
        let call = "<p>Checking Authorization for @x...</p> Autorization OK User:@x Starting Telegram Audio Call. \
                    Script ended before Timeout. Error: Someone reported CallMeBot as spammer. Please, add @CallMeBot_API";
        assert!(
            refused(call)
                .unwrap()
                .starts_with("Error: Someone reported CallMeBot as spammer")
        );
    }
}
