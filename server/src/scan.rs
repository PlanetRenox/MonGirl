//! Downloads new blocks once and tests them against every address.
use crate::{App, now, notify, store::{Address, Payment, State}};
use monero_simple_request_rpc::{SimpleRequestTransport, prelude::*};
use monero_wallet::{ScanError, Scanner, ViewPair, address::{AddressType, MoneroAddress, Network, SubaddressIndex}, ed25519::Scalar, interface::ScannableBlock, transaction::Timelock};
use serde::Serialize;
use std::{collections::BTreeMap, time::Duration};
use zeroize::Zeroizing;

const BATCH: u64 = 10;
/// blocks this deep are treated as settled when two nodes are compared
const DEEP: u64 = 3;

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
    for o in s.scan(block.clone())?.ignore_additional_timelock() {
        let tx = hex::encode(o.transaction());
        let p = txs.entry(o.transaction()).or_insert_with(|| Payment {
            id: format!("{}-{}", &tx[..16], a.id), address_id: a.id.clone(), label: a.label.clone(), tx, amount: 0, height, time,
            subaddress: o.subaddress().map(|s| (s.account(), s.address())), warning: None, keys: vec![], pending: vec![], tries: 0,
        });
        let key = hex::encode(o.key().compress().to_bytes());
        if p.keys.contains(&key) { p.warning = Some("Careful: part of this payment reuses a key and can't be spent.".into()); continue }
        if o.additional_timelock() != Timelock::None { p.warning = Some("Careful: the sender time-locked this payment, so it can't be spent yet.".into()) }
        p.amount = p.amount.saturating_add(o.commitment().amount);
        p.keys.push(key);
    }
    Ok(txs.into_values().collect())
}

type Daemon = monero_simple_request_rpc::prelude::MoneroDaemon<SimpleRequestTransport>;
async fn connect(url: String) -> Result<(Daemon, u64), String> {
    let go = async {
        let d = SimpleRequestTransport::with_custom_timeout(url, Duration::from_secs(60)).await.map_err(brief)?;
        let h = d.latest_block_number().await.map_err(brief)?;
        Ok((d, h as u64))
    };
    tokio::time::timeout(Duration::from_secs(20), go).await.unwrap_or(Err("timed out".into()))
}
fn brief(e: impl std::fmt::Debug) -> String { let s = format!("{e:?}"); if s.contains("ConnectionError") { "couldn't connect".into() } else { s.chars().take(160).collect() } }

/// Where to start: right here, or as far back as the wait since the first address was added.
fn begin(tip: u64, added: u64, now: u64) -> u64 { tip.saturating_sub(now.saturating_sub(added) / 120) }

fn record(st: &mut State, p: Payment, channels: &[String]) {
    if st.payments.iter().any(|x| x.id == p.id) { return }
    let mut p = p;
    if p.keys.iter().any(|k| st.payments.iter().any(|x| x.keys.contains(k))) { p.warning = Some("Careful: this payment reuses a key from an earlier one and can't be spent.".into()) }
    p.pending = channels.to_vec();
    st.payments.push(p);
    let extra = st.payments.len().saturating_sub(1000);
    st.payments.drain(..extra);
}

pub async fn check(app: &App) -> Result<(), String> {
    let (urls, mut watch) = { let st = app.state.lock().unwrap(); (st.settings.nodes.clone(), st.addresses.clone()) };
    if watch.is_empty() { *app.status.lock().unwrap() = Status::default(); return Ok(()) }
    let mut tasks = tokio::task::JoinSet::new();
    for (i, u) in urls.iter().cloned().enumerate() { tasks.spawn(async move { (i, connect(u).await) }); }
    let mut nodes: Vec<Node> = urls.iter().map(|u| Node { url: crate::api::mask(u), ..Default::default() }).collect();
    let mut up = vec![];
    while let Some(Ok((i, r))) = tasks.join_next().await {
        match r { Ok((d, h)) => { nodes[i].height = Some(h); up.push((i, d, h)) } Err(e) => nodes[i].error = Some(e) }
    }
    up.sort_by_key(|n| n.0);
    app.status.lock().unwrap().nodes = nodes;
    let best = up.iter().map(|n| n.2).max().ok_or("None of the nodes answered.")?;
    // the first node in your order that isn't lagging does the work
    let (_, node, tip) = up.iter().find(|n| n.2 + 2 >= best).expect("the best node qualifies");
    let deep = up.iter().map(|n| n.2).filter(|h| h + 2 >= best).min().unwrap_or(best).saturating_sub(DEEP);
    let truth = node.block_hash(deep as usize).await.map_err(brief)?;
    for (_, d, h) in &up { if *h >= deep && d.block_hash(deep as usize).await.is_ok_and(|x| x != truth) { return Err("The nodes disagree about the blockchain, so checking is paused.".into()) } }

    let mut next = {
        let mut st = app.state.lock().unwrap();
        let next = st.chain.last().map(|c| c.0 + 1).unwrap_or_else(|| begin(*tip, watch.iter().map(|a| a.added).min().unwrap_or(0), now()) + 1);
        for a in &mut st.addresses { a.since.get_or_insert(next); }
        for w in &mut watch { w.since.get_or_insert(next); }
        next
    };
    app.status.lock().unwrap().tip = Some(*tip);
    let mut scanners = vec![];
    for a in watch { let s = scanner(&a)?; scanners.push((a, s)); }

    while next <= *tip {
        let end = (next + BATCH - 1).min(*tip);
        let blocks: Vec<ScannableBlock> = node.contiguous_scannable_blocks(next as usize..=end as usize).await.map_err(brief)?;
        let known = app.state.lock().unwrap().chain.last().cloned();
        if let (Some((h, hash)), Some(b)) = (known, blocks.first()) {
            if h + 1 == next && hash != hex::encode(b.block.header.previous) {
                // a reorg replaced blocks we've read: step back and read the new ones
                let mut st = app.state.lock().unwrap();
                let keep = st.chain.len().saturating_sub(10);
                if keep == 0 { return Err("The blockchain changed further back than expected. Trying again.".into()) }
                st.chain.truncate(keep);
                next = st.chain.last().expect("kept at least one").0 + 1;
                continue;
            }
        }
        let mut found = vec![];
        let mut seen = vec![];
        for (height, block) in (next..).zip(&blocks) {
            for (a, s) in &mut scanners {
                if a.since.is_some_and(|x| height < x) { continue }
                found.extend(find(s, a, height, block).map_err(|e| match e {
                    ScanError::UnsupportedProtocol(_) => "Monero has upgraded. Update MonGirl to keep watching.".to_string(),
                    e => format!("{e:?}"),
                })?);
            }
            seen.push((height, hex::encode(block.block.hash())));
            tokio::task::yield_now().await;
        }
        let mut st = app.state.lock().unwrap();
        // an address or a channel may have changed while the blocks were loading
        let channels = st.settings.channels();
        for p in found { if st.addresses.iter().any(|a| a.id == p.address_id) { record(&mut st, p, &channels) } }
        if st.addresses.is_empty() { return Ok(()) }
        st.chain.extend(seen);
        let extra = st.chain.len().saturating_sub(40);
        st.chain.drain(..extra);
        app.store.save(&st)?;
        app.status.lock().unwrap().height = Some(end);
        next = end + 1;
    }
    app.status.lock().unwrap().height = Some(next - 1);
    Ok(())
}

/// Sends what's waiting; whatever fails stays queued for the next check.
pub async fn deliver(app: &App) {
    let (settings, queue) = { let st = app.state.lock().unwrap(); (st.settings.clone(), st.payments.iter().filter(|p| !p.pending.is_empty()).cloned().collect::<Vec<_>>()) };
    for p in queue {
        let mut left = vec![];
        for c in &p.pending {
            if !settings.channels().contains(c) { continue }
            if let Err(e) = notify::send(&settings, c, &format!("{}-{c}", p.id), "Payment received", &notify::describe(&p, settings.details)).await {
                eprintln!("{c}: {e}");
                left.push(c.clone());
            }
        }
        let mut st = app.state.lock().unwrap();
        if let Some(x) = st.payments.iter_mut().find(|x| x.id == p.id) { x.tries += 1; x.pending = if x.tries < 500 { left } else { vec![] } }
        if let Err(e) = app.store.save(&st) { eprintln!("{e}") }
    }
}

pub async fn run(app: &App) {
    let (mut down, mut told) = (None, false);
    loop {
        let r = tokio::time::timeout(Duration::from_secs(1800), check(app)).await.unwrap_or(Err("The check took too long.".into()));
        { let mut s = app.status.lock().unwrap(); s.checked = Some(now()); s.error = r.as_ref().err().cloned(); }
        deliver(app).await;
        let settings = app.state.lock().unwrap().settings.clone();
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
    #[test]
    fn a_payment_counts_once_and_reused_keys_warn() {
        let p = |id: &str, key: &str| Payment { id: id.into(), address_id: "a".into(), label: "L".into(), tx: "t".into(), amount: 1, height: 1, time: 1, subaddress: None, warning: None, keys: vec![key.into()], pending: vec![], tries: 0 };
        let mut st = State::default();
        for x in [p("1", "k"), p("1", "k"), p("2", "k"), p("3", "z")] { record(&mut st, x, &["ntfy".into()]) }
        assert_eq!(st.payments.len(), 3);
        assert!(st.payments[0].warning.is_none() && st.payments[1].warning.is_some() && st.payments[2].warning.is_none());
        assert_eq!(st.payments[0].pending, ["ntfy"]);
    }
    /// Real donations in real blocks: cargo test -- --ignored
    #[tokio::test]
    #[ignore = "uses the network"]
    async fn finds_real_donations() {
        // the address on getmonero.org is subaddress 0/70 of this wallet
        let public = "888tNkZrPN6JsEgekjMnABU4TBzc2Dt29EPAvkRxbANsAnjyPbb3iQ1YBRk1UXcdRsiKc9dhwMVgN5S9cQUiyoogDavup3H";
        assert_eq!(pair(FUND, VIEW).unwrap().subaddress(Network::Mainnet, SubaddressIndex::new(0, 70).unwrap()).to_string(), public);
        let (d, a) = (connect("https://xmr-node.cakewallet.com:18081".into()).await.unwrap().0, fund());
        let mut s = scanner(&a).unwrap();
        for (h, xmr, sub, tx) in [(3839807, "6", Some((0, 70)), "a7eddd79ec491c01"), (3839118, "0.047615321467", None, "b4a6a82087ee7977")] {
            let b = d.contiguous_scannable_blocks(h..=h).await.unwrap().remove(0);
            let p = find(&mut s, &a, h as u64, &b).unwrap();
            assert_eq!(p.len(), 1);
            assert_eq!((notify::xmr(p[0].amount).as_str(), p[0].subaddress, &p[0].tx[..16]), (xmr, sub, tx));
        }
    }
}
