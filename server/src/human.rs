//! ALTCHA: whoever logs in first spends a second or so of computing, so guessing passwords gets
//! expensive, and nobody has to be locked out for someone else's guesses.
use crate::{lock, now};
use altcha::{Challenge, CreateChallengeOptions, Payload, VerifySolutionOptions, create_challenge, verify_solution};
use base64::{Engine, prelude::BASE64_STANDARD};
use std::{collections::{HashMap, VecDeque}, sync::Mutex};

const MINUTES: u64 = 5;
pub struct Human { secret: String, key: String, used: Mutex<HashMap<String, u64>>, fails: Mutex<VecDeque<u64>> }
impl Default for Human { fn default() -> Self { Self { secret: hex::encode(crate::random::<32>()), key: hex::encode(crate::random::<32>()), used: Default::default(), fails: Default::default() } } }

impl Human {
    /// Wrong passwords make the next challenges harder for ten minutes, up to eight times.
    pub fn failed(&self) {
        let mut f = lock(&self.fails);
        f.push_back(now());
        if f.len() > 200 { f.pop_front(); }
    }
    fn harder(&self) -> u32 {
        let mut f = lock(&self.fails);
        while f.front().is_some_and(|t| t + 600 < now()) { f.pop_front(); }
        (1 + f.len() as u32 / 10).min(8)
    }
    /// Spread over the whole range: a multiple of something could be solved by skipping ahead.
    fn tries(h: u32) -> u32 { 2000 * h + u32::from_le_bytes(crate::random()) % (2001 * h) }
    /// 2000 to 4000 tries to solve, one to make, and just a signature to check.
    pub fn challenge(&self) -> Option<Challenge> {
        let h = self.harder();
        create_challenge(CreateChallengeOptions {
            algorithm: "PBKDF2/SHA-256".into(), cost: 1000, counter: Some(Self::tries(h)), data: Some([("h".to_string(), h.into())].into()),
            expires_at: Some((now() + MINUTES * 60) as i64), hmac_signature_secret: Some(self.secret.clone()), hmac_key_signature_secret: Some(self.key.clone()), ..Default::default()
        }).ok()
    }
    /// True once per solved challenge.
    pub fn check(&self, proof: &str) -> bool {
        let Some(p) = BASE64_STANDARD.decode(proof).ok().and_then(|b| serde_json::from_slice::<Payload>(&b).ok()) else { return false };
        let Some(id) = p.challenge.signature.clone() else { return false };
        let options = VerifySolutionOptions { hmac_key_signature_secret: Some(self.key.clone()), ..VerifySolutionOptions::new(&p.challenge, &p.solution, &self.secret) };
        if !verify_solution(options).is_ok_and(|r| r.verified) { return false }
        // easy ones can't be collected before an attack and used during it
        if p.challenge.parameters.data.as_ref().and_then(|d| d.get("h")?.as_u64()).unwrap_or(0) < self.harder() as u64 { return false }
        let mut used = lock(&self.used);
        used.retain(|_, end| *end > now());
        // each entry cost its sender the work, so this only fills up under a very determined attack
        used.len() < 100_000 && used.insert(id.to_lowercase(), now() + MINUTES * 60 + 60).is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use altcha::{SolveChallengeOptions, solve_challenge};
    #[test]
    fn guessing_gets_harder_but_never_impossible() {
        let h = Human::default();
        for _ in 0..9 { h.failed() }
        assert_eq!(h.harder(), 1, "a few typos cost nothing");
        for _ in 0..500 { h.failed() }
        assert_eq!(h.harder(), 8);
        let t: Vec<u32> = (0..500).map(|_| Human::tries(h.harder())).collect();
        assert!(t.iter().all(|n| (16_000..32_008).contains(n)));
        for step in 2..=8 { assert!(t.iter().any(|n| n % step != t[0] % step), "no skipping ahead by {step}") }
        lock(&h.fails).iter_mut().for_each(|t| *t -= 601);
        assert_eq!(h.harder(), 1, "and it passes");
    }
    #[test]
    fn a_solved_challenge_works_once() {
        let (h, other) = (Human::default(), Human::default());
        let pack = |c: &Challenge, s| BASE64_STANDARD.encode(serde_json::to_vec(&Payload { challenge: c.clone(), solution: s }).unwrap());
        let c = h.challenge().unwrap();
        let s = solve_challenge(SolveChallengeOptions::new(&c)).unwrap().unwrap();
        let proof = pack(&c, s.clone());
        assert!(!other.check(&proof), "signed by someone else");
        let mut wrong = s.clone();
        wrong.derived_key = c.parameters.key_prefix.clone() + &"0".repeat(32);
        assert!(!h.check(&pack(&c, wrong)));
        let mut easier = c.clone();
        easier.parameters.key_prefix = "0".into();
        easier.parameters.key_signature = None;
        assert!(!h.check(&pack(&easier, s.clone())), "changing the challenge breaks its signature");
        let easy = h.challenge().unwrap();
        let saved = pack(&easy, solve_challenge(SolveChallengeOptions::new(&easy)).unwrap().unwrap());
        for _ in 0..10 { h.failed() }
        assert!(!h.check(&saved), "collected before the attack");
        lock(&h.fails).clear();
        assert!(h.check(&saved));
        let mut upper = c.clone();
        upper.signature = c.signature.as_ref().map(|x| x.to_uppercase());
        assert!(h.check(&proof));
        assert!(!h.check(&proof) && !h.check(&pack(&upper, s)), "no second use");
        for junk in ["", "x", "e30=", "bnVsbA=="] { assert!(!h.check(junk)) }
    }
}
