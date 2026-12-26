# Music library: web app design

Dec 26, 2026 · @7r1n1t3

A private, invite-only web app for keeping colour-coded music groups and sharing them by link. It uses a Rust (axum) backend, a Svelte frontend, Postgres, and a Hetzner Storage Box for audio.

## Goals

- Groups and subgroups with a name, colour and description
- MP3, FLAC and WAV uploads with waveforms, playable on computers and phones
- Catalogue and custom entries that link to streaming services and are never playable
- Sharing a group by link, as reader or editor
- Password sign-in with 2FA, plus optional Google sign-in
- Under 100 tracks at launch, with room to grow without a rewrite

## Not in this version

- Open sign-up or public, account-free links
- Native mobile apps or offline playback
- Live co-editing: others’ changes appear when the view reloads

## Architecture

One Rust program serves the built Svelte app and the API, and runs the background jobs. It sits on a Hetzner Cloud server in the same region as the box, with Postgres beside it and Caddy in front for HTTPS.

Request flow: the browser (computer or phone) talks to the Rust app behind Caddy. The app serves the Svelte pages and API, handles sign-in and permissions, runs the ffmpeg conversion worker and keeps an audio disk cache. It connects to Postgres, the Storage Box (SFTP), the email server, Google sign-in and MusicBrainz. Every audio byte goes through the app.

Browser · computer, phone\
Rust app behind Caddy · Svelte pages and API · sign-in and permissions · conversion worker, ffmpeg · audio disk cache\
Postgres\
Storage Box · audio over SFTP\
Your email server\
Google sign-in\
MusicBrainz

| Approach | Trade-off | Verdict |
| --- | --- | --- |
| One program: web, API and worker | Simplest to deploy; a heavy conversion shares the CPU with requests | Chosen, with one conversion at a time |
| Separate API and worker programs | Scales further; more to deploy and monitor | Later, if needed: jobs are already queued in Postgres |
| Object storage instead of the box | Browsers could fetch audio directly; differs from your storage choice | Kept possible behind the storage interface |

- **Frontend:** SvelteKit built as static files, same origin as the API. TypeScript types are generated from the Rust types.
- **Database:** sqlx 0.8, to match the released session store used with axum-login 0.18.
- **Storage:** SFTP to the box with an SSH key, at most 6 pooled connections of the 10 allowed. On a server that already has the box mounted, `storage.path` names a folder on the mount instead (added at first deployment).

## Sign-in and 2FA

Only the admin (you) can invite people. The first admin account is created from the command line on the server.

1. An invite email carries a single-use link that expires.
2. The person sets a password and enrols an authenticator app, or signs up with Google. A Google sign-up needs a verified address that matches the invite.
3. On later password sign-ins, the session counts as signed in only after the 6-digit code or a one-time recovery code.

- 2FA is required for password accounts and optional for Google sign-ins. Anyone can turn it on for Google in account settings, enrolling an authenticator then if they have none, and is asked for a code there too.
- Google is linked only through an invite or from account settings, never by matching email alone. Linking or unlinking from settings, and turning 2FA for Google off, need a 2FA or recovery code.
- A Google-only user enrolling an authenticator from settings first signs in with Google again.
- Passwords are hashed with Argon2; authenticator secrets are encrypted in the database.
- Sign-in, code and reset attempts are rate limited. Each account gets at most 10 wrong 2FA codes in 15 minutes, across sign-ins. Changing a password ends other sessions.
- A password reset keeps 2FA. If the codes are lost too, the admin resets it.
- Session cookies are HttpOnly, Secure and SameSite=Lax, and every change request has its origin checked.

## Sharing and permissions

A group’s owner creates a reader link or an editor link. An invited person opens it, signs in and becomes a member. A share covers all subgroups.

| Action | Owner | Editor | Reader |
| --- | --- | --- | --- |
| View, play, open links | Yes | Yes | Yes |
| Write their own comment | Yes | Yes | Yes |
| Add and edit items | Yes | Yes | No |
| Remove items | Any | Own only | No |
| Change groups, share, manage members | Yes | No | No |
| Empty the trash | Yes | No | No |

Removed items and groups stay in the trash for 30 days. Whoever may remove an item may restore it; only owners restore groups. Where someone has two roles through nested shares, the higher one applies. The server checks permission on every request, including each audio request.

## Data model

| Table | Holds |
| --- | --- |
| users | Email, name, password hash, admin flag, playback format |
| oauth\_identities | Google account linked to a user |
| totp, recovery\_codes | 2FA secret and hashed one-time codes |
| invites, email\_tokens | Hashed single-use tokens with expiry |
| sessions | Server-side sessions |
| groups | Owner, parent group, name, colour, description, trash date |
| share\_links, memberships | Link role, expiry and revocation; who has which role |
| items | Group, who added it, file or entry, title, artist, year, type, trash date |
| item\_links | Streaming and RYM links for entries |
| comments | One per person per item |
| files | Original and MP3 versions, path, size, checksum, duration, waveform |
| uploads, jobs | Resumable upload progress; conversion, email and purge queue |
| catalogue\_cache | Saved MusicBrainz responses |

Access tokens are stored only as hashes. Audio never goes into Postgres.

## Uploads and streaming

1. The browser uploads in chunks to the server’s disk and can resume after a dropped connection.
2. The server checks that the content really is MP3, FLAC or WAV, within the configured size limit.
3. The original goes to the box. The worker reads tags, computes the waveform and, for FLAC and WAV, makes a variable-bitrate MP3 (about 245 kbps) with ffmpeg.
4. Until the MP3 is ready, the item shows “preparing” and plays the original.

- **Playback:** MP3 by default. Each user can switch to the original in settings or in the player. Uploaded MP3s are never re-encoded.
- **Delivery:** the server streams with seeking support and keeps recently played files in a size-limited disk cache.
- **Phones:** responsive layout, installable to the home screen, lock-screen controls.

## Catalogue

The server queries MusicBrainz, at no more than one request a second, and caches results. Direct links come from MusicBrainz; other services get search links. RYM is link-only.

## Languages

The interface and all emails come in English, German, French, Spanish, Italian, Portuguese and Dutch.

- The language follows the user’s setting, or the browser before sign-in. English fills any missing text.
- An invite is sent in the language the admin picks for it.
- Dates, numbers and plurals follow the chosen language.
- Names, descriptions, comments and catalogue data stay as written.
- Adding a language means adding one message file for the web app and one for emails.
- Translations are drafted by Claude and should be checked by a native speaker.

## Configuration

Settings live in a TOML file. Environment variables override it, so secrets can stay out of the file.

```toml
[server]
public_url = "https://music.example.com"

[database]
url = "postgres://app@localhost/music"

[email]
smtp_host = "mail.example.com"
smtp_port = 587
tls = "starttls"          # or "tls"
username = "noreply@example.com"
password = ""             # or APP__EMAIL__PASSWORD
from = "Music Library <noreply@example.com>"

[auth]
invite_expiry_hours = 72
reset_expiry_minutes = 30
secret_key = ""           # encrypts 2FA secrets

[auth.google]             # leave out to disable Google sign-in
client_id = ""
client_secret = ""

[storage]
host = "uXXXXXX.your-storagebox.de"
user = "uXXXXXX"
ssh_key_path = "/etc/music/storage_key"
max_connections = 6
cache_dir = "/var/cache/music"
cache_max_gb = 10
max_upload_mb = 500

[catalogue]
contact = "you@example.com"   # sent to MusicBrainz
```

The program refuses to start on a missing or invalid setting. A command sends a test email.

## Deployment and backups

- Docker Compose runs the app, Postgres and Caddy.
- An encrypted database dump goes to the box nightly, with a written and tested restore procedure.
- The box holds the only copy of the audio. A second copy elsewhere is recommended and is outside this version.

## Build order

Each stage ends with something you can run and try.

1. **Skeleton:** axum and SvelteKit, configuration, database migrations, Docker Compose.
2. **Accounts:** invites, passwords, 2FA, reset emails, Google.
3. **Library:** groups, entries, comments, catalogue search.
4. **Audio:** resumable upload, Storage Box, conversion, waveforms, player.
5. **Sharing:** links, roles, trash.
6. **Finish:** phone install, database backups, deployment guide.

Tests run against a real Postgres. Every cell of the permissions table and every sign-in path gets one. Storage is tested against a local folder, then once against your box.

## My calls for you to check

- Only owners can create, rename, move or delete groups and subgroups
- Editors can edit other people’s items, but remove only their own
- Readers can comment
- Revoking a share link stops new joins; existing members are removed separately
- Trash is kept 30 days
- Upload limit of 500 MB per file
- Inter remains the only font, as in the single-file app
