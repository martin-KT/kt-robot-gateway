use crate::generated::time_sync_generated::bow::data::{root_as_time_sync, TimeSync, TimeSyncArgs};
use anyhow::{Context, Result};
use bytes::Bytes;
use flatbuffers::FlatBufferBuilder;
pub const DATATYPE: &str = "kt/time/time_sync";
pub const FILE_IDENTIFIER: &str = "TSYN";
pub fn build(t_origin_0: i64, t_receiver: i64, t_origin_1: i64, return_trip: bool) -> Bytes {
    let mut builder = FlatBufferBuilder::new();
    let root = TimeSync::create(
        &mut builder,
        &TimeSyncArgs {
            t_origin_0,
            t_receiver,
            t_origin_1,
            return_trip,
        },
    );
    builder.finish(root, Some(FILE_IDENTIFIER));
    Bytes::copy_from_slice(builder.finished_data())
}
pub fn read(bytes: &[u8]) -> Result<TimeSync<'_>> {
    root_as_time_sync(bytes).context("invalid TimeSync flatbuffer")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip() {
        let b = build(1, 2, 3, true);
        let t = read(&b).unwrap();
        assert_eq!(t.t_origin_0(), 1);
        assert!(t.return_trip());
    }
}
