//! Wake-on-LAN (WoL) magic packet builder and UDP broadcast sender (blueprint §5.2).

use tokio::net::UdpSocket;

use crate::{Result, RouterError};

/// Parses a MAC address (`AA:BB:CC:DD:EE:FF` or `AA-BB-CC-DD-EE-FF`) into 6 bytes.
pub fn parse_mac(mac: &str) -> Result<[u8; 6]> {
    let parts: Vec<&str> = mac.trim().split([':', '-']).collect();
    if parts.len() != 6 {
        return Err(RouterError::Invalid(format!("Invalid MAC address: {mac}")));
    }
    let mut out = [0u8; 6];
    for (dst, part) in out.iter_mut().zip(parts.iter()) {
        *dst = u8::from_str_radix(part, 16)
            .map_err(|_| RouterError::Invalid(format!("Invalid MAC octet {part:?} in {mac}")))?;
    }
    Ok(out)
}

/// Builds a standard 102-byte Wake-on-LAN magic packet (`6 × 0xFF` followed by `16 × MAC`).
pub fn build_magic_packet(mac: [u8; 6]) -> [u8; 102] {
    let mut pkt = [0u8; 102];
    for b in pkt.iter_mut().take(6) {
        *b = 0xFF;
    }
    for i in 0..16 {
        let offset = 6 + i * 6;
        if let Some(slice) = pkt.get_mut(offset..offset + 6) {
            slice.copy_from_slice(&mac);
        }
    }
    pkt
}

/// Broadcasts a Wake-on-LAN magic packet to `255.255.255.255:9`.
pub async fn send_wol(mac_str: &str) -> Result<()> {
    let mac = parse_mac(mac_str)?;
    let pkt = build_magic_packet(mac);
    let sock = UdpSocket::bind("0.0.0.0:0").await?;
    sock.set_broadcast(true)?;
    sock.send_to(&pkt, "255.255.255.255:9").await?;
    Ok(())
}
