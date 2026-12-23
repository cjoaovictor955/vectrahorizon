# MSI dialog measurements are in installer units, relative to the system font.
function Add-VectraInterface {
    Import-VectraTable TextStyle 'TextStyle^FaceName^Size^Color^StyleBits' 's72^s32^i2^I4^I2' TextStyle @(
        'Body^Segoe UI^10^^0','Heading^Segoe UI^17^4137739^1','Label^Segoe UI^10^8794408^1','Small^Segoe UI^9^5916724^0')
    $dialogs = [Collections.Generic.List[string]]::new()
    $controls = [Collections.Generic.List[string]]::new()
    $events = [Collections.Generic.List[string]]::new()

    function Add-SetupPage([string]$Id,[string]$Heading,[string]$Copy,[string]$Button,[string]$Hint) {
        $first = 'Go'
        $cancel = 'Cancel'
        $style = 3
        if ($Id -eq 'Working') { $style = 1; $first = 'Cancel' }
        if ($Id -in 'Done','Failed','Stopped') { $cancel = 'Go' }
        $dialogs.Add("$Id^50^50^416^295^$style^VectraHorizon · Instalação^$first^$first^$cancel")
        $controls.Add("$Id^Scene^Bitmap^0^0^416^88^1^^Horizon^^")
        $controls.Add("$Id^Brand^Text^22^101^372^15^3^^{\Label}VectraHorizon    /    [ProductVersion]    ·    Windows x64^^")
        $controls.Add("$Id^Title^Text^21^118^374^29^3^^{\Heading}$Heading^^")
        $controls.Add("$Id^Body^Text^22^151^372^36^3^^$Copy^^")
        $controls.Add("$Id^Rule^Line^22^246^372^1^1^^^^")
        if ($Id -eq 'Working') {
            $controls.Add('Working^Progress^ProgressBar^22^195^372^8^65537^^^^')
            $controls.Add('Working^Status^Text^22^210^372^28^3^^{\Small}Preparando os arquivos…^^')
            $controls.Add('Working^Cancel^PushButton^298^257^96^25^3^^&Cancelar^Cancel^')
            $events.Add('Working^Cancel^SpawnDialog^Confirm^1^1')
            return
        }
        if ($Hint) {
            $controls.Add("$Id^Hint^Text^22^195^372^43^3^^{\Small}$Hint^^")
        } else {
            $controls.Add("$Id^Location^Text^22^194^372^15^3^^{\Label}Local de instalação^^")
            $controls.Add("$Id^Path^Text^22^211^372^30^3^^{\Small}[INSTALLDIR]^^")
        }
        if ($cancel -eq 'Cancel') {
            $controls.Add("$Id^Cancel^PushButton^199^257^90^25^3^^&Cancelar^Go^")
            $events.Add("$Id^Cancel^EndDialog^Exit^1^1")
        }
        if ($Id -eq 'Repair') {
            $events.Add('Repair^Go^ReinstallMode^amus^1^1')
            $events.Add('Repair^Go^Reinstall^ALL^1^2')
        }
        $controls.Add("$Id^Go^PushButton^298^257^96^25^3^^$Button^$cancel^")
        $events.Add("$Id^Go^EndDialog^Return^1^3")
    }

    Add-SetupPage Welcome 'Instalar o VectraHorizon' 'O navegador ficará disponível na sua conta, pelo menu Iniciar. Seu navegador padrão continuará o mesmo.' '&Instalar' ''
    Add-SetupPage Update 'Atualizar para a versão [ProductVersion]' 'Salve seu trabalho e feche o VectraHorizon e os sites instalados como aplicativos. A atualização mantém seu perfil e seus downloads.' '&Atualizar' ''
    Add-SetupPage Repair 'Reparar o navegador' 'O VectraHorizon já está instalado. O reparo restaura o aplicativo e o atalho do menu Iniciar, mantendo seu perfil.' '&Reparar' 'Feche as janelas do navegador antes de reparar. Para desinstalar, use Aplicativos instalados nas Configurações do Windows.'
    Add-SetupPage Working 'Instalação em andamento' 'O Windows está preparando o VectraHorizon para sua conta. Mantenha esta janela aberta até o fim da instalação.' '' ''
    Add-SetupPage Done 'Tudo pronto para navegar' 'Abra o menu Iniciar, digite VectraHorizon e pressione Enter. A versão instalada aparece ao lado do nome na nova aba.' '&Concluir' 'Para personalizar o navegador, abra o menu de três pontos e escolha Configurações > Personalizar.'
    Add-SetupPage Failed 'Falha na instalação' 'O Windows não conseguiu concluir a operação. Confira a mensagem de erro antes de tentar de novo.' '&Fechar' 'Feche o VectraHorizon e verifique o espaço livre no disco.'
    Add-SetupPage Stopped 'Operação cancelada' 'Você pode abrir este instalador de novo quando quiser continuar.' '&Fechar' 'Se a instalação já havia começado, confira o estado do aplicativo no menu Iniciar.'

    $dialogs.Add('Confirm^50^50^260^95^19^VectraHorizon^Back^Back^Back')
    $controls.Add('Confirm^Question^Text^15^15^230^32^3^^Deseja interromper a operação em andamento?^^')
    $controls.Add('Confirm^Back^PushButton^60^57^88^23^3^^&Continuar^Quit^')
    $controls.Add('Confirm^Quit^PushButton^155^57^88^23^3^^&Interromper^Back^')
    $events.Add('Confirm^Back^EndDialog^Return^1^1')
    $events.Add('Confirm^Quit^EndDialog^Exit^1^1')

    Import-VectraTable Dialog 'Dialog^HCentering^VCentering^Width^Height^Attributes^Title^Control_First^Control_Default^Control_Cancel' 's72^i2^i2^i2^i2^I4^L128^s50^S50^S50' Dialog $dialogs.ToArray()
    Import-VectraTable Control 'Dialog_^Control^Type^X^Y^Width^Height^Attributes^Property^Text^Control_Next^Help' 's72^s50^s20^i2^i2^i2^i2^I4^S72^L0^S50^L50' 'Dialog_^Control' $controls.ToArray()
    Import-VectraTable ControlEvent 'Dialog_^Control_^Event^Argument^Condition^Ordering' 's72^s50^s50^l255^S255^I2' 'Dialog_^Control_^Event^Argument^Condition' $events.ToArray()
    Import-VectraTable EventMapping 'Dialog_^Control_^Event^Attribute' 's72^s50^s50^s50' 'Dialog_^Control_^Event' @(
        'Working^Progress^SetProgress^Progress','Working^Status^ActionText^Text')
    Import-VectraTable ActionText 'Action^Description^Template' 's72^L64^L128' Action @(
        'InstallValidate^Verificando a instalação…^','RemoveExistingProducts^Substituindo a versão anterior…^',
        'InstallFiles^Copiando o navegador…^','CreateShortcuts^Criando o atalho no menu Iniciar…^',
        'WriteRegistryValues^Salvando a versão instalada…^','InstallFinalize^Finalizando…^')
    $view = $db.OpenView('CREATE TABLE `Binary` (`Name` CHAR(72) NOT NULL, `Data` OBJECT NOT NULL PRIMARY KEY `Name`)')
    try { [void]$view.Execute(); [void]$view.Close() }
    finally { [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($view) }
    Add-VectraStream 'INSERT INTO `Binary` (`Name`,`Data`) VALUES (?,?)' 'Horizon' (Join-Path $PSScriptRoot 'instalador.bmp')
}
