mod image_processor;

use std::time::Instant;

use aws_config::BehaviorVersion;
use aws_sdk_s3::Client as S3Client;
use base64::{prelude::BASE64_STANDARD, Engine};
use lambda_runtime::{service_fn, Error as LambdaError, LambdaEvent};
use serde_json::{json, Value};

const TRANSFORMED_IMAGE_CACHE_TTL: &str = "max-age=3600";
const S3_BUCKET_ORIGINAL: &str = "mw-cms-media";
const S3_BUCKET_OPTIMIZED: &str = "mw-cms-optimized";
// Resposta bufferizada da Lambda: máx. 6 MB já em base64 (~4,7 MB de imagem).
// Acima disso grava no S3 e redireciona; o CloudFront entrega do bucket otimizado.
const MAX_INLINE_IMAGE_BYTES: usize = 4_500_000;

#[tokio::main]
async fn main() -> Result<(), LambdaError> {
    lambda_runtime::run(service_fn(handler)).await?;
    Ok(())
}

async fn handler(event: LambdaEvent<Value>) -> Result<Value, LambdaError> {
    let (event, _) = event.into_parts();
    let path = event["rawPath"].as_str().unwrap_or("/");

    let (operations, original_path) = extract_path_components(path);

    let start_client = Instant::now();
    let s3_client = create_s3_client().await;
    println!(
        "Time to create S3 client: {} ms",
        start_client.elapsed().as_millis()
    );

    let start_download = Instant::now();
    let (image_data, content_type) = download_original_image(&s3_client, &original_path).await?;
    println!(
        "Time to download image: {} ms",
        start_download.elapsed().as_millis()
    );
    // `original` (URL sem query) devolve o arquivo como foi enviado, sem recodificar.
    let (processed_image, content_type) = if operations == "original" {
        (image_data, content_type)
    } else {
        (
            image_processor::process_image(&image_data, &content_type, operations).await?,
            output_content_type(operations),
        )
    };

    if processed_image.len() > MAX_INLINE_IMAGE_BYTES {
        background_processing(
            s3_client,
            original_path.clone(),
            operations.to_string(),
            processed_image,
            content_type.clone(),
        )
        .await?;
        println!("Image too large to return inline, redirecting to cached copy");
        return Ok(redirect_response(&viewer_url(&original_path, operations)));
    }

    let bg_client = s3_client.clone();
    let bg_path = original_path.clone();
    let bg_ops = operations.to_string();
    let bg_image = processed_image.clone();
    let bg_content_type = content_type.clone();

    let start_background = Instant::now();
    tokio::spawn(async move {
        if let Err(e) =
            background_processing(bg_client, bg_path, bg_ops, bg_image, bg_content_type).await
        {
            eprintln!("Background processing failed: {:?}", e);
        }
    });
    println!(
        "Time to start background processing: {} ms",
        start_background.elapsed().as_millis()
    );

    Ok(build_response(200, &content_type, &processed_image))
}

async fn background_processing(
    client: S3Client,
    original_path: String,
    operations: String,
    image_data: Vec<u8>,
    content_type: String,
) -> Result<(), LambdaError> {
    let target_path = format!("{}/{}", original_path, operations);

    client
        .put_object()
        .bucket(S3_BUCKET_OPTIMIZED)
        .key(target_path)
        .content_type(&content_type)
        .body(image_data.into())
        .send()
        .await?;

    Ok(())
}

// Componentes refatorados
fn extract_path_components(path: &str) -> (&str, String) {
    let mut parts: Vec<_> = path.split('/').collect();
    let operations = parts.pop().unwrap_or("");
    let original_path = parts[1..].join("/");
    (operations, original_path)
}

async fn create_s3_client() -> S3Client {
    let shared_config = aws_config::load_defaults(BehaviorVersion::latest()).await;
    S3Client::new(&shared_config)
}

async fn download_original_image(
    client: &S3Client,
    path: &str,
) -> Result<(Vec<u8>, String), LambdaError> {
    let response = client
        .get_object()
        .bucket(S3_BUCKET_ORIGINAL)
        .key(path)
        .send()
        .await?;

    let content_type = response
        .content_type()
        .unwrap_or("application/octet-stream")
        .to_string();
    let data = response.body.collect().await?.to_vec();
    Ok((data, content_type))
}

/// Mesmo formato que o image_processor escolhe (sem `format` ele gera WebP).
fn output_content_type(operations: &str) -> String {
    let format = operations
        .split(',')
        .find_map(|op| op.strip_prefix("format="))
        .unwrap_or("webp");
    match format {
        "png" => "image/png",
        "avif" => "image/avif",
        "jpg" => "image/jpeg",
        _ => "image/webp",
    }
    .to_string()
}

/// Desfaz o rewrite da CloudFront Function: /<path>/<ops> -> /<path>?<ops com &>.
/// O `r=1` (ignorado pela function) evita que o navegador guarde um redirect para a
/// própria URL: a response headers policy troca o Cache-Control por max-age de 1 ano.
fn viewer_url(original_path: &str, operations: &str) -> String {
    if operations == "original" {
        format!("/{}?r=1", original_path)
    } else {
        format!("/{}?{}&r=1", original_path, operations.replace(',', "&"))
    }
}

fn redirect_response(location: &str) -> Value {
    json!({
        "statusCode": 302,
        "headers": {
            "Location": location,
            // não cachear o redirect: o próximo acesso já sai do bucket otimizado
            "Cache-Control": "no-store",
        },
        "body": "",
    })
}

fn build_response(status: u16, content_type: &str, body: &[u8]) -> Value {
    json!({
        "statusCode": status,
        "headers": {
            "Content-Type": content_type,
            "Cache-Control": TRANSFORMED_IMAGE_CACHE_TTL,
        },
        "body": BASE64_STANDARD.encode(body),
        "isBase64Encoded": true
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_url_reverts_cloudfront_rewrite() {
        assert_eq!(viewer_url("m/a.webp", "format=png"), "/m/a.webp?format=png&r=1");
        assert_eq!(viewer_url("m/a.webp", "format=png,width=10"), "/m/a.webp?format=png&width=10&r=1");
        assert_eq!(viewer_url("m/a.webp", "original"), "/m/a.webp?r=1");
    }

    #[test]
    fn content_type_follows_output_format() {
        assert_eq!(output_content_type("format=png"), "image/png");
        assert_eq!(output_content_type("width=10"), "image/webp");
    }
}
