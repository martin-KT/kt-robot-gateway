use crate::generated::float32_array_generated::bow::data::{
    root_as_float_32_array, Float32Array, Float32ArrayArgs,
};
use anyhow::{Context, Result};
use bytes::Bytes;
use flatbuffers::FlatBufferBuilder;
pub const DATATYPE: &str = "kt/common/float32_array";
pub const FILE_IDENTIFIER: &str = "F32A";
pub fn build(values: &[f32]) -> Bytes {
    let mut builder = FlatBufferBuilder::with_capacity(values.len() * 4 + 64);
    let data = builder.create_vector(values);
    let root = Float32Array::create(&mut builder, &Float32ArrayArgs { data: Some(data) });
    builder.finish(root, Some(FILE_IDENTIFIER));
    Bytes::copy_from_slice(builder.finished_data())
}
pub fn read(bytes: &[u8]) -> Result<Float32Array<'_>> {
    root_as_float_32_array(bytes).context("invalid Float32Array flatbuffer")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip() {
        let b = build(&[1.0, 2.0]);
        let a = read(&b).unwrap();
        assert_eq!(a.data().unwrap().iter().collect::<Vec<_>>(), vec![1.0, 2.0]);
    }
}
