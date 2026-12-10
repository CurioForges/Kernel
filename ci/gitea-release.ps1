# Gitea release helpers for Actions runners.
# Usage: . ci/gitea-release.ps1 -Repo 'atelier-engines'
# Every function accepts -Repo 'Owner/name' to act on another repository.
# Env: GITEA_TOKEN, GITEA_URL or GITHUB_SERVER_URL (defaults to CurioForge)
param(
  [string]$Repo = $(if ($env:GITHUB_REPOSITORY) { $env:GITHUB_REPOSITORY } else { 'Atelier/atelier-engines' }),
  [string]$BaseUrl = $(if ($env:GITEA_URL) { $env:GITEA_URL } elseif ($env:GITHUB_SERVER_URL) { $env:GITHUB_SERVER_URL } else { 'https://git.curioforge.top' }),
  [string]$Token = $(if ($env:GITEA_TOKEN) { $env:GITEA_TOKEN } else { $env:GITHUB_TOKEN })
)

if ($Repo -notmatch '/') { $Repo = "Atelier/$Repo" }
$script:DefaultRepo = $Repo
$script:BaseUrl = $BaseUrl
$script:Headers = @{ Authorization = "token $Token" }

function Get-GiteaApi {
  param([string]$RepoFull)
  if (-not $RepoFull) { $RepoFull = $script:DefaultRepo }
  if ($RepoFull -notmatch '/') { $RepoFull = "Atelier/$RepoFull" }
  return "$script:BaseUrl/api/v1/repos/$RepoFull"
}

function Gitea-GetRelease {
  param([string]$Tag, [string]$Repo)
  $api = Get-GiteaApi $Repo
  try {
    return Invoke-RestMethod -Uri "$api/releases/tags/$([uri]::EscapeDataString($Tag))" -Headers $script:Headers -TimeoutSec 30
  } catch {
    $code = 0
    if ($_.Exception.Response) {
      try { $code = [int]$_.Exception.Response.StatusCode } catch { $code = 0 }
    } elseif ($_.Exception.PSObject.Properties['StatusCode']) {
      $code = [int]$_.Exception.StatusCode
    }
    if ($code -eq 404) { return $null }
    throw
  }
}

function Gitea-EnsureRelease {
  param([string]$Tag, [string]$Title = 'Atelier domain artifacts', [string]$Notes = '', [switch]$Prerelease, [string]$Repo)
  $rel = Gitea-GetRelease -Tag $Tag -Repo $Repo
  if ($rel) { return $rel }
  $api = Get-GiteaApi $Repo
  $body = @{
    tag_name = $Tag
    name = $Title
    body = $Notes
    draft = $false
    prerelease = [bool]$Prerelease
    target_commitish = 'master'
  } | ConvertTo-Json -Compress
  return Invoke-RestMethod -Uri "$api/releases" -Method Post -Headers $script:Headers `
    -ContentType 'application/json; charset=utf-8' -Body ([Text.Encoding]::UTF8.GetBytes($body)) -TimeoutSec 60
}

function Gitea-ReleaseAssetNames {
  param([string]$Tag, [string]$Repo)
  $rel = Gitea-GetRelease -Tag $Tag -Repo $Repo
  if (-not $rel) { return @() }
  return @($rel.assets | ForEach-Object { $_.name })
}

function Gitea-DeleteAsset {
  param([string]$Tag, [string]$Name, [string]$Repo)
  $rel = Gitea-GetRelease -Tag $Tag -Repo $Repo
  if (-not $rel) { return }
  $asset = $rel.assets | Where-Object { $_.name -eq $Name }
  if ($asset) {
    $api = Get-GiteaApi $Repo
    Invoke-RestMethod -Uri "$api/releases/$($rel.id)/assets/$($asset.id)" -Method Delete -Headers $script:Headers -TimeoutSec 30 | Out-Null
  }
}

function Gitea-UploadAsset {
  param([string]$Tag, [string]$Path, [switch]$Clobber, [string]$Repo)
  $rel = Gitea-EnsureRelease -Tag $Tag -Repo $Repo
  $api = Get-GiteaApi $Repo
  $name = Split-Path -Leaf $Path
  if ($Clobber) { Gitea-DeleteAsset -Tag $Tag -Name $name -Repo $Repo }
  $bytes = [System.IO.File]::ReadAllBytes((Resolve-Path $Path).Path)
  $boundary = [guid]::NewGuid().ToString()
  $ms = New-Object System.IO.MemoryStream
  $enc = [Text.Encoding]::UTF8
  $head = "--$boundary`r`nContent-Disposition: form-data; name=`"attachment`"; filename=`"$name`"`r`nContent-Type: application/octet-stream`r`n`r`n"
  $tail = "`r`n--$boundary--`r`n"
  $hb = $enc.GetBytes($head); $tb = $enc.GetBytes($tail)
  $ms.Write($hb, 0, $hb.Length); $ms.Write($bytes, 0, $bytes.Length); $ms.Write($tb, 0, $tb.Length)
  return Invoke-RestMethod -Uri "$api/releases/$($rel.id)/assets?name=$([uri]::EscapeDataString($name))" `
    -Method Post -Headers $script:Headers -ContentType "multipart/form-data; boundary=$boundary" `
    -Body $ms.ToArray() -TimeoutSec 1800
}

function Gitea-DownloadAsset {
  param(
    [string]$Tag, [string]$Name, [string]$OutDir = '.', [string]$Repo,
    [ValidateRange(1, 600)][int]$StallSeconds = 45,
    [ValidateRange(1, 1800)][int]$MaxSeconds = 600
  )
  if (-not $Repo) { $Repo = $script:DefaultRepo }
  if ($Name -notmatch '^[A-Za-z0-9][A-Za-z0-9._+-]*$') { throw 'Invalid release asset filename' }
  Write-Host "Resolving release asset: $Repo@$Tag / $Name"
  $rel = Gitea-GetRelease -Tag $Tag -Repo $Repo
  if (-not $rel) { throw "release $Tag not found in $Repo" }
  $assets = @($rel.assets | Where-Object { $_.name -ceq $Name })
  if ($assets.Count -ne 1) { throw "asset $Name not uniquely identified in $Tag of $Repo" }
  $asset = $assets[0]
  $source = [uri]$script:BaseUrl
  $url = [uri]$(if ($asset.browser_download_url) {
    $asset.browser_download_url
  } else {
    "$(Get-GiteaApi $Repo)/releases/$($rel.id)/assets/$($asset.id)"
  })
  if (-not $url.IsAbsoluteUri -or $url.UserInfo -or $url.Scheme -notin 'http', 'https' -or
      $url.GetLeftPart([UriPartial]::Authority) -ne $source.GetLeftPart([UriPartial]::Authority)) {
    throw 'Asset download must begin on the configured Gitea origin'
  }
  $authorization = $script:Headers.Authorization
  if ($authorization -match '[\r\n]') { throw 'Invalid Gitea authorization header' }
  $curlName = if ([Environment]::OSVersion.Platform -eq 'Win32NT') { 'curl.exe' } else { 'curl' }
  $curl = (Get-Command $curlName -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
  New-Item -ItemType Directory -Force $OutDir | Out-Null
  $out = Join-Path $OutDir $Name
  $part = "$out.$([guid]::NewGuid().ToString('N')).part"
  $protocols = if ($source.Scheme -eq 'https') { '=https' } else { '=http,https' }
  $timer = [Diagnostics.Stopwatch]::StartNew()
  Write-Host "Downloading $Name (expected=$($asset.size) bytes, stall=${StallSeconds}s, max=${MaxSeconds}s)"
  try {
    # Do not pass the credential in the process arguments or use a query-token fallback.
    # curl strips Authorization on cross-origin redirects unless --location-trusted is used.
    $PSNativeCommandUseErrorActionPreference = $false
    $stats = "Authorization: $authorization" |
      & $curl --disable --silent --fail --location --max-redirs 4 --globoff `
        --proto $protocols --proto-redir $protocols --connect-timeout 20 `
        --speed-limit 1 --speed-time $StallSeconds --max-time $MaxSeconds `
        --header '@-' --output $part --write-out '%{http_code} %{size_download}' --url $url.AbsoluteUri
    $code = $LASTEXITCODE
    $elapsed = $timer.ElapsedMilliseconds
    if ($code -ne 0 -or $stats -notmatch '^2\d{2} \d+$') {
      if ($stats -notmatch '^\d{3} \d+$') { $stats = 'unavailable' }
      throw "Download failed: $Name (curl=$code, HTTP/bytes=$stats, elapsed=${elapsed}ms)"
    }
    $size = (Get-Item -LiteralPath $part -ErrorAction Stop).Length
    if ($null -ne $asset.size -and $size -ne [long]$asset.size) {
      throw "Download length mismatch: $Name (expected=$($asset.size), received=$size)"
    }
    Move-Item -LiteralPath $part -Destination $out -Force -ErrorAction Stop
    Write-Host "Downloaded $Name (bytes=$size, elapsed=${elapsed}ms)"
  } finally {
    if (Test-Path -LiteralPath $part) { Remove-Item -LiteralPath $part -Force }
  }
  return $out
}
