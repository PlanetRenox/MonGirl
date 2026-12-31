//! Downloads new blocks once and tests them against every address.
use crate::{App, net::Net, now, notify, store::{Address, Payment, State}};
use monero_daemon_rpc::prelude::*;
use monero_wallet::{ScanError, Scanner, ViewPair, address::{AddressType, MoneroAddress, Network, SubaddressIndex}, ed25519::Scalar, interface::ScannableBlock, transaction::Timelock};
use serde::Serialize;
use std::{collections::BTreeMap, sync::{Arc, atomic::{AtomicUsize, Ordering::Relaxed}}, time::Duration};
use zeroize::Zeroizing;

const BATCH: u64 = 10;
/// blocks two honest nodes can be apart
const NEAR: u64 = 3;
/// well above a real batch of blocks; what a node sends can grow tenfold in memory, and the limit is 128 MB
const MOST: usize = 4 << 20;

#[derive(Clone, Default, Serialize)]
pub struct Node { pub url: String, pub height: Option<u64>, pub error: Option<String> }
#[derive(Clone, Default, Serialize)]
pub struct Status { pub height: Option<u64>, pub tip: Option<u64>, pub checked: Option<u64>, pub error: Option<String>, pub nodes: Vec<Node> }

/// Checks that the view key belongs to the address, so a typo can't silently watch nothing.
pub fn pair(address: &str, view_key: &str) -> Result<ViewPair, &'static str> {
    let a = MoneroAddress::from_str(Network::Mainnet, address.trim()).map_err(|_| "That isn't a valid Monero address.")?;
    if *a.kind() != AddressType::Legacy { return Err("Use the wallet's main address, the one that starts with 4. Its subaddresses are watched too.") }
    let raw: [u8; 32] = hex::decode(view_key.trim()).ok().and_then(|k| k.try_into().ok()).ok_or("The private view key should be 64 letters and numbers.")?;
    let view = Zeroizing::new(Scalar::read(&mut &raw[..]).map_err(|_| "That isn't a valid private view key.")?);
    let p = ViewPair::new(a.spend(), view).map_err(|_| "That address can't be watched.")?;
    if p.view() == a.view() { return Ok(p) }
    Err("That private view key doesn't belong to this address.")
}
/// Main address plus the first 200 subaddresses of the first 5 accounts.
pub fn scanner(a: &Address) -> Result<Scanner, &'static str> {
    let mut s = Scanner::new(pair(&a.address, &a.view_key)?);
    for acc in 0..5 { for i in 0..200 { if let Some(x) = SubaddressIndex::new(acc, i) { s.register_subaddress(x) } } }
    Ok(s)
}

/// Payments to one address in one block, one per transaction.
pub fn find(s: &mut Scanner, a: &Address, height: u64, block: &ScannableBlock) -> Result<Vec<Payment>, ScanError> {
    let time = block.block.header.timestamp;
    let mut txs = BTreeMap::<[u8; 32], Payment>::new();
    let mut block = block.clone();
    // the node's own claim, not covered by the block's hash: leaving it out would hide every payment. We only need it to be there
    block.output_index_for_first_ringct_output = Some(0);
    for o in s.scan(block)?.ignore_additional_timelock() {
        let tx = hex::encode(o.transaction());
        let p = txs.entry(o.transaction()).or_insert_with(|| Payment {
            id: format!("{}-{}", &tx[..16], a.id), address_id: a.id.clone(), label: a.label.clone(), tx, amount: 0, height, time,
            subaddress: o.subaddress().map(|s| (s.account(), s.address())), warning: None, keys: vec![], pending: vec![], tries: 0, tried: 0, gone: false, cancelled: false,
        });
        let key = hex::encode(o.key().compress().to_bytes());
        if p.keys.contains(&key) { p.warning = Some("Careful: part of this payment reuses a key and can't be spent.".into()); continue }
        if o.additional_timelock() != Timelock::None { p.warning = Some("Careful: the sender time-locked this payment, so it can't be spent yet.".into()) }
        p.amount = p.amount.saturating_add(o.commitment().amount);
        p.keys.push(key);
    }
    Ok(txs.into_values().collect())
}

#[derive(Clone)]
struct Rpc {
    net: Net,
    base: String,
    /// bytes this node may still send for the current question, however many answers it splits them over
    left: Arc<AtomicUsize>,
}
impl HttpTransport for Rpc {
    fn post(&self, route: &str, body: Vec<u8>, limit: Option<usize>) -> impl Send + Future<Output = Result<Vec<u8>, InterfaceError>> {
        let url = format!("{}/{route}", self.base);
        let kind = if route.ends_with(".bin") { "application/octet-stream" } else { "application/json" };
        async move {
            let most = limit.unwrap_or(MOST).min(MOST).min(self.left.load(Relaxed));
            match self.net.post(&url, &[("content-type", kind)], body, most, 60).await {
                Ok((200, b)) => { self.left.fetch_sub(b.len(), Relaxed); Ok(b) }
                Ok(_) => Err(InterfaceError::InvalidInterface("status".into())),
                Err(e) => Err(InterfaceError::InterfaceError(e.into())),
            }
        }
    }
}
struct Up { node: MoneroDaemon<Rpc>, height: u64, left: Arc<AtomicUsize> }
impl Up { fn refill(&self) { self.left.store(2 * MOST, Relaxed) } }
async fn connect(url: String, public_only: bool) -> Result<Up, String> {
    let go = async {
        let left = Arc::new(AtomicUsize::new(MOST));
        let node = MoneroDaemon::new(Rpc { net: Net::new(public_only), base: url.trim_end_matches('/').into(), left: left.clone() }).await.map_err(brief)?;
        let height = node.latest_block_number().await.map_err(brief)? as u64;
        // at one block every two minutes that's 16,000 years away
        if height > u32::MAX as u64 { return Err("claims an impossible height".into()) }
        Ok(Up { node, height, left })
    };
    tokio::time::timeout(Duration::from_secs(20), go).await.unwrap_or(Err("timed out".into()))
}
/// never repeats what a server said, so it can't be used to read something else through us
fn brief(e: InterfaceError) -> String { match e { InterfaceError::InterfaceError(e) => e, _ => "gave an answer that makes no sense".into() } }

/// The newest block that two nodes have, so no single one decides where the chain ends.
fn agreed_tip(heights: &[u64], configured: usize) -> Result<u64, &'static str> {
    let mut h = heights.to_vec();
    h.sort_unstable_by(|a, b| b.cmp(a));
    match h[..] {
        [] => Err("None of the nodes answered."),
        [only] if configured == 1 => Ok(only),
        [_] => Err("Only one node answered. Payments count once two nodes agree, so this will be tried again."),
        [high, low] if high.saturating_sub(low) > NEAR => Err("The two nodes are far apart, so one of them is wrong or behind."),
        [_, second, ..] => Ok(second),
    }
}
/// Blocks count only when a second node has the same ones: each block names the one before it, so matching the last covers them all.
async fn trusted(up: &[Up], from: u64, to: u64, alone: bool) -> Result<Vec<ScannableBlock>, String> {
    let ready: Vec<_> = up.iter().filter(|u| u.height >= to).collect();
    let mut why = "The nodes don't have the newest blocks yet.".to_string();
    for (i, u) in ready.iter().enumerate() {
        u.refill();
        let blocks: Vec<ScannableBlock> = match u.node.contiguous_scannable_blocks(from as usize..=to as usize).await { Ok(b) => b, Err(e) => { if i == 0 { why = format!("A node {}.", brief(e)) } continue } };
        let Some(last) = blocks.last().map(|b| b.block.hash()) else { continue };
        if alone { return Ok(blocks) }
        for (j, v) in ready.iter().enumerate() { v.refill(); if i != j && v.node.block_hash(to as usize).await.is_ok_and(|h| h == last) { return Ok(blocks) } }
        why = "The nodes disagree about the newest blocks, so nothing was counted.".into();
    }
    Err(why)
}

/// Where to start: right here, or as far back as the wait since the first address was added.
fn begin(tip: u64, added: u64, now: u64) -> u64 { tip.saturating_sub(now.saturating_sub(added) / 120) }

fn record(st: &mut State, mut p: Payment, channels: &[String]) {
    if let Some(x) = st.payments.iter_mut().find(|x| x.id == p.id) {
        // it came back in another block; only say so if we had said it was gone
        if x.cancelled { (x.pending, x.tries, x.warning) = (channels.to_vec(), 0, p.warning) }
        (x.height, x.time, x.gone, x.cancelled) = (p.height, p.time, false, false);
        return
    }
    if p.amount < st.settings.minimum { return }
    if p.keys.iter().any(|k| st.payments.iter().any(|x| x.keys.contains(k))) { p.warning = Some("Careful: this payment reuses a key from an earlier one and can't be spent.".into()) }
    p.pending = channels.to_vec();
    st.payments.push(p);
    if st.payments.len() > 1000 {
        // the smallest one goes first, so dust can't push out real payments, but never one of the newest hundred
        let i = st.payments.iter().enumerate().take(900).filter(|(_, p)| !p.gone).min_by_key(|(_, p)| p.amount).map_or(0, |(i, _)| i);
        st.payments.remove(i);
    }
}
/// A reorg replaced blocks we've read: forget the last ones and return where to read again.
fn step_back(st: &mut State) -> u64 {
    let keep = st.chain.len().saturating_sub(10);
    if keep == 0 {
        // everything we remember is replaced; an empty hash accepts whatever two nodes agree on
        let first = st.chain.first().map_or(1, |c| c.0);
        st.chain = vec![(first.saturating_sub(10).max(1), String::new())];
    } else { st.chain.truncate(keep) }
    let last = st.chain.last().expect("never empty here").0;
    for p in st.payments.iter_mut().filter(|p| p.height > last) { p.gone = true }
    last + 1
}
/// Payments that stayed gone for ten blocks are reported as cancelled.
fn cancel(st: &mut State, height: u64, channels: &[String]) {
    for p in st.payments.iter_mut().filter(|p| p.gone && !p.cancelled && p.height + 10 < height) {
        (p.cancelled, p.tries) = (true, 0);
        p.warning = Some("No longer in the blockchain, so don't count on it.".into());
        p.pending = channels.to_vec();
    }
}

pub async fn check(app: &App) -> Result<(), String> {
    let (urls, guarded, mut watch) = { let st = app.state(); (st.settings.nodes.clone(), st.settings.guarded.clone(), st.addresses.clone()) };
    if watch.is_empty() { *app.status() = Status::default(); return Ok(()) }
    let mut tasks = tokio::task::JoinSet::new();
    for (i, u) in urls.iter().cloned().enumerate() { let g = guarded.contains(&u); tasks.spawn(async move { (i, connect(u, g).await) }); }
    let mut nodes: Vec<Node> = urls.iter().map(|u| Node { url: u.clone(), ..Default::default() }).collect();
    let mut up = vec![];
    while let Some(Ok((i, r))) = tasks.join_next().await {
        match r { Ok(u) => { nodes[i].height = Some(u.height); up.push((i, u)) } Err(e) => nodes[i].error = Some(e) }
    }
    app.status().nodes = nodes;
    up.sort_by_key(|n| n.0);
    let up: Vec<Up> = up.into_iter().map(|n| n.1).collect();
    let tip = agreed_tip(&up.iter().map(|u| u.height).collect::<Vec<_>>(), urls.len())?;

    let mut next = {
        let mut st = app.state();
        let next = st.chain.last().map(|c| c.0 + 1).unwrap_or_else(|| begin(tip, watch.iter().map(|a| a.added).min().unwrap_or(0), now()) + 1);
        if tip + NEAR < next { return Err("The nodes are behind what was already checked.".into()) }
        for a in &mut st.addresses { a.since.get_or_insert(next); }
        for w in &mut watch { w.since.get_or_insert(next); }
        next
    };
    app.status().tip = Some(tip);
    let mut scanners = vec![];
    for a in watch { let s = scanner(&a)?; scanners.push((a, s)); }

    let mut batch = BATCH;
    while next <= tip {
        let end = (next + batch - 1).min(tip);
        let blocks = match trusted(&up, next, end, urls.len() == 1).await {
            Ok(b) => b,
            // ten big blocks can be over the size limit; one never is
            Err(_) if end > next => { batch = 1; continue }
            Err(e) => return Err(e),
        };
        {
            let mut st = app.state();
            if let (Some((h, hash)), Some(b)) = (st.chain.last(), blocks.first()) && h + 1 == next && !hash.is_empty() && *hash != hex::encode(b.block.header.previous) {
                next = step_back(&mut st);
                continue
            }
        }
        let mut found = vec![];
        let mut seen = vec![];
        for (height, block) in (next..).zip(&blocks) {
            for (a, s) in &mut scanners {
                if a.since.is_some_and(|x| height < x) { continue }
                found.extend(find(s, a, height, block).map_err(|e| match e {
                    ScanError::UnsupportedProtocol(_) => "Monero has upgraded. Update MonGirl to keep watching.",
                    _ => "A block couldn't be read.",
                })?);
            }
            seen.push((height, hex::encode(block.block.hash())));
            tokio::task::yield_now().await;
        }
        let mut st = app.state();
        // an address or a channel may have changed while the blocks were loading
        let channels = st.settings.channels();
        for p in found { if st.addresses.iter().any(|a| a.id == p.address_id) { record(&mut st, p, &channels) } }
        if st.addresses.is_empty() { return Ok(()) }
        cancel(&mut st, end, &channels);
        st.newest = blocks.last().map_or(0, |b| b.block.header.timestamp);
        st.chain.extend(seen);
        let extra = st.chain.len().saturating_sub(40);
        st.chain.drain(..extra);
        app.store.save(&st)?;
        app.status().height = Some(end);
        next = end + 1;
    }
    app.status().height = Some(next - 1);
    // 0 until the first new block after adding a wallet
    if (1..now().saturating_sub(7200)).contains(&app.state().newest) { return Err("The nodes haven't had a new block for over two hours, so they may be stuck.".into()) }
    Ok(())
}

/// Sends what's waiting; whatever fails stays queued. After 20 tries it's tried once an hour.
pub async fn deliver(app: &App) {
    let (settings, queue) = { let st = app.state(); (st.settings.clone(), st.payments.iter().filter(|p| !p.pending.is_empty() && (p.tries < 20 || p.tried + 3600 < now())).cloned().collect::<Vec<_>>()) };
    if queue.is_empty() { return }
    let on = settings.channels();
    let mut sent: Vec<(String, String)> = vec![];
    for c in &on {
        let mine: Vec<&Payment> = queue.iter().filter(|p| p.pending.contains(c)).collect();
        // a burst becomes one message, so it can't use up an email quota
        let batches: Vec<&[&Payment]> = if mine.len() > 3 { vec![&mine[..]] } else { mine.chunks(1).collect() };
        for b in batches {
            let (title, text) = message(b, settings.details);
            let id = format!("{}-{}-{c}{}", b[0].id, b.len(), if b[0].cancelled { "-gone" } else { "" });
            match notify::send(&settings, c, &id, &title, &text).await {
                Ok(()) => sent.extend(b.iter().map(|p| (p.id.clone(), c.clone()))),
                // the rest would fail too, and waiting for each would hold up checking
                Err(e) => { eprintln!("{c}: {e}"); break }
            }
        }
    }
    let mut st = app.state();
    for q in &queue {
        let Some(x) = st.payments.iter_mut().find(|x| x.id == q.id) else { continue };
        x.pending.retain(|c| on.contains(c) && !sent.iter().any(|s| s.0 == q.id && s.1 == *c));
        (x.tries, x.tried) = (x.tries.saturating_add(1), now());
    }
    if let Err(e) = app.store.save(&st) { eprintln!("{e}") }
}
fn message(b: &[&Payment], details: bool) -> (String, String) {
    if let [p] = b { return (if p.cancelled { "Payment cancelled" } else { "Payment received" }.into(), notify::describe(p, details)) }
    let mut lines: Vec<String> = b.iter().take(20).map(|p| notify::describe(p, details).replace('\n', " · ")).collect();
    if b.len() > 20 { lines.push(format!("and {} more", b.len() - 20)) }
    (format!("{} payment updates", b.len()), lines.join("\n"))
}

pub async fn run(app: Arc<App>) {
    let (mut down, mut told) = (None, false);
    loop {
        // in its own task, so even a bug in reading a block can't take the server down
        let a = app.clone();
        let mut job = tokio::spawn(async move { check(&a).await });
        let r = match tokio::time::timeout(Duration::from_secs(1800), &mut job).await { Ok(Ok(r)) => r, Ok(Err(_)) => Err("The check stopped unexpectedly.".into()), Err(_) => { job.abort(); Err("The check took too long.".into()) } };
        { let mut s = app.status(); s.checked = Some(now()); s.error = r.as_ref().err().cloned(); }
        deliver(&app).await;
        let settings = app.state().settings.clone();
        let shout = async |title: &str, text: &str| for c in settings.channels() { if let Err(e) = notify::send(&settings, &c, &hex::encode(crate::random::<8>()), title, text).await { eprintln!("{c}: {e}") } };
        match r {
            Ok(()) => { if told { shout("MonGirl is watching again", "Missed blocks have been checked.").await } (down, told) = (None, false) }
            Err(e) => {
                eprintln!("check: {e}");
                if !told && now() - *down.get_or_insert(now()) >= 1800 { told = true; shout("MonGirl can't check for payments", &e).await }
            }
        }
        tokio::select! { _ = tokio::time::sleep(Duration::from_secs(settings.interval)) => {} _ = app.wake.notified() => {} }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // the Monero General Fund publishes its view key
    const FUND: &str = "44AFFq5kSiGBoZ4NMDwYtN18obc8AemS33DBLWs3H7otXft3XjrpDtQGv7SqSsaBYBb98uNbr2VBBEt7f2wfn3RVGQBEP3A";
    const VIEW: &str = "f359631075708155cc3d92a32b75a7d02a5dcf27756707b47a2b31b21c389501";
    fn fund() -> Address { Address { id: "fund".into(), label: "Fund".into(), address: FUND.into(), view_key: VIEW.into(), added: 0, since: None } }

    #[test]
    fn keys_are_checked() {
        assert!(pair(FUND, VIEW).is_ok());
        assert!(pair(&format!(" {FUND}\n"), VIEW).is_ok());
        assert!(pair(FUND, &format!("{}2", &VIEW[..63])).is_err());
        assert!(pair(FUND, "nope").is_err());
        assert!(pair(&FUND[..94], VIEW).is_err());
        let sub = pair(FUND, VIEW).unwrap().subaddress(Network::Mainnet, SubaddressIndex::new(0, 1).unwrap()).to_string();
        assert!(pair(&sub, VIEW).err().unwrap().contains("starts with 4"));
    }
    #[test]
    fn starts_now_not_in_the_past() {
        assert_eq!(begin(1000, 50, 60), 1000);
        assert_eq!(begin(1000, 0, 3600), 970);
    }
    fn pay(id: &str, key: &str, height: u64) -> Payment { Payment { id: id.into(), address_id: "a".into(), label: "L".into(), tx: "t".into(), amount: 5, height, time: 1, subaddress: None, warning: None, keys: vec![key.into()], pending: vec![], tries: 0, tried: 0, gone: false, cancelled: false } }
    #[test]
    fn a_payment_counts_once_and_reused_keys_warn() {
        let mut st = State::default();
        for x in [pay("1", "k", 1), pay("1", "k", 1), pay("2", "k", 1), pay("3", "z", 1)] { record(&mut st, x, &["ntfy".into()]) }
        assert_eq!(st.payments.len(), 3);
        assert!(st.payments[0].warning.is_none() && st.payments[1].warning.is_some() && st.payments[2].warning.is_none());
        assert_eq!(st.payments[0].pending, ["ntfy"]);
        st.settings.minimum = 6;
        record(&mut st, pay("4", "y", 1), &[]);
        assert_eq!(st.payments.len(), 3, "too small to count");
        st.payments[0].gone = true;
        record(&mut st, pay("1", "k", 9), &[]);
        assert!(!st.payments[0].gone, "but one we already have is still recognised");
    }
    #[test]
    fn dust_does_not_push_out_real_payments() {
        let mut st = State::default();
        record(&mut st, Payment { amount: 1_000_000, ..pay("real", "real", 1) }, &[]);
        for i in 0..1500 { record(&mut st, pay(&i.to_string(), &format!("k{i}"), 1), &["ntfy".into()]) }
        assert_eq!(st.payments.len(), 1000);
        assert_eq!(st.payments[0].id, "real");
        // and a small new one is never dropped before its alert
        record(&mut st, Payment { amount: 1, ..pay("small", "small", 2) }, &["ntfy".into()]);
        assert_eq!((st.payments.len(), st.payments.last().unwrap().id.as_str()), (1000, "small"));
    }
    #[test]
    fn no_single_node_decides_the_tip() {
        assert_eq!(agreed_tip(&[100, 102, 101], 3), Ok(101));
        assert_eq!(agreed_tip(&[100, u64::MAX, 101], 3), Ok(101), "a liar is outvoted");
        assert_eq!(agreed_tip(&[100, 0, 101], 3), Ok(100));
        assert_eq!(agreed_tip(&[100], 1), Ok(100), "your own node is trusted alone");
        for (h, n) in [(&[][..], 2), (&[100][..], 2), (&[100, u64::MAX][..], 2), (&[100, 0][..], 2)] { assert!(agreed_tip(h, n).is_err(), "{h:?}") }
    }
    #[test]
    fn reorgs_never_get_stuck_and_lost_payments_are_reported() {
        let on = ["ntfy".to_string()];
        // just started: fewer than ten blocks remembered
        let mut st = State { chain: vec![(500, "a".into()), (501, "b".into())], ..Default::default() };
        assert_eq!(step_back(&mut st), 491);
        assert_eq!(st.chain, [(490, String::new())]);
        // a normal one, with a payment in the replaced part
        st.chain = (500..520).map(|h| (h, "x".into())).collect();
        record(&mut st, pay("early", "1", 505), &on);
        record(&mut st, pay("lost", "2", 515), &on);
        record(&mut st, pay("moved", "3", 516), &on);
        for p in &mut st.payments { p.pending.clear() }
        assert_eq!(step_back(&mut st), 510);
        record(&mut st, pay("moved", "3", 518), &on);
        cancel(&mut st, 520, &on);
        assert!(st.payments.iter().all(|p| p.pending.is_empty()), "nothing to say yet");
        cancel(&mut st, 526, &on);
        let get = |st: &State, id: &str| st.payments.iter().find(|p| p.id == id).cloned().unwrap();
        assert!(get(&st, "lost").cancelled && get(&st, "lost").pending == on && !get(&st, "early").gone && !get(&st, "moved").gone);
        assert_eq!(get(&st, "moved").height, 518);
        assert_eq!(message(&[&get(&st, "lost")], false).0, "Payment cancelled");
        // and if it does come back after all
        record(&mut st, pay("lost", "2", 530), &on);
        assert!(!get(&st, "lost").cancelled && get(&st, "lost").warning.is_none() && get(&st, "lost").pending == on);
    }
    #[test]
    fn a_burst_is_one_message() {
        let p: Vec<Payment> = (0..30).map(|i| pay(&i.to_string(), &i.to_string(), 1)).collect();
        let (title, text) = message(&p.iter().collect::<Vec<_>>(), false);
        assert_eq!((title.as_str(), text.lines().count()), ("30 payment updates", 21));
    }
    #[tokio::test]
    async fn a_node_cannot_split_a_flood_over_many_answers() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { loop { let (mut s, _) = l.accept().await.unwrap(); tokio::spawn(async move { let _ = s.read(&mut [0; 2048]).await; let _ = s.write_all(b"HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n").await; let _ = s.write_all(&vec![b'x'; MOST / 2 + 1]).await; }); } });
        let left = Arc::new(AtomicUsize::new(2 * MOST));
        let r = Rpc { net: Net::new(false), base, left: left.clone() };
        for _ in 0..3 { assert_eq!(r.post("x", vec![], None).await.unwrap().len(), MOST / 2 + 1) }
        assert!(r.post("x", vec![], None).await.is_err() && r.post("x", vec![], None).await.is_err());
        left.store(2 * MOST, Relaxed);
        assert!(r.post("x", vec![], None).await.is_ok(), "the next question starts fresh");
    }
    /// Real donations in real blocks: cargo test -- --ignored
    #[tokio::test]
    #[ignore = "uses the network"]
    async fn finds_real_donations() {
        // the address on getmonero.org is subaddress 0/70 of this wallet
        let public = "888tNkZrPN6JsEgekjMnABU4TBzc2Dt29EPAvkRxbANsAnjyPbb3iQ1YBRk1UXcdRsiKc9dhwMVgN5S9cQUiyoogDavup3H";
        assert_eq!(pair(FUND, VIEW).unwrap().subaddress(Network::Mainnet, SubaddressIndex::new(0, 70).unwrap()).to_string(), public);
        let (d, a) = (connect("https://xmr-node.cakewallet.com:18081".into(), true).await.unwrap().node, fund());
        let mut s = scanner(&a).unwrap();
        for (h, xmr, sub, tx) in [(3839807, "6", Some((0, 70)), "a7eddd79ec491c01"), (3839118, "0.047615321467", None, "b4a6a82087ee7977")] {
            let mut b: ScannableBlock = d.contiguous_scannable_blocks(h..=h).await.unwrap().remove(0);
            // a node that lies about this used to hide the payment
            b.output_index_for_first_ringct_output = if sub.is_none() { None } else { Some(u64::MAX) };
            let p = find(&mut s, &a, h as u64, &b).unwrap();
            assert_eq!(p.len(), 1);
            assert_eq!((notify::xmr(p[0].amount).as_str(), p[0].subaddress, &p[0].tx[..16]), (xmr, sub, tx));
        }
    }
}
