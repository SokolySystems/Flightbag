use alloc::string::String;

/// Lowercase hexadecimal of `bytes`, two digits per byte: the form every published SHA-256
/// digest (`sha256_hex`) takes.
pub fn lower_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        for nibble in [byte >> 4, byte & 0x0f] {
            // A nibble is always below 16, so `from_digit` never falls back.
            out.push(char::from_digit(u32::from(nibble), 16).unwrap_or('0'));
        }
    }
    out
}
