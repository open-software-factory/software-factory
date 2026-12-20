//! The secrets a job holds, and removing them from text a reviewer wrote.
//!
//! Pattern redaction finds secrets by their shape. This finds the job's own
//! secrets by their exact value, in the plain form and in the base64 and hex
//! forms a reviewer could re-write them in, so none reaches a saved answer, a
//! journal line or a posted review.

use crate::agents;
use std::fmt::Write as _;
use std::path::Path;

/// A value shorter than this is not treated as a secret: removing it would damage ordinary text.
const MIN_LEN: usize = 8;

/// The variables that carry a code-host token.
const CODE_HOST_TOKENS: &[&str] = &[
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "OSF_BUILDER_TOKEN",
];

/// Every string leaf of a JSON login file, which is where an agent such as
/// opencode keeps its provider key. The caller supplies the home, so a test
/// can use a temporary one.
fn login_values_in(home: &Path) -> Vec<String> {
    agents::AGENTS
        .iter()
        .filter_map(|agent| agent.review.as_ref())
        .flat_map(|review| review.login_paths.iter())
        .filter_map(|path| std::fs::read(home.join(path)).ok())
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .flat_map(|text| json_leaves(&text))
        .filter(|value| value.len() >= MIN_LEN)
        .collect()
}

fn json_leaves(text: &str) -> Vec<String> {
    fn walk(value: &serde_json::Value, out: &mut Vec<String>) {
        match value {
            serde_json::Value::String(text) => out.push(text.clone()),
            serde_json::Value::Array(items) => {
                for item in items {
                    walk(item, out);
                }
            }
            serde_json::Value::Object(map) => {
                for item in map.values() {
                    walk(item, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(text) {
        walk(&value, &mut out);
    }
    out
}

/// Every environment variable name that can hold a code-host token or a provider credential.
pub(crate) fn variable_names() -> impl Iterator<Item = &'static str> {
    CODE_HOST_TOKENS
        .iter()
        .copied()
        .chain(agents::KNOWN_CREDENTIAL_VARS.iter().copied())
        .chain(
            agents::AGENTS
                .iter()
                .filter_map(|agent| agent.review.as_ref())
                .flat_map(|review| review.credential_env.iter().copied()),
        )
}

/// What replaces a secret's value.
pub const MARKER: &str = "[removed: a secret this job holds]";

const STANDARD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const URL_SAFE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// The values of every provider key variable of every agent in
/// [`agents::AGENTS`] and of the code-host token variables that are set here.
#[must_use]
pub fn held() -> Vec<String> {
    held_in(crate::reviewers::real_home().as_deref())
}

fn held_in(real_home: Option<&Path>) -> Vec<String> {
    let provider = agents::AGENTS
        .iter()
        .filter_map(|a| a.review.as_ref())
        .flat_map(|r| r.credential_env.iter().copied());
    let mut values: Vec<String> = provider
        .chain(CODE_HOST_TOKENS.iter().copied())
        .filter_map(|name| std::env::var(name).ok())
        .filter(|value| value.len() >= MIN_LEN)
        .collect();
    if let Some(home) = real_home {
        values.extend(login_values_in(home));
    }
    values.sort_unstable();
    values.dedup();
    values
}

/// `text` with every value in `secrets`, and its base64 and hex forms, replaced by [`MARKER`].
#[must_use]
pub fn scrub(text: &str, secrets: &[String]) -> String {
    let mut forms: Vec<String> = secrets.iter().flat_map(|s| forms_of(s)).collect();
    forms.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    forms.dedup();
    let mut out = text.to_string();
    for form in &forms {
        if out.contains(form.as_str()) {
            out = out.replace(form.as_str(), MARKER);
        }
    }
    out
}

/// [`scrub`] with the secrets this process holds, from [`held`].
#[must_use]
pub fn scrub_held(text: &str) -> String {
    scrub(text, &held())
}

/// Every form of `secret` a reviewer could write it in.
fn forms_of(secret: &str) -> Vec<String> {
    let bytes = secret.as_bytes();
    let mut forms = vec![secret.to_string()];
    let hex = hex_of(bytes);
    forms.push(hex.to_uppercase());
    forms.push(hex);
    for alphabet in [STANDARD, URL_SAFE] {
        for offset in 0..3 {
            forms.extend(base64_forms(bytes, offset, alphabet));
        }
    }
    forms.retain(|form| form.len() >= MIN_LEN);
    forms
}

/// The base64 text of `bytes` when it starts `offset` bytes into a base64
/// group, keeping only the characters that do not depend on the bytes around
/// it. At offset zero the whole text, with and without padding, is kept too.
fn base64_forms(bytes: &[u8], offset: usize, alphabet: &[u8; 64]) -> Vec<String> {
    let mut input = vec![0_u8; offset];
    input.extend_from_slice(bytes);
    let encoded = encode(&input, alphabet);
    let front = [0, 2, 3].get(offset).copied().unwrap_or(0);
    let partial = (offset + bytes.len()) % 3 != 0;
    let back = usize::from(partial);
    let mut forms = Vec::new();
    if let Some(inside) = encoded.get(front..encoded.len().saturating_sub(back)) {
        forms.push(inside.to_string());
    }
    if offset == 0 && partial {
        forms.push(encoded.clone());
        let pad = if (bytes.len() % 3) == 1 { "==" } else { "=" };
        forms.push(format!("{encoded}{pad}"));
    }
    forms
}

/// `bytes` as lower-case hexadecimal.
fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

/// `bytes` as base64 with no padding.
fn encode(bytes: &[u8], alphabet: &[u8; 64]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk.first().copied().unwrap_or(0));
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let group = (b0 << 16) | (b1 << 8) | b2;
        let chars = chunk.len() + 1;
        for index in 0..chars {
            let shift = 18 - 6 * index;
            let value = usize::try_from((group >> shift) & 0x3f).unwrap_or(0);
            out.push(char::from(alphabet.get(value).copied().unwrap_or(b'A')));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "reviewer-key-0123456789";

    #[test]
    fn the_encoder_matches_known_base64() {
        assert_eq!(encode(b"foobar", STANDARD), "Zm9vYmFy");
        assert_eq!(encode(b"fooba", STANDARD), "Zm9vYmE");
        assert_eq!(encode(b"foob", STANDARD), "Zm9vYg");
        assert_eq!(encode(&[0xfb, 0xff], STANDARD), "+/8");
        assert_eq!(encode(&[0xfb, 0xff], URL_SAFE), "-_8");
    }

    #[test]
    fn the_plain_value_is_removed() {
        let out = scrub(&format!("the key is {KEY}, ok"), &[KEY.to_string()]);
        assert!(!out.contains(KEY), "{out}");
        assert!(out.contains(MARKER), "{out}");
    }

    #[test]
    fn the_base64_form_is_removed_at_every_alignment() {
        for prefix in ["", "a", "ab", "abc", "abcd"] {
            for suffix in ["", "x", "xy", "xyz"] {
                for alphabet in [STANDARD, URL_SAFE] {
                    let whole = format!("{prefix}{KEY}{suffix}");
                    let encoded = encode(whole.as_bytes(), alphabet);
                    let text = format!("seen: {encoded}");
                    let out = scrub(&text, &[KEY.to_string()]);
                    let start = prefix.len() * 4 / 3 + 3;
                    let end = (prefix.len() + KEY.len()) * 4 / 3 - 3;
                    let middle = encoded.get(start..end).expect("the key's own characters");
                    assert!(
                        !out.contains(middle),
                        "prefix {prefix:?} suffix {suffix:?}: {out}"
                    );
                    assert!(
                        out.contains(MARKER),
                        "prefix {prefix:?} suffix {suffix:?}: {out}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_padded_base64_form_is_removed() {
        for key in [
            "reviewer-key-01234567",
            "reviewer-key-012345678",
            "reviewer-key-0123456789",
        ] {
            let mut text = encode(key.as_bytes(), STANDARD);
            while text.len() % 4 != 0 {
                text.push('=');
            }
            let out = scrub(&format!("[{text}]"), &[key.to_string()]);
            assert_eq!(out, format!("[{MARKER}]"), "{key}");
        }
    }

    #[test]
    fn the_hex_form_is_removed_in_either_case() {
        let hex = hex_of(KEY.as_bytes());
        for form in [hex.clone(), hex.to_uppercase()] {
            let out = scrub(&format!("hex {form} end"), &[KEY.to_string()]);
            assert_eq!(out, format!("hex {MARKER} end"));
        }
    }

    #[test]
    fn a_short_value_and_ordinary_text_are_left_alone() {
        let out = scrub("nothing to see, short", &["short".to_string()]);
        assert!(out.contains("short"), "{out}");
        assert_eq!(scrub("plain text", &[KEY.to_string()]), "plain text");
    }

    #[test]
    fn held_reads_every_agents_credential_variable_and_the_code_host_token() {
        let names: Vec<&str> = agents::AGENTS
            .iter()
            .filter_map(|a| a.review.as_ref())
            .flat_map(|r| r.credential_env.iter().copied())
            .collect();
        for expected in [
            "CODEX_API_KEY",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "OPENCODE_API_KEY",
        ] {
            assert!(names.contains(&expected), "{expected}: {names:?}");
        }
        assert!(
            !names.contains(&"OPENROUTER_API_KEY"),
            "opencode signs in through its own auth file, not OpenRouter: {names:?}"
        );
        assert!(CODE_HOST_TOKENS.contains(&"GH_TOKEN"));
    }

    #[test]
    fn a_nested_login_file_value_is_scrubbed() {
        let home = crate::test_support::TempDir::new("osf-secret-login-nested");
        let path = home.join(".local/share/opencode/auth.json");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir creates");
        std::fs::write(
            &path,
            "{\"opencode\":{\"provider\":{\"api_key\":\"login-secret-0123456789\"}}}",
        )
        .expect("login file writes");
        let values = login_values_in(&home);
        assert!(
            values.contains(&"login-secret-0123456789".to_string()),
            "a nested string leaf is a held secret: {values:?}"
        );
        let out = scrub("key: login-secret-0123456789", &values);
        assert!(!out.contains("login-secret-0123456789"), "{out}");
        assert!(out.contains(MARKER), "{out}");
    }

    #[test]
    fn held_includes_a_login_file_value() {
        let home = crate::test_support::TempDir::new("osf-secret-held-login");
        let path = home.join(".codex/auth.json");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir creates");
        std::fs::write(&path, "{\"key\":\"sk-held-12345678\"}").expect("login file writes");
        let values = held_in(Some(&home));
        assert!(
            values.iter().any(|value| value == "sk-held-12345678"),
            "held() carries a login-file value into the scrub list: {values:?}"
        );
    }

    #[test]
    fn a_non_utf8_byte_does_not_hide_the_other_login_values() {
        let home = crate::test_support::TempDir::new("osf-secret-login-bytes");
        let path = home.join(".codex/auth.json");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir creates");
        std::fs::write(
            &path,
            [
                b"{\"key\":\"sk-secret-12345678\",\"bad\":\"".as_slice(),
                &[0xff_u8],
                b"\"}",
            ]
            .concat(),
        )
        .expect("login file writes");
        let values = login_values_in(&home);
        assert!(
            values.iter().any(|value| value == "sk-secret-12345678"),
            "a bad byte does not hide the other values: {values:?}"
        );
    }
}
