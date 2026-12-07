# Run in PowerShell on Windows: pwsh -NoProfile -File ./build.ps1
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$env:CARGO_HOME = Join-Path $root '.toolchain/cargo'
$env:RUSTUP_HOME = Join-Path $root '.toolchain/rustup'
$env:TEMP = Join-Path $root '.toolchain/tmp'
$env:TMP = $env:TEMP
New-Item -ItemType Directory -Force $env:TEMP | Out-Null

if (-not (Get-Command x86_64-w64-mingw32-gcc -ErrorAction SilentlyContinue)) {
    if (Test-Path 'D:/LLVM/bin/gcc.exe') {
        $env:PATH = "D:/LLVM/bin;$env:PATH"
    } else {
        throw 'MinGW-w64 GCC is required for the x86_64-pc-windows-gnu Rust target.'
    }
}
$env:PATH = "$(Join-Path $env:CARGO_HOME 'bin');$env:PATH"
$cargo = Join-Path $env:CARGO_HOME 'bin/cargo.exe'
if (-not (Test-Path $cargo)) {
    $installer = Join-Path $root '.toolchain/rustup-init.exe'
    if (-not (Test-Path $installer)) {
        Invoke-WebRequest 'https://static.rust-lang.org/rustup/dist/x86_64-pc-windows-gnu/rustup-init.exe' -OutFile $installer
    }
    & $installer -y --no-modify-path --default-toolchain stable --default-host x86_64-pc-windows-gnu --profile minimal
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}
& $cargo test
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
& $cargo build --release
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
# Fetch the pinned official x64 build. Never use a different executable from PATH.
$ariaVersion = '1.37.0'
$ariaAsset = "aria2-$ariaVersion-win-64bit-build1"
$ariaArchive = Join-Path $root '.toolchain/aria2-release.zip'
$ariaHash = '67D015301EEF0B612191212D564C5BB0A14B5B9C4796B76454276A4D28D9B288'
if (-not (Test-Path -LiteralPath $ariaArchive) -or (Get-FileHash -LiteralPath $ariaArchive -Algorithm SHA256).Hash -ne $ariaHash) {
    Invoke-WebRequest "https://github.com/aria2/aria2/releases/download/release-$ariaVersion/$ariaAsset.zip" -OutFile $ariaArchive
}
if ((Get-FileHash -LiteralPath $ariaArchive -Algorithm SHA256).Hash -ne $ariaHash) { throw 'aria2 release SHA-256 mismatch' }
$ariaRoot = Join-Path $root '.toolchain/aria2'
Expand-Archive -LiteralPath $ariaArchive -DestinationPath $ariaRoot -Force
$ariaSource = Join-Path $ariaRoot $ariaAsset
$release = Join-Path $root 'target/release'
$notices = New-Item -ItemType Directory -Force (Join-Path $release 'aria2-notices')
foreach ($file in @('COPYING', 'LICENSE.OpenSSL', 'AUTHORS')) {
    Copy-Item -LiteralPath (Join-Path $ariaSource $file) -Destination $notices.FullName -Force
}
Copy-Item -LiteralPath (Join-Path $ariaSource 'aria2c.exe') -Destination $release -Force
Write-Host "Built: $release/light-browser.exe (with aria2 $ariaVersion)"
