use std::{collections::BTreeMap, sync::Arc};

use anyhow::Result;
use kt_common::{ChannelName, MessageFrame, NamedInput, NamedOutput};
use kt_messages::datatypes::{self, KtDataType};

pub mod ffmpeg;

pub trait DatatypeCodec: Send + Sync + 'static {
    fn codec_id(&self) -> &'static str;
    fn datatype(&self) -> &'static str;
    fn open_decode_channel(
        &self,
        config: CodecChannelConfig,
    ) -> Result<Box<dyn CodecDecodeSession>>;
    fn open_encode_channel(
        &self,
        config: CodecChannelConfig,
    ) -> Result<Box<dyn CodecEncodeSession>>;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CodecChannelConfig {
    pub channel: ChannelName,
    pub datatype: String,
    pub options: CodecOptions,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CodecOptions {
    pub h264: H264EncoderOptions,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct H264EncoderOptions {
    pub bitrate_bps: Option<i64>,
    pub keyframe_interval_frames: Option<i32>,
    pub fps: Option<u32>,
    pub preset: Option<String>,
    pub tune: Option<String>,
}

pub trait CodecDecodeSession: Send + 'static {
    fn setup(&mut self) -> Result<()>;

    fn decode(&mut self, input: NamedInput<MessageFrame>) -> Result<NamedInput<MessageFrame>>;

    fn close(&mut self) -> Result<()>;
}

pub trait CodecEncodeSession: Send + 'static {
    fn setup(&mut self) -> Result<()>;

    fn encode(&mut self, output: NamedOutput<MessageFrame>) -> Result<NamedOutput<MessageFrame>>;

    fn close(&mut self) -> Result<()>;
}

#[derive(Clone, Default)]
pub struct CodecManager {
    codecs_by_datatype: Arc<BTreeMap<&'static str, Arc<dyn DatatypeCodec>>>,
}

impl std::fmt::Debug for CodecManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodecManager")
            .field(
                "datatypes",
                &self.codecs_by_datatype.keys().collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl CodecManager {
    pub fn setup() -> Self {
        Self::with_codecs([
            Arc::new(VisionImageSampleCodec) as Arc<dyn DatatypeCodec>,
            Arc::new(AuditionAudioSampleCodec) as Arc<dyn DatatypeCodec>,
        ])
    }

    pub fn with_codecs<const N: usize>(codecs: [Arc<dyn DatatypeCodec>; N]) -> Self {
        let codecs_by_datatype = codecs
            .into_iter()
            .map(|codec| (codec.datatype(), codec))
            .collect();
        Self {
            codecs_by_datatype: Arc::new(codecs_by_datatype),
        }
    }

    pub fn codec_for_datatype(&self, datatype: &str) -> Option<Arc<dyn DatatypeCodec>> {
        let datatype = scalar_datatype(datatype);
        let datatype = KtDataType::parse(datatype)
            .map(|known| known.as_str())
            .unwrap_or(datatype);
        self.codecs_by_datatype.get(datatype).cloned()
    }

    pub fn codec_for_datatype_and_id(
        &self,
        datatype: &str,
        codec_id: &str,
    ) -> Option<Arc<dyn DatatypeCodec>> {
        self.codec_for_datatype(datatype)
            .filter(|codec| codec.codec_id() == codec_id)
    }

    pub fn codec_id_for_datatype(&self, datatype: &str) -> Option<&'static str> {
        self.codec_for_datatype(datatype)
            .map(|codec| codec.codec_id())
    }

    pub fn supports_datatype(&self, datatype: &str) -> bool {
        self.codec_for_datatype(datatype).is_some()
    }

    pub fn registered_datatypes(&self) -> Vec<&'static str> {
        self.codecs_by_datatype.keys().copied().collect()
    }

    pub fn open_decode_channel(
        &self,
        config: CodecChannelConfig,
    ) -> Result<Option<Box<dyn CodecDecodeSession>>> {
        match self.codec_for_datatype(&config.datatype) {
            Some(codec) => Ok(Some(codec.open_decode_channel(config)?)),
            None => Ok(None),
        }
    }

    pub fn open_decode_channel_with_codec_id(
        &self,
        config: CodecChannelConfig,
        codec_id: &str,
    ) -> Result<Option<Box<dyn CodecDecodeSession>>> {
        match self.codec_for_datatype_and_id(&config.datatype, codec_id) {
            Some(codec) => Ok(Some(codec.open_decode_channel(config)?)),
            None => Ok(None),
        }
    }

    pub fn open_encode_channel_with_codec_id(
        &self,
        config: CodecChannelConfig,
        codec_id: &str,
    ) -> Result<Option<Box<dyn CodecEncodeSession>>> {
        match self.codec_for_datatype_and_id(&config.datatype, codec_id) {
            Some(codec) => Ok(Some(codec.open_encode_channel(config)?)),
            None => Ok(None),
        }
    }
}

#[derive(Clone, Debug, Default)]
struct VisionImageSampleCodec;

impl DatatypeCodec for VisionImageSampleCodec {
    fn codec_id(&self) -> &'static str {
        "ffmpeg.image_sample"
    }

    fn datatype(&self) -> &'static str {
        datatypes::VISION_IMAGE_SAMPLE
    }

    fn open_decode_channel(
        &self,
        config: CodecChannelConfig,
    ) -> Result<Box<dyn CodecDecodeSession>> {
        Ok(Box::new(ffmpeg::FfmpegDecodeSession::new(config)?))
    }

    fn open_encode_channel(
        &self,
        config: CodecChannelConfig,
    ) -> Result<Box<dyn CodecEncodeSession>> {
        Ok(Box::new(ffmpeg::FfmpegEncodeSession::new(config)?))
    }
}

#[derive(Clone, Debug, Default)]
struct AuditionAudioSampleCodec;

impl DatatypeCodec for AuditionAudioSampleCodec {
    fn codec_id(&self) -> &'static str {
        "ffmpeg.opus_audio_sample"
    }

    fn datatype(&self) -> &'static str {
        datatypes::AUDITION_AUDIO_SAMPLE
    }

    fn open_decode_channel(
        &self,
        config: CodecChannelConfig,
    ) -> Result<Box<dyn CodecDecodeSession>> {
        Ok(Box::new(ffmpeg::FfmpegDecodeSession::new(config)?))
    }

    fn open_encode_channel(
        &self,
        config: CodecChannelConfig,
    ) -> Result<Box<dyn CodecEncodeSession>> {
        Ok(Box::new(ffmpeg::FfmpegEncodeSession::new(config)?))
    }
}

fn scalar_datatype(datatype: &str) -> &str {
    datatype
        .trim()
        .strip_prefix("[]")
        .unwrap_or(datatype)
        .trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNKNOWN_DATATYPE: &str = "vendor/custom/sample";

    #[test]
    fn codec_manager_is_a_datatype_registry() {
        let manager = CodecManager::setup();
        assert_eq!(
            manager.registered_datatypes(),
            vec![
                datatypes::AUDITION_AUDIO_SAMPLE,
                datatypes::VISION_IMAGE_SAMPLE,
            ]
        );
        assert_eq!(
            manager
                .codec_for_datatype(" []KT/VISION/IMAGE_SAMPLE ")
                .unwrap()
                .codec_id(),
            "ffmpeg.image_sample"
        );
        assert_eq!(
            manager.codec_id_for_datatype("[]kt/vision/image_sample"),
            Some("ffmpeg.image_sample")
        );
        assert_eq!(
            manager.codec_id_for_datatype("[]kt/audition/audio_sample"),
            Some("ffmpeg.opus_audio_sample")
        );
        assert!(manager.supports_datatype("kt/vision/image_sample"));
        assert!(manager.supports_datatype("kt/audition/audio_sample"));
        assert!(manager.codec_for_datatype(UNKNOWN_DATATYPE).is_none());
        assert_eq!(manager.codec_id_for_datatype(UNKNOWN_DATATYPE), None);
        assert!(!manager.supports_datatype(UNKNOWN_DATATYPE));
        assert!(manager
            .codec_for_datatype_and_id("kt/vision/image_sample", "ffmpeg.image_sample")
            .is_some());
        assert!(manager
            .codec_for_datatype_and_id("kt/vision/image_sample", "wrong.codec")
            .is_none());
        assert!(manager
            .codec_for_datatype_and_id("kt/audition/audio_sample", "ffmpeg.opus_audio_sample")
            .is_some());
    }
}
