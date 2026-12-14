<#
.SYNOPSIS
    Install Rust-Super-Skills into an agent layout on Windows.
.DESCRIPTION
    Builds (or reuses) the ruststack binary, optionally verifies its SHA-256,
    and runs `ruststack install`. Nothing is installed globally unless -Global
    is passed.
.PARAMETER Target
    all, opencode, claude, codex, gemini, cursor, copilot (default: all).
.PARAMETER Dest
    Destination root (default: the project root).
.PARAMETER Global
    Install into each CLI's global config directory ($HOME, $XDG_CONFIG_HOME,
    $CLAUDE_CONFIG_DIR, $CODEX_HOME, $COPILOT_HOME).
.PARAMETER Link
    Symlink instead of copying (Unix only; ruststack rejects it on Windows).
.PARAMETER Bin
    Use this ruststack binary instead of building one.
.PARAMETER Sha256
    Expected SHA-256 of the binary (verified before use).
.PARAMETER DryRun
    Print the commands without running them.
.EXAMPLE
    ./install.ps1 -Target claude -Dest C:\tmp\agents -Force
.EXAMPLE
    ./install.ps1 -DryRun
#>
[CmdletBinding()]
param(
    [string]$Target = "all",
    [string]$Dest,
    [switch]$Global,
    [switch]$Link,
    [switch]$WithReferences,
    [switch]$WithCli,
    [switch]$Hooks,
    [string]$MaxBundleBytes,
    [switch]$Force,
    [switch]$Check,
    [string]$Bin = $env:RUSTSTACK_BIN,
    [string]$Sha256 = $env:RUSTSTACK_SHA256,
    [switch]$DryRun
)

$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot

if (-not $Bin) {
    $targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "target" }
    $Bin = Join-Path $targetDir "release/ruststack.exe"
    if ($DryRun) {
        Write-Host "+ cargo build --release -p ruststack"
    } else {
        cargo build --release -p ruststack
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build failed with exit code $LASTEXITCODE"
        }
    }
}

$installArgs = @("install", "--target", $Target)
if ($Dest) { $installArgs += @("--dest", $Dest) }
if ($MaxBundleBytes) { $installArgs += @("--max-bundle-bytes", $MaxBundleBytes) }
if ($Global) { $installArgs += "--global" }
if ($Link) { $installArgs += "--link" }
if ($WithReferences) { $installArgs += "--with-references" }
if ($WithCli) { $installArgs += "--with-cli" }
if ($Hooks) { $installArgs += "--hooks" }
if ($Force) { $installArgs += "--force" }
if ($Check) { $installArgs += "--check" }

if (-not $DryRun) {
    if (-not (Test-Path -Path $Bin -PathType Leaf)) {
        throw "binary not found: $Bin"
    }
    $actualSha = (Get-FileHash -Algorithm SHA256 -Path $Bin).Hash.ToLowerInvariant()
    if ($Sha256) {
        if ($actualSha -ne $Sha256.ToLowerInvariant()) {
            throw "SHA-256 mismatch for ${Bin}: expected $Sha256, got $actualSha"
        }
        Write-Host "install.ps1: SHA-256 verified: $actualSha"
    } else {
        Write-Host "install.ps1: binary SHA-256: $actualSha (pass -Sha256 to pin it)"
    }
}

Write-Host ("+ {0} {1}" -f $Bin, ($installArgs -join " "))
if (-not $DryRun) {
    & $Bin @installArgs
    exit $LASTEXITCODE
}
