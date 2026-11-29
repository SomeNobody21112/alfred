//! The "big brain": hard questions go to a larger model than the fast one that
//! runs Alfred's turns. Groq's free tier serves `openai/gpt-oss-120b` (1,000
//! requests a day, separate from the speech models' limits) with the Groq key
//! Fono already has. Only the question is sent.

use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};

const URL: &str = "https://api.groq.com/openai/v1/chat/completions";
const MODEL: &str = "openai/gpt-oss-120b";
/// Under Fono's 20 s limit for a tool call, so a slow answer fails cleanly.
const TIMEOUT: Duration = Duration::from_secs(15);
const SYSTEM: &str = "You are the deep-thinking half of a voice assistant called Alfred. \
Your answer is read aloud to the user, so write plain spoken prose: no markdown, no lists, \
no headings, no tables, no URLs. Lead with the answer or recommendation, then the reasons. \
Keep it under about 150 words unless the question truly needs more. If something depends \
on facts you cannot know (today's prices, news, the user's files), say so briefly.";

/// The Groq key: `GROQ_API_KEY` if set, else the one in Fono's secrets file.
pub fn groq_key() -> Result<String> {
    if let Ok(k) = std::env::var("GROQ_API_KEY")
        && !k.trim().is_empty()
    {
        return Ok(k.trim().to_owned());
    }
    let path = crate::home().join(".config/fono/secrets.toml");
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("no GROQ_API_KEY set and could not read {}", path.display()))?;
    key_from_secrets(&text).ok_or_else(|| anyhow!("no GROQ_API_KEY in {}", path.display()))
}

/// shortcut: reads `GROQ_API_KEY = "…"` lines only, not full TOML; use the
/// `toml` crate if Fono's secrets file ever gets fancier.
pub fn key_from_secrets(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let (k, v) = line.split_once('=')?;
        (k.trim() == "GROQ_API_KEY")
            .then(|| v.trim().trim_matches('"').to_owned())
            .filter(|v| !v.is_empty())
    })
}

/// Ask the big model; returns its answer, ready to be spoken.
pub async fn think(question: &str) -> Result<String> {
    let body = json!({
        "model": MODEL,
        "reasoning_effort": "medium",
        "max_completion_tokens": 2000,
        "messages": [{"role": "system", "content": SYSTEM}, {"role": "user", "content": question}],
    });
    let resp = reqwest::Client::builder()
        .timeout(TIMEOUT)
        .build()
        .context("building HTTP client")?
        .post(URL)
        .bearer_auth(groq_key()?)
        .json(&body)
        .send()
        .await
        .map_err(|e| {
            if e.is_timeout() {
                anyhow!("The deep-thinking model took too long; try asking more narrowly.")
            } else {
                anyhow!("could not reach Groq: {e}")
            }
        })?;
    let status = resp.status();
    if status.as_u16() == 429 {
        return Err(anyhow!(
            "The deep-thinking model has hit its free limit for now; answer from your own knowledge instead."
        ));
    }
    if !status.is_success() {
        return Err(anyhow!("Groq answered {status}"));
    }
    answer_from(&resp.json().await.context("reading Groq's reply")?)
}

/// The spoken answer from a chat-completions reply; an error if the model ran
/// out of room before answering (all of it went to reasoning).
pub fn answer_from(reply: &Value) -> Result<String> {
    let choice = &reply["choices"][0];
    let text = choice["message"]["content"].as_str().unwrap_or("").trim();
    if !text.is_empty() {
        return Ok(text.to_owned());
    }
    if choice["finish_reason"] == "length" {
        return Err(anyhow!(
            "The deep-thinking model ran out of room; ask a narrower question."
        ));
    }
    Err(anyhow!("The deep-thinking model gave no answer."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_groq_key_in_fono_secrets() {
        let text = "[keys]\nGEMINI_API_KEY = \"g-1\"\nGROQ_API_KEY = \"gsk_abc\"\n";
        assert_eq!(key_from_secrets(text).as_deref(), Some("gsk_abc"));
        assert_eq!(key_from_secrets("[keys]\nGROQ_API_KEY = \"\"\n"), None);
        assert_eq!(key_from_secrets("[keys]\nGEMINI_API_KEY = \"g\"\n"), None);
        assert_eq!(key_from_secrets("NOT_GROQ_API_KEY = \"x\"\n"), None);
    }

    #[test]
    fn answer_is_the_message_text_or_a_clear_error() {
        let ok = json!({"choices": [{"message": {"content": "  Buy the ThinkPad.  "}, "finish_reason": "stop"}]});
        assert_eq!(answer_from(&ok).unwrap(), "Buy the ThinkPad.");
        let cut = json!({"choices": [{"message": {"content": ""}, "finish_reason": "length"}]});
        assert!(
            answer_from(&cut)
                .unwrap_err()
                .to_string()
                .contains("ran out of room")
        );
        assert!(answer_from(&json!({"choices": []})).is_err());
    }
}
