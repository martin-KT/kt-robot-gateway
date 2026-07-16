use crate::generated::string_sample_generated::bow::data::{
    root_as_string_sample, StringSample, StringSampleArgs,
};
use anyhow::{Context, Result};
use bytes::Bytes;
use flatbuffers::FlatBufferBuilder;
pub const DATATYPE: &str = "kt/speech/string_sample";
pub const FILE_IDENTIFIER: &str = "STRS";
pub fn build(data: &str) -> Bytes {
    let mut builder = FlatBufferBuilder::with_capacity(data.len() + 64);
    let data = builder.create_string(data);
    let root = StringSample::create(&mut builder, &StringSampleArgs { data: Some(data) });
    builder.finish(root, Some(FILE_IDENTIFIER));
    Bytes::copy_from_slice(builder.finished_data())
}
pub fn read(bytes: &[u8]) -> Result<StringSample<'_>> {
    root_as_string_sample(bytes).context("invalid StringSample flatbuffer")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip() {
        let b = build("hello");
        let s = read(&b).unwrap();
        assert_eq!(s.data(), Some("hello"));
    }
}
