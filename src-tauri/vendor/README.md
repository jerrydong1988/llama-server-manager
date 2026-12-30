# Local dependency patches

## Linux single-instance transport (2026-12-27)

The application selects the local `tauri-plugin-single-instance 2.4.2` via a direct
path dependency. Its source and licenses come from the published crate
(SHA-256 `5c8f29386f5e9fdc699182388a33ee80a56de436d91b67459e86afef426282af`).
The published Linux dependency requires zbus 5.9, which cannot resolve the
[RUSTSEC-2026-0724 fix](https://github.com/RustSec/advisory-db/blob/main/crates/zbus/RUSTSEC-2026-0724.md)
in zbus 6.9.0. The minimum is now zbus 6.10.0 to include the
[RUSTSEC-2026-0740 fix](https://rustsec.org/advisories/RUSTSEC-2026-0740.html).
This copy uses a compatible zbus 6.x release and
Tauri's Tokio runtime for name acquisition, forwarding and release. It preserves
the existing interface, method, arguments and valid bus names. A trailing data
directory identifier starting with a digit gets an underscore on D-Bus only.
The Windows and macOS implementations are unchanged. No audit exception was added.

Remove this local copy and its policy check once a compatible upstream
[plugin release](https://github.com/tauri-apps/plugins-workspace/issues/3716)
supports patched zbus and the isolated-profile bus name case. Verify both
Linux architectures and check the entire lockfile for obsolete versions.

## Upstream replacements in Tauri 2.13

GTK 0.19 uses GLib 0.22, which includes the upstream fix for
[RUSTSEC-2024-0429](https://rustsec.org/advisories/RUSTSEC-2024-0429.html).
The GLib and GTK3 proc macros no longer depend on proc-macro-error.
URLPattern 0.6 uses ICU identifier properties. These upstream packages replace
the four local backports. There are no RustSec exceptions.

Keep the macro diagnostics and URL boundary tests on all platforms, and the
optimized GLib iterator regression on both Linux architectures. The dependency
policy checks every locked copy, including packages for non-host platforms.
