# PRU-016 a PRU-020: modelagem e conferência antes do cálculo

A base é a implementação incremental do PR #260, atualizada para a main que integra PRU-001 a PRU-015. As alterações de modelagem passam pelo mesmo serviço de comandos da interface e do MCP. Este incremento não habilita solver, dimensionamento ou emissão técnica, e não encerra as cinco issues.

| Issue | Comportamento executável nesta branch | O que ainda não está atendido |
| --- | --- | --- |
| #16 | Apoios com eixos 3D, hipóteses articulada, engastada e elástica, liberações nas extremidades, molas, apoio unilateral e ligações rígidas entre nós, com excentricidade, mapa cinemático de pequenas rotações e recusa de dependentes contraditórios ou ciclos. A mudança de referencial preserva a direção física do apoio. | Revisão integral no executável distribuído. A verificação de mecanismos é localizada, não prova estabilidade. A resposta numérica pertence às issues #22 e #25. |
| #17 | Leitura real de DXF textual nos perfis delimitados, camadas desligadas e congeladas, blocos e unidades indicadas ou ausentes. **PDF vetorial e raster na página escolhida**, inclusive página girada por `/Rotate` (lida na orientação de exibição), camadas opcionais, fluxos comprimidos e `/ObjStm`. **PNG e JPEG**, também JPEG dentro do PDF. Calibração por duas cotas e conferência por pontos de controle que identifica escala diferente por eixo, cisalhamento e deformação não afim. **Vetorização assistida** de faixas ortogonais, **segmentos inclinados** e **arcos** (cordas com flecha de 0,5 px), cada proposta com forma, confiança e diferença geométrica; componentes não reconhecidos ficam contados. Após conferência, traços geram viga, pilar ou **laje a partir de contorno fechado**, com origem rastreada. [Perfil DXF](componentes/PRU-017-dxf.md), [PDF e imagem](componentes/PRU-017-pdf-imagem.md). | PDF criptografado (recusado), polilinhas com cantos na vetorização e correção de perspectiva. Ensaio com plantas reais de terceiros. |
| #18 | **Leitura direta de arquivos IFC2X3, IFC4 e IFC4X3**: sintaxe STEP completa com escapes, unidades SI e convertidas, cadeia de posicionamentos, eixo por Axis, extrusão, recorte e item mapeado, pavimentos, materiais, propriedades, gerador e georreferência. Elementos não interpretados ficam como referência identificada. Reimportação compara por GUID sem duplicar; promoção paramétrica com material e seção, salva e reaberta com GUID. [Leitor IFC](componentes/PRU-018-ifc.md), [reimportação](evidencias/PRU-018-reimportacao.md). | **Arquivos de três geradores reais**: os três casos atuais são escritos à mão nas convenções de cada tipo de exportador. Falta obter exportações reais com licença de teste e conferi-las contra referência independente. B-rep e posicionamentos lineares do IFC4.3 fora do perfil. |
| #19 | Edição transacional de material, seções e nível em lote, com prévia, desfazer e refazer. **Cópia de pavimento** com pilares, vigas, treliças, lajes com aberturas, conjuntos, apoios, liberações, ligações rígidas e cargas, sem duplicar materiais, seções, eixos e níveis, com recusa localizada de vínculo externo ou nível sem correspondente. **Vínculo paramétrico opcional** na cópia de pavimento: a atualização explícita recria os geradores da origem nas mesmas identidades, nós e trechos da cópia, segue a cota atual do nível de destino e preserva as cópias com exceção local. A revisão pré-cálculo aponta cada cópia vinculada desatualizada. **Modelos de partida** para casa, edifício e galpão, que declaram hipóteses e dados não definidos como impedimentos até decisão registrada. | Apoios, liberações e cargas da cópia vinculada não são reatualizados depois da cópia: mudam só por edição explícita. Ensaio de usabilidade dos modelos de partida. |
| #20 | Diagnóstico de caminho topológico para peças, nós, ações e superfícies. Só considera ligações explícitas, distingue hipóteses condicionais, identifica lacunas e não autoriza cálculo. Pendências dos modelos de partida entram na mesma revisão da interface e do MCP. | Ensaio de uso com pessoas novas no produto, verificado de ponta a ponta no distribuível. Exige participantes reais e não pode ser substituído por teste automatizado. O relatório não determina partilha de forças, rigidez ou estabilidade. [Caminho e contraprovas](evidencias/PRU-020-caminho-de-cargas.md). |

## Vínculos e referências

A ligação rígida usa a excentricidade real entre nós e a relação cinemática de pequenas rotações. Apoios e ligações rígidas são condições declaradas. O código não insere molas ou rigidezes para estabilizar um modelo. O contrato de seis graus foi comparado com a [documentação da restrição rigidLink do OpenSees](https://opensees.github.io/OpenSeesDocumentation/user/manual/model/mp_constraint/rigidLink.html), sem incorporar código ou integrar o motor. A rotação reutiliza nalgebra 0.35.0, já fixada em Cargo.lock e inventariada em THIRD_PARTY_NOTICES.md.

No editor, o conteúdo de DXF textual pode ser colado no formulário. A operação compartilhada aceita até 2 MiB de UTF-8 ou ASCII por documento. Pelo MCP, a mensagem JSON inteira, com escapes e envelope, precisa caber no limite existente de 64 KiB. Não foram adicionados acesso a caminhos pelo MCP nem dependências de terceiros. Os comandos de promoção exigem escolhas do projetista. Fonte, modelo físico e modelo analítico são identificados separadamente.

## Reprodução

```sh
cargo fmt --all -- --check
python3 scripts/validate_plan.py
cargo test --locked -p prumo-domain --test precalculation --test pru016_019 --test pru017_dxf --test pru018_reimport --test pru020_caminho
cargo test --locked -p prumo-domain --test pru017_pdf_imagem --test pru017_vetorizacao --test pru018_ifc_reader --test pru019_pavimento --test pru019_partida
cargo test --locked -p prumo-app --test pru016_contract --test pru017_dxf_service --test pru019_lote
cargo test --locked -p prumo-mcp-server --test stdio modeling_tests
cargo clippy --locked --workspace --all-targets -- -D warnings
```

Para fechar uma issue, vincule as evidências ao commit e ao artefato integrado, confira a matriz Windows/Linux e complete os critérios ainda abertos. A #21 depende da conclusão da #20.
