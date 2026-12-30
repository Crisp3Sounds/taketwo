//! Feeds one sound device (what the PC plays, or a microphone) into the recording timeline.

use super::{Problem, Result, log};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc,
    },
    thread::JoinHandle,
    time::Duration,
};
use taketwo_core::{
    SAMPLE_RATE,
    resample::Resampler,
    timeline::{Source, Timeline},
};
use windows::{
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Media::{Audio::*, KernelStreaming::WAVE_FORMAT_EXTENSIBLE, Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT},
        System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, STGM_READ},
    },
    core::HSTRING,
};

/// Seconds into the recording, or None while paused.
pub type Clock = Arc<dyn Fn() -> Option<f64> + Send + Sync>;

#[derive(Clone)]
pub enum Which {
    /// Everything the PC plays.
    System,
    /// A microphone, or the default one.
    Microphone(Option<String>),
}

#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    awake: AtomicBool,
    peak: AtomicU32,
}

pub struct AudioInput {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl AudioInput {
    /// The sound goes into every one of `timelines`.
    pub fn open(which: Which, timelines: Vec<Arc<Timeline>>, clock: Clock) -> Result<Self> {
        let shared = Arc::new(Shared::default());
        let (tell, opened) = mpsc::channel();
        let s = shared.clone();
        let thread = std::thread::spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let mut places: Vec<_> = timelines.into_iter().map(|t| (t, Source::default())).collect();
            let mut first = Some(tell);
            while !s.stop.load(Ordering::Relaxed) {
                match Device::open(&which) {
                    Ok(d) => {
                        if let Some(t) = first.take() {
                            let _ = t.send(Ok(()));
                        }
                        // Ends with a problem when headphones are unplugged; carry on with whatever is default then.
                        if let Err(e) = d.listen(&s, &mut places, &clock) {
                            log::write(format_args!("Sound device: {e}"));
                        }
                    }
                    Err(e) => {
                        if let Some(t) = first.take() {
                            let _ = t.send(Err(e));
                            return;
                        }
                    }
                }
                for _ in 0..25 {
                    if !s.stop.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
            }
        });
        opened.recv().unwrap_or_else(|_| Err("The sound device didn't answer.".into()))?;
        Ok(Self { shared, thread: Some(thread) })
    }

    /// True once the device has delivered any sound data.
    pub fn awake(&self) -> bool {
        self.shared.awake.load(Ordering::Relaxed)
    }

    /// The loudest sound since the last time this was asked.
    pub fn peak(&self) -> f32 {
        f32::from_bits(self.shared.peak.swap(0, Ordering::Relaxed))
    }
}

impl Drop for AudioInput {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[derive(Clone, Copy)]
enum Sample {
    F32,
    I32,
    I24,
    I16,
}

struct Device {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    sample: Sample,
    channels: usize,
    rate: usize,
}

fn enumerator() -> Result<IMMDeviceEnumerator> {
    Ok(unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }?)
}

impl Device {
    fn open(which: &Which) -> Result<Self> {
        unsafe {
            let all = enumerator()?;
            let device = match which {
                Which::System => all.GetDefaultAudioEndpoint(eRender, eMultimedia)?,
                Which::Microphone(id) => {
                    let chosen = id.as_ref().and_then(|id| all.GetDevice(&HSTRING::from(id)).ok()).filter(|d| d.GetState().is_ok_and(|s| s == DEVICE_STATE_ACTIVE));
                    match chosen {
                        Some(d) => d,
                        None => all.GetDefaultAudioEndpoint(eCapture, eCommunications)?,
                    }
                }
            };
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let format = client.GetMixFormat()?;
            let f = *format;
            let float = u32::from(f.wFormatTag) == WAVE_FORMAT_EXTENSIBLE && { (*format.cast::<WAVEFORMATEXTENSIBLE>()).SubFormat } == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT || f.wFormatTag == 3;
            let sample = match (f.wBitsPerSample, float) {
                (32, true) => Some(Sample::F32),
                (32, false) => Some(Sample::I32),
                (24, _) => Some(Sample::I24),
                (16, _) => Some(Sample::I16),
                _ => None,
            };
            const HUNDRED_NS_PER_MS: i64 = 10_000;
            let flags = if matches!(which, Which::System) { AUDCLNT_STREAMFLAGS_LOOPBACK } else { 0 };
            let ready = client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 200 * HUNDRED_NS_PER_MS, 0, format, None);
            CoTaskMemFree(Some(format as _));
            ready?;
            let sample = sample.ok_or_else(|| Problem(format!("The device's sound format isn't supported ({} bits).", { f.wBitsPerSample })))?;
            let capture = client.GetService()?;
            client.Start()?;
            Ok(Self { client, capture, sample, channels: f.nChannels.into(), rate: f.nSamplesPerSec as usize })
        }
    }

    fn listen(&self, s: &Shared, places: &mut [(Arc<Timeline>, Source)], clock: &Clock) -> Result<()> {
        let mut resampler = Resampler::new(self.rate);
        let (mut frames, mut out) = (Vec::new(), Vec::new());
        while !s.stop.load(Ordering::Relaxed) {
            let now = clock();
            frames.clear();
            while unsafe { self.capture.GetNextPacketSize() }? > 0 {
                self.take(&mut frames)?;
            }
            if frames.is_empty() {
                std::thread::sleep(Duration::from_millis(8));
                continue;
            }
            s.awake.store(true, Ordering::Relaxed);
            out.clear();
            resampler.push(&frames, &mut out);
            if let Some(t) = now {
                let peak = places.iter_mut().map(|(line, source)| line.add(source, (t * SAMPLE_RATE as f64) as i64, &out)).fold(0.0, f32::max);
                let _ = s.peak.try_update(Ordering::Relaxed, Ordering::Relaxed, |p| Some(f32::from_bits(p).max(peak).to_bits()));
            }
        }
        Ok(())
    }

    fn take(&self, frames: &mut Vec<[f32; 2]>) -> Result<()> {
        unsafe {
            let (mut data, mut count, mut flags) = (std::ptr::null_mut(), 0, 0);
            self.capture.GetBuffer(&mut data, &mut count, &mut flags, None, None)?;
            let size = match self.sample {
                Sample::F32 | Sample::I32 => 4,
                Sample::I24 => 3,
                Sample::I16 => 2,
            };
            if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                frames.extend(std::iter::repeat_n([0.0; 2], count as usize));
            } else {
                let bytes = std::slice::from_raw_parts(data, count as usize * self.channels * size);
                frames.extend(bytes.chunks_exact(self.channels * size).map(|f| fold(f, size, self.sample, self.channels)));
            }
            self.capture.ReleaseBuffer(count)?;
        }
        Ok(())
    }
}

/// Any number of channels down to left and right.
fn fold(frame: &[u8], size: usize, sample: Sample, channels: usize) -> [f32; 2] {
    let at = |i: usize| {
        let b = &frame[i * size..][..size];
        match sample {
            Sample::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            Sample::I32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0,
            Sample::I24 => (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0,
            Sample::I16 => f32::from(i16::from_le_bytes([b[0], b[1]])) / 32_768.0,
        }
    };
    let (mut l, mut r) = (at(0), if channels > 1 { at(1) } else { at(0) });
    if channels >= 6 {
        // 5.1 and 7.1: fold centre and surrounds in, skip the subwoofer
        let m = at(2) * 0.7;
        l += m + at(4) * 0.5;
        r += m + at(5) * 0.5;
        if channels >= 8 {
            l += at(6) * 0.5;
            r += at(7) * 0.5;
        }
    }
    [l, r]
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = unsafe { self.client.Stop() };
    }
}

/// Every microphone that can be used now, as id and name.
pub fn microphones() -> Vec<(String, String)> {
    let list = || -> Result<_> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let all = enumerator()?.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
            let mut found = Vec::new();
            for i in 0..all.GetCount()? {
                let d = all.Item(i)?;
                let id = d.GetId()?;
                let name = d.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_FriendlyName)?.to_string();
                found.push((id.to_string().unwrap_or_default(), name));
                CoTaskMemFree(Some(id.0 as _));
            }
            Ok(found)
        }
    };
    // On its own thread, because the interface's thread needs a different kind of COM.
    std::thread::spawn(move || list().unwrap_or_default()).join().unwrap_or_default()
}
