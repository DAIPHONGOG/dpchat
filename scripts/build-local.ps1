<#
.SYNOPSIS
  Build & đóng gói DPChat Windows x64 ngay trên PC (MSVC x64 + lld-link + Rust + Inno Setup 6).
  - Tự nạp vcvars64.bat, LLVM lld-link, Strawberry Perl, NASM, CMake và DPCHAT_UPDATER_PUBKEY (~/.dpchat-updater.pub).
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

# 3. Nạp khoá công khai Ed25519 để nhúng vào dpchat.exe
if ([string]::IsNullOrWhiteSpace($env:DPCHAT_UPDATER_PUBKEY)) {
    $pubFile = Join-Path $env:USERPROFILE ".dpchat-updater.pub"
    if (-not (Test-Path $pubFile)) {
        $pubFile = Join-Path $env:USERPROFILE ".dpzalo-updater.pub"
    }
    if (Test-Path $pubFile) {
        $env:DPCHAT_UPDATER_PUBKEY = (Get-Content -Raw $pubFile).Trim()
    } else {
        throw "Không tìm thấy ~/.dpchat-updater.pub và DPCHAT_UPDATER_PUBKEY đang rỗng!"
    }
}

$verLine = Select-String -Path "Cargo.toml" -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1
$Version = $verLine.Matches[0].Groups[1].Value
$env:DPCHAT_APP_VERSION = $Version

# 3b. Nạp cặp Telegram API mặc định ngoài Git (~/.dpchat-telegram-api.json) để máy mới quét QR ngay không cần tự lấy API
if ([string]::IsNullOrWhiteSpace($env:DPCHAT_TG_API_ID) -or [string]::IsNullOrWhiteSpace($env:DPCHAT_TG_API_HASH)) {
    $tgApiCandidates = @(
        (Join-Path $env:USERPROFILE ".dpchat-telegram-api.json"),
        "F:\DPChat\data\telegram-api.json"
    )
    foreach ($cand in $tgApiCandidates) {
        if (Test-Path $cand) {
            try {
                $tgJson = Get-Content -Raw $cand | ConvertFrom-Json
                if ($tgJson.api_id -and ([int]$tgJson.api_id -gt 0) -and -not [string]::IsNullOrWhiteSpace($tgJson.api_hash) -and $tgJson.api_hash.Trim().Length -ge 16) {
                    $env:DPCHAT_TG_API_ID = "$($tgJson.api_id)"
                    $env:DPCHAT_TG_API_HASH = $tgJson.api_hash.Trim()
                    Write-Host "[build-local] Đã nạp Telegram API mặc định (ID=$($tgJson.api_id)) từ $cand (ẩn ngoài Git)." -ForegroundColor Cyan
                    break
                }
            } catch {
                Write-Host "[build-local] Cảnh báo: không đọc được $cand ($($_.Exception.Message))" -ForegroundColor Yellow
            }
        }
    }
    if ([string]::IsNullOrWhiteSpace($env:DPCHAT_TG_API_ID)) {
        Write-Host "[build-local] Lưu ý: chưa có ~/.dpchat-telegram-api.json — bản build sẽ không nhúng sẵn Telegram API." -ForegroundColor Yellow
    }
}

$BuildProfile = if ($Fast) { "fast" } else { "release" }
$ExePath = Join-Path $RepoRoot "target\$BuildProfile\dpchat.exe"

Write-Host "[build-local] Đang biên dịch DPChat v$Version (profile=$BuildProfile, x64 + lld-link)..." -ForegroundColor Cyan
$swStep = [System.Diagnostics.Stopwatch]::StartNew()
if ($Fast) {
    & cargo build --profile fast --bin dpchat
} else {
    & cargo build --release --bin dpchat
}
if ($LASTEXITCODE -ne 0) { throw "cargo build thất bại (exit=$LASTEXITCODE)" }
$swStep.Stop()
$timings["Build ($BuildProfile)"] = [math]::Round($swStep.Elapsed.TotalSeconds, 2)

if (-not $SkipTests) {
    Write-Host "[build-local] Chạy kiểm thử đơn vị (zalo-core, zalo-media, line-app, dpchat)..." -ForegroundColor Cyan
    $swStep.Restart()
    & cargo test -p zalo-core -p zalo-media -p line-app --lib
    if ($LASTEXITCODE -ne 0) { throw "cargo test thư viện workspace thất bại" }
    & cargo test --bin dpchat -- --skip live
    if ($LASTEXITCODE -ne 0) { throw "cargo test dpchat thất bại" }
    $swStep.Stop()
    $timings["Tests (dev)"] = [math]::Round($swStep.Elapsed.TotalSeconds, 2)
}

$PkgDir = Join-Path $RepoRoot "dist\dpchat-windows-x64"
$BinDir = Join-Path $PkgDir "bin"
$ZipOut = Join-Path $RepoRoot "dist\dpchat-windows-x64.zip"
$UpdateZipOut = Join-Path $RepoRoot "dist\dpchat-update-windows-x64.zip"
$setupOut = Join-Path $RepoRoot "dist\DPChat-Setup-x64.exe"

if (-not $Fast) {
    # 4. Chuẩn bị bin/ffmpeg.exe + bin/ffprobe.exe (tái sử dụng từ dist\ nếu đã có)
    New-Item -ItemType Directory -Force -Path $BinDir | Out-Null

    if (-not (Test-Path (Join-Path $BinDir "ffmpeg.exe")) -or -not (Test-Path (Join-Path $BinDir "ffprobe.exe"))) {
        $reuseBinDirs = @(
            (Join-Path $RepoRoot "dist\dpzalo-windows-x64\bin"),
            "F:\DPChat\bin",
            "F:\DPZalo\bin"
        ) | Where-Object { (Test-Path (Join-Path $_ "ffmpeg.exe")) -and (Test-Path (Join-Path $_ "ffprobe.exe")) }
        if ($reuseBinDirs) {
            $srcBin = $reuseBinDirs | Select-Object -First 1
            Write-Host "[build-local] Tái sử dụng bin/ffmpeg.exe từ $srcBin..." -ForegroundColor Cyan
            Copy-Item (Join-Path $srcBin "*") $BinDir -Force
        }
    }

    if (-not (Test-Path (Join-Path $BinDir "ffmpeg.exe")) -or -not (Test-Path (Join-Path $BinDir "ffprobe.exe"))) {
        $oldZip = Get-ChildItem -Path (Join-Path $RepoRoot "dist") -Recurse -Include "dpchat-windows-x64.zip","dpzalo-windows-x64.zip" -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($oldZip) {
            Write-Host "[build-local] Tái sử dụng bin/ffmpeg.exe từ $($oldZip.FullName)..." -ForegroundColor Cyan
            $tmpEx = Join-Path $env:TEMP "dpchat-ff-reuse"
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
    Write-Host "[build-local] Đóng gói dist\dpchat-windows-x64.zip & gói Auto-Update..." -ForegroundColor Cyan
    Remove-Item -Force -ErrorAction SilentlyContinue (Join-Path $PkgDir "dpchat.ico"), (Join-Path $PkgDir "dpchat.png")
    Copy-Item $ExePath (Join-Path $PkgDir "dpchat.exe") -Force
    Copy-Item "assets\dpchat.ico" (Join-Path $PkgDir "dpchat.ico") -Force
    Copy-Item "assets\dpchat.png" (Join-Path $PkgDir "dpchat.png") -Force
    Set-Content -Path (Join-Path $PkgDir "portable.mode") -Value "portable=1" -Encoding Ascii

    if (Test-Path $ZipOut) { Remove-Item -Force $ZipOut }
    if (Test-Path $UpdateZipOut) { Remove-Item -Force $UpdateZipOut }

    $tarCmd = Get-Command tar.exe -ErrorAction SilentlyContinue
    if ($tarCmd) {
        & $tarCmd.Source -a -c -f $ZipOut -C $PkgDir dpchat.exe dpchat.ico dpchat.png portable.mode bin
        if ($LASTEXITCODE -ne 0) { throw "tar.exe nén dpchat-windows-x64.zip thất bại" }
        & $tarCmd.Source -a -c -f $UpdateZipOut -C $PkgDir dpchat.exe dpchat.ico dpchat.png portable.mode
        if ($LASTEXITCODE -ne 0) { throw "tar.exe nén dpchat-update-windows-x64.zip thất bại" }
    } else {
        Compress-Archive -Path "$PkgDir\*" -DestinationPath $ZipOut -Force
        Compress-Archive -Path @(
            (Join-Path $PkgDir "dpchat.exe"),
            (Join-Path $PkgDir "dpchat.ico"),
            (Join-Path $PkgDir "dpchat.png"),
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
        Write-Host "[build-local] Đóng gói dist\DPChat-Setup-x64.exe (Inno Setup 6 đa luồng)..." -ForegroundColor Cyan
        & $iscc "/DMyAppVersion=$Version" "packaging\windows\dpchat.iss"
        if ($LASTEXITCODE -ne 0) { throw "Inno Setup đóng gói thất bại" }
        $swStep.Stop()
        $timings["Inno Setup"] = [math]::Round($swStep.Elapsed.TotalSeconds, 2)
    } else {
        Write-Host "[build-local] Không thấy Inno Setup 6 — bỏ qua DPChat-Setup-x64.exe." -ForegroundColor Yellow
    }
}

$swStep.Restart()
$portableRoot = "F:\DPChat"
if (Test-Path "F:\") {
    Write-Host "[build-local] Đồng bộ bản chạy DPChat v$Version ($BuildProfile) sang $portableRoot..." -ForegroundColor Cyan
    Stop-Process -Name "dpchat" -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 400
    New-Item -ItemType Directory -Force -Path (Join-Path $portableRoot "bin") | Out-Null
    New-Item -ItemType Directory -Force -Path (Join-Path $portableRoot "data") | Out-Null
    New-Item -ItemType Directory -Force -Path (Join-Path $portableRoot "releases") | Out-Null
    if (-not (Test-Path (Join-Path $portableRoot "portable.mode"))) {
        Set-Content -Path (Join-Path $portableRoot "portable.mode") -Value "portable=1" -Encoding Ascii
    }
    Remove-Item -Force -ErrorAction SilentlyContinue (Join-Path $portableRoot "dpchat.ico"), (Join-Path $portableRoot "dpchat.png"), (Join-Path $portableRoot "data\dpchat.png")
    Copy-Item $ExePath (Join-Path $portableRoot "dpchat.exe") -Force
    Copy-Item "assets\dpchat.ico" (Join-Path $portableRoot "dpchat.ico") -Force
    Copy-Item "assets\dpchat.png" (Join-Path $portableRoot "dpchat.png") -Force
    if (-not $Fast) {
        if (Test-Path $BinDir) {
            Copy-Item (Join-Path $BinDir "*") (Join-Path $portableRoot "bin") -Force
        }
        if (Test-Path $ZipOut) {
            Copy-Item $ZipOut (Join-Path $portableRoot "releases\dpchat-windows-x64.zip") -Force
        }
        if (Test-Path $setupOut) {
            Copy-Item $setupOut (Join-Path $portableRoot "releases\DPChat-Setup-x64.exe") -Force
        }
    }
}

$localInstalled = Join-Path $env:LOCALAPPDATA "Programs\DPChat\dpchat.exe"
if (Test-Path (Split-Path $localInstalled -Parent)) {
    Write-Host "[build-local] Đồng bộ dpchat.exe v$Version vào %LOCALAPPDATA%\Programs\DPChat..." -ForegroundColor Cyan
    Stop-Process -Name "dpchat" -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 400
    $localDir = Split-Path $localInstalled -Parent
    Remove-Item -Force -ErrorAction SilentlyContinue (Join-Path $localDir "dpchat.ico"), (Join-Path $localDir "dpchat.png")
    Copy-Item $ExePath $localInstalled -Force
    Copy-Item "assets\dpchat.ico" (Join-Path $localDir "dpchat.ico") -Force
    Copy-Item "assets\dpchat.png" (Join-Path $localDir "dpchat.png") -Force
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
Write-Host "[build-local] HOÀN TẤT BUILD DPChat v$Version ($BuildProfile)!" -ForegroundColor Green

if ($Publish) {
    & (Join-Path $PSScriptRoot "publish-nuc.ps1") -Version $Version -Notes $Notes
}
