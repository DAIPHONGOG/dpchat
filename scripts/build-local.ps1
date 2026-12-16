<#
.SYNOPSIS
  Build & đóng gói DPZalo Windows x64 ngay trên PC (MSVC x64 + lld-link + Rust + Inno Setup 6).
  - Tự nạp vcvars64.bat, LLVM lld-link, Strawberry Perl, NASM, CMake và DPZALO_UPDATER_PUBKEY (~/.dpzalo-updater.pub).
  - Hỗ trợ chế độ -Fast (profile fast: opt-level=3 + incremental + bỏ LTO, bỏ nén zip/installer) cho phát triển hằng ngày.
  - Chế độ mặc định / -Publish: build --release (ThinLTO + strip), chạy đủ unit test workspace, nén .zip nhanh bằng tar.exe và đóng gói Inno Setup 6 đa luồng.

.EXAMPLE
  .\scripts\build-local.ps1 -Fast
  .\scripts\build-local.ps1 -Fast -SkipTests
  .\scripts\build-local.ps1
  .\scripts\build-local.ps1 -Publish -Notes "Tối ưu tốc độ build Rust"
#>
param(
    [switch]$Fast,
    [switch]$SkipTests,
    [switch]$Publish,
    [string]$Notes = ""
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location $RepoRoot

if ($Fast -and $Publish) {
    Write-Host "[build-local] Lưu ý: -Publish yêu cầu bản release chuẩn, tự tắt -Fast." -ForegroundColor Yellow
    $Fast = $false
}

$swAll = [System.Diagnostics.Stopwatch]::StartNew()
$timings = [ordered]@{}

# 1. Nạp biến môi trường công cụ build (Strawberry Perl trước Git perl; KHÔNG thêm Strawberry\c\bin)
$extraPaths = @(
    "C:\Program Files\LLVM\bin",
    "C:\Strawberry\perl\bin",
    "C:\Program Files\NASM",
    "C:\Program Files\CMake\bin",
    (Join-Path $env:USERPROFILE ".cargo\bin")
) | Where-Object { Test-Path $_ }
$env:PATH = ($extraPaths -join ";") + ";" + $env:PATH

# 2. Nạp môi trường MSVC x64 nếu chưa có cl.exe
if (-not (Get-Command cl.exe -ErrorAction SilentlyContinue)) {
    $vswhere = "C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe"
    if (-not (Test-Path $vswhere)) { throw "Không tìm thấy vswhere.exe (Visual Studio Build Tools)" }
    $vsPath = (& $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath | Select-Object -First 1).Trim()
    if (-not $vsPath) { throw "Không tìm thấy thành phần MSVC x64 trong Visual Studio" }
    $vcvars = Join-Path $vsPath "VC\Auxiliary\Build\vcvars64.bat"
    Write-Host "[build-local] Nạp môi trường MSVC x64 từ $vsPath..." -ForegroundColor Cyan
    $envLines = cmd.exe /c "`"$vcvars`" >nul && set"
    foreach ($line in $envLines) {
        if ($line -match '^([^=]+)=(.*)$') {
            [System.Environment]::SetEnvironmentVariable($Matches[1], $Matches[2], "Process")
        }
    }
    # Đảm bảo LLVM & Strawberry Perl vẫn đứng đầu PATH sau vcvars64
    $env:PATH = ($extraPaths -join ";") + ";" + $env:PATH
}

# 3. Nạp khoá công khai Ed25519 để nhúng vào dpzalo.exe
if ([string]::IsNullOrWhiteSpace($env:DPZALO_UPDATER_PUBKEY)) {
    $pubFile = Join-Path $env:USERPROFILE ".dpzalo-updater.pub"
    if (Test-Path $pubFile) {
        $env:DPZALO_UPDATER_PUBKEY = (Get-Content -Raw $pubFile).Trim()
    } else {
        throw "Không tìm thấy $pubFile và DPZALO_UPDATER_PUBKEY đang rỗng!"
    }
}

$verLine = Select-String -Path "Cargo.toml" -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1
$Version = $verLine.Matches[0].Groups[1].Value

$BuildProfile = if ($Fast) { "fast" } else { "release" }
$ExePath = Join-Path $RepoRoot "target\$BuildProfile\dpzalo.exe"

Write-Host "[build-local] Đang biên dịch DPZalo v$Version (profile=$BuildProfile, x64 + lld-link)..." -ForegroundColor Cyan
$swStep = [System.Diagnostics.Stopwatch]::StartNew()
if ($Fast) {
    & cargo build --profile fast --bin dpzalo
} else {
    & cargo build --release --bin dpzalo
}
if ($LASTEXITCODE -ne 0) { throw "cargo build thất bại (exit=$LASTEXITCODE)" }
$swStep.Stop()
$timings["Build ($BuildProfile)"] = [math]::Round($swStep.Elapsed.TotalSeconds, 2)

if (-not $SkipTests) {
    Write-Host "[build-local] Chạy kiểm thử đơn vị (zalo-core, zalo-media, line-app, dpzalo)..." -ForegroundColor Cyan
    $swStep.Restart()
    & cargo test -p zalo-core -p zalo-media -p line-app --lib
    if ($LASTEXITCODE -ne 0) { throw "cargo test thư viện workspace thất bại" }
    & cargo test --bin dpzalo -- --skip live
    if ($LASTEXITCODE -ne 0) { throw "cargo test dpzalo thất bại" }
    $swStep.Stop()
    $timings["Tests (dev)"] = [math]::Round($swStep.Elapsed.TotalSeconds, 2)
}

$PkgDir = Join-Path $RepoRoot "dist\dpzalo-windows-x64"
$BinDir = Join-Path $PkgDir "bin"
$ZipOut = Join-Path $RepoRoot "dist\dpzalo-windows-x64.zip"
$UpdateZipOut = Join-Path $RepoRoot "dist\dpzalo-update-windows-x64.zip"
$setupOut = Join-Path $RepoRoot "dist\DPZalo-Setup-x64.exe"

if (-not $Fast) {
    # 4. Chuẩn bị bin/ffmpeg.exe + bin/ffprobe.exe (tái sử dụng từ dist\ nếu đã có)
    New-Item -ItemType Directory -Force -Path $BinDir | Out-Null

    if (-not (Test-Path (Join-Path $BinDir "ffmpeg.exe")) -or -not (Test-Path (Join-Path $BinDir "ffprobe.exe"))) {
        $oldZip = Get-ChildItem -Path (Join-Path $RepoRoot "dist") -Recurse -Filter "dpzalo-windows-x64.zip" -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($oldZip) {
            Write-Host "[build-local] Tái sử dụng bin/ffmpeg.exe từ $($oldZip.FullName)..." -ForegroundColor Cyan
            $tmpEx = Join-Path $env:TEMP "dpzalo-ff-reuse"
            if (Test-Path $tmpEx) { Remove-Item -Recurse -Force $tmpEx }
            Expand-Archive -Path $oldZip.FullName -DestinationPath $tmpEx -Force
            if (Test-Path (Join-Path $tmpEx "bin\ffmpeg.exe")) {
                Copy-Item (Join-Path $tmpEx "bin\*") $BinDir -Force
            }
            Remove-Item -Recurse -Force $tmpEx -ErrorAction SilentlyContinue
        }
    }

    if (-not (Test-Path (Join-Path $BinDir "ffmpeg.exe")) -or -not (Test-Path (Join-Path $BinDir "ffprobe.exe"))) {
        Write-Host "[build-local] Tải FFmpeg 9.1 essentials (xác thực SHA-256)..." -ForegroundColor Cyan
        $ffmpegUrl = "https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip"
        $expectedSha = "b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd"
        $tmpZip = Join-Path $env:TEMP "ffmpeg-win64-essentials.zip"
        $tmpEx = Join-Path $env:TEMP "ffmpeg-win64-extract"
        & curl.exe -fsSL -o $tmpZip $ffmpegUrl
        $actualSha = (Get-FileHash -Path $tmpZip -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($actualSha -ne $expectedSha) { throw "FFmpeg SHA-256 mismatch!" }
        if (Test-Path $tmpEx) { Remove-Item -Recurse -Force $tmpEx }
        Expand-Archive -Path $tmpZip -DestinationPath $tmpEx -Force
        $ff = Get-ChildItem -Path $tmpEx -Recurse -Filter "ffmpeg.exe" | Select-Object -First 1
        $fp = Get-ChildItem -Path $tmpEx -Recurse -Filter "ffprobe.exe" | Select-Object -First 1
        $fl = Get-ChildItem -Path $tmpEx -Recurse -Filter "LICENSE" | Select-Object -First 1
        Copy-Item $ff.FullName (Join-Path $BinDir "ffmpeg.exe") -Force
        Copy-Item $fp.FullName (Join-Path $BinDir "ffprobe.exe") -Force
        if ($fl) { Copy-Item $fl.FullName (Join-Path $BinDir "FFMPEG-LICENSE.txt") -Force }
    }

    # 5. Đóng gói Portable .zip (đủ FFmpeg), gói Auto-Update nhẹ (~28 MB) & Installer Setup.exe
    $swStep.Restart()
    Write-Host "[build-local] Đóng gói dist\dpzalo-windows-x64.zip & gói Auto-Update..." -ForegroundColor Cyan
    Remove-Item -Force -ErrorAction SilentlyContinue (Join-Path $PkgDir "dpzalo.ico"), (Join-Path $PkgDir "dpzalo.png")
    Copy-Item $ExePath (Join-Path $PkgDir "dpzalo.exe") -Force
    Copy-Item "assets\dpzalo.ico" (Join-Path $PkgDir "dpzalo.ico") -Force
    Copy-Item "assets\dpzalo.png" (Join-Path $PkgDir "dpzalo.png") -Force
    Set-Content -Path (Join-Path $PkgDir "portable.mode") -Value "portable=1" -Encoding Ascii

    if (Test-Path $ZipOut) { Remove-Item -Force $ZipOut }
    if (Test-Path $UpdateZipOut) { Remove-Item -Force $UpdateZipOut }

    $tarCmd = Get-Command tar.exe -ErrorAction SilentlyContinue
    if ($tarCmd) {
        & $tarCmd.Source -a -c -f $ZipOut -C $PkgDir dpzalo.exe dpzalo.ico dpzalo.png portable.mode bin
        if ($LASTEXITCODE -ne 0) { throw "tar.exe nén dpzalo-windows-x64.zip thất bại" }
        & $tarCmd.Source -a -c -f $UpdateZipOut -C $PkgDir dpzalo.exe dpzalo.ico dpzalo.png portable.mode
        if ($LASTEXITCODE -ne 0) { throw "tar.exe nén dpzalo-update-windows-x64.zip thất bại" }
    } else {
        Compress-Archive -Path "$PkgDir\*" -DestinationPath $ZipOut -Force
        Compress-Archive -Path @(
            (Join-Path $PkgDir "dpzalo.exe"),
            (Join-Path $PkgDir "dpzalo.ico"),
            (Join-Path $PkgDir "dpzalo.png"),
            (Join-Path $PkgDir "portable.mode")
        ) -DestinationPath $UpdateZipOut -Force
    }
    $swStep.Stop()
    $timings["Zip (2 gói)"] = [math]::Round($swStep.Elapsed.TotalSeconds, 2)

    $iscc = @(
        "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
        "C:\Program Files\Inno Setup 6\ISCC.exe",
        (Join-Path $env:LOCALAPPDATA "Programs\Inno Setup 6\ISCC.exe")
    ) | Where-Object { Test-Path $_ } | Select-Object -First 1
    if ($iscc) {
        $swStep.Restart()
        Write-Host "[build-local] Đóng gói dist\DPZalo-Setup-x64.exe (Inno Setup 6 đa luồng)..." -ForegroundColor Cyan
        & $iscc "/DMyAppVersion=$Version" "packaging\windows\dpzalo.iss"
        if ($LASTEXITCODE -ne 0) { throw "Inno Setup đóng gói thất bại" }
        $swStep.Stop()
        $timings["Inno Setup"] = [math]::Round($swStep.Elapsed.TotalSeconds, 2)
    } else {
        Write-Host "[build-local] Không thấy Inno Setup 6 — bỏ qua DPZalo-Setup-x64.exe." -ForegroundColor Yellow
    }
}

$swStep.Restart()
$portableRoot = "F:\DPZalo"
if (Test-Path "F:\") {
    Write-Host "[build-local] Đồng bộ bản chạy DPZalo v$Version ($BuildProfile) sang $portableRoot..." -ForegroundColor Cyan
    Stop-Process -Name "dpzalo" -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 400
    New-Item -ItemType Directory -Force -Path (Join-Path $portableRoot "bin") | Out-Null
    New-Item -ItemType Directory -Force -Path (Join-Path $portableRoot "data") | Out-Null
    New-Item -ItemType Directory -Force -Path (Join-Path $portableRoot "releases") | Out-Null
    if (-not (Test-Path (Join-Path $portableRoot "portable.mode"))) {
        Set-Content -Path (Join-Path $portableRoot "portable.mode") -Value "portable=1" -Encoding Ascii
    }
    Remove-Item -Force -ErrorAction SilentlyContinue (Join-Path $portableRoot "dpzalo.ico"), (Join-Path $portableRoot "dpzalo.png"), (Join-Path $portableRoot "data\dpzalo.png")
    Copy-Item $ExePath (Join-Path $portableRoot "dpzalo.exe") -Force
    Copy-Item "assets\dpzalo.ico" (Join-Path $portableRoot "dpzalo.ico") -Force
    Copy-Item "assets\dpzalo.png" (Join-Path $portableRoot "dpzalo.png") -Force
    if (-not $Fast) {
        if (Test-Path $BinDir) {
            Copy-Item (Join-Path $BinDir "*") (Join-Path $portableRoot "bin") -Force
        }
        if (Test-Path $ZipOut) {
            Copy-Item $ZipOut (Join-Path $portableRoot "releases\dpzalo-windows-x64.zip") -Force
        }
        if (Test-Path $setupOut) {
            Copy-Item $setupOut (Join-Path $portableRoot "releases\DPZalo-Setup-x64.exe") -Force
        }
    }
}

$localInstalled = Join-Path $env:LOCALAPPDATA "Programs\DPZalo\dpzalo.exe"
if (Test-Path (Split-Path $localInstalled -Parent)) {
    Write-Host "[build-local] Đồng bộ dpzalo.exe v$Version vào %LOCALAPPDATA%\Programs\DPZalo..." -ForegroundColor Cyan
    Stop-Process -Name "dpzalo" -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 400
    $localDir = Split-Path $localInstalled -Parent
    Remove-Item -Force -ErrorAction SilentlyContinue (Join-Path $localDir "dpzalo.ico"), (Join-Path $localDir "dpzalo.png")
    Copy-Item $ExePath $localInstalled -Force
    Copy-Item "assets\dpzalo.ico" (Join-Path $localDir "dpzalo.ico") -Force
    Copy-Item "assets\dpzalo.png" (Join-Path $localDir "dpzalo.png") -Force
    Set-Content -Path (Join-Path $localDir "portable.mode") -Value "portable=1" -Encoding Ascii
}
$swStep.Stop()
$timings["Sync"] = [math]::Round($swStep.Elapsed.TotalSeconds, 2)

$swAll.Stop()
$totalSec = [math]::Round($swAll.Elapsed.TotalSeconds, 2)
$summaryParts = @()
foreach ($k in $timings.Keys) {
    $summaryParts += "${k}=$($timings[$k])s"
}
Write-Host ("[build-local] Thống kê thời gian: " + ($summaryParts -join " | ") + " | TỔNG=${totalSec}s") -ForegroundColor Yellow
Write-Host "[build-local] HOÀN TẤT BUILD DPZalo v$Version ($BuildProfile)!" -ForegroundColor Green

if ($Publish) {
    & (Join-Path $PSScriptRoot "publish-nuc.ps1") -Version $Version -Notes $Notes
}
