//! Page-side browser code. A document, its script realm and layout are
//! installed and updated together in the runner (HTML §§8, 13).
#![forbid(unsafe_code)]

#[cfg(feature = "media")]
pub mod media;
#[cfg(feature = "pipeline")]
pub mod pipeline;
#[cfg(feature = "resources")]
pub mod resources;
#[cfg(feature = "session")]
pub mod script;
#[cfg(feature = "svg")]
pub mod svg;

#[cfg(feature = "selection")]
pub mod selection;
