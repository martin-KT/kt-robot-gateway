use crate::generated::command_generated::bow::data::{root_as_command, Command, CommandArgs};
use anyhow::{Context, Result};
use bytes::Bytes;
use flatbuffers::FlatBufferBuilder;
pub const DATATYPE: &str = "kt/command/command";
pub const FILE_IDENTIFIER: &str = "CMND";
pub fn build(command: &str, timestamp: i64) -> Bytes {
    let mut builder = FlatBufferBuilder::with_capacity(command.len() + 64);
    let command = builder.create_string(command);
    let root = Command::create(
        &mut builder,
        &CommandArgs {
            command: Some(command),
            timestamp,
        },
    );
    builder.finish(root, Some(FILE_IDENTIFIER));
    Bytes::copy_from_slice(builder.finished_data())
}
pub fn read(bytes: &[u8]) -> Result<Command<'_>> {
    root_as_command(bytes).context("invalid Command flatbuffer")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip() {
        let b = build("stop", 7);
        let c = read(&b).unwrap();
        assert_eq!(c.command(), Some("stop"));
        assert_eq!(c.timestamp(), 7);
    }
}
