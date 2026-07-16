use anyhow::{Context, Result};
use bytes::Bytes;
use flatbuffers::FlatBufferBuilder;

use crate::generated::motor_sample_generated::bow::data::{
    root_as_motor_sample, MotorSample, MotorSampleArgs,
};

pub const DATATYPE: &str = "kt/motor/motor_sample";
pub const FILE_IDENTIFIER: &str = "MOTR";

pub fn empty() -> Bytes {
    let mut builder = FlatBufferBuilder::new();
    let sample = MotorSample::create(&mut builder, &MotorSampleArgs::default());
    builder.finish(sample, Some(FILE_IDENTIFIER));
    Bytes::copy_from_slice(builder.finished_data())
}

pub fn read(bytes: &[u8]) -> Result<MotorSample<'_>> {
    root_as_motor_sample(bytes).context("invalid MotorSample flatbuffer")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_round_trips() {
        let bytes = empty();
        let _sample = read(&bytes).unwrap();
    }
}
