param([switch]$Portable)

$ErrorActionPreference = 'Stop'
$metadata = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed' }
$tag = "v$($metadata.packages[0].version)"
if ($tag -cnotmatch '^v[0-9]+\.[0-9]+\.[0-9]+$') { throw "Expected a stable version, got $tag" }
if ($env:GITHUB_REF_TYPE -eq 'tag' -and $env:GITHUB_REF_NAME -cne $tag) {
    throw "Tag $env:GITHUB_REF_NAME does not match Cargo version $tag"
}

$notes = Get-Content -LiteralPath "docs/releases/$tag.md" -Raw
if ([string]::IsNullOrWhiteSpace($notes)) { throw "Missing notes for $tag" }
$binary = Get-Item -LiteralPath (Join-Path $metadata.target_directory 'release/MouseInc-X.exe')
if ($binary.Length -le 0 -or $binary.Length -gt 256MB) { throw 'Unexpected executable size' }
if ($binary.VersionInfo.ProductName -cne 'MouseInc-X' -or
    "v$($binary.VersionInfo.ProductVersion)" -cne $tag -or "v$($binary.VersionInfo.FileVersion)" -cne $tag) {
    throw "Executable version does not match $tag. Rebuild with cargo build --locked --release."
}

$name = "MouseInc-X-$tag-windows-x86_64.exe"
$root = if ($Portable) { 'dist' } else { 'dist/updates' }
$destination = "$root/$tag"
if (Test-Path -LiteralPath $destination) { throw "Refusing to overwrite an existing release: $destination" }

$parent = New-Item -ItemType Directory -Path $root -Force
$stageName = ".stage-$tag-$([guid]::NewGuid().ToString('N'))"
$out = Join-Path $parent.FullName $stageName
New-Item -ItemType Directory -Path $out | Out-Null
try {
    Copy-Item -LiteralPath $binary.FullName -Destination "$out/$name"
    $hash = (Get-FileHash -LiteralPath "$out/$name" -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash  $name`n" | Set-Content "$out/$name.sha256" -Encoding utf8NoBOM -NoNewline

    $repo = if ($env:GITHUB_REPOSITORY) { $env:GITHUB_REPOSITORY } else { 'pastchais/MouseInc-X' }
    $baseUrl = "https://github.com/$repo/releases/download/$tag"
    $shaName = "$name.sha256"
    $shaHash = (Get-FileHash -LiteralPath "$out/$shaName" -Algorithm SHA256).Hash.ToLowerInvariant()
    $manifest = [ordered]@{
        tag_name = $tag
        published_at = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
        body = $notes.Trim()
        prerelease = $false
        draft = $false
        assets = @(
            [ordered]@{
                name = $name
                size = (Get-Item -LiteralPath "$out/$name").Length
                sha256 = $hash
                browser_download_url = "$baseUrl/$name"
            },
            [ordered]@{
                name = $shaName
                size = (Get-Item -LiteralPath "$out/$shaName").Length
                sha256 = $shaHash
                browser_download_url = "$baseUrl/$shaName"
            }
        )
    }
    $manifest | ConvertTo-Json -Depth 5 | Set-Content "$out/latest-manifest.json" -Encoding utf8NoBOM

    if ($Portable) {
        $zip = & "$PSScriptRoot/../packaging/portable.ps1" -Binary (Get-Item -LiteralPath "$out/$name") -Tag $tag
        @(
            "[下载 Windows x64 便携版]($baseUrl/$($zip.Name))"
            ""
            $notes.Trim()
            ""
            "- ZIP SHA-256 ``$($zip.Hash)``"
            "- EXE SHA-256 ``$hash``"
        ) | Set-Content "$out/release-notes.md" -Encoding utf8NoBOM
    } else {
        "$($notes.Trim())`n`nSHA-256 ``$hash``" | Set-Content "$out/release-notes.md" -Encoding utf8NoBOM
    }
    Rename-Item -LiteralPath $out -NewName $tag
} catch {
    $stage = Get-Item -LiteralPath $out -Force
    if ($stage.Parent.FullName -eq $parent.FullName -and $stage.Name -ceq $stageName -and !$stage.LinkType) {
        Remove-Item -LiteralPath $stage.FullName -Recurse -Force
    }
    throw
}

if ($env:GITHUB_OUTPUT) { "asset_dir=$destination" >> $env:GITHUB_OUTPUT }
Write-Host "Release assets: $destination"
