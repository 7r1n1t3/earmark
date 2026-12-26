-- The session table is not here: the session store migrates its own.
--
-- Every `hash` is the SHA-256 of a token or code; the value itself is never
-- stored. Deleting a row that owns files does not delete the stored audio.

CREATE EXTENSION IF NOT EXISTS citext;

CREATE TABLE users (
    id             uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    email          citext NOT NULL UNIQUE,
    name           text NOT NULL,
    -- Null for accounts that only sign in with Google.
    password_hash  text,
    is_admin       boolean NOT NULL DEFAULT false,
    locale         text NOT NULL DEFAULT 'en'
                   CHECK (locale IN ('en', 'de', 'fr', 'es', 'it', 'pt', 'nl')),
    stream_format  text NOT NULL DEFAULT 'mp3'
                   CHECK (stream_format IN ('mp3', 'original')),
    totp_on_google boolean NOT NULL DEFAULT false,
    -- Changing it ends the user's sessions. 16 random bytes.
    session_key    bytea NOT NULL DEFAULT uuid_send(gen_random_uuid())
);

CREATE TABLE oauth_identities (
    user_id  uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    provider text NOT NULL,
    subject  text NOT NULL,
    UNIQUE (provider, subject)
);
CREATE INDEX ON oauth_identities (user_id);

CREATE TABLE totp (
    user_id      uuid PRIMARY KEY REFERENCES users ON DELETE CASCADE,
    -- Encrypted with auth.secret_key.
    secret_enc   bytea NOT NULL,
    confirmed_at timestamptz,
    -- The last accepted time step, so a code cannot be replayed.
    last_step    bigint
);

CREATE TABLE recovery_codes (
    user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    hash    bytea NOT NULL CHECK (octet_length(hash) = 32),
    used_at timestamptz,
    PRIMARY KEY (user_id, hash)
);

CREATE TABLE invites (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    email      citext NOT NULL,
    hash       bytea NOT NULL UNIQUE CHECK (octet_length(hash) = 32),
    locale     text NOT NULL
               CHECK (locale IN ('en', 'de', 'fr', 'es', 'it', 'pt', 'nl')),
    expires_at timestamptz NOT NULL,
    used_at    timestamptz
);

CREATE TABLE email_tokens (
    user_id    uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    hash       bytea PRIMARY KEY CHECK (octet_length(hash) = 32),
    expires_at timestamptz NOT NULL,
    used_at    timestamptz
);
CREATE INDEX ON email_tokens (user_id);

CREATE TABLE groups (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_id   uuid NOT NULL REFERENCES users,
    parent_id  uuid REFERENCES groups ON DELETE CASCADE CHECK (parent_id <> id),
    name       text NOT NULL,
    -- Null means the parent's colour.
    color      text,
    note       text NOT NULL DEFAULT '',
    deleted_at timestamptz
);
CREATE INDEX ON groups (owner_id);
CREATE INDEX ON groups (parent_id);

CREATE TABLE share_links (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    group_id   uuid NOT NULL REFERENCES groups ON DELETE CASCADE,
    role       text NOT NULL CHECK (role IN ('reader', 'editor')),
    hash       bytea NOT NULL UNIQUE CHECK (octet_length(hash) = 32),
    expires_at timestamptz,
    revoked_at timestamptz
);
CREATE INDEX ON share_links (group_id);

-- Owners are groups.owner_id, not memberships.
CREATE TABLE memberships (
    group_id uuid NOT NULL REFERENCES groups ON DELETE CASCADE,
    user_id  uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    role     text NOT NULL CHECK (role IN ('reader', 'editor')),
    PRIMARY KEY (group_id, user_id)
);
CREATE INDEX ON memberships (user_id);

CREATE TABLE items (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    group_id   uuid NOT NULL REFERENCES groups ON DELETE CASCADE,
    added_by   uuid NOT NULL REFERENCES users,
    kind       text NOT NULL CHECK (kind IN ('file', 'entry')),
    -- A label such as Album, EP, Song or FLAC; the user may type their own.
    type       text NOT NULL,
    title      text NOT NULL,
    artist     text NOT NULL DEFAULT '',
    year       integer,
    -- The MusicBrainz id and what it identifies.
    mbid       uuid,
    entity     text CHECK (entity IN ('release-group', 'recording')),
    cover_url  text,
    created_at timestamptz NOT NULL DEFAULT now(),
    deleted_at timestamptz
);
CREATE INDEX ON items (group_id);

CREATE TABLE item_links (
    item_id uuid NOT NULL REFERENCES items ON DELETE CASCADE,
    label   text NOT NULL,
    url     text NOT NULL,
    -- A link to the release itself, rather than a search.
    direct  boolean NOT NULL
);
CREATE INDEX ON item_links (item_id);

CREATE TABLE comments (
    item_id    uuid NOT NULL REFERENCES items ON DELETE CASCADE,
    user_id    uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    body       text NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (item_id, user_id)
);

-- A row always describes audio that is in storage.
CREATE TABLE files (
    id       uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    item_id  uuid NOT NULL REFERENCES items ON DELETE CASCADE,
    variant  text NOT NULL CHECK (variant IN ('original', 'mp3')),
    path     text NOT NULL,
    bytes    bigint NOT NULL CHECK (bytes >= 0),
    sha256   bytea NOT NULL CHECK (octet_length(sha256) = 32),
    mime     text NOT NULL,
    -- Seconds; unknown, like the waveform, until processing has run.
    duration double precision,
    peaks    real[],
    status   text NOT NULL DEFAULT 'preparing'
             CHECK (status IN ('preparing', 'ready', 'failed')),
    UNIQUE (item_id, variant)
);

CREATE TABLE uploads (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id    uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    group_id   uuid NOT NULL REFERENCES groups ON DELETE CASCADE,
    filename   text NOT NULL,
    size       bigint NOT NULL CHECK (size > 0),
    received   bigint NOT NULL DEFAULT 0 CHECK (received BETWEEN 0 AND size),
    expires_at timestamptz NOT NULL
);
CREATE INDEX ON uploads (group_id);

CREATE TABLE jobs (
    id        uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    kind      text NOT NULL,
    payload   jsonb NOT NULL,
    attempts  integer NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    run_after timestamptz NOT NULL DEFAULT now(),
    locked_at timestamptz,
    error     text
);
CREATE INDEX ON jobs (run_after);

CREATE TABLE catalogue_cache (
    key        text PRIMARY KEY,
    body       jsonb NOT NULL,
    fetched_at timestamptz NOT NULL DEFAULT now()
);
