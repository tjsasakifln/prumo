# PRU-016 a PRU-020: modelagem e conferência antes do cálculo

A base é a implementação incremental do PR #260, atualizada para a main que integra PRU-001 a PRU-015. As alterações de modelagem passam pelo mesmo serviço de comandos da interface e do MCP. Este incremento não habilita solver, dimensionamento ou emissão técnica, e não encerra as cinco issues.

| Issue | Comportamento executável nesta branch | O que ainda não está atendido |
| --- | --- | --- |
| #16 | Apoios com eixos 3D, hipóteses articulada, engastada e elástica, liberações nas extremidades, molas, apoio unilateral e ligações rígidas entre nós, com excentricidade, mapa cinemático de pequenas rotações e recusa de dependentes contraditórios ou ciclos. A mudança de referencial preserva a direção física do apoio. | Revisão integral no executável distribuído. A verificação de mecanismos é localizada, não prova estabilidade. A resposta numérica pertence às issues #22 e #25. |
| #17 | Leitura real de DXF textual nos perfis delimitados, camadas desligadas e congeladas, blocos e unidades indicadas ou ausentes. Preserva bytes, SHA, origem e dois controles de escala. Após prévia e conferência, pode gerar viga ou pilar paramétrico com material e seção expressos. | Extração PDF vetorial e raster, vetorização de imagens, contornos editáveis e cobertura ampliada de entidades DXF. A confirmação de duas cotas não qualifica deformações locais em uma imagem. [Perfil e limites do DXF](componentes/PRU-017-dxf.md). |
| #18 | Histórico e comparação de manifestos por GUID e revisão, conflito identificável sem duplicação nem mudança silenciosa. Promoção paramétrica de candidatos confirmados com material e seção, mantendo o GUID e sem conexão presumida. | Leitura e validação de arquivos IFC2x3/4/4.3 completos, unidades, posicionamentos e georreferência obtidos do arquivo, preservação do inventário não interpretado e contraprova com três geradores. [Reimportação e limites](evidencias/PRU-018-reimportacao.md). |
| #19 | Edição transacional de material, seções de barras paramétricas e nível de peças compatíveis, com prévia, desfazer e refazer. Cópias de peças simples têm identidade própria, origem e deslocamento. Atualização explícita preserva instâncias com exceção local. | Cópia de pavimentos e conjuntos com geradores, filhos, aberturas, apoios, cargas e referências partilhadas. Biblioteca de modelos de partida. As cópias não fazem propagação recursiva implícita. |
| #20 | Diagnóstico de caminho topológico para peças, nós, ações e superfícies. Só considera ligações explícitas, distingue hipóteses condicionais, identifica lacunas e não autoriza cálculo. | Ensaio de uso com pessoas novas no produto, verificado de ponta a ponta no distribuível. O relatório não determina partilha de forças, rigidez ou estabilidade. [Caminho e contraprovas](evidencias/PRU-020-caminho-de-cargas.md). |

## Vínculos e referências

A ligação rígida usa a excentricidade real entre nós e a relação cinemática de pequenas rotações. Apoios e ligações rígidas são condições declaradas. O código não insere molas ou rigidezes para estabilizar um modelo. O contrato de seis graus foi comparado com a [documentação da restrição rigidLink do OpenSees](https://opensees.github.io/OpenSeesDocumentation/user/manual/model/mp_constraint/rigidLink.html), sem incorporar código ou integrar o motor. A rotação reutiliza nalgebra 0.35.0, já fixada em Cargo.lock e inventariada em THIRD_PARTY_NOTICES.md.

No editor, o conteúdo de DXF textual pode ser colado no formulário. A operação compartilhada aceita até 2 MiB de UTF-8 ou ASCII por documento. Pelo MCP, a mensagem JSON inteira, com escapes e envelope, precisa caber no limite existente de 64 KiB. Não foram adicionados acesso a caminhos pelo MCP nem dependências de terceiros. Os comandos de promoção exigem escolhas do projetista. Fonte, modelo físico e modelo analítico são identificados separadamente.

## Reprodução

```sh
cargo fmt --all -- --check
python3 scripts/validate_plan.py
cargo test --locked -p prumo-domain --test precalculation --test pru016_019 --test pru017_dxf --test pru018_reimport --test pru020_caminho
cargo test --locked -p prumo-app --test pru016_contract --test pru017_dxf_service --test pru019_lote
cargo test --locked -p prumo-mcp-server --test stdio modeling_tests
cargo clippy --locked --workspace --all-targets -- -D warnings
```

Para fechar uma issue, vincule as evidências ao commit e ao artefato integrado, confira a matriz Windows/Linux e complete os critérios ainda abertos. A #21 depende da conclusão da #20.
