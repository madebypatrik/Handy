use std::collections::VecDeque;
use std::sync::{mpsc, Arc};

use handy_recorder::{AudioChunk, Sink};

use crate::audio_toolkit::{
    audio::AudioVisualiser,
    constants,
    vad::{VadFrame, VoiceActivityDetector},
};

/// How 16 kHz mono frames should be filtered for one recording session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VadPolicy {
    /// Bypass VAD and forward every frame.
    Disabled,
    /// Current offline-tuned VAD profile.
    Offline,
    /// VAD profile with a longer post-speech tail for streaming-capable models.
    Streaming,
}

/// A single VAD engine plus the two hangover-tail lengths its smoothing wrapper
/// should use. The offline and streaming policies are never active
/// concurrently, so one detector is reconfigured per recording rather than
/// kept as two resident engines.
pub struct CaptureVad {
    detector: Box<dyn VoiceActivityDetector>,
    offline_hangover_frames: usize,
    streaming_hangover_frames: usize,
}

impl CaptureVad {
    pub fn new(
        detector: Box<dyn VoiceActivityDetector>,
        offline_hangover_frames: usize,
        streaming_hangover_frames: usize,
    ) -> Self {
        assert!(
            detector.frame_samples() > 0,
            "VAD frame size must be non-zero"
        );
        Self {
            detector,
            offline_hangover_frames,
            streaming_hangover_frames,
        }
    }

    /// Samples per detector frame; the recorder delivers chunks of this size.
    pub fn frame_samples(&self) -> usize {
        self.detector.frame_samples()
    }

    /// Post-speech hangover tail (in detector frames) for the given policy.
    /// `Disabled` never reaches the detector, so it maps to the offline value.
    fn hangover_for(&self, policy: VadPolicy) -> usize {
        match policy {
            VadPolicy::Streaming => self.streaming_hangover_frames,
            VadPolicy::Offline | VadPolicy::Disabled => self.offline_hangover_frames,
        }
    }
}

/// Receives spectrum levels for the recording overlay.
pub type LevelCallback = Arc<dyn Fn(Vec<f32>) + Send + Sync + 'static>;
/// Receives each 16 kHz mono frame that passes the recording's VAD policy, in
/// order. Used to feed live streaming transcription as audio arrives.
pub type AudioFrameCallback = Arc<dyn Fn(&[f32]) + Send + Sync + 'static>;

/// What hands-free listening learns from one microphone chunk.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MicActivity {
    /// The chunk was exactly zero, or quieter than any room
    /// ([`MUTED_PEAK`]): a hardware-muted microphone.
    pub muted: bool,
    /// Loudest sample in the chunk, for diagnostics.
    pub peak: f32,
    /// The detector (or, with VAD off, a loudness gate) heard speech.
    pub speech: bool,
}

/// Receives a [`MicActivity`] for every chunk, on the recorder's delivery thread.
pub type ActivityCallback = Arc<dyn Fn(MicActivity) + Send + Sync + 'static>;

/// How much audio a standby sink keeps, so a recording started by speech
/// still has the words that started it.
pub const STANDBY_PREROLL_SAMPLES: usize = constants::WHISPER_SAMPLE_RATE as usize * 2;

/// Peak below which a chunk counts as a muted microphone (about -80 dBFS).
/// Some microphones send faint dither instead of exact zeros when muted,
/// while even a quiet room stays well above this.
pub const MUTED_PEAK: f32 = 1.0e-4;

/// RMS above which a chunk counts as speech when VAD is disabled.
const LOUDNESS_SPEECH_RMS: f32 = 0.015;

/// What a finished recording hands back.
pub struct CapturedAudio {
    /// 16 kHz mono samples that passed the VAD policy.
    pub samples: Vec<f32>,
    /// Every sample received (pre-VAD) was exactly zero, e.g. a muted mic.
    /// False when no audio arrived at all.
    pub input_silent: bool,
    /// The detector the recording borrowed, for the next one.
    pub vad: CaptureVad,
}

/// One recording's consumer of 16 kHz mono audio from handy-recorder. Runs on
/// the recorder's delivery thread, never the real-time audio thread, so it
/// can run VAD inline. Chunks are exactly one VAD frame long.
pub struct CaptureSink {
    vad: CaptureVad,
    policy: VadPolicy,
    visualizer: AudioVisualiser,
    on_levels: LevelCallback,
    on_audio: AudioFrameCallback,
    /// Signalled on the first chunk: the device is delivering audio. Silence
    /// counts; readiness is not speech.
    ready: Option<mpsc::Sender<()>>,
    samples: Vec<f32>,
    heard_sound: bool,
    /// Hands-free listener, told about every chunk.
    on_activity: Option<ActivityCallback>,
    /// Standby: listen for hands-free, keep only the last few seconds.
    standby: bool,
    preroll: VecDeque<f32>,
    /// Audio a standby sink heard just before this recording, fed in first.
    pending_preroll: Vec<f32>,
}

/// Spectrum window at 16 kHz: 32 ms, near the overlay's ~30 Hz refresh.
const VISUALIZER_WINDOW: usize = 512;
const VISUALIZER_BUCKETS: usize = 16;

impl CaptureSink {
    /// A sink for one recording. Resets the detector and applies the policy's
    /// hangover tail, so no state carries over from the previous recording.
    pub fn new(
        mut vad: CaptureVad,
        policy: VadPolicy,
        on_levels: LevelCallback,
        on_audio: AudioFrameCallback,
        ready: mpsc::Sender<()>,
    ) -> Self {
        if policy != VadPolicy::Disabled {
            let hangover = vad.hangover_for(policy);
            vad.detector.set_hangover_frames(hangover);
            vad.detector.reset();
        }
        Self {
            vad,
            policy,
            visualizer: AudioVisualiser::new(
                constants::WHISPER_SAMPLE_RATE,
                VISUALIZER_WINDOW,
                VISUALIZER_BUCKETS,
                400.0,
                4000.0,
            ),
            on_levels,
            on_audio,
            ready: Some(ready),
            samples: Vec::new(),
            heard_sound: false,
            on_activity: None,
            standby: false,
            preroll: VecDeque::new(),
            pending_preroll: Vec::new(),
        }
    }

    /// Reports every chunk's [`MicActivity`] to `on_activity`.
    pub fn with_activity(mut self, on_activity: ActivityCallback) -> Self {
        self.on_activity = Some(on_activity);
        self
    }

    /// A standby sink: it only listens for hands-free and keeps the last
    /// [`STANDBY_PREROLL_SAMPLES`] of raw audio; it records nothing.
    pub fn into_standby(mut self) -> Self {
        self.standby = true;
        self
    }

    /// Audio heard just before this recording started, processed before the
    /// first live chunk.
    pub fn with_preroll(mut self, mut preroll: Vec<f32>) -> Self {
        // Whole detector frames only: drop the oldest partial frame.
        let partial = preroll.len() % self.vad.frame_samples();
        preroll.drain(..partial);
        self.pending_preroll = preroll;
        self
    }

    /// The detector and the raw audio a standby sink kept.
    pub fn finish_standby(self) -> (CaptureVad, Vec<f32>) {
        (self.vad, self.preroll.into_iter().collect())
    }

    /// The detector, from a sink that never recorded (its start failed).
    pub fn into_vad(self) -> CaptureVad {
        self.vad
    }

    /// Hands back the recording and the detector. Logs what VAD still held
    /// back when the recording stopped.
    pub fn finish(self) -> CapturedAudio {
        // Diagnostic for audio still withheld when capture stopped; it is not
        // conclusive in either direction.
        if self.policy != VadPolicy::Disabled {
            if let Some(report) = self.vad.detector.tail_report() {
                log::debug!(
                    "VAD at stop: withheld tail {} frames (~{}ms, {} voiced), in_speech={}, onset_counter={}, hangover_counter={}",
                    report.withheld_frames,
                    report.withheld_frames * self.vad.frame_samples() * 1000
                        / constants::WHISPER_SAMPLE_RATE as usize,
                    report.withheld_voiced_frames,
                    report.in_speech,
                    report.onset_counter,
                    report.hangover_counter
                );
            }
        }
        CapturedAudio {
            samples: self.samples,
            // `ready` is spent on the first chunk, so `None` means audio came.
            input_silent: self.ready.is_none() && !self.heard_sound,
            vad: self.vad,
        }
    }

    fn emit(samples: &mut Vec<f32>, on_audio: &AudioFrameCallback, frame: &[f32]) {
        samples.extend_from_slice(frame);
        on_audio(frame);
    }
}

impl CaptureSink {
    fn report(&self, muted: bool, speech: bool, peak: f32) {
        if let Some(on_activity) = &self.on_activity {
            on_activity(MicActivity {
                muted,
                peak,
                speech,
            });
        }
    }

    /// Runs one whole detector frame through the policy; true if it was speech.
    fn process_frame(&mut self, frame: &[f32], valid: usize) -> bool {
        if self.policy == VadPolicy::Disabled {
            let real = &frame[..valid];
            if !self.standby {
                Self::emit(&mut self.samples, &self.on_audio, real);
            }
            return rms(real) > LOUDNESS_SPEECH_RMS;
        }

        // The detector needs whole frames, so the final chunk goes in with its
        // zero padding; at most one frame of silence reaches the recording.
        match self
            .vad
            .detector
            .push_frame(frame)
            .unwrap_or(VadFrame::Speech(frame))
        {
            VadFrame::Speech(speech) => {
                if !self.standby {
                    Self::emit(&mut self.samples, &self.on_audio, speech);
                }
                true
            }
            VadFrame::Noise => false,
        }
    }

    /// Feeds the standby audio through the detector before the first live
    /// chunk, so the words that woke hands-free are in the recording.
    fn drain_preroll(&mut self) {
        if self.pending_preroll.is_empty() {
            return;
        }
        let preroll = std::mem::take(&mut self.pending_preroll);
        let frame_samples = self.vad.frame_samples();
        for frame in preroll.chunks_exact(frame_samples) {
            self.process_frame(frame, frame_samples);
        }
    }
}

fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}

impl Sink for CaptureSink {
    fn process_chunk(&mut self, chunk: AudioChunk<'_>) {
        if let Some(ready) = self.ready.take() {
            let _ = ready.send(());
        }
        let digital_silence = chunk.is_digital_silence();
        if !self.heard_sound && !digital_silence {
            self.heard_sound = true;
        }

        // Mono by construction: the recorder mixes down or picks one channel.
        let real = &chunk.samples[..chunk.valid_frames];
        if self.standby {
            self.preroll.extend(real.iter().copied());
            let excess = self.preroll.len().saturating_sub(STANDBY_PREROLL_SAMPLES);
            self.preroll.drain(..excess);
        } else {
            self.drain_preroll();
            if let Some(levels) = self.visualizer.feed(real) {
                (self.on_levels)(levels);
            }
        }

        let peak = real.iter().fold(0.0f32, |max, s| max.max(s.abs()));
        let muted = digital_silence || peak < MUTED_PEAK;
        let speech = self.process_frame(chunk.samples, chunk.valid_frames);
        // An empty chunk carries no evidence of a mute press.
        if chunk.valid_frames > 0 {
            self.report(muted, speech && !muted, peak);
        }
    }
}

#[cfg(test)]
mod tests;
