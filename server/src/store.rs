//! Everything MonGirl remembers, in one file encrypted with a key made from PASSWORD.
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce, aead::Aead};
use serde::{Deserialize, Serialize};
use std::{fs, io::Write, path::PathBuf};

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Resend { pub key: String, pub from: String, pub to: String }
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct AgentMail { pub key: String, pub inbox: String, pub to: String }
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Ntfy { pub url: String, pub token: String }

#[derive(Clone, Serialize, Deserialize)]
pub struct Settings {
    /// seconds between checks
    pub interval: u64,
    pub nodes: Vec<String>,
    /// put the amount and transaction ID in alerts
    pub details: bool,
    /// ignore payments below this many piconero
    #[serde(default)]
    pub minimum: u64,
    /// servers an API key chose, which may never be on a private network
    #[serde(default)]
    pub guarded: Vec<String>,
    pub resend: Option<Resend>,
    pub agentmail: Option<AgentMail>,
    pub ntfy: Option<Ntfy>,
}
impl Default for Settings {
    fn default() -> Self {
        let nodes = ["https://xmr-node.cakewallet.com:18081", "https://node.sethforprivacy.com", "https://node.monerodevs.org:18089"].map(String::from).into();
        Self { interval: 120, nodes, details: false, minimum: 0, guarded: vec![], resend: None, agentmail: None, ntfy: None }
    }
}
impl Settings {
    pub fn channels(&self) -> Vec<String> {
        [("resend", self.resend.is_some()), ("agentmail", self.agentmail.is_some()), ("ntfy", self.ntfy.is_some())]
            .into_iter().filter(|c| c.1).map(|c| c.0.into()).collect()
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Address {
    pub id: String,
    pub label: String,
    pub address: String,
    pub view_key: String,
    pub added: u64,
    /// first block that counts; unset until the first check
    pub since: Option<u64>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Payment {
    pub id: String,
    pub address_id: String,
    pub label: String,
    pub tx: String,
    /// piconero
    pub amount: u64,
    pub height: u64,
    pub time: u64,
    /// account and index, or none for the main address
    pub subaddress: Option<(u32, u32)>,
    pub warning: Option<String>,
    pub keys: Vec<String>,
    /// channels that still have to be told
    pub pending: Vec<String>,
    pub tries: u32,
    /// when it was last sent
    #[serde(default)]
    pub tried: u64,
    /// its block was replaced and it hasn't come back yet
    #[serde(default)]
    pub gone: bool,
    /// it was gone for long enough to say so
    #[serde(default)]
    pub cancelled: bool,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct ApiKey { pub id: String, pub name: String, pub hash: String, pub write: bool, pub created: u64, pub used: Option<u64> }

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct State {
    pub settings: Settings,
    pub addresses: Vec<Address>,
    pub payments: Vec<Payment>,
    pub keys: Vec<ApiKey>,
    /// recent (height, hash) pairs, newest last: where we are, and how we notice a reorg
    pub chain: Vec<(u64, String)>,
    /// time of the newest block we've read
    #[serde(default)]
    pub newest: u64,
}

pub struct Store { path: PathBuf, salt: [u8; 16], key: [u8; 32] }
const MAGIC: &[u8] = b"MONGIRL1";

fn derive(pass: &str, salt: &[u8]) -> [u8; 32] {
    let mut k = [0; 32];
    argon2::Argon2::default().hash_password_into(pass.as_bytes(), salt, &mut k).expect("argon2 parameters are valid");
    k
}
fn open(raw: &[u8], pass: &str) -> Option<([u8; 16], [u8; 32], State)> {
    let raw = raw.strip_prefix(MAGIC)?;
    let salt: [u8; 16] = raw.get(..16)?.try_into().ok()?;
    let nonce: [u8; 24] = raw.get(16..40)?.try_into().ok()?;
    let key = derive(pass, &salt);
    let text = XChaCha20Poly1305::new(&key.into()).decrypt(&XNonce::from(nonce), &raw[40..]).ok()?;
    Some((salt, key, serde_json::from_slice(&text).ok()?))
}

impl Store {
    /// OLD_PASSWORD lets a changed PASSWORD take over the existing file.
    pub fn load(path: PathBuf, pass: &str, old: Option<&str>) -> Result<(Self, State), String> {
        let fresh = |path| {
            let salt = crate::random();
            Self { path, salt, key: derive(pass, &salt) }
        };
        let raw = match fs::read(&path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((fresh(path), State::default())),
            Err(e) => return Err(format!("can't read {}: {e}", path.display())),
        };
        if let Some((salt, key, state)) = open(&raw, pass) { return Ok((Self { path, salt, key }, state)) }
        if let Some((_, _, state)) = old.and_then(|o| open(&raw, o)) { return Ok((fresh(path), state)) }
        Err(format!("{} was saved with a different PASSWORD. Put the old one back, set OLD_PASSWORD to it once, or delete the file to start over.", path.display()))
    }
    pub fn save(&self, state: &State) -> Result<(), String> {
        let nonce: [u8; 24] = crate::random();
        let text = serde_json::to_vec(state).map_err(|e| e.to_string())?;
        let sealed = XChaCha20Poly1305::new(&self.key.into()).encrypt(&XNonce::from(nonce), &text[..]).map_err(|e| e.to_string())?;
        let tmp = self.path.with_extension("tmp");
        let write = || -> std::io::Result<()> {
            let mut f = fs::File::create(&tmp)?;
            for part in [MAGIC, &self.salt, &nonce, &sealed] { f.write_all(part)? }
            f.sync_all()?;
            fs::rename(&tmp, &self.path)
        };
        write().map_err(|e| format!("can't save to {}: {e}", self.path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip_wrong_and_changed_password() {
        let path = std::env::temp_dir().join(format!("mongirl-{}", hex::encode(crate::random::<8>())));
        let (store, mut state) = Store::load(path.clone(), "first password", None).unwrap();
        state.settings.interval = 777;
        state.settings.ntfy = Some(Ntfy { url: "https://ntfy.example/secret-topic".into(), token: String::new() });
        store.save(&state).unwrap();
        let raw = fs::read(&path).unwrap();
        assert!(!raw.windows(12).any(|w| w == b"secret-topic"), "secrets are not in the file as text");
        assert_eq!(Store::load(path.clone(), "first password", None).unwrap().1.settings.interval, 777);
        assert!(Store::load(path.clone(), "second password", None).is_err());
        assert_eq!(fs::read(&path).unwrap(), raw, "a wrong password leaves the file alone");
        let (store, state) = Store::load(path.clone(), "second password", Some("first password")).unwrap();
        store.save(&state).unwrap();
        assert_eq!(Store::load(path.clone(), "second password", None).unwrap().1.settings.interval, 777);
        fs::remove_file(path).unwrap();
    }
    #[test]
    fn opens_files_from_older_versions() {
        let old = r#"{"settings":{"interval":300,"nodes":["https://a.example"],"details":true,"resend":null,"agentmail":null,"ntfy":null},"addresses":[],"payments":[{"id":"1","address_id":"a","label":"L","tx":"t","amount":5,"height":9,"time":1,"subaddress":[0,1],"warning":null,"keys":[],"pending":["ntfy"],"tries":2}],"keys":[],"chain":[[9,"ab"]]}"#;
        let s: State = serde_json::from_str(old).unwrap();
        assert_eq!((s.settings.interval, s.settings.minimum, s.payments[0].amount, s.payments[0].gone), (300, 0, 5, false));
    }
}
