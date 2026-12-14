<#
.SYNOPSIS
  Đóng gói bản build Windows của DPZalo, ký Ed25519 (latest.json + releases.json)
  và đồng bộ lên NUC (https://khanhhuyen.store/dpzalo).

.EXAMPLE
  $env:UPDATER_SIGNING_KEY = "<base64-private-key>"
  $env:DPZALO_NUC_HOST = "user@192.168.1.10"
  $env:DPZALO_NUC_DIR  = "/var/www/khanhhuyen.store/dpzalo"
  .\scripts\publish-nuc.ps1 -Notes "Sửa lỗi & nâng cấp hiệu năng"
#>
param(
    [string]$Version = "",
    [string]$BaseUrl = "https://khanhhuyen.store/dpzalo",
    [string]$Notes = "",
    [string]$NucHost = $env:DPZALO_NUC_HOST,
    [string]$NucRemoteDir = $env:DPZALO_NUC_DIR,
    [switch]$SkipUpload
)

$ErrorActionPreference = "Stop"
$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
Set-Location $RepoRoot

if ([string]::IsNullOrWhiteSpace($Version)) {
    $verLine = Select-String -Path "Cargo.toml" -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1
    if (-not $verLine) { throw "Không đọc được version từ Cargo.toml" }
    $Version = $verLine.Matches[0].Groups[1].Value
}
$Version = $Version.TrimStart("v", "V")
$Tag = "v$Version"

$ZipPath = Join-Path $RepoRoot "dist\dpzalo-windows-x64.zip"
$SetupPath = Join-Path $RepoRoot "dist\DPZalo-Setup-x64.exe"
if (-not (Test-Path $ZipPath)) {
    throw "Không tìm thấy $ZipPath. Hãy build bản Windows release trước."
}

$StageRoot = Join-Path $RepoRoot "dist\nuc-publish"
$VerDir = Join-Path $StageRoot $Tag
New-Item -ItemType Directory -Force -Path $VerDir | Out-Null

Copy-Item $ZipPath (Join-Path $VerDir "dpzalo-windows-x64.zip") -Force
if (Test-Path $SetupPath) {
    Copy-Item $SetupPath (Join-Path $VerDir "DPZalo-Setup-x64.exe") -Force
}

if ([string]::IsNullOrWhiteSpace($env:UPDATER_SIGNING_KEY)) {
    $keyFile = Join-Path $env:USERPROFILE ".dpzalo-updater.key"
    if (Test-Path $keyFile) {
        $env:UPDATER_SIGNING_KEY = (Get-Content -Raw $keyFile).Trim()
    }
}

$pyArgs = @(
    "scripts/generate-latest-json.py",
    "--version", $Version,
    "--base-url", $BaseUrl,
    "--assets-dir", $VerDir,
    "--out-dir", $StageRoot,
    "--notes", $Notes,
    "--require-signing-key"
)
python @pyArgs
if ($LASTEXITCODE -ne 0) {
    throw "Tạo manifest latest.json thất bại (kiểm tra UPDATER_SIGNING_KEY và gói cryptography)."
}

Write-Host "[dpzalo] Đã chuẩn bị gói phát hành tại: $StageRoot" -ForegroundColor Green

if ($SkipUpload) {
    Write-Host "[dpzalo] Bỏ qua bước tải lên NUC (-SkipUpload)."
    exit 0
}

if ([string]::IsNullOrWhiteSpace($NucHost) -or [string]::IsNullOrWhiteSpace($NucRemoteDir)) {
    Write-Host "[dpzalo] Chưa cấu hình DPZALO_NUC_HOST / DPZALO_NUC_DIR." -ForegroundColor Yellow
    Write-Host "  Đặt biến môi trường hoặc truyền -NucHost 'user@nuc-ip' -NucRemoteDir '/var/www/khanhhuyen.store/dpzalo'"
    Write-Host "  Hoặc tự copy thư mục '$StageRoot' lên web root của khanhhuyen.store/dpzalo."
    exit 0
}

Write-Host "[dpzalo] Đang đồng bộ lên NUC (${NucHost}:${NucRemoteDir})..." -ForegroundColor Cyan
ssh $NucHost "mkdir -p '$NucRemoteDir/$Tag'"
if ($LASTEXITCODE -ne 0) { throw "Không tạo được thư mục đích trên NUC" }

# Đẩy tệp nhị phân phiên bản mới lên trước, sau đó mới cập nhật latest.json / releases.json
# để người dùng không bao giờ đọc phải latest.json trỏ tới file .zip chưa upload xong.
scp -r "$VerDir/*" "${NucHost}:$NucRemoteDir/$Tag/"
if ($LASTEXITCODE -ne 0) { throw "Upload thư mục $Tag lên NUC thất bại" }

scp "$StageRoot\SHA256SUMS.txt" "$StageRoot\releases.json" "$StageRoot\latest.json" "${NucHost}:$NucRemoteDir/"
if ($LASTEXITCODE -ne 0) { throw "Upload manifest lên NUC thất bại" }

Write-Host "[dpzalo] Đồng bộ hoàn tất! Kiểm tra: $BaseUrl/latest.json" -ForegroundColor Green
