# Parks the telescope: it folds the arm and stays switched on.
#
# Scopsy replaces %SCOPEIP% with the address of the telescope, in the parameters and also here.
# Without parameters it is for the telescope that Scopsy is connected to. To choose another:
# -ScopeIP 192.168.1.50

param(
    [string]$ScopeIP = '%SCOPEIP%'
)

$ScopeIP = [Environment]::ExpandEnvironmentVariables($ScopeIP)

if (-not $ScopeIP -or $ScopeIP -like '*%*') {
    Write-Output 'The address of the telescope is not known. Connect Scopsy to it first.'
    exit 1
}
if (-not (Get-Command scopsy-cmd.exe -ErrorAction SilentlyContinue)) {
    Write-Output 'scopsy-cmd.exe was not found. It belongs in the folder of scopsy.exe.'
    exit 1
}

Write-Output "Parking the telescope at $ScopeIP"

# Does nothing if it is parked already.
scopsy-cmd.exe --host $ScopeIP park
exit $LASTEXITCODE
