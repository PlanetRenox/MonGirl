//! The one way out: a small HTTP client with a size limit, that can be told to stay out of private networks.
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Request, Uri, body::Bytes};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{client::legacy::{Client, connect::{HttpConnector, dns::Name}}, rt::TokioExecutor};
use std::{future::Future, io, net::{IpAddr, SocketAddr}, pin::Pin, task::{Context, Poll}, time::Duration};
use tower_service::Service;

/// Checks every address at the moment of connecting, so a name can't be pointed somewhere else later.
#[derive(Clone)]
struct Dns { public_only: bool }
impl Service<Name> for Dns {
    type Response = std::vec::IntoIter<SocketAddr>;
    type Error = io::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, io::Error>> + Send>>;
    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), io::Error>> { Poll::Ready(Ok(())) }
    fn call(&mut self, name: Name) -> Self::Future {
        let public_only = self.public_only;
        Box::pin(async move {
            let ok: Vec<_> = tokio::net::lookup_host((name.as_str(), 0)).await?.filter(|a| !public_only || public(a.ip())).collect();
            if ok.is_empty() { Err(io::ErrorKind::PermissionDenied.into()) } else { Ok(ok.into_iter()) }
        })
    }
}

#[derive(Clone)]
pub struct Net { client: Client<HttpsConnector<HttpConnector<Dns>>, Full<Bytes>>, public_only: bool }
impl Net {
    pub fn new(public_only: bool) -> Self {
        let mut http = HttpConnector::new_with_resolver(Dns { public_only });
        http.enforce_http(false);
        http.set_connect_timeout(Some(Duration::from_secs(10)));
        // the alternative needs a much bigger C library; nothing sent here has to stay secret for decades
        #[allow(deprecated)]
        let https = HttpsConnectorBuilder::new().with_provider_and_webpki_roots(rustls::crypto::ring::default_provider()).expect("ring supports TLS 1.2 and 1.3").https_or_http().enable_http1().wrap_connector(http);
        Self { client: Client::builder(TokioExecutor::new()).pool_idle_timeout(Duration::from_secs(30)).build(https), public_only }
    }
    /// Status and body. Never follows redirects.
    pub async fn post(&self, url: &str, headers: &[(&str, &str)], body: Vec<u8>, limit: usize, seconds: u64) -> Result<(u16, Vec<u8>), &'static str> {
        let uri = target(url).ok_or("isn't a usable address")?;
        if self.public_only && literal(&uri).is_some_and(|ip| !public(ip)) { return Err("couldn't connect") }
        let mut r = Request::post(uri).header("user-agent", "mongirl");
        for (k, v) in headers { r = r.header(*k, *v) }
        let r = r.body(Full::new(body.into())).map_err(|_| "has characters that can't be sent")?;
        let go = async {
            let res = self.client.request(r).await.map_err(|_| "couldn't connect")?;
            let status = res.status().as_u16();
            let body = Limited::new(res.into_body(), limit).collect().await.map_err(|_| "sent too much, or stopped halfway")?;
            Ok((status, body.to_bytes().to_vec()))
        };
        tokio::time::timeout(Duration::from_secs(seconds), go).await.unwrap_or(Err("timed out"))
    }
}

/// An http(s) address without a login in it, read by the same parser that connects.
pub fn target(url: &str) -> Option<Uri> {
    if url.contains(['@', '\\', '#']) || url.chars().any(|c| c.is_whitespace() || c.is_control()) { return None }
    url.parse::<Uri>().ok().filter(|u| matches!(u.scheme_str(), Some("http" | "https")) && u.host().is_some_and(|h| !h.is_empty()))
}
fn literal(u: &Uri) -> Option<IpAddr> { u.host()?.trim_matches(['[', ']']).parse().ok() }
/// scheme, name and port: what makes two addresses the same server
pub fn server(url: &str) -> Option<(bool, String, u16)> {
    let u = target(url)?;
    let tls = u.scheme_str() == Some("https");
    Some((tls, u.host()?.to_lowercase(), u.port_u16().unwrap_or(if tls { 443 } else { 80 })))
}
fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let [a, b, c, _] = v.octets();
            !(v.is_private() || v.is_loopback() || v.is_link_local() || v.is_broadcast() || v.is_documentation() || a == 0 || a >= 224 || (a == 100 && b & 0xc0 == 64) || (a == 198 && b & 0xfe == 18) || (a == 192 && b == 0 && c == 0))
        }
        IpAddr::V6(v) => match v.to_ipv4_mapped() {
            Some(v) => public(v.into()),
            None => { let s = v.segments(); s[0] & 0xe000 == 0x2000 && s[0] != 0x2002 && !(s[0] == 0x2001 && (s[1] < 0x200 || s[1] == 0xdb8)) }
        },
    }
}
pub async fn leads_outside(url: &str) -> bool {
    let Some(u) = target(url) else { return false };
    if let Some(ip) = literal(&u) { return public(ip) }
    let ips: Vec<_> = tokio::net::lookup_host((u.host().unwrap_or(""), 0)).await.map(|l| l.collect()).unwrap_or_default();
    !ips.is_empty() && ips.iter().all(|a| public(a.ip()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn private_networks_are_out_of_reach() {
        for ip in ["127.0.0.1", "10.1.2.3", "172.18.0.1", "192.168.1.1", "169.254.169.254", "100.64.0.1", "0.0.0.0", "::1", "fd00::1", "fe80::1", "::ffff:10.0.0.1", "64:ff9b::a00:1", "2002:a00:1::"] { assert!(!public(ip.parse().unwrap()), "{ip}") }
        for ip in ["1.1.1.1", "95.217.1.1", "2606:4700::1111"] { assert!(public(ip.parse().unwrap()), "{ip}") }
        for u in ["http://127.0.0.1:1", "http://localhost", "http://[::1]:80", "http://2130706433/", "http://1.1.1.1/@127.0.0.1", "http://1.1.1.1@127.0.0.1/", "http://1.1.1.1\\@127.0.0.1", "http:///x", "file:///etc/passwd"] { assert!(!leads_outside(u).await, "{u}") }
        assert!(leads_outside("https://1.1.1.1/").await);
    }
    #[tokio::test]
    async fn the_client_itself_refuses_and_limits() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move { loop { let (mut s, _) = l.accept().await.unwrap(); tokio::spawn(async move { let _ = s.read(&mut [0; 2048]).await; let _ = s.write_all(b"HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n").await; for _ in 0..50 { if s.write_all(&[b'x'; 1000]).await.is_err() { break } } }); } });
        for host in ["localhost", "127.0.0.1", "2130706433"] {
            let u = format!("http://{host}:{port}/");
            assert_eq!(Net::new(true).post(&u, &[], vec![], 99_999, 5).await, Err("couldn't connect"), "{u}");
            assert_eq!(Net::new(false).post(&u, &[], vec![], 99_999, 5).await.unwrap().1.len(), 50_000);
        }
        assert_eq!(Net::new(false).post(&format!("http://127.0.0.1:{port}/"), &[], vec![], 9_999, 5).await, Err("sent too much, or stopped halfway"));
    }
}
