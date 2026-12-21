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
    foreach ($action in 'FileCost','LsmSelectRuntimeSlot','CostFinalize','LsmPrepareUpgrade','InstallValidate','LsmVerifyDesktopExit','RemoveExistingProducts','RemoveFiles','CreateFolders','InstallFiles','DuplicateFiles','LsmSetVerifySlot','LsmVerifyRuntimeImage','InstallFinalize','LsmCommitUpgrade') {
        if (-not $sequence.ContainsKey($action) -or $sequence[$action] -le $previous) {
            throw "Missing or misordered MSI action $action"
        }
        $previous = $sequence[$action]
    }
    $refresh = $database.OpenView("SELECT Component_, FileName, DirProperty, InstallMode FROM RemoveFile WHERE FileKey = 'LsmRefreshIdleHost'")
    try {
        [void]$refresh.Execute()
        $row = $refresh.Fetch()
        if (-not $row -or $row.StringData(1) -ne 'LsmRuntimeCopy' -or
            $row.StringData(2).Split('|')[-1] -ne 'lsm-runtime-host.exe' -or
            $row.StringData(3) -ne 'LsmRuntimeSlot' -or $row.IntegerData(4) -ne 1) {
            throw 'Only the preselected runtime host may be refreshed on install'
        }
    } finally {
        if ($row) { [void][Runtime.InteropServices.Marshal]::ReleaseComObject($row) }
        [void]$refresh.Close()
        [void][Runtime.InteropServices.Marshal]::ReleaseComObject($refresh)
    }
    $copy = $database.OpenView("SELECT DestFolder, Component_, File_, DestName FROM DuplicateFile WHERE FileKey = 'LsmCopyHost'")
    try {
        [void]$copy.Execute()
        $entry = $copy.Fetch()
        if (-not $entry -or $entry.StringData(1) -ne 'LsmRuntimeSlot' -or
            $entry.StringData(2) -ne 'LsmRuntimeCopy' -or $entry.StringData(3) -ne 'Path' -or
            $entry.StringData(4).Split('|')[-1] -ne 'lsm-runtime-host.exe') {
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
