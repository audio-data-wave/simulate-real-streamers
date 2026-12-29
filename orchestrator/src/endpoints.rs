use axum::{
    Router,
    body::Body,
    extract::{ConnectInfo, DefaultBodyLimit, Json, Path, Query, Multipart, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    response::sse::{Event, KeepAlive, Sse},
    routing::{get, delete},
};
use bollard::container::LogOutput;
use bollard::query_parameters::LogsOptions;
use futures_util::{Stream, StreamExt, stream};
use std::{net::SocketAddr, os::raw};
use std::{convert::Infallible, sync::Arc};

use sea_orm::TransactionTrait;
use serde::{Deserialize, Serialize};
use std::sync::atomic::Ordering;
use std::path::Path as FilePath;
use utoipa::{OpenApi, ToResponse, ToSchema, IntoParams};
use uuid::Uuid;

use crate::{AppState, AudioOptionsResponse, ChannelCount, ErrResponse, MsgResponse, SampleRate};
use crate::s3_utils;
use crate::utils::{db_utils, docker_utils, wav_utils};

#[derive(Serialize, ToResponse, ToSchema)]
pub struct HealthStatusResponse {
    pub audio_gateway_ok: bool,
    pub message: String,
}

#[derive(Serialize, ToResponse, ToSchema)]
pub struct HealthCheckResponse {
    pub err: String,
    pub audio_gateway_ok: bool,
    pub audio_gateway_base_url: String,
}

#[derive(Serialize, Deserialize, Clone, ToSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct CreateAudioStreamerRequest {
    streamer_id: Uuid,
    audio_config: Option<db_utils::AudioConfig>
}

/// Maximum request body size for audio uploads (100 MiB).
/// Keep in sync with `client_max_body_size` in `frontend/nginx.conf`.
const MAX_AUDIO_UPLOAD_BYTES: usize = 100 * 1024 * 1024;

/// Accepted `chunk_seconds` range. Zero would make the streamer panic in `tokio::time::interval`.
/// Keep in sync with the `AudioConfig` schema and the options offered by the frontend.
const CHUNK_SECONDS_RANGE: std::ops::RangeInclusive<u64> = 1..=60;

pub fn app_router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/health/check", get(health_check))
        .route("/health/check/stream-analyzer", get(stream_analyzer_health_check))
        .route("/audio/options", get(get_audio_options))
        .route(
            "/audio-streamers",
            get(get_all_streamer_status)
                .post(create_simulated_streamer)
                .delete(delete_all_simulated_streamers),
        )
        .route("/audio-streamers/{id}", delete(delete_simulated_streamer))
        .route("/audio-streamers/{id}/config", get(get_streamer_audio_config))
        .route("/audio-streamers/{id}/logs", get(stream_service_logs_sse))
        .route(
            "/audio",
            get(download_audio_handler)
                .post(upload_audio_handler)
                .layer(DefaultBodyLimit::max(MAX_AUDIO_UPLOAD_BYTES)),
        )
        .route("/audio/list",  get(list_audio_entries))

}

#[derive(OpenApi)]
#[openapi(
    tags(
        (name = "Health Check", description = "Service health check"),
        (name = "Settings", description = "Application settings"),
        (name = "Audio Streamers", description = "Simulated audio streamers management"),
        (name = "Audio Storage", description = "Audio File System"),
    ),
    paths(
        health_check,
        stream_analyzer_health_check,
        get_audio_options,
        create_simulated_streamer,
        get_all_streamer_status,
        get_streamer_audio_config,
        delete_simulated_streamer,
        delete_all_simulated_streamers,
        stream_service_logs_sse,
        upload_audio_handler,
        download_audio_handler,
        list_audio_entries,
    ),
    components(
        schemas(PageSize)
    ),
)]
pub struct ApiDoc;

#[utoipa::path(
    get,
    path = "/health/check",
    responses(
        (status = StatusCode::OK, body = MsgResponse, description = "Return status of "),
    ),
    tag = "Health Check",
    summary = "Health Check",
    description = "Health Check",
)]
async fn health_check(State(_state): State<Arc<AppState>>) -> impl IntoResponse {
    (
        StatusCode::OK,
        Json(MsgResponse {
            msg: "Server is up and running".into()
        })
    )
}


#[utoipa::path(
    get,
    path = "/health/check/stream-analyzer",
    responses(
        (status = StatusCode::OK, body = HealthStatusResponse, description = "Get stream analyzer services health checks"),
    ),
    tag = "Health Check",
    summary = "Health Check",
    description = "Checks status flags updated by the background monitor worker for external services",
)]
async fn stream_analyzer_health_check(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let gateway_ok = state.audio_gateway_health.load(Ordering::Relaxed);

    (
        StatusCode::OK,
        Json(HealthCheckResponse {
            err: "Downstream health check failed".into(),
            audio_gateway_ok: gateway_ok,
            audio_gateway_base_url: state.audio_gateway_url.clone(),
        })
    )
}

#[utoipa::path(
    get,
    path = "/audio/options",
    responses(
        (status = StatusCode::OK, body = AudioOptionsResponse, description = "Get supported audio options"),
    ),
    tag = "Settings",
    summary = "Get supported audio options",
)]
async fn get_audio_options(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    method: Method,
    matched_path: axum::extract::MatchedPath,

    State(_state): State<Arc<AppState>>,
) -> impl IntoResponse {
    log::info!(
        "Request from {}: {} {}",
        addr,
        method,
        matched_path.as_str(),
    );

    Json(AudioOptionsResponse::default())
}

#[utoipa::path(
    get,
    path = "/audio-streamers",
    responses(
        (status = StatusCode::OK, body = [docker_utils::ListAudioStreamer], description = "Get all audio streamer status"),
        (status = StatusCode::INTERNAL_SERVER_ERROR, description = "An error occured"),
    ),
    tag = "Audio Streamers",
    summary = "Get status of all audio streamers",
)]
async fn get_all_streamer_status(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    method: Method,
    matched_path: axum::extract::MatchedPath,

    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    log::info!(
        "Request from {}: {} {}",
        addr,
        method,
        matched_path.as_str(),
    );

    match docker_utils::list_status_simulated_streamers(
        &state.docker,
        &state.streamer_dckr_container_prefix,
    )
    .await
    {
        Ok(streamers) => (StatusCode::OK, Json(streamers)).into_response(),
        Err(err) => {
            log::error!("Internal error occured: {}", err);
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}



#[utoipa::path(
    get,
    path = "/audio-streamers/{id}/config",
    responses(
        (status = StatusCode::OK, description = "Successfully retrieved audio streamer audio config"),
        (status = StatusCode::INTERNAL_SERVER_ERROR, description = "An error occured"),
    ),
    tag = "Audio Streamers",
    summary = "Retrieve audio streamer audio config",
)]
async fn get_streamer_audio_config(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    method: Method,
    matched_path: axum::extract::MatchedPath,

    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> impl IntoResponse {
    log::info!(
        "Request from {}: {} {}",
        addr,
        method,
        matched_path.as_str(),
    );

    match db_utils::get_streamer_audio_config(
        &state.db,
        &id
    ).await
    {
        Ok(Some(config)) => (StatusCode::OK, Json(config)).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(err) => {
            log::error!("Failed to retrieve stored audio config due to: {}", err);
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}



#[utoipa::path(
    post,
    path = "/audio-streamers",
    responses(
        (status = StatusCode::CREATED, body = MsgResponse, description = "Successfully created a simulated audio streamer"),
        (status = StatusCode::BAD_REQUEST, body = ErrResponse, description = "Invalid audio config, missing audio file, or a config already exists for this audio streamer"),
        (status = StatusCode::NOT_FOUND, body = ErrResponse, description = "No audio config was stored for this audio streamer"),
        (status = StatusCode::INTERNAL_SERVER_ERROR, description = "An error occured"),
    ),
    tag = "Audio Streamers",
    summary = "Create a simulated audio streamer",
)]
async fn create_simulated_streamer(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    method: Method,
    matched_path: axum::extract::MatchedPath,

    State(state): State<Arc<AppState>>,
    Json(payload): Json<CreateAudioStreamerRequest>,
) -> impl IntoResponse {
    log::info!(
        "Request from {}: {} {} | payload: {:?}",
        addr,
        method,
        matched_path.as_str(),
        &payload
    );


    let config_created_by_request = payload.audio_config.is_some();

    if let Some(audio_config) = payload.audio_config {
        // The config is immutable once stored, so reject unusable values before the insert
        if let Err(e) = validate_audio_config(&audio_config) {
            log::error!("Invalid audio config: {}", e);
            return (
                StatusCode::BAD_REQUEST,
                Json(ErrResponse::from(&format!("Invalid audio config: {}", e)))
            ).into_response();
        }

        match s3_utils::file_exists(
            &state.s3_client,
            &state.s3_config.bucket,
            &audio_config.s3_audio_key,
        ).await {
            Ok(true) => {},
            Ok(false) => {
                log::error!("Audio file '{}' does not exist", audio_config.s3_audio_key);
                return (
                    StatusCode::BAD_REQUEST,
                    Json(ErrResponse::from(&format!("Audio file '{}' does not exist", audio_config.s3_audio_key)))
                ).into_response();
            },
            Err(e) => {
                log::error!("Failed to check S3 key existence: {}", e);
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
        }

        match db_utils::create_streamer_audio_config(
            &state.db,
            &payload.streamer_id,
            &audio_config,
        ).await {
            Ok(()) => {
                log::info!("Audio config successfully created for audio streamer: {}", payload.streamer_id);
            },
            Err(db_utils::CreateConfigError::AlreadyExists) => {
                log::error!("Conflict: Audio config already exists for audio streamer: {}", payload.streamer_id);
                return (
                    StatusCode::BAD_REQUEST,
                    Json(ErrResponse::from("Audio config for targeted audio streamer was already provisioned and cannot be overwritten"))
                ).into_response(); 
            },
            Err(db_utils::CreateConfigError::OutOfRange(e)) => {
                log::error!("Invalid audio config: {}", e);
                return (
                    StatusCode::BAD_REQUEST,
                    Json(ErrResponse::from(&format!("Invalid audio config: {}", e)))
                ).into_response(); 
            },
            Err(db_utils::CreateConfigError::Database(e)) => {
                log::error!("Postgres storage failure: {}", e);
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
        }
    };



    let audio_config = match db_utils::get_streamer_audio_config(
        &state.db,
        &payload.streamer_id
    ).await
    {
        Ok(Some(config)) => config,
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Json(ErrResponse::from("No audio config was stored for this audio streamer"))
            ).into_response();
        },
        Err(err) => {
            log::error!("Failed to retrieve stored audio streamer config due to: {}", err);
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };

    match docker_utils::launch_container(
        &state.docker,
        &state.streamer_dckr_img_name,
        &state.streamer_dckr_container_prefix,
        &state.streamers_dckr_network,
        
        payload.streamer_id,
        audio_config.sample_rate as u32,
        audio_config.num_channels as u8,
        audio_config.chunk_seconds,
        &state.audio_gateway_url,

        &audio_config.s3_audio_key,
    )
    .await
    {
        Ok(container_name) => (
            StatusCode::CREATED,
            Json(MsgResponse {
                msg: format!("container '{}' was successfully created", container_name),
            }),
        )
            .into_response(),
        Err(err) => {
            log::error!("Failed to create container due to: {}", err);

            // Only undo this request's own insert: a config stored earlier must survive
            if config_created_by_request {
                match db_utils::delete_streamer_audio_config(&state.db, &payload.streamer_id).await {
                    Ok(()) => log::info!("Rolled back audio config for audio streamer: {}", payload.streamer_id),
                    Err(e) => log::error!(
                        "Failed to roll back audio config for audio streamer {}: {}",
                        payload.streamer_id, e
                    ),
                }
            }

            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}


#[utoipa::path(
    delete,
    path = "/audio-streamers/{id}",
    params(
        ("id" = Uuid, Path, description = "Simulated audio streamer UUID")
    ),
    responses(
        (status = StatusCode::OK, description = "Successfully deleted target service"),
        (status = StatusCode::NOT_FOUND, description = "Target service not found"),
        (status = StatusCode::INTERNAL_SERVER_ERROR, description = "An error occured"),
    ),
    tag = "Audio Streamers",
    summary = "Delete a simulated audio streamer",
)]
async fn delete_simulated_streamer(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    method: Method,
    matched_path: axum::extract::MatchedPath,

    Path(id): Path<Uuid>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    log::info!(
        "Request from {}: {} {}",
        addr,
        method,
        matched_path.as_str(),
    );

    let container_name = format!("{}-{}", &state.streamer_dckr_container_prefix, id);

    match docker_utils::delete_container(&state.docker, &state.streamer_dckr_container_prefix, id).await {
        Ok(_) => {
            log::info!("Deleted container: {}", container_name);
            StatusCode::OK
        }
        Err(bollard::errors::Error::DockerResponseServerError {
            status_code: 404, ..
        }) => {
            log::info!("Container '{}' NOT FOUND", container_name);
            StatusCode::NOT_FOUND
        }
        Err(err) => {
            log::error!(
                "Failed to delete container {} due to: {}",
                container_name, err
            );
            StatusCode::INTERNAL_SERVER_ERROR
        }
    }

}


#[utoipa::path(
    delete,
    path = "/audio-streamers",
    responses(
        (
            status = StatusCode::OK, body = [Uuid],
            description = "Successfully deleted all services (that simulate audio streamers) and return their UUID list"
        ),
        (status = StatusCode::INTERNAL_SERVER_ERROR, description = "An error occured"),
    ),
    tag = "Audio Streamers",
    summary = "Delete all simulated audio streamers",
)]
async fn delete_all_simulated_streamers(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    method: Method,
    matched_path: axum::extract::MatchedPath,

    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    log::info!(
        "Request from {}: {} {}",
        addr,
        method,
        matched_path.as_str(),
    );

    match docker_utils::delete_all_containers(&state.docker, &state.streamer_dckr_container_prefix).await {
        Ok(streamers) => (StatusCode::OK, Json(streamers)).into_response(),
        Err(err) => {
            log::error!(
                "Failed to delete all services that simulate audio streamers due to: {}",
                err
            );
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

#[utoipa::path(
    get,
    path = "/audio-streamers/{id}/logs",
    params(
        ("id" = Uuid, Path, description = "Simulated audio streamer UUID")
    ),
    responses(
        (status = StatusCode::OK, description = "Server-sent events stream of service logs", content_type = "text/event-stream"),
        (status = StatusCode::INTERNAL_SERVER_ERROR, description = "An error occurred"),
    ),
    tag = "Audio Streamers",
    summary = "Stream service logs over SSE",
    description = "Streams Docker service logs for the simulated audio streamer as Server-Sent Events. Log lines are unnamed events. A Docker failure is sent as a `stream-error` event. An `end` event is always sent last: clients must close the connection on it, otherwise `EventSource` reconnects and replays the full log.",
)]
pub async fn stream_service_logs_sse(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    method: Method,
    matched_path: axum::extract::MatchedPath,

    State(state): State<Arc<AppState>>,
    Path(streamer_id): Path<Uuid>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, (StatusCode, String)> {
    log::info!(
        "Request from {}: {} {}",
        addr,
        method,
        matched_path.as_str(),
    );

    let container_name = format!("{}-{}", state.streamer_dckr_container_prefix, streamer_id);

    let log_options = LogsOptions {
        stdout: true,
        stderr: true,
        follow: true,
        timestamps: true,
        ..Default::default()
    };

    let log_stream = state.docker.logs(&container_name, Some(log_options));

    let stream = log_stream.map(|item| match item {
        Ok(log_output) => {
            let line = match log_output {
                LogOutput::StdOut { message } => String::from_utf8_lossy(&message).to_string(),
                LogOutput::StdErr { message } => {
                    format!("[STDERR] {}", String::from_utf8_lossy(&message))
                }
                _ => String::new(),
            };
            Ok(Event::default().data(line.trim_end()))
        }
        Err(e) => Ok(Event::default()
            // Not named "error": that collides with the native `EventSource` error event.
            .event("stream-error")
            .data(format!("Docker error: {}", e))),
    });

    // The Docker stream finishes when the container stops or doesn't exist. Tell the client, so it
    // closes the connection instead of reconnecting and replaying the full log.
    // Data must not be empty: browsers don't dispatch events without data.
    let end_event = stream::once(async {
        Ok(Event::default().event("end").data("Log stream ended"))
    });
    let stream = stream.chain(end_event);

    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}



#[derive(ToSchema)]
pub struct UploadAudioRequest {
    #[schema(value_type = String, format = Binary)]
    pub file: Vec<u8>,
}


#[derive(Serialize, ToResponse, ToSchema)]

struct AudioConflictResponse {
    pub msg: String,
    pub streamer_ids: Vec<Uuid>,
}

pub async fn get_running_streamers_using_audio(
    state: &AppState,
    file_name: &str,
) -> Result<Vec<Uuid>, String> {
    let streamer_ids = docker_utils::list_streamer_ids(
        &state.docker,
        &state.streamer_dckr_container_prefix,
    )
    .await?;

    let mut running_streamers = Vec::new();

    for streamer_id in streamer_ids {
        let status = docker_utils::get_streamer_status(
            &state.docker,
            &state.streamer_dckr_container_prefix,
            streamer_id,
        )
        .await?;

        // A restarting streamer downloads its audio file again, so it still uses the file.
        if matches!(
            status,
            Some(docker_utils::ContainerStatus::Running | docker_utils::ContainerStatus::Restarting)
        ) {
            if let Some(config) = db_utils::get_streamer_audio_config(
                &state.db,
                &streamer_id,
            )
            .await?
            {
                if config.s3_audio_key == file_name {
                    running_streamers.push(streamer_id);
                }
            }
        }
    }

    Ok(running_streamers)
}


#[utoipa::path(
    post,
    path = "/audio",
    request_body(
        content = UploadAudioRequest,
        content_type = "multipart/form-data",
        description = "Audio file to upload"
    ),
    responses(
        (status = StatusCode::CREATED, body = MsgResponse, description = "Audio file uploaded (created/replaced) successfully"),
        (status = StatusCode::CONFLICT, body = AudioConflictResponse, description = "Cannot modify this file because one or more active audio streamers are currently using it"),
        (status = StatusCode::BAD_REQUEST, body = ErrResponse, description = "Invalid or missing audio file"),
        (status = StatusCode::INTERNAL_SERVER_ERROR, description = "Internal server error occured")
    ),
    tag = "Audio Storage",
    summary = "Upload audio file",
)]
pub async fn upload_audio_handler(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    method: Method,
    matched_path: axum::extract::MatchedPath,

    State(state): State<Arc<AppState>>,
    mut multipart: Multipart,
) -> impl IntoResponse {
    log::info!(
        "Request from {}: {} {}",
        addr,
        method,
        matched_path.as_str(),
    );

    // Actually upload file
    while let Ok(Some(field)) = multipart.next_field().await {
        let file_name = field
            .file_name()
            .map(|s| s.to_string())
            .unwrap_or_else(|| "audio_file".to_string());

        if !is_valid_upload_filename(&file_name) {
            log::warn!("Rejected upload with invalid or unsupported file name: {file_name:?}");
            return (
                StatusCode::BAD_REQUEST,
                Json(ErrResponse {
                    err: "Invalid file name: use a .wav file named only with ASCII letters, digits, '-', '_' and '.' (no '..', max 255 characters)".to_string(),
                }),
            )
                .into_response();
        }

        let running_streamer_ids: Vec<Uuid> = match get_running_streamers_using_audio(&state, &file_name).await {
            Ok(streamer_ids) => streamer_ids,
            Err(err) => {
                log::error!("Failed to get list of audio streamers who are already running with the target audio file: {}", err);
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
        };

        let s3_path = format!("{file_name}");
        let s3_file_already_exists: bool = match s3_utils::file_exists(&state.s3_client, &state.s3_config.bucket, &s3_path).await {
            Ok(is_file) => is_file,
            Err(err) => {
                log::error!("Failed to check S3 key existance: {}", err);
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
        };

        if !running_streamer_ids.is_empty() {
            return (
                StatusCode::CONFLICT,
                Json(AudioConflictResponse {
                    msg: format!("Cannot update file {} because one or more active audio streamers are currently using it", file_name),
                    streamer_ids: running_streamer_ids
                })
            ).into_response();
        }


        let data = match field.bytes().await {
            Ok(bytes) => bytes.to_vec(),
            Err(e) => {
                log::error!("Failed to read file bytes due to: {}", e);
                return (
                    StatusCode::BAD_REQUEST,
                    Json(ErrResponse {
                        err: "Failed to read file bytes".into(),
                    }),
                )
                    .into_response();
            }
        };

        if data.is_empty() {
            return (
                StatusCode::BAD_REQUEST,
                Json(ErrResponse {
                    err: "Uploaded file is empty".to_string(),
                }),
            )
                .into_response();
        }

        // Check the content too: the streamer can only parse WAV
        if !infer::audio::is_wav(&data) {
            return (
                StatusCode::BAD_REQUEST,
                Json(ErrResponse {
                    err: "Provided file is not a valid WAV file".to_string(),
                }),
            )
                .into_response();
        }

        // Magic bytes are not enough: the streamer crash-loops on a WAV that it can't decode
        let (data, validation) = match tokio::task::spawn_blocking(move || {
            let validation = wav_utils::validate_streamable_wav(&data);
            (data, validation)
        })
        .await
        {
            Ok(result) => result,
            Err(err) => {
                log::error!("Validation of '{}' failed to complete due to: {}", file_name, err);
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
        };
        if let Err(err) = validation {
            log::warn!("Rejected upload of '{file_name}': {err}");
            return (StatusCode::BAD_REQUEST, Json(ErrResponse { err })).into_response();
        }

        let duration_seconds = wav_utils::wav_duration_seconds(&data);
        if duration_seconds.is_none() {
            log::warn!("Couldn't compute the duration of '{}' from its WAV header", file_name);
        }

        // Commit the metadata only after S3 accepted the file. The uncommitted row also makes a
        // concurrent upload of the same file wait, so the metadata always matches the stored file.
        let transaction = match state.db.begin().await {
            Ok(transaction) => transaction,
            Err(err) => {
                log::error!("Couldn't start a database transaction due to: {}", err);
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
        };

        if let Err(err) = db_utils::upsert_audio_file(
            &transaction,
            &s3_path,
            data.len() as u64,
            duration_seconds,
        )
        .await
        {
            log::error!("Couldn't store the metadata of '{}' due to: {}", file_name, err);
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }

        if let Err(err) = s3_utils::upload_file(
            &state.s3_client,
            &state.s3_config.bucket,
            &s3_path,
            data,
        )
        .await
        {
            log::error!("Couldn't upload file due to: {}", err);
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }

        if let Err(err) = transaction.commit().await {
            log::error!("Couldn't commit the metadata of '{}' due to: {}", file_name, err);
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }

        let msg = if s3_file_already_exists {
            format!("File {} replaced successfully", file_name)
        } else {
            format!("File {} created successfully", file_name)
        };
        return (
            StatusCode::CREATED,
            Json(MsgResponse::from(&msg))
        ).into_response();
    }

    (
        StatusCode::BAD_REQUEST,
        Json(ErrResponse {
            err: "No file provided in request".to_string(),
        }),
    )
        .into_response()
}



fn is_valid_audio_filename(name: &str) -> bool {
    if name.is_empty() || name.len() > 255 {
        return false;
    }

    if name.contains('/') || name.contains('\\') || name.contains("..") {
        return false;
    }

    let has_safe_chars = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.');

    if !has_safe_chars {
        return false;
    }

    let path = FilePath::new(name);
    match path.extension().and_then(|ext| ext.to_str()) {
        Some(ext) => matches!(
            ext.to_ascii_lowercase().as_str(),
            "mp3" | "wav" | "aac" | "flac" | "ogg" | "m4a" | "opus"
        ),
        None => false,
    }
}

/// Stricter than `is_valid_audio_filename`: the streamer can only parse WAV, while downloads
/// must keep working for files of other formats that are already stored.
fn is_valid_upload_filename(name: &str) -> bool {
    is_valid_audio_filename(name)
        && FilePath::new(name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("wav"))
}


/// Checks the values that can be verified without I/O.
fn validate_audio_config(config: &db_utils::AudioConfig) -> Result<(), String> {
    if !CHUNK_SECONDS_RANGE.contains(&config.chunk_seconds) {
        return Err(format!(
            "chunk_seconds must be between {} and {}",
            CHUNK_SECONDS_RANGE.start(),
            CHUNK_SECONDS_RANGE.end(),
        ));
    }

    if !is_valid_upload_filename(&config.s3_audio_key) {
        return Err("s3_audio_key must be the name of an uploaded .wav file".to_string());
    }

    Ok(())
}


#[derive(Deserialize, IntoParams)]
pub struct FileNameQuery {
    pub file_name: String,
}

#[utoipa::path(
    get,
    path = "/audio",
    params(FileNameQuery),
    responses(
        (
            status = StatusCode::OK,
            content_type = "audio/*",
            body = Vec<u8>,
            description = "Audio file retrieved successfully"
        ),
        (status = StatusCode::BAD_REQUEST, description = "Invalid requested file"),
    ),
    tag = "Audio Storage",
    summary = "Download audio file",
)]
pub async fn download_audio_handler(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    method: Method,
    matched_path: axum::extract::MatchedPath,

    State(state): State<Arc<AppState>>,

    // NOTICE: a serialization error occurs if String is directly used
    Query(query): Query<FileNameQuery>,
) -> impl IntoResponse {
    log::info!(
        "Request from {}: {} {} | file_name='{}'",
        addr,
        method,
        matched_path.as_str(),
        &query.file_name
    );


    let raw_name = query.file_name.trim();

    if !is_valid_audio_filename(raw_name) {
        log::warn!("Rejected invalid or unsupported audio file name: {raw_name}");
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(ErrResponse {
                err: "Invalid file name or unsupported audio extension".to_string(),
            }),
        )
            .into_response();
    }

    let s3_path = format!("{}", raw_name);

    match s3_utils::download_file(
        &state.s3_client,
        &state.s3_config.bucket,
        &s3_path,
    )
    .await
    {
        Ok(data) => {
            // Determine MIME type by extension or fallback to binary stream
            let mime_type: &str = infer::get(&data)
                .map(|kind| kind.mime_type())
                .unwrap_or("application/octet-stream");

            let mut headers = HeaderMap::new();
            if let Ok(val) = HeaderValue::from_str(&mime_type) {
                headers.insert(header::CONTENT_TYPE, val);
            }

            let disposition = format!("inline; filename=\"{}\"", raw_name);
            if let Ok(val) = HeaderValue::from_str(&disposition) {
                headers.insert(header::CONTENT_DISPOSITION, val);
            }

            headers.insert(
                header::CONTENT_LENGTH,
                HeaderValue::from(data.len()),
            );

            (StatusCode::OK, headers, Body::from(data)).into_response()
        }
        Err(err) => {
            log::error!("Couldn't download file due to: {}", err);
            StatusCode::BAD_REQUEST.into_response()
        }
    }
}




#[derive(Serialize, Debug, Clone, Copy, ToSchema)]
pub enum FileSystemType {
    /// Never returned: folders are out of scope. Kept so the API schema stays unchanged.
    #[allow(dead_code)]
    Folder,
    File
}

#[derive(Serialize, Debug, Clone, ToSchema)]
pub struct FileSystemEntry {
    fs_type: FileSystemType,
    name: String,
    /// File size in bytes. `null` for folders.
    size: Option<u64>,
    /// Audio duration in seconds, computed at upload. `null` for folders and for files whose WAV
    /// header doesn't allow computing it.
    duration: Option<f64>,
}


#[derive(Serialize, ToSchema)]
pub struct PageMetadata {
    #[schema(example = 6)]
    pub current_page: u64,

    #[schema(example = 40)]
    pub page_size: u64,

    #[schema(example = 8)]
    pub total_pages: u64,

    #[schema(example = 320)]
    pub total_items: u64,
}


#[derive(Serialize, ToSchema)]
pub struct FileSystemEntriesPage {
    pub metadata: PageMetadata,
    pub items: Vec<FileSystemEntry>,
}

#[derive(Deserialize, Debug, Clone, Copy, Default, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PageSize {
    #[default]
    #[serde(rename = "20")]
    Twenty = 20,

    #[serde(rename = "25")]
    Fourty = 25,
    #[serde(rename = "50")]
    Fifty = 50,
    #[serde(rename = "100")]
    Hundred = 100,
}


impl PageSize {
    pub fn as_u64(&self) -> u64 {
        *self as u64
    }
}

#[derive(Deserialize, Debug, IntoParams, ToSchema)]
#[into_params(parameter_in = Query)]
pub struct PaginationQuery {
    #[schema(minimum = 1, example = 3)]
    pub page: Option<u64>,
    pub page_size: Option<PageSize>,
}



#[utoipa::path(
    get,
    path = "/audio/list",
    params(PaginationQuery),
    responses(
        (status = StatusCode::OK, body = FileSystemEntriesPage, description = "Audio entries list retrieved successfully"),
        (status = StatusCode::BAD_REQUEST, body = ErrResponse, description = "Invalid queyr params"),
        (status = StatusCode::INTERNAL_SERVER_ERROR, description = "Internal error occured")
    ),
    tag = "Audio Storage",
    summary = "List audio entries",
    description = "Lists uploaded audio files, ordered by name, from the metadata stored in PostgreSQL. S3 is not accessed.",
)]
pub async fn list_audio_entries(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    method: Method,
    matched_path: axum::extract::MatchedPath,

    State(state): State<Arc<AppState>>,
    Query(query): Query<PaginationQuery>,
) -> impl IntoResponse {
    log::info!(
        "Request from {}: {} {} | Query: {:?}",
        addr,
        method,
        matched_path.as_str(),
        &query,
    );


    let page = query.page.unwrap_or(1);
    let page_size = query.page_size.unwrap_or_default().as_u64();

    if page == 0 || page_size == 0 {
        return (
            StatusCode::BAD_REQUEST,
           Json(ErrResponse{ err: "page and page_size must be greater than 0".to_string() } )
        ).into_response();
    }

    let (files, total_items) = match db_utils::list_audio_files(&state.db, page, page_size).await {
        Ok(result) => result,
        Err(err) => {
            log::error!("Failed to list audio files due to: {}", err);
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };

    // An empty list still has one (empty) page
    let total_pages = total_items.div_ceil(page_size).max(1);

    let items: Vec<FileSystemEntry> = files
        .into_iter()
        .map(|file| FileSystemEntry {
            fs_type: FileSystemType::File,
            name: file.s3_audio_key,
            size: u64::try_from(file.size_bytes).ok(),
            duration: file.duration_seconds,
        })
        .collect();

    let res = FileSystemEntriesPage {
        metadata: PageMetadata {
            current_page: page,
            page_size: page_size,
            total_pages,
            total_items,
        },
        items,
    };

    (StatusCode::OK, Json(res)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Manually run with: `cargo test generate_openapi_docs -- --ignored`
    #[test]
    #[ignore = "manual: writes docs/openapi.json and docs/openapi.md"]
    fn generate_openapi_docs() {
        let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let json_path = manifest_dir.join("docs/openapi.json");
        let md_path = manifest_dir.join("docs/openapi.md");
        let script_path = manifest_dir.join("scripts/openapi_to_md.py");

        let json = ApiDoc::openapi()
            .to_pretty_json()
            .expect("failed to serialize OpenAPI spec");

        std::fs::write(&json_path, json).expect("failed to write openapi.json");
        println!("OpenAPI spec written to {}", json_path.display());

        let output = std::process::Command::new("python3")
            .arg(&script_path)
            .arg(&json_path)
            .arg("-o")
            .arg(&md_path)
            .output()
            .expect("failed to execute scripts/openapi_to_md.py with python3");

        if !output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            panic!(
                "openapi_to_md.py failed with exit code {:?}:\nSTDOUT:\n{}\nSTDERR:\n{}",
                output.status.code(),
                stdout,
                stderr
            );
        }

        if !output.stderr.is_empty() {
            eprintln!("{}", String::from_utf8_lossy(&output.stderr));
        }

        println!("OpenAPI markdown written to {}", md_path.display());
    }

    /// Verifies that `docs/openapi.json` and `docs/openapi.md` match the REST API documentation (`ApiDoc`).
    /// Runs in CI pipelines to ensure documentation is kept up-to-date.
    #[test]
    fn test_openapi_docs_match_api() {
        let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let json_path = manifest_dir.join("docs/openapi.json");
        let md_path = manifest_dir.join("docs/openapi.md");
        let script_path = manifest_dir.join("scripts/openapi_to_md.py");

        // 1. Verify docs/openapi.json matches ApiDoc::openapi()
        let on_disk_json = std::fs::read_to_string(&json_path).unwrap_or_else(|e| {
            panic!(
                "failed to read {} ({}). Run `cargo test generate_openapi_docs -- --ignored` to generate it.",
                json_path.display(),
                e
            )
        });

        let expected_json = ApiDoc::openapi()
            .to_pretty_json()
            .expect("failed to serialize OpenAPI spec");

        assert_eq!(
            on_disk_json.replace("\r\n", "\n").trim(),
            expected_json.replace("\r\n", "\n").trim(),
            "docs/openapi.json is out of date with the OpenAPI documentation offered by the REST API (ApiDoc). \
             Run `cargo test generate_openapi_docs -- --ignored` to update it."
        );

        // 2. Verify docs/openapi.md matches rendered markdown from openapi_to_md.py
        let on_disk_md = std::fs::read_to_string(&md_path).unwrap_or_else(|e| {
            panic!(
                "failed to read {} ({}). Run `cargo test generate_openapi_docs -- --ignored` to generate it.",
                md_path.display(),
                e
            )
        });

        let output = std::process::Command::new("python3")
            .arg(&script_path)
            .arg(&json_path)
            .output()
            .expect("failed to execute scripts/openapi_to_md.py with python3");

        assert!(
            output.status.success(),
            "scripts/openapi_to_md.py failed with status {:?}:\nSTDOUT:\n{}\nSTDERR:\n{}",
            output.status.code(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );

        let generated_md = String::from_utf8(output.stdout)
            .expect("openapi_to_md.py output was not valid UTF-8");

        assert_eq!(
            on_disk_md.replace("\r\n", "\n").trim(),
            generated_md.replace("\r\n", "\n").trim(),
            "docs/openapi.md is out of date with the rendered OpenAPI documentation. \
             Run `cargo test generate_openapi_docs -- --ignored` to update it."
        );
    }

    #[test]
    fn upload_accepts_wav_filenames() {
        for name in ["church-bells.wav", "1-100038-A-14.wav", "SONG_1.WAV"] {
            assert!(is_valid_upload_filename(name), "{name}");
        }
    }

    #[test]
    fn upload_rejects_unstreamable_or_undownloadable_filenames() {
        for name in ["", "audio_file", ".wav", "my song.wav", "a/b.wav", "a..wav", "song.mp3", "song.ogg", "song.flac"] {
            assert!(!is_valid_upload_filename(name), "{name}");
        }
    }

    fn audio_config(chunk_seconds: u64, s3_audio_key: &str) -> db_utils::AudioConfig {
        db_utils::AudioConfig {
            sample_rate: SampleRate::Rate48000,
            num_channels: ChannelCount::Mono,
            chunk_seconds,
            s3_audio_key: s3_audio_key.to_string(),
        }
    }

    #[test]
    fn test_chunk_seconds_bounds() {
        for (chunk_seconds, is_valid) in [(0, false), (1, true), (60, true), (61, false)] {
            assert_eq!(
                validate_audio_config(&audio_config(chunk_seconds, "a.wav")).is_ok(),
                is_valid,
                "chunk_seconds = {chunk_seconds}"
            );
        }
    }

    #[test]
    fn test_unusable_audio_keys_are_rejected() {
        for key in ["", "a.mp3", "../a.wav", "a b.wav"] {
            assert!(validate_audio_config(&audio_config(1, key)).is_err(), "key = {key:?}");
        }
    }
}
