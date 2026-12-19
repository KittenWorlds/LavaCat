//! WebAuthn Level 3 §§5–6 browser client. ES256, top-level contexts, no
//! enterprise attestation, PIN UI, extensions, hybrid or conditional mediation.
//! The relying party verifies signatures. The client validates returned fields
//! and RP binding and exposes anonymized ("none") attestation.
//!
//! The deterministic authenticator is restricted to explicit tests. Production
//! code must never select it implicitly, including on hardware failure.
#![forbid(unsafe_code)]

#[cfg(feature = "client")]
mod client;
#[cfg(feature = "client")]
mod data;
#[cfg(feature = "client")]
pub use client::*;
#[cfg(feature = "test-authenticator")]
mod test_authenticator;
#[cfg(feature = "test-authenticator")]
pub use test_authenticator::VirtualAuthenticator;

#[cfg(all(
    feature = "ctap-hid",
    any(target_os = "linux", target_os = "macos", windows)
))]
mod ctap_hid;
#[cfg(all(
    feature = "ctap-hid",
    any(target_os = "linux", target_os = "macos", windows)
))]
pub use ctap_hid::UsbAuthenticator;

#[cfg(all(feature = "platform-windows", windows))]
mod platform_windows;
#[cfg(all(feature = "platform-windows", windows))]
pub use platform_windows::WindowsHello;
