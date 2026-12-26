#requires -Version 7.4
[CmdletBinding()]
param([Parameter(Mandatory)][string] $Arquivo)
$ErrorActionPreference = 'Stop'
$manifest = Join-Path $PSScriptRoot '../distribuicao/1.8.0.vhu'
$check = & (Join-Path $PSScriptRoot 'verificar_canal.ps1') -Manifesto $manifest -Arquivo $Arquivo `
    -CertificadoSha256 '24A5109461D971A27BF78A24920EE5D8FCED186A2A032EE8543B9847D5742967' -AceitarLocal
if ($check.Versao -ne '1.8.0' -or $check.SHA256 -cne 'DACD8B59BE4C896BB04FF351849DE6E8180A7A7064AD1EB0FDD42AA62A1EC926') {
    throw 'A cópia não corresponde à publicação original da 1.8.0.'
}
$check | Select-Object Versao, SHA256, ConfiavelNoWindows
