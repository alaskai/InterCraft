# Builds the portable release: one folder with the program, the tools server, the
# geometry worker and its own Python, then zips it. Run from anywhere:
#   pwsh dev/package.ps1                 (or powershell -File dev\package.ps1)
# Needs Rust, and a Python 3.11 (64-bit) with pip, which is only used to download the
# worker's packages into the bundle. Windows only.
param(
    [string]$Out = (Join-Path (Split-Path -Parent $PSScriptRoot) "dist"),
    # A Python 3.11 with pip. The default is whatever "python" is.
    [string]$Python = "python",
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"
$repo = Split-Path -Parent $PSScriptRoot

# The Python that goes in the bundle. Pinned: the download is checked against this hash,
# which was taken from the file python.org served over HTTPS on 8 December 2026 (10.7 MB).
# python.org publishes no checksum for it to compare against.
$pythonVersion = "3.11.9"
$pythonUrl = "https://www.python.org/ftp/python/$pythonVersion/python-$pythonVersion-embed-amd64.zip"
$pythonSha256 = "009D6BF7E3B2DDCA3D784FA09F90FE54336D5B60F0E0F305C37F400BF83CFD3B"

$version = (Select-String -Path (Join-Path $repo "Cargo.toml") -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
$name = "InterCraft-$version-windows-x64"
$stage = Join-Path $Out $name
$zip = Join-Path $Out "$name.zip"

function Step($text) { Write-Host "`n== $text" -ForegroundColor Cyan }

if (-not $SkipBuild) {
    Step "Building the release programs"
    cargo build --release --locked -p intercraft -p intercraft-mcp
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
}
$target = (cargo metadata --format-version 1 --no-deps | ConvertFrom-Json).target_directory

Step "Setting up $stage"
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Path $stage | Out-Null
Copy-Item (Join-Path $target "release\intercraft.exe") $stage
Copy-Item (Join-Path $target "release\intercraft-mcp.exe") $stage

Step "Copying the worker and the example"
$worker = Join-Path $stage "worker"
New-Item -ItemType Directory -Path $worker | Out-Null
# The worker's own files, without its tests.
Get-ChildItem (Join-Path $repo "worker") -Filter *.py | Where-Object { $_.Name -notlike "test_*" } | Copy-Item -Destination $worker
Copy-Item (Join-Path $repo "worker\requirements.lock") $worker
Copy-Item (Join-Path $repo "examples") (Join-Path $stage "examples") -Recurse
Remove-Item (Join-Path $stage "examples\*\.intercraft*") -Recurse -Force -ErrorAction SilentlyContinue

Step "Adding Python $pythonVersion"
$cache = Join-Path $Out "downloads"
New-Item -ItemType Directory -Path $cache -Force | Out-Null
$embed = Join-Path $cache (Split-Path -Leaf $pythonUrl)
if (-not (Test-Path $embed)) { Invoke-WebRequest -Uri $pythonUrl -OutFile $embed -UseBasicParsing }
$hash = (Get-FileHash $embed -Algorithm SHA256).Hash
if ($hash -ne $pythonSha256) { throw "The Python download has the wrong hash ($hash)" }
$py = Join-Path $stage "python"
Expand-Archive $embed -DestinationPath $py
# Let it find its packages and the worker's own modules, wherever the folder is put.
$pth = Join-Path $py "python311._pth"
Set-Content $pth -Value @("python311.zip", ".", "Lib\site-packages", "..\worker", "import site")

Step "Installing the worker's packages"
$site = Join-Path $py "Lib\site-packages"
& $Python -m pip install --target $site -r (Join-Path $repo "worker\requirements.lock") --only-binary=:all: --no-compile --no-warn-script-location --disable-pip-version-check
if ($LASTEXITCODE -ne 0) { throw "pip failed" }
# Caches and test suites are not needed to run.
Get-ChildItem $site -Recurse -Directory -Include "__pycache__" | Remove-Item -Recurse -Force

Step "Writing the licence files"
Copy-Item (Join-Path $repo "LICENSE") $stage
& $Python (Join-Path $repo "dev\notices.py") $stage (Join-Path $repo "Cargo.toml")
if ($LASTEXITCODE -ne 0) { throw "the notices script failed" }
Copy-Item (Join-Path $repo "dev\README-release.txt") (Join-Path $stage "README.txt")

Step "Checking it works on its own"
# No Python on the path, none of the usual folders, and nothing from this checkout.
$saved = @{}
foreach ($key in "INTERCRAFT_PYTHON", "INTERCRAFT_WORKER", "LOCALAPPDATA", "PATH") { $saved[$key] = [Environment]::GetEnvironmentVariable($key) }
try {
    $env:INTERCRAFT_PYTHON = $null; $env:INTERCRAFT_WORKER = $null
    $env:LOCALAPPDATA = Join-Path $Out "empty-localappdata"
    New-Item -ItemType Directory -Path $env:LOCALAPPDATA -Force | Out-Null
    $env:PATH = "$env:SystemRoot\System32;$env:SystemRoot"
    $said = & (Join-Path $stage "intercraft-mcp.exe") --self-test
    if ($LASTEXITCODE -ne 0) { throw "the self-test failed:`n$said" }
    Write-Host $said
    if (-not ($said -match [regex]::Escape($py))) { throw "the self-test did not use the bundled Python:`n$said" }
}
finally {
    foreach ($key in $saved.Keys) { [Environment]::SetEnvironmentVariable($key, $saved[$key]) }
}

Step "Zipping"
if (Test-Path $zip) { Remove-Item $zip }
# Windows' own tar (Git for Windows ships a GNU tar that can't read "C:" paths).
& "$env:SystemRoot\System32\tar.exe" -a -c -f $zip -C $Out $name
if ($LASTEXITCODE -ne 0) { throw "zipping failed" }
$sum = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
Set-Content "$zip.sha256" -Value "$sum  $(Split-Path -Leaf $zip)"
"{0}: {1:N0} MB, sha256 {2}" -f $zip, ((Get-Item $zip).Length / 1MB), $sum
