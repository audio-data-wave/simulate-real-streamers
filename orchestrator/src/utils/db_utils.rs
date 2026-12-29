use sea_orm::{
    ActiveValue::Set, ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbErr,
    EntityTrait, PaginatorTrait, QueryOrder, SqlErr, sea_query::OnConflict,
};
use sea_orm_migration::MigratorTrait;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::Duration;
use tokio::time::sleep;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::entities::{audio_configs, audio_files};
use crate::migrations::Migrator;
use crate::{ChannelCount, NumChannelsType, SampleRate, SampleRateType};

#[derive(Serialize, Deserialize, Debug, Clone, ToSchema)]
pub struct AudioConfig {
    #[schema(value_type = SampleRateType)]
    pub sample_rate: SampleRate,
    #[schema(value_type = NumChannelsType)]
    pub num_channels: ChannelCount,
    #[schema(minimum = 1, maximum = 60)]
    pub chunk_seconds: u64,
    pub s3_audio_key: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CreateConfigError {
    AlreadyExists,
    /// A value cannot be represented in the DB column (e.g. `chunk_seconds` > i64::MAX)
    OutOfRange(String),
    Database(String),
}

impl fmt::Display for CreateConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyExists => write!(f, "Audio streamer audio config already exists"),
            Self::OutOfRange(err) => write!(f, "Value out of range: {}", err),
            Self::Database(err) => write!(f, "Database error: {}", err),
        }
    }
}

impl TryFrom<audio_configs::Model> for AudioConfig {
    type Error = String;

    fn try_from(row: audio_configs::Model) -> Result<Self, Self::Error> {
        let sample_rate = match row.sample_rate {
            8000 => SampleRate::Rate8000,
            12000 => SampleRate::Rate12000,
            16000 => SampleRate::Rate16000,
            24000 => SampleRate::Rate24000,
            48000 => SampleRate::Rate48000,
            other => return Err(format!("Unsupported sample_rate stored in DB: {}", other)),
        };
        let num_channels = match row.num_channels {
            1 => ChannelCount::Mono,
            2 => ChannelCount::Stereo,
            other => return Err(format!("Unsupported num_channels stored in DB: {}", other)),
        };
        let chunk_seconds = u64::try_from(row.chunk_seconds)
            .map_err(|_| format!("Negative chunk_seconds stored in DB: {}", row.chunk_seconds))?;

        Ok(Self {
            sample_rate,
            num_channels,
            chunk_seconds,
            s3_audio_key: row.s3_audio_key,
        })
    }
}

/// Connects to Postgres (retrying until it is reachable), then applies pending migrations.
/// Panics if migrations fail, since the orchestrator cannot serve requests without its schema.
pub async fn connect_and_migrate(url: &str) -> DatabaseConnection {
    const RECONNECTION_BACKOFF_SECONDS: u64 = 3;

    let db = loop {
        log::info!("Trying to connect to Postgres");

        match Database::connect(ConnectOptions::new(url)).await {
            Ok(db) => break db,
            Err(e) => {
                log::error!(
                    "Couldn't connect to Postgres due to: {}. Retrying in {} seconds",
                    e,
                    RECONNECTION_BACKOFF_SECONDS
                );
            }
        }

        sleep(Duration::from_secs(RECONNECTION_BACKOFF_SECONDS)).await;
    };

    Migrator::up(&db, None)
        .await
        .expect("Failed to apply database migrations");
    log::info!("Database migrations applied");

    db
}

pub async fn create_streamer_audio_config(
    db: &DatabaseConnection,
    streamer_id: &Uuid,
    config: &AudioConfig,
) -> Result<(), CreateConfigError> {
    let chunk_seconds = i64::try_from(config.chunk_seconds)
        .map_err(|_| CreateConfigError::OutOfRange(format!("chunk_seconds must be <= {}", i64::MAX)))?;

    let row = audio_configs::ActiveModel {
        streamer_id: Set(*streamer_id),
        sample_rate: Set(config.sample_rate as u32 as i32),
        num_channels: Set(config.num_channels as u8 as i16),
        chunk_seconds: Set(chunk_seconds),
        s3_audio_key: Set(config.s3_audio_key.clone()),
    };

    // A primary key collision is the "config is immutable once written" guarantee
    match audio_configs::Entity::insert(row).exec_without_returning(db).await {
        Ok(_) => Ok(()),
        Err(err) => match err.sql_err() {
            Some(SqlErr::UniqueConstraintViolation(_)) => Err(CreateConfigError::AlreadyExists),
            _ => Err(CreateConfigError::Database(err.to_string())),
        },
    }
}

pub async fn get_streamer_audio_config(
    db: &DatabaseConnection,
    streamer_id: &Uuid,
) -> Result<Option<AudioConfig>, String> {
    let row = audio_configs::Entity::find_by_id(*streamer_id)
        .one(db)
        .await
        .map_err(|e: DbErr| format!("Postgres SELECT error: {}", e))?;

    row.map(AudioConfig::try_from).transpose()
}

/// Compensates `create_streamer_audio_config` when the launch that followed it failed.
pub async fn delete_streamer_audio_config(
    db: &DatabaseConnection,
    streamer_id: &Uuid,
) -> Result<(), String> {
    audio_configs::Entity::delete_by_id(*streamer_id)
        .exec(db)
        .await
        .map(|_| ())
        .map_err(|e: DbErr| format!("Postgres DELETE error: {}", e))
}

/// Stores the metadata of an uploaded audio file, replacing the one of a previous upload.
pub async fn upsert_audio_file(
    db: &impl ConnectionTrait,
    s3_audio_key: &str,
    size_bytes: u64,
    duration_seconds: Option<f64>,
) -> Result<(), String> {
    let size_bytes = i64::try_from(size_bytes)
        .map_err(|_| format!("size_bytes must be <= {}", i64::MAX))?;

    let row = audio_files::ActiveModel {
        s3_audio_key: Set(s3_audio_key.to_string()),
        size_bytes: Set(size_bytes),
        duration_seconds: Set(duration_seconds),
    };

    audio_files::Entity::insert(row)
        .on_conflict(
            OnConflict::column(audio_files::Column::S3AudioKey)
                .update_columns([
                    audio_files::Column::SizeBytes,
                    audio_files::Column::DurationSeconds,
                ])
                .to_owned(),
        )
        .exec_without_returning(db)
        .await
        .map(|_| ())
        .map_err(|e: DbErr| format!("Postgres UPSERT error: {}", e))
}

/// Returns one page (1-based) of audio files ordered by name, and the total number of files.
pub async fn list_audio_files(
    db: &DatabaseConnection,
    page: u64,
    page_size: u64,
) -> Result<(Vec<audio_files::Model>, u64), String> {
    let paginator = audio_files::Entity::find()
        .order_by_asc(audio_files::Column::S3AudioKey)
        .paginate(db, page_size);

    let totals = paginator
        .num_items_and_pages()
        .await
        .map_err(|e: DbErr| format!("Postgres COUNT error: {}", e))?;

    // Also keeps the SQL offset of an arbitrarily large page number from overflowing
    if page == 0 || page > totals.number_of_pages {
        return Ok((Vec::new(), totals.number_of_items));
    }

    let files = paginator
        .fetch_page(page - 1)
        .await
        .map_err(|e: DbErr| format!("Postgres SELECT error: {}", e))?;

    Ok((files, totals.number_of_items))
}
