# Music library

Invite-only web app: Rust (axum) backend, SvelteKit frontend, Postgres, audio on a Hetzner Storage Box.

## Read first
- Design (source of truth): `docs/superpowers/specs/2026-12-26-music-library-design.md`
- `README.md`: setup, commands, backup and restore.

## Rules
- Work test first.
- Commit messages follow Conventional Commits, checked with cocogitto (`cog check`; config in `cog.toml`).
- Never commit secrets. Real credentials live in `config.toml` or environment variables, both ignored by git.
- Tests use stand-ins for Google, SMTP, MusicBrainz and storage. Ask before touching a real service.
- If the design and the code disagree, or a library no longer works as they assume, stop and ask.
