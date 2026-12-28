use aws_sdk_s3::{
    config::Credentials,
    config::Builder,
    primitives::ByteStream,
};
use aws_config::{Region, BehaviorVersion};

use tokio::time::sleep;
use std::collections::HashMap;
use std::time::Duration;

/// S3 user metadata key (sent as `x-amz-meta-duration-seconds`) holding the audio duration.
const DURATION_METADATA_KEY: &str = "duration-seconds";


async fn ensure_s3_bucket_exists(client: &aws_sdk_s3::Client, bucket_name: &str) {
    const RECONNECTION_BACKOFF_SECONDS: u64 = 3;

    loop {
        match client.create_bucket().bucket(bucket_name).send().await {
            Ok(_) => {
                log::info!("Bucket '{}' was successfully created", bucket_name);
                break;
            }
            Err(e) => {
                if e.as_service_error().map_or(false, |se| se.is_bucket_already_owned_by_you() || se.is_bucket_already_exists()) {
                    log::info!("Bucket '{}' already exists", bucket_name);
                    break;
                }

                log::error!(
                    "Failed to provision bucket due to '{}': {}. Retrying in {} seconds", 
                    bucket_name, e, RECONNECTION_BACKOFF_SECONDS
                );
            }
        }

        sleep(Duration::from_secs(RECONNECTION_BACKOFF_SECONDS)).await;
    }
}

pub async fn init_s3_client(
    s3_admin_user: &str,
    s3_admin_password: &str,
    s3_endpoint_url: &str,
    s3_region: &str,
    bucket_names: &[&str]
) -> aws_sdk_s3::Client {
    let credentials = Credentials::new(
        s3_admin_user,
        s3_admin_password,
        None,
        None,
        "static",
    );

    let region = Region::new(s3_region.to_string());

    // DON'T use latest tag
    // Check against: https://docs.rs/aws-config/latest/aws_config/struct.BehaviorVersion.html
    let sdk_config = aws_config::defaults(BehaviorVersion::v2026_01_12())
        .credentials_provider(credentials)
        .region(region)
        .endpoint_url(s3_endpoint_url)
        .load()
        .await;

    let s3_config = Builder::from(&sdk_config)
        .force_path_style(true) 
        .build();

    let s3_client = aws_sdk_s3::Client::from_conf(s3_config);

    
    for bucket in bucket_names {
        ensure_s3_bucket_exists(&s3_client, bucket).await;
    }

    s3_client
}

/// Uploads an audio file, storing its duration (when known) in the object's user metadata, so
/// it can be read back without downloading the file.
pub async fn upload_file(
    client: &aws_sdk_s3::Client,
    bucket_name: &str,
    file_path: &str,
    content: Vec<u8>,
    duration_seconds: Option<f64>,
) -> Result<(), String> {
    let body = ByteStream::from(content);

    client
        .put_object()
        .bucket(bucket_name)
        .key(file_path)
        .set_metadata(duration_seconds.map(|duration| {
            HashMap::from([(DURATION_METADATA_KEY.to_string(), duration.to_string())])
        }))
        .body(body)
        .send()
        .await
        .map_err(|err| format!("Failed to upload file to S3: {err}"))?;

    log::info!("Successfully created file at path '{}' in S3 bucket '{}'",
        file_path, bucket_name);
    Ok(())
}

pub async fn download_file(
    client: &aws_sdk_s3::Client,
    bucket_name: &str,
    file_path: &str,
) -> Result<Vec<u8>, String> {
    let res = client
        .get_object()
        .bucket(bucket_name)
        .key(file_path)
        .send()
        .await
        .map_err(|e| format!("S3 Error: {}", e))?;

    let data = res
        .body
        .collect()
        .await
        .map_err(|e| format!("Body read error: {}", e))?;

    log::info!("Successfully downloaed file at path '{}' from S3 bucket '{}'",
        file_path, bucket_name);
    Ok(data.into_bytes().to_vec())
}

/// Reads the duration stored by `upload_file`, without downloading the object.
///
/// Returns `None` for objects uploaded without it.
pub async fn get_audio_duration(
    client: &aws_sdk_s3::Client,
    bucket_name: &str,
    file_path: &str,
) -> Result<Option<f64>, String> {
    let head = client
        .head_object()
        .bucket(bucket_name)
        .key(file_path)
        .send()
        .await
        .map_err(|err| format!("Failed to read S3 object metadata: {err}"))?;

    Ok(head
        .metadata()
        .and_then(|metadata| metadata.get(DURATION_METADATA_KEY))
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|duration| duration.is_finite() && *duration >= 0.0))
}


pub async fn file_exists(
    client: &aws_sdk_s3::Client,
    bucket_name: &str,
    file_path: &str,
) -> Result<bool, String> {
    match client
        .head_object()
        .bucket(bucket_name)
        .key(file_path)
        .send()
        .await
    {
        Ok(_) => Ok(true),
        Err(err) => {
            if err.as_service_error().map_or(false, |se| se.is_not_found()) {
                Ok(false)
            } else if err.raw_response().map_or(false, |res| res.status().as_u16() == 404) {
                Ok(false)
            } else {
                Err(format!("Failed to check if file exists in S3: {err}"))
            }
        }
    }
}
