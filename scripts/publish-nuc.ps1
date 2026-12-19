<#
.SYNOPSIS
  1-Click phát hành DPChat Windows lên NUC (https://khanhhuyen.store/dpchat)
  theo đúng cơ chế SSH tar-pipe + xác minh live của Web cho Mít.

  Hỗ trợ 2 chế độ:
  - Mặc định: lấy gói từ dist\dpchat-windows-x64.zip (+ DPChat-Setup-x64.exe nếu có),
    tự sinh latest.json + releases.json đã ký Ed25519 rồi đẩy lên NUC.
  - -FromBundleDir <path>: đẩy trực tiếp thư mục giải nén từ artifact `dpchat-nuc-bundle`
    tải về từ GitHub Actions (đã có sẵn latest.json + releases.json đã ký).

.EXAMPLE
  .\scripts\publish-nuc.ps1 -Notes "Bản phát hành v1.0.0"
  .\scripts\publish-nuc.ps1 -FromBundleDir "$env:USERPROFILE\Downloads\dpchat-nuc-bundle"
#>
param(
    [string]$Version = "",
    [string]$Notes = "",
    [string]$FromBundleDir = "",
    [string]$HostIp = "",
    [switch]$SkipUpload
)

$ErrorActionPreference = "Stop"
$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
$CfgPath = Join-Path $PSScriptRoot "nuc.config.json"
$cfg = Get-Content $CfgPath -Raw -Encoding UTF8 | ConvertFrom-Json
if ($HostIp) { $cfg.host = $HostIp }

$Target = "$($cfg.user)@$($cfg.host)"
$Port = [int]$cfg.port
$RemoteDir = $cfg.remoteDir
$BaseUrl = $cfg.siteUrl.TrimEnd('/')

Write-Host "========================================================" -ForegroundColor Cyan
Write-Host "  PUBLISH DPCHAT -> $Target ($BaseUrl)" -ForegroundColor Cyan
Write-Host "========================================================" -ForegroundColor Cyan

$StageRoot = Join-Path $RepoRoot "dist\nuc-publish-dpchat"
$SingleTagToUpload = ""

if (-not [string]::IsNullOrWhiteSpace($FromBundleDir)) {
    if (-not (Test-Path (Join-Path $FromBundleDir "latest.json"))) {
        throw "Không tìm thấy latest.json trong $FromBundleDir"
    }
    $StageRoot = (Resolve-Path $FromBundleDir).Path
    Write-Host "[1/3] Dùng sẵn gói đã ký từ: $StageRoot" -ForegroundColor Green
} else {
    Set-Location $RepoRoot
    if ([string]::IsNullOrWhiteSpace($Version)) {
        $verLine = Select-String -Path "Cargo.toml" -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1
        if (-not $verLine) { throw "Không đọc được version từ Cargo.toml" }
        $Version = $verLine.Matches[0].Groups[1].Value
    }
    $Version = $Version.TrimStart("v", "V")
    $Tag = "v$Version"
    $SingleTagToUpload = $Tag

    $ZipPath = Join-Path $RepoRoot "dist\dpchat-windows-x64.zip"
    $UpdateZipPath = Join-Path $RepoRoot "dist\dpchat-update-windows-x64.zip"
    $SetupPath = Join-Path $RepoRoot "dist\DPChat-Setup-x64.exe"
    if (-not (Test-Path $ZipPath)) {
        throw "Không tìm thấy $ZipPath. Hãy build bản Windows release hoặc dùng -FromBundleDir."
    }

    $VerDir = Join-Path $StageRoot $Tag
    New-Item -ItemType Directory -Force -Path $VerDir | Out-Null
    Copy-Item $ZipPath (Join-Path $VerDir "dpchat-windows-x64.zip") -Force
    if (Test-Path $UpdateZipPath) {
        Copy-Item $UpdateZipPath (Join-Path $VerDir "dpchat-update-windows-x64.zip") -Force
    }
    if (Test-Path $SetupPath) {
        Copy-Item $SetupPath (Join-Path $VerDir "DPChat-Setup-x64.exe") -Force
    }

    if ([string]::IsNullOrWhiteSpace($env:UPDATER_SIGNING_KEY)) {
        $keyFile = Join-Path $env:USERPROFILE ".dpchat-updater.key"
        if (-not (Test-Path $keyFile)) {
            $keyFile = Join-Path $env:USERPROFILE ".dpzalo-updater.key"
        }
        if (Test-Path $keyFile) {
            $env:UPDATER_SIGNING_KEY = (Get-Content -Raw $keyFile).Trim()
        }
    }

    # Tải releases.json hiện có trên NUC (nếu có) để nối lịch sử phiên bản
    $existingRel = Join-Path $StageRoot "releases.existing.json"
    try {
        Invoke-WebRequest -Uri "$BaseUrl/releases.json" -OutFile $existingRel -TimeoutSec 8 -UseBasicParsing -ErrorAction Stop
    } catch {
        if (Test-Path $existingRel) { Remove-Item $existingRel -Force }
    }

    Write-Host "[1/3] Tạo & ký Ed25519 manifest (latest.json + releases.json) cho $Tag..." -ForegroundColor Cyan
    $pyArgs = @(
        "scripts/generate-latest-json.py",
        "--version", $Version,
        "--base-url", $BaseUrl,
        "--assets-dir", $VerDir,
        "--out-dir", $StageRoot,
        "--notes", $Notes,
        "--require-signing-key"
    )
    if (Test-Path $existingRel) {
        $pyArgs += @("--existing-releases", $existingRel)
    }
    py -3 @pyArgs
    if ($LASTEXITCODE -ne 0) {
        throw "Tạo manifest latest.json thất bại (kiểm tra UPDATER_SIGNING_KEY / ~/.dpchat-updater.key)."
    }
    if (Test-Path $existingRel) { Remove-Item $existingRel -Force }
    Write-Host "  [OK] Gói phát hành sẵn sàng tại: $StageRoot" -ForegroundColor Green
}

if ($SkipUpload) {
    Write-Host "[dpchat] Bỏ qua bước tải lên NUC (-SkipUpload)." -ForegroundColor DarkGray
    exit 0
}

Write-Host "[2/3] Đồng bộ gói lên NUC (${Target}:${RemoteDir}) qua SSH tar-pipe..." -ForegroundColor Yellow
& ssh.exe -p $Port $Target "mkdir -p '$RemoteDir'"
if ($LASTEXITCODE -ne 0) { throw "Không kết nối SSH tới NUC $Target!" }

# Đẩy các thư mục phiên bản (v*) lên TRƯỚC, sau đó mới đẩy latest.json / releases.json / SHA256SUMS.txt
# để client không bao giờ tải phải latest.json trỏ tới file .zip chưa upload xong.
Push-Location $StageRoot
try {
    $verDirs = if (-not [string]::IsNullOrWhiteSpace($SingleTagToUpload) -and (Test-Path $SingleTagToUpload)) {
        @($SingleTagToUpload)
    } else {
        Get-ChildItem -Directory -Filter 'v*' | Select-Object -ExpandProperty Name
    }
    if ($verDirs) {
        $tarVer = "tar.exe -cf - $($verDirs -join ' ') | ssh.exe -p $Port $Target `"tar -xf - -C '$RemoteDir'`""
        & cmd.exe /c $tarVer
        if ($LASTEXITCODE -ne 0) { throw "Đẩy thư mục phiên bản lên NUC thất bại!" }
    }
    $indexTemplate = Join-Path $PSScriptRoot "dpchat-index.html"
    if (Test-Path $indexTemplate) {
        Copy-Item $indexTemplate (Join-Path $StageRoot "index.html") -Force
    }
    $metaFiles = @('SHA256SUMS.txt', 'releases.json', 'latest.json', 'index.html') | Where-Object { Test-Path $_ }
    if ($metaFiles) {
        $tarMeta = "tar.exe -cf - $($metaFiles -join ' ') | ssh.exe -p $Port $Target `"tar -xf - -C '$RemoteDir'`""
        & cmd.exe /c $tarMeta
        if ($LASTEXITCODE -ne 0) { throw "Đẩy manifest lên NUC thất bại!" }
    }
} finally {
    Pop-Location
}

Write-Host "[3/3] Xác minh live tại $BaseUrl/latest.json ..." -ForegroundColor Cyan
$ok = $false
for ($i = 1; $i -le 5; $i++) {
    try {
        $resp = Invoke-RestMethod -Uri "$BaseUrl/latest.json" -Headers @{ 'Cache-Control' = 'no-cache' } -TimeoutSec 10
        Write-Host "  [LIVE OK] Phiên bản đang phát hành: v$($resp.version) ($($resp.pub_date))" -ForegroundColor Green
        $ok = $true
        break
    } catch {
        Start-Sleep -Seconds 2
    }
}
if (-not $ok) {
    Write-Warning "Chưa xác minh được $BaseUrl/latest.json. Kiểm tra trạng thái web-cho-mit trên NUC."
    exit 1
}

Write-Host ""
Write-Host "========================================================" -ForegroundColor Green
Write-Host "  PUBLISH DPCHAT LEN NUC THANH CONG 100%!" -ForegroundColor Green
Write-Host "  URL: $BaseUrl/latest.json" -ForegroundColor Green
Write-Host "========================================================" -ForegroundColor Green
