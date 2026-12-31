use crate::{net::Net, store::{Payment, Settings}};
use serde_json::json;

pub fn xmr(pico: u64) -> String {
    let s = format!("{}.{:012}", pico / 1_000_000_000_000, pico % 1_000_000_000_000);
    s.trim_end_matches('0').trim_end_matches('.').into()
}
pub fn pico(xmr: &str) -> Option<u64> {
    let (whole, part) = xmr.split_once('.').unwrap_or((xmr, ""));
    if whole.len() > 7 || part.len() > 12 || !(whole.to_owned() + part).bytes().all(|b| b.is_ascii_digit()) || (whole.to_owned() + part).is_empty() { return None }
    format!("{whole}{part:0<12}").parse().ok()
}
pub fn describe(p: &Payment, details: bool) -> String {
    if p.cancelled { return format!("A payment to {} is no longer in the blockchain, so don't count on it.{}", p.label, if details { format!("\n{} XMR\n{}", xmr(p.amount), p.tx) } else { String::new() }) }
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
    let (auth, id) = (format!("Bearer {token}"), format!("mongirl-{id}"));
    let mut h = if json { vec![("content-type", "application/json"), ("idempotency-key", &*id)] } else { vec![("title", title), ("tags", "moneybag")] };
    if !token.is_empty() { h.push(("authorization", &auth)) }
    let (status, body) = Net::new(s.guarded.contains(&url)).post(&url, &h, body.into_bytes(), 65536, 20).await?;
    if (200..300).contains(&status) { return Ok(()) }
    // only fixed, known services get to put their words in our answer
    let why = if channel == "ntfy" { String::new() } else { String::from_utf8_lossy(&body).chars().take(300).collect() };
    Err(format!("{status} {}", why.trim()).trim().into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn amounts() {
        for (p, s) in [(0, "0"), (1, "0.000000000001"), (500_000_000_000, "0.5"), (1_000_000_000_000, "1"), (12_340_000_000_000, "12.34")] { assert_eq!(super::xmr(p), s); assert_eq!(super::pico(s), Some(p)) }
        for bad in ["", ".", "-1", "1e3", "1.0000000000001", "99999999", "1,5", " 1"] { assert_eq!(super::pico(bad), None, "{bad}") }
        assert_eq!(super::pico(".5"), Some(500_000_000_000));
    }
}
