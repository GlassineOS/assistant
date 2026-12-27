// SPDX-License-Identifier: GPL-2.0-or-later
//! Sound in and out through PipeWire (libpipewire, no helper programs): the microphone while
//! the person holds the button, and the speech the service sends back. Each recording and each
//! reading aloud runs its own small PipeWire loop on its own thread; the window only hears of
//! it through [`Recorder::finish`] and the `done` callback of a [`Player`].
//!
//! The default source and sink are used (the system names them "Microphone" and "Speaker");
//! `GLASSINE_ASSISTANT_MIC` and `GLASSINE_ASSISTANT_SPEAKER` name another node, for testing
//! (with `GLASSINE_ASSISTANT_MIC_MONITOR` set, the node is a sink and its monitor is recorded).

use pipewire as pw;
use pw::{properties::properties, spa};
use spa::pod::Pod;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// The rate recordings are made at (speech models want 16 kHz mono).
pub const CAPTURE_RATE: u32 = 16000;
/// The longest recording kept, in seconds: a longer question is cut here.
pub const MAX_SECONDS: usize = 90;
/// How long to wait for the sound server at the start.
const CONNECT_WAIT: Duration = Duration::from_secs(4);

/// What can go wrong with the sound devices; [`AudioError::plain`] says it in words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioError {
    /// the sound server (PipeWire) is not running
    NoServer,
    /// no microphone, or no speaker, to connect to
    NoDevice,
    /// the system did not let the app use the device
    Refused,
    /// the microphone gave no sound at all
    Silent,
    Other(String),
}

impl AudioError {
    /// What the person reads (spec 002 FR-010): what happened and what they can do.
    pub fn plain(&self, input: bool) -> &'static str {
        match (self, input) {
            (AudioError::NoServer, _) => tr!("The sound system is not running. Restart the device and try again."),
            (AudioError::NoDevice, true) => {
                tr!("No microphone was found. Connect one, or type or write your question.")
            }
            (AudioError::NoDevice, false) => tr!("No speaker was found, so the answer can't be read aloud."),
            (AudioError::Refused, true) => {
                tr!("This app may not use the microphone. Allow it in Settings, or type or write your question.")
            }
            (AudioError::Refused, false) => tr!("This app may not play sound. Allow it in Settings."),
            (AudioError::Silent, _) => {
                tr!("Nothing was heard. Check that the microphone is on, then hold the button and speak.")
            }
            (AudioError::Other(_), true) => tr!("The microphone could not be used. Try again, or type your question."),
            (AudioError::Other(_), false) => tr!("The sound could not be played. Try again."),
        }
    }
}

/// Classifies the text of a PipeWire error.
fn classify(msg: &str) -> AudioError {
    let m = msg.to_lowercase();
    if m.contains("permission") || m.contains("not allowed") || m.contains("denied") {
        AudioError::Refused
    } else if m.contains("no target") || m.contains("no node") || m.contains("not found") || m.contains("no such") {
        AudioError::NoDevice
    } else if m.contains("connection refused") || m.contains("no such file") || m.contains("connect") {
        AudioError::NoServer
    } else {
        AudioError::Other(msg.to_string())
    }
}

fn init() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(pw::init);
}

/// The one format pod of a mono 16-bit stream at `rate`.
fn format_pod(rate: u32) -> Vec<u8> {
    let mut info = spa::param::audio::AudioInfoRaw::new();
    info.set_format(spa::param::audio::AudioFormat::S16LE);
    info.set_rate(rate);
    info.set_channels(1);
    let mut position = [0; spa::param::audio::MAX_CHANNELS];
    position[0] = spa::sys::SPA_AUDIO_CHANNEL_MONO;
    info.set_position(position);
    pw::spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &pw::spa::pod::Value::Object(pw::spa::pod::Object {
            type_: spa::sys::SPA_TYPE_OBJECT_Format,
            id: spa::sys::SPA_PARAM_EnumFormat,
            properties: info.into(),
        }),
    )
    .map(|(c, _)| c.into_inner())
    .unwrap_or_default()
}

// ---- recording ----

struct Capture {
    samples: Vec<i16>,
    error: Option<AudioError>,
}

/// A recording that is going on.
pub struct Recorder {
    quit: pw::channel::Sender<()>,
    join: Option<JoinHandle<()>>,
    shared: Arc<Mutex<Capture>>,
}

/// What was recorded: mono, signed 16-bit, at `rate`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Recording {
    pub rate: u32,
    pub samples: Vec<i16>,
}

impl Recording {
    /// Little-endian bytes (`pcm_s16le`).
    pub fn pcm(&self) -> Vec<u8> {
        self.samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    /// The loudest sample, 0 for silence.
    pub fn peak(&self) -> u16 {
        self.samples.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0)
    }
}

fn capture_thread(
    shared: Arc<Mutex<Capture>>,
    rx: pw::channel::Receiver<()>,
    ready: mpsc::Sender<Result<(), AudioError>>,
) {
    init();
    let run = || -> Result<(), AudioError> {
        let err = |e: pw::Error| classify(&e.to_string());
        let mainloop = pw::main_loop::MainLoopRc::new(None).map_err(err)?;
        let context = pw::context::ContextRc::new(&mainloop, None).map_err(err)?;
        let core = context.connect_rc(None).map_err(|_| AudioError::NoServer)?;
        let mut props = properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Communication",
            *pw::keys::NODE_NAME => "glassine-assistant-microphone",
        };
        if let Some(t) = std::env::var("GLASSINE_ASSISTANT_MIC").ok().filter(|t| !t.is_empty()) {
            props.insert("target.object", t);
            // for tests: record what a sink plays (its monitor) instead of a microphone
            if std::env::var_os("GLASSINE_ASSISTANT_MIC_MONITOR").is_some() {
                props.insert("stream.capture.sink", "true");
            }
        }
        let stream = pw::stream::StreamBox::new(&core, "Assistant question", props).map_err(err)?;
        let sh = shared.clone();
        let sh2 = shared.clone();
        let _listener = stream
            .add_local_listener_with_user_data(())
            .state_changed(move |_, _, _, new| {
                if let pw::stream::StreamState::Error(e) = new {
                    sh2.lock().unwrap().error = Some(classify(&e));
                }
            })
            .process(move |stream, _| {
                let Some(mut buffer) = stream.dequeue_buffer() else { return };
                let datas = buffer.datas_mut();
                let Some(d) = datas.first_mut() else { return };
                let n = (d.chunk().size() as usize) / 2;
                let off = d.chunk().offset() as usize;
                if let Some(bytes) = d.data() {
                    let end = (off + n * 2).min(bytes.len());
                    let mut c = sh.lock().unwrap();
                    if c.samples.len() < CAPTURE_RATE as usize * MAX_SECONDS {
                        c.samples
                            .extend(bytes[off.min(end)..end].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])));
                    }
                }
            })
            .register()
            .map_err(err)?;
        let pod = format_pod(CAPTURE_RATE);
        let mut params = [Pod::from_bytes(&pod).ok_or_else(|| AudioError::Other("format".into()))?];
        stream
            .connect(
                spa::utils::Direction::Input,
                None,
                pw::stream::StreamFlags::AUTOCONNECT
                    | pw::stream::StreamFlags::MAP_BUFFERS
                    | pw::stream::StreamFlags::RT_PROCESS,
                &mut params,
            )
            .map_err(err)?;
        let ml = mainloop.clone();
        let _rx = rx.attach(mainloop.loop_(), move |_| ml.quit());
        let _ = ready.send(Ok(()));
        mainloop.run();
        Ok(())
    };
    if let Err(e) = run() {
        let _ = ready.send(Err(e.clone()));
        shared.lock().unwrap().error = Some(e);
    }
}

impl Recorder {
    /// Starts recording from the default microphone. Fails when the sound server or a
    /// microphone is not there.
    pub fn start() -> Result<Recorder, AudioError> {
        let shared = Arc::new(Mutex::new(Capture { samples: Vec::new(), error: None }));
        let (quit, rx) = pw::channel::channel::<()>();
        let (rtx, rrx) = mpsc::channel();
        let sh = shared.clone();
        let join = std::thread::Builder::new()
            .name("assistant-capture".into())
            .spawn(move || capture_thread(sh, rx, rtx))
            .map_err(|e| AudioError::Other(e.to_string()))?;
        match rrx.recv_timeout(CONNECT_WAIT) {
            Ok(Ok(())) => Ok(Recorder { quit, join: Some(join), shared }),
            Ok(Err(e)) => Err(e),
            Err(_) => {
                let _ = quit.send(());
                Err(AudioError::NoServer)
            }
        }
    }

    fn stop_thread(&mut self) {
        let _ = self.quit.send(());
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }

    /// Stops and returns what was recorded.
    pub fn finish(mut self) -> Result<Recording, AudioError> {
        self.stop_thread();
        let c = self.shared.lock().unwrap();
        if let Some(e) = &c.error {
            if c.samples.is_empty() {
                return Err(e.clone());
            }
        }
        if c.samples.is_empty() {
            return Err(AudioError::Silent);
        }
        Ok(Recording { rate: CAPTURE_RATE, samples: c.samples.clone() })
    }

    /// Stops and throws the recording away.
    pub fn cancel(mut self) {
        self.stop_thread();
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop_thread();
    }
}

// ---- playing ----

struct Playback {
    queue: Mutex<VecDeque<i16>>,
    /// no more samples will be pushed
    finished: AtomicBool,
    /// silenced at once
    stopped: AtomicBool,
}

/// One reading aloud: samples are pushed as the service sends them, and play at once.
pub struct Player {
    shared: Arc<Playback>,
    quit: pw::channel::Sender<()>,
    rate: u32,
}

fn play_thread(
    shared: Arc<Playback>,
    rate: u32,
    rx: pw::channel::Receiver<()>,
    ready: mpsc::Sender<Result<(), AudioError>>,
    done: Box<dyn FnOnce(Result<(), AudioError>) + Send>,
) {
    init();
    let result = (|| -> Result<(), AudioError> {
        let err = |e: pw::Error| classify(&e.to_string());
        let mainloop = pw::main_loop::MainLoopRc::new(None).map_err(err)?;
        let context = pw::context::ContextRc::new(&mainloop, None).map_err(err)?;
        let core = context.connect_rc(None).map_err(|_| AudioError::NoServer)?;
        let mut props = properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_CATEGORY => "Playback",
            *pw::keys::MEDIA_ROLE => "Communication",
            *pw::keys::NODE_NAME => "glassine-assistant-speech",
        };
        if let Some(t) = std::env::var("GLASSINE_ASSISTANT_SPEAKER").ok().filter(|t| !t.is_empty()) {
            props.insert("target.object", t);
        }
        let stream = pw::stream::StreamBox::new(&core, "Assistant answer", props).map_err(err)?;
        let failed: Arc<Mutex<Option<AudioError>>> = Arc::new(Mutex::new(None));
        let (sh, f2, ml2) = (shared.clone(), failed.clone(), mainloop.clone());
        let ml3 = mainloop.clone();
        let _listener = stream
            .add_local_listener_with_user_data(())
            .state_changed(move |_, _, _, new| {
                if let pw::stream::StreamState::Error(e) = new {
                    *f2.lock().unwrap() = Some(classify(&e));
                    ml3.quit();
                }
            })
            .process(move |stream, _| {
                let Some(mut buffer) = stream.dequeue_buffer() else { return };
                let datas = buffer.datas_mut();
                let Some(d) = datas.first_mut() else { return };
                let mut frames = 0usize;
                let mut over = false;
                if let Some(bytes) = d.data() {
                    let cap = bytes.len() / 2;
                    let mut q = sh.queue.lock().unwrap();
                    let stopped = sh.stopped.load(Ordering::Acquire);
                    for i in 0..cap {
                        let s = if stopped { 0 } else { q.pop_front().unwrap_or(0) };
                        bytes[i * 2..i * 2 + 2].copy_from_slice(&s.to_le_bytes());
                    }
                    // a buffer is always filled whole: silence where the speech has not
                    // arrived yet (or has ended)
                    frames = cap;
                    over = q.is_empty() && sh.finished.load(Ordering::Acquire);
                }
                let c = d.chunk_mut();
                *c.offset_mut() = 0;
                *c.stride_mut() = 2;
                *c.size_mut() = (frames * 2) as u32;
                if over {
                    ml2.quit();
                }
            })
            .register()
            .map_err(err)?;
        let pod = format_pod(rate);
        let mut params = [Pod::from_bytes(&pod).ok_or_else(|| AudioError::Other("format".into()))?];
        stream
            .connect(
                spa::utils::Direction::Output,
                None,
                pw::stream::StreamFlags::AUTOCONNECT
                    | pw::stream::StreamFlags::MAP_BUFFERS
                    | pw::stream::StreamFlags::RT_PROCESS,
                &mut params,
            )
            .map_err(err)?;
        let ml = mainloop.clone();
        let _rx = rx.attach(mainloop.loop_(), move |_| ml.quit());
        let _ = ready.send(Ok(()));
        mainloop.run();
        let e = failed.lock().unwrap().take();
        match e {
            Some(e) => Err(e),
            None => Ok(()),
        }
    })();
    if let Err(e) = &result {
        let _ = ready.send(Err(e.clone()));
    } else if !shared.stopped.load(Ordering::Acquire) {
        // what pipewire still holds plays out
        std::thread::sleep(Duration::from_millis(250));
    }
    if !shared.stopped.load(Ordering::Acquire) || result.is_err() {
        done(result);
    }
}

impl Player {
    /// Opens the speaker for speech at `rate` (mono, 16 bit). `done` is called once, from the
    /// player's thread, when everything pushed has been played (`Ok`), or the sound broke (`Err`);
    /// not after [`Player::stop`].
    pub fn start(rate: u32, done: impl FnOnce(Result<(), AudioError>) + Send + 'static) -> Result<Player, AudioError> {
        let shared = Arc::new(Playback {
            queue: Mutex::new(VecDeque::new()),
            finished: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
        });
        let (quit, rx) = pw::channel::channel::<()>();
        let (rtx, rrx) = mpsc::channel();
        let sh = shared.clone();
        std::thread::Builder::new()
            .name("assistant-playback".into())
            .spawn(move || play_thread(sh, rate, rx, rtx, Box::new(done)))
            .map_err(|e| AudioError::Other(e.to_string()))?;
        match rrx.recv_timeout(CONNECT_WAIT) {
            Ok(Ok(())) => Ok(Player { shared, quit, rate }),
            Ok(Err(e)) => Err(e),
            Err(_) => {
                shared.stopped.store(true, Ordering::Release);
                let _ = quit.send(());
                Err(AudioError::NoServer)
            }
        }
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// More speech, at the player's rate.
    pub fn push(&self, samples: &[i16]) {
        if !self.shared.stopped.load(Ordering::Acquire) {
            self.shared.queue.lock().unwrap().extend(samples.iter().copied());
        }
    }

    /// Nothing more follows: the player ends when what it has is played.
    pub fn finish(&self) {
        self.shared.finished.store(true, Ordering::Release);
    }

    /// Silences at once: what is queued is dropped, the stream is closed.
    pub fn stop(&self) {
        self.shared.stopped.store(true, Ordering::Release);
        self.shared.queue.lock().unwrap().clear();
        let _ = self.quit.send(());
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Speech arrives as `pcm_s16le` bytes of any rate and channel count; the player takes mono at
/// its own rate. Interleaved channels are averaged, a different rate is resampled linearly.
pub fn to_player_samples(bytes: &[u8], rate: u32, channels: u32, want_rate: u32) -> Vec<i16> {
    let ch = channels.max(1) as usize;
    let mono: Vec<i16> = bytes
        .chunks_exact(2 * ch)
        .map(|f| {
            let sum: i32 = f.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as i32).sum();
            (sum / ch as i32) as i16
        })
        .collect();
    if rate == want_rate || rate == 0 || mono.is_empty() {
        return mono;
    }
    let n = (mono.len() as u64 * want_rate as u64 / rate as u64) as usize;
    (0..n)
        .map(|i| {
            let pos = i as f64 * rate as f64 / want_rate as f64;
            let (a, frac) = (pos.floor() as usize, pos.fract());
            let x = mono[a.min(mono.len() - 1)] as f64;
            let y = mono[(a + 1).min(mono.len() - 1)] as f64;
            (x + (y - x) * frac) as i16
        })
        .collect()
}

/// A WAV file (16-bit PCM, any rate and channel count) as mono samples and its rate; `None`
/// when it is something else. For the sound fixtures of the tests and for audio files.
pub fn read_wav(bytes: &[u8]) -> Option<(u32, Vec<i16>)> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let (mut pos, mut fmt, mut data) = (12, None, None);
    while pos + 8 <= bytes.len() {
        let len = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().ok()?) as usize;
        let body = bytes.get(pos + 8..(pos + 8 + len).min(bytes.len()))?;
        match &bytes[pos..pos + 4] {
            b"fmt " if body.len() >= 16 => {
                let tag = u16::from_le_bytes([body[0], body[1]]);
                let ch = u16::from_le_bytes([body[2], body[3]]) as u32;
                let rate = u32::from_le_bytes(body[4..8].try_into().ok()?);
                let bits = u16::from_le_bytes([body[14], body[15]]);
                fmt = Some((tag, ch, rate, bits));
            }
            b"data" => data = Some(body),
            _ => {}
        }
        pos += 8 + len + (len & 1);
    }
    let ((tag, ch, rate, bits), data) = (fmt?, data?);
    if tag != 1 || bits != 16 {
        return None;
    }
    Some((rate, to_player_samples(data, rate, ch, rate)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_words_for_every_failure() {
        for e in [
            AudioError::NoServer,
            AudioError::NoDevice,
            AudioError::Refused,
            AudioError::Silent,
            AudioError::Other("x".into()),
        ] {
            for input in [true, false] {
                let m = e.plain(input);
                assert!(m.ends_with('.') && m.len() > 25, "{e:?}: {m}");
            }
        }
        assert!(AudioError::NoDevice.plain(true).contains("microphone"));
        assert!(AudioError::NoDevice.plain(false).contains("speaker"));
    }

    #[test]
    fn pipewire_errors_are_told_apart() {
        assert_eq!(classify("Permission denied"), AudioError::Refused);
        assert_eq!(classify("no target node found"), AudioError::NoDevice);
        assert_eq!(classify("Connection refused"), AudioError::NoServer);
        assert!(matches!(classify("weird"), AudioError::Other(_)));
    }

    #[test]
    fn speech_is_made_mono_and_resampled() {
        // two channels, averaged
        let st: Vec<u8> = [100i16, 200, -100, -300].iter().flat_map(|s| s.to_le_bytes()).collect();
        assert_eq!(to_player_samples(&st, 24000, 2, 24000), vec![150, -200]);
        // 16 kHz to 48 kHz triples the length
        let m: Vec<u8> = (0..160i16).flat_map(|s| (s * 10).to_le_bytes()).collect();
        let r = to_player_samples(&m, 16000, 1, 48000);
        assert_eq!(r.len(), 480);
        assert_eq!(r[0], 0);
        assert!(r[3] > 0 && r[3] < 20);
    }

    #[test]
    fn a_wav_file_is_read() {
        let mut w = Vec::new();
        let pcm: Vec<u8> = [1i16, -2, 3].iter().flat_map(|s| s.to_le_bytes()).collect();
        w.extend(b"RIFF");
        w.extend((36 + pcm.len() as u32).to_le_bytes());
        w.extend(b"WAVEfmt ");
        w.extend(16u32.to_le_bytes());
        w.extend(1u16.to_le_bytes());
        w.extend(1u16.to_le_bytes());
        w.extend(16000u32.to_le_bytes());
        w.extend(32000u32.to_le_bytes());
        w.extend(2u16.to_le_bytes());
        w.extend(16u16.to_le_bytes());
        w.extend(b"data");
        w.extend((pcm.len() as u32).to_le_bytes());
        w.extend(&pcm);
        assert_eq!(read_wav(&w), Some((16000, vec![1, -2, 3])));
        assert_eq!(read_wav(b"not a wav file at all, not a wav file at all, not"), None);
    }

    #[test]
    fn a_recording_is_pcm_bytes_with_a_peak() {
        let r = Recording { rate: 16000, samples: vec![0, -300, 200] };
        assert_eq!(r.pcm().len(), 6);
        assert_eq!(r.peak(), 300);
        assert_eq!(Recording::default().peak(), 0);
    }
}
