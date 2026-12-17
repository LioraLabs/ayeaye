//! The HTTP shell.
//!
//! One handler for every request, in the daemon's own order: the Host gate,
//! then the route, then the token gate, then the answer. axum is here for what
//! comes next — `/api/stream` is server-sent events, and the app is not usable
//! without them — but nothing in this file decides anything. Every verdict
//! comes from `ayeaye_core::http`, which a test can reach without a socket.

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::{FromRef, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::Response;

use ayeaye_core::dictation;
use ayeaye_core::http::origin::{Origin, Site};
use ayeaye_core::http::route::{Asset, Gate, Route};
use ayeaye_core::http::{auth, login, origin, route};
use ayeaye_core::json;
use ayeaye_core::pane;
use ayeaye_core::peer::Transport;
use ayeaye_core::prompt;
use ayeaye_core::risk::{self, Verdict};
use ayeaye_core::vocab;

/// The header a browser labels a request's provenance with. `http` has no
/// constant for it: it is a fetch-metadata header, newer than the crate's
/// table.
const SEC_FETCH_SITE: &str = "sec-fetch-site";

/// The most body a write endpoint will read.
///
/// `bin/ayeaye`'s `MAX_BODY`, and the same one megabyte. These bodies carry a
/// pane id and a line of dictated text; the limit is what stops a client that
/// announced a gigabyte from being given a gigabyte of this process's memory.
///
/// The limit is the daemon's; the answer to exceeding it is not. The daemon
/// sends 413; this sends the same 400 a truncated body gets, because what
/// `to_bytes` reports is "the body did not arrive" and telling the two apart
/// means reaching into another crate's error to ask which. Nothing legitimate
/// is near the limit — the largest real body is a dictated sentence — so the
/// distinction buys a caller nothing it did not already know.
pub const MAX_BODY: usize = 1 << 20;

/// The most body the dictation endpoint will read.
///
/// `bin/ayeaye`'s `MAX_AUDIO_BODY`, and the same thirty-two megabytes: a couple
/// of minutes of recorded audio is real data, where every other body here is a
/// pane id and a line of text. It is a separate limit rather than a raised
/// [`MAX_BODY`] because raising the one would let every other endpoint be handed
/// thirty-two megabytes of JSON to parse.
pub const MAX_AUDIO_BODY: usize = 32 << 20;

use crate::assets;
use crate::board;
use crate::config::Settings;
use crate::projects;
use crate::session;

/// Build the router.
///
/// Every path and method lands on the one handler, because the gates apply to
/// all of them equally: a per-route layer would have to be remembered again
/// for every endpoint the rest of this milestone adds, and the one that was
/// forgotten would be the hole.
pub fn router(settings: Arc<Settings>) -> Router {
    router_with_hub(settings, Arc::new(crate::hub::Hub::new()))
}

/// The real router with an explicitly configured RPC owner (also used by
/// isolated process tests). All ordinary authentication/origin gates apply.
pub fn router_with_butler(
    settings: Arc<Settings>,
    butler: Arc<crate::butler_rpc::Manager>,
) -> Router {
    let app = App::with_butler(Arc::clone(&settings), butler);
    app.hub.start(settings);
    Router::new().fallback(handle).with_state(app)
}

/// Router with a fixed speech provider, for isolated HTTP integration checks.
pub fn router_with_speech(settings: Arc<Settings>, speech: Arc<crate::speech::Speech>) -> Router {
    let mut app = App::over(settings);
    app.speech = speech;
    Router::new().fallback(handle).with_state(app)
}

fn router_with_hub(settings: Arc<Settings>, hub: Arc<crate::hub::Hub>) -> Router {
    Router::new()
        .fallback(handle)
        .with_state(App::running(settings, hub))
}

/// Everything the handler needs: what the server was told to be, and the
/// things it is running.
///
/// The picker is built here rather than handed in, so `router`'s signature is
/// unchanged and every server — every test — gets a registry of its own: two
/// tests searching at once must not supersede each other.
#[derive(Clone)]
pub struct App {
    settings: Arc<Settings>,
    hub: Arc<crate::hub::Hub>,
    projects: Arc<projects::Picker>,
    push: Option<Arc<Mutex<crate::push::Store>>>,
    settled: Option<Arc<Mutex<crate::settled::Store>>>,
    pins: Option<Arc<Mutex<crate::settled::Store>>>,
    butler: Arc<crate::butler_rpc::Manager>,
    speech: Arc<crate::speech::Speech>,
}

impl App {
    fn over(settings: Arc<Settings>) -> App {
        Self::with_butler(settings, crate::butler_rpc::Manager::from_env())
    }

    fn with_butler(settings: Arc<Settings>, butler: Arc<crate::butler_rpc::Manager>) -> App {
        let push = settings.push.clone();
        // shortcut: settled.json and pins.json ride drops_dir (the state dir in production); give them their own field if drops ever move.
        let keyed = |file| {
            settings
                .drops_dir
                .as_deref()
                .map(|dir| Arc::new(Mutex::new(crate::settled::Store::load(dir, file))))
        };
        let settled = keyed(crate::settled::FILE);
        let pins = keyed(crate::settled::PINS_FILE);
        butler.configure_app(
            crate::config::reachable(&settings.bind, settings.port),
            settings.token.clone(),
        );
        App {
            settings,
            hub: Arc::new(crate::hub::Hub::new()),
            projects: Arc::new(projects::Picker::new(projects::Settings::from_env())),
            push,
            settled,
            pins,
            butler,
            speech: Arc::new(crate::speech::Speech::new(
                crate::config::speech_endpoint(),
                std::time::Duration::from_secs(45),
            )),
        }
    }

    fn running(settings: Arc<Settings>, hub: Arc<crate::hub::Hub>) -> App {
        let mut app = App::over(Arc::clone(&settings));
        app.hub = hub;
        app.hub.start(settings);
        app
    }
}

/// So the handler can still ask for the settings on their own.
impl FromRef<App> for Arc<Settings> {
    fn from_ref(app: &App) -> Arc<Settings> {
        Arc::clone(&app.settings)
    }
}

/// Bind the address the settings resolved to.
///
/// Separate from [`serve`] so a test can ask for the port it actually got —
/// and so the binding a test exercises is this function rather than a line of
/// the test's own, which would prove only that the harness can bind.
pub async fn listen(settings: &Settings) -> std::io::Result<tokio::net::TcpListener> {
    tokio::net::TcpListener::bind(settings.address()).await
}

/// Serve on an already-bound listener until the process ends.
///
/// The listener is an argument rather than something built from [`Settings`]
/// here, so a test can bind port 0 and still know which port it got.
pub async fn serve(
    listener: tokio::net::TcpListener,
    settings: Arc<Settings>,
) -> std::io::Result<()> {
    serve_with_hub(listener, settings, Arc::new(crate::hub::Hub::new())).await
}

pub async fn serve_with_hub(
    listener: tokio::net::TcpListener,
    settings: Arc<Settings>,
    hub: Arc<crate::hub::Hub>,
) -> std::io::Result<()> {
    let settings = if settings.port == 0 {
        let mut actual = (*settings).clone();
        actual.port = listener.local_addr()?.port();
        Arc::new(actual)
    } else {
        settings
    };
    // No model sweeper any more. Letting go of an idle model is llama-swap's
    // decision now, and it is better placed to make it: it can see every model
    // on the machine, including the ones ayeaye is not asking for.
    axum::serve(listener, router_with_hub(settings, hub)).await
}

async fn handle(
    State(app): State<App>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    // Last, because it consumes the request. Taken here rather than in a route
    // of its own so that every gate below still runs before anything reads it.
    // The body, **unread**. `Bytes` here would have axum buffer it before
    // this function is entered, which would put the reading of an attacker's
    // body above the Host and CSRF gates rather than below them. Taking the
    // stream and draining it at the one place that wants it keeps the order
    // the daemon refuses in, and keeps a refused write costing nothing.
    body: Body,
) -> Response {
    let settings = Arc::clone(&app.settings);
    // The Host gate comes first and applies to everything, pages included:
    // it is what stops a page on an attacker's origin, resolving their name to
    // this address, from talking to this server at all.
    let host = header_str(&headers, header::HOST.as_str()).unwrap_or("");
    if !settings.allowed_hosts.allows(host) {
        return json(StatusCode::FORBIDDEN, r#"{"error":"forbidden"}"#);
    }

    // Then the CSRF gate, and before the token: the daemon's `do_POST` refuses
    // a bad Host and a bad Origin together, in one `_forbidden`, so a write
    // from another site is refused whatever token it carries and cannot be
    // told from a refused Host by its answer.
    if origin::gate(
        method.as_str(),
        header_str(&headers, SEC_FETCH_SITE),
        presented_origin(&headers),
        &settings.allowed_hosts,
    ) == Site::Cross
    {
        return json(StatusCode::FORBIDDEN, r#"{"error":"forbidden"}"#);
    }

    let query = Query::of(uri.query());
    let route = route::resolve(uri.path(), query.token.is_some());

    if route::gate(method.as_str(), route) == Gate::Token {
        let presented = auth::presented_token(
            header_str(&headers, auth::TOKEN_HEADER),
            header_str(&headers, header::COOKIE.as_str()),
        );
        if !auth::authorized(presented, &settings.token) {
            return json(StatusCode::UNAUTHORIZED, r#"{"error":"unauthorized"}"#);
        }
    }

    // Route pane operations only after the public gates have accepted them.
    // The spoke receives the request exactly as the browser sent it, including
    // the qualified id: it owns that id and is the only layer allowed to
    // validate membership or resolve it to a window.
    let mut body = body;
    if route == Route::Api && method == Method::GET && uri.path() == "/api/projects" {
        if let Some(host) = query.host.as_deref() {
            let Some(peer) = settings.peers.get(host) else {
                return json(StatusCode::BAD_REQUEST, r#"{"error":"unknown host"}"#);
            };
            if let Some(Transport::Http(base)) = peer.transport() {
                return forward(&settings, base, &method, &uri, &[]).await;
            }
        }
    }
    let query_pane = match (route, &method) {
        (Route::Pane, &Method::GET | &Method::HEAD) => query.id.as_deref(),
        (Route::Prompt, &Method::GET | &Method::HEAD) | (Route::Stream, &Method::GET) => {
            query.pane.as_deref()
        }
        (Route::Api, &Method::GET)
            if matches!(
                uri.path(),
                "/api/session" | "/api/message" | "/api/history" | "/api/crew" | "/api/diff"
            ) =>
        {
            query.pane.as_deref()
        }
        (Route::FilesPreview, &Method::GET | &Method::HEAD) => query.pane.as_deref(),
        _ => None,
    };
    if let Some(qualified) = query_pane
        && let Some(base) = remote(&settings, qualified)
    {
        if route == Route::Stream {
            return forward_stream(&settings, base, &method, &uri).await;
        }
        return forward(&settings, base, &method, &uri, &[]).await;
    }
    if matches!(
        route,
        Route::Answer
            | Route::Send
            | Route::Resize
            | Route::Spawn
            | Route::Start
            | Route::Kill
            | Route::Run
            | Route::FilesResolve
    ) && method == Method::POST
    {
        let bytes = match axum::body::to_bytes(body, MAX_BODY).await {
            Ok(bytes) => bytes,
            Err(_) => return refused(StatusCode::BAD_REQUEST, "bad body"),
        };
        let parsed = json::parse(core::str::from_utf8(&bytes).unwrap_or(""));
        if route == Route::FilesResolve && parsed.is_err() {
            return refused(StatusCode::BAD_REQUEST, "bad json");
        }
        let qualified = parsed.ok().and_then(|value| {
            value
                .get(if route == Route::Spawn {
                    "host"
                } else {
                    "pane"
                })
                .and_then(json::Value::text)
                .map(str::to_owned)
        });
        let destination = qualified.as_deref().and_then(|name| {
            if route == Route::Spawn {
                remote_host(&settings, name)
            } else {
                remote(&settings, name)
            }
        });
        if let Some(base) = destination {
            return forward(&settings, base, &method, &uri, &bytes).await;
        }
        body = Body::from(bytes);
    }

    match route {
        // The handshake is a GET. The daemon has no `do_POST` route for
        // /login, so a POST there falls through to 404 — answering one with a
        // Set-Cookie would be a divergence nobody asked for.
        Route::Login if method == Method::GET => log_in(&settings, &query),
        Route::Asset(asset) if method == Method::GET || method == Method::HEAD => {
            serve_asset(asset)
        }
        Route::Panes if method == Method::GET || method == Method::HEAD => {
            panes(&settings, &app.hub).await
        }
        Route::Pane if method == Method::GET || method == Method::HEAD => {
            terminal(&settings, &query).await
        }
        // Authenticated by the gate above, whatever it turns out to name. The
        // endpoints live in one module rather than on the router, so they
        // inherit every gate in this handler instead of each having to
        // remember them.
        // Which endpoint answers is decided here rather than in the core's
        // route table: the table's job is the *gate*, and by this line the
        // request has already passed it. What is left is which effect to have,
        // and effects are this crate's.
        //
        // The picker is named before the chain rather than joining it: it is
        // the one `/api/` answer that needs state the chain has no reference
        // to, and threading `App` through `api()` to spare one arm would put
        // the picker's cache in front of every endpoint that does not want it.
        Route::Api if method == Method::GET => match uri.path() {
            "/api/work/context" => json_owned(StatusCode::OK, work_context(&app).await.to_string()),
            "/api/crew" => crew(&settings, query.pane.as_deref().unwrap_or("")).await,
            "/api/diff" => {
                let (status, body) = crate::diff::answer(
                    &settings,
                    query.pane.as_deref().unwrap_or(""),
                    query.scope.as_deref(),
                    query.since.as_deref(),
                )
                .await;
                json_owned(status, body)
            }
            "/api/thumb" => thumb(&settings, uri.query()).await,
            "/api/prs" => match tuios_agent(&settings, query.pane.as_deref().unwrap_or("")).await {
                Some(Ok(Some(agent))) => json_owned(
                    StatusCode::OK,
                    crate::overview::conversation_prs(&settings, &agent).await,
                ),
                _ => json(StatusCode::NOT_FOUND, r#"{"error":"no such pane"}"#),
            },
            "/api/butler/chat" => json_owned(
                StatusCode::OK,
                serde_json::to_string(&app.butler.snapshot()).unwrap(),
            ),
            "/api/push/public-key" => push_public_key(&app),
            "/api/settled" => settled(&app, None).await,
            "/api/machines" => machines(&app, uri.query()).await,
            "/api/pins" => pins(&app, None).await,
            "/api/projects" => {
                // A TuiOS that cannot be asked leaves every project "not running".
                let live: Vec<String> = settings
                    .tuios
                    .agents()
                    .await
                    .map(|agents| agents.into_iter().map(|agent| agent.session).collect())
                    .unwrap_or_default();
                let body = app
                    .projects
                    .body(
                        query.q.as_deref().unwrap_or(""),
                        projects::DEFAULT_LIMIT,
                        &live,
                    )
                    .await;
                json_owned(StatusCode::OK, body)
            }
            _ => match api(&settings, &uri).await {
                Some((status, body)) => json_owned(status, body),
                None => json(StatusCode::NOT_FOUND, r#"{"error":"not found"}"#),
            },
        },
        Route::Prompt if method == Method::GET || method == Method::HEAD => {
            asked(&settings, query.pane.as_deref().unwrap_or("")).await
        }
        Route::Answer if method == Method::POST => answer(&settings, body).await,
        Route::Dictate if method == Method::POST => dictate(&settings, &query, body).await,
        Route::Voice if method == Method::GET || method == Method::HEAD => {
            json_body(settings.voice.probe().await.body())
        }
        Route::Overview if method == Method::GET || method == Method::HEAD => json_owned(
            StatusCode::OK,
            crate::overview::body(&settings, &app.hub).await,
        ),
        // Like the transcript stream, this is GET only: a HEAD on a body that
        // never ends would promise a lengthless response that cannot finish.
        Route::Events if method == Method::GET => events(settings, Arc::clone(&app.hub)),
        Route::Api if method == Method::POST && uri.path() == "/api/butler/speech" => {
            match axum::body::to_bytes(body, 32768).await {
                Ok(bytes) => match app.speech.synthesize(&bytes).await {
                    Ok(audio) => Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_TYPE, "audio/wav")
                        .header(header::CACHE_CONTROL, "no-store")
                        .body(Body::from(audio))
                        .unwrap(),
                    Err((status, error)) => refused(StatusCode::from_u16(status).unwrap(), error),
                },
                Err(_) => refused(StatusCode::BAD_REQUEST, "Speech request exceeds limit"),
            }
        }
        Route::Api if method == Method::POST && uri.path().starts_with("/api/butler/chat/") => {
            let action = uri.path().trim_start_matches("/api/butler/chat/");
            if !matches!(action, "start" | "send" | "interrupt" | "reset" | "confirm") {
                json(StatusCode::NOT_FOUND, r#"{"error":"not found"}"#)
            } else {
                match body_bytes(body).await {
                    Ok(bytes) => answered(app.butler.action(action, &bytes).await),
                    Err(response) => response,
                }
            }
        }
        Route::Api if method == Method::POST && uri.path() == "/api/drop" => {
            drop_upload(&settings, &uri, body).await
        }
        Route::Api if method == Method::POST && uri.path() == "/api/ramble" => {
            ramble(Arc::clone(&settings), &query, body).await
        }
        Route::Send if method == Method::POST => send(&settings, body).await,
        Route::Resize if method == Method::POST => resize(&settings, body).await,
        Route::Api if method == Method::POST && uri.path() == "/api/settled" => {
            settled(&app, Some(body)).await
        }
        Route::Api if method == Method::POST && uri.path() == "/api/pins" => {
            pins(&app, Some(body)).await
        }
        Route::Api if method == Method::POST => push_write(&app, uri.path(), body).await,
        // GET only, no HEAD: every other read answers HEAD from its GET
        // handler, but this body never ends, so a HEAD would hold the
        // connection open promising bytes that are defined never to come.
        // The daemon refuses HEAD outright, so 404 diverges from nothing.
        Route::Stream if method == Method::GET => stream(&settings, &query).await,
        // A write, and a POST — which is not incidental. The CSRF gate above
        // exempts GET and HEAD, so it is safe only while every write is a POST;
        // mounting this on a GET would put it outside that gate with no test
        // able to notice.
        //
        // The bytes are taken here rather than as a `Bytes` extractor so the
        // body is still unread until below the gates.
        Route::Spawn if method == Method::POST => match body_bytes(body).await {
            Ok(bytes) => answered(crate::agent::spawn(&settings, &bytes).await),
            Err(response) => response,
        },
        Route::Start if method == Method::POST => match body_bytes(body).await {
            Ok(bytes) => answered(crate::agent::start(&settings, &bytes).await),
            Err(response) => response,
        },
        Route::Ready if method == Method::GET || method == Method::HEAD => {
            json_owned(StatusCode::OK, crate::overview::ready(&settings).await)
        }
        Route::Kill if method == Method::POST => match body_bytes(body).await {
            Ok(bytes) => answered(crate::agent::kill(&settings, &bytes).await),
            Err(response) => response,
        },
        Route::Run if method == Method::POST => match body_bytes(body).await {
            Ok(bytes) => answered(crate::agent::run(&settings, &bytes).await),
            Err(response) => response,
        },
        // A POST, like every write — though this one writes nothing: the
        // reference is free text out of a transcript, and free text belongs
        // in a body. Gated by the POST rule either way.
        Route::FilesResolve if method == Method::POST => match read_body(body).await {
            Ok(asked) => {
                let (status, body) = crate::files::resolve(&settings, &asked).await;
                body_of(status, body)
            }
            Err(refusal) => refusal,
        },
        Route::FilesPreview if method == Method::GET || method == Method::HEAD => {
            preview(
                &settings,
                query.pane.as_deref().unwrap_or(""),
                query.path.as_deref().unwrap_or(""),
                query.line.as_deref().unwrap_or(""),
            )
            .await
        }
        // An `/api/` path that got this far is authenticated and simply does
        // not exist yet; an unknown path never needed a token to be told so;
        // and a method with no route here is the same answer the daemon gives.
        Route::Panes
        | Route::Pane
        | Route::Resize
        | Route::Prompt
        | Route::Answer
        | Route::Send
        | Route::Spawn
        | Route::Start
        | Route::Ready
        | Route::Kill
        | Route::Run
        | Route::Dictate
        | Route::Voice
        | Route::Overview
        | Route::FilesResolve
        | Route::FilesPreview
        | Route::Stream
        | Route::Events
        | Route::Api
        | Route::NotFound
        | Route::Login
        | Route::Asset(_) => json(StatusCode::NOT_FOUND, r#"{"error":"not found"}"#),
    }
}

/// The HTTP transport for a qualified id, if it names another machine.
fn remote<'a>(settings: &'a Settings, qualified: &str) -> Option<&'a str> {
    let (peer, _) = settings.peers.route(qualified).ok()?;
    match peer.transport() {
        None => None,
        Some(Transport::Http(url)) => Some(url),
    }
}

fn remote_host<'a>(settings: &'a Settings, host: &str) -> Option<&'a str> {
    match settings.peers.get(host)?.transport() {
        Some(Transport::Http(url)) => Some(url),
        None => None,
    }
}

async fn forward(
    settings: &Settings,
    base: &str,
    method: &Method,
    uri: &Uri,
    body: &[u8],
) -> Response {
    let path = uri
        .path_and_query()
        .map(|value| value.as_str())
        .unwrap_or_else(|| uri.path());
    match crate::peers::forward(base, &settings.token, method.as_str(), path, body).await {
        Ok(answer) => {
            let mut response = Response::builder()
                .status(StatusCode::from_u16(answer.status).unwrap_or(StatusCode::BAD_GATEWAY))
                .header(
                    header::CONTENT_TYPE,
                    answer
                        .content_type
                        .unwrap_or_else(|| HeaderValue::from_static("application/json")),
                )
                .header(header::CACHE_CONTROL, "no-store");
            if let Some(value) = answer.content_disposition {
                response = response.header(header::CONTENT_DISPOSITION, value);
            }
            if let Some(value) = answer.x_content_type_options {
                response = response.header(header::X_CONTENT_TYPE_OPTIONS, value);
            }
            if let Some(value) = answer.content_security_policy {
                response = response.header(header::CONTENT_SECURITY_POLICY, value);
            }
            response
                .body(Body::from(answer.body))
                .expect("peer response headers were parsed by http")
        }
        Err(why) => refused(StatusCode::BAD_GATEWAY, &format!("peer unreachable: {why}")),
    }
}

async fn forward_stream(settings: &Settings, base: &str, method: &Method, uri: &Uri) -> Response {
    let path = uri
        .path_and_query()
        .map(|value| value.as_str())
        .unwrap_or_else(|| uri.path());
    match crate::peers::stream(base, &settings.token, method.as_str(), path).await {
        Ok(answer) => {
            let mut response = Response::builder()
                .status(StatusCode::from_u16(answer.status).unwrap_or(StatusCode::BAD_GATEWAY));
            if let Some(value) = answer.content_type {
                response = response.header(header::CONTENT_TYPE, value);
            }
            if let Some(value) = answer.accel_buffering {
                response = response.header("x-accel-buffering", value);
            }
            response
                .body(Body::from_stream(answer.body))
                .expect("peer response headers were parsed by http")
        }
        Err(why) => refused(StatusCode::BAD_GATEWAY, &format!("peer unreachable: {why}")),
    }
}

fn push_public_key(app: &App) -> Response {
    let Some(store) = &app.push else {
        return refused(StatusCode::SERVICE_UNAVAILABLE, "push state unavailable");
    };
    match store
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .public_key()
    {
        Ok(key) => body_of(
            StatusCode::OK,
            format!(r#"{{"publicKey":{}}}"#, json::string(&key)),
        ),
        Err(why) => refused(StatusCode::INTERNAL_SERVER_ERROR, &why.to_string()),
    }
}

async fn drop_upload(settings: &Settings, uri: &Uri, body: Body) -> Response {
    let name = form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
        .find(|(key, _)| key == "name")
        .map(|(_, value)| value.into_owned())
        .unwrap_or_default();
    if !crate::drops::valid_name(&name) {
        return refused(
            StatusCode::BAD_REQUEST,
            "Choose a safe filename (letters, numbers, spaces, dots, dashes or underscores)",
        );
    }
    let Ok(bytes) = axum::body::to_bytes(body, crate::drops::MAX_BYTES).await else {
        return refused(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Files must be at most 10 MiB",
        );
    };
    if bytes.is_empty() {
        return refused(StatusCode::BAD_REQUEST, "Choose a nonempty file");
    }
    match crate::drops::upload(settings.paste_token_file.as_deref(), &name, &bytes).await {
        Ok(url) => json_body(format!(r#"{{"url":{}}}"#, json::string(&url))),
        Err(why) => refused(StatusCode::BAD_GATEWAY, why),
    }
}

/// The settled inbox keys: a GET reads them, a POST settles or unsettles one
/// key and answers the list it left.
async fn settled(app: &App, body: Option<Body>) -> Response {
    keyed(app.settled.as_ref(), body, "settled", "settled").await
}

/// The pinned pane ids, oldest first: a GET reads them, a POST pins or
/// unpins one and answers the list it left.
async fn pins(app: &App, body: Option<Body>) -> Response {
    keyed(app.pins.as_ref(), body, "pinned", "pins").await
}

/// One keyed store over HTTP: `field` is the body's boolean, `list` the
/// answer's array.
async fn keyed(
    store: Option<&Arc<Mutex<crate::settled::Store>>>,
    body: Option<Body>,
    field: &str,
    list: &str,
) -> Response {
    let change = match body {
        Some(body) => match body_bytes(body).await {
            Ok(bytes) => match crate::settled::parse(&bytes, field) {
                Ok(change) => Some(change),
                Err(why) => return refused(StatusCode::BAD_REQUEST, &why),
            },
            Err(response) => return response,
        },
        None => None,
    };
    let Some(store) = store else {
        return refused(
            StatusCode::SERVICE_UNAVAILABLE,
            &format!("{list} state unavailable"),
        );
    };
    let mut store = store
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((key, on)) = change {
        if let Err(why) = store.set(&key, on) {
            return refused(StatusCode::INTERNAL_SERVER_ERROR, &why.to_string());
        }
    }
    body_of(
        StatusCode::OK,
        serde_json::json!({ list: store.keys() }).to_string(),
    )
}

async fn push_write(app: &App, path: &str, body: Body) -> Response {
    if !matches!(path, "/api/push/subscribe" | "/api/push/unsubscribe") {
        return json(StatusCode::NOT_FOUND, r#"{"error":"not found"}"#);
    }
    let Ok(bytes) = axum::body::to_bytes(body, MAX_BODY).await else {
        return refused(StatusCode::BAD_REQUEST, "bad body");
    };
    let Some(store) = &app.push else {
        return refused(StatusCode::SERVICE_UNAVAILABLE, "push state unavailable");
    };
    let mut store = store
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let result = if path == "/api/push/subscribe" {
        serde_json::from_slice::<crate::push::SubscriptionInput>(&bytes)
            .map(crate::push::Subscription::from)
            .map_err(|_| "bad subscription".to_string())
            .and_then(|subscription| {
                if subscription.endpoint.is_empty()
                    || subscription.p256dh.is_empty()
                    || subscription.auth.is_empty()
                {
                    return Err("endpoint, p256dh and auth required".to_string());
                }
                store.upsert(subscription).map_err(|why| why.to_string())
            })
    } else {
        serde_json::from_slice::<crate::push::Unsubscribe>(&bytes)
            .map_err(|_| "bad unsubscribe".to_string())
            .and_then(|asked| {
                if asked.endpoint.is_empty() {
                    return Err("endpoint required".to_string());
                }
                store.remove(&asked.endpoint).map_err(|why| why.to_string())
            })
    };
    match result {
        Ok(()) => body_of(StatusCode::OK, r#"{"ok":true}"#.to_string()),
        Err(why) if why.contains("required") || why.starts_with("bad ") => {
            refused(StatusCode::BAD_REQUEST, &why)
        }
        Err(why) => refused(StatusCode::INTERNAL_SERVER_ERROR, &why),
    }
}

/// Every `/api/` endpoint, asked in turn until one of them owns the path.
///
/// A chain rather than a router. Each module keeps its own paths, and all of
/// them inherit the gates the handler above has already applied; an endpoint
/// mounted with `.route(…)` would skip every one of those and no test would
/// catch it. `None` from all of them is the handler's 404 — a path nobody has
/// written yet is still gated rather than open by omission.
async fn api(settings: &Settings, uri: &Uri) -> Option<(StatusCode, String)> {
    if let Some(answered) = board::answer(settings, uri.path(), uri.query()).await {
        return Some(answered);
    }
    if let Some(answered) = session::answer(settings, uri.path(), uri.query()).await {
        return Some(answered);
    }
    if let Some(answered) = crate::drops::answer(settings, uri.path(), uri.query()).await {
        return Some(answered);
    }
    crate::transcript::answer(settings, uri.path(), uri.query()).await
}

/// `GET /api/thumb?url=<paste link>`: a small WebP of a drop, cached for good
/// (a paste link never changes what it holds). 404 sends the client to the full image.
async fn thumb(settings: &Settings, query: Option<&str>) -> Response {
    let link = form_urlencoded::parse(query.unwrap_or("").as_bytes())
        .find(|(key, _)| key == "url")
        .map(|(_, value)| value.into_owned())
        .unwrap_or_default();
    let made = match settings.drops_dir.as_deref() {
        Some(dir) => crate::drops::thumb(dir, &link).await,
        None => None,
    };
    match made {
        Some(bytes) => build(
            StatusCode::OK,
            ayeaye_core::files::mime("t.webp").expect("webp is an image type"),
            Body::from(bytes),
            |mut r| {
                if let Some(headers) = r.headers_mut() {
                    headers.insert(
                        header::CACHE_CONTROL,
                        header::HeaderValue::from_static("private, max-age=31536000, immutable"),
                    );
                }
                r
            },
        ),
        None => refused(StatusCode::NOT_FOUND, "no thumbnail"),
    }
}

/// An answer one of the write endpoints decided on.
///
/// The status comes back as a number rather than a `StatusCode` so that
/// `crate::agent` names no HTTP type and can be driven without one.
fn answered(answered: crate::agent::Answered) -> Response {
    let status = StatusCode::from_u16(answered.status)
        .expect("the endpoints answer 200 or 400 and nothing else");
    build(
        status,
        "application/json",
        Body::from(answered.body),
        |response| response,
    )
}

/// The one-time handshake: a token in the query becomes a cookie.
fn log_in(settings: &Settings, query: &Query) -> Response {
    if !auth::authorized(query.token.as_deref(), &settings.token) {
        return json(StatusCode::UNAUTHORIZED, r#"{"error":"unauthorized"}"#);
    }
    let next = login::safe_next(query.next.as_deref().unwrap_or("/"));
    // The cookie carries the *configured* token, not the presented one. They
    // are equal by the line above, and taking the configured one means a
    // future change to how tokens are compared cannot echo attacker input.
    build(
        StatusCode::SEE_OTHER,
        "text/plain",
        Body::empty(),
        |response| {
            response
                .header(header::LOCATION, next)
                .header(header::SET_COOKIE, login::set_cookie(&settings.token))
        },
    )
}

/// Every host this daemon knows: itself first, then each hub spoke as that
/// spoke describes itself. `?here=1` is the spoke's half: only itself, so two
/// hubs asking each other cannot loop. A spoke the hub already holds as down is
/// answered from that state without asking, so a dead spoke costs no wait.
async fn machines(app: &App, query: Option<&str>) -> Response {
    let here_only = form_urlencoded::parse(query.unwrap_or("").as_bytes())
        .any(|(key, value)| key == "here" && value == "1");
    let peers = if here_only {
        &[][..]
    } else {
        app.settings.peers.peers()
    };
    let asked: Vec<_> = peers
        .iter()
        .filter_map(|peer| {
            let Transport::Http(base) = peer.transport()?;
            let name = peer.name().as_str().to_string();
            Some(match app.hub.down(&name) {
                Some(why) => Err(unreachable(&app.hub, name, why)),
                None => Ok((
                    name.clone(),
                    tokio::spawn(spoke_machine(
                        Arc::clone(&app.settings),
                        Arc::clone(&app.hub),
                        name,
                        base.clone(),
                    )),
                )),
            })
        })
        .collect();
    let mut machines = vec![this_machine(&app.settings).await];
    for spoke in asked {
        machines.push(match spoke {
            Err(entry) => entry,
            Ok((name, task)) => task.await.unwrap_or_else(|why| {
                unreachable(&app.hub, name, format!("asking it failed: {why}"))
            }),
        });
    }
    json_owned(
        StatusCode::OK,
        serde_json::json!({ "machines": machines }).to_string(),
    )
}

/// The one tuios session fields the machines view shows; the rest are ignored.
#[derive(serde::Deserialize, serde::Serialize)]
struct Listed {
    name: String,
    #[serde(rename(deserialize = "window_count", serialize = "windows"))]
    windows: u64,
    attached: bool,
}

async fn this_machine(settings: &Settings) -> serde_json::Value {
    let listed = settings
        .tuios
        .ask(&["ls", "--json"])
        .await
        .map_err(|why| why.to_string())
        .and_then(|said| {
            serde_json::from_str::<Vec<Listed>>(&said)
                .map_err(|why| format!("tuios: unreadable session list: {why}"))
        });
    let (sessions, error) = match listed {
        Ok(sessions) => (sessions, None),
        Err(why) => (Vec::new(), Some(why)),
    };
    serde_json::json!({
        "host": settings.peers.here().name().as_str(),
        "here": true,
        "up": true,
        "error": error,
        "last_seen": null,
        "version": ayeaye_core::VERSION,
        "sessions": sessions,
        "llama": serde_json::from_str::<serde_json::Value>(&settings.voice.probe().await.body())
            .unwrap_or(serde_json::Value::Null),
    })
}

/// A spoke's own entry, named as this hub knows it; unreachable when it
/// cannot give one.
async fn spoke_machine(
    settings: Arc<Settings>,
    hub: Arc<crate::hub::Hub>,
    name: String,
    base: String,
) -> serde_json::Value {
    let asked = crate::peers::forward(&base, &settings.token, "GET", "/api/machines?here=1", &[])
        .await
        .map_err(|why| why.to_string());
    match &asked {
        // It answered, so it is up; it only cannot list its machines.
        Ok(reply) if reply.status == 404 => {
            let why = format!("ayeaye on {name} is too old to list its machines");
            return serde_json::json!({
                "host": name,
                "here": false,
                "up": true,
                "error": why,
                "last_seen": null,
                "version": null,
                "sessions": [],
                "llama": null,
            });
        }
        // Anything else, such as a proxy's 502 for a dead ayeaye, is not an answer.
        Ok(reply) if reply.status != 200 => {
            let why = format!(
                "ayeaye on {name} answered HTTP {} when asked for its machines",
                reply.status
            );
            return unreachable(&hub, name, why);
        }
        _ => {}
    }
    let asked = asked.map(|reply| reply.body).and_then(|body| {
        serde_json::from_slice::<serde_json::Value>(&body)
            .ok()
            .and_then(|mut body| {
                body.get_mut("machines")?
                    .get_mut(0)
                    .map(serde_json::Value::take)
            })
            .filter(serde_json::Value::is_object)
            .ok_or_else(|| "peer sent no machine".to_string())
    });
    match asked {
        Ok(mut entry) => {
            entry["host"] = name.into();
            entry["here"] = false.into();
            entry
        }
        Err(why) => unreachable(&hub, name, why),
    }
}

/// A spoke that gave no entry: down, last seen when the hub last heard it.
fn unreachable(hub: &crate::hub::Hub, name: String, why: String) -> serde_json::Value {
    serde_json::json!({
        "here": false,
        "up": false,
        "error": why,
        "last_seen": hub.last_seen(&name),
        "version": null,
        "sessions": [],
        "llama": null,
        "host": name,
    })
}

/// Every live pane on this machine, with every id already qualified.
///
/// A TuiOS that could not be asked is answered as an empty list *carrying the
/// reason*, at 200 rather than 500. The panel polls this every couple of
/// seconds and has to keep rendering; what it must never do is show an empty
/// list that means "nothing needs you" when the truth is "I could not look".
///
/// **Nothing reads that field yet.** `share/app.html` checks only that `panes`
/// is an array, so today the reason reaches the journal and no further; the
/// panel learning to render it is a change to a file the Python daemon is still
/// serving, and belongs to the ticket that retires that daemon. The field is
/// here now because the alternative — adding it later — means every endpoint
/// written in between decides for itself what a failure looks like.
async fn panes(settings: &Settings, hub: &crate::hub::Hub) -> Response {
    let here = settings.peers.here().name();
    // The follower's snapshot when it has one: the panel polls this every couple of seconds.
    let read = match settings.tuios.latest() {
        Some(snapshot) => Ok(snapshot.agents.clone()),
        None => settings.tuios.agents().await,
    };
    let body = match read {
        Ok(agents) => {
            let panes: Vec<_> = agents
                .iter()
                .filter_map(|agent| ayeaye_core::tuios::pane(here, agent))
                .collect();
            ayeaye_core::pane::panes_body(here, &panes, None)
        }
        Err(trouble) => {
            eprintln!("ayeaye: {trouble}");
            ayeaye_core::pane::panes_body(here, &[], Some(&trouble.to_string()))
        }
    };
    let body = ayeaye_core::overview::panes(&body, &hub.hosts());
    build(
        StatusCode::OK,
        "application/json",
        Body::from(body),
        |response| response,
    )
}

/// One TuiOS agent's terminal view, always the whole screen.
async fn terminal(settings: &Settings, query: &Query) -> Response {
    let Some(asked) = query.id.as_deref() else {
        return json(StatusCode::BAD_REQUEST, r#"{"error":"no pane"}"#);
    };
    if let Some(found) = tuios_agent(settings, asked).await {
        // Watching the pane is what keeps the phone's fit.
        settings.tuios.fits.touch(asked);
        return tuios_terminal(settings, query.history, found).await;
    }
    json(StatusCode::NOT_FOUND, r#"{"error":"no such pane"}"#)
}

/// The TuiOS agent a qualified id names: `None` when the id is not a TuiOS
/// window on this machine.
async fn tuios_agent(
    settings: &Settings,
    qualified: &str,
) -> Option<Result<Option<ayeaye_core::tuios::Agent>, crate::tuios::Trouble>> {
    match crate::tuios::resolve(settings, qualified).await {
        crate::tuios::Named::Window(found) => Some(found),
        _ => None,
    }
}

/// A TuiOS agent's screen and scrollback, in colour, in the whole-text shape.
async fn tuios_terminal(
    settings: &Settings,
    history: bool,
    found: Result<Option<ayeaye_core::tuios::Agent>, crate::tuios::Trouble>,
) -> Response {
    let agent = match found {
        Ok(Some(agent)) => agent,
        Ok(None) => return json(StatusCode::NOT_FOUND, r#"{"error":"no such pane"}"#),
        Err(trouble) => {
            eprintln!("ayeaye: {trouble}");
            return json_body(refusal(&trouble.to_string()));
        }
    };
    match settings.tuios.view(&agent, history).await {
        Ok(raw) => {
            let lines = pane::lines(&raw);
            let more = !history && lines.len() >= pane::POLL_LINES;
            json_body(pane::whole_body(&pane::whole(&lines), more))
        }
        Err(trouble) => {
            eprintln!("ayeaye: {trouble}");
            json_body(refusal(&trouble.to_string()))
        }
    }
}

/// Hold a TuiOS pane at the phone's size (`{pane, cols, rows}`), or give it
/// its own size back (`{pane, release: true}`). See [`crate::fit`].
async fn resize(settings: &Settings, body: Body) -> Response {
    let Ok(bytes) = axum::body::to_bytes(body, MAX_BODY).await else {
        return refused(StatusCode::BAD_REQUEST, "bad body");
    };
    let Ok(asked) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return refused(StatusCode::BAD_REQUEST, "bad json");
    };
    let Some(named) = asked.get("pane").and_then(serde_json::Value::as_str) else {
        return refused(StatusCode::BAD_REQUEST, "no pane");
    };
    if asked.get("release").and_then(serde_json::Value::as_bool) == Some(true) {
        let released = settings.tuios.fits.release(named);
        return json_body(format!("{{\"ok\":true,\"released\":{released}}}"));
    }
    let (Some(cols), Some(rows)) = (
        asked.get("cols").and_then(serde_json::Value::as_u64),
        asked.get("rows").and_then(serde_json::Value::as_u64),
    ) else {
        return refused(StatusCode::BAD_REQUEST, "bad size");
    };
    let agent = match tuios_agent(settings, named).await {
        Some(Ok(Some(agent))) => agent,
        Some(Err(trouble)) => return json_body(refusal(&trouble.to_string())),
        _ => return refused(StatusCode::NOT_FOUND, "no such pane"),
    };
    let (cols, rows) = crate::fit::clamp(cols, rows);
    match settings
        .tuios
        .fits
        .hold(crate::fit::socket(), named, &agent, (cols, rows))
        .await
    {
        Ok(()) => json_body(format!("{{\"ok\":true,\"cols\":{cols},\"rows\":{rows}}}")),
        Err(why) => {
            eprintln!("ayeaye: fit: {why}");
            json_body(refusal(&why))
        }
    }
}

/// Type into a TuiOS agent. Text goes as one argv word. CRLF becomes LF, and
/// any control character but `\n` and `\t` is refused. One-line text is typed;
/// text with `\n` or `\t` is pasted, because a typed `\n` is Enter and would
/// submit the first line early. The paste is one bracketed block only when the
/// program in the pane has bracketed paste on, as every agent harness does, so
/// such text is refused for a pane no harness runs.
async fn tuios_send(
    settings: &Settings,
    found: Result<Option<ayeaye_core::tuios::Agent>, crate::tuios::Trouble>,
    asked: &json::Value,
    text: &str,
) -> Response {
    let agent = match found {
        Ok(Some(agent)) => agent,
        Ok(None) => return refused(StatusCode::BAD_REQUEST, "no such pane"),
        Err(trouble) => {
            eprintln!("ayeaye: {trouble}");
            return refused(StatusCode::INTERNAL_SERVER_ERROR, &trouble.to_string());
        }
    };
    let queued = asked.get("queue").is_some_and(json::Value::truthy);
    // No prompt parsing for TuiOS: its own state says whether it is blocked. A
    // queued message never types over a prompt, so it waits instead of refusing.
    if !queued && let Some(refusal) = voice_meets_a_waiting_agent(asked, &agent) {
        return refusal;
    }
    let text = match ayeaye_core::agent::sendable(text) {
        Ok(text) => text,
        Err(why) => return refused(StatusCode::BAD_REQUEST, why),
    };
    let pasted = ayeaye_core::agent::spans_lines(&text);
    if pasted && agent.harness.is_empty() {
        return refused(
            StatusCode::BAD_REQUEST,
            ayeaye_core::agent::refused::NO_HARNESS_FOR_LINES,
        );
    }
    // Queued: tuios types it once the agent is at rest, never over a prompt it
    // waits on. Without `queue`, typing stays direct (phone, prompt answers).
    if queued {
        return match settings.tuios.queue(&agent, &text).await {
            Ok(()) => body_of(StatusCode::OK, r#"{"ok":true,"queued":true}"#.to_string()),
            Err(trouble) => refused(StatusCode::INTERNAL_SERVER_ERROR, &trouble.to_string()),
        };
    }
    let enter = asked.get("enter").is_some_and(json::Value::truthy);
    let prompt = enter && agent.harness == "codex";
    let typed = if prompt {
        settings.tuios.send_prompt(&agent, &text).await
    } else if pasted {
        settings.tuios.paste_text(&agent, &text).await
    } else {
        settings.tuios.send_text(&agent, &text).await
    };
    if let Err(trouble) = typed {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, &trouble.to_string());
    }
    // If this fails the text is already typed; the client sees the refusal.
    if enter
        && !prompt
        && let Err(trouble) = settings.tuios.submit(&agent).await
    {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, &trouble.to_string());
    }
    body_of(StatusCode::OK, r#"{"ok":true}"#.to_string())
}

/// The voice gate for a TuiOS agent whose prompt cannot be judged: TuiOS's own
/// state says whether it is blocked, and a blocked agent is answered at the desk.
fn voice_meets_a_waiting_agent(
    asked: &json::Value,
    agent: &ayeaye_core::tuios::Agent,
) -> Option<Response> {
    (from_voice(asked) && ayeaye_core::tuios::needs_input(agent)).then(|| {
        refused(
            StatusCode::FORBIDDEN,
            "desk-only: this agent is waiting for an answer",
        )
    })
}

/// A TuiOS agent's prompt and the attention item that says it has one: `None`
/// when the agent is not asking or TuiOS cannot answer the prompt.
async fn tuios_peeked(
    settings: &Settings,
    agent: &ayeaye_core::tuios::Agent,
) -> Result<Option<ayeaye_core::tuios::Peeked>, crate::tuios::Trouble> {
    let attention = settings.tuios.attention().await?;
    match ayeaye_core::tuios::asking(&attention, &agent.window) {
        Some(item) => settings.tuios.peek(agent, Some(item)).await,
        None => Ok(None),
    }
}

/// GET /api/prompt for a TuiOS agent: the neutral prompt object from a fresh
/// peek, null when it is not asking (or is not listed), a refusal when TuiOS
/// could not be asked.
async fn tuios_asked(
    settings: &Settings,
    found: Result<Option<ayeaye_core::tuios::Agent>, crate::tuios::Trouble>,
) -> Response {
    let agent = match found {
        Ok(Some(agent)) => agent,
        Ok(None) => return body_of(StatusCode::OK, prompt::body(None)),
        Err(trouble) => return refused(StatusCode::INTERNAL_SERVER_ERROR, &trouble.to_string()),
    };
    match tuios_peeked(settings, &agent).await {
        Ok(Some(peeked)) => body_of(StatusCode::OK, prompt::wrapped(&peeked.object)),
        Ok(None) => body_of(StatusCode::OK, prompt::body(None)),
        Err(trouble) => refused(StatusCode::INTERNAL_SERVER_ERROR, &trouble.to_string()),
    }
}

/// POST /api/answer for a TuiOS agent. A digit is one `respond`, naming the
/// prompt it was looked at under, so an answer to a prompt that has since
/// changed is refused rather than landing on the new one. Any other key is one
/// `send-keys`, from the closed list in [`ayeaye_core::tuios::key`].
async fn tuios_answer(
    settings: &Settings,
    found: Result<Option<ayeaye_core::tuios::Agent>, crate::tuios::Trouble>,
    asked: &json::Value,
) -> Response {
    let agent = match found {
        Ok(Some(agent)) => agent,
        Ok(None) => return refused(StatusCode::BAD_REQUEST, "no such pane"),
        Err(trouble) => return refused(StatusCode::INTERNAL_SERVER_ERROR, &trouble.to_string()),
    };
    let key = text_of(asked, "key");
    // A digit answers the prompt with `respond`; anything else is one key press.
    let digit = key.len() == 1 && matches!(key.as_bytes()[0], b'1'..=b'9');
    let pressed = match (digit, ayeaye_core::tuios::key(key)) {
        (true, _) => None,
        (false, Some(word)) => Some(word),
        (false, None) => {
            return refused(
                StatusCode::BAD_REQUEST,
                "not a key TuiOS can press: an option number, a named key or one character",
            );
        }
    };
    // An answer was chosen against one prompt; without its id it could land on the next.
    if digit && text_of(asked, "prompt").is_empty() {
        return refused(
            StatusCode::CONFLICT,
            if from_voice(asked) {
                "say the answer again: the prompt it was for is not named"
            } else {
                "the prompt this answers is not named: look again"
            },
        );
    }
    // A named key needs no prompt, but a spoken one still meets the voice gate.
    let peeked = if digit || from_voice(asked) {
        match tuios_peeked(settings, &agent).await {
            Ok(Some(peeked)) => Some(peeked),
            Ok(None) if digit => return refused(StatusCode::CONFLICT, "no prompt to answer"),
            // No prompt to judge, so a spoken key falls back to the agent's state.
            Ok(None) => match voice_meets_a_waiting_agent(asked, &agent) {
                Some(refusal) => return refusal,
                None => None,
            },
            Err(trouble) => {
                return refused(StatusCode::INTERNAL_SERVER_ERROR, &trouble.to_string());
            }
        }
    } else {
        None
    };
    if let Some(peeked) = &peeked {
        let named = text_of(asked, "prompt");
        if !named.is_empty() && named != peeked.id {
            return refused(StatusCode::CONFLICT, "the prompt changed: look again");
        }
        if from_voice(asked) && risk::classify(&peeked.prompt) == Verdict::Desk {
            return refused(
                StatusCode::FORBIDDEN,
                "desk-only: this prompt cannot be answered by voice",
            );
        }
    }
    let sent = match (&pressed, &peeked) {
        (Some(word), _) => settings.tuios.send_key(&agent, word).await,
        (None, Some(peeked)) => settings.tuios.respond(&agent, &peeked.id, key).await,
        (None, None) => unreachable!("a digit without a prompt was refused above"),
    };
    match sent {
        Ok(()) => body_of(
            StatusCode::OK,
            format!(r#"{{"ok":true,"sent":{}}}"#, json::string(key)),
        ),
        Err(trouble) => refused(StatusCode::INTERNAL_SERVER_ERROR, &trouble.to_string()),
    }
}

/// What this server says when it could not look.
///
/// Escaped, because the reason is whatever the backend wrote and a quote in it would
/// otherwise end the string that carries it.
fn refusal(why: &str) -> String {
    format!("{{\"error\":{}}}", ayeaye_core::json::string(why))
}

/// A JSON body this server built at runtime.
fn json_body(text: String) -> Response {
    build(
        StatusCode::OK,
        "application/json",
        Body::from(text),
        |response| response,
    )
}

/// One pane's transcript as server-sent events: backlog, then live rows.
///
/// A pane with no session behind it — including no pane named at all — is the
/// daemon's 404 `{"kind":null}`, so the panel can tell "not an agent" from a
/// broken server without parsing an error string.
///
/// The success response is the one body in this server that never ends: no
/// Content-Length, the frames written as they happen, and the connection is
/// the lifetime. `X-Accel-Buffering: no` is for the proxy in front — a
/// buffered event stream is a transcript that arrives when the conversation
/// is over. The daemon sends `Cache-Control: no-cache` here; this server
/// keeps its blanket `no-store`, which refuses strictly more caching.
async fn stream(settings: &Settings, query: &Query) -> Response {
    let found = match query.pane.as_deref() {
        Some(pane) => crate::session::resolve(settings, pane).await,
        None => None,
    };
    let Some(found) = found else {
        return json(StatusCode::NOT_FOUND, r#"{"kind":null}"#);
    };
    streaming(crate::transcript::frames(
        found.kind,
        found.id,
        found.path,
        crate::transcript::backlog_limit(|name| std::env::var(name).ok()),
        crate::transcript::POLL,
        None,
    ))
}

/// The event-stream response around an already-running tail.
///
/// Split from [`stream`] so the response's shape — the content type, the
/// unbuffered-proxy header, and above all the *absence* of a Content-Length —
/// is a fact a test can hold without a session to stream. The body's length
/// is unknown by construction, which is what keeps hyper from ever writing
/// one: the stream ends when the connection does.
fn streaming(frames: crate::transcript::Frames) -> Response {
    event_stream(frames)
}

/// The overview as server-sent snapshots, with the same transport properties
/// as a transcript stream.
fn events(settings: Arc<Settings>, hub: Arc<crate::hub::Hub>) -> Response {
    event_stream(crate::overview::frames(settings, hub))
}

fn event_stream(
    frames: impl futures_core::Stream<Item = Result<String, std::convert::Infallible>> + Send + 'static,
) -> Response {
    build(
        StatusCode::OK,
        "text/event-stream",
        Body::from_stream(frames),
        |response| response.header("x-accel-buffering", "no"),
    )
}

/// The question one TuiOS agent is stopped on, or a null prompt.
///
/// A null prompt for an agent TuiOS does not list: `share/app.html`'s
/// `pollPrompt` keeps its last card on a failed request, so refusing would
/// leave a dead agent's question on screen. An id that is not a TuiOS window
/// at all is refused.
async fn asked(settings: &Settings, qualified: &str) -> Response {
    if let Some(found) = tuios_agent(settings, qualified).await {
        return tuios_asked(settings, found).await;
    }
    refused(StatusCode::BAD_REQUEST, "no such pane")
}

/// Press one key in one pane.
///
/// A digit is sent on its own and never with Enter: claude's multi-select uses
/// digits to toggle checkboxes and Enter to submit, so pairing them toggled and
/// submitted in a single tap. Confirming is always a second act — which is also
/// what you want from a remote that can approve `git restore`.
async fn answer(settings: &Settings, body: Body) -> Response {
    let asked = match read_body(body).await {
        Ok(asked) => asked,
        Err(refusal) => return refusal,
    };
    if let Some(found) = tuios_agent(settings, text_of(&asked, "pane")).await {
        return tuios_answer(settings, found, &asked).await;
    }
    refused(StatusCode::BAD_REQUEST, "no such pane")
}

/// Observe only the session owned by this validated pane.
async fn crew(settings: &Settings, target: &str) -> Response {
    if target.trim().is_empty() {
        return refused(StatusCode::BAD_REQUEST, "no pane");
    }
    let Some(session) = crate::session::resolve(settings, target).await else {
        return json_owned(StatusCode::OK, serde_json::json!({"pane":target,"parent":null,"children":[],"error":"Session identity unknown","observed_at":crate::crew::now()}).to_string());
    };
    let root = settings.agents.crew_root(session.kind).to_path_buf();
    let target = target.to_string();
    match tokio::task::spawn_blocking(move || crate::crew::observe(&root, &session, &target)).await
    {
        Ok(body) => json_owned(StatusCode::OK, body.to_string()),
        Err(_) => refused(StatusCode::INTERNAL_SERVER_ERROR, "Crew observation failed"),
    }
}

async fn work_context(app: &App) -> serde_json::Value {
    use serde_json::{Value, json};
    let settings = &app.settings;
    let observed_at = crate::crew::now();
    // Raw observations only: this read cannot invoke a summary model.
    let overview = match crate::overview::cards(settings).await {
        Ok(cards) => ayeaye_core::overview::body(
            settings.peers.here().name(),
            &cards,
            false,
            &settings.notify_states,
            None,
        ),
        Err(error) => ayeaye_core::overview::body(
            settings.peers.here().name(),
            &[],
            false,
            &settings.notify_states,
            Some(&error.to_string()),
        ),
    };
    let overview = ayeaye_core::overview::merge(&overview, &app.hub.hosts());
    let (_, board) = board::answer(settings, "/api/cliban/board", None)
        .await
        .unwrap();
    let mut value = json!({"observed_at":observed_at,"untrusted_data":true,
        "scope":"all hosts; board on source_host", "source_host":settings.peers.here().name().as_str(),
        "overview":serde_json::from_str::<Value>(&overview).unwrap_or(json!({"error":"Unreadable overview"})),
        "board":serde_json::from_str::<Value>(&board).unwrap_or(json!({"error":"Unreadable board"})),
        "sources":[{"label":"Work","href":"/#work"},{"label":"Board","href":"/board"}],
        "meaning":"Waiting is an observed turn handoff. Board review is not merged or deployed. Pane delivery is not agent acceptance."});
    value["board"]["source_host"] = json!(settings.peers.here().name().as_str());
    // Bound the model-facing snapshot without silently dropping evidence.
    for (section, list, limit) in [
        ("overview", "panes", 64),
        ("board", "projects", 64),
        ("board", ayeaye_core::board::MILESTONES, 64),
        ("board", "issues", 128),
    ] {
        if let Some(rows) = value[section][list].as_array_mut() {
            let cut = rows.len() > limit;
            rows.truncate(limit);
            for row in rows {
                if let Some(object) = row.as_object_mut() {
                    object.retain(|key, _| {
                        key != ayeaye_core::board::DESCRIPTION
                            && !matches!(key.as_str(), "spec" | "plan" | "activity")
                    });
                    for field in object.values_mut() {
                        if let Some(text) = field.as_str() {
                            *field = json!(text.chars().take(2000).collect::<String>());
                        }
                    }
                }
            }
            if cut {
                value[section]["truncated"] = json!(true);
            }
        }
    }
    if value.to_string().len() > 128 * 1024 {
        return json!({"observed_at":crate::crew::now(),"error":"Work context exceeds size limit","sources":value["sources"]});
    }
    value
}

/// Type some text into one pane, and submit it only if asked to.
async fn send(settings: &Settings, body: Body) -> Response {
    let asked = match read_body(body).await {
        Ok(asked) => asked,
        Err(refusal) => return refusal,
    };
    let named = text_of(&asked, "pane");
    let text = text_of(&asked, "text");
    if named.trim().is_empty() || text.is_empty() {
        return refused(StatusCode::BAD_REQUEST, "pane and text required");
    }
    if let Some(found) = tuios_agent(settings, named).await {
        return tuios_send(settings, found, &asked, text).await;
    }
    refused(StatusCode::BAD_REQUEST, "no such pane")
}

/// Whether this request declared itself spoken into a phone rather than
/// typed at a desk.
///
/// Exactly `"origin":"voice"`, and nothing softer: a body that leaves the
/// field out, misspells it, or sends any other value is not voice-originated
/// and takes today's path unchanged, byte for byte. No existing client says
/// this — the field is new — so nothing that ships today is affected, and
/// nothing a client fails to send can accidentally *widen* what voice may
/// do.
fn from_voice(asked: &json::Value) -> bool {
    text_of(asked, "origin") == "voice"
}

/// A clip of audio, transcribed and cleaned up.
///
/// The answer is `{"raw": …, "final": …}`, which is the shape `share/app.html`
/// reads and cannot be changed: it takes `final` for the draft and compares it
/// against `raw` to decide whether to say "cleaned up". **This endpoint does not
/// type anything.** The page shows the draft, and the person sends it with
/// `/api/send`, which is the review step the whole feature is built around —
/// nothing dictated reaches a terminal without somebody looking at it first.
///
/// The capability probe comes first, so a server that cannot dictate says so
/// before it spends a process on the clip. That is `bin/ayeaye`'s order too.
///
/// A pane that is not this machine's is no vocabulary rather than a refusal. The
/// names are an improvement to the spelling; losing them must not cost the
/// dictation, and a client asking about somebody else's pane still gets its
/// words.
async fn dictate(settings: &Settings, query: &Query, body: Body) -> Response {
    let capability = settings.voice.probe().await;
    if !capability.ok() {
        return body_of(
            StatusCode::SERVICE_UNAVAILABLE,
            dictation::Outcome::Unavailable(
                capability
                    .why()
                    .unwrap_or_else(|| "voice is not available".to_string()),
            )
            .body(),
        );
    }

    let Ok(clip) = axum::body::to_bytes(body, MAX_AUDIO_BODY).await else {
        return refused(StatusCode::BAD_REQUEST, "bad body");
    };
    if clip.is_empty() {
        return refused(StatusCode::BAD_REQUEST, "no audio");
    }

    // The daemon's default, and the one the page sends when it cannot tell what
    // the browser recorded in.
    let ext = query.ext.as_deref().unwrap_or("webm");
    let names = pane_vocabulary(settings, query.pane.as_deref().unwrap_or("")).await;

    let outcome = settings.voice.dictate(&clip, ext, &names).await;
    // On stderr, because that is where a dictation's history is read today and
    // because telling a bad microphone from a bad transcription from a bad
    // rewrite is the whole reason `bin/voice-dictate` writes one line each.
    eprintln!("ayeaye: dictation: {}", outcome.why());
    body_of(status_of(&outcome), outcome.body())
}

/// A long recording kept word for word, then drafted in the background.
async fn ramble(settings: Arc<Settings>, query: &Query, body: Body) -> Response {
    let Some(dir) = settings.ramble.dir.clone() else {
        return refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "set AYEAYE_RAMBLE_DIR to keep rambles",
        );
    };
    let Ok(clip) = axum::body::to_bytes(body, MAX_AUDIO_BODY).await else {
        return refused(StatusCode::BAD_REQUEST, "bad body");
    };
    if clip.is_empty() {
        return refused(StatusCode::BAD_REQUEST, "no audio");
    }
    let ext = query.ext.as_deref().unwrap_or("webm");
    let raw = match settings.voice.transcribe(&clip, ext).await {
        Ok(raw) if !raw.trim().is_empty() => raw,
        Ok(_) => return refused(StatusCode::OK, "heard nothing"),
        Err(why) => return refused(StatusCode::SERVICE_UNAVAILABLE, &why),
    };
    match crate::ramble::keep(settings, &dir, &raw).await {
        Ok(said) => body_of(
            StatusCode::OK,
            format!(r#"{{"saved":{}}}"#, json::string(&said)),
        ),
        Err(why) => refused(StatusCode::INTERNAL_SERVER_ERROR, &why),
    }
}

/// What a dictation answers with.
///
/// Silence and "nothing recognised" are 200, and that is the daemon's answer
/// too: nobody spoke is a fact about the room rather than a fault in the
/// request, and the page draws the `error` field either way.
fn status_of(outcome: &dictation::Outcome) -> StatusCode {
    match outcome {
        dictation::Outcome::Heard { .. }
        | dictation::Outcome::Silence { .. }
        | dictation::Outcome::Empty { .. } => StatusCode::OK,
        dictation::Outcome::Undecodable(_) => StatusCode::BAD_REQUEST,
        dictation::Outcome::Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
    }
}

/// The identifiers on a pane's screen, or nothing at all.
///
/// Nothing is a legitimate answer at every step — no pane named, a pane on
/// another machine, a pane that has gone, a TuiOS that would not answer — and
/// every one of them is the same answer here, because a hint that could not be
/// gathered is a hint the model does without.
///
/// Public so the suite can watch it against a TuiOS of its own. The dictation it
/// feeds needs a loaded speech model to observe from the outside, and the thing
/// worth proving here — that a real capture becomes the names on it, and that a
/// pane this machine does not list contributes none — needs no model at all.
pub async fn pane_vocabulary(settings: &Settings, qualified: &str) -> String {
    if qualified.trim().is_empty() {
        return String::new();
    }
    if let Some(base) = remote(settings, qualified) {
        let query = format!(
            "/api/pane?{}",
            form_urlencoded::Serializer::new(String::new())
                .append_pair("id", qualified)
                .finish()
        );
        let Ok(answer) = crate::peers::forward(base, &settings.token, "GET", &query, &[]).await
        else {
            return String::new();
        };
        if answer.status != StatusCode::OK.as_u16() {
            return String::new();
        }
        let captured = core::str::from_utf8(&answer.body)
            .ok()
            .and_then(|body| json::parse(body).ok())
            .and_then(|body| {
                body.get("text")
                    .and_then(json::Value::text)
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        return vocab::on_screen(&captured);
    }
    let Some(Ok(Some(agent))) = tuios_agent(settings, qualified).await else {
        return String::new();
    };
    let captured = settings.tuios.capture(&agent).await.unwrap_or_default();
    vocab::on_screen(&captured)
}

/// The request body, read at last and parsed.
///
/// Below every gate, so a cross-site write is refused without a byte of its
/// body being read, and bounded, so a client that announced a gigabyte is not
/// given one.
/// The request body as bytes, read below every gate and bounded.
///
/// The `Body` is taken unread by `handle` so a refused write costs nothing;
/// this is the one place that drains it, and the endpoints that want raw bytes
/// rather than a parsed value call it directly.
async fn body_bytes(body: Body) -> Result<axum::body::Bytes, Response> {
    axum::body::to_bytes(body, MAX_BODY)
        .await
        .map_err(|_| refused(StatusCode::BAD_REQUEST, "bad body"))
}

async fn read_body(body: Body) -> Result<json::Value, Response> {
    let bytes = axum::body::to_bytes(body, MAX_BODY)
        .await
        .map_err(|_| refused(StatusCode::BAD_REQUEST, "bad body"))?;
    let text =
        core::str::from_utf8(&bytes).map_err(|_| refused(StatusCode::BAD_REQUEST, "bad json"))?;
    json::parse(text).map_err(|_| refused(StatusCode::BAD_REQUEST, "bad json"))
}

/// One member of a request body, as the string it has to be.
///
/// A member that is missing, null, or any other kind of value reads as the
/// empty string, which every caller here goes on to refuse. Not coerced: the
/// daemon writes `str(req.get("key", ""))`, so `{"key": 1}` answers a prompt
/// there and is a bad key here. That is a divergence, and the safe direction
/// of one — `share/app.html` sends the string it read out of this server's
/// own answer, so nothing that ships is affected.
fn text_of<'a>(body: &'a json::Value, name: &str) -> &'a str {
    body.get(name).and_then(json::Value::text).unwrap_or("")
}

/// One refusal, in the shape every `/api/` error takes: `{"error": "…"}`.
fn refused(status: StatusCode, why: &str) -> Response {
    body_of(status, format!(r#"{{"error":{}}}"#, json::string(why)))
}

/// A JSON answer that had to be built rather than written out.
fn body_of(status: StatusCode, text: String) -> Response {
    build(status, "application/json", Body::from(text), |response| {
        response
    })
}

/// One tracked file's preview, whichever of its shapes it took.
///
/// The image headers are the daemon's, to the letter. `nosniff` because the
/// bytes are whatever is in somebody's repository and the label must be
/// believed over the content; `inline` so a download manager does not treat a
/// preview as a delivery; and for SVG — an image that is also a document that
/// can carry script — a `Content-Security-Policy` that sandboxes it into
/// inertness.
async fn preview(settings: &Settings, pane: &str, path: &str, line: &str) -> Response {
    match crate::files::preview(settings, pane, path, line).await {
        crate::files::Preview::Json(status, body) => body_of(status, body),
        crate::files::Preview::Bytes {
            content_type,
            body,
            svg,
        } => build(StatusCode::OK, content_type, Body::from(body), |response| {
            let response = response
                .header(header::CONTENT_DISPOSITION, "inline")
                .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
            if svg {
                response.header(
                    header::CONTENT_SECURITY_POLICY,
                    "sandbox; default-src 'none'",
                )
            } else {
                response
            }
        }),
    }
}

/// A file compiled into the binary.
fn serve_asset(asset: Asset) -> Response {
    match assets::bytes(asset.file) {
        Some(bytes) => build(
            StatusCode::OK,
            asset.content_type,
            Body::from(bytes),
            |response| {
                if asset.file == route::SERVICE_WORKER_FILE {
                    response.header("Service-Worker-Allowed", "/")
                } else {
                    response
                }
            },
        ),
        // Unreachable while `tests/assets.rs` passes — it asserts every file
        // the route table names is embedded. Answered rather than panicked
        // because a 500 on one icon should not take the process down.
        None => json(
            StatusCode::INTERNAL_SERVER_ERROR,
            r#"{"error":"missing asset"}"#,
        ),
    }
}

fn json(status: StatusCode, body: &'static str) -> Response {
    build(status, "application/json", Body::from(body), |r| r)
}

/// The same, for a body that was assembled rather than written out.
fn json_owned(status: StatusCode, body: String) -> Response {
    build(status, "application/json", Body::from(body), |r| r)
}

/// Every response goes through here, so every response carries `no-store`.
///
/// The pages and the API both describe live state; a cached one is a lie about
/// a pane, which is exactly the daemon's reasoning for setting it on all of
/// them rather than picking.
fn build(
    status: StatusCode,
    content_type: &str,
    body: Body,
    extra: impl FnOnce(axum::http::response::Builder) -> axum::http::response::Builder,
) -> Response {
    let response = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CACHE_CONTROL, "no-store");
    extra(response)
        .body(body)
        .expect("the headers this server sets are always valid")
}

fn header_str<'h>(headers: &'h HeaderMap, name: &str) -> Option<&'h str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

/// The `Origin:` header, told apart from a request that carries none.
///
/// Not `header_str`: for `Origin`, "not there" is the branch that *allows* —
/// a non-browser client sends no Origin and is judged by its token instead —
/// so a header that arrived with bytes `to_str` cannot render must not come
/// back as `None`. `Origin::Unreadable` is what carries that difference into
/// the gate, which refuses it.
fn presented_origin(headers: &HeaderMap) -> Origin<'_> {
    match headers.get(header::ORIGIN) {
        None => Origin::Absent,
        Some(value) => value.to_str().map_or(Origin::Unreadable, Origin::Value),
    }
}

/// The query parameters this server reads.
///
/// Percent-decoded, and `+` read as a space, because that is what the daemon's
/// `parse_qs` does — and a `next` compared before decoding is a check looking
/// at different text than the browser will follow. Blank values are dropped,
/// also matching `parse_qs`, so `/?token=` is the app rather than a login that
/// could only fail.
struct Query {
    token: Option<String>,
    next: Option<String>,
    /// The qualified pane id the terminal view is about.
    id: Option<String>,
    history: bool,
    pane: Option<String>,
    /// The picker's search term.
    q: Option<String>,
    /// The machine whose project picker or spawn endpoint is wanted.
    host: Option<String>,
    /// The container the clip is in, as the recorder named it.
    ext: Option<String>,
    /// The tracked path a preview is about.
    path: Option<String>,
    /// The line a preview should centre on, still text: the validation is the
    /// endpoint's, and it distinguishes "absent" from "nonsense".
    line: Option<String>,
    /// Which changes a diff is about: `branch`, `uncommitted` or `turn`.
    scope: Option<String>,
    /// When the turn a `turn` diff is about started, in epoch seconds.
    since: Option<String>,
}

impl Query {
    fn of(raw: Option<&str>) -> Query {
        let mut query = Query {
            token: None,
            next: None,
            id: None,
            history: false,
            pane: None,
            q: None,
            host: None,
            ext: None,
            path: None,
            line: None,
            scope: None,
            since: None,
        };
        for (key, value) in form_urlencoded::parse(raw.unwrap_or("").as_bytes()) {
            if value.is_empty() {
                continue;
            }
            // First occurrence wins, as `parse_qs(...)[0]` does.
            match key.as_ref() {
                "token" if query.token.is_none() => query.token = Some(value.into_owned()),
                "next" if query.next.is_none() => query.next = Some(value.into_owned()),
                "id" if query.id.is_none() => query.id = Some(value.into_owned()),
                "history" => query.history = value == "1",
                "pane" if query.pane.is_none() => query.pane = Some(value.into_owned()),
                "q" if query.q.is_none() => query.q = Some(value.into_owned()),
                "host" if query.host.is_none() => query.host = Some(value.into_owned()),
                "ext" if query.ext.is_none() => query.ext = Some(value.into_owned()),
                "path" if query.path.is_none() => query.path = Some(value.into_owned()),
                "line" if query.line.is_none() => query.line = Some(value.into_owned()),
                "scope" if query.scope.is_none() => query.scope = Some(value.into_owned()),
                "since" if query.since.is_none() => query.since = Some(value.into_owned()),
                _ => {}
            }
        }
        query
    }
}

#[cfg(test)]
mod tests {
    use super::{App, event_stream, handle, streaming};
    use axum::body::Body;
    use axum::extract::State;
    use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
    use std::process::Command;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn peer_settings(base: &str) -> Arc<crate::config::Settings> {
        Arc::new(
            crate::config::Settings::resolve(
                &[],
                |name| match name {
                    "NAME" => Some("hub".into()),
                    "PEERS" => Some(format!("spoke={base}")),
                    _ => None,
                },
                "shared-secret".into(),
                None,
                crate::cliban::Cliban::new("/nonexistent/cliban".into()),
                Arc::new(crate::dictate::Voice::new(
                    ayeaye_core::model::settings::ModelSettings::resolve(|_| None, "")
                        .expect("defaults resolve"),
                    ayeaye_core::cleanup::Policy::default(),
                    "nonexistent-converter".into(),
                    crate::swap::Swap::at("127.0.0.1:1").expect("valid unused address"),
                )),
                ayeaye_core::notify::wanted(ayeaye_core::notify::DEFAULT_STATES),
            )
            .expect("test settings resolve"),
        )
    }

    fn authenticated_headers() -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8911"));
        headers.insert(
            ayeaye_core::http::auth::TOKEN_HEADER,
            HeaderValue::from_static("shared-secret"),
        );
        headers
    }

    async fn authenticated_body(app: App, path: &str) -> String {
        let response = handle(
            State(app),
            Method::GET,
            path.parse().expect("a public API path"),
            authenticated_headers(),
            Body::empty(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        String::from_utf8(
            axum::body::to_bytes(response.into_body(), 32 * 1024)
                .await
                .expect("an API body")
                .to_vec(),
        )
        .expect("JSON is text")
    }

    #[test]
    fn overview_host_grouping_uses_ascii_identity() {
        let source = include_str!("../../../share/app.html");
        let start = source
            .find("function sameHost")
            .expect("the app has one host identity helper");
        let end = source[start..].find("\n}").expect("the helper ends") + 2;
        let helper = &source[start..start + end];
        let harness = format!(
            r#"{helper}
if (!sameHost('SPOKE', 'spoke') || sameHost('Å', 'å')) throw new Error('ASCII fold');
const groups = ['Å', 'å', 'SPOKE'].map(host =>
  ['Å/00000001-0000-0000-0000-000000000000', 'å/00000002-0000-0000-0000-000000000000', 'spoke/00000003-0000-0000-0000-000000000000'].filter(pane => sameHost(pane.split('/', 1)[0], host)));
if (JSON.stringify(groups) !== JSON.stringify([['Å/00000001-0000-0000-0000-000000000000'], ['å/00000002-0000-0000-0000-000000000000'], ['spoke/00000003-0000-0000-0000-000000000000']])) throw new Error('misattributed pane');"#
        );
        let status = Command::new("node")
            .args(["-e", &harness])
            .status()
            .expect("Node runs the shipped overview host grouping");
        assert!(status.success());
    }

    #[test]
    fn browser_host_picker_and_remote_spawn_follow_shipped_state_transitions() {
        let source = include_str!("../../../share/app.html");
        let function = |start, end| {
            let start = source.find(start).expect("shipped function starts");
            let end = source[start..].find(end).expect("shipped function ends");
            &source[start..start + end]
        };
        // Only the helper: code between it and loadOverview is page wiring the stubs lack.
        let same_host = function("function sameHost", "\n}\n");
        let overview = function("async function loadOverview", "\n\n// ---- swipe-to-kill");
        let projects = function("async function loadProjects", "\n\nasync function spawn");
        let spawn = function("async function spawn", "\n\nfunction togglePicker");
        // loadOverview fetches through the shared script; only that helper, since
        // the stubs below define their own `esc`.
        let common = include_str!("../../../share/common.js");
        let fetch_overview = {
            let start = common
                .find("async function fetchOverview")
                .expect("shared fetchOverview starts");
            let end = common[start..]
                .find("// ---- end overview")
                .expect("shared fetchOverview ends");
            &common[start..start + end]
        };
        let harness = format!(
            r#"let overviewHost='', overviewHosts=[], overviewRequest=0, overviewApplied=0, pqSeq=0, agent='codex', sel=null, mode='ov', appSection='work', overviewCards=new Map(), paneStates=new Map();
let panes=[], buttons=[];
const elements={{
  phost: {{value:'', replaceChildren(...children){{this.children=children; this.value=children[0]?.value||'';}}}},
  ovstatus: {{textContent:''}}, ovlist: {{innerHTML:'', appendChild(){{}}}},
  pq: {{value:'aye'}}, plist: {{innerHTML:'', appendChild(button){{buttons.push(button);}}}}
}};
const $ = id => elements[id.slice(1)];
const document = {{createElement: tag => ({{tag, value:'', textContent:'', className:'',
  dataset:{{}}, style:{{}}, classList:{{add(){{}},toggle(){{}}}}, setAttribute(){{}},
  appendChild(){{}}, querySelector(){{return {{textContent:''}};}} }})}};
let calls=[];
const replies=[];
const fetch = async (url, options) => {{ calls.push([url, options]); return {{status:200, ok:true, json:async()=>replies.shift()}}; }};
const esc=x=>x, msg=()=>{{}}, togglePicker=()=>{{}}, syncTarget=()=>calls.push(['target']),
  loadOut=()=>calls.push(['out']), loadSession=async()=>calls.push(['session']),
  setMode=mode=>calls.push(['mode',mode]), renderHome=()=>{{}}, askTyping=()=>false, BUTLER_SESSION='butler', enterFrom=()=>{{}};
{same_host}
}}
{fetch_overview}
{overview}
{projects}
{spawn}
(async()=>{{
  replies.push({{host:'hub', hosts:[{{host:'hub'}},{{host:'spoke'}}], panes:[]}});
  await loadOverview();
  if(elements.phost.value !== 'hub') throw new Error('picker did not default local');
  elements.phost.value='spoke';
  replies.push({{projects:[{{dir:'/work', session:'work', short:'work', exists:false}}]}});
  await loadProjects();
  if(calls.at(-1)[0] !== '/api/projects?q=aye&host=spoke') throw new Error('project request not scoped');
  elements.phost.value='hub';
  replies.push({{pane:'spoke/00000009-0000-0000-0000-000000000000', session:'work', created:'session'}});
  loadPanes=async()=>{{ await new Promise(resolve=>setTimeout(resolve, 5)); sel=null; }};
  await buttons[0].onclick();
  const request=JSON.parse(calls.find(call=>call[0]==='/api/spawn')[1].body);
  if(request.host !== 'spoke' || sel !== 'spoke/00000009-0000-0000-0000-000000000000') throw new Error('project escaped its result host');
  if(!calls.some(call=>call[0]==='session') || !calls.some(call=>call[0]==='mode' && call[1]==='term'))
    throw new Error('spawn did not open session');
}})().catch(error=>{{console.error(error); process.exitCode=1;}});"#
        );
        let status = Command::new("node")
            .args(["-e", &harness])
            .status()
            .expect("Node runs the shipped browser state transitions");
        assert!(status.success());
    }

    #[tokio::test]
    async fn unknown_project_host_is_refused() {
        let response = handle(
            State(App::over(peer_settings("http://127.0.0.1:1/"))),
            Method::GET,
            "/api/projects?host=missing".parse().unwrap(),
            authenticated_headers(),
            Body::empty(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap(),
            r#"{"error":"unknown host"}"#
        );
    }

    #[tokio::test]
    async fn a_spoke_event_snapshot_reaches_both_public_overviews_and_recovers() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fake spoke");
        let address = listener.local_addr().expect("fake spoke address");
        let (first_tx, first_rx) = tokio::sync::oneshot::channel();
        let (drop_tx, drop_rx) = tokio::sync::oneshot::channel();
        let (second_tx, second_rx) = tokio::sync::oneshot::channel();
        let (finish_tx, finish_rx) = tokio::sync::oneshot::channel();
        let spoke = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("hub subscribes");
            let mut request = [0; 1024];
            let read = stream.read(&mut request).await.expect("read subscription");
            let received = String::from_utf8_lossy(&request[..read]);
            assert!(received.starts_with("GET /api/events HTTP/1.1\r\n"));
            assert!(received.contains("\r\nX-Voice-Token: shared-secret\r\n"));
            let first = "event: snapshot\ndata: {\"host\":\"spoke\",\"panes\":[{\"id\":\"spoke/00000001-0000-0000-0000-000000000000\",\"session\":\"work\"}]}\n\n";
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:X}\r\n{first}\r\n",
                        first.len()
                    )
                    .as_bytes(),
                )
                .await
                .expect("send first snapshot");
            first_tx.send(()).expect("hub is waiting");
            drop_rx.await.expect("drop first stream");
            stream
                .write_all(b"0\r\n\r\n")
                .await
                .expect("end first stream");
            drop(stream);

            let (mut stream, _) = listener.accept().await.expect("hub reconnects");
            let read = stream.read(&mut request).await.expect("read subscription");
            let received = String::from_utf8_lossy(&request[..read]);
            assert!(received.starts_with("GET /api/events HTTP/1.1\r\n"));
            let second = "event: snapshot\ndata: {\"host\":\"spoke\",\"panes\":[{\"id\":\"spoke/00000002-0000-0000-0000-000000000000\",\"session\":\"work\"}]}\n\n";
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:X}\r\n{second}\r\n",
                        second.len()
                    )
                    .as_bytes(),
                )
                .await
                .expect("send recovered snapshot");
            second_tx.send(()).expect("hub is waiting");
            finish_rx.await.expect("finish recovered stream");
        });
        let settings = peer_settings(&format!("http://{address}/"));
        let app = App::over(Arc::clone(&settings));
        app.hub.start(settings);
        first_rx.await.expect("spoke receives subscription");
        tokio::time::timeout(Duration::from_secs(1), async {
            while app.hub.hosts()[0].panes.is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("hub receives first snapshot");

        for path in ["/api/overview", "/api/panes"] {
            let body = authenticated_body(app.clone(), path).await;
            assert!(
                body.contains(
                    r#""id":"spoke/00000001-0000-0000-0000-000000000000","session":"work""#
                ),
                "{path}: {body}"
            );
        }

        drop_tx.send(()).expect("spoke keeps first stream");
        tokio::time::timeout(Duration::from_secs(1), async {
            while !app.hub.hosts()[0].panes.is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("ended stream removes stale cards");
        for path in ["/api/overview", "/api/panes"] {
            let body = authenticated_body(app.clone(), path).await;
            assert!(
                !body.contains("spoke/00000001-0000-0000-0000-000000000000"),
                "{path}: {body}"
            );
            assert!(body.contains("peer event stream ended"), "{path}: {body}");
        }

        second_rx.await.expect("spoke receives reconnection");
        tokio::time::timeout(Duration::from_secs(1), async {
            while !app.hub.hosts()[0]
                .panes
                .iter()
                .any(|pane| pane.contains("spoke/00000002-0000-0000-0000-000000000000"))
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("hub receives recovered snapshot");
        for path in ["/api/overview", "/api/panes"] {
            let body = authenticated_body(app.clone(), path).await;
            assert!(
                body.contains(
                    r#""id":"spoke/00000002-0000-0000-0000-000000000000","session":"work""#
                ),
                "{path}: {body}"
            );
        }
        finish_tx.send(()).expect("spoke keeps recovered stream");
        spoke.await.expect("fake spoke finishes");
    }

    #[tokio::test]
    async fn remote_pane_vocabulary_is_read_as_text_without_sending_audio() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let spoke = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 1024];
            let read = stream.read(&mut request).await.unwrap();
            let request = String::from_utf8_lossy(&request[..read]);
            assert!(
                request.starts_with(
                    "GET /api/pane?id=spoke%2F00000007-0000-0000-0000-000000000000 HTTP/1.1\r\n"
                ),
                "{request}"
            );
            assert!(request.contains("\r\nX-Voice-Token: shared-secret\r\n"));
            assert!(request.ends_with("\r\n\r\n"), "the spoke receives no body");
            let body =
                r#"{"text":"old_name\nrun parse_config.py newestThing","cols":80,"rows":24}"#;
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        });
        let settings = peer_settings(&format!("http://{address}/"));

        assert_eq!(
            super::pane_vocabulary(&settings, "spoke/00000007-0000-0000-0000-000000000000").await,
            "parse_config.py newestThing old_name"
        );
        spoke.await.unwrap();
    }

    #[tokio::test]
    async fn failed_remote_vocabulary_is_empty() {
        let settings = peer_settings("http://127.0.0.1:0");
        assert_eq!(
            super::pane_vocabulary(&settings, "spoke/00000007-0000-0000-0000-000000000000").await,
            ""
        );
    }

    #[tokio::test]
    async fn remote_api_requests_are_forwarded_and_their_answers_relayed() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fake spoke");
        let address = listener.local_addr().expect("fake spoke address");
        let requests = [
            (Method::GET, "/api/projects?q=aye&host=SPOKE", ""),
            (
                Method::GET,
                "/api/pane?id=spoke%2F00000007-0000-0000-0000-000000000000",
                "",
            ),
            (
                Method::GET,
                "/api/session?pane=spoke%2F00000007-0000-0000-0000-000000000000",
                "",
            ),
            (
                Method::GET,
                "/api/crew?pane=spoke%2F00000007-0000-0000-0000-000000000000",
                "",
            ),
            (
                Method::GET,
                "/api/diff?pane=spoke%2F00000007-0000-0000-0000-000000000000&scope=turn&since=5",
                "",
            ),
            (
                Method::GET,
                "/api/message?pane=spoke%2F00000007-0000-0000-0000-000000000000&ref=0%3A0",
                "",
            ),
            (
                Method::GET,
                "/api/files/preview?pane=spoke%2F00000007-0000-0000-0000-000000000000&path=notes.md&line=2",
                "",
            ),
            (
                Method::POST,
                "/api/files/resolve",
                r#"{"pane":"spoke/00000007-0000-0000-0000-000000000000","reference":"notes.md"}"#,
            ),
            (
                Method::GET,
                "/api/prompt?pane=spoke%2F00000007-0000-0000-0000-000000000000",
                "",
            ),
            (
                Method::POST,
                "/api/answer",
                r#"{"pane":"spoke/00000007-0000-0000-0000-000000000000","answer":"yes"}"#,
            ),
            (
                Method::POST,
                "/api/send?trace=one%20two",
                r#"{"pane":"spoke/00000007-0000-0000-0000-000000000000","text":"hello"}"#,
            ),
            (
                Method::POST,
                "/api/kill",
                r#"{"pane":"spoke/00000007-0000-0000-0000-000000000000"}"#,
            ),
            (
                Method::POST,
                "/api/spawn",
                r#"{"dir":"/work","agent":"codex","host":"SPOKE"}"#,
            ),
        ];
        let spoke = tokio::spawn(async move {
            let mut requests = Vec::new();
            for _ in 0..13 {
                let (mut stream, _) = listener.accept().await.expect("hub connects");
                let mut request = Vec::new();
                loop {
                    let mut part = [0; 512];
                    let read = stream.read(&mut part).await.expect("read request");
                    assert_ne!(read, 0, "complete request arrives");
                    request.extend_from_slice(&part[..read]);
                    let Some(headers_end) = request.windows(4).position(|part| part == b"\r\n\r\n")
                    else {
                        continue;
                    };
                    let headers = String::from_utf8_lossy(&request[..headers_end]);
                    let length = headers
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length: ")
                                .and_then(|value| value.parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if request.len() >= headers_end + 4 + length {
                        break;
                    }
                }
                requests.push(request);
                stream
                    .write_all(b"HTTP/1.1 418 Teapot\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"from\":\"spoke\"}")
                    .await
                    .expect("answer hub");
            }
            requests
        });
        let settings = peer_settings(&format!("http://{address}/"));
        for (method, path, body) in &requests {
            let response = handle(
                State(App::over(Arc::clone(&settings))),
                method.clone(),
                path.parse().expect("valid URI"),
                authenticated_headers(),
                Body::from(*body),
            )
            .await;
            assert_eq!(response.status(), StatusCode::IM_A_TEAPOT, "{path}");
            assert_eq!(
                response.headers()[header::CONTENT_TYPE],
                "application/json",
                "{path}"
            );
            assert_eq!(
                axum::body::to_bytes(response.into_body(), 1024)
                    .await
                    .unwrap(),
                r#"{"from":"spoke"}"#,
                "{path}"
            );
        }
        for (request, (method, path, body)) in spoke
            .await
            .expect("fake spoke finishes")
            .into_iter()
            .zip(requests)
        {
            let request = String::from_utf8(request).expect("request is HTTP text");
            assert!(request.starts_with(&format!("{method} {path} HTTP/1.1\r\n")));
            assert!(request.contains("\r\nX-Voice-Token: shared-secret\r\n"));
            assert!(request.ends_with(body));
        }
    }

    #[tokio::test]
    async fn remote_previews_keep_their_safe_headers() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fake spoke");
        let address = listener.local_addr().expect("fake spoke address");
        let previews: [(&str, &str, &[u8], Option<&str>); 2] = [
            ("photo.png", "image/png", b"\x89PNG\r\n", None),
            (
                "drawing.svg",
                "image/svg+xml",
                b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
                Some("sandbox; default-src 'none'"),
            ),
        ];
        let spoke = tokio::spawn(async move {
            for (path, content_type, body, policy) in previews {
                let (mut stream, _) = listener.accept().await.expect("hub connects");
                let mut request = [0; 1024];
                let read = stream.read(&mut request).await.expect("read request");
                let request = String::from_utf8_lossy(&request[..read]);
                assert!(
                    request.starts_with(&format!(
                        "GET /api/files/preview?pane=spoke%2F00000007-0000-0000-0000-000000000000&path={path} HTTP/1.1\r\n"
                    )),
                    "{request}"
                );
                assert!(request.contains("\r\nX-Voice-Token: shared-secret\r\n"));
                let policy = policy
                    .map(|value| format!("Content-Security-Policy: {value}\r\n"))
                    .unwrap_or_default();
                stream
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Disposition: inline\r\nX-Content-Type-Options: nosniff\r\n{policy}Content-Length: 999\r\nConnection: close\r\nSet-Cookie: no\r\nX-Unrelated: no\r\n\r\n"
                        )
                        .as_bytes(),
                    )
                    .await
                    .expect("send headers");
                stream.write_all(body).await.expect("send preview");
            }
        });
        let settings = peer_settings(&format!("http://{address}/"));

        for (path, content_type, body, policy) in previews {
            let response = handle(
                State(App::over(Arc::clone(&settings))),
                Method::GET,
                format!("/api/files/preview?pane=spoke%2F00000007-0000-0000-0000-000000000000&path={path}")
                    .parse()
                    .unwrap(),
                authenticated_headers(),
                Body::empty(),
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()[header::CONTENT_TYPE], content_type);
            assert_eq!(response.headers()[header::CONTENT_DISPOSITION], "inline");
            assert_eq!(
                response.headers()[header::X_CONTENT_TYPE_OPTIONS],
                "nosniff"
            );
            assert_eq!(
                response
                    .headers()
                    .get(header::CONTENT_SECURITY_POLICY)
                    .and_then(|value| value.to_str().ok()),
                policy
            );
            assert!(response.headers().get(header::CONTENT_LENGTH).is_none());
            assert!(response.headers().get(header::SET_COOKIE).is_none());
            assert!(response.headers().get("x-unrelated").is_none());
            assert_eq!(
                axum::body::to_bytes(response.into_body(), 1024)
                    .await
                    .unwrap(),
                body
            );
        }
        spoke.await.expect("fake spoke finishes");
    }

    #[tokio::test]
    async fn local_transcript_file_routes_stay_local() {
        let settings = peer_settings("http://127.0.0.1:0");
        for (method, path, body, status) in [
            (
                Method::GET,
                "/api/message?pane=hub%2F00000007-0000-0000-0000-000000000000&ref=0%3A0",
                "",
                StatusCode::NOT_FOUND,
            ),
            (
                Method::GET,
                "/api/files/preview?pane=hub%2F00000007-0000-0000-0000-000000000000&path=notes.md",
                "",
                StatusCode::NOT_FOUND,
            ),
            (
                Method::POST,
                "/api/files/resolve",
                r#"{"pane":"hub/00000007-0000-0000-0000-000000000000","reference":"notes.md"}"#,
                StatusCode::OK,
            ),
        ] {
            let response = handle(
                State(App::over(Arc::clone(&settings))),
                method,
                path.parse().expect("valid URI"),
                authenticated_headers(),
                Body::from(body),
            )
            .await;
            assert_eq!(response.status(), status, "{path}");
        }
    }

    #[tokio::test]
    async fn remote_stream_reaches_the_phone_live_and_owns_the_spoke_connection() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fake spoke");
        let address = listener.local_addr().expect("fake spoke address");
        let (continue_tx, continue_rx) = tokio::sync::oneshot::channel();
        let spoke = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("hub connects");
            let mut request = [0; 1024];
            let read = stream.read(&mut request).await.expect("read request");
            assert!(String::from_utf8_lossy(&request[..read]).starts_with(
                "GET /api/stream?pane=spoke%2F00000007-0000-0000-0000-000000000000 HTTP/1.1\r\n"
            ));
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nX-Accel-Buffering: no\r\nTransfer-Encoding: chunked\r\n\r\nD;event=first\r")
                .await
                .expect("first chunk prefix");
            stream
                .write_all(b"\ndata: first\n\n\r\n")
                .await
                .expect("first event");
            continue_rx.await.expect("phone consumed first event");
            stream
                .write_all(b"E\r\ndata: second\n\n\r\n0\r\nTrace: complete\r\n\r\n")
                .await
                .expect("second event");
        });
        let settings = peer_settings(&format!("http://{address}/"));
        let response = handle(
            State(App::over(settings)),
            Method::GET,
            "/api/stream?pane=spoke%2F00000007-0000-0000-0000-000000000000"
                .parse()
                .unwrap(),
            authenticated_headers(),
            Body::empty(),
        )
        .await;
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/event-stream"
        );
        assert_eq!(response.headers()["x-accel-buffering"], "no");
        assert!(response.headers().get(header::CONTENT_LENGTH).is_none());

        use axum::body::HttpBody as _;
        let mut body = response.into_body();
        let mut first = Vec::new();
        while first.len() < b"data: first\n\n".len() {
            first.extend_from_slice(
                &std::future::poll_fn(|cx| std::pin::Pin::new(&mut body).poll_frame(cx))
                    .await
                    .expect("first frame")
                    .expect("read first frame")
                    .into_data()
                    .expect("data frame"),
            );
        }
        assert_eq!(first, b"data: first\n\n");
        continue_tx.send(()).unwrap();
        let rest = axum::body::to_bytes(body, 1024).await.expect("spoke EOF");
        assert_eq!(rest, "data: second\n\n");
        spoke.await.expect("spoke finished");

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let disconnected = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 1024];
            let _ = stream.read(&mut request).await.unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n")
                .await
                .unwrap();
            assert_eq!(stream.read(&mut request).await.unwrap(), 0);
        });
        let response = handle(
            State(App::over(peer_settings(&format!("http://{address}/")))),
            Method::GET,
            "/api/stream?pane=spoke%2F00000007-0000-0000-0000-000000000000"
                .parse()
                .unwrap(),
            authenticated_headers(),
            Body::empty(),
        )
        .await;
        drop(response);
        tokio::time::timeout(Duration::from_secs(1), disconnected)
            .await
            .expect("dropping downstream closes upstream")
            .unwrap();
    }

    #[tokio::test]
    async fn remote_reads_keep_their_get_and_head_methods() {
        let settings = peer_settings("http://127.0.0.1:0");
        for (method, path) in [
            (
                Method::POST,
                "/api/pane?id=spoke%2F00000007-0000-0000-0000-000000000000",
            ),
            (
                Method::POST,
                "/api/prompt?pane=spoke%2F00000007-0000-0000-0000-000000000000",
            ),
            (
                Method::POST,
                "/api/message?pane=spoke%2F00000007-0000-0000-0000-000000000000&ref=0%3A0",
            ),
            (
                Method::POST,
                "/api/files/preview?pane=spoke%2F00000007-0000-0000-0000-000000000000&path=notes.md",
            ),
            (
                Method::GET,
                "/api/files/resolve?pane=spoke%2F00000007-0000-0000-0000-000000000000",
            ),
        ] {
            let response = handle(
                State(App::over(Arc::clone(&settings))),
                method,
                path.parse().unwrap(),
                authenticated_headers(),
                Body::empty(),
            )
            .await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        }
    }

    #[tokio::test]
    async fn unreachable_remote_api_returns_an_explained_bad_gateway() {
        // Port zero cannot be a TCP destination, so no parallel test can take it.
        let settings = peer_settings("http://127.0.0.1:0");
        let response = handle(
            State(App::over(settings)),
            Method::GET,
            Uri::from_static("/api/crew?pane=spoke%2F00000007-0000-0000-0000-000000000000"),
            authenticated_headers(),
            Body::empty(),
        )
        .await;

        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .expect("read error body");
        let body = String::from_utf8(body.to_vec()).expect("JSON is text");
        let reason = body
            .strip_prefix(r#"{"error":"peer unreachable: "#)
            .and_then(|body| body.strip_suffix(r#""}"#))
            .expect("explicit peer-unreachable error");
        assert!(!reason.is_empty(), "the gateway failure says why");
    }

    // AYEAYE-46 — the spec's "no content length", held as a fact about the
    // response rather than hoped about the wire: the body is a stream whose
    // size is unknown by construction, so no Content-Length is ever set and
    // hyper has nothing to write one from. The content type and the
    // unbuffered-proxy header are the rest of what an event stream needs to
    // arrive as events rather than as a download.
    #[tokio::test]
    async fn the_stream_response_is_an_event_stream_with_no_length() {
        let frames = crate::transcript::frames(
            ayeaye_core::session::Kind::Claude,
            "0123abcd".to_string(),
            "/nonexistent/transcript.jsonl".to_string(),
            200,
            Duration::from_millis(10),
            None,
        );
        let response = streaming(frames);
        assert_eq!(response.status(), super::StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .expect("a content type"),
            "text/event-stream"
        );
        assert_eq!(
            response
                .headers()
                .get("x-accel-buffering")
                .expect("the proxy must not buffer a stream"),
            "no"
        );
        assert!(
            response.headers().get(header::CONTENT_LENGTH).is_none(),
            "an event stream has no length; the connection is the lifetime"
        );
        // The other half of "no content length": an exact size hint is what
        // hyper would turn into one at write time. The trait lives in
        // `http_body`, which axum depends on and this crate does not name, so
        // it is borrowed for the one assertion.
        use axum::body::HttpBody as _;
        assert!(
            response.body().size_hint().exact().is_none(),
            "an exact size hint is what hyper would turn into a Content-Length"
        );
    }

    // AYEAYE-103 — the overview channel uses the same unbuffered, lengthless
    // response, and Axum's public body seam preserves its snapshot frame.
    #[tokio::test]
    async fn the_overview_event_stream_is_an_event_stream_with_no_length() {
        let (sender, receiver) = tokio::sync::mpsc::channel(1);
        sender
            .send(
                "event: snapshot\ndata: {\"host\":\"desktop\",\"panes\":[],\"voice\":false}\n\n"
                    .to_string(),
            )
            .await
            .expect("the frame fits");
        drop(sender);
        let response = event_stream(crate::overview::test_frames(receiver));
        assert_eq!(response.status(), super::StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .expect("a content type"),
            "text/event-stream"
        );
        assert_eq!(
            response
                .headers()
                .get("x-accel-buffering")
                .expect("the proxy must not buffer a stream"),
            "no"
        );
        assert!(response.headers().get(header::CONTENT_LENGTH).is_none());
        use axum::body::HttpBody as _;
        assert!(response.body().size_hint().exact().is_none());
        assert_eq!(
            axum::body::to_bytes(response.into_body(), 1_024)
                .await
                .expect("the in-memory frame is readable"),
            "event: snapshot\ndata: {\"host\":\"desktop\",\"panes\":[],\"voice\":false}\n\n"
        );
    }
}
