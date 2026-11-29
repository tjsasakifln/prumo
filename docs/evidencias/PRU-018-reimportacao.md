# PRU-018: revisões, conflitos e promoção paramétrica de candidatas IFC

Este incremento opera com manifestos de referência declarados, não com a leitura completa de arquivos IFC. Salvar o manifesto não modifica as peças ou cria ligações analíticas. Um SHA informado pelo autor é uma referência registrada, não prova de que o arquivo foi aberto ou que seu conteúdo foi verificado.

## Fluxo executável

1. A referência tem UUID estável. Uma reimportação usa esse mesmo UUID e informa o SHA vigente antes da substituição. O manifesto anterior permanece no histórico do projeto. O mesmo SHA não pode pertencer a outra referência nem descrever geometria, schema ou contagem incompatível. Renomear a referência no projeto não cria uma revisão de arquivo.
2. O Prumo compara os candidatos das duas versões por GlobalId. Mostra adições, alterações e remoções com a identidade interna, quando existe. São identificadas mudanças de coordenadas, nome e tipo IFC. Remover ou alterar um candidato no manifesto não remove nem altera a peça já promovida.
3. A promoção paramétrica de uma candidata exige confirmar a revisão, o eixo, o material e a seção. O comando vincula o SHA conferido e exige material e seção previamente cadastrados no projeto. O eixo importado é tomado como centroidal reto, com seção constante, excentricidade nula e rotação da seção de zero grau. Os dois nós são inicialmente isolados de outras peças. O usuário pode editar a peça e explicitar conexões depois. A identidade guarda o GUID IFC e o SHA de origem.
4. O GUID de uma identidade ativa ou retirada não pode ser atribuído novamente, mesmo em outro arquivo ou revisão. A recusa informa a identidade existente e, quando conhecida, a origem IFC. As referências antigas e a peça originalmente importada continuam disponíveis.

Os tipos passam por mapeamento explícito. IfcColumn vira pilar, IfcBeam vira viga e IfcMember vira barra, sem presumir comportamento de treliça. Demais candidatas permanecem referência e não se tornam redes ou peças por aproximação. O histórico admite até 128 revisões e 16.000 candidatas arquivadas. Ao exceder o limite, recusa a nova revisão em vez de apagar as antigas.

## Interface e MCP

- No painel de referências, confira as mudanças da revisão, os GUIDs associados a identidades existentes e os eixos em metros. A lista do painel mostra até 40 mudanças por vez, com a lista completa no MCP.
- `prumo.precalculation.read` devolve `ifc_reviews` vinculado ao snapshot. `prumo.model.edit` recebe `edit_precalculation` com `put_ifc` ou `promote_ifc_member`. Os comandos passam pelas mesmas validações da prévia e da gravação transacional usadas pelo editor.
- O comando anterior `promote_ifc` permanece para compatibilidade do manifesto, gerando a peça linear genérica da versão experimental. Ele também recusa conflitos de GUID.

## Reprodução e limites

```sh
cargo test --locked -p prumo-domain --test pru018_reimport
```

As contraprovas cobrem preservação de origem e geometria já promovida, mudanças de GUID entre revisões, conflito entre arquivos, SHA anterior incorreto, duplicidade de candidatos no manifesto, compatibilidade de estado sem histórico, coordenadas em notação exponencial, promoção editável e recusa de tipo ou hipótese não apoiados.

Continuam pendentes a interpretação dos bytes IFC2x3, IFC4 e IFC4.3 além do perfil experimental existente, unidades e transformação por georreferenciamento do arquivo, preservação nominal das entidades não extraídas de arquivos reais e a verificação com três geradores independentes. A representação declarada não certifica schema, geometria, conectividade, propriedades ou análise estrutural.
