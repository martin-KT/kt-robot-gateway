use bytes::Bytes;
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
pub struct ChannelName(pub String);

impl ChannelName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for ChannelName {
    fn from(value: &str) -> Self {
        Self(value.to_string())
    }
}

impl From<String> for ChannelName {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl fmt::Display for ChannelName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ChannelDirection {
    Input,
    Output,
}

#[derive(Clone, Debug)]
pub struct MessageFrame {
    pub bytes: Bytes,
}

impl MessageFrame {
    pub fn new(bytes: impl Into<Bytes>) -> Self {
        Self {
            bytes: bytes.into(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct NamedInput<T> {
    pub channel: ChannelName,
    pub value: T,
}

#[derive(Clone, Debug)]
pub struct NamedOutput<T> {
    pub channel: ChannelName,
    pub value: T,
}
