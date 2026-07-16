use std::ffi::CStr;

use anyhow::{bail, Context, Result};
use serde::Serialize;

const REQUIRED_CONFIGURATION: [&str; 5] = [
    "--enable-gpl",
    "--enable-nonfree",
    "--enable-libx264",
    "--enable-libvpx",
    "--enable-zlib",
];
const EXPECTED_AVCODEC: LibraryVersion = LibraryVersion::new(58, 134, 100);
const EXPECTED_AVUTIL: LibraryVersion = LibraryVersion::new(56, 70, 100);
const EXPECTED_SWSCALE: LibraryVersion = LibraryVersion::new(5, 9, 100);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
struct LibraryVersion {
    major: u8,
    minor: u8,
    micro: u8,
}

impl LibraryVersion {
    const fn new(major: u8, minor: u8, micro: u8) -> Self {
        Self {
            major,
            minor,
            micro,
        }
    }

    fn from_packed(value: u32) -> Self {
        Self::new(
            ((value >> 16) & 0xff) as u8,
            ((value >> 8) & 0xff) as u8,
            (value & 0xff) as u8,
        )
    }

    fn dotted(self) -> String {
        format!("{}.{}.{}", self.major, self.minor, self.micro)
    }
}

#[derive(Debug, Serialize)]
struct SelfTestReport {
    status: &'static str,
    component: &'static str,
    avcodec: LibraryVersion,
    avutil: LibraryVersion,
    swscale: LibraryVersion,
    configuration_features: [&'static str; 5],
    h264_decoder_available: bool,
}

pub(crate) fn run(json: bool) -> Result<()> {
    let report = inspect_ffmpeg()?;
    if json {
        println!("{}", serde_json::to_string(&report)?);
    } else {
        println!(
            "robot_driver self-test: PASS avcodec={} avutil={} swscale={} features={}",
            report.avcodec.dotted(),
            report.avutil.dotted(),
            report.swscale.dotted(),
            report.configuration_features.join(",")
        );
    }
    Ok(())
}

fn inspect_ffmpeg() -> Result<SelfTestReport> {
    // SAFETY: these functions are immutable FFmpeg version/configuration queries.
    // The configuration pointer has static lifetime in libavcodec, and the decoder
    // lookup returns a borrowed registry pointer that is never dereferenced here.
    let (avcodec, avutil, swscale, configuration, h264_decoder_available) = unsafe {
        let configuration = ffmpeg_sys_next::avcodec_configuration();
        if configuration.is_null() {
            bail!("FFmpeg avcodec configuration pointer was null");
        }
        (
            LibraryVersion::from_packed(ffmpeg_sys_next::avcodec_version()),
            LibraryVersion::from_packed(ffmpeg_sys_next::avutil_version()),
            LibraryVersion::from_packed(ffmpeg_sys_next::swscale_version()),
            CStr::from_ptr(configuration)
                .to_str()
                .context("FFmpeg avcodec configuration was not UTF-8")?,
            !ffmpeg_sys_next::avcodec_find_decoder(ffmpeg_sys_next::AVCodecID::AV_CODEC_ID_H264)
                .is_null(),
        )
    };

    verify_version("libavcodec", avcodec, EXPECTED_AVCODEC)?;
    verify_version("libavutil", avutil, EXPECTED_AVUTIL)?;
    verify_version("libswscale", swscale, EXPECTED_SWSCALE)?;
    for required in REQUIRED_CONFIGURATION {
        if !configuration
            .split_ascii_whitespace()
            .any(|value| value == required)
        {
            bail!("FFmpeg configuration is missing required feature {required}");
        }
    }
    if !h264_decoder_available {
        bail!("FFmpeg H.264 decoder is unavailable");
    }

    Ok(SelfTestReport {
        status: "ok",
        component: "robot_driver",
        avcodec,
        avutil,
        swscale,
        configuration_features: REQUIRED_CONFIGURATION,
        h264_decoder_available,
    })
}

fn verify_version(name: &str, actual: LibraryVersion, expected: LibraryVersion) -> Result<()> {
    if actual != expected {
        bail!(
            "unexpected {name} version {}; expected {}",
            actual.dotted(),
            expected.dotted()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_versions_decode_to_reviewed_ffmpeg_versions() {
        assert_eq!(LibraryVersion::from_packed(3_835_492), EXPECTED_AVCODEC);
        assert_eq!(LibraryVersion::from_packed(3_688_036), EXPECTED_AVUTIL);
        assert_eq!(LibraryVersion::from_packed(330_084), EXPECTED_SWSCALE);
    }

    #[test]
    fn mismatched_version_fails_closed() {
        let error = verify_version(
            "libavcodec",
            LibraryVersion::new(59, 0, 0),
            EXPECTED_AVCODEC,
        )
        .unwrap_err();
        assert!(error.to_string().contains("unexpected libavcodec version"));
    }
}
