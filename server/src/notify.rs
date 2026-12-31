use crate::store::{Payment, Settings};
use serde_json::json;
use simple_request::{Request, TokioClient, hyper::Request as Http};
use std::{io::Read, time::Duration};

pub fn xmr(pico: u64) -> String {
    let s = format!("{}.{:012}", pico / 1_000_000_000_000, pico % 1_000_000_000_000);
    s.trim_end_matches('0').trim_end_matches('.').into()
}
pub fn describe(p: &Payment, details: bool) -> String {
    let mut s = if details { format!("{} XMR to {}\nBlock {}\n{}", xmr(p.amount), p.label, p.height, p.tx) } else { format!("New payment to {}", p.label) };
    if let Some(w) = &p.warning { s += &format!("\n{w}") }
    s
}

/// `id` keeps a retry from being delivered twice, where the service supports that.
pub async fn send(s: &Settings, channel: &str, id: &str, title: &str, text: &str) -> Result<(), String> {
    let (url, token, body, json) = match channel {
        "resend" => { let c = s.resend.as_ref().ok_or("Resend isn't set up")?; ("https://api.resend.com/emails".into(), &c.key, json!({"from": c.from, "to": [c.to], "subject": title, "text": text}).to_string(), true) }
        "agentmail" => { let c = s.agentmail.as_ref().ok_or("AgentMail isn't set up")?; (format!("https://api.agentmail.to/v0/inboxes/{}/messages/send", c.inbox.replace('@', "%40")), &c.key, json!({"to": [c.to], "subject": title, "text": text}).to_string(), true) }
        "ntfy" => { let c = s.ntfy.as_ref().ok_or("ntfy isn't set up")?; (c.url.clone(), &c.token, text.into(), false) }
        _ => return Err("unknown channel".into()),
    };
    let mut r = Http::post(&url).header("user-agent", "mongirl");
    if !token.is_empty() { r = r.header("authorization", format!("Bearer {token}")) }
    r = if json { r.header("content-type", "application/json").header("idempotency-key", format!("mongirl-{id}")) } else { r.header("title", title).header("tags", "moneybag") };
    let mut r = Request::from(r.body(body.into_bytes().into()).map_err(|_| "the address or key has characters that can't be sent")?);
    r.set_response_size_limit(Some(65536));
    let go = async {
        let client = TokioClient::with_connection_pool().map_err(|e| format!("{e:?}"))?;
        let res = client.request(r).await.map_err(|_| "couldn't connect".to_string())?;
        let status = res.status();
        if status.is_success() { return Ok(()) }
        let mut why = String::new();
        if let Ok(b) = res.body().await { let _ = b.take(300).read_to_string(&mut why); }
        Err(format!("{} {}", status.as_u16(), why.trim()))
    };
    tokio::time::timeout(Duration::from_secs(20), go).await.unwrap_or(Err("timed out".into()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn amounts() {
        for (p, s) in [(0, "0"), (1, "0.000000000001"), (500_000_000_000, "0.5"), (1_000_000_000_000, "1"), (12_340_000_000_000, "12.34")] { assert_eq!(super::xmr(p), s) }
    }
}
