use super::*;
use bytes::Bytes;
use kt_common::ChannelName;
use kt_messages::vision::vision_sample::VisionSampleMeta;

fn input_session() -> FfmpegDecodeSession {
    let mut session = FfmpegDecodeSession::new(CodecChannelConfig {
        channel: ChannelName::from("in"),
        datatype: kt_messages::datatypes::VISION_IMAGE_SAMPLE.to_string(),
        options: CodecOptions::default(),
    })
    .unwrap();
    session.setup().unwrap();
    session
}

fn output_session() -> FfmpegEncodeSession {
    let mut session = FfmpegEncodeSession::new(CodecChannelConfig {
        channel: ChannelName::from("out"),
        datatype: kt_messages::datatypes::VISION_IMAGE_SAMPLE.to_string(),
        options: CodecOptions::default(),
    })
    .unwrap();
    session.setup().unwrap();
    session
}

fn decode_with_session(session: &mut FfmpegDecodeSession, bytes: Bytes) -> Result<Bytes> {
    Ok(session
        .decode(NamedInput {
            channel: ChannelName::from("in"),
            value: MessageFrame::new(bytes),
        })?
        .value
        .bytes)
}

fn encode_with_session(session: &mut FfmpegEncodeSession, bytes: Bytes) -> Result<Bytes> {
    Ok(session
        .encode(NamedOutput {
            channel: ChannelName::from("out"),
            value: MessageFrame::new(bytes),
        })?
        .value
        .bytes)
}

#[test]
fn raw_vision_sample_passes_through() {
    let bytes = vision_sample::build(
        &[1, 2, 3],
        &VisionSampleMeta {
            compression: CompressionFormat::RAW,
            width: 1,
            height: 1,
            channels: 3,
            ..Default::default()
        },
    );
    let out = decode_with_session(&mut input_session(), bytes.clone()).unwrap();
    assert_eq!(out, bytes);
}

#[test]
fn non_vision_payload_passes_through() {
    let out =
        decode_with_session(&mut input_session(), Bytes::from_static(b"not-flatbuffer")).unwrap();
    assert_eq!(out, Bytes::from_static(b"not-flatbuffer"));
}

#[test]
fn already_compressed_vision_sample_encode_passes_through() {
    let bytes = vision_sample::build(
        &[1, 2, 3],
        &VisionSampleMeta {
            compression: CompressionFormat::H264,
            width: 1,
            height: 1,
            channels: 1,
            ..Default::default()
        },
    );
    let out = encode_with_session(&mut output_session(), bytes.clone()).unwrap();
    assert_eq!(out, bytes);
}

#[test]
fn session_requires_setup_before_use() {
    let mut session = FfmpegDecodeSession::new(CodecChannelConfig {
        channel: ChannelName::from("in"),
        datatype: kt_messages::datatypes::VISION_IMAGE_SAMPLE.to_string(),
        options: CodecOptions::default(),
    })
    .unwrap();
    let err = session
        .decode(NamedInput {
            channel: ChannelName::from("in"),
            value: MessageFrame::new(Bytes::from_static(b"not-flatbuffer")),
        })
        .unwrap_err();
    assert!(err.to_string().contains("used before setup"));
}

#[test]
fn ffmpeg_session_rejects_unsupported_datatype_at_open() {
    let err = match FfmpegDecodeSession::new(CodecChannelConfig {
        channel: ChannelName::from("audio"),
        datatype: "kt/audio/opus_sample".to_string(),
        options: CodecOptions::default(),
    }) {
        Ok(_) => panic!("unsupported datatype unexpectedly opened an FFmpeg session"),
        Err(err) => err,
    };
    assert!(err
        .to_string()
        .contains("FFmpeg codec does not support datatype 'kt/audio/opus_sample'"));
}

#[test]
fn opus_audio_sample_session_opens_and_preserves_audio_sample() {
    let bytes = audio_sample::build(
        &[1, 2, 3, 4],
        &audio_sample::AudioSampleMeta {
            source: "mic",
            channels: 1,
            sample_rate: 48_000,
            num_samples: 4,
            compression: AudioCompressionFormat::OPUS,
            pipeline: AudioMediaPipeline::FFMPEG,
            ..Default::default()
        },
    );

    let mut decoder = FfmpegDecodeSession::new(CodecChannelConfig {
        channel: ChannelName::from("mic"),
        datatype: kt_messages::datatypes::AUDITION_AUDIO_SAMPLE.to_string(),
        options: CodecOptions::default(),
    })
    .unwrap();
    decoder.setup().unwrap();
    let decoded = decoder
        .decode(NamedInput {
            channel: ChannelName::from("mic"),
            value: MessageFrame::new(bytes.clone()),
        })
        .unwrap();
    assert_eq!(decoded.value.bytes, bytes);
    let decoded_sample = audio_sample::read(&decoded.value.bytes).unwrap();
    assert_eq!(decoded_sample.compression(), AudioCompressionFormat::OPUS);
    assert_eq!(decoded_sample.pipeline(), AudioMediaPipeline::FFMPEG);
    decoder.close().unwrap();

    let mut encoder = FfmpegEncodeSession::new(CodecChannelConfig {
        channel: ChannelName::from("speaker"),
        datatype: kt_messages::datatypes::AUDITION_AUDIO_SAMPLE.to_string(),
        options: CodecOptions::default(),
    })
    .unwrap();
    encoder.setup().unwrap();
    let encoded = encoder
        .encode(NamedOutput {
            channel: ChannelName::from("speaker"),
            value: MessageFrame::new(bytes.clone()),
        })
        .unwrap();
    assert_eq!(encoded.value.bytes, bytes);
    encoder.close().unwrap();
}

#[test]
fn raw_rgb_vision_sample_encodes_when_ffmpeg_encoder_is_available() {
    let width = 16;
    let height = 16;
    let rgb = vec![128u8; width * height * 3];
    let bytes = vision_sample::build(
        &rgb,
        &VisionSampleMeta {
            compression: CompressionFormat::RAW,
            image_type: ImageType::RGB,
            width: width as u32,
            height: height as u32,
            channels: 3,
            frame_number: 7,
            ..Default::default()
        },
    );

    let mut session = output_session();
    let out = match encode_with_session(&mut session, bytes.clone()) {
        Ok(out) => out,
        Err(err)
            if err.to_string().contains("FFmpeg encoder not found")
                || err.to_string().contains("avcodec_open2 failed") =>
        {
            eprintln!("skipping encode assertion; local FFmpeg encoder unavailable: {err}");
            return;
        }
        Err(err) => panic!("unexpected encode error: {err:?}"),
    };

    if out == bytes {
        eprintln!("skipping encode assertion; local FFmpeg encoder produced no packet");
        return;
    }

    let sample = vision_sample::read(&out).unwrap();
    assert_eq!(sample.compression(), CompressionFormat::H264);
    assert_eq!(sample.pipeline(), MediaPipeline::FFMPEG);
    assert!(!vision_sample::compressed_data(&sample).unwrap().is_empty());
    assert!(!vision_sample::codec_header(&sample).is_empty());
}

#[test]
fn raw_rgb_vision_sample_encode_decode_round_trips_shape_when_ffmpeg_is_available() {
    let width = 16;
    let height = 16;
    let rgb = vec![96u8; width * height * 3];
    let bytes = vision_sample::build(
        &rgb,
        &VisionSampleMeta {
            compression: CompressionFormat::RAW,
            image_type: ImageType::RGB,
            width: width as u32,
            height: height as u32,
            channels: 3,
            frame_number: 9,
            ..Default::default()
        },
    );

    let mut encoder = output_session();
    let encoded = match encode_with_session(&mut encoder, bytes.clone()) {
        Ok(out) if out != bytes => out,
        Ok(_) => {
            eprintln!("skipping round-trip assertion; local FFmpeg encoder produced no packet");
            return;
        }
        Err(err)
            if err.to_string().contains("FFmpeg encoder not found")
                || err.to_string().contains("avcodec_open2 failed") =>
        {
            eprintln!("skipping round-trip assertion; local FFmpeg encoder unavailable: {err}");
            return;
        }
        Err(err) => panic!("unexpected encode error: {err:?}"),
    };
    let decoded = decode_with_session(&mut input_session(), encoded).unwrap();
    let sample = vision_sample::read(&decoded).unwrap();
    assert_eq!(sample.compression(), CompressionFormat::RAW);
    assert_eq!(sample.image_type(), ImageType::RGB);
    assert_eq!(sample.pipeline(), MediaPipeline::FFMPEG);
    let shape: Vec<u32> = sample.data_shape().unwrap().iter().collect();
    assert_eq!(shape, vec![height as u32, width as u32, 3]);
    assert_eq!(
        vision_sample::compressed_data(&sample).unwrap().len(),
        width * height * 3
    );
}

#[test]
fn raw_rgb_vision_sample_encode_session_accepts_two_frames_before_close() {
    let width = 16;
    let height = 16;
    let rgb = vec![64u8; width * height * 3];
    let mut session = output_session();

    for frame_number in [1, 2] {
        let bytes = vision_sample::build(
            &rgb,
            &VisionSampleMeta {
                compression: CompressionFormat::RAW,
                image_type: ImageType::RGB,
                width: width as u32,
                height: height as u32,
                channels: 3,
                frame_number,
                ..Default::default()
            },
        );
        match encode_with_session(&mut session, bytes) {
            Ok(_) => {}
            Err(err)
                if err.to_string().contains("FFmpeg encoder not found")
                    || err.to_string().contains("avcodec_open2 failed") =>
            {
                eprintln!("skipping two-frame assertion; local FFmpeg encoder unavailable: {err}");
                return;
            }
            Err(err) => panic!("unexpected encode error on frame {frame_number}: {err:?}"),
        }
    }
    session.close().unwrap();
}
