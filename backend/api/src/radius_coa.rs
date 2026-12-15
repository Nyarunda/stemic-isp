//! Encoder for a RADIUS Disconnect-Request (RFC 5176), the message that tells a
//! router to end one session now instead of at the next hourly re-check.
//!
//! This builds and checks packets only. Nothing sends them: there is no socket,
//! no queue and no worker, and it has not met real hardware. The MD5 here is
//! the one the RADIUS protocol itself requires for its authenticator; it is not
//! used to protect anything else.

const DISCONNECT_REQUEST: u8 = 40;
const USER_NAME: u8 = 1;
const NAS_IDENTIFIER: u8 = 32;
const ACCT_SESSION_ID: u8 = 44;

/// MD5 (RFC 1321).
pub fn md5(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let k: Vec<u32> = (0..64)
        .map(|i| ((i as f64 + 1.0).sin().abs() * 4_294_967_296.0) as u32)
        .collect();
    let (mut a0, mut b0, mut c0, mut d0) = (
        0x6745_2301_u32,
        0xefcd_ab89_u32,
        0x98ba_dcfe_u32,
        0x1032_5476_u32,
    );
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&((data.len() as u64).wrapping_mul(8)).to_le_bytes());
    for chunk in msg.chunks(64) {
        let m: Vec<u32> = chunk
            .chunks(4)
            .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
            .collect();
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f2 = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f2.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0_u8; 16];
    for (i, v) in [a0, b0, c0, d0].iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    out
}

fn attribute(out: &mut Vec<u8>, kind: u8, value: &[u8]) -> Result<(), &'static str> {
    if value.is_empty() || value.len() > 253 {
        return Err("attribute length");
    }
    out.push(kind);
    out.push((value.len() + 2) as u8);
    out.extend_from_slice(value);
    Ok(())
}

/// A Disconnect-Request for one session. The secret must be the one shared with this router.
pub fn disconnect_request(
    identifier: u8,
    secret: &[u8],
    user_name: Option<&str>,
    session_id: &str,
    nas_identifier: &str,
) -> Result<Vec<u8>, &'static str> {
    if secret.len() < 16 {
        return Err("secret too short");
    }
    let mut attrs = Vec::new();
    if let Some(user_name) = user_name {
        attribute(&mut attrs, USER_NAME, user_name.as_bytes())?;
    }
    attribute(&mut attrs, ACCT_SESSION_ID, session_id.as_bytes())?;
    attribute(&mut attrs, NAS_IDENTIFIER, nas_identifier.as_bytes())?;
    let length = 20 + attrs.len();
    if length > 4096 {
        return Err("packet too long");
    }
    let mut packet = vec![DISCONNECT_REQUEST, identifier];
    packet.extend_from_slice(&(length as u16).to_be_bytes());
    packet.extend_from_slice(&[0_u8; 16]);
    packet.extend_from_slice(&attrs);
    // Request authenticator = MD5(Code+ID+Length+16 zero octets+Attributes+Secret).
    let mut signed = packet.clone();
    signed.extend_from_slice(secret);
    packet[4..20].copy_from_slice(&md5(&signed));
    Ok(packet)
}

/// Does `packet` carry a correct request authenticator for `secret`? Used to prove the encoder.
pub fn authentic(packet: &[u8], secret: &[u8]) -> bool {
    if packet.len() < 20 {
        return false;
    }
    let mut zeroed = packet.to_vec();
    zeroed[4..20].fill(0);
    zeroed.extend_from_slice(secret);
    md5(&zeroed)[..] == packet[4..20]
}

/// What the router answered.
#[derive(Debug, PartialEq, Eq)]
pub enum Reply {
    Ack,
    Nak,
}

/// Checks a reply to `request` (same identifier, correct response authenticator for `secret`).
/// Anything else, including a forged or damaged packet, is `None`.
pub fn read_reply(request: &[u8], reply: &[u8], secret: &[u8]) -> Option<Reply> {
    if request.len() < 20 || reply.len() < 20 || reply.len() > 4096 {
        return None;
    }
    if reply[1] != request[1] || u16::from_be_bytes([reply[2], reply[3]]) as usize != reply.len() {
        return None;
    }
    // Response authenticator = MD5(Code+ID+Length+Request Authenticator+Attributes+Secret).
    let mut signed = reply.to_vec();
    signed[4..20].copy_from_slice(&request[4..20]);
    signed.extend_from_slice(secret);
    if md5(&signed)[..] != reply[4..20] {
        return None;
    }
    match reply[0] {
        41 => Some(Reply::Ack),
        42 => Some(Reply::Nak),
        _ => None,
    }
}

/// Builds a reply the way a router would. Used by tests as a stand-in router.
pub fn make_reply(request: &[u8], code: u8, secret: &[u8]) -> Vec<u8> {
    let mut p = vec![code, request[1], 0, 20];
    p.extend_from_slice(&request[4..20]);
    let mut signed = p.clone();
    signed.extend_from_slice(secret);
    p[4..20].copy_from_slice(&md5(&signed));
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn md5_matches_the_rfc_1321_test_suite() {
        for (input, want) in [
            ("", "d41d8cd98f00b204e9800998ecf8427e"),
            ("a", "0cc175b9c0f1b6a831c399e269772661"),
            ("abc", "900150983cd24fb0d6963f7d28e17f72"),
            ("message digest", "f96b697d7cb7938d525a2f31aaf161d0"),
            (
                "abcdefghijklmnopqrstuvwxyz",
                "c3fcd3d76192e4007dfb496cca67e13b",
            ),
            (
                "12345678901234567890123456789012345678901234567890123456789012345678901234567890",
                "57edf4a22be3c955ac49da2e2107b67a",
            ),
        ] {
            assert_eq!(hex(&md5(input.as_bytes())), want, "{input}");
        }
    }

    #[test]
    fn builds_a_well_formed_signed_disconnect() {
        let secret = b"0123456789abcdef-secret";
        let p = disconnect_request(7, secret, Some("1234567"), "81a0b2", "stemic-t-r").unwrap();
        assert_eq!(p[0], 40);
        assert_eq!(p[1], 7);
        assert_eq!(u16::from_be_bytes([p[2], p[3]]) as usize, p.len());
        assert!(authentic(&p, secret));
        assert!(!authentic(&p, b"another-secret-entirely"));
        let mut tampered = p.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert!(!authentic(&tampered, secret));
    }

    #[test]
    fn only_a_correctly_signed_reply_to_this_request_counts() {
        let secret = b"0123456789abcdef-secret";
        let req = disconnect_request(9, secret, Some("1234567"), "s1", "n").unwrap();
        assert_eq!(
            read_reply(&req, &make_reply(&req, 41, secret), secret),
            Some(Reply::Ack)
        );
        assert_eq!(
            read_reply(&req, &make_reply(&req, 42, secret), secret),
            Some(Reply::Nak)
        );
        assert_eq!(
            read_reply(&req, &make_reply(&req, 41, b"wrong-secret-wrong"), secret),
            None
        );
        let other = disconnect_request(10, secret, Some("1234567"), "s1", "n").unwrap();
        assert_eq!(
            read_reply(&req, &make_reply(&other, 41, secret), secret),
            None
        );
    }

    #[test]
    fn refuses_weak_secrets_and_empty_or_oversized_values() {
        assert!(disconnect_request(1, b"short", Some("u"), "s", "n").is_err());
        let secret = b"0123456789abcdef";
        assert!(disconnect_request(1, secret, Some(""), "s", "n").is_err());
        assert!(disconnect_request(1, secret, Some(&"x".repeat(254)), "s", "n").is_err());
    }
}
