<#
.SYNOPSIS
    RefCanvas Next 发布打包脚本：Release 构建 + 便携 ZIP + SHA256 清单 + 可选 NSIS/WiX 安装包。

.DESCRIPTION
    对应《RefCanvas Next 架构与模块化执行计划书》M5-T3：
    - 使用根 `Cargo.toml` 的 `[profile.release]`（thin LTO / codegen-units=1 / strip / panic=abort）
      构建 `refcanvas-next.exe`；
    - 产出 `dist/refcanvas-next-<version>-windows-x64-portable.zip` 便携包；
    - 产出 `dist/SHA256SUMS.txt` 校验清单与 `dist/BUILD-INFO.txt`（体积 / 冷启动耗时归档）；
    - 若本机存在 `makensis`（NSIS）或 `candle` + `light`（WiX），顺带产出安装包；
      工具缺失时只提示跳过，不视为失败。

.PARAMETER SkipBuild
    跳过 `cargo build --release`（复用已有产物）。

.PARAMETER SkipStartupMeasure
    跳过冷启动耗时测量（无 GPU / 无桌面的 CI 环境建议加上）。

.PARAMETER Configuration
    Cargo 构建配置，默认 `release`。

.EXAMPLE
    pwsh -File scripts/package.ps1

.EXAMPLE
    pwsh -File scripts/package.ps1 -SkipBuild -SkipStartupMeasure
#>
[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [switch]$SkipStartupMeasure,
    [string]$Configuration = 'release'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
$manifestPath = Join-Path $repoRoot 'Cargo.toml'
if (-not (Test-Path -LiteralPath $manifestPath)) {
    Write-Host "FAILED: 未在 $repoRoot 找到 Cargo.toml" -ForegroundColor Red
    exit 2
}
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Host 'FAILED: 未找到 cargo，请先安装 Rust 工具链（rustup）。' -ForegroundColor Red
    exit 2
}

function Get-ManifestValue {
    param([string]$Key)
    $line = Select-String -LiteralPath $manifestPath -Pattern "^\s*$Key\s*=\s*""([^""]+)""" | Select-Object -First 1
    if ($null -eq $line) { return $null }
    return $line.Matches[0].Groups[1].Value
}

$version = Get-ManifestValue -Key 'version'
if ([string]::IsNullOrWhiteSpace($version)) { $version = '0.1.0' }
$license = Get-ManifestValue -Key 'license'
if ([string]::IsNullOrWhiteSpace($license)) { $license = 'MIT' }

$dist = Join-Path $repoRoot 'dist'
$stage = Join-Path $dist 'stage'
$targetDir = Join-Path $repoRoot (Join-Path 'target' $Configuration)
$exePath = Join-Path $targetDir 'refcanvas-next.exe'

Push-Location -LiteralPath $repoRoot
try {
    # 1) Release 构建
    if (-not $SkipBuild) {
        Write-Host "==> cargo build --$Configuration -p refcanvas-app" -ForegroundColor Cyan
        & cargo build "--$Configuration" -p refcanvas-app
        if ($LASTEXITCODE -ne 0) {
            Write-Host "FAILED: cargo build (exit $LASTEXITCODE)" -ForegroundColor Red
            exit $LASTEXITCODE
        }
    }
    if (-not (Test-Path -LiteralPath $exePath)) {
        Write-Host "FAILED: 未找到构建产物 $exePath（请先去掉 -SkipBuild 重新构建）" -ForegroundColor Red
        exit 3
    }

    New-Item -ItemType Directory -Force -Path $dist | Out-Null
    if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
    New-Item -ItemType Directory -Force -Path $stage | Out-Null

    $exe = Get-Item -LiteralPath $exePath
    $sizeMB = [math]::Round($exe.Length / 1MB, 2)
    $exeSha = (Get-FileHash -LiteralPath $exePath -Algorithm SHA256).Hash.ToLowerInvariant()
    Write-Host ("    产物: {0}（{1} MB，SHA256 {2}）" -f $exe.Name, $sizeMB, $exeSha) -ForegroundColor Gray

    Copy-Item -LiteralPath $exePath -Destination (Join-Path $stage 'refcanvas-next.exe')

    # 2) 便携包说明文件
    $readme = @"
RefCanvas Next $version（Windows x64 便携包）
=========================================

启动：双击 refcanvas-next.exe

浏览器捕获扩展（本地 HTTP Loopback 桥接）
----------------------------------------
- 默认地址：http://127.0.0.1:47821 （只监听本机回环地址，不对外网开放）
- 本地 Token 保存在：%LOCALAPPDATA%\RefCanvasNext\bridge.json
- 捕获图片落盘目录：%LOCALAPPDATA%\RefCanvasNext\captures
  （可用环境变量 REFCANVAS_CAPTURE_DIR 指定其它目录，REFCANVAS_BRIDGE_PORT 指定端口）
- 联调示例（curl）：
    curl -X POST http://127.0.0.1:47821/capture ^
         -H "X-RefCanvas-Token: <bridge.json 里的 token>" ^
         -H "Content-Type: image/png" ^
         -H "X-Source-Url: https://example.com/art" ^
         --data-binary "@shot.png"

PDF 预览
--------
- 需要 pdfium.dll：放到 refcanvas-next.exe 同目录，或用环境变量
  REFCANVAS_PDFIUM_PATH 指向该 DLL / 所在目录；缺失时 PDF 仅能统计页数。

许可
----
$license
"@
    Set-Content -LiteralPath (Join-Path $stage 'README.txt') -Value $readme -Encoding UTF8

    # 3) 便携 ZIP
    $portableName = "refcanvas-next-$version-windows-x64-portable.zip"
    $portablePath = Join-Path $dist $portableName
    if (Test-Path -LiteralPath $portablePath) { Remove-Item -LiteralPath $portablePath -Force }
    Write-Host "==> 生成便携包 $portableName" -ForegroundColor Cyan
    Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $portablePath -CompressionLevel Optimal
    $zip = Get-Item -LiteralPath $portablePath
    Write-Host ("    {0}（{1} MB）" -f $zip.Name, [math]::Round($zip.Length / 1MB, 2)) -ForegroundColor Gray

    # 3.5) 解压目录同步：dist/<便携包名>/ 与 zip 内容保持一致
    $unpackedDir = Join-Path $dist ([System.IO.Path]::GetFileNameWithoutExtension($portableName))
    if (Test-Path -LiteralPath $unpackedDir) { Remove-Item -LiteralPath $unpackedDir -Recurse -Force }
    New-Item -ItemType Directory -Force -Path $unpackedDir | Out-Null
    Expand-Archive -LiteralPath $portablePath -DestinationPath $unpackedDir -Force
    Write-Host "==> 已同步解压目录 $unpackedDir" -ForegroundColor Cyan

    # 4) 冷启动耗时测量（可选）
    $startupMs = $null
    if (-not $SkipStartupMeasure) {
        Write-Host '==> 测量冷启动耗时（--smoke-frames 3）' -ForegroundColor Cyan
        try {
            $sw = [System.Diagnostics.Stopwatch]::StartNew()
            & $exePath '--smoke-frames' '3' | Out-Null
            $sw.Stop()
            $startupMs = [math]::Round($sw.Elapsed.TotalMilliseconds, 1)
            Write-Host ("    冷启动 + 3 帧渲染耗时：{0} ms" -f $startupMs) -ForegroundColor Gray
        }
        catch {
            Write-Host "    跳过冷启动测量（$($_.Exception.Message)）" -ForegroundColor Yellow
        }
    }

    # 5) 可选安装包：NSIS / WiX（工具缺失只提示跳过）
    $installers = @()
    $nsis = Get-Command makensis -ErrorAction SilentlyContinue
    if ($nsis) {
        Write-Host '==> 检测到 makensis，生成 NSIS 安装包' -ForegroundColor Cyan
        $nsiPath = Join-Path $dist 'refcanvas-next.nsi'
        $nsi = @"
Unicode true
Name "RefCanvas Next $version"
OutFile "$dist\refcanvas-next-$version-windows-x64-setup.exe"
InstallDir "`$PROFILE\RefCanvas Next"
RequestExecutionLevel user
Page directory
Page instfiles
Section "RefCanvas Next"
  SetOutPath "`$INSTDIR"
  File "$stage\refcanvas-next.exe"
  File "$stage\README.txt"
  CreateShortCut "`$DESKTOP\RefCanvas Next.lnk" "`$INSTDIR\refcanvas-next.exe"
SectionEnd
"@
        Set-Content -LiteralPath $nsiPath -Value $nsi -Encoding UTF8
        & makensis $nsiPath | Out-Null
        if ($LASTEXITCODE -eq 0) {
            $installers += "refcanvas-next-$version-windows-x64-setup.exe"
        }
        else {
            Write-Host "    makensis 失败（exit $LASTEXITCODE），跳过 NSIS 安装包" -ForegroundColor Yellow
        }
    }
    $candle = Get-Command candle -ErrorAction SilentlyContinue
    $light = Get-Command light -ErrorAction SilentlyContinue
    if ($candle -and $light) {
        Write-Host '==> 检测到 WiX（candle/light），生成 MSI 安装包' -ForegroundColor Cyan
        $wxsPath = Join-Path $dist 'refcanvas-next.wxs'
        $wxs = @"
<?xml version="1.0" encoding="UTF-8"?>
<Wix xmlns="http://schemas.microsoft.com/wix/2006/wi">
  <Product Id="*" Name="RefCanvas Next" Language="2052" Version="$version"
           Manufacturer="RefCanvas" UpgradeCode="7f0b3c8e-2d4a-4c1f-9d38-1a6f2b7c5e90">
    <Package InstallerVersion="500" Compressed="yes" InstallScope="perUser" />
    <MediaTemplate EmbedCab="yes" />
    <Directory Id="TARGETDIR" Name="SourceDir">
      <Directory Id="LocalAppDataFolder">
        <Directory Id="INSTALLFOLDER" Name="RefCanvas Next">
          <Component Id="MainExe" Guid="*">
            <File Id="RefCanvasExe" Source="$stage\refcanvas-next.exe" KeyPath="yes" />
            <File Id="Readme" Source="$stage\README.txt" />
          </Component>
        </Directory>
      </Directory>
    </Directory>
    <Feature Id="Main" Title="RefCanvas Next" Level="1">
      <ComponentRef Id="MainExe" />
    </Feature>
  </Product>
</Wix>
"@
        Set-Content -LiteralPath $wxsPath -Value $wxs -Encoding UTF8
        $wixobj = Join-Path $dist 'refcanvas-next.wixobj'
        $msiPath = Join-Path $dist "refcanvas-next-$version-windows-x64.msi"
        & candle -nologo -arch x64 -out $wixobj $wxsPath | Out-Null
        if ($LASTEXITCODE -eq 0) {
            & light -nologo -out $msiPath $wixobj | Out-Null
        }
        if ($LASTEXITCODE -eq 0 -and (Test-Path -LiteralPath $msiPath)) {
            $installers += "refcanvas-next-$version-windows-x64.msi"
        }
        else {
            Write-Host '    WiX 打包失败，跳过 MSI 安装包' -ForegroundColor Yellow
        }
    }
    if (-not $nsis -and -not ($candle -and $light)) {
        Write-Host '    未检测到 NSIS（makensis）或 WiX（candle/light），跳过安装包生成。' -ForegroundColor Yellow
    }

    # 6) SHA256 校验清单
    $sumsPath = Join-Path $dist 'SHA256SUMS.txt'
    $artifacts = @($portablePath) + ($installers | ForEach-Object { Join-Path $dist $_ })
    $sumLines = foreach ($artifact in $artifacts) {
        if (Test-Path -LiteralPath $artifact) {
            $hash = (Get-FileHash -LiteralPath $artifact -Algorithm SHA256).Hash.ToLowerInvariant()
            "{0}  {1}" -f $hash, (Split-Path -Leaf $artifact)
        }
    }
    Set-Content -LiteralPath $sumsPath -Value ($sumLines -join "`n") -Encoding UTF8
    Write-Host "==> 已写入 $sumsPath" -ForegroundColor Cyan

    # 7) 构建信息归档
    $commit = ''
    try { $commit = (& git rev-parse --short HEAD 2>$null | Out-String).Trim() } catch { $commit = '' }
    $startupText = if ($null -eq $startupMs) { '未测量' } else { "$startupMs ms（冷启动 + 3 帧渲染）" }
    $info = @"
RefCanvas Next 构建归档
========================
版本          : $version
构建配置      : $Configuration
构建时间(UTC) : $([DateTime]::UtcNow.ToString('yyyy-MM-dd HH:mm:ss'))
Git 提交      : $(if ([string]::IsNullOrWhiteSpace($commit)) { '（无 git 信息）' } else { $commit })
可执行文件    : refcanvas-next.exe
二进制体积    : $sizeMB MB（$($exe.Length) 字节）
二进制 SHA256 : $exeSha
冷启动耗时    : $startupText
便携包        : $portableName（$([math]::Round($zip.Length / 1MB, 2)) MB）
安装包        : $(if ($installers.Count -gt 0) { $installers -join ', ' } else { '（未生成）' })
Release 配置  : lto=thin, codegen-units=1, strip=true, panic=abort, opt-level=3
"@
    $infoPath = Join-Path $dist 'BUILD-INFO.txt'
    Set-Content -LiteralPath $infoPath -Value $info -Encoding UTF8
    Write-Host "==> 已写入 $infoPath" -ForegroundColor Cyan

    Remove-Item -LiteralPath $stage -Recurse -Force
    Write-Host '打包完成。' -ForegroundColor Green
    exit 0
}
finally {
    Pop-Location
}
