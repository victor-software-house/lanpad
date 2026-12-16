use std::str::FromStr as _;

use lanpad_session::{Identity, IdentityError, PublicKey};

use crate::common::ScratchDir;

#[test]
fn public_key_parse_display_and_digest_match() {
    let key_text = "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let parsed = PublicKey::from_str(key_text);
    assert_eq!(parsed.as_ref().err().map(ToString::to_string), None);
    let Ok(key) = parsed else {
        return;
    };
    assert_eq!(key.to_string(), key_text);
    assert_eq!(format!("{key:?}"), format!("PublicKey({key_text})"));
    assert_eq!(key.as_bytes()[0], 0xba);
    assert_eq!(key.as_bytes()[31], 0xad);
}

#[test]
fn public_key_rejects_malformed_inputs() {
    assert!(matches!(
        PublicKey::from_str("md5:0000"),
        Err(IdentityError::InvalidPublicKey(_))
    ));
    assert!(matches!(
        PublicKey::from_str("sha256:abcd"),
        Err(IdentityError::InvalidPublicKey(_))
    ));
    let bad_hex = format!("sha256:{}g", "0".repeat(63));
    assert!(matches!(
        PublicKey::from_str(&bad_hex),
        Err(IdentityError::InvalidPublicKey(_))
    ));
}

#[test]
fn identity_save_and_load_preserves_public_key() {
    let generated = Identity::ephemeral();
    assert_eq!(generated.as_ref().err().map(ToString::to_string), None);
    let Ok(id) = generated else {
        return;
    };
    let scratch = ScratchDir::new("id", &id);
    assert_eq!(id.save(scratch.path()).err().map(|e| e.to_string()), None);

    let loaded = Identity::load(scratch.path());
    assert_eq!(loaded.as_ref().err().map(ToString::to_string), None);
    if let Ok(other) = loaded {
        assert_eq!(other.public_key(), id.public_key());
    }

    let existing = Identity::load_or_create(scratch.path());
    assert_eq!(existing.as_ref().err().map(ToString::to_string), None);
    if let Ok(other) = existing {
        assert_eq!(other.public_key(), id.public_key());
    }

    let fresh_scratch = ScratchDir::new("fresh", &id);
    let created = Identity::load_or_create(fresh_scratch.path());
    assert_eq!(created.as_ref().err().map(ToString::to_string), None);
}
