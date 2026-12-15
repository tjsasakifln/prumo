# Análise estática linear e de segunda ordem (PRU-021 a PRU-026)

Este documento descreve o contrato do motor `prumo-solver`, a convenção de sinais e os limites do que está implementado. A análise está **em qualificação**: não dimensiona, não verifica normas, não libera emissão e todo resultado traz `engineering_release: false`.

## Arquitetura

1. `prumo-app::analysis::translate` lê o projeto numa revisão e produz o `AnalysisInput` em SI, com nós e barras identificados pelo UUID do domínio. A tradução recusa, com código e entidades, o que o motor linear não representa (lista abaixo). Nada é aproximado por rigidez elevada.
2. O cliente `prumo_solver::process::run_worker` envia o pedido ao executável `prumo-solver-worker` por stdin/stdout, com limites de tamanho de mensagem e de entidades, prazo, cancelamento por encerramento do processo e conferência da resposta (protocolo, identificador do pedido, hash da entrada, unidades, motor, configuração e coerência entre estado e casos). Worker morto, mudo, com saída inválida ou acima do limite gera erro e nenhum resultado.
3. Com escopo de modelo, o resumo (`InspectionPayload::LinearAnalysis`) é registrado no grafo de dependências numa nova revisão sem efeitos no modelo, ligado às fontes usadas: pertença, coordenadas, nós, barras, objetos físicos (enquadramento), materiais, entradas de catálogo, hipóteses mecânicas e ações. Qualquer alteração dessas fontes torna o registro obsoleto. Revisão alterada durante o cálculo gera conflito e nada é gravado. O resultado completo fica no serviço da sessão (`last_linear_analysis`); persistir resultados completos é escopo posterior.

Interface (painel "Análise linear", botões "Executar análise linear" e "Estudo de malha"), CLI do serviço e MCP (`prumo.analysis.run`, `prumo.analysis.last`, `prumo.analysis.mesh_study`, `prumo.analysis.mesh_study_last`) usam o mesmo `ProjectService::run_linear_analysis` e `ProjectService::run_mesh_study`.

## Método

- Rigidez direta, pórtico espacial de 12 graus por barra. Euler-Bernoulli ou Timoshenko (φ = 12EI/(G·As·L²)); treliça só com rigidez axial; torção uniforme de Saint-Venant (T = G·J·θ').
- Liberações e molas de extremidade por condensação estática; extremidade com mecanismo interno é recusada (`member_mechanism`).
- Offsets rígidos por transformação cinemática T = [[I, −[o]×], [0, I]].
- Cargas de vão (distribuída linear, pontual, deformação imposta e térmica) por forças de engastamento perfeito obtidas por flexibilidade com integração de Gauss de 4 pontos por trecho, com quebra nas cargas pontuais.
- Seção variável discretizada em subelementos prismáticos declarados (estudo de convergência registrado em `docs/evidencias/PRU-022.md`).
- Graus de liberdade ativados por grupo (translações, rotações) conforme o acoplamento dos elementos e molas; grupos sem rigidez são eliminados com diagnóstico, e carga ou recalque em grau inativo é recusado.
- Ordenação Cuthill-McKee reverso (vértice pseudoperiférico), fatoração LDLᵀ em perfil (skyline) sem pivotamento.
- Pivô d ≤ 1e-13·K_jj declara singularidade; o modo de mecanismo x = L⁻ᵀeⱼ é devolvido por nó e grau (até 12 modos).
- Condicionamento: estimativa de Hager-Higham da norma da inversa da matriz escalada pela diagonal (invariante à unidade); acima de 1e11 o estado é `ill_conditioned`.
- Resíduo relativo em norma do máximo, na forma de erro regressivo ‖Ku − f‖∞/(‖K‖∞·‖u‖∞ + ‖f‖∞) ≤ 1e-10. Essa medida é mais tolerante que ‖Ku − f‖/‖f‖ quando ‖K‖·‖u‖ ≫ ‖f‖; o equilíbrio global abaixo é a conferência independente.
- Equilíbrio global a partir das cargas de entrada (não das cargas nodais equivalentes) ≤ 1e-8, com momentos em relação ao centro da caixa que envolve os nós (`moment_reference_m`) e braço de referência igual à meia diagonal dessa caixa; assim a conferência não perde sensibilidade em coordenadas projetadas, longe da origem. Falha em qualquer conferência impede `solved`.
- O cliente não aceita a resposta do processo isolado só pelo `passed` declarado: confere versão do motor, nós, barras e reações do resultado e recalcula o equilíbrio global a partir das cargas de entrada e das reações devolvidas (piso absoluto de 1 N e 1 N·m nas escalas, para casos autoequilibrados).
- Subdivisões de seção variável são contadas antes de discretizar: nós internos acima do limite de graus de liberdade são recusados sem alocar a malha, e o cliente soma esses nós ao limite de entidades antes de iniciar o processo.

## Convenção de sinais

- Unidades SI: m, N, N·m, Pa, rad, K. O contrato recusa outro rótulo de unidade.
- Eixos globais: os do referencial de engenharia do projeto. Eixo local x do nó inicial ao final (trecho flexível, após offsets); y local declarado e ortogonalizado; z = x × y.
- Seção do catálogo: x da seção ao longo do y local e y da seção ao longo do z local; portanto Iy = ∫y_s² dA (`ixx`) e Iz = ∫x_s² dA (`iyy`).
- Deslocamentos e reações nos eixos globais. Reação é a força que o apoio exerce sobre a estrutura.
- Esforço na seção x é a ação da parte (x, L] sobre [0, x], nos eixos locais. N > 0 é tração. σ = N/A − Mz·y/Iz + My·z/Iy.
- Gradientes térmicos: κy = α·gz e κz = −α·gy.
- `SignConvention::current()` acompanha cada resultado com estes textos.

## Recusas da tradução

| Código | Motivo |
|---|---|
| `member_without_framing` | Barra sem material e seção do enquadramento; o motor não presume propriedades |
| `invalid_diaphragm_criterion` | Limites do critério de diafragma rígido fora do domínio (razão de deformação positiva; aberturas em [0, 1)) |
| `section_link_axis_not_normal` | Ligação pela seção pedida para barra não perpendicular à superfície |
| `section_link_shape_unsupported` | Ligação pela seção para forma diferente de retângulo ou círculo maciço |
| `section_link_without_member`, `section_link_without_section` | Peça de apoio sem barra no nó ou sem seção |
| `section_link_section_change` | Seção muda no nó de apoio (degrau, trecho variável ou pilar que atravessa a laje com outra seção ou orientação) |
| `section_link_covers_surface` | Seção da barra cobre toda a superfície |
| `section_link_contains_other_support` | Nó de apoio de outra peça dentro da seção |
| `section_link_overlap` | Nó da malha dentro das seções de duas peças (ambas citadas) |
| `too_many_substructures`, `invalid_substructure`, `invalid_justification` | Pedido de análise acima dos limites publicados no esquema MCP (64 subsistemas, nome de 1 a 128 caracteres, 1 a 50 000 nós, justificativa até 2000 caracteres) |
| `surface_kind_requires_equivalent_model` | Laje nervurada, treliçada ou com vazios: exige modelo equivalente declarado |
| `surface_thickness_regions_pending` | Superfície com regiões de espessura própria (capitel, rebaixo) |
| `surface_edge_support_requires_member_split` | Condição de borda sobre viga: exige dividir a viga nos nós da malha |
| `surface_support_without_member_node` | Apoio de superfície que cita um pilar sem nó analítico no ponto; nada é ligado por coincidência |
| `surface_support_outside_material` | Ponto de apoio fora da área material (abertura ou fora do contorno) |
| `surface_mesh_invalid` | Contorno, abertura ou ponto obrigatório inválido para o gerador |
| `invalid_mesh_options` | Nível de refinamento, tamanho, fator local, gradação ou fator de giro fora do domínio |
| `unilateral_requires_pru_026` | Apoio unilateral (contato) |
| `eccentric_member`, `eccentric_section` | Centroide fora da linha analítica; exige offsets explícitos |
| `non_principal_section` | Produto de inércia não nulo (flexão oblíqua acoplada) |
| `torsion_constant_not_converged` | Constante de torção sem convergência |
| `variable_section_on_split_member` | Seção variável repartida em vários trechos analíticos |
| `mechanics_*` | Erros do diagnóstico de hipóteses mecânicas (PRU-016) |

O motor recusa ainda barras só tração, só compressão e cabos (`nonlinear_member_requires_pru_026`), empenamento restringido (`restrained_warping_not_modelled`), Euler-Bernoulli fora do domínio de esbeltez sem justificativa (`formulation_outside_domain`) e Timoshenko sem área de cisalhamento. Áreas de cisalhamento só são fornecidas pela tradução para retângulo (5/6·A) e círculo (0,9·A).

## Cascas (PRU-023)

- Elemento plano de 4 nós e 6 graus por nó: membrana Q4, flexão MITC4 (Reissner-Mindlin) e giro no plano por penalidade γ = α·G·t, α declarado (`shell_drilling_factor`, padrão 1, recomendação de Hughes e Brezzi) e registrado no resultado. Nós empenados ligados ao plano médio por elos rígidos (movimento rígido sem energia), empenamento aceito até |w|/√A = 0,05. A variante `full_integration_locking_study` existe só nos testes do motor, para mostrar o travamento; o serviço e o MCP a recusam (`locking_study_formulation_refused`).
- Avisos de dependência da penalidade de giro: `drilling_energy_significant` (penalidade acima de 1 % da energia da região), `drilling_dependent_connection` (barra terminando num nó de casca) e `drilling_moment_load` (momento aplicado em torno da normal). Normal declarada a mais de 30° da geometria: `shell_normal_mismatch`.
- Convenção: z local é a normal declarada; nós em ordem anti-horária em torno dela; x local é `local_x` projetado; y = z × x. mx > 0 traciona a face +z; resultantes por unidade de comprimento (N/m, N·m/m), nos eixos locais do elemento e, suavizadas, no referencial nodal.
- Carga de superfície `shell_traction` (Pa, eixos globais) por integração consistente; o equilíbrio do motor e o do cliente somam essas cargas.
- Diagnósticos de malha antes da solução, com código e casca: `shell_inverted`, `shell_degenerate`, `shell_invalid_jacobian`, `shell_distorted`, `shell_warped`, `shell_aspect_ratio`, `shell_high_aspect_ratio`, `shell_angle`, `shell_orientation_inconsistent`, `shell_nonmanifold_edge`, `shell_thickness_jump`, `thick_shell`, `shell_thickness_outside_domain`, `invalid_shell_thickness`, `invalid_shell_axes`, `shell_repeated_node`, `duplicate_shell`. Depois da solução, `drilling_energy_significant` e `shear_locking_suspected` quando a energia de cisalhamento passa de 25 % da energia de flexão mais cisalhamento numa região delgada (√A/t ≥ 20).
- Recuperação: valores nos pontos de Gauss extrapolados aos vértices e médias nodais ponderadas por área; indicador de recuperação do tipo ZZ por região. Pontos singulares (canto reentrante, apoio pontual, ponta de linha de apoios, ligação pontual com barra, carga pontual; apoio conta só se restringe a direção normal à casca). Raio de exclusão: o valor configurado; o serviço configura 1,5·√(A/N) da malha de base de cada superfície (o maior entre as superfícies), e o mesmo raio é mantido nos três níveis do estudo; sem configuração, o motor usa 1,5 vez a maior aresta adjacente. Cada região informa pico fora e dentro das zonas singulares; `peaks_usable_for_design` é sempre falso.
- Malha do projeto: gerador próprio (`crates/prumo-solver/src/mesh.rs`) com aberturas, pontos obrigatórios nos apoios, refinamento local em cantos reentrantes, apoios e aberturas, controle de qualidade (ângulos, aspecto, jacobiano, área) e refinamento uniforme aninhado. É determinístico: a mesma entrada gera a mesma malha em qualquer processo (conferido entre o processo do servidor MCP e o do teste). Limites: tamanho de pelo menos 0,01 m, fator local de 0,05 a 1, gradação de 0,05 a 10, contagem estimada de elementos antes de alocar (até 60 000 triângulos de base, 400 000 cascas), até 4 000 nós de contorno e 1 000 pontos obrigatórios, cancelamento consultado durante a geração e entre os níveis do estudo.
- Estudo de malha: três malhas aninhadas (níveis n, n+1, n+2), ordem observada, Richardson e GCI com Fs = 1,25. Critérios fixados antes: deslocamento, energia e reação 2 %, momento fora das zonas singulares 5 %, ordem mínima 0,5. Estados `converged`, `not_converged` e `singular`. Sequência divergente (variação entre as malhas finas não menor que entre as grossas, mesmo sinal) e variação desprezível só entre as duas malhas finas nunca são `converged`. O estudo inteiro é `converged` só se todas as grandezas regulares convergirem; o registro no grafo leva o estado `mesh_study_converged` ou `mesh_study_not_converged`.
- O cliente do processo isolado confere a lista de cascas e regiões, valores finitos, a presença do relatório de malha, recusa pico liberado para dimensionamento e refaz, a partir dos deslocamentos devolvidos e da entrada, a recuperação de esforços, as médias nodais, os pontos singulares, os picos, as energias e o indicador de travamento, comparando campo a campo.

## Vínculos, diafragmas e condensação (PRU-024)

- Vínculo rígido (mestre, escravo, graus acoplados), offset por vínculo e equação linear Σ aₖ·uₖ = 0 (primeiro termo dependente) entram por eliminação exata: u = T·q, K* = Tᵀ·K·T, F* = Tᵀ·F. Não há penalidade nem rigidez artificial. Cadeias são achatadas; os graus dependentes são numerados depois dos independentes. Os vínculos são genéricos sobre os seis graus nodais e valem para nós de barras e de cascas.
- Antes da solução, com nó, grau e vínculo: `redundant_constraint` (mesma relação duas vezes), `conflicting_constraints` (grau dependente de dois mestres), `constraint_cycle`, `constraint_conflicts_with_support` (grau dependente apoiado), `constraint_on_rotated_support`, além de `unknown_node`, `duplicate_constraint`, `link_to_itself`, `link_without_dof`, `invalid_equation`, `equation_is_restraint` (todos os demais coeficientes escritos são nulos, o que é apoio), `implicit_restraint` (a relação achatada, depois de substituir as cadeias, se anula: apoio oculto), `constraint_not_rigid` (a relação achatada não acompanha um dos seis movimentos de corpo rígido; o modo é citado), `diaphragm_not_horizontal` (diafragma rígido ou semirrígido com nós fora do plano horizontal do mestre, \|Δz\| > 1e-6 m; também recusado pelo domínio na edição), `empty_diaphragm`, `duplicate_diaphragm_node`, `empty_substructure` e `node_in_two_substructures`. Nada é descartado automaticamente. A memória de K* = Tᵀ·K·T e a da condensação (incluindo o complemento de Schur denso do contorno) são estimadas antes de qualquer alocação (`memory_limit_exceeded`).
- Diafragma rígido (plano XY global): ux = ux_m − rz_m·Δy, uy = uy_m + rz_m·Δx, rz = rz_m. O relatório traz centro geométrico, centro de massa informado, centro de rigidez pela flexibilidade 3×3 do mestre (x = x_m − F₂₁/F₂₂, y = y_m + F₂₀/F₂₂) e excentricidade. Critério de uso: laje como viga-parede biapoiada δ = H·(5L³/(384EI) + L/(8G·As)), com espessura efetiva descontando aberturas, comparada com a flexibilidade lateral do mestre; limites padrão 0,1 e 0,3 (triagem do Prumo, não normativa). Avisos: `rigid_diaphragm_unverified`, `rigid_diaphragm_deformation_relevant`, `rigid_diaphragm_large_openings`.
- Diafragma flexível: nenhum vínculo. Diafragma semirrígido: nenhum vínculo no plano; a rigidez vem da membrana das cascas, e todo nó do diafragma deve pertencer a uma casca (`semirigid_diaphragm_requires_shells`, com o nó). Para flexível e semirrígido o motor ajusta por mínimos quadrados o melhor movimento rígido no plano e informa, por caso, deslocamento máximo, afastamento máximo e razão (`in_plane_distortion`); acima do limite (o do critério ou 0,1) sai o aviso `rigid_hypothesis_would_hide_deformation`.
- Condensação estática de subsistemas pelo complemento de Schur com a LDLᵀ própria; os internos são recuperados após a solução do contorno. O trabalho de Clapeyron do sistema condensado (`condensed_work_j`) é conferido contra a energia ½·uᵀ·K·u (`strain_energy_j`).
- Cascas e barras só se ligam por declaração: nó compartilhado pelo apoio de superfície (PRU-023), vínculo rígido, equação ou a ligação pela seção (`surfaces.support_connection = "section"`), que acrescenta à malha o contorno da seção recortado pela superfície e vincula rigidamente ao nó da barra todos os nós da malha dentro da seção. Coincidência de posição não liga nada: sem vínculo, a laje solta é um mecanismo.
- O cliente do processo isolado recalcula o equilíbrio (incluindo cascas e forças internas dos vínculos) e reconfere que os deslocamentos devolvidos satisfazem cada relação de vínculo (`recheck_kinematics`, tolerância relativa 1e-9).

## Segunda ordem, instabilidade e imperfeições (PRU-026)

- Opção `second_order` da análise (serviço, MCP e painel). Formulações: `first_order` (resolve só o conjunto ativo), `p_delta` (K + Kg(N), com N iterado até os critérios; P-δ pela subdivisão declarada das barras) e `corotational` (barra corrotacional 3D, grandes deslocamentos e giros com rotação local de subelemento até 0,2 rad).
- Matriz geométrica consistente (Hermite cúbica, N constante por subelemento, termo de Wagner N·Ip/(A·L)); termo de corda N/L em barras axiais. Flexo-torção (flambagem lateral) fora do domínio: aviso `lateral_torsional_buckling_not_covered`.
- Flambagem linear elástica K·φ = λ·(−Kg)·φ sobre o estado de primeira ordem, com extremidades liberadas como incógnitas (problema exato, sem condensar K + λKg). Iteração de subespaço com deslocamento espectral σ separado por contagens de Sturm, para que barras tracionadas (fatores negativos próximos de zero) não escondam o primeiro fator positivo; λ₁ confirmado por Sturm em λ₁(1 ± δ). Sem compressão até λ = 1e12: `no_critical_factor`. Modos, multiplicidade e `usable_as_resistance: false`. λ₁ ≤ 1 dá `unstable` (`load_above_elastic_critical`); na primeira ordem sem flambagem pedida, a contagem de Sturm em λ = 1 faz a mesma conferência.
- Barra só axial comprimida acima de π²EI/L² (biarticulada, I mínimo): `unstable` com `axial_member_buckling` localizado na barra. Segmento com extremidades liberadas acima da própria carga crítica: `released_segment_unstable` ou `released_end_mechanism`, localizados.
- Tolerâncias de convergência com teto do motor: força até 1e-6, deslocamento e energia até 1e-3; o equilíbrio global usa a tolerância fixa 1e-6 do motor, que as opções só podem apertar. O corrotacional faz ao menos uma correção por incremento.
- Imperfeições com origem e justificativa obrigatórias: desaprumo global (geometria reconstruída), arqueamento de barra, forma modal (escala pela maior translação) e cargas nocionais. O Prumo não fornece valor normativo.
- Convergência: razão de forças, variação de deslocamento (giros multiplicados pelo maior comprimento de subelemento) e razão de energia, com limites de iterações e de passos verificados antes de alocar. No corrotacional, incrementos divididos até 10 vezes, todas as tentativas registradas (`increment_cut`); tangente não positiva no estado convergido é perda de estabilidade.
- Conjunto ativo de tirantes, escoras, cabos protendidos (`member_states`, hipótese da análise com justificativa) e apoios unilaterais. Barra frouxa e apoio descolado saem da rigidez; sem rigidez suficiente o resultado é `singular_mechanism`. Nenhuma mola é acrescentada.
- Estados bloqueados (`not_converged`, `unstable`, `singular_mechanism`, `refused`) não trazem deslocamentos, reações, esforços, estados de barra e apoio, amplificação nem nós e segmentos em nenhum caso, nem nos casos que convergiram; restam o caminho de carga, as imperfeições aplicadas e o relatório de flambagem como diagnóstico. O grafo registra "Análise de segunda ordem (formulação) estado", com hash das opções, tipos de imperfeição, número de hipóteses de barra e λ₁ por caso; nada é aprovado. O painel não mostra valores de análise bloqueada.
- O cliente do processo isolado confere as opções contra o domínio do motor e, a partir dos deslocamentos devolvidos, recalcula esforços de barra (extremidades e estações), resíduo em todos os graus livres, reações, cargas aplicadas e nocionais nó a nó, referência de primeira ordem e amplificação, λ₁ por contagem de Sturm, tangente definida positiva, conjunto ativo e momento P-Δ. Usa o mesmo código de avaliação do motor: não é uma implementação independente.
- Recusas: `nonlinear_coupling_not_supported` (vínculos e diafragmas da PRU-024), `nonlinear_shells_not_supported`, `imperfection_without_origin`, `truss_transverse_load`, liberações, offsets, deformações impostas e recalques no corrotacional. Durante o caminho, rotação local acima de 0,2 rad interrompe o caso com `local_rotation_outside_domain`.

## Limites conhecidos

- Um único caso de carga ("acoes"): a soma das ações nodais. Combinações, cargas de vão vindas do modelo e ações térmicas do modelo ainda não são traduzidas, embora o motor as aceite pelo contrato.
- Sem não linearidade material, sem dinâmica, sem empenamento. Segunda ordem geométrica só para barras, sem vínculos multiponto nem cascas, sem flexo-torção e sem controle por comprimento de arco (PRU-026).
- Cascas: a ligação pilar-laje por um único nó continua o padrão e é singular (rotação sob momento concentrado). A ligação pela seção (PRU-024) é opcional e explícita; os cantos da região rígida continuam pontos singulares, e momentos junto à face do pilar não são valores de dimensionamento.
- Diafragma rígido só no plano XY global; o centro de massa informado não acompanha transformações do modelo; padrões e cópias não copiam diafragmas e equações. O domínio ainda não tem ações de superfície (a tradução só gera ações nodais); regiões de espessura, lajes nervuradas e bordas apoiadas em vigas são recusadas com código. A recuperação SPR no contorno não foi implementada; o momento de borda engastada converge devagar (ver evidências).
- O resultado completo não é persistido no projeto; apenas o resumo com hash.
- Contraprovas automatizadas não substituem revisão por profissional habilitado.
