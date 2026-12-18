# Versioned page distributions (#4, OQ-1)

Each executable binds one engine. Its `--manifest` option emits the ABI,
capabilities, engine, SemVer, suggested scheduling mode and SHA-256 of the
finished file. Install executable and `<filename>.runner.json` together in
the browser's `runners` directory. The executable name starts with
`lavacat-jsrunner-`. Install upgrades alongside the old version using a
distinct name. Replace the manifest last. Reload the catalog for an upgrade
without restarting the browser. The running instance can stay alive until
the replacement passes the compositor check.

The directory is trusted installation media. An installer must authenticate
releases and restrict writes. SHA-256 detects a mismatched file or partial
update, it does not authenticate the publisher. The browser ignores symlinks,
invalid file names and unknown manifest fields. Paths come from directory
entries. The manifest cannot launch an arbitrary path. Check the digest before
launch and compare the private channel hello against the manifest again.
The controller accepts a raw path for embedding and tests outside the managed
directory. No page content reaches distribution selection.

The highest [SemVer precedence](https://semver.org/spec/v2.0.0.html#spec-item-11)
per compatible engine wins. Break ties deterministically by filename. Order
the remaining packages by requested profile and engine ID. The release marks
QuickJS-NG as interactive and Boa as economy. These are configurable scheduling
preferences. They convey no claim about measured energy usage on a device.
Either package works alone.

## Dependency review

- **semver 1.0.28** (MIT / Apache-2.0, Rust 1.68) is maintained by dtolnay.
  Its parser and precedence comparator cover prerelease and build identifiers.
  Lexical comparisons misorder minor versions. Internal unsafe identifier
  storage remains in the library. No semver type crosses the controller API.
- **sha2 0.11.3** (MIT / Apache-2.0, Rust 1.88) comes from RustCrypto, also used
  by the credential facade. Streaming the file avoids loading a second copy.
  Its architecture-specific optimized code stays behind Digest. Using the
  library avoids a platform-dependent shell checksum tool at startup.
- **serde_json 1** (MIT / Apache-2.0) derives a strict, size-limited sidecar.
  This reuses the [host data codec](2026-12-13-media-host.md), avoiding a
  custom parser. The package's native dependencies are private to the child.

All three crates already appear in Cargo.lock. The change adds no new
transitive packages. cargo-deny checks all features. Tests cover different
version components, profile changes, missing capabilities, a binary swapped
after discovery and a version that disagrees with the actual hello.
