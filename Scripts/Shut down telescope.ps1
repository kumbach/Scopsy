# Parks the telescope and then powers it off. It has to be switched on by hand again.
#
# Scopsy replaces %SCOPEIP% with the address of the telescope and %PCIP% with the address of
# this computer, in the parameters and also here. Without parameters it is for the telescope that
# Scopsy is connected to. To choose another: -ScopeIP 192.168.1.50

param(
    [string]$ScopeIP = '%SCOPEIP%',
    [string]$PcIP = '%PCIP%'
)

$ScopeIP = [Environment]::ExpandEnvironmentVariables($ScopeIP)
$PcIP = [Environment]::ExpandEnvironmentVariables($PcIP)

if (-not $ScopeIP -or $ScopeIP -like '*%*') {
    Write-Output 'The address of the telescope is not known. Connect Scopsy to it first.'
    exit 1
}
if (-not (Get-Command scopsy-cmd.exe -ErrorAction SilentlyContinue)) {
    Write-Output 'scopsy-cmd.exe was not found. It belongs in the folder of scopsy.exe.'
    exit 1
}

Write-Output "Shutting down the telescope at $ScopeIP from this computer ($PcIP)"

# Does nothing if it is parked already.
scopsy-cmd.exe --host $ScopeIP park
if ($LASTEXITCODE -ne 0) {
    Write-Output 'It was not shut down, as it did not park.'
    exit $LASTEXITCODE
}

scopsy-cmd.exe --host $ScopeIP shutdown
exit $LASTEXITCODE
