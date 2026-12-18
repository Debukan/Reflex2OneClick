#requires -Version 7.0
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Exe,
    [string]$FrameViewTerms = "$env:ProgramFiles\NVIDIA Corporation\FrameViewSDK\EULA.txt",
    [string]$Output = "$PSScriptRoot\..\dist"
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot\..").Path
$target = 'x86_64-pc-windows-msvc'
$metadata = cargo metadata --manifest-path "$root\Cargo.toml" --locked --offline --format-version 1 --filter-platform $target
if ($LASTEXITCODE) { throw 'Build the locked Windows target before packaging.' }
$packages = ($metadata | ConvertFrom-Json).packages
$app = $packages | Where-Object name -eq 'reflex2oneclick'
$version = $app.version
$binary = Get-Item -LiteralPath $Exe
if (!$version -or $binary.VersionInfo.ProductName -cne 'Reflex2OneClick' -or
    $binary.VersionInfo.ProductVersion -cne $version) { throw 'EXE does not match Cargo.toml.' }
if ((Get-Content -LiteralPath "$root\CHANGELOG.md") -cnotcontains "## $version") {
    throw 'Missing release notes.'
}

$bytes = [IO.File]::ReadAllBytes($binary.FullName)
$offset = [BitConverter]::ToInt32($bytes, 60)
if ([BitConverter]::ToUInt32($bytes, $offset) -ne 0x4550 -or
    [BitConverter]::ToUInt16($bytes, $offset + 4) -ne 0x8664) { throw 'Expected an x64 PE file.' }
$ascii = [Text.Encoding]::ASCII.GetString($bytes)
if (!$ascii.Contains('FvSDK_x64.dll')) { throw 'FrameView SDK marker missing.' }
foreach ($text in $ascii, [Text.Encoding]::Unicode.GetString($bytes)) {
    if ($text -match '(?i)[a-z]:[\\/]users[\\/]' -or $text.Contains($root)) {
        throw 'Local path in EXE. Check the release build flags.'
    }
}

# Only these files and the collected notices belong in a release.
$files = [ordered]@{
    'reflex2oneclick.exe' = $binary.FullName
    'licenses/FrameView-EULA.txt' = (Get-Item -LiteralPath $FrameViewTerms).FullName
}
foreach ($name in 'LICENSE','README.md','CHANGELOG.md','THIRD_PARTY.md','docs/ru.md',
    'docs/es.md','docs/settings-en.png','docs/statistics-en.png',
    'docs/statistics-ru.png','docs/statistics-es.png','docs/releasing.md',
    'assets/fonts/OFL-Sora.txt','assets/fonts/OFL-IBMPlexSans.txt','assets/fonts/OFL-JetBrainsMono.txt') {
    $files[$name] = (Get-Item -LiteralPath "$root/$name").FullName
}

# Some crates declare a standard license but omit its text from the published crate.
$apache = Join-Path (Split-Path ($packages | Where-Object name -eq 'anyhow').manifest_path) 'LICENSE-APACHE'
$boost = Join-Path (Split-Path ($packages | Where-Object name -eq 'error-code').manifest_path) 'LICENSE'
$inventory = @(
    "Reflex2OneClick $version | Windows x64 | Cargo.lock package inventory"
    'Includes build dependencies. License expressions are taken from the packages.'
    ''
    foreach ($pkg in $packages | Where-Object source | Sort-Object name, version) {
        $dir = Split-Path $pkg.manifest_path
        $notices = @(Get-ChildItem -LiteralPath $dir -File |
            Where-Object Name -Match '^(license|licence|unlicense|copying|notice|copyright)')
        if (!$notices.Count) {
            $notices = switch ($pkg.license) {
                'Apache-2.0' { Get-Item -LiteralPath $apache }
                'MIT OR Apache-2.0' { Get-Item -LiteralPath $apache }
                'BSL-1.0' { Get-Item -LiteralPath $boost }
                default {
                    if ($pkg.name -ne 'epaint_default_fonts') { throw "Review license for $($pkg.name)" }
                    Get-Item -LiteralPath $apache
                }
            }
        }
        if ($pkg.name -eq 'epaint_default_fonts') {
            $notices = @($notices) + @(Get-ChildItem -LiteralPath "$dir/fonts" -Filter '*.txt' -File)
        }
        $names = foreach ($notice in $notices) {
            $hash = (Get-FileHash -LiteralPath $notice.FullName).Hash
            $name = 'notice-' + $hash.Substring(0,12) + '.txt'
            $files["licenses/$name"] = $notice.FullName
            $name
        }
        "$($pkg.name) $($pkg.version) | $($pkg.license) | https://crates.io/crates/$($pkg.name)/$($pkg.version) | $($names -join ', ')"
    }
)

$dest = Join-Path $Output "v$version"
if (Test-Path -LiteralPath $dest) { throw "Choose a fresh output directory. Already exists: $dest" }
$dest = (New-Item -ItemType Directory -Path $dest).FullName
Copy-Item -LiteralPath $binary.FullName -Destination "$dest/reflex2oneclick.exe"
$files['reflex2oneclick.exe'] = "$dest/reflex2oneclick.exe"
$zip = "Reflex2OneClick-$version-win64.zip"
$archive = [IO.Compression.ZipFile]::Open("$dest/$zip", 'Create')
try {
    foreach ($entry in $files.GetEnumerator()) {
        [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $entry.Value, $entry.Key)
    }
    $writer = [IO.StreamWriter]::new($archive.CreateEntry('licenses/Rust-packages.txt').Open())
    try { $writer.WriteLine($inventory -join [Environment]::NewLine) } finally { $writer.Dispose() }
} finally { $archive.Dispose() }

$checksums = foreach ($name in 'reflex2oneclick.exe', $zip) {
    $hash = (Get-FileHash -LiteralPath "$dest/$name" -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash  $name"
}
Set-Content -LiteralPath "$dest/SHA256SUMS.txt" -Value $checksums -Encoding ascii
Write-Output $checksums
