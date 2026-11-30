# assert-clean-tree.ps1 -Label <text>
#
# Prints the output of "git status --porcelain" and throws when it prints
# anything, untracked files included (build.rs stamps "<sha>-dirty" for exactly
# that condition). A git failure is a refusal too. Run from the checkout root at
# three checkpoints: before copying inputs, after copying them, after the build.
# Written for Windows PowerShell 5.1: git's stderr is not allowed to become a
# terminating error, the exit code decides.
param(
    [Parameter(Mandatory = $true)][string]$Label
)

$previous = $ErrorActionPreference
$ErrorActionPreference = "Continue"
$output = & git status --porcelain 2>&1
$exitCode = $LASTEXITCODE
$ErrorActionPreference = $previous

if ($exitCode -ne 0) {
    throw "git status --porcelain failed at checkpoint '$Label' (exit $exitCode): $($output | Out-String)"
}
$lines = @($output | ForEach-Object { "$_" } | Where-Object { $_.Trim() -ne "" })
Write-Host "==> git status --porcelain [$Label]:"
if ($lines.Count -eq 0) {
    Write-Host "    (empty)"
    return
}
foreach ($line in $lines) { Write-Host "    $line" }
throw "REFUSED: the worktree is not clean at checkpoint '$Label' (a -dirty build ID would follow)."
