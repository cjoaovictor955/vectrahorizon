# VectraHorizon

[**↓ Baixar para Windows x64 · 1.8.1 · 3,51 MB**](https://github.com/cjoaovictor955/vectrahorizon-updates/releases/download/v1.8.1/VectraHorizon-1.8.1-x64.msi) · [Verificar o instalador](https://cjoaovictor955.github.io/vectrahorizon-updates/verificar/) · [Site](https://cjoaovictor955.github.io/vectrahorizon-updates/)

Criei o VectraHorizon para ter um navegador minimalista que consuma pouco no meu PC. A interface nativa usa Rust e C++. As abas em espera só carregam quando você as abre. Para sites completos, o navegador usa o Microsoft Edge WebView2. Em artigos compatíveis, o leitor em Rust mostra texto e links.

A 1.8.1 amplia o reconhecimento de downloads disfarçados e evita reabrir links com parâmetros de autenticação conhecidos. A 1.8.0 inclui VectraFlux 3.0, ajustes no cache do AdBlock e busca em Trabalho. [Veja os testes de desenvolvimento com uma, quatro e dez abas](https://cjoaovictor955.github.io/vectrahorizon-updates/#memoria-180).

## O que você pode conferir

- [Código do navegador](src/) e [interface nativa](native/). Veja como o [VectraFlux](src/policy.rs) decide suspender uma aba, como o [AdBlock](src/shields.rs) avalia pedidos e como os [downloads](src/downloads.rs) são tratados.
- [Segurança e privacidade](SECURITY.md). Confira as conexões externas, a chave pública e os limites das verificações.
- [Testes da 1.8.1](SECURITY.md#testes-da-181), [comparação histórica do executável da 1.7.2](SECURITY.md#comparação-local-da-172), [execuções no GitHub Actions](https://github.com/cjoaovictor955/vectrahorizon/actions) e [dependências fixadas](Cargo.lock). O código do instalador fica em [tools/empacotar.ps1](tools/empacotar.ps1).
- [Canal de distribuição](https://github.com/cjoaovictor955/vectrahorizon-updates). O GitHub hospeda os instaladores, o site e os laboratórios de teste.

## Linguagens do navegador

Rust concentra a lógica das abas, da navegação e das proteções. C++ implementa a interface nativa do Windows. JavaScript integra recursos às páginas, WebAssembly auxilia o filtro de anúncios e PowerShell prepara e verifica o instalador. Os testes também usam HTML.

A [distribuição por linguagem](https://api.github.com/repos/cjoaovictor955/vectrahorizon/languages) mede bytes de código neste repositório. O WebView2 é um componente externo. O [site e os laboratórios](https://github.com/cjoaovictor955/vectrahorizon-updates) têm estatísticas próprias.

## Conferir o download

O certificado é autoassinado. O Windows pode exibir um aviso. Mantenha o SmartScreen ativo. Se houver divergência ou dúvida sobre a origem, não execute o arquivo.

Para conferir a cópia da versão 1.8.1 pelo PowerShell 7.4 ou superior no Windows, baixe o MSI do link acima e execute na raiz deste projeto, após revisar o [verificador](tools/conferir_release.ps1).

```powershell
./tools/conferir_release.ps1 -Arquivo "$HOME\Downloads\VectraHorizon-1.8.1-x64.msi"
```

O comando usa um manifesto assinado preservado nesta revisão. Não instala o navegador nem adiciona certificados ao Windows. A verificação do pacote e os testes do código são evidências distintas.

## Compilar no Windows x64

Instale o Rustup, o Visual Studio Build Tools com C++ para desktop e o Windows SDK. O Rustup usa a versão definida em [rust-toolchain.toml](rust-toolchain.toml). Para abrir sites completos é necessário o WebView2 Evergreen. Para os testes JavaScript use Node.js 22 ou posterior.

```powershell
cargo build --locked --release
cargo test --locked --release
cargo test --locked --release --all-features
node --test tools/testar_classes.cjs tools/testar_cold.cjs src/audio/volume.test.cjs tools/wasm/test.cjs
```

O executável fica em `target\release\VectraHorizon.exe`, salvo se `CARGO_TARGET_DIR` indicar outro destino. A compilação local não recebe um canal embutido por padrão. Para reproduzir a configuração de distribuição, defina `$env:VECTRA_UPDATE_URL = 'https://cjoaovictor955.github.io/vectrahorizon-updates/'` antes de compilar. Uma configuração local em `canal.txt` pode prevalecer.

Os manifestos e o instalador de versões anteriores preservados aqui ficam em [distribuicao/historico/](distribuicao/historico/). Para baixar versões anteriores, consulte o [índice de distribuição](https://github.com/cjoaovictor955/vectrahorizon-updates/tree/main/versoes).

O MSI em `distribuicao/` é uma cópia do pacote publicado, usada como entrada no teste de retomada de atualização sem rede. O teste lê o pacote e nunca o executa.

A opção `dev-mcp` habilita a automação de desenvolvimento. Para navegar, use a compilação padrão. Tanto o navegador instalado quanto cópias comuns podem acessar o mesmo perfil. Para testar sem seus dados, use outra conta de teste do Windows.

## Licença

A [adaptação de adblock-rust](vendor/adblock/VECTRA.md) é distribuída sob MPL-2.0. O código original do VectraHorizon está sob a [licença MIT](LICENSE). Você pode usar, modificar e redistribuir o código, inclusive comercialmente, mantendo o aviso de direitos autorais e o texto da permissão nas cópias ou partes substanciais. [Dependências e componentes de terceiros](distribuicao/THIRD-PARTY-NOTICES.txt) mantêm suas licenças. O WebView2 é um componente externo da Microsoft.
