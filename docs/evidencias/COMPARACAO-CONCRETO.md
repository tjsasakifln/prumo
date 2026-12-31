# Núcleo de concreto contra exemplos publicados

Estado: na branch `feat/concreto-comparacao-publicada`, sem revisão técnica por profissional habilitado. Comparação automatizada, não certificação. Os coeficientes são os de cada fonte e não foram conferidos com o texto licenciado das normas.

Teste: `cargo test -p prumo-mechanics --test published -- --nocapture`. As tolerâncias foram fixadas antes da primeira execução e não mudaram.

## Fontes

- [Flexão normal simples, P. S. Bastos, UNESP Bauru](https://wwwp.feb.unesp.br/pbastos/concreto1/FlexaoSimples.pdf)
- [Torção em vigas, P. S. Bastos, UNESP Bauru, 2024](https://wwwp.feb.unesp.br/pbastos/concreto2/Torcao.pdf)
- [Ábacos para flexão oblíqua, Pinheiro, Baraldi e Porem, EESC-USP](https://wwwp.feb.unesp.br/pbastos/concreto2/Abacos%20Flexao%20Obliqua%20Pinheiro.pdf)
- [Pilares esbeltos em flexão composta oblíqua, M. F. Pastore, EESC-USP, 2020](https://producaocientifica.eesc.usp.br/producao/2020ME_MarianeFiliagePastore.pdf)

## Resultados

| Verificação | Casos | Tolerância | Maior diferença |
|---|---|---|---|
| Flexão simples, armadura simples | 6 | 1,5 % | 1,05 % |
| Flexão simples, armadura dupla | 2 | 1,5 % | 0,50 % |
| Seção T, linha neutra na mesa e na alma | 5 | 1,5 % | 1,41 % |
| Taxa mecânica em flexão oblíqua, ábacos 14A e 16A | 2 | 5 % | 0,91 % |
| Biela, parcela do concreto, estribos e armadura longitudinal com torção | 3 vigas, 15 valores | 2 % | 1,95 % |
| Momentos últimos de pilar com força normal e fluência | 2 | 1 % | 0,07 % |
| Análise refinada de pilar esbelto, λ de 90 a 115 | 5 valores | 3 % | 1,46 % |
| Instabilidade com λ = 140 | 1 | mesma conclusão | sem equilíbrio nos dois |
| Curvatura dupla oblíqua, governada pela extremidade | 3 | 0,1 % | 0,02 % |
| Curvatura aproximada, momento e direção | 1 | 1 % | 0,20 % |

A flexão simples usa na fonte o diagrama retangular de 0,8x. O Prumo integra a parábola-retângulo, e quase toda a diferença vem daí e do arredondamento das tabelas.

Na primeira viga com torção a fonte adota parede de 10,0 cm. O Prumo usa A/u = 10,3 cm, o que explica quase 2 %.

## O que a primeira execução mostrou

Quatro testes falharam. Nenhuma tolerância foi alargada.

| Falha | Causa | Tratamento |
|---|---|---|
| Biela na torção 19 % acima, viga de 19 × 40 cm | O Prumo não tinha a regra de parede fina | Corrigido no produto |
| Momento último 5 % abaixo na maior dimensão | Leitura da fonte: as figuras A-3 e A-4 já têm a fluência, com curvaturas de até 120/km | Corrigido no teste; um cálculo independente dá 182,57 e 504,07 kN·m |
| Momento total 46 % acima com λ = 115 | Leitura da fonte: 43,19 kN·m é o ponto a 45° da elipse entre dois cálculos por eixo, não um pilar em flexão oblíqua | Corrigido no teste, eixo por eixo |
| Nervura T 2,5 % abaixo | O As publicado, 1,64 cm², vem de tabela arredondada e não fecha o momento de 1.890 kN·cm | Comparado com o equilíbrio do próprio x e As publicados, 1.866,7 kN·cm |

## Correção no produto

- `thin_wall_ratio`, opcional e declarado: aceita parede menor que a mínima com o tubo pelos eixos das barras de canto, até a fração informada de b − 2·c1. Sem ele, a torção continua bloqueada, como antes.
- Mesmo com a torção bloqueada, estribos e armadura longitudinal eram calculados com o tubo maior, contra a segurança. Agora saem do tubo menor.

## Mutações manuais

| Mutação | Teste que falhou |
|---|---|
| Tubo fino com o eixo no meio da parede | `shear_and_torsion_match_bastos` |
| Limite da parede fina ignorado | `thin_wall_needs_its_declared_rule_and_never_gains_area` |
| Fluência fora da deformação última | `ultimate_moments_of_the_slender_column_match_pastore` |
| Fluência fora da tensão | `slender_column_matches_the_general_method_of_pastore` |
| Segunda ordem 10 % menor | `slender_column_matches_the_general_method_of_pastore` |

## Limites desta comparação

- O segundo exemplo de torção usa 294,1 kN na interação e 348,8 kN no texto para a mesma biela. Foi comparado o valor calculado, 348,8 kN.
- Os exemplos cobrem C20 a C35. Concreto acima de C50 não foi comparado.
- Não há caso publicado de protensão, pilar-parede, cortante com força normal nem torção em seção T.
- A seção circular foi conferida com um cálculo de cordas exatas escrito no teste, não com exemplo publicado.
