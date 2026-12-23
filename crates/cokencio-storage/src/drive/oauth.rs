use crate::{Error, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rand::{rngs::OsRng, RngCore};
use reqwest::{Client, Url};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
use zeroize::Zeroizing;

const AUTHORIZATION: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN: &str = "https://oauth2.googleapis.com/token";
const SCOPE: &str = "https://www.googleapis.com/auth/drive.appdata";

/// Implementations must use the platform's protected credential store.
pub trait TokenVault: Send + Sync + 'static {
    fn load(&self) -> Result<Option<Zeroizing<String>>>;
    fn save(&self, token: &str) -> Result<()>;
    fn delete(&self) -> Result<()>;
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
pub struct NativeVault {
    service: String,
    profile: String,
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
impl NativeVault {
    pub fn new(service: String, profile: String) -> Self {
        Self { service, profile }
    }

    fn entry(&self) -> Result<keyring::Entry> {
        keyring::Entry::new(&self.service, &self.profile).map_err(|_| Error::Vault)
    }
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
impl TokenVault for NativeVault {
    fn load(&self) -> Result<Option<Zeroizing<String>>> {
        match self.entry()?.get_password() {
            Ok(token) => Ok(Some(Zeroizing::new(token))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err(Error::Vault),
        }
    }

    fn save(&self, token: &str) -> Result<()> {
        self.entry()?.set_password(token).map_err(|_| Error::Vault)
    }

    fn delete(&self) -> Result<()> {
        match self.entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(Error::Vault),
        }
    }
}

pub struct OAuthClient {
    http: Client,
    client_id: String,
    client_secret: Option<Zeroizing<String>>,
    token_endpoint: Url,
    vault: Arc<dyn TokenVault>,
    access: Mutex<Option<CachedAccess>>,
}

pub struct Authorization {
    pub url: Url,
    redirect: Url,
    verifier: Zeroizing<String>,
    state: Zeroizing<String>,
}

type Secret = Zeroizing<String>;

#[derive(Deserialize)]
struct WireTokens {
    access_token: String,
    refresh_token: Option<String>,
    scope: Option<String>,
    expires_in: Option<u64>,
}

struct Tokens {
    access: Secret,
    refresh: Option<Secret>,
    expires_in: Option<u64>,
}

struct CachedAccess {
    token: Secret,
    until: Instant,
}

impl Tokens {
    fn cached_access(&self) -> Option<CachedAccess> {
        let seconds = self.expires_in?.min(3_600).saturating_sub(60);
        (seconds > 0).then(|| CachedAccess {
            token: self.access.clone(),
            until: Instant::now() + Duration::from_secs(seconds),
        })
    }
}

pub(super) fn random_string() -> Result<String> {
    let mut bytes = Zeroizing::new([0u8; 32]);
    OsRng
        .try_fill_bytes(&mut *bytes)
        .map_err(|_| Error::Invalid("OS randomness unavailable"))?;
    Ok(URL_SAFE_NO_PAD.encode(*bytes))
}

impl OAuthClient {
    pub fn new(
        client_id: String,
        client_secret: Option<Zeroizing<String>>,
        vault: Arc<dyn TokenVault>,
    ) -> Result<Self> {
        let endpoint =
            Url::parse(TOKEN).map_err(|_| Error::Invalid("URL de tokens de Google inválida"))?;
        Self::with_token_endpoint(client_id, client_secret, endpoint, vault)
    }

    pub fn managed(
        client_id: String,
        token_endpoint: &str,
        vault: Arc<dyn TokenVault>,
    ) -> Result<Self> {
        let endpoint = Url::parse(token_endpoint)
            .map_err(|_| Error::Invalid("URL del servicio de acceso de Cokencio inválida"))?;
        if endpoint.scheme() != "https"
            || endpoint.host_str().is_none()
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
        {
            return Err(Error::Invalid(
                "el servicio de acceso de Cokencio requiere una URL HTTPS",
            ));
        }
        Self::with_token_endpoint(client_id, None, endpoint, vault)
    }

    fn with_token_endpoint(
        client_id: String,
        client_secret: Option<Zeroizing<String>>,
        token_endpoint: Url,
        vault: Arc<dyn TokenVault>,
    ) -> Result<Self> {
        if client_id.trim().is_empty() {
            return Err(Error::Invalid("falta el ID del cliente OAuth externo"));
        }
        let http = Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("Cokencio/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|error| super::network_error("Preparar OAuth de Google", &error))?;
        Ok(Self {
            http,
            client_id,
            client_secret,
            token_endpoint,
            vault,
            access: Mutex::new(None),
        })
    }

    pub fn begin(&self, redirect: Url) -> Result<Authorization> {
        if redirect.cannot_be_a_base()
            || redirect.query().is_some()
            || redirect.fragment().is_some()
            || !redirect.username().is_empty()
            || redirect.password().is_some()
        {
            return Err(Error::Invalid("URI de retorno de OAuth inválida"));
        }
        let verifier = Zeroizing::new(random_string()?);
        let state = Zeroizing::new(random_string()?);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let mut url = Url::parse(AUTHORIZATION)
            .map_err(|_| Error::Invalid("URL de autorización de Google inválida"))?;
        url.query_pairs_mut().extend_pairs([
            ("client_id", self.client_id.as_str()),
            ("redirect_uri", redirect.as_str()),
            ("response_type", "code"),
            ("scope", SCOPE),
            ("access_type", "offline"),
            ("prompt", "select_account consent"),
            ("state", state.as_str()),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
        ]);
        Ok(Authorization {
            url,
            redirect,
            verifier,
            state,
        })
    }

    pub async fn finish(&self, authorization: Authorization, callback: &Url) -> Result<()> {
        let code = authorization.validate_callback(callback)?;
        let mut cached = self.access.lock().await;
        let mut tokens = self
            .token([
                ("grant_type", "authorization_code"),
                ("code", code.as_str()),
                ("redirect_uri", authorization.redirect.as_str()),
                ("code_verifier", authorization.verifier.as_str()),
            ])
            .await?;
        let refresh = tokens.refresh.take().ok_or(Error::Permission)?;
        self.save(refresh).await?;
        *cached = tokens.cached_access();
        Ok(())
    }

    pub async fn disconnect(&self) -> Result<()> {
        let mut cached = self.access.lock().await;
        let vault = self.vault.clone();
        tokio::task::spawn_blocking(move || vault.delete()).await??;
        *cached = None;
        Ok(())
    }

    pub(super) async fn access_token(&self) -> Result<Zeroizing<String>> {
        let mut cached = self.access.lock().await;
        if let Some(current) = cached.as_ref().filter(|entry| entry.until > Instant::now()) {
            return Ok(current.token.clone());
        }
        let vault = self.vault.clone();
        let refresh = tokio::task::spawn_blocking(move || vault.load())
            .await??
            .ok_or(Error::Unlinked)?;
        let mut tokens = self
            .token([
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh.as_str()),
            ])
            .await?;
        if let Some(rotated) = tokens.refresh.take() {
            self.save(rotated).await?;
        }
        *cached = tokens.cached_access();
        Ok(tokens.access)
    }

    pub(super) async fn forget_access_token(&self) {
        *self.access.lock().await = None;
    }

    async fn save(&self, refresh: Zeroizing<String>) -> Result<()> {
        let vault = self.vault.clone();
        tokio::task::spawn_blocking(move || vault.save(refresh.as_str())).await?
    }

    async fn token<const N: usize>(&self, pairs: [(&str, &str); N]) -> Result<Tokens> {
        let mut form = Vec::from(pairs);
        form.push(("client_id", self.client_id.as_str()));
        if let Some(secret) = &self.client_secret {
            form.push(("client_secret", secret.as_str()));
        }
        let response = self
            .http
            .post(self.token_endpoint.clone())
            .form(&form)
            .send()
            .await
            .map_err(|error| super::network_error("Obtener acceso a Google", &error))?;
        if matches!(response.status().as_u16(), 400 | 401 | 403) {
            return Err(Error::Permission);
        }
        let result: WireTokens = super::successful(response)?
            .json()
            .await
            .map_err(|error| super::network_error("Leer la respuesta de OAuth", &error))?;
        let access = Zeroizing::new(result.access_token);
        let refresh = result.refresh_token.map(Zeroizing::new);
        if access.is_empty()
            || refresh.as_ref().is_some_and(|token| token.is_empty())
            || result
                .scope
                .is_some_and(|scope| !scope.split_ascii_whitespace().any(|entry| entry == SCOPE))
        {
            return Err(Error::Permission);
        }
        Ok(Tokens {
            access,
            refresh,
            expires_in: result.expires_in,
        })
    }

    /// Bind before invoking the system browser. The caller controls browser launch.
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    pub async fn authorize_desktop(
        &self,
        open_browser: impl FnOnce(&Url) -> Result<()>,
    ) -> Result<()> {
        self.authorize_desktop_until(open_browser, std::future::pending())
            .await
            .map(|_| ())
    }

    #[cfg(any(target_os = "windows", target_os = "linux"))]
    pub(crate) async fn authorize_desktop_until(
        &self,
        open_browser: impl FnOnce(&Url) -> Result<()>,
        cancel: impl std::future::Future<Output = ()>,
    ) -> Result<bool> {
        use tokio::{
            io::{AsyncBufReadExt, AsyncWriteExt},
            net::TcpListener,
            time::timeout,
        };
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let redirect = Url::parse(&format!("http://{}/oauth/callback", listener.local_addr()?))
            .map_err(|_| Error::Invalid("dirección de retorno local inválida"))?;
        let authorization = self.begin(redirect.clone())?;
        tokio::pin!(cancel);
        tokio::select! {
            biased;
            _ = &mut cancel => return Ok(false),
            _ = std::future::ready(()) => {}
        }
        open_browser(&authorization.url)?;
        let wait_for_callback = timeout(Duration::from_secs(180), async {
            loop {
                let (mut stream, _) = listener.accept().await?;
                let request = timeout(Duration::from_secs(3), async {
                    use tokio::io::AsyncReadExt;
                    let mut reader = tokio::io::BufReader::new((&mut stream).take(8192));
                    let mut line = String::new();
                    reader.read_line(&mut line).await?;
                    Ok::<_, std::io::Error>(line)
                })
                .await;
                let Ok(Ok(request)) = request else {
                    continue;
                };
                let mut parts = request.split_ascii_whitespace();
                let callback = match (parts.next(), parts.next()) {
                    (Some("GET"), Some(path)) if path.starts_with("/oauth/callback?") => {
                        redirect.join(path).ok()
                    }
                    _ => None,
                };
                let Some(callback) = callback.filter(|url| authorization.matches_callback(url))
                else {
                    let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").await;
                    continue;
                };
                return Ok::<_, Error>((stream, callback));
            }
        });
        let (mut stream, callback) = tokio::select! {
            biased;
            _ = &mut cancel => return Ok(false),
            result = wait_for_callback => result.map_err(|_| Error::AuthorizationTimeout)??,
        };
        let result = self.finish(authorization, &callback).await;
        let body = if result.is_ok() {
            "Drive conectado. Vuelve a Cokencio."
        } else {
            "No se pudo conectar Drive. Vuelve a Cokencio."
        };
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = stream.write_all(reply.as_bytes()).await;
        result.map(|()| true)
    }
}

impl Authorization {
    fn matches_callback(&self, url: &Url) -> bool {
        let mut base = url.clone();
        base.set_query(None);
        let mut states = url.query_pairs().filter(|(key, _)| key == "state");
        base == self.redirect
            && states
                .next()
                .is_some_and(|(_, state)| state == self.state.as_str())
            && states.next().is_none()
    }

    fn validate_callback(&self, url: &Url) -> Result<Zeroizing<String>> {
        if !self.matches_callback(url) || url.query_pairs().any(|(key, _)| key == "error") {
            return Err(Error::Permission);
        }
        let mut codes = url.query_pairs().filter(|(key, _)| key == "code");
        match (codes.next(), codes.next()) {
            (Some((_, code)), None) if !code.is_empty() => Ok(Zeroizing::new(code.into_owned())),
            _ => Err(Error::Permission),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Stub;

    impl TokenVault for Stub {
        fn load(&self) -> Result<Option<Zeroizing<String>>> {
            Ok(None)
        }
        fn save(&self, _: &str) -> Result<()> {
            Ok(())
        }
        fn delete(&self) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn pkce_validates_state_and_origin() {
        let client = OAuthClient::new("test".into(), None, Arc::new(Stub)).unwrap();
        let redirect = Url::parse("http://127.0.0.1:2000/oauth/callback").unwrap();
        let authorization = client.begin(redirect.clone()).unwrap();
        let params: std::collections::BTreeMap<_, _> = authorization.url.query_pairs().collect();
        assert_eq!(params["code_challenge_method"], "S256");
        assert_eq!(
            params["code_challenge"],
            URL_SAFE_NO_PAD.encode(Sha256::digest(authorization.verifier.as_bytes()))
        );
        assert_eq!(params["scope"], SCOPE);
        assert_eq!(params["prompt"], "select_account consent");
        let mut callback = redirect;
        callback
            .query_pairs_mut()
            .append_pair("state", &params["state"])
            .append_pair("code", "value");
        assert_eq!(
            authorization.validate_callback(&callback).unwrap().as_str(),
            "value"
        );
        callback.set_port(Some(2001)).unwrap();
        assert!(authorization.validate_callback(&callback).is_err());
    }

    #[test]
    fn managed_login_keeps_the_browser_on_google_and_requires_https_for_tokens() {
        let vault = Arc::new(Stub);
        assert!(
            OAuthClient::managed("test".into(), "http://localhost/token", vault.clone()).is_err()
        );
        let client =
            OAuthClient::managed("test".into(), "https://login.example.org/token", vault).unwrap();
        let callback = Url::parse("http://127.0.0.1:2000/oauth/callback").unwrap();
        assert_eq!(
            client.begin(callback).unwrap().url.host_str(),
            Some("accounts.google.com")
        );
        assert_eq!(client.token_endpoint.host_str(), Some("login.example.org"));
        assert!(client.client_secret.is_none());
    }

    #[test]
    fn caches_only_access_tokens_with_enough_remaining_lifetime() {
        let mut tokens = Tokens {
            access: Zeroizing::new("fixture".into()),
            refresh: None,
            expires_in: None,
        };
        assert!(tokens.cached_access().is_none());
        tokens.expires_in = Some(60);
        assert!(tokens.cached_access().is_none());
        tokens.expires_in = Some(3_600);
        let cached = tokens.cached_access().unwrap();
        assert_eq!(cached.token.as_str(), "fixture");
        assert!(cached.until > Instant::now());
    }

    #[cfg(any(target_os = "windows", target_os = "linux"))]
    #[tokio::test]
    async fn desktop_login_can_be_cancelled_without_waiting_for_google() {
        let client = OAuthClient::new("test".into(), None, Arc::new(Stub)).unwrap();
        assert!(!client
            .authorize_desktop_until(
                |_| panic!("el navegador no debe abrirse"),
                std::future::ready(())
            )
            .await
            .unwrap());
        let (cancel, cancelled) = tokio::sync::oneshot::channel();
        assert!(!client
            .authorize_desktop_until(
                |url| {
                    assert_eq!(url.host_str(), Some("accounts.google.com"));
                    cancel.send(()).unwrap();
                    Ok(())
                },
                async { cancelled.await.unwrap() },
            )
            .await
            .unwrap());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    #[ignore = "requiere autorización interactiva en Google y un servicio de acceso publicado"]
    async fn managed_sign_in_can_read_drive() -> std::result::Result<(), Box<dyn std::error::Error>>
    {
        #[derive(Default)]
        struct TestVault(std::sync::Mutex<Option<Secret>>);

        impl TokenVault for TestVault {
            fn load(&self) -> Result<Option<Secret>> {
                Ok(self.0.lock().map_err(|_| Error::Vault)?.clone())
            }

            fn save(&self, token: &str) -> Result<()> {
                *self.0.lock().map_err(|_| Error::Vault)? = Some(Zeroizing::new(token.into()));
                Ok(())
            }

            fn delete(&self) -> Result<()> {
                *self.0.lock().map_err(|_| Error::Vault)? = None;
                Ok(())
            }
        }

        let client = OAuthClient::managed(
            std::env::var("COKENCIO_LOGIN_CLIENT_ID")?,
            &std::env::var("COKENCIO_LOGIN_TOKEN_ENDPOINT")?,
            Arc::new(TestVault::default()),
        )?;
        let browser =
            std::env::var_os("COKENCIO_TEST_BROWSER").unwrap_or_else(|| "xdg-open".into());
        client
            .authorize_desktop(|url| {
                std::process::Command::new(browser)
                    .arg(url.as_str())
                    .spawn()?;
                Ok(())
            })
            .await?;
        let access = client.access_token().await?;
        client
            .http
            .get("https://www.googleapis.com/drive/v3/files")
            .query(&[
                ("spaces", "appDataFolder"),
                ("fields", "nextPageToken"),
                ("pageSize", "1"),
            ])
            .bearer_auth(access.as_str())
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }
}
