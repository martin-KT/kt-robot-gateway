use kt_common::ChannelDirection;

use super::runtime::{
    RuntimeBuffer, RuntimeCodecMode, RuntimeCodecOptions, RuntimeConfig, RuntimeTiming,
    RuntimeTransportKind,
};

#[derive(Clone, Debug)]
pub(super) struct PackageChannelRuntimeView {
    pub direction: ChannelDirection,
    pub datatype: String,
}

pub(super) fn policy_for_runtime_port(
    runtime: &RuntimeConfig,
    port_name: &str,
    package_channel: &PackageChannelRuntimeView,
    transport: RuntimeTransportKind,
) -> (
    Option<RuntimeTiming>,
    Option<RuntimeBuffer>,
    Option<RuntimeCodecMode>,
    Option<RuntimeCodecOptions>,
) {
    let mut timing = None;
    let mut buffer = None;
    let mut codec_mode = None;
    let mut codec_options = None;
    for rule in &runtime.channel_defaults {
        if selector_matches(&rule.r#match, port_name, package_channel, transport) {
            if rule.timing.is_some() {
                timing = rule.timing.clone();
            }
            if rule.buffer.is_some() {
                buffer = rule.buffer.clone();
            }
            if let Some(codec) = &rule.codec {
                codec_mode = codec_mode_for_direction(codec, package_channel.direction);
                if codec.options.is_some() {
                    codec_options = codec.options.clone();
                }
            }
        }
    }
    if let Some(override_policy) = runtime.channel_overrides.get(port_name) {
        if override_policy.timing.is_some() {
            timing = override_policy.timing.clone();
        }
        if override_policy.buffer.is_some() {
            buffer = override_policy.buffer.clone();
        }
        if let Some(codec) = &override_policy.codec {
            codec_mode = codec_mode_for_direction(codec, package_channel.direction);
            if codec.options.is_some() {
                codec_options = codec.options.clone();
            }
        }
    }
    (timing, buffer, codec_mode, codec_options)
}

fn codec_mode_for_direction(
    codec: &super::runtime::RuntimeCodecPolicy,
    direction: ChannelDirection,
) -> Option<RuntimeCodecMode> {
    match direction {
        ChannelDirection::Input => codec.decode,
        ChannelDirection::Output => codec.encode,
    }
}

fn selector_matches(
    selector: &super::runtime::RuntimeChannelSelector,
    port_name: &str,
    package_channel: &PackageChannelRuntimeView,
    transport: RuntimeTransportKind,
) -> bool {
    if let Some(name) = &selector.name {
        if name.ends_with(":*") {
            let prefix = &name[..name.len() - 1];
            if !port_name.starts_with(prefix) || port_name.len() <= prefix.len() {
                return false;
            }
        } else if name != port_name {
            return false;
        }
    }
    if let Some(direction) = &selector.direction {
        let actual = match package_channel.direction {
            ChannelDirection::Input => "input",
            ChannelDirection::Output => "output",
        };
        if direction != actual {
            return false;
        }
    }
    if let Some(selected_transport) = selector.transport {
        if selected_transport != transport {
            return false;
        }
    }
    true
}
