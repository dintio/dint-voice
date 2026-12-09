//! dint-media: framework-neutral media services for Dint Voice.
//!
//! | Module | What |
//! |---|---|
//! | [`peaks`] | Waveform min/max/RMS per bucket, multi-resolution, `.peaks` sidecar cache |
//! | [`level`] | [`LevelMeter`] (RMS/peak dBFS, clipping), [`SilenceDetector`], silence trimming |
//! | [`vad`] | [`Vad`] trait: [`EarshotVad`] (earshot) and [`EnergyVad`] (energy + ZCR), segmenter |
//! | [`denoise`] | RNNoise as an [`AudioFilter`] (never on the archive track) |
//! | [`resample`] | Offline sinc resampling via `rubato` |
//! | [`codec`] | [`AudioCodec`] trait: [`WavCodec`], `OggOpusCodec` (feature `opus`) |
//! | [`player`] | [`Player`] over [`AudioOutput`]: [`FakeOutput`], `RodioOutput` (feature `playback`) |
//! | [`edit`] | Non-destructive [`EditList`] with render and time mapping |
//! | [`subtitles`] | SRT / WebVTT writers and parsers |
//! | [`storage`] | [`MediaStore`]: `.part` writing, recovery, disk space, retention, path scoping |
//!
//! All audio is mono `f32` in `[-1, 1]` ([`AudioBuf`]). No UI framework deps.

pub mod codec;
pub mod denoise;
pub mod edit;
mod error;
pub mod level;
pub mod peaks;
pub mod player;
pub mod resample;
pub mod signal;
pub mod storage;
pub mod subtitles;
pub mod vad;
pub mod wav;

#[cfg(feature = "opus")]
pub use codec::OggOpusCodec;
pub use codec::{
    AudioCodec, EncodeOptions, TranscodeReport, WavCodec, available_codecs, codec_by_id, transcode_verified,
};
pub use denoise::{AudioFilter, NoopFilter, RnnoiseFilter};
pub use edit::{EditList, TimeRange};
pub use error::{MediaError, Result};
pub use level::{LevelMeter, LevelReading, SilenceDetector};
pub use peaks::{PeakBuilder, Peaks};
#[cfg(feature = "playback")]
pub use player::RodioOutput;
pub use player::{AudioOutput, FakeOutput, Player, PlayerState};
pub use resample::{Quality, StreamResampler};
pub use storage::{MediaFile, MediaStore, MediaWriter, SpaceProbe};
pub use subtitles::SubtitleSegment;
pub use vad::{EarshotVad, EnergyVad, Vad, VadSegmenter};
pub use wav::{AudioBuf, SampleFormat};
