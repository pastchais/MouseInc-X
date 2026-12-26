param(
    [Parameter(Mandatory)][System.IO.FileInfo]$Binary,
    [Parameter(Mandatory)][string]$Tag
)

$ErrorActionPreference = 'Stop'
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
$install = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if ($LASTEXITCODE -ne 0 -or !$install) { throw 'Visual Studio x64 build tools not found' }
$runtime = Get-Item "$install/VC/Redist/MSVC/*/x64/Microsoft.VC*.CRT/vcruntime140.dll" |
    Sort-Object { $_.VersionInfo.FileVersionRaw } -Descending | Select-Object -First 1
if (!$runtime) { throw 'Missing x64 vcruntime140.dll in Visual Studio Redist' }
$signature = Get-AuthenticodeSignature -LiteralPath $runtime.FullName
if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch '(^|, )O=Microsoft Corporation(,|$)') {
    throw 'Unverified Visual C++ runtime'
}
foreach ($file in @($Binary, $runtime)) {
    $reader = [System.Reflection.PortableExecutable.PEReader]::new($file.OpenRead())
    try {
        if ($reader.PEHeaders.CoffHeader.Machine -ne 'Amd64') { throw "Not a Windows x64 binary: $file" }
    } finally {
        $reader.Dispose()
    }
}

$metadata = cargo metadata --offline --locked --filter-platform x86_64-pc-windows-msvc --format-version 1 | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) { throw 'Cannot read locked dependencies' }
$model = @($metadata.packages | Where-Object name -eq 'bongocat-model')
if ($model.Count -ne 1) { throw 'Expected one BongoCat model package' }
$bongo = (Get-Item -LiteralPath $model[0].manifest_path).Directory.Parent.Parent.FullName
$payload = [ordered]@{
    'MouseInc-X.exe' = $Binary.FullName
    'vcruntime140.dll' = $runtime.FullName
    'README.txt' = "$PSScriptRoot/../docs/portable.txt"
    'docs/changes.md' = "$PSScriptRoot/../docs/releases/$Tag.md"
    'docs/licenses/BongoCat.txt' = "$bongo/LICENSE"
    'docs/licenses/Live2D-LICENSE.md' = "$bongo/vendor/cubism/5-r.5/LICENSE.md"
    'docs/licenses/Live2D-NOTICE.md' = "$bongo/vendor/cubism/5-r.5/NOTICE.md"
}

$name = "$($Binary.BaseName)-portable.zip"
$path = Join-Path $Binary.DirectoryName $name
$archive = [System.IO.Compression.ZipFile]::Open($path, 'Create')
try {
    foreach ($entry in $payload.GetEnumerator()) {
        $file = Get-Item -LiteralPath $entry.Value
        if (!$file.Length) { throw "Empty package input: $file" }
        [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $file.FullName, $entry.Key) | Out-Null
    }
    $notices = $archive.CreateEntry('docs/licenses/Rust-dependencies.txt')
    $writer = [System.IO.StreamWriter]::new($notices.Open())
    try {
        $texts = [ordered]@{}
        foreach ($package in $metadata.packages | Where-Object source | Sort-Object name, version) {
            $label = "$($package.name) $($package.version)"
            $writer.WriteLine("$label - $($package.license)")
            $folder = Split-Path -Parent $package.manifest_path
            foreach ($file in [System.IO.Directory]::EnumerateFiles($folder)) {
                if ([System.IO.Path]::GetFileName($file) -notmatch '^(LICEN[CS]E|NOTICE|COPYING|COPYRIGHT)([._-].*)?$') { continue }
                $content = [System.IO.File]::ReadAllText($file).Trim()
                if ($content) { $texts[$content] += "$label " }
            }
        }
        foreach ($entry in $texts.GetEnumerator()) {
            $writer.WriteLine()
            $writer.WriteLine($entry.Value.Trim())
            $writer.WriteLine($entry.Key)
        }
    } finally {
        $writer.Dispose()
    }
} finally {
    $archive.Dispose()
}
$hash = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
"$hash  $name`n" | Set-Content -LiteralPath "$path.sha256" -Encoding utf8NoBOM -NoNewline
Write-Host "Portable ZIP: $name"
Write-Host "SHA-256: $hash"
[pscustomobject]@{ Name = $name; Hash = $hash }
