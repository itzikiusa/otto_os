//! Child unit tests of remote_otto. Only serialized, synthetic inputs and
//! layout names survive a simulated restart. No WebKit data store is opened.
use super::{pairing, profile_id};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Serialize, Deserialize)]
struct Pairing {
    origin: String,
    fingerprint: String,
    profile: Option<String>,
}

impl Pairing {
    // Resolve from wire values on every open and forget, as the window and
    // pane commands do. Never carry parsed pins or native IDs between opens.
    fn key(&self) -> Result<Option<String>, String> {
        let (url, pin) = pairing(&self.origin, &self.fingerprint)?;
        Ok(profile_id(&url, Some(&pin), self.profile.as_deref())?
            .map(|id| uuid::Uuid::from_bytes(id).to_string()))
    }
}

#[derive(Default, Serialize, Deserialize)]
struct FakeStores(BTreeMap<String, String>);

impl FakeStores {
    fn remember(&mut self, pair: &Pairing, layout: &str) {
        let key = pair.key().unwrap().unwrap();
        assert_eq!(self.0.insert(key, layout.into()), None, "{layout} collided");
    }

    fn open(&self, pair: &Pairing) -> Option<&str> {
        let key = pair.key().unwrap()?;
        self.0.get(&key).map(String::as_str)
    }

    fn forget(&mut self, pair: &Pairing) -> Option<String> {
        let key = pair.key().unwrap()?;
        self.0.remove(&key)
    }
}

fn restart(stores: FakeStores, pairs: [Pairing; 6]) -> (FakeStores, [Pairing; 6]) {
    let saved = serde_json::to_vec(&(stores, pairs)).unwrap();
    serde_json::from_slice(&saved).unwrap()
}

#[test]
fn forgetting_an_old_pair_after_restart_preserves_the_replacement_and_other_account() {
    // Native commands receive the per-account pairing UUID, never an account
    // name. The extra inputs isolate each dimension of a changed pairing.
    let original = Pairing {
        origin: "https://studio.example:7701".into(),
        fingerprint: "ab".repeat(32),
        profile: Some("00000000-0000-4000-8000-000000000001".into()),
    };
    if !objc2::available!(macos = 14.0) {
        assert!(original.key().is_err());
        return;
    }
    let other_account = Pairing {
        profile: Some("00000000-0000-4000-8000-000000000002".into()),
        ..original.clone()
    };
    let replacement = Pairing {
        profile: Some("00000000-0000-4000-8000-000000000003".into()),
        ..original.clone()
    };
    let moved = Pairing {
        origin: "https://lab.example:7701".into(),
        ..original.clone()
    };
    let rotated = Pairing {
        fingerprint: "ac".repeat(32),
        ..original.clone()
    };
    let private = Pairing {
        profile: None,
        ..original.clone()
    };

    let mut stores = FakeStores::default();
    stores.remember(&original, "old");
    stores.remember(&other_account, "other");
    let (mut stores, pairs) = restart(
        stores,
        [
            original,
            other_account,
            replacement,
            moved,
            rotated,
            private,
        ],
    );
    let [old, other, new, moved, rotated, private] = &pairs;
    assert_eq!(stores.open(other), Some("other"));
    assert_eq!(stores.open(old), Some("old"));
    assert_eq!(private.key().unwrap(), None);
    for changed in [new, moved, rotated, private] {
        assert_eq!(stores.open(changed), None);
    }
    stores.remember(new, "replacement");
    stores.remember(moved, "moved");
    stores.remember(rotated, "rotated");

    // A stale request names only the old tuple, even after the replacement
    // has its own marker. Hex case must not change the resolved pin.
    let (mut stores, pairs) = restart(stores, pairs);
    let mut stale = pairs[0].clone();
    stale.fingerprint.make_ascii_uppercase();
    assert_eq!(stores.forget(&stale).as_deref(), Some("old"));
    assert_eq!(stores.forget(&stale), None);

    let (stores, pairs) = restart(stores, pairs);
    assert_eq!(
        pairs.each_ref().map(|p| stores.open(p)),
        [
            None,
            Some("other"),
            Some("replacement"),
            Some("moved"),
            Some("rotated"),
            None,
        ]
    );
    assert_eq!(stores.0.len(), 4);
}
