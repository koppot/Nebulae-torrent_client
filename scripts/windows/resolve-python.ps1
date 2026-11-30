# Dot-source this file; it defines Resolve-Python.
#
# Returns the full path of a working Python 3 interpreter, or $null.
# "Get-Command python" alone is not enough on Windows: a fresh machine has the
# Microsoft Store stub (...\Microsoft\WindowsApps\python.exe) on PATH, which
# exists but only prints "Python was not found" and exits 9009. Every candidate
# is therefore run with --version and must answer "Python 3.x"; the Store stub
# is skipped by path. The py launcher is accepted last. Works on Windows
# PowerShell 5.1 and pwsh 7 (stderr of a failing candidate is swallowed in a
# try/catch because 5.1 turns native stderr into an error under -Stop).
function Resolve-Python {
    foreach ($name in 'python', 'python3', 'py') {
        foreach ($cmd in @(Get-Command $name -All -ErrorAction SilentlyContinue)) {
            if ($cmd.CommandType -ne 'Application') { continue }
            $src = $cmd.Source
            if (($src -replace '/', '\') -like '*\Microsoft\WindowsApps\*') { continue }
            $saved = $ErrorActionPreference
            $ErrorActionPreference = 'Continue'
            try {
                $out = (& $src --version 2>&1 | Out-String)
                $code = $LASTEXITCODE
            } catch {
                $out = ''
                $code = 1
            } finally {
                $ErrorActionPreference = $saved
            }
            if ($code -eq 0 -and $out -match '^\s*Python 3\.') { return $src }
        }
    }
    return $null
}
