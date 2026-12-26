# Music library

Invite-only web app: Rust (axum) backend, SvelteKit frontend, Postgres, audio on a Hetzner Storage Box.

## Read first
- Design (source of truth): `docs/superpowers/specs/2026-12-26-music-library-design.md`
- Plan (18 tasks, in order): `docs/superpowers/plans/2026-12-26-music-library.md`
- `docs/reference/prototype.html`: an earlier single-file sketch. Use it for look, player, waveform and link logic only.
  It has no accounts, sharing or server. Where it differs from the design, the design wins.

## Rules
- Execute the plan with superpowers:subagent-driven-development, test first, one commit per task.
- Commit messages follow Conventional Commits, checked with cocogitto (`cog check`; config in `cog.toml`).
- Never commit secrets. Real credentials live in `config.toml` or environment variables, both ignored by git.
- Tests use stand-ins for Google, SMTP, MusicBrainz and storage. Ask before touching a real service.
- If the plan and the design disagree, or a library no longer works as the plan assumes, stop and ask.
