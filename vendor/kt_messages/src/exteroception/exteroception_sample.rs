use anyhow::{Context, Result};
use bytes::Bytes;
use flatbuffers::FlatBufferBuilder;

use crate::generated::exteroception_sample_generated::bow::data::{
    root_as_exteroception_sample, ExteroceptionSample, ExteroceptionSampleArgs,
};

pub const DATATYPE: &str = "kt/exteroception/exteroception_sample";
pub const FILE_IDENTIFIER: &str = "EXTR";

pub fn empty() -> Bytes {
    let mut builder = FlatBufferBuilder::new();
    let sample = ExteroceptionSample::create(&mut builder, &ExteroceptionSampleArgs::default());
    builder.finish(sample, Some(FILE_IDENTIFIER));
    Bytes::copy_from_slice(builder.finished_data())
}

pub fn read(bytes: &[u8]) -> Result<ExteroceptionSample<'_>> {
    root_as_exteroception_sample(bytes).context("invalid ExteroceptionSample flatbuffer")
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
