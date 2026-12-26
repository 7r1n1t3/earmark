# Music library

An invite-only web app for keeping and sharing music: a Rust server, a SvelteKit
web app, Postgres, and audio on a Hetzner Storage Box.

The design is in `docs/superpowers/specs/2026-12-26-music-library-design.md`.

## What you need

- A server (a Hetzner Cloud server in the box's region) with Docker Engine 27 or
  newer and the Compose plugin. Building the images compiles the app, which
  takes a few gigabytes of memory and disk.
- A domain with an A record (and AAAA, if the server has IPv6) pointing at it.
  Ports 80 and 443 (TCP and UDP) open. Caddy gets the certificate by itself.
- A Hetzner Storage Box, an SMTP account to send mail from, and optionally a
  Google OAuth client.
- On your own computer: [age](https://age-encryption.org), for the backups.

Disk: `storage.cache_max_gb` is the size of the audio cache, not the most the
cache volume holds. Leave room beyond it: files removed from the cache while
still playing take space until they are done, and partial uploads (up to
`max_upload_mb` each, kept 24 hours) and running conversions live there too.

## Setup

All commands run on the server, in the cloned repository.

```sh
git clone <this repository> music-library && cd music-library
cp config.example.toml config.toml
mkdir -p deploy/secrets
```

### 1. `config.toml`

Fill in `[email]`, `[auth]`, `[storage]` and `[catalogue]`. Compose sets these
itself, from `deploy/.env` and the mounts, overriding the file; delete them from
it: `[server]`, `[database]`, `storage.host`, `storage.user`,
`storage.ssh_key_path` and `storage.cache_dir`. Without Google sign-in, delete
the whole `[auth.google]` section.

`auth.secret_key` must be long and random, at least 32 characters:

```sh
openssl rand -base64 32
```

It encrypts the 2FA secrets (and mail waiting to be sent). **Keep a copy
somewhere safe, apart from the database backups.** The backups do not contain
it, and without it the 2FA secrets in a restored database cannot be read. Do not
change it afterwards.

### 2. `deploy/.env`

```sh
DOMAIN=music.example.com
# Letters and digits only, it goes into a URL: openssl rand -hex 32
POSTGRES_PASSWORD=
BOX_HOST=uXXXXXX.your-storagebox.de
BOX_USER=uXXXXXX
BOX_PORT=23
# The public key of step 4.
BACKUP_AGE_RECIPIENT=age1...
# Nightly backup, in UTC.
BACKUP_TIME=03:30
```

Neither file is committed to git or copied into an image. `deploy/.env` holds
the database password, so only you should be able to read it:

```sh
chmod 600 deploy/.env
```

If the server already has the box mounted, set `storage.path` in `config.toml`
to a folder on the mount instead, give the app container that folder and the
group that may write to it, and skip steps 3 and 4. The compose file here does
not cover this, and its nightly backup needs the SFTP settings.

### 3. SSH key on the Storage Box

In the Hetzner console, enable **SSH support** for the box (and **External
reachability** if the server is outside Hetzner). Then make a key without a
passphrase, only for this app, and put its public half on the box:

```sh
ssh-keygen -t ed25519 -N '' -f deploy/secrets/storage_key
ssh-copy-id -p 23 -s -i deploy/secrets/storage_key.pub uXXXXXX@uXXXXXX.your-storagebox.de
```

The app only connects to a server whose host key it already knows:

```sh
ssh-keyscan -p 23 uXXXXXX.your-storagebox.de > deploy/secrets/known_hosts
ssh-keygen -lf deploy/secrets/known_hosts
```

Compare the fingerprints with the ones Hetzner publishes for Storage Boxes
before going on. The host in `known_hosts` must be spelled as in `BOX_HOST`.

The containers run as user 10001, which must be able to read the key and the
config file (as root):

```sh
chown 10001 deploy/secrets/storage_key config.toml
chmod 400 deploy/secrets/storage_key config.toml
chmod 644 deploy/secrets/known_hosts
```

To use another user id, set `APP_UID` in `deploy/.env` before the first build.

### 4. Backup key

On **your own computer**, not the server:

```sh
age-keygen -o music-backup-key.txt
```

Put the public key it prints (`age1...`) into `BACKUP_AGE_RECIPIENT`. Keep the
file safe and off the server: the server can write backups but not read them,
and without this file nobody can.

### 5. Google sign-in (optional)

In the [Google Cloud console](https://console.cloud.google.com/), create a
project, set up the OAuth consent screen (scopes `openid`, `email`, `profile`),
then under **Credentials** create an **OAuth client ID** of type **Web
application** with this authorised redirect URI:

```
https://music.example.com/api/auth/google/callback
```

Put its client ID and secret into `[auth.google]`.

### 6. Email (SMTP)

`[email]` takes the server, port and login of any SMTP account: `tls =
"starttls"` (usually port 587) or `tls = "tls"` (usually 465). `from` must be an
address the account may send as; set SPF and DKIM for its domain so invitations
do not land in spam.

### 7. Start

```sh
docker compose -f deploy/compose.yml up -d --build
docker compose -f deploy/compose.yml run --rm app mail-test you@example.com
docker compose -f deploy/compose.yml run --rm app create-admin you@example.com
```

`create-admin` asks for a password. Sign in at your domain, set up 2FA, and
invite people from the admin page.

### 8. Check it once on the real box

1. Upload a FLAC or WAV file and play it, once as MP3 and once as the original
   (the switch is in the player). Seek in it.
2. `docker compose -f deploy/compose.yml exec backup backup.sh now`, then
   `... backup.sh list`.
3. Try the restore below once, before you depend on it.

## Commands

| Command (after `docker compose -f deploy/compose.yml`) | Does |
| --- | --- |
| `run --rm app create-admin <email>` | Creates an admin account |
| `run --rm app mail-test <to>` | Sends a test mail at once and shows any error |
| `run --rm app reset-2fa <email>` | Removes someone's authenticator and recovery codes and signs them out |
| `logs app` / `logs caddy` / `logs backup` | Logs; tokens in links are not recorded |

After `reset-2fa`, the person enrols a new authenticator at their next password
sign-in. Be sure it is really them who asked. `reset-2fa` also turns off their
"ask for a code after signing in with Google" switch: a Google-linked account
then signs in with Google and no code, until they turn the switch on again in
the settings.

## Backup and restore

Every night at `BACKUP_TIME` the `backup` service dumps the database, encrypts
it with your age public key and uploads it to `backups/` on the box, keeping the
newest 14. A failure shows as `BACKUP FAILED` in `logs backup`; nothing else
reports it, so look at the list now and then.

```sh
docker compose -f deploy/compose.yml exec backup backup.sh now    # back up now
docker compose -f deploy/compose.yml exec backup backup.sh list
```

**Not in the backup:** the audio (the box holds the only copy; keeping a second
one elsewhere is recommended), `config.toml` with `auth.secret_key`, and
`deploy/.env`. Keep those two files somewhere safe yourself.

### Restore

This **replaces the whole database**. On a new server, first do setup steps 1 to
3 with the old `secret_key`, then
`docker compose -f deploy/compose.yml up -d --build postgres backup`.

A restore takes the database back to the time of the dump, which undoes more
than the library:

- Passwords and 2FA changed since then are what they were before.
- Sessions that have ended and links that have been used (invitation, password
  reset, sharing) can be valid again, until they expire.
- Audio uploaded since then stays on the box but is not listed.
- Files deleted for good since then are listed again but cannot play.
- The app empties the trash of what is more than 30 days old as soon as it
  starts. An item or group that was in the trash at the time of the dump, and
  was taken out afterwards, is back in the trash: if it has been there for more
  than 30 days by now, it is deleted for good, **audio included**. Restore a
  dump that is old enough for this only if you can afford to lose those.

On the server, pick a dump:

```sh
docker compose -f deploy/compose.yml exec backup backup.sh list
```

On your own computer, fetch it (`server` is your SSH name for the server; adjust
the path to the repository):

```sh
compose='cd music-library && docker compose -f deploy/compose.yml'
name=music-YYYYMMDDTHHMMSSZ.dump.age
ssh server "$compose run --rm --no-deps -T backup fetch $name" > "$name"
```

On the server, stop the app and the backups, and empty the database:

```sh
docker compose -f deploy/compose.yml stop app backup
docker compose -f deploy/compose.yml exec postgres dropdb -U music --force music
docker compose -f deploy/compose.yml exec postgres createdb -U music music
```

On your own computer, with the private key, decrypt the dump and feed it to the
server. It is restored whole or not at all:

```sh
age -d -i music-backup-key.txt "$name" |
  ssh server "$compose exec -T postgres pg_restore -U music -d music --no-owner --single-transaction --exit-on-error"
```

Only once that has succeeded, start everything again on the server:

```sh
docker compose -f deploy/compose.yml up -d
```

## Upgrades

```sh
docker compose -f deploy/compose.yml exec backup backup.sh now
git pull
docker compose -f deploy/compose.yml up -d --build
```

The app migrates the database when it starts. Migrations only go forward: to go
back, check out the old version and restore the dump made before the upgrade.
Refresh the base images now and then with `build --pull` and `pull`. A new major
version of Postgres needs a dump and a restore, not just a new tag.

## Development

```sh
docker compose -f deploy/compose.dev.yml up -d
export DATABASE_URL=postgres://music:music-dev@127.0.0.1:5432/music
cd server && cargo test                 # needs ffmpeg
cd web && npm ci && npm test && npx playwright test
deploy/smoke.sh                         # the production stack, with a stand-in box
```

Commits follow Conventional Commits; after cloning run `cog install-hook --all`.

## License

MIT, see [LICENSE](LICENSE).
