//! Decode structural fields of a V1 update without retaining item contents.
//! Each block, deletion range, and nested value consumes inspection budget.
use super::{BlockKind, UpdateBlock};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use std::collections::HashSet;
use yrs::block::{
    ClientID, ID, HAS_ORIGIN, HAS_RIGHT_ORIGIN, HAS_PARENT_SUB,
    BLOCK_GC_REF_NUMBER, BLOCK_SKIP_REF_NUMBER,
    BLOCK_ITEM_DELETED_REF_NUMBER, BLOCK_ITEM_JSON_REF_NUMBER, BLOCK_ITEM_BINARY_REF_NUMBER,
    BLOCK_ITEM_STRING_REF_NUMBER, BLOCK_ITEM_EMBED_REF_NUMBER, BLOCK_ITEM_FORMAT_REF_NUMBER,
    BLOCK_ITEM_TYPE_REF_NUMBER, BLOCK_ITEM_ANY_REF_NUMBER, BLOCK_ITEM_DOC_REF_NUMBER,
};
use yrs::types::{TYPE_REFS_XML_ELEMENT, TYPE_REFS_XML_FRAGMENT};

fn invalid(reason: &str) -> PyErr {
    PyValueError::new_err(format!("Cannot decode update: {reason}"))
}

struct Inspector<'a> {
    input: &'a [u8],
    remaining: usize,
}

impl<'a> Inspector<'a> {
    fn charge(&mut self, count: usize) -> PyResult<()> {
        self.remaining = self.remaining.checked_sub(count)
            .ok_or_else(|| invalid("inspection work limit exceeded"))?;
        Ok(())
    }

    fn count(&mut self) -> PyResult<u32> {
        let count = self.number()?;
        self.charge(count as usize)?;
        Ok(count)
    }

    // Structural integers must fit their destination exactly. In particular,
    // a length or clock must never wrap into a smaller, apparently valid value.
    fn unsigned(&mut self) -> PyResult<u64> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let byte = self.byte()?;
            let part = u64::from(byte & 0x7f);
            if part > (u64::MAX >> shift) {
                return Err(invalid("integer overflow"));
            }
            value |= part << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(invalid("integer overflow"))
    }

    fn number(&mut self) -> PyResult<u32> {
        u32::try_from(self.unsigned()?).map_err(|_| invalid("integer overflow"))
    }

    fn client(&mut self) -> PyResult<ClientID> {
        let id = self.unsigned()?;
        if id >= 1 << 53 { return Err(invalid("invalid client")); }
        Ok(ClientID::new(id))
    }

    fn id(&mut self) -> PyResult<ID> {
        Ok(ID::new(self.client()?, self.number()?))
    }

    fn byte(&mut self) -> PyResult<u8> {
        let (&byte, rest) = self.input.split_first().ok_or_else(|| invalid("unexpected end"))?;
        self.input = rest;
        Ok(byte)
    }

    fn take(&mut self, len: usize) -> PyResult<&'a [u8]> {
        let (bytes, rest) = self.input.split_at_checked(len).ok_or_else(|| invalid("truncated field"))?;
        self.input = rest;
        Ok(bytes)
    }

    fn buffer(&mut self) -> PyResult<&'a [u8]> {
        let len = self.number()?;
        self.take(len as usize)
    }

    fn string(&mut self) -> PyResult<&'a str> {
        std::str::from_utf8(self.buffer()?).map_err(|_| invalid("invalid string"))
    }

    // lib0 stores the sign and six magnitude bits in the first byte.
    fn skip_signed(&mut self) -> PyResult<()> {
        let first = self.byte()?;
        if first & 0x80 != 0 {
            let max_magnitude = i64::MAX as u64 + u64::from(first & 0x40 != 0);
            let low = u64::from(first & 0x3f);
            if self.unsigned()? > (max_magnitude - low) >> 6 {
                return Err(invalid("integer overflow"));
            }
        }
        Ok(())
    }

    fn json(&mut self) -> PyResult<()> {
        let text = self.string()?;
        // IgnoredAny skips nested JSON iteratively with a scratch buffer.
        // Account for its linear scan and its worst-case scratch space.
        self.charge(text.len())?;
        serde_json::from_str::<serde::de::IgnoredAny>(text)
            .map_err(|_| invalid("invalid JSON"))?;
        Ok(())
    }

    // Consume lib0 Any values without allocating containers from wire lengths.
    fn any(&mut self, depth: usize) -> PyResult<()> {
        self.charge(1)?;
        if depth > 64 { return Err(invalid("value nesting limit exceeded")); }
        match self.byte()? {
            120 | 121 | 126 | 127 => {}
            125 => {
                self.skip_signed()?;
            }
            // Float64, BigInt64 and Float32 are fixed-width lib0 values.
            tag @ (122..=124) => {
                self.take(if tag == 124 { 4 } else { 8 })?;
            }
            119 => {
                self.string()?;
            }
            tag @ (117 | 118) => {
                for _ in 0..self.number()? {
                    if tag == 118 { self.string()?; }
                    self.any(depth + 1)?;
                }
            }
            116 => {
                self.buffer()?;
            }
            _ => return Err(invalid("unknown value tag")),
        }
        Ok(())
    }

    fn block(&mut self, id: ID) -> PyResult<UpdateBlock> {
        let info = self.byte()?;
        let mut block = UpdateBlock {
            id,
            length: 0,
            parent_id: None,
            origin: None,
            right_origin: None,
            kind: BlockKind::Item,
        };

        if matches!(info, BLOCK_GC_REF_NUMBER | BLOCK_SKIP_REF_NUMBER) {
            if info == BLOCK_SKIP_REF_NUMBER { block.kind = BlockKind::Skip; }
            block.length = self.number()?;
            if block.length == 0 {
                return Err(invalid("empty block"));
            }
            return Ok(block);
        }

        if info & HAS_ORIGIN != 0 {
            block.origin = Some(self.id()?);
        }
        if info & HAS_RIGHT_ORIGIN != 0 {
            block.right_origin = Some(self.id()?);
        }
        if info & (HAS_ORIGIN | HAS_RIGHT_ORIGIN) == 0 {
            match self.number()? {
                0 => block.parent_id = Some(self.id()?),
                1 => {
                    self.string()?;
                }
                _ => return Err(invalid("invalid parent")),
            }
            if info & HAS_PARENT_SUB != 0 {
                self.string()?;
            }
        }
        block.length = match info & 31 {
            BLOCK_ITEM_DELETED_REF_NUMBER => self.number()?,
            BLOCK_ITEM_JSON_REF_NUMBER => {
                let len = self.count()?;
                for _ in 0..len { self.string()?; }
                len
            }
            BLOCK_ITEM_BINARY_REF_NUMBER => {
                self.buffer()?;
                1
            }
            BLOCK_ITEM_STRING_REF_NUMBER => u32::try_from(self.string()?.encode_utf16().count())
                .map_err(|_| invalid("string clock overflow"))?,
            BLOCK_ITEM_EMBED_REF_NUMBER => {
                self.json()?;
                1
            }
            BLOCK_ITEM_FORMAT_REF_NUMBER => {
                self.string()?;
                self.json()?;
                1
            }
            BLOCK_ITEM_TYPE_REF_NUMBER => {
                let shared_type = self.byte()?;
                if shared_type == TYPE_REFS_XML_FRAGMENT { block.kind = BlockKind::XmlFragment; }
                match shared_type {
                    TYPE_REFS_XML_ELEMENT => {
                        self.string()?;
                    }
                    0..=2 | 4..=6 | 9 | 15 => {}
                    _ => return Err(invalid("unknown shared type")),
                }
                1
            }
            BLOCK_ITEM_ANY_REF_NUMBER => {
                let len = self.number()?;
                for _ in 0..len { self.any(0)?; }
                len
            }
            BLOCK_ITEM_DOC_REF_NUMBER => {
                self.string()?;
                self.any(0)?;
                1
            }
            _ => return Err(invalid("unknown block tag")),
        };
        Ok(block)
    }
}

pub(super) fn blocks(bytes: &[u8], max_work: usize) -> PyResult<(Vec<UpdateBlock>, usize)> {
    let mut scan = Inspector { input: bytes, remaining: max_work };
    let mut blocks = Vec::new();
    let mut seen = HashSet::new();

    for _ in 0..scan.count()? {
        let count = scan.count()?;
        let client = scan.client()?;
        if !seen.insert(client) { return Err(invalid("duplicate client")); }
        let mut clock = scan.number()?;
        for _ in 0..count {
            let block = scan.block(ID::new(client, clock))?;
            clock = clock.checked_add(block.length).ok_or_else(|| invalid("clock overflow"))?;
            blocks.push(block);
        }
    }

    // Deletions do not affect the modeled walk, but the entire update must validate.
    seen.clear();
    for _ in 0..scan.count()? {
        let client = scan.client()?;
        if !seen.insert(client) { return Err(invalid("duplicate client")); }
        let mut previous_end = 0;
        for _ in 0..scan.count()? {
            let start = scan.number()?;
            let len = scan.number()?;
            let end = start.checked_add(len).ok_or_else(|| invalid("clock overflow"))?;
            if len > 0 {
                if start < previous_end {
                    return Err(invalid("overlapping or unordered deletion ranges"));
                }
                previous_end = end;
            }
        }
    }
    if !scan.input.is_empty() {
        return Err(invalid("trailing bytes"));
    }
    Ok((blocks, scan.remaining))
}
