//! VectraAtlas. Exact hostname rules indexed by the original request token.
//! A token narrows the search only. A collision can never authorize a match.
use super::network::NetworkFilterMask as Mask;
use super::network_matchers::{check_options, check_pattern_hostname_right_anchor_filter};
use crate::request::Request;
use crate::utils::{Hash, ShortHash, to_short_hash};

const BUCKETS: usize = 1 << 16;
const FULL: usize = (BUCKETS + 1) * 4;
// Each block stores a base offset, a zero sentinel and 32 bucket ends.
// The low 12 bits address bytes within this block. The other four bits
// reject absent token residues without touching the variable-length records.
const WIDTH: usize = 32;
const BLOCK: usize = 4 + (WIDTH + 1) * 2;
const COMPACT: usize = (BUCKETS / WIDTH) * BLOCK;
const OFFSET: usize = 0xfff;

fn residue(token: ShortHash) -> u16 {
    0x1000 << (token & 3)
}

pub(super) fn mask() -> Mask {
    Mask::DEFAULT_OPTIONS | Mask::FROM_DOCUMENT | Mask::IS_HOSTNAME_ANCHOR | Mask::IS_RIGHT_ANCHOR
}

pub(super) fn eligible(host: &str) -> bool {
    host.len() <= 253
        && host.contains('.')
        && !host.ends_with('.')
        && host
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
}

// The accepted alphabet maps injectively onto 45..=90 after uppercasing.
// Four six-bit symbols fit in three bytes. No dictionary or decoded copy.
fn pack(chunk: &[u8]) -> [u8; 4] {
    chunk
        .iter()
        .enumerate()
        .fold(0u32, |bits, (i, b)| {
            bits | (u32::from(b.to_ascii_uppercase() - b'-') << (i * 6))
        })
        .to_le_bytes()
}

#[derive(Default)]
pub struct HostIndex(Vec<u8>);

impl HostIndex {
    pub(super) fn build(mut entries: Vec<(ShortHash, Hash, &str)>) -> Self {
        if entries.is_empty() {
            return Self::default();
        }
        entries.sort_unstable_by_key(|e| e.0);
        // A concentrated set of tokens can overflow a relative offset.
        // Keep full offsets in that case, without splitting any bucket.
        let mut start = COMPACT;
        let mut bytes = 0;
        let group_id = |token: ShortHash| (token >> 16) as usize / WIDTH;
        for group in entries.chunk_by(|a, b| group_id(a.0) == group_id(b.0)) {
            let size = group
                .iter()
                .map(|e| 3 + (6 * e.2.len()).div_ceil(8))
                .sum::<usize>();
            if size > OFFSET {
                start = FULL;
            }
            bytes += size;
        }
        bytes += start;
        // Like the DAT, offsets are bounded by the browser's source limits.
        assert!(u32::try_from(bytes).is_ok());
        let mut data = vec![0u8; bytes];
        let mut cursor = start;
        // The first absolute offset identifies the layout in either form.
        data[..4].copy_from_slice(&(start as u32).to_le_bytes());
        let mut records = entries.into_iter().peekable();
        let mut base = start;
        for i in 0..BUCKETS {
            let block = i / WIDTH * BLOCK;
            if start == COMPACT && i % WIDTH == 0 {
                base = cursor;
                data[block..block + 4].copy_from_slice(&(base as u32).to_le_bytes());
            }
            let mut mask = 0;
            while let Some((token, _, host)) = records.next_if(|e| (e.0 >> 16) as usize == i) {
                mask |= residue(token);
                // Bound the whole record once instead of checking capacity
                // for every three bytes appended to the index.
                let end = cursor + 3 + (6 * host.len()).div_ceil(8);
                let record = &mut data[cursor..end];
                cursor = end;
                record[..2].copy_from_slice(&(token as u16).to_le_bytes());
                record[2] = host.len() as u8;
                // Keep the common four-to-three conversion fixed-width.
                // A tail of one, two or three symbols needs as many bytes.
                let (groups, tail) = host.as_bytes().as_chunks::<4>();
                let (body, rest) = record[3..].split_at_mut(groups.len() * 3);
                for (group, dst) in groups.iter().zip(body.chunks_exact_mut(3)) {
                    dst.copy_from_slice(&pack(group)[..3]);
                }
                if !tail.is_empty() {
                    rest.copy_from_slice(&pack(tail)[..tail.len()]);
                }
            }
            let end = cursor;
            if start == FULL {
                data[4 * i + 4..4 * i + 8].copy_from_slice(&(end as u32).to_le_bytes());
            } else {
                let pos = block + 6 + i % WIDTH * 2;
                let value = mask | (end - base) as u16;
                data[pos..pos + 2].copy_from_slice(&value.to_le_bytes());
            }
        }
        debug_assert_eq!(cursor, bytes);
        Self(data)
    }

    pub fn packed(&self) -> &[u8] {
        &self.0
    }

    /// Only for restoring this session's exact, digest-verified cache bytes.
    pub fn from_packed(data: Vec<u8>) -> Self {
        Self(data)
    }

    pub fn matches(&self, req: &Request) -> bool {
        if self.0.is_empty() || !req.is_supported || !check_options(mask(), req) {
            return false;
        }
        let name = req.hostname.strip_suffix('.').unwrap_or(&req.hostname);
        req.get_tokens_for_match()
            .any(|&token| self.find(to_short_hash(token), name, req).unwrap_or(false))
    }

    fn find(&self, token: ShortHash, name: &str, req: &Request) -> Option<bool> {
        let i = (token >> 16) as usize;
        let (start, end) = if self.0.get(..4)? == (COMPACT as u32).to_le_bytes() {
            let pos = i / WIDTH * BLOCK;
            let block = self.0.get(pos..pos + BLOCK)?;
            let offset = 4 + i % WIDTH * 2;
            let pair = u32::from_le_bytes(block[offset..offset + 4].try_into().ok()?);
            if (pair >> 16) as u16 & residue(token) == 0 {
                return Some(false);
            }
            let base = u32::from_le_bytes(block[..4].try_into().ok()?) as usize;
            (
                base + (pair as usize & OFFSET),
                base + ((pair >> 16) as usize & OFFSET),
            )
        } else {
            let pos = i * 4;
            let start = u32::from_le_bytes(self.0.get(pos..pos + 4)?.try_into().ok()?) as usize;
            let end = u32::from_le_bytes(self.0.get(pos + 4..pos + 8)?.try_into().ok()?) as usize;
            (start, end)
        };
        let mut bucket = self.0.get(start..end)?;
        while let [lo, hi, size, rest @ ..] = bucket {
            let len = *size as usize;
            let (encoded, tail) = rest.split_at_checked((6 * len).div_ceil(8))?;
            bucket = tail;
            if u16::from_le_bytes([*lo, *hi]) != token as u16 || len > name.len() {
                continue;
            }
            let Some(suffix) = name.get(name.len() - len..) else {
                continue;
            };
            if eligible(suffix)
                && suffix
                    .as_bytes()
                    .chunks(4)
                    .zip(encoded.chunks(3))
                    .all(|(chunk, data)| &pack(chunk)[..data.len()] == data)
                && check_pattern_hostname_right_anchor_filter(
                    mask(),
                    std::iter::empty(),
                    Some(suffix),
                    req,
                )
            {
                return Some(true);
            }
        }
        Some(false)
    }
}
