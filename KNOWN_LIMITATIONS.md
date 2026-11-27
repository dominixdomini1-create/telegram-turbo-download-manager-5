# Known Limitations (Disclosed Explicitly)

1. **Telegram CDN Redirects (`cdn_supported: false`):** Files redirected by Telegram to external CDN servers return `EngineError::CdnUnsupported` rather than downloading corrupted or unverified bytes. Full AES-256-CTR + `upload.getCdnFileHashes` verification is deferred until tested against live CDN fixtures.
2. **Media Scope:** Document attachments (`Media::Document` — videos, archives, PDFs, APKs, installers, audio files) are supported. Photos (`Media::Photo`) and Stickers are out of scope in V10 RC.
3. **Authentication Methods:** Phone number + 5-digit login code + 2FA SRP password are implemented. QR-code login is not implemented in V10 RC.
4. **Lockfiles & Binary Verification:** Because this V10 RC source archive was prepared in an offline Linux sandbox without `cargo`/`rustc`, internet access, or Windows 11, `Cargo.lock`, `package-lock.json`, Windows `.msi`/`.exe` installers, and live Telegram benchmarks are **NOT included** and must be generated on the online Windows 11 build machine or GitHub Actions runner.
