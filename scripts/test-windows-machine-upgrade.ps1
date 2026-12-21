param(
    [Parameter(Mandatory)][string]$Msi,
    [Parameter(Mandatory, ParameterSetName='Migration')][string]$Migration,
    [Parameter(Mandatory, ParameterSetName='SameVersion')][switch]$SameVersionOnly
)
$ErrorActionPreference = 'Stop'
# This exercises the production UpgradeCode and must never replace a developer's installation.
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:RUNNER_OS -ne 'Windows') {
    throw 'Run the machine-wide upgrade regression on a disposable GitHub-hosted Windows runner.'
}
$installer = New-Object -ComObject WindowsInstaller.Installer
$upgradeCode = '{87A2F50B-9315-5DCA-99DC-2D9413B69730}'
function Get-RelatedProducts { @($installer.RelatedProducts($upgradeCode) | Where-Object { $_ }) }
function Get-Identity([string]$File) {
    $db = $installer.OpenDatabase($File, 0)
    try {
        $view = $db.OpenView('SELECT Property, Value FROM Property')
        [void]$view.Execute()
        $props = @{}
        while ($row = $view.Fetch()) {
            $props[$row.StringData(1)] = $row.StringData(2)
            [void][Runtime.InteropServices.Marshal]::ReleaseComObject($row)
        }
        if ($props.UpgradeCode -ne $upgradeCode -or $props.ProductName -ne 'LlamaServerManager' -or $props.ALLUSERS -ne '1') {
            throw 'Unexpected MSI product or installation scope'
        }
        return $props
    } finally {
        if ($view) { [void]$view.Close(); [void][Runtime.InteropServices.Marshal]::ReleaseComObject($view) }
        [void][Runtime.InteropServices.Marshal]::ReleaseComObject($db)
    }
}
function Invoke-Transaction([string]$Operation, [string]$Product, [string]$Label, [string[]]$Properties, [int[]]$Expected = @(0,3010)) {
    $log = Join-Path $scratch ($Label + '.log')
    $start = [Diagnostics.ProcessStartInfo]::new((Join-Path $env:WINDIR 'System32/msiexec.exe'))
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.WindowStyle = 'Hidden'
    $settings = foreach ($property in $Properties) {
        $key, $value = $property -split '=', 2
        if ($key -notin 'INSTALLDIR','REINSTALL','REINSTALLMODE' -or $value.Contains('"')) { throw 'Unexpected test property' }
        '{0}="{1}"' -f $key, $value
    }
    # Windows Installer parses public property values itself, including quotes.
    $start.Arguments = ('{0} "{1}" /passive /norestart /L*v "{2}" {3}' -f $Operation, $Product, $log, ($settings -join ' '))
    $process = [Diagnostics.Process]::Start($start)
    try {
        if (-not $process.WaitForExit(180000)) { throw "Windows Installer timed out in $Label" }
        if ($process.ExitCode -notin $Expected) {
            Select-String -LiteralPath $log -Pattern 'LsmPrepareUpgrade|LsmVerifyRuntimeImage|LsmKeepExistingSlots|Return value 3|1303|os error|staged runtime host|lsm-runtime-host.exe' |
                Select-Object -Last 15 | ForEach-Object { Write-Host $_.Line }
            throw "Windows Installer returned $($process.ExitCode) in $Label"
        }
    } finally { $process.Dispose() }
}
if (@(Get-RelatedProducts).Count) { throw 'The runner already has a related installation' }
$runId = [guid]::NewGuid().ToString('N')
$scratch = Join-Path $env:RUNNER_TEMP ("lsm-msi-scope-" + $runId)
$target = Join-Path $env:ProgramFiles ("LsmMsiRegression-" + $runId)
if ((Test-Path -LiteralPath $target) -or (Test-Path -LiteralPath $scratch)) { throw 'Test roots already exist' }
[void][IO.Directory]::CreateDirectory($scratch)
$oldCode = $null
$newCode = $null
$savedAcl = $null
$verified = $false
$hosts = Join-Path $target 'runtime-hosts'
try {
    $candidate = (Get-Item -LiteralPath $Msi).FullName
    $new = Get-Identity $candidate
    $newCode = $new.ProductCode
    $desktop = Join-Path $target 'llama-server-manager.exe'
    $slot0 = Join-Path $hosts 'slot-0/lsm-runtime-host.exe'
    $slot1 = Join-Path $hosts 'slot-1/lsm-runtime-host.exe'
    if ($SameVersionOnly) {
        Invoke-Transaction '/i' $candidate 'baseline' @("INSTALLDIR=$target")
        $expectedHash = (Get-FileHash -LiteralPath $desktop).Hash
        if ((Get-FileHash -LiteralPath $slot0).Hash -ne $expectedHash) { throw 'Fresh install slot mismatch' }

        # Simulate two older builds of the same version without running either.
        # Appending an overlay changes the bytes but preserves the PE version resource.
        [void][IO.Directory]::CreateDirectory((Split-Path -Parent $slot1))
        [IO.File]::Copy($desktop, $slot1)
        [IO.File]::AppendAllText($slot1, 'older idle build')
        [IO.File]::AppendAllText($desktop, 'previous desktop build')
        [IO.File]::AppendAllText($slot0, 'previous desktop build')
        $previousHash = (Get-FileHash -LiteralPath $slot0).Hash
        $staleHash = (Get-FileHash -LiteralPath $slot1).Hash
        if ($previousHash -eq $expectedHash -or $staleHash -in @($previousHash, $expectedHash) -or
            (Get-FileHash -LiteralPath $desktop).Hash -ne $previousHash -or
            (Get-Item -LiteralPath $slot1).VersionInfo.ProductVersion -ne $new.ProductVersion) {
            throw 'Invalid equal-version runtime fixture'
        }
        Invoke-Transaction '/i' $candidate 'native-repair' @("INSTALLDIR=$target",'REINSTALL=ALL','REINSTALLMODE=amus')
        if ((Get-FileHash -LiteralPath $desktop).Hash -ne $expectedHash -or
            (Get-FileHash -LiteralPath $slot1).Hash -ne $expectedHash -or
            (Get-FileHash -LiteralPath $slot0).Hash -ne $previousHash) {
            throw 'Equal-version reinstall must refresh the idle slot and preserve the outgoing host'
        }
        if (-not (Select-String -LiteralPath (Join-Path $scratch 'native-repair.log') -SimpleMatch 'LsmVerifyRuntimeImage. Return value 1')) {
            throw 'Missing runtime verification action during reinstall'
        }
        $verified = $true
        Write-Output "Fresh install and same-version runtime refresh verified for $($new.ProductVersion)"
        return
    }
    $oldFile = Join-Path $scratch 'baseline.msi'
    $url = 'https://github.com/jerrydong1988/llama-server-manager/releases/download/v2.9.64/LlamaServerManager_2.9.64_windows-x86_64-msi-unsigned.msi'
    Invoke-WebRequest -Uri $url -OutFile $oldFile -TimeoutSec 90
    if ((Get-FileHash -LiteralPath $oldFile).Hash -ne '3CFB29DD3BC957ABA85E7142991AAEB530F2710693E0A858FE5B9D57E54BF6B7') { throw 'Baseline MSI digest mismatch' }
    $old = Get-Identity $oldFile
    $oldCode = $old.ProductCode
    Invoke-Transaction '/i' $oldFile 'baseline' @("INSTALLDIR=$target")
    if ((Get-Item -LiteralPath $desktop).VersionInfo.ProductVersion -ne '2.9.64' -or (Get-FileHash -LiteralPath $desktop).Hash -ne (Get-FileHash -LiteralPath $slot0).Hash) { throw 'Baseline slot mismatch' }

    # Hosted Windows runners may already be administrators. Make this test-only
    # directory read-only to the initiating identity while retaining the MSI service's access.
    $caller = [Security.Principal.WindowsIdentity]::GetCurrent().User
    if ($caller.Value -eq 'S-1-5-18') { throw 'Test requires separate client and installer-service identities' }
    $savedAcl = Get-Acl -LiteralPath $hosts
    foreach ($item in $target,$hosts) {
        if ((Get-Item -LiteralPath $item -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw 'Unexpected link in the isolated test installation'
        }
    }
    $restricted = Get-Acl -LiteralPath $hosts
    $deny = [Security.AccessControl.FileSystemAccessRule]::new($caller, 'CreateFiles,CreateDirectories', 'ContainerInherit', 'None', 'Deny')
    [void]$restricted.AddAccessRule($deny)
    Set-Acl -LiteralPath $hosts -AclObject $restricted
    try { [IO.File]::WriteAllText((Join-Path $hosts 'client-write-probe'), 'read-only check'); throw 'Test client unexpectedly has write access' }
    catch [UnauthorizedAccessException] { }

    # A raw legacy migration must diagnose the old cache before removal. This
    # restricted test directory is restored before exercising the real UAC path.
    Invoke-Transaction '/i' $candidate 'restricted-legacy' @() @(1603)
    $negative = Join-Path $scratch 'restricted-legacy.log'
    if (-not (Select-String -LiteralPath $negative -SimpleMatch 'LsmSelectRuntimeSlot. Return value 1') -or
        -not (Select-String -LiteralPath $negative -SimpleMatch 'LsmPrepareUpgrade. Return value 3') -or
        -not (Select-String -LiteralPath $negative -Pattern 'older MSI requires administrator approval|旧版迁移需要一次 Windows 管理员授权') -or
        (Get-Item -LiteralPath $desktop).VersionInfo.ProductVersion -ne '2.9.64') { throw 'Unexpected protected-directory preflight' }
    Set-Acl -LiteralPath $hosts -AclObject $savedAcl
    $savedAcl = $null
    $bridge = Start-Process -FilePath (Get-Item -LiteralPath $Migration).FullName -ArgumentList '/S','/UPDATE','/ARGS' -WindowStyle Hidden -PassThru
    try {
        if (-not $bridge.WaitForExit(180000) -or $bridge.ExitCode -notin 0,3010) { throw 'The MSI migration updater failed' }
    } finally { $bridge.Dispose() }
    if ((Get-Item -LiteralPath $desktop).VersionInfo.ProductVersion -ne $new.ProductVersion -or (Get-FileHash -LiteralPath $desktop).Hash -ne (Get-FileHash -LiteralPath $slot1).Hash) { throw 'Upgraded desktop or staged runtime is incorrect' }
    if ((Get-Item -LiteralPath $slot0).VersionInfo.ProductVersion -ne $old.ProductVersion) { throw 'Outgoing runtime was replaced' }
    $related = @(Get-RelatedProducts)
    if ($related.Count -ne 1 -or $related[0] -ne $newCode) { throw 'The old product was not fully upgraded' }
    if ($installer.ProductInfo($newCode, 'PackageName') -ne [IO.Path]::GetFileName($candidate)) {
        throw 'Windows Installer registered a different name from the published repair media'
    }
    # Subsequent native servicing no longer executes the old uninstall hook.
    Invoke-Transaction '/i' $candidate 'native-repair' @('REINSTALL=ALL','REINSTALLMODE=vomus')
    if ((Get-Item -LiteralPath $desktop).VersionInfo.ProductVersion -ne $new.ProductVersion) { throw 'Native repair failed' }
    $verified = $true
    Write-Output "Protected machine-wide MSI migration and native repair verified from 2.9.64 to $($new.ProductVersion)"
} finally {
    if ($savedAcl -and (Test-Path -LiteralPath $hosts)) { Set-Acl -LiteralPath $hosts -AclObject $savedAcl }
    try {
        foreach ($code in @(Get-RelatedProducts)) {
            if ($code -notin @($oldCode,$newCode)) { throw 'Unexpected related product during cleanup' }
            Invoke-Transaction '/x' $code 'uninstall' @()
        }
    } finally {
        [void][Runtime.InteropServices.Marshal]::ReleaseComObject($installer)
        # Retain only the compact diagnostic logs on a failed hosted job.
        $inputFile = Join-Path $scratch 'baseline.msi'
        if ((Test-Path -LiteralPath $inputFile -PathType Leaf) -and [IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($inputFile)) -eq $scratch) {
            Remove-Item -LiteralPath $inputFile -Force
        }
        if ($verified -and [IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($scratch)) -eq [IO.Path]::GetFullPath($env:RUNNER_TEMP).TrimEnd('\')) {
            foreach ($name in 'baseline.log','restricted-legacy.log','native-repair.log','uninstall.log') {
                $log = Join-Path $scratch $name
                if (Test-Path -LiteralPath $log -PathType Leaf) { Remove-Item -LiteralPath $log -Force }
            }
            [IO.Directory]::Delete($scratch, $false)
        }
    }
}
