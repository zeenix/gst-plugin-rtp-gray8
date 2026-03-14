mod pay;
mod depay;

use glib::prelude::StaticType;

// ── Payloader wrapper ────────────────────────────────────────────────────────

glib::wrapper! {
    pub struct RtpGray8Pay(ObjectSubclass<pay::RtpGray8Pay>)
        @extends gst_rtp::RTPBasePayload, gst::Element, gst::Object;
}

// ── Depayloader wrapper ──────────────────────────────────────────────────────

glib::wrapper! {
    pub struct RtpGray8Depay(ObjectSubclass<depay::RtpGray8Depay>)
        @extends gst_rtp::RTPBaseDepayload, gst::Element, gst::Object;
}

// ── Plugin registration ──────────────────────────────────────────────────────

fn plugin_init(plugin: &gst::Plugin) -> Result<(), glib::BoolError> {
    gst::Element::register(
        Some(plugin),
        "rtpgray8pay",
        gst::Rank::NONE,
        RtpGray8Pay::static_type(),
    )?;
    gst::Element::register(
        Some(plugin),
        "rtpgray8depay",
        gst::Rank::NONE,
        RtpGray8Depay::static_type(),
    )?;
    Ok(())
}

gst::plugin_define!(
    rtpgray8,
    env!("CARGO_PKG_DESCRIPTION"),
    plugin_init,
    concat!(env!("CARGO_PKG_VERSION")),
    "LGPL",
    env!("CARGO_PKG_NAME"),
    env!("CARGO_PKG_NAME"),
    env!("CARGO_PKG_REPOSITORY"),
    "2025-01-01"
);
