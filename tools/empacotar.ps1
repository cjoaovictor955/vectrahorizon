#requires -Version 7.4
<#
.SYNOPSIS
Empacota apenas o VectraHorizon x64 de uso comum em um MSI por usuário.
Não instala ferramentas, não pede elevação e não altera o Windows.
#>
[CmdletBinding()]
param(
    [ValidateNotNullOrEmpty()][string] $Executavel = (Join-Path ($env:CARGO_TARGET_DIR ?? (Join-Path $env:LOCALAPPDATA 'VectraHorizon\build')) 'release\VectraHorizon.exe'),
    [ValidateNotNullOrEmpty()][string] $Destino = (Join-Path $PSScriptRoot '..'),
    [Parameter(Mandatory)][ValidatePattern('^[0-9A-Fa-f]{64}$')][string] $CertificadoSha256,
    [switch] $AssinaturaLocal,
    [uri] $ServidorDeTempo,
    [switch] $GerarManifesto
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $IsWindows -or -not [Environment]::Is64BitProcess) { throw 'Use PowerShell x64 no Windows.' }
. (Join-Path $PSScriptRoot 'pacote_windows.ps1')
$binary = Get-VectraDesktopBinary -Path $Executavel
$out = Get-Item -LiteralPath $Destino -Force
if (-not $out.PSIsContainer -or $out.PSProvider.Name -ne 'FileSystem' -or
    ($out.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    throw 'Informe uma pasta de saída existente.'
}
$version = $binary.VersionInfo.FileVersion
$hash = (Get-FileHash -LiteralPath $binary.FullName).Hash
$dest = Join-Path $out.FullName "VectraHorizon-$version-x64.msi"
if (Test-Path -LiteralPath $dest) {throw "O arquivo já existe e foi preservado. $dest"}
$upgrade = '{FA22BE6F-F127-497A-BAF5-B68347CB6527}'
$component = '{0AFC3510-FFF5-4175-902D-AD791EBBCB56}'
$matchesCert = @(Get-ChildItem -Path Cert:\CurrentUser\My -CodeSigningCert | Where-Object {
    $_.HasPrivateKey -and $_.GetCertHashString('SHA256') -eq $CertificadoSha256 -and
    $_.NotBefore -le (Get-Date) -and $_.NotAfter -gt (Get-Date)
})
if ($matchesCert.Count -ne 1) {throw 'Certificado de assinatura válido com chave privada não encontrado em CurrentUser\My.'}
$cert = $matchesCert[0]
$channelPin = '24A5109461D971A27BF78A24920EE5D8FCED186A2A032EE8543B9847D5742967'
if ($AssinaturaLocal) {
    if ($cert.Subject -ne $cert.Issuer) {throw 'O modo local exige um certificado autoassinado.'}
    if ($ServidorDeTempo) {throw 'O teste local não usa um servidor de tempo.'}
    Write-Warning 'Pacote de teste local. Não distribuir como instalador de fornecedor verificado.'
} else {
    if ($cert.Subject -eq $cert.Issuer -or -not $cert.Verify()) {
        throw 'A distribuição exige certificado de assinatura de código com cadeia confiável. Certificado local recusado.'
    }
    if (!$ServidorDeTempo -or !$ServidorDeTempo.IsAbsoluteUri -or $ServidorDeTempo.Scheme -ne 'https' -or
        $ServidorDeTempo.UserInfo -or $ServidorDeTempo.Fragment -or $ServidorDeTempo.Query) {
        throw 'Informe -ServidorDeTempo com o endereço HTTPS do serviço RFC 3161, sem credenciais.'
    }
    $tool = Get-VectraSdkTool signtool
}
# The updater pins a separate key. Changing the Authenticode issuer must not rotate it.
$manifest = $null
if ($GerarManifesto -or $CertificadoSha256 -eq $channelPin) {
    $manifest = Join-Path $out.FullName "VectraHorizon-$version.vhu"
    if (Test-Path -LiteralPath $manifest) {throw 'Já existe um manifesto para essa versão.'}
    $channelCert = Get-ChildItem -Path Cert:\CurrentUser\My -CodeSigningCert | Where-Object {
        $_.HasPrivateKey -and $_.GetCertHashString('SHA256') -eq $channelPin
    }
    if (!$channelCert) {throw 'Chave do canal de atualização indisponível.'}
}
function Set-VectraSignature([string] $Path) {
    if ($AssinaturaLocal) {
        $null = Set-AuthenticodeSignature -LiteralPath $Path -Certificate $cert -HashAlgorithm SHA256 -IncludeChain Signer
    } else {
        # /sha1 selects the certificate by its Windows thumbprint. Both digests use SHA-256.
        & $tool sign /q /s My /sha1 $cert.Thumbprint /fd SHA256 /tr $ServidorDeTempo.AbsoluteUri /td SHA256 $Path | Out-Null
        if ($LASTEXITCODE -ne 0) {throw "Falha ao assinar ou obter carimbo de tempo ($LASTEXITCODE)."}
        & $tool verify /q /pa /all /tw $Path | Out-Null
        if ($LASTEXITCODE -ne 0) {throw "Assinatura ou carimbo de tempo rejeitado ($LASTEXITCODE)."}
    }
    $signature = Get-AuthenticodeSignature -LiteralPath $Path
    if ($signature.SignatureType -ne 'Authenticode' -or !$signature.SignerCertificate -or
        $signature.SignerCertificate.GetCertHashString('SHA256') -ne $CertificadoSha256) {
        throw 'A assinatura não pertence ao certificado selecionado.'
    }
    if (!$AssinaturaLocal -and ($signature.Status -ne 'Valid' -or !$signature.TimeStamperCertificate)) {
        throw 'A assinatura de distribuição requer validação do Windows e carimbo de tempo.'
    }
}
# Distinguish the new signed payload from previous packages and from local builds.
$identity = [Text.Encoding]::ASCII.GetBytes("VectraHorizon/MSI/3/$hash/$($cert.GetCertHashString('SHA256'))")
$product = ([guid]::new([byte[]]([Security.Cryptography.SHA256]::HashData($identity)[0..15]))).ToString('B').ToUpperInvariant()
. (Join-Path $PSScriptRoot 'interface_msi.ps1')
$encoding = [Text.Encoding]::GetEncoding(1252,[Text.EncoderFallback]::ExceptionFallback,[Text.DecoderFallback]::ExceptionFallback)
$work = [IO.Directory]::CreateTempSubdirectory('vh-msi-').FullName
$file = Join-Path $work 'setup.msi'
$payload = Join-Path $work 'VectraHorizon.exe'
$license = Join-Path $work 'VHLicense'
$notices = Join-Path $work 'VHNotices'
$directives = Join-Path $work 'cabinet.ddf'
$cabinet = Join-Path $work 'payload.cab'
$idt = Join-Path $work 'table.idt'
$db = $installer = $summary = $null

# Windows-1252 matches the Portuguese MSI string pool.
function Import-VectraTable([string]$Name,[string]$Columns,[string]$Types,[string]$Keys,[string[]]$Rows) {
    $count = $Columns.Split('^').Count
    foreach ($row in @($Types) + $Rows) {
        if ($row.Split('^').Count -ne $count) {throw "Colunas incompatíveis em $Name ($row)"}
    }
    $lines = @($Columns,$Types,"$Name^$Keys") + $Rows
    $text = [string]::Join([Environment]::NewLine, $lines).Replace('^',[char]9) + [Environment]::NewLine
    [IO.File]::WriteAllText($idt,$text,$encoding)
    [void]$db.Import($work,'table.idt')
}
function Add-VectraStream([string]$Sql,[string]$Name,[string]$Path) {
    $record = $installer.CreateRecord(2)
    $view = $db.OpenView($Sql)
    try {
        $record.StringData(1) = $Name
        [void]$record.SetStream(2,$Path)
        [void]$view.Execute($record)
        [void]$view.Close()
    } finally {
        [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($view)
        [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($record)
    }
}
try {
    [IO.File]::Copy($binary.FullName,$payload)
    if ((Get-FileHash -LiteralPath $payload).Hash -ne $hash) { throw 'O executável mudou durante a cópia.' }
    Set-VectraSignature $payload
    $payloadSize = ([IO.FileInfo]$payload).Length
    $payloadHash = (Get-FileHash -LiteralPath $payload).Hash
    [IO.File]::Copy((Join-Path $PSScriptRoot '../LICENSE'),$license)
    [IO.File]::Copy((Join-Path $PSScriptRoot '../distribuicao/THIRD-PARTY-NOTICES.txt'),$notices)
    $licenseSize = ([IO.FileInfo]$license).Length
    $noticesSize = ([IO.FileInfo]$notices).Length
    if (!$licenseSize -or !$noticesSize) { throw 'Arquivo de licença ou avisos vazio.' }
    # Keep the cabinet order in sync with File.Sequence. All input names
    # are internal ASCII identifiers, independent of the user's profile path.
    [IO.File]::WriteAllLines($directives,[string[]]@(
        '.OPTION EXPLICIT','.Set Cabinet=ON','.Set Compress=ON','.Set CompressionType=LZX',
        '.Set CompressionMemory=21','.Set MaxDiskSize=0','.Set DiskDirectoryTemplate=.',
        '.Set CabinetNameTemplate=payload.cab','.Set InfFileName=cabinet.inf',
        '.Set RptFileName=cabinet.rpt','VectraHorizon.exe VHExe','VHLicense','VHNotices'
    ),[Text.Encoding]::ASCII)
    Push-Location -LiteralPath $work
    try {
        & "$env:SystemRoot\System32\makecab.exe" /F cabinet.ddf | Out-Null
        if ($LASTEXITCODE -ne 0) {throw "makecab falhou com código $LASTEXITCODE"}
    } finally { Pop-Location }

    $installer = New-Object -ComObject WindowsInstaller.Installer
    $db = $installer.OpenDatabase($file,3)
    [IO.File]::WriteAllText($idt,"`r`n`r`n1252`t_ForceCodepage`r`n",[Text.Encoding]::ASCII)
    [void]$db.Import($work,'table.idt')
    $summary = $db.SummaryInformation(16)
    $summary.Property(1) = [int16]1252
    $summary.Property(2) = 'Installation Database'
    $summary.Property(3) = 'VectraHorizon'
    $summary.Property(4) = 'VectraHorizon'
    $summary.Property(7) = 'x64;1046'
    $summary.Property(9) = [guid]::NewGuid().ToString('B').ToUpperInvariant()
    $summary.Property(14) = 500
    $summary.Property(15) = 10 # compressed media + no elevation
    $summary.Property(18) = 'VectraHorizon'
    [void]$summary.Persist()

    Import-VectraTable Property 'Property^Value' 's72^l0' Property @(
        'ProductName^VectraHorizon','Manufacturer^VectraHorizon',"ProductVersion^$version",
        'ProductLanguage^1046',"ProductCode^$product","UpgradeCode^$upgrade",
        'DefaultUIFont^Body','ARPNOMODIFY^1','ARPPRODUCTICON^Vectra.ico','SecureCustomProperties^VHOLD;VHNEWER')
    Import-VectraTable Directory 'Directory^Directory_Parent^DefaultDir' 's72^S72^l255' Directory @(
        'TARGETDIR^^SourceDir','LocalAppDataFolder^TARGETDIR^.','ProgramsLocal^LocalAppDataFolder^Programs',
        'INSTALLDIR^ProgramsLocal^VECTRA~1|VectraHorizon','ProgramMenuFolder^TARGETDIR^.')
    Import-VectraTable Component 'Component^ComponentId^Directory_^Attributes^Condition^KeyPath' 's72^S38^s72^i2^S255^S72' Component @(
        "Browser^$component^INSTALLDIR^260^^Installed",
        'Notices^{32E02EE2-8791-4207-AE13-24C16C98BB64}^INSTALLDIR^260^^NoticesVersion')
    Import-VectraTable Registry 'Registry^Root^Key^Name^Value^Component_' 's72^i2^l255^L255^L0^s72' Registry @(
        'Installed^1^Software\VectraHorizon\Setup^Version^[ProductVersion]^Browser',
        'NoticesVersion^1^Software\VectraHorizon\Setup^NoticesVersion^[ProductVersion]^Notices')
    Import-VectraTable Feature 'Feature^Feature_Parent^Title^Description^Display^Level^Directory_^Attributes' 's38^S38^L64^L255^I2^i2^S72^i2' Feature @(
        'Main^^VectraHorizon^^1^1^INSTALLDIR^0')
    Import-VectraTable FeatureComponents 'Feature_^Component_' 's38^s72' 'Feature_^Component_' @('Main^Browser','Main^Notices')
    Import-VectraTable File 'File^Component_^FileName^FileSize^Version^Language^Attributes^Sequence' 's72^s72^l255^i4^S72^S20^I2^i4' File @(
        "VHExe^Browser^VECTRA~1.EXE|VectraHorizon.exe^$payloadSize^$version.0^1046^512^1",
        "VHLicense^Notices^LICENSE.TXT^$licenseSize^^^512^2",
        "VHNotices^Notices^THIRDP~1.TXT|THIRD-PARTY-NOTICES.txt^$noticesSize^^^512^3")
    Import-VectraTable Media 'DiskId^LastSequence^DiskPrompt^Cabinet^VolumeLabel^Source' 'i2^i4^L64^S255^S32^S72' DiskId @(
        '1^3^^#payload.cab^^')
    Import-VectraTable Shortcut 'Shortcut^Directory_^Name^Component_^Target^Arguments^Description^Hotkey^Icon_^IconIndex^ShowCmd^WkDir' 's72^s72^l128^s72^s72^S255^L255^I2^S72^I2^I2^S72' Shortcut @(
        'Start^ProgramMenuFolder^VECTRA~1|VectraHorizon^Browser^[#VHExe]^^VectraHorizon^^^^1^INSTALLDIR')
    Import-VectraTable RemoveFile 'FileKey^Component_^FileName^DirProperty^InstallMode' 's72^s72^L255^s72^i2' FileKey @(
        'EmptyDir^Browser^^INSTALLDIR^2')
    Import-VectraTable Upgrade 'UpgradeCode^VersionMin^VersionMax^Language^Attributes^Remove^ActionProperty' 's38^S20^S20^S255^i4^S255^s72' 'UpgradeCode^VersionMin^VersionMax^Language^Attributes' @(
        "$upgrade^^$version^^512^^VHOLD","$upgrade^$version^^^2^^VHNEWER")
    Import-VectraTable LaunchCondition 'Condition^Description' 's255^l255' Condition @(
        'NOT ALLUSERS^Instale apenas no seu perfil do Windows.',
        'Installed OR NOT VHNEWER^Já existe uma versão mais recente do VectraHorizon.')
    Add-VectraInterface
    $pre = @('FindRelatedProducts^^25','LaunchConditions^^100','CostInitialize^^800','FileCost^^900','CostFinalize^^1000')
    Import-VectraTable InstallUISequence 'Action^Condition^Sequence' 's72^S255^I2' Action ($pre + @(
        'Welcome^UILevel = 5 AND NOT Installed AND NOT VHOLD^1100',
        'Update^UILevel = 5 AND NOT Installed AND VHOLD^1110',
        'Repair^UILevel = 5 AND Installed AND NOT REMOVE AND NOT REINSTALL^1120',
        'Working^UILevel >= 4 AND NOT REMOVE^1200','ExecuteAction^^1300',
        'Done^UILevel = 5 AND NOT REMOVE^-1','Stopped^UILevel = 5^-2','Failed^UILevel = 5^-3'))
    Import-VectraTable InstallExecuteSequence 'Action^Condition^Sequence' 's72^S255^I2' Action ($pre + @(
        'InstallValidate^^1400','InstallInitialize^^1500','RemoveExistingProducts^VHOLD^1550',
        'ProcessComponents^^1600','UnpublishFeatures^^1800','RemoveRegistryValues^^2600',
        'RemoveShortcuts^^3200','RemoveFiles^^3500','RemoveFolders^^3600','InstallFiles^^4000',
        'CreateShortcuts^^4500','WriteRegistryValues^^5000','RegisterUser^^6000',
        'RegisterProduct^^6100','PublishFeatures^^6300','PublishProduct^^6400','InstallFinalize^^6600'))
    $view = $db.OpenView('CREATE TABLE `Icon` (`Name` CHAR(72) NOT NULL, `Data` OBJECT NOT NULL PRIMARY KEY `Name`)')
    try { [void]$view.Execute(); [void]$view.Close() }
    finally { [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($view) }
    Add-VectraStream ('INSERT INTO `Icon` (`Name`,`Data`) VALUES (?,?)') 'Vectra.ico' (Resolve-Path -LiteralPath "$PSScriptRoot\..\native\vectra.ico").Path
    Add-VectraStream ('INSERT INTO `_Streams` (`Name`,`Data`) VALUES (?,?)') 'payload.cab' $cabinet
    [void]$db.Commit()
    [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($summary)
    $summary = $null
    [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($db)
    $db = $null
    Set-VectraSignature $file
    $verified = & (Join-Path $PSScriptRoot 'verificar_msi.ps1') -Arquivo $file -CertificadoSha256 $CertificadoSha256 -AceitarLocal:$AssinaturaLocal
    [IO.File]::Copy($file,$dest,$false)
    if ((Get-FileHash -LiteralPath $dest).Hash -ne $verified.SHA256) {throw 'A cópia final do MSI diverge do pacote verificado.'}
    if ($manifest) {
        # Bind the final Authenticode-signed bytes, release version and target together.
        $message = [Text.Encoding]::ASCII.GetBytes("VectraHorizon/win-x64/v1|$version|$(([IO.FileInfo]$dest).Length)|$($verified.SHA256)")
        $key = [Security.Cryptography.X509Certificates.RSACertificateExtensions]::GetRSAPrivateKey($channelCert)
        try {
            $seal = $key.SignData($message,[Security.Cryptography.HashAlgorithmName]::SHA256,[Security.Cryptography.RSASignaturePadding]::Pss)
        } finally { $key.Dispose() }
        $output = [IO.File]::Open($manifest,[IO.FileMode]::CreateNew,[IO.FileAccess]::Write,[IO.FileShare]::None)
        try { $output.Write($seal); $output.Write($message) } finally { $output.Dispose() }
    }
    [pscustomobject]@{
        Manifesto=$manifest; ExecutavelSha256=$payloadHash; TesteLocal=[bool]$AssinaturaLocal
        MSI=$dest; Bytes=([IO.FileInfo]$dest).Length; Produto=$product; SHA256=$verified.SHA256
        Editor=$verified.Editor; CertificadoSha256=$CertificadoSha256; ConfiavelNoWindows=$verified.ConfiavelNoWindows
    }
} finally {
    foreach ($obj in $summary,$db,$installer) {
        if ($null -ne $obj) { [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($obj) }
    }
    # Only generated paths in our fresh private directory, never user content.
    foreach ($temp in $payload,$cabinet,$idt,$file,$license,$notices,$directives,
             (Join-Path $work 'cabinet.inf'),(Join-Path $work 'cabinet.rpt')) {
        try { [IO.File]::Delete($temp) } catch { Write-Warning $_.Exception.Message }
    }
    try { [IO.Directory]::Delete($work,$false) } catch { Write-Warning $_.Exception.Message }
}
