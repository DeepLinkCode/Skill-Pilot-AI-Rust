# Checks that every URL in seeds/resources.json responds (2xx/3xx). Run before a release.
# Usage: pwsh scripts/check-resources.ps1
$root = git rev-parse --show-toplevel
$data = Get-Content (Join-Path $root 'seeds/resources.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$urls = $data.skills.PSObject.Properties | ForEach-Object { $_.Value } | ForEach-Object { $_.url } | Sort-Object -Unique
$fail = 0
foreach ($u in $urls) {
    $code = & curl.exe -s -o NUL -w '%{http_code}' -L --max-time 20 -A 'Mozilla/5.0 SkillPilot link check' $u
    if ($code -match '^[23]') { Write-Host "OK   $code $u" } else { Write-Host "FAIL $code $u"; $fail++ }
}
Write-Host "$($urls.Count) URLs, $fail failed"
if ($fail -gt 0) { exit 1 }
