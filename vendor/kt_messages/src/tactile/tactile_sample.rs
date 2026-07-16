use anyhow::{Context, Result};
use bytes::Bytes;
use flatbuffers::FlatBufferBuilder;

use crate::generated::tactile_sample_generated::bow::data::{
    root_as_tactile_sample, TactileSample, TactileSampleArgs,
};

pub const DATATYPE: &str = "kt/tactile/tactile_sample";
pub const FILE_IDENTIFIER: &str = "TACT";

pub fn empty() -> Bytes {
    let mut builder = FlatBufferBuilder::new();
    let sample = TactileSample::create(&mut builder, &TactileSampleArgs::default());
    builder.finish(sample, Some(FILE_IDENTIFIER));
    Bytes::copy_from_slice(builder.finished_data())
}

pub fn read(bytes: &[u8]) -> Result<TactileSample<'_>> {
    root_as_tactile_sample(bytes).context("invalid TactileSample flatbuffer")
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
