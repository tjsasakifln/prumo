# PRU-020 · Conferência topológica do caminho de cargas

O painel de conferência e o método MCP `prumo.precalculation.review` chamam a mesma função de domínio. O relatório é de leitura e identifica o projeto e sua revisão. O serviço MCP associa o SHA do snapshot consultado. A conferência não modifica o arquivo, não cria vínculos e sempre mantém `calculation_approved` falso.

## Regras verificadas

- A ação nodal parte do nó de aplicação. A peça parte da barra ou região indicada pelo vínculo físico-analítico. A coincidência de coordenadas não autoriza transferência.
- Conexões entre barras e nós são as registradas no arquivo. Uma extremidade sem retenção translacional não entra no percurso de força. Um vínculo rígido explícito participa da conectividade sem equivaler a um cálculo de reação ou de excentricidade.
- A busca começa nos nós apoiados. Um percurso de força precisa alcançar pelo menos uma restrição translacional. Uma ação de momento, sem força aplicada no mesmo ponto, pode alcançar outras restrições declaradas. A busca não comprova suficiência, direção ou magnitude da rigidez.
- Um percurso que só existe com apoio unilateral, ligação unilateral em extremidade ou contato candidato de região é condicional. A revisão recusa tratar o caminho como fechado. A posição de apoio em buraco ou vazio entre nervuras fica fora da busca e recebe diagnóstico próprio.
- Lajes sem candidato, peças sem vínculo, trechos sem apoio, ações sem caminho, ausência de material e cargas duplicadas têm diagnósticos distintos. A ausência de estrutura é indicada mesmo quando o projeto contém referências ou instalações. Sem ação declarada, a revisão sinaliza a lacuna em vez de supor peso próprio automático. Os impedimentos aparecem antes dos avisos e observações em cada etapa.

Uma rota topológica existente não prova equilíbrio, capacidade resistente, estabilidade, validade de uma malha ou distribuição de ações. A resposta numérica e a confirmação das hipóteses mecânicas permanecem para as etapas correspondentes. O ensaio com novos usuários e a equivalência de ponta a ponta no executável distribuído são critérios separados.

## Contraprovas

`cargo test --locked -p prumo-domain --test pru020_caminho`

As fixtures exercitam dois pilares de coordenadas coincidentes e identidades distintas, uma carga sem rota até o contorno, o efeito de uma ligação rígida explícita, uma extremidade sem retenção translacional, um apoio unilateral, uma laje solta, o contato candidato e o vazio em uma abertura. Também exercitam material ausente, carga duplicada em N e kN e um modelo só visual. As contraprovas conferem o estado, a localização e a ausência de alteração do projeto.

## Reuso

A função reutiliza o domínio Rust, seu relógio de revisão, as declarações de vínculos e os registros de superfícies já adotados pelo Prumo. Não acrescenta bibliotecas nem regras normativas. Foi avaliado o [visitante BFS de petgraph 0.8.3](https://docs.rs/petgraph/0.8.3/petgraph/visit/struct.Bfs.html), candidato REUSE-25 e dependência indireta já registrada no Cargo.lock. O visitante genérico não interpreta os tipos de restrição nem os contatos do Prumo e exigiria um grafo auxiliar com índice de vértices. Optou-se por reutilizar as coleções ordenadas da biblioteca padrão e a topologia existente, com uma fila que visita o grafo reverso uma vez por classe de percurso. Nenhum código de terceiros foi copiado e nenhuma nova obrigação de distribuição foi assumida.
