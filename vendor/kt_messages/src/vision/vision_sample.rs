use anyhow::{anyhow, Context, Result};
use bytes::Bytes;
use flatbuffers::FlatBufferBuilder;

use crate::generated::vision_sample_generated::bow::data::{
    root_as_image_sample, CompressionFormat, ImageSample, ImageSampleArgs, ImageType,
    MediaPipeline, StereoDesignation,
};

pub use crate::generated::vision_sample_generated::bow::data::{
    CompressionFormat as VisionCompressionFormat, ImageType as VisionImageType,
    MediaPipeline as VisionMediaPipeline, StereoDesignation as VisionStereoDesignation,
};

pub const DATATYPE: &str = "kt/vision/image_sample";
pub const FILE_IDENTIFIER: &str = "VSM1";

#[derive(Clone, Debug)]
pub struct VisionSampleMeta<'a> {
    pub source: &'a str,
    pub width: u32,
    pub height: u32,
    pub channels: u32,
    pub compression: CompressionFormat,
    pub image_type: ImageType,
    pub frame_number: u64,
    pub designation: StereoDesignation,
    pub hfov: f32,
    pub vfov: f32,
    pub new_data_flag: bool,
    pub pipeline: MediaPipeline,
    pub codec_header: &'a [u8],
    pub captured_unix_ns: u64,
}

impl Default for VisionSampleMeta<'_> {
    fn default() -> Self {
        Self {
            source: "camera",
            width: 0,
            height: 0,
            channels: 3,
            compression: CompressionFormat::JPG,
            image_type: ImageType::RGB,
            frame_number: 0,
            designation: StereoDesignation::NONE,
            hfov: 0.0,
            vfov: 0.0,
            new_data_flag: true,
            pipeline: MediaPipeline::UNKNOWN,
            codec_header: &[],
            captured_unix_ns: 0,
        }
    }
}

pub fn build(data: &[u8], meta: &VisionSampleMeta<'_>) -> Bytes {
    let mut builder = FlatBufferBuilder::with_capacity(data.len() + 256);
    let source = builder.create_string(meta.source);
    let data = builder.create_vector(data);
    let codec_header = if meta.codec_header.is_empty() {
        None
    } else {
        Some(builder.create_vector(meta.codec_header))
    };
    let shape_values = if meta.channels > 0 {
        vec![meta.height, meta.width, meta.channels]
    } else {
        vec![meta.height, meta.width]
    };
    let data_shape = builder.create_vector(&shape_values);
    let sample = ImageSample::create(
        &mut builder,
        &ImageSampleArgs {
            source: Some(source),
            data: Some(data),
            data_shape: Some(data_shape),
            compression: meta.compression,
            image_type: meta.image_type,
            transform: None,
            frame_number: meta.frame_number,
            designation: meta.designation,
            hfov: meta.hfov,
            vfov: meta.vfov,
            new_data_flag: meta.new_data_flag,
            min: 0,
            max: 0,
            pipeline: meta.pipeline,
            codec_header,
            captured_unix_ns: meta.captured_unix_ns,
        },
    );
    builder.finish(sample, Some(FILE_IDENTIFIER));
    Bytes::copy_from_slice(builder.finished_data())
}

pub fn read(bytes: &[u8]) -> Result<ImageSample<'_>> {
    root_as_image_sample(bytes).context("invalid VisionSample flatbuffer")
}

pub fn compressed_data<'a>(sample: &'a ImageSample<'a>) -> Result<&'a [u8]> {
    sample
        .data()
        .map(|data| data.bytes())
        .ok_or_else(|| anyhow!("VisionSample had no data payload"))
}

pub fn codec_header<'a>(sample: &'a ImageSample<'a>) -> &'a [u8] {
    sample
        .codec_header()
        .map(|header| header.bytes())
        .unwrap_or(&[])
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
    fn vision_sample_round_trips_payload_and_metadata() {
        let bytes = build(
            &[1, 2, 3, 4],
            &VisionSampleMeta {
                source: "left-camera",
                width: 2,
                height: 2,
                channels: 1,
                compression: CompressionFormat::JPG,
                frame_number: 42,
                pipeline: MediaPipeline::GSTREAMER,
                ..Default::default()
            },
        );

        let sample = read(&bytes).unwrap();
        assert_eq!(sample.source(), Some("left-camera"));
        assert_eq!(sample.frame_number(), 42);
        assert_eq!(sample.compression(), CompressionFormat::JPG);
        assert_eq!(sample.pipeline(), MediaPipeline::GSTREAMER);
        assert_eq!(compressed_data(&sample).unwrap(), &[1, 2, 3, 4]);
        let shape: Vec<u32> = sample.data_shape().unwrap().iter().collect();
        assert_eq!(shape, vec![2, 2, 1]);
    }
}
