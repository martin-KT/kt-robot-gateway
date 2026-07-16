//! Canonical Kinematic Trees datatype registry.
//!
//! JSON datatype strings are lowercase and snake_case. Rust code should prefer
//! these constants/enums instead of hardcoded strings. Multiple producers should
//! be represented with package input globs for now, not plural `*_samples`
//! payload datatypes.

use std::{fmt, str::FromStr};

pub const COMMON_INT64_VALUE: &str = crate::scalar::int64_value::DATATYPE;
pub const COMMON_INT64_ARRAY: &str = crate::common::int64_array::DATATYPE;
pub const COMMON_FLOAT32_ARRAY: &str = crate::common::float32_array::DATATYPE;
pub const COMMON_BLOB_SAMPLE: &str = crate::common::blob_sample::DATATYPE;
pub const COMMON_ELEMENT_ARRAY: &str = crate::common::element_array::DATATYPE;

pub const COMMAND_COMMAND: &str = crate::command::DATATYPE;

pub const VISION_IMAGE_SAMPLE: &str = crate::vision::vision_sample::DATATYPE;
pub const AUDITION_AUDIO_SAMPLE: &str = crate::audition::audio_sample::DATATYPE;
pub const AUDITION_VOICE_SAMPLE: &str = "kt/audition/voice_sample";
pub const SPEECH_STRING_SAMPLE: &str = crate::speech::string_sample::DATATYPE;
pub const MOTOR_MOTOR_SAMPLE: &str = crate::motor::motor_sample::DATATYPE;
pub const PROPRIOCEPTION_SAMPLE: &str = crate::proprioception::proprioception_sample::DATATYPE;
pub const TACTILE_SAMPLE: &str = crate::tactile::tactile_sample::DATATYPE;
pub const INTEROCEPTION_SAMPLE: &str = crate::interoception::interoception_sample::DATATYPE;
pub const EXTEROCEPTION_SAMPLE: &str = crate::exteroception::exteroception_sample::DATATYPE;
pub const SPATIAL_OCTREE_NODE: &str = crate::spatial::octree_node::DATATYPE;
pub const RECORDING_RECORDING: &str = crate::recording::DATATYPE;
pub const TIME_SYNC: &str = crate::time::time_sync::DATATYPE;
pub const NODE_METRICS: &str = "kt/observability/node_metrics";
pub const OBSERVABILITY_NODE_METRICS: &str = crate::observability::node_metrics::DATATYPE;
pub const METRICS_ENDPOINT: &str = crate::observability::metrics_endpoint::DATATYPE;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum KtDataType {
    CommonInt64Value,
    CommonInt64Array,
    CommonFloat32Array,
    CommonBlobSample,
    CommonElementArray,
    Command,
    VisionImageSample,
    AuditionAudioSample,
    AuditionVoiceSample,
    SpeechStringSample,
    MotorSample,
    ProprioceptionSample,
    TactileSample,
    InteroceptionSample,
    ExteroceptionSample,
    SpatialOctreeNode,
    Recording,
    TimeSync,
    NodeMetrics,
    MetricsEndpoint,
}

impl KtDataType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CommonInt64Value => COMMON_INT64_VALUE,
            Self::CommonInt64Array => COMMON_INT64_ARRAY,
            Self::CommonFloat32Array => COMMON_FLOAT32_ARRAY,
            Self::CommonBlobSample => COMMON_BLOB_SAMPLE,
            Self::CommonElementArray => COMMON_ELEMENT_ARRAY,
            Self::Command => COMMAND_COMMAND,
            Self::VisionImageSample => VISION_IMAGE_SAMPLE,
            Self::AuditionAudioSample => AUDITION_AUDIO_SAMPLE,
            Self::AuditionVoiceSample => AUDITION_VOICE_SAMPLE,
            Self::SpeechStringSample => SPEECH_STRING_SAMPLE,
            Self::MotorSample => MOTOR_MOTOR_SAMPLE,
            Self::ProprioceptionSample => PROPRIOCEPTION_SAMPLE,
            Self::TactileSample => TACTILE_SAMPLE,
            Self::InteroceptionSample => INTEROCEPTION_SAMPLE,
            Self::ExteroceptionSample => EXTEROCEPTION_SAMPLE,
            Self::SpatialOctreeNode => SPATIAL_OCTREE_NODE,
            Self::Recording => RECORDING_RECORDING,
            Self::TimeSync => TIME_SYNC,
            Self::NodeMetrics => NODE_METRICS,
            Self::MetricsEndpoint => METRICS_ENDPOINT,
        }
    }

    pub fn parse(datatype: &str) -> Option<Self> {
        match normalize(datatype).as_str() {
            COMMON_INT64_VALUE => Some(Self::CommonInt64Value),
            COMMON_INT64_ARRAY => Some(Self::CommonInt64Array),
            COMMON_FLOAT32_ARRAY => Some(Self::CommonFloat32Array),
            COMMON_BLOB_SAMPLE => Some(Self::CommonBlobSample),
            COMMON_ELEMENT_ARRAY => Some(Self::CommonElementArray),
            COMMAND_COMMAND => Some(Self::Command),
            VISION_IMAGE_SAMPLE | "kt/vision/imagesample" => Some(Self::VisionImageSample),
            AUDITION_AUDIO_SAMPLE | "kt/audition/audiosample" => Some(Self::AuditionAudioSample),
            AUDITION_VOICE_SAMPLE => Some(Self::AuditionVoiceSample),
            SPEECH_STRING_SAMPLE | "kt/text/string_sample" => Some(Self::SpeechStringSample),
            MOTOR_MOTOR_SAMPLE => Some(Self::MotorSample),
            PROPRIOCEPTION_SAMPLE => Some(Self::ProprioceptionSample),
            TACTILE_SAMPLE => Some(Self::TactileSample),
            INTEROCEPTION_SAMPLE => Some(Self::InteroceptionSample),
            EXTEROCEPTION_SAMPLE => Some(Self::ExteroceptionSample),
            SPATIAL_OCTREE_NODE => Some(Self::SpatialOctreeNode),
            RECORDING_RECORDING => Some(Self::Recording),
            TIME_SYNC => Some(Self::TimeSync),
            NODE_METRICS => Some(Self::NodeMetrics),
            METRICS_ENDPOINT => Some(Self::MetricsEndpoint),
            _ => None,
        }
    }
}

impl fmt::Display for KtDataType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for KtDataType {
    type Err = ();

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value).ok_or(())
    }
}

pub fn normalize(datatype: &str) -> String {
    datatype.trim().to_ascii_lowercase()
}

pub const ALL_KT_DATATYPES: &[KtDataType] = &[
    KtDataType::CommonInt64Value,
    KtDataType::CommonInt64Array,
    KtDataType::CommonFloat32Array,
    KtDataType::CommonBlobSample,
    KtDataType::CommonElementArray,
    KtDataType::Command,
    KtDataType::VisionImageSample,
    KtDataType::AuditionAudioSample,
    KtDataType::AuditionVoiceSample,
    KtDataType::SpeechStringSample,
    KtDataType::MotorSample,
    KtDataType::ProprioceptionSample,
    KtDataType::TactileSample,
    KtDataType::InteroceptionSample,
    KtDataType::ExteroceptionSample,
    KtDataType::SpatialOctreeNode,
    KtDataType::Recording,
    KtDataType::TimeSync,
    KtDataType::NodeMetrics,
    KtDataType::MetricsEndpoint,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_datatype_strings_are_lowercase_and_parse() {
        for datatype in ALL_KT_DATATYPES {
            let value = datatype.as_str();
            assert_eq!(value, value.to_ascii_lowercase());
            assert_eq!(KtDataType::parse(value), Some(*datatype));
        }
    }

    #[test]
    fn legacy_and_domain_aliases_parse_to_canonical_variants() {
        assert_eq!(
            KtDataType::parse(" KT/VISION/IMAGESAMPLE "),
            Some(KtDataType::VisionImageSample)
        );
        assert_eq!(
            KtDataType::parse("kt/text/string_sample"),
            Some(KtDataType::SpeechStringSample)
        );
        assert_eq!(
            KtDataType::parse("kt/audition/AudioSample"),
            Some(KtDataType::AuditionAudioSample)
        );
    }

    #[test]
    fn plural_sample_datatypes_are_not_canonical_for_now() {
        assert_eq!(KtDataType::parse("kt/vision/image_samples"), None);
        assert_eq!(KtDataType::parse("kt/audition/audio_samples"), None);
    }
}
