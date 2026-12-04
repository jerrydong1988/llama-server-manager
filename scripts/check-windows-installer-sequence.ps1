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
    foreach ($action in 'FileCost','LsmSelectRuntimeSlot','CostFinalize','LsmPrepareUpgrade','InstallValidate','LsmVerifyDesktopExit','RemoveExistingProducts','CreateFolders','DuplicateFiles','InstallFinalize','LsmCommitUpgrade') {
        if (-not $sequence.ContainsKey($action) -or $sequence[$action] -le $previous) {
            throw "Missing or misordered MSI action $action"
        }
        $previous = $sequence[$action]
    }
    $copy = $database.OpenView("SELECT DestFolder FROM DuplicateFile WHERE FileKey = 'LsmCopyHost'")
    try {
        [void]$copy.Execute()
        $entry = $copy.Fetch()
        if (-not $entry -or $entry.StringData(1) -ne 'LsmRuntimeSlot') {
            throw 'The runtime copy must use the pre-costed private slot directory'
        }
    } finally {
        if ($entry) { [void][Runtime.InteropServices.Marshal]::ReleaseComObject($entry) }
        [void]$copy.Close()
        [void][Runtime.InteropServices.Marshal]::ReleaseComObject($copy)
    }
    Write-Output "Desktop exit, runtime copy destination and handoff sequence verified in $($package.Name)"
} finally {
    if ($view) { [void]$view.Close(); [void][Runtime.InteropServices.Marshal]::ReleaseComObject($view) }
    if ($database) { [void][Runtime.InteropServices.Marshal]::ReleaseComObject($database) }
    [void][Runtime.InteropServices.Marshal]::ReleaseComObject($installer)
}
