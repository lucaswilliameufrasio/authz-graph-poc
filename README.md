# PoC: autorização por herança em grafo

## Segunda rodada: snapshots

`cargo run --release --locked --example snapshots` executa a experiência
separada em `examples/snapshots.rs`. Para incluir seus testes:
`cargo test --release --locked --all-targets --all-features`.
Os números originais abaixo e `source.sha256` correspondem ao commit
`0396a228232d2d38f7406e082bfeccc0146be56b`, anterior à dependência Roaring.

Um escritor alterna 40 vezes a proibição de uma capacidade entre um milhão
de IDs contíguos compartilhados por 100 mil nós. Oito leitores conferem a
decisão contra a versão capturada. O p99 amostra uma a cada 32 leituras
(captura sob RwLock e decisão). O escritor prepara fora do lock e troca um
Arc sob exclusão; a medição inclui copiar os vetores de referências, recalcular
e publicar, mas exclui gerar a regra e liberar a versão antiga. Versões antigas
já capturadas continuam legíveis. O teste não simula clientes remotos.

Roaring adapta a representação por bloco. A topologia é fixa, com pais
numerados antes dos filhos. A heurística passa de fila ordenada para varredura
quando há pelo menos 128 pendências e elas cobrem ao menos 1/16 do sufixo.
Ela ainda não foi calibrada em dados reais. A explicação busca um caminho
mínimo até a proibição vencedora ou, na ausência dela, até a concessão.
Sem caminho aplicável o resultado é negar. A estrutura compartilha regras
iguais em ramos sem exceções; um milhão de direitos diferentes por nó teria
custo distinto. Resultados locais em `snapshots.log`.

## Primeira rodada: máscaras fixas

```sh
cargo test --locked --release --all-features
cargo run --locked --release --all-features -- --large
```

Sem `--large` a árvore para em 1 milhão de nós. Sem `--all-features`
roda só o protótipo, sem Cedar. A execução grande chegou a 1,46 GiB de RSS.
`results.csv` é stdout e `details.log` contém stderr mais o pico de RSS
em KiB obtido por `getrusage` no Linux. `baseline.*` precede o segundo
método de atualização. `source.sha256` identifica o código da rodada final.

## Contrato

Cada nó tem até 64 capacidades estáticas, identificadas pelo mesmo bit em
todo o grafo. Arestas apontam para pais. Uma permissão concedida em
qualquer caminho vale salvo proibição em algum caminho; sem concessão
ou com nó desconhecido a decisão é negar. Regras globais afetam todos
os componentes. Não há atributos dinâmicos, isolamento entre tenants,
persistência nem protocolo de propagação remota.

`Graph::new` rejeita referências inválidas e ciclos por ordenação
topológica iterativa. O índice materializa dois `u64` por nó além de
arestas, regras locais e índices auxiliares. `permissions` custa O(1).
`replace` percorre a região alterada usando uma fila de prioridade e
interrompe a propagação quando o resultado herdado não muda.
`replace_dense` varre o sufixo topológico, inclusive nós sem relação
com a mudança: faz sentido para mudanças amplas. A escolha é explícita.
`reparent` reconstrói o grafo inteiro antes de trocar a versão. Escritas
exigem acesso exclusivo. `Walker` consulta os ancestrais sem usar o índice.

## Como interpretar

Ryzen 9 7900, Linux x86-64, rustc 1.100.0, release, um processo local.
`build_ms` inclui gerar a topologia. Leitura: p95 das médias de 31 lotes
após dois de aquecimento, em ns/op. As cadeias, diamantes e o nó com
100 mil pais repetem o mesmo destino quente. Árvores de quatro filhos
variam os destinos entre os últimos 50% dos IDs. `global_change_and_read_ns`
alterna a proibição global e consulta um nó; não distribui eventos.
`root_change_ms` e `dense_change_ms` são medianas de cinco trocas da
concessão da raiz por uma proibição, com restauração e verificação fora
da medição. A movimentação de subárvore é uma observação única.

No Cedar nativo 4.15.0 `prepare_ms` mede uma construção de entidades;
`ready_ns` mede autorização com as entidades reutilizadas e duas políticas.
Essa avaliação completa não é equivalente à consulta de um bit.
O teste de paridade cobre 64 nós × 16 posições da proibição para uma
ação, e o teste diferencial compara 128 nós após cada uma de 1.000
mutações com semente 42. Não extrapolar para outras políticas ou tráfego
concorrente. Próximo teste: medir espera de leitores durante escritas
e memória de duas versões simultâneas.
