//! The records that the decoder writes to its output. This file is also a
//! module of `hydra-helper`.
//!
//! A record is a header of fixed size and `len` bytes. The decoder is untrusted,
//! so the launcher compares each header with limits that it chose before.

pub const HEADER: usize = 32;

/// The first record of a media stream: the size, `time` is the length in
/// seconds or 0, `rate` is the frames per second.
pub const INFO: u32 = 1;
/// A picture: BGRA rows without padding, `time` in seconds.
pub const FRAME: u32 = 2;
/// Interleaved stereo f32: `height` is the number of samples per channel.
pub const SOUND: u32 = 3;
/// A still image: RGBA rows without padding.
pub const IMAGE: u32 = 4;
/// The colour profile of the image before it, or nothing.
pub const PROFILE: u32 = 5;
/// A message for the log.
pub const FAILURE: u32 = 6;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Header {
    pub kind: u32,
    pub width: u32,
    pub height: u32,
    pub len: u32,
    pub time: f64,
    pub rate: f64,
}

impl Header {
    pub fn encode(&self) -> [u8; HEADER] {
        let mut out = [0; HEADER];
        for (index, value) in [self.kind, self.width, self.height, self.len]
            .iter()
            .enumerate()
        {
            out[index * 4..][..4].copy_from_slice(&value.to_le_bytes());
        }
        out[16..24].copy_from_slice(&self.time.to_le_bytes());
        out[24..32].copy_from_slice(&self.rate.to_le_bytes());
        out
    }

    pub fn decode(bytes: &[u8; HEADER]) -> Header {
        let word = |index: usize| {
            let part = &bytes[index * 4..][..4];
            u32::from_le_bytes(part.try_into().expect("four bytes"))
        };
        let real = |from: usize| {
            f64::from_le_bytes(bytes[from..from + 8].try_into().expect("eight bytes"))
        };
        Header {
            kind: word(0),
            width: word(1),
            height: word(2),
            len: word(3),
            time: real(16),
            rate: real(24),
        }
    }
}
