use serde::{Deserialize, Serialize};
use url::Url;

pub const GOOGLE_TOKEN: &str = "https://oauth2.googleapis.com/token";
pub const FORM_LIMIT: usize = 16_384;

#[derive(Deserialize, Serialize)]
pub struct Tokens {
    access_token: String,
    refresh_token: Option<String>,
    scope: Option<String>,
    expires_in: Option<u64>,
}

#[derive(Deserialize)]
#[serde(tag = "grant_type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Grant {
    AuthorizationCode {
        client_id: String,
        code: String,
        redirect_uri: String,
        code_verifier: String,
    },
    RefreshToken {
        client_id: String,
        refresh_token: String,
    },
}

impl Grant {
    pub fn google_form(&self, expected_id: &str) -> Option<Vec<(&str, &str)>> {
        match self {
            Self::AuthorizationCode {
                client_id,
                code,
                redirect_uri,
                code_verifier,
            } if client_id == expected_id
                && !code.is_empty()
                && is_loopback_callback(redirect_uri)
                && (43..=128).contains(&code_verifier.len())
                && code_verifier
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-._~".contains(&byte)) =>
            {
                Some(vec![
                    ("grant_type", "authorization_code"),
                    ("code", code),
                    ("redirect_uri", redirect_uri),
                    ("code_verifier", code_verifier),
                ])
            }
            Self::RefreshToken {
                client_id,
                refresh_token,
            } if client_id == expected_id && !refresh_token.is_empty() => Some(vec![
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh_token),
            ]),
            _ => None,
        }
    }
}

fn is_loopback_callback(value: &str) -> bool {
    Url::parse(value).is_ok_and(|url| {
        url.scheme() == "http"
            && url.host_str() == Some("127.0.0.1")
            && url.port().is_some_and(|port| port != 0)
            && url.path() == "/oauth/callback"
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
    })
}
