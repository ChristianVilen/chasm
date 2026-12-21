//! Who a harness is signed in as, read from the files the harness itself
//! keeps its login in, for the usage meters' tooltips. Only the email
//! address and plan name are taken; tokens are never kept or logged.

use std::collections::BTreeMap;
use std::path::PathBuf;

use base64::Engine as _;
use chasm_protocol::Account;
use serde_json::Value;

/// The file Claude keeps its account in for a child with `env`:
/// `.claude.json` in `$CLAUDE_CONFIG_DIR` where that is set, else in the
/// home directory.
pub fn claude_config_file(env: &BTreeMap<String, String>) -> PathBuf {
    let dir = (env.get(chasm_model::Harness::CLAUDE_CONFIG_ENV))
        .or_else(|| env.get("HOME"))
        .filter(|d| !d.is_empty())
        .map_or_else(|| PathBuf::from("/"), PathBuf::from);
    dir.join(".claude.json")
}

/// The account in Claude's config file at `path`.
pub fn claude(path: &std::path::Path) -> Option<Account> {
    claude_of(&std::fs::read_to_string(path).ok()?)
}

/// The account Claude's config JSON `body` names: its `oauthAccount`'s
/// `emailAddress` and `planDisplayName`. A login by API key has none.
pub fn claude_of(body: &str) -> Option<Account> {
    let v: Value = serde_json::from_str(body).ok()?;
    let account = &v["oauthAccount"];
    Some(Account {
        email: non_empty(&account["emailAddress"])?,
        plan: non_empty(&account["planDisplayName"]),
    })
}

/// The account in Codex's `auth.json` under its home in `env`.
pub fn codex(env: &BTreeMap<String, String>) -> Option<Account> {
    let path = crate::slash::disk::codex_home(env).join("auth.json");
    codex_of(&std::fs::read_to_string(path).ok()?)
}

/// The account Codex's `auth.json` `body` names, from the claims of its
/// ChatGPT login's ID token: `email` (or the profile claim's), and the
/// plan in `https://api.openai.com/auth`'s `chatgpt_plan_type`. A login
/// by API key has no ID token, and so none.
pub fn codex_of(body: &str) -> Option<Account> {
    let v: Value = serde_json::from_str(body).ok()?;
    let jwt = v["tokens"]["id_token"].as_str()?;
    let payload = jwt.split('.').nth(1)?;
    let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    let claims: Value = serde_json::from_slice(&claims).ok()?;
    let email = non_empty(&claims["email"])
        .or_else(|| non_empty(&claims["https://api.openai.com/profile"]["email"]))?;
    let plan = claims["https://api.openai.com/auth"]["chatgpt_plan_type"]
        .as_str()
        .and_then(codex_plan);
    Some(Account { email, plan })
}

/// The name of a ChatGPT plan type; `None` for one Chasm doesn't know, as
/// its raw value may not read as a name.
fn codex_plan(raw: &str) -> Option<String> {
    let name = match raw {
        "free" => "Free",
        "go" => "Go",
        "plus" => "Plus",
        "pro" | "prolite" | "promax" => "Pro",
        "team" => "Team",
        "business" => "Business",
        "enterprise" => "Enterprise",
        "edu" => "Edu",
        _ => return None,
    };
    Some(name.to_owned())
}

/// The account in agy's stored login JSON `login`: its `id_token_email`.
/// Antigravity names no plan there.
pub fn agy_of(login: &Value) -> Option<Account> {
    Some(Account {
        email: non_empty(&login["id_token_email"])?,
        plan: None,
    })
}

fn non_empty(v: &Value) -> Option<String> {
    (v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn account(email: &str, plan: Option<&str>) -> Option<Account> {
        Some(Account {
            email: email.into(),
            plan: plan.map(Into::into),
        })
    }

    #[test]
    fn claude_names_its_oauth_account_and_plan() {
        let body = json!({
            "numStartups": 3,
            "oauthAccount": {
                "accountUuid": "u",
                "emailAddress": "sam@example.com",
                "displayName": "Sam",
                "organizationName": "Sam's Organization",
                "planDisplayName": "Max",
            },
            "projects": {},
        });
        assert_eq!(
            claude_of(&body.to_string()),
            account("sam@example.com", Some("Max"))
        );
        let no_plan = json!({"oauthAccount": {"emailAddress": "sam@example.com"}});
        assert_eq!(
            claude_of(&no_plan.to_string()),
            account("sam@example.com", None)
        );
        // Signed in with an API key, or not at all.
        assert_eq!(claude_of(r#"{"primaryApiKey":"x"}"#), None);
        assert_eq!(claude_of(r#"{"oauthAccount":{"emailAddress":""}}"#), None);
        assert_eq!(claude_of("not json"), None);
    }

    #[test]
    fn claudes_config_file_follows_its_config_dir_variable() {
        let env = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect()
        };
        assert_eq!(
            claude_config_file(&env(&[("HOME", "/h")])),
            PathBuf::from("/h/.claude.json")
        );
        assert_eq!(
            claude_config_file(&env(&[
                ("HOME", "/h"),
                ("CLAUDE_CONFIG_DIR", "/h/.claude-work")
            ])),
            PathBuf::from("/h/.claude-work/.claude.json")
        );
    }

    fn jwt(claims: &Value) -> String {
        let enc = |v: &Value| {
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v.to_string().as_bytes())
        };
        format!("{}.{}.sig", enc(&json!({"alg": "RS256"})), enc(claims))
    }

    #[test]
    fn codex_names_its_id_tokens_email_and_plan() {
        let auth = |claims: Value| {
            json!({
                "auth_mode": "chatgpt",
                "OPENAI_API_KEY": null,
                "tokens": {
                    "id_token": jwt(&claims),
                    "access_token": "a",
                    "refresh_token": "r",
                    "account_id": "acc",
                },
            })
            .to_string()
        };
        let body = auth(json!({
            "email": "sam@example.com",
            "https://api.openai.com/auth": {"chatgpt_plan_type": "plus"},
        }));
        assert_eq!(codex_of(&body), account("sam@example.com", Some("Plus")));
        // The profile claim stands in for a missing email; an unknown plan
        // is left out.
        let body = auth(json!({
            "https://api.openai.com/profile": {"email": "sam@example.com"},
            "https://api.openai.com/auth": {"chatgpt_plan_type": "hc_consumption"},
        }));
        assert_eq!(codex_of(&body), account("sam@example.com", None));
        assert_eq!(codex_of(&auth(json!({"sub": "x"}))), None);
        // Signed in with an API key.
        assert_eq!(codex_of(r#"{"OPENAI_API_KEY":"sk-x","tokens":null}"#), None);
        assert_eq!(codex_of(r#"{"tokens":{"id_token":"garbage"}}"#), None);
    }

    #[test]
    fn agy_names_its_id_token_email() {
        let login = json!({"token": {"access_token": "t"}, "auth_method": "consumer",
            "id_token_email": "sam@example.com"});
        assert_eq!(agy_of(&login), account("sam@example.com", None));
        assert_eq!(agy_of(&json!({"token": {}})), None);
    }
}
