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
    let upper_hex = format!("sha256:{}", key_text[7..].to_ascii_uppercase());
    let upper = PublicKey::from_str(&upper_hex);
    assert_eq!(upper.ok(), Some(key));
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
    let bad_hi = format!("sha256:g{}", "0".repeat(63));
    assert!(matches!(
        PublicKey::from_str(&bad_hi),
        Err(IdentityError::InvalidPublicKey(_))
    ));
    let bad_lo = format!("sha256:{}g", "0".repeat(63));
    assert!(matches!(
        PublicKey::from_str(&bad_lo),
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
    assert!(format!("{id:?}").contains(&id.public_key().to_string()));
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

#[test]
fn identity_partial_files_fail_and_save_hardens_key_mode() {
    let Ok(id) = Identity::ephemeral() else {
        assert_eq!("ephemeral identity failed", "");
        return;
    };
    let scratch = ScratchDir::new("partial", &id);
    assert_eq!(id.save(scratch.path()).err().map(|e| e.to_string()), None);

    #[cfg(unix)]
    {
        assert_eq!(
            scratch
                .make_loose_private_key()
                .err()
                .map(|e| e.to_string()),
            None
        );
        assert_eq!(id.save(scratch.path()).err().map(|e| e.to_string()), None);
        assert_eq!(scratch.private_key_mode().ok(), Some(0o600));
    }

    assert_eq!(
        scratch.remove_private_key().err().map(|e| e.to_string()),
        None
    );
    assert!(matches!(
        Identity::load_or_create(scratch.path()),
        Err(IdentityError::Io(_))
    ));
    let Ok(id2) = Identity::ephemeral() else {
        assert_eq!("ephemeral identity failed", "");
        return;
    };
    let scratch2 = ScratchDir::new("partial-key-only", &id2);
    assert_eq!(id2.save(scratch2.path()).err().map(|e| e.to_string()), None);
    assert_eq!(scratch2.remove_cert().err().map(|e| e.to_string()), None);
    assert!(matches!(
        Identity::load_or_create(scratch2.path()),
        Err(IdentityError::Io(_))
    ));
}
