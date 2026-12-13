//! Hands-free dictation: listen all the time, start recording when speech
//! starts or the microphone is unmuted, and send when the user presses the
//! microphone's own mute button or, optionally, goes quiet.
//!
//! A hardware-muted microphone delivers exact zeros or faint dither far below
//! any room's noise, which is how a mute press is seen (see `MUTED_PEAK`). The
//! listener drives the same toggle as the `--toggle-transcription` flag, so
//! recording, transcription and paste are unchanged.

use crate::audio_toolkit::audio::MicActivity;
use crate::managers::audio::AudioRecordingManager;
use crate::settings::{get_settings, AppSettings};
use crate::signal_handle::send_transcription_input;
use log::{debug, info, trace, warn};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

const TICK: Duration = Duration::from_millis(100);
const SETTINGS_REFRESH: Duration = Duration::from_millis(500);
/// Zero audio this long counts as the microphone being muted.
const MUTE_AFTER: Duration = Duration::from_millis(100);
/// Quiet time after a send, so the feedback sound or the tail of the last
/// sentence doesn't start a new recording.
const AFTER_SEND_COOLDOWN: Duration = Duration::from_millis(1500);
/// How long a requested start may take (the previous take may still be
/// transcribing).
const START_TIMEOUT: Duration = Duration::from_secs(10);
const STANDBY_RETRY: Duration = Duration::from_secs(5);
/// A recording this young ignores a mute press.
const MIN_RECORDING: Duration = Duration::from_millis(400);

const BINDING: &str = "transcribe";
const SOURCE: &str = "handsfree";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Config {
    enabled: bool,
    silence: Option<Duration>,
}

impl Config {
    fn from_settings(settings: &AppSettings) -> Self {
        let (min, max) = crate::settings::HANDSFREE_SILENCE_SECS.into_inner();
        Self {
            enabled: settings.handsfree_enabled,
            silence: settings.handsfree_silence_enabled.then(|| {
                Duration::from_secs(settings.handsfree_silence_secs.clamp(min, max) as u64)
            }),
        }
    }
}

/// Mute edges seen in one chunk.
#[derive(Default, Debug, PartialEq, Eq)]
struct MuteEdges {
    muted: bool,
    /// How long the microphone had been muted.
    unmuted: Option<Duration>,
}

/// Turns muted chunks into mute and unmute presses.
#[derive(Default)]
///
/// A mute counts only after the microphone has delivered real sound, so the
/// silent first chunks of a freshly opened stream are not a mute press.
struct MuteTracker {
    zero_since: Option<Instant>,
    muted_since: Option<Instant>,
    heard_sound: bool,
}

impl MuteTracker {
    fn feed(&mut self, muted: bool, now: Instant) -> MuteEdges {
        let mut edges = MuteEdges::default();
        if muted {
            let since = *self.zero_since.get_or_insert(now);
            if self.heard_sound
                && self.muted_since.is_none()
                && now.duration_since(since) >= MUTE_AFTER
            {
                self.muted_since = Some(since);
                edges.muted = true;
            }
        } else {
            self.heard_sound = true;
            self.zero_since = None;
            if let Some(since) = self.muted_since.take() {
                edges.unmuted = Some(now.duration_since(since));
            }
        }
        edges
    }

    fn is_muted(&self) -> bool {
        self.muted_since.is_some()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    /// A start was requested; waiting for the recording to begin.
    Starting {
        at: Instant,
    },
    Recording {
        started: Instant,
        last_voice: Instant,
    },
}

#[derive(Debug, PartialEq, Eq)]
enum Decision {
    None,
    Start,
    Send,
}

/// The hands-free state machine, without the app around it.
struct Listener {
    phase: Phase,
    mute: MuteTracker,
    last_send: Option<Instant>,
}

impl Listener {
    fn new() -> Self {
        Self {
            phase: Phase::Idle,
            mute: MuteTracker::default(),
            last_send: None,
        }
    }

    fn reset(&mut self) {
        *self = Self::new();
    }

    fn cooling_down(&self, now: Instant) -> bool {
        self.last_send
            .is_some_and(|at| now.duration_since(at) < AFTER_SEND_COOLDOWN)
    }

    /// One step: `activity` is the chunk that arrived (none on a timer tick),
    /// `recording` whether Handy is recording right now.
    fn step(
        &mut self,
        config: &Config,
        activity: Option<MicActivity>,
        recording: bool,
        now: Instant,
    ) -> Decision {
        let edges = activity
            .map(|a| self.mute.feed(a.muted, now))
            .unwrap_or_default();
        let speech = activity.is_some_and(|a| a.speech);

        match self.phase {
            Phase::Idle => {
                if recording {
                    // Started by the shortcut: hands-free still ends it.
                    self.phase = Phase::Recording {
                        started: now,
                        last_voice: now,
                    };
                    return Decision::None;
                }
                if self.cooling_down(now) {
                    return Decision::None;
                }
                if (speech && !self.mute.is_muted()) || edges.unmuted.is_some() {
                    self.phase = Phase::Starting { at: now };
                    return Decision::Start;
                }
                Decision::None
            }
            Phase::Starting { at } => {
                if recording {
                    self.phase = Phase::Recording {
                        started: now,
                        last_voice: now,
                    };
                } else if now.duration_since(at) > START_TIMEOUT {
                    self.phase = Phase::Idle;
                    self.last_send = Some(now);
                }
                Decision::None
            }
            Phase::Recording {
                started,
                mut last_voice,
            } => {
                if !recording {
                    // Stopped some other way (shortcut, cancel).
                    self.phase = Phase::Idle;
                    self.last_send = Some(now);
                    return Decision::None;
                }
                // A muted microphone is a pause: it doesn't count as quiet.
                if speech || self.mute.is_muted() {
                    last_voice = now;
                }
                self.phase = Phase::Recording {
                    started,
                    last_voice,
                };

                let by_mute = edges.muted && now.duration_since(started) >= MIN_RECORDING;
                let by_silence = config
                    .silence
                    .is_some_and(|quiet| now.duration_since(last_voice) >= quiet);
                if by_mute || by_silence {
                    debug!(
                        "Hands-free send ({})",
                        if by_mute { "mute button" } else { "silence" }
                    );
                    self.phase = Phase::Idle;
                    self.last_send = Some(now);
                    return Decision::Send;
                }
                Decision::None
            }
        }
    }
}

/// Logs the microphone's level once a second (trace), so the mute
/// threshold can be checked against a real microphone.
struct LevelLog {
    since: Instant,
    min_peak: f32,
    max_peak: f32,
    muted: usize,
    chunks: usize,
}

impl LevelLog {
    fn new() -> Self {
        Self {
            since: Instant::now(),
            min_peak: f32::MAX,
            max_peak: 0.0,
            muted: 0,
            chunks: 0,
        }
    }

    fn feed(&mut self, activity: MicActivity, now: Instant) {
        self.min_peak = self.min_peak.min(activity.peak);
        self.max_peak = self.max_peak.max(activity.peak);
        self.chunks += 1;
        if activity.muted {
            self.muted += 1;
        }
        if now.duration_since(self.since) >= Duration::from_secs(1) {
            let db = |v: f32| 20.0 * v.max(1.0e-9).log10();
            trace!(
                "Hands-free level: peak {:.1}..{:.1} dBFS, muted {}/{} chunks",
                db(self.min_peak),
                db(self.max_peak),
                self.muted,
                self.chunks
            );
            *self = Self::new();
            self.since = now;
        }
    }
}

/// Starts the hands-free listener thread. It idles until the setting is on.
pub fn start(app: &AppHandle) {
    let Some(rm) = app.try_state::<Arc<AudioRecordingManager>>() else {
        warn!("Hands-free not started: no audio manager");
        return;
    };
    let rm = Arc::clone(rm.inner());
    let (tx, rx) = mpsc::channel::<MicActivity>();
    rm.set_activity_listener(Some(tx));
    let app = app.clone();

    thread::spawn(move || {
        let mut config = Config::from_settings(&get_settings(&app));
        let mut config_read = Instant::now();
        let mut listener = Listener::new();
        let mut standby_tried: Option<Instant> = None;
        let mut levels = LevelLog::new();

        loop {
            let activity = match rx.recv_timeout(TICK) {
                Ok(activity) => Some(activity),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            let now = Instant::now();

            if now.duration_since(config_read) >= SETTINGS_REFRESH {
                let fresh = Config::from_settings(&get_settings(&app));
                if fresh != config {
                    info!("Hands-free settings: {fresh:?}");
                    if !fresh.enabled {
                        listener.reset();
                        rm.stop_standby();
                    }
                    standby_tried = None;
                    config = fresh;
                }
                config_read = now;
            }
            if !config.enabled {
                continue;
            }

            if let Some(a) = activity {
                levels.feed(a, now);
            }

            let recording = rm.is_recording();
            let was_starting = matches!(listener.phase, Phase::Starting { .. });
            match listener.step(&config, activity, recording, now) {
                Decision::Start => {
                    info!("Hands-free: speech heard, starting a recording");
                    rm.request_standby_preroll();
                    send_transcription_input(&app, BINDING, SOURCE);
                }
                Decision::Send => {
                    info!("Hands-free: sending the recording");
                    send_transcription_input(&app, BINDING, SOURCE);
                }
                Decision::None => {}
            }

            if was_starting && listener.phase == Phase::Idle {
                warn!("Hands-free: the recording did not start");
                rm.clear_standby_preroll();
            }

            // Keep listening between recordings.
            if listener.phase == Phase::Idle
                && !recording
                && !listener.cooling_down(now)
                && !rm.is_standby_active()
                && standby_tried.is_none_or(|at| now.duration_since(at) >= STANDBY_RETRY)
            {
                standby_tried = Some(now);
                if let Err(e) = rm.start_standby() {
                    warn!("Hands-free listening could not start: {e}");
                }
            }
        }
        debug!("Hands-free listener exited");
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(silence_secs: Option<u64>) -> Config {
        Config {
            enabled: true,
            silence: silence_secs.map(Duration::from_secs),
        }
    }

    fn voice(speech: bool) -> Option<MicActivity> {
        Some(MicActivity {
            muted: false,
            peak: 0.1,
            speech,
        })
    }

    fn zeros() -> Option<MicActivity> {
        Some(MicActivity {
            muted: true,
            peak: 0.0,
            speech: false,
        })
    }

    fn ms(base: Instant, ms: u64) -> Instant {
        base + Duration::from_millis(ms)
    }

    /// A listener that has started and is recording at `t0`.
    fn recording(config: &Config, t0: Instant) -> Listener {
        let mut l = Listener::new();
        assert_eq!(l.step(config, voice(true), false, t0), Decision::Start);
        assert_eq!(l.step(config, voice(true), true, t0), Decision::None);
        l
    }

    #[test]
    fn speech_starts_and_silence_sends() {
        let c = config(Some(3));
        let t0 = Instant::now();
        let mut l = recording(&c, t0);
        assert_eq!(l.step(&c, voice(false), true, ms(t0, 2900)), Decision::None);
        assert_eq!(l.step(&c, voice(false), true, ms(t0, 3000)), Decision::Send);
    }

    #[test]
    fn speech_resets_the_silence_timer() {
        let c = config(Some(3));
        let t0 = Instant::now();
        let mut l = recording(&c, t0);
        assert_eq!(l.step(&c, voice(true), true, ms(t0, 2500)), Decision::None);
        assert_eq!(l.step(&c, voice(false), true, ms(t0, 5000)), Decision::None);
        assert_eq!(l.step(&c, voice(false), true, ms(t0, 5500)), Decision::Send);
    }

    #[test]
    fn mute_sends_before_the_silence_timer_runs_out() {
        let c = config(Some(30));
        let t0 = Instant::now();
        let mut l = recording(&c, t0);
        assert_eq!(l.step(&c, zeros(), true, ms(t0, 2000)), Decision::None);
        assert_eq!(l.step(&c, zeros(), true, ms(t0, 2100)), Decision::Send);
    }

    #[test]
    fn a_new_stream_starting_silent_is_not_an_unmute() {
        let c = config(None);
        let t0 = Instant::now();
        let mut l = Listener::new();
        assert_eq!(l.step(&c, zeros(), false, t0), Decision::None);
        assert_eq!(l.step(&c, zeros(), false, ms(t0, 500)), Decision::None);
        assert_eq!(l.step(&c, voice(false), false, ms(t0, 600)), Decision::None);
    }

    #[test]
    fn toggle_unmute_starts_and_mute_sends() {
        let c = config(None);
        let t0 = Instant::now();
        let mut l = Listener::new();
        assert_eq!(l.step(&c, voice(false), false, t0), Decision::None);
        assert_eq!(l.step(&c, zeros(), false, ms(t0, 100)), Decision::None);
        assert_eq!(l.step(&c, zeros(), false, ms(t0, 300)), Decision::None);
        assert_eq!(
            l.step(&c, voice(false), false, ms(t0, 5000)),
            Decision::Start
        );
        assert_eq!(l.step(&c, voice(false), true, ms(t0, 5100)), Decision::None);
        assert_eq!(l.step(&c, zeros(), true, ms(t0, 9000)), Decision::None);
        assert_eq!(l.step(&c, zeros(), true, ms(t0, 9100)), Decision::Send);
    }

    #[test]
    fn no_new_start_right_after_a_send() {
        let c = config(Some(3));
        let t0 = Instant::now();
        let mut l = recording(&c, t0);
        assert_eq!(l.step(&c, voice(false), true, ms(t0, 3000)), Decision::Send);
        assert_eq!(l.step(&c, voice(true), false, ms(t0, 3500)), Decision::None);
        assert_eq!(
            l.step(&c, voice(true), false, ms(t0, 4600)),
            Decision::Start
        );
    }

    #[test]
    fn a_shortcut_recording_is_ended_by_silence_too() {
        let c = config(Some(3));
        let t0 = Instant::now();
        let mut l = Listener::new();
        assert_eq!(l.step(&c, voice(false), true, t0), Decision::None);
        assert_eq!(l.step(&c, voice(false), true, ms(t0, 3000)), Decision::Send);
    }
}
