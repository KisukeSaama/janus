//! Small readers shared by several parts of the gateway.

use serde_json::Value;

/// Reads the first JSON value of `bytes`, ignoring whatever follows it, as Jackson's `readTree`
/// does by default. `None` when there is no value or it does not parse.
pub fn read_json(bytes: &[u8]) -> Option<Value> {
    let mut values = serde_json::Deserializer::from_slice(bytes).into_iter::<Value>();
    match values.next() {
        Some(Ok(value)) => Some(value),
        _ => None,
    }
}

/// `URLDecoder.decode(value, UTF_8)`: `+` is a space, `%XX` an octet; a malformed escape fails and
/// malformed UTF-8 is replaced.
#[allow(clippy::result_unit_err)]
pub fn form_decode(value: &str) -> Result<String, ()> {
    if !value.contains(['%', '+']) {
        return Ok(value.to_string());
    }
    Ok(String::from_utf8_lossy(&form_decode_bytes(value)?).into_owned())
}

/// The octets a form-encoded value stands for, for a caller decoding them in another charset.
#[allow(clippy::result_unit_err)]
pub fn form_decode_bytes(value: &str) -> Result<Vec<u8>, ()> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' => {
                let hex = |b: u8| (b as char).to_digit(16);
                match (bytes.get(i + 1).and_then(|b| hex(*b)), bytes.get(i + 2).and_then(|b| hex(*b))) {
                    (Some(h), Some(l)) => out.push((h * 16 + l) as u8),
                    _ => return Err(()),
                }
                i += 3;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    Ok(out)
}

/// The query string as `(name, value)` pairs, form-decoded, in order.
#[allow(clippy::result_unit_err)]
pub fn query_pairs(raw_query: Option<&str>) -> Result<Vec<(String, String)>, ()> {
    let mut pairs = Vec::new();
    let Some(raw) = raw_query.filter(|q| !q.is_empty()) else { return Ok(pairs) };
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (name, value) = match pair.split_once('=') {
            Some((n, v)) => (form_decode(n)?, form_decode(v)?),
            None => (form_decode(pair)?, String::new()),
        };
        pairs.push((name, value));
    }
    Ok(pairs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_like_url_decoder() {
        assert_eq!(form_decode("a+b%20c").unwrap(), "a b c");
        assert!(form_decode("%zz").is_err());
        assert!(form_decode("%4").is_err());
        assert!(form_decode("%").is_err());
        assert_eq!(form_decode("caf%C3%A9").unwrap(), "café");
    }

    #[test]
    fn reads_the_first_json_value() {
        assert_eq!(read_json(b"{\"a\":1} trailing"), Some(serde_json::json!({"a":1})));
        assert_eq!(read_json(b"{ viewer }"), None);
        assert_eq!(read_json(b""), None);
    }
}
