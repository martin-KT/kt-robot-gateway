use anyhow::{anyhow, Result};
use ffmpeg_sys_next as ff;
use kt_common::{MessageFrame, NamedInput, NamedOutput};
use kt_messages::audition::audio_sample;
use kt_messages::generated::audio_sample_generated::bow::data::{
    AudioCompressionFormat, MediaPipeline as AudioMediaPipeline,
};
use kt_messages::generated::vision_sample_generated::bow::data::{
    CompressionFormat, ImageType, MediaPipeline,
};
use kt_messages::vision::vision_sample::{self, VisionSampleMeta};

mod context;

use context::{codec_id, compression_for_codec_id, DecoderContext, EncoderContext};

use crate::{CodecChannelConfig, CodecDecodeSession, CodecEncodeSession, CodecOptions};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FfmpegDatatype {
    VisionImageSample,
    AuditionAudioSample,
}

impl FfmpegDatatype {
    fn from_config(config: &CodecChannelConfig) -> Result<Self> {
        match config.datatype.trim() {
            kt_messages::datatypes::VISION_IMAGE_SAMPLE => Ok(Self::VisionImageSample),
            kt_messages::datatypes::AUDITION_AUDIO_SAMPLE => Ok(Self::AuditionAudioSample),
            other => Err(anyhow!("FFmpeg codec does not support datatype '{other}'")),
        }
    }
}

fn sample_shape(
    sample: &kt_messages::generated::vision_sample_generated::bow::data::ImageSample<'_>,
) -> Option<(u32, u32, u32)> {
    let shape = sample.data_shape()?;
    let height = shape.get(0);
    let width = shape.get(1);
    let channels = shape.get(2);
    Some((width, height, channels))
}

trait FfmpegAdapter: Send + 'static {
    fn setup(&mut self) -> Result<()>;
    fn decode_frame(&mut self, frame: MessageFrame) -> Result<MessageFrame>;
    fn encode_frame(&mut self, frame: MessageFrame) -> Result<MessageFrame>;
    fn close(&mut self) -> Result<()>;
}

struct VisionImageSampleFfmpegAdapter {
    is_setup: bool,
    options: CodecOptions,
    decoder: Option<(CompressionFormat, Vec<u8>, DecoderContext)>,
    encoder: Option<(u32, u32, ff::AVCodecID, EncoderContext)>,
}

impl VisionImageSampleFfmpegAdapter {
    fn new(options: CodecOptions) -> Self {
        Self {
            is_setup: false,
            options,
            decoder: None,
            encoder: None,
        }
    }

    fn ensure_setup(&self) -> Result<()> {
        if self.is_setup {
            Ok(())
        } else {
            Err(anyhow!(
                "vision image sample codec session used before setup"
            ))
        }
    }
}

impl FfmpegAdapter for VisionImageSampleFfmpegAdapter {
    fn setup(&mut self) -> Result<()> {
        self.is_setup = true;
        Ok(())
    }

    fn decode_frame(&mut self, frame: MessageFrame) -> Result<MessageFrame> {
        self.ensure_setup()?;
        let sample = match vision_sample::read(&frame.bytes) {
            Ok(sample) => sample,
            Err(_) => return Ok(frame),
        };

        let compression = sample.compression();
        let Some(codec_id) = codec_id(compression) else {
            return Ok(frame);
        };

        let codec_header = vision_sample::codec_header(&sample);
        let needs_decoder = self.decoder.as_ref().is_none_or(|(current, header, _)| {
            *current != compression || header.as_slice() != codec_header
        });
        if needs_decoder {
            self.decoder = Some((
                compression,
                codec_header.to_vec(),
                DecoderContext::new(codec_id, codec_header)?,
            ));
        }

        let payload = vision_sample::compressed_data(&sample)?;
        let decoder = &mut self.decoder.as_mut().expect("decoder initialized above").2;
        let Some(decoded) = decoder.decode_one(payload, sample.frame_number() as i64)? else {
            return Err(anyhow!(
                "FFmpeg decoder produced no frame for compressed ImageSample frame {}",
                sample.frame_number()
            ));
        };
        let (width, height, rgb) = decoded.to_rgb24()?;
        let source = sample.source().unwrap_or("camera").to_string();
        let rebuilt = vision_sample::build(
            &rgb,
            &VisionSampleMeta {
                source: &source,
                width,
                height,
                channels: 3,
                compression: CompressionFormat::RAW,
                image_type: ImageType::RGB,
                frame_number: sample.frame_number(),
                designation: sample.designation(),
                hfov: sample.hfov(),
                vfov: sample.vfov(),
                new_data_flag: sample.new_data_flag(),
                pipeline: MediaPipeline::FFMPEG,
                codec_header: &[],
                captured_unix_ns: sample.captured_unix_ns(),
            },
        );
        Ok(MessageFrame::new(rebuilt))
    }

    fn encode_frame(&mut self, frame: MessageFrame) -> Result<MessageFrame> {
        self.ensure_setup()?;
        let sample = match vision_sample::read(&frame.bytes) {
            Ok(sample) => sample,
            Err(_) => return Ok(frame),
        };

        if sample.compression() != CompressionFormat::RAW || sample.image_type() != ImageType::RGB {
            return Ok(frame);
        }

        let Some((width, height, channels)) = sample_shape(&sample) else {
            return Ok(frame);
        };
        if channels != 3 || width == 0 || height == 0 {
            return Ok(frame);
        }
        let rgb = vision_sample::compressed_data(&sample)?;
        if rgb.len() != width as usize * height as usize * channels as usize {
            return Ok(frame);
        }

        let codec_id = ff::AVCodecID::AV_CODEC_ID_H264;
        let needs_encoder = self
            .encoder
            .as_ref()
            .is_none_or(|(w, h, codec, _)| *w != width || *h != height || *codec != codec_id);
        if needs_encoder {
            self.encoder = Some((
                width,
                height,
                codec_id,
                EncoderContext::new(codec_id, width, height, &self.options.h264)?,
            ));
        }

        let encoder = &mut self.encoder.as_mut().expect("encoder initialized above").3;
        let encoded = encoder.encode_rgb24(rgb, width, height, sample.frame_number() as i64)?;
        if encoded.is_empty() {
            return Err(anyhow!(
                "FFmpeg encoder produced no packet for frame {}",
                sample.frame_number()
            ));
        }

        let source = sample.source().unwrap_or("camera").to_string();
        let rebuilt = vision_sample::build(
            &encoded,
            &VisionSampleMeta {
                source: &source,
                width,
                height,
                channels: 1,
                compression: compression_for_codec_id(codec_id),
                image_type: sample.image_type(),
                frame_number: sample.frame_number(),
                designation: sample.designation(),
                hfov: sample.hfov(),
                vfov: sample.vfov(),
                new_data_flag: sample.new_data_flag(),
                pipeline: MediaPipeline::FFMPEG,
                codec_header: encoder.codec_header(),
                captured_unix_ns: sample.captured_unix_ns(),
            },
        );
        Ok(MessageFrame::new(rebuilt))
    }

    fn close(&mut self) -> Result<()> {
        if let Some((_, _, _, encoder)) = &mut self.encoder {
            let _ = encoder.flush()?;
        }
        self.decoder = None;
        self.encoder = None;
        self.is_setup = false;
        Ok(())
    }
}

struct OpusAudioSampleFfmpegAdapter {
    is_setup: bool,
}

impl OpusAudioSampleFfmpegAdapter {
    fn new() -> Self {
        Self { is_setup: false }
    }

    fn ensure_setup(&self) -> Result<()> {
        if self.is_setup {
            Ok(())
        } else {
            Err(anyhow!(
                "FFmpeg Opus audio sample codec session used before setup"
            ))
        }
    }
}

impl FfmpegAdapter for OpusAudioSampleFfmpegAdapter {
    fn setup(&mut self) -> Result<()> {
        self.is_setup = true;
        Ok(())
    }

    fn decode_frame(&mut self, frame: MessageFrame) -> Result<MessageFrame> {
        self.ensure_setup()?;
        let sample = match audio_sample::read(&frame.bytes) {
            Ok(sample) => sample,
            Err(_) => return Ok(frame),
        };

        match sample.compression() {
            AudioCompressionFormat::RAW => Ok(frame),
            AudioCompressionFormat::OPUS | AudioCompressionFormat::SPEEX => {
                // TODO(ffmpeg-audio): decode compressed audio payloads through
                // FFmpeg once audio frame conversion/resampling is implemented.
                Ok(frame)
            }
            _ => Ok(frame),
        }
    }

    fn encode_frame(&mut self, frame: MessageFrame) -> Result<MessageFrame> {
        self.ensure_setup()?;
        let sample = match audio_sample::read(&frame.bytes) {
            Ok(sample) => sample,
            Err(_) => return Ok(frame),
        };

        if sample.compression() != AudioCompressionFormat::RAW {
            return Ok(frame);
        }

        let _pcm = audio_sample::compressed_data(&sample)?;
        let _channels = sample.channels();
        let _sample_rate = sample.sample_rate();
        let _num_samples = sample.num_samples();
        let _pipeline = AudioMediaPipeline::FFMPEG;
        // TODO(ffmpeg-audio): encode RAW PCM AudioSample payloads as OPUS and
        // rebuild the AudioSample with compression=OPUS/pipeline=FFMPEG once
        // the sample format/layout convention is fixed.
        Ok(frame)
    }

    fn close(&mut self) -> Result<()> {
        self.is_setup = false;
        Ok(())
    }
}

struct FfmpegSession {
    adapter: Box<dyn FfmpegAdapter>,
}

impl FfmpegSession {
    fn new(config: CodecChannelConfig) -> Result<Self> {
        let adapter: Box<dyn FfmpegAdapter> = match FfmpegDatatype::from_config(&config)? {
            FfmpegDatatype::VisionImageSample => {
                Box::new(VisionImageSampleFfmpegAdapter::new(config.options))
            }
            FfmpegDatatype::AuditionAudioSample => Box::new(OpusAudioSampleFfmpegAdapter::new()),
        };
        Ok(Self { adapter })
    }

    fn setup(&mut self) -> Result<()> {
        self.adapter.setup()
    }

    fn decode_frame(&mut self, frame: MessageFrame) -> Result<MessageFrame> {
        self.adapter.decode_frame(frame)
    }

    fn encode_frame(&mut self, frame: MessageFrame) -> Result<MessageFrame> {
        self.adapter.encode_frame(frame)
    }

    fn close(&mut self) -> Result<()> {
        self.adapter.close()
    }
}

pub struct FfmpegDecodeSession {
    inner: FfmpegSession,
}

impl FfmpegDecodeSession {
    pub fn new(config: CodecChannelConfig) -> Result<Self> {
        Ok(Self {
            inner: FfmpegSession::new(config)?,
        })
    }
}

impl CodecDecodeSession for FfmpegDecodeSession {
    fn setup(&mut self) -> Result<()> {
        self.inner.setup()
    }

    fn decode(&mut self, input: NamedInput<MessageFrame>) -> Result<NamedInput<MessageFrame>> {
        Ok(NamedInput {
            channel: input.channel,
            value: self.inner.decode_frame(input.value)?,
        })
    }

    fn close(&mut self) -> Result<()> {
        self.inner.close()
    }
}

pub struct FfmpegEncodeSession {
    inner: FfmpegSession,
}

impl FfmpegEncodeSession {
    pub fn new(config: CodecChannelConfig) -> Result<Self> {
        Ok(Self {
            inner: FfmpegSession::new(config)?,
        })
    }
}

impl CodecEncodeSession for FfmpegEncodeSession {
    fn setup(&mut self) -> Result<()> {
        self.inner.setup()
    }

    fn encode(&mut self, output: NamedOutput<MessageFrame>) -> Result<NamedOutput<MessageFrame>> {
        Ok(NamedOutput {
            channel: output.channel,
            value: self.inner.encode_frame(output.value)?,
        })
    }

    fn close(&mut self) -> Result<()> {
        self.inner.close()
    }
}

#[cfg(test)]
mod tests;
