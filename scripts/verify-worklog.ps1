# Verifies that every decision in .worklog/README.md has at least one commit with a
# matching "Decision: Dn" trailer, and that every short hash listed in the log resolves.
# Usage: powershell -File scripts/verify-worklog.ps1
$ErrorActionPreference = 'Continue'
$root = git rev-parse --show-toplevel
$log = Get-Content (Join-Path $root '.worklog/README.md') -Raw
$ids = [regex]::Matches($log, '(?m)^### (D\d+)\.') | ForEach-Object { $_.Groups[1].Value } | Select-Object -Unique
$fail = 0

$expected = 1
foreach ($id in $ids) {
    if ($id -ne "D$expected") { Write-Host "ORDER  $id (expected D$expected)"; $fail++ }
    $expected++
    $commits = git log --format=%h --grep="^Decision: $id`$"
    if (-not $commits) { Write-Host "MISSING $id has no tagged commit"; $fail++ }
    else { Write-Host ("OK     {0,-4} {1}" -f $id, ($commits -join ' ')) }
}

foreach ($m in [regex]::Matches($log, '`([0-9a-f]{7,40})`')) {
    $h = $m.Groups[1].Value
    git cat-file -e "$h^{commit}" 2>$null
    if ($LASTEXITCODE -ne 0) { Write-Host "BADHASH $h"; $fail++ }
}

# Trailers referencing decisions that are not in the log.
git log --format=%B | Select-String -Pattern '^Decision: (D\d+)$' | ForEach-Object { $_.Matches[0].Groups[1].Value } |
    Sort-Object -Unique | Where-Object { $ids -notcontains $_ } | ForEach-Object { Write-Host "UNLOGGED trailer $_"; $fail++ }

Write-Host "Worklog commits: $((git log --oneline -- .worklog/README.md | Measure-Object).Count)"
if ($fail -gt 0) { Write-Host "FAILED ($fail problems)"; exit 1 }
Write-Host 'All decision links verified.'
