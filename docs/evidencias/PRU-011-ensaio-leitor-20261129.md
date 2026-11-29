# PRU-011: percurso com leitor de tela e teclado em 29/11/2026

O percurso foi realizado por um agente, pela interface, com leitores de tela reais. Foi registrada a fala do leitor e comparado o projeto antes e depois. Não houve participante humano e este ensaio funcional não substitui o estudo de uso com participantes previsto em [UX](../UX.md).

## Contraprovas no primeiro pacote

A base foi o merge temporário `5e78d27517b588a5753d78bd72f0b675706587a3`, com hashes dos pacotes conferidos no [workflow da PR #263](https://github.com/tjsasakifln/prumo/actions/runs/46306966641). A ficha fictícia tinha duas vigas em Z = 0 m e Z = 3 m. Na rodada Linux, o desktop e o navegador usaram o mesmo projeto na revisão 3, snapshot `bfd7609c774aec1328a6fdad4599f59bfbe38b035f98f53e634881187d1cc34a`.

| Alvo | Resultado medido no primeiro pacote |
|---|---|
| Linux nativo, Orca 48.1 e eSpeak NG | Tab levou à árvore e à viga de Z = 3 m. O leitor anunciou `Selecionado: Viga superior`, `Oculto pelo usuário` e `Visível` ao ocultar, voltar ao objeto e revelar. A tarefa foi repetida em 100% e em 150% com alto contraste. Em janela 1120 × 780, o leitor acompanhou a seleção, mas as capturas mostraram que o foco não ficou visível. |
| Firefox ESR 153.5.1 no Linux, Orca 48.1 | Ao abrir, o foco entrava em um campo gráfico sem nome, que consumia Tab. Quando o painel era alcançado pelo atalho do navegador, era possível carregar e selecionar a peça, mas o leitor não anunciava sua mudança de estado imediatamente. |
| Windows Server no runner, NVDA 2026.3.1 | A sessão de entrada foi interativa e o NVDA registrou falas reais. No Chrome, Tab também não alcançou o painel. O executável nativo não desenhou a janela por falta de OpenGL 2.0 no driver padrão do runner. Isso não é uma reprovação de compatibilidade do Prumo em máquinas Windows com o requisito gráfico atendido. [Relatório e falas](https://github.com/tjsasakifln/prumo/actions/runs/46310967945). |

O Orca usou Speech Dispatcher 0.12.0 e eSpeak NG 1.52.0. Houve captura de áudio PCM produzido pelo sintetizador, separada das consultas passivas de foco. Nenhuma consulta passiva à árvore de acessibilidade foi usada para acionar controles. As teclas foram entregues pelo sistema. As rotinas de verificação do arquivo e do snapshot foram usadas para preparar ou conferir a fixture, nunca para selecionar, ocultar ou mostrar objetos durante o percurso.

## Correções observáveis

- Na web, Tab sai do campo de abertura e percorre os controles de texto. Shift+Tab ou Esc volta do desenho para o painel, conforme a instrução na página.
- A seleção e seu estado ficam em anúncio curto, separado das propriedades. A região só muda quando muda o texto. Os controles textuais de escala e alto contraste têm rótulos e indicam a opção ativa.
- A janela nativa passou a trazer para a área visível o controle que recebe foco ao usar Tab ou Shift+Tab, inclusive dentro da lista de objetos. O cabeçalho não corta o botão de reabertura em 150%. A rolagem por ponteiro não fica presa ao foco. Duas regressões em janela 1120 × 780 conferem texto e contorno realmente visíveis.

Na repetição local do visualizador corrigido, o Firefox e o Orca anunciaram `Selecionado: Viga superior. Visível.`, depois `Selecionado: Viga superior. Oculto pelo usuário.` e, com a mesma peça escolhida na lista de ocultos, `Selecionado: Viga superior. Visível.`. O fluxo foi repetido em 150% com alto contraste, sem perda de foco no botão. O snapshot e a revisão 3 permaneceram idênticos. Esse ensaio usou a compilação local, não o artefato publicado do merge.

## Repetição nos pacotes publicados

A [matriz da PR #263](https://github.com/tjsasakifln/prumo/actions/runs/46312358881) publicou os três pacotes do merge temporário `3a25495e619a0247851d3fa895fa52cedb8490b1`. O merge e a revisão de produto ensaiada na PR têm a mesma árvore `3aaf4eb6422e2e904561fe823194c1703ef8d93c`. Os 17 hashes dos arquivos dos manifestos e os oito PNGs da matriz foram conferidos. Os ZIPs de Linux, Windows e web usados nos ensaios abaixo foram recuperados dessa matriz, com os hashes verificados e sem alteração do executável ou do WASM.

| Destino | Percurso e resultado observado |
|---|---|
| Linux nativo, Orca 48.1 | Teclas entregues pelo servidor X à janela 1120 × 780. Em 100% e em 150% com alto contraste, foco visível na linha, fala do nome e da visibilidade e recuperação da mesma peça pela lista de ocultos. |
| Firefox ESR 153.5.1 no Linux, Orca 48.1 | Em 100% e em 150% com alto contraste, abertura por arquivo, seleção, ocultação e retorno à viga de Z = 3 m. Esc ou Shift+Tab devolveu o foco da vista ao painel. O leitor anunciou a transição de visível a oculta e de volta a visível. |
| Windows nativo, NVDA 2026.3.1 | Em 100% e em 150% com alto contraste, seleção, ocultação e localização da mesma viga com foco visível nas capturas. A cópia web foi exportada pelo botão acionado por teclado. [Falas, relatório e imagens](https://github.com/tjsasakifln/prumo/actions/runs/46313856885). |
| Chrome no Windows, NVDA 2026.3.1 | Abriu um projeto de teste. Em 100% e em 150% com alto contraste, selecionou por nome, ocultou a viga superior e recuperou a mesma peça. Tab entrou no desenho e Shift+Tab voltou a `Restaurar vista gráfica`, anunciado pelo NVDA. O botão de seleção manteve contorno visível nas duas capturas. [Falas, relatório e imagens](https://github.com/tjsasakifln/prumo/actions/runs/46315959352). |

A fixture Linux passou do desktop para o Firefox com o mesmo UUID da viga superior (`56efda3c-3ede-4ae8-946f-ef6b3e0f7a29`), revisão 3, snapshot `bfd7609c774aec1328a6fdad4599f59bfbe38b035f98f53e634881187d1cc34a` e bytes do arquivo preservados. No Windows, a fala registrada veio do próprio NVDA, não de uma leitura da árvore de acessibilidade. O runner não tinha saída de áudio disponível. O desktop usou a implementação OpenGL de software Mesa com `llvmpipe` carregada somente no processo, sem substituir a biblioteca do sistema. Isso verifica o funcionamento nesta configuração, sem afirmar ensaio em placa gráfica física.

A primeira rodada no Chrome concluiu a tarefa a 100%. Na transição para 150%, a consulta passiva mostrou que o foco alternava entre a lista de peças e o botão de seleção. O [registro de entrada do próprio NVDA](https://github.com/tjsasakifln/prumo/actions/runs/46315441735) mostrou o motivo da diferença entre o roteiro e a entrada efetiva. Após voltar à lista com Shift+Tab, o runner pedia Tab, mas o leitor registrava `shift+tab`. Uma tentativa de alternar o modo foi recebida como `NVDA+shift+space`. Esses ciclos não medem o comportamento do Prumo com Tab simples.

Na repetição, cada pressão e soltura foi entregue separadamente ao Windows, com 65 ms entre eventos. O NVDA registrou primeiro `shift+tab` ao voltar ao campo de arquivo e depois `tab` ao avançar ao campo de texto. Nenhum modificador ficou pressionado. No mesmo ZIP web, o Tab chegou a `Alto contraste`, a escala foi ajustada para 150% e a tarefa terminou sem troca manual de modo no leitor. As falas `Selecionado: Viga superior. Oculto pelo usuário.` e `Selecionado: Viga superior. Visível.` acompanharam a mesma peça (`7b16e642-ab23-4da8-8837-6ed3432d78e2`) em ambas as escalas. A revisão 3 e o snapshot `e1639ea9d2727336d202a1ce822cb597f26d3346fc4fb3938a95ae91cb255fa7` não mudaram. A extração da fixture e as consultas passivas não acionaram controles do aplicativo.

Este registro atualiza a evidência, sem mudar o código ensaiado.

Referências de reprodução de fala. [Diagnóstico do Orca](https://orca.gnome.org/debugging) e [guia do NVDA](https://api.nvaccess.org/documentation/userGuide.html).
