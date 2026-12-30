# Segurança e privacidade

## O que é verificável

A [versão 1.9.1](https://github.com/cjoaovictor955/vectrahorizon-updates/releases/download/v1.9.1/VectraHorizon-1.9.1-x64.msi) tem 3.620.864 bytes. Seu SHA-256 é `03E86A66A1FE771CD5915AFCBB241E6D5339F41857C8ED62DEAE3A69CBFC09A3`.

O [verificador](tools/conferir_release.ps1) exige o arquivo exato, confere o [manifesto da 1.9.1](distribuicao/1.9.1.vhu) com a [chave pública](src/update-key.blob) que o [atualizador incorpora](src/updates.rs) e verifica a assinatura Authenticode do MSI. O certificado de assinatura do MSI tem impressão SHA-256 `24A5109461D971A27BF78A24920EE5D8FCED186A2A032EE8543B9847D5742967`. A verificação local admite a raiz autoassinada esperada, sem alterar a confiança do sistema.

O verificador web calcula o hash no seu dispositivo e valida o manifesto do canal atual. O PowerShell verifica também o certificado do Windows. Confira o código e compare a chave com uma cópia que você já conheça. Se o mesmo servidor fornecer o arquivo e o verificador, o resultado depende também da confiança nesse servidor.

Esses controles detectam alterações do arquivo. Não certificam a identidade civil do autor, a ausência de falhas ou a correspondência integral entre o código atual e o instalador publicado. Os testes do GitHub executam o código da revisão indicada. Você pode revisar o código e compilar sua própria cópia.

## Testes da 1.9.1

Na [versão 1.9.1](https://github.com/cjoaovictor955/vectrahorizon/tree/v1.9.1), os seguintes testes foram executados localmente no Windows com perfis temporários. As suítes de Rust compartilham casos e não devem ser somadas como testes diferentes.

| Verificação | Resultado local |
|---|---|
| Rust em produção | 324 aprovados, nenhum ignorado |
| Rust com todas as funcionalidades | 322 aprovados, nenhum ignorado |
| JavaScript e WebAssembly, incluindo webmail de teste | 66 aprovados, nenhum ignorado |
| AdBlock em duas rodadas com 24 listas | 8 de 8 bloqueados e 13 de 13 recursos legítimos carregados em cada rodada |
| Manifesto e instalador | Arquivo original aceito e uma cópia com um byte alterado recusada |

Em quatro ensaios de confirmação de login, a aba da 1.9.1 pôde executar a tarefa de confirmação enquanto estava oculta. A aba da 1.9.0 já estava suspensa e aguardou o retorno nas quatro sessões. O [ensaio](tools/medir_login.py) usa duas páginas locais e não autentica contas reais. A exceção à suspensão é temporária e pode manter mais memória em uso durante a espera. O navegador continua verificando as navegações e os redirecionamentos.

O [teste da moldura](tools/testar_moldura.py) verifica a janela de desenvolvimento no monitor secundário. O [teste do webmail](tools/testar_webmail.cjs) usa uma caixa de entrada com dados sintéticos. A validação de uma página de amostra não garante compatibilidade com todos os sites.

## Testes da 1.9.0

Na [revisão publicada](https://github.com/cjoaovictor955/vectrahorizon/tree/v1.9.0), os testes locais terminaram sem falhas ou casos ignorados.

| Suíte | Aprovados |
|---|---:|
| Rust em produção | 317 |
| Rust com todas as funcionalidades | 315 |
| JavaScript e WebAssembly | 60 |

As duas configurações Rust compartilham casos. São 692 execuções, com repetições. A validação local incluiu o verificador do PowerShell e o do site. Ambos aceitaram o MSI original e rejeitaram uma cópia com um byte alterado. Veja as [execuções do GitHub Actions](https://github.com/cjoaovictor955/vectrahorizon/actions/workflows/verificar.yml) para acompanhar a verificação independente do Windows e do pacote.

## Conferência do executável da 1.9.0

O executável extraído do arquivo `payload.cab` do MSI foi comparado sem executar o instalador. As seis seções PE conferiram com o executável de produção que entrou no empacotamento. Em seguida, recompilei a [revisão do código](https://github.com/cjoaovictor955/vectrahorizon/tree/52194ee01af28fe0b5cd42c9ba12e74bb0f98f3a) em outra pasta, com o mesmo canal, ferramenta e cache de compilação. O [comparador](tools/comparar_secoes.ps1) e a contagem de bytes por seção deram os seguintes resultados.

| Seção | Bytes comparados | Bytes diferentes na recompilação |
|---|---:|---:|
| `.text` | 6.752.256 | 0 |
| `.rdata` | 2.643.456 | 22 |
| `.data` | 29.184 | 12 |
| `.pdata` | 313.856 | 0 |
| `.rsrc` | 31.744 | 0 |
| `.reloc` | 58.880 | 0 |

A seção de código `.text` teve SHA-256 `B39B41EB81F2BCC17973D5ACD7F531C95A071867A46F17C00ACAE2FFA3A17CD5` nas duas cópias. As diferenças em `.rdata` estão em três registros de hora da compilação e no identificador após `RSDS`. As diferenças em `.data` estão nos nomes de tipo gerados pelo compilador para `Control` e `LinkTarget`. O teste não cobre os cabeçalhos, a tabela de certificados ou dados anexados. A recompilação não reproduziu o arquivo inteiro byte a byte. A instalação no Windows e a segurança do código exigem verificações próprias.

## Comparação local da 1.7.2

**Registro histórico.** Esta comparação de seções do executável vale apenas para a 1.7.2. Na 1.9.0, o arquivo usado na conferência foi extraído diretamente do MSI.

Em 23/12/2026, uma compilação limpa com Rust 1.100.1, MSVC x64 e o canal oficial foi comparada ao executável instalado pelo MSI. O código de produção corresponde à [primeira publicação das fontes](https://github.com/cjoaovictor955/vectrahorizon/tree/c6f458c5621f9d56bcb687ce5d359c4162213a9b). A correção posterior em `src/updates.rs` afeta apenas um teste compilado com `cfg(test)`.

| Seção | Bytes comparados | Bytes diferentes |
|---|---:|---:|
| `.text` | 6.430.208 | 0 |
| `.rdata` | 2.558.464 | 60 |
| `.data` | 28.672 | 8 |
| `.pdata` | 310.784 | 0 |
| `.rsrc` | 31.744 | 0 |
| `.reloc` | 58.368 | 0 |

O SHA-256 da seção `.text` de ambos foi `2B06121ABE4090826BDE46481623074AAAB6ADE3D2EDF2CB5ADCA2539A2A3384`. O código de máquina nessa seção coincidiu. As duas seções de dados divergiram. A causa de cada diferença não foi demonstrada. Os cabeçalhos e a tabela de certificados ficam fora dessa comparação. Esses resultados não demonstram uma compilação idêntica byte a byte nem uma auditoria de segurança independente.

Para consultar os hashes das seções no seu PC, use o PowerShell 7.4 ou superior na raiz do repositório. O [script](tools/comparar_secoes.ps1) só lê os arquivos. A ferramenta de compilação, o SDK e os caminhos podem influenciar o resultado.

```powershell
$env:VECTRA_UPDATE_URL = 'https://cjoaovictor955.github.io/vectrahorizon-updates/'
$env:CARGO_TARGET_DIR = Join-Path $PWD 'target'
cargo build --locked --release
if ($LASTEXITCODE) { throw 'Falha na compilação' }
./tools/comparar_secoes.ps1 -Compilado '.\target\release\VectraHorizon.exe' -Instalado "$env:LOCALAPPDATA\Programs\VectraHorizon\VectraHorizon.exe" | Format-List
```

**Testes locais da 1.7.2.** Com a correção do ensaio de retomada, passaram 243 testes Rust na configuração padrão, 237 com todas as funcionalidades e 22 em JavaScript. O PowerShell aceitou o MSI publicado e rejeitou uma cópia de mesmo tamanho com um byte modificado. O verificador web rejeitou o MSI alterado e uma cópia adulterada do manifesto. Consulte o estado das execuções remotas no [GitHub Actions](https://github.com/cjoaovictor955/vectrahorizon/actions). Os números acima são da máquina de desenvolvimento.

## Quando o navegador se conecta

| Recurso | Destino e código |
|---|---|
| Sites e pesquisa | A página e o provedor de busca recebem suas solicitações. [Endereços e busca](src/address.rs) e [WebView2](src/web.rs) |
| Filtros | O navegador baixa regras das [fontes configuradas](src/shields/catalog.rs). A avaliação acontece localmente. |
| Atualizações | O [canal no GitHub](src/updates.rs) fornece versão e pacote. A consulta revela ao servidor dados de rede como o endereço IP. |
| Leitura | O [leitor](src/reader/transport.rs) busca o artigo por HTTPS. |
| DNS e VectraVPN | [DNS](src/dns.rs), [Tor e WARP](src/vpn.rs) usam os serviços selecionados. Alterar o DNS do Windows pode afetar outros programas. |

O WebView2 e os recursos de proteção do Windows podem fazer conexões próprias. Favoritos, sessões e projetos usam proteção de dados do Windows vinculada à conta. O [modo privado](src/privacy.rs) separa o perfil da aba e tenta [limpar os dados ao fechar](src/privacy/storage.rs). Sites, provedores e arquivos salvos podem manter registros.

## Relatar problemas

Para um erro sem dados sensíveis, [abra uma issue](https://github.com/cjoaovictor955/vectrahorizon/issues). Informe versão, passos mínimos e resultado esperado. Não publique dados de perfil, endereços privados, cookies, chaves ou detalhes que exponham outras pessoas.


## Limites da proteção na 1.9.1

O navegador recusa endereços HTTP e HTTPS com identificação ambígua do servidor. Ao salvar ou restaurar abas e ao registrar abas recém-fechadas, descarta links com parâmetros conhecidos como `access_token`, `id_token` ou `code` acompanhado de `state`. Isso não cobre segredos arbitrários, favoritos salvos manualmente, cookies do site ou registros anteriores. A classificação do nome do download não examina o conteúdo. Mantenha o antivírus e o WebView2 atualizados.

O portal e os laboratórios são estáticos. O portal limita as respostas dos gráficos e restringe scripts por CSP. A hospedagem controla o tráfego que chega ao servidor. Para proteger sua conta GitHub, use autenticação em dois fatores e mantenha as chaves de assinatura separadas das credenciais de publicação.
