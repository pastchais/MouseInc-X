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

$name = "MouseInc-X-$tag-windows-x86_64.exe"
New-Item -ItemType Directory -Path dist -Force | Out-Null
Copy-Item -LiteralPath $binary.FullName -Destination "dist/$name"
$hash = (Get-FileHash -LiteralPath "dist/$name" -Algorithm SHA256).Hash.ToLowerInvariant()
"$hash  $name" | Set-Content "dist/$name.sha256" -Encoding utf8NoBOM
"$($notes.Trim())`n`nSHA-256 ``$hash``" | Set-Content dist/release-notes.md -Encoding utf8NoBOM

$repo = if ($env:GITHUB_REPOSITORY) { $env:GITHUB_REPOSITORY } else { 'pastchais/MouseInc-X' }
$baseUrl = "https://github.com/$repo/releases/download/$tag"
$shaName = "$name.sha256"
$shaHash = (Get-FileHash -LiteralPath "dist/$shaName" -Algorithm SHA256).Hash.ToLowerInvariant()
$manifest = [ordered]@{
    tag_name = $tag
    published_at = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    body = $notes.Trim()
    prerelease = $false
    draft = $false
    assets = @(
        [ordered]@{
            name = $name
            size = (Get-Item -LiteralPath "dist/$name").Length
            sha256 = $hash
            browser_download_url = "$baseUrl/$name"
        },
        [ordered]@{
            name = $shaName
            size = (Get-Item -LiteralPath "dist/$shaName").Length
            sha256 = $shaHash
            browser_download_url = "$baseUrl/$shaName"
        }
    )
}
$manifest | ConvertTo-Json -Depth 5 | Set-Content dist/latest-manifest.json -Encoding utf8NoBOM
