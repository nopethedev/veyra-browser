//! Shared primitives for the Veyra browser engine.
//!
//! Nothing in here depends on a browser engine, a webview or a rendering
//! framework: these are the geometric, colour and URL primitives that the
//! networking, HTML, CSS, layout, paint and scripting subsystems all agree on.

pub mod color;
pub mod geom;
pub mod json;
pub mod textedit;
pub mod url;
pub mod util;

pub use color::{BuiltinProfile, Color, ColorProfiles, ColorSpace, ColorValue, HueInterpolation};
pub use geom::{Edges, Point, Rect, Size};
pub use textedit::{EditCommand, TextEdit};
pub use url::Url;

/// The user-visible version string.
pub const VEYRA_VERSION: &str = "0.1.0";
/// The token a server sees in `User-Agent`.
///
/// Veyra ships a realistic Chrome token because a large share of sites serve
/// reduced or broken markup to unknown browsers (Google in particular serves
/// its basic HTML page). The same string is exposed as
/// `navigator.userAgent`, so both views of the browser agree.
pub const USER_AGENT: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36";

/// The `Sec-CH-UA` client hint that must agree with `USER_AGENT`. Bing serves
/// a different (mobile grid) search box when the UA version is older than the
/// one its client hints report, which made the homepage 215px wider than
/// Chromium's.
pub const SEC_CH_UA: &str = "\"Chromium\";v=\"159\", \"Google Chrome\";v=\"159\", \"Not_A Brand\";v=\"24\"";

#[cfg(target_os = "macos")]
pub const SEC_CH_PLATFORM: &str = "\"macOS\"";
#[cfg(target_os = "windows")]
pub const SEC_CH_PLATFORM: &str = "\"Windows\"";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub const SEC_CH_PLATFORM: &str = "\"Linux\"";
