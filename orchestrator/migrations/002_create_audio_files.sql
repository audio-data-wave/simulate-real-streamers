CREATE TABLE IF NOT EXISTS audio_files (
    -- COLLATE "C" keeps the byte order of names, whatever the database locale is
    s3_audio_key TEXT COLLATE "C" PRIMARY KEY,
    size_bytes BIGINT NOT NULL CHECK (size_bytes >= 0),
    duration_seconds DOUBLE PRECISION CHECK (duration_seconds >= 0)
);
