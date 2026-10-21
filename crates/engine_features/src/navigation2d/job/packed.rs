//! Canonical bounded binary vectors. Length is checked before base64 decoding.
use super::super::MAX_NAVIGATION_CELLS2D;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Deserializer, Serializer, de::Error};

fn bytes<'de, D: Deserializer<'de>>(
    deserializer: D,
    element_bytes: usize,
) -> Result<Vec<u8>, D::Error> {
    let encoded = String::deserialize(deserializer)?;
    let max_bytes = MAX_NAVIGATION_CELLS2D * element_bytes;
    if encoded.len() > max_bytes.div_ceil(3) * 4 {
        return Err(D::Error::custom(
            "Navigation2D packed vector exceeds cell capacity",
        ));
    }
    let decoded = STANDARD.decode(&encoded).map_err(D::Error::custom)?;
    if decoded.len() > max_bytes
        || decoded.len() % element_bytes != 0
        || STANDARD.encode(&decoded) != encoded
    {
        return Err(D::Error::custom(
            "Navigation2D packed vector has invalid canonical shape",
        ));
    }
    Ok(decoded)
}

pub(in crate::navigation2d) mod u16s {
    use super::*;
    pub fn serialize<S: Serializer>(values: &[u16], serializer: S) -> Result<S::Ok, S::Error> {
        let bytes: Vec<_> = values
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        serializer.serialize_str(&STANDARD.encode(bytes))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u16>, D::Error> {
        Ok(bytes(deserializer, 2)?
            .as_chunks::<2>()
            .0
            .iter()
            .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]))
            .collect())
    }
}
pub(in crate::navigation2d) mod u32s {
    use super::*;
    pub fn serialize<S: Serializer>(values: &[u32], serializer: S) -> Result<S::Ok, S::Error> {
        let bytes: Vec<_> = values
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        serializer.serialize_str(&STANDARD.encode(bytes))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u32>, D::Error> {
        Ok(bytes(deserializer, 4)?
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
            .collect())
    }
}
