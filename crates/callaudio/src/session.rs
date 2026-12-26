//! Call audio on the Mac. A session connects to the phone helper ahead of
//! time (while the phone rings, say) and waits; when the phone reports that a
//! call's audio is live, it opens the Mac's speaker and microphone, plays the
//! caller and sends the microphone into the call, and closes them again when
//! the call ends. The session thread owns the audio streams.

use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde::Serialize;

use crate::adb::Adb;
use crate::helper::HelperProcess;
use crate::network::{self, ConnectionMode, ConnectionPrefs, Via};
use crate::paired::{explain_refusal, explain_tls, PairedError, PairedLink, TlsLink};
use crate::phone::{parse_call_report, CallReport, PhoneCommand};
use crate::playout::PlayoutBuffer;
use crate::protocol::{self, Frame};
use crate::resample::Resampler;
use crate::sound::{self, OpenStream};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
/// A stalled link this long ends the session instead of freezing it.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(100);
/// Microphone chunks and phone notices waiting for the session thread.
const INPUT_QUEUE: usize = 64;

pub struct SessionConfig {
    /// Or why adb can't be used, which only matters when it is needed.
    pub adb: Result<Adb, String>,
    /// Tried first in automatic mode.
    pub paired: Option<PairedLink>,
    pub prefs: ConnectionPrefs,
    /// Saved device ids; `None` means the system default.
    pub microphone: Option<String>,
    pub speaker: Option<String>,
    pub mute_phone_mic: bool,
    pub mute_phone_sound: bool,
}

impl SessionConfig {
    /// What the helper's `serve` takes after the buffer size.
    fn helper_options(&self) -> String {
        [(self.mute_phone_mic, " mute-mic"), (self.mute_phone_sound, " mute-sound")]
            .into_iter()
            .filter_map(|(on, option)| on.then_some(option))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SessionEvent {
    Connecting { step: String },
    /// Connected to the phone and waiting for a call's audio to go live.
    Ready { via: Via },
    /// A call is live and its audio runs through the Mac.
    Live { via: Via },
    /// Audio flows, but something is missing or degraded.
    Warning { message: String },
    /// Worth a line in the log, but nothing for the user to do.
    Notice { message: String },
    /// The phone's calls, from its helper; they matter when Bluetooth isn't connected.
    Calls(CallReport),
    Stopped { error: Option<String> },
}

type Events = Arc<dyn Fn(SessionEvent) + Send + Sync>;

enum Input {
    Microphone(Vec<f32>),
    CallLive(bool),
    PhoneGone(Result<(), String>),
}

pub struct Session {
    stop: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
    commands: mpsc::Sender<PhoneCommand>,
    thread: Option<JoinHandle<()>>,
}

impl Session {
    pub fn start(config: SessionConfig, on_event: impl Fn(SessionEvent) + Send + Sync + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let muted = Arc::new(AtomicBool::new(false));
        let (commands, pending) = mpsc::channel();
        let events: Events = Arc::new(on_event);
        let spawned = {
            let stop = Arc::clone(&stop);
            let muted = Arc::clone(&muted);
            let events = Arc::clone(&events);
            thread::Builder::new().name("call-audio".into()).spawn(move || {
                let error = run(&config, &stop, &muted, &pending, &events).err();
                events(SessionEvent::Stopped { error });
            })
        };
        match spawned {
            Ok(thread) => Self { stop, muted, commands, thread: Some(thread) },
            Err(error) => {
                events(SessionEvent::Stopped { error: Some(format!("Couldn't start call audio: {error}")) });
                Self { stop, muted, commands, thread: None }
            }
        }
    }

    /// Hands the phone a call command; it goes out within a moment.
    pub fn send(&self, command: PhoneCommand) -> Result<(), String> {
        self.commands
            .send(command)
            .map_err(|_| "The connection to the phone has closed.".to_owned())
    }

    /// The Mute button: the call gets silence from this Mac instead of the
    /// microphone. The phone's own audio isn't affected. Each call starts unmuted.
    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::SeqCst);
    }

    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::SeqCst)
    }

    /// Stops and waits; the phone helper can take a second or two to exit.
    pub fn stop(mut self) {
        self.halt();
    }

    fn halt(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            if thread.join().is_err() {
                log::error!("logName=callAudioThreadPanicked");
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.halt();
    }
}

/// Shared between the session thread, the network reader and the speaker.
struct Playback {
    buffer: Arc<Mutex<PlayoutBuffer>>,
    /// The open speaker's sample rate; 0 while no call is live.
    rate: Arc<AtomicU32>,
}

fn run(
    config: &SessionConfig,
    stop: &Arc<AtomicBool>,
    muted: &AtomicBool,
    commands: &mpsc::Receiver<PhoneCommand>,
    events: &Events,
) -> Result<(), String> {
    let Some((mut link, via, helper)) = open_link(config, stop, events)? else {
        return Ok(());
    };

    let playback = Playback {
        buffer: Arc::new(Mutex::new(PlayoutBuffer::new(0, 0))),
        rate: Arc::new(AtomicU32::new(0)),
    };
    let (inputs, received) = mpsc::sync_channel::<Input>(INPUT_QUEUE);
    let reader_link = link
        .try_clone()
        .map_err(|error| format!("Couldn't share the audio link: {error}"))?;
    let reader = spawn_reader(reader_link, &playback, inputs.clone(), Arc::clone(events), Arc::clone(stop))?;
    events(SessionEvent::Ready { via });

    let mut live: Option<LiveAudio> = None;
    let outcome = loop {
        if stop.load(Ordering::SeqCst) {
            break Ok(());
        }
        if let Err(error) = send_commands(&mut link, commands, events) {
            break Err(error);
        }
        match received.recv_timeout(POLL) {
            Ok(Input::Microphone(chunk)) => {
                if let Some(audio) = &mut live {
                    if let Err(error) = audio.uplink.send(&mut link, &chunk, muted.load(Ordering::SeqCst)) {
                        break Err(error);
                    }
                }
            }
            Ok(Input::CallLive(true)) if live.is_none() => {
                muted.store(false, Ordering::SeqCst);
                match LiveAudio::open(config, &playback, via.buffer_ms(), inputs.clone(), events) {
                    Ok(audio) => {
                        live = Some(audio);
                        events(SessionEvent::Live { via });
                    }
                    Err(error) => events(SessionEvent::Warning { message: error }),
                }
            }
            Ok(Input::CallLive(false)) => {
                if live.take().is_some() {
                    muted.store(false, Ordering::SeqCst);
                    events(SessionEvent::Ready { via });
                }
            }
            Ok(Input::CallLive(true)) => {}
            Ok(Input::PhoneGone(result)) => break result,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break Err("The audio reader stopped.".to_owned()),
        }
    };

    drop(live);
    if let Err(error) = protocol::write_frame(&mut link, protocol::QUIT, &[]) {
        log::debug!("logName=quitNotSent, error={error}");
    }
    if let Err(error) = link.shutdown() {
        log::debug!("logName=linkShutdownFailed, error={error}");
    }
    // Unblocks a reader stuck handing over a notice.
    drop(received);
    if reader.join().is_err() {
        log::error!("logName=audioReaderPanicked");
    }
    drop(helper);
    outcome
}

enum Link {
    Adb(TcpStream),
    Paired(TlsLink),
}

impl Link {
    fn try_clone(&self) -> io::Result<Self> {
        Ok(match self {
            Self::Adb(stream) => Self::Adb(stream.try_clone()?),
            Self::Paired(link) => Self::Paired(link.clone()),
        })
    }

    fn shutdown(&self) -> io::Result<()> {
        match self {
            Self::Adb(stream) => stream.shutdown(Shutdown::Both),
            Self::Paired(link) => link.shutdown(),
        }
    }
}

impl Read for Link {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Adb(stream) => stream.read(buffer),
            Self::Paired(link) => link.read(buffer),
        }
    }
}

impl Write for Link {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match self {
            Self::Adb(stream) => stream.write(bytes),
            Self::Paired(link) => link.write(bytes),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Adb(stream) => stream.flush(),
            Self::Paired(link) => link.flush(),
        }
    }
}

/// Connects to the helper; `None` when stopped meanwhile.
fn open_link(
    config: &SessionConfig,
    stop: &AtomicBool,
    events: &Events,
) -> Result<Option<(Link, Via, Option<HelperProcess>)>, String> {
    let mut paired_error = None;
    if let (ConnectionMode::Automatic, Some(paired)) = (config.prefs.mode, &config.paired) {
        events(SessionEvent::Connecting { step: format!("Finding {}…", paired.phone.name) });
        let opened = paired.serve(Via::Paired.buffer_ms(), &config.helper_options()).and_then(|mut link| {
            greet(&mut link)?;
            Ok::<_, PairedError>(link)
        });
        match opened {
            Ok(link) => return Ok(Some((Link::Paired(link), Via::Paired, None))),
            Err(error) => {
                log::info!("logName=pairedPhoneSkipped, error={error}");
                paired_error = Some(error);
            }
        }
        if stop.load(Ordering::SeqCst) {
            return Ok(None);
        }
    }
    open_adb_link(config, stop, events).map_err(|error| match paired_error {
        Some(paired) => paired.with_adb(config.adb.is_ok().then_some(error)),
        None => error,
    })
}

fn open_adb_link(
    config: &SessionConfig,
    stop: &AtomicBool,
    events: &Events,
) -> Result<Option<(Link, Via, Option<HelperProcess>)>, String> {
    let adb = config.adb.as_ref().map_err(Clone::clone)?;
    events(SessionEvent::Connecting { step: "Finding the phone…".to_owned() });
    let target = network::find_phone(adb, &config.prefs)?;
    if stop.load(Ordering::SeqCst) {
        return Ok(None);
    }
    let via = target.via;
    events(SessionEvent::Connecting { step: format!("Connecting over {}…", via.label()) });
    let helper = HelperProcess::start(adb, &target.serial, via.buffer_ms(), &config.helper_options())?;
    let link = connect(helper.port)?;
    Ok(Some((Link::Adb(link), via, Some(helper))))
}

/// Writes the call commands waiting for the phone; one it couldn't take is
/// reported rather than sent.
fn send_commands(
    link: &mut impl Write,
    commands: &mpsc::Receiver<PhoneCommand>,
    events: &Events,
) -> Result<(), String> {
    while let Ok(command) = commands.try_recv() {
        match command.text() {
            Some(text) => protocol::write_frame(link, protocol::COMMAND, text.as_bytes())
                .map_err(|error| format!("The audio link broke: {error}"))?,
            None => events(SessionEvent::Warning { message: "That number can't be dialled.".to_owned() }),
        }
    }
    Ok(())
}

fn connect(port: u16) -> Result<TcpStream, String> {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let mut link = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT)
        .map_err(|error| format!("Couldn't reach the phone helper: {error}"))?;
    let configure =
        |result: std::io::Result<()>| result.map_err(|error| format!("Couldn't set up the audio link: {error}"));
    configure(link.set_nodelay(true))?;
    configure(link.set_read_timeout(Some(HELLO_TIMEOUT)))?;
    greet(&mut link)?;
    configure(link.set_read_timeout(None))?;
    configure(link.set_write_timeout(Some(WRITE_TIMEOUT)))?;
    Ok(link)
}

fn greet(link: &mut impl Read) -> Result<(), String> {
    match protocol::read_frame(link) {
        Ok(Some(Frame::Hello(hello))) => protocol::check_hello(&hello),
        Ok(Some(Frame::Error(reason))) => Err(explain_refusal(&reason)),
        Ok(Some(other)) => Err(format!("The phone helper sent {other:?} before its greeting.")),
        Ok(None) => Err("The phone helper closed the connection.".to_owned()),
        Err(error) => {
            Err(explain_tls(&error).unwrap_or_else(|| format!("The phone helper didn't answer: {error}")))
        }
    }
}

/// The Mac's speaker and microphone while a call is live.
struct LiveAudio {
    _speaker: OpenStream,
    _microphone: OpenStream,
    uplink: Uplink,
    buffer: Arc<Mutex<PlayoutBuffer>>,
    rate: Arc<AtomicU32>,
}

/// Turns the microphone into the 20 ms frames the phone plays into the call.
struct Uplink {
    to_link: Resampler,
    pending: Vec<f32>,
    silence: Vec<f32>,
}

impl Uplink {
    fn new(microphone_rate: u32) -> Self {
        Self {
            to_link: Resampler::new(microphone_rate, protocol::SAMPLE_RATE),
            pending: Vec::new(),
            silence: Vec::new(),
        }
    }

    /// Muted, the phone still gets frames, of silence, so its playback keeps
    /// its timing and the microphone comes back the moment it is unmuted.
    fn send(&mut self, link: &mut impl Write, chunk: &[f32], muted: bool) -> Result<(), String> {
        if muted {
            self.silence.clear();
            self.silence.resize(chunk.len(), 0.0);
            self.to_link.process(&self.silence, &mut self.pending);
        } else {
            self.to_link.process(chunk, &mut self.pending);
        }
        while self.pending.len() >= protocol::FRAME_SAMPLES {
            let pcm = protocol::f32_to_pcm16(&self.pending[..protocol::FRAME_SAMPLES]);
            self.pending.drain(..protocol::FRAME_SAMPLES);
            protocol::write_frame(link, protocol::UPLINK, &pcm)
                .map_err(|error| format!("The audio link broke: {error}"))?;
        }
        Ok(())
    }
}

impl LiveAudio {
    fn open(
        config: &SessionConfig,
        playback: &Playback,
        buffer_ms: u32,
        inputs: SyncSender<Input>,
        events: &Events,
    ) -> Result<Self, String> {
        let speaker_events = Arc::clone(events);
        let speaker = sound::open_speaker(config.speaker.as_deref(), Arc::clone(&playback.buffer), move |error| {
            speaker_events(SessionEvent::Warning { message: format!("Speaker problem: {error}") });
        })?;
        let mic_events = Arc::clone(events);
        let microphone = sound::open_microphone(
            config.microphone.as_deref(),
            move |samples| {
                // A full queue means the link is behind; dropping keeps the delay short.
                if inputs.try_send(Input::Microphone(samples.to_vec())).is_err() {
                    log::debug!("logName=micChunkDropped");
                }
            },
            move |error| mic_events(SessionEvent::Warning { message: format!("Microphone problem: {error}") }),
        )?;
        let per_ms = speaker.rate as usize / 1000;
        {
            let mut buffer = playback.buffer.lock().map_err(|_| "The playback buffer broke.".to_owned())?;
            buffer.clear();
            buffer.resize(per_ms * buffer_ms as usize, per_ms * buffer_ms as usize * 4);
        }
        playback.rate.store(speaker.rate, Ordering::SeqCst);
        Ok(Self {
            uplink: Uplink::new(microphone.rate),
            _speaker: speaker,
            _microphone: microphone,
            buffer: Arc::clone(&playback.buffer),
            rate: Arc::clone(&playback.rate),
        })
    }
}

impl Drop for LiveAudio {
    fn drop(&mut self) {
        self.rate.store(0, Ordering::SeqCst);
        if let Ok(mut buffer) = self.buffer.lock() {
            buffer.clear();
        }
    }
}

fn spawn_reader(
    mut link: Link,
    playback: &Playback,
    inputs: SyncSender<Input>,
    events: Events,
    stop: Arc<AtomicBool>,
) -> Result<JoinHandle<()>, String> {
    let buffer = Arc::clone(&playback.buffer);
    let rate = Arc::clone(&playback.rate);
    thread::Builder::new()
        .name("call-audio-downlink".into())
        .spawn(move || {
            let result = read_phone(&mut link, &buffer, &rate, &inputs, &events, &stop);
            if inputs.send(Input::PhoneGone(result)).is_err() {
                log::debug!("logName=audioReaderFinishedAfterSession");
            }
        })
        .map_err(|error| format!("Couldn't start the audio reader: {error}"))
}

fn read_phone(
    link: &mut Link,
    buffer: &Mutex<PlayoutBuffer>,
    rate: &AtomicU32,
    inputs: &SyncSender<Input>,
    events: &Events,
    stop: &AtomicBool,
) -> Result<(), String> {
    let mut speaker_rate = 0;
    let mut to_speaker = Resampler::new(protocol::SAMPLE_RATE, protocol::SAMPLE_RATE);
    let mut converted = Vec::new();
    let ended = |reason: String| if stop.load(Ordering::SeqCst) { Ok(()) } else { Err(reason) };
    loop {
        match protocol::read_frame(link) {
            Ok(Some(Frame::Downlink(pcm))) => {
                let current = rate.load(Ordering::SeqCst);
                if current == 0 {
                    continue;
                }
                if current != speaker_rate {
                    speaker_rate = current;
                    to_speaker = Resampler::new(protocol::SAMPLE_RATE, speaker_rate);
                }
                converted.clear();
                to_speaker.process(&protocol::pcm16_to_f32(&pcm), &mut converted);
                buffer
                    .lock()
                    .map_err(|_| "The playback buffer broke.".to_owned())?
                    .push(&converted);
            }
            Ok(Some(Frame::Call(live))) => {
                if inputs.send(Input::CallLive(live)).is_err() {
                    return Ok(());
                }
            }
            Ok(Some(Frame::Phone(text))) => match parse_call_report(&text) {
                Some(report) => events(SessionEvent::Calls(report)),
                None => log::debug!("logName=unreadableCallReport"),
            },
            Ok(Some(Frame::Error(message))) => events(SessionEvent::Warning { message: explain_phone_error(&message) }),
            Ok(Some(Frame::Status(status))) => match explain_phone_status(&status) {
                Some(message) => events(SessionEvent::Notice { message }),
                None => log::debug!("logName=helperStatus"),
            },
            Ok(Some(_)) => {}
            Ok(None) => return ended("The phone ended the audio link.".to_owned()),
            Err(error) => return ended(format!("The audio link broke: {error}")),
        }
    }
}

fn explain_phone_error(message: &str) -> String {
    if let Some(detail) = message.strip_prefix("uplink:") {
        format!("The caller can't hear the Mac: this phone won't take audio into calls ({}).", detail.trim())
    } else if let Some(detail) = message.strip_prefix("downlink:") {
        format!("The caller's voice can't be captured on this phone ({}).", detail.trim())
    } else if let Some(detail) = message.strip_prefix("mute:") {
        format!(
            "The phone's own microphone couldn't be muted, so the caller may hear it too ({}).",
            detail.trim()
        )
    } else if let Some(detail) = message.strip_prefix("sound:") {
        format!("The phone couldn't be silenced, so the call may also play on it ({}).", detail.trim())
    } else {
        format!("The phone helper reported: {message}")
    }
}

/// Progress from the helper worth showing in the log; other notes stay out.
fn explain_phone_status(status: &str) -> Option<String> {
    let uplink = status.strip_prefix("uplink:")?.trim();
    if let Some(code) = uplink.strip_prefix("dropped") {
        Some(format!(
            "The phone dropped the audio going into the call (error {}); PhoneBridge is reopening it.",
            code.trim()
        ))
    } else {
        uplink.strip_prefix("reopen failed").map(|reason| {
            format!(
                "PhoneBridge couldn't reopen the audio going into the call yet ({}); it keeps trying.",
                reason.trim()
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::paired::PairedPhone;
    use super::*;

    #[test]
    fn explains_helper_errors() {
        assert!(explain_phone_error("uplink: no telephony tx").contains("can't hear the Mac"));
        assert!(explain_phone_error("downlink: denied").contains("caller's voice"));
        assert!(explain_phone_error("mute: denied").contains("couldn't be muted"));
        assert!(explain_phone_error("sound: denied").contains("may also play on it"));
        assert!(explain_phone_error("other").contains("other"));
    }

    #[test]
    fn asks_the_helper_for_the_mutes_that_are_on() {
        let config = |mic, sound| SessionConfig {
            adb: Err(String::new()),
            paired: None,
            prefs: ConnectionPrefs::default(),
            microphone: None,
            speaker: None,
            mute_phone_mic: mic,
            mute_phone_sound: sound,
        };
        assert_eq!(config(true, true).helper_options(), " mute-mic mute-sound");
        assert_eq!(config(false, true).helper_options(), " mute-sound");
        assert_eq!(config(false, false).helper_options(), "");
    }

    /// 20 ms of a 440 Hz tone at the link's rate.
    fn tone_chunk(index: usize) -> Vec<f32> {
        (0..protocol::FRAME_SAMPLES)
            .map(|i| {
                let t = (index * protocol::FRAME_SAMPLES + i) as f32 / protocol::SAMPLE_RATE as f32;
                (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.5
            })
            .collect()
    }

    /// Splits what the uplink wrote into frames, checking each one's header.
    fn uplink_frames(written: &[u8]) -> Vec<Vec<i16>> {
        let frame_bytes = 3 + protocol::FRAME_SAMPLES * 2;
        assert_eq!(written.len() % frame_bytes, 0, "whole frames only");
        written
            .chunks(frame_bytes)
            .map(|frame| {
                assert_eq!(frame[0], protocol::UPLINK);
                assert_eq!(usize::from(u16::from_le_bytes([frame[1], frame[2]])), protocol::FRAME_SAMPLES * 2);
                frame[3..].chunks(2).map(|s| i16::from_le_bytes([s[0], s[1]])).collect()
            })
            .collect()
    }

    fn loudest(frame: &[i16]) -> i32 {
        frame.iter().map(|s| i32::from(*s).abs()).max().unwrap_or(0)
    }

    /// Sends `chunks` 20 ms chunks of tone and returns the frames written.
    fn send_tone(uplink: &mut Uplink, first: usize, chunks: usize, muted: bool) -> Vec<Vec<i16>> {
        let mut written = Vec::new();
        for index in first..first + chunks {
            uplink.send(&mut written, &tone_chunk(index), muted).unwrap();
        }
        uplink_frames(&written)
    }

    #[test]
    fn uplink_sends_the_microphone_in_whole_frames() {
        let mut uplink = Uplink::new(protocol::SAMPLE_RATE);
        let frames = send_tone(&mut uplink, 0, 10, false);
        assert!(frames.len() >= 9, "about one frame per chunk, got {}", frames.len());
        assert!(frames[2..].iter().all(|frame| loudest(frame) > 5_000), "the tone comes through");
    }

    #[test]
    fn muting_sends_silence_and_unmuting_brings_the_microphone_back() {
        let mut uplink = Uplink::new(protocol::SAMPLE_RATE);
        let before = send_tone(&mut uplink, 0, 10, false);
        assert!(before[2..].iter().all(|frame| loudest(frame) > 5_000));

        let muted = send_tone(&mut uplink, 10, 10, true);
        assert!(muted.len() >= 9, "frames keep flowing while muted");
        assert!(muted[2..].iter().all(|frame| loudest(frame) == 0), "nothing but silence");

        let after = send_tone(&mut uplink, 20, 10, false);
        assert!(after.len() >= 9);
        assert!(after[2..].iter().all(|frame| loudest(frame) > 5_000), "the microphone is back");
    }

    #[test]
    fn mute_and_unmute_can_repeat_within_a_call() {
        let mut uplink = Uplink::new(48_000);
        let mut chunk_index = 0;
        for round in 0..4 {
            let mic: Vec<f32> = (0..960).map(|i| ((i + chunk_index * 960) as f32 * 0.0577).sin() * 0.5).collect();
            let mut written = Vec::new();
            for _ in 0..10 {
                uplink.send(&mut written, &mic, round % 2 == 1).unwrap();
                chunk_index += 1;
            }
            let frames = uplink_frames(&written);
            assert!(frames.len() >= 9, "round {round}: frames keep flowing");
            let last = loudest(frames.last().unwrap());
            if round % 2 == 1 {
                assert_eq!(last, 0, "round {round} is muted");
            } else {
                assert!(last > 5_000, "round {round} carries the microphone");
            }
        }
    }

    #[test]
    fn explains_helper_status_notes() {
        assert!(explain_phone_status("uplink: dropped -6").unwrap().contains("error -6"));
        assert!(explain_phone_status("uplink: reopen failed busy").unwrap().contains("keeps trying"));
        assert_eq!(explain_phone_status("progress: fine"), None);
    }

    fn idle_session() -> (Session, mpsc::Receiver<PhoneCommand>) {
        let (commands, pending) = mpsc::channel();
        let session = Session {
            stop: Arc::new(AtomicBool::new(true)),
            muted: Arc::new(AtomicBool::new(false)),
            commands,
            thread: None,
        };
        (session, pending)
    }

    #[test]
    fn a_paired_phone_needs_no_adb_but_only_automatic_uses_it() {
        let phone = PairedPhone { name: "Test phone".into(), fingerprint: "A".repeat(52) };
        let paired = PairedLink { phone, key_file: "/nonexistent/phonebridge/key.pem".into() };
        let fails = |mode| {
            let config = SessionConfig {
                adb: Err("no adb".into()),
                paired: Some(paired.clone()),
                prefs: ConnectionPrefs { mode, ..ConnectionPrefs::default() },
                microphone: None,
                speaker: None,
                mute_phone_mic: false,
                mute_phone_sound: false,
            };
            open_link(&config, &AtomicBool::new(false), &collecting_events().0).err().unwrap()
        };
        assert!(fails(ConnectionMode::Automatic).contains("this Mac's key"), "the paired phone's problem is shown");
        assert_eq!(fails(ConnectionMode::Usb), "no adb");
    }

    fn collecting_events() -> (Events, Arc<Mutex<Vec<SessionEvent>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        (Arc::new(move |event| sink.lock().unwrap().push(event)), seen)
    }

    #[test]
    fn mute_flag_is_shared_with_the_session_thread() {
        let (session, _pending) = idle_session();
        let seen_by_thread = Arc::clone(&session.muted);
        session.set_muted(true);
        assert!(session.is_muted());
        assert!(seen_by_thread.load(Ordering::SeqCst));
    }

    #[test]
    fn call_commands_reach_the_phone_as_frames() {
        let (session, pending) = idle_session();
        session.send(PhoneCommand::Dial("+919812345678".into())).unwrap();
        session.send(PhoneCommand::Dial("12; end".into())).unwrap();
        session.send(PhoneCommand::Answer).unwrap();
        let (events, seen) = collecting_events();
        let mut written = Vec::new();
        send_commands(&mut written, &pending, &events).unwrap();

        let mut frames = Vec::new();
        let mut reader = written.as_slice();
        while let Some(frame) = protocol::read_frame(&mut reader).unwrap() {
            frames.push(frame);
        }
        assert_eq!(frames, vec![
            Frame::Other(protocol::COMMAND, b"dial +919812345678".to_vec()),
            Frame::Other(protocol::COMMAND, b"answer".to_vec()),
        ]);
        let text = String::from_utf8_lossy(&written);
        assert!(text.contains("dial +919812345678") && text.contains("answer"));
        assert!(!text.contains("12; end"), "an undialable number never reaches the phone");
        assert!(matches!(seen.lock().unwrap().as_slice(), [SessionEvent::Warning { .. }]));
    }

    #[test]
    fn commands_fail_once_the_session_has_ended() {
        let (session, pending) = idle_session();
        drop(pending);
        assert!(session.send(PhoneCommand::End).unwrap_err().contains("closed"));
    }

    #[test]
    fn helper_greeting_is_checked_on_connect() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let phone = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            protocol::write_frame(&mut socket, protocol::HELLO, b"PhoneBridge 1 16000 20").unwrap();
            let mut frame = [0u8; 3];
            std::io::Read::read_exact(&mut socket, &mut frame).unwrap();
            frame
        });
        let mut link = connect(port).unwrap();
        protocol::write_frame(&mut link, protocol::QUIT, &[]).unwrap();
        assert_eq!(phone.join().unwrap(), [protocol::QUIT, 0, 0]);
    }

    #[test]
    fn wrong_greeting_is_refused() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let phone = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            protocol::write_frame(&mut socket, protocol::HELLO, b"PhoneBridge 9 8000 10").unwrap();
        });
        assert!(connect(port).unwrap_err().contains("different protocol"));
        phone.join().unwrap();
    }

    #[test]
    fn reader_forwards_call_state_and_ends_with_the_phone() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let phone = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            protocol::write_frame(&mut socket, protocol::PHONE, b"setup=incoming active=0 held=0 number=+919812345678")
                .unwrap();
            protocol::write_frame(&mut socket, protocol::CALL, b"1").unwrap();
            protocol::write_frame(&mut socket, protocol::DOWNLINK, &[0u8; 640]).unwrap();
            protocol::write_frame(&mut socket, protocol::PHONE, b"not a report").unwrap();
            protocol::write_frame(&mut socket, protocol::CALL, b"0").unwrap();
        });
        let link = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let playback = Playback {
            buffer: Arc::new(Mutex::new(PlayoutBuffer::new(480, 4_800))),
            rate: Arc::new(AtomicU32::new(48_000)),
        };
        let (inputs, received) = mpsc::sync_channel(8);
        let (events, seen_events) = collecting_events();
        let reader = spawn_reader(Link::Adb(link), &playback, inputs, events, Arc::new(AtomicBool::new(false))).unwrap();
        phone.join().unwrap();
        let mut seen = Vec::new();
        while let Ok(input) = received.recv_timeout(Duration::from_secs(2)) {
            match input {
                Input::CallLive(live) => seen.push(format!("call {live}")),
                Input::PhoneGone(result) => {
                    seen.push(format!("gone {}", result.is_err()));
                    break;
                }
                Input::Microphone(_) => {}
            }
        }
        reader.join().unwrap();
        assert_eq!(seen, ["call true", "call false", "gone true"]);
        let reports: Vec<CallReport> = seen_events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|event| match event {
                SessionEvent::Calls(report) => Some(report.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(reports.len(), 1, "the unreadable report is dropped");
        assert_eq!(reports[0].number.as_deref(), Some("+919812345678"));
        // 20 ms at 16 kHz becomes about 20 ms at 48 kHz once the filter has filled.
        assert!(playback.buffer.lock().unwrap().len() > 0);
    }
}
