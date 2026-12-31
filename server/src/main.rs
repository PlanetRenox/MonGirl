mod api;
mod human;
mod net;
mod notify;
mod scan;
mod store;
use std::{collections::HashMap, env, io::{Read, Write}, net::TcpStream, process::exit, sync::{Arc, Mutex, MutexGuard}, time::{Duration, SystemTime, UNIX_EPOCH}};

pub struct App {
    pub user: String,
    pub pass: String,
    pub store: store::Store,
    pub state: Mutex<store::State>,
    pub status: Mutex<scan::Status>,
    /// login token hash -> expiry
    pub sessions: Mutex<HashMap<String, u64>>,
    pub human: human::Human,
    pub wake: tokio::sync::Notify,
}
/// a panic elsewhere must not turn every later request into one
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> { m.lock().unwrap_or_else(|e| e.into_inner()) }
impl App {
    pub fn state(&self) -> MutexGuard<'_, store::State> { lock(&self.state) }
    pub fn status(&self) -> MutexGuard<'_, scan::Status> { lock(&self.status) }
    pub fn sessions(&self) -> MutexGuard<'_, HashMap<String, u64>> { lock(&self.sessions) }
}
pub fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) }
pub fn random<const N: usize>() -> [u8; N] { let mut b = [0; N]; getrandom::fill(&mut b).expect("the system has randomness"); b }
fn stop(why: impl std::fmt::Display) -> ! { eprintln!("{why}"); exit(1) }
fn var(k: &str) -> Option<String> { env::var(k).ok().filter(|v| !v.is_empty()) }

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let port = var("PORT").map_or(8080, |p| p.parse().unwrap_or_else(|_| stop("PORT should be a number")));
    if env::args().nth(1).as_deref() == Some("health") {
        let ok = TcpStream::connect(("127.0.0.1", port)).and_then(|mut s| {
            s.set_read_timeout(Some(Duration::from_secs(5)))?;
            s.write_all(b"GET /health HTTP/1.0\r\n\r\n")?;
            let mut b = [0; 12];
            s.read_exact(&mut b)?;
            Ok(b.ends_with(b"200"))
        });
        exit(!ok.unwrap_or(false) as i32)
    }
    let (Some(user), Some(pass)) = (var("USERNAME"), var("PASSWORD")) else { stop("Set USERNAME and PASSWORD to start.") };
    if pass.chars().count() < 12 { stop("PASSWORD needs at least 12 characters: it protects your view keys.") }
    let path = var("DATA_DIR").unwrap_or("/data".into()) + "/mongirl.bin";
    let (store, state) = store::Store::load(path.into(), &pass, var("OLD_PASSWORD").as_deref()).unwrap_or_else(|e| stop(e));
    // fail now, not after the first payment
    store.save(&state).unwrap_or_else(|e| stop(e));
    let app = Arc::new(App { user, pass, store, state: state.into(), status: Default::default(), sessions: Default::default(), human: Default::default(), wake: Default::default() });
    let web = api::router(app.clone(), &var("SITE_DIR").unwrap_or("/site".into()));
    let l = tokio::net::TcpListener::bind(("0.0.0.0", port)).await.unwrap_or_else(|e| stop(e));
    eprintln!("MonGirl is up on port {port}");
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap_or_else(|e| stop(e));
    tokio::select! {
        r = async { axum::serve(l, web).await } => stop(format!("{r:?}")),
        _ = scan::run(app.clone()) => {}
        _ = term.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}
