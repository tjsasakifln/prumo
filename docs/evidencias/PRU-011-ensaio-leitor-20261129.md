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

Para o aceite da versão que será integrada, os resultados dos destinos e os manifestos da matriz devem apontar para o candidato associado à PR #263.

Referências de reprodução de fala. [Diagnóstico do Orca](https://orca.gnome.org/debugging) e [guia do NVDA](https://api.nvaccess.org/documentation/userGuide.html).
