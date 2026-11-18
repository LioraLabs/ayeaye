//! One dictation, from a clip of audio to the words to type.
//!
//! This is the file that wires the milestone's three halves of voice together:
//! `crate::audio` decodes, `crate::swap` transcribes and rewrites, and
//! `ayeaye_core::dictation` says what any of it came to. Nothing here decides
//! anything a test would have to start a model to observe — the two model steps
//! arrive as traits, for the same reason they did when the models were in this
//! process.
//!
//! The order is the design. The energy gate comes before transcription because
//! transcription is a round trip and a model's time and silence is knowable for
//! free; the stock-answer check comes after it because a cough clears the gate
//! and still transcribes to "thank you"; and cleanup comes last because it is
//! the one step that can make things worse, and the words the speaker said are
//! the floor under it.
//!
//! **No residency here any more.** Loading, unloading and letting go of an idle
//! model is what `llama-swap` is for, and it does it better than a sweeper in
//! this process could: it can see every model on the machine, including the ones
//! ayeaye is not asking for.

use std::future::Future;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ayeaye_core::Pcm16kMono;
use ayeaye_core::cleanup::{Cleaned, Policy, settle, worth_cleaning};
use ayeaye_core::dictation::{self, Capability, Outcome, is_hallucination};
use ayeaye_core::model::settings::ModelSettings;

use crate::audio;
use crate::swap::Swap;

/// Something that can turn audio into words.
///
/// `impl Future + Send` rather than `async fn`, because these are awaited inside
/// axum handlers and a bare `async fn` in a trait promises nothing about the
/// future being sendable — which shows up as an unspellable error at the
/// handler, a long way from here.
pub trait Speech {
    /// Transcribe with the named model, or say why not.
    fn transcribe(
        &self,
        model: &str,
        audio: &Pcm16kMono,
    ) -> impl Future<Output = Result<String, String>> + Send;
}

/// Something that can tidy a transcription up.
pub trait Cleanup {
    /// Clean up, and **never fail**: the words the speaker said are the floor.
    fn clean(
        &self,
        model: &str,
        raw: &str,
        names: &str,
        policy: &Policy,
    ) -> impl Future<Output = Cleaned> + Send;
}

/// Something that can say which models are there to be asked for.
pub trait Lists {
    /// Every model the backend will serve, or why it could not be asked.
    fn available(&self) -> impl Future<Output = Result<Vec<String>, String>> + Send;
}

impl Speech for Swap {
    async fn transcribe(&self, model: &str, audio: &Pcm16kMono) -> Result<String, String> {
        Swap::transcribe(self, model, audio)
            .await
            .map_err(|why| why.to_string())
    }
}

impl Cleanup for Swap {
    /// **This cannot fail.** An unreachable proxy, a model that will not load, a
    /// reply that is not a rewrite — every one of them arrives at the same
    /// place, which is the text the speaker said.
    ///
    /// The one thing it does before reaching for the network is ask whether
    /// there is anything to clean: a blank transcription is a round trip to be
    /// told what `settle` already knows.
    async fn clean(&self, model: &str, raw: &str, names: &str, policy: &Policy) -> Cleaned {
        if !worth_cleaning(raw) {
            return settle(policy, raw, None);
        }
        // The system turn, not a rendered chat template. Which template these
        // weights were trained with is the server's business now, and it is the
        // one that loaded them.
        let system = policy.system_with(names);
        let candidate = Swap::complete(
            self,
            model,
            &system,
            raw,
            policy.max_new_tokens,
            crate::swap::COMPLETE_LIMIT,
        )
        .await
        .inspect_err(|why| eprintln!("ayeaye: the cleanup model said nothing usable: {why}"))
        .ok()
        .map(|(text, _)| text);
        settle(policy, raw, candidate.as_deref())
    }
}

impl Lists for Swap {
    async fn available(&self) -> Result<Vec<String>, String> {
        Swap::models(self).await.map_err(|why| why.to_string())
    }
}

/// Turn one clip of audio into what should be typed.
///
/// `cleanup` is an `Option` rather than a second implementation to stand in for
/// the empty case: a machine with no cleanup model configured dictates the words
/// the speaker said, and `settle` already says so in one place.
pub async fn hear<B: Speech + Cleanup>(
    backend: &B,
    speech: &str,
    cleanup: Option<&str>,
    audio: &Pcm16kMono,
    names: &str,
    policy: &Policy,
) -> Outcome {
    // Measured once. `is_silence` walks every sample again to answer the same
    // question, and a clip is up to two minutes at sixteen kilohertz.
    let rms = audio.rms();
    let seconds = audio.duration_secs();

    if ayeaye_core::audio::is_silence(rms) {
        return Outcome::Silence { rms, seconds };
    }

    let raw = match backend.transcribe(speech, audio).await {
        Ok(raw) => raw,
        // Not `Empty`. "I could not listen" and "you said nothing" are opposite
        // answers, and answering the first as the second sends somebody looking
        // at their microphone for a proxy that never answered.
        Err(why) => return Outcome::Unavailable(why),
    };
    // The backstop: a door or a cough clears the energy gate and still
    // transcribes to one of a speech model's stock answers to silence, and
    // typing that into a terminal is worse than typing nothing.
    if raw.trim().is_empty() || is_hallucination(&raw) {
        return Outcome::Empty { rms, seconds };
    }

    let cleaned = match cleanup {
        Some(model) => backend.clean(model, &raw, names, policy).await,
        None => settle(policy, &raw, None),
    };
    Outcome::Heard { raw, cleaned }
}

/// How long the probe's answer is worth reusing.
///
/// `bin/ayeaye`'s `VOICE_PROBE_TTL`. The panel polls, so a probe per request
/// would be a process started and a request sent per request; and the answer is
/// allowed to change, which is the whole point of it being cached rather than
/// resolved once — a converter installed while the daemon runs, or a model added
/// to llama-swap's config, must light the talk button up without anybody
/// restarting anything.
pub const PROBE_TTL: Duration = Duration::from_secs(30);

/// Everything a dictation needs that outlives one request.
///
/// Generic over the backend, with the real one as the default so nothing above
/// this file mentions the parameter. That is the same boundary the two model
/// slots used to be, and it is what lets the suite watch a cleanup model *fail*
/// and a transcription come back empty without a gigabyte of weights or a proxy
/// on a port.
///
/// **No lock around the backend.** Two dictations at once are two HTTP requests,
/// and what happens to them is llama-swap's decision to make — it is the thing
/// that knows whether the second one needs a model swap. Serialising them here
/// would be this process guessing on its behalf.
pub struct Voice<B = Swap> {
    settings: ModelSettings,
    policy: Policy,
    converter: String,
    backend: B,
    probed: Mutex<Option<(Instant, Capability)>>,
}

impl<B> std::fmt::Debug for Voice<B> {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.debug_struct("Voice")
            .field("speech", &self.settings.speech)
            .field("cleanup", &self.settings.cleanup)
            .finish()
    }
}

impl Voice {
    /// A voice on this machine, talking to the proxy at `backend`.
    ///
    /// `policy` arrives resolved rather than being assembled here, for the same
    /// reason the token and cliban do on [`crate::config::Settings`]: it is read
    /// from the environment and a file, neither of which this should touch. It
    /// also matters more than it looks — a policy built by hand out of
    /// `ModelSettings::cleanup_prompt` pairs somebody's own prompt with the
    /// default prompt's echo phrases, which `Policy::resolve` exists to prevent,
    /// and leaves `CLEANUP_MAX_TOKENS` reading nothing at all.
    pub fn new(settings: ModelSettings, policy: Policy, converter: String, backend: Swap) -> Voice {
        Voice::with_backend(settings, policy, converter, backend)
    }
}

impl<B: Speech + Cleanup + Lists> Voice<B> {
    /// A voice talking to something other than a real proxy.
    pub fn with_backend(
        settings: ModelSettings,
        policy: Policy,
        converter: String,
        backend: B,
    ) -> Voice<B> {
        Voice {
            settings,
            policy,
            converter,
            backend,
            probed: Mutex::new(None),
        }
    }

    /// What this machine can do about a dictation, right now.
    ///
    /// Cached whole for [`PROBE_TTL`], not just the converter answer: the panel
    /// polls this, and the model list behind `speech_ready` is now a request to
    /// the proxy on top of the process. The answer is *allowed* to change, which
    /// is the point of a cache with a lifetime rather than a value resolved once.
    ///
    /// A benign race between two callers costs one extra probe. The lock is never
    /// held across the `await`, because a probe that blocked every other request
    /// on one slow round trip would be worse than probing twice.
    pub async fn probe(&self) -> Capability {
        if let Some(fresh) = self.probed_recently() {
            return fresh;
        }
        // A proxy that cannot be reached serves no models, which is the honest
        // answer: every name is unready, and `Capability::blocker` says so with
        // the model's own name rather than a network error nobody asked about.
        let served = self.backend.available().await.unwrap_or_default();
        let ready =
            |chosen: &Option<String>| chosen.as_ref().is_some_and(|name| served.contains(name));
        let capability = Capability {
            converter: self.have_converter().await,
            speech_ready: ready(&self.settings.speech),
            cleanup_ready: ready(&self.settings.cleanup),
            speech: self.settings.speech.clone(),
            cleanup: self.settings.cleanup.clone(),
        };
        *self.probed.lock().unwrap_or_else(|held| held.into_inner()) =
            Some((Instant::now(), capability.clone()));
        capability
    }

    /// The last answer, if it is still worth reusing.
    fn probed_recently(&self) -> Option<Capability> {
        let probed = self.probed.lock().unwrap_or_else(|held| held.into_inner());
        probed
            .as_ref()
            .filter(|(at, _)| at.elapsed() < PROBE_TTL)
            .map(|(_, capability)| capability.clone())
    }

    /// Whether the audio converter is on this machine.
    ///
    /// Through [`crate::command::run`], which has a deadline: this is asked from
    /// inside a request, and a converter that hangs on `-version` — a stale
    /// network mount, a wedged interpreter — would otherwise hold the request
    /// forever.
    async fn have_converter(&self) -> bool {
        crate::command::run(&[self.converter.as_str(), "-version"], PROBE_LIMIT)
            .await
            .is_ok()
    }

    /// One dictation.
    pub async fn dictate(&self, clip: &[u8], ext: &str, names: &str) -> Outcome {
        // Before the clip is decoded, because decoding is a process and a
        // machine with no speech model has nothing that could transcribe the
        // result of it.
        if self.settings.speech.is_none() {
            return Outcome::Unavailable(dictation::NO_SPEECH_MODEL.to_string());
        }
        let audio = match audio::decode_with(&self.converter, clip, ext).await {
            Ok(audio) => audio,
            Err(why) => return Outcome::Undecodable(why.to_string()),
        };
        self.hear_decoded(&audio, names).await
    }

    /// The same, given audio that has already been decoded.
    ///
    /// Split from [`Voice::dictate`] at the one place the external converter
    /// stops being involved, so the suite can drive the pipeline without a
    /// program on the machine — and so AYEAYE-68, which removes the converter
    /// entirely by having both recorders send raw PCM, has the seam it needs
    /// already cut.
    pub async fn hear_decoded(&self, audio: &Pcm16kMono, names: &str) -> Outcome {
        let Some(speech) = self.settings.speech.as_deref() else {
            return Outcome::Unavailable(dictation::NO_SPEECH_MODEL.to_string());
        };
        hear(
            &self.backend,
            speech,
            self.settings.cleanup.as_deref(),
            audio,
            names,
            &self.policy,
        )
        .await
    }

    /// A long clip, word for word: no energy gate and no cleanup pass.
    pub async fn transcribe(&self, clip: &[u8], ext: &str) -> Result<String, String> {
        let speech = self
            .settings
            .speech
            .as_deref()
            .ok_or(dictation::NO_SPEECH_MODEL)?;
        let audio = audio::decode_with(&self.converter, clip, ext)
            .await
            .map_err(|why| why.to_string())?;
        self.backend.transcribe(speech, &audio).await
    }

    /// The backend, for whatever needs to talk to it directly.
    ///
    /// Started test-only — `cfg(test)`-free because the integration suite is
    /// a separate crate and cannot see a `#[cfg(test)]` item — but
    /// `overview::body` now clones it in production too, to hand a spawned
    /// summary `fill` a backend of its own that outlives the request.
    pub fn backend(&self) -> &B {
        &self.backend
    }
}

/// How long the converter gets to say it exists.
///
/// Short: this is a probe behind a poll, and a converter that cannot answer in a
/// couple of seconds is one the dictation below would not survive either.
pub const PROBE_LIMIT: Duration = Duration::from_secs(2);
