//! SeaORM entity for the `audio_files` table.
//! The schema is owned by `crate::migrations` and CHECK constraints are enforced by Postgres.

use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "audio_files")]
pub struct Model {
    /// S3 object key, equal to the file name
    #[sea_orm(primary_key, auto_increment = false)]
    pub s3_audio_key: String,
    /// BIGINT, >= 0
    pub size_bytes: i64,
    /// DOUBLE PRECISION, >= 0. `NULL` when the WAV header doesn't allow computing it
    pub duration_seconds: Option<f64>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
