#requires -Version 7.4
[CmdletBinding()]
param([Parameter(Mandatory)][string] $Arquivo)
$ErrorActionPreference = 'Stop'
$manifest = Join-Path $PSScriptRoot '../distribuicao/1.8.1.vhu'
$check = & (Join-Path $PSScriptRoot 'verificar_canal.ps1') -Manifesto $manifest -Arquivo $Arquivo `
    -CertificadoSha256 '24A5109461D971A27BF78A24920EE5D8FCED186A2A032EE8543B9847D5742967' -AceitarLocal
if ($check.Versao -ne '1.8.1' -or $check.SHA256 -cne '47D683EFD39850398455276ADC6DD31D0613BA1EF3130A1F60C82ED29C49D1F1') {
    throw 'A cópia não corresponde à publicação original da 1.8.1.'
}
$check | Select-Object Versao, SHA256, ConfiavelNoWindows
