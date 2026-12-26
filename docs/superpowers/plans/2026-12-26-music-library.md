# Music Library Web App Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An invite-only, multilingual web app for colour-coded music groups with uploads, catalogue links, 2FA sign-in and link sharing.

**Architecture:** One Rust program serves the static SvelteKit build and the JSON API and runs a Postgres-backed job worker. Audio lives on a Hetzner Storage Box over SFTP and is always streamed through the app.

**Tech Stack:** Rust, axum 0.8, axum-login 0.18, tower-sessions 0.14, tower-sessions-sqlx-store 0.15, sqlx 0.8, oauth2 5, password-auth, totp-rs, lettre, lofty, opendal (`services-sftp`, `services-fs`), rust-i18n, ts-rs; SvelteKit 2, Svelte 5, Paraglide JS, Vitest, Playwright; Postgres, ffmpeg, Caddy, Docker Compose.

**Spec:** `docs/superpowers/specs/2026-12-26-music-library-design.md` (the approved design). UI and behaviour reference: `docs/reference/prototype.html`.

## Global Constraints

- Sign-up only by invite; only the admin invites.
- Locales: `en`, `de`, `fr`, `es`, `it`, `pt`, `nl`; `en` is the fallback. No user-facing literal outside message files.
- API errors are `{"code": "snake_case_code"}`; the client translates them.
- Inter is the only font, self-hosted.
- Only uploaded files are playable. Catalogue and custom entries only link out.
- MP3 is the default stream; MP3 uploads are never re-encoded; FLAC/WAV get `libmp3lame -q:a 0`.
- At most 6 SFTP connections. MusicBrainz at most 1 request per second. One conversion at a time.
- 500 MB upload limit (configurable). Trash 30 days. Invite 72 h, reset 30 min.
- Cookies HttpOnly, Secure, SameSite=Lax; state-changing requests require a matching `Origin`.
- Tokens stored only as SHA-256 hashes. TOTP secrets encrypted with `auth.secret_key`.
- Non-members get 404 for a group or item, never 403.
- Commit messages follow Conventional Commits, checked with cocogitto (`cog`). No attribution trailers.

## Review Focus

1. File names with umlauts, Japanese, slashes or 300 characters: stored under generated ids, title kept (Task 11).
2. Dropped or repeated upload chunk: `409` with the real offset, file never corrupted (Task 11).
3. Storage Box unreachable: `503 storage_unavailable`, jobs retry, no row left pointing at a missing file (Tasks 11, 12).
4. Member removed while playing: the next range request returns 404 (Task 14).
5. Reused 2FA code or slightly wrong phone clock: replay rejected, one time step of drift accepted (Task 5).

## File Structure

```
server/src/  main.rs config.rs state.rs error.rs i18n.rs mail.rs perm.rs storage.rs
             auth/{mod,password,totp,invite,google}.rs
             api/{groups,items,comments,catalogue,uploads,stream,share,me}.rs
             jobs/{mod,process_audio,purge}.rs
server/migrations/   server/locales/   server/tests/{common/mod.rs, *.rs}
web/src/lib/{api,player,types}/   web/src/routes/   web/messages/{locale}.json   web/e2e/
deploy/{Dockerfile,compose.yml,Caddyfile,backup.sh}   config.example.toml
```

All `cargo` commands run in `server/`, all `npm` commands in `web/`. Server tests use `#[sqlx::test]` against `DATABASE_URL`.

---

### Task 1: Skeleton and configuration

**Files:** Create `server/Cargo.toml`, `src/{main,config,error}.rs`, `web/` (SvelteKit, `adapter-static`, SPA fallback), `config.example.toml`, `deploy/compose.dev.yml` (Postgres for development). Test `server/tests/config.rs`. Keep the existing `docs/` folder.

**Interfaces:** Produces `Config::load(path: &Path) -> Result<Config, ConfigError>` with sections exactly as in the spec's TOML; env override `APP__SECTION__KEY`. `AppError(StatusCode, &'static str)` implements `IntoResponse`.

- [ ] Write tests:
```rust
#[test] fn env_overrides_file() { /* APP__EMAIL__PASSWORD=s3 */ assert_eq!(cfg.email.password, "s3"); }
#[test] fn missing_secret_key_is_named() { assert!(err.to_string().contains("auth.secret_key")); }
#[test] fn google_section_is_optional() { assert!(cfg.auth.google.is_none()); }
```
- [ ] `cargo test --test config`; expect FAIL (no `Config`).
- [ ] Pin `tower-sessions-sqlx-store = "=0.15.0"` (0.15.1 needs tower-sessions-core 0.15, which `axum-login` 0.18 does not use). Stay on SvelteKit 2 (`^2`).
- [ ] Implement with the `figment` crate; `main` serves `GET /api/health` and `web/build` with SPA fallback.
- [ ] `cargo test && (cd ../web && npm run build)`; expect PASS. Commit.

### Task 2: Schema and test harness

**Files:** Create `server/migrations/0001_init.sql`, `src/state.rs`, `tests/common/mod.rs`, `tests/schema.rs`.

**Interfaces:** Produces the tables (uuid ids, `timestamptz`, `citext` emails):
`users(id,email unique,name,password_hash null,is_admin,locale,stream_format,totp_on_google,session_key bytea)`, `oauth_identities(user_id,provider,subject; unique(provider,subject))`, `totp(user_id pk,secret_enc,confirmed_at null,last_step null)`, `recovery_codes(user_id,hash,used_at)`, `invites(id,email,hash,locale,expires_at,used_at)`, `email_tokens(user_id,hash,expires_at,used_at)`, `groups(id,owner_id,parent_id,name,color null,note,deleted_at)`, `share_links(id,group_id,role,hash,expires_at null,revoked_at)`, `memberships(group_id,user_id,role; pk)`, `items(id,group_id,added_by,kind,type,title,artist,year,mbid,entity,cover_url,created_at,deleted_at)`, `item_links(item_id,label,url,direct)`, `comments(item_id,user_id,body,updated_at; pk(item_id,user_id))`, `files(id,item_id,variant,path,bytes,sha256,mime,duration,peaks real[],status)`, `uploads(id,user_id,group_id,filename,size,received,expires_at)`, `jobs(id,kind,payload jsonb,attempts,run_after,locked_at,error)`, `catalogue_cache(key pk,body jsonb,fetched_at)`. The session table comes from the session store's own migration, run at startup and by the harness.
`TestApp::spawn(pool: PgPool) -> TestApp` with `client() -> Client` (cookie jar), `admin() -> Client`, `member(email: &str) -> Client`, `mail() -> Vec<SentMail>`; fs storage in a temp dir.

- [ ] Write tests: inserting a second `user@x.com` as `User@X.com` fails; deleting a group row cascades to items, comments and files rows.
- [ ] `cargo test --test schema`; expect FAIL. Write the migration and harness; expect PASS. Commit.

### Task 3: Languages

**Files:** Create `server/src/i18n.rs`, `server/locales/*.yml`, `web/messages/{en,de,fr,es,it,pt,nl}.json`, Paraglide setup, `web/src/lib/i18n.test.ts`, `server/tests/i18n.rs`.

**Interfaces:** Produces `enum Locale { En, De, Fr, Es, It, Pt, Nl }`, `Locale::negotiate(user: Option<&str>, accept_language: Option<&str>) -> Locale`, `t(locale: Locale, key: &str) -> String`; in the web app, Paraglide `m.<key>()` and `setLocale(code)`.

- [ ] Write tests:
```rust
assert_eq!(Locale::negotiate(None, Some("de-AT,de;q=0.9,en;q=0.5")), Locale::De);
assert_eq!(Locale::negotiate(Some("fr"), Some("de")), Locale::Fr);
assert_eq!(Locale::negotiate(None, Some("ja")), Locale::En);
```
and, in both languages' suites, "every locale file has exactly the keys of `en`" and "placeholders match `en`".
- [ ] `cargo test --test i18n && npm test`; expect FAIL, implement, expect PASS. Commit.

Every later task adds its strings to all seven files; these parity tests enforce it.

### Task 4: Passwords and sessions

**Files:** Create `src/auth/{mod,password}.rs`, `src/api/me.rs`, `tests/auth.rs`.

**Interfaces:** Produces `Backend: AuthnBackend<User = User>`; `User::session_auth_hash` returns `session_key`. CLI `app create-admin <email>`. `POST /api/auth/login {email,password}` → `{"next":"totp"|"enroll"|"done"}`; `POST /api/auth/logout`; `GET|PATCH /api/me {name,locale,stream_format}`. Extractor `AuthUser(User)`.

- [ ] Write tests: wrong password and unknown email both give `401 bad_credentials`; correct password gives `next=="enroll"` and `GET /api/me` still 401; POST with a foreign `Origin` gives `403 bad_origin`; the 11th failed login in 15 minutes gives `429 too_many_attempts`.
- [ ] `cargo test --test auth`; FAIL, implement (pending user id held in session for 5 minutes; `auth_session.login` only after all factors), PASS. Commit.

### Task 5: 2FA

**Files:** Create `src/auth/totp.rs`, `tests/totp.rs`.

**Interfaces:** `POST /api/auth/totp/enroll` → `{otpauth_url, secret}`; `POST /api/auth/totp/confirm {code}` → `{recovery_codes: [String; 10]}`; `POST /api/auth/totp/verify {code}` (6-digit or recovery). CLI `app reset-2fa <email>`. `fn check_code(secret: &[u8], code: &str, now: u64, last_step: Option<u64>) -> Option<u64>`. The 11th wrong code for one account within 15 minutes, counted across logins, gives `429 too_many_attempts`.

- [ ] Write tests:
```rust
assert!(check_code(&s, &code_at(T - 30), T, None).is_some());
assert!(check_code(&s, &code_at(T - 90), T, None).is_none());
let step = check_code(&s, &code_at(T), T, None).unwrap();
assert!(check_code(&s, &code_at(T), T, Some(step)).is_none());
```
plus: a recovery code works once; 5 wrong codes discard the pending login; signing in again does not reset the per-account limit.
- [ ] `cargo test --test totp`; FAIL, implement (30 s step, skew 1, secret sealed with XChaCha20-Poly1305), PASS. Commit.

### Task 6: Invites, reset and email

**Files:** Create `src/mail.rs`, `src/auth/invite.rs`, `src/jobs/mod.rs`, `tests/invite.rs`.

**Interfaces:** `trait Mailer { async fn send(&self, to: &str, locale: Locale, mail: Mail) -> Result<()> }`; `enum Mail { Invite{url}, Reset{url} }`. `POST /api/admin/invites {email,locale}`; `POST /api/auth/invite/{token} {name,password}`; `POST /api/auth/reset {email}`; `POST /api/auth/reset/{token} {password}`; `POST /api/me/password`. CLI `app mail-test <to>`. Produces `Jobs::enqueue(kind, payload)`; the worker claims with `FOR UPDATE SKIP LOCKED`, backoff 1, 5, 30 min.

- [ ] Write tests: non-admin invite gives 404; invite mail for `de` has the German subject; token works once and fails after 72 h (`invite_invalid`); reset for an unknown email returns 200 and sends nothing; the 6th reset request for one address within an hour sends nothing; after a reset, older sessions get 401 and TOTP is still required; password under 10 characters gives `password_too_short`.
- [ ] `cargo test --test invite`; FAIL, implement (lettre, `starttls` or `tls` from config; sending goes through `jobs`), PASS. Commit.

### Task 7: Google sign-in

**Files:** Create `src/auth/google.rs`, `tests/google.rs` (fake provider on a local port; endpoints injectable).

**Interfaces:** `GET /api/auth/google/start?invite=<token>`; `GET /api/auth/google/callback`; `POST /api/me/google/link`; `DELETE /api/me/google`. 2FA is optional for Google sign-ins: `PATCH /api/me {totp_on_google}` turns it on or off, and `totp/enroll` and `totp/confirm` also serve a signed-in user with no authenticator. Turning it on without a confirmed authenticator gives `totp_not_enrolled`.

- [ ] Write tests: uninvited Google user gets `invite_required`; `email_verified=false` is refused; invite `Ann@x.com` accepts Google `ann@x.com`; an existing password account with the same email is not auto-linked; wrong `state` is refused; with `totp_on_google` the callback leads to `next=totp`; without it the user is signed in; a Google-only user can enrol and turn it on; cannot unlink if no password is set; routes are 404 without `[auth.google]`.
- [ ] `cargo test --test google`; FAIL, implement (oauth2 with PKCE, then the userinfo endpoint), PASS. Commit.

### Task 8: Groups and permissions

**Files:** Create `src/perm.rs`, `src/api/groups.rs`, `tests/groups.rs`.

**Interfaces:** `enum Role { Reader < Editor < Owner }`; `role_on(db, user_id, group_id) -> Result<Option<Role>>` (highest along the ancestor chain); `require(db, user, group, min: Role) -> Result<Role, AppError>`. `GET|POST /api/groups`, `PATCH|DELETE /api/groups/{id}`, `POST /api/groups/{id}/restore`.

- [ ] Write tests: membership on a parent applies to the child; higher of two roles wins; editor cannot rename (403 `forbidden`); stranger gets 404; moving a group under its own descendant gives `group_cycle`; a subgroup always has the parent's owner; delete hides the whole branch and restore returns it.
- [ ] `cargo test --test groups`; FAIL, implement with a recursive CTE, PASS. Commit.

### Task 9: Items, comments, trash

**Files:** Create `src/api/{items,comments}.rs`, `src/jobs/purge.rs`, `src/storage.rs`, `tests/items.rs`.

**Interfaces:** `GET /api/groups/{id}/items`, `POST /api/groups/{id}/items`, `PATCH|DELETE /api/items/{id}`, `POST /api/items/{id}/restore`, `PUT /api/items/{id}/comment {body}`, `GET /api/trash`, `DELETE /api/trash` (owner). Restoring an item needs the same right as removing it; only owners restore groups. `Storage { put(path, local: &Path), read(path, range: Range<u64>) -> ByteStream, delete(path) }` over opendal, with the fs and SFTP backends.

- [ ] Write one table-driven test covering every cell of the spec's permission table for owner, editor, reader and stranger. Also: `javascript:` link gives `bad_url`; two users' comments coexist with names; moving an item needs own item plus Editor on both groups (owner may move any); purge removes rows and files older than 30 days only.
- [ ] `cargo test --test items`; FAIL, implement, PASS. Commit.

### Task 10: Catalogue

**Files:** Create `src/api/catalogue.rs`, `tests/catalogue.rs` (fake MusicBrainz).

**Interfaces:** `GET /api/catalogue/search?kind=release|recording&title=&artist=`; `POST /api/groups/{id}/items/from-catalogue {entity,mbid}`; `POST /api/items/{id}/refresh-links`.

- [ ] Write tests: two uncached calls are at least 1 s apart; a repeat is served from cache; `"AC/DC (live)"` is Lucene-escaped; release-group links include those of its releases; upstream 503 gives `catalogue_unavailable`; User-Agent carries `catalogue.contact`.
- [ ] `cargo test --test catalogue`; FAIL, implement (port `pickLinks`, `searchLinks` and `lucene` from `docs/reference/prototype.html`), PASS. Commit.

### Task 11: Storage and resumable upload

**Files:** Create `src/api/uploads.rs`, `tests/uploads.rs`. Modify `src/storage.rs` as needed.

**Interfaces:** Uses `Storage` from Task 9. Paths are `audio/<file_id>/<variant>`. `POST /api/groups/{id}/uploads {filename,size}`; `PATCH /api/uploads/{id}` with `Upload-Offset` header; `GET /api/uploads/{id}` → `{received}`.

- [ ] Write tests: two chunks assemble to an identical SHA-256; wrong offset gives `409 offset_mismatch` with `received`; size over 500 MB gives `file_too_large`; a `.mp3` containing a PNG gives `unsupported_audio`; `"../Ünï 曲.flac"` keeps title `Ünï 曲` and writes only under `audio/`; failing storage gives 503 and leaves no `files` row; a reader cannot upload.
- [ ] `cargo test --test uploads`; FAIL, implement (type from content via lofty; 6-permit semaphore; expired partial uploads removed by the purge job), PASS. Commit.

### Task 12: Audio processing

**Files:** Create `src/jobs/process_audio.rs`, `tests/process.rs` (fixtures generated with ffmpeg in the test).

**Interfaces:** Job `process_audio {item_id}`; fills tags, `duration`, 600 `peaks` in 0..1, and an `mp3` variant for FLAC/WAV. `files.status`: `preparing`, `ready`, `failed`.

- [ ] Write tests: WAV yields an MP3 variant and 600 peaks with max 1.0; MP3 upload yields no second variant; silent file gives all zeros without error; truncated FLAC ends `failed` with the original still stored; storage outage reschedules the job.
- [ ] `cargo test --test process`; FAIL, implement (ffmpeg decodes to mono f32 for peaks, concurrency 1), PASS. Commit.

### Task 13: Streaming and cache

**Files:** Create `src/api/stream.rs`, `tests/stream.rs`.

**Interfaces:** `GET /api/items/{id}/stream?format=mp3|original` (default: the user's `stream_format`).

- [ ] Write tests: `Range: bytes=100-199` gives 206 with 100 bytes and `Content-Range`; out-of-range gives 416; MP3 still preparing serves the original; MP3 upload serves the original bytes for both formats; an entry item gives 404 `not_playable`; second read hits the cache; cache over `cache_max_gb` evicts least recently used.
- [ ] `cargo test --test stream`; FAIL, implement (permission check on every request), PASS. Commit.

### Task 14: Share links

**Files:** Create `src/api/share.rs`, `tests/share.rs`.

**Interfaces:** `POST /api/groups/{id}/shares {role,expires_at?}` → `{url}` (shown once); `GET /api/groups/{id}/shares`; `DELETE /api/shares/{id}`; `POST /api/share/{token}/accept`; `GET /api/groups/{id}/members`; `DELETE /api/groups/{id}/members/{user}`.

- [ ] Write tests: only the owner creates links; accept without session gives 401; revoked or expired gives `share_invalid` while existing members stay; accepting a reader link never lowers an editor; after member removal, the next stream range request is 404.
- [ ] `cargo test --test share`; FAIL, implement, PASS. Commit.

### Task 15: Web sign-in screens

**Files:** Create `web/src/lib/api/client.ts`, routes `login`, `totp`, `enroll`, `invite/[token]`, `reset`, `share/[token]`, `settings` (including the 2FA-for-Google switch), `admin`; `web/e2e/auth.spec.ts`. The server gets an `e2e` cargo feature, off by default and never in release builds, that swaps in capture mail (readable by the tests), fs storage and fake providers. Types generated by ts-rs into `web/src/lib/types/`.

**Interfaces:** `api<T>(method, path, body?): Promise<T>` throws `ApiError{code}`; `errorText(code): string`.

- [ ] Write Playwright tests: invite → password → enrol → library; sign out and back in with a code; a share link opened signed out returns to the group after sign-in; switching to German changes visible labels and `<html lang>`.
- [ ] `npx playwright test auth`; FAIL, implement (Inter from `@fontsource-variable/inter`; QR drawn client-side), PASS. Commit.

### Task 15b: Fresh proof before linking Google or enrolling

**Files:** Modify `src/auth/google.rs`, `src/auth/totp.rs`, `tests/google.rs`, the web settings page, all message files and `web/e2e/auth.spec.ts`.

**Interfaces:** `POST /api/me/google/link {code}` (6-digit or recovery; counts against the per-account code limit). `GET /api/auth/google/start?reauth=1` for a signed-in Google user: the callback accepts only the account's own Google subject and lets that session enrol for 5 minutes. `totp/enroll` and `totp/confirm` for a signed-in user give `403 reauth_required` without it.

- [ ] Write tests: linking without a code, with a wrong code or a replayed code is refused; the 11th wrong code gives `429`; an account without an authenticator cannot link (`totp_not_enrolled`); enrolling from a session without re-sign-in gives `reauth_required`; re-sign-in with another Google account is refused; the permission expires after 5 minutes and is bound to the user who started it.
- [ ] FAIL, implement, PASS. Commit.

### Task 15c: A code to unlink Google or turn its 2FA off

**Files:** Modify `src/api/me.rs`, `src/auth/google.rs`, `tests/google.rs`, the web settings page, message files and `web/e2e/auth.spec.ts`.

**Interfaces:** `DELETE /api/me/google {code}`; `PATCH /api/me {totp_on_google: false, code}`. `code` is a 6-digit or recovery code, checked like the one for linking (same limiter, same atomic consumption).

- [ ] Write tests: both actions without a code, with a wrong code or a replayed one change nothing; the 11th wrong code gives `429`; unlinking still needs a password set; an account without an authenticator gets `totp_not_enrolled`; turning the switch on and other `PATCH /api/me` changes need no code.
- [ ] FAIL, implement, PASS. Commit.

### Task 16: Library and player

**Files:** Create routes `+page`, `group/[id]`, `trash`; `web/src/lib/player/{store.ts,Waveform.svelte,PlayerBar.svelte}`; `web/e2e/library.spec.ts`. Carry layout and colours over from `docs/reference/prototype.html`.

**Interfaces:** `player.play(itemId, queue: string[])`, `player.setFormat('mp3'|'original')`.

- [ ] Write Playwright tests: upload shows "preparing" then a waveform; playback continues across navigation; an entry has links and no play button or canvas; a reader sees no add, edit or remove controls; search, add and share dialogs work; an interrupted upload resumes.
- [ ] `npx playwright test library`; FAIL, implement, PASS. Commit.

### Task 17: Phones

**Files:** Create `web/static/manifest.webmanifest`, icons, `web/src/lib/player/mediaSession.ts`, `web/e2e/mobile.spec.ts`.

- [ ] Write tests at 390×844: no horizontal scroll on any route in German (longest strings); player and seek reachable; manifest is valid; `navigator.mediaSession.metadata.title` equals the track title.
- [ ] `npx playwright test mobile`; FAIL, implement, PASS. Commit.

### Task 18: Deployment and backups

**Files:** Create `deploy/{Dockerfile,Caddyfile,backup.sh,compose.yml}`, `README.md`.

- [ ] Write `deploy/smoke.sh`: build, `docker compose up -d`, assert `/api/health` is 200 over Caddy, run `backup.sh`, restore into an empty database, assert equal user count.
- [ ] Run it; FAIL, implement (`pg_dump | age | sftp`, nightly, keep 14), PASS.
- [ ] Document setup, Google client, SMTP, SSH key on the box, `create-admin`, `mail-test`, restore. On the real box, upload and stream one file. Commit.
