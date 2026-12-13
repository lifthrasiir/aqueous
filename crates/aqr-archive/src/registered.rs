//! The registered dictionaries (spec/shorthand.bs, "Aqueous Dictionaries Registry"): data of the
//! format itself, which every decoder knows, so that a shorthand dictionary block (0x50 of a 1-byte
//! size) names one by its hash alone. Their data is that deposited with the spec
//! (spec/dictionaries/, made by scripts/text-dict/build.sh).

/// A registered dictionary.
#[derive(Debug)]
pub struct RegisteredDictionary {
    /// Its name in the registry (for humans, no effect on the format).
    pub name: &'static str,
    /// Its registered hash: the SHA-512/256 of `data`.
    pub hash: [u8; 32],
    /// Whether it has entropy tables ([`crate::dict::Dictionary::read`]'s `tables`).
    pub tables: bool,
    /// Its decoded data, as a dictionary block's.
    pub data: &'static [u8],
}

/// "text-latin": general text in languages of the Latin script and source code, raw content.
pub static TEXT_LATIN: RegisteredDictionary = RegisteredDictionary {
    name: "text-latin",
    hash: hex("a33525a725ad246420bd683554dc73745c5507a580cd4385db39aea3c66ce38b"),
    tables: false,
    data: include_bytes!("../../../spec/dictionaries/text-latin.bin"),
};

/// Every registered dictionary, in the order of the registry.
pub static DICTIONARIES: [&RegisteredDictionary; 1] = [&TEXT_LATIN];

/// The registered dictionary of `hash`, if any.
pub fn registered_dictionary(hash: &[u8; 32]) -> Option<&'static RegisteredDictionary> {
    DICTIONARIES.iter().copied().find(|d| &d.hash == hash)
}

/// 32 bytes of 64 lowercase hexadecimal digits.
const fn hex(s: &str) -> [u8; 32] {
    const fn digit(c: u8) -> u8 {
        match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            _ => panic!("not a lowercase hexadecimal digit"),
        }
    }
    let s = s.as_bytes();
    assert!(s.len() == 64);
    let mut out = [0; 32];
    let mut i = 0;
    while i < 32 {
        out[i] = digit(s[2 * i]) << 4 | digit(s[2 * i + 1]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::Digest;

    /// Each registered dictionary's data is of its hash, and valid as a dictionary block's.
    #[test]
    fn registered_dictionaries_hold() {
        for d in DICTIONARIES {
            assert_eq!(<[u8; 32]>::from(sha2::Sha512_256::digest(d.data)), d.hash, "{}", d.name);
            assert!(crate::dict::Dictionary::read(d.data.to_vec(), d.tables).is_ok(), "{}", d.name);
            assert_eq!(registered_dictionary(&d.hash).map(|r| r.name), Some(d.name));
        }
        // (raw content that zstd would not take for a dictionary of its own format)
        assert_ne!(TEXT_LATIN.data[..4], 0xEC30A437u32.to_le_bytes());
        assert_eq!(TEXT_LATIN.data.len(), 65536);
    }
}
