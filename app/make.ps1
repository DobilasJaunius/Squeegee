# Makes squeegee.res from squeegee.rc. Needs rc.exe, which comes with the Windows SDK, and Python for the icon.
$rc = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\rc.exe" | Sort-Object FullName | Select-Object -Last 1
python "$PSScriptRoot\icon.py"
Push-Location $PSScriptRoot
& $rc.FullName /nologo /fo squeegee.res squeegee.rc
Pop-Location
