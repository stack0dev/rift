# Install Stack0 Rift on Windows (x86_64).
# Usage:
#   irm https://raw.githubusercontent.com/stack0dev/rift/main/scripts/install.ps1 | iex
# Environment overrides:
#   $env:RIFT_REPO        GitHub owner/repo (default: stack0dev/rift)
#   $env:RIFT_VERSION     Release tag (default: latest)
#   $env:RIFT_INSTALL_DIR Install directory (default: $env:LOCALAPPDATA\rift\bin)
$ErrorActionPreference = "Stop"

$Repo = if ($env:RIFT_REPO) { $env:RIFT_REPO } else { "stack0dev/rift" }
$InstallDir = if ($env:RIFT_INSTALL_DIR) { $env:RIFT_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "rift\bin" }
$Version = if ($env:RIFT_VERSION) { $env:RIFT_VERSION } else { "latest" }
$Target = "x86_64-pc-windows-msvc"

if ($Version -eq "latest") {
    $release = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest"
    $Version = $release.tag_name
    if (-not $Version) {
        throw "Could not determine latest release tag for $Repo"
    }
}

$Archive = "rift-$Version-$Target.zip"
$BaseUrl = "https://github.com/$Repo/releases/download/$Version"
$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("rift-install-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $TmpDir | Out-Null

try {
    $ArchivePath = Join-Path $TmpDir $Archive
    $SumsPath = Join-Path $TmpDir "SHA256SUMS.txt"
    Write-Host "Downloading $Archive..."
    Invoke-WebRequest -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath
    Invoke-WebRequest -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $SumsPath

    $SumLine = Get-Content $SumsPath | Where-Object { $_ -match "\s$([regex]::Escape($Archive))$" } | Select-Object -First 1
    if (-not $SumLine) {
        throw "$Archive not found in SHA256SUMS.txt"
    }
    $Expected = ($SumLine -split "\s+")[0].ToLowerInvariant()
    $Actual = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($Actual -ne $Expected) {
        throw "SHA-256 mismatch for $Archive (expected $Expected, got $Actual)"
    }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    Expand-Archive -Path $ArchivePath -DestinationPath $InstallDir -Force
    Write-Host "Installed rift $Version to $(Join-Path $InstallDir 'rift.exe')"

    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    if (-not ($UserPath -split ";" | Where-Object { $_ -eq $InstallDir })) {
        Write-Host ""
        Write-Host "Add $InstallDir to your PATH:"
        Write-Host "  [Environment]::SetEnvironmentVariable('Path', `$env:Path + ';$InstallDir', 'User')"
    }
} finally {
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $TmpDir
}
