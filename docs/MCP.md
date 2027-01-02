# MCP e operação do Prumo por agentes

**Estado:** servidor Rust implementado com transporte local stdio, cliente real e projeto persistente. **Data da referência:** 19/11/2026. A seção seguinte descreve o catálogo desta branch, incluindo as PRU-011 a PRU-015; as entregas seguintes ampliam o mesmo serviço. Os demais requisitos deste documento orientam a evolução sequencial e só estão disponíveis quando anunciados pelo servidor. Evidências de integração e limites constam das entregas de cada issue.

## Catálogo implementado

O processo recebe o arquivo selecionado pelo host em `--project <arquivo.prumo>`. A sessão começa somente para leitura. A opção de lançamento `--allow-write` concede edição nesse mesmo arquivo; nenhuma ferramenta pode trocar o projeto, o ator ou a permissão. O serviço impõe a autorização mesmo quando um cliente chama diretamente uma operação de escrita que não foi anunciada.

```sh
cargo run -p prumo-mcp-server -- --project meu-projeto.prumo
cargo run -p prumo-mcp-server -- --project meu-projeto.prumo --allow-write
```

O catálogo é filtrado pelos escopos e disciplinas concedidos no lançamento e pode ser consultado por `tools/list`. Usa MCP `2026-07-28`, `server/discover`, rmcp `3.10.0` fixado e metadados de versão por requisição. A opção `--protocol 2025-11-25` seleciona o adaptador legado separado, com `initialize` e `notifications/initialized`. O servidor recusa revisões incompatíveis com o perfil escolhido. HTTP permanece desabilitado.

| Ferramentas atuais | Dados e comportamento |
| --- | --- |
| `prumo.project.read` | Projeto completo selecionado pelo host, revisão e identidades |
| `prumo.registry.read`, `prumo.registry.audit` | Catálogo normativo e de capacidades; auditoria de cobertura e pendências |
| `prumo.norms.package` | Pacote candidato, pacote ativo e impacto previsto da migração |
| `prumo.results.gate` | Motivos da liberação ou do bloqueio de uma capacidade |
| `prumo.components.list`, `prumo.components.qualify` | Inventário e bateria fixa de qualificação em processo separado; não calculam o projeto |
| `prumo.model.snapshot` | Snapshot canônico completo de entradas, versão própria, revisão, SHA-256 e fontes; sem argumentos |
| `prumo.results.trace` | Medidas geométricas salvas, bases preservadas, dependências, estados atuais ou obsoletos e causas de invalidação; sem argumentos |
| `prumo.storage.status` | Formato, integridade, revisão, manifesto e candidatos de recuperação, inclusive quando o projeto não abre; sem argumentos e sem gravar arquivos |
| `prumo.project.create`, `prumo.project.rename` | Criação sem substituir arquivo existente e alteração do nome com revisão esperada |
| `prumo.model.add_member`, `prumo.model.add_environment` | Criação rápida de peça com barra analítica vinculada, ou de ambiente |
| `prumo.norms.register`, `prumo.norms.pin`, `prumo.norms.migrate` | Cadastro de metadados públicos, fixação e migração explícita de pacote; nenhuma aprovação é inventada |
| `prumo.model.edit` | Uma das variantes tipadas fechadas de `ModelEdit`, com unidades e referências explícitas |
| `prumo.model.inspect` | Atualiza comprimentos e resumo geométrico vinculados ao snapshot. Exige escrita e revisão esperada |
| `prumo.storage.migrate`, `prumo.storage.backup`, `prumo.storage.recover` | Migração de legado com original preservado, backup verificado e recuperação de candidato selecionado; exigem escrita e identidade atual do diagnóstico |
| `prumo.view.read`, `prumo.view.command` | Navegação e seleção da sessão, mesma identidade em árvore, planta, corte e 3D, sem alterar revisão técnica |
| `prumo.view.export` | Cópia JSON para o visualizador web, ao lado do arquivo escolhido pelo host; exige `model`, sem argumento de caminho |
| `prumo.layout.read`, `prumo.layout.measure`, `prumo.layout.snap` | Eixos, níveis, medidas com unidade e propostas de encaixe sem conexão resistente automática |
| `prumo.framing.inspect` | Material, seções versionadas, linha física/analítica, comprimento, comportamento e fontes da peça paramétrica |
| `prumo.surfaces.preview`, `prumo.surfaces.inspect` | Contornos, aberturas, regiões, bordas, apoios candidatos e quantidades por componente |
| `prumo.mechanics.inspect` | Graus de liberdade por nó, apoios, liberações, molas, vínculos rígidos e mecanismos locais, sem acrescentar rigidez (PRU-016) |
| `prumo.review.inspect` | Revisão guiada por etapas com causa, localização, impacto e alternativas; emissão validada sempre impedida enquanto não houver cálculo (PRU-020) |
| `prumo.patterns.inspect` | Conjuntos repetidos, instâncias, plano de atualização pela base com exceções e modelos de partida com dados não definidos (PRU-019) |
| `prumo.assemblies.preview`, `prumo.assemblies.inspect` | Partes, regiões, apoios e continuidade declarada de paredes, núcleos, escadas e rampas |
| `prumo.ifc.inspect`, `prumo.ifc.diff`, `prumo.ifc.promote_preview` | Conjuntos IFC de referência, diferenças por GUID e prévia de promoção; o arquivo entra como texto (até 56 KiB por MCP), nunca como caminho; importação e promoção pela variante `edit_ifc` de `prumo.model.edit` |

### Vistas e autoria das PRU-011 a PRU-015

As consultas acima exigem leitura completa das disciplinas, pois os relatórios podem referenciar materiais e entidades compartilhadas. `prumo.view.command` muda somente o estado da sessão; continua disponível em leitura. Seleção, ocultação, isolamento, recorte, enquadramento, vista ativa, deslocamento, zoom, rotação e preferências usam `command.action`. `set_view` recebe `plan`, `section` ou `three_d`. Um objeto oculto pode ser localizado por UUID. A reconexão inicia outra sessão de navegação, preservando o projeto.

`prumo.view.export` exige `model` e produz `project_id`, `revision`, `file_name`, `content_sha256` e `snapshot_sha256`. O serviço escolhe um nome derivado do projeto, revisão e conteúdo. Repetir a exportação reutiliza a cópia idêntica; um arquivo com conteúdo diferente é preservado e a operação é recusada. O arquivo principal e sua revisão permanecem intactos.

As mutações paramétricas são variantes de `prumo.model.edit`, também aceitas nos lotes de prévia e aplicação:

| `edit` | Discriminador interno | Operações |
|---|---|---|
| `edit_layout` | `command.operation` | `put_level`, `put_axis`, `put_frame`, `bind_object`, `unbind_object` |
| `edit_framing` | `command.operation` | `put_member`, `create_truss` |
| `edit_surfaces` | `command.action` | `create`, `update`, `set_openings`, `set_supports` |
| `edit_mechanics` | `command.operation` | `put_support`, `put_release`, `put_rigid_link`, `put_offset`, `put_diaphragm`, `put_constraint_equation`, `put_one_way_member`, `put_constitutive_law`, `put_fiber_section`, `put_nonlinear_member`, `put_nonlinear_spring` (PRU-027), `remove` |
| `edit_design_basis` | `command.operation` | `put_action`, `put_group`, `put_rule`, `put_law`, `put_stage_plan`, `put_wind`, `put_seismic`, `put_concrete`, `put_check`, `set_scope`, `remove` (PRU-030 a PRU-050) |
| `edit_review` | `command.operation` | `acknowledge`, `withdraw` |
| `edit_patterns` | `command.operation` | `copy_set`, `copy_level`, `propagate`, `set_exception`, `batch_assign`, `create_starter` |
| `edit_assemblies` | `command.action` | `create`, `update`, `adopt`, `promote`, `set_supports`, `set_continuities` |

Verificações de concreto acrescentadas em `put_check` (`check.kind`), com o mesmo serviço da interface e o resultado por `prumo.design.run` com `request.checks`:

- `concrete_slab` (PRU-046): laje maciça ou balanço, faixas cortadas perpendicularmente a uma direção de armadura, quatro camadas (faces +z e −z, direções x e y da armadura), faixa de borda e reforço de abertura declarados.
- `punching` (PRU-047): pilar (`member_id`, `member_end`) na laje (`surface_id`), perímetros declarados em torno do pilar, capitel ou ábaco, alcance das aberturas, frações do momento, parcelas do concreto e da armadura, fator da biela.
- `cracking` (PRU-048): alvo `members` (barras e seção armada) ou `slab_strip` (faixa da laje com as barras das duas faces), regra de serviço e regra quase permanente, fluência, retração, modelo de abertura, abertura limite e fatores de tensão.
- `wall` (PRU-049): superfície do tipo parede, cortes com as barras verticais (posição ao longo do corte, afastamento do plano médio, bitola), taxa horizontal e altura efetiva; limites de esbeltez, parcela do concreto ao cortante, fator do comprimento, fator da biela, fator da tensão de borda, excentricidade mínima e espaçamento máximo. `cast_in_place_system` verdadeiro deixa a verificação fora do domínio.
- `strut_tie` (PRU-050): plano da região (`frame` com origem, u e v unitários e ortogonais), espessura, contorno e aberturas no plano (arestas que se cruzam e abertura fora do contorno são recusadas), nós (posição, largura de apoio, apoio fixo ou rolete com direção; todo nó pertence a alguma barra), barras (biela com largura e forma prismática ou em garrafa; tirante com área, bitola e ancoragem disponível em cada ponta, ou nula quando outro tirante em linha leva toda a força) e cargas. Cada carga tem `source`: `member_end` (extremidade de barra analítica de fora da região) ou `support` (reação de apoio analítico dentro da região), sobre um nó ou repartida num binário entre dois nós (`couple_node`); a mesma origem não se repete. `region_members` lista as barras analíticas que representam a própria região, que não podem ser usadas como carga. Fatores das bielas e dos nós CCC, CCT e CTT, aderência, ângulo mínimo, `balance_tolerance` (fração da maior carga tolerada nos apoios do modelo) e `minimum_anchorage` (fração do comprimento com fyd, múltiplo da bitola e comprimento absoluto) são declarados.
- `beam_detailing` (PRU-051): linha de vigas em vãos contínuos (barra analítica, contorno no plano da seção e largura da alma de cada vão), posições nomeadas na seção, barras retas ao longo da linha (posição, bitola, início, fim e ganchos; na mesma posição cada barra se sobrepõe só à anterior e à seguinte, sem ficar contida em outra), trechos de estribos sem sobreposição, largura de cada apoio do modelo na linha, modelo de cortante e torção, e coeficientes declarados: aderência, fator e extensão mínima do gancho (em bitolas), fator de transpasse, alcance da região de emendas, fração emendada máxima, espaçamento livre, espaçamento máximo dos estribos, ancoragem mínima no apoio e massa específica do aço. O resultado traz a lista de barras com marcas, comprimento de corte, quantidade e massa, as emendas, os trechos inteiramente ancorados, a seção governante e o desenho da elevação em SVG.
- `column_detailing` (PRU-052): prumada de pilares em trechos verticais contínuos da base para o topo (barra analítica, contorno convexo e comprimento equivalente de cada trecho), posições nomeadas na seção, barras retas medidas da base (podem começar até 5 m abaixo dela, como arranques na fundação; mesma regra de sobreposição da viga), trechos de estribos sem sobreposição (início, fim, bitola, espaçamento, caminho fechado convexo, grampos opcionais e ganchos), nós nas ligações entre trechos ou no topo (obrigatórios quando outra barra do modelo chega ali) (altura abaixo e acima do nó e barras das vigas: direção y ou z, coordenada lateral, altura, bitola, se termina no nó e gancho), e coeficientes declarados: aderência, fator e extensão mínima do gancho, fator de transpasse, espaçamento livre, espaçamento máximo dos estribos e seus fatores do menor lado e da menor bitola, bitola relativa do estribo, distância máxima da barra ao canto do estribo, taxas mínima e máxima, limite de dispensa da esbeltez local, excentricidade mínima (parcela fixa e fator da dimensão) e massa específica do aço. O resultado traz a lista de barras com marcas, os estribos com marcas, a massa total, as emendas, os trechos inteiramente ancorados, as etapas de concretagem (cada trecho e cada nó) com barras colocadas e esperas, a seção governante e as seções em SVG.
- `surface_detailing` (PRU-053): superfícies analisadas com cascas (laje maciça, balanço ou parede; lances de escada como lajes inclinadas) com ângulo da armadura e direção da camada externa; conjuntos de barras (face, direção, bitola, espaçamento, região convexa, papel principal ou reforço de uma abertura e `continues` para o conjunto da superfície vizinha); conjuntos de conectores de punção vinculados a uma verificação de punção (bitola, conectores por linha, linhas, primeira linha, espaçamento radial, altura e ângulo); faixas como na `concrete_slab`, com faixa de borda opcional; e coeficientes declarados: aderência, espaçamento máximo, taxa mínima, x/d máximo, alcance ao lado da abertura, distância máxima da primeira linha de conectores, altura do texto e massa específica do aço. O resultado traz as barras geradas, as marcas (inclusive dobradas) com massa, os conectores posicionados, o relatório de impacto por abertura e camada e um SVG por camada.

Todos os coeficientes são números com referência (norma, edição, item, condição e quem informou). O esquema recusa campos desconhecidos, como um caminho de arquivo.

Ao alterar a composição de um conjunto, use `prumo.assemblies.inspect` para recuperar os IDs atuais. Envie `retained_part_ids` no comando `edit_assemblies.update`, na nova ordem das partes. Use o UUID existente para manter uma parte ou `null` para criar uma nova. Indique apoios e continuidades pelos índices da nova lista. Sem essa correspondência, atualizações ambíguas são recusadas em vez de reatribuir identidades por posição. O formato dos arquivos existentes permanece o mesmo.

Exemplo de argumentos para cadastrar ou revisar um nível. O cliente deve substituir o UUID pelo identificador escolhido e informar a revisão atual:

```json
{
  "expected_revision": 3,
  "edit": {
    "edit": "edit_layout",
    "command": {
      "operation": "put_level",
      "id": "b11694bb-c48b-4ec6-8545-811dbeb1b2db",
      "name": "Pavimento 1",
      "elevation": "3 m + 25 cm"
    }
  }
}
```

Em `edit_framing`, cada ponto declara sua origem: coordenadas, referencial local, posição em eixo, interseção de eixos ou nó. Compartilhar um nó resistente exige nomeá-lo em `connections`. O arco conserva os três pontos, a quantidade de segmentos e o erro máximo da aproximação analítica. Seções por estações conservam todas as dependências de catálogo. Treliças declaram comportamento axial; a geometria não habilita flexão por omissão.

Superfícies e conjuntos usam metros nos campos com sufixo `_m`, dimensões locais para contornos e eixos `u` e `v` explícitos. Aberturas retiram material. Bordas omitidas são livres; uma borda apoiada nomeia o candidato. As prévias não gravam o modelo e retornam a revisão e o snapshot usados. Regiões analíticas candidatas têm identidade própria; alterações entram na invalidação das fontes `physical_geometry` e `analytical_region`. Eixos, níveis e vínculos dimensionais usam a fonte `layout`. Resultados e documentos futuros devem declarar essas fontes e as dependências materiais e de apoio.

### Referências de desenho da PRU-017

| Ferramenta ou `edit` | Entrada | Comportamento |
|---|---|---|
| `edit_references` em `prumo.model.edit` (`command.operation`) | `import`, `set_unit`, `set_paper_scale`, `calibrate`, `place`, `move`, `set_layer_visibility`, `set_checks`, `accept_traces`, `convert`, `remove` | Importa DXF ASCII, PDF, PNG ou JPEG enviado em `content_base64` (sem caminho de arquivo), preserva o original com SHA-256 e altera somente a extensão `prumo.references.v1`; `convert` exige `preview_sha256` vigente e cria peças "modeladas, não calculadas" com origem rastreada |
| `prumo.references.inspect` | `reference_id` ou `null` | Visão geral ou inspeção de uma referência: estado `reference`, `calculable: false`, camadas, escala, histórico de posições, conferências de cotas e entidades em coordenadas do projeto |
| `prumo.references.calibrate_preview` | `reference_id`, `calibration` | Escala por direção, desvio entre direções e avisos acima dos limites fixados, sem gravar |
| `prumo.references.vectorize` | `reference_id`, `options` | Propostas de traços de imagem com confiança e diferença geométrica; `applied: false` sempre |
| `prumo.references.convert_preview` | `reference_id`, `conversion` | Prévia dimensional da conversão em pilares, vigas e lajes, com `preview_sha256` |

O tamanho de uma mensagem MCP é limitado a 64 KiB; por isso, a importação pelo MCP aceita arquivos de até cerca de 46 KiB. A interface lê arquivos de até 1 MiB escolhidos no computador pelo próprio aplicativo. Um traço importado nunca se torna peça sem a conversão explícita.

Todos os objetos de entrada têm schema fechado. Consulte `tools/list` para os campos completos, limites e variantes; o domínio Rust repete as validações de geometria, unidades, identidade e autorização. Cálculo estrutural, reconstrução de malha definitiva, verificação de punção e emissão técnica permanecem indisponíveis.

### Escopos, disciplinas e recursos

O host pode conceder `read`, `model`, `calculation` e `documents` por `--scopes`. As operações exigem leitura; `--scopes none` concede nenhum acesso. `--allow-write` mantém a compatibilidade e equivale a `--scopes read,model`. A opção de escrita não autoriza cálculo nem emissão. Os respectivos escopos não tornam uma capacidade futura disponível.

```sh
prumo-mcp --project meu-projeto.prumo --scopes read,model --disciplines structure
prumo-mcp --project meu-projeto.prumo --scopes read --project-id UUID_DO_PROJETO
prumo-mcp --project meu-projeto.prumo --protocol 2025-11-25
```

O UUID opcional é escolhido pelo host. O serviço também fixa a identidade do projeto na primeira leitura e recusa outro projeto colocado no mesmo caminho durante a sessão. O ator é `mcp-local` por padrão, ou o valor de `--actor` informado no lançamento. Nenhuma ferramenta recebe caminho, ator, escopo ou disciplina de autorização como argumento. Dados importados, nomes, metadados e extensões não concedem permissões.

`prumo.access.read` mostra a concessão ativa. `prumo.model.query` retorna somente peças, redes, portas e conexões autorizadas, com UUID do projeto, revisão e coordenadas em metros. Essa representação não é um arquivo completo de projeto: omite histórico, catálogo, identidades de origem e extensões genéricas para evitar referências a outras disciplinas. Uma concessão parcial pode editar as entidades permitidas, mas não alterar configurações globais, materiais compartilhados, normas ou arquivos. Consultas completas e transações que exibem histórico global exigem todas as disciplinas.

| Recurso | Conteúdo | Exigência |
| --- | --- | --- |
| `prumo://project/{UUID}/model` | Mesmo modelo filtrado de `prumo.model.query` | Leitura nas disciplinas concedidas |
| `prumo://project/{UUID}/snapshot` | Entradas canônicas, fontes e SHA-256 | Leitura de todas as disciplinas |
| `prumo://project/{UUID}/results` | Revisão, medidas em metros, dependências e invalidações | Leitura de todas as disciplinas |

`resources/list` anuncia somente recursos autorizados e `resources/read` verifica novamente a identidade. URI de outro projeto, URI de arquivo, caminho arbitrário ou recurso não anunciado não oferece acesso. No perfil moderno, consultas e recursos têm `ttlMs: 0` e `cacheScope: "private"`; o adaptador legado não mistura esses campos com seu formato de resposta.

### Prévia, aplicação e histórico de lotes

| Ferramenta | Entrada | Comportamento |
| --- | --- | --- |
| `prumo.model.preview_change` | `project_id`, `expected_revision`, `idempotency_key`, `operations`; `preconditions` opcional | Valida e prepara um lote sem alterar a revisão do modelo; retorna efeitos, invalidações e `plan_sha256` |
| `prumo.model.apply_change` | `plan_sha256` | Aplica exatamente o plano preparado, com os mesmos identificadores e base |
| `prumo.model.history` | Nenhuma | Recibos auditados e comando atualmente disponível para desfazer/refazer |
| `prumo.model.undo`, `prumo.model.redo` | `project_id`, `expected_revision`, `idempotency_key`, `target_command_id` | Nova transação compensatória, preservando autoria, identidade e histórico |

Cada operação do lote usa o discriminador `operation` do contrato Rust `Command`, com `expected_revision` igual à revisão base. `edit_model` contém a variante tipada `edit` já usada pela edição imediata. Criação de projeto fica fora do lote. Pré-condições identificam uma fonte por `kind` e `id`; `sha256: null` exige sua ausência. Os schemas recusam campos extras e limitam o número de operações.

Reenviar o mesmo plano ou comando idempotente recupera seu recibo, sem duplicar efeitos. Uma chave reutilizada com conteúdo diferente é recusada. O recibo conserva a revisão original; a resposta também traz o projeto atual, para que um reenvio não substitua na tela trabalho posterior. Revisão antiga, pré-condição alterada ou permissão insuficiente não produz gravação parcial. Desfazer/refazer conserva o histórico e não transforma resultados obsoletos em evidência atual.

### Arquivo, migração e recuperação

`prumo.storage.status` retorna o objeto `storage`, com estado, formato, identidade e revisão do projeto quando legíveis, hash do arquivo principal, resumo do manifesto, candidatos e diagnósticos. A consulta funciona para arquivo ausente, legado, corrompido ou de versão futura. Ela não cria banco de trabalho, autosave, backup ou qualquer arquivo auxiliar. A operação continua vinculada ao único caminho escolhido pelo host no lançamento.

O estado e o formato têm funções distintas. `format` descreve o arquivo principal; `state` resume também as fontes de recuperação. Por isso, um principal ausente ou legível pode apresentar `state: "unsupported"` se uma cópia ou o banco de trabalho tiver versão futura. Nesse caso, o serviço preserva o conteúdo e bloqueia escrita. `recovery_available` também pode indicar um banco de trabalho com revisão mais recente que o principal publicado. O cliente deve apresentar o diagnóstico e as opções anunciadas, sem supor que um arquivo legível é a revisão mais recente.

| Ferramenta | Argumentos obrigatórios | Efeito |
| --- | --- | --- |
| `prumo.storage.status` | Nenhum | Diagnóstico e candidatos com `id`, tipo, nome, projeto, revisão, SHA-256 e `recoverable` |
| `prumo.storage.migrate` | `expected_revision`, `inspection_sha256`, `confirm` | Com `confirm: true`, publica o pacote nativo e preserva os bytes do legado |
| `prumo.storage.backup` | `expected_revision`, `inspection_sha256` | Cria uma cópia verificada da revisão publicada |
| `prumo.storage.recover` | `candidate_id`, `inspection_sha256`, `confirm` | Com `confirm: true`, restaura o candidato permitido e preserva o arquivo substituído |

O `inspection_sha256` retornado pela consulta é uma identidade de 64 caracteres hexadecimais, vinculada ao principal, inclusive sua ausência, e às fontes inspecionadas. O serviço consulta novamente esses dados sob exclusão de escrita antes de executar a ação. Um token antigo produz `storage_conflict`; não autoriza operar sobre um arquivo ou candidato alterado. `candidate_id` é o identificador opaco retornado pela consulta, nunca um caminho. Todos os schemas recusam propriedades extras. A confirmação não concede escrita a uma sessão de leitura.

Em leitura, `can_migrate`, `can_backup`, `can_recover` e `recoverable` permanecem falsos. As cópias ainda podem ser identificadas no diagnóstico. Ao mudar a autorização de lançamento, consulte o estado novamente, pois o contexto de permissão participa do diagnóstico. Uma recuperação incompatível com a identidade conhecida do projeto é recusada. Versões futuras no principal ou nas fontes conhecidas bloqueiam a substituição por uma versão antiga.

As três mutações retornam `project`, `storage`, `changed`, `message` e `calculation_available: false`. Os códigos de negócio incluem `storage_conflict`, `recovery_required`, `invalid_storage` e `unsupported_storage`, além dos erros de permissão, entrada e revisão. A recusa não vira sucesso textual. Quando uma gravação interrompida deixa uma revisão pendente recuperável, o diagnóstico orienta a escolha explícita antes de outra edição.

Criação e edições válidas usam o banco transacional e publicam o pacote `.prumo`, com autosave e cópia anterior quando aplicáveis. A leitura de JSON legado não o modifica. A primeira edição válida também pode migrá-lo automaticamente, preservando o original, sem exigir que o cliente faça uma migração manual prévia. A migração explícita acima oferece o mesmo serviço para quem deseja conferir essa mudança antes de editar. Evidências dos fluxos reais por interface e processo MCP estão em [PRU-005-ui-mcp.md](evidencias/PRU-005-ui-mcp.md).

### Edição física, analítica e de redes

`prumo.model.edit` recebe `expected_revision` e `edit`. O segundo campo contém um objeto com discriminador também chamado `edit`. O schema usa `oneOf`, enumera todas as variantes e recusa propriedades extras em cada objeto. A desserialização e as regras finais pertencem ao domínio Rust compartilhado com a interface.

Exemplo de argumentos para criar um objeto somente visual:

```json
{
  "expected_revision": 1,
  "edit": {
    "edit": "add_physical",
    "name": "Referência visual",
    "discipline": "structure",
    "role": "visual_only",
    "start": { "values": [0, 0, 0], "unit": "metre" },
    "end": { "values": [400, 0, 0], "unit": "centimetre" },
    "material_id": null,
    "environment_id": null
  }
}
```

A criação acima não cria barra analítica nem libera dimensionamento. Nós, barras e vínculos são operações próprias. Um objeto pode se relacionar com várias barras e uma barra com vários objetos. Portas precisam ser atribuídas a uma rede ou circuito e conectadas explicitamente; proximidade ou interseção gráfica não cria conexão.

Força aceita `newton` ou `kilonewton`. Momento aceita `newton_metre` ou `kilonewton_metre`. Enviar `newton` no campo de momento é erro de entrada. Coordenadas aceitam `metre`, `centimetre` e `millimetre`; o armazenamento usa tipos em SI. Os campos `origin_world_m`, `map_origin_m` e `rotation_radians` declaram SI no próprio nome. A origem de engenharia e o georreferenciamento são separados.

Uma mutação válida retorna o projeto e a nova revisão. Edições sem permissão, revisão desatualizada, grandeza inválida ou referência órfã não alteram o arquivo. Os códigos de negócio atuais incluem `permission_denied`, `revision_conflict` e `invalid_input`; falhas no formato dos argumentos usam erro JSON-RPC `-32602`. Uma chamada repetida com a revisão anterior falha por conflito, evitando uma segunda alteração. Para lotes com chave durável de idempotência, prévia e aplicação exata por hash, use o contrato de transações abaixo. As operações imediatas preservam seu contrato de revisão esperada.

`prumo.model.inspect` mede a geometria efetiva e salva suas dependências. Seus registros mantêm `engineering_release: false`, e as respostas continuam declarando `calculation_available: false`. Uma alteração relevante conserva os valores históricos, marca os registros afetados como obsoletos e registra revisão, ator, fontes alteradas e resultados dependentes. O mapa completo entre variantes, controles da interface e ensaios está em [PRU-004-ui-mcp.md](evidencias/PRU-004-ui-mcp.md).

As mensagens de entrada permanecem limitadas a 64 KiB. Antes da desserialização do SDK, a guarda compartilhada recusa chaves de objeto no namespace interno `$serde_json::private::`, inclusive quando escritas com escapes Unicode. Isso impede que a biblioteca interprete um objeto como se fosse um número. O SDK responde erro JSON-RPC `-32600` com ID nulo, o motivo fica em stderr e a próxima linha pode ser processada. O mesmo texto como valor de uma string continua permitido. Erros de sintaxe seguem intactos ao SDK; o transporte rmcp 3.10.0 descarta a linha malformada sem resposta e continua na seguinte. Uma linha excessiva é descartada até a próxima quebra de linha, sem crescer o buffer indefinidamente.

Somente protocolo sai em stdout. Os testes usam o SDK oficial em processo filho e um cliente independente de JSON/stdio, além de criar pela interface, modificar por MCP e reabrir o mesmo projeto. Referências: [PRU-001](evidencias/PRU-001-mcp.md), [PRU-002](evidencias/PRU-002-cobertura.md), [PRU-003](evidencias/PRU-003.md) e [PRU-005](evidencias/PRU-005-ui-mcp.md).

### Geometria, verificação e catálogos

| Ferramenta | Escopo | Retorno e efeito |
|---|---|---|
| `prumo.geometry.audit` | leitura | Diagnósticos geométricos por filtro, revisão, snapshot e tolerâncias, sem alteração |
| `prumo.geometry.face` | leitura | Área, normal, validade e problemas de uma face fornecida em metros |
| `prumo.geometry.preview` | modelagem | Plano de correções, hash, dimensões antes/depois e conexões explícitas propostas |
| `prumo.verification.protocols` | leitura | Casos e tolerâncias registrados antes de executar |
| `prumo.verification.run` | cálculo | Bateria analítica e relatório com identidade SHA, commit, build, plataforma e dependências |
| `prumo.catalogue.read` | leitura | Entradas atuais e histórico do catálogo, com revisão e snapshot do projeto |
| `prumo.catalogue.material` | leitura | Estado único do material nas condições declaradas, fonte e valores preservados |
| `prumo.catalogue.section` | cálculo | Área, centroide, inércias e torção da seção, método e estado de convergência |
| `prumo.analysis.run` | cálculo | Análise estática linear de pórticos, treliças e cascas da revisão informada, num processo isolado; opções de malha das superfícies (`surfaces`: tamanho, nível de refinamento, fator local, gradação, formulação, fator de giro, `support_connection` `node` ou `section`); vínculos rígidos, equações de vínculo e diafragmas do modelo por eliminação exata, com conflitos localizados por nó, grau e vínculo antes do cálculo; limites do critério de diafragma rígido (`diaphragm_max_deformation_ratio`, `diaphragm_max_opening_ratio`) e subsistemas condensados (`substructures`); ações transferidas pelos elementos (`loads`: peso próprio pela densidade do material, cargas de área, linha, ponto e parede na posição real, lajes por área tributária e ações rastreadas isoladamente), com recusa localizada de carga sobre abertura, fora do contorno, em superfície não analítica ou fora da barra, e livro de balanço (`load_balance`) com fechamento por caso, origem e pavimento (PRU-025); recusas localizadas, deslocamentos, reações, esforços, resultantes de casca, qualidade de malha, pontos singulares, forças nos vínculos, energia, relatório de diafragmas (centros, critério, distorção no plano), equilíbrio, condicionamento e hash; segunda ordem opcional (`second_order`: formulação `first_order`, `p_delta` ou `corotational`, subelementos, incrementos, critérios com teto publicado no esquema (força até 1e-6, deslocamento e energia até 1e-3), flambagem linear, imperfeições com origem obrigatória) e hipóteses de tirante, escora ou cabo por barra (`member_states`, com justificativa), com relatório de caminho de carga, conjunto ativo, modos e amplificação; `not_converged` e `unstable` não trazem resultados; com `loads`, rastreio recusado (`load_trace_requires_linear_analysis`) e livro de balanço `not_available`; análise modal opcional (`modal`: modos até 100, matriz `consistent` ou `lumped`, subelementos, iterações, massa própria pelo mesmo peso próprio da PRU-025, massas nodais e ações como massa com natureza, fator e origem obrigatória, critério de participação com origem, só nas translações X, Y e Z; recusas de contagem dupla da massa própria e de qualquer análise não linear junto, `modal_nonlinear_analysis_present`), com modos normalizados pela massa (frequência, período, unidades e normalização em cada modo), multiplicidade, participação, livro-razão de massa e conferência de Sturm; estados modais bloqueados não trazem valores. Com escopo de modelo registra o resumo no grafo de dependências, sem alterar o modelo (PRU-021/022/023/024/025/026/028) |
| `prumo.analysis.mesh_study` | cálculo | Estudo de convergência com três malhas aninhadas: ordem observada, Richardson e GCI por grandeza, estados convergido, não convergido ou singular, critérios registrados antes. Registra a malha mais fina; picos singulares nunca liberados (PRU-023) |
| `prumo.analysis.mesh_study_last` | cálculo | Último estudo de malha da sessão e se ainda corresponde ao modelo atual (PRU-023) |
| `prumo.analysis.nonlinear_run` | cálculo | Análise não linear física da revisão informada num processo isolado: barras por fibras e molas com as leis declaradas no projeto, trajetórias com etapas de carga ou de deslocamento (`options.paths`), estudos momento-curvatura (`options.section_studies`, tolerância até 1e-6) e critérios fixados antes (`options.controls`: `force_tolerance` até 1e-6, `displacement_tolerance` e `energy_tolerance` até 1e-3, os tetos comuns da PRU-026, no esquema e no servidor). Limites de trajetórias, etapas, ações por etapa, incrementos e pontos de estudo conferidos no servidor antes de traduzir; `options.base.second_order` é recusado (`combined_nonlinearity_not_qualified`). Retorna o relatório comum `result.nonlinear` com as leis com origem, histórico de passos, estados por ponto de integração, dependência de trajetória e diagnósticos em `result.nonlinear.physical`; não convergência, instabilidade, mecanismo e estado fora do domínio nunca são aprovados e não trazem valores. Com escopo de modelo registra o resumo `PhysicalNonlinearAnalysis` (PRU-027) |
| `prumo.analysis.nonlinear_last` | cálculo | Último resultado não linear da sessão e se ainda corresponde ao modelo, às leis e seções de fibras usadas, às molas, aos apoios e às ações atuais (PRU-027) |
| `prumo.design.inspect` | leitura | Bases de cálculo gravadas e o que ainda impede a análise (PRU-031) |
| `prumo.design.wind` | cálculo | Pressões, resultantes e forças por pavimento de um vento, sem calcular a estrutura (PRU-033) |
| `prumo.design.run` | cálculo | Um pedido sobre as bases: `combinations`, `stages`, `gust`, `tunnel`, `seismic` ou `checks`. Recusas com código e sem resultado parcial (PRU-030 a PRU-045) |
| `prumo.results.explore` | cálculo | Diagramas, deformada, isovalores, reações, corte, extremo, verificações e explicações do último resultado da sessão, sem recalcular (PRU-040) |
| `prumo.design.last` | cálculo | Último resultado de um tipo de pedido na sessão e se ainda é atual |
| `prumo.analysis.last` | cálculo | Último resultado da sessão e se ainda corresponde ao modelo, material, seções, apoios e ações atuais |
| `prumo.analysis.load_balance` | cálculo | Livro de balanço do último cálculo da sessão: aplicado por caso, origem e pavimento, reações, fechamento global e por pavimento (tolerância 1e-6 fixada antes), forças trocadas por componente com vizinhos, apoios e vínculos, parcela de cada apoio e caminho das ações rastreadas; indica se ainda corresponde ao modelo. Não libera dimensionamento (PRU-025) |

Essas operações exigem concessão para todas as disciplinas, pois retornam entradas ou evidências comuns ao projeto. O escopo `calculation` habilita os ensaios, as propriedades e a análise linear em qualificação; ele não libera dimensionamento nem emissão técnica. `prumo.analysis.run` e `prumo.analysis.mesh_study` não recebem caminho de executável nem de arquivo, e o objeto `loads` recusa campos desconhecidos: o motor é escolhido pelo hospedeiro. Limites de `loads`, os mesmos do serviço: identificadores de ação e de caso com até 64 caracteres; identificadores rastreados com até 128 caracteres em `[A-Za-z0-9_.:-]` (cobrem `peso_proprio:<uuid>` e `deducao:<uuid>:<uuid>`); até 1 000 superfícies tributárias, sem repetição; até 2 000 ações, 16 rastreios, 64 casos e 512 vértices por região. O trabalho de recorte estimado acima de 5·10⁷ operações é recusado antes de executar (`load_work_exceeded`).

`geometry.audit` recebe `filter` opcional com `discipline`, `network_id` e `environment_id`. `geometry.face` recebe `face`, com `vertices_m` e `expected_normal`. `geometry.preview` recebe uma lista `repairs`: `snap_endpoint` declara `object_id`, `endpoint` (`start`/`end`), `target_m` e `reason`; `connect_ports` declara `network_id`, `from_port`, `to_port` e `reason`. Aplicar usa a variante `apply_geometry_repair` de `model.edit`, com `plan_hash` e a mesma lista. Mudanças no projeto, no ator ou na lista invalidam a prévia. Contato visual nunca cria uma ligação.

`catalogue.section` recebe `entry_id`. `catalogue.material` recebe `entry_id` e `conditions`, mapa de grandeza para valor físico. Um valor é representado, por exemplo, por `{"quantity":"absolute_temperature","decimal":"20.000","unit":"degree_celsius","basis":"measured","design_basis":null}`. A representação decimal original e a unidade permanecem no registro; a conversão para SI é explícita. Falta de condição, ambiguidade, unidade incompatível e valor fisicamente impossível são erros.

As novas variantes de `model.edit` incluem `put_catalog_entry`, `assign_catalog_entry` e `clear_catalog_assignment`. A entrada declara identidade, revisão consecutiva, nome, fonte, aplicação, customização opcional e um conteúdo de material, seção ou propriedades. `tools/list` fornece o schema completo. Uma customização usa nova identidade e identifica a versão e o SHA da base. Não se pode substituir silenciosamente uma versão nem associar dois materiais de autoridades distintas à mesma peça.

A torção retorna `j_m4` somente para solução analítica ou convergência demonstrada. Se o cálculo limitado não convergir, o relatório conserva estimativa e diagnóstico, com `j_m4: null`. Esses relatórios de consulta identificam a versão exata da entrada; não são resultados de dimensionamento persistidos. A infraestrutura de dependências exige que um resultado derivado declare as entradas usadas para obter invalidação seletiva.

## 1. Princípios

O servidor MCP próprio será implementado em Rust. O MCP é um adaptador para os mesmos comandos Rust usados pelo usuário, conforme [RUST.md](RUST.md). O agente não altera diretamente banco, arquivos de resultados ou parâmetros internos do solver. Modelagem, cálculo, verificação e documentação são funções determinísticas, com entradas e saídas rastreáveis.

O agente pode propor alternativas, montar um modelo, consultar dados, solicitar cálculos, explicar diagnósticos e preparar documentos dentro da autorização recebida. O cálculo não é executado por geração de texto. Uma explicação deve apontar o resultado, a hipótese, a verificação e a versão correspondentes.

Autorização de edição não implica autorização de transmissão a qualquer provedor. Leitura, edição, análise, exportação e emissão são capacidades distintas e restritas ao projeto. Operações reversíveis previamente autorizadas podem continuar sem confirmação repetitiva; a autorização e seu limite permanecem auditáveis.

## 2. Revisões de protocolo e transportes

A referência pública atual consultada é **MCP 2026-07-28**. Ela usa versão e capacidades por requisição e exige `server/discover`. O fluxo de inicialização de **2025-11-25** pertence ao adaptador legado. A implementação fixa versões suportadas, registra as respectivas dependências e testa cada caminho; não deve combinar regras incompatíveis dos dois perfis. [Versionamento oficial](https://modelcontextprotocol.io/specification/2026-07-28/basic/versioning.md).

| Perfil | Comportamento que a implementação deve respeitar |
| --- | --- |
| 2026-07-28 | Descoberta, metadados e capacidades por requisição; rejeição explícita de versão não suportada |
| 2025-11-25, quando declarado | Inicialização e negociação legadas, com testes próprios |
| Extensões | Uso apenas quando ambas as partes as suportarem; fallback documentado ou erro explicativo |

**Transporte local inicial:** stdio. Mensagens de protocolo em stdout e logs em stderr; nenhuma mensagem humana misturada ao canal. O processo respeita fechamento de entrada e cancelamento. [Especificação stdio](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio.md).

**HTTP:** somente disponibilizar após implementação e testes específicos. Na revisão moderna o endpoint utiliza POST, sem sessão de protocolo nem endpoint GET de fluxo. Validar origem e autenticação; quando local, restringir a interface de rede autorizada. Requisições devem conter os metadados e cabeçalhos exigidos pela revisão. [Streamable HTTP](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http).

A presença do SDK não basta para afirmar compatibilidade. Testar com versões fixas de pelo menos dois clientes independentes que implementem o perfil anunciado. O [SDK Rust oficial rmcp](https://github.com/modelcontextprotocol/rust-sdk) é o candidato prioritário para o servidor próprio. Fixar versão/commit, features e revisão de protocolo; a declaração de main não qualifica automaticamente uma release. SDKs de outras linguagens podem servir a clientes externos de interoperabilidade. [IfcMCP](https://docs.ifcopenshell.org/ifcmcp.html) permanece candidato externo para funções IFC delimitadas, sem substituir os comandos Rust ou permitir mutações irrestritas. Aplicam-se [REUSO.md](REUSO.md) e [fontes-rust.json](fontes-rust.json).

## 3. Contratos de domínio

Todo payload tem schema versionado. Grandezas incluem unidade, números devem ser finitos, listas têm limites e campos desconhecidos são rejeitados quando não previstos. Textos externos não são instruções de execução.

### Contexto de um comando de mutação

| Campo | Regra |
| --- | --- |
| `project_id` | Identidade do projeto autorizado |
| `base_revision` | Revisão sobre a qual a mudança foi preparada |
| `command_id` | Identidade auditável do comando |
| `idempotency_key` | Identidade de negócio para impedir repetição de efeito |
| `schema_version` | Versão exata do contrato |
| `payload` | Dados tipados para a operação permitida |
| Ator e permissões | Derivados do contexto autenticado; nunca aceitos como autodeclaração do payload |

Chave idempotente é vinculada ao ator, projeto, operação e hash do payload. Reenvio idêntico retorna a execução original; reutilização com conteúdo diferente falha. O identificador JSON-RPC não substitui essa chave.

### Prévia e aplicação

1. A ferramenta de prévia valida o comando e calcula diferenças, objetos afetados, hipóteses, resultados que ficarão obsoletos e permissões necessárias.
2. A resposta fornece `plan_id`, `plan_hash`, `base_revision`, validade e diagnósticos, sem modificar o projeto.
3. Aplicar exige o plano e o hash correspondentes. Se revisão, autorização, conteúdo ou dependência relevante mudou, o plano é recusado e precisa ser recalculado.
4. O serviço executa transação atômica, grava auditoria e retorna nova revisão. Uma autorização anterior válida pode permitir essa aplicação sem nova interação humana.

Exemplo de payload de aplicação, apenas ilustrativo do contrato:

```json
{
  "project_id": "8de96549-6433-4144-8439-7329a16d8069",
  "base_revision": 12,
  "command_id": "8a491d76-5091-4e90-9742-382715c83574",
  "idempotency_key": "c5d31722-dcfe-4c47-b599-cdf88c025512",
  "schema_version": "1.0",
  "plan_id": "7b404a6f-324b-43a9-96e2-c8a38b4b07b2",
  "plan_hash": "sha256:0000000000000000000000000000000000000000000000000000000000000000"
}
```

Os valores do exemplo não autorizam uma operação real. A validação final de schemas e a nomenclatura pública serão versionadas na implementação, preservando as garantias aqui definidas.

### Resposta de negócio

Retornar estado, revisão, identificadores, dados estruturados com unidades, diagnósticos e referência à auditoria. Resultados de cálculo também incluem snapshot, solver, perfil normativo, critério de convergência e identidade da evidência. O adaptador envolve essa resposta no formato da revisão MCP negociada, incluindo os campos exigidos por ela.

Erros de negócio possuem códigos estáveis, tais como `REVISION_CONFLICT`, `IDEMPOTENCY_CONFLICT`, `INVALID_UNIT`, `FORBIDDEN_OPERATION`, `UNSUPPORTED_CAPABILITY`, `INVALID_MODEL`, `ANALYSIS_NOT_CONVERGED`, `STALE_RESULTS` e `ISSUE_BLOCKED`. Eles não devem ser confundidos com os códigos JSON-RPC de protocolo. A resposta identifica elementos e correção possível, sem transformar falha em sucesso textual.

## 4. Catálogo funcional inicial

As ferramentas abaixo são requisitos; somente ferramentas efetivamente implementadas e autorizadas serão anunciadas. Seus nomes finais podem ser ajustados por versão de contrato, com migração explícita.

| Grupo de ferramentas | Entradas essenciais | Saída e restrição |
| --- | --- | --- |
| `prumo.project.create`, `prumo.project.read` | Dados mínimos do projeto ou identidade autorizada | Projeto, revisão e perfil; criação é idempotente |
| `prumo.model.query` | Projeto, revisão, seleção limitada, propriedades | Objetos e unidades; paginação e limites de volume |
| `prumo.model.preview_change` | Contexto, comando permitido e payload | Plano, diferenças, hipóteses e invalidações, sem mutação |
| `prumo.model.apply_change` | Projeto, revisão, plano, hash e chave idempotente | Nova revisão e auditoria; aplica exatamente a prévia |
| `prumo.model.undo` | Revisão e comando reversível | Comando compensatório auditado; não apaga histórico |
| `prumo.model.validate` | Projeto, revisão e conjunto de verificações | Diagnósticos de geometria, topologia, dados e aplicabilidade |
| `prumo.analysis.submit` | Snapshot, perfil de análise e chave idempotente | Identidade durável de job, estado e dados de acompanhamento |
| `prumo.analysis.status`, `prumo.analysis.cancel` | Job autorizado | Estado ou intenção de cancelamento; conclusão exige confirmação do worker |
| `prumo.results.query` | Job, snapshot e grandezas selecionadas | Valores com unidade, estado, versão e origem |
| `prumo.design.check` | Snapshot, resultados compatíveis e regras implementadas | Verificações e limites, com itens não cobertos explicitados |
| `prumo.exchange.preview_import` | Identificador controlado de arquivo e perfil | Mapeamentos, perda de informação e proposta de importação |
| `prumo.exchange.export` | Revisão, formato e perfil declarado | Arquivo em destino autorizado e relatório de intercâmbio |
| `prumo.documents.preview` | Conjunto coerente de modelo, resultados e template | Prévia identificada, sem declaração de emissão |
| `prumo.documents.issue` | Conjunto exato, revisão, aprovação válida e responsável | Emissão auditada ou bloqueio com motivo |

Não há ferramenta genérica para shell, execução Python arbitrária, SQL, chamada de função por caminho livre ou gravação em caminho escolhido pelo modelo. Arquivos são identificadores obtidos por seleção autorizada e resolvidos pelo serviço. Um conector técnico de reuso pode operar internamente, mas não contorna o contrato de domínio.

## 5. Jobs, reconexão e resultados

Jobs persistem estado antes de responder à submissão. Devem registrar snapshot, limites, motor, parâmetros e estado terminal. O mesmo envio repetido não cria cálculo duplicado. Progresso informa estágio e quantidade mensurável quando disponível, sem percentuais fictícios.

A extensão oficial **Tasks** pode carregar acompanhamento durável se suportada por ambas as partes. O fallback permanece no contrato de aplicação: submissão retorna `job_id` e consulta usa esse identificador. [Extensão Tasks](https://modelcontextprotocol.io/extensions/tasks/overview).

Perda de conexão não significa conclusão. Cancelamento pode ser cooperativo e precisa ser confirmado; resultado intermediário nunca assume status aprovado. Reinício do worker exige recuperação ou falha explícita. Após uma alteração no projeto, um job pode terminar para seu snapshot antigo, mas a interface e o MCP devem indicar a obsolescência.

Consultas de resultado retornam recortes e referências a arquivos, evitando exposição desnecessária de todo o projeto. Uma explicação do agente deve citar identidades reais de elementos, casos, combinações e verificações. Não inferir aprovação pela ausência de mensagens de erro em texto.

## 6. Segurança e autorizações

Perfis mínimos: consulta; edição; cálculo; preparação de documentos; exportação; emissão técnica. A autorização verifica o projeto e a operação em cada chamada, mesmo quando a ferramenta está visível ao cliente. Recursos, logs e caches não podem misturar projetos ou organizações.

Para HTTP, implementar os requisitos aplicáveis de autorização, audiência do token, armazenamento de credenciais e proteção do fluxo. Token recebido do cliente não deve ser repassado como credencial de outro serviço. [Segurança de autorização MCP](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization/security-considerations).

Aplicar ainda:

- Tratamento de IFC, BCF, PDFs, nomes de objetos e comentários como conteúdo não confiável.
- Restrição de arquivos e prevenção de acesso fora das raízes autorizadas.
- Limites de tamanho, tempo, quantidade, expansão de arquivos e custo computacional.
- Supressão ou mascaramento de dados sensíveis nos logs, excluindo segredos e minimizando conteúdo do projeto.
- Validação de tipo, enumeração, unidade, relações e valores antes de executar comandos.
- Autorização explícita do destino antes de enviar projeto a provedor externo.
- Testes de isolamento e de revogação, inclusive durante job e reconexão.

Um conteúdo importado não pode conceder permissão, ordenar envio de arquivos, alterar a política do projeto ou aprovar uma emissão. As credenciais de assinatura do responsável não ficam disponíveis ao agente.

## 7. Emissão técnica

Preparar documento, exportar prévia e emitir conjunto técnico são estados diferentes. A emissão exige identificação do responsável e aprovação autorizada do conjunto exato, ligado à revisão e aos hashes de resultados/documentos. Se esses dados mudarem, a aprovação anterior não se aplica ao novo conjunto.

A ferramenta recusa emissão com resultados obsoletos, análise incompleta, erro impeditivo, capacidade não validada para aquele domínio ou falta de aprovação exigida. Os critérios técnicos são definidos em [VALIDACAO.md](VALIDACAO.md); o mecanismo MCP não redefine esses critérios.

## 8. Aceitação da primeira operação e evolução

A issue #1 deve entregar servidor e interface próprios em Rust e demonstrar criação de projeto BIM real, objeto tipado mínimo, salvamento, reabertura e consulta, por interface e MCP. Reexecutar o mesmo comando nas duas superfícies deve produzir estado equivalente. Uma entrada inválida deve gerar diagnóstico sem corromper o projeto. Não usar cálculo ou objeto fictício para declarar conclusão.

Novas famílias de engenharia acrescentam ferramentas ou comandos ao contrato comum, com casos de equivalência. Gate de lançamento: versões e clientes declarados testados; zero mutação fora do escopo; nenhuma emissão obsoleta; recuperação de retries; isolamento de projetos; diagnósticos úteis; documentação de instalação que corresponda ao pacote distribuído.

Fontes e data de consulta: [fontes-arquitetura.json](fontes-arquitetura.json). Diretrizes de interação: [UX.md](UX.md).

## Ampliação para todas as instalações

O contrato de comandos cobre redes e ambientes além da estrutura. Consultar, lançar, conectar, desconectar, recalcular, explicar falhas, detalhar, extrair quantidades e preparar entregas são operações do mesmo serviço da interface. Ferramentas podem ser agrupadas por domínio para descoberta, preservando esquema, escopo e permissões comuns.

Operações em lote retornam uma prévia das conexões, escolhas de catálogo, conflitos, alterações de cálculo e documentos invalidados. A aprovação reutilizável respeita o escopo autorizado. Comandos carregam revisão esperada e chave de idempotência; repetição não duplica tubulações, fios, equipamentos ou documentos. A seleção de peça nunca aceita texto de catálogo como autorização para agir fora do projeto.

Os testes incluem um cliente real por família de operações, troca UI/MCP no mesmo projeto, falhas no meio de alterações, mudanças concorrentes e resultados que terminam depois de nova revisão. A issue 112 cobre o incremento estrutural; a completude ampliada é conferida nas etapas 227 a 250. Nenhuma operação relevante criada após a 112 fica dispensada de interface e MCP equivalentes.

O agente pode propor otimização de rotas, diâmetros, seções e equipamentos. Os resultados vêm dos motores determinísticos e de regras qualificadas, com restrições e objetivos explícitos. Uma explicação generativa não pode substituir diagnóstico, resultado numérico ou revisão técnica.
