//! Writes raw NV12 video and float audio as a live Matroska stream, so FFmpeg gets exact timestamps for both.

use super::SAMPLE_RATE;
use std::io::{Result, Write};

pub const VIDEO: u8 = 1;
/// The first sound track. Others follow it.
pub const AUDIO: u8 = 2;

pub struct MkvWriter<W: Write> {
    out: W,
}

fn id(b: &mut Vec<u8>, id: u32) {
    b.extend(id.to_be_bytes().into_iter().skip_while(|&x| x == 0));
}

fn size8(v: u64) -> [u8; 8] {
    (v | 0x0100_0000_0000_0000).to_be_bytes()
}

fn bytes(b: &mut Vec<u8>, tag: u32, data: &[u8]) {
    id(b, tag);
    b.extend(size8(data.len() as u64));
    b.extend(data);
}

fn uint(b: &mut Vec<u8>, tag: u32, v: u64) {
    bytes(b, tag, &v.to_be_bytes());
}

fn element(b: &mut Vec<u8>, tag: u32, body: impl FnOnce(&mut Vec<u8>)) {
    let mut inner = Vec::new();
    body(&mut inner);
    bytes(b, tag, &inner);
}

impl<W: Write> MkvWriter<W> {
    pub fn new(out: W) -> Self {
        Self { out }
    }

    pub fn into_inner(self) -> W {
        self.out
    }

    pub fn write_header(&mut self, width: usize, height: usize, sounds: usize) -> Result<()> {
        let mut b = Vec::new();
        element(&mut b, 0x1A45_DFA3, |b| {
            uint(b, 0x4286, 1);
            uint(b, 0x42F7, 1);
            uint(b, 0x42F2, 4);
            uint(b, 0x42F3, 8);
            bytes(b, 0x4282, b"matroska");
            uint(b, 0x4287, 4);
            uint(b, 0x4285, 2);
        });
        id(&mut b, 0x1853_8067);
        b.extend([0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]); // unknown length
        element(&mut b, 0x1549_A966, |b| {
            uint(b, 0x2A_D7B1, 1_000_000);
            bytes(b, 0x4D80, b"Taketwo");
            bytes(b, 0x5741, b"Taketwo");
        });
        element(&mut b, 0x1654_AE6B, |list| {
            element(list, 0xAE, |t| {
                uint(t, 0xD7, VIDEO.into());
                uint(t, 0x73C5, 1);
                uint(t, 0x83, 1);
                uint(t, 0x9C, 0);
                bytes(t, 0x86, b"V_UNCOMPRESSED");
                element(t, 0xE0, |v| {
                    uint(v, 0xB0, width as u64);
                    uint(v, 0xBA, height as u64);
                    bytes(v, 0x2E_B524, b"NV12");
                    element(v, 0x55B0, |c| {
                        for tag in [0x55B1, 0x55B9, 0x55BA, 0x55BB] {
                            uint(c, tag, 1);
                        }
                    });
                });
            });
            for n in 0..sounds as u8 {
                element(list, 0xAE, |t| {
                    uint(t, 0xD7, (AUDIO + n).into());
                    uint(t, 0x73C5, (AUDIO + n).into());
                    uint(t, 0x83, 2);
                    uint(t, 0x9C, 0);
                    bytes(t, 0x86, b"A_PCM/FLOAT/IEEE");
                    element(t, 0xE1, |a| {
                        bytes(a, 0xB5, &(SAMPLE_RATE as f64).to_be_bytes());
                        uint(a, 0x9F, 2);
                        uint(a, 0x6264, 32);
                    });
                });
            }
        });
        self.out.write_all(&b)
    }

    /// One cluster per block: a timecode, then the data.
    pub fn write_block(&mut self, track: u8, time_ms: u64, payload: &[u8]) -> Result<()> {
        let block = 4 + payload.len() as u64;
        let mut h = Vec::with_capacity(35);
        id(&mut h, 0x1F43_B675);
        h.extend(size8(10 + 1 + 8 + block));
        uint_short(&mut h, time_ms);
        h.push(0xA3);
        h.extend(size8(block));
        h.extend([0x80 | track, 0, 0, 0x80]);
        self.out.write_all(&h)?;
        self.out.write_all(payload)
    }
}

fn uint_short(h: &mut Vec<u8>, time_ms: u64) {
    h.extend([0xE7, 0x88]);
    h.extend(time_ms.to_be_bytes());
}
