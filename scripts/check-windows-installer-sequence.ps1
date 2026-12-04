param([Parameter(Mandatory)][string]$Msi)
$ErrorActionPreference = 'Stop'
$package = Get-Item -LiteralPath $Msi
$installer = New-Object -ComObject WindowsInstaller.Installer
try {
    $database = $installer.OpenDatabase($package.FullName, 0)
    $view = $database.OpenView('SELECT Action, Sequence FROM InstallExecuteSequence')
    [void]$view.Execute()
    $sequence = @{}
    while ($row = $view.Fetch()) {
        $sequence[$row.StringData(1)] = $row.IntegerData(2)
        [void][Runtime.InteropServices.Marshal]::ReleaseComObject($row)
    }
    $previous = 0
    foreach ($action in 'CostFinalize','LsmPrepareUpgrade','InstallValidate','LsmVerifyDesktopExit','RemoveExistingProducts','DuplicateFiles','InstallFinalize','LsmCommitUpgrade') {
        if (-not $sequence.ContainsKey($action) -or $sequence[$action] -le $previous) {
            throw "Missing or misordered MSI action $action"
        }
        $previous = $sequence[$action]
    }
    Write-Output "Desktop exit and runtime handoff sequence verified in $($package.Name)"
} finally {
    if ($view) { [void]$view.Close(); [void][Runtime.InteropServices.Marshal]::ReleaseComObject($view) }
    if ($database) { [void][Runtime.InteropServices.Marshal]::ReleaseComObject($database) }
    [void][Runtime.InteropServices.Marshal]::ReleaseComObject($installer)
}
