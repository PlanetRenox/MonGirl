use crate::{App, notify, now, random, scan, store::*};
use axum::{Json, Router, extract::{Path, Request, State as Ax}, http::{HeaderMap, HeaderValue, StatusCode, header}, middleware::{self, Next}, response::{IntoResponse, Response}, routing::{delete, get, patch, post}};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{fs, sync::{Arc, atomic::Ordering::Relaxed}, time::Duration};

type A = Ax<Arc<App>>;
pub struct Fail(StatusCode, String);
impl IntoResponse for Fail { fn into_response(self) -> Response { (self.0, Json(json!({"error": self.1}))).into_response() } }
type Out = Result<Json<Value>, Fail>;
fn bad(e: impl Into<String>) -> Fail { Fail(StatusCode::BAD_REQUEST, e.into()) }
fn gone(e: &str) -> Fail { Fail(StatusCode::NOT_FOUND, e.into()) }
fn hash(s: &str) -> String { hex::encode(Sha256::digest(s)) }
const MONTH: u64 = 30 * 86400;

/// hides the password in https://user:password@node
pub fn mask(u: &str) -> String {
    let Some((left, host)) = u.rsplit_once('@') else { return u.into() };
    let (scheme, login) = left.split_once("://").unwrap_or(("http", left));
    format!("{scheme}://{}:***@{host}", login.split(':').next().unwrap_or(""))
}

#[derive(Clone, Copy, PartialEq)]
enum Who { Owner, Key { write: bool } }
fn cookie(h: &HeaderMap) -> Option<&str> { h.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).find_map(|c| c.trim().strip_prefix("mongirl=")) }
fn who(app: &App, h: &HeaderMap) -> Option<Who> {
    if let Some(t) = h.get(header::AUTHORIZATION) {
        let t = hash(t.to_str().ok()?.strip_prefix("Bearer ")?.trim());
        let mut st = app.state.lock().unwrap();
        let k = st.keys.iter_mut().find(|k| k.hash == t)?;
        k.used = Some(now());
        return Some(Who::Key { write: k.write })
    }
    let t = hash(cookie(h)?);
    app.sessions.lock().unwrap().get(&t).is_some_and(|e| *e > now()).then_some(Who::Owner)
}
async fn guard(Ax(app): A, r: Request, next: Next) -> Response {
    let no = |c, e: &str| Fail(c, e.into()).into_response();
    match who(&app, r.headers()) {
        None => no(StatusCode::UNAUTHORIZED, "Log in, or send an API key as \"Authorization: Bearer mg_...\"."),
        Some(Who::Key { .. }) if r.uri().path().starts_with("/api/keys") => no(StatusCode::FORBIDDEN, "API keys can only be managed after logging in."),
        Some(Who::Key { write: false }) if r.method() != "GET" => no(StatusCode::FORBIDDEN, "This API key is read-only."),
        _ => next.run(r).await,
    }
}

#[derive(Deserialize)]
struct Login { username: String, password: String }
async fn login(Ax(app): A, h: HeaderMap, Json(l): Json<Login>) -> Result<Response, Fail> {
    if app.guesses.load(Relaxed) >= 5 { return Err(Fail(StatusCode::TOO_MANY_REQUESTS, "Too many tries. Wait a moment.".into())) }
    if hash(&l.username) != hash(&app.user) || hash(&l.password) != hash(&app.pass) {
        app.guesses.fetch_add(1, Relaxed);
        tokio::time::sleep(Duration::from_secs(1)).await;
        app.guesses.fetch_sub(1, Relaxed);
        return Err(Fail(StatusCode::UNAUTHORIZED, "Wrong username or password.".into()))
    }
    let t = hex::encode(random::<32>());
    { let mut s = app.sessions.lock().unwrap(); s.retain(|_, e| *e > now()); s.insert(hash(&t), now() + MONTH); }
    let secure = if h.get("x-forwarded-proto").is_some_and(|p| p == "https") { "; Secure" } else { "" };
    Ok(([(header::SET_COOKIE, format!("mongirl={t}; Path=/; HttpOnly; SameSite=Strict; Max-Age={MONTH}{secure}"))], Json(json!({"ok": true}))).into_response())
}
async fn logout(Ax(app): A, h: HeaderMap) -> Response {
    if let Some(t) = cookie(&h) { app.sessions.lock().unwrap().remove(&hash(t)); }
    ([(header::SET_COOKIE, "mongirl=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0")], Json(json!({"ok": true}))).into_response()
}

fn settings_json(s: &Settings) -> Value {
    json!({
        "interval": s.interval, "details": s.details, "nodes": s.nodes.iter().map(|n| mask(n)).collect::<Vec<_>>(),
        "resend": s.resend.as_ref().map(|c| json!({"key": "saved", "from": c.from, "to": c.to})),
        "agentmail": s.agentmail.as_ref().map(|c| json!({"key": "saved", "inbox": c.inbox, "to": c.to})),
        "ntfy": s.ntfy.as_ref().map(|c| json!({"url": c.url, "token": if c.token.is_empty() { "" } else { "saved" }})),
    })
}
fn address_json(a: &Address) -> Value { json!({"id": a.id, "label": a.label, "address": a.address, "added": a.added, "since": a.since}) }
fn payment_json(p: &Payment) -> Value {
    json!({"id": p.id, "address_id": p.address_id, "label": p.label, "xmr": notify::xmr(p.amount), "tx": p.tx, "height": p.height, "time": p.time,
        "subaddress": p.subaddress, "warning": p.warning, "alerts_waiting": p.pending})
}
fn key_json(k: &ApiKey) -> Value { json!({"id": k.id, "name": k.name, "write": k.write, "created": k.created, "used": k.used}) }

async fn state(Ax(app): A) -> Json<Value> {
    let st = app.state.lock().unwrap();
    let status = app.status.lock().unwrap();
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"), "status": &*status, "settings": settings_json(&st.settings),
        "addresses": st.addresses.iter().map(address_json).collect::<Vec<_>>(), "payments": st.payments.iter().rev().take(50).map(payment_json).collect::<Vec<_>>(),
    }))
}
async fn payments(Ax(app): A) -> Json<Value> { Json(app.state.lock().unwrap().payments.iter().rev().map(payment_json).collect()) }

/// a text field: the new value, or the saved one when it's left out or still says "saved"
fn field(m: &Map<String, Value>, k: &str, old: Option<&String>) -> Result<String, Fail> {
    match m.get(k) {
        None => Ok(old.cloned().unwrap_or_default()),
        Some(Value::String(s)) if s == "saved" && old.is_some() => Ok(old.cloned().unwrap_or_default()),
        Some(Value::String(s)) => Ok(s.trim().into()),
        _ => Err(bad(format!("{k} should be text."))),
    }
}
fn need(v: &str, ok: bool, e: &str) -> Result<(), Fail> { if v.is_empty() || !ok || v.chars().any(char::is_control) { Err(bad(e)) } else { Ok(()) } }
fn web(u: &str) -> bool { (u.starts_with("https://") || u.starts_with("http://")) && !u.contains(char::is_whitespace) && u.len() > 10 }

fn apply(old: &Settings, p: &Map<String, Value>) -> Result<Settings, Fail> {
    let mut s = old.clone();
    for (k, v) in p {
        match (k.as_str(), v) {
            ("interval", v) => s.interval = v.as_u64().filter(|n| (30..=86400).contains(n)).ok_or_else(|| bad("interval should be 30 to 86400 seconds."))?,
            ("details", v) => s.details = v.as_bool().ok_or_else(|| bad("details should be true or false."))?,
            ("nodes", Value::Array(n)) => {
                let n = n.iter().filter_map(Value::as_str).map(str::trim).filter(|n| !n.is_empty())
                    .map(|n| old.nodes.iter().find(|o| mask(o) == n).cloned().unwrap_or(n.trim_end_matches('/').into())).collect::<Vec<String>>();
                if n.is_empty() || n.len() > 5 || !n.iter().all(|n| web(n)) { return Err(bad("nodes should be 1 to 5 web addresses, like https://node.example:18081.")) }
                s.nodes = n
            }
            ("resend", Value::Null) => s.resend = None,
            ("agentmail", Value::Null) => s.agentmail = None,
            ("ntfy", Value::Null) => s.ntfy = None,
            ("resend", Value::Object(m)) => {
                let o = old.resend.as_ref();
                let c = Resend { key: field(m, "key", o.map(|o| &o.key))?, from: field(m, "from", o.map(|o| &o.from))?, to: field(m, "to", o.map(|o| &o.to))? };
                need(&c.key, true, "Resend needs an API key.")?;
                need(&c.from, c.from.contains('@'), "Resend needs a from address on a domain you've verified there.")?;
                need(&c.to, c.to.contains('@'), "Resend needs an email address to send to.")?;
                s.resend = Some(c)
            }
            ("agentmail", Value::Object(m)) => {
                let o = old.agentmail.as_ref();
                let c = AgentMail { key: field(m, "key", o.map(|o| &o.key))?, inbox: field(m, "inbox", o.map(|o| &o.inbox))?, to: field(m, "to", o.map(|o| &o.to))? };
                need(&c.key, true, "AgentMail needs an API key.")?;
                need(&c.inbox, !c.inbox.contains(['/', '?', '#', ' ']), "AgentMail needs the inbox to send from, like you@agentmail.to.")?;
                need(&c.to, c.to.contains('@'), "AgentMail needs an email address to send to.")?;
                s.agentmail = Some(c)
            }
            ("ntfy", Value::Object(m)) => {
                let o = old.ntfy.as_ref();
                let c = Ntfy { url: field(m, "url", o.map(|o| &o.url))?, token: field(m, "token", o.map(|o| &o.token))? };
                need(&c.url, web(&c.url), "ntfy needs the full topic address, like https://ntfy.sh/your-topic.")?;
                s.ntfy = Some(c)
            }
            _ => return Err(bad(format!("{k} isn't a setting, or has the wrong type."))),
        }
    }
    Ok(s)
}
fn save(app: &App, st: &crate::store::State) -> Result<(), Fail> { app.store.save(st).map_err(|e| { eprintln!("{e}"); Fail(StatusCode::INTERNAL_SERVER_ERROR, e) }) }

async fn set(Ax(app): A, Json(p): Json<Map<String, Value>>) -> Out {
    let mut st = app.state.lock().unwrap();
    st.settings = apply(&st.settings, &p)?;
    save(&app, &st)?;
    app.wake.notify_one();
    Ok(Json(settings_json(&st.settings)))
}

fn label(s: &str) -> String { let s: String = s.trim().chars().filter(|c| !c.is_control()).take(60).collect(); if s.is_empty() { "Wallet".into() } else { s } }
#[derive(Deserialize)]
struct NewAddress { #[serde(default)] label: String, address: String, view_key: String }
async fn add(Ax(app): A, Json(n): Json<NewAddress>) -> Out {
    scan::pair(&n.address, &n.view_key).map_err(bad)?;
    let mut st = app.state.lock().unwrap();
    if st.addresses.iter().any(|a| a.address == n.address.trim()) { return Err(bad("You're already watching that address.")) }
    if st.addresses.len() >= 50 { return Err(bad("50 addresses is the limit.")) }
    // watching nothing means there's no place to continue from
    if st.addresses.is_empty() { st.chain.clear() }
    let since = st.chain.last().map(|c| c.0 + 1);
    let a = Address { id: hex::encode(random::<4>()), label: label(&n.label), address: n.address.trim().into(), view_key: n.view_key.trim().into(), added: now(), since };
    st.addresses.push(a.clone());
    save(&app, &st)?;
    app.wake.notify_one();
    Ok(Json(address_json(&a)))
}
#[derive(Deserialize)]
struct Rename { label: String }
async fn rename(Ax(app): A, Path(id): Path<String>, Json(r): Json<Rename>) -> Out {
    let mut st = app.state.lock().unwrap();
    let a = st.addresses.iter_mut().find(|a| a.id == id).ok_or_else(|| gone("No address with that id."))?;
    a.label = label(&r.label);
    let a = a.clone();
    for p in st.payments.iter_mut().filter(|p| p.address_id == id) { p.label = a.label.clone() }
    save(&app, &st)?;
    Ok(Json(address_json(&a)))
}
async fn remove(Ax(app): A, Path(id): Path<String>) -> Out {
    let mut st = app.state.lock().unwrap();
    if !st.addresses.iter().any(|a| a.id == id) { return Err(gone("No address with that id.")) }
    st.addresses.retain(|a| a.id != id);
    st.payments.retain(|p| p.address_id != id);
    save(&app, &st)?;
    app.wake.notify_one();
    Ok(Json(json!({"ok": true})))
}
async fn test(Ax(app): A, Path(c): Path<String>) -> Out {
    let s = app.state.lock().unwrap().settings.clone();
    notify::send(&s, &c, &hex::encode(random::<8>()), "MonGirl test", "Alerts are working.").await.map_err(|e| Fail(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({"ok": true})))
}

async fn keys(Ax(app): A) -> Json<Value> { Json(app.state.lock().unwrap().keys.iter().map(key_json).collect()) }
#[derive(Deserialize)]
struct NewKey { #[serde(default)] name: String, #[serde(default)] write: bool }
async fn new_key(Ax(app): A, Json(n): Json<NewKey>) -> Out {
    let t = format!("mg_{}", hex::encode(random::<24>()));
    let mut st = app.state.lock().unwrap();
    if st.keys.len() >= 20 { return Err(bad("20 keys is the limit. Delete one first.")) }
    let k = ApiKey { id: hex::encode(random::<4>()), name: if n.name.trim().is_empty() { "AI".into() } else { label(&n.name) }, hash: hash(&t), write: n.write, created: now(), used: None };
    st.keys.push(k.clone());
    save(&app, &st)?;
    let mut o = key_json(&k);
    o["key"] = t.into();
    Ok(Json(o))
}
async fn drop_key(Ax(app): A, Path(id): Path<String>) -> Out {
    let mut st = app.state.lock().unwrap();
    if !st.keys.iter().any(|k| k.id == id) { return Err(gone("No key with that id.")) }
    st.keys.retain(|k| k.id != id);
    save(&app, &st)?;
    Ok(Json(json!({"ok": true})))
}

/// serves the built site from disk, so its files never sit in memory
fn site(dir: &str) -> Router<Arc<App>> {
    let (mut r, mut todo) = (Router::new(), vec![std::path::PathBuf::from(dir)]);
    while let Some(d) = todo.pop() {
        for f in fs::read_dir(&d).into_iter().flatten().flatten().map(|f| f.path()) {
            if f.is_dir() { todo.push(f); continue }
            let name = f.strip_prefix(dir).ok().and_then(|n| n.to_str()).unwrap_or("").to_string();
            let mime = match name.rsplit('.').next().unwrap_or("") { "html" => "text/html; charset=utf-8", "js" => "text/javascript", "css" => "text/css", "svg" => "image/svg+xml", _ => continue };
            let cache = if name.starts_with("assets/") { "public, max-age=31536000, immutable" } else { "no-cache" };
            let route = if name == "index.html" { "/".into() } else { format!("/{}", name.trim_end_matches(".html")) };
            r = r.route(&route, get(move |h: HeaderMap| async move {
                let gz = h.get(header::ACCEPT_ENCODING).and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains("gzip"));
                let head = [(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, cache), (header::VARY, "accept-encoding")];
                if gz { if let Ok(b) = fs::read(format!("{}.gz", f.display())) { return (head, [(header::CONTENT_ENCODING, "gzip")], b).into_response() } }
                fs::read(&f).map_or(StatusCode::NOT_FOUND.into_response(), |b| (head, b).into_response())
            }));
        }
    }
    r
}
async fn armor(r: Request, next: Next) -> Response {
    let api = r.uri().path().starts_with("/api/");
    let mut r = next.run(r).await;
    let h = r.headers_mut();
    for (k, v) in [("content-security-policy", "default-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'self'; frame-ancestors 'none'"), ("x-content-type-options", "nosniff"), ("referrer-policy", "no-referrer"), ("cross-origin-opener-policy", "same-origin")] { h.insert(k, HeaderValue::from_static(v)); }
    if api { h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store")); }
    r
}

pub fn router(app: Arc<App>, dir: &str) -> Router {
    Router::new()
        .route("/api/state", get(state))
        .route("/api/payments", get(payments))
        .route("/api/settings", patch(set))
        .route("/api/addresses", post(add))
        .route("/api/addresses/{id}", patch(rename).delete(remove))
        .route("/api/test/{channel}", post(test))
        .route("/api/keys", get(keys).post(new_key))
        .route("/api/keys/{id}", delete(drop_key))
        .route_layer(middleware::from_fn_with_state(app.clone(), guard))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api.md", get(|| async { ([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], include_str!("../../docs/API.md")) }))
        .route("/health", get(|| async { "ok" }))
        .merge(site(dir))
        .layer(middleware::from_fn(armor))
        .with_state(app)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn m(v: Value) -> Map<String, Value> { v.as_object().unwrap().clone() }
    #[test]
    fn secrets_stay_hidden_and_survive_edits() {
        let s = apply(&Settings::default(), &m(json!({"resend": {"key": "re_secret", "from": "a@b.c", "to": "d@e.f"}, "ntfy": {"url": "https://ntfy.sh/x", "token": "tk_secret"}, "nodes": ["https://me:hunter2@node.example:18081/"]}))).ok().unwrap();
        let shown = settings_json(&s);
        assert!(!shown.to_string().contains("secret") && !shown.to_string().contains("hunter2"));
        // sending back exactly what was shown changes nothing
        let again = apply(&s, &m(json!({"resend": shown["resend"], "ntfy": shown["ntfy"], "nodes": shown["nodes"]}))).ok().unwrap();
        assert_eq!((again.resend.unwrap().key, again.ntfy.unwrap().token, again.nodes), ("re_secret".into(), "tk_secret".into(), s.nodes.clone()));
        assert!(apply(&s, &m(json!({"resend": null}))).ok().unwrap().resend.is_none());
    }
    #[test]
    fn bad_settings_are_refused() {
        for v in [json!({"interval": 5}), json!({"nodes": []}), json!({"nodes": ["ftp://x"]}), json!({"ntfy": {"url": "topic"}}), json!({"resend": {"from": "a@b.c", "to": "d@e.f"}}), json!({"resend": {"key": "saved", "from": "a@b.c"}}), json!({"nope": 1})] {
            assert!(apply(&Settings::default(), &m(v.clone())).is_err(), "{v}")
        }
    }
}
