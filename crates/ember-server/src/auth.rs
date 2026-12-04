//! Sign in with Hack Club (auth.hackclub.com, OAuth 2 authorization code flow).
//!
//! `/auth/login` sends the browser to Hack Club; `/auth/callback` trades the code
//! for the person's Hack Club identity, finds or creates their Ember account, and
//! shows a fresh token for `ember login`. We ask only for the `name` and
//! `slack_id` scopes: enough to name the account and nothing more.

use std::collections::HashMap;
use std::sync::Mutex;

use serde::Deserialize;

pub const BASE_URL: &str = "https://auth.hackclub.com";
pub const SCOPES: &str = "name slack_id";

/// Who signed in, as Hack Club reports it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Identity {
    /// Hack Club's stable public id for the person.
    pub id: String,
    #[serde(default)]
    pub first_name: Option<String>,
    #[serde(default)]
    pub slack_id: Option<String>,
}

/// The parts of sign-in that talk to Hack Club, so tests can stand in for it.
pub trait Provider: Send + Sync {
    fn authorize_url(&self, state: &str) -> String;
    /// Trade an authorization code for the identity behind it. Blocking.
    fn identity(&self, code: &str) -> Result<Identity, String>;
}

pub struct HackClub {
    pub client_id: String,
    pub client_secret: String,
    /// Must match the redirect URI registered for the app.
    pub redirect_uri: String,
    /// `BASE_URL`, or a stand-in for testing.
    pub base_url: String,
}

#[derive(Deserialize)]
struct TokenReply {
    access_token: String,
}

#[derive(Deserialize)]
struct MeReply {
    identity: Identity,
}

impl Provider for HackClub {
    fn authorize_url(&self, state: &str) -> String {
        format!(
            "{}/oauth/authorize?client_id={}&redirect_uri={}&response_type=code&scope={}&state={}",
            self.base_url,
            encode(&self.client_id),
            encode(&self.redirect_uri),
            encode(SCOPES),
            encode(state)
        )
    }

    fn identity(&self, code: &str) -> Result<Identity, String> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(15)))
            .build()
            .into();
        let token: TokenReply = agent
            .post(format!("{}/oauth/token", self.base_url))
            .send_form([
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", self.redirect_uri.as_str()),
                ("client_id", self.client_id.as_str()),
                ("client_secret", self.client_secret.as_str()),
            ])
            .map_err(|e| format!("Hack Club didn't accept the sign-in: {e}"))?
            .body_mut()
            .read_json()
            .map_err(|e| format!("odd token reply from Hack Club: {e}"))?;
        let me: MeReply = agent
            .get(format!("{}/api/v1/me", self.base_url))
            .header("Authorization", format!("Bearer {}", token.access_token))
            .call()
            .map_err(|e| format!("couldn't read your Hack Club identity: {e}"))?
            .body_mut()
            .read_json()
            .map_err(|e| format!("odd identity reply from Hack Club: {e}"))?;
        Ok(me.identity)
    }
}

/// Percent-encode everything but unreserved characters (RFC 3986).
pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Sign-in attempts in flight: state -> when it was made. Each state is used
/// once and lasts 10 minutes, which stops forged or replayed callbacks.
#[derive(Default)]
pub struct States(Mutex<HashMap<String, i64>>);

const STATE_TTL: i64 = 600;

impl States {
    pub fn add(&self, state: String, now: i64) {
        let mut m = self.0.lock().expect("states lock");
        m.retain(|_, at| now - *at < STATE_TTL);
        m.insert(state, now);
    }

    /// True (and forgets it) if `state` was issued in the last 10 minutes.
    pub fn take(&self, state: &str, now: i64) -> bool {
        let mut m = self.0.lock().expect("states lock");
        matches!(m.remove(state), Some(at) if now - at < STATE_TTL)
    }
}

/// A username for a new account: from the first name, else "hacker".
/// Lowercase a-z, 0-9, - and _, 2 to 24 characters.
/// Names nobody can take from a first name, so no one looks like staff.
const RESERVED: &[&str] = &[
    "ember",
    "admin",
    "staff",
    "hackclub",
    "hack-club",
    "kairos",
    "hackatime",
    "root",
    "api",
    "support",
    "help",
    "system",
    "moderator",
    "mod",
    "official",
];

fn is_reserved(name: &str) -> bool {
    RESERVED.contains(&name) || name.starts_with("hc-") || name.starts_with("hackclub")
}

/// A reserved base gets four random hex characters: `admin` becomes `admin-3fa9`.
fn unreserve(name: String, random: [u8; 2]) -> String {
    if is_reserved(&name) {
        format!("{name}-{:02x}{:02x}", random[0], random[1])
    } else {
        name
    }
}

pub fn base_username(identity: &Identity) -> String {
    let raw = identity.first_name.as_deref().unwrap_or("");
    let mut name: String = raw
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    name = name.trim_matches('-').chars().take(24).collect();
    if name.len() < 2 {
        name = "hacker".into();
    }
    let mut random = [0u8; 2];
    if getrandom::fill(&mut random).is_err() {
        // Practically never happens; the clock still varies the suffix.
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        random = [(t >> 8) as u8, t as u8];
    }
    unreserve(name, random)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_encoded() {
        let hc = HackClub {
            client_id: "abc".into(),
            client_secret: "s".into(),
            redirect_uri: "https://ember.example/auth/callback".into(),
            base_url: BASE_URL.into(),
        };
        let url = hc.authorize_url("x y");
        assert!(url.starts_with("https://auth.hackclub.com/oauth/authorize?"));
        assert!(url.contains("redirect_uri=https%3A%2F%2Fember.example%2Fauth%2Fcallback"));
        assert!(url.contains("scope=name%20slack_id"));
        assert!(url.contains("state=x%20y"));
        assert!(!url.contains("client_secret"));
    }

    #[test]
    fn states_are_single_use_and_expire() {
        let s = States::default();
        s.add("a".into(), 100);
        assert!(s.take("a", 200));
        assert!(!s.take("a", 200), "used twice");
        s.add("b".into(), 100);
        assert!(!s.take("b", 100 + STATE_TTL), "expired");
        assert!(!s.take("never-issued", 100));
    }

    #[test]
    fn usernames_come_from_first_names() {
        let id = |n: Option<&str>| Identity {
            id: "ident!x".into(),
            first_name: n.map(String::from),
            slack_id: None,
        };
        assert_eq!(base_username(&id(Some("Luke"))), "luke");
        assert_eq!(base_username(&id(Some("Zoë Ann"))), "zo--ann");
        assert_eq!(base_username(&id(Some("李"))), "hacker");
        assert_eq!(base_username(&id(None)), "hacker");
    }

    #[test]
    fn reserved_names_get_a_random_suffix() {
        let r = [0x3f, 0xa9];
        for name in [
            "admin",
            "ember",
            "hackclub",
            "hack-club",
            "hc-team",
            "hackclubber",
            "mod",
            "kairos",
        ] {
            assert_eq!(unreserve(name.into(), r), format!("{name}-3fa9"));
        }
        // Ordinary names, and names that only contain a reserved word, are fine.
        assert_eq!(unreserve("luke".into(), r), "luke");
        assert_eq!(unreserve("modesto".into(), r), "modesto");
        assert_eq!(unreserve("hcl".into(), r), "hcl");
    }

    #[test]
    fn a_first_name_of_admin_never_becomes_admin() {
        let id = Identity {
            id: "ident!x".into(),
            first_name: Some("Admin".into()),
            slack_id: None,
        };
        let name = base_username(&id);
        assert!(name.starts_with("admin-") && name.len() == "admin-".len() + 4);
        assert!(name[6..].chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn me_reply_parses() {
        let me: MeReply = serde_json::from_str(
            r#"{"identity":{"id":"ident!abc","first_name":"Luke","slack_id":"U1"},"scopes":["name","slack_id"]}"#,
        )
        .unwrap();
        assert_eq!(me.identity.id, "ident!abc");
        assert_eq!(me.identity.slack_id.as_deref(), Some("U1"));
    }
}
