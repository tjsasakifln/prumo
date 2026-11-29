# Ensaio com leitor de tela da PRU-011

Use um executável nativo e um visualizador web da mesma versão de desenvolvimento. Registre o commit indicado no manifesto de cada pacote, o sistema, o leitor de tela e suas versões. O teste não precisa de projeto de cliente.

1. Abra um `.prumo` que tenha duas peças com nomes distintos em pavimentos diferentes. No desktop, abra **Ambiente 2D/3D** e **Árvore de objetos e seleção**. Exporte desse mesmo projeto uma cópia JSON para o visualizador web.
2. Com o leitor ligado, use só Tab, Shift+Tab, setas e Enter. Localize os controles de seleção. Escolha a peça do outro pavimento e confira pelo leitor o nome e o estado da seleção. O desenho não precisa ser interpretado pelo leitor se a lista e as propriedades fornecerem a informação.
3. Oculte a seleção, reencontre-a pela lista e localize ou revele a mesma peça. Confirme que é possível entender o estado sem distinguir cores. Registre qualquer controle sem nome, estado inaudível, foco perdido ou anúncio repetido em repouso.
4. Verifique em 100% e 150% com alto contraste. Repita os passos no desktop (por exemplo, Orca no Linux e NVDA no Windows) e na alternativa textual web com um leitor de tela de cada sistema utilizado. Confirme que a revisão do projeto continua igual.

Registre um resultado por combinação de sistema, leitor e aplicativo. Para cada tarefa, anote se foi possível concluí-la sem ajuda, o texto anunciado ou a falha observada e como reproduzi-la. Use `não ensaiado` quando um destino não estiver disponível. Este roteiro não registra uma execução nem substitui o ensaio de uso do produto previsto em [UX](../UX.md).

O [registro de 29/11/2026](PRU-011-ensaio-leitor-20261129.md) distingue o percurso por teclado com leitores reais de um estudo com participante humano.
