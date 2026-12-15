# Capability: `relay-storage/1`

**Status:** Locked (Phase 2, 2026-12-15)  
**Purpose:** Asynchronous encrypted journal relay over shared NAS storage (`LocalMount`, `WebDav`, or `tachimana-server`) so linked peers converge on `changes/1` state even when never online on the same network at the same time.

---

## 1. Storage Layout

All relay segments live under the hidden `.tachimana/sync/` directory at the root of the configured remote storage collection:

```
.tachimana/sync/<profileId>/<deviceId>/seg-<fromSeq>-<toSeq>.enc
```

- `<profileId>` and `<deviceId>` are the same identifiers advertised in `hello/1`.
- `<fromSeq>` and `<toSeq>` are 12-digit zero-padded base-10 integers (`000000000001`), representing the inclusive `seq` range of `changes/1` entries in that segment. Lexicographical sorting equals chronological order.
- A device only writes into its own `<deviceId>/` directory and only reads from linked peers' `<peerDeviceId>/` directories.

## 2. Key Derivation & Encryption (`TMS1`)

No extra passphrase is required. Both peers derive a 256-bit AES-GCM key deterministically from their shared `X-Link-Key` (exchanged during `link/2`):

```
relay_key = SHA-256(UTF8("tachimana-relay-storage-v1:" + link_key))
```

Each `.enc` file has the binary envelope `TMS1`:

| Offset | Length | Field |
| --- | --- | --- |
| `0` | `4` | ASCII magic `TMS1` (`0x54 0x4D 0x53 0x31`) |
| `4` | `12` | Random 96-bit AES-GCM nonce (IV) |
| `16` | `N + 16` | AES-256-GCM ciphertext + 16-byte authentication tag |

- **Additional Authenticated Data (AAD):** `UTF8("<profileId>/<deviceId>")`. This binds every segment to its profile and author directory so a segment cannot be replayed across profiles or spoofed as another device.
- **Plaintext:** UTF-8 JSON object:

```json
{
  "version": 1,
  "profileId": "prof-1",
  "deviceId": "dev-a",
  "fromSeq": 1,
  "toSeq": 2,
  "writtenAt": 1700000000000,
  "entries": [ ... changes/1 Entry objects ... ]
}
```

## 3. Push & Pull Semantics

- **Push:** When a device has local journal entries with `seq > last_pushed_seq` (respecting `roles/1`: a `TheyLead` follower does not push), it packs up to `2000` entries into a `RelaySegment`, seals it with `TMS1`, and writes `seg-<from>-<to>.enc` atomically to `.tachimana/sync/<profileId>/<myDeviceId>/`.
- **Pull:** A device lists `.tachimana/sync/<profileId>/<peerDeviceId>/`, filters segments with `toSeq > peer_relay_cursor`, sorts by `fromSeq`, downloads and unseals each segment with that peer's `X-Link-Key` and AAD `"<profileId>/<peerDeviceId>"`, feeds the entries into the exact same `changes/1` `decide()` merge engine (ignoring entries if `roles/1` is `ILead`), and advances `peer_relay_cursor = toSeq`.
- **Golden Vectors:** `docs/protocol/vectors/relay-storage-1/` verifies byte-for-byte identical key derivation, AAD binding, AES-256-GCM sealing/unsealing, and tamper rejection across Rust and Kotlin.
