use crate::{App, net, notify, now, random, scan, store::*};
use axum::{Json, Router, extract::{DefaultBodyLimit, Extension, Path, Request, State as Ax}, http::{HeaderMap, HeaderValue, StatusCode, header}, middleware::{self, Next}, response::{IntoResponse, Response}, routing::{delete, get, patch, post}};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{fs, sync::Arc, time::Duration};

type A = Ax<Arc<App>>;
pub struct Fail(StatusCode, String);
impl IntoResponse for Fail { fn into_response(self) -> Response { (self.0, Json(json!({"error": self.1}))).into_response() } }
type Out = Result<Json<Value>, Fail>;
fn bad(e: impl Into<String>) -> Fail { Fail(StatusCode::BAD_REQUEST, e.into()) }
fn gone(e: &str) -> Fail { Fail(StatusCode::NOT_FOUND, e.into()) }
fn hash(s: &str) -> String { hex::encode(Sha256::digest(s)) }
const MONTH: u64 = 30 * 86400;

#[derive(Clone, Copy, PartialEq)]
enum Who { Owner, Key { write: bool } }
fn cookie(h: &HeaderMap) -> Option<&str> { h.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).find_map(|c| c.trim().strip_prefix("mongirl=")) }
fn who(app: &App, h: &HeaderMap) -> Option<Who> {
    if let Some(t) = h.get(header::AUTHORIZATION) {
        let t = hash(t.to_str().ok()?.strip_prefix("Bearer ")?.trim());
        let mut st = app.state();
        let k = st.keys.iter_mut().find(|k| k.hash == t)?;
        k.used = Some(now());
        return Some(Who::Key { write: k.write })
    }
    let t = hash(cookie(h)?);
    app.sessions().get(&t).is_some_and(|e| *e > now()).then_some(Who::Owner)
}
async fn guard(Ax(app): A, mut r: Request, next: Next) -> Response {
    let no = |c, e: &str| Fail(c, e.into()).into_response();
    match who(&app, r.headers()) {
        None => no(StatusCode::UNAUTHORIZED, "Log in, or send an API key as \"Authorization: Bearer mg_...\"."),
        Some(Who::Key { .. }) if r.uri().path().starts_with("/api/keys") => no(StatusCode::FORBIDDEN, "API keys can only be managed after logging in."),
        Some(Who::Key { write: false }) if r.method() != "GET" => no(StatusCode::FORBIDDEN, "This API key is read-only."),
        Some(w) => { r.extensions_mut().insert(w); next.run(r).await }
    }
}

#[derive(Deserialize)]
struct Login { username: String, password: String, #[serde(default)] altcha: String }
async fn challenge(Ax(app): A) -> Result<Json<altcha::Challenge>, Fail> { app.human.challenge().map(Json).ok_or(Fail(StatusCode::INTERNAL_SERVER_ERROR, "Couldn't make a challenge.".into())) }
async fn login(Ax(app): A, h: HeaderMap, Json(l): Json<Login>) -> Result<Response, Fail> {
    if !app.human.check(&l.altcha) { return Err(bad("The check that you're not a bot didn't pass. Try again.")) }
    if hash(&l.username) != hash(&app.user) || hash(&l.password) != hash(&app.pass) {
        app.human.failed();
        return Err(Fail(StatusCode::UNAUTHORIZED, "Wrong username or password.".into()))
    }
    let t = hex::encode(random::<32>());
    { let mut s = app.sessions(); s.retain(|_, e| *e > now()); s.insert(hash(&t), now() + MONTH); }
    let secure = if h.get("x-forwarded-proto").is_some_and(|p| p == "https") { "; Secure" } else { "" };
    Ok(([(header::SET_COOKIE, format!("mongirl={t}; Path=/; HttpOnly; SameSite=Strict; Max-Age={MONTH}{secure}"))], Json(json!({"ok": true}))).into_response())
}
async fn logout(Ax(app): A, h: HeaderMap) -> Response {
    if let Some(t) = cookie(&h) { app.sessions().remove(&hash(t)); }
    ([(header::SET_COOKIE, "mongirl=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0")], Json(json!({"ok": true}))).into_response()
}

/// a topic's name is all it takes to read or fake alerts, so read-only keys get the server alone
fn origin(u: &str) -> String { u.splitn(4, '/').take(3).collect::<Vec<_>>().join("/") }
fn settings_json(s: &Settings, all: bool) -> Value {
    json!({
        "interval": s.interval, "details": s.details, "minimum": notify::xmr(s.minimum), "nodes": s.nodes,
        "resend": s.resend.as_ref().map(|c| json!({"key": "saved", "from": c.from, "to": c.to})),
        "agentmail": s.agentmail.as_ref().map(|c| json!({"key": "saved", "inbox": c.inbox, "to": c.to})),
        "ntfy": s.ntfy.as_ref().map(|c| json!({"url": if all { c.url.clone() } else { origin(&c.url) + "/..." }, "token": if c.token.is_empty() { "" } else { "saved" }})),
    })
}
fn address_json(a: &Address) -> Value { json!({"id": a.id, "label": a.label, "address": a.address, "added": a.added, "since": a.since}) }
fn payment_json(p: &Payment) -> Value {
    json!({"id": p.id, "address_id": p.address_id, "label": p.label, "xmr": notify::xmr(p.amount), "tx": p.tx, "height": p.height, "time": p.time,
        "subaddress": p.subaddress, "warning": p.warning, "alerts_waiting": p.pending, "cancelled": p.cancelled})
}
fn key_json(k: &ApiKey) -> Value { json!({"id": k.id, "name": k.name, "write": k.write, "created": k.created, "used": k.used}) }

async fn state(Ax(app): A, Extension(w): Extension<Who>) -> Json<Value> {
    let st = app.state();
    let status = app.status();
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"), "status": &*status, "settings": settings_json(&st.settings, w != Who::Key { write: false }),
        "addresses": st.addresses.iter().map(address_json).collect::<Vec<_>>(), "payments": st.payments.iter().rev().take(50).map(payment_json).collect::<Vec<_>>(),
    }))
}
async fn payments(Ax(app): A) -> Json<Value> { Json(app.state().payments.iter().rev().map(payment_json).collect()) }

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
fn web(u: &str) -> bool { net::target(u).is_some() }

fn apply(old: &Settings, p: &Map<String, Value>) -> Result<Settings, Fail> {
    let mut s = old.clone();
    for (k, v) in p {
        match (k.as_str(), v) {
            ("interval", v) => s.interval = v.as_u64().filter(|n| (30..=86400).contains(n)).ok_or_else(|| bad("interval should be 30 to 86400 seconds."))?,
            ("details", v) => s.details = v.as_bool().ok_or_else(|| bad("details should be true or false."))?,
            ("minimum", v) => s.minimum = v.as_str().and_then(|v| notify::pico(v.trim())).ok_or_else(|| bad("minimum should be an amount in XMR as text, like \"0.001\"."))?,
            ("nodes", Value::Array(n)) => {
                let n = n.iter().filter_map(Value::as_str).map(str::trim).filter(|n| !n.is_empty())
                    .map(|n| n.trim_end_matches('/').into()).collect::<Vec<String>>();
                if n.is_empty() || n.len() > 5 || !n.iter().all(|n| web(n)) { return Err(bad("nodes should be 1 to 5 web addresses, like https://node.example:18081.")) }
                let mut hosts = n.iter().filter_map(|n| net::server(n)).map(|x| x.1).collect::<Vec<_>>();
                hosts.sort();
                hosts.dedup();
                if hosts.len() < n.len() { return Err(bad("Use nodes on different servers, so they can check each other.")) }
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
                // or a saved token could be sent to any server
                if let Some(o) = o && !o.token.is_empty() && c.token == o.token && m.get("token").is_none_or(|t| t == "saved") && net::server(&o.url) != net::server(&c.url) {
                    return Err(bad("Enter the access token again when you change the ntfy server."))
                }
                s.ntfy = Some(c)
            }
            _ => return Err(bad(format!("{k} isn't a setting, or has the wrong type."))),
        }
    }
    Ok(s)
}
fn save(app: &App, st: &crate::store::State) -> Result<(), Fail> { app.store.save(st).map_err(|e| { eprintln!("{e}"); Fail(StatusCode::INTERNAL_SERVER_ERROR, e) }) }

/// Addresses in `new` that weren't already there for the same purpose.
fn added(old: &Settings, new: &Settings) -> Vec<String> {
    let topic = |s: &Settings| s.ntfy.as_ref().map(|c| c.url.clone());
    new.nodes.iter().filter(|n| !old.nodes.contains(n)).cloned().chain(topic(new).filter(|u| topic(old).as_ref() != Some(u))).collect()
}
/// An API key may not point MonGirl at its own network; only you can, after logging in.
/// What a key adds stays on that list, and is checked again at every connection.
fn guard_new(old: &Settings, new: &mut Settings, key: bool) {
    if key { let a = added(old, new); new.guarded.extend(a) }
    let used: Vec<String> = new.nodes.iter().cloned().chain(new.ntfy.iter().map(|c| c.url.clone())).collect();
    new.guarded.retain(|g| used.contains(g));
    new.guarded.sort();
    new.guarded.dedup();
}
async fn set(Ax(app): A, Extension(w): Extension<Who>, Json(p): Json<Map<String, Value>>) -> Out {
    let key = w != Who::Owner;
    if key {
        let old = app.state().settings.clone();
        for u in added(&old, &apply(&old, &p)?) {
            if !net::leads_outside(&u).await { return Err(Fail(StatusCode::FORBIDDEN, "An API key can only use servers on the public internet. Log in to use a private one.".into())) }
        }
    }
    let mut st = app.state();
    let mut new = apply(&st.settings, &p)?;
    guard_new(&st.settings, &mut new, key);
    st.settings = new;
    save(&app, &st)?;
    app.wake.notify_one();
    Ok(Json(settings_json(&st.settings, true)))
}

fn label(s: &str) -> String { let s: String = s.trim().chars().filter(|c| !c.is_control()).take(60).collect(); if s.is_empty() { "Wallet".into() } else { s } }
#[derive(Deserialize)]
struct NewAddress { #[serde(default)] label: String, address: String, view_key: String }
async fn add(Ax(app): A, Json(n): Json<NewAddress>) -> Out {
    scan::pair(&n.address, &n.view_key).map_err(bad)?;
    let mut st = app.state();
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
    let mut st = app.state();
    let a = st.addresses.iter_mut().find(|a| a.id == id).ok_or_else(|| gone("No address with that id."))?;
    a.label = label(&r.label);
    let a = a.clone();
    for p in st.payments.iter_mut().filter(|p| p.address_id == id) { p.label = a.label.clone() }
    save(&app, &st)?;
    Ok(Json(address_json(&a)))
}
async fn remove(Ax(app): A, Path(id): Path<String>) -> Out {
    let mut st = app.state();
    if !st.addresses.iter().any(|a| a.id == id) { return Err(gone("No address with that id.")) }
    st.addresses.retain(|a| a.id != id);
    st.payments.retain(|p| p.address_id != id);
    save(&app, &st)?;
    app.wake.notify_one();
    Ok(Json(json!({"ok": true})))
}
async fn test(Ax(app): A, Path(c): Path<String>) -> Out {
    let s = app.state().settings.clone();
    notify::send(&s, &c, &hex::encode(random::<8>()), "MonGirl test", "Alerts are working.").await.map_err(|e| Fail(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({"ok": true})))
}

async fn keys(Ax(app): A) -> Json<Value> { Json(app.state().keys.iter().map(key_json).collect()) }
#[derive(Deserialize)]
struct NewKey { #[serde(default)] name: String, #[serde(default)] write: bool }
async fn new_key(Ax(app): A, Json(n): Json<NewKey>) -> Out {
    let t = format!("mg_{}", hex::encode(random::<24>()));
    let mut st = app.state();
    if st.keys.len() >= 20 { return Err(bad("20 keys is the limit. Delete one first.")) }
    let k = ApiKey { id: hex::encode(random::<4>()), name: if n.name.trim().is_empty() { "AI".into() } else { label(&n.name) }, hash: hash(&t), write: n.write, created: now(), used: None };
    st.keys.push(k.clone());
    save(&app, &st)?;
    let mut o = key_json(&k);
    o["key"] = t.into();
    Ok(Json(o))
}
async fn drop_key(Ax(app): A, Path(id): Path<String>) -> Out {
    let mut st = app.state();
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
    let https = r.headers().get("x-forwarded-proto").is_some_and(|p| p == "https");
    // nobody gets to hold a request open and fill the memory
    let mut r = tokio::time::timeout(Duration::from_secs(30), next.run(r)).await.unwrap_or_else(|_| StatusCode::REQUEST_TIMEOUT.into_response());
    let h = r.headers_mut();
    for (k, v) in [("content-security-policy", "default-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'self'; frame-ancestors 'none'"), ("x-content-type-options", "nosniff"), ("referrer-policy", "no-referrer"), ("cross-origin-opener-policy", "same-origin")] { h.insert(k, HeaderValue::from_static(v)); }
    if https { h.insert(header::STRICT_TRANSPORT_SECURITY, HeaderValue::from_static("max-age=2592000")); }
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
        .route("/api/challenge", get(challenge))
        .route("/api/logout", post(logout))
        .route("/api.md", get(|| async { ([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], include_str!("../../docs/API.md")) }))
        .route("/health", get(|| async { "ok" }))
        .merge(site(dir))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(middleware::from_fn(armor))
        .with_state(app)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn m(v: Value) -> Map<String, Value> { v.as_object().unwrap().clone() }
    #[test]
    fn secrets_stay_hidden_and_survive_edits() {
        let s = apply(&Settings::default(), &m(json!({"resend": {"key": "re_secret", "from": "a@b.c", "to": "d@e.f"}, "ntfy": {"url": "https://ntfy.sh/x", "token": "tk_secret"}}))).ok().unwrap();
        let shown = settings_json(&s, true);
        assert_eq!(settings_json(&s, false)["ntfy"]["url"], "https://ntfy.sh/...");
        assert!(!shown.to_string().contains("secret"));
        // sending back exactly what was shown changes nothing
        let again = apply(&s, &m(json!({"resend": shown["resend"], "ntfy": shown["ntfy"]}))).ok().unwrap();
        assert_eq!((again.resend.unwrap().key, again.ntfy.unwrap().token), ("re_secret".into(), "tk_secret".into()));
        assert!(apply(&s, &m(json!({"resend": null}))).ok().unwrap().resend.is_none());
    }
    #[test]
    fn bad_settings_are_refused() {
        for v in [json!({"interval": 5}), json!({"minimum": 1}), json!({"minimum": "-1"}), json!({"nodes": []}), json!({"nodes": ["ftp://x"]}), json!({"nodes": ["http://1.1.1.1/@10.0.0.5:18081"]}), json!({"nodes": ["http://a:b@node.example"]}), json!({"nodes": ["http://1.1.1.1?@10.0.0.5"]}), json!({"ntfy": {"url": "topic"}}), json!({"resend": {"from": "a@b.c", "to": "d@e.f"}}), json!({"resend": {"key": "saved", "from": "a@b.c"}}), json!({"nope": 1})] {
            assert!(apply(&Settings::default(), &m(v.clone())).is_err(), "{v}")
        }
    }
    #[test]
    fn a_saved_token_never_goes_to_another_server() {
        let s = apply(&Settings::default(), &m(json!({"ntfy": {"url": "https://ntfy.sh/x", "token": "tk"}}))).ok().unwrap();
        let try_it = |v: Value| apply(&s, &m(json!({"ntfy": v}))).ok().map(|s| s.ntfy.unwrap().token);
        assert_eq!(try_it(json!({"url": "https://ntfy.sh/y"})), Some("tk".into()));
        for u in ["https://evil.example/x", "http://ntfy.sh/x", "https://ntfy.sh.evil.example/x", "https://ntfy.sh:444/x", "https://ntfy.sh@evil.example/x"] {
            assert_eq!(try_it(json!({"url": u})), None, "{u}");
            assert_eq!(try_it(json!({"url": u, "token": "saved"})), None, "{u}");
        }
        assert_eq!(try_it(json!({"url": "https://mine.example/x", "token": "new"})), Some("new".into()));
    }
    #[test]
    fn what_a_key_adds_stays_guarded() {
        let nodes = |n: &[&str]| Settings { nodes: n.iter().map(|x| x.to_string()).collect(), ..Default::default() };
        let mine = nodes(&["http://10.0.0.5:18081"]);
        let mut by_key = nodes(&["http://10.0.0.5:18081", "https://a.example"]);
        guard_new(&mine, &mut by_key, true);
        assert_eq!(by_key.guarded, ["https://a.example"], "yours isn't");
        let mut saved_again = by_key.clone();
        guard_new(&by_key, &mut saved_again, false);
        assert_eq!(saved_again.guarded, ["https://a.example"], "pressing Save doesn't lift it");
        let mut reuse = mine.clone();
        reuse.ntfy = Some(Ntfy { url: "http://10.0.0.5:18081".into(), token: String::new() });
        assert_eq!(added(&mine, &reuse), ["http://10.0.0.5:18081"], "your private node isn't free to use for alerts");
        saved_again.nodes.pop();
        guard_new(&by_key, &mut saved_again, false);
        assert!(saved_again.guarded.is_empty());
    }
    #[test]
    fn nodes_must_be_different() {
        assert!(apply(&Settings::default(), &m(json!({"nodes": ["https://a.example", "https://A.example:443/x"]}))).is_err());
        assert!(apply(&Settings::default(), &m(json!({"nodes": ["https://a.example", "https://b.example"], "minimum": "0.001"}))).is_ok_and(|s| s.minimum == 1_000_000_000));
    }
}
