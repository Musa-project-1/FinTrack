param(
    [Parameter(Position = 0)]
    [ValidateSet("ui", "ui-check", "check", "test", "run", "android-dev", "stats")]
    [string]$Task = "check"
)

$ErrorActionPreference = "Continue"
$repoRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
$manifest = Join-Path $repoRoot "native\Cargo.toml"
$uiEntry = Join-Path $repoRoot "native\crates\finkas-app\ui\app.slint"
$slintViewer = Join-Path $repoRoot "native\target\tools\slint-viewer\slint-viewer.exe"
$cargoConfig = Join-Path $repoRoot ".cargo\config.toml"

$extraPaths = @()
$msysCandidates = @("C:\PROGRA~2\msys64\ucrt64\bin", "C:\msys64\ucrt64\bin")
foreach ($p in $msysCandidates) {
    if (Test-Path $p) {
        $extraPaths += $p
        break
    }
}

$rustBin = Join-Path $env:USERPROFILE ".rustup\toolchains\stable-x86_64-pc-windows-gnu\bin"
if (Test-Path $rustBin) {
    $extraPaths += $rustBin
}

$ndkHome = if ($env:ANDROID_NDK_HOME) {
    $env:ANDROID_NDK_HOME
} elseif ($env:NDK_HOME) {
    $env:NDK_HOME
} elseif ($env:ANDROID_NDK_ROOT) {
    $env:ANDROID_NDK_ROOT
} else {
    $null
}
if ($ndkHome) {
    $ndkBin = Join-Path $ndkHome "toolchains\llvm\prebuilt\windows-x86_64\bin"
    if (Test-Path $ndkBin) {
        $extraPaths += $ndkBin
    }
}

if ($extraPaths.Count -gt 0) {
    $env:Path = ($extraPaths -join ";") + ";" + $env:Path
}

if (-not $env:SCCACHE_DIR -and (Test-Path $cargoConfig)) {
    $cfgText = Get-Content -Path $cargoConfig -Raw -ErrorAction SilentlyContinue
    if ($cfgText -match '(?m)^\s*SCCACHE_DIR\s*=\s*"([^"]+)"') {
        $env:SCCACHE_DIR = $Matches[1]
    }
}

function Resolve-Sccache {
    $cmd = Get-Command sccache -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    $wingetPkgs = Join-Path $env:LOCALAPPDATA "Microsoft\WinGet\Packages"
    if (Test-Path $wingetPkgs) {
        $found = Get-ChildItem -Path $wingetPkgs -Filter "sccache.exe" -Recurse -ErrorAction SilentlyContinue |
            Select-Object -ExpandProperty FullName -First 1
        if ($found) { return $found }
    }
    return $null
}

switch ($Task) {
    "ui" {
        & $slintViewer $uiEntry
    }
    "ui-check" {
        & $slintViewer --check $uiEntry
    }
    "check" {
        cargo check --manifest-path $manifest --workspace
    }
    "test" {
        cargo test --manifest-path $manifest --workspace
    }
    "run" {
        cargo run --manifest-path $manifest -p finkas-app --bin finkas
    }
    "android-dev" {
        cargo build --manifest-path $manifest --target aarch64-linux-android -p finkas-app --lib --profile android-dev
    }
    "stats" {
        $sc = Resolve-Sccache
        if (-not $sc) {
            Write-Error "sccache not found in PATH or WinGet packages."
            exit 1
        }
        & $sc --show-stats
    }
}

exit $LASTEXITCODE
