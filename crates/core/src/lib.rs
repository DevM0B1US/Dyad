//! Shared wire protocol and constants for Dyad (PC host + Android client).

pub const MAGIC: [u8; 4] = *b"DYAD";
pub const PROTOCOL_VERSION: u8 = 1;
pub const DEFAULT_PORT: u16 = 27183;
pub const DEFAULT_OUTPUT_NAME: &str = "Phone";

pub const CODEC_H264: u8 = 1;

pub const FLAG_KEYFRAME: u8 = 1 << 0;

/// Handshake sent by the host immediately after accepting a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handshake {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub codec: u8,
}

impl Handshake {
    pub const SIZE: usize = 4 + 1 + 4 + 4 + 4 + 1;

    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut out = [0u8; Self::SIZE];
        out[0..4].copy_from_slice(&MAGIC);
        out[4] = PROTOCOL_VERSION;
        out[5..9].copy_from_slice(&self.width.to_le_bytes());
        out[9..13].copy_from_slice(&self.height.to_le_bytes());
        out[13..17].copy_from_slice(&self.fps.to_le_bytes());
        out[17] = self.codec;
        out
    }

    pub fn decode(buf: &[u8; Self::SIZE]) -> Option<Self> {
        if buf[0..4] != MAGIC || buf[4] != PROTOCOL_VERSION {
            return None;
        }
        Some(Self {
            width: u32::from_le_bytes(buf[5..9].try_into().ok()?),
            height: u32::from_le_bytes(buf[9..13].try_into().ok()?),
            fps: u32::from_le_bytes(buf[13..17].try_into().ok()?),
            codec: buf[17],
        })
    }
}

/// One H.264 access unit (Annex-B, starts with AUD) with metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    pub len: u32,
    pub flags: u8,
    pub pts_us: u64,
}

impl FrameHeader {
    pub const SIZE: usize = 4 + 1 + 8;

    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut out = [0u8; Self::SIZE];
        out[0..4].copy_from_slice(&self.len.to_le_bytes());
        out[4] = self.flags;
        out[5..13].copy_from_slice(&self.pts_us.to_le_bytes());
        out
    }

    pub fn decode(buf: &[u8; Self::SIZE]) -> Self {
        Self {
            len: u32::from_le_bytes(buf[0..4].try_into().unwrap()),
            flags: buf[4],
            pts_us: u64::from_le_bytes(buf[5..13].try_into().unwrap()),
        }
    }
}

/// Split an H.264 Annex-B byte stream into access units using AUD NALs (type 9).
/// The encoder must be configured to insert AUD (`h264_metadata=aud=insert` or x264 aud=1).
pub struct AuSplitter {
    buf: Vec<u8>,
}

impl Default for AuSplitter {
    fn default() -> Self {
        Self::new()
    }
}

impl AuSplitter {
    pub fn new() -> Self {
        Self { buf: Vec::with_capacity(256 * 1024) }
    }

    /// Append encoded bytes and return any complete access units.
    pub fn push(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        self.buf.extend_from_slice(data);
        let mut out = Vec::new();
        loop {
            let first = match find_aud(&self.buf, 0) {
                Some(p) => p,
                None => {
                    // Keep at most a tail that could still contain a start code.
                    if self.buf.len() > 8 {
                        let drop = self.buf.len() - 8;
                        self.buf.drain(..drop);
                    }
                    break;
                }
            };
            let next = find_aud(&self.buf, first + 4);
            match next {
                Some(end) => {
                    out.push(self.buf[first..end].to_vec());
                    self.buf.drain(..end);
                }
                None => {
                    if first > 0 {
                        self.buf.drain(..first);
                    }
                    break;
                }
            }
        }
        out
    }

    pub fn finish(&mut self) -> Option<Vec<u8>> {
        let first = find_aud(&self.buf, 0)?;
        let au = self.buf[first..].to_vec();
        self.buf.clear();
        Some(au)
    }
}

fn find_aud(buf: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    while i + 4 < buf.len() {
        if buf[i] == 0 && buf[i + 1] == 0 {
            if buf[i + 2] == 1 && (buf[i + 3] & 0x1f) == 9 {
                return Some(i);
            }
            if buf[i + 2] == 0 && buf[i + 3] == 1 && (buf[i + 4] & 0x1f) == 9 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// True if an Annex-B access unit contains an IDR slice (NAL type 5).
pub fn is_keyframe(au: &[u8]) -> bool {
    let mut i = 0;
    while i + 3 < au.len() {
        if au[i] == 0 && au[i + 1] == 0 {
            if au[i + 2] == 1 {
                if (au[i + 3] & 0x1f) == 5 {
                    return true;
                }
                i += 3;
                continue;
            }
            if au[i + 2] == 0 && i + 4 < au.len() && au[i + 3] == 1 {
                if (au[i + 4] & 0x1f) == 5 {
                    return true;
                }
                i += 4;
                continue;
            }
        }
        i += 1;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_roundtrip() {
        let h = Handshake { width: 1920, height: 1080, fps: 60, codec: CODEC_H264 };
        let raw = h.encode();
        assert_eq!(Handshake::decode(&raw), Some(h));
    }

    #[test]
    fn splitter_handles_auds() {
        let mut s = AuSplitter::new();
        let a = [0, 0, 0, 1, 9, 0x10, 0, 0, 0, 1, 0x65, 1, 2];
        let b = [0, 0, 0, 1, 9, 0x10, 0, 0, 0, 1, 0x41, 3, 4];
        let mut got = s.push(&[a.as_slice(), b.as_slice()].concat());
        got.extend(s.push(&[]));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0], a);
        let tail = s.finish().unwrap();
        assert_eq!(tail, b);
        assert!(is_keyframe(&a));
    }
}
