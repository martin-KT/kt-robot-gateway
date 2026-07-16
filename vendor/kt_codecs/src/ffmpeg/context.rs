use std::{env, ffi::CString, ptr};

use crate::H264EncoderOptions;
use anyhow::{anyhow, Result};
use ffmpeg_sys_next as ff;
use kt_messages::generated::vision_sample_generated::bow::data::CompressionFormat;

pub(super) fn ff_err(code: i32, what: &str) -> anyhow::Error {
    anyhow!("{what} failed with FFmpeg error {code}")
}

unsafe fn av_opt_set_str(obj: *mut std::ffi::c_void, name: &str, value: &str) -> Result<()> {
    let name = CString::new(name)?;
    let value = CString::new(value)?;
    let rc = ff::av_opt_set(obj, name.as_ptr(), value.as_ptr(), 0);
    if rc < 0 {
        return Err(ff_err(rc, "av_opt_set"));
    }
    Ok(())
}

pub(super) fn codec_id(compression: CompressionFormat) -> Option<ff::AVCodecID> {
    match compression {
        CompressionFormat::H264 => Some(ff::AVCodecID::AV_CODEC_ID_H264),
        CompressionFormat::H265 => Some(ff::AVCodecID::AV_CODEC_ID_HEVC),
        CompressionFormat::VP8 => Some(ff::AVCodecID::AV_CODEC_ID_VP8),
        CompressionFormat::VP9 => Some(ff::AVCodecID::AV_CODEC_ID_VP9),
        _ => None,
    }
}

pub(super) fn compression_for_codec_id(codec_id: ff::AVCodecID) -> CompressionFormat {
    match codec_id {
        ff::AVCodecID::AV_CODEC_ID_HEVC => CompressionFormat::H265,
        ff::AVCodecID::AV_CODEC_ID_VP8 => CompressionFormat::VP8,
        ff::AVCodecID::AV_CODEC_ID_VP9 => CompressionFormat::VP9,
        _ => CompressionFormat::H264,
    }
}

pub(super) struct DecoderContext {
    ctx: *mut ff::AVCodecContext,
}

unsafe impl Send for DecoderContext {}

impl DecoderContext {
    pub(super) fn new(codec_id: ff::AVCodecID, codec_header: &[u8]) -> Result<Self> {
        unsafe {
            let codec = ff::avcodec_find_decoder(codec_id);
            if codec.is_null() {
                return Err(anyhow!(
                    "FFmpeg decoder not found for codec id {codec_id:?}"
                ));
            }
            let ctx = ff::avcodec_alloc_context3(codec);
            if ctx.is_null() {
                return Err(anyhow!("avcodec_alloc_context3 returned null"));
            }
            if !codec_header.is_empty() {
                let padded_len = codec_header.len() + ff::AV_INPUT_BUFFER_PADDING_SIZE as usize;
                let extradata = ff::av_mallocz(padded_len) as *mut u8;
                if extradata.is_null() {
                    ff::avcodec_free_context(&mut (ctx as *mut _));
                    return Err(anyhow!("av_mallocz returned null for decoder extradata"));
                }
                ptr::copy_nonoverlapping(codec_header.as_ptr(), extradata, codec_header.len());
                (*ctx).extradata = extradata;
                (*ctx).extradata_size = codec_header.len() as i32;
            }
            let rc = ff::avcodec_open2(ctx, codec, ptr::null_mut());
            if rc < 0 {
                ff::avcodec_free_context(&mut (ctx as *mut _));
                return Err(ff_err(rc, "avcodec_open2"));
            }
            Ok(Self { ctx })
        }
    }

    pub(super) fn decode_one(&mut self, payload: &[u8], pts: i64) -> Result<Option<Frame>> {
        unsafe {
            let pkt = ff::av_packet_alloc();
            if pkt.is_null() {
                return Err(anyhow!("av_packet_alloc returned null"));
            }
            let rc = ff::av_new_packet(pkt, payload.len() as i32);
            if rc < 0 {
                ff::av_packet_free(&mut (pkt as *mut _));
                return Err(ff_err(rc, "av_new_packet"));
            }
            ptr::copy_nonoverlapping(payload.as_ptr(), (*pkt).data, payload.len());
            (*pkt).pts = pts;
            (*pkt).dts = pts;
            let rc = ff::avcodec_send_packet(self.ctx, pkt);
            ff::av_packet_free(&mut (pkt as *mut _));
            if rc < 0 {
                return Err(ff_err(rc, "avcodec_send_packet"));
            }

            let frame = ff::av_frame_alloc();
            if frame.is_null() {
                return Err(anyhow!("av_frame_alloc returned null"));
            }
            let rc = ff::avcodec_receive_frame(self.ctx, frame);
            if rc == ff::AVERROR(ff::EAGAIN) || rc == ff::AVERROR_EOF {
                ff::av_frame_free(&mut (frame as *mut _));
                return Ok(None);
            }
            if rc < 0 {
                ff::av_frame_free(&mut (frame as *mut _));
                return Err(ff_err(rc, "avcodec_receive_frame"));
            }
            Ok(Some(Frame { ptr: frame }))
        }
    }
}

impl Drop for DecoderContext {
    fn drop(&mut self) {
        unsafe {
            ff::avcodec_free_context(&mut self.ctx);
        }
    }
}

pub(super) struct Frame {
    ptr: *mut ff::AVFrame,
}

impl Frame {
    pub(super) fn to_rgb24(&self) -> Result<(u32, u32, Vec<u8>)> {
        unsafe {
            let frame = &*self.ptr;
            let width = frame.width;
            let height = frame.height;
            if width <= 0 || height <= 0 {
                return Err(anyhow!(
                    "decoded frame has invalid dimensions {width}x{height}"
                ));
            }

            let sws = ff::sws_getContext(
                width,
                height,
                std::mem::transmute::<i32, ff::AVPixelFormat>(frame.format),
                width,
                height,
                ff::AVPixelFormat::AV_PIX_FMT_RGB24,
                ff::SWS_BILINEAR,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            );
            if sws.is_null() {
                return Err(anyhow!("sws_getContext returned null"));
            }

            let mut rgb = vec![0u8; width as usize * height as usize * 3];
            let mut dst_data: [*mut u8; 4] = [ptr::null_mut(); 4];
            let mut dst_linesize: [i32; 4] = [0; 4];
            dst_data[0] = rgb.as_mut_ptr();
            dst_linesize[0] = width * 3;

            let scaled = ff::sws_scale(
                sws,
                frame.data.as_ptr() as *const *const u8,
                frame.linesize.as_ptr(),
                0,
                height,
                dst_data.as_mut_ptr(),
                dst_linesize.as_mut_ptr(),
            );
            ff::sws_freeContext(sws);
            if scaled != height {
                return Err(anyhow!("sws_scale returned {scaled}, expected {height}"));
            }

            Ok((width as u32, height as u32, rgb))
        }
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        unsafe {
            ff::av_frame_free(&mut self.ptr);
        }
    }
}

pub(super) struct EncoderContext {
    ctx: *mut ff::AVCodecContext,
    codec_header: Vec<u8>,
}

unsafe impl Send for EncoderContext {}

impl EncoderContext {
    pub(super) fn new(
        codec_id: ff::AVCodecID,
        width: u32,
        height: u32,
        h264_options: &H264EncoderOptions,
    ) -> Result<Self> {
        unsafe {
            let codec = ff::avcodec_find_encoder(codec_id);
            if codec.is_null() {
                return Err(anyhow!(
                    "FFmpeg encoder not found for codec id {codec_id:?}"
                ));
            }
            let ctx = ff::avcodec_alloc_context3(codec);
            if ctx.is_null() {
                return Err(anyhow!("avcodec_alloc_context3 returned null"));
            }
            let fps = h264_options
                .fps
                .or_else(|| env_u32("KT_H264_FPS"))
                .or_else(|| env_u32("KT_SOURCE_HZ"))
                .unwrap_or(30)
                .clamp(1, 240);
            (*ctx).width = width as i32;
            (*ctx).height = height as i32;
            (*ctx).time_base = ff::AVRational {
                num: 1,
                den: fps as i32,
            };
            (*ctx).pkt_timebase = ff::AVRational {
                num: 1,
                den: fps as i32,
            };
            (*ctx).framerate = ff::AVRational {
                num: fps as i32,
                den: 1,
            };
            (*ctx).bit_rate = h264_options
                .bitrate_bps
                .or_else(|| env_i64("KT_H264_BITRATE_BPS"))
                .unwrap_or(4_000_000)
                .max(1);
            (*ctx).flags |= ff::AV_CODEC_FLAG_GLOBAL_HEADER as i32;
            (*ctx).flags |= ff::AV_CODEC_FLAG_LOW_DELAY as i32;
            let keyframe_interval = h264_options
                .keyframe_interval_frames
                .or_else(|| env_i32("KT_H264_KEYFRAME_INTERVAL_FRAMES"))
                .filter(|value| *value > 0)
                .unwrap_or(300);
            (*ctx).gop_size = keyframe_interval;
            (*ctx).keyint_min = keyframe_interval;
            (*ctx).max_b_frames = 0;
            (*ctx).pix_fmt = ff::AVPixelFormat::AV_PIX_FMT_YUV420P;
            (*ctx).thread_count = 1;

            let priv_data = (*ctx).priv_data;
            if !priv_data.is_null() {
                let preset = h264_options
                    .preset
                    .clone()
                    .or_else(|| env::var("KT_H264_PRESET").ok())
                    .unwrap_or_else(|| "ultrafast".to_string());
                let tune = h264_options
                    .tune
                    .clone()
                    .or_else(|| env::var("KT_H264_TUNE").ok())
                    .unwrap_or_else(|| "zerolatency".to_string());
                let _ = av_opt_set_str(priv_data, "preset", &preset);
                let _ = av_opt_set_str(priv_data, "tune", &tune);
                let _ = av_opt_set_str(priv_data, "x264-params", &format!(
                    "keyint={keyframe_interval}:min-keyint={keyframe_interval}:scenecut=0:repeat-headers=1"
                ));
            }

            let rc = ff::avcodec_open2(ctx, codec, ptr::null_mut());
            if rc < 0 {
                ff::avcodec_free_context(&mut (ctx as *mut _));
                return Err(ff_err(rc, "avcodec_open2"));
            }
            let codec_header = if !(*ctx).extradata.is_null() && (*ctx).extradata_size > 0 {
                std::slice::from_raw_parts((*ctx).extradata, (*ctx).extradata_size as usize)
                    .to_vec()
            } else {
                Vec::new()
            };
            Ok(Self { ctx, codec_header })
        }
    }

    pub(super) fn codec_header(&self) -> &[u8] {
        &self.codec_header
    }

    pub(super) fn encode_rgb24(
        &mut self,
        rgb: &[u8],
        width: u32,
        height: u32,
        pts: i64,
    ) -> Result<Vec<u8>> {
        unsafe {
            let frame = ff::av_frame_alloc();
            if frame.is_null() {
                return Err(anyhow!("av_frame_alloc returned null"));
            }
            (*frame).format = ff::AVPixelFormat::AV_PIX_FMT_YUV420P as i32;
            (*frame).width = width as i32;
            (*frame).height = height as i32;
            (*frame).pts = pts;
            let rc = ff::av_frame_get_buffer(frame, 32);
            if rc < 0 {
                ff::av_frame_free(&mut (frame as *mut _));
                return Err(ff_err(rc, "av_frame_get_buffer"));
            }
            let rc = ff::av_frame_make_writable(frame);
            if rc < 0 {
                ff::av_frame_free(&mut (frame as *mut _));
                return Err(ff_err(rc, "av_frame_make_writable"));
            }

            let sws = ff::sws_getContext(
                width as i32,
                height as i32,
                ff::AVPixelFormat::AV_PIX_FMT_RGB24,
                width as i32,
                height as i32,
                ff::AVPixelFormat::AV_PIX_FMT_YUV420P,
                ff::SWS_BILINEAR,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            );
            if sws.is_null() {
                ff::av_frame_free(&mut (frame as *mut _));
                return Err(anyhow!("sws_getContext returned null"));
            }

            let src_data = [rgb.as_ptr(), ptr::null(), ptr::null(), ptr::null()];
            let src_linesize = [(width * 3) as i32, 0, 0, 0];
            let scaled = ff::sws_scale(
                sws,
                src_data.as_ptr(),
                src_linesize.as_ptr(),
                0,
                height as i32,
                (*frame).data.as_mut_ptr(),
                (*frame).linesize.as_mut_ptr(),
            );
            ff::sws_freeContext(sws);
            if scaled != height as i32 {
                ff::av_frame_free(&mut (frame as *mut _));
                return Err(anyhow!("sws_scale returned {scaled}, expected {height}"));
            }

            let rc = ff::avcodec_send_frame(self.ctx, frame);
            ff::av_frame_free(&mut (frame as *mut _));
            if rc < 0 {
                return Err(ff_err(rc, "avcodec_send_frame"));
            }

            let mut out = Vec::new();
            self.receive_packets(&mut out)?;
            Ok(out)
        }
    }

    pub(super) fn flush(&mut self) -> Result<Vec<u8>> {
        unsafe {
            let rc = ff::avcodec_send_frame(self.ctx, ptr::null());
            if rc < 0 && rc != ff::AVERROR_EOF {
                return Err(ff_err(rc, "avcodec_send_frame(flush)"));
            }
            let mut out = Vec::new();
            self.receive_packets(&mut out)?;
            Ok(out)
        }
    }

    unsafe fn receive_packets(&mut self, out: &mut Vec<u8>) -> Result<()> {
        loop {
            let pkt = ff::av_packet_alloc();
            if pkt.is_null() {
                return Err(anyhow!("av_packet_alloc returned null"));
            }
            let rc = ff::avcodec_receive_packet(self.ctx, pkt);
            if rc == ff::AVERROR(ff::EAGAIN) || rc == ff::AVERROR_EOF {
                ff::av_packet_free(&mut (pkt as *mut _));
                break;
            }
            if rc < 0 {
                ff::av_packet_free(&mut (pkt as *mut _));
                return Err(ff_err(rc, "avcodec_receive_packet"));
            }
            if (*pkt).size > 0 && !(*pkt).data.is_null() {
                out.extend_from_slice(std::slice::from_raw_parts(
                    (*pkt).data,
                    (*pkt).size as usize,
                ));
            }
            ff::av_packet_free(&mut (pkt as *mut _));
        }
        Ok(())
    }
}

fn env_i64(name: &str) -> Option<i64> {
    env::var(name).ok().and_then(|value| value.parse().ok())
}

fn env_i32(name: &str) -> Option<i32> {
    env::var(name).ok().and_then(|value| value.parse().ok())
}

fn env_u32(name: &str) -> Option<u32> {
    env::var(name)
        .ok()
        .and_then(|value| value.parse::<f64>().ok())
        .map(|value| value.round().max(1.0) as u32)
}

impl Drop for EncoderContext {
    fn drop(&mut self) {
        unsafe {
            ff::avcodec_free_context(&mut self.ctx);
        }
    }
}
