$ErrorActionPreference = "Stop"
Write-Host "1/3 Running Rust turbo-engine tests..."
cargo test -p turbo-engine --all-targets

Write-Host "2/3 Installing frontend dependencies & building Vite bundle..."
npm install
npm run build

Write-Host "3/3 Building Tauri 2 Windows 11 x64 MSI & NSIS installers..."
npx tauri build --target x86_64-pc-windows-msvc
Write-Host "Done! Installers are in target\x86_64-pc-windows-msvc\release\bundle\"
