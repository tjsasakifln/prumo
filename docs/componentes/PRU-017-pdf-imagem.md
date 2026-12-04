# Referências PDF e imagem na PRU-017

A operação `import_drawing_file` (interface e MCP) recebe um PDF, PNG ou JPEG em base64, calcula o SHA-256 dos bytes e registra uma referência calibrada. Nada vira peça na importação. A promoção de vigas, pilares e contornos continua exigindo cotas conferidas e, para imagens, pontos de controle sem deformação.

## Perfil implementado

**PDF vetorial (página escolhida).** Leitor Rust próprio: varredura de objetos `n g obj` (resistente a xref desatualizada), fluxos de objetos `/ObjStm`, filtro `FlateDecode` com limite de 64 MiB descomprimidos por fluxo, árvore de páginas percorrida em ordem de documento, com herança de `MediaBox`, `Resources` e `Rotate`, `UserUnit`. O campo `page` (a partir de 1, até 10.000) escolhe a página; o registro guarda página, total de páginas e giro aplicado. Uma página com `/Rotate` múltiplo de 90 é lida na orientação de exibição: as coordenadas giram no sentido horário dentro da caixa, sem mudar distâncias. Giro que não é múltiplo de 90 é recusado. No conteúdo: `q`/`Q`, `cm`, `m`, `l`, `h`, `re` e pintura com traço (`S`, `s`, `B`, `b` e variantes). Camadas de conteúdo opcional (`/OC ... BDC`) dão nome à camada do traço. Curvas Bézier, preenchimentos sem traço, texto, degradês, formulários XObject e imagens em linha são contados como omissões. As coordenadas ficam em pontos da página vezes `UserUnit`; a escala real vem só da calibração.

**PDF raster.** Página feita apenas de imagens. A imagem é posicionada pela matriz de transformação vigente. Imagens sem compressão, `FlateDecode` ou JPEG (`DCTDecode`, inclusive precedido de `FlateDecode`) em `DeviceGray` ou `DeviceRGB` de 8 bits são decodificadas para vetorização; outros filtros e espaços de cor ficam registrados como omissão e a referência continua calibrável, sem propostas automáticas.

**PNG e JPEG.** Reconhecidos pela assinatura do arquivo, não pela extensão, e decodificados pela biblioteca `image` com limites de 20.000 px por lado, 40 megapixels e 512 MiB de alocação. Coordenadas do desenho em pixels, eixo Y para cima.

**Conferência por pontos de controle.** De 3 a 64 pontos (posição no desenho e posição conhecida em metros). Ajuste afim por mínimos quadrados (SVD da nalgebra) informa escala por eixo, anisotropia, cisalhamento, espelhamento e resíduos. A referência é marcada deformada acima de 1% de anisotropia, 0,5° de cisalhamento ou resíduo máximo maior que o admissível declarado. Referência raster sem conferência ou deformada não gera peças.

**Vetorização assistida.** O limiar de tom e o comprimento mínimo são escolhidos pelo projetista. Cada componente 8-conexo de pixels escuros é tratado separadamente:

1. Primeiro é testado como arco: ajuste algébrico de círculo por mínimos quadrados (SVD da nalgebra), aceito só se todos os pixels ficarem a no máximo 2,5 px ou 4% do raio do círculo, se a varredura for de pelo menos 20° e se a faixa for estreita diante do comprimento do arco. O arco vira cordas com flecha máxima de 0,5 px, todas com o mesmo índice de arco, raio e varredura. Um contorno retangular não passa nesse critério.
2. Se não for arco, as faixas horizontais e verticais do componente viram propostas ortogonais, com confiança igual à fração de pixels escuros na faixa. Faixas com menos de 50% de pixels escuros (diagonais rasas) não são aceitas como ortogonais.
3. Os pixels restantes formam novos componentes. Cada componente estreito vira segmento inclinado pelo eixo principal; os demais passam pelo teste de arco.
4. O componente que não é reta nem arco é testado como polilinha com cantos. A reta dominante é escolhida por votação de ângulo e distância (passo de 1° e 1 px), a maior corrida contígua de pixels na faixa dessa reta é reajustada pelo eixo principal e retirada, e o processo se repete até 32 trechos. Cada trecho precisa ter o comprimento mínimo, ser estreito diante do comprimento e não se afastar do eixo mais que meia largura média do traço mais 0,75 px, o que recusa curvas. A polilinha só é aceita com pelo menos dois trechos que expliquem 90% dos pixels do componente. Os extremos de trechos vizinhos passam ao cruzamento das duas retas, de modo que um contorno fechado fecha exatamente. Cada proposta tem forma `polyline_segment`, com índice da polilinha, do trecho e ângulo no desenho.
5. O que não for traço reto, arco nem polilinha é contado como `componente_nao_vetorizado` nas omissões, sem proposta inventada.

A diferença geométrica é o maior afastamento dos pixels à proposta, mais meio pixel e, nas cordas, a flecha. Ela é convertida para a unidade do desenho pela maior escala local. A forma (`orthogonal`, `inclined` com ângulo no desenho, ou `arc_chord` com raio na unidade do desenho) fica registrada com a proposta. Propostas ficam na camada "Vetorização assistida" e seguem a mesma conferência dos demais traços.

**Contornos.** `promote_drawing_contour` encadeia de 3 a 512 traços na ordem dada (aceita sentido invertido), exige fechamento e gera laje maciça paramétrica editável, com origem `Imported` (formato, SHA e primeiro traço) e registro completo dos traços de origem.

## Fora do perfil

Criptografia (PDF criptografado continua recusado, e o leitor não pede nem guarda senhas), preditores de fluxo, filtros além de `FlateDecode` e `DCTDecode`, imagens CMYK ou indexadas, curvas Bézier convertidas em traço, curva livre sem canto (contada como não vetorizada), componente com mais de 60.000 pixels ou 32 trechos no teste de polilinha e correção de perspectiva. Um zigue-zague de flancos retos é, por definição, uma polilinha: uma onda apertada cujos flancos sejam retos dentro da tolerância pode ser proposta assim, com a diferença geométrica registrada. Uma imagem em perspectiva é identificada pela conferência e bloqueia a promoção, mas não é retificada.

## Reuso e procedência

| Componente | Decisão e motivo |
| --- | --- |
| [PDF.js](https://github.com/mozilla/pdf.js) | Candidato listado. Rejeitado para o domínio: JavaScript, exigiria runtime e fronteira fora de Rust (TEC-RUST-01). Útil como referência visual independente na conferência manual. |
| [OpenCV](https://opencv.org/) | Candidato listado. Rejeitado neste perfil: C++ com adaptador nativo e worker. Faixas ortogonais, componentes conexos, eixo principal e ajuste de círculo são curtos e testáveis em Rust, com contraprova analítica. A segmentação de polilinhas com cantos também foi feita em Rust (votação de reta dominante, cerca de 250 linhas, contraprova analítica). Reavaliar para correção de perspectiva. |
| [lopdf](https://github.com/J-F-Liu/lopdf) e [pdf](https://github.com/pdf-rs/pdf) | Leitores Rust de PDF não presentes no `Cargo.lock`. Não adicionados nesta etapa para não incorporar dependências novas sem avaliação de licença, manutenção e alvo WASM. Primeira opção a reavaliar ao ampliar o perfil (criptografia, preditores, páginas múltiplas). |
| `flate2` 1.1.11 e `image` 0.25.10 (PNG) | Já fixados no `Cargo.lock` e inventariados em THIRD_PARTY_NOTICES.md (via `zip` e `prumo-desktop`). Dependências diretas do domínio. |
| `image` 0.25.10, recurso `jpeg`: [zune-jpeg](https://github.com/etemesi254/zune-image) 0.5.15 e zune-core | Já presentes no `Cargo.lock` e no inventário de dependências; o recurso passa a ligá-los ao executável. Licença MIT OR Apache-2.0 OR Zlib, sem obrigação adicional além dos avisos, regenerados em THIRD_PARTY_NOTICES.md. Decodificador Rust puro, sem `unsafe` próprio do Prumo e com os mesmos limites de dimensão e alocação do PNG. Adotado porque JPEG é o formato usual de digitalização e de imagens em PDF. |
| `nalgebra` 0.35.0 | Já fixada; usada para o SVD do ajuste afim. |

## Contraprovas

Os PDFs e imagens são gerados pelo próprio teste com geometria conhecida: linha transformada por `cm`, retângulo em camada opcional, curva, texto e preenchimento; a mesma página comprimida e dentro de `/ObjStm`; imagem 40 x 30 posicionada em 400 x 300 pt, também em JPEG (`DCTDecode`); PNG com traço de 3 px; pontos de controle reto, esticado 5%, cisalhado e em perspectiva. A distância conhecida de 50 pt (5 m pela calibração) é conferida antes da importação e depois, na laje gerada.

O giro é conferido contra a fórmula de exibição escrita no teste, para 90°, 180°, 270°, -90°, 450° e caixa com origem negativa, com o comprimento de 200 pt preservado. O documento de três páginas tem nó intermediário que herda `MediaBox`; páginas 0, 4 e 10.001 são recusadas.

Na vetorização, cada pixel é pintado pela distância analítica do seu centro ao segmento ou círculo: diagonal de 30° com extremos conferidos a 1,5 px, diagonal rasa de 3°, quarto de círculo de raio 120 px (raio a 1 px, varredura a 2°, vértices sobre o círculo e cordas contíguas), círculo fechado, retângulo que não pode virar arco, diagonal cortada por uma viga e mancha cheia contada como não vetorizada. Polilinha inclinada de três trechos (ângulos a 1°, vértices a 2 px, cantos internos partilhados exatamente por dois trechos), retângulo de 160 x 90 px girado 25° (quatro trechos, contorno fechado, lados a 2 px), e onda suave, elipse e losango cheio que não podem virar polilinha.

```sh
cargo test -p prumo-domain --test pru017_pdf_imagem --test pru017_vetorizacao --test pru017_dxf --locked
cargo test -p prumo-mcp-server --test stdio import_drawing_file --locked
```

Pendente: ensaio com PDFs e imagens de plantas reais de terceiros, com licença de uso para teste.
