use std::sync::Arc;

use crate::error::FonError;


// Z85 alphabet: 85 printable ASCII characters.
const Z85_ENCODE: &[u8; 85] =
    b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ.-:+=^!/*?&<>()[]{}@%$#";


// Z85 decode table maps ASCII 32-127 to 0-84, 255 = invalid.
const Z85_DECODE: [u8; 96] = [
    255, 68, 255, 84, 83, 82, 72, 255, 75, 76, 70, 65, 255, 63, 62, 69, 0, 1, 2, 3, 4, 5, 6, 7, 8,
    9, 64, 255, 73, 66, 74, 71, 81, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51,
    52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 77, 255, 78, 67, 255, 255, 10, 11, 12, 13, 14, 15, 16,
    17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 79, 255, 80, 255,
    255,
];


// Sharing an existing Vec or String keeps its allocation in place. Small values
// stay inline to avoid an extra allocation for every small binary field.
const SHARE_AT: usize = 64 * 1024;


#[derive(Clone, Debug, PartialEq)]
enum Storage {
    Bytes(Vec<u8>),
    Text(String),
    SharedBytes(Arc<Vec<u8>>),
    SharedText(Arc<String>),
}


/// A binary blob that is held either as bytes (unpacked) or as its Z85 text (packed)
/// and converted on demand by `pack` and `unpack`. An empty blob is neither.
///
/// Only the form that is currently held can be read: `data()` is empty while the value
/// is packed and `encoded()` is empty while it is unpacked, so check `is_packed()` or
/// call `unpack()` before reading bytes. Equality compares the held form, so a packed
/// and an unpacked value with the same content are not equal. Large clones share
/// immutable storage. Converting a clone never changes another copy.
#[derive(Clone, Debug, PartialEq)]
pub struct RawData {
    storage: Storage,
}


impl RawData {
    pub fn from_bytes(data: Vec<u8>) -> Self {
        let storage: Storage = if data.len() >= SHARE_AT {
            Storage::SharedBytes(Arc::new(data))
        } else {
            Storage::Bytes(data)
        };
        Self { storage }
    }


    /// Wrap Z85 text without checking it. Text that is not valid Z85 is still written
    /// out as given and read back as given; it fails only in `unpack`.
    pub fn from_encoded(encoded: String) -> Self {
        let storage: Storage = if encoded.is_empty() {
            Storage::Bytes(Vec::new())
        } else if encoded.len() >= SHARE_AT {
            Storage::SharedText(Arc::new(encoded))
        } else {
            Storage::Text(encoded)
        };
        Self { storage }
    }


    /// The bytes, or an empty slice while the value is packed.
    pub fn data(&self) -> &[u8] {
        match &self.storage {
            Storage::Bytes(data) => data,
            Storage::SharedBytes(data) => data,
            _ => &[],
        }
    }


    /// The Z85 text, or an empty string while the value is unpacked.
    pub fn encoded(&self) -> &str {
        match &self.storage {
            Storage::Text(text) => text,
            Storage::SharedText(text) => text,
            _ => "",
        }
    }


    pub fn is_packed(&self) -> bool {
        !self.encoded().is_empty()
    }


    pub fn is_unpacked(&self) -> bool {
        !self.data().is_empty()
    }


    pub fn pack(&mut self) -> &mut Self {
        if self.is_unpacked() {
            let mut text: String = String::new();
            write_z85(self.data(), &mut text);
            *self = Self::from_encoded(text);
        }
        self
    }


    pub fn unpack(&mut self) -> Result<&mut Self, FonError> {
        if self.is_packed() {
            *self = Self::decode(self.encoded().as_bytes())?;
        }
        Ok(self)
    }


    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, FonError> {
        // `pack` writes whole 5-character groups plus, for padded input, one trailing
        // digit '1'..'3'. The length alone tells whether that digit is present: a full
        // group may itself end in '1'..'3'.
        let total: usize = bytes.len();
        let (len, padding): (usize, usize) = match total % 5 {
            0 => (total, 0),
            1 if total > 1 && (b'1'..=b'3').contains(&bytes[total - 1]) => {
                (total - 1, (bytes[total - 1] - b'0') as usize)
            }
            _ => return Err(FonError::Parse(format!("Invalid Z85 length {total}"))),
        };

        let output_len = (len / 5) * 4 - padding;
        let mut out = vec![0u8; output_len];
        let mut write_pos = 0;

        let mut i = 0;
        while i < len {
            let mut value: u64 = 0;
            for j in 0..5 {
                let c = bytes[i + j];
                if !(32..=127).contains(&c) {
                    return Err(FonError::Parse("Invalid Z85 character".into()));
                }
                let decoded = Z85_DECODE[(c - 32) as usize];
                if decoded == 255 {
                    return Err(FonError::Parse("Invalid Z85 character".into()));
                }
                value = value * 85 + u64::from(decoded);
            }
            let value: u32 = match u32::try_from(value) {
                Ok(v) => v,
                Err(_) => return Err(FonError::Parse("Z85 group exceeds 32 bits".into())),
            };

            if write_pos < output_len {
                out[write_pos] = ((value >> 24) & 0xFF) as u8;
                write_pos += 1;
            }
            if write_pos < output_len {
                out[write_pos] = ((value >> 16) & 0xFF) as u8;
                write_pos += 1;
            }
            if write_pos < output_len {
                out[write_pos] = ((value >> 8) & 0xFF) as u8;
                write_pos += 1;
            }
            if write_pos < output_len {
                out[write_pos] = (value & 0xFF) as u8;
                write_pos += 1;
            }

            i += 5;
        }

        Ok(Self::from_bytes(out))
    }
}


// Encode directly into the destination string. A fixed-size group of complete
// words keeps temporary memory independent of the image size. Only the final
// word can need padding. The Z85 alphabet never needs FON string escapes.
pub(crate) fn write_z85(data: &[u8], out: &mut String) {
    const BLOCK: usize = 64 * 1024;
    let padding: usize = (4 - data.len() % 4) % 4;
    out.reserve(data.len().div_ceil(4) * 5 + usize::from(padding > 0));
    let mut buffer: Vec<u8> = vec![0; data.len().min(BLOCK).div_ceil(4) * 5];
    for block in data.chunks(BLOCK) {
        let (words, tail): (&[[u8; 4]], &[u8]) = block.as_chunks::<4>();
        let mut offset: usize = 0;
        for &word in words {
            let value: u32 = u32::from_be_bytes(word);
            encode_word(value, &mut buffer[offset..offset + 5]);
            offset += 5;
        }
        if !tail.is_empty() {
            let mut word: [u8; 4] = [0; 4];
            word[..tail.len()].copy_from_slice(tail);
            encode_word(u32::from_be_bytes(word), &mut buffer[offset..offset + 5]);
            offset += 5;
        }
        out.push_str(std::str::from_utf8(&buffer[..offset]).expect("Z85 alphabet is ASCII"));
    }
    if padding > 0 {
        out.push(char::from(b'0' + padding as u8));
    }
}


fn encode_word(mut value: u32, digits: &mut [u8]) {
    for digit in digits.iter_mut().rev() {
        *digit = Z85_ENCODE[(value % 85) as usize];
        value /= 85;
    }
}


#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{RawData, Storage};


    #[test]
    fn a_converted_asset_releases_its_previous_buffer() {
        let mut asset: RawData = RawData::from_bytes(vec![7; 1 << 20]);
        let Storage::SharedBytes(bytes) = &asset.storage else {
            panic!("expected shared binary storage");
        };
        let previous = Arc::downgrade(bytes);
        asset.pack();
        assert!(previous.upgrade().is_none());
        let Storage::SharedText(text) = &asset.storage else {
            panic!("expected shared text storage");
        };
        let packed = Arc::downgrade(text);
        asset.unpack().unwrap();
        assert!(packed.upgrade().is_none());
        assert!(asset.data().iter().all(|byte| *byte == 7));
    }


    #[test]
    fn large_snapshots_share_bytes_and_convert_independently() {
        let original: RawData = RawData::from_bytes(vec![42; 100_000]);
        let mut copy: RawData = original.clone();
        assert_eq!(copy.data().as_ptr(), original.data().as_ptr());
        copy.pack();
        let packed: RawData = copy.clone();
        assert_eq!(packed.encoded().as_ptr(), copy.encoded().as_ptr());
        copy.unpack().unwrap();
        assert_eq!(copy, original);
        assert!(packed.is_packed());
        assert_eq!(RawData::from_encoded(String::new()), RawData::from_bytes(Vec::new()));
    }
}
