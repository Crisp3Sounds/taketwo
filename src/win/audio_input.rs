use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
    DEVICE_STATE_ACTIVE, IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, eCapture,
    eCommunications, eMultimedia, eRender,
};
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, STGM_READ,
};
use windows::core::{GUID, PCWSTR};

use crate::core::audio_dsp::MicFilter;
use crate::core::audio_timeline::{AudioSource, AudioTimeline};
use crate::core::mkv_writer::SAMPLE_RATE;

use super::native::to_wide;

const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 3;

/// Continuous fractional-phase Catmull-Rom cubic stereo resampler to 48 kHz.
struct StereoResampler {
    in_rate: u32,
    out_rate: u32,
    step: f64,
    pos: f64,
    hist: [[f32; 2]; 4],
    primed: usize,
}

impl StereoResampler {
    fn new(in_rate: u32, out_rate: u32) -> Self {
        Self {
            in_rate,
            out_rate,
            step: in_rate as f64 / out_rate as f64,
            pos: 0.0,
            hist: [[0.0; 2]; 4],
            primed: 0,
        }
    }

    fn process(&mut self, input_stereo: &[f32], out: &mut Vec<f32>) {
        out.clear();
        if self.in_rate == self.out_rate {
            out.extend_from_slice(input_stereo);
            return;
        }
        let frames = input_stereo.len() / 2;
        for i in 0..frames {
            let s = [input_stereo[i * 2], input_stereo[i * 2 + 1]];
            if self.primed == 0 {
                self.hist = [s, s, s, s];
                self.primed = 4;
            } else {
                self.hist[0] = self.hist[1];
                self.hist[1] = self.hist[2];
                self.hist[2] = self.hist[3];
                self.hist[3] = s;
            }

            while self.pos < 1.0 {
                let t = self.pos as f32;
                let l = hermite(
                    self.hist[0][0],
                    self.hist[1][0],
                    self.hist[2][0],
                    self.hist[3][0],
                    t,
                );
                let r = hermite(
                    self.hist[0][1],
                    self.hist[1][1],
                    self.hist[2][1],
                    self.hist[3][1],
                    t,
                );
                out.push(l);
                out.push(r);
                self.pos += self.step;
            }
            self.pos -= 1.0;
        }
    }
}

#[inline]
fn hermite(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
    let c0 = y1;
    let c1 = 0.5 * (y2 - y0);
    let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
    ((c3 * t + c2) * t + c1) * t + c0
}

/// Feeds one sound device (what the PC plays, or a microphone) into the recording timeline.
pub struct AudioInput {
    awake: Arc<AtomicBool>,
    disposed: Arc<AtomicBool>,
    source: Arc<AudioSource>,
    worker: Option<JoinHandle<()>>,
}

impl AudioInput {
    pub fn new(
        loopback: bool,
        device_id: Option<String>,
        timeline: Arc<AudioTimeline>,
        clock: Arc<dyn Fn() -> Option<f64> + Send + Sync>,
        gain: f32,
        offset_ms: i32,
        dsp: bool,
    ) -> Result<Self, String> {
        let awake = Arc::new(AtomicBool::new(false));
        let disposed = Arc::new(AtomicBool::new(false));
        let source = Arc::new(AudioSource::new());
        source.set_gain(gain);

        let (init_tx, init_rx) = std::sync::mpsc::channel::<Result<(), String>>();

        let awake_w = Arc::clone(&awake);
        let disposed_w = Arc::clone(&disposed);
        let source_w = Arc::clone(&source);

        let worker = thread::Builder::new()
            .name(if loopback {
                "taketwo-loopback".to_string()
            } else {
                "taketwo-mic".to_string()
            })
            .spawn(move || {
                audio_thread(
                    loopback, device_id, timeline, clock, offset_ms, dsp, source_w, awake_w,
                    disposed_w, init_tx,
                );
            })
            .map_err(|e| e.to_string())?;

        match init_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                awake,
                disposed,
                source,
                worker: Some(worker),
            }),
            Ok(Err(e)) => {
                disposed.store(true, Ordering::Relaxed);
                let _ = worker.join();
                Err(e)
            }
            Err(_) => {
                disposed.store(true, Ordering::Relaxed);
                let _ = worker.join();
                Err("Audio thread failed to start.".to_string())
            }
        }
    }

    pub fn awake(&self) -> bool {
        self.awake.load(Ordering::Relaxed)
    }

    pub fn take_peak(&self) -> f32 {
        self.source.take_peak()
    }

    pub fn microphones() -> Vec<(String, String)> {
        unsafe {
            let co = CoInitializeEx(None, COINIT_MULTITHREADED);
            let uninit = co.is_ok();
            let list = (|| -> Option<Vec<(String, String)>> {
                let enumerator: IMMDeviceEnumerator =
                    CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
                let collection = enumerator
                    .EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)
                    .ok()?;
                let count = collection.GetCount().ok()?;
                let mut out = Vec::with_capacity(count as usize);
                for i in 0..count {
                    let Ok(dev) = collection.Item(i) else {
                        continue;
                    };
                    let Ok(id_pwstr) = dev.GetId() else {
                        continue;
                    };
                    let id = pwstr_to_string_and_free(id_pwstr.0);
                    let name =
                        device_friendly_name(&dev).unwrap_or_else(|| "Microphone".to_string());
                    out.push((id, name));
                }
                Some(out)
            })()
            .unwrap_or_default();

            if uninit {
                CoUninitialize();
            }
            list
        }
    }
}

impl Drop for AudioInput {
    fn drop(&mut self) {
        self.disposed.store(true, Ordering::Relaxed);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

struct OpenedCapture {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    channels: usize,
    bytes_per_sample: usize,
    is_float: bool,
    sample_rate: u32,
}

unsafe fn open_wasapi_device(
    loopback: bool,
    device_id: Option<&str>,
) -> Result<OpenedCapture, String> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .map_err(|e| format!("MMDeviceEnumerator failed: {e}"))?;

        let mut device: Option<IMMDevice> = None;
        if !loopback {
            if let Some(id) = device_id.filter(|s| !s.is_empty()) {
                let id_w = to_wide(id);
                if let Ok(d) = enumerator.GetDevice(PCWSTR(id_w.as_ptr())) {
                    if d.GetState().ok() == Some(DEVICE_STATE_ACTIVE) {
                        device = Some(d);
                    }
                }
            }
        }
        let device = match device {
            Some(d) => d,
            None => enumerator
                .GetDefaultAudioEndpoint(
                    if loopback { eRender } else { eCapture },
                    if loopback {
                        eMultimedia
                    } else {
                        eCommunications
                    },
                )
                .map_err(|e| format!("No default audio device: {e}"))?,
        };

        let client: IAudioClient = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| format!("IAudioClient activate failed: {e}"))?;

        let mix_ptr = client
            .GetMixFormat()
            .map_err(|e| format!("GetMixFormat failed: {e}"))?;
        if mix_ptr.is_null() {
            return Err("Null audio mix format".to_string());
        }

        let wf: WAVEFORMATEX = *mix_ptr;
        let channels = wf.nChannels as usize;
        let bytes_per_sample = (wf.wBitsPerSample / 8) as usize;
        let sample_rate = wf.nSamplesPerSec;
        let mut is_float = wf.wFormatTag == WAVE_FORMAT_IEEE_FLOAT_TAG;
        if wf.wFormatTag == WAVE_FORMAT_EXTENSIBLE as u16
            && wf.cbSize as usize + std::mem::size_of::<WAVEFORMATEX>()
                >= std::mem::size_of::<WAVEFORMATEXTENSIBLE>()
        {
            let ext = *(mix_ptr as *const WAVEFORMATEXTENSIBLE);
            let sub: GUID = ext.SubFormat;
            if sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
                is_float = true;
            } else if wf.wFormatTag == WAVE_FORMAT_PCM as u16 {
                is_float = false;
            }
        }

        // 40 ms buffer duration (in 100-ns units = 400_000)
        let flags = if loopback {
            AUDCLNT_STREAMFLAGS_LOOPBACK
        } else {
            0
        };
        let init_res =
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 400_000, 0, mix_ptr, None);
        CoTaskMemFree(Some(mix_ptr as *const _));
        init_res.map_err(|e| format!("IAudioClient::Initialize failed: {e}"))?;

        let capture: IAudioCaptureClient = client
            .GetService()
            .map_err(|e| format!("GetService IAudioCaptureClient failed: {e}"))?;
        client
            .Start()
            .map_err(|e| format!("IAudioClient::Start failed: {e}"))?;

        Ok(OpenedCapture {
            client,
            capture,
            channels,
            bytes_per_sample,
            is_float,
            sample_rate,
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn audio_thread(
    loopback: bool,
    device_id: Option<String>,
    timeline: Arc<AudioTimeline>,
    clock: Arc<dyn Fn() -> Option<f64> + Send + Sync>,
    offset_ms: i32,
    dsp: bool,
    source: Arc<AudioSource>,
    awake: Arc<AtomicBool>,
    disposed: Arc<AtomicBool>,
    init_tx: std::sync::mpsc::Sender<Result<(), String>>,
) {
    unsafe {
        let co = CoInitializeEx(None, COINIT_MULTITHREADED);
        let uninit = co.is_ok();

        let mut active = match open_wasapi_device(loopback, device_id.as_deref()) {
            Ok(cap) => {
                let _ = init_tx.send(Ok(()));
                cap
            }
            Err(e) => {
                let _ = init_tx.send(Err(e));
                if uninit {
                    CoUninitialize();
                }
                return;
            }
        };

        let mut mic_filter = if loopback || !dsp {
            None
        } else {
            Some(MicFilter::new(SAMPLE_RATE as f32))
        };
        let mut resampler = StereoResampler::new(active.sample_rate, SAMPLE_RATE as u32);
        let mut raw_stereo = Vec::<f32>::with_capacity(4800);
        let mut resampled = Vec::<f32>::with_capacity(4800);

        'outer: while !disposed.load(Ordering::Relaxed) {
            let mut failed = false;

            loop {
                if disposed.load(Ordering::Relaxed) {
                    break 'outer;
                }
                let packet_frames = match active.capture.GetNextPacketSize() {
                    Ok(n) => n,
                    Err(_) => {
                        failed = true;
                        break;
                    }
                };
                if packet_frames == 0 {
                    break;
                }

                let mut buf_ptr: *mut u8 = std::ptr::null_mut();
                let mut num_frames = 0u32;
                let mut flags = 0u32;
                if active
                    .capture
                    .GetBuffer(&mut buf_ptr, &mut num_frames, &mut flags, None, None)
                    .is_err()
                {
                    failed = true;
                    break;
                }

                let now = clock();
                let frames = num_frames as usize;
                if frames > 0 {
                    awake.store(true, Ordering::Relaxed);
                    raw_stereo.clear();
                    raw_stereo.reserve(frames * 2);

                    let silent =
                        (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0 || buf_ptr.is_null();
                    if silent {
                        raw_stereo.resize(frames * 2, 0.0);
                    } else {
                        let ch = active.channels;
                        let bps = active.bytes_per_sample;
                        let is_float = active.is_float;
                        let byte_len = frames * ch * bps;
                        let data = std::slice::from_raw_parts(buf_ptr, byte_len);

                        for i in 0..frames {
                            let k = i * ch;
                            let mut l = decode_sample(data, k, bps, is_float);
                            let mut r = if ch > 1 {
                                decode_sample(data, k + 1, bps, is_float)
                            } else {
                                l
                            };
                            if ch >= 6 {
                                // 5.1 and 7.1: fold centre and surrounds in, skip the subwoofer
                                let m = decode_sample(data, k + 2, bps, is_float) * 0.7;
                                l += m + decode_sample(data, k + 4, bps, is_float) * 0.5;
                                r += m + decode_sample(data, k + 5, bps, is_float) * 0.5;
                                if ch >= 8 {
                                    l += decode_sample(data, k + 6, bps, is_float) * 0.5;
                                    r += decode_sample(data, k + 7, bps, is_float) * 0.5;
                                }
                            }
                            raw_stereo.push(l);
                            raw_stereo.push(r);
                        }
                    }

                    let _ = active.capture.ReleaseBuffer(num_frames);

                    resampler.process(&raw_stereo, &mut resampled);
                    if let Some(filter) = &mut mic_filter {
                        filter.process(&mut resampled);
                    }
                    if let Some(t) = now {
                        if !resampled.is_empty() {
                            let t = (t + offset_ms as f64 / 1000.0).max(0.0);
                            timeline.add(&source, (t * SAMPLE_RATE as f64) as i64, &resampled);
                        }
                    }
                } else {
                    let _ = active.capture.ReleaseBuffer(num_frames);
                }
            }

            if failed && !disposed.load(Ordering::Relaxed) {
                // Headphones unplugged or default device switched: carry on with whatever is default now.
                let _ = active.client.Stop();
                let mut reopened = false;
                for _ in 0..20 {
                    if disposed.load(Ordering::Relaxed) {
                        break 'outer;
                    }
                    thread::sleep(Duration::from_millis(500));
                    if let Ok(new_cap) = open_wasapi_device(loopback, device_id.as_deref()) {
                        resampler = StereoResampler::new(new_cap.sample_rate, SAMPLE_RATE as u32);
                        active = new_cap;
                        reopened = true;
                        break;
                    }
                }
                if !reopened {
                    break;
                }
            } else {
                thread::sleep(Duration::from_millis(8));
            }
        }

        let _ = active.client.Stop();
        if uninit {
            CoUninitialize();
        }
    }
}

#[inline]
fn decode_sample(data: &[u8], index: usize, bps: usize, is_float: bool) -> f32 {
    match bps {
        4 if is_float => {
            let o = index * 4;
            f32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]])
        }
        4 => {
            let o = index * 4;
            i32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]) as f32
                / 2_147_483_648.0
        }
        3 => {
            let o = index * 3;
            let v =
                ((data[o] as i32) << 8 | (data[o + 1] as i32) << 16 | (data[o + 2] as i32) << 24)
                    >> 8;
            v as f32 / 8_388_608.0
        }
        2 => {
            let o = index * 2;
            i16::from_le_bytes([data[o], data[o + 1]]) as f32 / 32_768.0
        }
        _ => 0.0,
    }
}

unsafe fn pwstr_to_string_and_free(ptr: *mut u16) -> String {
    unsafe {
        if ptr.is_null() {
            return String::new();
        }
        let mut len = 0usize;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
        CoTaskMemFree(Some(ptr as *const _));
        s
    }
}

unsafe fn device_friendly_name(dev: &IMMDevice) -> Option<String> {
    unsafe {
        let store = dev.OpenPropertyStore(STGM_READ).ok()?;
        let prop = store.GetValue(&PKEY_Device_FriendlyName).ok()?;
        let pwstr = PropVariantToStringAlloc(&prop).ok()?;
        Some(pwstr_to_string_and_free(pwstr.0))
    }
}
