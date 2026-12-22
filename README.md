# image-rust

Função AWS Lambda em Rust que redimensiona imagens e converte para WebP ou AVIF quando alguém pede. A primeira pessoa que abre uma versão espera a conversão; as próximas recebem a cópia pronta do S3, pelo CloudFront.

Três fotos da NASA em 3840×2160, reduzidas para 1200 px de largura:

| Foto | Original | JPEG | WebP | AVIF |
|---|---:|---:|---:|---:|
| Nebulosa de Órion | 3.840 KB | 86 KB | 33 KB | 39 KB |
| Terra vista da ISS | 1.761 KB | 90 KB | 38 KB | 43 KB |
| Nebulosa da Tarântula | 1.952 KB | 163 KB | 93 KB | 110 KB |

A conversão levou de 85 a 164 ms por imagem no meu computador, sem contar rede e S3. WebP e AVIF usaram a qualidade padrão (75). A escala muda de um formato para o outro, então a tabela compara tamanho, não qualidade visual.

## Como usar

As opções vão na própria URL da imagem:

```text
https://<seu-dominio>/fotos/carro.jpg?format=webp&width=800&quality=80
```

| Opção | Valores | Padrão |
|---|---|---|
| `format` | `webp`, `avif`, `png`, `jpg` | `webp` |
| `width` | largura em pixels; a altura acompanha a proporção | tamanho original |
| `quality` | 1 a 100, para WebP e AVIF | 75 |

Sem nenhuma opção, a imagem volta exatamente como foi enviada.

## Como funciona

```mermaid
flowchart LR
    A[Navegador] --> B[CloudFront]
    B --> C{Já existe no S3?}
    C -- sim --> A
    C -- não --> D[Lambda em Rust]
    O[(S3 com os originais)] --> D
    D --> E[(S3 com as versões prontas)]
    D --> A
```

1. Uma CloudFront Function põe as opções em ordem fixa e as transforma em caminho: `/fotos/carro.jpg/format=webp,width=800`. Assim, a mesma versão tem sempre o mesmo endereço.
2. O CloudFront procura esse caminho no bucket de versões prontas.
3. Se não achar, chama a Lambda, que baixa o original, converte, responde e guarda o resultado.

A Lambda não consegue devolver respostas grandes: o limite é de 6 MB, já contando o base64. Quando a imagem passa de 4,5 MB, a função salva no S3 e responde com um redirecionamento.

O desenho e a CloudFront Function vêm do [exemplo de otimização de imagens da AWS](https://github.com/aws-samples/image-optimization). Troquei a função de processamento por uma em Rust.

## Rodando na sua conta

Você precisa do Rust e do [cargo-lambda](https://www.cargo-lambda.info/).

1. Troque os nomes dos buckets no começo de `src/main.rs`.
2. Publique a função:

   ```bash
   cargo lambda build --release --arm64
   cargo lambda deploy
   ```

3. Dê à função permissão de leitura no bucket de originais e de escrita no de versões prontas.
4. Crie o CloudFront, o bucket de versões prontas e as permissões entre eles:

   ```bash
   cd terraform
   cp terraform.tfvars.example terraform.tfvars   # preencha com os seus nomes
   terraform init
   terraform apply
   ```

Para rodar os testes: `cargo test`.

## Limites atuais

- A largura não tem teto. Antes de abrir para a internet, limite o valor em `terraform/functions/url-rewrite.js`.
- A função ignora a opção `height`.
- Imagens de 16 bits por canal saem em 8 bits.
