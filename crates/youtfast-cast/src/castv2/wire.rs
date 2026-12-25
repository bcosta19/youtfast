//! Wire codec for Google Cast v2 `CastMessage` protobuf frames.

use super::{Error, MAX_FRAME};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Message {
    pub(super) source: String,
    pub(super) destination: String,
    pub(super) namespace: String,
    pub(super) payload: Option<String>,
}

pub(super) fn encode_varint(mut value: u64, out: &mut Vec<u8>) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
}

fn decode_varint(input: &mut &[u8]) -> Result<u64, Error> {
    let mut value = 0u64;
    let mut shift = 0u32;
    for _ in 0..10 {
        let (&byte, rest) = input.split_first().ok_or(Error::InvalidResponse)?;
        *input = rest;
        if shift == 63 && byte > 1 {
            return Err(Error::InvalidResponse);
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
        shift += 7;
    }
    Err(Error::InvalidResponse)
}

pub(super) fn encode_bytes(field: u64, bytes: &[u8], out: &mut Vec<u8>) {
    encode_varint((field << 3) | 2, out);
    encode_varint(bytes.len() as u64, out);
    out.extend_from_slice(bytes);
}

fn decode_bytes<'a>(input: &mut &'a [u8]) -> Result<&'a [u8], Error> {
    let len = usize::try_from(decode_varint(input)?).map_err(|_| Error::InvalidResponse)?;
    let (chunk, rest) = input.split_at_checked(len).ok_or(Error::InvalidResponse)?;
    *input = rest;
    Ok(chunk)
}

fn decode_string(input: &mut &[u8]) -> Result<String, Error> {
    let bytes = decode_bytes(input)?;
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| Error::InvalidResponse)
}

pub(super) fn encode_message(
    source: &str,
    destination: &str,
    namespace: &str,
    payload_utf8: &str,
) -> Result<Vec<u8>, Error> {
    let mut out = Vec::with_capacity(
        source.len() + destination.len() + namespace.len() + payload_utf8.len() + 32,
    );
    // field 1: protocol_version = CASTV2_1_0 (0)
    encode_varint(1 << 3, &mut out);
    encode_varint(0, &mut out);
    // field 2: source_id
    encode_bytes(2, source.as_bytes(), &mut out);
    // field 3: destination_id
    encode_bytes(3, destination.as_bytes(), &mut out);
    // field 4: namespace
    encode_bytes(4, namespace.as_bytes(), &mut out);
    // field 5: payload_type = STRING (0)
    encode_varint(5 << 3, &mut out);
    encode_varint(0, &mut out);
    // field 6: payload_utf8
    encode_bytes(6, payload_utf8.as_bytes(), &mut out);
    if out.len() > MAX_FRAME {
        return Err(Error::InvalidRequest);
    }
    Ok(out)
}

pub(super) fn decode_message(mut input: &[u8]) -> Result<Message, Error> {
    let mut protocol_version = None;
    let mut source = None;
    let mut destination = None;
    let mut namespace = None;
    let mut payload_type = None;
    let mut payload_utf8 = None;
    while !input.is_empty() {
        let tag = decode_varint(&mut input)?;
        let field = tag >> 3;
        let wire = tag & 0x07;
        if field == 0 {
            return Err(Error::InvalidResponse);
        }
        match (field, wire) {
            (1, 0) => protocol_version = Some(decode_varint(&mut input)?),
            (2, 2) => source = Some(decode_string(&mut input)?),
            (3, 2) => destination = Some(decode_string(&mut input)?),
            (4, 2) => namespace = Some(decode_string(&mut input)?),
            (5, 0) => payload_type = Some(decode_varint(&mut input)?),
            (6, 2) => payload_utf8 = Some(decode_string(&mut input)?),
            (_, 0) => {
                let _ = decode_varint(&mut input)?;
            }
            (_, 1) => {
                let (_, rest) = input.split_at_checked(8).ok_or(Error::InvalidResponse)?;
                input = rest;
            }
            (_, 2) => {
                let _ = decode_bytes(&mut input)?;
            }
            (_, 5) => {
                let (_, rest) = input.split_at_checked(4).ok_or(Error::InvalidResponse)?;
                input = rest;
            }
            _ => return Err(Error::InvalidResponse),
        }
    }
    if protocol_version != Some(0) {
        return Err(Error::InvalidResponse);
    }
    let payload = match payload_type {
        Some(0) => Some(payload_utf8.ok_or(Error::InvalidResponse)?),
        Some(1) => None,
        _ => return Err(Error::InvalidResponse),
    };
    Ok(Message {
        source: source.ok_or(Error::InvalidResponse)?,
        destination: destination.ok_or(Error::InvalidResponse)?,
        namespace: namespace.ok_or(Error::InvalidResponse)?,
        payload,
    })
}
