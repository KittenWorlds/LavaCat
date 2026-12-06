//! Fail-closed checks for the native build, independent of FFmpeg bindings.

/// Require explicit LGPL-only, shared-library build switches and no protocols.
///
/// FFmpeg's legal checklist recommends dynamic linking and disabling GPL and
/// nonfree components. This probe also rejects version3 and network protocols.
pub fn validate_configuration(configuration: &str, license: &str) -> Result<(), String> {
    let tokens: Vec<_> = configuration.split_ascii_whitespace().collect();
    for flag in [
        "--disable-autodetect",
        "--disable-gpl",
        "--disable-nonfree",
        "--disable-version3",
        "--enable-shared",
        "--disable-static",
        "--disable-network",
        "--disable-protocols",
    ] {
        if !tokens.contains(&flag) {
            return Err(format!("native build is missing {flag}"));
        }
    }
    for token in &tokens {
        if [
            "--enable-autodetect",
            "--enable-gpl",
            "--enable-nonfree",
            "--enable-version3",
            "--enable-static",
            "--disable-shared",
            "--enable-network",
        ]
        .contains(token)
            || token.starts_with("--enable-protocol")
            || token.starts_with("--enable-lib")
        {
            return Err(format!("native build contains disallowed switch {token}"));
        }
    }
    if license != "LGPL version 2.1 or later" {
        return Err(format!("unexpected native license: {license}"));
    }
    Ok(())
}

/// Validate ABI compatibility before constructing any native context.
pub fn validate_version(actual: (u8, u8, u8), built: (u8, u8, u8)) -> Result<(), String> {
    if actual.0 != built.0 || actual < built {
        return Err(format!(
            "native ABI/version mismatch: {actual:?}, built against {built:?}"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const GOOD: &str = "--disable-autodetect --disable-gpl --disable-nonfree --disable-version3 --enable-shared --disable-static --disable-network --disable-protocols";
    const LGPL: &str = "LGPL version 2.1 or later";

    #[test]
    fn rejects_missing_conflicting_or_similar_flags() {
        assert!(validate_configuration(GOOD, LGPL).is_ok());
        for flag in GOOD.split_ascii_whitespace() {
            assert!(validate_configuration(&GOOD.replace(flag, ""), LGPL).is_err());
        }
        for flag in [
            "--enable-autodetect",
            "--enable-gpl",
            "--enable-nonfree",
            "--enable-version3",
            "--enable-network",
            "--enable-static",
            "--disable-shared",
            "--enable-protocol=file",
            "--enable-libx264",
        ] {
            assert!(validate_configuration(&format!("{GOOD} {flag}"), LGPL).is_err());
        }
        assert!(
            validate_configuration(&GOOD.replace("--disable-gpl", "--disable-gpl-extra"), LGPL)
                .is_err()
        );
        for license in [
            "GPL version 2 or later",
            "LGPL version 3 or later",
            "nonfree",
            "",
        ] {
            assert!(validate_configuration(GOOD, license).is_err());
        }
    }

    #[test]
    fn accepts_only_compatible_nonolder_versions() {
        assert!(validate_version((62, 3, 104), (62, 3, 104)).is_ok());
        assert!(validate_version((62, 4, 100), (62, 3, 104)).is_ok());
        assert!(validate_version((62, 3, 103), (62, 3, 104)).is_err());
        assert!(validate_version((63, 3, 104), (62, 3, 104)).is_err());
        assert!(validate_version((61, 3, 104), (62, 3, 104)).is_err());
    }
}
