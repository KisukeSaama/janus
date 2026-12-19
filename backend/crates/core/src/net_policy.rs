//! Which addresses an outbound client may connect to. Shared by registration-time validation
//! (providers) and connect-time checks (gateway, ping).

use std::net::{IpAddr, Ipv6Addr};

/// Whether `address` may not be connected to: loopback, unspecified, link-local, multicast,
/// reserved, benchmarking, IETF protocol assignments and the IPv6 forms embedding such an IPv4
/// address are always refused; the private (RFC 1918), carrier-grade NAT and unique-local ranges
/// only unless the destination was registered as being on a local network.
///
/// The connect-time rule shared by every outbound client. `JANUS_ALLOW_PRIVATE_DESTINATIONS` is not
/// applied here; see [`DestinationValidator::is_disallowed`].
pub fn is_disallowed_address(address: IpAddr, private_destination: bool) -> bool {
    match address {
        IpAddr::V4(v4) => is_disallowed_ipv4(v4.octets(), private_destination),
        IpAddr::V6(v6) => is_disallowed_ipv6(v6, private_destination),
    }
}

fn is_disallowed_ipv6(address: Ipv6Addr, private_destination: bool) -> bool {
    let b = address.octets();
    // ::ffff:a.b.c.d is an IPv4 address (Java turns it into an Inet4Address).
    if b[..10].iter().all(|x| *x == 0) && b[10] == 0xff && b[11] == 0xff {
        return is_disallowed_ipv4([b[12], b[13], b[14], b[15]], private_destination);
    }
    if address.is_unspecified() || address.is_loopback() {
        return true;
    }
    if b[0] == 0xfe && (b[1] & 0xc0) == 0x80 {
        return true; // fe80::/10 link-local
    }
    if b[0] == 0xff {
        return true; // multicast
    }
    if b[0] == 0xfe && (b[1] & 0xc0) == 0xc0 {
        return true; // fec0::/10 site-local, deprecated by RFC 3879
    }
    if b[0] == 0xfc || b[0] == 0xfd {
        return !private_destination; // fc00::/7 unique local
    }
    if b[0] == 0x00 && b[1] == 0x64 && b[2] == 0xff && b[3] == 0x9b {
        // 64:ff9b::/96 and 64:ff9b:1::/48 embed an IPv4 destination for NAT64.
        return is_disallowed_ipv4([b[12], b[13], b[14], b[15]], private_destination);
    }
    if b[0] == 0x20 && b[1] == 0x02 {
        return is_disallowed_ipv4([b[2], b[3], b[4], b[5]], private_destination); // 2002::/16 6to4
    }
    false
}

fn is_disallowed_ipv4(b: [u8; 4], private_destination: bool) -> bool {
    let (first, second) = (b[0], b[1]);
    if first == 0 || first == 127 {
        return true; // this network, loopback
    }
    if first == 169 && second == 254 {
        return true; // link-local, and cloud instance metadata
    }
    if first == 192 && second == 0 && b[2] == 0 {
        return true; // IETF protocol assignments
    }
    if first == 198 && (second == 18 || second == 19) {
        return true; // benchmarking
    }
    if first >= 224 {
        return true; // multicast, reserved, broadcast
    }
    // What a destination on a local network may resolve to, once it says that is what it is.
    if first == 10
        || (first == 172 && (16..=31).contains(&second))
        || (first == 192 && second == 168)
        || (first == 100 && (64..=127).contains(&second))
    {
        return !private_destination;
    }
    false
}
