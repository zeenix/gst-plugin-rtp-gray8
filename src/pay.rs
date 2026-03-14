// RFC 4175 payloader for GRAY8 raw video.
//
// Packet layout:
//   [RTP header 12B] [ext-seq 2B] [line-hdr 6B | line-data width*B] ...
//
// Line header (6 bytes, big-endian):
//   [length 16b] [C(1b) | line-no 15b] [F(1b) | px-offset 15b]
//   C = continuation bit (more line entries follow in this packet)
//   F = field id (always 0 for progressive)

use glib::subclass::prelude::*;
use gst::subclass::prelude::*;
use gst_rtp::prelude::*;
use gst_rtp::subclass::prelude::RTPBasePayloadImpl;
use once_cell::sync::Lazy;
use std::sync::Mutex;

static CAT: Lazy<gst::DebugCategory> = Lazy::new(|| {
    gst::DebugCategory::new(
        "rtpgray8pay",
        gst::DebugColorFlags::empty(),
        Some("RTP GRAY8 Payloader"),
    )
});

#[derive(Default, Clone, Copy)]
struct State {
    width: u32,
    height: u32,
}

pub struct RtpGray8Pay {
    state: Mutex<State>,
}

impl Default for RtpGray8Pay {
    fn default() -> Self {
        Self { state: Mutex::new(State::default()) }
    }
}

#[glib::object_subclass]
impl ObjectSubclass for RtpGray8Pay {
    const NAME: &'static str = "GstRtpGray8Pay";
    type Type = super::RtpGray8Pay;
    type ParentType = gst_rtp::RTPBasePayload;
}

impl ObjectImpl for RtpGray8Pay {}
impl GstObjectImpl for RtpGray8Pay {}

impl ElementImpl for RtpGray8Pay {
    fn metadata() -> Option<&'static gst::subclass::ElementMetadata> {
        static META: Lazy<gst::subclass::ElementMetadata> = Lazy::new(|| {
            gst::subclass::ElementMetadata::new(
                "RTP GRAY8 Video Payloader",
                "Codec/Payloader/Network/RTP",
                "Payload raw GRAY8 video as RTP (RFC 4175)",
                env!("CARGO_PKG_AUTHORS"),
            )
        });
        Some(&*META)
    }

    fn pad_templates() -> &'static [gst::PadTemplate] {
        static TEMPLATES: Lazy<Vec<gst::PadTemplate>> = Lazy::new(|| {
            let sink = gst::PadTemplate::new(
                "sink",
                gst::PadDirection::Sink,
                gst::PadPresence::Always,
                &gst_video::VideoCapsBuilder::new()
                    .format(gst_video::VideoFormat::Gray8)
                    .build(),
            )
            .unwrap();
            let src = gst::PadTemplate::new(
                "src",
                gst::PadDirection::Src,
                gst::PadPresence::Always,
                &gst::Caps::builder("application/x-rtp")
                    .field("media", "video")
                    .field("encoding-name", "RAW")
                    .field("clock-rate", 90000i32)
                    .field("sampling", "GRAY")
                    .field("depth", "8")
                    .build(),
            )
            .unwrap();
            vec![sink, src]
        });
        TEMPLATES.as_ref()
    }
}

impl RTPBasePayloadImpl for RtpGray8Pay {
    fn set_caps(&self, caps: &gst::Caps) -> Result<(), gst::LoggableError> {
        let info = gst_video::VideoInfo::from_caps(caps)
            .map_err(|_| gst::loggable_error!(CAT, "Failed to parse video caps"))?;

        *self.state.lock().unwrap() = State {
            width: info.width(),
            height: info.height(),
        };

        let obj = self.obj();
        obj.set_options("video", false, "RAW", 90000);
        let s = gst::Structure::builder("application/x-rtp")
            .field("media", "video")
            .field("clock-rate", 90000i32)
            .field("encoding-name", "RAW")
            .field("sampling", "GRAY")
            .field("depth", "8")
            .field("width", info.width().to_string())
            .field("height", info.height().to_string())
            .build();
        obj.set_outcaps(Some(&s))
            .map_err(|_| gst::loggable_error!(CAT, "Failed to set output caps"))
    }

    fn handle_buffer(&self, buffer: gst::Buffer) -> Result<gst::FlowSuccess, gst::FlowError> {
        let state = *self.state.lock().unwrap();
        let width = state.width as usize;
        let height = state.height as usize;

        let map = buffer.map_readable().map_err(|_| {
            gst::element_imp_error!(self, gst::StreamError::Format, ["Failed to map buffer"]);
            gst::FlowError::Error
        })?;
        let data = map.as_slice();

        let obj = self.obj();
        let mtu = obj.mtu() as usize;

        // How many complete lines fit per packet?
        // Available payload bytes = MTU - 12 (RTP hdr) - 2 (ext-seq)
        // Each line costs 6 (line-hdr) + width (pixel data)
        let per_line = 6 + width;
        let available = mtu.saturating_sub(14);
        let lines_per_pkt = (available / per_line).max(1);

        let mut list = gst::BufferList::new();
        let list_mut = list.get_mut().unwrap();

        let mut line = 0usize;
        let mut ext_seq: u16 = 0;

        while line < height {
            let n = lines_per_pkt.min(height - line);
            let payload_len = 6 + n * per_line; // 2 ext-seq + 2 width + 2 height
            let is_last_pkt = line + n >= height;

            let mut rtp_buf = obj.allocate_output_buffer(payload_len as u32, 0, 0);
            {
                let rtp_buf_mut = rtp_buf.get_mut().unwrap();
                let mut rtp = gst_rtp::RTPBuffer::from_buffer_writable(rtp_buf_mut)
                    .map_err(|_| gst::FlowError::Error)?;
                rtp.set_marker(is_last_pkt);

                let payload = rtp.payload_mut().map_err(|_| gst::FlowError::Error)?;

                // Extended sequence number + frame dimensions for self-describing packets.
                payload[0..2].copy_from_slice(&ext_seq.to_be_bytes());
                ext_seq = ext_seq.wrapping_add(1);
                payload[2..4].copy_from_slice(&(width as u16).to_be_bytes());
                payload[4..6].copy_from_slice(&(height as u16).to_be_bytes());

                let mut off = 6usize;
                for i in 0..n {
                    let ln = (line + i) as u16;
                    let len = width as u16;
                    // C bit: set on all but the last line entry in this packet
                    let c_bit: u16 = if i + 1 < n { 0x8000 } else { 0 };

                    payload[off..off + 2].copy_from_slice(&len.to_be_bytes());
                    payload[off + 2..off + 4].copy_from_slice(&(ln | c_bit).to_be_bytes());
                    payload[off + 4..off + 6].copy_from_slice(&0u16.to_be_bytes()); // px-offset=0
                    off += 6;

                    let src_off = (line + i) * width;
                    payload[off..off + width].copy_from_slice(&data[src_off..src_off + width]);
                    off += width;
                }
            }

            list_mut.add(rtp_buf);
            line += n;
        }

        obj.push_list(list)
    }
}
