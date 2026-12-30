# adblock 0.13.7 no VectraHorizon

Esta cópia local continua sob [MPL-2.0](LICENSE). A origem é o [pacote de produção do Brave](https://static.crates.io/crates/adblock/adblock-0.13.7.crate), SHA-256 `6c8c9cc951cbdcb3a8687dc2d604e8faa1cec36adadb119ff90ee005b594c7e3`. O manifesto mantém os recursos e as dependências de produção. O diretório não inclui benchmarks, documentação upstream nem dependências de desenvolvimento.

O VectraReuso chama `Engine::deserialize_owned` em `src/engine.rs`. A versão original recebe uma fatia emprestada e reserva outro vetor para o FlatBuffer. A adaptação recebe a propriedade do vetor. Depois da validação do DAT, `src/flatbuffers/unsafe_tools.rs` alinha os bytes no espaço já alocado com `copy_within` e `truncate`. A leitura de outra versão conserva a verificação completa original. O código de instalação é compartilhado com a API original.

Na compilação, `src/engine.rs` libera o conjunto de fontes depois da serialização das regras de rede. `src/filters/fb_builder.rs` compartilha as chaves vazias e `src/flatbuffers/containers/hash_map.rs` reaproveita a representação do valor padrão nos espaços sem chave. O número e a ordem dos índices não mudam. `from_builder` compacta os dados no vetor do construtor e confere novamente o alinhamento após reduzir a capacidade. Se necessário, usa a cópia alinhada original.

A gravação usa `Engine::serialized_parts` e o cabeçalho DAT de `src/data_format/mod.rs`. O host calcula um único SHA-256 incremental sobre o cabeçalho e o corpo na mesma ordem da gravação. A API original `serialize` continua disponível.

O VectraAtlas é uma opção de compilação de `Engine::with_host_index`. Os construtores normais continuam autônomos. Com o índice habilitado, guarde e restaure o par. O DAT isolado omite os domínios transferidos. Em `src/filters/fb_network_builder.rs`, apenas bloqueios simples com a máscara exata e domínio ASCII elegível saem da estrutura normal. Cada entrada mantém o token escolhido pelo seletor original. A remoção por `$badfilter` ocorre após a última lista. O diretório de `src/filters/atlas.rs` usa a metade alta do token. Cada registro traz a metade baixa, o comprimento e o domínio com seis bits por caractere. O token não decide a correspondência. O código confere também os caracteres e os critérios de ancoragem de `src/filters/network_matchers.rs`. O host repassa o resultado a `check_network_request_subset` para aplicar exceções, prioridades e modificadores.

O arquivo da sessão guarda os bytes do índice antes do cabeçalho e do corpo DAT. O tamanho e o SHA-256 de cada parte ficam em memória. O limite de tamanho vale para a soma das partes. O teste `atlas_pairs_host_rules_with_the_engine_and_rejects_damage` verifica cancelamentos entre listas, restauração e corrupção dos dois componentes.

O checksum do DAT sozinho não autentica os dados. O consumidor em `../../src/shields/compiled.rs` exige um arquivo exclusivo temporário da própria sessão, o tamanho e o SHA-256 em memória, além de validar os corpos das listas em ordem. Preserve essas condições. Não carregue DAT baixado ou fornecido pelo usuário.

Ao atualizar, confira a licença, a origem e o checksum da nova versão. Compare as alterações locais com o pacote original. Se a biblioteca já aceitar a transferência do vetor com as mesmas garantias, prefira a API oficial. Rode `cargo test --locked --release shields::compiled` pela raiz do navegador e os testes de filtros, incluindo o retorno após 2 s. Os módulos de teste externos da biblioteca não acompanham o pacote publicado no crates.io.

Para distribuir um binário com esta adaptação, disponibilize também as fontes correspondentes sob MPL-2.0 e indique o local exato nos avisos daquela versão.
