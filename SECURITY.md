# Segurança e privacidade

## O que é verificável

A [versão 1.7.2](https://github.com/cjoaovictor955/vectrahorizon-updates/releases/download/v1.7.2/VectraHorizon-1.7.2-x64.msi) tem 3.502.080 bytes. Seu SHA-256 é `E61E997C3EDE8DF9F086DAC43E8AA97FB5FAAB1BC8D3878E7127D466A13EDEEA`.

O [verificador](tools/conferir_release.ps1) exige o arquivo exato, confere o [manifesto da 1.7.2](distribuicao/1.7.2.vhu) com a [chave pública](src/update-key.blob) que o [atualizador incorpora](src/updates.rs) e verifica a assinatura Authenticode do MSI. O certificado de assinatura do MSI tem impressão SHA-256 `24A5109461D971A27BF78A24920EE5D8FCED186A2A032EE8543B9847D5742967`. A verificação local admite a raiz autoassinada esperada, sem alterar a confiança do sistema.

O verificador web calcula o hash no seu dispositivo e valida o manifesto do canal atual. O PowerShell verifica também o certificado do Windows. Confira o código e compare a chave com uma cópia que você já conheça. Se o mesmo servidor fornecer o arquivo e o verificador, o resultado depende também da confiança nesse servidor.

Esses controles detectam alterações do arquivo. Não certificam a identidade civil do autor, a ausência de falhas ou a correspondência integral entre o código atual e o instalador anterior. Os testes do GitHub executam o código da revisão indicada. A versão 1.7.2 original foi compilada localmente, antes desta publicação. Você pode revisar o código e compilar sua própria cópia.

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
