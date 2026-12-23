use futures_util::StreamExt;
use worker::{
    event, Context, Env, Fetch, Headers, Method, Request, RequestInit, RequestRedirect, Response,
    Result,
};
use zeroize::Zeroizing;

mod relay;
use relay::{Grant, Tokens, FORM_LIMIT, GOOGLE_TOKEN};

#[event(fetch)]
async fn run(req: Request, env: Env, _context: Context) -> Result<Response> {
    match (req.method(), req.path().as_str()) {
        (Method::Get, "/health") => Ok(Response::empty()?.with_status(204)),
        (Method::Post, "/token") => {
            let response = match token(req, env).await {
                Ok(response) => response,
                Err(_) => Response::error("Google no completó el intercambio.", 502)?,
            };
            response.headers().set("Cache-Control", "no-store")?;
            Ok(response)
        }
        _ => Response::error("Ruta desconocida.", 404),
    }
}

async fn token(mut req: Request, env: Env) -> Result<Response> {
    let mut stream = req.stream()?;
    let mut bytes = Zeroizing::new(Vec::new());
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        if bytes.len().saturating_add(chunk.len()) > FORM_LIMIT {
            return Response::error("Solicitud demasiado grande.", 413);
        }
        bytes.extend_from_slice(&chunk);
    }
    let Ok(grant) = serde_urlencoded::from_bytes::<Grant>(&bytes) else {
        return Response::error("Solicitud inválida.", 400);
    };
    let client_id = env.var("COKENCIO_OAUTH_CLIENT_ID")?.to_string();
    let Some(mut fields) = grant.google_form(&client_id) else {
        return Response::error("Solicitud inválida.", 400);
    };
    let credential = Zeroizing::new(env.secret("COKENCIO_OAUTH_CLIENT_SECRET")?.to_string());
    fields.extend([
        ("client_id", client_id.as_str()),
        ("client_secret", credential.as_str()),
    ]);
    let body = Zeroizing::new(
        serde_urlencoded::to_string(fields)
            .map_err(|error| worker::Error::RustError(error.to_string()))?,
    );
    let headers = Headers::new();
    headers.set("Content-Type", "application/x-www-form-urlencoded")?;
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_redirect(RequestRedirect::Error)
        .with_headers(headers)
        .with_body(Some(body.as_str().into()));
    let mut upstream = Fetch::Request(Request::new_with_init(GOOGLE_TOKEN, &init)?)
        .send()
        .await?;
    match upstream.status_code() {
        200 => Response::from_json(&upstream.json::<Tokens>().await?),
        status @ (400 | 401 | 403 | 429) => Response::error("Google rechazó la solicitud.", status),
        _ => Response::error("Google no completó el intercambio.", 502),
    }
}
