param(
    [Parameter(Mandatory = $true)]
    [string]$InstallerPath,
    # Another installer of Odyssey to upgrade to, which has to keep offline mode.
    [string]$UpgradePath
)

$ErrorActionPreference = 'Stop'
$evidence = Join-Path $PWD 'windows-installer-smoke'
New-Item -ItemType Directory -Force -Path $evidence | Out-Null
$offlineKey = 'HKLM:\SOFTWARE\OdysseyArm\Odyssey'
$installDir = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'Odyssey'
$exe = Join-Path $installDir 'odyssey-desktop.exe'
$installerApi = New-Object -ComObject WindowsInstaller.Installer

function Get-MsiProperty([string]$Path, [string]$Property) {
    $database = $installerApi.OpenDatabase($Path, 0)
    $view = $database.OpenView("SELECT Value FROM Property WHERE Property='$Property'")
    [void]$view.Execute()
    $value = $view.Fetch().StringData(1)
    [void]$view.Close()
    if (-not $value) { throw "MSI $Property missing: $Path" }
    $value
}

function Get-OfflineMode {
    $policy = Get-ItemProperty -LiteralPath $offlineKey -ErrorAction SilentlyContinue
    if ($policy) { $policy.OfflineMode }
}

function Install-Msi([string]$Path, [string]$Step, [string]$Properties) {
    $log = Join-Path $evidence "$([IO.Path]::GetFileNameWithoutExtension($Path))-$Step.log"
    $msiArgs = "/i `"$Path`" /qn /norestart $Properties /L*v `"$log`""
    $install = Start-Process msiexec.exe -ArgumentList $msiArgs -Wait -PassThru
    if ($install.ExitCode -notin @(0, 3010)) { throw "MSI $Step failed: $($install.ExitCode)" }
    if (-not (Test-Path -LiteralPath $exe)) { throw "Installed executable missing after ${Step}: $exe" }
}

$installer = (Resolve-Path -LiteralPath $InstallerPath -ErrorAction Stop).Path
$upgradeCode = Get-MsiProperty $installer 'UpgradeCode'
if ($UpgradePath) {
    $upgrade = (Resolve-Path -LiteralPath $UpgradePath -ErrorAction Stop).Path
    if ((Get-MsiProperty $upgrade 'UpgradeCode') -ne $upgradeCode) { throw 'The two MSIs have different UpgradeCodes' }
}
$installedProducts = @($installerApi.RelatedProducts($upgradeCode))
if ($installedProducts.Count) { throw "Related MSI product already installed: $($installedProducts -join ', ')" }

try {
    Install-Msi $installer 'install' 'OFFLINE_MODE=1'
    if ((Get-OfflineMode) -ne 1) { throw 'OFFLINE_MODE registry value missing or incorrect' }
    if ($UpgradePath) {
        Install-Msi $upgrade 'upgrade' ''
        if ((Get-OfflineMode) -ne 1) { throw 'The upgrade turned offline mode off' }
        Install-Msi $installer 'upgrade-online' 'OFFLINE_MODE=0'
        if ($null -ne (Get-OfflineMode)) { throw 'OFFLINE_MODE=0 left offline mode on' }
        $products = @($installerApi.RelatedProducts($upgradeCode))
        if ($products.Count -ne 1) { throw "An upgrade left $($products.Count) products installed" }
    }
}
finally {
    foreach ($product in @($installerApi.RelatedProducts($upgradeCode))) {
        $log = Join-Path $evidence "$([IO.Path]::GetFileNameWithoutExtension($installer))-uninstall.log"
        $remove = Start-Process msiexec.exe -ArgumentList "/x $product /qn /norestart /L*v `"$log`"" -Wait -PassThru
        if ($remove.ExitCode -notin @(0, 3010)) { throw "MSI uninstall failed: $($remove.ExitCode)" }
        if ($installerApi.Products | Where-Object { $_ -eq $product }) { throw 'MSI product remained after uninstall' }
        if (Test-Path -LiteralPath $exe) { throw "Executable remained after uninstall: $exe" }
        if ($null -ne (Get-OfflineMode)) { throw 'OfflineMode registry value remained after uninstall' }
    }
}
