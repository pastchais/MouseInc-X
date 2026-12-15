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
