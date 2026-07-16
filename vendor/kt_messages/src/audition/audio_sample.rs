use anyhow::{anyhow, Context, Result};
use bytes::Bytes;
use flatbuffers::FlatBufferBuilder;

use crate::generated::audio_sample_generated::bow::data::{
    root_as_audio_sample, AudioCompressionFormat, AudioSample, AudioSampleArgs, MediaPipeline,
    StereoDesignation,
};

pub use crate::generated::audio_sample_generated::bow::data::{
    AudioCompressionFormat as AudioSampleCompressionFormat,
    MediaPipeline as AudioSampleMediaPipeline, StereoDesignation as AudioSampleStereoDesignation,
};

pub const DATATYPE: &str = "kt/audition/audio_sample";
pub const FILE_IDENTIFIER: &str = "ASM1";

#[derive(Clone, Debug)]
pub struct AudioSampleMeta<'a> {
    pub source: &'a str,
    pub channels: u32,
    pub sample_rate: u64,
    pub num_samples: u64,
    pub compression: AudioCompressionFormat,
    pub designation: StereoDesignation,
    pub pipeline: MediaPipeline,
}

impl Default for AudioSampleMeta<'_> {
    fn default() -> Self {
        Self {
            source: "microphone",
            channels: 1,
            sample_rate: 48_000,
            num_samples: 0,
            compression: AudioCompressionFormat::RAW,
            designation: StereoDesignation::NONE,
            pipeline: MediaPipeline::UNKNOWN,
        }
    }
}

pub fn build(data: &[u8], meta: &AudioSampleMeta<'_>) -> Bytes {
    let mut builder = FlatBufferBuilder::with_capacity(data.len() + 256);
    let source = builder.create_string(meta.source);
    let data = builder.create_vector(data);
    let sample = AudioSample::create(
        &mut builder,
        &AudioSampleArgs {
            source: Some(source),
            data: Some(data),
            channels: meta.channels,
            sample_rate: meta.sample_rate,
            num_samples: meta.num_samples,
            compression: meta.compression,
            transform: None,
            designation: meta.designation,
            pipeline: meta.pipeline,
        },
    );
    builder.finish(sample, Some(FILE_IDENTIFIER));
    Bytes::copy_from_slice(builder.finished_data())
}

pub fn read(bytes: &[u8]) -> Result<AudioSample<'_>> {
    root_as_audio_sample(bytes).context("invalid AudioSample flatbuffer")
}

pub fn compressed_data<'a>(sample: &'a AudioSample<'a>) -> Result<&'a [u8]> {
    sample
        .data()
        .map(|data| data.bytes())
        .ok_or_else(|| anyhow!("AudioSample had no data payload"))
}

pub fn media_pipeline_name(pipeline: MediaPipeline) -> &'static str {
    match pipeline {
        MediaPipeline::GSTREAMER => "gstreamer",
        MediaPipeline::FFMPEG => "ffmpeg",
        MediaPipeline::OTHER => "other",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_sample_round_trips_payload_and_metadata() {
        let bytes = build(
            &[1, 2, 3, 4],
            &AudioSampleMeta {
                source: "left-mic",
                channels: 2,
                sample_rate: 16_000,
                num_samples: 2,
                compression: AudioCompressionFormat::OPUS,
                designation: StereoDesignation::LEFT,
                pipeline: MediaPipeline::FFMPEG,
            },
        );

        let sample = read(&bytes).unwrap();
        assert_eq!(sample.source(), Some("left-mic"));
        assert_eq!(sample.channels(), 2);
        assert_eq!(sample.sample_rate(), 16_000);
        assert_eq!(sample.num_samples(), 2);
        assert_eq!(sample.compression(), AudioCompressionFormat::OPUS);
        assert_eq!(sample.designation(), StereoDesignation::LEFT);
        assert_eq!(sample.pipeline(), MediaPipeline::FFMPEG);
        assert_eq!(compressed_data(&sample).unwrap(), &[1, 2, 3, 4]);
    }
}
