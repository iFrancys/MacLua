//! Binary VDF reader and serializer for Steam data files (`packageinfo.vdf`, etc.).
//!
//! Enforces a recursion depth limit (`MAX_DEPTH`) to prevent stack overflow DoS
//! on malformed inputs and rejects interior NUL bytes during serialization.

use std::io::Write;

use byteorder::{LittleEndian, WriteBytesExt};

pub const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, PartialEq)]
pub enum BkvNode {
    Section(String, Vec<BkvNode>),
    String(String, String),
    Int32(String, i32),
    Float32(String, f32),
    Pointer(String, u32),
    Color(String, u32),
    UInt64(String, u64),
    Int64(String, i64),
}

impl BkvNode {
    pub fn key(&self) -> &str {
        match self {
            BkvNode::Section(k, _)
            | BkvNode::String(k, _)
            | BkvNode::Int32(k, _)
            | BkvNode::Float32(k, _)
            | BkvNode::Pointer(k, _)
            | BkvNode::Color(k, _)
            | BkvNode::UInt64(k, _)
            | BkvNode::Int64(k, _) => k,
        }
    }
}

pub struct BkvReader<'a> {
    data: &'a [u8],
    offset: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum BkvError {
    #[error("unexpected end of file at offset 0x{0:x}")]
    UnexpectedEof(usize),
    #[error("string not null-terminated at offset 0x{0:x}")]
    UnterminatedString(usize),
    #[error("unsupported binary VDF type 0x{0:02x} at offset 0x{1:x}")]
    UnsupportedType(u8, usize),
    #[error("binary VDF nesting exceeds maximum depth ({0})")]
    MaxDepthExceeded(usize),
    #[error("string contains interior NUL byte and cannot be serialized")]
    InteriorNul,
    #[error("I/O error during serialization: {0}")]
    Io(#[from] std::io::Error),
}

impl<'a> BkvReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, offset: 0 }
    }

    pub fn offset(&self) -> usize {
        self.offset
    }

    pub fn read_u8(&mut self) -> Result<u8, BkvError> {
        let b = *self
            .data
            .get(self.offset)
            .ok_or(BkvError::UnexpectedEof(self.offset))?;
        self.offset += 1;
        Ok(b)
    }

    pub fn read_cstr(&mut self) -> Result<String, BkvError> {
        let start = self.offset;
        let rest = self
            .data
            .get(start..)
            .ok_or(BkvError::UnexpectedEof(start))?;
        let end = rest
            .iter()
            .position(|&b| b == 0)
            .ok_or(BkvError::UnterminatedString(start))?;
        let s = String::from_utf8_lossy(&rest[..end]).into_owned();
        self.offset = start + end + 1;
        Ok(s)
    }

    fn read_bytes<const N: usize>(&mut self) -> Result<[u8; N], BkvError> {
        let end = self
            .offset
            .checked_add(N)
            .ok_or(BkvError::UnexpectedEof(self.offset))?;
        let slice = self
            .data
            .get(self.offset..end)
            .ok_or(BkvError::UnexpectedEof(self.offset))?;
        self.offset = end;
        slice
            .try_into()
            .map_err(|_| BkvError::UnexpectedEof(self.offset))
    }

    pub fn read_i32(&mut self) -> Result<i32, BkvError> {
        Ok(i32::from_le_bytes(self.read_bytes::<4>()?))
    }

    pub fn read_u32(&mut self) -> Result<u32, BkvError> {
        Ok(u32::from_le_bytes(self.read_bytes::<4>()?))
    }

    pub fn read_f32(&mut self) -> Result<f32, BkvError> {
        Ok(f32::from_le_bytes(self.read_bytes::<4>()?))
    }

    pub fn read_u64(&mut self) -> Result<u64, BkvError> {
        Ok(u64::from_le_bytes(self.read_bytes::<8>()?))
    }

    pub fn read_i64(&mut self) -> Result<i64, BkvError> {
        Ok(i64::from_le_bytes(self.read_bytes::<8>()?))
    }

    /// Reads next node. Returns `Ok(None)` when hitting end marker `0x08`.
    pub fn parse_node(&mut self) -> Result<Option<BkvNode>, BkvError> {
        self.parse_node_depth(0)
    }

    fn parse_node_depth(&mut self, depth: usize) -> Result<Option<BkvNode>, BkvError> {
        if depth > MAX_DEPTH {
            return Err(BkvError::MaxDepthExceeded(MAX_DEPTH));
        }

        let t_offset = self.offset;
        let t = self.read_u8()?;
        if t == 0x08 || t == 0x0B {
            return Ok(None);
        }

        let key = self.read_cstr()?;
        match t {
            0x00 => {
                let mut children = Vec::new();
                while let Some(child) = self.parse_node_depth(depth + 1)? {
                    children.push(child);
                }
                Ok(Some(BkvNode::Section(key, children)))
            }
            0x01 => Ok(Some(BkvNode::String(key, self.read_cstr()?))),
            0x02 => Ok(Some(BkvNode::Int32(key, self.read_i32()?))),
            0x03 => Ok(Some(BkvNode::Float32(key, self.read_f32()?))),
            0x04 => Ok(Some(BkvNode::Pointer(key, self.read_u32()?))),
            0x06 => Ok(Some(BkvNode::Color(key, self.read_u32()?))),
            0x07 => Ok(Some(BkvNode::UInt64(key, self.read_u64()?))),
            0x0A => Ok(Some(BkvNode::Int64(key, self.read_i64()?))),
            _ => Err(BkvError::UnsupportedType(t, t_offset)),
        }
    }
}

fn write_cstr<W: Write>(s: &str, out: &mut W) -> Result<(), BkvError> {
    if s.as_bytes().contains(&0) {
        return Err(BkvError::InteriorNul);
    }
    out.write_all(s.as_bytes())?;
    out.write_u8(0x00)?;
    Ok(())
}

/// Serializes a node into binary VDF format.
pub fn ser_node<W: Write>(node: &BkvNode, out: &mut W) -> Result<(), BkvError> {
    match node {
        BkvNode::Section(key, children) => {
            out.write_u8(0x00)?;
            write_cstr(key, out)?;
            for child in children {
                ser_node(child, out)?;
            }
            out.write_u8(0x08)?;
        }
        BkvNode::String(key, val) => {
            out.write_u8(0x01)?;
            write_cstr(key, out)?;
            write_cstr(val, out)?;
        }
        BkvNode::Int32(key, val) => {
            out.write_u8(0x02)?;
            write_cstr(key, out)?;
            out.write_i32::<LittleEndian>(*val)?;
        }
        BkvNode::Float32(key, val) => {
            out.write_u8(0x03)?;
            write_cstr(key, out)?;
            out.write_f32::<LittleEndian>(*val)?;
        }
        BkvNode::Pointer(key, val) => {
            out.write_u8(0x04)?;
            write_cstr(key, out)?;
            out.write_u32::<LittleEndian>(*val)?;
        }
        BkvNode::Color(key, val) => {
            out.write_u8(0x06)?;
            write_cstr(key, out)?;
            out.write_u32::<LittleEndian>(*val)?;
        }
        BkvNode::UInt64(key, val) => {
            out.write_u8(0x07)?;
            write_cstr(key, out)?;
            out.write_u64::<LittleEndian>(*val)?;
        }
        BkvNode::Int64(key, val) => {
            out.write_u8(0x0A)?;
            write_cstr(key, out)?;
            out.write_i64::<LittleEndian>(*val)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bkv_roundtrip_preserves_types() {
        let tree = BkvNode::Section(
            "package0".into(),
            vec![
                BkvNode::String("name".into(), "Free On Demand".into()),
                BkvNode::Int32("packageid".into(), 0),
                BkvNode::UInt64("billingtype".into(), 12),
                BkvNode::Section(
                    "appids".into(),
                    vec![
                        BkvNode::Int32("0".into(), 730),
                        BkvNode::Int32("1".into(), 400),
                    ],
                ),
            ],
        );

        let mut buf = Vec::new();
        ser_node(&tree, &mut buf).unwrap();

        let mut reader = BkvReader::new(&buf);
        let parsed = reader.parse_node().unwrap().expect("expected section node");
        assert_eq!(parsed, tree);
    }

    #[test]
    fn bkv_rejects_excessive_nesting_depth() {
        let mut deeply_nested = Vec::new();
        for _ in 0..=MAX_DEPTH + 4 {
            deeply_nested.push(0x00);
            deeply_nested.push(b'a');
            deeply_nested.push(0x00);
        }
        let mut reader = BkvReader::new(&deeply_nested);
        assert!(matches!(
            reader.parse_node(),
            Err(BkvError::MaxDepthExceeded(_))
        ));
    }

    #[test]
    fn bkv_rejects_interior_nul_on_serialize() {
        let node = BkvNode::String("bad\0key".into(), "val".into());
        let mut buf = Vec::new();
        assert!(matches!(ser_node(&node, &mut buf), Err(BkvError::InteriorNul)));
    }
}
