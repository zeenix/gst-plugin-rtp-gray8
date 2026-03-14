// RFC 4175 depayloader for GRAY8 raw video.
//
// Accumulates scan-line segments across RTP packets into a frame buffer.
// Emits a complete gst::Buffer when the RTP marker bit is set (end of frame).
//
// Packet loss handling: if a packet is lost the frame will have stale (zeroed
// on first frame, previous frame data thereafter) scan lines. This matches the
// behaviour of the upstream rtpvrawdepay element.

use glib::subclass::prelude::*;
use gst::prelude::*;
use gst::subclass::prelude::*;
use gst_rtp::subclass::prelude::*;
use once_cell::sync::Lazy;
use std::sync::Mutex;

static CAT: Lazy<gst::DebugCategory> = Lazy::new(|| {
    gst::DebugCategory::new(
        "rtpgray8depay",
        gst::DebugColorFlags::empty(),
        Some("RTP GRAY8 Depayloader"),
    )
});

struct State {
    width: u32,
    height: u32,
    /// Accumulation buffer — one byte per pixel, row-major.
    frame: Vec<u8>,
    /// Whether we've pushed src caps downstream yet.
    caps_sent: bool,
}

pub struct RtpGray8Depay {
    state: Mutex<Option<State>>,
}

impl Default for RtpGray8Depay {
    fn default() -> Self {
        Self { state: Mutex::new(None) }
    }
}

#[glib::object_subclass]
impl ObjectSubclass for RtpGray8Depay {
    const NAME: &'static str = "GstRtpGray8Depay";
    type Type = super::RtpGray8Depay;
    type ParentType = gst_rtp::RTPBaseDepayload;
}

impl ObjectImpl for RtpGray8Depay {}
impl GstObjectImpl for RtpGray8Depay {}

impl ElementImpl for RtpGray8Depay {
    fn metadata() -> Option<&'static gst::subclass::ElementMetadata> {
        static META: Lazy<gst::subclass::ElementMetadata> = Lazy::new(|| {
            gst::subclass::ElementMetadata::new(
                "RTP GRAY8 Video Depayloader",
                "Codec/Depayloader/Network/RTP",
                "Depayload raw GRAY8 video from RTP (RFC 4175)",
                env!("CARGO_PKG_AUTHORS"),
            )
        });
        Some(&*META)
    }

    fn pad_templates() -> &'static [gst::PadTemplate] {
        static TEMPLATES: Lazy<Vec<gst::PadTemplate>> = Lazy::new(|| {
            // Sink: accept any RTP — let base class + set_caps handle the rest.
            let sink = gst::PadTemplate::new(
                "sink",
                gst::PadDirection::Sink,
                gst::PadPresence::Always,
                &gst::Caps::builder("application/x-rtp").build(),
            )
            .unwrap();
            let src = gst::PadTemplate::new(
                "src",
                gst::PadDirection::Src,
                gst::PadPresence::Always,
                &gst_video::VideoCapsBuilder::new()
                    .format(gst_video::VideoFormat::Gray8)
                    .build(),
            )
            .unwrap();
            vec![sink, src]
        });
        TEMPLATES.as_ref()
    }
}

impl RTPBaseDepayloadImpl for RtpGray8Depay {
    fn set_caps(&self, _caps: &gst::Caps) -> Result<(), gst::LoggableError> {
        // Width/height are embedded in each packet header — we initialize state
        // lazily on the first packet rather than from caps.
        Ok(())
    }

    fn process_rtp_packet(
        &self,
        rtp: &gst_rtp::RTPBuffer<gst_rtp::rtp_buffer::Readable>,
    ) -> Option<gst::Buffer> {
        let payload = rtp.payload().ok()?;

        if payload.len() < 6 {
            gst::warning!(CAT, imp = self, "Packet too short");
            return None;
        }

        // Bytes 0-1: extended sequence number (unused for reorder — RTP seq handles that).
        // Bytes 2-3: frame width, bytes 4-5: frame height (both u16 big-endian).
        let pkt_width  = u16::from_be_bytes([payload[2], payload[3]]) as u32;
        let pkt_height = u16::from_be_bytes([payload[4], payload[5]]) as u32;
        let mut off = 6usize;

        let mut guard = self.state.lock().unwrap();

        // Initialize (or reinitialize on resolution change) from packet dims.
        let needs_init = guard.as_ref()
            .map(|s| s.width != pkt_width || s.height != pkt_height)
            .unwrap_or(true);
        if needs_init {
            *guard = Some(State {
                width: pkt_width,
                height: pkt_height,
                frame: vec![0u8; (pkt_width * pkt_height) as usize],
                caps_sent: false,
            });
        }

        let state = guard.as_mut()?;
        let width = state.width as usize;
        let height = state.height as usize;
        let frame = &mut state.frame;

        // Parse all scan-line entries in this packet.
        loop {
            if off + 6 > payload.len() {
                gst::warning!(CAT, imp = self, "Truncated scan-line header at offset {off}");
                break;
            }

            let len = u16::from_be_bytes([payload[off], payload[off + 1]]) as usize;
            let ln_field = u16::from_be_bytes([payload[off + 2], payload[off + 3]]);
            let more = (ln_field & 0x8000) != 0; // C bit
            let line_no = (ln_field & 0x7FFF) as usize;
            // F bit (bit 15 of offset word) is field-id for interlaced — ignore for progressive.
            let px_offset =
                (u16::from_be_bytes([payload[off + 4], payload[off + 5]]) & 0x7FFF) as usize;
            off += 6;

            if off + len > payload.len() {
                gst::warning!(CAT, imp = self, "Scan-line data truncated (line {line_no})");
                break;
            }

            if line_no < height {
                let dst = line_no * width + px_offset;
                let end = dst + len;
                if end <= frame.len() {
                    frame[dst..end].copy_from_slice(&payload[off..off + len]);
                } else {
                    gst::warning!(CAT, imp = self, "Scan-line out of bounds (line {line_no}, offset {px_offset}, len {len})");
                }
            }

            off += len;

            if !more {
                break;
            }
        }

        // Marker bit signals end of frame — emit the accumulated buffer.
        if rtp.is_marker() {
            if !state.caps_sent {
                let src_caps = gst_video::VideoInfo::builder(
                    gst_video::VideoFormat::Gray8,
                    state.width,
                    state.height,
                )
                .build()
                .ok()?
                .to_caps()
                .ok()?;
                self.obj()
                    .static_pad("src")
                    .unwrap()
                    .push_event(gst::event::Caps::new(&src_caps));
                state.caps_sent = true;
            }
            let frame_size = width * height;
            let mut out = gst::Buffer::with_size(frame_size).ok()?;
            {
                let buf_mut = out.get_mut().unwrap();
                buf_mut.set_pts(rtp.buffer().pts());
                buf_mut.set_dts(rtp.buffer().dts());
                let mut map = buf_mut.map_writable().ok()?;
                map.as_mut_slice().copy_from_slice(&frame[..frame_size]);
            }
            Some(out)
        } else {
            None
        }
    }
}
