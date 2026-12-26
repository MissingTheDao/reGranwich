//! retro-audio: an engine-neutral software audio core for game ports.
//!
//! * [`Engine`] (control thread) + [`Mixer`] (audio thread), connected by lock-free queues;
//!   the mixer never allocates, locks or frees on the audio thread.
//! * Voices play static [`SoundBuffer`]s or streams ([`StreamSource`] -> ring buffer), with
//!   per-voice sample rate, pitch, high-quality resampling, volume, pan laws, priorities and
//!   voice stealing, routed through sub-mix buses into the master bus.
//! * Backends ([`backend`]): cpal, SDL3 (feature `sdl3`), null and offline.
//!
//! See RETRO_AUDIO.md for the design, stage status and the DirectSound/EAX mapping plan.

pub mod backend;
pub mod buffer;
pub mod codec;
pub mod eax;
pub mod engine;
pub mod filter;
pub mod format;
pub mod mixer;
pub mod pan;
pub mod probe;
pub mod resample;
pub mod reverb;
pub mod spatial;
pub mod spsc;
pub mod wav;

pub use buffer::{Channels, SoundBuffer, StreamRing, StreamSource};
pub use engine::{AudioError, Engine, EngineConfig, PlayOptions, VoiceId, render_offline};
pub use format::{SampleFormat, Volume, db_to_linear, linear_to_db, millibels_to_linear};
pub use mixer::{BLOCK, BusId, BusParams, MASTER_BUS, Mixer, VoiceParams};
pub use pan::PanLaw;
pub use probe::ProbeLog;
pub use resample::Quality;
pub use spatial::{DistanceModel, Listener, Mode3D, Source3D};
pub use wav::{WavFormat, render_offline_to_wav, write_wav};
pub use reverb::{EfxReverbParams, MillibelListener, ReverbParams};
