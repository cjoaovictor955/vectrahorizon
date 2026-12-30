# VectraHorizon

[**↓ Baixar para Windows x64 · 1.9.1 · 3,62 MB**](https://github.com/cjoaovictor955/vectrahorizon-updates/releases/download/v1.9.1/VectraHorizon-1.9.1-x64.msi) · [Verificar o instalador](https://cjoaovictor955.github.io/vectrahorizon-updates/verificar/) · [Site](https://cjoaovictor955.github.io/vectrahorizon-updates/)

Criei o VectraHorizon para ter um navegador minimalista que consuma pouco no meu PC. A interface nativa usa Rust e C++. As abas em espera só carregam quando você as abre. Para sites completos, o navegador usa o Microsoft Edge WebView2. Em artigos compatíveis, o leitor em Rust mostra texto e links.

A 1.9.1 reúne as abas e os controles da janela na mesma linha, suaviza os cantos e separa melhor as opções. O VectraFlux mantém a aba de login disponível durante confirmações reconhecidas.

- Os botões de janela dividem a linha das abas. Arraste a marca ou uma área livre para mover a janela. A largura padrão de cada aba agora é de 154 unidades lógicas.
- Em **Visual dos sites → Modo Moderno · Automático**, caixas de entrada compatíveis com o tema Larry do Roundcube ganham pastas e mensagens mais fáceis de distinguir. **Visual original** desfaz o tema sem recarregar.
- Em trocas entre páginas com os mesmos controles, a barra atualiza os títulos e o endereço sem redesenhar o fundo do campo inteiro. O navegador evita repintar um indicador de carga que já está visível e pode mostrar a aba de confirmação antes de restaurar a meta de memória da anterior.
- Durante um pedido de autorização reconhecido, o VectraFlux pode manter a aba acordada por até dois minutos. Isso pode usar mais memória durante a espera. Os filtros e as permissões continuam ativos.

### Recursos da série 1.9

- Clique com o botão direito em uma aba para mover o grupo inteiro ao início ou ao fim. As abas fixadas ficam na frente.
- Em Trabalho, use Ctrl+F e escolha **Abrir em espera**. Só entram os resultados que ainda faltam na janela. As páginas carregam quando você as seleciona.
- Experimente **Modo Moderno · Leitura** para aumentar o texto e o espaçamento na aba atual.
- Downloads distingue espera, finalização e arquivo salvo. O vídeo em janela respeita o intervalo de avanço ou retrocesso informado pelo controle de mídia.
- O VectraFlux ajusta a retomada de abas suspensas e a meta de memória de páginas sem foco. O AdBlock grava o índice de filtros sem criar uma segunda cópia completa.
- No menu da VectraVPN, a consulta à saída do WARP só fica disponível após verificar o proxy local. Se ele falhar, você pode tentar reconectar sem recarregar a página.
- No **Modo Jogo**, a opção experimental **Reduzir suavização do WebGL** troca 4× por 2× quando o site usa a suavização padrão testada. Pode poupar memória de vídeo e deixar bordas serrilhadas. Só aparece com o compositor compatível na série 159.0.4402 do WebView2. Reinicie o navegador e os aplicativos de site ao mudar a opção. Ela vem desligada.

A 1.8.0 inclui VectraFlux 3.0, ajustes no cache do AdBlock e busca em Trabalho. [Veja os testes de desenvolvimento com uma, quatro e dez abas](https://cjoaovictor955.github.io/vectrahorizon-updates/#memoria-180).

## O que você pode conferir

- [Código do navegador](src/) e [interface nativa](native/). Veja como o [VectraFlux](src/policy.rs) decide suspender uma aba, como o [AdBlock](src/shields.rs) avalia pedidos e como os [downloads](src/downloads.rs) são tratados.
- [Segurança e privacidade](SECURITY.md). Confira as conexões externas, a chave pública e os limites das verificações.
- [Testes da 1.9.1](SECURITY.md#testes-da-191), [comparação histórica do executável da 1.7.2](SECURITY.md#comparação-local-da-172), [execuções no GitHub Actions](https://github.com/cjoaovictor955/vectrahorizon/actions) e [dependências fixadas](Cargo.lock). O código do instalador fica em [tools/empacotar.ps1](tools/empacotar.ps1).
- [Canal de distribuição](https://github.com/cjoaovictor955/vectrahorizon-updates). O GitHub hospeda os instaladores, o site e os laboratórios de teste.

## Linguagens do navegador

Rust concentra a lógica das abas, da navegação e das proteções. C++ implementa a interface nativa do Windows. JavaScript integra recursos às páginas, WebAssembly auxilia o filtro de anúncios e PowerShell prepara e verifica o instalador. Os testes também usam HTML e Python.

A [distribuição por linguagem](https://api.github.com/repos/cjoaovictor955/vectrahorizon/languages) mede bytes de código neste repositório. O WebView2 é um componente externo. O [site e os laboratórios](https://github.com/cjoaovictor955/vectrahorizon-updates) têm estatísticas próprias.

## Conferir o download

O certificado é autoassinado. O Windows pode exibir um aviso. Mantenha o SmartScreen ativo. Se houver divergência ou dúvida sobre a origem, não execute o arquivo.

Para conferir a cópia da versão 1.9.1 pelo PowerShell 7.4 ou superior no Windows, baixe o MSI do link acima e execute na raiz deste projeto, após revisar o [verificador](tools/conferir_release.ps1).

```powershell
./tools/conferir_release.ps1 -Arquivo "$HOME\Downloads\VectraHorizon-1.9.1-x64.msi"
```

O comando usa um manifesto assinado preservado nesta revisão. Não instala o navegador nem adiciona certificados ao Windows. A verificação do pacote e os testes do código são evidências distintas.

## Compilar no Windows x64

Instale o Rustup, o Visual Studio Build Tools com C++ para desktop e o Windows SDK. O Rustup usa a versão definida em [rust-toolchain.toml](rust-toolchain.toml). Para abrir sites completos é necessário o WebView2 Evergreen. Para os testes JavaScript use Node.js 22 ou posterior.

```powershell
cargo build --locked --release
cargo test --locked --release
cargo test --locked --release --all-features
node --test tools/testar_classes.cjs tools/testar_cold.cjs tools/testar_player.cjs tools/testar_moderno.cjs tools/testar_escuro.cjs src/audio/volume.test.cjs tools/wasm/test.cjs tools/testar_picture.cjs
```

O executável fica em `target\release\VectraHorizon.exe`, salvo se `CARGO_TARGET_DIR` indicar outro destino. A compilação local não recebe um canal embutido por padrão. Para reproduzir a configuração de distribuição, defina `$env:VECTRA_UPDATE_URL = 'https://cjoaovictor955.github.io/vectrahorizon-updates/'` antes de compilar. Uma configuração local em `canal.txt` pode prevalecer.

Os manifestos e o instalador de versões anteriores preservados aqui ficam em [distribuicao/historico/](distribuicao/historico/). Para baixar versões anteriores, consulte o [índice de distribuição](https://github.com/cjoaovictor955/vectrahorizon-updates/tree/main/versoes).

O MSI em `distribuicao/` é uma cópia do pacote publicado, usada como entrada no teste de retomada de atualização sem rede. O teste lê o pacote e nunca o executa.

Com o Edge instalado e o pacote Playwright disponível no Node, use `node --test tools/testar_webmail.cjs` para o ensaio visual de webmail. Ele é separado da suíte sem dependências adicionais.

A opção `dev-mcp` habilita a automação de desenvolvimento. Para navegar, use a compilação padrão. Tanto o navegador instalado quanto cópias comuns podem acessar o mesmo perfil. Para testar sem seus dados, use outra conta de teste do Windows.

## Licença

A [adaptação de adblock-rust](vendor/adblock/VECTRA.md) é distribuída sob MPL-2.0. O código original do VectraHorizon está sob a [licença MIT](LICENSE). Você pode usar, modificar e redistribuir o código, inclusive comercialmente, mantendo o aviso de direitos autorais e o texto da permissão nas cópias ou partes substanciais. [Dependências e componentes de terceiros](distribuicao/THIRD-PARTY-NOTICES.txt) mantêm suas licenças. O WebView2 é um componente externo da Microsoft.
