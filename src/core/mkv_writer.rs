use std::io::{self, Write};

pub const SAMPLE_RATE: i32 = 48_000;

/// Writes raw NV12 video and float audio as a live Matroska stream, so FFmpeg gets exact timestamps for both.
pub struct MkvWriter<W: Write> {
    output: W,
    width: u32,
    height: u32,
    audio: bool,
}

impl<W: Write> MkvWriter<W> {
    pub fn new(output: W, width: u32, height: u32, audio: bool) -> Self {
        Self {
            output,
            width,
            height,
            audio,
        }
    }

    pub fn into_inner(self) -> W {
        self.output
    }

    pub fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }

    pub fn write_header(&mut self) -> io::Result<()> {
        let mut ms = Vec::with_capacity(512);

        // EBML Header
        write_element(&mut ms, 0x1A45DFA3, |b| {
            write_uint(b, 0x4286, 1);
            write_uint(b, 0x42F7, 1);
            write_uint(b, 0x42F2, 4);
            write_uint(b, 0x42F3, 8);
            write_str(b, 0x4282, "matroska");
            write_uint(b, 0x4287, 4);
            write_uint(b, 0x4285, 2);
        });

        // Segment (unknown length)
        write_id(&mut ms, 0x18538067);
        ms.push(0x01);
        ms.extend_from_slice(&[0xFF; 7]);

        // Segment Info
        write_element(&mut ms, 0x1549A966, |b| {
            write_uint(b, 0x2AD7B1, 1_000_000);
            write_str(b, 0x4D80, "Taketwo");
            write_str(b, 0x5741, "Taketwo");
        });

        // Tracks
        let width = self.width as u64;
        let height = self.height as u64;
        let has_audio = self.audio;
        write_element(&mut ms, 0x1654AE6B, |tracks| {
            // Video Track (#1)
            write_element(tracks, 0xAE, |t| {
                write_uint(t, 0xD7, 1);
                write_uint(t, 0x73C5, 1);
                write_uint(t, 0x83, 1);
                write_uint(t, 0x9C, 0);
                write_str(t, 0x86, "V_UNCOMPRESSED");
                write_element(t, 0xE0, |v| {
                    write_uint(v, 0xB0, width);
                    write_uint(v, 0xBA, height);
                    write_bytes(v, 0x2EB524, b"NV12");
                    // Colour: BT.709 limited range
                    write_element(v, 0x55B0, |c| {
                        write_uint(c, 0x55B1, 1);
                        write_uint(c, 0x55B9, 1);
                        write_uint(c, 0x55BA, 1);
                        write_uint(c, 0x55BB, 1);
                    });
                });
            });

            // Audio Track (#2)
            if has_audio {
                write_element(tracks, 0xAE, |t| {
                    write_uint(t, 0xD7, 2);
                    write_uint(t, 0x73C5, 2);
                    write_uint(t, 0x83, 2);
                    write_uint(t, 0x9C, 0);
                    write_str(t, 0x86, "A_PCM/FLOAT/IEEE");
                    write_element(t, 0xE1, |a| {
                        write_id(a, 0xB5);
                        a.push(0x88);
                        a.extend_from_slice(&(SAMPLE_RATE as f64).to_be_bytes());
                        write_uint(a, 0x9F, 2);
                        write_uint(a, 0x6264, 32);
                    });
                });
            }
        });

        self.output.write_all(&ms)
    }

    pub fn write_block(&mut self, track: u8, time_ms: i64, payload: &[u8]) -> io::Result<()> {
        // One cluster per block: Timecode (8 byte uint) + SimpleBlock.
        let mut h = [0u8; 4 + 8 + 10 + 1 + 8 + 4];
        h[0..4].copy_from_slice(&0x1F43B675u32.to_be_bytes());
        let block_size = 4 + payload.len() as u64;
        put_size8(&mut h[4..12], 10 + 1 + 8 + block_size);
        h[12] = 0xE7;
        h[13] = 0x88;
        h[14..22].copy_from_slice(&time_ms.to_be_bytes());
        h[22] = 0xA3;
        put_size8(&mut h[23..31], block_size);
        h[31] = 0x80 | track;
        h[32] = 0;
        h[33] = 0;
        h[34] = 0x80;

        self.output.write_all(&h)?;
        self.output.write_all(payload)
    }
}

fn put_size8(dst: &mut [u8], v: u64) {
    dst.copy_from_slice(&(v | 0x0100_0000_0000_0000u64).to_be_bytes());
}

fn write_id(buf: &mut Vec<u8>, id: u32) {
    for shift in [24, 16, 8, 0] {
        if (id >> shift) != 0 {
            buf.push((id >> shift) as u8);
        }
    }
}

fn write_element(buf: &mut Vec<u8>, id: u32, body: impl FnOnce(&mut Vec<u8>)) {
    let mut inner = Vec::new();
    body(&mut inner);
    write_bytes(buf, id, &inner);
}

fn write_bytes(buf: &mut Vec<u8>, id: u32, data: &[u8]) {
    write_id(buf, id);
    let mut size = [0u8; 8];
    put_size8(&mut size, data.len() as u64);
    buf.extend_from_slice(&size);
    buf.extend_from_slice(data);
}

fn write_str(buf: &mut Vec<u8>, id: u32, s: &str) {
    write_bytes(buf, id, s.as_bytes());
}

fn write_uint(buf: &mut Vec<u8>, id: u32, v: u64) {
    write_bytes(buf, id, &v.to_be_bytes());
}
