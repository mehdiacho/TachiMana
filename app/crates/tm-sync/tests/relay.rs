//! Layer 1 (Golden Vectors) & Layer 2 (Async NAS-Relay Contract Tests) for `relay-storage/1`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use base64::Engine;
use serde_json::{json, Value};
use tm_remote::{Backend, LocalMount, WebDav, WebDavConfig};
use tm_sync::journal::{Journal, CHAPTER_READ, MANGA_LIBRARY, MANGA_VIEWER};
use tm_sync::relay::{
    derive_key, parse_segment_filename, pull_from_peer, push_pending, seal_bytes_with_nonce,
    segment_filename, unseal_bytes, RelayPeer, NONCE_LEN,
};
use tm_sync::roles::Mode;

fn vector_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../docs/protocol/vectors/relay-storage-1")
        .join(name)
}

#[test]
fn golden_vector_01_seal_and_unseal() {
    let raw = std::fs::read_to_string(vector_path("01-seal-and-unseal.json")).unwrap();
    let v: Value = serde_json::from_str(&raw).unwrap();

    let link_key = v["linkKey"].as_str().unwrap();
    let profile_id = v["profileId"].as_str().unwrap();
    let device_id = v["deviceId"].as_str().unwrap();
    let nonce_vec = hex::decode(v["nonceHex"].as_str().unwrap()).unwrap();
    let nonce: [u8; NONCE_LEN] = nonce_vec.try_into().unwrap();
    let plaintext = v["plaintext"].as_str().unwrap().as_bytes();
    let from_seq = v["fromSeq"].as_i64().unwrap();
    let to_seq = v["toSeq"].as_i64().unwrap();

    assert_eq!(
        segment_filename(from_seq, to_seq),
        v["expectedFilename"].as_str().unwrap()
    );
    assert_eq!(
        parse_segment_filename(v["expectedFilename"].as_str().unwrap()),
        Some((from_seq, to_seq))
    );

    let key = derive_key(link_key);
    assert_eq!(hex::encode(key), v["expectedKeyHex"].as_str().unwrap());

    let sealed = seal_bytes_with_nonce(link_key, profile_id, device_id, &nonce, plaintext).unwrap();
    let b64 = base64::engine::general_purpose::STANDARD.encode(&sealed);
    assert_eq!(b64, v["expectedEnvelopeB64"].as_str().unwrap());

    let unsealed = unseal_bytes(link_key, profile_id, device_id, &sealed).unwrap();
    assert_eq!(unsealed, plaintext);
}

#[test]
fn golden_vector_02_wrong_key_or_aad_rejected() {
    let raw = std::fs::read_to_string(vector_path("02-wrong-key-or-aad-rejected.json")).unwrap();
    let v: Value = serde_json::from_str(&raw).unwrap();

    let valid_key = v["validLinkKey"].as_str().unwrap();
    let wrong_key = v["wrongLinkKey"].as_str().unwrap();
    let profile_id = v["profileId"].as_str().unwrap();
    let wrong_profile = v["wrongProfileId"].as_str().unwrap();
    let device_id = v["deviceId"].as_str().unwrap();
    let wrong_device = v["wrongDeviceId"].as_str().unwrap();
    let env = base64::engine::general_purpose::STANDARD
        .decode(v["envelopeB64"].as_str().unwrap())
        .unwrap();

    assert!(unseal_bytes(wrong_key, profile_id, device_id, &env).is_err());
    assert!(unseal_bytes(valid_key, wrong_profile, device_id, &env).is_err());
    assert!(unseal_bytes(valid_key, profile_id, wrong_device, &env).is_err());

    // Tamper one ciphertext byte -> must fail authentication.
    let mut tampered = env.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 0x01;
    assert!(unseal_bytes(valid_key, profile_id, device_id, &tampered).is_err());
}

#[tokio::test]
async fn offline_peers_sync_asynchronously_via_nas_relay_and_respect_roles() {
    let srv = tm_remote::fake::start().await;
    let dav = WebDav::new(&WebDavConfig {
        url: srv.base.clone(),
        username: String::new(),
        password: String::new(),
    })
    .unwrap();
    let backend = Backend::WebDav(dav);

    let link_key = "shared-link-key-secret-42";
    let profile_id = "profile-main";

    // Peer A (Phone) records changes while Peer B (PC) is completely offline.
    let phone_journal = Journal::open_in_memory("phone-1").unwrap();
    phone_journal
        .record(
            MANGA_LIBRARY,
            json!({"sourceId": 100, "mangaUrl": "/m/1"}),
            json!({"inLibrary": true, "dateAdded": 1700000001000i64}),
        )
        .unwrap();
    phone_journal
        .record(
            CHAPTER_READ,
            json!({"sourceId": 100, "mangaUrl": "/m/1", "chapterUrl": "/c/1"}),
            json!({"read": true, "lastPageRead": 18}),
        )
        .unwrap();
    phone_journal
        .record(
            MANGA_VIEWER,
            json!({"sourceId": 100, "mangaUrl": "/m/1"}),
            json!({"viewer": 5}),
        )
        .unwrap();

    let phone_peer = RelayPeer {
        profile_id,
        device_id: "phone-1",
        link_key,
        role: Mode::Both,
    };

    let pushed_seq = push_pending(&backend, &phone_journal, phone_peer, 0, 1_700_000_005_000)
        .await
        .unwrap();
    assert_eq!(pushed_seq, 3);

    // Peer A goes offline. Peer B (PC) comes online and pulls from NAS relay.
    let pc_journal = Journal::open_in_memory("pc-1").unwrap();
    let report = pull_from_peer(&backend, &pc_journal, phone_peer, 0)
        .await
        .unwrap();
    assert_eq!(report.segments_read, 1);
    assert_eq!(report.entries_received, 3);
    assert_eq!(report.applied, 3);
    assert_eq!(report.new_cursor, 3);

    // Second pull at cursor=3 is a no-op.
    let second = pull_from_peer(&backend, &pc_journal, phone_peer, report.new_cursor)
        .await
        .unwrap();
    assert_eq!(second.segments_read, 0);
    assert_eq!(second.entries_received, 0);

    // Role check: a TheyLead follower journals locally but never pushes to relay.
    let follower_journal = Journal::open_in_memory("tablet-follower").unwrap();
    follower_journal
        .record(
            CHAPTER_READ,
            json!({"sourceId": 100, "mangaUrl": "/m/1", "chapterUrl": "/c/2"}),
            json!({"read": true, "lastPageRead": 10}),
        )
        .unwrap();
    let follower_peer = RelayPeer {
        profile_id,
        device_id: "tablet-follower",
        link_key,
        role: Mode::TheyLead,
    };
    let follower_pushed = push_pending(
        &backend,
        &follower_journal,
        follower_peer,
        0,
        1_700_000_010_000,
    )
    .await
    .unwrap();
    assert_eq!(follower_pushed, 0);

    // Role check: an ILead leader ignores peer segments.
    let leader_journal = Journal::open_in_memory("pc-leader").unwrap();
    let ignored = pull_from_peer(
        &backend,
        &leader_journal,
        RelayPeer {
            role: Mode::ILead,
            ..phone_peer
        },
        0,
    )
    .await
    .unwrap();
    assert_eq!(ignored.segments_read, 0);
    assert_eq!(ignored.applied, 0);
}

#[tokio::test]
async fn relay_works_identically_over_local_mount_smb() {
    let dir = tempfile::tempdir().unwrap();
    let backend = Backend::LocalMount(LocalMount::new(dir.path()).unwrap());

    let j_a = Journal::open_in_memory("pc-a").unwrap();
    j_a.record(
        CHAPTER_READ,
        json!({"sourceId": 5, "mangaUrl": "/m/9", "chapterUrl": "/c/9"}),
        json!({"read": true, "lastPageRead": 42}),
    )
    .unwrap();

    let peer = RelayPeer {
        profile_id: "prof-smb",
        device_id: "pc-a",
        link_key: "smb-link-key",
        role: Mode::Both,
    };
    let seq = push_pending(&backend, &j_a, peer, 0, 1_700_000_000_000)
        .await
        .unwrap();
    assert_eq!(seq, 1);

    let j_b = Journal::open_in_memory("phone-b").unwrap();
    let rep = pull_from_peer(&backend, &j_b, peer, 0).await.unwrap();
    assert_eq!(rep.applied, 1);
    assert_eq!(rep.new_cursor, 1);
}

#[tokio::test]
async fn relay_rejects_renamed_segment_cursor_poisoning_and_empty_key() {
    let dir = tempfile::tempdir().unwrap();
    let backend = Backend::LocalMount(LocalMount::new(dir.path()).unwrap());

    let j_a = Journal::open_in_memory("pc-a").unwrap();
    j_a.record(
        CHAPTER_READ,
        json!({"sourceId": 5, "mangaUrl": "/m/9", "chapterUrl": "/c/9"}),
        json!({"read": true, "lastPageRead": 1}),
    )
    .unwrap();

    // Empty link_key must be rejected
    let empty_peer = RelayPeer {
        profile_id: "prof-sec",
        device_id: "pc-a",
        link_key: "",
        role: Mode::Both,
    };
    assert!(
        push_pending(&backend, &j_a, empty_peer, 0, 1_700_000_000_000)
            .await
            .is_err()
    );

    // Push authentic segment seg-000000000001-000000000001.enc
    let peer = RelayPeer {
        profile_id: "prof-sec",
        device_id: "pc-a",
        link_key: "strong-link-key",
        role: Mode::Both,
    };
    push_pending(&backend, &j_a, peer, 0, 1_700_000_000_000)
        .await
        .unwrap();

    // Attacker renames it to seg-000000000001-099999999999.enc to poison cursor
    let peer_dir = dir
        .path()
        .join(".tachimana")
        .join("sync")
        .join("prof-sec")
        .join("pc-a");
    std::fs::rename(
        peer_dir.join("seg-000000000001-000000000001.enc"),
        peer_dir.join("seg-000000000001-099999999999.enc"),
    )
    .unwrap();

    let j_b = Journal::open_in_memory("phone-b").unwrap();
    let err = pull_from_peer(&backend, &j_b, peer, 0).await;
    assert!(
        err.is_err(),
        "tampered filename sequence range must be rejected"
    );
}
