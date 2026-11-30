# diskmap-rs — for agents and contributors

Same conventions as genealogy-rs.

## Layout

```
crates/scan   diskmap-scan: walk::scan → Tree (arena, children sorted by size), treemap::layout → Tiles;
              dev::find → build folders by project + home caches + old Downloads installers,
              each kind with a dev::Risk; dev::delete_with;
              safety::protected = paths never offered for deletion; system::gather = space the treemap
              can't explain + Docker's `system df` (commands through an injected Runner), system::prune;
              cli.rs = headless `diskmap scan|dev|clean` parsing, `clean`'s selection (dev::find
              results only) and JSON; snapshot + mcp = the AI panel's data and `diskmap mcp` server. No UI.
crates/i18n   diskmap-i18n: embedded translation catalogs, t!/tn!/tv! macros, i18n guard tests
crates/app    `diskmap` desktop app (GPUI + gpui-component); otherwise.rs = otherwise-link (links,
              About's other apps, low-space Today feed); storage.rs = `<data root>/diskmap/` +
              one-time migration from the old config folder; vcity.rs = Vcity invitation;
              dev.rs = Developer projects view (selection, two-step cleanup, Open in rama);
              system.rs = System space view (read-only items with copyable fixes, Docker prune);
              cli.rs = the subcommands' translated output, y/N on a TTY, then delete_with + Trash
              agent.rs = AI panel (otherwise-agent-panel, ⌘J): snapshot, cards, Trash
```

## Rules

- **i18n is mandatory.** No user-facing string literal in `app/src` or `scan/src`; use
  `i18n::t!` / `tn!` and add the key to **every** `crates/i18n/locales/<lang>/` catalog in the same
  change. Untranslatable literals (product name, symbols) end their line with `// i18n-ok`.
  Runtime-built keys need their prefix in `DYNAMIC_PREFIXES` (`app.kind.`, `app.dev.kind.`).
- Nothing destructive without confirmation: removal goes through the Trash (`trash` crate) after a
  native prompt. No permanent delete anywhere, with one narrow exception: System space's Docker
  cleanups run Docker's own prune commands (`scan::system::Prune`, nothing pre-selected), only
  after an in-app list of the commands and a native prompt, both saying it cannot be undone.
  Everything else in System space is read-only (diskmap shows commands, never runs them); tests
  pass a fake `system::Runner` and never run docker. Developer projects' cleanup lists every path and
  size in-app, then a native prompt (`diskmap clean --trash`: lists in the terminal, then y/N on a
  TTY only, never `--yes`), then `scan::dev::delete_with` (the app passes
  `trash::delete`) re-checks protection, kind, symlinks, containment in the project (or the exact
  home cache path) and, in git repositories, that git ignores everything in it. Tests pass a
  plain remove on temp dirs; never the real home or Trash.
- **Never offer tool configs, installs or user data for deletion.** Anything that proposes a path
  to delete — the Dev view, and any AI assistant / MCP tool added later — must only propose
  `dev::find` results and must check `scan::safety::protected` (hidden home folders, `~/Library`,
  cloud folders, bundles, system, whole user folders, project roots). Nothing is pre-selected.
  New exceptions go in `safety::HOME_CACHE_ALLOW` (exact folders; `*` = one non-hidden folder
  name, e.g. a Firefox profile) with a kind in `dev::cache_kind` and a row in `CACHE_ROWS` of
  `crates/scan/tests/safety.rs`; only cache subfolders, never a tool's root (`~/.cargo/bin`,
  `~/.ollama` keys, browser profiles stay protected). Every `ArtifactKind` has a `Risk` (Safe,
  Rebuild, Careful) shown as a badge; "Select safe + rebuild" never selects Careful.
- **The one file exception:** installers (`.dmg .pkg .mpkg .iso`, `.msi .exe` on Windows,
  `.AppImage .deb .rpm` on Linux) directly in `~/Downloads` (top level only), over 20 MB and
  unmodified 30+ days, kind `OldInstaller` (Careful). `delete_with` re-checks: same kind, a
  regular file (not a symlink), still top-level in `~/Downloads`, still old and large. Never
  widen this to other folders or file types.
- **AI assistant** (otherwise-agent-panel, ⌘J): `diskmap mcp --snapshot <file>` (the app binary,
  `scan/mcp.rs`) reads only the snapshot the window writes into its private session folder
  (`agent::make_session_dir`, 0700) once a session asked for it: the pruned scan and the Dev
  projects report with git state; it never writes or deletes anything. `--propose --inbox <dir>` adds
  `propose_trash`, which accepts only `cleanup_candidates` (report entries `safety::protected`
  allows, never a `Risk::Careful` kind: models, device support and old installers stay the user's call); the window shows an Aplicar / Rechazar card listing every folder, re-checks with
  `dev::delete_with` and moves to the Trash. Agent-facing text is English with `// i18n-ok`;
  tests use synthetic snapshots in temp dirs (`crates/scan/tests/mcp.rs`).
- The scanner never follows symlinks and counts hard links once; keep it that way.
- Every scan/layout change ships with a test (`crates/scan/tests/scan.rs`, `tests/dev.rs`).
- rama: "Open in rama" uses `otherwise://rama/repo?path=…`; rama's worktrees come from
  `<data root>/rama/worktrees.txt` and its report `<data root>/rama/worktrees/<host>.json`
  (otherwise-link `worktrees`, SPEC §13; read only, this computer's file only). The Dev view's
  Worktrees section shows it; rama's worktree folders outside the roots are searched too
  (`dev::with_rama_roots`), and only folders our own `dev::find` classified are selectable
  ("Select unused" = `dev::unused_in`: removable worktrees and rama's `offered` folders, never
  with changes). Worktrees are never removed here: "Free up space in rama…" opens
  `otherwise://rama/reclaim?path=…`. `otherwise://diskmap/dev?repo=…` opens the view on a repo. The low-space Today alert links to
  `otherwise://diskmap/dev` when the saved `dev-summary.json` is ≥ 10 % of the volume's used space.
- otherwise-link is pinned by git tag; adding / bumping it must only add its own crates to
  Cargo.lock. Tests use temp dirs (`Root::at`, explicit `Locations`), never the real shared folder.
- Comments: sparse, only non-obvious why.
- GPUI pins: `Cargo.lock` pins the same zed / gpui-component revs as genealogy-rs. Don't
  `cargo update` them casually: APIs move.

## Release

Releases stay in this repo (`gh release create vX.Y.Z` with each file and its `.sha256`).
Notes, file names and issue forms follow the family's release rules: otherwisetech/otherwise-apps
`docs/releases.md` (how the Hub discovers and verifies releases).

## Validate

```
cargo test -p diskmap-i18n -p diskmap-scan -p diskmap-app
cargo clippy --workspace --all-targets
```
