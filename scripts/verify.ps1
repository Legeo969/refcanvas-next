<#
.SYNOPSIS
    RefCanvas Next 本地一键门禁：cargo fmt --check + cargo clippy -D warnings + cargo test。

.DESCRIPTION
    对应《RefCanvas Next 架构与模块化执行计划书》M0-T3。
    任意一步失败即返回该步骤的非零退出码；全部通过返回 0。

.PARAMETER SkipFmt
    跳过 `cargo fmt --all -- --check`。

.PARAMETER SkipClippy
    跳过 `cargo clippy --workspace --all-targets -- -D warnings`。

.PARAMETER SkipTest
    跳过 `cargo test --workspace`。

.EXAMPLE
    pwsh -File scripts/verify.ps1
#>
[CmdletBinding()]
param(
    [switch]$SkipFmt,
    [switch]$SkipClippy,
    [switch]$SkipTest
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
if (-not (Test-Path -LiteralPath (Join-Path $repoRoot 'Cargo.toml'))) {
    Write-Host "FAILED: 未在 $repoRoot 找到 Cargo.toml" -ForegroundColor Red
    exit 2
}

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Host 'FAILED: 未找到 cargo，请先安装 Rust 工具链（rustup）。' -ForegroundColor Red
    exit 2
}

$steps = @()
if (-not $SkipFmt) {
    $steps += [pscustomobject]@{ Name = 'cargo fmt --all -- --check'; Args = @('fmt', '--all', '--', '--check') }
}
if (-not $SkipClippy) {
    $steps += [pscustomobject]@{ Name = 'cargo clippy --workspace --all-targets -- -D warnings'; Args = @('clippy', '--workspace', '--all-targets', '--', '-D', 'warnings') }
}
if (-not $SkipTest) {
    $steps += [pscustomobject]@{ Name = 'cargo test --workspace'; Args = @('test', '--workspace') }
}

Push-Location -LiteralPath $repoRoot
try {
    foreach ($step in $steps) {
        Write-Host "==> $($step.Name)" -ForegroundColor Cyan
        & cargo @($step.Args)
        if ($LASTEXITCODE -ne 0) {
            Write-Host "FAILED: $($step.Name) (exit $LASTEXITCODE)" -ForegroundColor Red
            exit $LASTEXITCODE
        }
    }
}
finally {
    Pop-Location
}

Write-Host 'All gates passed.' -ForegroundColor Green
exit 0
