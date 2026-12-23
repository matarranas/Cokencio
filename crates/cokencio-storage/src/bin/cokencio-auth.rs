use axum::{
    extract::{DefaultBodyLimit, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Form, Json, Router,
};
use reqwest::Client;
use std::{env, io, net::Ipv4Addr, sync::Arc, time::Duration};
use tokio::net::TcpListener;
use zeroize::Zeroizing;

#[path = "../drive/relay.rs"]
mod relay;
use relay::{Grant, Tokens, FORM_LIMIT, GOOGLE_TOKEN};

struct GoogleClient {
    http: Client,
    id: String,
    secret: Zeroizing<String>,
}

async fn exchange(
    State(google): State<Arc<GoogleClient>>,
    grant: Result<Form<Grant>, axum::extract::rejection::FormRejection>,
) -> Response {
    let Ok(Form(grant)) = grant else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Some(mut form) = grant.google_form(&google.id) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    form.extend([
        ("client_id", google.id.as_str()),
        ("client_secret", google.secret.as_str()),
    ]);
    let result = async {
        let response = google.http.post(GOOGLE_TOKEN).form(&form).send().await?;
        Ok::<_, reqwest::Error>(match response.status() {
            StatusCode::OK => Json(response.json::<Tokens>().await?).into_response(),
            status @ (StatusCode::BAD_REQUEST
            | StatusCode::UNAUTHORIZED
            | StatusCode::FORBIDDEN
            | StatusCode::TOO_MANY_REQUESTS) => status.into_response(),
            _ => StatusCode::BAD_GATEWAY.into_response(),
        })
    }
    .await;
    let mut response = result.unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response());
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

fn required_env(name: &'static str) -> Result<String, io::Error> {
    env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, format!("Falta {name}")))
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let google = Arc::new(GoogleClient {
        http: Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .build()?,
        id: required_env("COKENCIO_OAUTH_CLIENT_ID")?,
        secret: Zeroizing::new(required_env("COKENCIO_OAUTH_CLIENT_SECRET")?),
    });
    let address =
        env::var("COKENCIO_AUTH_BIND").map_or(Ok(Ipv4Addr::LOCALHOST), |value| value.parse())?;
    let port: u16 = env::var("PORT").unwrap_or_else(|_| "8080".into()).parse()?;
    let listener = TcpListener::bind((address, port)).await?;
    let routes = Router::new()
        .route("/health", get(|| async { StatusCode::NO_CONTENT }))
        .route("/token", post(exchange))
        .layer(DefaultBodyLimit::max(FORM_LIMIT))
        .with_state(google);
    axum::serve(listener, routes).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exchange_only_accepts_the_registered_app_and_desktop_callback() {
        let mut grant = Grant::AuthorizationCode {
            client_id: "cokencio".into(),
            code: "code".into(),
            redirect_uri: "http://127.0.0.1:31319/oauth/callback".into(),
            code_verifier: "a".repeat(43),
        };
        assert!(grant.google_form("cokencio").is_some());
        assert!(grant.google_form("other-project").is_none());
        if let Grant::AuthorizationCode { redirect_uri, .. } = &mut grant {
            *redirect_uri = "https://other.example/oauth/callback".into();
        }
        assert!(grant.google_form("cokencio").is_none());
    }
}
